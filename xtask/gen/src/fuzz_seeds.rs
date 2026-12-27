use std::path::Path;

use anyhow::{Context, Result, bail};
use num_complex::Complex;
use sdrmm_channels::synth;
use sdrmm_wire::DecoderFamily;

const MAX_SEED_BYTES: usize = 32 * 1024;
const SEED_SAMPLES: usize = 1_024;
const SEED_TONE: f32 = 0.05;

const DV_MODES: [&str; 7] = ["dmr", "dpmr", "dstar", "m17", "nxdn", "p25", "ysf"];

const CODEPLUGS: [&str; 2] = ["anytone-d890uv-v100.img", "radtel-rt4d-handbuilt.img"];

const BITSTREAMS: [(u8, &str); 9] = [
    (0, "tone_48k_mono.mp2"),
    (0, "tone_32k_stereo.mp2"),
    (1, "tone.aac"),
    (3, "tone.ac3"),
    (4, "tone.eac3"),
    (5, "pattern.m2v"),
    (6, "pattern.h264"),
    (7, "pattern.hevc"),
    (8, "tone_48k_mono.mp2"),
];

/// ACARS texts of layouts random bytes seldom reach: a label, then its text.
const ACARS_TEXTS: [(&str, &str); 7] = [
    ("4J", "/POS N5043.5E01121.8/OVR 0817\r\n/ALT 270/TFW 1342"),
    (
        "20",
        "POSN38160W077075,,211733,360,OTT,212041,,N42,19689,40,544",
    ),
    ("5Z", "/B3 ATLIAD 14 R1C G1273"),
    (
        "B6",
        "/BOMASAI.ADS.VT-ANB072501A070A988CA73248F0E5DC10200000F5EE1ABC000102B885E0A19F5",
    ),
    (
        "H1",
        "FPN/FNUAL1187/RP:DA:KSFO:AA:KPHX:F:KAYEX,N36292W120569..LOSHN,N35509W120000",
    ),
    (
        "H1",
        "#M1BPOSN43312W123174,EASON,215754,370,EBINY,220601,ELENN,M48,02216,185",
    ),
    ("MA", "F012000345"),
];

pub fn run(root: &Path) -> Result<()> {
    let corpus = root.join("fuzz/corpus");
    acars_text(&corpus.join("acars_text"))?;
    dv_voice(&corpus.join("dv_voice"))?;
    channel_chain(&corpus.join("channel_chain"))?;
    channel_settings(&corpus.join("channel_settings"))?;
    cps_image(root, &corpus.join("cps_image"))?;
    media_bitstream(root, &corpus.join("media_bitstream"))
}

fn acars_text(out: &Path) -> Result<()> {
    const DOWNLINK: u8 = 1;
    make(out)?;
    for (at, (label, text)) in ACARS_TEXTS.iter().enumerate() {
        let mut seed = vec![DOWNLINK];
        seed.extend(label.bytes());
        seed.extend(text.bytes());
        write(&out.join(format!("{at}-{label}")), &seed)?;
    }
    Ok(())
}

fn cps_image(root: &Path, out: &Path) -> Result<()> {
    make(out)?;
    for name in CODEPLUGS {
        let source = root.join("fixtures/cps").join(name);
        let mut seed = vec![16];
        seed.extend(read(&source)?);
        write(&out.join(name), &seed)?;
    }
    Ok(())
}

fn media_bitstream(root: &Path, out: &Path) -> Result<()> {
    make(out)?;
    for (selector, name) in BITSTREAMS {
        let source = root.join("fixtures/broadcast_audio").join(name);
        let mut seed = vec![selector];
        seed.extend(read(&source)?);
        write(&out.join(format!("{selector}-{name}")), &seed)?;
    }
    Ok(())
}

fn dv_voice(out: &Path) -> Result<()> {
    make(out)?;
    let voices = voices();
    for type_id in DV_MODES {
        let selector = selector(&voices, type_id)?;
        let rate = input_rate(type_id)?;
        for (label, iq) in transmissions(type_id, rate)? {
            let mut seed = vec![selector];
            seed.extend(quantised(&iq));
            write(&out.join(format!("{type_id}-{label}")), &seed)?;
        }
    }
    Ok(())
}

fn channel_chain(out: &Path) -> Result<()> {
    make(out)?;
    let tone = quantised(&tone(SEED_SAMPLES, SEED_TONE));
    for descriptor in sdrmm_decoder::descriptors() {
        let mut seed = descriptor.type_id.clone().into_bytes();
        seed.push(0);
        seed.extend_from_slice(&tone);
        write(&out.join(&descriptor.type_id), &seed)?;
    }
    Ok(())
}

fn channel_settings(out: &Path) -> Result<()> {
    make(out)?;
    let tone = quantised(&tone(SEED_SAMPLES, SEED_TONE));
    for descriptor in sdrmm_decoder::descriptors() {
        let Some(settings) = sdrmm_decoder::default_settings(&descriptor.type_id) else {
            continue;
        };
        let mut seed = serde_json::to_vec(&settings)
            .with_context(|| format!("serialize {} settings", descriptor.type_id))?;
        seed.push(0);
        seed.push(0);
        seed.extend_from_slice(&tone);
        write(&out.join(&descriptor.type_id), &seed)?;
    }
    Ok(())
}

/// Every digital voice type id, in the order `fuzz/fuzz_targets/dv_voice.rs` picks one by the
/// seed's first byte.
fn voices() -> Vec<String> {
    let mut voices: Vec<String> = sdrmm_decoder::descriptors()
        .into_iter()
        .filter(|descriptor| descriptor.family == DecoderFamily::DIGITAL_VOICE)
        .map(|descriptor| descriptor.type_id)
        .collect();
    voices.sort_unstable();
    voices
}

fn selector(voices: &[String], type_id: &str) -> Result<u8> {
    let at = voices
        .iter()
        .position(|voice| voice == type_id)
        .with_context(|| format!("`{type_id}` is not a digital voice decoder"))?;
    Ok(u8::try_from(at)?)
}

type Transmission = (&'static str, Vec<Complex<f32>>);

fn transmissions(type_id: &str, rate: f64) -> Result<Vec<Transmission>> {
    Ok(match type_id {
        "dmr" => vec![
            (
                "voice",
                synth::dmr::transmission(&synth::dmr::Call::default(), rate),
            ),
            (
                "simplex",
                synth::dmr::simplex_transmission(&synth::dmr::Call::default(), rate),
            ),
        ],
        "dpmr" => vec![(
            "voice",
            synth::dpmr::transmission(&synth::dpmr::Call::default(), rate),
        )],
        "dstar" => vec![
            (
                "voice",
                synth::dstar::transmission(&synth::dstar::Call::default(), rate),
            ),
            (
                "repeated",
                synth::dstar::repeated_transmission(&synth::dstar::Call::default(), 2, rate),
            ),
        ],
        "m17" => vec![("voice", synth::m17::transmission("ALL", "DL1ABC", rate))],
        "nxdn" => vec![(
            "voice",
            synth::nxdn::transmission(&synth::nxdn::Shape::default(), 1, true, rate),
        )],
        "p25" => vec![
            ("voice", synth::p25::transmission(0x293, rate)),
            ("trunking", synth::p25::trunking(0x293, rate)),
        ],
        "ysf" => vec![(
            "voice",
            synth::ysf::transmission_with_callsigns(
                &synth::ysf::Fich::default(),
                &synth::ysf::Call::default(),
                rate,
            ),
        )],
        other => bail!("no seed transmission for `{other}`"),
    })
}

fn input_rate(type_id: &str) -> Result<f64> {
    sdrmm_decoder::descriptor(type_id)
        .map(|descriptor| descriptor.input_rate_hz)
        .with_context(|| format!("no channel describes itself as `{type_id}`"))
}

fn tone(samples: usize, radians_per_sample: f32) -> Vec<Complex<f32>> {
    (0..samples)
        .map(|at| Complex::from_polar(0.7, radians_per_sample * at as f32))
        .collect()
}

fn quantised(iq: &[Complex<f32>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(iq.len() * 2);
    for sample in iq.iter().take(MAX_SEED_BYTES / 2) {
        out.push(code(sample.re));
        out.push(code(sample.im));
    }
    out
}

fn code(value: f32) -> u8 {
    (value * 127.5 + 127.5).round().clamp(0.0, 255.0) as u8
}

fn make(out: &Path) -> Result<()> {
    std::fs::create_dir_all(out).with_context(|| format!("create {}", out.display()))
}

fn read(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).with_context(|| format!("read {}", path.display()))
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::write(path, bytes).with_context(|| format!("write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_seed_selects_its_own_decoder() {
        sdrmm_channels::builtin::install();
        let voices = voices();
        for type_id in DV_MODES {
            let selector = selector(&voices, type_id).expect("a digital voice decoder");
            assert_eq!(
                voices[usize::from(selector) % voices.len()],
                type_id,
                "the {type_id} seed drives another decoder"
            );
        }
    }

    #[test]
    fn a_mode_without_a_transmission_is_refused() {
        assert!(transmissions("edacs", 48_000.0).is_err());
    }
}
