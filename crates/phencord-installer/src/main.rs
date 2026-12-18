//! Cross-platform native GUI Installer for Phencord styled directly after Vencord Installer
//! (Gruvbox Material Dark palette, install radio list, 4 accent action buttons, modal dialogs).
#![forbid(unsafe_code)]
#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

mod actions;
mod ipc;
#[cfg(target_os = "macos")]
mod macos_menu;
#[cfg(test)]
mod tests;

use std::borrow::Cow;
#[cfg(target_os = "windows")]
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use base64::Engine as _;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::{Theme, WindowBuilder};
use wry::http::{header::CONTENT_TYPE, Request, Response, StatusCode};
use wry::WebViewBuilder;

const INSTALLER_HTML: &str = include_str!("installer.html");
const INSTALLER_CSS: &str = include_str!("installer.css");
const INSTALLER_JS: &str = include_str!("installer.js");
const ICON_SVG: &[u8] = include_bytes!("../../../assets/phencord.svg");

fn installer_icon_data_uri() -> String {
    format!(
        "data:image/svg+xml;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(ICON_SVG)
    )
}

fn render_installer_html(icon_uri: &str) -> String {
    INSTALLER_HTML
        .replace(
            "__PHENCORD_INSTALLER_CSS__",
            INSTALLER_CSS.trim_end_matches(['\r', '\n']),
        )
        .replace(
            "__PHENCORD_INSTALLER_JS__",
            INSTALLER_JS.trim_end_matches(['\r', '\n']),
        )
        .replace("__PHENCORD_ICON_DATA_URI__", icon_uri)
}

const INSTALLER_PROTOCOL: &str = "phencord";
const INSTALLER_URL: &str = "phencord://localhost/";
const GRUVBOX_BG0_RGBA: (u8, u8, u8, u8) = (0x1d, 0x20, 0x21, 0xff);

fn is_allowed_navigation(url: &str) -> bool {
    matches!(
        url,
        "about:blank"
            | "about:srcdoc"
            | "phencord://localhost"
            | "phencord://localhost/"
            | "http://phencord.localhost"
            | "http://phencord.localhost/"
            | "https://phencord.localhost"
            | "https://phencord.localhost/"
    )
}

fn build_installer_response(
    req: &Request<Vec<u8>>,
    html_bytes: &Arc<Vec<u8>>,
) -> Response<Cow<'static, [u8]>> {
    let empty = || Response::new(Cow::Borrowed(&[][..]));
    match req.uri().path() {
        "/" | "/index.html" => Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, "text/html; charset=utf-8")
            .body(Cow::Owned(html_bytes.as_ref().clone()))
            .unwrap_or_else(|_| empty()),
        "/favicon.ico" => Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(Cow::Borrowed(&[][..]))
            .unwrap_or_else(|_| empty()),
        _ => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Cow::Borrowed(&[][..]))
            .unwrap_or_else(|_| empty()),
    }
}

#[cfg(target_os = "windows")]
fn windows_webview_data_dir() -> PathBuf {
    let dir = phencord_common::PhencordPaths::resolve()
        .map(|p| p.cache_dir.join("installer-webview2"))
        .unwrap_or_else(|_| std::env::temp_dir().join("phencord-installer-webview2"));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

#[cfg(target_os = "windows")]
fn load_windows_icon() -> Option<tao::window::Icon> {
    use tao::platform::windows::IconExtWindows;
    tao::window::Icon::from_resource(1, None).ok()
}

#[derive(Debug)]
pub(crate) enum UiEvent {
    EvalJson(String),
    Quit,
}

fn main() -> Result<()> {
    actions::cleanup_old_installer_backup();
    let event_loop = EventLoopBuilder::<UiEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    #[cfg(target_os = "macos")]
    macos_menu::install_default_menu(proxy.clone());

    let window_builder = WindowBuilder::new()
        .with_title("Phencord Installer")
        .with_theme(Some(Theme::Dark))
        .with_inner_size(LogicalSize::new(820.0, 560.0))
        .with_min_inner_size(LogicalSize::new(680.0, 480.0));
    #[cfg(target_os = "windows")]
    let window_builder = window_builder.with_window_icon(load_windows_icon());
    let window = window_builder.build(&event_loop)?;

    let icon_uri = installer_icon_data_uri();
    let html_bytes = Arc::new(render_installer_html(&icon_uri).into_bytes());

    // On Windows, store WebView2 user data inside LocalAppData/Phencord/cache instead of
    // creating a `<exe>.WebView2` folder beside the standalone installer executable.
    #[cfg(target_os = "windows")]
    let mut web_context = wry::WebContext::new(Some(windows_webview_data_dir()));
    #[cfg(target_os = "windows")]
    let builder = WebViewBuilder::new_with_web_context(&mut web_context);
    #[cfg(not(target_os = "windows"))]
    let builder = WebViewBuilder::new();

    let ipc_proxy = proxy.clone();
    let proto_html = Arc::clone(&html_bytes);
    let builder = builder
        .with_background_color(GRUVBOX_BG0_RGBA)
        .with_custom_protocol(INSTALLER_PROTOCOL.to_owned(), move |_id, req| {
            build_installer_response(&req, &proto_html)
        })
        .with_url(INSTALLER_URL)
        .with_navigation_handler(|url| is_allowed_navigation(&url))
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_ipc_handler(move |req| {
            ipc::handle_ipc(req.into_body(), ipc_proxy.clone());
        });

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let webview = builder.build(&window)?;
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window
            .default_vbox()
            .ok_or_else(|| anyhow::anyhow!("failed to access GTK container"))?;
        builder.build_gtk(vbox)?
    };

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(UiEvent::EvalJson(json)) => {
                let safe_json = json
                    .replace('\u{2028}', "\\u2028")
                    .replace('\u{2029}', "\\u2029");
                let script =
                    format!("window.__phencordEvent && window.__phencordEvent({safe_json});");
                let _ = webview.evaluate_script(&script);
            }
            Event::UserEvent(UiEvent::Quit)
            | Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if ipc::is_mutation_in_flight() {
                    ipc::notify_busy_cannot_quit(&proxy);
                } else {
                    *control_flow = ControlFlow::Exit;
                }
            }
            _ => {}
        }
    });
}
