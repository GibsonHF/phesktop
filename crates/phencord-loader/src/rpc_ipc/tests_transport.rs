//! Transport-level tests for `rpc_ipc`: partial reads, reuse after timeout, write deadlines,
//! busy-endpoint connect deadlines, cancellation, and Windows handle hygiene.

use std::io::{ErrorKind, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::protocol::{IpcConn, IPC_OP_FRAME};
use super::tests_server::{ready_frame, run_bounded, write_wire_frame, ScriptedServer};
#[cfg(any(windows, target_os = "linux"))]
use super::tests_server::unique_ipc_path;
use super::transport::{CancelSignal, RpcEndpoint};
use super::encode_ipc_frame;

#[test]
fn partial_read_reassembles_fragmented_frame() {
    let wire = encode_ipc_frame(IPC_OP_FRAME, &ready_frame()).expect("encode");
    let expected_len = wire.len() - 8;
    let srv = ScriptedServer::spawn(
        "frag-read",
        vec![Box::new(move |s| {
            for chunk in [&wire[..3], &wire[3..11], &wire[11..]] {
                let _ = s.write_all(chunk);
                let _ = s.flush();
                std::thread::sleep(Duration::from_millis(35));
            }
            s.wait_until_client_closes();
        })],
    );
    let ep = RpcEndpoint::Path(srv.path.clone());
    let (op, body) = run_bounded(Duration::from_secs(2), "partial_read", move || {
        let cancel = CancelSignal::new();
        let mut conn = IpcConn::connect_endpoint(&ep, Duration::from_secs(1), &cancel).unwrap();
        conn.read_frame(Duration::from_secs(1), &cancel)
            .expect("fragmented frame within deadline must assemble cleanly")
    });
    assert_eq!(op, IPC_OP_FRAME);
    assert_eq!(body.len(), expected_len);
    let parsed: Value = serde_json::from_slice(&body).expect("valid JSON body");
    assert_eq!(parsed["evt"].as_str(), Some("READY"));
    srv.join();
}

#[test]
fn read_timeout_leaves_transport_consistent() {
    let srv = ScriptedServer::spawn(
        "reuse-after-timeout",
        vec![Box::new(|s| {
            std::thread::sleep(Duration::from_millis(450));
            let _ = write_wire_frame(s, IPC_OP_FRAME, &ready_frame());
            s.wait_until_client_closes();
        })],
    );
    let ep = RpcEndpoint::Path(srv.path.clone());
    let (first, second) = run_bounded(Duration::from_secs(4), "reuse-after-timeout", move || {
        let cancel = CancelSignal::new();
        let mut conn = IpcConn::connect_endpoint(&ep, Duration::from_secs(1), &cancel).unwrap();
        let first = conn
            .read_frame(Duration::from_millis(100), &cancel)
            .map(|_| ())
            .map_err(|e| e.kind());
        let second = conn
            .read_frame(Duration::from_secs(2), &cancel)
            .map(|(op, _)| op)
            .map_err(|e| e.kind());
        (first, second)
    });
    assert_eq!(first, Err(ErrorKind::TimedOut));
    assert_eq!(second, Ok(IPC_OP_FRAME), "second read after timeout must succeed intact");
    srv.join();
}

#[test]
fn blocked_write_hits_write_deadline() {
    let (release_tx, release_rx) = mpsc::channel();
    let srv = ScriptedServer::spawn(
        "blocked-write",
        vec![Box::new(move |_s| {
            // Intentionally never read so the kernel pipe/socket buffer fills up.
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
        })],
    );
    let ep = RpcEndpoint::Path(srv.path.clone());
    let (err, elapsed) = run_bounded(Duration::from_secs(3), "blocked_write", move || {
        let cancel = CancelSignal::new();
        let mut conn = IpcConn::connect_endpoint(&ep, Duration::from_secs(1), &cancel).unwrap();
        let payload = json!({ "pad": "x".repeat(64 * 1024) });
        for _ in 0..64 {
            let t0 = Instant::now();
            if let Err(err) =
                conn.write_frame(IPC_OP_FRAME, &payload, Duration::from_millis(180), &cancel)
            {
                return (err, t0.elapsed());
            }
        }
        panic!("expected kernel send buffer to fill and hit write deadline");
    });
    let _ = release_tx.send(());
    assert_eq!(err.kind(), ErrorKind::TimedOut, "expected TimedOut, got {err:?}");
    assert!(
        elapsed >= Duration::from_millis(100) && elapsed < Duration::from_millis(1500),
        "write deadline elapsed {elapsed:?}"
    );
    srv.join();
}

#[test]
fn connect_deadline_bounds_busy_endpoint() {
    #[cfg(windows)]
    {
        use crate::win_pipe_test::spawn_busy_single_instance_pipe;

        let path1 = unique_ipc_path("busy-timeout");
        let (srv1, holder1) =
            spawn_busy_single_instance_pipe(path1.clone(), Duration::from_millis(2500), false);
        let t0 = Instant::now();
        let err = run_bounded(Duration::from_millis(1500), "busy-pipe-connect", move || {
            let c = CancelSignal::new();
            IpcConn::connect_endpoint(&RpcEndpoint::Path(path1), Duration::from_millis(200), &c)
                .err()
                .expect("busy pipe must time out")
        });
        let elapsed = t0.elapsed();
        assert_eq!(err.kind(), ErrorKind::TimedOut, "expected TimedOut, got {err:?}");
        assert!(
            elapsed >= Duration::from_millis(140) && elapsed < Duration::from_millis(1000),
            "connect deadline elapsed {elapsed:?}"
        );
        let _ = srv1.join();
        let _ = holder1.join();

        let path2 = unique_ipc_path("busy-recover");
        let (srv2, holder2) =
            spawn_busy_single_instance_pipe(path2.clone(), Duration::from_millis(120), true);
        let conn = run_bounded(Duration::from_secs(2), "busy-pipe-recover", move || {
            let c = CancelSignal::new();
            IpcConn::connect_endpoint(&RpcEndpoint::Path(path2), Duration::from_millis(1000), &c)
                .expect("pipe freeing before deadline must connect")
        });
        conn.close();
        let _ = srv2.join();
        let _ = holder2.join();
    }

    #[cfg(unix)]
    {
        use super::transport_unix::{retry_busy_with, BusyRound, CancelSignal as UnixCancel};
        use std::sync::Arc;

        // Directly exercise the production busy-retry loop on both macOS and Linux.
        let t0 = Instant::now();
        let err = run_bounded(Duration::from_millis(1500), "unix-busy-deadline", || {
            let c = UnixCancel::new();
            retry_busy_with::<()>(Instant::now() + Duration::from_millis(180), &c, |_| {
                BusyRound::Busy
            })
            .expect_err("perpetually busy socket must time out")
        });
        let elapsed = t0.elapsed();
        assert_eq!(err.kind(), ErrorKind::TimedOut);
        assert!(
            elapsed >= Duration::from_millis(130) && elapsed < Duration::from_millis(1000),
            "unix busy retry deadline elapsed {elapsed:?}"
        );

        let cancel = Arc::new(UnixCancel::new());
        let c_bg = Arc::clone(&cancel);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            c_bg.cancel();
        });
        let t1 = Instant::now();
        let cerr = run_bounded(Duration::from_secs(2), "unix-busy-cancel", move || {
            retry_busy_with::<()>(Instant::now() + Duration::from_secs(3), &cancel, |_| {
                BusyRound::Busy
            })
            .expect_err("cancel must interrupt busy retry")
        });
        assert_eq!(cerr.kind(), ErrorKind::Interrupted);
        assert!(t1.elapsed() < Duration::from_millis(700));

        #[cfg(target_os = "linux")]
        {
            let path_full = unique_ipc_path("linux-backlog");
            let _ = std::fs::remove_file(&path_full);
            let listener = std::os::unix::net::UnixListener::bind(&path_full).expect("bind");
            rustix::net::listen(&listener, 1).expect("tighten backlog to 1");
            let _c1 = std::os::unix::net::UnixStream::connect(&path_full).expect("c1");
            let _c2 = std::os::unix::net::UnixStream::connect(&path_full).expect("c2");
            let p_c = path_full.clone();
            let t2 = Instant::now();
            let err = run_bounded(Duration::from_millis(1500), "linux-backlog", move || {
                let c = CancelSignal::new();
                IpcConn::connect_endpoint(&RpcEndpoint::Path(p_c), Duration::from_millis(180), &c)
                    .err()
                    .expect("full backlog must time out")
            });
            let _ = std::fs::remove_file(&path_full);
            assert_eq!(err.kind(), ErrorKind::TimedOut);
            assert!(
                t2.elapsed() >= Duration::from_millis(120) && t2.elapsed() < Duration::from_millis(1200)
            );
        }
    }
}

#[cfg(windows)]
#[test]
fn cancel_interrupts_busy_pipe_wait() {
    use std::sync::Arc;

    let path = unique_ipc_path("busy-cancel");
    let (srv, holder) = crate::win_pipe_test::spawn_busy_single_instance_pipe(
        path.clone(),
        Duration::from_millis(2500),
        false,
    );
    let cancel = Arc::new(CancelSignal::new());
    let c2 = Arc::clone(&cancel);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        c2.cancel();
    });
    let t0 = Instant::now();
    let kind = run_bounded(Duration::from_secs(4), "cancel_busy_pipe", move || {
        IpcConn::connect_endpoint(&RpcEndpoint::Path(path), Duration::from_secs(2), &cancel)
            .err()
            .map(|e| e.kind())
    });
    assert_eq!(kind, Some(ErrorKind::Interrupted));
    assert!(t0.elapsed() < Duration::from_millis(800), "cancel took {:?}", t0.elapsed());
    let _ = srv.join();
    let _ = holder.join();
}

#[cfg(windows)]
#[test]
fn transport_releases_handles() {
    let n = 25usize;
    let srv = ScriptedServer::spawn(
        "handle-leak",
        (0..n)
            .map(|_| -> super::tests_server::ConnHandler {
                Box::new(|s| s.wait_until_client_closes())
            })
            .collect(),
    );
    let path = srv.path.clone();
    let _ = CancelSignal::new();
    let before = crate::win_pipe_test::process_handle_count();
    run_bounded(Duration::from_secs(8), "transport_releases_handles", move || {
        for _ in 0..n {
            let cancel = CancelSignal::new();
            let mut conn = IpcConn::connect_endpoint(
                &RpcEndpoint::Path(path.clone()),
                Duration::from_secs(1),
                &cancel,
            )
            .expect("connect");
            let _ = conn.read_frame(Duration::from_millis(20), &cancel);
            conn.close();
        }
    });
    std::thread::sleep(Duration::from_millis(200));
    let after = crate::win_pipe_test::process_handle_count();
    assert!(
        after < before + 5,
        "handles grew from {before} to {after} after {n} connections"
    );
    srv.join();
}
