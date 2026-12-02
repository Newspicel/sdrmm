use super::{
    AlpError, Datagram, Generic, GenericHeader, LONGEST, Packet, PacketType, Payload,
    SignallingHeader, TS_BODY, TS_PAYLOAD, Transport,
};
use crate::dvb::{PACKET, SYNC};

/// A transport stream null packet as receivers restore one: PID 0x1FFF, payload only, 0xFF fill.
const NULL: [u8; PACKET] = {
    let mut packet = [0xFF; PACKET];
    packet[0] = SYNC;
    packet[1] = 0x1F;
    packet[3] = 0x10;
    packet
};

/// Where a [`Demux`] puts what the link layer carried. Every method ignores by default.
pub trait Sink {
    /// One 188-byte transport stream packet, sync byte restored.
    fn transport(&mut self, _packet: &[u8; PACKET]) {}
    fn datagram(&mut self, _datagram: &Datagram<'_>) {}
    /// A link layer signalling table, such as the link mapping table.
    fn signalling(&mut self, _header: &SignallingHeader, _table: &[u8], _sub_stream: Option<u8>) {}
    /// A compressed IP, type extension or reserved input packet, whole.
    fn other(&mut self, _header: &GenericHeader, _data: &[u8]) {}
}

/// Collects transport stream packets in a buffer the caller clears and reuses.
impl Sink for Vec<[u8; PACKET]> {
    fn transport(&mut self, packet: &[u8; PACKET]) {
        self.push(*packet);
    }
}

/// What deleted null packets become.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NullPackets {
    /// Put back where they were, so the stream keeps its rate.
    #[default]
    Restore,
    /// Only counted.
    Count,
}

/// What a [`Demux`] has read; every count only grows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub packets: u64,
    /// Transport stream packets delivered, restored null packets included.
    pub transport: u64,
    /// Deleted null packets signalled.
    pub nulls: u64,
    pub datagrams: u64,
    pub signalling: u64,
    pub other: u64,
    /// ALP packets or input packets that did not parse.
    pub malformed: u64,
    /// IPv4 or UDP checksums that failed.
    pub checksum: u64,
    /// Segmented input packets lost to a missing or foreign segment.
    pub segments_lost: u64,
}

#[derive(Clone, Copy, Debug)]
struct Segmented {
    next: u8,
    header: GenericHeader,
}

/// Turns the ALP packets of one PLP into transport stream packets, datagrams and signalling.
#[derive(Clone, Debug)]
pub struct Demux {
    nulls: NullPackets,
    reassembly: Vec<u8>,
    segmented: Option<Segmented>,
    report: Report,
}

impl Default for Demux {
    fn default() -> Self {
        Self::new(NullPackets::Restore)
    }
}

impl Demux {
    /// Holds room for the longest segmented input packet, so reading never allocates.
    #[must_use]
    pub fn new(nulls: NullPackets) -> Self {
        Self {
            nulls,
            reassembly: Vec::with_capacity(LONGEST),
            segmented: None,
            report: Report::default(),
        }
    }

    #[must_use]
    pub const fn report(&self) -> Report {
        self.report
    }

    /// Forgets a half reassembled input packet, as after a loss below.
    pub fn reset(&mut self) {
        if self.segmented.take().is_some() {
            self.report.segments_lost += 1;
        }
        self.reassembly.clear();
    }

    /// Reads one whole ALP packet.
    pub fn push(&mut self, alp: &[u8], sink: &mut impl Sink) -> Result<(), AlpError> {
        self.report.packets += 1;
        let packet = Packet::parse(alp).inspect_err(|_| self.report.malformed += 1)?;
        match packet {
            Packet::Transport(transport) => {
                self.transport(&transport, sink);
                Ok(())
            }
            Packet::Generic(generic) => self.generic(&generic, sink),
        }
    }

    fn transport(&mut self, packet: &Transport<'_>, sink: &mut impl Sink) {
        let header = packet.header;
        self.report.nulls += u64::from(header.deleted_nulls);
        if self.nulls == NullPackets::Restore {
            for _ in 0..header.deleted_nulls {
                sink.transport(&NULL);
            }
            self.report.transport += u64::from(header.deleted_nulls);
        }
        let mut out = [0u8; PACKET];
        out[0] = SYNC;
        let (first, rest) = packet.data.split_at(TS_BODY);
        out[1..].copy_from_slice(first);
        sink.transport(&out);
        if header.header_deletion {
            let mut counter = out[3] & 0x0F;
            for payload in rest.as_chunks::<TS_PAYLOAD>().0 {
                counter = (counter + 1) & 0x0F;
                out[3] = out[3] & 0xF0 | counter;
                out[4..].copy_from_slice(payload);
                sink.transport(&out);
            }
        } else {
            for body in rest.as_chunks::<TS_BODY>().0 {
                out[1..].copy_from_slice(body);
                sink.transport(&out);
            }
        }
        self.report.transport += u64::from(header.count);
    }

    fn generic(&mut self, packet: &Generic<'_>, sink: &mut impl Sink) -> Result<(), AlpError> {
        match packet.header.payload {
            Payload::Single => deliver(&mut self.report, &packet.header, packet.data, sink),
            Payload::Concatenated { .. } => {
                let mut outcome = Ok(());
                for component in packet.components() {
                    let delivered = deliver(&mut self.report, &packet.header, component, sink);
                    outcome = outcome.and(delivered);
                }
                outcome
            }
            Payload::Segment { index, last } => self.segment(packet, index, last, sink),
        }
    }

    fn segment(
        &mut self,
        packet: &Generic<'_>,
        index: u8,
        last: bool,
        sink: &mut impl Sink,
    ) -> Result<(), AlpError> {
        if index == 0 {
            self.reset();
            self.segmented = Some(Segmented {
                next: 0,
                header: packet.header,
            });
        }
        let expected = self.segmented.map(|held| (held.next, held.header.kind));
        if expected != Some((index, packet.header.kind))
            || self.reassembly.len() + packet.data.len() > self.reassembly.capacity()
        {
            self.reset();
            return Err(AlpError::Sequence);
        }
        self.reassembly.extend_from_slice(packet.data);
        let Some(held) = self.segmented.as_mut() else {
            return Ok(());
        };
        held.next += 1;
        if !last {
            return Ok(());
        }
        let mut header = held.header;
        header.payload = Payload::Single;
        self.segmented = None;
        let outcome = deliver(&mut self.report, &header, &self.reassembly, sink);
        self.reassembly.clear();
        outcome
    }
}

/// Hands one whole input packet to `sink`.
fn deliver(
    report: &mut Report,
    header: &GenericHeader,
    data: &[u8],
    sink: &mut impl Sink,
) -> Result<(), AlpError> {
    match (header.kind, header.signalling) {
        (PacketType::Ipv4, _) => match Datagram::parse(data, header.sub_stream) {
            Ok(datagram) => {
                report.datagrams += 1;
                sink.datagram(&datagram);
                Ok(())
            }
            Err(error) => {
                if error == AlpError::Checksum {
                    report.checksum += 1;
                } else {
                    report.malformed += 1;
                }
                Err(error)
            }
        },
        (PacketType::Signalling, Some(signalling)) => {
            report.signalling += 1;
            sink.signalling(&signalling, data, header.sub_stream);
            Ok(())
        }
        _ => {
            report.other += 1;
            sink.other(header, data);
            Ok(())
        }
    }
}
