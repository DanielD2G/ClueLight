//! Application queue limits, separate from codec capacity and texture ownership.
//!
//! The AMF learning rule follows Ramazan Kara's native AMF work in Vibepollo
//! PR #461 (GPL-3.0): https://github.com/Nonary/Vibepollo/pull/461.
//! This Rust adaptation keeps the sender's budget separate from encoder depth.

use std::time::{Duration, Instant};

/// AMF's existing blocking QueryOutput allowance when querying on the stream thread.
pub const QUERY_TIMEOUT: Duration = Duration::from_millis(1);
/// AMF's blocking QueryOutput timeout when the dedicated `amf-output` thread owns queries:
/// long enough to avoid 1 kHz driver wake-up churn while staying well inside teardown bounds.
pub const OUTPUT_THREAD_QUERY_TIMEOUT: Duration = Duration::from_millis(50);
/// Tighter overlap wake-up margin when `amd_output_thread` owns completion wakes via an OS
/// event instead of 1 ms blocking `QueryOutput` polling.
pub const OUTPUT_THREAD_OVERLAP_MARGIN: Duration = Duration::from_micros(500);

/// Defer synthetic repeat-frame submission whenever the hardware encoder already has a frame
/// in flight (unless a recovery/IDR/menu-update requires an immediate encode). Prevents high
/// `minimum_fps_target` settings (e.g. 240 Hz) from filling the encoder queue with repeats
/// behind real game frames when VCN/NVENC is saturated.
#[must_use]
pub const fn defer_repeat_for_busy_encoder(
    is_repeat: bool,
    recovering: bool,
    encoder_pending: bool,
) -> bool {
    is_repeat && !recovering && encoder_pending
}

/// Whether a poll that can block for [`QUERY_TIMEOUT`] still returns by
/// `deadline`; closer to it, the poll would overshoot the claim it precedes.
pub fn query_fits(now: Instant, deadline: Instant) -> bool {
    deadline.saturating_duration_since(now) >= QUERY_TIMEOUT
}

/// The least time between two applied encoder-bitrate increases.
pub const BITRATE_INCREASE_MIN_INTERVAL: Duration = Duration::from_millis(250);

/// Whether an encoder bitrate change is due now: a decrease or an unchanged
/// rate always is, and an increase is due once it reaches 5% above the
/// applied rate or the last applied change was at least
/// [`BITRATE_INCREASE_MIN_INTERVAL`] ago. AIMD recovery otherwise asks for a
/// new rate every feedback tick, and each ask costs the encoder a driver
/// reconfiguration (AMF writes several properties; NVENC reconfigures, and
/// without dynamic bitrate support drains and resets with a forced IDR).
pub fn bitrate_increase_due(
    applied_kbps: u32,
    requested_kbps: u32,
    since_applied: Duration,
) -> bool {
    requested_kbps <= applied_kbps
        || since_applied >= BITRATE_INCREASE_MIN_INTERVAL
        || u64::from(requested_kbps - applied_kbps) * 20 >= u64::from(applied_kbps.max(1))
}

/// Whether a bitrate decrease needs an encoder reset now. Only the resetting
/// path (a driver without in-place dynamic bitrate) coalesces: every apply
/// drains the encoder and forces an IDR there, and AIMD backoff can ask for
/// less every frame. A drop of 20% or more, or one
/// [`BITRATE_INCREASE_MIN_INTERVAL`] after the last applied change, goes
/// through at once; smaller drops inside that window are deferred.
pub fn bitrate_decrease_due(
    applied_kbps: u32,
    requested_kbps: u32,
    since_applied: Duration,
    reset: bool,
) -> bool {
    requested_kbps >= applied_kbps
        || !reset
        || since_applied >= BITRATE_INCREASE_MIN_INTERVAL
        || u64::from(applied_kbps - requested_kbps) * 5 >= u64::from(applied_kbps.max(1))
}

/// One picture encoding and another queued or being sent.
pub const DEFAULT_LIMIT: usize = 2;
/// The native AMF adapter's existing bound on retained input surfaces.
pub const AMF_SURFACE_LIMIT: usize = 8;

/// Learn the smallest demonstrated AMF pipeline without shrinking its driver
/// queue or releasing surfaces before their native ownership callbacks.
#[derive(Debug)]
pub struct AmfBacklog {
    lookahead: Option<usize>,
    startup_limit: usize,
    /// Minimum steady-state admission depth (1 by default; 2 for high-Hz / async output-thread
    /// streams so VCN stays saturated across back-to-back frames without idling between polls).
    pipeline_floor: usize,
    /// Wake-up jitter margin subtracted from timed overlap lead (`QUERY_TIMEOUT * 2` when
    /// polling on the stream thread; [`OUTPUT_THREAD_OVERLAP_MARGIN`] with `amd_output_thread`).
    overlap_margin: Duration,
    retained: Option<usize>,
    outstanding: usize,
    service_time: Option<Duration>,
    frame_time: Option<Duration>,
    overlap_lead: Option<Duration>,
    overlap_at: Option<Instant>,
    drain_until: Option<Instant>,
}

impl AmfBacklog {
    /// `None` preserves the fixed budget when the driver cannot report its
    /// pre-analysis requirements. An unsupported depth must not enable learning.
    pub fn new(lookahead: Option<usize>) -> Self {
        let lookahead = lookahead.filter(|depth| *depth < AMF_SURFACE_LIMIT);
        Self {
            lookahead,
            // Priming deeper than four inputs bought no throughput and could
            // hold a burst of frames behind pre-analysis lookahead.
            startup_limit: lookahead.map_or(DEFAULT_LIMIT, |depth| (4 + depth * 2).min(4)),
            pipeline_floor: 1,
            overlap_margin: QUERY_TIMEOUT * 2,
            retained: None,
            outstanding: 0,
            service_time: None,
            frame_time: None,
            overlap_lead: None,
            overlap_at: None,
            drain_until: None,
        }
    }

    /// Enforce a minimum steady-state pipeline depth (`1..=DEFAULT_LIMIT`).
    pub fn with_pipeline_floor(mut self, floor: usize) -> Self {
        self.pipeline_floor = floor.clamp(1, DEFAULT_LIMIT);
        self
    }

    /// Tighten the timed-overlap wake margin when `amd_output_thread` wakes the stream thread
    /// via an OS event instead of 1 ms blocking `QueryOutput` polling. Keeps depth-1 latency
    /// while starting the next frame's conversion right before VCN finishes.
    pub fn with_output_thread(mut self, enabled: bool) -> Self {
        self.overlap_margin = if enabled {
            OUTPUT_THREAD_OVERLAP_MARGIN
        } else {
            QUERY_TIMEOUT * 2
        };
        self
    }

    pub fn limit(&self) -> usize {
        self.retained.map_or(self.startup_limit, |depth| {
            depth
                .saturating_add(1)
                .max(self.pipeline_floor)
                .min(AMF_SURFACE_LIMIT)
        })
    }

    pub fn admission_limit(&self, now: Instant) -> usize {
        let limit = self.limit();
        if limit == 2 && self.drain_until.is_some_and(|due| now < due) {
            1
        } else if limit == 1 && self.overlap_at.is_some_and(|due| now >= due) {
            DEFAULT_LIMIT
        } else {
            limit
        }
    }

    /// A recovery picture must reach the sender before its next input is
    /// claimed, or that input can age behind a large paced IDR. Only a proven
    /// one-input encoder may pause its usual timed overlap. Bound the pause so
    /// a driver that unexpectedly needs another input can still make progress.
    pub fn recovery_admission_limit(&self, now: Instant, accepted: Option<Instant>) -> usize {
        let probe = self
            .service_time
            .unwrap_or(QUERY_TIMEOUT)
            .saturating_mul(2)
            .clamp(QUERY_TIMEOUT * 2, Duration::from_millis(10));
        if self.limit() == 1 && accepted.is_some_and(|at| now.saturating_duration_since(at) < probe)
        {
            1
        } else {
            self.admission_limit(now)
        }
    }

    /// Conservative work to overlap with the end of a paced recovery frame.
    /// A fastest valid sample prevents temporary GPU load from claiming an
    /// unnecessarily old picture. Leave one query allowance for earlier output.
    pub fn recovery_lead(&self) -> Option<Duration> {
        (self.limit() == 1)
            .then_some(self.frame_time)
            .flatten()
            .map(|time| time.saturating_sub(QUERY_TIMEOUT))
    }

    /// Call only after SubmitInput accepts a surface, never on INPUT_FULL.
    pub fn submitted(&mut self) {
        self.submitted_at(Instant::now());
    }

    /// [`Self::submitted`] at an explicit instant, anchoring the overlap lead
    /// to this submission when starting from an idle pipeline.
    pub fn submitted_at(&mut self, now: Instant) {
        self.outstanding = self.outstanding.saturating_add(1);
        if self.outstanding == 1
            && let Some(lead) = self.overlap_lead
        {
            self.overlap_at = Some(now + lead);
        }
    }

    /// Call only for valid output matched to an accepted submission. Expiring a
    /// timestamp or releasing a texture is not output and must not teach a
    /// smaller pipeline. Unreturned submissions remain in this accounting.
    pub fn completed(&mut self, now: Instant, encoding: Duration, preparation: Duration) {
        if self.outstanding == 0 {
            return;
        }
        self.outstanding -= 1;
        if let Some(lookahead) = self.lookahead {
            let observed = self.outstanding.max(lookahead);
            if self.retained.is_none() && lookahead == 0 && observed == 1 {
                // Once primed, give the remaining input one bounded chance to
                // return. Otherwise a busy source perpetually refills depth two
                // and never demonstrates whether one input can produce output.
                // A driver needing that second input resumes after this probe.
                self.drain_until = Some(now + encoding.min(Duration::from_millis(10)));
            }
            self.retained = Some(self.retained.map_or(observed, |old| old.min(observed)));
            // A saturated encoder needs conversion of its next input to overlap
            // the current picture. Claim near its predicted completion, rather
            // than keeping that next picture queued for an entire encode.
            // Keep the fastest sample so delayed polls and temporary GPU load
            // do not lengthen the wait and leave the encoder idle.
            let service = self.service_time.map_or(encoding, |old| old.min(encoding));
            self.service_time = Some(service);
            let total = encoding.saturating_add(preparation);
            self.frame_time = Some(self.frame_time.map_or(total, |old| old.min(total)));
            // Leave a wake-up jitter margin before the predicted finish so conversion overlaps
            // the end of the current encode without double-queuing behind split-frame VCN.
            let lead = service.saturating_sub(preparation + self.overlap_margin);
            self.overlap_lead = Some(lead);
            self.overlap_at = Some(now + lead);
        }
    }
}

/// Sender occupancy keeps its existing two-picture allowance even when AMF
/// learns depth one. Larger codec startup/PA requirements must also fit.
pub fn total_limit(encoder_limit: usize) -> usize {
    DEFAULT_LIMIT.max(encoder_limit)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backpressure {
    None,
    Encoder,
    Sender,
}

pub fn backpressure(encoding: usize, sending: usize, encoder_limit: usize) -> Backpressure {
    if encoding >= encoder_limit {
        Backpressure::Encoder
    } else if encoding.saturating_add(sending) >= total_limit(encoder_limit) {
        Backpressure::Sender
    } else {
        Backpressure::None
    }
}

#[cfg(test)]
mod tests;
