use std::collections::BTreeMap;

use sdrmm_dsp::crc32_mpeg;

use crate::dvb::{PACKET, SYNC, text};

pub const PROGRAM: u16 = 1;
pub const PMT_PID: u16 = 0x0100;
pub const VIDEO_PID: u16 = 0x0101;
pub const AUDIO_PID: u16 = 0x0102;
pub const PAT_PID: u16 = 0x0000;

const SDT_PID: u16 = 0x0011;
const NULL_PID: u16 = 0x1FFF;
const PAT_TABLE: u8 = 0x00;
const PMT_TABLE: u8 = 0x02;
const SDT_TABLE: u8 = 0x42;
/// The ATSC PSIP base PID and its terrestrial and cable virtual channel tables (A/65).
const PSIP_PID: u16 = 0x1FFB;
const TVCT_TABLE: u8 = 0xC8;
const CVCT_TABLE: u8 = 0xC9;
/// Bytes before a virtual channel table's first channel.
const VCT_HEADER: usize = 10;
/// Bytes of one virtual channel before its descriptors.
const VCT_CHANNEL: usize = 32;
const SHORT_NAME: usize = 14;
const MAX_SECTION: usize = 1_024;
const SECTION_HEADER: usize = 8;
const SECTION_CRC: usize = 4;
const SECTION_VERSION: usize = 5;
const SECTION_NUMBER: usize = 6;
const LAST_SECTION_NUMBER: usize = 7;
const MAP_HEADER: usize = 12;
const DVB_PRIVATE: u8 = 0x40;
const MAX_PES: usize = 8 << 20;
/// PIDs a transport stream numbers.
const PIDS: usize = 1 << 13;
/// Programmes listed at most; a multiplex carries a handful.
const PROGRAMS: usize = 32;
/// Streams listed in one programme at most.
const STREAMS: usize = 16;
/// PIDs whose sections are read at once: the PAT, the SDT and each programme's map.
const SECTION_PIDS: usize = PROGRAMS + 2;
/// Tables assembled at once: the PAT and each programme's map.
const TABLES: usize = PROGRAMS + 1;
/// Sections a table spans at most, and the bytes of them all.
const TABLE_SECTIONS: usize = 4;
const TABLE_BYTES: usize = TABLE_SECTIONS * MAX_SECTION;
/// UTF-8 bytes of a provider or service name: a descriptor's 255 bytes, decoded.
const NAME_BYTES: usize = text::MAX_EXPANSION * 255;
/// UTF-8 bytes of a language code: three bytes, two each.
const LANGUAGE_BYTES: usize = 2 * 3;
/// Room each PES buffer starts with. A longer unit, up to [`MAX_PES`], grows the buffer it
/// is in.
const PES_ROOM: usize = 256 << 10;
/// PES buffers held: one a stream of the selected programme, and more for units handed out.
const PES_BUFFERS: usize = STREAMS + 8;
const PCR_FLAG: u8 = 0x10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamKind {
    Mpeg2Video,
    H264Video,
    H265Video,
    Mpeg1Audio,
    Mpeg2Audio,
    AacAudio,
    LatmAudio,
    Ac3Audio,
    Eac3Audio,
    Other(u8),
}

impl StreamKind {
    #[must_use]
    pub const fn from_type(value: u8) -> Self {
        match value {
            0x01 | 0x02 => Self::Mpeg2Video,
            0x1B => Self::H264Video,
            0x24 => Self::H265Video,
            0x03 => Self::Mpeg1Audio,
            0x04 => Self::Mpeg2Audio,
            0x0F => Self::AacAudio,
            0x11 => Self::LatmAudio,
            0x81 => Self::Ac3Audio,
            0x87 => Self::Eac3Audio,
            other => Self::Other(other),
        }
    }

    #[must_use]
    pub const fn is_video(self) -> bool {
        matches!(self, Self::Mpeg2Video | Self::H264Video | Self::H265Video)
    }

    #[must_use]
    pub const fn is_audio(self) -> bool {
        matches!(
            self,
            Self::Mpeg1Audio
                | Self::Mpeg2Audio
                | Self::AacAudio
                | Self::LatmAudio
                | Self::Ac3Audio
                | Self::Eac3Audio
        )
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Mpeg2Video => "MPEG-2 video",
            Self::H264Video => "H.264 video",
            Self::H265Video => "H.265 video",
            Self::Mpeg1Audio => "MPEG-1 audio",
            Self::Mpeg2Audio => "MPEG-2 audio",
            Self::AacAudio => "AAC audio",
            Self::LatmAudio => "AAC LATM audio",
            Self::Ac3Audio => "AC-3 audio",
            Self::Eac3Audio => "E-AC-3 audio",
            Self::Other(_) => "private data",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElementaryStream {
    pub pid: u16,
    pub kind: StreamKind,
    pub language: Option<String>,
}

/// An ATSC virtual channel number, as `major.minor`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VirtualChannel {
    pub major: u16,
    pub minor: u16,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Program {
    pub number: u16,
    pub pmt_pid: u16,
    pub pcr_pid: u16,
    pub name: Option<String>,
    pub provider: Option<String>,
    /// The channel number PSIP gives it.
    pub channel: Option<VirtualChannel>,
    pub streams: Vec<ElementaryStream>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PesUnit {
    pub pid: u16,
    pub stream_id: u8,
    pub pts: Option<u64>,
    /// When the unit decodes, given only when it differs from `pts`.
    pub dts: Option<u64>,
    pub payload: Vec<u8>,
}

/// Whole, CRC-valid sections one packet completed, end to end.
#[derive(Default)]
struct Found {
    bytes: Vec<u8>,
    ends: Vec<usize>,
}

impl Found {
    fn holding() -> Self {
        Self {
            bytes: Vec::with_capacity(MAX_SECTION + PACKET),
            ends: Vec::with_capacity(PACKET / SECTION_CRC),
        }
    }

    fn clear(&mut self) {
        self.bytes.clear();
        self.ends.clear();
    }

    fn push(&mut self, section: &[u8]) {
        self.bytes.extend_from_slice(section);
        self.ends.push(self.bytes.len());
    }

    fn iter(&self) -> impl Iterator<Item = &[u8]> {
        let starts = std::iter::once(0).chain(self.ends.iter().copied());
        starts
            .zip(&self.ends)
            .map(|(start, &end)| &self.bytes[start..end])
    }
}

#[derive(Default)]
struct SectionBuffer {
    data: Vec<u8>,
    want: usize,
}

impl SectionBuffer {
    fn holding() -> Self {
        Self {
            data: Vec::with_capacity(MAX_SECTION + PACKET),
            want: 0,
        }
    }

    fn clear(&mut self) {
        self.data.clear();
        self.want = 0;
    }

    fn push(&mut self, payload: &[u8], start: bool, found: &mut Found) {
        let mut body = payload;
        if start {
            let Some((&pointer, rest)) = body.split_first() else {
                return;
            };
            if usize::from(pointer) > rest.len() {
                return;
            }
            if pointer > 0 && !self.data.is_empty() {
                self.push(&rest[..usize::from(pointer)], false, found);
            }
            self.clear();
            body = &rest[usize::from(pointer)..];
        } else if self.data.is_empty() {
            return;
        }
        self.data.extend_from_slice(body);
        loop {
            if self.want == 0 {
                if self.data.len() < 3 {
                    return;
                }
                let length = usize::from(u16::from_be_bytes([self.data[1] & 0x0F, self.data[2]]));
                self.want = length + 3;
                if self.want > MAX_SECTION {
                    self.clear();
                    return;
                }
            }
            if self.data.len() < self.want {
                return;
            }
            if section_is_valid(&self.data[..self.want]) {
                found.push(&self.data[..self.want]);
            }
            self.data.drain(..self.want);
            self.want = 0;
            if self.data.first().is_none_or(|&byte| byte == 0xFF) {
                self.data.clear();
                return;
            }
        }
    }
}

fn section_is_valid(section: &[u8]) -> bool {
    section.len() > 4 && crc32_mpeg(section) == 0
}

/// One table as its sections arrive, kept end to end in the order they came.
#[derive(Default)]
struct TableAssembly {
    /// The PID, table and, for a map, programme it assembles; `None` while free.
    key: Option<(u16, u8, u16)>,
    version: Option<u8>,
    last: u8,
    data: Vec<u8>,
    /// Each section's number and where it ends in `data`.
    parts: Vec<(u8, usize)>,
    published: bool,
}

impl TableAssembly {
    fn holding() -> Self {
        Self {
            data: Vec::with_capacity(TABLE_BYTES),
            parts: Vec::with_capacity(TABLE_SECTIONS),
            ..Self::default()
        }
    }

    /// Starts over as the assembly of `key`.
    fn open(&mut self, key: (u16, u8, u16)) {
        self.key = Some(key);
        self.version = None;
        self.last = 0;
        self.data.clear();
        self.parts.clear();
        self.published = false;
    }

    /// Takes one section; true when it completes the table. A table past [`TABLE_BYTES`] or
    /// [`TABLE_SECTIONS`] never completes, and `dropped` counts each section it turns away.
    fn absorb(&mut self, section: &[u8], dropped: &mut u32) -> bool {
        if section.len() < SECTION_HEADER + SECTION_CRC || section[SECTION_VERSION] & 1 == 0 {
            return false;
        }
        let version = section[SECTION_VERSION] >> 1 & 0x1F;
        let last = section[LAST_SECTION_NUMBER];
        if self.version != Some(version) || self.last != last {
            self.version = Some(version);
            self.last = last;
            self.data.clear();
            self.parts.clear();
            self.published = false;
        }
        let number = section[SECTION_NUMBER];
        if self.published || number > last {
            return false;
        }
        if self.parts.iter().all(|&(held, _)| held != number) {
            if self.parts.len() == TABLE_SECTIONS || self.data.len() + section.len() > TABLE_BYTES {
                *dropped = dropped.saturating_add(1);
                return false;
            }
            self.data.extend_from_slice(section);
            self.parts.push((number, self.data.len()));
        }
        self.published = self.parts.len() == usize::from(last) + 1;
        self.published
    }
}

/// The sections of a finished table, lowest number first.
fn table_sections<'a>(
    data: &'a [u8],
    parts: &'a [(u8, usize)],
) -> impl Iterator<Item = &'a [u8]> + Clone {
    (0..=u8::MAX).filter_map(move |number| {
        let at = parts.iter().position(|&(held, _)| held == number)?;
        let start = at.checked_sub(1).map_or(0, |before| parts[before].1);
        data.get(start..parts[at].1)
    })
}

#[derive(Default)]
struct PesBuffer {
    data: Vec<u8>,
    active: bool,
}

/// Where a PES packet's payload lies, and what its header says of it.
struct PesHead {
    stream_id: u8,
    pts: Option<u64>,
    dts: Option<u64>,
    start: usize,
    end: usize,
}

fn read_timestamp(bytes: &[u8]) -> Option<u64> {
    if bytes.len() < 5 || bytes[0] & 1 == 0 || bytes[2] & 1 == 0 || bytes[4] & 1 == 0 {
        return None;
    }
    let value = u64::from(bytes[0] >> 1 & 0x07) << 30
        | u64::from(u16::from_be_bytes([bytes[1], bytes[2]]) >> 1) << 15
        | u64::from(u16::from_be_bytes([bytes[3], bytes[4]]) >> 1);
    Some(value)
}

fn parse_pes(data: &[u8]) -> Option<PesHead> {
    if data.len() < 9 || data[..3] != [0x00, 0x00, 0x01] || data[6] & 0xc0 != 0x80 {
        return None;
    }
    let stream_id = data[3];
    let declared = usize::from(u16::from_be_bytes([data[4], data[5]]));
    if declared != 0 && data.len() < declared + 6 {
        return None;
    }
    let end = if declared == 0 {
        data.len()
    } else {
        (6 + declared).min(data.len())
    };
    let header_len = usize::from(data[8]);
    let start = 9 + header_len;
    if start > end {
        return None;
    }
    let (pts, dts) = match data[7] >> 6 {
        0 => (None, None),
        flags @ (2 | 3) if header_len >= if flags == 3 { 10 } else { 5 } => {
            if data[9] >> 4 != flags {
                return None;
            }
            let dts = if flags == 3 {
                if data[14] >> 4 != 1 {
                    return None;
                }
                Some(read_timestamp(&data[14..19])?)
            } else {
                None
            };
            (Some(read_timestamp(&data[9..14])?), dts)
        }
        _ => return None,
    };
    Some(PesHead {
        stream_id,
        pts,
        dts,
        start,
        end,
    })
}

/// Sets `slot` to the printable text of `bytes`, trimmed, in a string from `spares`; a blank
/// text leaves it `None` and its string back among the spares.
fn set_text(slot: &mut Option<String>, spares: &mut Vec<String>, bytes: &[u8]) {
    let mut text = slot.take().or_else(|| spares.pop()).unwrap_or_default();
    text.clear();
    text.extend(
        bytes
            .iter()
            .filter(|&&byte| byte >= 0x20 && byte != 0x7F)
            .map(|&byte| char::from(byte)),
    );
    settle_text(slot, spares, text);
}

/// [`set_text`] for the text of a DVB descriptor.
fn set_dvb_text(slot: &mut Option<String>, spares: &mut Vec<String>, bytes: &[u8]) {
    let mut decoded = slot.take().or_else(|| spares.pop()).unwrap_or_default();
    decoded.clear();
    text::decode(bytes, &mut decoded);
    settle_text(slot, spares, decoded);
}

/// [`set_text`] for big-endian UTF-16 text that ends at its first NUL.
fn set_utf16(slot: &mut Option<String>, spares: &mut Vec<String>, bytes: &[u8]) {
    let mut text = slot.take().or_else(|| spares.pop()).unwrap_or_default();
    text.clear();
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_be_bytes(pair))
        .take_while(|&unit| unit != 0);
    text.extend(
        char::decode_utf16(units)
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            .filter(|c| !c.is_control()),
    );
    settle_text(slot, spares, text);
}

/// Puts `text`, trimmed, in `slot`, or back among the spares when it is blank.
fn settle_text(slot: &mut Option<String>, spares: &mut Vec<String>, mut text: String) {
    let kept = text.trim_end().len();
    text.truncate(kept);
    let lead = kept - text.trim_start().len();
    text.drain(..lead);
    if text.is_empty() {
        spare(spares, text);
    } else {
        *slot = Some(text);
    }
}

/// Keeps `item` for reuse while `spares` has room for it.
fn spare<T>(spares: &mut Vec<T>, item: T) {
    if spares.len() < spares.capacity() {
        spares.push(item);
    }
}

/// The last packet of one PID, for its continuity.
struct Continuity {
    pid: u16,
    counter: u8,
    packet: [u8; PACKET],
}

/// Demultiplexes a transport stream into its programmes and the PES units of the selected one.
/// [`Self::new`] holds nothing and allocates as the stream shows what it carries;
/// [`Self::holding`] holds room for it from the start.
#[derive(Default)]
pub struct TsDemux {
    sections: Vec<(Option<u16>, SectionBuffer)>,
    tables: Vec<TableAssembly>,
    pes: Vec<(u16, PesBuffer)>,
    /// In order of their numbers.
    programs: Vec<Program>,
    selected: Option<u16>,
    /// In order of their PIDs.
    continuity: Vec<Continuity>,
    pub dropped: u32,
    pub scrambled: u32,
    pub discontinuities: u32,
    pub packets: u64,
    /// An SDT named the programmes, so PSIP short names stand back.
    named_by_sdt: bool,
    found: Found,
    idle_programs: Vec<Program>,
    names: Vec<String>,
    languages: Vec<String>,
    buffers: Vec<Vec<u8>>,
}

impl TsDemux {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A demultiplexer with room for [`PROGRAMS`] programmes of [`STREAMS`] streams each and
    /// their tables and names, and [`PES_BUFFERS`] buffers of [`PES_ROOM`] bytes for the units
    /// of the selected one. Fed with [`Self::recycle`] between blocks, it allocates only for a
    /// stream that carries more.
    #[must_use]
    pub fn holding() -> Self {
        let held = |count: usize, room: usize| -> Vec<String> {
            (0..count).map(|_| String::with_capacity(room)).collect()
        };
        Self {
            sections: (0..SECTION_PIDS)
                .map(|_| (None, SectionBuffer::holding()))
                .collect(),
            tables: (0..TABLES).map(|_| TableAssembly::holding()).collect(),
            pes: Vec::with_capacity(STREAMS),
            programs: Vec::with_capacity(PROGRAMS),
            continuity: Vec::with_capacity(PIDS),
            found: Found::holding(),
            idle_programs: (0..PROGRAMS)
                .map(|_| Program {
                    streams: Vec::with_capacity(STREAMS),
                    ..Program::default()
                })
                .collect(),
            names: held(2 * PROGRAMS, NAME_BYTES),
            languages: held(PROGRAMS * STREAMS, LANGUAGE_BYTES),
            buffers: (0..PES_BUFFERS)
                .map(|_| Vec::with_capacity(PES_ROOM))
                .collect(),
            ..Self::default()
        }
    }

    pub fn programs(&self) -> impl Iterator<Item = &Program> {
        self.programs.iter()
    }

    pub fn select(&mut self, program: Option<u16>) {
        if self.selected != program {
            self.selected = program;
            self.release_pes(|_| true);
            self.scrambled = 0;
        }
    }

    #[must_use]
    pub fn program(&self) -> Option<&Program> {
        match self.selected {
            Some(number) => self.listed(number).ok().map(|at| &self.programs[at]),
            None => self.programs.iter().find(|program| {
                program
                    .streams
                    .iter()
                    .any(|stream| stream.kind.is_video() || stream.kind.is_audio())
            }),
        }
    }

    /// Takes back the buffers of `units`, for the units to come.
    pub fn recycle(&mut self, units: &mut Vec<PesUnit>) {
        for unit in units.drain(..) {
            self.keep_buffer(unit.payload);
        }
    }

    pub fn reset(&mut self) {
        for (pid, buffer) in &mut self.sections {
            *pid = None;
            buffer.clear();
        }
        for table in &mut self.tables {
            table.key = None;
        }
        self.release_pes(|_| true);
        while let Some(program) = self.programs.pop() {
            self.retire(program);
        }
        self.continuity.clear();
        self.named_by_sdt = false;
        self.discontinuities = 0;
        self.dropped = 0;
        self.scrambled = 0;
        self.packets = 0;
    }

    pub fn push(&mut self, packet: &[u8; PACKET], units: &mut Vec<PesUnit>) {
        if packet[0] != SYNC {
            self.dropped = self.dropped.saturating_add(1);
            return;
        }
        let pid = u16::from_be_bytes([packet[1] & 0x1f, packet[2]]);
        if pid == NULL_PID {
            return;
        }
        self.packets += 1;
        let has_adaptation = packet[3] & 0x20 != 0;
        let has_payload = packet[3] & 0x10 != 0;
        if packet[1] & 0x80 != 0 || (!has_adaptation && !has_payload) {
            self.drop_pid(pid);
            return;
        }
        let mut offset = 4;
        if has_adaptation {
            let length = usize::from(packet[4]);
            if 5 + length > PACKET {
                self.drop_pid(pid);
                return;
            }
            if length > 0 && packet[5] & 0x80 != 0 {
                self.forget_continuity(pid);
            }
            offset = 5 + length;
        }
        if !has_payload {
            return;
        }
        if packet[3] & 0xc0 != 0 {
            if self.is_selected_stream(pid) {
                self.scrambled = self.scrambled.saturating_add(1);
            }
            self.drop_pid(pid);
            return;
        }
        if offset >= PACKET {
            self.drop_pid(pid);
            return;
        }
        match self.follow_continuity(pid, packet) {
            Followed::Repeated => return,
            Followed::Broken => {
                self.discontinuities = self.discontinuities.saturating_add(1);
                self.release_pes(|held| held == pid);
                self.release_sections(|held| held == pid);
            }
            Followed::InOrder => {}
        }
        let start = packet[1] & 0x40 != 0;
        if self.is_section_pid(pid) {
            self.push_section(pid, &packet[offset..], start);
        } else if self.is_selected_stream(pid) {
            self.push_pes(pid, &packet[offset..], start, units);
        }
    }

    /// Notes `packet` as the last of `pid` and says how it follows the one before.
    fn follow_continuity(&mut self, pid: u16, packet: &[u8; PACKET]) -> Followed {
        let counter = packet[3] & 15;
        match self.continuity.binary_search_by_key(&pid, |last| last.pid) {
            Ok(at) => {
                let last = &mut self.continuity[at];
                let previous = last.counter;
                if previous == counter && last.packet == *packet {
                    return Followed::Repeated;
                }
                last.counter = counter;
                last.packet = *packet;
                if (previous + 1) & 15 == counter {
                    Followed::InOrder
                } else {
                    Followed::Broken
                }
            }
            Err(at) => {
                self.continuity.insert(
                    at,
                    Continuity {
                        pid,
                        counter,
                        packet: *packet,
                    },
                );
                Followed::InOrder
            }
        }
    }

    fn forget_continuity(&mut self, pid: u16) {
        if let Ok(at) = self.continuity.binary_search_by_key(&pid, |last| last.pid) {
            self.continuity.remove(at);
        }
    }

    fn drop_pid(&mut self, pid: u16) {
        self.dropped = self.dropped.saturating_add(1);
        self.release_pes(|held| held == pid);
        self.release_sections(|held| held == pid);
        self.forget_continuity(pid);
    }

    /// Ends the PES units open on the PIDs `gone` names, their buffers kept for the next.
    fn release_pes(&mut self, gone: impl Fn(u16) -> bool) {
        let mut at = 0;
        while at < self.pes.len() {
            if gone(self.pes[at].0) {
                let (_, buffer) = self.pes.swap_remove(at);
                self.keep_buffer(buffer.data);
            } else {
                at += 1;
            }
        }
    }

    fn release_sections(&mut self, gone: impl Fn(u16) -> bool) {
        for (pid, buffer) in &mut self.sections {
            if pid.is_some_and(&gone) {
                *pid = None;
                buffer.clear();
            }
        }
    }

    fn keep_buffer(&mut self, mut buffer: Vec<u8>) {
        buffer.clear();
        spare(&mut self.buffers, buffer);
    }

    /// Where programme `number` is listed, or where it would go.
    fn listed(&self, number: u16) -> Result<usize, usize> {
        self.programs
            .binary_search_by_key(&number, |program| program.number)
    }

    /// Takes a programme off the list, its strings and room kept for the next.
    fn retire(&mut self, mut program: Program) {
        for text in [program.name.take(), program.provider.take()]
            .into_iter()
            .flatten()
        {
            spare(&mut self.names, text);
        }
        self.clear_streams(&mut program.streams);
        spare(
            &mut self.idle_programs,
            Program {
                streams: program.streams,
                ..Program::default()
            },
        );
    }

    fn clear_streams(&mut self, streams: &mut Vec<ElementaryStream>) {
        for stream in streams.drain(..) {
            if let Some(language) = stream.language {
                spare(&mut self.languages, language);
            }
        }
    }

    fn is_section_pid(&self, pid: u16) -> bool {
        pid == PAT_PID || pid == SDT_PID || pid == PSIP_PID || self.is_map_pid(pid)
    }

    fn is_map_pid(&self, pid: u16) -> bool {
        self.programs.iter().any(|program| program.pmt_pid == pid)
    }

    fn is_selected_stream(&self, pid: u16) -> bool {
        self.program()
            .is_some_and(|program| program.streams.iter().any(|stream| stream.pid == pid))
    }

    /// The buffer of section PID `pid`, taking a free one when it has none. `None`, with
    /// the packet counted dropped, when [`SECTION_PIDS`] others are open.
    fn section_buffer(&mut self, pid: u16) -> Option<usize> {
        let held = |wanted: Option<u16>| self.sections.iter().position(|(pid, _)| *pid == wanted);
        if let Some(at) = held(Some(pid)) {
            return Some(at);
        }
        let free = held(None).or_else(|| {
            (self.sections.len() < SECTION_PIDS).then(|| {
                self.sections.push((None, SectionBuffer::default()));
                self.sections.len() - 1
            })
        });
        match free {
            Some(at) => self.sections[at].0 = Some(pid),
            None => self.dropped = self.dropped.saturating_add(1),
        }
        free
    }

    fn push_section(&mut self, pid: u16, payload: &[u8], start: bool) {
        let Some(at) = self.section_buffer(pid) else {
            return;
        };
        let mut found = std::mem::take(&mut self.found);
        found.clear();
        self.sections[at].1.push(payload, start, &mut found);
        for section in found.iter() {
            self.apply_section(pid, section);
        }
        self.found = found;
    }

    fn apply_section(&mut self, pid: u16, section: &[u8]) {
        match (pid, section[0]) {
            (PAT_PID, PAT_TABLE) | (_, PMT_TABLE) => self.assemble(pid, section),
            (SDT_PID, SDT_TABLE) => self.apply_sdt(section),
            (PSIP_PID, TVCT_TABLE | CVCT_TABLE) => self.apply_vct(section),
            _ => {}
        }
    }

    /// The assembly of table `key`, taking a free one when it has none. `None`, with the
    /// section counted dropped, when [`TABLES`] others are open.
    fn table(&mut self, key: (u16, u8, u16)) -> Option<usize> {
        let held = |wanted| self.tables.iter().position(|table| table.key == wanted);
        if let Some(at) = held(Some(key)) {
            return Some(at);
        }
        let free = held(None).or_else(|| {
            (self.tables.len() < TABLES).then(|| {
                self.tables.push(TableAssembly::default());
                self.tables.len() - 1
            })
        });
        match free {
            Some(at) => self.tables[at].open(key),
            None => self.dropped = self.dropped.saturating_add(1),
        }
        free
    }

    /// Assembles a table per PID, table and, for a map, programme, since programmes may share
    /// one map PID.
    fn assemble(&mut self, pid: u16, section: &[u8]) {
        let number = if section[0] == PMT_TABLE {
            u16::from_be_bytes([section[3], section[4]])
        } else {
            0
        };
        let Some(at) = self.table((pid, section[0], number)) else {
            return;
        };
        if !self.tables[at].absorb(section, &mut self.dropped) {
            return;
        }
        let mut data = std::mem::take(&mut self.tables[at].data);
        let mut parts = std::mem::take(&mut self.tables[at].parts);
        if section[0] == PAT_TABLE {
            self.apply_pat(&table_sections(&data, &parts));
        } else {
            self.apply_pmt(pid, number, table_sections(&data, &parts));
        }
        data.clear();
        parts.clear();
        self.tables[at].data = data;
        self.tables[at].parts = parts;
    }

    fn apply_pat<'a>(&mut self, table: &(impl Iterator<Item = &'a [u8]> + Clone)) {
        let entries = |section: &'a [u8]| {
            section[SECTION_HEADER..section.len() - SECTION_CRC]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|entry| {
                    (
                        u16::from_be_bytes([entry[0], entry[1]]),
                        u16::from_be_bytes([entry[2] & 0x1F, entry[3]]),
                    )
                })
                .filter(|&(number, _)| number != 0)
        };
        for (number, pmt_pid) in table.clone().flat_map(entries) {
            self.list_program(number, pmt_pid);
        }
        let mut at = 0;
        while at < self.programs.len() {
            let number = self.programs[at].number;
            if table
                .clone()
                .flat_map(entries)
                .any(|(listed, _)| listed == number)
            {
                at += 1;
            } else {
                let program = self.programs.remove(at);
                self.retire(program);
            }
        }
        self.release_closed();
    }

    /// Lists programme `number` under its map PID, or counts it dropped when [`PROGRAMS`]
    /// others are listed.
    fn list_program(&mut self, number: u16, pmt_pid: u16) {
        let at = match self.listed(number) {
            Ok(at) => at,
            Err(_) if self.programs.len() >= PROGRAMS => {
                self.dropped = self.dropped.saturating_add(1);
                return;
            }
            Err(at) => {
                let program = self.idle_programs.pop().unwrap_or_default();
                self.programs.insert(at, program);
                at
            }
        };
        let program = &mut self.programs[at];
        program.number = number;
        program.pmt_pid = pmt_pid;
    }

    /// Frees what a changed programme list leaves without a use: section buffers and tables
    /// of PIDs that carry no table now, and PES units of streams no longer selected.
    fn release_closed(&mut self) {
        for at in 0..self.sections.len() {
            if let Some(pid) = self.sections[at].0
                && !self.is_section_pid(pid)
            {
                self.sections[at].0 = None;
                self.sections[at].1.clear();
            }
        }
        for at in 0..self.tables.len() {
            if let Some((pid, ..)) = self.tables[at].key
                && !self.is_section_pid(pid)
            {
                self.tables[at].key = None;
            }
        }
        let mut at = 0;
        while at < self.pes.len() {
            if self.is_selected_stream(self.pes[at].0) {
                at += 1;
            } else {
                let (_, buffer) = self.pes.swap_remove(at);
                self.keep_buffer(buffer.data);
            }
        }
    }

    fn apply_pmt<'a>(
        &mut self,
        pid: u16,
        number: u16,
        table: impl Iterator<Item = &'a [u8]> + Clone,
    ) {
        let Ok(at) = self.listed(number) else {
            return;
        };
        if self.programs[at].pmt_pid != pid {
            return;
        }
        let Some(pcr) = table.clone().find_map(pcr_pid) else {
            return;
        };
        let mut streams = std::mem::take(&mut self.programs[at].streams);
        self.clear_streams(&mut streams);
        for section in table {
            self.elementary_streams(section, &mut streams);
        }
        let program = &mut self.programs[at];
        program.pcr_pid = pcr;
        program.streams = streams;
        self.release_closed();
    }

    /// Reads the streams one map section lists into `out`, counting dropped those past
    /// [`STREAMS`].
    fn elementary_streams(&mut self, section: &[u8], out: &mut Vec<ElementaryStream>) {
        if section.len() < MAP_HEADER + SECTION_CRC {
            return;
        }
        let info_len = usize::from(u16::from_be_bytes([section[10] & 0x0F, section[11]]));
        let mut at = MAP_HEADER + info_len;
        let end = section.len() - SECTION_CRC;
        while at + 5 <= end {
            let mut kind = StreamKind::from_type(section[at]);
            let pid = u16::from_be_bytes([section[at + 1] & 0x1F, section[at + 2]]);
            let descriptors = usize::from(u16::from_be_bytes([
                section[at + 3] & 0x0F,
                section[at + 4],
            ]));
            let next = at + 5 + descriptors;
            if next > end {
                break;
            }
            let descriptors = &section[at + 5..next];
            if kind == StreamKind::Other(0x06) {
                kind = private_audio_descriptor(descriptors).unwrap_or(kind);
            }
            if out.len() >= STREAMS {
                self.dropped = self.dropped.saturating_add(1);
            } else {
                let mut language = None;
                if let Some(code) = language_descriptor(descriptors) {
                    set_text(&mut language, &mut self.languages, code);
                    language.get_or_insert_default();
                }
                out.push(ElementaryStream {
                    pid,
                    kind,
                    language,
                });
            }
            at = next;
        }
    }

    fn apply_sdt(&mut self, section: &[u8]) {
        if section.len() < 15 {
            return;
        }
        let end = section.len() - 4;
        let mut at = 11;
        while at + 5 <= end {
            let number = u16::from_be_bytes([section[at], section[at + 1]]);
            let descriptors = usize::from(u16::from_be_bytes([
                section[at + 3] & 0x0F,
                section[at + 4],
            ]));
            let next = at + 5 + descriptors;
            if next > end {
                break;
            }
            if let Some((provider, name)) = service_descriptor(&section[at + 5..next])
                && let Ok(listed) = self.listed(number)
            {
                self.named_by_sdt = true;
                let program = &mut self.programs[listed];
                set_dvb_text(&mut program.provider, &mut self.names, provider);
                set_dvb_text(&mut program.name, &mut self.names, name);
            }
            at = next;
        }
    }

    /// Reads one section of a terrestrial or cable virtual channel table (A/65 6.3.1, 6.3.2):
    /// each channel gives the programme it carries its major and minor number and, unless an
    /// SDT names the programmes, its UTF-16 short name.
    fn apply_vct(&mut self, section: &[u8]) {
        if section.len() < VCT_HEADER + SECTION_CRC {
            return;
        }
        let end = section.len() - SECTION_CRC;
        let mut at = VCT_HEADER;
        for _ in 0..section[VCT_HEADER - 1] {
            let Some(entry) = section
                .get(at..at + VCT_CHANNEL)
                .filter(|_| at + VCT_CHANNEL <= end)
            else {
                break;
            };
            let channel = VirtualChannel {
                major: u16::from(entry[14] & 0x0F) << 6 | u16::from(entry[15] >> 2),
                minor: u16::from(entry[15] & 0x03) << 8 | u16::from(entry[16]),
            };
            let number = u16::from_be_bytes([entry[24], entry[25]]);
            let descriptors = usize::from(u16::from_be_bytes([entry[30] & 0x03, entry[31]]));
            if let Ok(listed) = self.listed(number) {
                let program = &mut self.programs[listed];
                program.channel = Some(channel);
                if !self.named_by_sdt {
                    set_utf16(&mut program.name, &mut self.names, &entry[..SHORT_NAME]);
                }
            }
            at += VCT_CHANNEL + descriptors;
        }
    }

    /// The PES buffer of `pid`, opening one when it has none. `None`, with the packet
    /// counted dropped, when [`STREAMS`] others are open.
    fn pes_buffer(&mut self, pid: u16) -> Option<usize> {
        if let Some(at) = self.pes.iter().position(|&(held, _)| held == pid) {
            return Some(at);
        }
        if self.pes.len() >= STREAMS {
            self.dropped = self.dropped.saturating_add(1);
            return None;
        }
        let buffer = PesBuffer {
            data: self.buffers.pop().unwrap_or_default(),
            active: false,
        };
        self.pes.push((pid, buffer));
        Some(self.pes.len() - 1)
    }

    fn push_pes(&mut self, pid: u16, payload: &[u8], start: bool, units: &mut Vec<PesUnit>) {
        let Some(at) = self.pes_buffer(pid) else {
            return;
        };
        if start {
            if self.pes[at].1.active {
                self.finish_pes(at, units);
            }
            self.pes[at].1.data.clear();
            self.pes[at].1.active = true;
        } else if !self.pes[at].1.active {
            return;
        }
        if self.pes[at].1.data.len() + payload.len() > MAX_PES {
            self.dropped = self.dropped.saturating_add(1);
            self.pes[at].1.data.clear();
            self.pes[at].1.active = false;
            return;
        }
        let buffer = &mut self.pes[at].1;
        buffer.data.extend_from_slice(payload);
        if buffer.data.len() >= 6 {
            let length = usize::from(u16::from_be_bytes([buffer.data[4], buffer.data[5]]));
            if length > 0 && buffer.data.len() >= length + 6 {
                self.finish_pes(at, units);
                self.pes[at].1.data.clear();
                self.pes[at].1.active = false;
            }
        }
    }

    /// Hands the unit buffered in slot `at` out in its own buffer, the slot taking a spare
    /// one, or counts it dropped when its header does not hold.
    fn finish_pes(&mut self, at: usize, units: &mut Vec<PesUnit>) {
        let (pid, buffer) = &mut self.pes[at];
        let Some(head) = parse_pes(&buffer.data) else {
            self.dropped = self.dropped.saturating_add(1);
            return;
        };
        let fresh = self
            .buffers
            .pop()
            .unwrap_or_else(|| Vec::with_capacity(buffer.data.capacity()));
        let mut payload = std::mem::replace(&mut buffer.data, fresh);
        payload.truncate(head.end);
        payload.drain(..head.start);
        units.push(PesUnit {
            pid: *pid,
            stream_id: head.stream_id,
            pts: head.pts,
            dts: head.dts,
            payload,
        });
    }
}

/// How a packet follows the last one of its PID.
enum Followed {
    InOrder,
    Repeated,
    Broken,
}

fn pcr_pid(section: &[u8]) -> Option<u16> {
    (section.len() >= MAP_HEADER + SECTION_CRC)
        .then(|| u16::from_be_bytes([section[8] & 0x1F, section[9]]))
}

fn private_audio_descriptor(mut descriptors: &[u8]) -> Option<StreamKind> {
    while let Some((&tag, rest)) = descriptors.split_first() {
        let (&length, rest) = rest.split_first()?;
        let body = rest.get(..usize::from(length))?;
        match tag {
            0x6a => return Some(StreamKind::Ac3Audio),
            0x7a => return Some(StreamKind::Eac3Audio),
            5 if body.starts_with(b"AC-3") => return Some(StreamKind::Ac3Audio),
            5 if body.starts_with(b"EAC3") => return Some(StreamKind::Eac3Audio),
            _ => {}
        }
        descriptors = &rest[usize::from(length)..];
    }
    None
}

/// The three bytes of an ISO 639 language descriptor's first code.
fn language_descriptor(descriptors: &[u8]) -> Option<&[u8]> {
    let mut at = 0;
    while at + 2 <= descriptors.len() {
        let length = usize::from(descriptors[at + 1]);
        let body = descriptors.get(at + 2..at + 2 + length)?;
        if descriptors[at] == 0x0A && body.len() >= 3 {
            return Some(&body[..3]);
        }
        at += 2 + length;
    }
    None
}

/// The provider and service name bytes of a service descriptor.
fn service_descriptor(descriptors: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut at = 0;
    while at + 2 <= descriptors.len() {
        let length = usize::from(descriptors[at + 1]);
        let body = descriptors.get(at + 2..at + 2 + length)?;
        if descriptors[at] == 0x48 && body.len() >= 2 {
            let provider_len = usize::from(body[1]);
            let provider = body.get(2..2 + provider_len)?;
            let name_len = usize::from(*body.get(2 + provider_len)?);
            let name = body.get(3 + provider_len..3 + provider_len + name_len)?;
            return Some((provider, name));
        }
        at += 2 + length;
    }
    None
}

pub struct TsWriter {
    counters: BTreeMap<u16, u8>,
}

impl TsWriter {
    #[must_use]
    pub fn new() -> Self {
        Self {
            counters: BTreeMap::new(),
        }
    }

    pub fn section(&mut self, pid: u16, section: &[u8], out: &mut Vec<[u8; PACKET]>) {
        let mut body = vec![0u8];
        body.extend_from_slice(section);
        body.extend_from_slice(&crc32_mpeg(section).to_be_bytes());
        self.payload(pid, &body, out);
    }

    pub fn pes(
        &mut self,
        pid: u16,
        stream_id: u8,
        pts: u64,
        payload: &[u8],
        out: &mut Vec<[u8; PACKET]>,
    ) {
        let mut unit = vec![0x00, 0x00, 0x01, stream_id, 0, 0, 0x80, 0x80, 5];
        unit.push(0x21 | (pts >> 29) as u8 & 0x0E);
        unit.extend_from_slice(&(((pts >> 15) as u16 & 0x7FFF) << 1 | 1).to_be_bytes());
        unit.extend_from_slice(&((pts as u16 & 0x7FFF) << 1 | 1).to_be_bytes());
        unit.extend_from_slice(payload);
        let length = u16::try_from(unit.len() - 6).unwrap_or(0);
        unit[4..6].copy_from_slice(&length.to_be_bytes());
        self.payload(pid, &unit, out);
    }

    /// An adaptation-only packet carrying the programme clock, `base` on the 90 kHz clock.
    /// It carries no payload, so the continuity counter stays where it is.
    pub fn pcr(&mut self, pid: u16, base: u64, out: &mut Vec<[u8; PACKET]>) {
        let mut packet = [0xFFu8; PACKET];
        packet[0] = SYNC;
        packet[1] = (pid >> 8) as u8 & 0x1F;
        packet[2] = pid as u8;
        let previous = self
            .counters
            .get(&pid)
            .copied()
            .unwrap_or(0)
            .wrapping_sub(1);
        packet[3] = 0x20 | previous & 0x0F;
        packet[4] = (PACKET - 5) as u8;
        packet[5] = PCR_FLAG;
        let base = base & ((1 << 33) - 1);
        packet[6..10].copy_from_slice(&((base >> 1) as u32).to_be_bytes());
        packet[10] = ((base & 1) as u8) << 7 | 0x7E;
        packet[11] = 0;
        out.push(packet);
    }

    fn payload(&mut self, pid: u16, body: &[u8], out: &mut Vec<[u8; PACKET]>) {
        let mut at = 0usize;
        let mut start = true;
        while at < body.len() {
            let counter = self.counters.entry(pid).or_default();
            let mut packet = [0xFFu8; PACKET];
            packet[0] = SYNC;
            packet[1] = (pid >> 8) as u8 & 0x1F | if start { 0x40 } else { 0x00 };
            packet[2] = pid as u8;
            packet[3] = 0x10 | *counter;
            *counter = (*counter + 1) & 0x0F;
            let remaining = body.len() - at;
            let take = remaining.min(PACKET - 4);
            let head = if remaining < PACKET - 4 {
                let stuffing = PACKET - 4 - remaining;
                packet[3] |= 0x20;
                packet[4] = (stuffing - 1) as u8;
                if stuffing > 1 {
                    packet[5] = 0x00;
                }
                4 + stuffing
            } else {
                4
            };
            packet[head..head + take].copy_from_slice(&body[at..at + take]);
            at += take;
            start = false;
            out.push(packet);
        }
    }
}

impl Default for TsWriter {
    fn default() -> Self {
        Self::new()
    }
}

#[must_use]
pub fn null_packet() -> [u8; PACKET] {
    let mut packet = [0xFFu8; PACKET];
    packet[0] = SYNC;
    packet[1] = 0x1F;
    packet[2] = 0xFF;
    packet[3] = 0x10;
    packet
}

#[must_use]
pub fn build_section(table: u8, id: u16, version: u8, body: &[u8]) -> Vec<u8> {
    let mut section = vec![table, 0, 0];
    section.extend_from_slice(&id.to_be_bytes());
    section.push(0xC1 | version << 1);
    section.push(0);
    section.push(0);
    section.extend_from_slice(body);
    let length = (section.len() - 3 + SECTION_CRC) as u16;
    section[1] = 0xB0 | (length >> 8) as u8;
    section[2] = length as u8;
    section
}

#[must_use]
pub fn pat() -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&PROGRAM.to_be_bytes());
    body.extend_from_slice(&(0xE000 | PMT_PID).to_be_bytes());
    build_section(PAT_TABLE, 1, 0, &body)
}

#[must_use]
pub fn pmt() -> Vec<u8> {
    pmt_of(
        VIDEO_PID,
        &[
            (0x02, VIDEO_PID, &[]),
            (0x03, AUDIO_PID, &[0x0A, 0x04, b'e', b'n', b'g', 0x00]),
        ],
    )
}

/// The map of programme [`PROGRAM`]: its clock on `pcr_pid`, then each stream as its type,
/// PID and descriptors.
#[must_use]
pub fn pmt_of(pcr_pid: u16, streams: &[(u8, u16, &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&(0xE000 | pcr_pid).to_be_bytes());
    body.extend_from_slice(&0xF000u16.to_be_bytes());
    for (stream_type, pid, descriptors) in streams {
        body.push(*stream_type);
        body.extend_from_slice(&(0xE000 | pid).to_be_bytes());
        body.extend_from_slice(&(0xF000 | descriptors.len() as u16).to_be_bytes());
        body.extend_from_slice(descriptors);
    }
    build_section(PMT_TABLE, PROGRAM, 0, &body)
}

#[must_use]
pub fn sdt(provider: &str, name: &str) -> Vec<u8> {
    sdt_of(provider.as_bytes(), name.as_bytes())
}

fn sdt_of(provider: &[u8], name: &[u8]) -> Vec<u8> {
    let mut body = vec![0x00, 0x01, 0xFF];
    body.extend_from_slice(&PROGRAM.to_be_bytes());
    body.push(0x00);
    let descriptor = {
        let mut value = vec![0x48, 0, 0x01];
        value.push(provider.len() as u8);
        value.extend_from_slice(provider);
        value.push(name.len() as u8);
        value.extend_from_slice(name);
        value[1] = (value.len() - 2) as u8;
        value
    };
    body.push(0x80 | (descriptor.len() >> 8) as u8);
    body.push(descriptor.len() as u8);
    body.extend_from_slice(&descriptor);
    let mut section = build_section(SDT_TABLE, 1, 0, &body);
    section[1] |= DVB_PRIVATE;
    section
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_crc(section: &[u8]) -> Vec<u8> {
        let mut checked = section.to_vec();
        checked.extend_from_slice(&crc32_mpeg(section).to_be_bytes());
        checked
    }

    fn numbered(section: &[u8], number: u8, last: u8) -> Vec<u8> {
        let mut part = section.to_vec();
        part[SECTION_NUMBER] = number;
        part[LAST_SECTION_NUMBER] = last;
        part
    }

    fn versioned(section: &[u8], version: u8) -> Vec<u8> {
        let mut next = section.to_vec();
        next[SECTION_VERSION] = 0xC1 | version << 1;
        next
    }

    fn announced(section: &[u8]) -> Vec<u8> {
        let mut next = section.to_vec();
        next[SECTION_VERSION] &= 0xFE;
        next
    }

    fn pat_for(program: u16, pmt_pid: u16) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&program.to_be_bytes());
        body.extend_from_slice(&(0xE000 | pmt_pid).to_be_bytes());
        build_section(PAT_TABLE, 1, 0, &body)
    }

    fn pmt_for(stream_type: u8, pid: u16) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&(0xE000 | VIDEO_PID).to_be_bytes());
        body.extend_from_slice(&0xF000u16.to_be_bytes());
        body.push(stream_type);
        body.extend_from_slice(&(0xE000 | pid).to_be_bytes());
        body.extend_from_slice(&0xF000u16.to_be_bytes());
        build_section(PMT_TABLE, PROGRAM, 0, &body)
    }

    fn feed(demux: &mut TsDemux, writer: &mut TsWriter, pid: u16, section: &[u8]) {
        let mut packets = Vec::new();
        let mut units = Vec::new();
        writer.section(pid, section, &mut packets);
        for packet in &packets {
            demux.push(packet, &mut units);
        }
    }

    fn numbers(demux: &TsDemux) -> Vec<u16> {
        demux.programs.iter().map(|p| p.number).collect()
    }

    #[test]
    fn a_multi_section_program_table_waits_for_every_section() {
        let mut demux = TsDemux::new();
        let mut writer = TsWriter::new();
        let first = numbered(&pat_for(1, PMT_PID), 0, 1);
        let second = numbered(&pat_for(2, 0x0200), 1, 1);
        feed(&mut demux, &mut writer, PAT_PID, &first);
        assert!(numbers(&demux).is_empty());
        feed(&mut demux, &mut writer, PAT_PID, &second);
        assert_eq!(numbers(&demux), [1, 2]);
        for _ in 0..3 {
            feed(&mut demux, &mut writer, PAT_PID, &first);
            assert_eq!(numbers(&demux), [1, 2]);
        }
    }

    #[test]
    fn a_table_announced_for_later_is_not_applied_until_it_is_current() {
        let mut demux = TsDemux::new();
        let mut writer = TsWriter::new();
        feed(&mut demux, &mut writer, PAT_PID, &pat_for(1, PMT_PID));
        assert_eq!(numbers(&demux), [1]);
        let next = announced(&versioned(&pat_for(2, 0x0200), 1));
        feed(&mut demux, &mut writer, PAT_PID, &next);
        assert_eq!(numbers(&demux), [1]);
        feed(
            &mut demux,
            &mut writer,
            PAT_PID,
            &versioned(&pat_for(2, 0x0200), 1),
        );
        assert_eq!(numbers(&demux), [2]);
    }

    #[test]
    fn a_new_table_version_discards_the_sections_of_the_old_one() {
        let mut demux = TsDemux::new();
        let mut writer = TsWriter::new();
        let stale = numbered(&pat_for(1, PMT_PID), 0, 1);
        let fresh = numbered(&versioned(&pat_for(2, 0x0200), 1), 1, 1);
        feed(&mut demux, &mut writer, PAT_PID, &stale);
        feed(&mut demux, &mut writer, PAT_PID, &fresh);
        assert!(numbers(&demux).is_empty());
        let rest = numbered(&versioned(&pat_for(3, 0x0300), 1), 0, 1);
        feed(&mut demux, &mut writer, PAT_PID, &rest);
        assert_eq!(numbers(&demux), [2, 3]);
    }

    #[test]
    fn a_multi_section_map_table_keeps_the_streams_of_every_section() {
        let mut demux = TsDemux::new();
        let mut writer = TsWriter::new();
        feed(&mut demux, &mut writer, PAT_PID, &pat());
        feed(
            &mut demux,
            &mut writer,
            PMT_PID,
            &numbered(&pmt_for(0x02, VIDEO_PID), 0, 1),
        );
        feed(
            &mut demux,
            &mut writer,
            PMT_PID,
            &numbered(&pmt_for(0x03, AUDIO_PID), 1, 1),
        );
        let program = demux.program().expect("a program");
        assert_eq!(program.pcr_pid, VIDEO_PID);
        assert_eq!(program.streams.len(), 2);
        assert_eq!(program.streams[0].pid, VIDEO_PID);
        assert_eq!(program.streams[1].pid, AUDIO_PID);
    }

    #[test]
    fn the_writer_appends_the_section_crc() {
        let mut writer = TsWriter::new();
        let mut packets = Vec::new();
        let section = pat();
        writer.section(PAT_PID, &section, &mut packets);
        let carried = &packets[0][PACKET - section.len() - SECTION_CRC..];
        assert_eq!(carried, with_crc(&section));
        assert_eq!(crc32_mpeg(carried), 0);
    }

    fn multiplex(video: &[u8], audio: &[u8]) -> Vec<[u8; PACKET]> {
        let mut writer = TsWriter::new();
        let mut packets = Vec::new();
        writer.section(PAT_PID, &pat(), &mut packets);
        writer.section(PMT_PID, &pmt(), &mut packets);
        writer.section(SDT_PID, &sdt("BBC", "One"), &mut packets);
        writer.pes(VIDEO_PID, 0xE0, 90_000, video, &mut packets);
        writer.pes(AUDIO_PID, 0xC0, 90_000, audio, &mut packets);
        writer.section(PAT_PID, &pat(), &mut packets);
        writer.section(PMT_PID, &pmt(), &mut packets);
        writer.pes(VIDEO_PID, 0xE0, 93_600, video, &mut packets);
        writer.pes(VIDEO_PID, 0xE0, 97_200, video, &mut packets);
        packets.push(null_packet());
        packets
    }

    #[test]
    fn a_demux_holding_room_reads_a_multiplex_in_it_time_after_time() {
        let packets = multiplex(&[42; 1000], b"audio");
        let mut plain = Vec::new();
        let mut reference = TsDemux::new();
        for packet in &packets {
            reference.push(packet, &mut plain);
        }
        let mut demux = TsDemux::holding();
        let mut units = Vec::with_capacity(plain.len());
        for _ in 0..3 {
            for packet in &packets {
                demux.push(packet, &mut units);
            }
            assert_eq!(units, plain);
            assert_eq!(demux.program(), reference.program());
            assert!(units.iter().all(|unit| unit.payload.capacity() == PES_ROOM));
            demux.recycle(&mut units);
            demux.reset();
            assert_eq!(demux.buffers.len(), PES_BUFFERS);
            assert!(demux.buffers.iter().all(|held| held.capacity() == PES_ROOM));
            assert_eq!(demux.names.len(), 2 * PROGRAMS);
            assert_eq!(demux.languages.len(), PROGRAMS * STREAMS);
            assert_eq!(demux.idle_programs.len(), PROGRAMS);
        }
    }

    #[test]
    fn programmes_past_the_room_held_are_counted_dropped() {
        let mut body = Vec::new();
        for number in 1..=PROGRAMS as u16 + 3 {
            body.extend_from_slice(&number.to_be_bytes());
            body.extend_from_slice(&(0xE000 | (PMT_PID + number)).to_be_bytes());
        }
        let mut demux = TsDemux::holding();
        feed(
            &mut demux,
            &mut TsWriter::new(),
            PAT_PID,
            &build_section(PAT_TABLE, 1, 0, &body),
        );
        assert_eq!(numbers(&demux), (1..=PROGRAMS as u16).collect::<Vec<_>>());
        assert_eq!(demux.dropped, 3);
    }

    #[test]
    fn a_map_listing_more_streams_than_the_room_held_counts_the_rest_dropped() {
        let listed: Vec<(u8, u16, &[u8])> = (0..STREAMS as u16 + 2)
            .map(|index| (0x03, AUDIO_PID + index, [].as_slice()))
            .collect();
        let mut demux = TsDemux::holding();
        let mut writer = TsWriter::new();
        feed(&mut demux, &mut writer, PAT_PID, &pat());
        feed(
            &mut demux,
            &mut writer,
            PMT_PID,
            &pmt_of(VIDEO_PID, &listed),
        );
        let program = demux.program().expect("a programme");
        assert_eq!(program.streams.len(), STREAMS);
        assert_eq!(demux.dropped, 2);
    }

    #[test]
    fn duplicates_do_not_repeat_payload_or_trigger_continuity_errors() {
        let mut demux = TsDemux::new();
        let mut units = Vec::new();
        for packet in multiplex(&[42; 1000], b"audio") {
            demux.push(&packet, &mut units);
            demux.push(&packet, &mut units);
        }
        assert_eq!(demux.discontinuities, 0);
        assert_eq!(demux.dropped, 0);
        assert_eq!(units.len(), 4);
        assert_eq!(units[0].payload, [42; 1000]);
    }

    #[test]
    fn transport_errors_drop_partial_pes_and_recover_at_a_new_start() {
        let mut packets = multiplex(&[42; 1000], b"audio");
        packets[4][1] |= 0x80;
        let mut demux = TsDemux::new();
        let mut units = Vec::new();
        for packet in &packets {
            demux.push(packet, &mut units);
        }
        assert_eq!(demux.dropped, 1);
        assert_eq!(units.len(), 3);
        assert_eq!(units[0].payload, b"audio");
        assert_eq!(units[1].pts, Some(93600));
    }

    #[test]
    fn adaptation_discontinuity_resets_continuity() {
        let mut demux = TsDemux::new();
        let mut units = Vec::new();
        for packet in multiplex(b"video", b"audio") {
            demux.push(&packet, &mut units);
        }
        let mut packet = [0xff; PACKET];
        packet[..6].copy_from_slice(&[
            SYNC,
            (VIDEO_PID >> 8) as u8,
            VIDEO_PID as u8,
            0x29,
            183,
            0x80,
        ]);
        demux.push(&packet, &mut units);
        assert!(demux.continuity.iter().all(|last| last.pid != VIDEO_PID));
        packet[3] = 0x10;
        packet[1] |= 0x40;
        packet[4..18].copy_from_slice(&[0, 0, 1, 0xe0, 0, 8, 0x80, 0x80, 5, 0x21, 0, 1, 0, 1]);
        demux.push(&packet, &mut units);
        assert_eq!(demux.discontinuities, 0);
        assert_eq!(units.last().expect("PES").pts, Some(0));
    }

    #[test]
    fn a_discontinuity_flag_keeps_the_open_unbounded_pes() {
        let unbounded: Vec<u8> = (0..70_000usize).map(|value| value as u8).collect();
        let mut writer = TsWriter::new();
        let mut packets = Vec::new();
        writer.section(PAT_PID, &pat(), &mut packets);
        writer.section(PMT_PID, &pmt(), &mut packets);
        writer.pes(VIDEO_PID, 0xE0, 90_000, &unbounded, &mut packets);
        writer.pes(VIDEO_PID, 0xE0, 93_600, &[9; 100], &mut packets);
        let flagged = packets.last_mut().expect("the second PES");
        assert_eq!(flagged[3] & 0x20, 0x20, "the short PES carries stuffing");
        flagged[5] = 0x80;
        flagged[3] = flagged[3] & 0xF0 | (flagged[3] + 5) & 0x0F;
        let mut demux = TsDemux::new();
        let mut units = Vec::new();
        for packet in &packets {
            demux.push(packet, &mut units);
        }
        assert_eq!(demux.dropped, 0);
        assert_eq!(demux.discontinuities, 0);
        assert_eq!(units.len(), 2);
        assert!(units[0].payload == unbounded);
        assert_eq!(units[1].payload, [9; 100]);
    }

    #[test]
    fn programmes_sharing_a_map_pid_each_get_their_own_streams() {
        let mut body = Vec::new();
        for number in [1u16, 2] {
            body.extend_from_slice(&number.to_be_bytes());
            body.extend_from_slice(&(0xE000 | PMT_PID).to_be_bytes());
        }
        let mut second = pmt_for(0x03, AUDIO_PID);
        second[3..5].copy_from_slice(&2u16.to_be_bytes());
        let mut demux = TsDemux::new();
        let mut writer = TsWriter::new();
        feed(
            &mut demux,
            &mut writer,
            PAT_PID,
            &build_section(PAT_TABLE, 1, 0, &body),
        );
        feed(&mut demux, &mut writer, PMT_PID, &pmt_for(0x02, VIDEO_PID));
        feed(&mut demux, &mut writer, PMT_PID, &second);
        let streams = |number: u16| -> Vec<u16> {
            demux.programs[demux.listed(number).expect("a listed programme")]
                .streams
                .iter()
                .map(|stream| stream.pid)
                .collect()
        };
        assert_eq!(streams(1), [VIDEO_PID]);
        assert_eq!(streams(2), [AUDIO_PID]);
    }

    #[test]
    fn pts_flags_markers_and_dts_lengths_are_validated() {
        let valid = [0, 0, 1, 0xe0, 0, 8, 0x80, 0x80, 5, 0x21, 0, 1, 0, 1];
        assert_eq!(parse_pes(&valid).expect("PTS").pts, Some(0));
        for index in [9, 11, 13] {
            let mut bad = valid;
            bad[index] &= 0xfe;
            assert!(parse_pes(&bad).is_none());
        }
        for flags in [0x40, 0xc0] {
            let mut bad = valid;
            bad[7] = flags;
            assert!(parse_pes(&bad).is_none());
        }
    }

    #[test]
    fn a_unit_that_decodes_before_it_shows_carries_its_dts() {
        let both = [
            0, 0, 1, 0xe0, 0, 13, 0x80, 0xc0, 10, 0x31, 0, 1, 0x1c, 0x21, 0x11, 0, 1, 0x0e, 0x11,
        ];
        let head = parse_pes(&both).expect("PTS and DTS");
        assert_eq!((head.pts, head.dts), (Some(3600), Some(1800)));
        let only = [0, 0, 1, 0xe0, 0, 8, 0x80, 0x80, 5, 0x21, 0, 1, 0, 1];
        assert_eq!(parse_pes(&only).expect("PTS").dts, None);
    }

    #[test]
    fn the_mpeg_crc_matches_the_reference_check_value() {
        assert_eq!(crc32_mpeg(b"123456789"), 0x0376_E6E7);
        assert_eq!(crc32_mpeg(&with_crc(&pat())), 0);
    }

    #[test]
    fn private_audio_requires_a_codec_descriptor() {
        assert_eq!(StreamKind::from_type(0x06), StreamKind::Other(6));
        assert_eq!(private_audio_descriptor(&[0x59, 2, 0, 0]), None);
        assert_eq!(
            private_audio_descriptor(&[0x6a, 1, 0]),
            Some(StreamKind::Ac3Audio)
        );
        assert_eq!(
            private_audio_descriptor(&[0x7a, 1, 0]),
            Some(StreamKind::Eac3Audio)
        );
        assert_eq!(
            private_audio_descriptor(&[5, 4, b'A', b'C', b'-', b'3']),
            Some(StreamKind::Ac3Audio)
        );
        assert_eq!(private_audio_descriptor(&[5, 4, b'A']), None);
        assert_eq!(StreamKind::from_type(0x11), StreamKind::LatmAudio);
    }

    #[test]
    fn a_pointer_field_finishes_the_previous_section_before_starting_another() {
        let mut buffer = SectionBuffer::default();
        let mut sections = Found::default();
        let section = with_crc(&pat());
        let mut first = vec![0];
        first.extend_from_slice(&section[..10]);
        buffer.push(&first, true, &mut sections);
        let mut second = vec![(section.len() - 10) as u8];
        second.extend_from_slice(&section[10..]);
        second.extend_from_slice(&section);
        buffer.push(&second, true, &mut sections);
        assert_eq!(
            sections.iter().collect::<Vec<_>>(),
            [section.as_slice(), section.as_slice()]
        );
    }

    #[test]
    fn a_short_crc_valid_pat_and_a_truncated_pes_do_not_escape_validation() {
        let mut demux = TsDemux::default();
        demux.apply_section(PAT_PID, &with_crc(&[0, 0, 0]));
        assert!(demux.programs.is_empty());
        assert!(parse_pes(&[0, 0, 1, 0xe0, 1, 0, 0x80, 0, 0]).is_none());
    }

    #[test]
    fn the_program_table_names_its_streams() {
        let mut demux = TsDemux::new();
        let mut units = Vec::new();
        for packet in multiplex(b"video", b"audio") {
            demux.push(&packet, &mut units);
        }
        let program = demux.program().expect("a program must be discovered");
        assert_eq!(program.number, PROGRAM);
        assert_eq!(program.pcr_pid, VIDEO_PID);
        assert_eq!(program.streams.len(), 2);
        assert_eq!(program.streams[0].kind, StreamKind::Mpeg2Video);
        assert_eq!(program.streams[1].kind, StreamKind::Mpeg1Audio);
        assert_eq!(program.streams[1].language.as_deref(), Some("eng"));
    }

    #[test]
    fn the_service_description_names_the_programme() {
        let mut demux = TsDemux::new();
        let mut units = Vec::new();
        for packet in multiplex(b"video", b"audio") {
            demux.push(&packet, &mut units);
        }
        let program = demux.program().expect("a program must be discovered");
        assert_eq!(program.name.as_deref(), Some("One"));
        assert_eq!(program.provider.as_deref(), Some("BBC"));
    }

    #[test]
    fn service_names_are_read_in_the_table_they_select() {
        let mut demux = TsDemux::new();
        demux.apply_section(PAT_PID, &with_crc(&pat()));
        demux.apply_section(SDT_PID, &with_crc(&sdt_of(b"\xC8Osterreich", b"\x01\xBF")));
        let program = demux.programs().next().expect("a listed programme");
        assert_eq!(program.provider.as_deref(), Some("Österreich"));
        assert_eq!(program.name.as_deref(), Some("П"));
    }

    #[test]
    fn packetized_elementary_streams_come_back_whole() {
        let video: Vec<u8> = (0..2_000u16).map(|value| value as u8).collect();
        let mut demux = TsDemux::new();
        let mut units = Vec::new();
        for packet in multiplex(&video, b"audio") {
            demux.push(&packet, &mut units);
        }
        let frames: Vec<&PesUnit> = units.iter().filter(|unit| unit.pid == VIDEO_PID).collect();
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].payload.len(), video.len());
        assert!(frames[0].payload == video);
        assert_eq!(frames[0].stream_id, 0xE0);
        assert_eq!(frames[0].pts, Some(90_000));
        assert_eq!(frames[1].pts, Some(93_600));
        assert_eq!(frames[2].pts, Some(97_200));
    }

    #[test]
    fn video_pes_larger_than_the_length_field_survives_until_the_next_start() {
        let video: Vec<u8> = (0..90_000usize).map(|value| (value / 23) as u8).collect();
        let mut demux = TsDemux::new();
        let mut units = Vec::new();
        for packet in multiplex(&video, b"audio") {
            demux.push(&packet, &mut units);
        }
        let frames: Vec<_> = units.iter().filter(|unit| unit.pid == VIDEO_PID).collect();
        assert_eq!(frames.len(), 2);
        assert!(frames.iter().all(|frame| frame.payload == video));
        assert_eq!(demux.dropped, 0);
    }

    #[test]
    fn a_section_with_a_broken_crc_is_dropped() {
        let mut writer = TsWriter::new();
        let mut packets = Vec::new();
        writer.section(PAT_PID, &pat(), &mut packets);
        let crc_end = PACKET - 1;
        packets[0][crc_end] ^= 0x01;
        let mut demux = TsDemux::new();
        let mut units = Vec::new();
        for packet in packets {
            demux.push(&packet, &mut units);
        }
        assert!(demux.program().is_none());
    }

    #[test]
    fn a_gap_in_the_continuity_counter_is_counted() {
        let long: Vec<u8> = (0..600u16).map(|value| value as u8).collect();
        let mut packets = multiplex(&long, b"audio");
        let dropped = packets
            .iter()
            .position(|packet| {
                u16::from_be_bytes([packet[1] & 0x1F, packet[2]]) == VIDEO_PID
                    && packet[1] & 0x40 == 0
            })
            .expect("a continuation packet must exist");
        packets.remove(dropped);
        let mut demux = TsDemux::new();
        let mut units = Vec::new();
        for packet in packets {
            demux.push(&packet, &mut units);
        }
        assert_eq!(demux.discontinuities, 1);
    }

    #[test]
    fn clock_packets_carry_the_pcr_and_keep_the_stream_continuous() {
        let mut writer = TsWriter::new();
        let mut packets = Vec::new();
        writer.pcr(VIDEO_PID, 0x1_2345_6789, &mut packets);
        writer.section(PAT_PID, &pat(), &mut packets);
        writer.section(
            PMT_PID,
            &pmt_of(VIDEO_PID, &[(0x1B, VIDEO_PID, &[])]),
            &mut packets,
        );
        writer.pes(VIDEO_PID, 0xE0, 90_000, &[7; 400], &mut packets);
        writer.pcr(VIDEO_PID, 90_000, &mut packets);
        writer.pes(VIDEO_PID, 0xE0, 93_600, &[8; 400], &mut packets);
        let clock = packets[0];
        assert_eq!(clock[3] & 0x30, 0x20);
        let base = u64::from(u32::from_be_bytes([clock[6], clock[7], clock[8], clock[9]])) << 1
            | u64::from(clock[10] >> 7);
        assert_eq!(base, 0x1_2345_6789);
        let mut demux = TsDemux::new();
        let mut units = Vec::new();
        for packet in &packets {
            demux.push(packet, &mut units);
        }
        assert_eq!(demux.discontinuities, 0);
        let program = demux.program().expect("a program");
        assert_eq!(program.streams[0].kind, StreamKind::H264Video);
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].payload, [7; 400]);
        assert_eq!(units[1].payload, [8; 400]);
    }

    #[test]
    fn null_packets_are_ignored() {
        let mut demux = TsDemux::new();
        let mut units = Vec::new();
        demux.push(&null_packet(), &mut units);
        assert_eq!(demux.packets, 0);
        assert!(units.is_empty());
    }

    /// A terrestrial virtual channel table naming programme [`PROGRAM`] `name` on `major.minor`.
    fn tvct(name: &str, major: u16, minor: u16) -> Vec<u8> {
        let mut body = vec![0x00, 0x01];
        let mut short = [0u8; SHORT_NAME];
        for (slot, unit) in short
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(name.encode_utf16())
        {
            *slot = unit.to_be_bytes();
        }
        body.extend_from_slice(&short);
        let numbers = 0xF0_0000 | u32::from(major) << 10 | u32::from(minor);
        body.extend_from_slice(&numbers.to_be_bytes()[1..]);
        body.extend_from_slice(&[0x04, 0, 0, 0, 0, 0x00, 0x01]);
        body.extend_from_slice(&PROGRAM.to_be_bytes());
        body.extend_from_slice(&[0x0D, 0xC2, 0x00, 0x01, 0xFC, 0x00, 0xFC, 0x00]);
        build_section(TVCT_TABLE, 1, 0, &body)
    }

    #[test]
    fn psip_names_and_numbers_the_wcvb_programme() {
        let excerpt = include_bytes!("../../../fixtures/atsc/wcvb_psip.ts");
        let mut demux = TsDemux::new();
        let mut units = Vec::new();
        for packet in excerpt.as_chunks::<PACKET>().0 {
            demux.push(packet, &mut units);
        }
        let program = demux.program().expect("a programme");
        assert_eq!(program.number, 3);
        assert_eq!(program.name.as_deref(), Some("WCVB-TV"));
        assert_eq!(program.channel, Some(VirtualChannel { major: 5, minor: 1 }));
        assert_eq!(program.streams[0].kind, StreamKind::Mpeg2Video);
        assert_eq!(program.streams[1].kind, StreamKind::Ac3Audio);
    }

    #[test]
    fn an_sdt_name_outranks_the_psip_short_name() {
        for sdt_first in [true, false] {
            let mut writer = TsWriter::new();
            let mut packets = Vec::new();
            writer.section(PAT_PID, &pat(), &mut packets);
            if sdt_first {
                writer.section(SDT_PID, &sdt("BBC", "One"), &mut packets);
            }
            writer.section(PSIP_PID, &tvct("KABC", 7, 2), &mut packets);
            if !sdt_first {
                writer.section(SDT_PID, &sdt("BBC", "One"), &mut packets);
            }
            let mut demux = TsDemux::new();
            let mut units = Vec::new();
            for packet in &packets {
                demux.push(packet, &mut units);
            }
            let program = demux.programs().next().expect("a programme");
            assert_eq!(program.name.as_deref(), Some("One"));
            assert_eq!(program.channel, Some(VirtualChannel { major: 7, minor: 2 }));
        }
    }

    #[test]
    fn a_psip_short_name_stands_without_an_sdt() {
        let mut writer = TsWriter::new();
        let mut packets = Vec::new();
        writer.section(PAT_PID, &pat(), &mut packets);
        writer.section(PSIP_PID, &tvct("KÖLN", 1003, 1023), &mut packets);
        let mut demux = TsDemux::new();
        let mut units = Vec::new();
        for packet in &packets {
            demux.push(packet, &mut units);
        }
        let program = demux.programs().next().expect("a programme");
        assert_eq!(program.name.as_deref(), Some("KÖLN"));
        assert_eq!(
            program.channel,
            Some(VirtualChannel {
                major: 1003,
                minor: 1023
            })
        );
        assert_eq!(program.provider, None);
    }
}
