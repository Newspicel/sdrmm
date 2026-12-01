use num_complex::Complex;

use sdrmm_dsp::math::fft::Transform;
use sdrmm_modem::synth::{Need, SynthError};

use sdrmm_codec::aac::{AudioConfig, AudioMode, Coding, MAX_CONFIG, drm_frame_padded};

use crate::drm::{
    audio::{
        TEXT_BYTES, XheStream, aac_frames, build_aac_superframe, header_bytes, split_protected,
    },
    cells::{Cell, Layout},
    coding::{Plan, Qam},
    fac::{Fac, FacService, fac_bits, fac_rate},
    mlc,
    msc::{CellInterleaver, MscConfig, plan as msc_plan},
    sdc::{self, Audio, Code, Label, Multiplex, Sdc, Stream, Streams},
    text,
};

pub use crate::drm::mode::Robustness;

pub const RATE_HZ: f64 = 192_000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    HeMono,
    HeParametric,
    LcStereo,
    LcMono48,
    /// xHE-AAC mono at 38.4 kHz with 4:1 SBR and PVC. Only its first frame stands alone, so a
    /// receiver plays from where the frames start over.
    Xhe,
}

/// The static config of the xHE-AAC source: its frame length, SBR header and fill extension.
const XHE_STATIC: [u8; 4] = [0xCD, 0x5C, 0x40, 0x00];

impl Source {
    fn units(self) -> Vec<Vec<u8>> {
        let mut bytes: &[u8] = match self {
            Self::HeMono => include_bytes!("../../../../fixtures/drm/drm_he_mono_24k.aus"),
            Self::HeParametric => include_bytes!("../../../../fixtures/drm/drm_he_ps_24k.aus"),
            Self::LcStereo => include_bytes!("../../../../fixtures/drm/drm_lc_stereo_24k.aus"),
            Self::LcMono48 => include_bytes!("../../../../fixtures/drm/drm_lc_mono_48k.aus"),
            Self::Xhe => include_bytes!("../../../../fixtures/drm/xhe_4to1_pvc_38k.aus"),
        };
        let mut units = Vec::new();
        while bytes.len() >= 2 {
            let size = usize::from(u16::from_be_bytes([bytes[0], bytes[1]]));
            units.push(bytes[2..2 + size].to_vec());
            bytes = &bytes[2 + size..];
        }
        units
    }

    #[must_use]
    pub fn config(self, text: bool) -> AudioConfig {
        let (sbr, mode, rate_hz, rate_code) = match self {
            Self::HeMono => (true, AudioMode::Mono, 12_000, 1),
            Self::HeParametric => (true, AudioMode::ParametricStereo, 12_000, 1),
            Self::LcStereo => (false, AudioMode::Stereo, 24_000, 3),
            Self::LcMono48 => (false, AudioMode::Mono, 48_000, 5),
            Self::Xhe => (false, AudioMode::Mono, 38_400, 6),
        };
        let mut config = [0; MAX_CONFIG];
        let coding = if self == Self::Xhe {
            config[..XHE_STATIC.len()].copy_from_slice(&XHE_STATIC);
            Coding::Xhe
        } else {
            Coding::Aac
        };
        AudioConfig {
            coding,
            sbr,
            mode,
            rate_hz,
            rate_code,
            text,
            surround: 0,
            config,
            config_length: if coding == Coding::Xhe {
                XHE_STATIC.len() as u8
            } else {
                0
            },
        }
    }
}

#[derive(Clone, Debug)]
pub struct Service {
    pub id: u32,
    pub label: &'static str,
    pub source: Source,
    pub text: Option<&'static str>,
    pub language: u8,
    pub programme: u8,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub mode: Robustness,
    pub occupancy: u8,
    pub msc: Qam,
    pub protection_higher: u8,
    pub protection_lower: u8,
    pub higher_bytes: u16,
    pub short_interleave: bool,
    pub sdc_robust: bool,
    pub services: Vec<Service>,
}

#[must_use]
pub fn music(mode: Robustness) -> Service {
    Service {
        id: 0x00_D7_A1,
        label: "Rust Wave",
        source: if mode.plus() {
            Source::LcMono48
        } else {
            Source::HeMono
        },
        text: Some("Now playing: a 700 Hz test tone"),
        language: 5,
        programme: 10,
    }
}

#[must_use]
pub fn talk() -> Service {
    Service {
        id: 0x00_D7_A2,
        label: "Rust Talk",
        source: Source::HeParametric,
        text: None,
        language: 7,
        programme: 1,
    }
}

#[must_use]
pub fn xhe() -> Service {
    Service {
        id: 0x00_D7_A3,
        label: "Rust xHE",
        source: Source::Xhe,
        text: None,
        language: 5,
        programme: 10,
    }
}

#[must_use]
pub fn defaults(mode: Robustness) -> Config {
    let plus = mode.plus();
    Config {
        mode,
        occupancy: if plus { 0 } else { 3 },
        msc: if plus { Qam::Q16 } else { Qam::Q64 },
        protection_higher: 0,
        protection_lower: if plus { 2 } else { 1 },
        higher_bytes: 0,
        short_interleave: false,
        sdc_robust: true,
        services: vec![music(mode)],
    }
}

struct Program {
    config: AudioConfig,
    units: Vec<Vec<u8>>,
    next: usize,
    text: Vec<[u8; 4]>,
    text_at: usize,
    pending: Vec<u8>,
    xhe: XheStream,
}

impl Program {
    fn text_piece(&mut self) -> [u8; 4] {
        if self.text.is_empty() {
            return [0; 4];
        }
        let piece = self.text[self.text_at % self.text.len()];
        self.text_at += 1;
        piece
    }

    fn superframe(
        &mut self,
        plus: bool,
        length: usize,
        higher: usize,
    ) -> Result<Vec<u8>, SynthError> {
        if self.config.coding == Coding::Xhe {
            return self.xhe_superframe(length);
        }
        let count = aac_frames(plus, self.config.rate_hz).need("DRM AAC rate")?;
        let higher = if plus { 0 } else { higher };
        let unused = higher
            .checked_sub(header_bytes(count) + count)
            .map_or(0, |part| part % count);
        let length = length - unused;
        let raw: Vec<Vec<u8>> = (0..count)
            .map(|index| self.units[(self.next + index) % self.units.len()].clone())
            .collect();
        self.next += count;
        let mut frames = raw
            .iter()
            .map(|unit| drm_frame_padded(unit, &self.config, 0).need("DRM AAC frame"))
            .collect::<Result<Vec<_>, _>>()?;
        let used: usize =
            frames.iter().map(std::vec::Vec::len).sum::<usize>() + (count - 1) * 12 / 8 + 1;
        let last = frames.len() - 1;
        let spare = length.saturating_sub(used);
        frames[last] = drm_frame_padded(&raw[last], &self.config, frames[last].len() - 1 + spare)
            .need("padded DRM AAC frame")?;
        let joined =
            build_aac_superframe(&frames, length).need("AAC superframe fitting its stream")?;
        if higher == 0 {
            return Ok(joined);
        }
        split_protected(&joined, count, higher).need("protected part holding the headers")
    }

    fn xhe_superframe(&mut self, length: usize) -> Result<Vec<u8>, SynthError> {
        while self.xhe.buffered() < length {
            self.xhe.push(&self.units[self.next % self.units.len()]);
            self.next += 1;
        }
        self.xhe
            .superframe(length)
            .need("xHE-AAC frames fitting their superframe")
    }

    fn logical(
        &mut self,
        plus: bool,
        length: usize,
        higher: usize,
        first: bool,
    ) -> Result<Vec<u8>, SynthError> {
        let audio = length - if self.config.text { TEXT_BYTES } else { 0 };
        let mut frame = if plus {
            if first {
                let whole = self.superframe(plus, 2 * audio, 0)?;
                self.pending = whole[audio..].to_vec();
                whole[..audio].to_vec()
            } else {
                std::mem::take(&mut self.pending)
            }
        } else {
            self.superframe(plus, audio, higher)?
        };
        if self.config.text {
            frame.extend_from_slice(&self.text_piece());
        }
        Ok(frame)
    }
}

pub struct Transmitter {
    config: Config,
    layout: Layout,
    fac_plan: Plan,
    sdc_plan: Plan,
    sdc_blocks: Vec<Vec<bool>>,
    msc_plan: Plan,
    multiplex: Multiplex,
    programs: Vec<Program>,
    interleaver: CellInterleaver,
    logical_count: usize,
    fft: Transform,
    oversample: usize,
}

fn services_code(count: usize) -> u8 {
    match count {
        1 => 0b0100,
        2 => 0b1000,
        3 => 0b1100,
        _ => 0b0000,
    }
}

fn pack_sdc(entities: Vec<Sdc>, plan: &Plan) -> Result<Vec<Vec<bool>>, SynthError> {
    let data_bytes = (plan.bits() - 20) / 8;
    let encode = |block: &Sdc| sdc::encode(block, data_bytes, plan.bits());
    let mut blocks = Vec::new();
    let mut current = Sdc::default();
    for entity in entities {
        let mut candidate = current;
        candidate.merge(&entity);
        if encode(&candidate).is_some() {
            current = candidate;
        } else {
            blocks.push(encode(&current).need("SDC block")?);
            current = entity;
        }
    }
    blocks.push(encode(&current).need("SDC block fitting the entity")?);
    Ok(blocks)
}

impl Transmitter {
    pub fn new(config: Config) -> Result<Self, SynthError> {
        let mode = config.mode;
        let plus = mode.plus();
        let layout = Layout::new(mode, config.occupancy).need("layout for the occupancy")?;
        let fac_plan = Plan::fac(Qam::Q4, mode.fac_cells(), fac_rate(plus), fac_bits(plus));
        let fac = Self::fac_template(&config, 0);
        let (sdc_qam, sdc_rates) = fac.sdc_coding();
        let sdc_plan = Plan::eep(sdc_qam, layout.sdc_cells(), sdc_rates).need("SDC plan")?;
        let probe = Multiplex {
            protection_higher: config.protection_higher,
            protection_lower: config.protection_lower,
            streams: Streams::of(&[Stream {
                higher: config.higher_bytes,
                lower: 0,
            }])
            .need("one stream")?,
        };
        let msc_config = MscConfig {
            qam: config.msc,
            plus,
            cells: layout.multiplex_cells(),
        };
        let capacity = msc_plan(msc_config, &probe).need("MSC plan")?.bits() / 8;
        let count = config.services.len();
        let share = capacity
            .checked_sub(usize::from(config.higher_bytes) * count)
            .and_then(|lower| lower.checked_div(count))
            .need("MSC room for every service")?;
        let stream = Stream {
            higher: config.higher_bytes,
            lower: share as u16,
        };
        let multiplex = Multiplex {
            protection_higher: config.protection_higher,
            protection_lower: config.protection_lower,
            streams: Streams::of(&vec![stream; count]).need("a stream for every service")?,
        };
        let msc = msc_plan(msc_config, &multiplex).need("MSC plan")?;
        let mut entities = vec![Sdc {
            multiplex: Some(multiplex),
            ..Sdc::default()
        }];
        let programs: Vec<Program> = config
            .services
            .iter()
            .enumerate()
            .map(|(index, service)| {
                let audio = service.source.config(service.text.is_some());
                let mut entry = Sdc::default();
                entry.audio[index] = Some(Audio {
                    stream: index as u8,
                    config: audio,
                });
                entities.push(entry);
                let mut entry = Sdc::default();
                entry.labels[index] = Some(Label::of(service.label));
                entities.push(entry);
                let mut entry = Sdc::default();
                entry.languages[index] = Some((Code::of("eng"), Code::of("de")));
                entities.push(entry);
                Program {
                    config: audio,
                    units: service.source.units(),
                    next: index * 7,
                    text: service
                        .text
                        .map_or_default(|message| text::pieces(message, false)),
                    text_at: 0,
                    pending: Vec::new(),
                    xhe: XheStream::default(),
                }
            })
            .collect();
        let sdc_blocks = pack_sdc(entities, &sdc_plan)?;
        let oversample = if plus { 1 } else { 4 };
        Ok(Self {
            interleaver: CellInterleaver::new(
                layout.multiplex_cells(),
                if config.short_interleave && !plus {
                    1
                } else {
                    mode.interleave_depth()
                },
            ),
            fft: Transform::inverse(mode.useful() * oversample),
            config,
            layout,
            fac_plan,
            sdc_plan,
            sdc_blocks,
            msc_plan: msc,
            multiplex,
            programs,
            logical_count: 0,
            oversample,
        })
    }

    fn fac_template(config: &Config, frame: usize) -> Fac {
        let plus = config.mode.plus();
        let (identity, toggle) = Fac::identity_for(plus, frame);
        Fac {
            enhancement: false,
            identity,
            plus,
            occupancy: config.occupancy,
            short_interleave: config.short_interleave && !plus,
            msc: config.msc,
            sdc_robust: config.sdc_robust,
            services: services_code(config.services.len()),
            reconfiguration: 0,
            toggle,
            service: [None, None],
        }
    }

    fn fac(&self, frame: usize, superframe: usize) -> Fac {
        let plus = self.config.mode.plus();
        let count = self.config.services.len();
        let per = if plus { 2 } else { 1 };
        let base = (superframe * self.config.mode.frames() + frame) * per;
        let service = |slot: usize| {
            let index = (base + slot) % count;
            let service = &self.config.services[index];
            FacService {
                id: service.id,
                short_id: index as u8,
                audio_ca: false,
                language: service.language,
                data: false,
                descriptor: service.programme,
                data_ca: false,
            }
        };
        Fac {
            service: [Some(service(0)), plus.then(|| service(1))],
            ..Self::fac_template(&self.config, frame)
        }
    }

    fn multiplex_frame(&mut self) -> Result<Vec<bool>, SynthError> {
        let plus = self.config.mode.plus();
        let first = self.logical_count.is_multiple_of(2);
        self.logical_count += 1;
        let mut higher = Vec::new();
        let mut lower = Vec::new();
        for (program, stream) in self.programs.iter_mut().zip(self.multiplex.streams.iter()) {
            let length = usize::from(stream.higher + stream.lower);
            let logical = program.logical(plus, length, usize::from(stream.higher), first)?;
            higher.extend_from_slice(&logical[..usize::from(stream.higher)]);
            lower.extend_from_slice(&logical[usize::from(stream.higher)..]);
        }
        higher.extend_from_slice(&lower);
        Ok(sdrmm_dsp::coding::bits::byte_bits(&higher).collect())
    }

    fn superframe_cells(&mut self) -> Result<Vec<Complex<f32>>, SynthError> {
        let mode = self.config.mode;
        let mut cells = Vec::with_capacity(self.layout.msc_cells);
        for _ in 0..mode.frames() {
            let bits = self.multiplex_frame()?;
            let frame = mlc::encode(&self.msc_plan, &bits);
            cells.extend(self.interleaver.push(frame));
        }
        let dummy = self.msc_plan.qam.scale();
        let mut sign = 1.0;
        while cells.len() < self.layout.msc_cells {
            cells.push(Complex::new(dummy, sign * dummy));
            sign = -sign;
        }
        Ok(cells)
    }

    fn symbol(&mut self, carriers: &[(i32, Complex<f32>)], out: &mut Vec<Complex<f32>>) {
        let mode = self.config.mode;
        let size = mode.useful() * self.oversample;
        let guard = mode.guard() * self.oversample;
        let mut buffer = vec![Complex::default(); size];
        for &(k, value) in carriers {
            buffer[k.rem_euclid(size as i32) as usize] = value;
        }
        self.fft.process(&mut buffer);
        let scale = (mode.useful() as f32).sqrt().recip() * 0.25;
        out.extend(buffer[size - guard..].iter().map(|&value| value * scale));
        out.extend(buffer.iter().map(|&value| value * scale));
    }

    pub fn superframe(
        &mut self,
        index: usize,
        out: &mut Vec<Complex<f32>>,
    ) -> Result<(), SynthError> {
        let mode = self.config.mode;
        let msc = self.superframe_cells()?;
        let block = &self.sdc_blocks[index % self.sdc_blocks.len()];
        let sdc = mlc::encode(&self.sdc_plan, block);
        let mut msc_at = 0;
        let mut sdc_at = 0;
        let mut carriers = Vec::with_capacity(self.layout.width());
        for frame in 0..mode.frames() {
            let fac_bits = self.fac(frame, index).encode();
            let fac = mlc::encode(&self.fac_plan, &fac_bits);
            let mut fac_at = 0;
            for symbol in 0..mode.symbols() {
                carriers.clear();
                for (offset, cell) in self.layout.symbol(frame, symbol).iter().enumerate() {
                    let k = self.layout.low + offset as i32;
                    let value = match *cell {
                        Cell::Unused => continue,
                        Cell::Pilot { value, .. } => value,
                        Cell::Fac => {
                            fac_at += 1;
                            fac[fac_at - 1]
                        }
                        Cell::Sdc => {
                            sdc_at += 1;
                            sdc[sdc_at - 1]
                        }
                        Cell::Msc => {
                            msc_at += 1;
                            msc[msc_at - 1]
                        }
                    };
                    carriers.push((k, value));
                }
                self.symbol(&carriers, out);
            }
        }
        Ok(())
    }
}

pub fn signal(config: Config, superframes: usize) -> Result<Vec<Complex<f32>>, SynthError> {
    let mut transmitter = Transmitter::new(config)?;
    let mut out = Vec::new();
    for index in 0..superframes {
        transmitter.superframe(index, &mut out)?;
    }
    Ok(out)
}

#[must_use]
pub fn multipath(iq: &[Complex<f32>], taps: &[(f64, Complex<f32>)]) -> Vec<Complex<f32>> {
    let mut out = vec![Complex::default(); iq.len()];
    for &(delay_s, gain) in taps {
        let delay = (delay_s * RATE_HZ).round() as usize;
        for (index, value) in out.iter_mut().enumerate().skip(delay) {
            *value += iq[index - delay] * gain;
        }
    }
    out
}
