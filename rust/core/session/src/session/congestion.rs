//! Client bitrate takeover and packet-level congestion control.
use super::*;

impl<P, A> Session<P, A> {
    /// A bitrate the client set in the terms of its launch (0x553C,
    /// `stream_policy::runtime_encoder_kbps`): the host's controllers stand
    /// back for the stream.
    pub fn set_client_bitrate(&self, kbps: u32) {
        self.take_client_bitrate(kbps, launch_fec_share(&self.config));
    }
    /// [`Self::set_client_bitrate`] for a bitrate that is the encoder's own
    /// (the HTTP bitrate route): no share of the launch's is inside it.
    pub fn set_client_encoder_bitrate(&self, kbps: u32) {
        self.take_client_bitrate(kbps, 0);
    }
    /// The client's bitrate and the launch's FEC share inside it, read as
    /// one pair, as [`Self::encoder_bitrate`] reads them.
    pub fn client_bitrate(&self) -> (u32, u32) {
        loop {
            let launch = self.fec_split_launch.load(Ordering::Acquire);
            let bitrate = self.bitrate.load(Ordering::Acquire);
            if self.fec_split_launch.load(Ordering::Acquire) == launch {
                return (bitrate, launch);
            }
        }
    }
    /// Stream Doctor's bitrate step-down and its undo: `kbps` with
    /// `launch_share` of the launch's FEC inside it, so the encoder's rate
    /// moves by the same fraction and an undo gives back exactly what it had.
    /// Only while the bitrate is still `expected`, checked under the locks
    /// every client and controller write takes: false, with nothing changed,
    /// when something moved it meanwhile.
    pub fn set_client_bitrate_from(&self, expected: u32, kbps: u32, launch_share: u32) -> bool {
        self.take_client_bitrate_if(Some(expected), kbps, launch_share)
    }
    /// `launch_share` is the FEC share of the launch's that is inside `kbps`.
    fn take_client_bitrate(&self, kbps: u32, launch_share: u32) {
        self.take_client_bitrate_if(None, kbps, launch_share);
    }
    fn take_client_bitrate_if(&self, expected: Option<u32>, kbps: u32, launch_share: u32) -> bool {
        {
            // The link controller's own writes take this lock too, so none
            // lands after the client's value.
            let mut link = self.link_rate.lock().unwrap();
            let mut congestion = self.congestion.lock().unwrap();
            if expected.is_some_and(|expected| self.bitrate.load(Ordering::Acquire) != expected) {
                return false;
            }
            self.client_bitrate_owned.store(true, Ordering::Release);
            link.takeover();
            self.link_sent.set_live(false);
            congestion.takeover();
            drop(congestion);
            self.transport_sent.disable();
            self.congestion_pacing_bps.store(0, Ordering::Release);
            // The encoder reads these without the lock. In this order a frame in between
            // gets too little: never a cut's bitrate unsplit, nor (with its second look at
            // the share) a bitrate with a share put back that is not inside it.
            self.fec_split_full.store(0, Ordering::Release);
            if launch_share == 0 {
                self.fec_split_launch.store(0, Ordering::Release);
            }
            self.bitrate.store(kbps, Ordering::Release);
            self.fec_split_launch.store(launch_share, Ordering::Release);
        }
        self.launch.warnings.clear(LINK_WARNING);
        self.link_notices.note_full(kbps);
        true
    }
    /// Applies a WebRTC BWE target bitrate (kbps) unless a client owns the bitrate.
    /// Takes the bitrate locks so a concurrent client takeover never loses to a stale BWE write.
    /// Returns `Some((previous_kbps, applied_kbps))` when the bitrate changed.
    pub fn apply_webrtc_bwe_bitrate(&self, target_kbps: u32) -> Option<(u32, u32)> {
        let _link = self.link_rate.lock().unwrap();
        if self.client_bitrate_owned.load(Ordering::Acquire) {
            return None;
        }
        let ceiling = self.config.bitrate_kbps;
        let capped = if ceiling > 0 {
            target_kbps.min(ceiling)
        } else {
            target_kbps
        };
        let previous = self.bitrate.swap(capped, Ordering::AcqRel);
        (previous != capped).then_some((previous, capped))
    }
    pub fn adaptive_pacing_bps(&self, configured_bps: u64) -> u64 {
        // The bottleneck's rate, when congestion control found one.
        match self.congestion_pacing_bps.load(Ordering::Acquire) {
            0 => configured_bps,
            congestion => configured_bps.min(congestion),
        }
    }
    /// Starts packet-level congestion control for the stream: `enabled` is the
    /// host's congestion mode (`Control` armed on the client's feedback, or on
    /// from the start under `delay`; never under an explicit `off`), `maximum_kbps`
    /// the user's `max_bitrate`, `shadow` the A/B's measure-only mode. Armed is
    /// not active in effect: until the first valid 0x5547 report arrives,
    /// [`Self::tick_congestion`] applies no limit and no pace.
    pub fn configure_congestion(&self, enabled: bool, maximum_kbps: u32, shadow: bool) {
        self.rebuild_congestion(&self.config, enabled, maximum_kbps, shadow);
    }
    /// A controller for a stream whose mode or bitrate changed: a limit it set goes back to
    /// the bitrate from before it, what it learned is forgotten, a client takeover stays.
    pub fn rebuild_congestion(
        &self,
        stream: &Negotiated,
        enabled: bool,
        maximum_kbps: u32,
        shadow: bool,
    ) {
        let link = self.link_rate.lock().unwrap();
        let mut congestion = self.congestion.lock().unwrap();
        if let Some(kbps) = congestion.take_restore() {
            self.store_limited(self.bitrate.load(Ordering::Acquire), kbps, link.restore);
        }
        *congestion = congestion.rebuild(stream, enabled, maximum_kbps, shadow);
        if !congestion.active() {
            self.transport_sent.disable();
        }
        self.congestion_pacing_bps.store(0, Ordering::Release);
    }
    /// Whether congestion control is configured for this stream (0x5547 is
    /// offered to it). Armed is not yet acting: it applies nothing until a
    /// valid report arrives ([`butterpollo_media_policy::congestion::Control::feedback_seen`]).
    pub fn congestion_active(&self) -> bool {
        self.congestion.lock().unwrap().active()
    }
    /// A 0x5547 report from the client. The first valid one turns the sender's ledger on, so a
    /// client that never reports (or reports only malformed ones) costs the sender nothing;
    /// later ones are joined with it. Returns whether the report was valid.
    pub fn record_transport_feedback(&self, payload: &[u8]) -> bool {
        self.record_transport_feedback_at(payload, Instant::now())
    }
    pub(super) fn record_transport_feedback_at(&self, payload: &[u8], now: Instant) -> bool {
        let mut congestion = self.congestion.lock().unwrap();
        if !congestion.active() {
            return false;
        }
        // Validate before turning the ledger on: a malformed or stale report
        // must not start recording (in shadow mode either).
        let Some(report) = butterpollo_media_policy::congestion::TransportFeedback::decode(payload)
        else {
            return false;
        };
        if !congestion.accepts(&report) {
            return false;
        }
        if !self.transport_sent.live() {
            self.transport_sent.enable(self.config.encryption & 2 != 0);
        }
        congestion.on_report_parsed(
            &self.transport_sent,
            self.transport_sent.micros(now),
            &report,
            payload.len(),
        )
    }
    pub fn congestion_snapshot(&self) -> serde_json::Value {
        let congestion = self.congestion.lock().unwrap();
        congestion.snapshot(self.transport_sent.micros(Instant::now()))
    }
    /// Queueing delay p50/p95 (ms) and samples since the last call, for `stream timings`.
    pub fn take_congestion_window(&self) -> (Option<f64>, Option<f64>, u64) {
        self.congestion.lock().unwrap().take_window_delay()
    }
    /// Call from the feedback tick, after `tick_link_rate`: runs congestion control and
    /// applies its bitrate and pace. Returns the change to log and `(old, new)` kbps when the
    /// encoder bitrate changed.
    pub fn tick_congestion(
        &self,
        now: Instant,
        rtt: Duration,
    ) -> (
        Option<butterpollo_media_policy::congestion::Change>,
        Option<(u32, u32)>,
    ) {
        let link = self.link_rate.lock().unwrap();
        let mut congestion = self.congestion.lock().unwrap();
        if !congestion.active() {
            return (None, None);
        }
        let now_us = self.transport_sent.micros(now);
        let pace = congestion.tick(now_us, rtt, self.fec_percent(), self.stream_mode().period());
        self.congestion_pacing_bps
            .store(pace.unwrap_or(0), Ordering::Release);
        let current = self.bitrate.load(Ordering::Acquire);
        let applied = congestion.combine(current);
        self.store_limited(current, applied, link.restore.or(congestion.limited_from()));
        let change = congestion.take_change();
        let shadow = congestion.shadow();
        let link_state = link.rate.state();
        let link_limited = link.limited
            || congestion.link_wanted.is_some()
            || matches!(
                link_state,
                butterpollo_media_policy::link_rate::State::Limited
                    | butterpollo_media_policy::link_rate::State::Floor
            );
        let congestion_limited = !shadow && congestion.wanted().is_some();
        let ceiling_kbps = congestion.ceiling_kbps().max(applied);
        let notice = if shadow {
            None
        } else {
            use butterpollo_media_policy::congestion::ChangeKind;
            use butterpollo_media_policy::link_notice::{LinkNotice, LinkReason, LinkState};
            let limited_state = if link_state == butterpollo_media_policy::link_rate::State::Floor {
                LinkState::Floor
            } else {
                LinkState::Limited
            };
            match change.map(|c| c.kind) {
                Some(ChangeKind::Restored | ChangeKind::Stale) => {
                    if !link_limited && !congestion_limited {
                        congestion.set_noticed_kbps(None);
                        Some(None)
                    } else {
                        let kbps = applied.max(1);
                        congestion.set_noticed_kbps(Some(kbps));
                        Some(Some(LinkNotice {
                            state: limited_state,
                            reason: LinkReason::Network,
                            ceiling_kbps,
                            current_kbps: kbps,
                        }))
                    }
                }
                Some(ChangeKind::Overuse | ChangeKind::Loss) => {
                    let kbps = applied.max(1);
                    congestion.set_noticed_kbps(Some(kbps));
                    Some(Some(LinkNotice {
                        state: limited_state,
                        reason: LinkReason::Network,
                        ceiling_kbps,
                        current_kbps: kbps,
                    }))
                }
                None if congestion_limited && congestion.notice_step_due(applied.max(1)) => {
                    let kbps = applied.max(1);
                    congestion.set_noticed_kbps(Some(kbps));
                    Some(Some(LinkNotice {
                        state: limited_state,
                        reason: LinkReason::Network,
                        ceiling_kbps,
                        current_kbps: kbps,
                    }))
                }
                None => None,
            }
        };
        drop(congestion);
        drop(link);
        match notice {
            Some(None) => self.link_notices.note_full(applied),
            Some(Some(notice)) => self.link_notices.note(notice),
            None => {}
        }
        (change, (applied != current).then_some((current, applied)))
    }
}
