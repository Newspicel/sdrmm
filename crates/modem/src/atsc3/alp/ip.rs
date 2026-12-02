use super::AlpError;

/// Where low level signalling goes (A/331): 224.0.23.60, UDP port 4937.
pub const LLS_ADDRESS: [u8; 4] = [224, 0, 23, 60];
pub const LLS_PORT: u16 = 4937;
const UDP: u8 = 17;
const IPV4_HEADER: usize = 20;
const UDP_HEADER: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Udp {
    pub source_port: u16,
    pub destination_port: u16,
}

/// An IPv4 datagram an ALP packet carried, with its UDP header when it has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Datagram<'a> {
    pub source: [u8; 4],
    pub destination: [u8; 4],
    pub protocol: u8,
    pub udp: Option<Udp>,
    /// The ALP sub-stream identifier, when the packet had one.
    pub sub_stream: Option<u8>,
    /// The UDP payload, or the IP payload of other protocols and of fragments.
    pub payload: &'a [u8],
    /// The whole IPv4 packet, headers included.
    pub packet: &'a [u8],
}

impl<'a> Datagram<'a> {
    /// Reads an IPv4 packet, checking both checksums.
    pub fn parse(packet: &'a [u8], sub_stream: Option<u8>) -> Result<Self, AlpError> {
        let header = packet.get(..IPV4_HEADER).ok_or(AlpError::Short)?;
        let header_bytes = usize::from(header[0] & 0x0F) * 4;
        if header[0] >> 4 != 4 || header_bytes < IPV4_HEADER {
            return Err(AlpError::Malformed);
        }
        let total = usize::from(u16::from_be_bytes([header[2], header[3]]));
        if total < header_bytes || total > packet.len() {
            return Err(AlpError::Length);
        }
        if ones_complement(&packet[..header_bytes], 0) != 0xFFFF {
            return Err(AlpError::Checksum);
        }
        let source = [header[12], header[13], header[14], header[15]];
        let destination = [header[16], header[17], header[18], header[19]];
        let protocol = header[9];
        let whole = u16::from_be_bytes([header[6], header[7]]).trailing_zeros() >= 14;
        let body = &packet[header_bytes..total];
        let mut datagram = Self {
            source,
            destination,
            protocol,
            udp: None,
            sub_stream,
            payload: body,
            packet: &packet[..total],
        };
        if protocol == UDP && whole {
            datagram.read_udp(body)?;
        }
        Ok(datagram)
    }

    fn read_udp(&mut self, body: &'a [u8]) -> Result<(), AlpError> {
        let header = body.get(..UDP_HEADER).ok_or(AlpError::Short)?;
        let length = usize::from(u16::from_be_bytes([header[4], header[5]]));
        if length < UDP_HEADER || length > body.len() {
            return Err(AlpError::Length);
        }
        let checksum = u16::from_be_bytes([header[6], header[7]]);
        if checksum != 0 && self.udp_sum(&body[..length]) != 0xFFFF {
            return Err(AlpError::Checksum);
        }
        self.udp = Some(Udp {
            source_port: u16::from_be_bytes([header[0], header[1]]),
            destination_port: u16::from_be_bytes([header[2], header[3]]),
        });
        self.payload = &body[UDP_HEADER..length];
        Ok(())
    }

    /// The ones' complement sum over the pseudo header and the whole UDP datagram.
    fn udp_sum(&self, udp: &[u8]) -> u16 {
        let mut pseudo = [0u8; 12];
        pseudo[..4].copy_from_slice(&self.source);
        pseudo[4..8].copy_from_slice(&self.destination);
        pseudo[9] = UDP;
        pseudo[10..].copy_from_slice(&(udp.len() as u16).to_be_bytes());
        ones_complement(udp, ones_complement(&pseudo, 0))
    }

    /// Whether this is low level signalling.
    #[must_use]
    pub fn is_lls(&self) -> bool {
        self.destination == LLS_ADDRESS
            && self.udp.is_some_and(|udp| udp.destination_port == LLS_PORT)
    }
}

/// The folded ones' complement sum of big-endian 16-bit words, odd bytes padded with zero.
fn ones_complement(bytes: &[u8], start: u16) -> u16 {
    let mut sum = u32::from(start);
    let (words, rest) = bytes.as_chunks::<2>();
    for pair in words {
        sum += u32::from(u16::from_be_bytes(*pair));
    }
    if let [last] = rest {
        sum += u32::from(*last) << 8;
    }
    while sum > 0xFFFF {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    sum as u16
}

/// Builds an IPv4 UDP datagram with valid checksums, for tests and transmitters.
#[must_use]
pub fn udp_datagram(
    source: ([u8; 4], u16),
    destination: ([u8; 4], u16),
    payload: &[u8],
) -> Vec<u8> {
    let udp_length = UDP_HEADER + payload.len();
    let total = IPV4_HEADER + udp_length;
    let mut packet = vec![0u8; total];
    packet[0] = 0x45;
    packet[2..4].copy_from_slice(&(total as u16).to_be_bytes());
    packet[6] = 0x40;
    packet[8] = 64;
    packet[9] = UDP;
    packet[12..16].copy_from_slice(&source.0);
    packet[16..20].copy_from_slice(&destination.0);
    let ip_sum = !ones_complement(&packet[..IPV4_HEADER], 0);
    packet[10..12].copy_from_slice(&ip_sum.to_be_bytes());
    let udp = &mut packet[IPV4_HEADER..];
    udp[..2].copy_from_slice(&source.1.to_be_bytes());
    udp[2..4].copy_from_slice(&destination.1.to_be_bytes());
    udp[4..6].copy_from_slice(&(udp_length as u16).to_be_bytes());
    udp[UDP_HEADER..].copy_from_slice(payload);
    let datagram = Datagram {
        source: source.0,
        destination: destination.0,
        protocol: UDP,
        udp: None,
        sub_stream: None,
        payload: &[],
        packet: &[],
    };
    let sum = match !datagram.udp_sum(&packet[IPV4_HEADER..]) {
        0 => 0xFFFF,
        sum => sum,
    };
    packet[IPV4_HEADER + 6..IPV4_HEADER + 8].copy_from_slice(&sum.to_be_bytes());
    packet
}
