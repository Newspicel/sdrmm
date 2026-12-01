use sdrmm_dsp::coding::fec::crc16_msb;

use super::header::{Headers, IMAGE, PRIMARY_LEN, Primary};
use super::rice::{RiceLine, RiceParams};
use crate::ccsds::{IDLE_APID, PACKET_HEADER, PacketHeader, sequence_gap};

/// The transport header ahead of a file: a file counter and the file length in bits.
pub const TRANSPORT_HEADER: usize = 10;
pub const CRC_LEN: usize = 2;
const CRC_POLY: u16 = 0x1021;
const CRC_INIT: u16 = 0xFFFF;
/// NOAA's Rice image structure compression flag.
const RICE_COMPRESSED: u8 = 1;
/// The longest line an image structure can name, rounded up to whole Rice blocks.
const MOST_COLUMNS: usize = 1 << 16;
/// The room a file is lent at a time.
const PAGE: usize = 1 << 16;

/// A transport file finished on one virtual channel and APID.
#[derive(Debug)]
pub struct TransportFile<'a> {
    pub vcid: u8,
    pub apid: u16,
    pub counter: u16,
    /// Image lines lost to dropped packets and filled black.
    pub lines_missing: u32,
    pub bytes: &'a mut [u8],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionStats {
    pub files: u32,
    pub packets_failed: u32,
    pub files_lost: u32,
    pub lines_failed: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Idle,
    Collecting,
    Broken,
}

/// The room held for every file being assembled, lent out a page at a time: a file takes what
/// its headers announce, and no slot holds the longest file's room for itself.
struct Room {
    bytes: Vec<u8>,
    free: Vec<u32>,
    /// The longest file taken.
    longest: usize,
    /// One image line on its way into a file.
    line: Vec<u8>,
}

impl Room {
    fn holding(room: usize, longest: usize) -> Self {
        let pages = room.max(longest).div_ceil(PAGE);
        Self {
            bytes: vec![0; pages * PAGE],
            free: (0..pages as u32).rev().collect(),
            longest,
            line: Vec::with_capacity(MOST_COLUMNS),
        }
    }

    fn page(&self, page: u32) -> &[u8] {
        &self.bytes[page as usize * PAGE..][..PAGE]
    }

    fn page_mut(&mut self, page: u32) -> &mut [u8] {
        &mut self.bytes[page as usize * PAGE..][..PAGE]
    }
}

struct Slot {
    key: Option<(u8, u16)>,
    state: State,
    used: u64,
    sequence: u16,
    counter: u16,
    /// The pages lent to the file, in its order.
    pages: Vec<u32>,
    /// The bytes of the file they hold.
    len: usize,
    primary: Option<Primary>,
    headers_done: bool,
    rice: Option<RiceLine>,
    /// The Rice scratch line between images.
    line_room: Vec<u32>,
    lines: u32,
    lines_wanted: u32,
    lines_missing: u32,
}

impl Slot {
    fn holding(longest: usize) -> Self {
        Self {
            key: None,
            state: State::Idle,
            used: 0,
            sequence: 0,
            counter: 0,
            pages: Vec::with_capacity(longest.div_ceil(PAGE)),
            len: 0,
            primary: None,
            headers_done: false,
            rice: None,
            line_room: Vec::with_capacity(MOST_COLUMNS),
            lines: 0,
            lines_wanted: 0,
            lines_missing: 0,
        }
    }

    fn begin(&mut self, room: &mut Room, sequence: u16, counter: u16) {
        self.release(room);
        self.state = State::Collecting;
        self.sequence = sequence;
        self.counter = counter;
        self.primary = None;
        self.headers_done = false;
        if let Some(rice) = self.rice.take() {
            self.line_room = rice.into_room();
        }
        self.lines = 0;
        self.lines_wanted = 0;
        self.lines_missing = 0;
    }

    /// Gives the file's pages back, and with them what it held.
    fn release(&mut self, room: &mut Room) {
        room.free.extend(self.pages.drain(..).rev());
        self.len = 0;
    }

    /// Takes pages until the file has room for `bytes`. False, with nothing taken, when that
    /// is past the longest file or more than is left.
    fn reserve(&mut self, room: &mut Room, bytes: usize) -> bool {
        let wanted = bytes.div_ceil(PAGE);
        let more = wanted.saturating_sub(self.pages.len());
        if bytes > room.longest || more > room.free.len() {
            return false;
        }
        let kept = room.free.len() - more;
        self.pages.extend(room.free.drain(kept..).rev());
        true
    }

    /// Appends `data`, taking the pages it needs; false, with nothing written, when
    /// [`Self::reserve`] has none.
    fn write(&mut self, room: &mut Room, mut data: &[u8]) -> bool {
        if !self.reserve(room, self.len.saturating_add(data.len())) {
            return false;
        }
        while !data.is_empty() {
            let at = self.len % PAGE;
            let (now, rest) = data.split_at((PAGE - at).min(data.len()));
            room.page_mut(self.pages[self.len / PAGE])[at..at + now.len()].copy_from_slice(now);
            self.len += now.len();
            data = rest;
        }
        true
    }

    /// The start of the file, as far as its first page holds it.
    fn head<'a>(&self, room: &'a Room) -> &'a [u8] {
        self.pages
            .first()
            .map_or_default(|&page| &room.page(page)[..self.len.min(PAGE)])
    }

    /// Copies the file into `out` whole and gives its pages back.
    fn hand_over(&mut self, room: &mut Room, out: &mut Vec<u8>) {
        out.clear();
        for (&page, at) in self.pages.iter().zip((0..self.len).step_by(PAGE)) {
            out.extend_from_slice(&room.page(page)[..(self.len - at).min(PAGE)]);
        }
        self.release(room);
    }

    fn line_len(&self) -> Option<usize> {
        self.rice.as_ref().map(|rice| rice.params().columns)
    }

    fn fill_lines(&mut self, room: &mut Room, count: u32) {
        let Some(len) = self.line_len() else {
            return;
        };
        let count = count.min(self.lines_wanted.saturating_sub(self.lines));
        let mut line = std::mem::take(&mut room.line);
        line.clear();
        line.resize(len, 0);
        let filled = (0..count).take_while(|_| self.write(room, &line)).count() as u32;
        room.line = line;
        self.lines += filled;
        self.lines_missing += filled;
    }

    fn can_fill(&self, count: u32) -> bool {
        self.rice.is_some() && self.lines + count <= self.lines_wanted
    }

    /// Takes the start of the file up to the end of its headers, verbatim, and the room its
    /// primary header announces. `None` when that is more than the longest file or than is
    /// left, or the headers describe an image this session cannot expand.
    fn take_headers<'a>(&mut self, room: &mut Room, mut data: &'a [u8]) -> Option<&'a [u8]> {
        if self.primary.is_none() {
            let want = PRIMARY_LEN.saturating_sub(self.len).min(data.len());
            if !self.write(room, &data[..want]) {
                return None;
            }
            data = &data[want..];
            self.primary = Primary::parse(self.head(room));
            if let Some(primary) = self.primary
                && !self.reserve(room, primary.header_len.saturating_add(primary.data_len()))
            {
                return None;
            }
        }
        if let Some(primary) = self.primary
            && !self.headers_done
        {
            let want = primary.header_len.saturating_sub(self.len).min(data.len());
            if !self.write(room, &data[..want]) {
                return None;
            }
            data = &data[want..];
            if self.len >= primary.header_len {
                self.headers_done = true;
                if !self.setup_rice(room) {
                    return None;
                }
            }
        }
        Some(data)
    }

    /// False for a Rice image that packs more than one line a packet, or whose lines expand
    /// past the longest file or the room left.
    fn setup_rice(&mut self, room: &mut Room) -> bool {
        let Some(headers) = Headers::parse(self.head(room)) else {
            return true;
        };
        if headers.primary.file_type != IMAGE {
            return true;
        }
        let (Some(image), Some(rice)) = (headers.image(), headers.rice()) else {
            return true;
        };
        if image.compression != RICE_COMPRESSED {
            return true;
        }
        let expanded = usize::from(image.columns) * usize::from(image.lines);
        if rice.lines_per_packet != 1 || !self.reserve(room, self.len.saturating_add(expanded)) {
            return false;
        }
        self.lines_wanted = u32::from(image.lines);
        let params = RiceParams {
            flags: rice.flags,
            bits_per_pixel: image.bits_per_pixel,
            pixels_per_block: rice.pixels_per_block,
            columns: usize::from(image.columns),
        };
        self.rice = RiceLine::in_room(params, &mut self.line_room).ok();
        true
    }

    /// Appends one packet's worth of file; false when the file has no room for it or the line
    /// would not decode.
    fn append(&mut self, room: &mut Room, data: &[u8]) -> bool {
        let Some(data) = self.take_headers(room, data) else {
            return false;
        };
        if data.is_empty() {
            return true;
        }
        if !self.headers_done || self.primary.is_none() {
            return false;
        }
        let Some(rice) = self.rice.as_mut() else {
            return self.write(room, data);
        };
        if self.lines >= self.lines_wanted {
            return true;
        }
        let mut line = std::mem::take(&mut room.line);
        line.clear();
        let decoded = rice.decode(data, &mut line).is_ok();
        let taken = decoded && self.write(room, &line);
        room.line = line;
        self.lines += u32::from(taken);
        taken
    }
}

/// Collects the transport files of every virtual channel and APID from their space packets:
/// checks each packet's CRC, follows the sequence count, and expands NOAA's Rice-coded image
/// lines as they come. A lost line of a Rice image is filled black and counted; any other loss
/// gives the file up and counts it. The room for all files is held from the start and lent to
/// each as its headers announce its length, so a file grows nothing. One that announces more
/// than the longest file, or more than is left, is given up at its header and counted.
pub struct SessionAssembler {
    slots: Vec<Slot>,
    room: Room,
    /// The file last finished, whole.
    file: Vec<u8>,
    clock: u64,
    stats: SessionStats,
    finished: Option<usize>,
}

impl SessionAssembler {
    /// Assembles up to `slots` files at once in `room` bytes, each of up to `longest` once
    /// expanded. The room is never less than one longest file.
    #[must_use]
    pub fn new(slots: usize, longest: usize, room: usize) -> Self {
        Self {
            slots: (0..slots.max(1)).map(|_| Slot::holding(longest)).collect(),
            room: Room::holding(room, longest),
            file: Vec::with_capacity(longest),
            clock: 0,
            stats: SessionStats::default(),
            finished: None,
        }
    }

    /// The bytes of room no file holds.
    #[must_use]
    pub fn room_free(&self) -> usize {
        self.room.free.len() * PAGE
    }

    #[must_use]
    pub fn stats(&self) -> SessionStats {
        self.stats
    }

    /// Forgets every file in progress, counting each as lost.
    pub fn reset(&mut self) {
        for slot in &mut self.slots {
            if slot.state == State::Collecting {
                self.stats.files_lost = self.stats.files_lost.saturating_add(1);
            }
            slot.state = State::Idle;
            slot.key = None;
            slot.release(&mut self.room);
        }
        self.finished = None;
    }

    fn slot_for(&mut self, key: (u8, u16), starting: bool) -> Option<usize> {
        if let Some(found) = self.slots.iter().position(|slot| slot.key == Some(key)) {
            return Some(found);
        }
        if !starting {
            return None;
        }
        let oldest = self
            .slots
            .iter()
            .enumerate()
            .min_by_key(|(_, slot)| (slot.key.is_some(), slot.used))
            .map(|(index, _)| index)?;
        if self.slots[oldest].state == State::Collecting {
            self.stats.files_lost = self.stats.files_lost.saturating_add(1);
        }
        self.slots[oldest].key = Some(key);
        self.slots[oldest].state = State::Idle;
        self.slots[oldest].release(&mut self.room);
        Some(oldest)
    }

    fn lose(&mut self, index: usize) {
        if self.slots[index].state == State::Collecting {
            self.stats.files_lost = self.stats.files_lost.saturating_add(1);
        }
        self.slots[index].state = State::Broken;
        self.slots[index].release(&mut self.room);
    }

    /// Takes one space packet from `vcid`; returns the file it completes.
    pub fn push(&mut self, vcid: u8, packet: &[u8]) -> Option<TransportFile<'_>> {
        self.finished = None;
        if packet.len() < PACKET_HEADER + CRC_LEN {
            return None;
        }
        let header = PacketHeader::parse(packet)?;
        if header.apid == IDLE_APID {
            return None;
        }
        let body = &packet[PACKET_HEADER..];
        let (user, check) = body.split_at(body.len() - CRC_LEN);
        if crc16_msb(CRC_POLY, CRC_INIT, user) != u16::from_be_bytes([check[0], check[1]]) {
            self.stats.packets_failed = self.stats.packets_failed.saturating_add(1);
            return None;
        }
        self.clock += 1;
        let index = self.slot_for((vcid, header.apid), header.segment.starts())?;
        self.slots[index].used = self.clock;
        if header.segment.starts() {
            self.start(index, header.sequence, user);
        } else {
            self.extend(index, header.sequence, user);
        }
        if header.segment.ends() && self.slots[index].state == State::Collecting {
            self.finish(index);
        }
        let slot = &self.slots[self.finished?];
        Some(TransportFile {
            vcid,
            apid: header.apid,
            counter: slot.counter,
            lines_missing: slot.lines_missing,
            bytes: &mut self.file,
        })
    }

    fn start(&mut self, index: usize, sequence: u16, user: &[u8]) {
        if self.slots[index].state == State::Collecting {
            self.stats.files_lost = self.stats.files_lost.saturating_add(1);
        }
        let Some(transport) = user.get(..TRANSPORT_HEADER) else {
            self.slots[index].state = State::Broken;
            self.slots[index].release(&mut self.room);
            self.stats.files_lost = self.stats.files_lost.saturating_add(1);
            return;
        };
        let counter = u16::from_be_bytes([transport[0], transport[1]]);
        self.slots[index].begin(&mut self.room, sequence, counter);
        self.take(index, &user[TRANSPORT_HEADER..]);
    }

    fn extend(&mut self, index: usize, sequence: u16, user: &[u8]) {
        let slot = &mut self.slots[index];
        if slot.state != State::Collecting {
            return;
        }
        let gap = sequence_gap(slot.sequence, sequence);
        slot.sequence = sequence;
        if gap > 0 {
            if slot.can_fill(gap) {
                slot.fill_lines(&mut self.room, gap);
            } else {
                self.lose(index);
                return;
            }
        }
        self.take(index, user);
    }

    fn take(&mut self, index: usize, data: &[u8]) {
        let slot = &mut self.slots[index];
        if slot.append(&mut self.room, data) {
            return;
        }
        if slot.rice.is_some() {
            slot.fill_lines(&mut self.room, 1);
            self.stats.lines_failed = self.stats.lines_failed.saturating_add(1);
        } else {
            self.lose(index);
        }
    }

    fn finish(&mut self, index: usize) {
        let slot = &mut self.slots[index];
        if !slot.headers_done {
            self.lose(index);
            return;
        }
        let remaining = slot.lines_wanted.saturating_sub(slot.lines);
        slot.fill_lines(&mut self.room, remaining);
        slot.hand_over(&mut self.room, &mut self.file);
        slot.state = State::Idle;
        self.stats.files = self.stats.files.saturating_add(1);
        self.finished = Some(index);
    }
}
