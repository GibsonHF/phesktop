//! Protocol encoding, frame-cap, and read/deadline unit tests for `rpc_ipc`.

use std::io::{ErrorKind, Write};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::protocol::{send_set_activity, IpcConn, IPC_OP_FRAME, MAX_IPC_FRAME_BYTES};
use super::tests_server::{
    accepted_frame, read_wire_frame, ready_frame, run_bounded, write_wire_frame, ScriptedServer,
};
use super::transport::{CancelSignal, ConnectError, RpcEndpoint, RpcTimeouts};
use super::{encode_ipc_frame, is_safe_music_api_url, reply_error, to_ipc_activity_payload};

#[test]
fn encodes_discord_ipc_wire_frame_and_converts_buttons() {
    let raw = json!({
        "name": "Phencord",
        "details": "Coding Rust",
        "state": "In Phoenix",
        "type": 0,
        "buttons": ["Repo"],
        "metadata": { "button_urls": ["https://github.com/GibsonHF/phesktop"] }
    });
    let ipc = to_ipc_activity_payload(&raw);
    assert_eq!(ipc["buttons"][0]["label"].as_str(), Some("Repo"));
    assert_eq!(
        ipc["buttons"][0]["url"].as_str(),
        Some("https://github.com/GibsonHF/phesktop")
    );
    assert!(ipc.get("metadata").is_none());

    let frame = encode_ipc_frame(IPC_OP_FRAME, &ipc).expect("valid frame");
    assert_eq!(
        u32::from_le_bytes(frame[0..4].try_into().unwrap()),
        IPC_OP_FRAME
    );
    let len = u32::from_le_bytes(frame[4..8].try_into().unwrap()) as usize;
    assert_eq!(len, frame.len() - 8);
}

#[test]
fn discord_refusals_are_read_from_the_reply() {
    let frame = |v: Value| serde_json::to_vec(&v).unwrap();
    let close = frame(json!({ "code": 4000, "message": "Invalid Client ID" }));
    assert_eq!(
        reply_error(2, &close).as_deref(),
        Some("Invalid Client ID (4000)")
    );
    let error = frame(json!({
        "cmd": "SET_ACTIVITY",
        "evt": "ERROR",
        "data": { "code": 4000, "message": "child \"activity\" fails" },
    }));
    assert_eq!(
        reply_error(IPC_OP_FRAME, &error).as_deref(),
        Some("child \"activity\" fails (4000)")
    );
    let ready = frame(json!({ "cmd": "DISPATCH", "evt": "READY", "data": {} }));
    assert_eq!(reply_error(IPC_OP_FRAME, &ready), None);
    let accepted = frame(json!({ "cmd": "SET_ACTIVITY", "evt": null, "data": {} }));
    assert_eq!(reply_error(IPC_OP_FRAME, &accepted), None);
    assert_eq!(reply_error(4, b"{}"), None);
    assert_eq!(
        reply_error(2, b"not json").as_deref(),
        Some("no reason given")
    );
}

#[test]
fn music_api_url_guard_rejects_ssrf_and_non_https() {
    assert!(is_safe_music_api_url(
        "https://api.listenbrainz.org/1/user/test/playing-now"
    ));
    assert!(is_safe_music_api_url("https://ws.audioscrobbler.com/2.0/"));
    for bad in [
        "http://api.listenbrainz.org/1/user/test",
        "https://localhost/api",
        "https://localhost./api",
        "https://foo.localhost/api",
        "https://intranet/api",
        "https://127.0.0.1/api",
        "https://127.1/api",
        "https://0177.0.0.1/api",
        "https://0x7f.0.0.1/api",
        "https://100.64.0.1/api",
        "https://169.254.169.254/latest/meta-data",
        "https://192.168.1.5/api",
        "https://[::1]/api",
        "https://[::ffff:127.0.0.1]/api",
        "https://[::ffff:169.254.169.254]/api",
        "https://[::127.0.0.1]/api",
        "https://[fd00::1]/api",
        "https://[fe80::1]/api",
        "file:///etc/passwd",
    ] {
        assert!(!is_safe_music_api_url(bad), "expected rejection: {bad:?}");
    }
}

#[test]
fn oversized_frame_length_rejected_before_allocating() {
    let over_one = (MAX_IPC_FRAME_BYTES as u32) + 1;
    let srv = ScriptedServer::spawn(
        "oversized",
        vec![
            Box::new(|s| {
                let mut hdr = [0u8; 8];
                hdr[..4].copy_from_slice(&IPC_OP_FRAME.to_le_bytes());
                hdr[4..].copy_from_slice(&u32::MAX.to_le_bytes());
                let _ = s.write_all(&hdr);
                let _ = s.flush();
                s.wait_until_client_closes();
            }),
            Box::new(move |s| {
                let mut hdr = [0u8; 8];
                hdr[..4].copy_from_slice(&IPC_OP_FRAME.to_le_bytes());
                hdr[4..].copy_from_slice(&over_one.to_le_bytes());
                let _ = s.write_all(&hdr);
                let _ = s.flush();
                s.wait_until_client_closes();
            }),
        ],
    );
    let ep = RpcEndpoint::Path(srv.path.clone());
    for label in ["u32-max", "cap-plus-one"] {
        let ep_c = ep.clone();
        let err = run_bounded(Duration::from_secs(2), label, move || {
            let cancel = CancelSignal::new();
            let mut conn = IpcConn::connect_endpoint(&ep_c, Duration::from_secs(1), &cancel)
                .expect("connect");
            conn.read_frame(Duration::from_millis(500), &cancel)
                .expect_err("oversized frame header must fail before allocating")
        });
        assert_eq!(err.kind(), ErrorKind::InvalidData, "{label}: {err:?}");
    }
    srv.join();
}

#[test]
fn silent_server_hits_read_deadline() {
    let srv = ScriptedServer::spawn(
        "silent",
        vec![Box::new(|s| {
            let _ = read_wire_frame(s);
            s.wait_until_client_closes();
        })],
    );
    let endpoint = RpcEndpoint::Path(srv.path.clone());
    let timeouts = RpcTimeouts {
        connect: Duration::from_millis(500),
        handshake_read: Duration::from_millis(180),
        set_activity_read: Duration::from_millis(180),
        ping_read: Duration::from_millis(180),
        write: Duration::from_millis(500),
        close: Duration::from_millis(200),
    };
    let t0 = Instant::now();
    let res = run_bounded(Duration::from_secs(2), "silent_server_hits_read_deadline", move || {
        let cancel = CancelSignal::new();
        IpcConn::connect_and_handshake(&endpoint, "12345", &timeouts, &cancel)
    });
    let elapsed = t0.elapsed();
    match res {
        Err(ConnectError::Transport(err)) => assert_eq!(err.kind(), ErrorKind::TimedOut),
        Ok(_) => panic!("silent server must not succeed"),
        Err(other) => panic!("expected Transport(TimedOut), got {other:?}"),
    }
    assert!(
        elapsed >= Duration::from_millis(120) && elapsed < Duration::from_millis(1500),
        "silent read elapsed {elapsed:?}"
    );
    srv.join();
}

#[test]
fn half_frame_and_trickle_server_hits_whole_frame_deadline() {
    let srv = ScriptedServer::spawn(
        "half",
        vec![
            Box::new(|s| {
                let _ = s.write_all(&1u32.to_le_bytes());
                let _ = s.flush();
                s.wait_until_client_closes();
            }),
            Box::new(|s| {
                let mut partial = Vec::new();
                partial.extend_from_slice(&IPC_OP_FRAME.to_le_bytes());
                partial.extend_from_slice(&32u32.to_le_bytes());
                partial.extend_from_slice(b"0123456789abcdef");
                for &b in &partial {
                    if s.write_all(&[b]).is_err() {
                        break;
                    }
                    let _ = s.flush();
                    std::thread::sleep(Duration::from_millis(60));
                }
                s.wait_until_client_closes();
            }),
        ],
    );
    let endpoint = RpcEndpoint::Path(srv.path.clone());
    for case in ["partial-header", "trickle-body"] {
        let ep = endpoint.clone();
        let t0 = Instant::now();
        let err = run_bounded(Duration::from_secs(2), case, move || {
            let cancel = CancelSignal::new();
            let mut conn = IpcConn::connect_endpoint(&ep, Duration::from_secs(1), &cancel)
                .expect("connect half-frame server");
            conn.read_frame(Duration::from_millis(220), &cancel)
                .expect_err("half frame must time out")
        });
        let elapsed = t0.elapsed();
        assert_eq!(err.kind(), ErrorKind::TimedOut, "{case}: {err:?}");
        assert!(
            elapsed >= Duration::from_millis(150) && elapsed < Duration::from_millis(1500),
            "{case}: elapsed {elapsed:?}"
        );
    }
    srv.join();
}

#[test]
fn handshake_set_activity_and_ping_use_distinct_deadlines() {
    let srv = ScriptedServer::spawn(
        "three-deadlines",
        vec![Box::new(|s| {
            let _ = read_wire_frame(s);
            std::thread::sleep(Duration::from_millis(360));
            let _ = write_wire_frame(s, IPC_OP_FRAME, &ready_frame());
            let _ = read_wire_frame(s);
            std::thread::sleep(Duration::from_millis(220));
            let _ = write_wire_frame(s, IPC_OP_FRAME, &accepted_frame());
            let _ = read_wire_frame(s); // ping -> never answered
            s.wait_until_client_closes();
        })],
    );
    let ep = RpcEndpoint::Path(srv.path.clone());
    let timeouts = RpcTimeouts {
        connect: Duration::from_secs(1),
        handshake_read: Duration::from_millis(900),
        set_activity_read: Duration::from_millis(550),
        ping_read: Duration::from_millis(110),
        write: Duration::from_secs(1),
        close: Duration::from_millis(200),
    };
    let (ping_err, ping_elapsed) = run_bounded(Duration::from_secs(3), "three-deadlines", move || {
        let cancel = CancelSignal::new();
        let mut conn = IpcConn::connect_and_handshake(&ep, "999", &timeouts, &cancel)
            .expect("slow handshake within handshake_read must succeed");
        let mut nonce = 0u64;
        assert_eq!(
            send_set_activity(&mut conn, Some(&json!({"name": "Test"})), &mut nonce, &timeouts, &cancel)
                .expect("slow SET_ACTIVITY within set_activity_read must succeed"),
            None
        );
        let t0 = Instant::now();
        let err = conn
            .ping(&timeouts, &cancel)
            .expect_err("stalled ping must hit tighter ping_read deadline");
        (err, t0.elapsed())
    });
    assert_eq!(ping_err.kind(), ErrorKind::TimedOut);
    assert!(
        ping_elapsed >= Duration::from_millis(70) && ping_elapsed < Duration::from_millis(450),
        "ping_read elapsed {ping_elapsed:?} (should not wait for set_activity_read)"
    );
    srv.join();
}
