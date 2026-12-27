//! sdrmm lite: one window to tune a frequency and listen, drawn natively with zgui.

#![recursion_limit = "256"]

mod decodes;
mod knobs;
mod output;
mod plot;
mod radio;
mod scope;
mod tuning;
mod view;

use std::{cell::RefCell, fs::File, path::PathBuf, sync::Mutex};

use clap::Parser;
use sdrmm_receiver::{Radios, Receiver, modes, pick_device, start_engine};
use zgui::prelude::*;

use crate::view::LiteProps;

const START_VOLUME: f32 = 0.5;

#[derive(Parser)]
#[command(name = "sdrmm-lite", about = "Tune a frequency and listen")]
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
    #[arg(long, default_value_t = START_VOLUME)]
    volume: f32,
    /// Write logs here as well as to stderr.
    #[arg(long)]
    log: Option<PathBuf>,
}

fn parse_hz(text: &str) -> Result<f64, String> {
    sdrmm_receiver::freq::parse(text).ok_or_else(|| format!("{text} is not a frequency"))
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    init_logs(args.log.as_ref())?;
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
    let held = RefCell::new(Some(receiver));
    app()
        .with_application_id("com.sdrmm.Lite")
        .with_title("sdrmm lite")
        .with_size(1360.0, 860.0)
        .with_stylesheet(view::SHEET)
        .run(move || {
            let receiver = held.borrow_mut().take();
            view! { Lite(receiver = receiver) }
        })?;
    Ok(())
}

fn init_logs(path: Option<&PathBuf>) -> anyhow::Result<()> {
    let builder = tracing_subscriber::fmt().with_ansi(false);
    match path {
        Some(path) => builder.with_writer(Mutex::new(File::create(path)?)).init(),
        None => builder.with_writer(std::io::stderr).init(),
    }
    Ok(())
}
