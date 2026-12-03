//! A transport stream's chosen program played: its tables followed, its first sound and
//! picture streams handed to [`Media`], its programs listed as broadcast services.

use sdrmm_decoder::{
    ChannelError, ChannelOutputs,
    broadcast::{BroadcastService, BroadcastServiceKind, BroadcastStatus},
};
use sdrmm_modem::{
    dvb::PACKET,
    mpegts::{PesUnit, Program, StreamKind, TsDemux},
};

use crate::{Codec, Media};

/// PES units one packet completes at most: the one its start ends and one it holds whole.
const UNITS_A_PACKET: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Selection {
    program: u16,
    audio: Option<(u16, StreamKind)>,
    video: Option<(u16, StreamKind)>,
}

impl Selection {
    fn of(program: &Program) -> Self {
        let first = |wanted: fn(StreamKind) -> bool| {
            program
                .streams
                .iter()
                .find(|stream| wanted(stream.kind))
                .map(|stream| (stream.pid, stream.kind))
        };
        Self {
            program: program.number,
            audio: first(StreamKind::is_audio),
            video: first(StreamKind::is_video),
        }
    }
}

pub struct ProgramPlayer {
    demux: TsDemux,
    media: Media,
    selection: Option<Selection>,
    units: Vec<PesUnit>,
    pub audio_units: u64,
    pub video_units: u64,
}

impl ProgramPlayer {
    /// A player that paces its frames by the samples the channel reads.
    pub fn new(program: Option<u16>) -> Result<Self, ChannelError> {
        let mut demux = TsDemux::holding();
        demux.select(program);
        let mut media = Media::new()?;
        media.enable_clock();
        Ok(Self {
            demux,
            media,
            selection: None,
            units: Vec::with_capacity(UNITS_A_PACKET),
            audio_units: 0,
            video_units: 0,
        })
    }

    #[must_use]
    pub const fn demux(&self) -> &TsDemux {
        &self.demux
    }

    #[must_use]
    pub const fn media(&self) -> &Media {
        &self.media
    }

    /// Whether a program is chosen and its streams go to the player.
    #[must_use]
    pub const fn playing(&self) -> bool {
        self.selection.is_some()
    }

    pub fn select(&mut self, program: Option<u16>) {
        self.demux.select(program);
    }

    /// Forgets the stream and what it played, as for a new multiplex.
    pub fn reset(&mut self) {
        self.demux.recycle(&mut self.units);
        self.demux.reset();
        self.media.reset();
        self.selection = None;
        self.audio_units = 0;
        self.video_units = 0;
    }

    /// Moves the playout clock on by `samples` read at `rate`.
    pub fn advance(&mut self, samples: usize, rate: f64) {
        self.media.advance(samples, rate);
    }

    /// Demultiplexes `packets`, each unit a packet completes going to the player at once and
    /// its buffer straight back, so a block lends no more buffers than one packet fills.
    pub fn push(&mut self, packets: &[[u8; PACKET]]) {
        let mut units = std::mem::take(&mut self.units);
        for packet in packets {
            self.demux.push(packet, &mut units);
            if !units.is_empty() {
                self.feed(&units);
                self.demux.recycle(&mut units);
            }
        }
        self.units = units;
    }

    /// Hands out the sound and pictures due.
    pub fn drain(&mut self, out: &mut ChannelOutputs) {
        self.media.drain(out);
    }

    fn feed(&mut self, units: &[PesUnit]) {
        let selection = self.demux.program().map(Selection::of);
        if selection != self.selection {
            self.media.reset();
            self.selection = selection;
        }
        let Some(selection) = self.selection else {
            return;
        };
        for unit in units {
            for (stream, count) in [
                (selection.audio, &mut self.audio_units),
                (selection.video, &mut self.video_units),
            ] {
                if let Some((pid, kind)) = stream
                    && unit.pid == pid
                {
                    *count += 1;
                    if let Some(codec) = Codec::of_stream(kind) {
                        self.media
                            .push_at(&codec, &unit.payload, unit.pts, unit.dts);
                    }
                }
            }
        }
    }

    /// Every program the tables list, the chosen one marked.
    #[must_use]
    pub fn services(&self) -> Vec<BroadcastService> {
        let chosen = self.demux.program().map(|program| program.number);
        self.demux
            .programs()
            .map(|program| BroadcastService {
                id: u32::from(program.number),
                label: program
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("Program {}", program.number)),
                kind: service_kind(program),
                bitrate_kbps: None,
                language: program
                    .streams
                    .iter()
                    .find_map(|stream| stream.language.clone()),
                selected: chosen == Some(program.number),
            })
            .collect()
    }

    /// Fills in what `status` says of the program and its playout.
    pub fn describe(&self, status: &mut BroadcastStatus) {
        let program = self.demux.program();
        status.service_id = program.map(|program| u32::from(program.number));
        status.label = program.and_then(|program| program.name.clone());
        status.ensemble_label = program.and_then(|program| program.provider.clone());
        status.audio_frames_ok = self.media.audio_frames;
        status.audio_frames_bad = self.media.audio_errors;
        status.audio_error.clone_from(&self.media.audio_error);
        status.video_frames_ok = self.media.video_frames;
        status.video_frames_bad = self.media.video_errors;
        status.video_error.clone_from(&self.media.video_error);
        status.services = self.services();
    }
}

fn service_kind(program: &Program) -> BroadcastServiceKind {
    if program.streams.iter().any(|stream| stream.kind.is_video()) {
        BroadcastServiceKind::Video
    } else if program.streams.iter().any(|stream| stream.kind.is_audio()) {
        BroadcastServiceKind::Audio
    } else {
        BroadcastServiceKind::Data
    }
}
