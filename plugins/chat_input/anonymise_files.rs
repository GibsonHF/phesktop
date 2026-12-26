use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use serde_json::Value;

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind, Ui,
    UiAction, UiNode, UiTarget,
};

use super::anonymise_state::{storage_name, AnonRuntimeState, AnonSettingsSnapshot};

pub(super) const TOGGLE_UPLOAD: u32 = 1;
const TILE_REMOVE: UiTarget = UiTarget::Id("tile-remove");
pub(super) const TILE_TARGETS: &[UiTarget] = &[UiTarget::ParentOf(&TILE_REMOVE)];
const TILE_ACTION_BAR: &str = "tile-action-bar";

pub(crate) struct AnonymiseFileNames;

static ANON_METHOD_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Random Characters",
        value: "0",
    },
    SelectChoice {
        label: "Consistent",
        value: "1",
    },
    SelectChoice {
        label: "Timestamp",
        value: "2",
    },
];

static ANONYMISE_FILE_NAMES_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "anonymiseByDefault",
        label: "Anonymise By Default",
        description: "Whether to anonymise file names by default",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "method",
        label: "Method",
        description: "Anonymising method",
        kind: SettingKind::Select {
            default: "0",
            options: ANON_METHOD_OPTIONS,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "randomisedLength",
        label: "Randomised Length",
        description: "Random characters length",
        kind: SettingKind::Number {
            default: 7.0,
            min: 1.0,
            max: 64.0,
            step: 1.0,
            unit: "",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "consistent",
        label: "Consistent",
        description: "Consistent filename",
        kind: SettingKind::String {
            default: "image",
            placeholder: "image",
        },
        requires_restart: false,
    },
];

static ANONYMISE_FILE_NAMES_SPEC: PluginSpec = PluginSpec {
    id: "anonymiseFileNames",
    name: "AnonymiseFileNames",
    description: "Anonymise uploaded file names (slash command attachments keep theirs)",
    authors: &["GibsonHF"],
    tags: &["Privacy", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::OUTGOING_MESSAGE.0 | HookCaps::UI.0),
    settings: ANONYMISE_FILE_NAMES_SETTINGS,
};

pub(crate) fn toggle_button(upload_id: u64, anonymise: bool) -> Ui {
    let (icon, tooltip) = if anonymise {
        ("EyeSlash", "Using anonymous file name")
    } else {
        ("Eye", "Using normal file name")
    };
    Ui::icon_button(icon, tooltip, UiAction::new(TOGGLE_UPLOAD, upload_id))
}

pub(super) fn upload_is_anonymised(upload_id: u64) -> bool {
    let st = ANON_STATE.lock().unwrap_or_else(PoisonError::into_inner);
    st.anonymises(upload_id) && !st.stores_real_name(upload_id)
}

pub fn note_upload_spawn(upload_id: u64, name: &str) {
    ANON_STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remember_spawn(upload_id, name);
    log::info!("anonymiseFileNames: upload {upload_id} started");
}

static ANONYMISE_ACTIVE: AtomicBool = AtomicBool::new(false);
static UPLOAD_TOGGLE_READY: AtomicBool = AtomicBool::new(false);
static REAL_NAME_REPORTED: AtomicBool = AtomicBool::new(false);
static UPLOAD_SLOT_SEQ: AtomicU64 = AtomicU64::new(0);
static ANON_STATE: LazyLock<Mutex<AnonRuntimeState>> = LazyLock::new(Mutex::default);

/// Returns whether `AnonymiseFileNames` is currently enabled.
pub fn is_anonymise_file_names_active() -> bool {
    ANONYMISE_ACTIVE.load(Ordering::Acquire)
}

pub fn set_upload_toggle_ready(ready: bool) {
    UPLOAD_TOGGLE_READY.store(ready, Ordering::Release);
}

pub fn anonymise_upload_filename(orig_name: &str) -> Option<String> {
    if !is_anonymise_file_names_active() || orig_name.is_empty() {
        return None;
    }
    let seq = UPLOAD_SLOT_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut st = ANON_STATE.lock().unwrap_or_else(PoisonError::into_inner);
    let upload_id = st.take_spawn(orig_name).unwrap_or_else(|| {
        if UPLOAD_TOGGLE_READY.load(Ordering::Acquire) {
            log::warn!(
                "anonymiseFileNames: an upload request has no known upload id; it follows Anonymise By Default"
            );
        }
        u64::MAX - seq
    });
    let new_name = if st.anonymises(upload_id) {
        st.settings.anonymise_one(orig_name, u128::from(seq))
    } else {
        None
    };
    st.remember_upload(
        upload_id,
        orig_name,
        new_name.as_deref().unwrap_or(orig_name),
    );
    log::info!(
        "anonymiseFileNames: upload {upload_id} requests storage, anonymised={}",
        new_name.is_some()
    );
    new_name
}

#[cfg(test)]
pub(super) fn tracked_upload_count_for_tests() -> usize {
    ANON_STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .tracked_uploads()
}

#[cfg(test)]
pub(crate) fn reset_anonymise_state_for_tests() {
    ANONYMISE_ACTIVE.store(false, Ordering::Release);
    let mut st = ANON_STATE.lock().unwrap_or_else(PoisonError::into_inner);
    st.settings = AnonSettingsSnapshot::default();
    st.clear();
    UPLOAD_TOGGLE_READY.store(false, Ordering::Release);
}

impl NativePlugin for AnonymiseFileNames {
    fn spec(&self) -> &'static PluginSpec {
        &ANONYMISE_FILE_NAMES_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        {
            let mut st = ANON_STATE.lock().unwrap_or_else(PoisonError::into_inner);
            st.settings = AnonSettingsSnapshot::from_ctx(ctx);
            st.clear();
        }
        ANONYMISE_ACTIVE.store(true, Ordering::Release);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        let mut st = ANON_STATE.lock().unwrap_or_else(PoisonError::into_inner);
        st.settings = AnonSettingsSnapshot::from_ctx(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        ANONYMISE_ACTIVE.store(false, Ordering::Release);
        ANON_STATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn on_outgoing_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        let snap = AnonSettingsSnapshot::from_ctx(ctx);
        let Some(attachments) = msg.get_mut("attachments").and_then(|v| v.as_array_mut()) else {
            return false;
        };
        if attachments.is_empty() {
            return false;
        }

        let mut claimed = Vec::new();
        let mut modified = false;
        for (idx, att) in attachments.iter_mut().enumerate().rev() {
            let Some(obj) = att.as_object_mut() else {
                continue;
            };
            let Some(orig_name) = obj
                .get("filename")
                .and_then(|v| v.as_str())
                .map(str::to_owned)
            else {
                continue;
            };
            if orig_name.is_empty() {
                continue;
            }
            let stored = obj
                .get("uploaded_filename")
                .and_then(|v| v.as_str())
                .map(storage_name)
                .map(str::to_owned);
            let decision = {
                let mut st = ANON_STATE.lock().unwrap_or_else(PoisonError::into_inner);
                let upload_id = st.claim_upload(&orig_name, stored.as_deref(), &claimed);
                claimed.extend(upload_id);
                let decision =
                    st.send_name(upload_id, &orig_name, stored.as_deref(), &snap, idx as u128);
                let changed = decision.name.as_ref().is_some_and(|n| *n != orig_name);
                match upload_id {
                    Some(id) => log::info!(
                        "anonymiseFileNames: sending upload {id}, anonymise={}, storage_anonymised={}, message_name_changed={changed}",
                        st.upload_choices.get(&id).copied().unwrap_or(snap.enabled_by_default),
                        st.stores_other_name(id)
                    ),
                    None => log::warn!(
                        "anonymiseFileNames: an attachment matched no tracked upload; it follows Anonymise By Default, message_name_changed={changed}"
                    ),
                }
                decision
            };
            if decision.real_name_stored && !REAL_NAME_REPORTED.swap(true, Ordering::AcqRel) {
                log::warn!(
                    "anonymiseFileNames: an upload reached upload storage under its real name; only the message shows the anonymised one"
                );
            }
            if let Some(new_name) = decision.name {
                if new_name != orig_name {
                    obj.insert("filename".to_owned(), Value::String(new_name));
                    modified = true;
                }
            }
        }
        modified
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        TILE_TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, _ctx: &PluginContext<'_>) {
        if !UPLOAD_TOGGLE_READY.load(Ordering::Acquire) || node.len() < 2 {
            return;
        }
        let Some(upload_id) = node.ancestor_number(TILE_ACTION_BAR) else {
            return;
        };
        node.insert(
            0,
            &toggle_button(upload_id, upload_is_anonymised(upload_id)),
        );
    }

    fn on_ui_action(&self, action: UiAction, ctx: &PluginContext<'_>) {
        if action.key != TOGGLE_UPLOAD {
            return;
        }
        {
            let mut st = ANON_STATE.lock().unwrap_or_else(PoisonError::into_inner);
            if st.stores_real_name(action.arg) {
                log::warn!(
                    "anonymiseFileNames: upload {} already sent its real name to storage and stays normal; remove and add it again",
                    action.arg
                );
            } else {
                st.toggle_upload(action.arg);
                log::info!(
                    "anonymiseFileNames: upload {} toggled, anonymise={}",
                    action.arg,
                    st.anonymises(action.arg)
                );
            }
        }
        ctx.refresh_ui();
    }
}
