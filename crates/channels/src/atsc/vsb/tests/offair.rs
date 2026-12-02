//! The receiver on WCVB-TV Boston off air, from the `MathWorks` ATSC data set: the committed
//! excerpt, and the whole capture when it is at hand.

use std::{
    collections::{HashMap, HashSet},
    fs,
    time::Instant,
};

use num_complex::Complex;
use sdrmm_dsp::filter::resamp::FracResampler;
use sdrmm_modem::atsc::PACKET;

use super::super::{INPUT_RATE, Receiver};

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/atsc/wcvb_offair_10m76"
);
/// The rate of the raw capture.
const CAPTURE_RATE: f64 = 12.5e6;
/// The transport error indicator, set on packets the receiver could not repair.
const TEI: u8 = 0x80;

fn ci16(bytes: &[u8]) -> Vec<Complex<f32>> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| {
            let re = i16::from_le_bytes([c[0], c[1]]);
            let im = i16::from_le_bytes([c[2], c[3]]);
            Complex::new(f32::from(re), f32::from(im))
        })
        .collect()
}

fn packets(bytes: &[u8]) -> HashSet<[u8; PACKET]> {
    bytes.as_chunks::<PACKET>().0.iter().copied().collect()
}

/// Where a received packet sits in the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Missing,
    Repeated,
    At(usize),
}

fn places(bytes: &[u8]) -> HashMap<[u8; PACKET], Place> {
    let mut places = HashMap::new();
    for (at, packet) in bytes.as_chunks::<PACKET>().0.iter().enumerate() {
        places
            .entry(*packet)
            .and_modify(|place| *place = Place::Repeated)
            .or_insert(Place::At(at));
    }
    places
}

/// Whether received packets `at` and the one after sit next to each other in the stream, which
/// marks the stream's span: a lone match can be a repeated table.
fn in_step(found: &[Place], at: usize) -> bool {
    matches!(
        (found.get(at), found.get(at + 1)),
        (Some(Place::At(a)), Some(Place::At(b))) if a + 1 == *b
    )
}

/// Repaired packets, and how many of them the broadcast stream holds.
fn found(received: &[[u8; PACKET]], stream: &HashSet<[u8; PACKET]>) -> (usize, usize) {
    let repaired = received.iter().filter(|p| p[1] & TEI == 0);
    let total = repaired.clone().count();
    (total, repaired.filter(|p| stream.contains(*p)).count())
}

/// Writes what it received to `ATSC_DUMP` when set, which is how the excerpt was cut.
#[test]
fn the_off_air_excerpt_decodes() {
    let samples = ci16(&fs::read(format!("{FIXTURE}.sigmf-data")).expect("fixture"));
    let stream = packets(&fs::read(format!("{FIXTURE}.ts")).expect("fixture"));
    let mut receiver = Receiver::new();
    let mut received = Vec::new();
    let start = Instant::now();
    receiver.push(&samples, &mut received);
    let seconds = samples.len() as f64 / INPUT_RATE;
    let speed = seconds / start.elapsed().as_secs_f64();
    if let Ok(path) = std::env::var("ATSC_DUMP") {
        fs::write(path, received.as_flattened()).expect("dump");
    }
    let (repaired, known) = found(&received, &stream);
    let report = receiver.report();
    println!(
        "{} packets, {repaired} repaired, {known} of them in the broadcast, {speed:.2}x real time, {report:?}",
        received.len()
    );
    assert!(receiver.locked());
    assert_eq!(known, repaired);
    assert!(known >= 3600, "{known}");
    assert!(report.snr_db > 24.0, "{report:?}");
}

/// Reads `ATSC_RAW`, the capture's int8 samples at 12.5 MS/s, and `ATSC_TS`, the stream it
/// carries, and reports the packet error rate; writes what it received to `ATSC_DUMP` when set.
/// The stream covers less time than the capture: inside its span every repaired packet must be
/// found.
#[test]
#[ignore = "needs the MathWorks capture"]
fn the_whole_capture_decodes() {
    let (Ok(raw), Ok(ts)) = (std::env::var("ATSC_RAW"), std::env::var("ATSC_TS")) else {
        println!("set ATSC_RAW and ATSC_TS");
        return;
    };
    let raw = fs::read(raw).expect("capture");
    let stream = places(&fs::read(ts).expect("stream"));
    let mut resampler = FracResampler::new(INPUT_RATE / CAPTURE_RATE);
    let mut receiver = Receiver::new();
    let (mut input, mut resampled, mut received) = (Vec::new(), Vec::new(), Vec::new());
    let mut matches = Vec::new();
    let mut dump = std::env::var("ATSC_DUMP")
        .ok()
        .map(|path| fs::File::create(path).expect("dump"));
    let mut busy = 0.0;
    for chunk in raw.chunks(1 << 21) {
        input.clear();
        input.extend(
            chunk
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| Complex::new(f32::from(c[0] as i8), f32::from(c[1] as i8))),
        );
        resampled.clear();
        resampler.process(&input, &mut resampled);
        received.clear();
        let start = Instant::now();
        receiver.push(&resampled, &mut received);
        busy += start.elapsed().as_secs_f64();
        let repaired = received.iter().filter(|p| p[1] & TEI == 0);
        matches.extend(repaired.map(|p| stream.get(p).copied().unwrap_or(Place::Missing)));
        if let Some(dump) = dump.as_mut() {
            std::io::Write::write_all(dump, received.as_flattened()).expect("dump");
        }
    }
    let first = (0..matches.len())
        .find(|&at| in_step(&matches, at))
        .unwrap_or(0);
    let last = (0..matches.len())
        .rfind(|&at| in_step(&matches, at))
        .map_or(0, |at| at + 1);
    let known = matches.iter().filter(|&&m| m != Place::Missing).count();
    let stray = matches[first..=last]
        .iter()
        .filter(|&&m| m == Place::Missing)
        .count();
    let report = receiver.report();
    let seconds = raw.len() as f64 / 2.0 / CAPTURE_RATE;
    let errors =
        f64::from(report.packets_bad) / f64::from(report.packets_ok + report.packets_bad).max(1.0);
    println!(
        "{seconds:.1} s: {} repaired, {known} in the broadcast, {stray} not though inside it, \
         packet error rate {errors:.2e}, {:.2}x real time, {report:?}",
        matches.len(),
        seconds / busy
    );
    assert_eq!(stray, 0, "inside the span of packets {first} to {last}");
    assert!(errors < 1e-3, "{errors}");
}
