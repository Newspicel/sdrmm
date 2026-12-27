use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, mpsc},
};

use sdrmm_device::{Latency, Supervised, lock};

use sdrmm_wire::{
    DeviceSetStatus, Direction, ServerEvent, StateScope, TransmitArrayParams, TransmitPhase,
    TransmitSettings, TransmitStatus, UplinkSteer,
};

use crate::{
    DeviceSetState, Engine, EngineError, Inner, center_of, encoders::EncodedBand, planning::Span,
    reattach::SWEEPING, runtime::DspCommand, sample_rate_of,
};

mod arming;
mod beam;
mod worker;

pub(crate) use arming::Armings;
use beam::{Beam, BeamAim, BeamSeen, BeamShared};
pub(crate) use beam::{BeamView, ProbeTap};
pub(crate) use worker::TxShared;
pub(crate) use worker::{AirTap, TxFeedTap};
use worker::{Band, Feeder, TxCommand, Worker};
#[cfg(test)]
pub(crate) use worker::{encoded_for_tests, feed_for_tests};

/// What a transmitter sends.
#[derive(Clone, Debug, PartialEq)]
pub enum TransmitSource {
    /// A running encoder node, in the mode it runs.
    Encoded { node: String, type_id: String },
    /// A lane as it is received: a recording, a generator or another radio.
    Lane { device_set: u32, stream: u32 },
    /// One channel's filtered baseband, as its decoder sees it.
    Channel { device_set: u32, channel: u32 },
}

impl TransmitSource {
    /// The encoder node it is fed by, if one feeds it.
    #[must_use]
    pub fn encoder(&self) -> Option<&str> {
        match self {
            Self::Encoded { node, .. } => Some(node),
            Self::Lane { .. } | Self::Channel { .. } => None,
        }
    }
}

/// The transmit array a transmitter sends through.
#[derive(Clone, Debug, PartialEq)]
pub struct TransmitBeam {
    pub node: String,
    pub params: TransmitArrayParams,
    /// The direction finder whose bearing the beam follows.
    pub steer_from: Option<String>,
    /// The device set and lane that hear the array while it calibrates.
    pub probe: Option<(u32, u32)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TransmitRequest {
    pub node: String,
    pub source: TransmitSource,
    pub settings: TransmitSettings,
    /// The radio's transmit lanes it drives, in antenna order.
    pub lanes: Vec<u32>,
    pub array: Option<TransmitBeam>,
}

/// What changed since the state was last published.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Seen {
    phase: TransmitPhase,
    bursts: u64,
    failed: bool,
    /// Where it sends, to the hertz, so a face follows an uplink along a pass.
    hz: i64,
    beam: Option<BeamSeen>,
}

pub(crate) struct TransmitState {
    request: TransmitRequest,
    feed: Option<Fed>,
    commands: mpsc::Sender<TxCommand>,
    shared: Arc<TxShared>,
    beam: Option<BeamView>,
    worker: Supervised,
    seen: Seen,
    /// The rate of an encoder it sends. A feed carries its own.
    encoded_rate: Option<f64>,
    uplink: Option<UplinkSteer>,
}

/// The centres from which a radio running at `radio_rate` sends a source at `rate` on `hz`.
fn centres_reaching(hz: f64, rate: f64, radio_rate: f64) -> Option<Span> {
    let room = (radio_rate - rate) / 2.0;
    (room >= 0.0).then_some((hz - room, hz + room))
}

impl TransmitState {
    /// The centres from which a radio running at `radio_rate` can send this transmitter, or None
    /// when it sends wherever the radio is, or what radio `ds` itself hears.
    fn sent_span(&self, ds: u32, radio_rate: f64) -> Option<Span> {
        let own = self.uplink.map(|uplink| uplink.sent_hz());
        let hz = own.or(self.request.settings.frequency_hz).or_else(|| {
            let fed = self.feed.as_ref()?;
            (fed.from.device_set != ds).then_some(fed.band.center_hz)
        })?;
        let rate = self
            .encoded_rate
            .or_else(|| self.feed.as_ref().map(|fed| fed.band.sample_rate))?;
        centres_reaching(hz, rate, radio_rate)
    }

    pub(crate) fn status(&self) -> TransmitStatus {
        let mut status = self
            .shared
            .status(&self.request.node, &self.request.settings);
        status.array = self
            .beam
            .as_ref()
            .map(|beam| beam.status(status.frequency_hz));
        status
    }

    /// True when the transmitter keyed, unkeyed, failed or turned its beam since the last call.
    pub(crate) fn changed(&mut self) -> bool {
        let status = self
            .shared
            .status(&self.request.node, &self.request.settings);
        let now = Seen {
            phase: status.phase,
            bursts: status.bursts,
            failed: status.error.is_some(),
            hz: status.frequency_hz.round() as i64,
            beam: self.beam.as_ref().map(BeamView::seen),
        };
        std::mem::replace(&mut self.seen, now) != now
    }

    /// The direction finder this transmitter's beam follows.
    pub(crate) fn steered_by(&self) -> Option<&str> {
        self.request.array.as_ref()?.steer_from.as_deref()
    }

    pub(crate) fn halt(mut self) {
        self.worker.stop_and_join();
    }

    #[cfg(test)]
    pub(crate) const fn thread(&self) -> &Supervised {
        &self.worker
    }

    fn send(&self, command: TxCommand) -> Result<(), EngineError> {
        if self.shared.stopped() || self.commands.send(command).is_err() {
            return Err(self.disarmed());
        }
        Ok(())
    }

    /// Tells the transmitter its source now sits in `band`. A feed carries one rate, so a new rate
    /// takes a new feed: its tap comes back for the source to write.
    fn follow_source(&mut self, band: Band) -> Result<Option<(FeedFrom, TxFeedTap)>, EngineError> {
        let Some(fed) = &self.feed else {
            return Ok(None);
        };
        let from = fed.from;
        let refed = if band.sample_rate == fed.band.sample_rate {
            None
        } else {
            match fed.feeder.tap(band.sample_rate) {
                Ok(tap) => Some((from, tap)),
                Err(_) => return Err(self.disarmed()),
            }
        };
        if band.center_hz != fed.band.center_hz {
            self.send(TxCommand::Moved(band.center_hz))?;
        }
        if let Some(fed) = &mut self.feed {
            fed.band = band;
        }
        Ok(refed)
    }

    /// The feed for a source that was replaced and now sits in `band`: the one kept while it
    /// was gone, or a new one. A kept feed counts the wait as an underrun.
    fn take_over(&mut self, band: Band) -> Option<TxFeedTap> {
        let kept = self.feed.as_mut()?.parked.take();
        if let Some(tap) = &kept {
            tap.lapsed();
        }
        match self.follow_source(band) {
            Ok(Some((_, tap))) => Some(tap),
            Ok(None) => kept.or_else(|| self.feed.as_ref()?.feeder.tap(band.sample_rate).ok()),
            Err(error) => {
                tracing::debug!(%error, "a stopped transmitter was not handed its lane");
                None
            }
        }
    }

    fn disarmed(&self) -> EngineError {
        let reason = self
            .status()
            .error
            .unwrap_or_else(|| "it has stopped".to_owned());
        EngineError::Transmit(format!("disarmed: {reason}"))
    }
}

/// Where a feed is tapped: a lane, or one channel on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FeedFrom {
    device_set: u32,
    stream: u32,
    channel: Option<u32>,
}

/// A transmitter's feed: where it is tapped, where that source sits now, and how the
/// transmitter is handed the next feed.
struct Fed {
    from: FeedFrom,
    band: Band,
    feeder: Feeder,
    /// The feed queued for a source whose radio is gone. The transmitter waits on it for as long
    /// as it is kept here.
    parked: Option<TxFeedTap>,
}

impl Fed {
    /// Its source is gone for good, so the transmitter ends: on the kept feed let go here, or
    /// on the one its lane died on before any was kept.
    fn forfeit(&mut self) {
        self.parked = None;
        self.feeder.close();
    }
}

/// The taps for the transmitters a radio's runtime feeds, made while it still runs so each
/// transmitter has its next feed queued before the old one ends.
#[derive(Default)]
pub(crate) struct HeldFeeds(Vec<(FeedFrom, TxFeedTap)>);

impl HeldFeeds {
    /// The lane feeds, each with the stream that writes it, and the channel feeds, which wait for
    /// their channel's host to be built again.
    pub(crate) fn split(self) -> (Vec<(u32, DspCommand)>, ChannelFeeds) {
        let mut lanes = Vec::new();
        let mut channels = ChannelFeeds::default();
        for (from, tap) in self.0 {
            match from.channel {
                None => lanes.push((from.stream, from.start(tap))),
                Some(id) => {
                    channels.0.insert(id, tap);
                }
            }
        }
        (lanes, channels)
    }

    fn take(&mut self, from: FeedFrom) -> Option<TxFeedTap> {
        let at = self.0.iter().position(|(held, _)| *held == from)?;
        Some(self.0.swap_remove(at).1)
    }
}

/// Transmit feeds held for the channels a new runtime is about to host.
#[derive(Default)]
pub(crate) struct ChannelFeeds(HashMap<u32, TxFeedTap>);

impl ChannelFeeds {
    pub(crate) fn take(&mut self, channel: u32) -> Option<TxFeedTap> {
        self.0.remove(&channel)
    }
}

impl FeedFrom {
    const fn lane(device_set: u32, stream: u32) -> Self {
        Self {
            device_set,
            stream,
            channel: None,
        }
    }

    fn band(self, state: &DeviceSetState) -> Option<Band> {
        match self.channel {
            None => Some(lane_band(state, self.stream)),
            Some(channel) => state
                .baseband_plan(self.device_set, channel)
                .ok()
                .map(|plan| Band {
                    center_hz: plan.center_hz,
                    sample_rate: plan.sample_rate,
                }),
        }
    }

    fn start(self, tap: TxFeedTap) -> DspCommand {
        match self.channel {
            None => DspCommand::StartTransmitFeed { tap },
            Some(id) => DspCommand::StartChannelTransmitFeed { id, tap },
        }
    }

    const fn stop(self) -> DspCommand {
        match self.channel {
            None => DspCommand::StopTransmitFeed,
            Some(id) => DspCommand::StopChannelTransmitFeed { id },
        }
    }
}

impl DeviceSetState {
    /// The centres from which this radio can send its armed transmitter.
    pub(crate) fn sent_span(&self, ds: u32) -> Option<Span> {
        self.transmit
            .as_ref()?
            .sent_span(ds, sample_rate_of(&self.settings))
    }

    /// Whether a firmware sweep has the radio to itself: a half-duplex one cannot send beside it.
    fn sweeps_alone(&self) -> bool {
        self.runtime.sweeping() && !self.capabilities.duplex.simultaneous()
    }
}

/// Why a transmitter arms, which decides whether it still may.
enum Asked<'a> {
    Now,
    InPlaceOf(&'a TransmitRequest),
    /// The paused arming that comes back.
    Back(u64),
}

struct Plan {
    radio: Band,
    source: Planned,
    aim: Option<BeamAim>,
    /// The beam's shared state, with what an earlier arming of the same array measured.
    beam: Arc<BeamShared>,
    runtime: Arc<crate::runtime::DeviceRuntime>,
    uplink: Option<UplinkSteer>,
    /// No armed transmitter carries its encoder yet.
    first: bool,
}

impl Plan {
    /// As `TransmitState::sent_span`, for the transmitter about to start.
    fn sent_span(&self, ds: u32, settings: &TransmitSettings) -> Option<Span> {
        let (rate, source_hz) = match &self.source {
            Planned::Encoded { band, .. } => (band.rate, None),
            Planned::Feed { from, band } => {
                let apart = from.device_set != ds;
                (band.sample_rate, apart.then_some(band.center_hz))
            }
        };
        let own = self.uplink.map(|uplink| uplink.sent_hz());
        let hz = own.or(settings.frequency_hz).or(source_hz)?;
        centres_reaching(hz, rate, self.radio.sample_rate)
    }
}

enum Planned {
    Encoded { node: String, band: EncodedBand },
    Feed { from: FeedFrom, band: Band },
}

const NO_ARRAY: &str = "the transmitter sends through no array";

fn refused(reason: impl Into<String>) -> EngineError {
    EngineError::Transmit(reason.into())
}

fn idle_status(request: &TransmitRequest) -> TransmitStatus {
    TxShared::default().status(&request.node, &request.settings)
}

fn radio_band(state: &DeviceSetState, stream: u32) -> Band {
    Band {
        center_hz: center_of(&state.settings, stream, state.capabilities.per_stream),
        sample_rate: sample_rate_of(&state.settings),
    }
}

fn lane_band(state: &DeviceSetState, stream: u32) -> Band {
    Band {
        center_hz: state.lane_center(stream),
        sample_rate: state.lane_rate(stream),
    }
}

impl Inner {
    fn running(&self, ds: u32) -> Result<&DeviceSetState, EngineError> {
        let state = self
            .device_sets
            .get(&ds)
            .ok_or(EngineError::DeviceSetNotFound(ds))?;
        if state.status != DeviceSetStatus::Running {
            return Err(refused("the radio is not running"));
        }
        Ok(state)
    }

    /// A radio whose lanes can feed a transmitter. A firmware sweep carries no IQ.
    fn feeding(&self, ds: u32) -> Result<&DeviceSetState, EngineError> {
        let state = self.running(ds)?;
        if state.runtime.sweeping() {
            return Err(refused(SWEEPING));
        }
        Ok(state)
    }

    fn transmitter(&self, ds: u32, node: &str) -> Result<&TransmitState, EngineError> {
        self.device_sets
            .get(&ds)
            .ok_or(EngineError::DeviceSetNotFound(ds))?
            .transmit
            .as_ref()
            .filter(|transmit| transmit.request.node == node)
            .ok_or_else(|| refused("the transmitter is not armed"))
    }

    /// The request the transmitter of `node` comes back to `ds` with after a restart.
    fn paused(&mut self, ds: u32, node: &str) -> Option<&mut TransmitRequest> {
        self.armings
            .paused_on(ds)
            .filter(|request| request.node == node)
    }

    fn wants(&self, ds: u32, asked: &Asked<'_>) -> bool {
        match *asked {
            Asked::Now => true,
            Asked::InPlaceOf(held) => self.carries(ds, held),
            Asked::Back(paused) => self.armings.resumes(paused) && !self.transmits(ds),
        }
    }

    /// Whether `ds` carries the transmitter just as `request` asked for it.
    fn carries(&self, ds: u32, request: &TransmitRequest) -> bool {
        self.transmitter(ds, &request.node)
            .is_ok_and(|held| held.request == *request)
    }

    fn transmits(&self, ds: u32) -> bool {
        self.device_sets
            .get(&ds)
            .is_some_and(|state| state.transmit.is_some())
    }

    /// Whether a transmitter fed by the encoder `node` is armed, or comes back after a restart.
    fn airs(&self, node: &str) -> bool {
        self.device_sets
            .values()
            .filter_map(|state| Some(&state.transmit.as_ref()?.request))
            .chain(self.armings.all_paused().map(|(_, request)| request))
            .any(|request| request.source.encoder() == Some(node))
    }

    /// Whether `ds` still takes a transmitter that was planned for it, fed from `from`.
    fn takes(&self, ds: u32, from: Option<FeedFrom>) -> bool {
        let free = self.running(ds).is_ok_and(|radio| {
            radio.transmit.is_none() && radio.radio_use.sends() && !radio.sweeps_alone()
        });
        free && from.is_none_or(|from| {
            self.feed_holder(ds, from).is_none()
                && self.feeding(from.device_set).is_ok_and(|lane| {
                    from.band(lane).is_some() && lane.dsp_sender(from.stream).is_ok()
                })
        })
    }

    /// The aim of the request's array, once its lanes and its probe are found to exist.
    fn fanned(
        &self,
        state: &DeviceSetState,
        request: &TransmitRequest,
    ) -> Result<Option<BeamAim>, EngineError> {
        let lanes = &request.lanes;
        let carried = state.capabilities.tx_streams.max(1);
        let apart = lanes
            .iter()
            .enumerate()
            .all(|(at, lane)| !lanes[..at].contains(lane));
        if lanes.is_empty() || !apart || lanes.iter().any(|lane| *lane >= carried) {
            return Err(refused(format!(
                "this radio sends on {carried} lanes, each once"
            )));
        }
        let Some(array) = &request.array else {
            return Ok(None);
        };
        if let Some((probe, stream)) = array.probe {
            self.feeding(probe)?.dsp_sender(stream)?;
        }
        BeamAim::of(&array.params, lanes.len()).map(Some)
    }

    fn plan(
        &self,
        ds: u32,
        request: &TransmitRequest,
        encoded: Option<EncodedBand>,
    ) -> Result<Plan, EngineError> {
        let state = self.running(ds)?;
        if !state.capabilities.duplex.supports(Direction::Tx) {
            return Err(refused("this radio does not transmit"));
        }
        if !state.radio_use.sends() {
            return Err(refused(crate::SET_TO_RECEIVE));
        }
        if state.sweeps_alone() {
            return Err(refused(SWEEPING));
        }
        let aim = self.fanned(state, request)?;
        if let Some(band) = &encoded
            && band.streams > request.lanes.len()
        {
            return Err(refused(format!(
                "its encoder sends {} streams and needs a transmit array of as many antennas",
                band.streams
            )));
        }
        if let Some(held) = state
            .transmit
            .as_ref()
            .filter(|held| held.request.node != request.node)
        {
            return Err(refused(format!(
                "this radio already carries transmitter {}",
                held.request.node
            )));
        }
        let source = match &request.source {
            TransmitSource::Encoded { node, .. } => Planned::Encoded {
                node: node.clone(),
                band: encoded.ok_or_else(|| EngineError::EncoderNotRunning(node.clone()))?,
            },
            TransmitSource::Lane { device_set, stream } => {
                let lane = self.feeding(*device_set)?;
                lane.dsp_sender(*stream)?;
                Planned::Feed {
                    from: FeedFrom {
                        device_set: *device_set,
                        stream: *stream,
                        channel: None,
                    },
                    band: lane_band(lane, *stream),
                }
            }
            TransmitSource::Channel {
                device_set,
                channel,
            } => {
                let lane = self.feeding(*device_set)?;
                let tapped = lane.baseband_plan(*device_set, *channel)?;
                Planned::Feed {
                    from: FeedFrom {
                        device_set: *device_set,
                        stream: tapped.stream,
                        channel: Some(*channel),
                    },
                    band: Band {
                        center_hz: tapped.center_hz,
                        sample_rate: tapped.sample_rate,
                    },
                }
            }
        };
        if let Planned::Feed { from, .. } = &source
            && let Some(holder) = self.feed_holder(ds, *from)
        {
            return Err(refused(format!(
                "transmitter {holder} already sends this source"
            )));
        }
        let beam = state
            .transmit
            .as_ref()
            .and_then(|held| held.beam.as_ref())
            .or(state.beam_left.as_ref())
            .zip(request.array.as_ref().zip(aim.as_ref()))
            .map_or_default(|(left, (array, aim))| {
                left.hand_down(&array.node, &request.lanes, aim)
            });
        Ok(Plan {
            radio: radio_band(state, 0),
            source,
            aim,
            beam,
            runtime: state.runtime.clone(),
            uplink: self.uplinks.get(&request.node).copied(),
            first: request
                .source
                .encoder()
                .is_some_and(|node| !self.airs(node)),
        })
    }

    /// The transmitter on another radio already fed from `from`. A lane or channel carries one
    /// feed, so a second would take it from the first.
    fn feed_holder(&self, ds: u32, from: FeedFrom) -> Option<&str> {
        self.device_sets
            .iter()
            .filter(|(id, _)| **id != ds)
            .filter_map(|(_, state)| state.transmit.as_ref())
            .find(|transmit| transmit.fed_from(from.device_set) == Some(from))
            .map(|transmit| transmit.request.node.as_str())
    }

    /// Whether a transmitter sends what a lane of `ds` or a channel on it receives.
    pub(crate) fn feeds_transmitter(&self, ds: u32) -> bool {
        self.device_sets
            .values()
            .filter_map(|state| state.transmit.as_ref())
            .any(|transmit| transmit.fed_from(ds).is_some())
    }

    /// A new feed for every transmitter fed from `ds`, queued while the runtime that writes the
    /// current ones still runs.
    pub(crate) fn hold_feeds(&self, ds: u32) -> HeldFeeds {
        self.hold_feeds_where(|from| from.device_set == ds)
    }

    /// As [`Inner::hold_feeds`], for stream `stream` of `ds` and the channels on it alone.
    pub(crate) fn hold_stream_feeds(&self, ds: u32, stream: u32) -> HeldFeeds {
        self.hold_feeds_where(|from| from.device_set == ds && from.stream == stream)
    }

    fn hold_feeds_where(&self, wanted: impl Fn(FeedFrom) -> bool) -> HeldFeeds {
        let feeds = self
            .device_sets
            .values()
            .filter_map(|state| state.transmit.as_ref()?.feed.as_ref())
            .filter(|fed| wanted(fed.from))
            .filter_map(|fed| {
                fed.feeder
                    .tap(fed.band.sample_rate)
                    .ok()
                    .map(|tap| (fed.from, tap))
            })
            .collect();
        HeldFeeds(feeds)
    }

    /// Keeps a queued feed with every transmitter fed from `ds`, for the runtime that next
    /// writes it: the one `held` brings, or a new one.
    pub(crate) fn park_feeds(&mut self, ds: u32, mut held: HeldFeeds) {
        for fed in self.fed_by(ds) {
            fed.parked = held
                .take(fed.from)
                .or_else(|| fed.feeder.tap(fed.band.sample_rate).ok());
        }
    }

    /// The feeds kept for the transmitters fed from `ds`, each counting the wait as an underrun.
    /// A feed from a lane output stays kept until its array opens that lane again.
    pub(crate) fn unpark_feeds(&mut self, ds: u32) -> HeldFeeds {
        let physical = self
            .device_sets
            .get(&ds)
            .map_or(0, DeviceSetState::physical_streams);
        let feeds = self
            .fed_by(ds)
            .filter(|fed| fed.from.channel.is_some() || fed.from.stream < physical)
            .filter_map(|fed| Some((fed.from, fed.parked.take()?)))
            .inspect(|(_, tap)| tap.lapsed())
            .collect();
        HeldFeeds(feeds)
    }

    /// Lets go of the feeds kept for the transmitters fed from `ds`, or from one channel of it.
    /// That source is not coming back, so they end with their feeds.
    pub(crate) fn forfeit_feeds(&mut self, ds: u32, channel: Option<u32>) {
        let gone = |fed: &&mut Fed| channel.is_none_or(|id| fed.from.channel == Some(id));
        for fed in self.fed_by(ds).filter(gone) {
            fed.forfeit();
        }
    }

    /// Lets go of the feed kept for the transmitter fed from lane output `stream` of `ds`,
    /// which closed.
    pub(crate) fn forfeit_lane_feed(&mut self, ds: u32, stream: u32) {
        let closed = FeedFrom::lane(ds, stream);
        for fed in self.fed_by(ds).filter(|fed| fed.from == closed) {
            fed.forfeit();
        }
    }

    /// Hands the transmitter fed from lane output `stream` of `ds` on to the lane just opened
    /// in its place.
    pub(crate) fn refeed_lane(&mut self, ds: u32, stream: u32) {
        let Some(band) = self
            .device_sets
            .get(&ds)
            .map(|lane| lane_band(lane, stream))
        else {
            return;
        };
        let reopened = FeedFrom::lane(ds, stream);
        let taps: Vec<TxFeedTap> = self
            .device_sets
            .values_mut()
            .filter_map(|state| state.transmit.as_mut())
            .filter(|transmit| transmit.fed_from(ds) == Some(reopened))
            .filter_map(|transmit| transmit.take_over(band))
            .collect();
        if let Some(lane) = self.device_sets.get(&ds) {
            for tap in taps {
                lane.send_dsp(stream, reopened.start(tap));
            }
        }
    }

    fn fed_by(&mut self, ds: u32) -> impl Iterator<Item = &mut Fed> {
        self.device_sets
            .values_mut()
            .filter_map(|state| state.transmit.as_mut()?.feed.as_mut())
            .filter(move |fed| fed.from.device_set == ds)
    }

    /// Tells every transmitter that sends from or through `ds` where that radio now sits, and
    /// gives a source that changed its rate the feed for it.
    pub(crate) fn transmitters_follow(&mut self, ds: u32) {
        let Some(moved) = self.device_sets.get(&ds) else {
            return;
        };
        let radio = radio_band(moved, 0);
        let followers: Vec<(u32, Option<Band>)> = self
            .device_sets
            .iter()
            .filter_map(|(id, state)| {
                let transmit = state.transmit.as_ref()?;
                let source = transmit.fed_from(ds).and_then(|from| from.band(moved));
                (*id == ds || source.is_some()).then_some((*id, source))
            })
            .collect();
        let mut refed = Vec::new();
        for (id, source) in followers {
            let Some(transmit) = self
                .device_sets
                .get_mut(&id)
                .and_then(|state| state.transmit.as_mut())
            else {
                continue;
            };
            let told = if id == ds {
                transmit.send(TxCommand::Radio(radio))
            } else {
                Ok(())
            };
            let fed = source.map_or(Ok(()), |band| {
                transmit.follow_source(band).map(|tap| refed.extend(tap))
            });
            if let Err(error) = told.and(fed) {
                tracing::debug!(ds = id, %error, "a stopped transmitter was not retuned");
            }
        }
        if let Some(lane) = self.device_sets.get(&ds) {
            for (from, tap) in refed {
                lane.send_dsp(from.stream, from.start(tap));
            }
        }
    }
}

impl TransmitState {
    fn fed_from(&self, ds: u32) -> Option<FeedFrom> {
        self.feed
            .as_ref()
            .map(|fed| fed.from)
            .filter(|from| from.device_set == ds)
    }
}

struct Started {
    state: TransmitState,
    tap: Option<(FeedFrom, TxFeedTap)>,
    air: Option<(String, AirTap)>,
}

fn start(
    plan: Plan,
    request: &TransmitRequest,
    steer: Option<Arc<crate::array::SteerMailbox>>,
) -> Result<Started, EngineError> {
    let shared = Arc::new(TxShared::default());
    let encoded_rate = match &plan.source {
        Planned::Encoded { band, .. } => Some(band.rate),
        Planned::Feed { .. } => None,
    };
    let (source, tap, air, feed, mask) = match plan.source {
        Planned::Encoded { node, band } => {
            shared.declare_channel(band.width_hz);
            let (air, source) = worker::encoded(band.rate, band.streams, &shared);
            (source, None, Some((node, air)), None, Some(band.mask))
        }
        Planned::Feed { from, band } => {
            let (tap, source, feeder) = worker::feed(band, &shared);
            let fed = Fed {
                from,
                band,
                feeder,
                parked: None,
            };
            (source, Some((from, tap)), None, Some(fed), None)
        }
    };
    let (commands, received) = mpsc::channel();
    let stream = plan.runtime.lock().tx_start(&request.lanes)?;
    let beam = plan.aim.map(|aim| Beam::new(aim, steer, plan.beam));
    let view = request
        .array
        .as_ref()
        .zip(beam.as_ref())
        .map(|(array, beam)| beam.view(&array.node, &request.lanes));
    let worker = Worker::new(
        stream,
        source,
        plan.radio,
        request.settings.clone(),
        shared.clone(),
    )
    .masked(mask)
    .fanned(request.lanes.len(), beam)
    .steered(plan.uplink);
    let died = shared.clone();
    let worker = Supervised::spawn(
        "sdrmm-transmit",
        Latency::Critical,
        move |fault| died.died(fault),
        move |stop| worker.run(&received, &stop),
    )
    .map_err(|error| refused(format!("spawn transmit thread: {error}")))?;
    let state = TransmitState {
        request: request.clone(),
        feed,
        commands,
        shared,
        beam: view,
        worker,
        seen: Seen {
            phase: TransmitPhase::Idle,
            bursts: 0,
            failed: false,
            hz: 0,
            beam: None,
        },
        encoded_rate,
        uplink: plan.uplink,
    };
    Ok(Started { state, tap, air })
}

impl Engine {
    /// Arms the radio's transmitter: from here on, whatever the source produces goes on the air.
    pub fn arm_transmitter(
        &self,
        ds: u32,
        request: &TransmitRequest,
    ) -> Result<TransmitStatus, EngineError> {
        self.arm(ds, request, &Asked::Now)?
            .ok_or_else(|| refused("disarmed while it armed"))
    }

    /// Arms `request` in place of `held`, or gives None when `held` is off the air by then. One
    /// that is off only while its radio restarts comes back as `request`.
    pub fn rearm_transmitter(
        &self,
        ds: u32,
        held: &TransmitRequest,
        request: &TransmitRequest,
    ) -> Result<Option<TransmitStatus>, EngineError> {
        if let Some(problem) = request.settings.problem() {
            return Err(refused(problem));
        }
        if let Some(paused) = self.lock().paused(ds, &held.node) {
            if paused == held {
                *paused = request.clone();
            }
            return Ok(None);
        }
        self.arm(ds, request, &Asked::InPlaceOf(held))
    }

    /// Runs `change` with the radio's transmitter off the air, then arms it again unless it was
    /// disarmed or replaced meanwhile. No other transmitter opens the radio during `change`.
    pub(crate) fn off_air(
        &self,
        ds: u32,
        change: impl FnOnce() -> Result<(), EngineError>,
    ) -> Result<(), EngineError> {
        let front_end = self.front_end_of(ds)?;
        let (paused, changed) = {
            let _turn = lock(&front_end);
            let paused = self.pause_transmitter(ds);
            if paused.is_some() {
                self.halt_transmitter(ds);
            }
            (paused, change())
        };
        let Some(paused) = paused else {
            return changed;
        };
        if changed.is_err() {
            self.lock().armings.end(paused);
            return changed;
        }
        self.bring_back(ds, paused)
            .map_err(|error| EngineError::NotRearmed(error.to_string()))
    }

    fn pause_transmitter(&self, ds: u32) -> Option<u64> {
        let mut inner = self.lock();
        let request = inner
            .device_sets
            .get(&ds)?
            .transmit
            .as_ref()?
            .request
            .clone();
        Some(inner.armings.pause(ds, request))
    }

    /// Arms paused transmitter `paused` as it is wanted by now. What is asked of it while it
    /// arms takes its place after.
    fn bring_back(&self, ds: u32, paused: u64) -> Result<(), EngineError> {
        let Some(request) = self.lock().armings.paused(paused).cloned() else {
            return Ok(());
        };
        let armed = self.arm(ds, &request, &Asked::Back(paused));
        let wanted = {
            let mut inner = self.lock();
            let wanted = inner.armings.paused(paused).cloned();
            inner.armings.end(paused);
            wanted
        };
        if armed?.is_some()
            && let Some(newer) = wanted.filter(|newer| *newer != request)
        {
            self.rearm_transmitter(ds, &request, &newer)?;
        }
        Ok(())
    }

    fn front_end_of(&self, ds: u32) -> Result<Arc<Mutex<()>>, EngineError> {
        self.lock()
            .device_sets
            .get(&ds)
            .map(|state| state.front_end.clone())
            .ok_or(EngineError::DeviceSetNotFound(ds))
    }

    /// Arms `request` if what `asked` for it still holds. None once it was called off.
    fn arm(
        &self,
        ds: u32,
        request: &TransmitRequest,
        asked: &Asked<'_>,
    ) -> Result<Option<TransmitStatus>, EngineError> {
        if let Some(problem) = request.settings.problem() {
            return Err(refused(problem));
        }
        let encoded = match &request.source {
            TransmitSource::Encoded { node, .. } => Some(self.encoders().band(node)?),
            TransmitSource::Lane { .. } | TransmitSource::Channel { .. } => None,
        };
        let (arming, plan, steer) = {
            let mut inner = self.lock();
            if inner.armings.closed() {
                return Err(refused("SDRmm is stopping"));
            }
            if !inner.wants(ds, asked) {
                return Ok(None);
            }
            let plan = inner.plan(ds, request, encoded)?;
            let steer = request
                .array
                .as_ref()
                .and_then(|array| array.steer_from.as_ref())
                .map(|finder| inner.steer_boxes.entry(finder.clone()).or_default().clone());
            (inner.armings.begin(ds, &request.node), plan, steer)
        };
        let armed = self.bring_up(ds, request, arming, plan, steer);
        self.lock().armings.end(arming);
        self.settle_tuning(ds);
        if matches!(armed, Ok(Some(_))) {
            self.emit(ServerEvent::StateChanged {
                scope: StateScope::DeviceSet(ds),
            });
        }
        armed
    }

    /// Opens the planned transmitter and installs it, unless `arming` was called off meanwhile.
    fn bring_up(
        &self,
        ds: u32,
        request: &TransmitRequest,
        arming: u64,
        mut plan: Plan,
        steer: Option<Arc<crate::array::SteerMailbox>>,
    ) -> Result<Option<TransmitStatus>, EngineError> {
        let planned = plan.uplink;
        let first = plan.first;
        self.halt_transmitter(ds);
        self.settle_tuning_for(ds, plan.sent_span(ds, &request.settings));
        let front_end = self.front_end_of(ds)?;
        let _turn = lock(&front_end);
        {
            let inner = self.lock();
            let radio = inner.running(ds)?;
            plan.radio = radio_band(radio, 0);
            plan.runtime = radio.runtime.clone();
        }
        let Started {
            mut state,
            tap,
            air,
        } = start(plan, request, steer)?;
        let mut inner = self.lock();
        let wanted = inner.armings.holds(arming);
        if !wanted || !inner.takes(ds, tap.as_ref().map(|(from, _)| *from)) {
            drop(inner);
            state.halt();
            return if wanted {
                Err(refused("the radio changed while the transmitter armed"))
            } else {
                Ok(None)
            };
        }
        if let Some((node, air)) = air
            && let Err(error) = self.encoders().attach_air(&node, air, first)
        {
            drop(inner);
            state.halt();
            return Err(error);
        }
        if let Some((from, tap)) = tap
            && let Some(lane) = inner.device_sets.get(&from.device_set)
        {
            lane.send_dsp(from.stream, from.start(tap));
        }
        let uplink = inner.uplinks.get(&request.node).copied();
        if uplink != planned
            && let Err(error) = state.send(TxCommand::Uplink(uplink))
        {
            tracing::debug!(%error, "a transmitter stopped as it armed");
        }
        state.uplink = uplink;
        let status = state.status();
        if let Some(radio) = inner.device_sets.get_mut(&ds) {
            radio.transmit = Some(state);
        }
        inner.revision += 1;
        Ok(Some(status))
    }

    /// Takes the transmitter of `node` off the air, or calls it off while it still arms.
    pub fn disarm_transmitter(&self, ds: u32, node: &str) -> Result<(), EngineError> {
        let installed = {
            let mut inner = self.lock();
            let called_off = inner.armings.call_off(ds, Some(node));
            match inner.transmitter(ds, node) {
                Ok(_) => true,
                Err(_) if called_off => false,
                Err(error) => return Err(error),
            }
        };
        if installed {
            self.halt_transmitter(ds);
        }
        self.settle_tuning(ds);
        Ok(())
    }

    /// Takes every transmitter off the air, and lets none arm again.
    pub fn silence_transmitters(&self) {
        let sending: Vec<u32> = {
            let mut inner = self.lock();
            inner.armings.close();
            let sets = inner.device_sets.iter();
            sets.filter(|(_, state)| state.transmit.is_some())
                .map(|(ds, _)| *ds)
                .collect()
        };
        for ds in sending {
            self.halt_transmitter(ds);
        }
    }

    /// Takes whatever transmitter the radio carries off the air and waits for it to end.
    pub(crate) fn halt_transmitter(&self, ds: u32) {
        let taken = {
            let mut inner = self.lock();
            let taken = inner.device_sets.get_mut(&ds).and_then(|state| {
                let taken = state.transmit.take();
                if let Some(beam) = taken.as_ref().and_then(|transmit| transmit.beam.as_ref()) {
                    state.beam_left = Some(beam.clone());
                }
                taken
            });
            if let Some(from) = taken
                .as_ref()
                .and_then(|transmit| transmit.feed.as_ref())
                .map(|fed| fed.from)
                && let Some(lane) = inner.device_sets.get(&from.device_set)
            {
                lane.send_dsp(from.stream, from.stop());
            }
            if taken.is_some() {
                inner.revision += 1;
            }
            taken
        };
        if let Some(transmit) = taken {
            transmit.halt();
            self.emit(ServerEvent::StateChanged {
                scope: StateScope::DeviceSet(ds),
            });
        }
    }

    pub fn patch_transmitter(
        &self,
        ds: u32,
        node: &str,
        settings: TransmitSettings,
    ) -> Result<TransmitStatus, EngineError> {
        if let Some(problem) = settings.problem() {
            return Err(refused(problem));
        }
        let mut inner = self.lock();
        if let Some(paused) = inner.paused(ds, node) {
            paused.settings = settings;
            return Ok(idle_status(paused));
        }
        inner.transmitter(ds, node)?;
        let Some(transmit) = inner
            .device_sets
            .get_mut(&ds)
            .and_then(|state| state.transmit.as_mut())
        else {
            return Err(refused("the transmitter is not armed"));
        };
        transmit.send(TxCommand::Settings(settings.clone()))?;
        transmit.request.settings = settings;
        let status = transmit.status();
        inner.revision += 1;
        drop(inner);
        self.settle_tuning(ds);
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        Ok(status)
    }

    /// Holds the transmitter of `node` on a satellite's uplink, armed now or later, or with None
    /// hands it back its own frequency. Arming and keying stay the operator's.
    pub fn steer_transmitter(
        &self,
        node: &str,
        uplink: Option<UplinkSteer>,
    ) -> Result<(), EngineError> {
        if let Some(steer) = uplink
            && !(steer.sent_hz().is_finite()
                && steer.sent_hz() > 0.0
                && steer.doppler.rate_hz_s.is_finite())
        {
            return Err(refused("an uplink has to be a finite frequency"));
        }
        let mut inner = self.lock();
        let held = match uplink {
            Some(steer) => inner.uplinks.insert(node.to_owned(), steer),
            None => inner.uplinks.remove(node),
        };
        if held == uplink {
            return Ok(());
        }
        let Some((ds, transmit)) = inner
            .device_sets
            .iter_mut()
            .filter_map(|(id, state)| Some((*id, state.transmit.as_mut()?)))
            .find(|(_, transmit)| transmit.request.node == node)
        else {
            return Ok(());
        };
        transmit.uplink = uplink;
        if let Err(error) = transmit.send(TxCommand::Uplink(uplink)) {
            tracing::debug!(%error, node, "a stopped transmitter was not steered");
        }
        drop(inner);
        if self.settle_tuning(ds) {
            self.emit(ServerEvent::StateChanged {
                scope: StateScope::DeviceSet(ds),
            });
        }
        Ok(())
    }

    /// Gives an armed transmitter's array new settings, without taking it off the air.
    pub fn patch_transmit_array(
        &self,
        ds: u32,
        node: &str,
        params: TransmitArrayParams,
    ) -> Result<TransmitStatus, EngineError> {
        let mut inner = self.lock();
        if let Some(paused) = inner.paused(ds, node) {
            let Some(array) = &mut paused.array else {
                return Err(refused(NO_ARRAY));
            };
            BeamAim::of(&params, paused.lanes.len())?;
            array.params = params;
            return Ok(idle_status(paused));
        }
        inner.transmitter(ds, node)?;
        let Some(transmit) = inner
            .device_sets
            .get_mut(&ds)
            .and_then(|state| state.transmit.as_mut())
        else {
            return Err(refused("the transmitter is not armed"));
        };
        let (Some(array), Some(view)) = (&mut transmit.request.array, &mut transmit.beam) else {
            return Err(refused(NO_ARRAY));
        };
        let aim = BeamAim::of(&params, transmit.request.lanes.len())?;
        view.follow(&aim);
        array.params = params;
        transmit.send(TxCommand::Aim(aim))?;
        let status = transmit.status();
        inner.revision += 1;
        drop(inner);
        self.emit(ServerEvent::StateChanged {
            scope: StateScope::DeviceSet(ds),
        });
        Ok(status)
    }

    /// Has an armed transmitter measure its array's antenna chains on the probe lane. It sends
    /// a bare tone while it does.
    pub fn calibrate_transmit_array(&self, ds: u32, node: &str) -> Result<(), EngineError> {
        let inner = self.lock();
        let transmit = inner.transmitter(ds, node)?;
        let Some((probe, stream)) = transmit
            .request
            .array
            .as_ref()
            .and_then(|array| array.probe)
        else {
            return Err(refused("no lane hears the array"));
        };
        let lane = inner.feeding(probe)?;
        lane.dsp_sender(stream)?;
        let (tap, feed) = beam::probe(lane_band(lane, stream));
        transmit.send(TxCommand::Calibrate(feed))?;
        lane.send_dsp(stream, DspCommand::StartProbe { tap });
        Ok(())
    }

    /// The radios the transmitter of `node` is armed or arming on: more than one while it moves.
    #[must_use]
    pub fn transmitter_radios(&self, node: &str) -> Vec<u32> {
        let inner = self.lock();
        let armed = inner.device_sets.iter().filter(|(_, state)| {
            state
                .transmit
                .as_ref()
                .is_some_and(|transmit| transmit.request.node == node)
        });
        let mut radios: Vec<u32> = armed
            .map(|(ds, _)| *ds)
            .chain(inner.armings.radios(node))
            .collect();
        radios.sort_unstable();
        radios.dedup();
        radios
    }

    /// Every armed transmitter with the radio it drives, as it was asked for. One off the air
    /// only while its radio restarts counts as armed.
    #[must_use]
    pub fn transmitters(&self) -> Vec<(u32, TransmitRequest)> {
        let inner = self.lock();
        let installed = inner
            .device_sets
            .iter()
            .filter_map(|(ds, state)| Some((*ds, &state.transmit.as_ref()?.request)));
        let mut armed: BTreeMap<u32, &TransmitRequest> = installed.collect();
        armed.extend(inner.armings.all_paused());
        armed
            .into_iter()
            .map(|(ds, request)| (ds, request.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests;
