use std::path::Path;

use anyhow::Result;
use clap::{Args, Subcommand};

mod apps;
mod decoders;
mod dsp;
mod report;

#[derive(Subcommand)]
pub enum Compare {
    /// Benchmarks DSP kernels
    Dsp(Scope),
    /// Benchmarks decoders on shared signals
    Decoders(decoders::Scope),
    /// Measures CPU and memory of whole apps
    Apps(apps::Apps),
}

#[derive(Args)]
pub struct Scope {
    /// Measures `SDRmm` only and keeps the other tools' published results
    #[arg(long)]
    pub ours: bool,
}

pub fn run(root: &Path, suite: &Compare) -> Result<()> {
    match suite {
        Compare::Dsp(scope) => dsp::run(root, scope.ours),
        Compare::Decoders(scope) => decoders::run(root, scope),
        Compare::Apps(args) => apps::run(root, args),
    }
}
