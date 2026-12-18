//! Hot-path message & gateway event dispatchers over active native plugins.

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use super::api::{self, PluginContext};
use super::lifecycle::STATE;
use super::registry::REGISTRY;

/// Dispatches an outgoing Discord message JSON object through every currently active subscriber.
pub fn dispatch_outgoing_message(msg: &mut serde_json::Value) -> bool {
    let (indices, cfg) = {
        let Ok(st) = STATE.read() else {
            return false;
        };
        if st.active_outgoing.is_empty() {
            return false;
        }
        (st.active_outgoing.clone(), Arc::clone(&st.last_config))
    };
    let _hook = crate::actions::enter_hook_scope();
    let mut modified = false;
    for idx in indices {
        let p = &REGISTRY.plugins[idx];
        let ctx = PluginContext::new(p.spec(), &cfg);
        if crate::actions::with_plugin_scope(p.spec().id, || p.on_outgoing_message(msg, &ctx)) {
            modified = true;
        }
    }
    modified
}

/// Dispatches an edited Discord message string through every currently active subscriber.
pub fn dispatch_edit_message(content: &mut String) -> bool {
    let (indices, cfg) = {
        let Ok(st) = STATE.read() else {
            return false;
        };
        if st.active_edit.is_empty() {
            return false;
        }
        (st.active_edit.clone(), Arc::clone(&st.last_config))
    };
    let _hook = crate::actions::enter_hook_scope();
    let mut modified = false;
    for idx in indices {
        let p = &REGISTRY.plugins[idx];
        let ctx = PluginContext::new(p.spec(), &cfg);
        if crate::actions::with_plugin_scope(p.spec().id, || p.on_edit_message(content, &ctx)) {
            modified = true;
        }
    }
    modified
}

/// Dispatches an incoming Discord `Message` JSON object through every currently active subscriber.
pub fn dispatch_incoming_message(msg: &mut serde_json::Value) -> bool {
    let (indices, cfg) = {
        let Ok(st) = STATE.read() else {
            return false;
        };
        if st.active_incoming.is_empty() {
            return false;
        }
        (st.active_incoming.clone(), Arc::clone(&st.last_config))
    };
    let _hook = crate::actions::enter_hook_scope();
    let mut modified = false;
    for idx in indices {
        let p = &REGISTRY.plugins[idx];
        let ctx = PluginContext::new(p.spec(), &cfg);
        if crate::actions::with_plugin_scope(p.spec().id, || p.on_incoming_message(msg, &ctx)) {
            modified = true;
        }
    }
    modified
}

/// Dispatches a live Discord Gateway event through every currently active `HookCaps::GATEWAY` subscriber.
#[cfg_attr(not(test), allow(dead_code))]
pub fn dispatch_gateway_event(event: &str, data: &serde_json::Value) {
    dispatch_gateway_event_from(0, event, data);
}

/// Whether an active gateway plugin wants Discord to skip `event` (the plugin still sees it through
/// [`dispatch_gateway_event_from`]).
pub fn gateway_event_kept(event: &str, data: &serde_json::Value) -> bool {
    let (indices, cfg) = {
        let Ok(st) = STATE.read() else {
            return false;
        };
        if st.active_gateway.is_empty() {
            return false;
        }
        (st.active_gateway.clone(), Arc::clone(&st.last_config))
    };
    let _hook = crate::actions::enter_hook_scope();
    indices.into_iter().any(|idx| {
        let p = &REGISTRY.plugins[idx];
        let ctx = PluginContext::new(p.spec(), &cfg);
        crate::actions::with_plugin_scope(p.spec().id, || p.keeps_gateway_event(event, data, &ctx))
    })
}

/// Most gateway connections whose account is remembered (one per signed-in account).
const MAX_CONNECTIONS: usize = 8;

/// Account (`READY.user.id`) of every gateway connection, keyed by the client state the hook sees.
static CONNECTIONS: LazyLock<Mutex<VecDeque<(usize, u64)>>> =
    LazyLock::new(|| Mutex::new(VecDeque::new()));

/// Plugins enabled after the `READY` of the running session: they lack the account data
/// (current user, guilds, friends, DM channels) until the next `READY`.
static WAITING_FOR_READY: LazyLock<Mutex<BTreeSet<&'static str>>> =
    LazyLock::new(|| Mutex::new(BTreeSet::new()));

fn ready_user_id(data: &serde_json::Value) -> Option<u64> {
    let id = data.get("user")?.get("id")?;
    id.as_str()
        .and_then(|s| s.trim().parse().ok())
        .or_else(|| id.as_u64())
        .filter(|&id| id != 0)
}

fn connection_account(connection: usize, ready_user: Option<u64>) -> u64 {
    let mut conns = CONNECTIONS.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(user) = ready_user else {
        return conns
            .iter()
            .find(|(c, _)| *c == connection)
            .map_or(0, |&(_, user)| user);
    };
    conns.retain(|(c, _)| *c != connection);
    if conns.len() >= MAX_CONNECTIONS {
        conns.pop_front();
    }
    conns.push_back((connection, user));
    user
}

/// Records the account of a `READY` that reaches no gateway plugin. The Gateway observer reads it
/// for the incoming plugins, which change only what other users wrote (see [`signed_in_accounts`]).
pub fn note_ready_account(connection: usize, user: u64) {
    if user == 0 {
        return;
    }
    api::set_current_user_id_if_unknown(user);
    connection_account(connection, Some(user));
    WAITING_FOR_READY
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}

/// Accounts signed in on this client: the `READY` user of every gateway connection and the account
/// of the first `READY`. Empty until a `READY` was seen.
///
/// A message counts as own when one of them wrote it. The incoming hook cannot tell which
/// connection parsed a message, so with two accounts signed in the messages of both are own in
/// both views, and only messages of everybody else are changed.
pub fn signed_in_accounts() -> Vec<u64> {
    let mut accounts: Vec<u64> = CONNECTIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|&(_, user)| user)
        .collect();
    if let Some(first) = api::current_user_id() {
        if !accounts.contains(&first) {
            accounts.push(first);
        }
    }
    accounts
}

/// Dispatches a gateway event of the connection identified by `connection`, so that
/// `current_user_id()` answers the account of that connection while the plugins run.
pub fn dispatch_gateway_event_from(connection: usize, event: &str, data: &serde_json::Value) {
    let is_ready = event == "READY";
    let ready_user = if is_ready { ready_user_id(data) } else { None };
    if let Some(user) = ready_user {
        api::set_current_user_id_if_unknown(user);
    }
    let account = connection_account(connection, ready_user);
    let (indices, cfg) = {
        let Ok(st) = STATE.read() else {
            return;
        };
        if st.active_gateway.is_empty() {
            return;
        }
        (st.active_gateway.clone(), Arc::clone(&st.last_config))
    };
    let _hook = crate::actions::enter_hook_scope();
    if cfg.debug_ui_ids {
        super::gateway_schema::log_first_schema(event, data);
    }
    api::with_dispatch_user_id(account, || {
        if super::people::wants_events() {
            super::people::directory::ingest(event, data);
        }
        for idx in indices {
            let p = &REGISTRY.plugins[idx];
            let ctx = PluginContext::new(p.spec(), &cfg);
            crate::actions::with_plugin_scope(p.spec().id, || {
                p.on_gateway_event(event, data, &ctx)
            });
        }
    });
    if is_ready {
        WAITING_FOR_READY
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

/// Notes that `spec` was switched on while Discord runs: a plugin that needs `READY` gets its
/// account data only with the next `READY`. An incoming plugin needs it only while no account is
/// known, since it changes nothing until it can tell other users' messages from own ones.
pub(super) fn note_enabled_at_runtime(spec: &'static api::PluginSpec) {
    let caps = spec.capabilities;
    let needs_ready = caps.contains(api::HookCaps::GATEWAY);
    let needs_account =
        caps.contains(api::HookCaps::INCOMING_MESSAGE) && api::current_user_id().is_none();
    if needs_ready || needs_account {
        WAITING_FOR_READY
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(spec.id);
    }
}

/// Forgets a plugin that was switched off.
pub(super) fn note_disabled(id: &str) {
    WAITING_FOR_READY
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(id);
}

/// Whether an enabled plugin still waits for the `READY` it missed (a restart brings it).
pub(super) fn waiting_for_ready() -> bool {
    !WAITING_FOR_READY
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_empty()
}

#[cfg(test)]
pub(super) fn reset_gateway_state_for_tests() {
    CONNECTIONS.lock().unwrap_or_else(PoisonError::into_inner).clear();
    WAITING_FOR_READY
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}
