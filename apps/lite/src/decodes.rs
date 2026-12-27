//! The thread that reads the decoder's output and hands the view what it shows: its lines, its
//! readouts, and its picture as a texture.

use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

use sdrmm_receiver::{Decodes, Entry, Picture};
use zgui::prelude::*;
use zgui::surface::{SurfaceEvent, SurfaceHandle, wgpu};

/// How often the decoder's output is read.
const POLL: Duration = Duration::from_millis(100);
/// Lines handed to the view, newest first.
const SHOWN: usize = 200;

/// What the decoder panel draws.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    /// Each line with a number that never repeats, newest first.
    pub entries: Vec<(u64, Entry)>,
    pub readouts: Vec<(String, String)>,
    pub lost: u64,
    pub total: u64,
    pub picture: Option<(usize, usize, String)>,
}

pub fn start(
    decodes: Decodes,
    cleared: mpsc::Receiver<()>,
    surface: &SurfaceHandle,
    output: RwSignal<Output>,
) -> std::io::Result<()> {
    let (events_tx, events) = mpsc::channel();
    surface.set_events(move |event| {
        if events_tx.send(event).is_err() {
            tracing::debug!("the decoder thread is gone");
        }
    });
    let surface = surface.clone();
    let ui = ui();
    std::thread::Builder::new()
        .name("lite-decodes".to_owned())
        .spawn(move || {
            let mut reader = Reader {
                decodes,
                cleared,
                events,
                surface,
                gpu: None,
                shown_serial: 0,
            };
            loop {
                std::thread::sleep(POLL);
                if let Some(next) = reader.step() {
                    ui.post(move || output.set(next));
                }
            }
        })
        .map(|_| ())
}

struct Reader {
    decodes: Decodes,
    cleared: mpsc::Receiver<()>,
    events: mpsc::Receiver<SurfaceEvent>,
    surface: SurfaceHandle,
    gpu: Option<zgui::surface::GpuShare>,
    shown_serial: u64,
}

impl Reader {
    fn step(&mut self) -> Option<Output> {
        let mut changed = self.surface_events();
        if self.cleared.try_iter().count() > 0 {
            self.decodes.journal.clear();
            self.shown_serial = 0;
            changed = true;
        }
        changed |= self.decodes.drain();
        self.upload();
        changed.then(|| self.output())
    }

    fn output(&self) -> Output {
        let journal = &self.decodes.journal;
        let first = journal.total - journal.entries.len() as u64;
        Output {
            entries: journal
                .entries
                .iter()
                .enumerate()
                .rev()
                .take(SHOWN)
                .map(|(at, entry)| (first + at as u64, entry.clone()))
                .collect(),
            readouts: journal.readouts(),
            lost: journal.lost,
            total: journal.total,
            picture: journal
                .picture
                .as_ref()
                .map(|picture| (picture.width, picture.height, picture.mode.clone())),
        }
    }

    fn surface_events(&mut self) -> bool {
        let mut attached = false;
        while let Ok(event) = self.events.try_recv() {
            match event {
                SurfaceEvent::Attached { gpu, .. } => {
                    self.gpu = Some(gpu);
                    self.shown_serial = 0;
                    attached = true;
                }
                SurfaceEvent::Detached => self.gpu = None,
                _ => {}
            }
        }
        attached
    }

    /// Hands a new or redrawn picture to the surface.
    fn upload(&mut self) {
        let (Some(gpu), Some(picture)) = (&self.gpu, &self.decodes.journal.picture) else {
            return;
        };
        if picture.serial == self.shown_serial {
            return;
        }
        self.shown_serial = picture.serial;
        self.surface.present(texture(gpu, picture));
    }
}

fn texture(gpu: &zgui::surface::GpuShare, picture: &Picture) -> Arc<wgpu::Texture> {
    let size = wgpu::Extent3d {
        width: picture.width as u32,
        height: picture.height as u32,
        depth_or_array_layers: 1,
    };
    let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("lite.picture"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    gpu.queue().write_texture(
        texture.as_image_copy(),
        &picture.rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size.width * 4),
            rows_per_image: None,
        },
        size,
    );
    Arc::new(texture)
}
