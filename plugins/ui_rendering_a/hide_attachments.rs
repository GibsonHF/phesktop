use std::collections::{BTreeSet, HashSet, VecDeque};
use std::sync::{LazyLock, Mutex, PoisonError, RwLock};

use serde_json::{Value, json};

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, Ui, UiAction, UiNode, UiTarget,
};

// ---------------------------------------------------------------------------
// 10. HideMedia (id: "hideAttachments")
// ---------------------------------------------------------------------------

pub const HIDE_ATTACHMENTS_SPEC: PluginSpec = PluginSpec {
    id: "hideAttachments",
    name: "HideMedia",
    description: "Hide attachments and embeds for individual messages via hover button",
    authors: &["GibsonHF"],
    tags: &["Chat", "Appearance"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &["_api/messageUpdater"],
    capabilities: HookCaps(HookCaps::UI.0 | HookCaps::LOCAL_STORE.0),
    settings: &[],
};

/// Hidden messages kept at most; the oldest (smallest id) is dropped first.
pub(super) const MAX_HIDDEN: usize = 2048;
/// Messages remembered as having media, so that only they get the button.
const MAX_WITH_MEDIA: usize = 4096;
pub(super) const TOGGLE: u32 = 1;

/// Targets use element ids: accessibility labels follow the client's language.
///
/// The message hover bar is the element around the hidden texts of its buttons. The message
/// context menu is not inside a message, which tells it apart.
const BAR_TEXT: UiTarget = UiTarget::Id("bar-text-{}-{}");
pub(super) const HOVER_BAR: UiTarget = UiTarget::ParentOf(&BAR_TEXT);
/// A picture, spoilered or not, is the element around its image.
const PICTURE: UiTarget = UiTarget::Id("{}-img");
/// A spoilered picture keeps its size in a box around the picture and the element with its
/// `SPOILER` badge.
const SPOILER_BADGE: UiTarget = UiTarget::Id("mh-upper");
const SPOILER_BADGE_BOX: UiTarget = UiTarget::ParentOf(&SPOILER_BADGE);
/// Stickers have a generic id; among the media of a message only they carry a label
/// (`Sticker, <name>, <description>`).
const STICKER: UiTarget = UiTarget::Id("{}-{}");
/// The media of a message: pictures, videos, embeds, file previews, voice messages and stickers.
pub(super) const TARGETS: &[UiTarget] = &[
    HOVER_BAR,
    UiTarget::ParentOf(&PICTURE),
    UiTarget::ParentOf(&SPOILER_BADGE_BOX),
    UiTarget::Id("{}-tile"),
    UiTarget::IdPrefix("embed-article-"),
    UiTarget::IdPrefix("chat-row-"),
    UiTarget::Id("voice-message-{}-{}-{}"),
    STICKER,
];
/// The text of a message, whose spoilers and links share labels and ids with media.
const MESSAGE_TEXT: UiTarget = UiTarget::IdPrefix("message-content-");

struct HiddenState {
    hydrated: bool,
    ids: BTreeSet<u64>,
}

static HIDDEN: RwLock<HiddenState> = RwLock::new(HiddenState {
    hydrated: false,
    ids: BTreeSet::new(),
});

#[derive(Default)]
struct WithMedia {
    ids: HashSet<u64>,
    order: VecDeque<u64>,
}

static WITH_MEDIA: LazyLock<Mutex<WithMedia>> = LazyLock::new(Default::default);

pub(super) fn insert_bounded(ids: &mut BTreeSet<u64>, id: u64) {
    ids.insert(id);
    while ids.len() > MAX_HIDDEN {
        ids.pop_first();
    }
}

/// Message ids listed in a store value. Older versions also kept `revealed_ids`, which never
/// overlapped `hidden_ids`, so they are ignored.
pub(super) fn parse_store(val: &Value) -> BTreeSet<u64> {
    let mut ids = BTreeSet::new();
    for id in val
        .get("hidden_ids")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str()?.parse().ok())
    {
        insert_bounded(&mut ids, id);
    }
    ids
}

fn store_value(ids: &BTreeSet<u64>) -> Value {
    json!({ "hidden_ids": ids.iter().map(u64::to_string).collect::<Vec<_>>() })
}

fn hydrate(ctx: &PluginContext<'_>) {
    if HIDDEN.read().unwrap_or_else(PoisonError::into_inner).hydrated {
        return;
    }
    let ids = parse_store(&ctx.load_store());
    let mut st = HIDDEN.write().unwrap_or_else(PoisonError::into_inner);
    if !st.hydrated {
        st.ids = ids;
        st.hydrated = true;
    }
}

pub(super) fn is_hidden(msg: u64) -> bool {
    HIDDEN
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .ids
        .contains(&msg)
}

/// Hides a shown message or shows a hidden one; returns the store value to persist.
pub(super) fn toggle(msg: u64) -> Value {
    let mut st = HIDDEN.write().unwrap_or_else(PoisonError::into_inner);
    if !st.ids.remove(&msg) {
        insert_bounded(&mut st.ids, msg);
    }
    store_value(&st.ids)
}

fn note_media(msg: u64) {
    let mut seen = WITH_MEDIA.lock().unwrap_or_else(PoisonError::into_inner);
    if seen.ids.insert(msg) {
        seen.order.push_back(msg);
        if seen.order.len() > MAX_WITH_MEDIA {
            if let Some(old) = seen.order.pop_front() {
                seen.ids.remove(&old);
            }
        }
    }
}

fn has_media(msg: u64) -> bool {
    WITH_MEDIA
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .ids
        .contains(&msg)
}

/// Whether an element found for `target` is media of its message: a sticker needs its label, and
/// nothing inside the message text counts.
pub(super) fn is_media(target: UiTarget, label: Option<&str>, in_text: impl FnOnce() -> bool) -> bool {
    (target != STICKER || label.is_some_and(|l| !l.is_empty())) && !in_text()
}

/// The hover bar button of a message; `None` when there is nothing to hide or show.
pub(super) fn bar_button(msg: u64, hidden: bool, has_media: bool) -> Option<Ui> {
    if !hidden && !has_media {
        return None;
    }
    let (icon, tooltip) = if hidden {
        ("Eye", "Show Media")
    } else {
        ("EyeSlash", "Hide Media")
    };
    Some(Ui::icon_button(icon, tooltip, UiAction::new(TOGGLE, msg)))
}

pub struct HideAttachmentsPlugin;

impl NativePlugin for HideAttachmentsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &HIDE_ATTACHMENTS_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        hydrate(ctx);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        let mut st = HIDDEN.write().unwrap_or_else(PoisonError::into_inner);
        st.ids.clear();
        st.hydrated = false;
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, _ctx: &PluginContext<'_>) {
        let Some(msg) = node.ancestor_number("msg") else {
            return;
        };
        match node.target() {
            HOVER_BAR => {
                if let Some(button) = bar_button(msg, is_hidden(msg), has_media(msg)) {
                    // Before the last button (More), where Vencord puts its popover buttons.
                    node.insert(node.len().saturating_sub(1), &button);
                }
                return;
            }
            target if !is_media(target, node.label(), || node.has_ancestor(MESSAGE_TEXT)) => {
                return;
            }
            _ => {}
        }
        note_media(msg);
        if is_hidden(msg) {
            node.hide();
        }
    }

    fn on_ui_action(&self, action: UiAction, ctx: &PluginContext<'_>) {
        if action.key != TOGGLE {
            return;
        }
        hydrate(ctx);
        ctx.save_store_async(toggle(action.arg));
        ctx.refresh_ui();
    }
}
