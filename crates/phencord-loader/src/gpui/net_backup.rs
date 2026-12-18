//! Hardened HTTP client, SSRF URL validation, filename sanitizers, and settings bundle I/O.

use std::fs;
use std::io::{self, Read as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::atomic::Ordering;
use std::sync::PoisonError;
use std::time::Duration;

use phencord_common::{PhencordConfig, PhencordPaths};
use phencord_updater::CURRENT_VERSION;
use serde::{Deserialize, Serialize};

use super::cache::{
    cached_config, flush_pending_config_save, update_cached_config, CONFIG_DIRTY, CONFIG_LOCK,
};

pub(super) const MAX_HTTP_BODY_BYTES: u64 = 2 * 1024 * 1024;

fn is_forbidden_ipv4(ip: Ipv4Addr) -> bool {
    let oct = ip.octets();
    let is_this_network = oct[0] == 0;
    let is_cgnat = oct[0] == 100 && (oct[1] & 0xc0) == 64;
    let is_reserved = oct[0] >= 240;
    is_this_network
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || is_cgnat
        || is_reserved
}

fn is_forbidden_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_forbidden_ipv4(v4);
    }
    let seg = ip.segments();
    // Block deprecated IPv4-compatible `::/96` range (`::`, `::1`, `::127.0.0.1`, etc.).
    let is_compat_v4 = seg[..6] == [0; 6];
    // Block NAT64 well-known prefix `64:ff9b::/96` when it embeds a forbidden IPv4 address.
    if seg[..6] == [0x0064, 0xff9b, 0, 0, 0, 0] {
        let embedded = Ipv4Addr::from((u32::from(seg[6]) << 16) | u32::from(seg[7]));
        if is_forbidden_ipv4(embedded) {
            return true;
        }
    }
    let is_unique_local = (seg[0] & 0xfe00) == 0xfc00;
    let is_link_local = (seg[0] & 0xffc0) == 0xfe80;
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_compat_v4
        || is_unique_local
        || is_link_local
}

fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_ipv4(v4),
        IpAddr::V6(v6) => is_forbidden_ipv6(v6),
    }
}

/// Validates every resolved socket address against SSRF IP blocks so callers can hand the
/// checked addresses directly to `ureq` without a second DNS lookup (preventing DNS rebinding).
pub(super) fn filter_public_socket_addrs(
    addrs: impl IntoIterator<Item = SocketAddr>,
) -> io::Result<Vec<SocketAddr>> {
    let resolved: Vec<SocketAddr> = addrs.into_iter().collect();
    if resolved.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "host resolved to no addresses",
        ));
    }
    if resolved.iter().any(|addr| is_forbidden_ip(addr.ip())) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "host resolved to a private, loopback, or link-local IP address",
        ));
    }
    Ok(resolved)
}

fn resolve_public_socket_addrs(netloc: &str) -> io::Result<Vec<SocketAddr>> {
    let iter = netloc.to_socket_addrs()?;
    filter_public_socket_addrs(iter)
}

/// Validates that `url` is strictly `https://` and does not target loopback, link-local,
/// RFC1918 private, CGNAT, ULA, IPv4-mapped IPv6, single-label, or local host literals.
pub(crate) fn validate_public_https_url(url: &str) -> Result<(), &'static str> {
    if url.is_empty() || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("URL must be a valid https:// address");
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return Err("URL must use https://");
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err("URL authority is invalid");
    }
    if let Some(after_bracket) = authority.strip_prefix('[') {
        let Some(end) = after_bracket.find(']') else {
            return Err("invalid IPv6 literal");
        };
        let host = &after_bracket[..end];
        let trailing = &after_bracket[end + 1..];
        if !trailing.is_empty()
            && !trailing
                .strip_prefix(':')
                .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err("invalid port in URL");
        }
        let ip: Ipv6Addr = host.parse().map_err(|_| "invalid IPv6 address")?;
        if is_forbidden_ipv6(ip) {
            return Err("private or loopback IPv6 addresses are not allowed");
        }
        return Ok(());
    }

    let (host_raw, port_opt) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if let Some(p) = port_opt {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return Err("invalid port in URL");
        }
    }
    let host = host_raw.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
    {
        return Err("localhost and local hosts are not allowed");
    }
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        if is_forbidden_ipv4(ip) {
            return Err("private, loopback, or link-local IP addresses are not allowed");
        }
        return Ok(());
    }
    if !host.contains('.') {
        return Err("single-label internal hostnames are not allowed");
    }
    // Reject obfuscated numeric/octal/hex IPv4 host forms (e.g. `2130706433`, `0x7f000001`, `0177.0.0.1`).
    if host.split('.').all(|part| {
        !part.is_empty()
            && (part.bytes().all(|b| b.is_ascii_digit())
                || part
                    .strip_prefix("0x")
                    .is_some_and(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_hexdigit())))
    }) {
        return Err("numeric host literals are not allowed");
    }
    Ok(())
}

pub(crate) fn hardened_http_agent_with_timeout(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .resolver(resolve_public_socket_addrs)
        .timeout(timeout)
        .redirects(0)
        .build()
}

pub(super) fn hardened_http_agent() -> ureq::Agent {
    hardened_http_agent_with_timeout(Duration::from_secs(10))
}

pub(super) fn read_response_capped(resp: ureq::Response, max_bytes: u64) -> Result<String, String> {
    let mut buf = Vec::new();
    resp.into_reader()
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.len() as u64 > max_bytes {
        return Err(format!(
            "response exceeds {} MiB limit",
            max_bytes / (1024 * 1024)
        ));
    }
    String::from_utf8(buf).map_err(|e| format!("response is not valid UTF-8: {e}"))
}

pub(super) fn sanitize_online_theme_filename(url: &str, idx: usize) -> String {
    let raw_seg = url
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .rsplit('/')
        .next()
        .unwrap_or("");
    let cleaned: String = raw_seg
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_start_matches('.');
    if trimmed.is_empty() || trimmed == "theme.css" {
        format!("online-{idx}.theme.css")
    } else if trimmed.ends_with(".theme.css") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}.theme.css")
    }
}

pub(super) fn sanitize_dialog_filename(default_name: &str) -> String {
    let cleaned: String = default_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .collect();
    let trimmed = cleaned.trim_start_matches('.');
    if trimmed.is_empty() {
        "phencord-settings.json".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct SettingsBundle {
    pub(super) version: String,
    pub(super) exported_at_unix: u64,
    pub(super) config: PhencordConfig,
    #[serde(default)]
    pub(super) quickcss: String,
}

pub(super) fn build_settings_bundle(paths: &PhencordPaths) -> SettingsBundle {
    flush_pending_config_save();
    let config = (*cached_config(paths)).clone();
    let quickcss = fs::read_to_string(paths.root.join("quickcss.css")).unwrap_or_default();
    let exported_at_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    SettingsBundle {
        version: CURRENT_VERSION.to_owned(),
        exported_at_unix,
        config,
        quickcss,
    }
}

fn sanitize_imported_config(
    paths: &PhencordPaths,
    local: &PhencordConfig,
    mut imported: PhencordConfig,
) -> PhencordConfig {
    // Preserve local-only security-critical and host-build state so untrusted imports/cloud payloads
    // cannot hijack the updater repository, cloud sync endpoint, safe mode, or local Phoenix tracking.
    imported.updates.github_repo = local.updates.github_repo.clone();
    imported.updates.last_phoenix_sha = local.updates.last_phoenix_sha.clone();
    imported.updates.dismissed_phoenix_sha = local.updates.dismissed_phoenix_sha.clone();
    imported.updates.dismissed_phoenix_version = local.updates.dismissed_phoenix_version.clone();
    imported.cloud.backend_url = local.cloud.backend_url.clone();
    imported.safe_mode = local.safe_mode;

    // Require `backdrop.image` to stay strictly contained inside Phencord's root directory.
    if let Some(ref img) = imported.backdrop.image {
        let trimmed = img.trim();
        if trimmed.is_empty() || paths.resolve_contained(trimmed).is_none() {
            imported.backdrop.image = None;
            imported.backdrop.enabled = false;
        } else {
            imported.backdrop.image = Some(trimmed.to_owned());
        }
    }
    imported
}

pub(super) fn apply_settings_json(paths: &PhencordPaths, raw: &str) -> Result<(), String> {
    let parsed_bundle = serde_json::from_str::<SettingsBundle>(raw).ok();
    let (imported_cfg, imported_quickcss) = match parsed_bundle {
        Some(bundle) => (bundle.config, Some(bundle.quickcss)),
        None => (
            serde_json::from_str::<PhencordConfig>(raw).map_err(|e| e.to_string())?,
            None,
        ),
    };

    {
        let _guard = CONFIG_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let local = PhencordConfig::load_or_default(&paths.config_file).unwrap_or_default();
        let sanitized = sanitize_imported_config(paths, &local, imported_cfg);
        CONFIG_DIRTY.store(false, Ordering::Release);
        let prev_write = crate::mark_self_config_write(&sanitized);
        if let Err(e) = sanitized.save(&paths.config_file) {
            crate::restore_self_config_write(prev_write);
            return Err(e.to_string());
        }
        if let Some(qcss) = imported_quickcss {
            let _ = fs::write(paths.root.join("quickcss.css"), qcss);
        }
        update_cached_config(&sanitized);
    }

    #[cfg(not(test))]
    crate::apply_all_user_config(paths);
    #[cfg(test)]
    super::cache::invalidate_ui_caches();
    Ok(())
}
