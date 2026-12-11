//! The driver rule: ClueHost shares Rubylight's drivers with an installed stock Rubylight, and
//! never removes, downgrades or replaces them with another release's.
//!
//! ClueHost addition to Rubylight (2026-12-11); see `docs/rubylight-base.md` section 6.3 in the
//! ClueHost repository. ClueHost is built from Rubylight's tree and ships Rubylight's display,
//! gamepad and USB audio drivers unchanged, under their own names. Windows keeps one copy of each:
//! the last setup to install one wins, and a host only drives a driver that speaks exactly its
//! protocol. So while stock Rubylight is installed:
//!
//! - ClueHost's setup, update and repair install the drivers only when ClueHost is built on the
//!   same Rubylight release as the installed one, whose drivers are then the same. Otherwise they
//!   leave the drivers as stock Rubylight installed them, and say why.
//! - ClueHost's uninstall never removes them.
//!
//! Without stock Rubylight, ClueHost's setup handles the drivers as Rubylight's does.
use crate::{cluelight_owner, detect::UNINSTALL, system};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

/// Stock Rubylight's Apps & features entry, which both its normal and its side-by-side
/// installation write, and the service of a normal one, should the entry be lost. The setup
/// carries no other of stock's names (tools/cluehost/check_package.py).
const STOCK_ENTRY: &str = "Butterpollo";
const STOCK_SERVICE: &str = "ApolloService";

/// The release ClueHost is built on: its tree's workspace version, as stock's setup records it.
pub fn base_release() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Stock Rubylight on this PC: `Some` with its version (empty when only its service says it is
/// there), `None` when it is not installed.
pub fn stock_rubylight() -> Option<String> {
    let entry = format!("{UNINSTALL}\\{STOCK_ENTRY}");
    let version = system::registry_string(HKEY_LOCAL_MACHINE, &entry, "DisplayVersion");
    let name = system::registry_string(HKEY_LOCAL_MACHINE, &entry, "DisplayName");
    if version.is_some() || name.is_some() {
        return Some(version.unwrap_or_default());
    }
    cluelight_owner::stock_rubylight_service(
        STOCK_SERVICE,
        system::service_program(STOCK_SERVICE).as_deref(),
    )
    .then(String::new)
}

/// Why ClueHost must leave the drivers alone, or `None` when it may install them.
pub fn install_refusal(stock: Option<&str>, ours: &str) -> Option<String> {
    let stock = stock?;
    if !stock.trim().is_empty() && stock.trim() == ours {
        return None;
    }
    let installed = if stock.trim().is_empty() {
        "A Rubylight of unknown version".to_owned()
    } else {
        format!("Rubylight {}", stock.trim())
    };
    Some(format!(
        "{installed} is installed on this PC and shares its virtual display, gamepad and USB audio drivers with ClueHost. \
         ClueHost is built on Rubylight {ours}, so setup left the drivers as Rubylight installed them: replacing them with \
         another release's would break Rubylight. If ClueHost reports that a driver speaks another protocol, install a \
         ClueHost built on the same Rubylight release, or uninstall Rubylight and run ClueHost's setup again."
    ))
}

/// Why ClueHost's uninstall must keep the drivers, or `None` when it may remove them.
pub fn removal_refusal(stock: Option<&str>) -> Option<String> {
    stock.map(|_| {
        "Rubylight is installed on this PC and uses the same virtual display, gamepad and USB audio drivers, \
         so they stay installed."
            .to_owned()
    })
}

/// Whether ClueHost may install, update or repair the shared drivers now. When not, the reason
/// goes to `notes` and the setup log.
pub fn may_install(notes: &mut Vec<String>) -> bool {
    match install_refusal(stock_rubylight().as_deref(), base_release()) {
        None => true,
        Some(reason) => {
            crate::log::line(format!("drivers left alone: {reason}"));
            notes.push(reason);
            false
        }
    }
}

/// Whether ClueHost's uninstall may remove the shared drivers. When not, the reason goes to
/// `notes` and the setup log.
pub fn may_remove(notes: &mut Vec<String>) -> bool {
    match removal_refusal(stock_rubylight().as_deref()) {
        None => true,
        Some(reason) => {
            crate::log::line(format!("drivers kept: {reason}"));
            notes.push(reason);
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_stock_rubylight_the_drivers_are_cluehosts_to_handle() {
        assert_eq!(install_refusal(None, "7.8.5"), None);
        assert_eq!(removal_refusal(None), None);
    }

    #[test]
    fn with_stock_rubylight_only_the_same_release_installs_drivers() {
        assert_eq!(install_refusal(Some("7.8.5"), "7.8.5"), None);
        assert_eq!(install_refusal(Some(" 7.8.5 "), "7.8.5"), None);
        // Newer or older: never downgrade or replace stock's drivers.
        for stock in ["7.9.0", "7.8.4", "8.0.0-rc.1"] {
            let reason = install_refusal(Some(stock), "7.8.5").unwrap();
            assert!(
                reason.contains(&format!("Rubylight {stock} is installed")),
                "{reason}"
            );
            assert!(reason.contains("built on Rubylight 7.8.5"), "{reason}");
        }
        // Only its service says it is there.
        let reason = install_refusal(Some(""), "7.8.5").unwrap();
        assert!(reason.contains("unknown version"), "{reason}");
    }

    #[test]
    fn with_stock_rubylight_the_uninstall_never_removes_drivers() {
        assert!(removal_refusal(Some("7.8.5")).is_some());
        assert!(removal_refusal(Some("")).is_some());
    }

    /// Every path that installs, repairs or removes the shared drivers asks first.
    #[test]
    fn every_driver_path_asks_first() {
        let drivers = include_str!("install/drivers.rs").replace("\r\n", "\n");
        let run = drivers.split("pub(super) fn run_drivers(").nth(1).unwrap();
        let run = run.split("restart_needed |= display_step(").next().unwrap();
        assert!(run.contains("crate::cluelight_drivers::may_install(notes)"));
        let repair = include_str!("install/driver_repair.rs").replace("\r\n", "\n");
        let repair = repair
            .split("pub(crate) fn repair_drivers_in(")
            .nth(1)
            .unwrap();
        let repair = repair.split("run_repair_steps(").next().unwrap();
        assert!(repair.contains("crate::cluelight_drivers::may_install("));
        let uninstall = include_str!("uninstall.rs").replace("\r\n", "\n");
        let uninstall = uninstall.split("pub fn uninstall(").nth(1).unwrap();
        let ask = uninstall
            .find("crate::cluelight_drivers::may_remove(")
            .unwrap();
        let first_removal = uninstall.find("RUBYLIGHT_DISPLAY_SCRIPT").unwrap();
        assert!(ask < first_removal);
    }
}
