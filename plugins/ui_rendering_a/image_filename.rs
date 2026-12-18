use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use serde_json::Value;

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind, Ui, UiNode,
    UiTarget,
};

const IMAGE_EXTENSIONS: [&str; 6] = [".png", ".jpg", ".jpeg", ".gif", ".webp", ".avif"];
const GIF_HOSTS: [&str; 3] = ["tenor.com", "giphy.com", "imgur.com"];
const MAX_TRACKED_MESSAGES: usize = 1024;

const IMAGE_TILE: UiTarget = UiTarget::Id("{}-img");
const TARGETS: &[UiTarget] = &[IMAGE_TILE];

const IMAGE_FILENAME_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "showFullUrl",
    label: "Show Full Url",
    description: "Show the full URL of the image instead of just the file name. Always enabled for GIFs because they usually have no meaningful file name",
    kind: SettingKind::Bool { default: false },
    requires_restart: false,
}];

pub const IMAGE_FILENAME_SPEC: PluginSpec = PluginSpec {
    id: "imageFilename",
    name: "ImageFilename",
    description: "Display the file name of images & GIFs as a tooltip when hovering over them",
    authors: &["GibsonHF"],
    tags: &["Media", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::INCOMING_MESSAGE.0 | HookCaps::UI.0),
    settings: IMAGE_FILENAME_SETTINGS,
};

pub struct ImageFilenamePlugin;

#[derive(Default)]
struct MediaCache {
    entries: HashMap<u64, Vec<String>>,
    order: VecDeque<u64>,
}

static MEDIA: LazyLock<Mutex<MediaCache>> = LazyLock::new(Mutex::default);

fn media() -> MutexGuard<'static, MediaCache> {
    MEDIA.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn media_links(msg: &Value) -> Vec<String> {
    let mut links = Vec::new();
    let attachments = msg.get("attachments").and_then(Value::as_array);
    for attachment in attachments.into_iter().flatten() {
        links.extend(attachment.get("url").and_then(Value::as_str).map(str::to_owned));
    }
    let embeds = msg.get("embeds").and_then(Value::as_array);
    for embed in embeds.into_iter().flatten() {
        let kind = embed.get("type").and_then(Value::as_str);
        let link = match kind {
            Some("image" | "gifv") => embed.get("url"),
            _ => embed.pointer("/image/url"),
        };
        links.extend(link.and_then(Value::as_str).map(str::to_owned));
    }
    links
}

fn split_url(href: &str) -> Option<(&str, &str)> {
    let rest = href.strip_prefix("https://").or_else(|| href.strip_prefix("http://"))?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = rest[..end].rsplit('@').next()?;
    let host = host.split(':').next()?;
    let path = rest[end..].split(['?', '#']).next().unwrap_or("");
    Some((host, path))
}

pub fn image_tooltip(href: &str, show_full_url: bool) -> Option<String> {
    let (host, path) = split_url(href)?;
    let host = host.to_ascii_lowercase();
    let is_gif_host = GIF_HOSTS
        .iter()
        .any(|gif| host == *gif || host.ends_with(&format!(".{gif}")));
    let lower_path = path.to_ascii_lowercase();
    if !is_gif_host && !IMAGE_EXTENSIONS.iter().any(|ext| lower_path.ends_with(ext)) {
        return None;
    }
    if is_gif_host || show_full_url {
        return Some(href.to_owned());
    }
    path.rsplit('/').next().map(str::to_owned)
}

impl NativePlugin for ImageFilenamePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &IMAGE_FILENAME_SPEC
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        let mut cache = media();
        cache.entries.clear();
        cache.order.clear();
        ctx.clear_css();
    }

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        let id = msg
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| id.parse::<u64>().ok());
        let links = media_links(msg);
        let (Some(id), false) = (id, links.is_empty()) else {
            return false;
        };
        let mut cache = media();
        if cache.entries.insert(id, links).is_none() {
            cache.order.push_back(id);
            while cache.order.len() > MAX_TRACKED_MESSAGES {
                if let Some(old) = cache.order.pop_front() {
                    cache.entries.remove(&old);
                }
            }
        }
        false
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        let Some(msg_id) = node.ancestor_number("msg") else {
            return;
        };
        let href = {
            let cache = media();
            let Some(links) = cache.entries.get(&msg_id) else {
                return;
            };
            let index = node
                .id_number()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|&n| n < links.len())
                .unwrap_or(0);
            let Some(href) = links.get(index) else {
                return;
            };
            href.clone()
        };
        if let Some(label) = image_tooltip(&href, ctx.bool("showFullUrl")) {
            node.push(&Ui::icon_tip("Image", label));
        }
    }
}
