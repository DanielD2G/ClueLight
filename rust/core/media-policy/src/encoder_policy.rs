//! Settings shared by the native encoders. Property names and enum values follow
//! the retained AMF SDK, rather than assuming all codec names share a prefix.
use crate::rtsp::Negotiated;
use anyhow::{Result, bail};
use butterpollo_config::config::Config;

/// Apollo's and Vibepollo's names for AMD's encoder are AMF, and for
/// NVIDIA's NVENC. Automatic encodes with the stream GPU's own encoder
/// ([`backend`]). Names this host cannot use select automatically; reading
/// the configuration already replaced them (see [`retired`]).
pub fn canonical_name(name: &str) -> &str {
    match name {
        "amdvce" | "amdvce_experimental" | "amdvce_ffmpeg" | "amdvce_legacy" => "amf",
        "nvenc_experimental" | "nvenc_legacy" => "nvenc",
        "" | "auto" | "amf" | "nvenc" => name,
        // Chooses PyroWave's own encoder; other codecs select automatically.
        "pyrowave" => "auto",
        other => {
            butterpollo_config::config::fallback("encoder", other, "auto");
            "auto"
        }
    }
}
/// An `encoder` value naming an encoder this host does not have: Quick
/// Sync, software, Media Foundation or anything else. The configuration
/// replaces it with automatic selection.
pub use butterpollo_config::config::retired_encoder as retired;

/// The encoder for H.264, HEVC and AV1 on the stream's GPU: AMF on an AMD
/// GPU, NVENC on an NVIDIA one. An `encoder` setting that names the other
/// vendor's encoder is refused in words, never swapped for the right one.
pub fn backend(setting: &str, vendor: u32, adapter: &str) -> Result<&'static str> {
    let own = if crate::encoder_gpu::is_nvidia(vendor) {
        "nvenc"
    } else if crate::encoder_gpu::is_amd(vendor) {
        "amf"
    } else {
        bail!(
            "{adapter} is neither an AMD nor an NVIDIA graphics card, and Rubylight encodes only on those"
        )
    };
    match canonical_name(setting) {
        named @ ("amf" | "nvenc") if named != own => bail!(
            "the encoder setting asks for {}, but {adapter} encodes with {}. Set the encoder to Automatic, or pick the GPU for {} in the adapter setting",
            display_name(named),
            display_name(own),
            display_name(named)
        ),
        _ => Ok(own),
    }
}
fn display_name(backend: &str) -> &'static str {
    if backend == "nvenc" {
        "NVIDIA NVENC"
    } else {
        "AMD AMF"
    }
}

/// The `--encoder` of the measurement probes. Older repro commands pass
/// `--encoder amf`; `auto` encodes with the GPU's own encoder.
pub fn probe_option(value: &str) -> Result<()> {
    match value {
        "amf" | "nvenc" | "auto" => Ok(()),
        other => bail!("--encoder {other} is not available: Rubylight encodes with AMF or NVENC"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    Integer(i64),
    Boolean(bool),
}
#[derive(Debug)]
pub struct Property {
    pub name: String,
    pub value: Value,
    pub required: bool,
}
/// How many blocks an H.264 or HEVC P-frame is sent in, each as soon as its slices
/// leave the encoder. 0 is off (always for AV1 or whole-frame transports such as WebRTC).
pub fn slice_delivery(stream: &Negotiated) -> u8 {
    if stream.whole_frames || stream.codec > 1 {
        0
    } else {
        auto_slice_blocks(stream)
    }
}

/// Pictures of at least this many pixels are sliced by `auto`: three
/// quarters of 4K, so 5120x1440 is in and 3440x1440 is out.
pub const AUTO_SLICE_PIXELS: u64 = 3840 * 2160 * 3 / 4;

/// `video_slice_delivery = auto`: four blocks for a large picture, else off.
/// The gain is the encoder's slice lead, the time between its first slice and
/// the whole frame, which grows with the picture: on the RX 7900 XT at 4K it
/// was 2.1 ms and the picture arrived 1.4 ms sooner, at 1080p it was 0.9 ms
/// and the client's extra reassembly ate it (rust/PERFORMANCE.md, October 23
/// and November 1). Off when the stream would use the intra refresh the
/// client asked for, which slice output would trade for keyframe recovery.
pub fn auto_slice_blocks(stream: &Negotiated) -> u8 {
    let pixels = u64::from(stream.width) * u64::from(stream.height);
    if amf_intra_refresh(stream) || pixels < AUTO_SLICE_PIXELS {
        0
    } else {
        4
    }
}
/// AVC intra refresh requires two retained references in AMF. A client that
/// negotiated only one must use IDR recovery instead of exceeding its budget.
/// AV1 never refreshes: the stream is configured as one that never asked and
/// recovers from a loss by reference invalidation. On the RX 7900 XT AV1
/// refresh turned long-term references off, so a loss cost a 101 KB keyframe
/// against a 48 KB invalidated frame, inter frames grew from 34 to 51 KB, and
/// refresh alone never decoded again (rust/PERFORMANCE.md, October 27).
pub fn amf_intra_refresh(stream: &Negotiated) -> bool {
    stream.intra_refresh && stream.codec != 2 && !(stream.codec == 0 && stream.references == 1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AmfHevcIntraRefresh {
    pub gop_frames: i64,
    pub ctbs_per_slot: i64,
    pub fallback_ctbs_per_slot: i64,
}

/// The Xbox HEVC workaround refreshes whole CTB rows with a finite GOP.
/// Derived from Eftimin70's workaround and Nonary/vibeshine's follow-up:
/// https://github.com/Nonary/vibeshine/commit/5671498664f5a8f14e959d4ba05904f11c92525c
/// Apply as a pair after the ordinary policy, retaining that policy if the
/// driver cannot establish both settings. Initial and recovery IDRs remain
/// independently requested on their surfaces.
pub fn amf_hevc_intra_refresh(stream: &Negotiated) -> Option<AmfHevcIntraRefresh> {
    if stream.codec != 1 || !stream.intra_refresh || stream.width == 0 || stream.height == 0 {
        return None;
    }
    let columns = u64::from(stream.width).div_ceil(64);
    let rows = u64::from(stream.height).div_ceil(64);
    let blocks = columns * rows;
    Some(AmfHevcIntraRefresh {
        gop_frames: 120,
        ctbs_per_slot: (columns * rows.div_ceil(120)) as i64,
        fallback_ctbs_per_slot: blocks.div_ceil(blocks.clamp(1, 299)) as i64,
    })
}

/// Long-term references AMF keeps for recovery without a keyframe.
/// They let a client that lost frames recover with a small frame predicted
/// from an older one instead of a keyframe: under 80 ms air outages at
/// 1440p120 AV1 that frame was 15.5 KB against a 127 KB keyframe, and stalls
/// about 7 ms shorter, with every frame decoded.
pub const AMF_LTR_DEFAULT: i64 = 4;
/// The long-term references AMF keeps for reference invalidation, before the
/// client's budget: H.264, HEVC and AV1, for every client. H.264 and HEVC
/// need their headers rewritten for a client that dropped frames until the
/// repair (`bitstream::RepairHeaders`): without it, on 2026-10-10 the test
/// client's d3d11va decoder rejected every HEVC picture after an invalidation
/// more than 8 frames on (AMF's four-bit POC), and FFmpeg's hardware H.264
/// decoders kept a damaged picture after any frame_num gap. With it, on
/// 2026-10-28 every repair from 1 to 130 lost frames decoded identically on
/// software and d3d11va, and the cost estimate (`ltr::References`) repaired
/// only where the repair was the smaller frame.
pub fn amf_ltr_requested(stream: &Negotiated) -> usize {
    if stream.codec > 2 {
        return 0;
    }
    AMF_LTR_DEFAULT as usize
}
/// AMF keeps LTR anchors alongside the rolling short-term reference. The
/// decoder's negotiated budget includes both; zero means it imposed no limit.
pub fn amf_ltr_frames(stream: &Negotiated) -> usize {
    if amf_intra_refresh(stream) {
        return 0;
    }
    let requested = amf_ltr_requested(stream);
    if stream.references == 0 {
        requested
    } else {
        requested.min(stream.references.saturating_sub(1) as usize)
    }
}

/// The capability that counts a codec's encoder engines and the property
/// that lets the driver split one frame across them. H.264 has neither.
pub fn amf_multi_instance(codec: u8) -> Option<(&'static str, &'static str)> {
    match codec {
        1 => Some(("HevcNumOfHwInstances", "HevcMultiHwInstanceEncode")),
        2 => Some(("Av1CapNumOfHwInstances", "Av1MultiHwInstanceEncode")),
        _ => None,
    }
}

/// What to write for split-frame encoding, given the engines the caps report
/// and the value the driver has before Init. AMD documents the property as a
/// hint: the driver still decides whether a frame is split. Asks for it only
/// where the driver left it off; a single engine gets nothing written, and a
/// driver that rejects the property keeps the stream.
pub fn amf_split_frame(codec: u8, instances: i64, current: Option<bool>) -> Option<Property> {
    let (_, name) = amf_multi_instance(codec)?;
    if instances <= 1 || current == Some(true) {
        return None;
    }
    Some(Property {
        name: name.into(),
        value: Value::Boolean(true),
        required: false,
    })
}

/// Only the Balanced preset allows the host's pace-based cap (Lowest latency
/// holds a one-frame cap; Reference disables the cap).
pub fn amf_frame_cap_automatic(config: &Config) -> bool {
    crate::stream_preset::selected(config).id == "balanced"
}

/// How much under the pace-based frame cap the host writes to AMF or NVENC's
/// VBV, learned from keyframes. #59's rc.4 logs had an AV1 recovery keyframe
/// of 1,908,217 B against a 1,166,893 B cap (1.64 times): encoders that do not
/// hold complex keyframes to the cap send them without full FEC. A keyframe
/// over 1.1 times its target lowers the scale to what would have fit
/// (`written / bytes`), never below [`KeyframeCapScale::FLOOR`]; a keyframe
/// that kept to the lower cap and would still fit at the next step up relaxes
/// it by [`KeyframeCapScale::RELAX`], back to 1. The written cap holds every
/// frame, so a driver that ignores it for keyframes must not keep inter frames
/// under it: a keyframe over the target under a lowered cap, no smaller
/// against its target than the one that lowered it, returns the scale to 1 for
/// the encoder's life. Only keyframes feed it (IDR, recovery, a re-encoded
/// cut); a new encoder starts at 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyframeCapScale {
    scale: f64,
    /// The overshoot (`bytes / target`) and cap ratio (`written / target`) of
    /// the keyframe that last lowered `scale`.
    lowered_at: Option<(f64, f64)>,
    /// A lower cap did not shrink keyframes: the driver ignores it.
    ignored: bool,
}
impl Default for KeyframeCapScale {
    fn default() -> Self {
        Self {
            scale: 1.,
            lowered_at: None,
            ignored: false,
        }
    }
}
impl KeyframeCapScale {
    pub const FLOOR: f64 = 0.5;
    /// More than the 10% rise AMF's and NVENC's frame cap filters ignore as
    /// jitter, so each step reaches the driver.
    pub const RELAX: f64 = 1.125;
    pub fn scale(&self) -> f64 {
        self.scale
    }
    /// The cap to write for `target`: scaled, but never under `floor` (two
    /// nominal frames) unless the target itself is.
    pub fn apply(&self, target: u64, floor: u64) -> u64 {
        ((target as f64 * self.scale).round() as u64).clamp(floor.min(target), target)
    }
    /// A keyframe of `bytes` came out against `target`, with `written` the
    /// cap the driver held at its submission. Returns, once, the overshoots
    /// (bytes over target) of the keyframe that lowered the cap and of this
    /// one when the driver proved to ignore the lower cap and the scale went
    /// back to 1 for good.
    pub fn observe(&mut self, bytes: u64, target: u64, written: u64) -> Option<(f64, f64)> {
        if target == 0 || written == 0 || self.ignored {
            return None;
        }
        let (bytes, target, written) = (bytes as f64, target as f64, written as f64);
        let next = (self.scale * Self::RELAX).min(1.);
        if bytes > 1.1 * target {
            let overshoot = bytes / target;
            let ratio = written / target;
            if let Some((lowered, _)) = self
                .lowered_at
                .filter(|(at, prev)| ratio < *prev * 0.95 && ratio < 0.99 && overshoot >= *at)
            {
                self.scale = 1.;
                self.lowered_at = None;
                self.ignored = true;
                return Some((lowered, overshoot));
            }
            let tightened = self.scale.min(written / bytes).max(Self::FLOOR);
            if tightened < self.scale {
                self.lowered_at = Some((overshoot, ratio));
                self.scale = tightened;
            }
        } else if self.scale < 1.
            && bytes >= 0.9 * written
            && bytes * next / self.scale <= 1.1 * target
        {
            // Bound by the lower cap but within it, and a keyframe as much
            // larger as the next step's cap would still fit.
            self.scale = next;
            if (self.scale - 1.).abs() <= f64::EPSILON {
                self.lowered_at = None;
            }
        }
        None
    }
}

/// The cap AMF or NVENC gets for the pace-based `target`: scaled by `scale`
/// for an automatic cap in whole-frame mode only. An explicit
/// `amd_max_frame_size` is the user's, and slice delivery plans its blocks
/// from the cap itself.
pub fn keyframe_cap_bytes(
    automatic: bool,
    slice_blocks: u8,
    scale: &KeyframeCapScale,
    target: u64,
    floor: u64,
) -> u64 {
    if automatic && slice_blocks == 0 {
        scale.apply(target, floor)
    } else {
        target
    }
}

/// Apply after the frame rate and target bitrate. Balanced starts its
/// pace-based cap at two nominal budgets until the host supplies its current
/// pace before input; Lowest latency holds a one-frame cap; Reference leaves
/// the frame size uncapped. Frame caps are best-effort so an older driver can
/// keep streaming.
pub fn amf_rate_control(config: &Config, stream: &Negotiated) -> Result<Vec<Property>> {
    let prefix = match stream.codec {
        0 => "",
        1 => "Hevc",
        2 => "Av1",
        _ => bail!("invalid AMF codec"),
    };
    let multiplier = match crate::stream_preset::selected(config).id.as_str() {
        "lowest_latency" => 1.,
        "reference" => return Ok(Vec::new()),
        _ => 2.,
    };
    let bitrate = f64::from(stream.bitrate_kbps) * 1000.;
    let frame_bits = bitrate * 1000. / f64::from(stream.fps_millihz());
    let suffix = if stream.codec == 2 {
        "MaxCompressedFrameSize"
    } else {
        "MaxAUSize"
    };
    Ok(vec![Property {
        name: format!("{prefix}{suffix}"),
        value: Value::Integer((multiplier * frame_bits).round() as i64),
        required: false,
    }])
}

pub fn amf(config: &Config, stream: &Negotiated) -> Result<Vec<Property>> {
    let codec = stream.codec;
    if codec > 2 {
        bail!("invalid AMF codec");
    }
    let blocks = slice_delivery(stream);
    // Refresh stripes and slice output interact; slice delivery wins.
    let intra_refresh = amf_intra_refresh(stream) && blocks == 0;
    let prefix = match codec {
        0 => "",
        1 => "Hevc",
        _ => "Av1",
    };
    let mut output = vec![];
    let mut add = |name: String, value: Value, required: bool| {
        output.push(Property {
            name,
            value,
            required,
        })
    };
    add(
        format!("{prefix}Usage"),
        Value::Integer(if codec == 2 { 2 } else { 1 }),
        true,
    );
    let quality = match config.get("amd_quality", "speed") {
        "auto" => None,
        "speed" => Some([1, 10, 100][codec as usize]),
        "balanced" => Some([0, 5, 70][codec as usize]),
        "quality" => Some([2, 0, 30][codec as usize]),
        other => {
            butterpollo_config::config::fallback("amd_quality", other, "speed");
            Some([1, 10, 100][codec as usize])
        }
    };
    if let Some(value) = quality {
        add(
            format!("{prefix}QualityPreset"),
            Value::Integer(value),
            true,
        );
    }
    add(
        format!("{prefix}RateControlMethod"),
        Value::Integer(if codec == 0 { 3 } else { 1 }),
        false,
    );
    add(
        format!("{prefix}EnablePreAnalysis"),
        Value::Boolean(false),
        false,
    );
    // Pre-analysis inserts lookahead buffering ahead of the encoder; the
    // driver can leave the flag on after Init (or a preset can turn it on),
    // and a nonzero depth would then hold every frame. Ask for both off.
    add("PALookAheadBufferDepth".into(), Value::Integer(0), false);
    // On by default for HEVC and AV1. For H.264 it cost 1.0 and 9.4 VMAF at
    // 1440p120 and 20 Mbps on two game clips, at equal encode time, so it is
    // off there (PERFORMANCE_WORK.md, October 8).
    let vbaq = codec != 0;
    if codec == 2 {
        add("Av1AQMode".into(), Value::Integer(i64::from(vbaq)), true);
    } else {
        add(format!("{prefix}EnableVBAQ"), Value::Boolean(vbaq), true);
    }
    add(format!("{prefix}EnforceHRD"), Value::Boolean(false), false);
    // Rate control must not drop a frame to stay on budget: a VRR client
    // shows a dropped frame as a held picture. Vibepollo sets it off too.
    // AV1 has the same property (AMF_VIDEO_ENCODER_AV1_RATE_CONTROL_SKIP_FRAME);
    // optional, so a driver without it keeps its default and logs a warning.
    add(
        format!("{prefix}RateControlSkipFrameEnable"),
        Value::Boolean(false),
        false,
    );
    // Leave `LowLatencyInternal` (H.264/HEVC) and `Av1EncodingLatencyMode` (AV1) at
    // their driver defaults on `Usage = UltraLowLatency`: RX 7900 XT measurements
    // (PERFORMANCE.md, Oct 7) confirmed ULL already applies both identically (0.00 ms
    // delta), whereas explicitly writing `LowLatencyInternal` freezes HEVC on RDNA 4
    // / Adrenalin 26.5 (foundation-sunshine#666).
    if codec == 0 {
        add("Profile".into(), Value::Integer(100), true);
    }
    if codec == 2 {
        if stream.slices > 1 {
            add(
                "Av1NumTilesPerFrame".into(),
                Value::Integer(stream.slices.min(4) as i64),
                false,
            );
        }
    } else if blocks > 0 {
        // Slice delivery needs one slice per block at least, and the driver
        // returning each slice as its own output; without either the stream
        // would send whole frames, so a refusal fails the encoder.
        add(format!("{prefix}OutputMode"), Value::Integer(1), true);
        add(
            format!("{prefix}SlicesPerFrame"),
            Value::Integer(i64::from(blocks).max(i64::from(stream.slices))),
            true,
        );
    } else if stream.slices > 1 {
        // The client's slice request is a decoder hint (Moonlight-Switch asks
        // for four even when it decodes in hardware). A driver that rejects
        // the count keeps its own and the stream starts, instead of failing
        // the encoder.
        add(
            format!("{prefix}SlicesPerFrame"),
            Value::Integer(stream.slices as i64),
            false,
        );
    }
    let references = stream
        .references
        .max(if intra_refresh && codec == 0 { 2 } else { 0 });
    if references > 0 {
        add(
            format!("{prefix}MaxNumRefFrames"),
            Value::Integer(references as i64),
            true,
        );
    }
    if codec != 1 {
        add(
            format!("{prefix}BPicturesPattern"),
            Value::Integer(0),
            false,
        );
    }
    if intra_refresh {
        let block = if codec == 0 { 16 } else { 64 };
        let blocks = stream.width.div_ceil(block) * stream.height.div_ceil(block);
        // HEVC first establishes this existing policy. Its whole-row/GOP
        // override is applied together by the native backend so either
        // unsupported setting can restore this known streaming behavior.
        add(
            if codec == 0 {
                "IntraRefreshMBsNumberPerSlot"
            } else {
                "HevcIntraRefreshCTBsNumberPerSlot"
            }
            .into(),
            Value::Integer(blocks.div_ceil(blocks.clamp(1, 299)) as i64),
            true,
        );
    }
    Ok(output)
}

#[cfg(test)]
mod tests;
