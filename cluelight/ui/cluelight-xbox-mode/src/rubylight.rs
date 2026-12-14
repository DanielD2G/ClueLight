//! Where a stock Rubylight keeps its app library, and the edit that adds or removes Xbox mode in
//! it. Everything here is pure: `install.rs` does the reading, writing and elevation.
//!
//! The rules follow the host's own code (ClueLight's tree, which keeps Rubylight's):
//! - the installed service runs the host with `--config-dir %ProgramData%\Butterpollo\config`
//!   (`rust/service/src/supervisor.rs`, `rust/core/session/src/paths.rs`);
//! - the library is the `file_apps` setting of `sunshine.conf` in that folder, absolute or
//!   relative to it, `apps.json` when unset (`rust/core/session/src/state/profile.rs`,
//!   `Config::path`);
//! - `sunshine.conf` is `key = value` lines, `#` starts a comment outside quotes, and the first
//!   value of a key wins (`rust/core/config/src/config.rs`, `config/text.rs`);
//! - the host writes `apps.json` as `serde_json::to_vec_pretty` (`state::write_json`) and reads
//!   it again when its file stamp changes, at the next app list or launch
//!   (`rust/host/stream/src/state/auth.rs`), so no restart is needed.

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// Clue recognises Xbox mode by this UUID (`com.clue.net.LaunchModes`, and ClueLight's
/// `rust/host/stream/src/launch_modes.rs`).
pub const XBOX_UUID: &str = "7fffffe7-0000-4000-8000-00000000c1e0";
pub const XBOX_NAME: &str = "Xbox mode";

/// Stock Rubylight's machine-wide folder under `%ProgramData%`.
const RUBYLIGHT_DATA_FOLDER: &str = "Butterpollo";
/// ClueLight's, which publishes Xbox mode itself (`cluelight_identity::DATA_FOLDER`).
const CLUELIGHT_DATA_FOLDER: &str = "ClueLight";
const CONFIG_FILE: &str = "sunshine.conf";
const DEFAULT_APPS_FILE: &str = "apps.json";

/// The installed stock Rubylight service's profile.
pub fn rubylight_profile(program_data: &Path) -> PathBuf {
    program_data.join(RUBYLIGHT_DATA_FOLDER).join("config")
}

/// The installed ClueLight service's profile.
pub fn cluelight_profile(program_data: &Path) -> PathBuf {
    program_data.join(CLUELIGHT_DATA_FOLDER).join("config")
}

pub fn config_file(profile: &Path) -> PathBuf {
    profile.join(CONFIG_FILE)
}

/// The app library of the profile, from the text of its `sunshine.conf` (`None`: no file).
pub fn apps_path(profile: &Path, config: Option<&str>) -> PathBuf {
    let value = config
        .and_then(|text| setting(text, "file_apps"))
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_APPS_FILE.to_owned());
    let path = PathBuf::from(value);
    if path.is_absolute() {
        path
    } else {
        profile.join(path)
    }
}

/// The first value of `key` in a `sunshine.conf`, as the host reads it (no unquoting).
fn setting(text: &str, key: &str) -> Option<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.lines()
        .filter(|line| !line.contains('\0'))
        .filter_map(|line| {
            let line = strip_comment(line);
            let (name, value) = line.trim().split_once('=')?;
            let name = name
                .trim()
                .trim_start_matches(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
            (name == key && !value.trim().is_empty()).then(|| value.trim().to_owned())
        })
        .next()
}

/// `config/text.rs::strip_comment`: `#` outside quotes starts a comment.
fn strip_comment(line: &str) -> &str {
    let mut quote = false;
    let mut escaped = false;
    let mut cut = None;
    for (i, c) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if quote => escaped = true,
            '"' => quote = !quote,
            '#' if !quote && cut.is_none() => cut = Some(i),
            _ => {}
        }
    }
    let cut = if quote { line.find('#') } else { cut };
    &line[..cut.unwrap_or(line.len())]
}

/// The preparation command lines for a helper at `exe`.
pub fn enter_command(exe: &Path) -> String {
    format!("\"{}\" enter", exe.display())
}

pub fn exit_command(exe: &Path) -> String {
    format!("\"{}\" exit", exe.display())
}

/// The entry this tool writes.
pub fn entry(exe: &Path) -> Value {
    json!({
        "cmd": "",
        "image-path": "",
        "name": XBOX_NAME,
        "prep-cmd": [prep_command(exe)],
        "uuid": XBOX_UUID,
        // Desktop's virtual screen, as ClueLight's own Xbox mode.
        "virtual-display-layout": "exclusive",
        "working-dir": "",
    })
}

fn prep_command(exe: &Path) -> Value {
    json!({
        "do": enter_command(exe),
        "elevated": false,
        "undo": exit_command(exe),
    })
}

#[derive(Debug, PartialEq, Eq)]
pub enum EditError {
    /// The file is not an app library; nothing is changed.
    Malformed(String),
    /// An entry with Xbox mode's UUID runs something other than an Xbox mode helper.
    NotOurs(String),
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EditError::Malformed(why) => write!(f, "the app library cannot be read: {why}"),
            EditError::NotOurs(why) => write!(f, "{why}"),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Installed {
    Added,
    /// The entry ran a helper at another path, given here (this PC's case: a helper that an
    /// uninstalled product took away).
    Repaired {
        was: String,
    },
    AlreadyCorrect,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Uninstalled {
    Removed,
    NotPresent,
    /// The entry runs a helper this tool did not install (ClueLight's, say): it stays.
    LeftAlone {
        runs: String,
    },
}

/// The library with Xbox mode running the helper at `exe`, and what changed. `None` for the
/// bytes when nothing did.
pub fn install(bytes: &[u8], exe: &Path) -> Result<(Installed, Option<Vec<u8>>), EditError> {
    let mut library = Library::parse(bytes)?;
    let apps = library.apps_mut()?;
    let ours = prep_command(exe);
    let outcome = match apps.iter().position(is_xbox_entry) {
        None => {
            apps.push(entry(exe));
            Installed::Added
        }
        Some(index) => {
            let app = apps[index]
                .as_object_mut()
                .expect("is_xbox_entry matched an object");
            let helper = xbox_helper(app).map_err(EditError::NotOurs)?;
            if same_path(&helper, exe) && helper_command_is(app, &ours) {
                Installed::AlreadyCorrect
            } else {
                let command = app
                    .get_mut("prep-cmd")
                    .and_then(Value::as_array_mut)
                    .and_then(|list| list.first_mut())
                    .and_then(Value::as_object_mut)
                    .expect("xbox_helper checked the preparation command");
                command.insert("do".into(), json!(enter_command(exe)));
                command.insert("undo".into(), json!(exit_command(exe)));
                command.insert("elevated".into(), json!(false));
                Installed::Repaired {
                    was: helper.display().to_string(),
                }
            }
        }
    };
    let bytes = (outcome != Installed::AlreadyCorrect).then(|| library.to_bytes());
    Ok((outcome, bytes))
}

/// The library without the Xbox mode entry that runs the helper at `exe`.
pub fn uninstall(bytes: &[u8], exe: &Path) -> Result<(Uninstalled, Option<Vec<u8>>), EditError> {
    let mut library = Library::parse(bytes)?;
    let apps = library.apps_mut()?;
    let Some(index) = apps.iter().position(is_xbox_entry) else {
        return Ok((Uninstalled::NotPresent, None));
    };
    let app = apps[index]
        .as_object()
        .expect("is_xbox_entry matched an object");
    match xbox_helper(app) {
        Ok(helper) if same_path(&helper, exe) => {
            apps.remove(index);
            Ok((Uninstalled::Removed, Some(library.to_bytes())))
        }
        Ok(helper) => Ok((
            Uninstalled::LeftAlone {
                runs: helper.display().to_string(),
            },
            None,
        )),
        Err(why) => Ok((Uninstalled::LeftAlone { runs: why }, None)),
    }
}

fn is_xbox_entry(app: &Value) -> bool {
    app.get("uuid")
        .and_then(Value::as_str)
        .is_some_and(|uuid| uuid.trim().eq_ignore_ascii_case(XBOX_UUID))
}

/// The helper an Xbox mode entry runs: exactly one preparation command, `"…\*xbox-mode.exe"
/// enter` and `… exit` of the same file. Anything else is someone's own setup, not ours to
/// change.
fn xbox_helper(app: &Map<String, Value>) -> Result<PathBuf, String> {
    let not_ours = |what: &str| {
        format!(
            "the \"{}\" entry with Xbox mode's UUID {what}; it is left as it is",
            app.get("name").and_then(Value::as_str).unwrap_or("")
        )
    };
    let commands = match app.get("prep-cmd") {
        Some(Value::Array(list)) => list,
        _ => return Err(not_ours("has no preparation command")),
    };
    let [command] = commands.as_slice() else {
        return Err(not_ours("has more than one preparation command"));
    };
    let field = |name: &str| command.get(name).and_then(Value::as_str).unwrap_or("");
    let enter = split_command(field("do"), "enter");
    let exit = split_command(field("undo"), "exit");
    match (enter, exit) {
        (Some(enter), Some(exit)) if same_path(&enter, &exit) && is_helper_name(&enter) => {
            Ok(enter)
        }
        _ => Err(not_ours("runs other commands than an Xbox mode helper")),
    }
}

fn helper_command_is(app: &Map<String, Value>, wanted: &Value) -> bool {
    let command = &app["prep-cmd"][0];
    ["do", "undo", "elevated"]
        .iter()
        .all(|key| command.get(*key) == wanted.get(*key))
}

/// `"C:\path\to.exe" verb` (or the path unquoted, without spaces) into the path.
fn split_command(line: &str, verb: &str) -> Option<PathBuf> {
    let line = line.trim();
    let (path, rest) = match line.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"')?,
        None => line.split_once(' ')?,
    };
    rest.trim()
        .eq_ignore_ascii_case(verb)
        .then(|| PathBuf::from(path))
}

/// ClueHost's `cluehost-xbox-mode.exe`, ClueLight's `cluelight-xbox-mode.exe`, this tool's
/// `clue-xbox-mode.exe`: one program under three names.
fn is_helper_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with("xbox-mode.exe"))
}

/// Windows paths: case does not matter, nor which slash.
pub fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
    norm(a) == norm(b)
}

/// An `apps.json` as the host reads it, written back as the host writes it.
struct Library {
    document: Value,
    bom: bool,
    trailing_newline: bool,
}

impl Library {
    fn parse(bytes: &[u8]) -> Result<Self, EditError> {
        let bom = bytes.starts_with(b"\xef\xbb\xbf");
        let body = if bom { &bytes[3..] } else { bytes };
        let text = std::str::from_utf8(body)
            .map_err(|_| EditError::Malformed("it is not UTF-8 text".into()))?;
        let document: Value = serde_json::from_str(text)
            .map_err(|error| EditError::Malformed(format!("it is not JSON ({error})")))?;
        if !document.is_object() {
            return Err(EditError::Malformed("it is not a JSON object".into()));
        }
        Ok(Self {
            document,
            bom,
            trailing_newline: text.ends_with('\n'),
        })
    }

    fn apps_mut(&mut self) -> Result<&mut Vec<Value>, EditError> {
        let root = self.document.as_object_mut().expect("checked in parse");
        match root.entry("apps").or_insert_with(|| json!([])) {
            Value::Array(apps) => Ok(apps),
            _ => Err(EditError::Malformed("its \"apps\" is not a list".into())),
        }
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        if self.bom {
            bytes.extend_from_slice(b"\xef\xbb\xbf");
        }
        bytes.extend(serde_json::to_vec_pretty(&self.document).expect("a Value serializes"));
        if self.trailing_newline {
            bytes.push(b'\n');
        }
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OURS: &str = r"C:\Program Files\Clue Xbox Mode\clue-xbox-mode.exe";

    fn ours() -> PathBuf {
        PathBuf::from(OURS)
    }

    fn parse(bytes: &[u8]) -> Value {
        serde_json::from_slice(bytes).unwrap()
    }

    fn library(apps: Value) -> Vec<u8> {
        serde_json::to_vec_pretty(&json!({ "env": {}, "apps": apps })).unwrap()
    }

    fn xbox_with(command: Value) -> Value {
        json!({
            "cmd": "",
            "image-path": "",
            "name": "Xbox mode",
            "prep-cmd": [command],
            "uuid": XBOX_UUID,
            "virtual-display-layout": "exclusive",
            "working-dir": ""
        })
    }

    fn desktop() -> Value {
        json!({
            "name": "Desktop",
            "uuid": "7fffffe4-0000-4000-8000-00000000c1e0",
            "future-field": {"kept": [1, 2]}
        })
    }

    #[test]
    fn adds_the_entry_and_keeps_the_others() {
        let before = library(json!([desktop()]));
        let (outcome, after) = install(&before, &ours()).unwrap();
        assert_eq!(outcome, Installed::Added);
        let after = parse(&after.unwrap());
        assert_eq!(after["apps"][0], desktop());
        assert_eq!(after["apps"][1], entry(&ours()));
        assert_eq!(after["env"], json!({}));
        assert_eq!(
            after["apps"][1]["prep-cmd"][0]["do"],
            json!(format!("\"{OURS}\" enter"))
        );
    }

    #[test]
    fn repairs_an_entry_whose_helper_another_product_took_away() {
        // This PC on 2026-12-14: the C++ ClueHost's uninstall removed this file.
        let mut broken = xbox_with(json!({
            "do": "\"C:\\ClueHost\\cluehost-xbox-mode.exe\" enter",
            "elevated": false,
            "undo": "\"C:\\ClueHost\\cluehost-xbox-mode.exe\" exit",
            "future-command-field": true
        }));
        broken["future-app-field"] = json!("kept");
        let before = library(json!([desktop(), broken]));
        let (outcome, after) = install(&before, &ours()).unwrap();
        assert_eq!(
            outcome,
            Installed::Repaired {
                was: r"C:\ClueHost\cluehost-xbox-mode.exe".into()
            }
        );
        let after = parse(&after.unwrap());
        let xbox = &after["apps"][1];
        assert_eq!(xbox["prep-cmd"][0]["do"], json!(enter_command(&ours())));
        assert_eq!(xbox["prep-cmd"][0]["undo"], json!(exit_command(&ours())));
        assert_eq!(xbox["prep-cmd"][0]["future-command-field"], json!(true));
        assert_eq!(xbox["future-app-field"], json!("kept"));
        assert_eq!(after["apps"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn moves_an_entry_off_cluelights_helper() {
        let before = library(json!([xbox_with(json!({
            "do": "\"C:\\Program Files\\ClueLight\\cluelight-xbox-mode.exe\" enter",
            "elevated": false,
            "undo": "\"C:\\Program Files\\ClueLight\\cluelight-xbox-mode.exe\" exit"
        }))]));
        let (outcome, _) = install(&before, &ours()).unwrap();
        assert!(matches!(outcome, Installed::Repaired { .. }));
    }

    #[test]
    fn an_entry_already_correct_is_not_written() {
        let before = library(json!([desktop(), entry(&ours())]));
        assert_eq!(
            install(&before, &ours()).unwrap(),
            (Installed::AlreadyCorrect, None)
        );
    }

    #[test]
    fn installing_twice_changes_nothing_the_second_time() {
        let (_, once) = install(&library(json!([desktop()])), &ours()).unwrap();
        let once = once.unwrap();
        assert_eq!(
            install(&once, &ours()).unwrap(),
            (Installed::AlreadyCorrect, None)
        );
    }

    #[test]
    fn an_elevated_or_odd_command_of_our_helper_is_set_right() {
        let mut command = prep_command(&ours());
        command["elevated"] = json!(true);
        let before = library(json!([xbox_with(command)]));
        let (outcome, after) = install(&before, &ours()).unwrap();
        assert!(matches!(outcome, Installed::Repaired { .. }));
        assert_eq!(
            parse(&after.unwrap())["apps"][0]["prep-cmd"][0]["elevated"],
            json!(false)
        );
    }

    #[test]
    fn an_entry_with_someone_elses_commands_is_refused() {
        for command in [
            json!({"do": "C:\\Tools\\fullscreen.exe on", "undo": "C:\\Tools\\fullscreen.exe off"}),
            json!({"do": "\"C:\\a\\x-xbox-mode.exe\" enter", "undo": "\"C:\\b\\x-xbox-mode.exe\" exit"}),
            json!({"do": "", "undo": ""}),
        ] {
            let before = library(json!([xbox_with(command)]));
            assert!(matches!(
                install(&before, &ours()),
                Err(EditError::NotOurs(_))
            ));
        }
        let mut two = xbox_with(prep_command(&ours()));
        two["prep-cmd"]
            .as_array_mut()
            .unwrap()
            .push(json!({"do": "cmd /c echo", "undo": ""}));
        assert!(matches!(
            install(&library(json!([two])), &ours()),
            Err(EditError::NotOurs(_))
        ));
    }

    #[test]
    fn malformed_files_are_refused() {
        for bytes in [
            &b"not json"[..],
            b"[1, 2]",
            b"{\"apps\": {\"future_format\": true}}",
            b"\xff\xfe{\x00}\x00",
            b"",
        ] {
            assert!(
                matches!(install(bytes, &ours()), Err(EditError::Malformed(_))),
                "{bytes:?}"
            );
            assert!(matches!(
                uninstall(bytes, &ours()),
                Err(EditError::Malformed(_))
            ));
        }
    }

    #[test]
    fn a_library_without_apps_gets_the_list() {
        let (outcome, after) = install(br#"{"env": {"PATH": "x"}}"#, &ours()).unwrap();
        assert_eq!(outcome, Installed::Added);
        let after = parse(&after.unwrap());
        assert_eq!(after["env"], json!({"PATH": "x"}));
        assert_eq!(after["apps"], json!([entry(&ours())]));
    }

    #[test]
    fn the_bom_and_a_final_newline_are_kept() {
        let mut before = b"\xef\xbb\xbf".to_vec();
        before.extend(library(json!([desktop()])));
        before.push(b'\n');
        let (_, after) = install(&before, &ours()).unwrap();
        let after = after.unwrap();
        assert!(after.starts_with(b"\xef\xbb\xbf{"));
        assert!(after.ends_with(b"}\n"));
    }

    #[test]
    fn a_file_the_host_wrote_changes_only_by_the_entry() {
        let before = library(json!([desktop()]));
        let (_, after) = install(&before, &ours()).unwrap();
        let (removed, back) = uninstall(&after.unwrap(), &ours()).unwrap();
        assert_eq!(removed, Uninstalled::Removed);
        assert_eq!(back.unwrap(), before);
    }

    #[test]
    fn uninstall_leaves_an_entry_it_did_not_install() {
        let cluelight = xbox_with(json!({
            "do": "\"C:\\Program Files\\ClueLight\\cluelight-xbox-mode.exe\" enter",
            "elevated": false,
            "undo": "\"C:\\Program Files\\ClueLight\\cluelight-xbox-mode.exe\" exit"
        }));
        let before = library(json!([cluelight]));
        assert_eq!(
            uninstall(&before, &ours()).unwrap(),
            (
                Uninstalled::LeftAlone {
                    runs: r"C:\Program Files\ClueLight\cluelight-xbox-mode.exe".into()
                },
                None
            )
        );
        let custom = xbox_with(json!({"do": "C:\\x.exe on", "undo": "C:\\x.exe off"}));
        assert!(matches!(
            uninstall(&library(json!([custom])), &ours()).unwrap(),
            (Uninstalled::LeftAlone { .. }, None)
        ));
        assert_eq!(
            uninstall(&library(json!([desktop()])), &ours()).unwrap(),
            (Uninstalled::NotPresent, None)
        );
    }

    #[test]
    fn the_library_is_where_sunshine_conf_says() {
        let profile = Path::new(r"C:\ProgramData\Butterpollo\config");
        assert_eq!(apps_path(profile, None), profile.join("apps.json"));
        assert_eq!(
            apps_path(profile, Some("sunshine_name = Den\n")),
            profile.join("apps.json")
        );
        assert_eq!(
            apps_path(profile, Some("file_apps = library\\games.json # mine\n")),
            profile.join(r"library\games.json")
        );
        assert_eq!(
            apps_path(
                profile,
                Some("\u{feff}# file_apps = old.json\r\nfile_apps = D:\\apps.json\r\nfile_apps = second.json\r\n")
            ),
            PathBuf::from(r"D:\apps.json")
        );
        assert_eq!(
            apps_path(profile, Some("file_apps =   \n")),
            profile.join("apps.json")
        );
    }

    #[test]
    fn profiles_follow_the_hosts_folders() {
        let data = Path::new(r"C:\ProgramData");
        assert_eq!(
            rubylight_profile(data),
            PathBuf::from(r"C:\ProgramData\Butterpollo\config")
        );
        assert_eq!(
            cluelight_profile(data),
            PathBuf::from(r"C:\ProgramData\ClueLight\config")
        );
    }

    #[test]
    fn commands_are_split_as_written() {
        assert_eq!(
            split_command("\"C:\\a b\\clue-xbox-mode.exe\" enter", "enter"),
            Some(PathBuf::from(r"C:\a b\clue-xbox-mode.exe"))
        );
        assert_eq!(
            split_command("C:\\ab\\clue-xbox-mode.exe exit", "exit"),
            Some(PathBuf::from(r"C:\ab\clue-xbox-mode.exe"))
        );
        assert_eq!(
            split_command("\"C:\\a\\clue-xbox-mode.exe\" exit", "enter"),
            None
        );
        assert_eq!(split_command("\"unterminated enter", "enter"), None);
    }
}
