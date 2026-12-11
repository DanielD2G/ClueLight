//! ClueHost: which releases a ClueHost build may offer as an update.
//!
//! ClueHost addition to Rubylight (2026-12-11); see `docs/rubylight-base.md` in the ClueHost
//! repository. Rubylight's updater reads Rubylight's own releases. Installing one would replace
//! ClueHost with stock Rubylight and drop ClueHost's changes (the launch modes, Xbox mode), so a
//! ClueHost build never offers one. ClueHost publishes no releases of this host yet; until it does,
//! no release is offered, and "Check for updates" finds nothing newer.

use serde_json::Value;

/// Whether this build may offer `release`, one of the releases the updater found.
pub fn offers(release: &Value) -> bool {
    // Every release the updater can see today is upstream Rubylight's.
    let _ = release;
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn upstream_releases_are_never_offered() {
        let release = json!({
            "tag_name": "7.8.6",
            "draft": false,
            "prerelease": false,
            "assets": [{
                "name": "rubylight-setup-7.8.6.exe",
                "browser_download_url":
                    "https://github.com/RamazanKara/Rubylight/releases/download/7.8.6/rubylight-setup-7.8.6.exe",
            }],
        });
        assert!(!offers(&release));
    }
}
