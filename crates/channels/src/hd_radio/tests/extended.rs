use num_complex::Complex;

use super::{BroadcastStatus, HdRadioParams, play_iq, recorded_packets};
use crate::hd_radio::{
    frame::Shape,
    layout::{BLOCKS, LANES, lanes},
    receiver::Receiver,
    transmit::{
        Station,
        layer2::{PCI_AUDIO, Pdu, frame, pids, psd},
    },
};

const P1_FRAMES: usize = 3;
/// Samples before the first block, so the receiver finds where blocks start.
const LEAD_IN: usize = 777;
const HD1_PACKETS: usize = 4;
/// The program and type each extended lane carries in these tests: HD3 Jazz, HD4 Classical.
const LANE_PROGRAMS: [(u8, u8); LANES] = [(2, 14), (3, 15)];
const TITLES: [&str; LANES] = ["Blue Train", "Goldberg"];

/// The packet lane `lane`'s `index`th frame carries: a recorded HDC packet where it fits,
/// else bytes that only have to come back.
fn lane_packet(psmi: u8, lane: usize, index: usize, recorded: &[Vec<u8>]) -> Vec<u8> {
    let narrow = lanes(psmi)[lane].is_some_and(|lane| lane.partitions == 1);
    if narrow {
        (0..150).map(|i| (i + index) as u8).collect()
    } else {
        recorded[index % recorded.len()].clone()
    }
}

fn station(psmi: u8) -> Station {
    let recorded = recorded_packets();
    let p1 = (0..P1_FRAMES)
        .map(|n| {
            let packets: Vec<&[u8]> = recorded[..HD1_PACKETS].iter().map(Vec::as_slice).collect();
            let pdu = Pdu {
                program: 0,
                program_type: 0,
                sequence: (n * HD1_PACKETS) as u8,
                psd: &[],
                packets: &packets,
            };
            frame(Shape::P1, PCI_AUDIO, &[pdu])
        })
        .collect();
    let pairs = P1_FRAMES * BLOCKS / 2;
    let lanes = std::array::from_fn(|lane| {
        let Some(shape) = lanes(psmi)[lane] else {
            return Vec::new();
        };
        let (program, program_type) = LANE_PROGRAMS[lane];
        let psd = psd(program, TITLES[lane]);
        (0..pairs)
            .map(|index| {
                let packet = lane_packet(psmi, lane, index, &recorded);
                let pdu = Pdu {
                    program,
                    program_type,
                    sequence: index as u8,
                    psd: &psd,
                    packets: &[&packet],
                };
                frame(Shape::lane(shape), PCI_AUDIO, &[pdu])
            })
            .collect()
    });
    Station {
        psmi,
        p1,
        p2: Vec::new(),
        lanes,
        pids: pids("WSYN", 4242),
    }
}

fn on_air(station: &Station) -> Vec<Complex<f32>> {
    let mut iq = vec![Complex::default(); LEAD_IN];
    iq.extend(station.iq());
    iq
}

/// Each packet a lane brought, with its program.
type Heard = Vec<(usize, Vec<u8>)>;

/// Runs the receiver over the station; returns it with every packet each lane brought.
fn receive(station: &Station) -> (Receiver, [Heard; LANES]) {
    let iq = on_air(station);
    let mut receiver = Receiver::new();
    let mut heard: [Heard; LANES] = Default::default();
    let mut rest = iq.as_slice();
    while !rest.is_empty() {
        let (taken, block) = receiver.push(rest);
        rest = &rest[taken..];
        let Some(block) = block else { continue };
        for (lane, decoded) in block.extended.iter().enumerate() {
            if *decoded == Some(true) {
                heard[lane].extend(
                    receiver.lanes[lane]
                        .packets()
                        .map(|(program, packet)| (program, packet.to_vec())),
                );
            }
        }
    }
    (receiver, heard)
}

fn check_lanes(psmi: u8) {
    let station = station(psmi);
    let (receiver, heard) = receive(&station);
    assert!(receiver.locked(), "MP{psmi}");
    assert_eq!(receiver.service_mode(), psmi);
    assert_eq!(receiver.station.call_sign.as_deref(), Some("WSYN-FM"));
    assert_eq!((receiver.p1_bad, receiver.extended_bad), (0, 0), "MP{psmi}");
    assert!(
        receiver.p1_ok >= 1,
        "MP{psmi}: {} P1 frames",
        receiver.p1_ok
    );
    assert_eq!(receiver.frame.packets().count(), HD1_PACKETS);
    let recorded = recorded_packets();
    for (lane, shape) in lanes(psmi).iter().enumerate() {
        let (program, program_type) = LANE_PROGRAMS[lane];
        if shape.is_none() {
            assert!(heard[lane].is_empty());
            continue;
        }
        assert!(
            heard[lane].len() >= 3,
            "MP{psmi} lane {lane}: {} packets",
            heard[lane].len()
        );
        let sent: Vec<Vec<u8>> = (0..P1_FRAMES * BLOCKS / 2)
            .map(|index| lane_packet(psmi, lane, index, &recorded))
            .collect();
        for (heard_program, packet) in &heard[lane] {
            assert_eq!(*heard_program, usize::from(program));
            assert!(
                sent.contains(packet),
                "MP{psmi} lane {lane}: a packet not sent"
            );
        }
        let heard_program = receiver.program(usize::from(program)).expect("heard");
        assert_eq!(heard_program.program_type, program_type);
        assert_eq!(
            receiver.now_playing(usize::from(program)).as_deref(),
            Some(TITLES[lane])
        );
        assert_eq!(receiver.lanes[lane].packets_bad, 0);
    }
}

#[test]
fn mp2_carries_p3_in_one_extended_partition() {
    check_lanes(2);
}

#[test]
fn mp3_carries_p3_in_two_extended_partitions() {
    check_lanes(3);
}

#[test]
fn mp11_carries_p3_and_p4() {
    check_lanes(11);
}

/// What the frames cut off by the end of the station say, if a status still counts them. No
/// packet is lost before: `check_lanes` holds the lanes to that.
const OFF_AIR: &str = "HDC packets lost";

#[test]
fn a_program_on_p3_plays_and_is_listed() {
    let iq = on_air(&station(3));
    let (status, _): (BroadcastStatus, Vec<f32>) = play_iq(
        HdRadioParams {
            service: Some(2),
            ..HdRadioParams::default()
        },
        &iq,
        6,
    );
    assert_eq!(status.transmission_mode.as_deref(), Some("mp3"));
    assert_eq!(status.label.as_deref(), Some("HD3 Jazz"));
    assert_eq!(status.dynamic_label.as_deref(), Some(TITLES[0]));
    assert!(status.services.iter().any(|service| service.label == "HD1"));
    assert!(
        matches!(status.audio_error.as_deref(), None | Some(OFF_AIR)),
        "{:?}",
        status.audio_error
    );
    assert!(
        status.audio_frames_ok >= 6,
        "{} frames",
        status.audio_frames_ok
    );
    assert!(status.bitrate_kbps.is_some_and(|kbps| kbps > 0));
}
