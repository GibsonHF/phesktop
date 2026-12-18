//! CustomRPC settings schema and plugin specification.

use crate::plugins::api::{HookCaps, PluginSpec, SelectChoice, SettingDef, SettingKind};

// ============================================================================
// 8. CustomRPC
// ============================================================================

const CUSTOM_RPC_TYPE_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Playing",
        value: "0",
    },
    SelectChoice {
        label: "Listening",
        value: "2",
    },
    SelectChoice {
        label: "Watching",
        value: "3",
    },
    SelectChoice {
        label: "Competing",
        value: "5",
    },
];

const CUSTOM_RPC_TIMESTAMP_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "None",
        value: "0",
    },
    SelectChoice {
        label: "Since Discord opened",
        value: "1",
    },
    SelectChoice {
        label: "Since your current local time",
        value: "2",
    },
    SelectChoice {
        label: "Custom",
        value: "3",
    },
];

const CUSTOM_RPC_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "enablePresence",
        label: "Enable Presence",
        description: "Whether to show the presence",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "config",
        label: "Config",
        description: "",
        kind: SettingKind::String {
            default: "",
            placeholder: "Optional JSON Rich Presence config",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "appID",
        label: "Application ID",
        description: "ID of an application you created in the Discord Developer Portal (numeric)",
        kind: SettingKind::String {
            default: "",
            placeholder: "123456789012345678",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "appName",
        label: "Application Name",
        description: "Name shown as the Rich Presence activity title (empty: the application's own name)",
        kind: SettingKind::String {
            default: "",
            placeholder: "Application's own name",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "details",
        label: "Details",
        description: "First line below the activity name",
        kind: SettingKind::String {
            default: "",
            placeholder: "Details text",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "state",
        label: "State",
        description: "Second line below details",
        kind: SettingKind::String {
            default: "",
            placeholder: "State text",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "type",
        label: "Activity Type",
        description: "Activity type displayed on your profile",
        kind: SettingKind::Select {
            default: "0",
            options: CUSTOM_RPC_TYPE_OPTIONS,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "timestampMode",
        label: "Timestamp Mode",
        description: "How elapsed/remaining timestamps are attached",
        kind: SettingKind::Select {
            default: "0",
            options: CUSTOM_RPC_TIMESTAMP_OPTIONS,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "startTime",
        label: "Custom Start Time",
        description: "Unix timestamp in seconds (when Timestamp Mode is Custom)",
        kind: SettingKind::Number {
            default: 0.0,
            min: 0.0,
            max: 4_102_444_800.0,
            step: 1.0,
            unit: "s",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "endTime",
        label: "Custom End Time",
        description: "Unix timestamp in seconds (when Timestamp Mode is Custom)",
        kind: SettingKind::Number {
            default: 0.0,
            min: 0.0,
            max: 4_102_444_800.0,
            step: 1.0,
            unit: "s",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "imageBig",
        label: "Large Image",
        description: "Large image asset key or external HTTPS URL",
        kind: SettingKind::String {
            default: "",
            placeholder: "https://... or asset_key",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "imageBigTooltip",
        label: "Large Image Tooltip",
        description: "Hover text for the large image",
        kind: SettingKind::String {
            default: "",
            placeholder: "Tooltip text",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "imageSmall",
        label: "Small Image",
        description: "Small image asset key or external HTTPS URL",
        kind: SettingKind::String {
            default: "",
            placeholder: "https://... or asset_key",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "imageSmallTooltip",
        label: "Small Image Tooltip",
        description: "Hover text for the small image",
        kind: SettingKind::String {
            default: "",
            placeholder: "Tooltip text",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "buttonOneText",
        label: "Button 1 Text",
        description: "Label for the first Rich Presence button (max 32 chars)",
        kind: SettingKind::String {
            default: "",
            placeholder: "Visit Website",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "buttonOneURL",
        label: "Button 1 URL",
        description: "Target URL for the first button",
        kind: SettingKind::String {
            default: "",
            placeholder: "https://example.com",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "buttonTwoText",
        label: "Button 2 Text",
        description: "Label for the second Rich Presence button (max 32 chars)",
        kind: SettingKind::String {
            default: "",
            placeholder: "Source Code",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "buttonTwoURL",
        label: "Button 2 URL",
        description: "Target URL for the second button",
        kind: SettingKind::String {
            default: "",
            placeholder: "https://example.com",
        },
        requires_restart: false,
    },
];

pub(super) const CUSTOM_RPC_SPEC: PluginSpec = PluginSpec {
    id: "customRPC",
    name: "CustomRPC",
    description: "Add a fully customisable Rich Presence (Game status) to your Discord profile",
    authors: &["GibsonHF"],
    tags: &["Activity", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &["_api/userSettings"],
    capabilities: HookCaps::RPC_IPC
        .union(HookCaps::DYNAMIC_THEME)
        .union(HookCaps::LOCAL_STORE),
    settings: CUSTOM_RPC_SETTINGS,
};
