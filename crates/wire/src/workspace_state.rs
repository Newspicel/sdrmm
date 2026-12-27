use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::{
    array::{ArrayTune, WorkspaceArray},
    channel::ChannelSettings,
    device::DeviceSettings,
    patch::{MAX_NODE_ID_LEN, MAX_NODES, MAX_TRUNK_CHANNEL_MAP, TrunkChannelEntry},
};

pub const WORKSPACE_STATE_VERSION: u32 = 2;

#[derive(Clone, Debug, Default, PartialEq, Serialize, ToSchema)]
pub struct WorkspaceState {
    pub version: u32,
    #[serde(default)]
    pub devices: Vec<WorkspaceDevice>,
    #[serde(default)]
    pub channels: Vec<WorkspaceChannel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trunks: Vec<WorkspaceTrunk>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arrays: Vec<WorkspaceArray>,
    /// Array nodes the operator set recording, kept out of the patch so the flag never reshapes
    /// the array itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recording_arrays: Vec<String>,
}

impl<'de> Deserialize<'de> for WorkspaceState {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Stated {
            version: u32,
            #[serde(default)]
            devices: Vec<WorkspaceDevice>,
            #[serde(default)]
            channels: Vec<WorkspaceChannel>,
            #[serde(default)]
            trunks: Vec<WorkspaceTrunk>,
            #[serde(default)]
            arrays: Vec<WorkspaceArray>,
            #[serde(default)]
            recording_arrays: Vec<String>,
        }
        let mut document = Value::deserialize(deserializer)?;
        if !written_as_objects(&document) {
            return Err(serde::de::Error::custom(
                "workspace state and its devices and channels must be objects",
            ));
        }
        lift_channels_to_the_top(&mut document);
        drop_retired_channels(&mut document);
        let stated = Stated::deserialize(document).map_err(serde::de::Error::custom)?;
        Ok(Self {
            version: stated.version,
            devices: stated.devices,
            channels: stated.channels,
            trunks: stated.trunks,
            arrays: stated.arrays,
            recording_arrays: stated.recording_arrays,
        })
    }
}

/// A trunk system's channel plan as the server worked it out, kept apart from the patch so a
/// frequency the search confirmed is not an edit to what the operator drew.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WorkspaceTrunk {
    pub node: String,
    /// Which site the plan belongs to. Neighbouring sites of one system repeat logical channel
    /// numbers on different frequencies, so a plan learned from one site is wrong for the next.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_code: Option<u16>,
    #[serde(default)]
    pub channels: Vec<TrunkChannelEntry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct WorkspaceDevice {
    pub node: String,
    pub settings: DeviceSettings,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct WorkspaceChannel {
    pub node: String,
    pub settings: ChannelSettings,
}

impl WorkspaceState {
    #[must_use]
    pub fn new() -> Self {
        Self {
            version: WORKSPACE_STATE_VERSION,
            devices: Vec::new(),
            channels: Vec::new(),
            trunks: Vec::new(),
            arrays: Vec::new(),
            recording_arrays: Vec::new(),
        }
    }

    /// What a patch would accept of the same data: no more entries than a patch has nodes, each
    /// under a node id a patch takes, and trunk plans, channel settings and array
    /// tunes their nodes take.
    pub fn validate(&self) -> Result<(), String> {
        self.check_counts()?;
        if let Some(node) = self
            .node_ids()
            .find(|node| node.is_empty() || node.len() > MAX_NODE_ID_LEN)
        {
            return Err(format!("invalid node id {node:?}"));
        }
        for trunk in &self.trunks {
            check_trunk(trunk)?;
        }
        for channel in &self.channels {
            channel
                .settings
                .squelch
                .validate()
                .and_then(|()| channel.settings.blanker.validate())
                .and_then(|()| channel.settings.if_filter.validate())
                .map_err(|reason| format!("channel {}: {reason}", channel.node))?;
        }
        for array in &self.arrays {
            if let Some(problem) = array.tune.problem() {
                return Err(format!("array {}: {problem}", array.node));
            }
        }
        Ok(())
    }

    fn check_counts(&self) -> Result<(), String> {
        for (list, len) in [
            ("devices", self.devices.len()),
            ("channels", self.channels.len()),
            ("trunk plans", self.trunks.len()),
            ("arrays", self.arrays.len()),
            ("recording arrays", self.recording_arrays.len()),
        ] {
            if len > MAX_NODES {
                return Err(format!("more than {MAX_NODES} {list}"));
            }
        }
        Ok(())
    }

    fn node_ids(&self) -> impl Iterator<Item = &str> {
        self.devices
            .iter()
            .map(|device| device.node.as_str())
            .chain(self.channels.iter().map(|channel| channel.node.as_str()))
            .chain(self.trunks.iter().map(|trunk| trunk.node.as_str()))
            .chain(self.arrays.iter().map(|array| array.node.as_str()))
            .chain(self.recording_arrays.iter().map(String::as_str))
    }

    #[must_use]
    pub fn current(self) -> Self {
        if self.version == WORKSPACE_STATE_VERSION {
            self
        } else {
            Self::new()
        }
    }

    #[must_use]
    pub fn device(&self, node: &str) -> Option<&WorkspaceDevice> {
        self.devices.iter().find(|device| device.node == node)
    }

    #[must_use]
    pub fn channel(&self, node: &str) -> Option<&WorkspaceChannel> {
        self.channels.iter().find(|channel| channel.node == node)
    }

    pub fn merge(&mut self, captured: Vec<WorkspaceDevice>) {
        for device in captured {
            match self
                .devices
                .iter_mut()
                .find(|existing| existing.node == device.node)
            {
                Some(existing) => existing.settings = device.settings,
                None => self.devices.push(device),
            }
        }
    }

    pub fn merge_channels(&mut self, captured: Vec<WorkspaceChannel>) {
        for channel in captured {
            self.put_channel(&channel.node.clone(), channel.settings);
        }
    }

    /// Records what a channel node is set to. It hangs off the node and nothing else, so a decoder
    /// keeps its frequency while no radio is wired into it and while none can reach it.
    pub fn put_channel(&mut self, node: &str, settings: ChannelSettings) {
        match self.channels.iter_mut().find(|held| held.node == node) {
            Some(held) => held.settings = settings,
            None => self.channels.push(WorkspaceChannel {
                node: node.to_string(),
                settings,
            }),
        }
    }

    pub fn forget_device(&mut self, node: &str) {
        self.devices.retain(|device| device.node != node);
    }

    pub fn retain_nodes(&mut self, present: impl Fn(&str) -> bool) {
        self.devices.retain(|device| present(&device.node));
        self.channels.retain(|channel| present(&channel.node));
        self.trunks.retain(|trunk| present(&trunk.node));
        self.arrays.retain(|array| present(&array.node));
        self.recording_arrays.retain(|node| present(node));
    }

    #[must_use]
    pub fn records_array(&self, node: &str) -> bool {
        self.recording_arrays.iter().any(|held| held == node)
    }

    /// Whether the flag moved.
    pub fn set_array_recording(&mut self, node: &str, on: bool) -> bool {
        if self.records_array(node) == on {
            return false;
        }
        if on {
            self.recording_arrays.push(node.to_owned());
        } else {
            self.recording_arrays.retain(|held| held != node);
        }
        true
    }

    #[must_use]
    pub fn array(&self, node: &str) -> Option<&WorkspaceArray> {
        self.arrays.iter().find(|array| array.node == node)
    }

    pub fn put_array(&mut self, node: &str, tune: ArrayTune) {
        match self.arrays.iter_mut().find(|held| held.node == node) {
            Some(held) => held.tune = tune,
            None => self.arrays.push(WorkspaceArray {
                node: node.to_owned(),
                tune,
            }),
        }
    }

    #[must_use]
    pub fn trunk(&self, node: &str, color_code: Option<u16>) -> Option<&WorkspaceTrunk> {
        self.trunks
            .iter()
            .find(|trunk| trunk.node == node && trunk.color_code == color_code)
    }

    pub fn merge_trunks(&mut self, learned: Vec<WorkspaceTrunk>) {
        for trunk in learned {
            if trunk.channels.is_empty() {
                continue;
            }
            if let Some(held) = self
                .trunks
                .iter_mut()
                .find(|held| held.node == trunk.node && held.color_code == trunk.color_code)
            {
                for channel in trunk.channels {
                    match held
                        .channels
                        .iter_mut()
                        .find(|kept| kept.lcn == channel.lcn)
                    {
                        Some(kept) => *kept = channel,
                        None => held.channels.push(channel),
                    }
                }
                held.channels.sort_unstable_by_key(|channel| channel.lcn);
            } else {
                let mut fresh = trunk;
                fresh.channels.sort_unstable_by_key(|channel| channel.lcn);
                self.trunks.push(fresh);
            }
        }
    }
}

fn check_trunk(trunk: &WorkspaceTrunk) -> Result<(), String> {
    if trunk.channels.len() > MAX_TRUNK_CHANNEL_MAP {
        return Err(format!(
            "channel plan of node {} holds more than {MAX_TRUNK_CHANNEL_MAP} channels",
            trunk.node
        ));
    }
    if trunk.channels.iter().any(|entry| entry.freq_hz == 0) {
        return Err(format!(
            "channel plan of node {} has a channel at 0 Hz",
            trunk.node
        ));
    }
    Ok(())
}

/// The upgrades below read entries by key, so a state written as a sequence would skip them on
/// import and take them on the next load, changing what a saved workspace holds.
fn written_as_objects(document: &Value) -> bool {
    document.is_object()
        && ["devices", "channels"].into_iter().all(|list| {
            document
                .get(list)
                .and_then(Value::as_array)
                .is_none_or(|entries| entries.iter().all(Value::is_object))
        })
}

fn drop_retired_channels(document: &mut Value) {
    if let Some(channels) = document.get_mut("channels").and_then(Value::as_array_mut) {
        channels.retain(|channel| {
            !channel
                .get("settings")
                .is_some_and(crate::channel::states_retired_params)
        });
    }
}

/// Version 1 hung a channel's settings off the radio that carried it and tuned it by an offset
/// from that radio's centre. Lifts each one onto the node itself, resolving the offset against the
/// centre it was taken from so the decoder comes back on the frequency it was actually hearing.
fn lift_channels_to_the_top(document: &mut Value) {
    if document.get("version").and_then(Value::as_u64) != Some(1) {
        return;
    }
    let mut lifted = Vec::new();
    if let Some(devices) = document.get_mut("devices").and_then(Value::as_array_mut) {
        for device in devices {
            let center_hz = device
                .get("settings")
                .and_then(|settings| settings.get("center_hz"))
                .and_then(Value::as_f64)
                .unwrap_or(crate::channel::DEFAULT_FREQUENCY_HZ);
            let Some(channels) = device
                .as_object_mut()
                .and_then(|device| device.remove("channels"))
            else {
                continue;
            };
            let Value::Array(channels) = channels else {
                continue;
            };
            for mut channel in channels {
                let offset_hz = channel
                    .get("settings")
                    .and_then(|settings| settings.get("offset_hz"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                if let Some(settings) = channel.get_mut("settings").and_then(Value::as_object_mut) {
                    settings.remove("offset_hz");
                    settings.insert("frequency_hz".to_string(), (center_hz + offset_hz).into());
                }
                lifted.push(channel);
            }
        }
    }
    let Some(document) = document.as_object_mut() else {
        return;
    };
    document.insert("channels".to_string(), Value::Array(lifted));
    document.insert("version".to_string(), WORKSPACE_STATE_VERSION.into());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel::ChannelParams;

    fn channel(node: &str, frequency_hz: f64) -> WorkspaceChannel {
        WorkspaceChannel {
            node: node.to_string(),
            settings: ChannelSettings {
                frequency_hz,
                squelch: crate::Squelch::Off,
                params: ChannelParams::bare("probe"),
                blanker: crate::audio::NoiseBlankerSettings::default(),
                if_filter: Default::default(),
            },
        }
    }

    fn device(node: &str, center_hz: f64) -> WorkspaceDevice {
        WorkspaceDevice {
            node: node.to_string(),
            settings: DeviceSettings {
                center_hz: Some(center_hz),
                ..DeviceSettings::default()
            },
        }
    }

    fn trunk(node: &str, color_code: Option<u16>, channels: &[(u16, u64)]) -> WorkspaceTrunk {
        WorkspaceTrunk {
            node: node.to_string(),
            color_code,
            channels: channels
                .iter()
                .map(|(lcn, freq_hz)| TrunkChannelEntry {
                    lcn: *lcn,
                    freq_hz: *freq_hz,
                })
                .collect(),
        }
    }

    #[test]
    fn a_retired_decoder_is_dropped_and_the_rest_loads() {
        let stored = serde_json::json!({
            "version": WORKSPACE_STATE_VERSION,
            "channels": [
                {
                    "node": "gone",
                    "settings": {
                        "frequency_hz": 433_920_000.0,
                        "params": { "type": "subghz", "settings": { "modulation": "ook" } }
                    }
                },
                serde_json::to_value(channel("kept", 145_500_000.0)).expect("channel"),
            ],
        });
        let state: WorkspaceState = serde_json::from_value(stored).expect("loads");
        assert!(state.channel("gone").is_none());
        assert_eq!(state.channel("kept"), Some(&channel("kept", 145_500_000.0)));
    }

    #[test]
    fn a_plan_saved_under_a_dmr_colour_code_loads_beside_a_p25_nac() {
        let stored = serde_json::json!({
            "version": WORKSPACE_STATE_VERSION,
            "trunks": [
                { "node": "dmr", "color_code": 3, "channels": [{ "lcn": 17, "freq_hz": 451_012_500 }] },
                { "node": "p25", "color_code": 0x4D2, "channels": [{ "lcn": 0x1234, "freq_hz": 851_068_750 }] },
            ],
        });
        let state: WorkspaceState = serde_json::from_value(stored).expect("loads");
        assert_eq!(
            state.trunk("dmr", Some(3)),
            Some(&trunk("dmr", Some(3), &[(17, 451_012_500)]))
        );
        assert_eq!(
            state.trunk("p25", Some(0x4D2)),
            Some(&trunk("p25", Some(0x4D2), &[(0x1234, 851_068_750)]))
        );
    }

    #[test]
    fn validate_refuses_what_a_patch_would_refuse() {
        let mut state = WorkspaceState::new();
        state.merge(vec![device("radio", 100e6)]);
        state.merge_channels(vec![channel("voice", 145_500_000.0)]);
        state.merge_trunks(vec![trunk("sys", Some(3), &[(17, 451_012_500)])]);
        assert_eq!(state.validate(), Ok(()));

        let mut zero = state.clone();
        zero.trunks[0].channels[0].freq_hz = 0;
        assert!(zero.validate().is_err());

        let plan: Vec<(u16, u64)> = (0..=MAX_TRUNK_CHANNEL_MAP as u16)
            .map(|lcn| (lcn, 451_000_000))
            .collect();
        let mut long = state.clone();
        long.trunks = vec![trunk("sys", Some(3), &plan)];
        assert!(long.validate().is_err());

        let mut unnamed = state.clone();
        unnamed.merge(vec![device("", 100e6)]);
        assert!(unnamed.validate().is_err());

        let mut crowded = state.clone();
        crowded.recording_arrays = (0..=MAX_NODES).map(|n| format!("a{n}")).collect();
        assert!(crowded.validate().is_err());

        let mut squelched = state;
        squelched.channels[0].settings.squelch = crate::Squelch::Manual {
            level_db: f32::INFINITY,
        };
        assert!(squelched.validate().is_err());
    }

    #[test]
    fn validate_refuses_a_blanker_threshold_that_would_not_read_back() {
        let mut state = WorkspaceState::new();
        state.merge_channels(vec![channel("voice", 145_500_000.0)]);
        let mut document = serde_json::to_value(&state).expect("json");
        document["channels"][0]["settings"]["blanker"] = serde_json::json!({"threshold": 1e300});

        let read: WorkspaceState = serde_json::from_value(document).expect("state");

        assert!(read.validate().is_err());
    }

    #[test]
    fn validate_refuses_an_array_tune_its_node_refuses() {
        let mut state = WorkspaceState::new();
        state.put_array("array", tune(100_000_000.0, 10.0));
        assert_eq!(state.validate(), Ok(()));

        state.put_array("array", tune(100_000_000.0, 1e6));
        assert!(state.validate().is_err());
    }

    #[test]
    fn a_learned_channel_plan_survives_a_restart() {
        let mut state = WorkspaceState::new();
        state.merge_trunks(vec![trunk("sys", Some(3), &[(17, 451_012_500)])]);

        assert_eq!(
            state.trunk("sys", Some(3)).map(|held| held.channels.len()),
            Some(1)
        );
    }

    #[test]
    fn each_site_keeps_its_own_channel_plan() {
        let mut state = WorkspaceState::new();
        state.merge_trunks(vec![
            trunk("sys", Some(3), &[(17, 451_012_500)]),
            trunk("sys", Some(7), &[(17, 452_500_000)]),
        ]);

        assert_eq!(
            state
                .trunk("sys", Some(3))
                .map(|held| held.channels[0].freq_hz),
            Some(451_012_500)
        );
        assert_eq!(
            state
                .trunk("sys", Some(7))
                .map(|held| held.channels[0].freq_hz),
            Some(452_500_000),
            "a neighbouring site overwrote this one's plan"
        );
    }

    #[test]
    fn a_replanned_channel_replaces_the_frequency_it_used_to_have() {
        let mut state = WorkspaceState::new();
        state.merge_trunks(vec![trunk("sys", Some(3), &[(17, 451_012_500)])]);
        state.merge_trunks(vec![trunk(
            "sys",
            Some(3),
            &[(17, 451_050_000), (2, 451_000_000)],
        )]);

        let held = state.trunk("sys", Some(3)).expect("the plan");
        assert_eq!(held.channels.len(), 2);
        assert_eq!(held.channels[0].lcn, 2, "the plan was left unsorted");
        assert_eq!(held.channels[1].freq_hz, 451_050_000);
    }

    #[test]
    fn a_newly_learned_plan_is_written_down_in_channel_order() {
        let mut state = WorkspaceState::new();
        state.merge_trunks(vec![trunk(
            "sys",
            Some(3),
            &[(17, 451_050_000), (2, 451_000_000)],
        )]);

        let held = state.trunk("sys", Some(3)).expect("the plan");
        let order: Vec<u16> = held.channels.iter().map(|channel| channel.lcn).collect();
        assert_eq!(order, vec![2, 17]);
    }

    #[test]
    fn a_system_that_learned_nothing_is_not_written_down() {
        let mut state = WorkspaceState::new();
        state.merge_trunks(vec![trunk("sys", Some(3), &[])]);

        assert!(state.trunks.is_empty());
    }

    #[test]
    fn a_deleted_system_takes_its_channel_plan_with_it() {
        let mut state = WorkspaceState::new();
        state.merge_trunks(vec![trunk("sys", Some(3), &[(17, 451_012_500)])]);

        state.retain_nodes(|node| node != "sys");

        assert!(state.trunks.is_empty());
    }

    #[test]
    fn merge_keeps_unobserved_nodes() {
        let mut state = WorkspaceState::new();
        state.merge(vec![device("a", 100.0), device("b", 200.0)]);
        state.merge_channels(vec![channel("a1", 145_000_000.0)]);

        state.merge(vec![device("a", 101.0)]);
        state.merge_channels(vec![channel("a1", 146_000_000.0)]);

        assert_eq!(state.devices.len(), 2);
        assert_eq!(state.device("a").unwrap().settings.center_hz, Some(101.0));
        assert_eq!(
            state.channel("a1").unwrap().settings.frequency_hz,
            146_000_000.0
        );
        assert_eq!(state.device("b").unwrap().settings.center_hz, Some(200.0));
    }

    #[test]
    fn a_channel_is_held_whether_or_not_a_radio_carries_it() {
        let mut state = WorkspaceState::new();
        state.put_channel("a1", channel("a1", 433_920_000.0).settings);

        assert!(state.devices.is_empty());
        assert_eq!(
            state.channel("a1").unwrap().settings.frequency_hz,
            433_920_000.0
        );
    }

    #[test]
    fn retain_nodes_forgets_deleted_ones() {
        let mut state = WorkspaceState::new();
        state.merge(vec![device("a", 100.0), device("b", 200.0)]);
        state.merge_channels(vec![
            channel("a1", 145_000_000.0),
            channel("a2", 146_000_000.0),
        ]);

        state.retain_nodes(|node| node != "b" && node != "a2");

        assert_eq!(state.devices.len(), 1);
        assert_eq!(state.channels.len(), 1);
        assert!(state.channel("a2").is_none());
    }

    #[test]
    fn an_array_set_recording_is_kept_until_its_node_goes() {
        let mut state = WorkspaceState::new();
        assert!(state.set_array_recording("north", true));
        assert!(!state.set_array_recording("north", true));
        let json = serde_json::to_string(&state).expect("json");
        let back: WorkspaceState = serde_json::from_str(&json).expect("state");
        assert!(back.records_array("north"));
        state.retain_nodes(|node| node != "north");
        assert!(!state.records_array("north"));
    }

    #[test]
    fn a_foreign_version_reads_as_empty() {
        let mut state = WorkspaceState::new();
        state.merge(vec![device("a", 100.0)]);
        state.version = WORKSPACE_STATE_VERSION + 1;

        assert!(state.current().devices.is_empty());
    }

    #[test]
    fn a_state_written_as_a_sequence_is_refused() {
        assert!(serde_json::from_str::<WorkspaceState>("[1, [], []]").is_err());
        let sequenced_device = r#"{"version": 1, "devices": [["radio", {}]]}"#;
        assert!(serde_json::from_str::<WorkspaceState>(sequenced_device).is_err());
    }

    #[test]
    fn an_offset_from_the_old_shape_comes_back_as_the_frequency_it_was_hearing() {
        let stored = r#"{
            "version": 1,
            "devices": [{
                "node": "radio",
                "settings": {"center_hz": 145000000.0},
                "channels": [{
                    "node": "voice",
                    "settings": {
                        "offset_hz": 500000.0,
                        "params": {"type": "nfm", "settings": {}}
                    }
                }]
            }]
        }"#;

        let state: WorkspaceState = serde_json::from_str(stored).expect("the stored state");

        assert_eq!(state.version, WORKSPACE_STATE_VERSION);
        assert_eq!(
            state.channel("voice").unwrap().settings.frequency_hz,
            145_500_000.0
        );
        assert_eq!(
            state.device("radio").unwrap().settings.center_hz,
            Some(145_000_000.0)
        );
    }

    #[test]
    fn a_current_document_is_read_as_it_stands() {
        let mut state = WorkspaceState::new();
        state.put_channel("voice", channel("voice", 433_920_000.0).settings);
        let json = serde_json::to_string(&state).expect("serialised state");

        let read: WorkspaceState = serde_json::from_str(&json).expect("the stored state");

        assert_eq!(read, state);
    }

    fn tune(center_hz: f64, gain_db: f64) -> ArrayTune {
        ArrayTune {
            center_hz,
            gain: crate::array::ArrayGain::Manual { db: gain_db },
            trim_db: Vec::new(),
        }
    }

    #[test]
    fn an_array_keeps_its_dial_across_a_save() {
        let mut state = WorkspaceState::new();
        state.put_array("array", tune(433_920_000.0, 20.0));
        state.put_array("array", tune(434_000_000.0, 25.0));

        let json = serde_json::to_value(&state).expect("serialised state");
        let read: WorkspaceState = serde_json::from_value(json.clone()).expect("stored state");

        assert_eq!(json["arrays"][0]["node"], "array");
        assert_eq!(read.arrays.len(), 1);
        assert_eq!(read.array("array"), Some(&state.arrays[0]));
        assert_eq!(
            read.array("array").map(|a| a.tune.center_hz),
            Some(434_000_000.0)
        );
    }

    #[test]
    fn a_state_without_arrays_loads_and_writes_none() {
        let state: WorkspaceState =
            serde_json::from_str(r#"{"version":2,"devices":[],"channels":[]}"#).expect("state");
        assert!(state.arrays.is_empty());
        let json = serde_json::to_value(&state).expect("serialised state");
        assert!(json.get("arrays").is_none());
    }

    #[test]
    fn a_deleted_array_takes_its_dial_with_it() {
        let mut state = WorkspaceState::new();
        state.put_array("array", tune(100_000_000.0, 10.0));
        state.put_array("kept", tune(100_000_000.0, 10.0));

        state.retain_nodes(|node| node != "array");

        assert!(state.array("array").is_none());
        assert!(state.array("kept").is_some());
    }
}
