//! CustomRPC activity builder and plugin implementation.

use std::sync::{LazyLock, Mutex, PoisonError};

use serde_json::{json, Map, Value};

use crate::plugins::api::{NativePlugin, PluginContext, PluginSpec};

use super::custom_rpc_spec::CUSTOM_RPC_SPEC;
use super::helpers::{
    current_epoch_ms, is_valid_http_url, read_select_setting, sanitize_rpc_text,
    validate_snowflake,
};

static APP_OPENED_EPOCH_MS: LazyLock<u64> = LazyLock::new(current_epoch_ms);
/// Last problem shown to the user, so a settings change with the same problem stays quiet.
static LAST_NOTICE: Mutex<String> = Mutex::new(String::new());
/// Discord's local RPC rejects the whole activity when a line or tooltip is shorter than this.
const MIN_RPC_TEXT_CHARS: usize = 2;
/// Discord's local RPC rejects the whole activity when an image key or URL is longer than this.
const MAX_RPC_IMAGE_CHARS: usize = 300;

fn resolve_rpc_field(ctx: &PluginContext<'_>, key: &str, cfg_obj: Option<&Map<String, Value>>) -> String {
    let direct = ctx.str(key).trim();
    if !direct.is_empty() {
        return direct.to_owned();
    }
    if let Some(obj) = cfg_obj {
        if let Some(val) = obj.get(key) {
            if let Some(s) = val.as_str() {
                return s.trim().to_owned();
            }
            if let Some(n) = val.as_i64() {
                return n.to_string();
            }
            if let Some(n) = val.as_u64() {
                return n.to_string();
            }
        }
    }
    String::new()
}

fn resolve_rpc_u64(ctx: &PluginContext<'_>, key: &str, cfg_obj: Option<&Map<String, Value>>) -> u64 {
    let direct = ctx.f64(key);
    if direct > 0.0 {
        return direct.round() as u64;
    }
    if let Some(obj) = cfg_obj {
        if let Some(val) = obj.get(key) {
            if let Some(u) = val.as_u64() {
                return u;
            }
            if let Some(f) = val.as_f64() {
                if f > 0.0 {
                    return f.round() as u64;
                }
            }
        }
    }
    0
}

/// A line or tooltip Discord accepts, or `None` (with the reason in `notes`) when it is empty or
/// too short to be accepted.
fn rpc_text(
    ctx: &PluginContext<'_>,
    key: &str,
    label: &str,
    cfg_obj: Option<&Map<String, Value>>,
    notes: &mut Vec<String>,
) -> Option<String> {
    let text = sanitize_rpc_text(&resolve_rpc_field(ctx, key, cfg_obj), 128);
    if text.is_empty() {
        return None;
    }
    if text.chars().count() < MIN_RPC_TEXT_CHARS {
        notes.push(format!(
            "{label} needs at least {MIN_RPC_TEXT_CHARS} characters, it is left out"
        ));
        return None;
    }
    Some(text)
}

/// Constructs a validated Discord Rich Presence activity JSON payload from `CustomRPC` settings.
///
/// Returns `Ok(None)` when `enablePresence` is `false`, `Ok(Some(activity))` when valid, or
/// `Err(reason)` if required fields or URLs fail validation.
pub fn build_custom_rpc_activity(
    ctx: &PluginContext<'_>,
    app_started_ms: u64,
    now_ms: u64,
) -> Result<Option<Value>, String> {
    build_custom_rpc(ctx, app_started_ms, now_ms, &mut Vec::new())
}

/// [`build_custom_rpc_activity`] that also lists the parts left out because Discord's local RPC
/// would reject the whole activity for them.
pub fn build_custom_rpc(
    ctx: &PluginContext<'_>,
    app_started_ms: u64,
    now_ms: u64,
    notes: &mut Vec<String>,
) -> Result<Option<Value>, String> {
    if !ctx.bool("enablePresence") {
        return Ok(None);
    }

    let parsed_cfg_value: Option<Value> = {
        let raw_cfg = ctx.str("config").trim();
        if raw_cfg.is_empty() {
            None
        } else {
            serde_json::from_str::<Value>(raw_cfg).ok()
        }
    };
    let cfg_obj = parsed_cfg_value.as_ref().and_then(Value::as_object);

    let app_id_raw = resolve_rpc_field(ctx, "appID", cfg_obj);
    let app_id = validate_snowflake(&app_id_raw)
        .ok_or_else(|| "CustomRPC requires a valid numeric Discord Application ID".to_owned())?;

    // Without a name Discord shows the application's own name.
    let app_name = sanitize_rpc_text(&resolve_rpc_field(ctx, "appName", cfg_obj), 128);

    let type_str = {
        let s = read_select_setting(ctx, "type", "0");
        if s.is_empty() {
            resolve_rpc_field(ctx, "type", cfg_obj)
        } else {
            s
        }
    };
    let activity_type: u8 = match type_str.trim() {
        "" | "0" | "Playing" | "playing" => 0,
        "1" | "Streaming" | "streaming" => {
            notes.push(
                "Discord's local RPC does not accept Streaming, the activity is shown as Playing"
                    .to_owned(),
            );
            0
        }
        "2" | "Listening" | "listening" => 2,
        "3" | "Watching" | "watching" => 3,
        "5" | "Competing" | "competing" => 5,
        other => {
            return Err(format!("Unsupported CustomRPC activity type: {other}"));
        }
    };

    let mut activity = Map::new();
    activity.insert("application_id".to_owned(), Value::String(app_id.to_owned()));
    if !app_name.is_empty() {
        activity.insert("name".to_owned(), Value::String(app_name));
    }
    activity.insert("type".to_owned(), Value::from(activity_type));

    if let Some(details) = rpc_text(ctx, "details", "Details", cfg_obj, notes) {
        activity.insert("details".to_owned(), Value::String(details));
    }

    if let Some(state) = rpc_text(ctx, "state", "State", cfg_obj, notes) {
        activity.insert("state".to_owned(), Value::String(state));
    }

    // Timestamps
    let ts_mode = {
        let s = read_select_setting(ctx, "timestampMode", "0");
        if s.is_empty() {
            resolve_rpc_field(ctx, "timestampMode", cfg_obj)
        } else {
            s
        }
    };
    let mut timestamps = Map::new();
    match ts_mode.trim() {
        "1" => {
            timestamps.insert("start".to_owned(), Value::from(app_started_ms));
        }
        "2" => {
            timestamps.insert("start".to_owned(), Value::from(now_ms));
        }
        "3" => {
            let start_s = resolve_rpc_u64(ctx, "startTime", cfg_obj);
            let end_s = resolve_rpc_u64(ctx, "endTime", cfg_obj);
            if start_s > 0 && end_s > 0 && end_s < start_s {
                return Err("CustomRPC endTime cannot be earlier than startTime".to_owned());
            }
            if start_s > 0 {
                timestamps.insert(
                    "start".to_owned(),
                    Value::from(start_s.saturating_mul(1000)),
                );
            }
            if end_s > 0 {
                timestamps.insert("end".to_owned(), Value::from(end_s.saturating_mul(1000)));
            }
        }
        _ => {}
    }
    if !timestamps.is_empty() {
        activity.insert("timestamps".to_owned(), Value::Object(timestamps));
    }

    // Assets (imageBig / imageSmall)
    let mut assets = Map::new();
    for (image_key, tip_key, label, image_field, text_field) in [
        ("imageBig", "imageBigTooltip", "Large Image", "large_image", "large_text"),
        ("imageSmall", "imageSmallTooltip", "Small Image", "small_image", "small_text"),
    ] {
        let image = resolve_rpc_field(ctx, image_key, cfg_obj);
        if image.is_empty() {
            continue;
        }
        if image.chars().count() > MAX_RPC_IMAGE_CHARS {
            notes.push(format!(
                "{label} is longer than {MAX_RPC_IMAGE_CHARS} characters, it is left out"
            ));
            continue;
        }
        assets.insert(image_field.to_owned(), Value::String(image));
        if let Some(tip) = rpc_text(ctx, tip_key, &format!("{label} Tooltip"), cfg_obj, notes) {
            assets.insert(text_field.to_owned(), Value::String(tip));
        }
    }
    if !assets.is_empty() {
        activity.insert("assets".to_owned(), Value::Object(assets));
    }

    // Buttons (up to 2)
    let mut buttons: Vec<Value> = Vec::new();
    let mut button_urls: Vec<Value> = Vec::new();
    for (text_key, url_key) in [
        ("buttonOneText", "buttonOneURL"),
        ("buttonTwoText", "buttonTwoURL"),
    ] {
        let label = sanitize_rpc_text(&resolve_rpc_field(ctx, text_key, cfg_obj), 32);
        let url = resolve_rpc_field(ctx, url_key, cfg_obj);
        if !label.is_empty() {
            if !is_valid_http_url(&url) || url.chars().count() > 512 {
                notes.push(format!(
                    "Button '{label}' needs a public https:// URL, it is left out"
                ));
                continue;
            }
            buttons.push(Value::String(label));
            button_urls.push(Value::String(url));
        }
    }
    if !buttons.is_empty() {
        activity.insert("buttons".to_owned(), Value::Array(buttons));
        activity.insert(
            "metadata".to_owned(),
            json!({ "button_urls": button_urls }),
        );
    }

    Ok(Some(Value::Object(activity)))
}

/// Tells the user why the activity is missing or incomplete, once per distinct problem.
fn show_notice_once(ctx: &PluginContext<'_>, notice: &str) {
    let mut last = LAST_NOTICE.lock().unwrap_or_else(PoisonError::into_inner);
    if *last == notice {
        return;
    }
    notice.clone_into(&mut last);
    drop(last);
    if !notice.is_empty() {
        log::warn!("CustomRPC: {notice}");
        ctx.notify("CustomRPC", notice);
    }
}

pub(super) struct CustomRpcPlugin;

impl NativePlugin for CustomRpcPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &CUSTOM_RPC_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        self.sync_theme(ctx);
        let mut notes = Vec::new();
        let built = build_custom_rpc(ctx, *APP_OPENED_EPOCH_MS, current_epoch_ms(), &mut notes);
        if let Err(reason) = &built {
            notes.insert(0, reason.clone());
        }
        show_notice_once(ctx, &notes.join(". "));
        match built {
            Ok(Some(payload)) => {
                let app_id = payload
                    .get("application_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                ctx.save_store(&payload);
                crate::rpc_ipc::update_custom_rpc(crate::rpc_ipc::CustomRpcSnapshot {
                    active: true,
                    app_id,
                    activity: Some(payload),
                });
            }
            _ => {
                crate::rpc_ipc::update_custom_rpc(crate::rpc_ipc::CustomRpcSnapshot::default());
            }
        }
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        self.on_enable(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        crate::rpc_ipc::update_custom_rpc(crate::rpc_ipc::CustomRpcSnapshot::default());
        ctx.clear_css();
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        if !ctx.bool("enablePresence") {
            return None;
        }
        Some(
            "/* Phencord: CustomRPC */\n\
             [class*=\"activity\"][class*=\"customRpc\"] [class*=\"buttons\"] {\n\
               display: flex;\n\
               flex-direction: column;\n\
               gap: 6px;\n\
             }\n"
            .to_owned(),
        )
    }
}
