use num_complex::Complex;

use super::{BroadcastStatus, HdRadioParams, play_iq, recorded_packets};
use crate::hd_radio::{
    frame::Shape,
    layout::{BLOCK, BLOCKS, DIVERSITY_FRAMES, PAIRS, SYMBOL, lanes, main},
    receiver::{Logical, Receiver},
    transmit::{
        Station,
        layer2::{PCI_AUDIO, Pdu, frame, pids, psd},
    },
};

const FRAMES: usize = 5;
/// Samples before the first block, so the receiver finds where blocks start.
const LEAD_IN: usize = 777;
/// HD1 rides P1, HD2 Rock P2, HD3 Jazz P3.
const P1_PROGRAM: (u8, u8, &str) = (0, 0, "Iron Man");
const P2_PROGRAM: (u8, u8, &str) = (1, 5, "Paranoid");
const P3_PROGRAM: (u8, u8, &str) = (2, 14, "Blue Train");
const P2_PACKETS: usize = 4;

fn audio(shape: Shape, program: (u8, u8, &str), sequence: usize, packets: &[&[u8]]) -> Vec<u8> {
    let (number, program_type, title) = program;
    let psd = psd(number, title);
    let pdu = Pdu {
        program: number,
        program_type,
        sequence: sequence as u8,
        psd: &psd,
        packets,
    };
    frame(shape, PCI_AUDIO, &[pdu])
}

/// One recorded packet in each P1 frame, four in each P2 frame, one in each P3 frame.
fn station(psmi: u8) -> Station {
    let recorded = recorded_packets();
    let packet = |n: usize| recorded[n % recorded.len()].as_slice();
    let main = main(psmi);
    let p1 = (0..(FRAMES + DIVERSITY_FRAMES) * PAIRS)
        .map(|n| audio(Shape::sized(main.p1_bits), P1_PROGRAM, n, &[packet(n)]))
        .collect();
    let p2 = (0..FRAMES)
        .map(|n| {
            let packets: Vec<&[u8]> = (0..P2_PACKETS).map(|i| packet(n + i)).collect();
            audio(
                Shape::sized(main.p2_bits),
                P2_PROGRAM,
                n * P2_PACKETS,
                &packets,
            )
        })
        .collect();
    let p3 = lanes(psmi)[0].map_or_else(Vec::new, |lane| {
        (0..FRAMES * PAIRS)
            .map(|n| audio(Shape::lane(lane), P3_PROGRAM, n, &[packet(n)]))
            .collect()
    });
    Station {
        psmi,
        p1,
        p2,
        lanes: [p3, Vec::new()],
        pids: pids("WSYN", 4242),
    }
}

fn on_air(station: &Station) -> Vec<Complex<f32>> {
    let mut iq = vec![Complex::default(); LEAD_IN];
    iq.extend(station.iq());
    iq
}

/// Runs the receiver over the station; returns it with every packet each logical channel
/// brought, with its program.
fn receive(station: &Station) -> (Receiver, Vec<(Logical, usize, Vec<u8>)>) {
    let iq = on_air(station);
    let mut receiver = Receiver::new();
    let mut heard = Vec::new();
    let mut rest = iq.as_slice();
    while !rest.is_empty() {
        let (taken, block) = receiver.push(rest);
        rest = &rest[taken..];
        let Some(block) = block else { continue };
        let channels = [
            (block.p1, Logical::P1),
            (block.p2, Logical::P2),
            (block.extended[0], Logical::Lane(0)),
            (block.extended[1], Logical::Lane(1)),
        ];
        for (decoded, channel) in channels {
            if decoded == Some(true) {
                let frame = receiver.logical(channel);
                heard.extend(
                    frame
                        .packets()
                        .map(|(program, packet)| (channel, program, packet.to_vec())),
                );
            }
        }
    }
    (receiver, heard)
}

fn on(heard: &[(Logical, usize, Vec<u8>)], channel: Logical) -> Vec<(usize, &[u8])> {
    heard
        .iter()
        .filter(|(from, ..)| *from == channel)
        .map(|(_, program, packet)| (*program, packet.as_slice()))
        .collect()
}

fn check_program(receiver: &Receiver, heard: &[(usize, &[u8])], program: (u8, u8, &str)) {
    let (number, program_type, title) = program;
    let recorded = recorded_packets();
    assert!(
        heard
            .iter()
            .all(|(heard_program, _)| *heard_program == usize::from(number))
    );
    assert!(
        heard
            .iter()
            .all(|(_, packet)| recorded.iter().any(|sent| sent == packet))
    );
    let listed = receiver.program(usize::from(number)).expect("heard");
    assert_eq!(listed.program_type, program_type);
    assert_eq!(
        receiver.now_playing(usize::from(number)).as_deref(),
        Some(title)
    );
}

fn check(psmi: u8) {
    let station = station(psmi);
    let (receiver, heard) = receive(&station);
    assert!(receiver.locked(), "MP{psmi}");
    assert_eq!(receiver.service_mode(), psmi);
    assert_eq!(receiver.station.call_sign.as_deref(), Some("WSYN-FM"));
    assert_eq!(
        (receiver.p1_bad, receiver.p2_bad, receiver.extended_bad),
        (0, 0, 0),
        "MP{psmi}"
    );
    assert!(
        receiver.p1_combined(),
        "MP{psmi}: the last P1 frame had one copy"
    );
    let p1 = on(&heard, Logical::P1);
    assert!(
        p1.len() >= (FRAMES - 1) * PAIRS,
        "MP{psmi}: {} P1 packets",
        p1.len()
    );
    check_program(&receiver, &p1, P1_PROGRAM);
    let p2 = on(&heard, Logical::P2);
    assert!(
        p2.len() >= (FRAMES - 2) * P2_PACKETS,
        "MP{psmi}: {} P2 packets",
        p2.len()
    );
    check_program(&receiver, &p2, P2_PROGRAM);
    let p3 = on(&heard, Logical::Lane(0));
    if psmi == 5 {
        assert!(p3.len() >= 3, "MP5: {} P3 packets", p3.len());
        check_program(&receiver, &p3, P3_PROGRAM);
    } else {
        assert!(p3.is_empty());
    }
    assert!(on(&heard, Logical::Lane(1)).is_empty());
}

#[test]
fn mp5_carries_p1_twice_beside_p2_and_p3() {
    check(5);
}

#[test]
fn mp6_carries_p1_twice_beside_p2() {
    check(6);
}

fn feed(receiver: &mut Receiver, mut iq: &[Complex<f32>]) {
    while !iq.is_empty() {
        let (taken, _) = receiver.push(iq);
        iq = &iq[taken..];
    }
}

#[test]
fn a_locked_mp5_receiver_decodes_without_allocating() {
    let iq = on_air(&station(5));
    let (warm, rest) = iq.split_at(iq.len() - BLOCKS * BLOCK * SYMBOL);
    let mut receiver = Receiver::new();
    feed(&mut receiver, warm);
    assert!(receiver.locked());
    let before = (receiver.p1_ok, receiver.p2_ok, receiver.extended_ok);
    sdrmm_test_support::assert_no_alloc("an MP5 frame", || feed(&mut receiver, rest));
    assert_eq!(receiver.p1_ok, before.0 + PAIRS as u32);
    assert_eq!(receiver.p2_ok, before.1 + 1);
    assert_eq!(receiver.extended_ok, before.2 + PAIRS as u32);
}

#[test]
fn hd1_plays_from_mp6_and_hd2_from_its_p2() {
    let iq = on_air(&station(6));
    let (status, pcm): (BroadcastStatus, Vec<f32>) = play_iq(HdRadioParams::default(), &iq, 16);
    assert_eq!(status.transmission_mode.as_deref(), Some("mp6"));
    assert_eq!(status.label.as_deref(), Some("HD1"));
    assert_eq!((status.audio_error, status.audio_frames_bad), (None, 0));
    assert!(
        status.audio_frames_ok >= 16,
        "{} frames",
        status.audio_frames_ok
    );
    assert!(pcm.iter().any(|v| v.abs() > 0.01));
    assert!(status.services.iter().any(|service| service.id == 1));
    let (status, _): (BroadcastStatus, Vec<f32>) = play_iq(
        HdRadioParams {
            service: Some(1),
            ..HdRadioParams::default()
        },
        &iq,
        8,
    );
    assert_eq!(status.dynamic_label.as_deref(), Some(P2_PROGRAM.2));
    assert!(
        status.audio_frames_ok >= 8,
        "{} frames",
        status.audio_frames_ok
    );
    assert!(status.bitrate_kbps.is_some_and(|kbps| kbps > 0));
}
