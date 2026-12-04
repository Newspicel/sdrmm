use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use sdrmm_device::{LaneEvent, SinkItem};

use super::*;

const TUNE_HZ: f64 = 100e6;
const RETUNE_HZ: f64 = 433.92e6;
const FM_BAND_HZ: f64 = 98e6;
const FM_BAND_RATE_HZ: f64 = 20e6;
const FM_STATION_RATE_HZ: f64 = 312_500.0;
const FM_STATION_OFFSET_HZ: f64 = 50e3;
const BASE_GAIN_DB: f64 = 0.0;
const GAIN_STEP_DB: f64 = 10.0;
const LEVEL_TOLERANCE_DB: f64 = 3.0;
const TONE_TOLERANCE_HZ: f64 = 40e3;
const SETTLE: Duration = Duration::from_millis(500);
const LISTEN: Duration = Duration::from_secs(2);
const DELIVERED_AT_LEAST: f64 = 0.9;

#[derive(Default)]
struct Heard {
    samples: AtomicU64,
    gaps: AtomicU64,
    power_bits: AtomicU64,
    turn_bits: AtomicU64,
}

impl Heard {
    fn sink(self: &Arc<Self>) -> RxSink {
        let heard = self.clone();
        RxSink::with_items(
            move |item| match item {
                SinkItem::Samples { samples, .. } => heard.hear(samples),
                SinkItem::Event(LaneEvent::Uncertain { .. }) => {
                    heard.gaps.fetch_add(1, Ordering::AcqRel);
                }
                SinkItem::Event(_) => {}
            },
            |error| panic!("the stream failed: {error}"),
        )
    }

    fn hear(&self, samples: &[sdrmm_device::Sample]) {
        let power = samples.iter().map(|s| f64::from(s.norm_sqr())).sum::<f64>()
            / samples.len().max(1) as f64;
        let turn = samples
            .windows(2)
            .map(|pair| pair[1] * pair[0].conj())
            .sum::<sdrmm_device::Sample>()
            .arg();
        self.power_bits.store(power.to_bits(), Ordering::Release);
        self.turn_bits
            .store(f64::from(turn).to_bits(), Ordering::Release);
        self.samples
            .fetch_add(samples.len() as u64, Ordering::AcqRel);
    }

    fn samples(&self) -> u64 {
        self.samples.load(Ordering::Acquire)
    }

    fn gaps(&self) -> u64 {
        self.gaps.load(Ordering::Acquire)
    }

    fn level_dbfs(&self) -> f64 {
        10.0 * f64::from_bits(self.power_bits.load(Ordering::Acquire)).log10()
    }

    /// Where the power of the last block sits against the centre, from its mean phase step.
    fn offset_hz(&self, rate: f64) -> f64 {
        f64::from_bits(self.turn_bits.load(Ordering::Acquire)) * rate / std::f64::consts::TAU
    }
}

const GENERATOR_KEY: &str = "vsg-";

/// The one analyser attached, or of several the one `SDRMM_SIGNALHOUND_KEY` names.
fn open_through_the_driver() -> Box<dyn SdrDevice> {
    let driver = SignalHoundDriver::new();
    let wanted = std::env::var("SDRMM_SIGNALHOUND_KEY").ok();
    let found: Vec<DeviceInfo> = driver
        .probe()
        .into_iter()
        .filter(|info| !info.key.starts_with(GENERATOR_KEY))
        .filter(|info| wanted.as_ref().is_none_or(|key| *key == info.key))
        .collect();
    assert_eq!(
        found.len(),
        1,
        "attach one analyser or name one in SDRMM_SIGNALHOUND_KEY: {found:?}"
    );
    println!("{}", found[0].label);
    driver.open(&found[0]).expect("open the analyser")
}

fn open_the_generator() -> Box<dyn SdrDevice> {
    let driver = SignalHoundDriver::new();
    let found: Vec<DeviceInfo> = driver
        .probe()
        .into_iter()
        .filter(|info| info.key.starts_with(GENERATOR_KEY))
        .collect();
    assert_eq!(found.len(), 1, "attach exactly one generator: {found:?}");
    println!("{}", found[0].label);
    driver.open(&found[0]).expect("open the generator")
}

fn tuned(center_hz: f64) -> DeviceSettings {
    DeviceSettings {
        center_hz: Some(center_hz),
        ..DeviceSettings::default()
    }
}

fn rated(sample_rate: f64) -> DeviceSettings {
    DeviceSettings {
        sample_rate: Some(sample_rate),
        ..DeviceSettings::default()
    }
}

fn gain(value_db: f64) -> DeviceSettings {
    DeviceSettings {
        gains: vec![GainValue {
            stage: GAIN.to_string(),
            value_db,
        }],
        ..DeviceSettings::default()
    }
}

/// Samples and gaps heard over [`LISTEN`], once the stream has settled.
fn listen(heard: &Heard) -> (u64, u64, Duration) {
    std::thread::sleep(SETTLE);
    let (samples, gaps, started) = (heard.samples(), heard.gaps(), Instant::now());
    std::thread::sleep(LISTEN);
    (
        heard.samples() - samples,
        heard.gaps() - gaps,
        started.elapsed(),
    )
}

#[test]
#[ignore = "requires one idle Signal Hound analyser and its API"]
fn connected_analyser_is_listed_with_its_model_and_limits() {
    let check = SignalHoundDriver::new().health().expect("a check");
    println!("{}", check.detail);
    let device = open_through_the_driver();
    let caps = device.capabilities();
    println!(
        "tunes {} to {} Hz at {:?} S/s",
        caps.freq_ranges[0].min, caps.freq_ranges[0].max, caps.sample_rates
    );
    assert!(!caps.sample_rates.is_empty());
}

#[test]
#[ignore = "requires one idle Signal Hound analyser and its API"]
fn connected_analyser_delivers_every_rate_without_loss() {
    let mut device = open_through_the_driver();
    device.apply(&tuned(TUNE_HZ)).expect("tune");
    for rate in device.capabilities().sample_rates.clone() {
        device.apply(&rated(rate)).expect("rate");
        let heard = Arc::new(Heard::default());
        device.rx_start(vec![heard.sink()]).expect("start");
        let (samples, gaps, elapsed) = listen(&heard);
        device.rx_stop();
        let wanted = rate * elapsed.as_secs_f64();
        println!("{rate} S/s: {samples} of {wanted:.0} samples, {gaps} gaps");
        assert_eq!(gaps, 0, "{rate} S/s lost samples");
        assert!(
            samples as f64 >= wanted * DELIVERED_AT_LEAST,
            "{rate} S/s delivered {samples} of {wanted:.0}"
        );
    }
}

#[test]
#[ignore = "requires one idle Signal Hound analyser and its API"]
fn connected_analyser_retunes_and_changes_rate_while_streaming() {
    let mut device = open_through_the_driver();
    device.apply(&tuned(TUNE_HZ)).expect("tune");
    let heard = Arc::new(Heard::default());
    device.rx_start(vec![heard.sink()]).expect("start");
    std::thread::sleep(SETTLE);
    let started = Instant::now();
    device.apply(&tuned(RETUNE_HZ)).expect("retune");
    println!("a retune took {:?}", started.elapsed());
    assert_eq!(device.settings().center_hz, Some(RETUNE_HZ));
    let (samples, _, _) = listen(&heard);
    assert!(samples > 0, "the stream stopped after a retune");
    assert_eq!(heard.gaps(), 1, "the restart is booked as one gap");
    let rates = &device.capabilities().sample_rates;
    let new_rate = rates[rates.len() - 3];
    device.apply(&rated(new_rate)).expect("rate");
    assert_eq!(device.settings().sample_rate, Some(new_rate));
    let (samples, _, elapsed) = listen(&heard);
    device.rx_stop();
    assert!(
        samples as f64 >= new_rate * elapsed.as_secs_f64() * DELIVERED_AT_LEAST,
        "the stream did not come back at the new rate: {samples}"
    );
}

#[test]
#[ignore = "requires one idle Signal Hound analyser, its API and FM broadcast on its input"]
fn connected_analyser_gain_moves_the_level_by_as_much_while_streaming() {
    let mut device = open_through_the_driver();
    device
        .apply(&DeviceSettings {
            sample_rate: Some(FM_BAND_RATE_HZ),
            ..tuned(FM_BAND_HZ)
        })
        .expect("tune");
    let heard = Arc::new(Heard::default());
    device.rx_start(vec![heard.sink()]).expect("start");
    let mut levels = Vec::new();
    for step in 0..3 {
        device
            .apply(&gain(BASE_GAIN_DB + f64::from(step) * GAIN_STEP_DB))
            .expect("gain");
        std::thread::sleep(SETTLE);
        levels.push(heard.level_dbfs());
    }
    device.rx_stop();
    println!("levels in {GAIN_STEP_DB} dB gain steps: {levels:?} dBFS");
    for pair in levels.windows(2) {
        assert!(
            (pair[1] - pair[0] - GAIN_STEP_DB).abs() < LEVEL_TOLERANCE_DB,
            "a {GAIN_STEP_DB} dB gain step moved the level from {} to {} dBFS",
            pair[0],
            pair[1]
        );
    }
}

/// Set `SDRMM_SIGNALHOUND_FM_HZ` to a strong FM station. Tuned below it the station must sit
/// above the centre, and tuned above it below: swapped I and Q would mirror both.
#[test]
#[ignore = "requires one idle Signal Hound analyser, its API and a strong FM station"]
fn connected_analyser_keeps_a_station_on_its_side_of_the_centre() {
    let station: f64 = std::env::var("SDRMM_SIGNALHOUND_FM_HZ")
        .expect("SDRMM_SIGNALHOUND_FM_HZ")
        .parse()
        .expect("a frequency in Hz");
    let mut device = open_through_the_driver();
    device.apply(&rated(FM_STATION_RATE_HZ)).expect("rate");
    for offset in [FM_STATION_OFFSET_HZ, -FM_STATION_OFFSET_HZ] {
        device.apply(&tuned(station - offset)).expect("tune");
        let heard = Arc::new(Heard::default());
        device.rx_start(vec![heard.sink()]).expect("start");
        std::thread::sleep(SETTLE);
        let seen = heard.offset_hz(FM_STATION_RATE_HZ);
        device.rx_stop();
        println!("tuned {offset} Hz below the station: power sits at {seen:.0} Hz");
        assert!(
            (seen - offset).abs() < TONE_TOLERANCE_HZ,
            "the station sits at {seen:.0} Hz, not {offset} Hz"
        );
    }
}

const BENCH_HZ: f64 = 1e9;
const BENCH_RATE_HZ: f64 = 1e6;
const BENCH_TONE_HZ: f64 = 100e3;
const BENCH_SHIFT_HZ: f64 = 200e3;
const BENCH_LEVELS_DBM: [f64; 3] = [-20.0, -40.0, -60.0];
const BENCH_GAIN_DB: f64 = 20.0;
const BENCH_TONE_TOLERANCE_HZ: f64 = 5e3;
const BENCH_STEP_TOLERANCE_DB: f64 = 1.5;
const BENCH_QUIET_BELOW_DB: f64 = 20.0;
const BENCH_BLOCK: usize = 20_000;
const BENCH_WRITE: Duration = Duration::from_secs(1);
const BENCH_LOUD_DBM: f64 = 0.0;
const BENCH_LEVEL_WAIT: Duration = Duration::from_secs(5);
const BENCH_POLL: Duration = Duration::from_millis(10);
const BENCH_FINE_STEP_DB: f64 = 1.0;
const BENCH_FINE_TOLERANCE_DB: f64 = 0.5;

/// A tone [`BENCH_TONE_HZ`] above the generator's centre, sent until dropped.
struct Sender {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Sender {
    fn start(generator: &mut dyn SdrDevice) -> Self {
        let mut tx = generator.tx_start().expect("start sending");
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopped = stop.clone();
        let step = std::f64::consts::TAU * BENCH_TONE_HZ / BENCH_RATE_HZ;
        let thread = std::thread::spawn(move || {
            let mut index = 0u64;
            while !stopped.load(Ordering::Acquire) {
                let block: Vec<sdrmm_device::Sample> = (0..BENCH_BLOCK as u64)
                    .map(|n| {
                        let phase = step * (index + n) as f64;
                        sdrmm_device::Sample::new(phase.cos() as f32, phase.sin() as f32)
                    })
                    .collect();
                index += BENCH_BLOCK as u64;
                tx.write(&block, BENCH_WRITE, false).expect("write");
            }
            tx.stop().expect("stop sending");
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.join().expect("the sender ended cleanly");
        }
    }
}

fn level(level_dbm: f64) -> DeviceSettings {
    DeviceSettings {
        gains: vec![GainValue::new(sdrmm_wire::GainKind::Tx, level_dbm)],
        ..DeviceSettings::default()
    }
}

/// The analyser on the generator's frequency, with the rate it took.
fn bench_listener() -> (Box<dyn SdrDevice>, f64) {
    let mut analyser = open_through_the_driver();
    let rate = analyser
        .capabilities()
        .sample_rates
        .iter()
        .copied()
        .find(|rate| *rate >= BENCH_RATE_HZ)
        .expect("a rate that holds the tone");
    analyser
        .apply(&DeviceSettings {
            sample_rate: Some(rate),
            ..tuned(BENCH_HZ)
        })
        .expect("tune the analyser");
    analyser.apply(&gain(BENCH_GAIN_DB)).expect("gain");
    (analyser, rate)
}

fn bench_generator() -> Box<dyn SdrDevice> {
    let mut generator = open_the_generator();
    generator
        .apply(&DeviceSettings {
            sample_rate: Some(BENCH_RATE_HZ),
            ..tuned(BENCH_HZ)
        })
        .expect("tune the generator");
    generator.apply(&level(BENCH_LEVELS_DBM[0])).expect("level");
    generator
}

/// How long the level read took to come within reach of `wanted_dbm`, up to [`BENCH_LEVEL_WAIT`].
fn wait_for_level(heard: &Heard, wanted_dbm: Option<f64>) -> Duration {
    let started = Instant::now();
    let Some(wanted) = wanted_dbm else {
        return started.elapsed();
    };
    while started.elapsed() < BENCH_LEVEL_WAIT {
        let dbm = heard.level_dbfs() - BENCH_GAIN_DB;
        if (dbm - wanted).abs() < BENCH_STEP_TOLERANCE_DB {
            break;
        }
        std::thread::sleep(BENCH_POLL);
    }
    started.elapsed()
}

/// Wire the generator's output to the analyser's input through at least 9 dB.
#[test]
#[ignore = "requires a Signal Hound generator cabled to an analyser through an attenuator"]
fn bench_tone_arrives_on_its_side_at_the_level_set_and_ends_with_the_stream() {
    let mut generator = bench_generator();
    let (mut analyser, rate) = bench_listener();
    let heard = Arc::new(Heard::default());
    analyser.rx_start(vec![heard.sink()]).expect("start");
    std::thread::sleep(SETTLE);
    let idle_dbm = heard.level_dbfs() - BENCH_GAIN_DB;
    let sender = Sender::start(generator.as_mut());
    let mut read: Vec<f64> = Vec::new();
    for set in BENCH_LEVELS_DBM {
        generator.apply(&level(set)).expect("level while sending");
        let wanted = read.first().map(|first| first + set - BENCH_LEVELS_DBM[0]);
        let took = wait_for_level(&heard, wanted);
        std::thread::sleep(SETTLE);
        let seen = heard.offset_hz(rate);
        let dbm = heard.level_dbfs() - BENCH_GAIN_DB;
        println!("set {set} dBm: read {dbm:.1} dBm at {seen:.0} Hz, level arrived after {took:?}");
        read.push(dbm);
        if set == BENCH_LEVELS_DBM[0] {
            assert!(
                (seen - BENCH_TONE_HZ).abs() < BENCH_TONE_TOLERANCE_HZ,
                "the tone sits at {seen:.0} Hz, not {BENCH_TONE_HZ} Hz"
            );
        }
    }
    drop(sender);
    std::thread::sleep(SETTLE);
    let after_dbm = heard.level_dbfs() - BENCH_GAIN_DB;
    analyser.rx_stop();
    println!("idle {idle_dbm:.1} dBm, after the stream {after_dbm:.1} dBm");
    let step = BENCH_LEVELS_DBM[1] - BENCH_LEVELS_DBM[0];
    assert!(
        (read[1] - read[0] - step).abs() < BENCH_STEP_TOLERANCE_DB,
        "a {step} dB step read as {} dB",
        read[1] - read[0]
    );
    assert!(
        after_dbm < read[1] - BENCH_QUIET_BELOW_DB,
        "the output still carries {after_dbm:.1} dBm after the stream"
    );
}

#[test]
#[ignore = "requires a Signal Hound generator cabled to an analyser through an attenuator"]
fn bench_generator_retunes_while_it_sends() {
    let mut generator = bench_generator();
    let (mut analyser, rate) = bench_listener();
    let heard = Arc::new(Heard::default());
    analyser.rx_start(vec![heard.sink()]).expect("start");
    let sender = Sender::start(generator.as_mut());
    std::thread::sleep(SETTLE);
    let started = Instant::now();
    generator
        .apply(&tuned(BENCH_HZ + BENCH_SHIFT_HZ))
        .expect("retune while sending");
    println!("a retune took {:?}", started.elapsed());
    std::thread::sleep(SETTLE);
    let seen = heard.offset_hz(rate);
    drop(sender);
    analyser.rx_stop();
    let wanted = BENCH_TONE_HZ + BENCH_SHIFT_HZ;
    assert!(
        (seen - wanted).abs() < BENCH_TONE_TOLERANCE_HZ,
        "the tone sits at {seen:.0} Hz, not {wanted} Hz"
    );
}

#[test]
#[ignore = "requires a Signal Hound generator cabled to an analyser through an attenuator"]
fn bench_gain_inside_a_level_step_moves_the_level_and_keeps_the_stream_whole() {
    let mut generator = bench_generator();
    generator.apply(&level(BENCH_LEVELS_DBM[1])).expect("level");
    let mut analyser = open_through_the_driver();
    analyser.apply(&tuned(BENCH_HZ)).expect("tune");
    analyser.apply(&gain(BASE_GAIN_DB)).expect("gain");
    let heard = Arc::new(Heard::default());
    analyser.rx_start(vec![heard.sink()]).expect("start");
    let _sender = Sender::start(generator.as_mut());
    std::thread::sleep(SETTLE);
    let mut levels = vec![heard.level_dbfs()];
    for step in 1..5 {
        analyser
            .apply(&gain(BASE_GAIN_DB + f64::from(step) * BENCH_FINE_STEP_DB))
            .expect("gain");
        std::thread::sleep(SETTLE);
        levels.push(heard.level_dbfs());
    }
    println!("levels in {BENCH_FINE_STEP_DB} dB gain steps: {levels:?} dBFS");
    assert_eq!(heard.gaps(), 0, "a gain inside a level step restarted");
    for pair in levels.windows(2) {
        assert!(
            (pair[1] - pair[0] - BENCH_FINE_STEP_DB).abs() < BENCH_FINE_TOLERANCE_DB,
            "a {BENCH_FINE_STEP_DB} dB gain step moved the level from {} to {} dBFS",
            pair[0],
            pair[1]
        );
    }
    analyser.apply(&gain(BASE_GAIN_DB + 5.0)).expect("gain");
    std::thread::sleep(SETTLE);
    assert_eq!(heard.gaps(), 1, "a new level step is one restart");
    analyser.rx_stop();
}

fn adc_overloaded(analyser: &dyn SdrDevice) -> bool {
    analyser
        .readouts()
        .expect("readouts")
        .iter()
        .any(|readout| {
            matches!(
                readout.value,
                sdrmm_wire::ReadoutValue::Flag { on: true, .. }
            )
        })
}

#[test]
#[ignore = "requires a Signal Hound generator cabled to an analyser through an attenuator"]
fn bench_overdrive_lights_the_adc_readout() {
    let mut generator = bench_generator();
    let mut analyser = open_through_the_driver();
    let most = analyser.capabilities().gains[0].range.max;
    analyser.apply(&tuned(BENCH_HZ)).expect("tune");
    analyser.apply(&gain(most)).expect("gain");
    let heard = Arc::new(Heard::default());
    analyser.rx_start(vec![heard.sink()]).expect("start");
    let _sender = Sender::start(generator.as_mut());
    std::thread::sleep(SETTLE);
    assert!(
        !adc_overloaded(analyser.as_ref()),
        "overloaded at a low level"
    );
    generator.apply(&level(BENCH_LOUD_DBM)).expect("level");
    std::thread::sleep(SETTLE);
    let loud = adc_overloaded(analyser.as_ref());
    println!(
        "{BENCH_LOUD_DBM} dBm at {most} dB gain reads {:.1} dBFS",
        heard.level_dbfs()
    );
    generator.apply(&level(BENCH_LEVELS_DBM[2])).expect("level");
    std::thread::sleep(SETTLE);
    let quiet = adc_overloaded(analyser.as_ref());
    analyser.rx_stop();
    assert!(loud, "the overdriven input did not light the readout");
    assert!(!quiet, "the readout stayed lit after the level fell");
}
