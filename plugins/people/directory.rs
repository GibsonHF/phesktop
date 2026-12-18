use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

use serde_json::Value;

pub(super) const MAX_USERS: usize = 20_000;
pub(super) const MAX_MEMBERS: usize = 20_000;
pub(super) const MAX_MESSAGES: usize = 8_192;
pub(super) const MAX_CHANNELS: usize = 16_384;

const STORE_REQUEST_COOLDOWN: Duration = Duration::from_secs(120);
const MAX_STORE_REQUESTS: usize = 256;

pub(super) const PLATFORM_ORDER: [&str; 4] = ["desktop", "mobile", "web", "embedded"];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserInfo {
    pub username: String,
    pub global_name: Option<String>,
    pub avatar: Option<String>,
    pub bot: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemberInfo {
    pub nick: Option<String>,
    pub avatar: Option<String>,
    pub roles: Vec<u64>,
    pub timeout_until: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GuildInfo {
    pub name: String,
    pub owner_id: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceInfo {
    pub guild_id: Option<u64>,
    pub channel_id: u64,
    pub muted: bool,
    pub deafened: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientStatus {
    pub platform: String,
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Friendship {
    pub kind: u8,
    pub since: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MessageRef {
    pub author_id: u64,
    pub channel_id: u64,
}

#[derive(Default)]
pub(super) struct Directory {
    pub(super) users: HashMap<u64, UserInfo>,
    pub(super) usernames: HashMap<String, u64>,
    pub(super) members: HashMap<(u64, u64), MemberInfo>,
    pub(super) guilds: HashMap<u64, GuildInfo>,
    pub(super) roles: HashMap<u64, HashMap<u64, (i64, u32)>>,
    pub(super) channel_guild: HashMap<u64, u64>,
    pub(super) channel_names: HashMap<u64, String>,
    pub(super) clients: HashMap<u64, Vec<ClientStatus>>,
    pub(super) voice: HashMap<u64, VoiceInfo>,
    pub(super) friendships: HashMap<(u64, u64), Friendship>,
    pub(super) own_clients: HashMap<u64, Vec<ClientStatus>>,
    pub(super) messages: HashMap<u64, MessageRef>,
    pub(super) member_list_guild: u64,
}

pub(super) static DIRECTORY: LazyLock<RwLock<Directory>> =
    LazyLock::new(|| RwLock::new(Directory::default()));

static ROLE_REQUESTS: LazyLock<Mutex<HashMap<u64, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static CHANNEL_REQUESTS: LazyLock<Mutex<HashMap<u64, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static RELATIONSHIP_REQUESTED: Mutex<Option<Instant>> = Mutex::new(None);
static OWNER_REQUESTS: LazyLock<Mutex<HashMap<u64, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) fn read() -> RwLockReadGuard<'static, Directory> {
    DIRECTORY.read().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn write() -> RwLockWriteGuard<'static, Directory> {
    DIRECTORY.write().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn id_of(value: Option<&Value>) -> Option<u64> {
    let value = value?;
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|s| s.trim().parse().ok()))
        .filter(|&id| id != 0)
}

pub(super) fn text_of(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub(super) fn insert_bounded<K: Eq + std::hash::Hash + Clone, V>(
    map: &mut HashMap<K, V>,
    key: K,
    value: V,
    cap: usize,
) {
    if !map.contains_key(&key) && map.len() >= cap {
        if let Some(evict) = map.keys().next().cloned() {
            map.remove(&evict);
        }
    }
    map.insert(key, value);
}

pub(super) fn account() -> u64 {
    crate::plugins::api::current_user_id().unwrap_or(0)
}

pub use super::ingest::{ingest, note_message};

pub fn user(user_id: u64) -> Option<UserInfo> {
    read().users.get(&user_id).cloned()
}

pub fn knows_user(user_id: u64) -> bool {
    read().users.contains_key(&user_id)
}

pub fn user_by_username(username: &str) -> Option<u64> {
    let dir = read();
    dir.usernames
        .get(username)
        .copied()
        .filter(|id| dir.users.get(id).is_some_and(|user| user.username == username))
}

pub fn member_list_guild() -> Option<u64> {
    Some(read().member_list_guild).filter(|&id| id != 0)
}

pub fn knows_guild(guild_id: u64) -> bool {
    read().guilds.contains_key(&guild_id)
}

pub fn owner_of(guild_id: u64) -> Option<u64> {
    read()
        .guilds
        .get(&guild_id)
        .map(|g| g.owner_id)
        .filter(|&id| id != 0)
}

pub fn guild_of_channel(channel_id: u64) -> Option<u64> {
    read().channel_guild.get(&channel_id).copied()
}

pub fn channel_name(channel_id: u64) -> Option<String> {
    read().channel_names.get(&channel_id).cloned()
}

pub fn message(message_id: u64) -> Option<MessageRef> {
    read().messages.get(&message_id).copied()
}

pub fn voice_of(user_id: u64) -> Option<VoiceInfo> {
    read().voice.get(&user_id).cloned()
}

pub fn voice_members(channel_id: u64) -> Vec<u64> {
    let dir = read();
    let mut ids: Vec<u64> = dir
        .voice
        .iter()
        .filter(|(_, v)| v.channel_id == channel_id)
        .map(|(&user_id, _)| user_id)
        .collect();
    ids.sort_unstable();
    ids
}

pub fn voice_channels(guild_id: u64) -> Vec<(u64, Vec<u64>)> {
    let dir = read();
    let mut channels: std::collections::BTreeMap<u64, Vec<u64>> = std::collections::BTreeMap::new();
    for (&user_id, voice) in &dir.voice {
        if voice.guild_id == Some(guild_id) {
            channels.entry(voice.channel_id).or_default().push(user_id);
        }
    }
    channels
        .into_iter()
        .map(|(channel_id, mut user_ids)| {
            user_ids.sort_unstable();
            (channel_id, user_ids)
        })
        .collect()
}

pub fn clients_of(user_id: u64) -> Vec<ClientStatus> {
    let dir = read();
    if crate::plugins::api::is_own_account(user_id) {
        return dir.own_clients.get(&user_id).cloned().unwrap_or_default();
    }
    dir.clients.get(&user_id).cloned().unwrap_or_default()
}

pub fn friendship(user_id: u64) -> Option<Friendship> {
    read().friendships.get(&(account(), user_id)).cloned()
}

pub fn display_name(guild_id: Option<u64>, user_id: u64) -> String {
    let dir = read();
    let nick = guild_id
        .and_then(|g| dir.members.get(&(g, user_id)))
        .and_then(|m| m.nick.clone());
    let user = dir.users.get(&user_id);
    nick.or_else(|| user.and_then(|u| u.global_name.clone()))
        .or_else(|| user.map(|u| u.username.clone()))
        .unwrap_or_else(|| user_id.to_string())
}

pub fn role_color(guild_id: u64, user_id: u64) -> Option<u32> {
    let dir = read();
    let member = dir.members.get(&(guild_id, user_id))?;
    let roles = dir.roles.get(&guild_id)?;
    member
        .roles
        .iter()
        .filter_map(|role_id| roles.get(role_id).copied())
        .filter(|&(_, color)| color != 0)
        .max_by_key(|&(position, _)| position)
        .map(|(_, color)| color)
}

pub fn avatar_url(guild_id: Option<u64>, user_id: u64, size: u32) -> String {
    let dir = read();
    let guild_avatar = guild_id.and_then(|g| {
        let hash = dir.members.get(&(g, user_id))?.avatar.as_ref()?;
        Some(format!(
            "https://cdn.discordapp.com/guilds/{g}/users/{user_id}/avatars/{hash}.png?size={size}"
        ))
    });
    if let Some(url) = guild_avatar {
        return url;
    }
    match dir.users.get(&user_id).and_then(|u| u.avatar.as_ref()) {
        Some(hash) => {
            format!("https://cdn.discordapp.com/avatars/{user_id}/{hash}.png?size={size}")
        }
        None => format!(
            "https://cdn.discordapp.com/embed/avatars/{}.png",
            (user_id >> 22) % 6
        ),
    }
}

pub fn timeout_remaining(guild_id: u64, user_id: u64, now_secs: i64) -> Option<u64> {
    let until = read().members.get(&(guild_id, user_id))?.timeout_until?;
    u64::try_from(until - now_secs)
        .ok()
        .filter(|&secs| secs > 0)
}

fn request_due(requests: &Mutex<HashMap<u64, Instant>>, guild_id: u64) -> bool {
    let mut asked = requests.lock().unwrap_or_else(PoisonError::into_inner);
    if asked
        .get(&guild_id)
        .is_some_and(|at| at.elapsed() < STORE_REQUEST_COOLDOWN)
    {
        return false;
    }
    if asked.len() >= MAX_STORE_REQUESTS {
        asked.retain(|_, at| at.elapsed() < STORE_REQUEST_COOLDOWN);
    }
    asked.insert(guild_id, Instant::now());
    true
}

pub fn ensure_roles(guild_id: u64) {
    if read().roles.get(&guild_id).is_some_and(|roles| !roles.is_empty()) {
        return;
    }
    if !request_due(&ROLE_REQUESTS, guild_id) {
        return;
    }
    crate::plugins::api::actions::read(
        move |view| view.roles(guild_id),
        move |roles| {
            let Some(roles) = roles.filter(|roles| !roles.is_empty()) else {
                return;
            };
            let mut dir = write();
            let entry = dir.roles.entry(guild_id).or_default();
            for role in roles {
                entry.insert(role.id, (i64::from(role.position), role.color & 0x00ff_ffff));
            }
            drop(dir);
            crate::ui_tap::request_refresh();
        },
    );
}

pub fn ensure_owner(guild_id: u64) {
    if owner_of(guild_id).is_some() || !request_due(&OWNER_REQUESTS, guild_id) {
        return;
    }
    crate::plugins::api::actions::read(
        move |view| view.guild(guild_id).map(|guild| guild.owner_id),
        move |owner| {
            let Some(owner_id) = owner.flatten().filter(|&id| id != 0) else {
                return;
            };
            write().guilds.entry(guild_id).or_default().owner_id = owner_id;
            crate::ui_tap::request_refresh();
        },
    );
}

pub fn ensure_channels(guild_id: u64) {
    if !request_due(&CHANNEL_REQUESTS, guild_id) {
        return;
    }
    crate::plugins::api::actions::read(
        move |view| {
            view.guild(guild_id)
                .map(|guild| {
                    guild
                        .channel_ids
                        .into_iter()
                        .filter_map(|id| view.channel(id))
                        .filter_map(|channel| Some((channel.id, channel.name?)))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        },
        move |channels| {
            let Some(channels) = channels.filter(|channels| !channels.is_empty()) else {
                return;
            };
            let mut dir = write();
            for (id, name) in channels {
                insert_bounded(&mut dir.channel_guild, id, guild_id, MAX_CHANNELS);
                insert_bounded(&mut dir.channel_names, id, name, MAX_CHANNELS);
            }
            drop(dir);
            crate::ui_tap::request_refresh();
        },
    );
}

pub fn ensure_relationships() {
    let own = account();
    if read().friendships.keys().any(|&(owner, _)| owner == own) {
        return;
    }
    {
        let mut asked = RELATIONSHIP_REQUESTED
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if asked.is_some_and(|at| at.elapsed() < STORE_REQUEST_COOLDOWN) {
            return;
        }
        *asked = Some(Instant::now());
    }
    crate::plugins::api::actions::read(
        |view| view.relationships(),
        move |relationships| {
            let Some(relationships) = relationships.filter(|list| !list.is_empty()) else {
                return;
            };
            let mut dir = write();
            for relationship in relationships {
                dir.friendships.insert(
                    (own, relationship.user_id),
                    Friendship {
                        kind: relationship.kind,
                        since: relationship.since,
                    },
                );
            }
            drop(dir);
            crate::ui_tap::request_refresh();
        },
    );
}

#[cfg(test)]
pub(super) fn reset_store_requests() {
    *RELATIONSHIP_REQUESTED
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = None;
    write().friendships.clear();
}
