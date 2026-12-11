//! ClueLight's launch modes: Desktop, Second screen, Mirror and Xbox mode, built into the app
//! library so that Clue shows them above the apps without an `apps.json` entry.
//!
//! ClueLight addition to Rubylight (2026-12-11); see `cluelight/docs/README.md`. Clue recognises a mode by its fixed app ID or by its reserved UUID (the ID in hex,
//! then a fixed tail), so both are published:
//!
//! | Mode | ID | UUID | The PC's displays (`hostDisplay`) |
//! |---|---|---|---|
//! | Desktop | 2147483620 | `7fffffe4-0000-4000-8000-00000000c1e0` | one virtual screen replaces the monitor (`exclusive`) |
//! | Second screen | 2147483621 | `7fffffe5-…` | a virtual screen beside the monitor, which stays on (`extended`) |
//! | Mirror | 2147483622 | `7fffffe6-…` | the monitor as it is, no virtual screen (`physical`) |
//! | Xbox mode | 2147483623 | `7fffffe7-…` | Desktop's screen, with Windows in its Xbox mode (`exclusive`) |
//!
//! The mode decides the PC's displays: a launch of a mode carries the mode's `hostDisplay`,
//! whatever the client, the device or the host's settings say (see [`apply_launch_options`]).
//!
//! Xbox mode runs ClueLight's `cluelight-xbox-mode.exe` (installed next to the host) as the
//! signed-in user: `enter` as the last preparation of the session, `exit` when it ends. It is
//! published only when the helper is installed and Windows does not say it lacks its Xbox mode
//! (the "full screen experience"). At start the host runs the helper's `recover`
//! ([`recover_xbox_mode`]), which undoes an Xbox mode session that never ended because the host
//! died; it never touches an Xbox mode the user turned on.
//!
//! The modes live only in memory: [`withdraw`] takes them (and any hand-added entry with a
//! reserved UUID) out of a library before Rubylight assigns its IDs, [`publish`] adds them back
//! afterwards, and [`without_modes`] keeps them out of every save of `apps.json`.

use butterpollo_session::state::{App, PrepCommand};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// The Xbox mode helper's file name, looked up next to the host's executable.
pub const XBOX_HELPER: &str = "cluelight-xbox-mode.exe";
/// The helper gives Windows up to 20 s to leave the mode, then waits for the desktop.
const RECOVER_TIMEOUT: Duration = Duration::from_secs(35);
/// `status` only reads Windows' state.
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
/// The tail every reserved UUID shares; the head is the mode's ID in hex.
const UUID_TAIL: &str = "-0000-4000-8000-00000000c1e0";

/// One of ClueLight's launch modes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Desktop,
    SecondScreen,
    Mirror,
    Xbox,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Desktop, Mode::SecondScreen, Mode::Mirror, Mode::Xbox];

    /// The fixed app ID Clue matches (`LaunchModes.java` in Clue, `src/launch_modes.h` on
    /// the C++ ClueHost's `master` in DanielD2G/ClueHost).
    pub const fn id(self) -> u32 {
        match self {
            Mode::Desktop => 2_147_483_620,
            Mode::SecondScreen => 2_147_483_621,
            Mode::Mirror => 2_147_483_622,
            Mode::Xbox => 2_147_483_623,
        }
    }

    /// The reserved UUID Clue matches on hosts that derive app IDs themselves.
    pub fn uuid(self) -> String {
        format!("{:08x}{UUID_TAIL}", self.id())
    }

    pub const fn name(self) -> &'static str {
        match self {
            Mode::Desktop => "Desktop",
            Mode::SecondScreen => "Second screen",
            Mode::Mirror => "Mirror",
            Mode::Xbox => "Xbox mode",
        }
    }

    /// The mode's cover, a file of the package's `assets` folder (`rust/assets/package`):
    /// Rubylight's own for Desktop, ClueLight's in the same style for the others. With a cover
    /// set, nothing looks one up for it (`steamgriddb.rs` also skips the modes outright).
    pub const fn cover(self) -> &'static str {
        match self {
            Mode::Desktop => "desktop.png",
            Mode::SecondScreen => "cluehost-second-screen.png",
            Mode::Mirror => "cluehost-mirror.png",
            Mode::Xbox => "cluehost-xbox-mode.png",
        }
    }

    /// What the mode does to the PC's displays, as a `hostDisplay` launch value.
    pub const fn host_display(self) -> &'static str {
        match self {
            Mode::Desktop | Mode::Xbox => "exclusive",
            Mode::SecondScreen => "extended",
            Mode::Mirror => "physical",
        }
    }

    pub fn from_id(id: u32) -> Option<Mode> {
        Mode::ALL.into_iter().find(|mode| mode.id() == id)
    }

    pub fn from_uuid(uuid: &str) -> Option<Mode> {
        Mode::ALL
            .into_iter()
            .find(|mode| mode.uuid().eq_ignore_ascii_case(uuid.trim()))
    }

    /// The mode as an app of the library. `helper` is the Xbox mode helper, for Xbox mode.
    fn app(self, helper: Option<&Path>) -> App {
        let mut extra = BTreeMap::new();
        extra.insert("uuid".into(), json!(self.uuid()));
        extra.insert("allow-client-commands".into(), json!(false));
        // The same display fields the modes had as hand-added apps, so that what reads the
        // app's own settings agrees with the `hostDisplay` the launch carries.
        match self {
            Mode::Desktop | Mode::Xbox => {
                extra.insert("virtual-display-layout".into(), json!("exclusive"));
            }
            Mode::SecondScreen => {
                extra.insert("virtual-display-layout".into(), json!("extended"));
            }
            Mode::Mirror => {
                extra.insert("virtual-display-mode".into(), json!("disabled"));
            }
        }
        extra.insert("image-path".into(), json!(self.cover()));
        let prep = match (self, helper) {
            (Mode::Xbox, Some(helper)) => {
                let helper = helper.display();
                vec![PrepCommand {
                    r#do: format!("\"{helper}\" enter"),
                    undo: format!("\"{helper}\" exit"),
                    elevated: false,
                    extra: BTreeMap::new(),
                }]
            }
            _ => vec![],
        };
        App {
            name: self.name().into(),
            cmd: String::new(),
            working_dir: String::new(),
            prep,
            computed_id: Some(self.id()),
            aliases: vec![],
            extra,
        }
    }
}

/// Refuses a change the console asks for to a built-in launch mode, named by its uuid or ID:
/// a mode is not part of `apps.json`, so an edit or a delete would only last until the next
/// reload put the mode back as it was.
pub fn refuse_change(key: &str) -> anyhow::Result<()> {
    let key = key.trim();
    let mode = Mode::from_uuid(key).or_else(|| key.parse().ok().and_then(Mode::from_id));
    match mode {
        Some(mode) => anyhow::bail!(
            "{} is one of ClueLight's built-in launch modes and cannot be changed or deleted.",
            mode.name()
        ),
        None => Ok(()),
    }
}

/// The four modes as apps, Xbox mode included, for other modules' tests.
#[cfg(test)]
pub(crate) fn every_mode_app() -> Vec<App> {
    Mode::ALL
        .into_iter()
        .map(|mode| mode.app(Some(Path::new(XBOX_HELPER))))
        .collect()
}

/// The mode an app of the library is, by its reserved UUID.
pub fn of(app: &App) -> Option<Mode> {
    app.extra
        .get("uuid")
        .and_then(Value::as_str)
        .and_then(Mode::from_uuid)
}

/// Take the launch modes out of a library before its IDs are assigned: the built-in ones from
/// an earlier [`publish`], and any entry of `apps.json` that uses a reserved UUID (the modes
/// used to be hand-added that way), which the built-in mode replaces.
pub fn withdraw(apps: &mut Vec<App>) {
    apps.retain(|app| of(app).is_none());
}

/// Add the launch modes this PC can offer, once Rubylight has given the other apps their IDs.
pub fn publish(apps: &mut Vec<App>) {
    let helper = xbox_helper();
    for mode in Mode::ALL {
        if mode == Mode::Xbox && helper.is_none() {
            continue;
        }
        // Rubylight's IDs are CRC-32 values below 2^31, so another app can take a mode's ID,
        // with a chance of one in hundreds of millions. That app keeps it.
        if let Some(app) = apps
            .iter()
            .find(|app| app.id() == mode.id() || app.aliases.contains(&mode.id()))
        {
            tracing::warn!(mode = mode.name(), app = %app.name, "the launch mode is not offered: an app has its ID");
            continue;
        }
        apps.push(mode.app(helper.as_deref()));
    }
}

/// The library document without the launch modes, for saving it to `apps.json`.
pub fn without_modes(document: &Value) -> Cow<'_, Value> {
    let has_modes = document
        .get("apps")
        .and_then(Value::as_array)
        .is_some_and(|apps| apps.iter().any(is_mode_entry));
    if !has_modes {
        return Cow::Borrowed(document);
    }
    let mut document = document.clone();
    if let Some(apps) = document.get_mut("apps").and_then(Value::as_array_mut) {
        apps.retain(|app| !is_mode_entry(app));
    }
    Cow::Owned(document)
}

fn is_mode_entry(app: &Value) -> bool {
    app.get("uuid")
        .and_then(Value::as_str)
        .is_some_and(|uuid| Mode::from_uuid(uuid).is_some())
}

/// The library a new install starts with: Rubylight's default without its stock "Desktop" app,
/// which the Desktop mode replaces (two "Desktop" tiles otherwise). A library that exists is
/// left as it is, its own "Desktop" app included.
///
/// Rubylight's own tests keep the stock library: they launch its first app, the plain Desktop,
/// as the app with nothing to start. [`without_stock_desktop`] is tested on its own.
pub fn new_library(stock: Value) -> Value {
    if cfg!(any(test, feature = "test-support")) {
        return stock;
    }
    without_stock_desktop(stock)
}

/// `library` without the stock "Desktop" app: named Desktop, with no command and no UUID.
fn without_stock_desktop(mut library: Value) -> Value {
    if let Some(apps) = library.get_mut("apps").and_then(Value::as_array_mut) {
        apps.retain(|app| {
            !(app["name"] == "Desktop" && app.get("cmd").is_none() && app.get("uuid").is_none())
        });
    }
    library
}

/// Xbox mode ends with its session. Rubylight keeps an app running after End session or after
/// the disconnect grace period runs out, so that the game can be resumed; Xbox mode has nothing
/// to resume, and Windows would stay in its Xbox mode. So when a session of `owners` ends while
/// Xbox mode runs for one of them, the app is closed too, and its preparation's `exit` runs.
/// The stop is logged as Rubylight's "paused" stop (every stream gone), its nearest reason.
pub fn end_with_session(h: &crate::state::Host, owners: &[String]) {
    let running_xbox = h
        .current_app
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .is_some_and(|app| ends_with_session(app.id, &app.owner, owners));
    if running_xbox {
        tracing::info!("the Xbox mode session ended; closing it so that Windows leaves Xbox mode");
        h.stop_app(crate::state::AppStop::Paused);
    }
}

/// Whether the running app `app_id` of `owner` ends with a session of `owners`.
fn ends_with_session(app_id: u32, owner: &str, owners: &[String]) -> bool {
    Mode::from_id(app_id) == Some(Mode::Xbox) && owners.iter().any(|ended| ended == owner)
}

/// Make a launch of a mode carry the mode's `hostDisplay`, so the mode decides the PC's displays
/// whatever the client asked and whatever the device's or the host's display settings say.
pub fn apply_launch_options(app_id: u32, options: &mut BTreeMap<String, String>) {
    if let Some(mode) = Mode::from_id(app_id) {
        options.insert(
            butterpollo_media_policy::display_policy::HostDisplay::PARAMETER.into(),
            mode.host_display().into(),
        );
    }
}

/// The Xbox mode helper, when it is installed next to the host and Windows does not say it lacks
/// its Xbox mode.
fn xbox_helper() -> Option<PathBuf> {
    let helper = std::env::current_exe().ok()?.parent()?.join(XBOX_HELPER);
    if !helper.is_file() {
        return None;
    }
    match xbox_mode_supported(&helper) {
        Some(false) => None,
        // Known, or not known yet because nobody is signed in: then the helper's `enter`
        // reports it, and the launch fails visibly.
        Some(true) | None => Some(helper),
    }
}

/// Whether Windows supports its Xbox mode on this PC, as the helper's `status` tells it when it
/// runs as the signed-in user (Windows answers for the user who would enter the mode); `None`
/// while nobody is signed in or the helper gives no answer. The answer is kept once known.
fn xbox_mode_supported(helper: &Path) -> Option<bool> {
    static KNOWN: Mutex<Option<bool>> = Mutex::new(None);
    let mut known = KNOWN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if known.is_none() {
        *known = match helper_status(helper) {
            Ok(status) => supported_in_status(&status),
            Err(error) => {
                tracing::debug!(error = %format!("{error:#}"), "Xbox mode support not known yet");
                None
            }
        };
    }
    *known
}

/// The helper's `status` line, run as the signed-in user.
fn helper_status(helper: &Path) -> anyhow::Result<String> {
    use std::io::Read;
    let mut child = butterpollo_win_io::process::Process::spawn_piped(
        helper,
        &["status".into()],
        butterpollo_win_io::process::Target::User { elevated: false },
    )?;
    drop(child.stdin.take());
    let mut status = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        stdout.read_to_string(&mut status)?;
    }
    child.process.wait(STATUS_TIMEOUT)?;
    Ok(status)
}

/// `supported` from the helper's `status` JSON (`{"available":…,"supported":…,…}`).
fn supported_in_status(status: &str) -> Option<bool> {
    serde_json::from_str::<Value>(status.trim())
        .ok()?
        .get("supported")?
        .as_bool()
}

/// Undo an Xbox mode session that never ended because the host died while it ran: run the
/// helper's `recover` as the signed-in user and wait for it, so no session starts in between.
/// The helper leaves the mode and puts the windows back only when Windows is still in the mode
/// that session entered. Does nothing when the helper is not installed or nobody is signed in.
pub fn recover_xbox_mode() {
    let Some(helper) = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join(XBOX_HELPER)))
        .filter(|helper| helper.is_file())
    else {
        return;
    };
    let environment = butterpollo_win_io::process::user_environment().unwrap_or_default();
    let process = match butterpollo_win_io::process::Process::spawn(
        &helper,
        &["recover".into()],
        helper.parent(),
        butterpollo_win_io::process::Target::User { elevated: false },
        &environment,
        true,
    ) {
        Ok(process) => process,
        Err(error) => {
            // Nobody is signed in yet: the host started at boot, when Windows is not in Xbox mode.
            tracing::debug!(error = %format!("{error:#}"), "Xbox mode recovery skipped");
            return;
        }
    };
    match process.wait(RECOVER_TIMEOUT) {
        Ok(0) => tracing::debug!("Xbox mode recovery ran"),
        Ok(code) => tracing::warn!(
            code,
            "Xbox mode recovery failed; Windows may still be in Xbox mode"
        ),
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), "Xbox mode recovery is taking too long; the host starts without waiting for it");
            // Let it finish on its own instead of ending it with this handle.
            process.leave_children_running_or_warn();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(json: Value) -> App {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn modes_have_the_ids_and_uuids_clue_matches() {
        let expected = [
            (
                Mode::Desktop,
                2147483620,
                "7fffffe4-0000-4000-8000-00000000c1e0",
                "Desktop",
            ),
            (
                Mode::SecondScreen,
                2147483621,
                "7fffffe5-0000-4000-8000-00000000c1e0",
                "Second screen",
            ),
            (
                Mode::Mirror,
                2147483622,
                "7fffffe6-0000-4000-8000-00000000c1e0",
                "Mirror",
            ),
            (
                Mode::Xbox,
                2147483623,
                "7fffffe7-0000-4000-8000-00000000c1e0",
                "Xbox mode",
            ),
        ];
        for (mode, id, uuid, name) in expected {
            assert_eq!(mode.id(), id);
            assert_eq!(mode.uuid(), uuid);
            assert_eq!(mode.name(), name);
            assert_eq!(Mode::from_id(id), Some(mode));
            assert_eq!(Mode::from_uuid(&uuid.to_uppercase()), Some(mode));
        }
        assert_eq!(Mode::from_id(2147483619), None);
        assert_eq!(
            Mode::from_uuid("7fffffe8-0000-4000-8000-00000000c1e0"),
            None
        );
    }

    #[test]
    fn each_mode_decides_the_displays() {
        for (mode, display) in [
            (Mode::Desktop, "exclusive"),
            (Mode::SecondScreen, "extended"),
            (Mode::Mirror, "physical"),
            (Mode::Xbox, "exclusive"),
        ] {
            // The client asked for something else; the mode wins.
            let mut options =
                BTreeMap::from([("hostDisplay".to_owned(), "extended_primary".to_owned())]);
            apply_launch_options(mode.id(), &mut options);
            assert_eq!(options["hostDisplay"], display);
            assert!(
                butterpollo_media_policy::display_policy::HostDisplay::parse(display).is_some()
            );
        }
        let mut options = BTreeMap::from([("hostDisplay".to_owned(), "physical".to_owned())]);
        apply_launch_options(12345, &mut options);
        assert_eq!(
            options["hostDisplay"], "physical",
            "an app keeps what the client asked"
        );
    }

    #[test]
    fn withdraw_takes_out_built_in_and_hand_added_modes_only() {
        let mut apps = vec![
            app(json!({"name": "Steam", "uuid": "a"})),
            app(
                json!({"name": "Desktop", "uuid": "7FFFFFE4-0000-4000-8000-00000000C1E0", "virtual-display-layout": "exclusive"}),
            ),
            Mode::Mirror.app(None),
            app(json!({"name": "No uuid"})),
        ];
        withdraw(&mut apps);
        let names: Vec<_> = apps.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(names, ["Steam", "No uuid"]);
    }

    #[test]
    fn publish_adds_the_modes_with_fixed_ids_and_keeps_a_colliding_app() {
        let mut apps = vec![app(json!({"name": "Game", "uuid": "g"}))];
        apps[0].computed_id = Some(Mode::SecondScreen.id());
        publish(&mut apps);
        let ids: Vec<_> = apps.iter().map(App::id).collect();
        assert!(ids.contains(&Mode::Desktop.id()));
        assert!(ids.contains(&Mode::Mirror.id()));
        // The game kept its ID, and Second screen was left out.
        assert_eq!(
            apps.iter()
                .filter(|app| app.id() == Mode::SecondScreen.id())
                .count(),
            1
        );
        assert_eq!(apps[0].name, "Game");
        // The test runner has no helper next to it, so Xbox mode is not offered.
        assert!(!ids.contains(&Mode::Xbox.id()));
        // Publishing again after a withdraw gives the same list.
        let before: Vec<_> = apps
            .iter()
            .map(|app| (app.id(), app.name.clone()))
            .collect();
        withdraw(&mut apps);
        publish(&mut apps);
        let after: Vec<_> = apps
            .iter()
            .map(|app| (app.id(), app.name.clone()))
            .collect();
        assert_eq!(before, after);
    }

    #[test]
    fn mode_apps_carry_their_display_fields() {
        let desktop = Mode::Desktop.app(None);
        assert_eq!(desktop.id(), 2147483620);
        assert_eq!(desktop.extra["virtual-display-layout"], "exclusive");
        assert_eq!(of(&desktop), Some(Mode::Desktop));
        assert_eq!(
            Mode::SecondScreen.app(None).extra["virtual-display-layout"],
            "extended"
        );
        assert_eq!(
            Mode::Mirror.app(None).extra["virtual-display-mode"],
            "disabled"
        );
        assert!(desktop.prep.is_empty());
    }

    #[test]
    fn the_console_may_not_change_or_delete_a_mode() {
        for mode in Mode::ALL {
            let by_uuid = refuse_change(&mode.uuid().to_uppercase()).unwrap_err();
            assert!(by_uuid.to_string().starts_with(mode.name()), "{by_uuid}");
            assert!(refuse_change(&mode.id().to_string()).is_err());
        }
        assert!(refuse_change("0f6c2a54-6a3f-4b38-9a3e-5d2f0c1b7e11").is_ok());
        assert!(refuse_change("12345").is_ok());
        assert!(refuse_change("").is_ok());
        // The console's edit and delete ask first.
        let console = include_str!("../../web/src/web/apps.rs").replace("\r\n", "\n");
        let post = console
            .split("(\"POST\", \"/api/apps\") =>")
            .nth(1)
            .unwrap();
        let post = post.split("h.apps.write()").next().unwrap();
        assert!(post.contains("launch_modes::refuse_change("));
        let delete = console
            .split("(\"POST\", \"/api/apps/delete\") =>")
            .nth(1)
            .unwrap();
        let delete = delete.split("delete_apps(h, &ids)").next().unwrap();
        assert!(delete.contains("launch_modes::refuse_change("));
    }

    #[test]
    fn every_mode_has_its_own_cover_in_the_package() {
        let package = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/package");
        let mut covers: Vec<&str> = Mode::ALL.iter().map(|mode| mode.cover()).collect();
        for mode in Mode::ALL {
            assert_eq!(mode.app(None).extra["image-path"], mode.cover());
            let cover = std::fs::read(package.join(mode.cover())).unwrap();
            assert!(cover.starts_with(b"\x89PNG\r\n\x1a\n"), "{}", mode.cover());
        }
        covers.sort();
        covers.dedup();
        assert_eq!(covers.len(), Mode::ALL.len());
    }

    #[test]
    fn xbox_mode_runs_the_helper_as_the_user() {
        let xbox = Mode::Xbox.app(Some(Path::new(
            r"C:\Program Files\ClueLight\cluelight-xbox-mode.exe",
        )));
        assert_eq!(xbox.extra["virtual-display-layout"], "exclusive");
        assert_eq!(xbox.prep.len(), 1);
        let prep = &xbox.prep[0];
        assert_eq!(
            prep.r#do,
            r#""C:\Program Files\ClueLight\cluelight-xbox-mode.exe" enter"#
        );
        assert_eq!(
            prep.undo,
            r#""C:\Program Files\ClueLight\cluelight-xbox-mode.exe" exit"#
        );
        assert!(!prep.elevated);
    }

    #[test]
    fn the_helper_status_says_whether_windows_has_xbox_mode() {
        let status = r#"{"available":true,"supported":true,"can_set":true,"active":false}"#;
        assert_eq!(supported_in_status(status), Some(true));
        assert_eq!(
            supported_in_status(
                "{\"available\":false,\"supported\":false}
"
            ),
            Some(false)
        );
        assert_eq!(supported_in_status(""), None);
        assert_eq!(
            supported_in_status("this Windows version has no Xbox mode"),
            None
        );
    }

    #[test]
    fn a_new_library_has_no_stock_desktop_app() {
        let stock = json!({"env": {}, "apps": [
            {"name": "Desktop", "image-path": "desktop.png", "allow-client-commands": false},
            {"name": "Steam Big Picture", "detached": ["steam://open/bigpicture"]},
        ]});
        let new = without_stock_desktop(stock);
        assert_eq!(
            new["apps"],
            json!([{"name": "Steam Big Picture", "detached": ["steam://open/bigpicture"]}])
        );
        assert_eq!(new["env"], json!({}));
        // A Desktop app that someone made (a command, or a UUID) is not the stock one.
        let own = json!({"apps": [{"name": "Desktop", "cmd": "explorer.exe"}, {"name": "Desktop", "uuid": "d"}]});
        assert_eq!(without_stock_desktop(own.clone()), own);
    }

    #[test]
    fn only_xbox_mode_ends_with_its_owners_session() {
        let owners = ["tablet".to_owned()];
        assert!(ends_with_session(Mode::Xbox.id(), "tablet", &owners));
        assert!(!ends_with_session(Mode::Xbox.id(), "phone", &owners));
        assert!(!ends_with_session(Mode::Desktop.id(), "tablet", &owners));
        assert!(!ends_with_session(12345, "tablet", &owners));
        assert!(!ends_with_session(Mode::Xbox.id(), "tablet", &[]));
    }

    #[test]
    fn saves_leave_the_modes_out() {
        let document = json!({"env": {}, "apps": [
            {"name": "Steam", "uuid": "a"},
            serde_json::to_value(Mode::Desktop.app(None)).unwrap(),
            {"name": "Mirror", "uuid": "7fffffe6-0000-4000-8000-00000000c1e0"},
        ]});
        let saved = without_modes(&document);
        assert_eq!(saved["apps"], json!([{"name": "Steam", "uuid": "a"}]));
        assert_eq!(saved["env"], json!({}));
        let plain = json!({"apps": [{"name": "Steam", "uuid": "a"}]});
        assert!(matches!(without_modes(&plain), Cow::Borrowed(_)));
    }

    #[test]
    fn a_saved_mode_app_does_not_carry_its_id() {
        // computed_id is not serialized, so nothing about the mode can reach apps.json even if
        // a save skipped without_modes.
        let value = serde_json::to_value(Mode::Desktop.app(None)).unwrap();
        assert!(value.get("computed_id").is_none());
        assert!(value.get("id").is_none());
    }
}
