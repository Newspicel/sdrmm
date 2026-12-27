use std::fmt;

use super::clock::{Clock, TimedPacket};
use super::{
    BaseBandData, BaseBandHeader, HEADER_BITS, HEADER_BYTES, PACKET, SYNC, StreamKind, crc8,
};

const NULL_HEADER: [u8; 4] = [SYNC, 0x1f, 0xff, 0x10];
/// The longest user packet a header may state: a packet, its deleted null count and an ISSY.
const LONGEST_PACKET: usize = PACKET + 1 + 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportError {
    /// The frame carries no transport stream.
    Stream,
    /// The header states a packet layout or sync distance no transport stream has.
    Header,
    /// The output has no room for the packets the frame completes.
    Capacity,
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Stream => "baseband frame carries no transport stream",
            Self::Header => "baseband header states no valid transport layout",
            Self::Capacity => "transport output is full",
        })
    }
}

impl std::error::Error for TransportError {}

/// Where reassembled transport packets go. A `Vec` takes only what its capacity holds, so the
/// receive path never allocates; [`Unbounded`] grows instead.
pub trait Sink {
    fn remaining(&self) -> usize;
    fn packet(&mut self, data: [u8; PACKET], clock: Option<Clock>) -> Result<(), TransportError>;
    /// Packets were lost here, so those that follow cannot be counted on from those before.
    fn broken(&mut self) {}
}

fn bounded<T>(output: &mut Vec<T>, item: T) -> Result<(), TransportError> {
    if output.len() == output.capacity() {
        return Err(TransportError::Capacity);
    }
    output.push(item);
    Ok(())
}

impl Sink for Vec<[u8; PACKET]> {
    fn remaining(&self) -> usize {
        self.capacity() - self.len()
    }

    fn packet(&mut self, data: [u8; PACKET], _: Option<Clock>) -> Result<(), TransportError> {
        bounded(self, data)
    }
}

impl Sink for Vec<TimedPacket> {
    fn remaining(&self) -> usize {
        self.capacity() - self.len()
    }

    fn packet(&mut self, data: [u8; PACKET], clock: Option<Clock>) -> Result<(), TransportError> {
        bounded(self, TimedPacket { data, clock })
    }
}

/// A sink that grows its `Vec` as packets arrive.
pub struct Unbounded<'a>(pub &'a mut Vec<[u8; PACKET]>);

impl Sink for Unbounded<'_> {
    fn remaining(&self) -> usize {
        usize::MAX
    }

    fn packet(&mut self, data: [u8; PACKET], _: Option<Clock>) -> Result<(), TransportError> {
        self.0.push(data);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub packets: usize,
    pub crc_errors: usize,
    pub discontinuities: usize,
}

impl Report {
    /// Packets lost to a failed CRC or a break in the stream.
    #[must_use]
    pub const fn errors(&self) -> usize {
        self.crc_errors + self.discontinuities
    }
}

/// How a frame's user packets are laid out, as its header states it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Layout {
    high_efficiency: bool,
    stream: u8,
    packet_bytes: usize,
    null_deletion: bool,
    issy: Option<[u8; 3]>,
    data_bits: usize,
    sync_distance: Option<usize>,
}

impl Layout {
    fn of(header: &BaseBandHeader, field_bits: usize) -> Result<Self, TransportError> {
        if header.kind != StreamKind::Transport {
            return Err(TransportError::Stream);
        }
        let packet_bytes = if header.high_efficiency {
            PACKET - 1 + usize::from(header.null_deletion)
        } else {
            Self::normal_packet_bytes(header)?
        };
        let data_bits = usize::from(header.data_field_bits);
        let sync_distance =
            (header.sync_distance != u16::MAX).then_some(usize::from(header.sync_distance));
        if data_bits > field_bits
            || sync_distance.is_some_and(|d| d >= data_bits || d >= packet_bytes * 8)
        {
            return Err(TransportError::Header);
        }
        let [high, low] = header.user_packet_bits.to_be_bytes();
        Ok(Self {
            high_efficiency: header.high_efficiency,
            stream: header.isi,
            packet_bytes,
            null_deletion: header.null_deletion,
            issy: (header.issy && header.high_efficiency).then_some([high, low, header.sync]),
            data_bits,
            sync_distance,
        })
    }

    fn normal_packet_bytes(header: &BaseBandHeader) -> Result<usize, TransportError> {
        let base = PACKET + usize::from(header.null_deletion);
        let upl = usize::from(header.user_packet_bits);
        let stated = upl / 8;
        let fits = if header.issy {
            stated == base + 2 || stated == base + 3
        } else {
            stated == base
        };
        if header.sync != SYNC || !upl.is_multiple_of(8) || !fits {
            return Err(TransportError::Header);
        }
        Ok(stated)
    }

    fn continues(&self, other: &Self) -> bool {
        self.high_efficiency == other.high_efficiency
            && self.stream == other.stream
            && self.packet_bytes == other.packet_bytes
            && self.null_deletion == other.null_deletion
    }
}

/// A data field given as bits or as packed bytes, MSB first.
#[derive(Clone, Copy)]
enum Field<'a> {
    Bits(&'a [bool]),
    Bytes(&'a [u8]),
}

impl Field<'_> {
    const fn bits(&self) -> usize {
        match self {
            Self::Bits(bits) => bits.len(),
            Self::Bytes(bytes) => bytes.len() * 8,
        }
    }

    fn bit(&self, at: usize) -> bool {
        match self {
            Self::Bits(bits) => bits[at],
            Self::Bytes(bytes) => bytes[at / 8] >> (7 - at % 8) & 1 == 1,
        }
    }

    fn byte(&self, at: usize) -> u8 {
        match self {
            Self::Bits(bits) => bits[at..at + 8]
                .iter()
                .fold(0, |value, &bit| value << 1 | u8::from(bit)),
            Self::Bytes(bytes) if at.is_multiple_of(8) => bytes[at / 8],
            Self::Bytes(bytes) => {
                let shift = at % 8;
                bytes[at / 8] << shift | bytes[at / 8 + 1] >> (8 - shift)
            }
        }
    }
}

/// Rebuilds transport packets from a run of baseband frames, normal or high efficiency mode,
/// as EN 302 307-1 clause 5.1 and EN 302 755 clause 5.1 lay them out. A packet may span frames;
/// a normal mode packet is kept only when the CRC-8 that replaced the next sync byte matches.
/// Deleted null packets are put back and ISSY fields become each packet's [`Clock`].
pub struct Transport {
    layout: Option<Layout>,
    packet: [u8; LONGEST_PACKET],
    filled: usize,
    byte: u8,
    byte_bits: usize,
    synchronized: bool,
    packet_clock: Option<Clock>,
    origin: u64,
}

impl Default for Transport {
    fn default() -> Self {
        Self::new()
    }
}

impl Transport {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            layout: None,
            packet: [0; LONGEST_PACKET],
            filled: 0,
            byte: 0,
            byte_bits: 0,
            synchronized: false,
            packet_clock: None,
            origin: 0,
        }
    }

    pub fn reset(&mut self) {
        self.layout = None;
        self.filled = 0;
        self.byte = 0;
        self.byte_bits = 0;
        self.synchronized = false;
        self.packet_clock = None;
    }

    /// The time ISSY presentation fields of the frames that follow count from.
    pub const fn set_origin(&mut self, origin: u64) {
        self.origin = origin;
    }

    /// Takes a read frame. An error drops the packet in progress.
    pub fn push<S: Sink>(
        &mut self,
        frame: &BaseBandData,
        output: &mut S,
    ) -> Result<Report, TransportError> {
        self.guarded(&frame.header, Field::Bytes(&frame.field), output)
    }

    /// Takes a descrambled frame as bits, its header first.
    pub fn push_bits<S: Sink>(
        &mut self,
        bits: &[bool],
        output: &mut S,
    ) -> Result<Report, TransportError> {
        let Some(header) = Self::header(bits) else {
            self.reset();
            output.broken();
            return Err(TransportError::Header);
        };
        self.guarded(&header, Field::Bits(&bits[HEADER_BITS..]), output)
    }

    fn header(bits: &[bool]) -> Option<BaseBandHeader> {
        let bits = bits.get(..HEADER_BITS)?;
        let mut bytes = [0; HEADER_BYTES];
        for (byte, bits) in bytes.iter_mut().zip(bits.as_chunks::<8>().0) {
            *byte = bits
                .iter()
                .fold(0, |value, &bit| value << 1 | u8::from(bit));
        }
        BaseBandHeader::parse(&bytes)
    }

    fn guarded<S: Sink>(
        &mut self,
        header: &BaseBandHeader,
        field: Field<'_>,
        output: &mut S,
    ) -> Result<Report, TransportError> {
        let result =
            Layout::of(header, field.bits()).and_then(|layout| self.read(layout, field, output));
        if result.is_err() {
            self.reset();
            output.broken();
        }
        result
    }

    fn read<S: Sink>(
        &mut self,
        layout: Layout,
        field: Field<'_>,
        output: &mut S,
    ) -> Result<Report, TransportError> {
        let mut report = Report::default();
        if self.layout.is_some_and(|old| !old.continues(&layout)) {
            self.reset();
            output.broken();
            report.discontinuities += 1;
        }
        self.layout = Some(layout);
        if self.synchronized && !self.agrees(layout) {
            self.reset();
            self.layout = Some(layout);
            output.broken();
            report.discontinuities += 1;
        }
        let start = if self.synchronized {
            0
        } else if let Some(start) = layout.sync_distance {
            self.synchronized = true;
            start
        } else {
            return Ok(report);
        };
        let end = layout.data_bits;
        let lead = ((8 - self.byte_bits) % 8).min(end - start);
        let mut position = start;
        while position < start + lead {
            self.take_bit(field.bit(position), position, layout, output, &mut report)?;
            position += 1;
        }
        while position + 8 <= end {
            if layout.high_efficiency
                && layout
                    .sync_distance
                    .is_some_and(|sync| (position..position + 8).contains(&sync))
            {
                self.mark_packet_start(layout);
            }
            self.byte = field.byte(position);
            self.take_byte(layout, output, &mut report)?;
            position += 8;
        }
        while position < end {
            self.take_bit(field.bit(position), position, layout, output, &mut report)?;
            position += 1;
        }
        Ok(report)
    }

    /// Whether the packet in progress ends where the frame's sync distance says one starts.
    fn agrees(&self, layout: Layout) -> bool {
        let period = layout.packet_bytes * 8;
        let expected = (period - (self.filled * 8 + self.byte_bits) % period) % period;
        match layout.sync_distance {
            Some(stated) => stated == expected,
            None => expected >= layout.data_bits,
        }
    }

    fn mark_packet_start(&mut self, layout: Layout) {
        self.packet_clock = layout
            .issy
            .and_then(|bytes| Clock::parse(&bytes, self.origin));
    }

    fn take_bit<S: Sink>(
        &mut self,
        bit: bool,
        position: usize,
        layout: Layout,
        output: &mut S,
        report: &mut Report,
    ) -> Result<(), TransportError> {
        if layout.high_efficiency && layout.sync_distance == Some(position) {
            self.mark_packet_start(layout);
        }
        self.byte = self.byte << 1 | u8::from(bit);
        self.byte_bits += 1;
        if self.byte_bits != 8 {
            return Ok(());
        }
        self.byte_bits = 0;
        self.take_byte(layout, output, report)
    }

    /// Files the assembled byte, emitting the packet it completes.
    fn take_byte<S: Sink>(
        &mut self,
        layout: Layout,
        output: &mut S,
        report: &mut Report,
    ) -> Result<(), TransportError> {
        if self.filled == layout.packet_bytes {
            if crc8(&self.packet[1..self.filled]) == self.byte {
                self.emit(layout, output, report)?;
            } else {
                output.broken();
                report.crc_errors += 1;
            }
            self.filled = 0;
        }
        self.packet[self.filled] = self.byte;
        self.filled += 1;
        if layout.high_efficiency && self.filled == layout.packet_bytes {
            self.emit(layout, output, report)?;
            self.filled = 0;
            self.packet_clock = None;
        }
        Ok(())
    }

    fn emit<S: Sink>(
        &self,
        layout: Layout,
        output: &mut S,
        report: &mut Report,
    ) -> Result<(), TransportError> {
        let nulls = if layout.null_deletion {
            usize::from(self.packet[layout.packet_bytes - 1])
        } else {
            0
        };
        if output.remaining() < nulls + 1 {
            return Err(TransportError::Capacity);
        }
        let mut null = [0xff; PACKET];
        null[..NULL_HEADER.len()].copy_from_slice(&NULL_HEADER);
        for _ in 0..nulls {
            output.packet(null, None)?;
        }
        let mut packet = [0; PACKET];
        packet[0] = SYNC;
        let start = usize::from(!layout.high_efficiency);
        packet[1..].copy_from_slice(&self.packet[start..start + PACKET - 1]);
        let clock = if layout.high_efficiency {
            self.packet_clock
        } else {
            let end = layout.packet_bytes - usize::from(layout.null_deletion);
            Clock::parse(&self.packet[PACKET..end], self.origin)
        };
        output.packet(packet, clock)?;
        report.packets += nulls + 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
