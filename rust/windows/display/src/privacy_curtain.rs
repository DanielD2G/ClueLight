//! Win32 topmost `WDA_EXCLUDEFROMCAPTURE` privacy curtain windows for physical monitors.
//!
//! Creates non-activating, click-through topmost popup windows covering physical monitors
//! while a stream runs, excluded from WGC/Desktop Duplication capture via
//! `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)`.
//!
//! Fail-safe guarantees:
//! - Registers local emergency hotkey `Ctrl+Alt+Esc` directly on the curtain thread to
//!   immediately destroy all curtain windows.
//! - Monitors the active Windows input desktop and dismisses cleanly if Windows switches
//!   to a secure desktop (UAC / Lock screen / Ctrl+Alt+Del).
//! - Dropping [`CurtainHandle`] posts `WM_QUIT` and joins the worker thread, destroying
//!   every window on stream end or unwind.
//! - Because the HWNDs belong to this process, a host crash causes Windows to destroy
//!   them immediately so the local user can never be locked behind a black window.

use anyhow::{Context, Result};
use butterpollo_session::privacy_curtain::{
    MonitorRect, PrivacyCurtainMode, select_target_monitors, supports_exclude_from_capture,
};
use std::{
    ffi::c_void,
    mem::size_of,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
        mpsc,
    },
    thread,
};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, CreateSolidBrush, DIB_RGB_COLORS,
            DT_CENTER, DT_WORDBREAK, DeleteObject, DrawTextW, EndPaint, FillRect, HALFTONE, HBRUSH,
            PAINTSTRUCT, SRCCOPY, SetBkMode, SetStretchBltMode, SetTextColor, StretchDIBits,
            TRANSPARENT,
        },
        System::Threading::GetCurrentThreadId,
        UI::{
            Input::KeyboardAndMouse::{
                MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_ESCAPE,
            },
            WindowsAndMessaging::{
                CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
                DispatchMessageW, GWLP_USERDATA, GetClientRect, GetMessageW, GetWindowLongPtrW,
                HTTRANSPARENT, HWND_TOPMOST, KillTimer, LWA_ALPHA, MSG, PM_NOREMOVE, PeekMessageW,
                PostThreadMessageW, RegisterClassW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
                SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetTimer, SetWindowDisplayAffinity,
                SetWindowLongPtrW, SetWindowPos, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WM_ERASEBKGND,
                WM_HOTKEY, WM_NCHITTEST, WM_PAINT, WM_QUIT, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
                WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
    },
    core::w,
};

const EMERGENCY_HOTKEY_ID: i32 = 0x524C;
const DESKTOP_CHECK_INTERVAL_MS: u32 = 1500;

/// Decoded top-down 32bpp BGRA poster image ready for GDI `StretchDIBits`.
#[derive(Clone)]
pub struct PosterBitmap {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Specification for raising physical monitor privacy curtains.
pub struct CurtainSpec {
    pub mode: PrivacyCurtainMode,
    pub captured_output: Option<String>,
    pub poster: Option<PosterBitmap>,
}

/// Shared immutable paint state read by every curtain window on the curtain thread.
struct PaintState {
    mode: PrivacyCurtainMode,
    poster: Option<PosterBitmap>,
}

/// RAII handle to active Win32 privacy curtain windows. Dropping posts `WM_QUIT` (only if
/// the worker thread is still alive, preventing recycled-TID signaling) and joins the curtain
/// thread, destroying every window before returning.
pub struct CurtainHandle {
    thread_id: Arc<AtomicU32>,
    monitors_covered: u32,
    worker: Option<thread::JoinHandle<()>>,
}

struct ClearTid(Arc<AtomicU32>);
impl Drop for ClearTid {
    fn drop(&mut self) {
        self.0.store(0, Ordering::Release);
    }
}

/// Pure check for whether Windows switched away from the initial input desktop (including
/// switching to a secure UAC / Lock screen desktop where `OpenInputDesktop` returns `None`).
pub(crate) fn desktop_is_switched(start: Option<&str>, current: Option<&str>) -> bool {
    match (start, current) {
        (Some(_), None) => true,
        (Some(a), Some(b)) => !a.eq_ignore_ascii_case(b),
        _ => false,
    }
}

impl CurtainHandle {
    /// Number of physical monitors currently covered by this curtain handle.
    pub fn monitors_covered(&self) -> u32 {
        self.monitors_covered
    }

    /// Raise privacy curtains over all eligible physical monitors.
    ///
    /// `on_emergency_dismiss` is invoked if the local user presses `Ctrl+Alt+Esc` or if Windows
    /// switches to a secure desktop.
    pub fn show(
        spec: CurtainSpec,
        on_emergency_dismiss: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        if spec.mode == PrivacyCurtainMode::Off {
            anyhow::bail!("cannot show privacy curtain when mode is off");
        }
        let windows_build = crate::display::windows_build();
        let exclude_supported = supports_exclude_from_capture(windows_build);
        let monitors = current_monitor_rects()?;
        let targets = select_target_monitors(
            &monitors,
            spec.captured_output.as_deref(),
            exclude_supported,
        );
        if targets.is_empty() {
            return Ok(Self {
                thread_id: Arc::new(AtomicU32::new(0)),
                monitors_covered: 0,
                worker: None,
            });
        }

        let thread_id = Arc::new(AtomicU32::new(0));
        let worker_tid = Arc::clone(&thread_id);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, String>>(1);
        let paint_state = Arc::new(PaintState {
            mode: spec.mode,
            poster: spec.poster,
        });
        let captured_output = spec.captured_output;
        let worker = thread::Builder::new()
            .name("privacy-curtain".into())
            .spawn(move || {
                run_curtain_thread(
                    targets,
                    captured_output,
                    paint_state,
                    worker_tid,
                    ready_tx,
                    on_emergency_dismiss,
                );
            })
            .context("starting privacy curtain thread")?;

        match ready_rx.recv_timeout(std::time::Duration::from_secs(10)) {
            Ok(Ok(monitors_covered)) => Ok(Self {
                thread_id,
                monitors_covered,
                worker: Some(worker),
            }),
            Ok(Err(message)) => {
                let _ = worker.join();
                anyhow::bail!("{message}");
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // The curtain thread never reported in. It may only be slow,
                // in which case it will still paint its windows once it
                // gets there, with no handle left to stop it. A watchdog
                // therefore owns the report channel and the thread: when
                // the report arrives (the thread stores its id just before
                // sending, then enters its message loop), the watchdog
                // posts WM_QUIT and reaps the thread.
                let watcher_tid = Arc::clone(&thread_id);
                let watcher = thread::Builder::new()
                    .name("privacy-curtain-watchdog".into())
                    .spawn(move || {
                        if ready_rx.recv().is_ok() {
                            let tid = watcher_tid.load(Ordering::Acquire);
                            if tid != 0 {
                                // SAFETY: `tid` is cleared atomically before the worker
                                // exits, so non-zero guarantees we post `WM_QUIT` only
                                // while our curtain thread still owns `tid`.
                                unsafe {
                                    let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                                }
                            }
                        }
                        let _ = worker.join();
                    });
                if let Err(error) = watcher {
                    tracing::warn!(
                        %error,
                        "privacy curtain watchdog did not start; the slow curtain thread is left detached"
                    );
                }
                anyhow::bail!("privacy curtain thread did not start within 10 s");
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = worker.join();
                anyhow::bail!("privacy curtain thread exited before startup");
            }
        }
    }
}

impl Drop for CurtainHandle {
    fn drop(&mut self) {
        let tid = self.thread_id.swap(0, Ordering::AcqRel);
        if tid != 0 {
            // SAFETY: `tid` is cleared atomically before the worker thread exits, so non-zero
            // guarantees we post `WM_QUIT` only while our curtain thread still owns `tid`.
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Enumerate active Windows monitors with desktop coordinates and virtual-display flags.
pub fn current_monitor_rects() -> Result<Vec<MonitorRect>> {
    crate::desktop::on_input_desktop(|| {
        let monitors = crate::display::monitors()?;
        let placed = crate::display::placed(&monitors);
        Ok(placed
            .into_iter()
            .filter_map(|p| {
                let g = p.geometry?;
                Some(MonitorRect {
                    device_id: p.monitor.device_id.clone(),
                    display_name: p.monitor.display_name.clone(),
                    x: g.x,
                    y: g.y,
                    width: g.width,
                    height: g.height,
                    is_virtual: p.is_virtual,
                })
            })
            .collect())
    })
}

fn run_curtain_thread(
    targets: Vec<MonitorRect>,
    captured_output: Option<String>,
    paint_state: Arc<PaintState>,
    thread_id: Arc<AtomicU32>,
    ready_tx: mpsc::SyncSender<Result<u32, String>>,
    on_emergency_dismiss: impl Fn(),
) {
    let _clear_tid = ClearTid(Arc::clone(&thread_id));
    crate::desktop::keep_on_input_desktop();
    let desktop_at_start = crate::desktop::input_desktop_name();

    // SAFETY: All Win32 window, hotkey, and timer operations below execute exclusively on
    // this dedicated thread and are cleaned up before the thread returns.
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);

        let class_name = w!("RubylightPrivacyCurtain");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(curtain_wnd_proc),
            lpszClassName: class_name,
            ..Default::default()
        };
        // RegisterClassW returns 0 if already registered (ERROR_CLASS_ALREADY_EXISTS), which is fine.
        let _ = RegisterClassW(&wc);

        let hotkey_ok = RegisterHotKey(
            None,
            EMERGENCY_HOTKEY_ID,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            u32::from(VK_ESCAPE.0),
        )
        .is_ok();
        if !hotkey_ok {
            tracing::warn!(
                "privacy curtain could not register Ctrl+Alt+Esc emergency hotkey; display restore hotkey and stream teardown still apply"
            );
        }

        // `WS_EX_LAYERED` + `WS_EX_TRANSPARENT` makes the topmost popup truly click-through
        // across processes so mouse clicks always reach the real desktop/game underneath.
        let ex_style =
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT;
        let state_ptr = Arc::as_ptr(&paint_state) as isize;
        let mut windows: Vec<(HWND, MonitorRect)> = Vec::with_capacity(targets.len());

        for monitor in targets {
            let Ok(hwnd) = CreateWindowExW(
                ex_style,
                class_name,
                w!("Rubylight Privacy Curtain"),
                WS_POPUP,
                monitor.x,
                monitor.y,
                monitor.width as i32,
                monitor.height as i32,
                None,
                None,
                None,
                None,
            ) else {
                tracing::warn!(
                    display = %monitor.display_name,
                    "failed to create privacy curtain window"
                );
                continue;
            };
            let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr);
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);

            // Exclude from WGC / Desktop Duplication BEFORE showing the window.
            if let Err(error) = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) {
                let definitely_uncaptured = captured_output
                    .as_deref()
                    .is_some_and(|out| !out.trim().is_empty() && !monitor.matches_output(out));
                if !definitely_uncaptured {
                    tracing::warn!(
                        %error,
                        display = %monitor.display_name,
                        "SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) failed on captured or unknown display; skipping curtain to avoid blacking out the stream"
                    );
                    let _ = DestroyWindow(hwnd);
                    continue;
                }
                tracing::debug!(
                    %error,
                    display = %monitor.display_name,
                    "WDA_EXCLUDEFROMCAPTURE unavailable on uncaptured physical monitor; keeping curtain"
                );
            }

            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                monitor.x,
                monitor.y,
                monitor.width as i32,
                monitor.height as i32,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            windows.push((hwnd, monitor));
        }

        let covered = windows.len() as u32;
        if covered == 0 {
            if hotkey_ok {
                let _ = UnregisterHotKey(None, EMERGENCY_HOTKEY_ID);
            }
            let _ = ready_tx.send(Ok(0));
            return;
        }

        let tid = GetCurrentThreadId();
        thread_id.store(tid, Ordering::Release);
        let timer_id = SetTimer(None, 0, DESKTOP_CHECK_INTERVAL_MS, None);
        let _ = ready_tx.send(Ok(covered));

        let mut dismissed_locally = false;
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.message == WM_HOTKEY && msg.wParam.0 == EMERGENCY_HOTKEY_ID as usize {
                tracing::info!("privacy curtain dismissed by Ctrl+Alt+Esc emergency hotkey");
                dismissed_locally = true;
                break;
            }
            if msg.message == WM_TIMER && timer_id != 0 && msg.wParam.0 == timer_id {
                let current = crate::desktop::input_desktop_name();
                if desktop_is_switched(desktop_at_start.as_deref(), current.as_deref()) {
                    tracing::info!(
                        from = ?desktop_at_start,
                        to = ?current,
                        "input desktop switched (or secure desktop active); dismissing privacy curtain cleanly"
                    );
                    dismissed_locally = true;
                    break;
                }
                // Re-assert topmost z-order without stealing focus, keeping each HWND paired
                // with its own monitor geometry.
                for (hwnd, monitor) in &windows {
                    let _ = SetWindowPos(
                        *hwnd,
                        Some(HWND_TOPMOST),
                        monitor.x,
                        monitor.y,
                        monitor.width as i32,
                        monitor.height as i32,
                        SWP_NOACTIVATE,
                    );
                }
                continue;
            }
            let _ = DispatchMessageW(&msg);
        }

        if timer_id != 0 {
            let _ = KillTimer(None, timer_id);
        }
        for (hwnd, _) in windows {
            let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(hwnd);
        }
        if hotkey_ok {
            let _ = UnregisterHotKey(None, EMERGENCY_HOTKEY_ID);
        }
        drop(paint_state);
        // Clear tid before running the callback / exiting so `Drop` never signals a recycled TID.
        thread_id.store(0, Ordering::Release);
        if dismissed_locally {
            on_emergency_dismiss();
        }
    }
}

unsafe extern "system" fn curtain_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            // SAFETY: `hwnd` is a live curtain window on the curtain thread, and `GWLP_USERDATA`
            // points to a live `PaintState` while any window exists (cleared before DestroyWindow).
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rect = RECT::default();
                let _ = GetClientRect(hwnd, &mut rect);
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const PaintState;
                let state = ptr.as_ref();
                let bg_color = match state.map(|s| s.mode) {
                    Some(PrivacyCurtainMode::Poster) => COLORREF(0x0014_0F0C),
                    _ => COLORREF(0x0000_0000),
                };
                let brush: HBRUSH = CreateSolidBrush(bg_color);
                FillRect(hdc, &rect, brush);
                let _ = DeleteObject(brush.into());

                if let Some(state) = state
                    && state.mode == PrivacyCurtainMode::Poster
                {
                    let client_w = (rect.right - rect.left).max(1);
                    let client_h = (rect.bottom - rect.top).max(1);
                    if let Some(poster) = &state.poster {
                        let (dst_x, dst_y, dst_w, dst_h) = aspect_fit_rect(
                            client_w as u32,
                            client_h as u32,
                            poster.width,
                            poster.height,
                        );
                        let bmi = BITMAPINFO {
                            bmiHeader: BITMAPINFOHEADER {
                                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                                biWidth: poster.width as i32,
                                biHeight: -(poster.height as i32),
                                biPlanes: 1,
                                biBitCount: 32,
                                biCompression: BI_RGB.0,
                                ..Default::default()
                            },
                            ..Default::default()
                        };
                        let _ = SetStretchBltMode(hdc, HALFTONE);
                        let _ = StretchDIBits(
                            hdc,
                            dst_x,
                            dst_y,
                            dst_w as i32,
                            dst_h as i32,
                            0,
                            0,
                            poster.width as i32,
                            poster.height as i32,
                            Some(poster.bgra.as_ptr().cast::<c_void>()),
                            &bmi,
                            DIB_RGB_COLORS,
                            SRCCOPY,
                        );
                    } else {
                        let _ = SetBkMode(hdc, TRANSPARENT);
                        let _ = SetTextColor(hdc, COLORREF(0x00E6_E6E6));
                        let mut text: Vec<u16> =
                            "Rubylight Privacy Curtain Active\r\n\r\nPress Ctrl+Alt+Esc to dismiss"
                                .encode_utf16()
                                .collect();
                        let mut text_rect = RECT {
                            left: rect.left + 40,
                            top: rect.top + (client_h / 2).saturating_sub(40),
                            right: rect.right - 40,
                            bottom: rect.bottom - 40,
                        };
                        let _ = DrawTextW(hdc, &mut text, &mut text_rect, DT_CENTER | DT_WORDBREAK);
                    }
                }
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        // SAFETY: delegates unhandled messages to Windows' default window procedure.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Compute centered aspect-fit destination rectangle `(x, y, width, height)`.
pub(crate) fn aspect_fit_rect(
    box_w: u32,
    box_h: u32,
    img_w: u32,
    img_h: u32,
) -> (i32, i32, u32, u32) {
    if box_w == 0 || box_h == 0 || img_w == 0 || img_h == 0 {
        return (0, 0, box_w, box_h);
    }
    let scale_x = f64::from(box_w) / f64::from(img_w);
    let scale_y = f64::from(box_h) / f64::from(img_h);
    let scale = scale_x.min(scale_y);
    let dst_w = ((f64::from(img_w) * scale).round() as u32).clamp(1, box_w);
    let dst_h = ((f64::from(img_h) * scale).round() as u32).clamp(1, box_h);
    let dst_x = ((box_w - dst_w) / 2) as i32;
    let dst_y = ((box_h - dst_h) / 2) as i32;
    (dst_x, dst_y, dst_w, dst_h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aspect_fit_centers_landscape_and_portrait_images() {
        assert_eq!(aspect_fit_rect(1920, 1080, 1920, 1080), (0, 0, 1920, 1080));
        // Portrait 1000x2000 into 1920x1080 -> 540x1080 centered at x=690.
        assert_eq!(aspect_fit_rect(1920, 1080, 1000, 2000), (690, 0, 540, 1080));
        // Ultrawide 2000x500 into 1920x1080 -> 1920x480 centered at y=300.
        assert_eq!(aspect_fit_rect(1920, 1080, 2000, 500), (0, 300, 1920, 480));
    }

    #[test]
    fn secure_desktop_access_denied_counts_as_desktop_switch() {
        assert!(!desktop_is_switched(Some("Default"), Some("default")));
        assert!(desktop_is_switched(Some("Default"), Some("Winlogon")));
        assert!(desktop_is_switched(Some("Default"), None));
        assert!(!desktop_is_switched(None, None));
    }
}
