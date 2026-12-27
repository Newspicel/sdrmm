use sdrmm_decoder::registry::Native;
use sdrmm_wire::FilterSpec;
use sdrmm_wire::{Control, KindSpec, SettingField};
use sdrmm_wire::{HzRange, Modulation, SignalSignature};
mod encoder;
mod model;
#[cfg(any(test, feature = "synth"))]
pub mod synth;
pub(crate) use encoder::aprs_encoder;
pub use encoder::{AprsEncoderSettings, AprsModulator};
pub use model::*;
mod object;
mod third_party;
mod weather;
use third_party::third_party;

use std::sync::LazyLock;

use num_complex::Complex;
use sdrmm_dsp::{SoftFrame, hdlc_repair};
use sdrmm_modem::cpm::Mapping;
use sdrmm_modem::packet::{
    PacketMode, PacketReceiver, RecentFrames, Unmended,
    ax25::{
        ADDRESS_LEN, CONTROL_PF, CONTROL_UI, PID_NO_LAYER3, address_ends, carries_pid,
        decode_address,
    },
};
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, DecoderEvent, DecoderFamily, EventKind};

use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_input_rate,
};

const CHANNEL_TAPS: usize = 65;

const MAX_ADDRESSES: usize = 10;

const MIN_FRAME_BYTES: usize = 2 * ADDRESS_LEN + 1 + 2;
const MAX_FRAME_BYTES: usize = MAX_ADDRESSES * ADDRESS_LEN + 2 + 256 + 2;

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "aprs".to_owned(),
    name: "APRS / AX.25".to_owned(),
    summary: "Amateur packet positions and messages".to_owned(),
    family: DecoderFamily::AMATEUR,
    verification: sdrmm_wire::Verification::OnAir,
    bandwidth_hz: 12_500.0,
    input_rate_hz: 48_000.0,
    has_audio: false,
    emits: vec![EventKind::named("aprs")],
    ..ChannelDescriptor::default()
});

const DEDUP_SAMPLES: u64 = 48_000;

pub struct AprsChannel {
    receiver: PacketReceiver,
    recent: RecentFrames,
    rejects: Unmended<{ 2 * ADDRESS_LEN }>,
    /// The frame being checked, its weakest bits mended.
    mended: Vec<u8>,
    levels: Vec<f32>,
    mapping: Mapping,
}

/// How long a frame no lane mended waits for another lane to decode the same addresses before
/// it counts as rejected.
const SETTLE_SAMPLES: u64 = 9_600;

const fn packet_mode(mode: AprsMode) -> PacketMode {
    match mode {
        AprsMode::Afsk1200 => PacketMode::Afsk1200,
        AprsMode::G3ruh9600 => PacketMode::G3ruh9600,
    }
}

fn receiver(mode: AprsMode) -> PacketReceiver {
    PacketReceiver::new(
        packet_mode(mode),
        DESCRIPTOR.input_rate_hz,
        &(MIN_FRAME_BYTES..=MAX_FRAME_BYTES),
    )
}

fn params(settings: &ChannelSettings) -> Result<AprsParams, ChannelError> {
    sdrmm_decoder::settings_within(settings, aprs_form)
}

pub(crate) fn occupied_band(p: &AprsParams) -> (f64, f64) {
    let half = p.bandwidth_hz / 2.0;
    (-half, half)
}

pub(crate) fn channel_filter(p: &AprsParams) -> FilterSpec {
    let (_, half) = occupied_band(p);
    FilterSpec::lowpass(CHANNEL_TAPS, half)
}

impl NativeChannel for AprsChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        let p = params(&settings)?;
        Ok(Self {
            receiver: receiver(p.mode).holding(ctx.largest_block),
            recent: RecentFrames::new(DEDUP_SAMPLES),
            rejects: Unmended::new(SETTLE_SAMPLES),
            mended: Vec::with_capacity(MAX_FRAME_BYTES),
            levels: ctx.block(),
            mapping: Mapping::natural(2),
        })
    }
}

impl Channel for AprsChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        let p = params(&settings)?;
        let wanted = receiver(p.mode);
        if wanted.mode() != self.receiver.mode() {
            self.receiver = wanted;
            self.recent.clear();
        }
        Ok(())
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        let Self {
            receiver,
            recent,
            rejects,
            mended,
            levels,
            mapping,
        } = self;
        recent.advance(iq.len());
        out.reject(rejects.advance(iq.len()));
        let events = &mut out.events;
        let heard = |frame: SoftFrame<'_>| match checked(frame, mended) {
            Ok(()) => {
                rejects.decoded(mended);
                if recent.first(mended)
                    && let Some(packet) = parse_frame(mended)
                {
                    events.push(DecoderEvent::of(&packet));
                }
            }
            Err(Unheard::Corrupt) => rejects.failed(frame.bytes),
            Err(Unheard::Noise) => {}
        };
        if !out.symbols.wanted() {
            receiver.process(iq, heard);
            return;
        }
        levels.clear();
        receiver.process_watched(iq, levels, heard);
        let baud = receiver.mode().baud();
        out.symbols.levels(levels, &[], mapping, baud, 0.0);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Unheard {
    Noise,
    Corrupt,
}

/// Leaves the frame's bytes in `mended`, the FCS checked or the weakest bits mended to it,
/// and laid out as a packet. Repair only runs on frames whose addresses already parse, so noise
/// does not buy CRC trials.
fn checked(frame: SoftFrame<'_>, mended: &mut Vec<u8>) -> Result<(), Unheard> {
    if !framed(frame.bytes) {
        return Err(Unheard::Noise);
    }
    if !frame.whole {
        return Err(Unheard::Corrupt);
    }
    mended.clear();
    mended.extend_from_slice(frame.bytes);
    if hdlc_repair(mended, frame.reliability) && framed(mended) {
        Ok(())
    } else {
        Err(Unheard::Corrupt)
    }
}

/// Whether `frame` is laid out as a packet [`parse_frame`] reads: two to [`MAX_ADDRESSES`]
/// addresses and a control octet. It builds nothing, so a frame that is not costs nothing.
fn framed(frame: &[u8]) -> bool {
    let Some(body) = frame.len().checked_sub(2).and_then(|len| frame.get(..len)) else {
        return false;
    };
    let mut at = 0;
    for count in 1..=MAX_ADDRESSES {
        let Some(last) = body.get(at..at + ADDRESS_LEN).and_then(address_ends) else {
            return false;
        };
        at += ADDRESS_LEN;
        if last {
            return count >= 2 && body.len() > at;
        }
    }
    false
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

fn parse_frame(frame: &[u8]) -> Option<AprsPacket> {
    let body = frame.get(..frame.len().checked_sub(2)?)?;
    let mut addresses = Vec::with_capacity(4);
    let mut at = 0;
    loop {
        let address = decode_address(body.get(at..at + ADDRESS_LEN)?)?;
        at += ADDRESS_LEN;
        let last = address.last;
        addresses.push(address);
        if last {
            break;
        }
        if addresses.len() >= MAX_ADDRESSES {
            return None;
        }
    }

    let mut fields = addresses.into_iter();
    let destination = fields.next()?;
    let source = fields.next()?;
    let path = fields
        .map(|hop| {
            if hop.repeated {
                format!("{}*", hop.call)
            } else {
                hop.call
            }
        })
        .collect();

    let control = *body.get(at)?;
    at += 1;
    let pid = carries_pid(control)
        .then(|| body.get(at).copied())
        .flatten();
    at += usize::from(pid.is_some());
    let info = body.get(at..).unwrap_or_default();

    let mut packet = AprsPacket {
        source: source.call,
        destination: destination.call,
        path,
        info: latin1(info),
        ..AprsPacket::default()
    };
    packet.tnc2 = tnc2_line(&packet);
    if control & !CONTROL_PF == CONTROL_UI && pid == Some(PID_NO_LAYER3) {
        apply_aprs(info, &mut packet);
    }
    Some(packet)
}

fn address_chars(call: &str) -> &str {
    call.split('-').next().unwrap_or(call)
}

fn tnc2_line(packet: &AprsPacket) -> String {
    let mut line = String::with_capacity(packet.info.len() + 32);
    line.push_str(&packet.source);
    line.push('>');
    line.push_str(&packet.destination);
    for hop in &packet.path {
        line.push(',');
        line.push_str(hop);
    }
    line.push(':');
    line.push_str(&packet.info);
    line
}

struct Report {
    lat: f64,
    lon: f64,
    symbol: String,
    course_deg: Option<f64>,
    speed_kt: Option<f64>,
    comment: Option<String>,
    altitude_ft: Option<i32>,
    wind_unit: weather::WindUnit,
}

const TIMESTAMP_LEN: usize = 7;

/// How many packets inside packets are opened. Past it, or at a header that does not read, the
/// rest stays as text.
const MAX_THIRD_PARTY: usize = 3;

fn apply_aprs(mut info: &[u8], packet: &mut AprsPacket) {
    for _ in 0..MAX_THIRD_PARTY {
        let Some(inner) = info.strip_prefix(b"}").and_then(third_party) else {
            break;
        };
        let carrier = std::mem::replace(&mut packet.source, inner.source);
        packet.relay.get_or_insert(carrier);
        packet.destination = inner.destination;
        packet.path = inner.path;
        packet.info = latin1(inner.info);
        info = inner.info;
    }
    apply_report(info, packet);
}

/// Chat that only starts like an object has no position, so it stays a plain packet.
fn marked((object, position): (AprsObject, &[u8]), packet: &mut AprsPacket) -> Option<Report> {
    let report = parse_position(position)?;
    packet.object = Some(object);
    Some(report)
}

fn apply_report(info: &[u8], packet: &mut AprsPacket) {
    let Some((kind, rest)) = info.split_first() else {
        return;
    };
    let report = match *kind {
        MIC_E_CURRENT | MIC_E_OLD | MIC_E_CURRENT_BETA | MIC_E_OLD_BETA => mic_e(rest, packet),
        b'!' | b'=' => parse_position(rest),
        b'/' | b'@' => rest.get(TIMESTAMP_LEN..).and_then(parse_position),
        b';' => object::object(rest).and_then(|found| marked(found, packet)),
        b')' => object::item(rest).and_then(|found| marked(found, packet)),
        b'_' => {
            packet.weather = weather::positionless(rest);
            None
        }
        _ => None,
    };
    let Some(report) = report else {
        return;
    };
    packet.lat = Some(report.lat);
    packet.lon = Some(report.lon);
    packet.altitude_ft = report.altitude_ft;
    if weather::is_station(&report.symbol) {
        let (reading, comment) = weather::with_position(
            report.course_deg,
            report.speed_kt,
            report.wind_unit,
            report.comment.as_deref(),
        );
        packet.weather = reading;
        packet.comment = comment;
    } else {
        packet.course_deg = report.course_deg;
        packet.speed_kt = report.speed_kt;
        packet.comment = report.comment;
    }
    packet.symbol = Some(report.symbol);
}

fn parse_position(body: &[u8]) -> Option<Report> {
    if body.first()?.is_ascii_digit() {
        uncompressed_position(body)
    } else {
        compressed_position(body)
    }
}

const UNCOMPRESSED_LEN: usize = 19;

/// An area object writes its shape where others write course and speed.
const AREA_SYMBOL: &str = "\\l";

fn uncompressed_position(body: &[u8]) -> Option<Report> {
    let field = body.get(..UNCOMPRESSED_LEN)?;
    let lat = parse_latitude(field.get(..8)?)?;
    let lon = parse_longitude(field.get(9..18)?)?;
    let symbol = symbol(*field.get(8)?, *field.get(18)?)?;
    let rest = body.get(UNCOMPRESSED_LEN..).unwrap_or_default();
    let (course_deg, speed_kt, rest) = if symbol == AREA_SYMBOL {
        (None, None, rest)
    } else {
        course_speed(rest)
    };
    let (comment, altitude_ft) = describe(rest);
    Some(Report {
        lat,
        lon,
        symbol,
        course_deg,
        speed_kt,
        comment,
        altitude_ft,
        wind_unit: weather::WindUnit::Mph,
    })
}

const COMPRESSED_LEN: usize = 13;
const BASE91_MIN: u8 = b'!';
const BASE91_MAX: u8 = b'{';
const COMPRESSED_LAT_SCALE: f64 = 380_926.0;
const COMPRESSED_LON_SCALE: f64 = 190_463.0;

fn compressed_position(body: &[u8]) -> Option<Report> {
    let field = body.get(..COMPRESSED_LEN)?;
    let table = *field.first()?;
    if !(table == b'/'
        || table == b'\\'
        || table.is_ascii_uppercase()
        || (b'a'..=b'j').contains(&table))
    {
        return None;
    }
    let y = f64::from(base91(field.get(1..5)?)?);
    let x = f64::from(base91(field.get(5..9)?)?);
    let symbol = symbol(table, *field.get(9)?)?;
    let lat = 90.0 - y / COMPRESSED_LAT_SCALE;
    let lon = -180.0 + x / COMPRESSED_LON_SCALE;
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return None;
    }
    let (course_deg, speed_kt, compressed_alt_ft) =
        compressed_cs(*field.get(10)?, *field.get(11)?, *field.get(12)?);
    let (comment, comment_alt_ft) = describe(body.get(COMPRESSED_LEN..).unwrap_or_default());
    Some(Report {
        lat,
        lon,
        symbol,
        course_deg,
        speed_kt,
        comment,
        altitude_ft: comment_alt_ft.or(compressed_alt_ft),
        wind_unit: weather::WindUnit::Knots,
    })
}

const COMPRESSED_TYPE_NMEA_MASK: u8 = 0b0001_1000;
const COMPRESSED_TYPE_NMEA_GGA: u8 = 0b0001_0000;

fn compressed_cs(c: u8, s: u8, t: u8) -> (Option<f64>, Option<f64>, Option<i32>) {
    if !(BASE91_MIN..=BASE91_MAX).contains(&t) {
        return (None, None, None);
    }
    if (t - BASE91_MIN) & COMPRESSED_TYPE_NMEA_MASK == COMPRESSED_TYPE_NMEA_GGA {
        return (None, None, compressed_altitude(c, s));
    }
    let (course, speed) = compressed_course_speed(c, s);
    (course, speed, None)
}

fn compressed_altitude(c: u8, s: u8) -> Option<i32> {
    if !(BASE91_MIN..=BASE91_MAX).contains(&c) || !(BASE91_MIN..=BASE91_MAX).contains(&s) {
        return None;
    }
    let cs = f64::from(u32::from(c - BASE91_MIN) * 91 + u32::from(s - BASE91_MIN));
    let feet = 1.002_f64.powf(cs);
    feet.is_finite().then(|| feet.round() as i32)
}

fn base91(field: &[u8]) -> Option<u32> {
    let mut value = 0u32;
    for &b in field {
        if !(BASE91_MIN..=BASE91_MAX).contains(&b) {
            return None;
        }
        value = value * 91 + u32::from(b - BASE91_MIN);
    }
    Some(value)
}

fn compressed_course_speed(c: u8, s: u8) -> (Option<f64>, Option<f64>) {
    if !(BASE91_MIN..BASE91_MAX).contains(&c) {
        return (None, None);
    }
    if !(BASE91_MIN..=BASE91_MAX).contains(&s) {
        return (None, None);
    }
    let course = f64::from(c - BASE91_MIN) * 4.0;
    let speed = 1.08_f64.powi(i32::from(s - BASE91_MIN)) - 1.0;
    (Some(course), Some(speed))
}

const MIC_E_CURRENT: u8 = b'`';
const MIC_E_OLD: u8 = b'\'';
const MIC_E_CURRENT_BETA: u8 = 0x1C;
const MIC_E_OLD_BETA: u8 = 0x1D;

const MIC_E_FIELD_LEN: usize = 8;

const MIC_E_OFFSET: u8 = 28;

const MIC_E_ALTITUDE_DATUM_M: i32 = 10_000;
const MIC_E_ALTITUDE_LEN: usize = 4;
const METRES_PER_FOOT: f64 = 0.304_8;

#[derive(Clone, Copy, PartialEq, Eq)]
enum MessageBit {
    Zero,
    Standard,
    Custom,
}

struct MicEDestination {
    lat: f64,
    north: bool,
    lon_offset: bool,
    west: bool,
    ambiguity: usize,
    message: Option<&'static str>,
}

fn destination_char(c: u8) -> Option<(Option<u8>, MessageBit, bool)> {
    match c {
        b'0'..=b'9' => Some((Some(c - b'0'), MessageBit::Zero, false)),
        b'A'..=b'J' => Some((Some(c - b'A'), MessageBit::Custom, false)),
        b'K' => Some((None, MessageBit::Custom, false)),
        b'L' => Some((None, MessageBit::Zero, false)),
        b'P'..=b'Y' => Some((Some(c - b'P'), MessageBit::Standard, true)),
        b'Z' => Some((None, MessageBit::Standard, true)),
        _ => None,
    }
}

const STANDARD_MESSAGES: [&str; 7] = [
    "Priority",
    "Special",
    "Committed",
    "Returning",
    "In Service",
    "En Route",
    "Off Duty",
];
const CUSTOM_MESSAGES: [&str; 7] = [
    "Custom-6", "Custom-5", "Custom-4", "Custom-3", "Custom-2", "Custom-1", "Custom-0",
];

fn message_type(bits: [MessageBit; 3]) -> Option<&'static str> {
    let code = bits.iter().fold(0usize, |acc, &b| {
        acc << 1 | usize::from(b != MessageBit::Zero)
    });
    if code == 0 {
        return Some("Emergency");
    }
    let standard = bits.contains(&MessageBit::Standard);
    let custom = bits.contains(&MessageBit::Custom);
    match (standard, custom) {
        (true, false) => STANDARD_MESSAGES.get(code - 1).copied(),
        (false, true) => CUSTOM_MESSAGES.get(code - 1).copied(),
        _ => None,
    }
}

fn mic_e_destination(call: &str) -> Option<MicEDestination> {
    let chars = address_chars(call).as_bytes();
    if chars.len() != 6 {
        return None;
    }
    let mut digits = [0u8; 6];
    let mut bits = [MessageBit::Zero; 3];
    let mut indicators = [false; 3];
    let mut ambiguity = 0usize;
    for (i, &c) in chars.iter().enumerate() {
        let (digit, bit, indicator) = destination_char(c)?;
        match digit {
            Some(d) if ambiguity == 0 => digits[i] = d,
            Some(_) => return None,
            None => ambiguity += 1,
        }
        match i {
            0..=2 => bits[i] = bit,
            _ if bit == MessageBit::Custom => return None,
            _ => indicators[i - 3] = indicator,
        }
    }
    let degrees = f64::from(digits[0]) * 10.0 + f64::from(digits[1]);
    let minutes = f64::from(digits[2]) * 10.0 + f64::from(digits[3]);
    let hundredths = f64::from(digits[4]) * 10.0 + f64::from(digits[5]);
    let lat = degrees + (minutes + hundredths / 100.0) / 60.0;
    if minutes >= 60.0 || !(0.0..=90.0).contains(&lat) {
        return None;
    }
    Some(MicEDestination {
        lat,
        north: indicators[0],
        lon_offset: indicators[1],
        west: indicators[2],
        ambiguity,
        message: message_type(bits),
    })
}

fn mic_e(body: &[u8], packet: &mut AprsPacket) -> Option<Report> {
    let destination = mic_e_destination(&packet.destination)?;
    let report = mic_e_report(&destination, body)?;
    packet.mic_e_message = destination.message.map(str::to_owned);
    Some(report)
}

fn mic_e_report(destination: &MicEDestination, body: &[u8]) -> Option<Report> {
    let field = body.get(..MIC_E_FIELD_LEN)?;
    let value = |at: usize| field.get(at).and_then(|b| b.checked_sub(MIC_E_OFFSET));

    let mut minutes = u32::from(value(1).filter(|&m| (10..=69).contains(&m))?);
    if minutes >= 60 {
        minutes -= 60;
    }
    let mut hundredths = u32::from(value(2).filter(|&h| h <= 99)?);
    let degrees = longitude_degrees(value(0)?, destination.lon_offset)?;
    if destination.ambiguity >= 1 {
        hundredths -= hundredths % 10;
    }
    if destination.ambiguity >= 2 {
        hundredths = 0;
    }
    if destination.ambiguity >= 3 {
        minutes -= minutes % 10;
    }
    if destination.ambiguity >= 4 {
        minutes = 0;
    }
    let lon = f64::from(degrees) + (f64::from(minutes) + f64::from(hundredths) / 100.0) / 60.0;
    let (speed_kt, course_deg) = speed_course(value(3)?, value(4)?, value(5)?)?;
    let symbol = symbol(*field.get(7)?, *field.get(6)?)?;
    let status = body.get(MIC_E_FIELD_LEN..).unwrap_or_default();
    let (comment, comment_alt_ft) = describe(mic_e_status(status));
    Some(Report {
        lat: if destination.north {
            destination.lat
        } else {
            -destination.lat
        },
        lon: if destination.west { -lon } else { lon },
        symbol,
        course_deg,
        speed_kt,
        comment,
        altitude_ft: comment_alt_ft.or_else(|| mic_e_altitude_ft(status)),
        wind_unit: weather::WindUnit::Knots,
    })
}

fn longitude_degrees(raw: u8, offset: bool) -> Option<u32> {
    if !(10..=99).contains(&raw) {
        return None;
    }
    let mut degrees = u32::from(raw) + if offset { 100 } else { 0 };
    if (180..=189).contains(&degrees) {
        degrees -= 80;
    } else if (190..=199).contains(&degrees) {
        degrees -= 190;
    }
    Some(degrees)
}

fn speed_course(sp: u8, dc: u8, se: u8) -> Option<(Option<f64>, Option<f64>)> {
    if sp > 99 || dc > 99 || se > 99 {
        return None;
    }
    let mut speed = u32::from(sp) * 10 + u32::from(dc) / 10;
    let mut course = u32::from(dc) % 10 * 100 + u32::from(se);
    if speed >= 800 {
        speed -= 800;
    }
    if course >= 400 {
        course -= 400;
    }
    if course > 360 {
        return None;
    }
    let course_deg = (course != 0).then(|| f64::from(course % 360));
    Some((Some(f64::from(speed)), course_deg))
}

/// The status text past its device type code. APRS 1.2 reuses the APRS 1.0 telemetry flags
/// `` ` `` and `'` as type codes, which Yaesu and most current radios send.
fn mic_e_status(status: &[u8]) -> &[u8] {
    match status.first().copied() {
        Some(MIC_E_OLD_BETA) => &[],
        Some(b'>' | b']' | MIC_E_CURRENT | MIC_E_OLD) => status.get(1..).unwrap_or_default(),
        _ => status,
    }
}

fn mic_e_altitude_ft(status: &[u8]) -> Option<i32> {
    let field = mic_e_status(status).get(..MIC_E_ALTITUDE_LEN)?;
    if *field.get(3)? != b'}' {
        return None;
    }
    let mut metres = 0i32;
    for &b in field.get(..3)? {
        if !(BASE91_MIN..=BASE91_MAX).contains(&b) {
            return None;
        }
        metres = metres * 91 + i32::from(b - BASE91_MIN);
    }
    Some(((f64::from(metres - MIC_E_ALTITUDE_DATUM_M) / METRES_PER_FOOT).round()) as i32)
}

fn symbol(table: u8, code: u8) -> Option<String> {
    (table.is_ascii_graphic() && code.is_ascii_graphic())
        .then(|| [char::from(table), char::from(code)].into_iter().collect())
}

fn parse_latitude(field: &[u8]) -> Option<f64> {
    let degrees = f64::from(ascii_u32(field.get(..2)?)?);
    let minutes = parse_minutes(field.get(2..7)?)?;
    let value = degrees + minutes / 60.0;
    if !(0.0..=90.0).contains(&value) {
        return None;
    }
    match *field.get(7)? {
        b'N' => Some(value),
        b'S' => Some(-value),
        _ => None,
    }
}

fn parse_longitude(field: &[u8]) -> Option<f64> {
    let degrees = f64::from(ascii_u32(field.get(..3)?)?);
    let minutes = parse_minutes(field.get(3..8)?)?;
    let value = degrees + minutes / 60.0;
    if !(0.0..=180.0).contains(&value) {
        return None;
    }
    match *field.get(8)? {
        b'E' => Some(value),
        b'W' => Some(-value),
        _ => None,
    }
}

fn parse_minutes(field: &[u8]) -> Option<f64> {
    if *field.get(2)? != b'.' {
        return None;
    }
    let mut whole = 0u32;
    let mut hundredths = 0u32;
    for (n, &at) in [0usize, 1, 3, 4].iter().enumerate() {
        let digit = match *field.get(at)? {
            b' ' => 0,
            b if b.is_ascii_digit() => u32::from(b - b'0'),
            _ => return None,
        };
        if n < 2 {
            whole = whole * 10 + digit;
        } else {
            hundredths = hundredths * 10 + digit;
        }
    }
    if whole >= 60 {
        return None;
    }
    Some(f64::from(whole) + f64::from(hundredths) / 100.0)
}

fn ascii_u32(field: &[u8]) -> Option<u32> {
    let mut value = 0u32;
    for &b in field {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value * 10 + u32::from(b - b'0');
    }
    Some(value)
}

fn course_speed(rest: &[u8]) -> (Option<f64>, Option<f64>, &[u8]) {
    const LEN: usize = 7;
    let Some(field) = rest.get(..LEN) else {
        return (None, None, rest);
    };
    let (Some(course), Some(b'/'), Some(speed)) = (
        field.get(..3).and_then(ascii_u32),
        field.get(3).copied(),
        field.get(4..7).and_then(ascii_u32),
    ) else {
        return (None, None, rest);
    };
    (
        Some(f64::from(course)),
        Some(f64::from(speed)),
        rest.get(LEN..).unwrap_or_default(),
    )
}

const ALTITUDE_TAG: &[u8] = b"/A=";
const ALTITUDE_DIGITS: usize = 6;

fn describe(rest: &[u8]) -> (Option<String>, Option<i32>) {
    let end = rest
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(0, |i| i + 1);
    let trimmed = rest.get(..end).unwrap_or_default();
    let text = latin1(trimmed);
    ((!text.is_empty()).then_some(text), altitude_ft(trimmed))
}

fn altitude_ft(comment: &[u8]) -> Option<i32> {
    let at = comment
        .windows(ALTITUDE_TAG.len())
        .position(|w| w == ALTITUDE_TAG)?;
    let field = comment
        .get(at + ALTITUDE_TAG.len()..)?
        .get(..ALTITUDE_DIGITS)?;
    match field.split_first()? {
        (b'-', digits) => ascii_u32(digits)
            .and_then(|v| i32::try_from(v).ok())
            .map(|v| -v),
        _ => ascii_u32(field).and_then(|v| i32::try_from(v).ok()),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MicEBit {
    #[default]
    Zero,
    Standard,
    Custom,
}

#[derive(Clone, Copy, Debug)]
pub struct MicE<'a> {
    pub lat: f64,
    pub lon: f64,
    pub speed_kt: u32,
    pub course_deg: u32,
    pub symbol: &'a str,
    pub bits: [MicEBit; 3],
    pub ambiguity: usize,
    pub status: &'a str,
}

impl Default for MicE<'_> {
    fn default() -> Self {
        Self {
            lat: 0.0,
            lon: 0.0,
            speed_kt: 0,
            course_deg: 0,
            symbol: "/>",
            bits: [MicEBit::Zero; 3],
            ambiguity: 0,
            status: "",
        }
    }
}

impl MicE<'_> {
    #[must_use]
    pub fn destination(&self) -> String {
        let digits = hundredths_of_a_minute(self.lat);
        let carried = [
            self.bits[0],
            self.bits[1],
            self.bits[2],
            indicator(self.lat >= 0.0),
            indicator(!(10.0..100.0).contains(&self.lon.abs().trunc())),
            indicator(self.lon < 0.0),
        ];
        (0..6)
            .map(|i| {
                let ambiguous = i + self.ambiguity >= 6;
                encode_destination_char(digits[i], carried[i], ambiguous)
            })
            .collect()
    }

    #[must_use]
    pub fn info(&self) -> String {
        let digits = hundredths_of_a_minute(self.lon);
        let minutes = u32::from(digits[2]) * 10 + u32::from(digits[3]);
        let hundredths = u32::from(digits[4]) * 10 + u32::from(digits[5]);
        let symbol = self.symbol.as_bytes();
        let longitude = [
            longitude_degrees_byte(self.lon.abs().trunc() as u32),
            longitude_minutes_byte(minutes),
            (hundredths + 28) as u8,
        ];

        let mut out = String::with_capacity(9 + self.status.len());
        out.push('`');
        for byte in longitude
            .into_iter()
            .chain(speed_course_bytes(self.speed_kt, self.course_deg))
        {
            out.push(char::from(byte));
        }
        out.push(char::from(symbol.get(1).copied().unwrap_or(b'>')));
        out.push(char::from(symbol.first().copied().unwrap_or(b'/')));
        out.push_str(self.status);
        out
    }
}

impl MicE<'_> {
    #[must_use]
    pub fn altitude_field(alt_ft: i32) -> String {
        let metres = (f64::from(alt_ft) * 0.304_8).round() as i32 + 10_000;
        let clamped = metres.clamp(0, 91 * 91 * 91 - 1);
        let digits = [clamped / (91 * 91), clamped / 91 % 91, clamped % 91];
        digits
            .iter()
            .map(|&d| char::from(d as u8 + 33))
            .chain(std::iter::once('}'))
            .collect()
    }
}

fn hundredths_of_a_minute(degrees: f64) -> [u8; 6] {
    let total = (degrees.abs() * 6_000.0).round() as u32;
    let (deg, minutes, hundredths) = (total / 6_000, total / 100 % 60, total % 100);
    [
        (deg / 10 % 10) as u8,
        (deg % 10) as u8,
        (minutes / 10) as u8,
        (minutes % 10) as u8,
        (hundredths / 10) as u8,
        (hundredths % 10) as u8,
    ]
}

fn indicator(set: bool) -> MicEBit {
    if set {
        MicEBit::Standard
    } else {
        MicEBit::Zero
    }
}

fn encode_destination_char(digit: u8, bit: MicEBit, ambiguous: bool) -> char {
    let base = match bit {
        MicEBit::Zero => b'0',
        MicEBit::Standard => b'P',
        MicEBit::Custom => b'A',
    };
    if ambiguous {
        return char::from(match bit {
            MicEBit::Zero => b'L',
            MicEBit::Standard => b'Z',
            MicEBit::Custom => b'K',
        });
    }
    char::from(base + digit)
}

fn longitude_degrees_byte(degrees: u32) -> u8 {
    let raw = match degrees {
        0..=9 => degrees + 90,
        10..=99 => degrees,
        100..=109 => degrees - 20,
        _ => degrees.saturating_sub(100),
    };
    (raw + 28).min(127) as u8
}

fn longitude_minutes_byte(minutes: u32) -> u8 {
    let raw = if minutes < 10 { minutes + 60 } else { minutes };
    (raw + 28) as u8
}

fn speed_course_bytes(speed_kt: u32, course_deg: u32) -> [u8; 3] {
    let (tens, units) = (speed_kt.min(799) / 10, speed_kt.min(799) % 10);
    let course = course_deg.min(360);
    let sp = if tens < 20 { tens + 80 } else { tens };
    let dc = units * 10 + course / 100 + 4;
    [(sp + 28) as u8, (dc + 28) as u8, (course % 100 + 28) as u8]
}

const APRS_CHANNELS: &[HzRange] = &[HzRange::mhz(144.3, 145.2)];

fn aprs_signatures() -> Vec<SignalSignature> {
    vec![
        SignalSignature::new(
            "APRS / AX.25 (AFSK over FM)",
            &[Modulation::Fm, Modulation::Fsk2],
            HzRange::new(6_000.0, 20_000.0),
            "audio tones inside an FM channel, at packet speed",
        )
        .symbol_rate(HzRange::new(1_000.0, 2_400.0))
        .deviation(HzRange::new(1_500.0, 5_000.0))
        .on(APRS_CHANNELS),
    ]
}

fn aprs_trial() -> sdrmm_wire::SignalTrial {
    sdrmm_wire::SignalTrial::proven_by(EventKind::named("aprs"))
}

pub(crate) fn aprs_decoder() -> Native<AprsParams> {
    let decoder = Native::new::<AprsChannel>(occupied_band)
        .filter(|p| Ok(channel_filter(p)))
        .home(144_800_000.0)
        .signatures(aprs_signatures)
        .trial(aprs_trial)
        .form(aprs_form)
        .kinds(aprs_kinds);
    cfg_select! {
        any(test, feature = "synth") => decoder.synth(synth::SIGNALS).recipes(synth::RECIPES),
        _ => decoder,
    }
}

pub(crate) fn aprs_form() -> Vec<SettingField> {
    vec![
        SettingField::new("mode", "Mode", Control::choice::<AprsMode>()).title("APRS mode"),
        SettingField::bandwidth(&[12_500.0, 25_000.0]),
    ]
}

fn aprs_kinds() -> Vec<KindSpec> {
    vec![crate::aprs::aprs_kind()]
}

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use sdrmm_wire::ChannelParams;

    use std::f64::consts::TAU;

    use sdrmm_modem::keying::Burst;

    use sdrmm_modem::packet::{AFSK_BAUD, AFSK_MARK_HZ, AFSK_SPACE_HZ, DEVIATION_HZ};

    use super::{
        encoder::{PREAMBLE_FLAGS, TRAILING_FLAGS, compose, push_flags, push_frame},
        *,
    };
    use sdrmm_decoder::encoder::burst;
    use sdrmm_decoder::encoder::{Carries, EncoderError, Modulator, NativeModulator, TxPayload};
    use sdrmm_decoder_test_support::settings;

    const RATE: f64 = 48_000.0;

    fn mode_settings(mode: AprsMode) -> ChannelSettings {
        settings(
            ChannelParams::new(
                "aprs",
                &AprsParams {
                    mode,
                    ..AprsParams::default()
                },
            )
            .expect("aprs settings"),
        )
    }

    fn channel(mode: AprsMode) -> AprsChannel {
        AprsChannel::new(ChannelCtx::at(RATE), mode_settings(mode)).unwrap()
    }

    fn transmitter(mode: AprsMode) -> AprsModulator {
        AprsModulator::new(&AprsEncoderSettings { mode }).unwrap()
    }

    fn keyed(mode: AprsMode, frame: &[u8]) -> Vec<Complex<f32>> {
        let mut tx = transmitter(mode);
        tx.submit(TxPayload::Frame(frame.to_vec())).unwrap();
        burst(&mut tx)
    }

    fn keyed_frames(mode: AprsMode, frames: &[&[u8]], fcs_error: u16) -> Vec<Complex<f32>> {
        let mut tx = transmitter(mode);
        let mut bits = Vec::new();
        push_flags(&mut bits, PREAMBLE_FLAGS);
        for frame in frames {
            push_frame(&mut bits, frame, fcs_error);
        }
        push_flags(&mut bits, TRAILING_FLAGS);
        tx.key_bits(bits).unwrap();
        burst(&mut tx)
    }

    fn decode(mode: AprsMode, iq: &[Complex<f32>]) -> Vec<AprsPacket> {
        let mut chan = channel(mode);
        let mut out = ChannelOutputs::default();
        chan.process(iq, &mut out);
        packets(&out)
    }

    fn decode_ragged(mode: AprsMode, iq: &[Complex<f32>]) -> Vec<AprsPacket> {
        let mut chan = channel(mode);
        let mut out = ChannelOutputs::default();
        let mut all = Vec::new();
        let mut pos = 0;
        for len in [997usize, 1, 4_096, 65, 2_048, 7, 1_024].iter().cycle() {
            if pos >= iq.len() {
                break;
            }
            let end = (pos + len).min(iq.len());
            out.reset();
            chan.process(&iq[pos..end], &mut out);
            assert!(out.audio_pcm.is_empty(), "aprs must not produce audio");
            all.extend(packets(&out));
            pos = end;
        }
        all
    }

    fn packets(out: &ChannelOutputs) -> Vec<AprsPacket> {
        out.events
            .iter()
            .map(|e| {
                e.read::<AprsPacket>()
                    .unwrap_or_else(|| panic!("unexpected event {e:?}"))
            })
            .collect()
    }

    fn only(packets: Vec<AprsPacket>) -> AprsPacket {
        assert_eq!(packets.len(), 1, "{packets:#?}");
        packets.into_iter().next().unwrap()
    }

    const POSITION_INFO: &str = "!4807.38N/01131.00E>088/036/A=000432 Testing";

    fn position_frame() -> Vec<u8> {
        AprsModulator::ui_frame("DL1ABC-9", "APRS", &["WIDE1-1*", "WIDE2-1"], POSITION_INFO)
    }

    fn assert_position_packet(packet: &AprsPacket) {
        assert_eq!(packet.source, "DL1ABC-9");
        assert_eq!(packet.destination, "APRS");
        assert_eq!(packet.path, ["WIDE1-1*", "WIDE2-1"]);
        assert_eq!(packet.info, POSITION_INFO);
        assert_eq!(
            packet.tnc2,
            "DL1ABC-9>APRS,WIDE1-1*,WIDE2-1:!4807.38N/01131.00E>088/036/A=000432 Testing"
        );
        let (lat, lon) = (packet.lat.unwrap(), packet.lon.unwrap());
        assert!((lat - 48.123).abs() < 1e-4, "lat {lat}");
        assert!((lon - 11.516_666_7).abs() < 1e-4, "lon {lon}");
        assert_eq!(packet.symbol.as_deref(), Some("/>"));
        assert_eq!(packet.course_deg, Some(88.0));
        assert_eq!(packet.speed_kt, Some(36.0));
        assert_eq!(packet.altitude_ft, Some(432));
        assert_eq!(packet.comment.as_deref(), Some("/A=000432 Testing"));
    }

    #[test]
    fn the_scope_reads_both_modes_as_two_levels_at_their_baud() {
        for (mode, baud) in [
            (AprsMode::Afsk1200, 1_200.0),
            (AprsMode::G3ruh9600, 9_600.0),
        ] {
            let mut chan = channel(mode);
            let mut out = ChannelOutputs::default();
            out.symbols.set_wanted(true);
            chan.process(&keyed(mode, &position_frame()), &mut out);
            let tap = &out.symbols;
            assert_eq!(packets(&out).len(), 1, "{mode:?}");
            assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Level));
            assert_eq!(tap.reference.len(), 2);
            assert!(tap.symbols.len() > 200, "{mode:?}: {}", tap.symbols.len());
            assert_eq!(tap.symbol_rate, baud);
            assert!(tap.evm < 0.2, "{mode:?}: EVM {}", tap.evm);
        }
    }

    #[test]
    fn afsk1200_round_trips_a_position_report() {
        let iq = keyed(AprsMode::Afsk1200, &position_frame());
        assert_position_packet(&only(decode(AprsMode::Afsk1200, &iq)));
    }

    #[test]
    fn g3ruh9600_round_trips_the_same_frame() {
        let iq = keyed(AprsMode::G3ruh9600, &position_frame());
        assert_position_packet(&only(decode(AprsMode::G3ruh9600, &iq)));
    }

    #[test]
    fn ragged_blocks_match_one_shot_exactly() {
        for (mode, iq) in [
            (
                AprsMode::Afsk1200,
                keyed(AprsMode::Afsk1200, &position_frame()),
            ),
            (
                AprsMode::G3ruh9600,
                keyed(AprsMode::G3ruh9600, &position_frame()),
            ),
        ] {
            assert_eq!(
                decode(mode, &iq),
                decode_ragged(mode, &iq),
                "{mode:?} split-dependent"
            );
        }
    }

    #[test]
    fn degrees_plus_minutes_past_the_pole_or_the_meridian_are_rejected() {
        assert_eq!(parse_latitude(b"9059.99N"), None);
        assert_eq!(parse_latitude(b"9000.00N"), Some(90.0));
        assert_eq!(parse_longitude(b"18059.99E"), None);
        assert_eq!(parse_longitude(b"18000.00E"), Some(180.0));
        assert!(mic_e_destination("905959").is_none());
        assert!(mic_e_destination("900000").is_some());
    }

    #[test]
    fn compressed_position_decodes_to_the_same_place_as_the_spec_example() {
        let frame = AprsModulator::ui_frame("DL1ABC", "APRS", &[], "!/5L!!<*e7>7P[Compressed");
        let packet = only(decode(
            AprsMode::Afsk1200,
            &keyed(AprsMode::Afsk1200, &frame),
        ));
        let (lat, lon) = (packet.lat.unwrap(), packet.lon.unwrap());
        assert!((lat - 49.5).abs() < 1e-4, "lat {lat}");
        assert!((lon + 72.75).abs() < 1e-4, "lon {lon}");
        assert_eq!(packet.symbol.as_deref(), Some("/>"));
        assert_eq!(packet.course_deg, Some(88.0));
        let speed = packet.speed_kt.unwrap();
        assert!((speed - 36.2).abs() < 0.1, "speed {speed}");
        assert_eq!(packet.comment.as_deref(), Some("Compressed"));
    }

    #[test]
    fn a_weather_station_reports_wind_instead_of_course() {
        let frame = AprsModulator::ui_frame(
            "DL1ABC-13",
            "APRS",
            &[],
            "!4903.50N/07201.75W_220/004g005t077r000p000P000h50b09900wRSW",
        );
        let packet = only(decode(
            AprsMode::Afsk1200,
            &keyed(AprsMode::Afsk1200, &frame),
        ));
        assert_eq!(packet.symbol.as_deref(), Some("/_"));
        assert_eq!(packet.course_deg, None);
        assert_eq!(packet.speed_kt, None);
        assert_eq!(packet.comment.as_deref(), Some("wRSW"));
        let weather = packet.weather.expect("weather");
        assert_eq!(weather.wind_dir_deg, Some(220));
        assert_eq!(weather.humidity_pct, Some(50));
        let temperature = weather.temperature_c.expect("temperature");
        assert!((temperature - 25.0).abs() < 0.01, "{temperature}");
    }

    #[test]
    fn a_positionless_weather_report_decodes_without_a_position() {
        let frame = AprsModulator::ui_frame(
            "DL1ABC-13",
            "APRS",
            &[],
            "_10090556c220s004g005t077r000p000P000h50b09900",
        );
        let packet = only(decode(
            AprsMode::Afsk1200,
            &keyed(AprsMode::Afsk1200, &frame),
        ));
        assert_eq!(packet.lat, None);
        let pressure = packet
            .weather
            .and_then(|w| w.pressure_hpa)
            .expect("pressure");
        assert!((pressure - 990.0).abs() < 0.01, "{pressure}");
    }

    #[test]
    fn compressed_gga_report_carries_altitude_instead_of_course_and_speed() {
        let frame = AprsModulator::ui_frame("DL1ABC", "APRS", &[], "!/5L!!<*e7>S]T");
        let packet = only(decode(
            AprsMode::Afsk1200,
            &keyed(AprsMode::Afsk1200, &frame),
        ));
        assert_eq!(packet.course_deg, None, "course must not be invented");
        assert_eq!(packet.speed_kt, None, "speed must not be invented");
        let alt = packet.altitude_ft.expect("altitude from the cs pair");
        assert!((alt - 10_004).abs() <= 1, "altitude {alt} ft");
    }

    #[test]
    fn explicit_altitude_overrides_the_compressed_one() {
        let frame = AprsModulator::ui_frame("DL1ABC", "APRS", &[], "!/5L!!<*e7>S]T/A=001234");
        let packet = only(decode(
            AprsMode::Afsk1200,
            &keyed(AprsMode::Afsk1200, &frame),
        ));
        assert_eq!(packet.altitude_ft, Some(1_234));
    }

    #[test]
    fn timestamped_report_skips_the_timestamp() {
        let frame =
            AprsModulator::ui_frame("DL1ABC", "APRS", &[], "@092345z4807.38N/01131.00E>Zulu");
        let packet = only(decode(
            AprsMode::Afsk1200,
            &keyed(AprsMode::Afsk1200, &frame),
        ));
        assert!((packet.lat.unwrap() - 48.123).abs() < 1e-4);
        assert_eq!(packet.comment.as_deref(), Some("Zulu"));
    }

    fn read(info: &str) -> AprsPacket {
        let mut frame = AprsModulator::ui_frame("DL1ABC-9", "APRS", &[], info);
        frame.extend([0, 0]);
        parse_frame(&frame).expect("a packet")
    }

    fn shown(packet: &AprsPacket) -> sdrmm_wire::present::Presentation {
        DecoderEvent::of(packet).present()
    }

    fn assert_marks(packet: &AprsPacket, name: &str, killed: bool) {
        let expected = AprsObject {
            name: name.to_owned(),
            killed,
        };
        assert_eq!(packet.object, Some(expected));
        assert_eq!(packet.source, "DL1ABC-9");
    }

    fn assert_at(packet: &AprsPacket, lat: f64, lon: f64) {
        let at = (packet.lat.expect("lat"), packet.lon.expect("lon"));
        assert!((at.0 - lat).abs() < 1e-4, "lat {}", at.0);
        assert!((at.1 - lon).abs() < 1e-4, "lon {}", at.1);
    }

    const LEADER: &str = ";LEADER   *092345z4903.50N/07201.75W>088/036";

    #[test]
    fn an_object_reads_its_name_place_and_course() {
        let frame = AprsModulator::ui_frame("DL1ABC-9", "APRS", &[], LEADER);
        let heard = only(decode(
            AprsMode::Afsk1200,
            &keyed(AprsMode::Afsk1200, &frame),
        ));
        for packet in [read(LEADER), heard] {
            assert_marks(&packet, "LEADER", false);
            assert_at(&packet, 49.058_33, -72.029_17);
            assert_eq!(packet.symbol.as_deref(), Some("/>"));
            assert_eq!(packet.course_deg, Some(88.0));
            assert_eq!(packet.speed_kt, Some(36.0));
            assert!(!shown(&packet).gone);
        }
    }

    #[test]
    fn a_killed_object_is_gone_and_keeps_its_place() {
        let packet = read(&LEADER.replace('*', "_"));
        assert_marks(&packet, "LEADER", true);
        assert_at(&packet, 49.058_33, -72.029_17);
        let view = shown(&packet);
        assert!(view.gone);
        assert!(view.place.is_some());
    }

    #[test]
    fn a_compressed_object_reads_its_place() {
        let packet = read(";LEADER   *092345z/5L!!<*e7>7P[");
        assert_marks(&packet, "LEADER", false);
        assert_at(&packet, 49.5, -72.75);
        assert_eq!(packet.course_deg, Some(88.0));
    }

    #[test]
    fn items_read_live_killed_and_compressed() {
        assert_marks(&read(")AID #2!4903.50N/07201.75WA"), "AID #2", false);
        assert_marks(&read(")AID #2_4903.50N/07201.75WA"), "AID #2", true);
        let packet = read(")MOBILE!\\5L!!<*e79 sT");
        assert_marks(&packet, "MOBILE", false);
        assert_at(&packet, 49.5, -72.75);
        assert_eq!(packet.symbol.as_deref(), Some("\\9"));
        assert_eq!(packet.course_deg, None);
    }

    #[test]
    fn a_weather_object_reports_wind_instead_of_course() {
        let packet = read(&format!(
            ";{:<9}*092345z4903.50N/07201.75W_220/004g005t077h50b09900",
            "WX"
        ));
        assert_marks(&packet, "WX", false);
        assert_eq!(packet.course_deg, None);
        let weather = packet.weather.expect("weather");
        assert_eq!(weather.wind_dir_deg, Some(220));
        assert_eq!(weather.humidity_pct, Some(50));
        let temperature = weather.temperature_c.expect("temperature");
        assert!((temperature - 25.0).abs() < 0.01, "{temperature}");
    }

    #[test]
    fn an_area_shape_is_not_course_and_speed() {
        let packet = read(&format!(
            ";{:<9}*092345z4903.50N\\07201.75Wl100/110",
            "AREA"
        ));
        assert_marks(&packet, "AREA", false);
        assert_eq!(packet.course_deg, None);
        assert_eq!(packet.speed_kt, None);
        assert_eq!(packet.comment.as_deref(), Some("100/110"));
    }

    #[test]
    fn a_relayed_packet_reads_as_its_original_sender() {
        let packet = read("}DL2XYZ-7>APRS,TCPIP,DL1ABC-9*:!4807.38N/01131.00E>");
        assert_eq!(packet.source, "DL2XYZ-7");
        assert_eq!(packet.path, ["TCPIP", "DL1ABC-9*"]);
        assert_eq!(packet.relay.as_deref(), Some("DL1ABC-9"));
        assert_at(&packet, 48.123, 11.516_67);
        assert_eq!(packet.info, "!4807.38N/01131.00E>");
        assert!(packet.tnc2.starts_with("DL1ABC-9>APRS:}"));
    }

    #[test]
    fn a_relayed_object_keeps_its_name_sender_and_relay() {
        let packet = read(&format!("}}DL2XYZ-7>APRS,TCPIP*:{LEADER}"));
        assert_eq!(shown(&packet).entity.as_deref(), Some("LEADER"));
        assert_eq!(packet.source, "DL2XYZ-7");
        assert_eq!(packet.relay.as_deref(), Some("DL1ABC-9"));
    }

    #[test]
    fn a_relayed_mic_e_report_reads_the_inner_destination() {
        let report = MicE {
            lat: 48.123,
            lon: 11.516_666_7,
            ..MicE::default()
        };
        let packet = read(&format!(
            "}}DL2XYZ-7>{},TCPIP*:{}",
            report.destination(),
            report.info()
        ));
        assert_eq!(packet.source, "DL2XYZ-7");
        assert_at(&packet, 48.123, 11.516_67);
        assert_eq!(packet.mic_e_message.as_deref(), Some("Emergency"));
    }

    #[test]
    fn nested_packets_open_three_deep() {
        let placed = "!4807.38N/01131.00E>";
        let three = read(&format!("}}A1A>APRS:}}B1B>APRS:}}C1C>APRS:{placed}"));
        assert_eq!(three.source, "C1C");
        assert_eq!(three.relay.as_deref(), Some("DL1ABC-9"));
        assert_at(&three, 48.123, 11.516_67);

        let four = read(&format!(
            "}}A1A>APRS:}}B1B>APRS:}}C1C>APRS:}}D1D>APRS:{placed}"
        ));
        assert_eq!(four.source, "C1C");
        assert!(four.info.starts_with('}'));
        assert_eq!(four.lat, None);
        assert_eq!(four.relay.as_deref(), Some("DL1ABC-9"));

        assert_eq!(read(&"}".repeat(250)).relay, None);
    }

    #[test]
    fn chat_that_starts_like_an_object_stays_a_plain_packet() {
        for info in [
            "; K2YYD-10 DE N2RQ-9 (FN30FQ) QTC 0...",
            ")wow! nice",
            ";LEADER   *092345z4903.50N/072",
        ] {
            let packet = read(info);
            assert_eq!(packet.object, None, "{info}");
            assert_eq!(shown(&packet).entity.as_deref(), Some("DL1ABC-9"));
        }
    }

    #[test]
    fn a_corrupt_fcs_emits_nothing() {
        let iq = keyed_frames(AprsMode::Afsk1200, &[&position_frame()], 0x0501);
        assert!(decode(AprsMode::Afsk1200, &iq).is_empty());
    }

    fn settled(chan: &mut AprsChannel, iq: &[Complex<f32>]) -> (Vec<AprsPacket>, u32) {
        let mut out = ChannelOutputs::default();
        chan.process(iq, &mut out);
        let silence = vec![Complex::new(0.0, 0.0); 2 * SETTLE_SAMPLES as usize];
        chan.process(&silence, &mut out);
        (packets(&out), out.losses().rejected())
    }

    #[test]
    fn a_frame_no_lane_mends_counts_once_as_rejected() {
        let iq = keyed_frames(AprsMode::Afsk1200, &[&position_frame()], 0x0501);
        let (heard, rejected) = settled(&mut channel(AprsMode::Afsk1200), &iq);
        assert!(heard.is_empty());
        assert_eq!(rejected, 1);

        let iq = keyed(AprsMode::Afsk1200, &position_frame());
        let (heard, rejected) = settled(&mut channel(AprsMode::Afsk1200), &iq);
        assert_eq!(heard.len(), 1);
        assert_eq!(rejected, 0);
    }

    #[test]
    fn a_weak_wrong_bit_is_repaired_and_a_confident_one_is_not() {
        let mut frame = position_frame();
        frame.extend(sdrmm_dsp::crc16_x25(&frame).to_le_bytes());
        let bit = (frame.len() - 2) * 8 + 3;
        frame[bit / 8] ^= 1 << (bit % 8);
        let mut reliability = vec![1.0; frame.len() * 8];
        let heard = |reliability: &[f32]| {
            let mut mended = Vec::new();
            let soft = SoftFrame {
                bytes: &frame,
                reliability,
                whole: true,
            };
            checked(soft, &mut mended).map(|()| parse_frame(&mended).expect("a packet"))
        };
        assert_eq!(heard(&reliability).err(), Some(Unheard::Corrupt));
        reliability[bit] = 0.1;
        assert_position_packet(&heard(&reliability).expect("repaired"));

        let noise = [0xFFu8; MIN_FRAME_BYTES];
        assert!(!framed(&noise));
        assert_eq!(parse_frame(&noise), None);
        assert!(framed(&frame));
    }

    #[test]
    fn long_runs_of_ones_in_the_info_field_survive_stuffing() {
        let info = ">stuffing \u{7f}\u{7f}~~ test";
        let frame = AprsModulator::ui_frame("DL1ABC-1", "APRS", &[], info);
        let packet = only(decode(
            AprsMode::Afsk1200,
            &keyed(AprsMode::Afsk1200, &frame),
        ));
        assert_eq!(packet.info, info);
        assert_eq!(packet.lat, None);
    }

    #[test]
    fn two_frames_sharing_a_flag_both_decode() {
        let first = AprsModulator::ui_frame("DL1ABC-1", "APRS", &[], ">first");
        let second = AprsModulator::ui_frame("DL1ABC-2", "APRS", &["WIDE1-1"], ">second");
        let iq = keyed_frames(AprsMode::Afsk1200, &[&first, &second], 0);
        let decoded = decode(AprsMode::Afsk1200, &iq);
        assert_eq!(decoded.len(), 2, "{decoded:#?}");
        assert_eq!(decoded[0].tnc2, "DL1ABC-1>APRS:>first");
        assert_eq!(decoded[1].tnc2, "DL1ABC-2>APRS,WIDE1-1:>second");
    }

    #[test]
    fn the_spec_worked_example_decodes_to_its_published_values() {
        let frame = AprsModulator::ui_frame("DL1ABC-7", "S32U6T", &["WIDE2-2"], "`(_fn\"Oj/");
        let packet = only(decode(
            AprsMode::Afsk1200,
            &keyed(AprsMode::Afsk1200, &frame),
        ));
        assert_eq!(packet.source, "DL1ABC-7");
        assert_eq!(packet.destination, "S32U6T");
        assert_eq!(packet.path, ["WIDE2-2"]);
        assert_eq!(packet.info, "`(_fn\"Oj/");
        assert_eq!(packet.tnc2, "DL1ABC-7>S32U6T,WIDE2-2:`(_fn\"Oj/");

        let lat = packet.lat.unwrap();
        assert!((lat - (33.0 + 25.64 / 60.0)).abs() < 1e-9, "lat {lat}");
        let lon = packet.lon.unwrap();
        assert!((lon + (12.0 + 7.74 / 60.0)).abs() < 1e-9, "lon {lon}");
        assert_eq!(packet.speed_kt, Some(20.0));
        assert_eq!(packet.course_deg, Some(251.0));
        assert_eq!(packet.symbol.as_deref(), Some("/j"));
        assert_eq!(packet.mic_e_message.as_deref(), Some("Returning"));
        assert_eq!(packet.comment, None);
        assert_eq!(packet.altitude_ft, None);
    }

    #[test]
    fn the_spec_longitude_example_needs_the_hundred_degree_offset() {
        let frame = AprsModulator::ui_frame("DL1ABC-7", "S32UVT", &[], "`(_fn\"Oj/");
        let packet = only(decode(
            AprsMode::Afsk1200,
            &keyed(AprsMode::Afsk1200, &frame),
        ));
        let lon = packet.lon.unwrap();
        assert!((lon + (112.0 + 7.74 / 60.0)).abs() < 1e-9, "lon {lon}");
        assert!((packet.lat.unwrap() - (33.0 + 25.64 / 60.0)).abs() < 1e-9);
    }

    fn mic_e_frame(report: &MicE) -> Vec<u8> {
        AprsModulator::ui_frame("DL1ABC-9", &report.destination(), &[], &report.info())
    }

    fn mic_e_packet(report: &MicE) -> AprsPacket {
        only(decode(
            AprsMode::Afsk1200,
            &keyed(AprsMode::Afsk1200, &mic_e_frame(report)),
        ))
    }

    #[test]
    fn mic_e_round_trips_positions_in_every_hemisphere_and_longitude_range() {
        for (lat, lon) in [
            (48.123_0, 11.516_67),
            (-33.875_0, -151.205_0),
            (37.775_0, -122.418_3),
            (60.170_0, 5.183_3),
            (-1.283_3, 36.816_7),
            (0.0, 0.0),
        ] {
            let packet = mic_e_packet(&MicE {
                lat,
                lon,
                ..MicE::default()
            });
            let (got_lat, got_lon) = (packet.lat.unwrap(), packet.lon.unwrap());
            assert!((got_lat - lat).abs() < 1.0 / 6_000.0, "{lat} -> {got_lat}");
            assert!((got_lon - lon).abs() < 1.0 / 6_000.0, "{lon} -> {got_lon}");
        }
    }

    #[test]
    fn mic_e_round_trips_speed_and_course() {
        for (speed_kt, course_deg, expected_course) in [
            (0, 0, None),
            (20, 251, Some(251.0)),
            (1, 1, Some(1.0)),
            (199, 199, Some(199.0)),
            (200, 200, Some(200.0)),
            (799, 359, Some(359.0)),
            (55, 360, Some(0.0)),
        ] {
            let packet = mic_e_packet(&MicE {
                lat: 48.0,
                lon: 11.0,
                speed_kt,
                course_deg,
                ..MicE::default()
            });
            assert_eq!(
                packet.speed_kt,
                Some(f64::from(speed_kt)),
                "{speed_kt} kt / {course_deg}°"
            );
            assert_eq!(
                packet.course_deg, expected_course,
                "{speed_kt} kt / {course_deg}°"
            );
        }
    }

    #[test]
    fn mic_e_names_every_message_code() {
        use MicEBit::{Custom, Standard, Zero};
        for (bits, name) in [
            ([Standard, Standard, Standard], Some("Off Duty")),
            ([Standard, Standard, Zero], Some("En Route")),
            ([Standard, Zero, Standard], Some("In Service")),
            ([Standard, Zero, Zero], Some("Returning")),
            ([Zero, Standard, Standard], Some("Committed")),
            ([Zero, Standard, Zero], Some("Special")),
            ([Zero, Zero, Standard], Some("Priority")),
            ([Zero, Zero, Zero], Some("Emergency")),
            ([Custom, Custom, Custom], Some("Custom-0")),
            ([Custom, Custom, Zero], Some("Custom-1")),
            ([Custom, Zero, Custom], Some("Custom-2")),
            ([Custom, Zero, Zero], Some("Custom-3")),
            ([Zero, Custom, Custom], Some("Custom-4")),
            ([Zero, Custom, Zero], Some("Custom-5")),
            ([Zero, Zero, Custom], Some("Custom-6")),
            ([Standard, Custom, Zero], None),
            ([Custom, Zero, Standard], None),
        ] {
            let packet = mic_e_packet(&MicE {
                lat: 48.0,
                lon: 11.0,
                bits,
                ..MicE::default()
            });
            assert_eq!(packet.mic_e_message.as_deref(), name, "{bits:?}");
            assert!(packet.lat.is_some(), "{bits:?}");
        }
    }

    #[test]
    fn mic_e_position_ambiguity_blanks_both_coordinates() {
        let (lat, lon) = (33.427_33, -112.129_0);
        for (ambiguity, lat_hundredths, lon_hundredths) in [
            (0usize, 25.64, 7.74),
            (1, 25.60, 7.70),
            (2, 25.00, 7.00),
            (3, 20.00, 0.00),
            (4, 0.00, 0.00),
        ] {
            let packet = mic_e_packet(&MicE {
                lat,
                lon,
                ambiguity,
                ..MicE::default()
            });
            let want_lat = 33.0 + lat_hundredths / 60.0;
            let want_lon = -(112.0 + lon_hundredths / 60.0);
            assert!(
                (packet.lat.unwrap() - want_lat).abs() < 1e-9,
                "ambiguity {ambiguity}: lat {:?}",
                packet.lat
            );
            assert!(
                (packet.lon.unwrap() - want_lon).abs() < 1e-9,
                "ambiguity {ambiguity}: lon {:?}",
                packet.lon
            );
        }
    }

    #[test]
    fn mic_e_altitude_decodes_from_the_status_text() {
        assert_eq!(MicE::altitude_field(200), "\"4T}");
        for alt_ft in [-30, 0, 200, 1_234, 38_000] {
            let status = MicE::altitude_field(alt_ft);
            let packet = mic_e_packet(&MicE {
                lat: 48.0,
                lon: 11.0,
                status: &status,
                ..MicE::default()
            });
            let got = packet.altitude_ft.unwrap();
            assert!((got - alt_ft).abs() <= 2, "{alt_ft} ft -> {got} ft");
            assert_eq!(packet.comment.as_deref(), Some(status.as_str()));
        }
    }

    #[test]
    fn mic_e_altitude_survives_a_kenwood_type_code() {
        for prefix in [">", "]"] {
            let status = format!("{prefix}{} Hello", MicE::altitude_field(1_000));
            let packet = mic_e_packet(&MicE {
                lat: 48.0,
                lon: 11.0,
                status: &status,
                ..MicE::default()
            });
            assert!(
                (packet.altitude_ft.unwrap() - 1_000).abs() <= 2,
                "{prefix}: {:?}",
                packet.altitude_ft
            );
            assert_eq!(
                packet.comment.as_deref(),
                Some(format!("{} Hello", MicE::altitude_field(1_000)).as_str())
            );
        }
    }

    #[test]
    fn mic_e_reads_neither_an_altitude_nor_a_comment_out_of_what_is_not_one() {
        let packet = mic_e_packet(&MicE {
            lat: 48.0,
            lon: 11.0,
            status: "not an altitude}",
            ..MicE::default()
        });
        assert_eq!(packet.altitude_ft, None);
        assert_eq!(packet.comment.as_deref(), Some("not an altitude}"));

        let packet = mic_e_packet(&MicE {
            lat: 48.0,
            lon: 11.0,
            status: "\u{1d}7200007100",
            ..MicE::default()
        });
        assert_eq!(packet.comment, None);
        assert_eq!(packet.altitude_ft, None);
        assert!(packet.lat.is_some(), "telemetry must not lose the position");
    }

    #[test]
    fn mic_e_altitude_and_comment_survive_a_yaesu_type_code() {
        for prefix in ["`", "'"] {
            let status = format!("{prefix}\"4T}}146.520MHz_%");
            let packet = mic_e_packet(&MicE {
                lat: 48.0,
                lon: 11.0,
                status: &status,
                ..MicE::default()
            });
            assert_eq!(packet.altitude_ft, Some(200), "{prefix}");
            assert_eq!(packet.comment.as_deref(), Some("\"4T}146.520MHz_%"));
        }
    }

    #[test]
    fn a_truncated_mic_e_field_yields_no_position() {
        let frame = AprsModulator::ui_frame("DL1ABC-9", "S32U6T", &[], "`(_fn\"O");
        let packet = only(decode(
            AprsMode::Afsk1200,
            &keyed(AprsMode::Afsk1200, &frame),
        ));
        assert_eq!(packet.lat, None);
        assert_eq!(packet.mic_e_message, None);
        assert_eq!(packet.info, "`(_fn\"O");
    }

    #[test]
    fn a_mic_e_information_field_under_an_ordinary_destination_decodes_nothing() {
        for destination in ["APRS", "N0CALL", "S32U6"] {
            let frame = AprsModulator::ui_frame("DL1ABC-9", destination, &[], "`(_fn\"Oj/");
            let packet = only(decode(
                AprsMode::Afsk1200,
                &keyed(AprsMode::Afsk1200, &frame),
            ));
            assert_eq!(packet.lat, None, "{destination}");
            assert_eq!(packet.mic_e_message, None, "{destination}");
        }
    }

    #[test]
    fn a_destination_ssid_does_not_disturb_the_six_data_characters() {
        let frame = AprsModulator::ui_frame("DL1ABC-9", "S32U6T-3", &[], "`(_fn\"Oj/");
        let packet = only(decode(
            AprsMode::Afsk1200,
            &keyed(AprsMode::Afsk1200, &frame),
        ));
        assert_eq!(packet.destination, "S32U6T-3");
        assert!((packet.lat.unwrap() - (33.0 + 25.64 / 60.0)).abs() < 1e-9);
        assert_eq!(packet.mic_e_message.as_deref(), Some("Returning"));
    }

    #[test]
    fn every_mic_e_data_type_identifier_is_decoded() {
        for id in ['`', '\'', '\u{1c}', '\u{1d}'] {
            let info = format!("{id}(_fn\"Oj/");
            let frame = AprsModulator::ui_frame("DL1ABC-9", "S32U6T", &[], &info);
            let packet = only(decode(
                AprsMode::Afsk1200,
                &keyed(AprsMode::Afsk1200, &frame),
            ));
            assert_eq!(packet.speed_kt, Some(20.0), "{id:?}");
            assert!(packet.lat.is_some(), "{id:?}");
        }
    }

    #[test]
    fn a_non_aprs_pid_still_yields_the_ax25_envelope() {
        let mut frame = AprsModulator::ui_frame("DL1ABC", "CQ", &[], "");
        let pid = frame.len() - 1;
        frame[pid] = 0xCF;
        frame.extend_from_slice(b"!4807.38N/01131.00E>not aprs");
        let packet = only(decode(
            AprsMode::Afsk1200,
            &keyed(AprsMode::Afsk1200, &frame),
        ));
        assert_eq!(packet.source, "DL1ABC");
        assert_eq!(packet.destination, "CQ");
        assert_eq!(packet.info, "!4807.38N/01131.00E>not aprs");
        assert_eq!(packet.lat, None);
    }

    #[test]
    fn ambiguous_minutes_read_as_zero() {
        let frame = AprsModulator::ui_frame("DL1ABC", "APRS", &[], "!4807.  N/01131.  E>ambiguous");
        let packet = only(decode(
            AprsMode::Afsk1200,
            &keyed(AprsMode::Afsk1200, &frame),
        ));
        assert!((packet.lat.unwrap() - (48.0 + 7.0 / 60.0)).abs() < 1e-6);
        assert!((packet.lon.unwrap() - (11.0 + 31.0 / 60.0)).abs() < 1e-6);
    }

    #[test]
    fn southern_and_western_hemispheres_are_negative() {
        let frame = AprsModulator::ui_frame("VK2ABC", "APRS", &[], "!3352.50S/15112.30W#");
        let packet = only(decode(
            AprsMode::Afsk1200,
            &keyed(AprsMode::Afsk1200, &frame),
        ));
        assert!((packet.lat.unwrap() + 33.875).abs() < 1e-6);
        assert!((packet.lon.unwrap() + 151.205).abs() < 1e-6);
        assert_eq!(packet.symbol.as_deref(), Some("/#"));
        assert_eq!(packet.comment, None);
    }

    #[test]
    fn negative_altitude_is_read_as_signed_feet() {
        let frame =
            AprsModulator::ui_frame("DL1ABC", "APRS", &[], "!4807.38N/01131.00E>/A=-00042 deep");
        let packet = only(decode(
            AprsMode::Afsk1200,
            &keyed(AprsMode::Afsk1200, &frame),
        ));
        assert_eq!(packet.altitude_ft, Some(-42));
    }

    #[test]
    fn apply_switches_the_physical_layer() {
        let mut chan = channel(AprsMode::Afsk1200);
        chan.apply(
            settings(
                ChannelParams::new(
                    "aprs",
                    &AprsParams {
                        mode: AprsMode::G3ruh9600,
                        ..AprsParams::default()
                    },
                )
                .expect("aprs settings"),
            ),
            &mut ChannelOutputs::default(),
        )
        .unwrap();
        let mut out = ChannelOutputs::default();
        chan.process(&keyed(AprsMode::G3ruh9600, &position_frame()), &mut out);
        assert_position_packet(&only(packets(&out)));
    }

    fn twisted_afsk(frame: &[u8], twist_db: f64, sigma: f64, seed: u64) -> Vec<Complex<f32>> {
        let mut bits = Vec::new();
        push_flags(&mut bits, PREAMBLE_FLAGS);
        push_frame(&mut bits, frame, 0);
        push_flags(&mut bits, TRAILING_FLAGS);
        let mut line = sdrmm_modem::packet::Line::new(PacketMode::Afsk1200);
        let space_gain = 10f64.powf(twist_db / 20.0);
        let norm = space_gain.max(1.0);
        let sps = (RATE / AFSK_BAUD) as usize;
        let (mut tone, mut carrier) = (0.0f64, 0.0f64);
        let mut iq = Vec::with_capacity(bits.len() * sps + 2_000);
        for _ in 0..1_000 {
            iq.push(Complex::new(0.0, 0.0));
        }
        for &bit in &bits {
            let mark = line.push(bit);
            let (freq, gain) = if mark {
                (AFSK_MARK_HZ, 1.0 / norm)
            } else {
                (AFSK_SPACE_HZ, space_gain / norm)
            };
            for _ in 0..sps {
                tone += TAU * freq / RATE;
                carrier += TAU * DEVIATION_HZ * gain * tone.sin() / RATE;
                iq.push(Complex::from_polar(1.0, carrier as f32));
            }
        }
        for _ in 0..1_000 {
            iq.push(Complex::new(0.0, 0.0));
        }
        sdrmm_decoder_test_support::add_awgn(&mut iq, sigma as f32, seed);
        iq
    }

    fn decoded_out_of(trials: u64, twist_db: f64, sigma: f64) -> u64 {
        (0..trials)
            .filter(|&k| {
                let info = format!("!4807.38N/01131.00E>trial {k:04}");
                let frame = AprsModulator::ui_frame("DL1ABC-9", "APRS", &["WIDE1-1"], &info);
                let iq = twisted_afsk(&frame, twist_db, sigma, 0x51c0 + k);
                let mut filter = sdrmm_decoder_test_support::built_filter(
                    channel_filter(&AprsParams::default()),
                    DESCRIPTOR.input_rate_hz,
                );
                let mut selected = Vec::new();
                filter.process(&iq, &mut selected);
                decode(AprsMode::Afsk1200, &selected)
                    .iter()
                    .any(|p| p.info == info)
            })
            .count() as u64
    }

    #[test]
    fn weak_twisted_packets_still_decode() {
        assert!(decoded_out_of(40, -6.0, 0.6) >= 18);
        assert!(decoded_out_of(40, 6.0, 0.55) >= 20);
    }

    #[test]
    fn packets_below_the_fm_threshold_survive_clicks() {
        assert!(decoded_out_of(40, 0.0, 0.7) >= 24);
    }

    #[test]
    #[ignore = "survey; prints packet counts against noise and twist"]
    fn weak_signal_survey() {
        for twist in [-9.0, -6.0, 0.0, 6.0] {
            for sigma in [0.4, 0.5, 0.6, 0.7, 0.8] {
                println!(
                    "twist {twist:+} sigma {sigma}: {}/100",
                    decoded_out_of(100, twist, sigma)
                );
            }
        }
    }

    #[test]
    fn noise_alone_produces_no_frames() {
        let iq = sdrmm_decoder_test_support::complex_noise(0x1234_5678, 0.5, 240_000);
        assert!(decode(AprsMode::Afsk1200, &iq).is_empty());
        assert!(decode(AprsMode::G3ruh9600, &iq).is_empty());
    }

    #[test]
    fn both_layers_decode_through_wideband_noise() {
        for (mode, mut iq) in [
            (
                AprsMode::Afsk1200,
                keyed(AprsMode::Afsk1200, &position_frame()),
            ),
            (
                AprsMode::G3ruh9600,
                keyed(AprsMode::G3ruh9600, &position_frame()),
            ),
        ] {
            sdrmm_modem::synth::add_noise(&mut iq, 0x5eed_1234, 0.4);
            assert_position_packet(&only(decode(mode, &iq)));
        }
    }

    #[test]
    fn out_of_range_bandwidth_is_rejected() {
        for bad in [0.0, -1.0, 48_000.0, f64::NAN] {
            let built = AprsChannel::new(
                ChannelCtx::at(RATE),
                settings(
                    ChannelParams::new(
                        "aprs",
                        &AprsParams {
                            mode: AprsMode::Afsk1200,
                            bandwidth_hz: bad,
                        },
                    )
                    .expect("aprs settings"),
                ),
            );
            assert!(
                matches!(built, Err(ChannelError::InvalidSettings(_))),
                "bandwidth {bad} must be rejected"
            );
        }
    }

    #[test]
    fn mismatched_params_variant_is_rejected() {
        let mut chan = channel(AprsMode::Afsk1200);
        let err = chan.apply(
            settings(ChannelParams::bare("nfm")),
            &mut ChannelOutputs::default(),
        );
        assert!(matches!(err, Err(ChannelError::InvalidSettings(_))));
        let built = AprsChannel::new(ChannelCtx::at(RATE), settings(ChannelParams::bare("nfm")));
        assert!(matches!(built, Err(ChannelError::InvalidSettings(_))));
    }

    #[test]
    fn wrong_input_rate_is_rejected() {
        let built = AprsChannel::new(
            ChannelCtx::at(240_000.0),
            settings(ChannelParams::new("aprs", &AprsParams::default()).expect("aprs settings")),
        );
        assert!(matches!(built, Err(ChannelError::InvalidSettings(_))));
    }

    #[test]
    fn a_composed_message_is_the_frame_ui_frame_builds() {
        let composed = compose(&serde_json::json!({
            "source": " dl1abc-9 ",
            "path": "WIDE1-1, WIDE2-1",
            "text": "!test",
        }))
        .expect("composed");
        let TxPayload::Frame(frame) = composed else {
            panic!("aprs sends frames");
        };
        assert_eq!(
            frame,
            AprsModulator::ui_frame("dl1abc-9", "APRS", &["WIDE1-1", "WIDE2-1"], "!test")
        );
    }

    #[test]
    fn a_message_that_cannot_be_framed_is_refused_with_its_reason() {
        for (message, needle) in [
            (serde_json::json!({"text": "hi"}), "source"),
            (
                serde_json::json!({"source": "TOOLONGCALL", "text": "hi"}),
                "source",
            ),
            (
                serde_json::json!({"source": "N0CALL-16", "text": "hi"}),
                "source",
            ),
            (
                serde_json::json!({"source": "N0CALL", "destination": "", "text": "hi"}),
                "destination",
            ),
            (
                serde_json::json!({"source": "N0CALL", "path": "A,B,C,D,E,F,G,H,I", "text": "hi"}),
                "hops",
            ),
            (serde_json::json!({"source": "N0CALL", "text": ""}), "text"),
            (
                serde_json::json!({"source": "N0CALL", "text": "gr\u{fc}n"}),
                "text",
            ),
        ] {
            match compose(&message) {
                Err(EncoderError::Message { reason, .. }) => {
                    assert!(reason.contains(needle), "{message}: {reason}");
                }
                other => panic!("{message} must be refused, got {:?}", other.is_ok()),
            }
        }
    }

    #[test]
    fn ui_frame_lays_out_the_ax25_address_field() {
        let frame = AprsModulator::ui_frame("DL1ABC-9", "APRS", &["WIDE1-1*"], "!test");
        assert_eq!(frame.len(), 3 * ADDRESS_LEN + 2 + 5);
        assert_eq!(&frame[..6], b"APRS  ".map(|c| c << 1));
        assert_eq!(frame[6] & 1, 0);
        assert_eq!(frame[13] & 1, 0);
        assert_eq!(frame[20] & 1, 1);
        assert_eq!(frame[13] >> 1 & 0x0F, 9);
        assert_eq!(frame[13] & 0x80, 0);
        assert_eq!(frame[20] >> 1 & 0x0F, 1);
        assert_eq!(frame[20] & 0x80, 0x80);
        assert_eq!(&frame[21..], b"\x03\xf0!test");
    }

    #[test]
    fn the_burst_keys_one_symbol_per_bit_at_a_constant_envelope() {
        let frame = AprsModulator::ui_frame("DL1ABC", "APRS", &[], "!x");
        let ramp = Burst::new(RATE).ramp_len();
        for (mode, sps) in [(AprsMode::Afsk1200, 40), (AprsMode::G3ruh9600, 5)] {
            let bits = 8 * PREAMBLE_FLAGS + 8 * (TRAILING_FLAGS + 1) + stuffed_bits(&frame);
            let iq = keyed(mode, &frame);
            assert_eq!(iq.len(), bits * sps + ramp, "{mode:?} burst length");
            for (k, s) in iq[ramp..iq.len() - ramp].iter().enumerate() {
                assert!((s.norm() - 1.0).abs() < 1e-5, "{mode:?} envelope at {k}");
            }
        }
    }

    fn stuffed_bits(frame: &[u8]) -> usize {
        let mut bits = Vec::new();
        push_frame(&mut bits, frame, 0);
        bits.len() - 8
    }

    #[test]
    fn two_submitted_frames_ride_a_single_burst() {
        let mut tx = transmitter(AprsMode::Afsk1200);
        tx.submit(TxPayload::Frame(AprsModulator::ui_frame(
            "DL1ABC-1",
            "APRS",
            &[],
            ">first",
        )))
        .unwrap();
        tx.submit(TxPayload::Frame(AprsModulator::ui_frame(
            "DL1ABC-2",
            "APRS",
            &[],
            ">second",
        )))
        .unwrap();
        let iq = burst(&mut tx);
        let ramp = Burst::new(RATE).ramp_len();
        for s in &iq[ramp..iq.len() - ramp] {
            assert!((s.norm() - 1.0).abs() < 1e-5, "carrier dropped mid-burst");
        }
        let decoded = decode(AprsMode::Afsk1200, &iq);
        assert_eq!(decoded.len(), 2, "{decoded:#?}");
        assert_eq!(decoded[0].tnc2, "DL1ABC-1>APRS:>first");
        assert_eq!(decoded[1].tnc2, "DL1ABC-2>APRS:>second");
    }

    #[test]
    fn tx_keys_g3ruh_that_its_receiver_decodes() {
        let mut tx = transmitter(AprsMode::G3ruh9600);
        tx.submit(TxPayload::Frame(position_frame())).unwrap();
        let iq = burst(&mut tx);
        assert_position_packet(&only(decode(AprsMode::G3ruh9600, &iq)));
    }

    #[test]
    fn tx_radiates_nothing_until_a_frame_is_submitted() {
        let mut tx = transmitter(AprsMode::Afsk1200);
        let mut block = [Complex::new(9.0, 9.0); 64];
        assert_eq!(tx.generate(&mut block), 0);
        assert_eq!(block[0], Complex::new(9.0, 9.0));
    }

    #[test]
    fn tx_refuses_a_payload_no_receiver_would_accept() {
        let mut tx = transmitter(AprsMode::Afsk1200);
        assert!(matches!(
            tx.submit(TxPayload::Audio(vec![0.0; 64])),
            Err(EncoderError::WrongPayload {
                takes: Carries::Frames,
                ..
            })
        ));
        for len in [MIN_FRAME_BYTES - 3, MAX_FRAME_BYTES - 1] {
            assert!(
                matches!(
                    tx.submit(TxPayload::Frame(vec![0x41; len])),
                    Err(EncoderError::Message { .. })
                ),
                "{len} octets must be refused"
            );
        }
        let mut block = [Complex::new(0.0, 0.0); 16];
        assert_eq!(tx.generate(&mut block), 0);
    }

    #[test]
    fn tx_refuses_a_backlog_past_the_queue_bound() {
        let mut tx = transmitter(AprsMode::Afsk1200);
        let frame = position_frame();
        let refused = std::iter::repeat_with(|| tx.submit(TxPayload::Frame(frame.clone())))
            .take(1_000)
            .any(|r| matches!(r, Err(EncoderError::Backlog(_))));
        assert!(refused, "the queue grew without bound");
    }
}
