//! sdrmm in a terminal: tune a frequency, hear it, watch the band.

mod app;
mod log;
mod scope;
mod theme;
mod tuning;
mod view;

use std::{fs::File, path::PathBuf, sync::Mutex, time::Duration};

use clap::Parser;
use ratatui::crossterm::{
    event::{DisableMouseCapture, EnableMouseCapture},
    execute,
};
use sdrmm_receiver::{Radios, Receiver, modes, pick_device, start_engine};

/// How often the screen redraws at most.
const FRAME: Duration = Duration::from_millis(33);

#[derive(Parser)]
#[command(
    name = "sdrmm-tui",
    about = "Tune a frequency and listen, in a terminal"
)]
struct Args {
    /// Radio id, as --list prints it. The first real radio when unset.
    #[arg(long)]
    device: Option<String>,
    /// Synthetic radios instead of hardware.
    #[arg(long)]
    demo: bool,
    /// List radios and exit.
    #[arg(long)]
    list: bool,
    /// Frequency to start on: Hz, or with k, M or G.
    #[arg(long, default_value = "100M", value_parser = parse_hz)]
    frequency: f64,
    /// Decoder to start on, as its type id. The first voice mode when unset.
    #[arg(long)]
    mode: Option<String>,
    /// Volume to start at, 0 to 1.
    #[arg(long, default_value_t = app::START_VOLUME)]
    volume: f32,
    /// Write logs here; the screen has no room for them.
    #[arg(long)]
    log: Option<PathBuf>,
}

fn parse_hz(text: &str) -> Result<f64, String> {
    sdrmm_receiver::freq::parse(text).ok_or_else(|| format!("{text} is not a frequency"))
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    if let Some(path) = &args.log {
        tracing_subscriber::fmt()
            .with_writer(Mutex::new(File::create(path)?))
            .with_ansi(false)
            .init();
    }
    let engine = start_engine(if args.demo {
        Radios::Demo
    } else {
        Radios::Hardware
    });
    if args.list {
        for device in engine.probe_devices() {
            println!("{}  {}", device.id(), device.label);
        }
        return Ok(());
    }
    let device = pick_device(&engine, args.device.as_deref())?;
    let mode = match args.mode {
        Some(mode) => mode,
        None => modes::first()
            .map(|mode| mode.type_id)
            .ok_or(sdrmm_receiver::Error::NoModes)?,
    };
    let receiver = Receiver::open(&engine, &device, args.frequency, &mode, args.volume)?;
    run(receiver)
}

fn run(receiver: Receiver) -> anyhow::Result<()> {
    let mut app = app::App::new(receiver)?;
    let mut terminal = ratatui::init();
    execute!(std::io::stdout(), EnableMouseCapture)?;
    let result = app.run(&mut terminal, FRAME);
    execute!(std::io::stdout(), DisableMouseCapture)?;
    ratatui::restore();
    result
}
