use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{EventContract, KindSpec, NumberSpec, SettingField};
mod model;
#[cfg(any(test, feature = "synth"))]
mod synth;
pub use model::*;
use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_dsp::{Ddc, Decimator, NoiseFloor, SpectrumAnalyzer, design_lowpass};
use sdrmm_modem::morse::{ChunkSink, FIT_MAX, MAX_CHUNK_LEN, MorseReader};
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, DecoderEvent, DecoderFamily};

use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, Tally, check_input_rate,
};

const RATE: f64 = 48_000.0;
const MORSE_RATE: f64 = 8_000.0;
const FFT_SIZE: usize = 4_096;
const FFT_HOP: usize = 2_048;
const TRACK_SEPARATION_HZ: f32 = 180.0;
const MATCH_HZ: f32 = 90.0;
const TRACK_MISSES: u16 = 150;
const CHANNEL_TAPS: usize = 257;
const TRACK_TAPS: usize = 129;
const MAX_SIGNALS: u16 = 128;
const FLOOR_HALF_BINS: usize = 48;
const FLOOR_STRIDE_BINS: usize = 8;
const INIT_HITS: u8 = 6;
const INIT_FRAMES: u8 = 24;
const PROVE_CHUNKS: u8 = 3;
const PROVE_FRAMES: u16 = 240;
/// Marks a track has to put on the one-dot and three-dot lengths before it counts as an operator.
const PROVE_MARKS: u32 = 16;
/// Enough past samples to start a new track at the first frame its carrier showed in.
const HISTORY: usize = FFT_SIZE + INIT_FRAMES as usize * FFT_HOP;
const ECHO_MARGIN_DB: f32 = 6.0;
/// No receiver hears a station this far under the loudest one in its passband; a peak that deep is
/// the analysis window's own skirt, not another operator.
const SPUR_RANGE_DB: f32 = 80.0;
const UNHEARD_FLOOR_DB: f32 = 30.0;
/// Chunks a track holds room for between two looks at what it read. More still land.
const READ_CHUNKS: usize = 16;
/// A spectrum peak stands over the bin either side, so at most every other bin is one.
const MOST_CANDIDATES: usize = FFT_SIZE / 2;

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "cw_skimmer".to_owned(),
    name: "CW skimmer".to_owned(),
    summary: "Every Morse signal in the band at once".to_owned(),
    family: DecoderFamily::AMATEUR,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: 24_000.0,
    input_rate_hz: RATE,
    has_audio: false,
    emits: vec![CwSkimmerSpot::KIND],
    ..ChannelDescriptor::default()
});

/// Chunks of text, each with what it was read at, in room held from the start: taking one
/// allocates nothing.
struct Texts<T> {
    text: String,
    chunks: Vec<(usize, T)>,
}

impl<T: Copy> Texts<T> {
    fn holding(chunks: usize) -> Self {
        Self {
            text: String::with_capacity(chunks * MAX_CHUNK_LEN),
            chunks: Vec::with_capacity(chunks),
        }
    }

    fn clear(&mut self) {
        self.text.clear();
        self.chunks.clear();
    }

    fn push(&mut self, earlier: &str, text: &str, at: T) {
        self.text.push_str(earlier);
        self.text.push_str(text);
        self.chunks.push((self.text.len(), at));
    }

    fn len(&self) -> usize {
        self.chunks.len()
    }

    fn get(&self, index: usize) -> (&str, T) {
        let start = index
            .checked_sub(1)
            .map_or(0, |before| self.chunks[before].0);
        let (end, at) = self.chunks[index];
        (&self.text[start..end], at)
    }
}

impl ChunkSink for Texts<f32> {
    fn chunk(&mut self, earlier: &str, text: &str, wpm: f32) {
        self.push(earlier, text, wpm);
    }
}

/// What a held chunk was read at.
#[derive(Clone, Copy)]
struct Heard {
    offset_hz: f32,
    wpm: f32,
    snr_db: f32,
}

impl Heard {
    fn spot(self, text: &str) -> CwSkimmerSpot {
        CwSkimmerSpot {
            offset_hz: self.offset_hz,
            text: text.to_owned(),
            wpm: self.wpm,
            snr_db: self.snr_db,
        }
    }
}

struct Track {
    frequency_hz: f32,
    snr_db: f32,
    misses: u16,
    age: u16,
    chunks: u8,
    proven: bool,
    held: Texts<Heard>,
    ddc: Ddc,
    filter: Decimator,
    morse: MorseReader,
    mixed: Vec<Complex<f32>>,
    narrow: Vec<Complex<f32>>,
    read: Texts<f32>,
}

impl Track {
    /// An idle track with all the room it reads in.
    fn idle(wpm: Option<f32>) -> Result<Self, ChannelError> {
        let mut ddc = Ddc::new(RATE, MORSE_RATE, 0.0)
            .map_err(|error| ChannelError::InvalidSettings(error.to_string()))?;
        ddc.hold(FFT_SIZE);
        let narrow = ddc.longest_output(FFT_SIZE);
        Ok(Self {
            frequency_hz: 0.0,
            snr_db: 0.0,
            misses: 0,
            age: 0,
            chunks: 0,
            proven: false,
            held: Texts::holding(usize::from(PROVE_CHUNKS)),
            ddc,
            filter: Decimator::new(&design_lowpass(TRACK_TAPS, 250.0 / MORSE_RATE), 1),
            morse: MorseReader::new(MORSE_RATE, wpm),
            mixed: Vec::with_capacity(narrow),
            narrow: Vec::with_capacity(narrow),
            read: Texts::holding(READ_CHUNKS),
        })
    }

    /// Starts over on the carrier at `frequency_hz`, in the room it holds.
    fn restart(&mut self, frequency_hz: f32, snr_db: f32, wpm: Option<f32>) {
        self.frequency_hz = frequency_hz;
        self.snr_db = snr_db;
        self.misses = 0;
        self.age = 0;
        self.chunks = 0;
        self.proven = false;
        self.held.clear();
        self.read.clear();
        self.ddc.reset();
        self.ddc.set_offset(f64::from(frequency_hz));
        self.filter.reset();
        self.morse.restart(wpm);
    }

    fn spent(&self) -> bool {
        !self.proven && (self.chunks >= PROVE_CHUNKS || self.age >= PROVE_FRAMES)
    }

    fn tune(&mut self, frequency_hz: f32, snr_db: f32) {
        self.frequency_hz = self.frequency_hz * 0.8 + frequency_hz * 0.2;
        self.snr_db = self.snr_db * 0.8 + snr_db * 0.2;
        self.ddc.set_offset(f64::from(self.frequency_hz));
        self.misses = 0;
    }

    /// Reads `iq` a block at a time, so the room for one block takes any stretch.
    fn process(&mut self, iq: &[Complex<f32>], out: &mut Vec<CwSkimmerSpot>) {
        for block in iq.chunks(FFT_SIZE) {
            self.ddc.process(block, &mut self.mixed);
            self.filter.process(&self.mixed, &mut self.narrow);
            for sample in &self.narrow {
                self.morse.push(sample.norm(), &mut self.read);
            }
        }
        self.spot(out);
    }

    /// Ends the transmission the track was reading and spots what it read.
    fn end(&mut self, out: &mut Vec<CwSkimmerSpot>) {
        self.morse.end(&mut self.read);
        self.spot(out);
    }

    fn spot(&mut self, out: &mut Vec<CwSkimmerSpot>) {
        for index in 0..self.read.len() {
            let (text, wpm) = self.read.get(index);
            let heard = Heard {
                offset_hz: self.frequency_hz,
                wpm,
                snr_db: self.snr_db,
            };
            self.chunks = self.chunks.saturating_add(1);
            if self.morse.element_fit() <= FIT_MAX && self.morse.marks_scored() >= PROVE_MARKS {
                self.proven = true;
                out.extend((0..self.held.len()).map(|earlier| {
                    let (text, at) = self.held.get(earlier);
                    at.spot(text)
                }));
                self.held.clear();
                out.push(heard.spot(text));
            } else if self.proven || self.chunks >= PROVE_CHUNKS {
                self.held.clear();
            } else {
                self.held.push("", text, heard);
            }
        }
        self.read.clear();
    }
}

struct Pending {
    frequency_hz: f32,
    snr_db: f32,
    hits: u8,
    age: u8,
}

pub struct CwSkimmerChannel {
    bandwidth_hz: f64,
    threshold_db: f32,
    max_signals: u16,
    wpm: Option<f32>,
    analyzer: SpectrumAnalyzer,
    noise: NoiseFloor,
    samples: Vec<Complex<f32>>,
    power: Vec<f32>,
    floor: Vec<f32>,
    ranked: Vec<f32>,
    candidates: Vec<(f32, f32)>,
    pending: Vec<Pending>,
    spots: Vec<CwSkimmerSpot>,
    tracks: Vec<Track>,
    /// Tracks waiting for a carrier: with the ones running, as many as signals are allowed.
    idle: Vec<Track>,
    lost: Tally,
    history: Vec<Complex<f32>>,
    history_at: usize,
    history_len: usize,
}

fn params(settings: &ChannelSettings) -> Result<CwSkimmerParams, ChannelError> {
    sdrmm_decoder::settings_within(settings, cw_skimmer_form)
}

/// A hard-keyed station's key clicks carry its own keying across kilohertz of band, so a weaker
/// track can decode the same characters in the same instant. Two operators never do.
fn publish(spots: &mut Vec<CwSkimmerSpot>, out: &mut ChannelOutputs) {
    spots.sort_unstable_by(|left, right| right.snr_db.total_cmp(&left.snr_db));
    let mut kept = 0;
    for index in 0..spots.len() {
        let echo = spots[..kept].iter().any(|louder| {
            louder.text == spots[index].text
                && louder.snr_db - spots[index].snr_db >= ECHO_MARGIN_DB
        });
        if !echo {
            spots.swap(kept, index);
            kept += 1;
        }
    }
    spots.truncate(kept);
    for spot in spots.drain(..) {
        out.events.push(DecoderEvent::of(&spot));
    }
}

fn pending_limit(max_signals: u16) -> usize {
    usize::from(max_signals) * 4
}

fn spot_limit(max_signals: u16) -> usize {
    usize::from(max_signals) * usize::from(PROVE_CHUNKS + 1)
}

pub(crate) fn occupied_band(params: &CwSkimmerParams) -> (f64, f64) {
    let half = params.bandwidth_hz / 2.0;
    (-half, half)
}

pub(crate) fn channel_filter(params: &CwSkimmerParams) -> FilterSpec {
    FilterSpec::lowpass(CHANNEL_TAPS, params.bandwidth_hz / 2.0)
}

impl CwSkimmerChannel {
    fn configure(&mut self, params: &CwSkimmerParams) -> Result<(), ChannelError> {
        self.bandwidth_hz = params.bandwidth_hz;
        self.threshold_db = params.threshold_db;
        self.max_signals = params.max_signals;
        self.wpm = params.wpm;
        self.pending.clear();
        self.pending.reserve(pending_limit(self.max_signals));
        self.spots.reserve(spot_limit(self.max_signals));
        for track in &mut self.tracks {
            track.morse.set_wpm(params.wpm);
        }
        self.keep_strongest_tracks();
        self.fill_pool()
    }

    /// Holds a track for every signal allowed: the ones running, and idle ones for the rest.
    fn fill_pool(&mut self) -> Result<(), ChannelError> {
        let limit = usize::from(self.max_signals);
        let spare = limit.saturating_sub(self.tracks.len());
        self.tracks.reserve(spare);
        self.idle.truncate(spare);
        self.idle.reserve(limit - self.idle.len());
        while self.idle.len() < spare {
            self.idle.push(Track::idle(self.wpm)?);
        }
        Ok(())
    }

    /// A smaller signal limit keeps the proven stations and, after them, the loudest carriers.
    fn keep_strongest_tracks(&mut self) {
        let limit = usize::from(self.max_signals);
        if self.tracks.len() <= limit {
            return;
        }
        self.tracks.sort_unstable_by(|left, right| {
            right
                .proven
                .cmp(&left.proven)
                .then(right.snr_db.total_cmp(&left.snr_db))
        });
        self.tracks.truncate(limit);
    }

    /// Feeds the tracks up to the next analysis frame and no further, so a station found in a
    /// frame is decoded from the sample after it, however the samples were cut into blocks.
    fn advance(&mut self, iq: &[Complex<f32>]) {
        for track in &mut self.tracks {
            track.process(iq, &mut self.spots);
        }
        self.remember(iq);
        self.samples.extend_from_slice(iq);
        if self.samples.len() == FFT_SIZE {
            self.analyze();
            self.samples.drain(..FFT_HOP);
        }
    }

    fn remember(&mut self, iq: &[Complex<f32>]) {
        let first = iq.len().min(HISTORY - self.history_at);
        let (head, tail) = iq.split_at(first);
        self.history[self.history_at..self.history_at + first].copy_from_slice(head);
        self.history[..tail.len()].copy_from_slice(tail);
        self.history_at = (self.history_at + iq.len()) % HISTORY;
        self.history_len = (self.history_len + iq.len()).min(HISTORY);
    }

    /// Starts track `index` on a carrier first seen `frames` analysis frames ago and feeds it
    /// what was sent since, so the characters keyed while the carrier was being confirmed are
    /// read too.
    fn start(&mut self, index: usize, frequency_hz: f32, snr_db: f32, frames: u8) {
        let track = &mut self.tracks[index];
        track.restart(frequency_hz, snr_db, self.wpm);
        let back = (FFT_SIZE + usize::from(frames) * FFT_HOP).min(self.history_len);
        let start = (self.history_at + HISTORY - back) % HISTORY;
        let first = back.min(HISTORY - start);
        track.process(&self.history[start..start + first], &mut self.spots);
        track.process(&self.history[..back - first], &mut self.spots);
    }

    /// Takes the tracks that lost their carrier or read nothing a hand sent back into the pool.
    fn retire_tracks(&mut self) {
        let mut index = 0;
        while index < self.tracks.len() {
            let track = &self.tracks[index];
            if track.misses < TRACK_MISSES && !track.spent() {
                index += 1;
            } else {
                self.idle.push(self.tracks.remove(index));
            }
        }
    }

    fn band_floor(&mut self) -> f32 {
        self.ranked.clear();
        self.ranked.extend_from_slice(&self.floor);
        let rank = self.ranked.len() * 9 / 10;
        let (_, floor, _) = self.ranked.select_nth_unstable_by(rank, f32::total_cmp);
        *floor
    }

    fn analyze(&mut self) {
        self.analyzer
            .power_db(&self.samples[..FFT_SIZE], &mut self.power);
        let bin_hz = RATE as f32 / FFT_SIZE as f32;
        let centre = FFT_SIZE / 2;
        let half_bins = (self.bandwidth_hz as f32 / 2.0 / bin_hz) as usize;
        let low = centre.saturating_sub(half_bins).max(2);
        let high = (centre + half_bins + 1).min(FFT_SIZE - 2);
        if high <= low {
            return;
        }
        self.noise.estimate(&self.power[low..high], &mut self.floor);
        if self.floor.len() != high - low {
            return;
        }
        let heard_floor = self.band_floor() - UNHEARD_FLOOR_DB;
        self.candidates.clear();
        for index in low..high {
            let power = self.power[index];
            let floor = self.floor[index - low];
            if floor >= heard_floor
                && power >= floor + self.threshold_db
                && power > self.power[index - 1]
                && power >= self.power[index + 1]
                && power - self.power[index - 2].max(self.power[index + 2]) >= 3.0
            {
                self.candidates
                    .push(((index as f32 - centre as f32) * bin_hz, power - floor));
            }
        }
        self.candidates
            .sort_by(|left, right| right.1.total_cmp(&left.1));
        if let Some(&(_, loudest)) = self.candidates.first() {
            self.candidates
                .retain(|&(_, snr)| snr >= loudest - SPUR_RANGE_DB);
        }
        for track in &mut self.tracks {
            track.misses = track.misses.saturating_add(1);
            track.age = track.age.saturating_add(1);
        }
        for entry in &mut self.pending {
            entry.age = entry.age.saturating_add(1);
        }
        for index in 0..self.candidates.len() {
            let (frequency, snr) = self.candidates[index];
            if let Some(track) = self
                .tracks
                .iter_mut()
                .min_by(|left, right| {
                    (left.frequency_hz - frequency)
                        .abs()
                        .total_cmp(&(right.frequency_hz - frequency).abs())
                })
                .filter(|track| (track.frequency_hz - frequency).abs() <= MATCH_HZ)
            {
                track.tune(frequency, snr);
                continue;
            }
            if self
                .tracks
                .iter()
                .any(|track| (track.frequency_hz - frequency).abs() < TRACK_SEPARATION_HZ)
            {
                continue;
            }
            self.confirm(frequency, snr);
        }
        self.pending
            .retain(|entry| entry.hits < INIT_HITS && entry.age < INIT_FRAMES);
        self.retire_tracks();
    }

    /// A single frame's peak is as likely to be the noise the threshold lets through as a station,
    /// so a frequency has to keep showing up before it gets a decoder of its own.
    fn confirm(&mut self, frequency_hz: f32, snr_db: f32) {
        let matched = self
            .pending
            .iter_mut()
            .min_by(|left, right| {
                (left.frequency_hz - frequency_hz)
                    .abs()
                    .total_cmp(&(right.frequency_hz - frequency_hz).abs())
            })
            .filter(|entry| (entry.frequency_hz - frequency_hz).abs() <= MATCH_HZ);
        let entry = if let Some(entry) = matched {
            entry.frequency_hz = entry.frequency_hz * 0.5 + frequency_hz * 0.5;
            entry.snr_db = entry.snr_db.max(snr_db);
            entry.hits = entry.hits.saturating_add(1);
            entry
        } else {
            if self.pending.len() >= pending_limit(self.max_signals) {
                return;
            }
            self.pending.push(Pending {
                frequency_hz,
                snr_db,
                hits: 1,
                age: 0,
            });
            return;
        };
        if entry.hits < INIT_HITS {
            return;
        }
        let (frequency_hz, snr_db, frames) = (entry.frequency_hz, entry.snr_db, entry.age);
        if let Some(track) = self.idle.pop() {
            self.tracks.push(track);
            self.start(self.tracks.len() - 1, frequency_hz, snr_db, frames);
            return;
        }
        let weakest = self
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| !track.proven && track.snr_db < snr_db)
            .min_by(|(_, left), (_, right)| left.snr_db.total_cmp(&right.snr_db))
            .map(|(index, _)| index);
        match weakest {
            Some(index) => self.start(index, frequency_hz, snr_db, frames),
            None => self.lost.skip(1),
        }
    }
}

impl NativeChannel for CwSkimmerChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        let params = &params(&settings)?;
        let mut channel = Self {
            bandwidth_hz: params.bandwidth_hz,
            threshold_db: params.threshold_db,
            max_signals: params.max_signals,
            wpm: params.wpm,
            analyzer: SpectrumAnalyzer::new(FFT_SIZE),
            noise: NoiseFloor::new(FLOOR_HALF_BINS, FLOOR_STRIDE_BINS).holding(FFT_SIZE),
            samples: Vec::with_capacity(FFT_SIZE + FFT_HOP),
            power: vec![0.0; FFT_SIZE],
            floor: Vec::with_capacity(FFT_SIZE),
            ranked: Vec::with_capacity(FFT_SIZE),
            candidates: Vec::with_capacity(MOST_CANDIDATES),
            pending: Vec::with_capacity(pending_limit(params.max_signals)),
            spots: Vec::with_capacity(spot_limit(params.max_signals)),
            tracks: Vec::new(),
            idle: Vec::new(),
            lost: Tally::default(),
            history: vec![Complex::default(); HISTORY],
            history_at: 0,
            history_len: 0,
        };
        channel.fill_pool()?;
        Ok(channel)
    }
}

impl Channel for CwSkimmerChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        let params = &params(&settings)?;
        self.configure(params)
    }

    fn retuned(&mut self, out: &mut ChannelOutputs) {
        self.spots.clear();
        for track in &mut self.tracks {
            track.end(&mut self.spots);
        }
        publish(&mut self.spots, out);
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        self.spots.clear();
        let mut rest = iq;
        while !rest.is_empty() {
            let (now, later) = rest.split_at((FFT_SIZE - self.samples.len()).min(rest.len()));
            self.advance(now);
            rest = later;
        }
        publish(&mut self.spots, out);
        out.book(&mut self.lost);
    }
}

pub(crate) fn cw_skimmer_decoder() -> Native<CwSkimmerParams> {
    let decoder = Native::new::<CwSkimmerChannel>(occupied_band)
        .lossless("its text carries no check")
        .filter(|params| Ok(channel_filter(params)))
        .form(cw_skimmer_form)
        .kinds(cw_skimmer_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.recipes(synth::RECIPES),
        _ => decoder,
    }
}

pub(crate) fn cw_skimmer_form() -> Vec<SettingField> {
    vec![
        SettingField::new(
            "bandwidth_hz",
            "Passband",
            NumberSpec::hz(1_000.0, DESCRIPTOR.bandwidth_hz, 500.0),
        )
        .title("CW skimmer passband"),
        SettingField::new(
            "threshold_db",
            "Acquire",
            NumberSpec::new(3.0, 40.0, 1.0).unit("dB SNR"),
        )
        .title("Carrier threshold above the noise floor"),
        SettingField::new(
            "max_signals",
            "Signals",
            NumberSpec::new(1.0, f64::from(MAX_SIGNALS), 1.0),
        )
        .title("Maximum simultaneous CW signals"),
        SettingField::new(
            "wpm",
            "Speed",
            NumberSpec::new(3.0, 80.0, 1.0).unit("WPM").optional("auto"),
        )
        .title("Morse speed, empty to track each signal"),
    ]
}

fn cw_skimmer_kinds() -> Vec<KindSpec> {
    vec![cw_skimmer_kind()]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use sdrmm_wire::ChannelParams;

    use super::*;

    use sdrmm_decoder_test_support::settings;

    fn channel(params: &CwSkimmerParams) -> Result<CwSkimmerChannel, ChannelError> {
        CwSkimmerChannel::new(
            ChannelCtx::at(RATE),
            settings(ChannelParams::of(params).expect("cw_skimmer settings")),
        )
    }

    #[test]
    fn the_passband_never_reaches_past_what_the_descriptor_advertises() {
        let widest = CwSkimmerParams {
            bandwidth_hz: DESCRIPTOR.bandwidth_hz,
            ..CwSkimmerParams::default()
        };
        let (low, high) = occupied_band(&widest);
        assert!(high - low <= DESCRIPTOR.bandwidth_hz);
        assert!(channel(&widest).is_ok());
        assert!(
            channel(&CwSkimmerParams {
                bandwidth_hz: DESCRIPTOR.bandwidth_hz + 1.0,
                ..CwSkimmerParams::default()
            })
            .is_err()
        );
    }

    fn spots(channel: &mut CwSkimmerChannel, iq: &[Complex<f32>]) -> Vec<CwSkimmerSpot> {
        let mut out = ChannelOutputs::default();
        for chunk in iq.chunks(2_047) {
            channel.process(chunk, &mut out);
        }
        out.events
            .iter()
            .filter_map(DecoderEvent::read::<CwSkimmerSpot>)
            .collect()
    }

    fn loud(mut iq: Vec<Complex<f32>>, snr_db: f32, seed: u32) -> Vec<Complex<f32>> {
        let gain = 10f32.powf(snr_db / 20.0);
        for sample in &mut iq {
            *sample *= gain;
        }
        sdrmm_modem::synth::add_noise(&mut iq, seed, 1.0);
        iq
    }

    #[test]
    fn a_hard_keyed_station_is_the_only_station_its_key_clicks_produce() {
        let iq = loud(
            sdrmm_modem::synth::morse::hard_keyed(
                "VVV VVV CQ DE DL1AAA K VVV VVV CQ DE DL1AAA K",
                20.0,
                3_500.0,
                RATE,
            ),
            55.0,
            7,
        );
        let mut channel = channel(&CwSkimmerParams {
            bandwidth_hz: 16_000.0,
            ..CwSkimmerParams::default()
        })
        .unwrap();
        let all = spots(&mut channel, &iq);
        let heard: String = all
            .iter()
            .filter(|spot| (spot.offset_hz - 3_500.0).abs() <= 150.0)
            .map(|spot| spot.text.as_str())
            .collect();
        assert!(heard.contains("DL1AAA"), "{heard:?}");
        let elsewhere: Vec<(f32, &str)> = all
            .iter()
            .filter(|spot| (spot.offset_hz - 3_500.0).abs() > 150.0)
            .map(|spot| (spot.offset_hz, spot.text.as_str()))
            .collect();
        assert!(
            elsewhere.is_empty(),
            "stations that are not there: {elsewhere:?}"
        );
    }

    #[test]
    fn key_clicks_never_become_a_second_station_even_wide_open() {
        let iq = loud(
            sdrmm_modem::synth::morse::hard_keyed(
                "VVV VVV CQ DE DL1AAA K VVV VVV CQ DE DL1AAA K",
                20.0,
                3_500.0,
                RATE,
            ),
            55.0,
            19,
        );
        let mut channel = channel(&CwSkimmerParams {
            bandwidth_hz: 16_000.0,
            threshold_db: 6.0,
            ..CwSkimmerParams::default()
        })
        .unwrap();
        let all = spots(&mut channel, &iq);
        let heard: String = all
            .iter()
            .filter(|spot| (spot.offset_hz - 3_500.0).abs() <= 150.0)
            .map(|spot| spot.text.as_str())
            .collect();
        assert!(heard.contains("DL1AAA"), "{heard:?}");
        let ghosts: Vec<(f32, &str)> = all
            .iter()
            .filter(|spot| (spot.offset_hz - 3_500.0).abs() > 150.0)
            .map(|spot| (spot.offset_hz, spot.text.as_str()))
            .collect();
        assert!(
            ghosts.is_empty(),
            "key clicks reported as stations: {ghosts:?}"
        );
    }

    #[test]
    fn a_narrow_radio_leaves_no_images_beyond_its_band() {
        let narrow = 12_000.0;
        let iq = loud(
            sdrmm_modem::synth::morse::transmission(
                "CQ DE DL1AAA K CQ DE DL1AAA K",
                22.0,
                -1_300.0,
                narrow,
            ),
            30.0,
            11,
        );
        let mut upsampled = Vec::new();
        Ddc::new(narrow, RATE, 0.0)
            .unwrap()
            .process(&iq, &mut upsampled);
        let mut channel = channel(&CwSkimmerParams::default()).unwrap();
        let all = spots(&mut channel, &upsampled);
        let heard: String = all
            .iter()
            .filter(|spot| (spot.offset_hz + 1_300.0).abs() <= 150.0)
            .map(|spot| spot.text.as_str())
            .collect();
        assert!(heard.contains("DL1AAA"), "{heard:?}");
        let images: Vec<(f32, &str)> = all
            .iter()
            .filter(|spot| spot.offset_hz.abs() > narrow as f32 / 2.0)
            .map(|spot| (spot.offset_hz, spot.text.as_str()))
            .collect();
        assert!(images.is_empty(), "images reported as stations: {images:?}");
    }

    #[test]
    fn two_stations_sending_the_same_words_are_both_reported() {
        let text = "CQ DE TEST K CQ DE TEST K";
        let mut iq = sdrmm_modem::synth::morse::transmission(text, 20.0, -2_000.0, RATE);
        for (destination, source) in iq.iter_mut().zip(sdrmm_modem::synth::morse::transmission(
            text, 20.0, 2_000.0, RATE,
        )) {
            *destination += source;
        }
        let iq = loud(iq, 30.0, 5);
        let mut channel = channel(&CwSkimmerParams {
            bandwidth_hz: 16_000.0,
            ..CwSkimmerParams::default()
        })
        .unwrap();
        let all = spots(&mut channel, &iq);
        for offset in [-2_000.0f32, 2_000.0] {
            let heard: String = all
                .iter()
                .filter(|spot| (spot.offset_hz - offset).abs() <= 150.0)
                .map(|spot| spot.text.as_str())
                .collect();
            assert!(heard.contains("TEST"), "at {offset} Hz: {heard:?}");
        }
    }

    #[test]
    fn a_real_station_takes_the_slot_a_noise_track_is_sitting_on() {
        let mut iq = loud(
            sdrmm_modem::synth::morse::transmission("CQ DE G4BBB K", 22.0, 2_000.0, RATE),
            25.0,
            5,
        );
        iq.extend(sdrmm_modem::synth::silence(RATE as usize));
        let mut channel = channel(&CwSkimmerParams {
            bandwidth_hz: 16_000.0,
            threshold_db: 3.0,
            max_signals: 1,
            wpm: None,
        })
        .unwrap();
        let heard: String = spots(&mut channel, &iq)
            .iter()
            .map(|spot| spot.text.as_str())
            .collect();
        assert!(heard.contains("G4BBB"), "{heard:?}");
    }

    fn applied(params: &CwSkimmerParams) -> ChannelSettings {
        settings(ChannelParams::of(params).expect("cw_skimmer settings"))
    }

    #[test]
    fn a_new_speed_reaches_the_tracks_already_running() {
        let mut channel = channel(&CwSkimmerParams {
            wpm: Some(40.0),
            ..CwSkimmerParams::default()
        })
        .unwrap();
        let track = channel.idle.pop().expect("an idle track");
        channel.tracks.push(track);
        channel.tracks[0].restart(2_000.0, 30.0, channel.wpm);
        channel
            .apply(
                applied(&CwSkimmerParams {
                    wpm: Some(20.0),
                    ..CwSkimmerParams::default()
                }),
                &mut ChannelOutputs::default(),
            )
            .unwrap();
        let iq = loud(
            sdrmm_modem::synth::morse::transmission(
                "CQ CQ DE DL1AAA DL1AAA K CQ DE DL1AAA K",
                20.0,
                2_000.0,
                RATE,
            ),
            30.0,
            5,
        );
        let mut heard = Vec::new();
        for chunk in iq.chunks(2_047) {
            channel.tracks[0].process(chunk, &mut heard);
        }
        let text: String = heard.iter().map(|spot| spot.text.as_str()).collect();
        assert!(text.contains("DL1AAA"), "{text:?}");
        assert!(heard.iter().all(|spot| (spot.wpm - 20.0).abs() < 0.5));
    }

    #[test]
    fn a_smaller_signal_limit_keeps_the_proven_station() {
        let mut channel = channel(&CwSkimmerParams::default()).unwrap();
        let wpm = channel.wpm;
        let mut noise = channel.idle.pop().expect("an idle track");
        noise.restart(-2_000.0, 40.0, wpm);
        let mut station = channel.idle.pop().expect("an idle track");
        station.restart(2_000.0, 12.0, wpm);
        station.proven = true;
        channel.tracks.extend([noise, station]);
        channel
            .apply(
                applied(&CwSkimmerParams {
                    max_signals: 1,
                    ..CwSkimmerParams::default()
                }),
                &mut ChannelOutputs::default(),
            )
            .unwrap();
        assert_eq!(channel.tracks.len(), 1);
        assert!(channel.tracks[0].proven);
    }

    #[test]
    fn an_empty_band_is_reported_empty_even_at_the_loosest_threshold() {
        let iq = loud(vec![Complex::new(0.0, 0.0); RATE as usize * 20], 0.0, 3);
        let mut channel = channel(&CwSkimmerParams {
            threshold_db: 3.0,
            ..CwSkimmerParams::default()
        })
        .unwrap();
        let all = spots(&mut channel, &iq);
        assert!(all.is_empty(), "noise decoded as {all:?}");
    }

    #[test]
    fn a_station_that_starts_after_the_band_was_quiet_still_gets_a_decoder() {
        let mut iq = vec![Complex::new(0.0, 0.0); RATE as usize * 10];
        iq.extend(sdrmm_modem::synth::morse::transmission(
            "CQ DE G4BBB K CQ DE G4BBB K",
            22.0,
            2_000.0,
            RATE,
        ));
        iq.extend(sdrmm_modem::synth::silence(RATE as usize * 2));
        let iq = loud(iq, 25.0, 11);
        let mut channel = channel(&CwSkimmerParams::default()).unwrap();
        let heard: String = spots(&mut channel, &iq)
            .iter()
            .filter(|spot| (spot.offset_hz - 2_000.0).abs() <= 150.0)
            .map(|spot| spot.text.as_str())
            .collect();
        assert!(heard.contains("G4BBB"), "{heard:?}");
    }

    #[test]
    fn a_retune_spots_the_word_each_station_was_sending() {
        let iq = loud(
            sdrmm_modem::synth::morse::transmission("VVV VVV CQ DE DL1AAA", 20.0, 1_500.0, RATE),
            30.0,
            5,
        );
        let mut channel = channel(&CwSkimmerParams::default()).unwrap();
        let before: String = spots(&mut channel, &iq[..iq.len() * 9 / 10])
            .iter()
            .map(|spot| spot.text.as_str())
            .collect();
        let mut out = ChannelOutputs::default();
        channel.retuned(&mut out);
        let cut: String = out
            .events
            .iter()
            .filter_map(DecoderEvent::read::<CwSkimmerSpot>)
            .map(|spot| spot.text)
            .collect();
        assert!(cut.contains("DL1"), "read {before:?}, then {cut:?}");
    }

    #[test]
    fn decodes_two_cw_signals_in_the_same_passband() {
        let first =
            sdrmm_modem::synth::morse::transmission("VVV VVV CQ DE DL1AAA K", 18.0, -3_500.0, RATE);
        let second =
            sdrmm_modem::synth::morse::transmission("VVV VVV CQ DE G4BBB K", 27.0, 4_200.0, RATE);
        let length = first.len().max(second.len()) + RATE as usize * 4;
        let mut iq = vec![Complex::new(0.0, 0.0); length];
        for (destination, source) in iq.iter_mut().zip(first) {
            *destination += source * 0.55;
        }
        for (destination, source) in iq.iter_mut().zip(second) {
            *destination += source * 0.35;
        }
        sdrmm_modem::synth::add_noise(&mut iq, 17, 0.002);
        let mut channel = CwSkimmerChannel::new(
            ChannelCtx::at(RATE),
            settings(
                ChannelParams::of(&CwSkimmerParams {
                    bandwidth_hz: 16_000.0,
                    threshold_db: 8.0,
                    max_signals: 8,
                    wpm: None,
                })
                .expect("cw_skimmer settings"),
            ),
        )
        .unwrap();
        let mut out = ChannelOutputs::default();
        for chunk in iq.chunks(2_047) {
            channel.process(chunk, &mut out);
        }
        let spots = out
            .events
            .iter()
            .filter_map(DecoderEvent::read::<CwSkimmerSpot>)
            .collect::<Vec<_>>();
        let first_text = spots
            .iter()
            .filter(|spot| spot.offset_hz < 0.0)
            .map(|spot| spot.text.as_str())
            .collect::<String>();
        let second_text = spots
            .iter()
            .filter(|spot| spot.offset_hz > 0.0)
            .map(|spot| spot.text.as_str())
            .collect::<String>();
        assert!(first_text.contains("DL1AAA"), "{first_text:?}");
        assert!(second_text.contains("G4BBB"), "{second_text:?}");
    }
}
