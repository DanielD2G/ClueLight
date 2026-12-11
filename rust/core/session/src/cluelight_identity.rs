//! ClueLight's product identity: the names, folders and keys an installed ClueLight owns.
//!
//! ClueLight addition to Rubylight (2026-12-11); see `cluelight/docs/README.md`, section 6.3. A
//! build of this tree is ClueLight, the successor of ClueHost: it replaces an installed C++
//! ClueHost and must never take, change or remove anything of an installed stock Rubylight. So
//! every name that decides what is "ours" comes from here instead of Rubylight's own values:
//!
//! | What | ClueLight | Stock Rubylight | C++ ClueHost |
//! |---|---|---|---|
//! | Service | `ClueLight` (`ClueLightBeside` side by side) | `ApolloService` (`RubylightService` side by side) | `ClueHostService` |
//! | Service record | `HKLM\SOFTWARE\Clue\ClueLight` | `HKLM\SOFTWARE\Rubylight` | `HKLM\SOFTWARE\ClueHost` |
//! | Apps & features | `Uninstall\ClueLight` | `Uninstall\Butterpollo` | `Uninstall\ClueHost` |
//! | Profile | `%ProgramData%\ClueLight` | `%ProgramData%\Butterpollo` | `C:\ClueHost\config` |
//! | Install folder | `Program Files\ClueLight` | `Program Files\Rubylight` | `C:\ClueHost` |
//! | Firewall rule | `ClueLight` | `Rubylight` | `ClueHost`, `ClueHost WGC helper` |
//! | Start menu | `ClueLight.lnk` | `Rubylight.lnk` | `ClueHost.lnk` |
//! | Console certificate | `ClueLight local console` | `Rubylight local console` | — |
//!
//! None of ClueLight's names is one the C++ ClueHost's uninstaller deletes (it removes
//! `SOFTWARE\ClueHost` whole). The C++ ClueHost's names live in `setup/src/cluehost_migration.rs`,
//! which replaces it. Before its rename ClueLight was called ClueHost (`ClueHost`,
//! `ClueHostBeside`, `SOFTWARE\Clue\ClueHost`, `Uninstall\ClueHost2`); no installation ever used
//! those names, so nothing migrates from them. The setup compiles this file in with `#[path]`, as
//! it does `host_service.rs`; the service, which compiles nothing from here, repeats the profile
//! folder and its name, and a test below keeps the copies equal.

/// The product's name, as people see it: Apps & features, Services, the Start menu.
pub const PRODUCT: &str = "ClueLight";
/// The Windows service of an installed ClueLight.
pub const SERVICE: &str = "ClueLight";
/// The service of an installation made beside another host. Rubylight's setup can install
/// itself beside another host under a second name; ClueLight's second name must not be stock
/// Rubylight's `RubylightService` either.
pub const SIDE_BY_SIDE_SERVICE: &str = "ClueLightBeside";
/// The service's description in Windows Services.
pub const SERVICE_DESCRIPTION: &str =
    "Streams games and the desktop to Clue and other Moonlight clients.";
/// The key under HKLM that records the installation's service.
pub const REGISTRY_KEY: &str = "SOFTWARE\\Clue\\ClueLight";
/// The installation's key under `SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall`. The C++
/// ClueHost's is `ClueHost`, a different key.
pub const UNINSTALL_KEY: &str = "ClueLight";
/// The machine-wide folder under `%ProgramData%`: the installed service's profile.
pub const DATA_FOLDER: &str = "ClueLight";
/// A portable host's profile folder under `%LocalAppData%`, when none sits beside it.
pub const PORTABLE_FOLDER: &str = "ClueLightPortable";
/// A new installation's folder under Program Files.
pub const INSTALL_FOLDER: &str = "ClueLight";
/// The launcher in the install folder, which the Start menu shortcut opens. The host and the
/// service keep Rubylight's file names (`butterpollo.exe`, `butterpollo-service.exe`): what is
/// ClueLight's is decided by service name and folder (setup/src/cluelight_owner.rs).
pub const START_EXE: &str = "Start ClueLight.exe";
/// The Windows Firewall rule that lets the host's program in.
pub const FIREWALL_RULE: &str = "ClueLight";
/// The Start menu shortcut, in the shortcuts for every user.
pub const START_MENU_LINK: &str = "ClueLight.lnk";
/// What Rubylight's clean-up of an earlier shortcut removes, on every install, update and
/// uninstall. It names a file nothing creates, so that clean-up removes nothing, never stock
/// Rubylight's shortcut and never the C++ ClueHost's `ClueHost.lnk`, which
/// `cluehost_migration::remove_stale_shortcut` removes under its own rule.
pub const LEGACY_START_MENU_LINK: &str = "ClueLight console.lnk";
/// The publisher in Apps & features.
pub const PUBLISHER: &str = "ClueLight";
/// The page Apps & features links to.
pub const ABOUT_URL: &str = "https://github.com/DanielD2G/ClueLight";

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything stock Rubylight or the C++ ClueHost calls its own, and the names ClueLight had
    /// before its rename.
    const NOT_OURS: &[&str] = &[
        "ApolloService",
        "RubylightService",
        "ClueHostService",
        "SOFTWARE\\Rubylight",
        "SOFTWARE\\ClueHost",
        "SOFTWARE\\Clue\\ClueHost",
        "Butterpollo",
        "Rubylight",
        "ButterpolloRust",
        "Rubylight local console",
        "ClueHost",
        "ClueHostBeside",
        "ClueHost2",
        "ClueHost Streaming",
        "ClueHost WGC helper",
        "ClueHost.lnk",
        "Rubylight.lnk",
        "ClueHost local console",
    ];

    #[test]
    fn no_name_is_one_another_product_owns() {
        for ours in [
            PRODUCT,
            SERVICE,
            SIDE_BY_SIDE_SERVICE,
            REGISTRY_KEY,
            UNINSTALL_KEY,
            DATA_FOLDER,
            PORTABLE_FOLDER,
            INSTALL_FOLDER,
            FIREWALL_RULE,
            START_MENU_LINK,
            LEGACY_START_MENU_LINK,
            PUBLISHER,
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
    }

    #[test]
    fn the_copies_outside_this_crate_say_the_same() {
        // The console certificate's name, which uninstall removes the trusted root by.
        assert_eq!(
            butterpollo_crypto::crypto::CONSOLE_ROOT_NAME,
            "ClueLight local console"
        );
        // The service's own copies of the profile folder and of its name.
        let service = include_str!("../../../service/src/main.rs");
        assert!(
            service.contains(&format!(".join(\"{DATA_FOLDER}\")")),
            "rust/service/src/main.rs names another profile folder"
        );
        assert!(!service.contains(".join(\"Butterpollo\")"));
        let supervisor = include_str!("../../../service/src/supervisor.rs");
        assert!(
            supervisor.contains(&format!("pub const NAME: &str = \"{SERVICE}\";")),
            "rust/service/src/supervisor.rs names another service"
        );
        // The setup's copy of the console certificate's name.
        let setup_profile = include_str!("../../../setup/src/install/profile.rs");
        assert!(setup_profile.contains("CONSOLE_ROOT_NAME: &str = \"ClueLight local console\""));
    }
}
