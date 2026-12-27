use std::sync::LazyLock;

use crate::drm::DrmMode;
use crate::drm::DrmParams;
use num_complex::Complex;
use sdrmm_decoder::broadcast::{
    BroadcastService, BroadcastServiceKind, BroadcastStatus, LossLedger, publish_status,
};
use sdrmm_dsp::{Decimator, design_lowpass};
use sdrmm_wire::{ChannelDescriptor, ChannelSettings, ClickProfile, DecoderFamily, EventContract};

use super::{
    DRM_PLUS_BANDWIDTH_HZ, INPUT_RATE_HZ,
    coding::Qam,
    fac::language,
    mode::{DRM30_RATE_HZ, Robustness},
    ofdm::{ACQUIRE_SAMPLES, Acquired, Demodulator, Probe},
    params,
    receiver::Receiver,
};
use sdrmm_decoder::pacer::Pacer;
use sdrmm_decoder::{
    Channel, ChannelCtx, ChannelError, ChannelOutputs, NativeChannel, check_input_rate,
};
use sdrmm_media::Media;
use sdrmm_modem::constellation::{Constellation, tables};

const DRM30_FRAME_SECONDS: f64 = 0.4;
const DECIMATION: usize = 4;
const DECIMATOR_TAPS: usize = 63;
const DECIMATOR_CUTOFF_HZ: f64 = 24_000.0;
const ACQUIRE_INPUT: usize = ACQUIRE_SAMPLES * DECIMATION;
const LOST_INPUT: usize = 4 * ACQUIRE_INPUT;
const TAP_CELLS: usize = 2048;

static DESCRIPTOR: LazyLock<ChannelDescriptor> = LazyLock::new(|| ChannelDescriptor {
    type_id: "drm".to_owned(),
    name: "DRM30 / DRM+".to_owned(),
    summary: "Digital Radio Mondiale receiver".to_owned(),
    family: DecoderFamily::BROADCAST,
    verification: sdrmm_wire::Verification::ReferenceFixture,
    bandwidth_hz: DRM_PLUS_BANDWIDTH_HZ,
    input_rate_hz: INPUT_RATE_HZ,
    has_audio: true,
    emits: vec![BroadcastStatus::KIND],
    click: ClickProfile::Vocoder,
    ..ChannelDescriptor::default()
});

pub struct DrmChannel {
    params: DrmParams,
    decimator: Decimator,
    decimated: Vec<Complex<f32>>,
    probes: Vec<Probe>,
    plus_probe: Probe,
    time: u64,
    plus_time: u64,
    acquiring: usize,
    /// A demodulator for each mode, in the order of [`Robustness::ALL`], built from the
    /// start so a lock builds none.
    demods: [Demodulator; 5],
    receiver: Receiver,
    /// The mode locked to, whose demodulator feeds the receiver.
    locked: Option<Robustness>,
    media: Media,
    pacer: Pacer,
    ledger: LossLedger,
    silent: usize,
    frames: usize,
    grids: [Constellation; 3],
    points: Vec<Complex<f32>>,
}

/// Shows up to `TAP_CELLS` MSC cells of each frame on the grid the FAC names.
fn tap_frame(
    demod: &Demodulator,
    receiver: &Receiver,
    grids: &[Constellation; 3],
    points: &mut Vec<Complex<f32>>,
    out: &mut ChannelOutputs,
) {
    if !out.symbols.wanted() {
        return;
    }
    let Some((qam, cells)) = receiver.msc_points() else {
        return;
    };
    points.clear();
    points.extend(cells.take(TAP_CELLS));
    out.symbols.carriers(
        points,
        &grids[qam.levels() - 1],
        receiver.msc_rate(),
        demod.frequency_offset_hz(),
    );
}

fn grids() -> Result<[Constellation; 3], ChannelError> {
    let grid =
        |m| tables::qam_square(m).map_err(|error| ChannelError::InvalidSettings(error.to_string()));
    Ok([grid(4)?, grid(16)?, grid(64)?])
}

fn decimator() -> Decimator {
    Decimator::new(
        &design_lowpass(DECIMATOR_TAPS, DECIMATOR_CUTOFF_HZ / INPUT_RATE_HZ),
        DECIMATION,
    )
}

impl DrmChannel {
    fn reset(&mut self) {
        self.decimator.reset();
        for probe in &mut self.probes {
            probe.reset();
        }
        self.plus_probe.reset();
        self.acquiring = 0;
        self.locked = None;
        self.media.reset();
        self.pacer.reset();
        self.silent = 0;
        self.frames = 0;
    }

    fn drm30(&self) -> bool {
        self.params.mode != DrmMode::DrmPlus
    }

    fn plus(&self) -> bool {
        self.params.mode != DrmMode::Drm30
    }

    fn feed(&mut self, iq: &[Complex<f32>]) {
        let mut demod = self.locked.map(|mode| &mut self.demods[mode.index()]);
        if self.params.mode != DrmMode::Drm30 {
            for &sample in iq {
                match &mut demod {
                    Some(demod) if demod.mode.plus() => demod.push(sample, self.plus_time),
                    Some(_) => {}
                    None => self.plus_probe.push(sample, self.plus_time),
                }
                self.plus_time += 1;
            }
        }
        if self.params.mode != DrmMode::DrmPlus {
            self.decimator.process(iq, &mut self.decimated);
            for &sample in &self.decimated {
                match &mut demod {
                    Some(demod) if !demod.mode.plus() => demod.push(sample, self.time),
                    Some(_) => {}
                    None => {
                        for probe in &mut self.probes {
                            probe.push(sample, self.time);
                        }
                    }
                }
                self.time += 1;
            }
        }
    }

    fn acquire(&mut self, out: &mut ChannelOutputs) {
        if self.acquiring < ACQUIRE_INPUT {
            return;
        }
        self.acquiring = 0;
        let mut best: Option<Acquired> = None;
        if self.drm30() {
            for probe in &self.probes {
                if let Some(found) = probe.result(self.time) {
                    best = Some(match best {
                        Some(current) if current.coherence >= found.coherence => current,
                        _ => found,
                    });
                }
            }
        }
        if self.plus()
            && let Some(found) = self.plus_probe.result(self.plus_time)
            && best.is_none_or(|current| found.coherence > current.coherence)
        {
            best = Some(found);
        }
        for probe in &mut self.probes {
            probe.reset();
        }
        self.plus_probe.reset();
        match best {
            Some(found) => {
                self.demods[found.mode.index()].start(found);
                self.receiver.restart(found.mode, self.params.service);
                self.locked = Some(found.mode);
                self.silent = 0;
            }
            None => self.report(out),
        }
    }

    fn demodulate(&mut self, out: &mut ChannelOutputs) {
        let mut report = false;
        if let Some(mode) = self.locked {
            let demod = &mut self.demods[mode.index()];
            let receiver = &mut self.receiver;
            while let Some(ready) = demod.next() {
                if !ready {
                    continue;
                }
                let estimator = demod.estimator();
                let symbol = estimator.symbol;
                receiver.store(symbol, &estimator.equalized, &estimator.weights);
                if symbol + 1 < mode.symbols() {
                    continue;
                }
                self.silent = 0;
                if let Some(occupancy) = receiver.frame(&mut self.media) {
                    demod.set_occupancy(occupancy);
                }
                tap_frame(demod, receiver, &self.grids, &mut self.points, out);
                if receiver.changed {
                    receiver.changed = false;
                    self.media.reset();
                    self.pacer.reset();
                }
                self.frames = self.frames.wrapping_add(1);
                report |= self.frames.is_multiple_of(mode.frames());
            }
        }
        if report {
            self.report(out);
        }
        let lost = self
            .locked
            .is_some_and(|mode| self.demods[mode.index()].lost || self.silent > LOST_INPUT);
        if lost {
            self.locked = None;
            self.media.reset();
            self.pacer.reset();
            self.report(out);
        }
    }

    fn collect_audio(&mut self) {
        self.media.drain(self.pacer.burst());
        self.pacer.queue();
    }

    fn services(receiver: &Receiver) -> Vec<BroadcastService> {
        let frame_seconds = if receiver.mode.plus() {
            0.1
        } else {
            DRM30_FRAME_SECONDS
        };
        let chosen = receiver
            .selection
            .as_ref()
            .map(|selection| selection.short_id);
        (0..4u8)
            .filter_map(|id| {
                let service = receiver.services[usize::from(id)]?;
                let index = usize::from(id);
                let bitrate = receiver.sdc.audio[index]
                    .and_then(|audio| {
                        receiver
                            .sdc
                            .multiplex
                            .as_ref()?
                            .streams
                            .get(usize::from(audio.stream))
                            .copied()
                    })
                    .map(|stream| {
                        (f64::from(stream.higher + stream.lower) * 8.0 / frame_seconds / 1000.0)
                            .round() as u32
                    });
                Some(BroadcastService {
                    id: u32::from(id),
                    label: receiver.sdc.labels[index].map_or_else(
                        || format!("{:06X}", service.id),
                        |label| label.as_str().to_owned(),
                    ),
                    kind: if service.data {
                        BroadcastServiceKind::Data
                    } else {
                        BroadcastServiceKind::Audio
                    },
                    bitrate_kbps: bitrate,
                    language: receiver.sdc.languages[index]
                        .filter(|(code, _)| !code.is_empty())
                        .map(|(code, _)| code.as_str().to_owned())
                        .or_else(|| {
                            Some(language(service.language).to_owned())
                                .filter(|name| !name.is_empty())
                        }),
                    selected: chosen == Some(id),
                })
            })
            .collect()
    }

    fn report(&mut self, out: &mut ChannelOutputs) {
        let status = match self.locked {
            Some(mode) => self.locked_status(&self.demods[mode.index()]),
            None => {
                BroadcastStatus::default().with_system(if self.params.mode == DrmMode::DrmPlus {
                    DrmMode::DrmPlus
                } else {
                    DrmMode::Drm30
                })
            }
        };
        publish_status(out, &status, "service", &mut self.ledger);
    }

    fn locked_status(&self, demod: &Demodulator) -> BroadcastStatus {
        let receiver = &self.receiver;
        let mode = demod.mode;
        let selection = receiver.selection.as_ref();
        let service =
            selection.and_then(|selection| receiver.services[usize::from(selection.short_id)]);
        let fac = receiver.fac;
        let code_rate = fac.and_then(|fac| {
            let multiplex = receiver.sdc.multiplex.as_ref()?;
            let rate = overall_rate(fac.msc, fac.plus, multiplex.protection_lower)?;
            Some(format!("{} {rate}", fac.msc.label()))
        });
        let text = fac.map(|fac| {
            let bandwidth = occupancy_khz(mode, fac.occupancy);
            match selection {
                Some(selection) => format!(
                    "Mode {} · {bandwidth} kHz · {}",
                    mode.label(),
                    selection.config.describe()
                ),
                None => format!("Mode {} · {bandwidth} kHz", mode.label()),
            }
        });
        let services = Self::services(receiver);
        let bitrate = selection.and_then(|selection| {
            services
                .iter()
                .find(|entry| entry.id == u32::from(selection.short_id))
                .and_then(|entry| entry.bitrate_kbps)
        });
        BroadcastStatus {
            dynamic_label: receiver.text.message.map(|text| text.as_str().to_owned()),
            locked: demod.locked() && receiver.fac_locked(),
            snr_db: receiver.snr_db,
            frequency_error_hz: demod.frequency_offset_hz() as f32,
            symbol_rate: Some(mode.rate_hz() / mode.symbol() as f64),
            service_id: service.map(|service| service.id),
            label: selection
                .and_then(|selection| receiver.sdc.labels[usize::from(selection.short_id)])
                .map(|label| label.as_str().to_owned()),
            code_rate,
            bitrate_kbps: bitrate,
            text,
            frames_ok: receiver.fac_ok,
            frames_bad: receiver.fac_bad,
            data_groups_ok: receiver.sdc_ok.saturating_add(receiver.text.segments_ok),
            data_groups_bad: receiver.sdc_bad.saturating_add(receiver.text.segments_bad),
            data_error: receiver.data_error.map(str::to_owned),
            audio_frames_ok: self.media.audio_frames,
            audio_frames_bad: self
                .media
                .audio_errors
                .saturating_add(self.pacer.dropped_frames),
            audio_error: self.media.audio_error.clone().or_else(|| {
                (self.pacer.dropped_frames > 0).then(|| "Audio buffer overflow".to_owned())
            }),
            services,
            ..BroadcastStatus::default()
        }
        .with_system(if mode.plus() {
            DrmMode::DrmPlus
        } else {
            DrmMode::Drm30
        })
    }
}

fn overall_rate(qam: Qam, plus: bool, protection: u8) -> Option<&'static str> {
    Some(match (qam, plus, protection) {
        (Qam::Q64 | Qam::Q16, false, 0) | (Qam::Q16, true, 2) => "0.5",
        (Qam::Q64, false, 1) => "0.6",
        (Qam::Q64, false, 2) => "0.71",
        (Qam::Q64, false, 3) => "0.78",
        (Qam::Q16, false, 1) | (Qam::Q16, true, 3) => "0.62",
        (Qam::Q16, true, 0) => "0.33",
        (Qam::Q16, true, 1) => "0.41",
        (Qam::Q4, true, 0) => "0.25",
        (Qam::Q4, true, 1) => "0.33",
        (Qam::Q4, true, 2) => "0.4",
        (Qam::Q4, true, 3) => "0.5",
        _ => return None,
    })
}

fn occupancy_khz(mode: Robustness, occupancy: u8) -> f32 {
    if mode.plus() {
        return 100.0;
    }
    [4.5, 5.0, 9.0, 10.0, 18.0, 20.0]
        .get(usize::from(occupancy))
        .copied()
        .unwrap_or(0.0)
}

impl NativeChannel for DrmChannel {
    fn descriptor() -> &'static ChannelDescriptor {
        &DESCRIPTOR
    }
    fn new(ctx: ChannelCtx, settings: ChannelSettings) -> Result<Self, ChannelError> {
        check_input_rate(ctx, &DESCRIPTOR)?;
        Ok(Self {
            params: params(&settings)?,
            decimator: decimator(),
            decimated: Vec::with_capacity(ctx.largest_block_at(DRM30_RATE_HZ).max(16_384)),
            probes: [Robustness::A, Robustness::B, Robustness::C, Robustness::D]
                .into_iter()
                .map(Probe::new)
                .collect(),
            plus_probe: Probe::new(Robustness::E),
            time: 0,
            plus_time: 0,
            acquiring: 0,
            demods: Robustness::ALL
                .map(|mode| Demodulator::new(mode, ctx.largest_block_at(mode.rate_hz()))),
            receiver: Receiver::default(),
            locked: None,
            media: Media::new()?,
            pacer: Pacer::for_bursts(INPUT_RATE_HZ, DRM30_FRAME_SECONDS),
            ledger: LossLedger::default(),
            silent: 0,
            frames: 0,
            grids: grids()?,
            points: Vec::with_capacity(TAP_CELLS),
        })
    }
}

impl Channel for DrmChannel {
    fn apply(
        &mut self,
        settings: ChannelSettings,
        _out: &mut ChannelOutputs,
    ) -> Result<(), ChannelError> {
        let wanted = params(&settings)?;
        let restart =
            wanted.mode != self.params.mode || wanted.bandwidth_hz != self.params.bandwidth_hz;
        self.params = wanted;
        if restart {
            self.reset();
        } else if self.locked.is_some() {
            self.receiver.wanted = wanted.service;
        }
        Ok(())
    }

    fn process(&mut self, iq: &[Complex<f32>], out: &mut ChannelOutputs) {
        self.feed(iq);
        if self.locked.is_none() {
            self.acquiring += iq.len();
            self.acquire(out);
        } else {
            self.silent += iq.len();
        }
        self.demodulate(out);
        self.collect_audio();
        self.pacer.release(iq.len(), out);
    }
}

#[cfg(test)]
mod tests;
