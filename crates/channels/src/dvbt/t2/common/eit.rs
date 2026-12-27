use sdrmm_dsp::crc32_mpeg_update;
use sdrmm_modem::dvb::PACKET;

const SDT_PID: u16 = 0x0011;
const EIT_PID: u16 = 0x0012;
const SDT_ACTUAL: u8 = 0x42;
const STUFFING: u8 = 0xff;
/// How many TS slots the merge waits for the common PLP packet that completes a split EIT
/// header before it lets the section through unchanged.
pub(super) const LOOKAHEAD: i64 = 2048;
/// Bytes of an EIT section header up to and including `last_table_id`.
const EIT_HEADER: usize = 14;
const LAST_TABLE: usize = 13;
const SECTION_CRC: usize = 4;

#[derive(Clone, Copy)]
struct Section {
    offset: usize,
    length: usize,
    convert: bool,
    sent: u32,
    restored: u32,
}

impl Section {
    const fn new(convert: bool) -> Self {
        Self {
            offset: 0,
            length: 0,
            convert,
            sent: u32::MAX,
            restored: u32::MAX,
        }
    }
}

/// EN 302 755 annex D.2.4: the common PLP carries every TS's EIT as "other". For the TS being
/// decoded this turns it back into "actual", table ids and CRC, so the output matches the input.
/// A header split over two packets is completed from the next EIT packet, which the caller looks
/// up with [`EitRestore::wants_next`] and [`lookahead`].
#[derive(Default)]
pub(super) struct EitRestore {
    stream: Option<(u16, u16)>,
    section: Option<Section>,
}

impl EitRestore {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Drops the section in progress after lost packets, keeping the TS learned.
    pub fn cut(&mut self) {
        self.section = None;
    }

    /// Learns the decoded TS's `transport_stream_id` and `original_network_id` from an SDT
    /// actual section that starts in this data PLP packet.
    pub fn observe(&mut self, packet: &[u8; PACKET]) {
        if pid(packet) != SDT_PID || !unit_start(packet) {
            return;
        }
        let Some(payload) = payload(packet).map(|range| &packet[range]) else {
            return;
        };
        let Some((&pointer, rest)) = payload.split_first() else {
            return;
        };
        if let Some(section) = rest.get(usize::from(pointer)..)
            && section.len() >= 10
            && section[0] == SDT_ACTUAL
        {
            self.stream = Some((
                u16::from_be_bytes([section[3], section[4]]),
                u16::from_be_bytes([section[8], section[9]]),
            ));
        }
    }

    /// Whether a section of this common PLP packet might be the decoded TS's EIT "other" but
    /// its header runs on into the next EIT packet.
    pub fn wants_next(&self, packet: &[u8; PACKET]) -> bool {
        if self.stream.is_none() || pid(packet) != EIT_PID || !unit_start(packet) {
            return false;
        }
        let Some(range) = payload(packet) else {
            return false;
        };
        let mut at = range.start + 1 + usize::from(packet[range.start]);
        while at < range.end && packet[at] != STUFFING {
            if range.end - at < EIT_HEADER {
                return is_other(packet[at]);
            }
            at += 3 + (usize::from(packet[at + 1] & 0x0f) << 8 | usize::from(packet[at + 2]));
        }
        false
    }

    /// Rewrites the EIT sections of a common PLP packet that belong to the decoded TS. `next` is
    /// the following EIT packet, needed when [`Self::wants_next`] says so.
    pub fn restore(&mut self, packet: &mut [u8; PACKET], next: Option<&[u8; PACKET]>) {
        if pid(packet) != EIT_PID {
            return;
        }
        let Some(range) = payload(packet) else {
            self.section = None;
            return;
        };
        if !unit_start(packet) {
            self.walk(packet, range.start, range.end);
            return;
        }
        let Some(&pointer) = packet.get(range.start) else {
            return;
        };
        let resume = (range.start + 1 + usize::from(pointer)).min(range.end);
        self.walk(packet, range.start + 1, resume);
        self.section = None;
        let mut at = resume;
        while at < range.end && packet[at] != STUFFING {
            let convert = self.converts(header(&packet[at..range.end], next));
            self.section = Some(Section::new(convert));
            at = self.walk(packet, at, range.end);
        }
    }

    fn converts(&self, header: Option<[u8; EIT_HEADER]>) -> bool {
        let (Some((stream, network)), Some(header)) = (self.stream, header) else {
            return false;
        };
        is_other(header[0])
            && is_other(header[LAST_TABLE])
            && u16::from_be_bytes([header[8], header[9]]) == stream
            && u16::from_be_bytes([header[10], header[11]]) == network
    }

    /// Carries the open section over `packet[from..to]` and returns where it ended.
    fn walk(&mut self, packet: &mut [u8; PACKET], from: usize, to: usize) -> usize {
        let mut at = from;
        while at < to {
            let Some(section) = &mut self.section else {
                break;
            };
            let byte = packet[at];
            match section.offset {
                1 => section.length = usize::from(byte & 0x0f) << 8,
                2 => section.length += usize::from(byte) + 3,
                _ => {}
            }
            if section.offset < 3 || section.offset + SECTION_CRC < section.length {
                let restored = if section.convert && matches!(section.offset, 0 | LAST_TABLE) {
                    actual(byte)
                } else {
                    byte
                };
                section.sent = crc32_mpeg_update(section.sent, &[byte]);
                section.restored = crc32_mpeg_update(section.restored, &[restored]);
                packet[at] = restored;
            } else {
                let shift = 8 * (section.length - 1 - section.offset);
                packet[at] = byte ^ ((section.sent ^ section.restored) >> shift) as u8;
            }
            section.offset += 1;
            at += 1;
            if section.offset >= 3 && section.offset >= section.length {
                self.section = None;
            }
        }
        at
    }
}

/// What the merge finds when it looks for the EIT packet after the one in slot `after`.
pub(super) enum Lookahead {
    Found([u8; PACKET]),
    Pending,
    Absent,
}

/// Looks through the queued common PLP packets after the first for the next EIT packet.
pub(super) fn lookahead<'a>(
    after: i64,
    queued: impl Iterator<Item = &'a (i64, [u8; PACKET])>,
) -> Lookahead {
    for (index, packet) in queued {
        if *index > after + LOOKAHEAD {
            return Lookahead::Absent;
        }
        if pid(packet) == EIT_PID {
            return Lookahead::Found(*packet);
        }
    }
    Lookahead::Pending
}

/// A section header from where it starts in one packet and the continuation in the next.
fn header(start: &[u8], next: Option<&[u8; PACKET]>) -> Option<[u8; EIT_HEADER]> {
    let rest = next.and_then(continuation).unwrap_or(&[]);
    let mut bytes = start.iter().chain(rest);
    let mut header = [0; EIT_HEADER];
    for slot in &mut header {
        *slot = *bytes.next()?;
    }
    Some(header)
}

/// The bytes of an EIT packet that continue the section open before it.
fn continuation(packet: &[u8; PACKET]) -> Option<&[u8]> {
    let range = payload(packet)?;
    if !unit_start(packet) {
        return Some(&packet[range]);
    }
    let pointer = usize::from(packet[range.start]);
    Some(&packet[range.start + 1..(range.start + 1 + pointer).min(range.end)])
}

const fn is_other(table: u8) -> bool {
    matches!(table, 0x4f | 0x60..=0x6f)
}

const fn actual(table: u8) -> u8 {
    match table {
        0x4f => 0x4e,
        0x60..=0x6f => table - 0x10,
        _ => table,
    }
}

fn pid(packet: &[u8; PACKET]) -> u16 {
    u16::from_be_bytes([packet[1] & 0x1f, packet[2]])
}

const fn unit_start(packet: &[u8; PACKET]) -> bool {
    packet[1] & 0x40 != 0
}

fn payload(packet: &[u8; PACKET]) -> Option<std::ops::Range<usize>> {
    let control = packet[3] >> 4 & 0b11;
    if control & 0b01 == 0 {
        return None;
    }
    let start = if control & 0b10 != 0 {
        5 + usize::from(packet[4])
    } else {
        4
    };
    (start < PACKET).then_some(start..PACKET)
}

#[cfg(test)]
mod tests;
