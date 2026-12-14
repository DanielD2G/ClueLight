//! `install-rubylight` and `uninstall-rubylight`: add Xbox mode to a stock Rubylight's app
//! library, running a copy of this program in a folder of its own, and take it out again.
//!
//! The copy lives in `%ProgramFiles%\Clue Xbox Mode`, a folder no installer or uninstaller of
//! Rubylight, ClueLight or the C++ ClueHost owns, so removing one of them cannot take the helper
//! away from the entry (as the C++ ClueHost's uninstall did on 2026-12-12). Both commands need
//! an administrator: without one they start themselves again elevated (a UAC prompt) and print
//! what the elevated run reported. The host is never stopped or restarted: it reads the library
//! again at the next app list or launch.

use crate::rubylight::{self, EditError, Installed, Uninstalled};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// The folder under `%ProgramFiles%` that holds this tool's copy, and nothing else.
pub const INSTALL_FOLDER: &str = "Clue Xbox Mode";
pub const INSTALLED_EXE: &str = "clue-xbox-mode.exe";

pub const EXIT_FAILED: u8 = 1;
const EXIT_UNAVAILABLE: u8 = 3;

/// Where to work. The hidden `--apps-json` and `--install-dir` options replace the real places,
/// for tests and for a portable Rubylight; with both, no administrator is needed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub apps_json: Option<PathBuf>,
    pub install_dir: Option<PathBuf>,
    /// Set by the un-elevated run for the elevated one: where to write its report.
    pub report: Option<PathBuf>,
}

impl Options {
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut options = Options::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let slot = match arg.as_str() {
                "--apps-json" => &mut options.apps_json,
                "--install-dir" => &mut options.install_dir,
                "--report" => &mut options.report,
                other => return Err(format!("unknown option '{other}'")),
            };
            let value = args.next().ok_or_else(|| format!("{arg} needs a path"))?;
            *slot = Some(PathBuf::from(value));
        }
        Ok(options)
    }

    fn needs_administrator(&self) -> bool {
        self.apps_json.is_none() || self.install_dir.is_none()
    }

    /// The options as arguments again, for the elevated run.
    fn to_args(&self) -> Vec<OsString> {
        let mut args = Vec::new();
        for (name, value) in [
            ("--apps-json", &self.apps_json),
            ("--install-dir", &self.install_dir),
        ] {
            if let Some(value) = value {
                args.push(name.into());
                args.push(value.into());
            }
        }
        args
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Install,
    Uninstall,
}

impl Action {
    pub fn command(self) -> &'static str {
        match self {
            Action::Install => "install-rubylight",
            Action::Uninstall => "uninstall-rubylight",
        }
    }
}

/// Runs the command and returns the exit code; everything it has to say is printed.
pub fn run(action: Action, options: &Options, xbox_mode: Option<crate::fse::Status>) -> u8 {
    if options.report.is_none() && options.needs_administrator() && !elevation::is_elevated() {
        return elevation::run_elevated(action, options);
    }
    let mut report = String::new();
    let code = match action {
        Action::Install => install(options, xbox_mode, &mut report),
        Action::Uninstall => uninstall(options, &mut report),
    };
    match &options.report {
        Some(path) => {
            // The un-elevated run prints it; if this fails, there is no one to tell.
            let _ = std::fs::write(path, format!("{code}\n{report}"));
        }
        None => print!("{report}"),
    }
    code
}

/// The library to change, or why there is none.
enum Target {
    Library(PathBuf),
    /// ClueLight is this PC's host and publishes Xbox mode itself.
    ClueLightOnly,
    NoRubylight(PathBuf),
}

fn target(options: &Options) -> Target {
    if let Some(path) = &options.apps_json {
        return Target::Library(path.clone());
    }
    target_in(&PathBuf::from(
        std::env::var_os("PROGRAMDATA").unwrap_or_else(|| r"C:\ProgramData".into()),
    ))
}

/// The library of the stock Rubylight whose profile is under `program_data`.
fn target_in(program_data: &Path) -> Target {
    let profile = rubylight::rubylight_profile(program_data);
    if !profile.is_dir() {
        return if rubylight::cluelight_profile(program_data).is_dir() {
            Target::ClueLightOnly
        } else {
            Target::NoRubylight(profile)
        };
    }
    let config = std::fs::read(rubylight::config_file(&profile))
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    Target::Library(rubylight::apps_path(&profile, config.as_deref()))
}

fn install_dir(options: &Options) -> PathBuf {
    options.install_dir.clone().unwrap_or_else(|| {
        PathBuf::from(
            std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into()),
        )
        .join(INSTALL_FOLDER)
    })
}

const CLUELIGHT_PUBLISHES: &str =
    "ClueLight is the host on this PC and publishes Xbox mode itself; nothing was changed.\n";
const CLUELIGHT_BESIDE: &str = "Note: ClueLight is installed too and publishes its own Xbox mode; this changes only stock Rubylight.\n";

fn install(options: &Options, xbox_mode: Option<crate::fse::Status>, out: &mut String) -> u8 {
    if !xbox_mode.is_some_and(|status| status.supported) {
        out.push_str("Windows has no Xbox mode on this PC (see `status`); nothing was changed.\n");
        return EXIT_UNAVAILABLE;
    }
    let apps = match target(options) {
        Target::Library(apps) => apps,
        Target::ClueLightOnly => {
            out.push_str(CLUELIGHT_PUBLISHES);
            return 0;
        }
        Target::NoRubylight(profile) => {
            let _ = writeln!(
                out,
                "No installed Rubylight found ({} does not exist); nothing was changed.",
                profile.display()
            );
            return EXIT_FAILED;
        }
    };
    let source = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            let _ = writeln!(out, "Cannot find this program's own file: {error}");
            return EXIT_FAILED;
        }
    };
    match install_into(&apps, &install_dir(options), &source, out) {
        Ok(()) => {
            if options.apps_json.is_none() && cluelight_beside() {
                out.push_str(CLUELIGHT_BESIDE);
            }
            0
        }
        Err(message) => {
            let _ = writeln!(out, "{message}\nNothing in the app library was changed.");
            EXIT_FAILED
        }
    }
}

fn cluelight_beside() -> bool {
    std::env::var_os("PROGRAMDATA")
        .is_some_and(|data| rubylight::cluelight_profile(Path::new(&data)).is_dir())
}

/// Copies `source` into `dir` and points the library's Xbox mode at the copy.
pub fn install_into(
    apps: &Path,
    dir: &Path,
    source: &Path,
    out: &mut String,
) -> Result<(), String> {
    let exe = dir.join(INSTALLED_EXE);
    let bytes = read_library(apps)?;
    // Checked before anything is copied: an entry that is not ours stops everything.
    let (outcome, edited) =
        rubylight::install(&bytes, &exe).map_err(|error| describe(apps, error))?;
    copy_helper(source, &exe)?;
    let _ = writeln!(out, "Helper: {}", exe.display());
    if let Some(edited) = edited {
        let backup = write_library(apps, &bytes, &edited)?;
        let _ = writeln!(out, "Backup: {}", backup.display());
    }
    let _ = writeln!(
        out,
        "{} ({})",
        match outcome {
            Installed::Added => "Added Xbox mode to the app library".to_owned(),
            Installed::Repaired { was } => format!("Repaired Xbox mode; it ran {was}"),
            Installed::AlreadyCorrect =>
                "Xbox mode was already set up; the library is unchanged".to_owned(),
        },
        apps.display()
    );
    out.push_str("Rubylight takes it up at the next app list or launch; it was not restarted.\n");
    Ok(())
}

fn uninstall(options: &Options, out: &mut String) -> u8 {
    // Without a stock Rubylight there is no entry to take out, but a copy may be left.
    let library = match target(options) {
        Target::Library(apps) => Some(apps),
        Target::ClueLightOnly => {
            out.push_str("ClueLight is the host on this PC; its own Xbox mode is left as it is.\n");
            None
        }
        Target::NoRubylight(profile) => {
            let _ = writeln!(out, "No installed Rubylight found ({}).", profile.display());
            None
        }
    };
    match uninstall_from(library.as_deref(), &install_dir(options), out) {
        Ok(()) => 0,
        Err(message) => {
            let _ = writeln!(out, "{message}");
            EXIT_FAILED
        }
    }
}

/// Takes this tool's Xbox mode out of the library (when there is one) and removes its copy.
pub fn uninstall_from(apps: Option<&Path>, dir: &Path, out: &mut String) -> Result<(), String> {
    let exe = dir.join(INSTALLED_EXE);
    if let Some(apps) = apps.filter(|apps| apps.is_file()) {
        let bytes = read_library(apps)?;
        let (outcome, edited) =
            rubylight::uninstall(&bytes, &exe).map_err(|error| describe(apps, error))?;
        match outcome {
            Uninstalled::Removed => {
                let backup = write_library(apps, &bytes, &edited.expect("a removal edits"))?;
                let _ = writeln!(out, "Removed Xbox mode from {}", apps.display());
                let _ = writeln!(out, "Backup: {}", backup.display());
            }
            Uninstalled::NotPresent => {
                let _ = writeln!(out, "{} has no Xbox mode entry.", apps.display());
            }
            Uninstalled::LeftAlone { runs } => {
                let _ = writeln!(
                    out,
                    "Left Xbox mode in {} as it is: it runs {runs}, which this tool did not install.",
                    apps.display()
                );
            }
        }
    }
    remove_helper(&exe, dir, out)
}

fn describe(apps: &Path, error: EditError) -> String {
    format!("{}: {error}", apps.display())
}

fn read_library(apps: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(apps).map_err(|error| {
        format!(
            "Cannot read the app library {}: {error}. Start Rubylight once so that it creates it.",
            apps.display()
        )
    })
}

/// Copies the old file into `backups\` beside it, then replaces the library in one step: a
/// new file in the same folder (so it takes the folder's permissions, as the host's own saves
/// do), renamed over the old one. Returns the backup's path.
fn write_library(apps: &Path, old: &[u8], new: &[u8]) -> Result<PathBuf, String> {
    let folder = apps.parent().ok_or("the app library has no folder")?;
    let name = apps
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "apps.json".into());
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let backups = folder.join("backups");
    // A new file every time: an install and an uninstall in the same second keep both.
    let mut backup = backups.join(format!("{name}.before-clue-xbox-mode-{stamp}"));
    std::fs::create_dir_all(&backups)
        .and_then(|()| {
            let mut n = 1;
            loop {
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&backup)
                {
                    Ok(mut file) => break std::io::Write::write_all(&mut file, old),
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                        backup = backups.join(format!("{name}.before-clue-xbox-mode-{stamp}-{n}"));
                        n += 1;
                    }
                    Err(error) => break Err(error),
                }
            }
        })
        .map_err(|error| {
            format!(
                "Cannot back up {} to {}: {error}",
                apps.display(),
                backup.display()
            )
        })?;
    let temporary = folder.join(format!(".{name}.clue-xbox-mode-{}.tmp", std::process::id()));
    std::fs::write(&temporary, new)
        .and_then(|()| std::fs::rename(&temporary, apps))
        .map_err(|error| {
            let _ = std::fs::remove_file(&temporary);
            format!("Cannot write {}: {error}", apps.display())
        })?;
    Ok(backup)
}

fn copy_helper(source: &Path, exe: &Path) -> Result<(), String> {
    if rubylight::same_path(source, exe) {
        return Ok(());
    }
    let dir = exe.parent().expect("the helper has a folder");
    std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::copy(source, exe).map(drop))
        .map_err(|error| {
            format!(
                "Cannot copy the helper to {}: {error}. If a stream is in Xbox mode now, end it and try again.",
                exe.display()
            )
        })
}

fn remove_helper(exe: &Path, dir: &Path, out: &mut String) -> Result<(), String> {
    if !exe.exists() {
        let _ = writeln!(out, "No helper at {}.", exe.display());
        return Ok(());
    }
    match std::fs::remove_file(exe) {
        Ok(()) => {
            // Only if nothing else was put in it.
            let _ = std::fs::remove_dir(dir);
            let _ = writeln!(out, "Removed {}", exe.display());
            Ok(())
        }
        // This program runs from the copy, or a stream uses it: gone at the next restart.
        Err(_) if elevation::delete_at_restart(exe) => {
            let _ = elevation::delete_at_restart(dir);
            let _ = writeln!(
                out,
                "{} is in use; Windows removes it at the next restart.",
                exe.display()
            );
            Ok(())
        }
        Err(error) => Err(format!("Cannot remove {}: {error}", exe.display())),
    }
}

mod elevation {
    use super::{Action, Options, EXIT_FAILED};
    use std::ffi::{OsStr, OsString};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, WaitForSingleObject, INFINITE,
    };
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain(Some(0)).collect()
    }

    pub fn is_elevated() -> bool {
        // SAFETY: the token handle is closed below; the buffer is a TOKEN_ELEVATION of the size given.
        unsafe {
            let mut token: HANDLE = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return false;
            }
            let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
            let mut size = 0;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                (&mut elevation as *mut TOKEN_ELEVATION).cast(),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut size,
            );
            CloseHandle(token);
            ok != 0 && elevation.TokenIsElevated != 0
        }
    }

    /// One argument as Windows' command-line parsing reads it back.
    pub(super) fn quote(arg: &OsStr) -> OsString {
        let text = arg.to_string_lossy();
        if !text.is_empty() && !text.contains([' ', '\t', '"']) {
            return arg.to_owned();
        }
        let mut quoted = String::from('"');
        let mut slashes = 0;
        for c in text.chars() {
            match c {
                '\\' => slashes += 1,
                '"' => {
                    quoted.push_str(&"\\".repeat(slashes * 2 + 1));
                    quoted.push('"');
                    slashes = 0;
                }
                _ => {
                    quoted.push_str(&"\\".repeat(slashes));
                    quoted.push(c);
                    slashes = 0;
                }
            }
        }
        quoted.push_str(&"\\".repeat(slashes * 2));
        quoted.push('"');
        quoted.into()
    }

    /// Starts this program again as an administrator with the same command and prints its report.
    pub fn run_elevated(action: Action, options: &Options) -> u8 {
        let report = std::env::temp_dir().join(format!(
            "clue-xbox-mode-{}-{}.txt",
            action.command(),
            std::process::id()
        ));
        let _ = std::fs::remove_file(&report);
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => {
                eprintln!("Cannot find this program's own file: {error}");
                return EXIT_FAILED;
            }
        };
        let mut args: Vec<OsString> = vec![action.command().into()];
        args.extend(options.to_args());
        args.push("--report".into());
        args.push(report.clone().into_os_string());
        let mut parameters = OsString::new();
        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                parameters.push(" ");
            }
            parameters.push(quote(arg));
        }
        println!(
            "{} needs an administrator; Windows asks for one now.",
            action.command()
        );
        let verb = wide(OsStr::new("runas"));
        let file = wide(exe.as_os_str());
        let parameters = wide(&parameters);
        // SAFETY: every string is NUL-terminated and outlives the call; the process handle
        // returned is waited on and closed.
        let code = unsafe {
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
            info.lpVerb = verb.as_ptr();
            info.lpFile = file.as_ptr();
            info.lpParameters = parameters.as_ptr();
            info.nShow = SW_HIDE;
            if ShellExecuteExW(&mut info) == 0 {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() == Some(ERROR_CANCELLED as i32) {
                    eprintln!("The administrator prompt was declined; nothing was changed.");
                } else {
                    eprintln!("Cannot start as an administrator: {error}");
                }
                return EXIT_FAILED;
            }
            WaitForSingleObject(info.hProcess, INFINITE);
            let mut code = u32::from(EXIT_FAILED);
            GetExitCodeProcess(info.hProcess, &mut code);
            CloseHandle(info.hProcess);
            code
        };
        match std::fs::read_to_string(&report) {
            Ok(text) => {
                let _ = std::fs::remove_file(&report);
                // The first line repeats the exit code; the rest is the report.
                let body = text.split_once('\n').map_or("", |(_, body)| body);
                print!("{body}");
            }
            Err(_) => eprintln!("The administrator run ended (code {code}) without a report."),
        }
        u8::try_from(code).unwrap_or(EXIT_FAILED)
    }

    /// Asks Windows to delete `path` (a file, or an empty folder) at the next restart.
    pub fn delete_at_restart(path: &Path) -> bool {
        let name = wide(path.as_os_str());
        // SAFETY: a NUL-terminated path; a null new name means delete.
        unsafe { MoveFileExW(name.as_ptr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT) != 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("clue-xbox-mode-test-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const BROKEN: &str = r#"{
  "apps": [
    {
      "name": "Desktop",
      "uuid": "7fffffe4-0000-4000-8000-00000000c1e0"
    },
    {
      "cmd": "",
      "name": "Xbox mode",
      "prep-cmd": [
        {
          "do": "\"C:\\ClueHost\\cluehost-xbox-mode.exe\" enter",
          "elevated": false,
          "undo": "\"C:\\ClueHost\\cluehost-xbox-mode.exe\" exit"
        }
      ],
      "uuid": "7fffffe7-0000-4000-8000-00000000c1e0"
    }
  ],
  "env": {}
}"#;

    #[test]
    fn install_then_uninstall_on_disk() {
        let temp = TempDir::new("roundtrip");
        let apps = temp.0.join("config").join("apps.json");
        std::fs::create_dir_all(apps.parent().unwrap()).unwrap();
        std::fs::write(&apps, BROKEN).unwrap();
        let source = temp.0.join("download").join("cluelight-xbox-mode.exe");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, b"helper").unwrap();
        let dir = temp.0.join("Clue Xbox Mode");

        let mut out = String::new();
        install_into(&apps, &dir, &source, &mut out).unwrap();
        assert!(out.contains("Repaired"), "{out}");
        assert_eq!(std::fs::read(dir.join(INSTALLED_EXE)).unwrap(), b"helper");
        let library: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&apps).unwrap()).unwrap();
        let command = &library["apps"][1]["prep-cmd"][0];
        assert_eq!(
            command["do"],
            serde_json::json!(format!("\"{}\" enter", dir.join(INSTALLED_EXE).display()))
        );
        let backups: Vec<_> = std::fs::read_dir(apps.parent().unwrap().join("backups"))
            .unwrap()
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(
            std::fs::read(backups[0].as_ref().unwrap().path()).unwrap(),
            BROKEN.as_bytes()
        );
        // No temporary file is left beside the library.
        assert_eq!(
            std::fs::read_dir(apps.parent().unwrap()).unwrap().count(),
            2
        );

        let installed = std::fs::read(&apps).unwrap();
        let mut again = String::new();
        install_into(&apps, &dir, &source, &mut again).unwrap();
        assert!(again.contains("already set up"), "{again}");
        assert_eq!(std::fs::read(&apps).unwrap(), installed);

        let mut out = String::new();
        uninstall_from(Some(&apps), &dir, &mut out).unwrap();
        assert!(out.contains("Removed Xbox mode"), "{out}");
        // The install's backup and the uninstall's are both kept.
        assert_eq!(
            std::fs::read_dir(apps.parent().unwrap().join("backups"))
                .unwrap()
                .count(),
            2
        );
        assert!(!dir.exists());
        let library: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&apps).unwrap()).unwrap();
        assert_eq!(library["apps"].as_array().unwrap().len(), 1);
        assert_eq!(library["apps"][0]["name"], "Desktop");
    }

    #[test]
    fn a_refused_library_copies_nothing() {
        let temp = TempDir::new("refused");
        let apps = temp.0.join("apps.json");
        std::fs::write(&apps, "{ not json").unwrap();
        let source = temp.0.join("source.exe");
        std::fs::write(&source, b"helper").unwrap();
        let dir = temp.0.join("Clue Xbox Mode");
        let error = install_into(&apps, &dir, &source, &mut String::new()).unwrap_err();
        assert!(error.contains("cannot be read"), "{error}");
        assert!(!dir.exists());
        assert_eq!(std::fs::read(&apps).unwrap(), b"{ not json");
    }

    #[test]
    fn uninstall_leaves_cluelights_entry_and_file() {
        let temp = TempDir::new("cluelight");
        let apps = temp.0.join("apps.json");
        let cluelight = BROKEN.replace(
            r"C:\\ClueHost\\cluehost-xbox-mode.exe",
            r"C:\\Program Files\\ClueLight\\cluelight-xbox-mode.exe",
        );
        std::fs::write(&apps, &cluelight).unwrap();
        let mut out = String::new();
        uninstall_from(Some(&apps), &temp.0.join("Clue Xbox Mode"), &mut out).unwrap();
        assert!(out.contains("did not install"), "{out}");
        assert_eq!(std::fs::read_to_string(&apps).unwrap(), cluelight);
    }

    #[test]
    fn the_host_is_found_by_its_profile() {
        let temp = TempDir::new("profiles");
        let data = &temp.0;
        assert!(matches!(target_in(data), Target::NoRubylight(_)));
        std::fs::create_dir_all(data.join(r"ClueLight\config")).unwrap();
        assert!(matches!(target_in(data), Target::ClueLightOnly));
        let profile = data.join(r"Butterpollo\config");
        std::fs::create_dir_all(&profile).unwrap();
        assert!(
            matches!(target_in(data), Target::Library(apps) if apps == profile.join("apps.json"))
        );
        std::fs::write(profile.join("sunshine.conf"), "file_apps = games.json\n").unwrap();
        assert!(
            matches!(target_in(data), Target::Library(apps) if apps == profile.join("games.json"))
        );
    }

    #[test]
    fn options_parse() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(Options::parse(&[]).unwrap(), Options::default());
        let options =
            Options::parse(&args(&["--apps-json", "a.json", "--install-dir", "d"])).unwrap();
        assert_eq!(options.apps_json, Some(PathBuf::from("a.json")));
        assert!(!options.needs_administrator());
        assert!(Options::parse(&args(&["--apps-json"])).is_err());
        assert!(Options::parse(&args(&["--force"])).is_err());
    }

    #[test]
    fn arguments_are_quoted_for_the_elevated_run() {
        let quote = |s: &str| elevation::quote(OsStr::new(s)).into_string().unwrap();
        assert_eq!(quote("install-rubylight"), "install-rubylight");
        assert_eq!(
            quote(r"C:\Users\A B\Temp\r.txt"),
            r#""C:\Users\A B\Temp\r.txt""#
        );
        assert_eq!(quote(r"C:\dir with space\"), r#""C:\dir with space\\""#);
        assert_eq!(quote(""), r#""""#);
    }
}
