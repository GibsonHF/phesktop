use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rquickjs::{Context, Function, Object, Persistent, Runtime};

use crate::{HttpDecision, PluginStatus, RuntimeCmd};

/// QuickJS stack limit per runtime (512 KiB).
const MAX_JS_STACK_BYTES: usize = 512 * 1024;
/// Maximum execution time per plugin `eval` during reload.
const PLUGIN_EVAL_TIMEOUT: Duration = Duration::from_millis(1000);
/// Maximum execution time per HTTP or Gateway hook dispatch.
const HOOK_DISPATCH_TIMEOUT: Duration = Duration::from_millis(100);
/// Maximum log message length accepted from JS plugins.
pub(crate) const MAX_JS_LOG_CHARS: usize = 512;

/// Bootstrap factory returning internal dispatch callables while keeping all hook tables
/// strictly inside a closure (never writable or inspectable on `globalThis`).
const BOOTSTRAP_JS: &str = r#"
(function(nativeLog) {
  const httpHooks = [];
  const gwDispatch = Object.create(null);
  const gwSend = [];
  const pluginErrors = Object.create(null);
  const parseJson = JSON.parse;
  let currentPlugin = "";

  const api = Object.freeze({
    log: Object.freeze({
      info(msg) { nativeLog("info", String(msg)); },
      warn(msg) { nativeLog("warn", String(msg)); },
      error(msg) { nativeLog("error", String(msg)); },
    }),
    http: Object.freeze({
      onRequest(fn) {
        if (typeof fn === "function") {
          httpHooks.push({ plugin: currentPlugin || "unknown", fn });
        }
      },
    }),
    gateway: Object.freeze({
      onDispatch(eventName, fn) {
        if (typeof eventName === "string" && typeof fn === "function") {
          const list = gwDispatch[eventName] || (gwDispatch[eventName] = []);
          list.push({ plugin: currentPlugin || "unknown", fn });
        }
      },
      onSend(fn) {
        if (typeof fn === "function") {
          gwSend.push({ plugin: currentPlugin || "unknown", fn });
        }
      },
    }),
  });

  Object.defineProperty(globalThis, "phencord", {
    value: api,
    writable: false,
    configurable: false,
    enumerable: true,
  });

  function evalPlugin(id, source) {
    currentPlugin = id;
    try {
      const fn = new Function(source);
      fn();
      return "";
    } catch (e) {
      const msg = String(e) + (e && e.stack ? "\n" + e.stack : "");
      pluginErrors[id] = msg;
      nativeLog("error", "plugin " + id + " failed: " + msg);
      return msg;
    } finally {
      currentPlugin = "";
    }
  }

  function dispatchHttp(method, path) {
    const req = { method, path };
    for (let i = 0; i < httpHooks.length; i++) {
      const h = httpHooks[i];
      try {
        const res = h.fn(req);
        if (res && res.cancel === true) {
          return "cancel";
        }
      } catch (e) {
        nativeLog("error", "http hook in " + h.plugin + " threw: " + String(e));
      }
    }
    return "allow";
  }

  function dispatchGw(eventName, payloadJson) {
    const list = gwDispatch[eventName];
    if (!list || list.length === 0) return;
    let payload = {};
    try {
      payload = parseJson(payloadJson);
    } catch (_) {}
    for (let i = 0; i < list.length; i++) {
      const h = list[i];
      try {
        h.fn(payload);
      } catch (e) {
        nativeLog("error", "gateway hook in " + h.plugin + " threw: " + String(e));
      }
    }
  }

  return { evalPlugin, dispatchHttp, dispatchGw };
})
"#;

pub(crate) fn sanitize_js_log(msg: &str) -> String {
    msg.chars()
        .filter(|c| !c.is_control())
        .take(MAX_JS_LOG_CHARS)
        .collect()
}

struct DeadlineGuard<'a>(&'a AtomicU64);

impl<'a> DeadlineGuard<'a> {
    fn arm(slot: &'a AtomicU64, epoch: Instant, budget: Duration) -> Self {
        let now_ms = epoch.elapsed().as_millis() as u64;
        let target = now_ms
            .saturating_add(budget.as_millis() as u64)
            .max(1);
        slot.store(target, Ordering::Release);
        Self(slot)
    }
}

impl Drop for DeadlineGuard<'_> {
    fn drop(&mut self) {
        self.0.store(0, Ordering::Release);
    }
}

struct JsWorkerCtx {
    // Persistent handles MUST be declared before `ctx` and `_rt` so they drop before Runtime.
    eval_plugin: Persistent<Function<'static>>,
    dispatch_http: Persistent<Function<'static>>,
    dispatch_gw: Persistent<Function<'static>>,
    ctx: Context,
    _rt: Runtime,
}

fn format_js_call_err(ctx: &rquickjs::Ctx<'_>, err: rquickjs::Error) -> String {
    if matches!(err, rquickjs::Error::Exception) {
        let caught = ctx.catch();
        if let Some(exc) = caught.as_exception() {
            if let Some(msg) = exc.message() {
                return msg;
            }
        }
        if let Ok(s) = caught.get::<String>() {
            return s;
        }
    }
    err.to_string()
}

fn build_context(worker_epoch: Instant, deadline_ms: &Arc<AtomicU64>) -> Option<JsWorkerCtx> {
    let rt = Runtime::new().ok()?;
    // Bound QuickJS heap (32 MiB) and call stack (512 KiB).
    rt.set_memory_limit(32 * 1024 * 1024);
    rt.set_max_stack_size(MAX_JS_STACK_BYTES);
    let dl = Arc::clone(deadline_ms);
    rt.set_interrupt_handler(Some(Box::new(move || {
        let limit = dl.load(Ordering::Acquire);
        limit != 0 && (worker_epoch.elapsed().as_millis() as u64) >= limit
    })));

    let ctx = Context::full(&rt).ok()?;
    let _dl = DeadlineGuard::arm(deadline_ms, worker_epoch, PLUGIN_EVAL_TIMEOUT);
    let handles = ctx.with(|ctx| -> Option<_> {
        let log_fn = Function::new(ctx.clone(), |level: String, msg: String| {
            let clean = sanitize_js_log(&msg);
            match level.as_str() {
                "warn" => log::warn!("[js] {clean}"),
                "error" => log::error!("[js] {clean}"),
                _ => log::info!("[js] {clean}"),
            }
        })
        .ok()?;
        let factory: Function = ctx.eval(BOOTSTRAP_JS).ok()?;
        let bridge: Object = factory.call((log_fn,)).ok()?;
        let eval_fn: Function = bridge.get("evalPlugin").ok()?;
        let http_fn: Function = bridge.get("dispatchHttp").ok()?;
        let gw_fn: Function = bridge.get("dispatchGw").ok()?;
        Some((
            Persistent::save(&ctx, eval_fn),
            Persistent::save(&ctx, http_fn),
            Persistent::save(&ctx, gw_fn),
        ))
    })?;

    Some(JsWorkerCtx {
        eval_plugin: handles.0,
        dispatch_http: handles.1,
        dispatch_gw: handles.2,
        ctx,
        _rt: rt,
    })
}

pub(crate) fn run_worker(rx: Receiver<RuntimeCmd>) {
    let worker_epoch = Instant::now();
    let deadline_ms = Arc::new(AtomicU64::new(0));
    let mut rt_ctx = build_context(worker_epoch, &deadline_ms);

    while let Ok(cmd) = rx.recv() {
        match cmd {
            RuntimeCmd::Reload { plugins, reply } => {
                // Tear down old runtime cleanly before allocating a fresh QuickJS context.
                drop(rt_ctx.take());
                rt_ctx = build_context(worker_epoch, &deadline_ms);
                let mut statuses = Vec::with_capacity(plugins.len());
                if let Some(ref worker) = rt_ctx {
                    worker.ctx.with(|ctx| {
                        let eval_fn = worker.eval_plugin.clone().restore(&ctx).ok();
                        for (meta, src, enabled) in plugins {
                            let mut status = PluginStatus {
                                id: meta.id.clone(),
                                name: if meta.name.is_empty() {
                                    meta.id.clone()
                                } else {
                                    meta.name
                                },
                                description: meta.description,
                                version: meta.version,
                                enabled,
                                loaded: false,
                                last_error: None,
                            };
                            if enabled {
                                if let Some(ref f) = eval_fn {
                                    let _dl = DeadlineGuard::arm(
                                        &deadline_ms,
                                        worker_epoch,
                                        PLUGIN_EVAL_TIMEOUT,
                                    );
                                    match f.call::<_, String>((meta.id.clone(), src)) {
                                        Ok(err) if err.is_empty() => {
                                            status.loaded = true;
                                        }
                                        Ok(err) => {
                                            status.last_error = Some(err);
                                        }
                                        Err(e) => {
                                            status.last_error =
                                                Some(format_js_call_err(&ctx, e));
                                        }
                                    }
                                }
                            }
                            statuses.push(status);
                        }
                    });
                }
                let _ = reply.send(statuses);
            }
            RuntimeCmd::HttpRequest {
                method,
                path,
                reply,
            } => {
                let mut decision = HttpDecision::Allow;
                if let Some(ref worker) = rt_ctx {
                    worker.ctx.with(|ctx| {
                        if let Ok(f) = worker.dispatch_http.clone().restore(&ctx) {
                            let _dl = DeadlineGuard::arm(
                                &deadline_ms,
                                worker_epoch,
                                HOOK_DISPATCH_TIMEOUT,
                            );
                            match f.call::<_, String>((method, path)) {
                                Ok(res) if res == "cancel" => {
                                    decision = HttpDecision::Cancel;
                                }
                                Ok(_) => {}
                                Err(e) => {
                                    let msg = format_js_call_err(&ctx, e);
                                    log::warn!("runtime: HTTP hook dispatch aborted: {msg}");
                                }
                            }
                        }
                    });
                }
                let _ = reply.send(decision);
            }
            RuntimeCmd::GatewayDispatch {
                event,
                payload_json,
            } => {
                if let Some(ref worker) = rt_ctx {
                    worker.ctx.with(|ctx| {
                        if let Ok(f) = worker.dispatch_gw.clone().restore(&ctx) {
                            let _dl = DeadlineGuard::arm(
                                &deadline_ms,
                                worker_epoch,
                                HOOK_DISPATCH_TIMEOUT,
                            );
                            if let Err(e) = f.call::<_, ()>((event, payload_json)) {
                                let msg = format_js_call_err(&ctx, e);
                                log::warn!("runtime: gateway dispatch aborted: {msg}");
                            }
                        }
                    });
                }
            }
        }
    }
}
