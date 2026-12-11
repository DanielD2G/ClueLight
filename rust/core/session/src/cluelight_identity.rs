//! ClueHost's product identity: the names, folders and keys an installed ClueHost owns.
//!
//! ClueHost addition to Rubylight (2026-12-11); see `docs/rubylight-base.md` in the ClueHost
//! repository. A build of this tree is ClueHost: it replaces an installed C++ ClueHost and must
//! never take, change or remove anything of an installed stock Rubylight. So every name that
//! decides what is "ours" comes from here instead of Rubylight's own values:
//!
//! | What | ClueHost | Stock Rubylight | C++ ClueHost |
//! |---|---|---|---|
//! | Service | `ClueHost` (`ClueHostBeside` side by side) | `ApolloService` (`RubylightService` side by side) | `ClueHostService` |
//! | Service record | `HKLM\SOFTWARE\Clue\ClueHost` | `HKLM\SOFTWARE\Rubylight` | `HKLM\SOFTWARE\ClueHost` |
//! | Apps & features | `Uninstall\ClueHost2` (shown as "ClueHost") | `Uninstall\Butterpollo` | `Uninstall\ClueHost` |
//! | Profile | `%ProgramData%\ClueHost` | `%ProgramData%\Butterpollo` | `C:\ClueHost\config` |
//! | Install folder | `Program Files\ClueHost` | `Program Files\Rubylight` | `C:\ClueHost` |
//! | Firewall rule | `ClueHost Streaming` | `Rubylight` | `ClueHost`, `ClueHost WGC helper` |
//! | Console certificate | `ClueHost local console` | `Rubylight local console` | — |
//!
//! None of ClueHost's names is one the C++ ClueHost's uninstaller deletes (it removes
//! `SOFTWARE\ClueHost` whole). The setup compiles this file in with `#[path]`, as it does
//! `host_service.rs`; the service, which compiles nothing from here, repeats the profile folder,
//! and a test below keeps the copies equal. Executable names change in their own step.

/// The product's name, as people see it: Apps & features, Services, the Start menu.
pub const PRODUCT: &str = "ClueHost";
/// The Windows service of an installed ClueHost.
pub const SERVICE: &str = "ClueHost";
/// The service of an installation made beside another host. Rubylight's setup can install
/// itself beside another host under a second name; ClueHost's second name must not be stock
/// Rubylight's `RubylightService` either.
pub const SIDE_BY_SIDE_SERVICE: &str = "ClueHostBeside";
/// The service's description in Windows Services.
pub const SERVICE_DESCRIPTION: &str =
    "Streams games and the desktop to Clue and other Moonlight clients.";
/// The key under HKLM that records the installation's service.
pub const REGISTRY_KEY: &str = "SOFTWARE\\Clue\\ClueHost";
/// The installation's key under `SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall`.
pub const UNINSTALL_KEY: &str = "ClueHost2";
/// The machine-wide folder under `%ProgramData%`: the installed service's profile.
pub const DATA_FOLDER: &str = "ClueHost";
/// A portable host's profile folder under `%LocalAppData%`, when none sits beside it.
pub const PORTABLE_FOLDER: &str = "ClueHostPortable";
/// A new installation's folder under Program Files.
pub const INSTALL_FOLDER: &str = "ClueHost";
/// The launcher in the install folder, which the Start menu shortcut opens. The host and the
/// service keep Rubylight's file names (`butterpollo.exe`, `butterpollo-service.exe`): what is
/// ClueHost's is decided by service name and folder (setup/src/cluelight_owner.rs).
pub const START_EXE: &str = "Start ClueHost.exe";
/// The Windows Firewall rule that lets the host's program in.
pub const FIREWALL_RULE: &str = "ClueHost Streaming";
/// The C++ ClueHost's rule, replaced by [`FIREWALL_RULE`].
pub const LEGACY_FIREWALL_RULE: &str = "ClueHost";
/// The Start menu shortcut, in the shortcuts for every user. The C++ ClueHost's has the same
/// name and is replaced in place.
pub const START_MENU_LINK: &str = "ClueHost.lnk";
/// What Rubylight's clean-up of an earlier shortcut removes. No earlier ClueHost used another
/// name, so it names a file nothing creates: the clean-up then removes nothing, and never stock
/// Rubylight's shortcut.
pub const LEGACY_START_MENU_LINK: &str = "ClueHost console.lnk";
/// The publisher in Apps & features.
pub const PUBLISHER: &str = "ClueHost";
/// The page Apps & features links to.
pub const ABOUT_URL: &str = "https://github.com/DanielD2G/ClueHost";

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything stock Rubylight or the C++ ClueHost calls its own.
    const NOT_OURS: &[&str] = &[
        "ApolloService",
        "RubylightService",
        "ClueHostService",
        "SOFTWARE\\Rubylight",
        "SOFTWARE\\ClueHost",
        "Butterpollo",
        "Rubylight",
        "ButterpolloRust",
        "Rubylight local console",
    ];

    #[test]
    fn no_name_is_one_another_product_owns() {
        for ours in [
            SERVICE,
            SIDE_BY_SIDE_SERVICE,
            REGISTRY_KEY,
            UNINSTALL_KEY,
            DATA_FOLDER,
            PORTABLE_FOLDER,
            INSTALL_FOLDER,
            FIREWALL_RULE,
            butterpollo_crypto::crypto::CONSOLE_ROOT_NAME,
        ] {
            assert!(
                !NOT_OURS
                    .iter()
                    .any(|theirs| theirs.eq_ignore_ascii_case(ours)),
                "{ours} belongs to another product"
            );
        }
        assert_ne!(START_MENU_LINK, LEGACY_START_MENU_LINK);
        assert_ne!(FIREWALL_RULE, LEGACY_FIREWALL_RULE);
    }

    #[test]
    fn the_copies_outside_this_crate_say_the_same() {
        // The console certificate's name, which uninstall removes the trusted root by.
        assert_eq!(
            butterpollo_crypto::crypto::CONSOLE_ROOT_NAME,
            "ClueHost local console"
        );
        // The service's own copy of the profile folder.
        let service = include_str!("../../../service/src/main.rs");
        assert!(
            service.contains(&format!(".join(\"{DATA_FOLDER}\")")),
            "rust/service/src/main.rs names another profile folder"
        );
        assert!(!service.contains(".join(\"Butterpollo\")"));
        // The setup's copy of the console certificate's name.
        let setup_profile = include_str!("../../../setup/src/install/profile.rs");
        assert!(setup_profile.contains("CONSOLE_ROOT_NAME: &str = \"ClueHost local console\""));
    }
}
