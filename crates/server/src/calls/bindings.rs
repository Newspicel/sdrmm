use std::collections::{HashMap, HashSet};

use sdrmm_wire::{
    AudioProcessing, CallGate, ChannelAddr, EVENTS_PORT, EventKind, Keeps, NodeBody, NodeProblem,
    PatchGraph, ProblemSource, RadioName, ResolvedPatch, Runs, StateSnapshot, TrunkTalkgroups,
};

use super::tracker::Bindings;

/// What each trunk node calls the talkgroups and radios it hears, by node id.
pub(crate) type CallNames = HashMap<String, NodeNames>;

/// The names one node gives, as the operator wrote them.
#[derive(Clone, Debug, Default)]
pub(crate) struct NodeNames {
    pub talkgroups: TrunkTalkgroups,
    pub radios: Vec<RadioName>,
}

const SQUELCH_OFF: &str = "Squelch off, no calls";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CallBinding {
    pub node: String,
    pub device_set: u32,
    pub channel: u32,
    pub gate: CallGate,
    pub keep_audio: bool,
    /// The node whose Audio FX chain a clip of this call passes, while that chain is on, so what
    /// is kept and transcribed is what the operator hears.
    pub fx: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum GateMiss {
    SquelchOff,
    Unknown,
}

pub(crate) fn bindings(
    patch: &ResolvedPatch,
    graph: &PatchGraph,
    live: &StateSnapshot,
) -> (Bindings, Vec<NodeProblem>) {
    let shaping = shaping(graph);
    let mut bound = Bindings::new();
    let mut problems = Vec::new();
    for node in &patch.nodes {
        if !patch.delivers(&node.id, EVENTS_PORT, &EventKind::CALL) {
            continue;
        }
        let keep_audio = patch.keeps(&node.id, EVENTS_PORT, Keeps::Clips);
        let mut silent = false;
        for addr in addresses(&node.runs) {
            match gate_of(live, addr) {
                Ok(gate) => bound
                    .entry((addr.device_set, addr.channel))
                    .or_default()
                    .push(CallBinding {
                        node: node.id.clone(),
                        device_set: addr.device_set,
                        channel: addr.channel,
                        gate,
                        keep_audio,
                        fx: shaping.contains(&node.id).then(|| node.id.clone()),
                    }),
                Err(GateMiss::SquelchOff) => silent = true,
                Err(GateMiss::Unknown) => {}
            }
        }
        if silent {
            problems.push(NodeProblem {
                node: node.id.clone(),
                source: ProblemSource::Calls,
                text: SQUELCH_OFF.to_owned(),
            });
        }
    }
    (bound, problems)
}

/// The nodes whose Audio FX chain is on, and whose audio the engine therefore routes through it.
fn shaping(graph: &PatchGraph) -> HashSet<String> {
    graph
        .nodes
        .iter()
        .filter(|node| {
            node.body
                .audio_chain()
                .is_some_and(AudioProcessing::is_active)
        })
        .map(|node| node.id.clone())
        .collect()
}

pub(crate) fn call_names(graph: &PatchGraph) -> CallNames {
    graph
        .nodes
        .iter()
        .filter_map(|node| match &node.body {
            NodeBody::Trunk(trunk)
                if !trunk.talkgroups.names.is_empty() || !trunk.radios.is_empty() =>
            {
                Some((
                    node.id.clone(),
                    NodeNames {
                        talkgroups: trunk.talkgroups.clone(),
                        radios: trunk.radios.clone(),
                    },
                ))
            }
            _ => None,
        })
        .collect()
}

fn addresses(runs: &Runs) -> Vec<ChannelAddr> {
    match runs {
        Runs::Channel {
            device_set,
            channel,
            ..
        } => vec![ChannelAddr {
            device_set: *device_set,
            channel: *channel,
        }],
        Runs::Trunk { followers, .. } => followers.clone(),
        Runs::Unbound { .. } | Runs::Radio { .. } | Runs::Engine | Runs::Server => Vec::new(),
    }
}

fn gate_of(live: &StateSnapshot, addr: ChannelAddr) -> Result<CallGate, GateMiss> {
    let info = live
        .device_sets
        .iter()
        .find(|set| set.id == addr.device_set)
        .and_then(|set| set.channels.iter().find(|info| info.id == addr.channel))
        .ok_or(GateMiss::Unknown)?;
    let gate = sdrmm_decoder::descriptor(info.settings.params.type_id())
        .and_then(|descriptor| descriptor.calls)
        .ok_or(GateMiss::Unknown)?;
    match gate {
        CallGate::Squelch if info.settings.squelch.is_off() => Err(GateMiss::SquelchOff),
        gate => Ok(gate),
    }
}

#[cfg(test)]
mod tests;
