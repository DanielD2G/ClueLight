//! Endpoint routing is shared by stream owners and restored after the last
//! owner, including host crashes. Capture-only sinks never alter defaults.

use anyhow::{Context, Result, bail};
use butterpollo_config::config::Config;
use butterpollo_session::session::AudioPreparation;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
#[cfg(test)]
use windows::core::GUID;
use windows::{Win32::Media::Audio::*, core::PCWSTR};

mod format;
pub mod hooks;
mod microphone;
pub mod notify;
mod policy;
mod watch;

use format::{
    FormatPolicy, apply_virtual_format, apply_virtual_format_with, sample_layout, valid_bits,
};
#[cfg(test)]
use format::{
    Sample, describe_format, fallback_channels, is_usable_virtual_format, virtual_format,
    virtual_formats,
};
pub use format::{restore_sink_format, set_sink_channels};
use microphone::microphone_owns_recording;
pub use microphone::{
    MicrophoneFormats, MicrophoneRoute, SavedDefaults, SteamMicrophoneGain,
    install_steam_microphone, match_steam_microphone_format, recover_microphone, steam_microphone,
};
#[cfg(test)]
use microphone::{
    check_matched, matching_playback_format, microphone_path, microphone_pending,
    restore_microphone_with, restore_saved_defaults, unity_cap,
};
#[cfg(test)]
use policy::PolicyVtbl;
pub use policy::{Endpoint, endpoints};
use policy::{
    Policy, ROLES, all_endpoints, all_endpoints_with_render, defaults_for, device_name,
    device_names, host_owned,
};
pub(crate) use policy::{defaults, device_id, find};
pub use watch::PendingRestoreWatch;

#[derive(Clone, Serialize, Deserialize)]
struct FormatChange {
    id: String,
    before: Vec<u8>,
    applied: Vec<u8>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Journal {
    before: [Option<String>; 3],
    applied: String,
    format: Option<FormatChange>,
    /// The recording defaults at stream start, put back for roles that a host
    /// endpoint (Steam Streaming Microphone) took during the stream.
    #[serde(default)]
    capture_before: [Option<String>; 3],
}
impl Journal {
    fn pending(&self) -> bool {
        !self.applied.is_empty()
            || self.format.is_some()
            || self.capture_before.iter().any(Option::is_some)
    }
}
struct Active {
    directory: PathBuf,
    sink: String,
    virtual_sink: bool,
    host_audio: bool,
    requested_sink: String,
    /// Whether this active route owns `audio-recovery.json` (false for `capture_only` routes,
    /// which never mutate defaults or overwrite a pending crash-recovery journal).
    owns_journal: bool,
    users: usize,
    /// The channels each stream asked for; the sink gets the most.
    channels: BTreeMap<u64, usize>,
}
/// The speaker layout for streams sharing the sink: the most channels any of
/// them asked for. Capture mixes down for the others; following the last
/// stream instead made two clients reformat the sink in turn, and each
/// reformat interrupted the other's audio.
fn shared_channels(requests: &BTreeMap<u64, usize>) -> Option<usize> {
    requests.values().copied().max()
}
static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);
pub struct Route {
    pub sink: String,
    directory: PathBuf,
    keep_default: bool,
    capture_only: bool,
    virtual_sink: bool,
    host_audio: bool,
    requested_sink: String,
    /// This stream's place among the users of the shared sink.
    id: u64,
}
static NEXT_ROUTE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
/// The id of a route that owns no device ([`Route::detached`]); real routes
/// start at 1.
const DETACHED: u64 = 0;
fn path(directory: &Path) -> PathBuf {
    directory.join("audio-recovery.json")
}
fn save(directory: &Path, journal: &Journal) -> Result<()> {
    butterpollo_session::state::write_json(&path(directory), journal)
}
trait RestoreBackend {
    fn defaults_for(&self, flow: EDataFlow) -> Result<[Option<String>; 3]>;
    fn set_default(&self, id: &str, role: ERole) -> Result<()>;
    fn format(&self, id: &str) -> Result<Vec<u8>>;
    fn set_format(&self, id: &str, format: &[u8]) -> Result<()>;
}

struct HostRestoreBackend(Policy);

impl RestoreBackend for HostRestoreBackend {
    fn defaults_for(&self, flow: EDataFlow) -> Result<[Option<String>; 3]> {
        defaults_for(flow)
    }
    fn set_default(&self, id: &str, role: ERole) -> Result<()> {
        self.0.set_default(id, role)
    }
    fn format(&self, id: &str) -> Result<Vec<u8>> {
        self.0.format(id)
    }
    fn set_format(&self, id: &str, format: &[u8]) -> Result<()> {
        self.0.set_format(id, format)
    }
}

fn restore(directory: &Path) -> Result<()> {
    restore_inner(directory, false)
}

fn restore_inner(directory: &Path, quiet_retry: bool) -> Result<()> {
    let file = path(directory);
    if !file.exists() {
        return Ok(());
    }
    let _com = crate::os_helpers::ComGuard::new()?;
    let policy = Policy::new()?;
    let all = all_endpoints();
    restore_with_logging(
        directory,
        &all,
        microphone_owns_recording(directory),
        &HostRestoreBackend(policy),
        quiet_retry,
    )
}

#[cfg(test)]
fn restore_with(
    directory: &Path,
    all: &[Endpoint],
    mic_owns_recording: bool,
    backend: &dyn RestoreBackend,
) -> Result<()> {
    restore_with_logging(directory, all, mic_owns_recording, backend, false)
}

fn restore_with_logging(
    directory: &Path,
    all: &[Endpoint],
    mic_owns_recording: bool,
    backend: &dyn RestoreBackend,
    quiet_retry: bool,
) -> Result<()> {
    let file = path(directory);
    if !file.exists() {
        return Ok(());
    }
    let mut journal: Journal = serde_json::from_slice(&std::fs::read(&file)?)?;
    if !journal.pending() {
        return Ok(());
    }
    // A role on the endpoint this host set, or on a Steam endpoint, goes back to
    // the user's device. A Steam endpoint is never restored to. (`applied` is
    // the user's own device when the stream plays on the host, so it only
    // marks the roles to switch.)
    let steam = |id: &str| host_owned(all, id);
    let switchable = |id: &str| id.eq_ignore_ascii_case(&journal.applied) || host_owned(all, id);
    // Every role and the format are tried: one device that is unavailable
    // (Bluetooth off, a TV's audio not back yet) must not leave the others.
    // Windows' IPolicyConfig::SetDefaultEndpoint can also return S_OK while
    // silently ignoring an unplugged/powered-off HDMI endpoint, leaving the
    // role on Steam Streaming Speakers (issue #200). Reading back the defaults
    // catches that so the journal stays pending until the endpoint returns or
    // the user selects another non-host device.
    let mut failed = None;
    let mut playback_failed = false;
    let mut restored = 0;
    let mut playback_after: Option<[Option<String>; 3]> = None;
    for (flow, direction, saved) in [
        (eRender, "playback", &journal.before),
        (eCapture, "recording", &journal.capture_before),
    ] {
        if flow == eCapture && mic_owns_recording {
            continue;
        }
        let current = match backend.defaults_for(flow) {
            Ok(current) => current,
            Err(error) => {
                if flow == eRender {
                    playback_failed = true;
                }
                failed.get_or_insert(error);
                continue;
            }
        };
        let targets = butterpollo_media_policy::audio_defaults::restore_targets(saved, steam);
        let mut attempted = Vec::new();
        for (index, target) in
            butterpollo_media_policy::audio_defaults::switches(&current, &targets, switchable)
        {
            let role = butterpollo_media_policy::audio_defaults::ROLE_NAMES[index];
            // An empty enumeration is a failed one, not proof every device
            // is absent: only skip when endpoints were actually listed.
            if !all.is_empty()
                && !all
                    .iter()
                    .any(|endpoint| endpoint.id.eq_ignore_ascii_case(&target))
            {
                // The saved device is not present (powered off or disabled; `all` holds only
                // active endpoints): don't call SetDefaultEndpoint for it. Windows fires
                // default-change notifications for the attempt even though nothing changes,
                // and the restore watcher would retry every debounce (250 ms) forever,
                // spamming default-device changes while the host runs (#259). The journal
                // stays pending; the endpoint's return (or the safety poll) retries it.
                if flow == eRender {
                    playback_failed = true;
                }
                failed.get_or_insert_with(|| {
                    anyhow::anyhow!(
                        "audio default ({direction} {role}) still waiting for its device to return"
                    )
                });
                continue;
            }
            match backend.set_default(&target, ROLES[index]) {
                Ok(()) => attempted.push((index, target)),
                Err(error) => {
                    if quiet_retry {
                        tracing::debug!(
                            direction,
                            role,
                            device = %device_name(all, Some(&target)),
                            error = %format!("{error:#}"),
                            "audio default could not be restored yet"
                        );
                    } else {
                        tracing::warn!(
                            direction,
                            role,
                            device = %device_name(all, Some(&target)),
                            error = %format!("{error:#}"),
                            "audio default could not be restored"
                        );
                    }
                    if flow == eRender {
                        playback_failed = true;
                    }
                    failed.get_or_insert(error.context("restoring the previous audio endpoint"));
                }
            }
        }
        if !attempted.is_empty() {
            match backend.defaults_for(flow) {
                Ok(after) => {
                    for (index, target) in attempted {
                        let role = butterpollo_media_policy::audio_defaults::ROLE_NAMES[index];
                        let actual = after[index].as_deref();
                        if actual.is_none() || actual.is_some_and(switchable) {
                            if quiet_retry {
                                tracing::debug!(
                                    direction,
                                    role,
                                    target = %device_name(all, Some(&target)),
                                    actual = %device_name(all, actual),
                                    "Windows kept the host audio endpoint after restore; still waiting for the previous device"
                                );
                            } else {
                                tracing::warn!(
                                    direction,
                                    role,
                                    target = %device_name(all, Some(&target)),
                                    actual = %device_name(all, actual),
                                    "Windows kept the host audio endpoint after restore; will retry when the previous device becomes active"
                                );
                            }
                            if flow == eRender {
                                playback_failed = true;
                            }
                            failed.get_or_insert_with(|| {
                                anyhow::anyhow!(
                                    "Windows kept the host audio endpoint ({direction} {role}) after restore"
                                )
                            });
                        } else {
                            restored += 1;
                            tracing::info!(
                                direction,
                                role,
                                device = %device_name(all, actual),
                                from = %device_name(all, current[index].as_deref()),
                                "audio default restored"
                            );
                        }
                    }
                    if flow == eRender {
                        playback_after = Some(after);
                    }
                }
                Err(error) => {
                    if quiet_retry {
                        tracing::debug!(
                            direction,
                            error = %format!("{error:#}"),
                            "could not verify restored audio defaults"
                        );
                    } else {
                        tracing::warn!(
                            direction,
                            error = %format!("{error:#}"),
                            "could not verify restored audio defaults"
                        );
                    }
                    if flow == eRender {
                        playback_failed = true;
                    }
                    failed.get_or_insert(error.context("verifying restored audio defaults"));
                }
            }
        } else if flow == eRender {
            playback_after = Some(current);
        }
    }
    let mut journal_dirty = false;
    if let Some(format) = &journal.format {
        let is_virtual = all.iter().any(|endpoint| {
            endpoint.id.eq_ignore_ascii_case(&format.id)
                && (endpoint.virtual_sink
                    || butterpollo_media_policy::audio_defaults::host_owned(
                        &endpoint.name,
                        &endpoint.adapter,
                    ))
        });
        if is_virtual {
            // Host-owned virtual sinks (e.g. Steam Streaming Speakers) stay idle once
            // Windows defaults return to the user's real speakers. Keeping their 48 kHz
            // mix format avoids the ~2 s `IPolicyConfig::SetDeviceFormat` stall on
            // teardown and lets the next launch hit the <1 ms format-match fast path.
            tracing::debug!(
                device = %device_name(all, Some(&format.id)),
                "retaining 48 kHz mix format on host-owned virtual sink across teardown"
            );
            journal.format = None;
            journal_dirty = true;
        } else {
            match backend.format(&format.id) {
                Ok(current) if current == format.before => {
                    // Already in the original format (including when before == applied):
                    // skip set_format so Windows does not emit property-change notifications
                    // and clear the format entry even if default-device restore still fails.
                    journal.format = None;
                    journal_dirty = true;
                }
                Ok(current) if current == format.applied => {
                    // Never reformat an endpoint that is still an active default playback
                    // device because restoring the previous speakers failed (e.g. HDMI TV off
                    // while a game is still running on the sink): changing the mix format
                    // invalidates running games' WASAPI clients (#226). When no playback
                    // default restore failed (e.g. a headless PC, a custom virtual sink that
                    // was already default, or a role that had no prior default), restore the
                    // saved format immediately so the journal clears cleanly.
                    let still_default = playback_failed
                        && playback_after.as_ref().is_none_or(|defaults| {
                            defaults
                                .iter()
                                .flatten()
                                .any(|id| id.eq_ignore_ascii_case(&format.id))
                        });
                    if still_default {
                        if quiet_retry {
                            tracing::debug!(
                                device = %device_name(all, Some(&format.id)),
                                "deferring audio format restore while endpoint is still an active default"
                            );
                        } else {
                            tracing::info!(
                                device = %device_name(all, Some(&format.id)),
                                "deferring audio format restore while endpoint is still an active default"
                            );
                        }
                        failed.get_or_insert_with(|| {
                            anyhow::anyhow!(
                                "deferred audio format restore while endpoint is still an active default"
                            )
                        });
                    } else {
                        match backend.set_format(&format.id, &format.before) {
                            Ok(()) => {
                                journal.format = None;
                                journal_dirty = true;
                            }
                            Err(error) => {
                                failed.get_or_insert(error);
                            }
                        }
                    }
                }
                Ok(_) => {
                    // Format was changed externally away from what this host applied; leave it
                    // untouched and stop tracking format restore on retries.
                    journal.format = None;
                    journal_dirty = true;
                }
                Err(error) => {
                    failed.get_or_insert(error);
                }
            }
        }
    }
    if !quiet_retry || restored > 0 || failed.is_none() {
        let playback = backend
            .defaults_for(eRender)
            .map(|d| device_names(all, &d))
            .unwrap_or_default();
        let recording = backend
            .defaults_for(eCapture)
            .map(|d| device_names(all, &d))
            .unwrap_or_default();
        tracing::info!(
            restored,
            playback = %playback,
            recording = %recording,
            "audio defaults after the stream (console | multimedia | communications)"
        );
    }
    if let Some(error) = failed {
        if journal_dirty && let Err(save_error) = save(directory, &journal) {
            tracing::warn!(
                error = %format!("{save_error:#}"),
                "could not persist updated audio recovery journal"
            );
        }
        return Err(error);
    }
    save(directory, &Journal::default())
}
/// Whether a playback audio restore journal is currently pending on disk.
pub(super) fn has_pending_playback(directory: &Path) -> bool {
    pending(directory).is_some()
}
/// The journal of a restore that has not completed yet, if any.
fn pending(directory: &Path) -> Option<Journal> {
    let journal: Journal = serde_json::from_slice(&std::fs::read(path(directory)).ok()?).ok()?;
    journal.pending().then_some(journal)
}
/// The defaults to restore after this stream. When a restore is still
/// pending (the speakers were off when the last stream ended), a role that
/// is still on the endpoint this host set keeps the original from then: the
/// current default would be the virtual sink, and the user's speakers would
/// be lost for good.
fn originals(
    current: [Option<String>; 3],
    pending: Option<&Journal>,
    owned: impl Fn(&str) -> bool,
) -> [Option<String>; 3] {
    let Some(pending) = pending.filter(|journal| !journal.applied.is_empty()) else {
        return current;
    };
    butterpollo_media_policy::audio_defaults::with_pending(current, Some(&pending.before), |id| {
        id.eq_ignore_ascii_case(&pending.applied) || owned(id)
    })
}
pub fn recover(directory: &Path) -> Result<()> {
    recover_inner(directory, false)
}

pub(super) fn recover_quiet(directory: &Path) -> Result<()> {
    recover_inner(directory, true)
}

fn recover_inner(directory: &Path, quiet_retry: bool) -> Result<()> {
    let active = ACTIVE
        .try_lock()
        .map_err(|_| anyhow::anyhow!("audio routing is busy"))?;
    if active.is_some() {
        bail!("audio routing is in use");
    }
    let route_res = restore_inner(directory, quiet_retry);
    let party_res = crate::audio_party_route::recover(directory);
    // Mouse Keys a crashed host left on for the user go back too, and the
    // directory is remembered for later journal writes.
    let mouse_res = crate::input::recover_mouse_keys(directory).map(|_| ());
    route_res.and(party_res).and(mouse_res)
}

/// Select the user's pre-stream physical speaker endpoint for couch mirroring, excluding any
/// host-owned virtual speakers or microphone endpoints.
pub fn pre_stream_physical_endpoint(directory: &Path) -> Option<Endpoint> {
    let available = endpoints().ok()?;
    let before = pending(directory)
        .map(|journal| journal.before)
        .unwrap_or_default();
    select_physical_speaker(&available, &before).cloned()
}

/// Returns whether `ACTIVE` currently holds a live redirected virtual sink for `directory` that
/// is distinct from `physical_endpoint_id` (not capture-only and not targeting the physical
/// speakers themselves).
///
/// Couch mirroring must only run when this returns `true`; otherwise Windows is already playing
/// audio directly on the PC speakers (`hostAudio=1`, no virtual sink, capture-only sink, or
/// `audio_capture_mode = "game"`), and rendering into `physical_endpoint_id` would cause WASAPI
/// loopback feedback or delayed double audio.
pub fn redirects_to_virtual_sink(directory: &Path, physical_endpoint_id: &str) -> bool {
    let active = ACTIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    is_redirected_virtual_sink(active.as_ref(), directory, physical_endpoint_id)
}

fn is_redirected_virtual_sink(
    active: Option<&Active>,
    directory: &Path,
    physical_endpoint_id: &str,
) -> bool {
    let Some(shared) = active else {
        return false;
    };
    shared.directory == directory
        && shared.virtual_sink
        && shared.owns_journal
        && !shared.sink.is_empty()
        && !shared.sink.eq_ignore_ascii_case(physical_endpoint_id)
}

pub(crate) fn select_physical_speaker<'a>(
    available: &'a [Endpoint],
    before: &[Option<String>; 3],
) -> Option<&'a Endpoint> {
    let is_physical = |ep: &Endpoint| {
        !ep.virtual_sink
            && !butterpollo_media_policy::audio_defaults::host_owned(&ep.name, &ep.adapter)
    };
    for saved in before.iter().flatten() {
        if let Some(ep) = available
            .iter()
            .find(|ep| ep.id.eq_ignore_ascii_case(saved) && is_physical(ep))
        {
            return Some(ep);
        }
    }
    available
        .iter()
        .find(|ep| ep.default && is_physical(ep))
        .or_else(|| available.iter().find(|ep| is_physical(ep)))
}

/// Pick the fallback playback endpoint when Windows reports no console default (for example on a
/// headless host with only a virtual audio sink active).
pub(crate) fn select_fallback_default(available: &[Endpoint]) -> Option<&Endpoint> {
    available
        .iter()
        .find(|endpoint| endpoint.default)
        .or_else(|| available.iter().find(|endpoint| endpoint.virtual_sink))
}

/// Verify that `sink` is still present in the active playback endpoint list, falling back to an
/// active default for non-virtual auto-capture routes and failing visibly for vanished sinks.
pub(crate) fn verify_active_sink(
    available: &[Endpoint],
    sink: &str,
    virtual_sink: bool,
    auto_capture_sink: bool,
    capture_only: bool,
) -> Result<String> {
    if !capture_only
        && !virtual_sink
        && auto_capture_sink
        && let Some(default) = available.iter().find(|ep| ep.default)
    {
        return Ok(default.id.clone());
    }
    if available.iter().any(|ep| ep.id.eq_ignore_ascii_case(sink)) {
        return Ok(sink.to_owned());
    }
    if !virtual_sink
        && !capture_only
        && let Some(default) = available.iter().find(|ep| ep.default)
    {
        return Ok(default.id.clone());
    }
    bail!("active audio capture endpoint is no longer available")
}
/// How long a Steam Streaming Speakers endpoint may take to appear after its driver is installed.
const STEAM_ENDPOINT_WAIT: Duration = Duration::from_secs(5);

/// The Steam Streaming Speakers INF Steam ships, if any.
fn steam_inf() -> Option<PathBuf> {
    let directory = std::env::var_os("CommonProgramFiles(x86)")?;
    let inf =
        PathBuf::from(directory).join("Steam/drivers/Windows10/x64/SteamStreamingSpeakers.inf");
    inf.is_file().then_some(inf)
}

/// The identity of that INF. An install is not repeated for the same driver that
/// produced no endpoint, and a newer one is installed again.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SteamInf {
    len: u64,
    modified: Option<std::time::SystemTime>,
}

fn steam_inf_id() -> Option<SteamInf> {
    let inf = steam_inf()?;
    let metadata = std::fs::metadata(inf).ok()?;
    Some(SteamInf {
        len: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

/// A Steam Streaming Speakers install this host is making or made, for a profile.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SteamInstall {
    /// An install is running. `before` is what a route snapshot taken meanwhile
    /// must keep for the roles the install moves.
    Installing {
        directory: PathBuf,
        before: [Option<String>; 3],
        inf: Option<SteamInf>,
    },
    /// The install found no endpoint and could not put the defaults it moved
    /// back yet. A route snapshot keeps `before`, and the next route tries again.
    Unrestored {
        directory: PathBuf,
        before: [Option<String>; 3],
        inf: Option<SteamInf>,
        appeared: bool,
    },
    /// The install of `inf` found no speaker endpoint.
    Futile {
        directory: PathBuf,
        inf: Option<SteamInf>,
    },
}

static STEAM_INSTALL: Mutex<Option<SteamInstall>> = Mutex::new(None);

/// Whether an install is due: none is running, and the same driver that
/// produced no endpoint is not installed again.
fn steam_install_due(
    last: Option<&SteamInstall>,
    directory: &Path,
    inf: Option<&SteamInf>,
) -> bool {
    match last {
        None => true,
        // Another install is running (a launch or the host-start warm-up): its
        // result says whether one is needed. Defaults that are not back yet must
        // be put back first.
        Some(SteamInstall::Installing { .. } | SteamInstall::Unrestored { .. }) => false,
        Some(SteamInstall::Futile {
            directory: futile,
            inf: futile_inf,
        }) => !(futile == directory && futile_inf.as_ref() == inf),
    }
}

/// Forget a futile install once a speaker endpoint is listed again: when it goes
/// away later, the driver is installed for again.
fn clear_futile_install(directory: &Path) {
    let mut last = STEAM_INSTALL.lock().unwrap();
    if matches!(
        last.as_ref(),
        Some(SteamInstall::Futile { directory: futile, .. }) if futile == directory
    ) {
        *last = None;
    }
}

/// The install a claim holds, released however its code ends: a panic must not
/// leave every later launch thinking an install still runs.
struct InstallGuard {
    directory: PathBuf,
    before: [Option<String>; 3],
    done: bool,
}

impl InstallGuard {
    /// Record the install: a speaker endpoint appeared, or this driver found none.
    fn finish(mut self, inf: Option<SteamInf>, appeared: bool) {
        let mut last = STEAM_INSTALL.lock().unwrap();
        *last = if appeared {
            // The endpoint is here; a later disappearance installs for it again.
            None
        } else {
            Some(SteamInstall::Futile {
                directory: self.directory.clone(),
                inf,
            })
        };
        self.done = true;
    }
    /// The install moved defaults that are not back: keep the snapshot for the
    /// next route to put back.
    fn unrestored(mut self, inf: Option<SteamInf>, appeared: bool) {
        *STEAM_INSTALL.lock().unwrap() = Some(SteamInstall::Unrestored {
            directory: self.directory.clone(),
            before: self.before.clone(),
            inf,
            appeared,
        });
        self.done = true;
    }
    /// No install ran (no INF, the setting is off, or it failed): try next time.
    fn abandon(mut self) {
        abandon_steam_install(&self.directory);
        self.done = true;
    }
}

impl Drop for InstallGuard {
    fn drop(&mut self) {
        if !self.done {
            abandon_steam_install(&self.directory);
        }
    }
}

fn abandon_steam_install(directory: &Path) {
    let mut last = STEAM_INSTALL.lock().unwrap();
    if matches!(
        last.as_ref(),
        Some(SteamInstall::Installing { directory: running, .. }) if running == directory
    ) {
        *last = None;
    }
}

/// Take the install for `directory` when it is due, publishing the defaults it
/// may move. None when another install is running or this driver found no
/// endpoint before.
fn claim_steam_install(
    directory: &Path,
    before: &[Option<String>; 3],
    inf: Option<&SteamInf>,
) -> Option<InstallGuard> {
    let mut last = STEAM_INSTALL.lock().unwrap();
    if !steam_install_due(last.as_ref(), directory, inf) {
        return None;
    }
    *last = Some(SteamInstall::Installing {
        directory: directory.into(),
        before: before.clone(),
        inf: inf.cloned(),
    });
    Some(InstallGuard {
        directory: directory.into(),
        before: before.clone(),
        done: false,
    })
}

/// The snapshot an install that could not put the defaults back left for the
/// next route: its `before`, the driver, and whether an endpoint appeared.
fn unrestored_install(directory: &Path) -> Option<([Option<String>; 3], Option<SteamInf>, bool)> {
    let last = STEAM_INSTALL.lock().unwrap();
    match last.as_ref() {
        Some(SteamInstall::Unrestored {
            directory: left,
            before,
            inf,
            appeared,
        }) if left == directory => Some((before.clone(), inf.clone(), *appeared)),
        _ => None,
    }
}

/// The playback default endpoints and switch the install restore needs (mockable
/// in tests).
trait Defaults {
    fn defaults(&self) -> Result<[Option<String>; 3]>;
    fn set_default(&self, id: &str, role: ERole) -> Result<()>;
}

/// [`Defaults`] over Windows' audio policy.
struct HostDefaults(Policy);

impl Defaults for HostDefaults {
    fn defaults(&self) -> Result<[Option<String>; 3]> {
        policy::defaults()
    }
    fn set_default(&self, id: &str, role: ERole) -> Result<()> {
        self.0.set_default(id, role)
    }
}

/// Put back every default the install moved, and say whether it switched one.
/// Only a role on a host endpoint (where an install moves it) is put back: one a
/// stream or the user moved meanwhile is theirs. Fails when Windows did not take
/// a switch, so the snapshot is kept for the next route.
fn restore_install_defaults(
    before: &[Option<String>; 3],
    audio: &dyn Defaults,
    owned: impl Fn(&str) -> bool,
) -> Result<bool> {
    let moved = audio.defaults()?;
    let mut switched = false;
    for (index, role) in ROLES.into_iter().enumerate() {
        let (Some(wanted), Some(current)) = (&before[index], &moved[index]) else {
            continue;
        };
        if !owned(current) || wanted == current {
            continue;
        }
        let _ = audio.set_default(wanted, role);
        if audio.defaults()?[index].as_ref() != Some(wanted) {
            bail!("the audio defaults a Steam speakers install moved could not be put back");
        }
        switched = true;
    }
    Ok(switched)
}

/// Run `restore` only when no live audio route is active (and hold `active`
/// across the restore so a stream cannot acquire and redirect defaults mid-way).
fn restore_if_idle(active: &Mutex<Option<Active>>, restore: impl FnOnce() -> bool) -> bool {
    let Ok(guard) = active.try_lock() else {
        return false;
    };
    if guard.is_some() {
        return false;
    }
    restore()
}

/// Put back the defaults a Steam speakers install moved, only when no live
/// audio route is active (for background warm-up, which does not hold `ACTIVE`).
fn restore_install_moved_when_idle(
    before: &[Option<String>; 3],
    available: &mut Vec<Endpoint>,
) -> bool {
    restore_if_idle(&ACTIVE, || restore_install_moved(before, available))
}

/// Put back the defaults a Steam speakers install moved: a launch must never
/// journal the endpoint an install moved Windows to as the user's choice.
/// Returns whether they are back (or were never moved).
fn restore_install_moved(before: &[Option<String>; 3], available: &mut Vec<Endpoint>) -> bool {
    let Ok(policy) = Policy::new() else {
        tracing::warn!("the defaults a Steam speakers install moved could not be put back");
        return false;
    };
    let Ok(current) = endpoints() else {
        tracing::warn!("audio endpoints after a Steam speakers install could not be listed");
        return false;
    };
    let owned = |id: &str| host_owned(&current, id);
    match restore_install_defaults(before, &HostDefaults(policy), owned) {
        Ok(false) => true,
        Ok(true) => match endpoints() {
            Ok(list) => {
                *available = list;
                true
            }
            Err(error) => {
                // The defaults are back; only the list for the route is stale.
                tracing::warn!(error = %format!("{error:#}"), "audio endpoints after a Steam speakers install could not be listed");
                true
            }
        },
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), "the defaults a Steam speakers install moved could not be put back");
            false
        }
    }
}

/// Pre-display audio defaults captured before display preparation can disable
/// physical HDMI/DisplayPort monitors and cause Windows to fall back to Steam
/// Streaming Speakers or another output before `Route::acquire` runs (#217).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreDisplayDefaults {
    pub playback: [Option<String>; 3],
    pub capture: [Option<String>; 3],
}

/// Snapshot the user's non-host playback and recording defaults before display
/// preparation runs. Returns `None` when an audio route is already active or
/// audio queries are unavailable.
pub fn snapshot_before_display(directory: &Path) -> Option<PreDisplayDefaults> {
    let active = ACTIVE.lock().unwrap();
    if active.is_some() {
        return None;
    }
    drop(active);
    let _com = crate::os_helpers::ComGuard::new().ok()?;
    let pending = pending(directory);
    let install = STEAM_INSTALL.lock().unwrap();
    let all = all_endpoints();
    let owned = |id: &str| host_owned(&all, id);
    let playback = defaults()
        .map(|current| snapshot_defaults(current, pending.as_ref(), &all, install.as_ref()))
        .unwrap_or_default();
    let capture = if microphone_owns_recording(directory) {
        Default::default()
    } else {
        defaults_for(eCapture)
            .map(|current| {
                butterpollo_media_policy::audio_defaults::recording_targets(
                    butterpollo_media_policy::audio_defaults::with_pending(
                        current,
                        pending.as_ref().map(|journal| &journal.capture_before),
                        owned,
                    ),
                    owned,
                )
            })
            .unwrap_or_default()
    };
    Some(PreDisplayDefaults { playback, capture })
}

/// Prefer non-host defaults captured before display preparation over whatever
/// Windows fell back to after an exclusive virtual display disconnected a
/// physical HDMI/DisplayPort monitor.
fn prefer_pre_display(
    current: [Option<String>; 3],
    pre_display: Option<&[Option<String>; 3]>,
) -> [Option<String>; 3] {
    let Some(pre) = pre_display else {
        return current;
    };
    std::array::from_fn(|i| pre[i].clone().or_else(|| current[i].clone()))
}

/// The defaults a stream must put back: what Windows shows, with roles a pending
/// restore or a running install moved read from their snapshots.
fn snapshot_defaults(
    current: [Option<String>; 3],
    pending: Option<&Journal>,
    all: &[Endpoint],
    install: Option<&SteamInstall>,
) -> [Option<String>; 3] {
    let owned = |id: &str| host_owned(all, id);
    let current = originals(current, pending, owned);
    // An install that is running can move a role to a host endpoint before it
    // puts the user's back: a stream must journal the user's device, not the
    // moved endpoint.
    let current = match install {
        Some(SteamInstall::Installing { before, .. } | SteamInstall::Unrestored { before, .. }) => {
            butterpollo_media_policy::audio_defaults::with_pending(current, Some(before), owned)
        }
        _ => current,
    };
    butterpollo_media_policy::audio_defaults::restore_targets(&current, owned)
}

/// Install Steam Streaming Speakers when Steam provides them and none is active,
/// wait for their endpoint, and put back the defaults the install moved. Returns
/// the endpoints after it.
fn steam_speakers(
    directory: &Path,
    config: &Config,
    before: &[Option<String>; 3],
    available: Vec<Endpoint>,
) -> Result<Vec<Endpoint>> {
    steam_speakers_with(
        directory,
        steam_inf_id().as_ref(),
        before,
        available,
        |available| install_steam(config, available),
        endpoints,
        STEAM_ENDPOINT_WAIT,
        restore_install_moved,
    )
    .map(|(available, _)| available)
}

#[allow(
    clippy::too_many_arguments,
    reason = "the Windows calls a test replaces: endpoints, install, wait and restore"
)]
fn steam_speakers_with(
    directory: &Path,
    inf: Option<&SteamInf>,
    before: &[Option<String>; 3],
    mut available: Vec<Endpoint>,
    install: impl FnOnce(&[Endpoint]) -> bool,
    mut refresh: impl FnMut() -> Result<Vec<Endpoint>>,
    wait: Duration,
    mut restore: impl FnMut(&[Option<String>; 3], &mut Vec<Endpoint>) -> bool,
) -> Result<(Vec<Endpoint>, bool)> {
    // An earlier install could not put the defaults it moved back: put them back
    // before anything else, as another install would move them again.
    if let Some((left, left_inf, appeared)) = unrestored_install(directory) {
        if !restore(&left, &mut available) {
            tracing::warn!(
                "an earlier Steam speakers install moved the audio defaults and they are still not back"
            );
            return Ok((available, false));
        }
        let mut last = STEAM_INSTALL.lock().unwrap();
        // Only update the state if it is still the same `Unrestored` entry we
        // retried; a concurrent install may have replaced it with `Installing`.
        if matches!(
            last.as_ref(),
            Some(SteamInstall::Unrestored {
                directory: left_dir,
                before: left_before,
                inf: stored_inf,
                appeared: stored_appeared,
            }) if left_dir == directory
                && left_before == &left
                && stored_inf == &left_inf
                && *stored_appeared == appeared
        ) {
            *last = if appeared {
                None
            } else {
                Some(SteamInstall::Futile {
                    directory: directory.into(),
                    inf: left_inf,
                })
            };
        }
    }
    if available.iter().any(|endpoint| endpoint.virtual_sink) {
        // The endpoint is back: an install that found none is no longer futile.
        clear_futile_install(directory);
        return Ok((available, false));
    }
    // A launch never waits for an install another thread is running: it goes on
    // with the endpoints it has. Sinks that exist are used; a stream starting in
    // the seconds an install takes does not hold every other route up.
    let Some(guard) = claim_steam_install(directory, before, inf) else {
        tracing::debug!(
            "Steam Streaming Speakers: an install runs or this driver found no endpoint; this route does not install them"
        );
        return Ok((available, false));
    };
    let began = std::time::Instant::now();
    if !install(&available) {
        guard.abandon();
        return Ok((available, false));
    }
    let install_ms = began.elapsed().as_millis() as u64;
    // The new endpoint appears shortly after installation.
    let waited = std::time::Instant::now();
    let deadline = waited + wait;
    loop {
        match refresh() {
            Ok(endpoints) => {
                available = endpoints;
                if available.iter().any(|endpoint| endpoint.virtual_sink)
                    || std::time::Instant::now() >= deadline
                {
                    break;
                }
            }
            Err(error) => {
                // `install` already ran and may have moved Windows' defaults:
                // restore them or preserve `before` in `Unrestored` rather than
                // abandoning it.
                if restore(before, &mut available) {
                    guard.abandon();
                } else {
                    guard.unrestored(inf.cloned(), true);
                }
                return Err(error);
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let appeared = available.iter().any(|endpoint| endpoint.virtual_sink);
    if restore(before, &mut available) {
        guard.finish(inf.cloned(), appeared);
    } else {
        guard.unrestored(inf.cloned(), appeared);
    }
    tracing::info!(
        install_ms,
        wait_ms = waited.elapsed().as_millis() as u64,
        appeared,
        "Steam Streaming Speakers install timing"
    );
    Ok((available, true))
}

/// Whether the host's own route would install Steam's speakers at a launch:
/// streaming audio, captured from the system, and not played on the PC instead.
/// A device or app can still choose otherwise for its stream; this only keeps the
/// warm-up off PCs whose every launch would skip the install.
fn wants_virtual_speakers(config: &Config) -> bool {
    config.boolean("stream_audio", true)
        && config.get("audio_capture_mode", "system") == "system"
        && !config.boolean("play_audio_on_pc", false)
        && !desired_capture_only(config, false)
}

/// Install Steam Streaming Speakers at host start when Steam provides them and no
/// speaker endpoint is active, so the first launch's audio route does not pay the
/// install and its wait. The install can move Windows' defaults, so the user's are
/// taken first and put back, and a route snapshot taken while it runs keeps them.
/// No route lock is held: a launch that starts meanwhile never waits for it, and
/// a launch that needs the driver found the install running (or done) and does not
/// repeat it.
pub fn warm_steam_speakers(config: &Config, directory: &Path) {
    if !config.boolean("install_steam_audio_drivers", true) || !wants_virtual_speakers(config) {
        return;
    }
    let Ok(_com) = crate::os_helpers::ComGuard::new() else {
        tracing::warn!("Steam Streaming Speakers warm-up could not initialize COM");
        return;
    };
    // Do not start beside a live route: the install moves machine-wide defaults.
    let Ok(active) = ACTIVE.try_lock() else {
        return;
    };
    if active.is_some() {
        return;
    }
    drop(active);
    let Ok(available) = endpoints() else {
        return;
    };
    let pending = pending(directory);
    let before = {
        // Read under the install lock, as a launch does: a finished install has put
        // the defaults back before it clears its state.
        let install = STEAM_INSTALL.lock().unwrap();
        let all = all_endpoints();
        let Ok(current) = defaults() else {
            return;
        };
        snapshot_defaults(current, pending.as_ref(), &all, install.as_ref())
    };
    if let Err(error) = steam_speakers_with(
        directory,
        steam_inf_id().as_ref(),
        &before,
        available,
        |available| install_steam(config, available),
        endpoints,
        STEAM_ENDPOINT_WAIT,
        restore_install_moved_when_idle,
    ) {
        tracing::warn!(error = %format!("{error:#}"), "Steam Streaming Speakers warm-up failed");
    }
}

/// Install Steam Streaming Speakers when Steam provides them and none exist.
/// Best effort: streaming continues on another endpoint if this fails.
fn install_steam(config: &Config, endpoints: &[Endpoint]) -> bool {
    match try_install_steam(config, endpoints) {
        Ok(installed) => installed,
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), "Steam Streaming Speakers could not be installed");
            false
        }
    }
}
fn try_install_steam(config: &Config, endpoints: &[Endpoint]) -> Result<bool> {
    if endpoints.iter().any(|endpoint| endpoint.virtual_sink)
        || !config.boolean("install_steam_audio_drivers", true)
    {
        return Ok(false);
    }
    let Some(inf) = steam_inf() else {
        return Ok(false);
    };
    let file = crate::text::to_wide(&inf.to_string_lossy());
    // SAFETY: `file` is NUL-terminated and outlives the call.
    unsafe {
        use windows::Win32::Devices::DeviceAndDriverInstallation::{
            DIIRFLAG_FORCE_INF, DiInstallDriverW,
        };
        DiInstallDriverW(None, PCWSTR(file.as_ptr()), DIIRFLAG_FORCE_INF, None)?;
    }
    Ok(true)
}
fn virtual_sink_warning(
    host_audio: bool,
    capture_only: bool,
    virtual_sink: bool,
) -> Option<&'static str> {
    (!host_audio && !capture_only && !virtual_sink).then_some("Virtual audio sink unavailable; capturing a physical playback device. Sound may play on the host and surround channels may be lost. Select an installed virtual sink in Audio settings or enable host audio intentionally.")
}
impl AudioPreparation<Route> for Arc<Route> {
    fn route(&self) -> Arc<Route> {
        self.clone()
    }
}
fn desired_capture_only(config: &Config, host_audio: bool) -> bool {
    config.boolean("audio_sink_capture_only", false)
        && !config.get("audio_sink", "").is_empty()
        && (host_audio || config.get("virtual_sink", "").is_empty())
}

fn desired_sink_name(config: &Config, host_audio: bool) -> &str {
    if host_audio {
        config.get("audio_sink", "")
    } else {
        let virtual_sink = config.get("virtual_sink", "");
        if virtual_sink.is_empty() {
            config.get("audio_sink", "")
        } else {
            virtual_sink
        }
    }
}

/// Picks `(selected, default, managed_virtual)` for `Route::acquire`.
/// When `host_audio` is true, `virtual_sink` is ignored so sound stays on the
/// PC's speakers (`audio_sink`, or the Windows default playback endpoint — falling
/// back to a physical speaker if Windows was left on a host-owned virtual sink)
/// with `managed_virtual = false`.
fn select_acquire_sink<'a>(
    available: &'a [Endpoint],
    config: &Config,
    host_audio: bool,
    capture_only: bool,
    before: &[Option<String>; 3],
) -> Result<(&'a Endpoint, &'a Endpoint, bool)> {
    let default = select_fallback_default(available).context("no default playback endpoint")?;
    if capture_only {
        let configured = config.get("audio_sink", "");
        let selected = find(available, configured)
            .context("configured capture-only audio sink is unavailable")?;
        return Ok((selected, default, selected.virtual_sink));
    }
    if host_audio {
        let configured = config.get("audio_sink", "");
        let selected = if configured.is_empty() {
            if default.virtual_sink
                || butterpollo_media_policy::audio_defaults::host_owned(
                    &default.name,
                    &default.adapter,
                )
            {
                select_physical_speaker(available, before).unwrap_or(default)
            } else {
                default
            }
        } else {
            find(available, configured).context("configured audio sink is unavailable")?
        };
        return Ok((selected, default, false));
    }
    let virtual_sink = config.get("virtual_sink", "");
    let selected = if !virtual_sink.is_empty() {
        find(available, virtual_sink).context("configured virtual audio sink is unavailable")?
    } else {
        available
            .iter()
            .find(|endpoint| endpoint.virtual_sink)
            .or_else(|| find(available, config.get("audio_sink", "")))
            .unwrap_or(default)
    };
    let managed_virtual = selected.virtual_sink || !virtual_sink.is_empty();
    Ok((selected, default, managed_virtual))
}

/// Persist the recovery journal, arm the audio crash-recovery hook, and switch
/// only those playback roles that are not already pointing at `selected_id` (#226).
fn apply_acquire_defaults(
    directory: &Path,
    selected_id: &str,
    current_defaults: &[Option<String>; 3],
    journal: &Journal,
    mut set_default: impl FnMut(&str, ERole) -> Result<()>,
    mark_audio: impl FnOnce(bool) -> Result<()>,
) -> Result<()> {
    let already_on = |id: &Option<String>| {
        id.as_deref()
            .is_some_and(|id| id.eq_ignore_ascii_case(selected_id))
    };
    let needs_switch = current_defaults.iter().any(|id| !already_on(id));
    let differs_from_before = journal.before.iter().any(|id| !already_on(id));
    if needs_switch || differs_from_before {
        save(directory, journal)?;
        mark_audio(true)?;
        for (index, role) in ROLES.into_iter().enumerate() {
            if !already_on(&current_defaults[index]) {
                set_default(selected_id, role)?;
            }
        }
    }
    Ok(())
}

fn acquire_capture_only(
    active: &mut Option<Active>,
    config: &Config,
    directory: &Path,
    host_audio: bool,
    channels: usize,
    available: &[Endpoint],
) -> Result<Route> {
    let configured = config.get("audio_sink", "");
    let selected =
        find(available, configured).context("configured capture-only audio sink is unavailable")?;
    let id = NEXT_ROUTE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut channel_requests = BTreeMap::new();
    channel_requests.insert(id, channels);
    *active = Some(Active {
        directory: directory.into(),
        sink: selected.id.clone(),
        virtual_sink: selected.virtual_sink,
        host_audio,
        requested_sink: configured.to_owned(),
        owns_journal: false,
        users: 1,
        channels: channel_requests,
    });
    Ok(Route {
        sink: selected.id.clone(),
        directory: directory.into(),
        keep_default: config.boolean("keep_sink_default", true),
        capture_only: true,
        virtual_sink: selected.virtual_sink,
        host_audio,
        requested_sink: configured.to_owned(),
        id,
    })
}
impl Route {
    /// A route that owns no device and restores nothing when dropped. Only
    /// for tests of how long the host keeps a route (the `test-route`
    /// feature).
    #[cfg(feature = "test-route")]
    pub fn detached(directory: &Path) -> Self {
        Self {
            sink: String::new(),
            directory: directory.into(),
            keep_default: false,
            capture_only: true,
            virtual_sink: false,
            host_audio: false,
            requested_sink: String::new(),
            id: DETACHED,
        }
    }
    /// Whether this route matches the routing mode and configured sink requested
    /// by `(config, host_audio)`.
    pub fn matches_request(&self, config: &Config, host_audio: bool) -> bool {
        let want_capture_only = desired_capture_only(config, host_audio);
        let want_sink = desired_sink_name(config, host_audio);
        self.host_audio == host_audio
            && self.capture_only == want_capture_only
            && self.requested_sink.eq_ignore_ascii_case(want_sink)
    }
    /// Whether this route is the sole active user of the Windows audio route
    /// (no other live stream shares it).
    pub fn is_sole_active(&self) -> bool {
        if self.id == DETACHED {
            return true;
        }
        ACTIVE
            .lock()
            .unwrap()
            .as_ref()
            .is_none_or(|active| active.directory == self.directory && active.users <= 1)
    }
    pub fn warning(&self, host_audio: bool) -> Option<&'static str> {
        virtual_sink_warning(host_audio, self.capture_only, self.virtual_sink)
    }
    pub fn acquire(
        config: &Config,
        directory: &Path,
        host_audio: bool,
        channels: usize,
    ) -> Result<Self> {
        Self::acquire_with_snapshot(config, directory, host_audio, channels, None)
    }
    pub fn acquire_with_snapshot(
        config: &Config,
        directory: &Path,
        host_audio: bool,
        channels: usize,
        pre_display: Option<&PreDisplayDefaults>,
    ) -> Result<Self> {
        let _com = crate::os_helpers::ComGuard::new()?;
        let mut active = ACTIVE.lock().unwrap();
        let capture_only = desired_capture_only(config, host_audio);
        if let Some(shared) = active.as_mut() {
            if shared.directory != directory {
                bail!("audio is owned by another host configuration");
            }
            shared.users += 1;
            return Ok(Self {
                sink: shared.sink.clone(),
                directory: directory.into(),
                keep_default: config.boolean("keep_sink_default", true),
                capture_only: capture_only || !shared.owns_journal,
                virtual_sink: shared.virtual_sink,
                host_audio: shared.host_audio,
                requested_sink: shared.requested_sink.clone(),
                id: NEXT_ROUTE.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            });
        }
        if capture_only {
            let available = endpoints()?;
            return acquire_capture_only(
                &mut active,
                config,
                directory,
                host_audio,
                channels,
                &available,
            );
        }
        // Taken before any driver installation, which can move the defaults.
        // Recording roles already on a host endpoint keep the user's choice. Read
        // under the install lock: an install that just finished put the defaults
        // back before it cleared its state, so endpoints and defaults are always
        // the user's.
        let pending = pending(directory);
        let (mut available, current_defaults, before, all) = {
            let install = STEAM_INSTALL.lock().unwrap();
            let available = endpoints()?;
            let all = all_endpoints_with_render(&available);
            let current_defaults = defaults()?;
            let before = prefer_pre_display(
                snapshot_defaults(
                    current_defaults.clone(),
                    pending.as_ref(),
                    &all,
                    install.as_ref(),
                ),
                pre_display.map(|s| &s.playback),
            );
            (available, current_defaults, before, all)
        };
        let owned = |id: &str| host_owned(&all, id);
        let capture_before = if microphone_owns_recording(directory) {
            Default::default()
        } else {
            prefer_pre_display(
                butterpollo_media_policy::audio_defaults::recording_targets(
                    butterpollo_media_policy::audio_defaults::with_pending(
                        defaults_for(eCapture)?,
                        pending.as_ref().map(|journal| &journal.capture_before),
                        owned,
                    ),
                    owned,
                ),
                pre_display.map(|s| &s.capture),
            )
        };
        if !host_audio && !capture_only {
            available = steam_speakers(directory, config, &before, available)?;
        }
        let requested_sink = desired_sink_name(config, host_audio).to_owned();
        let (selected, default, managed_virtual) =
            select_acquire_sink(&available, config, host_audio, capture_only, &before)?;
        let mut journal = Journal {
            before,
            applied: if capture_only {
                String::new()
            } else {
                selected.id.clone()
            },
            format: None,
            capture_before,
        };
        if let Some(message) = virtual_sink_warning(host_audio, capture_only, managed_virtual) {
            tracing::warn!("{message}");
        }
        let policy = if capture_only {
            None
        } else {
            Some(Policy::new()?)
        };
        let mut applied_channels = if managed_virtual && !capture_only {
            None
        } else {
            Some(channels)
        };
        let result = (|| -> Result<()> {
            if managed_virtual && !capture_only {
                let policy = policy.as_ref().unwrap();
                let current = policy.format(&selected.id)?;
                // A pending restore's original format wins over the one this
                // host left, as for the default devices.
                journal.format = pending
                    .as_ref()
                    .and_then(|j| j.format.as_ref())
                    .filter(|format| format.id == selected.id && format.applied == current)
                    .cloned();
                let default_format = policy.format(&default.id)?;
                let bits = valid_bits(&default_format);
                match apply_virtual_format(
                    policy,
                    &selected.id,
                    channels,
                    bits,
                    directory,
                    &mut journal,
                ) {
                    Ok(applied) => {
                        if applied != channels {
                            tracing::warn!(
                                requested = channels,
                                applied,
                                sink = %selected.name,
                                "virtual audio sink rejected the requested surround layout; fell back to a lower surround layout"
                            );
                        }
                        applied_channels = Some(applied);
                    }
                    Err(error) if channels > 2 => {
                        // Do not fail Route::acquire or undo default switching
                        // when a virtual sink refuses surround (e.g. a stereo-only
                        // sink): keep journal.format unchanged and let capture open
                        // on the sink's native format with the audio_surround warning.
                        tracing::warn!(
                            requested = channels,
                            sink = %selected.name,
                            error = %format!("{error:#}"),
                            "virtual surround format could not be applied; continuing with the sink's current format"
                        );
                        applied_channels = None;
                    }
                    Err(error) => return Err(error),
                }
            }
            if !capture_only {
                let policy = policy.as_ref().unwrap();
                apply_acquire_defaults(
                    directory,
                    &selected.id,
                    &current_defaults,
                    &journal,
                    |id, role| policy.set_default(id, role),
                    hooks::mark_audio,
                )?;
            }
            save(directory, &journal)?;
            Ok(())
        })();
        if let Err(error) = result {
            if restore(directory).is_ok() {
                let _ = hooks::mark_audio(false);
                watch::notify_restore_resolved();
            } else {
                watch::arm_pending_restore();
            }
            return Err(error);
        }
        let id = NEXT_ROUTE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut channel_requests = BTreeMap::new();
        if let Some(applied) = applied_channels {
            channel_requests.insert(id, applied);
        }
        *active = Some(Active {
            directory: directory.into(),
            sink: selected.id.clone(),
            virtual_sink: managed_virtual,
            host_audio,
            requested_sink: requested_sink.clone(),
            owns_journal: true,
            users: 1,
            channels: channel_requests,
        });
        Ok(Self {
            sink: selected.id.clone(),
            directory: directory.into(),
            keep_default: config.boolean("keep_sink_default", true),
            capture_only,
            virtual_sink: managed_virtual,
            host_audio,
            requested_sink,
            id,
        })
    }
    /// Re-pin managed virtual speakers when keep_sink_default is enabled. Save
    /// the user's newly selected endpoint so teardown restores that choice.
    pub fn maintain_default(&self) -> Result<()> {
        let _active = ACTIVE.lock().unwrap();
        if !self.keep_default || self.capture_only || !self.virtual_sink {
            return Ok(());
        }
        let current = defaults()?;
        if current.iter().all(|id| {
            id.as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(&self.sink))
        }) {
            return Ok(());
        }
        let mut journal: Journal = serde_json::from_slice(&std::fs::read(path(&self.directory))?)?;
        // A device the user picked is restored after the stream. One Windows
        // made default on its own, such as Steam Streaming Microphone when its
        // driver arrives, is the host's and is not.
        let all = all_endpoints();
        let owned = |id: &str| id.eq_ignore_ascii_case(&self.sink) || host_owned(&all, id);
        if butterpollo_media_policy::audio_defaults::adopt(&mut journal.before, &current, owned) {
            tracing::info!(
                devices = %device_names(&all, &journal.before),
                "audio defaults to restore after the stream (console | multimedia | communications)"
            );
        }
        save(&self.directory, &journal)?;
        let policy = Policy::new()?;
        for (index, role) in ROLES.into_iter().enumerate() {
            if !current[index]
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(&self.sink))
            {
                policy.set_default(&self.sink, role)?;
            }
        }
        Ok(())
    }
    pub fn capture_sink(&self, config: &Config) -> Result<String> {
        let available = endpoints()?;
        verify_active_sink(
            &available,
            &self.sink,
            self.virtual_sink,
            config.boolean("auto_capture_sink", true),
            self.capture_only,
        )
    }
    /// Format the managed sink for `channels` and return the channels it now
    /// has: fewer when the device refused them, more when another stream on it
    /// asked for more. A sink the host does not format returns `channels`.
    pub fn set_channels(&self, channels: usize) -> Result<usize> {
        let mut active = ACTIVE.lock().unwrap();
        if !self.virtual_sink || self.capture_only {
            return Ok(channels);
        }
        let policy = Policy::new()?;
        set_channels_with(
            &mut active,
            self.id,
            &self.sink,
            &self.directory,
            channels,
            &policy,
            hooks::mark_audio,
        )
    }
}

fn set_channels_with(
    active: &mut Option<Active>,
    route_id: u64,
    sink: &str,
    directory: &Path,
    channels: usize,
    policy: &dyn FormatPolicy,
    mark_audio: impl Fn(bool) -> Result<()>,
) -> Result<usize> {
    let target = match active.as_ref() {
        Some(shared) => {
            let mut next = shared.channels.clone();
            next.insert(route_id, channels);
            shared_channels(&next).unwrap_or(channels)
        }
        None => channels,
    };
    let current = policy.format(sink)?;
    let current_channels = usize::from(sample_layout(&current).0);
    if current_channels == target {
        if let Some(shared) = active.as_mut() {
            shared.channels.insert(route_id, channels);
        }
        return Ok(current_channels);
    }
    let mut journal: Journal = serde_json::from_slice(&std::fs::read(path(directory))?)?;
    if journal.format.is_none() {
        anyhow::bail!("virtual audio format is not claimed by this stream");
    }
    let applied = apply_virtual_format_with(
        policy,
        sink,
        target,
        valid_bits(&current),
        directory,
        &mut journal,
        mark_audio,
    )?;
    if let Some(shared) = active.as_mut() {
        shared.channels.insert(route_id, applied.min(channels));
    }
    Ok(applied)
}
enum ReleaseOutcome {
    None,
    ArmWatch,
    Resolved,
}

fn release_active_outcome(
    active: &mut Option<Active>,
    id: u64,
    restore_fn: impl FnOnce(&Path) -> Result<()>,
    mark_audio: impl FnOnce(bool) -> Result<()>,
) -> ReleaseOutcome {
    let Some(shared) = active.as_mut() else {
        return ReleaseOutcome::None;
    };
    shared.users -= 1;
    // The sink keeps its layout for the streams still on it.
    shared.channels.remove(&id);
    if shared.users != 0 {
        return ReleaseOutcome::None;
    }
    let outcome = if shared.owns_journal {
        if let Err(error) = restore_fn(&shared.directory) {
            tracing::warn!(%error, "audio defaults could not be restored yet; watching for the previous device to return");
            ReleaseOutcome::ArmWatch
        } else {
            let _ = mark_audio(false);
            ReleaseOutcome::Resolved
        }
    } else {
        ReleaseOutcome::None
    };
    active.take();
    outcome
}

#[cfg(test)]
fn release_active(
    active: &mut Option<Active>,
    id: u64,
    restore_fn: impl FnOnce(&Path) -> Result<()>,
    mark_audio: impl FnOnce(bool) -> Result<()>,
) {
    match release_active_outcome(active, id, restore_fn, mark_audio) {
        ReleaseOutcome::ArmWatch => watch::arm_pending_restore(),
        ReleaseOutcome::Resolved => watch::notify_restore_resolved(),
        ReleaseOutcome::None => {}
    }
}
impl Drop for Route {
    fn drop(&mut self) {
        if self.id == DETACHED {
            return;
        }
        let outcome = {
            let mut active = ACTIVE.lock().unwrap();
            release_active_outcome(&mut active, self.id, restore, hooks::mark_audio)
        };
        // Notify the watcher after `ACTIVE` is cleared and unlocked so an immediate
        // recovery pass never bounces off `ACTIVE.try_lock()` / `active.is_some()`.
        match outcome {
            ReleaseOutcome::ArmWatch => watch::arm_pending_restore(),
            ReleaseOutcome::Resolved => watch::notify_restore_resolved(),
            ReleaseOutcome::None => {}
        }
    }
}

#[cfg(test)]
mod tests;
