use std::sync::Mutex;

use sdrmm_decoder::encoder::EncoderError;

use super::*;
use crate::transmit::{TxShared, encoded_for_tests};

const RATE: f64 = 48_000.0;
const SAMPLE_S: f64 = 1.0 / RATE;

/// A carrier for as many samples as it was handed audio or frame octets.
#[derive(Default)]
struct Carrier {
    left: Arc<Mutex<usize>>,
}

impl Modulator for Carrier {
    fn submit(&mut self, payload: TxPayload) -> Result<(), EncoderError> {
        *self.left.lock().expect("left") += match payload {
            TxPayload::Audio(pcm) => pcm.len(),
            TxPayload::Frame(frame) => frame.len(),
        };
        Ok(())
    }

    fn generate(&mut self, out: &mut [Sample]) -> usize {
        let mut left = self.left.lock().expect("left");
        let take = out.len().min(*left);
        out[..take].fill(Sample::new(1.0, 0.0));
        *left -= take;
        take
    }
}

fn run() -> Run {
    run_at(RATE, Carrier::default())
}

fn run_at(rate: f64, carrier: Carrier) -> Run {
    Run::new(
        Box::new(carrier),
        &crate::encoders::EncodedBand {
            rate,
            width_hz: 0.0,
            mask: sdrmm_decoder::encoder::generic_mask(1.0),
            streams: 1,
        },
        Arc::new(EncoderShared::default()),
    )
}

fn produced(run: &Run) -> f64 {
    run.produced as f64 / RATE
}

fn ahead(run: &Run, now: Instant) -> f64 {
    produced(run) - now.duration_since(run.started).as_secs_f64()
}

/// Steps `run` at `now` until it has caught up.
fn settle(run: &mut Run, now: Instant) {
    while run.step(now) {}
}

#[test]
fn an_idle_encoder_keeps_real_time_and_a_message_starts_a_lead_ahead() {
    let mut run = run();
    let idle = run.started + Duration::from_millis(30);
    settle(&mut run, idle);
    assert!(
        ahead(&run, idle).abs() <= SAMPLE_S,
        "{} s ahead",
        ahead(&run, idle)
    );
    run.obey(Command::Payload(TxPayload::Frame(vec![0; 48_000])), idle);
    let keyed = idle + TICK;
    settle(&mut run, keyed);
    let lead = ahead(&run, keyed);
    assert!((lead - MESSAGE_LEAD_S).abs() <= SAMPLE_S, "{lead} s ahead");
}

#[test]
fn a_recorder_takes_the_stream_whole_and_a_transmitter_only_the_burst() {
    let mut run = run();
    let shared = Arc::new(TxShared::default());
    let (air, mut aired) = encoded_for_tests(RATE, &shared);
    let start = run.started;
    run.obey(Command::Attach(Sink::Air(air)), start);
    run.obey(Command::Payload(TxPayload::Frame(vec![0; 480])), start);
    settle(&mut run, start + Duration::from_millis(20));
    assert!(run.produced > 480, "the stream runs past the burst");
    let (keyed, still_keyed) = aired();
    assert_eq!(keyed, 480);
    assert!(!still_keyed, "the burst ended with the frame");
}

#[test]
fn audio_a_burst_lost_is_told_until_the_next_burst() {
    let mut run = run();
    let start = run.started;
    run.obey(Command::Payload(TxPayload::Frame(vec![0; 96_000])), start);
    settle(&mut run, start + TICK);
    assert_eq!(run.shared.fault(), None);

    let stalled = start + Duration::from_secs(4);
    settle(&mut run, stalled);
    assert!(run.shared.fault().is_some(), "the stall went unsaid");
    let ended = stalled + Duration::from_millis(500);
    settle(&mut run, ended);
    settle(&mut run, ended + Duration::from_millis(500));
    settle(&mut run, ended + Duration::from_millis(1_000));
    assert!(!run.on_air);
    assert!(run.shared.fault().is_some(), "it stays until something new");

    let again = ended + Duration::from_millis(1_005);
    run.obey(Command::Payload(TxPayload::Frame(vec![0; 480])), again);
    settle(&mut run, again + TICK);
    assert_eq!(run.shared.fault(), None);
    assert!(run.shared.skipped.load(Ordering::Relaxed) > 0);
}

#[test]
fn held_audio_waits_for_a_prefill_then_flows() {
    let mut run = run();
    let now = run.started;
    let short = (PREFILL_S * RATE) as usize / 3;
    run.obey(Command::Payload(TxPayload::Audio(vec![0.0; short])), now);
    run.release_audio(now);
    assert!(!run.flowing, "keyed before the prefill");
    for _ in 0..3 {
        run.obey(Command::Payload(TxPayload::Audio(vec![0.0; short])), now);
    }
    run.release_audio(now);
    assert!(run.flowing);
}

#[test]
fn audio_that_arrives_late_is_bridged_with_silence() {
    let mut run = run();
    let now = run.started;
    run.obey(Command::Payload(TxPayload::Audio(vec![0.0; 4_800])), now);
    run.release_audio(now);
    run.voiced = 0.0;
    run.bridge(960, now + HANG);
    assert_eq!(run.voiced as i64, 960, "a short gap is covered");
    run.voiced = 0.0;
    run.bridge(960, now + HANG + TICK);
    assert_eq!(
        run.voiced as i64, 0,
        "a gap past the hang time ends the burst"
    );
}

#[test]
fn a_tail_past_the_speech_is_not_owed_as_silence() {
    let carrier = Carrier::default();
    let left = carrier.left.clone();
    let mut run = run_at(RATE, carrier);
    let start = run.started;
    run.obey(Command::Payload(TxPayload::Audio(vec![0.0; 4_800])), start);
    settle(&mut run, start + TICK);
    *left.lock().expect("left") += 48_000;
    let quiet = start + HANG + Duration::from_millis(200);
    settle(&mut run, quiet);
    assert!(run.on_air && run.flowing, "the tail is still going out");
    assert_eq!(run.voiced as i64, 0);
}

#[test]
fn audio_keeps_its_own_clock_under_a_faster_baseband() {
    const RAISE: usize = 5;
    let carrier = Carrier::default();
    let queued = carrier.left.clone();
    let mut run = run_at(RATE * RAISE as f64, carrier);
    let now = run.started;
    let prefill = (PREFILL_S * RATE) as usize;
    run.obey(
        Command::Payload(TxPayload::Audio(vec![0.0; prefill + 1])),
        now,
    );
    run.release_audio(now);
    assert!(run.flowing, "held past the prefill");
    assert_eq!(run.voiced as usize, (prefill + 1) * RAISE);

    run.voiced = 0.0;
    let before = *queued.lock().expect("queue");
    run.bridge(960 * RAISE, now + HANG);
    let bridged = *queued.lock().expect("queue") - before;
    assert_eq!(bridged, 960, "silence is counted in audio samples");
    assert_eq!(run.voiced as usize, 960 * RAISE);
}

#[test]
fn a_message_its_sender_gave_up_on_is_never_sent() {
    let carrier = Carrier::default();
    let queued = carrier.left.clone();
    let mut run = run_at(RATE, carrier);
    let now = run.started;
    for (at, taken) in [(now, true), (now + TICK, false)] {
        let (answer, answered) = mpsc::sync_channel(1);
        let payload = TxPayload::Frame(vec![0; 480]);
        run.obey(
            Command::Message {
                payload,
                by: now,
                answer,
            },
            at,
        );
        assert_eq!(matches!(answered.try_recv(), Ok(Ok(()))), taken);
        assert_eq!(*queued.lock().expect("queue"), 480);
    }
}
