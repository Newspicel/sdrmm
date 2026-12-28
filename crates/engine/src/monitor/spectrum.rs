mod decoder;
mod detect;

use std::collections::VecDeque;

use decoder::Decoder;
use num_complex::Complex;
use sdrmm_wire::{
    DecoderEvent, IdentSignal, Modulation, SpectrumMonitorNode, Transmission, TransmissionState,
};

use sdrmm_decoder::signal_id::Identifier;
use sdrmm_decoder::{ChannelError, catalog::Catalog};
use sdrmm_dsp::measure::detect::Band;

use crate::runtime::MAX_DSP_BLOCK;

const MAX_TRACKS: usize = 32;
const MAX_HISTORY_SAMPLES: usize = 8 * 1024 * 1024;
const HANG_SECONDS: f64 = 0.3;
/// How long an audio clip runs before the transmission is cut and the clip handed over. A track
/// without audio is not cut: its decoded events are the live view.
const SEGMENT_SECONDS: f64 = 30.0;
const IDENTIFY_SECONDS: f64 = 0.6;
/// How often an unconfirmed track is identified again, at first and at most. The interval
/// doubles while the answer stays the same: each look reads `IDENTIFY_SECONDS` of IQ.
const REFRESH_SECONDS: f64 = 0.2;
const MAX_REFRESH_SECONDS: f64 = 3.2;
const REJECT_SECONDS: f64 = 1.0;
/// How many times a spot's hold doubles while it keeps failing identification: a weak carrier
/// or spur that never identifies is retried every 32 s, not every second.
const MAX_STRIKES: u32 = 5;
/// How long a spot that stopped failing keeps its strikes.
const FORGET_SECONDS: f64 = 60.0;
const RETRY_GAIN_DB: f32 = 6.0;
const MAX_REJECTED: usize = 512;
/// How far, as a share of its bandwidth, a signal drifts before its decoders retune. Smaller
/// steps are the estimate's own jitter, which breaks an OFDM decoder's frequency lock.
const RETUNE_FRACTION: f64 = 0.05;
/// Retained samples all decoders that are behind read together per live sample, so signals that
/// start at once cost a steady share of the core instead of one stall.
const CATCH_UP: usize = 16;
/// How much a decoder reads at once when its track must be closed now.
const DRAIN_BLOCK: usize = 1 << 16;

pub struct MonitorOutput {
    pub transmission: u64,
    pub frequency_hz: f64,
    pub event: DecoderEvent,
    pub audio: Vec<i16>,
}

struct Track {
    id: u64,
    signal: IdentSignal,
    segment: u64,
    last_seen: u64,
    decoders: Vec<Decoder>,
    choices: VecDeque<String>,
    trial_at: u64,
    identified_at: u64,
    refresh_seconds: f64,
    band: Band,
    tuned_hz: f64,
    tried: Vec<String>,
    error: Option<String>,
    /// Where the signal ended, while its decoders still read up to there.
    ending: Option<u64>,
}

impl Track {
    fn goal(&self, end: u64) -> u64 {
        self.ending.unwrap_or(end)
    }

    /// How many decoders have retained samples left to read, now that `end` is live.
    fn behind(&self, end: u64) -> usize {
        let goal = self.goal(end);
        self.decoders
            .iter()
            .filter(|decoder| decoder.at < goal)
            .count()
    }
}

/// A band no track covers, waiting to be identified.
struct Look {
    band: Band,
    faint: bool,
    /// The `len` samples before `end` are the last it was seen in.
    end: u64,
    len: usize,
}

struct Rejected {
    frequency_hz: f64,
    bandwidth_hz: f64,
    snr_db: f32,
    until: u64,
    strikes: u32,
}

fn same_signal(frequency_hz: f64, bandwidth_hz: f64, band_hz: f64, band_width_hz: f64) -> bool {
    (frequency_hz - band_hz).abs() < ((bandwidth_hz + band_width_hz) * 0.4).max(1500.0)
}

pub struct SpectrumMonitor {
    settings: SpectrumMonitorNode,
    rate: f64,
    center: f64,
    next: Option<u64>,
    next_id: u64,
    window: Vec<Complex<f32>>,
    history: VecDeque<Complex<f32>>,
    history_capacity: usize,
    recent: Vec<Complex<f32>>,
    detector: detect::Detector,
    tracks: Vec<Track>,
    waiting: VecDeque<Look>,
    /// How many more bands may be identified before the next samples.
    looks: usize,
    /// Whether decoders that are behind may read more than live samples.
    hurry: bool,
    rejected: Vec<Rejected>,
    overloaded: bool,
    clipping: bool,
    catalog: Catalog,
    identifier: Identifier,
}

impl SpectrumMonitor {
    pub fn new(
        rate: f64,
        center: f64,
        settings: SpectrumMonitorNode,
    ) -> Result<Self, ChannelError> {
        if !settings.valid() {
            return Err(ChannelError::InvalidSettings(
                "monitor needs confidence between 0 and 1 and start below stop".to_owned(),
            ));
        }
        if !rate.is_finite() || !(8000.0..=64_000_000.0).contains(&rate) || !center.is_finite() {
            return Err(ChannelError::InvalidSettings(
                "monitor requires 8 kHz to 64 MHz IQ and a finite center".to_owned(),
            ));
        }
        let history_capacity = ((rate * 2.0) as usize).clamp(4096, MAX_HISTORY_SAMPLES);
        Ok(Self {
            settings,
            rate,
            center,
            next: None,
            next_id: 1,
            window: Vec::with_capacity((rate * 0.1) as usize),
            history: VecDeque::with_capacity(history_capacity + MAX_DSP_BLOCK),
            history_capacity,
            recent: Vec::new(),
            detector: detect::Detector::new(rate),
            tracks: Vec::new(),
            waiting: VecDeque::new(),
            looks: usize::MAX,
            hurry: true,
            rejected: Vec::with_capacity(MAX_REJECTED),
            overloaded: false,
            clipping: false,
            catalog: Catalog::registered(),
            identifier: Identifier::new(),
        })
    }

    /// Reads samples and identifies all it finds in them at once.
    pub fn process(&mut self, iq: &[Complex<f32>], start: u64) -> Vec<MonitorOutput> {
        self.looks = usize::MAX;
        self.hurry = true;
        self.read(iq, start)
    }

    /// Reads samples from a queue. Work that can wait is done a piece at a time, and only while
    /// the queue has `room`, so a burst of new signals never makes it overflow.
    pub(super) fn process_queued(
        &mut self,
        iq: &[Complex<f32>],
        start: u64,
        room: bool,
    ) -> Vec<MonitorOutput> {
        self.looks = usize::from(room);
        self.hurry = room;
        self.read(iq, start)
    }

    fn read(&mut self, iq: &[Complex<f32>], start: u64) -> Vec<MonitorOutput> {
        let mut output = Vec::new();
        if let Some(next) = self.next.filter(|&next| next != start) {
            output.extend(self.finish(TransmissionState::Interrupted, Some("IQ samples lost")));
            let lost = if start > next {
                format!("{} IQ samples lost", start - next)
            } else {
                "IQ samples out of order".to_owned()
            };
            output.push(self.problem(&lost, start));
            self.history.clear();
            self.window.clear();
        }
        let window_len = ((self.rate * 0.1) as usize).max(4096);
        let mut position = start;
        let mut remaining = iq;
        while !remaining.is_empty() {
            let take = (window_len - self.window.len())
                .min(remaining.len())
                .min(MAX_DSP_BLOCK);
            let samples = &remaining[..take];
            self.window.extend_from_slice(samples);
            self.history.extend(samples.iter().copied());
            position += take as u64;
            self.feed_tracks(samples, position, &mut output);
            let excess = self.history.len().saturating_sub(self.history_capacity);
            self.history.drain(..excess);
            if self.window.len() == window_len {
                self.survey(position, &mut output);
                self.window.clear();
            }
            self.look(position, &mut output);
            remaining = &remaining[take..];
        }
        self.next = Some(position);
        output
    }

    /// Gives every decoder the live samples, and those behind a share of what is retained. None
    /// falls further behind, so the history they read from never has to grow.
    fn feed_tracks(&mut self, live: &[Complex<f32>], end: u64, output: &mut Vec<MonitorOutput>) {
        let before = end - live.len() as u64;
        let behind: usize = self.tracks.iter().map(|track| track.behind(before)).sum();
        let retained = Retained {
            history: &self.history,
            end,
            live,
            block: live.len() + usize::from(self.hurry) * CATCH_UP * live.len() / behind.max(1),
        };
        for track in &mut self.tracks {
            retained.feed(track, output, &self.catalog);
        }
    }

    fn close(
        &self,
        mut track: Track,
        end: u64,
        state: TransmissionState,
        output: &mut Vec<MonitorOutput>,
    ) {
        let retained = Retained {
            history: &self.history,
            end,
            live: &[],
            block: DRAIN_BLOCK,
        };
        while track.behind(end) > 0 {
            retained.feed(&mut track, output, &self.catalog);
        }
        let goal = track.goal(end);
        output.push(transmission(
            &mut track,
            goal,
            self.rate,
            state,
            &self.catalog,
        ));
    }

    fn survey(&mut self, end: u64, output: &mut Vec<MonitorOutput>) {
        let bands = self.detector.measure(&self.window);
        let clipping = sdrmm_dsp::audio::clip::clips(&self.window);
        let forget = (self.rate * FORGET_SECONDS) as u64;
        self.rejected
            .retain(|rejected| rejected.until.saturating_add(forget) > end);
        let clear = bands.clear.into_iter().map(|band| (band, false));
        for (band, faint) in clear.chain(bands.faint.into_iter().map(|band| (band, true))) {
            let frequency = self.center + band.center_hz;
            if !self.settings.covers(frequency) {
                continue;
            }
            if let Some(track) = self.tracks.iter_mut().find(|track| {
                track.ending.is_none()
                    && same_signal(
                        track.signal.frequency_hz,
                        track.signal.bandwidth_hz,
                        frequency,
                        band.bandwidth_hz,
                    )
            }) {
                track.last_seen = end;
                track.signal.snr_db = band.snr_db;
                if band.bandwidth_hz >= track.band.bandwidth_hz * 0.75 {
                    let offset = track.band.center_hz * 0.9 + band.center_hz * 0.1;
                    if track.behind(end) == 0
                        && (offset - track.tuned_hz).abs()
                            > track.band.bandwidth_hz * RETUNE_FRACTION
                    {
                        for decoder in &mut track.decoders {
                            decoder.retune(offset);
                        }
                        track.tuned_hz = offset;
                    }
                    track.band = Band {
                        center_hz: offset,
                        bandwidth_hz: track.band.bandwidth_hz.max(band.bandwidth_hz),
                        ..band
                    };
                    track.signal.center_offset_hz = offset;
                    track.signal.frequency_hz = self.center + offset;
                }
                continue;
            }
            if clipping || self.recently_rejected(frequency, &band, end) {
                continue;
            }
            let look = Look {
                band,
                faint,
                end,
                len: self.window.len(),
            };
            let known = self.waiting.iter_mut().find(|waiting| {
                same_signal(
                    waiting.band.center_hz,
                    waiting.band.bandwidth_hz,
                    look.band.center_hz,
                    look.band.bandwidth_hz,
                )
            });
            match known {
                Some(known) if known.end == end => {}
                Some(known) => *known = look,
                None => self.waiting.push_back(look),
            }
        }
        if clipping && !self.clipping {
            output.push(self.problem(
                "front end clipping; new signals not identified until it stops",
                end,
            ));
        }
        self.clipping = clipping;
        let tracks = std::mem::take(&mut self.tracks);
        for mut track in tracks {
            if track.ending.is_none()
                && (end.saturating_sub(track.last_seen) as f64 >= self.rate * HANG_SECONDS
                    || !self.refresh(&mut track, end))
            {
                track.ending = Some(end);
            }
            if track.ending.is_some() {
                if track.behind(end) == 0 {
                    self.close(track, end, TransmissionState::Completed, output);
                } else {
                    self.tracks.push(track);
                }
                continue;
            }
            if end.saturating_sub(track.segment) as f64 >= self.rate * SEGMENT_SECONDS
                && track
                    .decoders
                    .iter()
                    .any(|decoder| !decoder.audio.is_empty())
            {
                output.push(transmission(
                    &mut track,
                    end,
                    self.rate,
                    TransmissionState::Continued,
                    &self.catalog,
                ));
                track.segment = end;
            }
            self.tracks.push(track);
        }
    }

    /// Identifies waiting bands and starts to follow those that are wanted.
    fn look(&mut self, end: u64, output: &mut Vec<MonitorOutput>) {
        let mut full = false;
        while self.looks > 0
            && let Some(look) = self.waiting.pop_front()
        {
            let oldest = end - self.history.len() as u64;
            if look.end.saturating_sub(look.len as u64) < oldest {
                output.push(self.problem("signals ended before they were identified", look.end));
                continue;
            }
            if self.tracks.len() >= MAX_TRACKS {
                full = true;
                continue;
            }
            self.looks -= 1;
            self.identify_waiting(&look, end);
        }
        if full && !self.overloaded {
            output.push(self.problem(
                "32 simultaneous signals reached; additional signals skipped",
                end,
            ));
        }
        self.overloaded = full || self.overloaded && self.tracks.len() >= MAX_TRACKS;
    }

    fn identify_waiting(&mut self, look: &Look, end: u64) {
        let Look {
            band,
            faint,
            end: seen,
            len,
        } = *look;
        let len = if faint { self.identified() } else { len };
        let signal = self.identify(&band, seen, len, end);
        if signal.confidence < self.settings.min_confidence
            || !self.wanted(&signal)
            || faint && signal.modulation != Modulation::Chirp
        {
            self.reject(self.center + band.center_hz, &band, seen);
            return;
        }
        let start = end - self.history.len() as u64;
        let mut track = Track {
            id: self.next_id,
            choices: decoder::choices(&signal, &self.settings, &self.catalog).into(),
            signal,
            segment: start,
            last_seen: seen,
            decoders: Vec::new(),
            trial_at: end,
            identified_at: end,
            refresh_seconds: REFRESH_SECONDS,
            tuned_hz: band.center_hz,
            band,
            tried: Vec::new(),
            error: None,
            ending: None,
        };
        self.next_id += 1;
        self.start_trials(&mut track, start);
        self.tracks.push(track);
    }

    /// Identifies an unconfirmed track again and tries the decoders that are still to try. A
    /// track whose decoders are behind waits: what they have yet to read may confirm it.
    fn refresh(&mut self, track: &mut Track, end: u64) -> bool {
        if track.decoders.iter().any(|decoder| decoder.verified) || track.behind(end) > 0 {
            return true;
        }
        if self.looks > 0
            && end == track.last_seen
            && end.saturating_sub(track.identified_at) as f64 >= self.rate * track.refresh_seconds
        {
            track.identified_at = end;
            self.looks -= 1;
            let signal = self.identify(&track.band, end, self.identified(), end);
            if signal.confidence < self.settings.min_confidence {
                return false;
            }
            let confirmed = |kind: &str| {
                signal.candidates.iter().any(|candidate| {
                    candidate.confirmed && candidate.type_id.as_deref() == Some(kind)
                })
            };
            if signal
                .candidates
                .iter()
                .any(|candidate| candidate.confirmed)
            {
                track.decoders.retain(|decoder| confirmed(&decoder.kind));
                track.choices.clear();
                track.tried.retain(|kind| !confirmed(kind));
            }
            for kind in decoder::choices(&signal, &self.settings, &self.catalog) {
                if !track.tried.contains(&kind)
                    && !track.choices.contains(&kind)
                    && !track.decoders.iter().any(|decoder| decoder.kind == kind)
                {
                    track.choices.push_back(kind);
                }
            }
            track.refresh_seconds = if same_identity(&signal, &track.signal) {
                (track.refresh_seconds * 2.0).min(MAX_REFRESH_SECONDS)
            } else {
                REFRESH_SECONDS
            };
            track.signal = signal;
        }
        if end.saturating_sub(track.trial_at) as f64 >= self.rate * 2.0 && !track.choices.is_empty()
        {
            track
                .decoders
                .retain(|decoder| decoder.selected(&track.signal, &self.catalog));
            track.trial_at = end;
        }
        let first = track.decoders.len();
        let start = end.saturating_sub(self.history.len() as u64);
        self.start_trials(track, start);
        if track.decoders.len() > first && start > track.segment {
            track.error = Some("decoder retry starts after retained IQ".to_owned());
        }
        true
    }

    /// How many retained samples an identification reads.
    fn identified(&self) -> usize {
        ((self.rate * IDENTIFY_SECONDS) as usize).min(self.history.len())
    }

    /// Identifies `band` in the `len` samples before `until`, now that `end` is live.
    fn identify(&mut self, band: &Band, until: u64, len: usize, end: u64) -> IdentSignal {
        let to = self.history.len() - (end - until) as usize;
        let iq = match parts(&self.history, to.saturating_sub(len), to) {
            (iq, []) | ([], iq) => iq,
            (head, tail) => {
                self.recent.clear();
                self.recent.extend_from_slice(head);
                self.recent.extend_from_slice(tail);
                &self.recent
            }
        };
        self.identifier
            .identify(iq, self.rate, band, self.center, &self.catalog)
    }

    fn recently_rejected(&self, frequency_hz: f64, band: &Band, end: u64) -> bool {
        self.rejected.iter().any(|rejected| {
            rejected.until > end
                && band.snr_db < rejected.snr_db + RETRY_GAIN_DB
                && same_signal(
                    rejected.frequency_hz,
                    rejected.bandwidth_hz,
                    frequency_hz,
                    band.bandwidth_hz,
                )
        })
    }

    fn reject(&mut self, frequency_hz: f64, band: &Band, end: u64) {
        let known = self.rejected.iter().position(|rejected| {
            same_signal(
                rejected.frequency_hz,
                rejected.bandwidth_hz,
                frequency_hz,
                band.bandwidth_hz,
            )
        });
        let strikes = known.map_or(0, |index| {
            (self.rejected.swap_remove(index).strikes + 1).min(MAX_STRIKES)
        });
        if self.rejected.len() == MAX_REJECTED
            && let Some(oldest) = (0..self.rejected.len()).min_by_key(|&i| self.rejected[i].until)
        {
            self.rejected.swap_remove(oldest);
        }
        let hold = self.rate * REJECT_SECONDS * f64::from(1u32 << strikes);
        self.rejected.push(Rejected {
            frequency_hz,
            bandwidth_hz: band.bandwidth_hz,
            snr_db: band.snr_db,
            until: end + hold as u64,
            strikes,
        });
    }

    fn wanted(&self, signal: &IdentSignal) -> bool {
        signal
            .candidates
            .iter()
            .find_map(|candidate| candidate.type_id.as_deref())
            .map_or(self.settings.report_unidentified, |kind| {
                self.settings.decodes(kind)
            })
    }

    fn start_trials(&self, track: &mut Track, start: u64) {
        for _ in track.decoders.len()..3 {
            let Some(kind) = track.choices.pop_front() else {
                break;
            };
            track.tried.push(kind.clone());
            match Decoder::new(
                &kind,
                self.rate,
                &track.signal,
                start,
                self.settings.keep_clips,
                &self.catalog,
            ) {
                Ok(decoder) => track.decoders.push(decoder),
                Err(error) => track.error = Some(error.to_string()),
            }
        }
    }

    pub fn finish(&mut self, state: TransmissionState, error: Option<&str>) -> Vec<MonitorOutput> {
        let end = self.next.unwrap_or(0);
        let mut output = Vec::new();
        self.looks = usize::MAX;
        if !self.window.is_empty() {
            self.survey(end, &mut output);
            self.window.clear();
        }
        self.look(end, &mut output);
        for mut track in std::mem::take(&mut self.tracks) {
            if track.ending.is_some() {
                self.close(track, end, TransmissionState::Completed, &mut output);
                continue;
            }
            if let Some(error) = error {
                track.error = Some(error.to_owned());
            }
            self.close(track, end, state, &mut output);
        }
        output
    }

    fn problem(&self, error: &str, at: u64) -> MonitorOutput {
        MonitorOutput {
            transmission: 0,
            frequency_hz: self.center,
            audio: Vec::new(),
            event: DecoderEvent::of(&Transmission {
                id: 0,
                state: TransmissionState::Problem,
                signal: IdentSignal::default(),
                start_sample: at,
                end_sample: at,
                sample_rate_hz: self.rate,
                duration_ms: 0,
                started_at: None,
                ended_at: None,
                decoder: None,
                decoder_confirmed: false,
                audio: None,
                error: Some(error.to_owned()),
                transcript: None,
            }),
        }
    }
}

fn same_identity(signal: &IdentSignal, previous: &IdentSignal) -> bool {
    let best = |signal: &IdentSignal| {
        signal
            .candidates
            .first()
            .map(|candidate| (candidate.type_id.clone(), candidate.confirmed))
    };
    signal.modulation == previous.modulation && best(signal) == best(previous)
}

/// The samples from `from` to `to` of the history, in their two parts.
fn parts(
    history: &VecDeque<Complex<f32>>,
    from: usize,
    to: usize,
) -> (&[Complex<f32>], &[Complex<f32>]) {
    let (head, tail) = history.as_slices();
    let split = head.len();
    (
        &head[from.min(split)..to.min(split)],
        &tail[from.saturating_sub(split)..to.saturating_sub(split)],
    )
}

/// What decoders read from: the history up to `end`, whose last samples are `live`.
struct Retained<'a> {
    history: &'a VecDeque<Complex<f32>>,
    end: u64,
    live: &'a [Complex<f32>],
    /// The most one decoder reads at once.
    block: usize,
}

impl Retained<'_> {
    fn feed(&self, track: &mut Track, output: &mut Vec<MonitorOutput>, catalog: &Catalog) {
        let goal = track.goal(self.end);
        let first = self.end - self.history.len() as u64;
        for index in 0..track.decoders.len() {
            let at = track.decoders[index].at;
            let take = (goal.saturating_sub(at)).min(self.block as u64);
            let live = at + self.live.len() as u64 == self.end;
            let (head, tail): (&[_], &[_]) = if live && take == self.live.len() as u64 {
                (self.live, &[])
            } else {
                let from = at.saturating_sub(first) as usize;
                parts(self.history, from, from + take as usize)
            };
            for iq in [head, tail] {
                if !iq.is_empty() {
                    decode(track, index, iq, output, catalog);
                }
            }
            track.decoders[index].at = at + take;
        }
        if let Some(chosen) = track.decoders.iter().position(|decoder| decoder.verified) {
            let decoder = track.decoders.swap_remove(chosen);
            track.decoders.clear();
            track.decoders.push(decoder);
            track.choices.clear();
        }
    }
}

fn decode(
    track: &mut Track,
    index: usize,
    iq: &[Complex<f32>],
    output: &mut Vec<MonitorOutput>,
    catalog: &Catalog,
) {
    let (events, error) = track.decoders[index].process(iq, catalog);
    if error.is_some() {
        track.error = error;
    }
    for event in events {
        output.push(MonitorOutput {
            transmission: track.id,
            frequency_hz: track.signal.frequency_hz,
            event,
            audio: Vec::new(),
        });
    }
}

fn transmission(
    track: &mut Track,
    end: u64,
    rate: f64,
    state: TransmissionState,
    catalog: &Catalog,
) -> MonitorOutput {
    let selected = track
        .decoders
        .iter_mut()
        .filter(|decoder| decoder.selected(&track.signal, catalog))
        .max_by_key(|decoder| decoder.verified);
    let decoder_confirmed = selected.as_ref().is_some_and(|decoder| decoder.verified);
    let (decoder, audio) = selected.map_or((None, Vec::new()), |decoder| {
        (
            Some(decoder.kind.clone()),
            std::mem::take(&mut decoder.audio),
        )
    });
    for decoder in &mut track.decoders {
        decoder.audio.clear();
    }
    MonitorOutput {
        transmission: track.id,
        frequency_hz: track.signal.frequency_hz,
        audio,
        event: DecoderEvent::of(&Transmission {
            id: track.id,
            state,
            signal: track.signal.clone(),
            start_sample: track.segment,
            end_sample: end,
            sample_rate_hz: rate,
            duration_ms: ((end.saturating_sub(track.segment)) as f64 * 1000.0 / rate) as u64,
            started_at: None,
            ended_at: None,
            decoder,
            decoder_confirmed,
            audio: None,
            error: track.error.clone(),
            transcript: None,
        }),
    }
}

#[cfg(test)]
mod tests;
