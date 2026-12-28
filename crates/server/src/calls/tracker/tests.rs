use sdrmm_device::DeviceRegistry;
use sdrmm_wire::{ChannelParams, ChannelSettings, Squelch, VoiceCall};

use super::*;
use crate::calls::bindings::NodeNames;

const MS: usize = 48;

fn framed(node: &str) -> Bindings {
    framed_keeping(node, true)
}

fn framed_keeping(node: &str, keep_audio: bool) -> Bindings {
    HashMap::from([(
        (1, 2),
        vec![CallBinding {
            node: node.to_owned(),
            device_set: 1,
            channel: 2,
            gate: CallGate::Frames,
            keep_audio,
            fx: None,
        }],
    )])
}

/// A node that keeps its clips, with its Audio FX chain on.
fn shaping(node: &str) -> Bindings {
    HashMap::from([(
        (1, 2),
        vec![CallBinding {
            node: node.to_owned(),
            device_set: 1,
            channel: 2,
            gate: CallGate::Frames,
            keep_audio: true,
            fx: Some(node.to_owned()),
        }],
    )])
}

fn raw(device_set: u32, channel: u32) -> AudioRoute {
    AudioRoute {
        from: AudioFrom::Channel {
            device_set,
            channel,
        },
        fx: None,
    }
}

fn through(device_set: u32, channel: u32, node: &str) -> AudioRoute {
    AudioRoute {
        fx: Some(node.to_owned()),
        ..raw(device_set, channel)
    }
}

fn record(kind: DvFrameKind, slot: u8) -> DecodedRecord {
    DecodedRecord {
        origin: Some(sdrmm_wire::EventOrigin {
            node: "dmr".to_owned(),
            transmission: 0,
        }),
        sinks: Vec::new(),
        callsign: None,
        device_set: 1,
        channel: 2,
        at: "2026-08-14T10:00:00Z".to_owned(),
        freq_hz: 451_125_000.0,
        event: DecoderEvent::of(&DvFrame {
            kind,
            slot: Some(slot),
            color_code: Some(3),
            source: Some(1001),
            destination: Some(91),
            group_call: Some(true),
            encrypted: Some(false),
            ..DvFrame::new("DMR", kind)
        }),
        view: None,
    }
}

fn samples(frames: usize) -> PcmBlock {
    PcmBlock {
        start_frame: 0,
        channels: 1,
        slot: None,
        payload: PcmPayload::Samples(vec![0.25; frames].into()),
    }
}

fn silence(frames: usize) -> PcmBlock {
    PcmBlock {
        start_frame: 0,
        channels: 1,
        slot: None,
        payload: PcmPayload::Silence(frames),
    }
}

fn completed(decoded: &mut tokio::sync::broadcast::Receiver<DecodedRecord>) -> Vec<VoiceCall> {
    std::iter::from_fn(|| decoded.try_recv().ok())
        .filter_map(|record| record.event.read::<VoiceCall>())
        .collect()
}

struct Analog {
    engine: Arc<Engine>,
    tracker: Tracker,
    calls: Arc<Calls>,
    device_set: u32,
    channel: u32,
}

fn analog() -> Analog {
    let mut registry = DeviceRegistry::new();
    registry.register(1, Box::new(sdrmm_device_virtual::VirtualDriver::new()));
    let engine = Engine::with_registry(registry, None);
    let device_set = engine
        .create_device_set("virtual:band")
        .expect("open the virtual radio");
    let channel = engine
        .add_channel(
            device_set,
            0,
            ChannelSettings {
                frequency_hz: 144_100_000.0,
                squelch: Squelch::Manual { level_db: -80.0 },
                params: ChannelParams::default_for("am").expect("am"),
                blanker: Default::default(),
                if_filter: Default::default(),
            },
        )
        .expect("add channel");
    let calls = Arc::new(Calls::default());
    let mut tracker = Tracker::new(calls.clone(), Arc::downgrade(&engine));
    tracker.rebind(HashMap::from([(
        (device_set, channel),
        vec![CallBinding {
            node: "am".to_owned(),
            device_set,
            channel,
            gate: CallGate::Squelch,
            keep_audio: true,
            fx: None,
        }],
    )]));
    Analog {
        engine,
        tracker,
        calls,
        device_set,
        channel,
    }
}

impl Analog {
    fn feed(&mut self, block: &PcmBlock) {
        self.tracker.pcm(&raw(self.device_set, self.channel), block);
    }
}

#[test]
fn a_conventional_transmission_completes_one_call() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let mut decoded = engine.subscribe_decoded();
    let calls = Arc::new(Calls::default());
    let mut tracker = Tracker::new(calls.clone(), Arc::downgrade(&engine));
    tracker.rebind(framed("dmr"));
    for kind in [
        DvFrameKind::Header,
        DvFrameKind::Voice,
        DvFrameKind::Terminator,
    ] {
        tracker.record(&record(kind, 1));
    }

    assert_eq!(tracker.active(), 0, "the terminator closes the call");
    let announced = completed(&mut decoded);
    assert_eq!(announced.len(), 1);
    assert_eq!(announced[0].node, "dmr");
    assert_eq!(announced[0].mode, "DMR");
    assert_eq!(calls.list().len(), 1);
}

#[test]
fn a_call_to_a_named_talkgroup_carries_its_name() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let mut decoded = engine.subscribe_decoded();
    let mut tracker = Tracker::new(Arc::new(Calls::default()), Arc::downgrade(&engine));
    tracker.rebind(framed("dmr"));
    tracker.rename(HashMap::from([(
        "dmr".to_owned(),
        NodeNames {
            talkgroups: sdrmm_wire::TrunkTalkgroups {
                names: vec![sdrmm_wire::TalkgroupName {
                    id: 91,
                    name: "Fire Dispatch".to_owned(),
                }],
                ..sdrmm_wire::TrunkTalkgroups::default()
            },
            ..NodeNames::default()
        },
    )]));
    tracker.record(&record(DvFrameKind::Header, 1));
    tracker.record(&record(DvFrameKind::Voice, 1));
    tracker.record(&record(DvFrameKind::Terminator, 1));

    let announced = completed(&mut decoded);
    assert_eq!(
        announced[0].talkgroup_name.as_deref(),
        Some("Fire Dispatch")
    );
}

#[test]
fn a_call_from_a_named_radio_carries_its_name() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let mut decoded = engine.subscribe_decoded();
    let mut tracker = Tracker::new(Arc::new(Calls::default()), Arc::downgrade(&engine));
    tracker.rebind(framed("dmr"));
    tracker.rename(HashMap::from([(
        "dmr".to_owned(),
        NodeNames {
            radios: vec![sdrmm_wire::RadioName {
                id: 1001,
                name: "Truck 7".to_owned(),
            }],
            ..NodeNames::default()
        },
    )]));
    tracker.record(&record(DvFrameKind::Header, 1));
    tracker.record(&record(DvFrameKind::Voice, 1));
    tracker.record(&record(DvFrameKind::Terminator, 1));

    let announced = completed(&mut decoded);
    assert_eq!(announced[0].source_name.as_deref(), Some("Truck 7"));
    assert_eq!(
        announced[0].destination_name, None,
        "a group call, not a radio"
    );
}

#[test]
fn the_two_slots_of_one_channel_are_two_calls() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let mut tracker = Tracker::new(Arc::new(Calls::default()), Arc::downgrade(&engine));
    tracker.rebind(framed("dmr"));
    for slot in [1, 2] {
        tracker.record(&record(DvFrameKind::Header, slot));
    }
    assert_eq!(tracker.active(), 2, "the slots merged into one call");
}

fn on_slot(slot: u8, block: PcmBlock) -> PcmBlock {
    PcmBlock {
        slot: Some(slot),
        ..block
    }
}

#[test]
fn each_slots_call_keeps_only_its_own_audio() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let calls = Arc::new(Calls::default());
    let mut tracker = Tracker::new(calls.clone(), Arc::downgrade(&engine));
    tracker.rebind(framed("dmr"));
    for slot in [1, 2] {
        tracker.record(&record(DvFrameKind::Header, slot));
    }
    tracker.pcm(&raw(1, 2), &on_slot(1, samples(300 * MS)));
    tracker.pcm(&raw(1, 2), &silence(100 * MS));
    for slot in [1, 2] {
        tracker.record(&record(DvFrameKind::Terminator, slot));
    }

    let listed = calls.list();
    let call = |slot| {
        listed
            .iter()
            .find(|call| call.slot == Some(slot))
            .expect("the slot's call")
    };
    assert!(calls.audio(call(1).id).is_some());
    assert_eq!(call(1).audio_error, None);
    assert!(calls.audio(call(2).id).is_none());
    assert_eq!(call(2).audio_error.as_deref(), Some(COVERED));
}

#[test]
fn only_its_own_slots_audio_keeps_a_call_from_ending() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    for (heard, kept) in [(1, 1), (2, 0)] {
        let mut tracker = Tracker::new(Arc::new(Calls::default()), Arc::downgrade(&engine));
        tracker.rebind(framed("dmr"));
        tracker.record(&record(DvFrameKind::Header, 1));
        for call in tracker.active.values_mut() {
            call.last_activity = Instant::now()
                .checked_sub(IDLE_TIMEOUT)
                .expect("up for a second");
        }
        tracker.pcm(&raw(1, 2), &on_slot(heard, samples(20 * MS)));
        tracker.expire_idle();
        assert_eq!(tracker.active(), kept, "slot {heard} heard");
    }
}

#[test]
fn a_call_heard_after_the_other_slot_keeps_its_place_in_time() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let calls = Arc::new(Calls::default());
    let mut tracker = Tracker::new(calls.clone(), Arc::downgrade(&engine));
    tracker.rebind(framed("dmr"));
    tracker.record(&record(DvFrameKind::Header, 2));
    tracker.pcm(&raw(1, 2), &on_slot(1, samples(300 * MS)));
    tracker.pcm(&raw(1, 2), &on_slot(2, samples(300 * MS)));
    tracker.record(&record(DvFrameKind::Terminator, 2));

    let listed = calls.list();
    assert_eq!(listed[0].audio_error.as_deref(), Some(COVERED));
    let audio = calls.audio(listed[0].id).expect("audio");
    let (before, after) = audio[44..].split_at(2 * 2_300);
    assert!(before.iter().all(|&byte| byte == 0));
    assert!(after.iter().any(|&byte| byte != 0));
}

#[test]
fn the_tail_of_the_call_before_is_no_loss() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let calls = Arc::new(Calls::default());
    let mut tracker = Tracker::new(calls.clone(), Arc::downgrade(&engine));
    tracker.rebind(framed("dmr"));
    tracker.record(&record(DvFrameKind::Header, 2));
    tracker.pcm(&raw(1, 2), &on_slot(1, samples(20 * MS)));
    tracker.pcm(&raw(1, 2), &on_slot(2, samples(300 * MS)));
    tracker.record(&record(DvFrameKind::Terminator, 2));

    assert_eq!(calls.list()[0].audio_error, None);
}

#[test]
fn a_framed_call_keeps_its_audio() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let calls = Arc::new(Calls::default());
    let mut tracker = Tracker::new(calls.clone(), Arc::downgrade(&engine));
    tracker.rebind(framed("dmr"));
    tracker.record(&record(DvFrameKind::Header, 1));
    tracker.pcm(&raw(1, 2), &samples(100 * MS));
    tracker.record(&record(DvFrameKind::Terminator, 1));

    let listed = calls.list();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].destination, Some(91));
    let audio = calls.audio(listed[0].id).expect("audio");
    assert!(audio.len() > 44 && audio.len() <= 44 + 800 * 2);
}

#[test]
fn a_kept_clip_says_how_much_of_it_is_voice() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let calls = Arc::new(Calls::default());
    let mut tracker = Tracker::new(calls.clone(), Arc::downgrade(&engine));
    tracker.rebind(framed("dmr"));
    tracker.record(&record(DvFrameKind::Header, 1));
    tracker.pcm(&raw(1, 2), &samples(2_000 * MS));
    tracker.record(&record(DvFrameKind::Terminator, 1));

    let listed = calls.list();
    assert_eq!(
        listed[0].voice_ms,
        Some(0),
        "a clip of one steady level is nobody talking"
    );
}

#[test]
fn a_call_without_its_audio_wire_keeps_no_clip_and_hears_no_audio() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let calls = Arc::new(Calls::default());
    let mut tracker = Tracker::new(calls.clone(), Arc::downgrade(&engine));
    tracker.rebind(framed_keeping("dmr", false));
    assert!(tracker.sources().is_empty(), "no audio wire, no PCM tap");
    tracker.record(&record(DvFrameKind::Header, 1));
    tracker.pcm(&raw(1, 2), &samples(100 * MS));
    tracker.record(&record(DvFrameKind::Terminator, 1));

    let listed = calls.list();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].audio.is_none());
    assert!(calls.audio(listed[0].id).is_none());
}

#[test]
fn the_clip_of_a_node_with_its_chain_on_is_the_audio_that_passed_it() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let calls = Arc::new(Calls::default());
    let mut tracker = Tracker::new(calls.clone(), Arc::downgrade(&engine));
    tracker.rebind(shaping("dmr"));
    assert_eq!(tracker.sources(), HashSet::from([through(1, 2, "dmr")]));

    tracker.record(&record(DvFrameKind::Header, 1));
    tracker.pcm(&raw(1, 2), &samples(100 * MS));
    tracker.pcm(&through(1, 2, "dmr"), &samples(100 * MS));
    tracker.record(&record(DvFrameKind::Terminator, 1));

    let listed = calls.list();
    assert_eq!(listed.len(), 1);
    let clip = calls.audio(listed[0].id).expect("the shaped audio is kept");
    assert_eq!(
        clip.len(),
        44 + 100 * MS / DECIMATION * 2,
        "one block, once"
    );
}

#[test]
fn frames_of_another_node_on_the_same_channel_start_no_call() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let mut tracker = Tracker::new(Arc::new(Calls::default()), Arc::downgrade(&engine));
    tracker.rebind(framed("trunk"));

    tracker.record(&record(DvFrameKind::Header, 1));

    assert_eq!(tracker.active(), 0);
}

#[test]
fn a_partial_link_control_does_not_split_a_call() {
    let full = DvFrame {
        slot: Some(1),
        source: Some(1001),
        destination: Some(91),
        ..DvFrame::new("DMR", DvFrameKind::Voice)
    };
    let partial = DvFrame {
        source: None,
        ..full.clone()
    };
    assert!(same_call(&full, &partial));
    let other = DvFrame {
        source: Some(2002),
        ..full.clone()
    };
    assert!(!same_call(&full, &other));
}

#[test]
fn an_open_squelch_starts_a_call_with_the_channel_mode_and_frequency() {
    let mut analog = analog();
    let mut decoded = analog.engine.subscribe_decoded();
    analog.feed(&samples(200 * MS));
    analog.feed(&silence(SQUELCH_HOLD_FRAMES));

    let calls = completed(&mut decoded);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].mode, "am");
    assert_eq!(calls[0].freq_hz, 144_100_000.0);
    assert_eq!(calls[0].source, None);
    let audio = analog.calls.audio(calls[0].id).expect("audio");
    assert_eq!(audio.len(), 44 + 1_600 * 2, "trailing hold is not kept");
}

#[test]
fn a_short_squelch_drop_stays_inside_one_call() {
    let mut analog = analog();
    let mut decoded = analog.engine.subscribe_decoded();
    analog.feed(&samples(100 * MS));
    analog.feed(&silence(500 * MS));
    analog.feed(&samples(100 * MS));
    analog.feed(&silence(SQUELCH_HOLD_FRAMES));

    let calls = completed(&mut decoded);
    assert_eq!(calls.len(), 1);
    let audio = analog.calls.audio(calls[0].id).expect("audio");
    assert_eq!(audio.len(), 44 + 5_600 * 2, "the pause is part of the call");
}

#[test]
fn a_closed_squelch_ends_the_call_and_the_next_opening_starts_another() {
    let mut analog = analog();
    let mut decoded = analog.engine.subscribe_decoded();
    for _ in 0..2 {
        analog.feed(&samples(100 * MS));
        analog.feed(&silence(SQUELCH_HOLD_FRAMES));
    }
    analog.feed(&silence(SQUELCH_HOLD_FRAMES));

    assert_eq!(completed(&mut decoded).len(), 2);
    assert_eq!(analog.tracker.active(), 0);
}

#[test]
fn a_call_at_the_length_limit_continues_in_a_new_call() {
    let mut analog = analog();
    let mut decoded = analog.engine.subscribe_decoded();
    analog.feed(&samples(10 * MS));
    let key = CallKey {
        node: "am".to_owned(),
        device_set: analog.device_set,
        channel: analog.channel,
        slot: None,
        keep_audio: true,
    };
    let call = analog.tracker.active.get_mut(&key).expect("open call");
    call.audio.samples.resize(MAX_CALL_SAMPLES - 10, 0);
    analog.feed(&samples(10 * MS));

    let calls = completed(&mut decoded);
    assert_eq!(calls.len(), 1, "the full call was handed on");
    assert_eq!(calls[0].audio_error, None, "nothing was cut");
    assert_eq!(analog.tracker.active(), 1, "the transmission goes on");
}

#[test]
fn a_retune_ends_the_open_call_and_the_next_one_starts_on_the_new_frequency() {
    let mut analog = analog();
    let mut decoded = analog.engine.subscribe_decoded();
    analog.tracker.follow_tuning(&analog.engine.snapshot());
    analog.feed(&samples(100 * MS));
    analog
        .engine
        .tune_channel(analog.device_set, analog.channel, 144_200_000.0)
        .expect("retune");
    analog.tracker.follow_tuning(&analog.engine.snapshot());
    analog.feed(&samples(100 * MS));
    analog.feed(&silence(SQUELCH_HOLD_FRAMES));

    let calls = completed(&mut decoded);
    let heard: Vec<f64> = calls.iter().map(|call| call.freq_hz).collect();
    assert_eq!(heard, [144_100_000.0, 144_200_000.0]);
}

#[test]
fn unbinding_a_channel_completes_its_open_call() {
    let mut analog = analog();
    let mut decoded = analog.engine.subscribe_decoded();
    analog.feed(&samples(100 * MS));
    analog.tracker.rebind(Bindings::new());

    assert_eq!(completed(&mut decoded).len(), 1);
    assert_eq!(analog.tracker.active(), 0);
}

fn trunk_with_follower(destination: Option<u32>) -> Vec<TrunkSystemStatus> {
    vec![TrunkSystemStatus {
        node: "dmr".to_owned(),
        followers: vec![sdrmm_wire::TrunkFollower {
            device_set: 1,
            channel: 2,
            slot: Some(1),
            freq_hz: 451_125_000,
            destination,
            source: Some(4001),
            group_call: Some(true),
            ..sdrmm_wire::TrunkFollower::default()
        }],
        ..TrunkSystemStatus::default()
    }]
}

fn anonymous_voice(slot: u8) -> DvFrame {
    DvFrame {
        slot: Some(slot),
        ..DvFrame::new("DMR", DvFrameKind::Voice)
    }
}

#[test]
fn a_late_entry_takes_the_call_its_channel_was_granted_to() {
    let record = record(DvFrameKind::Voice, 1);
    let named = granted(
        &trunk_with_follower(Some(91)),
        "dmr",
        &record,
        &anonymous_voice(1),
    )
    .expect("named by the grant");
    assert_eq!(named.destination, Some(91));
    assert_eq!(named.source, Some(4001));
    assert_eq!(named.group_call, Some(true));
}

#[test]
fn a_grant_never_renames_a_frame_that_names_itself_or_another_slot() {
    let record = record(DvFrameKind::Voice, 1);
    let systems = trunk_with_follower(Some(91));
    let named = DvFrame {
        destination: Some(77),
        ..anonymous_voice(1)
    };
    assert!(granted(&systems, "dmr", &record, &named).is_none());
    assert!(granted(&systems, "dmr", &record, &anonymous_voice(2)).is_none());
    assert!(granted(&systems, "other", &record, &anonymous_voice(1)).is_none());
    assert!(
        granted(
            &trunk_with_follower(None),
            "dmr",
            &record,
            &anonymous_voice(1)
        )
        .is_none()
    );
}

#[test]
fn a_key_and_alias_heard_mid_call_stay_with_the_call() {
    let mut current = DvFrame {
        slot: Some(1),
        destination: Some(91),
        ..DvFrame::new("DMR", DvFrameKind::Header)
    };
    merge_frame(
        &mut current,
        &DvFrame {
            encrypted: Some(true),
            algorithm_id: Some(0x21),
            key_id: Some(0x1A),
            talker_alias: Some("Engine 7".to_owned()),
            ..DvFrame::new("DMR", DvFrameKind::Voice)
        },
    );
    merge_frame(&mut current, &DvFrame::new("DMR", DvFrameKind::Voice));
    assert_eq!(current.encrypted, Some(true));
    assert_eq!(current.algorithm_id, Some(0x21));
    assert_eq!(current.key_id, Some(0x1A));
    assert_eq!(current.talker_alias.as_deref(), Some("Engine 7"));
}

fn framed_on(node: &str, channels: [u32; 2]) -> Bindings {
    channels
        .into_iter()
        .map(|channel| {
            (
                (1, channel),
                vec![CallBinding {
                    node: node.to_owned(),
                    device_set: 1,
                    channel,
                    gate: CallGate::Frames,
                    keep_audio: true,
                    fx: None,
                }],
            )
        })
        .collect()
}

fn record_from(node: &str, channel: u32, kind: DvFrameKind, slot: u8) -> DecodedRecord {
    DecodedRecord {
        channel,
        origin: Some(sdrmm_wire::EventOrigin {
            node: node.to_owned(),
            transmission: 0,
        }),
        ..record(kind, slot)
    }
}

fn record_on(channel: u32, kind: DvFrameKind, slot: u8) -> DecodedRecord {
    record_from("dmr", channel, kind, slot)
}

#[test]
fn another_node_hearing_the_same_call_keeps_a_call_of_its_own() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let mut tracker = Tracker::new(Arc::new(Calls::default()), Arc::downgrade(&engine));
    let mut bound = framed_on("dmr", [2, 2]);
    bound.insert(
        (1, 3),
        vec![CallBinding {
            node: "other".to_owned(),
            device_set: 1,
            channel: 3,
            gate: CallGate::Frames,
            keep_audio: true,
            fx: None,
        }],
    );
    tracker.rebind(bound);
    tracker.record(&record_on(2, DvFrameKind::Header, 1));
    tracker.record(&record_from("other", 3, DvFrameKind::Header, 1));

    assert_eq!(tracker.active(), 2);
}

fn with_ids(source: Option<u32>, destination: Option<u32>, kind: DvFrameKind) -> DecodedRecord {
    DecodedRecord {
        event: DecoderEvent::of(&DvFrame {
            slot: Some(1),
            color_code: Some(3),
            source,
            destination,
            group_call: Some(true),
            encrypted: Some(false),
            ..DvFrame::new("DMR", kind)
        }),
        ..record(kind, 1)
    }
}

#[test]
fn a_call_that_opens_before_its_link_control_decoded_stays_one_call() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let calls = Arc::new(Calls::default());
    let mut tracker = Tracker::new(calls.clone(), Arc::downgrade(&engine));
    tracker.rebind(framed("dmr"));
    tracker.record(&with_ids(Some(0), Some(91), DvFrameKind::Voice));
    tracker.record(&record(DvFrameKind::Voice, 1));
    tracker.record(&record(DvFrameKind::Terminator, 1));

    let listed = calls.list();
    assert_eq!(listed.len(), 1, "the head of the call was split off");
    assert_eq!(listed[0].source, Some(1001));
}

#[test]
fn a_frame_that_names_only_radio_zero_starts_no_call() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let mut tracker = Tracker::new(Arc::new(Calls::default()), Arc::downgrade(&engine));
    tracker.rebind(framed("dmr"));
    tracker.record(&with_ids(Some(0), None, DvFrameKind::Header));

    assert_eq!(tracker.active(), 0, "radio zero is no radio");
}

#[test]
fn a_call_this_channel_only_heard_announced_is_not_one_of_its_own() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let mut decoded = engine.subscribe_decoded();
    let calls = Arc::new(Calls::default());
    let mut tracker = Tracker::new(calls.clone(), Arc::downgrade(&engine));
    tracker.rebind(framed("dmr"));
    tracker.record(&record(DvFrameKind::Header, 1));
    tracker.record(&record(DvFrameKind::Terminator, 1));

    assert!(
        completed(&mut decoded).is_empty(),
        "an announcement is no call"
    );
    assert!(calls.list().is_empty());
}

#[test]
fn a_call_whose_voice_was_heard_is_announced_without_any_audio() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let mut decoded = engine.subscribe_decoded();
    let mut tracker = Tracker::new(Arc::new(Calls::default()), Arc::downgrade(&engine));
    tracker.rebind(framed("dmr"));
    tracker.record(&record(DvFrameKind::Header, 1));
    tracker.record(&record(DvFrameKind::Voice, 1));
    tracker.record(&record(DvFrameKind::Terminator, 1));

    assert_eq!(completed(&mut decoded).len(), 1);
}

#[test]
fn a_channel_the_trunk_hushed_opens_no_call_of_its_own() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let mut tracker = Tracker::new(Arc::new(Calls::default()), Arc::downgrade(&engine));
    tracker.rebind(framed_on("dmr", [2, 3]));
    let _ = engine.hush_channel(1, 3, true);

    tracker.record(&record_on(2, DvFrameKind::Header, 1));
    tracker.record(&record_on(3, DvFrameKind::Header, 1));

    assert_eq!(
        tracker.active(),
        1,
        "the repeat belongs to the other channel"
    );
}

#[test]
fn a_call_on_a_channel_that_turns_out_to_repeat_is_let_go() {
    let engine = Engine::with_registry(DeviceRegistry::new(), None);
    let mut tracker = Tracker::new(Arc::new(Calls::default()), Arc::downgrade(&engine));
    tracker.rebind(framed_on("dmr", [2, 3]));
    tracker.record(&record_on(3, DvFrameKind::Header, 1));
    assert_eq!(tracker.active(), 1);

    let _ = engine.hush_channel(1, 3, true);
    tracker.record(&record_on(3, DvFrameKind::Voice, 1));

    assert_eq!(tracker.active(), 0, "the call is the carrying channel's");
}
