//! Where a stock Rubylight keeps its app library, and the edit that adds or removes Xbox mode in
//! it. Everything here is pure: `install.rs` does the reading, writing and elevation, and hands
//! in how to tell whether a path names this tool's copy (`is_ours`), which needs the disk.
//!
//! The rules follow the host's own code (ClueLight's tree, which keeps Rubylight's):
//! - the installed service runs the host with `--config-dir %ProgramData%\Butterpollo\config`
//!   (`rust/service/src/supervisor.rs`, `rust/core/session/src/paths.rs`);
//! - the library is the `file_apps` setting of `sunshine.conf` in that folder, absolute or
//!   relative to it, `apps.json` when unset (`rust/core/session/src/state/profile.rs`,
//!   `Config::path`);
//! - `sunshine.conf` is UTF-16 with a BOM, UTF-8 (BOM or not) or else Windows-1252; it is
//!   `key = value` lines, `#` starts a comment outside quotes, and the first value of a key wins
//!   (`rust/core/config/src/config.rs`, `config/text.rs`);
//! - the host writes `apps.json` as `serde_json::to_vec_pretty` (`state::write_json`) and reads
//!   it again when its file stamp changes, at the next app list or launch
//!   (`rust/host/stream/src/state/auth.rs`), so no restart is needed;
//! - an app with `terminate-on-pause` closes when its last streaming device leaves
//!   (`process/launch.rs`, `process/lifecycle.rs::connection_state`), which runs its
//!   preparation's undo.

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// Clue recognises Xbox mode by this UUID (`com.clue.net.LaunchModes`, and ClueLight's
/// `rust/host/stream/src/launch_modes.rs`).
pub const XBOX_UUID: &str = "7fffffe7-0000-4000-8000-00000000c1e0";
pub const XBOX_NAME: &str = "Xbox mode";
/// Stock Rubylight keeps an app running after its last device disconnects, and Windows would
/// stay in Xbox mode; ClueLight closes its Xbox mode with the session
/// (`launch_modes::end_with_session`). This per-app setting is stock's way to do the same.
pub const TERMINATE_ON_PAUSE: &str = "terminate-on-pause";

/// Stock Rubylight's machine-wide folder under `%ProgramData%`.
const RUBYLIGHT_DATA_FOLDER: &str = "Butterpollo";
const CONFIG_FILE: &str = "sunshine.conf";
const DEFAULT_APPS_FILE: &str = "apps.json";

/// The installed stock Rubylight service's profile.
pub fn rubylight_profile(program_data: &Path) -> PathBuf {
    program_data.join(RUBYLIGHT_DATA_FOLDER).join("config")
}

pub fn config_file(profile: &Path) -> PathBuf {
    profile.join(CONFIG_FILE)
}

/// The app library of the profile, from the bytes of its `sunshine.conf` (`None`: no file).
pub fn apps_path(profile: &Path, config: Option<&[u8]>) -> PathBuf {
    let value = config
        .and_then(|bytes| setting(&decode_config(bytes), "file_apps"))
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_APPS_FILE.to_owned());
    let path = PathBuf::from(value);
    if path.is_absolute() {
        path
    } else {
        profile.join(path)
    }
}

/// `config/text.rs::decode`: UTF-16 by its BOM, then UTF-8 (BOM dropped), else Windows-1252.
pub fn decode_config(bytes: &[u8]) -> String {
    let utf16 = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| unit(pair))
            .collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = bytes.strip_prefix(b"\xff\xfe") {
        return utf16(rest, u16::from_le_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(b"\xfe\xff") {
        return utf16(rest, u16::from_be_bytes);
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_owned();
    }
    bytes.iter().map(|&byte| windows_1252(byte)).collect()
}

fn windows_1252(byte: u8) -> char {
    /// 0x80 to 0x9F; the five bytes Windows-1252 leaves undefined read as their C1 controls.
    const HIGH: [char; 32] = [
        '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8d}', '\u{17d}',
        '\u{8f}', '\u{90}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}',
        '\u{2014}', '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}', '\u{153}', '\u{9d}', '\u{17e}',
        '\u{178}',
    ];
    match byte {
        0x80..=0x9f => HIGH[usize::from(byte - 0x80)],
        _ => char::from(byte),
    }
}

/// The first value of `key` in a `sunshine.conf`, as the host reads it (no unquoting).
fn setting(text: &str, key: &str) -> Option<String> {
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
        TERMINATE_ON_PAUSE: true,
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
    /// The entry ran this helper but lacked `terminate-on-pause`, which was added.
    Completed,
    AlreadyCorrect,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Uninstalled {
    Removed,
    NotPresent,
    /// The entry runs a helper this tool did not install (ClueLight's, say): it stays.
    OtherHelper {
        runs: String,
    },
    /// The entry is someone's own setup, not a helper's: it stays.
    NotAHelper {
        why: String,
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
            let commands_right = same_path(&helper, exe) && helper_command_is(app, &ours);
            // Only when missing: a value the user chose stays.
            let completed = !app.contains_key(TERMINATE_ON_PAUSE);
            if completed {
                app.insert(TERMINATE_ON_PAUSE.into(), json!(true));
            }
            if !commands_right {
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
            } else if completed {
                Installed::Completed
            } else {
                Installed::AlreadyCorrect
            }
        }
    };
    let bytes = (outcome != Installed::AlreadyCorrect).then(|| library.to_bytes());
    Ok((outcome, bytes))
}

/// The library without the Xbox mode entry whose helper `is_ours` (a path as written in the
/// file; `install.rs` compares files, not spellings).
pub fn uninstall(
    bytes: &[u8],
    is_ours: &dyn Fn(&str) -> bool,
) -> Result<(Uninstalled, Option<Vec<u8>>), EditError> {
    let mut library = Library::parse(bytes)?;
    let apps = library.apps_mut()?;
    let Some(index) = apps.iter().position(is_xbox_entry) else {
        return Ok((Uninstalled::NotPresent, None));
    };
    let app = apps[index]
        .as_object()
        .expect("is_xbox_entry matched an object");
    match xbox_helper(app) {
        Ok(helper) if is_ours(&helper.to_string_lossy()) => {
            apps.remove(index);
            Ok((Uninstalled::Removed, Some(library.to_bytes())))
        }
        Ok(helper) => Ok((
            Uninstalled::OtherHelper {
                runs: helper.display().to_string(),
            },
            None,
        )),
        Err(why) => Ok((Uninstalled::NotAHelper { why }, None)),
    }
}

/// Whether any app of the library still names a program that `is_ours`, in any command or
/// field, however it is spelled: then the copy must stay.
pub fn still_runs_ours(bytes: &[u8], is_ours: &dyn Fn(&str) -> bool) -> Result<bool, EditError> {
    let mut library = Library::parse(bytes)?;
    let apps = library.apps_mut()?;
    let mut found = false;
    for app in apps.iter() {
        visit_strings(app, &mut |text| {
            found = found || programs_in(text).iter().any(|program| is_ours(program));
        });
    }
    Ok(found)
}

fn visit_strings(value: &Value, visit: &mut dyn FnMut(&str)) {
    match value {
        Value::String(text) => visit(text),
        Value::Array(list) => list.iter().for_each(|item| visit_strings(item, visit)),
        Value::Object(map) => map.values().for_each(|item| visit_strings(item, visit)),
        _ => {}
    }
}

/// Every way a command line could name a `.exe`: each stretch that ends with `.exe` and starts
/// at the line's start, after a quote or after a space.
pub fn programs_in(text: &str) -> Vec<String> {
    let lower = text.to_ascii_lowercase();
    let starts: Vec<usize> = std::iter::once(0)
        .chain(
            text.char_indices()
                .filter(|(_, c)| *c == '"' || c.is_whitespace())
                .map(|(i, c)| i + c.len_utf8()),
        )
        .collect();
    let mut programs = Vec::new();
    for (end, _) in lower.match_indices(".exe") {
        let end = end + 4;
        for &start in starts.iter().filter(|&&start| start < end) {
            let program = text[start..end].trim_matches('"').trim();
            if !program.is_empty() && !programs.iter().any(|known| known == program) {
                programs.push(program.to_owned());
            }
        }
    }
    programs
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
            "the \"{}\" entry with Xbox mode's UUID {what}",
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

/// Windows paths as text: case does not matter, nor which slash. `install.rs` compares files.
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

    /// The disk's answer, for tests: ours in any case and with either slash.
    fn is_ours(path: &str) -> bool {
        same_path(Path::new(path), &ours())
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

    fn cluelight_command() -> Value {
        json!({
            "do": "\"C:\\Program Files\\ClueLight\\cluelight-xbox-mode.exe\" enter",
            "elevated": false,
            "undo": "\"C:\\Program Files\\ClueLight\\cluelight-xbox-mode.exe\" exit"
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
    fn the_entry_closes_when_its_last_device_leaves() {
        assert_eq!(entry(&ours())[TERMINATE_ON_PAUSE], json!(true));
    }

    #[test]
    fn repair_adds_terminate_on_pause_only_when_missing() {
        // This PC's entry has none: it gains it with the new helper.
        let before = library(json!([xbox_with(cluelight_command())]));
        let (_, after) = install(&before, &ours()).unwrap();
        assert_eq!(
            parse(&after.unwrap())["apps"][0][TERMINATE_ON_PAUSE],
            json!(true)
        );
        // Our helper, but no setting: only the setting is added.
        let before = library(json!([xbox_with(prep_command(&ours()))]));
        let (outcome, after) = install(&before, &ours()).unwrap();
        assert_eq!(outcome, Installed::Completed);
        let after = parse(&after.unwrap());
        assert_eq!(after["apps"][0][TERMINATE_ON_PAUSE], json!(true));
        assert_eq!(after["apps"][0]["prep-cmd"][0], prep_command(&ours()));
        // A choice the user made stays, and nothing is written.
        let mut chosen = entry(&ours());
        chosen[TERMINATE_ON_PAUSE] = json!(false);
        assert_eq!(
            install(&library(json!([chosen])), &ours()).unwrap(),
            (Installed::AlreadyCorrect, None)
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
        let before = library(json!([xbox_with(cluelight_command())]));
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
                uninstall(bytes, &is_ours),
                Err(EditError::Malformed(_))
            ));
            assert!(matches!(
                still_runs_ours(bytes, &is_ours),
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
        let (removed, back) = uninstall(&after.unwrap(), &is_ours).unwrap();
        assert_eq!(removed, Uninstalled::Removed);
        assert_eq!(back.unwrap(), before);
    }

    #[test]
    fn uninstall_leaves_an_entry_it_did_not_install() {
        let before = library(json!([xbox_with(cluelight_command())]));
        assert_eq!(
            uninstall(&before, &is_ours).unwrap(),
            (
                Uninstalled::OtherHelper {
                    runs: r"C:\Program Files\ClueLight\cluelight-xbox-mode.exe".into()
                },
                None
            )
        );
        let custom = xbox_with(json!({"do": "C:\\x.exe on", "undo": "C:\\x.exe off"}));
        let (outcome, edited) = uninstall(&library(json!([custom])), &is_ours).unwrap();
        assert_eq!(edited, None);
        let Uninstalled::NotAHelper { why } = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(
            why,
            "the \"Xbox mode\" entry with Xbox mode's UUID runs other commands than an Xbox mode helper"
        );
        assert_eq!(
            uninstall(&library(json!([desktop()])), &is_ours).unwrap(),
            (Uninstalled::NotPresent, None)
        );
    }

    #[test]
    fn an_entry_left_in_place_that_still_runs_the_copy_keeps_it() {
        // Two preparation commands: not ours to remove, but it still runs our copy.
        let mut two = entry(&ours());
        two["prep-cmd"]
            .as_array_mut()
            .unwrap()
            .push(json!({"do": "cmd /c echo hi", "undo": ""}));
        let kept = library(json!([desktop(), two]));
        assert!(matches!(
            uninstall(&kept, &is_ours).unwrap(),
            (Uninstalled::NotAHelper { .. }, None)
        ));
        assert!(still_runs_ours(&kept, &is_ours).unwrap());
        // Another app that starts the copy, unquoted and in other case.
        let other = library(json!([{
            "name": "Big screen",
            "detached": [r"C:\PROGRAM FILES\Clue Xbox Mode\CLUE-XBOX-MODE.EXE enter"]
        }]));
        assert!(still_runs_ours(&other, &is_ours).unwrap());
        // ClueLight's entry does not run our copy.
        let cluelight = library(json!([xbox_with(cluelight_command())]));
        assert!(!still_runs_ours(&cluelight, &is_ours).unwrap());
        assert!(!still_runs_ours(&library(json!([desktop()])), &is_ours).unwrap());
    }

    #[test]
    fn programs_are_found_in_command_lines() {
        let found = programs_in(r#"cmd /c "C:\a b\x.exe" go & C:\y.EXE"#);
        assert!(found.contains(&r"C:\a b\x.exe".to_owned()), "{found:?}");
        assert!(found.contains(&r"C:\y.EXE".to_owned()), "{found:?}");
        let unquoted = programs_in(r"C:\Program Files\Clue Xbox Mode\clue-xbox-mode.exe enter");
        assert!(unquoted.contains(&OURS.to_owned()), "{unquoted:?}");
        assert!(programs_in("steam://rungameid/1").is_empty());
    }

    #[test]
    fn the_library_is_where_sunshine_conf_says() {
        let profile = Path::new(r"C:\ProgramData\Butterpollo\config");
        let at = |text: &str| apps_path(profile, Some(text.as_bytes()));
        assert_eq!(apps_path(profile, None), profile.join("apps.json"));
        assert_eq!(at("sunshine_name = Den\n"), profile.join("apps.json"));
        assert_eq!(
            at("file_apps = library\\games.json # mine\n"),
            profile.join(r"library\games.json")
        );
        assert_eq!(
            at("\u{feff}# file_apps = old.json\r\nfile_apps = D:\\apps.json\r\nfile_apps = second.json\r\n"),
            PathBuf::from(r"D:\apps.json")
        );
        assert_eq!(at("file_apps =   \n"), profile.join("apps.json"));
    }

    #[test]
    fn sunshine_conf_is_decoded_as_the_host_does() {
        let profile = Path::new(r"C:\ProgramData\Butterpollo\config");
        let line = "file_apps = D:\\Spiele\\apps.json\r\n";
        let mut le = b"\xff\xfe".to_vec();
        le.extend(line.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(
            apps_path(profile, Some(&le)),
            PathBuf::from(r"D:\Spiele\apps.json")
        );
        let mut be = b"\xfe\xff".to_vec();
        be.extend(line.encode_utf16().flat_map(u16::to_be_bytes));
        assert_eq!(
            apps_path(profile, Some(&be)),
            PathBuf::from(r"D:\Spiele\apps.json")
        );
        // Windows-1252: not UTF-8, so read byte by byte.
        let ansi = b"file_apps = D:\\Jeux\\\xe9t\xe9\x80.json\n";
        assert_eq!(
            apps_path(profile, Some(ansi)),
            PathBuf::from("D:\\Jeux\\\u{e9}t\u{e9}\u{20ac}.json")
        );
    }

    #[test]
    fn the_profile_follows_the_hosts_folder() {
        assert_eq!(
            rubylight_profile(Path::new(r"C:\ProgramData")),
            PathBuf::from(r"C:\ProgramData\Butterpollo\config")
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
