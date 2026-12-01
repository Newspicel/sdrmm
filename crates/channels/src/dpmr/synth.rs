use num_complex::Complex;
use sdrmm_dsp::{ParityCode, crc_msb_bits, crc8_msb};

use sdrmm_modem::synth::{bits, c4fm, dibits, filler};

const BAUD: f64 = 2_400.0;
const DEVIATION_HZ: f64 = 1_050.0;
const RRC_ALPHA: f64 = 0.2;

const FS1: u64 = 0x57FF_5F75_D577;
const FS2: u64 = 0x5F_F77D;
const FS3: u64 = 0x7D_DFF5;

const CHANNEL_CODES: [u32; 64] = [
    0x57_5F77, 0x57_7577, 0x57_DD75, 0x57_F775, 0x55_577D, 0x55_7D7D, 0x55_D57F, 0x55_FF7F,
    0x5F_555F, 0x5F_7F5F, 0x5F_D75D, 0x5F_FD5D, 0x5D_5D55, 0x5D_7755, 0x5D_DF57, 0x5D_F557,
    0x77_5DD7, 0x77_77D7, 0x77_DFD5, 0x77_F5D5, 0x75_55DD, 0x75_7FDD, 0x75_D7DF, 0x75_FDDF,
    0x7F_57FF, 0x7F_7DFF, 0x7F_D5FD, 0x7F_FFFD, 0x7D_5FF5, 0x7D_75F5, 0x7D_DDF7, 0x7D_F7F7,
    0xD7_55F7, 0xD7_7FF7, 0xD7_D7F5, 0xD7_FDF5, 0xD5_5DFD, 0xD5_77FD, 0xD5_DFFF, 0xD5_F5FF,
    0xDF_5FDF, 0xDF_75DF, 0xDF_DDDD, 0xDF_F7DD, 0xDD_57D5, 0xDD_7DD5, 0xDD_D5D7, 0xDD_FFD7,
    0xF7_5757, 0xF7_7D57, 0xF7_D555, 0xF7_FF55, 0xF5_5F5D, 0xF5_755D, 0xF5_DD5F, 0xF5_F75F,
    0xFF_5D7F, 0xFF_777F, 0xFF_DF7D, 0xFF_F57D, 0xFD_5575, 0xFD_7F75, 0xFD_D777, 0xFD_FD77,
];

pub struct Call {
    pub channel_code: u8,
    pub called: u32,
    pub own: u32,
    pub mode: u8,
}

impl Default for Call {
    fn default() -> Self {
        Self {
            channel_code: 37,
            called: 0x00_FFFF,
            own: 0x12_3456,
            mode: 1,
        }
    }
}

#[must_use]
pub fn transmission(call: &Call, rate: f64) -> Vec<Complex<f32>> {
    transmission_with_voice(call, &[[false; 72]; 32], rate)
}

#[must_use]
pub fn transmission_with_unreadable_header(call: &Call, rate: f64) -> Vec<Complex<f32>> {
    keyed_transmission(call, &[[false; 72]; 32], false, true, rate)
}

/// A call that fades out before its end frame.
#[must_use]
pub fn faded_transmission(call: &Call, rate: f64) -> Vec<Complex<f32>> {
    keyed_transmission(call, &[[false; 72]; 32], true, false, rate)
}

#[must_use]
pub fn transmission_with_voice(call: &Call, voice: &[[bool; 72]], rate: f64) -> Vec<Complex<f32>> {
    keyed_transmission(call, voice, true, true, rate)
}

fn keyed_transmission(
    call: &Call,
    voice: &[[bool; 72]],
    readable_header: bool,
    ended: bool,
    rate: f64,
) -> Vec<Complex<f32>> {
    let head = |seed: u32| {
        if readable_header {
            header_info(call)
        } else {
            filler(header_info(call).len(), seed)
        }
    };
    let mut symbols = dibits(&filler(400, 67));
    symbols.extend(dibits(&bits(FS1, 48)));
    symbols.extend(dibits(&head(101)));
    symbols.extend(dibits(&channel_code(call.channel_code)));
    symbols.extend(dibits(&head(103)));

    for frames in voice.chunks(16) {
        symbols.extend(dibits(&bits(FS2, 24)));
        symbols.extend(superframe(frames, call));
    }
    if ended {
        symbols.extend(dibits(&bits(FS3, 24)));
    }
    symbols.extend(dibits(&filler(400, 73)));
    c4fm(&symbols, rate, BAUD, DEVIATION_HZ, RRC_ALPHA)
}

fn superframe(frames: &[[bool; 72]], call: &Call) -> Vec<u8> {
    let code = call.channel_code;
    let mut padded = [[false; 72]; 16];
    padded[..frames.len()].copy_from_slice(frames);
    let mut out = Vec::with_capacity(756);
    for section in 0..4usize {
        out.extend(dibits(&control_channel(call, section)));
        for frame in &padded[section * 4..section * 4 + 4] {
            out.extend(dibits(frame));
        }
        if section == 1 {
            out.extend(dibits(&bits(FS2, 24)));
        } else if section != 3 {
            out.extend(dibits(&channel_code(code)));
        }
    }
    debug_assert_eq!(out.len(), 756);
    out
}

fn channel_code(number: u8) -> Vec<bool> {
    bits(u64::from(CHANNEL_CODES[usize::from(number & 0x3F)]), 24)
}

/// The CCH of payload frame `number`: frames 0 and 1 carry the called ID's halves, 2 and 3 the
/// own ID's, each beside the call mode and a CRC-7.
pub(crate) fn control_channel(call: &Call, number: usize) -> Vec<bool> {
    let id = if number < 2 { call.called } else { call.own };
    let half = if number.is_multiple_of(2) {
        id >> 12
    } else {
        id
    } & 0xFFF;
    let mut info = bits(number as u64, 2);
    info.extend(bits(u64::from(half), 12));
    info.extend(bits(u64::from(call.mode) & 0x07, 3));
    info.extend(bits(0, 2 + 2 + 1 + 1 + 18));
    let crc = crc_msb_bits(0x09, 7, 0, info.iter().copied());
    info.extend(bits(u64::from(crc), 7));

    let mut blocks = Vec::with_capacity(72);
    for byte in info.chunks(8) {
        let mut word = [false; 12];
        word[..8].copy_from_slice(byte);
        ParityCode::HAMMING_12_8.encode(&mut word);
        blocks.extend(word);
    }
    let mut interleaved = vec![false; 72];
    for r in 0..12 {
        for c in 0..6 {
            interleaved[r * 6 + c] = blocks[c * 12 + r];
        }
    }
    scrambled(interleaved)
}

fn scrambled(bits: Vec<bool>) -> Vec<bool> {
    let mut sequence = vec![true; bits.len()];
    for i in 9..sequence.len() {
        sequence[i] = sequence[i - 9] ^ sequence[i - 5];
    }
    bits.into_iter()
        .zip(sequence)
        .map(|(bit, key)| bit ^ key)
        .collect()
}

fn header_info(call: &Call) -> Vec<bool> {
    let mut info = bits(0, 4);
    info.extend(bits(u64::from(call.called), 24));
    info.extend(bits(u64::from(call.own), 24));
    info.extend(bits(u64::from(call.mode) & 0x07, 3));
    info.extend(bits(0, 4 + 2 + 11));

    let mut bytes: Vec<u8> = info
        .as_chunks::<8>()
        .0
        .iter()
        .map(|chunk| chunk.iter().fold(0u8, |acc, &b| acc << 1 | u8::from(b)))
        .collect();
    bytes.push(crc8_msb(0x07, 0, &bytes));

    let mut blocks = Vec::with_capacity(120);
    for &byte in &bytes {
        let mut word = [false; 12];
        word[..8].copy_from_slice(&bits(u64::from(byte), 8));
        ParityCode::HAMMING_12_8.encode(&mut word);
        blocks.extend(word);
    }
    let mut interleaved = vec![false; 120];
    for r in 0..12 {
        for c in 0..10 {
            interleaved[r * 10 + c] = blocks[c * 12 + r];
        }
    }
    scrambled(interleaved)
}

/// The reference captures the fixtures are written from.
pub(crate) static RECIPES: &[sdrmm_modem::synth::Recipe] = &[sdrmm_modem::synth::Recipe {
    stem: "dpmr_calls_48k",
    rate: sdrmm_modem::synth::AUDIO_HZ,
    note: "dpmr channel at 0 Hz -> units 1193040 to 1193047, each to 65535, eight calls",
    iq: || {
        Ok(sdrmm_modem::synth::spaced(
            (0..8).map(fixture_call),
            0.3,
            sdrmm_modem::synth::AUDIO_HZ,
        ))
    },
}];

fn fixture_call(index: u32) -> Vec<Complex<f32>> {
    let call = Call {
        own: 0x12_3450 + index,
        ..Call::default()
    };
    transmission(&call, sdrmm_modem::synth::AUDIO_HZ)
}
