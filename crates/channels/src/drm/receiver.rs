use num_complex::Complex;
use sdrmm_dsp::pack_msb_into;

use sdrmm_codec::aac::{AudioConfig, Coding};

use super::{
    audio::{
        Assembly, MAX_FRAMES, Superframes, XheAssembler, aac_frames, aac_superframe,
        join_protected, split_text,
    },
    cells::{Cell as Kind, Layout},
    coding::{MOST_LEVELS, Plan, Qam},
    fac::{Fac, fac_bits, fac_rate},
    mlc::MlcDecoder,
    mode::Robustness,
    msc::{Cell, CellDeinterleaver, MscConfig, plan as msc_plan, stream},
    playout::Playout,
    sdc::{Multiplex, Sdc},
    text::TextMessage,
};
use sdrmm_media::Media;

const SNR_SMOOTHING: f32 = 0.8;
const FAC_HOLD: u32 = 4;

fn sdc_plan(
    cache: &mut Option<((bool, bool, usize), Plan)>,
    fac: Fac,
    cells: usize,
) -> Option<Plan> {
    let key = (fac.plus, fac.sdc_robust, cells);
    if cache.is_none_or(|(cached, _)| cached != key) {
        let (qam, rates) = fac.sdc_coding();
        *cache = Some((key, Plan::eep(qam, cells, rates)?));
    }
    cache.map(|(_, plan)| plan)
}

fn cached_msc_plan(
    cache: &mut Option<(MscConfig, Multiplex, Plan)>,
    config: MscConfig,
    multiplex: &Multiplex,
) -> Option<Plan> {
    let stale = cache
        .as_ref()
        .is_none_or(|(cached, layout, _)| *cached != config || layout != multiplex);
    if stale {
        *cache = Some((config, *multiplex, msc_plan(config, multiplex)?));
    }
    cache.map(|(_, _, plan)| plan)
}

fn fac_plan(mode: Robustness) -> Plan {
    Plan::fac(
        Qam::Q4,
        mode.fac_cells(),
        fac_rate(mode.plus()),
        fac_bits(mode.plus()),
    )
}

/// The most `of` any mode asks for.
fn most(of: impl Fn(Robustness) -> usize) -> usize {
    Robustness::ALL.into_iter().map(of).max().unwrap_or(0)
}

pub struct Selection {
    pub short_id: u8,
    pub stream: usize,
    pub config: AudioConfig,
}

/// Reads the FAC, SDC and MSC of one mode at a time. Its room is held from the start for the
/// largest frame of any mode, so neither a lock nor a frame costs the DSP thread an
/// allocation.
pub struct Receiver {
    pub mode: Robustness,
    width: usize,
    low: i32,
    cells: Vec<Complex<f32>>,
    weights: Vec<f32>,
    fac_plan: Plan,
    fac_cells: Vec<Complex<f32>>,
    fac_weights: Vec<f32>,
    fac_bits: Vec<bool>,
    decoder: MlcDecoder,
    bits: Vec<bool>,
    bytes: Vec<u8>,
    layout: Layout,
    laid: bool,
    pub fac: Option<Fac>,
    pub services: [Option<super::fac::FacService>; 4],
    frame: Option<usize>,
    pub fac_ok: u32,
    pub fac_bad: u32,
    fac_misses: u32,
    pub sdc: Sdc,
    pub sdc_ok: u32,
    pub sdc_bad: u32,
    pub data_error: Option<&'static str>,
    sdc_cells: Vec<Cell>,
    sdc_data: Vec<u8>,
    sdc_plan: Option<((bool, bool, usize), Plan)>,
    msc_plan: Option<(MscConfig, Multiplex, Plan)>,
    msc: Vec<Cell>,
    multiplex_index: usize,
    superframe_valid: bool,
    deinterleaver: CellDeinterleaver,
    deinterleaved: Vec<Cell>,
    values: Vec<Complex<f32>>,
    gains: Vec<f32>,
    logical: Vec<u8>,
    audio: Vec<u8>,
    unit: Vec<u8>,
    ranges: Vec<(u8, std::ops::Range<usize>)>,
    joined: Vec<u8>,
    playout: Playout,
    pub selection: Option<Selection>,
    pub wanted: Option<u8>,
    pub changed: bool,
    superframes: Superframes,
    xhe: XheAssembler,
    pub text: TextMessage,
    pairing_phase: usize,
    pairing_failures: u32,
    pub snr_db: f32,
    pub logical_frames: u32,
    pub audio_superframes: u32,
}

impl Default for Receiver {
    fn default() -> Self {
        let mode = Robustness::A;
        let cells = most(Robustness::cells);
        let bits = 2 * MOST_LEVELS * cells;
        let bytes = bits.div_ceil(8);
        let fac_cells = most(Robustness::fac_cells);
        let mut receiver = Self {
            mode,
            width: 0,
            low: 0,
            cells: Vec::with_capacity(cells),
            weights: Vec::with_capacity(cells),
            fac_plan: fac_plan(mode),
            fac_cells: Vec::with_capacity(fac_cells),
            fac_weights: Vec::with_capacity(fac_cells),
            fac_bits: Vec::with_capacity(fac_bits(true).max(fac_bits(false))),
            decoder: MlcDecoder::holding(cells),
            bits: Vec::with_capacity(bits),
            bytes: Vec::with_capacity(bytes),
            layout: Layout::holding(&Robustness::ALL),
            laid: false,
            fac: None,
            services: [None; 4],
            frame: None,
            fac_ok: 0,
            fac_bad: 0,
            fac_misses: FAC_HOLD,
            sdc: Sdc::default(),
            sdc_ok: 0,
            sdc_bad: 0,
            data_error: None,
            sdc_cells: Vec::with_capacity(most(|mode| mode.sdc_symbols() * mode.width())),
            sdc_data: Vec::with_capacity(bytes),
            sdc_plan: None,
            msc_plan: None,
            msc: Vec::with_capacity(most(|mode| mode.frames() * mode.cells())),
            multiplex_index: 0,
            superframe_valid: false,
            deinterleaver: CellDeinterleaver::holding(cells, most(Robustness::interleave_depth)),
            deinterleaved: Vec::with_capacity(cells),
            values: Vec::with_capacity(cells),
            gains: Vec::with_capacity(cells),
            logical: Vec::with_capacity(bytes),
            audio: Vec::with_capacity(2 * bytes),
            unit: Vec::with_capacity(2 * bytes + 1),
            ranges: Vec::with_capacity(MAX_FRAMES),
            joined: Vec::with_capacity(2 * bytes),
            playout: Playout::holding(2 * bytes),
            selection: None,
            wanted: None,
            changed: false,
            superframes: Superframes::holding(bytes),
            xhe: XheAssembler::default(),
            text: TextMessage::default(),
            pairing_phase: 0,
            pairing_failures: 0,
            snr_db: 0.0,
            logical_frames: 0,
            audio_superframes: 0,
        };
        receiver.restart(mode, None);
        receiver
    }
}

impl Receiver {
    /// Starts over on a signal of mode `to` with `service` wanted, in the room held and with
    /// nothing heard. Every field is named, so one added later cannot be left as it was.
    pub fn restart(&mut self, to: Robustness, service: Option<u8>) {
        let Self {
            mode,
            width,
            low,
            cells,
            weights,
            fac_plan: plan,
            fac_cells,
            fac_weights,
            fac_bits,
            decoder: _,
            bits,
            bytes,
            layout: _,
            laid,
            fac,
            services,
            frame,
            fac_ok,
            fac_bad,
            fac_misses,
            sdc,
            sdc_ok,
            sdc_bad,
            data_error,
            sdc_cells,
            sdc_data,
            sdc_plan,
            msc_plan,
            msc,
            multiplex_index,
            superframe_valid,
            deinterleaver,
            deinterleaved,
            values,
            gains,
            logical,
            audio,
            unit,
            ranges,
            joined,
            playout: _,
            selection,
            wanted,
            changed,
            superframes,
            xhe,
            text,
            pairing_phase,
            pairing_failures,
            snr_db,
            logical_frames,
            audio_superframes,
        } = self;
        (*mode, *width, *low) = (to, to.width(), to.span().0);
        *plan = fac_plan(to);
        cells.clear();
        cells.resize(to.cells(), Complex::default());
        weights.clear();
        weights.resize(to.cells(), 0.0);
        fac_cells.clear();
        fac_weights.clear();
        fac_bits.clear();
        bits.clear();
        bytes.clear();
        sdc_cells.clear();
        sdc_data.clear();
        msc.clear();
        deinterleaved.clear();
        values.clear();
        gains.clear();
        logical.clear();
        audio.clear();
        unit.clear();
        ranges.clear();
        joined.clear();
        deinterleaver.forget();
        superframes.restart(to.plus());
        xhe.reset();
        text.reset();
        (*laid, *fac, *services, *frame) = (false, None, [None; 4], None);
        (*fac_ok, *fac_bad, *fac_misses) = (0, 0, FAC_HOLD);
        (*sdc, *sdc_ok, *sdc_bad, *data_error) = (Sdc::default(), 0, 0, None);
        (*sdc_plan, *msc_plan) = (None, None);
        (*multiplex_index, *superframe_valid) = (0, false);
        (*selection, *wanted, *changed) = (None, service, false);
        (*pairing_phase, *pairing_failures) = (0, 0);
        (*snr_db, *logical_frames, *audio_superframes) = (0.0, 0, 0);
    }

    fn layout(&self) -> Option<&Layout> {
        self.laid.then_some(&self.layout)
    }

    #[must_use]
    pub fn fac_locked(&self) -> bool {
        self.fac_misses < FAC_HOLD
    }

    pub fn store(&mut self, symbol: usize, equalized: &[Complex<f32>], weights: &[f32]) {
        let start = symbol * self.width;
        self.cells[start..start + self.width].copy_from_slice(equalized);
        self.weights[start..start + self.width].copy_from_slice(weights);
    }

    fn cell(&self, symbol: usize, k: i32) -> (Complex<f32>, f32) {
        let index = symbol * self.width + (k - self.low) as usize;
        (self.cells[index], self.weights[index])
    }

    fn decode_fac(&mut self) -> Option<Fac> {
        self.fac_cells.clear();
        self.fac_weights.clear();
        for symbol in 0..self.mode.symbols() {
            for &k in self.mode.fac_carriers(symbol) {
                let (value, weight) = self.cell(symbol, k);
                self.fac_cells.push(value);
                self.fac_weights.push(weight);
            }
        }
        self.decoder.decode(
            &self.fac_plan,
            &self.fac_cells,
            &self.fac_weights,
            &mut self.fac_bits,
        )?;
        let fac = Fac::parse(&self.fac_bits, self.mode.plus())?;
        self.measure_snr();
        Some(fac)
    }

    fn measure_snr(&mut self) {
        let scale = Qam::Q4.scale();
        let (mut signal, mut noise) = (0.0f32, 0.0f32);
        for (&cell, &weight) in self.fac_cells.iter().zip(&self.fac_weights) {
            let ideal = Complex::new(scale.copysign(cell.re), scale.copysign(cell.im));
            signal += weight * ideal.norm_sqr();
            noise += weight * (cell - ideal).norm_sqr();
        }
        let snr = 10.0 * (signal / noise.max(f32::EPSILON)).log10();
        self.snr_db = if self.snr_db == 0.0 {
            snr
        } else {
            SNR_SMOOTHING * self.snr_db + (1.0 - SNR_SMOOTHING) * snr
        }
        .clamp(-10.0, 60.0);
    }

    fn adopt(&mut self, fac: Fac) -> bool {
        let changed = self
            .layout()
            .is_none_or(|layout| layout.occupancy != fac.occupancy);
        if changed {
            self.laid = self.layout.lay(self.mode, fac.occupancy);
            self.reset_msc();
        }
        for service in fac.service.iter().flatten() {
            self.services[usize::from(service.short_id)] = Some(*service);
        }
        self.fac = Some(fac);
        changed
    }

    pub fn reset_msc(&mut self) {
        self.msc.clear();
        self.superframe_valid = false;
        self.deinterleaver.forget();
        self.superframes.reset();
        self.xhe.reset();
    }

    pub fn frame(&mut self, media: &mut Media) -> Option<u8> {
        let decoded = self.decode_fac();
        let mut occupancy = None;
        let index = if let Some(fac) = decoded {
            self.fac_ok = self.fac_ok.saturating_add(1);
            self.fac_misses = 0;
            let index = fac.frame();
            if self.adopt(fac) {
                occupancy = Some(fac.occupancy);
            }
            Some(index)
        } else {
            self.fac_bad = self.fac_bad.saturating_add(1);
            self.fac_misses = self.fac_misses.saturating_add(1);
            self.frame.map(|frame| (frame + 1) % self.mode.frames())
        };
        self.frame = index;
        let Some(index) = index else {
            return occupancy;
        };
        if self.fac.is_none() || !self.laid {
            return occupancy;
        }
        if index == 0 {
            self.decode_sdc();
            self.msc.clear();
            self.multiplex_index = 0;
            self.superframe_valid = true;
        }
        if self.superframe_valid {
            self.collect_msc(index, media);
        }
        occupancy
    }

    fn decode_sdc(&mut self) {
        let (Some(fac), true) = (self.fac, self.laid) else {
            return;
        };
        self.sdc_cells.clear();
        for symbol in 0..self.mode.sdc_symbols() {
            for (offset, kind) in self.layout.symbol(0, symbol).iter().enumerate() {
                if matches!(kind, Kind::Sdc) {
                    let (value, weight) = self.cell(symbol, self.layout.low + offset as i32);
                    self.sdc_cells.push(Cell { value, weight });
                }
            }
        }
        let Some(plan) = sdc_plan(&mut self.sdc_plan, fac, self.sdc_cells.len()) else {
            return;
        };
        self.values.clear();
        self.gains.clear();
        self.values
            .extend(self.sdc_cells.iter().map(|cell| cell.value));
        self.gains
            .extend(self.sdc_cells.iter().map(|cell| cell.weight));
        let data_bytes = (plan.bits() - 20) / 8;
        let parsed = self
            .decoder
            .decode(&plan, &self.values, &self.gains, &mut self.bits)
            .and_then(|()| Sdc::parse(&self.bits, data_bytes, &mut self.sdc_data));
        if let Some(update) = parsed {
            self.sdc_ok = self.sdc_ok.saturating_add(1);
            self.sdc.merge(&update);
        } else {
            self.sdc_bad = self.sdc_bad.saturating_add(1);
            self.data_error = Some("SDC CRC failure");
        }
    }

    /// The equalised MSC cells of frame `index` in the stored frame, in carrier order.
    fn msc_cells(&self, index: usize) -> impl Iterator<Item = Cell> + '_ {
        self.layout().into_iter().flat_map(move |layout| {
            (0..self.mode.symbols()).flat_map(move |symbol| {
                layout
                    .symbol(index, symbol)
                    .iter()
                    .enumerate()
                    .filter(|(_, kind)| matches!(kind, Kind::Msc))
                    .map(move |(offset, _)| {
                        let at =
                            symbol * self.width + (layout.low + offset as i32 - self.low) as usize;
                        Cell {
                            value: self.cells[at],
                            weight: self.weights[at],
                        }
                    })
            })
        })
    }

    /// The MSC cells of the frame just stored and the QAM the FAC says they carry.
    pub fn msc_points(&self) -> Option<(Qam, impl Iterator<Item = Complex<f32>> + '_)> {
        let (fac, index) = (self.fac?, self.frame?);
        self.layout()?;
        Some((fac.msc, self.msc_cells(index).map(|cell| cell.value)))
    }

    /// MSC cells a second.
    #[must_use]
    pub fn msc_rate(&self) -> f64 {
        let cells = self.layout().map_or(0, |layout| layout.msc_cells);
        let samples = self.mode.frames() * self.mode.symbols() * self.mode.symbol();
        cells as f64 * self.mode.rate_hz() / samples as f64
    }

    fn collect_msc(&mut self, index: usize, media: &mut Media) {
        let Some(per) = self.layout().map(Layout::multiplex_cells) else {
            return;
        };
        let mut msc = std::mem::take(&mut self.msc);
        msc.extend(self.msc_cells(index));
        self.msc = msc;
        while self.msc.len() >= (self.multiplex_index + 1) * per {
            let start = self.multiplex_index * per;
            let position = self.multiplex_index;
            self.multiplex_index += 1;
            let cells = std::mem::take(&mut self.msc);
            self.multiplex(&cells[start..start + per], position, media);
            self.msc = cells;
        }
    }

    fn multiplex(&mut self, frame: &[Cell], position: usize, media: &mut Media) {
        let Some(fac) = self.fac else {
            return;
        };
        let depth = fac.interleave_depth(self.mode);
        if !self.deinterleaver.matches(frame.len(), depth) {
            self.deinterleaver.lay(frame.len(), depth);
        }
        let mut deinterleaved = std::mem::take(&mut self.deinterleaved);
        let ready = self.deinterleaver.push(frame, &mut deinterleaved);
        if ready {
            let logical =
                (position + self.mode.frames() * depth - (depth - 1)) % self.mode.frames();
            self.decode_multiplex(&deinterleaved, logical, media);
        }
        self.deinterleaved = deinterleaved;
    }

    fn decode_multiplex(&mut self, cells: &[Cell], logical: usize, media: &mut Media) {
        let (Some(fac), Some(multiplex)) = (self.fac, self.sdc.multiplex) else {
            return;
        };
        let config = MscConfig {
            qam: fac.msc,
            plus: fac.plus,
            cells: cells.len(),
        };
        let Some(plan) = cached_msc_plan(&mut self.msc_plan, config, &multiplex) else {
            self.data_error = Some("Multiplex does not fit the MSC");
            self.lose_frame("Multiplex does not fit the MSC", media);
            return;
        };
        self.values.clear();
        self.gains.clear();
        self.values.extend(cells.iter().map(|cell| cell.value));
        self.gains.extend(cells.iter().map(|cell| cell.weight));
        if self
            .decoder
            .decode(&plan, &self.values, &self.gains, &mut self.bits)
            .is_none()
        {
            self.data_error = Some("MSC frame could not be decoded");
            self.lose_frame("MSC frame could not be decoded", media);
            return;
        }
        pack_msb_into(&self.bits, &mut self.bytes);
        self.logical_frames = self.logical_frames.saturating_add(1);
        self.select();
        let Some(selection) = self.selection.as_ref() else {
            return;
        };
        let stream_index = selection.stream;
        let mut logical_bytes = std::mem::take(&mut self.logical);
        let found = stream(&self.bytes, &multiplex, stream_index, &mut logical_bytes).is_some();
        if found {
            self.play(&logical_bytes, logical, media);
        } else {
            self.lose_frame("Audio stream outside the multiplex", media);
        }
        self.logical = logical_bytes;
    }

    fn select(&mut self) {
        let wanted = self.wanted;
        let chosen = (0..4u8)
            .filter(|&id| wanted.is_none_or(|wanted| wanted == id))
            .find_map(|id| {
                let audio = self.sdc.audio[usize::from(id)]?;
                let service = self.services[usize::from(id)];
                if service.is_some_and(|service| service.data || service.audio_ca) {
                    return None;
                }
                Some(Selection {
                    short_id: id,
                    stream: usize::from(audio.stream),
                    config: audio.config,
                })
            });
        let same = match (&self.selection, &chosen) {
            (Some(current), Some(next)) => {
                current.short_id == next.short_id
                    && current.stream == next.stream
                    && current.config == next.config
            }
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.superframes.reset();
            self.xhe.reset();
            self.text.reset();
            self.selection = chosen;
            self.changed = true;
        }
    }

    fn play(&mut self, logical: &[u8], index: usize, media: &mut Media) {
        let Some(selection) = self.selection.as_ref() else {
            return;
        };
        let config = selection.config;
        let higher = self
            .sdc
            .multiplex
            .as_ref()
            .and_then(|multiplex| multiplex.streams.get(selection.stream))
            .map_or(0, |stream| usize::from(stream.higher));
        let (audio, text) = split_text(logical, &config);
        if let Some(piece) = text {
            let bad = self.text.segments_bad;
            self.text.push(piece);
            if self.text.segments_bad != bad {
                self.data_error = Some("Text message CRC failure");
            }
        }
        let starts = (index + self.pairing_phase).is_multiple_of(2);
        let mut superframe = std::mem::take(&mut self.audio);
        match self.superframes.push(audio, starts, &mut superframe) {
            Assembly::Ready => {
                self.audio_superframes = self.audio_superframes.saturating_add(1);
                match config.coding {
                    Coding::Aac => self.aac(&superframe, &config, higher, media),
                    Coding::Xhe => self.xhe_superframe(&superframe, &config, media),
                }
            }
            Assembly::Orphaned if self.audio_superframes > 0 => {
                media.lose_time(self.mode.frame_time(), 1, "DRM+ superframe half lost");
            }
            Assembly::Orphaned | Assembly::Pending => {}
        }
        self.audio = superframe;
    }

    /// Counts the audio of one transmission frame lost for `reason` while a service is
    /// selected, keeping its time once audio has played.
    fn lose_frame(&self, reason: &str, media: &mut Media) {
        if self.selection.is_none() {
            return;
        }
        if self.audio_superframes > 0 {
            media.lose_time(self.mode.frame_time(), 1, reason);
        } else {
            media.lose_unplaced(1, reason);
        }
    }

    fn aac(&mut self, superframe: &[u8], config: &AudioConfig, higher: usize, media: &mut Media) {
        let Some(count) = aac_frames(self.mode.plus(), config.rate_hz) else {
            media.lose_time(
                self.mode.superframe_time(),
                1,
                "Unsupported DRM AAC sampling rate",
            );
            return;
        };
        let mut joined = std::mem::take(&mut self.joined);
        let mut ranges = std::mem::take(&mut self.ranges);
        let superframe = if higher > 0 && !self.mode.plus() {
            if let Err(reason) = join_protected(superframe, count, higher, &mut ranges, &mut joined)
            {
                self.playout.lose(config, count, reason, media);
                self.joined = joined;
                self.ranges = ranges;
                return;
            }
            &joined[..]
        } else {
            superframe
        };
        match aac_superframe(superframe, count, &mut ranges) {
            Ok(()) => {
                self.pairing_failures = 0;
                for (check, range) in &ranges {
                    self.unit.clear();
                    self.unit.push(*check);
                    self.unit.extend_from_slice(&superframe[range.clone()]);
                    self.playout.frame(&self.unit, config, media);
                }
            }
            Err(reason) => {
                self.playout.lose(config, count, reason, media);
                self.pairing_failures += 1;
                if self.mode.plus() && self.pairing_failures >= 2 {
                    self.pairing_phase ^= 1;
                    self.pairing_failures = 0;
                    self.superframes.reset();
                }
            }
        }
        self.ranges = ranges;
        self.joined = joined;
    }

    fn xhe_superframe(&mut self, superframe: &[u8], config: &AudioConfig, media: &mut Media) {
        let playout = &mut self.playout;
        let pushed = self.xhe.push(superframe, |frame| match frame {
            Ok(body) => playout.frame(body, config, media),
            Err(reason) => playout.lose(config, 1, reason, media),
        });
        if let Err(reason) = pushed {
            media.lose_time(self.mode.superframe_time(), 1, reason);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restart_takes_any_mode_in_the_room_held() {
        let mut receiver = Receiver {
            fac_ok: 7,
            snr_db: 20.0,
            ..Receiver::default()
        };
        sdrmm_test_support::assert_no_alloc("restarting a receiver", || {
            for mode in Robustness::ALL {
                receiver.restart(mode, Some(1));
                assert_eq!(receiver.cells.len(), mode.cells());
                assert_eq!(receiver.fac_plan.cells(), mode.fac_cells());
            }
        });
        assert_eq!((receiver.mode, receiver.wanted), (Robustness::E, Some(1)));
        assert_eq!((receiver.fac_ok, receiver.snr_db), (0, 0.0));
        assert!(!receiver.fac_locked() && receiver.layout().is_none());
    }
}
