use sdrmm_decoder::encoder::{Encoder, EncoderParams};
use sdrmm_dsp::EmissionMeter;
use serde_json::json;

use super::*;
use crate::weak_signal::{fixture::white, ftx::FtxDecoder};

/// A slot boundary even in both modes: `2027-01-15T08:00:00Z`.
const EPOCH_SLOT_S: f64 = 1_800_000_000.0;
const BLOCK: usize = 60;
const RATE: f64 = 12_000.0;

fn at(audio_hz: f64) -> FtxEncoderSettings {
    FtxEncoderSettings {
        audio_hz,
        ..FtxEncoderSettings::default()
    }
}

fn modulator<M: Slotted>(audio_hz: f64) -> FtxModulator<M> {
    FtxModulator::new(&at(audio_hz)).expect("valid settings")
}

fn queued<M: Slotted>(text: &str, audio_hz: f64) -> FtxModulator<M> {
    let mut tx = modulator::<M>(audio_hz);
    let payload = compose_for::<M>(&json!({ "text": text })).expect("composes");
    tx.submit(payload).expect("queues");
    tx
}

/// What a transmitter airs, as USB audio, over `len` samples from `from_s` on the UTC clock:
/// each block asked for in turn as the encoder's clock would, silence where nothing is keyed.
fn aired<M: Slotted>(tx: &mut FtxModulator<M>, from_s: f64, len: usize) -> Vec<f32> {
    let mut audio = vec![0.0; len];
    let mut block = [Complex::new(0.0, 0.0); BLOCK];
    for (index, chunk) in audio.chunks_mut(BLOCK).enumerate() {
        let now_s = from_s + (index * BLOCK) as f64 / RATE;
        let written = tx.generate_at(&mut block[..chunk.len()], now_s);
        for (sample, keyed) in chunk.iter_mut().zip(&block[..written]) {
            *sample = keyed.re;
        }
    }
    audio
}

/// The first sample keyed, in seconds after `from_s`.
fn first_keyed(audio: &[f32], from_s: f64) -> f64 {
    let first = audio
        .iter()
        .position(|sample| *sample != 0.0)
        .expect("keyed");
    from_s + first as f64 / RATE
}

/// White noise for a signal of unit amplitude heard `snr_db` above the noise in 2.5 kHz.
fn noise(len: usize, snr_db: f32, seed: u64) -> Vec<f32> {
    let share = 2_500.0 / (RATE as f32 / 2.0);
    white(
        len,
        (0.5 / (10f32.powf(snr_db / 10.0) * share)).sqrt(),
        seed,
    )
}

/// Every message in `texts`, each from its own encoder in the same period at its own
/// frequency, heard through noise by this repository's decoder.
fn heard<M: Slotted>(
    decoder: &mut FtxDecoder,
    texts: &[&str],
    snr_db: f32,
    slot: u64,
) -> Vec<(String, f32)> {
    let protocol = M::MODE.protocol;
    let lead_s = 2.0;
    let from_s = EPOCH_SLOT_S + slot as f64 * M::MODE.period_s() - lead_s;
    let lead = (lead_s * RATE) as usize;
    let mut band = noise(lead + protocol.fft_samples, snr_db, 0xF7 + slot);
    for (index, text) in texts.iter().enumerate() {
        let audio_hz = 500.0 + 400.0 * index as f64;
        let mut tx = queued::<M>(text, audio_hz);
        for (sum, sample) in
            band.iter_mut()
                .zip(aired(&mut tx, from_s, lead + protocol.slot_samples))
        {
            *sum += sample;
        }
    }
    let window = slot * protocol.slot_samples as u64;
    let mut found: Vec<(String, f32)> = decoder
        .decode(&band[lead..], window, 200.0, 3_000.0, 100)
        .into_iter()
        .map(|found| (found.text, found.start_s))
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

fn assert_heard<M: Slotted>(texts: &[&str], snr_db: f32) {
    let mut decoder = FtxDecoder::new(M::MODE.protocol);
    let found = heard::<M>(&mut decoder, texts, snr_db, 0);
    let mut expected: Vec<&str> = texts.to_vec();
    expected.sort_unstable();
    let read: Vec<&str> = found.iter().map(|(text, _)| text.as_str()).collect();
    assert_eq!(read, expected, "{}", M::MODE.base.name);
    for (text, start_s) in &found {
        assert!(
            (f64::from(*start_s) - M::MODE.start_s).abs() < 0.03,
            "{text} started {start_s} s into its slot"
        );
    }
}

#[test]
fn ft8_messages_come_back_word_for_word_through_noise() {
    assert_heard::<Ft8>(
        &[
            "CQ K1ABC FN42",
            "K1ABC W9XYZ -12",
            "W9XYZ K1ABC R-09",
            "K1ABC W9XYZ RR73",
            "CQ DX G4ABC IO91",
            "TNX BOB 73 GL",
        ],
        -14.0,
    );
}

#[test]
fn ft4_messages_come_back_word_for_word_through_noise() {
    assert_heard::<Ft4>(
        &[
            "CQ JA1ABC PM95",
            "JA1ABC W9XYZ +03",
            "W9XYZ JA1ABC RRR",
            "JA1ABC W9XYZ 73",
            "CQ TEST K1ABC FN42",
            "PSE QSY 7047",
        ],
        -10.0,
    );
}

#[test]
fn a_long_call_heard_once_resolves_its_hash_later() {
    let mut decoder = FtxDecoder::new(&FT8);
    let first = heard::<Ft8>(&mut decoder, &["CQ PJ4/K1ABC"], -10.0, 0);
    assert_eq!(
        first.first().map(|(text, _)| text.as_str()),
        Some("CQ PJ4/K1ABC")
    );
    let reply = heard::<Ft8>(
        &mut decoder,
        &["W9XYZ PJ4/K1ABC -12", "PJ4/K1ABC W1AW RR73"],
        -10.0,
        1,
    );
    let read: Vec<&str> = reply.iter().map(|(text, _)| text.as_str()).collect();
    assert_eq!(read, ["PJ4/K1ABC <...> RR73", "W9XYZ <PJ4/K1ABC> -12"]);
}

#[test]
fn a_burst_waits_for_the_period_its_slot_admits() {
    let odd_s = EPOCH_SLOT_S + 15.0;
    for (slot, starts_s) in [
        (FtxSlot::Next, odd_s + 0.5),
        (FtxSlot::Odd, odd_s + 0.5),
        (FtxSlot::Even, odd_s + 15.5),
    ] {
        let mut tx = modulator::<Ft8>(1_000.0);
        let message = json!({ "text": "CQ K1ABC FN42", "slot": slot });
        tx.submit(compose_for::<Ft8>(&message).unwrap()).unwrap();
        let from_s = odd_s - 1.0;
        let audio = aired(&mut tx, from_s, 40 * RATE as usize);
        let keyed = first_keyed(&audio, from_s);
        assert!(
            (keyed - starts_s).abs() < BLOCK as f64 / RATE,
            "{slot:?} keyed at {keyed}"
        );
    }
}

#[test]
fn queued_messages_each_wait_for_their_own_period() {
    let mut tx = modulator::<Ft8>(1_000.0);
    for slot in ["even", "odd", "odd"] {
        let message = json!({ "text": "CQ K1ABC FN42", "slot": slot });
        tx.submit(compose_for::<Ft8>(&message).unwrap()).unwrap();
    }
    let audio = aired(&mut tx, EPOCH_SLOT_S, 60 * RATE as usize);
    let keyed: Vec<bool> = audio
        .chunks(FT8.slot_samples)
        .map(|period| period.iter().any(|sample| *sample != 0.0))
        .collect();
    assert_eq!(keyed, [true, true, false, true]);
}

#[test]
fn ft4_starts_three_tenths_into_its_period() {
    let mut tx = queued::<Ft4>("CQ K1ABC FN42", 1_000.0);
    let from_s = EPOCH_SLOT_S + 7.5 - 0.2;
    let keyed = first_keyed(&aired(&mut tx, from_s, 10 * RATE as usize), from_s);
    assert!(
        (keyed - (EPOCH_SLOT_S + 7.8)).abs() < BLOCK as f64 / RATE,
        "{keyed}"
    );
}

#[test]
fn a_message_too_late_for_its_period_takes_the_next() {
    assert_eq!(
        FT8_TX.next_start(EPOCH_SLOT_S + 1.2, FtxSlot::Next),
        EPOCH_SLOT_S + 0.5
    );
    assert_eq!(
        FT8_TX.next_start(EPOCH_SLOT_S + 1.6, FtxSlot::Next),
        EPOCH_SLOT_S + 15.5
    );
    assert_eq!(
        FT8_TX.next_start(EPOCH_SLOT_S + 1.6, FtxSlot::Even),
        EPOCH_SLOT_S + 30.5
    );
    assert_eq!(
        FT4_TX.next_start(EPOCH_SLOT_S + 0.7, FtxSlot::Next),
        EPOCH_SLOT_S + 0.3
    );
    assert_eq!(
        FT4_TX.next_start(EPOCH_SLOT_S + 0.9, FtxSlot::Next),
        EPOCH_SLOT_S + 7.8
    );
    assert_eq!(
        FT4_TX.next_start(EPOCH_SLOT_S + 0.9, FtxSlot::Odd),
        EPOCH_SLOT_S + 7.8
    );
    assert_eq!(
        FT4_TX.next_start(EPOCH_SLOT_S + 0.9, FtxSlot::Even),
        EPOCH_SLOT_S + 15.3
    );
}

#[test]
fn queued_messages_go_out_in_consecutive_periods_and_the_queue_is_bounded() {
    let mut tx = modulator::<Ft4>(1_000.0);
    for _ in 0..MAX_WAITING {
        tx.submit(compose_for::<Ft4>(&json!({ "text": "CQ K1ABC FN42" })).unwrap())
            .unwrap();
    }
    let refused = tx.submit(compose_for::<Ft4>(&json!({ "text": "73" })).unwrap());
    assert!(matches!(refused, Err(EncoderError::Message { .. })));
    let audio = aired(
        &mut tx,
        EPOCH_SLOT_S,
        (7.5 * MAX_WAITING as f64 * RATE) as usize,
    );
    let span = super::super::synth::span(&FT4);
    let bursts = audio
        .chunks(FT4.slot_samples)
        .filter(|period| period.iter().filter(|sample| **sample != 0.0).count() >= span - 2)
        .count();
    assert_eq!(bursts, MAX_WAITING);
}

/// One whole burst as the encoder hands it to a transmitter.
fn burst<M: Slotted>(audio_hz: f64) -> Vec<Complex<f32>> {
    let mut tx = queued::<M>("CQ K1ABC FN42", audio_hz);
    let mut iq = vec![Complex::new(0.0, 0.0); M::MODE.protocol.slot_samples];
    let written = tx.generate_at(&mut iq, EPOCH_SLOT_S + M::MODE.start_s);
    iq.truncate(written);
    iq
}

#[test]
fn a_burst_is_the_synthesised_waveform_and_keeps_inside_its_declared_width() {
    for (protocol, iq, width_hz) in [
        (&FT8, burst::<Ft8>(1_500.0), FT8_TX.width_hz),
        (&FT4, burst::<Ft4>(1_500.0), FT4_TX.width_hz),
    ] {
        let tones = protocol.tones_for(message::pack("CQ K1ABC FN42").unwrap());
        let mut wave = Vec::new();
        super::super::synth::waveform(protocol, &tones[..protocol.symbols], 1_500.0, &mut wave);
        assert_eq!(iq, wave);
        let mut meter = EmissionMeter::new(RATE);
        meter.push(&iq);
        let occupied = meter.occupied_hz().expect("measured");
        assert!(
            occupied <= width_hz,
            "{occupied} Hz wider than {width_hz} Hz"
        );
    }
}

#[test]
fn compose_packs_what_the_decoder_reads_and_refuses_the_rest() {
    let payload = compose("ft8", &json!({ "text": "  cq   k1abc fn42 " })).unwrap();
    let TxPayload::Frame(octets) = payload else {
        panic!("a frame");
    };
    assert_eq!(octets.len(), FRAME_OCTETS);
    let packed = message::pack("CQ K1ABC FN42").unwrap();
    assert_eq!(read_frame(&octets), Some((packed, FtxSlot::Next)));
    let odd = json!({ "text": "CQ K1ABC FN42", "slot": "odd" });
    let odd = compose("ft8", &odd).unwrap().frame("ft8").unwrap();
    assert_eq!(read_frame(&odd), Some((packed, FtxSlot::Odd)));
    for refused in [
        json!({ "text": "" }),
        json!({ "text": "THIS IS FAR TOO LONG" }),
        json!({}),
        json!({ "text": "CQ K1ABC FN42", "slot": "never" }),
    ] {
        assert!(
            matches!(compose("ft8", &refused), Err(EncoderError::Message { .. })),
            "{refused}"
        );
    }
    assert_eq!(payload_bits(&[0; 9]), None);
    assert_eq!(payload_bits(&[0xFF; 10]), None);
}

#[test]
fn a_frame_of_another_length_or_slot_is_refused() {
    let whole = frame_of(message::pack("CQ K1ABC FN42").unwrap(), FtxSlot::Even);
    let mut bad_slot = whole.clone();
    bad_slot[PAYLOAD_OCTETS] = 3;
    for frame in [whole[..PAYLOAD_OCTETS].to_vec(), bad_slot] {
        let refused = modulator::<Ft8>(1_000.0).submit(TxPayload::Frame(frame));
        assert!(matches!(refused, Err(EncoderError::Message { .. })));
    }
    assert!(
        modulator::<Ft8>(1_000.0)
            .submit(TxPayload::Frame(whole))
            .is_ok()
    );
}

#[test]
fn a_stored_slot_setting_and_a_cleared_call_still_open() {
    let settings = json!({ "slot": "odd", "my_call": null, "my_grid": null, "audio_hz": 900.0 });
    let params = EncoderParams {
        type_id: "ft8".to_owned(),
        settings,
    };
    assert!(ft8_encoder().open(&params).is_ok());
}

#[test]
fn the_registered_encoders_open_on_their_defaults_and_send_messages() {
    for encoder in [ft8_encoder(), ft4_encoder()] {
        let descriptor = encoder.descriptor();
        let params = EncoderParams {
            type_id: descriptor.type_id.clone(),
            settings: descriptor.defaults.clone(),
        };
        let mut tx = encoder.open(&params).expect("opens");
        let payload = encoder
            .compose(&json!({ "text": "CQ K1ABC FN42" }))
            .expect("composes");
        tx.submit(payload).expect("queues");
        assert_eq!(descriptor.rate_hz, RATE);
        assert_eq!(descriptor.message.len(), 2);
        assert_eq!(
            descriptor.answers,
            [EventKind::new(descriptor.type_id.as_str())]
        );
        assert!(encoder.exchange().is_some());
    }
}

fn assert_inside_mask<M: Slotted>(audio_hz: f64) {
    let mut meter = sdrmm_decoder::encoder::mask_meter(RATE, &mask_of::<M>(&at(audio_hz)));
    meter.push(&burst::<M>(audio_hz));
    let judged = meter.mask_margin().expect("a margin");
    assert!(judged.margin_db > 0.0, "{audio_hz} Hz: {judged:?}");
}

#[test]
fn a_burst_keeps_inside_the_mask_centred_on_its_tones() {
    for audio_hz in [300.0, 1_500.0, 2_800.0] {
        assert_inside_mask::<Ft8>(audio_hz);
        assert_inside_mask::<Ft4>(audio_hz);
    }
}

#[test]
fn dropping_the_unsent_ends_the_burst_and_empties_the_queue() {
    let mut tx = queued::<Ft8>("CQ K1ABC FN42", 1_000.0);
    let payload = compose_for::<Ft8>(&json!({ "text": "73" })).expect("composes");
    tx.submit(payload).expect("queues");
    let begun = aired(&mut tx, EPOCH_SLOT_S, 2 * RATE as usize);
    assert!(begun.iter().any(|sample| *sample != 0.0));

    assert_eq!(tx.drop_unsent(), 2);
    let after = aired(&mut tx, EPOCH_SLOT_S + 2.0, 40 * RATE as usize);
    assert!(after.iter().all(|sample| *sample == 0.0));
    assert_eq!(tx.drop_unsent(), 0);
}

#[test]
fn only_the_tones_make_another_signal() {
    let encoder = ft8_encoder();
    let with = |settings| EncoderParams {
        type_id: "ft8".to_owned(),
        settings,
    };
    let held = with(json!({ "my_call": "K1ABC", "audio_hz": 1_200.0 }));
    let moved = with(json!({ "my_call": "K1ABC", "audio_hz": 1_300.0 }));
    let located = with(json!({ "my_call": "K1ABD", "my_grid": "FN42", "audio_hz": 1_200.0 }));
    let refused = with(json!({ "audio_hz": 9e9 }));
    assert!(encoder.same_signal(&held, &located));
    assert!(!encoder.same_signal(&held, &moved));
    assert!(!encoder.same_signal(&held, &refused));
}
