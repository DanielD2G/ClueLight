//! Switches Windows into and out of its Xbox mode (the "full screen experience") for ClueLight's
//! Xbox mode launch mode. The host runs `enter` as the last preparation of the session and `exit`
//! when the session ends, both as the user that owns the desktop. When the host starts it runs
//! `recover`, for the session whose `exit` never ran because the host died.
//!
//! Leaving the mode makes Windows minimize every window and leaves the Xbox app open, so `enter`
//! saves the desktop and `exit` puts it back.

// No console: the host starts its commands with a new one, which would show up on the stream.
#![windows_subsystem = "windows"]

mod desktop;
mod fse;
mod install;
mod rubylight;
mod state;

use fse::{Fse, SetError, Status};
use state::State;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

const USAGE: &str = "Usage: cluelight-xbox-mode <command>

Commands:
  status   Print what Windows says about its Xbox mode, as JSON
  enter    Save the open windows and switch Windows to Xbox mode
  exit     Leave Xbox mode and put the saved windows back
  recover  Undo an Xbox mode session that never ended; does nothing otherwise
  install-rubylight    Add Xbox mode to a stock Rubylight host (asks for an administrator)
  uninstall-rubylight  Take that Xbox mode and its helper copy out again
  --help   Show this help

Exit codes: 0 done, 1 install or uninstall failed, 2 bad usage, 3 Xbox mode is not available,
4 Windows refused, 5 timed out.";

const EXIT_USAGE: u8 = 2;
const EXIT_UNAVAILABLE: u8 = 3;
const EXIT_REFUSED: u8 = 4;
const EXIT_TIMED_OUT: u8 = 5;

/// Windows answers in about 0.1 s. Longer means it is asking the user to confirm, on a screen
/// that the client does not show until this program returns.
const SWITCH_TIMEOUT: Duration = Duration::from_secs(20);
/// How long Windows may take to report the new mode after accepting the request.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the taskbar may take to come back after leaving the mode.
const SHELL_TIMEOUT: Duration = Duration::from_secs(5);
/// Margin for Windows to finish minimizing the windows once the taskbar is back.
const MINIMIZE_DELAY: Duration = Duration::from_millis(400);
/// How long the windows may take to stay in view once they are put back.
const RESTORE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the Xbox app may take to close before it is ended.
const XBOX_APP_PATIENCE: Duration = Duration::from_secs(2);

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Status,
    Enter,
    Exit,
    Recover,
    Rubylight(install::Action, install::Options),
    Help,
}

fn rubylight_action(command: &str) -> Option<install::Action> {
    [install::Action::Install, install::Action::Uninstall]
        .into_iter()
        .find(|action| action.command() == command)
}

fn parse(args: &[String]) -> Result<Command, String> {
    match args {
        [command] => match command.as_str() {
            "status" => Ok(Command::Status),
            "enter" => Ok(Command::Enter),
            "exit" => Ok(Command::Exit),
            "recover" => Ok(Command::Recover),
            command if rubylight_action(command).is_some() => Ok(Command::Rubylight(
                rubylight_action(command).expect("checked"),
                install::Options::default(),
            )),
            "--help" | "-h" => Ok(Command::Help),
            other => Err(format!("unknown command '{other}'")),
        },
        [command, options @ ..] if rubylight_action(command).is_some() => Ok(Command::Rubylight(
            rubylight_action(command).expect("checked"),
            install::Options::parse(options)?,
        )),
        [] => Err("missing command".to_owned()),
        _ => Err("too many arguments".to_owned()),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Failure {
    code: u8,
    message: String,
}

impl Failure {
    fn new(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl From<SetError> for Failure {
    fn from(error: SetError) -> Self {
        match error {
            SetError::TimedOut => Self::new(
                EXIT_TIMED_OUT,
                "Windows did not answer in time; it may be asking to confirm the switch",
            ),
            // E_ABORT: the user said no to that confirmation.
            SetError::Refused(hresult) => Self::new(
                EXIT_REFUSED,
                format!(
                    "Windows refused to switch (HRESULT 0x{:08X})",
                    hresult as u32
                ),
            ),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum EnterPlan {
    /// Windows is in the mode already. With no saved desktop, the user was in it before the
    /// session, so it must stay on afterwards. With one, a session that never ended left it on:
    /// that desktop is still the one to put back.
    AlreadyActive {
        remember_it_was_on: bool,
    },
    Unavailable(&'static str),
    SaveDesktopAndEnter,
}

fn plan_enter(status: Status, has_saved_desktop: bool) -> EnterPlan {
    if status.active {
        EnterPlan::AlreadyActive {
            remember_it_was_on: !has_saved_desktop,
        }
    } else if !status.supported {
        EnterPlan::Unavailable("Windows does not support Xbox mode on this PC")
    } else if !status.can_set {
        EnterPlan::Unavailable("Windows does not allow entering Xbox mode right now")
    } else {
        EnterPlan::SaveDesktopAndEnter
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ExitPlan {
    leave_mode: bool,
    restore_desktop: bool,
}

fn plan_exit(active: bool, saved: Option<&State>) -> ExitPlan {
    match saved {
        // The user was in Xbox mode before the session: nothing of theirs is undone.
        Some(state) if state.was_active => ExitPlan {
            leave_mode: false,
            restore_desktop: false,
        },
        // The windows are put back even if the user already left the mode by hand.
        Some(_) => ExitPlan {
            leave_mode: active,
            restore_desktop: true,
        },
        None => ExitPlan {
            leave_mode: active,
            restore_desktop: false,
        },
    }
}

/// What `recover` does about the saved desktop of a session, when no session is running.
#[derive(Debug, PartialEq, Eq)]
enum RecoverPlan {
    /// No session left anything behind. A mode that is on is the user's own.
    Nothing,
    /// The session's mode is not on any more, or was the user's to begin with: only its file
    /// is left over. The windows are where the user has put them since.
    ForgetSavedDesktop,
    /// The session's `exit` never ran and Windows is still in the mode it entered.
    LeaveModeAndRestore,
}

fn plan_recover(active: bool, saved: Option<&State>) -> RecoverPlan {
    match saved {
        None => RecoverPlan::Nothing,
        Some(state) if active && !state.was_active => RecoverPlan::LeaveModeAndRestore,
        Some(_) => RecoverPlan::ForgetSavedDesktop,
    }
}

fn wait_until(timeout: Duration, done: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn status(fse: Option<&Fse>) {
    let status = fse.map(Fse::status);
    println!(
        "{}",
        serde_json::json!({
            "available": status.is_some(),
            "supported": status.is_some_and(|s| s.supported),
            "can_set": status.is_some_and(|s| s.can_set),
            "active": status.is_some_and(|s| s.active),
        })
    );
}

fn enter(fse: Option<&Fse>, store: &Path) -> Result<(), Failure> {
    let fse =
        fse.ok_or_else(|| Failure::new(EXIT_UNAVAILABLE, "this Windows version has no Xbox mode"))?;
    match plan_enter(fse.status(), state::load(store).is_some()) {
        EnterPlan::AlreadyActive { remember_it_was_on } => {
            if remember_it_was_on {
                let state = State {
                    was_active: true,
                    ..State::default()
                };
                save(store, &state)?;
            }
            println!("Windows is already in Xbox mode");
            Ok(())
        }
        EnterPlan::Unavailable(reason) => Err(Failure::new(EXIT_UNAVAILABLE, reason)),
        EnterPlan::SaveDesktopAndEnter => {
            let desktop = desktop::snapshot();
            let state = State {
                was_active: false,
                xbox_app_was_running: desktop.xbox_app_running,
                foreground: desktop.foreground,
                windows: desktop.windows,
            };
            // Saved first: if this program dies while switching, `exit` still finds the desktop.
            save(store, &state)?;
            let entered = fse
                .set(true, SWITCH_TIMEOUT)
                .map_err(Failure::from)
                .and_then(|()| {
                    if wait_until(SETTLE_TIMEOUT, || fse.active()) {
                        Ok(())
                    } else {
                        Err(Failure::new(
                            EXIT_REFUSED,
                            "Windows accepted the switch but did not enter Xbox mode",
                        ))
                    }
                });
            if let Err(failure) = entered {
                // The host does not run `exit` for a preparation that failed.
                state::remove(store);
                return Err(failure);
            }
            println!(
                "Windows is in Xbox mode ({} windows saved)",
                state.windows.len()
            );
            Ok(())
        }
    }
}

fn exit(fse: Option<&Fse>, store: &Path) -> Result<(), Failure> {
    let saved = state::load(store);
    let plan = plan_exit(fse.is_some_and(Fse::active), saved.as_ref());
    if let (true, Some(fse)) = (plan.leave_mode, fse) {
        // On a failure Windows is still in the mode: the saved desktop stays for the next `exit`.
        fse.set(false, SWITCH_TIMEOUT)?;
        if !wait_until(SETTLE_TIMEOUT, || !fse.active()) {
            return Err(Failure::new(
                EXIT_REFUSED,
                "Windows accepted the switch but stayed in Xbox mode",
            ));
        }
    }
    if let (true, Some(state)) = (plan.restore_desktop, &saved) {
        if plan.leave_mode {
            desktop::wait_for_shell(SHELL_TIMEOUT);
            std::thread::sleep(MINIMIZE_DELAY);
        }
        // Windows can minimize the windows after this point, or keep one hidden although it is
        // back: they are put back again until they stay in view.
        let deadline = Instant::now() + RESTORE_TIMEOUT;
        let restored = loop {
            let restored = desktop::restore(&state.windows, state.foreground);
            std::thread::sleep(MINIMIZE_DELAY);
            if !desktop::any_out_of_view(&state.windows, &restored) || Instant::now() >= deadline {
                break restored.len();
            }
        };
        if !state.xbox_app_was_running {
            desktop::close_xbox_app(XBOX_APP_PATIENCE);
        }
        println!("Windows left Xbox mode ({restored} windows put back)");
    } else if plan.leave_mode {
        println!("Windows left Xbox mode");
    } else {
        println!("Xbox mode was left as it was");
    }
    state::remove(store);
    Ok(())
}

fn recover(fse: Option<&Fse>, store: &Path) -> Result<(), Failure> {
    let saved = state::load(store);
    match plan_recover(fse.is_some_and(Fse::active), saved.as_ref()) {
        RecoverPlan::Nothing => {
            println!("No Xbox mode session to recover");
            Ok(())
        }
        RecoverPlan::ForgetSavedDesktop => {
            state::remove(store);
            println!("Nothing to undo; the leftover saved desktop was dropped");
            Ok(())
        }
        RecoverPlan::LeaveModeAndRestore => exit(fse, store),
    }
}

fn save(store: &Path, state: &State) -> Result<(), Failure> {
    state::save(store, state).map_err(|error| {
        Failure::new(
            EXIT_REFUSED,
            format!("could not write {}: {error}", store.display()),
        )
    })
}

/// A program without a console prints nowhere when it is run by hand from a terminal; the host
/// and pipes pass their own output, which is kept.
fn print_to_the_parent_terminal() {
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows_sys::Win32::System::Console::{
        AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
        STD_OUTPUT_HANDLE,
    };
    // SAFETY: console and handle calls with a NUL-terminated name; the console handle is kept
    // open for the process lifetime on purpose.
    unsafe {
        let output = GetStdHandle(STD_OUTPUT_HANDLE);
        if !output.is_null() && output != INVALID_HANDLE_VALUE {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return;
        }
        let name: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
        let console = CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if console != INVALID_HANDLE_VALUE {
            SetStdHandle(STD_OUTPUT_HANDLE, console);
            SetStdHandle(STD_ERROR_HANDLE, console);
        }
    }
}

fn main() -> ExitCode {
    print_to_the_parent_terminal();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match parse(&args) {
        Ok(Command::Help) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(command) => command,
        Err(message) => {
            eprintln!("cluelight-xbox-mode: {message}\n\n{USAGE}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    desktop::use_real_pixels();
    let fse = Fse::load();
    let store = state::default_path();
    if let Command::Rubylight(action, options) = &command {
        let context = install::Context {
            xbox_mode: fse.as_ref().map(Fse::status),
            saved_session: state::load(&store).is_some(),
        };
        return ExitCode::from(install::run(*action, options, context));
    }
    let result = match command {
        Command::Status => {
            status(fse.as_ref());
            Ok(())
        }
        Command::Enter => enter(fse.as_ref(), &store),
        Command::Exit => exit(fse.as_ref(), &store),
        Command::Recover => recover(fse.as_ref(), &store),
        Command::Help | Command::Rubylight(..) => Ok(()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            eprintln!("cluelight-xbox-mode: {}", failure.message);
            ExitCode::from(failure.code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    const READY: Status = Status {
        supported: true,
        can_set: true,
        active: false,
    };

    #[test]
    fn commands_are_parsed() {
        assert_eq!(parse(&args(&["status"])), Ok(Command::Status));
        assert_eq!(parse(&args(&["enter"])), Ok(Command::Enter));
        assert_eq!(parse(&args(&["exit"])), Ok(Command::Exit));
        assert_eq!(parse(&args(&["recover"])), Ok(Command::Recover));
        assert_eq!(parse(&args(&["--help"])), Ok(Command::Help));
        assert!(parse(&args(&[])).is_err());
        assert!(parse(&args(&["toggle"])).is_err());
        assert!(parse(&args(&["enter", "now"])).is_err());
        assert_eq!(
            parse(&args(&["install-rubylight"])),
            Ok(Command::Rubylight(
                install::Action::Install,
                install::Options::default()
            ))
        );
        assert!(matches!(
            parse(&args(&["uninstall-rubylight", "--apps-json", "a.json", "--install-dir", "d"])),
            Ok(Command::Rubylight(install::Action::Uninstall, options))
                if options.apps_json.is_some() && options.install_dir.is_some()
        ));
        assert!(parse(&args(&["install-rubylight", "--bogus"])).is_err());
        assert!(parse(&args(&["status", "--apps-json", "a.json"])).is_err());
    }

    #[test]
    fn enter_saves_the_desktop_when_windows_is_ready() {
        assert_eq!(plan_enter(READY, false), EnterPlan::SaveDesktopAndEnter);
        // A saved desktop from a session whose mode the user already left by hand is replaced.
        assert_eq!(plan_enter(READY, true), EnterPlan::SaveDesktopAndEnter);
    }

    #[test]
    fn enter_fails_when_windows_cannot_do_it() {
        let unsupported = Status {
            supported: false,
            ..READY
        };
        let locked = Status {
            can_set: false,
            ..READY
        };
        assert!(matches!(
            plan_enter(unsupported, false),
            EnterPlan::Unavailable(_)
        ));
        assert!(matches!(
            plan_enter(locked, false),
            EnterPlan::Unavailable(_)
        ));
    }

    #[test]
    fn enter_remembers_that_the_user_was_already_in_xbox_mode() {
        let active = Status {
            active: true,
            ..READY
        };
        assert_eq!(
            plan_enter(active, false),
            EnterPlan::AlreadyActive {
                remember_it_was_on: true
            }
        );
        // A session that never ended left the mode on: its saved desktop is kept for `exit`.
        assert_eq!(
            plan_enter(active, true),
            EnterPlan::AlreadyActive {
                remember_it_was_on: false
            }
        );
    }

    #[test]
    fn exit_leaves_the_mode_and_restores_the_desktop_it_saved() {
        let saved = State::default();
        assert_eq!(
            plan_exit(true, Some(&saved)),
            ExitPlan {
                leave_mode: true,
                restore_desktop: true
            }
        );
        // The user left the mode by hand during the session: the windows still come back.
        assert_eq!(
            plan_exit(false, Some(&saved)),
            ExitPlan {
                leave_mode: false,
                restore_desktop: true
            }
        );
    }

    #[test]
    fn exit_keeps_the_mode_the_user_was_in_before_the_session() {
        let was_on = State {
            was_active: true,
            ..State::default()
        };
        assert_eq!(
            plan_exit(true, Some(&was_on)),
            ExitPlan {
                leave_mode: false,
                restore_desktop: false
            }
        );
    }

    #[test]
    fn exit_without_a_saved_desktop_only_leaves_the_mode() {
        assert_eq!(
            plan_exit(true, None),
            ExitPlan {
                leave_mode: true,
                restore_desktop: false
            }
        );
        assert_eq!(
            plan_exit(false, None),
            ExitPlan {
                leave_mode: false,
                restore_desktop: false
            }
        );
    }

    #[test]
    fn recover_undoes_a_session_that_never_ended() {
        let saved = State::default();
        assert_eq!(
            plan_recover(true, Some(&saved)),
            RecoverPlan::LeaveModeAndRestore
        );
    }

    #[test]
    fn recover_never_touches_a_mode_the_user_entered() {
        // No session left a file: the mode that is on is the user's own.
        assert_eq!(plan_recover(true, None), RecoverPlan::Nothing);
        assert_eq!(plan_recover(false, None), RecoverPlan::Nothing);
        // The user was in the mode before the session that never ended.
        let was_on = State {
            was_active: true,
            ..State::default()
        };
        assert_eq!(
            plan_recover(true, Some(&was_on)),
            RecoverPlan::ForgetSavedDesktop
        );
    }

    #[test]
    fn recover_drops_a_saved_desktop_whose_mode_is_already_off() {
        // The user left the mode by hand, or the PC restarted: the windows are not moved again.
        assert_eq!(
            plan_recover(false, Some(&State::default())),
            RecoverPlan::ForgetSavedDesktop
        );
    }

    #[test]
    fn failures_carry_their_exit_code() {
        assert_eq!(Failure::from(SetError::TimedOut).code, EXIT_TIMED_OUT);
        let refused = Failure::from(SetError::Refused(0x80004004u32 as i32));
        assert_eq!(refused.code, EXIT_REFUSED);
        assert!(refused.message.contains("0x80004004"));
    }
}
