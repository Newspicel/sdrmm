use sdrmm_wire::DeviceBackend;

use super::*;

/// How long a sink that took the outage for its end would need to end.
const NOTICED: Duration = Duration::from_millis(150);

fn pull(engine: &Engine, ds: u32) {
    engine.mark_device_fault(ds, DeviceError::Io("pulled".to_owned()));
}

fn set_of(engine: &Engine, ds: u32) -> sdrmm_wire::DeviceSet {
    engine
        .snapshot()
        .device_sets
        .into_iter()
        .find(|set| set.id == ds)
        .expect("set listed")
}

pub(super) async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn promptly<T: Send + 'static>(what: &str, work: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::time::timeout(Duration::from_secs(5), tokio::task::spawn_blocking(work))
        .await
        .unwrap_or_else(|_| panic!("{what} hung on a sink that waits for its radio"))
        .expect("join")
}

pub(super) fn udp_export(receiver: &std::net::UdpSocket) -> sdrmm_wire::NetworkExportSettings {
    sdrmm_wire::NetworkExportSettings {
        address: receiver.local_addr().expect("address").to_string(),
        transport: sdrmm_wire::NetworkTransport::Udp,
        format: sdrmm_wire::NetworkSampleFormat::Cf32Le,
    }
}

pub(super) fn writers_run(engine: &Engine, ds: u32) -> (bool, bool) {
    let inner = engine.lock();
    let state = &inner.device_sets[&ds];
    (
        state
            .network_export
            .as_ref()
            .is_some_and(|export| !export.writer.is_finished()),
        state
            .pre_roll
            .as_ref()
            .is_some_and(|history| !history.keeper.is_finished()),
    )
}

async fn holding_all(engine: &Engine, ds: u32, receiver: &std::net::UdpSocket) {
    engine.start_recording(ds, 0, None).expect("recording");
    engine.arm_pre_roll(ds, "tm", 0, 1).expect("armed");
    engine
        .start_network_export(ds, "net", 0, &udp_export(receiver))
        .expect("exporting");
    wait_for_recorded_samples(engine, ds, 1).await;
    until("the export never sent", || {
        set_of(engine, ds)
            .network_export
            .is_some_and(|export| export.samples > 0)
    })
    .await;
}

#[tokio::test]
async fn a_time_machine_and_a_network_export_wait_out_a_replug_and_count_it_lost() {
    let receiver = std::net::UdpSocket::bind("127.0.0.1:0").expect("receiver");
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    holding_all(&engine, ds, &receiver).await;

    pull(&engine, ds);
    tokio::time::sleep(NOTICED).await;
    let down = set_of(&engine, ds);
    assert_eq!(down.status, DeviceSetStatus::Error);
    let export = down.network_export.expect("the export waits");
    let history = down.pre_roll.expect("the history waits");
    assert_eq!((export.error, history.error), (None, None));
    assert_eq!(writers_run(&engine, ds), (true, true));

    engine.reconnect(ds);
    assert_eq!(set_of(&engine, ds).status, DeviceSetStatus::Running);
    engine.start_pre_roll_capture(ds, "tm").expect("capture");
    until("the export stopped after the replug", || {
        set_of(&engine, ds)
            .network_export
            .is_some_and(|now| now.samples > export.samples + 100_000)
    })
    .await;
    until("the time machine stopped after the replug", || {
        set_of(&engine, ds)
            .pre_roll
            .and_then(|history| history.capture)
            .is_some_and(|capture| capture.samples > history.held_samples + 100_000)
    })
    .await;

    let export = engine.stop_network_export(ds, "net").expect("stopped");
    assert_eq!(export.error, None);
    assert!(export.overruns >= 100_000, "{}", export.overruns);
    engine.stop_pre_roll_capture(ds, "tm").expect("captured");
    let history = engine.drop_pre_roll(ds, "tm").expect("disarmed");
    assert_eq!(history.error, None);
    assert!(history.overruns >= 100_000, "{}", history.overruns);
    let recording = engine.stop_recording(ds).expect("stopped");
    assert_eq!(recording.error, None);
    assert!(recording.overruns >= 100_000, "{}", recording.overruns);
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn sinks_that_wait_for_a_radio_stop_when_asked() {
    let receiver = std::net::UdpSocket::bind("127.0.0.1:0").expect("receiver");
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    holding_all(&engine, ds, &receiver).await;
    pull(&engine, ds);

    let stopping = engine.clone();
    let (recording, export, history) = promptly("a stop", move || {
        (
            stopping.stop_recording(ds),
            stopping.stop_network_export(ds, "net"),
            stopping.drop_pre_roll(ds, "tm"),
        )
    })
    .await;
    let recording = recording.expect("stopped");
    assert_eq!(recording.error, None);
    assert!(sdrmm_recorder::SigmfReader::open(&recording.stem).is_ok());
    assert_eq!(export.expect("stopped").error, None);
    assert_eq!(history.expect("disarmed").error, None);

    engine.reconnect(ds);
    let back = set_of(&engine, ds);
    assert_eq!(back.status, DeviceSetStatus::Running);
    assert!(back.recording.is_none() && back.network_export.is_none() && back.pre_roll.is_none());
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn closing_a_faulted_radio_ends_the_sinks_that_waited_for_it() {
    let receiver = std::net::UdpSocket::bind("127.0.0.1:0").expect("receiver");
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    holding_all(&engine, ds, &receiver).await;
    let file = set_of(&engine, ds).recording.expect("recording").file;
    pull(&engine, ds);

    let closing = engine.clone();
    promptly("closing the radio", move || closing.remove_device_set(ds))
        .await
        .expect("closed");
    let reader = sdrmm_recorder::SigmfReader::open(&dir.path().join(file)).expect("finalized");
    assert!(reader.total_samples() > 0);
}

#[tokio::test]
async fn a_second_fault_before_the_radio_is_back_keeps_the_sinks_waiting() {
    let receiver = std::net::UdpSocket::bind("127.0.0.1:0").expect("receiver");
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    holding_all(&engine, ds, &receiver).await;

    pull(&engine, ds);
    pull(&engine, ds);
    engine.reconnect(ds);
    pull(&engine, ds);
    tokio::time::sleep(NOTICED).await;
    assert_eq!(writers_run(&engine, ds), (true, true));
    engine.reconnect(ds);

    let before = set_of(&engine, ds);
    let sent = before.network_export.expect("exporting").samples;
    until("the export stopped after the second replug", || {
        set_of(&engine, ds)
            .network_export
            .is_some_and(|now| now.error.is_none() && now.samples > sent + 100_000)
    })
    .await;
    assert_eq!(before.pre_roll.expect("holding").error, None);
    assert_eq!(before.recording.expect("recording").error, None);
    engine.remove_device_set(ds).unwrap();
}

/// Longer than the audio a channel makes between a reconnect and the next line of a test.
const OUTAGE: Duration = Duration::from_millis(400);
const TAPE: &str = "tape";

fn channel_of(engine: &Engine, ds: u32, ch: u32) -> ChannelInfo {
    set_of(engine, ds)
        .channels
        .into_iter()
        .find(|channel| channel.id == ch)
        .expect("channel listed")
}

/// What a channel's audio recording, baseband recording and export have carried, and the first
/// fault among them.
fn carried(engine: &Engine, ds: u32, ch: u32) -> ([u64; 3], Option<String>) {
    let channel = channel_of(engine, ds, ch);
    let audio = channel
        .audio_recordings
        .into_iter()
        .next()
        .expect("the audio take is listed");
    let baseband = channel
        .baseband_recording
        .expect("the baseband take is listed");
    let export = channel.network_export.expect("the export is listed");
    (
        [audio.frames, baseband.samples, export.samples],
        audio.error.or(baseband.error).or(export.error),
    )
}

async fn carries_on(engine: &Engine, ds: u32, ch: u32, what: &str) {
    let (before, _) = carried(engine, ds, ch);
    until(what, || {
        let (now, fault) = carried(engine, ds, ch);
        assert_eq!(fault, None, "{what}");
        now.iter()
            .zip(before)
            .all(|(now, before)| *now > before + 4_800)
    })
    .await;
}

async fn channel_holding_all(engine: &Engine, ds: u32, receiver: &std::net::UdpSocket) -> u32 {
    let ch = engine
        .add_channel(ds, 0, nfm_settings(0.0))
        .expect("channel");
    engine
        .start_audio_recording(TAPE, &sdrmm_wire::AudioRoute::channel(ds, ch), false)
        .expect("audio recording");
    engine
        .start_channel_baseband_recording(ds, ch)
        .expect("baseband recording");
    engine
        .start_channel_network_export(ds, ch, "net".to_owned(), udp_export(receiver))
        .expect("exporting");
    carries_on(engine, ds, ch, "the channel sinks never carried").await;
    ch
}

fn channel_writers_run(engine: &Engine, ds: u32, ch: u32) -> [bool; 3] {
    let inner = engine.lock();
    let state = &inner.device_sets[&ds];
    [
        state
            .audio_recordings
            .values()
            .all(|recording| !recording.take.is_finished()),
        !state.baseband_recordings[&ch].take.is_finished(),
        !state.channel_exports[&ch].writer.is_finished(),
    ]
}

fn audio_position(engine: &Engine, ds: u32, ch: u32) -> u64 {
    engine.lock().device_sets[&ds].media[&ch]
        .sinks
        .pcm_pos
        .load(Ordering::Relaxed)
}

struct Stopped {
    audio: AudioRecordingStatus,
    baseband: RecordingStatus,
    export: NetworkExportStatus,
}

fn stop_channel_sinks(engine: &Engine, ds: u32, ch: u32) -> Stopped {
    let stopped = Stopped {
        audio: engine
            .stop_audio_recording(TAPE, ds, ch)
            .expect("audio stopped"),
        baseband: engine
            .stop_channel_baseband_recording(ds, ch)
            .expect("baseband stopped"),
        export: engine
            .stop_channel_network_export(ds, ch, "net")
            .expect("export stopped"),
    };
    assert_eq!(
        (
            &stopped.audio.error,
            &stopped.baseband.error,
            &stopped.export.error
        ),
        (&None, &None, &None)
    );
    stopped
}

#[tokio::test]
async fn channel_recordings_and_an_export_wait_out_a_replug_and_count_it_lost() {
    let receiver = std::net::UdpSocket::bind("127.0.0.1:0").expect("receiver");
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    let ch = channel_holding_all(&engine, ds, &receiver).await;

    let heard = audio_position(&engine, ds, ch);
    pull(&engine, ds);
    tokio::time::sleep(OUTAGE).await;
    assert_eq!(set_of(&engine, ds).status, DeviceSetStatus::Error);
    assert_eq!(
        carried(&engine, ds, ch).1,
        None,
        "a sink took the outage for its end"
    );
    assert_eq!(channel_writers_run(&engine, ds, ch), [true; 3]);

    engine.reconnect(ds);
    let unheard = OUTAGE.as_secs_f64() * f64::from(sdrmm_decoder::AUDIO_RATE);
    assert!(
        audio_position(&engine, ds, ch) - heard >= (unheard * 0.9) as u64,
        "the outage is missing from the audio"
    );
    carries_on(&engine, ds, ch, "a channel sink stopped after the replug").await;

    let stopped = stop_channel_sinks(&engine, ds, ch);
    assert!(
        stopped.baseband.overruns >= 100_000,
        "{}",
        stopped.baseband.overruns
    );
    assert!(
        stopped.export.overruns >= 100_000,
        "{}",
        stopped.export.overruns
    );
    let reader = sdrmm_recorder::SigmfReader::open(&dir.path().join(&stopped.baseband.file))
        .expect("finalized");
    assert!(reader.meta().captures.len() >= 2, "the seam is not marked");
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_channel_rebuild_keeps_its_recordings_and_export() {
    let receiver = std::net::UdpSocket::bind("127.0.0.1:0").expect("receiver");
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    let ch = channel_holding_all(&engine, ds, &receiver).await;

    engine.restart_lanes(ds).expect("restarted");
    carries_on(&engine, ds, ch, "a channel sink stopped at a lane restart").await;
    engine
        .patch_device(
            ds,
            DeviceSettings {
                sample_rate: Some(1_024_000.0),
                ..DeviceSettings::default()
            },
        )
        .expect("a rate change passes");
    carries_on(&engine, ds, ch, "a channel sink stopped at a rate change").await;

    stop_channel_sinks(&engine, ds, ch);
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_decoder_change_at_the_same_rate_keeps_the_baseband_sinks() {
    let receiver = std::net::UdpSocket::bind("127.0.0.1:0").expect("receiver");
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    let ch = channel_holding_all(&engine, ds, &receiver).await;
    let other = ChannelSettings {
        params: ChannelParams::new("ssb", &SsbParams::default()).expect("ssb settings"),
        ..nfm_settings(0.0)
    };
    assert_eq!(
        sdrmm_decoder::input_rate(&other.params),
        sdrmm_decoder::input_rate(&nfm_settings(0.0).params),
        "this test needs two decoders at one rate"
    );

    engine.patch_channel(ds, ch, other).expect("patched");
    carries_on(
        &engine,
        ds,
        ch,
        "a channel sink stopped at a decoder change",
    )
    .await;
    stop_channel_sinks(&engine, ds, ch);
    engine.remove_device_set(ds).unwrap();
}

fn take_files(engine: &Engine, ds: u32, ch: u32) -> (String, String) {
    let channel = channel_of(engine, ds, ch);
    (
        channel.audio_recordings[0].file.clone(),
        channel.baseband_recording.expect("recording").file,
    )
}

#[tokio::test]
async fn a_rebuild_that_keeps_the_rate_goes_on_in_the_same_files_with_a_seam() {
    let receiver = std::net::UdpSocket::bind("127.0.0.1:0").expect("receiver");
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    let ch = channel_holding_all(&engine, ds, &receiver).await;
    let files = take_files(&engine, ds, ch);

    let squelched = ChannelSettings {
        squelch: sdrmm_wire::Squelch::Manual { level_db: -150.0 },
        ..nfm_settings(0.0)
    };
    engine
        .patch_channel(ds, ch, squelched.clone())
        .expect("patched");
    carries_on(&engine, ds, ch, "a channel sink stopped at a new squelch").await;
    let moved = ChannelSettings {
        frequency_hz: TEST_CENTER_HZ + 25_000.0,
        ..squelched
    };
    engine.patch_channel(ds, ch, moved).expect("retuned");
    carries_on(&engine, ds, ch, "a channel sink stopped at a retune").await;

    assert_eq!(
        take_files(&engine, ds, ch),
        files,
        "a rebuild started new files"
    );
    assert_eq!(engine.take_ended(), [], "a rebuild ended a take that fits");
    let stopped = stop_channel_sinks(&engine, ds, ch);
    let reader = sdrmm_recorder::SigmfReader::open(&dir.path().join(&stopped.baseband.file))
        .expect("finalized");
    let captures = &reader.meta().captures;
    let at = |hz: f64| captures.iter().filter(move |c| c.frequency == Some(hz));
    assert!(
        at(TEST_CENTER_HZ).count() >= 2,
        "the new squelch left no seam: {captures:?}"
    );
    assert_eq!(captures[0].frequency, Some(TEST_CENTER_HZ));
    let retuned = at(TEST_CENTER_HZ + 25_000.0)
        .next()
        .expect("a retuned capture");
    assert!(
        retuned.datetime.is_some(),
        "the retune left no seam: {retuned:?}"
    );
    for seam in &captures[1..] {
        assert!(seam.sample_start > 0 && seam.datetime.is_some(), "{seam:?}");
    }
    engine.remove_device_set(ds).unwrap();
}

fn cut(taken: crate::ended::Taken) -> crate::ended::EndedTake {
    crate::ended::EndedTake { taken, fault: None }
}

#[tokio::test]
async fn a_rebuild_at_another_rate_ends_the_baseband_take_and_the_next_is_a_new_file() {
    let receiver = std::net::UdpSocket::bind("127.0.0.1:0").expect("receiver");
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    let ch = channel_holding_all(&engine, ds, &receiver).await;
    let (audio, baseband) = take_files(&engine, ds, ch);
    let mono = sdrmm_channels::WfmParams {
        stereo: false,
        ..Default::default()
    };
    let wide = ChannelSettings {
        params: ChannelParams::new("wfm", &mono).expect("wfm settings"),
        ..nfm_settings(0.0)
    };
    let (narrow_rate, wide_rate) = (
        sdrmm_decoder::input_rate(&nfm_settings(0.0).params),
        sdrmm_decoder::input_rate(&wide.params),
    );
    assert_ne!(narrow_rate, wide_rate, "this test needs two rates");

    engine.patch_channel(ds, ch, wide).expect("patched");
    assert_eq!(
        engine.take_ended(),
        [
            cut(crate::ended::Taken::NetworkExport {
                node: "net".to_owned()
            }),
            cut(crate::ended::Taken::ChannelBaseband {
                device_set: ds,
                channel: ch
            }),
        ]
    );
    let rebuilt = channel_of(&engine, ds, ch);
    assert!(rebuilt.baseband_recording.is_none() && rebuilt.network_export.is_none());
    assert_eq!(
        rebuilt.audio_recordings[0].file, audio,
        "mono audio goes on"
    );
    let old = sdrmm_recorder::SigmfReader::open(&dir.path().join(&baseband)).expect("finalized");
    assert!(old.total_samples() > 0);
    assert_eq!(old.meta().global.sample_rate, Some(narrow_rate));

    let next = engine
        .start_channel_baseband_recording(ds, ch)
        .expect("a new take");
    assert_ne!(next.file, baseband);
    wait_for_baseband_samples(&engine, ds, ch, 480).await;
    let next = engine
        .stop_channel_baseband_recording(ds, ch)
        .expect("stopped");
    assert_eq!(next.error, None);
    let new = sdrmm_recorder::SigmfReader::open(&dir.path().join(&next.file)).expect("finalized");
    assert_eq!(new.meta().global.sample_rate, Some(wide_rate));
    let audio = engine
        .stop_audio_recording(TAPE, ds, ch)
        .expect("audio stopped");
    assert_eq!(audio.error, None);
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_rebuild_to_another_audio_layout_ends_the_audio_take_and_the_next_is_a_new_file() {
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    let wfm = |stereo: bool| ChannelSettings {
        params: ChannelParams::new(
            "wfm",
            &sdrmm_channels::WfmParams {
                stereo,
                ..Default::default()
            },
        )
        .expect("wfm settings"),
        ..nfm_settings(0.0)
    };
    let ch = engine.add_channel(ds, 0, wfm(true)).expect("channel");
    let route = sdrmm_wire::AudioRoute::channel(ds, ch);
    let stereo = engine
        .start_audio_recording(TAPE, &route, false)
        .expect("audio recording");
    assert_eq!(stereo.channels, 2);
    until("the stereo take never carried", || {
        channel_of(&engine, ds, ch).audio_recordings[0].frames > 4_800
    })
    .await;

    engine.patch_channel(ds, ch, wfm(false)).expect("patched");
    assert_eq!(
        engine.take_ended(),
        [cut(crate::ended::Taken::Audio {
            recorder: TAPE.to_owned()
        })]
    );
    assert!(channel_of(&engine, ds, ch).audio_recordings.is_empty());
    let audio_dir = engine.audio_recordings_dir().expect("audio dir");
    let laid = sdrmm_recorder::read_audio_info(&audio_dir.join(&stereo.file)).expect("finalized");
    assert!(laid.channels == 2 && laid.frames > 4_800, "{laid:?}");

    let mono = engine
        .start_audio_recording(TAPE, &route, false)
        .expect("a new take");
    assert_eq!(mono.channels, 1);
    assert_ne!(mono.file, stereo.file);
    until("the mono take never carried", || {
        channel_of(&engine, ds, ch).audio_recordings[0].frames > 4_800
    })
    .await;
    let mono = engine
        .stop_audio_recording(TAPE, ds, ch)
        .expect("audio stopped");
    assert_eq!(mono.error, None);
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn channel_sinks_that_wait_for_a_radio_stop_when_asked() {
    let receiver = std::net::UdpSocket::bind("127.0.0.1:0").expect("receiver");
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    let ch = channel_holding_all(&engine, ds, &receiver).await;
    pull(&engine, ds);

    let stopping = engine.clone();
    let stopped = promptly("a stop", move || stop_channel_sinks(&stopping, ds, ch)).await;
    assert!(stopped.audio.frames > 0 && stopped.export.samples > 0);
    assert!(sdrmm_recorder::SigmfReader::open(&dir.path().join(&stopped.baseband.file)).is_ok());

    engine.reconnect(ds);
    let back = channel_of(&engine, ds, ch);
    assert!(back.audio_recordings.is_empty());
    assert!(back.baseband_recording.is_none() && back.network_export.is_none());
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn closing_a_faulted_radio_ends_the_channel_sinks_that_waited_for_it() {
    let receiver = std::net::UdpSocket::bind("127.0.0.1:0").expect("receiver");
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    let ch = channel_holding_all(&engine, ds, &receiver).await;
    let channel = channel_of(&engine, ds, ch);
    let baseband = channel.baseband_recording.expect("recording").file;
    let audio = channel.audio_recordings[0].file.clone();
    pull(&engine, ds);

    let closing = engine.clone();
    promptly("closing the radio", move || closing.remove_device_set(ds))
        .await
        .expect("closed");
    let reader = sdrmm_recorder::SigmfReader::open(&dir.path().join(baseband)).expect("finalized");
    assert!(reader.total_samples() > 0);
    let audio = engine
        .audio_recordings_dir()
        .expect("audio dir")
        .join(audio);
    assert!(
        sdrmm_recorder::read_audio_info(&audio)
            .expect("finalized")
            .frames
            > 0
    );
}

#[tokio::test]
async fn every_sink_waits_out_a_dsp_thread_panic() {
    let receiver = std::net::UdpSocket::bind("127.0.0.1:0").expect("receiver");
    let heard = std::net::UdpSocket::bind("127.0.0.1:0").expect("receiver");
    let dir = tempfile::TempDir::new().unwrap();
    let engine = recording_engine(dir.path());
    let ds = engine.create_device_set("virtual:band").unwrap();
    holding_all(&engine, ds, &receiver).await;
    let ch = channel_holding_all(&engine, ds, &heard).await;

    engine.lock().device_sets[&ds].send_dsp(
        0,
        crate::runtime::DspCommand::Hold(Box::new(|| panic!("injected"))),
    );
    until("the panic never faulted the radio", || {
        set_of(&engine, ds).status == DeviceSetStatus::Error
    })
    .await;
    tokio::time::sleep(NOTICED).await;
    let down = set_of(&engine, ds);
    let export = down.network_export.expect("the export waits");
    let history = down.pre_roll.expect("the history waits");
    assert_eq!((export.error, history.error), (None, None));
    assert_eq!(writers_run(&engine, ds), (true, true));
    assert_eq!(channel_writers_run(&engine, ds, ch), [true; 3]);

    engine.reconnect(ds);
    until("the export stopped after the panic", || {
        set_of(&engine, ds)
            .network_export
            .is_some_and(|now| now.error.is_none() && now.samples > export.samples + 100_000)
    })
    .await;
    carries_on(&engine, ds, ch, "a channel sink stopped after the panic").await;
    let back = set_of(&engine, ds);
    assert_eq!(back.pre_roll.expect("holding").error, None);
    assert_eq!(back.recording.expect("recording").error, None);
    engine.remove_device_set(ds).unwrap();
}

fn watching(engine: &Arc<Engine>, ds: u32) -> (u32, u32) {
    let scanned = engine
        .add_channel(ds, 0, nfm_settings(0.0))
        .expect("decoder");
    let hunted = engine
        .add_channel(ds, 0, nfm_settings(50_000.0))
        .expect("decoder");
    engine
        .start_scan(
            ds,
            sdrmm_wire::ScanSettings {
                frequencies: vec![TEST_CENTER_HZ - 100_000.0, TEST_CENTER_HZ + 100_000.0],
                margin_db: 200.0,
                ..sdrmm_wire::ScanSettings::for_channel(scanned)
            },
        )
        .expect("scanning");
    engine
        .start_hunt(ds, sdrmm_wire::HuntSettings::for_channel(hunted))
        .expect("hunting");
    (scanned, hunted)
}

/// How far the scan and the hunt of a set have come, and what each says is wrong.
fn watched(engine: &Engine, ds: u32) -> ([u64; 2], [Option<String>; 2]) {
    let set = set_of(engine, ds);
    let scan = set.scanners.into_iter().next().expect("the scan is listed");
    let hunt = set.hunts.into_iter().next().expect("the hunt is listed");
    ([scan.sweeps, hunt.readings], [scan.error, hunt.error])
}

fn waits_for_its_radio(said: &[Option<String>; 2]) -> bool {
    said.iter()
        .all(|said| said.as_deref() == Some(crate::reattach::AWAITING_RADIO))
}

async fn watches_on(engine: &Engine, ds: u32, what: &str) {
    let (before, _) = watched(engine, ds);
    until(what, || {
        let (now, said) = watched(engine, ds);
        let failed = said
            .iter()
            .flatten()
            .find(|said| *said != crate::reattach::AWAITING_RADIO);
        assert_eq!(failed, None, "{what}");
        said == [None, None]
            && now
                .iter()
                .zip(before)
                .all(|(now, before)| *now > before + 2)
    })
    .await;
}

fn watchers_run(engine: &Engine, ds: u32, (scanned, hunted): (u32, u32)) -> bool {
    let inner = engine.lock();
    let state = &inner.device_sets[&ds];
    state.scanners[&scanned]
        .thread()
        .is_some_and(sdrmm_device::Supervised::alive)
        && state.hunts[&hunted].thread().alive()
}

#[tokio::test]
async fn a_scan_and_a_hunt_wait_out_a_replug_and_say_so() {
    let engine = virtual_engine();
    let ds = engine.create_device_set("virtual:band").unwrap();
    let watchers = watching(&engine, ds);
    watches_on(&engine, ds, "the scan and the hunt never ran").await;

    pull(&engine, ds);
    let (_, said) = watched(&engine, ds);
    assert!(waits_for_its_radio(&said), "{said:?}");
    tokio::time::sleep(Duration::from_millis(2_300)).await;
    let (_, said) = watched(&engine, ds);
    assert!(waits_for_its_radio(&said), "{said:?}");
    assert!(watchers_run(&engine, ds, watchers), "a watcher gave up");

    engine.reconnect(ds);
    watches_on(&engine, ds, "a watcher stayed down after the replug").await;

    pull(&engine, ds);
    engine.reconnect(ds);
    watches_on(&engine, ds, "a watcher stayed down after a quick replug").await;
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_scan_and_a_hunt_that_wait_for_a_radio_stop_when_asked() {
    let engine = virtual_engine();
    let ds = engine.create_device_set("virtual:band").unwrap();
    let (scanned, hunted) = watching(&engine, ds);
    watches_on(&engine, ds, "the scan and the hunt never ran").await;
    pull(&engine, ds);

    let stopping = engine.clone();
    promptly("a stop", move || stopping.stop_scan(ds, scanned))
        .await
        .expect("the scan stopped");
    let set = set_of(&engine, ds);
    assert!(set.scanners.is_empty());
    assert_eq!(set.hunts[0].settings.channel, hunted);
    let closing = engine.clone();
    promptly("closing the radio", move || closing.remove_device_set(ds))
        .await
        .expect("closed");
}

fn gave_up_on_silence(said: &[Option<String>; 2]) -> bool {
    said.iter().all(|said| {
        said.as_deref()
            .is_some_and(|said| said.contains("no spectrum"))
    })
}

/// Holds the DSP thread of `ds`, so its lane falls silent, until what comes back is dropped.
fn silence(engine: &Engine, ds: u32) -> std::sync::mpsc::Sender<()> {
    let (release, held) = std::sync::mpsc::channel::<()>();
    engine.lock().device_sets[&ds].send_dsp(
        0,
        crate::runtime::DspCommand::Hold(Box::new(move || {
            let _ = held.recv();
        })),
    );
    release
}

async fn reads_on(engine: &Engine, ds: u32, stalled: [u64; 2], what: &str) {
    until(what, || {
        let (now, said) = watched(engine, ds);
        said == [None, None]
            && now
                .iter()
                .zip(stalled)
                .all(|(now, stalled)| *now > stalled + 2)
    })
    .await;
}

#[tokio::test]
async fn a_scan_and_a_hunt_that_gave_up_on_a_silent_radio_run_again_when_it_streams_again() {
    let engine = virtual_engine();
    let ds = engine.create_device_set("virtual:band").unwrap();
    let watchers = watching(&engine, ds);
    watches_on(&engine, ds, "the scan and the hunt never ran").await;

    let release = silence(&engine, ds);
    until("a watcher read on from a silent radio", || {
        gave_up_on_silence(&watched(&engine, ds).1)
    })
    .await;
    assert!(watchers_run(&engine, ds, watchers), "a watcher ended");
    let (stalled, _) = watched(&engine, ds);
    drop(release);
    reads_on(
        &engine,
        ds,
        stalled,
        "a watcher stayed down on a radio that streams",
    )
    .await;
    assert_eq!(set_of(&engine, ds).status, DeviceSetStatus::Running);
    engine.remove_device_set(ds).unwrap();
}

#[tokio::test]
async fn a_scan_and_a_hunt_that_gave_up_on_a_silent_radio_run_again_once_it_is_reattached() {
    let engine = virtual_engine();
    let ds = engine.create_device_set("virtual:band").unwrap();
    let watchers = watching(&engine, ds);
    watches_on(&engine, ds, "the scan and the hunt never ran").await;

    let release = silence(&engine, ds);
    until("a watcher read on from a silent radio", || {
        gave_up_on_silence(&watched(&engine, ds).1)
    })
    .await;
    let pulling = engine.clone();
    let pulled = tokio::task::spawn_blocking(move || pull(&pulling, ds));
    until("the silent radio never faulted", || {
        set_of(&engine, ds).status == DeviceSetStatus::Error
    })
    .await;
    drop(release);
    pulled.await.expect("pulled");
    assert!(watchers_run(&engine, ds, watchers), "a watcher ended");
    let (stalled, _) = watched(&engine, ds);
    engine.reconnect(ds);
    reads_on(
        &engine,
        ds,
        stalled,
        "a watcher stayed down after the reattach",
    )
    .await;
    engine.remove_device_set(ds).unwrap();
}

/// Waits on its own thread for lane 0 of `ds` to speak, as a reader that failed does.
fn speaks(engine: &Arc<Engine>, ds: u32, quiet: bool) -> std::sync::mpsc::Receiver<bool> {
    let (told, spoke) = std::sync::mpsc::channel();
    let engine = Arc::downgrade(engine);
    std::thread::spawn(move || {
        let mut outage = crate::reattach::Outage::default();
        let stop = sdrmm_device::Stop::default();
        let _ = told.send(outage.speaks(&engine, (ds, 0), &stop, quiet));
    });
    spoke
}

#[test]
fn a_reader_that_failed_on_silence_reads_again_at_the_next_spectrum() {
    let engine = virtual_engine();
    let ds = engine.create_device_set("virtual:band").unwrap();
    assert_eq!(
        speaks(&engine, ds, true).recv_timeout(Duration::from_secs(10)),
        Ok(true),
        "a lane that streams never spoke"
    );

    pull(&engine, ds);
    let spoke = speaks(&engine, ds, true);
    assert!(
        spoke.recv_timeout(Duration::from_millis(400)).is_err(),
        "a radio that is down spoke"
    );
    engine.reconnect(ds);
    assert_eq!(spoke.recv_timeout(Duration::from_secs(10)), Ok(true));
    engine.remove_device_set(ds).unwrap();
}

#[test]
fn a_reader_that_failed_otherwise_reads_again_only_after_an_outage() {
    let engine = virtual_engine();
    let ds = engine.create_device_set("virtual:band").unwrap();
    let spoke = speaks(&engine, ds, false);
    assert!(
        spoke.recv_timeout(Duration::from_millis(600)).is_err(),
        "it tried again on a lane that never fell quiet"
    );
    pull(&engine, ds);
    engine.reconnect(ds);
    assert_eq!(spoke.recv_timeout(Duration::from_secs(10)), Ok(true));

    let gone = speaks(&engine, ds, false);
    engine.remove_device_set(ds).unwrap();
    assert_eq!(gone.recv_timeout(Duration::from_secs(10)), Ok(false));
}

struct OtherRateDriver {
    opens: AtomicUsize,
}

impl DeviceDriver for OtherRateDriver {
    fn id(&self) -> DeviceBackend {
        DeviceBackend::RTLSDR
    }

    fn probe(&self) -> Vec<DeviceInfo> {
        vec![mock_info("other-rate", None)]
    }

    fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
        let first = self.opens.fetch_add(1, Ordering::SeqCst) == 0;
        Ok(Box::new(SilentDevice {
            capabilities: empty_capabilities(),
            settings: DeviceSettings {
                sample_rate: Some(if first { 2_048_000.0 } else { 1_024_000.0 }),
                ..DeviceSettings::default()
            },
        }))
    }
}

#[tokio::test]
async fn a_radio_back_at_another_rate_fails_the_sinks_instead_of_feeding_them() {
    let receiver = std::net::UdpSocket::bind("127.0.0.1:0").expect("receiver");
    let dir = tempfile::TempDir::new().unwrap();
    let mut registry = DeviceRegistry::new();
    registry.register(
        50,
        Box::new(OtherRateDriver {
            opens: AtomicUsize::new(0),
        }),
    );
    let engine = Engine::with_registry(registry, Some(dir.path().to_path_buf()));
    let ds = engine.create_device_set("rtlsdr:other-rate").unwrap();
    engine.start_recording(ds, 0, None).expect("recording");
    engine.arm_pre_roll(ds, "tm", 0, 1).expect("armed");
    engine
        .start_network_export(ds, "net", 0, &udp_export(&receiver))
        .expect("exporting");

    pull(&engine, ds);
    engine.reconnect(ds);

    let back = set_of(&engine, ds);
    assert_eq!(back.status, DeviceSetStatus::Running);
    assert_eq!(back.settings.sample_rate, Some(1_024_000.0));
    for error in [
        back.recording.expect("listed").error,
        back.network_export.expect("listed").error,
        back.pre_roll.expect("listed").error,
    ] {
        let error = error.expect("a sink made for another rate must say it stopped");
        assert!(error.contains("another sample rate"), "{error}");
    }
    engine.remove_device_set(ds).unwrap();
}
