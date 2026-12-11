//! The migration from the C++ ClueHost: a full installation replaces it as Rubylight's setup
//! replaces Vibepollo, importing its settings and paired devices first.
//!
//! ClueLight addition to Rubylight (2026-12-11); see `cluelight/docs/README.md` section 6.3. The
//! legacy C++ ClueHost (a fork of Vibepollo, `DanielD2G/ClueHost`'s `master` branch), which
//! ClueLight succeeds, owns:
//!
//! - its Apps & features entry `Uninstall\ClueHost`, shown as "ClueHost", with `InstallLocation`
//!   (`C:\ClueHost` by default) and `config\sunshine.conf` inside it;
//! - the service `ClueHostService`, the record `HKLM\SOFTWARE\ClueHost`, the firewall rules
//!   "ClueHost" and "ClueHost WGC helper", and the shortcut `ClueHost.lnk` in Start and on the
//!   public desktop.
//!
//! Its test installations (`ClueHost-<id>`) are developer tools and are left alone. Its names are
//! kept here, as `LEGACY_*`, only so that ClueLight can find and replace it.
//!
//! Its `uninstall.exe`, started from its own folder, copies itself to `%TEMP%`, starts the copy
//! and exits at once, so setup would go on while the copy still removes the service and the
//! shortcut. With `--relocated` it runs in place and setup waits for it. It keeps `config\`
//! (settings and paired devices), which setup has imported by then, and it keeps the drivers
//! when an `ApolloService` exists, which an installed stock Rubylight runs as.
use crate::{detect::Product, log::line, system};
use anyhow::{Context, Result, bail};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

/// The C++ ClueHost's key under `...\Uninstall`, and its `DisplayName`.
pub const LEGACY_ENTRY: &str = "ClueHost";
/// The C++ ClueHost's service.
pub const LEGACY_SERVICE: &str = "ClueHostService";
/// The C++ ClueHost's firewall rules.
pub const LEGACY_FIREWALL_RULES: [&str; 2] = ["ClueHost", "ClueHost WGC helper"];
/// The C++ ClueHost's shortcut, in the Start menu for every user and on the public desktop.
pub const LEGACY_SHORTCUT: &str = "ClueHost.lnk";
/// What setup calls the C++ ClueHost while it replaces it.
pub const DISPLAY_NAME: &str = "ClueHost (previous host)";
/// Its uninstaller's codes for success (`OK`) and success that needs a restart (`RESTART`).
const OK: i32 = 0;
const RESTART: i32 = 3010;

/// Whether an Apps & features entry is the C++ ClueHost's. Only HKLM: it installs for all users.
pub fn is_cpp_cluehost(key: &str, product: &Product) -> bool {
    product.root == HKEY_LOCAL_MACHINE
        && key.eq_ignore_ascii_case(LEGACY_ENTRY)
        && product.name.trim().eq_ignore_ascii_case(LEGACY_ENTRY)
}

/// Whether a previous host the scan found is the C++ ClueHost, which it renamed
/// [`DISPLAY_NAME`].
pub fn is_replaced(product: &Product) -> bool {
    product.root == HKEY_LOCAL_MACHINE
        && product.key.eq_ignore_ascii_case(LEGACY_ENTRY)
        && product.name == DISPLAY_NAME
}

/// Whether the C++ ClueHost is installed: its Apps entry or its service.
pub fn cpp_installed() -> bool {
    let entry = format!("{}\\{LEGACY_ENTRY}", crate::detect::UNINSTALL);
    system::registry_string(HKEY_LOCAL_MACHINE, &entry, "DisplayName").is_some()
        || system::service_program(LEGACY_SERVICE).is_some()
}

/// Removes the C++ ClueHost's firewall rules, unless it is still installed and needs them.
pub fn remove_firewall_rules() {
    if cpp_installed() {
        line("the C++ ClueHost is installed: its firewall rules stay");
        return;
    }
    for rule in LEGACY_FIREWALL_RULES {
        system::firewall_remove(rule);
    }
}

/// Removes the C++ ClueHost's shortcuts when they are left over: setup removed that host in this
/// run (`removed_now`), or the program a shortcut opens is gone. Never while the C++ ClueHost is
/// installed, and only a full installation calls it, never one made side by side. Rubylight's
/// own clean-up of an earlier shortcut (`cluelight_identity::LEGACY_START_MENU_LINK`) runs on
/// every install, update and uninstall, so it cannot carry this rule and never names this file.
pub fn remove_stale_shortcut(removed_now: bool) {
    let installed = cpp_installed();
    for link in legacy_shortcuts() {
        if !link.is_file() {
            continue;
        }
        let target = shortcut_target(&link);
        if !shortcut_is_stale(installed, removed_now, target.as_deref().map(Path::exists)) {
            line(format!(
                "the C++ ClueHost's shortcut stays: {}",
                link.display()
            ));
            continue;
        }
        match std::fs::remove_file(&link) {
            Ok(()) => line(format!(
                "removed the C++ ClueHost's shortcut {}",
                link.display()
            )),
            Err(error) => line(format!("could not remove {}: {error}", link.display())),
        }
    }
}

/// Where the C++ ClueHost puts its shortcut.
fn legacy_shortcuts() -> Vec<PathBuf> {
    let mut links = vec![
        system::program_data()
            .join("Microsoft\\Windows\\Start Menu\\Programs")
            .join(LEGACY_SHORTCUT),
    ];
    if let Some(public) = std::env::var_os("PUBLIC") {
        links.push(PathBuf::from(public).join("Desktop").join(LEGACY_SHORTCUT));
    }
    links
}

/// Whether a C++ ClueHost shortcut is left over. Never while that host is installed (its Apps
/// entry or its service exists). Otherwise when setup removed it in this run, or when the
/// program the shortcut opens is gone; a shortcut whose program cannot be read stays.
fn shortcut_is_stale(installed: bool, removed_now: bool, target_exists: Option<bool>) -> bool {
    !installed && (removed_now || target_exists == Some(false))
}

/// The program a shortcut opens, or `None` when it cannot be read.
fn shortcut_target(link: &Path) -> Option<PathBuf> {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize, IPersistFile, STGM_READ,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{HSTRING, Interface};
    // SAFETY: COM is initialised on this thread before the shell link is used and released
    // after it is dropped, as in `system::shortcut`.
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let result = (|| -> windows::core::Result<PathBuf> {
            let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let file: IPersistFile = shell.cast()?;
            file.Load(&HSTRING::from(link.as_os_str()), STGM_READ)?;
            let mut path = vec![0u16; 32768];
            shell.GetPath(&mut path, std::ptr::null_mut(), 0)?;
            let end = path
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(path.len());
            Ok(PathBuf::from(String::from_utf16_lossy(&path[..end])))
        })();
        if initialized {
            CoUninitialize();
        }
        result.ok().filter(|path| !path.as_os_str().is_empty())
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
            key: LEGACY_ENTRY.into(),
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
        // ClueLight's own entry and the C++ host's test installations.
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
        classify_product(&mut found, LEGACY_ENTRY, cpp.clone());
        assert!(found.butterpollo.is_none());
        assert_eq!(found.legacy.len(), 1);
        assert_eq!(found.legacy[0].name, DISPLAY_NAME);
        assert!(is_replaced(&found.legacy[0]));
        assert!(!is_replaced(&cpp));
        // ClueLight's own entry is not a previous host, even with the C++ host's name.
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
        for name in [
            LEGACY_ENTRY,
            LEGACY_SERVICE,
            LEGACY_FIREWALL_RULES[0],
            LEGACY_FIREWALL_RULES[1],
            LEGACY_SHORTCUT,
        ] {
            for ours in [
                ours::PRODUCT,
                ours::SERVICE,
                ours::SIDE_BY_SIDE_SERVICE,
                ours::UNINSTALL_KEY,
                ours::FIREWALL_RULE,
                ours::START_MENU_LINK,
                ours::LEGACY_START_MENU_LINK,
            ] {
                assert!(
                    !name.eq_ignore_ascii_case(ours),
                    "{name} is ClueLight's {ours}"
                );
            }
        }
        assert_eq!(
            crate::install::LEGACY_FIREWALL_RULE,
            LEGACY_FIREWALL_RULES[0]
        );
    }

    #[test]
    fn its_shortcut_goes_only_when_it_is_left_over() {
        // A working C++ ClueHost keeps its shortcut, whatever it points at.
        for removed_now in [false, true] {
            for target in [None, Some(false), Some(true)] {
                assert!(!shortcut_is_stale(true, removed_now, target));
            }
        }
        // Removed in this run.
        assert!(shortcut_is_stale(false, true, Some(true)));
        assert!(shortcut_is_stale(false, true, None));
        // Left by an earlier removal: only once the program it opens is gone.
        assert!(shortcut_is_stale(false, false, Some(false)));
        assert!(!shortcut_is_stale(false, false, Some(true)));
        assert!(!shortcut_is_stale(false, false, None));
    }

    #[test]
    fn a_shortcut_tells_the_program_it_opens() {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("sunshine.exe");
        std::fs::write(&program, b"").unwrap();
        let link = folder.path().join(LEGACY_SHORTCUT);
        system::shortcut(&link, &program, "test").unwrap();
        let target = shortcut_target(&link).unwrap();
        assert!(target.ends_with("sunshine.exe"), "{}", target.display());
        assert!(shortcut_target(&folder.path().join("missing.lnk")).is_none());
    }

    /// The replacing install removes it with this module, and nothing else removes its firewall
    /// rules while it may still be installed.
    #[test]
    fn the_setup_uses_this_module() {
        let detect = include_str!("detect.rs").replace("\r\n", "\n");
        assert!(detect.contains("crate::cluehost_migration::is_cpp_cluehost(key, &product)"));
        assert!(detect.contains("    crate::cluehost_migration::LEGACY_SERVICE,\n"));
        let install = include_str!("install.rs").replace("\r\n", "\n");
        assert!(install.contains("crate::cluehost_migration::is_replaced(legacy)"));
        assert!(install.contains("crate::cluehost_migration::remove(legacy)"));
        let uninstall = include_str!("uninstall.rs").replace("\r\n", "\n");
        for source in [&install, &uninstall] {
            assert!(!source.contains("firewall_remove(LEGACY_FIREWALL_RULE)"));
        }
        assert!(uninstall.contains("crate::cluehost_migration::remove_firewall_rules()"));
        // Its shortcut: after its removal and in a full installation, never in the clean-up
        // every install, update and uninstall runs.
        assert!(
            install.contains(
                "                crate::cluehost_migration::remove_stale_shortcut(true);\n"
            )
        );
        assert!(
            install
                .contains("    if plan.remove_hosts {\n        let _ = std::fs::remove_dir_all(")
        );
        assert!(
            install.contains(
                "        crate::cluehost_migration::remove_stale_shortcut(false);\n    }\n"
            )
        );
        assert_eq!(install.matches("remove_stale_shortcut(").count(), 2);
        assert!(!uninstall.contains("remove_stale_shortcut("));
        assert!(
            !crate::cluelight_identity::LEGACY_START_MENU_LINK
                .eq_ignore_ascii_case(LEGACY_SHORTCUT)
        );
    }
}
