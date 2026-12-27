//! Transmitters: each one sends what its wire carries, a lane, a channel or a running encoder.

use std::sync::Arc;

use sdrmm_engine::{Engine, TransmitBeam, TransmitRequest, TransmitSource};
use sdrmm_wire::{
    BASEBAND_PORT, IQ_PORT, NodeBody, PROBE_PORT, ProblemSource, Reach, STEER_PORT, TRANSMIT_PORT,
    Tap, TransmitStatus,
};

use crate::{
    AppState,
    problems::Refusals,
    resolved::{Follower, Part, Resolved},
    rest::AppError,
};

/// The radio a transmitter drives and what the patch wires into it.
#[derive(Debug, PartialEq)]
pub(crate) struct Wired {
    pub(crate) device_set: u32,
    pub(crate) request: TransmitRequest,
}

fn wired_into<'a>(resolved: &'a Resolved, node: &str, port: &str) -> Option<&'a str> {
    resolved
        .patch
        .first_feed(node, port)
        .map(|feed| feed.source.as_str())
}

fn source(resolved: &Resolved, node: &str) -> Result<TransmitSource, String> {
    let lane = resolved
        .patch
        .first_feed(node, IQ_PORT)
        .and_then(|feed| feed.tap.as_ref()?.lane());
    if let Some((device_set, stream)) = lane {
        return Ok(TransmitSource::Lane { device_set, stream });
    }
    if wired_into(resolved, node, IQ_PORT).is_some() {
        return Err("The wired lane is not running".to_owned());
    }
    let Some(feed) = resolved.patch.first_feed(node, BASEBAND_PORT) else {
        return Err("Wire an encoder, a channel or a lane into it".to_owned());
    };
    match &feed.tap {
        Some(Tap::Node { node, .. }) => encoded(resolved, node),
        Some(tap) => tap
            .channels()
            .into_iter()
            .next()
            .map(|addr| TransmitSource::Channel {
                device_set: addr.device_set,
                channel: addr.channel,
            })
            .ok_or_else(|| "The wired channel is not running".to_owned()),
        None => Err("The wired channel is not running".to_owned()),
    }
}

fn encoded(resolved: &Resolved, encoder: &str) -> Result<TransmitSource, String> {
    match resolved.graph.node(encoder).map(|found| &found.body) {
        Some(NodeBody::Encoder(body)) if body.encoder_type.is_empty() => {
            Err("Pick the encoder's mode".to_owned())
        }
        Some(NodeBody::Encoder(body)) => Ok(TransmitSource::Encoded {
            node: encoder.to_owned(),
            type_id: body.encoder_type.clone(),
        }),
        _ => Err("The wired encoder is gone".to_owned()),
    }
}

/// The transmit array a transmitter's wire runs through.
fn array_of(resolved: &Resolved, reaches: &[Reach]) -> Result<Option<String>, String> {
    let is_array = |id: &String| {
        matches!(
            resolved.graph.node(id).map(|found| &found.body),
            Some(NodeBody::TransmitArray(_))
        )
    };
    let through = |reach: &Reach| reach.via.iter().find(|id| is_array(id)).cloned();
    let first = reaches.first().and_then(through);
    if reaches.iter().any(|reach| through(reach) != first) {
        return Err("Wire it to the radio or to one transmit array, not both".to_owned());
    }
    Ok(first)
}

/// The radio lanes an array's outputs drive, in antenna order.
fn antennas<'a>(resolved: &'a Resolved, array: &str) -> Vec<&'a Reach> {
    resolved
        .patch
        .node(array)
        .into_iter()
        .flat_map(sdrmm_wire::ResolvedNode::outputs)
        .filter_map(|port| port.reaches.first())
        .collect()
}

fn beam(resolved: &Resolved, array: &str) -> Option<TransmitBeam> {
    let NodeBody::TransmitArray(body) = &resolved.graph.node(array)?.body else {
        return None;
    };
    Some(TransmitBeam {
        node: array.to_owned(),
        params: body.settings.clone(),
        steer_from: wired_into(resolved, array, STEER_PORT).map(str::to_owned),
        probe: resolved
            .patch
            .first_feed(array, PROBE_PORT)
            .and_then(|feed| feed.tap.as_ref()?.lane()),
    })
}

pub(crate) fn wired(resolved: &Resolved, node: &str) -> Result<Wired, String> {
    let Some(NodeBody::Transmit(body)) = resolved.graph.node(node).map(|found| &found.body) else {
        return Err(format!("{node} is not a transmitter"));
    };
    let direct = resolved.patch.reaches(node, TRANSMIT_PORT);
    let array = array_of(resolved, direct)?;
    let driven: Vec<&Reach> = match &array {
        Some(array) => antennas(resolved, array),
        None => direct.iter().collect(),
    };
    let radio = driven
        .first()
        .map(|reach| reach.sink.as_str())
        .ok_or_else(|| "Wire it to a radio's transmit input".to_owned())?;
    if driven.iter().any(|reach| reach.sink != radio) {
        return Err("Every transmit lane must be on one radio".to_owned());
    }
    if array.is_some() && driven.len() < 2 {
        return Err("A transmit array needs two transmit lanes".to_owned());
    }
    let device_set = resolved
        .patch
        .device_set(radio)
        .ok_or_else(|| "That radio is not open".to_owned())?;
    Ok(Wired {
        device_set,
        request: TransmitRequest {
            node: node.to_owned(),
            source: source(resolved, node)?,
            settings: body.settings.clone(),
            lanes: driven
                .iter()
                .map(|reach| reach.stream.unwrap_or(0))
                .collect(),
            array: array.and_then(|array| beam(resolved, &array)),
        },
    })
}

/// Has the transmitter that sends through `array` measure its antenna chains.
pub(crate) fn calibrate(state: &AppState, array: &str) -> Result<(), AppError> {
    let resolved = state.resolved.current();
    let node = wired_into(&resolved, array, TRANSMIT_PORT)
        .ok_or_else(|| AppError::bad_request("Not armed"))?;
    let device_set = armed_on(state, node)?;
    state.engine.calibrate_transmit_array(device_set, node)?;
    Ok(())
}

/// Whether `now` differs from `armed` only in what a running transmitter takes in its stride.
fn retunes(now: &TransmitRequest, armed: &TransmitRequest) -> bool {
    let mut settled = now.clone();
    settled.settings = armed.settings.clone();
    if let (Some(beam), Some(held)) = (&mut settled.array, &armed.array) {
        beam.params = held.params.clone();
    }
    settled == *armed
}

fn retune(
    engine: &Engine,
    device_set: u32,
    now: TransmitRequest,
    armed: &TransmitRequest,
) -> Result<(), sdrmm_engine::EngineError> {
    if now.settings != armed.settings {
        engine.patch_transmitter(device_set, &armed.node, now.settings)?;
    }
    if let Some(beam) = now.array
        && armed.array.as_ref().map(|held| &held.params) != Some(&beam.params)
    {
        engine.patch_transmit_array(device_set, &armed.node, beam.params)?;
    }
    Ok(())
}

pub(crate) fn arm(state: &AppState, node: &str) -> Result<TransmitStatus, AppError> {
    crate::encoders::settle(state);
    let resolved = state.resolved.current();
    let wired = wired(&resolved, node).map_err(AppError::bad_request)?;
    disarm_elsewhere(&state.engine, node, wired.device_set);
    let status = state
        .engine
        .arm_transmitter(wired.device_set, &wired.request)?;
    state.encoders.tick();
    Ok(status)
}

fn disarm_elsewhere(engine: &Engine, node: &str, keep: u32) {
    for device_set in engine.transmitter_radios(node) {
        if device_set != keep
            && let Err(error) = engine.disarm_transmitter(device_set, node)
        {
            tracing::debug!(%error, node, "a moved transmitter was already off");
        }
    }
}

/// The radio `node` is armed on, or arming on.
fn armed_on(state: &AppState, node: &str) -> Result<u32, AppError> {
    state
        .engine
        .transmitter_radios(node)
        .first()
        .copied()
        .ok_or_else(|| AppError::bad_request("Not armed"))
}

pub(crate) fn disarm(state: &AppState, node: &str) -> Result<(), AppError> {
    let device_set = armed_on(state, node)?;
    disarm_elsewhere(&state.engine, node, device_set);
    state.engine.disarm_transmitter(device_set, node)?;
    state.encoders.tick();
    Ok(())
}

pub(crate) const FOLLOWER: Follower = Follower::new(
    Part {
        name: "encoders and transmitters",
        source: ProblemSource::Transmit,
    },
    |_| Some(Arc::new(reconcile)),
)
.woken_by(|state| state.engine.subscribe_encoder_faults());

/// Runs the patch's encoders, then brings every armed transmitter back in line: one whose
/// wiring is gone comes off the air, one whose source changed is armed again and one whose
/// settings moved follows.
fn reconcile(state: &AppState, refusals: &mut Refusals) {
    crate::encoders::settle(state);
    let resolved = state.resolved.current();
    for (device_set, armed) in state.engine.transmitters() {
        let followed = match wired(&resolved, &armed.node) {
            Ok(now) if now.device_set == device_set && now.request == armed => Ok(()),
            Ok(now) if now.device_set == device_set && retunes(&now.request, &armed) => {
                retune(&state.engine, device_set, now.request, &armed)
            }
            Ok(now) if now.device_set == device_set => state
                .engine
                .rearm_transmitter(device_set, &armed, &now.request)
                .map(drop),
            _ => state.engine.disarm_transmitter(device_set, &armed.node),
        };
        refusals.outcome([&armed.node], followed);
    }
    state.encoders.tick();
}
