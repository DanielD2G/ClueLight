use super::*;
#[test]
fn microphone_journal_keeps_playback_restoration_out_of_recording_roles() -> Result<()> {
    let _active = ACTIVE.lock().unwrap();
    let directory = tempfile::tempdir()?;
    assert!(!microphone_owns_recording(directory.path()));
    let journal = butterpollo_media_policy::audio_defaults::MicrophoneDefaults::new(
        std::array::from_fn(|_| Some("physical-mic".into())),
        "steam-mic".into(),
        None,
    );
    butterpollo_session::state::write_json(&microphone_path(directory.path()), &Some(&journal))?;
    assert!(microphone_owns_recording(directory.path()));
    assert_eq!(
        microphone_pending(directory.path())?.unwrap().before,
        journal.before
    );
    // A damaged journal must not authorize the older playback snapshot
    // to overwrite the microphone choices it can no longer read.
    std::fs::write(microphone_path(directory.path()), b"{")?;
    assert!(microphone_pending(directory.path()).is_err());
    assert!(microphone_owns_recording(directory.path()));
    std::fs::write(microphone_path(directory.path()), b"null")?;
    assert!(!microphone_owns_recording(directory.path()));
    Ok(())
}
#[test]
fn physical_audio_fallback_warns_only_when_a_virtual_route_was_expected() {
    assert!(
        virtual_sink_warning(false, false, false)
            .unwrap()
            .contains("Sound may play on the host")
    );
    for (host, capture, virtual_sink) in [
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        assert!(virtual_sink_warning(host, capture, virtual_sink).is_none());
    }
}

fn device_format(channels: u16, rate: u32, sample: Sample, mask: u32) -> Vec<u8> {
    let mut bytes = virtual_format(usize::from(channels), sample, false);
    let (bits, _) = sample.bits();
    // SAFETY: virtual_format returns a whole WAVEFORMATEXTENSIBLE; the access is unaligned.
    unsafe {
        let format = bytes.as_mut_ptr().cast::<WAVEFORMATEXTENSIBLE>();
        let mut value = std::ptr::read_unaligned(format);
        value.Format.nSamplesPerSec = rate;
        value.Format.nAvgBytesPerSec = rate * u32::from(channels) * u32::from(bits / 8);
        value.dwChannelMask = mask;
        std::ptr::write_unaligned(format, value);
    }
    bytes
}
#[test]
fn steam_microphone_playback_takes_the_recording_format() {
    // Steam's defaults: stereo 48 kHz float playback, mono 44.1 kHz float
    // recording, which the driver copies without converting (issue 56).
    let playback = device_format(2, 48000, Sample::Float32, 3);
    let recording = device_format(1, 44100, Sample::Float32, 4);
    assert_eq!(
        matching_playback_format(&playback, &recording),
        Some(recording.clone())
    );
    assert_eq!(describe_format(&playback), "2 ch 48000 Hz 32-bit float");
    assert_eq!(describe_format(&recording), "1 ch 44100 Hz 32-bit float");
    // Rate, channels or sample type alone differing is a mismatch too.
    for other in [
        device_format(1, 48000, Sample::Float32, 4),
        device_format(2, 44100, Sample::Float32, 3),
        device_format(1, 44100, Sample::Pcm32, 4),
        device_format(1, 44100, Sample::Pcm24In32, 4),
    ] {
        assert!(matching_playback_format(&other, &recording).is_some());
    }
    // The same samples with another speaker mask need no change.
    let same = device_format(1, 44100, Sample::Float32, 0);
    assert_eq!(matching_playback_format(&same, &recording), None);
    assert_eq!(matching_playback_format(&recording, &recording), None);
    assert_eq!(
        describe_format(&device_format(1, 44100, Sample::Pcm24In32, 4)),
        "1 ch 44100 Hz 24-in-32-bit PCM"
    );
}
#[test]
fn steam_microphone_never_adds_gain_to_a_client_voice() {
    // Its slider at 100% is +30 dB: the voice clipped into noise (issue 56).
    assert_eq!(unity_cap(30.0), Some(0.0));
    assert_eq!(unity_cap(1.5), Some(0.0));
    // Unity, within the endpoint's rounding, and any cut stay as they are.
    for level in [0.75, 0.0, -0.000_01, -12.0, -96.0] {
        assert_eq!(unity_cap(level), None, "{level}");
    }
}
#[test]
fn steam_microphone_formats_are_reported_and_a_kept_format_fails() {
    // The log names both sides whether or not the playback side changed
    // (issue 56: a user's log could not tell whether the match applied).
    let playback = device_format(2, 48000, Sample::Float32, 3);
    let recording = device_format(1, 44100, Sample::Pcm16, 4);
    let kept = MicrophoneFormats::new(&recording, &recording, &recording);
    assert!(!kept.changed());
    assert_eq!(kept.recording, "1 ch 44100 Hz 16-bit PCM");
    let set = MicrophoneFormats::new(&playback, &recording, &recording);
    assert!(set.changed());
    assert_eq!(
        (set.before.as_str(), set.after.as_str()),
        ("2 ch 48000 Hz 32-bit float", "1 ch 44100 Hz 16-bit PCM")
    );
    // Windows accepting the format but reading back the old one is an error.
    check_matched(&recording, &recording).unwrap();
    let error = check_matched(&playback, &recording)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("still 2 ch 48000 Hz 32-bit float")
            && error.contains("1 ch 44100 Hz 16-bit PCM"),
        "{error}"
    );
}
#[test]
fn streams_sharing_the_sink_get_the_most_channels_any_asked_for() {
    assert_eq!(shared_channels(&BTreeMap::new()), None);
    // A stereo phone and a 5.1 living-room PC on the same app: 5.1 for
    // both, whoever reopened capture last.
    let both = BTreeMap::from([(1, 2), (2, 6)]);
    assert_eq!(shared_channels(&both), Some(6));
    assert_eq!(shared_channels(&BTreeMap::from([(1, 2)])), Some(2));
}
#[test]
fn a_pending_restore_keeps_the_users_original_speakers() {
    let some = |id: &str| Some(id.to_owned());
    let current = [some("virtual"), some("virtual"), some("headset")];
    // Nothing pending: the current defaults are the originals.
    assert_eq!(originals(current.clone(), None, |_| false), current);
    // The last restore failed while the speakers were off: roles still on
    // the virtual sink keep the speakers; a role the user changed since
    // keeps the user's choice.
    let pending = Journal {
        before: [some("speakers"), some("speakers"), some("speakers")],
        applied: "virtual".into(),
        format: None,
        capture_before: Default::default(),
    };
    assert_eq!(
        originals(current.clone(), Some(&pending), |_| false),
        [some("speakers"), some("speakers"), some("headset")]
    );
    assert_eq!(
        originals(
            [
                some("virtual"),
                some("virtual"),
                some("microphone-speakers")
            ],
            Some(&Journal {
                before: [some("speakers"), some("speakers"), some("headset")],
                ..pending.clone()
            }),
            |id| id == "microphone-speakers",
        ),
        [some("speakers"), some("speakers"), some("headset")]
    );
    // A capture-only journal sets no defaults.
    let capture_only = Journal {
        applied: String::new(),
        ..pending
    };
    assert_eq!(
        originals(current.clone(), Some(&capture_only), |_| false),
        current
    );
}
#[test]
fn the_steam_microphone_is_found_by_its_adapter_not_the_speakers() {
    let endpoint = |name: &str, adapter: &str| Endpoint {
        id: name.into(),
        name: name.into(),
        description: "Speakers".into(),
        adapter: adapter.into(),
        default: false,
        virtual_sink: false,
    };
    let endpoints = [
        endpoint(
            "Speakers (Steam Streaming Speakers)",
            "Steam Streaming Speakers",
        ),
        endpoint(
            "Speakers (Steam Streaming Microphone)",
            "Steam Streaming Microphone",
        ),
    ];
    assert_eq!(
        steam_microphone(&endpoints).unwrap().id,
        "Speakers (Steam Streaming Microphone)"
    );
    assert!(steam_microphone(&endpoints[..1]).is_none());
}
#[test]
fn sinks_match_by_id_name_description_or_adapter() {
    let endpoint = |id: &str, name: &str, description: &str, adapter: &str| Endpoint {
        id: id.into(),
        name: name.into(),
        description: description.into(),
        adapter: adapter.into(),
        default: false,
        virtual_sink: false,
    };
    let endpoints = [
        endpoint("{a}", "Speakers (Realtek)", "Speakers", "Realtek(R) Audio"),
        endpoint(
            "{b}",
            "Speakers (Steam Streaming Speakers)",
            "Speakers",
            "Steam Streaming Speakers",
        ),
    ];
    let id = |name: &str| find(&endpoints, name).map(|e| e.id.as_str());
    assert_eq!(id("{B}"), Some("{b}"));
    assert_eq!(id("speakers (realtek)"), Some("{a}"));
    assert_eq!(id("Steam Streaming Speakers"), Some("{b}"));
    // A shared description picks the first endpoint, as Vibepollo does.
    assert_eq!(id("Speakers"), Some("{a}"));
    assert_eq!(id("Headphones"), None);
}
#[test]
fn virtual_speakers_preserve_valid_depth_and_offer_pcm_fallbacks() -> Result<()> {
    let formats = virtual_formats(2, 24)?;
    // SAFETY: `formats[0]` is a whole WAVEFORMATEXTENSIBLE from virtual_format, read unaligned.
    let first =
        unsafe { std::ptr::read_unaligned(formats[0].as_ptr().cast::<WAVEFORMATEXTENSIBLE>()) };
    let container_bits = first.Format.wBitsPerSample;
    let alignment = first.Format.nBlockAlign;
    assert_eq!(container_bits, 32);
    assert_eq!(valid_bits(&formats[0]), 24);
    assert_eq!(alignment, 8);
    let subformat = first.SubFormat;
    assert_eq!(
        subformat,
        GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71)
    );
    let formats = virtual_formats(2, 32)?;
    assert_eq!(formats.len(), 5);
    // SAFETY: `formats[1]` is a whole WAVEFORMATEXTENSIBLE from virtual_format, read unaligned.
    let pcm =
        unsafe { std::ptr::read_unaligned(formats[1].as_ptr().cast::<WAVEFORMATEXTENSIBLE>()) };
    let subformat = pcm.SubFormat;
    assert_eq!(
        subformat,
        GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71)
    );
    assert!(virtual_formats(4, 24).is_err());
    assert_eq!(virtual_formats(6, 16)?.len(), 10);
    assert_eq!(virtual_formats(8, 16)?.len(), 5);
    Ok(())
}
#[test]
fn policy_config_abi_and_surround_formats_match_windows_contract() {
    assert_eq!(
        std::mem::offset_of!(PolicyVtbl, default),
        13 * size_of::<usize>()
    );
    for (channels, mask) in [(2, 3), (6, 0x3f), (8, 0x63f), (12, 0x2d63f)] {
        let bytes = virtual_format(channels, Sample::Pcm24, false);
        // SAFETY: `bytes` is a whole WAVEFORMATEXTENSIBLE from virtual_format, read unaligned.
        let format =
            unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast::<WAVEFORMATEXTENSIBLE>()) };
        let actual_mask = format.dwChannelMask;
        let rate = format.Format.nAvgBytesPerSec;
        assert_eq!(actual_mask, mask);
        assert_eq!(rate, 48000 * channels as u32 * 3);
    }
}

struct FakeFormatPolicy {
    current: std::cell::RefCell<Vec<u8>>,
    max_channels: usize,
    set_calls: std::cell::RefCell<Vec<usize>>,
}

impl FakeFormatPolicy {
    fn new(initial: Vec<u8>, max_channels: usize) -> Self {
        Self {
            current: std::cell::RefCell::new(initial),
            max_channels,
            set_calls: std::cell::RefCell::new(Vec::new()),
        }
    }
}

impl FormatPolicy for FakeFormatPolicy {
    fn format(&self, _id: &str) -> Result<Vec<u8>> {
        Ok(self.current.borrow().clone())
    }
    fn set_format(&self, _id: &str, bytes: &[u8]) -> Result<()> {
        let ch = usize::from(sample_layout(bytes).0);
        self.set_calls.borrow_mut().push(ch);
        if ch > self.max_channels {
            bail!("{ch} channels rejected");
        }
        *self.current.borrow_mut() = bytes.to_vec();
        Ok(())
    }
}

#[test]
fn surround_fallback_drops_714_to_71_and_rechecks_cleanly() -> Result<()> {
    assert_eq!(fallback_channels(12)?, &[12, 8, 6]);
    assert_eq!(fallback_channels(8)?, &[8, 6]);
    assert_eq!(fallback_channels(6)?, &[6]);
    assert_eq!(fallback_channels(2)?, &[2]);
    let dir = tempfile::tempdir()?;
    let orig = virtual_format(2, Sample::Pcm16, false);
    let policy = FakeFormatPolicy::new(orig.clone(), 8);
    let mut journal = Journal {
        applied: "{virtual}".into(),
        ..Journal::default()
    };
    let applied = apply_virtual_format_with(
        &policy,
        "{virtual}",
        12,
        16,
        dir.path(),
        &mut journal,
        |_| Ok(()),
    )?;
    assert_eq!(applied, 8);
    assert_eq!(sample_layout(&policy.format("{virtual}")?).0, 8);
    let saved: Journal = serde_json::from_slice(&std::fs::read(path(dir.path()))?)?;
    assert_eq!(saved.format.as_ref().unwrap().before, orig);
    assert_eq!(
        saved.format.as_ref().unwrap().applied,
        policy.format("{virtual}")?
    );
    // Subsequent set_channels(12) from stream/audio.rs falls back to 8 cleanly
    // without disturbing the active 8ch format or corrupting the journal.
    let mut active = Some(Active {
        directory: dir.path().to_path_buf(),
        sink: "{virtual}".into(),
        virtual_sink: true,
        host_audio: false,
        requested_sink: String::new(),
        owns_journal: true,
        users: 1,
        channels: BTreeMap::from([(1, 8)]),
    });
    let calls_before = policy.set_calls.borrow().len();
    let applied = set_channels_with(&mut active, 1, "{virtual}", dir.path(), 12, &policy, |_| {
        Ok(())
    })?;
    // The caller learns the sink took less than it asked for.
    assert_eq!(applied, 8);
    // Only tried 12ch candidates, then recognized 8ch is already active and applied.
    assert!(
        policy.set_calls.borrow()[calls_before..]
            .iter()
            .all(|&ch| ch == 12)
    );
    assert_eq!(active.as_ref().unwrap().channels[&1], 8);
    let saved_after: Journal = serde_json::from_slice(&std::fs::read(path(dir.path()))?)?;
    assert_eq!(
        saved_after.format.as_ref().unwrap().applied,
        policy.format("{virtual}")?
    );
    Ok(())
}

#[test]
fn failed_surround_preserves_journal_format_and_shared_channels_for_teardown() -> Result<()> {
    let dir = tempfile::tempdir()?;
    // 1. Stereo-only sink refusing 8ch during acquire leaves journal.format None.
    let stereo_orig = virtual_format(2, Sample::Pcm16, false);
    let stereo_only = FakeFormatPolicy::new(stereo_orig.clone(), 2);
    let mut journal = Journal {
        applied: "{virtual}".into(),
        ..Journal::default()
    };
    assert!(
        apply_virtual_format_with(
            &stereo_only,
            "{virtual}",
            8,
            16,
            dir.path(),
            &mut journal,
            |_| Ok(()),
        )
        .is_err()
    );
    assert!(journal.format.is_none());
    let saved: Journal = serde_json::from_slice(&std::fs::read(path(dir.path()))?)?;
    assert!(saved.format.is_none());

    // 2. Previously applied 2ch format is preserved when a later set_channels(8) fails,
    // and shared.channels is NOT polluted with 8 so teardown restores `stereo_orig`.
    let applied_2ch = virtual_format(2, Sample::Pcm24In32, false);
    let policy = FakeFormatPolicy::new(applied_2ch.clone(), 2);
    let initial_journal = Journal {
        applied: "{virtual}".into(),
        format: Some(FormatChange {
            id: "{virtual}".into(),
            before: stereo_orig.clone(),
            applied: applied_2ch.clone(),
        }),
        ..Journal::default()
    };
    save(dir.path(), &initial_journal)?;
    let mut active = Some(Active {
        directory: dir.path().to_path_buf(),
        sink: "{virtual}".into(),
        virtual_sink: true,
        host_audio: false,
        requested_sink: String::new(),
        owns_journal: true,
        users: 1,
        channels: BTreeMap::from([(1, 2)]),
    });
    assert!(
        set_channels_with(&mut active, 1, "{virtual}", dir.path(), 8, &policy, |_| {
            Ok(())
        })
        .is_err()
    );
    // shared.channels stays 2 (not 8).
    assert_eq!(active.as_ref().unwrap().channels[&1], 2);
    // audio-recovery.json still records applied_2ch (matching current format), NOT a rejected 6ch/8ch format.
    let saved: Journal = serde_json::from_slice(&std::fs::read(path(dir.path()))?)?;
    let fmt = saved.format.unwrap();
    assert_eq!(fmt.before, stereo_orig);
    assert_eq!(fmt.applied, applied_2ch);
    assert_eq!(fmt.applied, policy.format("{virtual}")?);
    Ok(())
}

#[test]
fn saved_defaults_restore_attempts_every_playback_and_recording_role_despite_errors() {
    let saved = [
        [
            Some("spk-console".into()),
            Some("spk-media".into()),
            Some("spk-comms".into()),
        ],
        [
            Some("mic-console".into()),
            Some("mic-media".into()),
            Some("mic-comms".into()),
        ],
    ];
    let mut attempted = Vec::new();
    let err = restore_saved_defaults(
        &saved,
        |flow| {
            Ok(if flow == eRender {
                [
                    Some("steam-spk".into()),
                    Some("steam-spk".into()),
                    Some("steam-spk".into()),
                ]
            } else {
                [
                    Some("steam-mic".into()),
                    Some("mic-media".into()), // unchanged: must be skipped
                    Some("steam-mic".into()),
                ]
            })
        },
        |device, role| {
            attempted.push((device.to_string(), role));
            if device == "spk-console" {
                bail!("console speaker offline");
            }
            if device == "mic-console" {
                bail!("console mic offline");
            }
            Ok(())
        },
    )
    .unwrap_err();
    // First error is retained and returned.
    assert!(err.to_string().contains("console speaker offline"), "{err}");
    // All remaining playback AND recording roles were still attempted.
    assert_eq!(
        attempted,
        vec![
            ("spk-console".into(), eConsole),
            ("spk-media".into(), eMultimedia),
            ("spk-comms".into(), eCommunications),
            ("mic-console".into(), eConsole),
            ("mic-comms".into(), eCommunications),
        ]
    );
}

#[test]
fn set_channels_refuses_to_alter_unclaimed_sink_format() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let stereo_orig = virtual_format(2, Sample::Pcm16, false);
    let policy = FakeFormatPolicy::new(stereo_orig.clone(), 8);
    let initial_journal = Journal {
        applied: "{virtual}".into(),
        format: None,
        ..Journal::default()
    };
    save(dir.path(), &initial_journal)?;
    let mut active = Some(Active {
        directory: dir.path().to_path_buf(),
        sink: "{virtual}".into(),
        virtual_sink: true,
        host_audio: false,
        requested_sink: String::new(),
        owns_journal: true,
        users: 1,
        channels: BTreeMap::from([(1, 2)]),
    });
    let err = set_channels_with(&mut active, 1, "{virtual}", dir.path(), 8, &policy, |_| {
        Ok(())
    })
    .unwrap_err();
    assert!(err.to_string().contains("not claimed"), "{err}");
    assert!(policy.set_calls.borrow().is_empty());
    assert_eq!(policy.format("{virtual}")?, stereo_orig);
    let saved: Journal = serde_json::from_slice(&std::fs::read(path(dir.path()))?)?;
    assert!(saved.format.is_none());
    Ok(())
}

#[test]
fn capture_only_route_preserves_pending_recovery_journal_and_skips_restore_on_drop() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let pending = Journal {
        before: [
            Some("{speakers}".into()),
            Some("{speakers}".into()),
            Some("{headset}".into()),
        ],
        applied: "{virtual}".into(),
        format: Some(FormatChange {
            id: "{virtual}".into(),
            before: vec![1, 2],
            applied: vec![3, 4],
        }),
        capture_before: [Some("{mic}".into()), None, None],
    };
    save(dir.path(), &pending)?;
    let before_bytes = std::fs::read(path(dir.path()))?;

    let config = Config::parse("audio_sink={sink}\naudio_sink_capture_only=true\n")?;
    let endpoints = [Endpoint {
        id: "{sink}".into(),
        name: "Capture Sink".into(),
        description: "Capture Sink".into(),
        adapter: "Realtek".into(),
        default: false,
        virtual_sink: false,
    }];
    // Acquire under `capture_only`: must not overwrite `audio-recovery.json` and marks
    // `owns_journal = false`.
    let route = {
        let mut active = ACTIVE.lock().unwrap();
        let route = acquire_capture_only(&mut active, &config, dir.path(), false, 2, &endpoints)?;
        assert!(!active.as_ref().unwrap().owns_journal);
        route
    };
    assert!(route.capture_only);
    assert_eq!(std::fs::read(path(dir.path()))?, before_bytes);

    // Dropping the real Route must clear `ACTIVE` without restoring defaults or clearing
    // the pending crash-recovery journal.
    drop(route);
    assert!(ACTIVE.lock().unwrap().is_none());
    assert_eq!(std::fs::read(path(dir.path()))?, before_bytes);

    // Verify `release_active` directly: non-owner skips restore & mark_audio(false);
    // owner runs both once the last user leaves.
    let mut non_owner = Some(Active {
        directory: dir.path().into(),
        sink: "{sink}".into(),
        virtual_sink: false,
        host_audio: false,
        requested_sink: "{sink}".into(),
        owns_journal: false,
        users: 1,
        channels: BTreeMap::from([(1, 2)]),
    });
    let mut restored = 0usize;
    let mut marked = Vec::new();
    release_active(
        &mut non_owner,
        1,
        |_| {
            restored += 1;
            Ok(())
        },
        |on| {
            marked.push(on);
            Ok(())
        },
    );
    assert!(non_owner.is_none());
    assert_eq!(restored, 0);
    assert!(marked.is_empty());

    let mut owner = Some(Active {
        directory: dir.path().into(),
        sink: "{virtual}".into(),
        virtual_sink: true,
        host_audio: false,
        requested_sink: String::new(),
        owns_journal: true,
        users: 2,
        channels: BTreeMap::from([(1, 2), (2, 6)]),
    });
    release_active(&mut owner, 1, |_| unreachable!(), |_| unreachable!());
    assert_eq!(owner.as_ref().unwrap().users, 1);
    release_active(
        &mut owner,
        2,
        |_| {
            restored += 1;
            Ok(())
        },
        |on| {
            marked.push(on);
            Ok(())
        },
    );
    assert!(owner.is_none());
    assert_eq!(restored, 1);
    assert_eq!(marked, [false]);
    Ok(())
}

#[test]
fn physical_speaker_selection_excludes_host_owned_virtual_endpoints() {
    let ep = |id: &str, name: &str, adapter: &str, default: bool, virtual_sink: bool| Endpoint {
        id: id.into(),
        name: name.into(),
        description: "Speakers".into(),
        adapter: adapter.into(),
        default,
        virtual_sink,
    };
    let endpoints = [
        ep(
            "{steam}",
            "Speakers (Steam Streaming Speakers)",
            "Steam Streaming Speakers",
            true,
            true,
        ),
        ep(
            "{steam-mic}",
            "Speakers (Steam Streaming Microphone)",
            "Steam Streaming Microphone",
            false,
            false,
        ),
        ep("{realtek}", "Speakers (Realtek)", "Realtek", false, false),
    ];
    let before = [Some("{steam}".into()), Some("{realtek}".into()), None];
    assert_eq!(
        select_physical_speaker(&endpoints, &before).map(|e| e.id.as_str()),
        Some("{realtek}")
    );
    // Only virtual endpoints -> None.
    assert!(select_physical_speaker(&endpoints[..2], &before).is_none());
    // Headless fallback picks virtual sink when no console default exists.
    let headless = [ep(
        "{steam}",
        "Speakers (Steam Streaming Speakers)",
        "Steam Streaming Speakers",
        false,
        true,
    )];
    assert_eq!(
        select_fallback_default(&headless).map(|e| e.id.as_str()),
        Some("{steam}")
    );
}

#[test]
fn verify_active_sink_detects_vanished_virtual_sink_and_tracks_default_fallback() -> Result<()> {
    let ep = |id: &str, default: bool, virtual_sink: bool| Endpoint {
        id: id.into(),
        name: id.into(),
        description: "Speakers".into(),
        adapter: "Adapter".into(),
        default,
        virtual_sink,
    };
    let available = [ep("{phys}", true, false)];
    // Vanished virtual sink fails visibly instead of streaming silence forever.
    assert!(verify_active_sink(&available, "{virtual}", true, true, false).is_err());
    // Non-virtual auto-capture follows current active default.
    assert_eq!(
        verify_active_sink(&available, "{old-phys}", false, true, false)?,
        "{phys}"
    );
    // Present virtual sink stays selected.
    let with_virtual = [ep("{phys}", false, false), ep("{virtual}", true, true)];
    assert_eq!(
        verify_active_sink(&with_virtual, "{virtual}", true, true, false)?,
        "{virtual}"
    );
    Ok(())
}

#[test]
fn redirects_to_virtual_sink_requires_live_non_capture_only_distinct_virtual_sink() {
    let dir = Path::new("C:\\ProgramData\\Butterpollo\\config");
    let other_dir = Path::new("C:\\ProgramData\\Other\\config");
    let make = |directory: &Path, sink: &str, virtual_sink: bool, owns_journal: bool| Active {
        directory: directory.into(),
        sink: sink.into(),
        virtual_sink,
        host_audio: false,
        requested_sink: String::new(),
        owns_journal,
        users: 1,
        channels: BTreeMap::new(),
    };

    // No active route (e.g. audio_capture_mode = "game" or stream idle).
    assert!(!is_redirected_virtual_sink(None, dir, "{phys}"));
    // Physical playback route (hostAudio=1 or no virtual sink installed).
    assert!(!is_redirected_virtual_sink(
        Some(&make(dir, "{phys}", false, true)),
        dir,
        "{phys}"
    ));
    // Capture-only route never redirects Windows defaults away from physical speakers.
    assert!(!is_redirected_virtual_sink(
        Some(&make(dir, "{virtual}", true, false)),
        dir,
        "{phys}"
    ));
    // Virtual sink matching the target physical endpoint (case-insensitive) would feedback-loop.
    assert!(!is_redirected_virtual_sink(
        Some(&make(dir, "{PHYS}", true, true)),
        dir,
        "{phys}"
    ));
    // Different host config directory.
    assert!(!is_redirected_virtual_sink(
        Some(&make(other_dir, "{virtual}", true, true)),
        dir,
        "{phys}"
    ));
    // Live redirected virtual sink distinct from physical speakers.
    assert!(is_redirected_virtual_sink(
        Some(&make(dir, "{virtual}", true, true)),
        dir,
        "{phys}"
    ));
}

#[test]
fn select_acquire_sink_ignores_virtual_sink_when_host_audio_enabled() -> Result<()> {
    let ep = |id: &str, name: &str, default: bool, virtual_sink: bool| Endpoint {
        id: id.into(),
        name: name.into(),
        description: name.into(),
        adapter: "Adapter".into(),
        default,
        virtual_sink,
    };
    let endpoints = [
        ep("{phys}", "PC Speakers", true, false),
        ep("{avr}", "HDMI AVR", false, false),
        ep("{virt}", "Steam Streaming Speakers", false, true),
    ];

    let none: [Option<String>; 3] = Default::default();
    // Global virtual_sink set, host_audio = true, no audio_sink -> PC default speakers, managed_virtual = false.
    let cfg = Config::parse("virtual_sink = Steam Streaming Speakers\n")?;
    let (selected, _default, managed_virtual) =
        select_acquire_sink(&endpoints, &cfg, true, false, &none)?;
    assert_eq!(selected.id, "{phys}");
    assert!(!managed_virtual);

    // Global virtual_sink set + audio_sink set, host_audio = true -> audio_sink (PC AVR), managed_virtual = false.
    let cfg = Config::parse("virtual_sink = Steam Streaming Speakers\naudio_sink = HDMI AVR\n")?;
    let (selected, _default, managed_virtual) =
        select_acquire_sink(&endpoints, &cfg, true, false, &none)?;
    assert_eq!(selected.id, "{avr}");
    assert!(!managed_virtual);

    // Same config with host_audio = false -> virtual_sink, managed_virtual = true.
    let (selected, _default, managed_virtual) =
        select_acquire_sink(&endpoints, &cfg, false, false, &none)?;
    assert_eq!(selected.id, "{virt}");
    assert!(managed_virtual);

    // host_audio = true when Windows default was left on Steam Streaming Speakers ->
    // pick the saved pre-stream physical speaker (or any physical speaker), not the silent virtual sink.
    let stuck_endpoints = [
        ep("{phys}", "PC Speakers", false, false),
        ep("{avr}", "HDMI AVR", false, false),
        ep("{virt}", "Steam Streaming Speakers", true, true),
    ];
    let cfg = Config::parse("virtual_sink = Steam Streaming Speakers\n")?;
    let before = [Some("{avr}".into()), None, None];
    let (selected, _default, managed_virtual) =
        select_acquire_sink(&stuck_endpoints, &cfg, true, false, &before)?;
    assert_eq!(selected.id, "{avr}");
    assert!(!managed_virtual);

    let (selected, _default, managed_virtual) =
        select_acquire_sink(&stuck_endpoints, &cfg, true, false, &none)?;
    assert_eq!(selected.id, "{phys}");
    assert!(!managed_virtual);

    // host_audio = true also allows audio_sink_capture_only even when global virtual_sink is set.
    let capture_only_cfg = Config::parse(
        "virtual_sink = Steam Streaming Speakers\naudio_sink = HDMI AVR\naudio_sink_capture_only = true\n",
    )?;
    assert!(!desired_capture_only(&capture_only_cfg, false));
    assert!(desired_capture_only(&capture_only_cfg, true));
    Ok(())
}

#[test]
fn route_matches_request_detects_host_audio_and_sink_changes_for_resume() -> Result<()> {
    let dir = Path::new("C:\\ProgramData\\Butterpollo\\config");
    let virtual_route = Route {
        sink: "{virt}".into(),
        directory: dir.into(),
        keep_default: true,
        capture_only: false,
        virtual_sink: true,
        host_audio: false,
        requested_sink: "Steam Streaming Speakers".into(),
        id: DETACHED,
    };
    let same = Config::parse("virtual_sink = Steam Streaming Speakers\n")?;
    assert!(virtual_route.matches_request(&same, false));
    // Resuming on a device with play_audio_on_pc / host_audio = true does NOT match.
    assert!(!virtual_route.matches_request(&same, true));
    // Changing virtual_sink does NOT match.
    let other_virt = Config::parse("virtual_sink = VB-Cable\n")?;
    assert!(!virtual_route.matches_request(&other_virt, false));

    let host_route = Route {
        sink: "{phys}".into(),
        directory: dir.into(),
        keep_default: true,
        capture_only: false,
        virtual_sink: false,
        host_audio: true,
        requested_sink: String::new(),
        id: DETACHED,
    };
    assert!(host_route.matches_request(&same, true));
    assert!(!host_route.matches_request(&same, false));
    let with_audio_sink =
        Config::parse("virtual_sink = Steam Streaming Speakers\naudio_sink = HDMI AVR\n")?;
    assert!(!host_route.matches_request(&with_audio_sink, true));
    Ok(())
}

fn steam_endpoint(id: &str) -> Endpoint {
    Endpoint {
        id: id.into(),
        name: "Speakers".into(),
        description: "Steam Streaming Speakers".into(),
        adapter: "Steam Streaming Speakers".into(),
        default: true,
        virtual_sink: true,
    }
}

#[test]
fn a_futile_install_is_not_repeated_for_the_same_driver_only() {
    let profile = Path::new("C:/profile");
    let driver = SteamInf {
        len: 1,
        modified: None,
    };
    let newer = SteamInf {
        len: 2,
        modified: None,
    };
    assert!(steam_install_due(None, profile, Some(&driver)));
    let futile = SteamInstall::Futile {
        directory: profile.into(),
        inf: Some(driver.clone()),
    };
    assert!(!steam_install_due(Some(&futile), profile, Some(&driver)));
    // Another profile, a newer driver, or a driver that appeared since: installed.
    assert!(steam_install_due(
        Some(&futile),
        Path::new("C:/other"),
        Some(&driver)
    ));
    assert!(steam_install_due(Some(&futile), profile, Some(&newer)));
    assert!(steam_install_due(Some(&futile), profile, None));
    // An install already running is never started beside.
    let running = SteamInstall::Installing {
        directory: profile.into(),
        before: [None, None, None],
        inf: Some(driver.clone()),
    };
    assert!(!steam_install_due(Some(&running), profile, Some(&driver)));
}

#[test]
fn a_futile_install_runs_again_after_its_endpoint_appears() -> Result<()> {
    let directory = tempfile::tempdir()?;
    *STEAM_INSTALL.lock().unwrap() = None;
    let before = [None, None, None];
    let driver = SteamInf {
        len: 1,
        modified: None,
    };
    let mut installs = 0;
    let (_, installed) = steam_speakers_with(
        directory.path(),
        Some(&driver),
        &before,
        Vec::new(),
        |_| {
            installs += 1;
            true
        },
        || Ok(Vec::new()),
        Duration::ZERO,
        |_, _| true,
    )?;
    assert_eq!((installs, installed), (1, true));
    assert!(matches!(
        STEAM_INSTALL.lock().unwrap().as_ref(),
        Some(SteamInstall::Futile { .. })
    ));
    // No endpoint for the same driver: not installed again.
    let (_, installed) = steam_speakers_with(
        directory.path(),
        Some(&driver),
        &before,
        Vec::new(),
        |_| panic!("a futile install must not run again"),
        || unreachable!("nor wait for an endpoint"),
        Duration::ZERO,
        |_, _| true,
    )?;
    assert!(!installed);
    // Windows lists the endpoint: the futile record is dropped.
    let (_, installed) = steam_speakers_with(
        directory.path(),
        Some(&driver),
        &before,
        vec![steam_endpoint("{steam}")],
        |_| panic!("a listed endpoint needs no install"),
        || unreachable!("nor wait for one"),
        Duration::ZERO,
        |_, _| true,
    )?;
    assert!(!installed);
    assert!(STEAM_INSTALL.lock().unwrap().is_none());
    // Gone again: the driver is installed for again.
    let mut installs = 0;
    let (_, installed) = steam_speakers_with(
        directory.path(),
        Some(&driver),
        &before,
        Vec::new(),
        |_| {
            installs += 1;
            false
        },
        || Ok(Vec::new()),
        Duration::ZERO,
        |_, _| true,
    )?;
    assert_eq!((installs, installed), (1, false));
    Ok(())
}

#[test]
fn a_newer_steam_driver_is_installed_again() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let driver = SteamInf {
        len: 1,
        modified: None,
    };
    let newer = SteamInf {
        len: 2,
        modified: Some(std::time::SystemTime::UNIX_EPOCH),
    };
    *STEAM_INSTALL.lock().unwrap() = Some(SteamInstall::Futile {
        directory: directory.path().into(),
        inf: Some(driver.clone()),
    });
    let mut installs = 0;
    let (_, installed) = steam_speakers_with(
        directory.path(),
        Some(&newer),
        &[None, None, None],
        Vec::new(),
        |_| {
            installs += 1;
            false
        },
        || Ok(Vec::new()),
        Duration::ZERO,
        |_, _| true,
    )?;
    assert_eq!((installs, installed), (1, false));
    Ok(())
}

#[test]
fn a_launch_does_not_wait_for_a_running_install() -> Result<()> {
    let directory = tempfile::tempdir()?;
    *STEAM_INSTALL.lock().unwrap() = Some(SteamInstall::Installing {
        directory: directory.path().into(),
        before: [Some("speakers".into()), Some("speakers".into()), None],
        inf: None,
    });
    let began = std::time::Instant::now();
    let (_, installed) = steam_speakers_with(
        directory.path(),
        None,
        &[None, None, None],
        Vec::new(),
        |_| panic!("a launch must not install beside a running install"),
        || unreachable!("nor wait for its endpoint"),
        STEAM_ENDPOINT_WAIT,
        |_, _| true,
    )?;
    assert!(!installed);
    assert!(
        began.elapsed() < Duration::from_secs(1),
        "the launch waited"
    );
    // The running install is left alone.
    assert!(matches!(
        STEAM_INSTALL.lock().unwrap().as_ref(),
        Some(SteamInstall::Installing { .. })
    ));
    Ok(())
}

#[test]
fn an_install_that_could_not_put_the_defaults_back_is_retried_by_the_next_route() -> Result<()> {
    let directory = tempfile::tempdir()?;
    *STEAM_INSTALL.lock().unwrap() = None;
    let users = [
        Some("{physical}".to_owned()),
        Some("{physical}".to_owned()),
        None,
    ];
    let driver = SteamInf {
        len: 1,
        modified: None,
    };
    let mut installs = 0;
    let (_, installed) = steam_speakers_with(
        directory.path(),
        Some(&driver),
        &users,
        Vec::new(),
        |_| {
            installs += 1;
            true
        },
        || Ok(Vec::new()),
        Duration::ZERO,
        // The restore cannot put the moved defaults back now.
        |_, _| false,
    )?;
    assert_eq!((installs, installed), (1, true));
    assert!(matches!(
        STEAM_INSTALL.lock().unwrap().as_ref(),
        Some(SteamInstall::Unrestored { .. })
    ));
    // A route snapshot meanwhile still keeps the user's devices.
    let all = [steam_endpoint("{steam}")];
    let moved = [Some("{steam}".to_owned()), Some("{steam}".to_owned()), None];
    let left = STEAM_INSTALL.lock().unwrap().clone();
    assert_eq!(snapshot_defaults(moved, None, &all, left.as_ref()), users);
    // The next route puts them back from the install's own snapshot, and the
    // same driver is not installed again.
    let mut retried = None;
    let (_, installed) = steam_speakers_with(
        directory.path(),
        Some(&driver),
        &[None, None, None],
        Vec::new(),
        |_| panic!("the driver found no endpoint; it is not installed again"),
        || unreachable!("nor waited for"),
        Duration::ZERO,
        |before, _| {
            retried = Some(before.to_vec());
            true
        },
    )?;
    assert!(!installed);
    assert_eq!(retried.as_deref(), Some(&users[..]));
    assert!(matches!(
        STEAM_INSTALL.lock().unwrap().as_ref(),
        Some(SteamInstall::Futile { .. })
    ));
    Ok(())
}

#[test]
fn the_warm_up_skips_routes_that_never_install_speakers() -> Result<()> {
    // The default route streams system audio without playing it on the PC.
    assert!(wants_virtual_speakers(&Config::parse("")?));
    for off in [
        "play_audio_on_pc = true\n",
        "stream_audio = false\n",
        "audio_capture_mode = game\n",
        "audio_sink_capture_only = true\naudio_sink = HDMI TV\n",
    ] {
        assert!(!wants_virtual_speakers(&Config::parse(off)?), "{off}");
    }
    Ok(())
}

struct FakeDefaults {
    current: std::cell::RefCell<[Option<String>; 3]>,
    switches: std::cell::RefCell<Vec<(String, i32)>>,
    refuses: bool,
}

impl FakeDefaults {
    fn new(current: [Option<String>; 3]) -> Self {
        Self {
            current: std::cell::RefCell::new(current),
            switches: Default::default(),
            refuses: false,
        }
    }
    fn refusing(current: [Option<String>; 3]) -> Self {
        Self {
            refuses: true,
            ..Self::new(current)
        }
    }
}

impl Defaults for FakeDefaults {
    fn defaults(&self) -> Result<[Option<String>; 3]> {
        Ok(self.current.borrow().clone())
    }
    fn set_default(&self, id: &str, role: ERole) -> Result<()> {
        self.switches.borrow_mut().push((id.into(), role.0));
        if self.refuses {
            return Err(anyhow::anyhow!("Windows refused the default switch"));
        }
        let index = if role == eConsole {
            0
        } else if role == eMultimedia {
            1
        } else {
            2
        };
        self.current.borrow_mut()[index] = Some(id.into());
        Ok(())
    }
}

#[test]
fn an_install_that_moves_the_defaults_puts_the_users_back() -> Result<()> {
    let users = [
        Some("speakers".to_owned()),
        Some("speakers".to_owned()),
        Some("headset mic".to_owned()),
    ];
    let steam = |id: &str| id == "steam";
    // Installation moved console and multimedia to the Steam speakers.
    let audio = FakeDefaults::new([
        Some("steam".to_owned()),
        Some("steam".to_owned()),
        Some("headset mic".to_owned()),
    ]);
    assert!(restore_install_defaults(&users, &audio, steam)?);
    assert_eq!(audio.defaults()?, users);
    assert_eq!(audio.switches.borrow().len(), 2);
    // Nothing moved: no switch at all.
    let audio = FakeDefaults::new(users.clone());
    assert!(!restore_install_defaults(&users, &audio, steam)?);
    assert!(audio.switches.borrow().is_empty());
    // A stream or the user moved a role to another device meanwhile: theirs is
    // left alone.
    let audio = FakeDefaults::new([
        Some("TV".to_owned()),
        Some("TV".to_owned()),
        Some("headset mic".to_owned()),
    ]);
    assert!(!restore_install_defaults(&users, &audio, steam)?);
    assert!(audio.switches.borrow().is_empty());
    // Windows refuses: the caller keeps the snapshot and tries again later.
    let audio = FakeDefaults::refusing([
        Some("steam".to_owned()),
        Some("steam".to_owned()),
        Some("headset mic".to_owned()),
    ]);
    assert!(restore_install_defaults(&users, &audio, steam).is_err());
    Ok(())
}

#[test]
fn a_snapshot_taken_during_an_install_keeps_the_users_defaults() {
    let users = [
        Some("{physical}".to_owned()),
        Some("{physical}".to_owned()),
        None,
    ];
    let moved = [Some("{steam}".to_owned()), Some("{steam}".to_owned()), None];
    let running = SteamInstall::Installing {
        directory: "C:/profile".into(),
        before: users.clone(),
        inf: None,
    };
    let all = [steam_endpoint("{steam}")];
    // An install moved the console and multimedia roles to its endpoint before
    // putting the user's back: the stream must journal the user's device.
    assert_eq!(
        snapshot_defaults(moved.clone(), None, &all, Some(&running)),
        users
    );
    // Without the running install's snapshot the moved endpoint is host-owned and
    // the user's speaker would not be put back at all (issue: lost defaults).
    assert_eq!(
        snapshot_defaults(moved, None, &all, None),
        [None, None, None]
    );
}

#[test]
fn refresh_error_after_install_restores_or_preserves_unrestored_defaults() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let users = [
        Some("{physical}".to_owned()),
        Some("{physical}".to_owned()),
        None,
    ];
    let driver = SteamInf {
        len: 3,
        modified: None,
    };

    // Case 1: restore fails after refresh() errors -> `before` is preserved in `Unrestored`.
    *STEAM_INSTALL.lock().unwrap() = None;
    let mut restored_calls = 0;
    let err = steam_speakers_with(
        directory.path(),
        Some(&driver),
        &users,
        Vec::new(),
        |_| true,
        || bail!("endpoint enumeration failed"),
        Duration::ZERO,
        |before, _| {
            restored_calls += 1;
            assert_eq!(before, &users);
            false
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("endpoint enumeration failed"));
    assert_eq!(restored_calls, 1);
    assert_eq!(
        *STEAM_INSTALL.lock().unwrap(),
        Some(SteamInstall::Unrestored {
            directory: directory.path().into(),
            before: users.clone(),
            inf: Some(driver.clone()),
            appeared: true,
        })
    );

    // Case 2: restore succeeds after refresh() errors -> state is abandoned cleanly.
    *STEAM_INSTALL.lock().unwrap() = None;
    let mut restored_calls = 0;
    let err = steam_speakers_with(
        directory.path(),
        Some(&driver),
        &users,
        Vec::new(),
        |_| true,
        || bail!("endpoint enumeration failed"),
        Duration::ZERO,
        |before, _| {
            restored_calls += 1;
            assert_eq!(before, &users);
            true
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("endpoint enumeration failed"));
    assert_eq!(restored_calls, 1);
    assert!(STEAM_INSTALL.lock().unwrap().is_none());
    Ok(())
}

#[test]
fn concurrent_unrestored_retry_does_not_clobber_active_installing_state() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let users = [Some("{physical}".to_owned()), None, None];
    let driver = SteamInf {
        len: 4,
        modified: None,
    };
    *STEAM_INSTALL.lock().unwrap() = Some(SteamInstall::Unrestored {
        directory: directory.path().into(),
        before: users.clone(),
        inf: Some(driver.clone()),
        appeared: false,
    });
    let concurrent = SteamInstall::Installing {
        directory: directory.path().into(),
        before: [Some("{other}".to_owned()), None, None],
        inf: Some(driver.clone()),
    };
    let concurrent_expected = concurrent.clone();
    let (_, installed) = steam_speakers_with(
        directory.path(),
        Some(&driver),
        &users,
        Vec::new(),
        |_| panic!("must not install while another thread is Installing"),
        || unreachable!(),
        Duration::ZERO,
        |_, _| {
            // Simulate another thread transitioning STEAM_INSTALL to Installing
            // while our unrestored retry was restoring defaults.
            *STEAM_INSTALL.lock().unwrap() = Some(concurrent.clone());
            true
        },
    )?;
    assert!(!installed);
    assert_eq!(
        *STEAM_INSTALL.lock().unwrap(),
        Some(concurrent_expected),
        "retried Unrestored must not overwrite a concurrent Installing state"
    );
    *STEAM_INSTALL.lock().unwrap() = None;
    Ok(())
}

#[test]
fn restore_if_idle_skips_when_stream_is_active_and_runs_when_idle() {
    let idle: Mutex<Option<Active>> = Mutex::new(None);
    let mut ran = false;
    assert!(restore_if_idle(&idle, || {
        ran = true;
        true
    }));
    assert!(ran);

    let active = Mutex::new(Some(Active {
        directory: PathBuf::from("C:/profile"),
        sink: "{steam}".into(),
        virtual_sink: true,
        host_audio: false,
        requested_sink: String::new(),
        owns_journal: true,
        users: 1,
        channels: BTreeMap::new(),
    }));
    let mut ran = false;
    assert!(!restore_if_idle(&active, || {
        ran = true;
        true
    }));
    assert!(
        !ran,
        "warm-up must not revert defaults while a stream is active"
    );

    // Also skips when the mutex is currently held by another thread.
    let _held = idle.lock().unwrap();
    let mut ran = false;
    assert!(!restore_if_idle(&idle, || {
        ran = true;
        true
    }));
    assert!(!ran);
}

struct FakeRestoreBackend {
    playback: Mutex<[Option<String>; 3]>,
    capture: Mutex<[Option<String>; 3]>,
    /// Endpoints that silently ignore SetDefaultEndpoint (return Ok(()) while
    /// leaving defaults unchanged, as Windows does for unplugged HDMI TVs).
    unplugged: Mutex<Vec<String>>,
}

impl RestoreBackend for FakeRestoreBackend {
    fn defaults_for(&self, flow: EDataFlow) -> Result<[Option<String>; 3]> {
        Ok(if flow == eRender {
            self.playback.lock().unwrap().clone()
        } else {
            self.capture.lock().unwrap().clone()
        })
    }
    fn set_default(&self, id: &str, role: ERole) -> Result<()> {
        if self.unplugged.lock().unwrap().iter().any(|u| u == id) {
            return Ok(());
        }
        let index = ROLES.iter().position(|r| *r == role).unwrap();
        let mut playback = self.playback.lock().unwrap();
        playback[index] = Some(id.to_owned());
        Ok(())
    }
    fn format(&self, _id: &str) -> Result<Vec<u8>> {
        Ok(Vec::new())
    }
    fn set_format(&self, _id: &str, _format: &[u8]) -> Result<()> {
        Ok(())
    }
}

#[test]
fn restore_keeps_journal_when_windows_ignores_set_default_for_unplugged_device() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let all = vec![
        Endpoint {
            id: "{hdmi-tv}".into(),
            name: "LG TV (AMD HDMI)".into(),
            description: "LG TV".into(),
            adapter: "AMD High Definition Audio".into(),
            default: false,
            virtual_sink: false,
        },
        Endpoint {
            id: "{steam}".into(),
            name: "Speakers (Steam Streaming Speakers)".into(),
            description: "Speakers".into(),
            adapter: "Steam Streaming Speakers".into(),
            default: true,
            virtual_sink: true,
        },
        Endpoint {
            id: "{headset}".into(),
            name: "Headphones (USB)".into(),
            description: "Headphones".into(),
            adapter: "USB Audio".into(),
            default: false,
            virtual_sink: false,
        },
    ];
    let journal = Journal {
        before: [
            Some("{hdmi-tv}".into()),
            Some("{hdmi-tv}".into()),
            Some("{headset}".into()),
        ],
        applied: "{steam}".into(),
        format: None,
        capture_before: Default::default(),
    };
    save(dir.path(), &journal)?;

    let backend = FakeRestoreBackend {
        playback: Mutex::new([
            Some("{steam}".into()),
            Some("{steam}".into()),
            Some("{steam}".into()),
        ]),
        capture: Mutex::new(Default::default()),
        unplugged: Mutex::new(vec!["{hdmi-tv}".into()]),
    };

    // First attempt while HDMI TV is powered off: Communications restores to USB
    // Headset, Console/Multimedia silently stay on Steam Streaming Speakers.
    // restore_with must fail and keep the journal pending!
    let err = restore_with(dir.path(), &all, false, &backend).unwrap_err();
    assert!(
        err.to_string().contains("kept the host audio endpoint"),
        "{err:#}"
    );
    assert!(
        has_pending_playback(dir.path()),
        "journal must remain pending until unplugged HDMI TV restores"
    );
    assert_eq!(
        *backend.playback.lock().unwrap(),
        [
            Some("{steam}".into()),
            Some("{steam}".into()),
            Some("{headset}".into()),
        ]
    );

    // TV turns back on -> retry restores Console/Multimedia and clears journal.
    backend.unplugged.lock().unwrap().clear();
    restore_with(dir.path(), &all, false, &backend)?;
    assert!(!has_pending_playback(dir.path()));
    assert_eq!(
        *backend.playback.lock().unwrap(),
        [
            Some("{hdmi-tv}".into()),
            Some("{hdmi-tv}".into()),
            Some("{headset}".into()),
        ]
    );
    Ok(())
}

#[test]
fn restore_does_not_call_set_default_for_an_absent_target() -> Result<()> {
    // The saved device is powered off, so it is not among the active endpoints at all.
    // Restore must not call SetDefaultEndpoint for it: Windows fires default-change
    // notifications for the attempt, and the watcher would retry on every debounce
    // forever, spamming device changes (#259). The journal stays pending instead.
    let dir = tempfile::tempdir()?;
    let steam = Endpoint {
        id: "{steam}".into(),
        name: "Speakers (Steam Streaming Speakers)".into(),
        description: "Speakers".into(),
        adapter: "Steam Streaming Speakers".into(),
        default: true,
        virtual_sink: true,
    };
    let headset = Endpoint {
        id: "{headset}".into(),
        name: "Headphones (USB)".into(),
        description: "Headphones".into(),
        adapter: "USB Audio".into(),
        default: false,
        virtual_sink: false,
    };
    let all = vec![steam.clone(), headset.clone()];
    let journal = Journal {
        before: [
            Some("{hdmi-tv}".into()),
            Some("{hdmi-tv}".into()),
            Some("{headset}".into()),
        ],
        applied: "{steam}".into(),
        format: None,
        capture_before: Default::default(),
    };
    save(dir.path(), &journal)?;
    let backend = FakeRestoreBackend {
        playback: Mutex::new([
            Some("{steam}".into()),
            Some("{steam}".into()),
            Some("{steam}".into()),
        ]),
        capture: Mutex::new(Default::default()),
        unplugged: Mutex::new(vec![]),
    };

    let err = restore_with(dir.path(), &all, false, &backend).unwrap_err();
    assert!(
        err.to_string().contains("still waiting for its device"),
        "{err:#}"
    );
    assert!(
        has_pending_playback(dir.path()),
        "journal stays pending while the device is absent"
    );
    // The present headset role restored; the absent TV roles were never set (the fake
    // would have applied them, which is exactly the call that must not happen).
    assert_eq!(
        *backend.playback.lock().unwrap(),
        [
            Some("{steam}".into()),
            Some("{steam}".into()),
            Some("{headset}".into()),
        ]
    );

    // The TV returns: the retry restores everything and clears the journal.
    let mut all = all;
    all.push(Endpoint {
        id: "{hdmi-tv}".into(),
        name: "LG TV (AMD HDMI)".into(),
        description: "LG TV".into(),
        adapter: "AMD High Definition Audio".into(),
        default: false,
        virtual_sink: false,
    });
    restore_with(dir.path(), &all, false, &backend)?;
    assert!(!has_pending_playback(dir.path()));
    assert_eq!(
        *backend.playback.lock().unwrap(),
        [
            Some("{hdmi-tv}".into()),
            Some("{hdmi-tv}".into()),
            Some("{headset}".into()),
        ]
    );
    Ok(())
}

#[test]
fn restore_attempts_targets_when_enumeration_came_back_empty() -> Result<()> {
    // An empty endpoint list is a failed enumeration, not proof the saved
    // device is absent: the restore must still be attempted instead of
    // blocking on a device that may well be there.
    let dir = tempfile::tempdir()?;
    let journal = Journal {
        before: [
            Some("{hdmi-tv}".into()),
            Some("{hdmi-tv}".into()),
            Some("{headset}".into()),
        ],
        applied: "{steam}".into(),
        format: None,
        capture_before: Default::default(),
    };
    save(dir.path(), &journal)?;
    let backend = FakeRestoreBackend {
        playback: Mutex::new([
            Some("{steam}".into()),
            Some("{steam}".into()),
            Some("{steam}".into()),
        ]),
        capture: Mutex::new(Default::default()),
        unplugged: Mutex::new(vec![]),
    };

    restore_with(dir.path(), &[], false, &backend)?;
    assert!(!has_pending_playback(dir.path()));
    assert_eq!(
        *backend.playback.lock().unwrap(),
        [
            Some("{hdmi-tv}".into()),
            Some("{hdmi-tv}".into()),
            Some("{headset}".into()),
        ]
    );
    Ok(())
}

#[test]
fn restore_clears_journal_without_hijacking_when_user_manually_picks_another_speaker() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let all = vec![
        Endpoint {
            id: "{hdmi-tv}".into(),
            name: "LG TV".into(),
            description: "LG TV".into(),
            adapter: "HDMI".into(),
            default: false,
            virtual_sink: false,
        },
        Endpoint {
            id: "{steam}".into(),
            name: "Speakers (Steam Streaming Speakers)".into(),
            description: "Speakers".into(),
            adapter: "Steam Streaming Speakers".into(),
            default: false,
            virtual_sink: true,
        },
        Endpoint {
            id: "{headphones}".into(),
            name: "Headphones".into(),
            description: "Headphones".into(),
            adapter: "USB".into(),
            default: true,
            virtual_sink: false,
        },
    ];
    let journal = Journal {
        before: std::array::from_fn(|_| Some("{hdmi-tv}".into())),
        applied: "{steam}".into(),
        format: None,
        capture_before: Default::default(),
    };
    save(dir.path(), &journal)?;

    // User manually switched all roles away from Steam Streaming Speakers to Headphones.
    let backend = FakeRestoreBackend {
        playback: Mutex::new(std::array::from_fn(|_| Some("{headphones}".into()))),
        capture: Mutex::new(Default::default()),
        unplugged: Mutex::new(Vec::new()),
    };

    restore_with(dir.path(), &all, false, &backend)?;
    assert!(
        !has_pending_playback(dir.path()),
        "journal must clear once user chose a non-host device so TV turning on later never hijacks it"
    );
    assert_eq!(
        *backend.playback.lock().unwrap(),
        std::array::from_fn(|_| Some("{headphones}".into()))
    );
    Ok(())
}

#[test]
fn restore_microphone_keeps_journal_when_windows_ignores_set_default() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let journal = butterpollo_media_policy::audio_defaults::MicrophoneDefaults::new(
        std::array::from_fn(|_| Some("{usb-mic}".into())),
        "{steam-mic}".into(),
        None,
    );
    butterpollo_session::state::write_json(&microphone_path(dir.path()), &Some(&journal))?;

    let current = Mutex::new(std::array::from_fn(|_| Some("{steam-mic}".into())));
    let unplugged = Mutex::new(true);

    // Unplugged USB mic: SetDefaultEndpoint returns Ok(()) but Windows keeps Steam Mic.
    let err = restore_microphone_with(
        dir.path(),
        || Ok(current.lock().unwrap().clone()),
        |id, role| {
            if !*unplugged.lock().unwrap() {
                let index = ROLES.iter().position(|r| *r == role).unwrap();
                current.lock().unwrap()[index] = Some(id.to_owned());
            }
            Ok(())
        },
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("restoring the previous microphone"),
        "{err:#}"
    );
    assert!(microphone_pending(dir.path())?.is_some());

    // USB mic reconnects -> retry restores and clears journal.
    *unplugged.lock().unwrap() = false;
    restore_microphone_with(
        dir.path(),
        || Ok(current.lock().unwrap().clone()),
        |id, role| {
            let index = ROLES.iter().position(|r| *r == role).unwrap();
            current.lock().unwrap()[index] = Some(id.to_owned());
            Ok(())
        },
    )?;
    assert!(microphone_pending(dir.path())?.is_none());
    assert_eq!(
        *current.lock().unwrap(),
        std::array::from_fn(|_| Some("{usb-mic}".into()))
    );
    Ok(())
}

struct FormatTrackingRestoreBackend {
    playback: Mutex<[Option<String>; 3]>,
    capture: Mutex<[Option<String>; 3]>,
    missing: Mutex<Vec<String>>,
    unplugged: Mutex<Vec<String>>,
    current_format: Mutex<Vec<u8>>,
    fail_set_format: Mutex<bool>,
    format_reads: std::sync::atomic::AtomicUsize,
    set_format_calls: Mutex<Vec<(String, Vec<u8>)>>,
}

impl RestoreBackend for FormatTrackingRestoreBackend {
    fn defaults_for(&self, flow: EDataFlow) -> Result<[Option<String>; 3]> {
        Ok(if flow == eRender {
            self.playback.lock().unwrap().clone()
        } else {
            self.capture.lock().unwrap().clone()
        })
    }
    fn set_default(&self, id: &str, role: ERole) -> Result<()> {
        if self.missing.lock().unwrap().iter().any(|m| m == id) {
            bail!("Element not found. (0x80070490)");
        }
        if self.unplugged.lock().unwrap().iter().any(|u| u == id) {
            return Ok(());
        }
        let index = ROLES.iter().position(|r| *r == role).unwrap();
        self.playback.lock().unwrap()[index] = Some(id.to_owned());
        Ok(())
    }
    fn format(&self, _id: &str) -> Result<Vec<u8>> {
        self.format_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(self.current_format.lock().unwrap().clone())
    }
    fn set_format(&self, id: &str, format: &[u8]) -> Result<()> {
        self.set_format_calls
            .lock()
            .unwrap()
            .push((id.to_owned(), format.to_vec()));
        if *self.fail_set_format.lock().unwrap() {
            bail!("format switch rejected");
        }
        *self.current_format.lock().unwrap() = format.to_vec();
        Ok(())
    }
}

fn user_sink_endpoint(id: &str) -> Endpoint {
    Endpoint {
        id: id.into(),
        name: "VB-Audio Virtual Cable".into(),
        description: "CABLE Input".into(),
        adapter: "VB-Audio Virtual Cable".into(),
        default: false,
        virtual_sink: false,
    }
}

#[test]
fn restore_skips_noop_format_and_clears_journal_format_on_partial_failure() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let all = vec![
        Endpoint {
            id: "{usb-headset}".into(),
            name: "Headset (USB)".into(),
            description: "Headset".into(),
            adapter: "USB Audio".into(),
            default: false,
            virtual_sink: false,
        },
        user_sink_endpoint("{vb-cable}"),
    ];
    let stereo_48k = virtual_format(2, Sample::Pcm24In32, false);
    let journal = Journal {
        before: std::array::from_fn(|_| Some("{usb-headset}".into())),
        applied: "{vb-cable}".into(),
        format: Some(FormatChange {
            id: "{vb-cable}".into(),
            before: stereo_48k.clone(),
            applied: stereo_48k.clone(),
        }),
        capture_before: Default::default(),
    };
    save(dir.path(), &journal)?;

    let backend = FormatTrackingRestoreBackend {
        playback: Mutex::new(std::array::from_fn(|_| Some("{vb-cable}".into()))),
        capture: Mutex::new(Default::default()),
        missing: Mutex::new(vec!["{usb-headset}".into()]),
        unplugged: Mutex::new(Vec::new()),
        current_format: Mutex::new(stereo_48k),
        fail_set_format: Mutex::new(false),
        format_reads: std::sync::atomic::AtomicUsize::new(0),
        set_format_calls: Mutex::new(Vec::new()),
    };

    // Attempt 1: default restore fails with Element not found, but format is
    // already equal to `before` (before == applied) -> must skip `set_format`
    // and persist `journal.format = None` so retries never poke the endpoint.
    let err = restore_with(dir.path(), &all, false, &backend).unwrap_err();
    assert!(
        err.to_string()
            .contains("restoring the previous audio endpoint")
    );
    assert!(
        backend.set_format_calls.lock().unwrap().is_empty(),
        "no-op format restore must not call set_format"
    );
    assert_eq!(
        backend
            .format_reads
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    let persisted: Journal = serde_json::from_slice(&std::fs::read(path(dir.path()))?)?;
    assert!(
        persisted.format.is_none(),
        "journal.format must be cleared on disk even when default restore fails"
    );
    assert_eq!(persisted.applied, "{vb-cable}");
    assert_eq!(persisted.before, journal.before);

    // Attempt 2: journal.format is already None -> does not even query format.
    assert!(restore_with(dir.path(), &all, false, &backend).is_err());
    assert!(backend.set_format_calls.lock().unwrap().is_empty());
    assert_eq!(
        backend
            .format_reads
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    // USB headset returns -> restores defaults and clears journal completely.
    backend.missing.lock().unwrap().clear();
    restore_with(dir.path(), &all, false, &backend)?;
    assert!(!has_pending_playback(dir.path()));
    assert!(backend.set_format_calls.lock().unwrap().is_empty());
    Ok(())
}

#[test]
fn restore_persists_cleared_format_after_successful_set_format_and_keeps_on_set_format_error()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let all = vec![
        Endpoint {
            id: "{hdmi-tv}".into(),
            name: "LG TV".into(),
            description: "LG TV".into(),
            adapter: "AMD HDMI".into(),
            default: true,
            virtual_sink: false,
        },
        user_sink_endpoint("{vb-cable}"),
        Endpoint {
            id: "{steam-mic}".into(),
            name: "Microphone (Steam Streaming Microphone)".into(),
            description: "Microphone".into(),
            adapter: "Steam Streaming Microphone".into(),
            default: false,
            virtual_sink: false,
        },
        Endpoint {
            id: "{usb-mic}".into(),
            name: "USB Mic".into(),
            description: "Microphone".into(),
            adapter: "USB Audio".into(),
            default: false,
            virtual_sink: false,
        },
    ];
    let stereo = virtual_format(2, Sample::Pcm16, false);
    let surround = virtual_format(6, Sample::Float32, false);
    let journal = Journal {
        before: std::array::from_fn(|_| Some("{hdmi-tv}".into())),
        applied: "{vb-cable}".into(),
        format: Some(FormatChange {
            id: "{vb-cable}".into(),
            before: stereo.clone(),
            applied: surround.clone(),
        }),
        capture_before: std::array::from_fn(|_| Some("{usb-mic}".into())),
    };
    save(dir.path(), &journal)?;

    // Playback defaults have already left `{vb-cable}`, while recording default
    // `{usb-mic}` is missing so restore still fails partially.
    let backend = FormatTrackingRestoreBackend {
        playback: Mutex::new(std::array::from_fn(|_| Some("{hdmi-tv}".into()))),
        capture: Mutex::new(std::array::from_fn(|_| Some("{steam-mic}".into()))),
        missing: Mutex::new(vec!["{usb-mic}".into()]),
        unplugged: Mutex::new(Vec::new()),
        current_format: Mutex::new(surround),
        fail_set_format: Mutex::new(true),
        format_reads: std::sync::atomic::AtomicUsize::new(0),
        set_format_calls: Mutex::new(Vec::new()),
    };

    // Attempt 1: set_format itself fails -> journal.format stays pending for retry.
    assert!(restore_with(dir.path(), &all, false, &backend).is_err());
    assert_eq!(backend.set_format_calls.lock().unwrap().len(), 1);
    let persisted: Journal = serde_json::from_slice(&std::fs::read(path(dir.path()))?)?;
    assert!(
        persisted.format.is_some(),
        "failed set_format must keep journal.format pending"
    );

    // Attempt 2: set_format succeeds while recording default is still missing ->
    // format is restored once and cleared on disk so later retries never touch it.
    *backend.fail_set_format.lock().unwrap() = false;
    assert!(restore_with(dir.path(), &all, false, &backend).is_err());
    assert_eq!(backend.set_format_calls.lock().unwrap().len(), 2);
    assert_eq!(*backend.current_format.lock().unwrap(), stereo);
    let persisted: Journal = serde_json::from_slice(&std::fs::read(path(dir.path()))?)?;
    assert!(
        persisted.format.is_none(),
        "succeeded set_format must clear journal.format on disk despite partial failure"
    );

    // Attempt 3: still missing recording device -> set_format is NOT called again.
    assert!(restore_with(dir.path(), &all, false, &backend).is_err());
    assert_eq!(backend.set_format_calls.lock().unwrap().len(), 2);
    Ok(())
}

#[test]
fn restore_retains_mix_format_on_host_owned_virtual_sink_to_avoid_teardown_stall() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let all = vec![
        Endpoint {
            id: "{hdmi-tv}".into(),
            name: "LG TV".into(),
            description: "LG TV".into(),
            adapter: "AMD HDMI".into(),
            default: false,
            virtual_sink: false,
        },
        steam_endpoint("{steam}"),
    ];
    let stereo_44k = {
        let mut bytes = virtual_format(2, Sample::Pcm16, false);
        bytes[4..8].copy_from_slice(&44_100u32.to_le_bytes());
        bytes
    };
    let surround_48k = virtual_format(6, Sample::Float32, false);
    let journal = Journal {
        before: std::array::from_fn(|_| Some("{hdmi-tv}".into())),
        applied: "{steam}".into(),
        format: Some(FormatChange {
            id: "{steam}".into(),
            before: stereo_44k,
            applied: surround_48k.clone(),
        }),
        capture_before: Default::default(),
    };
    save(dir.path(), &journal)?;

    let backend = FormatTrackingRestoreBackend {
        playback: Mutex::new(std::array::from_fn(|_| Some("{steam}".into()))),
        capture: Mutex::new(Default::default()),
        missing: Mutex::new(Vec::new()),
        unplugged: Mutex::new(Vec::new()),
        current_format: Mutex::new(surround_48k.clone()),
        fail_set_format: Mutex::new(false),
        format_reads: std::sync::atomic::AtomicUsize::new(0),
        set_format_calls: Mutex::new(Vec::new()),
    };

    // Restoring defaults back to HDMI TV must leave Steam Streaming Speakers in
    // its 48 kHz format with zero `format()` / `set_format()` calls and clear the journal.
    restore_with(dir.path(), &all, false, &backend)?;
    assert!(backend.set_format_calls.lock().unwrap().is_empty());
    assert_eq!(
        backend
            .format_reads
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    assert_eq!(*backend.current_format.lock().unwrap(), surround_48k);
    assert!(!has_pending_playback(dir.path()));

    // Next stream launch sees the retained 48 kHz format and hits the <1 ms fast path.
    assert!(is_usable_virtual_format(&surround_48k, 6));
    Ok(())
}

#[test]
fn pre_display_snapshot_preserves_hdmi_default_when_exclusive_display_falls_back_to_steam() {
    let all = vec![
        Endpoint {
            id: "{hdmi-lg}".into(),
            name: "LG ULTRAGEAR+".into(),
            description: "LG ULTRAGEAR+".into(),
            adapter: "NVIDIA High Definition Audio".into(),
            default: false,
            virtual_sink: false,
        },
        Endpoint {
            id: "{dualsense}".into(),
            name: "Wireless Controller".into(),
            description: "DualSense".into(),
            adapter: "USB Audio".into(),
            default: false,
            virtual_sink: false,
        },
        steam_endpoint("{steam}"),
    ];
    // Before display preparation, HDMI monitor was default on all 3 roles.
    let pre = snapshot_defaults(
        [
            Some("{hdmi-lg}".into()),
            Some("{hdmi-lg}".into()),
            Some("{hdmi-lg}".into()),
        ],
        None,
        &all,
        None,
    );
    // Exclusive virtual display turned off the HDMI monitor, so Windows fell
    // Console + Multimedia back to Steam Streaming Speakers and Communications
    // to another device before Route::acquire ran (#217). `snapshot_defaults`
    // alone would copy the surviving non-host role (`{dualsense}`) across all
    // roles, or leave all three empty when every role fell back to Steam.
    let after_display = snapshot_defaults(
        [
            Some("{steam}".into()),
            Some("{steam}".into()),
            Some("{dualsense}".into()),
        ],
        None,
        &all,
        None,
    );
    assert_eq!(
        after_display,
        [
            Some("{dualsense}".into()),
            Some("{dualsense}".into()),
            Some("{dualsense}".into()),
        ]
    );
    let after_all_steam = snapshot_defaults(
        [
            Some("{steam}".into()),
            Some("{steam}".into()),
            Some("{steam}".into()),
        ],
        None,
        &all,
        None,
    );
    assert_eq!(after_all_steam, [None, None, None]);

    let merged = prefer_pre_display(after_display, Some(&pre));
    assert_eq!(
        merged,
        [
            Some("{hdmi-lg}".into()),
            Some("{hdmi-lg}".into()),
            Some("{hdmi-lg}".into()),
        ]
    );
    assert_eq!(
        prefer_pre_display(after_all_steam, Some(&pre)),
        [
            Some("{hdmi-lg}".into()),
            Some("{hdmi-lg}".into()),
            Some("{hdmi-lg}".into()),
        ]
    );

    // Roles that were empty before display preparation still keep current non-host defaults.
    let partial_pre = [Some("{hdmi-lg}".into()), None, None];
    let merged_partial =
        prefer_pre_display([None, Some("{dualsense}".into()), None], Some(&partial_pre));
    assert_eq!(
        merged_partial,
        [Some("{hdmi-lg}".into()), Some("{dualsense}".into()), None]
    );
}

#[test]
fn apply_virtual_format_skips_set_format_when_already_matching_48khz_and_preserves_journal()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let stereo_orig = virtual_format(2, Sample::Pcm16, false);
    let surround_6ch = virtual_format(6, Sample::Float32, false);

    // 1. Reconnect with pending journaled `before` format while virtual sink is
    // already 6-ch 48 kHz float: zero `set_format` calls, zero `mark_audio`
    // calls, and `before` stays `stereo_orig`.
    let policy = FakeFormatPolicy::new(surround_6ch.clone(), 6);
    let mut journal = Journal {
        applied: "{steam}".into(),
        format: Some(FormatChange {
            id: "{steam}".into(),
            before: stereo_orig.clone(),
            applied: surround_6ch.clone(),
        }),
        ..Journal::default()
    };
    let marked = std::sync::atomic::AtomicUsize::new(0);
    let applied =
        apply_virtual_format_with(&policy, "{steam}", 6, 24, dir.path(), &mut journal, |_| {
            marked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        })?;
    assert_eq!(applied, 6);
    assert!(
        policy.set_calls.borrow().is_empty(),
        "already 6-ch 48 kHz sink must make zero set_format calls"
    );
    assert_eq!(marked.load(std::sync::atomic::Ordering::SeqCst), 0);
    let fmt = journal.format.as_ref().unwrap();
    assert_eq!(fmt.id, "{steam}");
    assert_eq!(fmt.before, stereo_orig);
    assert_eq!(fmt.applied, surround_6ch);

    // 2. Fresh acquire (no prior journal.format) when virtual sink is already
    // 6-ch 48 kHz PCM: zero `set_format` calls, and journal records
    // `before == applied == current` so later `set_channels` works while
    // teardown skips `set_format`.
    let surround_pcm = virtual_format(6, Sample::Pcm24In32, true);
    let policy_pcm = FakeFormatPolicy::new(surround_pcm.clone(), 8);
    let mut fresh_journal = Journal {
        applied: "{steam}".into(),
        format: None,
        ..Journal::default()
    };
    let applied = apply_virtual_format_with(
        &policy_pcm,
        "{steam}",
        6,
        16,
        dir.path(),
        &mut fresh_journal,
        |_| {
            marked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        },
    )?;
    assert_eq!(applied, 6);
    assert!(policy_pcm.set_calls.borrow().is_empty());
    assert_eq!(marked.load(std::sync::atomic::Ordering::SeqCst), 0);
    let fresh_fmt = fresh_journal.format.as_ref().unwrap();
    assert_eq!(fresh_fmt.before, surround_pcm);
    assert_eq!(fresh_fmt.applied, surround_pcm);

    // 3. Non-48 kHz 6-ch format (e.g. 44.1 kHz) or non-PCM/float subformat
    // is NOT accepted as-is and MUST call `set_format`.
    let surround_44k = device_format(6, 44_100, Sample::Float32, 0x3f);
    assert!(!is_usable_virtual_format(&surround_44k, 6));
    assert!(is_usable_virtual_format(&surround_6ch, 6));
    assert!(!is_usable_virtual_format(&surround_6ch, 8));
    let mut unknown_subformat = surround_6ch.clone();
    // Corrupt SubFormat GUID to a non-PCM/non-IEEE-float subtype.
    let subformat_offset = std::mem::offset_of!(WAVEFORMATEXTENSIBLE, SubFormat);
    unknown_subformat[subformat_offset] = 0x99;
    assert!(!is_usable_virtual_format(&unknown_subformat, 6));

    let policy_44k = FakeFormatPolicy::new(surround_44k.clone(), 6);
    let mut journal_44k = Journal {
        applied: "{steam}".into(),
        ..Journal::default()
    };
    let applied = apply_virtual_format_with(
        &policy_44k,
        "{steam}",
        6,
        32,
        dir.path(),
        &mut journal_44k,
        |_| Ok(()),
    )?;
    assert_eq!(applied, 6);
    assert_eq!(policy_44k.set_calls.borrow().as_slice(), &[6]);
    assert_eq!(journal_44k.format.as_ref().unwrap().before, surround_44k);
    assert_eq!(sample_layout(&policy_44k.format("{steam}")?).1, 48_000);
    Ok(())
}

#[test]
fn restore_defers_format_change_while_non_virtual_sink_remains_active_default() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let all = vec![
        Endpoint {
            id: "{hdmi-tv}".into(),
            name: "LG TV".into(),
            description: "LG TV".into(),
            adapter: "AMD HDMI".into(),
            default: false,
            virtual_sink: false,
        },
        Endpoint {
            id: "{headset}".into(),
            name: "USB Headset".into(),
            description: "Headset".into(),
            adapter: "USB Audio".into(),
            default: false,
            virtual_sink: false,
        },
        user_sink_endpoint("{vb-cable}"),
    ];
    let stereo = virtual_format(2, Sample::Pcm16, false);
    let surround = virtual_format(6, Sample::Float32, false);
    let journal = Journal {
        before: [
            Some("{hdmi-tv}".into()),
            Some("{hdmi-tv}".into()),
            Some("{headset}".into()),
        ],
        applied: "{vb-cable}".into(),
        format: Some(FormatChange {
            id: "{vb-cable}".into(),
            before: stereo.clone(),
            applied: surround.clone(),
        }),
        capture_before: Default::default(),
    };
    save(dir.path(), &journal)?;

    // Attempt 1: HDMI TV is unplugged (Windows silently keeps Console/Multimedia
    // on `{vb-cable}` while Communications restores to `{headset}`). Because `{vb-cable}`
    // is still an active default playback role, `set_format` MUST NOT be called
    // and `journal.format` MUST stay pending on disk (#226).
    let backend = FormatTrackingRestoreBackend {
        playback: Mutex::new(std::array::from_fn(|_| Some("{vb-cable}".into()))),
        capture: Mutex::new(Default::default()),
        missing: Mutex::new(Vec::new()),
        unplugged: Mutex::new(vec!["{hdmi-tv}".into()]),
        current_format: Mutex::new(surround.clone()),
        fail_set_format: Mutex::new(false),
        format_reads: std::sync::atomic::AtomicUsize::new(0),
        set_format_calls: Mutex::new(Vec::new()),
    };

    let err = restore_with(dir.path(), &all, false, &backend).unwrap_err();
    assert!(
        err.to_string().contains("kept the host audio endpoint"),
        "{err:#}"
    );
    assert!(
        backend.set_format_calls.lock().unwrap().is_empty(),
        "must not call set_format while format.id is still an active default"
    );
    assert_eq!(*backend.current_format.lock().unwrap(), surround);
    let persisted: Journal = serde_json::from_slice(&std::fs::read(path(dir.path()))?)?;
    assert!(
        persisted.format.is_some(),
        "journal.format must remain pending until defaults leave format.id"
    );
    assert_eq!(persisted.format.as_ref().unwrap().before, stereo);

    // Attempt 2: HDMI TV returns and all playback roles leave `{vb-cable}` ->
    // `set_format` restores stereo once and the journal clears completely.
    backend.unplugged.lock().unwrap().clear();
    restore_with(dir.path(), &all, false, &backend)?;
    assert_eq!(
        *backend.set_format_calls.lock().unwrap(),
        vec![("{vb-cable}".to_owned(), stereo.clone())]
    );
    assert_eq!(*backend.current_format.lock().unwrap(), stereo);
    assert!(!has_pending_playback(dir.path()));

    // Edge case 1: no saved physical defaults (`before` empty, e.g. headless PC or
    // custom virtual sink that was already default) -> no playback default restore failed,
    // so format restore runs immediately and the journal clears instead of leaking forever.
    let headless_journal = Journal {
        before: Default::default(),
        applied: "{vb-cable}".into(),
        format: Some(FormatChange {
            id: "{vb-cable}".into(),
            before: stereo.clone(),
            applied: surround.clone(),
        }),
        capture_before: Default::default(),
    };
    save(dir.path(), &headless_journal)?;
    *backend.playback.lock().unwrap() = std::array::from_fn(|_| Some("{vb-cable}".into()));
    *backend.current_format.lock().unwrap() = surround.clone();
    backend.set_format_calls.lock().unwrap().clear();

    restore_with(dir.path(), &all, false, &backend)?;
    assert_eq!(
        *backend.set_format_calls.lock().unwrap(),
        vec![("{vb-cable}".to_owned(), stereo.clone())]
    );
    assert_eq!(*backend.current_format.lock().unwrap(), stereo);
    assert!(!has_pending_playback(dir.path()));

    // Edge case 2: Console/Multimedia restore cleanly while Communications had no prior
    // default (`None`) -> Communications stays on `{vb-cable}`, no playback restore failed,
    // so format restore completes and the journal clears cleanly.
    let partial_journal = Journal {
        before: [Some("{hdmi-tv}".into()), Some("{hdmi-tv}".into()), None],
        applied: "{vb-cable}".into(),
        format: Some(FormatChange {
            id: "{vb-cable}".into(),
            before: stereo.clone(),
            applied: surround.clone(),
        }),
        capture_before: Default::default(),
    };
    save(dir.path(), &partial_journal)?;
    *backend.playback.lock().unwrap() = std::array::from_fn(|_| Some("{vb-cable}".into()));
    *backend.current_format.lock().unwrap() = surround.clone();
    backend.set_format_calls.lock().unwrap().clear();

    restore_with(dir.path(), &all, false, &backend)?;
    assert_eq!(
        *backend.set_format_calls.lock().unwrap(),
        vec![("{vb-cable}".to_owned(), stereo.clone())]
    );
    assert_eq!(*backend.current_format.lock().unwrap(), stereo);
    assert!(!has_pending_playback(dir.path()));
    Ok(())
}

#[test]
fn apply_acquire_defaults_skips_redundant_set_default_calls_while_saving_journal() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let journal = Journal {
        before: std::array::from_fn(|_| Some("{hdmi-tv}".into())),
        applied: "{steam}".into(),
        format: None,
        capture_before: Default::default(),
    };

    // 1. All 3 roles already on `{steam}` (reconnect with pending journal):
    // zero `set_default` calls, journal saved, audio recovery hook armed (#226).
    let all_steam = std::array::from_fn(|_| Some("{steam}".into()));
    let mut switches = Vec::new();
    let mut marked = Vec::new();
    apply_acquire_defaults(
        dir.path(),
        "{steam}",
        &all_steam,
        &journal,
        |id, role| {
            switches.push((id.to_owned(), role));
            Ok(())
        },
        |on| {
            marked.push(on);
            Ok(())
        },
    )?;
    assert!(
        switches.is_empty(),
        "all 3 roles already on selected sink must make zero set_default calls"
    );
    assert_eq!(marked, [true]);
    let saved: Journal = serde_json::from_slice(&std::fs::read(path(dir.path()))?)?;
    assert_eq!(saved.before, journal.before);
    assert_eq!(saved.applied, "{steam}");

    // 2. Console + Multimedia already on `{steam}`, Communications on `{headset}`:
    // only switches Communications.
    let partial = [
        Some("{steam}".into()),
        Some("{STEAM}".into()),
        Some("{headset}".into()),
    ];
    switches.clear();
    marked.clear();
    apply_acquire_defaults(
        dir.path(),
        "{steam}",
        &partial,
        &journal,
        |id, role| {
            switches.push((id.to_owned(), role));
            Ok(())
        },
        |on| {
            marked.push(on);
            Ok(())
        },
    )?;
    assert_eq!(switches, vec![("{steam}".to_owned(), eCommunications)]);
    assert_eq!(marked, [true]);

    // 3. No role differs from `selected_id` and `before` matches `selected_id`
    // (e.g. host audio already on physical speakers): skips both hook and switches.
    let phys_journal = Journal {
        before: std::array::from_fn(|_| Some("{hdmi-tv}".into())),
        applied: "{hdmi-tv}".into(),
        format: None,
        capture_before: Default::default(),
    };
    let all_phys = std::array::from_fn(|_| Some("{hdmi-tv}".into()));
    switches.clear();
    marked.clear();
    apply_acquire_defaults(
        dir.path(),
        "{hdmi-tv}",
        &all_phys,
        &phys_journal,
        |id, role| {
            switches.push((id.to_owned(), role));
            Ok(())
        },
        |on| {
            marked.push(on);
            Ok(())
        },
    )?;
    assert!(switches.is_empty());
    assert!(marked.is_empty());
    Ok(())
}
