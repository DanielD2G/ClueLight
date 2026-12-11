//! Windows' API for its Xbox mode ("gaming full screen experience", `gamingexperience.h` in the
//! Windows SDK). It is loaded by name because older Windows builds do not have it.

use std::sync::mpsc;
use std::time::Duration;
use windows_sys::Win32::Foundation::BOOL;
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

/// What `GetProcAddress` hands out, whatever the real signature is.
type Raw = unsafe extern "system" fn() -> isize;
type Query = unsafe extern "system" fn() -> BOOL;
type Set = unsafe extern "system" fn(BOOL) -> i32;

/// What Windows says about its Xbox mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub supported: bool,
    pub can_set: bool,
    pub active: bool,
}

#[derive(Clone, Copy)]
pub struct Fse {
    supported: Query,
    active: Query,
    can_set: Query,
    set: Set,
}

/// The request to switch the mode did not finish in time, or Windows refused it (HRESULT).
#[derive(Debug, PartialEq, Eq)]
pub enum SetError {
    TimedOut,
    Refused(i32),
}

impl Fse {
    /// `None` when this Windows build does not have the API.
    pub fn load() -> Option<Self> {
        let name: Vec<u16> = "api-ms-win-gaming-experience-l1-1-0.dll\0"
            .encode_utf16()
            .collect();
        // SAFETY: the name is NUL-terminated; the library stays loaded for the process lifetime,
        // so the function pointers taken from it stay valid.
        unsafe {
            let lib = LoadLibraryExW(
                name.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if lib.is_null() {
                return None;
            }
            let find = |symbol: &[u8]| GetProcAddress(lib, symbol.as_ptr());
            Some(Self {
                supported: std::mem::transmute::<Raw, Query>(find(
                    b"IsGamingFullScreenExperienceSupported\0",
                )?),
                active: std::mem::transmute::<Raw, Query>(find(
                    b"IsGamingFullScreenExperienceActive\0",
                )?),
                can_set: std::mem::transmute::<Raw, Query>(find(
                    b"CanSetGamingFullScreenExperience\0",
                )?),
                set: std::mem::transmute::<Raw, Set>(find(b"SetGamingFullScreenExperience\0")?),
            })
        }
    }

    pub fn active(&self) -> bool {
        // SAFETY: a parameterless query of the loaded API.
        unsafe { (self.active)() != 0 }
    }

    pub fn status(&self) -> Status {
        // SAFETY: parameterless queries of the loaded API.
        unsafe {
            Status {
                supported: (self.supported)() != 0,
                can_set: (self.can_set)() != 0,
                active: (self.active)() != 0,
            }
        }
    }

    /// Asks Windows to enter (`true`) or leave (`false`) the mode. Windows may show a
    /// confirmation the first time, and the call only returns once it is answered: past
    /// `timeout` the request is given up, so a stream is never left waiting on a dialog that
    /// nobody can see yet.
    pub fn set(&self, active: bool, timeout: Duration) -> Result<(), SetError> {
        let set = self.set;
        let (done, result) = mpsc::channel();
        std::thread::spawn(move || {
            // SAFETY: the documented signature, HRESULT SetGamingFullScreenExperience(BOOL).
            let _ = done.send(unsafe { set(BOOL::from(active)) });
        });
        match result.recv_timeout(timeout) {
            Ok(hresult) if hresult >= 0 => Ok(()),
            Ok(hresult) => Err(SetError::Refused(hresult)),
            Err(_) => Err(SetError::TimedOut),
        }
    }
}
