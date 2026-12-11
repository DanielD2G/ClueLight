//! What the desktop looked like before entering Xbox mode, kept in a file so that `exit` (another
//! run of this program, possibly much later) can put it back.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// An open window, with where it was and how it was shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedWindow {
    pub hwnd: isize,
    pub pid: u32,
    /// When that process started, as Windows reports it. With the process ID it tells this window
    /// from one of a later process that got the same handle and ID, after a restart of the PC.
    pub started: Option<u64>,
    /// `SW_SHOWNORMAL` or `SW_SHOWMAXIMIZED`.
    pub show: u32,
    pub flags: u32,
    pub min: [i32; 2],
    pub max: [i32; 2],
    /// Left, top, right, bottom of the window when it is not maximized.
    pub normal: [i32; 4],
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// Windows was already in Xbox mode when the session started, so it stays in it afterwards.
    pub was_active: bool,
    /// The Xbox app was already open, so it stays open afterwards.
    pub xbox_app_was_running: bool,
    /// The window that had the focus, if it is one of `windows`.
    pub foreground: Option<isize>,
    /// The windows that were open and not minimized, front to back.
    pub windows: Vec<SavedWindow>,
}

impl State {
    pub fn to_json(&self) -> Value {
        json!({
            "version": 1,
            "was_active": self.was_active,
            "xbox_app_was_running": self.xbox_app_was_running,
            "foreground": self.foreground,
            "windows": self.windows.iter().map(|w| json!({
                "hwnd": w.hwnd,
                "pid": w.pid,
                "started": w.started,
                "show": w.show,
                "flags": w.flags,
                "min": w.min,
                "max": w.max,
                "normal": w.normal,
            })).collect::<Vec<_>>(),
        })
    }

    /// `None` for anything that is not a state this version wrote.
    pub fn from_json(value: &Value) -> Option<Self> {
        if value.get("version")?.as_u64()? != 1 {
            return None;
        }
        let windows = value
            .get("windows")?
            .as_array()?
            .iter()
            .map(|w| {
                Some(SavedWindow {
                    hwnd: isize::try_from(w.get("hwnd")?.as_i64()?).ok()?,
                    pid: u32::try_from(w.get("pid")?.as_u64()?).ok()?,
                    // Absent in files written before this field existed.
                    started: w.get("started").and_then(Value::as_u64),
                    show: u32::try_from(w.get("show")?.as_u64()?).ok()?,
                    flags: u32::try_from(w.get("flags")?.as_u64()?).ok()?,
                    min: numbers(w.get("min")?)?,
                    max: numbers(w.get("max")?)?,
                    normal: numbers(w.get("normal")?)?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            was_active: value.get("was_active")?.as_bool()?,
            xbox_app_was_running: value.get("xbox_app_was_running")?.as_bool()?,
            foreground: match value.get("foreground")? {
                Value::Null => None,
                hwnd => Some(isize::try_from(hwnd.as_i64()?).ok()?),
            },
            windows,
        })
    }
}

fn numbers<const N: usize>(value: &Value) -> Option<[i32; N]> {
    let list = value.as_array()?;
    if list.len() != N {
        return None;
    }
    let mut out = [0; N];
    for (slot, item) in out.iter_mut().zip(list) {
        *slot = i32::try_from(item.as_i64()?).ok()?;
    }
    Some(out)
}

/// The state file of the user running this program: `%LOCALAPPDATA%\ClueLight\xbox-mode.json`.
pub fn default_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("ClueLight").join("xbox-mode.json")
}

pub fn load(path: &Path) -> Option<State> {
    let text = std::fs::read_to_string(path).ok()?;
    State::from_json(&serde_json::from_str(&text).ok()?)
}

pub fn save(path: &Path, state: &State) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, state.to_json().to_string())
}

pub fn remove(path: &Path) {
    let _ = std::fs::remove_file(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> State {
        State {
            was_active: false,
            xbox_app_was_running: true,
            foreground: Some(0x2044a),
            windows: vec![
                SavedWindow {
                    hwnd: 0x2044a,
                    pid: 4321,
                    started: Some(134_100_000_000_000_000),
                    show: 3,
                    flags: 2,
                    min: [-1, -1],
                    max: [-8, -8],
                    normal: [100, 80, 1700, 1000],
                },
                SavedWindow {
                    hwnd: 0x30cde,
                    pid: 77,
                    started: None,
                    show: 1,
                    flags: 0,
                    min: [-32000, -32000],
                    max: [-1, -1],
                    normal: [-1200, 40, -200, 900],
                },
            ],
        }
    }

    #[test]
    fn a_state_survives_the_file() {
        let state = sample();
        let text = state.to_json().to_string();
        assert_eq!(
            State::from_json(&serde_json::from_str(&text).unwrap()),
            Some(state)
        );
    }

    #[test]
    fn no_focused_window_is_kept_as_none() {
        let state = State {
            was_active: true,
            ..State::default()
        };
        assert_eq!(State::from_json(&state.to_json()), Some(state));
    }

    #[test]
    fn anything_else_is_not_a_state() {
        assert_eq!(State::from_json(&json!({})), None);
        assert_eq!(State::from_json(&json!("text")), None);
        let mut other_version = sample().to_json();
        other_version["version"] = json!(2);
        assert_eq!(State::from_json(&other_version), None);
        let mut broken_window = sample().to_json();
        broken_window["windows"][0]["normal"] = json!([1, 2, 3]);
        assert_eq!(State::from_json(&broken_window), None);
    }

    #[test]
    fn save_creates_the_folder_and_load_reads_it_back() {
        let dir = std::env::temp_dir().join(format!("cluelight-xbox-mode-{}", std::process::id()));
        let path = dir.join("nested").join("xbox-mode.json");
        save(&path, &sample()).unwrap();
        assert_eq!(load(&path), Some(sample()));
        remove(&path);
        assert_eq!(load(&path), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
