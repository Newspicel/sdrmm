use num_complex::Complex;

use super::{
    Frame, PAYLOAD_BYTES, RATE_HZ, Receiver, Sink,
    transmit::{Layout, burst},
};
use crate::synth::{add_noise, scale, shift, silence};

#[derive(Default)]
struct Heard(Vec<([u8; PAYLOAD_BYTES], f64)>);

impl Sink for Heard {
    fn frame(&mut self, frame: Frame<'_>) {
        self.0.push((*frame.payload, frame.offset_hz));
    }
}

fn payload(seed: u8) -> [u8; PAYLOAD_BYTES] {
    std::array::from_fn(|i| (i as u8).wrapping_mul(29).wrapping_add(seed))
}

fn on_air(layouts: &[Layout], offset_hz: f64, noise: f32) -> Vec<Complex<f32>> {
    let mut iq = silence(5_001);
    for (seed, &layout) in layouts.iter().enumerate() {
        iq.extend(burst(&payload(seed as u8), layout));
        iq.extend(silence(12_345));
    }
    scale(&mut iq, 0.2);
    shift(&mut iq, offset_hz, RATE_HZ);
    add_noise(&mut iq, 3, noise);
    iq
}

fn receive(iq: &[Complex<f32>], block: usize) -> (Heard, u32) {
    let mut receiver = Receiver::new().holding(block);
    let mut heard = Heard::default();
    for block in iq.chunks(block) {
        receiver.process(block, &mut heard);
    }
    (heard, receiver.rejected())
}

#[test]
fn both_layouts_decode_in_blocks_of_any_size() {
    let iq = on_air(&[Layout::Nine, Layout::Eight], 0.0, 0.01);
    for block in [777, 8_192, iq.len()] {
        let (heard, rejected) = receive(&iq, block);
        let payloads: Vec<_> = heard.0.iter().map(|(payload, _)| *payload).collect();
        assert_eq!(payloads, [payload(0), payload(1)], "blocks of {block}");
        assert_eq!(rejected, 0);
    }
}

#[test]
fn bursts_far_off_the_centre_decode_and_name_their_offset() {
    for offset_hz in [
        -139_000.0, -52_300.0, -15_000.0, 7_400.0, 60_000.0, 141_500.0,
    ] {
        let (heard, _) = receive(&on_air(&[Layout::Eight], offset_hz, 0.02), 4_096);
        let [(found, offset)] = heard.0[..] else {
            panic!("{offset_hz} Hz: {} frames", heard.0.len());
        };
        assert_eq!(found, payload(0));
        assert!(
            (offset - offset_hz).abs() < 100.0,
            "{offset} for {offset_hz}"
        );
    }
}

#[test]
fn a_burst_below_the_noise_of_the_whole_band_decodes() {
    let (heard, _) = receive(&on_air(&[Layout::Eight], 20_000.0, 0.15), 4_096);
    assert_eq!(heard.0.len(), 1);
}

#[test]
fn an_echo_does_not_break_a_burst() {
    let mut iq = on_air(&[Layout::Eight], 3_000.0, 0.01);
    for at in (20..iq.len()).rev() {
        let echo = iq[at - 20] * Complex::new(0.0, 0.6);
        iq[at] += echo;
    }
    assert_eq!(receive(&iq, 4_096).0.0.len(), 1);
}

#[test]
fn noise_and_tones_are_no_bursts() {
    let mut iq = vec![Complex::new(0.3, 0.0); 200_000];
    shift(&mut iq, 1_234_567.0, RATE_HZ);
    add_noise(&mut iq, 9, 0.05);
    let (heard, rejected) = receive(&iq, 4_096);
    assert!(heard.0.is_empty());
    assert_eq!(rejected, 0);
}

#[test]
fn a_burst_on_another_frequency_is_not_counted() {
    for offset_hz in [-6.5e6, -3e6, 2e6, 5e6] {
        let (heard, rejected) = receive(&on_air(&[Layout::Nine], offset_hz, 0.01), 4_096);
        assert!(heard.0.is_empty());
        assert_eq!(rejected, 0, "{offset_hz} Hz");
    }
}

#[test]
fn a_damaged_burst_is_counted() {
    let mut iq = on_air(&[Layout::Eight], 0.0, 0.0);
    let start = 5_001;
    for sample in &mut iq[start + 5_500..start + 8_784] {
        *sample = Complex::new(sample.im, -sample.im);
    }
    add_noise(&mut iq, 4, 0.12);
    let (heard, rejected) = receive(&iq, 4_096);
    assert!(heard.0.is_empty());
    assert_eq!(rejected, 1);
}

struct Nothing;

impl Sink for Nothing {
    fn frame(&mut self, _: Frame<'_>) {}
}

#[test]
fn receiving_allocates_nothing() {
    let iq = on_air(&[Layout::Nine, Layout::Eight], 31_000.0, 0.02);
    let mut receiver = Receiver::new().holding(4_096);
    sdrmm_test_support::assert_no_alloc("ocusync", || {
        for block in iq.chunks(4_096) {
            receiver.process(block, &mut Nothing);
        }
    });
}
