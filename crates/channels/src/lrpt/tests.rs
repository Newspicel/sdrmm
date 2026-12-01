use crate::lrpt::LrptImage;
use crate::lrpt::LrptMode;
use crate::lrpt::LrptParams;
use num_complex::Complex;
use sdrmm_wire::ChannelParams;

use super::{
    image::{BLUE_APID, Imagery, Placement, RED_APID, WIDTH},
    jpeg::{Block, MCU_PIXELS, MCUS_PER_PACKET, McuDecoder},
    link::{IMAGE_VCID, deframer, depacketizer},
    *,
};
use crate::synth::{
    self,
    lrpt::{Cadu, DEFAULT_APIDS, QUALITY, Scene, cadus, encode_mcus, modulate, packets},
};
use sdrmm_decoder::VideoPicture;
use sdrmm_decoder_test_support::{at_snr, complex_noise, settings};
use sdrmm_modem::ccsds::{CODED_BITS, PairMap, VCDU_BYTES, VcduHeader, conv_code};

const RATE: f64 = INPUT_RATE_HZ;
const BLOCKS: [usize; 5] = [4_096, 1, 997, 65_536, 12_288];
const ROWS: u16 = 3;

fn channel(mode: LrptMode) -> LrptChannel {
    LrptChannel::new(
        ChannelCtx::at(RATE),
        settings(ChannelParams::new("lrpt", &LrptParams { mode }).expect("lrpt settings")),
    )
    .expect("builds")
}

#[derive(Default)]
struct Received {
    images: Vec<DecodedImage>,
    events: Vec<LrptImage>,
    progress: usize,
}

fn run(chan: &mut impl Channel, iq: &[Complex<f32>], lens: &[usize], received: &mut Received) {
    let mut out = ChannelOutputs::default();
    let mut at = 0;
    for len in lens.iter().cycle() {
        if at >= iq.len() {
            break;
        }
        let end = (at + len).min(iq.len());
        out.reset();
        chan.process(&iq[at..end], &mut out);
        received.take(&mut out);
        at = end;
    }
}

impl Received {
    fn take(&mut self, out: &mut ChannelOutputs) {
        out.drain_live(|_| self.progress += 1);
        self.images.extend(out.drain_images());
        for event in out.events.drain(..) {
            self.events.push(
                event
                    .read::<LrptImage>()
                    .unwrap_or_else(|| panic!("unexpected event {event:?}")),
            );
        }
    }
}

fn with_tail(mut iq: Vec<Complex<f32>>) -> Vec<Complex<f32>> {
    iq.extend(sdrmm_modem::synth::silence((2.5 * RATE) as usize));
    iq
}

fn decode(mode: LrptMode, iq: &[Complex<f32>], lens: &[usize]) -> Received {
    let mut chan = channel(mode);
    let mut received = Received::default();
    run(&mut chan, iq, lens, &mut received);
    received
}

fn single(received: Received) -> (DecodedImage, LrptImage) {
    assert_eq!(received.images.len(), 1, "expected one picture");
    assert_eq!(received.events.len(), 1, "expected one event");
    let image = received.images.into_iter().next().expect("one image");
    let event = received.events.into_iter().next().expect("one event");
    (image, event)
}

fn composite_error(scene: &Scene, got: &VideoPicture, rows: std::ops::Range<usize>) -> f64 {
    let red = scene.plane(RED_APID).expect("red channel");
    let blue = scene.plane(BLUE_APID).expect("blue channel");
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for index in rows.start * 8 * WIDTH..rows.end * 8 * WIDTH {
        let want = [red[index], red[index], blue[index]];
        for (channel, wanted) in want.into_iter().enumerate() {
            sum += f64::from(got.rgb[index * 3 + channel].abs_diff(wanted));
            count += 1;
        }
    }
    sum / count as f64
}

fn scene_cadus(apids: &[u16], rows: u16) -> (Scene, Vec<Cadu>) {
    let scene = Scene::new(apids, rows);
    let frames = cadus(&packets(&scene, QUALITY, 16_300));
    (scene, frames)
}

#[test]
fn every_mode_decodes_the_full_chain() {
    for mode in LrptMode::ALL {
        let (scene, frames) = scene_cadus(&DEFAULT_APIDS, ROWS);
        let iq = with_tail(modulate(mode, &frames, RATE));
        let received = decode(mode, &iq, &BLOCKS);
        assert!(received.progress > 1, "{mode:?} sent no progress");
        let (image, event) = single(received);
        assert_eq!(image.picture.width as usize, WIDTH);
        assert_eq!(image.lines, ROWS * 8, "{mode:?}");
        assert!(image.complete);
        assert_eq!(image.mode, "LRPT 221");
        assert_eq!(event.apids, DEFAULT_APIDS.to_vec());
        assert_eq!(event.packets_lost, 0, "{mode:?}");
        assert_eq!(event.frames_failed, 0, "{mode:?}");
        assert!(event.frames as usize >= frames.len() - 3, "{mode:?}");
        let error = composite_error(&scene, &image.picture, 0..usize::from(ROWS));
        assert!(error < 3.0, "{mode:?} mean error {error}");
    }
}

#[test]
fn ragged_blocks_give_the_same_picture() {
    let iq = with_tail(synth::lrpt::transmission(LrptMode::Oqpsk72, 2, RATE));
    let (whole, _) = single(decode(LrptMode::Oqpsk72, &iq, &[4_096]));
    let (ragged, _) = single(decode(LrptMode::Oqpsk72, &iq, &BLOCKS));
    assert_eq!(whole, ragged);
}

#[test]
fn noise_and_doppler_still_decode() {
    for (mode, doppler) in [
        (LrptMode::Oqpsk72, 5_000.0),
        (LrptMode::Qpsk72, -5_000.0),
        (LrptMode::Oqpsk80, 3_000.0),
    ] {
        let (scene, frames) = scene_cadus(&DEFAULT_APIDS, 2);
        let mut iq = modulate(mode, &frames, RATE);
        sdrmm_modem::synth::shift(&mut iq, doppler, RATE);
        let iq = with_tail(at_snr(&iq, 3.0, 9));
        let (image, event) = single(decode(mode, &iq, &BLOCKS));
        assert_eq!(image.lines, 16, "{mode:?}");
        assert_eq!(event.packets_lost, 0, "{mode:?}");
        let error = composite_error(&scene, &image.picture, 0..2);
        assert!(error < 4.0, "{mode:?} mean error {error}");
    }
}

#[test]
fn damaged_frames_are_counted_and_leave_gaps_in_place() {
    let (scene, mut frames) = scene_cadus(&DEFAULT_APIDS, 4);
    for index in [100, 400, 700, 900] {
        frames[4][index] ^= 0x5A;
    }
    for byte in &mut frames[8][200..600] {
        *byte ^= 0xC3;
    }
    let iq = with_tail(modulate(LrptMode::Qpsk72, &frames, RATE));
    let (image, event) = single(decode(LrptMode::Qpsk72, &iq, &BLOCKS));
    assert_eq!(event.frames_failed, 1);
    assert!(event.frames_corrected >= 1);
    assert!(event.packets_lost > 0);
    assert_eq!(image.lines, 32);
    let first_row = composite_error(&scene, &image.picture, 0..1);
    let last_row = composite_error(&scene, &image.picture, 3..4);
    assert!(first_row < 3.0, "first row error {first_row}");
    assert!(last_row < 3.0, "last row error {last_row}");
}

#[test]
fn a_failed_frame_is_rejected_beyond_the_picture() {
    let (_, mut frames) = scene_cadus(&DEFAULT_APIDS, 4);
    for byte in &mut frames[8][200..600] {
        *byte ^= 0xC3;
    }
    let iq = with_tail(modulate(LrptMode::Qpsk72, &frames, RATE));
    let mut chan = sdrmm_decoder_test_support::Tallied::new(channel(LrptMode::Qpsk72));
    assert_eq!(chan.losses().rejected(), 0);
    run(&mut chan, &iq, &BLOCKS, &mut Received::default());
    assert!(
        chan.losses().rejected() >= 1,
        "rejected {}",
        chan.losses().rejected()
    );
}

#[test]
fn a_night_pass_shows_the_infrared_channel() {
    let (scene, frames) = scene_cadus(&[68], 2);
    let iq = with_tail(modulate(LrptMode::Oqpsk72, &frames, RATE));
    let (image, event) = single(decode(LrptMode::Oqpsk72, &iq, &BLOCKS));
    assert_eq!(image.mode, "LRPT APID 68");
    assert_eq!(event.apids, vec![68]);
    let plane = scene.plane(68).expect("plane");
    let error = plane
        .iter()
        .zip(&image.picture.luma)
        .map(|(&a, &b)| f64::from(a.abs_diff(b)))
        .sum::<f64>()
        / plane.len() as f64;
    assert!(error < 3.0, "mean error {error}");
}

#[test]
fn pure_noise_emits_nothing() {
    let noise = complex_noise(5, 0.5, (3.0 * RATE) as usize);
    let received = decode(LrptMode::Oqpsk72, &noise, &BLOCKS);
    assert!(received.images.is_empty());
    assert!(received.events.is_empty());
    assert_eq!(received.progress, 0);
}

#[test]
fn a_retune_closes_the_picture_as_partial() {
    let iq = synth::lrpt::transmission(LrptMode::Oqpsk72, 4, RATE);
    let mut chan = channel(LrptMode::Oqpsk72);
    let mut received = Received::default();
    run(&mut chan, &iq[..iq.len() * 3 / 5], &BLOCKS, &mut received);
    assert!(received.images.is_empty());
    let mut out = ChannelOutputs::default();
    chan.retuned(&mut out);
    received.take(&mut out);
    run(
        &mut chan,
        &sdrmm_modem::synth::silence(4_096),
        &BLOCKS,
        &mut received,
    );
    let (image, _) = single(received);
    assert!(!image.complete);
    assert!(image.lines > 0 && image.lines < 32);
}

#[test]
fn wrong_params_and_rates_are_rejected() {
    assert!(LrptChannel::new(ChannelCtx::at(RATE), settings(ChannelParams::bare("nfm")),).is_err());
    assert!(
        LrptChannel::new(
            ChannelCtx::at(48_000.0),
            settings(ChannelParams::new("lrpt", &LrptParams::default()).expect("lrpt settings")),
        )
        .is_err()
    );
    let mut chan = channel(LrptMode::Qpsk72);
    assert!(
        chan.apply(
            settings(ChannelParams::bare("nfm")),
            &mut ChannelOutputs::default()
        )
        .is_err()
    );
}

fn coded_soft(frames: &[Cadu]) -> Vec<i16> {
    let bits: Vec<bool> = frames
        .iter()
        .flat_map(|cadu| cadu.iter())
        .flat_map(|&byte| (0..8).rev().map(move |shift| byte >> shift & 1 == 1))
        .collect();
    let mut coded = Vec::new();
    conv_code().encode(&bits, &mut coded);
    coded
        .iter()
        .map(|&bit| if bit { 40 } else { -40 })
        .collect()
}

#[test]
fn the_deframer_resolves_every_rotation_and_offset() {
    let (_, frames) = scene_cadus(&DEFAULT_APIDS, 1);
    let soft = coded_soft(&frames);
    for map in PairMap::ALL {
        for skew in [0usize, 1] {
            let mut received: Vec<i16> = vec![25; skew];
            for &[first, second] in soft.as_chunks::<2>().0 {
                let (a, b) = map.apply(first, second);
                received.push(a);
                received.push(b);
            }
            let mut deframer = deframer();
            let mut decoded = Vec::new();
            for chunk in received.chunks(3_000) {
                deframer.push(chunk);
                while let Some(outcome) = deframer.next_frame() {
                    decoded.push((outcome, VcduHeader::parse(deframer.vcdu()).expect("VCDU")));
                }
            }
            assert_eq!(decoded.len(), frames.len() - 1, "{map:?} skew {skew}");
            assert!(decoded.iter().all(|(outcome, _)| !outcome.failed));
            assert!(decoded.iter().any(|(_, header)| header.vcid == IMAGE_VCID));
            assert_eq!(deframer.vcdu().len(), VCDU_BYTES);
        }
    }
}

const RECORDED_SYMBOLS: &[u8] =
    include_bytes!("../../../../fixtures/lrpt/meteor_m2_qpsk72_symbols.bin");
const RECORDED_FIRST_COUNTER: u32 = 0x09_BF68;
const RECORDED_FRAMES: usize = 12;
const ROW_IMAGE_PACKETS: usize = 3 * image::MCUS_PER_ROW / MCUS_PER_PACKET;

fn recorded_soft() -> Vec<i16> {
    RECORDED_SYMBOLS
        .iter()
        .flat_map(|&byte| (0..8).rev().map(move |shift| byte >> shift & 1 == 1))
        .map(|bit| if bit { 64 } else { -64 })
        .collect()
}

#[test]
fn a_recorded_meteor_m2_row_decodes_cleanly() {
    let mut deframer = deframer();
    let mut depacketizer = depacketizer();
    let mut imagery = Imagery::new();
    let mut counters = Vec::new();
    let mut placed = Vec::new();
    for chunk in recorded_soft().chunks(4_096) {
        deframer.push(chunk);
        while let Some(outcome) = deframer.next_frame() {
            assert!(!outcome.failed, "frame {}", counters.len());
            let header = VcduHeader::parse(deframer.vcdu()).expect("VCDU");
            assert_eq!(header.vcid, IMAGE_VCID);
            counters.push(header.counter);
            depacketizer.load(deframer.vcdu());
            while let Some(packet) = depacketizer.next_packet() {
                let header = PacketHeader::parse(packet).expect("packet");
                let placement = imagery.place(packet, header.apid, header.sequence);
                if placement != Placement::Ignored {
                    placed.push((header.apid, placement));
                }
            }
        }
    }
    let expected: Vec<u32> = (0..RECORDED_FRAMES as u32)
        .map(|index| RECORDED_FIRST_COUNTER + index)
        .collect();
    assert_eq!(counters, expected);
    assert!(placed.len() >= ROW_IMAGE_PACKETS);
    assert!(
        placed[..ROW_IMAGE_PACKETS]
            .iter()
            .all(|&(_, placement)| placement == Placement::Placed)
    );
    assert_eq!(imagery.apids(), vec![64, 65, 68]);
    assert_eq!(imagery.packets_lost(), 0);
    let drawn = VideoPicture::drawn(|picture| imagery.draw(imagery.look(), 0, picture));
    let row = &drawn.luma[..8 * WIDTH];
    let mean = row.iter().map(|&v| f64::from(v)).sum::<f64>() / row.len() as f64;
    let spread = row
        .iter()
        .map(|&v| (f64::from(v) - mean).powi(2))
        .sum::<f64>()
        / row.len() as f64;
    assert!((40.0..220.0).contains(&mean), "mean {mean}");
    assert!(spread.sqrt() > 10.0, "spread {spread}");
}

#[test]
fn a_quarter_turn_phase_slip_costs_one_frame() {
    let (_, frames) = scene_cadus(&DEFAULT_APIDS, 1);
    let soft = coded_soft(&frames);
    let slip = CODED_BITS * 5 + CODED_BITS / 3;
    let turned = PairMap {
        swap: true,
        negate_first: true,
        negate_second: false,
    };
    let mut received = Vec::with_capacity(soft.len());
    for (index, &[first, second]) in soft.as_chunks::<2>().0.iter().enumerate() {
        let map = if 2 * index < slip {
            PairMap::ALL[0]
        } else {
            turned
        };
        let (a, b) = map.apply(first, second);
        received.push(a);
        received.push(b);
    }
    let mut deframer = deframer();
    let mut outcomes = Vec::new();
    for chunk in received.chunks(3_000) {
        deframer.push(chunk);
        while let Some(outcome) = deframer.next_frame() {
            outcomes.push(outcome.failed);
        }
    }
    assert_eq!(outcomes.len(), frames.len() - 1);
    assert_eq!(outcomes.iter().filter(|&&failed| failed).count(), 1);
    assert!(outcomes[5]);
}

#[test]
fn mcus_survive_the_jpeg_round_trip() {
    let blocks: Vec<Block> = (0..MCUS_PER_PACKET)
        .map(|index| {
            std::array::from_fn(|pixel| {
                let (y, x) = (pixel / 8, pixel % 8);
                (40 + index * 12 + x * 5 + y * 3) as u8
            })
        })
        .collect();
    let bytes = encode_mcus(&blocks, QUALITY);
    let mut decoder = McuDecoder::new(&bytes, QUALITY);
    let mut block = [0u8; MCU_PIXELS];
    for sent in &blocks {
        decoder.next_block(&mut block).expect("decodes");
        let error: u32 = sent
            .iter()
            .zip(&block)
            .map(|(&a, &b)| u32::from(a.abs_diff(b)))
            .sum();
        assert!(error / MCU_PIXELS as u32 <= 3, "mean error {error}");
    }
}

#[test]
fn the_scope_sees_four_tight_qpsk_clusters() {
    let iq = synth::lrpt::transmission(LrptMode::Oqpsk72, 2, RATE);
    let mut chan = channel(LrptMode::Oqpsk72);
    let mut out = ChannelOutputs::default();
    out.symbols.set_wanted(true);
    let mut tap = sdrmm_decoder::SymbolTap::default();
    for block in iq.as_chunks::<CHUNK>().0 {
        out.reset();
        chan.process(block, &mut out);
        if out.symbols.plane.is_some() {
            tap = std::mem::take(&mut out.symbols);
            out.symbols.set_wanted(true);
        }
    }
    assert_eq!(tap.plane, Some(sdrmm_wire::SymbolPlane::Complex));
    assert_eq!(tap.reference.len(), 8);
    assert!(tap.symbols.len() >= 2 * 100, "{} values", tap.symbols.len());
    assert_eq!(tap.symbol_rate, 72_000.0);
    assert!(tap.evm < 0.05, "EVM {}", tap.evm);
}

const PASS_ROWS: u16 = 96;

/// Takes a pass of `rows` rows of blocks into a watched picture, a packet a block, and hands
/// `seen` what each block put out.
fn watch_pass(apids: &[u16], rows: u16, mut seen: impl FnMut(&Picture, &mut ChannelOutputs)) {
    let scene = Scene::new(apids, rows);
    let mut picture = Picture::new();
    let mut out = ChannelOutputs::default();
    for (at, packet) in packets(&scene, QUALITY, 0).iter().enumerate() {
        picture.place(packet, at as u64, LrptMode::Oqpsk72, &mut out);
        picture.progress(&mut out);
        seen(&picture, &mut out);
        out.reset();
    }
}

#[test]
fn a_redraw_of_a_long_pass_draws_only_the_rows_still_filling() {
    for apids in [&DEFAULT_APIDS[..], &[66, 67, 68]] {
        let mut viewer = sdrmm_decoder_test_support::Viewer::default();
        watch_pass(apids, PASS_ROWS, |_, out| viewer.watch(out));
        let lines = usize::from(PASS_ROWS) * super::jpeg::MCU_SIDE;
        assert_eq!(viewer.redraws, usize::from(PASS_ROWS), "{apids:?}");
        assert!(
            viewer.shown > 40 * lines,
            "{apids:?} showed {}",
            viewer.shown
        );
        assert!(viewer.drawn <= 3 * lines, "{apids:?} drew {}", viewer.drawn);
    }
}

#[test]
fn the_live_view_shows_the_pass_as_the_held_channels_draw_it() {
    let mut redraws = 0;
    watch_pass(&DEFAULT_APIDS, 24, |picture, out| {
        let Some(live) = out.video().last() else {
            return;
        };
        let shown = picture.look.held().expect("a look once it draws");
        let whole = VideoPicture::drawn(|drawn| picture.imagery.draw(shown, 0, drawn));
        assert!(*live == whole, "redraw {redraws} at {} lines", live.height);
        redraws += 1;
    });
    assert!(redraws >= 24, "{redraws} redraws");
}

#[test]
fn a_packet_for_a_row_taken_for_settled_draws_the_pass_whole_again() {
    let scene = Scene::new(&DEFAULT_APIDS, 4);
    let packets = packets(&scene, QUALITY, 0);
    let mut picture = Picture::new();
    let mut out = ChannelOutputs::default();
    let mut from = Vec::new();
    for packet in packets.iter().chain(&packets[..1]).chain(packets.last()) {
        picture.place(packet, 0, LrptMode::Oqpsk72, &mut out);
        let rows = picture.imagery.rows();
        let shown = picture
            .look
            .at(rows, &mut picture.feed, || picture.imagery.look());
        if let Some(redraw) = picture
            .feed
            .extend(&mut out, rows, picture.imagery.settled())
        {
            from.push(redraw.from);
            picture.imagery.draw(shown, redraw.from, redraw.picture);
        }
        out.reset();
    }
    assert_eq!(from.last(), Some(&0), "drew from {from:?}");
    assert!(from[..from.len() - 1].iter().any(|&line| line > 0));
}
