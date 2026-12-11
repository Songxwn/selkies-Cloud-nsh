#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod server;

use anyhow::Context;
use std::collections::HashMap;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::{Window, WindowBuilder, WindowId};
use tracing_subscriber::EnvFilter;
use wry::{WebView, WebViewBuilder};

#[derive(Debug, Clone)]
pub enum UserEvent {
    OpenDesktop { url: String, title: String },
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let (config, config_path) = server::load_config();
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let state = server::AppState::new(config, config_path, proxy)?;
    let ui_url = start_local_server(state.clone())?;

    let window = WindowBuilder::new()
        .with_title("Selkies Cloud")
        .with_inner_size(LogicalSize::new(1180.0, 780.0))
        .with_min_inner_size(LogicalSize::new(860.0, 560.0))
        .build(&event_loop)?;
    let main_id = window.id();
    let webview = build_webview(&window, &ui_url)?;

    let mut windows: HashMap<WindowId, (Window, WebView)> = HashMap::new();
    windows.insert(main_id, (window, webview));

    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                window_id,
                ..
            } => {
                windows.remove(&window_id);
                if window_id == main_id || windows.is_empty() {
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::UserEvent(UserEvent::OpenDesktop { url, title }) => {
                match open_desktop_window(target, &url, &title) {
                    Ok((window, webview)) => {
                        windows.insert(window.id(), (window, webview));
                    }
                    Err(e) => tracing::error!(error = %e, "could not open desktop window"),
                }
            }
            _ => {}
        }
    });
}

fn start_local_server(state: server::AppState) -> anyhow::Result<String> {
    let token = state.ui_token().to_string();
    let (tx, rx) = std::sync::mpsc::channel::<u16>();
    std::thread::Builder::new()
        .name("nsh-http".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    tracing::error!(error = %e, "could not create tokio runtime");
                    return;
                }
            };
            rt.block_on(async move {
                let listener = match tokio::net::TcpListener::bind(("127.0.0.1", 0)).await {
                    Ok(l) => l,
                    Err(e) => {
                        tracing::error!(error = %e, "could not bind local UI listener");
                        return;
                    }
                };
                let port = match listener.local_addr() {
                    Ok(addr) => addr.port(),
                    Err(e) => {
                        tracing::error!(error = %e, "could not read local address");
                        return;
                    }
                };
                let _ = tx.send(port);
                if let Err(e) = axum::serve(listener, server::router(state)).await {
                    tracing::error!(error = %e, "local UI server stopped");
                }
            });
        })
        .context("spawning local UI server")?;
    let port = rx.recv().context("local UI server did not start")?;
    tracing::info!(port, "local UI listening on 127.0.0.1");
    Ok(format!(
        "http://127.0.0.1:{port}/?token={}",
        urlencoding(&token)
    ))
}

fn open_desktop_window(
    target: &tao::event_loop::EventLoopWindowTarget<UserEvent>,
    url: &str,
    title: &str,
) -> anyhow::Result<(Window, WebView)> {
    let window = WindowBuilder::new()
        .with_title(title)
        .with_inner_size(LogicalSize::new(1280.0, 800.0))
        .build(target)?;
    let webview = build_webview(&window, url)?;
    Ok((window, webview))
}

fn build_webview(window: &Window, url: &str) -> anyhow::Result<WebView> {
    let builder = WebViewBuilder::new().with_url(url);

    #[cfg(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "ios",
        target_os = "android"
    ))]
    let webview = builder.build(window)?;

    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "ios",
        target_os = "android"
    )))]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window
            .default_vbox()
            .context("GTK window has no default vbox")?;
        builder.build_gtk(vbox)?
    };

    Ok(webview)
}

fn urlencoding(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}