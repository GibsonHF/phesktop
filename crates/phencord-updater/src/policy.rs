pub const UPSTREAM_REPO: &str = "GibsonHF/phesktop";

pub const LOCAL_BUILD_NOTICE: &str = "This is a locally built Phencord fork; self-updates are disabled. \
Set updates.github_repo in config.json to your own repository to enable them.";

pub fn github_updates_enabled(repo: &str) -> bool {
    let repo = repo.trim().trim_matches('/');
    !repo.is_empty() && !repo.eq_ignore_ascii_case(UPSTREAM_REPO)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstream_default_is_disabled() {
        assert!(!github_updates_enabled(UPSTREAM_REPO));
        assert!(!github_updates_enabled("gibsonhf/PHESKTOP"));
        assert!(!github_updates_enabled(" GibsonHF/phesktop/ "));
        assert!(!github_updates_enabled(""));
    }

    #[test]
    fn custom_repo_is_enabled() {
        assert!(github_updates_enabled("someone/phencord-fork"));
        assert!(github_updates_enabled("GibsonHF/phesktop-linux"));
    }

    #[test]
    fn check_release_refuses_upstream_without_network() {
        let err = crate::check_release(UPSTREAM_REPO, crate::UpdateChannel::Beta).unwrap_err();
        assert!(err.to_string().contains("locally built"));
    }
}
