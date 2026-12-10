//! Playnite: the plugin's messages and the apps a sync keeps, as in
//! Vibepollo 2.0.
//!
//! The Playnite plugin (`SunshinePlaynite`) serves a named pipe and sends
//! one JSON message per line. A sync matches the library's apps against
//! Playnite's games and adds the recently played, chosen category, chosen
//! plugin or all installed games as apps marked `playnite-managed: "auto"`
//! and stamped `synced-by: playnite`; only those are the sync's to change.
use crate::library;
use butterpollo_config::config::Config;
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant},
};

mod protocol;
pub use protocol::{
    Game, Message, format_time, parse, parse_time, parse_time_with, parse_with, plugin_version,
};

/// The Playnite settings, with Vibepollo's defaults: the sync options are the shared Library
/// sync group, overridden by a `playnite_*` key of earlier releases where Playnite differed.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub enabled: bool,
    pub auto_sync: bool,
    pub sync_all_installed: bool,
    pub recent_games: usize,
    pub recent_max_age_days: i64,
    pub delete_after_days: i64,
    pub remove_uninstalled: bool,
    pub require_replacement: bool,
    /// Category names.
    pub sync_categories: Vec<String>,
    pub exclude_categories: Vec<String>,
    /// Plugin and game ids.
    pub sync_plugins: Vec<String>,
    pub exclude_plugins: Vec<String>,
    pub exclude_games: Vec<String>,
    pub focus_attempts: i64,
    pub focus_timeout_secs: i64,
    pub fullscreen_entry: bool,
    /// How long a game must stay closed before its stream ends
    /// (`playnite_exit_wait_secs`, at most [`EXIT_WAIT_MAX`]).
    pub exit_wait: Duration,
}
/// The default of `playnite_exit_wait_secs`: Playnite reports a game stopped
/// when its launcher hands over to the game, or when the game restarts itself,
/// and the stream has to outlast that.
pub const EXIT_WAIT: Duration = Duration::from_secs(15);
pub const EXIT_WAIT_MAX: Duration = Duration::from_secs(300);
impl Settings {
    pub fn from_config(config: &Config) -> Self {
        let count = |key: &str, default: i64| config.integer(key, default).max(0);
        // Category lists hold names, the others ids; a plain string is
        // whichever the list holds.
        let list = |key: &str, by_name: bool| -> Vec<String> {
            crate::steam::id_names(config.get(key, ""))
                .into_iter()
                .map(|(id, name)| {
                    if by_name && !name.is_empty() {
                        name
                    } else {
                        id
                    }
                })
                .filter(|value| !value.is_empty())
                .collect()
        };
        Self {
            enabled: config.boolean("playnite_enabled", true),
            // The sync options are the shared Library sync group; a
            // `playnite_*` key of earlier releases overrides one Playnite
            // differed at the fold.
            auto_sync: config.boolean(
                "playnite_auto_sync",
                config.boolean("library_auto_sync", true),
            ),
            sync_all_installed: config.boolean(
                "playnite_sync_all_installed",
                config.boolean("library_sync_all_installed", true),
            ),
            recent_games: count(
                "playnite_recent_games",
                config.integer("library_recent_games", 10),
            ) as usize,
            recent_max_age_days: count(
                "playnite_recent_max_age_days",
                config.integer("library_recent_max_age_days", 30),
            ),
            delete_after_days: count("playnite_autosync_delete_after_days", 14),
            remove_uninstalled: config.boolean(
                "playnite_autosync_remove_uninstalled",
                config.boolean("library_autosync_remove_uninstalled", true),
            ),
            require_replacement: config.boolean("playnite_autosync_require_replacement", true),
            sync_categories: list("playnite_sync_categories", true),
            exclude_categories: list("playnite_exclude_categories", true),
            sync_plugins: list("playnite_sync_plugins", false),
            exclude_plugins: list("playnite_exclude_plugins", false),
            exclude_games: list("playnite_exclude_games", false),
            focus_attempts: if crate::background::enabled(config) {
                0
            } else {
                3
            },
            focus_timeout_secs: 15,
            fullscreen_entry: config.boolean("playnite_fullscreen_entry_enabled", false),
            exit_wait: if !config.get("playnite_exit_wait_secs", "").trim().is_empty() {
                Duration::from_secs(
                    (config
                        .integer("playnite_exit_wait_secs", EXIT_WAIT.as_secs() as i64)
                        .max(0) as u64)
                        .min(EXIT_WAIT_MAX.as_secs()),
                )
            } else {
                Duration::from_secs(config.game_exit_grace_secs())
            },
        }
    }
}

/// Bringing a started game, or the fullscreen menu, to the front, as
/// Vibepollo's launcher does with the `playnite_focus_*` settings: once a
/// second for `focus_timeout_secs`, until the window was confirmed in front
/// `focus_attempts` times. Launchers and
/// splash screens take the foreground back while a game starts, so a single
/// success is not always the end of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Focus {
    left: i64,
    deadline: Instant,
    next: Instant,
}
impl Focus {
    pub const INTERVAL: Duration = Duration::from_secs(1);
    /// Start focusing at `now`; None when the settings turn it off.
    pub fn arm(settings: &Settings, now: Instant) -> Option<Self> {
        if settings.focus_attempts <= 0 || settings.focus_timeout_secs <= 0 {
            return None;
        }
        Some(Self {
            left: settings.focus_attempts,
            deadline: now + Duration::from_secs(settings.focus_timeout_secs as u64),
            next: now,
        })
    }
    /// Whether to check the window, and bring it forward, now.
    pub fn due(&self, now: Instant) -> bool {
        now >= self.next && !self.finished(now)
    }
    pub fn finished(&self, now: Instant) -> bool {
        self.left <= 0 || now >= self.deadline
    }
    /// Record a check at `now`; `focused` when the window was in front.
    pub fn checked(&mut self, now: Instant, focused: bool) {
        if focused {
            self.left -= 1;
        }
        self.next = now + Self::INTERVAL;
    }
}

const RECENT: u8 = 1;
const CATEGORY: u8 = 2;
const PLUGIN: u8 = 4;
const INSTALLED: u8 = 8;
fn source_label(flags: u8) -> String {
    let parts: Vec<&str> = [
        (RECENT, "recent"),
        (CATEGORY, "category"),
        (PLUGIN, "plugin"),
        (INSTALLED, "installed"),
    ]
    .iter()
    .filter(|(bit, _)| flags & bit != 0)
    .map(|(_, name)| *name)
    .collect();
    if parts.is_empty() {
        "unknown".into()
    } else {
        parts.join("+")
    }
}
fn key(id: &str) -> String {
    id.to_ascii_lowercase()
}
fn path_key(path: &str) -> String {
    path.replace('"', "").replace('/', "\\").to_lowercase()
}
/// Match a game or emulator after its launcher hands it off. Store clients
/// remaining open do not prove that the game is still running.
pub fn game_process(path: &str, install_dir: &str, exe: &str) -> bool {
    let path = path_key(path);
    let name = path.rsplit('\\').next().unwrap_or("");
    if matches!(
        name,
        "steam.exe"
            | "steamwebhelper.exe"
            | "steamservice.exe"
            | "gameoverlayui.exe"
            | "epicgameslauncher.exe"
            | "eadesktop.exe"
            | "upc.exe"
            | "ubisoftconnect.exe"
            | "battle.net.exe"
            | "galaxyclient.exe"
            | "playnite.desktopapp.exe"
            | "playnite.fullscreenapp.exe"
    ) {
        return false;
    }
    let folder = path_key(install_dir);
    let folder = folder.trim_end_matches('\\');
    (!folder.is_empty()
        && path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('\\')))
        || (!exe.is_empty() && path == path_key(exe))
}
fn name_key(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
fn command_program(command: &str) -> String {
    let command = command.trim_start_matches([' ', '\t']);
    let program = match command.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(rest),
        None => command.split([' ', '\t']).next().unwrap_or(""),
    };
    path_key(program)
}
fn field<'a>(app: &'a Value, name: &str) -> &'a str {
    app.get(name).and_then(Value::as_str).unwrap_or("")
}
/// An app this sync added and still owns.
fn owned(app: &Value) -> bool {
    library::synced_by(app, "playnite")
}
/// Vibepollo's UUID for a Playnite app: the game id in capitals.
pub fn app_uuid(id: &str) -> String {
    id.to_ascii_uppercase()
}
/// Converted cover and icon files for a game, by lower-case id.
pub type Artwork = HashMap<String, (Option<PathBuf>, Option<PathBuf>)>;
/// The app field holding the name the sync gave the game when its app was made: the
/// baseline the sync renames from only while the app still carries it, as the launcher
/// sync's `launcher-name` does. An owned app whose name no longer matches it was edited
/// outside the console and is handed over, never renamed back.
pub const PLAYNITE_NAME: &str = "playnite-name";

fn apply_game(app: &mut Value, game: &Game, artwork: &Artwork) {
    if !app.is_object() {
        *app = json!({});
    }
    let fields = app.as_object_mut().unwrap();
    if !game.name.is_empty() {
        fields.insert("name".into(), json!(game.name));
        fields.insert(PLAYNITE_NAME.into(), json!(game.name));
    }
    fields.insert("playnite-id".into(), json!(game.id));
    // Playnite starts the game; the app has no command of its own.
    fields.remove("cmd");
    fields.remove("working-dir");
    for (name, value) in [
        ("playnite-plugin-id", &game.plugin_id),
        ("playnite-plugin-name", &game.plugin_name),
    ] {
        if value.is_empty() {
            fields.remove(name);
        } else {
            fields.insert(name.into(), json!(value));
        }
    }
    let (cover, icon) = artwork.get(&key(&game.id)).cloned().unwrap_or_default();
    if let Some(cover) = cover {
        fields.insert(
            "image-path".into(),
            json!(cover.to_string_lossy().replace('\\', "/")),
        );
    }
    match icon {
        Some(icon) => {
            fields.insert(
                "playnite-icon-path".into(),
                json!(icon.to_string_lossy().replace('\\', "/")),
            );
        }
        None => {
            fields.remove("playnite-icon-path");
        }
    }
    fields.insert("uuid".into(), json!(app_uuid(&game.id)));
    // Earlier syncs wrote the 10 s exit timeout into every game; without it the game follows
    // the host's `exit_timeout`, 10 s unless changed. An app the user saved is not the sync's.
    drop_written_exit_timeout(fields);
}
/// Remove the `exit-timeout` of 10 that syncs before the host-wide default wrote into the apps
/// they own, so they follow `exit_timeout`. True when one was removed.
fn drop_written_exit_timeout(fields: &mut serde_json::Map<String, Value>) -> bool {
    if fields.get("exit-timeout").and_then(Value::as_u64) == Some(10) {
        fields.remove("exit-timeout");
        return true;
    }
    false
}
fn excluded(
    game: &Game,
    ids: &HashSet<String>,
    categories: &HashSet<String>,
    plugins: &HashSet<String>,
) -> bool {
    ids.contains(&key(&game.id))
        || game
            .categories
            .iter()
            .any(|c| categories.contains(&c.to_lowercase()))
        || (!game.plugin_id.is_empty() && plugins.contains(&key(&game.plugin_id)))
}
/// Bring the library in line with Playnite's games. With `manage` (auto
/// sync) the selection adds and removes the apps this sync owns; without it
/// only the owned apps get their game's current name and artwork. An app the
/// user made or edited only keeps its game from being added twice, and gets a
/// cover when it has none. Games in `dismissed` (`playnite:<id>`, deleted
/// from the library) are not added. Returns whether anything changed.
pub fn reconcile(
    apps: &mut Vec<Value>,
    games: &[Game],
    settings: &Settings,
    now: i64,
    artwork: &Artwork,
    manage: bool,
    dismissed: &[String],
) -> bool {
    let before = apps.clone();
    if manage {
        let mut seen = HashSet::new();
        apps.retain(|app| {
            let id = field(app, "playnite-id");
            !owned(app) || id.is_empty() || seen.insert(key(id))
        });
    }
    let installed: Vec<&Game> = games.iter().filter(|g| g.installed).collect();
    let uninstalled: HashSet<String> = games
        .iter()
        .filter(|g| !g.installed)
        .map(|g| key(&g.id))
        .collect();
    let lower = |values: &[String]| {
        values
            .iter()
            .map(|v| v.to_lowercase())
            .collect::<HashSet<_>>()
    };
    let (mut ids, categories, plugins) = (
        lower(&settings.exclude_games),
        lower(&settings.exclude_categories),
        lower(&settings.exclude_plugins),
    );
    ids.extend(
        games
            .iter()
            .filter(|game| dismissed.contains(&library::playnite_dismissed_key(&game.id)))
            .map(|game| key(&game.id)),
    );
    let mut flags: HashMap<String, u8> = HashMap::new();
    let mut selected: Vec<&Game> = vec![];
    fn pick<'a>(
        game: &'a Game,
        source: u8,
        flags: &mut HashMap<String, u8>,
        selected: &mut Vec<&'a Game>,
    ) {
        let entry = flags.entry(key(&game.id)).or_insert(0);
        if *entry == 0 {
            selected.push(game);
        }
        *entry |= source;
    }
    if manage {
        if settings.recent_games > 0 {
            let mut ordered = installed.clone();
            ordered.sort_by_key(|game| std::cmp::Reverse(game.last_played));
            let cutoff = now.saturating_sub(settings.recent_max_age_days.saturating_mul(86400));
            let mut taken = 0;
            for game in ordered {
                if taken >= settings.recent_games {
                    break;
                }
                if excluded(game, &ids, &categories, &plugins)
                    || (settings.recent_max_age_days > 0
                        && game.last_played.is_none_or(|at| at < cutoff))
                {
                    continue;
                }
                taken += 1;
                pick(game, RECENT, &mut flags, &mut selected);
            }
        }
        let wanted = lower(&settings.sync_categories);
        let wanted_plugins = lower(&settings.sync_plugins);
        for game in installed.iter().copied() {
            if excluded(game, &ids, &categories, &plugins) {
                continue;
            }
            if game
                .categories
                .iter()
                .any(|c| wanted.contains(&c.to_lowercase()))
            {
                pick(game, CATEGORY, &mut flags, &mut selected);
            }
            if !game.plugin_id.is_empty() && wanted_plugins.contains(&key(&game.plugin_id)) {
                pick(game, PLUGIN, &mut flags, &mut selected);
            }
            if settings.sync_all_installed {
                pick(game, INSTALLED, &mut flags, &mut selected);
            }
        }
    }
    // Match existing apps: by id against every game, then by program,
    // working folder or a name only one selected game has.
    let by_id: HashMap<String, &Game> = games.iter().map(|g| (key(&g.id), g)).collect();
    let mut by_exe = HashMap::new();
    let mut by_dir = HashMap::new();
    let mut by_name: HashMap<String, Option<&Game>> = HashMap::new();
    for game in &selected {
        if !game.exe.is_empty() {
            by_exe.insert(path_key(&game.exe), *game);
        }
        if !game.working_dir.is_empty() {
            by_dir.insert(path_key(&game.working_dir), *game);
        }
        let name = name_key(&game.name);
        if !name.is_empty() {
            by_name
                .entry(name)
                .and_modify(|found| *found = None)
                .or_insert(Some(*game));
        }
    }
    let mut matched = HashSet::new();
    for app in apps.iter_mut() {
        let id = field(app, "playnite-id").to_owned();
        if owned(app) && !id.is_empty() && uninstalled.contains(&key(&id)) {
            continue;
        }
        let game = Some(id.as_str())
            .filter(|id| !id.is_empty())
            .and_then(|id| by_id.get(&key(id)).copied())
            .or_else(|| {
                Some(field(app, "cmd"))
                    .filter(|c| !c.is_empty())
                    .and_then(|c| by_exe.get(&command_program(c)).copied())
            })
            .or_else(|| {
                Some(field(app, "working-dir"))
                    .filter(|d| !d.is_empty())
                    .and_then(|d| by_dir.get(&path_key(d)).copied())
            })
            .or_else(|| {
                by_name
                    .get(&name_key(field(app, "name")))
                    .copied()
                    .flatten()
            });
        let Some(game) = game else {
            continue;
        };
        matched.insert(key(&game.id));
        // Hand over an owned app edited outside the console (its name no longer the
        // baseline the sync gave it), as the launcher sync does: from here it is the
        // user's, so the cover-only treatment below is all it gets.
        let name_baseline = field(app, PLAYNITE_NAME).to_owned();
        if owned(app) && !name_baseline.is_empty() && field(app, "name") != name_baseline {
            library::hand_over(app, "playnite");
        }
        if !owned(app) {
            // A cover from SteamGridDB stands in only until Playnite has one.
            if (field(app, "image-path").is_empty() || crate::steamgriddb::fetched_cover(app))
                && let Some((Some(cover), _)) = artwork.get(&key(&game.id))
            {
                app["image-path"] = json!(cover.to_string_lossy().replace('\\', "/"));
                if let Some(fields) = app.as_object_mut() {
                    fields.remove(crate::steamgriddb::COVER_FIELD);
                }
            }
            continue;
        }
        // An app from before the name baseline existed keeps its name: nobody can tell
        // a rename from the launcher from one the user made, so the baseline this
        // refresh would write goes again.
        let prior_name = name_baseline
            .is_empty()
            .then(|| field(app, "name").to_owned());
        apply_game(app, game, artwork);
        if let Some(prior) = prior_name {
            if !prior.is_empty() {
                app["name"] = json!(prior);
            }
            if let Some(fields) = app.as_object_mut() {
                fields.remove(PLAYNITE_NAME);
            }
        }
        if let Some(source) = flags.get(&key(&game.id)) {
            app["playnite-source"] = json!(source_label(*source));
            app["playnite-managed"] = json!("auto");
        }
    }
    if manage {
        let selected_ids: HashSet<String> = selected.iter().map(|g| key(&g.id)).collect();
        let current: HashSet<String> = apps
            .iter()
            .filter(|app| owned(app))
            .map(|app| key(field(app, "playnite-id")))
            .filter(|id| !id.is_empty())
            .chain(matched.iter().cloned())
            .collect();
        let mut replacements = selected_ids.difference(&current).count();
        let last_played: HashMap<String, i64> = installed
            .iter()
            .filter_map(|g| g.last_played.map(|at| (key(&g.id), at)))
            .collect();
        apps.retain(|app| {
            let id = key(field(app, "playnite-id"));
            if !owned(app) || id.is_empty() {
                return true;
            }
            let added = parse_time(field(app, "playnite-added-at")).unwrap_or(now);
            let expired = settings.delete_after_days > 0
                && !selected_ids.contains(&id)
                && now >= added.saturating_add(settings.delete_after_days.saturating_mul(86400))
                && last_played.get(&id).is_none_or(|played| *played < added);
            let mut remove = (settings.remove_uninstalled && uninstalled.contains(&id)) || expired;
            if !remove && !selected_ids.contains(&id) {
                if !settings.sync_all_installed && field(app, "playnite-source") == "installed" {
                    remove = true;
                } else if settings.recent_games > 0
                    && settings.require_replacement
                    && replacements > 0
                {
                    replacements -= 1;
                    remove = true;
                }
            }
            !remove
        });
        for game in &selected {
            if matched.contains(&key(&game.id)) {
                continue;
            }
            let mut app = json!({});
            apply_game(&mut app, game, artwork);
            app["playnite-source"] = json!(source_label(flags[&key(&game.id)]));
            app["playnite-managed"] = json!("auto");
            app[library::SYNCED_BY] = json!("playnite");
            app["playnite-added-at"] = json!(format_time(now));
            apps.push(app);
        }
    }
    *apps != before
}
/// Whether [`fullscreen_entry`] would change anything, answered without building the JSON
/// document it works on: the housekeeping tick asks every 30 seconds, and only a `true` is
/// worth taking the app library's write lock and serializing it. Reads the same fields, from
/// the same apps: `playnite-fullscreen`, `cmd`, `name` and the written `exit-timeout`.
pub fn fullscreen_entry_due(apps: &[crate::state::App], wanted: bool) -> bool {
    let made_here = |app: &crate::state::App| match app.extra.get("playnite-fullscreen") {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64() == Some(1),
        Some(Value::String(s)) => matches!(s.to_ascii_lowercase().as_str(), "true" | "1" | "yes"),
        _ => false,
    };
    let is_entry = |app: &crate::state::App| {
        let cmd = app.cmd.to_ascii_lowercase();
        made_here(app)
            || (cmd.contains("playnite-launcher") && cmd.contains("--fullscreen"))
            || app.name == "Playnite (Fullscreen)"
    };
    if wanted {
        if !apps.iter().any(is_entry) {
            return true;
        }
        // The 10 earlier syncs wrote goes, so the entry follows the host's exit timeout. A 10
        // set by hand on this entry cannot be told apart from it and goes too; any other value
        // stays.
        apps.iter()
            .filter(|app| made_here(app))
            .any(|app| app.extra.get("exit-timeout").and_then(Value::as_u64) == Some(10))
    } else {
        apps.iter().any(made_here)
    }
}
/// The "Playnite (Fullscreen)" app: present while `wanted`, removed
/// otherwise. An app the user made with that name or Playnite's fullscreen
/// command counts as present but is never removed: only the one marked
/// `playnite-fullscreen` is. Returns whether anything changed.
pub fn fullscreen_entry(apps: &mut Vec<Value>, wanted: bool) -> bool {
    let made_here = |app: &Value| match app.get("playnite-fullscreen") {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64() == Some(1),
        Some(Value::String(s)) => matches!(s.to_ascii_lowercase().as_str(), "true" | "1" | "yes"),
        _ => false,
    };
    let is_entry = |app: &Value| {
        let cmd = field(app, "cmd").to_ascii_lowercase();
        made_here(app)
            || (cmd.contains("playnite-launcher") && cmd.contains("--fullscreen"))
            || field(app, "name") == "Playnite (Fullscreen)"
    };
    let present = apps.iter().any(is_entry);
    if wanted && !present {
        apps.push(json!({
            "name": "Playnite (Fullscreen)",
            "image-path": "playnite_boxart.png",
            "playnite-fullscreen": true,
            "auto-detach": true,
            "wait-all": true,
        }));
        return true;
    }
    if wanted {
        // The 10 earlier syncs wrote goes, so the entry follows the host's exit timeout. A 10
        // set by hand on this entry cannot be told apart from it and goes too; any other value
        // stays.
        let mut changed = false;
        for app in apps.iter_mut().filter(|app| made_here(app)) {
            if let Some(fields) = app.as_object_mut() {
                changed |= drop_written_exit_timeout(fields);
            }
        }
        return changed;
    }
    if !wanted && apps.iter().any(made_here) {
        apps.retain(|app| !made_here(app));
        return true;
    }
    false
}
/// Remove every app the sync added and still owns.
pub fn purge(apps: &mut Vec<Value>) -> usize {
    let before = apps.len();
    apps.retain(|app| !owned(app));
    before - apps.len()
}
/// Category names and plugins seen in a game list, for the console.
pub fn names(games: &[Game]) -> (BTreeSet<String>, BTreeSet<(String, String)>) {
    let categories = games
        .iter()
        .flat_map(|g| g.categories.iter().cloned())
        .collect();
    let plugins = games
        .iter()
        .filter(|g| !g.plugin_id.is_empty())
        .map(|g| (g.plugin_id.clone(), g.plugin_name.clone()))
        .collect();
    (categories, plugins)
}

#[cfg(test)]
mod tests;
