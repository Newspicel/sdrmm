use std::collections::VecDeque;

use super::{BaseBandFrame, BaseBandHeader, PACKET, SYNC, StreamKind, crc8, unpack};

/// The longest a packet is once adapted: its 188 bytes, a three-byte clock and a null count.
const LONGEST_UNIT: usize = PACKET + 3 + 1;

/// The input stream clock a writer stamps on each packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Iscr {
    /// 22 bits in three bytes rather than 15 in two. High efficiency mode carries the clock
    /// in its header, which holds the long form only.
    pub long: bool,
    /// What the clock advances by from one packet to the next, deleted null packets included.
    pub step: u32,
}

impl Iscr {
    const fn bytes(self) -> usize {
        if self.long { 3 } else { 2 }
    }

    fn field(self, clock: u32) -> [u8; 3] {
        let [_, high, middle, low] = clock.to_be_bytes();
        if self.long {
            [0x80 | high & 0x3f, middle, low]
        } else {
            [middle & 0x7f, low, 0]
        }
    }
}

/// How a transport stream is laid into baseband frames: EN 302 307-1 clause 5.1 for normal
/// mode, EN 302 307-2 for high efficiency mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Framing {
    /// Packets lose their sync byte and carry no CRC-8.
    pub high_efficiency: bool,
    /// Null packets are left out and counted in a byte after the next packet sent.
    pub null_deletion: bool,
    pub iscr: Option<Iscr>,
    /// The input stream identifier of one stream among several; `None` for a single stream.
    pub stream: Option<u8>,
}

impl Framing {
    fn unit_bytes(self) -> usize {
        let clock = self
            .iscr
            .filter(|_| !self.high_efficiency)
            .map_or(0, Iscr::bytes);
        PACKET - usize::from(self.high_efficiency) + clock + usize::from(self.null_deletion)
    }
}

/// A packet whose first byte is still queued: where in the stream of adapted bytes it starts
/// and the clock it was stamped with.
#[derive(Clone, Copy)]
struct Start {
    at: u64,
    clock: u32,
}

/// Lays transport packets into baseband frames end to end, so a packet may span two frames,
/// in any [`Framing`] a [`super::Transport`] reads back.
pub struct TransportWriter {
    framing: Framing,
    queued: VecDeque<u8>,
    starts: VecDeque<Start>,
    written: u64,
    taken: u64,
    carry: u8,
    deleted: u8,
    clock: u32,
}

fn is_null(packet: &[u8; PACKET]) -> bool {
    packet[1] & 0x1f == 0x1f && packet[2] == 0xff
}

impl TransportWriter {
    #[must_use]
    pub const fn new(framing: Framing) -> Self {
        Self {
            framing,
            queued: VecDeque::new(),
            starts: VecDeque::new(),
            written: 0,
            taken: 0,
            carry: SYNC,
            deleted: 0,
            clock: 0,
        }
    }

    /// Queues a packet. Under null deletion a null packet is only counted, until 255 are.
    pub fn push(&mut self, packet: &[u8; PACKET]) {
        let framing = self.framing;
        let clock = self.clock;
        self.clock = clock.wrapping_add(framing.iscr.map_or(0, |iscr| iscr.step));
        if framing.null_deletion && is_null(packet) && self.deleted < u8::MAX {
            self.deleted += 1;
            return;
        }
        let mut unit = [0u8; LONGEST_UNIT];
        let mut len = 0;
        let mut put = |bytes: &[u8]| {
            unit[len..len + bytes.len()].copy_from_slice(bytes);
            len += bytes.len();
        };
        if !framing.high_efficiency {
            put(&[self.carry]);
        }
        put(&packet[1..]);
        if let Some(iscr) = framing.iscr.filter(|_| !framing.high_efficiency) {
            put(&iscr.field(clock)[..iscr.bytes()]);
        }
        if framing.null_deletion {
            put(&[self.deleted]);
            self.deleted = 0;
        }
        if !framing.high_efficiency {
            self.carry = crc8(&unit[1..len]);
        }
        self.starts.push_back(Start {
            at: self.written,
            clock,
        });
        self.queued.extend(&unit[..len]);
        self.written += len as u64;
    }

    /// Whether enough is queued to fill a frame of `layout`.
    #[must_use]
    pub fn fills(&self, layout: &BaseBandFrame) -> bool {
        self.queued.len() >= layout.field_bytes()
    }

    /// The next frame of `layout`, scrambled: full, or with `flush` whatever is queued and
    /// padding. `None` when there is nothing to send or, without `flush`, too little to fill it.
    pub fn frame(&mut self, layout: &BaseBandFrame, flush: bool) -> Option<Vec<bool>> {
        let count = layout.field_bytes().min(self.queued.len());
        if count == 0 || (!flush && !self.fills(layout)) {
            return None;
        }
        let framing = self.framing;
        let end = self.taken + count as u64;
        let first = self.starts.front().copied().filter(|start| start.at < end);
        let stamp = first
            .zip(framing.iscr)
            .filter(|_| framing.high_efficiency)
            .map_or([0; 3], |(start, iscr)| iscr.field(start.clock));
        let (user_packet_bits, sync) = if framing.high_efficiency {
            (u16::from_be_bytes([stamp[0], stamp[1]]), stamp[2])
        } else {
            ((framing.unit_bytes() * 8) as u16, SYNC)
        };
        let header = BaseBandHeader {
            kind: StreamKind::Transport,
            single: framing.stream.is_none(),
            isi: framing.stream.unwrap_or(0),
            user_packet_bits,
            data_field_bits: (count * 8) as u16,
            sync,
            sync_distance: first.map_or(u16::MAX, |start| ((start.at - self.taken) * 8) as u16),
            issy: framing.iscr.is_some(),
            null_deletion: framing.null_deletion,
            high_efficiency: framing.high_efficiency,
            ..BaseBandHeader::default()
        };
        while self.starts.front().is_some_and(|start| start.at < end) {
            self.starts.pop_front();
        }
        self.taken = end;
        let mut body = Vec::with_capacity(count * 8);
        for byte in self.queued.drain(..count) {
            unpack(&[byte], &mut body);
        }
        Some(layout.assemble(header, &body))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Clock, TimedPacket, Transport};
    use super::*;

    const SHORT_QUARTER: usize = 3_072;
    const NORMAL_HALF: usize = 32_208;

    fn stream(count: usize, nulls: bool) -> Vec<[u8; PACKET]> {
        let mut state = 0x1357_9bdfu32;
        (0..count)
            .map(|index| {
                if nulls && index % 5 >= 3 {
                    return crate::mpegts::null_packet();
                }
                let mut packet = [0u8; PACKET];
                packet[0] = SYNC;
                packet[1] = 0x41;
                packet[2] = index as u8;
                for byte in &mut packet[3..] {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    *byte = state as u8;
                }
                packet
            })
            .collect()
    }

    fn framings() -> Vec<Framing> {
        let mut out = Vec::new();
        for high_efficiency in [false, true] {
            for null_deletion in [false, true] {
                for iscr in [None, Some(false), Some(true)] {
                    if high_efficiency && iscr == Some(false) {
                        continue;
                    }
                    for stream in [None, Some(7)] {
                        out.push(Framing {
                            high_efficiency,
                            null_deletion,
                            iscr: iscr.map(|long| Iscr { long, step: 300 }),
                            stream,
                        });
                    }
                }
            }
        }
        out
    }

    /// The packets a receiver rebuilds from `sent` laid into frames of `length` bits.
    fn carried(framing: Framing, sent: &[[u8; PACKET]], length: usize) -> Vec<TimedPacket> {
        let layout = BaseBandFrame::new(length);
        let mut writer = TransportWriter::new(framing);
        let mut receiver = Transport::new();
        let mut received: Vec<TimedPacket> = Vec::with_capacity(sent.len() + 8);
        let mut read = |bits: Vec<bool>| {
            assert_eq!(bits.len(), length);
            let data = layout.read(&bits).expect("a readable frame");
            assert_eq!(data.header.high_efficiency, framing.high_efficiency);
            assert_eq!(
                (!data.header.single).then_some(data.header.isi),
                framing.stream
            );
            let report = receiver
                .push(&data, &mut received)
                .expect("a transport frame");
            assert_eq!(report.errors(), 0, "{framing:?}");
        };
        for packet in sent {
            writer.push(packet);
            while let Some(bits) = writer.frame(&layout, false) {
                read(bits);
            }
        }
        while let Some(bits) = writer.frame(&layout, true) {
            read(bits);
        }
        assert!(writer.frame(&layout, true).is_none());
        received
    }

    #[test]
    fn every_framing_carries_its_packets_across_frames_of_any_length() {
        for framing in framings() {
            for length in [SHORT_QUARTER, NORMAL_HALF] {
                let sent = stream(41, framing.null_deletion);
                let received = carried(framing, &sent, length);
                let held_back = usize::from(!framing.high_efficiency);
                let delivered = if framing.null_deletion && framing.high_efficiency {
                    sent.len()
                        - sent
                            .iter()
                            .rev()
                            .take_while(|packet| is_null(packet))
                            .count()
                } else if framing.null_deletion {
                    let sent_last = sent
                        .iter()
                        .rposition(|packet| !is_null(packet))
                        .unwrap_or(0);
                    sent[..sent_last]
                        .iter()
                        .rposition(|packet| !is_null(packet))
                        .map_or(0, |last| last + 1)
                } else {
                    sent.len() - held_back
                };
                assert_eq!(received.len(), delivered, "{framing:?} in {length} bits");
                for (index, (got, want)) in received.iter().zip(&sent).enumerate() {
                    assert_eq!(&got.data, want, "{framing:?} packet {index}");
                }
            }
        }
    }

    #[test]
    fn every_packet_sent_under_a_clock_comes_back_with_it() {
        for framing in framings() {
            let Some(iscr) = framing.iscr else { continue };
            let sent = stream(30, framing.null_deletion);
            let received = carried(framing, &sent, SHORT_QUARTER);
            let bits = if iscr.long { 22 } else { 15 };
            let mut clocked = 0;
            for (index, packet) in received.iter().enumerate() {
                let value = (index as u32 * iscr.step) & ((1 << bits) - 1);
                match packet.clock {
                    Some(clock) => {
                        assert_eq!(clock, Clock::Counter { value, bits }, "{framing:?}");
                        assert!(!is_null(&packet.data) || !framing.null_deletion);
                        clocked += 1;
                    }
                    None => assert!(framing.high_efficiency || is_null(&packet.data)),
                }
            }
            let least = if framing.high_efficiency { 5 } else { 15 };
            assert!(clocked >= least, "{framing:?}: {clocked} clocks");
        }
    }

    #[test]
    fn a_frame_is_held_until_it_fills_unless_flushed() {
        let layout = BaseBandFrame::new(NORMAL_HALF);
        let mut writer = TransportWriter::new(Framing::default());
        assert!(writer.frame(&layout, true).is_none());
        for packet in stream(21, false) {
            writer.push(&packet);
            assert!(!writer.fills(&layout));
            assert!(writer.frame(&layout, false).is_none());
        }
        writer.push(&stream(1, false)[0]);
        assert!(writer.fills(&layout));
        let full = layout
            .read(&writer.frame(&layout, false).expect("a full frame"))
            .expect("a readable frame");
        assert_eq!(
            usize::from(full.header.data_field_bits),
            8 * layout.field_bytes()
        );
        assert_eq!(full.header.sync_distance, 0);
        let rest = layout
            .read(&writer.frame(&layout, true).expect("a flushed frame"))
            .expect("a readable frame");
        let left = 22 * PACKET - layout.field_bytes();
        assert_eq!(usize::from(rest.header.data_field_bits), 8 * left);
        assert_eq!(rest.header.sync_distance, u16::MAX);
    }

    #[test]
    fn a_run_of_more_than_255_null_packets_sends_one() {
        let framing = Framing {
            high_efficiency: true,
            null_deletion: true,
            ..Framing::default()
        };
        let mut sent = vec![crate::mpegts::null_packet(); 300];
        sent.extend(stream(2, false));
        let received = carried(framing, &sent, NORMAL_HALF);
        assert_eq!(received.len(), sent.len());
        for (got, want) in received.iter().zip(&sent) {
            assert_eq!(&got.data, want);
        }
    }
}
