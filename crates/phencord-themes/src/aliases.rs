/// Maps popular Vencord / BetterDiscord / Discord Web CSS custom properties
/// onto Discord Phoenix's `SemanticColors` token names.
/// Unmapped `--<token>` variables pass through directly as `<token>` so themes
/// can also target native Phoenix token names verbatim.
pub fn map_var_to_phoenix_tokens(var_name: &str) -> Vec<String> {
    let stripped = var_name.strip_prefix("--").unwrap_or(var_name);
    let mapped: &[&str] = match stripped {
        "background-primary" | "bg-base-primary" | "bg-overlay-2" => &[
            "background-base-low",
            "bg-base-primary",
            "background-primary",
        ],
        "background-secondary" | "bg-base-secondary" => &[
            "background-base-lower",
            "bg-base-secondary",
            "background-secondary",
        ],
        "background-secondary-alt" | "background-tertiary" | "bg-base-tertiary" => &[
            "background-base-lowest",
            "bg-base-tertiary",
            "background-tertiary",
        ],
        "background-floating" | "bg-surface-overlay" => &[
            "background-surface-highest",
            "background-floating",
        ],
        "channeltextarea-background" | "input-background" => &[
            "background-surface-high",
            "channeltextarea-background",
            "input-background",
        ],
        "background-modifier-hover" => &["background-mod-subtle", "background-modifier-hover"],
        "background-modifier-active" | "background-modifier-selected" => {
            &["background-mod-normal", "background-modifier-selected"]
        }
        "text-normal" | "text-primary" => &["text-default", "text-primary", "text-normal"],
        "text-muted" => &["text-muted", "text-subtle"],
        "header-primary" => &["text-strong", "header-primary"],
        "header-secondary" => &["text-default", "header-secondary"],
        "brand-500" | "brand-experiment" | "background-accent" => {
            &["background-brand", "background-accent", "brand-500"]
        }
        "interactive-normal" => &["icon-default", "interactive-normal"],
        "interactive-hover" | "interactive-active" => &["icon-strong", "interactive-active"],
        _ => return vec![stripped.to_owned()],
    };
    mapped.iter().map(|s| (*s).to_owned()).collect()
}
