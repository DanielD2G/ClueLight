//! The migration from the C++ ClueHost: a full installation replaces it as Rubylight's setup
//! replaces Vibepollo, importing its settings and paired devices first.
//!
//! ClueHost addition to Rubylight (2026-12-11); see `docs/rubylight-base.md` section 6.3 in the
//! ClueHost repository. The C++ ClueHost (a fork of Vibepollo, ClueHost's `master` branch) owns:
//!
//! - its Apps & features entry `Uninstall\ClueHost`, shown as "ClueHost", with `InstallLocation`
//!   (`C:\ClueHost` by default) and `config\sunshine.conf` inside it;
//! - the service `ClueHostService`, the record `HKLM\SOFTWARE\ClueHost`, the firewall rules
//!   "ClueHost" and "ClueHost WGC helper", and the shortcut `ClueHost.lnk` in Start and on the
//!   public desktop.
//!
//! Its test installations (`ClueHost-<id>`) are developer tools and are left alone.
//!
//! Its `uninstall.exe`, started from its own folder, copies itself to `%TEMP%`, starts the copy
//! and exits at once, so setup would go on while the copy still removes the service and the
//! shortcut. With `--relocated` it runs in place and setup waits for it. It keeps `config\`
//! (settings and paired devices), which setup has imported by then, and it keeps the drivers
//! when an `ApolloService` exists, which an installed stock Rubylight runs as.
use crate::{detect::Product, log::line, system};
use anyhow::{Context, Result, bail};
use std::{path::PathBuf, time::Duration};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

/// The C++ ClueHost's key under `...\Uninstall`, and its `DisplayName`.
pub const ENTRY: &str = "ClueHost";
/// The C++ ClueHost's service.
pub const SERVICE: &str = "ClueHostService";
/// The C++ ClueHost's firewall rules.
pub const FIREWALL_RULES: [&str; 2] = ["ClueHost", "ClueHost WGC helper"];
/// What setup calls the C++ ClueHost while it replaces it: "ClueHost" alone would read as this
/// one.
pub const DISPLAY_NAME: &str = "ClueHost (previous host)";
/// Its uninstaller's codes for success (`OK`) and success that needs a restart (`RESTART`).
const OK: i32 = 0;
const RESTART: i32 = 3010;

/// Whether an Apps & features entry is the C++ ClueHost's. Only HKLM: it installs for all users.
pub fn is_cpp_cluehost(key: &str, product: &Product) -> bool {
    product.root == HKEY_LOCAL_MACHINE
        && key.eq_ignore_ascii_case(ENTRY)
        && product.name.trim().eq_ignore_ascii_case(ENTRY)
}

/// Whether a previous host the scan found is the C++ ClueHost, which it renamed
/// [`DISPLAY_NAME`].
pub fn is_replaced(product: &Product) -> bool {
    product.root == HKEY_LOCAL_MACHINE
        && product.key.eq_ignore_ascii_case(ENTRY)
        && product.name == DISPLAY_NAME
}

/// Whether the C++ ClueHost is installed: its Apps entry or its service.
pub fn cpp_installed() -> bool {
    let entry = format!("{}\\{ENTRY}", crate::detect::UNINSTALL);
    system::registry_string(HKEY_LOCAL_MACHINE, &entry, "DisplayName").is_some()
        || system::service_program(SERVICE).is_some()
}

/// Removes the C++ ClueHost's firewall rules, unless it is still installed and needs them.
pub fn remove_firewall_rules() {
    if cpp_installed() {
        line("the C++ ClueHost is installed: its firewall rules stay");
        return;
    }
    for rule in FIREWALL_RULES {
        system::firewall_remove(rule);
    }
}

/// The C++ ClueHost's uninstaller and the arguments that run it in place, silently, and wait.
pub fn uninstall_command(product: &Product) -> Option<(PathBuf, [String; 4])> {
    let location = product.location.as_ref()?;
    Some((
        location.join("uninstall.exe"),
        [
            "--silent".into(),
            "--relocated".into(),
            "--dir".into(),
            location.display().to_string(),
        ],
    ))
}

/// Runs the C++ ClueHost's uninstaller. Returns whether Windows must restart.
pub fn remove(product: &Product) -> Result<bool> {
    let (program, arguments) =
        uninstall_command(product).context("its installation folder is unknown")?;
    if !program.is_file() {
        bail!("{} is missing", program.display());
    }
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let (code, _) = system::run(
        &program.display().to_string(),
        &arguments,
        Duration::from_secs(300),
    )?;
    removal_result(code)
}

fn removal_result(code: i32) -> Result<bool> {
    match code {
        OK => Ok(false),
        RESTART => Ok(true),
        code => bail!("its uninstaller exited with {code}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::HKEY_CURRENT_USER;

    fn product(name: &str, location: Option<&str>) -> Product {
        Product {
            key: ENTRY.into(),
            name: name.into(),
            version: "1.4.0".into(),
            location: location.map(PathBuf::from),
            uninstall: Some("\"C:\\ClueHost\\uninstall.exe\"".into()),
            quiet_uninstall: Some("\"C:\\ClueHost\\uninstall.exe\" --silent".into()),
            msi: false,
            root: HKEY_LOCAL_MACHINE,
        }
    }

    #[test]
    fn only_the_cpp_hosts_own_entry_is_taken_for_it() {
        let cpp = product("ClueHost", Some("C:\\ClueHost"));
        assert!(is_cpp_cluehost("ClueHost", &cpp));
        assert!(is_cpp_cluehost("cluehost", &cpp));
        // This ClueHost's own entry and the C++ host's test installations.
        assert!(!is_cpp_cluehost(
            crate::cluelight_identity::UNINSTALL_KEY,
            &cpp
        ));
        assert!(!is_cpp_cluehost(
            "ClueHost-t1",
            &product("ClueHost (t1)", None)
        ));
        // Another program that happens to use the key.
        assert!(!is_cpp_cluehost(
            "ClueHost",
            &product("Something else", None)
        ));
        let mut per_user = cpp;
        per_user.root = HKEY_CURRENT_USER;
        assert!(!is_cpp_cluehost("ClueHost", &per_user));
    }

    #[test]
    fn the_scan_lists_it_as_a_previous_host_to_replace() {
        use crate::detect::{Found, classify_product};
        let mut found = Found::default();
        let mut cpp = product("ClueHost", Some(r"C:\ClueHost"));
        classify_product(&mut found, ENTRY, cpp.clone());
        assert!(found.butterpollo.is_none());
        assert_eq!(found.legacy.len(), 1);
        assert_eq!(found.legacy[0].name, DISPLAY_NAME);
        assert!(is_replaced(&found.legacy[0]));
        assert!(!is_replaced(&cpp));
        // This ClueHost's own entry, shown as "ClueHost" too.
        let mut found = Found::default();
        cpp.key = crate::cluelight_identity::UNINSTALL_KEY.into();
        classify_product(&mut found, crate::cluelight_identity::UNINSTALL_KEY, cpp);
        assert!(found.butterpollo.is_some());
        assert!(found.legacy.is_empty());
    }

    #[test]
    fn its_uninstaller_runs_in_place_silently_on_its_own_folder() {
        let (program, arguments) =
            uninstall_command(&product("ClueHost", Some("D:\\Clue Host"))).unwrap();
        assert_eq!(program, PathBuf::from("D:\\Clue Host\\uninstall.exe"));
        assert_eq!(
            arguments,
            ["--silent", "--relocated", "--dir", "D:\\Clue Host"]
        );
        assert!(uninstall_command(&product("ClueHost", None)).is_none());
    }

    #[test]
    fn a_restart_is_success_and_anything_else_a_failure() {
        assert!(!removal_result(0).unwrap());
        assert!(removal_result(3010).unwrap());
        for code in [1, 1603, 1618] {
            assert!(removal_result(code).is_err(), "{code}");
        }
    }

    #[test]
    fn none_of_its_names_is_this_hosts() {
        use crate::cluelight_identity as ours;
        // Each name against this host's names of the same kind: the C++ host's uninstall
        // entry "ClueHost" is also this host's service name, which is no clash.
        assert!(!SERVICE.eq_ignore_ascii_case(ours::SERVICE));
        assert!(!SERVICE.eq_ignore_ascii_case(ours::SIDE_BY_SIDE_SERVICE));
        assert!(!ENTRY.eq_ignore_ascii_case(ours::UNINSTALL_KEY));
        assert!(!FIREWALL_RULES.contains(&ours::FIREWALL_RULE));
        assert!(FIREWALL_RULES.contains(&ours::LEGACY_FIREWALL_RULE));
    }

    /// The replacing install removes it with this module, and nothing else removes its firewall
    /// rules while it may still be installed.
    #[test]
    fn the_setup_uses_this_module() {
        let detect = include_str!("detect.rs").replace("\r\n", "\n");
        assert!(detect.contains("crate::cluehost_migration::is_cpp_cluehost(key, &product)"));
        assert!(detect.contains("    crate::cluehost_migration::SERVICE,\n"));
        let install = include_str!("install.rs").replace("\r\n", "\n");
        assert!(install.contains("crate::cluehost_migration::is_replaced(legacy)"));
        assert!(install.contains("crate::cluehost_migration::remove(legacy)"));
        let uninstall = include_str!("uninstall.rs").replace("\r\n", "\n");
        for source in [&install, &uninstall] {
            assert!(!source.contains("firewall_remove(LEGACY_FIREWALL_RULE)"));
        }
        assert!(uninstall.contains("crate::cluehost_migration::remove_firewall_rules()"));
    }
}
