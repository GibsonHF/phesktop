use super::*;

#[test]
fn compares_semver_and_parses_checksums() {
    assert!(is_newer_semver("0.1.0", "0.2.0"));
    assert!(is_newer_semver("0.1.0", "v0.1.1"));
    assert!(!is_newer_semver("0.2.0", "0.1.9"));
    assert!(!is_newer_semver("0.1.0", "0.1.0"));

    let sha = "a".repeat(64);
    let parsed = parse_checksums(&format!("{sha}  Phencord-macos-universal.tar.gz\n"));
    assert_eq!(parsed.get("Phencord-macos-universal.tar.gz"), Some(&sha));
}

#[test]
fn semver_handles_prerelease_and_build_metadata() {
    // Prerelease < stable
    assert!(is_newer_semver("0.1.0-rc.1", "0.1.0"));
    assert!(!is_newer_semver("0.1.0", "0.1.0-rc.1"));

    // Prerelease ordering: numeric vs lexical & alpha < beta < rc
    assert!(is_newer_semver("0.1.0-alpha.1", "0.1.0-beta.1"));
    assert!(is_newer_semver("0.1.0-rc.2", "0.1.0-rc.10"));
    assert!(is_newer_semver("0.1.0-alpha", "0.1.0-alpha.1"));
    assert!(is_newer_semver("0.1.0-1", "0.1.0-alpha"));

    // Build metadata ignored
    assert!(!is_newer_semver("0.1.0+build.1", "0.1.0+build.2"));
    assert!(!is_newer_semver("0.1.0+build.2", "0.1.0+build.1"));
    assert!(is_newer_semver("0.1.0-rc.1+sha.aaa", "0.1.0+sha.bbb"));
    assert!(!is_newer_semver("0.1.0+sha.bbb", "0.1.0-rc.1+sha.aaa"));

    // Malformed inputs
    assert!(!is_newer_semver("0.1.0-", "0.1.0"));
    assert!(!is_newer_semver("0.1.0+", "0.1.0"));
    assert!(!is_newer_semver("0.1.0.1", "0.2.0"));
}

#[test]
fn validates_github_repo_slugs() {
    assert!(validate_github_repo("phencord/phencord").is_ok());
    assert!(validate_github_repo("my-org_1/repo.rs").is_ok());

    for bad in [
        "",
        "phencord",
        "a/b/c",
        "../evil",
        "evil/..",
        "./repo",
        "owner/.",
        "owner/repo?foo=bar",
        "owner/repo#frag",
        "owner/repo with space",
        "owner/repo\nX-Injected: 1",
        "/repo",
        "owner/",
    ] {
        assert!(
            validate_github_repo(bad).is_err(),
            "expected repo slug {bad:?} to be rejected"
        );
    }
}

#[test]
fn validates_github_release_urls() {
    assert!(validate_github_url("https://github.com/phencord/phencord/releases/tag/v0.1.0").is_ok());
    assert!(validate_github_url(
        "https://objects.githubusercontent.com/github-production-release-asset/123"
    )
    .is_ok());
    assert!(
        validate_github_url("https://release-assets.githubusercontent.com/file.tar.gz").is_ok()
    );

    for bad in [
        "http://github.com/phencord/phencord",
        "https://evil.com/phencord/phencord",
        "https://github.com.evil.com/release",
        "https://github.com@evil.com/release",
        "https://github.com:444/release",
        "javascript:alert(1)",
        "file:///etc/passwd",
        "https://github.com/a b",
    ] {
        assert!(
            validate_github_url(bad).is_err(),
            "expected URL {bad:?} to be rejected"
        );
    }
}

#[test]
fn channel_parsing_and_beta_selection_skip_drafts_and_nightly() {
    assert_eq!(UpdateChannel::parse("stable"), UpdateChannel::Beta);
    assert_eq!(UpdateChannel::parse("beta"), UpdateChannel::Beta);
    assert_eq!(UpdateChannel::parse("alpha"), UpdateChannel::Beta);
    assert_eq!(UpdateChannel::parse("prerelease"), UpdateChannel::Beta);
    assert_eq!(UpdateChannel::parse("nightly"), UpdateChannel::Nightly);
    assert_eq!(UpdateChannel::parse("unknown"), UpdateChannel::Beta);
    assert_eq!(
        serde_json::from_str::<UpdateChannel>("\"stable\"").unwrap(),
        UpdateChannel::Beta
    );

    let mk = |tag: &str, draft: bool, pre: bool| GhRelease {
        tag_name: tag.to_owned(),
        name: tag.to_owned(),
        html_url: format!("https://github.com/phencord/phencord/releases/tag/{tag}"),
        body: String::new(),
        draft,
        prerelease: pre,
        published_at: None,
        assets: Vec::new(),
    };

    let chosen = select_beta_release(vec![
        mk("nightly", false, true),
        mk("v0.1.1-nightly.20261216.29", false, true),
        mk("v0.2.0", true, false),
        mk("v0.1.0-alpha.2", false, true),
        mk("v0.1.0-beta.1", false, true),
        mk("v0.1.0", false, false),
    ])
    .expect("should select highest non-draft non-nightly SemVer release");
    assert_eq!(chosen.tag_name, "v0.1.0");
    assert!(select_beta_release(vec![
        mk("nightly", false, true),
        mk("v0.1.1-nightly.20261216.29", false, true),
    ])
    .is_none());

    let chosen_nightly = select_nightly_release(vec![
        mk("nightly", false, true),
        mk("v0.1.0", false, false),
        mk("v0.1.0-beta.3", false, true),
        mk("v0.1.1-nightly.20261210.2", false, true),
        mk("v0.1.1-nightly.20261210.10", false, true),
        mk("v0.1.1-nightly.20261211.1", true, true),
    ])
    .expect("should select highest non-draft versioned nightly release");
    assert_eq!(chosen_nightly.tag_name, "v0.1.1-nightly.20261210.10");

    let legacy_nightly = select_nightly_release(vec![
        mk("v0.1.0", false, false),
        mk("nightly", false, true),
    ])
    .expect("should fall back to legacy nightly tag");
    assert_eq!(legacy_nightly.tag_name, "nightly");
}

#[test]
fn nightly_commit_extraction_and_update_detection() {
    assert_eq!(
        extract_nightly_commit("nightly", "Phencord Nightly", "Commit: `a1b2c3d4e5f6`"),
        Some("a1b2c3d".to_owned())
    );
    assert_eq!(
        extract_nightly_commit(
            "v0.1.1-nightly.20261210.15",
            "Phencord Nightly 0.1.1-nightly.20261210.15 (deadbeef1234)",
            ""
        ),
        Some("deadbee".to_owned())
    );

    let nightly_rel = ReleaseInfo {
        version: "nightly-deadbee".to_owned(),
        tag_name: "nightly".to_owned(),
        html_url: "https://github.com/phencord/phencord/releases/tag/nightly".to_owned(),
        body: String::new(),
        prerelease: true,
        channel: UpdateChannel::Nightly,
        commit: Some("deadbee".to_owned()),
        published_at: Some("2026-12-10T03:00:00Z".to_owned()),
        platform_asset_name: None,
        platform_asset_url: None,
        archive_asset_name: None,
        archive_asset_url: None,
        checksums_url: None,
        supported_phoenix_version: None,
    };
    assert!(!is_update_available(
        "0.1.0",
        "deadbee",
        "nightly",
        UpdateChannel::Nightly,
        &nightly_rel
    ));
    assert!(is_update_available(
        "0.1.0",
        "1234567",
        "nightly",
        UpdateChannel::Nightly,
        &nightly_rel
    ));
    assert!(is_update_available("0.1.0", "deadbee", "beta", UpdateChannel::Nightly, &nightly_rel));
    assert!(!is_update_available("0.1.0", "deadbee", "beta", UpdateChannel::Beta, &nightly_rel));
    let mut beta_rel = nightly_rel.clone();
    beta_rel.version = "0.1.0".to_owned();
    beta_rel.tag_name = "v0.1.0".to_owned();
    beta_rel.prerelease = false;
    beta_rel.channel = UpdateChannel::Beta;
    beta_rel.commit = None;
    assert!(is_update_available("0.1.0", "deadbee", "nightly", UpdateChannel::Beta, &beta_rel));
    assert!(!is_update_available("0.1.0", "deadbee", "beta", UpdateChannel::Beta, &beta_rel));
}

#[test]
fn validates_release_asset_names_and_standalone_selection() {
    let pat = expected_release_asset_pattern();
    assert!(validate_release_asset_name("PhencordInstaller-macos-universal.dmg").is_ok());
    assert!(validate_release_asset_name("PhencordInstaller-windows-x86_64.exe").is_ok());
    assert!(validate_release_asset_name("PhencordInstaller-linux-x86_64").is_ok());

    let long_name = "a".repeat(256);
    for bad in [
        "",
        ".",
        "..",
        "-evil.dmg",
        "../evil.dmg",
        "dir/file.dmg",
        "dir\\file.dmg",
        "/etc/passwd",
        "C:evil.exe",
        "bad name.dmg",
        "bad\0name.dmg",
        "bad\nname.dmg",
        long_name.as_str(),
    ] {
        assert!(
            validate_release_asset_name(bad).is_err(),
            "expected asset name {bad:?} to be rejected"
        );
    }

    let standalone = {
        #[cfg(target_os = "macos")]
        {
            format!("PhencordInstaller-{pat}.dmg")
        }
        #[cfg(target_os = "windows")]
        {
            format!("PhencordInstaller-{pat}.exe")
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            format!("PhencordInstaller-{pat}")
        }
    };
    let archive = {
        #[cfg(target_os = "windows")]
        {
            format!("phencord-{pat}.zip")
        }
        #[cfg(not(target_os = "windows"))]
        {
            format!("phencord-{pat}.tar.gz")
        }
    };

    assert!(is_standalone_installer_asset(&standalone));
    assert!(!is_standalone_installer_asset(&archive));
    assert!(is_platform_archive_asset(&archive));
    assert!(!is_platform_archive_asset(&standalone));
    assert!(!is_platform_archive_asset(&format!("../{archive}")));
    assert!(!is_standalone_installer_asset(&format!("../{standalone}")));

    // Rejects malicious asset name in GitHub release JSON.
    let bad_gh = GhRelease {
        tag_name: "v1.0.2".to_owned(),
        name: "v1.0.2".to_owned(),
        html_url: "https://github.com/phencord/phencord/releases/tag/v1.0.2".to_owned(),
        body: String::new(),
        draft: false,
        prerelease: false,
        published_at: None,
        assets: vec![GhAsset {
            name: format!("../{standalone}"),
            browser_download_url:
                "https://github.com/phencord/phencord/releases/download/v1.0.2/a".to_owned(),
        }],
    };
    assert!(gh_release_to_info(bad_gh, UpdateChannel::Beta).is_err());

    // Prefers standalone installer over archive regardless of listing order.
    let ok_gh = GhRelease {
        tag_name: "v1.0.2".to_owned(),
        name: "v1.0.2".to_owned(),
        html_url: "https://github.com/phencord/phencord/releases/tag/v1.0.2".to_owned(),
        body: String::new(),
        draft: false,
        prerelease: false,
        published_at: None,
        assets: vec![
            GhAsset {
                name: archive.clone(),
                browser_download_url: format!(
                    "https://github.com/phencord/phencord/releases/download/v1.0.2/{archive}"
                ),
            },
            GhAsset {
                name: standalone.clone(),
                browser_download_url: format!(
                    "https://github.com/phencord/phencord/releases/download/v1.0.2/{standalone}"
                ),
            },
        ],
    };
    let info = gh_release_to_info(ok_gh, UpdateChannel::Beta).unwrap();
    assert_eq!(info.platform_asset_name.as_deref(), Some(standalone.as_str()));
    assert_eq!(info.archive_asset_name.as_deref(), Some(archive.as_str()));
    assert!(info
        .archive_asset_url
        .as_deref()
        .is_some_and(|u| u.ends_with(&archive)));

    // Rejects traversal asset_name in download_verified_release_asset before network I/O.
    let bad_rel = ReleaseInfo {
        version: "1.0.2".to_owned(),
        tag_name: "v1.0.2".to_owned(),
        html_url: "https://github.com/phencord/phencord/releases/tag/v1.0.2".to_owned(),
        body: String::new(),
        prerelease: false,
        channel: UpdateChannel::Beta,
        commit: None,
        published_at: None,
        platform_asset_name: Some("../escape.dmg".to_owned()),
        platform_asset_url: Some(
            "https://github.com/phencord/phencord/releases/download/v1.0.2/a".to_owned(),
        ),
        archive_asset_name: Some(standalone.clone()),
        archive_asset_url: Some(
            "https://github.com/phencord/phencord/releases/download/v1.0.2/a".to_owned(),
        ),
        checksums_url: Some(
            "https://github.com/phencord/phencord/releases/download/v1.0.2/checksums.sha256"
                .to_owned(),
        ),
        supported_phoenix_version: None,
    };
    assert!(download_verified_release_asset(&bad_rel).is_err());
    // Refuses non-archive asset in download_verified_archive_asset before network I/O.
    assert!(download_verified_archive_asset(&bad_rel).is_err());
}

#[test]
fn parses_releases_atom_and_expanded_assets_safely() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <entry>
    <id>tag:github.com,2008:Repository/1/v1.0.2-nightly.20261210.21</id>
    <updated>2026-12-10T21:48:22Z</updated>
    <link rel="alternate" type="text/html" href="https://github.com/GibsonHF/phesktop/releases/tag/v1.0.2-nightly.20261210.21"/>
    <title>Phencord Nightly 1.0.2-nightly.20261210.21 (31f832bdfb06)</title>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1/v1.0.1</id>
    <updated>2026-12-10T15:53:29Z</updated>
    <link rel="alternate" type="text/html" href="https://github.com/GibsonHF/phesktop/releases/tag/v1.0.1"/>
    <title>Phencord v1.0.1</title>
  </entry>
  <entry>
    <link rel="alternate" href="https://evil.example/GibsonHF/phesktop/releases/tag/v9.9.9"/>
    <title>Evil</title>
  </entry>
  <entry>
    <link rel="alternate" href="https://github.com/GibsonHF/phesktop/releases/tag/.."/>
    <title>Traversal</title>
  </entry>
</feed>"#;

    let releases = web_fallback::parse_releases_atom(xml, "GibsonHF/phesktop");
    assert_eq!(releases.len(), 2);
    assert_eq!(releases[0].tag_name, "v1.0.2-nightly.20261210.21");
    assert!(releases[0].prerelease);
    assert_eq!(
        extract_nightly_commit(&releases[0].tag_name, &releases[0].name, &releases[0].body),
        Some("31f832b".to_owned())
    );
    assert_eq!(releases[1].tag_name, "v1.0.1");
    assert!(!releases[1].prerelease);

    let html = r#"
<ul>
  <li><a href="/GibsonHF/phesktop/releases/download/v1.0.2-nightly.20261210.21/checksums.sha256">checksums</a></li>
  <li><a href="/GibsonHF/phesktop/releases/download/v1.0.2-nightly.20261210.21/PhencordInstaller-macos-universal.dmg">dmg</a></li>
  <li><a href="/GibsonHF/phesktop/releases/download/v1.0.2-nightly.20261210.21/PhencordInstaller-windows-x86_64.exe">exe</a></li>
  <li><a href="/GibsonHF/phesktop/releases/download/v1.0.2-nightly.20261210.21/../escape.exe">bad</a></li>
  <li><a href="/other/repo/releases/download/v1.0.2-nightly.20261210.21/evil.exe">other</a></li>
</ul>"#;
    let assets = web_fallback::parse_expanded_assets_html(
        html,
        "GibsonHF/phesktop",
        "v1.0.2-nightly.20261210.21",
    );
    let names: Vec<&str> = assets.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "checksums.sha256",
            "PhencordInstaller-macos-universal.dmg",
            "PhencordInstaller-windows-x86_64.exe",
        ]
    );
    assert!(is_api_fallback_status(403));
    assert!(is_api_fallback_status(429));
    assert!(is_api_fallback_status(503));
    assert!(!is_api_fallback_status(404));
}

#[test]
fn stale_nightly_never_downgrades_newer_builds() {
    let mk_nightly = |ver: &str, commit: &str| ReleaseInfo {
        version: ver.to_owned(),
        tag_name: format!("v{ver}"),
        html_url: format!("https://github.com/phencord/phencord/releases/tag/v{ver}"),
        body: String::new(),
        prerelease: true,
        channel: UpdateChannel::Nightly,
        commit: Some(commit.to_owned()),
        published_at: None,
        platform_asset_name: None,
        platform_asset_url: None,
        archive_asset_name: None,
        archive_asset_url: None,
        checksums_url: None,
        supported_phoenix_version: None,
    };

    let stale = mk_nightly("0.1.0-nightly.20261214.26", "old9999");
    let same_pre = mk_nightly("0.1.1-nightly.20261215.27", "pre1111");
    let newer = mk_nightly("0.1.2-nightly.20261216.28", "abc1234");
    let newer_diff = mk_nightly("0.1.2-nightly.20261217.29", "def5678");

    // Older versioned nightly must never be offered to newer beta/nightly builds.
    assert!(!is_update_available("0.1.1", "cc087c3", "beta", UpdateChannel::Nightly, &stale));
    assert!(!is_update_available("0.1.1", "cc087c3", "beta", UpdateChannel::Nightly, &same_pre));
    assert!(!is_update_available("0.1.1", "abc1234", "nightly", UpdateChannel::Nightly, &stale));

    // Beta channel must NEVER notify or update to a newer nightly release (even if mislabeled).
    assert!(!is_update_available("0.1.0", "cc087c3", "beta", UpdateChannel::Beta, &newer));
    assert!(ensure_update_target("0.1.0", "cc087c3", "beta", UpdateChannel::Beta, &newer).is_err());
    let mut mislabeled_nightly = newer.clone();
    mislabeled_nightly.channel = UpdateChannel::Beta;
    assert!(!is_update_available("0.1.0", "cc087c3", "beta", UpdateChannel::Beta, &mislabeled_nightly));
    assert!(ensure_update_target("0.1.0", "cc087c3", "beta", UpdateChannel::Beta, &mislabeled_nightly).is_err());

    // Newer versioned nightly is offered on Nightly channel (not same commit).
    assert!(is_update_available("0.1.1", "cc087c3", "beta", UpdateChannel::Nightly, &newer));
    assert!(!is_update_available("0.1.1", "abc1234", "nightly", UpdateChannel::Nightly, &newer));
    assert!(is_update_available("0.1.1", "abc1234", "nightly", UpdateChannel::Nightly, &newer_diff));

    let err = ensure_update_target("0.1.1", "cc087c3", "beta", UpdateChannel::Nightly, &stale)
        .unwrap_err()
        .to_string();
    assert!(err.contains("Already up to date"), "unexpected err: {err}");
    assert!(ensure_update_target("0.1.1", "cc087c3", "beta", UpdateChannel::Nightly, &newer).is_ok());

    let mut beta_cur = stale.clone();
    beta_cur.version = "0.1.0".to_owned();
    beta_cur.tag_name = "v0.1.0".to_owned();
    beta_cur.prerelease = false;
    beta_cur.channel = UpdateChannel::Beta;
    beta_cur.commit = None;
    assert!(ensure_update_target("0.1.0", "cc087c3", "beta", UpdateChannel::Beta, &beta_cur).is_err());
    assert!(ensure_update_target("0.1.0", "abc1234", "nightly", UpdateChannel::Beta, &beta_cur).is_ok());
    let mut beta_next = beta_cur.clone();
    beta_next.version = "0.1.1".to_owned();
    beta_next.tag_name = "v0.1.1".to_owned();
    assert!(ensure_update_target("0.1.0", "cc087c3", "beta", UpdateChannel::Beta, &beta_next).is_ok());
}
