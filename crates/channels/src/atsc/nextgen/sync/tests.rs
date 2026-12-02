use super::*;
use sdrmm_decoder_test_support::complex_noise;

fn bootstrap(seed: u32) -> Vec<Complex<f32>> {
    let mut out = Vec::with_capacity(SYMBOLS * SYMBOL);
    for symbol in 0..SYMBOLS {
        let a = complex_noise(seed + 2 * symbol as u32, 1.0, PART_A);
        let c = &a[PART_A - PART_C..];
        let b = &a[PART_A - PART_B..];
        if symbol == 0 {
            out.extend_from_slice(c);
            out.extend_from_slice(&a);
            out.extend_from_slice(b);
        } else {
            out.extend_from_slice(b);
            out.extend_from_slice(c);
            out.extend_from_slice(&a);
        }
    }
    out
}

fn signal(lead: usize, frequency: f32, noise: f32) -> Vec<Complex<f32>> {
    let mut iq = complex_noise(101, 1.0, lead);
    iq.extend(bootstrap(7));
    iq.extend(complex_noise(103, 1.0, 40_000));
    let hiss = complex_noise(105, noise, iq.len());
    iq.iter()
        .zip(hiss)
        .enumerate()
        .map(|(n, (&s, h))| s * Complex::from_polar(1.0, frequency * n as f32) + h)
        .collect()
}

#[test]
fn finds_the_bootstrap_and_its_carrier_offset_at_zero_db() {
    let frequency = std::f32::consts::TAU * 400.0 / 6.912e6;
    let iq = signal(20_000, frequency, 1.0);
    let mut search = BootstrapSearch::new();
    let found = iq
        .chunks(1_000)
        .find_map(|block| search.push(block))
        .expect("a bootstrap");
    assert!(found.start.abs_diff(20_000) <= 3, "{found:?}");
    assert!(
        (found.frequency - frequency).abs() < 0.03 * frequency.abs(),
        "{found:?}"
    );
}

#[test]
fn noise_alone_finds_nothing() {
    let iq = complex_noise(5, 1.0, 200_000);
    let mut search = BootstrapSearch::new();
    assert!(iq.chunks(4_096).all(|block| search.push(block).is_none()));
}

#[test]
fn positions_carry_on_across_blocks_and_resets() {
    let iq = signal(5_000, 0.0, 0.1);
    let mut search = BootstrapSearch::new();
    search.reset(1_000_000);
    let found = iq
        .chunks(333)
        .find_map(|block| search.push(block))
        .expect("a bootstrap");
    assert!(found.start.abs_diff(1_005_000) <= 1, "{found:?}");
}
