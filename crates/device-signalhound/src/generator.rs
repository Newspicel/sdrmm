use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use sdrmm_device::{
    DeviceError, Direction, DuplexState, RxSink, Sample, SdrDevice, TxStream, lock,
};
use sdrmm_wire::{
    Agc, AgcReach, Capabilities, Coherence, DcArtifact, DeviceSettings, Duplex, ExtraValue,
    GainKind, GainStage, GainValue, NoiseSource, Range, StreamScope,
};

use crate::{
    caps::{INPUT, REFERENCE, reference_setting},
    model::{Reference, Source},
    settings,
    vsg::Generator,
};

/// The output level in dBm of a sample of magnitude one.
pub const LEVEL: &str = GainKind::Tx.name();

const LEVEL_MIN_DBM: f64 = -120.0;
const LEVEL_MAX_DBM: f64 = 10.0;
const RATE_MIN_HZ: f64 = 12.5e3;
const RATE_MAX_HZ: f64 = 54e6;
const STARTUP_CENTER_HZ: f64 = 100e6;
const STARTUP_SAMPLE_RATE_HZ: f64 = 1e6;
const STARTUP_LEVEL_DBM: f64 = -30.0;
/// Silence queued ahead of a burst, so its first samples are not what the output settles on.
const LEAD: Duration = Duration::from_millis(150);
/// How much is handed over at once. A retune waits for at most one of these.
const PACKET: Duration = Duration::from_millis(20);
const PACKET_MIN_PAIRS: usize = 256;
/// How long the API may hold samples back before they play. Measured on a VSG60A: a level
/// change lands about this long after it is asked.
const HELD_BACK: Duration = Duration::from_millis(500);

fn tuning(source: &Source) -> Range {
    let (min, max) = if source.model == "VSG200" {
        (100e3, 20e9)
    } else {
        (30e6, 6e9)
    };
    Range {
        min,
        max,
        step: None,
    }
}

fn level() -> GainStage {
    let range = Range {
        min: LEVEL_MIN_DBM,
        max: LEVEL_MAX_DBM,
        step: Some(1.0),
    };
    GainStage::new(GainKind::Tx, range).with_agc(AgcReach::Never)
}

#[must_use]
pub fn capabilities(source: &Source) -> Capabilities {
    Capabilities {
        freq_ranges: vec![tuning(source)],
        sample_rates: Vec::new(),
        sample_rate_ranges: vec![Range {
            min: RATE_MIN_HZ,
            max: RATE_MAX_HZ,
            step: None,
        }],
        gains: vec![level()],
        antennas: vec![INPUT.to_string()],
        bandwidths: Vec::new(),
        bandwidth_ranges: Vec::new(),
        bandwidth_auto: false,
        bias_tee: false,
        agc: Agc::None,
        extra: vec![reference_setting()],
        ppm: false,
        duplex: Duplex::TxOnly,
        rx_streams: 0,
        tx_streams: 1,
        per_stream: StreamScope::default(),
        directional: None,
        dc_artifact: DcArtifact::Operator,
        hardware_sweep: false,
        coherence: Coherence::None,
        noise_source: NoiseSource::None,
        retune_keeps_phase: false,
        rx_inputs: Vec::new(),
        clean_fraction: None,
        bank: None,
    }
}

fn startup() -> DeviceSettings {
    DeviceSettings {
        center_hz: Some(STARTUP_CENTER_HZ),
        sample_rate: Some(STARTUP_SAMPLE_RATE_HZ),
        antenna: Some(INPUT.to_string()),
        gains: vec![GainValue::new(GainKind::Tx, STARTUP_LEVEL_DBM)],
        extra: vec![ExtraValue {
            name: REFERENCE.to_string(),
            value: Reference::Internal.name().into(),
        }],
        ..DeviceSettings::default()
    }
}

/// One open generator. Closing it ends whatever it still sends.
struct Port {
    api: Arc<dyn Generator>,
    handle: i32,
}

impl Drop for Port {
    fn drop(&mut self) {
        self.api.close(self.handle);
    }
}

/// The rate the generator plays at, shared with the stream so it sizes what it hands over.
#[derive(Default)]
struct Pace(AtomicU64);

impl Pace {
    fn set(&self, rate: f64) {
        self.0.store(rate.to_bits(), Ordering::Release);
    }

    fn rate(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::Acquire))
    }

    fn pairs_in(&self, span: Duration) -> usize {
        (self.rate() * span.as_secs_f64()) as usize
    }

    fn span_of(&self, pairs: usize) -> Duration {
        Duration::try_from_secs_f64(pairs as f64 / self.rate()).unwrap_or(Duration::ZERO)
    }
}

pub struct SignalHoundGenerator {
    port: Arc<Port>,
    capabilities: Capabilities,
    settings: DeviceSettings,
    duplex: Arc<Mutex<DuplexState>>,
    pace: Arc<Pace>,
}

impl SignalHoundGenerator {
    pub fn open(api: Arc<dyn Generator>, source: &Source) -> Result<Self, DeviceError> {
        let handle = api.open(source)?;
        let port = Arc::new(Port { api, handle });
        port.api.tune(handle, STARTUP_CENTER_HZ)?;
        port.api.level(handle, STARTUP_LEVEL_DBM)?;
        let rate = port.api.rate(handle, STARTUP_SAMPLE_RATE_HZ)?;
        let pace = Arc::new(Pace::default());
        pace.set(rate);
        Ok(Self {
            port,
            capabilities: capabilities(source),
            settings: DeviceSettings {
                sample_rate: Some(rate),
                ..startup()
            },
            duplex: Arc::new(Mutex::new(DuplexState::new(Duplex::TxOnly))),
            pace,
        })
    }

    fn validate(&self, delta: &DeviceSettings) -> Result<(), DeviceError> {
        settings::validate_shared(delta, &self.capabilities)?;
        if let Some(rate) = delta.sample_rate
            && !(RATE_MIN_HZ..=RATE_MAX_HZ).contains(&rate)
        {
            return Err(DeviceError::Unsupported(format!(
                "sample_rate {rate} is outside {RATE_MIN_HZ}..{RATE_MAX_HZ}"
            )));
        }
        Ok(())
    }
}

impl SdrDevice for SignalHoundGenerator {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn settings(&self) -> &DeviceSettings {
        &self.settings
    }

    /// The generator takes each setting at once, also while it sends.
    fn apply(&mut self, delta: &DeviceSettings) -> Result<(), DeviceError> {
        let delta = &settings::within(delta, &self.capabilities);
        self.validate(delta)?;
        let changed = settings::changes(delta, &self.settings);
        let (api, handle) = (self.port.api.clone(), self.port.handle);
        if let Some(center_hz) = changed.center_hz {
            api.tune(handle, center_hz)?;
            self.settings.center_hz = Some(center_hz);
        }
        if let Some(level_dbm) = changed.gain(LEVEL) {
            api.level(handle, level_dbm)?;
            self.settings.merge_from(&DeviceSettings {
                gains: changed.gains.clone(),
                ..DeviceSettings::default()
            });
        }
        if let Some(rate) = changed.sample_rate {
            let taken = api.rate(handle, rate)?;
            self.pace.set(taken);
            self.settings.sample_rate = Some(taken);
        }
        let reference = changed
            .extra
            .iter()
            .find(|extra| extra.name == REFERENCE)
            .and_then(|extra| extra.value.as_str())
            .and_then(Reference::named);
        if let Some(reference) = reference {
            api.reference(handle, reference)?;
            self.settings.merge_from(&DeviceSettings {
                extra: changed.extra,
                ..DeviceSettings::default()
            });
        }
        Ok(())
    }

    fn rx_start(&mut self, _sinks: Vec<RxSink>) -> Result<(), DeviceError> {
        Err(DeviceError::Unsupported(
            "a signal generator does not receive".to_string(),
        ))
    }

    fn rx_stop(&mut self) {}

    fn tx_start_channels(&mut self, channels: &[u32]) -> Result<Box<dyn TxStream>, DeviceError> {
        if channels != [0] {
            return Err(DeviceError::Unsupported(format!(
                "this device has 1 tx stream, got channels {channels:?}"
            )));
        }
        lock(&self.duplex).claim(Direction::Tx)?;
        Ok(Box::new(GeneratorTx {
            port: self.port.clone(),
            duplex: self.duplex.clone(),
            pace: self.pace.clone(),
            iq: Vec::new(),
            mid_burst: false,
            played_by: None,
            active: true,
        }))
    }
}

struct GeneratorTx {
    port: Arc<Port>,
    duplex: Arc<Mutex<DuplexState>>,
    pace: Arc<Pace>,
    iq: Vec<f32>,
    mid_burst: bool,
    /// When everything handed over so far would have left the output if it played at once.
    /// The API does not tell how much it still holds, so this is counted from what was sent
    /// and the rate it plays at.
    played_by: Option<Instant>,
    active: bool,
}

impl GeneratorTx {
    fn submit(&mut self) -> Result<(), DeviceError> {
        self.port.api.submit(self.port.handle, &mut self.iq)?;
        let now = Instant::now();
        let from = self.played_by.map_or(now, |end| end.max(now));
        self.played_by = Some(from + self.pace.span_of(self.iq.len() / 2));
        Ok(())
    }

    /// How long the output may still be busy with what it was handed.
    fn left(&self) -> Duration {
        self.played_by.map_or(Duration::ZERO, |end| {
            (end + HELD_BACK).saturating_duration_since(Instant::now())
        })
    }

    fn packet_pairs(&self) -> usize {
        self.pace.pairs_in(PACKET).max(PACKET_MIN_PAIRS)
    }

    fn lead(&mut self) -> Result<(), DeviceError> {
        let packet = self.packet_pairs();
        let mut left = self.pace.pairs_in(LEAD);
        while left > 0 {
            let pairs = left.min(packet);
            self.iq.clear();
            self.iq.resize(2 * pairs, 0.0);
            self.submit()?;
            left -= pairs;
        }
        Ok(())
    }

    fn end_burst(&mut self) -> Result<(), DeviceError> {
        if !self.mid_burst {
            return Ok(());
        }
        self.mid_burst = false;
        self.port.api.flush(self.port.handle, self.left())
    }

    /// Lets the queue play out before the output is cut. The wait is slept here, where no
    /// other generator is held up, and the API then confirms the output is idle.
    fn play_out(&mut self) -> Result<(), DeviceError> {
        if self.played_by.is_none() {
            return Ok(());
        }
        self.end_burst()?;
        std::thread::sleep(self.left());
        self.port.api.settle(self.port.handle)
    }

    fn finish(&mut self, wait: bool) -> Result<(), DeviceError> {
        if !self.active {
            return Ok(());
        }
        self.active = false;
        let played = if wait { self.play_out() } else { Ok(()) };
        let ended = self.port.api.abort(self.port.handle);
        lock(&self.duplex).release(Direction::Tx);
        played.and(ended)
    }
}

impl TxStream for GeneratorTx {
    /// A write waits while the generator has no room, so `timeout` is not needed to pace it.
    fn write_channels(
        &mut self,
        channels: &[&[Sample]],
        _timeout: Duration,
        end_burst: bool,
    ) -> Result<usize, DeviceError> {
        let [samples] = channels else {
            return Err(DeviceError::Unsupported(format!(
                "this device has 1 tx stream, got {} channels",
                channels.len()
            )));
        };
        if !self.active {
            return Err(DeviceError::Io("transmit stream is stopped".to_string()));
        }
        if !samples.is_empty() && !self.mid_burst {
            self.lead()?;
            self.mid_burst = true;
        }
        for chunk in samples.chunks(self.packet_pairs()) {
            self.iq.clear();
            self.iq
                .extend(chunk.iter().flat_map(|sample| [sample.re, sample.im]));
            self.submit()?;
        }
        if end_burst {
            self.end_burst()?;
        }
        Ok(samples.len())
    }

    fn stop(&mut self) -> Result<(), DeviceError> {
        self.finish(true)
    }
}

impl Drop for GeneratorTx {
    fn drop(&mut self) {
        if let Err(error) = self.finish(false) {
            tracing::warn!(%error, "stopping the signal generator");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{FakeBench, Sent, generator, source};

    const WAIT: Duration = Duration::from_millis(100);

    fn opened() -> (Arc<FakeBench>, SignalHoundGenerator) {
        let bench = generator();
        let device = SignalHoundGenerator::open(bench.clone(), &source()).expect("opens");
        (bench, device)
    }

    fn tone(pairs: usize) -> Vec<Sample> {
        vec![Sample::new(0.5, 0.0); pairs]
    }

    fn gain(level_dbm: f64) -> DeviceSettings {
        DeviceSettings {
            gains: vec![GainValue::new(GainKind::Tx, level_dbm)],
            ..DeviceSettings::default()
        }
    }

    #[test]
    fn a_generator_only_sends() {
        let (_, mut device) = opened();
        let caps = device.capabilities().clone();
        assert_eq!(caps.duplex, Duplex::TxOnly);
        assert_eq!((caps.rx_streams, caps.tx_streams), (0, 1));
        assert!(matches!(
            device.rx_start(Vec::new()),
            Err(DeviceError::Unsupported(_))
        ));
    }

    #[test]
    fn each_model_tunes_its_own_range() {
        let top = |model: &str| {
            let source = Source {
                serial: 1,
                model: model.to_string(),
            };
            capabilities(&source).freq_ranges[0]
        };
        assert_eq!((top("VSG60A").min, top("VSG60A").max), (30e6, 6e9));
        assert_eq!((top("VSG200").min, top("VSG200").max), (100e3, 20e9));
    }

    #[test]
    fn it_opens_quiet_and_low() {
        let (bench, device) = opened();
        assert_eq!(
            bench.output().take_sent(),
            vec![
                Sent::Open,
                Sent::Tune(STARTUP_CENTER_HZ),
                Sent::Level(STARTUP_LEVEL_DBM),
                Sent::Rate(STARTUP_SAMPLE_RATE_HZ),
            ]
        );
        assert_eq!(device.settings().gain(LEVEL), Some(STARTUP_LEVEL_DBM));
    }

    #[test]
    fn only_a_changed_setting_reaches_the_generator() {
        let (bench, mut device) = opened();
        bench.output().take_sent();
        device.apply(&gain(-10.0)).expect("level");
        device.apply(&gain(-10.0)).expect("same level");
        device
            .apply(&DeviceSettings {
                center_hz: Some(433.92e6),
                sample_rate: Some(2e6),
                ..DeviceSettings::default()
            })
            .expect("retune");
        assert_eq!(
            bench.output().take_sent(),
            vec![Sent::Level(-10.0), Sent::Tune(433.92e6), Sent::Rate(2e6)]
        );
        assert_eq!(device.settings().gain(LEVEL), Some(-10.0));
        assert_eq!(device.settings().sample_rate, Some(2e6));
    }

    #[test]
    fn what_the_generator_cannot_do_is_refused_before_it_is_asked() {
        let (bench, mut device) = opened();
        bench.output().take_sent();
        let refused = [
            DeviceSettings {
                center_hz: Some(10e6),
                ..DeviceSettings::default()
            },
            DeviceSettings {
                sample_rate: Some(60e6),
                ..DeviceSettings::default()
            },
        ];
        for delta in refused {
            assert!(matches!(
                device.apply(&delta),
                Err(DeviceError::Unsupported(_))
            ));
        }
        assert!(bench.output().take_sent().is_empty());
    }

    #[test]
    fn a_level_past_the_range_is_held_to_its_end() {
        let (bench, mut device) = opened();
        bench.output().take_sent();
        device.apply(&gain(11.0)).expect("a level above the range");
        assert_eq!(device.settings().gain(LEVEL), Some(LEVEL_MAX_DBM));
        device
            .apply(&gain(-130.0))
            .expect("a level below the range");
        assert_eq!(device.settings().gain(LEVEL), Some(LEVEL_MIN_DBM));
        assert_eq!(
            bench.output().take_sent(),
            vec![Sent::Level(LEVEL_MAX_DBM), Sent::Level(LEVEL_MIN_DBM)]
        );
    }

    #[test]
    fn the_reference_is_switched_when_asked() {
        let (bench, mut device) = opened();
        bench.output().take_sent();
        device
            .apply(&DeviceSettings {
                extra: vec![ExtraValue {
                    name: REFERENCE.to_string(),
                    value: "external".into(),
                }],
                ..DeviceSettings::default()
            })
            .expect("reference");
        assert_eq!(bench.output().take_sent(), vec![Sent::Reference(true)]);
    }

    #[test]
    fn a_burst_is_led_in_by_silence_and_flushed_at_its_end() {
        let (bench, mut device) = opened();
        bench.output().take_sent();
        let mut tx = device.tx_start().expect("starts");
        assert_eq!(
            tx.write(&tone(30_000), WAIT, false).expect("writes"),
            30_000
        );
        assert_eq!(tx.write(&tone(10_000), WAIT, true).expect("writes"), 10_000);
        let sent = bench.output().take_sent();
        let silent: usize = sent.iter().map(Sent::silent_pairs).sum();
        let loud: usize = sent.iter().map(Sent::loud_pairs).sum();
        assert_eq!(silent, 150_000);
        assert_eq!(loud, 40_000);
        assert_eq!(sent.first().map(Sent::loud_pairs), Some(0));
        assert_eq!(sent.last(), Some(&Sent::Flush(false)));
        assert!(!sent.contains(&Sent::Flush(true)));

        tx.write(&tone(1_000), WAIT, true).expect("next burst");
        let silent: usize = bench
            .output()
            .take_sent()
            .iter()
            .map(Sent::silent_pairs)
            .sum();
        assert_eq!(silent, 150_000);
    }

    #[test]
    fn stopping_plays_what_is_queued_and_frees_the_output() {
        let (bench, mut device) = opened();
        let mut tx = device.tx_start().expect("starts");
        assert!(matches!(
            device.tx_start(),
            Err(DeviceError::AlreadyStreaming)
        ));
        tx.write(&tone(1_000), WAIT, false).expect("writes");
        bench.output().take_sent();
        tx.stop().expect("stops");
        assert_eq!(
            bench.output().take_sent(),
            vec![Sent::Flush(false), Sent::Flush(true), Sent::Abort]
        );
        assert!(tx.write(&tone(1), WAIT, false).is_err());
        drop(tx);
        assert!(bench.output().take_sent().is_empty());
        assert!(device.tx_start().is_ok());
    }

    #[test]
    fn stopping_after_a_finished_burst_still_plays_it_out() {
        let (bench, mut device) = opened();
        let mut tx = device.tx_start().expect("starts");
        tx.write(&tone(1_000), WAIT, true).expect("writes");
        bench.output().take_sent();
        let started = Instant::now();
        tx.stop().expect("stops");
        assert!(started.elapsed() >= LEAD + HELD_BACK);
        assert_eq!(
            bench.output().take_sent(),
            vec![Sent::Flush(true), Sent::Abort]
        );
    }

    #[test]
    fn stopping_a_stream_that_sent_nothing_only_frees_the_output() {
        let (bench, mut device) = opened();
        let mut tx = device.tx_start().expect("starts");
        bench.output().take_sent();
        tx.stop().expect("stops");
        assert_eq!(bench.output().take_sent(), vec![Sent::Abort]);
    }

    #[test]
    fn what_is_left_to_play_follows_what_was_handed_over() {
        let pace = Arc::new(Pace::default());
        pace.set(1e6);
        assert_eq!(pace.span_of(250_000), Duration::from_millis(250));
        let api = generator();
        let handle = api.open(&source()).expect("opens");
        let mut tx = GeneratorTx {
            port: Arc::new(Port { api, handle }),
            duplex: Arc::new(Mutex::new(DuplexState::new(Duplex::TxOnly))),
            pace,
            iq: vec![0.0; 2_000_000],
            mid_burst: true,
            played_by: None,
            active: false,
        };
        assert_eq!(tx.left(), Duration::ZERO);
        tx.submit().expect("sends");
        tx.submit().expect("sends");
        let left = tx.left();
        let whole = Duration::from_secs(2) + HELD_BACK;
        assert!(left + Duration::from_millis(100) > whole && left <= whole);
    }

    #[test]
    fn a_dropped_stream_ends_the_output_and_a_dropped_device_closes_it() {
        let (bench, mut device) = opened();
        let mut tx = device.tx_start().expect("starts");
        tx.write(&tone(1_000), WAIT, false).expect("writes");
        bench.output().take_sent();
        drop(tx);
        assert_eq!(bench.output().take_sent(), vec![Sent::Abort]);
        drop(device);
        assert_eq!(bench.output().take_sent(), vec![Sent::Close]);
    }
}
