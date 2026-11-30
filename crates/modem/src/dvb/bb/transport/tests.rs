use super::*;
use crate::dvb::bb::unpack;

fn packets(count: usize, seed: u32) -> Vec<[u8; PACKET]> {
    let mut state = seed | 1;
    (0..count)
        .map(|index| {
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

/// A normal mode stream: each sync byte replaced by the CRC-8 of the packet before.
fn normal(packets: &[[u8; PACKET]], first: u8) -> Vec<u8> {
    let mut adapted = Vec::new();
    let mut carry = first;
    for packet in packets {
        adapted.push(carry);
        adapted.extend_from_slice(&packet[1..]);
        carry = crc8(&packet[1..]);
    }
    adapted.push(carry);
    adapted
}

fn field_frame(field: &[u8], offset: usize) -> BaseBandData {
    BaseBandData {
        header: BaseBandHeader {
            data_field_bits: (field.len() * 8) as u16,
            sync_distance: (((PACKET - offset % PACKET) % PACKET) * 8) as u16,
            ..Default::default()
        },
        field: field.to_vec(),
    }
}

fn errors(receiver: &mut Transport, data: &BaseBandData, output: &mut Vec<[u8; PACKET]>) -> usize {
    receiver
        .push(data, &mut Unbounded(output))
        .map_or(1, |report| report.errors())
}

#[test]
fn packets_cross_every_possible_baseband_boundary_and_crc_failures_are_dropped() {
    let source: Vec<_> = (0..7)
        .map(|i| {
            let mut packet = [i; PACKET];
            packet[0] = SYNC;
            packet
        })
        .collect();
    let mut adapted = normal(&source, 0);
    for split in 1..2 * PACKET {
        let mut receiver = Transport::new();
        let mut output = Vec::new();
        let first = field_frame(&adapted[..split], 0);
        assert_eq!(errors(&mut receiver, &first, &mut output), 0);
        let second = field_frame(&adapted[split..], split);
        assert_eq!(errors(&mut receiver, &second, &mut output), 0);
        assert_eq!(output, source, "split {split}");
    }
    adapted[2 * PACKET + 7] ^= 0x40;
    let mut receiver = Transport::new();
    let mut output = Vec::new();
    assert_eq!(
        errors(&mut receiver, &field_frame(&adapted, 0), &mut output),
        1
    );
    assert_eq!(output.len(), source.len() - 1);
    assert!(!output.contains(&source[2]));
}

#[test]
fn acquisition_discards_the_partial_packet_before_sync_distance() {
    let mut receiver = Transport::new();
    let packet = crate::mpegts::null_packet();
    let mut bytes = vec![0; 37];
    bytes.push(0);
    bytes.extend_from_slice(&packet[1..]);
    bytes.push(crc8(&packet[1..]));
    let mut data = field_frame(&bytes, PACKET - 37);
    let mut output = Vec::new();
    assert_eq!(errors(&mut receiver, &data, &mut output), 0);
    assert_eq!(output, [packet]);
    data.header.data_field_bits -= 1;
    assert_eq!(errors(&mut receiver, &data, &mut output), 1);
}

#[test]
fn frames_without_a_sync_byte_wait_for_one_and_then_carry_the_stream() {
    let source = packets(3, 17);
    let adapted = normal(&source, SYNC);
    let mut receiver = Transport::new();
    let mut output = Vec::new();
    let mut blind = field_frame(&adapted[..100], 0);
    blind.header.sync_distance = u16::MAX;
    assert_eq!(errors(&mut receiver, &blind, &mut output), 0);
    assert!(output.is_empty());
    let synced = field_frame(&adapted[..300], 0);
    assert_eq!(errors(&mut receiver, &synced, &mut output), 0);
    let mut inside = field_frame(&adapted[300..360], 300);
    inside.header.sync_distance = u16::MAX;
    assert_eq!(errors(&mut receiver, &inside, &mut output), 0);
    let rest = field_frame(&adapted[360..], 360);
    assert_eq!(errors(&mut receiver, &rest, &mut output), 0);
    assert_eq!(output, source);
}

#[test]
fn a_frame_that_hides_a_packet_start_breaks_the_stream() {
    let source = packets(3, 23);
    let adapted = normal(&source, SYNC);
    let mut receiver = Transport::new();
    let mut output = Vec::new();
    assert_eq!(
        errors(&mut receiver, &field_frame(&adapted[..300], 0), &mut output),
        0
    );
    let mut hiding = field_frame(&adapted[300..], 300);
    hiding.header.sync_distance = u16::MAX;
    assert_eq!(errors(&mut receiver, &hiding, &mut output), 1);
}

/// A high efficiency mode stream: no sync byte and no CRC-8, one packet after another.
fn high_efficiency(packets: &[[u8; PACKET]]) -> Vec<u8> {
    packets
        .iter()
        .flat_map(|packet| packet[1..].iter().copied())
        .collect()
}

fn high_efficiency_frame(field: &[u8], offset: usize) -> BaseBandData {
    let period = PACKET - 1;
    let distance = (period - offset % period) % period;
    BaseBandData {
        header: BaseBandHeader {
            data_field_bits: (field.len() * 8) as u16,
            sync_distance: if distance < field.len() {
                (distance * 8) as u16
            } else {
                u16::MAX
            },
            user_packet_bits: 0,
            sync: 0,
            high_efficiency: true,
            ..Default::default()
        },
        field: field.to_vec(),
    }
}

#[test]
fn a_high_efficiency_stream_is_reassembled_across_every_byte_boundary() {
    let source = packets(4, 19);
    let adapted = high_efficiency(&source);
    for split in 1..2 * PACKET {
        let mut receiver = Transport::new();
        let mut output = Vec::new();
        let first = high_efficiency_frame(&adapted[..split], 0);
        assert_eq!(errors(&mut receiver, &first, &mut output), 0);
        let second = high_efficiency_frame(&adapted[split..], split);
        assert_eq!(
            errors(&mut receiver, &second, &mut output),
            0,
            "split {split}"
        );
        assert_eq!(output, source, "split {split}");
    }
}

#[test]
fn a_switch_between_modes_is_a_discontinuity() {
    let source = packets(2, 29);
    let mut receiver = Transport::new();
    let mut output = Vec::new();
    let hem = high_efficiency_frame(&high_efficiency(&source), 0);
    assert_eq!(errors(&mut receiver, &hem, &mut output), 0);
    assert_eq!(output, source);
    output.clear();
    let plain = field_frame(&normal(&source, SYNC), 0);
    assert_eq!(errors(&mut receiver, &plain, &mut output), 1);
    assert_eq!(output, source);
}

#[test]
fn a_field_given_as_bytes_reads_as_its_bits_would() {
    let field = [0b1010_0110u8, 0b0101_1100, 0xff, 0x01];
    let mut bits = Vec::new();
    unpack(&field, &mut bits);
    let packed = Field::Bytes(&field);
    let loose = Field::Bits(&bits);
    assert_eq!(packed.bits(), loose.bits());
    for at in 0..bits.len() {
        assert_eq!(packed.bit(at), loose.bit(at), "bit {at}");
    }
    for at in 0..=bits.len() - 8 {
        assert_eq!(packed.byte(at), loose.byte(at), "byte at {at}");
    }
}

fn bit_vec(bytes: &[u8]) -> Vec<bool> {
    let mut out = Vec::new();
    unpack(bytes, &mut out);
    out
}

fn frame(
    payload: &[bool],
    start: usize,
    period: usize,
    hem: bool,
    npd: bool,
    issy: usize,
) -> Vec<bool> {
    let distance = (period - start % period) % period;
    let distance = if distance >= payload.len() {
        u16::MAX
    } else {
        distance as u16
    };
    let mut header = [0; 10];
    header[0] = 0xf0 | (u8::from(npd) * 4) | (u8::from(issy > 0) * 8);
    header[2..4].copy_from_slice(
        &((if hem {
            0
        } else {
            PACKET + usize::from(npd) + issy
        }) as u16
            * 8)
        .to_be_bytes(),
    );
    header[4..6].copy_from_slice(&(payload.len() as u16).to_be_bytes());
    header[6] = if hem { 0 } else { 0x47 };
    header[7..9].copy_from_slice(&distance.to_be_bytes());
    header[9] = crc8(&header[..9]) ^ u8::from(hem);
    let mut out = bit_vec(&header);
    out.extend_from_slice(payload);
    out
}

fn numbered() -> Vec<[u8; PACKET]> {
    (0u8..4)
        .map(|id| {
            let mut packet = [0; PACKET];
            packet[..4].copy_from_slice(&[0x47, 0x01, 0x23, 0x10 | id]);
            for (i, byte) in packet[4..].iter_mut().enumerate() {
                *byte = id.wrapping_add(i as u8);
            }
            packet
        })
        .collect()
}

fn adapted(packets: &[[u8; PACKET]], hem: bool, npd: bool, issy: usize) -> Vec<bool> {
    let mut data = Vec::new();
    let mut crc = 0;
    for packet in packets {
        if !hem {
            data.push(crc);
        }
        let at = data.len();
        data.extend_from_slice(&packet[1..]);
        data.extend(std::iter::repeat_n(0, issy));
        if npd {
            data.push(2);
        }
        crc = crc8(&data[at..]);
    }
    if !hem {
        data.push(crc);
    }
    bit_vec(&data)
}

#[test]
fn normal_and_high_efficiency_transport_survive_every_bit_boundary() {
    let source = numbered();
    for hem in [false, true] {
        let adapted = adapted(&source, hem, false, 0);
        let period = (PACKET - usize::from(hem)) * 8;
        for split in 1..=period + 8 {
            let mut decoder = Transport::default();
            let mut output: Vec<[u8; PACKET]> = Vec::with_capacity(8);
            let first = frame(&adapted[..split], 0, period, hem, false, 0);
            let second = frame(&adapted[split..], split, period, hem, false, 0);
            assert_eq!(
                decoder
                    .push_bits(&first, &mut output)
                    .unwrap()
                    .discontinuities,
                0
            );
            assert_eq!(
                decoder
                    .push_bits(&second, &mut output)
                    .unwrap()
                    .discontinuities,
                0,
                "hem={hem} split={split}"
            );
            assert_eq!(output, source, "hem={hem} split={split}");
        }
    }
}

#[test]
fn issy_and_deleted_null_packets_do_not_enter_the_payload() {
    let source = numbered();
    for (hem, issy) in [(false, 0), (false, 2), (false, 3), (true, 0)] {
        let adapted = adapted(&source, hem, true, issy);
        let period = (PACKET - usize::from(hem) + 1 + issy) * 8;
        let mut decoder = Transport::default();
        let mut output: Vec<[u8; PACKET]> = Vec::with_capacity(32);
        let report = decoder
            .push_bits(&frame(&adapted, 0, period, hem, true, issy), &mut output)
            .unwrap();
        assert_eq!(report.packets, 12);
        for (i, packet) in source.iter().enumerate() {
            assert_eq!(&output[3 * i][..4], &[0x47, 0x1f, 0xff, 0x10]);
            assert_eq!(&output[3 * i + 1][..4], &[0x47, 0x1f, 0xff, 0x10]);
            assert_eq!(&output[3 * i + 2], packet);
        }
    }
}

#[test]
fn bad_crc_header_discontinuity_and_capacity_are_observable() {
    let source = numbered();
    let mut data = adapted(&source, false, false, 0);
    data[100] ^= true;
    let mut decoder = Transport::default();
    let mut output: Vec<[u8; PACKET]> = Vec::with_capacity(8);
    let report = decoder
        .push_bits(&frame(&data, 0, PACKET * 8, false, false, 0), &mut output)
        .unwrap();
    assert_eq!(report.crc_errors, 1);
    assert_eq!(output, &source[1..]);
    output.clear();
    let clean = adapted(&source, true, false, 0);
    let mut bad_header = frame(&clean, 0, (PACKET - 1) * 8, true, false, 0);
    bad_header[30] ^= true;
    assert_eq!(
        decoder.push_bits(&bad_header, &mut output),
        Err(TransportError::Header)
    );
    let valid = frame(&clean, 0, (PACKET - 1) * 8, true, false, 0);
    assert_eq!(
        decoder.push_bits(&valid, &mut Vec::<[u8; PACKET]>::new()),
        Err(TransportError::Capacity)
    );
    decoder
        .push_bits(
            &frame(&clean[..17], 0, (PACKET - 1) * 8, true, false, 0),
            &mut output,
        )
        .unwrap();
    assert_eq!(
        decoder
            .push_bits(&valid, &mut output)
            .unwrap()
            .discontinuities,
        1
    );
    assert_eq!(output, source);
}
