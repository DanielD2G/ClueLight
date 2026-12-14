//! `install-rubylight` and `uninstall-rubylight`: add Xbox mode to a stock Rubylight's app
//! library, running a copy of this program in a folder of its own, and take it out again.
//!
//! The copy lives in `%ProgramFiles%\Clue Xbox Mode`, a folder no installer or uninstaller of
//! Rubylight, ClueLight or the C++ ClueHost owns, so removing one of them cannot take the helper
//! away from the entry (as the C++ ClueHost's uninstall did on 2026-12-12).
//!
//! Each command first works out, as the user who ran it, what it would do: Windows answers
//! whether it has Xbox mode for that user, and a refusal or "nothing to do" ends there, with no
//! administrator prompt. Only real work starts this program again elevated (a UAC prompt); that
//! run checks everything again, does it, and hands its report back. The host is never stopped
//! or restarted: it reads the library again at the next app list or launch.

use crate::rubylight::{self, EditError, Installed, Uninstalled};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// The folder under `%ProgramFiles%` that holds this tool's copy, and nothing else.
pub const INSTALL_FOLDER: &str = "Clue Xbox Mode";
pub const INSTALLED_EXE: &str = "clue-xbox-mode.exe";

pub const EXIT_FAILED: u8 = 1;
const EXIT_UNAVAILABLE: u8 = 3;

/// Stock Rubylight's and ClueLight's entries under
/// `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall`: each one's setup writes it with
/// `InstallLocation` and its uninstall deletes it (`rust/setup/src/install/staging.rs`,
/// `uninstall.rs`, `cluelight_identity.rs`). Rubylight's uninstall keeps the profile folder, so
/// the folder alone does not say that Rubylight is installed.
const RUBYLIGHT_UNINSTALL_KEY: &str = "Butterpollo";
const CLUELIGHT_UNINSTALL_KEY: &str = "ClueLight";
/// The host program an installed Rubylight has in its folder.
const HOST_EXE: &str = "butterpollo.exe";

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
            // Absolute here, so that the elevated run, which starts elsewhere, means the same.
            let path =
                std::path::absolute(value).map_err(|error| format!("{arg} {value}: {error}"))?;
            *slot = Some(path);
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

/// What Windows says about its Xbox mode for the user running this program, and whether a
/// session's saved desktop is waiting for its `exit` (`state.rs`).
#[derive(Clone, Copy, Debug)]
pub struct Context {
    pub xbox_mode: Option<crate::fse::Status>,
    pub saved_session: bool,
}

/// Runs the command and returns the exit code; everything it has to say is printed.
pub fn run(action: Action, options: &Options, context: Context) -> u8 {
    let elevated_run = options.report.is_some();
    let mut out = String::new();
    let code = match prepare(action, options, context, elevated_run, &mut out) {
        Err(code) => code,
        Ok(plan) => {
            if !elevated_run && options.needs_administrator() && !elevation::is_elevated() {
                print!("{out}");
                return elevation::run_elevated(action, options);
            }
            match execute(&plan, &mut out) {
                Ok(()) => 0,
                Err(message) => {
                    let _ = writeln!(out, "{message}");
                    EXIT_FAILED
                }
            }
        }
    };
    match &options.report {
        Some(path) => elevation::write_report(path, code, &out),
        None => print!("{out}"),
    }
    code
}

/// Work that needs doing, as worked out before any change.
struct Plan {
    action: Action,
    apps: Option<PathBuf>,
    exe: PathBuf,
    source: PathBuf,
    /// Whether `apps` is the PC's own library (not one named with `--apps-json`).
    real_library: bool,
}

/// The library to change, or why there is none.
#[derive(Debug, PartialEq, Eq)]
enum Target {
    Library(PathBuf),
    /// ClueLight is this PC's host and publishes Xbox mode itself.
    ClueLightOnly,
    NoRubylight,
    /// Rubylight is installed but has not made its profile yet.
    NoProfile(PathBuf),
}

/// Which host this PC has, from what each one's setup registers.
fn decide(rubylight_installed: bool, cluelight_installed: bool, profile: &Path) -> Target {
    match (rubylight_installed, cluelight_installed) {
        (false, true) => Target::ClueLightOnly,
        (false, false) => Target::NoRubylight,
        (true, _) if !profile.is_dir() => Target::NoProfile(profile.to_owned()),
        (true, _) => {
            let config = std::fs::read(rubylight::config_file(profile)).ok();
            Target::Library(rubylight::apps_path(profile, config.as_deref()))
        }
    }
}

fn target(options: &Options) -> Target {
    if let Some(path) = &options.apps_json {
        return Target::Library(path.clone());
    }
    let profile = rubylight::rubylight_profile(&windows::program_data());
    decide(
        windows::installed_at(RUBYLIGHT_UNINSTALL_KEY)
            .is_some_and(|folder| folder.join(HOST_EXE).is_file()),
        windows::installed_at(CLUELIGHT_UNINSTALL_KEY).is_some(),
        &profile,
    )
}

fn install_dir(options: &Options) -> PathBuf {
    options
        .install_dir
        .clone()
        .unwrap_or_else(|| windows::program_files().join(INSTALL_FOLDER))
}

/// Uninstalling now would take away the program a running session's `undo` needs: a session
/// saved its desktop and Windows is still in Xbox mode.
fn session_in_progress(saved_session: bool, xbox_mode_active: bool) -> bool {
    saved_session && xbox_mode_active
}

const CLUELIGHT_PUBLISHES: &str =
    "ClueLight is the host on this PC and publishes Xbox mode itself; nothing was changed.\n";
const CLUELIGHT_BESIDE: &str = "Note: ClueLight is installed too and publishes its own Xbox mode; this changes only stock Rubylight.\n";

/// Every check that needs no rights. `Err` is the exit code of a refusal or of "nothing to do",
/// already explained in `out`.
fn prepare(
    action: Action,
    options: &Options,
    context: Context,
    elevated_run: bool,
    out: &mut String,
) -> Result<Plan, u8> {
    // Windows answers for the user who would enter the mode: the un-elevated run asked it.
    if action == Action::Install
        && !elevated_run
        && !context.xbox_mode.is_some_and(|status| status.supported)
    {
        out.push_str("Windows has no Xbox mode on this PC (see `status`); nothing was changed.\n");
        return Err(EXIT_UNAVAILABLE);
    }
    if action == Action::Uninstall
        && session_in_progress(
            context.saved_session,
            context.xbox_mode.is_some_and(|status| status.active),
        )
    {
        out.push_str("A stream is in Xbox mode now and needs the helper to leave it. End the stream, then run this again; nothing was changed.\n");
        return Err(EXIT_FAILED);
    }
    let apps = match target(options) {
        Target::Library(apps) => Some(apps),
        Target::ClueLightOnly if action == Action::Install => {
            out.push_str(CLUELIGHT_PUBLISHES);
            return Err(0);
        }
        Target::ClueLightOnly => {
            out.push_str("ClueLight is the host on this PC; its own Xbox mode is left as it is.\n");
            None
        }
        Target::NoRubylight if action == Action::Install => {
            out.push_str("Stock Rubylight is not installed on this PC; nothing was changed.\n");
            return Err(EXIT_FAILED);
        }
        Target::NoRubylight => {
            out.push_str("Stock Rubylight is not installed on this PC.\n");
            None
        }
        Target::NoProfile(profile) => {
            let _ = writeln!(
                out,
                "Rubylight has no settings yet ({} is missing). Start Rubylight once, then run this again; nothing was changed.",
                profile.display()
            );
            return Err(EXIT_FAILED);
        }
    };
    let source = std::env::current_exe().map_err(|error| {
        let _ = writeln!(out, "Cannot find this program's own file: {error}");
        EXIT_FAILED
    })?;
    let plan = Plan {
        action,
        apps,
        exe: install_dir(options).join(INSTALLED_EXE),
        source,
        real_library: options.apps_json.is_none(),
    };
    let fail = |out: &mut String, message: String| {
        let _ = writeln!(out, "{message}");
        EXIT_FAILED
    };
    match action {
        Action::Install => {
            let apps = plan.apps.as_deref().expect("install has a library");
            let bytes = read_library(apps).map_err(|message| fail(out, message))?;
            let (outcome, _) = rubylight::install(&bytes, &plan.exe)
                .map_err(|error| fail(out, describe(apps, error)))?;
            if outcome == Installed::AlreadyCorrect && copy_is_current(&plan.source, &plan.exe) {
                let _ = writeln!(
                    out,
                    "Xbox mode is already set up in {}, with the helper {}; nothing was changed.",
                    apps.display(),
                    plan.exe.display()
                );
                return Err(0);
            }
        }
        Action::Uninstall => {
            let removes_entry = match plan.apps.as_deref().filter(|apps| apps.is_file()) {
                Some(apps) => {
                    let bytes = read_library(apps).map_err(|message| fail(out, message))?;
                    let (outcome, _) =
                        rubylight::uninstall(&bytes, &|path| is_ours(path, &plan.exe))
                            .map_err(|error| fail(out, describe(apps, error)))?;
                    outcome == Uninstalled::Removed
                }
                None => false,
            };
            if !removes_entry && !plan.exe.exists() {
                let _ = writeln!(
                    out,
                    "This tool's Xbox mode is not installed (no entry runs {}); nothing was changed.",
                    plan.exe.display()
                );
                return Err(0);
            }
        }
    }
    Ok(plan)
}

fn execute(plan: &Plan, out: &mut String) -> Result<(), String> {
    match plan.action {
        Action::Install => {
            let apps = plan.apps.as_deref().expect("install has a library");
            install_into(apps, &plan.exe, &plan.source, out)?;
            if plan.real_library && windows::installed_at(CLUELIGHT_UNINSTALL_KEY).is_some() {
                out.push_str(CLUELIGHT_BESIDE);
            }
            Ok(())
        }
        Action::Uninstall => uninstall_from(plan.apps.as_deref(), &plan.exe, out),
    }
}

/// Copies `source` to `exe` and points the library's Xbox mode at the copy.
pub fn install_into(
    apps: &Path,
    exe: &Path,
    source: &Path,
    out: &mut String,
) -> Result<(), String> {
    // Checked before anything is copied: an entry that is not ours stops everything.
    let bytes = read_library(apps)?;
    rubylight::install(&bytes, exe).map_err(|error| describe(apps, error))?;
    copy_helper(source, exe)?;
    let _ = writeln!(out, "Helper: {}", exe.display());
    let (outcome, backup) = edit_library(apps, &|bytes| rubylight::install(bytes, exe))?;
    if let Some(backup) = backup {
        let _ = writeln!(out, "Backup: {}", backup.display());
    }
    let _ = writeln!(
        out,
        "{} ({})",
        match outcome {
            Installed::Added => "Added Xbox mode to the app library".to_owned(),
            Installed::Repaired { was } => format!("Repaired Xbox mode; it ran {was}"),
            Installed::Completed =>
                "Xbox mode now closes when its last device disconnects".to_owned(),
            Installed::AlreadyCorrect =>
                "Xbox mode was already set up; the library is unchanged".to_owned(),
        },
        apps.display()
    );
    out.push_str("Rubylight takes it up at the next app list or launch; it was not restarted.\n");
    Ok(())
}

/// Takes this tool's Xbox mode out of the library (when there is one), then removes the copy
/// unless an app that stays still runs it.
pub fn uninstall_from(apps: Option<&Path>, exe: &Path, out: &mut String) -> Result<(), String> {
    let ours = |path: &str| is_ours(path, exe);
    let mut still_used = false;
    if let Some(apps) = apps.filter(|apps| apps.is_file()) {
        let (outcome, backup) = edit_library(apps, &|bytes| rubylight::uninstall(bytes, &ours))?;
        match outcome {
            Uninstalled::Removed => {
                let _ = writeln!(out, "Removed Xbox mode from {}", apps.display());
            }
            Uninstalled::NotPresent => {
                let _ = writeln!(out, "{} has no Xbox mode entry.", apps.display());
            }
            Uninstalled::OtherHelper { runs } => {
                let _ = writeln!(
                    out,
                    "Left Xbox mode in {} as it is: it runs {runs}, which this tool did not install.",
                    apps.display()
                );
            }
            Uninstalled::NotAHelper { why } => {
                let _ = writeln!(out, "Left Xbox mode in {} as it is: {why}.", apps.display());
            }
        }
        if let Some(backup) = backup {
            let _ = writeln!(out, "Backup: {}", backup.display());
        }
        let now = read_library(apps)?;
        still_used =
            rubylight::still_runs_ours(&now, &ours).map_err(|error| describe(apps, error))?;
    }
    if still_used {
        let _ = writeln!(
            out,
            "Kept {}: an app in the library still runs it.",
            exe.display()
        );
        return Ok(());
    }
    remove_helper(exe, out)
}

/// Whether `path`, as written in the library, names the same file as `exe`: by the disk when
/// both exist (8.3 names, junctions, doubled separators, `%ProgramFiles%`), else by spelling.
fn is_ours(path: &str, exe: &Path) -> bool {
    same_file(Path::new(&expand_variables(path)), exe)
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => rubylight::same_path(&a, &b),
        _ => rubylight::same_path(a, b),
    }
}

/// `%NAME%` as the environment has it; an unknown name stays as written. Only for comparing
/// (`is_ours`): nothing this program writes, deletes or runs is a path built from the
/// environment, which the elevated run inherits from its caller.
fn expand_variables(text: &str) -> String {
    let mut result = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        result.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 && std::env::var(&after[..end]).is_ok() => {
                result.push_str(&std::env::var(&after[..end]).expect("checked"));
                rest = &after[end + 1..];
            }
            _ => {
                result.push('%');
                rest = after;
            }
        }
    }
    result.push_str(rest);
    result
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

/// The result of one edit of the library: what it did, and the new bytes if any.
type Edit<T> = Result<(T, Option<Vec<u8>>), EditError>;

/// Applies `edit` to the library as it is right before the write. If the file changes between
/// the read and the replace (the host saved it), the edit is done again on the new file, so
/// the host's save is kept and the backup is of the file actually replaced.
fn edit_library<T>(
    apps: &Path,
    edit: &dyn Fn(&[u8]) -> Edit<T>,
) -> Result<(T, Option<PathBuf>), String> {
    const ATTEMPTS: usize = 3;
    for _ in 0..ATTEMPTS {
        let bytes = read_library(apps)?;
        let (outcome, edited) = edit(&bytes).map_err(|error| describe(apps, error))?;
        let Some(edited) = edited else {
            return Ok((outcome, None));
        };
        let backup = write_backup(apps, &bytes)?;
        let temporary = write_temporary(apps, &edited)?;
        if read_library(apps)? != bytes {
            let _ = std::fs::remove_file(&temporary);
            let _ = std::fs::remove_file(&backup);
            continue;
        }
        if let Err(error) = windows::replace(&temporary, apps) {
            let _ = std::fs::remove_file(&temporary);
            return Err(format!("Cannot write {}: {error}", apps.display()));
        }
        return Ok((outcome, Some(backup)));
    }
    Err(format!(
        "{} kept changing while it was being edited; nothing was changed. Try again.",
        apps.display()
    ))
}

fn file_name(apps: &Path) -> String {
    apps.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "apps.json".into())
}

/// A new file, flushed to disk: `create_new` never opens an existing file or link.
fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// The old library in `backups\` beside it, under a name of its own.
fn write_backup(apps: &Path, old: &[u8]) -> Result<PathBuf, String> {
    let folder = apps.parent().ok_or("the app library has no folder")?;
    let backups = folder.join("backups");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let name = file_name(apps);
    let fail = |error: std::io::Error| {
        format!(
            "Cannot back up {} to {}: {error}",
            apps.display(),
            backups.display()
        )
    };
    std::fs::create_dir_all(&backups).map_err(fail)?;
    let mut n = 0;
    loop {
        let backup = backups.join(match n {
            0 => format!("{name}.before-clue-xbox-mode-{stamp}"),
            n => format!("{name}.before-clue-xbox-mode-{stamp}-{n}"),
        });
        match write_new(&backup, old) {
            Ok(()) => return Ok(backup),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(error) => return Err(fail(error)),
        }
    }
}

/// The new library beside the old one, so that it takes the folder's permissions as the host's
/// own saves do (`rust/core/src/state/file.rs::write_through`).
fn write_temporary(apps: &Path, new: &[u8]) -> Result<PathBuf, String> {
    let folder = apps.parent().ok_or("the app library has no folder")?;
    let name = file_name(apps);
    let mut n = 0;
    loop {
        let temporary = folder.join(format!(
            ".{name}.clue-xbox-mode-{}-{n}.tmp",
            std::process::id()
        ));
        match write_new(&temporary, new) {
            Ok(()) => return Ok(temporary),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(error) => return Err(format!("Cannot write {}: {error}", apps.display())),
        }
    }
}

/// Whether the copy at `exe` is this program already: the same file, or the same bytes.
fn copy_is_current(source: &Path, exe: &Path) -> bool {
    same_file(source, exe)
        || matches!(
            (std::fs::read(source), std::fs::read(exe)),
            (Ok(a), Ok(b)) if a == b
        )
}

fn copy_helper(source: &Path, exe: &Path) -> Result<(), String> {
    if copy_is_current(source, exe) {
        return Ok(());
    }
    let dir = exe.parent().expect("the helper has a folder");
    std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::copy(source, exe).map(drop))
        .map_err(|error| format!("Cannot copy the helper to {}: {error}", exe.display()))
}

/// Removes the copy and its folder (only if nothing else is in it). A program cannot delete
/// its own file: when this is the copy, a short `cmd` deletes it once this program has exited,
/// as Rubylight's own uninstaller does (`rust/setup/src/uninstall.rs`). Nothing is queued for
/// the next restart, which would delete a copy installed again before it.
fn remove_helper(exe: &Path, out: &mut String) -> Result<(), String> {
    let dir = exe.parent().expect("the helper has a folder");
    if !exe.exists() {
        let _ = writeln!(out, "No helper at {}.", exe.display());
        return Ok(());
    }
    let running_from_it = std::env::current_exe().is_ok_and(|current| same_file(&current, exe));
    if running_from_it {
        windows::delete_after_exit(exe, dir)
            .map_err(|error| format!("Cannot remove {}: {error}", exe.display()))?;
        let _ = writeln!(
            out,
            "{} is removed a few seconds after this program ends.",
            exe.display()
        );
        return Ok(());
    }
    std::fs::remove_file(exe)
        .map_err(|error| format!("Cannot remove {}: {error}", exe.display()))?;
    let _ = std::fs::remove_dir(dir);
    let _ = writeln!(out, "Removed {}", exe.display());
    Ok(())
}

/// What needs the Windows API: folders, the registry, the write-through replace, deleting after
/// exit.
mod windows {
    use std::ffi::{OsStr, OsString};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY,
    };
    use windows_sys::Win32::UI::Shell::{
        FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_System, SHGetKnownFolderPath,
        KF_FLAG_DEFAULT,
    };

    pub fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain(Some(0)).collect()
    }

    fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
        // SAFETY: Windows allocates the string, which is read up to its NUL and freed.
        unsafe {
            let mut path = std::ptr::null_mut();
            let result =
                SHGetKnownFolderPath(id, KF_FLAG_DEFAULT as u32, std::ptr::null_mut(), &mut path);
            let folder = (result >= 0 && !path.is_null()).then(|| {
                let len = (0..).take_while(|&i| *path.add(i) != 0).count();
                PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(path, len)))
            });
            CoTaskMemFree(path as *const _);
            folder
        }
    }

    /// `C:\ProgramData`, from Windows rather than the environment, which the elevated run may
    /// not share.
    pub fn program_data() -> PathBuf {
        known_folder(&FOLDERID_ProgramData).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
    }

    /// `C:\Program Files` (this program is 64-bit).
    pub fn program_files() -> PathBuf {
        known_folder(&FOLDERID_ProgramFiles).unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
    }

    /// The `InstallLocation` of an Apps & features entry of the 64-bit registry, if it has one.
    pub fn installed_at(uninstall_key: &str) -> Option<PathBuf> {
        let key = wide(OsStr::new(&format!(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{uninstall_key}"
        )));
        let value = wide(OsStr::new("InstallLocation"));
        let mut buffer = vec![0u16; 1024];
        let mut size = (buffer.len() * 2) as u32;
        // SAFETY: NUL-terminated names; the buffer's size in bytes is passed.
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
                std::ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if status != 0 {
            return None;
        }
        let len = buffer.iter().position(|&unit| unit == 0).unwrap_or(0);
        let text = OsString::from_wide(&buffer[..len]);
        (!text.is_empty()).then(|| PathBuf::from(text))
    }

    /// Moves `source` over `target` in one step, written through to disk before it returns
    /// (`rust/core/src/update_files.rs::publish`).
    pub fn replace(source: &Path, target: &Path) -> std::io::Result<()> {
        let from = wide(source.as_os_str());
        let to = wide(target.as_os_str());
        // SAFETY: NUL-terminated paths.
        let moved = unsafe {
            MoveFileExW(
                from.as_ptr(),
                to.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if moved == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// `cmd` waits a few seconds, deletes `exe`, then the folder if it is empty.
    pub fn delete_after_exit(exe: &Path, dir: &Path) -> std::io::Result<()> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        // From Windows, not `SystemRoot`: the elevated run inherits the caller's environment.
        let system =
            known_folder(&FOLDERID_System).unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32"));
        let line = format!(
            "ping 127.0.0.1 -n 4 > nul & del /f /q \"{}\" & rd \"{}\"",
            exe.display(),
            dir.display()
        );
        std::process::Command::new(system.join("cmd.exe"))
            .raw_arg(format!("/D /S /C \"{line}\""))
            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
            .spawn()
            .map(drop)
    }
}

mod elevation {
    use super::windows::wide;
    use super::{Action, Options, EXIT_FAILED};
    use std::ffi::{OsStr, OsString};
    use std::path::Path;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, WaitForSingleObject, INFINITE,
    };
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    pub fn is_elevated() -> bool {
        // SAFETY: the token handle is closed below; the buffer is a TOKEN_ELEVATION of the
        // size given.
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

    /// The elevated run's report: a file it creates itself (`create_new`, so never one that is
    /// already there or a link), the exit code on its first line.
    pub fn write_report(path: &Path, code: u8, report: &str) {
        // If this fails, there is no one to tell; the un-elevated run says the report is missing.
        let _ = super::write_new(path, format!("{code}\n{report}").as_bytes());
    }

    /// Starts this program again as an administrator with the same command and prints its report.
    pub fn run_elevated(action: Action, options: &Options) -> u8 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        let report = std::env::temp_dir().join(format!(
            "clue-xbox-mode-{}-{}-{nanos:09}.txt",
            action.command(),
            std::process::id()
        ));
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

    fn backups(apps: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(apps.parent().unwrap().join("backups"))
            .map(|list| list.map(|entry| entry.unwrap().path()).collect())
            .unwrap_or_default()
    }

    fn library_of(apps: &Path) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(apps).unwrap()).unwrap()
    }

    fn setup(name: &str) -> (TempDir, PathBuf, PathBuf, PathBuf) {
        let temp = TempDir::new(name);
        let apps = temp.0.join("config").join("apps.json");
        std::fs::create_dir_all(apps.parent().unwrap()).unwrap();
        std::fs::write(&apps, BROKEN).unwrap();
        let source = temp.0.join("download").join("cluelight-xbox-mode.exe");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, b"helper").unwrap();
        let exe = temp.0.join("Clue Xbox Mode").join(INSTALLED_EXE);
        (temp, apps, source, exe)
    }

    #[test]
    fn install_then_uninstall_on_disk() {
        let (_temp, apps, source, exe) = setup("roundtrip");
        let mut out = String::new();
        install_into(&apps, &exe, &source, &mut out).unwrap();
        assert!(out.contains("Repaired"), "{out}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"helper");
        let xbox = &library_of(&apps)["apps"][1];
        assert_eq!(
            xbox["prep-cmd"][0]["do"],
            serde_json::json!(format!("\"{}\" enter", exe.display()))
        );
        assert_eq!(xbox[rubylight::TERMINATE_ON_PAUSE], serde_json::json!(true));
        let saved = backups(&apps);
        assert_eq!(saved.len(), 1);
        assert_eq!(std::fs::read(&saved[0]).unwrap(), BROKEN.as_bytes());
        // No temporary file is left beside the library.
        assert_eq!(
            std::fs::read_dir(apps.parent().unwrap()).unwrap().count(),
            2
        );

        let installed = std::fs::read(&apps).unwrap();
        let mut again = String::new();
        install_into(&apps, &exe, &source, &mut again).unwrap();
        assert!(again.contains("already set up"), "{again}");
        assert_eq!(std::fs::read(&apps).unwrap(), installed);

        let mut out = String::new();
        uninstall_from(Some(&apps), &exe, &mut out).unwrap();
        assert!(out.contains("Removed Xbox mode"), "{out}");
        // The install's backup and the uninstall's are both kept.
        assert_eq!(backups(&apps).len(), 2);
        assert!(!exe.exists());
        assert!(!exe.parent().unwrap().exists());
        let library = library_of(&apps);
        assert_eq!(library["apps"].as_array().unwrap().len(), 1);
        assert_eq!(library["apps"][0]["name"], "Desktop");
    }

    #[test]
    fn a_refused_library_copies_nothing() {
        let (_temp, apps, source, exe) = setup("refused");
        std::fs::write(&apps, "{ not json").unwrap();
        let error = install_into(&apps, &exe, &source, &mut String::new()).unwrap_err();
        assert!(error.contains("cannot be read"), "{error}");
        assert!(!exe.parent().unwrap().exists());
        assert_eq!(std::fs::read(&apps).unwrap(), b"{ not json");
    }

    #[test]
    fn uninstall_leaves_cluelights_entry_and_file() {
        let (_temp, apps, _source, exe) = setup("cluelight");
        let cluelight = BROKEN.replace(
            r"C:\\ClueHost\\cluehost-xbox-mode.exe",
            r"C:\\Program Files\\ClueLight\\cluelight-xbox-mode.exe",
        );
        std::fs::write(&apps, &cluelight).unwrap();
        let mut out = String::new();
        uninstall_from(Some(&apps), &exe, &mut out).unwrap();
        assert!(out.contains("did not install"), "{out}");
        assert_eq!(std::fs::read_to_string(&apps).unwrap(), cluelight);
    }

    #[test]
    fn uninstall_keeps_the_copy_an_entry_left_in_place_still_runs() {
        let (_temp, apps, source, exe) = setup("kept");
        install_into(&apps, &exe, &source, &mut String::new()).unwrap();
        // Someone adds a second preparation command and writes our path with a doubled
        // separator: the entry is no longer ours to remove, and it still runs the copy.
        let mut library = library_of(&apps);
        let doubled = exe
            .display()
            .to_string()
            .replace("Clue Xbox Mode\\", "Clue Xbox Mode\\\\");
        library["apps"][1]["prep-cmd"][0]["do"] = serde_json::json!(format!("\"{doubled}\" enter"));
        library["apps"][1]["prep-cmd"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"do": "cmd /c echo", "undo": ""}));
        std::fs::write(&apps, serde_json::to_vec_pretty(&library).unwrap()).unwrap();
        let before = std::fs::read(&apps).unwrap();
        let mut out = String::new();
        uninstall_from(Some(&apps), &exe, &mut out).unwrap();
        assert!(
            out.contains("as it is: the \"Xbox mode\" entry with Xbox mode's UUID has more than one preparation command."),
            "{out}"
        );
        assert!(out.contains("still runs it"), "{out}");
        assert!(exe.exists());
        assert_eq!(std::fs::read(&apps).unwrap(), before);
    }

    #[test]
    fn a_save_between_the_read_and_the_write_is_kept() {
        let (_temp, apps, _source, exe) = setup("lost-update");
        let host_saved = BROKEN.replace("\"Desktop\"", "\"Desktop (renamed by the host)\"");
        let calls = std::cell::Cell::new(0);
        let edit = |bytes: &[u8]| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                // The host saves its library while this edit is being worked out.
                std::fs::write(&apps, &host_saved).unwrap();
            }
            rubylight::install(bytes, &exe)
        };
        let (_, backup) = edit_library(&apps, &edit).unwrap();
        assert_eq!(calls.get(), 2);
        let library = library_of(&apps);
        assert_eq!(library["apps"][0]["name"], "Desktop (renamed by the host)");
        assert_eq!(
            library["apps"][1]["prep-cmd"][0]["undo"],
            serde_json::json!(format!("\"{}\" exit", exe.display()))
        );
        // One backup, of the file that was replaced; the first try's was dropped.
        assert_eq!(
            std::fs::read_to_string(backup.unwrap()).unwrap(),
            host_saved
        );
        assert_eq!(backups(&apps).len(), 1);
    }

    #[test]
    fn the_host_is_found_by_its_setup_not_its_folder() {
        let temp = TempDir::new("profiles");
        let profile = temp.0.join(r"Butterpollo\config");
        // Rubylight's uninstall keeps the profile: a folder alone is not an installation.
        std::fs::create_dir_all(&profile).unwrap();
        assert_eq!(decide(false, true, &profile), Target::ClueLightOnly);
        assert_eq!(decide(false, false, &profile), Target::NoRubylight);
        assert_eq!(
            decide(true, true, &profile),
            Target::Library(profile.join("apps.json"))
        );
        std::fs::write(profile.join("sunshine.conf"), "file_apps = games.json\n").unwrap();
        assert_eq!(
            decide(true, false, &profile),
            Target::Library(profile.join("games.json"))
        );
        let missing = temp.0.join(r"Nowhere\config");
        assert_eq!(
            decide(true, false, &missing),
            Target::NoProfile(missing.clone())
        );
    }

    #[test]
    fn uninstall_waits_for_a_session_in_xbox_mode() {
        assert!(session_in_progress(true, true));
        // The saved desktop of a session whose mode is gone is a leftover (`recover` drops it).
        assert!(!session_in_progress(true, false));
        // The user's own Xbox mode, no session.
        assert!(!session_in_progress(false, true));
        assert!(!session_in_progress(false, false));
    }

    #[test]
    fn files_are_compared_as_windows_names_them() {
        std::env::set_var("CLUE_XBOX_MODE_TEST_DIR", r"C:\Program Files");
        assert_eq!(
            expand_variables(r"%CLUE_XBOX_MODE_TEST_DIR%\Clue Xbox Mode\x.exe"),
            r"C:\Program Files\Clue Xbox Mode\x.exe"
        );
        assert_eq!(
            expand_variables("100% %NOT_SET_ANYWHERE_42%"),
            "100% %NOT_SET_ANYWHERE_42%"
        );
        let (temp, _apps, source, _exe) = setup("same-file");
        let doubled = source
            .display()
            .to_string()
            .replace("download\\", "download\\\\");
        assert!(is_ours(&doubled, &source));
        std::env::set_var("CLUE_XBOX_MODE_TEST_ROOT", &temp.0);
        assert!(is_ours(
            r"%CLUE_XBOX_MODE_TEST_ROOT%\download\CLUELIGHT-XBOX-MODE.EXE",
            &source
        ));
        assert!(!is_ours(
            r"C:\Program Files\ClueLight\cluelight-xbox-mode.exe",
            &source
        ));
    }

    #[test]
    fn options_parse_to_absolute_paths() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(Options::parse(&[]).unwrap(), Options::default());
        let options =
            Options::parse(&args(&["--apps-json", "a.json", "--install-dir", "d"])).unwrap();
        assert_eq!(
            options.apps_json,
            Some(std::env::current_dir().unwrap().join("a.json"))
        );
        assert!(options.install_dir.unwrap().is_absolute());
        assert!(Options::parse(&args(&["--apps-json"])).is_err());
        assert!(Options::parse(&args(&["--force"])).is_err());
    }

    #[test]
    fn the_report_never_opens_an_existing_file() {
        let temp = TempDir::new("report");
        let report = temp.0.join("report.txt");
        std::fs::write(&report, "planted").unwrap();
        elevation::write_report(&report, 0, "done\n");
        assert_eq!(std::fs::read_to_string(&report).unwrap(), "planted");
        let fresh = temp.0.join("fresh.txt");
        elevation::write_report(&fresh, 3, "no\n");
        assert_eq!(std::fs::read_to_string(&fresh).unwrap(), "3\nno\n");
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
