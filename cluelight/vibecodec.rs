//! Optional, session-local VBC2 adapter. The DLL is shared with ClueHost.
//! Only the application directory is trusted. Never use a launch parameter
//! or the current working directory to resolve executable code.
use crate::capture::GpuImage;
use crate::encoder::{Encoded, Unit};
use anyhow::{Context, Result, ensure};
use libloading::os::windows::Library;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Instant;
use windows::core::Interface;

type Open = unsafe extern "C" fn(*const u16, u32, u32, u32, u32) -> *mut c_void;
type Encode = unsafe extern "C" fn(*mut c_void, *mut c_void, i32, *mut u8, u32) -> i32;
type Close = unsafe extern "C" fn(*mut c_void);

struct Api {
    open: Open,
    encode: Encode,
    close: Close,
    _library: Library,
}

fn directory() -> Result<PathBuf> {
    Ok(std::env::current_exe()?
        .parent()
        .context("missing executable directory")?
        .join("vibecodec"))
}

impl Api {
    fn load() -> Result<Self> {
        let dir = directory()?;
        for name in [
            "search",
            "refine",
            "analyze",
            "threshold",
            "pack",
            "restore",
            "restore16",
            "palette",
            "unpalette",
            "intra",
            "refresh",
            "nv12in",
            "nv12out",
        ] {
            ensure!(
                dir.join("shaders").join(format!("{name}.spv")).is_file(),
                "missing VBC2 shader {name}"
            );
        }
        // SAFETY: administrator-installed x64 adapter with a versioned C ABI.
        // Resolve dependencies only beside the library and in System32.
        unsafe {
            let lib = Library::load_with_flags(dir.join("vbc2host.dll"), 0x100 | 0x800)?;
            Ok(Self {
                open: *lib.get::<Open>(b"vbc2_open_v3\0")?,
                encode: *lib.get::<Encode>(b"vbc2_encode_v3\0")?,
                close: *lib.get::<Close>(b"vbc2_close_v3\0")?,
                _library: lib,
            })
        }
    }
}

pub fn available() -> bool {
    static READY: OnceLock<bool> = OnceLock::new();
    *READY.get_or_init(|| Api::load().is_ok())
}

pub struct Encoder {
    api: Api,
    state: *mut c_void,
}

impl Encoder {
    pub fn open(width: u32, height: u32, fps: u32, kbps: u32) -> Result<Self> {
        let api = Api::load()?;
        let shaders: Vec<u16> = directory()?
            .join("shaders")
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        // SAFETY: open reads the terminated string only during the call.
        let state = unsafe { (api.open)(shaders.as_ptr(), width, height, fps, kbps) };
        ensure!(!state.is_null(), "failed to create the VBC2 Vulkan encoder");
        tracing::info!(width, height, fps, kbps, "VBC2 encoder active");
        Ok(Self { api, state })
    }

    pub fn encode(&mut self, image: &GpuImage, refresh: bool) -> Result<Vec<Encoded>> {
        let begin = Instant::now();
        if let Some(ready) = &image.ready {
            ready.wait()?;
        }
        image.order_d3d11()?;
        let mut bytes = vec![0; 360_016];
        // SAFETY: the picture owns its D3D11 texture for the entire synchronous
        // call and the DLL cannot retain the writable output slice.
        let size = unsafe {
            (self.api.encode)(
                self.state,
                image.texture.as_raw(),
                i32::from(refresh),
                bytes.as_mut_ptr(),
                bytes.len() as u32,
            )
        };
        // The adapter preserves a pending IDR across a late readback.
        if size == 0 {
            return Ok(Vec::new());
        }
        ensure!((17..=360_016).contains(&size), "VBC2 encode failed");
        bytes.truncate(size as usize);
        let idr = bytes[8] == 5;
        ensure!(!refresh || idr, "VBC2 recovery picture missing");
        Ok(vec![Encoded {
            bytes,
            framing: None,
            unit: Unit::Whole,
            idr,
            after_invalidation: false,
            ltr_marked: false,
            frame_cap_bytes: None,
            reencoded: false,
            frame_cap_target: None,
            latency: Some(begin.elapsed()),
            presentation: Some(image.captured),
        }])
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: the session uniquely owns the handle. Api outlives close.
        unsafe { (self.api.close)(self.state) };
    }
}
