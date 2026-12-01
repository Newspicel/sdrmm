use num_complex::Complex;
use sdrmm_wire::{ChannelDescriptor, DecoderEvent, ProtocolMatch};

pub use super::bench::Shape;
use super::{
    Catalog,
    bench::{Bench, ROOM_SLACK, TRIAL_BLOCK, Trial},
    detect::Band,
};
use crate::{AUDIO_RATE, Channel, ChannelError, ChannelFront, ChannelOutputs};

const MAX_TRIALS: usize = 3;

const MAX_LIVE: usize = 12;

const DEMOTION: f32 = 0.4;

const SAME_CENTRE: f64 = 0.5;

/// Events a trial's outputs hold room for, as the engine's do.
const EVENT_ROOM: usize = 16;

/// `event` proves the trial: one of the decoder's proof kinds, not failing its own check.
pub fn decoded(descriptor: &ChannelDescriptor, catalog: &Catalog, event: &DecoderEvent) -> bool {
    descriptor
        .trial
        .as_ref()
        .is_some_and(|trial| trial.proof.contains(&event.kind))
        && catalog.events().present(event).verified != Some(false)
}

/// Whether `type_id` declares a trial that can prove it on the air.
pub fn confirmable(catalog: &Catalog, type_id: &str) -> bool {
    catalog
        .descriptor(type_id)
        .is_some_and(|descriptor| descriptor.trial.is_some())
}

struct Live {
    plan: usize,
    center_hz: f64,
    bandwidth_hz: f64,
    front: ChannelFront,
    channel: Box<dyn Channel>,
    seen: bool,
}

struct Refused {
    type_id: String,
    why: String,
}

pub struct Confirmer {
    live: Vec<Live>,
    refused: Vec<Refused>,
    filtered: Vec<Complex<f32>>,
    out: ChannelOutputs,
    bench: Bench,
}

impl Default for Confirmer {
    fn default() -> Self {
        Self::new()
    }
}

impl Confirmer {
    pub fn new() -> Self {
        Self {
            live: Vec::with_capacity(MAX_LIVE),
            refused: Vec::new(),
            filtered: Vec::new(),
            out: ChannelOutputs::default(),
            bench: Bench::default(),
        }
    }

    /// Builds a trial of every decoder in `catalog` for `shape` and holds room to run one a
    /// block at a time, so starting or running one builds and grows nothing here.
    pub fn hold(&mut self, catalog: &Catalog, shape: Shape) -> Result<(), ChannelError> {
        let rate = shape.rate;
        if !(rate.is_finite() && rate > 0.0) {
            return Ok(());
        }
        self.bench.plan(catalog);
        let at = |to: f64| (TRIAL_BLOCK as f64 * to / rate).ceil() as usize + ROOM_SLACK;
        self.filtered.reserve(at(self.bench.fastest_rate()));
        self.out.audio_pcm.reserve(2 * at(f64::from(AUDIO_RATE)));
        self.out.events.reserve(EVENT_ROOM);
        self.bench.stock(shape)
    }

    /// Whether every decoder a trial took has its replacement built.
    pub fn restocked(&mut self) -> bool {
        self.bench.restocked()
    }

    /// How many decoders would not start and are not tried again.
    #[must_use]
    pub fn refused(&self) -> usize {
        self.refused.len()
    }

    pub fn forget(&mut self) {
        self.live.clear();
        self.refused.clear();
    }

    pub fn sweep(&mut self) {
        self.live.retain(|live| live.seen);
        for live in &mut self.live {
            live.seen = false;
        }
    }

    pub fn confirm(
        &mut self,
        candidates: &mut Vec<ProtocolMatch>,
        catalog: &Catalog,
        iq: &[Complex<f32>],
        rate: f64,
        band: &Band,
        frequency_hz: f64,
    ) {
        let shape = Shape { rate, frequency_hz };
        self.bench.plan(catalog);
        self.bench.collect();
        let mut confirmed_any = self.feed_live(candidates, catalog, iq, band);
        let mut trials = 0;
        for candidate in candidates.iter_mut() {
            if trials >= MAX_TRIALS {
                break;
            }
            let Some(descriptor) = candidate
                .type_id
                .as_deref()
                .and_then(|type_id| catalog.descriptor(type_id))
                .filter(|descriptor| descriptor.trial.is_some())
            else {
                continue;
            };
            let type_id = descriptor.type_id.as_str();
            if candidate.confirmed || self.is_live(type_id, band) {
                continue;
            }
            if let Some(why) = self.refusal(type_id) {
                candidate.why.clear();
                candidate.why.push_str(why);
                continue;
            }
            trials += 1;
            for plan in self.bench.plans_of(type_id) {
                if self.live.len() >= MAX_LIVE {
                    break;
                }
                let trial = match self.bench.take(plan, &shape) {
                    Ok(trial) => trial,
                    Err(error) => {
                        self.refuse(type_id, candidate, &error);
                        break;
                    }
                };
                self.live.push(Live::start(plan, trial, band));
                let last = self.live.len() - 1;
                let frames = self.run(last, catalog, iq, band);
                if frames > 0 {
                    mark(candidate, frames);
                    confirmed_any = true;
                }
            }
        }
        if confirmed_any {
            for candidate in candidates.iter_mut() {
                let rival = candidate
                    .type_id
                    .as_deref()
                    .is_some_and(|type_id| confirmable(catalog, type_id));
                if rival && !candidate.confirmed {
                    candidate.score *= DEMOTION;
                }
            }
            candidates.sort_by(|a, b| {
                b.confirmed
                    .cmp(&a.confirmed)
                    .then(b.score.total_cmp(&a.score))
            });
        }
    }

    fn feed_live(
        &mut self,
        candidates: &mut Vec<ProtocolMatch>,
        catalog: &Catalog,
        iq: &[Complex<f32>],
        band: &Band,
    ) -> bool {
        let mut confirmed_any = false;
        for index in 0..self.live.len() {
            if self.live[index].seen || !same_signal(&self.live[index], band) {
                continue;
            }
            let frames = self.run(index, catalog, iq, band);
            if frames == 0 {
                continue;
            }
            let type_id = self.bench.type_id(self.live[index].plan);
            match candidates
                .iter_mut()
                .find(|c| c.type_id.as_deref() == Some(type_id))
            {
                Some(candidate) => mark(candidate, frames),
                None => {
                    if let Some(descriptor) = catalog.descriptor(type_id) {
                        let mut candidate = ProtocolMatch {
                            name: descriptor.name.clone(),
                            type_id: Some(type_id.to_owned()),
                            score: 1.0,
                            confirmed: false,
                            why: String::new(),
                        };
                        mark(&mut candidate, frames);
                        candidates.push(candidate);
                    }
                }
            }
            confirmed_any = true;
        }
        confirmed_any
    }

    fn refusal(&self, type_id: &str) -> Option<&str> {
        self.refused
            .iter()
            .find(|refused| refused.type_id == type_id)
            .map(|refused| refused.why.as_str())
    }

    fn refuse(&mut self, type_id: &str, candidate: &mut ProtocolMatch, error: &ChannelError) {
        let why = format!("the {} decoder will not start: {error}", candidate.name);
        candidate.why.clone_from(&why);
        self.refused.push(Refused {
            type_id: type_id.to_owned(),
            why,
        });
    }

    fn is_live(&self, type_id: &str, band: &Band) -> bool {
        self.live
            .iter()
            .any(|live| self.bench.type_id(live.plan) == type_id && same_signal(live, band))
    }

    /// Feeds the trial at `index` the window block by block and counts the frames that prove
    /// it.
    fn run(&mut self, index: usize, catalog: &Catalog, iq: &[Complex<f32>], band: &Band) -> usize {
        let live = &mut self.live[index];
        live.seen = true;
        live.center_hz = band.center_hz;
        live.bandwidth_hz = band.bandwidth_hz;
        let descriptor = catalog.descriptor(self.bench.type_id(live.plan));
        let mut frames = 0;
        for block in iq.chunks(TRIAL_BLOCK) {
            live.front.process(block, &mut self.filtered);
            self.out.reset();
            live.channel.process(&self.filtered, &mut self.out);
            frames += descriptor.map_or(0, |descriptor| {
                let proves = |event: &&DecoderEvent| decoded(descriptor, catalog, event);
                self.out.events.iter().filter(proves).count()
            });
        }
        frames
    }
}

fn mark(candidate: &mut ProtocolMatch, frames: usize) {
    candidate.confirmed = true;
    candidate.score = 1.0;
    candidate.why = format!(
        "the {} decoder read {frames} frame{} from the signal",
        candidate.name,
        if frames == 1 { "" } else { "s" }
    );
}

fn same_signal(live: &Live, band: &Band) -> bool {
    let narrower = live.bandwidth_hz.min(band.bandwidth_hz).max(1.0);
    (live.center_hz - band.center_hz).abs() <= narrower * SAME_CENTRE
}

impl Live {
    /// `trial` aimed at `band`.
    fn start(plan: usize, mut trial: Trial, band: &Band) -> Self {
        trial.front.ddc.set_offset(band.center_hz);
        Self {
            plan,
            center_hz: band.center_hz,
            bandwidth_hz: band.bandwidth_hz,
            front: trial.front,
            channel: trial.channel,
            seen: false,
        }
    }
}
