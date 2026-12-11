//! ClueLight: enter a device's pairing PIN from this PC, without the web console.
//!
//! ClueHost addition to Rubylight (2026-12-11); see `docs/rubylight-base.md` in the ClueHost
//! repository. It serves the named pipe `\\.\pipe\ClueHost.Pairing`, which ClueHost's
//! `cluehostctl.exe pin <PIN>` talks to, so that a person or a test agent on this PC can pair a
//! Moonlight device without the console's password.
//!
//! Only this PC reaches it:
//! - the pipe refuses remote clients (`PIPE_REJECT_REMOTE_CLIENTS`), and its access list denies
//!   network logons and admits only SYSTEM, Administrators and users signed in at this PC;
//! - each caller is checked again when it connects: a client that Windows says is on another
//!   computer is refused.
//!
//! A PIN goes to the one pending Moonlight pairing request (named with `device` when several
//! wait), as a PIN typed in the console does. The host cannot tell a wrong PIN beforehand (the
//! device made it up); a wrong one fails the pairing handshake, and the device asks again. The
//! paired device gets the "Play games" access unless the caller asks for another; browser
//! (WebRTC) requests are left to the console, which sets their access itself.

use crate::state::{Host, PendingPin, Shared};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::os::windows::io::AsRawHandle;
use std::sync::PoisonError;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{NamedPipeServer, PipeMode, ServerOptions};

/// The pipe `cluehostctl.exe` connects to.
pub const PIPE_NAME: &str = r"\\.\pipe\ClueHost.Pairing";
/// Deny network logons; full access for SYSTEM and Administrators; read and write for users
/// signed in at this PC (interactive), which is how `cluehostctl.exe` runs.
const PIPE_SDDL: &str = "D:P(D;;GA;;;NU)(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)";
/// A request is one short JSON line.
const REQUEST_LIMIT: usize = 4096;
/// A caller that says nothing in this time is dropped.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a pairing request waits for its PIN, as in the console's `/api/pin`.
const PENDING_LIFETIME: Duration = Duration::from_secs(300);
/// The access a device paired this way gets unless the caller asks for another.
pub const DEFAULT_ACCESS: &str = "play";
/// Windows' answer when the pipe's client is on this computer.
const ERROR_PIPE_LOCAL: i32 = 229;

/// What `cluehostctl.exe pin` sends.
#[derive(Deserialize, Serialize, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct PinRequest {
    /// The four digits the device shows.
    pub pin: String,
    /// The name the paired device gets; empty keeps the name it asked with.
    #[serde(default)]
    pub name: String,
    /// The pending request to answer, by the name it asked with or its ID; empty when only one
    /// waits.
    #[serde(default)]
    pub device: String,
    /// `play` (default), `view` or `all`, as in the console.
    #[serde(default)]
    pub access: String,
}

/// The host's answer, one JSON line.
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct PinReply {
    pub status: bool,
    /// The paired device's name, when the PIN was sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Serve the pipe for as long as the host runs.
pub async fn serve(h: Shared) {
    if let Err(error) = run(h).await {
        tracing::error!(error = %format!("{error:#}"), pipe = PIPE_NAME, "ClueHost's local pairing pipe stopped; cluehostctl pin will not reach the host");
    }
}

async fn run(h: Shared) -> Result<()> {
    let security = Security::new()?;
    let mut server = security.create(true)?;
    loop {
        server.connect().await?;
        let client = std::mem::replace(&mut server, security.create(false)?);
        let h = h.clone();
        tokio::spawn(async move {
            if let Err(error) = answer(&h, client).await {
                tracing::debug!(error = %format!("{error:#}"), "local pairing pipe: a caller was dropped");
            }
        });
    }
}

async fn answer(h: &Host, mut client: NamedPipeServer) -> Result<()> {
    let checked = caller(&client);
    let reply = match checked {
        Err(refusal) => {
            tracing::warn!(%refusal, "local pairing pipe: caller refused");
            refused(refusal)
        }
        Ok(pid) => match tokio::time::timeout(REQUEST_TIMEOUT, read_request(&mut client)).await {
            Err(_) => refused("no request arrived in time".into()),
            Ok(Err(error)) => refused(format!("{error:#}")),
            Ok(Ok(request)) => match submit(h, &request) {
                Ok(device) => {
                    tracing::info!(%device, caller_pid = pid, access = access(&request), "pairing PIN entered on this PC with cluehostctl");
                    PinReply {
                        status: true,
                        device: Some(device),
                        error: None,
                    }
                }
                Err(error) => {
                    let error = format!("{error:#}");
                    tracing::info!(%error, caller_pid = pid, "pairing PIN from cluehostctl refused");
                    refused(error)
                }
            },
        },
    };
    let mut line = serde_json::to_vec(&reply)?;
    line.push(b'\n');
    client.write_all(&line).await?;
    client.flush().await?;
    Ok(())
}

fn refused(error: String) -> PinReply {
    PinReply {
        status: false,
        device: None,
        error: Some(error),
    }
}

async fn read_request(client: &mut NamedPipeServer) -> Result<PinRequest> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 512];
    while !bytes.contains(&b'\n') {
        let read = client.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
        ensure!(bytes.len() <= REQUEST_LIMIT, "the request is too long");
    }
    let line = bytes.split(|b| *b == b'\n').next().unwrap_or_default();
    serde_json::from_slice(line).context("the request is not a PIN request")
}

fn access(request: &PinRequest) -> &str {
    if request.access.is_empty() {
        DEFAULT_ACCESS
    } else {
        &request.access
    }
}

/// Send the PIN to the pending request it is for; returns the paired device's name.
pub fn submit(h: &Host, request: &PinRequest) -> Result<String> {
    ensure!(
        request.pin.len() == 4 && request.pin.bytes().all(|c| c.is_ascii_digit()),
        "the PIN must be four digits"
    );
    if !request.name.is_empty() {
        butterpollo_crypto::pairing::validate_device_name(&request.name)?;
    }
    let permission = butterpollo_session::state::pairing_access(access(request))?;
    let mut pins = h.pins.lock().unwrap_or_else(PoisonError::into_inner);
    pins.retain(|id, pending| {
        let alive = pending.created.elapsed() < PENDING_LIFETIME;
        if !alive {
            butterpollo_win_io::tray::pairing_request_ended(id);
        }
        alive
    });
    let key = choose(&pins, &request.device)?;
    let pending = pins
        .remove(&key)
        .context("the pairing request no longer exists")?;
    let name = if request.name.is_empty() {
        pending.name
    } else {
        request.name.clone()
    };
    pending
        .sender
        .send((request.pin.clone(), name.clone(), permission, None))
        .map_err(|_| anyhow::anyhow!("the pairing request expired"))?;
    Ok(name)
}

/// The pending Moonlight request a PIN is for: the only one, or the one `device` names (by the
/// name it asked with, case ignored, or by its ID).
fn choose(pins: &BTreeMap<String, PendingPin>, device: &str) -> Result<String> {
    let moonlight: Vec<(&String, &PendingPin)> = pins
        .iter()
        .filter(|(_, pending)| !pending.certificate.is_empty())
        .collect();
    let browsers = pins.len() - moonlight.len();
    let names = || {
        moonlight
            .iter()
            .map(|(_, pending)| pending.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let device = device.trim();
    let matching: Vec<&String> = moonlight
        .iter()
        .filter(|(id, pending)| {
            device.is_empty() || *id == device || pending.name.eq_ignore_ascii_case(device)
        })
        .map(|(id, _)| *id)
        .collect();
    match matching.as_slice() {
        [id] => Ok((*id).clone()),
        [] if moonlight.is_empty() && browsers > 0 => {
            bail!("only a browser is waiting to pair; pair it in the console")
        }
        [] if moonlight.is_empty() => bail!("no device is waiting for a PIN"),
        [] => bail!(
            "no waiting device is called {device:?}; waiting: {}",
            names()
        ),
        _ if device.is_empty() => bail!(
            "several devices are waiting; name one with --device: {}",
            names()
        ),
        _ => bail!("several waiting devices are called {device:?}; use the request ID"),
    }
}

/// The client's process ID, if the client is on this PC; why it is refused otherwise.
fn caller(client: &NamedPipeServer) -> Result<u32, String> {
    let handle = client.as_raw_handle();
    let mut name = [0u16; 256];
    // SAFETY: `handle` is the connected pipe, open while `client` lives; `name` is a live buffer
    // of the size passed in bytes.
    let found = unsafe {
        GetNamedPipeClientComputerNameW(handle, name.as_mut_ptr(), (name.len() * 2) as u32)
    };
    let computer = if found != 0 {
        let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
        Ok(String::from_utf16_lossy(&name[..end]))
    } else {
        Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(0))
    };
    let this_pc = std::env::var("COMPUTERNAME").unwrap_or_default();
    judge_caller(computer, &this_pc)?;
    let mut pid = 0;
    // SAFETY: as above; `pid` is a live local.
    if unsafe { GetNamedPipeClientProcessId(handle, &mut pid) } == 0 {
        return Err("Windows did not say which process is calling".into());
    }
    Ok(pid)
}

/// A caller is local when Windows says the pipe is local, or names this PC as the client's
/// computer. Any other computer, or no answer, is refused.
fn judge_caller(computer: Result<String, i32>, this_pc: &str) -> Result<(), String> {
    match computer {
        Err(ERROR_PIPE_LOCAL) => Ok(()),
        Ok(name) if !this_pc.is_empty() && name.eq_ignore_ascii_case(this_pc) => Ok(()),
        Ok(name) => Err(format!("a caller on another computer ({name}) is refused")),
        Err(code) => Err(format!(
            "Windows could not say where the caller is (error {code})"
        )),
    }
}

/// The pipe's security descriptor, made once from [`PIPE_SDDL`].
struct Security(*mut c_void);

// SAFETY: the descriptor is plain memory that Windows only reads; it is freed once, in `drop`.
unsafe impl Send for Security {}

impl Security {
    fn new() -> Result<Self> {
        let sddl: Vec<u16> = PIPE_SDDL.encode_utf16().chain([0]).collect();
        let mut descriptor = std::ptr::null_mut();
        // SAFETY: `sddl` is NUL-terminated and outlives the call; `descriptor` receives memory
        // that `drop` frees.
        let converted = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        };
        ensure!(
            converted != 0,
            "the pairing pipe's access list: {}",
            std::io::Error::last_os_error()
        );
        Ok(Self(descriptor))
    }

    fn create(&self, first: bool) -> Result<NamedPipeServer> {
        let mut attributes = SecurityAttributes {
            length: std::mem::size_of::<SecurityAttributes>() as u32,
            descriptor: self.0,
            inherit: 0,
        };
        // SAFETY: `attributes` is a valid SECURITY_ATTRIBUTES whose descriptor lives as long as
        // `self`; Windows copies it while creating the pipe.
        let server = unsafe {
            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .pipe_mode(PipeMode::Byte)
                .create_with_security_attributes_raw(
                    PIPE_NAME,
                    (&mut attributes as *mut SecurityAttributes).cast(),
                )
        };
        server.with_context(|| format!("create {PIPE_NAME}"))
    }
}

impl Drop for Security {
    fn drop(&mut self) {
        // SAFETY: `self.0` was allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW
        // and is freed once.
        unsafe { LocalFree(self.0) };
    }
}

#[repr(C)]
struct SecurityAttributes {
    length: u32,
    descriptor: *mut c_void,
    inherit: i32,
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        sddl: *const u16,
        revision: u32,
        descriptor: *mut *mut c_void,
        size: *mut u32,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LocalFree(memory: *mut c_void) -> *mut c_void;
    fn GetNamedPipeClientComputerNameW(pipe: *mut c_void, name: *mut u16, size: u32) -> i32;
    fn GetNamedPipeClientProcessId(pipe: *mut c_void, pid: *mut u32) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use tokio::sync::oneshot;

    fn pending(
        name: &str,
        moonlight: bool,
    ) -> (PendingPin, oneshot::Receiver<crate::state::PinEntry>) {
        let (sender, receiver) = oneshot::channel();
        let pending = PendingPin {
            name: name.into(),
            certificate: if moonlight {
                "cert".into()
            } else {
                String::new()
            },
            address: "192.168.0.50".parse().unwrap(),
            created: Instant::now(),
            sender,
        };
        (pending, receiver)
    }

    fn request(pin: &str) -> PinRequest {
        PinRequest {
            pin: pin.into(),
            ..PinRequest::default()
        }
    }

    #[test]
    fn the_pin_goes_to_the_only_waiting_device_with_play_access() {
        let f = crate::state::test_support::Fixture::new();
        let (tablet, mut answer) = pending("Tablet", true);
        f.host
            .pins
            .lock()
            .unwrap()
            .insert("tablet-id".into(), tablet);
        let device = submit(&f.host, &request("1234")).unwrap();
        assert_eq!(device, "Tablet");
        let (pin, name, permission, _) = answer.try_recv().unwrap();
        assert_eq!((pin.as_str(), name.as_str()), ("1234", "Tablet"));
        assert_eq!(
            permission,
            butterpollo_session::state::pairing_access("play").unwrap()
        );
        assert!(f.host.pins.lock().unwrap().is_empty());
    }

    #[test]
    fn the_caller_names_the_device_and_its_access() {
        let f = crate::state::test_support::Fixture::new();
        let (tablet, mut answer) = pending("Moonlight", true);
        f.host.pins.lock().unwrap().insert("id".into(), tablet);
        let device = submit(
            &f.host,
            &PinRequest {
                pin: "0042".into(),
                name: "Lenovo tablet".into(),
                access: "view".into(),
                ..PinRequest::default()
            },
        )
        .unwrap();
        assert_eq!(device, "Lenovo tablet");
        let (_, name, permission, _) = answer.try_recv().unwrap();
        assert_eq!(name, "Lenovo tablet");
        assert_eq!(
            permission,
            butterpollo_session::state::pairing_access("view").unwrap()
        );
    }

    #[test]
    fn several_waiting_devices_need_one_named() {
        let f = crate::state::test_support::Fixture::new();
        let (phone, mut phone_answer) = pending("Phone", true);
        let (tablet, mut tablet_answer) = pending("Tablet", true);
        f.host.pins.lock().unwrap().insert("a".into(), phone);
        f.host.pins.lock().unwrap().insert("b".into(), tablet);
        let error = submit(&f.host, &request("1234")).unwrap_err().to_string();
        assert!(error.contains("--device") && error.contains("Phone") && error.contains("Tablet"));
        assert_eq!(f.host.pins.lock().unwrap().len(), 2, "nothing was answered");
        let device = submit(
            &f.host,
            &PinRequest {
                pin: "1234".into(),
                device: "tablet".into(),
                ..PinRequest::default()
            },
        )
        .unwrap();
        assert_eq!(device, "Tablet");
        assert!(tablet_answer.try_recv().is_ok());
        assert!(phone_answer.try_recv().is_err(), "the phone still waits");
        assert!(f.host.pins.lock().unwrap().contains_key("a"));
    }

    #[test]
    fn bad_requests_answer_nothing() {
        let f = crate::state::test_support::Fixture::new();
        let (tablet, mut answer) = pending("Tablet", true);
        f.host.pins.lock().unwrap().insert("id".into(), tablet);
        for bad in [
            request("123"),
            request("12a4"),
            request("12345"),
            PinRequest {
                pin: "1234".into(),
                access: "everything".into(),
                ..PinRequest::default()
            },
            PinRequest {
                pin: "1234".into(),
                device: "Phone".into(),
                ..PinRequest::default()
            },
        ] {
            assert!(submit(&f.host, &bad).is_err(), "{bad:?}");
        }
        assert!(answer.try_recv().is_err());
        assert_eq!(f.host.pins.lock().unwrap().len(), 1);
    }

    #[test]
    fn nothing_waiting_or_only_a_browser_is_refused() {
        let f = crate::state::test_support::Fixture::new();
        let error = submit(&f.host, &request("1234")).unwrap_err().to_string();
        assert!(error.contains("no device is waiting"), "{error}");
        let (browser, mut answer) = pending("Chrome", false);
        f.host.pins.lock().unwrap().insert("web".into(), browser);
        let error = submit(&f.host, &request("1234")).unwrap_err().to_string();
        assert!(error.contains("console"), "{error}");
        assert!(answer.try_recv().is_err());
    }

    #[test]
    fn a_caller_on_another_computer_is_refused() {
        assert_eq!(judge_caller(Err(ERROR_PIPE_LOCAL), "GAMING-PC"), Ok(()));
        assert_eq!(judge_caller(Ok("gaming-pc".into()), "GAMING-PC"), Ok(()));
        assert!(judge_caller(Ok("LAPTOP".into()), "GAMING-PC").is_err());
        assert!(judge_caller(Ok("GAMING-PC".into()), "").is_err());
        assert!(judge_caller(Err(5), "GAMING-PC").is_err());
    }

    #[test]
    fn the_pipe_denies_network_logons() {
        assert!(PIPE_SDDL.starts_with("D:P(D;;GA;;;NU)"));
        assert!(!PIPE_SDDL.contains(";;;WD)") && !PIPE_SDDL.contains(";;;AN)"));
        Security::new().unwrap();
    }

    #[test]
    fn requests_are_strict_json() {
        let parsed: PinRequest =
            serde_json::from_str(r#"{"pin":"1234","name":"Tablet","access":"play"}"#).unwrap();
        assert_eq!(
            (parsed.pin.as_str(), parsed.name.as_str()),
            ("1234", "Tablet")
        );
        assert!(serde_json::from_str::<PinRequest>(r#"{"pin":"1234","admin":true}"#).is_err());
    }
}
