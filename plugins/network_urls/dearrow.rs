//! Dearrow plugin: looks YouTube embeds up in the DeArrow branding API and swaps in the crowd
//! sourced title and thumbnail, with a button on each embed to switch back.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use serde_json::Value;

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind, Ui,
    UiAction, UiNode, UiTarget, UiText,
};

use super::http::{self, HttpRequest};

const BRANDING_URL: &str = "https://sponsor.ajay.app/api/branding?videoID=";
const THUMBNAIL_URL: &str = "https://dearrow-thumb.ajay.app/api/v1/getThumbnail?videoID=";
const MAX_TRACKED_MESSAGES: usize = 512;
const MAX_TRACKED_VIDEOS: usize = 1024;
const ACTION_TOGGLE_BASE: u32 = 1000;

const EMBED_ARTICLE: UiTarget = UiTarget::IdPrefix("embed-article-");
const TARGETS: &[UiTarget] = &[EMBED_ARTICLE];

static DEARROW_REPLACE_CHOICES: &[SelectChoice] = &[
    SelectChoice {
        label: "Everything (Titles & Thumbnails)",
        value: "0",
    },
    SelectChoice {
        label: "Titles",
        value: "1",
    },
    SelectChoice {
        label: "Thumbnails",
        value: "2",
    },
];

static DEARROW_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "hideButton",
        label: "Hide Button",
        description: "Hides the Dearrow button from YouTube embeds",
        kind: SettingKind::Bool { default: false },
        requires_restart: true,
    },
    SettingDef {
        key: "replaceElements",
        label: "Replace Elements",
        description: "Choose which elements of the embed will be replaced",
        kind: SettingKind::Select {
            default: "0",
            options: DEARROW_REPLACE_CHOICES,
        },
        requires_restart: true,
    },
    SettingDef {
        key: "dearrowByDefault",
        label: "Dearrow By Default",
        description: "Dearrow videos automatically",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
];

static DEARROW_SPEC: PluginSpec = PluginSpec {
    id: "dearrow",
    name: "Dearrow",
    description: "Makes YouTube embed titles and thumbnails less sensationalist, powered by Dearrow",
    authors: &["GibsonHF"],
    tags: &["Media", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::INCOMING_MESSAGE.0 | HookCaps::UI.0),
    settings: DEARROW_SETTINGS,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Branding {
    pub(super) title: Option<String>,
    pub(super) thumbnail_time: Option<f64>,
}

#[derive(Clone)]
enum Lookup {
    Pending,
    Missing,
    Found(Branding),
}

#[derive(Clone)]
struct EmbedRef {
    video_id: String,
    title: String,
}

#[derive(Default)]
struct State {
    lookups: HashMap<String, Lookup>,
    lookup_order: VecDeque<String>,
    embeds: HashMap<u64, Vec<Option<EmbedRef>>>,
    embed_order: VecDeque<u64>,
    toggled: HashSet<(u64, usize)>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) struct DearrowPlugin;

impl DearrowPlugin {
    pub(super) fn new() -> Self {
        Self
    }
}

pub(super) fn youtube_embed_id(embed: &Value) -> Option<String> {
    if embed.pointer("/provider/name").and_then(Value::as_str) != Some("YouTube") {
        return None;
    }
    let url = embed.pointer("/video/url").and_then(Value::as_str)?;
    let id = url.strip_prefix("https://www.youtube.com/embed/")?.get(..11)?;
    id.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        .then(|| id.to_owned())
}

pub(super) fn parse_branding(body: &Value) -> Option<Branding> {
    let title = body.pointer("/titles/0");
    let thumbnail = body.pointer("/thumbnails/0");
    let title = title
        .filter(|t| t.get("votes").and_then(Value::as_i64).unwrap_or(-1) >= 0)
        .and_then(|t| t.get("title").and_then(Value::as_str))
        .map(clean_title);
    let thumbnail_time = thumbnail
        .filter(|t| t.get("votes").and_then(Value::as_i64).unwrap_or(-1) >= 0)
        .filter(|t| t.get("original").and_then(Value::as_bool) != Some(true))
        .and_then(|t| t.get("timestamp").and_then(Value::as_f64));
    (title.is_some() || thumbnail_time.is_some()).then_some(Branding {
        title,
        thumbnail_time,
    })
}

fn clean_title(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut prev: Option<char> = None;
    let mut chars = title.chars().peekable();
    while let Some(c) = chars.next() {
        let after_space = prev.is_none_or(char::is_whitespace);
        let before_word = chars.peek().is_some_and(|n| !n.is_whitespace());
        if c == '>' && after_space && before_word {
            prev = Some(c);
            continue;
        }
        out.push(c);
        prev = Some(c);
    }
    out
}

pub(super) fn thumbnail_url(video_id: &str, time: f64) -> String {
    format!("{THUMBNAIL_URL}{video_id}&time={time}")
}

fn replaces_titles(ctx: &PluginContext<'_>) -> bool {
    matches!(ctx.str("replaceElements"), "0" | "1")
}

fn replaces_thumbnails(ctx: &PluginContext<'_>) -> bool {
    matches!(ctx.str("replaceElements"), "0" | "2")
}

fn lookup(video_id: &str) -> Option<Branding> {
    let mut st = state();
    match st.lookups.get(video_id) {
        Some(Lookup::Found(branding)) => return Some(branding.clone()),
        Some(_) => return None,
        None => {}
    }
    if st.lookups.len() >= MAX_TRACKED_VIDEOS {
        if let Some(old) = st.lookup_order.pop_front() {
            st.lookups.remove(&old);
        }
    }
    st.lookups.insert(video_id.to_owned(), Lookup::Pending);
    st.lookup_order.push_back(video_id.to_owned());
    drop(st);
    let id = video_id.to_owned();
    let queued = http::spawn(
        HttpRequest::get(format!("{BRANDING_URL}{video_id}")),
        move |reply| {
            let found = reply
                .ok()
                .filter(|r| r.status == 200)
                .and_then(|r| serde_json::from_slice::<Value>(&r.body).ok())
                .and_then(|body| parse_branding(&body));
            let refresh = found.is_some();
            state().lookups.insert(
                id,
                found.map_or(Lookup::Missing, Lookup::Found),
            );
            #[cfg(not(test))]
            if refresh {
                crate::ui_tap::request_refresh();
            }
            #[cfg(test)]
            let _ = refresh;
        },
    );
    if !queued {
        let mut st = state();
        st.lookups.remove(video_id);
        st.lookup_order.retain(|v| v != video_id);
    }
    None
}

fn enabled(msg_id: u64, index: usize, ctx: &PluginContext<'_>) -> bool {
    ctx.bool("dearrowByDefault") != state().toggled.contains(&(msg_id, index))
}

fn embed_slot(id_name: &str) -> Option<(u64, usize)> {
    let rest = id_name.strip_prefix("embed-article-")?;
    let (msg, index) = rest.split_once('-')?;
    Some((msg.parse().ok()?, index.parse().ok()?))
}

impl NativePlugin for DearrowPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &DEARROW_SPEC
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        *state() = State::default();
        ctx.clear_css();
    }

    fn on_incoming_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        let msg_id = msg
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| id.parse::<u64>().ok());
        let Some(embeds) = msg.get_mut("embeds").and_then(Value::as_array_mut) else {
            return false;
        };
        let mut refs = Vec::with_capacity(embeds.len());
        let mut changed = false;
        for embed in embeds.iter_mut() {
            let Some(video_id) = youtube_embed_id(embed) else {
                refs.push(None);
                continue;
            };
            let title = embed
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let branding = lookup(&video_id);
            refs.push(Some(EmbedRef {
                video_id: video_id.clone(),
                title,
            }));
            let time = branding.and_then(|b| b.thumbnail_time);
            if let (Some(time), true, true) = (
                time,
                ctx.bool("dearrowByDefault"),
                replaces_thumbnails(ctx),
            ) {
                if let Some(thumb) = embed.get_mut("thumbnail").and_then(Value::as_object_mut) {
                    let url = Value::String(thumbnail_url(&video_id, time));
                    thumb.insert("proxy_url".to_owned(), url.clone());
                    thumb.insert("url".to_owned(), url);
                    changed = true;
                }
            }
        }
        if let Some(msg_id) = msg_id.filter(|_| refs.iter().any(Option::is_some)) {
            let mut st = state();
            if st.embeds.insert(msg_id, refs).is_none() {
                st.embed_order.push_back(msg_id);
                while st.embed_order.len() > MAX_TRACKED_MESSAGES {
                    if let Some(old) = st.embed_order.pop_front() {
                        st.embeds.remove(&old);
                    }
                }
            }
        }
        changed
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        if ctx.bool("hideButton") {
            return;
        }
        let Some((msg_id, index)) = node.id_name().and_then(embed_slot) else {
            return;
        };
        let video_id = state()
            .embeds
            .get(&msg_id)
            .and_then(|embeds| embeds.get(index))
            .cloned()
            .flatten()
            .map(|e| e.video_id);
        let Some(branding) = video_id.and_then(|id| lookup(&id)) else {
            return;
        };
        let on = enabled(msg_id, index, ctx);
        let (icon, tooltip) = if on {
            ("Eye", "This embed has been dearrowed, click to restore")
        } else {
            ("EyeSlash", "Click to dearrow")
        };
        let _ = branding;
        node.push(&Ui::icon_button(
            icon,
            tooltip,
            UiAction::new(ACTION_TOGGLE_BASE + index as u32, msg_id),
        ));
    }

    fn on_ui_action(&self, action: UiAction, ctx: &PluginContext<'_>) {
        let Some(index) = action.key.checked_sub(ACTION_TOGGLE_BASE) else {
            return;
        };
        let slot = (action.arg, index as usize);
        {
            let mut st = state();
            if !st.toggled.remove(&slot) {
                st.toggled.insert(slot);
            }
        }
        ctx.refresh_ui();
    }

    fn ui_text_scopes(&self) -> &'static [UiTarget] {
        TARGETS
    }

    fn on_ui_text(&self, text: &mut UiText<'_>, ctx: &PluginContext<'_>) {
        if !replaces_titles(ctx) {
            return;
        }
        let Some((msg_id, index)) = text
            .id_path()
            .rev()
            .flatten()
            .find_map(embed_slot)
        else {
            return;
        };
        let embed = state()
            .embeds
            .get(&msg_id)
            .and_then(|embeds| embeds.get(index))
            .cloned()
            .flatten();
        let Some(embed) = embed.filter(|e| !e.title.is_empty()) else {
            return;
        };
        let Some(title) = lookup(&embed.video_id).and_then(|b| b.title) else {
            return;
        };
        let shown = text.text();
        let replacement = match (enabled(msg_id, index, ctx), shown == embed.title, shown == title) {
            (true, true, _) => &title,
            (false, _, true) => &embed.title,
            _ => return,
        };
        let replacement = replacement.clone();
        text.set_text(&replacement);
    }
}
