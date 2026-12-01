use num_complex::Complex;
use sdrmm_dsp::{Ddc, hamming_distance};
use sdrmm_modem::cpm::{CpmDemod, TIMING_BW_BURST};
use sdrmm_wire::{Modulation, ProtocolMatch};

use super::detect::Band;
use crate::ChannelError;
use crate::catalog::{Catalog, SYNC_SEARCH_RATE_HZ, SyncSearch};

const SEARCH_SECONDS: f64 = 0.55;

const SETTLE: usize = 96;

const DEMOTION: f32 = 0.4;

const CHANCE_MARGIN: f64 = 3.0;

const PROBE_CHANCE_MARGIN: f64 = 10.0;

const PROBE_MIN_HITS: u32 = 3;

const SHORTEST_FRAME_SYMBOLS: usize = 96;

/// Candidates one band is searched for beyond the catalog's own syncs.
const MOST_CANDIDATES: usize = 16;

/// The most samples a demodulator is fed at once. It holds room for one block and not for
/// the stretch searched, which it takes block by block.
const SEARCH_BLOCK: usize = 1_024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Rigour {
    Candidate,
    Probe,
}

pub struct Probe {
    pub matches: Vec<ProtocolMatch>,
    pub modulation: Modulation,
}

pub fn probe(catalog: &Catalog, iq: &[Complex<f32>], rate: f64, band: &Band) -> Option<Probe> {
    Searcher::new().probe(catalog, iq, rate, band)
}

pub fn confirm(
    catalog: &Catalog,
    candidates: &mut [ProtocolMatch],
    iq: &[Complex<f32>],
    rate: f64,
    band: &Band,
) {
    Searcher::new().confirm(catalog, candidates, iq, rate, band);
}

/// One sync searched for: the mode in the catalog, and the candidate or sync that asked.
#[derive(Clone, Copy)]
struct Wanted {
    slot: usize,
    mode: usize,
    grouped: bool,
    found: bool,
}

/// The demodulator kept for searches that take the sync at `mode` as their waveform.
struct Kept {
    mode: usize,
    demod: CpmDemod,
}

/// [`confirm`] and [`probe`] with the converter, the demodulators and the samples kept, so a
/// search like one before builds and grows nothing. It keeps to the catalog it first searched.
#[derive(Default)]
pub struct Searcher {
    converter: Option<(f64, Ddc)>,
    baseband: Vec<Complex<f32>>,
    /// Every waveform's symbols of one search, one run after the other.
    soft: Vec<f32>,
    demods: Vec<Kept>,
    wanted: Vec<Wanted>,
}

impl Searcher {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds the converter from `rate` and a demodulator for each waveform `catalog` declares,
    /// and holds room for a search.
    pub fn hold(&mut self, catalog: &Catalog, rate: f64) {
        let syncs = catalog.syncs();
        self.wanted.reserve(syncs.len() + MOST_CANDIDATES);
        let Ok(ddc) = self.converter(rate) else {
            return;
        };
        let tail = (SEARCH_SECONDS * rate) as usize;
        ddc.hold(tail);
        let room = ddc.longest_output(tail);
        self.baseband.reserve(room);
        for (mode, sync) in syncs.iter().enumerate() {
            let first = syncs[..mode]
                .iter()
                .all(|earlier| !earlier.same_waveform(sync));
            if first {
                kept(&mut self.demods, mode, sync);
            }
        }
        self.soft.reserve(room * self.demods.len().max(1));
    }

    pub fn probe(
        &mut self,
        catalog: &Catalog,
        iq: &[Complex<f32>],
        rate: f64,
        band: &Band,
    ) -> Option<Probe> {
        let syncs = catalog.syncs();
        self.wanted.clear();
        self.wanted.extend(
            syncs
                .iter()
                .enumerate()
                .filter_map(|(slot, sync)| wanted(catalog, slot, &sync.name)),
        );
        self.search(catalog, iq, rate, band, Rigour::Probe).ok()?;
        let matches: Vec<ProtocolMatch> = self
            .wanted
            .iter()
            .filter(|wanted| wanted.found)
            .map(|wanted| ProtocolMatch {
                name: syncs[wanted.slot].name.clone(),
                type_id: Some(syncs[wanted.slot].type_id.clone()),
                score: 1.0,
                confirmed: true,
                why: found(&syncs[wanted.mode]),
            })
            .collect();
        let first = matches.first()?;
        let levels = syncs
            .iter()
            .find(|mode| mode.name == first.name)
            .map_or(4, |mode| mode.params.mapping().m());
        Some(Probe {
            matches,
            modulation: if levels == 4 {
                Modulation::Fsk4
            } else {
                Modulation::Fsk2
            },
        })
    }

    pub fn confirm(
        &mut self,
        catalog: &Catalog,
        candidates: &mut [ProtocolMatch],
        iq: &[Complex<f32>],
        rate: f64,
        band: &Band,
    ) {
        let syncs = catalog.syncs();
        self.wanted.clear();
        self.wanted.extend(
            candidates
                .iter()
                .enumerate()
                .filter_map(|(slot, candidate)| wanted(catalog, slot, &candidate.name)),
        );
        if let Err(error) = self.search(catalog, iq, rate, band, Rigour::Candidate) {
            for wanted in &self.wanted {
                candidates[wanted.slot].why =
                    format!("no {} frame search here: {error}", syncs[wanted.mode].name);
            }
            return;
        }
        if !self.wanted.iter().any(|wanted| wanted.found) {
            return;
        }
        for wanted in &self.wanted {
            let candidate = &mut candidates[wanted.slot];
            if wanted.found {
                candidate.confirmed = true;
                candidate.score = 1.0;
                candidate.why = found(&syncs[wanted.mode]);
            }
        }
        for wanted in &self.wanted {
            let candidate = &mut candidates[wanted.slot];
            if !candidate.confirmed {
                candidate.score *= DEMOTION;
            }
        }
        candidates.sort_by(|a, b| {
            b.confirmed
                .cmp(&a.confirmed)
                .then(b.score.total_cmp(&a.score))
        });
    }

    /// Marks which of `self.wanted` the signal in `band` holds.
    fn search(
        &mut self,
        catalog: &Catalog,
        iq: &[Complex<f32>],
        rate: f64,
        band: &Band,
        rigour: Rigour,
    ) -> Result<(), ChannelError> {
        if self.wanted.is_empty() {
            return Ok(());
        }
        self.convert(iq, rate, band)?;
        if self.baseband.len() <= SETTLE * 2 {
            return Ok(());
        }
        let syncs = catalog.syncs();
        self.soft.clear();
        for head in 0..self.wanted.len() {
            if self.wanted[head].grouped {
                continue;
            }
            let reference = self.wanted[head].mode;
            for wanted in &mut self.wanted[head..] {
                wanted.grouped |= syncs[reference].same_waveform(&syncs[wanted.mode]);
            }
            let stagger = (syncs[reference].params.sps() / 2.0) as usize;
            for offset in [0, stagger] {
                if offset >= self.baseband.len() {
                    continue;
                }
                let demod = kept(&mut self.demods, reference, &syncs[reference]);
                demod.rewind();
                for block in self.baseband[offset..].chunks(SEARCH_BLOCK) {
                    demod.process(block, &mut self.soft);
                }
                if self.soft.len() <= SETTLE {
                    continue;
                }
                let soft = &self.soft[SETTLE..];
                for wanted in &mut self.wanted[head..] {
                    let mode = &syncs[wanted.mode];
                    wanted.found |= syncs[reference].same_waveform(mode)
                        && plausible(mode, hits(soft, mode), soft.len(), rigour);
                }
            }
        }
        Ok(())
    }

    /// The last stretch of `iq` around `band`, at the search rate, into `self.baseband`.
    fn convert(&mut self, iq: &[Complex<f32>], rate: f64, band: &Band) -> Result<(), ChannelError> {
        let wanted = (SEARCH_SECONDS * rate) as usize;
        let tail = &iq[iq.len().saturating_sub(wanted)..];
        let mut baseband = std::mem::take(&mut self.baseband);
        let converted = self.converter(rate).map(|ddc| {
            ddc.reset();
            ddc.set_offset(band.center_hz);
            ddc.process(tail, &mut baseband);
        });
        self.baseband = baseband;
        converted
    }

    fn converter(&mut self, rate: f64) -> Result<&mut Ddc, ChannelError> {
        if !self
            .converter
            .as_ref()
            .is_some_and(|(kept, _)| *kept == rate)
        {
            let ddc = Ddc::new(rate, SYNC_SEARCH_RATE_HZ, 0.0)
                .map_err(|e| ChannelError::InvalidSettings(e.to_string()))?;
            self.converter = Some((rate, ddc));
        }
        self.converter
            .as_mut()
            .map(|(_, ddc)| ddc)
            .ok_or_else(|| ChannelError::InvalidSettings("no search converter".to_owned()))
    }
}

/// The demodulator kept for `mode`, built with room for one block when none is.
fn kept<'a>(demods: &'a mut Vec<Kept>, mode: usize, sync: &SyncSearch) -> &'a mut CpmDemod {
    let at = demods
        .iter()
        .position(|kept| kept.mode == mode)
        .unwrap_or_else(|| {
            let demod = CpmDemod::new(&sync.params, &sync.receive_filter, TIMING_BW_BURST)
                .holding(SEARCH_BLOCK);
            demods.push(Kept { mode, demod });
            demods.len() - 1
        });
    &mut demods[at].demod
}

/// What searches for the sync named `name`, if the catalog holds one.
fn wanted(catalog: &Catalog, slot: usize, name: &str) -> Option<Wanted> {
    let mode = catalog.syncs().iter().position(|mode| mode.name == name)?;
    Some(Wanted {
        slot,
        mode,
        grouped: false,
        found: false,
    })
}

fn found(mode: &SyncSearch) -> String {
    format!("{} frame sync found in the signal", mode.name)
}

fn plausible(mode: &SyncSearch, hits: u32, positions: usize, rigour: Rigour) -> bool {
    let (least, margin) = match rigour {
        Rigour::Candidate => (mode.sync.min_hits, CHANCE_MARGIN),
        Rigour::Probe => (mode.sync.min_hits.max(PROBE_MIN_HITS), PROBE_CHANCE_MARGIN),
    };
    let densest = (positions / SHORTEST_FRAME_SYMBOLS) as u32 + 1;
    hits >= least
        && hits <= densest
        && f64::from(hits) >= margin * chance_hits(mode, positions) + 1.0
}

fn chance_hits(mode: &SyncSearch, positions: usize) -> f64 {
    let bits = f64::from(mode.sync.bits);
    let mut within = 0.0;
    let mut choose = 1.0;
    for k in 0..=mode.sync.tolerance {
        if k > 0 {
            choose *= (bits - f64::from(k) + 1.0) / f64::from(k);
        }
        within += choose;
    }
    within / 2f64.powf(bits) * positions as f64 * mode.sync.patterns.len() as f64
}

/// How many of `mode`'s sync words the soft symbols hold.
pub fn hits(soft: &[f32], mode: &SyncSearch) -> u32 {
    let sync = &mode.sync;
    let mapping = mode.params.mapping();
    let bits_per_symbol = mapping.bits_per_symbol();
    let (offset, scale) = level_fit(soft, mapping);
    let mask = if sync.bits >= 64 {
        u64::MAX
    } else {
        (1u64 << sync.bits) - 1
    };
    let mut register = 0u64;
    let mut found = 0;
    for (position, &symbol) in soft.iter().enumerate() {
        register =
            register << bits_per_symbol | u64::from(mapping.slice((symbol - offset) * scale));
        if (position + 1) * (bits_per_symbol as usize) < sync.bits as usize {
            continue;
        }
        if sync
            .patterns
            .iter()
            .any(|&pattern| hamming_distance(register & mask, pattern & mask) <= sync.tolerance)
        {
            found += 1;
        }
    }
    found
}

fn level_fit(soft: &[f32], mapping: &sdrmm_modem::cpm::Mapping) -> (f32, f32) {
    let n = soft.len().max(1) as f64;
    let mean = soft.iter().map(|&s| f64::from(s)).sum::<f64>() / n;
    let measured = (soft
        .iter()
        .map(|&s| (f64::from(s) - mean) * (f64::from(s) - mean))
        .sum::<f64>()
        / n)
        .sqrt();
    let levels = mapping.levels();
    let expected = (levels
        .iter()
        .map(|&l| f64::from(l) * f64::from(l))
        .sum::<f64>()
        / levels.len() as f64)
        .sqrt();
    let scale = if measured > f64::MIN_POSITIVE {
        expected / measured
    } else {
        1.0
    };
    (mean as f32, scale as f32)
}
