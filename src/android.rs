use crate::server::{self, AppState, ClientConfig, OpenMode};
use jni::objects::{JClass, JString};
use jni::sys::jstring;
use jni::JNIEnv;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use tokio::runtime::Runtime;

static RUNTIME: OnceLock<Runtime> = OnceLock::new();
static UI_URL: OnceLock<String> = OnceLock::new();

fn start_nsh(data_dir: &str) -> anyhow::Result<String> {
    if let Some(url) = UI_URL.get() {
        return Ok(url.clone());
    }
    let _ = rustls::crypto::ring::default_provider().install_default();
    let runtime = RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("building Android tokio runtime")
    });
    let (port, token) = runtime.block_on(async {
        let state = AppState::new(
            ClientConfig::default(),
            PathBuf::from(data_dir).join("config.json"),
            OpenMode::Navigate,
            Arc::new(|_, _| {}),
        )?;
        server::bind_ui(state).await
    })?;
    let token: String = url::form_urlencoded::byte_serialize(token.as_bytes()).collect();
    let url = format!("http://127.0.0.1:{port}/?token={token}");
    let _ = UI_URL.set(url.clone());
    Ok(url)
}

#[no_mangle]
pub extern "system" fn Java_com_songxwn_selkiescloud_MainActivity_startNsh(
    mut env: JNIEnv,
    _class: JClass,
    data_dir: JString,
) -> jstring {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("selkies-cloud-nsh"),
    );
    let dir: String = match env.get_string(&data_dir) {
        Ok(value) => value.into(),
        Err(error) => {
            log::error!("reading Android data directory failed: {error}");
            return std::ptr::null_mut();
        }
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| start_nsh(&dir)));
    let url = match result {
        Ok(Ok(url)) => {
            log::info!("local UI at {url}");
            url
        }
        Ok(Err(error)) => {
            log::error!("starting local UI failed: {error}");
            return std::ptr::null_mut();
        }
        Err(_) => {
            log::error!("local UI panicked");
            return std::ptr::null_mut();
        }
    };
    match env.new_string(url) {
        Ok(value) => value.into_raw(),
        Err(error) => {
            log::error!("returning local UI URL failed: {error}");
            std::ptr::null_mut()
        }
    }
}