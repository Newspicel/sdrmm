//! Where the ALP demux puts what one PLP carried: transport stream packets and IPv4 packets,
//! both in storage held from the start.

use sdrmm_modem::{
    atsc3::alp::{Datagram, Sink},
    dvb::PACKET,
};

/// Transport stream packets held between two drains: a whole frame of the fastest PLP.
const PACKETS: usize = 1 << 14;
/// IPv4 bytes and packets held between two drains.
const IP_BYTES: usize = 1 << 21;
const IP_PACKETS: usize = 1 << 13;

pub struct Output {
    packets: Vec<[u8; PACKET]>,
    ip: Vec<u8>,
    ends: Vec<usize>,
    full: bool,
}

impl Output {
    pub fn new() -> Self {
        Self {
            packets: Vec::with_capacity(PACKETS),
            ip: Vec::with_capacity(IP_BYTES),
            ends: Vec::with_capacity(IP_PACKETS),
            full: false,
        }
    }

    /// True when something found the storage full since the last call.
    pub const fn overflowed(&mut self) -> bool {
        std::mem::replace(&mut self.full, false)
    }

    pub fn drain_packets(&mut self, packets: &mut Vec<[u8; PACKET]>) {
        packets.extend_from_slice(&self.packets);
        self.packets.clear();
    }

    /// Hands each whole IPv4 packet held to `each`, oldest first.
    pub fn drain_datagrams(&mut self, mut each: impl FnMut(&[u8])) {
        let mut from = 0;
        for &end in &self.ends {
            each(&self.ip[from..end]);
            from = end;
        }
        self.ip.clear();
        self.ends.clear();
    }
}

impl Sink for Output {
    fn transport(&mut self, packet: &[u8; PACKET]) {
        if self.packets.len() < self.packets.capacity() {
            self.packets.push(*packet);
        } else {
            self.full = true;
        }
    }

    fn datagram(&mut self, datagram: &Datagram<'_>) {
        let bytes = datagram.packet;
        if self.ends.len() < self.ends.capacity()
            && self.ip.len() + bytes.len() <= self.ip.capacity()
        {
            self.ip.extend_from_slice(bytes);
            self.ends.push(self.ip.len());
        } else {
            self.full = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_modem::atsc3::alp::udp_datagram;

    use super::*;

    #[test]
    fn datagrams_come_out_whole_and_in_order() {
        let mut output = Output::new();
        let packets: Vec<Vec<u8>> = (0..3u8)
            .map(|index| udp_datagram(([10, 0, 0, 1], 5000), ([239, 0, 0, 1], 6000), &[index; 40]))
            .collect();
        for packet in &packets {
            let datagram = Datagram::parse(packet, None).expect("a valid datagram");
            output.datagram(&datagram);
        }
        let mut seen = Vec::new();
        output.drain_datagrams(|bytes| seen.push(bytes.to_vec()));
        assert_eq!(seen, packets);
        assert!(!output.overflowed());
        output.drain_datagrams(|_| panic!("drained once"));
    }

    #[test]
    fn a_full_queue_says_so() {
        let mut output = Output::new();
        for _ in 0..=PACKETS {
            output.transport(&[0x47; PACKET]);
        }
        assert!(output.overflowed());
        assert!(!output.overflowed());
        let mut packets = Vec::new();
        output.drain_packets(&mut packets);
        assert_eq!(packets.len(), PACKETS);
    }
}
