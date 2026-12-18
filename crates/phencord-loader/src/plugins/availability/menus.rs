//! Per-platform and signature-scan availability rules for context-menu, search-query, and
//! floating-motion plugins (`betterRoleContext`, `fullSearchContext`, `betterSearch`,
//! `betterSettings`, plus menu partial notes for `viewRaw` and `serverInfo`).

use super::{ScanAvailability, TargetPlatform};

/// Returns `true` when `id` requires the ABI-verified context-menu, search-query, or floating
/// motion layouts (Windows x64 and macOS arm64).
pub(super) fn uses_menu_or_motion_layout(id: &str) -> bool {
    matches!(
        id,
        "betterRoleContext" | "fullSearchContext" | "betterSearch" | "betterSettings"
    )
}

/// Appends OS-level unavailability reason phrases for menu/search/motion plugins.
pub(super) fn check_os_missing(
    id: &str,
    platform: TargetPlatform,
    out: &mut Vec<&'static str>,
) {
    if platform.has_ui_thread_bridge() {
        return;
    }
    let reason = match id {
        "betterRoleContext" | "fullSearchContext" => "the Discord context-menu and actions runtime",
        "betterSearch" => "the Discord search and actions runtime",
        "betterSettings" => "the Discord floating motion hooks",
        _ => return,
    };
    if !out.contains(&reason) {
        out.push(reason);
    }
}

/// Returns an architecture-level unavailability reason phrase when `!platform.has_actions_layout()`.
pub(super) fn check_arch_missing(id: &str, platform: TargetPlatform) -> Option<&'static str> {
    if platform.has_actions_layout() {
        return None;
    }
    match id {
        "betterRoleContext" | "fullSearchContext" => Some("Discord context-menu layout"),
        "betterSearch" => Some("Discord search query layout"),
        "betterSettings" => Some("Discord floating motion layout"),
        _ => None,
    }
}

/// Evaluates scan-level missing hooks and partial-availability notes for menu/search/motion plugins.
pub(super) fn evaluate_scan(
    id: &str,
    platform_actions_ok: bool,
    s: &ScanAvailability,
    scan_missing: &mut Vec<&'static str>,
    partial_notes: &mut Vec<String>,
) {
    let mut push = |label: &'static str| {
        if !scan_missing.contains(&label) {
            scan_missing.push(label);
        }
    };

    match id {
        "betterRoleContext" => {
            if !s.menus_pipeline1 {
                push("the Discord context-menu Pipeline 1 hooks");
            }
            if !s.actions_view_raw {
                push("the Discord clipboard and toast action hooks");
            }
            if s.menus_pipeline1 && s.actions_view_raw && !s.actions_store {
                partial_notes.push(
                    "The Discord store action hooks were not found on this Discord build, so Copy Role Color and View Permissions are unavailable (Copy Role ID still works)."
                        .to_owned(),
                );
            }
        }
        "fullSearchContext" => {
            if !s.menus_pipeline1 {
                push("the Discord context-menu Pipeline 1 hooks");
            }
            if !s.actions_view_raw {
                push("the Discord clipboard and toast action hooks");
            }
            if s.menus_pipeline1 && s.actions_view_raw && !s.actions_store {
                partial_notes.push(
                    "The Discord store action hooks were not found on this Discord build, so Jump to Message is unavailable (copy actions still work)."
                        .to_owned(),
                );
            }
        }
        "betterSearch" => {
            let ui_copy_ready = s.ui_tap_div && s.actions_view_raw;
            match (s.search_serializer, ui_copy_ready) {
                (false, false) => {
                    push("the search query serializer hook");
                    if !s.ui_tap_div {
                        push("the UI layout tap hook");
                    }
                    if !s.actions_view_raw {
                        push("the Discord clipboard and toast action hooks");
                    }
                }
                (true, false) => partial_notes.push(
                    "The UI layout tap or clipboard hooks were not found on this Discord build, so search-result row copy buttons are unavailable (query sort and NSFW overrides still work)."
                        .to_owned(),
                ),
                (false, true) => partial_notes.push(
                    "The search query serializer hook was not found on this Discord build, so default sort and NSFW overrides are unavailable (search-result row copy buttons still work)."
                        .to_owned(),
                ),
                (true, true) => {}
            }
        }
        "betterSettings" => {
            if !s.motion_fade {
                push("the floating motion fade hooks");
            }
        }
        "viewRaw" => {
            if !s.menus_pipeline1 {
                partial_notes.push(
                    "The Discord context-menu Pipeline 1 hooks were not found on this Discord build, so View Raw context-menu entries are unavailable (the message hover-bar button still works)."
                        .to_owned(),
                );
            } else if !s.menus_pipeline2 {
                partial_notes.push(
                    "The Discord context-menu Pipeline 2 hook was not found on this Discord build, so User context-menu View Raw is unavailable."
                        .to_owned(),
                );
            }
        }
        "serverInfo" if platform_actions_ok && !s.menus_pipeline1 => {
            partial_notes.push(
                "The Discord context-menu Pipeline 1 hooks were not found on this Discord build, so the Guild context-menu Server Info entry is unavailable (the Settings card still works)."
                    .to_owned(),
            );
        }
        _ => {}
    }
}
