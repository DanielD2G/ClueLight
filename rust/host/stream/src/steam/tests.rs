//! Unit tests for host Steam library sync and cover caching.

use super::*;
use crate::state::test_support::Fixture;
use butterpollo_config::config::Config;

/// A 600x900 portrait in the profile, so a sync needs no store download.
fn portrait(f: &Fixture) -> PathBuf {
    let cover = f.host.directory.join("portrait.bmp");
    // An uncompressed 600x900 BGR bitmap avoids both codec/GPU dependencies and store downloads.
    let mut bmp = vec![0u8; 54 + 600 * 900 * 3];
    let size = bmp.len() as u32;
    bmp[..2].copy_from_slice(b"BM");
    bmp[2..6].copy_from_slice(&size.to_le_bytes());
    bmp[10..14].copy_from_slice(&54u32.to_le_bytes());
    bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
    bmp[18..22].copy_from_slice(&600u32.to_le_bytes());
    bmp[22..26].copy_from_slice(&900u32.to_le_bytes());
    bmp[26..28].copy_from_slice(&1u16.to_le_bytes());
    bmp[28..30].copy_from_slice(&24u16.to_le_bytes());
    std::fs::write(&cover, bmp).unwrap();
    cover
}

#[test]
fn a_portrait_steam_does_not_have_is_asked_for_less_often() {
    // A marker from before the count was kept, or one that is not a number, is one failure.
    assert_eq!(portrait_failures(b""), 1);
    assert_eq!(portrait_failures(b"soon"), 1);
    assert_eq!(portrait_failures(b"3"), 3);
    assert_eq!(portrait_failures(b"2\r\n"), 2);
    assert_eq!(portrait_retry_after(1), Duration::from_secs(600));
    assert_eq!(portrait_retry_after(2), Duration::from_secs(3600));
    assert_eq!(portrait_retry_after(3), Duration::from_secs(86_400));
    assert_eq!(portrait_retry_after(u32::MAX), Duration::from_secs(86_400));
}

fn sync_games(host: &Shared, settings: &Settings, games: &[Game]) -> Result<Outcome> {
    let discovery = steam::Discovery {
        games: games.to_vec(),
        ..Default::default()
    };
    sync_catalog(host, settings, &discovery)
}

#[test]
fn steam_sync_stands_aside_while_playnite_syncs_the_library() {
    let f = Fixture::new();
    let games = [Game {
        appid: 570,
        name: "Dota 2".into(),
        app_type: "Game".into(),
        installed: true,
        portrait_path: Some(portrait(&f)),
        ..Default::default()
    }];
    let settings = Settings::from_config(&Config::parse("steam_enabled=true").unwrap());
    let before = f.host.apps.read().unwrap().len();
    let discovery = steam::Discovery {
        games: games.to_vec(),
        ..Default::default()
    };
    let aside = sync_beside(&f.host, &settings, &discovery, true).unwrap();
    assert!(!aside.changed);
    assert_eq!((aside.games, aside.importable), (1, 1));
    assert_eq!(f.host.apps.read().unwrap().len(), before);
    assert!(
        sync_beside(&f.host, &settings, &discovery, false)
            .unwrap()
            .changed
    );
    assert_eq!(f.host.apps.read().unwrap().len(), before + 1);
}
#[test]
fn steam_sync_converts_local_covers_persists_apps_and_is_idempotent() {
    let f = Fixture::new();
    let cover = portrait(&f);
    let games = [Game {
        appid: 570,
        name: "Fixture game".into(),
        app_type: "Game".into(),
        installed: true,
        portrait_path: Some(cover),
        ..Default::default()
    }];
    let mut settings = Settings::from_config(
        &Config::parse("steam_enabled=true\nsteam_sync_all_installed=true").unwrap(),
    );
    let original = f.host.apps.read().unwrap().len();
    let first = sync_games(&f.host, &settings, &games).unwrap();
    assert!(first.changed);
    assert_eq!((first.games, first.importable), (1, 1));
    let saved = butterpollo_session::state::load_json(&f.host.apps_path, json!({})).unwrap();
    assert_eq!(saved["apps"].as_array().unwrap().len(), original + 1);
    let app = saved["apps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|app| app["steam-id"] == "570")
        .unwrap();
    let png = Path::new(app["image-path"].as_str().unwrap());
    assert_eq!(&std::fs::read(png).unwrap()[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(
        butterpollo_win_graphics::image::dimensions(png).unwrap(),
        (600, 900)
    );
    assert!(!sync_games(&f.host, &settings, &games).unwrap().changed);
    assert_eq!(
        butterpollo_session::state::load_json(&f.host.apps_path, json!({})).unwrap(),
        saved
    );
    settings.exclusions.push(("570".into(), String::new()));
    assert!(sync_games(&f.host, &settings, &games).unwrap().changed);
    assert_eq!(f.host.apps.read().unwrap().len(), original);
}

#[test]
fn a_deleted_steam_game_stays_out_of_the_sync_until_add_games_brings_it_back() {
    use butterpollo_session::library::{self, Launch, Selection, Source};
    let f = Fixture::new();
    let games = [Game {
        appid: 570,
        name: "Dota 2".into(),
        app_type: "Game".into(),
        installed: true,
        portrait_path: Some(portrait(&f)),
        ..Default::default()
    }];
    let settings = Settings::from_config(&Config::parse("steam_sync_all_installed=true").unwrap());
    assert!(sync_games(&f.host, &settings, &games).unwrap().changed);
    let dota = |h: &Shared| {
        h.apps
            .read()
            .unwrap()
            .iter()
            .map(|app| serde_json::to_value(app).unwrap())
            .find(|app| steam::game_of(app) == Some(570))
    };
    let app = dota(&f.host).unwrap();
    assert_eq!(app["synced-by"], "steam");
    // Deleted from the library, as the console's delete does.
    update_library(&f.host, |apps, document| {
        apps.retain(|app| steam::game_of(app) != Some(570));
        crate::library::dismiss(document, &app);
        true
    })
    .unwrap();
    assert_eq!(
        f.host.app_document.read().unwrap()["launcher-dismissed"],
        json!(["steam:570"])
    );
    assert!(!sync_games(&f.host, &settings, &games).unwrap().changed);
    assert!(dota(&f.host).is_none());
    // "Add games" brings it back as the user's app and lifts the deletion.
    let game = library::Game::new(
        Source::Steam,
        "570".into(),
        "Dota 2".into(),
        Path::new("C:/Steam/steamapps/common/dota 2 beta"),
        Some(Launch::Uri {
            uri: "steam://rungameid/570".into(),
        }),
    );
    let selection = Selection {
        source: Source::Steam,
        id: "570".into(),
    };
    crate::library::import_games(&f.host, vec![game], &[selection]).unwrap();
    let app = dota(&f.host).unwrap();
    assert_eq!(app["steam-managed"], "manual");
    assert_eq!(app.get("synced-by"), None);
    assert_eq!(
        f.host.app_document.read().unwrap()["launcher-dismissed"],
        json!([])
    );
    // The sync keeps the game once, as the user's: it only fills in the missing cover.
    assert!(sync_games(&f.host, &settings, &games).unwrap().changed);
    let app = dota(&f.host).unwrap();
    assert!(
        app["image-path"]
            .as_str()
            .unwrap()
            .ends_with("steam_570.png")
    );
    assert_eq!(app.get("synced-by"), None);
    let copies = f
        .host
        .apps
        .read()
        .unwrap()
        .iter()
        .filter(|app| steam::game_of(&serde_json::to_value(app).unwrap()) == Some(570))
        .count();
    assert_eq!(copies, 1);
    assert!(!sync_games(&f.host, &settings, &games).unwrap().changed);
}

#[test]
fn unreadable_steam_library_preserves_previously_synced_apps() {
    let f = Fixture::new();
    let missing_library = f.host.directory.join("MissingDrive");
    let present_library = f.host.directory.join("PresentDrive");
    let cover = portrait(&f);
    let games = [
        Game {
            appid: 570,
            name: "Dota 2".into(),
            app_type: "Game".into(),
            installed: true,
            install_dir: missing_library.join("steamapps/common/Dota 2"),
            library_path: missing_library.clone(),
            portrait_path: Some(cover.clone()),
            ..Default::default()
        },
        Game {
            appid: 730,
            name: "CS2".into(),
            app_type: "Game".into(),
            installed: true,
            install_dir: present_library.join("steamapps/common/CS2"),
            library_path: present_library.clone(),
            portrait_path: Some(cover),
            ..Default::default()
        },
    ];
    let settings = Settings::from_config(
        &Config::parse(
            "steam_enabled=true\nsteam_sync_all_installed=true\nsteam_remove_uninstalled=true",
        )
        .unwrap(),
    );
    assert!(sync_games(&f.host, &settings, &games).unwrap().changed);
    assert_eq!(
        f.host
            .apps
            .read()
            .unwrap()
            .iter()
            .filter(|a| steam::game_of(&serde_json::to_value(a).unwrap()).is_some())
            .count(),
        2
    );

    // MissingDrive is unreadable while PresentDrive is empty (CS2 uninstalled).
    let partial = steam::Discovery {
        games: Vec::new(),
        readable_libraries: vec![present_library.join("steamapps")],
        unreadable_libraries: vec![missing_library.join("steamapps")],
        incomplete: true,
        ..Default::default()
    };
    assert!(sync_catalog(&f.host, &settings, &partial).unwrap().changed);
    let synced: Vec<u32> = f
        .host
        .apps
        .read()
        .unwrap()
        .iter()
        .filter_map(|a| steam::game_of(&serde_json::to_value(a).unwrap()))
        .collect();
    assert_eq!(synced, vec![570]);
}

#[test]
fn steam_watch_fingerprint_detects_manifest_and_settings_changes_without_waiting() {
    let f = Fixture::new();
    let library = f.host.directory.join("steamapps");
    std::fs::create_dir(&library).unwrap();
    let manifest = library.join("appmanifest_570.acf");
    std::fs::write(&manifest, "first").unwrap();
    let roots = [f.host.directory.clone()];
    let mut settings = Settings::from_config(&Config::default());
    let first = fingerprint(&settings, &roots);
    assert_eq!(fingerprint(&settings, &roots), first);
    // A download rewriting the manifest's content is not a library change.
    std::fs::write(&manifest, "changed size").unwrap();
    assert_eq!(fingerprint(&settings, &roots), first);
    // A manifest appearing (an install) is.
    std::fs::write(library.join("appmanifest_730.acf"), "new game").unwrap();
    let changed = fingerprint(&settings, &roots);
    assert_ne!(changed, first);
    settings.sync_all_installed = !settings.sync_all_installed;
    assert_ne!(fingerprint(&settings, &roots), changed);
}

#[test]
fn a_cover_budget_spends_its_downloads_and_stops_at_its_deadline() {
    let budget = CoverBudget::new(1, Duration::from_secs(60));
    assert!(!budget.expired());
    assert!(budget.allow_download(), "the one download goes ahead");
    assert!(!budget.allow_download(), "the pass's cap is spent");
    let lapsed = CoverBudget::new(8, Duration::ZERO);
    assert!(lapsed.expired());
    assert!(!lapsed.allow_download(), "nothing starts past the deadline");
}

#[test]
fn a_library_folder_that_appears_later_moves_the_fingerprint_with_the_vdf_unchanged() {
    let f = Fixture::new();
    let apps = f.host.directory.join("steamapps");
    std::fs::create_dir(&apps).unwrap();
    let missing = f.host.directory.join("Games");
    std::fs::write(
        apps.join("libraryfolders.vdf"),
        format!(
            "\"libraryfolders\" {{\n\"0\" {{ \"path\" \"{}\" }}\n}}",
            missing.display().to_string().replace('\\', "\\\\")
        ),
    )
    .unwrap();
    let roots = [f.host.directory.clone()];
    let settings = Settings::from_config(&Config::default());
    let before = fingerprint(&settings, &roots);
    // The drive appears, with a game in it; the file is not rewritten.
    std::fs::create_dir_all(missing.join("steamapps")).unwrap();
    std::fs::write(
        missing.join("steamapps").join("appmanifest_570.acf"),
        "game",
    )
    .unwrap();
    assert_ne!(fingerprint(&settings, &roots), before);
}

#[test]
fn incomplete_steam_warning_logs_on_change_and_not_every_five_minutes() {
    let mut state = IncompleteWarnState::default();
    let t0 = Instant::now();
    let lib_a = PathBuf::from(r"D:\SteamLibrary\steamapps");
    let lib_b = PathBuf::from(r"E:\SteamLibrary\steamapps");
    let empty_apps = BTreeSet::new();

    // First incomplete scan warns immediately.
    assert!(state.should_warn(t0, true, std::slice::from_ref(&lib_a), &empty_apps, false));
    // Repeated 5-minute syncs with the same unreadable library stay quiet.
    assert!(!state.should_warn(
        t0 + Duration::from_secs(300),
        true,
        std::slice::from_ref(&lib_a),
        &empty_apps,
        false
    ));
    assert!(!state.should_warn(
        t0 + Duration::from_secs(3600),
        true,
        std::slice::from_ref(&lib_a),
        &empty_apps,
        false
    ));
    // A newly unreadable shortcuts.vdf warns immediately even if libs/apps did not change.
    assert!(state.should_warn(
        t0 + Duration::from_secs(3700),
        true,
        std::slice::from_ref(&lib_a),
        &empty_apps,
        true
    ));
    // A changed unreadable set warns immediately regardless of path ordering.
    assert!(state.should_warn(
        t0 + Duration::from_secs(3900),
        true,
        &[lib_b.clone(), lib_a.clone()],
        &empty_apps,
        false
    ));
    assert!(!state.should_warn(
        t0 + Duration::from_secs(4200),
        true,
        &[lib_a.clone(), lib_b.clone()],
        &empty_apps,
        false
    ));
    // After the reminder interval, the same unreadable set warns again.
    assert!(state.should_warn(
        t0 + Duration::from_secs(3900) + INCOMPLETE_WARN_INTERVAL,
        true,
        &[lib_a.clone(), lib_b.clone()],
        &empty_apps,
        false
    ));
    // Once readable again, a later failure warns immediately.
    assert!(!state.should_warn(
        t0 + Duration::from_secs(3900) + INCOMPLETE_WARN_INTERVAL + Duration::from_secs(300),
        false,
        &[],
        &empty_apps,
        false
    ));
    assert!(state.should_warn(
        t0 + Duration::from_secs(3900) + INCOMPLETE_WARN_INTERVAL + Duration::from_secs(600),
        true,
        &[lib_a],
        &empty_apps,
        false
    ));
}

#[test]
fn update_library_keeps_apps_and_document_unchanged_on_save_error() {
    let f = Fixture::new();
    let apps_before = serde_json::to_value(&*f.host.apps.read().unwrap()).unwrap();
    let doc_before = f.host.app_document.read().unwrap().clone();
    let version_before = f
        .host
        .config_version
        .load(std::sync::atomic::Ordering::Acquire);

    // Replace `apps_path` with a directory so `Host::save_apps` fails cleanly.
    let _ = std::fs::remove_file(&f.host.apps_path);
    std::fs::create_dir(&f.host.apps_path).unwrap();

    let result = update_library(&f.host, |apps, document| {
        apps.push(json!({"name": "Should Not Persist"}));
        document["custom-marker"] = json!("should-not-persist");
        true
    });
    assert!(result.is_err());
    assert_eq!(
        serde_json::to_value(&*f.host.apps.read().unwrap()).unwrap(),
        apps_before
    );
    assert_eq!(*f.host.app_document.read().unwrap(), doc_before);
    assert_eq!(
        f.host
            .config_version
            .load(std::sync::atomic::Ordering::Acquire),
        version_before
    );
}

#[test]
fn update_library_serializes_with_concurrent_apps_writers() {
    let f = Fixture::new();
    let host_sync = f.host.clone();
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (started_tx, started_rx) = std::sync::mpsc::channel();

    // Thread 1 mimics `web/apps.rs`: holds `h.apps.write()` across `save_apps` and memory swap.
    let writer = std::thread::spawn({
        let h = f.host.clone();
        move || {
            let mut apps = h.apps.write().unwrap();
            locked_tx.send(()).unwrap();
            started_rx.recv().unwrap();
            std::thread::sleep(Duration::from_millis(25));
            let mut next = apps.clone();
            let custom: App =
                serde_json::from_value(json!({"name": "Custom App", "uuid": "custom-1"})).unwrap();
            next.push(custom);
            h.assign_apps(&mut next).unwrap();
            let mut doc = h.app_document.read().unwrap().clone();
            doc["apps"] = serde_json::to_value(&next).unwrap();
            h.save_apps(&doc).unwrap();
            *apps = next;
            *h.app_document.write().unwrap() = doc;
        }
    });

    locked_rx.recv().unwrap();
    let syncer = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        update_library(&host_sync, |apps, _| {
            apps.push(json!({"name": "Synced App", "uuid": "synced-1"}));
            true
        })
        .unwrap()
    });

    writer.join().unwrap();
    assert!(syncer.join().unwrap());

    let in_memory: Vec<String> = f
        .host
        .apps
        .read()
        .unwrap()
        .iter()
        .map(|a| a.name.clone())
        .collect();
    assert!(in_memory.contains(&"Custom App".to_owned()));
    assert!(in_memory.contains(&"Synced App".to_owned()));

    let on_disk = butterpollo_session::state::load_json(&f.host.apps_path, json!({})).unwrap();
    let disk_names: Vec<&str> = on_disk["apps"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a["name"].as_str())
        .collect();
    assert!(
        disk_names.contains(&"Custom App"),
        "concurrent writer's app was clobbered on disk: {disk_names:?}"
    );
    assert!(
        disk_names.contains(&"Synced App"),
        "synced app missing on disk: {disk_names:?}"
    );
}

#[test]
fn running_guard_releases_flag_even_after_panic() {
    static TEST_FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let outcome = std::panic::catch_unwind(|| {
        let _guard = RunningGuard::acquire(&TEST_FLAG).expect("initial acquire succeeds");
        assert!(
            RunningGuard::acquire(&TEST_FLAG).is_none(),
            "second acquire while held must be rejected"
        );
        panic!("simulated steam sync panic");
    });
    assert!(outcome.is_err());
    assert!(
        !TEST_FLAG.load(std::sync::atomic::Ordering::Acquire),
        "RAII guard must clear RUNNING flag on unwind"
    );
    assert!(RunningGuard::acquire(&TEST_FLAG).is_some());
}

#[test]
fn steam_watch_fingerprint_detects_shortcuts_and_grid_changes() {
    let f = Fixture::new();
    let library = f.host.directory.join("steamapps");
    std::fs::create_dir(&library).unwrap();
    let config_dir = f.host.directory.join("userdata/1001/config");
    let grid_dir = config_dir.join("grid");
    std::fs::create_dir_all(&grid_dir).unwrap();
    let shortcuts = config_dir.join("shortcuts.vdf");
    std::fs::write(&shortcuts, b"\x00shortcuts\x00\x08\x08").unwrap();
    let roots = [f.host.directory.clone()];
    let mut settings = Settings::from_config(&Config::default());
    let first = fingerprint(&settings, &roots);
    assert_eq!(fingerprint(&settings, &roots), first);

    let updated = b"\x00shortcuts\x00\x000\x00\x08\x08\x08";
    std::fs::write(&shortcuts, updated).unwrap();
    let after_shortcut = fingerprint(&settings, &roots);
    assert_ne!(after_shortcut, first);

    settings.include_shortcuts = true;
    assert_ne!(fingerprint(&settings, &roots), after_shortcut);
}

#[test]
fn syncing_non_steam_shortcut_skips_store_portrait_and_writes_64bit_command() {
    let f = Fixture::new();
    let appid = 0x8000_0099u32;
    let games = [Game {
        appid,
        name: "Local Emulator".into(),
        app_type: "shortcut".into(),
        install_dir: f.host.directory.clone(),
        installed: true,
        shortcut: true,
        ..Default::default()
    }];
    let settings = Settings::from_config(
        &Config::parse("steam_enabled=true\nsteam_include_shortcuts=true").unwrap(),
    );
    let outcome = sync_games(&f.host, &settings, &games).unwrap();
    assert!(outcome.changed);
    assert_eq!((outcome.games, outcome.importable), (1, 1));

    // No Steam CDN store download was attempted for the synthetic shortcut ID.
    let failed_marker = f
        .host
        .directory
        .join("covers")
        .join(format!("steam_{appid}_600x900_2x.jpg.failed"));
    assert!(!failed_marker.exists());

    let appid_str = appid.to_string();
    let saved = butterpollo_session::state::load_json(&f.host.apps_path, json!({})).unwrap();
    let app = saved["apps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|app| app["steam-id"] == appid_str.as_str())
        .unwrap();
    assert_eq!(app["steam-app-type"], "shortcut");
    assert_eq!(app["cmd"], steam::launch_command_for(&games[0]));
    assert_eq!(app["image-path"], steam::FALLBACK_IMAGE);
}
