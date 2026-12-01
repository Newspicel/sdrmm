//! Decoders built ahead of the trial that runs them, so a trial starts without building
//! anything on the DSP thread. A thread of its own replaces each one a trial takes.

use std::{ops::Range, sync::Arc, thread, time::Duration};

use rtrb::{Consumer, Producer, PushError, RingBuffer};
use sdrmm_wire::{ChannelDescriptor, ChannelSettings};

use super::Catalog;
use crate::{Channel, ChannelCtx, ChannelError, ChannelFront, create, input_rate};

const BUILDER_PARK: Duration = Duration::from_millis(50);
const BUILDER_IDLE: Duration = Duration::from_millis(1);
/// Samples a converter may hand out past its ratio.
pub(super) const ROOM_SLACK: usize = 64;

/// What a trial's decoder is built for: windows of up to `window` samples at `rate`. Its band
/// is not known yet, so its settings carry `frequency_hz`, where the receiver is tuned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub rate: f64,
    pub window: usize,
    pub frequency_hz: f64,
}

impl Shape {
    fn serves(&self, asked: &Self) -> bool {
        self.rate == asked.rate
            && self.frequency_hz == asked.frequency_hz
            && self.window >= asked.window
    }
}

/// One way to try a decoder.
struct Plan {
    type_id: String,
    settings: ChannelSettings,
    input_rate_hz: f64,
}

/// A decoder and the front that feeds it, built and not yet run.
pub struct Trial {
    pub front: ChannelFront,
    pub channel: Box<dyn Channel>,
}

struct Order {
    plan: usize,
    shape: Shape,
}

struct Built {
    plan: usize,
    shape: Shape,
    trial: Option<Trial>,
}

struct Builder {
    orders: Producer<Order>,
    built: Consumer<Built>,
    thread: thread::Thread,
}

/// A plan's place on the bench: its trial once built, and whether one is being built.
#[derive(Default)]
struct Spare {
    trial: Option<Trial>,
    ordered: bool,
}

/// One spare of every trial a catalog offers. A confirmer keeps to the catalog it planned with.
#[derive(Default)]
pub struct Bench {
    plans: Arc<[Plan]>,
    planned: bool,
    shape: Option<Shape>,
    spares: Vec<Spare>,
    owed: usize,
    builder: Option<Builder>,
}

impl Bench {
    /// Lists every trial `catalog` offers, once.
    pub fn plan(&mut self, catalog: &Catalog) {
        if self.planned {
            return;
        }
        self.plans = catalog
            .descriptors()
            .iter()
            .filter(|descriptor| descriptor.trial.is_some())
            .flat_map(plans)
            .collect();
        self.spares.resize_with(self.plans.len(), Spare::default);
        self.planned = true;
    }

    /// The plans that try `type_id`, side by side.
    pub fn plans_of(&self, type_id: &str) -> Range<usize> {
        let first = self
            .plans
            .iter()
            .position(|plan| plan.type_id == type_id)
            .unwrap_or(self.plans.len());
        let count = self.plans[first..]
            .iter()
            .take_while(|plan| plan.type_id == type_id)
            .count();
        first..first + count
    }

    pub fn type_id(&self, plan: usize) -> &str {
        self.plans
            .get(plan)
            .map_or("", |plan| plan.type_id.as_str())
    }

    /// The fastest rate a planned decoder is fed at.
    pub fn fastest_rate(&self) -> f64 {
        self.plans
            .iter()
            .map(|plan| input_rate(&plan.settings.params))
            .filter(|rate| rate.is_finite())
            .fold(0.0, f64::max)
    }

    /// Puts a spare of every plan on the bench for `shape`. The first stock is built here, so
    /// the tables decoders share exist before the first trial; a later one is built by the
    /// thread that replaces what trials take.
    pub fn stock(&mut self, shape: Shape) -> Result<(), ChannelError> {
        if self.shape == Some(shape) {
            return Ok(());
        }
        self.shape = Some(shape);
        if self.builder.is_some() {
            for plan in 0..self.spares.len() {
                self.order(plan);
            }
            return Ok(());
        }
        for (spare, plan) in self.spares.iter_mut().zip(self.plans.iter()) {
            spare.trial = build(plan, &shape).ok();
        }
        self.builder = Some(Builder::start(Arc::clone(&self.plans))?);
        Ok(())
    }

    /// The spare of `plan` when one built for `shape` waits, else one built here.
    pub fn take(&mut self, plan: usize, shape: &Shape) -> Result<Trial, ChannelError> {
        let stocked = self.shape.is_some_and(|stocked| stocked.serves(shape));
        let ordered = self.spares.get(plan).is_some_and(|spare| spare.ordered);
        if stocked
            && !ordered
            && let Some(trial) = self.order(plan)
        {
            return Ok(trial);
        }
        let plan = self
            .plans
            .get(plan)
            .ok_or_else(|| ChannelError::InvalidSettings("no such trial".to_owned()))?;
        build(plan, shape)
    }

    /// Puts what the builder finished on the bench.
    pub fn collect(&mut self) {
        let Some(builder) = self.builder.as_mut() else {
            return;
        };
        while let Ok(built) = builder.built.pop() {
            self.owed = self.owed.saturating_sub(1);
            if self.shape != Some(built.shape) {
                continue;
            }
            if let Some(spare) = self.spares.get_mut(built.plan) {
                spare.trial = built.trial;
                spare.ordered = false;
            }
        }
    }

    /// Whether every spare a trial took has its replacement on the bench.
    pub fn restocked(&mut self) -> bool {
        self.collect();
        self.owed == 0
    }

    /// Asks the builder for a spare of `plan` and hands back the one it replaces.
    fn order(&mut self, plan: usize) -> Option<Trial> {
        let (Some(builder), Some(shape), Some(spare)) =
            (self.builder.as_mut(), self.shape, self.spares.get_mut(plan))
        else {
            return None;
        };
        spare.ordered = builder.orders.push(Order { plan, shape }).is_ok();
        if spare.ordered {
            self.owed += 1;
            builder.thread.unpark();
        }
        spare.trial.take()
    }
}

impl Builder {
    fn start(plans: Arc<[Plan]>) -> Result<Self, ChannelError> {
        let room = 2 * plans.len().max(1);
        let (orders, incoming) = RingBuffer::new(room);
        let (outgoing, built) = RingBuffer::new(room);
        let thread = thread::Builder::new()
            .name("signal-id-bench".to_owned())
            .spawn(move || run(&plans, incoming, outgoing))
            .map_err(|error| ChannelError::InvalidSettings(format!("Signal ID bench: {error}")))?
            .thread()
            .clone();
        Ok(Self {
            orders,
            built,
            thread,
        })
    }
}

fn run(plans: &[Plan], mut orders: Consumer<Order>, mut built: Producer<Built>) {
    loop {
        if built.is_abandoned() {
            return;
        }
        let Ok(order) = orders.pop() else {
            if orders.is_abandoned() {
                return;
            }
            thread::park_timeout(BUILDER_PARK);
            continue;
        };
        let mut done = Built {
            plan: order.plan,
            shape: order.shape,
            trial: plans
                .get(order.plan)
                .and_then(|plan| build(plan, &order.shape).ok()),
        };
        while let Err(PushError::Full(held)) = built.push(done) {
            if built.is_abandoned() {
                return;
            }
            done = held;
            thread::sleep(BUILDER_IDLE);
        }
    }
}

/// The settings `descriptor`'s trial tries side by side, or its defaults.
fn plans(descriptor: &ChannelDescriptor) -> Vec<Plan> {
    let Some(defaults) = descriptor.defaults.as_ref() else {
        return Vec::new();
    };
    let plan = |settings: ChannelSettings| Plan {
        type_id: descriptor.type_id.clone(),
        settings,
        input_rate_hz: descriptor.input_rate_hz,
    };
    let tried = descriptor
        .trial
        .as_ref()
        .map_or(&[][..], |trial| trial.settings.as_slice());
    if tried.is_empty() {
        return vec![plan(defaults.clone())];
    }
    tried
        .iter()
        .map(|params| {
            plan(ChannelSettings {
                params: params.clone(),
                ..defaults.clone()
            })
        })
        .collect()
}

fn build(plan: &Plan, shape: &Shape) -> Result<Trial, ChannelError> {
    let settings = ChannelSettings {
        frequency_hz: shape.frequency_hz,
        ..plan.settings.clone()
    };
    let mut front = ChannelFront::new(&settings.params, shape.rate, 0.0)?;
    front.hold(shape.window);
    let fed = shape.window as f64 * input_rate(&settings.params) / shape.rate;
    let ctx = ChannelCtx {
        input_rate: plan.input_rate_hz,
        largest_block: (fed.ceil() as usize).saturating_add(ROOM_SLACK),
    };
    let channel = create(ctx, &settings)?;
    Ok(Trial { front, channel })
}
