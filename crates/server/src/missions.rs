use sdrmm_array::{MissionShape, descriptor};
use sdrmm_wire::{
    ChannelInfo, DeviceSet, FixMethod, Mission, MissionBody, MissionControl, MissionProblem,
    MissionWorkspace, MissionsResponse, NodeBody, PatchGraph, PatchNode, StateSnapshot,
    TriangulationNode, mission::MAX_MISSIONS,
};
use sha2::{Digest, Sha256};

use crate::{AppState, StoreError, resolved::Resolved};

mod actions;
mod coherent;
mod graph;
mod hunt;
mod survey;
mod triangulation;
pub(crate) mod watch;

#[cfg(test)]
mod tests;

pub(crate) use actions::act;

#[derive(Debug, thiserror::Error)]
pub(crate) enum MissionRefusal {
    #[error("No mission {0}")]
    NoMission(String),
    #[error("Not a control of this mission")]
    NotAControl,
    #[error("Frequency must be positive")]
    Frequency,
    #[error("Not running")]
    NotRunning,
}

struct Built {
    body: MissionBody,
    problems: Vec<MissionProblem>,
    controls: Vec<MissionControl>,
}

struct Scene<'a> {
    state: &'a AppState,
    resolved: Resolved,
    live: StateSnapshot,
}

impl<'a> Scene<'a> {
    fn new(state: &'a AppState, graph: &PatchGraph) -> Self {
        let live = state.engine.snapshot();
        Self {
            state,
            resolved: Resolved::of(graph.clone(), &live),
            live,
        }
    }

    fn channel(&self, node: &str) -> Option<(&DeviceSet, &ChannelInfo)> {
        let addr = self.resolved.patch.channel(node)?;
        let set = self.set(addr.device_set)?;
        let info = set
            .channels
            .iter()
            .find(|channel| channel.id == addr.channel)?;
        Some((set, info))
    }

    fn set(&self, device_set: u32) -> Option<&DeviceSet> {
        self.live
            .device_sets
            .iter()
            .find(|set| set.id == device_set)
    }

    fn build(&self, node: &PatchNode) -> Option<Mission> {
        let built = match &node.body {
            NodeBody::Hunt(settings) => hunt::hunt(self, &node.id, settings),
            NodeBody::SignalMap(settings) => survey::survey(self, &node.id, settings),
            NodeBody::Triangulation(node_body) if on_grid(node_body) => {
                triangulation::triangulation(self, &node.id)
            }
            body => coherent::coherent(self, &node.id, processor_mission(body)?),
        };
        Some(Mission {
            node: node.id.clone(),
            label: label(node),
            ready: built.problems.is_empty(),
            problems: built.problems,
            controls: built.controls,
            body: built.body,
        })
    }
}

fn processor_mission(body: &NodeBody) -> Option<MissionShape> {
    descriptor(body.processor_params()?.type_id())?.mission()
}

fn is_mission(body: &NodeBody) -> bool {
    match body {
        NodeBody::Hunt(_) | NodeBody::SignalMap(_) => true,
        NodeBody::Triangulation(triangulation) => on_grid(triangulation),
        body => processor_mission(body).is_some(),
    }
}

/// Lines keeps no fusion state to follow or clear, so only a grid is a mission.
fn on_grid(triangulation: &TriangulationNode) -> bool {
    triangulation.settings.method == FixMethod::Grid
}

fn label(node: &PatchNode) -> String {
    if let Some(label) = node
        .label
        .as_deref()
        .filter(|label| !label.trim().is_empty())
    {
        return label.to_owned();
    }
    node.body.kind().name().to_owned()
}

pub(crate) fn missions(state: &AppState) -> Result<MissionsResponse, StoreError> {
    let active = state.store.active_workspace()?;
    let workspaces = state.store.list_workspaces()?;
    let mut response = MissionsResponse {
        revision: 0,
        workspace: active.as_ref().map(|detail| MissionWorkspace {
            id: detail.info.id,
            name: detail.info.name.clone(),
        }),
        workspaces: workspaces
            .workspaces
            .into_iter()
            .map(|info| MissionWorkspace {
                id: info.id,
                name: info.name,
            })
            .collect(),
        missions: Vec::new(),
        truncated: 0,
    };
    if let Some(active) = &active {
        let graph = &active.snapshot.graph;
        let candidates: Vec<&PatchNode> = graph
            .nodes
            .iter()
            .filter(|node| is_mission(&node.body))
            .collect();
        response.truncated =
            u32::try_from(candidates.len().saturating_sub(MAX_MISSIONS)).unwrap_or(u32::MAX);
        let scene = Scene::new(state, graph);
        response.missions = candidates
            .into_iter()
            .take(MAX_MISSIONS)
            .filter_map(|node| scene.build(node))
            .collect();
    }
    response.revision = revision(&response)?;
    Ok(response)
}

fn mission(state: &AppState, node: &str) -> Result<Option<(PatchGraph, Mission)>, StoreError> {
    let Some(active) = state.store.active_workspace()? else {
        return Ok(None);
    };
    let graph = active.snapshot.graph;
    let mission = graph
        .node(node)
        .and_then(|patch| Scene::new(state, &graph).build(patch));
    Ok(mission.map(|mission| (graph, mission)))
}

fn revision(response: &MissionsResponse) -> Result<u64, serde_json::Error> {
    let mut quiet = response.clone();
    quiet.revision = 0;
    for mission in &mut quiet.missions {
        match &mut mission.body {
            MissionBody::Hunt(hunt) => hunt.status = None,
            MissionBody::Triangulation(triangulation) => triangulation.state = None,
            MissionBody::Survey(survey) => survey.cells = 0,
            MissionBody::Df(_) | MissionBody::Radar(_) => {}
        }
    }
    let digest = Sha256::digest(serde_json::to_vec(&quiet)?);
    Ok(digest
        .iter()
        .take(8)
        .fold(0, |revision, byte| (revision << 8) | u64::from(*byte)))
}
