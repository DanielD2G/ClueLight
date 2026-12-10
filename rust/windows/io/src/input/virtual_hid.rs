//! The virtual USB mouse and Precision Touchpad (`butterpollo_input_policy::virtual_hid`), plugged in
//! through usbip-win2 while a stream wants them and unplugged when the last one ends.
//!
//! Mouse input keeps its whole injection logic (button ownership across clients, the
//! absolute-mode left release, scroll steps): only the last step changes. Where SendInput
//! would take a mouse `INPUT`, [`hid_ops`] turns it into the virtual mouse's reports, so a
//! game reads it as a USB mouse's raw input instead of injected input.
use super::usbip_pad::{UsbPad, usbip_exe};
use anyhow::{Result, bail};
use butterpollo_input_policy::{
    usbip::Device,
    virtual_hid::{self, HidMouse, POLL, PrecisionTouchpad},
};
use std::{
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use windows::Win32::UI::{
    Accessibility::MOUSEKEYS, Input::KeyboardAndMouse::*, WindowsAndMessaging::*,
};

const MKF_MOUSEKEYSON: u32 = 0x0000_0001;
const MKF_AVAILABLE: u32 = 0x0000_0002;

/// How long a device that failed to plug waits before a stream may try again.
const RETRY: Duration = Duration::from_secs(30);

/// How long after Windows first asks for a report the device starts taking input. Raw input
/// saw the virtual mouse's first report 98-112 ms after that request on the RX 7900 XT PC
/// (2026-11-13), and moves sent to it in between arrived late and merged.
const SETTLE: Duration = Duration::from_millis(150);

/// Whether a device Windows first asked for a report `polled_for` ago takes input.
fn settled(polled_for: Duration) -> bool {
    polled_for >= SETTLE
}

/// Where a device stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Availability {
    Ready,
    Plugging,
    /// usbip-win2 is not installed.
    NoDriver,
    /// Plugging it failed; the reason.
    Failed(String),
}

enum State<D: Device> {
    Unplugged,
    Plugging,
    Plugged {
        pad: UsbPad<D>,
        attached_at: Instant,
        seen_imported: bool,
    },
    NoDriver {
        at: Instant,
    },
    Failed {
        at: Instant,
        error: String,
    },
}

struct Inner<D: Device> {
    state: State<D>,
    /// Streams that want the device.
    users: usize,
}

/// One virtual device of the host, shared by every stream.
pub struct Slot<D: Device> {
    name: &'static str,
    inner: Mutex<Inner<D>>,
    /// Serializes USB/IP detach and a subsequent replug of the same device serial.
    unplug_lock: Mutex<()>,
    /// True once `State::Plugged` is active so [`Self::ready`] can skip locking `inner`
    /// whenever the device is unplugged, plugging, or failed.
    plugged: AtomicBool,
    /// Latched true once the plugged device's export has settled (`polled_for() >= SETTLE`),
    /// so steady-state 1000 Hz `MOUSE.ready()` calls cost one atomic load and zero mutex locks.
    ready_flag: AtomicBool,
}

pub static MOUSE: Slot<HidMouse> = Slot::new("virtual mouse");
pub static TOUCHPAD: Slot<PrecisionTouchpad> = Slot::new("virtual touchpad");

impl<D: Device> Slot<D> {
    const fn new(name: &'static str) -> Self {
        Self {
            name,
            inner: Mutex::new(Inner {
                state: State::Unplugged,
                users: 0,
            }),
            unplug_lock: Mutex::new(()),
            plugged: AtomicBool::new(false),
            ready_flag: AtomicBool::new(false),
        }
    }
    fn drop_off_thread(&'static self, pad: UsbPad<D>, reason: &'static str) {
        let name = self.name;
        let unplug = move || {
            let _unplug = self.unplug_lock.lock().unwrap();
            drop(pad);
            tracing::info!(device = name, "{reason}");
        };
        if let Err(error) = std::thread::Builder::new()
            .name("virtual HID unplug".into())
            .spawn(unplug)
        {
            tracing::warn!(device = name, %error, "the unplug thread did not start");
        }
    }
    /// A stream wants the device; [`Self::release`] when it ends.
    pub fn acquire(&self) {
        self.inner.lock().unwrap().users += 1;
    }
    /// A stream no longer wants it: the last one unplugs it, off the caller's thread.
    pub fn release(&'static self) {
        let mut inner = self.inner.lock().unwrap();
        inner.users = inner.users.saturating_sub(1);
        if inner.users > 0 {
            return;
        }
        match &inner.state {
            State::Plugged { .. } => {
                self.ready_flag.store(false, Ordering::Release);
                self.plugged.store(false, Ordering::Release);
                let State::Plugged { pad, .. } =
                    std::mem::replace(&mut inner.state, State::Unplugged)
                else {
                    unreachable!();
                };
                drop(inner);
                self.drop_off_thread(pad, "unplugged");
            }
            // Keep Plugging intact: when the plug thread finishes and sees users == 0,
            // it cleans up the pad itself outside the mutex.
            State::Plugging => {}
            _ => {
                self.ready_flag.store(false, Ordering::Release);
                self.plugged.store(false, Ordering::Release);
                inner.state = State::Unplugged;
            }
        }
    }
    /// Whether the device is plugged in and Windows reads it: its driver asked for a report
    /// at least [`SETTLE`] ago. Imported is not enough: Windows reads a new mouse about
    /// 250 ms later and delivers its reports about 100 ms after that, and input routed to it
    /// before then waited and arrived merged, so until then it is injected.
    pub fn ready(&self) -> bool {
        if self.ready_flag.load(Ordering::Acquire) {
            return true;
        }
        if !self.plugged.load(Ordering::Acquire) {
            return false;
        }
        let inner = self.inner.lock().unwrap();
        let settled_now = matches!(
            &inner.state,
            State::Plugged { pad, .. }
                if pad.export.as_ref().and_then(|export| export.polled_for()).is_some_and(settled)
        );
        if settled_now {
            self.ready_flag.store(true, Ordering::Release);
        }
        settled_now
    }
    /// Plugs in the device `make` builds, on a thread of its own, unless it is plugged in,
    /// on its way, or failed less than [`RETRY`] ago. Returns where it stands.
    pub fn plug(&'static self, make: impl FnOnce() -> D + Send + 'static) -> Availability {
        self.plug_with_exe(make, usbip_exe)
    }
    fn plug_with_exe(
        &'static self,
        make: impl FnOnce() -> D + Send + 'static,
        find_exe: impl FnOnce() -> Option<std::path::PathBuf>,
    ) -> Availability {
        let mut inner = self.inner.lock().unwrap();
        match &mut inner.state {
            State::Plugged {
                pad,
                attached_at,
                seen_imported,
            } => {
                let imported = pad.export.as_ref().is_some_and(|export| export.imported());
                if imported {
                    *seen_imported = true;
                    return Availability::Ready;
                }
                if !*seen_imported && attached_at.elapsed() < Duration::from_secs(3) {
                    return Availability::Plugging;
                }
                self.ready_flag.store(false, Ordering::Release);
                self.plugged.store(false, Ordering::Release);
                let error = "the device disconnected from Windows".to_owned();
                let State::Plugged { pad, .. } = std::mem::replace(
                    &mut inner.state,
                    State::Failed {
                        at: Instant::now(),
                        error: error.clone(),
                    },
                ) else {
                    unreachable!();
                };
                drop(inner);
                self.drop_off_thread(pad, "detached mid-stream; cleaned up");
                return Availability::Failed(error);
            }
            State::Plugging => return Availability::Plugging,
            State::NoDriver { at } if at.elapsed() < RETRY => return Availability::NoDriver,
            State::Failed { at, error } if at.elapsed() < RETRY => {
                return Availability::Failed(error.clone());
            }
            _ => {}
        }
        self.ready_flag.store(false, Ordering::Release);
        self.plugged.store(false, Ordering::Release);
        inner.state = State::Plugging;
        drop(inner);
        let Some(exe) = find_exe() else {
            let mut inner = self.inner.lock().unwrap();
            if matches!(inner.state, State::Plugging) {
                inner.state = State::NoDriver { at: Instant::now() };
            }
            return Availability::NoDriver;
        };
        let name = self.name;
        let plug = move || {
            let _unplug = self.unplug_lock.lock().unwrap();
            let started = Instant::now();
            let result = UsbPad::plug(&exe, make(), POLL);
            drop(_unplug);
            let mut inner = self.inner.lock().unwrap();
            let prev = match result {
                Ok(pad) if inner.users > 0 => {
                    let imported = pad.export.as_ref().is_some_and(|export| export.imported());
                    let is_settled = pad
                        .export
                        .as_ref()
                        .and_then(|export| export.polled_for())
                        .is_some_and(settled);
                    tracing::info!(
                        device = name,
                        port = pad.port(),
                        ms = started.elapsed().as_millis() as u64,
                        "plugged in"
                    );
                    let prev = std::mem::replace(
                        &mut inner.state,
                        State::Plugged {
                            pad,
                            attached_at: Instant::now(),
                            seen_imported: imported,
                        },
                    );
                    self.ready_flag.store(is_settled, Ordering::Release);
                    self.plugged.store(true, Ordering::Release);
                    prev
                }
                Ok(pad) => {
                    // The streams that wanted it ended meanwhile.
                    self.ready_flag.store(false, Ordering::Release);
                    self.plugged.store(false, Ordering::Release);
                    let prev = std::mem::replace(&mut inner.state, State::Unplugged);
                    drop(inner);
                    drop(prev);
                    let _unplug = self.unplug_lock.lock().unwrap();
                    drop(pad);
                    return;
                }
                Err(error) => {
                    self.ready_flag.store(false, Ordering::Release);
                    self.plugged.store(false, Ordering::Release);
                    let error = format!("{error:#}");
                    tracing::warn!(device = name, error, "could not be plugged in");
                    std::mem::replace(
                        &mut inner.state,
                        State::Failed {
                            at: Instant::now(),
                            error,
                        },
                    )
                }
            };
            drop(inner);
            drop(prev);
        };
        if let Err(error) = std::thread::Builder::new()
            .name("virtual HID plug".into())
            .spawn(plug)
        {
            let error = format!("the plug thread did not start: {error}");
            let prev = {
                let mut inner = self.inner.lock().unwrap();
                self.ready_flag.store(false, Ordering::Release);
                self.plugged.store(false, Ordering::Release);
                std::mem::replace(
                    &mut inner.state,
                    State::Failed {
                        at: Instant::now(),
                        error: error.clone(),
                    },
                )
            };
            drop(prev);
            return Availability::Failed(error);
        }
        Availability::Plugging
    }
    /// Runs `f` on the plugged-in device and tells the USB/IP server it changed; None when it
    /// is not plugged in. The device lock is taken once for the change and the update.
    pub fn with<R>(&self, f: impl FnOnce(&mut D) -> R) -> Option<R> {
        let mut inner = self.inner.lock().unwrap();
        let State::Plugged {
            pad, seen_imported, ..
        } = &mut inner.state
        else {
            self.ready_flag.store(false, Ordering::Release);
            return None;
        };
        let Some(export) = pad.export.as_ref() else {
            self.ready_flag.store(false, Ordering::Release);
            return None;
        };
        if !export.imported() {
            self.ready_flag.store(false, Ordering::Release);
            return None;
        }
        *seen_imported = true;
        Some(export.with_changed(f))
    }
}

/// One step of a mouse `INPUT` on the virtual mouse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Motion(i32, i32),
    /// On the absolute collection, 0-[`virtual_hid::ABSOLUTE_MAX`].
    Absolute(u16, u16),
    Button(u8, bool),
    Scroll(i16, bool),
}

/// The most steps one mouse `INPUT` can become: a move, each of the three buttons
/// pressed and released, both extended buttons pressed and released, a wheel turn and
/// a horizontal pan.
pub const MAX_OPS: usize = 13;

/// The virtual mouse's steps for a SendInput mouse input, written into `ops` and
/// returned as their count, or None for one it cannot carry: an absolute move while
/// the desktop spans more than one display (Windows maps an absolute USB mouse onto
/// the primary display only).
pub fn hid_ops(mi: &MOUSEINPUT, single_display: bool, ops: &mut [Op; MAX_OPS]) -> Option<usize> {
    let flags = mi.dwFlags;
    let mut at = 0;
    let mut push = |op: Op| {
        ops[at] = op;
        at += 1;
    };
    if flags.contains(MOUSEEVENTF_MOVE) {
        if flags.contains(MOUSEEVENTF_ABSOLUTE) {
            if !single_display {
                return None;
            }
            // SendInput's 0-65535 over the desktop, which is the primary display here, rounded
            // to the nearest point of the virtual mouse's 0-ABSOLUTE_MAX. Never 0: Windows
            // ignores an absolute (0, 0) from a HID mouse (the pointer stayed put), and 1 still
            // lands on the first pixel; the far edge, ABSOLUTE_MAX, lands on the last.
            let scale = |v: i32| {
                (((i64::from(v.clamp(0, 65535)) * i64::from(virtual_hid::ABSOLUTE_MAX) + 65535 / 2)
                    / 65535) as u16)
                    .max(1)
            };
            push(Op::Absolute(scale(mi.dx), scale(mi.dy)));
        } else {
            push(Op::Motion(mi.dx, mi.dy));
        }
    }
    for (down, up, bit) in [
        (
            MOUSEEVENTF_LEFTDOWN,
            MOUSEEVENTF_LEFTUP,
            virtual_hid::button::LEFT,
        ),
        (
            MOUSEEVENTF_RIGHTDOWN,
            MOUSEEVENTF_RIGHTUP,
            virtual_hid::button::RIGHT,
        ),
        (
            MOUSEEVENTF_MIDDLEDOWN,
            MOUSEEVENTF_MIDDLEUP,
            virtual_hid::button::MIDDLE,
        ),
    ] {
        if flags.contains(down) {
            push(Op::Button(bit, true));
        }
        if flags.contains(up) {
            push(Op::Button(bit, false));
        }
    }
    let x = |data: u32| {
        [
            (XBUTTON1 as u32, virtual_hid::button::BACK),
            (XBUTTON2 as u32, virtual_hid::button::FORWARD),
        ]
        .into_iter()
        .filter(move |(mask, _)| data & mask != 0)
        .map(|(_, bit)| bit)
    };
    if flags.contains(MOUSEEVENTF_XDOWN) {
        for bit in x(mi.mouseData) {
            push(Op::Button(bit, true));
        }
    }
    if flags.contains(MOUSEEVENTF_XUP) {
        for bit in x(mi.mouseData) {
            push(Op::Button(bit, false));
        }
    }
    let amount = (mi.mouseData as i32).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
    if flags.contains(MOUSEEVENTF_WHEEL) {
        push(Op::Scroll(amount, false));
    }
    if flags.contains(MOUSEEVENTF_HWHEEL) {
        push(Op::Scroll(amount, true));
    }
    Some(at)
}

/// Applies `ops` to the virtual mouse; false when it is not plugged in.
pub fn apply(ops: &[Op]) -> bool {
    MOUSE
        .with(|mouse| {
            for op in ops {
                match *op {
                    Op::Motion(dx, dy) => {
                        mouse.motion(dx, dy);
                    }
                    Op::Absolute(x, y) => mouse.absolute(x, y),
                    Op::Button(bit, down) => {
                        mouse.button(bit, down);
                    }
                    Op::Scroll(amount, horizontal) => {
                        mouse.scroll(amount, horizontal);
                    }
                }
            }
        })
        .is_some()
}

/// Whether the desktop is one display, so an absolute USB mouse covers all of it.
pub fn single_display() -> bool {
    // SAFETY: GetSystemMetrics takes a metric constant and borrows nothing.
    unsafe { GetSystemMetrics(SM_CMONITORS) == 1 }
}

const CURSOR_WAKE_INTERVAL_MS: u64 = 250;
const VANISH_KEY_GRACE: Duration = Duration::from_millis(50);
static WAKE_EPOCH: OnceLock<Instant> = OnceLock::new();
static LAST_CURSOR_WAKE_MS: AtomicU64 = AtomicU64::new(0);
static CURSOR_WAKE_USERS: AtomicUsize = AtomicUsize::new(0);
static SAVED_MOUSE_KEYS: Mutex<Option<MOUSEKEYS>> = Mutex::new(None);

/// The host configuration directory holding the Mouse Keys recovery journal,
/// set by [`recover_mouse_keys`] at startup. Until then persistence is a no-op
/// and the in-process saved slot above is the only restore.
static MOUSE_KEYS_DIRECTORY: OnceLock<PathBuf> = OnceLock::new();
/// Recovery journal file name beside the other `*-recovery.json` journals.
const MOUSE_KEYS_JOURNAL: &str = "mouse-keys-recovery.json";

/// The Mouse Keys settings in force before the fallback turned them on,
/// journalled so a crash (which never reaches the in-process restore) still
/// leaves a way back at the next startup.
///
/// The fields map onto `windows` 0.62's `MOUSEKEYS` (`dwFlags`, `iMaxSpeed`,
/// `iTimeToMaxSpeed`, `iCtrlSpeed`): there is no `iTime2MaxSpeed` in that
/// SDK struct, so the earlier guessed field is dropped in favour of the real
/// `iCtrlSpeed`, and `dwReserved1`/`dwReserved2` (reserved, unused) restore
/// as zero via `Default`. No shipped build ever wrote the guessed key (that
/// code never compiled), so the rename needs no migration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct MouseKeysJournal {
    version: u32,
    flags: u32,
    max_speed: u32,
    time_to_max_speed: u32,
    ctrl_speed: u32,
}

impl MouseKeysJournal {
    fn from_mouse_keys(saved: &MOUSEKEYS) -> Self {
        Self {
            version: 1,
            flags: saved.dwFlags,
            max_speed: saved.iMaxSpeed,
            time_to_max_speed: saved.iTimeToMaxSpeed,
            ctrl_speed: saved.iCtrlSpeed,
        }
    }

    fn to_mouse_keys(&self) -> MOUSEKEYS {
        MOUSEKEYS {
            cbSize: size_of::<MOUSEKEYS>() as u32,
            dwFlags: self.flags,
            iMaxSpeed: self.max_speed,
            iTimeToMaxSpeed: self.time_to_max_speed,
            iCtrlSpeed: self.ctrl_speed,
            ..Default::default()
        }
    }
}

fn persist_mouse_keys(saved: &MOUSEKEYS) {
    let Some(directory) = MOUSE_KEYS_DIRECTORY.get() else {
        return;
    };
    let journal = MouseKeysJournal::from_mouse_keys(saved);
    if let Err(error) =
        butterpollo_session::state::write_json(&directory.join(MOUSE_KEYS_JOURNAL), &journal)
    {
        tracing::warn!(%error, "Mouse Keys recovery journal could not be written; a crash would leave Mouse Keys on");
    }
}

fn clear_mouse_keys_journal() {
    if let Some(directory) = MOUSE_KEYS_DIRECTORY.get() {
        let _ = std::fs::remove_file(directory.join(MOUSE_KEYS_JOURNAL));
    }
}

/// Restores Mouse Keys settings a crashed host left behind in
/// `mouse-keys-recovery.json` under `directory`, and remembers the directory
/// for later journal writes. The startup recovery call passes it in.
pub(crate) fn recover_mouse_keys(directory: &Path) -> Result<bool> {
    let _ = MOUSE_KEYS_DIRECTORY.set(directory.to_path_buf());
    let path = directory.join(MOUSE_KEYS_JOURNAL);
    if !path.exists() {
        return Ok(false);
    }
    let bytes = std::fs::read(&path)?;
    let journal: MouseKeysJournal = match serde_json::from_slice::<MouseKeysJournal>(&bytes) {
        Ok(journal) if journal.version == 1 => journal,
        Ok(_) => {
            tracing::warn!("ignoring unsupported Mouse Keys recovery journal");
            let _ = std::fs::remove_file(&path);
            return Ok(false);
        }
        Err(error) => {
            tracing::warn!(%error, "ignoring unreadable Mouse Keys recovery journal");
            let _ = std::fs::remove_file(&path);
            return Ok(false);
        }
    };
    let mut saved = journal.to_mouse_keys();
    // SAFETY: `saved` is a valid initialized `MOUSEKEYS` struct with `cbSize` set.
    // No `SPIF_SENDCHANGE`, as in `restore_mouse_keys_if_saved`.
    let applied = unsafe {
        SystemParametersInfoW(
            SPI_SETMOUSEKEYS,
            saved.cbSize,
            Some((&mut saved as *mut MOUSEKEYS).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    if !applied {
        bail!("saved Mouse Keys settings could not be restored; journal kept for the next startup");
    }
    let _ = std::fs::remove_file(&path);
    tracing::info!("restored Mouse Keys settings left by a previous host");
    Ok(true)
}

/// Pending state for waking a cursor hidden by Windows' "hide pointer while typing"
/// (`SPI_GETMOUSEVANISH`) on absolute-only pointer streams.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum VanishWake {
    Idle,
    /// Armed at stream start or when `Local cursor` turns on (no post-key-down grace needed).
    Armed,
    /// Armed by a key-down at `Instant`; keeps watching across [`VANISH_KEY_GRACE`] in case
    /// async `VHF_KEYBOARD` delivery reaches `win32k` after an immediate absolute move.
    AfterKeyDown(Instant),
}

/// Pure decision helper for whether Windows may be suppressing the OS cursor after a
/// `SendInput` mouse move (`CURSOR_SUPPRESSED` or no physical/virtual mouse present).
pub(super) const fn should_wake_suppressed_cursor(cursor_flags: u32, mouse_present: bool) -> bool {
    (cursor_flags & CURSOR_SUPPRESSED.0) != 0 || !mouse_present
}

/// Pure decision helper for whether an absolute pointer move (e.g. Android `Local cursor`
/// sending only `Input::Absolute`) should wake Windows' cursor: covers both `CURSOR_SUPPRESSED`
/// / mouseless desktops and a one-shot wake after typing when Windows' "hide pointer while
/// typing" (`SPI_GETMOUSEVANISH`) hid the cursor (`CURSOR_SHOWING == 0` from a valid
/// `GetCursorInfo` reading).
pub(super) const fn should_wake_cursor(
    cursor_flags: Option<u32>,
    mouse_present: bool,
    vanish_wake_pending: bool,
    mouse_vanish_enabled: bool,
) -> bool {
    let flags = match cursor_flags {
        Some(f) => f,
        None => 0,
    };
    should_wake_suppressed_cursor(flags, mouse_present)
        || (vanish_wake_pending
            && mouse_vanish_enabled
            && matches!(cursor_flags, Some(f) if (f & CURSOR_SHOWING.0) == 0))
}

/// Resolves whether to evaluate a vanish wake now and the next [`VanishWake`] state.
pub(super) fn resolve_vanish_wake(
    state: VanishWake,
    cursor_flags: Option<u32>,
    now: Instant,
) -> (bool, VanishWake) {
    match state {
        VanishWake::Idle => (false, VanishWake::Idle),
        VanishWake::Armed => (true, VanishWake::Idle),
        VanishWake::AfterKeyDown(at) => {
            if cursor_flags.is_some_and(|f| (f & CURSOR_SHOWING.0) != 0)
                && now.saturating_duration_since(at) < VANISH_KEY_GRACE
            {
                (false, VanishWake::AfterKeyDown(at))
            } else {
                (true, VanishWake::Idle)
            }
        }
    }
}

/// Whether `inputs` contains at least one mouse move (`MOUSEEVENTF_MOVE`).
pub(super) fn has_mouse_move(inputs: &[INPUT]) -> bool {
    inputs.iter().any(|input| {
        input.r#type == INPUT_MOUSE
            // SAFETY: `input.Anonymous.mi` is valid when `input.r#type == INPUT_MOUSE`.
            && unsafe { input.Anonymous.mi.dwFlags }.contains(MOUSEEVENTF_MOVE)
    })
}

/// Whether `inputs` contains at least one relative mouse move (`MOUSEEVENTF_MOVE` without
/// `MOUSEEVENTF_ABSOLUTE`).
pub(super) fn has_relative_mouse_move(inputs: &[INPUT]) -> bool {
    inputs.iter().any(|input| {
        if input.r#type != INPUT_MOUSE {
            return false;
        }
        // SAFETY: `input.Anonymous.mi` is valid when `input.r#type == INPUT_MOUSE`.
        let flags = unsafe { input.Anonymous.mi.dwFlags };
        flags.contains(MOUSEEVENTF_MOVE) && !flags.contains(MOUSEEVENTF_ABSOLUTE)
    })
}

/// Whether `inputs` contains at least one absolute mouse move
/// (`MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE`).
pub(super) fn has_absolute_mouse_move(inputs: &[INPUT]) -> bool {
    inputs.iter().any(|input| {
        if input.r#type != INPUT_MOUSE {
            return false;
        }
        // SAFETY: `input.Anonymous.mi` is valid when `input.r#type == INPUT_MOUSE`.
        let flags = unsafe { input.Anonymous.mi.dwFlags };
        flags.contains(MOUSEEVENTF_MOVE) && flags.contains(MOUSEEVENTF_ABSOLUTE)
    })
}

/// Tracks whether keyboard input may have triggered Windows' `SPI_GETMOUSEVANISH` cursor hide
/// since the last relative mouse move (which clears vanish natively).
pub(super) fn update_vanish_wake_pending(
    mut state: VanishWake,
    inputs: &[INPUT],
    now: Instant,
) -> VanishWake {
    for input in inputs {
        if input.r#type == INPUT_KEYBOARD {
            // SAFETY: `input.Anonymous.ki` is valid when `input.r#type == INPUT_KEYBOARD`.
            let flags = unsafe { input.Anonymous.ki.dwFlags };
            if !flags.contains(KEYEVENTF_KEYUP) {
                state = VanishWake::AfterKeyDown(now);
            }
        } else if input.r#type == INPUT_MOUSE {
            // SAFETY: `input.Anonymous.mi` is valid when `input.r#type == INPUT_MOUSE`.
            let flags = unsafe { input.Anonymous.mi.dwFlags };
            if flags.contains(MOUSEEVENTF_MOVE) && !flags.contains(MOUSEEVENTF_ABSOLUTE) {
                state = VanishWake::Idle;
            }
        }
    }
    state
}

pub(super) fn acquire_cursor_wake() {
    CURSOR_WAKE_USERS.fetch_add(1, Ordering::AcqRel);
}

pub(super) fn release_cursor_wake() {
    let prev = CURSOR_WAKE_USERS.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        restore_mouse_keys_if_saved();
    }
}

fn restore_mouse_keys_in(
    saved_slot: &Mutex<Option<MOUSEKEYS>>,
    mut set_mouse_keys: impl FnMut(&mut MOUSEKEYS) -> bool,
) -> bool {
    let mut guard = saved_slot.lock().unwrap();
    let Some(mut saved) = guard.take() else {
        return false;
    };
    saved.cbSize = size_of::<MOUSEKEYS>() as u32;
    set_mouse_keys(&mut saved)
}

fn restore_mouse_keys_if_saved() {
    let restored = restore_mouse_keys_in(&SAVED_MOUSE_KEYS, |saved| {
        // SAFETY: `saved` is a valid initialized `MOUSEKEYS` struct with `cbSize` set.
        // Do not pass `SPIF_SENDCHANGE`: broadcasting synchronous `WM_SETTINGCHANGE`
        // to every top-level HWND can stall the ENet control thread for 5+ seconds.
        unsafe {
            SystemParametersInfoW(
                SPI_SETMOUSEKEYS,
                saved.cbSize,
                Some((saved as *mut MOUSEKEYS).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        }
        .is_ok()
    });
    if restored {
        clear_mouse_keys_journal();
    }
}

fn enable_mouse_keys_fallback_in(
    saved_slot: &Mutex<Option<MOUSEKEYS>>,
    wake_users: &AtomicUsize,
    mut get_mouse_keys: impl FnMut(&mut MOUSEKEYS) -> bool,
    mut set_mouse_keys: impl FnMut(&mut MOUSEKEYS) -> bool,
    persist: impl FnOnce(&MOUSEKEYS),
) {
    let mut guard = saved_slot.lock().unwrap();
    if wake_users.load(Ordering::Acquire) == 0 {
        return;
    }
    let mut mk = MOUSEKEYS {
        cbSize: size_of::<MOUSEKEYS>() as u32,
        ..Default::default()
    };
    if !get_mouse_keys(&mut mk) {
        return;
    }
    if mk.dwFlags & MKF_MOUSEKEYSON != 0 {
        return;
    }
    let prior = mk;
    mk.dwFlags |= MKF_MOUSEKEYSON | MKF_AVAILABLE;
    mk.iMaxSpeed = mk.iMaxSpeed.max(10);
    mk.iTimeToMaxSpeed = mk.iTimeToMaxSpeed.max(1000);
    // Journal the settings being replaced before turning Mouse Keys on, so a
    // crash from here on still restores them at the next startup.
    if guard.is_none() {
        persist(&prior);
    }
    if set_mouse_keys(&mut mk) {
        if guard.is_none() {
            *guard = Some(prior);
        }
        tracing::info!(
            "enabled Windows Mouse Keys fallback to keep the OS cursor visible without a physical mouse"
        );
    }
}

fn enable_mouse_keys_fallback() {
    enable_mouse_keys_fallback_in(
        &SAVED_MOUSE_KEYS,
        &CURSOR_WAKE_USERS,
        |mk| {
            // SAFETY: `mk` is a live `MOUSEKEYS` buffer with `cbSize` initialized.
            unsafe {
                SystemParametersInfoW(
                    SPI_GETMOUSEKEYS,
                    mk.cbSize,
                    Some((mk as *mut MOUSEKEYS).cast()),
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                )
            }
            .is_ok()
        },
        |mk| {
            // SAFETY: `mk` is a live `MOUSEKEYS` buffer with `cbSize` initialized.
            // Do not pass `SPIF_SENDCHANGE` on the input thread (see `restore_mouse_keys_if_saved`).
            unsafe {
                SystemParametersInfoW(
                    SPI_SETMOUSEKEYS,
                    mk.cbSize,
                    Some((mk as *mut MOUSEKEYS).cast()),
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                )
            }
            .is_ok()
        },
        persist_mouse_keys,
    );
}

fn query_mouse_vanish_enabled() -> bool {
    let mut vanish: i32 = 0;
    // SAFETY: `vanish` is a live `BOOL`-sized out-parameter for `SPI_GETMOUSEVANISH`.
    unsafe {
        SystemParametersInfoW(
            SPI_GETMOUSEVANISH,
            0,
            Some((&mut vanish as *mut i32).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok()
        && vanish != 0
}

fn send_zero_drift_relative_wake() {
    let inputs = [
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 1,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: -1,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
    ];
    // SAFETY: `inputs` is a valid two-element `INPUT` slice matching `size_of::<INPUT>()`.
    let _ = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
}

/// Wakes Windows' suppressed or mouse-vanished cursor on absolute pointer moves (`Op::Absolute`
/// via VHF/USB-IP or `SendInput(MOUSEEVENTF_ABSOLUTE)`). Relative mouse moves clear both
/// `CURSOR_SUPPRESSED` and `SPI_GETMOUSEVANISH` natively, whereas absolute pointer reports do
/// not, leaving client-drawn cursors (`Local cursor`) hidden after typing or display changes.
pub(super) fn wake_suppressed_cursor_for_absolute(vanish_pending: &std::cell::Cell<VanishWake>) {
    if cfg!(test) {
        return;
    }
    let state = vanish_pending.get();
    let interval_ms = if state == VanishWake::Idle {
        CURSOR_WAKE_INTERVAL_MS
    } else {
        // Bound `GetCursorInfo` + `GetSystemMetrics` probes during the post-keydown vanish
        // grace window so 1000 Hz absolute mouse moves while typing do not run Win32 queries
        // on every packet.
        16
    };
    let now_ms = WAKE_EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1;
    let prev = LAST_CURSOR_WAKE_MS.load(Ordering::Relaxed);
    if now_ms.saturating_sub(prev) < interval_ms
        || LAST_CURSOR_WAKE_MS
            .compare_exchange(prev, now_ms, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    let mut ci = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `ci` is a live `CURSORINFO` buffer with `cbSize` initialized.
    let cursor_flags = unsafe { GetCursorInfo(&mut ci) }
        .is_ok()
        .then_some(ci.flags.0);
    let (vanish_now, next_state) = resolve_vanish_wake(state, cursor_flags, Instant::now());
    vanish_pending.set(next_state);
    // SAFETY: GetSystemMetrics takes a metric constant and borrows nothing.
    let mouse_present = unsafe { GetSystemMetrics(SM_MOUSEPRESENT) != 0 };
    let suppressed = should_wake_suppressed_cursor(cursor_flags.unwrap_or(0), mouse_present);
    let vanish_enabled = vanish_now
        && cursor_flags.is_some_and(|f| (f & CURSOR_SHOWING.0) == 0)
        && query_mouse_vanish_enabled();
    if !should_wake_cursor(cursor_flags, mouse_present, vanish_now, vanish_enabled) {
        if !suppressed {
            restore_mouse_keys_if_saved();
        }
        return;
    }
    if !super::vhf_input::VHF_MOUSE.wake_cursor()
        && (!MOUSE.ready() || MOUSE.with(HidMouse::wake_cursor).is_none())
    {
        if suppressed {
            enable_mouse_keys_fallback();
        }
        if vanish_enabled || cursor_flags.is_some_and(|f| (f & CURSOR_SUPPRESSED.0) != 0) {
            send_zero_drift_relative_wake();
        }
    }
}

/// Wakes Windows' suppressed hardware/software cursor when mouse moves fall back to
/// `SendInput` on Windows 11 systems with no physical mouse (`SM_MOUSEPRESENT == 0`) or
/// while `CURSOR_SUPPRESSED` is active (`IsCursorVisible == 0` in IddCx). Throttled to
/// avoid overhead on 1000 Hz pointer polling.
pub(super) fn wake_suppressed_cursor_if_needed() {
    if cfg!(test) {
        return;
    }
    let now_ms = WAKE_EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1;
    let prev = LAST_CURSOR_WAKE_MS.load(Ordering::Relaxed);
    if now_ms.saturating_sub(prev) < CURSOR_WAKE_INTERVAL_MS
        || LAST_CURSOR_WAKE_MS
            .compare_exchange(prev, now_ms, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    let mut ci = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `ci` is a live `CURSORINFO` buffer with `cbSize` initialized.
    let cursor_flags = if unsafe { GetCursorInfo(&mut ci) }.is_ok() {
        ci.flags.0
    } else {
        0
    };
    // SAFETY: GetSystemMetrics takes a metric constant and borrows nothing.
    let mouse_present = unsafe { GetSystemMetrics(SM_MOUSEPRESENT) != 0 };
    if !should_wake_suppressed_cursor(cursor_flags, mouse_present) {
        restore_mouse_keys_if_saved();
        return;
    }
    if !super::vhf_input::VHF_MOUSE.wake_cursor()
        && (!MOUSE.ready() || MOUSE.with(HidMouse::wake_cursor).is_none())
    {
        enable_mouse_keys_fallback();
    }
}

/// The device serial, fixed so Windows keeps one device instance for the mouse and one for the
/// touchpad across streams and host restarts. A serial per host process made every restart a
/// new device and left the old one behind as a ghost (793 mice on the RX 7900 XT PC by
/// 2026-11-23). Bump the number when a device's descriptors change, so Windows enumerates it
/// as a new device.
pub const SERIAL: &str = "RUBYLIGHT1";

/// QueryPerformanceCounter now, for the input timing log (`input_timing` at trace level)
/// that `input_latency_probe` pairs with the WM_INPUT it sees.
pub fn qpc() -> i64 {
    let mut now = 0;
    // SAFETY: QueryPerformanceCounter writes only to the live local.
    let _ = unsafe { windows::Win32::System::Performance::QueryPerformanceCounter(&mut now) };
    now
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: u32) -> MOUSEINPUT {
        MOUSEINPUT {
            dx,
            dy,
            mouseData: data,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: 0,
        }
    }

    /// The steps `hid_ops` writes for `mi`, as a slice.
    fn ops(mi: &MOUSEINPUT, single_display: bool) -> Option<Vec<Op>> {
        let mut steps = [Op::Motion(0, 0); MAX_OPS];
        hid_ops(mi, single_display, &mut steps).map(|len| steps[..len].to_vec())
    }

    #[test]
    fn injected_mouse_inputs_become_virtual_mouse_steps() {
        assert_eq!(
            ops(&input(MOUSEEVENTF_MOVE, -3, 4, 0), false),
            Some(vec![Op::Motion(-3, 4)])
        );
        assert_eq!(
            ops(&input(MOUSEEVENTF_LEFTDOWN, 0, 0, 0), false),
            Some(vec![Op::Button(virtual_hid::button::LEFT, true)])
        );
        assert_eq!(
            ops(&input(MOUSEEVENTF_RIGHTUP, 0, 0, 0), false),
            Some(vec![Op::Button(virtual_hid::button::RIGHT, false)])
        );
        assert_eq!(
            ops(&input(MOUSEEVENTF_XDOWN, 0, 0, XBUTTON2 as u32), false),
            Some(vec![Op::Button(virtual_hid::button::FORWARD, true)])
        );
        assert_eq!(
            ops(&input(MOUSEEVENTF_WHEEL, 0, 0, (-120i32) as u32), false),
            Some(vec![Op::Scroll(-120, false)])
        );
        assert_eq!(
            ops(&input(MOUSEEVENTF_HWHEEL, 0, 0, 30), false),
            Some(vec![Op::Scroll(30, true)])
        );
    }

    #[test]
    fn absolute_moves_take_the_virtual_mouse_only_on_a_single_display() {
        let absolute = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
        assert_eq!(ops(&input(absolute, 65535, 0, 0), false), None);
        assert_eq!(
            ops(&input(absolute, 65535, 32768, 0), true),
            Some(vec![Op::Absolute(32767, 16384)])
        );
        // The top left corner is 1, not the 0 Windows ignores; the right edge stays the last.
        assert_eq!(
            ops(&input(absolute, 0, 0, 0), true),
            Some(vec![Op::Absolute(1, 1)])
        );
        assert_eq!(
            ops(&input(absolute, -5, 70000, 0), true),
            Some(vec![Op::Absolute(1, 32767)])
        );
    }

    #[test]
    fn every_step_at_once_fits_the_fixed_buffer_in_send_order() {
        // A move and every button down and up, both extended buttons and both wheels in
        // one INPUT: the most steps there are, in the order SendInput would carry them.
        let flags = MOUSEEVENTF_MOVE
            | MOUSEEVENTF_LEFTDOWN
            | MOUSEEVENTF_LEFTUP
            | MOUSEEVENTF_RIGHTDOWN
            | MOUSEEVENTF_RIGHTUP
            | MOUSEEVENTF_MIDDLEDOWN
            | MOUSEEVENTF_MIDDLEUP
            | MOUSEEVENTF_XDOWN
            | MOUSEEVENTF_XUP
            | MOUSEEVENTF_WHEEL
            | MOUSEEVENTF_HWHEEL;
        assert_eq!(
            ops(
                &input(flags, 2, 1, XBUTTON1 as u32 | XBUTTON2 as u32),
                false
            ),
            Some(vec![
                Op::Motion(2, 1),
                Op::Button(virtual_hid::button::LEFT, true),
                Op::Button(virtual_hid::button::LEFT, false),
                Op::Button(virtual_hid::button::RIGHT, true),
                Op::Button(virtual_hid::button::RIGHT, false),
                Op::Button(virtual_hid::button::MIDDLE, true),
                Op::Button(virtual_hid::button::MIDDLE, false),
                Op::Button(virtual_hid::button::BACK, true),
                Op::Button(virtual_hid::button::FORWARD, true),
                Op::Button(virtual_hid::button::BACK, false),
                Op::Button(virtual_hid::button::FORWARD, false),
                Op::Scroll(3, false),
                Op::Scroll(3, true),
            ])
        );
    }

    #[test]
    fn a_device_that_is_not_plugged_in_takes_nothing() {
        static UNUSED: Slot<HidMouse> = Slot::new("test mouse");
        assert!(!UNUSED.ready());
        assert_eq!(UNUSED.with(|mouse| mouse.motion(1, 1)), None);
        UNUSED.acquire();
        UNUSED.release();
        UNUSED.release();
        assert!(!UNUSED.ready());
    }

    #[test]
    fn input_waits_until_windows_delivers_the_first_reports() {
        // Raw input saw the first report 98-112 ms after Windows first asked for one.
        assert!(!settled(Duration::ZERO));
        assert!(!settled(Duration::from_millis(112)));
        assert!(settled(SETTLE));
        assert!(settled(Duration::from_secs(5)));
    }

    #[test]
    fn release_does_not_clobber_plugging_and_no_driver_is_cached() {
        static SLOT: Slot<HidMouse> = Slot::new("test mouse");
        SLOT.acquire();
        SLOT.inner.lock().unwrap().state = State::Plugging;
        SLOT.release();
        assert!(matches!(SLOT.inner.lock().unwrap().state, State::Plugging));

        SLOT.inner.lock().unwrap().state = State::NoDriver { at: Instant::now() };
        assert_eq!(SLOT.plug(|| HidMouse::new("TEST")), Availability::NoDriver);
        SLOT.release();
        assert!(matches!(SLOT.inner.lock().unwrap().state, State::Unplugged));
    }

    #[test]
    fn ready_fast_path_avoids_locking_inner_mutex() {
        static SLOT: Slot<HidMouse> = Slot::new("test mouse");
        // Unplugged (`plugged == false`, `ready_flag == false`): does not lock `inner`.
        {
            let _held = SLOT.inner.lock().unwrap();
            assert!(!SLOT.ready());
        }
        // Steady-state settled (`ready_flag == true`): does not lock `inner`.
        SLOT.ready_flag.store(true, Ordering::Release);
        {
            let _held = SLOT.inner.lock().unwrap();
            assert!(SLOT.ready());
        }
        // Unplugging via `with` when not plugged clears `ready_flag`.
        assert_eq!(SLOT.with(|_| ()), None);
        assert!(!SLOT.ready());
    }

    #[test]
    fn plug_clears_ready_flag_and_ready_serializes_against_inner_lock() {
        use std::sync::mpsc;

        static PLUG_SLOT: Slot<HidMouse> = Slot::new("test plug mouse");
        PLUG_SLOT.ready_flag.store(true, Ordering::Release);
        PLUG_SLOT.plugged.store(true, Ordering::Release);
        let mut saw_clean_plugging = false;
        let availability = PLUG_SLOT.plug_with_exe(
            || HidMouse::new("TEST"),
            || {
                saw_clean_plugging = !PLUG_SLOT.ready_flag.load(Ordering::Acquire)
                    && !PLUG_SLOT.plugged.load(Ordering::Acquire)
                    && !PLUG_SLOT.ready()
                    && matches!(PLUG_SLOT.inner.lock().unwrap().state, State::Plugging);
                None
            },
        );
        assert_eq!(availability, Availability::NoDriver);
        assert!(
            saw_clean_plugging,
            "entering State::Plugging must clear ready_flag and plugged under inner lock"
        );
        assert!(!PLUG_SLOT.ready());

        // When `plugged` is true and `ready_flag` is false, `ready()` must acquire `inner`
        // (and hold it across any `ready_flag` update) instead of racing an unplug transition.
        static RACE_SLOT: Slot<HidMouse> = Slot::new("test race mouse");
        RACE_SLOT.plugged.store(true, Ordering::Release);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let guard = RACE_SLOT.inner.lock().unwrap();
        let worker = std::thread::spawn(move || {
            entered_tx.send(()).unwrap();
            let result = RACE_SLOT.ready();
            done_tx.send(result).unwrap();
        });
        entered_rx.recv().unwrap();
        assert!(
            done_rx.recv_timeout(Duration::from_millis(30)).is_err(),
            "ready() slow path must wait for inner lock"
        );
        // Simulate an unplug transition while holding `inner`.
        RACE_SLOT.ready_flag.store(false, Ordering::Release);
        RACE_SLOT.plugged.store(false, Ordering::Release);
        drop(guard);
        let result = done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("ready() completes after inner lock releases");
        worker.join().unwrap();
        assert!(!result);
        assert!(!RACE_SLOT.ready_flag.load(Ordering::Acquire));
    }

    #[test]
    fn suppressed_cursor_wake_triggers_on_suppression_or_mouseless_desktop() {
        assert!(!should_wake_suppressed_cursor(0, true));
        assert!(!should_wake_suppressed_cursor(CURSOR_SHOWING.0, true));
        assert!(should_wake_suppressed_cursor(CURSOR_SUPPRESSED.0, true));
        assert!(should_wake_suppressed_cursor(
            CURSOR_SHOWING.0 | CURSOR_SUPPRESSED.0,
            true
        ));
        assert!(should_wake_suppressed_cursor(CURSOR_SHOWING.0, false));
        assert!(should_wake_suppressed_cursor(CURSOR_SUPPRESSED.0, false));

        let move_only = [INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 5,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }];
        let click_only = [INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_LEFTDOWN,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }];
        assert!(has_mouse_move(&move_only));
        assert!(!has_mouse_move(&click_only));
        assert!(!has_mouse_move(&[]));
        assert!(has_relative_mouse_move(&move_only));
        assert!(!has_absolute_mouse_move(&move_only));

        let abs_move = [INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 32768,
                    dy: 32768,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }];
        let key_down = [INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0x41),
                    wScan: 0x1E,
                    dwFlags: KEYBD_EVENT_FLAGS(0),
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }];
        let key_up = [INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0x41),
                    wScan: 0x1E,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }];
        assert!(has_absolute_mouse_move(&abs_move));
        assert!(!has_relative_mouse_move(&abs_move));

        // Vanish wake only fires when `GetCursorInfo` succeeds and reports `CURSOR_SHOWING == 0`,
        // vanish is pending after typing, and Windows' SPI_GETMOUSEVANISH is enabled.
        assert!(!should_wake_cursor(
            Some(CURSOR_SHOWING.0),
            true,
            true,
            true
        ));
        assert!(!should_wake_cursor(Some(0), true, false, true));
        assert!(!should_wake_cursor(Some(0), true, true, false));
        assert!(!should_wake_cursor(None, true, true, true));
        assert!(should_wake_cursor(None, false, false, false));
        assert!(should_wake_cursor(Some(0), true, true, true));
        assert!(should_wake_cursor(
            Some(CURSOR_SUPPRESSED.0),
            true,
            false,
            false
        ));

        // Key-down arms vanish wake with timestamp; key-up and absolute moves preserve it;
        // relative moves clear it.
        let t0 = Instant::now();
        assert_eq!(
            update_vanish_wake_pending(VanishWake::Idle, &key_down, t0),
            VanishWake::AfterKeyDown(t0)
        );
        assert_eq!(
            update_vanish_wake_pending(VanishWake::Idle, &key_up, t0),
            VanishWake::Idle
        );
        assert_eq!(
            update_vanish_wake_pending(VanishWake::AfterKeyDown(t0), &abs_move, t0),
            VanishWake::AfterKeyDown(t0)
        );
        assert_eq!(
            update_vanish_wake_pending(VanishWake::AfterKeyDown(t0), &move_only, t0),
            VanishWake::Idle
        );

        // Immediately after a key-down, if `GetCursorInfo` still sees `CURSOR_SHOWING`, stay
        // armed across the async VHF grace window, then wake once hidden or disarm after grace.
        assert_eq!(
            resolve_vanish_wake(
                VanishWake::AfterKeyDown(t0),
                Some(CURSOR_SHOWING.0),
                t0 + Duration::from_millis(5)
            ),
            (false, VanishWake::AfterKeyDown(t0))
        );
        assert_eq!(
            resolve_vanish_wake(
                VanishWake::AfterKeyDown(t0),
                Some(0),
                t0 + Duration::from_millis(10)
            ),
            (true, VanishWake::Idle)
        );
        assert_eq!(
            resolve_vanish_wake(
                VanishWake::AfterKeyDown(t0),
                Some(CURSOR_SHOWING.0),
                t0 + VANISH_KEY_GRACE
            ),
            (true, VanishWake::Idle)
        );
        assert_eq!(
            resolve_vanish_wake(VanishWake::Armed, Some(CURSOR_SHOWING.0), t0),
            (true, VanishWake::Idle)
        );
    }

    #[test]
    fn mouse_keys_fallback_skips_when_cursor_wake_users_already_released() {
        let saved = Mutex::new(None);
        let users = AtomicUsize::new(0);
        let mut set_called = false;
        enable_mouse_keys_fallback_in(
            &saved,
            &users,
            |_| true,
            |_| {
                set_called = true;
                true
            },
            |_| {},
        );
        assert!(!set_called);
        assert!(saved.lock().unwrap().is_none());
    }

    #[test]
    fn mouse_keys_fallback_serializes_concurrent_enable_and_restore() {
        use std::sync::{Arc, atomic::AtomicBool, mpsc};

        let saved = Arc::new(Mutex::new(None));
        let users = Arc::new(AtomicUsize::new(1));
        let os_mouse_keys = Arc::new(Mutex::new(MOUSEKEYS {
            cbSize: size_of::<MOUSEKEYS>() as u32,
            ..Default::default()
        }));

        let (enable_entered_tx, enable_entered_rx) = mpsc::channel();
        let (allow_enable_finish_tx, allow_enable_finish_rx) = mpsc::channel();
        let (restore_started_tx, restore_started_rx) = mpsc::channel();
        let restore_completed = Arc::new(AtomicBool::new(false));

        let saved_en = saved.clone();
        let users_en = users.clone();
        let os_en = os_mouse_keys.clone();
        let enabler = std::thread::spawn(move || {
            enable_mouse_keys_fallback_in(
                &saved_en,
                &users_en,
                |mk| {
                    *mk = *os_en.lock().unwrap();
                    true
                },
                |mk| {
                    enable_entered_tx.send(()).unwrap();
                    allow_enable_finish_rx.recv().unwrap();
                    *os_en.lock().unwrap() = *mk;
                    true
                },
                |_| {},
            );
        });

        enable_entered_rx.recv().unwrap();

        // Stream exits concurrently while `enable_mouse_keys_fallback_in` is inside SPI_SETMOUSEKEYS.
        users.store(0, Ordering::Release);
        let saved_re = saved.clone();
        let os_re = os_mouse_keys.clone();
        let done_flag = restore_completed.clone();
        let restorer = std::thread::spawn(move || {
            restore_started_tx.send(()).unwrap();
            restore_mouse_keys_in(&saved_re, |mk| {
                *os_re.lock().unwrap() = *mk;
                true
            });
            done_flag.store(true, Ordering::Release);
        });

        restore_started_rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(30));
        assert!(
            !restore_completed.load(Ordering::Acquire),
            "restore must serialize behind SAVED_MOUSE_KEYS while enable is in flight"
        );

        allow_enable_finish_tx.send(()).unwrap();
        enabler.join().unwrap();
        restorer.join().unwrap();

        assert!(restore_completed.load(Ordering::Acquire));
        assert_eq!(
            os_mouse_keys.lock().unwrap().dwFlags & MKF_MOUSEKEYSON,
            0,
            "Windows Mouse Keys must be restored OFF after concurrent stream exit"
        );
        assert!(saved.lock().unwrap().is_none());
    }

    #[test]
    fn mouse_keys_fallback_populates_valid_nonzero_speed_fields() {
        let saved = Mutex::new(None);
        let users = AtomicUsize::new(1);
        let mut applied = MOUSEKEYS::default();
        enable_mouse_keys_fallback_in(
            &saved,
            &users,
            |mk| {
                mk.dwFlags = 0;
                mk.iMaxSpeed = 0;
                mk.iTimeToMaxSpeed = 0;
                true
            },
            |mk| {
                applied = *mk;
                true
            },
            |_| {},
        );
        assert_ne!(applied.dwFlags & MKF_MOUSEKEYSON, 0);
        assert_ne!(applied.dwFlags & MKF_AVAILABLE, 0);
        assert!(applied.iMaxSpeed >= 10);
        assert!(applied.iTimeToMaxSpeed >= 1000);
    }

    #[test]
    fn mouse_keys_journal_round_trips_every_field_windows_reports() {
        // `windows` 0.62's MOUSEKEYS has iCtrlSpeed and no iTime2MaxSpeed;
        // the journal must carry the real fields so crash recovery restores
        // exactly what was replaced, Ctrl speed included.
        let saved = MOUSEKEYS {
            cbSize: size_of::<MOUSEKEYS>() as u32,
            dwFlags: 0x01,
            iMaxSpeed: 20,
            iTimeToMaxSpeed: 2000,
            iCtrlSpeed: 30,
            dwReserved1: 0,
            dwReserved2: 0,
        };
        let journal = MouseKeysJournal::from_mouse_keys(&saved);
        assert_eq!(journal.ctrl_speed, 30);
        let json = serde_json::to_string(&journal).unwrap();
        assert!(json.contains("\"ctrl_speed\":30"), "{json}");
        let restored: MouseKeysJournal = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, journal);
        let keys = restored.to_mouse_keys();
        assert_eq!(keys.cbSize, size_of::<MOUSEKEYS>() as u32);
        assert_eq!(keys.dwFlags, saved.dwFlags);
        assert_eq!(keys.iMaxSpeed, saved.iMaxSpeed);
        assert_eq!(keys.iTimeToMaxSpeed, saved.iTimeToMaxSpeed);
        assert_eq!(keys.iCtrlSpeed, saved.iCtrlSpeed);
    }
}
