use super::ipc::{is_mutation_in_flight, InFlightGuard, IpcCommand};
use super::*;

#[test]
fn navigation_handler_allows_only_installer_origin_and_blank() {
    assert!(is_allowed_navigation("about:blank"));
    assert!(is_allowed_navigation("about:srcdoc"));
    assert!(is_allowed_navigation("phencord://localhost/"));
    assert!(is_allowed_navigation("http://phencord.localhost/"));
    assert!(is_allowed_navigation("https://phencord.localhost/"));
    assert!(!is_allowed_navigation("https://example.com"));
    assert!(!is_allowed_navigation("http://127.0.0.1:37912"));
    assert!(!is_allowed_navigation("file:///etc/passwd"));
    assert!(!is_allowed_navigation("javascript:alert(1)"));
    assert!(!is_allowed_navigation("data:text/html,<h1>hi</h1>"));
    assert!(!is_allowed_navigation("http://phencord.localhost/evil"));
    assert!(!is_allowed_navigation("http://phencord.localhost.evil.com/"));
    assert!(!is_allowed_navigation("phencord://evil/"));
}

#[test]
fn custom_protocol_serves_only_root_html_and_favicon() {
    let html = Arc::new(b"<!doctype html><title>ok</title>".to_vec());

    let root_req = Request::builder()
        .uri("phencord://localhost/")
        .body(Vec::new())
        .unwrap();
    let root_res = build_installer_response(&root_req, &html);
    assert_eq!(root_res.status(), StatusCode::OK);
    assert_eq!(root_res.body().as_ref(), html.as_slice());

    let fav_req = Request::builder()
        .uri("phencord://localhost/favicon.ico")
        .body(Vec::new())
        .unwrap();
    assert_eq!(
        build_installer_response(&fav_req, &html).status(),
        StatusCode::NO_CONTENT
    );

    let other_req = Request::builder()
        .uri("phencord://localhost/secret")
        .body(Vec::new())
        .unwrap();
    assert_eq!(
        build_installer_response(&other_req, &html).status(),
        StatusCode::NOT_FOUND
    );
}

#[test]
fn in_flight_guard_serializes_concurrent_mutations() {
    assert!(!is_mutation_in_flight());
    let g1 = InFlightGuard::try_acquire();
    assert!(g1.is_some());
    assert!(is_mutation_in_flight());
    assert!(InFlightGuard::try_acquire().is_none());
    drop(g1);
    assert!(!is_mutation_in_flight());
    let g2 = InFlightGuard::try_acquire();
    assert!(g2.is_some());
    assert!(is_mutation_in_flight());
    drop(g2);
    assert!(!is_mutation_in_flight());
}

#[test]
fn installer_html_has_csp_zero_inner_html_and_macos_gated_quit_shortcut() {
    let icon_uri = installer_icon_data_uri();
    assert!(icon_uri.starts_with("data:image/svg+xml;base64,"));
    let svg_src = std::str::from_utf8(ICON_SVG).expect("assets/phencord.svg must be valid UTF-8");
    assert!(svg_src.starts_with("<svg"));
    assert!(svg_src.contains("</svg>"));
    assert!(!svg_src.to_ascii_lowercase().contains("<image"));
    assert!(!svg_src.to_ascii_lowercase().contains("base64"));

    let rendered = render_installer_html(&icon_uri);
    assert!(rendered.contains("Content-Security-Policy"));
    assert!(rendered.contains("data:image/svg+xml;base64,"));
    assert!(!rendered.contains("__PHENCORD_ICON_DATA_URI__"));
    assert!(!rendered.contains("__PHENCORD_INSTALLER_CSS__"));
    assert!(!rendered.contains("__PHENCORD_INSTALLER_JS__"));
    assert!(!rendered.contains("innerHTML"));
    assert!(!INSTALLER_HTML.contains("innerHTML"));
    assert!(!INSTALLER_JS.contains("innerHTML"));
    assert!(INSTALLER_JS.contains("snapshot.os === 'macos'"));
    assert!(INSTALLER_JS.contains("key === 'q'"));
    assert!(INSTALLER_JS.contains("isNonAsciiChar"));
    let quit_cmd: IpcCommand = serde_json::from_str(r#"{"action":"quit"}"#).unwrap();
    assert!(!quit_cmd.requires_in_flight_guard());
}
