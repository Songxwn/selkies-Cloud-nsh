use anyhow::{anyhow, Context};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use reqwest::Method;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, RootCertStore, SignatureScheme};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinHandle;
use url::Url;

const UI_HTML: &str = include_str!("../web/index.html");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientConfig {
    pub server_url: String,
    pub verify_tls: bool,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            server_url: "https://localhost:8443".into(),
            verify_tls: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Session {
    pub token: String,
    pub user: Value,
    pub server_name: String,
}

struct TunnelEntry {
    port: u16,
    host: String,
    upstream_port: u16,
    tls: bool,
    handle: JoinHandle<()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    /// Desktop: ask the native host to open a new window.
    Window,
    /// Android: navigate the current WebView to the local tunnel URL.
    Navigate,
}

pub type DesktopOpener = Arc<dyn Fn(String, String) + Send + Sync>;

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<RwLock<ClientConfig>>,
    pub session: Arc<RwLock<Option<Session>>>,
    pub http: Arc<RwLock<reqwest::Client>>,
    pub config_path: Arc<PathBuf>,
    pub mode: OpenMode,
    opener: DesktopOpener,
    tunnels: Arc<Mutex<HashMap<String, TunnelEntry>>>,
    token: Arc<String>,
}

impl AppState {
    pub fn new(
        cfg: ClientConfig,
        config_path: PathBuf,
        mode: OpenMode,
        opener: DesktopOpener,
    ) -> anyhow::Result<Self> {
        let http = build_http(cfg.verify_tls)?;
        Ok(Self {
            cfg: Arc::new(RwLock::new(cfg)),
            session: Arc::new(RwLock::new(None)),
            http: Arc::new(RwLock::new(http)),
            config_path: Arc::new(config_path),
            mode,
            opener,
            tunnels: Arc::new(Mutex::new(HashMap::new())),
            token: Arc::new(uuid::Uuid::new_v4().to_string()),
        })
    }

    pub fn ui_token(&self) -> &str {
        &self.token
    }

    async fn save_config(&self) -> anyhow::Result<()> {
        let cfg = self.cfg.read().await.clone();
        if let Some(parent) = self.config_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(self.config_path.as_path(), serde_json::to_vec_pretty(&cfg)?)?;
        Ok(())
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/local/state", get(local_state))
        .route("/local/login", post(local_login))
        .route("/local/logout", post(local_logout))
        .route("/local/config", post(local_config))
        .route("/local/instances/{id}/{action}", post(local_action))
        .route("/local/create", post(local_create))
        .route("/local/connect/{id}", post(local_connect))
        .route("/local/logs/{id}", get(local_logs))
        .route("/local/health", get(|| async { Json(json!({"ok": true})) }))
        .with_state(state)
}

pub async fn bind_ui(state: AppState) -> anyhow::Result<(u16, String)> {
    let token = state.ui_token().to_string();
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .context("binding local UI listener")?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, router(state)).await {
            tracing::error!(error = %e, "local UI server stopped");
        }
    });
    Ok((port, token))
}

async fn index(State(state): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Response {
    if q.get("token").map(String::as_str) != Some(state.ui_token()) {
        return (StatusCode::FORBIDDEN, "invalid client token").into_response();
    }
    let html = UI_HTML.replace("__NSH_TOKEN__", state.ui_token());
    Html(html).into_response()
}

fn authorized(state: &AppState, headers: &HeaderMap) -> bool {
    headers
        .get("x-nsh-token")
        .and_then(|v| v.to_str().ok())
        .map(|v| v == state.ui_token())
        .unwrap_or(false)
}

type ApiResult = Result<Json<Value>, (StatusCode, Json<Value>)>;

fn api_err(status: StatusCode, message: impl ToString) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "error": message.to_string() })))
}

macro_rules! guard {
    ($state:expr, $headers:expr) => {
        if !authorized(&$state, &$headers) {
            return Err(api_err(StatusCode::FORBIDDEN, "invalid client token"));
        }
    };
}

async fn local_state(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    guard!(state, headers);
    let cfg = state.cfg.read().await.clone();
    let session = state.session.read().await.clone();
    let Some(session) = session else {
        return Ok(Json(json!({
            "logged_in": false,
            "user": null,
            "instances": [],
            "templates": [],
            "config": cfg,
        })));
    };
    let me = remote(&state, Method::GET, "/api/auth/me", None).await;
    let instances = remote(&state, Method::GET, "/api/instances", None).await;
    let templates = remote(&state, Method::GET, "/api/templates", None).await;
    match (me, instances, templates) {
        (Ok(me), Ok(instances), Ok(templates)) => Ok(Json(json!({
            "logged_in": true,
            "user": me,
            "server_name": session.server_name,
            "instances": instances,
            "templates": templates,
            "config": cfg,
        }))),
        _ => {
            *state.session.write().await = None;
            Ok(Json(json!({
                "logged_in": false,
                "user": null,
                "instances": [],
                "templates": [],
                "config": cfg,
                "error": "登录已过期，请重新登录",
            })))
        }
    }
}

#[derive(Debug, Deserialize)]
struct LoginInput {
    server_url: String,
    username: String,
    password: String,
    #[serde(default)]
    verify_tls: bool,
}

async fn local_login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<LoginInput>,
) -> ApiResult {
    guard!(state, headers);
    let mut server_url = input.server_url.trim().to_string();
    if server_url.is_empty() {
        return Err(api_err(StatusCode::BAD_REQUEST, "请输入服务器地址"));
    }
    if !server_url.starts_with("http://") && !server_url.starts_with("https://") {
        server_url = format!("https://{server_url}");
    }
    let parsed = Url::parse(&server_url).map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(api_err(StatusCode::BAD_REQUEST, "服务器地址必须是 HTTP(S)"));
    }
    server_url = server_url.trim_end_matches('/').to_string();

    let client = build_http(input.verify_tls).map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let resp = client
        .post(format!("{server_url}/api/auth/login"))
        .json(&json!({"username": input.username, "password": input.password}))
        .send()
        .await
        .map_err(|e| api_err(StatusCode::BAD_GATEWAY, format!("无法连接服务器: {e}")))?;
    let status = resp.status();
    let body: Value = resp
        .json()
        .await
        .map_err(|e| api_err(StatusCode::BAD_GATEWAY, format!("服务器响应无效: {e}")))?;
    if !status.is_success() {
        return Err(api_err(
            StatusCode::UNAUTHORIZED,
            body.get("error").and_then(|v| v.as_str()).unwrap_or("登录失败"),
        ));
    }
    let token = body
        .get("token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| api_err(StatusCode::BAD_GATEWAY, "服务器未返回 token"))?
        .to_string();
    let user = body.get("user").cloned().unwrap_or(Value::Null);
    let server_name = body
        .get("server_name")
        .and_then(|v| v.as_str())
        .unwrap_or("Selkies Cloud")
        .to_string();

    {
        let mut cfg = state.cfg.write().await;
        cfg.server_url = server_url.clone();
        cfg.verify_tls = input.verify_tls;
    }
    *state.http.write().await = client;
    *state.session.write().await = Some(Session {
        token,
        user: user.clone(),
        server_name: server_name.clone(),
    });
    let _ = state.save_config().await;
    Ok(Json(json!({
        "logged_in": true,
        "user": user,
        "server_name": server_name,
        "config": { "server_url": server_url, "verify_tls": input.verify_tls },
    })))
}

async fn local_logout(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    guard!(state, headers);
    *state.session.write().await = None;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Debug, Deserialize)]
struct ConfigInput {
    server_url: Option<String>,
    verify_tls: Option<bool>,
}

async fn local_config(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<ConfigInput>,
) -> ApiResult {
    guard!(state, headers);
    let old = state.cfg.read().await.clone();
    let mut cfg = old.clone();
    if let Some(url) = input.server_url {
        let mut url = url.trim().trim_end_matches('/').to_string();
        if !url.starts_with("http://") && !url.starts_with("https://") {
            url = format!("https://{url}");
        }
        cfg.server_url = url;
    }
    if let Some(verify) = input.verify_tls {
        cfg.verify_tls = verify;
    }
    let server_changed = cfg.server_url != old.server_url;
    if server_changed || cfg.verify_tls != old.verify_tls {
        let client = build_http(cfg.verify_tls)
            .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        *state.http.write().await = client;
    }
    if server_changed {
        *state.session.write().await = None;
    }
    *state.cfg.write().await = cfg.clone();
    let _ = state.save_config().await;
    Ok(Json(json!({ "ok": true, "config": cfg })))
}

async fn local_action(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, action)): Path<(String, String)>,
) -> ApiResult {
    guard!(state, headers);
    if !["start", "stop", "restart"].contains(&action.as_str()) {
        return Err(api_err(StatusCode::BAD_REQUEST, "unknown action"));
    }
    let path = format!("/api/instances/{id}/{action}");
    let value = remote(&state, Method::POST, &path, None)
        .await
        .map_err(|e| api_err(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(value))
}

async fn local_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<Value>,
) -> ApiResult {
    guard!(state, headers);
    let value = remote(&state, Method::POST, "/api/instances", Some(input))
        .await
        .map_err(|e| api_err(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(value))
}

async fn local_connect(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    guard!(state, headers);
    let value = remote(&state, Method::POST, &format!("/api/instances/{id}/connect"), None)
        .await
        .map_err(|e| api_err(StatusCode::BAD_GATEWAY, e))?;
    let remote_url = value
        .get("url")
        .and_then(|v| v.as_str())
        .ok_or_else(|| api_err(StatusCode::BAD_GATEWAY, "服务器未返回桌面地址"))?;
    let title = value
        .get("instance")
        .and_then(|v| v.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("Selkies Desktop")
        .to_string();

    let cfg = state.cfg.read().await.clone();
    let server = Url::parse(&cfg.server_url)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("服务器地址无效: {e}")))?;
    let desktop = Url::parse(remote_url)
        .map_err(|e| api_err(StatusCode::BAD_GATEWAY, format!("桌面地址无效: {e}")))?;
    let host = server
        .host_str()
        .ok_or_else(|| api_err(StatusCode::BAD_REQUEST, "服务器地址缺少主机名"))?
        .to_string();
    let upstream_port = desktop
        .port_or_known_default()
        .or_else(|| server.port_or_known_default())
        .ok_or_else(|| api_err(StatusCode::BAD_GATEWAY, "桌面地址缺少端口"))?;
    let tls = desktop.scheme() == "https";

    let local_port = ensure_tunnel(
        &state,
        &id,
        &host,
        upstream_port,
        tls,
        cfg.verify_tls,
    )
    .await
    .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let path = match desktop.query() {
        Some(q) => format!("{}?{}", desktop.path(), q),
        None if desktop.path().is_empty() => "/".to_string(),
        None => desktop.path().to_string(),
    };
    let local_url = format!("http://127.0.0.1:{local_port}{path}");
    let navigate = state.mode == OpenMode::Navigate;
    if !navigate {
        (state.opener)(local_url.clone(), title);
    }
    Ok(Json(json!({
        "ok": true,
        "url": local_url,
        "navigate": navigate,
    })))
}

async fn local_logs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult {
    guard!(state, headers);
    let tail = q.get("tail").and_then(|v| v.parse().ok()).unwrap_or(200);
    let value = remote(
        &state,
        Method::GET,
        &format!("/api/instances/{id}/logs?tail={tail}"),
        None,
    )
    .await
    .map_err(|e| api_err(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(value))
}

async fn ensure_tunnel(
    state: &AppState,
    key: &str,
    host: &str,
    upstream_port: u16,
    tls: bool,
    verify_tls: bool,
) -> anyhow::Result<u16> {
    {
        let tunnels = state.tunnels.lock().await;
        if let Some(entry) = tunnels.get(key) {
            if entry.host == host && entry.upstream_port == upstream_port && entry.tls == tls {
                return Ok(entry.port);
            }
        }
    }
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let host = host.to_string();
    let task_host = host.clone();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((inbound, _)) = listener.accept().await else {
                break;
            };
            let host = task_host.clone();
            tokio::spawn(async move {
                if let Err(e) =
                    bridge(inbound, &host, upstream_port, tls, verify_tls).await
                {
                    tracing::debug!(error = %e, "desktop tunnel connection closed");
                }
            });
        }
    });
    let mut tunnels = state.tunnels.lock().await;
    if let Some(old) = tunnels.insert(
        key.to_string(),
        TunnelEntry {
            port,
            host,
            upstream_port,
            tls,
            handle,
        },
    ) {
        old.handle.abort();
    }
    tracing::info!(instance = %key, port, "local desktop tunnel started");
    Ok(port)
}

async fn bridge(
    mut inbound: TcpStream,
    host: &str,
    port: u16,
    tls: bool,
    verify_tls: bool,
) -> anyhow::Result<()> {
    let tcp = TcpStream::connect((host, port))
        .await
        .with_context(|| format!("connecting to {host}:{port}"))?;
    if tls {
        let config = client_tls_config(verify_tls)?;
        let connector = tokio_rustls::TlsConnector::from(config);
        let server_name = ServerName::try_from(host.to_string())
            .map_err(|_| anyhow!("invalid TLS server name: {host}"))?;
        let mut upstream = connector
            .connect(server_name, tcp)
            .await
            .context("TLS handshake with desktop proxy")?;
        copy_bidirectional(&mut inbound, &mut upstream).await?;
    } else {
        let mut upstream = tcp;
        copy_bidirectional(&mut inbound, &mut upstream).await?;
    }
    Ok(())
}

fn client_tls_config(verify_tls: bool) -> anyhow::Result<Arc<rustls::ClientConfig>> {
    let config = if verify_tls {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth()
    } else {
        rustls::ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoCertificateVerification))
            .with_no_client_auth()
    };
    Ok(Arc::new(config))
}

#[derive(Debug)]
struct NoCertificateVerification;

impl ServerCertVerifier for NoCertificateVerification {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

async fn remote(
    state: &AppState,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<Value, String> {
    let cfg = state.cfg.read().await.clone();
    let session = state.session.read().await.clone();
    let Some(session) = session else {
        return Err("未登录".into());
    };
    let http = state.http.read().await.clone();
    let url = format!("{}{}", cfg.server_url.trim_end_matches('/'), path);
    let mut req = http.request(method, url).bearer_auth(&session.token);
    if let Some(body) = body {
        req = req.json(&body);
    }
    let resp = req.send().await.map_err(|e| format!("请求失败: {e}"))?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| format!("读取响应失败: {e}"))?;
    let value: Value = if text.trim().is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }))
    };
    if status == StatusCode::UNAUTHORIZED {
        *state.session.write().await = None;
        return Err("登录已过期，请重新登录".into());
    }
    if !status.is_success() {
        return Err(value
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("服务器请求失败")
            .to_string());
    }
    Ok(value)
}

pub fn build_http(verify_tls: bool) -> anyhow::Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(600))
        .user_agent(concat!("selkies-cloud-nsh/", env!("CARGO_PKG_VERSION")));
    if !verify_tls {
        builder = builder
            .danger_accept_invalid_certs(true)
            .danger_accept_invalid_hostnames(true);
    }
    builder.build().context("building HTTP client")
}

pub fn load_config() -> (ClientConfig, PathBuf) {
    let path = dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("selkies-cloud-nsh")
        .join("config.json");
    let cfg = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ClientConfig>(&bytes).ok())
        .unwrap_or_default();
    (cfg, path)
}