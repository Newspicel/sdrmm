use crate::dvbt::DvbtParams;
use crate::dvbt::DvbtStandard;
use num_complex::Complex;
use sdrmm_decoder::{SymbolTap, broadcast::BroadcastStatus};

use super::{receiver::Receiver, t2};
use sdrmm_decoder::ChannelError;
use sdrmm_modem::dvb::PACKET;

pub enum Frontend {
    T(Box<Receiver>),
    T2(Box<t2::receiver::Receiver>),
}

impl Frontend {
    /// `beside` runs the error correction on a thread of its own.
    pub fn new(params: DvbtParams, beside: bool) -> Result<Self, ChannelError> {
        match params.standard {
            DvbtStandard::DvbT => Receiver::new(params.low_priority, beside)
                .map(|r| Self::T(Box::new(r)))
                .map_err(|error| ChannelError::InvalidSettings(error.to_string())),
            DvbtStandard::DvbT2 => t2::receiver::Receiver::with_fec(params.plp, beside)
                .map(|r| Self::T2(Box::new(r)))
                .map_err(|error| ChannelError::InvalidSettings(error.to_string())),
        }
    }

    pub fn apply(&mut self, params: DvbtParams, beside: bool) -> Result<(), ChannelError> {
        match (self, params.standard) {
            (Self::T(r), DvbtStandard::DvbT) => {
                r.low_priority = params.low_priority;
                Ok(())
            }
            (Self::T2(r), DvbtStandard::DvbT2) => {
                r.select(params.plp);
                Ok(())
            }
            (this, _) => {
                *this = Self::new(params, beside)?;
                Ok(())
            }
        }
    }

    /// Starts afresh for another signal.
    pub fn restart(&mut self) {
        match self {
            Self::T(r) => r.restart(),
            Self::T2(r) => r.reset(),
        }
    }

    pub fn locked(&self) -> bool {
        match self {
            Self::T(r) => r.locked(),
            Self::T2(r) => r.locked(),
        }
    }

    pub fn push(&mut self, iq: &[Complex<f32>], packets: &mut Vec<[u8; PACKET]>) {
        match self {
            Self::T(r) => r.push(iq, packets),
            Self::T2(r) => r.push(iq, packets),
        }
    }

    /// Picks up after `lost` samples that never came.
    pub fn skip(&mut self, lost: u64) {
        match self {
            Self::T(r) => r.reset(),
            Self::T2(r) => r.skip(lost),
        }
    }

    /// Hands out what the receiver still holds queued, as the input ends.
    pub fn finish(&mut self, packets: &mut Vec<[u8; PACKET]>) {
        match self {
            Self::T(r) => r.finish(packets),
            Self::T2(r) => r.finish(packets),
        }
    }

    pub fn request_tap(&mut self) {
        match self {
            Self::T(r) => r.request_tap(),
            Self::T2(r) => r.request_tap(),
        }
    }

    pub fn tap(&mut self, out: &mut SymbolTap, rate: f64) {
        match self {
            Self::T(r) => r.tap(out, rate),
            Self::T2(r) => r.tap(out, rate),
        }
    }

    pub fn status(&self, rate: f64) -> BroadcastStatus {
        match self {
            Self::T(r) => {
                let metrics = r.metrics();
                BroadcastStatus {
                    locked: r.locked(),
                    snr_db: r.snr,
                    frequency_error_hz: r.frequency * rate as f32 / std::f32::consts::TAU,
                    code_rate: r.parameters.map(|p| {
                        format!(
                            "{}K {} {} 1/{}",
                            p.fft / 1024,
                            match p.bits {
                                2 => "QPSK",
                                4 => "16-QAM",
                                _ => "64-QAM",
                            },
                            if p.hierarchical && r.low_priority {
                                p.low_rate
                            } else {
                                p.high_rate
                            }
                            .label(),
                            p.fft / p.guard
                        )
                    }),
                    frames_ok: metrics.packets_ok,
                    frames_bad: metrics.packets_bad.saturating_add(r.bad_symbols()),
                    bit_error_rate: metrics.byte_error_rate(),
                    ..BroadcastStatus::default()
                }
                .with_system(DvbtStandard::DvbT)
            }
            Self::T2(r) => {
                let metrics = r.report();
                BroadcastStatus {
                    locked: r.locked(),
                    snr_db: r.snr(),
                    frequency_error_hz: r.frequency * rate as f32 / std::f32::consts::TAU,
                    code_rate: r.plp().map(|p| {
                        format!(
                            "PLP {} {} {}",
                            p.id,
                            match p.coding.constellation {
                                t2::Constellation::Qpsk => "QPSK",
                                t2::Constellation::Qam16 => "16-QAM",
                                t2::Constellation::Qam64 => "64-QAM",
                                t2::Constellation::Qam256 => "256-QAM",
                            },
                            p.coding.rate.label()
                        )
                    }),
                    frames_ok: metrics.packets,
                    frames_bad: metrics.errors.saturating_add(r.errors),
                    data_error: r.last_error.or(metrics.last_error).map(|e| e.to_string()),
                    ..BroadcastStatus::default()
                }
                .with_system(DvbtStandard::DvbT2)
            }
        }
    }
}
