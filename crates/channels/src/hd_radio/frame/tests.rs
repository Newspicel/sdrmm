use super::*;

#[test]
fn every_control_word_is_recognised_through_four_bit_errors() {
    for &(word, content) in &PCI_WORDS {
        assert_eq!(classify(word), Some(content));
        assert_eq!(classify(word ^ 0b1011_0000_0001), Some(content));
    }
    assert_eq!(classify(0), None);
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
    let mut frame = Frame::new();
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
    let mut frame = Frame::new();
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
