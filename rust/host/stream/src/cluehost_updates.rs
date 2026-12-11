//! ClueHost: where a ClueHost build looks for updates.
//!
//! ClueHost addition to Rubylight (2026-12-11); see `docs/rubylight-base.md` in the ClueHost
//! repository. Rubylight's updater reads Rubylight's own releases. Installing one would replace
//! ClueHost with stock Rubylight and drop ClueHost's changes (the launch modes, Xbox mode), so a
//! ClueHost build never asks Rubylight's repository. ClueHost publishes no releases of this host
//! yet: until it does, the release check contacts nobody and finds nothing newer, so no installer
//! can be offered or downloaded.

/// The GitHub repository ClueHost publishes this host's releases in; `None` while there is none.
pub fn release_repository() -> Option<&'static str> {
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn no_release_source_until_cluehost_publishes_one() {
        // Never Rubylight's repository, whose installer would replace ClueHost.
        assert!(
            super::release_repository()
                .is_none_or(|repository| !repository.starts_with("RamazanKara/"))
        );
    }
}
