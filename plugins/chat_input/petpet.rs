use std::io::Read;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use image::RgbaImage;
use serde_json::{json, Value};

use crate::plugins::api::actions::{self, Method, ToastKind};
use crate::plugins::api::{
    mutate_json_content, HookCaps, NativePlugin, PluginContext, PluginSpec,
};

use super::petpet_render::{decode_image, generate_petpet, FRAME_COUNT};

const FRAME_URL_PREFIX: &str = "https://raw.githubusercontent.com/VenPlugs/petpet/main/frames/pet";
const DEFAULT_DELAY_MS: u32 = 20;
const DEFAULT_RESOLUTION: u32 = 128;
const MAX_RESOLUTION: u32 = 1024;
const MAX_DOWNLOAD_BYTES: u64 = 25 * 1024 * 1024;
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const GIF_FILENAME: &str = "petpet.gif";

static FRAME_CACHE: Mutex<Option<Arc<Vec<RgbaImage>>>> = Mutex::new(None);

#[derive(Clone, Debug, PartialEq, Eq)]
enum ImageSource {
    Url(String),
    User(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PetpetRequest {
    source: ImageSource,
    delay_ms: u32,
    resolution: u32,
    server_pfp: bool,
}

fn parse_user_id(raw: &str) -> Option<u64> {
    let digits = raw
        .strip_prefix("<@")
        .and_then(|s| s.strip_suffix('>'))
        .map(|s| s.trim_start_matches('!'))
        .unwrap_or(raw);
    (17..=20)
        .contains(&digits.len())
        .then(|| digits.parse().ok())
        .flatten()
}

fn parse_flag(raw: &str) -> bool {
    matches!(raw.to_ascii_lowercase().as_str(), "true" | "yes" | "on" | "1")
}

fn parse_command(content: &str) -> Option<Result<PetpetRequest, &'static str>> {
    let rest = content.trim().strip_prefix("/petpet")?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let mut source = None;
    let mut delay_ms = DEFAULT_DELAY_MS;
    let mut resolution = DEFAULT_RESOLUTION;
    let mut server_pfp = true;
    for token in rest.split_whitespace() {
        let (key, value) = match token.split_once(':') {
            Some((key, value)) if !value.starts_with("//") => (key.to_ascii_lowercase(), value),
            _ => (String::new(), token),
        };
        match key.as_str() {
            "delay" => match value.parse() {
                Ok(parsed) => delay_ms = parsed,
                Err(_) => return Some(Err("Delay must be a number.")),
            },
            "resolution" => match value.parse() {
                Ok(parsed) => resolution = parsed,
                Err(_) => return Some(Err("Resolution must be a number.")),
            },
            "no-server-pfp" => server_pfp = !parse_flag(value),
            "image" => return Some(Err("Attachments are not supported, use url or user.")),
            "url" if source.is_none() => source = Some(ImageSource::Url(value.to_owned())),
            "user" if source.is_none() => match parse_user_id(value) {
                Some(id) => source = Some(ImageSource::User(id)),
                None => return Some(Err("Invalid user.")),
            },
            "" if source.is_none() && value.starts_with("http") => {
                source = Some(ImageSource::Url(value.to_owned()));
            }
            "" if source.is_none() => match parse_user_id(value) {
                Some(id) => source = Some(ImageSource::User(id)),
                None => return Some(Err("Unknown option.")),
            },
            _ => {}
        }
    }
    if delay_ms < 20 {
        return Some(Err("Delay must be at least 20."));
    }
    if resolution == 0 || resolution > MAX_RESOLUTION {
        return Some(Err("Resolution must be between 1 and 1024."));
    }
    let Some(source) = source else {
        return Some(Err("No Image specified!"));
    };
    Some(Ok(PetpetRequest {
        source,
        delay_ms,
        resolution,
        server_pfp,
    }))
}

fn download(url: &str) -> Result<Vec<u8>> {
    let agent = crate::gpui::hardened_http_agent_with_timeout(HTTP_TIMEOUT);
    let response = agent
        .get(url)
        .set("User-Agent", "Phencord/1.0")
        .call()
        .with_context(|| format!("could not download {url}"))?;
    let mut buffer = Vec::new();
    response
        .into_reader()
        .take(MAX_DOWNLOAD_BYTES + 1)
        .read_to_end(&mut buffer)?;
    if buffer.len() as u64 > MAX_DOWNLOAD_BYTES {
        bail!("image is larger than 25 MiB");
    }
    Ok(buffer)
}

fn load_frames() -> Result<Arc<Vec<RgbaImage>>> {
    if let Some(cached) = FRAME_CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
    {
        return Ok(Arc::clone(cached));
    }
    let frames = (0..FRAME_COUNT)
        .map(|i| decode_image(&download(&format!("{FRAME_URL_PREFIX}{i}.gif"))?))
        .collect::<Result<Vec<_>>>()?;
    let frames = Arc::new(frames);
    *FRAME_CACHE.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&frames));
    Ok(frames)
}

fn render(url: &str, request: &PetpetRequest) -> Result<Vec<u8>> {
    if !url.starts_with("https://") {
        bail!("URL must use https://");
    }
    let frames = load_frames()?;
    let avatar = decode_image(&download(url)?)?;
    generate_petpet(&avatar, &frames, request.delay_ms, request.resolution)
}

fn report(message: &str) {
    actions::toast(message, ToastKind::Error);
}

fn default_avatar_url(user: u64) -> String {
    format!(
        "https://cdn.discordapp.com/embed/avatars/{}.png",
        (user >> 22) % 6
    )
}

fn user_avatar_url(user: u64, body: &Value) -> String {
    match body.get("avatar").and_then(Value::as_str) {
        Some(hash) => format!("https://cdn.discordapp.com/avatars/{user}/{hash}.png?size=2048"),
        None => default_avatar_url(user),
    }
}

fn member_avatar_url(guild: u64, user: u64, body: &Value) -> Option<String> {
    if let Some(hash) = body.get("avatar").and_then(Value::as_str) {
        return Some(format!(
            "https://cdn.discordapp.com/guilds/{guild}/users/{user}/avatars/{hash}.png?size=2048"
        ));
    }
    body.get("user").map(|u| user_avatar_url(user, u))
}

fn fetch_user_avatar(channel: u64, request: PetpetRequest, user: u64) {
    let queued = actions::rest(Method::Get, &format!("/users/{user}"), None, move |response| {
        match response
            .ok()
            .and_then(|r| serde_json::from_slice::<Value>(&r.body).ok())
        {
            Some(body) => spawn_render(channel, request, user_avatar_url(user, &body)),
            None => report("Failed to fetch user."),
        }
    });
    if !queued {
        report("Could not look up the user right now.");
    }
}

fn resolve_avatar(channel: u64, request: PetpetRequest, user: u64, guild: Option<u64>) {
    let Some(guild) = guild.filter(|_| request.server_pfp) else {
        fetch_user_avatar(channel, request, user);
        return;
    };
    let fallback = request.clone();
    let queued = actions::rest(
        Method::Get,
        &format!("/guilds/{guild}/members/{user}"),
        None,
        move |response| {
            let url = response
                .ok()
                .and_then(|r| serde_json::from_slice::<Value>(&r.body).ok())
                .and_then(|body| member_avatar_url(guild, user, &body));
            match url {
                Some(url) => spawn_render(channel, request, url),
                None => fetch_user_avatar(channel, request, user),
            }
        },
    );
    if !queued {
        fetch_user_avatar(channel, fallback, user);
    }
}

fn spawn_render(channel: u64, request: PetpetRequest, url: String) {
    let spawned = std::thread::Builder::new()
        .name("phencord-petpet".to_owned())
        .spawn(move || match render(&url, &request) {
            Ok(gif) => request_upload_slot(channel, gif),
            Err(e) => report(&format!("petpet failed: {e}")),
        });
    if spawned.is_err() {
        report("Could not start the petpet worker.");
    }
}

fn request_upload_slot(channel: u64, gif: Vec<u8>) {
    let body = json!({
        "files": [{ "filename": GIF_FILENAME, "file_size": gif.len(), "id": "0" }],
    });
    let queued = actions::rest(
        Method::Post,
        &format!("/channels/{channel}/attachments"),
        Some(body),
        move |response| {
            let slot = response
                .ok()
                .and_then(|r| serde_json::from_slice::<Value>(&r.body).ok())
                .and_then(|body| body.get("attachments")?.get(0).cloned());
            let (Some(upload_url), Some(upload_filename)) = (
                slot.as_ref()
                    .and_then(|s| s.get("upload_url")?.as_str().map(str::to_owned)),
                slot.as_ref()
                    .and_then(|s| s.get("upload_filename")?.as_str().map(str::to_owned)),
            ) else {
                report("Discord refused the petpet upload.");
                return;
            };
            let spawned = std::thread::Builder::new()
                .name("phencord-petpet-upload".to_owned())
                .spawn(move || match put_gif(&upload_url, &gif) {
                    Ok(()) => send_attachment_message(channel, &upload_filename),
                    Err(e) => report(&format!("petpet upload failed: {e}")),
                });
            if spawned.is_err() {
                report("Could not start the petpet upload.");
            }
        },
    );
    if !queued {
        report("Could not upload the petpet right now.");
    }
}

fn put_gif(upload_url: &str, gif: &[u8]) -> Result<()> {
    crate::gpui::hardened_http_agent_with_timeout(HTTP_TIMEOUT)
        .put(upload_url)
        .set("Content-Type", "image/gif")
        .send_bytes(gif)
        .context("storage rejected the file")?;
    Ok(())
}

fn send_attachment_message(channel: u64, upload_filename: &str) {
    let body = json!({
        "content": "",
        "tts": false,
        "flags": 0,
        "attachments": [{
            "id": "0",
            "filename": GIF_FILENAME,
            "uploaded_filename": upload_filename,
        }],
    });
    let queued = actions::rest(
        Method::Post,
        &format!("/channels/{channel}/messages"),
        Some(body),
        |response| {
            if response.is_err() {
                report("Discord refused the petpet message.");
            }
        },
    );
    if !queued {
        report("Could not send the petpet right now.");
    }
}

fn start(request: PetpetRequest) {
    let queued = actions::visible_channel(move |channel| {
        let Some(channel) = channel else {
            report("Open a channel to send the petpet in.");
            return;
        };
        match request.source.clone() {
            ImageSource::Url(url) => spawn_render(channel, request, url),
            ImageSource::User(user) => {
                let queued = actions::read(
                    move |store| store.channel(channel).and_then(|c| c.guild_id),
                    move |guild| resolve_avatar(channel, request, user, guild.flatten()),
                );
                if !queued {
                    report("Could not look up the channel right now.");
                }
            }
        }
    });
    if !queued {
        report("Could not find the open channel right now.");
    }
}

pub(super) struct Petpet;

static PETPET_SPEC: PluginSpec = PluginSpec {
    id: "petpet",
    name: "petpet",
    description: "Adds a /petpet slash command to create headpet gifs from any image",
    authors: &["GibsonHF"],
    tags: &["Fun", "Commands"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::OUTGOING_MESSAGE,
    settings: &[],
};

impl NativePlugin for Petpet {
    fn spec(&self) -> &'static PluginSpec {
        &PETPET_SPEC
    }

    fn on_outgoing_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        mutate_json_content(msg, |content| {
            match parse_command(content)? {
                Ok(request) => start(request),
                Err(message) => report(message),
            }
            Some(String::new())
        })
    }
}

#[cfg(test)]
#[path = "petpet_tests.rs"]
mod tests;
