use std::cell::Cell;

use crate::plugins::api::{Ui, UiNode, UiTarget};

use super::directory;

const MIN_SNOWFLAKE: u64 = 1 << 22;

pub const MEMBER_ROW: UiTarget = UiTarget::Id("member");
pub const MEMBER_LIST_HEADING: UiTarget = UiTarget::Id("member-list-heading");
const MESSAGE_ROW: UiTarget = UiTarget::Id("msg");
const MESSAGE_TIME: UiTarget = UiTarget::Id("message-time-text");
pub const MESSAGE_HEADER: UiTarget = UiTarget::ParentOf(&MESSAGE_TIME);
pub const PROFILE_FRAME: UiTarget = UiTarget::IdPrefix("profile-open-username-");
pub const PROFILE_INFO: UiTarget = UiTarget::Id("profile-body");
pub const PROFILE_BADGES: UiTarget = UiTarget::Label("User Badges");

thread_local! {
    static PROFILE_USER: Cell<u64> = const { Cell::new(0) };
}

pub fn snowflakes(id_name: &str) -> Vec<u64> {
    id_name
        .split('-')
        .filter_map(|part| part.parse::<u64>().ok())
        .filter(|&id| id >= MIN_SNOWFLAKE)
        .collect()
}

fn pick_user(candidates: &[u64], known: impl Fn(u64) -> bool) -> Option<u64> {
    candidates
        .iter()
        .copied()
        .find(|&id| known(id))
        .or_else(|| {
            candidates
                .iter()
                .copied()
                .find(|&id| !directory::knows_guild(id))
        })
}

pub fn member_row_user(node: &UiNode<'_>) -> Option<u64> {
    node.id_number()
        .filter(|&id| directory::knows_user(id))
        .or_else(|| {
            let username = node.label()?.split_whitespace().next()?;
            directory::user_by_username(username.trim_end_matches(','))
        })
}

pub fn member_row_guild() -> Option<u64> {
    directory::member_list_guild()
}

pub fn message_author(node: &UiNode<'_>) -> Option<(u64, Option<u64>)> {
    let message = directory::message(node.ancestor_number("msg")?)?;
    Some((
        message.author_id,
        directory::guild_of_channel(message.channel_id),
    ))
}

pub fn note_profile_frame(node: &UiNode<'_>) {
    let Some(name) = node
        .id_name()
        .filter(|n| n.starts_with("profile-open-username-"))
    else {
        return;
    };
    let candidates = snowflakes(name);
    let user = pick_user(&candidates, |id| {
        directory::knows_user(id) || directory::friendship(id).is_some()
    });
    PROFILE_USER.with(|slot| slot.set(user.unwrap_or(0)));
}

pub fn profile_user() -> Option<u64> {
    let id = PROFILE_USER.with(Cell::get);
    (id != 0).then_some(id)
}

const HEADER_ICON_GAP: f32 = 4.0;

pub fn place_indicator(node: &mut UiNode<'_>, surface: Surface, ui: Ui) -> bool {
    if surface == Surface::Message {
        return node.push(&Ui::row(HEADER_ICON_GAP, vec![ui]));
    }
    node.push(&ui)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    MemberList,
    Message,
    Profile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Subject {
    pub surface: Surface,
    pub user_id: u64,
    pub guild_id: Option<u64>,
}

pub fn subject(node: &UiNode<'_>) -> Option<Subject> {
    let target = node.target();
    if target == PROFILE_FRAME {
        note_profile_frame(node);
        return None;
    }
    if target == MEMBER_ROW {
        return Some(Subject {
            surface: Surface::MemberList,
            user_id: member_row_user(node)?,
            guild_id: member_row_guild(),
        });
    }
    if target == MESSAGE_HEADER && node.has_ancestor(MESSAGE_ROW) {
        let (user_id, guild_id) = message_author(node)?;
        return Some(Subject {
            surface: Surface::Message,
            user_id,
            guild_id,
        });
    }
    if target == PROFILE_BADGES {
        return Some(Subject {
            surface: Surface::Profile,
            user_id: profile_user()?,
            guild_id: None,
        });
    }
    None
}
