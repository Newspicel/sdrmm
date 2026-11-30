use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use sdrmm_dsp::{DbWindowSmoother, SpanFloor, adaptive_db_window, decimate_signal, quantize_db};
use sdrmm_engine::{Engine, OverlapClaim, SpectrumSnapshot};
use sdrmm_wire::{
    AudioRoute, ChannelAddr, SPECTRUM_SIGNAL_MARGIN_DB, ServerEvent, SpectrumFrame, StreamKind,
    StreamParams,
};
use tokio::sync::broadcast;

use super::{FrameThrottle, MAX_BINS, MAX_FPS, MIN_BINS, Outbox, SpectrumLane, newest, text_event};
use crate::supervise::{self, Owned};

const LINES_HELD: usize = 4;

/// What a reduction reads: a radio lane's spectrum, or a spectrum derived from a channel's
/// baseband or an audio route.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Source {
    Lane { device_set: u32, stream: u32 },
    Baseband(ChannelAddr),
    Audio(AudioRoute),
}

/// One spectrum as clients see it: its source, cut to a size and a rate inside the served range.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Reduction {
    source: Source,
    bins: usize,
    fps: u16,
}

impl Reduction {
    pub(super) fn new(source: Source, params: StreamParams) -> Self {
        Self {
            source,
            bins: usize::from(params.bins).clamp(MIN_BINS, MAX_BINS),
            fps: params.fps.clamp(1, MAX_FPS),
        }
    }

    pub(super) const fn bins(&self) -> usize {
        self.bins
    }

    pub(super) const fn fps(&self) -> u16 {
        self.fps
    }
}

/// One reduced spectrum row, made once and sent to every client of its reduction.
pub(super) struct Line {
    pub(super) seq: u32,
    pub(super) timestamp: u64,
    pub(super) center_hz: f64,
    pub(super) span_hz: f32,
    pub(super) db_min: f32,
    pub(super) db_max: f32,
    pub(super) floor_db: f32,
    pub(super) bins: Vec<u8>,
    pub(super) skipped: u64,
}

type Running = HashMap<Reduction, broadcast::WeakSender<Arc<Line>>>;

/// Every reduction now being sent, so clients that ask for the same spectrum share one instead
/// of each reducing it again. The map holds no reduction alive: a reduction lives while its
/// [`Publisher`] does, and clients see it end when it goes.
#[derive(Default)]
pub(crate) struct SpectrumShare {
    running: Mutex<Running>,
}

impl SpectrumShare {
    fn running(&self) -> MutexGuard<'_, Running> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Listens to `reduction` when it already runs.
    pub(super) fn listen(&self, reduction: &Reduction) -> Option<broadcast::Receiver<Arc<Line>>> {
        Self::listen_in(&self.running(), reduction)
    }

    fn listen_in(
        running: &Running,
        reduction: &Reduction,
    ) -> Option<broadcast::Receiver<Arc<Line>>> {
        running
            .get(reduction)
            .and_then(broadcast::WeakSender::upgrade)
            .map(|lines| lines.subscribe())
    }

    /// Listens to `reduction`, handing its [`Publisher`] to `start` when nobody runs it yet.
    /// A `start` that fails drops the publisher, which forgets the reduction again.
    pub(super) fn join<E>(
        self: &Arc<Self>,
        reduction: Reduction,
        start: impl FnOnce(Publisher) -> Result<(), E>,
    ) -> Result<broadcast::Receiver<Arc<Line>>, E> {
        let (publisher, receiver) = {
            let mut running = self.running();
            if let Some(receiver) = Self::listen_in(&running, &reduction) {
                return Ok(receiver);
            }
            let (lines, receiver) = broadcast::channel(LINES_HELD);
            running.insert(reduction.clone(), lines.downgrade());
            let publisher = Publisher {
                share: self.clone(),
                reduction,
                outlet: Outlet(lines),
            };
            (publisher, receiver)
        };
        start(publisher)?;
        Ok(receiver)
    }

    /// Forgets `reduction` when nobody listens to `lines`. A client that joins takes the same
    /// lock, so it either counts here or finds the reduction gone and starts its own.
    fn unheard(&self, reduction: &Reduction, lines: &broadcast::Sender<Arc<Line>>) -> bool {
        let mut running = self.running();
        if lines.receiver_count() > 0 {
            return false;
        }
        Self::forget_in(&mut running, reduction, lines);
        true
    }

    fn forget_in(
        running: &mut Running,
        reduction: &Reduction,
        lines: &broadcast::Sender<Arc<Line>>,
    ) {
        let ours_or_gone = running
            .get(reduction)
            .is_some_and(|known| known.upgrade().is_none_or(|live| live.same_channel(lines)));
        if ours_or_gone {
            running.remove(reduction);
        }
    }

    #[cfg(test)]
    pub(super) fn reductions(&self) -> usize {
        self.running().len()
    }
}

/// Sends a reduction's lines to whoever listens.
#[derive(Clone)]
pub(super) struct Outlet(broadcast::Sender<Arc<Line>>);

impl Outlet {
    pub(super) fn send(&self, line: Line) {
        let _ = self.0.send(Arc::new(line));
    }
}

/// The one owner of a running reduction. Dropping it forgets the reduction, so a reduction
/// that ends for any reason, a panic among them, is never found by the next client.
pub(super) struct Publisher {
    share: Arc<SpectrumShare>,
    reduction: Reduction,
    outlet: Outlet,
}

impl Publisher {
    pub(super) const fn reduction(&self) -> &Reduction {
        &self.reduction
    }

    pub(super) fn outlet(&self) -> Outlet {
        self.outlet.clone()
    }

    pub(super) fn send(&self, line: Line) {
        self.outlet.send(line);
    }

    /// Resolves once the last client left and the reduction is forgotten.
    pub(super) async fn abandoned(&self) {
        loop {
            self.outlet.0.closed().await;
            if self.share.unheard(&self.reduction, &self.outlet.0) {
                return;
            }
        }
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        SpectrumShare::forget_in(&mut self.share.running(), &self.reduction, &self.outlet.0);
    }
}

struct Reducer {
    decimated: Vec<f32>,
    quantized: Vec<u8>,
    window: Vec<f32>,
    smoother: DbWindowSmoother,
    span_floor: SpanFloor,
    throttle: FrameThrottle,
    skipped: u64,
}

impl Reducer {
    fn new(reduction: &Reduction) -> Self {
        Self {
            decimated: vec![0.0; reduction.bins],
            quantized: vec![0; reduction.bins],
            window: Vec::with_capacity(reduction.bins),
            smoother: DbWindowSmoother::default(),
            span_floor: SpanFloor::default(),
            throttle: FrameThrottle::new(reduction.fps),
            skipped: 0,
        }
    }

    fn line(&mut self, snapshot: &SpectrumSnapshot) -> Option<Line> {
        if !self.throttle.admit(snapshot.timestamp, snapshot.span_hz) {
            return None;
        }
        let floor_db = self
            .span_floor
            .read(&snapshot.db)
            .unwrap_or(f32::NEG_INFINITY);
        decimate_signal(
            &snapshot.db,
            floor_db + SPECTRUM_SIGNAL_MARGIN_DB,
            &mut self.decimated,
        );
        let (db_min, db_max) = self
            .smoother
            .follow(adaptive_db_window(&self.decimated, &mut self.window));
        quantize_db(&self.decimated, db_min, db_max, &mut self.quantized);
        Some(Line {
            seq: snapshot.seq,
            timestamp: snapshot.timestamp,
            center_hz: snapshot.center_hz,
            span_hz: snapshot.span_hz,
            db_min,
            db_max,
            floor_db,
            bins: self.quantized.clone(),
            skipped: std::mem::take(&mut self.skipped),
        })
    }
}

async fn reduce(
    publisher: Publisher,
    lane: (u32, u32),
    mut snapshots: broadcast::Receiver<SpectrumSnapshot>,
    engine: Arc<Engine>,
) {
    let mut reducer = Reducer::new(publisher.reduction());
    loop {
        let received = tokio::select! {
            () = publisher.abandoned() => return,
            received = snapshots.recv() => received,
        };
        match received {
            Ok(mut snapshot) => {
                reducer.skipped += newest(&mut snapshots, &mut snapshot);
                if let Some(line) = reducer.line(&snapshot) {
                    publisher.send(line);
                }
            }
            Err(broadcast::error::RecvError::Lagged(count)) => reducer.skipped += count,
            Err(broadcast::error::RecvError::Closed) => {
                let (again, (device_set, stream)) = (engine.clone(), lane);
                let resubscribed = tokio::task::spawn_blocking(move || {
                    again.subscribe_spectrum(device_set, stream)
                })
                .await;
                let Ok(Ok(fresh)) = resubscribed else {
                    return;
                };
                snapshots = fresh;
            }
        }
    }
}

pub(super) fn spawn_spectrum(
    lane: SpectrumLane,
    params: StreamParams,
    snapshots: broadcast::Receiver<SpectrumSnapshot>,
    claim: OverlapClaim,
    out_tx: Outbox,
    engine: Arc<Engine>,
    share: &Arc<SpectrumShare>,
) -> Owned<()> {
    let source = Source::Lane {
        device_set: lane.device_set,
        stream: lane.stream,
    };
    let joined = share.join(Reduction::new(source, params), |publisher| {
        let work = reduce(publisher, (lane.device_set, lane.stream), snapshots, engine);
        supervise::detach("spectrum reduction", work);
        Ok::<(), std::convert::Infallible>(())
    });
    let lines = match joined {
        Ok(lines) => lines,
        Err(never) => match never {},
    };
    forward(lane.stream_id, lines, out_tx, claim)
}

/// Sends every line of a reduction to one client as stream `stream_id`, holding `held` while
/// it runs. The client hears the stream stop when the reduction ends.
pub(super) fn forward(
    stream_id: u16,
    mut lines: broadcast::Receiver<Arc<Line>>,
    out_tx: Outbox,
    held: impl Send + 'static,
) -> Owned<()> {
    supervise::spawn("spectrum stream", async move {
        let _held = held;
        loop {
            match lines.recv().await {
                Ok(line) => {
                    if line.skipped > 0 {
                        out_tx.dropped(line.skipped);
                    }
                    let frame = SpectrumFrame {
                        stream_id,
                        seq: line.seq,
                        timestamp: line.timestamp,
                        center_hz: line.center_hz,
                        span_hz: line.span_hz,
                        db_min: line.db_min,
                        db_max: line.db_max,
                        floor_db: line.floor_db,
                        bins: &line.bins,
                    }
                    .encode();
                    if out_tx.send_frame(frame).is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(count)) => out_tx.dropped(count),
                Err(broadcast::error::RecvError::Closed) => {
                    let stopped = ServerEvent::StreamStopped {
                        stream_id,
                        kind: StreamKind::Spectrum,
                    };
                    let _ = out_tx.send(text_event(&stopped));
                    break;
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(fps: u16, bins: u16) -> Reduction {
        let params = StreamParams {
            fps,
            bins,
            ..StreamParams::default()
        };
        Reduction::new(
            Source::Lane {
                device_set: 0,
                stream: 0,
            },
            params,
        )
    }

    #[test]
    fn limits_hold_the_client_inside_the_served_range() {
        let low = asked(0, 0);
        assert_eq!((low.fps(), low.bins()), (1, MIN_BINS));
        let high = asked(240, 9000);
        assert_eq!((high.fps(), high.bins()), (MAX_FPS, MAX_BINS));
    }

    fn line() -> Line {
        Line {
            seq: 0,
            timestamp: 0,
            center_hz: 0.0,
            span_hz: 1.0,
            db_min: 0.0,
            db_max: 1.0,
            floor_db: 0.0,
            bins: Vec::new(),
            skipped: 0,
        }
    }

    #[test]
    fn a_reduction_that_ends_is_forgotten_and_its_clients_hear_it_close() {
        let share = Arc::new(SpectrumShare::default());
        let mut kept = None;
        let mut lines = share
            .join(asked(30, 64), |publisher| {
                kept = Some(publisher);
                Ok::<(), ()>(())
            })
            .expect("joins");
        assert_eq!(share.reductions(), 1);
        drop(kept);
        assert_eq!(share.reductions(), 0);
        assert!(matches!(
            lines.try_recv(),
            Err(broadcast::error::TryRecvError::Closed)
        ));
    }

    #[test]
    fn a_reduction_that_fails_to_start_leaves_nothing_behind() {
        let share = Arc::new(SpectrumShare::default());
        let refused = share.join(asked(30, 64), |_publisher| Err("no thread"));
        assert!(refused.is_err());
        assert_eq!(share.reductions(), 0);
    }

    #[test]
    fn a_second_client_joins_the_running_reduction() {
        let share = Arc::new(SpectrumShare::default());
        let mut kept = None;
        let _first = share.join(asked(30, 64), |publisher| {
            kept = Some(publisher);
            Ok::<(), ()>(())
        });
        let mut second = share
            .join(asked(30, 64), |_publisher| Err(()))
            .expect("joins without starting");
        let publisher = kept.expect("started once");
        publisher.send(line());
        assert!(second.try_recv().is_ok());
    }
}
