use num_complex::Complex;
use sdrmm_dsp::Bptc196;
use sdrmm_modem::synth::{AUDIO_HZ, Render, Signal};

use sdrmm_modem::synth::{bits, dibits, filler};
mod private;
pub use private::{Privacy, VendorCipher, private_transmission};

pub use crate::dmr::air::Call;
use crate::dmr::air::{
    Embedded, Sender, cach, coded_burst, data_burst, terminator, voice_burst, voice_header,
    with_crc,
};
use crate::dmr::{
    DT_CSBK, DT_MBC_CONTINUATION, DT_MBC_HEADER, DT_PI_HEADER, DT_RATE_HALF_DATA, DT_RATE_ONE_DATA,
    DT_RATE_THREE_QUARTER_DATA, RATE_ONE_CODED_BITS, RATE_ONE_DATA_BITS, RATE_ONE_PAD_AT,
    RATE_ONE_PAD_BITS, TRELLIS, TRELLIS_DATA_BITS, TRELLIS_DIBITS, TRELLIS_ORDER, TRELLIS_STEPS,
};

const BAUD: f64 = 4_800.0;
const DEVIATION_HZ: f64 = 1_944.0;
const RRC_ALPHA: f64 = 0.2;

const SLOT_SYMBOLS: usize = 144;
const BURST_SYMBOLS: usize = 132;

#[must_use]
pub fn transmission(call: &Call, rate: f64) -> Vec<Complex<f32>> {
    let voice: [[bool; 216]; 6] = std::array::from_fn(|_| {
        let mut payload = [false; 216];
        payload[..108].copy_from_slice(&filler(108, u32::from(call.color_code) + 17));
        payload[108..].copy_from_slice(&filler(108, u32::from(call.color_code) + 23));
        payload
    });
    transmission_with_voice(call, &voice, rate)
}

#[must_use]
pub fn simplex_transmission(call: &Call, rate: f64) -> Vec<Complex<f32>> {
    simplex_bursts(&call_bursts(call), rate)
}

/// A mobile's direct transmission, burst by burst.
#[must_use]
pub fn simplex_bursts(bursts: &[Vec<bool>], rate: f64) -> Vec<Complex<f32>> {
    let mut tx = Keyed::default();
    for burst in bursts {
        tx.burst(&Sender::Mobile.sourced(burst.clone()));
    }
    tx.modulate(rate)
}

#[must_use]
pub fn repeater_transmission(call: &Call, slot: u8, rate: f64) -> Vec<Complex<f32>> {
    repeater_calls(call, None, slot, rate)
}

#[must_use]
pub fn dual_slot_transmission(slot_one: &Call, slot_two: &Call, rate: f64) -> Vec<Complex<f32>> {
    repeater_calls(slot_one, Some(slot_two), 1, rate)
}

fn repeater_calls(
    first: &Call,
    second: Option<&Call>,
    first_slot: u8,
    rate: f64,
) -> Vec<Complex<f32>> {
    let first_bursts = call_bursts(first);
    let second_bursts = second.map(call_bursts);
    let mut symbols = Vec::new();
    symbols.extend(dibits(&filler(800, 73)).into_iter().map(Some));
    for (index, first_burst) in first_bursts.iter().enumerate() {
        append_repeater_burst(&mut symbols, first_burst, first_slot);
        if let Some(second_bursts) = &second_bursts {
            append_repeater_burst(&mut symbols, &second_bursts[index], 2);
        } else {
            symbols.extend(
                dibits(&filler(288, 91 + index as u32))
                    .into_iter()
                    .map(Some),
            );
        }
    }
    symbols.extend(dibits(&filler(400, 101)).into_iter().map(Some));
    Keyed { symbols }.modulate(rate)
}

/// Two repeater timeslots, burst by burst; a slot out of bursts carries filler.
#[must_use]
pub fn repeater_slots(first: &[Vec<bool>], second: &[Vec<bool>], rate: f64) -> Vec<Complex<f32>> {
    let mut symbols = Vec::new();
    symbols.extend(dibits(&filler(800, 73)).into_iter().map(Some));
    for index in 0..first.len().max(second.len()) {
        for (slot, bursts) in [(1u8, first), (2, second)] {
            match bursts.get(index) {
                Some(burst) => append_repeater_burst(&mut symbols, burst, slot),
                None => symbols.extend(
                    dibits(&filler(288, 91 + 2 * index as u32 + u32::from(slot)))
                        .into_iter()
                        .map(Some),
                ),
            }
        }
    }
    symbols.extend(dibits(&filler(400, 101)).into_iter().map(Some));
    Keyed { symbols }.modulate(rate)
}

/// A call's bursts: its voice LC header, one voice superframe and its terminator.
#[must_use]
pub fn call_bursts(call: &Call) -> Vec<Vec<bool>> {
    let voice: [[bool; 216]; 6] = std::array::from_fn(|_| {
        let mut payload = [false; 216];
        payload[..108].copy_from_slice(&filler(108, u32::from(call.color_code) + 17));
        payload[108..].copy_from_slice(&filler(108, u32::from(call.color_code) + 23));
        payload
    });
    call_bursts_with_voice(call, &voice)
}

fn call_bursts_with_voice(call: &Call, voice: &[[bool; 216]; 6]) -> Vec<Vec<bool>> {
    lc_bursts(call, &call.link_control(), voice)
}

/// A call's bursts under link control the caller lays out itself, as the vendors do.
pub(crate) fn lc_bursts(call: &Call, lc: &[bool], voice: &[[bool; 216]; 6]) -> Vec<Vec<bool>> {
    let mut bursts = vec![voice_header(call.color_code, lc)];
    bursts.extend(superframe(call.color_code, lc, voice));
    bursts.push(terminator(call.color_code, lc));
    bursts
}

fn superframe(
    color_code: u8,
    lc: &[bool],
    voice: &[[bool; 216]; 6],
) -> impl Iterator<Item = Vec<bool>> {
    let embedded = Embedded::new(lc);
    voice
        .iter()
        .enumerate()
        .map(move |(index, voice)| voice_burst(color_code, embedded.signalling(index), voice))
}

fn append_repeater_burst(symbols: &mut Vec<Option<u8>>, burst: &[bool], slot: u8) {
    symbols.extend(dibits(&cach(slot, 0, &[])).into_iter().map(Some));
    symbols.extend(
        dibits(&Sender::Base.sourced(burst.to_vec()))
            .into_iter()
            .map(Some),
    );
}

#[must_use]
pub(crate) fn transmission_with_voice(
    call: &Call,
    voice: &[[bool; 216]; 6],
    rate: f64,
) -> Vec<Complex<f32>> {
    let mut tx = Keyed::default();
    for burst in lc_bursts(call, &call.link_control(), voice) {
        tx.burst(&burst);
    }
    tx.modulate(rate)
}

#[must_use]
pub fn csbk(
    color_code: u8,
    opcode: u8,
    destination: u32,
    source: u32,
    rate: f64,
) -> Vec<Complex<f32>> {
    csbk_with_fid(color_code, 0, opcode, destination, source, rate)
}

#[must_use]
pub(crate) fn csbk_with_fid(
    color_code: u8,
    fid: u8,
    opcode: u8,
    destination: u32,
    source: u32,
    rate: f64,
) -> Vec<Complex<f32>> {
    let mut payload = bits(u64::from(opcode) & 0x3F, 8);
    payload.extend(bits(u64::from(fid), 8));
    payload.extend(bits(0, 16));
    payload.extend(bits(u64::from(destination), 24));
    payload.extend(bits(u64::from(source), 24));
    csbk_bits(color_code, &payload, rate)
}

/// A CSBK whose body the caller lays out itself, for the opcodes that carry something other than
/// a pair of addresses. `head` is the 80 bits before the checksum.
#[must_use]
pub(crate) fn csbk_bits(color_code: u8, head: &[bool], rate: f64) -> Vec<Complex<f32>> {
    let mut payload = head.to_vec();
    payload.resize(80, false);
    let payload = with_crc(payload, 0xA5A5);

    let call = Call {
        color_code,
        ..Call::default()
    };
    let mut tx = Keyed::default();
    for _ in 0..3 {
        tx.burst(&data_burst(call.color_code, DT_CSBK, &payload));
    }
    tx.modulate(rate)
}

/// A Tier III control channel handing out a logical channel, repeated the way a real site keeps
/// announcing a call for as long as it runs.
#[must_use]
pub fn tier_three_grant(
    color_code: u8,
    logical_channel: u16,
    slot: u8,
    destination: u32,
    source: u32,
    repeats: usize,
    rate: f64,
) -> Vec<Complex<f32>> {
    const TALKGROUP_VOICE_GRANT: u64 = 0b110001;

    let mut payload = vec![false; 80];
    write(&mut payload, 2, 6, TALKGROUP_VOICE_GRANT);
    write(&mut payload, 16, 12, u64::from(logical_channel));
    payload[28] = slot == 2;
    write(&mut payload, 32, 24, u64::from(destination));
    write(&mut payload, 56, 24, u64::from(source));

    let mut iq = Vec::new();
    for _ in 0..repeats {
        iq.extend(csbk_bits(color_code, &payload, rate));
    }
    iq
}

/// A Capacity Plus repeater saying which logical channel the system is resting on, repeated the
/// way a real one keeps saying it. Every repeater of a system names the same one.
#[must_use]
pub fn capacity_plus_status(
    color_code: u8,
    rest_channel: u8,
    repeats: usize,
    rate: f64,
) -> Vec<Complex<f32>> {
    const CHANNEL_STATUS: u64 = 0x3E;
    const MOTOROLA: u64 = 0x10;

    let mut payload = vec![false; 80];
    write(&mut payload, 2, 6, CHANNEL_STATUS);
    write(&mut payload, 8, 8, MOTOROLA);
    write(&mut payload, 16, 2, 3);
    write(&mut payload, 20, 4, u64::from(rest_channel));

    let mut iq = Vec::new();
    for _ in 0..repeats {
        iq.extend(csbk_bits(color_code, &payload, rate));
    }
    iq
}

/// A trellis-coded data burst, the payload a data call carries once its header is out of the way.
#[must_use]
pub fn rate_three_quarter_data(
    color_code: u8,
    payload: &[bool; TRELLIS_DATA_BITS],
    rate: f64,
) -> Vec<Complex<f32>> {
    let call = Call {
        color_code,
        ..Call::default()
    };
    let mut tx = Keyed::default();
    for _ in 0..3 {
        tx.burst(&trellis_burst(&call, payload));
    }
    tx.modulate(rate)
}

#[must_use]
pub fn rate_half_data(
    color_code: u8,
    payload: &[bool; Bptc196::DATA_BITS],
    rate: f64,
) -> Vec<Complex<f32>> {
    let call = Call {
        color_code,
        ..Call::default()
    };
    let mut tx = Keyed::default();
    for _ in 0..3 {
        tx.burst(&data_burst(call.color_code, DT_RATE_HALF_DATA, payload));
    }
    tx.modulate(rate)
}

#[must_use]
pub fn rate_one_data(
    color_code: u8,
    payload: &[bool; RATE_ONE_DATA_BITS],
    rate: f64,
) -> Vec<Complex<f32>> {
    let call = Call {
        color_code,
        ..Call::default()
    };
    let mut tx = Keyed::default();
    for _ in 0..3 {
        tx.burst(&uncoded_burst(&call, payload));
    }
    tx.modulate(rate)
}

fn uncoded_burst(call: &Call, payload: &[bool; RATE_ONE_DATA_BITS]) -> Vec<bool> {
    let mut coded = [false; RATE_ONE_CODED_BITS];
    coded[..RATE_ONE_PAD_AT].copy_from_slice(&payload[..RATE_ONE_PAD_AT]);
    coded[RATE_ONE_PAD_AT + RATE_ONE_PAD_BITS..].copy_from_slice(&payload[RATE_ONE_PAD_AT..]);
    coded_burst(call.color_code, DT_RATE_ONE_DATA, &coded)
}

pub(crate) fn trellis_burst(call: &Call, payload: &[bool; TRELLIS_DATA_BITS]) -> Vec<bool> {
    let coded = trellis_encode(payload);
    coded_burst(call.color_code, DT_RATE_THREE_QUARTER_DATA, &coded)
}

fn trellis_encode(payload: &[bool; TRELLIS_DATA_BITS]) -> Vec<bool> {
    let mut tribits = [0u8; TRELLIS_STEPS];
    for (tribit, chunk) in tribits.iter_mut().zip(payload.as_chunks::<3>().0) {
        *tribit = u8::from(chunk[0]) << 2 | u8::from(chunk[1]) << 1 | u8::from(chunk[2]);
    }
    let mut steps = [[0u8; 2]; TRELLIS_STEPS];
    TRELLIS.encode(&tribits, &mut steps);
    let mut dibits = [0u8; TRELLIS_DIBITS];
    TRELLIS_ORDER.scatter(steps.as_flattened(), &mut dibits);

    let mut air = vec![false; TRELLIS_DIBITS * 2];
    for (pair, &dibit) in air.as_chunks_mut::<2>().0.iter_mut().zip(&dibits) {
        pair[0] = dibit & 2 != 0;
        pair[1] = dibit & 1 != 0;
    }
    air
}

#[must_use]
pub fn channel_definition(
    color_code: u8,
    channel: u16,
    tx_hz: u64,
    rx_hz: u64,
    rate: f64,
) -> Vec<Complex<f32>> {
    multi_block(color_code, channel, tx_hz, rx_hz, false, rate)
}

#[must_use]
pub fn interrupted_channel_definition(
    color_code: u8,
    channel: u16,
    tx_hz: u64,
    rx_hz: u64,
    rate: f64,
) -> Vec<Complex<f32>> {
    multi_block(color_code, channel, tx_hz, rx_hz, true, rate)
}

fn multi_block(
    color_code: u8,
    channel: u16,
    tx_hz: u64,
    rx_hz: u64,
    interrupt: bool,
    rate: f64,
) -> Vec<Complex<f32>> {
    const OPCODE: u64 = 0b101000;

    let mut header = vec![false; 80];
    write(&mut header, 2, 6, OPCODE);
    write(&mut header, 16, 5, 0b00101);
    write(&mut header, 68, 12, u64::from(channel));
    let header = with_crc(header, 0xAAAA);

    let mut block = vec![false; 80];
    block[0] = true;
    write(&mut block, 2, 6, OPCODE);
    write(&mut block, 22, 12, u64::from(channel));
    write(&mut block, 34, 10, tx_hz / 1_000_000);
    write(&mut block, 44, 13, tx_hz % 1_000_000 / 125);
    write(&mut block, 57, 10, rx_hz / 1_000_000);
    write(&mut block, 67, 13, rx_hz % 1_000_000 / 125);
    let continuation = with_crc(block, 0);

    let mut preamble = vec![false; 80];
    write(&mut preamble, 2, 6, 0b111101);
    let preamble = with_crc(preamble, 0xA5A5);

    let call = Call {
        color_code,
        ..Call::default()
    };
    let mut tx = Keyed::default();
    for _ in 0..2 {
        tx.burst(&data_burst(call.color_code, DT_MBC_HEADER, &header));
        if interrupt {
            tx.burst(&data_burst(call.color_code, DT_CSBK, &preamble));
        }
        tx.burst(&data_burst(
            call.color_code,
            DT_MBC_CONTINUATION,
            &continuation,
        ));
    }
    tx.modulate(rate)
}

fn write(bits: &mut [bool], at: usize, width: usize, value: u64) {
    for index in 0..width {
        bits[at + index] = value >> (width - index - 1) & 1 == 1;
    }
}

#[derive(Default)]
struct Keyed {
    symbols: Vec<Option<u8>>,
}

impl Keyed {
    fn burst(&mut self, bits: &[bool]) {
        let burst = dibits(bits);
        assert_eq!(burst.len(), BURST_SYMBOLS, "a DMR burst is 264 bits");
        self.symbols.extend(burst.into_iter().map(Some));
        self.symbols
            .extend(std::iter::repeat_n(None, 2 * SLOT_SYMBOLS - BURST_SYMBOLS));
    }

    fn modulate(self, rate: f64) -> Vec<Complex<f32>> {
        let mut noise = Noise(0x5d5d_7f77);
        sdrmm_modem::synth::c4fm_keyed(&self.symbols, rate, BAUD, DEVIATION_HZ, RRC_ALPHA)
            .into_iter()
            .map(|sample| sample + noise.sample())
            .collect()
    }
}

struct Noise(u32);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0) * 0.01
    }

    fn sample(&mut self) -> Complex<f32> {
        Complex::new(self.next(), self.next())
    }
}

/// The signals a generator offers for this decoder.
pub(crate) static SIGNALS: &[Signal] = &[Signal {
    id: "dmr",
    label: "DMR voice",
    rate_hz: AUDIO_HZ,
    render: Render::Always(dmr),
}];

fn dmr() -> Vec<Complex<f32>> {
    transmission(&Call::default(), AUDIO_HZ)
}
