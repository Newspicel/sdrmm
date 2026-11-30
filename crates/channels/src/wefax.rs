use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{Control, KindSpec, SettingField};
mod model;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub use model::*;
mod phasing;
mod picture;
pub(crate) fn wefax_decoder() -> Native<WefaxParams> {
    let decoder = Native::new::<WefaxChannel>(|_| occupied_band())
        .lossless("an analog picture carries no check")
        .filter(|_| Ok(channel_filter()))
        .form(wefax_form)
        .kinds(wefax_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS),
        _ => decoder,
    }
}

pub(crate) fn wefax_form() -> Vec<SettingField> {
    vec![
        SettingField::new("ioc", "IOC", Control::choice::<WefaxIoc>())
            .title("Index of cooperation"),
        SettingField::new("lpm", "LPM", Control::choice::<WefaxLpm>()).title("Lines per minute"),
        SettingField::new("keep_partial", "Partial", Control::Toggle)
            .title("Keep unfinished charts"),
    ]
}

fn wefax_kinds() -> Vec<KindSpec> {
    vec![crate::wefax::wefax_kind()]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests;
mod tones;

use std::sync::LazyLock;

use num_complex::Complex;
use phasing::{Lock, Phasing, Scan};
use picture::Picture;
use sdrmm_dsp::FmDemod;
use sdrmm_dsp::SampleHistory;
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, DecoderEvent, DecoderFamily, EventKind};
use tones::{Signal, ToneDetector, ToneKind};

use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, DecodedImage, NativeChannel, Pacing,
    VideoPicture, check_input_rate,
};

pub(crate) const INPUT_RATE_HZ: f64 = 12_000.0;
const TRACK_CAPACITY: usize = 1 << 17;
const FILTER_TAPS: usize = 127;

pub(crate) const BLACK_HZ: f64 = 1_500.0;
pub(crate) const WHITE_HZ: f64 = 2_300.0;
pub(crate) const STOP_TONE_HZ: f64 = 450.0;
pub(crate) const PULSE_FRACTION: f64 = 0.05;
pub(crate) const SOURCE: &str = "wefax";

const WRITE_CHUNK: usize = 1 << 13;
const FALLBACK_LINES: f64 = 3.0;
const PROGRESS_LINES: u16 = 8;
/// A redraw copies the whole chart so far, so on a long chart they come once per sixteenth of
/// its lines, keeping the copying linear in the chart.
const REDRAW: Pacing = Pacing::Share {
    min: PROGRESS_LINES as usize,
    share: 16,
};
const MIN_KEPT_LINES: u16 = 8;
const BOUNDARY_SLACK_BLOCKS: f64 = 1.5;

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "wefax".to_owned(),
    name: "WEFAX".to_owned(),
    summary: "HF weather fax charts".to_owned(),
    family: DecoderFamily::WEATHER,
    verification: sdrmm_wire::Verification::OwnModulator,
    bandwidth_hz: 1_600.0,
    input_rate_hz: INPUT_RATE_HZ,
    has_audio: false,
    has_video: true,
    emits: vec![EventKind::named("wefax")],
    ..ChannelDescriptor::default()
});

pub(crate) fn occupied_band() -> (f64, f64) {
    (1_100.0, 2_700.0)
}

pub(crate) fn channel_filter() -> FilterSpec {
    let (low, high) = occupied_band();
    FilterSpec::band(FILTER_TAPS, low, high)
}

fn params(settings: &ChannelSettings) -> Result<WefaxParams, ChannelError> {
    sdrmm_decoder::settings_of::<WefaxParams>(settings)
}

#[cfg(any(test, feature = "synth"))]
#[must_use]
pub(crate) fn level_to_hz(level: u8) -> f64 {
    BLACK_HZ + (WHITE_HZ - BLACK_HZ) * f64::from(level) / 255.0
}

fn hz_to_unit(freq: f32) -> f32 {
    ((f64::from(freq) - BLACK_HZ) / (WHITE_HZ - BLACK_HZ)).clamp(0.0, 1.0) as f32
}

fn samples(ms: f64, rate: f64) -> f64 {
    ms * rate / 1_000.0
}

pub struct WefaxChannel {
    demod: FmDemod,
    freq: Vec<f32>,
    track: SampleHistory,
    tones: ToneDetector,
    phasing: Phasing,
    picture: Picture,
    rate: f64,
    params: WefaxParams,
    heard_ioc: Option<WefaxIoc>,
    armed_at: Option<u64>,
    began: Option<u64>,
    seq: u32,
}

impl WefaxChannel {
    fn line_period(&self) -> f64 {
        samples(self.params.lpm.line_ms(), self.rate)
    }

    fn feed(&mut self, sample: Complex<f32>, freq: f32, out: &mut ChannelOutputs) {
        let index = self.track.head();
        self.track.push(hz_to_unit(freq));
        if let Some(signal) = self.tones.push(index, freq, sample.norm()) {
            self.on_tone(signal, out);
        }
    }

    fn on_tone(&mut self, signal: Signal, out: &mut ChannelOutputs) {
        match signal {
            Signal::Confirmed(ToneKind::Start(ioc), at) => {
                self.close(at, false, out);
                self.forget();
                self.heard_ioc = Some(ioc);
                self.began = Some(at);
            }
            Signal::Ended(ToneKind::Start(_), at) if !self.picture.active => {
                self.armed_at = Some(at);
                self.phasing.reset(at);
            }
            Signal::Confirmed(ToneKind::Stop, at) => {
                self.close(at, true, out);
                self.forget();
            }
            Signal::Ended(..) => {}
        }
    }

    fn forget(&mut self) {
        self.heard_ioc = None;
        self.armed_at = None;
        self.began = None;
        self.phasing.reset(self.track.head());
    }

    fn advance(&mut self, out: &mut ChannelOutputs) {
        loop {
            let progressed = if self.picture.active {
                self.step_picture(out)
            } else {
                self.step_idle()
            };
            if !progressed {
                return;
            }
        }
    }

    fn step_idle(&mut self) -> bool {
        let period = self.line_period();
        if self.tones.outage().is_some() {
            self.armed_at = None;
        }
        if let Some(armed) = self.armed_at
            && self
                .phasing
                .idle_past(armed + (period * FALLBACK_LINES) as u64)
        {
            self.begin(Lock {
                origin: armed as f64,
                period,
                first: armed,
            });
            return true;
        }
        match self.phasing.scan(&self.track, period) {
            Scan::Waiting => false,
            Scan::Searched => true,
            Scan::Locked(lock) => {
                self.begin(lock);
                true
            }
        }
    }

    fn begin(&mut self, lock: Lock) {
        let ioc = self.heard_ioc.take().unwrap_or(self.params.ioc);
        self.picture
            .begin(ioc, self.params.lpm, lock.origin, lock.period);
        self.picture.started = self.began.take().unwrap_or(lock.first);
        self.armed_at = None;
    }

    fn step_picture(&mut self, out: &mut ChannelOutputs) -> bool {
        if let Some(at) = self.tones.outage() {
            self.close(at, false, out);
            self.forget();
            return true;
        }
        if self.picture.full() {
            self.finish(false, self.track.head(), out);
            self.forget();
            return true;
        }
        let from = self.picture.line_start(self.picture.line).max(0.0) as u64;
        let to = self.picture.line_end(self.picture.line).ceil() as u64;
        if self.track.aged_out(from) {
            self.finish(false, self.track.head(), out);
            self.forget();
            return true;
        }
        if !self.track.buffered(from, to) {
            return false;
        }
        self.picture.scan_line(&self.track);
        self.picture.redraw(out);
        true
    }

    fn close(&mut self, boundary: u64, complete: bool, out: &mut ChannelOutputs) {
        if !self.picture.active {
            return;
        }
        let limit = boundary as f64 + self.tones.block_len() as f64 * BOUNDARY_SLACK_BLOCKS;
        while !self.picture.full() && self.picture.line_end(self.picture.line) <= limit {
            let from = self.picture.line_start(self.picture.line).max(0.0) as u64;
            let to = self.picture.line_end(self.picture.line).ceil() as u64;
            if !self.track.buffered(from, to) {
                break;
            }
            self.picture.scan_line(&self.track);
        }
        self.picture.truncate(limit);
        self.finish(complete, boundary, out);
    }

    fn finish(&mut self, complete: bool, end: u64, out: &mut ChannelOutputs) {
        if !self.picture.active {
            return;
        }
        self.picture.active = false;
        self.publish(complete, end, out);
    }

    fn publish(&mut self, complete: bool, end: u64, out: &mut ChannelOutputs) {
        let lines = self.picture.decoded;
        if lines == 0 || (!complete && (!self.params.keep_partial || lines < MIN_KEPT_LINES)) {
            return;
        }
        self.seq = self.seq.wrapping_add(1);
        let elapsed = end.saturating_sub(self.picture.started);
        let picture = VideoPicture::drawn(|picture| self.picture.draw(picture));
        out.events.push(DecoderEvent::of(&WefaxPicture {
            seq: self.seq,
            ioc: self.picture.ioc,
            lpm: self.picture.lpm,
            width: self.picture.width(),
            lines,
            complete,
            duration_ms: (elapsed as f64 * 1_000.0 / self.rate) as u32,
        }));
        out.publish(DecodedImage {
            source: SOURCE.into(),
            mode: self.picture.label(),
            complete,
            lines,
            picture,
        });
    }

    fn drop_all(&mut self, out: &mut ChannelOutputs) {
        self.finish(false, self.track.head(), out);
        self.tones.reset(self.track.head());
        self.forget();
    }
}

impl NativeChannel for WefaxChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        Ok(Self {
            demod: FmDemod::new(ctx.input_rate, 1.0),
            freq: Vec::with_capacity(WRITE_CHUNK),
            track: SampleHistory::new(TRACK_CAPACITY),
            tones: ToneDetector::new(ctx.input_rate),
            phasing: Phasing::new(),
            picture: Picture::empty(),
            rate: ctx.input_rate,
            params: params(&settings)?,
            heard_ioc: None,
            armed_at: None,
            began: None,
            seq: 0,
        })
    }
}

impl Channel for WefaxChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        let next = params(&settings)?;
        if next.lpm != self.params.lpm {
            self.drop_all(out);
        }
        self.params = next;
        Ok(())
    }

    fn retuned(&mut self, out: &mut ChannelOutputs) {
        self.finish(false, self.track.head(), out);
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        self.demod.process(iq, &mut self.freq);
        let freq = std::mem::take(&mut self.freq);
        for (samples, freqs) in iq.chunks(WRITE_CHUNK).zip(freq.chunks(WRITE_CHUNK)) {
            for (&sample, &hz) in samples.iter().zip(freqs) {
                self.feed(sample, hz, out);
            }
            self.advance(out);
        }
        self.freq = freq;
    }
}
