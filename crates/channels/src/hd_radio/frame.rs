//! Layer 2 of the P1 logical channel: the protocol control word, then one audio transport PDU
//! per program, each a Reed-Solomon protected header, program service data and HDC packets
//! (NRSC-5 1014s and 1017s).

use sdrmm_dsp::coding::fec::rs256::{GF256_PRIMITIVE, ReedSolomon};

use super::{
    id3,
    kept::Kept,
    layout::{Lane, P1_BITS},
};

const PCI_MAX_ERRORS: u32 = 4;
pub const PDU_BYTES: usize = Shape::P1.pdu_bytes();
/// The header codeword: 88 data bytes and 8 parity bytes, sent last byte first.
const HEADER_BYTES: usize = 96;
const HEADER_PARITY: usize = 8;
const FIXED_HEADER: usize = 14;
pub const PROGRAMS: usize = 8;
const MAX_PACKETS: usize = 64;
/// Packets one frame can complete across all its programs.
const FRAME_PACKETS: usize = PROGRAMS * MAX_PACKETS;
/// The fewest bytes a packet takes in a PDU: one of audio and its CRC.
const MIN_PACKET_BYTES: usize = 2;
/// Frames in a row that lack a program before it counts as gone rather than lost.
const MISSED_FRAMES: u8 = 8;
/// Packet sequence numbers count modulo 64.
const SEQUENCES: u8 = 64;
pub const MAX_PACKET: usize = 1024;
const MAX_PSD: usize = 1024;
const HDLC_FLAG: u8 = 0x7e;
const HDLC_ESCAPE: u8 = 0x7d;
const FCS_GOOD: u16 = 0xf0b8;
/// An AAS frame: its protocol byte, then a port and a sequence number, both little endian.
const AAS_PROTOCOL: u8 = 0x21;
const AAS_HEADER: usize = 5;
/// Program service data arrives on port 0x5100 for the main program and 0x5201 to 0x5207
/// for the others, the program in the low three bits.
const PSD_MAIN_PORT: u16 = 0x5100;
const PSD_PORTS: u16 = 0x5200;

/// The control words a P1 frame may carry: audio, audio beside fixed data, fixed data alone,
/// and reserved ones.
const PCI_WORDS: [(u32, Content); 8] = [
    (0x38D8D3, Content::Audio),
    (0xCE3634, Content::Audio),
    (0xE3634C, Content::AudioFixed),
    (0x8D8D33, Content::AudioFixed),
    (0x3634CE, Content::Fixed),
    (0x8D338D, Content::Reserved),
    (0xD8D338, Content::Reserved),
    (0x634CE3, Content::Reserved),
];

/// A logical channel's frame: its length and where its control word's bits sit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub bits: usize,
    pci_start: usize,
    pci_spacing: usize,
    pub pci_bits: usize,
}

/// Frames this long or longer start their control word 30 000 bits from the end.
const LONG_FRAME: usize = 72_000;

impl Shape {
    /// Hybrid FM's P1 frame.
    pub const P1: Self = Self::sized(P1_BITS);
    /// AM's P1 frame, one a block, its control word two bits short.
    pub const AM_P1: Self = Self::sized(3750);
    pub const MA1_P3: Self = Self::sized(24_000);
    pub const MA3_P3: Self = Self::sized(30_000);

    /// A frame of `bits`, its control word spread as NRSC-5 1014s table 5-4 lays it out.
    /// Below 72 000 bits the table's whole byte row reads INT((L - 120) / 24) - 1 bits between
    /// control bits; nrsc5's `frame_push` (GPL-3, theori-io/nrsc5 src/frame.c), which reads
    /// stations on air, spaces them INT((L - 120) / 192) * 8 apart, as the table's other rows
    /// do, and so does this.
    pub const fn sized(bits: usize) -> Self {
        let pci_bits = match bits % 8 {
            0 => 24,
            7 => 23,
            _ => 22,
        };
        if bits >= LONG_FRAME {
            let (start, gap) = match bits % 8 {
                0 => (bits - 30_000, 1247),
                7 => (bits / 8 * 8 - 29_999, 1303),
                _ => (bits / 8 * 8 - 29_999, 1359),
            };
            return Self::new(bits, start, gap + 1, pci_bits);
        }
        let spacing = if bits.is_multiple_of(8) {
            bits.saturating_sub(120) / (24 * 8) * 8
        } else {
            (bits / 8).saturating_sub(14) / pci_bits * 8
        };
        Self::new(bits, 120, spacing, pci_bits)
    }

    const fn new(bits: usize, pci_start: usize, pci_spacing: usize, pci_bits: usize) -> Self {
        Self {
            bits,
            pci_start,
            pci_spacing,
            pci_bits,
        }
    }

    /// The P3 or P4 frame of an extended lane.
    pub const fn lane(lane: Lane) -> Self {
        Self::sized(lane.bits())
    }

    pub const fn pdu_bytes(self) -> usize {
        (self.bits - self.pci_bits) / 8
    }

    /// Packets one frame of this shape can complete.
    const fn packet_slots(self) -> usize {
        let fit = self.pdu_bytes() / MIN_PACKET_BYTES;
        if fit < FRAME_PACKETS {
            fit
        } else {
            FRAME_PACKETS
        }
    }

    /// Whether bit `bit` of the frame is one of its control word's, `taken` of them read.
    pub const fn is_pci(self, bit: usize, taken: usize) -> bool {
        taken < self.pci_bits
            && bit >= self.pci_start
            && (bit - self.pci_start).is_multiple_of(self.pci_spacing)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Content {
    Audio,
    AudioFixed,
    Fixed,
    Reserved,
}

/// One audio program as its PDU headers describe it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioProgram {
    pub seen: bool,
    pub codec_mode: u8,
    pub program_type: u8,
    pub restricted: bool,
    pub blend: u8,
    pub latency: u8,
}

/// Splits a P1, P3 or P4 frame into PDUs and their HDC packets and program service data.
pub struct Frame {
    shape: Shape,
    bytes: Vec<u8>,
    rs: ReedSolomon,
    codeword: [u8; HEADER_BYTES],
    pub programs: [AudioProgram; PROGRAMS],
    halves: Vec<Vec<u8>>,
    packets: Vec<(usize, Vec<u8>)>,
    ready: usize,
    psd: Vec<Vec<u8>>,
    psd_open: [bool; PROGRAMS],
    unescaped: Vec<u8>,
    /// What each program's service data last said is playing.
    pub now_playing: [Kept; PROGRAMS],
    playing: String,
    pub packets_ok: u32,
    pub packets_bad: u32,
    /// Packets of each program the last frame lost, to their CRC, a PDU missing or the whole frame.
    pub lost: [u32; PROGRAMS],
    next_sequence: [Option<u8>; PROGRAMS],
    /// Packets each program had in the last frame that was read.
    carried: [u8; PROGRAMS],
    /// Programs the last frame had a PDU of.
    heard: [bool; PROGRAMS],
    /// Frames in a row that were read without a PDU of each program.
    missed: [u8; PROGRAMS],
    pub content: Option<Content>,
    decoded: bool,
    /// Whether the last frame broke off at a PDU that could not be read.
    cut: bool,
}

impl Frame {
    pub fn new(shape: Shape) -> Self {
        Self {
            shape,
            bytes: vec![0; PDU_BYTES],
            rs: ReedSolomon::new(GF256_PRIMITIVE, 1, HEADER_PARITY),
            codeword: [0; HEADER_BYTES],
            programs: [AudioProgram::default(); PROGRAMS],
            halves: (0..PROGRAMS)
                .map(|_| Vec::with_capacity(MAX_PACKET))
                .collect(),
            packets: (0..shape.packet_slots())
                .map(|_| (0, Vec::with_capacity(MAX_PACKET)))
                .collect(),
            ready: 0,
            psd: (0..PROGRAMS).map(|_| Vec::with_capacity(MAX_PSD)).collect(),
            psd_open: [false; PROGRAMS],
            unescaped: Vec::with_capacity(MAX_PSD),
            now_playing: std::array::from_fn(|_| Kept::holding(id3::text_room(MAX_PSD))),
            playing: String::with_capacity(id3::text_room(MAX_PSD)),
            packets_ok: 0,
            packets_bad: 0,
            lost: [0; PROGRAMS],
            next_sequence: [None; PROGRAMS],
            carried: [0; PROGRAMS],
            heard: [false; PROGRAMS],
            missed: [0; PROGRAMS],
            content: None,
            decoded: false,
            cut: false,
        }
    }

    pub const fn shape(&self) -> Shape {
        self.shape
    }

    /// Reads frames of `shape` from now on, forgetting what the last ones said; a shape
    /// longer than the one the frame was made for keeps that one's packet room.
    pub fn reshape(&mut self, shape: Shape) {
        self.shape = shape;
        self.reset();
    }

    pub fn reset(&mut self) {
        self.lost = [0; PROGRAMS];
        self.programs = [AudioProgram::default(); PROGRAMS];
        for half in &mut self.halves {
            half.clear();
        }
        for psd in &mut self.psd {
            psd.clear();
        }
        self.psd_open = [false; PROGRAMS];
        for playing in &mut self.now_playing {
            playing.forget();
        }
        self.next_sequence = [None; PROGRAMS];
        self.carried = [0; PROGRAMS];
        self.missed = [0; PROGRAMS];
        self.ready = 0;
        self.content = None;
    }

    /// The packets the last frame completed.
    pub fn packets(&self) -> impl Iterator<Item = (usize, &[u8])> {
        self.packets[..self.ready]
            .iter()
            .map(|(program, bytes)| (*program, bytes.as_slice()))
    }

    /// Reads one descrambled frame of its shape; returns false when its control word is not one NRSC-5
    /// defines, which means the frame was not decoded at all.
    pub fn push(&mut self, bits: &[u8]) -> bool {
        let carried = std::mem::take(&mut self.carried);
        let held = self.read(bits);
        if !self.decoded || self.cut {
            self.lose_unheard(carried);
        }
        held
    }

    /// Books the packets the last frame read had of each program this one had no PDU of as lost,
    /// since their own count is gone. The sequence moves on with them, so a gap of a whole count
    /// of 64 is not missed and the next frame books only the difference.
    fn lose_unheard(&mut self, carried: [u8; PROGRAMS]) {
        for (program, carried) in carried.into_iter().enumerate() {
            if self.heard[program] || (self.decoded && self.gone(program)) {
                continue;
            }
            self.carried[program] = carried;
            let Some(next) = &mut self.next_sequence[program] else {
                continue;
            };
            *next = (*next + carried) % SEQUENCES;
            self.halves[program].clear();
            self.packets_bad = self.packets_bad.saturating_add(u32::from(carried));
            self.lost[program] = u32::from(carried);
        }
    }

    /// Counts a frame that was read without `program`. True once the station dropped it.
    fn gone(&mut self, program: usize) -> bool {
        self.missed[program] = self.missed[program].saturating_add(1);
        let gone = self.missed[program] > MISSED_FRAMES;
        if gone {
            self.next_sequence[program] = None;
            self.halves[program].clear();
        }
        gone
    }

    fn read(&mut self, bits: &[u8]) -> bool {
        self.heard = [false; PROGRAMS];
        self.cut = false;
        self.ready = 0;
        self.lost = [0; PROGRAMS];
        self.decoded = false;
        let pci = self.split(bits);
        let Some(content) = classify(pci, self.shape.pci_bits) else {
            self.content = None;
            return false;
        };
        self.content = Some(content);
        if matches!(content, Content::Audio | Content::AudioFixed) {
            self.read_pdus(self.shape.pdu_bytes());
        } else {
            self.decoded = true;
        }
        true
    }

    /// Whether the last frame was read: its control word held and, when it carries audio, a
    /// PDU header was corrected. A control word can hold through four bit errors in a frame
    /// its code could not correct.
    pub const fn decoded(&self) -> bool {
        self.decoded
    }

    /// Separates the control word's bits from the PDU's bytes, undoing the bit order the
    /// frame was sent in, each byte least significant bit first; a short last byte is reversed
    /// within its own bits. A control word shorter than 24 bits fills the top.
    fn split(&mut self, bits: &[u8]) -> u32 {
        let mut header = 0u32;
        let mut taken = 0;
        let mut byte = 0u8;
        let mut filled = 0;
        let mut out = 0;
        let length = self.shape.bits.min(bits.len());
        for i in 0..length {
            let base = i & !7;
            let width = (length - base).min(8);
            let bit = bits[base + width - 1 - (i & 7)];
            if self.shape.is_pci(i, taken) {
                header |= u32::from(bit) << (23 - taken);
                taken += 1;
                continue;
            }
            byte |= bit << (7 - filled);
            filled += 1;
            if filled == 8 {
                self.bytes[out] = byte;
                out += 1;
                byte = 0;
                filled = 0;
            }
        }
        header
    }

    fn read_pdus(&mut self, end: usize) {
        let mut offset = 0;
        while offset + HEADER_BYTES < end {
            match self.read_pdu(offset, end) {
                Some(next) if next > offset => {
                    self.decoded = true;
                    offset = next;
                }
                _ => {
                    let header = &self.bytes[offset..offset + HEADER_BYTES];
                    self.cut = header.iter().any(|&byte| byte != 0);
                    return;
                }
            }
        }
    }

    fn correct_header(&mut self, offset: usize) -> bool {
        for (i, slot) in self.codeword.iter_mut().enumerate() {
            *slot = self.bytes[offset + HEADER_BYTES - 1 - i];
        }
        if self.rs.decode(&mut self.codeword).is_none() {
            return false;
        }
        for i in 0..HEADER_BYTES {
            self.bytes[offset + i] = self.codeword[HEADER_BYTES - 1 - i];
        }
        true
    }

    /// Reads the PDU at `offset`; returns where the next one starts.
    fn read_pdu(&mut self, start: usize, end: usize) -> Option<usize> {
        if !self.correct_header(start) {
            return None;
        }
        let header = Header::parse(&self.bytes[start + 8..start + FIXED_HEADER]);
        let mut offset = start + FIXED_HEADER;
        let location_bits = header.location_bits();
        let location_bytes = (location_bits * usize::from(header.packets) + 4) / 8;
        let psd_end = start + usize::from(header.psd_end);
        if psd_end + 1 < offset + location_bytes || psd_end >= end {
            return None;
        }
        let mut locations = [0usize; MAX_PACKETS];
        for j in 0..usize::from(header.packets) {
            let location = location(&self.bytes[offset..], location_bits, j);
            let previous = if j == 0 {
                usize::from(header.psd_end)
            } else {
                locations[j - 1]
            };
            if location <= previous || start + location >= end {
                return None;
            }
            locations[j] = location;
        }
        let last = start + locations[usize::from(header.packets).max(1) - 1] + 1;
        offset += location_bytes;
        if header.stream != 0 {
            return Some(last);
        }
        let mut program = 0usize;
        if header.extended {
            offset += self.read_extension(offset, psd_end + 1, &mut program, header);
        }
        let followed = self.follow_sequence(program, header);
        if followed && header.first_partial && self.halves[program].is_empty() {
            self.count_lost(program);
        }
        self.read_psd(program, offset, psd_end + 1);
        offset = psd_end + 1;
        for (j, &location) in locations[..usize::from(header.packets)].iter().enumerate() {
            let count = start + location - offset;
            let ok = crc8(&self.bytes[offset..=offset + count]) == 0;
            let first_half = j == 0 && header.first_partial;
            let last_half = j + 1 == usize::from(header.packets) && header.last_partial;
            self.take_packet(program, offset, count, ok, first_half, last_half);
            offset += count + 1;
        }
        Some(offset)
    }

    fn read_extension(
        &mut self,
        from: usize,
        end: usize,
        program: &mut usize,
        header: Header,
    ) -> usize {
        let mut at = from;
        let mut info = AudioProgram {
            seen: true,
            codec_mode: header.codec_mode,
            blend: header.blend,
            latency: header.latency,
            ..AudioProgram::default()
        };
        while at < end {
            let byte = self.bytes[at];
            match (byte >> 4) & 7 {
                1 => {
                    *program = usize::from((byte >> 1) & 7);
                    if byte & 1 == 1 {
                        at += 2;
                    }
                }
                2 if at + 1 < end => {
                    info.restricted = (byte >> 3) & 1 == 1;
                    info.program_type = ((byte & 1) << 7) | (self.bytes[at + 1] & 0x7f);
                    at += 1;
                }
                3 => at += if byte & 8 != 0 { 4 } else { 3 },
                4 => at += if byte & 8 != 0 { 3 } else { 1 },
                _ => {}
            }
            at += 1;
            if byte & 0x80 == 0 {
                break;
            }
        }
        self.programs[*program] = info;
        at.min(end) - from
    }

    /// Counts the packets lost between this PDU and the program's last one, from the packet
    /// sequence numbers, so a PDU whose header failed still shows as lost audio. False for the
    /// first PDU of a program, which has nothing to follow.
    fn follow_sequence(&mut self, program: usize, header: Header) -> bool {
        self.heard[program] = true;
        self.missed[program] = 0;
        let first = header.sequence.wrapping_sub(u8::from(header.first_partial)) % SEQUENCES;
        let expected = self.next_sequence[program];
        if let Some(expected) = expected {
            let missing = (first + SEQUENCES - expected) % SEQUENCES;
            if missing > 0 {
                self.halves[program].clear();
            }
            if missing > 0 && missing < SEQUENCES / 2 {
                self.packets_bad = self.packets_bad.saturating_add(u32::from(missing));
                self.lost[program] = self.lost[program].saturating_add(u32::from(missing));
            }
        }
        let whole = header.packets.saturating_sub(u8::from(header.last_partial));
        self.carried[program] = (self.carried[program] + whole) % SEQUENCES;
        self.next_sequence[program] = Some((first + whole) % SEQUENCES);
        expected.is_some()
    }

    /// Takes one packet or half of one. A half that is lost counts once, with the half that
    /// follows it.
    fn take_packet(
        &mut self,
        program: usize,
        offset: usize,
        count: usize,
        ok: bool,
        first_half: bool,
        last_half: bool,
    ) {
        let bytes = &self.bytes[offset..offset + count];
        let half = &mut self.halves[program];
        if first_half {
            if half.is_empty() {
                return;
            }
            if ok && half.len() + count <= MAX_PACKET {
                half.extend_from_slice(bytes);
                self.emit(program, ok);
            } else {
                self.count_lost(program);
            }
            self.halves[program].clear();
            return;
        }
        half.clear();
        if !ok {
            if !last_half {
                self.count_lost(program);
            }
            return;
        }
        half.extend_from_slice(&bytes[..count.min(MAX_PACKET)]);
        if !last_half {
            self.emit(program, ok);
            self.halves[program].clear();
        }
    }

    fn count_lost(&mut self, program: usize) {
        self.packets_bad = self.packets_bad.saturating_add(1);
        self.lost[program] = self.lost[program].saturating_add(1);
    }

    fn emit(&mut self, program: usize, ok: bool) {
        if !ok {
            self.count_lost(program);
            return;
        }
        let Some((slot_program, slot)) = self.packets.get_mut(self.ready) else {
            self.count_lost(program);
            return;
        };
        *slot_program = program;
        slot.clear();
        slot.extend_from_slice(&self.halves[program]);
        self.ready += 1;
        self.packets_ok = self.packets_ok.saturating_add(1);
    }

    /// Feeds program service data through its HDLC framing; each whole frame whose FCS holds
    /// and whose port is a PSD port updates what that program is playing.
    fn read_psd(&mut self, program: usize, from: usize, to: usize) {
        for at in from..to.min(self.bytes.len()) {
            let byte = self.bytes[at];
            if byte == HDLC_FLAG {
                if self.psd_open[program] {
                    self.finish_psd(program);
                }
                self.psd[program].clear();
                self.psd_open[program] = true;
            } else if self.psd_open[program] {
                if self.psd[program].len() == MAX_PSD {
                    self.psd_open[program] = false;
                    continue;
                }
                self.psd[program].push(byte);
            }
        }
    }

    fn finish_psd(&mut self, program: usize) {
        self.unescaped.clear();
        let mut escaped = false;
        for &byte in &self.psd[program] {
            if escaped {
                self.unescaped.push(byte | 0x20);
                escaped = false;
            } else if byte == HDLC_ESCAPE {
                escaped = true;
            } else {
                self.unescaped.push(byte);
            }
        }
        let frame = self.unescaped.as_slice();
        if frame.len() < AAS_HEADER + 2 || fcs16(frame) != FCS_GOOD || frame[0] != AAS_PROTOCOL {
            return;
        }
        let port = u16::from_le_bytes([frame[1], frame[2]]);
        let is_psd = port == PSD_MAIN_PORT || (PSD_PORTS..PSD_PORTS + 8).contains(&port);
        let body = &frame[AAS_HEADER..frame.len() - 2];
        if is_psd && id3::now_playing(body, &mut self.playing) {
            self.now_playing[usize::from(port & 7)].set_str(&self.playing);
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Header {
    codec_mode: u8,
    stream: u8,
    blend: u8,
    latency: u8,
    first_partial: bool,
    last_partial: bool,
    sequence: u8,
    packets: u8,
    extended: bool,
    psd_end: u8,
}

impl Header {
    fn parse(b: &[u8]) -> Self {
        Self {
            codec_mode: b[0] & 0xf,
            stream: (b[0] >> 4) & 3,
            blend: (b[1] >> 1) & 3,
            latency: (b[2] >> 6) | ((b[3] & 1) << 2),
            first_partial: (b[3] >> 1) & 1 == 1,
            last_partial: (b[3] >> 2) & 1 == 1,
            sequence: (b[3] >> 3) | ((b[4] & 1) << 5),
            packets: (b[4] >> 1) & 0x3f,
            extended: b[4] >> 7 == 1,
            psd_end: b[5],
        }
    }

    const fn location_bits(self) -> usize {
        match self.codec_mode {
            1..=3 if self.stream == 0 => 12,
            10 | 13 => 12,
            _ => 16,
        }
    }
}

fn location(bytes: &[u8], bits: usize, index: usize) -> usize {
    if bits == 16 {
        usize::from(bytes[2 * index + 1]) << 8 | usize::from(bytes[2 * index])
    } else if index.is_multiple_of(2) {
        usize::from(bytes[index / 2 * 3 + 1] & 0xf) << 8 | usize::from(bytes[index / 2 * 3])
    } else {
        usize::from(bytes[index / 2 * 3 + 2]) << 4 | usize::from(bytes[index / 2 * 3 + 1] >> 4)
    }
}

/// The content a control word of its top `bits` bits names, through a few bit errors.
fn classify(pci: u32, bits: usize) -> Option<Content> {
    PCI_WORDS
        .iter()
        .find(|(word, _)| ((pci ^ word) >> (24 - bits)).count_ones() <= PCI_MAX_ERRORS)
        .map(|&(_, content)| content)
}

/// CRC-8 over x^8 + x^5 + x^4 + 1 from all ones, zero over a packet and its check byte.
fn crc8(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0xffu8, |crc, &byte| {
        let mut value = crc ^ byte;
        for _ in 0..8 {
            value = if value & 0x80 != 0 {
                value << 1 ^ 0x31
            } else {
                value << 1
            };
        }
        value
    })
}

/// The HDLC frame check sequence (RFC 1662).
fn fcs16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0xffffu16, |fcs, &byte| {
        let mut value = fcs ^ u16::from(byte);
        for _ in 0..8 {
            value = if value & 1 != 0 {
                value >> 1 ^ 0x8408
            } else {
                value >> 1
            };
        }
        value
    })
}

#[cfg(test)]
mod tests;
