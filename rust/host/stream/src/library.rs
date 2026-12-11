use crate::state::Shared;
use anyhow::{Result, ensure};
use butterpollo_session::{
    library::{self, Selection},
    native::Scan,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

/// How old the cached launcher scan may get before a request starts a new one.
const SCAN_EVERY: Duration = Duration::from_secs(5 * 60);

/// How long a failed scan waits before the next try, instead of a whole
/// `SCAN_EVERY`. The last good result stays in the meantime.
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// The time a scan "ran" such that the next one is due in `RETRY_AFTER`. Unset
/// (due at once) when the clock is too young to go back that far.
fn retry_soon() -> Option<Instant> {
    Instant::now().checked_sub(SCAN_EVERY - RETRY_AFTER)
}

/// One host's cached launcher scan, for the native API's `installed`.
#[derive(Default)]
struct Cache {
    scan: Option<Scan>,
    at: Option<Instant>,
    running: bool,
    /// Something changed (an import): scan again at the next request.
    stale: bool,
}
/// By profile directory, so each host (and each test host) has its own.
static CACHES: LazyLock<Mutex<HashMap<PathBuf, Cache>>> = LazyLock::new(Default::default);
fn lock_caches() -> MutexGuard<'static, HashMap<PathBuf, Cache>> {
    CACHES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Which launchers the scan reads, from the host's settings.
fn settings(h: &Shared) -> library::Settings {
    library::Settings::from_config(&h.config.read().unwrap())
}
#[cfg(not(any(test, feature = "test-support")))]
fn scan_installed(settings: library::Settings) -> Scan {
    // Only the files are read in background mode, which must hold no lock: what the scan keeps and
    // Playnite's catalog are locked after it.
    let (discovery, steam, collections) = butterpollo_win_io::library::in_background(|| {
        let discovery = butterpollo_win_io::library::discover(&settings);
        // The launcher scan leaves Steam's tools out; an app for one is still installed.
        let roots = butterpollo_win_io::steam::roots();
        (
            discovery,
            butterpollo_session::steam::discover_checked_with(&roots, true).games,
            butterpollo_session::steam::collections(&roots),
        )
    });
    let collections = LAST_COLLECTIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .keeping(collections);
    // Keeping the last ones and then dropping them are two things to tell, for one problem.
    let told = collections
        .problem
        .as_ref()
        .map(|problem| format!("{}: {problem}", collections.problem_line()));
    if newly_told(&TOLD_PROBLEM, told.as_deref())
        && let Some(told) = &told
    {
        tracing::warn!("{told}");
    }
    Scan::from_games(&discovery.games)
        .adding(
            steam
                .iter()
                .filter(|game| game.installed)
                .map(|game| format!("steam:{}", game.appid)),
        )
        // A Playnite game of Steam's library takes its Steam id by title (`Scan::playnite_store`).
        .titled(steam.iter().filter(|game| game.installed).map(|game| {
            let game_id = format!("steam:{}", game.appid);
            (library::Source::Steam, game.name.clone(), game_id)
        }))
        // Steam's installs are read above with its library off too, so its apps still say
        // whether their game is installed.
        .skipping(
            discovery
                .skipped()
                .filter(|source| *source != library::Source::Steam),
        )
        // At the sign-in screen the Microsoft Store lists nothing: its games keep the last state.
        .signed_out(discovery.signed_out())
        .reading(settings)
        // `0` is Steam's never played; without a read history the time is unknown.
        .playing(
            steam
                .iter()
                .filter(|game| game.history)
                .map(|game| (format!("steam:{}", game.appid), game.last_played)),
        )
        .playing(crate::playnite::last_played())
        // Steam's minutes count only when its play history was read.
        .played_for(
            steam
                .iter()
                .filter(|game| game.history)
                .map(|game| (format!("steam:{}", game.appid), game.playtime_minutes)),
        )
        .played_for(crate::playnite::playtime())
        .collecting(
            collections
                .apps
                .into_iter()
                .map(|(appid, names)| (format!("steam:{appid}"), names)),
        )
        .collecting(crate::playnite::collections())
}
/// Tells once how many collection names `/library` leaves out or shortens for these apps.
pub fn tell_collections_cut(apps: &[butterpollo_session::state::App], scan: &Scan) {
    let cut = scan.collections_cut(apps);
    if newly_told(&TOLD_CUT, (cut > 0).then(|| cut.to_string()).as_deref()) {
        tracing::warn!(
            names = cut,
            per_game = butterpollo_session::native::MAX_COLLECTIONS_PER_GAME,
            name_bytes = butterpollo_session::native::MAX_COLLECTION_NAME_BYTES,
            json_bytes = butterpollo_session::native::MAX_COLLECTIONS_JSON_BYTES,
            "collection names left out or shortened in the library"
        );
    }
}
/// Tests never read the registry and the launchers' folders.
#[cfg(any(test, feature = "test-support"))]
fn scan_installed(_: library::Settings) -> Scan {
    Scan::default()
}

/// The last collections Steam's file gave, kept through a read that fails.
#[cfg(not(any(test, feature = "test-support")))]
static LAST_COLLECTIONS: LazyLock<Mutex<butterpollo_session::steam::LastCollections>> =
    LazyLock::new(Default::default);
/// The last problem told about Steam's collections: a scan every few minutes says it once.
#[cfg(not(any(test, feature = "test-support")))]
static TOLD_PROBLEM: Mutex<Option<String>> = Mutex::new(None);
/// The same for how many collection names the library cuts.
static TOLD_CUT: Mutex<Option<String>> = Mutex::new(None);
/// Whether there is a problem and it is not the one told last. Notes it, and a scan without one
/// clears it, so a problem that comes back is told again.
fn newly_told(told: &Mutex<Option<String>>, problem: Option<&str>) -> bool {
    let mut told = told.lock().unwrap_or_else(PoisonError::into_inner);
    if told.as_deref() == problem {
        return false;
    }
    *told = problem.map(str::to_owned);
    problem.is_some()
}

/// The games the last launcher scan found installed, `None` before the first
/// one has finished. A scan runs on its own thread, at most every five
/// minutes and after an import, so a request never waits for it.
pub fn installed(h: &Shared) -> Option<Scan> {
    let settings = settings(h);
    refresh(&h.directory, move || scan_installed(settings))
}
/// Tests set what the last scan found.
#[cfg(any(test, feature = "test-support"))]
pub fn seed(h: &Shared, scan: Scan) {
    let mut caches = lock_caches();
    let cache = caches.entry(h.directory.clone()).or_default();
    cache.scan = Some(scan);
    cache.at = Some(Instant::now());
}
/// The apps changed: scan again soon.
pub fn invalidate(h: &Shared) {
    if let Some(cache) = lock_caches().get_mut(&h.directory) {
        cache.stale = true;
    }
    if let Some(cache) = lock_discovery_caches().get_mut(&h.directory) {
        cache.stale = true;
    }
    installed(h);
}

/// One host's cached launcher discovery, for the Add games list: the games and source
/// statuses of the last scan, with the settings it ran under.
#[derive(Default)]
struct DiscoveryCache {
    games: Option<Vec<library::Game>>,
    sources: Option<Value>,
    at: Option<Instant>,
    running: bool,
    /// Something changed (an import) or the settings moved: scan again soon.
    stale: bool,
    settings: String,
}
static DISCOVERY_CACHES: LazyLock<Mutex<HashMap<PathBuf, DiscoveryCache>>> =
    LazyLock::new(Default::default);
fn lock_discovery_caches() -> MutexGuard<'static, HashMap<PathBuf, DiscoveryCache>> {
    DISCOVERY_CACHES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}
/// The launcher discovery, cached like [`installed`]: a fresh scan (at most five
/// minutes old, under the same settings) is reused, a stale one is served while a
/// new scan runs on its own thread, and concurrent first requests share the one
/// scan, which runs in background mode so it never competes with a stream. A scan
/// under other settings is served only while one is still running: otherwise the
/// request scans under the new settings at once, so a launcher just turned off
/// reads `disabled` (and lists no games) instead of its last state.
fn discovery_games(h: &Shared) -> (Vec<library::Game>, Value) {
    let settings = settings(h);
    let key = format!("{settings:?}");
    let mut caches = lock_discovery_caches();
    let cache = caches.entry(h.directory.clone()).or_default();
    let fresh = !cache.stale
        && cache.settings == key
        && cache.games.is_some()
        && cache.at.is_some_and(|at| at.elapsed() < SCAN_EVERY);
    if fresh {
        return (
            cache.games.clone().unwrap_or_default(),
            cache.sources.clone().unwrap_or_else(|| json!([])),
        );
    }
    // Served stale only under the settings it ran with (expiry, or `stale` after an
    // import), or while a scan is already running: its result is dropped if the
    // settings moved on since it started, and the next request rescans. Settings
    // that moved with no scan running fall through to the scan below.
    if cache.games.is_some() && (cache.settings == key || cache.running) {
        if !cache.running {
            cache.running = true;
            cache.stale = false;
            cache.settings = key.clone();
            let directory = h.directory.clone();
            let scanner = settings.clone();
            let scan_key = key.clone();
            let spawned = std::thread::Builder::new()
                .name("library-discovery".into())
                .spawn(move || {
                    let catalog = std::panic::catch_unwind(move || {
                        butterpollo_win_io::library::in_background(|| {
                            butterpollo_win_io::library::discover(&scanner)
                        })
                    });
                    let mut caches = lock_discovery_caches();
                    let cache = caches.entry(directory).or_default();
                    match catalog {
                        Ok(catalog) if cache.settings == scan_key => {
                            cache.sources = serde_json::to_value(&catalog.sources).ok();
                            cache.games = Some(catalog.games);
                            cache.at = Some(Instant::now());
                        }
                        // The settings moved on while this scan ran: keeping its
                        // games under the new settings would serve the old answer
                        // as fresh, so the next request rescans under those.
                        Ok(_) => {}
                        Err(_) => {
                            tracing::error!("the launcher discovery panicked");
                            if cache.settings == scan_key {
                                cache.at = retry_soon();
                            }
                        }
                    }
                    cache.running = false;
                });
            if let Err(error) = spawned {
                tracing::error!(%error, "the launcher discovery could not start");
                cache.running = false;
                cache.at = retry_soon();
            }
        }
        return (
            cache.games.clone().unwrap_or_default(),
            cache.sources.clone().unwrap_or_else(|| json!([])),
        );
    }
    // Nothing cached yet, or the settings moved: scan now, under the lock, so
    // concurrent first requests coalesce onto this one scan instead of each
    // starting their own.
    let catalog = butterpollo_win_io::library::in_background(|| {
        butterpollo_win_io::library::discover(&settings)
    });
    cache.sources = serde_json::to_value(&catalog.sources).ok();
    cache.games = Some(catalog.games.clone());
    cache.at = Some(Instant::now());
    cache.stale = false;
    cache.settings = key;
    (
        catalog.games,
        cache.sources.clone().unwrap_or_else(|| json!([])),
    )
}
fn refresh(
    directory: &Path,
    scanner: impl FnOnce() -> Scan + Send + std::panic::UnwindSafe + 'static,
) -> Option<Scan> {
    let mut caches = lock_caches();
    let cache = caches.entry(directory.to_owned()).or_default();
    let due = cache.stale || cache.at.is_none_or(|at| at.elapsed() >= SCAN_EVERY);
    if due && !cache.running {
        cache.running = true;
        cache.stale = false;
        let directory = directory.to_owned();
        let spawned = std::thread::Builder::new()
            .name("library-scan".into())
            .spawn(move || {
                let scan = std::panic::catch_unwind(scanner);
                let mut caches = lock_caches();
                let cache = caches.entry(directory).or_default();
                match scan {
                    Ok(scan) => {
                        // What a source unread at the sign-in screen had stays.
                        let scan = match &cache.scan {
                            Some(previous) => scan.carrying(previous),
                            None => scan,
                        };
                        cache.scan = Some(scan);
                        cache.at = Some(Instant::now());
                    }
                    Err(_) => {
                        tracing::error!("the launcher scan panicked");
                        cache.at = retry_soon();
                    }
                }
                cache.running = false;
            });
        if let Err(error) = spawned {
            tracing::error!(%error, "the launcher scan could not start");
            cache.running = false;
            cache.at = retry_soon();
        }
    }
    cache.scan.clone()
}

pub fn discovery(h: &Shared) -> Result<Value> {
    let (mut found, sources) = discovery_games(h);
    let apps: Vec<Value> = h
        .apps
        .read()
        .unwrap()
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<_, _>>()?;
    // Each game looks up its few candidate apps in the index ([`library::AppIndex`])
    // instead of trying every app, with its name keys recomputed per comparison.
    let index = library::AppIndex::new(&apps);
    let mut games = vec![];
    for game in &mut found {
        let existing = index.find(&apps, game);
        game.already_added = existing.is_some();
        let mut value = serde_json::to_value(&*game)?;
        value["uuid"] = existing
            .and_then(|app| app.get("uuid"))
            .cloned()
            .unwrap_or_else(|| json!(game.uuid()));
        value["has_cover"] = json!(
            existing.is_some_and(|app| app["image-path"].as_str().is_some_and(|s| !s.is_empty()))
        );
        games.push(value);
    }
    Ok(json!({ "status": true, "sources": sources, "games": games }))
}

/// The games deleted from the library that no sync may bring back.
pub fn dismissed(document: &Value) -> Vec<String> {
    document[library::DISMISSED]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Remembers a deleted app's games so no sync brings them back: its Steam, launcher and
/// Playnite game, whoever added the app. `app` is the deleted app as JSON.
pub fn dismiss(document: &mut Value, app: &Value) {
    let mut list = dismissed(document);
    let before = list.len();
    for key in library::dismissal_keys(app) {
        if !list.contains(&key) {
            list.push(key);
        }
    }
    if list.len() != before {
        document[library::DISMISSED] = json!(list);
    }
}

/// `POST /api/library/restore`: takes deleted games off the list, the ones named by their
/// `launcher-dismissed` key or, for `None`, all of them, so the next sync adds them again.
pub fn restore(h: &Shared, keys: Option<&[String]>) -> Result<Value> {
    if keys.is_some_and(<[String]>::is_empty) {
        anyhow::bail!("Select at least one game.");
    }
    let chosen: Option<HashSet<&str>> = keys.map(|keys| keys.iter().map(String::as_str).collect());
    let mut restored = 0;
    crate::steam::update_library(h, |_, document| {
        let before = dismissed(document);
        let kept: Vec<&String> = before
            .iter()
            .filter(|key| {
                chosen
                    .as_ref()
                    .is_some_and(|chosen| !chosen.contains(key.as_str()))
            })
            .collect();
        restored = before.len() - kept.len();
        if restored > 0 {
            document[library::DISMISSED] = json!(kept);
        }
        restored > 0
    })?;
    Ok(json!({ "status": true, "restored": restored }))
}

/// The one-time ownership stamp at host start, before any sync runs (see
/// `library::stamp_synced`). Steam's apps are the sync's only when `sunshine.conf` itself turns
/// `steam_enabled` on: that user chose the opt-in sync of earlier versions. A library that can't
/// be saved stays unstamped, which leaves every app to the user, and is tried again next start.
pub fn stamp_synced(h: &Shared) -> Result<()> {
    let steam_opted_in = {
        let config = h.config.read().unwrap();
        config.values.contains_key("steam_enabled") && config.boolean("steam_enabled", false)
    };
    let mut stamped = None;
    crate::steam::update_library(h, |apps, document| {
        document["apps"] = Value::Array(std::mem::take(apps));
        stamped = library::stamp_synced(document, steam_opted_in);
        if let Value::Array(list) = document["apps"].take() {
            *apps = list;
        }
        stamped.is_some()
    })?;
    if let Some(stamped) = stamped {
        tracing::info!(
            steam = stamped.steam,
            launcher = stamped.launcher,
            playnite = stamped.playnite,
            steam_opted_in,
            "synced apps stamped with their sync"
        );
    }
    Ok(())
}

/// A launcher's PNG cover in the profile's covers folder, converted once per source
/// version: the launcher's own file (read while impersonating the active session user
/// when running as SYSTEM so SYSTEM never discloses admin/SYSTEM-only files), or the
/// box art on its image server (`cover_url`, Epic's), downloaded once as Steam's store
/// portrait is. The converted file's `.meta` stamp (the source's path, size and time,
/// as Steam's covers keep) says when it was converted: a source file that changed
/// since — a launcher replaced its box art — is converted again instead of the old
/// cover sticking forever, and a downloaded source is deleted once converted.
fn launcher_cover(h: &Shared, game: &mut library::Game, budget: &crate::steam::CoverBudget) {
    let folder = h.directory.join("covers");
    let destination = folder.join(format!("launcher_{}.png", game.uuid()));
    let download = folder.join(format!("launcher_{}.download", game.uuid()));
    let (source, user_sourced) = match game.cover.take() {
        Some(source) => (source, true),
        None => {
            let Some(url) = game.cover_url.as_deref() else {
                return;
            };
            // Already converted and no fresher download waiting to convert.
            if destination.is_file() && !download.is_file() {
                game.cover = Some(destination);
                return;
            }
            match downloaded_cover(&folder, &game.uuid(), url, budget) {
                Some(file) => (file, false),
                None => return,
            }
        }
    };
    let meta = folder.join(format!("launcher_{}.png.meta", game.uuid()));
    let stamp = launcher_source_stamp(&source, user_sourced);
    match (&stamp, destination.is_file()) {
        // Converted from this very source already.
        (Some(stamp), true)
            if std::fs::read_to_string(&meta).is_ok_and(|saved| saved == *stamp) =>
        {
            game.cover = Some(destination);
            return;
        }
        // The source cannot be stamped (a launcher file that is gone): the converted
        // cover, if any, is the best there is, as Steam's covers keep theirs.
        (None, true) => {
            game.cover = Some(destination);
            return;
        }
        _ => {}
    }
    let converted = if user_sourced {
        let Some(bytes) = butterpollo_win_io::steam::read_user_artwork(
            &source,
            butterpollo_win_graphics::image::MAX_SOURCE_BYTES,
        ) else {
            tracing::debug!(source = %source.display(), "Launcher cover unavailable");
            return;
        };
        butterpollo_win_graphics::image::to_png_bytes(&bytes, &destination)
    } else {
        butterpollo_win_graphics::image::to_png(&source, &destination)
    };
    match converted {
        Ok(_) => {
            if let Some(stamp) = &stamp {
                let _ = butterpollo_session::state::atomic_write(&meta, stamp.as_bytes());
            }
            // The downloaded source has done its job; keeping it would only be
            // converted again after every later change of the stamp.
            if !user_sourced {
                let _ = std::fs::remove_file(&source);
            }
            game.cover = Some(destination)
        }
        Err(error) => {
            tracing::debug!(%error, source = %source.display(), "Launcher cover unavailable")
        }
    }
}
/// The stamp a launcher cover was converted from: its source's path, size and time,
/// `None` when the source cannot be stated (a user file read as the signed-in user
/// when the host runs as SYSTEM, as Steam's covers stat theirs).
fn launcher_source_stamp(source: &Path, user_sourced: bool) -> Option<String> {
    let (size, modified) = if user_sourced {
        butterpollo_win_io::steam::stat_user_artwork(
            source,
            butterpollo_win_graphics::image::MAX_SOURCE_BYTES,
        )?
    } else {
        let metadata = std::fs::metadata(source).ok()?;
        let modified = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::SystemTime::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        (metadata.len(), modified)
    };
    Some(format!(
        "version=1\npath={}\nsize={size}\nmtime={modified}\n",
        source.display()
    ))
}

/// The launcher's box art at `url`, downloaded into `folder` for the game `uuid`. A failed
/// download waits as long as a failed Steam store portrait before the next try.
fn downloaded_cover(
    folder: &Path,
    uuid: &str,
    url: &str,
    budget: &crate::steam::CoverBudget,
) -> Option<PathBuf> {
    let file = folder.join(format!("launcher_{uuid}.download"));
    if file.is_file() {
        return Some(file);
    }
    let failed = folder.join(format!("launcher_{uuid}.download.failed"));
    let failures =
        std::fs::read(&failed).map_or(0, |marker| crate::steam::portrait_failures(&marker));
    let waiting = failures > 0
        && std::fs::metadata(&failed)
            .and_then(|marker| marker.modified())
            .is_ok_and(|at| {
                at.elapsed()
                    .is_ok_and(|age| age < crate::steam::portrait_retry_after(failures))
            });
    if waiting {
        return None;
    }
    // This pass's download budget spent: no try and no failure marker; the next
    // pass retries it (see `crate::steam::CoverBudget`).
    if !budget.allow_download() {
        return None;
    }
    let saved = crate::steam::download_artwork(url).and_then(|bytes| {
        std::fs::create_dir_all(folder)?;
        butterpollo_session::state::atomic_write(&file, &bytes)
    });
    match saved {
        Ok(()) => {
            let _ = std::fs::remove_file(&failed);
            Some(file)
        }
        Err(error) => {
            tracing::debug!(error = %format!("{error:#}"), url, "Launcher box art unavailable");
            let _ = std::fs::create_dir_all(folder);
            let _ = std::fs::write(&failed, failures.saturating_add(1).to_string());
            None
        }
    }
}

/// `POST /api/library/sync` (Sync now): every installed game of the launchers that are on joins
/// the library as each launcher's options choose, as Steam's Sync now does whether or not it
/// syncs automatically (see `library::reconcile`). While Playnite syncs the library, it is
/// Playnite's job and nothing changes here.
pub fn sync(h: &Shared) -> Result<Value> {
    sync_with(h, false)
}
/// [`sync`], or with `automatic` the automatic sync, which keeps only the launchers that sync
/// automatically (Library sync › Sync automatically).
fn sync_with(h: &Shared, automatic: bool) -> Result<Value> {
    let mut summary = None;
    let result = sync_discovering(h, automatic, |settings| {
        let discovery = butterpollo_win_io::library::in_background(|| {
            butterpollo_win_io::library::discover(settings)
        });
        if !automatic {
            let mut counts: HashMap<library::Source, usize> = HashMap::new();
            for game in &discovery.games {
                *counts.entry(game.source).or_default() += 1;
            }
            let sources = discovery
                .sources
                .iter()
                .map(|status| {
                    let count = counts.get(&status.source).copied().unwrap_or(0);
                    if status.errors.is_empty() {
                        format!("{}={}({count})", status.source.key(), status.state)
                    } else {
                        format!(
                            "{}={}({count}, errors={})",
                            status.source.key(),
                            status.state,
                            status.errors.len()
                        )
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            summary = Some((discovery.games.len(), sources));
        }
        let read = discovery
            .sources
            .iter()
            .filter(|status| !matches!(status.state, "error" | "disabled") && !status.signed_out)
            .map(|status| status.source)
            .collect();
        (discovery.games, read)
    })?;
    if !automatic && let Some((discovered, sources)) = summary {
        tracing::info!(
            discovered,
            added = result["added"].as_u64().unwrap_or(0),
            removed = result["removed"].as_u64().unwrap_or(0),
            sources = %sources,
            "manual launcher library sync finished"
        );
    }
    Ok(result)
}
/// One sync at a time, Sync now's and the tick's: an older discovery reconciling last would remove
/// an app a newer one just added.
static SYNC: Mutex<()> = Mutex::new(());
fn sync_discovering(
    h: &Shared,
    automatic: bool,
    discover: impl FnOnce(&library::Settings) -> (Vec<library::Game>, Vec<library::Source>),
) -> Result<Value> {
    let _one = SYNC.lock().unwrap_or_else(PoisonError::into_inner);
    let settings = settings(h);
    if crate::playnite::syncs_launchers(h) {
        if !automatic {
            tracing::info!(
                playnite = true,
                "manual launcher library sync skipped because Playnite sync is active"
            );
        }
        return Ok(json!({ "status": true, "added": 0, "removed": 0, "playnite": true }));
    }
    let (games, read) = discover(&settings);
    let keeping = if automatic {
        settings.automatic()
    } else {
        settings
    };
    let change = sync_games(h, &keeping, games, &read)?;
    Ok(
        json!({ "status": true, "added": change.added, "removed": change.removed, "playnite": false }),
    )
}

/// Each game's cover made ready where the sync may use it: for a game no app has yet, and for
/// one whose own app (by `launcher-source` and `launcher-id`) has no cover. Any other game's
/// cover is dropped, so only a converted cover reaches the library.
fn prepare_covers(h: &Shared, games: &mut [library::Game]) -> Result<()> {
    let apps: Vec<Value> = h
        .apps
        .read()
        .unwrap()
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<_, _>>()?;
    let index = library::AppIndex::new(&apps);
    let own: HashMap<(&str, &str), bool> = apps
        .iter()
        .filter_map(|app| {
            let covered = app["image-path"]
                .as_str()
                .is_some_and(|path| !path.is_empty());
            Some((
                (
                    app["launcher-source"].as_str()?,
                    app["launcher-id"].as_str()?,
                ),
                covered,
            ))
        })
        .collect();
    // Downloads and conversions are budgeted per pass (see
    // `crate::steam::CoverBudget`): a cover deferred here is prepared on the next
    // pass, its raw launcher file dropped so only a converted cover reaches the
    // library.
    let budget = crate::steam::CoverBudget::new(
        crate::steam::COVER_DOWNLOADS_PER_PASS,
        crate::steam::COVER_PASS_BUDGET,
    );
    for game in games {
        if budget.expired() {
            game.cover = None;
            continue;
        }
        let wants_cover = match own.get(&(game.source.key(), game.id.as_str())) {
            Some(covered) => !covered,
            None => !index.matches(&apps, game),
        };
        if wants_cover {
            launcher_cover(h, game, &budget);
        } else {
            game.cover = None;
        }
    }
    Ok(())
}

fn sync_games(
    h: &Shared,
    settings: &library::Settings,
    mut games: Vec<library::Game>,
    read: &[library::Source],
) -> Result<library::SyncChange> {
    // Only what the sync keeps needs a cover.
    games.retain(|game| settings.options(game.source).is_some_and(|o| o.enabled));
    prepare_covers(h, &mut games)?;
    let mut change = library::SyncChange::default();
    crate::steam::update_library(h, |apps, document| {
        change = library::reconcile(apps, &games, settings, read, &dismissed(document));
        change.changed()
    })?;
    if change.changed() {
        tracing::info!(
            added = change.added,
            removed = change.removed,
            covered = change.covered,
            "launcher library synced"
        );
        invalidate(h);
        if change.added > 0 {
            crate::steamgriddb::trigger(h);
        }
    }
    Ok(change)
}

/// The last automatic launcher sync by profile directory, with the settings it ran with.
static SYNCED: LazyLock<Mutex<HashMap<PathBuf, (Instant, String)>>> =
    LazyLock::new(Default::default);

/// What Steam's library looked like at the last housekeeping tick, by profile directory.
static STEAM_STAMPS: LazyLock<Mutex<HashMap<PathBuf, u64>>> = LazyLock::new(Default::default);

/// Notes `stamp` and says whether it moved since the last one. The first one has nothing to
/// compare with: the host's first scan and sync read Steam anyway.
fn steam_moved(directory: &Path, stamp: u64) -> bool {
    let mut stamps = STEAM_STAMPS.lock().unwrap_or_else(PoisonError::into_inner);
    stamps
        .insert(directory.to_owned(), stamp)
        .is_some_and(|last| last != stamp)
}
#[cfg(not(any(test, feature = "test-support")))]
fn steam_stamp(roots: &crate::steam::Roots) -> u64 {
    butterpollo_win_io::library::in_background(|| butterpollo_session::steam::library_stamp(roots))
}
/// Tests never read the registry and the launchers' folders.
#[cfg(any(test, feature = "test-support"))]
fn steam_stamp(_: &crate::steam::Roots) -> u64 {
    0
}

/// How often the covers folder is swept for files no live app references.
const COVER_SWEEP_EVERY: Duration = Duration::from_secs(60 * 60);
/// How long a cover file no app references is left alone anyway: a conversion or
/// download in flight, or a cover a sync just made for an app about to be saved,
/// must not be swept from under it.
const COVER_GRACE: Duration = Duration::from_secs(60 * 60);
/// The last cover sweep by profile directory.
static SWEPT: LazyLock<Mutex<HashMap<PathBuf, Instant>>> = LazyLock::new(Default::default);
/// The apps as JSON values, for the cover sweeps.
fn app_values(h: &Shared) -> Vec<Value> {
    h.apps
        .read()
        .unwrap()
        .iter()
        .filter_map(|app| serde_json::to_value(app).ok())
        .collect()
}
/// The hour's cover sweep, from the housekeeping tick ([`watch`]): the profile's
/// covers folder holds a converted cover per game ever synced, and nothing else
/// ever removed one. Only regular files with this host's own cover prefixes are
/// ever considered, and only past [`COVER_GRACE`].
fn sweep_covers(h: &Shared) {
    {
        let mut swept = SWEPT.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if swept
            .get(&h.directory)
            .is_some_and(|at| now.duration_since(*at) < COVER_SWEEP_EVERY)
        {
            return;
        }
        swept.insert(h.directory.clone(), now);
    }
    let referenced = referenced_cover_cores(&app_values(h));
    let removed = sweep_cover_files(&h.directory.join("covers"), &referenced, false, COVER_GRACE);
    if removed > 0 {
        tracing::debug!(removed, "unreferenced covers swept");
    }
}
/// A deleted app's covers, removed at once: the [`sweep_covers`] file rules for the
/// deleted apps' cores, except a core a remaining app still references stays (two
/// apps can share a cover file). Returns how many files went. Called by the console's
/// delete path (`web::apps`) after the library is saved.
pub fn cleanup_deleted_covers(h: &Shared, deleted: &[Value]) -> usize {
    let live = referenced_cover_cores(&app_values(h));
    let gone: HashSet<String> = referenced_cover_cores(deleted)
        .difference(&live)
        .cloned()
        .collect();
    if gone.is_empty() {
        return 0;
    }
    let removed = sweep_cover_files(&h.directory.join("covers"), &gone, true, Duration::ZERO);
    if removed > 0 {
        tracing::debug!(removed, "deleted apps' covers removed");
    }
    removed
}
/// The cover names the profile's own syncs write into the covers folder.
const COVER_PREFIXES: [&str; 4] = ["sgdb_", "launcher_", "steam_", "playnite_"];
/// A cover file's core name: its prefix and key, without the extension or any
/// companion suffix (`.meta`, `.failed`, `.download`, …), lower-cased as the names
/// are looked up.
fn cover_core(name: &str) -> String {
    let mut core = name.to_ascii_lowercase();
    loop {
        let stripped = [
            ".download.failed",
            ".png.meta",
            ".png.src",
            ".download",
            ".failed",
            ".part",
            ".meta",
            ".src",
        ]
        .iter()
        .find_map(|suffix| core.strip_suffix(suffix));
        match stripped {
            Some(stripped) => core = stripped.to_owned(),
            None => break,
        }
    }
    match core.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_owned(),
        _ => core,
    }
}
/// The cores of every cover the apps reference: the cover fields they carry, plus the
/// canonical file names of their uuid, Steam game and Playnite game, whose covers a
/// sync may (re)make whether or not the app names them today.
fn referenced_cover_cores(apps: &[Value]) -> HashSet<String> {
    const COVER_FIELDS: [&str; 8] = [
        "image-path",
        "steam-artwork-client-path",
        "steam-artwork-path",
        "steam-icon-path",
        "steam-hero-path",
        "steam-header-path",
        "steam-boxart-path",
        "playnite-icon-path",
    ];
    let mut cores = HashSet::new();
    for app in apps {
        for field in COVER_FIELDS {
            if let Some(path) = app[field].as_str() {
                let base = path.rsplit(['/', '\\']).next().unwrap_or_default();
                if !base.is_empty() {
                    cores.insert(cover_core(base));
                }
            }
        }
        if let Some(uuid) = app["uuid"].as_str().filter(|uuid| !uuid.trim().is_empty()) {
            cores.insert(format!("sgdb_{uuid}").to_ascii_lowercase());
            cores.insert(format!("launcher_{uuid}").to_ascii_lowercase());
        }
        if let Some(appid) = butterpollo_session::steam::game_of(app) {
            cores.insert(format!("steam_{appid}"));
            cores.insert(format!("steam_{appid}_600x900_2x"));
        }
        if let Some(id) = app["playnite-id"]
            .as_str()
            .filter(|id| !id.trim().is_empty())
        {
            let id = id.to_ascii_lowercase();
            cores.insert(format!("playnite_{id}"));
            cores.insert(format!("playnite_icon_{id}"));
        }
    }
    cores
}
/// Removes the covers folder's own regular files whose core is not in `cores`
/// (`delete` false) or is in it (`delete` true: a deleted app's covers), skipping
/// any younger than `grace`. Returns how many files went.
fn sweep_cover_files(
    folder: &Path,
    cores: &HashSet<String>,
    delete: bool,
    grace: Duration,
) -> usize {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if !COVER_PREFIXES.iter().any(|prefix| name.starts_with(prefix)) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        if cores.contains(&cover_core(&name)) != delete {
            continue;
        }
        let young = metadata
            .modified()
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age < grace);
        if young {
            continue;
        }
        if std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// The automatic launcher sync, from the 30-second housekeeping tick: at once when the launcher
/// settings change or Steam's library does, else every five minutes like the cached scan. A game
/// installed or removed in Steam, or a collection edited, reaches the next library request after
/// one tick, whether or not the sync is on. Deferred while streaming.
pub fn watch(h: &Shared, steam: &crate::steam::Roots) {
    if crate::updater::streaming(h) {
        return;
    }
    sweep_covers(h);
    watch_stamp(h, steam_stamp(steam));
}
fn watch_stamp(h: &Shared, stamp: u64) {
    let moved = steam_moved(&h.directory, stamp);
    if moved {
        invalidate(h);
    }
    let settings = settings(h);
    if !settings.any_automatic() {
        return;
    }
    let key = format!("{settings:?}");
    {
        let mut synced = SYNCED.lock().unwrap_or_else(PoisonError::into_inner);
        let due = moved
            || synced
                .get(&h.directory)
                .is_none_or(|(at, last)| *last != key || at.elapsed() >= SCAN_EVERY);
        if !due {
            return;
        }
        synced.insert(h.directory.clone(), (Instant::now(), key));
    }
    if let Err(error) = sync_with(h, true) {
        tracing::warn!(error = %format!("{error:#}"), "the launcher library sync failed");
    }
}

pub fn import(h: &Shared, selected: &[Selection]) -> Result<Value> {
    ensure!(!selected.is_empty(), "Select at least one installed game.");
    let settings = settings(h);
    let result = import_games(
        h,
        butterpollo_win_io::library::in_background(|| {
            butterpollo_win_io::library::discover(&settings).games
        }),
        selected,
    );
    invalidate(h);
    result
}

pub(crate) fn import_games(
    h: &Shared,
    mut games: Vec<library::Game>,
    selected: &[Selection],
) -> Result<Value> {
    let existing: Vec<Value> = h
        .apps
        .read()
        .unwrap()
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<_, _>>()?;
    // Each game looks up its few candidate apps in the index ([`library::AppIndex`])
    // and the selection once in a set, instead of trying every app per game.
    let index = library::AppIndex::new(&existing);
    let chosen: HashSet<(library::Source, String)> = selected
        .iter()
        .map(|entry| (entry.source, entry.id.clone()))
        .collect();
    let budget = crate::steam::CoverBudget::new(
        crate::steam::COVER_DOWNLOADS_PER_PASS,
        crate::steam::COVER_PASS_BUDGET,
    );
    for game in &mut games {
        if index.matches(&existing, game) {
            continue;
        }
        if !chosen.contains(&(game.source, game.id.clone())) {
            continue;
        }
        launcher_cover(h, game, &budget);
    }
    let mut results = vec![];
    crate::steam::update_library(h, |apps, document| {
        results = library::import(apps, &games, selected);
        // A game imported again was wanted after all: the sync may keep it in step.
        let before = dismissed(document);
        let kept: Vec<&String> = before
            .iter()
            .filter(|key| {
                !results.iter().any(|result| {
                    result.result == "added"
                        && **key == library::dismissed_key(result.source, &result.id)
                })
            })
            .collect();
        let undismissed = kept.len() != before.len();
        if undismissed {
            document[library::DISMISSED] = json!(kept);
        }
        undismissed || results.iter().any(|result| result.result == "added")
    })?;
    if results.iter().any(|result| result.result == "added") {
        crate::steamgriddb::trigger(h);
    }
    Ok(json!({ "status": true, "results": results }))
}

#[cfg(test)]
mod tests;
