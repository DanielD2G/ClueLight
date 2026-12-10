//! Streamed P-frames on the packetizer thread (`video_slice_delivery`).
//!
//! The units of an AMF frame reach this thread one by one, through the same
//! pending slot as whole frames. Each FEC block the frame completes becomes a
//! [`Prepared`] part for the paced sender, so its first blocks are on the wire
//! while the encoder still produces the rest.
use super::*;
use crate::stream::slices;
use butterpollo_media_policy::packet::StreamedFrame;
use butterpollo_win_graphics::encoder::Unit;

/// The first unit of a frame, which a streamed frame is built from.
pub(super) fn begins(unit: Unit) -> bool {
    matches!(unit, Unit::Slice { index: 0 } | Unit::Last { index: 0 })
}

pub(super) fn is_last(unit: Unit) -> bool {
    matches!(unit, Unit::Last { .. })
}

/// What the first unit of a frame decides for all of its parts.
pub(super) struct Start {
    pub peer: SocketAddr,
    pub claimed: Instant,
    pub polled: Instant,
    pub packetized: Instant,
    pub processing: u64,
    pub age: u64,
    pub claim: Option<Claim>,
    pub timestamp: u32,
    pub capture_start_us: Option<u64>,
    pub ltr_marked: bool,
    pub cap: Option<u64>,
    /// FEC blocks the stream thread planned the frame for: the encoder's
    /// slice delivery when the frame was submitted.
    pub blocks: usize,
}

/// The streamed frame being built, with what its parts share.
struct Open {
    frame: StreamedFrame,
    start: Start,
    /// The packetizer as it was before block 0, which the pace is chosen from.
    wire: VideoPacketizer,
    wire_frame: u32,
    payload_bytes: usize,
    /// A unit overflowed the plan or the frame failed to build: the rest of
    /// its units are dropped.
    failed: bool,
}

pub(super) struct Streams {
    /// Slices per frame the encoder was asked for.
    slices: usize,
    open: Option<Open>,
    /// The unit buffers, kept from frame to frame.
    spare: Vec<Vec<u8>>,
    shards: PacketBlock,
}

impl Streams {
    pub fn new(slices: usize) -> Self {
        Self {
            slices,
            open: None,
            spare: Vec::new(),
            shards: PacketBlock::new(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// The frame number to expect next on the wire: a frame takes its number
    /// when its first block is built, so an open one that has built none
    /// still owes it.
    pub fn next_wire_frame(&self, packetizer: &VideoPacketizer) -> u32 {
        match &self.open {
            Some(open) if packetizer.frame == open.wire_frame => open.wire_frame.wrapping_add(1),
            _ => packetizer.frame,
        }
    }

    /// Hand a completed/abandoned frame's moved unit buffers back to `frame_pool`
    /// while keeping the outer `Vec<Vec<u8>>` allocation for the next frame.
    fn recycle_pieces(&mut self, frame: StreamedFrame) {
        let mut pieces = frame.take_pieces();
        for piece in pieces.drain(..) {
            butterpollo_win_graphics::frame_pool::give(piece);
        }
        self.spare = pieces;
    }

    /// A new frame began while one was open: its last unit never came. The
    /// index it owes is consumed, so the client sees the gap, and a recovery
    /// frame is asked for.
    pub fn interrupted(&mut self, s: &Session, packetizer: &mut VideoPacketizer) {
        let Some(mut open) = self.open.take() else {
            return;
        };
        open.frame.abandon(packetizer);
        self.recycle_pieces(open.frame);
        // A frame that failed has asked for its recovery frame already.
        if !open.failed {
            s.launch.warnings.event(
                "network_frame",
                "A streamed video frame lost its last slice; requesting a recovery frame.",
                butterpollo_session::session::EVENT_PERIOD,
            );
            s.request_host_keyframe();
        }
    }

    /// Begin a streamed frame on its first unit. When it cannot be planned its
    /// index is consumed and its units are dropped.
    pub fn begin(&mut self, s: &Session, packetizer: &mut VideoPacketizer, start: Start) {
        let wire = packetizer.clone();
        let cap = start.cap.unwrap_or(0) as usize;
        match packetizer.streamed_in_with_options(
            std::mem::take(&mut self.spare),
            start.timestamp,
            start.processing,
            start.blocks,
            start.blocks.max(self.slices),
            cap,
            s.frame_options(start.ltr_marked, start.packetized)
                .with_capture_start(start.capture_start_us),
        ) {
            Ok(frame) => {
                self.open = Some(Open {
                    frame,
                    wire_frame: wire.frame,
                    wire,
                    payload_bytes: 0,
                    failed: false,
                    start,
                });
            }
            Err(error) => {
                // As an overflow: the plan the stream thread made does not hold.
                s.stats
                    .slice_delivery_overflows
                    .fetch_add(1, Ordering::Relaxed);
                tracing::warn!(error = %format!("{error:#}"), "encoded video frame dropped; requesting a recovery frame");
                s.launch.warnings.event(
                    "network_frame",
                    "Encoded video frame dropped; requesting a recovery frame.",
                    butterpollo_session::session::EVENT_PERIOD,
                );
                s.request_host_keyframe();
                packetizer.skip_frame();
            }
        }
    }

    /// Take the next unit of the open frame; every block it completes goes to
    /// the paced sender. Units of a frame that is not open are dropped.
    #[allow(clippy::too_many_arguments)]
    pub fn unit(
        &mut self,
        shared: &Slot,
        s: &Session,
        packetizer: &mut VideoPacketizer,
        bytes: Vec<u8>,
        last: bool,
        polled: Instant,
        latency: Duration,
        fec_reported: &mut Option<Instant>,
    ) -> Result<()> {
        let Some(open) = self.open.as_mut() else {
            return Ok(());
        };
        open.payload_bytes += bytes.len();
        if !open.failed {
            let payload_bytes = open.payload_bytes;
            let (start, wire, wire_frame) = (&open.start, &open.wire, open.wire_frame);
            // The blocks built before this unit are the ones that left before the last.
            let early_blocks = open.frame.blocks_built();
            let mut fatal = None;
            let pushed = open.frame.push_blocks(
                packetizer,
                bytes,
                last,
                &mut self.shards,
                |shards, filled, block| {
                    // Swap the whole PacketBlock with a recycled one in O(1)
                    // instead of swapping every shard individually.
                    let recycled = shared.state.lock().unwrap().take_block();
                    let out = std::mem::replace(shards, recycled);
                    let prepared = Prepared {
                        blocks: InlineBlocks::one(out),
                        counts: InlineBlocks::one(filled),
                        layout: InlineBlocks::one((block.data, block.parity)),
                        packetizer: wire.clone(),
                        wire_frame,
                        idr: false,
                        after_invalidation: false,
                        frame_cap_bytes: start.cap,
                        // Only keyframes report these, and none is streamed.
                        cap_target_bytes: None,
                        reencoded: false,
                        fec_limited: false,
                        payload_bytes,
                        peer: start.peer,
                        claimed: start.claimed,
                        polled: start.polled,
                        last_polled: polled,
                        early_blocks,
                        packetized: start.packetized,
                        prepared: Instant::now(),
                        latency: micros(latency),
                        processing: start.processing,
                        age: start.age,
                        claim: start.claim,
                        timestamp: start.timestamp,
                        stream: Some(Part {
                            first: block.index == 0,
                            last: block.is_last(),
                        }),
                        whole: false,
                        frame_wire_bytes: None,
                        planned_frame: None,
                    };
                    if let Err(error) = shared.enqueue(prepared) {
                        fatal = Some(error);
                    }
                    Ok(())
                },
            );
            if let Some(error) = fatal {
                return Err(error);
            }
            if let Err(error) = pushed {
                open.failed = true;
                if let Some(overflow) = slices::count_overflow(&s.stats, &error) {
                    slices::report_overflow(s, wire_frame, overflow);
                } else {
                    tracing::warn!(error = %format!("{error:#}"), "encoded video frame dropped; requesting a recovery frame");
                    s.launch.warnings.event("network_frame", format!("Encoded video frame dropped; requesting a recovery frame. Lower bitrate or resolution to stay within Moonlight's packet limit."), butterpollo_session::session::EVENT_PERIOD);
                }
                s.request_host_keyframe();
            }
        }
        if !last {
            return Ok(());
        }
        let Some(open) = self.open.take() else {
            return Ok(());
        };
        if !open.failed {
            // As the whole-frame path judges it, from the frame's size.
            let header_bytes =
                butterpollo_media_policy::pyrowave::frame_header_bytes(s.config.capture_timing);
            if (open.frame.fec_limited()
                || packetizer.fec_limited_for_header(open.payload_bytes, header_bytes))
                && fec_reported.is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
            {
                *fec_reported = Some(Instant::now());
                s.launch.warnings.event("network_fec", "FEC was reduced or omitted for large video frames because they exceed Moonlight's four-block limit. Packet loss in those frames is harder to recover; lower bitrate or resolution to keep full FEC protection.", butterpollo_session::session::EVENT_PERIOD);
            }
        }
        self.recycle_pieces(open.frame);
        Ok(())
    }
}
