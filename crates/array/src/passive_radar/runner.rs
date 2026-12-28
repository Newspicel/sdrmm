//! The passive radar's own threads: CPI assembly, the CAF crew and an accelerator when the
//! host offers one faster than the CPU.

mod accelerated;
mod crew;
mod publish;
#[cfg(test)]
mod tests;
mod worker;

use std::{num::NonZeroUsize, sync::Arc, time::Instant};

use num_complex::Complex;
use sdrmm_decoder::ChannelError;
use sdrmm_dsp::math::rng::Rng;

use super::{
    CafBackend, CpiJob, CpuCaf, CubeOut, PlanChange, RadarPlan as StagePlan, change, plan_for,
};
use crate::{ArrayCtx, Built, DedicatedPlan, GpuUse, Params, Prepared, RunnerHost};

pub use worker::RadarWorker;
use worker::Shared;

const MAX_CREW: usize = 3;
const RESERVED_CORES: usize = 2;
/// The share of the time between two CPIs one core may spend on the CAF before a crew helps.
const CREW_ABOVE: f64 = 0.1;
/// The share from which an accelerator is worth its memory and its wakeups.
const ACCELERATOR_ABOVE: f64 = 0.4;
const TRIALS: usize = 3;
const TRIAL_SEED: u64 = 0x5241_4441_5221;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CafBackendKind {
    Cpu,
    Crew { threads: u32 },
    Gpu,
}

/// What a radar runner was built on: its stage plan and the backend its CAF runs on.
#[derive(Clone, Debug, PartialEq)]
pub struct RunnerPlan {
    pub stage: StagePlan,
    pub backend: CafBackendKind,
}

impl DedicatedPlan for RunnerPlan {
    fn prepare(
        &self,
        ctx: &ArrayCtx<'_>,
        params: &Params,
        gpu: GpuUse,
        host: &Arc<dyn RunnerHost>,
    ) -> Result<(Prepared, Arc<dyn DedicatedPlan>), ChannelError> {
        let (prepared, plan) = prepare(self, ctx, params, gpu, host)?;
        Ok((prepared, plan))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// The radar's runner, on threads and kernels `host` gives.
pub fn dedicated(
    ctx: &ArrayCtx<'_>,
    params: &Params,
    gpu: GpuUse,
    host: &Arc<dyn RunnerHost>,
) -> Result<Built, ChannelError> {
    let (worker, plan) = build(ctx, params, gpu, host)?;
    Ok((Box::new(worker), plan))
}

pub fn build(
    ctx: &ArrayCtx<'_>,
    params: &Params,
    gpu: GpuUse,
    host: &Arc<dyn RunnerHost>,
) -> Result<(RadarWorker, Arc<RunnerPlan>), ChannelError> {
    let stage = plan_for(ctx, params)?;
    let (worker, backend) = launch(&stage, ctx.max_block, gpu, host)?;
    Ok((worker, Arc::new(RunnerPlan { stage, backend })))
}

pub fn prepare(
    plan: &RunnerPlan,
    ctx: &ArrayCtx<'_>,
    params: &Params,
    gpu: GpuUse,
    host: &Arc<dyn RunnerHost>,
) -> Result<(Prepared, Arc<RunnerPlan>), ChannelError> {
    let stage = plan_for(ctx, params)?;
    let gpu_withdrawn = plan.backend == CafBackendKind::Gpu && gpu == GpuUse::Off;
    let kept = |stage: StagePlan| {
        Arc::new(RunnerPlan {
            stage,
            backend: plan.backend,
        })
    };
    match change(&plan.stage, &stage) {
        PlanChange::Same if !gpu_withdrawn => Ok((Prepared::Same, kept(stage))),
        PlanChange::Live if !gpu_withdrawn => {
            let live = stage.live();
            if !live.cfar.valid() {
                return Err(ChannelError::Refused("Guard out of range"));
            }
            if !live.tracker.valid() {
                return Err(ChannelError::Refused("Gate out of range"));
            }
            Ok((Prepared::Live(Box::new(live)), kept(stage)))
        }
        _ => {
            let (worker, backend) = launch(&stage, ctx.max_block, gpu, host)?;
            Ok((
                Prepared::Rebuild(Box::new(worker)),
                Arc::new(RunnerPlan { stage, backend }),
            ))
        }
    }
}

fn launch(
    stage: &StagePlan,
    block: usize,
    gpu: GpuUse,
    host: &Arc<dyn RunnerHost>,
) -> Result<(RadarWorker, CafBackendKind), ChannelError> {
    let shared = Arc::new(Shared {
        host: Some(Arc::clone(host)),
        ..Shared::default()
    });
    let (backend, kind) = select_backend(stage, gpu, &shared)?;
    let worker = RadarWorker::start(stage, backend, block, shared)?;
    Ok((worker, kind))
}

fn select_backend(
    stage: &StagePlan,
    gpu: GpuUse,
    shared: &Arc<Shared>,
) -> Result<(Box<dyn CafBackend>, CafBackendKind), ChannelError> {
    let lone = lone_share(stage)?;
    backend_for(lone, stage, gpu, shared)
}

fn backend_for(
    lone: f64,
    stage: &StagePlan,
    gpu: GpuUse,
    shared: &Arc<Shared>,
) -> Result<(Box<dyn CafBackend>, CafBackendKind), ChannelError> {
    if lone < CREW_ABOVE {
        tracing::info!(lone, "radar CAF runs on one thread");
        return Ok((Box::new(CpuCaf::new(stage)?), CafBackendKind::Cpu));
    }
    let (cpu, kind) = cpu_backend(stage, shared)?;
    if lone < ACCELERATOR_ABOVE || gpu != GpuUse::Auto || stage.params.gpu != GpuUse::Auto {
        tracing::info!(lone, ?kind, "radar CAF runs on the CPU");
        return Ok((cpu, kind));
    }
    Ok(match accelerated::offer(stage, cpu, shared) {
        accelerated::Offer::Accelerated(backend) => (backend, CafBackendKind::Gpu),
        accelerated::Offer::Cpu(cpu) => (cpu, kind),
    })
}

/// The share of the time between two CPIs one thread spends on the CAF, at its best.
fn lone_share(stage: &StagePlan) -> Result<f64, ChannelError> {
    let mut caf = CpuCaf::new(stage)?;
    let job = trial_job(stage);
    let mut out = CubeOut::new(&stage.shape);
    let mut best = f64::INFINITY;
    for _ in 0..TRIALS {
        let started = Instant::now();
        caf.run(&job, &mut out)
            .map_err(|_| ChannelError::Refused("CPI does not match the plan"))?;
        best = best.min(started.elapsed().as_secs_f64() / stage.hop_s());
        if best < CREW_ABOVE {
            break;
        }
    }
    Ok(best)
}

/// A CPI of noise, so a trial solves the clutter filter as a live CPI does.
fn trial_job(stage: &StagePlan) -> CpiJob {
    let mut job = CpiJob::new(stage.shape.lanes + 1, stage.shape.window());
    let mut rng = Rng::mixed(TRIAL_SEED);
    for sample in &mut job.samples {
        *sample = Complex::new(rng.uniform() as f32 - 0.5, rng.uniform() as f32 - 0.5);
    }
    job
}

fn cpu_backend(
    stage: &StagePlan,
    shared: &Arc<Shared>,
) -> Result<(Box<dyn CafBackend>, CafBackendKind), ChannelError> {
    let helpers = crew_helpers();
    if helpers > 0 {
        match crew::CrewCaf::new(stage, helpers, shared) {
            Ok(crew) => {
                let threads = crew.threads();
                return Ok((Box::new(crew), CafBackendKind::Crew { threads }));
            }
            Err(error) => {
                tracing::warn!(%error, "radar crew did not start, CAF runs on one thread");
            }
        }
    }
    Ok((Box::new(CpuCaf::new(stage)?), CafBackendKind::Cpu))
}

fn crew_helpers() -> usize {
    std::thread::available_parallelism()
        .map_or(1, NonZeroUsize::get)
        .saturating_sub(RESERVED_CORES)
        .min(MAX_CREW)
}
