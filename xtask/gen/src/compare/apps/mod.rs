use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, ValueEnum};

use super::report::{self, Suite};

mod accessibility;
mod desktop;
mod disclaim;
mod feeder;
mod footprint;
mod gqrx;
mod merge;
mod responsible;
mod running;
mod sample;
mod sdrmm;
mod sdrpp;
mod signal;
mod workspace;

use feeder::Feeder;
use merge::Measurement;
use running::Running;
use sample::Usage;
use signal::Signal;

const RECEIVERS: [usize; 3] = [1, 4, 16];
const MAX_LAG: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Program {
    Sdrmm,
    SdrmmApp,
    Sdrpp,
    Gqrx,
}

#[derive(Args)]
pub struct Apps {
    #[arg(long, value_enum, value_delimiter = ',', default_values_t = [Program::Sdrmm, Program::SdrmmApp, Program::Sdrpp, Program::Gqrx])]
    programs: Vec<Program>,
    #[arg(long, default_value_t = 10)]
    warmup: u64,
    #[arg(long, default_value_t = 30)]
    window: u64,
    #[arg(long, default_value_t = 3)]
    runs: usize,
    #[arg(long, value_delimiter = ',', requires_all = ["tool", "version", "case"])]
    pid: Vec<u32>,
    #[arg(long, requires = "pid")]
    tool: Option<String>,
    #[arg(long, requires = "pid")]
    version: Option<String>,
    #[arg(long, requires = "pid", value_parser = parse_case)]
    case: Option<usize>,
}

#[derive(Clone, Copy)]
struct Timing {
    warmup: Duration,
    window: Duration,
}

pub fn run(root: &Path, args: &Apps) -> Result<()> {
    let timing = Timing {
        warmup: Duration::from_secs(args.warmup),
        window: Duration::from_secs(args.window),
    };
    let old = published(&root.join("site/src/data/bench/apps.json"))?;
    let measured = if args.pid.is_empty() {
        launched(root, &args.programs, timing, args.runs)?
    } else {
        vec![attached(&args.pid, args, timing)?]
    };
    let suite = merge::merge(old, report::machine()?, &measured);
    report::write(root, "apps", &suite)
}

/// The published results, or none before the first run. A file that does not parse is an
/// error: starting fresh would drop the numbers of tools that are not installed here.
fn published(path: &Path) -> Result<Option<Suite>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).with_context(|| format!("read {}", path.display())),
    };
    serde_json::from_str(&text)
        .map(Some)
        .with_context(|| format!("parse {}", path.display()))
}

fn attached(pids: &[u32], args: &Apps, timing: Timing) -> Result<Measurement> {
    let (Some(tool), Some(version), Some(receivers)) = (&args.tool, &args.version, args.case)
    else {
        bail!("--pid needs --tool, --version and --case");
    };
    println!(
        "sampling {tool} (pid {pids:?}), {}",
        merge::case_id(receivers)
    );
    sample::settle(pids, timing.warmup)?;
    Ok(Measurement {
        tool: tool.clone(),
        version: version.clone(),
        receivers,
        usage: sample::measure(pids, timing.window)?,
    })
}

fn launched(
    root: &Path,
    programs: &[Program],
    timing: Timing,
    runs: usize,
) -> Result<Vec<Measurement>> {
    let signal = signal::prepare(root)?;
    let work = root.join("target/compare/apps/work");
    let mut measured = Vec::new();
    for &program in programs {
        let (tool, version, app) = prepare(root, program)?;
        for receivers in cases(program) {
            println!("{tool} {version}: {}", merge::case_id(receivers));
            let repeated = (0..runs)
                .map(|_| {
                    std::fs::remove_dir_all(&work).ok();
                    std::fs::create_dir_all(&work)
                        .with_context(|| format!("create {}", work.display()))?;
                    let usage = session(root, program, app.as_deref(), &signal, receivers, &work)?
                        .measure(timing)?;
                    println!(
                        "  {:.1} % core, {:.1} MiB",
                        usage.cpu_percent, usage.peak_memory_mib
                    );
                    Ok(usage)
                })
                .collect::<Result<Vec<_>>>()
                .and_then(|usages| sample::median(&usages));
            match repeated {
                Ok(usage) => measured.push(Measurement {
                    tool: tool.to_owned(),
                    version: version.clone(),
                    receivers,
                    usage,
                }),
                Err(err) => println!("  not recorded: {err:#}"),
            }
        }
    }
    Ok(measured)
}

struct Session {
    feeder: Option<Feeder>,
    running: Vec<Running>,
}

impl Session {
    fn measure(mut self, timing: Timing) -> Result<Usage> {
        let pids: Vec<u32> = self.running.iter().map(Running::pid).collect();
        sample::settle(&pids, timing.warmup)?;
        if let Some(feeder) = &self.feeder {
            feeder.reset_lag();
        }
        let usage = sample::measure(&pids, timing.window)?;
        for running in &mut self.running {
            running.alive()?;
        }
        if let Some(feeder) = &self.feeder {
            ensure!(!feeder.failed(), "stopped reading the IQ feed");
            let lag = feeder.worst_lag();
            ensure!(
                lag <= MAX_LAG,
                "fell {} ms behind real time",
                lag.as_millis()
            );
        }
        Ok(usage)
    }
}

fn session(
    root: &Path,
    program: Program,
    app: Option<&Path>,
    signal: &Signal,
    receivers: usize,
    work: &Path,
) -> Result<Session> {
    match program {
        Program::Sdrmm => Ok(Session {
            running: vec![sdrmm::launch(root, signal, receivers, work)?],
            feeder: None,
        }),
        Program::SdrmmApp => Ok(Session {
            running: vec![desktop::launch(
                app.context("the desktop app was not built")?,
                signal,
                receivers,
                work,
            )?],
            feeder: None,
        }),
        Program::Sdrpp => {
            let feeder = Feeder::start(&signal.raw, signal::RATE)?;
            Ok(Session {
                running: vec![sdrpp::launch(root, &feeder, receivers, work)?],
                feeder: Some(feeder),
            })
        }
        Program::Gqrx => Ok(Session {
            running: vec![gqrx::launch(signal, receivers, work)?],
            feeder: None,
        }),
    }
}

/// The tool's name, its version and, for the desktop app, the staged executable to start.
fn prepare(root: &Path, program: Program) -> Result<(&'static str, String, Option<PathBuf>)> {
    match program {
        Program::Sdrmm => {
            sdrmm::build(root)?;
            Ok((sdrmm::HEADLESS, report::version(root)?, None))
        }
        Program::SdrmmApp => {
            let app = desktop::build(root)?;
            Ok((desktop::TOOL, report::version(root)?, Some(app)))
        }
        Program::Sdrpp => {
            sdrpp::install(root)?;
            Ok((sdrpp::TOOL, sdrpp::version(root)?, None))
        }
        Program::Gqrx => {
            gqrx::install()?;
            Ok((gqrx::TOOL, gqrx::version()?, None))
        }
    }
}

fn cases(program: Program) -> Vec<usize> {
    match program {
        Program::Gqrx => vec![1],
        Program::Sdrmm | Program::SdrmmApp | Program::Sdrpp => RECEIVERS.to_vec(),
    }
}

fn parse_case(text: &str) -> Result<usize, String> {
    RECEIVERS
        .into_iter()
        .find(|&receivers| merge::case_id(receivers) == text)
        .ok_or_else(|| {
            let known: Vec<String> = RECEIVERS.into_iter().map(merge::case_id).collect();
            format!("unknown case `{text}`, known: {}", known.join(", "))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_case_is_named_by_its_receiver_count() {
        assert_eq!(parse_case("nfm-4"), Ok(4));
        assert!(parse_case("nfm-3").is_err());
    }

    #[test]
    fn unreadable_published_results_are_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("apps.json");
        assert!(published(&path).expect("missing is fine").is_none());
        std::fs::write(&path, "{").expect("write");
        assert!(published(&path).is_err());
    }

    #[test]
    fn gqrx_only_runs_the_single_receiver_case() {
        assert_eq!(cases(Program::Gqrx), [1]);
        assert_eq!(cases(Program::Sdrpp), RECEIVERS);
    }
}
