use num_complex::Complex;
use sdrmm_decoder::ChannelError;
use sdrmm_modem::constellation::{Constellation, tables};

use super::{
    am::{self, layout as am_layout},
    frame::{AudioProgram, Frame},
    kept::Kept,
    layout::{BLOCK, BLOCKS, DATA_CARRIERS, INPUT_RATE_HZ, MAX_PARTITIONS, SYMBOL},
    model::HdBand,
    receiver::{Block, Logical, Receiver},
    sis::Station,
};

/// The receiver of the band a channel was built for: hybrid FM or AM.
pub enum Front {
    Fm(Box<Receiver>),
    Am(Box<am::Receiver>),
}

/// The scope's points a block can hold, for either band.
pub const MOST_POINTS: usize = 2 * MAX_PARTITIONS * DATA_CARRIERS;

impl Front {
    pub fn new(band: HdBand) -> Result<Self, ChannelError> {
        Ok(match band {
            HdBand::Fm => Self::Fm(Box::new(Receiver::new())),
            HdBand::Am => {
                Self::Am(Box::new(am::Receiver::new().map_err(|error| {
                    ChannelError::InvalidSettings(error.to_string())
                })?))
            }
        })
    }

    pub fn push(&mut self, iq: &[Complex<f32>]) -> (usize, Option<Block>) {
        match self {
            Self::Fm(receiver) => receiver.push(iq),
            Self::Am(receiver) => receiver.push(iq),
        }
    }

    /// The most lost samples erasures can stand in for with the lock kept: one FM L1 frame. None
    /// on AM, whose equaliser takes each block's channel from two training symbols alone.
    pub const fn longest_gap(&self) -> u64 {
        match self {
            Self::Fm(_) => (SYMBOL * BLOCK * BLOCKS) as u64,
            Self::Am(_) => 0,
        }
    }

    pub fn locked(&self) -> bool {
        match self {
            Self::Fm(receiver) => receiver.locked(),
            Self::Am(receiver) => receiver.locked(),
        }
    }

    pub fn mer_db(&self) -> f32 {
        match self {
            Self::Fm(receiver) => receiver.mer_db(),
            Self::Am(receiver) => receiver.mer_db(),
        }
    }

    /// The MER of the AM sidebands that carry P3, weaker than the primary ones.
    pub fn p3_mer_db(&self) -> Option<f32> {
        match self {
            Self::Fm(_) => None,
            Self::Am(receiver) => receiver.p3_mer_db(),
        }
    }

    pub fn offset_hz(&self) -> f64 {
        match self {
            Self::Fm(receiver) => receiver.offset_hz(),
            Self::Am(receiver) => receiver.offset_hz(),
        }
    }

    pub fn bit_error_rate(&self) -> f32 {
        match self {
            Self::Fm(receiver) => receiver.bit_error_rate(),
            Self::Am(receiver) => receiver.bit_error_rate(),
        }
    }

    /// The service mode's key and label: MP1 to MP11 on FM, MA1 or MA3 on AM.
    pub fn mode(&self) -> (String, String) {
        let label = match self {
            Self::Fm(receiver) => format!("MP{}", receiver.service_mode()),
            Self::Am(receiver) => receiver.mode().label().to_owned(),
        };
        (label.to_lowercase(), label)
    }

    pub const fn code_rate(&self) -> &'static str {
        match self {
            Self::Fm(_) => "2/5",
            Self::Am(_) => "5/12",
        }
    }

    pub const fn input_rate_hz(&self) -> f64 {
        match self {
            Self::Fm(_) => INPUT_RATE_HZ,
            Self::Am(_) => am_layout::INPUT_RATE_HZ,
        }
    }

    pub const fn symbol_rate(&self) -> f64 {
        match self {
            Self::Fm(_) => INPUT_RATE_HZ / SYMBOL as f64,
            Self::Am(_) => am_layout::INPUT_RATE_HZ / am_layout::SYMBOL as f64,
        }
    }

    /// Seconds of signal bit rates are measured over: an FM L1 frame, an AM P1 frame.
    pub const fn window_seconds(&self) -> f64 {
        match self {
            Self::Fm(_) => (SYMBOL * BLOCK * BLOCKS) as f64 / INPUT_RATE_HZ,
            Self::Am(_) => (am_layout::SYMBOL * am_layout::BLOCK) as f64 / am_layout::INPUT_RATE_HZ,
        }
    }

    /// The table the scope's points are drawn against.
    pub fn scope_table(&self) -> Result<Constellation, ChannelError> {
        match self {
            Self::Fm(_) => tables::psk_rotated(4, std::f64::consts::FRAC_PI_4),
            Self::Am(_) => tables::qam_square(64),
        }
        .map_err(|error| ChannelError::InvalidSettings(error.to_string()))
    }

    /// The last block's first `symbols` symbols of equalised data cells, and the rate their
    /// subcarriers carry symbols at together.
    pub fn points(&self, symbols: usize, out: &mut Vec<Complex<f32>>) -> f64 {
        match self {
            Self::Fm(receiver) => {
                out.extend(receiver.points(symbols));
                receiver.data_carriers() as f64 * self.symbol_rate()
            }
            Self::Am(receiver) => {
                out.extend(receiver.points(symbols));
                am_layout::COLUMNS as f64 * self.symbol_rate()
            }
        }
    }

    /// The last frame of logical channel `channel`; AM's blocks name only P1.
    pub fn frame(&self, channel: Logical) -> &Frame {
        match self {
            Self::Fm(receiver) => receiver.logical(channel),
            Self::Am(receiver) => &receiver.frame,
        }
    }

    /// What the PDU headers of whichever logical channel carries `program` say about it.
    pub fn program(&self, program: usize) -> Option<AudioProgram> {
        match self {
            Self::Fm(receiver) => receiver.program(program),
            Self::Am(receiver) => receiver.program(program),
        }
    }

    /// What `program`'s service data last said is playing.
    pub fn now_playing(&self, program: usize) -> &Kept {
        match self {
            Self::Fm(receiver) => receiver.now_playing(program),
            Self::Am(receiver) => receiver.now_playing(program),
        }
    }

    pub fn station(&self) -> &Station {
        match self {
            Self::Fm(receiver) => &receiver.station,
            Self::Am(receiver) => &receiver.station,
        }
    }

    /// Logical channel frames whose control word held, and those whose did not: P1, P2 and
    /// the FM extended lanes, or AM's P1 and P3.
    pub fn frame_counts(&self) -> (u32, u32) {
        let (ok, bad) = match self {
            Self::Fm(receiver) => (
                [receiver.p1_ok, receiver.p2_ok, receiver.extended_ok],
                [receiver.p1_bad, receiver.p2_bad, receiver.extended_bad],
            ),
            Self::Am(receiver) => (
                [receiver.p1_ok, receiver.p3_ok, 0],
                [receiver.p1_bad, receiver.p3_bad, 0],
            ),
        };
        let sum = |counts: [u32; 3]| counts.into_iter().fold(0u32, u32::saturating_add);
        (sum(ok), sum(bad))
    }
}
