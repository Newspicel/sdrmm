use num_complex::Complex;
use sdrmm_decoder::{ChannelError, SymbolTap, broadcast::BroadcastStatus};
use sdrmm_modem::dvb::PACKET;

use super::model::{AtscParams, AtscStandard};
use super::{nextgen, vsb};

/// The receiver of the standard chosen.
pub enum Frontend {
    Vsb(Box<vsb::Receiver>),
    NextGen(Box<nextgen::Receiver>),
}

impl Frontend {
    /// `beside` runs ATSC 3.0's error correction on a thread of its own.
    pub fn new(params: AtscParams, beside: bool) -> Result<Self, ChannelError> {
        Ok(match params.standard {
            AtscStandard::Atsc1 => Self::Vsb(Box::default()),
            AtscStandard::Atsc3 => Self::NextGen(Box::new(
                nextgen::Receiver::new(params.plp, beside)
                    .map_err(|error| ChannelError::Unsupported(error.to_string()))?,
            )),
        })
    }

    /// Takes on `params`, building the other standard's receiver when it changed.
    pub fn apply(&mut self, params: AtscParams, beside: bool) -> Result<(), ChannelError> {
        match (self, params.standard) {
            (Self::NextGen(receiver), AtscStandard::Atsc3) => receiver.select(params.plp),
            (Self::Vsb(_), AtscStandard::Atsc1) => {}
            (this, _) => *this = Self::new(params, beside)?,
        }
        Ok(())
    }

    /// Starts afresh for another signal.
    pub fn restart(&mut self) {
        match self {
            Self::Vsb(receiver) => receiver.reset(),
            Self::NextGen(receiver) => receiver.restart(),
        }
    }

    /// Hands out what the receiver still holds queued, as the input ends.
    pub fn finish(&mut self, packets: &mut Vec<[u8; PACKET]>) {
        if let Self::NextGen(receiver) = self {
            receiver.finish(packets);
        }
    }

    pub fn locked(&self) -> bool {
        match self {
            Self::Vsb(receiver) => receiver.locked(),
            Self::NextGen(receiver) => receiver.locked(),
        }
    }

    pub fn push(&mut self, iq: &[Complex<f32>], packets: &mut Vec<[u8; PACKET]>) {
        match self {
            Self::Vsb(receiver) => receiver.push(iq, packets),
            Self::NextGen(receiver) => receiver.push(iq, packets),
        }
    }

    /// Hands each IPv4 packet received to `each`: ATSC 3.0 carries services over IP.
    pub fn drain_datagrams(&mut self, each: impl FnMut(Option<u8>, &[u8])) {
        if let Self::NextGen(receiver) = self {
            receiver.drain_datagrams(each);
        }
    }

    pub fn request_tap(&mut self) {
        match self {
            Self::Vsb(receiver) => receiver.request_tap(),
            Self::NextGen(receiver) => receiver.request_tap(),
        }
    }

    pub fn tap(&mut self, out: &mut SymbolTap, rate: f64) {
        match self {
            Self::Vsb(receiver) => receiver.tap(out, rate),
            Self::NextGen(receiver) => receiver.tap(out, rate),
        }
    }

    pub fn status(&self, rate: f64) -> BroadcastStatus {
        match self {
            Self::Vsb(receiver) => receiver.status(rate).with_system(AtscStandard::Atsc1),
            Self::NextGen(receiver) => receiver.status(rate).with_system(AtscStandard::Atsc3),
        }
    }
}
