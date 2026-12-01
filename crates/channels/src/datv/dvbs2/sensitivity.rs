use num_complex::Complex;
use sdrmm_modem::dvb::{PACKET, SYNC};
use sdrmm_modem_test_support::ber::{
    impair::{Awgn, Impairment},
    rng::Rng,
};

use super::{
    frame::{ModCod, Modulation},
    ldpc::Rate,
    pl::{KnownFrames, Signalling, sent_pilots},
    receiver::{Dvbs2Decoder, Dvbs2Encoder, Dvbs2Output},
    vlsnr::{VlMode, VlSnrEncoder},
};

fn packets(count: usize, seed: u32) -> Vec<[u8; PACKET]> {
    let mut state = seed | 1;
    (0..count)
        .map(|index| {
            let mut packet = [0u8; PACKET];
            packet[0] = SYNC;
            packet[1] = 0x41;
            packet[2] = index as u8;
            for byte in &mut packet[3..] {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *byte = state as u8;
            }
            packet
        })
        .collect()
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Sent {
    VeryLow(u8),
    Plain {
        modulation: Modulation,
        rate: Rate,
        short: bool,
        pilots: bool,
    },
}

impl Sent {
    fn label(self) -> String {
        match self {
            Self::VeryLow(header) => VlMode::from_header(header).map_or_else(
                || format!("VL {header}"),
                |mode| format!("VL-SNR {}", mode.label),
            ),
            Self::Plain {
                modulation,
                rate,
                short,
                pilots,
            } => format!(
                "{modulation:?} {rate:?}{}{}",
                if short { " short" } else { "" },
                if pilots { "" } else { " bare" }
            ),
        }
    }

    fn symbols(self, frames: usize, seed: u32, out: &mut Vec<Complex<f32>>) -> Option<()> {
        match self {
            Self::VeryLow(header) => {
                let mut encoder = VlSnrEncoder::new(VlMode::from_header(header)?)?;
                for chunk in packets(frames * encoder.capacity(), seed).chunks(encoder.capacity()) {
                    encoder.frame(chunk, out).then_some(())?;
                }
            }
            Self::Plain {
                modulation,
                rate,
                short,
                pilots,
            } => {
                let modcod = ModCod::find(modulation, rate)?;
                let mut encoder = Dvbs2Encoder::new(modcod, short, pilots)?;
                for chunk in packets(frames * encoder.capacity(), seed).chunks(encoder.capacity()) {
                    encoder.frame(chunk, out).then_some(())?;
                }
            }
        }
        Some(())
    }
}

/// Symbols of noise after the last frame, as a receiver hears once a carrier is gone.
const TAIL: usize = 500;

/// `frames` frames at `es_n0_db`, the stream turned by `offset` radians a symbol, preceded by
/// noise so the receiver has to find the first header itself and followed by `tail` symbols
/// of it.
fn received(
    sent: Sent,
    es_n0_db: f64,
    offset: f32,
    frames: usize,
    seed: u64,
    tail: usize,
) -> Option<Vec<Complex<f32>>> {
    let mut clean = vec![Complex::new(0.0f32, 0.0); 1_000 + (seed as usize * 337) % 5_000];
    sent.symbols(frames, seed as u32, &mut clean)?;
    clean.resize(clean.len() + tail, Complex::new(0.0, 0.0));
    let phase = 0.7 + seed as f32;
    for (index, symbol) in clean.iter_mut().enumerate() {
        *symbol *= Complex::from_polar(1.0, phase + offset * index as f32);
    }
    let sigma = (10f64.powf(-es_n0_db / 10.0) / 2.0).sqrt();
    Awgn::with_sigma(sigma).apply(&mut clean, &mut Rng::new(seed));
    Some(clean)
}

fn heard(symbols: &[Complex<f32>]) -> Dvbs2Decoder {
    let mut decoder = Dvbs2Decoder::new();
    let mut output = Dvbs2Output::default();
    for block in symbols.chunks(4_096) {
        decoder.push(block, &mut output);
        output.packets.clear();
    }
    decoder
}

/// Frames recovered of `frames` sent, with noise after the last so the receiver sees that no
/// frame comes after it.
pub(super) fn recovered(sent: Sent, es_n0_db: f64, offset: f32, frames: usize, seed: u64) -> u32 {
    let Some(symbols) = received(sent, es_n0_db, offset, frames, seed, TAIL) else {
        return 0;
    };
    let decoder = heard(&symbols);
    if std::env::var("DVBS2_DEBUG").is_ok() {
        eprintln!(
            "{} {es_n0_db} dB seed {seed}: {:?} frequency {}",
            sent.label(),
            decoder.metrics,
            decoder.frequency_error()
        );
    }
    decoder.metrics.frames_ok
}

#[test]
fn the_known_symbols_of_a_run_are_the_headers_and_pilots_sent() {
    let pilots = sent_pilots(360);
    for (short, piloted, stretches) in [(true, true, 12), (false, true, 46), (true, false, 2)] {
        let mut symbols = Vec::new();
        qpsk(Rate::R1_4, short, piloted)
            .symbols(2, 7, &mut symbols)
            .expect("two frames");
        let modcod = ModCod::find(Modulation::Qpsk, Rate::R1_4).expect("a mode");
        let signalling = Signalling {
            modcod: modcod.index,
            short,
            pilots: piloted,
        };
        let known = KnownFrames::new(signalling, modcod.slots(short), &pilots);
        assert_eq!(known.stretches(2).count(), stretches);
        for (start, sent) in known.stretches(2) {
            for (offset, (sent, symbol)) in sent.iter().zip(&symbols[start..]).enumerate() {
                assert!(
                    (sent - symbol).norm() < 1e-5,
                    "short {short} pilots {piloted} at {}",
                    start + offset
                );
            }
        }
    }
}

/// A lone frame waits for a header after it that never comes, and only the end reads it. A
/// run of frames mostly reads itself, and must do so without noise after it to say it is over.
#[test]
fn frames_a_stream_ends_on_are_read_when_it_ends() {
    let mut held = 0;
    for (short, pilots, offset, frames, least) in [
        (true, true, 0.02, 3, 18),
        (false, false, 0.004, 2, 12),
        (true, true, 0.0, 1, 5),
        (false, true, 0.0, 1, 5),
    ] {
        let mut read = 0;
        for seed in 1..=6 {
            let sent = qpsk(Rate::R1_4, short, pilots);
            let symbols = received(sent, -2.0, offset, frames, seed, 0).expect("a stream");
            let mut decoder = heard(&symbols);
            held += frames as u32 - decoder.metrics.frames_ok;
            decoder.finish(&mut Dvbs2Output::default());
            read += decoder.metrics.frames_ok;
        }
        assert!(
            read >= least,
            "short {short} pilots {pilots} turning {offset}: {read} of {}",
            6 * frames
        );
    }
    assert!(held > 0, "no frame waited for the end");
}

#[test]
fn very_low_signal_frames_are_read_down_to_where_their_code_gives_out() {
    for (header, es_n0_db, offset) in [
        (4, -10.0, 0.0003),
        (4, -10.0, 0.02),
        (4, -9.0, -0.004),
        (9, -6.25, 0.01),
        (0, -3.0, -0.0005),
        (4, 0.0, 0.0),
    ] {
        let found = recovered(Sent::VeryLow(header), es_n0_db, offset, 4, 2);
        assert_eq!(
            found, 4,
            "header {header} at {es_n0_db} dB turning {offset}"
        );
    }
}

const fn qpsk(rate: Rate, short: bool, pilots: bool) -> Sent {
    Sent::Plain {
        modulation: Modulation::Qpsk,
        rate,
        short,
        pilots,
    }
}

#[test]
fn plain_low_rate_frames_are_found_and_read_near_their_threshold() {
    for (rate, short, pilots, es_n0_db, offset) in [
        (Rate::R1_4, false, true, -2.5, 0.003),
        (Rate::R1_4, false, false, -2.5, 0.0),
        (Rate::R1_4, false, false, -2.5, 0.004),
        (Rate::R1_4, false, false, -2.0, 0.02),
        (Rate::R1_4, true, true, -2.5, -0.0004),
        (Rate::R1_4, true, true, -2.5, 0.004),
        (Rate::R1_4, true, true, -2.5, 0.02),
        (Rate::R1_2, false, true, 1.5, -0.01),
    ] {
        let found = recovered(qpsk(rate, short, pilots), es_n0_db, offset, 5, 3);
        assert_eq!(
            found, 5,
            "{rate:?} short {short} pilots {pilots} at {es_n0_db} dB turning {offset}"
        );
    }
}

#[test]
fn the_first_faint_frame_of_a_carrier_is_read_too() {
    for (short, pilots) in [(true, true), (false, false)] {
        for seed in 1..=8 {
            let found = recovered(qpsk(Rate::R1_4, short, pilots), -2.5, 0.0, 3, seed);
            assert_eq!(found, 3, "short {short} pilots {pilots} seed {seed}");
        }
    }
}

/// Three short frames show too little of their carrier in a fourth power one time in
/// twenty; their headers and pilots show the rest.
#[test]
fn a_short_faint_burst_is_read_at_a_carrier_offset() {
    for seed in 1..=24 {
        let found = recovered(qpsk(Rate::R1_4, true, true), -2.5, 0.02, 3, seed);
        assert_eq!(found, 3, "seed {seed}");
    }
}

fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

#[test]
#[ignore = "measurement, prints a table"]
fn sensitivity_table() {
    let frames = env_or("DVBS2_FRAMES", 12usize);
    let trials = env_or("DVBS2_TRIALS", 3u64);
    let offset = env_or("DVBS2_OFFSET", 0.0f32);
    let modes = [
        Sent::VeryLow(4),
        Sent::VeryLow(9),
        Sent::VeryLow(0),
        qpsk(Rate::R1_4, false, true),
        qpsk(Rate::R1_4, true, true),
        qpsk(Rate::R1_4, false, false),
        qpsk(Rate::R1_2, false, true),
        qpsk(Rate::R1_2, true, true),
        qpsk(Rate::R1_2, false, false),
    ];
    let only: String = env_or("DVBS2_MODE", String::new());
    for sent in modes
        .into_iter()
        .filter(|sent| sent.label().contains(&only))
    {
        let mut row = format!("{:>24}", sent.label());
        let points: String = env_or("DVBS2_POINTS", "-9,-6,-3,0,3".to_owned());
        for es_n0 in points
            .split(',')
            .filter_map(|point| point.parse::<f64>().ok())
        {
            let found: u32 = (0..trials)
                .map(|seed| recovered(sent, es_n0, offset, frames, seed + 1))
                .sum();
            row.push_str(&format!(
                " {es_n0:>4} dB {found:>3}/{:<3}",
                frames as u64 * trials
            ));
        }
        eprintln!("{row}");
    }
}

/// Frames the FEC alone recovers at `es_n0_db`, the payload handed over perfectly aligned.
fn genie(header: u8, es_n0_db: f64, frames: usize) -> u32 {
    use super::{fec::Scratch, vlsnr::VlSnrCodec};
    let Some(mut codec) = VlMode::from_header(header).and_then(VlSnrCodec::new) else {
        return 0;
    };
    let mut scratch = Scratch::new();
    let sigma = (10f64.powf(-es_n0_db / 10.0) / 2.0).sqrt();
    let mut found = 0;
    for frame in 0..frames {
        let mut carry = SYNC;
        let Some(bits) = codec
            .baseband
            .build(&packets(codec.capacity(), frame as u32 + 3), &mut carry)
        else {
            return 0;
        };
        let mut payload = Vec::new();
        if codec.encode(&bits, &mut payload).is_none() {
            return 0;
        }
        Awgn::with_sigma(sigma).apply(&mut payload, &mut Rng::new(frame as u64 + 11));
        found += u32::from(codec.decode(&payload, &mut scratch).is_some());
    }
    found
}

#[test]
#[ignore = "measurement, prints a table"]
fn fec_table() {
    let frames = env_or("DVBS2_FRAMES", 12usize);
    let points: String = env_or("DVBS2_POINTS", "-10,-9,-8,-7,-6".to_owned());
    let only: Option<u8> = std::env::var("DVBS2_HEADER")
        .ok()
        .and_then(|header| header.parse().ok());
    for header in [4u8, 9, 0]
        .into_iter()
        .filter(|&header| only.is_none_or(|only| only == header))
    {
        let mut row = format!("{header:>3}");
        for es_n0 in points
            .split(',')
            .filter_map(|point| point.parse::<f64>().ok())
        {
            row.push_str(&format!(
                " {es_n0:>4} dB {:>3}/{frames:<3}",
                genie(header, es_n0, frames)
            ));
        }
        eprintln!("{row}");
    }
}

#[test]
#[ignore = "measurement, prints the search time"]
fn search_cost() {
    let symbols = env_or("DVBS2_SYMBOLS", 2_000_000usize);
    let mut noise = vec![Complex::new(0.0f32, 0.0); symbols];
    Awgn::with_sigma(0.7).apply(&mut noise, &mut Rng::new(5));
    let mut decoder = Dvbs2Decoder::new();
    let mut output = Dvbs2Output::default();
    let started = std::time::Instant::now();
    for block in noise.chunks(4_096) {
        decoder.push(block, &mut output);
    }
    let elapsed = started.elapsed();
    eprintln!(
        "{symbols} noise symbols searched in {elapsed:?}, {:.1} Msym/s, {} frames",
        symbols as f64 / elapsed.as_secs_f64() / 1e6,
        decoder.metrics.frames_ok + decoder.metrics.frames_bad
    );
}
