//! Transcribes 16-bit PCM WAVs at 16 kHz or a whole multiple or divisor of it:
//! `transcribe <model.sdrmmnn> <clip.wav>... [--threads N] [--language CODE] [--clean]`, the
//! last two for Cohere models.

use std::{error::Error, time::Instant};

use sdrmm_dsp::audio::{
    downmix::mono_mix,
    speech::{Recogniser, SAMPLE_RATE_HZ, Style, Weights, to_model_rate},
};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let threads = option(&mut args, "--threads")?.map_or(Ok(4), |count| count.parse())?;
    let language = option(&mut args, "--language")?;
    let clean = flag(&mut args, "--clean");
    let style = Style {
        language: language.as_deref(),
        clean,
    };
    let [model, clips @ ..] = args.as_slice() else {
        return Err(
            "usage: transcribe <model.sdrmmnn> <clip.wav>... [--threads N] [--language CODE] [--clean]"
                .into(),
        );
    };
    let started = Instant::now();
    let recogniser = Recogniser::load(mapped(model)?)?;
    println!("loaded in {:.2?}", started.elapsed());
    for clip in clips {
        let pcm = wav_pcm(&std::fs::read(clip)?)?;
        let started = Instant::now();
        let text = match &recogniser {
            Recogniser::Cohere(model) => model.transcribe_as(&pcm, threads, style)?,
            other @ Recogniser::Parakeet(_) => other.transcribe(&pcm, threads)?,
        };
        let took = started.elapsed();
        println!(
            "{clip}: {:.1} s of audio in {took:.2?} on {threads} threads: {text}",
            pcm.len() as f64 / f64::from(SAMPLE_RATE_HZ)
        );
    }
    Ok(())
}

fn mapped(path: &str) -> std::io::Result<Weights> {
    let file = std::fs::File::open(path)?;
    Ok(Weights::new(unsafe { memmap2::Mmap::map(&file) }?))
}

/// The value after `name`, taken out of `args`.
fn option(args: &mut Vec<String>, name: &str) -> Result<Option<String>, Box<dyn Error>> {
    let Some(at) = args.iter().position(|arg| arg == name) else {
        return Ok(None);
    };
    let value = args
        .get(at + 1)
        .ok_or(format!("{name} needs a value"))?
        .clone();
    args.drain(at..at + 2);
    Ok(Some(value))
}

fn flag(args: &mut Vec<String>, name: &str) -> bool {
    let found = args.iter().position(|arg| arg == name);
    if let Some(at) = found {
        args.remove(at);
    }
    found.is_some()
}

/// The clip as mono at the model's rate.
fn wav_pcm(bytes: &[u8]) -> Result<Vec<f32>, Box<dyn Error>> {
    if bytes.get(..4) != Some(&b"RIFF"[..]) || bytes.get(8..12) != Some(&b"WAVE"[..]) {
        return Err("not a WAV file".into());
    }
    let mut format = None;
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let len = u32::from_le_bytes(bytes[at + 4..at + 8].try_into()?) as usize;
        let body = bytes.get(at + 8..at + 8 + len).ok_or("truncated wav")?;
        if id == b"fmt " {
            format = Some(channels_and_rate(body)?);
        } else if id == b"data" {
            let (channels, rate) = format.ok_or("data chunk before fmt chunk")?;
            let interleaved: Vec<f32> = body
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32768.0)
                .collect();
            return Ok(to_model_rate(&mono_mix(&interleaved, channels), rate)?);
        }
        at += 8 + len + (len & 1);
    }
    Err("no data chunk".into())
}

/// The channel count and rate of a 16-bit PCM fmt chunk; anything else is refused.
fn channels_and_rate(fmt: &[u8]) -> Result<(usize, u32), Box<dyn Error>> {
    let field = |at: usize| {
        fmt.get(at..at + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    };
    let tag = field(0).ok_or("short fmt chunk")?;
    let coding = if tag == 0xFFFE { field(24) } else { Some(tag) };
    if coding != Some(1) || field(14) != Some(16) {
        return Err("only 16-bit PCM WAV is supported".into());
    }
    let channels = usize::from(field(2).ok_or("short fmt chunk")?);
    let rate = u32::from_le_bytes(fmt.get(4..8).ok_or("short fmt chunk")?.try_into()?);
    Ok((channels, rate))
}
