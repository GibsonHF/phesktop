//! Worker lifecycle, exponential backoff, refusal delay, no-overlap, and clean shutdown tests.

use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::protocol::{IPC_OP_CLOSE, IPC_OP_FRAME};
use super::tests_server::{
    read_wire_frame, ready_frame, serve_handshake_and_activity, unique_ipc_path, write_wire_frame,
    ConcurrentServer, ScriptedServer,
};
use super::transport::{RpcEndpoint, RpcTimeouts};
use super::worker::{BackoffConfig, ReconnectBackoff, RpcController, RpcTiming};
use super::CustomRpcSnapshot;

#[test]
fn backoff_schedule_doubles_and_caps_above_discord_throttle() {
    let cfg = BackoffConfig::PRODUCTION;
    assert!(
        cfg.max > Duration::from_secs(30),
        "backoff cap must exceed Discord's 30 s per-app throttle refill window"
    );
    assert!(
        RpcTimeouts::PRODUCTION.handshake_read > Duration::from_secs(30),
        "handshake deadline must cover Discord's 30 s per-app throttle queue"
    );
    assert!(
        RpcTimeouts::PRODUCTION.set_activity_read >= Duration::from_secs(15),
        "SET_ACTIVITY deadline must cover slow external-assets lookups"
    );
    assert!(
        RpcTimeouts::PRODUCTION.ping_read < RpcTimeouts::PRODUCTION.set_activity_read
            && RpcTimeouts::PRODUCTION.set_activity_read < RpcTimeouts::PRODUCTION.handshake_read,
        "deadlines must order ping_read < set_activity_read < handshake_read"
    );

    let mut b = ReconnectBackoff::default();
    let now = Instant::now();
    let seq: Vec<u64> = (0..6)
        .map(|_| b.record_transport_failure(now, &cfg).as_secs())
        .collect();
    assert_eq!(seq, vec![5, 10, 20, 40, 60, 60]);

    b.reset();
    assert_eq!(b.record_refused(now, &cfg), Duration::from_secs(30));
    assert_eq!(b.record_transport_failure(now, &cfg), Duration::from_secs(10));
    b.reset();
    assert_eq!(b.record_transport_failure(now, &cfg), Duration::from_secs(5));
}

#[test]
fn worker_recovers_after_stall_with_exponential_backoff() {
    let seen_activities: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let (done_tx, done_rx) = mpsc::channel();
    let seen1 = Arc::clone(&seen_activities);
    let seen4 = Arc::clone(&seen_activities);

    let srv = ScriptedServer::spawn(
        "backoff-recover",
        vec![
            Box::new(move |s| {
                if let Some(req) = serve_handshake_and_activity(s) {
                    seen1.lock().unwrap().push(req);
                }
                let _ = read_wire_frame(s); // ping -> intentionally no reply
                s.wait_until_client_closes();
            }),
            Box::new(|s| {
                let _ = read_wire_frame(s);
                s.wait_until_client_closes();
            }),
            Box::new(|s| {
                let _ = read_wire_frame(s);
                s.wait_until_client_closes();
            }),
            Box::new(move |s| {
                if let Some(req) = serve_handshake_and_activity(s) {
                    seen4.lock().unwrap().push(req);
                    let _ = done_tx.send(());
                }
                s.wait_until_client_closes();
            }),
        ],
    );

    let timing = RpcTiming {
        timeouts: RpcTimeouts {
            connect: Duration::from_millis(300),
            handshake_read: Duration::from_millis(120),
            set_activity_read: Duration::from_millis(120),
            ping_read: Duration::from_millis(120),
            write: Duration::from_millis(300),
            close: Duration::from_millis(150),
        },
        backoff: BackoffConfig {
            initial: Duration::from_millis(150),
            max: Duration::from_millis(1200),
            refused_retry: Duration::from_millis(400),
            poll_interval: Duration::from_millis(80),
            music_poll_interval: Duration::from_secs(60),
        },
    };
    let ctrl = RpcController::new_for_test(RpcEndpoint::Path(srv.path.clone()), timing);
    ctrl.update_custom_rpc(CustomRpcSnapshot {
        active: true,
        app_id: "123456789".to_owned(),
        activity: Some(json!({ "name": "Phencord", "details": "Recover test" })),
    });

    done_rx
        .recv_timeout(Duration::from_secs(6))
        .expect("worker must recover and re-send activity after stalls");
    ctrl.update_custom_rpc(CustomRpcSnapshot::default());
    assert!(ctrl.wait_worker_stopped(Duration::from_secs(2)));

    let times = srv.connect_times.lock().unwrap().clone();
    assert_eq!(times.len(), 4);
    let gap_2_to_3 = times[2].saturating_duration_since(times[1]);
    let gap_3_to_4 = times[3].saturating_duration_since(times[2]);
    assert!(
        gap_3_to_4 > gap_2_to_3 + Duration::from_millis(80),
        "expected growing exponential backoff: gap_2_to_3={gap_2_to_3:?}, gap_3_to_4={gap_3_to_4:?}"
    );
    assert_eq!(seen_activities.lock().unwrap().len(), 2);
    srv.join();
}

#[test]
fn worker_refused_app_waits_refused_retry_not_transport_backoff() {
    let (second_tx, second_rx) = mpsc::channel();
    let srv = ScriptedServer::spawn(
        "refused-retry",
        vec![
            Box::new(|s| {
                let _ = read_wire_frame(s);
                let _ = write_wire_frame(
                    s,
                    IPC_OP_CLOSE,
                    &json!({ "code": 4000, "message": "Invalid Client ID" }),
                );
                s.wait_until_client_closes();
            }),
            Box::new(move |s| {
                let _ = second_tx.send(());
                let _ = read_wire_frame(s);
                s.wait_until_client_closes();
            }),
        ],
    );

    let timing = RpcTiming {
        timeouts: RpcTimeouts {
            connect: Duration::from_millis(300),
            handshake_read: Duration::from_millis(300),
            set_activity_read: Duration::from_millis(300),
            ping_read: Duration::from_millis(300),
            write: Duration::from_millis(300),
            close: Duration::from_millis(150),
        },
        backoff: BackoffConfig {
            initial: Duration::from_millis(60),
            max: Duration::from_millis(1000),
            refused_retry: Duration::from_millis(380),
            poll_interval: Duration::from_millis(100),
            music_poll_interval: Duration::from_secs(60),
        },
    };
    let ctrl = RpcController::new_for_test(RpcEndpoint::Path(srv.path.clone()), timing);
    ctrl.update_custom_rpc(CustomRpcSnapshot {
        active: true,
        app_id: "999999999".to_owned(),
        activity: Some(json!({ "name": "BadApp" })),
    });

    second_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("worker must retry refused app after refused_retry");
    ctrl.update_custom_rpc(CustomRpcSnapshot::default());
    assert!(ctrl.wait_worker_stopped(Duration::from_secs(2)));

    let times = srv.connect_times.lock().unwrap().clone();
    assert_eq!(times.len(), 2);
    let gap = times[1].saturating_duration_since(times[0]);
    assert!(
        gap >= Duration::from_millis(300),
        "CLOSE refusal retried too quickly ({gap:?}); expected >= refused_retry (380 ms)"
    );
    srv.join();
}

#[test]
fn worker_app_id_change_cancels_stalled_handshake_immediately() {
    let (blocked_tx, blocked_rx) = mpsc::channel();
    let (switched_tx, switched_rx) = mpsc::channel();
    let srv = ScriptedServer::spawn(
        "app-switch",
        vec![
            Box::new(move |s| {
                let _ = read_wire_frame(s);
                let _ = blocked_tx.send(());
                s.wait_until_client_closes();
            }),
            Box::new(move |s| {
                let (_, hs) = read_wire_frame(s).expect("handshake 2");
                let _ = write_wire_frame(s, IPC_OP_FRAME, &ready_frame());
                let _ = read_wire_frame(s);
                let _ = write_wire_frame(s, IPC_OP_FRAME, &super::tests_server::accepted_frame());
                let _ = switched_tx.send(hs["client_id"].as_str().unwrap_or_default().to_owned());
                s.wait_until_client_closes();
            }),
        ],
    );

    let timing = RpcTiming {
        timeouts: RpcTimeouts {
            connect: Duration::from_secs(2),
            handshake_read: Duration::from_secs(10),
            set_activity_read: Duration::from_secs(10),
            ping_read: Duration::from_secs(10),
            write: Duration::from_secs(2),
            close: Duration::from_millis(200),
        },
        backoff: BackoffConfig {
            initial: Duration::from_secs(10),
            max: Duration::from_secs(60),
            refused_retry: Duration::from_secs(30),
            poll_interval: Duration::from_secs(5),
            music_poll_interval: Duration::from_secs(60),
        },
    };
    let ctrl = RpcController::new_for_test(RpcEndpoint::Path(srv.path.clone()), timing);
    ctrl.update_custom_rpc(CustomRpcSnapshot {
        active: true,
        app_id: "111111111".to_owned(),
        activity: Some(json!({ "name": "OldApp" })),
    });
    blocked_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("worker must reach blocked handshake 1");
    std::thread::sleep(Duration::from_millis(40));

    let t0 = Instant::now();
    ctrl.update_custom_rpc(CustomRpcSnapshot {
        active: true,
        app_id: "222222222".to_owned(),
        activity: Some(json!({ "name": "NewApp" })),
    });
    let new_id = switched_rx
        .recv_timeout(Duration::from_millis(1500))
        .expect("app_id change must cancel stalled 10s handshake immediately");
    assert_eq!(new_id, "222222222");
    assert!(t0.elapsed() < Duration::from_millis(1200));

    ctrl.update_custom_rpc(CustomRpcSnapshot::default());
    assert!(ctrl.wait_worker_stopped(Duration::from_secs(2)));
    srv.join();
}

#[test]
fn worker_closes_old_connection_before_opening_replacement() {
    let conn1_eof = Arc::new(Mutex::new(None::<Instant>));
    let conn2_accept = Arc::new(Mutex::new(None::<Instant>));
    let (done_tx, done_rx) = mpsc::channel();
    let eof_c = Arc::clone(&conn1_eof);
    let acc_c = Arc::clone(&conn2_accept);

    let srv = ConcurrentServer::spawn(
        "no-overlap",
        vec![
            Box::new(move |s| {
                let _ = read_wire_frame(s);
                let _ = write_wire_frame(s, IPC_OP_FRAME, &ready_frame());
                let _ = read_wire_frame(s); // SET_ACTIVITY -> stall past set_activity_read
                s.wait_until_client_closes();
                *eof_c.lock().unwrap() = Some(Instant::now());
            }),
            Box::new(move |s| {
                *acc_c.lock().unwrap() = Some(Instant::now());
                if serve_handshake_and_activity(s).is_some() {
                    let _ = done_tx.send(());
                }
                s.wait_until_client_closes();
            }),
        ],
    );

    let timing = RpcTiming {
        timeouts: RpcTimeouts {
            connect: Duration::from_millis(500),
            handshake_read: Duration::from_millis(500),
            set_activity_read: Duration::from_millis(140),
            ping_read: Duration::from_millis(140),
            write: Duration::from_millis(500),
            close: Duration::from_millis(150),
        },
        backoff: BackoffConfig {
            initial: Duration::from_millis(180),
            max: Duration::from_millis(1000),
            refused_retry: Duration::from_millis(400),
            poll_interval: Duration::from_millis(100),
            music_poll_interval: Duration::from_secs(60),
        },
    };
    let ctrl = RpcController::new_for_test(RpcEndpoint::Path(srv.path.clone()), timing);
    ctrl.update_custom_rpc(CustomRpcSnapshot {
        active: true,
        app_id: "123456789".to_owned(),
        activity: Some(json!({ "name": "NoOverlap" })),
    });

    done_rx
        .recv_timeout(Duration::from_secs(4))
        .expect("replacement connection must recover after stall");
    ctrl.update_custom_rpc(CustomRpcSnapshot::default());
    assert!(ctrl.wait_worker_stopped(Duration::from_secs(2)));
    let max_conc = srv.max_concurrent.load(Ordering::SeqCst);
    srv.join();

    let t_eof = conn1_eof.lock().unwrap().expect("conn 1 must observe EOF");
    let t_acc = conn2_accept.lock().unwrap().expect("conn 2 must connect");
    assert_eq!(max_conc, 1, "old and replacement connections must never overlap");
    assert!(t_eof <= t_acc, "conn 1 EOF ({t_eof:?}) must precede conn 2 accept ({t_acc:?})");
}

#[test]
fn worker_shuts_down_promptly_while_blocked_in_read_and_respawns() {
    let (blocked_tx, blocked_rx) = mpsc::channel();
    let (recovered_tx, recovered_rx) = mpsc::channel();

    let srv = ScriptedServer::spawn(
        "shutdown-read",
        vec![
            Box::new(move |s| {
                let _ = read_wire_frame(s);
                let _ = blocked_tx.send(());
                s.wait_until_client_closes();
            }),
            Box::new(move |s| {
                if serve_handshake_and_activity(s).is_some() {
                    let _ = recovered_tx.send(());
                }
                s.wait_until_client_closes();
            }),
        ],
    );

    let timing = RpcTiming {
        timeouts: RpcTimeouts {
            connect: Duration::from_secs(2),
            handshake_read: Duration::from_secs(10),
            set_activity_read: Duration::from_secs(10),
            ping_read: Duration::from_secs(10),
            write: Duration::from_secs(2),
            close: Duration::from_millis(200),
        },
        backoff: BackoffConfig {
            initial: Duration::from_secs(10),
            max: Duration::from_secs(60),
            refused_retry: Duration::from_secs(30),
            poll_interval: Duration::from_secs(5),
            music_poll_interval: Duration::from_secs(60),
        },
    };
    let ctrl = RpcController::new_for_test(RpcEndpoint::Path(srv.path.clone()), timing);
    let active_snap = CustomRpcSnapshot {
        active: true,
        app_id: "123456789".to_owned(),
        activity: Some(json!({ "name": "Phencord", "details": "Shutdown test" })),
    };

    ctrl.update_custom_rpc(active_snap.clone());
    blocked_rx.recv_timeout(Duration::from_secs(2)).expect("blocked handshake");
    std::thread::sleep(Duration::from_millis(40));

    let t0 = Instant::now();
    ctrl.update_custom_rpc(CustomRpcSnapshot::default());
    assert!(ctrl.wait_worker_stopped(Duration::from_secs(2)));
    assert!(t0.elapsed() < Duration::from_millis(1200));

    ctrl.update_custom_rpc(active_snap);
    recovered_rx.recv_timeout(Duration::from_secs(2)).expect("respawned worker");
    ctrl.update_custom_rpc(CustomRpcSnapshot::default());
    assert!(ctrl.wait_worker_stopped(Duration::from_secs(2)));
    srv.join();
}

#[test]
fn worker_shuts_down_promptly_while_sleeping_in_backoff() {
    let missing = unique_ipc_path("missing-backoff");
    let timing = RpcTiming {
        timeouts: RpcTimeouts {
            connect: Duration::from_millis(100),
            handshake_read: Duration::from_millis(100),
            set_activity_read: Duration::from_millis(100),
            ping_read: Duration::from_millis(100),
            write: Duration::from_millis(100),
            close: Duration::from_millis(100),
        },
        backoff: BackoffConfig {
            initial: Duration::from_secs(10),
            max: Duration::from_secs(60),
            refused_retry: Duration::from_secs(30),
            poll_interval: Duration::from_secs(5),
            music_poll_interval: Duration::from_secs(60),
        },
    };
    let ctrl = RpcController::new_for_test(RpcEndpoint::Path(missing), timing);
    ctrl.update_custom_rpc(CustomRpcSnapshot {
        active: true,
        app_id: "123456789".to_owned(),
        activity: Some(json!({ "name": "Phencord" })),
    });
    std::thread::sleep(Duration::from_millis(120));

    let t0 = Instant::now();
    ctrl.update_custom_rpc(CustomRpcSnapshot::default());
    assert!(ctrl.wait_worker_stopped(Duration::from_secs(1)));
    assert!(t0.elapsed() < Duration::from_millis(500));
}

#[test]
fn worker_shuts_down_promptly_while_blocked_in_frame_read() {
    let (blocked_tx, blocked_rx) = mpsc::channel();
    let srv = ScriptedServer::spawn(
        "shutdown-frame",
        vec![Box::new(move |s| {
            let _ = read_wire_frame(s);
            let _ = write_wire_frame(s, IPC_OP_FRAME, &ready_frame());
            let _ = read_wire_frame(s); // SET_ACTIVITY -> never answered
            let _ = blocked_tx.send(());
            s.wait_until_client_closes();
        })],
    );

    let timing = RpcTiming {
        timeouts: RpcTimeouts {
            connect: Duration::from_secs(2),
            handshake_read: Duration::from_secs(10),
            set_activity_read: Duration::from_secs(10),
            ping_read: Duration::from_secs(10),
            write: Duration::from_secs(2),
            close: Duration::from_secs(5),
        },
        backoff: BackoffConfig {
            initial: Duration::from_secs(10),
            max: Duration::from_secs(60),
            refused_retry: Duration::from_secs(30),
            poll_interval: Duration::from_secs(5),
            music_poll_interval: Duration::from_secs(60),
        },
    };
    let ctrl = RpcController::new_for_test(RpcEndpoint::Path(srv.path.clone()), timing);
    ctrl.update_custom_rpc(CustomRpcSnapshot {
        active: true,
        app_id: "123456789".to_owned(),
        activity: Some(json!({ "name": "Phencord", "details": "Frame stall" })),
    });
    blocked_rx.recv_timeout(Duration::from_secs(2)).expect("blocked frame read");
    std::thread::sleep(Duration::from_millis(40));

    let t0 = Instant::now();
    ctrl.update_custom_rpc(CustomRpcSnapshot::default());
    assert!(ctrl.wait_worker_stopped(Duration::from_secs(2)));
    assert!(t0.elapsed() < Duration::from_millis(1200));
    srv.join();
}
