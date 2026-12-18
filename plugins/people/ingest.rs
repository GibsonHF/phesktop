use serde_json::Value;

use super::directory::PLATFORM_ORDER;
use super::directory::{
    account, id_of, insert_bounded, text_of, write, ClientStatus, Directory, Friendship,
    MessageRef, UserInfo, VoiceInfo, MAX_CHANNELS, MAX_MEMBERS, MAX_MESSAGES, MAX_USERS,
};

impl Directory {
    fn ingest_user(&mut self, user: &Value) -> Option<u64> {
        let id = id_of(user.get("id"))?;
        let Some(username) = text_of(user.get("username")) else {
            return Some(id);
        };
        let info = UserInfo {
            username,
            global_name: text_of(user.get("global_name")),
            avatar: text_of(user.get("avatar")),
            bot: user.get("bot").and_then(Value::as_bool).unwrap_or(false),
        };
        insert_bounded(&mut self.usernames, info.username.clone(), id, MAX_USERS);
        insert_bounded(&mut self.users, id, info, MAX_USERS);
        Some(id)
    }

    fn ingest_member(&mut self, guild_id: u64, fallback_user: Option<u64>, member: &Value) {
        let user_id = member
            .get("user")
            .and_then(|user| self.ingest_user(user))
            .or_else(|| id_of(member.get("user_id")))
            .or(fallback_user);
        let Some(user_id) = user_id else {
            return;
        };
        let key = (guild_id, user_id);
        let mut info = self.members.get(&key).cloned().unwrap_or_default();
        if member.get("nick").is_some() {
            info.nick = text_of(member.get("nick"));
        }
        if member.get("avatar").is_some() {
            info.avatar = text_of(member.get("avatar"));
        }
        if let Some(roles) = member.get("roles").and_then(Value::as_array) {
            info.roles = roles.iter().filter_map(|r| id_of(Some(r))).collect();
        }
        if member.get("communication_disabled_until").is_some() {
            info.timeout_until = member
                .get("communication_disabled_until")
                .and_then(Value::as_str)
                .and_then(crate::plugins::permissions_rpc_dev::parse_iso8601_epoch_secs);
        }
        insert_bounded(&mut self.members, key, info, MAX_MEMBERS);
    }

    fn ingest_roles(&mut self, guild_id: u64, roles: &[Value]) {
        let entry = self.roles.entry(guild_id).or_default();
        for role in roles {
            let Some(role_id) = id_of(role.get("id")) else {
                continue;
            };
            let position = role.get("position").and_then(Value::as_i64).unwrap_or(0);
            let color = role.get("color").and_then(Value::as_u64).unwrap_or(0) as u32 & 0x00ff_ffff;
            entry.insert(role_id, (position, color));
        }
    }

    fn ingest_channel(&mut self, guild_id: Option<u64>, channel: &Value) {
        let Some(channel_id) = id_of(channel.get("id")) else {
            return;
        };
        if let Some(guild_id) = guild_id.or_else(|| id_of(channel.get("guild_id"))) {
            insert_bounded(&mut self.channel_guild, channel_id, guild_id, MAX_CHANNELS);
        }
        if let Some(name) = text_of(channel.get("name")) {
            insert_bounded(&mut self.channel_names, channel_id, name, MAX_CHANNELS);
        }
    }

    fn ingest_voice_state(&mut self, guild_id: Option<u64>, state: &Value) {
        let Some(user_id) = id_of(state.get("user_id")) else {
            return;
        };
        let Some(channel_id) = id_of(state.get("channel_id")) else {
            self.voice.remove(&user_id);
            return;
        };
        let flag = |a: &str, b: &str| {
            state.get(a).and_then(Value::as_bool).unwrap_or(false)
                || state.get(b).and_then(Value::as_bool).unwrap_or(false)
        };
        let info = VoiceInfo {
            guild_id: id_of(state.get("guild_id")).or(guild_id),
            channel_id,
            muted: flag("mute", "self_mute"),
            deafened: flag("deaf", "self_deaf"),
        };
        insert_bounded(&mut self.voice, user_id, info, MAX_USERS);
    }

    fn ingest_guild(&mut self, guild: &Value) {
        let Some(guild_id) = id_of(guild.get("id")) else {
            return;
        };
        let properties = guild.get("properties").unwrap_or(guild);
        let entry = self.guilds.entry(guild_id).or_default();
        if let Some(name) = text_of(properties.get("name")) {
            entry.name = name;
        }
        if let Some(owner_id) = id_of(properties.get("owner_id")) {
            entry.owner_id = owner_id;
        }
        for key in ["roles", "channels", "threads"] {
            let Some(list) = guild.get(key).and_then(Value::as_array) else {
                continue;
            };
            if key == "roles" {
                self.ingest_roles(guild_id, list);
            } else {
                for channel in list {
                    self.ingest_channel(Some(guild_id), channel);
                }
            }
        }
        for member in guild
            .get("members")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            self.ingest_member(guild_id, None, member);
        }
        for state in guild
            .get("voice_states")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            self.ingest_voice_state(Some(guild_id), state);
        }
        for presence in guild
            .get("presences")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            self.ingest_presence(presence);
        }
    }

    fn ingest_presence(&mut self, presence: &Value) {
        let user_id = id_of(presence.get("user").and_then(|u| u.get("id")))
            .or_else(|| id_of(presence.get("user_id")));
        let Some(user_id) = user_id else {
            return;
        };
        let clients = parse_clients(presence.get("client_status"));
        if clients.is_empty() {
            self.clients.remove(&user_id);
        } else {
            insert_bounded(&mut self.clients, user_id, clients, MAX_USERS);
        }
    }

    fn ingest_relationship(&mut self, relationship: &Value) {
        let user_id = id_of(relationship.get("user_id")).or_else(|| id_of(relationship.get("id")));
        let (Some(user_id), Some(kind)) =
            (user_id, relationship.get("type").and_then(Value::as_u64))
        else {
            return;
        };
        if let Some(user) = relationship.get("user") {
            self.ingest_user(user);
        }
        let friendship = Friendship {
            kind: kind as u8,
            since: text_of(relationship.get("since")),
        };
        self.friendships.insert((account(), user_id), friendship);
    }

    fn ingest_sessions(&mut self, sessions: &[Value]) {
        let mut ranked: Vec<(u8, String, String)> = sessions
            .iter()
            .filter_map(|session| {
                let client = text_of(session.get("client_info").and_then(|c| c.get("client")))?;
                if client == "unknown" {
                    return None;
                }
                let status = text_of(session.get("status"))?;
                let rank = match status.as_str() {
                    "online" => 2,
                    "idle" => 1,
                    _ => 0,
                };
                Some((rank, client, status))
            })
            .collect();
        ranked.sort_by_key(|(rank, _, _)| *rank);
        let mut clients: Vec<ClientStatus> = Vec::new();
        for (_, platform, status) in ranked {
            clients.retain(|c| c.platform != platform);
            clients.push(ClientStatus { platform, status });
        }
        sort_clients(&mut clients);
        self.own_clients.insert(account(), clients);
    }

    fn remember_message(&mut self, message: &Value) {
        let (Some(message_id), Some(channel_id)) =
            (id_of(message.get("id")), id_of(message.get("channel_id")))
        else {
            return;
        };
        let Some(author_id) = self.ingest_user_of(message.get("author")) else {
            return;
        };
        insert_bounded(
            &mut self.messages,
            message_id,
            MessageRef {
                author_id,
                channel_id,
            },
            MAX_MESSAGES,
        );
    }

    fn ingest_user_of(&mut self, user: Option<&Value>) -> Option<u64> {
        self.ingest_user(user?)
    }
}

fn parse_clients(status: Option<&Value>) -> Vec<ClientStatus> {
    let Some(object) = status.and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut clients: Vec<ClientStatus> = object
        .iter()
        .filter_map(|(platform, status)| {
            let status = status
                .as_str()
                .filter(|s| !s.is_empty() && *s != "offline")?;
            Some(ClientStatus {
                platform: platform.clone(),
                status: status.to_owned(),
            })
        })
        .collect();
    sort_clients(&mut clients);
    clients
}

fn sort_clients(clients: &mut [ClientStatus]) {
    clients.sort_by_key(|c| {
        PLATFORM_ORDER
            .iter()
            .position(|p| *p == c.platform)
            .unwrap_or(PLATFORM_ORDER.len())
    });
}

fn ingest_member_list_items(dir: &mut Directory, guild_id: u64, data: &Value) {
    let Some(ops) = data.get("ops").and_then(Value::as_array) else {
        return;
    };
    for op in ops {
        let items = op.get("items").and_then(Value::as_array);
        let single = op.get("item");
        for item in items.into_iter().flatten().chain(single) {
            let Some(member) = item.get("member") else {
                continue;
            };
            dir.ingest_member(guild_id, None, member);
            if let Some(presence) = member.get("presence") {
                dir.ingest_presence(presence);
            }
        }
    }
}

pub fn ingest(event: &str, data: &Value) {
    let mut dir = write();
    match event {
        "READY" => ingest_ready(&mut dir, data),
        "READY_SUPPLEMENTAL" => ingest_supplemental(&mut dir, data),
        "GUILD_CREATE" => dir.ingest_guild(data),
        "GUILD_UPDATE" => dir.ingest_guild(data),
        "GUILD_DELETE" => {
            if data.get("unavailable").and_then(Value::as_bool) != Some(true) {
                if let Some(guild_id) = id_of(data.get("id")) {
                    dir.guilds.remove(&guild_id);
                    dir.roles.remove(&guild_id);
                    dir.members.retain(|(g, _), _| *g != guild_id);
                }
            }
        }
        "GUILD_ROLE_CREATE" | "GUILD_ROLE_UPDATE" => {
            if let (Some(guild_id), Some(role)) = (id_of(data.get("guild_id")), data.get("role")) {
                dir.ingest_roles(guild_id, std::slice::from_ref(role));
            }
        }
        "GUILD_ROLE_DELETE" => {
            if let (Some(guild_id), Some(role_id)) =
                (id_of(data.get("guild_id")), id_of(data.get("role_id")))
            {
                if let Some(roles) = dir.roles.get_mut(&guild_id) {
                    roles.remove(&role_id);
                }
            }
        }
        "GUILD_MEMBER_ADD" | "GUILD_MEMBER_UPDATE" => {
            if let Some(guild_id) = id_of(data.get("guild_id")) {
                dir.ingest_member(guild_id, None, data);
            }
        }
        "GUILD_MEMBERS_CHUNK" => {
            if let Some(guild_id) = id_of(data.get("guild_id")) {
                for member in data
                    .get("members")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    dir.ingest_member(guild_id, None, member);
                }
                for presence in data
                    .get("presences")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    dir.ingest_presence(presence);
                }
            }
        }
        "GUILD_MEMBER_LIST_UPDATE" => {
            if let Some(guild_id) = id_of(data.get("guild_id")) {
                dir.member_list_guild = guild_id;
                ingest_member_list_items(&mut dir, guild_id, data);
            }
        }
        "CHANNEL_CREATE" | "CHANNEL_UPDATE" => dir.ingest_channel(None, data),
        "CHANNEL_DELETE" => {
            if let Some(channel_id) = id_of(data.get("id")) {
                dir.channel_guild.remove(&channel_id);
                dir.channel_names.remove(&channel_id);
            }
        }
        "PRESENCE_UPDATE" => dir.ingest_presence(data),
        "VOICE_STATE_UPDATE" => dir.ingest_voice_state(None, data),
        "VOICE_STATE_UPDATE_BATCH" => {
            for state in data
                .get("voice_states")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                dir.ingest_voice_state(None, state);
            }
        }
        "RELATIONSHIP_ADD" | "RELATIONSHIP_UPDATE" => dir.ingest_relationship(data),
        "RELATIONSHIP_REMOVE" => {
            if let Some(user_id) = id_of(data.get("id")).or_else(|| id_of(data.get("user_id"))) {
                dir.friendships.remove(&(account(), user_id));
            }
        }
        "SESSIONS_REPLACE" => {
            if let Some(sessions) = data.as_array() {
                dir.ingest_sessions(sessions);
            }
        }
        "TYPING_START" => {
            if let (Some(guild_id), Some(member)) =
                (id_of(data.get("guild_id")), data.get("member"))
            {
                dir.ingest_member(guild_id, id_of(data.get("user_id")), member);
            }
        }
        "MESSAGE_CREATE" | "MESSAGE_UPDATE" => {
            dir.remember_message(data);
            if let (Some(guild_id), Some(channel_id)) =
                (id_of(data.get("guild_id")), id_of(data.get("channel_id")))
            {
                insert_bounded(&mut dir.channel_guild, channel_id, guild_id, MAX_CHANNELS);
                if let Some(member) = data.get("member") {
                    let author = id_of(data.get("author").and_then(|a| a.get("id")));
                    dir.ingest_member(guild_id, author, member);
                }
            }
        }
        _ => {}
    }
}

fn ingest_ready(dir: &mut Directory, data: &Value) {
    if let Some(user) = data.get("user") {
        dir.ingest_user(user);
    }
    for user in data
        .get("users")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        dir.ingest_user(user);
    }
    let own = account();
    let relationships = data
        .get("relationships")
        .and_then(Value::as_array)
        .filter(|list| !list.is_empty());
    if relationships.is_some() {
        dir.friendships.retain(|(account, _), _| *account != own);
    }
    for relationship in relationships.into_iter().flatten() {
        dir.ingest_relationship(relationship);
    }
    for presence in data
        .get("presences")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        dir.ingest_presence(presence);
    }
    if let Some(sessions) = data.get("sessions").and_then(Value::as_array) {
        dir.ingest_sessions(sessions);
    }
    let guilds = data.get("guilds").and_then(Value::as_array);
    let merged = data.get("merged_members").and_then(Value::as_array);
    for (index, guild) in guilds.into_iter().flatten().enumerate() {
        dir.ingest_guild(guild);
        let Some(guild_id) = id_of(guild.get("id")) else {
            continue;
        };
        let members = merged.and_then(|m| m.get(index)).and_then(Value::as_array);
        for member in members.into_iter().flatten() {
            dir.ingest_member(guild_id, None, member);
        }
    }
    for channel in data
        .get("private_channels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        dir.ingest_channel(None, channel);
    }
}

fn ingest_supplemental(dir: &mut Directory, data: &Value) {
    for guild in data
        .get("guilds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let guild_id = id_of(guild.get("id"));
        for state in guild
            .get("voice_states")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            dir.ingest_voice_state(guild_id, state);
        }
    }
    let Some(merged) = data.get("merged_presences") else {
        return;
    };
    let friends = merged.get("friends").and_then(Value::as_array);
    let guilds = merged.get("guilds").and_then(Value::as_array);
    let nested = guilds
        .into_iter()
        .flatten()
        .filter_map(Value::as_array)
        .flatten();
    for presence in friends.into_iter().flatten().chain(nested) {
        dir.ingest_presence(presence);
    }
}

pub fn note_message(message: &Value) {
    write().remember_message(message);
}
