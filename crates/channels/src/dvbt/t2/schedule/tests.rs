use super::*;
use crate::dvbt::t2::{Coding, Frame, Rate, rf_tests, tests::encode};
use sdrmm_modem::dvb::bb::crc8;

fn payload(coding: Coding, index: usize) -> (Vec<bool>, [u8; PACKET]) {
    let mut packet = [index as u8; PACKET];
    packet[..4].copy_from_slice(&[0x47, 0x01, 0x23, 0x10 | index as u8]);
    let mut header = [0xf0, 0, 0, 0, 0x05, 0xd8, 0, 0, 0, 0];
    header[9] = crc8(&header[..9]) ^ 1;
    let mut message: Vec<_> = header
        .iter()
        .chain(&packet[1..])
        .flat_map(|&byte| (0..8).rev().map(move |bit| byte >> bit & 1 != 0))
        .collect();
    message.resize(coding.message(), false);
    (message, packet)
}

fn configuration(time_length: usize, across: bool, kind: u8) -> (Pre, Post, Plp) {
    let mut pre = rf_tests::pre(2048, 1, false);
    pre.frames = 4;
    let plp = Plp {
        id: 7,
        kind,
        payload: 3,
        first_frame: 0,
        group: 0,
        coding: Coding {
            frame: Frame::Short,
            rate: Rate::R1_2,
            constellation: Constellation::Qpsk,
            rotated: false,
            lite: false,
        },
        max_blocks: 5,
        frame_interval: 1,
        time_length,
        time_across_frames: across,
        inband_a: false,
        inband_b: false,
        mode: 2,
        start: 17,
        blocks: 5,
    };
    let mut post = Post {
        subslices: if kind == 2 { 3 } else { 1 },
        frame: 0,
        subslice_interval: 22000,
        type2_start: 17,
        fef_length: 0,
        fef_interval: 0,
        plps: [None; 256],
        count: 1,
    };
    post.plps[0] = Some(plp);
    (pre, post, plp)
}

fn transmitted(plp: Plp) -> (Vec<Complex<f32>>, Vec<[u8; PACKET]>) {
    let groups = if plp.time_across_frames {
        1
    } else {
        plp.time_length.max(1)
    };
    let mut signal = Vec::new();
    let mut expected = Vec::new();
    let mut counter = 0;
    for group in 0..groups {
        let blocks = interleave::time_block_size(plp.blocks, groups, group).unwrap();
        let mut source = Vec::new();
        for block in 0..blocks {
            let (message, packet) = payload(plp.coding, counter);
            let shift_index = if plp.time_length == 0 { 0 } else { block };
            source.extend(encode(plp.coding, &message, shift_index));
            expected.push(packet);
            counter += 1;
        }
        if plp.time_length == 0 {
            signal.extend(source);
        } else {
            let rows = plp.coding.cells() / 5;
            for row in 0..rows {
                for column in 0..blocks * 5 {
                    signal.push(source[column * rows + row]);
                }
            }
        }
    }
    (signal, expected)
}

#[test]
fn type1_type2_and_interframe_schedules_recover_only_selected_cells() {
    let mut scheduler = Scheduler::new(false).unwrap();
    for (length, across, kind) in [
        (0, false, 1),
        (1, false, 1),
        (3, false, 2),
        (8, false, 2),
        (2, true, 2),
    ] {
        scheduler.reset();
        let (pre, mut post, plp) = configuration(length, across, kind);
        let (signal, expected) = transmitted(plp);
        let frames = plp.interleaving_frames();
        let mut packets = Vec::with_capacity(1024);
        for frame in 0..frames {
            post.frame = frame;
            scheduler.begin(pre, &post, Some(7)).unwrap();
            let per_frame = signal.len() / frames;
            let per_slice = per_frame / post.subslices;
            let mut cells =
                vec![
                    Complex::new(99.0, 99.0);
                    plp.start + (post.subslices - 1) * post.subslice_interval + per_slice + 37
                ];
            for slice in 0..post.subslices {
                let from = frame * per_frame + slice * per_slice;
                let start = plp.start + slice * post.subslice_interval;
                cells[start..start + per_slice].copy_from_slice(&signal[from..from + per_slice]);
            }
            let gains = [1.0; 137];
            for (chunk, data) in cells.chunks(137).enumerate() {
                scheduler
                    .push(chunk * 137, data, &gains[..data.len()], 0.01, &mut packets)
                    .unwrap();
            }
            scheduler.end().unwrap();
        }
        scheduler.finish(0.01, &mut packets);
        assert_eq!(
            packets,
            expected,
            "length={length} across={across} kind={kind} {:?}",
            scheduler.report()
        );
    }
}

#[test]
fn missing_slices_and_missing_interleaving_frames_are_reported() {
    let mut scheduler = Scheduler::new(false).unwrap();
    let (pre, mut post, _) = configuration(2, true, 2);
    post.frame = 1;
    assert_eq!(
        scheduler.begin(pre, &post, None),
        Err(DecodeError::Discontinuity)
    );
    post.frame = 0;
    scheduler.begin(pre, &post, None).unwrap();
    assert_eq!(scheduler.end(), Err(DecodeError::Discontinuity));
    assert_eq!(scheduler.begin(pre, &post, Some(99)), Err(DecodeError::Plp));
}

#[test]
fn time_blocks_fill_the_whole_interleaving_memory() {
    let mut scheduler = Scheduler::new(false).unwrap();
    let (pre, mut post, mut plp) = configuration(1, false, 1);
    plp.coding = Coding {
        frame: Frame::Normal,
        rate: Rate::R2_3,
        constellation: Constellation::Qam256,
        rotated: true,
        lite: false,
    };
    for (blocks, outcome) in [(68, Ok(())), (69, Err(DecodeError::Capacity))] {
        plp.blocks = blocks;
        plp.max_blocks = blocks;
        post.plps[0] = Some(plp);
        assert_eq!(
            scheduler.begin(pre, &post, None),
            outcome,
            "{blocks} blocks"
        );
    }
}

fn noise(count: usize) -> Vec<Complex<f32>> {
    let mut state = 0x2545_f491_u32;
    (0..count)
        .map(|_| {
            let mut next = || {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as f32 / u32::MAX as f32 - 0.5
            };
            Complex::new(next(), next())
        })
        .collect()
}

fn one_frame(plp: Plp, cells: &[Complex<f32>]) -> Vec<Complex<f32>> {
    let mut frame = vec![Complex::default(); plp.start + cells.len()];
    frame[plp.start..].copy_from_slice(cells);
    frame
}

#[test]
fn a_time_interleaving_block_decodes_across_the_symbols_after_it() {
    let mut scheduler = Scheduler::new(false).unwrap();
    let (pre, mut post, plp) = configuration(1, false, 1);
    let (signal, expected) = transmitted(plp);
    let mut packets = Vec::with_capacity(64);
    let mut arrivals = Vec::new();
    for frame in 0..2 {
        post.frame = frame;
        scheduler.begin(pre, &post, Some(7)).unwrap();
        let cells = one_frame(plp, &signal);
        let gains = vec![1.0; 137];
        for (chunk, data) in cells.chunks(137).enumerate() {
            let before = packets.len();
            scheduler
                .push(chunk * 137, data, &gains[..data.len()], 0.01, &mut packets)
                .unwrap();
            arrivals.push(packets.len() - before);
        }
        scheduler.end().unwrap();
    }
    assert_eq!(packets[..expected.len()], expected[..]);
    assert!(arrivals.iter().all(|&count| count <= 1), "{arrivals:?}");
}

#[test]
fn a_block_of_noise_stops_decoding_after_its_first_failures() {
    let mut scheduler = Scheduler::new(false).unwrap();
    let (pre, mut post, mut plp) = configuration(1, false, 1);
    plp.blocks = 12;
    plp.max_blocks = 12;
    post.plps[0] = Some(plp);
    scheduler.begin(pre, &post, Some(7)).unwrap();
    let cells = one_frame(plp, &noise(12 * plp.coding.cells()));
    let gains = vec![1.0; cells.len()];
    let mut packets = Vec::new();
    scheduler
        .push(0, &cells, &gains, 0.01, &mut packets)
        .unwrap();
    assert_eq!(scheduler.queued, 12);
    for _ in 0..HOPELESS {
        scheduler.push(0, &[], &[], 0.01, &mut packets).unwrap();
    }
    assert_eq!(scheduler.next_block, scheduler.queued);
    assert_eq!(scheduler.report().blocks, 0);
    assert_eq!(scheduler.report().errors, 12);
    assert!(packets.is_empty());
}
