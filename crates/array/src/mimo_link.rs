//! The MIMO link receiver: takes bursts sent on two streams apart over the array's lanes, and
//! says what the channel between the two ends is good for.

use num_complex::Complex;
use sdrmm_decoder::ChannelError;
use sdrmm_dsp::Ddc;
use sdrmm_modem::mimo::link::{Demodulator, MAX_ANTENNAS, RATE_HZ, Received, STREAMS, WIDTH_HZ};
use sdrmm_wire::channel::{ChannelStatus, SettingField};
use sdrmm_wire::form::{milliseconds, offset};
use sdrmm_wire::limits::{BandLimits, Bounds};
use sdrmm_wire::present::{Unit, face_fields, number};
use sdrmm_wire::processor::reserved_at;
use sdrmm_wire::processor::view::ProcessorView;
use sdrmm_wire::{BroadcastData, EventContract, Face, ProcessorPort, ProcessorType};
use serde::{Deserialize, Serialize};

use crate::band::check_band;
use crate::limits::NARROW_BAND;
use crate::present::{db, snr_health};
use crate::{
    ArrayBlock, ArrayCtx, ArrayProcessor, Native, Params, ProcessorAction, ProcessorFaults,
    ProcessorNeeds, ProcessorOutput, Reading, Report, ResetCause, Settings, TuningNeed,
    banded_execution, boxed, check_tuning, kind_of, no_gpu, no_lane_format, parse, stamp_at,
};

const REPORT_MS: Bounds<u32> = Bounds::new(50, 10_000);
const BAND: BandLimits = NARROW_BAND;
/// Room for the events of one block: a burst's payload in base64 and what names it.
const EVENT_BYTES: usize = 4_096;
const BAND_MARGIN: usize = 64;
const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const FLOOR_DB: f32 = -150.0;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MimoLinkParams {
    pub offset_hz: f64,
    pub report_ms: u32,
}

impl Default for MimoLinkParams {
    fn default() -> Self {
        Self {
            offset_hz: 0.0,
            report_ms: 250,
        }
    }
}

impl Settings for MimoLinkParams {
    const TYPE_ID: &'static str = "mimo_link";

    fn problem(&self) -> Option<&'static str> {
        if !BAND.offset_hz.contains(self.offset_hz) {
            Some("Offset out of range")
        } else if !REPORT_MS.contains(self.report_ms) {
            Some("Report out of range")
        } else {
            None
        }
    }
}

fn form() -> Vec<SettingField> {
    vec![
        offset(BAND),
        milliseconds("report_ms", "Report", REPORT_MS, 10.0),
    ]
}

/// What the last burst said about the link, and how many came in.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MimoLinkReading {
    pub at: String,
    pub bursts: u64,
    pub lost: u64,
    /// The streams the channel carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rank: Option<u32>,
    /// The strong path over the weak one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition_db: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snr_db: Option<[f32; STREAMS]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_hz: Option<f32>,
    /// The gain from each stream to each lane, lane by lane.
    #[serde(default)]
    pub gains_db: Vec<[f32; STREAMS]>,
}

impl MimoLinkReading {
    #[must_use]
    pub fn reserved() -> Self {
        Self {
            at: reserved_at(),
            gains_db: Vec::with_capacity(MAX_ANTENNAS),
            ..Self::default()
        }
    }
}

impl Report for MimoLinkReading {
    fn status(&self) -> ChannelStatus {
        let stream = |index: usize| self.snr_db.map(|snr| snr[index]);
        let gain = |lane: usize, index: usize| self.gains_db.get(lane).map(|gains| gains[index]);
        let readouts = face_fields(&[
            (
                "bursts",
                "Bursts",
                number(Some(self.bursts as f64), Unit::None, 0),
            ),
            (
                "lost",
                "Lost",
                number(Some(self.lost as f64), Unit::None, 0),
            ),
            ("rank", "Rank", number(self.rank, Unit::None, 0)),
            ("condition", "Cond", db(self.condition_db, 1)),
            ("snr_1", "SNR 1", db(stream(0), 0)),
            ("snr_2", "SNR 2", db(stream(1), 0)),
            ("offset", "Offset", number(self.offset_hz, Unit::Hz, 0)),
            ("gain_11", "1 to 1", db(gain(0, 0), 0)),
            ("gain_12", "2 to 1", db(gain(0, 1), 0)),
            ("gain_21", "1 to 2", db(gain(1, 0), 0)),
            ("gain_22", "2 to 2", db(gain(1, 1), 0)),
        ]);
        ChannelStatus {
            health: snr_health(self.snr_db.map(|snr| snr[0].min(snr[1]))),
            readouts,
            choices: Vec::new(),
        }
    }

    fn view(&self) -> ProcessorView {
        ProcessorView::default()
    }
}

pub fn descriptor() -> Native {
    Native {
        kind: ProcessorType {
            settings: form(),
            max_lanes: MAX_ANTENNAS as u32,
            emits: vec![BroadcastData::KIND],
            face: Face::fit(320),
            ports: vec![ProcessorPort::Events { note: None }],
            ..kind_of::<MimoLinkParams>("MIMO link", "Bursts sent on two streams")
        },
        parse: parse::<MimoLinkParams>,
        reading: || {
            Some(Reading::new(
                MimoLinkParams::TYPE_ID,
                MimoLinkReading::reserved(),
            ))
        },
        needs: |_| ProcessorNeeds::TIME,
        band: |params| settings(params).map(|link| (link.offset_hz, WIDTH_HZ)),
        corrects_share: crate::band::FLAT_SHARE,
        tuning: |_| TuningNeed::Together,
        lane_format: no_lane_format,
        execution: |_, ctx| banded_execution(ctx),
        in_place,
        gpu: no_gpu,
        event_bytes: EVENT_BYTES,
        enricher: None,
        mission: None,
        create: Some(boxed::<MimoLinkProcessor>),
        dedicated: None,
    }
}

fn settings(params: &Params) -> Option<&MimoLinkParams> {
    params.get()
}

fn in_place(old: &Params, new: &Params) -> bool {
    matches!((settings(old), settings(new)), (Some(old), Some(new)) if old.offset_hz == new.offset_hz)
}

fn checked(params: &Params) -> Result<MimoLinkParams, ChannelError> {
    let link = *settings(params).ok_or(ChannelError::Refused("Wrong settings"))?;
    match link.problem() {
        Some(problem) => Err(ChannelError::Refused(problem)),
        None => Ok(link),
    }
}

/// What the last burst showed, kept until the next report.
#[derive(Clone, Copy, Default)]
struct Sounding {
    rank: u32,
    condition_db: f32,
    snr_db: [f32; STREAMS],
    offset_hz: f32,
    gains_db: [[f32; STREAMS]; MAX_ANTENNAS],
}

impl Sounding {
    fn of(burst: &Received<'_>) -> Self {
        let mut gains_db = [[FLOOR_DB; STREAMS]; MAX_ANTENNAS];
        for (lane, gains) in gains_db.iter_mut().enumerate().take(burst.channel.rows()) {
            for (stream, gain) in gains.iter_mut().enumerate() {
                *gain = sdrmm_dsp::power_db(burst.channel[(lane, stream)].norm_sqr(), FLOOR_DB);
            }
        }
        Self {
            rank: burst.rank as u32,
            condition_db: burst.condition_db,
            snr_db: burst.snr_db,
            offset_hz: burst.offset_hz as f32,
            gains_db,
        }
    }
}

/// Appends `payload` as one more event of the array `events` holds. False when it has no room.
fn write_event(events: &mut Vec<u8>, payload: &[u8]) -> bool {
    let media = if std::str::from_utf8(payload).is_ok() {
        "text/plain"
    } else {
        "application/octet-stream"
    };
    let kind = BroadcastData::KIND;
    let kind = kind.as_str();
    let need = 96 + kind.len() + media.len() + payload.len().div_ceil(3) * 4;
    if events.len() + need > events.capacity() {
        return false;
    }
    events.push(if events.is_empty() { b'[' } else { b',' });
    for part in [
        r#"{"kind":""#,
        kind,
        r#"","data":{"name":"burst","media_type":""#,
        media,
        r#"","bytes":""#,
    ] {
        events.extend_from_slice(part.as_bytes());
    }
    for chunk in payload.chunks(3) {
        let word = chunk
            .iter()
            .enumerate()
            .fold(0_u32, |word, (index, &byte)| {
                word | u32::from(byte) << (16 - 8 * index)
            });
        for digit in 0..4 {
            events.push(if digit <= chunk.len() {
                BASE64[(word >> (18 - 6 * digit) & 0x3F) as usize]
            } else {
                b'='
            });
        }
    }
    events.extend_from_slice(br#""}}"#);
    true
}

pub struct MimoLinkProcessor {
    params: MimoLinkParams,
    lanes: usize,
    rate: f64,
    ddc: Vec<Ddc>,
    bands: Vec<Vec<Complex<f32>>>,
    rx: Demodulator,
    last: Option<Sounding>,
    events: Vec<u8>,
    since_report: u64,
    faults: ProcessorFaults,
}

impl MimoLinkProcessor {
    fn converters(ctx: &ArrayCtx<'_>, link: &MimoLinkParams) -> Result<Vec<Ddc>, ChannelError> {
        check_band(ctx.sample_rate, link.offset_hz, Some(WIDTH_HZ))?;
        (0..ctx.lanes)
            .map(|_| {
                Ddc::new(ctx.sample_rate, RATE_HZ, link.offset_hz)
                    .map_err(|_| ChannelError::Refused("Rate out of range"))
            })
            .collect()
    }

    fn check_layout(&self, ctx: &ArrayCtx<'_>) -> Result<(), ChannelError> {
        if ctx.lanes != self.lanes {
            return Err(ChannelError::Refused("Lane out of range"));
        }
        if ctx.sample_rate != self.rate {
            return Err(ChannelError::Refused("Rate out of range"));
        }
        check_tuning(TuningNeed::Together, ctx)
    }

    fn restart(&mut self) {
        for ddc in &mut self.ddc {
            ddc.reset();
        }
        self.rx.reset();
        self.since_report = 0;
    }

    fn report(&mut self, unix_ns: u64, out: &mut ProcessorOutput<'_>) {
        let Some(reading) = out.report_as::<MimoLinkReading>() else {
            return;
        };
        let tally = self.rx.tally();
        stamp_at(&mut reading.at, unix_ns);
        reading.bursts = tally.decoded;
        reading.lost = tally.failed;
        reading.rank = self.last.map(|last| last.rank);
        reading.condition_db = self.last.map(|last| last.condition_db);
        reading.snr_db = self.last.map(|last| last.snr_db);
        reading.offset_hz = self.last.map(|last| last.offset_hz);
        reading.gains_db.clear();
        if let Some(last) = &self.last {
            reading
                .gains_db
                .extend_from_slice(&last.gains_db[..self.lanes]);
        }
        out.publish_report();
    }
}

impl ArrayProcessor for MimoLinkProcessor {
    fn new(ctx: &ArrayCtx<'_>, params: &Params) -> Result<Self, ChannelError> {
        let link = checked(params)?;
        if ctx.lanes > MAX_ANTENNAS {
            return Err(ChannelError::Refused("Too many elements"));
        }
        check_tuning(TuningNeed::Together, ctx)?;
        let room = (ctx.max_block as f64 * RATE_HZ / ctx.sample_rate).ceil() as usize + BAND_MARGIN;
        Ok(Self {
            params: link,
            lanes: ctx.lanes,
            rate: ctx.sample_rate,
            ddc: Self::converters(ctx, &link)?,
            bands: vec![Vec::with_capacity(room); ctx.lanes],
            rx: Demodulator::new(ctx.lanes)
                .map_err(|_| ChannelError::Refused("Too few elements"))?,
            last: None,
            events: Vec::with_capacity(EVENT_BYTES),
            since_report: 0,
            faults: ProcessorFaults::default(),
        })
    }

    fn apply(&mut self, params: &Params) -> Result<(), ChannelError> {
        let link = checked(params)?;
        if link.offset_hz != self.params.offset_hz {
            return Err(ChannelError::Refused("Needs a rebuild"));
        }
        self.params = link;
        Ok(())
    }

    fn retune(&mut self, ctx: &ArrayCtx<'_>) -> Result<(), ChannelError> {
        self.check_layout(ctx)?;
        self.restart();
        Ok(())
    }

    fn reset(&mut self, _cause: ResetCause) {
        self.restart();
        self.faults.resets += 1;
    }

    fn action(&mut self, _action: ProcessorAction) -> Result<(), ChannelError> {
        Err(ChannelError::Refused("No tracks here"))
    }

    fn process(&mut self, block: &ArrayBlock<'_>, out: &mut ProcessorOutput<'_>) {
        if !self.faults.lanes_match(block, self.lanes) {
            return;
        }
        let len = block.len();
        for ((ddc, band), lane) in self.ddc.iter_mut().zip(&mut self.bands).zip(block.lanes) {
            ddc.process(&lane[..len], band);
        }
        let mut views: [&[Complex<f32>]; MAX_ANTENNAS] = [&[]; MAX_ANTENNAS];
        for (view, band) in views.iter_mut().zip(&self.bands) {
            *view = band;
        }
        let (last, events, faults) = (&mut self.last, &mut self.events, &mut self.faults);
        events.clear();
        self.rx.push(&views[..self.lanes], &mut |burst| {
            *last = Some(Sounding::of(burst));
            if let Some(payload) = burst.payload
                && !write_event(events, payload)
            {
                faults.truncated += 1;
            }
        });
        if !self.events.is_empty() {
            self.events.push(b']');
            out.events(&self.events);
        }
        self.since_report += len as u64;
        let every = ((self.rate * f64::from(self.params.report_ms) / 1000.0) as u64).max(1);
        if self.since_report >= every {
            self.since_report %= every;
            self.report(block.unix_ns, out);
        }
    }

    fn faults(&self) -> ProcessorFaults {
        self.faults
    }
}

#[cfg(test)]
mod tests;
