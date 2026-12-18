use std::collections::BTreeSet;
use std::io::Read as _;

use anyhow::{bail, Context, Result};

use super::download::{validate_github_url, validate_release_asset_name};
use super::semver::{is_nightly_tag, parse_semver};
use super::{GhAsset, GhRelease, UpdateChannel};

const MAX_WEB_ATOM_BYTES: u64 = 1024 * 1024;
const MAX_WEB_HTML_BYTES: u64 = 512 * 1024;
const MAX_ASSET_PROBES: usize = 3;

pub(super) fn is_safe_release_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 128
        && tag != "."
        && tag != ".."
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
}

fn unescape_xml_entities(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() {
        return None;
    }
    let (head, tail) = s.split_at(prefix.len());
    head.eq_ignore_ascii_case(prefix).then_some(tail)
}

fn extract_tag_from_release_url<'a>(url: &'a str, repo: &str) -> Option<&'a str> {
    let prefix = format!("https://github.com/{repo}/releases/tag/");
    let rest = strip_prefix_ignore_ascii_case(url.trim(), &prefix)?;
    let tag = rest.split(['?', '#', '/']).next().unwrap_or("");
    is_safe_release_tag(tag).then_some(tag)
}

fn extract_xml_element_text(entry: &str, elem: &str) -> Option<String> {
    let open = format!("<{elem}");
    let close = format!("</{elem}>");
    let start_idx = entry.find(&open)?;
    let after_open = &entry[start_idx + open.len()..];
    let first = after_open.as_bytes().first().copied()?;
    if first != b'>' && !first.is_ascii_whitespace() {
        return None;
    }
    let gt = after_open.find('>')?;
    let content_start = &after_open[gt + 1..];
    let end_idx = content_start.find(&close)?;
    Some(unescape_xml_entities(content_start[..end_idx].trim()))
}

pub(super) fn parse_releases_atom(xml: &str, repo: &str) -> Vec<GhRelease> {
    let mut out = Vec::new();
    let mut seen_tags = BTreeSet::new();

    for raw_entry in xml.split("<entry>").skip(1) {
        let Some(end_idx) = raw_entry.find("</entry>") else {
            continue;
        };
        let entry = &raw_entry[..end_idx];

        let mut tag_found: Option<(String, String)> = None;
        let mut rest = entry;
        while let Some(pos) = rest.find("href=\"") {
            let after = &rest[pos + 6..];
            let Some(end_q) = after.find('"') else {
                break;
            };
            let href = unescape_xml_entities(&after[..end_q]);
            if let Some(tag) = extract_tag_from_release_url(&href, repo) {
                let canonical_url = format!("https://github.com/{repo}/releases/tag/{tag}");
                tag_found = Some((tag.to_owned(), canonical_url));
                break;
            }
            rest = &after[end_q + 1..];
        }

        let Some((tag_name, html_url)) = tag_found else {
            continue;
        };
        if !seen_tags.insert(tag_name.clone()) {
            continue;
        }
        let name = extract_xml_element_text(entry, "title").unwrap_or_else(|| tag_name.clone());
        let published_at = extract_xml_element_text(entry, "updated");
        let prerelease = parse_semver(&tag_name)
            .and_then(|sv| sv.prerelease)
            .is_some()
            || is_nightly_tag(&tag_name);

        out.push(GhRelease {
            tag_name,
            name,
            html_url,
            body: String::new(),
            draft: false,
            prerelease,
            published_at,
            assets: Vec::new(),
        });
    }

    out
}

pub(super) fn parse_expanded_assets_html(html: &str, repo: &str, tag: &str) -> Vec<GhAsset> {
    let rel_prefix = format!("/{repo}/releases/download/{tag}/");
    let abs_prefix = format!("https://github.com/{repo}/releases/download/{tag}/");
    let mut seen = BTreeSet::new();
    let mut assets = Vec::new();

    let mut rest = html;
    while let Some(pos) = rest.find("href=\"") {
        let after = &rest[pos + 6..];
        let Some(end_q) = after.find('"') else {
            break;
        };
        let raw_href = &after[..end_q];
        rest = &after[end_q + 1..];

        let tail = strip_prefix_ignore_ascii_case(raw_href, &rel_prefix)
            .or_else(|| strip_prefix_ignore_ascii_case(raw_href, &abs_prefix));
        let Some(asset_raw) = tail else {
            continue;
        };
        let asset_name = asset_raw.split(['?', '#']).next().unwrap_or("");
        if validate_release_asset_name(asset_name).is_err() {
            continue;
        }
        if !seen.insert(asset_name.to_owned()) {
            continue;
        }
        let download_url = format!("https://github.com/{repo}/releases/download/{tag}/{asset_name}");
        if validate_github_url(&download_url).is_ok() {
            assets.push(GhAsset {
                name: asset_name.to_owned(),
                browser_download_url: download_url,
            });
        }
    }

    assets
}

fn fetch_expanded_assets(agent: &ureq::Agent, repo: &str, tag: &str) -> Result<Vec<GhAsset>> {
    if !is_safe_release_tag(tag) {
        bail!("invalid release tag in web fallback: {tag:?}");
    }
    let url = format!("https://github.com/{repo}/releases/expanded_assets/{tag}");
    validate_github_url(&url)?;
    let resp = agent
        .get(&url)
        .set("Accept", "text/html")
        .call()
        .with_context(|| format!("GitHub web asset lookup failed for {repo}@{tag}"))?;
    if !(200..300).contains(&resp.status()) {
        bail!(
            "GitHub web asset lookup returned HTTP {} for {repo}@{tag}",
            resp.status()
        );
    }
    let mut html = String::new();
    resp.into_reader()
        .take(MAX_WEB_HTML_BYTES)
        .read_to_string(&mut html)
        .context("failed reading GitHub expanded_assets HTML")?;
    Ok(parse_expanded_assets_html(&html, repo, tag))
}

fn fetch_latest_non_nightly_via_web(agent: &ureq::Agent, repo: &str) -> Result<GhRelease> {
    let url = format!("https://github.com/{repo}/releases/latest");
    validate_github_url(&url)?;
    let resp = agent
        .get(&url)
        .call()
        .with_context(|| format!("GitHub web beta release check failed for {repo}"))?;
    let status = resp.status();
    if !matches!(status, 301 | 302 | 303 | 307 | 308) {
        bail!("GitHub releases/latest returned unexpected HTTP {status} for {repo}");
    }
    let loc = resp
        .header("Location")
        .context("GitHub releases/latest redirect missing Location header")?;
    validate_github_url(loc)?;
    let tag = extract_tag_from_release_url(loc, repo)
        .with_context(|| format!("GitHub releases/latest did not point to a release tag: {loc}"))?
        .to_owned();
    if is_nightly_tag(&tag) {
        bail!("GitHub releases/latest points to a nightly tag: {tag}");
    }
    let assets = fetch_expanded_assets(agent, repo, &tag)?;
    Ok(GhRelease {
        html_url: format!("https://github.com/{repo}/releases/tag/{tag}"),
        name: tag.clone(),
        tag_name: tag,
        body: String::new(),
        draft: false,
        prerelease: false,
        published_at: None,
        assets,
    })
}

fn fetch_atom_releases(agent: &ureq::Agent, repo: &str) -> Result<Vec<GhRelease>> {
    let url = format!("https://github.com/{repo}/releases.atom");
    validate_github_url(&url)?;
    let resp = agent
        .get(&url)
        .set("Accept", "application/atom+xml, application/xml, text/xml")
        .call()
        .with_context(|| format!("GitHub web releases feed check failed for {repo}"))?;
    if !(200..300).contains(&resp.status()) {
        bail!(
            "GitHub releases.atom returned HTTP {} for {repo}",
            resp.status()
        );
    }
    let mut xml = String::new();
    resp.into_reader()
        .take(MAX_WEB_ATOM_BYTES)
        .read_to_string(&mut xml)
        .context("failed reading GitHub releases.atom")?;
    Ok(parse_releases_atom(&xml, repo))
}

fn attach_best_candidate_assets(
    agent: &ureq::Agent,
    repo: &str,
    candidates: Vec<GhRelease>,
) -> Result<Option<GhRelease>> {
    let mut fallback_first: Option<GhRelease> = None;
    for mut rel in candidates.into_iter().take(MAX_ASSET_PROBES) {
        let assets = fetch_expanded_assets(agent, repo, &rel.tag_name).unwrap_or_default();
        let has_checksums = assets.iter().any(|a| a.name == "checksums.sha256");
        rel.assets = assets;
        if has_checksums {
            return Ok(Some(rel));
        }
        if fallback_first.is_none() {
            fallback_first = Some(rel);
        }
    }
    Ok(fallback_first)
}

/// Fallback release resolver using `github.com` web feeds (`releases/latest`, `releases.atom`,
/// and `releases/expanded_assets/<tag>`) when `api.github.com` is rate-limited (HTTP 403/429).
pub(super) fn fetch_release_via_web(
    agent: &ureq::Agent,
    repo: &str,
    channel: UpdateChannel,
) -> Result<GhRelease> {
    match channel {
        UpdateChannel::Beta => {
            let releases = fetch_atom_releases(agent, repo)?;
            let mut semver_cands: Vec<_> = releases
                .into_iter()
                .filter(|r| !is_nightly_tag(&r.tag_name))
                .filter_map(|r| parse_semver(&r.tag_name).map(|sv| (sv, r)))
                .collect();
            semver_cands.sort_by(|(a, _), (b, _)| b.cmp(a));
            let ordered: Vec<GhRelease> = semver_cands.into_iter().map(|(_, r)| r).collect();
            if let Some(best) = attach_best_candidate_assets(agent, repo, ordered)? {
                Ok(best)
            } else {
                fetch_latest_non_nightly_via_web(agent, repo)
                    .context("no published beta SemVer release found on GitHub")
            }
        }
        UpdateChannel::Nightly => {
            let releases = fetch_atom_releases(agent, repo)?;
            let mut semver_cands = Vec::new();
            let mut legacy_cands = Vec::new();
            for r in releases.into_iter().filter(|r| is_nightly_tag(&r.tag_name)) {
                if let Some(sv) = parse_semver(&r.tag_name) {
                    semver_cands.push((sv, r));
                } else {
                    legacy_cands.push(r);
                }
            }
            semver_cands.sort_by(|(a, _), (b, _)| b.cmp(a));
            let mut ordered: Vec<GhRelease> = semver_cands.into_iter().map(|(_, r)| r).collect();
            ordered.extend(legacy_cands);
            attach_best_candidate_assets(agent, repo, ordered)?
                .context("no published nightly release found on GitHub")
        }
    }
}
