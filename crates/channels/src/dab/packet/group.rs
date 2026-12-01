use sdrmm_dsp::Pending;

use crate::dab::pad::mot::{DataGroup, Entity, TransportId};

const MAX_PENDING: usize = 8;
/// Data groups a datagram may wait for its next segment before it counts as lost.
const MAX_AGE: u64 = 1_024;
const MAX_SEGMENTS: u16 = 4_096;
const MAX_BYTES: usize = 65_535;

/// What an unfinished datagram that aged or was pushed out of a full table is reported as.
pub const DROPPED: &str = "Incomplete DAB datagram dropped";

/// Joins the segmented data groups of a packet-mode service, one datagram per `TransportId`.
pub struct Groups {
    pending: Pending<TransportId, Entity>,
    /// Data groups seen, the clock unfinished datagrams age by.
    clock: u64,
    dropped: u32,
}

impl Default for Groups {
    fn default() -> Self {
        Self {
            pending: Pending::idle(MAX_PENDING, MAX_AGE),
            clock: 0,
            dropped: 0,
        }
    }
}

impl Groups {
    pub fn push(&mut self, bytes: &[u8]) -> Result<Option<Vec<u8>>, &'static str> {
        self.clock += 1;
        let dropped = &mut self.dropped;
        self.pending.expire(self.clock, |_, _, _| *dropped += 1);
        let group = DataGroup::parse(bytes)?;
        let Some(segment) = group.segment else {
            return Ok(Some(group.data.to_vec()));
        };
        let id = group
            .transport_id
            .ok_or("Segmented DAB data requires a transport identifier")?;
        if segment.number >= MAX_SEGMENTS {
            return Err("DAB data segment number exceeds limit");
        }
        let mut entity =
            self.pending
                .entry(TransportId(id), self.clock, Entity::default, |_, _, _| {
                    *dropped += 1;
                });
        if entity.store(segment, group.data).is_err() {
            entity.take();
            return Err("Conflicting DAB data retransmission");
        }
        if entity.bytes() > MAX_BYTES {
            entity.take();
            return Err("DAB datagram exceeds 65535 bytes");
        }
        let Some(datagram) = entity.assembled() else {
            return Ok(None);
        };
        entity.take();
        Ok(Some(datagram))
    }

    /// Datagrams that aged or were pushed out unfinished since the last call.
    #[must_use]
    pub fn take_dropped(&mut self) -> u32 {
        std::mem::take(&mut self.dropped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment(transport_id: u16, number: u16, last: bool, data: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0x70, 0];
        bytes.extend_from_slice(&(number | if last { 0x8000 } else { 0 }).to_be_bytes());
        bytes.push(0x12);
        bytes.extend_from_slice(&transport_id.to_be_bytes());
        bytes.extend_from_slice(data);
        sdrmm_dsp::push_crc16_genibus(&mut bytes);
        bytes
    }

    #[test]
    fn an_unsegmented_group_is_its_own_datagram() {
        let mut groups = Groups::default();
        assert_eq!(groups.push(&[0x00, 0x00, 1, 2, 3]), Ok(Some(vec![1, 2, 3])));
    }

    #[test]
    fn segments_out_of_order_join_into_one_datagram() {
        let mut groups = Groups::default();
        assert_eq!(groups.push(&segment(5, 2, true, b"ef")), Ok(None));
        assert_eq!(groups.push(&segment(5, 0, false, b"ab")), Ok(None));
        assert_eq!(groups.push(&segment(5, 0, false, b"ab")), Ok(None));
        assert_eq!(
            groups.push(&segment(5, 1, false, b"cd")),
            Ok(Some(b"abcdef".to_vec()))
        );
        assert!(groups.pending.is_empty());
    }

    #[test]
    fn a_changed_retransmission_drops_the_datagram() {
        let mut groups = Groups::default();
        groups.push(&segment(1, 0, false, b"ab")).ok();
        assert_eq!(
            groups.push(&segment(1, 0, false, b"xx")),
            Err("Conflicting DAB data retransmission")
        );
        assert!(groups.pending.is_empty());
    }

    #[test]
    fn limits_hold() {
        let mut groups = Groups::default();
        assert_eq!(
            groups.push(&segment(1, 4_096, true, b"a")),
            Err("DAB data segment number exceeds limit")
        );
        let mut big = Groups::default();
        let chunk = vec![7; 8_000];
        for number in 0..8 {
            assert_eq!(big.push(&segment(3, number, false, &chunk)), Ok(None));
        }
        assert_eq!(
            big.push(&segment(3, 8, false, &chunk)),
            Err("DAB datagram exceeds 65535 bytes")
        );
        assert!(big.pending.is_empty());
    }

    #[test]
    fn abandoned_datagrams_never_block_a_new_one_and_each_is_reported() {
        let mut groups = Groups::default();
        for id in 0..9 {
            assert_eq!(groups.push(&segment(id, 1, true, b"a")), Ok(None));
        }
        assert_eq!(groups.take_dropped(), 1);
        assert_eq!(groups.push(&segment(42, 0, false, b"ab")), Ok(None));
        assert_eq!(
            groups.push(&segment(42, 1, true, b"cd")),
            Ok(Some(b"abcd".to_vec()))
        );
        assert_eq!(groups.take_dropped(), 1);
        assert_eq!(groups.pending.len(), MAX_PENDING - 1);
    }

    #[test]
    fn an_abandoned_datagram_ages_out_and_is_reported() {
        let mut groups = Groups::default();
        assert_eq!(groups.push(&segment(1, 1, true, b"a")), Ok(None));
        for _ in 0..MAX_AGE {
            assert_eq!(groups.push(&[0x00, 0x00, 1]), Ok(Some(vec![1])));
        }
        assert_eq!(groups.take_dropped(), 0);
        assert_eq!(groups.push(&[0x00, 0x00, 1]), Ok(Some(vec![1])));
        assert_eq!(groups.take_dropped(), 1);
        assert!(groups.pending.is_empty());
    }

    #[test]
    fn a_damaged_group_is_refused() {
        let mut groups = Groups::default();
        let mut damaged = segment(1, 0, true, b"data");
        damaged[8] ^= 1;
        assert_eq!(groups.push(&damaged), Err("DAB data-group CRC failure"));
        assert_eq!(
            groups.push(&[0x20, 0x00, 0x80, 0x00, 0xaa]),
            Err("Segmented DAB data requires a transport identifier")
        );
    }
}
