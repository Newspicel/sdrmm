use std::collections::{BTreeMap, BTreeSet};

use sdrmm_dsp::crc32_mpeg;

use crate::dvb::{PACKET, SYNC};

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
const MAX_SECTION: usize = 1_024;
const SECTION_HEADER: usize = 8;
const SECTION_CRC: usize = 4;
const SECTION_VERSION: usize = 5;
const SECTION_NUMBER: usize = 6;
const LAST_SECTION_NUMBER: usize = 7;
const MAP_HEADER: usize = 12;
const DVB_PRIVATE: u8 = 0x40;
const MAX_PES: usize = 8 << 20;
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Program {
    pub number: u16,
    pub pmt_pid: u16,
    pub pcr_pid: u16,
    pub name: Option<String>,
    pub provider: Option<String>,
    pub streams: Vec<ElementaryStream>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PesUnit {
    pub pid: u16,
    pub stream_id: u8,
    pub pts: Option<u64>,
    pub payload: Vec<u8>,
}

#[derive(Default)]
struct SectionBuffer {
    data: Vec<u8>,
    want: usize,
}

impl SectionBuffer {
    fn push(&mut self, payload: &[u8], start: bool, out: &mut Vec<Vec<u8>>) {
        let mut body = payload;
        if start {
            let Some((&pointer, rest)) = body.split_first() else {
                return;
            };
            if usize::from(pointer) > rest.len() {
                return;
            }
            if pointer > 0 && !self.data.is_empty() {
                self.push(&rest[..usize::from(pointer)], false, out);
            }
            self.data.clear();
            self.want = 0;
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
                    self.data.clear();
                    self.want = 0;
                    return;
                }
            }
            if self.data.len() < self.want {
                return;
            }
            let section: Vec<u8> = self.data.drain(..self.want).collect();
            self.want = 0;
            if section_is_valid(&section) {
                out.push(section);
            }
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

#[derive(Default)]
struct TableAssembly {
    version: Option<u8>,
    last: u8,
    sections: BTreeMap<u8, Vec<u8>>,
    published: bool,
}

impl TableAssembly {
    fn absorb(&mut self, section: &[u8]) -> bool {
        if section.len() < SECTION_HEADER + SECTION_CRC || section[SECTION_VERSION] & 1 == 0 {
            return false;
        }
        let version = section[SECTION_VERSION] >> 1 & 0x1F;
        let last = section[LAST_SECTION_NUMBER];
        if self.version != Some(version) || self.last != last {
            self.version = Some(version);
            self.last = last;
            self.sections.clear();
            self.published = false;
        }
        if self.published || section[SECTION_NUMBER] > last {
            return false;
        }
        self.sections
            .insert(section[SECTION_NUMBER], section.to_vec());
        self.published = self.sections.len() == usize::from(last) + 1;
        self.published
    }
}

#[derive(Default)]
struct PesBuffer {
    data: Vec<u8>,
    active: bool,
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

fn parse_pes(pid: u16, data: &[u8]) -> Option<PesUnit> {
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
    let pts = match data[7] >> 6 {
        0 => None,
        flags @ (2 | 3) if header_len >= if flags == 3 { 10 } else { 5 } => {
            if data[9] >> 4 != flags {
                return None;
            }
            if flags == 3 && (data[14] >> 4 != 1 || read_timestamp(&data[14..19]).is_none()) {
                return None;
            }
            Some(read_timestamp(&data[9..14])?)
        }
        _ => return None,
    };
    Some(PesUnit {
        pid,
        stream_id,
        pts,
        payload: data[start..end].to_vec(),
    })
}

fn text(bytes: &[u8]) -> String {
    bytes
        .iter()
        .filter(|&&byte| byte >= 0x20 && byte != 0x7F)
        .map(|&byte| char::from(byte))
        .collect::<String>()
        .trim()
        .to_owned()
}

#[derive(Default)]
pub struct TsDemux {
    sections: BTreeMap<u16, SectionBuffer>,
    tables: BTreeMap<(u16, u8, u16), TableAssembly>,
    pes: BTreeMap<u16, PesBuffer>,
    programs: BTreeMap<u16, Program>,
    pmt_pids: BTreeSet<u16>,
    selected: Option<u16>,
    continuity: BTreeMap<u16, (u8, [u8; PACKET])>,
    pub dropped: u32,
    pub scrambled: u32,
    pub discontinuities: u32,
    pub packets: u64,
    scratch: Vec<Vec<u8>>,
}

impl TsDemux {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn programs(&self) -> impl Iterator<Item = &Program> {
        self.programs.values()
    }

    pub fn select(&mut self, program: Option<u16>) {
        if self.selected != program {
            self.selected = program;
            self.pes.clear();
            self.scrambled = 0;
        }
    }

    #[must_use]
    pub fn program(&self) -> Option<&Program> {
        match self.selected {
            Some(number) => self.programs.get(&number),
            None => self.programs.values().find(|program| {
                program
                    .streams
                    .iter()
                    .any(|stream| stream.kind.is_video() || stream.kind.is_audio())
            }),
        }
    }

    pub fn reset(&mut self) {
        self.sections.clear();
        self.tables.clear();
        self.pes.clear();
        self.programs.clear();
        self.pmt_pids.clear();
        self.continuity.clear();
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
                self.continuity.remove(&pid);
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
        let counter = packet[3] & 15;
        if let Some((previous, old)) = self.continuity.insert(pid, (counter, *packet)) {
            if previous == counter && old == *packet {
                return;
            }
            if (previous + 1) & 15 != counter {
                self.discontinuities = self.discontinuities.saturating_add(1);
                self.pes.remove(&pid);
                self.sections.remove(&pid);
            }
        }
        let start = packet[1] & 0x40 != 0;
        if self.is_section_pid(pid) {
            self.push_section(pid, &packet[offset..], start);
        } else if self.is_selected_stream(pid) {
            self.push_pes(pid, &packet[offset..], start, units);
        }
    }

    fn drop_pid(&mut self, pid: u16) {
        self.dropped = self.dropped.saturating_add(1);
        self.pes.remove(&pid);
        self.sections.remove(&pid);
        self.continuity.remove(&pid);
    }

    fn is_section_pid(&self, pid: u16) -> bool {
        pid == PAT_PID || pid == SDT_PID || self.pmt_pids.contains(&pid)
    }

    fn is_selected_stream(&self, pid: u16) -> bool {
        self.program()
            .is_some_and(|program| program.streams.iter().any(|stream| stream.pid == pid))
    }

    fn push_section(&mut self, pid: u16, payload: &[u8], start: bool) {
        let mut sections = std::mem::take(&mut self.scratch);
        sections.clear();
        self.sections
            .entry(pid)
            .or_default()
            .push(payload, start, &mut sections);
        for section in &sections {
            self.apply_section(pid, section);
        }
        self.scratch = sections;
    }

    fn apply_section(&mut self, pid: u16, section: &[u8]) {
        match (pid, section[0]) {
            (PAT_PID, PAT_TABLE) | (_, PMT_TABLE) => self.assemble(pid, section),
            (SDT_PID, SDT_TABLE) => self.apply_sdt(section),
            _ => {}
        }
    }

    /// Assembles a table per PID, table and, for a map, programme, since programmes may share
    /// one map PID.
    fn assemble(&mut self, pid: u16, section: &[u8]) {
        let number = if section[0] == PMT_TABLE {
            u16::from_be_bytes([section[3], section[4]])
        } else {
            0
        };
        let assembly = self.tables.entry((pid, section[0], number)).or_default();
        if !assembly.absorb(section) {
            return;
        }
        let table = std::mem::take(&mut assembly.sections);
        if section[0] == PAT_TABLE {
            self.apply_pat(&table);
        } else {
            self.apply_pmt(pid, number, &table);
        }
    }

    fn apply_pat(&mut self, table: &BTreeMap<u8, Vec<u8>>) {
        self.pmt_pids.clear();
        let mut listed = BTreeSet::new();
        for section in table.values() {
            let body = &section[SECTION_HEADER..section.len() - SECTION_CRC];
            for entry in body.as_chunks::<4>().0 {
                let number = u16::from_be_bytes([entry[0], entry[1]]);
                let pmt_pid = u16::from_be_bytes([entry[2] & 0x1F, entry[3]]);
                if number == 0 {
                    continue;
                }
                self.pmt_pids.insert(pmt_pid);
                listed.insert(number);
                let program = self.programs.entry(number).or_default();
                program.number = number;
                program.pmt_pid = pmt_pid;
            }
        }
        self.programs.retain(|number, _| listed.contains(number));
    }

    fn apply_pmt(&mut self, pid: u16, number: u16, table: &BTreeMap<u8, Vec<u8>>) {
        if self
            .programs
            .get(&number)
            .is_none_or(|program| program.pmt_pid != pid)
        {
            return;
        }
        let mut pcr = None;
        let mut streams = Vec::new();
        for section in table.values() {
            pcr = pcr.or_else(|| pcr_pid(section));
            elementary_streams(section, &mut streams);
        }
        let Some(pcr) = pcr else {
            return;
        };
        let program = self.programs.entry(number).or_default();
        program.number = number;
        program.pmt_pid = pid;
        program.pcr_pid = pcr;
        program.streams = streams;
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
                && let Some(program) = self.programs.get_mut(&number)
            {
                program.provider = provider;
                program.name = name;
            }
            at = next;
        }
    }

    fn push_pes(&mut self, pid: u16, payload: &[u8], start: bool, units: &mut Vec<PesUnit>) {
        let buffer = self.pes.entry(pid).or_default();
        if start {
            if buffer.active {
                if let Some(unit) = parse_pes(pid, &buffer.data) {
                    units.push(unit);
                } else {
                    self.dropped = self.dropped.saturating_add(1);
                }
            }
            buffer.data.clear();
            buffer.active = true;
        } else if !buffer.active {
            return;
        }
        if buffer.data.len() + payload.len() > MAX_PES {
            self.dropped = self.dropped.saturating_add(1);
            buffer.data.clear();
            buffer.active = false;
            return;
        }
        buffer.data.extend_from_slice(payload);
        if buffer.data.len() >= 6 {
            let length = usize::from(u16::from_be_bytes([buffer.data[4], buffer.data[5]]));
            if length > 0 && buffer.data.len() >= length + 6 {
                if let Some(unit) = parse_pes(pid, &buffer.data) {
                    units.push(unit);
                } else {
                    self.dropped = self.dropped.saturating_add(1);
                }
                buffer.data.clear();
                buffer.active = false;
            }
        }
    }
}

fn pcr_pid(section: &[u8]) -> Option<u16> {
    (section.len() >= MAP_HEADER + SECTION_CRC)
        .then(|| u16::from_be_bytes([section[8] & 0x1F, section[9]]))
}

fn elementary_streams(section: &[u8], out: &mut Vec<ElementaryStream>) {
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
        if kind == StreamKind::Other(0x06) {
            kind = private_audio_descriptor(&section[at + 5..next]).unwrap_or(kind);
        }
        out.push(ElementaryStream {
            pid,
            kind,
            language: language_descriptor(&section[at + 5..next]),
        });
        at = next;
    }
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

fn language_descriptor(descriptors: &[u8]) -> Option<String> {
    let mut at = 0;
    while at + 2 <= descriptors.len() {
        let length = usize::from(descriptors[at + 1]);
        let body = descriptors.get(at + 2..at + 2 + length)?;
        if descriptors[at] == 0x0A && body.len() >= 3 {
            return Some(text(&body[..3]));
        }
        at += 2 + length;
    }
    None
}

fn service_descriptor(descriptors: &[u8]) -> Option<(Option<String>, Option<String>)> {
    let mut at = 0;
    while at + 2 <= descriptors.len() {
        let length = usize::from(descriptors[at + 1]);
        let body = descriptors.get(at + 2..at + 2 + length)?;
        if descriptors[at] == 0x48 && body.len() >= 2 {
            let provider_len = usize::from(body[1]);
            let provider = body.get(2..2 + provider_len)?;
            let name_len = usize::from(*body.get(2 + provider_len)?);
            let name = body.get(3 + provider_len..3 + provider_len + name_len)?;
            return Some((
                Some(text(provider)).filter(|value| !value.is_empty()),
                Some(text(name)).filter(|value| !value.is_empty()),
            ));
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
    let mut body = vec![0x00, 0x01, 0xFF];
    body.extend_from_slice(&PROGRAM.to_be_bytes());
    body.push(0x00);
    let descriptor = {
        let mut value = vec![0x48, 0, 0x01];
        value.push(provider.len() as u8);
        value.extend_from_slice(provider.as_bytes());
        value.push(name.len() as u8);
        value.extend_from_slice(name.as_bytes());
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
        demux.programs.keys().copied().collect()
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
        assert!(!demux.continuity.contains_key(&VIDEO_PID));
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
            demux.programs[&number]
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
        assert_eq!(parse_pes(1, &valid).expect("PTS").pts, Some(0));
        for index in [9, 11, 13] {
            let mut bad = valid;
            bad[index] &= 0xfe;
            assert!(parse_pes(1, &bad).is_none());
        }
        for flags in [0x40, 0xc0] {
            let mut bad = valid;
            bad[7] = flags;
            assert!(parse_pes(1, &bad).is_none());
        }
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
        let mut sections = Vec::new();
        let section = with_crc(&pat());
        let mut first = vec![0];
        first.extend_from_slice(&section[..10]);
        buffer.push(&first, true, &mut sections);
        let mut second = vec![(section.len() - 10) as u8];
        second.extend_from_slice(&section[10..]);
        second.extend_from_slice(&section);
        buffer.push(&second, true, &mut sections);
        assert_eq!(sections, vec![section.clone(), section]);
    }

    #[test]
    fn a_short_crc_valid_pat_and_a_truncated_pes_do_not_escape_validation() {
        let mut demux = TsDemux::default();
        demux.apply_section(PAT_PID, &with_crc(&[0, 0, 0]));
        assert!(demux.programs.is_empty());
        assert!(parse_pes(1, &[0, 0, 1, 0xe0, 1, 0, 0x80, 0, 0]).is_none());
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
}
