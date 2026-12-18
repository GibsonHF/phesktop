use std::collections::{BTreeMap, HashSet};

use phencord_common::BackdropFit;
use serde::{Deserialize, Serialize};

use crate::aliases::map_var_to_phoenix_tokens;
use crate::color::{parse_css_color, Color};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeMeta {
    pub name: String,
    pub description: Option<String>,
    pub author: Option<String>,
    pub version: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ThemeBackdropOverride {
    pub image: Option<String>,
    pub opacity: Option<f32>,
    pub dim: Option<f32>,
    pub blur: Option<f32>,
    pub fit: Option<BackdropFit>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ParsedTheme {
    pub meta: ThemeMeta,
    pub raw_vars: BTreeMap<String, String>,
    /// Resolved Phoenix `SemanticColors` token name -> RGBA color.
    pub semantic_colors: BTreeMap<String, Color>,
    pub backdrop: ThemeBackdropOverride,
}

impl ParsedTheme {
    /// Returns true if any background token has alpha < 255 or a backdrop image is requested.
    pub fn wants_translucent_backdrop(&self) -> bool {
        if self.backdrop.image.as_deref().is_some_and(|s| !s.is_empty()) {
            return true;
        }
        self.semantic_colors
            .iter()
            .any(|(k, c)| k.starts_with("background-") && c.a < 255)
    }
}

pub fn parse_meta_header(src: &str) -> ThemeMeta {
    let mut meta = ThemeMeta::default();
    let trimmed = src.trim_start();
    if let Some(end) = trimmed.strip_prefix("/*").and_then(|s| s.find("*/")) {
        let block = &trimmed[2..2 + end];
        for line in block.lines() {
            let line = line.trim().trim_start_matches('*').trim();
            if let Some(rest) = line.strip_prefix('@') {
                if let Some((k, v)) = rest.split_once(char::is_whitespace) {
                    let val = v.trim().to_owned();
                    if val.is_empty() {
                        continue;
                    }
                    match k.to_ascii_lowercase().as_str() {
                        "name" => meta.name = val,
                        "description" => meta.description = Some(val),
                        "author" => meta.author = Some(val),
                        "version" => meta.version = Some(val),
                        _ => {}
                    }
                }
            }
        }
    }
    meta
}

const MAX_VAR_DEPTH: usize = 16;
const MAX_RESOLVED_LEN: usize = 4096;
const MAX_UNQUOTE_ITERS: usize = 8;

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn strip_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let bytes = src.as_bytes();
    let mut i = 0;
    let mut in_quote: Option<u8> = None;
    while i < bytes.len() {
        if let Some(q) = in_quote {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                out.push('\\');
                i += 1;
                let ch = src[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
                continue;
            }
            if bytes[i] == q || bytes[i] == b'\n' {
                in_quote = None;
            }
            let ch = src[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        } else if bytes[i] == b'"' || bytes[i] == b'\'' {
            in_quote = Some(bytes[i]);
            out.push(bytes[i] as char);
            i += 1;
        } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            let ch = src[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SelectorScope {
    Root,
    Dark,
    Light,
    Ignored,
}

fn classify_selector(selector: &str) -> SelectorScope {
    let mut matched_dark = false;
    let mut matched_light = false;
    let mut matched_root = false;

    for part in selector.split(',') {
        let tok = part.trim();
        match tok {
            ":root" | "html" | "body" | "*" | "#app-mount" => matched_root = true,
            ".theme-dark" | ".theme-darker" | ".theme-midnight" | ":root.theme-dark" => {
                matched_dark = true
            }
            ".theme-light" | ":root.theme-light" => matched_light = true,
            _ => {}
        }
    }
    if matched_dark {
        SelectorScope::Dark
    } else if matched_light {
        SelectorScope::Light
    } else if matched_root {
        SelectorScope::Root
    } else {
        SelectorScope::Ignored
    }
}

fn resolve_var_value(
    val: &str,
    vars: &BTreeMap<String, String>,
    visiting: &mut HashSet<String>,
    memo: &mut BTreeMap<String, String>,
    depth: usize,
) -> String {
    if depth >= MAX_VAR_DEPTH {
        return truncate_utf8(val.trim(), MAX_RESOLVED_LEN).to_owned();
    }
    let mut current = truncate_utf8(val.trim(), MAX_RESOLVED_LEN).to_owned();
    let mut search_from = 0usize;
    for _ in 0..32 {
        if search_from >= current.len() {
            break;
        }
        let Some(rel_start) = current[search_from..].find("var(") else {
            break;
        };
        let start = search_from + rel_start;
        let rest = &current[start + 4..];
        // Find matching closing paren supporting nested var().
        let mut depth_parens = 1i32;
        let mut end_rel = None;
        for (idx, ch) in rest.char_indices() {
            match ch {
                '(' => depth_parens += 1,
                ')' => {
                    depth_parens -= 1;
                    if depth_parens == 0 {
                        end_rel = Some(idx);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end_rel) = end_rel else {
            break;
        };
        let inner = &rest[..end_rel];
        let (var_name, fallback) = match inner.split_once(',') {
            Some((n, fb)) => (n.trim(), Some(fb.trim())),
            None => (inner.trim(), None),
        };
        let replacement = if let Some(cached) = memo.get(var_name) {
            cached.clone()
        } else if !visiting.contains(var_name) {
            if let Some(found) = vars.get(var_name) {
                visiting.insert(var_name.to_owned());
                let resolved = resolve_var_value(found, vars, visiting, memo, depth + 1);
                visiting.remove(var_name);
                memo.insert(var_name.to_owned(), resolved.clone());
                resolved
            } else if let Some(fb) = fallback {
                resolve_var_value(fb, vars, visiting, memo, depth + 1)
            } else {
                String::new()
            }
        } else {
            fallback
                .map(|fb| truncate_utf8(fb, MAX_RESOLVED_LEN).to_owned())
                .unwrap_or_default()
        };

        let span_end = start + 4 + end_rel + 1;
        let new_len = current.len() - (span_end - start) + replacement.len();
        if new_len > MAX_RESOLVED_LEN {
            let avail = MAX_RESOLVED_LEN.saturating_sub(start);
            let clipped = truncate_utf8(&replacement, avail);
            current.replace_range(start..span_end, clipped);
            let trimmed_len = truncate_utf8(&current, MAX_RESOLVED_LEN).len();
            current.truncate(trimmed_len);
            break;
        }
        current.replace_range(start..span_end, &replacement);
        search_from = start + replacement.len();
    }
    truncate_utf8(current.trim(), MAX_RESOLVED_LEN).to_owned()
}

fn unquote(s: &str) -> String {
    let mut t = s.trim();
    for _ in 0..MAX_UNQUOTE_ITERS {
        if let Some(inner) = t
            .strip_prefix("url(")
            .and_then(|x| x.strip_suffix(')'))
        {
            t = inner.trim();
        } else if let Some(inner) = t.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
            t = inner.trim();
        } else if let Some(inner) = t.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) {
            t = inner.trim();
        } else {
            break;
        }
    }
    t.trim_matches('"').trim_matches('\'').trim().to_owned()
}

/// Parses a `.theme.css` file for the requested `mode` (`Dark` / `Light`).
pub fn parse_theme_css(src: &str, mode: ThemeMode) -> ParsedTheme {
    let meta = parse_meta_header(src);
    let clean = strip_comments(src);

    let mut root_vars = BTreeMap::new();
    let mut mode_vars = BTreeMap::new();

    let mut rest = clean.as_str();
    while let Some(open) = rest.find('{') {
        let selector = rest[..open].trim();
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('}') else {
            break;
        };
        let body = &after_open[..close];
        rest = &after_open[close + 1..];

        let scope = classify_selector(selector);
        let target_map = match (scope, mode) {
            (SelectorScope::Root, _) => &mut root_vars,
            (SelectorScope::Dark, ThemeMode::Dark) => &mut mode_vars,
            (SelectorScope::Light, ThemeMode::Light) => &mut mode_vars,
            _ => continue,
        };

        for decl in body.split(';') {
            let decl = decl.trim();
            if !decl.starts_with("--") {
                continue;
            }
            if let Some((name, val)) = decl.split_once(':') {
                let key = name.trim().to_owned();
                let val = val
                    .trim()
                    .trim_end_matches("!important")
                    .trim()
                    .to_owned();
                if !val.is_empty() {
                    target_map.insert(key, val);
                }
            }
        }
    }

    let mut merged = root_vars;
    merged.extend(mode_vars);

    let mut memo: BTreeMap<String, String> = BTreeMap::new();
    let mut resolved_vars = BTreeMap::new();
    for (k, v) in &merged {
        if let Some(cached) = memo.get(k) {
            resolved_vars.insert(k.clone(), cached.clone());
            continue;
        }
        let mut visiting = HashSet::new();
        visiting.insert(k.clone());
        let resolved = resolve_var_value(v, &merged, &mut visiting, &mut memo, 0);
        memo.insert(k.clone(), resolved.clone());
        resolved_vars.insert(k.clone(), resolved);
    }

    let mut backdrop = ThemeBackdropOverride::default();
    if let Some(img) = resolved_vars.get("--phencord-bg-image") {
        let u = unquote(img);
        if !u.is_empty() {
            backdrop.image = Some(u);
        }
    }
    if let Some(op) = resolved_vars.get("--phencord-bg-opacity") {
        backdrop.opacity = op
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 1.0));
    }
    if let Some(dim) = resolved_vars.get("--phencord-bg-dim") {
        backdrop.dim = dim
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 1.0));
    }
    if let Some(blur) = resolved_vars.get("--phencord-bg-blur") {
        backdrop.blur = blur
            .trim_end_matches("px")
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 64.0));
    }
    if let Some(fit) = resolved_vars.get("--phencord-bg-fit") {
        backdrop.fit = match unquote(fit).to_ascii_lowercase().as_str() {
            "contain" => Some(BackdropFit::Contain),
            "stretch" => Some(BackdropFit::Stretch),
            "cover" => Some(BackdropFit::Cover),
            _ => None,
        };
    }

    let mut semantic_colors = BTreeMap::new();
    for (k, v) in &resolved_vars {
        if k.starts_with("--phencord-") {
            continue;
        }
        let Some(color) = parse_css_color(v) else {
            continue;
        };
        for token in map_var_to_phoenix_tokens(k) {
            semantic_colors.insert(token, color);
        }
    }

    ParsedTheme {
        meta,
        raw_vars: resolved_vars,
        semantic_colors,
        backdrop,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn parses_vencord_style_theme_with_vars_and_backdrop() {
        let css = r#"
        /**
         * @name Midnight Glass
         * @author test
         * @version 1.2.0
         */
        :root {
            --accent: #7c5cff;
            --phencord-bg-image: "backgrounds/city.jpg";
            --phencord-bg-blur: 14px;
            --background-primary: rgba(18, 20, 28, 0.70);
            --brand-500: var(--accent);
        }
        "#;
        let parsed = parse_theme_css(css, ThemeMode::Dark);
        assert_eq!(parsed.meta.name, "Midnight Glass");
        assert_eq!(parsed.backdrop.image.as_deref(), Some("backgrounds/city.jpg"));
        assert_eq!(parsed.backdrop.blur, Some(14.0));
        assert!(parsed.wants_translucent_backdrop());
        assert_eq!(
            parsed.semantic_colors.get("background-base-low"),
            Some(&Color::rgba(18, 20, 28, 179))
        );
        assert_eq!(
            parsed.semantic_colors.get("background-brand"),
            Some(&Color::rgba(0x7c, 0x5c, 0xff, 255))
        );
    }

    #[test]
    fn css_billion_laughs_dag_is_fast_and_bounded() {
        // 30-level 4-way DAG = 4^30 (~10^18) expansions without memoization + size cap.
        let mut css = String::from(":root {\n--a0: AAAAAAAAAAAAAAAA;\n");
        for i in 1..=30 {
            let prev = i - 1;
            css.push_str(&format!(
                "--a{i}: var(--a{prev}) var(--a{prev}) var(--a{prev}) var(--a{prev});\n"
            ));
        }
        // Also reverse-ordered names so worst-case evaluation starts from the deepest root.
        css.push_str("--z30: BBBBBBBBBBBBBBBB;\n");
        for i in (0..30).rev() {
            let next = i + 1;
            css.push_str(&format!(
                "--z{i:02}: var(--z{next:02}) var(--z{next:02}) var(--z{next:02}) var(--z{next:02});\n"
            ));
        }
        css.push_str("}\n");

        let t0 = Instant::now();
        let parsed = parse_theme_css(&css, ThemeMode::Dark);
        let elapsed = t0.elapsed();
        assert!(
            elapsed.as_millis() < 250,
            "Billion Laughs expansion took too long: {elapsed:?}"
        );
        for (k, v) in &parsed.raw_vars {
            assert!(
                v.len() <= MAX_RESOLVED_LEN,
                "var {k} exceeded MAX_RESOLVED_LEN: {} bytes",
                v.len()
            );
        }
    }

    #[test]
    fn rejects_non_finite_backdrop_floats_and_preserves_quoted_comments() {
        let css = r#"
        :root {
            /* real comment */
            --phencord-bg-image: "backgrounds/not/*a*/comment.png";
            --phencord-bg-blur: NaN;
            --phencord-bg-dim: inf;
            --phencord-bg-opacity: -infinity;
        }
        "#;
        let parsed = parse_theme_css(css, ThemeMode::Dark);
        assert_eq!(
            parsed.backdrop.image.as_deref(),
            Some("backgrounds/not/*a*/comment.png")
        );
        assert_eq!(parsed.backdrop.blur, None);
        assert_eq!(parsed.backdrop.dim, None);
        assert_eq!(parsed.backdrop.opacity, None);
    }

    #[test]
    fn unquote_handles_deeply_nested_url_without_recursion() {
        let nested = format!("{}file.png{}", "url(".repeat(1000), ")".repeat(1000));
        let out = unquote(&nested);
        assert!(!out.is_empty());
    }
}
