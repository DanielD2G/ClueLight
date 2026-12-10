//! EDID refresh validation with the same range/timing precedence as the host.
use serde::Serialize;
#[derive(Default, Serialize)]
pub struct Refresh {
    pub edid_present: bool,
    /// Smallest vertical rate (Hz) from an EDID 1.4 Range Limits descriptor.
    pub min_vertical_hz: Option<u32>,
    pub max_vertical_hz: Option<u32>,
    pub max_timing_hz: Option<f64>,
}
impl Refresh {
    pub fn parse(bytes: &[u8]) -> Self {
        let mut info = Self {
            edid_present: !bytes.is_empty(),
            ..Default::default()
        };
        if bytes.len() < 128 {
            return info;
        }
        info.descriptors(&bytes[54..126]);
        for block in bytes[128..]
            .as_chunks::<128>()
            .0
            .iter()
            .take(usize::from(bytes[126]))
        {
            if block[0] == 2 {
                info.cta_descriptors(block);
            }
        }
        info
    }
    /// CTA-861 extension: tagged data blocks walk from byte 4 up to the
    /// DTD offset in byte 2; only the bytes from that offset on are 18-byte
    /// detailed timings. Chunking from any other offset would misread the
    /// tagged blocks as timings.
    fn cta_descriptors(&mut self, block: &[u8]) {
        let dtd_offset = usize::from(block[2]);
        if !(4..127).contains(&dtd_offset) {
            return;
        }
        let mut offset = 4usize;
        while offset < dtd_offset {
            let length = usize::from(block[offset] & 0x1f);
            if length == 0 || offset + 1 + length > dtd_offset {
                break;
            }
            offset += 1 + length;
        }
        self.descriptors(&block[dtd_offset..127]);
    }
    fn descriptors(&mut self, bytes: &[u8]) {
        for d in bytes.as_chunks::<18>().0 {
            let clock = u16::from_le_bytes([d[0], d[1]]);
            if clock == 0 {
                // EDID 1.4 Range Limits: [3]=tag 0xFD, [4]=min vertical,
                // [5]=max vertical, [6]=min horizontal, [7]=max horizontal,
                // [8]=max pixel clock, [9]=flags (bit 1: max vertical +255 Hz).
                if d[3] == 0xfd && d[5] > 0 {
                    let max_v = u32::from(d[5]) + if d[9] & 0x02 != 0 { 255 } else { 0 };
                    self.max_vertical_hz = Some(self.max_vertical_hz.unwrap_or(0).max(max_v));
                    if d[4] > 0 {
                        self.min_vertical_hz = Some(
                            self.min_vertical_hz
                                .unwrap_or(u32::MAX)
                                .min(u32::from(d[4])),
                        );
                    }
                }
                continue;
            }
            let width = u32::from(d[2])
                + (u32::from(d[4] & 0xf0) << 4)
                + u32::from(d[3])
                + (u32::from(d[4] & 15) << 8);
            let height = u32::from(d[5])
                + (u32::from(d[7] & 0xf0) << 4)
                + u32::from(d[6])
                + (u32::from(d[7] & 15) << 8);
            if width > 0 && height > 0 {
                let hz = f64::from(clock) * 10000.0 / f64::from(width * height)
                    * if d[17] & 0x80 != 0 { 2.0 } else { 1.0 };
                self.max_timing_hz = Some(self.max_timing_hz.unwrap_or(0.0).max(hz));
            }
        }
    }
    pub fn support(&self, hz: u32) -> (Option<bool>, &'static str) {
        if !self.edid_present {
            return (None, "unknown");
        }
        if self
            .max_vertical_hz
            .is_some_and(|v| f64::from(v) + 0.5 >= f64::from(hz))
        {
            return (Some(true), "range");
        }
        if self.max_timing_hz.is_some_and(|v| v + 0.5 >= f64::from(hz)) {
            return (Some(true), "timing");
        }
        if self.max_vertical_hz.is_some() {
            (Some(false), "range")
        } else if self.max_timing_hz.is_some() {
            (Some(false), "timing")
        } else {
            (None, "unknown")
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    /// A spec-layout Range Limits descriptor at `base`: tag, min/max
    /// vertical, min/max horizontal, max pixel clock, flags.
    fn range_limits(base: &mut [u8], min_v: u8, max_v: u8, min_h: u8, flags: u8) {
        base[3] = 0xfd;
        base[4] = min_v;
        base[5] = max_v;
        base[6] = min_h;
        base[7] = 90;
        base[8] = 60;
        base[9] = flags;
    }

    #[test]
    fn detailed_1080p60_and_vertical_range_use_the_retained_tolerance() {
        let mut bytes = vec![0; 128];
        bytes[54..72].copy_from_slice(&[
            2, 58, 128, 24, 113, 56, 45, 64, 88, 44, 69, 0, 0, 0, 0, 0, 0, 0,
        ]);
        // Second descriptor (offset 72): Range Limits per spec layout.
        range_limits(&mut bytes[72..90], 50, 120, 30, 0);
        let info = Refresh::parse(&bytes);
        assert!((info.max_timing_hz.unwrap() - 60.0).abs() < 0.01);
        assert_eq!(info.min_vertical_hz, Some(50));
        assert_eq!(info.max_vertical_hz, Some(120));
        assert_eq!(info.support(120), (Some(true), "range"));
        assert_eq!(info.support(180), (Some(false), "range"));
        assert_eq!(Refresh::parse(&[]).support(120), (None, "unknown"));
        for length in 0..256 {
            let _ = Refresh::parse(&vec![0x02; length]);
        }
    }

    #[test]
    fn edid_14_vertical_rate_offset_supports_360hz_and_480hz_monitors() {
        for (raw, expected) in [(105u8, 360u32), (225, 480)] {
            let mut bytes = vec![0; 128];
            // Bit 1 of byte 9 adds 255 Hz to the max vertical rate (byte 5);
            // byte 4 is the min vertical rate, byte 6 the min horizontal.
            range_limits(&mut bytes[54..72], 30, raw, 25, 0x02);
            let info = Refresh::parse(&bytes);
            assert_eq!(info.min_vertical_hz, Some(30));
            assert_eq!(info.max_vertical_hz, Some(expected));
            assert_eq!(info.support(expected), (Some(true), "range"));
            assert_eq!(info.support(288), (Some(true), "range"));
            assert_eq!(info.support(expected + 60), (Some(false), "range"));
        }
    }

    #[test]
    fn cta_extension_data_blocks_are_walked_before_the_detailed_timings() {
        let mut bytes = vec![0u8; 256];
        bytes[126] = 1;
        // CTA-861.3 extension: header, one tagged data block, then a DTD.
        bytes[128] = 2;
        bytes[129] = 3;
        bytes[130] = 4 + 4; // DTD offset: header plus one 4-byte data block.
        bytes[131] = 0;
        bytes[132..136].copy_from_slice(&[0xe3, 0x05, 0x80, 0x00]);
        bytes[136..154].copy_from_slice(&[
            2, 58, 128, 24, 113, 56, 45, 64, 88, 44, 69, 0, 0, 0, 0, 0, 0, 0,
        ]);
        let info = Refresh::parse(&bytes);
        assert!((info.max_timing_hz.unwrap() - 60.0).abs() < 0.01);
        // A malformed data-block length stops the walk without a panic and
        // without inventing a timing from the tagged bytes.
        bytes[132] = 0xe0; // tag 7, length 0
        let info = Refresh::parse(&bytes);
        assert!((info.max_timing_hz.unwrap() - 60.0).abs() < 0.01);
    }
}
