//! Host Couch Party Audio coordinator (`PartyHub`), `0x554C` control dispatcher,
//! multi-client slot registry, and host PC couch-speaker mirror lifecycle.

use crate::{
    session_actions::Failure,
    state::{Session, Shared},
    stream::control::{ControlPeer, ControlSocket},
};
use butterpollo_media_policy::audio_dsp::party::{MAX_SLOTS, PartyControls, PartyVoiceBus};
use butterpollo_session::{
    session::{Launch, Role},
    session_state::Refusal,
    state::Client,
};
use butterpollo_win_io::audio_party_route::{self, CouchMirror, CouchMirrorRing, MirrorEndpoint};
use rubylight_native_api::{
    error::ErrorCode,
    party_audio::{
        DuckingLevel, HostOutputMode, HostOutputState, OwnMix, PartyAudioState as ApiState,
        PartyAudioWrite, SlotMix, reason as api_reason,
    },
};
use rubylight_protocol::party_audio::{
    self, DUCK_CLEAR_Q15, DUCK_OFF_Q15, DUCK_SUBTLE_Q15, MAX_GAME_GAIN_Q15, MAX_PAN_Q15,
    MIN_DUCK_Q15, MIN_PAN_Q15, Opcode, PARTY_AUDIO_CONTROL_MESSAGE_TYPE, PartyAudioCommand,
    PartyAudioMessage, PartyAudioState as WireState, SlotSummary, UNITY_GAIN_Q15,
    flags as wire_flags, gain_q15_to_pct, pan_pct_to_q15, pan_q15_to_pct, pct_to_gain_q15,
    slot_flags,
};
use rusty_enet::{Host, Packet, PacketKind, PeerID};
use std::{
    collections::{HashMap, VecDeque},
    net::UdpSocket,
    path::Path,
    sync::{
        Arc, Condvar, Mutex, PoisonError, RwLock, Weak,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const WARNING_MIRROR: &str = "party_audio_mirror";
const VAD_BROADCAST_MIN_INTERVAL: Duration = Duration::from_millis(120);
const MIRROR_UNAVAILABLE_MSG: &str = "Could not play on PC speakers while streaming (device busy or disconnected). Headphones and remote devices continue normally.";
const MIRROR_ALREADY_ON_SPEAKERS_MSG: &str = "PC audio is already playing directly on your speakers (host audio enabled, game-only capture, or no virtual audio sink active).";
const MIRROR_OWNER_ONLY_MSG: &str =
    "Only the device hosting this session can change PC speaker output.";

#[derive(Clone, Copy)]
struct SavedOwnerMix {
    game_gain_q15: u16,
    voice_gain_q15: u16,
    duck_depth_q15: u16,
    ducking_enabled: bool,
    muted: bool,
}

struct Participant {
    /// Physical index in `PartyVoiceBus` (`0..MAX_SLOTS`).
    bus_index: usize,
    /// Stable logical slot ID (`1..=MAX_SLOTS`).
    slot_id: u32,
    launch_id: String,
    client_uuid: String,
    device_name: String,
    app_id: u32,
    is_owner: bool,
    opted_in: bool,
    controls: Arc<PartyControls>,
    outgoing: VecDeque<Vec<u8>>,
    wake: Option<Arc<UdpSocket>>,
}

struct MirrorTap {
    owner_launch_id: Option<String>,
    ring: Arc<CouchMirrorRing>,
}

#[derive(Default)]
struct HubInner {
    participants: Vec<Participant>,
    /// The single designated owner stream allowed to feed the SPSC `CouchMirrorRing`.
    owner_launch_id: Option<String>,
    host_output_mode: HostOutputMode,
    mirror: Option<CouchMirror>,
    mirror_generation: u64,
    mirror_fault: Option<String>,
    owner_recall: HashMap<(String, u32), SavedOwnerMix>,
    revision: u64,
    last_vad_broadcast: Option<Instant>,
}

/// Per-peer Couch Party Audio (`0x554C`) opt-in/registration state cached on `ControlPeer`
/// so 1000 Hz control-loop passes for stock or idle clients avoid `BTreeMap` lookups and
/// `PartyHub::inner` mutex acquisitions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::stream) enum PeerPartyAudio {
    /// Client did not opt in via `rlPartyAudio=1` (or stream is not `Role::Stream`) and has
    /// not sent a `0x554C` control packet.
    #[default]
    Ignored,
    /// Opted-in `Role::Stream` peer that still needs one-time stream registration and
    /// `control_wake` attachment.
    NeedsWake,
    /// Opted-in peer registered in `PartyHub` with `control_wake` attached.
    Active,
}

impl PeerPartyAudio {
    pub(in crate::stream) fn from_launch<P, A>(launch: &Launch<P, A>) -> Self {
        if launch.role == Role::Stream
            && party_audio::requested(
                launch
                    .options
                    .get(party_audio::LAUNCH_PARAMETER)
                    .map(String::as_str),
            )
        {
            Self::NeedsWake
        } else {
            Self::Ignored
        }
    }
}

enum ControlTask {
    SetHostOutput {
        host: Weak<crate::state::Host>,
        session: Weak<Session>,
        mode: HostOutputMode,
        epoch: u64,
    },
    UnregisterStream {
        host: Weak<crate::state::Host>,
        launch_id: String,
    },
}

struct WorkerState {
    queue: VecDeque<ControlTask>,
    closed: bool,
}

struct ControlWorker {
    state: Arc<(Mutex<WorkerState>, Condvar)>,
    handle: Option<JoinHandle<()>>,
}

impl ControlWorker {
    fn spawn() -> std::io::Result<Self> {
        let state = Arc::new((
            Mutex::new(WorkerState {
                queue: VecDeque::new(),
                closed: false,
            }),
            Condvar::new(),
        ));
        let worker_state = state.clone();
        let handle = thread::Builder::new()
            .name("party-audio-ctl".into())
            .spawn(move || run_control_worker(worker_state))?;
        Ok(Self {
            state,
            handle: Some(handle),
        })
    }

    fn push(&self, task: ControlTask) {
        let mut state = self.state.0.lock().unwrap_or_else(PoisonError::into_inner);
        if state.closed {
            return;
        }
        match &task {
            ControlTask::SetHostOutput { .. } => {
                // Coalesce consecutive pending SetHostOutput transitions while preserving
                // exact FIFO order relative to any intervening UnregisterStream tasks.
                if let Some(last @ ControlTask::SetHostOutput { .. }) = state.queue.back_mut() {
                    *last = task;
                } else {
                    state.queue.push_back(task);
                }
            }
            ControlTask::UnregisterStream { .. } => {
                state.queue.push_back(task);
            }
        }
        self.state.1.notify_one();
    }
}

impl Drop for ControlWorker {
    fn drop(&mut self) {
        {
            let mut state = self.state.0.lock().unwrap_or_else(PoisonError::into_inner);
            state.closed = true;
            state.queue.clear();
        }
        self.state.1.notify_all();
        if let Some(handle) = self.handle.take()
            && handle.thread().id() != thread::current().id()
        {
            let _ = handle.join();
        }
    }
}

fn run_control_worker(state: Arc<(Mutex<WorkerState>, Condvar)>) {
    loop {
        let task = {
            let mut guard = state.0.lock().unwrap_or_else(PoisonError::into_inner);
            while guard.queue.is_empty() && !guard.closed {
                guard = state.1.wait(guard).unwrap_or_else(PoisonError::into_inner);
            }
            if guard.closed && guard.queue.is_empty() {
                return;
            }
            guard.queue.pop_front()
        };
        if let Some(task) = task {
            run_control_task(task);
        }
    }
}

fn run_control_task(task: ControlTask) {
    match task {
        ControlTask::SetHostOutput {
            host,
            session,
            mode,
            epoch,
        } => {
            let Some(host) = host.upgrade() else {
                return;
            };
            let hub = &host.party_audio;
            if hub.teardown_epoch.load(Ordering::Acquire) != epoch
                || host.stop.load(Ordering::Acquire)
            {
                return;
            }
            if mode == HostOutputMode::CouchMirror && session.upgrade().is_none_or(|s| s.stopping())
            {
                let mut inner = hub.inner.lock().unwrap_or_else(PoisonError::into_inner);
                queue_broadcast(&mut inner, &hub.voice_bus, &hub.outgoing_pending);
                return;
            }
            let _ = hub.set_host_output_mode(&host, mode, Some(epoch), Some(&session));
            if hub.teardown_epoch.load(Ordering::Acquire) == epoch
                && !host.stop.load(Ordering::Acquire)
            {
                let mut inner = hub.inner.lock().unwrap_or_else(PoisonError::into_inner);
                queue_broadcast(&mut inner, &hub.voice_bus, &hub.outgoing_pending);
            }
        }
        ControlTask::UnregisterStream { host, launch_id } => {
            let Some(host) = host.upgrade() else {
                return;
            };
            host.party_audio
                .unregister_stream(&launch_id, &host.directory);
        }
    }
}

/// Host-wide coordinator for Couch Party Audio slots, mix controls, and PC speaker mirroring.
///
/// Lock order (outermost to innermost): `mirror_lifecycle` -> `inner` -> `mirror_ring`.
/// `worker` is disjoint from the mirror/hub locks and is only held long enough to lazily spawn
/// and enqueue onto the serialized `party-audio-ctl` background worker.
pub struct PartyHub {
    voice_bus: Arc<PartyVoiceBus>,
    mirror_active: AtomicBool,
    vad_broadcast_dirty: AtomicBool,
    outgoing_pending: AtomicBool,
    participant_count: AtomicUsize,
    teardown_epoch: AtomicU64,
    #[cfg(test)]
    logical_mirror_only: AtomicBool,
    mirror_ring: RwLock<Option<MirrorTap>>,
    mirror_lifecycle: Mutex<()>,
    inner: Mutex<HubInner>,
    worker: Mutex<Option<ControlWorker>>,
}

impl Default for PartyHub {
    fn default() -> Self {
        Self::new()
    }
}

impl PartyHub {
    pub fn new() -> Self {
        Self {
            voice_bus: Arc::new(PartyVoiceBus::new()),
            mirror_active: AtomicBool::new(false),
            vad_broadcast_dirty: AtomicBool::new(false),
            outgoing_pending: AtomicBool::new(false),
            participant_count: AtomicUsize::new(0),
            teardown_epoch: AtomicU64::new(0),
            #[cfg(test)]
            logical_mirror_only: AtomicBool::new(false),
            mirror_ring: RwLock::new(None),
            mirror_lifecycle: Mutex::new(()),
            inner: Mutex::new(HubInner::default()),
            worker: Mutex::new(None),
        }
    }

    #[inline]
    fn has_outgoing(&self) -> bool {
        self.outgoing_pending.load(Ordering::Acquire)
    }

    #[cfg(any(test, feature = "test-support"))]
    fn logical_mirror_only_for_test(&self) -> bool {
        #[cfg(test)]
        {
            self.logical_mirror_only.load(Ordering::Relaxed)
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    fn enqueue_control_task(&self, task: ControlTask) {
        let mut guard = self.worker.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.is_none() {
            match ControlWorker::spawn() {
                Ok(worker) => *guard = Some(worker),
                Err(error) => {
                    drop(guard);
                    tracing::warn!(%error, "party-audio-ctl worker did not start; running inline");
                    run_control_task(task);
                    return;
                }
            }
        }
        if let Some(worker) = guard.as_ref() {
            worker.push(task);
        }
    }

    /// Non-blocking stream unregistration for the shared ENet control thread.
    /// Offloads `mirror_lifecycle`, `CouchMirror` thread join, and WASAPI COM recovery onto
    /// the serialized `party-audio-ctl` worker while preserving FIFO order with `SetHostOutput`.
    pub(crate) fn unregister_stream_async(&self, h: &Shared, launch_id: &str) {
        if self.participant_count.load(Ordering::Acquire) == 0 {
            return;
        }
        self.enqueue_control_task(ControlTask::UnregisterStream {
            host: Arc::downgrade(h),
            launch_id: launch_id.to_owned(),
        });
    }

    pub fn voice_bus(&self) -> &Arc<PartyVoiceBus> {
        &self.voice_bus
    }

    /// Lock-free hot-path mirror tap called from the owner's audio thread after `CouchAudio::process`.
    /// Executes one relaxed atomic load (0.00 ms) when couch mirroring is off, and admits only the
    /// single designated owner `launch_id` while holding the read guard so `CouchMirrorRing` stays
    /// strictly single-producer even if two non-guest streams briefly overlap during reconnect.
    #[inline]
    pub fn push_mirror(&self, launch_id: &str, samples: &[f32], channels: usize) {
        if !self.mirror_active.load(Ordering::Relaxed) {
            return;
        }
        if let Ok(guard) = self.mirror_ring.try_read()
            && let Some(tap) = guard.as_ref()
            && tap.owner_launch_id.as_deref() == Some(launch_id)
        {
            tap.ring.push_interleaved(samples, channels);
        }
    }

    fn sync_mirror_owner(&self, owner_launch_id: &Option<String>) {
        let mut guard = self
            .mirror_ring
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(tap) = guard.as_mut() {
            tap.owner_launch_id = owner_launch_id.clone();
        }
    }

    /// Registers a live `Role::Stream` session (idempotent) and returns its `(slot_id, controls)`.
    /// Non-stream sessions such as `Role::RemoteMonitor` are ignored.
    pub fn register_stream(&self, s: &Session) -> (u32, Arc<PartyControls>) {
        if s.launch.role != Role::Stream {
            return (0, Arc::new(PartyControls::new()));
        }
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = inner
            .participants
            .iter()
            .find(|p| p.launch_id == s.launch.id)
        {
            return (existing.slot_id, existing.controls.clone());
        }
        let Some(bus_index) =
            (0..MAX_SLOTS).find(|idx| !inner.participants.iter().any(|p| p.bus_index == *idx))
        else {
            return (0, Arc::new(PartyControls::new()));
        };
        let slot_id = (bus_index as u32) + 1;
        let is_owner = s.launch.guest().is_none();
        let opted_in = party_audio::requested(
            s.launch
                .options
                .get(party_audio::LAUNCH_PARAMETER)
                .map(String::as_str),
        );
        let controls = Arc::new(PartyControls::new());
        controls.set_self_slot_id(slot_id);
        if is_owner
            && let Some(saved) = inner
                .owner_recall
                .get(&(s.launch.client.uuid.clone(), s.launch.app_id))
                .copied()
        {
            controls.set_own_mix(
                saved.game_gain_q15,
                saved.voice_gain_q15,
                saved.duck_depth_q15,
                saved.ducking_enabled,
                saved.muted,
            );
        }
        if let Some(slot) = self.voice_bus.slot(bus_index) {
            slot.assign(slot_id);
            slot.set_mic_inactive();
        }
        inner.participants.push(Participant {
            bus_index,
            slot_id,
            launch_id: s.launch.id.clone(),
            client_uuid: s.launch.client.uuid.clone(),
            device_name: s.launch.client.name.clone(),
            app_id: s.launch.app_id,
            is_owner,
            opted_in,
            controls: controls.clone(),
            outgoing: VecDeque::new(),
            wake: None,
        });
        self.participant_count
            .store(inner.participants.len(), Ordering::Release);
        if is_owner {
            inner.owner_launch_id = Some(s.launch.id.clone());
            self.sync_mirror_owner(&inner.owner_launch_id);
        }
        inner.revision = inner.revision.wrapping_add(1);
        recompute_active(&mut inner);
        queue_broadcast(&mut inner, &self.voice_bus, &self.outgoing_pending);
        (slot_id, controls)
    }

    /// Unregisters a stream when its audio thread or control peer ends. Stops PC speaker
    /// mirroring and restores the speaker journal when the last stream exits.
    pub fn unregister_stream(&self, launch_id: &str, directory: &Path) {
        let _lifecycle = self
            .mirror_lifecycle
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (dropped_mirror, became_empty) = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(pos) = inner
                .participants
                .iter()
                .position(|p| p.launch_id == launch_id)
            else {
                return;
            };
            let removed = inner.participants.remove(pos);
            self.participant_count
                .store(inner.participants.len(), Ordering::Release);
            if let Some(slot) = self.voice_bus.slot(removed.bus_index) {
                slot.assign(0);
            }
            for other in &inner.participants {
                if let Some(ctrl) = other.controls.slot(removed.bus_index) {
                    ctrl.reset(0);
                }
            }
            if inner.owner_launch_id.as_deref() == Some(launch_id) {
                inner.owner_launch_id = inner
                    .participants
                    .iter()
                    .rev()
                    .find(|p| p.is_owner)
                    .map(|p| p.launch_id.clone());
                self.sync_mirror_owner(&inner.owner_launch_id);
            }
            inner.revision = inner.revision.wrapping_add(1);
            recompute_active(&mut inner);
            if inner.participants.is_empty() {
                inner.host_output_mode = HostOutputMode::RemoteOnly;
                inner.mirror_fault = None;
                inner.mirror_generation = inner.mirror_generation.wrapping_add(1);
                self.mirror_active.store(false, Ordering::Release);
                self.outgoing_pending.store(false, Ordering::Release);
                *self
                    .mirror_ring
                    .write()
                    .unwrap_or_else(PoisonError::into_inner) = None;
                (inner.mirror.take(), true)
            } else {
                queue_broadcast(&mut inner, &self.voice_bus, &self.outgoing_pending);
                refresh_outgoing_pending(&inner, &self.outgoing_pending);
                (None, false)
            }
        };
        drop(dropped_mirror);
        if became_empty {
            #[cfg(any(test, feature = "test-support"))]
            if self.logical_mirror_only_for_test() {
                return;
            }
            let _ = audio_party_route::recover(directory);
        }
    }

    /// Stops any active mirror thread and runs crash-safe speaker recovery on app stop / shutdown.
    pub fn teardown(&self, directory: &Path) {
        self.teardown_epoch.fetch_add(1, Ordering::AcqRel);
        let _lifecycle = self
            .mirror_lifecycle
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mirror = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.host_output_mode = HostOutputMode::RemoteOnly;
            inner.mirror_fault = None;
            inner.mirror_generation = inner.mirror_generation.wrapping_add(1);
            self.mirror_active.store(false, Ordering::Release);
            *self
                .mirror_ring
                .write()
                .unwrap_or_else(PoisonError::into_inner) = None;
            inner.mirror.take()
        };
        drop(mirror);
        if let Err(error) = audio_party_route::recover(directory) {
            tracing::warn!(%error, "party-audio speaker recovery failed during teardown");
        }
    }

    pub fn is_empty(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .participants
            .is_empty()
    }

    /// Looks up `(bus_index, slot_id)` for a live launch ID (used by `mic/party_tap.rs`).
    pub fn slot_for_launch(&self, launch_id: &str) -> Option<(usize, u32)> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner
            .participants
            .iter()
            .find(|p| p.launch_id == launch_id)
            .map(|p| (p.bus_index, p.slot_id))
    }

    /// Pushes decoded mono 48 kHz voice PCM directly into the lock-free voice slot ring, and
    /// broadcasts a rate-limited `0x554C StateSync` off any stream audio thread on `(mic_active,
    /// speaking)` edge transitions so live speaking LEDs update immediately.
    pub fn push_voice_pcm(&self, bus_index: usize, slot_id: u32, pcm: &[f32]) {
        if let Some(slot) = self.voice_bus.slot(bus_index)
            && slot.occupied()
            && slot.slot_id() == slot_id
            && slot.push_mono(pcm)
        {
            self.broadcast_vad_edge();
        }
    }

    /// Marks a slot's microphone as idle (no recent speech) and broadcasts an edge update if
    /// `speaking` cleared.
    pub fn mark_voice_idle(&self, bus_index: usize, slot_id: u32) {
        if let Some(slot) = self.voice_bus.slot(bus_index)
            && slot.occupied()
            && slot.slot_id() == slot_id
            && slot.set_mic_idle()
        {
            self.broadcast_vad_edge();
        }
    }

    fn broadcast_vad_edge(&self) {
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if inner
            .last_vad_broadcast
            .is_some_and(|last| now.saturating_duration_since(last) < VAD_BROADCAST_MIN_INTERVAL)
        {
            self.vad_broadcast_dirty.store(true, Ordering::Release);
            return;
        }
        self.vad_broadcast_dirty.store(false, Ordering::Release);
        inner.last_vad_broadcast = Some(now);
        inner.revision = inner.revision.wrapping_add(1);
        queue_broadcast(&mut inner, &self.voice_bus, &self.outgoing_pending);
    }

    /// Whether a rate-limited VAD broadcast is waiting for its cooldown window to elapse.
    pub fn has_pending_vad_broadcast(&self) -> bool {
        self.vad_broadcast_dirty.load(Ordering::Acquire)
    }

    /// Flushes any rate-limited `(mic_active, speaking)` edge transition once the cooldown window
    /// elapses so a brief speech burst never leaves a speaking LED stuck on. Fast-paths with a
    /// single atomic load when clean so steady-state 20 ms sweeps never take `self.inner`.
    pub fn flush_vad_broadcast(&self) {
        if !self.vad_broadcast_dirty.load(Ordering::Acquire) {
            return;
        }
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.vad_broadcast_dirty.load(Ordering::Relaxed)
            || inner.last_vad_broadcast.is_some_and(|last| {
                now.saturating_duration_since(last) < VAD_BROADCAST_MIN_INTERVAL
            })
        {
            return;
        }
        self.vad_broadcast_dirty.store(false, Ordering::Release);
        inner.last_vad_broadcast = Some(now);
        inner.revision = inner.revision.wrapping_add(1);
        queue_broadcast(&mut inner, &self.voice_bus, &self.outgoing_pending);
    }

    /// Ensures all live `Role::Stream` sessions are synced into the participant table.
    pub fn sync_from_sessions(&self, h: &Shared) {
        let live_streams: Vec<Arc<Session>> = {
            let sessions = h.sessions.lock().unwrap_or_else(PoisonError::into_inner);
            sessions
                .active
                .values()
                .filter(|s| !s.stopping() && s.launch.role == Role::Stream)
                .cloned()
                .collect()
        };
        self.sync_from_live_streams(h, &live_streams);
    }

    /// Syncs participant membership from an already-collected slice of live `Role::Stream`
    /// sessions so callers that already locked `h.sessions` do not lock it twice.
    pub fn sync_from_live_streams(&self, h: &Shared, live_streams: &[Arc<Session>]) {
        let stale: Vec<String> = {
            let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner
                .participants
                .iter()
                .filter(|p| {
                    !live_streams
                        .iter()
                        .any(|s| !s.stopping() && s.launch.id == p.launch_id)
                })
                .map(|p| p.launch_id.clone())
                .collect()
        };
        for id in stale {
            self.unregister_stream(&id, &h.directory);
        }
        for s in live_streams {
            if !s.stopping() {
                let _ = self.register_stream(s);
            }
        }
    }

    /// Builds the Native API v1 `PartyAudioState` snapshot for `client`.
    pub fn api_state(&self, h: &Shared, client: &Client) -> ApiState {
        self.api_state_with_probe(h, client, || probe_mirror_availability(h))
    }

    fn api_state_with_probe(
        &self,
        h: &Shared,
        client: &Client,
        probe_endpoint: impl FnOnce() -> MirrorAvailability,
    ) -> ApiState {
        self.sync_from_sessions(h);
        let snapshot = {
            let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(caller) = inner
                .participants
                .iter()
                .find(|p| p.client_uuid == client.uuid)
            else {
                return ApiState {
                    revision: inner.revision,
                    active: false,
                    reason: Some(api_reason::NO_SESSION.to_owned()),
                    caller_slot_id: 0,
                    caller_is_owner: false,
                    host_output: HostOutputState {
                        mode: inner.host_output_mode,
                        configurable: false,
                        endpoint_name: None,
                        reason: Some(api_reason::NO_SESSION.to_owned()),
                        message: None,
                    },
                    own_mix: OwnMix::default(),
                    slots: Vec::new(),
                };
            };
            snapshot_api_state(&inner, caller, &self.voice_bus, client)
        };
        // Probe WASAPI/disk endpoint availability strictly outside `self.inner`.
        finish_api_state(snapshot, probe_endpoint)
    }

    /// Applies a `POST /api/native/v1/audio/party` write from `client`.
    pub fn apply_api_write(
        &self,
        h: &Shared,
        client: &Client,
        write: &PartyAudioWrite,
    ) -> Result<ApiState, Failure> {
        self.apply_api_write_with_probe(h, client, write, || probe_mirror_availability(h))
    }

    fn apply_api_write_with_probe(
        &self,
        h: &Shared,
        client: &Client,
        write: &PartyAudioWrite,
        probe_endpoint: impl FnOnce() -> MirrorAvailability,
    ) -> Result<ApiState, Failure> {
        self.sync_from_sessions(h);
        let caller_launch = {
            let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner
                .participants
                .iter()
                .find(|p| p.client_uuid == client.uuid)
                .map(|p| (p.launch_id.clone(), p.is_owner))
        };
        let Some((launch_id, is_owner)) = caller_launch else {
            return Err(Failure::from(Refusal::NoSession));
        };
        if let Some(own) = write.own_mix {
            if own.game_volume_pct.is_some_and(|v| v > 100) {
                return Err(Failure::new(
                    ErrorCode::InvalidRequest,
                    "game_volume_pct must be between 0 and 100.",
                ));
            }
            if own.voice_volume_pct.is_some_and(|v| v > 200) {
                return Err(Failure::new(
                    ErrorCode::InvalidRequest,
                    "voice_volume_pct must be between 0 and 200.",
                ));
            }
            if own.ducking == Some(DuckingLevel::Unknown) {
                return Err(Failure::new(
                    ErrorCode::InvalidRequest,
                    "ducking must be off, subtle, or clear.",
                ));
            }
        }
        for slot in &write.slot_updates {
            if slot.volume_pct.is_some_and(|v| v > 200) {
                return Err(Failure::new(
                    ErrorCode::InvalidRequest,
                    "slot volume_pct must be between 0 and 200.",
                ));
            }
            if slot.pan.is_some_and(|p| !(-100..=100).contains(&p)) {
                return Err(Failure::new(
                    ErrorCode::InvalidRequest,
                    "slot pan must be between -100 and 100.",
                ));
            }
        }
        if let Some(mode) = write.host_output_mode {
            if mode == HostOutputMode::Unknown {
                return Err(Failure::new(
                    ErrorCode::InvalidRequest,
                    "host_output_mode must be remote_only or couch_mirror.",
                ));
            }
            let can_change_host_output = is_owner || client.allows_host_control();
            if !can_change_host_output {
                return Err(Failure::new(
                    ErrorCode::NotSessionOwner,
                    MIRROR_OWNER_ONLY_MSG,
                ));
            }
        }

        if let Some(mode) = write.host_output_mode {
            self.set_host_output_mode(h, mode, None, None)?;
        }

        let snapshot = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let target_indices: Vec<(u32, usize)> = inner
                .participants
                .iter()
                .map(|p| (p.slot_id, p.bus_index))
                .collect();
            let Some(p) = inner
                .participants
                .iter_mut()
                .find(|p| p.launch_id == launch_id)
            else {
                return Err(Failure::from(Refusal::NoSession));
            };
            if let Some(own) = write.own_mix {
                let game_q15 = own
                    .game_volume_pct
                    .map_or_else(|| p.controls.game_gain_q15(), |v| pct_to_gain_q15(v, 100));
                let voice_q15 = own
                    .voice_volume_pct
                    .map_or_else(|| p.controls.voice_gain_q15(), |v| pct_to_gain_q15(v, 200));
                let (duck_depth_q15, ducking_enabled) = match own.ducking {
                    Some(level) => ducking_level_to_q15(level),
                    None => (p.controls.duck_depth_q15(), p.controls.ducking_enabled()),
                };
                let muted = own.muted.unwrap_or_else(|| p.controls.muted());
                p.controls
                    .set_own_mix(game_q15, voice_q15, duck_depth_q15, ducking_enabled, muted);
                let recall_key = (p.client_uuid.clone(), p.app_id);
                let is_owner_p = p.is_owner;
                if is_owner_p {
                    inner.owner_recall.insert(
                        recall_key,
                        SavedOwnerMix {
                            game_gain_q15: game_q15,
                            voice_gain_q15: voice_q15,
                            duck_depth_q15,
                            ducking_enabled,
                            muted,
                        },
                    );
                }
            }
            if !write.slot_updates.is_empty()
                && let Some(p) = inner.participants.iter().find(|p| p.launch_id == launch_id)
            {
                for update in &write.slot_updates {
                    if update.slot_id == p.slot_id {
                        continue; // Never override self-echo exclusion.
                    }
                    if let Some(&(_, bus_idx)) = target_indices
                        .iter()
                        .find(|(sid, _)| *sid == update.slot_id)
                    {
                        let cur = p.controls.slot(bus_idx);
                        let (cur_muted, cur_gain, cur_pan) = cur
                            .filter(|c| c.slot_id() == update.slot_id)
                            .map_or((false, UNITY_GAIN_Q15, 0), |c| {
                                (c.muted_for_me(), c.gain_q15(), c.pan_q15())
                            });
                        let muted = update.muted_for_me.unwrap_or(cur_muted);
                        let gain = update
                            .volume_pct
                            .map_or(cur_gain, |v| pct_to_gain_q15(v, 200));
                        let pan = update.pan.map_or(cur_pan, pan_pct_to_q15);
                        p.controls
                            .set_slot_override(bus_idx, update.slot_id, muted, gain, pan);
                    }
                }
            }
            inner.revision = inner.revision.wrapping_add(1);
            recompute_active(&mut inner);
            queue_broadcast(&mut inner, &self.voice_bus, &self.outgoing_pending);
            let caller = inner
                .participants
                .iter()
                .find(|p| p.launch_id == launch_id)
                .ok_or(Failure::from(Refusal::NoSession))?;
            snapshot_api_state(&inner, caller, &self.voice_bus, client)
        };
        // Probe WASAPI/disk endpoint availability strictly outside `self.inner`.
        Ok(finish_api_state(snapshot, probe_endpoint))
    }

    fn host_output_cancelled(
        &self,
        h: &Shared,
        mode: HostOutputMode,
        expected_epoch: Option<u64>,
        session: Option<&Weak<Session>>,
    ) -> bool {
        if let Some(expected) = expected_epoch
            && self.teardown_epoch.load(Ordering::Acquire) != expected
        {
            return true;
        }
        if h.stop.load(Ordering::Acquire) {
            return true;
        }
        mode == HostOutputMode::CouchMirror
            && session.is_some_and(|weak| weak.upgrade().is_none_or(|s| s.stopping()))
    }

    fn set_host_output_mode(
        &self,
        h: &Shared,
        mode: HostOutputMode,
        expected_epoch: Option<u64>,
        session: Option<&Weak<Session>>,
    ) -> Result<(), Failure> {
        // Serialize all mirror start/stop/recover transitions so any prior mirror is stopped and
        // recovered before a new one snapshots speaker mute/volume and writes its recovery journal.
        let _lifecycle = self
            .mirror_lifecycle
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.host_output_cancelled(h, mode, expected_epoch, session) {
            return Err(Failure::from(Refusal::NoSession));
        }
        let existing_mode = self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .host_output_mode;
        if existing_mode == mode {
            return Ok(());
        }
        match mode {
            HostOutputMode::RemoteOnly => {
                let dropped = {
                    let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                    inner.host_output_mode = HostOutputMode::RemoteOnly;
                    inner.mirror_fault = None;
                    inner.mirror_generation = inner.mirror_generation.wrapping_add(1);
                    self.mirror_active.store(false, Ordering::Release);
                    *self
                        .mirror_ring
                        .write()
                        .unwrap_or_else(PoisonError::into_inner) = None;
                    inner.revision = inner.revision.wrapping_add(1);
                    recompute_active(&mut inner);
                    inner.mirror.take()
                };
                drop(dropped);
                #[cfg(any(test, feature = "test-support"))]
                let skip_recover = self.logical_mirror_only_for_test();
                #[cfg(not(any(test, feature = "test-support")))]
                let skip_recover = false;
                if !skip_recover {
                    let _ = audio_party_route::recover(&h.directory);
                }
                h.warnings.clear(WARNING_MIRROR);
                Ok(())
            }
            HostOutputMode::CouchMirror => {
                #[cfg(any(test, feature = "test-support"))]
                if h.reconnect_fixture.is_some() || self.logical_mirror_only_for_test() {
                    // GPU-free test harness: toggle logical state without opening real WASAPI.
                    let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                    if inner.participants.is_empty()
                        || self.host_output_cancelled(h, mode, expected_epoch, session)
                    {
                        return Err(Failure::from(Refusal::NoSession));
                    }
                    inner.host_output_mode = HostOutputMode::CouchMirror;
                    inner.mirror_fault = None;
                    inner.revision = inner.revision.wrapping_add(1);
                    recompute_active(&mut inner);
                    return Ok(());
                }
                if self
                    .inner
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .participants
                    .is_empty()
                {
                    return Err(Failure::from(Refusal::NoSession));
                }
                if matches!(
                    audio_party_route::mirror_endpoint(&h.directory),
                    MirrorEndpoint::AlreadyPlayingOnHost(_)
                ) {
                    let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                    inner.host_output_mode = HostOutputMode::RemoteOnly;
                    inner.mirror_fault = None;
                    recompute_active(&mut inner);
                    return Err(Failure::new(
                        ErrorCode::TemporarilyUnavailable,
                        MIRROR_ALREADY_ON_SPEAKERS_MSG,
                    ));
                }
                // Stop and recover any lingering prior mirror BEFORE starting a new one so
                // `was_muted_before` and `party-audio-recovery.json` cannot be clobbered.
                let (prior_mirror, generation) = {
                    let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                    self.mirror_active.store(false, Ordering::Release);
                    *self
                        .mirror_ring
                        .write()
                        .unwrap_or_else(PoisonError::into_inner) = None;
                    inner.mirror_generation = inner.mirror_generation.wrapping_add(1);
                    (inner.mirror.take(), inner.mirror_generation)
                };
                if let Some(old) = prior_mirror {
                    drop(old);
                    let _ = audio_party_route::recover(&h.directory);
                }
                if self.host_output_cancelled(h, mode, expected_epoch, session) {
                    return Err(Failure::from(Refusal::NoSession));
                }
                let weak_host = Arc::downgrade(h);
                let on_fault: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |reason| {
                    if let Some(host) = weak_host.upgrade() {
                        host.party_audio.on_mirror_fault(&host, generation, reason);
                    }
                });
                match CouchMirror::start(&h.directory, Some(on_fault)) {
                    Ok(mirror) => {
                        let ring = mirror.ring().clone();
                        enum InstallOutcome {
                            Installed(Option<CouchMirror>),
                            Cancelled(CouchMirror),
                            Faulted(CouchMirror, String),
                        }
                        let outcome = {
                            let mut inner =
                                self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                            if inner.participants.is_empty()
                                || self.host_output_cancelled(h, mode, expected_epoch, session)
                            {
                                InstallOutcome::Cancelled(mirror)
                            } else if inner.mirror_generation != generation
                                || mirror.fault_reason().is_some()
                            {
                                if inner.mirror_generation == generation {
                                    inner.mirror_generation =
                                        inner.mirror_generation.wrapping_add(1);
                                }
                                let reason = inner
                                    .mirror_fault
                                    .clone()
                                    .or_else(|| mirror.fault_reason())
                                    .unwrap_or_else(|| MIRROR_UNAVAILABLE_MSG.to_owned());
                                self.mirror_active.store(false, Ordering::Release);
                                *self
                                    .mirror_ring
                                    .write()
                                    .unwrap_or_else(PoisonError::into_inner) = None;
                                inner.host_output_mode = HostOutputMode::RemoteOnly;
                                inner.mirror_fault = Some(reason.clone());
                                recompute_active(&mut inner);
                                InstallOutcome::Faulted(mirror, reason)
                            } else {
                                inner.host_output_mode = HostOutputMode::CouchMirror;
                                inner.mirror_fault = None;
                                *self
                                    .mirror_ring
                                    .write()
                                    .unwrap_or_else(PoisonError::into_inner) = Some(MirrorTap {
                                    owner_launch_id: inner.owner_launch_id.clone(),
                                    ring,
                                });
                                self.mirror_active.store(true, Ordering::Release);
                                inner.revision = inner.revision.wrapping_add(1);
                                recompute_active(&mut inner);
                                InstallOutcome::Installed(inner.mirror.replace(mirror))
                            }
                        };
                        match outcome {
                            InstallOutcome::Installed(previous) => {
                                drop(previous);
                                h.warnings.clear(WARNING_MIRROR);
                                Ok(())
                            }
                            InstallOutcome::Cancelled(stale) => {
                                drop(stale);
                                let _ = audio_party_route::recover(&h.directory);
                                Err(Failure::from(Refusal::NoSession))
                            }
                            InstallOutcome::Faulted(stale, reason) => {
                                drop(stale);
                                let _ = audio_party_route::recover(&h.directory);
                                h.warnings.set(WARNING_MIRROR, &reason);
                                Err(Failure::new(ErrorCode::TemporarilyUnavailable, reason))
                            }
                        }
                    }
                    Err(error) => {
                        if self.host_output_cancelled(h, mode, expected_epoch, session) {
                            return Err(Failure::from(Refusal::NoSession));
                        }
                        tracing::warn!(%error, "party audio: couch mirror could not start");
                        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                        inner.host_output_mode = HostOutputMode::RemoteOnly;
                        inner.mirror_fault = Some(MIRROR_UNAVAILABLE_MSG.to_owned());
                        recompute_active(&mut inner);
                        h.warnings.set(WARNING_MIRROR, MIRROR_UNAVAILABLE_MSG);
                        Err(Failure::new(
                            ErrorCode::TemporarilyUnavailable,
                            MIRROR_UNAVAILABLE_MSG,
                        ))
                    }
                }
            }
            HostOutputMode::Unknown => Err(Failure::new(
                ErrorCode::InvalidRequest,
                "Unknown host_output_mode.",
            )),
        }
    }

    fn on_mirror_fault(&self, h: &Shared, generation: u64, reason: String) {
        // Invoked on the mirror render thread after it has already stopped WASAPI and run
        // `audio_party_route::recover`. Must NOT lock `mirror_lifecycle` (which a stopper may hold
        // while joining the mirror thread); instead gate on `mirror_generation` under `inner`.
        let dropped = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if inner.mirror_generation != generation {
                return;
            }
            inner.mirror_generation = inner.mirror_generation.wrapping_add(1);
            self.mirror_active.store(false, Ordering::Release);
            *self
                .mirror_ring
                .write()
                .unwrap_or_else(PoisonError::into_inner) = None;
            inner.host_output_mode = HostOutputMode::RemoteOnly;
            inner.mirror_fault = Some(reason.clone());
            inner.revision = inner.revision.wrapping_add(1);
            recompute_active(&mut inner);
            queue_broadcast(&mut inner, &self.voice_bus, &self.outgoing_pending);
            inner.mirror.take()
        };
        drop(dropped);
        h.warnings.set(WARNING_MIRROR, &reason);
    }

    fn take_outgoing_for_peer(
        &self,
        control_wake: &Arc<UdpSocket>,
        peer_state: &mut PeerPartyAudio,
        s: &Arc<Session>,
    ) -> Vec<Vec<u8>> {
        match *peer_state {
            PeerPartyAudio::Ignored => return Vec::new(),
            PeerPartyAudio::Active if !self.has_outgoing() => return Vec::new(),
            PeerPartyAudio::NeedsWake | PeerPartyAudio::Active => {}
        }
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let maybe_idx = inner
            .participants
            .iter()
            .position(|part| part.launch_id == s.launch.id);
        let idx = match maybe_idx {
            Some(idx) => idx,
            None if *peer_state == PeerPartyAudio::NeedsWake
                && s.launch.role == Role::Stream
                && !s.stopping() =>
            {
                drop(inner);
                let (slot_id, _) = self.register_stream(s);
                if slot_id == 0 {
                    *peer_state = PeerPartyAudio::Ignored;
                    return Vec::new();
                }
                inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                match inner
                    .participants
                    .iter()
                    .position(|part| part.launch_id == s.launch.id)
                {
                    Some(idx) => idx,
                    None => {
                        refresh_outgoing_pending(&inner, &self.outgoing_pending);
                        return Vec::new();
                    }
                }
            }
            None => {
                refresh_outgoing_pending(&inner, &self.outgoing_pending);
                return Vec::new();
            }
        };
        let part = &mut inner.participants[idx];
        if !part.opted_in {
            *peer_state = PeerPartyAudio::Ignored;
            return Vec::new();
        }
        if part.wake.is_none() {
            part.wake = Some(control_wake.clone());
        }
        *peer_state = PeerPartyAudio::Active;
        let frames = if part.outgoing.is_empty() {
            Vec::new()
        } else {
            part.outgoing.drain(..).collect()
        };
        refresh_outgoing_pending(&inner, &self.outgoing_pending);
        frames
    }
}

/// Syncs slot membership from `multiclient` using already-collected live stream sessions.
pub(crate) fn sync_slots_with_live(h: &Shared, live_streams: &[Arc<Session>]) {
    h.party_audio.sync_from_live_streams(h, live_streams);
}

/// The launch opt-in gate for an incoming `0x554C` command: DESCRIBE offers
/// `0x554C` only to a `Role::Stream` launch that asked with `rlPartyAudio=1`
/// (`crate::extensions::party_audio_stream`, the same test
/// [`PeerPartyAudio::from_launch`] caches), so a peer whose launch never opted
/// in is ignored here too, however it speaks. `None` for such a peer and for a
/// payload that is not a valid command.
fn accepted_command(s: &Session, payload: &[u8]) -> Option<PartyAudioCommand> {
    if PeerPartyAudio::from_launch(&s.launch) == PeerPartyAudio::Ignored {
        tracing::debug!(
            client = %s.launch.client.name,
            "ignoring 0x554C party audio from a peer that did not opt in at launch"
        );
        return None;
    }
    match PartyAudioMessage::decode(payload) {
        Some(PartyAudioMessage::Command(cmd)) => Some(cmd),
        _ => {
            tracing::debug!(len = payload.len(), "invalid 0x554C party audio command");
            None
        }
    }
}

/// Called from `stream/control/extensions.rs` on incoming `0x554C` frames.
pub(super) fn handle_control(
    h: &Shared,
    control_wake: &Arc<UdpSocket>,
    p: &mut ControlPeer,
    s: &Arc<Session>,
    payload: &[u8],
    encrypted: bool,
) {
    if !encrypted {
        tracing::debug!("ignoring unencrypted 0x554C party audio packet");
        return;
    }
    if s.launch.role != Role::Stream {
        return;
    }
    let Some(cmd) = accepted_command(s, payload) else {
        return;
    };
    let (slot_id, _) = h.party_audio.register_stream(s);
    match cmd.opcode {
        Opcode::SetOwnMix => {
            if slot_id != 0 {
                p.party_audio = PeerPartyAudio::Active;
            }
            apply_wire_own_mix(&h.party_audio, control_wake, s, &cmd);
        }
        Opcode::SetGuestSlot => {
            if slot_id != 0 {
                p.party_audio = PeerPartyAudio::Active;
            }
            apply_wire_guest_slot(&h.party_audio, control_wake, s, &cmd);
        }
        Opcode::SetHostOutput => {
            if slot_id != 0 {
                p.party_audio = PeerPartyAudio::Active;
            }
            apply_wire_host_output(h, control_wake, s, &cmd);
        }
        Opcode::StateSync => {}
    }
}

/// Called from `stream/control/extensions.rs` in `send_extension_updates` to flush queued `0x554C`
/// `StateSync` packets for opted-in peers. Stock clients never receive `0x554C`.
pub(super) fn send_outgoing(
    h: &Shared,
    control_wake: &Arc<UdpSocket>,
    host: &mut Host<ControlSocket>,
    peer_id: PeerID,
    p: &mut ControlPeer,
    s: &Arc<Session>,
) {
    let frames = h
        .party_audio
        .take_outgoing_for_peer(control_wake, &mut p.party_audio, s);
    for frame in frames {
        match p.encrypt(s, PARTY_AUDIO_CONTROL_MESSAGE_TYPE, &frame) {
            Ok(message) => {
                if let Err(error) = host
                    .peer_mut(peer_id)
                    .send(0, &Packet::new(message, PacketKind::Reliable))
                {
                    tracing::debug!(%error, "party audio StateSync not sent");
                }
            }
            Err(error) => {
                tracing::debug!(error = %format!("{error:#}"), "party audio StateSync not encrypted");
            }
        }
    }
}

fn apply_wire_own_mix(
    hub: &PartyHub,
    control_wake: &Arc<UdpSocket>,
    s: &Arc<Session>,
    cmd: &PartyAudioCommand,
) {
    let mut inner = hub.inner.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(p) = inner
        .participants
        .iter_mut()
        .find(|p| p.launch_id == s.launch.id)
    else {
        return;
    };
    p.opted_in = true;
    p.wake = Some(control_wake.clone());
    let game_q15 = cmd.game_gain_q15.min(MAX_GAME_GAIN_Q15);
    let voice_q15 = cmd.voice_gain_q15;
    let ducking_enabled = cmd.flags & wire_flags::DUCKING_ENABLED != 0;
    let duck_depth_q15 = if ducking_enabled {
        cmd.duck_depth_q15.clamp(MIN_DUCK_Q15, DUCK_OFF_Q15)
    } else {
        DUCK_OFF_Q15
    };
    let muted = cmd.flags & wire_flags::MUTED != 0;
    p.controls
        .set_own_mix(game_q15, voice_q15, duck_depth_q15, ducking_enabled, muted);
    let is_owner = p.is_owner;
    let recall_key = (p.client_uuid.clone(), p.app_id);
    if is_owner {
        inner.owner_recall.insert(
            recall_key,
            SavedOwnerMix {
                game_gain_q15: game_q15,
                voice_gain_q15: voice_q15,
                duck_depth_q15,
                ducking_enabled,
                muted,
            },
        );
    }
    inner.revision = inner.revision.wrapping_add(1);
    recompute_active(&mut inner);
    queue_state_for_launch(
        &mut inner,
        &hub.voice_bus,
        &hub.outgoing_pending,
        &s.launch.id,
    );
}

fn apply_wire_guest_slot(
    hub: &PartyHub,
    control_wake: &Arc<UdpSocket>,
    s: &Arc<Session>,
    cmd: &PartyAudioCommand,
) {
    let mut inner = hub.inner.lock().unwrap_or_else(PoisonError::into_inner);
    let target_bus = inner
        .participants
        .iter()
        .find(|p| p.slot_id == cmd.target_slot_id)
        .map(|p| p.bus_index);
    let Some(p) = inner
        .participants
        .iter_mut()
        .find(|p| p.launch_id == s.launch.id)
    else {
        return;
    };
    p.opted_in = true;
    p.wake = Some(control_wake.clone());
    if cmd.target_slot_id != 0
        && cmd.target_slot_id != p.slot_id
        && let Some(bus_index) = target_bus
    {
        let muted_for_me = cmd.flags & wire_flags::MUTED != 0;
        let pan_q15 = cmd.target_pan_q15.clamp(MIN_PAN_Q15, MAX_PAN_Q15);
        p.controls.set_slot_override(
            bus_index,
            cmd.target_slot_id,
            muted_for_me,
            cmd.voice_gain_q15,
            pan_q15,
        );
        inner.revision = inner.revision.wrapping_add(1);
        recompute_active(&mut inner);
    }
    queue_state_for_launch(
        &mut inner,
        &hub.voice_bus,
        &hub.outgoing_pending,
        &s.launch.id,
    );
}

fn apply_wire_host_output(
    h: &Shared,
    control_wake: &Arc<UdpSocket>,
    s: &Arc<Session>,
    cmd: &PartyAudioCommand,
) {
    let hub = &h.party_audio;
    let is_owner = s.launch.guest().is_none();
    let host_control = h
        .paired
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clients
        .iter()
        .find(|c| c.uuid == s.launch.client.uuid)
        .is_some_and(Client::allows_host_control);
    let allowed = is_owner || host_control;
    {
        let mut inner = hub.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(p) = inner
            .participants
            .iter_mut()
            .find(|p| p.launch_id == s.launch.id)
        {
            p.opted_in = true;
            p.wake = Some(control_wake.clone());
        }
        if !allowed {
            tracing::warn!(
                client = %s.launch.client.name,
                "party audio: non-owner guest refused SetHostOutput; resyncing authoritative state"
            );
            queue_state_for_launch(
                &mut inner,
                &hub.voice_bus,
                &hub.outgoing_pending,
                &s.launch.id,
            );
            return;
        }
    }
    let desired = if cmd.flags & wire_flags::HOST_COUCH_MIRROR != 0 {
        HostOutputMode::CouchMirror
    } else {
        HostOutputMode::RemoteOnly
    };
    let epoch = hub.teardown_epoch.load(Ordering::Acquire);
    hub.enqueue_control_task(ControlTask::SetHostOutput {
        host: Arc::downgrade(h),
        session: Arc::downgrade(s),
        mode: desired,
        epoch,
    });
}

fn recompute_active(inner: &mut HubInner) {
    let multi = inner.participants.len() >= 2;
    let mirror = inner.host_output_mode == HostOutputMode::CouchMirror;
    for p in &inner.participants {
        let active = multi || mirror || p.controls.has_non_default_mix();
        p.controls.set_active(active);
    }
}

fn build_wire_state(inner: &HubInner, caller: &Participant, bus: &PartyVoiceBus) -> WireState {
    let mut flags = 0u16;
    if caller.controls.muted() {
        flags |= wire_flags::MUTED;
    }
    if caller.controls.ducking_enabled() {
        flags |= wire_flags::DUCKING_ENABLED;
    }
    if inner.host_output_mode == HostOutputMode::CouchMirror {
        flags |= wire_flags::HOST_COUCH_MIRROR;
    }
    // Active session: DSP fast-path bypass is tracked separately via `controls.is_active()`,
    // while `PARTY_ACTIVE` tells clients the stream's party mixer controls are interactive.
    flags |= wire_flags::PARTY_ACTIVE;
    let slots = inner
        .participants
        .iter()
        .map(|part| {
            let mut sflags = 0u16;
            if part.slot_id == caller.slot_id {
                sflags |= slot_flags::IS_SELF;
            }
            if part.is_owner {
                sflags |= slot_flags::IS_OWNER;
            }
            if let Some(voice) = bus.slot(part.bus_index) {
                if voice.mic_active() {
                    sflags |= slot_flags::MIC_ACTIVE;
                }
                if voice.speaking() {
                    sflags |= slot_flags::SPEAKING;
                }
            }
            let (muted_for_me, gain_q15, pan_q15) = caller
                .controls
                .slot(part.bus_index)
                .filter(|ctrl| ctrl.slot_id() == part.slot_id)
                .map_or((false, UNITY_GAIN_Q15, 0), |ctrl| {
                    (ctrl.muted_for_me(), ctrl.gain_q15(), ctrl.pan_q15())
                });
            if muted_for_me && part.slot_id != caller.slot_id {
                sflags |= slot_flags::MUTED;
            }
            SlotSummary {
                slot_id: part.slot_id,
                flags: sflags,
                gain_q15,
                pan_q15,
            }
        })
        .collect();
    WireState {
        flags,
        revision: inner.revision as u32,
        game_gain_q15: caller.controls.game_gain_q15(),
        voice_gain_q15: caller.controls.voice_gain_q15(),
        duck_depth_q15: caller.controls.duck_depth_q15(),
        target_pan_q15: 0,
        target_slot_id: caller.slot_id,
        slots,
    }
}

fn refresh_outgoing_pending(inner: &HubInner, outgoing_pending: &AtomicBool) {
    let any_pending = inner
        .participants
        .iter()
        .any(|part| !part.outgoing.is_empty());
    outgoing_pending.store(any_pending, Ordering::Release);
}

fn queue_broadcast(inner: &mut HubInner, bus: &PartyVoiceBus, outgoing_pending: &AtomicBool) {
    let encoded: Vec<(usize, Vec<u8>)> = inner
        .participants
        .iter()
        .enumerate()
        .filter(|(_, p)| p.opted_in)
        .filter_map(|(i, p)| {
            let wire = build_wire_state(inner, p, bus);
            wire.encode().map(|bytes| (i, bytes))
        })
        .collect();
    if encoded.is_empty() {
        return;
    }
    outgoing_pending.store(true, Ordering::Release);
    for (i, bytes) in encoded {
        let p = &mut inner.participants[i];
        if p.outgoing.len() >= 8 {
            p.outgoing.pop_front();
        }
        p.outgoing.push_back(bytes);
        if let Some(wake) = &p.wake {
            let _ = wake.send(&[1]);
        }
    }
}

fn queue_state_for_launch(
    inner: &mut HubInner,
    bus: &PartyVoiceBus,
    outgoing_pending: &AtomicBool,
    launch_id: &str,
) {
    let Some(idx) = inner
        .participants
        .iter()
        .position(|p| p.launch_id == launch_id)
    else {
        return;
    };
    if !inner.participants[idx].opted_in {
        return;
    }
    let Some(bytes) = build_wire_state(inner, &inner.participants[idx], bus).encode() else {
        return;
    };
    let p = &mut inner.participants[idx];
    if p.outgoing.len() >= 8 {
        p.outgoing.pop_front();
    }
    p.outgoing.push_back(bytes);
    outgoing_pending.store(true, Ordering::Release);
    if let Some(wake) = &p.wake {
        let _ = wake.send(&[1]);
    }
}

fn ducking_level_to_q15(level: DuckingLevel) -> (u16, bool) {
    match level {
        DuckingLevel::Subtle => (DUCK_SUBTLE_Q15, true),
        DuckingLevel::Clear => (DUCK_CLEAR_Q15, true),
        DuckingLevel::Off | DuckingLevel::Unknown => (DUCK_OFF_Q15, false),
    }
}

fn q15_to_ducking_level(enabled: bool, depth_q15: u16) -> DuckingLevel {
    if !enabled || depth_q15 >= DUCK_OFF_Q15 {
        DuckingLevel::Off
    } else if depth_q15 <= 12_000 {
        DuckingLevel::Clear
    } else {
        DuckingLevel::Subtle
    }
}

enum MirrorAvailability {
    Available(String),
    AlreadyPlayingOnHost(String),
    Unavailable,
}

fn mirror_availability_from_endpoint(endpoint: MirrorEndpoint) -> MirrorAvailability {
    match endpoint {
        MirrorEndpoint::Available(ep) => MirrorAvailability::Available(ep.name),
        MirrorEndpoint::AlreadyPlayingOnHost(ep) => {
            MirrorAvailability::AlreadyPlayingOnHost(ep.name)
        }
        MirrorEndpoint::Unavailable => MirrorAvailability::Unavailable,
    }
}

fn resolve_host_output_state(
    mode: HostOutputMode,
    can_toggle_host: bool,
    availability: MirrorAvailability,
    mirror_fault: Option<&str>,
) -> HostOutputState {
    let endpoint_name = match &availability {
        MirrorAvailability::Available(name) | MirrorAvailability::AlreadyPlayingOnHost(name) => {
            Some(name.clone())
        }
        MirrorAvailability::Unavailable => None,
    };
    let (configurable, reason, message) = if !can_toggle_host {
        (
            false,
            Some(api_reason::NOT_SESSION_OWNER.to_owned()),
            Some(MIRROR_OWNER_ONLY_MSG.to_owned()),
        )
    } else if matches!(availability, MirrorAvailability::AlreadyPlayingOnHost(_)) {
        (
            false,
            Some(api_reason::DISABLED.to_owned()),
            Some(MIRROR_ALREADY_ON_SPEAKERS_MSG.to_owned()),
        )
    } else if let Some(fault) = mirror_fault {
        (
            matches!(availability, MirrorAvailability::Available(_)),
            Some(api_reason::ENDPOINT_UNAVAILABLE.to_owned()),
            Some(fault.to_owned()),
        )
    } else if matches!(availability, MirrorAvailability::Unavailable) {
        (
            false,
            Some(api_reason::ENDPOINT_UNAVAILABLE.to_owned()),
            Some(MIRROR_UNAVAILABLE_MSG.to_owned()),
        )
    } else {
        (true, None, None)
    };
    HostOutputState {
        mode,
        configurable,
        endpoint_name,
        reason,
        message,
    }
}

fn probe_mirror_availability(h: &Shared) -> MirrorAvailability {
    #[cfg(any(test, feature = "test-support"))]
    if h.reconnect_fixture.is_some() {
        return MirrorAvailability::Available("Speakers (Test Fixture)".to_owned());
    }
    mirror_availability_from_endpoint(audio_party_route::mirror_endpoint(&h.directory))
}

struct ApiSnapshot {
    revision: u64,
    caller_slot_id: u32,
    caller_is_owner: bool,
    can_toggle_host: bool,
    host_output_mode: HostOutputMode,
    active_mirror_endpoint: Option<String>,
    mirror_fault: Option<String>,
    own_mix: OwnMix,
    slots: Vec<SlotMix>,
}

fn snapshot_api_state(
    inner: &HubInner,
    caller: &Participant,
    bus: &PartyVoiceBus,
    client: &Client,
) -> ApiSnapshot {
    let can_toggle_host = caller.is_owner || client.allows_host_control();
    let slots = inner
        .participants
        .iter()
        .map(|part| {
            let is_self = part.slot_id == caller.slot_id;
            let (mic_active, speaking) = bus
                .slot(part.bus_index)
                .map_or((false, false), |s| (s.mic_active(), s.speaking()));
            let (muted_for_me, gain_q15, pan_q15) = caller
                .controls
                .slot(part.bus_index)
                .filter(|c| c.slot_id() == part.slot_id)
                .map_or((false, UNITY_GAIN_Q15, 0), |c| {
                    (c.muted_for_me(), c.gain_q15(), c.pan_q15())
                });
            SlotMix {
                slot_id: part.slot_id,
                device_name: part.device_name.clone(),
                is_owner: part.is_owner,
                is_self,
                mic_active,
                speaking,
                muted_for_me: !is_self && muted_for_me,
                volume_pct: gain_q15_to_pct(gain_q15),
                pan: pan_q15_to_pct(pan_q15),
            }
        })
        .collect();
    ApiSnapshot {
        revision: inner.revision,
        caller_slot_id: caller.slot_id,
        caller_is_owner: caller.is_owner,
        can_toggle_host,
        host_output_mode: inner.host_output_mode,
        active_mirror_endpoint: inner
            .mirror
            .as_ref()
            .map(|mirror| mirror.endpoint_name().to_owned()),
        mirror_fault: inner.mirror_fault.clone(),
        own_mix: OwnMix {
            game_volume_pct: gain_q15_to_pct(caller.controls.game_gain_q15()),
            voice_volume_pct: gain_q15_to_pct(caller.controls.voice_gain_q15()),
            ducking: q15_to_ducking_level(
                caller.controls.ducking_enabled(),
                caller.controls.duck_depth_q15(),
            ),
            muted: caller.controls.muted(),
        },
        slots,
    }
}

fn finish_api_state(
    snapshot: ApiSnapshot,
    probe_endpoint: impl FnOnce() -> MirrorAvailability,
) -> ApiState {
    let availability = match snapshot.active_mirror_endpoint {
        Some(name) => MirrorAvailability::Available(name),
        None => probe_endpoint(),
    };
    let host_output = resolve_host_output_state(
        snapshot.host_output_mode,
        snapshot.can_toggle_host,
        availability,
        snapshot.mirror_fault.as_deref(),
    );
    ApiState {
        revision: snapshot.revision,
        active: true,
        reason: None,
        caller_slot_id: snapshot.caller_slot_id,
        caller_is_owner: snapshot.caller_is_owner,
        host_output,
        own_mix: snapshot.own_mix,
        slots: snapshot.slots,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::test_support::Fixture;
    use butterpollo_media_policy::rtsp::Negotiated;
    use std::sync::mpsc;

    #[test]
    fn resolve_host_output_disables_mirror_when_audio_already_plays_on_host_speakers() {
        let state = resolve_host_output_state(
            HostOutputMode::RemoteOnly,
            true,
            MirrorAvailability::AlreadyPlayingOnHost("Speakers (Realtek)".into()),
            None,
        );
        assert!(!state.configurable);
        assert_eq!(state.endpoint_name.as_deref(), Some("Speakers (Realtek)"));
        assert_eq!(state.reason.as_deref(), Some(api_reason::DISABLED));
        assert_eq!(
            state.message.as_deref(),
            Some(MIRROR_ALREADY_ON_SPEAKERS_MSG)
        );

        let available = resolve_host_output_state(
            HostOutputMode::RemoteOnly,
            true,
            MirrorAvailability::Available("Speakers (Realtek)".into()),
            None,
        );
        assert!(available.configurable);
        assert_eq!(available.reason, None);
        assert_eq!(available.message, None);

        let guest = resolve_host_output_state(
            HostOutputMode::RemoteOnly,
            false,
            MirrorAvailability::AlreadyPlayingOnHost("Speakers (Realtek)".into()),
            None,
        );
        assert!(!guest.configurable);
        assert_eq!(guest.reason.as_deref(), Some(api_reason::NOT_SESSION_OWNER));
    }

    #[test]
    fn remote_monitor_is_not_registered_and_cannot_push_mirror_or_break_solo_bypass() {
        let f = Fixture::new();
        let hub = PartyHub::new();

        let owner_session =
            Session::new(f.launch(f.client(0), Role::Stream), Negotiated::default());
        let (owner_slot, owner_controls) = hub.register_stream(&owner_session);
        assert_eq!(owner_slot, 1);
        assert!(!owner_controls.is_active());

        // RemoteMonitor also has `guest().is_none()`, but must never register as a party owner.
        let mut monitor_client = f.client(0);
        monitor_client.uuid = "monitor-client".into();
        let monitor_session = Session::new(
            f.launch(monitor_client, Role::RemoteMonitor),
            Negotiated::default(),
        );
        assert!(monitor_session.launch.guest().is_none());
        let (monitor_slot, _) = hub.register_stream(&monitor_session);
        assert_eq!(monitor_slot, 0);
        assert_eq!(hub.inner.lock().unwrap().participants.len(), 1);
        assert!(
            !owner_controls.is_active(),
            "RemoteMonitor must not disable the 0 ms solo DSP bypass"
        );

        // Activate a test mirror ring and verify only the designated owner launch_id may push.
        let ring = Arc::new(CouchMirrorRing::new());
        *hub.mirror_ring.write().unwrap() = Some(MirrorTap {
            owner_launch_id: hub.inner.lock().unwrap().owner_launch_id.clone(),
            ring: ring.clone(),
        });
        hub.mirror_active.store(true, Ordering::Release);

        hub.push_mirror(&monitor_session.launch.id, &[0.0, 0.0, 0.0, 0.0], 2);
        let mut out = [0.0f32; 4];
        assert_eq!(
            ring.pop_stereo_frames(&mut out),
            0,
            "RemoteMonitor must never write into CouchMirrorRing"
        );

        hub.push_mirror(&owner_session.launch.id, &[0.5, -0.5, 0.25, -0.25], 2);
        assert_eq!(ring.pop_stereo_frames(&mut out), 2);
        assert_eq!(out, [0.5, -0.5, 0.25, -0.25]);

        // If a second non-guest Role::Stream overlaps briefly during reconnect, designation moves
        // atomically to the new owner so the old owner cannot race the single-producer ring.
        let reconnect_session =
            Session::new(f.launch(f.client(0), Role::Stream), Negotiated::default());
        let (reconnect_slot, _) = hub.register_stream(&reconnect_session);
        assert_ne!(reconnect_slot, 0);

        hub.push_mirror(&owner_session.launch.id, &[0.9, 0.9], 2);
        assert_eq!(
            ring.pop_stereo_frames(&mut out),
            0,
            "superseded owner launch_id must not race CouchMirrorRing"
        );
        hub.push_mirror(&reconnect_session.launch.id, &[0.75, -0.75], 2);
        assert_eq!(ring.pop_stereo_frames(&mut out), 1);
        assert_eq!(&out[..2], &[0.75, -0.75]);
    }

    #[test]
    fn mirror_lifecycle_serializes_teardown_before_new_start_and_ignores_stale_faults() {
        let f = Fixture::new();
        let hub = f.host.party_audio.clone();

        // Hold `mirror_lifecycle` to simulate an in-flight teardown/recovery; a concurrent
        // `teardown` / `set_host_output_mode` must block until the prior lifecycle completes.
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();

        let guard = hub.mirror_lifecycle.lock().unwrap();
        let hub_bg = hub.clone();
        let dir = f.host.directory.clone();
        let worker = std::thread::spawn(move || {
            entered_tx.send(()).unwrap();
            hub_bg.teardown(&dir);
            done_tx.send(()).unwrap();
        });
        entered_rx.recv().unwrap();
        // While the first lifecycle holds the mutex, the second must not finish early.
        assert!(
            done_rx.recv_timeout(Duration::from_millis(40)).is_err(),
            "teardown must serialize behind mirror_lifecycle"
        );
        release_tx.send(()).unwrap();
        let _ = release_rx.recv();
        drop(guard);
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("teardown completes once lifecycle lock releases");
        worker.join().unwrap();

        // Stale mirror fault from an older generation must not clobber a newer active mirror.
        {
            let mut inner = hub.inner.lock().unwrap();
            inner.host_output_mode = HostOutputMode::CouchMirror;
            inner.mirror_generation = 2;
            inner.mirror_fault = None;
        }
        hub.mirror_active.store(true, Ordering::Release);
        hub.on_mirror_fault(&f.host, 1, "stale fault".into());
        assert_eq!(
            hub.inner.lock().unwrap().host_output_mode,
            HostOutputMode::CouchMirror
        );
        assert!(hub.mirror_active.load(Ordering::Acquire));

        // Matching generation clears mirror state cleanly without touching mirror_lifecycle.
        let _held_lifecycle = hub.mirror_lifecycle.lock().unwrap();
        hub.on_mirror_fault(&f.host, 2, "real device loss".into());
        assert_eq!(
            hub.inner.lock().unwrap().host_output_mode,
            HostOutputMode::RemoteOnly
        );
        assert_eq!(
            hub.inner.lock().unwrap().mirror_fault.as_deref(),
            Some("real device loss")
        );
        assert!(!hub.mirror_active.load(Ordering::Acquire));
    }

    fn loopback_wake_pair() -> (Arc<UdpSocket>, UdpSocket) {
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        rx.set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        tx.connect(rx.local_addr().unwrap()).unwrap();
        (Arc::new(tx), rx)
    }

    fn opted_in_session(f: &Fixture, uuid: &str, guest: bool) -> Arc<Session> {
        let mut client = f.client(0);
        client.uuid = uuid.into();
        client.name = uuid.into();
        f.host.paired.write().unwrap().clients.push(client.clone());
        let mut launch = f.launch(client, Role::Stream);
        launch
            .options
            .insert(party_audio::LAUNCH_PARAMETER.into(), "1".into());
        if guest {
            launch.options.insert(
                butterpollo_session::multiclient::LAUNCH_OPTION.into(),
                "1".into(),
            );
        }
        Session::new(launch, Negotiated::default())
    }

    /// Speaking on `0x554C` without the launch opt-in DESCRIBE gated
    /// (`rlPartyAudio=1` on a Stream launch) is ignored before registration,
    /// however valid the command; an opted-in stream's command is accepted.
    #[test]
    fn speaking_without_opt_in_is_ignored() {
        let f = Fixture::new();
        let cmd = PartyAudioCommand {
            opcode: Opcode::SetOwnMix,
            flags: 0,
            revision: 0,
            game_gain_q15: pct_to_gain_q15(80, 100),
            voice_gain_q15: UNITY_GAIN_Q15,
            duck_depth_q15: DUCK_OFF_Q15,
            target_pan_q15: 0,
            target_slot_id: 0,
        };
        let wire = PartyAudioMessage::Command(cmd).encode().unwrap();

        let stock = Session::new(f.launch(f.client(0), Role::Stream), Negotiated::default());
        assert_eq!(
            PeerPartyAudio::from_launch(&stock.launch),
            PeerPartyAudio::Ignored
        );
        assert_eq!(accepted_command(&stock, &wire), None);

        let opted_in = opted_in_session(&f, "peer-speaking", false);
        assert_eq!(accepted_command(&opted_in, &wire), Some(cmd));
    }

    #[test]
    fn send_outgoing_fast_path_skips_inner_lock_when_idle_or_not_opted_in() {
        let f = Fixture::new();
        let hub = Arc::new(PartyHub::new());
        let (wake, _wake_rx) = loopback_wake_pair();

        // 1) Stock (non-opted-in) peer never touches `PartyHub::inner`.
        let stock_session =
            Session::new(f.launch(f.client(0), Role::Stream), Negotiated::default());
        let stock_state = PeerPartyAudio::from_launch(&stock_session.launch);
        assert_eq!(stock_state, PeerPartyAudio::Ignored);
        {
            let _held_inner = hub.inner.lock().unwrap();
            let hub_bg = hub.clone();
            let wake_bg = wake.clone();
            let stock_bg = stock_session.clone();
            let (done_tx, done_rx) = mpsc::channel();
            let t = thread::spawn(move || {
                let mut state = stock_state;
                let frames = hub_bg.take_outgoing_for_peer(&wake_bg, &mut state, &stock_bg);
                done_tx.send((state, frames)).unwrap();
            });
            let (state, frames) = done_rx
                .recv_timeout(Duration::from_millis(500))
                .expect("stock peer fast path must not touch PartyHub::inner");
            t.join().unwrap();
            assert_eq!(state, PeerPartyAudio::Ignored);
            assert!(frames.is_empty());
        }

        // 2) Opted-in peers settle once via NeedsWake -> Active, drain initial StateSync, and then
        //    skip `PartyHub::inner` completely while `outgoing_pending` is false.
        let peer_a = opted_in_session(&f, "peer-a", false);
        let peer_b = opted_in_session(&f, "peer-b", true);
        let mut state_a = PeerPartyAudio::from_launch(&peer_a.launch);
        let mut state_b = PeerPartyAudio::from_launch(&peer_b.launch);
        assert_eq!(state_a, PeerPartyAudio::NeedsWake);
        assert_eq!(state_b, PeerPartyAudio::NeedsWake);

        let initial_a = hub.take_outgoing_for_peer(&wake, &mut state_a, &peer_a);
        assert_eq!(state_a, PeerPartyAudio::Active);
        assert_eq!(initial_a.len(), 1);
        assert!(!hub.has_outgoing());

        let initial_b = hub.take_outgoing_for_peer(&wake, &mut state_b, &peer_b);
        assert_eq!(state_b, PeerPartyAudio::Active);
        assert_eq!(initial_b.len(), 1);
        // Joining B also broadcast an update to A, so `outgoing_pending` stays true until A drains.
        assert!(hub.has_outgoing());
        let join_a = hub.take_outgoing_for_peer(&wake, &mut state_a, &peer_a);
        assert_eq!(join_a.len(), 1);
        assert!(!hub.has_outgoing());

        // Hold `hub.inner` and prove idle Active peers return immediately without locking `inner`.
        {
            let _held_inner = hub.inner.lock().unwrap();
            let hub_bg = hub.clone();
            let wake_bg = wake.clone();
            let a_bg = peer_a.clone();
            let b_bg = peer_b.clone();
            let (done_tx, done_rx) = mpsc::channel();
            let t = thread::spawn(move || {
                let mut sa = state_a;
                let mut sb = state_b;
                let fa = hub_bg.take_outgoing_for_peer(&wake_bg, &mut sa, &a_bg);
                let fb = hub_bg.take_outgoing_for_peer(&wake_bg, &mut sb, &b_bg);
                done_tx.send((fa, fb)).unwrap();
            });
            let (fa, fb) = done_rx
                .recv_timeout(Duration::from_millis(500))
                .expect("idle Active peers must not lock PartyHub::inner");
            t.join().unwrap();
            assert!(fa.is_empty());
            assert!(fb.is_empty());
        }

        // 3) Queueing a frame for A only must keep `outgoing_pending` true when B drains first.
        apply_wire_own_mix(
            &hub,
            &wake,
            &peer_a,
            &PartyAudioCommand {
                opcode: Opcode::SetOwnMix,
                flags: 0,
                revision: 0,
                game_gain_q15: pct_to_gain_q15(80, 100),
                voice_gain_q15: UNITY_GAIN_Q15,
                duck_depth_q15: DUCK_OFF_Q15,
                target_pan_q15: 0,
                target_slot_id: 0,
            },
        );
        assert!(hub.has_outgoing());
        assert!(
            hub.take_outgoing_for_peer(&wake, &mut state_b, &peer_b)
                .is_empty()
        );
        assert!(
            hub.has_outgoing(),
            "draining peer B must not clear outgoing_pending while peer A still has a frame"
        );
        let updated_a = hub.take_outgoing_for_peer(&wake, &mut state_a, &peer_a);
        assert_eq!(updated_a.len(), 1);
        assert!(!hub.has_outgoing());
    }

    #[test]
    fn api_state_and_apply_api_write_probe_endpoint_without_holding_inner() {
        let f = Fixture::new();
        let client = f.client(u32::MAX);
        let session = Session::new(
            f.launch(client.clone(), Role::Stream),
            Negotiated::default(),
        );
        f.host
            .sessions
            .lock()
            .unwrap()
            .active
            .insert(session.launch.id.clone(), session.clone());

        let mut read_probed = false;
        let state = f
            .host
            .party_audio
            .api_state_with_probe(&f.host, &client, || {
                assert!(
                    f.host.party_audio.inner.try_lock().is_ok(),
                    "api_state must not hold PartyHub::inner during mirror_endpoint probe"
                );
                read_probed = true;
                MirrorAvailability::Available("Speakers (Probe)".into())
            });
        assert!(read_probed);
        assert!(state.active);
        assert!(state.host_output.configurable);
        assert_eq!(
            state.host_output.endpoint_name.as_deref(),
            Some("Speakers (Probe)")
        );

        let write = PartyAudioWrite {
            own_mix: Some(rubylight_native_api::party_audio::OwnMixWrite {
                game_volume_pct: Some(75),
                voice_volume_pct: None,
                ducking: None,
                muted: None,
            }),
            slot_updates: Vec::new(),
            host_output_mode: None,
        };
        let mut write_probed = false;
        let updated = f
            .host
            .party_audio
            .apply_api_write_with_probe(&f.host, &client, &write, || {
                assert!(
                    f.host.party_audio.inner.try_lock().is_ok(),
                    "apply_api_write must not hold PartyHub::inner during mirror_endpoint probe"
                );
                write_probed = true;
                MirrorAvailability::AlreadyPlayingOnHost("Speakers (Direct)".into())
            })
            .expect("valid write succeeds");
        assert!(write_probed);
        assert_eq!(updated.own_mix.game_volume_pct, 75);
        assert!(!updated.host_output.configurable);
        assert_eq!(
            updated.host_output.reason.as_deref(),
            Some(api_reason::DISABLED)
        );
    }

    #[test]
    fn offloaded_host_output_and_unregister_preserve_fifo_order_and_emit_state_sync() {
        let f = Fixture::new();
        let hub = f.host.party_audio.clone();
        hub.logical_mirror_only.store(true, Ordering::Release);

        let owner = opted_in_session(&f, "owner-fifo", false);
        let guest = opted_in_session(&f, "guest-fifo", true);
        let (owner_wake, _owner_wake_rx) = loopback_wake_pair();
        let (guest_wake, guest_wake_rx) = loopback_wake_pair();
        let mut owner_state = PeerPartyAudio::from_launch(&owner.launch);
        let mut guest_state = PeerPartyAudio::from_launch(&guest.launch);

        let _ = hub.take_outgoing_for_peer(&owner_wake, &mut owner_state, &owner);
        let _ = hub.take_outgoing_for_peer(&guest_wake, &mut guest_state, &guest);
        let _ = hub.take_outgoing_for_peer(&owner_wake, &mut owner_state, &owner);
        let mut drain_buf = [0u8; 16];
        while guest_wake_rx.recv(&mut drain_buf).is_ok() {}

        // Hold `mirror_lifecycle` to simulate a slow CouchMirror::start / WASAPI recovery.
        // Both wire SetHostOutput and async unregister must return immediately without blocking.
        let lifecycle_guard = hub.mirror_lifecycle.lock().unwrap();
        let started = Instant::now();
        apply_wire_host_output(
            &f.host,
            &owner_wake,
            &owner,
            &PartyAudioCommand {
                opcode: Opcode::SetHostOutput,
                flags: wire_flags::HOST_COUCH_MIRROR,
                revision: 0,
                game_gain_q15: UNITY_GAIN_Q15,
                voice_gain_q15: UNITY_GAIN_Q15,
                duck_depth_q15: DUCK_OFF_Q15,
                target_pan_q15: 0,
                target_slot_id: 0,
            },
        );
        hub.unregister_stream_async(&f.host, &owner.launch.id);
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "wire SetHostOutput and async unregister must never block on mirror_lifecycle"
        );
        assert_eq!(
            hub.inner.lock().unwrap().participants.len(),
            2,
            "tasks remain serialized behind mirror_lifecycle until it releases"
        );
        drop(lifecycle_guard);

        // Wait for the serialized worker to run SetHostOutput(CouchMirror) then Unregister(owner).
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut guest_frames = Vec::new();
        while Instant::now() < deadline {
            let _ = guest_wake_rx.recv(&mut drain_buf);
            guest_frames.extend(hub.take_outgoing_for_peer(&guest_wake, &mut guest_state, &guest));
            if guest_frames.len() >= 2 && hub.inner.lock().unwrap().participants.len() == 1 {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(hub.inner.lock().unwrap().participants.len(), 1);
        assert!(
            guest_frames.len() >= 2,
            "expected StateSync for SetHostOutput followed by StateSync for owner unregister, got {}",
            guest_frames.len()
        );
        let decoded: Vec<WireState> = guest_frames
            .iter()
            .map(|b| WireState::decode(b).expect("valid WireState"))
            .collect();
        // FIFO order: first broadcast had 2 slots with CouchMirror enabled; second had 1 slot.
        assert_eq!(decoded[0].slots.len(), 2);
        assert_ne!(decoded[0].flags & wire_flags::HOST_COUCH_MIRROR, 0);
        assert_eq!(decoded.last().unwrap().slots.len(), 1);

        // Last-stream FIFO check: enqueue SetHostOutput(CouchMirror) then unregister the last stream
        // while holding `mirror_lifecycle`; unregister must win after SetHostOutput finishes.
        let lifecycle_guard = hub.mirror_lifecycle.lock().unwrap();
        {
            hub.inner.lock().unwrap().host_output_mode = HostOutputMode::RemoteOnly;
        }
        // Grant guest host_control so its SetHostOutput is admitted.
        f.host
            .paired
            .write()
            .unwrap()
            .clients
            .iter_mut()
            .find(|c| c.uuid == guest.launch.client.uuid)
            .unwrap()
            .perm = u32::MAX;
        apply_wire_host_output(
            &f.host,
            &guest_wake,
            &guest,
            &PartyAudioCommand {
                opcode: Opcode::SetHostOutput,
                flags: wire_flags::HOST_COUCH_MIRROR,
                revision: 0,
                game_gain_q15: UNITY_GAIN_Q15,
                voice_gain_q15: UNITY_GAIN_Q15,
                duck_depth_q15: DUCK_OFF_Q15,
                target_pan_q15: 0,
                target_slot_id: 0,
            },
        );
        hub.unregister_stream_async(&f.host, &guest.launch.id);
        drop(lifecycle_guard);

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !hub.is_empty() {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(hub.is_empty());
        assert_eq!(
            hub.inner.lock().unwrap().host_output_mode,
            HostOutputMode::RemoteOnly,
            "FIFO unregister after SetHostOutput must leave host output reset to RemoteOnly"
        );
    }

    #[test]
    fn set_host_output_rejected_after_teardown_epoch_bump_under_mirror_lifecycle() {
        let f = Fixture::new();
        let hub = f.host.party_audio.clone();
        hub.logical_mirror_only.store(true, Ordering::Release);

        let owner = opted_in_session(&f, "owner-teardown-race", false);
        let _ = hub.register_stream(&owner);
        let initial_epoch = hub.teardown_epoch.load(Ordering::Acquire);

        // Hold `mirror_lifecycle` to simulate `teardown()` running concurrently while an async
        // `SetHostOutput(CouchMirror)` worker already passed its pre-lock check and waits on
        // `mirror_lifecycle`.
        let (entered_tx, entered_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let guard = hub.mirror_lifecycle.lock().unwrap();
        let host_bg = f.host.clone();
        let owner_weak = Arc::downgrade(&owner);
        let worker = thread::spawn(move || {
            entered_tx.send(()).unwrap();
            let result = host_bg.party_audio.set_host_output_mode(
                &host_bg,
                HostOutputMode::CouchMirror,
                Some(initial_epoch),
                Some(&owner_weak),
            );
            done_tx.send(result).unwrap();
        });
        entered_rx.recv().unwrap();
        assert!(
            done_rx.recv_timeout(Duration::from_millis(30)).is_err(),
            "set_host_output_mode must wait on mirror_lifecycle"
        );

        // Teardown bumps `teardown_epoch` and completes while participants are still registered.
        hub.teardown_epoch.fetch_add(1, Ordering::AcqRel);
        drop(guard);

        let result = done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("worker finishes once mirror_lifecycle releases");
        worker.join().unwrap();
        assert!(
            result.is_err(),
            "SetHostOutput(CouchMirror) must be rejected after teardown_epoch bumped"
        );
        assert_eq!(
            hub.inner.lock().unwrap().host_output_mode,
            HostOutputMode::RemoteOnly
        );

        // A stopping session is also rejected under `mirror_lifecycle` even at the current epoch.
        let current_epoch = hub.teardown_epoch.load(Ordering::Acquire);
        owner.stop();
        assert!(
            hub.set_host_output_mode(
                &f.host,
                HostOutputMode::CouchMirror,
                Some(current_epoch),
                Some(&Arc::downgrade(&owner)),
            )
            .is_err()
        );
        assert_eq!(
            hub.inner.lock().unwrap().host_output_mode,
            HostOutputMode::RemoteOnly
        );

        // Host stop also blocks any new mirror start.
        let fresh_owner = opted_in_session(&f, "owner-host-stop", false);
        let _ = hub.register_stream(&fresh_owner);
        f.host.stop.store(true, Ordering::Release);
        assert!(
            hub.set_host_output_mode(
                &f.host,
                HostOutputMode::CouchMirror,
                Some(current_epoch),
                Some(&Arc::downgrade(&fresh_owner)),
            )
            .is_err()
        );
        assert_eq!(
            hub.inner.lock().unwrap().host_output_mode,
            HostOutputMode::RemoteOnly
        );
    }
}
