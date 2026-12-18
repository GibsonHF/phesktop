use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginMeta {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub version: Option<String>,
    pub permissions: Vec<String>,
}

/// Extracts `// @key value` annotations from the top comment block of a JS plugin file.
pub fn parse_plugin_meta(source: &str) -> PluginMeta {
    let mut meta = PluginMeta::default();
    for line in source.lines().take(32) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(comment) = trimmed.strip_prefix("//") else {
            break;
        };
        let comment = comment.trim();
        let Some(rest) = comment.strip_prefix('@') else {
            continue;
        };
        if let Some((key, val)) = rest.split_once(char::is_whitespace) {
            let val = val.trim().to_owned();
            if val.is_empty() {
                continue;
            }
            match key.to_ascii_lowercase().as_str() {
                "id" => meta.id = val,
                "name" => meta.name = val,
                "description" => meta.description = Some(val),
                "version" => meta.version = Some(val),
                "permissions" => {
                    meta.permissions = val
                        .split(|c: char| c == ',' || c.is_whitespace())
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect();
                }
                _ => {}
            }
        }
    }
    meta
}
