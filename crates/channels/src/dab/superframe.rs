use std::time::Duration;

use sdrmm_dsp::{GF256_PRIMITIVE, ReedSolomon, crc16_genibus_ok, crc16_msb};

pub const FRAMES: usize = 5;
/// The air time of one common interleaved frame.
pub const CIF_TIME: Duration = Duration::from_millis(24);
pub const CODEWORD: usize = 120;
pub const DATA: usize = 110;
const FIRE_POLY: u16 = 0x782F;
const HEADER_SPAN: usize = 9;
/// The most access units one superframe carries.
const MAX_UNITS: usize = 6;

#[must_use]
pub fn firecode(header: &[u8]) -> u16 {
    crc16_msb(FIRE_POLY, 0, header)
}

#[must_use]
pub fn au_crc_ok(au: &[u8]) -> bool {
    au.len() > 2 && crc16_genibus_ok(au)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioFormat {
    pub sample_rate_hz: u32,
    pub spectral_band_replication: bool,
    pub parametric_stereo: bool,
    pub stereo_core: bool,
    pub surround: u8,
}

impl AudioFormat {
    #[must_use]
    pub const fn from_header(byte: u8) -> Self {
        Self {
            sample_rate_hz: if byte & 0x40 != 0 { 48_000 } else { 32_000 },
            spectral_band_replication: byte & 0x20 != 0,
            stereo_core: byte & 0x10 != 0,
            parametric_stereo: byte & 0x08 != 0,
            surround: byte & 0x07,
        }
    }

    #[must_use]
    pub const fn channels(self) -> u8 {
        if self.stereo_core || self.parametric_stereo {
            2
        } else {
            1
        }
    }

    #[must_use]
    pub const fn output_rate_hz(self) -> u32 {
        self.sample_rate_hz
    }

    #[must_use]
    pub const fn core_rate_hz(self) -> u32 {
        if self.spectral_band_replication {
            self.sample_rate_hz / 2
        } else {
            self.sample_rate_hz
        }
    }

    #[must_use]
    pub const fn codec(self) -> &'static str {
        match (self.spectral_band_replication, self.parametric_stereo) {
            (true, true) => "HE-AAC v2",
            (true, false) => "HE-AAC",
            _ => "AAC-LC",
        }
    }

    #[must_use]
    pub const fn access_units(self) -> usize {
        match (
            self.sample_rate_hz == 48_000,
            self.spectral_band_replication,
        ) {
            (true, true) => 3,
            (true, false) => 6,
            (false, true) => 2,
            (false, false) => 4,
        }
    }

    const fn first_unit(self) -> usize {
        match (
            self.sample_rate_hz == 48_000,
            self.spectral_band_replication,
        ) {
            (true, true) => 6,
            (true, false) => 11,
            (false, true) => 5,
            (false, false) => 8,
        }
    }
}

/// Where each access unit starts, and where the last one ends: one more entry than units.
fn unit_offsets(superframe: &[u8], format: AudioFormat) -> Option<([usize; MAX_UNITS + 1], usize)> {
    let units = format.access_units();
    let high = |at: usize| usize::from(superframe[at]) << 4 | usize::from(superframe[at + 1]) >> 4;
    let low = |at: usize| usize::from(superframe[at] & 0x0F) << 8 | usize::from(superframe[at + 1]);
    let listed = [high(3), low(4), high(6), low(7), high(9)];
    let mut starts = [0; MAX_UNITS + 1];
    starts[0] = format.first_unit();
    starts[1..units].copy_from_slice(&listed[..units - 1]);
    starts[units] = superframe.len() / CODEWORD * DATA;
    starts[..=units]
        .windows(2)
        .all(|pair| pair[0] < pair[1])
        .then_some((starts, units))
}

/// An all-zero head passes the Fire code (`firecode(0) == 0`) but is the padding of a last
/// access unit, never a real header, whose offsets are always nonzero.
fn header_ok(superframe: &[u8]) -> bool {
    superframe.get(..2 + HEADER_SPAN).is_some_and(|head| {
        head.iter().any(|&byte| byte != 0)
            && firecode(&head[2..]) == u16::from_be_bytes([head[0], head[1]])
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Superframe {
    Pending,
    Lost(usize),
    Ready(AccessUnits),
}

/// The access units of the superframe its assembler holds, read with
/// [`SuperframeAssembler::units`] until the next frame goes in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AccessUnits {
    pub format: AudioFormat,
    pub corrected: u32,
    pub dropped: u32,
    spans: [(usize, usize); MAX_UNITS],
    count: usize,
}

impl AccessUnits {
    /// How many units passed their CRC.
    #[must_use]
    pub const fn count(&self) -> usize {
        self.count
    }
}

/// Collects logical frames into a five-frame window and only accepts a window whose header
/// survives Reed-Solomon repair and the Fire code. A window that fails slides by one logical
/// frame and keeps the other four, so a zero-padded tail (whose Fire code is trivially zero)
/// cannot hold the assembler on the wrong phase.
pub struct SuperframeAssembler {
    reed_solomon: ReedSolomon,
    frame_bytes: usize,
    window: Vec<u8>,
    repaired: Vec<u8>,
    packet: Vec<u8>,
}

struct Repair {
    corrected: u32,
    decoded_lanes: usize,
}

impl SuperframeAssembler {
    #[cfg(test)]
    #[must_use]
    pub fn new(frame_bytes: usize) -> Option<Self> {
        let mut assembler = Self::holding(frame_bytes);
        assembler.start(frame_bytes).then_some(assembler)
    }

    /// An assembler with room for logical frames of up to `longest` bytes, idle until
    /// [`Self::start`].
    #[must_use]
    pub fn holding(longest: usize) -> Self {
        Self {
            reed_solomon: ReedSolomon::new(GF256_PRIMITIVE, 0, CODEWORD - DATA),
            frame_bytes: 0,
            window: Vec::with_capacity(FRAMES * longest),
            repaired: Vec::with_capacity(FRAMES * longest),
            packet: vec![0; CODEWORD],
        }
    }

    /// Starts over on logical frames of `frame_bytes`. False, and idle, when five of them
    /// hold no whole number of codewords.
    pub fn start(&mut self, frame_bytes: usize) -> bool {
        let whole = frame_bytes > 0 && (FRAMES * frame_bytes).is_multiple_of(CODEWORD);
        self.frame_bytes = if whole { frame_bytes } else { 0 };
        self.window.clear();
        whole
    }

    /// The units `ready` names, each without its CRC.
    pub fn units(&self, ready: &AccessUnits) -> impl Iterator<Item = &[u8]> {
        ready.spans[..ready.count]
            .iter()
            .filter_map(|&(from, to)| self.repaired.get(from..to))
    }

    pub fn frame(&mut self, logical: &[u8]) -> Superframe {
        if self.frame_bytes == 0 || logical.len() != self.frame_bytes {
            return Superframe::Lost(1);
        }
        self.window.extend_from_slice(logical);
        if self.window.len() < FRAMES * self.frame_bytes {
            return Superframe::Pending;
        }
        if let Some(units) = self.finish() {
            self.window.clear();
            return Superframe::Ready(units);
        }
        self.window.copy_within(self.frame_bytes.., 0);
        self.window.truncate((FRAMES - 1) * self.frame_bytes);
        Superframe::Lost(1)
    }

    fn finish(&mut self) -> Option<AccessUnits> {
        let mut superframe = std::mem::take(&mut self.repaired);
        superframe.clear();
        superframe.extend_from_slice(&self.window);
        let repair = self.repair(&mut superframe);
        let result = (repair.decoded_lanes > 0 && header_ok(&superframe))
            .then(|| Self::split(&superframe, repair.corrected))
            .flatten();
        self.repaired = superframe;
        result
    }

    fn repair(&mut self, superframe: &mut [u8]) -> Repair {
        let codewords = superframe.len() / CODEWORD;
        let mut repair = Repair {
            corrected: 0,
            decoded_lanes: 0,
        };
        for lane in 0..codewords {
            for position in 0..CODEWORD {
                self.packet[position] = superframe[position * codewords + lane];
            }
            match self.reed_solomon.decode(&mut self.packet) {
                Some(count) => {
                    repair.corrected += count;
                    repair.decoded_lanes += 1;
                    for position in 0..CODEWORD {
                        superframe[position * codewords + lane] = self.packet[position];
                    }
                }
                None => repair.corrected += u32::from(u8::MAX),
            }
        }
        repair
    }

    fn split(superframe: &[u8], corrected: u32) -> Option<AccessUnits> {
        let format = AudioFormat::from_header(*superframe.get(2)?);
        let (starts, listed) = unit_offsets(superframe, format)?;
        let mut units = AccessUnits {
            format,
            corrected,
            ..AccessUnits::default()
        };
        for pair in starts[..=listed].windows(2) {
            match superframe.get(pair[0]..pair[1]) {
                Some(unit) if au_crc_ok(unit) => {
                    units.spans[units.count] = (pair[0], pair[1] - 2);
                    units.count += 1;
                }
                _ => units.dropped += 1,
            }
        }
        Some(units)
    }
}

#[cfg(any(test, feature = "synth"))]
pub struct SuperframeBuilder {
    reed_solomon: ReedSolomon,
    frame_bytes: usize,
}

#[cfg(any(test, feature = "synth"))]
impl SuperframeBuilder {
    #[must_use]
    pub fn new(frame_bytes: usize) -> Option<Self> {
        (frame_bytes > 0 && (FRAMES * frame_bytes).is_multiple_of(CODEWORD)).then(|| Self {
            reed_solomon: ReedSolomon::new(GF256_PRIMITIVE, 0, CODEWORD - DATA),
            frame_bytes,
        })
    }

    #[must_use]
    pub fn build(&self, format: AudioFormat, payloads: &[Vec<u8>]) -> Option<Vec<Vec<u8>>> {
        let total = FRAMES * self.frame_bytes;
        let codewords = total / CODEWORD;
        let mut data = vec![0u8; codewords * DATA];
        let mut starts = vec![format.first_unit()];
        let mut at = format.first_unit();
        let (last, leading) = payloads.split_last()?;
        for payload in leading {
            let end = at + payload.len() + 2;
            if end > data.len() {
                return None;
            }
            write_unit(&mut data[at..end], payload);
            at = end;
            starts.push(at);
        }
        if at + last.len() + 2 > data.len() {
            return None;
        }
        let mut padded = last.clone();
        padded.resize(data.len() - at - 2, 0);
        write_unit(&mut data[at..], &padded);
        data[2] = header_byte(format);
        write_offsets(&mut data, format, &starts);
        let head = firecode(&data[2..2 + HEADER_SPAN]);
        data[..2].copy_from_slice(&head.to_be_bytes());
        let mut superframe = vec![0u8; total];
        for lane in 0..codewords {
            let mut message = Vec::with_capacity(CODEWORD);
            for position in 0..DATA {
                message.push(data[position * codewords + lane]);
            }
            let mut codeword = Vec::with_capacity(CODEWORD);
            self.reed_solomon.encode(&message, &mut codeword);
            for position in 0..CODEWORD {
                superframe[position * codewords + lane] = codeword[position];
            }
        }
        Some(
            superframe
                .chunks_exact(self.frame_bytes)
                .map(<[u8]>::to_vec)
                .collect(),
        )
    }
}

#[cfg(any(test, feature = "synth"))]
fn write_unit(slot: &mut [u8], payload: &[u8]) {
    let end = slot.len();
    slot[..payload.len()].copy_from_slice(payload);
    let crc = sdrmm_dsp::crc16_genibus(&slot[..end - 2]);
    slot[end - 2..].copy_from_slice(&crc.to_be_bytes());
}

#[cfg(any(test, feature = "synth"))]
const fn header_byte(format: AudioFormat) -> u8 {
    let mut byte = format.surround;
    if format.sample_rate_hz == 48_000 {
        byte |= 0x40;
    }
    if format.spectral_band_replication {
        byte |= 0x20;
    }
    if format.stereo_core {
        byte |= 0x10;
    }
    if format.parametric_stereo {
        byte |= 0x08;
    }
    byte
}

#[cfg(any(test, feature = "synth"))]
fn write_offsets(data: &mut [u8], format: AudioFormat, starts: &[usize]) {
    let units = format.access_units();
    if units >= 2
        && let Some(&start) = starts.get(1)
    {
        data[3] = (start >> 4) as u8;
        data[4] = ((start & 0x0F) << 4) as u8;
    }
    if units >= 3
        && let Some(&start) = starts.get(2)
    {
        data[4] |= (start >> 8) as u8 & 0x0F;
        data[5] = start as u8;
    }
    if units >= 4
        && let Some(&start) = starts.get(3)
    {
        data[6] = (start >> 4) as u8;
        data[7] = ((start & 0x0F) << 4) as u8;
    }
    if units == 6 {
        if let Some(&start) = starts.get(4) {
            data[7] |= (start >> 8) as u8 & 0x0F;
            data[8] = start as u8;
        }
        if let Some(&start) = starts.get(5) {
            data[9] = (start >> 4) as u8;
            data[10] = ((start & 0x0F) << 4) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format() -> AudioFormat {
        AudioFormat {
            sample_rate_hz: 48_000,
            spectral_band_replication: true,
            parametric_stereo: false,
            stereo_core: true,
            surround: 0,
        }
    }

    fn payloads(count: usize, len: usize) -> Vec<Vec<u8>> {
        let mut state = 0x1234_9876u32;
        (0..count)
            .map(|_| {
                (0..len)
                    .map(|_| {
                        state ^= state << 13;
                        state ^= state >> 17;
                        state ^= state << 5;
                        state as u8
                    })
                    .collect()
            })
            .collect()
    }

    fn assemble(
        assembler: &mut SuperframeAssembler,
        frames: &[impl AsRef<[u8]>],
    ) -> Option<AccessUnits> {
        let mut decoded = None;
        for frame in frames {
            if let Superframe::Ready(units) = assembler.frame(frame.as_ref()) {
                decoded = Some(units);
            }
        }
        decoded
    }

    #[test]
    fn the_header_round_trips_through_its_flag_byte() {
        for byte in 0..=u8::MAX {
            let format = AudioFormat::from_header(byte);
            assert_eq!(header_byte(format), byte & 0x7F);
        }
        assert_eq!(format().codec(), "HE-AAC");
        assert_eq!(format().output_rate_hz(), 48_000);
        assert_eq!(format().access_units(), 3);
    }

    #[test]
    fn a_superframe_round_trips_its_access_units() {
        let frame_bytes = 24 * 96 / 8;
        let builder = SuperframeBuilder::new(frame_bytes).expect("96 kbit/s builds superframes");
        let sent = payloads(3, 200);
        let frames = builder.build(format(), &sent).expect("the units fit");
        assert_eq!(frames.len(), FRAMES);
        let mut assembler = SuperframeAssembler::new(frame_bytes).expect("96 kbit/s assembles");
        let units = assemble(&mut assembler, &frames).expect("a superframe");
        let read: Vec<&[u8]> = assembler.units(&units).collect();
        assert_eq!(units.format, format());
        assert_eq!(units.count(), sent.len());
        assert_eq!(read[..2], sent[..2]);
        assert!(read[2].starts_with(&sent[2]));
        assert_eq!(units.corrected, 0);
        assert_eq!(units.dropped, 0);
    }

    #[test]
    fn the_reed_solomon_lanes_repair_a_burst_of_damage() {
        let frame_bytes = 24 * 96 / 8;
        let builder = SuperframeBuilder::new(frame_bytes).expect("96 kbit/s builds superframes");
        let sent = payloads(3, 200);
        let mut frames = builder.build(format(), &sent).expect("the units fit");
        for byte in &mut frames[2][40..80] {
            *byte ^= 0xA5;
        }
        let mut assembler = SuperframeAssembler::new(frame_bytes).expect("96 kbit/s assembles");
        let units = assemble(&mut assembler, &frames).expect("a repaired superframe");
        let read: Vec<&[u8]> = assembler.units(&units).collect();
        assert_eq!(read[..2], sent[..2]);
        assert!(read[2].starts_with(&sent[2]));
        assert!(units.corrected > 0);
    }

    #[test]
    fn a_frame_that_is_not_a_superframe_head_is_reported_lost() {
        let frame_bytes = 24 * 96 / 8;
        let mut assembler = SuperframeAssembler::new(frame_bytes).expect("96 kbit/s assembles");
        let noise = vec![0x5Au8; frame_bytes];
        for _ in 1..FRAMES {
            assert_eq!(assembler.frame(&noise), Superframe::Pending);
        }
        assert_eq!(assembler.frame(&noise), Superframe::Lost(1));
    }

    #[test]
    fn a_superframe_whose_header_cannot_be_repaired_reports_the_audio_it_lost() {
        let frame_bytes = 24 * 96 / 8;
        let builder = SuperframeBuilder::new(frame_bytes).expect("96 kbit/s builds superframes");
        let good = builder
            .build(format(), &payloads(3, 200))
            .expect("the units fit");
        let mut damaged: Vec<u8> = good.concat();
        let lanes = damaged.len() / CODEWORD;
        for position in 0..6 {
            for lane in 0..2 {
                damaged[position * lanes + lane] ^= 0x5A;
            }
        }
        let mut assembler = SuperframeAssembler::new(frame_bytes).expect("96 kbit/s assembles");
        let seen: Vec<Superframe> = good
            .iter()
            .map(Vec::as_slice)
            .chain(damaged.chunks_exact(frame_bytes))
            .chain(good.iter().map(Vec::as_slice))
            .map(|frame| assembler.frame(frame))
            .collect();
        let ready = seen
            .iter()
            .filter(|state| matches!(state, Superframe::Ready(_)))
            .count();
        let lost: usize = seen
            .iter()
            .map(|state| match state {
                Superframe::Lost(frames) => *frames,
                _ => 0,
            })
            .sum();
        assert!(matches!(seen[FRAMES - 1], Superframe::Ready(_)), "{seen:?}");
        assert_eq!((ready, lost), (2, FRAMES), "{seen:?}");
    }

    fn zero_padded_stream(frame_bytes: usize, superframes: usize) -> Vec<Vec<u8>> {
        let builder = SuperframeBuilder::new(frame_bytes).expect("96 kbit/s builds superframes");
        (0..superframes)
            .flat_map(|index| {
                let mut units = payloads(3, 60);
                units[0][0] = index as u8;
                builder.build(format(), &units).expect("the units fit")
            })
            .collect()
    }

    #[test]
    fn a_zero_padded_tail_does_not_hold_the_assembler_on_the_wrong_phase() {
        let frame_bytes = 24 * 96 / 8;
        let stream = zero_padded_stream(frame_bytes, 8);
        assert!(
            stream[FRAMES - 1][..2 + HEADER_SPAN]
                .iter()
                .all(|&byte| byte == 0)
        );
        for skip in 1..FRAMES {
            let mut assembler = SuperframeAssembler::new(frame_bytes).expect("96 kbit/s assembles");
            let ready = stream[skip..]
                .iter()
                .filter(|frame| matches!(assembler.frame(frame), Superframe::Ready(_)))
                .count();
            assert_eq!(ready, 7, "joined {skip} frames in");
        }
    }

    #[test]
    fn silence_never_passes_for_a_superframe() {
        let frame_bytes = 24 * 96 / 8;
        let mut assembler = SuperframeAssembler::new(frame_bytes).expect("96 kbit/s assembles");
        let zero = vec![0u8; frame_bytes];
        assert!((0..4 * FRAMES).all(|_| !matches!(assembler.frame(&zero), Superframe::Ready(_))));
    }

    #[test]
    fn an_assembler_holding_room_starts_over_on_any_bit_rate_without_growing() {
        let mut assembler = SuperframeAssembler::holding(24 * 192 / 8);
        let room = (assembler.window.capacity(), assembler.repaired.capacity());
        for kbps in [192, 96] {
            let frame_bytes = 24 * kbps / 8;
            let builder = SuperframeBuilder::new(frame_bytes).expect("builds superframes");
            let sent = payloads(3, 200);
            let frames = builder.build(format(), &sent).expect("the units fit");
            assert!(assembler.start(frame_bytes));
            let units = assemble(&mut assembler, &frames).expect("a superframe");
            assert_eq!(units.count(), sent.len());
        }
        assert!(!assembler.start(23));
        assert_eq!(assembler.frame(&[0; 23]), Superframe::Lost(1));
        assert_eq!(
            room,
            (assembler.window.capacity(), assembler.repaired.capacity())
        );
    }

    #[test]
    fn a_bit_rate_that_is_not_a_whole_number_of_codewords_is_refused() {
        assert!(SuperframeAssembler::new(0).is_none());
        assert!(SuperframeAssembler::new(23).is_none());
        assert!(SuperframeAssembler::new(24).is_some());
    }

    #[test]
    fn an_access_unit_beyond_the_reed_solomon_reach_is_dropped_rather_than_played() {
        let frame_bytes = 24 * 96 / 8;
        let builder = SuperframeBuilder::new(frame_bytes).expect("96 kbit/s builds superframes");
        let frames = builder
            .build(format(), &payloads(3, 200))
            .expect("the units fit");
        let mut superframe: Vec<u8> = frames.concat();
        let lanes = superframe.len() / CODEWORD;
        for position in 20..30 {
            superframe[position * lanes + 3] ^= 0x5A;
        }
        let mut assembler = SuperframeAssembler::new(frame_bytes).expect("96 kbit/s assembles");
        let frames: Vec<&[u8]> = superframe.chunks_exact(frame_bytes).collect();
        let units = assemble(&mut assembler, &frames).expect("a superframe with a damaged lane");
        assert!(units.dropped > 0, "{units:?}");
        assert!(units.count() < 3);
        assert_eq!(assembler.units(&units).count(), units.count());
    }
}
