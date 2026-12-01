use num_complex::Complex;

#[cfg(any(test, feature = "synth"))]
use super::pl;
use super::{
    bb::BaseBandFrame,
    bch::Bch,
    fec::Scratch,
    frame::{Constellation, Modulation, column_order},
    ldpc::{Code, Rate},
    s2x,
    superframe::coding::Coding,
    vlsnr::Carrier,
};

const ROBUST_CORRECT: usize = 12;

/// What decoding a frame took; the frame itself is in the [`Scratch`] it was decoded in.
pub struct Decoded {
    pub iterations: usize,
    pub corrected: usize,
}

pub struct Xfec {
    coding: Coding,
    carrier: Carrier,
    order: &'static [usize],
    ldpc: Code,
    bch: Bch,
    pub baseband: BaseBandFrame,
    constellation: Constellation,
}

fn parts(coding: Coding) -> Option<(Carrier, &'static [usize], Rate, usize, Constellation)> {
    match coding {
        Coding::Legacy { short, .. } => {
            let mode = coding.modcod()?;
            Some((
                Carrier::Qpsk,
                column_order(mode.modulation, mode.rate),
                mode.rate,
                mode.correct(short),
                Constellation::new(mode.modulation, mode.rate),
            ))
        }
        Coding::Extended { code } => {
            let mode = s2x::mode(code)?;
            Some((
                Carrier::Qpsk,
                mode.order,
                mode.rate,
                mode.modcod().correct(mode.short),
                mode.constellation(),
            ))
        }
        Coding::Robust { carrier, rate, .. } => Some((
            carrier,
            &[],
            rate,
            ROBUST_CORRECT,
            Constellation::new(Modulation::Qpsk, rate),
        )),
    }
}

fn place(order: &[usize], length: usize, compact: bool, mut visit: impl FnMut(usize, usize)) {
    if order.is_empty() {
        (0..length).for_each(|bit| visit(bit, bit));
        return;
    }
    let rows = length.div_ceil(order.len());
    let mut next = 0;
    for row in 0..rows {
        for (position, &column) in order.iter().enumerate() {
            let bit = column * rows + row;
            let at = if compact {
                next
            } else {
                row * order.len() + position
            };
            if bit < length {
                visit(at, bit);
                next += 1;
            }
        }
    }
}

impl Xfec {
    #[must_use]
    pub fn new(coding: Coding) -> Option<Self> {
        if !coding.valid() {
            return None;
        }
        let (carrier, order, rate, correct, constellation) = parts(coding)?;
        let frame = coding.frame();
        let ldpc = Code::new(rate, frame)?;
        let message = rate
            .information(frame)
            .checked_sub(correct * frame.correct_bits())?;
        let bch = Bch::new(frame, correct, message);
        Some(Self {
            coding,
            carrier,
            order,
            ldpc,
            bch,
            baseband: BaseBandFrame::new(message),
            constellation,
        })
    }

    #[must_use]
    pub const fn coding(&self) -> Coding {
        self.coding
    }

    #[must_use]
    pub const fn carrier(&self) -> Carrier {
        self.carrier
    }

    #[must_use]
    pub const fn constellation(&self) -> &Constellation {
        &self.constellation
    }

    #[must_use]
    pub const fn code(&self) -> &Code {
        &self.ldpc
    }

    fn length(&self) -> usize {
        self.coding.frame().length()
    }

    /// Softens the symbols of a burst into `scratch.llrs`.
    pub fn soft(&self, symbols: &[Complex<f32>], scratch: &mut Scratch) {
        scratch.llrs.clear();
        self.carrier
            .soft(symbols, &self.constellation, &mut scratch.llrs);
    }

    /// Reads frame `index` of the burst [`Self::soft`] softened into `scratch.data`.
    pub fn decode(
        &mut self,
        index: usize,
        compact: bool,
        scratch: &mut Scratch,
    ) -> Option<Decoded> {
        let length = self.length();
        let stride = if compact { length } else { scratch.llrs.len() };
        let source = scratch.llrs.get(index * stride..(index + 1) * stride)?;
        let ordered = &mut scratch.ordered;
        ordered.clear();
        ordered.resize(length, 0.0);
        place(self.order, length, compact, |at, bit| {
            ordered[bit] = source.get(at).copied().unwrap_or(0.0);
        });
        let iterations = scratch.decode(&self.ldpc)?;
        let corrected = self.bch.decode(&mut scratch.bits)?;
        scratch.bits.truncate(self.bch.message());
        self.baseband
            .read_into(&mut scratch.bits, &mut scratch.data)?;
        Some(Decoded {
            iterations,
            corrected,
        })
    }

    #[cfg(any(test, feature = "synth"))]
    fn interleaved(&self, baseband: &[bool], compact: bool) -> Option<Vec<bool>> {
        let mut protected = Vec::new();
        self.bch.encode(baseband, &mut protected);
        let mut coded = Vec::new();
        self.ldpc.encode(&protected, &mut coded)?;
        if self.carrier != Carrier::Qpsk {
            return Some(coded);
        }
        let length = self.length();
        let size = if compact {
            length
        } else {
            self.coding.slots() * pl::SLOT * self.constellation.bits()
        };
        let mut interleaved = vec![true; size.max(length)];
        place(self.order, length, compact, |at, bit| {
            interleaved[at] = coded[bit];
        });
        interleaved.truncate(size);
        Some(interleaved)
    }

    #[cfg(any(test, feature = "synth"))]
    fn map(&self, bits: &[bool], out: &mut Vec<Complex<f32>>) {
        self.carrier.map(bits, &self.constellation, out);
    }

    /// `None` when `baseband` is not one base band frame long.
    #[cfg(any(test, feature = "synth"))]
    pub fn encode(
        &self,
        baseband: &[bool],
        compact: bool,
        out: &mut Vec<Complex<f32>>,
    ) -> Option<()> {
        self.map(&self.interleaved(baseband, compact)?, out);
        Some(())
    }

    /// `None` when any of `basebands` is not one base band frame long.
    #[cfg(any(test, feature = "synth"))]
    pub fn encode_bundle(
        &self,
        basebands: &[Vec<bool>],
        out: &mut Vec<Complex<f32>>,
    ) -> Option<()> {
        let mut bits = Vec::new();
        for baseband in basebands {
            bits.extend(self.interleaved(baseband, true)?);
        }
        self.map(&bits, out);
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdrmm_modem::{
        dvb::{PACKET, ldpc::Frame},
        mpegts::null_packet,
    };

    fn packets(count: usize) -> Vec<[u8; PACKET]> {
        (0..count)
            .map(|index| {
                let mut packet = null_packet();
                packet[4] = index as u8;
                packet
            })
            .collect()
    }

    #[test]
    fn every_coding_round_trips_alone_and_bundled() {
        let codings = [
            Coding::Legacy {
                modcod: 12,
                short: false,
            },
            Coding::Legacy {
                modcod: 18,
                short: true,
            },
            Coding::Extended { code: 200 },
            Coding::Extended { code: 246 },
            Coding::Extended { code: 202 },
            Coding::Robust {
                carrier: Carrier::Qpsk,
                rate: Rate::R1_5,
                frame: Frame::Medium,
            },
            Coding::Robust {
                carrier: Carrier::BpskSpread,
                rate: Rate::R1_4,
                frame: Frame::Short,
            },
        ];
        for coding in codings {
            let mut codec = Xfec::new(coding).unwrap_or_else(|| panic!("{coding:?}"));
            let mut carry = 0x47;
            let baseband = codec
                .baseband
                .build(&packets(codec.baseband.capacity()), &mut carry)
                .expect("a frame");
            let mut symbols = Vec::new();
            codec
                .encode(&baseband, false, &mut symbols)
                .expect("a full block");
            assert_eq!(symbols.len(), coding.slots() * pl::SLOT, "{coding:?}");
            let mut scratch = Scratch::new();
            codec.soft(&symbols, &mut scratch);
            codec
                .decode(0, false, &mut scratch)
                .unwrap_or_else(|| panic!("{coding:?}"));
            let sent = codec.baseband.read(&baseband).expect("a readable frame");
            assert_eq!(scratch.data, sent, "{coding:?}");
            let Some(frames) = coding.bundled(64_800) else {
                continue;
            };
            let basebands = vec![baseband.clone(); frames];
            let mut symbols = Vec::new();
            codec
                .encode_bundle(&basebands, &mut symbols)
                .expect("full blocks");
            assert_eq!(symbols.len(), 64_800, "{coding:?}");
            codec.soft(&symbols, &mut scratch);
            for index in 0..frames {
                let decoded = codec.decode(index, true, &mut scratch);
                assert!(decoded.is_some(), "{coding:?} {index}");
                assert_eq!(scratch.data, sent, "{coding:?} {index}");
            }
        }
    }

    #[test]
    fn a_short_base_band_frame_is_refused() {
        let codec = Xfec::new(Coding::Legacy {
            modcod: 12,
            short: false,
        })
        .expect("a codec");
        let mut symbols = Vec::new();
        assert!(codec.encode(&[false; 100], false, &mut symbols).is_none());
        assert!(
            codec
                .encode_bundle(&[vec![false; 100]], &mut symbols)
                .is_none()
        );
        assert!(symbols.is_empty());
    }
}
