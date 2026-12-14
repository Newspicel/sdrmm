use num_complex::Complex;
use sdrmm_modem::synth::{AUDIO_HZ, Render, Signal};
use sdrmm_modem::{cpm::CpmMod, ita2};

use crate::rtty::cell_params;

const LEAD_IN_BITS: usize = 8;
const LEAD_OUT_BITS: usize = 4;

#[must_use]
pub fn ita2_codes(text: &str, unshift_on_space: bool) -> Vec<u8> {
    ita2::encode(text, &ita2::FIGURES_US, unshift_on_space)
}

#[must_use]
pub fn encode(text: &str, stop_bits: f64) -> Vec<bool> {
    encode_codes(&ita2_codes(text, true), stop_bits)
}

#[must_use]
pub fn encode_codes(codes: &[u8], stop_bits: f64) -> Vec<bool> {
    ita2::cells(codes, stop_bits)
}

#[must_use]
pub fn modulate(cells: &[bool], baud: f64, shift_hz: f64, rate: f64) -> Vec<Complex<f32>> {
    let mut keyed = vec![true; LEAD_IN_BITS * 2];
    keyed.extend_from_slice(cells);
    keyed.extend(std::iter::repeat_n(true, LEAD_OUT_BITS * 2));
    let symbols: Vec<u8> = keyed.iter().map(|&cell| u8::from(cell)).collect();
    let mut modulator = CpmMod::new(cell_params(baud, shift_hz, rate));
    let mut iq = Vec::new();
    modulator.modulate(&symbols, &mut iq);
    modulator.flush(&mut iq);
    iq
}

#[must_use]
pub fn transmission(
    text: &str,
    baud: f64,
    shift_hz: f64,
    stop_bits: f64,
    rate: f64,
) -> Vec<Complex<f32>> {
    modulate(&encode(text, stop_bits), baud, shift_hz, rate)
}

/// The signals a generator offers for this decoder.
pub(crate) static SIGNALS: &[Signal] = &[Signal {
    id: "rtty",
    label: "RTTY 45.45",
    rate_hz: AUDIO_HZ,
    render: Render::Always(rtty),
}];

fn rtty() -> Vec<Complex<f32>> {
    transmission("RYRYRY DE SDRmm ", 45.45, 170.0, 1.5, AUDIO_HZ)
}

/// The reference captures the fixtures are written from.
pub(crate) static RECIPES: &[sdrmm_modem::synth::Recipe] = &[sdrmm_modem::synth::Recipe {
    stem: "rtty_45_170_48k",
    rate: sdrmm_modem::synth::AUDIO_HZ,
    note: "rtty channel at +5 kHz (45.45 baud, 170 Hz) -> \"CQ CQ DE DL1ABC K\"",
    iq: || {
        Ok(sdrmm_modem::synth::shifted(
            transmission(
                "CQ CQ DE DL1ABC K\r\n",
                45.45,
                170.0,
                1.5,
                sdrmm_modem::synth::AUDIO_HZ,
            ),
            5_000.0,
            sdrmm_modem::synth::AUDIO_HZ,
        ))
    },
}];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shifts_are_inserted_only_when_the_row_changes() {
        let cells = encode("a1 2", 1.0);
        let (frames, _) = cells.as_chunks::<14>();
        let codes: Vec<u8> = frames
            .iter()
            .map(|frame| (0..5).map(|i| u8::from(frame[2 + 2 * i]) << i).sum::<u8>())
            .collect();
        assert_eq!(
            codes,
            [0x03, ita2::FIGS, 0x17, ita2::SPACE, ita2::FIGS, 0x13]
        );
    }

    #[test]
    fn modulation_is_unit_amplitude_and_symmetric_about_dc() {
        let iq = transmission("RY", 45.45, 170.0, 1.5, 8_000.0);
        assert!(!iq.is_empty());
        for s in &iq {
            assert!((s.norm() - 1.0).abs() < 1e-3, "magnitude {}", s.norm());
        }
        let turn = f64::from((iq[100] * iq[99].conj()).arg()) * 8_000.0 / std::f64::consts::TAU;
        assert!((turn - 85.0).abs() < 1.0, "idle tone {turn} Hz");
    }
}
