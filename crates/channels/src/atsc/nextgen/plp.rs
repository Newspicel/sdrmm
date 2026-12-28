//! One PLP from cells to transport stream packets: its cells picked out of each subframe,
//! time deinterleaved, demapped, LDPC and outer decoded, descrambled, and cut back into ALP
//! and then transport stream packets.

mod decode;
mod fec;
mod output;
mod time;

use std::ops::Range;

use num_complex::Complex32;
use sdrmm_decoder::SymbolTap;
use sdrmm_modem::{
    atsc3::{
        TimeInterleaving,
        ldm::InjectionLevel,
        signalling::{L1Detail, Plp},
    },
    dvb::PACKET,
};

use self::{decode::Decode, time::Deinterleave};
use super::DecodeError;

/// The most subframes a frame signals.
const MAX_SUBFRAMES: usize = 256;

/// What the face shows of the PLP.
#[derive(Clone, Debug, Default)]
pub struct PlpReport {
    pub ok: u32,
    pub bad: u32,
    pub label: Option<String>,
    pub bit_error_rate: Option<f32>,
    pub error: Option<String>,
}

/// The PLP picked in one subframe, and the LDM level its cells share, if any.
#[derive(Clone, Copy, Debug)]
struct Pick {
    plp: Plp,
    ldm: Option<InjectionLevel>,
}

pub struct PlpPath {
    selected: Option<u8>,
    id: Option<u8>,
    picks: Vec<Option<Pick>>,
    deinterleave: Deinterleave,
    decode: Decode,
}

impl PlpPath {
    pub fn new(selected: Option<u8>, beside: bool) -> Result<Self, DecodeError> {
        Ok(Self {
            selected,
            id: None,
            picks: Vec::with_capacity(MAX_SUBFRAMES),
            deinterleave: Deinterleave::new(),
            decode: Decode::new(beside)?,
        })
    }

    pub fn select(&mut self, selected: Option<u8>) {
        if self.selected != selected {
            self.selected = selected;
            self.restart();
        }
    }

    /// Resets for another signal, dropping what the last one still had in decoding.
    pub fn restart(&mut self) -> u32 {
        self.reset();
        self.decode.restart()
    }

    /// Waits for the FEC blocks still being decoded, as the input ends.
    pub fn finish(&mut self) {
        self.decode.finish();
    }

    pub fn reset(&mut self) {
        self.id = None;
        self.picks.clear();
        self.deinterleave.reset();
        self.decode.reset();
    }

    /// Picks the PLP of a newly read frame in each of its subframes.
    pub fn frame(&mut self, detail: &L1Detail) -> Result<(), DecodeError> {
        let id = self
            .selected
            .or_else(|| first_core(detail))
            .ok_or(DecodeError::Unsupported("frame without a core PLP"))?;
        if self.id != Some(id) {
            let lost = self.restart();
            self.decode.count_lost(lost);
            self.id = Some(id);
        }
        self.picks.clear();
        for subframe in &detail.subframes {
            let pick = subframe
                .plps
                .iter()
                .find(|plp| plp.id == id && plp.layer == 0)
                .map(|&plp| Pick {
                    plp,
                    ldm: subframe
                        .plps
                        .iter()
                        .find_map(|other| other.injection_level)
                        .and_then(InjectionLevel::from_signalled),
                });
            if let Some(pick) = pick {
                check(&pick.plp)?;
            }
            self.picks.push(pick);
        }
        Ok(())
    }

    /// Takes the data cells `index..` of a subframe, keeping those of the PLP.
    pub fn cells(
        &mut self,
        subframe: usize,
        index: usize,
        cells: &[Complex32],
        csi: &[f32],
    ) -> Result<(), DecodeError> {
        let Some(Some(pick)) = self.picks.get(subframe).copied() else {
            return Ok(());
        };
        if index == 0 {
            self.decode.configure(&pick)?;
            self.deinterleave
                .begin(&pick.plp, &mut self.decode)
                .map_err(DecodeError::Time)?;
        }
        for range in overlap(&pick.plp, index..index + cells.len()) {
            let local = range.start - index..range.end - index;
            self.deinterleave
                .push(&pick, &cells[local.clone()], &csi[local], &mut self.decode)
                .map_err(DecodeError::Time)?;
        }
        Ok(())
    }

    /// Closes a subframe: a hybrid interleaver releases its TI blocks.
    pub fn end_subframe(&mut self, subframe: usize) -> Result<(), DecodeError> {
        let Some(Some(pick)) = self.picks.get(subframe).copied() else {
            return Ok(());
        };
        self.deinterleave
            .end(&pick, &mut self.decode)
            .map_err(DecodeError::Time)
    }

    /// Hands over the transport stream packets decoded so far.
    pub fn drain(&mut self, packets: &mut Vec<[u8; PACKET]>) {
        self.decode.drain(packets);
    }

    /// Hands each IPv4 packet decoded so far to `each`, with the PLP that carried it.
    pub fn drain_datagrams(&mut self, mut each: impl FnMut(Option<u8>, &[u8])) {
        let id = self.id;
        self.decode.drain_datagrams(|packet| each(id, packet));
    }

    pub fn request_tap(&mut self) {
        self.decode.request_tap();
    }

    pub fn tap(&mut self, out: &mut SymbolTap, rate: f64, frequency_error_hz: f64) {
        self.decode.tap(out, rate, frequency_error_hz);
    }

    #[must_use]
    pub fn mer_db(&self) -> Option<f32> {
        self.decode.mer_db()
    }

    #[must_use]
    pub fn report(&self) -> PlpReport {
        let mut report = self.decode.report();
        report.label = self
            .picks
            .iter()
            .flatten()
            .next()
            .map(|pick| label(&pick.plp));
        report
    }
}

fn first_core(detail: &L1Detail) -> Option<u8> {
    detail
        .subframes
        .iter()
        .flat_map(|subframe| &subframe.plps)
        .filter(|plp| plp.layer == 0)
        .map(|plp| plp.id)
        .min()
}

fn check(plp: &Plp) -> Result<(), DecodeError> {
    if plp.mimo.is_some() {
        return Err(DecodeError::Unsupported("MIMO PLP"));
    }
    if plp.bonding.is_some() {
        return Err(DecodeError::Unsupported("channel bonded PLP"));
    }
    if matches!(plp.ti, TimeInterleaving::Hybrid) && plp.core.and_then(|core| core.hti).is_none() {
        return Err(DecodeError::Unsupported(
            "hybrid interleaving without parameters",
        ));
    }
    Ok(())
}

/// `PLP 0 256QAM 9/15`.
fn label(plp: &Plp) -> String {
    format!(
        "PLP {} {} {}",
        plp.id,
        plp.modulation.label(),
        plp.rate.label()
    )
}

/// The parts of `window`, in subframe cell indices, the PLP occupies: one span, or one per
/// subslice of a dispersed PLP.
fn overlap(plp: &Plp, window: Range<usize>) -> impl Iterator<Item = Range<usize>> {
    let (count, interval) = plp
        .core
        .and_then(|core| core.subslicing)
        .map_or((1, 0), |slicing| {
            (usize::from(slicing.count), slicing.interval as usize)
        });
    let start = plp.start as usize;
    let each = plp.size as usize / count.max(1);
    let first = window
        .start
        .saturating_sub(start + each)
        .checked_div(interval)
        .unwrap_or(0);
    (first..count)
        .map_while(move |slice| {
            let begin = start + slice * interval;
            (begin < window.end).then(|| begin.max(window.start)..(begin + each).min(window.end))
        })
        .filter(|range| range.start < range.end)
}

#[cfg(test)]
mod tests;
