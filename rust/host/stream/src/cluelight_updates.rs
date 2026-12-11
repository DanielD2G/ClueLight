//! ClueLight: where a ClueLight build looks for updates.
//!
//! ClueLight addition to Rubylight (2026-12-11); see `cluelight/docs/README.md`. Rubylight's updater reads Rubylight's own releases. Installing one would replace
//! ClueLight with stock Rubylight and drop ClueLight's changes (the launch modes, Xbox mode), so a
//! ClueLight build never asks Rubylight's repository. ClueLight publishes no releases of this host
//! yet: until it does, the release check contacts nobody, no installer can be offered or
//! downloaded, and the host says so instead of calling itself up to date:
//!
//! - the native API leaves the `update` feature out of `/capabilities` ([`offered`]), so a
//!   client shows no update button;
//! - `GET /update` and the console's `GET /api/updates` answer with `install_supported: false`,
//!   and the console's answer carries the reason in `updates_unavailable` ([`report`]);
//! - an install request is refused with [`UNAVAILABLE`];
//! - the tray's Check for updates says [`UNAVAILABLE`] rather than "up to date".

use serde_json::{Value, json};

/// Why this build installs no updates. No final period, like the updater's other refusals,
/// which callers end with one.
pub const UNAVAILABLE: &str = "In-app updates are not available in this ClueLight build";

/// The GitHub repository ClueLight publishes this host's releases in; `None` while there is none.
pub fn release_repository() -> Option<&'static str> {
    None
}

/// This build has a release source to check and install from.
pub fn available() -> bool {
    release_repository().is_some()
}

/// Whether the host offers to install updates: an installed service (`installed_service`, the
/// updater's own test) with a release source.
pub fn offered(installed_service: bool) -> bool {
    installed_service && available()
}

/// Marks the updater's status: without a release source the host cannot install, and the
/// console shows why (`updates_unavailable`, null when updates are available).
pub fn report(status: &mut Value) {
    if available() {
        status["updates_unavailable"] = Value::Null;
    } else {
        status["install_supported"] = json!(false);
        status["updates_unavailable"] = json!(format!("{UNAVAILABLE}."));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn no_release_source_until_cluelight_publishes_one() {
        // Never Rubylight's repository, whose installer would replace ClueLight.
        assert!(
            super::release_repository()
                .is_none_or(|repository| !repository.starts_with("RamazanKara/"))
        );
    }

    #[test]
    fn without_a_source_the_host_offers_no_update() {
        if super::available() {
            return;
        }
        // Even as the installed service, so `/capabilities` leaves `update` out.
        assert!(!super::offered(true));
        assert!(!super::offered(false));
        let mut status = json!({"install_supported": true, "phase": "idle"});
        super::report(&mut status);
        assert_eq!(status["install_supported"], false);
        assert_eq!(
            status["updates_unavailable"],
            "In-app updates are not available in this ClueLight build."
        );
        assert_eq!(status["phase"], "idle");
    }

    #[test]
    fn with_a_source_the_status_is_left_alone() {
        if !super::available() {
            return;
        }
        assert!(super::offered(true));
        assert!(!super::offered(false));
        let mut status = json!({"install_supported": true});
        super::report(&mut status);
        assert_eq!(status["install_supported"], true);
        assert!(status["updates_unavailable"].is_null());
    }

    #[test]
    fn the_reason_names_cluelight() {
        assert!(super::UNAVAILABLE.contains("ClueLight"));
        assert!(!super::UNAVAILABLE.contains("Rubylight"));
        assert!(!super::UNAVAILABLE.ends_with('.'));
    }
}
