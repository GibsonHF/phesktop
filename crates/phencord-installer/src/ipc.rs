use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Deserialize;
use tao::event_loop::EventLoopProxy;

use crate::{actions, UiEvent};

static MUTATION_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

pub(crate) struct InFlightGuard;

impl InFlightGuard {
    pub(crate) fn try_acquire() -> Option<Self> {
        MUTATION_IN_FLIGHT
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        MUTATION_IN_FLIGHT.store(false, Ordering::SeqCst);
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(crate) enum IpcCommand {
    Init,
    Scan { path: String },
    Install { path: String, repair: bool },
    Uninstall { path: String },
    Launch { path: String, safe: bool },
    DownloadPhoenix,
    CheckUpdate,
    SelfUpdate,
    OpenUrl { url: String },
    Quit,
}

impl IpcCommand {
    pub(crate) fn requires_in_flight_guard(&self) -> bool {
        matches!(
            self,
            Self::Scan { .. }
                | Self::Install { .. }
                | Self::Uninstall { .. }
                | Self::Launch { .. }
                | Self::DownloadPhoenix
                | Self::SelfUpdate
        )
    }
}

pub(crate) fn is_mutation_in_flight() -> bool {
    MUTATION_IN_FLIGHT.load(Ordering::SeqCst)
}

pub(crate) fn notify_busy_cannot_quit(proxy: &EventLoopProxy<UiEvent>) {
    push_event(
        proxy,
        serde_json::json!({
            "type": "busy",
            "label": "Operation in progress. Please wait until it finishes before closing."
        }),
    );
}

fn push_event(proxy: &EventLoopProxy<UiEvent>, payload: serde_json::Value) {
    let json = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned());
    let _ = proxy.send_event(UiEvent::EvalJson(json));
}

pub(crate) fn handle_ipc(raw: String, proxy: EventLoopProxy<UiEvent>) {
    let cmd: IpcCommand = match serde_json::from_str(&raw) {
        Ok(c) => c,
        Err(e) => {
            push_event(
                &proxy,
                serde_json::json!({ "type": "modal_error", "title": "Oh No :(", "message": format!("IPC error: {e}") }),
            );
            return;
        }
    };

    if matches!(cmd, IpcCommand::Quit) {
        if is_mutation_in_flight() {
            notify_busy_cannot_quit(&proxy);
        } else {
            let _ = proxy.send_event(UiEvent::Quit);
        }
        return;
    }

    let guard = if cmd.requires_in_flight_guard() {
        match InFlightGuard::try_acquire() {
            Some(g) => Some(g),
            None => return,
        }
    } else {
        None
    };

    std::thread::spawn(move || {
        let _guard = guard;
        match cmd {
            IpcCommand::Init => match actions::collect_snapshot() {
                Ok(snap) => push_event(&proxy, serde_json::json!({ "type": "snapshot", "data": snap })),
                Err(e) => push_event(
                    &proxy,
                    serde_json::json!({ "type": "modal_error", "title": "Oh No :(", "message": e.to_string() }),
                ),
            },
            IpcCommand::Scan { path } => {
                push_event(
                    &proxy,
                    serde_json::json!({ "type": "busy", "label": "Checking Discord Phoenix compatibility (sigscan)..." }),
                );
                match actions::scan_phoenix_binary(&PathBuf::from(path)) {
                    Ok(sig) => push_event(&proxy, serde_json::json!({ "type": "sigscan", "data": sig })),
                    Err(e) => push_event(
                        &proxy,
                        serde_json::json!({ "type": "modal_error", "title": "Compatibility Check Failed", "message": e.to_string() }),
                    ),
                }
            }
            IpcCommand::Install { path, repair } => {
                let label = if repair {
                    "Repairing shadow copy and reinstalling Phencord..."
                } else {
                    "Installing Phencord..."
                };
                push_event(&proxy, serde_json::json!({ "type": "busy", "label": label }));
                match actions::install_phencord(&PathBuf::from(&path), repair) {
                    Ok(msg) => {
                        if let Ok(snap) = actions::collect_snapshot() {
                            push_event(&proxy, serde_json::json!({ "type": "snapshot", "data": snap }));
                        }
                        push_event(
                            &proxy,
                            serde_json::json!({
                                "type": "modal_success",
                                "title": if repair { "Repaired!" } else { "Installed!" },
                                "message": "Phencord was successfully installed!",
                                "extra": msg,
                                "launch_path": path
                            }),
                        );
                    }
                    Err(e) => push_event(
                        &proxy,
                        serde_json::json!({ "type": "modal_error", "title": "Install Failed", "message": e.to_string() }),
                    ),
                }
            }
            IpcCommand::Uninstall { path } => {
                push_event(
                    &proxy,
                    serde_json::json!({ "type": "busy", "label": "Uninstalling Phencord..." }),
                );
                match actions::uninstall_phencord(&PathBuf::from(path)) {
                    Ok(msg) => {
                        if let Ok(snap) = actions::collect_snapshot() {
                            push_event(&proxy, serde_json::json!({ "type": "snapshot", "data": snap }));
                        }
                        push_event(
                            &proxy,
                            serde_json::json!({
                                "type": "modal_success",
                                "title": "Uninstalled",
                                "message": "Phencord has been uninstalled!",
                                "extra": msg
                            }),
                        );
                    }
                    Err(e) => push_event(
                        &proxy,
                        serde_json::json!({ "type": "modal_error", "title": "Uninstall Failed", "message": e.to_string() }),
                    ),
                }
            }
            IpcCommand::Launch { path, safe } => {
                push_event(
                    &proxy,
                    serde_json::json!({ "type": "busy", "label": "Launching Phencord..." }),
                );
                match actions::launch_phencord(&PathBuf::from(path), safe) {
                    Ok(msg) => push_event(
                        &proxy,
                        serde_json::json!({
                            "type": "modal_success",
                            "title": "Launched!",
                            "message": "Discord Phoenix started with Phencord.",
                            "extra": msg
                        }),
                    ),
                    Err(e) => push_event(
                        &proxy,
                        serde_json::json!({ "type": "modal_error", "title": "Launch Failed", "message": e.to_string() }),
                    ),
                }
            }
            IpcCommand::DownloadPhoenix => {
                push_event(
                    &proxy,
                    serde_json::json!({ "type": "busy", "label": "Downloading official Discord Phoenix from updates.discord.com & verifying SHA-256..." }),
                );
                match actions::download_official_phoenix() {
                    Ok((ver, path)) => {
                        if let Ok(snap) = actions::collect_snapshot() {
                            push_event(&proxy, serde_json::json!({ "type": "snapshot", "data": snap }));
                        }
                        push_event(
                            &proxy,
                            serde_json::json!({
                                "type": "modal_success",
                                "title": "Discord Phoenix Ready!",
                                "message": format!("Downloaded official Discord Phoenix v{ver}."),
                                "extra": path
                            }),
                        );
                    }
                    Err(e) => push_event(
                        &proxy,
                        serde_json::json!({ "type": "modal_error", "title": "Download Failed", "message": e.to_string() }),
                    ),
                }
            }
            IpcCommand::CheckUpdate => match actions::check_updates_summary() {
                Ok(val) => push_event(&proxy, serde_json::json!({ "type": "update", "data": val })),
                Err(e) => push_event(
                    &proxy,
                    serde_json::json!({ "type": "update_err", "message": e.to_string() }),
                ),
            },
            IpcCommand::SelfUpdate => {
                push_event(
                    &proxy,
                    serde_json::json!({ "type": "busy", "label": "Downloading, installing, and restarting Phencord Installer..." }),
                );
                match actions::self_update_installer() {
                    Ok(outcome) => {
                        if outcome.relaunched {
                            std::process::exit(0);
                        }
                        push_event(
                            &proxy,
                            serde_json::json!({
                                "type": "modal_success",
                                "title": "Installer Update Ready",
                                "message": outcome.message,
                                "extra": outcome.detail,
                            }),
                        );
                    }
                    Err(e) => push_event(
                        &proxy,
                        serde_json::json!({
                            "type": "modal_error",
                            "title": "Installer Update Failed",
                            "message": e.to_string(),
                            "offer_release_url": true,
                        }),
                    ),
                }
            }
            IpcCommand::OpenUrl { url } => {
                if let Err(e) = actions::open_external_url(&url) {
                    push_event(
                        &proxy,
                        serde_json::json!({ "type": "modal_error", "title": "Blocked URL", "message": e.to_string() }),
                    );
                }
            }
            IpcCommand::Quit => {}
        }
    });
}
