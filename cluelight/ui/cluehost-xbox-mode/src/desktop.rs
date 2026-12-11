//! The user's open windows. Leaving Xbox mode makes Windows minimize every window that was open
//! before it, and leaves the Xbox app open; this module remembers the desktop to put it back.

use crate::state::SavedWindow;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, BOOL, FILETIME, HANDLE, HWND, LPARAM, POINT, RECT, WAIT_TIMEOUT,
};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
    WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GetClassNameW, GetForegroundWindow, GetWindow,
    GetWindowLongW, GetWindowPlacement, GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic,
    IsWindow, IsWindowVisible, PostMessageW, SetForegroundWindow, SetWindowPlacement, SetWindowPos,
    GWL_EXSTYLE, GW_OWNER, HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_SHOWMAXIMIZED,
    SW_SHOWNORMAL, WINDOWPLACEMENT, WM_CLOSE, WS_EX_TOOLWINDOW,
};

const XBOX_APP: &str = "XboxPcApp.exe";
/// The window Windows draws a Store app in. It belongs to ApplicationFrameHost.exe, not to the app.
const APP_FRAME_CLASS: &str = "ApplicationFrameWindow";
/// The app's own window, inside that frame while the app is in view.
const APP_CORE_CLASS: &str = "Windows.UI.Core.CoreWindow";
/// How long Windows may take to show a hidden window once it is the active one.
const SHOW_DELAY: Duration = Duration::from_millis(400);
/// The desktop and the taskbars: Windows brings these back by itself.
const SHELL_CLASSES: [&str; 4] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
];

/// What decides whether a window is one the user had open on the desktop.
#[derive(Clone, Copy, Debug)]
pub struct Candidate<'a> {
    pub visible: bool,
    /// A dialog or tool of another window, which comes back with its owner.
    pub owned: bool,
    pub tool_window: bool,
    /// Hidden by Windows itself: another virtual desktop, a suspended app.
    pub cloaked: bool,
    pub minimized: bool,
    pub titled: bool,
    pub class: &'a str,
}

/// Only windows that were open and in view are put back; a window that was already minimized
/// stays minimized.
pub fn worth_restoring(window: &Candidate) -> bool {
    window.visible
        && !window.owned
        && !window.tool_window
        && !window.cloaked
        && !window.minimized
        && window.titled
        && !SHELL_CLASSES.contains(&window.class)
}

/// The saved windows that still exist, from the one at the back to the one at the front, so that
/// restoring them in this order rebuilds the stacking they had.
pub fn back_to_front<'a>(
    saved: &'a [SavedWindow],
    still_open: impl Fn(&SavedWindow) -> bool + 'a,
) -> impl Iterator<Item = &'a SavedWindow> {
    saved.iter().rev().filter(move |window| still_open(window))
}

pub struct Snapshot {
    pub windows: Vec<SavedWindow>,
    pub foreground: Option<isize>,
    pub xbox_app_running: bool,
}

/// Window coordinates are only comparable between two runs when Windows does not scale them.
pub fn use_real_pixels() {
    // SAFETY: a process-wide setting with no pointers involved.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub fn snapshot() -> Snapshot {
    let mut exe_names = ExeNames::default();
    let mut windows = Vec::new();
    let mut xbox_app_running = false;
    for hwnd in top_level_windows() {
        let pid = process_of(hwnd);
        xbox_app_running |= exe_names.is(pid, XBOX_APP);
        let class = class_of(hwnd);
        let mut placement = empty_placement();
        // SAFETY: plain queries on a window handle; a window that closed meanwhile makes them
        // fail, and then it is skipped.
        let candidate = unsafe {
            if GetWindowPlacement(hwnd, &mut placement) == 0 {
                continue;
            }
            Candidate {
                visible: IsWindowVisible(hwnd) != 0,
                owned: !GetWindow(hwnd, GW_OWNER).is_null(),
                tool_window: GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0,
                cloaked: is_cloaked(hwnd),
                minimized: IsIconic(hwnd) != 0,
                titled: GetWindowTextLengthW(hwnd) > 0,
                class: &class,
            }
        };
        if !worth_restoring(&candidate) {
            continue;
        }
        windows.push(SavedWindow {
            hwnd: hwnd as isize,
            pid,
            started: process_started(pid),
            show: if placement.showCmd == SW_SHOWMAXIMIZED as u32 {
                SW_SHOWMAXIMIZED as u32
            } else {
                SW_SHOWNORMAL as u32
            },
            flags: placement.flags,
            min: [placement.ptMinPosition.x, placement.ptMinPosition.y],
            max: [placement.ptMaxPosition.x, placement.ptMaxPosition.y],
            normal: [
                placement.rcNormalPosition.left,
                placement.rcNormalPosition.top,
                placement.rcNormalPosition.right,
                placement.rcNormalPosition.bottom,
            ],
        });
    }
    // SAFETY: a parameterless query.
    let focused = unsafe { GetForegroundWindow() } as isize;
    Snapshot {
        foreground: windows.iter().any(|w| w.hwnd == focused).then_some(focused),
        windows,
        xbox_app_running,
    }
}

/// Waits until the taskbar is back in view, which is when Windows has finished leaving Xbox mode
/// (and has minimized the windows). Gives up after `timeout`.
pub fn wait_for_shell(timeout: Duration) -> bool {
    let class: Vec<u16> = "Shell_TrayWnd\0".encode_utf16().collect();
    let deadline = Instant::now() + timeout;
    loop {
        // SAFETY: the class name is NUL-terminated; the handle is only queried.
        let back = unsafe {
            let taskbar = FindWindowW(class.as_ptr(), std::ptr::null());
            !taskbar.is_null() && !is_cloaked(taskbar)
        };
        if back || Instant::now() >= deadline {
            return back;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Puts the saved windows back where they were and how they were shown. Returns the ones that
/// Windows let this program put back: it refuses for a program that runs as administrator.
///
/// Windows can keep a window hidden although it is back, when it is put back while Windows is
/// still leaving the mode. Such a window shows once it is made the active one.
pub fn restore(saved: &[SavedWindow], foreground: Option<isize>) -> Vec<isize> {
    let mut restored = Vec::new();
    for window in back_to_front(saved, still_open) {
        let placement = WINDOWPLACEMENT {
            flags: window.flags,
            showCmd: window.show,
            ptMinPosition: POINT {
                x: window.min[0],
                y: window.min[1],
            },
            ptMaxPosition: POINT {
                x: window.max[0],
                y: window.max[1],
            },
            rcNormalPosition: RECT {
                left: window.normal[0],
                top: window.normal[1],
                right: window.normal[2],
                bottom: window.normal[3],
            },
            ..empty_placement()
        };
        let hwnd = window.hwnd as HWND;
        // SAFETY: the handle was just checked to be the same window of the same process.
        unsafe {
            if SetWindowPlacement(hwnd, &placement) == 0 {
                continue;
            }
            SetWindowPos(
                hwnd,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            if is_cloaked(hwnd) {
                SetForegroundWindow(hwnd);
                // Windows shows it a moment later, and not if another window is activated first.
                let deadline = Instant::now() + SHOW_DELAY;
                while is_cloaked(hwnd) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(30));
                }
            }
        }
        restored.push(window.hwnd);
    }
    if let Some(focused) = saved.iter().find(|w| Some(w.hwnd) == foreground) {
        if still_open(focused) {
            // SAFETY: as above. Windows may refuse the focus change; the windows are back anyway.
            unsafe {
                SetForegroundWindow(focused.hwnd as HWND);
            }
        }
    }
    restored
}

/// Whether any of the windows that were put back is out of view: minimized (again) by Windows,
/// or still hidden by it.
pub fn any_out_of_view(saved: &[SavedWindow], restored: &[isize]) -> bool {
    saved
        .iter()
        .filter(|window| restored.contains(&window.hwnd) && still_open(window))
        // SAFETY: plain queries on a live window handle.
        .any(|window| unsafe {
            let hwnd = window.hwnd as HWND;
            IsIconic(hwnd) != 0 || is_cloaked(hwnd)
        })
}

/// Closes the Xbox app that Xbox mode opened as its home.
///
/// While the app is in view, its window sits inside a frame that belongs to another process, and
/// closing that frame closes the app. Windows often minimizes the app as it leaves the mode, and
/// a minimized Store app does not act on the request, so then the app is ended, as Windows itself
/// does with Store apps that are out of view. An app that was asked to close and is still there
/// after `patience` is ended too.
pub fn close_xbox_app(patience: Duration) {
    let mut exe_names = ExeNames::default();
    let mut processes: HashMap<u32, HANDLE> = HashMap::new();
    let mut asked = false;
    for hwnd in top_level_windows() {
        let frame_of = framed_app_window(hwnd);
        let pid = process_of(frame_of.unwrap_or(hwnd));
        if !exe_names.is(pid, XBOX_APP) {
            continue;
        }
        // SAFETY: a process handle that is closed below, and a posted message on a window handle.
        unsafe {
            processes
                .entry(pid)
                .or_insert_with(|| OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid));
            if frame_of.is_some() && IsWindowVisible(hwnd) != 0 {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
                asked = true;
            }
        }
    }
    let deadline = Instant::now() + if asked { patience } else { Duration::ZERO };
    for process in processes.into_values() {
        if process.is_null() {
            continue;
        }
        let wait = deadline.saturating_duration_since(Instant::now());
        // SAFETY: a live process handle, closed here.
        unsafe {
            if WaitForSingleObject(process, wait.as_millis() as u32) == WAIT_TIMEOUT {
                TerminateProcess(process, 0);
            }
            CloseHandle(process);
        }
    }
}

/// The app window inside a Store app frame, when `hwnd` is such a frame with its app in view.
fn framed_app_window(hwnd: HWND) -> Option<HWND> {
    if class_of(hwnd) != APP_FRAME_CLASS {
        return None;
    }
    let class: Vec<u16> = format!("{APP_CORE_CLASS}\0").encode_utf16().collect();
    // SAFETY: the class name is NUL-terminated; the handles are only queried.
    let inner =
        unsafe { FindWindowExW(hwnd, std::ptr::null_mut(), class.as_ptr(), std::ptr::null()) };
    (!inner.is_null()).then_some(inner)
}

fn empty_placement() -> WINDOWPLACEMENT {
    WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        flags: 0,
        showCmd: 0,
        ptMinPosition: POINT { x: 0, y: 0 },
        ptMaxPosition: POINT { x: 0, y: 0 },
        rcNormalPosition: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
    }
}

fn still_open(window: &SavedWindow) -> bool {
    let hwnd = window.hwnd as HWND;
    // SAFETY: IsWindow accepts any value; the process check rules out a reused handle.
    let same_process_id = unsafe { IsWindow(hwnd) != 0 && process_of(hwnd) == window.pid };
    same_process_id && same_process(window.started, process_started(window.pid))
}

/// Whether the process that owns a handle now is the one that owned it when it was saved. A file
/// from before the start time was saved (`None`) is trusted on the process ID alone.
fn same_process(saved: Option<u64>, now: Option<u64>) -> bool {
    saved.is_none() || saved == now
}

/// When a process started, in the 100 ns units Windows counts from 1601. `None` when Windows does
/// not let this program look at that process.
fn process_started(pid: u32) -> Option<u64> {
    let unset = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (unset, unset, unset, unset);
    // SAFETY: the handle is closed before returning; the four out-parameters are valid FILETIMEs.
    let found = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let found =
            GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) != 0;
        CloseHandle(process);
        found
    };
    found.then(|| u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}

fn top_level_windows() -> Vec<HWND> {
    unsafe extern "system" fn collect(hwnd: HWND, list: LPARAM) -> BOOL {
        // SAFETY: `list` is the Vec passed to EnumWindows below, alive for the whole call.
        (*(list as *mut Vec<HWND>)).push(hwnd);
        1
    }
    let mut list: Vec<HWND> = Vec::new();
    // SAFETY: the callback only runs during this call, with a pointer to `list`.
    unsafe {
        EnumWindows(Some(collect), &mut list as *mut Vec<HWND> as LPARAM);
    }
    list
}

fn process_of(hwnd: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: writes one u32.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    pid
}

fn class_of(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: the buffer length is passed along.
    let length = unsafe { GetClassNameW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
    String::from_utf16_lossy(&buffer[..length.max(0) as usize])
}

/// # Safety
/// `hwnd` must be a window handle; a stale one only makes the query fail.
unsafe fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED as u32,
        (&mut cloaked as *mut u32).cast(),
        std::mem::size_of::<u32>() as u32,
    ) == 0
        && cloaked != 0
}

/// Executable names by process, looked up once each.
#[derive(Default)]
struct ExeNames(HashMap<u32, Option<String>>);

impl ExeNames {
    fn is(&mut self, pid: u32, exe: &str) -> bool {
        self.0
            .entry(pid)
            .or_insert_with(|| exe_name(pid))
            .as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case(exe))
    }
}

fn exe_name(pid: u32) -> Option<String> {
    // SAFETY: the handle is closed before returning; the buffer length is passed along.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        let found = QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut length) != 0;
        CloseHandle(process);
        if !found {
            return None;
        }
        let path = String::from_utf16_lossy(&buffer[..length as usize]);
        path.rsplit(['\\', '/']).next().map(str::to_owned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPEN_WINDOW: Candidate = Candidate {
        visible: true,
        owned: false,
        tool_window: false,
        cloaked: false,
        minimized: false,
        titled: true,
        class: "Notepad",
    };

    #[test]
    fn an_open_window_in_view_is_restored() {
        assert!(worth_restoring(&OPEN_WINDOW));
    }

    #[test]
    fn windows_the_user_did_not_have_in_view_are_left_alone() {
        for other in [
            Candidate {
                visible: false,
                ..OPEN_WINDOW
            },
            Candidate {
                owned: true,
                ..OPEN_WINDOW
            },
            Candidate {
                tool_window: true,
                ..OPEN_WINDOW
            },
            Candidate {
                cloaked: true,
                ..OPEN_WINDOW
            },
            Candidate {
                minimized: true,
                ..OPEN_WINDOW
            },
            Candidate {
                titled: false,
                ..OPEN_WINDOW
            },
            Candidate {
                class: "Shell_TrayWnd",
                ..OPEN_WINDOW
            },
            Candidate {
                class: "Progman",
                ..OPEN_WINDOW
            },
        ] {
            assert!(!worth_restoring(&other), "{other:?}");
        }
    }

    fn saved(hwnd: isize) -> SavedWindow {
        SavedWindow {
            hwnd,
            pid: 1,
            started: None,
            show: 1,
            flags: 0,
            min: [0, 0],
            max: [0, 0],
            normal: [0, 0, 100, 100],
        }
    }

    #[test]
    fn windows_come_back_from_the_back_so_the_front_one_ends_on_top() {
        let front_to_back = [saved(1), saved(2), saved(3)];
        let order: Vec<isize> = back_to_front(&front_to_back, |_| true)
            .map(|w| w.hwnd)
            .collect();
        assert_eq!(order, [3, 2, 1]);
    }

    #[test]
    fn a_handle_that_another_process_reused_is_not_the_saved_window() {
        assert!(same_process(Some(10), Some(10)));
        assert!(!same_process(Some(10), Some(11)));
        // The saved process is gone, or Windows no longer lets this program look at it.
        assert!(!same_process(Some(10), None));
        // A file from before the start time was saved.
        assert!(same_process(None, Some(11)));
        assert!(same_process(None, None));
    }

    #[test]
    fn windows_closed_meanwhile_are_skipped() {
        let front_to_back = [saved(1), saved(2), saved(3)];
        let order: Vec<isize> = back_to_front(&front_to_back, |w| w.hwnd != 2)
            .map(|w| w.hwnd)
            .collect();
        assert_eq!(order, [3, 1]);
    }
}
