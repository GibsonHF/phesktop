//! Safe actions API for authenticated Discord REST requests, read-guarded `State` store getters
//! returning owned copies only, read marks, status updates, attachment fetching, and silent downloads.

use std::marker::PhantomData;
use std::path::PathBuf;

/// HTTP method for [`rest`].
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

/// Successful HTTP response returned by [`rest`].
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Structured HTTP error returned by [`rest`].
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub enum RestError {
    Api {
        code: i64,
        message: String,
        status: u16,
    },
    Status(u16, String),
    RateLimited {
        retry_after: f64,
    },
    Transport,
}

/// Discord online status for [`set_status`].
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Online,
    Idle,
    Dnd,
    Invisible,
}

impl Status {
    /// Parses a Discord status string (`online`, `idle`, `dnd`, `invisible`).
    #[allow(dead_code)]
    pub fn from_name(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "online" => Some(Self::Online),
            "idle" => Some(Self::Idle),
            "dnd" => Some(Self::Dnd),
            "invisible" => Some(Self::Invisible),
            _ => None,
        }
    }

    /// Discord wire / protocol status name.
    #[allow(dead_code)]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Idle => "idle",
            Self::Dnd => "dnd",
            Self::Invisible => "invisible",
        }
    }

    /// Discord internal status enum byte (`0=online, 1=idle, 2=dnd, 3=invisible`).
    #[allow(dead_code)]
    pub const fn code(self) -> u8 {
        match self {
            Self::Online => 0,
            Self::Idle => 1,
            Self::Dnd => 2,
            Self::Invisible => 3,
        }
    }
}

/// Optional expiration duration for [`set_status`].
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusDuration {
    Min15,
    Hour1,
    Hours8,
    Hours24,
    Days3,
}

impl StatusDuration {
    /// Discord internal duration enum byte (`0..=4`; `None` maps to `0xFF` = forever).
    #[allow(dead_code)]
    pub const fn code(self) -> u8 {
        match self {
            Self::Min15 => 0,
            Self::Hour1 => 1,
            Self::Hours8 => 2,
            Self::Hours24 => 3,
            Self::Days3 => 4,
        }
    }
}

/// Owned snapshot of a Discord user copied out of `State` under the read guard.
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoreUser {
    pub id: u64,
    pub username: String,
    pub global_name: Option<String>,
    pub avatar: Option<String>,
    pub bot: bool,
    pub discriminator: String,
    pub public_flags: u64,
}

/// Owned snapshot of a guild member copied out of `State` under the read guard.
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoreMember {
    pub user_id: u64,
    pub nick: Option<String>,
    pub roles: Vec<u64>,
    pub joined_at_us: Option<u64>,
    pub communication_disabled_until_us: Option<u64>,
}

/// Owned snapshot of a guild role copied out of `State` under the read guard.
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoreRole {
    pub id: u64,
    pub name: String,
    pub permissions: u64,
    pub color: u32,
    pub primary_color: u32,
    pub position: u32,
    pub hoist: bool,
}

/// Owned snapshot of a guild copied out of `State` under the read guard.
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoreGuild {
    pub id: u64,
    pub name: String,
    pub owner_id: u64,
    pub icon: Option<String>,
    pub banner: Option<String>,
    pub preferred_locale: String,
    pub premium_tier: u8,
    pub member_count: u64,
    pub joined_at_ms: Option<u64>,
    pub channel_ids: Vec<u64>,
}

/// Owned snapshot of a channel copied out of `State` under the read guard.
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoreChannel {
    pub id: u64,
    pub guild_id: Option<u64>,
    pub parent_id: Option<u64>,
    pub last_message_id: Option<u64>,
    pub owner_id: Option<u64>,
    pub name: Option<String>,
    pub recipients: Vec<u64>,
    pub position: u32,
    pub kind: u8,
    pub nsfw: bool,
}

/// Owned snapshot of a relationship copied out of `State` under the read guard.
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoreRelationship {
    pub user_id: u64,
    pub kind: u8,
    pub nickname: Option<String>,
    pub since: Option<String>,
}

/// Owned snapshot of a channel read state copied out of `State` under the read guard.
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoreReadState {
    pub channel_id: u64,
    pub last_message_id: Option<u64>,
    pub last_pin_us: Option<u64>,
    pub mention_count: u64,
}

/// Owned snapshot of a guild voice state copied out of `State` under the read guard.
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoreVoiceState {
    pub user_id: u64,
    pub channel_id: u64,
    pub self_mute: bool,
    pub self_stream: bool,
}

/// Read-only view of Discord's `State` store, valid strictly while the read guard is held inside
/// [`read`]. Every accessor copies data out into owned Rust values so no pointer into Discord's
/// `State` can escape past the guard.
pub struct StoreView<'a> {
    inner: crate::actions::StoreBackend<'a>,
    _no_escape: PhantomData<&'a ()>,
}

#[allow(dead_code)]
impl<'a> StoreView<'a> {
    pub(crate) fn new(inner: crate::actions::StoreBackend<'a>) -> Self {
        Self {
            inner,
            _no_escape: PhantomData,
        }
    }

    pub fn current_user(&self) -> Option<StoreUser> {
        self.inner.current_user()
    }

    pub fn user(&self, id: u64) -> Option<StoreUser> {
        self.inner.user(id)
    }

    pub fn channel(&self, id: u64) -> Option<StoreChannel> {
        self.inner.channel(id)
    }

    pub fn guild(&self, id: u64) -> Option<StoreGuild> {
        self.inner.guild(id)
    }

    pub fn guild_ids(&self) -> Vec<u64> {
        self.inner.guild_ids()
    }

    pub fn member(&self, guild_id: u64, user_id: u64) -> Option<StoreMember> {
        self.inner.member(guild_id, user_id)
    }

    pub fn roles(&self, guild_id: u64) -> Vec<StoreRole> {
        self.inner.roles(guild_id)
    }

    pub fn relationships(&self) -> Vec<StoreRelationship> {
        self.inner.relationships()
    }

    pub fn read_state(&self, channel_id: u64) -> Option<StoreReadState> {
        self.inner.read_state(channel_id)
    }

    pub fn voice_states(&self, guild_id: u64) -> Vec<StoreVoiceState> {
        self.inner.voice_states(guild_id)
    }

    pub fn voice_guilds_of(&self, user_id: u64) -> Vec<u64> {
        self.inner.voice_guilds_of(user_id)
    }
}

/// Sends one authenticated REST request through Discord's own HTTP client and tokio runtime.
/// `path` must start with `/` and MUST NOT include `/api/v9`. Delivers the response to `cb` on
/// Discord's UI thread outside any borrow. Returns `true` iff queued.
#[allow(dead_code)]
pub fn rest(
    m: Method,
    path: &str,
    body: Option<serde_json::Value>,
    cb: impl FnOnce(Result<RestResponse, RestError>) + Send + 'static,
) -> bool {
    crate::actions::rest(m, path, body, cb)
}

/// Sends one authenticated REST request like [`rest`] and delivers the JSON body, `None` on any
/// transport, status or parse failure. Returns `true` iff queued.
#[allow(dead_code)]
pub fn rest_json(
    m: Method,
    path: &str,
    body: Option<serde_json::Value>,
    cb: impl FnOnce(Option<serde_json::Value>) + Send + 'static,
) -> bool {
    rest(m, path, body, move |result| {
        let value = result.ok().and_then(|response| {
            if response.body.is_empty() {
                Some(serde_json::Value::Null)
            } else {
                serde_json::from_slice(&response.body).ok()
            }
        });
        cb(value);
    })
}

/// Runs `f(&StoreView)` under Discord's `State` read guard, releases the guard immediately, and
/// passes the owned result to `cb` on Discord's UI thread outside any Discord callback.
///
/// Safe to request from any thread, including hooks: requests from inside hooks are deferred to
/// the UI-thread job queue and NEVER acquire the read guard synchronously inside a hook.
/// Returns `true` iff queued.
#[allow(dead_code)]
pub fn read<R: Send + 'static>(
    f: impl FnOnce(&StoreView<'_>) -> R + Send + 'static,
    cb: impl FnOnce(Option<R>) + Send + 'static,
) -> bool {
    crate::actions::read(f, cb)
}

/// Marks one or more guilds as read via Discord's native ack-bulk op. Returns `true` iff queued.
#[allow(dead_code)]
pub fn mark_guilds_read(ids: &[u64]) -> bool {
    crate::actions::mark_guilds_read(ids)
}

/// Marks a channel as read via Discord's native channel ack op. Returns `true` iff queued.
#[allow(dead_code)]
pub fn mark_channel_read(ch: u64) -> bool {
    crate::actions::mark_channel_read(ch)
}

/// Updates the signed-in user's own online status via Discord's `pick_status` op (updates gateway
/// presence, settings-proto, and Discord's own status menu). Returns `true` iff queued.
#[allow(dead_code)]
pub fn set_status(s: Status, duration: Option<StatusDuration>) -> bool {
    crate::actions::set_status(s, duration)
}

/// Restores the signed-in user's prior status during plugin teardown (`on_disable`).
/// Returns `true` iff queued.
#[allow(dead_code)]
pub fn restore_status_on_disable(s: Status) -> bool {
    crate::actions::restore_status_on_disable(s)
}

/// Validates that `url` targets a Discord attachment CDN host over HTTPS.
#[allow(dead_code)]
pub fn is_valid_attachment_url(url: &str) -> bool {
    crate::actions::validate_attachment_url(url)
}

/// Fetches a Discord attachment URL (refreshing signed URLs through Discord) and delivers
/// `Ok((file_name, bytes))` or `Err(())` to `cb` on Discord's UI thread. Returns `true` iff queued.
#[allow(dead_code)]
pub fn fetch_attachment(
    url: &str,
    cb: impl FnOnce(Result<(String, Vec<u8>), ()>) + Send + 'static,
) -> bool {
    crate::actions::fetch_attachment(url, cb)
}

/// Saves `bytes` under `name` (plain filename only) into the user's Downloads folder without a
/// dialog, returning the final saved path on success. Synchronous file I/O: do not call in hooks.
#[allow(dead_code)]
pub fn save_to_downloads(name: &str, bytes: &[u8]) -> Option<PathBuf> {
    crate::actions::save_to_downloads(name, bytes)
}
