use super::DmrSlots;
use sdrmm_crypto::hex_bits as hex;
use sdrmm_wire::SymbolPlane;

use super::*;
use crate::synth::dmr as tx;
use sdrmm_codec::voice::testutil::{half_rate_frames, natural_half_rate_frames};
use sdrmm_decoder::voice::Speaker;
use sdrmm_decoder::{AUDIO_RATE, ChannelOutputs};
use sdrmm_decoder_test_support::{
    frames::{decode, decode_slot_audio},
    settings,
};
use sdrmm_modem::synth::filler;
use sdrmm_wire::ChannelParams;

fn channel(slots: DmrSlots) -> DmrChannel {
    DmrChannel::new(
        ChannelCtx::at(INPUT_RATE_HZ),
        settings(
            ChannelParams::new(
                "dmr",
                &DmrParams {
                    slots,
                    ignore_crc: false,
                    ..DmrParams::default()
                },
            )
            .expect("dmr settings"),
        ),
    )
    .expect("dmr channel")
}

fn soften(bits: &[bool]) -> Vec<Soft> {
    bits.iter().map(|&bit| sdrmm_dsp::soft(bit)).collect()
}

/// Flips `places` of `soft`, to full confidence or weakly.
fn flipped(soft: &[Soft], places: &[usize], weak: bool) -> Vec<Soft> {
    let mut out = soft.to_vec();
    for &place in places {
        out[place] = if weak { -out[place] / 4 } else { -out[place] };
    }
    out
}

fn put(bits: &mut [bool], at: usize, width: usize, value: u64) {
    for index in 0..width {
        bits[at + index] = value >> (width - index - 1) & 1 == 1;
    }
}

#[test]
fn decodes_a_trellis_coded_data_block() {
    let payload: [bool; 144] = std::array::from_fn(|index| (index * 7 + index / 5) % 3 == 0);
    let iq = tx::rate_three_quarter_data(3, &payload, INPUT_RATE_HZ);

    let frames = decode(&mut channel(DmrSlots::Both), &iq);

    let block = frames
        .iter()
        .find(|frame| frame.opcode.as_deref() == Some("rate 3/4 data"))
        .expect("a rate 3/4 data block");
    assert_eq!(block.color_code, Some(3));
    assert_eq!(block.data.as_deref(), Some(hex(&payload).as_str()));
}

#[test]
fn the_rate_three_quarter_trellis_rides_out_weak_errors() {
    let payload: [bool; 144] = std::array::from_fn(|index| (index * 7 + index / 5) % 3 == 0);
    let burst = soften(&tx::trellis_burst(&tx::Call::default(), &payload));
    let places: Vec<usize> = (0..98).chain(166..BURST_BITS).step_by(12).collect();
    let decoded = |weak| decode_rate_three_quarter(&flipped(&burst, &places, weak)).map(|d| d.0);
    assert_ne!(decoded(false), Some(payload));
    assert_eq!(decoded(true), Some(payload));
}

#[test]
fn slot_type_and_emb_decode_weak_errors_past_the_hard_radius() {
    let mut bits = vec![false; BURST_BITS];
    let sent = CyclicCode::GOLAY_20_8.encode(0x3 << 4 | u32::from(DT_CSBK));
    put(&mut bits, 98, 10, sent >> 10);
    put(&mut bits, 156, 10, sent & 0x3FF);
    let emb = CyclicCode::QR_16_7.encode(5 << 3 | LCSS_FIRST);
    put(&mut bits, 108, 8, emb >> 8);
    put(&mut bits, 148, 8, emb & 0xFF);
    let soft = soften(&bits);
    let slot_errors = [98, 101, 157, 165];
    assert_eq!(slot_type(&flipped(&soft, &slot_errors, false)), None);
    assert_eq!(
        slot_type(&flipped(&soft, &slot_errors, true)),
        Some((0x3 << 4 | u32::from(DT_CSBK), 4))
    );
    let emb_errors = [108, 112, 150];
    assert_eq!(
        embedded_signalling_type(&flipped(&soft, &emb_errors, false)),
        None
    );
    assert_eq!(
        embedded_signalling_type(&flipped(&soft, &emb_errors, true)),
        Some((5 << 3 | LCSS_FIRST, 3))
    );
}

#[test]
fn the_cach_tact_decodes_two_weak_errors() {
    let mut tact = [true, true, false, true, false, false, false];
    ParityCode::HAMMING_7_4.encode(&mut tact);
    let mut cach = [false; CACH_BITS];
    for (&place, &bit) in [0, 4, 8, 12, 14, 18, 22].iter().zip(&tact) {
        cach[place] = bit;
    }
    let soft = soften(&cach);
    let errors = [4, 18];
    assert!(read_cach(&flipped(&soft, &errors, false)).is_none_or(|(slot, ..)| slot != 2));
    let (slot, lcss, _) = read_cach(&flipped(&soft, &errors, true)).expect("TACT");
    assert_eq!((slot, lcss), (2, 0b01));
}

#[test]
fn decodes_a_bptc_coded_rate_half_data_block() {
    let payload: [bool; Bptc196::DATA_BITS] =
        std::array::from_fn(|index| (index * 5 + index / 3) % 4 == 0);
    let iq = tx::rate_half_data(5, &payload, INPUT_RATE_HZ);

    let frames = decode(&mut channel(DmrSlots::Both), &iq);

    let block = frames
        .iter()
        .find(|frame| frame.opcode.as_deref() == Some("rate 1/2 data"))
        .expect("a rate 1/2 data block");
    assert_eq!(block.color_code, Some(5));
    assert_eq!(block.data.as_deref(), Some(hex(&payload).as_str()));
}

#[test]
fn an_uncoded_rate_one_block_drops_only_the_four_pad_bits() {
    let payload: [bool; RATE_ONE_DATA_BITS] =
        std::array::from_fn(|index| (index * 11 + index / 7) % 3 != 0);
    let iq = tx::rate_one_data(9, &payload, INPUT_RATE_HZ);

    let frames = decode(&mut channel(DmrSlots::Both), &iq);

    let block = frames
        .iter()
        .find(|frame| frame.opcode.as_deref() == Some("rate 1 data"))
        .expect("a rate 1 data block");
    assert_eq!(block.color_code, Some(9));
    assert_eq!(block.data.as_deref(), Some(hex(&payload).as_str()));
}

#[test]
fn the_rate_one_pad_sits_where_the_transmit_bit_order_puts_it() {
    let mut coded = [false; RATE_ONE_CODED_BITS];
    for (index, bit) in coded.iter_mut().enumerate() {
        *bit = index % 2 == 0;
    }
    coded[RATE_ONE_PAD_AT..RATE_ONE_PAD_AT + RATE_ONE_PAD_BITS].fill(false);

    let decoded = decode_rate_one(&coded);

    assert_eq!(decoded[..RATE_ONE_PAD_AT], coded[..RATE_ONE_PAD_AT]);
    assert_eq!(
        decoded[RATE_ONE_PAD_AT..],
        coded[RATE_ONE_PAD_AT + RATE_ONE_PAD_BITS..]
    );
}

#[test]
fn decodes_an_absolute_channel_definition_off_the_air() {
    let iq = tx::channel_definition(3, 811, 451_125_000, 456_250_000, INPUT_RATE_HZ);
    let frames = decode(&mut channel(DmrSlots::Both), &iq);

    let defined = frames
        .iter()
        .find(|frame| frame.channel_definition.is_some())
        .expect("an absolute channel definition");
    assert_eq!(
        defined.channel_definition,
        Some(DvChannelDefinition {
            channel: 811,
            tx_hz: 451_125_000,
            rx_hz: 456_250_000,
            color_code: None,
        })
    );
    assert_eq!(defined.channel, Some(811));
    assert_eq!(defined.color_code, Some(3));
    assert_eq!(defined.crc_verified, Some(true));
    assert_eq!(defined.trunk_protocol.as_deref(), Some("tier_three"));
}

#[test]
fn an_interrupted_multi_block_is_not_read_as_a_definition() {
    let iq = tx::interrupted_channel_definition(3, 811, 451_125_000, 456_250_000, INPUT_RATE_HZ);
    let mut chan = sdrmm_decoder_test_support::Tallied::new(channel(DmrSlots::Both));
    let frames = decode(&mut chan, &iq);
    assert!(
        frames
            .iter()
            .all(|frame| frame.channel_definition.is_none()),
        "a stale header paired with a later continuation"
    );
    assert!(
        chan.losses().rejected() > 0,
        "the lost definition was dropped in silence"
    );
}

#[test]
fn a_tier_three_csbk_names_its_protocol() {
    let iq = tx::csbk(3, 0b110001, 505, 2_621_001, INPUT_RATE_HZ);
    let frames = decode(&mut channel(DmrSlots::Both), &iq);
    let grant = frames
        .iter()
        .find(|frame| frame.trunk_protocol.is_some())
        .expect("a tagged grant");
    assert_eq!(grant.trunk_protocol.as_deref(), Some("tier_three"));
    assert_eq!(grant.crc_verified, Some(true));
}

#[test]
fn tier_three_grant_exposes_channel_slot_and_flags() {
    let mut payload = [false; 96];
    put(&mut payload, 16, 12, 37);
    payload[28] = true;
    payload[29] = true;
    payload[30] = true;
    put(&mut payload, 32, 24, 9_001);
    put(&mut payload, 56, 24, 1_234_567);
    let mut frame = dv_frame(DvFrameKind::Control);
    decode_tier_three_csbk(&mut frame, 0, 0b110001, &payload, false);
    assert_eq!(frame.channel, Some(37));
    assert_eq!(frame.slot, Some(2));
    assert_eq!(frame.late_entry, Some(true));
    assert_eq!(frame.emergency, Some(true));
}

#[test]
fn a_grant_names_the_timeslot_it_hands_out_not_the_one_it_arrived_on() {
    let mut payload = vec![false; 80];
    put(&mut payload, 2, 6, 0b110001);
    put(&mut payload, 16, 12, 37);
    payload[28] = true;
    let iq = tx::csbk_bits(3, &payload, INPUT_RATE_HZ);

    let frames = decode(&mut channel(DmrSlots::Both), &iq);

    let grant = frames
        .iter()
        .find(|frame| frame.channel == Some(37))
        .expect("a channel grant");
    assert_eq!(grant.slot, Some(2));
}

#[test]
fn a_data_grant_is_followed_but_marked_as_data() {
    let mut payload = [false; 96];
    put(&mut payload, 16, 12, 37);
    let mut frame = dv_frame(DvFrameKind::Control);
    decode_tier_three_csbk(&mut frame, 0, 52, &payload, false);
    assert_eq!(frame.channel, Some(37));
    assert_eq!(frame.data.as_deref(), Some("data call"));
}

#[test]
fn a_tier_two_outbound_activation_is_not_read_as_a_grant() {
    let mut payload = [false; 96];
    put(&mut payload, 16, 12, 37);
    let mut frame = dv_frame(DvFrameKind::Control);
    decode_tier_three_csbk(&mut frame, 0, 56, &payload, false);
    assert_eq!(frame.channel, None);
    assert_eq!(frame.trunk_protocol, None);

    let mut tier_three = dv_frame(DvFrameKind::Control);
    decode_tier_three_csbk(&mut tier_three, 0, 56, &payload, true);
    assert_eq!(tier_three.channel, Some(37));
}

#[test]
fn aloha_reads_its_parameters_where_the_standard_puts_them() {
    let mut payload = [false; 96];
    put(&mut payload, 19, 3, 5);
    put(&mut payload, 24, 5, 21);
    put(&mut payload, 29, 2, 3);
    put(&mut payload, 31, 4, 9);
    payload[35] = true;
    put(&mut payload, 36, 4, 11);
    put(&mut payload, 56, 24, 4_001);
    let mut frame = dv_frame(DvFrameKind::Control);
    decode_tier_three_csbk(&mut frame, 0, 25, &payload, false);

    assert_eq!(frame.trunk_protocol.as_deref(), Some("tier_three"));
    assert_eq!(frame.destination, Some(4_001));
    assert_eq!(
        frame.data.as_deref(),
        Some("version 5, mask 21, service 3, wait 9, registration 1, backoff 11")
    );
}

fn on_air_csbk(fid: u8, opcode: u8, body: &[(usize, usize, u64)]) -> Vec<DvFrame> {
    let mut head = [false; 80];
    put(&mut head, 2, 6, u64::from(opcode));
    put(&mut head, 8, 8, u64::from(fid));
    for (at, width, value) in body {
        put(&mut head, *at, *width, *value);
    }
    let iq = tx::csbk_bits(3, &head, INPUT_RATE_HZ);
    decode(&mut channel(DmrSlots::Both), &iq)
}

fn control_frame(fid: u8, opcode: u8, body: &[(usize, usize, u64)]) -> DvFrame {
    on_air_csbk(fid, opcode, body)
        .into_iter()
        .find(|frame| frame.kind == DvFrameKind::Control)
        .expect("a control frame off the air")
}

#[test]
fn a_capacity_max_channel_update_survives_the_whole_chain() {
    let frame = control_frame(0x10, 33, &[(16, 12, 811), (32, 24, 9_001), (56, 24, 9_002)]);

    assert_eq!(frame.trunk_protocol.as_deref(), Some("tier_three"));
    assert_eq!(frame.channel, Some(811));
    assert_eq!(frame.crc_verified, Some(true));
    assert_eq!(frame.slot_activity.len(), 2);
    assert_eq!(frame.slot_activity[0].destination, Some(9_001));
    assert_eq!(frame.slot_activity[0].logical_channel, Some(811));
    assert_eq!(frame.slot_activity[1].slot, 2);
    assert_eq!(frame.slot_activity[1].destination, Some(9_002));
}

#[test]
fn an_adjacent_site_announcement_survives_the_whole_chain() {
    let frame = control_frame(
        0,
        40,
        &[
            (16, 5, 6),
            (21, 2, 2),
            (23, 4, 12),
            (27, 8, 200),
            (68, 12, 811),
        ],
    );

    assert_eq!(frame.opcode.as_deref(), Some("broadcast, adjacent site"));
    assert_eq!(frame.channel, Some(811));
    assert_eq!(frame.network_id, Some(12));
    assert_eq!(frame.site_id, Some(200));
}

#[test]
fn a_data_channel_grant_reaches_the_trunk_follower_as_a_grant() {
    let frame = control_frame(0, 52, &[(16, 12, 37), (32, 24, 9_001), (56, 24, 4_001)]);

    assert_eq!(frame.trunk_protocol.as_deref(), Some("tier_three"));
    assert_eq!(frame.channel, Some(37));
    assert_eq!(frame.slot, Some(1));
    assert_eq!(frame.destination, Some(9_001));
    assert_eq!(frame.source, Some(4_001));
    assert_eq!(frame.data.as_deref(), Some("data call"));
}

#[test]
fn opcode_56_means_outbound_activation_until_a_tier_three_csbk_arrives() {
    let alone = control_frame(0, 56, &[(16, 12, 37)]);
    assert_eq!(alone.opcode.as_deref(), Some("BS outbound activation"));
    assert_eq!(alone.channel, None);

    let mut decoder = channel(DmrSlots::Both);
    let mut head = [false; 80];
    put(&mut head, 2, 6, 25);
    decode(&mut decoder, &tx::csbk_bits(3, &head, INPUT_RATE_HZ));

    let mut later = [false; 80];
    put(&mut later, 2, 6, 56);
    put(&mut later, 16, 12, 37);
    let frames = decode(&mut decoder, &tx::csbk_bits(3, &later, INPUT_RATE_HZ));
    let grant = frames
        .iter()
        .find(|frame| frame.kind == DvFrameKind::Control)
        .expect("a control frame");

    assert_eq!(
        grant.opcode.as_deref(),
        Some("talkgroup data channel grant, multiple items")
    );
    assert_eq!(grant.channel, Some(37));
}

#[test]
fn an_off_air_capacity_max_aloha_reads_as_its_site_announced_itself() {
    let bytes = [
        0x99, 0x00, 0x09, 0x00, 0xF6, 0x84, 0x07, 0x00, 0x00, 0x00, 0x00, 0xC8,
    ];
    let mut payload = [false; 96];
    for (i, bit) in payload.iter_mut().enumerate() {
        *bit = bytes[i / 8] >> (7 - i % 8) & 1 == 1;
    }
    assert_eq!(field_msb(&payload, 2, 6), 25, "not an ALOHA");

    let mut frame = dv_frame(DvFrameKind::Control);
    decode_tier_three_csbk(&mut frame, 0, 25, &payload, false);

    assert_eq!(frame.network_id, Some(1));
    assert_eq!(frame.site_id, Some(1));
    assert_eq!(
        frame.data.as_deref(),
        Some("version 2, mask 0, service 0, wait 7, registration 1, backoff 6")
    );
}

#[test]
fn the_system_identity_code_splits_by_the_model_it_declares() {
    let identity = |model: u64, net: u64, site: u64, net_bits: usize, site_bits: usize| {
        let mut payload = [false; 96];
        put(&mut payload, 40, 2, model);
        put(&mut payload, 42, net_bits, net);
        put(&mut payload, 42 + net_bits, site_bits, site);
        let mut frame = dv_frame(DvFrameKind::Control);
        decode_tier_three_csbk(&mut frame, 0, 25, &payload, false);
        (frame.network_id, frame.site_id)
    };

    assert_eq!(identity(0, 400, 5, 9, 3), (Some(400), Some(5)));
    assert_eq!(identity(1, 100, 21, 7, 5), (Some(100), Some(21)));
    assert_eq!(identity(2, 12, 200, 4, 8), (Some(12), Some(200)));
    assert_eq!(identity(3, 3, 900, 2, 10), (Some(3), Some(900)));
}

#[test]
fn an_adjacent_site_announcement_names_the_neighbour_control_channel() {
    let mut payload = [false; 96];
    put(&mut payload, 16, 5, 6);
    put(&mut payload, 21, 2, 2);
    put(&mut payload, 23, 4, 12);
    put(&mut payload, 27, 8, 200);
    payload[57] = true;
    put(&mut payload, 68, 12, 811);
    let mut frame = dv_frame(DvFrameKind::Control);
    decode_tier_three_csbk(&mut frame, 0, 40, &payload, false);

    assert_eq!(frame.opcode.as_deref(), Some("broadcast, adjacent site"));
    assert_eq!(frame.channel, Some(811));
    assert_eq!(frame.network_id, Some(12));
    assert_eq!(frame.site_id, Some(200));
    assert!(
        frame
            .data
            .as_deref()
            .is_some_and(|data| data.contains("neighbour TSCC on channel 811"))
    );
}

#[test]
fn a_vote_now_announcement_names_the_channel_to_move_to() {
    let mut payload = [false; 96];
    put(&mut payload, 16, 5, 2);
    put(&mut payload, 68, 12, 42);
    let mut frame = dv_frame(DvFrameKind::Control);
    decode_tier_three_csbk(&mut frame, 0, 40, &payload, false);

    assert_eq!(frame.opcode.as_deref(), Some("broadcast, vote now advice"));
    assert_eq!(frame.channel, Some(42));
}

#[test]
fn an_announce_tscc_names_both_control_channels_of_the_site() {
    let mut payload = [false; 96];
    put(&mut payload, 16, 5, 0);
    put(&mut payload, 25, 4, 3);
    put(&mut payload, 29, 4, 5);
    put(&mut payload, 56, 12, 811);
    put(&mut payload, 68, 12, 812);
    let mut frame = dv_frame(DvFrameKind::Control);
    decode_tier_three_csbk(&mut frame, 0, 40, &payload, false);

    assert_eq!(frame.channel, Some(811));
    assert_eq!(
        frame.data.as_deref(),
        Some("TSCC on channel 811 colour 3, second channel 812 colour 5")
    );
}

#[test]
fn a_move_tscc_names_the_channel_the_radio_must_go_to() {
    let mut payload = [false; 96];
    put(&mut payload, 44, 12, 900);
    put(&mut payload, 56, 24, 4_001);
    let mut frame = dv_frame(DvFrameKind::Control);
    decode_tier_three_csbk(&mut frame, 0, 57, &payload, false);

    assert_eq!(frame.channel, Some(900));
    assert_eq!(frame.destination, Some(4_001));
}

#[test]
fn an_ahoy_names_the_service_it_asks_for() {
    let mut payload = [false; 96];
    put(&mut payload, 28, 4, 14);
    put(&mut payload, 32, 24, 9_001);
    put(&mut payload, 56, 24, 4_001);
    let mut frame = dv_frame(DvFrameKind::Control);
    decode_tier_three_csbk(&mut frame, 0, 28, &payload, false);

    assert_eq!(
        frame.opcode.as_deref(),
        Some("AHOY, registration or radio check")
    );
    assert_eq!(frame.destination, Some(9_001));
    assert_eq!(frame.source, Some(4_001));
}

#[test]
fn a_registration_acknowledgement_names_itself() {
    let mut payload = [false; 96];
    put(&mut payload, 16, 7, 2);
    put(&mut payload, 32, 24, 9_001);
    put(&mut payload, 56, 24, 4_001);
    let mut frame = dv_frame(DvFrameKind::Control);
    decode_tier_three_csbk(&mut frame, 0, 32, &payload, false);

    assert_eq!(
        frame.opcode.as_deref(),
        Some("acknowledge response, registration accepted")
    );
    assert_eq!(frame.source, Some(4_001));
}

#[test]
fn a_capacity_max_channel_update_reports_both_timeslots() {
    let mut payload = [false; 96];
    put(&mut payload, 16, 12, 811);
    put(&mut payload, 32, 24, 9_001);
    put(&mut payload, 56, 24, 9_002);
    let mut frame = dv_frame(DvFrameKind::Control);
    decode_vendor_csbk(&mut frame, 0x10, 33, &payload);

    assert_eq!(frame.trunk_protocol.as_deref(), Some("tier_three"));
    assert_eq!(frame.channel, Some(811));
    assert_eq!(frame.slot_activity.len(), 2);
    assert_eq!(frame.slot_activity[0].slot, 1);
    assert_eq!(frame.slot_activity[0].destination, Some(9_001));
    assert_eq!(frame.slot_activity[0].logical_channel, Some(811));
    assert_eq!(frame.slot_activity[1].slot, 2);
    assert_eq!(frame.slot_activity[1].destination, Some(9_002));
}

#[test]
fn a_capacity_max_update_skips_a_timeslot_nobody_is_using() {
    let mut payload = [false; 96];
    put(&mut payload, 16, 12, 811);
    put(&mut payload, 32, 24, 9_001);
    let mut frame = dv_frame(DvFrameKind::Control);
    decode_vendor_csbk(&mut frame, 0x10, 33, &payload);

    assert_eq!(frame.slot_activity.len(), 1);
    assert_eq!(frame.slot_activity[0].slot, 1);
}

#[test]
fn advantage_mode_reads_the_shorter_talkgroup_fields() {
    let mut payload = [false; 96];
    put(&mut payload, 16, 12, 811);
    put(&mut payload, 28, 10, 501);
    put(&mut payload, 38, 10, 502);
    let mut frame = dv_frame(DvFrameKind::Control);
    decode_vendor_csbk(&mut frame, 0x10, 34, &payload);

    assert_eq!(frame.slot_activity.len(), 2);
    assert_eq!(frame.slot_activity[0].destination, Some(501));
    assert_eq!(frame.slot_activity[1].destination, Some(502));
}

/// An off-air update from a Capacity Max site, alongside the grant the same site sent for the
/// same call: channel 22, timeslot 1, talkgroup 900. Reading the talkgroup a byte in instead of
/// straight after the channel number turns that 900 into a 64 that answers to nothing.
#[test]
fn an_off_air_advantage_update_names_the_talkgroup_its_grant_named() {
    let mut payload = [false; 96];
    for (index, bit) in payload.iter_mut().enumerate() {
        let byte = [
            0xa2, 0x10, 0x01, 0x6e, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x6e,
        ][index / 8];
        *bit = byte >> (7 - index % 8) & 1 == 1;
    }
    let mut frame = dv_frame(DvFrameKind::Control);
    decode_vendor_csbk(&mut frame, 0x10, 34, &payload);

    assert_eq!(frame.channel, Some(22));
    assert_eq!(
        frame.slot_activity.len(),
        1,
        "an idle timeslot was reported"
    );
    assert_eq!(frame.slot_activity[0].slot, 1);
    assert_eq!(frame.slot_activity[0].destination, Some(900));
}

#[test]
fn absolute_channel_definition_uses_125_hz_steps() {
    let mut payload = [false; 96];
    payload[0] = true;
    put(&mut payload, 2, 6, 0b101000);
    put(&mut payload, 22, 12, 811);
    put(&mut payload, 34, 10, 451);
    put(&mut payload, 44, 13, 1000);
    put(&mut payload, 57, 10, 456);
    put(&mut payload, 67, 13, 2000);
    let mut bytes = Vec::new();
    pack_msb_into(&payload[..80], &mut bytes);
    put(&mut payload, 80, 16, u64::from(dmr_crc16(&bytes)));
    assert!(valid_mbc_crc(&payload));
    assert_eq!(
        decode_channel_definition(&payload, None),
        Some(DvChannelDefinition {
            channel: 811,
            tx_hz: 451_125_000,
            rx_hz: 456_250_000,
            color_code: None,
        })
    );
}

#[test]
fn ras_mode_marks_an_unverified_block_and_refuses_a_badly_repaired_one() {
    let payload = [false; 96];
    let mut strict = Decoder::new(DmrParams::default());
    assert!(strict.checked_block(&payload, CSBK_MASK, 0).is_none());

    let mut ras = Decoder::new(DmrParams {
        ignore_crc: true,
        ..DmrParams::default()
    });
    let frame = ras.checked_block(&payload, CSBK_MASK, 0).expect("kept");
    assert_eq!(frame.crc_verified, Some(false));
    assert!(
        ras.checked_block(&payload, CSBK_MASK, MAX_UNVERIFIED_REPAIRS)
            .is_some(),
        "a block the forward error correction read back was thrown away"
    );
    assert!(
        ras.checked_block(&payload, CSBK_MASK, MAX_UNVERIFIED_REPAIRS + 1)
            .is_none(),
        "a block that needed more repair than the checks can cover was handed on"
    );
}

fn encoded_tone_sockets() -> [[bool; 216]; 6] {
    let mut sockets = [[false; 216]; 6];
    for (index, air) in half_rate_frames(18).iter().enumerate() {
        let at = index % 3 * VOCODER_FRAME_BITS;
        sockets[index / 3][at..at + VOCODER_FRAME_BITS].copy_from_slice(air);
    }
    sockets
}

fn decode_audio(iq: &[Complex<f32>]) -> (Vec<DvFrame>, Vec<f32>) {
    decode_audio_with(channel(DmrSlots::Both), iq)
}

fn decode_audio_with(mut chan: DmrChannel, iq: &[Complex<f32>]) -> (Vec<DvFrame>, Vec<f32>) {
    let mut out = ChannelOutputs::default();
    let mut frames = Vec::new();
    let mut audio = Vec::new();
    let quiet =
        sdrmm_decoder_test_support::complex_noise(0x1157, 0.01, 4 * INPUT_RATE_HZ as usize / 10);
    chan.process(&quiet, &mut out);
    for block in iq.chunks(997) {
        out.reset();
        chan.process(block, &mut out);
        audio.extend_from_slice(&out.audio_pcm);
        for event in out.events.drain(..) {
            let Some(frame) = event.read::<DvFrame>() else {
                panic!("unexpected event")
            };
            frames.push(frame);
        }
    }
    (frames, audio)
}

#[test]
fn the_symbol_tap_reads_a_clean_call_as_four_well_separated_levels() {
    let call = tx::Call::default();
    let iq = tx::transmission(&call, INPUT_RATE_HZ);
    let mut chan = channel(DmrSlots::Both);
    let mut out = ChannelOutputs::default();
    out.symbols.set_wanted(true);

    let mut seen = 0usize;
    let mut worst = f32::INFINITY;
    for block in iq.chunks(2_048) {
        out.reset();
        chan.process(block, &mut out);
        if out.symbols.symbols.is_empty() {
            continue;
        }
        seen += out.symbols.symbols.len();
        assert_eq!(out.symbols.plane, Some(SymbolPlane::Level));
        assert_eq!(out.symbols.reference.len(), 4);
        assert_eq!(out.symbols.symbol_rate, BAUD);
        worst = worst.min(out.symbols.margin);
    }

    assert!(seen > 700, "only {seen} symbols reached the tap");
    assert!(
        worst > 2.0,
        "a clean transmission left only {worst} of slicing margin"
    );
}

#[test]
fn a_tap_nobody_asked_for_stays_empty_through_a_whole_call() {
    let call = tx::Call::default();
    let iq = tx::transmission(&call, INPUT_RATE_HZ);
    let mut chan = channel(DmrSlots::Both);
    let mut out = ChannelOutputs::default();

    for block in iq.chunks(2_048) {
        out.reset();
        chan.process(block, &mut out);
        assert!(out.symbols.symbols.is_empty());
        assert_eq!(out.symbols.plane, None);
    }
}

#[test]
fn decodes_a_call_from_header_to_terminator() {
    let call = tx::Call::default();
    let iq = tx::transmission(&call, INPUT_RATE_HZ);
    let frames = decode(&mut channel(DmrSlots::Both), &iq);

    let header = frames
        .iter()
        .find(|f| f.kind == DvFrameKind::Header)
        .expect("voice LC header");
    assert_eq!(header.mode, "DMR");
    assert_eq!(header.slot, Some(1));
    assert_eq!(header.color_code, Some(u16::from(call.color_code)));
    assert_eq!(header.group_call, Some(true));
    assert_eq!(header.destination, Some(call.destination));
    assert_eq!(header.source, Some(call.source));

    let headers: Vec<&DvFrame> = frames
        .iter()
        .filter(|f| f.kind == DvFrameKind::Header)
        .collect();
    assert_eq!(headers.len(), 1, "voice LC header decoded more than once");
    for header in headers {
        assert!(
            header.errors_corrected <= 4,
            "header needed {} corrections: {header:?}",
            header.errors_corrected
        );
    }

    let voice = frames
        .iter()
        .find(|f| f.kind == DvFrameKind::Voice)
        .expect("late entry: no embedded link control survived the superframe");
    assert_eq!(voice.destination, Some(call.destination));
    assert_eq!(voice.source, Some(call.source));
    assert_eq!(voice.color_code, Some(u16::from(call.color_code)));

    let terminator = frames
        .iter()
        .find(|f| f.kind == DvFrameKind::Terminator)
        .expect("terminator with link control");
    assert_eq!(terminator.destination, Some(call.destination));
    assert_eq!(terminator.source, Some(call.source));
    assert_eq!(terminator.color_code, Some(u16::from(call.color_code)));
}

#[test]
fn decodes_voice_to_audio() {
    let call = tx::Call::default();
    let iq = tx::transmission_with_voice(&call, &encoded_tone_sockets(), INPUT_RATE_HZ);
    let (_, audio) = decode_audio(&iq);
    assert!(
        (audio.len() as isize - (18 * 160 * 6) as isize).abs() <= 1,
        "not every vocoder frame decoded: {} samples",
        audio.len()
    );
    assert!(audio.iter().all(|sample| sample.is_finite()));
    assert!(
        audio.iter().all(|sample| sample.abs() < 1.0),
        "presentation gain drove the vocoder into full-scale clipping"
    );
    let settled = &audio[3 * 960..];
    let rms = sdrmm_decoder_test_support::rms(settled);
    let (frequency, _) = sdrmm_decoder_test_support::dominant_tone(settled, f64::from(AUDIO_RATE));
    assert!(rms > 0.01, "decoded tone is silent: rms {rms}");
    assert!(
        (frequency - 440.0).abs() < 40.0,
        "decoded tone shifted to {frequency} Hz"
    );
}

#[test]
fn encrypted_calls_are_reported_and_muted() {
    let call = tx::Call {
        encrypted: true,
        ..tx::Call::default()
    };
    let iq = tx::transmission(&call, INPUT_RATE_HZ);
    let (frames, audio) = decode_audio(&iq);
    assert!(
        frames
            .iter()
            .filter(|frame| matches!(frame.kind, DvFrameKind::Header | DvFrameKind::Voice))
            .all(|frame| frame.encrypted == Some(true)),
        "privacy was lost in late-entry signalling: {frames:?}"
    );
    assert!(!audio.is_empty());
    assert!(audio.iter().all(|&sample| sample == 0.0));
}

#[test]
fn decodes_a_recorded_call() {
    const FIXTURE: &[u8] = include_bytes!("../../../../fixtures/dmr_call_48k.sigmf-data");
    let iq: Vec<Complex<f32>> = FIXTURE
        .as_chunks::<8>()
        .0
        .iter()
        .map(|s| {
            Complex::new(
                f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                f32::from_le_bytes([s[4], s[5], s[6], s[7]]),
            )
        })
        .collect();
    let mut chan = channel(DmrSlots::Both);
    let mut filter =
        sdrmm_decoder_test_support::built_filter(channel_filter(), super::DESCRIPTOR.input_rate_hz);
    let mut out = ChannelOutputs::default();
    let mut filtered = Vec::new();
    let mut frames = Vec::new();
    let mut audio = Vec::new();
    for block in iq.chunks(997) {
        filter.process(block, &mut filtered);
        out.reset();
        chan.process(&filtered, &mut out);
        audio.extend_from_slice(&out.audio_pcm);
        for event in out.events.drain(..) {
            let Some(frame) = event.read::<DvFrame>() else {
                panic!("unexpected event")
            };
            frames.push(frame);
        }
    }

    let calls: Vec<&DvFrame> = frames
        .iter()
        .filter(|f| f.kind == DvFrameKind::Header || f.kind == DvFrameKind::Voice)
        .collect();
    assert!(
        frames.iter().any(|f| f.kind == DvFrameKind::Header),
        "no voice LC header: {frames:?}"
    );
    assert!(
        frames
            .iter()
            .filter(|f| f.kind == DvFrameKind::Voice)
            .count()
            >= 3,
        "late entry recovered fewer than three superframes: {frames:?}"
    );
    for frame in calls {
        assert_eq!(frame.color_code, Some(1));
        assert_eq!(frame.group_call, Some(true));
        assert_eq!(frame.source, Some(12_345_678));
        assert_eq!(frame.destination, Some(12_345_678));
    }
    assert!(
        audio.len() >= 18 * 160 * 6,
        "no complete off-air audio superframe"
    );
    assert!(audio.iter().all(|sample| sample.is_finite()));
    let rms = sdrmm_decoder_test_support::rms(&audio);
    let peak = audio
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    assert!(
        rms > 0.001 && peak > 0.01,
        "off-air voice produced no signal: rms {rms}, peak {peak}, frames {frames:?}"
    );
}

fn tier_three_control_fixture() -> Vec<Complex<f32>> {
    const FIXTURE: &[u8] = include_bytes!("../../../../fixtures/dmr_tier3_control_48k.sigmf-data");
    FIXTURE
        .as_chunks::<8>()
        .0
        .iter()
        .map(|s| {
            Complex::new(
                f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                f32::from_le_bytes([s[4], s[5], s[6], s[7]]),
            )
        })
        .collect()
}

fn capacity_plus_fixture() -> Vec<Complex<f32>> {
    const FIXTURE: &[u8] = include_bytes!("../../../../fixtures/dmr_capacity_plus_48k.sigmf-data");
    FIXTURE
        .as_chunks::<8>()
        .0
        .iter()
        .map(|s| {
            Complex::new(
                f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                f32::from_le_bytes([s[4], s[5], s[6], s[7]]),
            )
        })
        .collect()
}

fn tolerant_channel() -> DmrChannel {
    DmrChannel::new(
        ChannelCtx::at(INPUT_RATE_HZ),
        settings(
            ChannelParams::new(
                "dmr",
                &DmrParams {
                    slots: DmrSlots::Both,
                    ignore_crc: true,
                    ..DmrParams::default()
                },
            )
            .expect("dmr settings"),
        ),
    )
    .expect("dmr channel")
}

/// A control channel arrives as a receiver actually meets it: from a standing start, through the
/// channel filter, in the fixed blocks a radio delivers.
#[test]
fn a_live_control_channel_decodes_in_the_blocks_a_radio_delivers() {
    let iq = tier_three_control_fixture();
    let mut chan = tolerant_channel();
    let mut filter =
        sdrmm_decoder_test_support::built_filter(channel_filter(), super::DESCRIPTOR.input_rate_hz);
    let mut filtered = Vec::new();
    let mut out = ChannelOutputs::default();
    let mut frames = Vec::new();
    for block in iq.chunks(1_200) {
        filter.process(block, &mut filtered);
        out.reset();
        chan.process(&filtered, &mut out);
        for event in out.events.drain(..) {
            if let Some(frame) = event.read::<DvFrame>() {
                frames.push(frame);
            }
        }
    }

    assert!(
        frames.len() > 50,
        "a receiver that opened on a live carrier heard {} bursts",
        frames.len()
    );
    assert!(
        frames
            .iter()
            .any(|frame| frame.channel == Some(22) || frame.channel == Some(42)),
        "no channel grant survived the cold start: {frames:?}"
    );
}

#[test]
fn decodes_a_recorded_tier_three_control_channel() {
    let iq = tier_three_control_fixture();
    let mut chan = DmrChannel::new(
        ChannelCtx::at(INPUT_RATE_HZ),
        settings(
            ChannelParams::new(
                "dmr",
                &DmrParams {
                    slots: DmrSlots::Both,
                    ignore_crc: true,
                    ..DmrParams::default()
                },
            )
            .expect("dmr settings"),
        ),
    )
    .expect("dmr channel");
    let mut filter =
        sdrmm_decoder_test_support::built_filter(channel_filter(), super::DESCRIPTOR.input_rate_hz);
    let mut filtered = Vec::new();
    filter.process(&iq, &mut filtered);
    let frames = decode(&mut chan, &filtered);

    assert!(
        frames
            .iter()
            .any(|frame| frame.control_channel == Some(true)
                && frame.trunk_protocol.as_deref() == Some("tier_three")),
        "the CACH never named the site's control channel: {frames:?}"
    );
    assert!(
        frames
            .iter()
            .filter(|frame| frame.opcode.as_deref() == Some("Capacity Max ALOHA"))
            .count()
            > 10,
        "the site was not recognised as Capacity Max: {frames:?}"
    );

    let grants: Vec<(u16, u8, u32, u32)> = frames
        .iter()
        .filter(|frame| frame.data.as_deref() == Some("data call"))
        .filter_map(|frame| {
            Some((
                frame.channel?,
                frame.slot?,
                frame.source?,
                frame.destination?,
            ))
        })
        .collect();
    assert!(
        grants.contains(&(22, 2, 9_995, 9_999)),
        "the grant for logical channel 22 was lost: {grants:?}"
    );
    assert!(
        grants.contains(&(42, 1, 9_999, 9_995)),
        "the grant for logical channel 42 was lost: {grants:?}"
    );
    for frame in &frames {
        assert_eq!(frame.color_code.unwrap_or(10), 10);
    }
}

/// The site this fixture came off masks the checksum of every control block, so a receiver left on
/// its defaults used to hear nothing at all from it.
#[test]
fn a_site_that_masks_its_checksums_is_read_without_being_asked_to_be() {
    let iq = tier_three_control_fixture();
    let mut chan = channel(DmrSlots::Both);
    let mut filter =
        sdrmm_decoder_test_support::built_filter(channel_filter(), super::DESCRIPTOR.input_rate_hz);
    let mut filtered = Vec::new();
    filter.process(&iq, &mut filtered);
    let frames = decode(&mut chan, &filtered);

    let control: Vec<&DvFrame> = frames
        .iter()
        .filter(|frame| frame.opcode.as_deref() == Some("Capacity Max ALOHA"))
        .collect();
    assert!(
        control.len() > 10,
        "a strict receiver still heard nothing from the site: {frames:?}"
    );
    assert!(
        control
            .iter()
            .all(|frame| frame.crc_verified == Some(false)),
        "a masked block was passed off as verified"
    );
    for logical_channel in [22, 42] {
        assert!(
            frames
                .iter()
                .any(|frame| frame.channel == Some(logical_channel)),
            "the grant for logical channel {logical_channel} never reached a strict receiver"
        );
    }
}

#[test]
fn one_unsummed_block_is_dropped_and_a_run_of_them_is_read() {
    let payload = [false; 96];
    let mut decoder = Decoder::new(DmrParams::default());
    for _ in 1..MASKED_SUM_RUN {
        assert!(
            decoder.checked_block(&payload, CSBK_MASK, 0).is_none(),
            "a lone block with an unreadable sum was believed"
        );
    }
    let frame = decoder
        .checked_block(&payload, CSBK_MASK, 0)
        .expect("a run of whole blocks the site sums its own way was thrown away");
    assert_eq!(frame.crc_verified, Some(false));
    assert!(
        decoder.checked_block(&payload, CSBK_MASK, 1).is_none(),
        "a block that needed repair was read on a masked site's evidence"
    );
}

#[test]
fn retuning_forgets_the_masked_checksum_run_and_the_trunking_tier() {
    let payload = [false; 96];
    let mut chan = channel(DmrSlots::Both);
    for _ in 1..MASKED_SUM_RUN {
        assert!(chan.decoder.checked_block(&payload, CSBK_MASK, 0).is_none());
    }
    chan.decoder.tier_three = true;
    sdrmm_decoder_test_support::retune(&mut chan, &mut ChannelOutputs::default(), || {
        channel(DmrSlots::Both)
    });

    assert!(
        !chan.decoder.tier_three,
        "the last site's trunking tier survived the retune"
    );
    assert!(
        chan.decoder.checked_block(&payload, CSBK_MASK, 0).is_none(),
        "the masked run from the last site was carried onto the next one"
    );
}

fn embedded_burst_bits(color_code: u8, lcss: u32, fragment: &[bool; 32]) -> Vec<bool> {
    let emb = CyclicCode::QR_16_7.encode(u32::from(color_code) << 3 | lcss);
    let mut bits = vec![false; BURST_BITS];
    put(&mut bits, 108, 8, emb >> 8);
    bits[116..148].copy_from_slice(fragment);
    put(&mut bits, 148, 8, emb & 0xFF);
    bits
}

#[test]
fn an_embedded_link_control_that_never_terminates_stops_growing() {
    let mut decoder = Decoder::new(DmrParams::default());
    decoder.coded = soften(&embedded_burst_bits(1, LCSS_FIRST, &[true; 32]));
    assert!(decoder.embedded_signalling(0, Some(1)).is_none());
    for _ in 0..200 {
        decoder.coded = soften(&embedded_burst_bits(1, LCSS_CONTINUATION, &[true; 32]));
        assert!(decoder.embedded_signalling(0, Some(1)).is_none());
    }

    assert!(
        decoder.slots[0].embedded.len() <= Bptc128::CODED_BITS,
        "the embedded buffer grew past one link control: {}",
        decoder.slots[0].embedded.len()
    );
    assert!(
        decoder.lost.rejected() > 0,
        "the overrun was never reported"
    );
}

#[test]
fn an_embedded_last_fragment_at_the_wrong_length_clears_the_buffer() {
    let mut decoder = Decoder::new(DmrParams::default());
    decoder.coded = soften(&embedded_burst_bits(1, LCSS_FIRST, &[true; 32]));
    decoder.embedded_signalling(0, Some(1));
    decoder.coded = soften(&embedded_burst_bits(1, LCSS_LAST, &[true; 32]));

    assert!(decoder.embedded_signalling(0, Some(1)).is_none());
    assert!(
        decoder.slots[0].embedded.is_empty(),
        "a short link control was left for the next one to append to"
    );
    assert_eq!(decoder.lost.rejected(), 1);
}

#[test]
fn a_short_lc_that_never_terminates_stops_growing() {
    let mut assembler = ShortLc::default();
    assembler.push(0b01, [sdrmm_dsp::CONFIDENT; 17]);
    for _ in 0..200 {
        assembler.push(0b11, [sdrmm_dsp::CONFIDENT; 17]);
    }

    assert!(
        assembler.payload.len() <= SHORT_LC_BITS,
        "the short link control buffer grew past one message: {}",
        assembler.payload.len()
    );
    assert!(
        assembler.lost.rejected() > 0,
        "the overrun was never reported"
    );
}

#[test]
fn a_short_lc_last_fragment_at_the_wrong_length_clears_the_buffer() {
    let mut assembler = ShortLc::default();
    assembler.push(0b01, [sdrmm_dsp::CONFIDENT; 17]);

    assert!(assembler.push(0b10, [sdrmm_dsp::CONFIDENT; 17]).is_none());
    assert!(
        assembler.payload.is_empty(),
        "a short message was left for the next one to append to"
    );
    assert_eq!(assembler.lost.rejected(), 1);
}

#[test]
fn a_block_that_sums_up_starts_the_count_over() {
    let mut payload = [false; 96];
    let mut bytes = Vec::new();
    pack_msb_into(&payload[..80], &mut bytes);
    put(
        &mut payload,
        80,
        16,
        u64::from(dmr_crc16(&bytes) ^ CSBK_MASK),
    );
    let mut decoder = Decoder::new(DmrParams::default());
    let unsummed = [false; 96];
    for _ in 1..MASKED_SUM_RUN {
        assert!(decoder.checked_block(&unsummed, CSBK_MASK, 0).is_none());
    }
    assert_eq!(
        decoder
            .checked_block(&payload, CSBK_MASK, 0)
            .unwrap()
            .crc_verified,
        Some(true)
    );
    assert!(
        decoder.checked_block(&unsummed, CSBK_MASK, 0).is_none(),
        "one healthy block did not clear the run behind it"
    );
}

#[test]
fn decodes_a_recorded_capacity_plus_rest_channel() {
    let iq = capacity_plus_fixture();
    let mut chan = channel(DmrSlots::Both);
    let mut filter =
        sdrmm_decoder_test_support::built_filter(channel_filter(), super::DESCRIPTOR.input_rate_hz);
    let mut filtered = Vec::new();
    filter.process(&iq, &mut filtered);
    let frames = decode(&mut chan, &filtered);

    let status: Vec<&DvFrame> = frames
        .iter()
        .filter(|frame| frame.opcode.as_deref() == Some("Capacity Plus channel status"))
        .collect();
    assert!(
        status.len() > 20,
        "the rest channel was not read: {frames:?}"
    );
    for frame in &status {
        assert_eq!(frame.color_code, Some(5));
        assert_eq!(frame.trunk_protocol.as_deref(), Some("capacity_plus"));
        assert_eq!(frame.crc_verified, Some(true));
    }

    let busy: Vec<(u8, Option<u32>, Option<u16>)> = status
        .iter()
        .flat_map(|frame| {
            frame
                .slot_activity
                .iter()
                .map(|activity| (activity.slot, activity.destination, frame.rest_channel))
        })
        .collect();
    assert!(
        busy.contains(&(1, Some(101), Some(4))),
        "the call on timeslot 1 was not announced: {busy:?}"
    );
    assert!(
        busy.contains(&(2, Some(101), Some(3))),
        "the call on timeslot 2 was not announced, nor the rest channel moving for it: {busy:?}"
    );
    assert!(
        status
            .iter()
            .any(|frame| frame.slot_activity.is_empty() && frame.rest_channel == Some(4)),
        "the gap between the two calls was never reported idle: {busy:?}"
    );

    let opening = frames
        .iter()
        .find(|frame| frame.opcode.as_deref() == Some("Capacity Plus voice channel user"))
        .expect("the link control that opens the second call");
    assert_eq!(opening.group_call, Some(true));
    assert_eq!(opening.source, Some(3_728));
    assert_eq!(opening.destination, Some(101));
    assert_eq!(opening.rest_channel, Some(3));

    assert!(
        frames.iter().any(
            |frame| frame.opcode.as_deref() == Some("Capacity Plus site Short LC")
                && frame.rest_channel == Some(3)
        ),
        "the CACH never named the rest channel: {frames:?}"
    );
}

#[test]
fn decodes_a_private_call_header() {
    let call = tx::Call {
        group: false,
        destination: 2_621_002,
        ..tx::Call::default()
    };
    let iq = tx::transmission(&call, INPUT_RATE_HZ);
    let frames = decode(&mut channel(DmrSlots::Both), &iq);
    let header = frames
        .iter()
        .find(|f| f.kind == DvFrameKind::Header)
        .expect("voice LC header");
    assert_eq!(header.group_call, Some(false));
    assert_eq!(header.destination, Some(call.destination));
}

#[test]
fn decodes_a_csbk() {
    let iq = tx::csbk(3, 0b111101, 505, 2_621_001, INPUT_RATE_HZ);
    let frames = decode(&mut channel(DmrSlots::Both), &iq);
    let csbk = frames
        .iter()
        .find(|f| f.kind == DvFrameKind::Control)
        .expect("csbk");
    assert_eq!(csbk.color_code, Some(3));
    assert_eq!(csbk.opcode.as_deref(), Some("preamble"));
    assert_eq!(csbk.destination, Some(505));
    assert_eq!(csbk.source, Some(2_621_001));
}

#[test]
fn vendor_csbk_opcode_collision_does_not_invent_addresses() {
    let iq = tx::csbk_with_fid(3, 0x08, 0b111101, 505, 2_621_001, INPUT_RATE_HZ);
    let frames = decode(&mut channel(DmrSlots::Both), &iq);
    let csbk = frames
        .iter()
        .find(|frame| frame.kind == DvFrameKind::Control)
        .expect("vendor CSBK");
    assert_eq!(csbk.vendor, Some(Vendor::Hytera));
    assert_eq!(csbk.manufacturer_id, Some(0x08));
    assert_eq!(csbk.opcode.as_deref(), Some("Hytera CSBK, unparsed"));
    assert_eq!(csbk.destination, None);
    assert_eq!(csbk.source, None);
}

#[test]
fn a_hytera_xpt_csbk_names_its_protocol() {
    let iq = tx::csbk_with_fid(3, 0x68, 0x0A, 505, 2_621_001, INPUT_RATE_HZ);
    let frames = decode(&mut channel(DmrSlots::Both), &iq);
    let csbk = frames
        .iter()
        .find(|frame| frame.kind == DvFrameKind::Control)
        .expect("Hytera XPT CSBK");
    assert_eq!(csbk.trunk_protocol.as_deref(), Some("hytera_xpt"));
    assert_eq!(csbk.crc_verified, Some(true));
}

#[test]
fn vendor_dispatch_decodes_connect_plus_and_capacity_plus_fields() {
    let mut connect = [false; 96];
    write_bits(&mut connect, 16, 24, 151_015);
    write_bits(&mut connect, 40, 24, 1_216);
    write_bits(&mut connect, 64, 4, 2);
    connect[68] = true;
    write_bits(&mut connect, 72, 8, 2);
    let mut frame = dv_frame(DvFrameKind::Control);
    decode_vendor_csbk(&mut frame, 0x06, 0x03, &connect);
    assert_eq!(frame.source, Some(151_015));
    assert_eq!(frame.destination, Some(1_216));
    assert_eq!(frame.channel, Some(2));
    assert_eq!(frame.group_call, Some(true));
    assert!(
        frame
            .data
            .as_deref()
            .is_some_and(|data| data.contains("TS 2"))
    );

    let mut capacity = [false; 96];
    write_bits(&mut capacity, 16, 2, 3);
    write_bits(&mut capacity, 20, 4, 7);
    let mut frame = dv_frame(DvFrameKind::Control);
    decode_vendor_csbk(&mut frame, 0x10, 0x3E, &capacity);
    assert_eq!(frame.rest_channel, Some(7));
}

/// The bits an `AnyTone` AT-D890UV sent, asking radio 7001 and answering it.
#[test]
fn a_radio_check_and_its_answer_name_who_sent_them() {
    let ids = [(32, 24, 1498), (56, 24, 7001)];
    let request = control_frame(0x10, CSBK_RADIO_CHECK, &ids);
    assert_eq!(request.opcode.as_deref(), Some("radio check"));
    assert_eq!(
        (request.source, request.destination),
        (Some(1498), Some(7001))
    );
    let ids = [(24, 1, 1), (32, 24, 7001), (56, 24, 1498)];
    let answer = control_frame(0x10, CSBK_RADIO_CHECK, &ids);
    assert_eq!(answer.opcode.as_deref(), Some("radio check acknowledge"));
    assert_eq!(
        (answer.source, answer.destination),
        (Some(1498), Some(7001))
    );
}

#[test]
fn decodes_gps_info_link_control() {
    let mut decoder = Decoder::new(DmrParams::default());
    let mut lc = [false; 72];
    write_bits(&mut lc, 2, 6, 8);
    write_bits(&mut lc, 8, 8, 0);
    write_bits(&mut lc, 20, 3, 1);
    write_bits(&mut lc, 23, 25, ((12.5 / 360.0) * 2f64.powi(25)) as u32);
    write_bits(
        &mut lc,
        48,
        24,
        ((-33.75 / 180.0) * 2f64.powi(24)) as i32 as u32,
    );
    let frame = decoder.decode_lc(0, &lc);
    assert!((frame.lon.expect("longitude") - 12.5).abs() < 0.000_1);
    assert!((frame.lat.expect("latitude") + 33.75).abs() < 0.000_1);
    assert_eq!(frame.position_error_m, Some(20));
}

#[test]
fn reassembles_utf8_talker_alias() {
    let mut decoder = Decoder::new(DmrParams::default());
    let alias = b"SCANNER-ALIAS";
    let mut stream = Vec::new();
    for byte in alias {
        stream.extend((0..8).rev().map(|bit| byte >> bit & 1 == 1));
    }
    stream.resize(49 + 3 * 56, false);
    let mut completed = None;
    for flco in 4u8..=7 {
        let mut lc = [false; 72];
        write_bits(&mut lc, 2, 6, u32::from(flco));
        if flco == 4 {
            write_bits(&mut lc, 16, 2, 2);
            write_bits(&mut lc, 18, 5, alias.len() as u32);
            lc[24..72].copy_from_slice(&stream[..48]);
        } else {
            let start = 48 + usize::from(flco - 5) * 56;
            lc[16..72].copy_from_slice(&stream[start..start + 56]);
        }
        completed = decoder.decode_lc(0, &lc).talker_alias.or(completed);
    }
    assert_eq!(completed.as_deref(), Some("SCANNER-ALIAS"));
}

fn write_bits(target: &mut [bool], offset: usize, len: usize, value: u32) {
    for (index, bit) in target[offset..offset + len].iter_mut().enumerate() {
        *bit = value >> (len - 1 - index) & 1 == 1;
    }
}

#[test]
fn csbk_opcodes_are_the_specs_six_bit_binary_values() {
    for (opcode, name) in [
        (0b000100, "unit-to-unit voice service request"),
        (0b000101, "unit-to-unit voice service answer response"),
        (0b000111, "channel timing"),
        (0b100110, "negative acknowledge response"),
        (0b111000, "BS outbound activation"),
        (0b111101, "preamble"),
        (0b011001, "ALOHA"),
        (0b101111, "protect"),
        (0b110000, "private voice channel grant"),
        (0b110001, "talkgroup voice channel grant"),
    ] {
        assert_eq!(
            csbk_opcode_name(0, opcode, false),
            name,
            "opcode {opcode:06b}"
        );
    }
    assert_eq!(
        csbk_opcode_name(0, 56, true),
        "talkgroup data channel grant, multiple items",
        "opcode 56 kept its Tier II meaning on a Tier III control channel"
    );
}

#[test]
fn the_slot_filter_selects_what_is_reported() {
    let iq = tx::transmission(&tx::Call::default(), INPUT_RATE_HZ);
    assert!(!decode(&mut channel(DmrSlots::One), &iq).is_empty());
    assert!(decode(&mut channel(DmrSlots::Two), &iq).is_empty());
}

#[test]
fn repeater_cach_activates_the_slot_filter() {
    let call = tx::Call::default();
    let iq = tx::repeater_transmission(&call, 2, INPUT_RATE_HZ);
    assert!(decode(&mut channel(DmrSlots::One), &iq).is_empty());
    let frames = decode(&mut channel(DmrSlots::Two), &iq);
    assert!(!frames.is_empty());
    assert!(frames.iter().all(|frame| frame.slot == Some(2)));
}

#[test]
fn concurrent_repeater_slots_keep_independent_call_state() {
    let first = tx::Call {
        destination: 101,
        source: 1_000_001,
        ..tx::Call::default()
    };
    let second = tx::Call {
        destination: 202,
        source: 2_000_002,
        ..tx::Call::default()
    };
    let iq = tx::dual_slot_transmission(&first, &second, INPUT_RATE_HZ);
    let frames = decode(&mut channel(DmrSlots::Both), &iq);
    for (slot, source, destination) in [
        (1, first.source, first.destination),
        (2, second.source, second.destination),
    ] {
        let call = frames
            .iter()
            .find(|frame| frame.slot == Some(slot) && frame.source == Some(source))
            .unwrap_or_else(|| panic!("missing slot {slot} call: {frames:?}"));
        assert_eq!(call.destination, Some(destination));
    }
}

#[test]
fn concurrent_repeater_slots_yield_one_call_worth_of_audio() {
    let first = tx::Call {
        destination: 101,
        source: 1_000_001,
        ..tx::Call::default()
    };
    let second = tx::Call {
        destination: 202,
        source: 2_000_002,
        ..tx::Call::default()
    };
    let iq = tx::dual_slot_transmission(&first, &second, INPUT_RATE_HZ);
    let (frames, audio) = decode_audio(&iq);
    assert!(
        frames.iter().any(|frame| frame.slot == Some(2)),
        "the unheard slot stopped being reported"
    );
    let voice_frames = 18;
    assert!(
        (audio.len() as isize - (voice_frames * 960) as isize).abs() <= 2,
        "audio from both slots ran together: {} samples for {voice_frames} vocoder frames",
        audio.len()
    );
}

#[test]
fn a_slot_that_stops_hands_the_speaker_over() {
    let first = tx::Call::default();
    let second = tx::Call {
        destination: 202,
        source: 2_000_002,
        ..tx::Call::default()
    };
    let mut iq = tx::repeater_transmission(&first, 1, INPUT_RATE_HZ);
    iq.extend(tx::repeater_transmission(&second, 2, INPUT_RATE_HZ));
    let (_, audio) = decode_audio(&iq);
    let voice_frames = 36;
    assert!(
        (audio.len() as isize - (voice_frames * 960) as isize).abs() <= 4,
        "the second call never reached the speaker: {} samples",
        audio.len()
    );
}

#[test]
fn a_clear_call_is_heard_over_an_encrypted_one_on_the_other_slot() {
    let encrypted = tx::Call {
        encrypted: true,
        ..tx::Call::default()
    };
    let clear = tx::Call::default();
    let tone = encoded_tone_sockets();
    let bursts = |call: &tx::Call| tx::lc_bursts(call, &call.link_control(), &tone);
    let iq = tx::repeater_slots(&bursts(&encrypted), &bursts(&clear), INPUT_RATE_HZ);
    let (heard, rest) = decode_slot_audio(&mut channel(DmrSlots::Both), &iq, 2);
    assert!(
        (heard.len() as isize - 18 * 960).abs() <= 2,
        "the clear call was cut to {} samples",
        heard.len()
    );
    assert!(sdrmm_decoder_test_support::rms(&heard) > 0.01);
    assert!(rest.iter().all(|&sample| sample == 0.0));
}

fn vendor_lc(fid: u64, flco: u64, options: u64) -> Vec<bool> {
    let mut lc = vec![false; LC_BITS];
    put(&mut lc, 2, 6, flco);
    put(&mut lc, 8, 8, fid);
    put(&mut lc, 16, 8, options);
    put(&mut lc, 56, 16, 3_728);
    lc
}

fn vendor_call(lc: &[bool]) -> (Vec<DvFrame>, Vec<f32>) {
    let bursts = tx::lc_bursts(&tx::Call::default(), lc, &encoded_tone_sockets());
    decode_audio(&tx::repeater_slots(&bursts, &[], INPUT_RATE_HZ))
}

#[test]
fn clear_capacity_plus_and_xpt_calls_are_heard() {
    for (fid, flco, options) in [(0x10, 4, 0), (0x10, 7, 0), (0x68, 0, 0x50), (0x68, 3, 0x50)] {
        let (frames, audio) = vendor_call(&vendor_lc(fid, flco, options));
        assert!(
            frames.iter().any(|frame| frame.encrypted == Some(false)),
            "{fid:#x} {flco}: {frames:?}"
        );
        assert!(
            sdrmm_decoder_test_support::rms(&audio) > 0.01,
            "{fid:#x} {flco} is silent"
        );
    }
}

#[test]
fn an_encrypted_capacity_plus_call_is_muted() {
    let (frames, audio) = vendor_call(&vendor_lc(0x10, 4, 0xC0));
    let header = frames
        .iter()
        .find(|frame| frame.kind == DvFrameKind::Header)
        .expect("voice LC header");
    assert_eq!(header.encrypted, Some(true));
    assert_eq!(header.emergency, Some(true));
    assert!(audio.iter().all(|&sample| sample == 0.0));
}

#[test]
fn xpt_link_control_does_not_clear_what_a_pi_header_enciphered() {
    let lc = vendor_lc(0x68, 0, 0x10);
    let mut decoder = Decoder::new(DmrParams::default());
    assert_eq!(decoder.decode_lc(0, &lc).encrypted, Some(false));
    decoder.slots[0].encrypted = Some(true);
    assert_eq!(decoder.decode_lc(0, &lc).encrypted, Some(true));
}

#[test]
fn a_simplex_call_does_not_invent_a_timeslot() {
    let call = tx::Call::default();
    let iq = tx::simplex_transmission(&call, INPUT_RATE_HZ);
    let frames = decode(&mut channel(DmrSlots::Both), &iq);
    assert!(!frames.is_empty(), "an MS-sourced call decoded to nothing");
    assert!(frames.iter().all(|frame| frame.crc_verified == Some(true)));
    assert!(
        frames.iter().all(|frame| frame.slot.is_none()),
        "guard time was read as a CACH and became a timeslot: {:?}",
        frames.iter().map(|f| f.slot).collect::<Vec<_>>()
    );
}

#[test]
fn a_simplex_call_cut_short_plays_no_terminator_as_voice() {
    let mut bursts = tx::call_bursts(&tx::Call::default());
    let terminator = bursts.split_off(bursts.len() - 1);
    bursts.truncate(4);
    bursts.extend(terminator);
    let iq = tx::simplex_bursts(&bursts, INPUT_RATE_HZ);
    let (frames, audio) = decode_audio(&iq);
    assert!(
        frames
            .iter()
            .any(|frame| frame.kind == DvFrameKind::Terminator)
    );
    let voice_frames = 9;
    assert!(
        (audio.len() as isize - (voice_frames * 960) as isize).abs() <= 2,
        "the terminator played as voice: {} samples",
        audio.len()
    );
    assert_eq!(decode_then_hiss(&iq).1, 0);
}

#[test]
fn a_call_decodes_from_its_header_at_any_symbol_timing() {
    const FAST_RATE_HZ: f64 = 10.0 * INPUT_RATE_HZ;
    let iq = tx::simplex_transmission(&tx::Call::default(), FAST_RATE_HZ);
    for delay in (0..100).step_by(10) {
        let mut late = vec![Complex::new(0.0f32, 0.0); 4_800 + delay];
        late.extend_from_slice(&iq);
        let mut ddc = sdrmm_dsp::Ddc::new(FAST_RATE_HZ, INPUT_RATE_HZ, 0.0).expect("rates");
        let mut slow = Vec::new();
        ddc.process(&late, &mut slow);
        let frames = decode(&mut channel(DmrSlots::Both), &slow);
        assert!(
            frames
                .first()
                .is_some_and(|f| f.kind == DvFrameKind::Header && f.crc_verified == Some(true)),
            "delay {delay}: {:?}",
            frames.iter().map(|f| f.kind).collect::<Vec<_>>()
        );
    }
}

#[test]
fn a_simplex_call_keeps_every_burst_on_the_speaker() {
    let call = tx::Call::default();
    let iq = tx::simplex_transmission(&call, INPUT_RATE_HZ);
    let (_, audio) = decode_audio(&iq);
    let voice_frames = 18;
    assert!(
        (audio.len() as isize - (voice_frames * 960) as isize).abs() <= 2,
        "an invented timeslot took bursts off the speaker: {} samples",
        audio.len()
    );
}

fn short_lc_air() -> Vec<Soft> {
    let mut message = [false; 36];
    write_bits(&mut message, 0, 4, 1);
    write_bits(&mut message, 4, 4, 8);
    write_bits(&mut message, 8, 4, 10);
    write_bits(&mut message, 12, 8, 0xA5);
    write_bits(&mut message, 20, 8, 0x5A);
    let crc = crc8_dmr(&message[..28]);
    write_bits(&mut message, 28, 8, u32::from(crc));

    let mut matrix = [[false; 17]; 4];
    for row in 0..3 {
        matrix[row][..12].copy_from_slice(&message[row * 12..(row + 1) * 12]);
        ParityCode::HAMMING_17_12.encode(&mut matrix[row]);
    }
    for column in 0..17 {
        matrix[3][column] = matrix[..3]
            .iter()
            .fold(false, |parity, row| parity ^ row[column]);
    }
    let transmitted: Vec<bool> = (0..17)
        .flat_map(|column| (0..4).map(move |row| matrix[row][column]))
        .collect();
    soften(&transmitted)
}

fn assemble_short_lc(transmitted: &[Soft]) -> Option<DvFrame> {
    let mut decoder = ShortLc::default();
    let mut frame = None;
    for (index, lcss) in [1, 3, 3, 2].into_iter().enumerate() {
        let payload: [Soft; 17] = transmitted[index * 17..(index + 1) * 17]
            .try_into()
            .expect("CACH row");
        frame = decoder.push(lcss, payload).or(frame);
    }
    frame
}

#[test]
fn short_lc_rows_decode_weak_double_errors() {
    let errors = [0, 20, 49, 57];
    assert!(assemble_short_lc(&flipped(&short_lc_air(), &errors, false)).is_none());
    assert!(assemble_short_lc(&flipped(&short_lc_air(), &errors, true)).is_some());
}

#[test]
fn short_lc_reports_activity_on_both_slots() {
    let frame = assemble_short_lc(&short_lc_air()).expect("decoded Short LC");
    assert_eq!(frame.slot_activity.len(), 2);
    assert_eq!(frame.slot_activity[0].activity, "group voice");
    assert_eq!(frame.slot_activity[0].destination_hash, Some(0xA5));
    assert_eq!(frame.slot_activity[1].activity, "individual data");
    assert_eq!(frame.slot_activity[1].destination_hash, Some(0x5A));
}

#[test]
fn noise_decodes_to_nothing() {
    let noise = sdrmm_decoder_test_support::complex_noise(9, 0.5, 400_000);
    assert!(decode(&mut channel(DmrSlots::Both), &noise).is_empty());
}

#[test]
fn retuning_forgets_the_call_in_progress() {
    let call = tx::Call::default();
    let iq = tx::transmission(&call, INPUT_RATE_HZ);
    let mut chan = channel(DmrSlots::Both);
    let mut out = ChannelOutputs::default();
    chan.process(&iq[..iq.len() / 2], &mut out);
    sdrmm_decoder_test_support::retune(&mut chan, &mut ChannelOutputs::default(), || {
        channel(DmrSlots::Both)
    });
    out.reset();
    chan.process(&iq[iq.len() / 2..], &mut out);
    let frames: Vec<DvFrame> = out
        .events
        .iter()
        .map(|event| {
            let Some(frame) = event.read::<DvFrame>() else {
                panic!("unexpected event")
            };
            frame
        })
        .collect();
    assert!(
        frames.iter().all(|f| f.kind != DvFrameKind::Voice),
        "an embedded link control was assembled across the retune: {frames:?}"
    );
}

#[test]
fn a_call_two_decibels_over_the_noise_decodes_every_frame() {
    let call = tx::Call::default();
    let mut clean = vec![Complex::new(0.0f32, 0.0); (INPUT_RATE_HZ * 0.4) as usize];
    clean.extend(tx::transmission(&call, INPUT_RATE_HZ));
    for seed in [100, 102, 104, 106, 108, 110] {
        let iq = sdrmm_decoder_test_support::at_snr(&clean, 2.0, seed);
        let mut decoder = channel(DmrSlots::Both);
        let mut out = ChannelOutputs::default();
        let mut frames = Vec::new();
        for block in iq.chunks(4096) {
            out.reset();
            decoder.process(block, &mut out);
            frames.extend(out.events.drain(..).filter_map(|e| e.read::<DvFrame>()));
        }
        for kind in [
            DvFrameKind::Header,
            DvFrameKind::Voice,
            DvFrameKind::Terminator,
        ] {
            assert!(
                frames.iter().any(|f| f.kind == kind
                    && f.source == Some(call.source)
                    && f.destination == Some(call.destination)),
                "seed {seed}: no {kind:?} in {:?}",
                frames.iter().map(|f| f.kind).collect::<Vec<_>>()
            );
        }
    }
}

#[test]
fn a_call_that_lifts_the_noise_floor_still_decodes_every_frame() {
    let call = tx::Call::default();
    let lead = (INPUT_RATE_HZ * 0.4) as usize;
    let mut led = vec![Complex::new(0.0f32, 0.0); lead];
    led.extend(tx::transmission(&call, INPUT_RATE_HZ));
    for seed in [104, 106, 110, 114] {
        let mut iq = sdrmm_decoder_test_support::complex_noise(0x1157, 0.01, lead);
        iq.extend_from_slice(&sdrmm_decoder_test_support::at_snr(&led, 4.0, seed)[lead..]);
        let mut decoder = channel(DmrSlots::Both);
        let mut out = ChannelOutputs::default();
        let mut frames = Vec::new();
        for block in iq.chunks(4096) {
            out.reset();
            decoder.process(block, &mut out);
            frames.extend(out.events.drain(..).filter_map(|e| e.read::<DvFrame>()));
        }
        for kind in [
            DvFrameKind::Header,
            DvFrameKind::Voice,
            DvFrameKind::Terminator,
        ] {
            assert!(
                frames
                    .iter()
                    .any(|f| f.kind == kind && f.source == Some(call.source)),
                "seed {seed}: no {kind:?} in {:?}",
                frames.iter().map(|f| f.kind).collect::<Vec<_>>()
            );
        }
    }
}

fn keyed_channel(keys: Vec<sdrmm_wire::VoiceKey>) -> Result<DmrChannel, ChannelError> {
    DmrChannel::new(
        ChannelCtx::at(INPUT_RATE_HZ),
        settings(
            ChannelParams::new(
                "dmr",
                &DmrParams {
                    keys,
                    ..DmrParams::default()
                },
            )
            .expect("dmr settings"),
        ),
    )
}

/// Three superframes that open on silence, then speak a tone.
fn spoken_frames() -> Vec<[u8; privacy::FRAME_BYTES]> {
    let tone = natural_half_rate_frames(51).into_iter().map(|bits| {
        let mut packed = [0u8; privacy::FRAME_BYTES];
        for (i, bit) in bits.into_iter().enumerate() {
            packed[i / 8] |= u8::from(bit) << (7 - i % 8);
        }
        packed
    });
    std::iter::repeat_n(privacy::SILENCE, 3)
        .chain(tone)
        .collect()
}

fn clear_tone() -> (f64, f32) {
    let mut decoder = sdrmm_codec::voice::MbeDecoder::half_rate();
    let mut out = ChannelOutputs::default();
    for frame in spoken_frames() {
        let info = blip25_vocoder::halfrate::frame::unpack_natural(&frame);
        let frame = sdrmm_codec::voice::HalfRateFrame {
            info,
            errors: [0; 4],
        };
        decoder.play_half(&frame, &mut Speaker(&mut out));
    }
    let tail = &out.audio_pcm[out.audio_pcm.len() / 3..];
    let (frequency, _) = sdrmm_decoder_test_support::dominant_tone(tail, f64::from(AUDIO_RATE));
    (frequency, sdrmm_decoder_test_support::rms(tail))
}

fn assert_sounds_clear(audio: &[f32]) {
    let (clear_frequency, clear_rms) = clear_tone();
    let rms = sdrmm_decoder_test_support::rms(audio);
    let (frequency, _) = sdrmm_decoder_test_support::dominant_tone(audio, f64::from(AUDIO_RATE));
    assert!(
        (rms - clear_rms).abs() < clear_rms / 4.0,
        "deciphered voice at rms {rms}, the clear call at {clear_rms}"
    );
    assert!(
        (frequency - clear_frequency).abs() < 1.0,
        "deciphered voice at {frequency} Hz, the clear call at {clear_frequency} Hz"
    );
}

const ARC4_KEY: &str = "3c9107e25a";
const AES_256_KEY: &str = "0000000189bfc7516484c74a89e612fffd9ca2db290e725ba437cf9ee85a8fa8";

fn keyed_call(key: &str) -> Vec<Complex<f32>> {
    tx::private_transmission(
        &tx::Call::default(),
        &tx::Privacy::Keyed {
            key_id: 4,
            key: key.to_owned(),
            mi: 0x8BAD_F00D,
            pi_header: true,
        },
        &spoken_frames(),
        INPUT_RATE_HZ,
    )
}

fn key_four(key: &str) -> Vec<sdrmm_wire::VoiceKey> {
    vec![sdrmm_wire::VoiceKey {
        key_id: 4,
        key: key.to_owned(),
    }]
}

#[test]
fn motorola_basic_privacy_is_deciphered_without_a_key() {
    let iq = tx::private_transmission(
        &tx::Call::default(),
        &tx::Privacy::MotorolaBasic(0x2503),
        &spoken_frames(),
        INPUT_RATE_HZ,
    );
    let (frames, audio) = decode_audio(&iq);
    assert!(
        frames
            .iter()
            .any(|frame| frame.cipher.as_deref() == Some("Basic Privacy 4")),
        "the recovered key was never reported: {frames:?}"
    );
    assert_sounds_clear(&audio[audio.len() / 3..]);
}

#[test]
fn keyed_calls_decipher_every_superframe() {
    for (key, name) in [(ARC4_KEY, "ARC4"), (AES_256_KEY, "AES-256")] {
        let channel = keyed_channel(key_four(key)).expect("dmr channel");
        let (frames, audio) = decode_audio_with(channel, &keyed_call(key));
        assert!(
            frames
                .iter()
                .any(|frame| frame.cipher.as_deref() == Some(name) && frame.key_id == Some(4)),
            "{name} was never reported: {frames:?}"
        );
        assert_sounds_clear(&audio[2 * audio.len() / 3..]);
    }
}

#[test]
fn a_mirrored_signal_decodes_like_an_upright_one() {
    let call = tx::Call::default();
    for iq in [
        tx::transmission(&call, INPUT_RATE_HZ),
        tx::simplex_transmission(&call, INPUT_RATE_HZ),
    ] {
        let mirrored: Vec<_> = iq.iter().map(Complex::conj).collect();
        let (upright, _) = decode_audio(&iq);
        let (turned, _) = decode_audio(&mirrored);
        assert!(!upright.is_empty());
        assert_eq!(turned, upright);
    }
}

#[test]
fn hytera_and_kirisun_calls_decipher_every_superframe() {
    for (cipher, key, name, key_id) in [
        (
            tx::VendorCipher::HyteraEnhanced,
            ARC4_KEY,
            "Hytera Enhanced",
            Some(4),
        ),
        (
            tx::VendorCipher::KirisunAdvanced,
            AES_256_KEY,
            "Kirisun Advanced",
            None,
        ),
        (
            tx::VendorCipher::KirisunUniversal,
            AES_256_KEY,
            "Kirisun Universal",
            None,
        ),
    ] {
        let iq = tx::private_transmission(
            &tx::Call::default(),
            &tx::Privacy::Vendor {
                cipher,
                key_id: 4,
                key: key.to_owned(),
                mi: 0x5A_8BAD_F00D,
            },
            &spoken_frames(),
            INPUT_RATE_HZ,
        );
        let channel = keyed_channel(key_four(key)).expect("dmr channel");
        let (frames, audio) = decode_audio_with(channel, &iq);
        assert!(
            frames
                .iter()
                .any(|frame| frame.cipher.as_deref() == Some(name) && frame.key_id == key_id),
            "{name} was never reported: {frames:?}"
        );
        assert_sounds_clear(&audio[2 * audio.len() / 3..]);
    }
}

#[test]
fn a_call_joined_without_its_pi_header_starts_from_late_entry() {
    let frames: Vec<_> = spoken_frames().repeat(2);
    for (key, name) in [(ARC4_KEY, "ARC4"), (AES_256_KEY, "AES-256")] {
        let iq = tx::private_transmission(
            &tx::Call::default(),
            &tx::Privacy::Keyed {
                key_id: 4,
                key: key.to_owned(),
                mi: 0x8BAD_F00D,
                pi_header: false,
            },
            &frames,
            INPUT_RATE_HZ,
        );
        let channel = keyed_channel(key_four(key)).expect("dmr channel");
        let (decoded, audio) = decode_audio_with(channel, &iq);
        assert!(
            decoded
                .iter()
                .any(|frame| frame.cipher.as_deref() == Some(name)),
            "{name} was never taken up: {decoded:?}"
        );
        assert!(audio[..audio.len() / 6].iter().all(|&sample| sample == 0.0));
        assert_sounds_clear(&audio[2 * audio.len() / 3..]);
    }
}

#[test]
fn late_entry_waits_when_two_keys_fit() {
    let iq = tx::private_transmission(
        &tx::Call::default(),
        &tx::Privacy::Keyed {
            key_id: 4,
            key: ARC4_KEY.to_owned(),
            mi: 0x8BAD_F00D,
            pi_header: false,
        },
        &spoken_frames().repeat(2),
        INPUT_RATE_HZ,
    );
    let mut keys = key_four(ARC4_KEY);
    keys.push(sdrmm_wire::VoiceKey {
        key_id: 5,
        key: "0102030405".to_owned(),
    });
    let channel = keyed_channel(keys).expect("dmr channel");
    let (_, audio) = decode_audio_with(channel, &iq);
    assert!(audio.iter().all(|&sample| sample == 0.0));
}

#[test]
fn a_keyed_call_stays_muted_without_its_key() {
    let keys = vec![sdrmm_wire::VoiceKey {
        key_id: 5,
        key: ARC4_KEY.to_owned(),
    }];
    let (frames, audio) = decode_audio_with(
        keyed_channel(keys).expect("dmr channel"),
        &keyed_call(ARC4_KEY),
    );
    assert!(frames.iter().all(|frame| frame.cipher.is_none()));
    assert!(!audio.is_empty());
    assert!(audio.iter().all(|&sample| sample == 0.0));
}

#[test]
fn a_key_of_the_wrong_length_is_refused() {
    let keys = vec![sdrmm_wire::VoiceKey {
        key_id: 1,
        key: "3c9107e2".to_owned(),
    }];
    assert!(matches!(
        keyed_channel(keys),
        Err(ChannelError::InvalidSettings(_))
    ));
}

#[test]
fn a_followed_call_plays_through_the_trunks_vocoder_chip() {
    let calls = ChannelParams::new(
        "dmr",
        &sdrmm_wire::TrunkCallSettings {
            vocoder: Some("/dev/ttyUSB0".to_owned()),
            ..sdrmm_wire::TrunkCallSettings::default()
        },
    )
    .expect("call settings");
    let params: DmrParams = trunk::follow(Some(2), &calls)
        .expect("follow")
        .parse()
        .expect("dmr params");
    assert_eq!(params.vocoder.as_deref(), Some("/dev/ttyUSB0"));
    assert_eq!(params.slots, DmrSlots::Two);
}

#[test]
fn a_vocoder_chip_needs_chip_support_in_the_build() {
    let settings = sdrmm_decoder::default_settings("dmr").map(|mut settings| {
        settings.params = ChannelParams::of(&DmrParams {
            vocoder: Some("/dev/ttyUSB0".to_owned()),
            ..DmrParams::default()
        })
        .expect("dmr params");
        settings
    });
    let error = sdrmm_decoder::create(
        sdrmm_decoder::ChannelCtx::at(super::INPUT_RATE_HZ),
        &settings.expect("dmr settings"),
    )
    .err()
    .expect("no chip support installed in tests");
    assert!(matches!(error, ChannelError::Unsupported(_)), "{error}");
}

/// Decodes `iq` and a second of hiss after it, so a lost call has time to be noticed.
fn decode_then_hiss(iq: &[Complex<f32>]) -> (Vec<DvFrame>, u32) {
    let mut chan = sdrmm_decoder_test_support::Tallied::new(channel(DmrSlots::Both));
    let mut iq = iq.to_vec();
    iq.extend(sdrmm_decoder_test_support::complex_noise(
        0x7a11,
        0.5,
        INPUT_RATE_HZ as usize,
    ));
    let frames = decode(&mut chan, &iq);
    (frames, chan.losses().rejected())
}

fn terminators(frames: &[DvFrame], slot: u8) -> usize {
    frames
        .iter()
        .filter(|frame| frame.kind == DvFrameKind::Terminator && frame.slot == Some(slot))
        .count()
}

fn without_terminator(call: &tx::Call) -> Vec<Vec<bool>> {
    let mut bursts = tx::call_bursts(call);
    bursts.pop();
    bursts
}

#[test]
fn a_call_that_ends_with_its_terminator_counts_nothing() {
    let call = tx::Call::default();
    for iq in [
        tx::transmission(&call, INPUT_RATE_HZ),
        tx::repeater_slots(&tx::call_bursts(&call), &[], INPUT_RATE_HZ),
    ] {
        let (frames, rejected) = decode_then_hiss(&iq);
        assert_eq!(terminators(&frames, 1), 1);
        assert_eq!(rejected, 0);
    }
}

#[test]
fn a_lost_terminator_is_counted_once() {
    let iq = tx::repeater_slots(
        &without_terminator(&tx::Call::default()),
        &[],
        INPUT_RATE_HZ,
    );
    let (frames, rejected) = decode_then_hiss(&iq);
    assert_eq!(terminators(&frames, 1), 0);
    assert_eq!(rejected, 1);
}

#[test]
fn a_new_call_over_one_that_lost_its_terminator_counts_the_lost_one() {
    let call = tx::Call::default();
    let mut bursts = without_terminator(&call);
    bursts.extend(tx::call_bursts(&call));
    let (frames, rejected) = decode_then_hiss(&tx::repeater_slots(&bursts, &[], INPUT_RATE_HZ));
    assert_eq!(terminators(&frames, 1), 1);
    assert_eq!(rejected, 1);
}

#[test]
fn each_slot_keeps_its_own_call() {
    let first = tx::Call::default();
    let second = tx::Call {
        destination: 202,
        source: 2_000_002,
        ..tx::Call::default()
    };
    let mut long = tx::call_bursts(&second);
    let terminator = long.split_off(long.len() - 1);
    let superframe = long[1..].to_vec();
    for _ in 0..3 {
        long.extend_from_slice(&superframe);
    }
    long.extend(terminator);
    let iq = tx::repeater_slots(&without_terminator(&first), &long, INPUT_RATE_HZ);
    let (frames, rejected) = decode_then_hiss(&iq);
    assert_eq!(terminators(&frames, 2), 1);
    assert_eq!(rejected, 1, "slot 2 talking kept slot 1's lost call open");

    let iq = tx::repeater_slots(&tx::call_bursts(&first), &long, INPUT_RATE_HZ);
    assert_eq!(decode_then_hiss(&iq).1, 0);
}

#[test]
fn a_late_terminator_is_not_counted_twice() {
    let call = tx::Call::default();
    let idle = |bursts: usize| {
        let mut late = tx::call_bursts(&call);
        let terminator = late.split_off(late.len() - 1);
        late.extend(std::iter::repeat_n(filler(264, 7), bursts));
        late.extend(terminator);
        decode_then_hiss(&tx::repeater_slots(&late, &[], INPUT_RATE_HZ))
    };
    let (frames, rejected) = idle(2);
    assert_eq!((terminators(&frames, 1), rejected), (1, 0));
    let (frames, rejected) = idle(12);
    assert_eq!((terminators(&frames, 1), rejected), (1, 1));
}
