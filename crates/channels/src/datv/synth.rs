use crate::datv::DatvCodeRate;
use crate::datv::DatvParams;
use crate::datv::DatvStandard;
use num_complex::Complex;
use sdrmm_dsp::FracResampler;
use sdrmm_modem::pulse::{self, Norm};
use sdrmm_modem::synth::{Need, SynthError};
use sdrmm_modem::synth::{Render, Rendered, Signal, WIDEBAND_HZ};

use crate::datv::dvbs2::{
    frame::{ModCod, Modulation},
    gse::{GsePdu, GseWriter},
    receiver::Dvbs2Encoder,
    vlsnr::{VlMode, VlSnrEncoder},
};
use sdrmm_modem::dvb::bb::TransportWriter;
pub use sdrmm_modem::dvb::bb::{Framing, Iscr};
pub use sdrmm_modem::dvb::ldpc::{Frame as LdpcFrame, Ldpc};
use sdrmm_modem::dvb::{PACKET, PunctureRate, dvbs::DvbsEncoder, ldpc::Rate};

pub const SYMBOL_RATE: f64 = 250_000.0;
pub use sdrmm_modem::synth::ts::{Multiplex, PROGRAM_NAME, PROVIDER};
pub const CODE_RATE: DatvCodeRate = DatvCodeRate::ThreeQuarters;

#[must_use]
pub fn params() -> DatvParams {
    DatvParams {
        standard: DatvStandard::DvbS,
        symbol_rate: SYMBOL_RATE,
        code_rate: CODE_RATE,
        ..DatvParams::default()
    }
}

const SPS: usize = 4;
const PULSE_SPAN: usize = 8;

fn elementary(len: usize, seed: u32) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect()
}

#[must_use]
pub fn transport(packets: usize) -> Vec<[u8; PACKET]> {
    let mut multiplex = Multiplex::new();
    (0..packets).map(|_| multiplex.packet()).collect()
}

#[must_use]
pub fn dvbs(seconds: usize) -> Vec<Complex<f32>> {
    dvbs_with(seconds, &params())
}

#[must_use]
pub fn dvbs_with(seconds: usize, p: &DatvParams) -> Vec<Complex<f32>> {
    let wanted = seconds * p.symbol_rate as usize;
    let mut encoder = DvbsEncoder::new(p.code_rate.puncture().unwrap_or(PunctureRate::Half));
    let mut multiplex = Multiplex::new();
    let mut symbols = Vec::with_capacity(wanted);
    while symbols.len() < wanted {
        encoder.packet(&multiplex.packet(), &mut symbols);
    }
    shape_with(&symbols, p)
}

pub const S2_MODULATION: Modulation = Modulation::Qpsk;
pub const S2_RATE: Rate = Rate::R3_4;

pub fn dvbs2(seconds: usize) -> Result<Vec<Complex<f32>>, SynthError> {
    dvbs2_mode(seconds, S2_MODULATION, S2_RATE, true, false)
}

pub fn dvbs2_mode(
    seconds: usize,
    modulation: Modulation,
    rate: Rate,
    short: bool,
    pilots: bool,
) -> Result<Vec<Complex<f32>>, SynthError> {
    let mut multiplex = Multiplex::new();
    dvbs2_carrying(seconds, modulation, rate, short, pilots, || {
        multiplex.packet()
    })
}

/// A DVB-S2 carrier with nothing to carry: normal frames of null packets, which a receiver
/// decodes and no demultiplexer reads.
pub fn dvbs2_idle(seconds: usize) -> Result<Vec<Complex<f32>>, SynthError> {
    dvbs2_carrying(
        seconds,
        S2_MODULATION,
        S2_RATE,
        false,
        true,
        sdrmm_modem::mpegts::null_packet,
    )
}

/// A DVB-S2 carrier that is there for `frames` frames of null packets and no longer.
pub fn dvbs2_burst(
    frames: usize,
    modulation: Modulation,
    rate: Rate,
    short: bool,
    pilots: bool,
) -> Result<Vec<Complex<f32>>, SynthError> {
    let modcod = ModCod::find_for_frame(modulation, rate, short).need("DVB-S2 mode")?;
    let mut encoder = Dvbs2Encoder::new(modcod, short, pilots).need("DVB-S2 encoder")?;
    let packets = vec![sdrmm_modem::mpegts::null_packet(); encoder.capacity()];
    let mut symbols = Vec::new();
    for _ in 0..frames {
        encoder.frame(&packets, &mut symbols);
    }
    Ok(shape(&symbols))
}

fn dvbs2_carrying(
    seconds: usize,
    modulation: Modulation,
    rate: Rate,
    short: bool,
    pilots: bool,
    mut packet: impl FnMut() -> [u8; PACKET],
) -> Result<Vec<Complex<f32>>, SynthError> {
    let wanted = seconds * SYMBOL_RATE as usize;
    let modcod = ModCod::find_for_frame(modulation, rate, short).need("DVB-S2 mode")?;
    let mut encoder = Dvbs2Encoder::new(modcod, short, pilots).need("DVB-S2 encoder")?;
    let mut symbols = Vec::with_capacity(wanted);
    while symbols.len() < wanted {
        let packets: Vec<[u8; PACKET]> = (0..encoder.capacity()).map(|_| packet()).collect();
        encoder.frame(&packets, &mut symbols);
    }
    Ok(shape(&symbols))
}

/// Data frames of [`dvbs2_framed`] between two dummy frames.
const DUMMY_EVERY: usize = 8;

/// A DVB-S2 carrier whose transport stream runs end to end through its frames in `framing`,
/// a packet spanning two where it must, with a dummy frame after every [`DUMMY_EVERY`].
pub fn dvbs2_framed(
    seconds: usize,
    modulation: Modulation,
    rate: Rate,
    short: bool,
    pilots: bool,
    framing: Framing,
) -> Result<Vec<Complex<f32>>, SynthError> {
    let wanted = seconds * SYMBOL_RATE as usize;
    let modcod = ModCod::find_for_frame(modulation, rate, short).need("DVB-S2 mode")?;
    let mut encoder = Dvbs2Encoder::new(modcod, short, pilots).need("DVB-S2 encoder")?;
    let mut writer = TransportWriter::new(framing);
    let mut multiplex = Multiplex::new();
    let mut symbols = Vec::with_capacity(wanted);
    let mut frames = 0;
    while symbols.len() < wanted {
        while !encoder.fills(&writer) {
            writer.push(&multiplex.packet());
        }
        encoder
            .transport(&mut writer, false, &mut symbols)
            .then_some(())
            .need("DVB-S2 frame")?;
        frames += 1;
        if frames % DUMMY_EVERY == 0 {
            encoder.dummy(&mut symbols);
        }
    }
    Ok(shape(&symbols))
}

pub fn dvbs2_superframes(seconds: usize) -> Result<Vec<Complex<f32>>, SynthError> {
    use crate::datv::dvbs2::{pl, superframe};
    let count = (seconds * SYMBOL_RATE as usize).div_ceil(superframe::LENGTH);
    let mode = ModCod::from_index(214).need("256APSK mode")?;
    let mut encoder = Dvbs2Encoder::new(mode, false, false).need("256APSK encoder")?;
    let mut header = Vec::new();
    pl::header(
        pl::Signalling {
            modcod: 214,
            short: false,
            pilots: true,
        },
        &mut header,
    );
    let mut multiplex = Multiplex::new();
    let mut payload = Vec::new();
    while payload.len() < count * superframe::LENGTH {
        let packets: Vec<_> = (0..encoder.capacity())
            .map(|_| multiplex.packet())
            .collect();
        let start = payload.len();
        encoder.frame(&packets, &mut payload);
        payload[start..start + pl::HEADER].copy_from_slice(&header);
    }
    Ok(shape(&superframe::wrap(&payload, 0, true, count)))
}

pub fn dvbs2_annex_e(format: u8, superframes: usize) -> Result<Vec<Complex<f32>>, SynthError> {
    use crate::datv::dvbs2::{
        superframe::{
            coding::Coding,
            synth::{Codes, Dwell, Options, Plframe, Transmitter},
        },
        xfec::Xfec,
    };
    let coding = Coding::Legacy {
        modcod: 4,
        short: format == 3,
    };
    let codec = Xfec::new(coding).need("QPSK 1/2 codec")?;
    let mut multiplex = Multiplex::new();
    let mut carry = 0x47;
    let mut baseband = || {
        let packets: Vec<_> = (0..codec.baseband.capacity())
            .map(|_| multiplex.packet())
            .collect();
        codec
            .baseband
            .build(&packets, &mut carry)
            .need("base band frame")
    };
    let transmitter = Transmitter::new(Codes::default());
    let mut symbols = Vec::new();
    match format {
        2 | 3 => {
            let (size, code) = if format == 2 {
                (64_800, 4)
            } else {
                (16_200, 32 | 4)
            };
            let per = coding.bundled(size).need("whole frames in a bundle")?;
            for _ in 0..superframes {
                let bundles = (0..8)
                    .map(|_| {
                        let basebands = (0..per)
                            .map(|_| baseband())
                            .collect::<Result<Vec<_>, _>>()?;
                        let mut payload = Vec::new();
                        codec
                            .encode_bundle(&basebands, &mut payload)
                            .need("coded bundle")?;
                        Ok((code, payload))
                    })
                    .collect::<Result<Vec<_>, SynthError>>()?;
                symbols.extend(transmitter.bundled(format, &bundles));
            }
        }
        _ => {
            let per = if matches!(format, 6 | 7) { 4 } else { 18 };
            let plframes = (0..per * superframes)
                .map(|_| {
                    let mut frame = Vec::new();
                    codec
                        .encode(&baseband()?, false, &mut frame)
                        .need("coded frame")?;
                    Ok(Plframe::data(coding, 1, frame))
                })
                .collect::<Result<Vec<_>, SynthError>>()?;
            let options = Options {
                frames: per,
                dwell: (format == 5).then_some(Dwell {
                    superframes: 4,
                    cut: 100,
                    extra: 90,
                    gap: 1_000,
                }),
                ..Options::default()
            };
            symbols = transmitter.flexible(format, &plframes, options);
        }
    }
    Ok(shape(&symbols))
}

#[must_use]
pub fn datagram(protocol: u16, label: &[u8], len: usize, seed: u32) -> GsePdu {
    GsePdu {
        protocol,
        label: label.to_vec(),
        data: elementary(len, seed),
    }
}

pub fn dvbs2_generic(seconds: usize, streams: &[u8]) -> Result<Vec<Complex<f32>>, SynthError> {
    generic(seconds, streams, false)
}

/// [`dvbs2_generic`] with its frames marked high efficiency mode.
pub fn dvbs2_generic_high_efficiency(
    seconds: usize,
    streams: &[u8],
) -> Result<Vec<Complex<f32>>, SynthError> {
    generic(seconds, streams, true)
}

fn generic(
    seconds: usize,
    streams: &[u8],
    high_efficiency: bool,
) -> Result<Vec<Complex<f32>>, SynthError> {
    let wanted = seconds * SYMBOL_RATE as usize;
    let modcod = ModCod::find(Modulation::Apsk16, Rate::R3_4).need("16APSK 3/4 mode")?;
    let mut encoder = Dvbs2Encoder::new(modcod, false, true).need("16APSK encoder")?;
    let mut writer = GseWriter::new();
    let mut symbols = Vec::with_capacity(wanted);
    let mut round = 0u32;
    while symbols.len() < wanted {
        for &isi in streams {
            let pdu = datagram(0x0800, &[0x02, isi, 0, 0, 0, round as u8], 1_200, round + 1);
            let mut field = Vec::new();
            if round.is_multiple_of(2) {
                writer.fragmented(&pdu, 2, &mut field);
            } else {
                GseWriter::whole(&pdu, &mut field);
            }
            GseWriter::pad(&mut field, encoder.field_bytes());
            if high_efficiency {
                encoder.generic_high_efficiency(&field, Some(isi), &mut symbols);
            } else {
                encoder.generic(&field, Some(isi), &mut symbols);
            }
        }
        round += 1;
    }
    Ok(shape(&symbols))
}

/// A VL-SNR carrier whose transport stream runs end to end through its frames in `framing`.
pub fn dvbs2_very_low_framed(
    seconds: usize,
    header: u8,
    framing: Framing,
) -> Result<Vec<Complex<f32>>, SynthError> {
    let wanted = seconds * SYMBOL_RATE as usize;
    let mode = VlMode::from_header(header).need("VL-SNR mode")?;
    let mut encoder = VlSnrEncoder::new(mode).need("VL-SNR encoder")?;
    let mut writer = TransportWriter::new(framing);
    let mut multiplex = Multiplex::new();
    let mut symbols = Vec::with_capacity(wanted);
    while symbols.len() < wanted {
        while !encoder.fills(&writer) {
            writer.push(&multiplex.packet());
        }
        encoder
            .transport(&mut writer, false, &mut symbols)
            .then_some(())
            .need("VL-SNR frame")?;
    }
    Ok(shape(&symbols))
}

pub fn dvbs2_very_low(seconds: usize, header: u8) -> Result<Vec<Complex<f32>>, SynthError> {
    let wanted = seconds * SYMBOL_RATE as usize;
    let mode = VlMode::from_header(header).need("VL-SNR mode")?;
    let mut encoder = VlSnrEncoder::new(mode).need("VL-SNR encoder")?;
    let mut multiplex = Multiplex::new();
    let mut symbols = Vec::with_capacity(wanted);
    while symbols.len() < wanted {
        let packets: Vec<[u8; PACKET]> = (0..encoder.capacity())
            .map(|_| multiplex.packet())
            .collect();
        encoder.frame(&packets, &mut symbols);
    }
    Ok(shape(&symbols))
}

pub fn dvbs2_very_low_generic(
    seconds: usize,
    header: u8,
    streams: &[u8],
) -> Result<Vec<Complex<f32>>, SynthError> {
    let wanted = seconds * SYMBOL_RATE as usize;
    let mode = VlMode::from_header(header).need("VL-SNR mode")?;
    let mut encoder = VlSnrEncoder::new(mode).need("VL-SNR encoder")?;
    let mut symbols = Vec::with_capacity(wanted);
    let mut round = 0u32;
    while symbols.len() < wanted {
        for &isi in streams {
            let pdu = datagram(0x86DD, &[0x02, isi, 0, 0, 0, round as u8], 120, round + 1);
            let mut field = Vec::new();
            GseWriter::whole(&pdu, &mut field);
            GseWriter::pad(&mut field, encoder.field_bytes());
            encoder.generic(&field, Some(isi), &mut symbols);
        }
        round += 1;
    }
    Ok(shape(&symbols))
}

fn shape(symbols: &[Complex<f32>]) -> Vec<Complex<f32>> {
    shape_with(symbols, &params())
}

fn shape_with(symbols: &[Complex<f32>], p: &DatvParams) -> Vec<Complex<f32>> {
    let taps = pulse::root_raised_cosine(SPS as f64, p.roll_off.factor(), PULSE_SPAN, Norm::Energy);
    let mut upsampled = Vec::with_capacity(symbols.len() * SPS);
    for &symbol in symbols {
        upsampled.push(symbol);
        upsampled.extend(std::iter::repeat_n(Complex::new(0.0, 0.0), SPS - 1));
    }
    let mut shaped = Vec::with_capacity(upsampled.len());
    for index in 0..upsampled.len() {
        let mut sum = Complex::new(0.0f32, 0.0);
        for (offset, &tap) in taps.iter().enumerate() {
            if let Some(&value) = upsampled.get(index.wrapping_sub(offset)) {
                sum += value * tap;
            }
        }
        shaped.push(sum);
    }
    let rate = crate::datv::input_rate_hz(p);
    let mut resampler = FracResampler::new(rate / (SPS as f64 * p.symbol_rate));
    let mut out = Vec::new();
    resampler.process(&shaped, &mut out);
    out
}

/// The signals a generator offers for this decoder.
pub(crate) static SIGNALS: &[Signal] = &[
    Signal {
        id: "dvbs",
        label: "DVB-S",
        rate_hz: WIDEBAND_HZ,
        render: Render::Always(dvbs_signal),
    },
    Signal {
        id: "dvbs2",
        label: "DVB-S2",
        rate_hz: WIDEBAND_HZ,
        render: Render::Fallible(dvbs2_signal),
    },
];

fn dvbs_signal() -> Vec<Complex<f32>> {
    dvbs(4)
}

fn dvbs2_signal() -> Rendered {
    dvbs2(4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdrmm_modem::mpegts::TsDemux;

    #[test]
    fn the_generated_transport_stream_carries_a_named_program() {
        let mut demux = TsDemux::new();
        let mut units = Vec::new();
        for packet in transport(120) {
            demux.push(&packet, &mut units);
        }
        let program = demux.program().expect("a program");
        assert_eq!(program.number, sdrmm_modem::mpegts::PROGRAM);
        assert_eq!(program.name.as_deref(), Some(PROGRAM_NAME));
        assert_eq!(program.provider.as_deref(), Some(PROVIDER));
        assert_eq!(program.streams.len(), 2);
        assert!(units.len() >= 2);
    }

    #[test]
    fn the_shaped_waveform_runs_at_the_channel_rate() {
        let iq = dvbs(1);
        let expected = crate::datv::input_rate_hz(&params()) as usize;
        assert!(
            iq.len().abs_diff(expected) < expected / 8,
            "{} samples for one second",
            iq.len()
        );
        let power: f32 =
            iq.iter().map(num_complex::Complex::norm_sqr).sum::<f32>() / iq.len() as f32;
        assert!(power > 0.05, "the waveform carries no power");
    }
}
