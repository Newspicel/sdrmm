use super::*;

#[test]
fn every_control_word_is_recognised_through_four_bit_errors() {
    for &(word, content) in &PCI_WORDS {
        assert_eq!(classify(word, 24), Some(content));
        assert_eq!(classify(word ^ 0b1011_0000_0001, 24), Some(content));
        assert_eq!(classify(word & !0b11 ^ 0b1101_0000_0100, 22), Some(content));
    }
    assert_eq!(classify(0, 24), None);
}

#[test]
fn control_words_spread_as_nrsc5_reads_them_on_air() {
    let spread = |shape: Shape| (shape.pci_start, shape.pci_spacing, shape.pci_bits);
    assert_eq!(spread(Shape::P1), (116_176, 1248, 24));
    assert_eq!(spread(Shape::AM_P1), (120, 160, 22));
    assert_eq!(spread(Shape::MA1_P3), (120, 992, 24));
    assert_eq!(spread(Shape::MA3_P3), (120, 1240, 24));
    assert_eq!(spread(Shape::sized(4608)), (120, 184, 24));
    assert_eq!(spread(Shape::sized(2304)), (120, 88, 24));
    assert_eq!(spread(Shape::sized(9216)), (120, 376, 24));
    assert_eq!(spread(Shape::sized(109_312)), (79_312, 1248, 24));
    assert_eq!(spread(Shape::sized(72_448)), (42_448, 1248, 24));
}

#[test]
fn a_packet_and_its_crc_check_to_zero() {
    let mut packet = b"HDC packet".to_vec();
    let crc = crc8(&packet);
    let check = (0..=255u8)
        .find(|&byte| {
            let mut with = packet.clone();
            with.push(byte);
            crc8(&with) == 0
        })
        .expect("a check byte");
    packet.push(check);
    assert_eq!(crc8(&packet), 0);
    assert_ne!(crc, 0);
}

#[test]
fn the_hdlc_fcs_matches_rfc_1662() {
    let mut frame = b"\x21PSD".to_vec();
    let fcs = !fcs16(&frame);
    frame.extend(fcs.to_le_bytes());
    assert_eq!(fcs16(&frame), FCS_GOOD);
}

fn emit_packets(frame: &mut Frame, program: usize, count: usize) {
    for _ in 0..count {
        frame.halves[program].clear();
        frame.halves[program].push(program as u8);
        frame.emit(program, true);
    }
}

#[test]
fn a_third_program_keeps_its_packets_beside_two_full_ones() {
    let mut frame = Frame::new(Shape::P1);
    for program in 0..3 {
        emit_packets(&mut frame, program, 32);
    }
    assert_eq!(
        frame.packets().filter(|&(program, _)| program == 2).count(),
        32
    );
    assert_eq!(frame.packets_ok, 96);
    assert_eq!(frame.packets_bad, 0);
}

#[test]
fn a_packet_past_the_frame_pool_counts_as_lost() {
    let mut frame = Frame::new(Shape::P1);
    for program in 0..PROGRAMS {
        emit_packets(&mut frame, program, MAX_PACKETS);
    }
    emit_packets(&mut frame, 3, 1);
    assert_eq!(frame.packets().count(), FRAME_PACKETS);
    assert_eq!(frame.packets_ok, FRAME_PACKETS as u32);
    assert_eq!(frame.packets_bad, 1);
    assert_eq!(frame.lost[3], 1);
}

#[test]
fn twelve_bit_locations_pack_two_in_three_bytes() {
    let bytes = [0x34, 0x12 | 0x50, 0x67];
    assert_eq!(location(&bytes, 12, 0), 0x234);
    assert_eq!(location(&bytes, 12, 1), 0x675);
    assert_eq!(location(&[0x34, 0x12], 16, 0), 0x1234);
}

#[test]
fn a_p3_frame_carries_a_program_and_its_service_data() {
    use crate::hd_radio::{
        layout::{Lane, lanes},
        transmit::layer2::{PCI_AUDIO, Pdu, frame, psd},
    };
    for lane in [Lane::wide(0), lanes(2)[0].expect("MP2 has P3")] {
        let shape = Shape::lane(lane);
        let packet: Vec<u8> = (0..120u8).collect();
        let psd = psd(2, "Song");
        let pdu = Pdu {
            program: 2,
            program_type: 14,
            sequence: 5,
            psd: &psd,
            packets: &[&packet],
        };
        let mut frame_reader = Frame::new(shape);
        assert!(frame_reader.push(&frame(shape, PCI_AUDIO, &[pdu])));
        assert_eq!(frame_reader.content, Some(Content::Audio));
        assert_eq!(frame_reader.programs[2].program_type, 14);
        let packets: Vec<(usize, &[u8])> = frame_reader.packets().collect();
        assert_eq!(packets, vec![(2, packet.as_slice())]);
        assert_eq!(frame_reader.now_playing[2].as_deref(), Some("Song"));
        assert_eq!(frame_reader.packets_bad, 0);
    }
}

#[test]
fn a_frame_whose_control_word_holds_but_whose_pdu_does_not_is_not_decoded() {
    use crate::hd_radio::{
        layout::Lane,
        transmit::layer2::{PCI_AUDIO, Pdu, frame, psd},
    };
    let shape = Shape::lane(Lane::wide(0));
    let packet: Vec<u8> = (0..120u8).collect();
    let psd = psd(0, "Song");
    let pdu = Pdu {
        program: 0,
        program_type: 14,
        sequence: 5,
        psd: &psd,
        packets: &[&packet],
    };
    let mut bits = frame(shape, PCI_AUDIO, &[pdu]);
    let mut reader = Frame::new(shape);
    assert!(reader.push(&bits) && reader.decoded());
    let length = bits.len();
    let mut pci = vec![false; length];
    let mut taken = 0;
    for i in 0..length {
        let base = i & !7;
        let width = (length - base).min(8);
        if shape.is_pci(i, taken) {
            pci[base + width - 1 - (i & 7)] = true;
            taken += 1;
        }
    }
    for (bit, pci) in bits.iter_mut().zip(pci) {
        *bit ^= u8::from(!pci);
    }
    assert!(reader.push(&bits));
    assert!(!reader.decoded());
    assert_eq!(reader.packets().count(), 0);
}
