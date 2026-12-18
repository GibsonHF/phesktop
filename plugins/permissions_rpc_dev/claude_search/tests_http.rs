use std::io::{Cursor, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use super::discord::Discord;
use super::format::{iso_timestamp, js_number, percent_decode, percent_encode, with_query};
use super::http::{self, parse_request, render_response, Body, Reply, MAX_BODY_BYTES};
use super::tests_support::{call, fast_app, get, raw_request, MockDiscord};

fn parse(raw: &str) -> std::io::Result<http::Request> {
    parse_request(&mut Cursor::new(raw.as_bytes().to_vec()))
}

#[test]
fn parse_request_decodes_path_query_and_lowercases_headers() {
    let request = parse(
        "GET /search?guild=1&content=hello%20world+again&empty= HTTP/1.1\r\nHost: 127.0.0.1:39017\r\nX-Thing:  value \r\n\r\n",
    )
    .unwrap();

    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/search");
    assert_eq!(request.params["guild"], "1");
    assert_eq!(request.params["content"], "hello world again");
    assert_eq!(request.param("empty"), None);
    assert_eq!(request.headers["x-thing"], "value");
}

#[test]
fn parse_request_reads_content_length_body_and_flags_oversized_bodies() {
    let request = parse("POST /send HTTP/1.1\r\nContent-Length: 4\r\n\r\nabcd").unwrap();
    assert_eq!(request.body, Body::Bytes(b"abcd".to_vec()));

    let oversized = format!(
        "POST /send HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
        MAX_BODY_BYTES + 1
    );
    assert_eq!(parse(&oversized).unwrap().body, Body::TooLarge);
}

#[test]
fn parse_request_rejects_malformed_input() {
    assert!(parse("\r\n").is_err());
    assert!(parse("GET\r\n\r\n").is_err());
    assert!(parse("GET / HTTP/1.1\r\nbroken header\r\n\r\n").is_err());
    assert!(parse("POST / HTTP/1.1\r\nContent-Length: 10\r\n\r\nabc").is_err());
}

#[test]
fn render_response_writes_status_line_length_and_json_body() {
    let bytes = render_response(&Reply::error(404, "Unknown endpoint"));
    let text = String::from_utf8(bytes).unwrap();

    assert!(text.starts_with("HTTP/1.1 404 Not Found\r\n"));
    assert!(text.contains("Content-Type: application/json\r\n"));
    assert!(text.contains("Connection: close\r\n"));
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    assert!(head.contains(&format!("Content-Length: {}", body.len())));
    assert_eq!(
        serde_json::from_str::<Value>(body).unwrap(),
        json!({ "error": "Unknown endpoint" })
    );
}

#[test]
fn percent_helpers_round_trip_and_keep_bad_escapes() {
    assert_eq!(percent_encode("a b&c=é"), "a%20b%26c%3D%C3%A9");
    assert_eq!(percent_decode("a%20b%26c%3D%C3%A9"), "a b&c=é");
    assert_eq!(percent_decode("100%"), "100%");
    assert_eq!(percent_decode("%zz+x"), "%zz x");
    assert_eq!(
        with_query(
            "/x",
            &[
                ("a", Some("1")),
                ("b", None),
                ("c", Some("")),
                ("d", Some("x y"))
            ]
        ),
        "/x?a=1&d=x%20y"
    );
    assert_eq!(with_query("/x", &[("a", None)]), "/x");
}

#[test]
fn js_number_matches_javascript_number_for_the_limit_parameter() {
    assert_eq!(js_number("25"), 25.0);
    assert_eq!(js_number(" 7 "), 7.0);
    assert_eq!(js_number("1e2"), 100.0);
    assert_eq!(js_number(""), 0.0);
    assert!(js_number("abc").is_nan());
    assert!(js_number("inf").is_nan());
    assert_eq!(js_number("2.5"), 2.5);
}

#[test]
fn iso_timestamp_formats_like_to_iso_string() {
    assert_eq!(iso_timestamp(0), "1970-01-01T00:00:00.000Z");
    assert_eq!(iso_timestamp(1_709_164_800_123), "2024-02-29T00:00:00.123Z");
    assert_eq!(iso_timestamp(1_767_225_599_999), "2025-12-31T23:59:59.999Z");
}

#[test]
fn route_rejects_foreign_hosts_and_origin_headers() {
    let app = fast_app();
    let discord = MockDiscord::new();

    let mut request = get("/guilds");
    request
        .headers
        .insert("host".into(), "evil.example:39017".into());
    let reply = call(&app, &discord, &request);
    assert_eq!(
        (reply.status, reply.body),
        (403, json!({ "error": "Forbidden host" }))
    );

    let mut request = get("/guilds");
    request.headers.remove("host");
    assert_eq!(call(&app, &discord, &request).status, 403);

    let mut request = get("/guilds");
    request
        .headers
        .insert("host".into(), "localhost:39017".into());
    assert_eq!(call(&app, &discord, &request).status, 200);

    let request = raw_request("GET", "/guilds", &[("Origin", "https://evil.example")], "");
    let reply = call(&app, &discord, &request);
    assert_eq!(reply.status, 403);
    assert_eq!(
        reply.body,
        json!({ "error": "Requests with an Origin header are not allowed" })
    );
}

#[test]
fn route_enforces_methods_and_unknown_endpoints() {
    let app = fast_app();
    let discord = MockDiscord::new();

    let reply = call(&app, &discord, &get("/send"));
    assert_eq!(
        (reply.status, reply.body),
        (405, json!({ "error": "Method not allowed, use POST" }))
    );

    let reply = call(&app, &discord, &raw_request("PUT", "/relay", &[], ""));
    assert_eq!(
        reply.body,
        json!({ "error": "Method not allowed, use GET, POST, DELETE" })
    );

    let reply = call(&app, &discord, &raw_request("POST", "/guilds", &[], ""));
    assert_eq!(
        reply.body,
        json!({ "error": "Method not allowed, use GET" })
    );

    let reply = call(&app, &discord, &get("/nope"));
    assert_eq!(
        (reply.status, reply.body),
        (404, json!({ "error": "Unknown endpoint" }))
    );
}

#[test]
fn route_reports_missing_parameters_before_touching_discord() {
    let app = fast_app();
    let discord = MockDiscord::new();
    let cases = [
        ("/channels", "Missing guild"),
        ("/channels?guild=", "Missing guild"),
        ("/members", "Missing guild"),
        ("/search", "Missing guild, or a DM channel"),
        ("/search?content=hi", "Missing guild, or a DM channel"),
        ("/messages", "Missing channel"),
        ("/pins", "Missing channel"),
        ("/threads", "Missing channel"),
    ];
    for (target, message) in cases {
        let reply = call(&app, &discord, &get(target));
        assert_eq!(
            (reply.status, reply.body),
            (400, json!({ "error": message })),
            "{target}"
        );
    }
    assert!(discord.rest_calls().is_empty());
}

#[test]
fn server_answers_over_a_real_loopback_socket_and_stops_cleanly() {
    let app = Arc::new(fast_app());
    let discord = MockDiscord::new();
    let shared: Arc<dyn Discord> = discord;
    let handle = http::start(0, app, shared).unwrap();
    let addr = handle.addr;
    assert!(addr.ip().is_loopback());

    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        stream,
        "GET /guilds HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
        addr.port()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200 OK"));
    assert!(response.ends_with("[]"));

    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(stream, "GET /guilds HTTP/1.1\r\nHost: example.com\r\n\r\n").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 403 Forbidden"));

    handle.stop();
    assert!(TcpStream::connect(addr).is_err());
}

#[test]
fn server_refuses_connections_beyond_the_cap() {
    let app = Arc::new(fast_app());
    let shared: Arc<dyn Discord> = MockDiscord::new();
    let handle = http::start(0, app, shared).unwrap();
    let addr = handle.addr;

    let idle: Vec<TcpStream> = (0..http::MAX_CONNECTIONS)
        .map(|_| TcpStream::connect(addr).unwrap())
        .collect();
    std::thread::sleep(Duration::from_millis(500));

    let mut extra = TcpStream::connect(addr).unwrap();
    extra
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut response = String::new();
    extra.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 429 Too Many Requests"));

    drop(idle);
    handle.stop();
}
