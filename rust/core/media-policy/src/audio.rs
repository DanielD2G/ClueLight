//! Bounded audio buffering, speaker mapping and fractional resampling.
use anyhow::{Result, bail};
use rubylight_protocol::audio_ext;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// The layouts and bitrates advertised by the retained Moonlight protocol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpusLayout {
    pub channels: usize,
    pub streams: i32,
    pub coupled: i32,
    pub mapping: Vec<u8>,
    pub bitrate: i32,
}
impl OpusLayout {
    pub fn select(channels: usize, quality: bool, custom: Option<&str>) -> Result<Self> {
        let (streams, coupled, mapping, bitrate) = match (channels, quality) {
            (2, false) => (1, 1, vec![0, 1], 96000),
            (2, true) => (1, 1, vec![0, 1], 512000),
            (6, false) => (4, 2, vec![0, 1, 4, 5, 2, 3], 256000),
            (6, true) => (6, 0, vec![0, 1, 4, 5, 2, 3], 1536000),
            // 7.1 Moonlight/Windows order is [FL, FR, C, LFE, BL, BR, SL, SR]: couple
            // (FL, FR)=(0,1), (BL, BR)=(2,3), (SL, SR)=(4,5) and keep C=6, LFE=7 mono.
            (8, false) => (5, 3, vec![0, 1, 6, 7, 2, 3, 4, 5], 450000),
            (8, true) => (8, 0, vec![0, 1, 6, 7, 2, 3, 4, 5], 2048000),
            // 7.1.4, as the host's DESCRIBE offers it (`audio_ext::LAYOUT_714*`).
            (12, quality) => {
                let (layout, bitrate) = if quality {
                    (audio_ext::LAYOUT_714_HQ, audio_ext::BITRATE_714_HQ)
                } else {
                    (audio_ext::LAYOUT_714, audio_ext::BITRATE_714)
                };
                (
                    i32::from(layout.streams),
                    i32::from(layout.coupled),
                    layout.mapping.to_vec(),
                    bitrate as i32,
                )
            }
            _ => bail!("unsupported Opus layout"),
        };
        let mut layout = Self {
            channels,
            streams,
            coupled,
            mapping,
            bitrate,
        };
        if let Some((streams, coupled, mapping)) =
            custom.and_then(|s| Self::parse_custom(channels, s))
        {
            layout.streams = streams;
            layout.coupled = coupled;
            layout.mapping = mapping;
        }
        Ok(layout)
    }
    fn parse_custom(channels: usize, text: &str) -> Option<(i32, i32, Vec<u8>)> {
        let b = text.as_bytes();
        if !matches!(channels, 6 | 8)
            || b.len() != channels + 3
            || !b.iter().all(u8::is_ascii_digit)
        {
            return None;
        }
        let c = usize::from(b[0] - b'0');
        let streams = i32::from(b[1] - b'0');
        let coupled = i32::from(b[2] - b'0');
        let mapping: Vec<_> = b[3..].iter().map(|v| v - b'0').collect();
        if c != channels
            || streams + coupled != channels as i32
            || coupled > streams
            || streams == 0
            || mapping.iter().any(|v| usize::from(*v) >= channels)
        {
            return None;
        }
        Some((streams, coupled, mapping))
    }
    pub fn valid_custom(text: &str) -> bool {
        matches!(text.as_bytes().first(), Some(b'6' | b'8'))
            && Self::parse_custom(usize::from(text.as_bytes()[0] - b'0'), text).is_some()
    }
    /// Converts a Moonlight-order `surroundParams` string (`FL FR C LFE RL RR [SL SR]`) into the
    /// legacy GFE wire order (`FL FR C RL RR [SL SR] LFE`) expected on the first (normal-quality)
    /// `a=fmtp:97 surround-params=` line, which both stock `moonlight-common-c` and Nightjar rotate
    /// back into Moonlight order.
    pub fn gfe_wire_surround_params(text: &str) -> String {
        let b = text.as_bytes();
        if !Self::valid_custom(text) {
            return text.to_owned();
        }
        let mut wire = b.to_vec();
        let n = wire.len();
        // Mapping starts at index 3; index 6 is LFE (`mapping[3]`). Move it to the end.
        let lfe = wire[6];
        wire.copy_within(7..n, 6);
        wire[n - 1] = lfe;
        String::from_utf8(wire).expect("valid_custom ensures ASCII digits")
    }
}

const POLYPHASE_PHASES: usize = 128;
const POLYPHASE_HALF: usize = 4;
const POLYPHASE_TAPS: usize = POLYPHASE_HALF * 2;
const POLYPHASE_CENTER_TAP: usize = POLYPHASE_HALF - 1;

fn build_polyphase_table(
    rate: u32,
    output_rate: u32,
) -> Box<[[f32; POLYPHASE_TAPS]; POLYPHASE_PHASES + 1]> {
    // Attenuate above Nyquist when downsampling (cutoff scales with output_rate / input rate)
    // using an 8-tap Blackman-windowed sinc so 96 kHz / 192 kHz endpoints do not alias.
    let cutoff = (f64::from(output_rate) / f64::from(rate)).min(1.0) * 0.85;
    let mut table = vec![[0f32; POLYPHASE_TAPS]; POLYPHASE_PHASES + 1];
    for (phase, row) in table.iter_mut().enumerate() {
        let frac = phase as f64 / POLYPHASE_PHASES as f64;
        let mut weights = [0f64; POLYPHASE_TAPS];
        let mut sum = 0.0;
        for (tap, slot) in weights.iter_mut().enumerate() {
            let offset = tap as isize - POLYPHASE_CENTER_TAP as isize;
            let d = offset as f64 - frac;
            if d.abs() >= POLYPHASE_HALF as f64 {
                continue;
            }
            let u = (d + POLYPHASE_HALF as f64) / (2.0 * POLYPHASE_HALF as f64);
            let window = 0.42 - 0.5 * (2.0 * std::f64::consts::PI * u).cos()
                + 0.08 * (4.0 * std::f64::consts::PI * u).cos();
            let sinc = if d.abs() < 1e-12 {
                cutoff
            } else {
                let x = std::f64::consts::PI * d;
                (x * cutoff).sin() / x
            };
            let w = window * sinc;
            *slot = w;
            sum += w;
        }
        let inv = if sum.abs() > 1e-12 { 1.0 / sum } else { 1.0 };
        for (dst, w) in row.iter_mut().zip(weights) {
            *dst = (w * inv) as f32;
        }
    }
    table.into_boxed_slice().try_into().unwrap()
}

pub struct Resampler {
    queue: VecDeque<f32>,
    tail: Vec<f32>,
    channels: usize,
    rate: u32,
    output_rate: u32,
    phase: f64,
    polyphase: Option<Box<[[f32; POLYPHASE_TAPS]; POLYPHASE_PHASES + 1]>>,
}
impl Resampler {
    pub fn new(rate: u32, channels: usize) -> Result<Self> {
        Self::with_output_rate(rate, 48_000, channels)
    }

    /// Resampler targeting `output_rate` Hz (48 kHz for Opus/standard PCM, or 96/176.4 kHz for
    /// negotiated Hi-Res PCM passthrough).
    pub fn with_output_rate(rate: u32, output_rate: u32, channels: usize) -> Result<Self> {
        if !(8000..=384000).contains(&rate)
            || !(8000..=384000).contains(&output_rate)
            || !matches!(channels, 2 | 6 | 8 | 12)
        {
            bail!("unsupported audio rate or layout");
        }
        let polyphase = (rate != output_rate).then(|| build_polyphase_table(rate, output_rate));
        let tail_capacity = if polyphase.is_some() {
            POLYPHASE_CENTER_TAP * channels
        } else {
            0
        };
        Ok(Self {
            queue: VecDeque::new(),
            tail: Vec::with_capacity(tail_capacity),
            channels,
            rate,
            output_rate,
            phase: 0.,
            polyphase,
        })
    }
    pub fn reset(&mut self) {
        self.queue.clear();
        self.tail.clear();
        self.phase = 0.;
    }
    /// Queues one frame, and returns how many frames of the oldest audio the 100 ms cap
    /// discarded to make room.
    pub fn push(&mut self, frame: &[f32]) -> usize {
        debug_assert_eq!(frame.len(), self.channels);
        self.queue.extend(
            frame
                .iter()
                .map(|v| if v.is_finite() { v.clamp(-1., 1.) } else { 0. }),
        );
        self.cap()
    }
    /// Queues `frames` frames of silence, capping the queue once at the end.
    pub fn push_silence(&mut self, frames: usize) -> usize {
        if frames == 0 {
            return 0;
        }
        let count = frames * self.channels;
        let limit = (self.rate as usize / 10).max(2) * self.channels;
        if count >= limit {
            let dropped = (self.queue.len() + count - limit) / self.channels;
            self.queue.clear();
            self.queue.resize(limit, 0.);
            self.tail.clear();
            self.phase = 0.;
            return dropped;
        }
        self.queue.resize(self.queue.len() + count, 0.);
        self.cap()
    }
    /// Queues whole interleaved frames already clamped to [-1, 1], running the
    /// 100 ms queue cap once for the whole batch.
    pub fn push_slice_clamped(&mut self, samples: &[f32]) -> usize {
        debug_assert!(samples.len().is_multiple_of(self.channels));
        if samples.is_empty() {
            return 0;
        }
        self.queue.extend(samples.iter().copied());
        self.cap()
    }
    /// What both queueing paths do with a frame already on the queue.
    fn cap(&mut self) -> usize {
        let limit = (self.rate as usize / 10).max(2) * self.channels;
        if self.queue.len() > limit {
            let excess = self.queue.len() - limit;
            self.queue.drain(..excess);
            // Same 2 ms fade-in as `bound` at the trim boundary, so dropping
            // the oldest audio here does not click either.
            self.fade_head();
            self.tail.clear();
            self.phase = 0.;
            return excess / self.channels;
        }
        0
    }
    /// Fades the first 2 ms of the queue in from zero, over at most half of
    /// what is queued.
    fn fade_head(&mut self) {
        let remaining = self.queue.len() / self.channels;
        let fade_frames = ((self.rate as usize) / 500).min(remaining / 2);
        for frame in 0..fade_frames {
            let gain = frame as f32 / fade_frames as f32;
            let base = frame * self.channels;
            for ch in 0..self.channels {
                self.queue[base + ch] *= gain;
            }
        }
    }
    /// Drop the oldest queued audio back to `target_ms` once more than
    /// `limit_ms` is queued. A late tick leaves extra audio behind, and
    /// each tick sends one packet, so the delay it added stayed until the
    /// 100 ms bound; clock drift crept up to that bound as well. Returns the
    /// frames dropped, at this resampler's input rate.
    pub fn bound(&mut self, limit_ms: u32, target_ms: u32) -> usize {
        let frames = |ms: u32| (self.rate as usize * ms as usize / 1000).max(1);
        let queued = self.queue.len() / self.channels;
        if queued <= frames(limit_ms) {
            return 0;
        }
        let excess = queued - frames(target_ms).min(queued);
        self.queue.drain(..excess * self.channels);
        // Apply a brief 2 ms fade-in at the trim boundary to avoid an audible click/pop
        // when discarding buffered audio after a late tick or clock drift.
        self.fade_head();
        self.tail.clear();
        self.phase = 0.;
        excess
    }
    /// The frames queued and not yet read, at this resampler's input rate.
    pub fn queued(&self) -> usize {
        self.queue.len() / self.channels
    }
    pub fn read(&mut self, frames: usize) -> Option<Vec<f32>> {
        let mut out = Vec::new();
        self.read_into(frames, &mut out).then_some(out)
    }
    /// As [`Self::read`], into `out` (emptied first), whose room the audio thread reuses for
    /// every packet. False, with `out` empty, while fewer frames are queued.
    pub fn read_into(&mut self, frames: usize, out: &mut Vec<f32>) -> bool {
        out.clear();
        if frames == 0 {
            return true;
        }
        // Matching input/output rate with no fractional phase needs no interpolation:
        // bulk-copy the ring's contiguous slices instead of draining element by element.
        if self.rate == self.output_rate && self.phase == 0.0 {
            let needed = frames * self.channels;
            if self.queue.len() < needed {
                return false;
            }
            let (first, second) = self.queue.as_slices();
            let head = first.len().min(needed);
            out.reserve(needed);
            out.extend_from_slice(&first[..head]);
            if head < needed {
                out.extend_from_slice(&second[..needed - head]);
            }
            self.queue.drain(..needed);
            return true;
        }
        let ratio = f64::from(self.rate) / f64::from(self.output_rate);
        let last = self.phase + (frames - 1) as f64 * ratio;
        let consumed = self.phase + frames as f64 * ratio;
        let max_index = last.floor() as usize + POLYPHASE_HALF;
        let needed = (max_index + 1).max(consumed.floor() as usize);
        if self.queue.len() / self.channels < needed {
            return false;
        }
        let table = self
            .polyphase
            .as_deref()
            .expect("polyphase table initialized for non-48kHz resampler");
        let tail_frames = self.tail.len() / self.channels;
        out.reserve(frames * self.channels);
        for i in 0..frames {
            let pos = self.phase + i as f64 * ratio;
            let lo = pos.floor() as usize;
            let frac = pos.fract();
            let scaled = frac * POLYPHASE_PHASES as f64;
            let p0 = (scaled.floor() as usize).min(POLYPHASE_PHASES);
            let p1 = (p0 + 1).min(POLYPHASE_PHASES);
            let blend = (scaled - p0 as f64) as f32;
            let w0 = &table[p0];
            let w1 = &table[p1];
            let mut weights = [0f32; POLYPHASE_TAPS];
            for k in 0..POLYPHASE_TAPS {
                weights[k] = w0[k] + (w1[k] - w0[k]) * blend;
            }
            for ch in 0..self.channels {
                let sample = |rel: isize| -> f32 {
                    if rel >= 0 {
                        self.queue[rel as usize * self.channels + ch]
                    } else {
                        let tail_idx = tail_frames as isize + rel;
                        if tail_idx >= 0 {
                            self.tail[tail_idx as usize * self.channels + ch]
                        } else {
                            // Hold the first frame across missing pre-roll taps so
                            // constant levels stay free of startup transients.
                            self.queue[ch]
                        }
                    }
                };
                let center = sample(lo as isize);
                let mut acc = center;
                for (k, &weight) in weights.iter().enumerate() {
                    if k != POLYPHASE_CENTER_TAP {
                        let rel = lo as isize + k as isize - POLYPHASE_CENTER_TAP as isize;
                        acc += weight * (sample(rel) - center);
                    }
                }
                out.push(acc);
            }
        }
        let whole = consumed.floor() as usize;
        if whole > 0 {
            let keep = POLYPHASE_CENTER_TAP;
            let available = tail_frames + whole;
            let kept = keep.min(available);
            if kept > whole {
                let from_old = kept - whole;
                let old_start = (tail_frames - from_old) * self.channels;
                self.tail.copy_within(old_start.., 0);
                self.tail.truncate(from_old * self.channels);
            } else {
                self.tail.clear();
            }
            let from_queue = kept.min(whole);
            let queue_start = (whole - from_queue) * self.channels;
            let queue_end = whole * self.channels;
            let (first, second) = self.queue.as_slices();
            if queue_start < first.len() {
                let first_end = queue_end.min(first.len());
                self.tail.extend_from_slice(&first[queue_start..first_end]);
            }
            if queue_end > first.len() {
                let second_start = queue_start.saturating_sub(first.len());
                let second_end = queue_end - first.len();
                self.tail
                    .extend_from_slice(&second[second_start..second_end]);
            }
        }
        self.phase = consumed - whole as f64;
        self.queue.drain(..whole * self.channels);
        true
    }
}
/// Audio the host lost before it reached the network. Windows keeps about
/// 22 ms of loopback audio (1056 frames at 48 kHz, on five endpoints of a
/// test PC including Steam Streaming Speakers) and drops a packet that
/// arrives while that is full, without an error; the next packet then starts
/// further on in the device's stream, skipping what it dropped. A datagram
/// Winsock refuses is dropped too. Neither left a trace in the log, so a
/// stalled sender could not be told from network loss.
///
/// Waiting longer than the buffer alone lost nothing: Windows delivers whole
/// 10 ms packets, so a read 23 to 27 ms after the last still found both in a
/// 22 ms buffer, and an endpoint with nothing playing delivers nothing to
/// lose. Counting those waits filled an idle host's log with warnings. Only
/// a skip counts, and only one a late read explains: away for more than
/// three-quarters of the buffer (giving headroom above a normal 10 ms period
/// plus OS timer jitter), and at least as long as the skip. Single sub-buffer
/// skips during the initial 250 ms startup settle window are ignored so WASAPI
/// startup priming does not raise a false `audio_loss` warning. The late read
/// itself still finds the packets that fit, in order; the skip shows on the
/// next packet, a read or two later (on the host, 40 ms stalls skipped
/// 18-28 ms there), so a late read explains skips for one buffer after it. A
/// skip with no late read before it is the endpoint falling quiet and starting
/// again.
#[derive(Default)]
pub struct HostLoss {
    late_reads: u32,
    lost: Duration,
    longest: Duration,
    buffer: Duration,
    unsent: u64,
    route_unavailable: u64,
    reported: Option<Instant>,
    /// A late read whose skip Windows has not delivered yet: its wait, and
    /// the time since.
    pending: Option<(Duration, Duration)>,
    /// Accumulated time observed across `read()` calls, used to suppress
    /// single sub-buffer WASAPI startup priming glitches during warmup.
    elapsed: Duration,
}
#[derive(Debug, PartialEq, Eq)]
pub struct HostLossReport {
    /// Reads that came so late that Windows had dropped audio.
    pub late_reads: u32,
    /// The audio Windows dropped before those reads.
    pub lost: Duration,
    /// The longest of their waits.
    pub longest: Duration,
    pub buffer: Duration,
    /// Audio datagrams Winsock refused due to socket/adapter pressure.
    pub unsent: u64,
    /// Audio datagrams dropped because no network route reached the client.
    pub route_unavailable: u64,
}
impl HostLossReport {
    pub fn message(&self) -> String {
        let ms = |d: Duration| d.as_secs_f64() * 1000.;
        // Counts and spans are bucketed once they grow: under sustained loss
        // the exact figures change every five-second report, and a warning
        // whose text never settles is logged and shown again and again. Small
        // values stay exact; the buckets are the same text for the same cause.
        let bucket = |n: u64| match n {
            0..=5 => n.to_string(),
            6..=20 => "6-20".to_owned(),
            21..=100 => "21-100".to_owned(),
            _ => "over 100".to_owned(),
        };
        let span = |d: Duration| {
            let value = ms(d);
            if value < 100. {
                format!("{value:.0} ms")
            } else if value < 500. {
                "100-500 ms".to_owned()
            } else if value < 1_000. {
                "0.5-1 s".to_owned()
            } else {
                "over 1 s".to_owned()
            }
        };
        let mut lost = Vec::new();
        let mut advice = Vec::new();
        if self.late_reads > 0 {
            lost.push(format!(
                "Windows dropped {} of captured sound because the audio sender read late {} (longest wait {}; Windows keeps {:.1} ms)",
                span(self.lost),
                {
                    let n = u64::from(self.late_reads);
                    format!("{} time{}", bucket(n), if n == 1 { "" } else { "s" })
                },
                {
                    let value = ms(self.longest);
                    if value < 100. {
                        format!("{value:.1} ms")
                    } else {
                        span(self.longest)
                    }
                },
                ms(self.buffer)
            ));
            advice.push("A late read means the host's audio thread was held up, by a busy CPU or the host itself, not by video bitrate or GPU load; if it repeats on an idle PC, report it with this log.");
        }
        if self.unsent > 0 {
            lost.push(format!(
                "the network adapter refused {} audio packet{}",
                bucket(self.unsent),
                if self.unsent == 1 { "" } else { "s" }
            ));
            advice.push("Refused packets mean the adapter's send queue was full: lower the video bitrate or check the network adapter and its driver.");
        }
        if self.route_unavailable > 0 {
            lost.push(format!(
                "the network route to the client was unavailable for {} audio packet{}",
                bucket(self.route_unavailable),
                if self.route_unavailable == 1 { "" } else { "s" }
            ));
            advice.push("No route means the Wi-Fi, hotspot, or network link to the client dropped; audio resumes once the connection returns.");
        }
        format!(
            "Audio lost on the host before sending: {}. You may hear short gaps. {}",
            lost.join("; "),
            advice.join(" ")
        )
    }
}
impl HostLoss {
    const EVERY: Duration = Duration::from_secs(5);
    /// Initial settle window after capture starts during which a sub-buffer
    /// WASAPI startup priming glitch (`skipped <= buffer`) is ignored rather
    /// than reported as host audio loss.
    const WARMUP: Duration = Duration::from_millis(250);
    /// A read `waited` after the previous one emptied a capture buffer
    /// holding `buffer`. `delivered` is None when Windows had no audio, else
    /// what it skipped before the audio it delivered. Returns whether a late
    /// read explains the skip and it counted.
    pub fn read(
        &mut self,
        waited: Duration,
        delivered: Option<Duration>,
        buffer: Duration,
    ) -> bool {
        self.elapsed = self.elapsed.saturating_add(waited);
        if buffer.is_zero() {
            self.pending = None;
            return false;
        }
        let pending = self.pending.take().and_then(|(wait, since)| {
            let since = since + waited;
            (since <= buffer).then_some((wait, since))
        });
        // An empty buffer did not overflow while the sender waited.
        let Some(skipped) = delivered else {
            self.pending = pending;
            return false;
        };
        // Normal 10 ms WASAPI periods with minor timer jitter easily exceed
        // `buffer / 2` (10-11 ms on a 20-22 ms buffer); require waiting past
        // three-quarters of the buffer before attributing a skip to a late read.
        let late = waited > buffer.saturating_mul(3) / 4;
        let explains = pending
            .map(|(wait, _)| wait)
            .into_iter()
            .chain(late.then_some(waited))
            .max();
        let Some(wait) = explains.filter(|wait| !skipped.is_zero() && skipped <= *wait) else {
            if late {
                self.pending = Some((waited, Duration::ZERO));
            } else {
                self.pending = pending;
            }
            return false;
        };
        if self.elapsed < Self::WARMUP && skipped <= buffer {
            return false;
        }
        self.late_reads += 1;
        self.lost += skipped;
        self.longest = self.longest.max(wait);
        self.buffer = buffer;
        true
    }
    pub fn unsent(&mut self) {
        self.unsent += 1;
    }
    pub fn route_unavailable(&mut self) {
        self.route_unavailable += 1;
    }
    /// What was lost since the last report, at most every five seconds.
    pub fn report(&mut self, now: Instant) -> Option<HostLossReport> {
        if (self.late_reads == 0 && self.unsent == 0 && self.route_unavailable == 0)
            || self
                .reported
                .is_some_and(|at| now.saturating_duration_since(at) < Self::EVERY)
        {
            return None;
        }
        let report = HostLossReport {
            late_reads: self.late_reads,
            lost: self.lost,
            longest: self.longest,
            buffer: self.buffer,
            unsent: self.unsent,
            route_unavailable: self.route_unavailable,
        };
        *self = Self {
            reported: Some(now),
            pending: self.pending,
            elapsed: self.elapsed,
            ..Self::default()
        };
        Some(report)
    }
}
/// The Windows speaker bits of Moonlight's channel order, FL FR FC LFE BL BR SL SR, then
/// 7.1.4's heights TFL TFR TBL TBR (`audio_ext::CHANNEL_MASK_714`).
const MOONLIGHT_SPEAKERS: [u32; 12] = [
    1, 2, 4, 8, 16, 32, 512, 1024, 0x1000, 0x4000, 0x8000, 0x20000,
];
/// The Windows speaker bit of each of an endpoint's channels, 0 for one
/// without a known position; a mask that doesn't match the channel count
/// means the standard order.
pub fn speakers(input_channels: usize, mask: u32) -> Vec<u32> {
    if mask.count_ones() as usize == input_channels {
        (0..32)
            .filter(|i| mask & (1 << i) != 0)
            .map(|i| 1 << i)
            .collect()
    } else {
        let standard = MOONLIGHT_SPEAKERS;
        if input_channels == 1 {
            vec![4]
        } else {
            (0..input_channels)
                .map(|i| standard.get(i).copied().unwrap_or(0))
                .collect()
        }
    }
}
/// Windows speaker mask -> Moonlight's FL, FR, FC, LFE, BL, BR, SL, SR order, and for 7.1.4
/// TFL, TFR, TBL, TBR after it. Each speaker the endpoint has goes to its own channel; a
/// 7.1.4 client of an endpoint without heights gets silent heights rather than an upmix
/// that would invent them. A client with fewer channels than a 7.1.4 endpoint gets each
/// height in the ear-level speaker below it at -3 dB.
pub fn mix_matrix(
    input_channels: usize,
    mask: u32,
    output_channels: usize,
) -> Result<Vec<Vec<f32>>> {
    if input_channels == 0 || input_channels > 32 || !matches!(output_channels, 2 | 6 | 8 | 12) {
        bail!("invalid speaker layout");
    }
    let speakers = speakers(input_channels, mask);
    let mut matrix = vec![vec![0.; input_channels]; output_channels];
    let index = |bit| speakers.iter().position(|v| *v == bit);
    if output_channels == 2 && input_channels > 2 {
        for (ch, side, rear) in [(0, 1, 16), (1, 2, 32)] {
            for (bit, gain) in [
                (side, 1.),
                (4, 0.70710677),
                (if ch == 0 { 0x40 } else { 0x80 }, 0.70710677),
                (rear, 0.70710677),
                (0x100, 0.70710677),
                (if ch == 0 { 512 } else { 1024 }, 0.70710677),
                (if ch == 0 { 0x1000 } else { 0x4000 }, 0.70710677),
                (if ch == 0 { 0x8000 } else { 0x20000 }, 0.70710677),
            ] {
                if let Some(i) = index(bit) {
                    matrix[ch][i] += gain;
                }
            }
            let sum: f32 = matrix[ch].iter().sum();
            if sum > 1. {
                for v in &mut matrix[ch] {
                    *v /= sum;
                }
            }
        }
    } else if input_channels == 1 && output_channels == 2 {
        matrix[0][0] = 1.;
        matrix[1][0] = 1.;
    } else {
        for (ch, bit) in MOONLIGHT_SPEAKERS
            .into_iter()
            .take(output_channels)
            .enumerate()
        {
            if output_channels == 6 && matches!(bit, 16 | 32) {
                // A 5.1 client has one surround pair. A shared virtual
                // sink may be 7.1 for another client, so fold both its back
                // and side channels into that pair instead of losing sides.
                let side = if bit == 16 { 512 } else { 1024 };
                let sources: Vec<_> = [index(bit), index(side)].into_iter().flatten().collect();
                let gain = 1. / sources.len().max(1) as f32;
                for i in sources {
                    matrix[ch][i] = gain;
                }
            } else if let Some(i) = index(bit) {
                matrix[ch][i] = 1.;
            }
        }
        // Fold endpoint speakers outside Moonlight's layout (front-of-center
        // L/R and back-center) into their nearest neighbors.
        if output_channels == 2 {
            for (bit, ch) in [(0x40, 0), (0x80, 1)] {
                if let Some(i) = index(bit) {
                    matrix[ch][i] += 0.70710677;
                }
            }
            if let Some(i) = index(0x100) {
                matrix[0][i] += 0.70710677;
                matrix[1][i] += 0.70710677;
            }
        } else {
            for (bit, side) in [(0x40, 0), (0x80, 1)] {
                if let Some(i) = index(bit) {
                    matrix[side][i] += 0.70710677;
                    matrix[2][i] += 0.70710677;
                }
            }
            if let Some(i) = index(0x100) {
                matrix[4][i] += 0.70710677;
                matrix[5][i] += 0.70710677;
            }
        }
        if output_channels < 12 {
            // A client without heights hears them from the speaker below
            // each at -3 dB, as stereo does, rather than not at all.
            for (height, below) in [(0x1000, 0), (0x4000, 1), (0x8000, 4), (0x20000, 5)] {
                // Stereo has no back pair: its left and right take the back heights.
                let below = if below < output_channels {
                    below
                } else {
                    below - 4
                };
                if let Some(i) = index(height) {
                    matrix[below][i] += 0.70710677;
                }
            }
        }
        // One factor for every row, so nothing clips and the bed keeps
        // its balance: the center stays as loud as the fronts.
        let peak = matrix
            .iter()
            .map(|row| row.iter().sum::<f32>())
            .fold(0., f32::max);
        if peak > 1. {
            for v in matrix.iter_mut().flatten() {
                *v /= peak;
            }
        }
    }
    Ok(matrix)
}

/// Whether `matrix` copies each input channel to its own output, a square
/// matrix of a one on the diagonal and zeros elsewhere. A capture with such a
/// matrix needs no mix: its samples can go straight to the queue, already
/// clamped by their conversion.
pub fn mix_is_identity(matrix: &[Vec<f32>]) -> bool {
    let width = matrix.first().map_or(0, Vec::len);
    matrix.len() == width
        && matrix.iter().enumerate().all(|(dest, row)| {
            row.len() == width
                && row.iter().enumerate().all(|(source, &gain)| {
                    (source == dest && gain == 1.) || (source != dest && gain == 0.)
                })
        })
}
#[cfg(test)]
mod tests;
