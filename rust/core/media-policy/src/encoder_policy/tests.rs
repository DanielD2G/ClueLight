//! Encoder backend selection, keyframe cap scaling, and AMF rate/quality policy tests.

use super::*;

mod slicing_and_ltr;

/// #59 rc.4 run 1's cap, and two nominal 219.5 Mbps frames at 100 FPS.
const TARGET: u64 = 1_166_893;
const TWO_FRAMES: u64 = 548_750;

#[test]
fn a_keyframe_cap_scale_is_inert_while_keyframes_keep_to_the_cap() {
    let mut scale = KeyframeCapScale::default();
    for target in [50_000, 300_000, TARGET, 4_000_000] {
        for share in [0.1, 0.5, 0.9, 1.0, 1.1] {
            let bytes = (target as f64 * share) as u64;
            scale.observe(bytes, target, target);
            assert_eq!(scale.scale(), 1.);
            assert_eq!(scale.apply(target, TWO_FRAMES.min(target)), target);
            assert_eq!(scale.apply(target, TWO_FRAMES), target);
        }
    }
    // Nothing to learn without a target or a cap the driver held.
    scale.observe(5_000_000, 0, TARGET);
    scale.observe(5_000_000, TARGET, 0);
    assert_eq!(scale.scale(), 1.);
}

#[test]
fn a_proportional_overshoot_lands_within_the_cap_in_two_keyframes() {
    let mut scale = KeyframeCapScale::default();
    let mut keyframes = 0;
    loop {
        let written = scale.apply(TARGET, TWO_FRAMES);
        let bytes = (written as f64 * 1.64) as u64;
        keyframes += 1;
        if bytes as f64 <= 1.1 * TARGET as f64 {
            break;
        }
        assert!(keyframes < 3, "still {bytes} B after {keyframes} keyframes");
        scale.observe(bytes, TARGET, written);
    }
    assert!(keyframes <= 2, "{keyframes}");
    assert!(
        (scale.scale() - 1. / 1.64).abs() < 1e-3,
        "{}",
        scale.scale()
    );
}

#[test]
fn a_large_overshoot_floors_the_scale_and_the_cap_at_two_frames() {
    let mut scale = KeyframeCapScale::default();
    scale.observe(4 * TARGET, TARGET, TARGET);
    assert_eq!(scale.scale(), KeyframeCapScale::FLOOR);
    assert_eq!(scale.apply(TARGET, TWO_FRAMES), 583_447);
    // Two frames above the scaled cap hold it there; a target under two
    // frames is not raised.
    assert_eq!(scale.apply(TARGET, 700_000), 700_000);
    assert_eq!(scale.apply(400_000, 700_000), 400_000);
}

#[test]
fn a_cap_the_driver_ignores_for_keyframes_returns_the_scale_to_one_for_good() {
    // RX 9070 XT: keyframes come out the same size whatever the cap.
    let mut scale = KeyframeCapScale::default();
    assert_eq!(scale.observe(1_908_217, TARGET, TARGET), None);
    assert!(scale.scale() < 0.62);
    let written = scale.apply(TARGET, TWO_FRAMES);
    let (lowered, now) = scale.observe(1_908_217, TARGET, written).unwrap();
    assert!(
        (lowered - 1.635).abs() < 1e-3 && lowered == now,
        "{lowered} {now}"
    );
    assert_eq!(scale.scale(), 1.);
    assert_eq!(scale.apply(TARGET, TWO_FRAMES), TARGET);
    // Inter frames are not held under the target again, and the switch
    // is reported once.
    for bytes in [1_908_217, 4 * TARGET, TARGET, TARGET / 2] {
        assert_eq!(scale.observe(bytes, TARGET, TARGET), None);
        assert_eq!(scale.scale(), 1.);
    }
    // A lower cap that shrank the keyframe, if not enough, lowers it more.
    let mut scale = KeyframeCapScale::default();
    scale.observe(3 * TARGET / 2, TARGET, TARGET);
    let first = scale.scale();
    let written = scale.apply(TARGET, TWO_FRAMES);
    scale.observe(13 * TARGET / 10, TARGET, written);
    assert!(scale.scale() < first, "{} {first}", scale.scale());

    // Once clamped by `two_frames` (`700_000 > 0.5 * TARGET`), repeated shrunk
    // keyframes that still exceed 1.1x target — even as ABR/FEC steps `target`
    // and `two_frames` down — stay held at the floor instead of falsely tripping
    // `ignored` from raw `written` bytes shrinking with `target`.
    let high_two_frames = 700_000u64;
    let mut floored = KeyframeCapScale::default();
    assert_eq!(floored.observe(18 * TARGET / 10, TARGET, TARGET), None);
    let mid_written = floored.apply(TARGET, high_two_frames);
    assert_eq!(mid_written, high_two_frames);
    assert_eq!(floored.observe(13 * TARGET / 10, TARGET, mid_written), None);
    assert_eq!(floored.scale(), KeyframeCapScale::FLOOR);
    for pct in [100u64, 98, 95, 85] {
        let stepped_target = TARGET * pct / 100;
        let stepped_floor = high_two_frames * pct / 100;
        let floor_written = floored.apply(stepped_target, stepped_floor);
        assert_eq!(
            floored.observe(14 * stepped_target / 10, stepped_target, floor_written),
            None
        );
        assert_eq!(floored.scale(), KeyframeCapScale::FLOOR);
    }
}

#[test]
fn a_keyframe_cap_scale_relaxes_back_once_keyframes_keep_to_the_lower_cap() {
    let mut scale = KeyframeCapScale::default();
    scale.observe(1_908_217, TARGET, TARGET);
    let lowered = scale.scale();
    assert!(lowered < 0.62);
    // Small keyframes say nothing about the cap: it holds.
    let written = scale.apply(TARGET, TWO_FRAMES);
    scale.observe(written / 3, TARGET, written);
    assert_eq!(scale.scale(), lowered);
    // Keyframes as large as the lower cap allows, and no larger.
    let mut keyframes = 0;
    while scale.scale() < 1. {
        let written = scale.apply(TARGET, TWO_FRAMES);
        scale.observe(written, TARGET, written);
        keyframes += 1;
        assert!(keyframes <= 5, "scale {} after {keyframes}", scale.scale());
    }
    assert_eq!(scale.apply(TARGET, TWO_FRAMES), TARGET);
}

#[test]
fn only_an_automatic_cap_in_frame_mode_is_scaled() {
    let mut scale = KeyframeCapScale::default();
    scale.observe(1_908_217, TARGET, TARGET);
    let scaled = scale.apply(TARGET, TWO_FRAMES);
    assert!(scaled < TARGET);
    assert_eq!(
        keyframe_cap_bytes(true, 0, &scale, TARGET, TWO_FRAMES),
        scaled
    );
    // An explicit amd_max_frame_size, and slice delivery, keep the target.
    assert_eq!(
        keyframe_cap_bytes(false, 0, &scale, TARGET, TWO_FRAMES),
        TARGET
    );
    assert_eq!(
        keyframe_cap_bytes(true, 2, &scale, TARGET, TWO_FRAMES),
        TARGET
    );
}

#[test]
fn the_probe_accepts_amf_nvenc_and_auto_and_rejects_any_other_encoder() {
    assert!(super::probe_option("amf").is_ok());
    assert!(super::probe_option("nvenc").is_ok());
    assert!(super::probe_option("auto").is_ok());
    for other in ["qsv", "software", "amdvce", ""] {
        let error = super::probe_option(other).unwrap_err().to_string();
        assert!(error.contains("AMF or NVENC"), "{other}: {error}");
    }
}

#[test]
fn automatic_encodes_with_the_gpus_own_encoder_and_a_mismatch_is_refused() {
    for setting in ["", "auto", "pyrowave", "amdvce"] {
        assert_eq!(super::backend(setting, 0x1002, "Radeon").unwrap(), "amf");
    }
    for setting in ["", "auto", "nvenc", "nvenc_legacy"] {
        assert_eq!(super::backend(setting, 0x10de, "GeForce").unwrap(), "nvenc");
    }
    let amd = super::backend("nvenc", 0x1002, "AMD Radeon RX 7900 XT")
        .unwrap_err()
        .to_string();
    assert!(amd.contains("asks for NVIDIA NVENC"), "{amd}");
    assert!(
        amd.contains("AMD Radeon RX 7900 XT encodes with AMD AMF"),
        "{amd}"
    );
    assert!(amd.contains("Set the encoder to Automatic"), "{amd}");
    let nvidia = super::backend("amf", 0x10de, "NVIDIA GeForce RTX 4070")
        .unwrap_err()
        .to_string();
    assert!(
        nvidia.contains("NVIDIA GeForce RTX 4070 encodes with NVIDIA NVENC"),
        "{nvidia}"
    );
    let intel = super::backend("auto", 0x8086, "Intel Arc A770")
        .unwrap_err()
        .to_string();
    assert!(intel.contains("neither an AMD nor an NVIDIA"), "{intel}");
}
#[test]
fn amf_default_policy_bytes_are_unchanged_for_sdr_hdr_and_ten_bit_sdr() {
    // Full ordered policy before the eligibility fix, including requiredness.
    for (codec, expected) in [
        (
            0,
            "Usage=Integer(1):true\nQualityPreset=Integer(1):true\nRateControlMethod=Integer(3):false\nEnablePreAnalysis=Boolean(false):false\nPALookAheadBufferDepth=Integer(0):false\nEnableVBAQ=Boolean(false):true\nEnforceHRD=Boolean(false):false\nRateControlSkipFrameEnable=Boolean(false):false\nProfile=Integer(100):true\nBPicturesPattern=Integer(0):false\n",
        ),
        (
            1,
            "HevcUsage=Integer(1):true\nHevcQualityPreset=Integer(10):true\nHevcRateControlMethod=Integer(1):false\nHevcEnablePreAnalysis=Boolean(false):false\nPALookAheadBufferDepth=Integer(0):false\nHevcEnableVBAQ=Boolean(true):true\nHevcEnforceHRD=Boolean(false):false\nHevcRateControlSkipFrameEnable=Boolean(false):false\n",
        ),
        (
            2,
            "Av1Usage=Integer(2):true\nAv1QualityPreset=Integer(100):true\nAv1RateControlMethod=Integer(1):false\nAv1EnablePreAnalysis=Boolean(false):false\nPALookAheadBufferDepth=Integer(0):false\nAv1AQMode=Integer(1):true\nAv1EnforceHRD=Boolean(false):false\nAv1RateControlSkipFrameEnable=Boolean(false):false\nAv1BPicturesPattern=Integer(0):false\n",
        ),
    ] {
        for (hdr, sdr_10bit) in [(false, false), (true, false), (false, true)] {
            let stream = Negotiated {
                codec,
                hdr,
                sdr_10bit,
                ..Default::default()
            };
            let actual: String = amf(&Config::default(), &stream)
                .unwrap()
                .iter()
                .map(|p| format!("{}={:?}:{}\n", p.name, p.value, p.required))
                .collect();
            assert_eq!(actual.as_bytes(), expected.as_bytes());
        }
    }
}
#[test]
fn amf_disables_b_frames_only_for_codecs_with_a_b_picture_pattern() {
    for (codec, expected) in [
        (0, Some("BPicturesPattern")),
        (1, None),
        (2, Some("Av1BPicturesPattern")),
    ] {
        let stream = Negotiated {
            codec,
            ..Default::default()
        };
        let properties = amf(&Config::default(), &stream).unwrap();
        let patterns: Vec<_> = properties
            .iter()
            .filter(|property| property.name.ends_with("BPicturesPattern"))
            .map(|property| {
                assert_eq!(property.value, Value::Integer(0));
                assert!(!property.required);
                property.name.as_str()
            })
            .collect();
        assert_eq!(patterns, expected.into_iter().collect::<Vec<_>>());
    }
}
#[test]
fn amf_rate_limits_follow_stream_preset_and_use_codec_bits() {
    for (codec, prefix, cap) in [
        (0, "", "MaxAUSize"),
        (1, "Hevc", "MaxAUSize"),
        (2, "Av1", "MaxCompressedFrameSize"),
    ] {
        let stream = Negotiated {
            codec,
            bitrate_kbps: 40_000,
            fps: 60,
            rate_millihz: 59_940,
            ..Default::default()
        };
        for text in ["", "stream_preset=balanced"] {
            let properties = amf_rate_control(&Config::parse(text).unwrap(), &stream).unwrap();
            assert_eq!(properties.len(), 1);
            assert_eq!(properties[0].name, format!("{prefix}{cap}"));
            assert_eq!(properties[0].value, Value::Integer(1_334_668));
            assert!(!properties[0].required);
        }
        let latency = amf_rate_control(
            &Config::parse("stream_preset=lowest_latency").unwrap(),
            &stream,
        )
        .unwrap();
        assert_eq!(latency.len(), 1);
        assert_eq!(latency[0].name, format!("{prefix}{cap}"));
        assert_eq!(latency[0].value, Value::Integer(667_334));
        assert!(!latency[0].required);
        assert!(
            amf_rate_control(&Config::parse("stream_preset=reference").unwrap(), &stream)
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn automatic_frame_caps_apply_only_to_the_balanced_preset() {
    for text in ["", "stream_preset=balanced"] {
        assert!(amf_frame_cap_automatic(&Config::parse(text).unwrap()));
    }
    for preset in ["lowest_latency", "reference"] {
        assert!(!amf_frame_cap_automatic(
            &Config::parse(&format!("stream_preset={preset}")).unwrap()
        ));
    }
}

#[test]
fn amf_split_frame_hint_follows_the_engine_count() {
    let request = |codec, instances, current| {
        amf_split_frame(codec, instances, current).map(|property| {
            assert!(!property.required);
            (property.name, property.value)
        })
    };
    let on = |name: &str| Some((name.to_owned(), Value::Boolean(true)));
    for (codec, name) in [
        (1, "HevcMultiHwInstanceEncode"),
        (2, "Av1MultiHwInstanceEncode"),
    ] {
        // Asks only where the driver left it off or cannot say.
        assert_eq!(request(codec, 2, Some(true)), None);
        assert_eq!(request(codec, 2, Some(false)), on(name));
        assert_eq!(request(codec, 2, None), on(name));
        for current in [Some(true), Some(false), None] {
            // One engine, as the RX 9070 XT's HEVC, or no readable cap.
            for instances in [-1, 0, 1] {
                assert_eq!(request(codec, instances, current), None);
            }
        }
    }
    // H.264 has no multi-instance property.
    assert_eq!(request(0, 2, None), None);
    assert_eq!(amf_multi_instance(0), None);
    assert_eq!(
        amf_multi_instance(1),
        Some(("HevcNumOfHwInstances", "HevcMultiHwInstanceEncode"))
    );
    assert_eq!(
        amf_multi_instance(2),
        Some(("Av1CapNumOfHwInstances", "Av1MultiHwInstanceEncode"))
    );
    // The encoder properties written for every stream never include it.
    for codec in 0..=2 {
        let stream = Negotiated {
            codec,
            ..Default::default()
        };
        assert!(
            !amf(&Config::default(), &stream)
                .unwrap()
                .iter()
                .any(|property| property.name.contains("MultiHwInstance"))
        );
    }
}
#[test]
fn imported_amd_and_nvidia_encoder_names_select_their_encoder_and_others_automatically() {
    for name in [
        "amdvce",
        "amdvce_experimental",
        "amdvce_ffmpeg",
        "amdvce_legacy",
        "amf",
    ] {
        let config = Config::parse(&format!("encoder={name}\n")).unwrap();
        assert_eq!(canonical_name(config.get("encoder", "auto")), "amf");
        assert_eq!(config.get("encoder", "auto"), name);
    }
    for name in ["nvenc", "nvenc_experimental", "nvenc_legacy"] {
        let config = Config::parse(&format!("encoder={name}\n")).unwrap();
        assert_eq!(canonical_name(config.get("encoder", "auto")), "nvenc");
        assert_eq!(config.get("encoder", "auto"), name);
    }
    for name in ["", "auto"] {
        assert_eq!(canonical_name(name), name);
    }
    for unusable in [
        "mediafoundation",
        "unknown",
        "pyrowave",
        "quicksync",
        "qsv",
        "software",
    ] {
        assert_eq!(canonical_name(unusable), "auto");
    }
}
#[test]
fn amf_quality_and_optimal_defaults_apply_per_codec() {
    let config = Config::parse("amd_quality=balanced\n").unwrap();
    let mut stream = Negotiated::default();
    let h264 = amf(&config, &stream).unwrap();
    assert!(
        h264.iter()
            .any(|p| p.name == "Usage" && p.value == Value::Integer(1))
    );
    assert!(
        h264.iter()
            .any(|p| p.name == "QualityPreset" && p.value == Value::Integer(0))
    );
    assert!(
        h264.iter()
            .any(|p| p.name == "EnablePreAnalysis" && p.value == Value::Boolean(false))
    );
    stream.codec = 2;
    let av1 = amf(&config, &stream).unwrap();
    assert!(
        av1.iter()
            .any(|p| p.name == "Av1Usage" && p.value == Value::Integer(2))
    );
    assert!(
        av1.iter()
            .any(|p| p.name == "Av1QualityPreset" && p.value == Value::Integer(70))
    );
    assert!(
        av1.iter()
            .any(|p| p.name == "Av1AQMode" && p.value == Value::Integer(1))
    );
    assert!(
        !h264.iter().any(|p| p.name == "LowLatencyInternal")
            && !av1.iter().any(|p| p.name == "Av1EncodingLatencyMode")
    );
    // Adaptive quantization defaults on for HEVC and AV1, off for H.264.
    for (codec, name, on) in [(0, "EnableVBAQ", false), (1, "HevcEnableVBAQ", true)] {
        stream.codec = codec;
        assert!(
            amf(&Config::default(), &stream)
                .unwrap()
                .iter()
                .any(|p| p.name == name && p.value == Value::Boolean(on))
        );
    }
    stream.codec = 2;
    assert!(
        amf(&Config::default(), &stream)
            .unwrap()
            .iter()
            .any(|p| p.name == "Av1AQMode" && p.value == Value::Integer(1))
    );
    let auto = amf(&Config::parse("amd_quality=auto\n").unwrap(), &stream).unwrap();
    assert!(!auto.iter().any(|p| p.name.ends_with("QualityPreset")));
}
#[test]
fn amf_rate_control_never_skips_a_frame_for_any_codec() {
    // A VRR client shows a skipped frame as a held picture. AV1 has its own
    // property for it (AMF_VIDEO_ENCODER_AV1_RATE_CONTROL_SKIP_FRAME); it is
    // optional so a driver without it keeps its default instead of failing.
    for (codec, name) in [
        (0, "RateControlSkipFrameEnable"),
        (1, "HevcRateControlSkipFrameEnable"),
        (2, "Av1RateControlSkipFrameEnable"),
    ] {
        let stream = Negotiated {
            codec,
            ..Default::default()
        };
        let skip: Vec<_> = amf(&Config::default(), &stream)
            .unwrap()
            .into_iter()
            .filter(|p| p.name.contains("RateControlSkipFrame"))
            .map(|p| (p.name, p.value, p.required))
            .collect();
        assert_eq!(
            skip,
            [(name.to_owned(), Value::Boolean(false), false)],
            "codec {codec}"
        );
    }
}
