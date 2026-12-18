pub const LOCAL_BUILD_NOTICE: &str = "Self-updates are disabled because no repository is set. \
Set updates.github_repo in config.json to enable them.";

pub fn github_updates_enabled(repo: &str) -> bool {
    !repo.trim().trim_matches('/').is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_named_repo_is_enabled() {
        assert!(github_updates_enabled("GibsonHF/phesktop"));
        assert!(github_updates_enabled("someone/phencord-fork"));
    }

    #[test]
    fn empty_repo_is_disabled() {
        assert!(!github_updates_enabled(""));
        assert!(!github_updates_enabled(" / "));
    }

    #[test]
    fn check_release_refuses_an_empty_repo_without_network() {
        let err = crate::check_release("", crate::UpdateChannel::Beta).unwrap_err();
        assert!(err.to_string().contains("no repository is set"));
    }
}
