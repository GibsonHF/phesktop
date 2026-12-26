use crate::plugins::api::{
    transform_outside_code, HookCaps, NativePlugin, PluginContext, PluginSpec,
};

// ---------------------------------------------------------------------------
// 1. AddAttachments
// ---------------------------------------------------------------------------

pub(super) struct AddAttachments;

static ADD_ATTACHMENTS_SPEC: PluginSpec = PluginSpec {
    id: "addAttachments",
    name: "AddAttachments",
    description: "Allows you to add new attachments while editing messages",
    authors: &["GibsonHF"],
    tags: &[],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::EDIT_MESSAGE.0 | HookCaps::DYNAMIC_THEME.0),
    settings: &[],
};

impl NativePlugin for AddAttachments {
    fn spec(&self) -> &'static PluginSpec {
        &ADD_ATTACHMENTS_SPEC
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            ":root { --vc-add-attachments: 1; }\n\
             [class*=\"operations\"] .vc-add-attachments-btn { display: inline-flex; align-items: center; gap: 4px; cursor: pointer; }\n"
                .to_owned(),
        )
    }

    fn on_edit_message(&self, content: &mut String, _ctx: &PluginContext<'_>) -> bool {
        let mut changed = false;
        let updated = transform_outside_code(content, |chunk| {
            let mut out_lines = Vec::new();
            for line in chunk.split('\n') {
                let trimmed = line.trim();
                if let Some(url) = trimmed.strip_prefix("/attach ").map(str::trim) {
                    if url.starts_with("http://") || url.starts_with("https://") {
                        out_lines.push(url.to_owned());
                        changed = true;
                        continue;
                    }
                }
                if let Some(rest) = trimmed
                    .strip_prefix("[attach:")
                    .and_then(|s| s.strip_suffix(']'))
                    .map(str::trim)
                {
                    if rest.starts_with("http://") || rest.starts_with("https://") {
                        out_lines.push(rest.to_owned());
                        changed = true;
                        continue;
                    }
                }
                out_lines.push(line.to_owned());
            }
            out_lines.join("\n")
        });
        if changed && updated != *content {
            *content = updated;
            true
        } else {
            false
        }
    }
}

// ---------------------------------------------------------------------------
// 2. BetterUploadButton
// ---------------------------------------------------------------------------

pub(super) struct BetterUploadButton;

static BETTER_UPLOAD_BUTTON_SPEC: PluginSpec = PluginSpec {
    id: "betterUploadButton",
    name: "BetterUploadButton",
    description: "Upload with a single click, open menu with right click",
    authors: &["GibsonHF"],
    tags: &["Utility", "Shortcuts"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: &[],
};

impl NativePlugin for BetterUploadButton {
    fn spec(&self) -> &'static PluginSpec {
        &BETTER_UPLOAD_BUTTON_SPEC
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            ":root { --vc-better-upload-button: 1; }\n\
             [class*=\"attachButton\"]:hover { cursor: pointer; filter: brightness(1.1); }\n"
                .to_owned(),
        )
    }
}
