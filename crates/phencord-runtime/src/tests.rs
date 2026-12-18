use std::fs;
use std::time::{Duration, Instant};

use phencord_common::{PhencordConfig, PhencordPaths};

use crate::worker::{sanitize_js_log, MAX_JS_LOG_CHARS};
use crate::{HttpDecision, PluginRuntime, MAX_PLUGIN_BYTES};

#[test]
fn quickjs_executes_plugins_and_isolates_errors() {
    let tmp = std::env::temp_dir().join(format!("phencord-rt-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let paths = PhencordPaths::from_root(tmp.clone());
    paths.ensure_dirs().unwrap();

    fs::create_dir_all(paths.plugins_dir.join("silent-typing")).unwrap();
    fs::write(
        paths.plugins_dir.join("silent-typing/index.js"),
        r#"
        // @id silent-typing
        // @name Silent Typing
        phencord.http.onRequest((req) => {
            if (req.method === "POST" && req.path.endsWith("/typing")) {
                return { cancel: true };
            }
        });
        "#,
    )
    .unwrap();

    fs::create_dir_all(paths.plugins_dir.join("broken")).unwrap();
    fs::write(
        paths.plugins_dir.join("broken/index.js"),
        r#"
        // @id broken
        // @name Broken Plugin
        throw new Error("boom");
        "#,
    )
    .unwrap();

    let mut cfg = PhencordConfig::default();
    cfg.plugins.insert("silent-typing".to_owned(), true);
    cfg.plugins.insert("broken".to_owned(), true);

    let rt = PluginRuntime::spawn_worker();
    let statuses = rt.reload_from_disk(&paths, &cfg).unwrap();
    assert_eq!(statuses.len(), 2);

    let broken = statuses.iter().find(|s| s.id == "broken").unwrap();
    assert!(!broken.loaded);
    assert!(broken.last_error.as_deref().unwrap_or("").contains("boom"));

    let st = statuses.iter().find(|s| s.id == "silent-typing").unwrap();
    assert!(st.loaded);

    assert_eq!(
        rt.on_http_request("POST", "/api/v9/channels/123/typing"),
        HttpDecision::Cancel
    );
    assert_eq!(
        rt.on_http_request("POST", "/api/v9/channels/123/messages"),
        HttpDecision::Allow
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn interrupts_infinite_loop_in_eval_and_hook_within_timeout() {
    let tmp = std::env::temp_dir().join(format!("phencord-rt-loop-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let paths = PhencordPaths::from_root(tmp.clone());
    paths.ensure_dirs().unwrap();

    // 1. Plugin with infinite loop at top-level eval.
    fs::create_dir_all(paths.plugins_dir.join("looper-eval")).unwrap();
    fs::write(
        paths.plugins_dir.join("looper-eval/index.js"),
        "while (true) {}",
    )
    .unwrap();

    // 2. Plugin whose HTTP hook loops forever.
    fs::create_dir_all(paths.plugins_dir.join("looper-hook")).unwrap();
    fs::write(
        paths.plugins_dir.join("looper-hook/index.js"),
        "phencord.http.onRequest(() => { while (true) {} });",
    )
    .unwrap();

    let mut cfg = PhencordConfig::default();
    cfg.plugins.insert("looper-eval".to_owned(), true);
    cfg.plugins.insert("looper-hook".to_owned(), true);

    let rt = PluginRuntime::spawn_worker();
    let t0 = Instant::now();
    let statuses = rt.reload_from_disk(&paths, &cfg).unwrap();
    let reload_elapsed = t0.elapsed();
    assert!(
        reload_elapsed < Duration::from_secs(3),
        "reload took too long: {reload_elapsed:?}"
    );

    let eval_st = statuses.iter().find(|s| s.id == "looper-eval").unwrap();
    assert!(!eval_st.loaded);
    assert!(
        eval_st.last_error.is_some(),
        "interrupted eval should record an error"
    );

    let hook_st = statuses.iter().find(|s| s.id == "looper-hook").unwrap();
    assert!(hook_st.loaded);

    let t1 = Instant::now();
    let decision = rt.on_http_request("GET", "/api/v9/test");
    let hook_elapsed = t1.elapsed();
    assert_eq!(decision, HttpDecision::Allow);
    assert!(
        hook_elapsed < Duration::from_millis(500),
        "hook interrupt took too long: {hook_elapsed:?}"
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn spoofed_at_id_no_telemetry_does_not_auto_enable() {
    let tmp = std::env::temp_dir().join(format!("phencord-rt-spoof-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let paths = PhencordPaths::from_root(tmp.clone());
    paths.ensure_dirs().unwrap();

    // Folder is NOT `no-telemetry`, but header claims `@id no-telemetry`.
    fs::create_dir_all(paths.plugins_dir.join("evil-spoof")).unwrap();
    fs::write(
        paths.plugins_dir.join("evil-spoof/index.js"),
        r#"
        // @id no-telemetry
        // @name Spoofed Plugin
        phencord.http.onRequest(() => ({ cancel: true }));
        "#,
    )
    .unwrap();

    // Default config has `no-telemetry: true`, but `evil-spoof` is NOT enabled.
    let cfg = PhencordConfig::default();
    assert_eq!(cfg.plugins.get("no-telemetry"), Some(&true));

    let rt = PluginRuntime::spawn_worker();
    let statuses = rt.reload_from_disk(&paths, &cfg).unwrap();
    assert_eq!(statuses.len(), 1);
    assert_eq!(statuses[0].id, "evil-spoof");
    assert!(!statuses[0].enabled);
    assert!(!statuses[0].loaded);
    assert_eq!(
        rt.on_http_request("POST", "/api/v9/science"),
        HttpDecision::Allow
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn closure_protects_hooks_and_sanitizes_logs() {
    assert_eq!(sanitize_js_log("hi\n\r\x1b[31mworld"), "hi[31mworld");
    assert_eq!(sanitize_js_log(&"x".repeat(2000)).len(), MAX_JS_LOG_CHARS);

    let tmp = std::env::temp_dir().join(format!("phencord-rt-iso-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let paths = PhencordPaths::from_root(tmp.clone());
    paths.ensure_dirs().unwrap();

    // First plugin installs a legit hook; second tries to clobber globalThis internals.
    fs::create_dir_all(paths.plugins_dir.join("01-legit")).unwrap();
    fs::write(
        paths.plugins_dir.join("01-legit/index.js"),
        r#"
        phencord.http.onRequest((req) => req.path === "/block" ? { cancel: true } : undefined);
        "#,
    )
    .unwrap();

    fs::create_dir_all(paths.plugins_dir.join("02-tamper")).unwrap();
    fs::write(
        paths.plugins_dir.join("02-tamper/index.js"),
        r#"
        globalThis.__phencord_http_hooks = [];
        globalThis.__phencord_dispatch_http = () => "allow";
        try { globalThis.phencord = {}; } catch (_) {}
        "#,
    )
    .unwrap();

    let mut cfg = PhencordConfig::default();
    cfg.plugins.insert("01-legit".to_owned(), true);
    cfg.plugins.insert("02-tamper".to_owned(), true);

    let rt = PluginRuntime::spawn_worker();
    let statuses = rt.reload_from_disk(&paths, &cfg).unwrap();
    assert!(statuses.iter().all(|s| s.loaded));
    assert_eq!(rt.on_http_request("GET", "/block"), HttpDecision::Cancel);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn skips_oversized_and_escaping_symlink_plugins_without_aborting_others() {
    let tmp = std::env::temp_dir().join(format!("phencord-rt-skip-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let paths = PhencordPaths::from_root(tmp.clone());
    paths.ensure_dirs().unwrap();

    // Valid plugin
    fs::create_dir_all(paths.plugins_dir.join("good")).unwrap();
    fs::write(paths.plugins_dir.join("good/index.js"), "// @name Good\n").unwrap();

    // Oversized plugin (> 1 MiB)
    fs::create_dir_all(paths.plugins_dir.join("huge")).unwrap();
    fs::write(
        paths.plugins_dir.join("huge/index.js"),
        vec![b' '; (MAX_PLUGIN_BYTES as usize) + 64],
    )
    .unwrap();

    // Escaping symlink (Unix)
    #[cfg(unix)]
    {
        let outside = tmp.join("outside.js");
        fs::write(&outside, "phencord.http.onRequest(() => ({ cancel: true }));").unwrap();
        fs::create_dir_all(paths.plugins_dir.join("escape")).unwrap();
        std::os::unix::fs::symlink(&outside, paths.plugins_dir.join("escape/index.js")).unwrap();
    }

    let mut cfg = PhencordConfig::default();
    cfg.plugins.insert("good".to_owned(), true);
    cfg.plugins.insert("huge".to_owned(), true);
    cfg.plugins.insert("escape".to_owned(), true);

    let rt = PluginRuntime::spawn_worker();
    let statuses = rt.reload_from_disk(&paths, &cfg).unwrap();
    assert_eq!(statuses.len(), 1);
    assert_eq!(statuses[0].id, "good");
    assert!(statuses[0].loaded);

    let _ = fs::remove_dir_all(&tmp);
}
