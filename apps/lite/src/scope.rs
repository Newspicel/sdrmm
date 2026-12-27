use std::{
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use sdrmm_receiver::{
    SpectrumSnapshot,
    palette::Palette,
    trace::{self, History, Meter, PeakHold, Range, Waterfall},
};

use crate::radio::Tuning;
use tokio::sync::broadcast::{self, error::RecvError};
use zgui::prelude::*;
use zgui::surface::{SurfaceEvent, SurfaceHandle, wgpu};

/// Columns the spectrum and waterfall are reduced to; the screen scales them.
pub const COLUMNS: usize = 1024;
/// Waterfall rows kept.
const ROWS: usize = 400;
/// The most frames a second the spectrum trace is handed to the view.
const TRACE_EVERY: Duration = Duration::from_millis(33);
/// Textures in flight, so a write never lands on one being drawn.
const TEXTURES: usize = 3;
/// SNR readings the trace beside the meter keeps.
const SNR_KEPT: usize = 120;

/// One spectrum as the view draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub columns: Vec<f32>,
    pub held: Vec<f32>,
    pub center_hz: f64,
    pub span_hz: f64,
    pub floor: f32,
    pub ceiling: f32,
    pub noise: Option<f32>,
    pub level: Option<f32>,
    pub peak: Option<f32>,
    pub snr: Vec<f32>,
}

impl Frame {
    /// How far the channel's level stands above the band's noise.
    pub fn snr_db(&self) -> Option<f32> {
        Some(self.level? - self.noise?)
    }
}

/// Starts the thread that turns spectra into the trace the view draws and the waterfall
/// texture.
pub fn start(
    spectrum: broadcast::Receiver<SpectrumSnapshot>,
    tuning: mpsc::Receiver<Tuning>,
    surface: &SurfaceHandle,
    frame: RwSignal<Option<Frame>>,
) -> std::io::Result<()> {
    let (events_tx, events) = mpsc::channel();
    surface.set_events(move |event| {
        if events_tx.send(event).is_err() {
            tracing::debug!("the waterfall thread is gone");
        }
    });
    let surface = surface.clone();
    let ui = ui();
    std::thread::Builder::new()
        .name("lite-scope".to_owned())
        .spawn(move || {
            let mut scope = Scope::new(surface, events, tuning);
            scope.run(spectrum, |next| ui.post(move || frame.set(Some(next))));
        })
        .map(|_| ())
}

struct Gpu {
    share: zgui::surface::GpuShare,
    textures: Vec<Arc<wgpu::Texture>>,
    next: usize,
}

struct Scope {
    surface: SurfaceHandle,
    events: mpsc::Receiver<SurfaceEvent>,
    gpu: Option<Gpu>,
    visible: bool,
    columns: Vec<f32>,
    range: Range,
    palette: Palette,
    waterfall: Waterfall,
    traced: Instant,
    tuning_rx: mpsc::Receiver<Tuning>,
    tuning: Option<Tuning>,
    meter: Meter,
    hold: PeakHold,
    snr: History,
    taken: Option<Instant>,
}

impl Scope {
    fn new(
        surface: SurfaceHandle,
        events: mpsc::Receiver<SurfaceEvent>,
        tuning_rx: mpsc::Receiver<Tuning>,
    ) -> Self {
        Self {
            surface,
            events,
            gpu: None,
            visible: true,
            columns: vec![f32::NAN; COLUMNS],
            range: Range::default(),
            palette: Palette::default(),
            waterfall: Waterfall::new(COLUMNS, ROWS),
            traced: Instant::now(),
            tuning_rx,
            tuning: None,
            meter: Meter::default(),
            hold: PeakHold::default(),
            snr: History::new(SNR_KEPT),
            taken: None,
        }
    }

    fn run(&mut self, mut spectrum: broadcast::Receiver<SpectrumSnapshot>, trace: impl Fn(Frame)) {
        loop {
            match spectrum.blocking_recv() {
                Ok(snapshot) => self.take(&snapshot, &trace),
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            }
        }
    }

    fn take(&mut self, snapshot: &SpectrumSnapshot, trace: &impl Fn(Frame)) {
        self.surface_events();
        while let Ok(tuning) = self.tuning_rx.try_recv() {
            self.tuning = Some(tuning);
        }
        let now = Instant::now();
        let dt = self.taken.map_or(0.0, |last| (now - last).as_secs_f32());
        self.taken = Some(now);
        trace::columns(&snapshot.db, &mut self.columns);
        self.range.follow(&self.columns);
        self.hold.update(&self.columns, dt);
        self.waterfall
            .push(&self.columns, &self.palette, self.range);
        let noise = trace::noise_floor(&snapshot.db);
        self.meter.update(self.level(snapshot), dt);
        if let (Some(level), Some(noise)) = (self.meter.level(), noise) {
            self.snr.push(level - noise);
        }
        if self.visible {
            self.present();
        }
        if self.traced.elapsed() >= TRACE_EVERY {
            self.traced = now;
            trace(Frame {
                columns: self.columns.clone(),
                held: self.hold.held().to_vec(),
                center_hz: snapshot.center_hz,
                span_hz: f64::from(snapshot.span_hz),
                floor: self.range.floor,
                ceiling: self.range.ceiling,
                noise,
                level: self.meter.level(),
                peak: self.meter.peak(),
                snr: self.snr.iter().collect(),
            });
        }
    }

    /// The strongest bin inside the channel's band.
    fn level(&self, snapshot: &SpectrumSnapshot) -> Option<f32> {
        let Tuning { hz, band } = self.tuning?;
        let (low, high) = band?;
        trace::peak_between(
            &snapshot.db,
            snapshot.center_hz,
            f64::from(snapshot.span_hz),
            hz + low,
            hz + high,
        )
    }

    fn surface_events(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                SurfaceEvent::Attached { gpu, .. } => self.gpu = Some(Gpu::new(gpu)),
                SurfaceEvent::Visible(now) => self.visible = now,
                SurfaceEvent::Detached => self.gpu = None,
                _ => {}
            }
        }
    }

    /// Writes the ring newest row first into the next texture and shows it.
    fn present(&mut self) {
        let Some(gpu) = &mut self.gpu else {
            return;
        };
        let texture = Arc::clone(&gpu.textures[gpu.next]);
        gpu.next = (gpu.next + 1) % gpu.textures.len();
        let mut row = 0;
        for run in self.waterfall.runs() {
            let rows = (run.len() / (COLUMNS * 4)) as u32;
            if rows == 0 {
                continue;
            }
            gpu.share.queue().write_texture(
                wgpu::TexelCopyTextureInfo {
                    origin: wgpu::Origin3d { x: 0, y: row, z: 0 },
                    ..texture.as_image_copy()
                },
                run,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(COLUMNS as u32 * 4),
                    rows_per_image: None,
                },
                wgpu::Extent3d {
                    height: rows,
                    ..extent()
                },
            );
            row += rows;
        }
        self.surface.present(texture);
    }
}

impl Gpu {
    fn new(share: zgui::surface::GpuShare) -> Self {
        let textures = (0..TEXTURES)
            .map(|_| {
                Arc::new(share.device().create_texture(&wgpu::TextureDescriptor {
                    label: Some("lite.waterfall"),
                    size: extent(),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                }))
            })
            .collect();
        Self {
            share,
            textures,
            next: 0,
        }
    }
}

const fn extent() -> wgpu::Extent3d {
    wgpu::Extent3d {
        width: COLUMNS as u32,
        height: ROWS as u32,
        depth_or_array_layers: 1,
    }
}
