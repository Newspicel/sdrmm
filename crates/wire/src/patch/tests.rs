use super::*;
use crate::{
    CallGate, DeviceBackend, EventKind,
    channel::ChannelSettings,
    decode::test_kinds,
    filter::{EventFilterNode, MAX_FILTER_IDS},
    network::NetworkExportNode,
};

fn ports_for(kind: &str) -> Vec<PortSpec> {
    if processors::NAMES.contains(&kind) {
        return processors::body(kind).ports(None);
    }
    NodeKind::parse(kind).map_or_default(NodeKind::ports)
}

fn node(id: &str, body: NodeBody) -> PatchNode {
    PatchNode {
        id: id.to_owned(),
        body,
        position: Position { x: 0.0, y: 0.0 },
        size: None,
        label: None,
    }
}

fn channel(id: &str, ty: &str) -> PatchNode {
    node(
        id,
        NodeBody::Channel(ChannelNode {
            channel_type: ty.to_owned(),
            tuning_locked: false,
            audio: Default::default(),
        }),
    )
}

fn edge(from: (&str, &str), to: (&str, &str)) -> PatchEdge {
    PatchEdge {
        from: PortRef {
            node: from.0.to_owned(),
            port: from.1.to_owned(),
        },
        to: PortRef {
            node: to.0.to_owned(),
            port: to.1.to_owned(),
        },
    }
}

fn refused(from: (&str, &str), to: (&str, &str), refusal: Refusal) -> PatchError {
    PatchError::Refused {
        edge: Box::new(edge(from, to)),
        refusal,
    }
}

fn descriptors() -> Vec<ChannelDescriptor> {
    vec![
        ChannelDescriptor {
            type_id: "probe_voice".to_owned(),
            name: "Voice".to_owned(),
            bandwidth_hz: 12_500.0,
            input_rate_hz: 48_000.0,
            emits: vec![test_kinds::TEXT],
            calls: Some(CallGate::Squelch),
            ..ChannelDescriptor::default()
        },
        ChannelDescriptor {
            type_id: "probe_station".to_owned(),
            name: "Station".to_owned(),
            bandwidth_hz: 2_000_000.0,
            input_rate_hz: 2_000_000.0,
            has_audio: false,
            emits: vec![test_kinds::STATION],
            ..ChannelDescriptor::default()
        },
        ChannelDescriptor {
            type_id: "probe_dv".to_owned(),
            name: "DV".to_owned(),
            bandwidth_hz: 12_500.0,
            input_rate_hz: 48_000.0,
            emits: vec![EventKind::DV],
            calls: Some(CallGate::Frames),
            ..ChannelDescriptor::default()
        },
    ]
}

#[test]
fn a_channel_offers_events_when_it_emits_or_gates_calls() {
    let events = |descriptor: &ChannelDescriptor| {
        channel_ports(descriptor)
            .into_iter()
            .find(|port| port.port_type == PortType::Events)
            .map(|port| port.payload.kinds())
    };
    let analog = ChannelDescriptor {
        type_id: "probe_am".to_owned(),
        calls: Some(CallGate::Squelch),
        ..ChannelDescriptor::default()
    };
    let silent = ChannelDescriptor {
        type_id: "scope".to_owned(),
        has_audio: true,
        ..ChannelDescriptor::default()
    };
    let only = |kinds: &[EventKind]| kinds.iter().cloned().collect::<crate::KindSet>();
    let voice = &descriptors()[0];
    assert_eq!(
        events(voice),
        Some(only(&[test_kinds::TEXT, EventKind::CALL]))
    );
    assert_eq!(
        events(&descriptors()[1]),
        Some(only(&[test_kinds::STATION]))
    );
    assert_eq!(events(&analog), Some(only(&[EventKind::CALL])));
    assert_eq!(events(&silent), None);
}

#[test]
fn an_event_filter_passes_events_through_and_bounds_its_lists() {
    let ports = ports_for("event_filter");
    assert_eq!(ports.len(), 2);
    assert!(
        ports
            .iter()
            .any(|p| p.direction == PortDirection::In && p.port_type == PortType::Events)
    );
    assert!(
        ports
            .iter()
            .any(|p| p.direction == PortDirection::Out && p.port_type == PortType::Events)
    );

    let graph = PatchGraph {
        nodes: vec![node(
            "filter",
            NodeBody::EventFilter(EventFilterNode {
                kinds: vec![crate::EventKind::CALL],
                ..EventFilterNode::default()
            }),
        )],
        edges: Vec::new(),
    };
    assert!(graph.validate().is_ok());

    let mut invalid = graph;
    let NodeBody::EventFilter(settings) = &mut invalid.nodes[0].body else {
        panic!("event filter node");
    };
    settings.talkgroups = vec![0; MAX_FILTER_IDS + 1];
    assert_eq!(
        invalid.validate(),
        Err(PatchError::NodeSettings("filter".to_owned()))
    );
}

#[test]
fn a_channel_can_reach_an_event_output_through_a_filter() {
    let graph = PatchGraph {
        nodes: vec![
            channel("probe_dv", "probe_dv"),
            node("filter", NodeBody::EventFilter(EventFilterNode::default())),
            node(
                "output",
                NodeBody::EventOutput(EventOutputNode {
                    message: String::new(),
                    target: crate::EventOutputTarget::Webhook {
                        account: "a1".to_owned(),
                        format: crate::WebhookFormat::Discord,
                    },
                }),
            ),
        ],
        edges: vec![
            edge(("probe_dv", "events"), ("filter", "events")),
            edge(("filter", "events"), ("output", "events")),
        ],
    };
    assert!(graph.validate_against(&descriptors()).is_ok());
}

fn workspace() -> PatchGraph {
    PatchGraph {
        nodes: vec![
            node("dev", NodeBody::Device(DeviceNode::default())),
            node("scope", NodeBody::Scope),
            channel("ch", "probe_voice"),
            node("spk", NodeBody::Speaker(crate::SpeakerNode::default())),
        ],
        edges: vec![
            edge(("dev", "iq"), ("scope", "iq")),
            edge(("dev", "iq"), ("ch", "iq")),
            edge(("ch", "audio"), ("spk", "audio")),
        ],
    }
}

#[test]
fn topology_ignores_where_a_face_sits_and_what_it_is_called() {
    let graph = workspace();
    let mut moved = graph.clone();
    moved.nodes[0].position = Position { x: 900.0, y: -40.0 };
    moved.nodes[0].size = Some(Size { w: 500.0, h: 320.0 });
    moved.nodes[1].label = Some("Tower".to_owned());
    assert!(graph.same_topology(&moved));

    let mut rewired = graph.clone();
    rewired.edges.pop();
    assert!(!graph.same_topology(&rewired));

    let mut fewer = graph.clone();
    fewer.nodes.pop();
    assert!(!graph.same_topology(&fewer));

    let mut retyped = graph.clone();
    retyped.nodes[1].body = NodeBody::Channel(ChannelNode {
        channel_type: "probe_am".to_owned(),
        tuning_locked: false,
        audio: Default::default(),
    });
    assert!(!graph.same_topology(&retyped));

    let mut renamed = graph.clone();
    renamed.nodes[2].id = "spk2".to_owned();
    assert!(!graph.same_topology(&renamed));
}

#[test]
fn node_body_is_adjacently_tagged_and_flattened_onto_the_node() {
    let json = serde_json::to_value(channel("ch", "probe_voice")).unwrap();
    assert_eq!(json["id"], "ch");
    assert_eq!(json["kind"], "channel");
    assert_eq!(json["data"]["channel_type"], "probe_voice");
    assert!(json.get("size").is_none());
    assert!(json.get("label").is_none());

    let scope = serde_json::to_value(node("s", NodeBody::Scope)).unwrap();
    assert_eq!(scope["kind"], "scope");
    assert!(scope.get("data").is_none());

    let back: PatchNode = serde_json::from_value(scope).unwrap();
    assert_eq!(back.body, NodeBody::Scope);
}

#[test]
fn a_device_node_saved_before_the_frequency_lock_existed_still_loads_unlocked() {
    let stored = r#"{"id":"dev","kind":"device","data":{"device":{"backend":"rtlsdr"}},"position":{"x":0.0,"y":0.0}}"#;
    let back: PatchNode = serde_json::from_str(stored).expect("an older device node parses");
    let NodeBody::Device(device) = back.body else {
        panic!("the node is still a device");
    };
    assert!(!device.tuning_locked(0));

    let locked = NodeBody::Device(DeviceNode {
        device: device.device,
        locked_streams: vec![1],
        split_tuning: false,
        stopped: false,
        radio_use: crate::RadioUse::Receive,
        waiting: false,
    });
    let json = serde_json::to_string(&locked).expect("serialize the body");
    let NodeBody::Device(back) =
        serde_json::from_str::<NodeBody>(&json).expect("the lock survives a round trip")
    else {
        panic!("the node is still a device");
    };
    assert!(!back.tuning_locked(0), "only the named stream is held");
    assert!(back.tuning_locked(1));
}

#[test]
fn a_device_node_receives_unless_told_otherwise_and_saves_only_a_change() {
    let stored = r#"{"id":"dev","kind":"device","data":{},"position":{"x":0.0,"y":0.0}}"#;
    let back: PatchNode = serde_json::from_str(stored).expect("an older device node parses");
    let NodeBody::Device(device) = &back.body else {
        panic!("the node is still a device");
    };
    assert_eq!(device.radio_use, crate::RadioUse::Receive);
    let json = serde_json::to_value(&back).expect("serialize");
    assert!(json["data"].get("radio_use").is_none());

    let both = NodeBody::Device(DeviceNode {
        radio_use: crate::RadioUse::Both,
        ..DeviceNode::default()
    });
    let json = serde_json::to_value(&both).expect("serialize");
    assert_eq!(json["data"]["radio_use"], "both");
}

#[test]
fn a_channel_node_saved_before_the_frequency_lock_existed_still_loads_unlocked() {
    let stored = r#"{"id":"ch","kind":"channel","data":{"channel_type":"probe_voice"},"position":{"x":0.0,"y":0.0}}"#;
    let back: PatchNode = serde_json::from_str(stored).expect("an older channel node parses");
    let NodeBody::Channel(channel) = back.body else {
        panic!("the node is still a channel");
    };
    assert!(!channel.tuning_locked);

    let locked = NodeBody::Channel(ChannelNode {
        channel_type: channel.channel_type,
        tuning_locked: true,
        audio: Default::default(),
    });
    let json = serde_json::to_string(&locked).expect("serialize the body");
    assert_eq!(
        serde_json::from_str::<NodeBody>(&json).expect("the lock survives a round trip"),
        locked
    );
}

#[test]
fn a_workspace_validates_structurally_and_against_the_registry() {
    let graph = workspace();
    graph.validate().expect("structurally valid");
    graph
        .validate_against(&descriptors())
        .expect("valid against the registry");
}

#[test]
fn an_unknown_channel_type_is_refused_only_against_the_registry() {
    let mut graph = workspace();
    graph.nodes[2] = channel("ch", "telefax");
    graph.validate().expect("structure alone cannot know");
    assert_eq!(
        graph.validate_against(&descriptors()),
        Err(PatchError::ChannelType("telefax".to_owned()))
    );
}

#[test]
fn an_unknown_channel_type_passes_where_the_stored_patch_holds_it() {
    let mut held = workspace();
    held.nodes[2] = channel("ch", "telefax");
    let refused: Result<(), PatchError> = Err(PatchError::ChannelType("telefax".to_owned()));

    let mut moved = held.clone();
    moved.nodes[0].position.x += 10.0;
    assert_eq!(moved.validate_beside(&descriptors(), &[&held]), Ok(()));

    assert_eq!(
        held.validate_beside(&descriptors(), &[&workspace()]),
        refused,
        "a retype is new"
    );
    let mut added = held.clone();
    added.nodes.push(channel("ch2", "telefax"));
    assert_eq!(added.validate_beside(&descriptors(), &[&held]), refused);
}

#[test]
fn wires_on_an_unloaded_processor_wait_for_its_plugin() {
    let lane = edge(("wall", "echo"), ("scope", "iq"));
    let ghost = edge(("wall", "echo"), ("ghost", "iq"));
    let mut graph = PatchGraph {
        nodes: vec![
            node("wall", processors::body("probe_wall")),
            node("scope", NodeBody::Scope),
        ],
        edges: vec![lane.clone()],
    };
    assert_eq!(graph.validate(), Ok(()));
    let (_, drawn) = resolve::compile_draft(&graph, &ResolveCtx::default());
    assert_eq!(drawn.len(), 1, "it carries nothing meanwhile");

    let mut added = graph.clone();
    added.edges.push(edge(("wall", "guess"), ("scope", "iq")));
    assert_eq!(graph.validate_beside(&[], &[&graph]), Ok(()));
    assert!(matches!(
        added.validate_beside(&[], &[&graph]),
        Err(PatchError::UnknownPort(_))
    ));

    graph.edges.push(ghost.clone());
    let dropped: Vec<PatchEdge> = resolve::refused(&graph, &ResolveCtx::default())
        .into_iter()
        .map(|wire| wire.edge)
        .collect();
    assert_eq!(dropped, [ghost]);

    graph.edges = vec![lane];
    graph.nodes[0].body = processors::body("stitch");
    assert!(matches!(graph.validate(), Err(PatchError::UnknownPort(_))));
}

#[test]
fn a_dmr_trunk_system_takes_its_own_radio_before_a_control_frequency() {
    let wired = |control_hz| {
        PatchGraph {
            nodes: vec![
                node("radio", NodeBody::Device(DeviceNode::default())),
                node(
                    "system",
                    NodeBody::Trunk(TrunkNode {
                        control_hz,
                        ..TrunkNode::default()
                    }),
                ),
            ],
            edges: vec![edge(("radio", "iq"), ("system", "iq"))],
        }
        .validate()
    };

    wired(Some(451_000_000)).expect("a control channel anyone could tune");
    wired(None).expect("the wire comes first, the control channel is named after it");
    assert_eq!(
        wired(Some(0)),
        Err(PatchError::NodeSettings("system".to_owned())),
        "a control channel at nowhere was accepted"
    );
}

#[test]
fn a_dmr_trunk_system_refuses_a_channel_search_it_cannot_run() {
    let searching = |ranges: Vec<TrunkSearchRange>| {
        PatchGraph {
            nodes: vec![node(
                "system",
                NodeBody::Trunk(TrunkNode {
                    discovery: TrunkDiscovery {
                        enabled: true,
                        ranges,
                        max_probes: 4,
                    },
                    ..TrunkNode::default()
                }),
            )],
            edges: Vec::new(),
        }
        .validate()
    };

    searching(vec![TrunkSearchRange {
        start_hz: 451_000_000,
        end_hz: 451_500_000,
        step_hz: 12_500,
    }])
    .expect("a range the search can hold");
    assert_eq!(
        searching(vec![TrunkSearchRange {
            start_hz: 450_000_000,
            end_hz: 460_000_000,
            step_hz: 12_500,
        }]),
        Err(PatchError::NodeSettings("system".to_owned())),
        "a range wider than the search can hold was accepted"
    );
    assert_eq!(
        searching(vec![TrunkSearchRange {
            start_hz: 451_500_000,
            end_hz: 451_000_000,
            step_hz: 12_500,
        }]),
        Err(PatchError::NodeSettings("system".to_owned()))
    );
    assert_eq!(
        searching(vec![TrunkSearchRange {
            start_hz: 451_000_000,
            end_hz: 451_100_000,
            step_hz: 500,
        }]),
        Err(PatchError::NodeSettings("system".to_owned()))
    );
}

#[test]
fn a_trunk_system_refuses_a_voice_key_that_is_not_hex() {
    let keyed = |key: &str| {
        PatchGraph {
            nodes: vec![node(
                "system",
                NodeBody::Trunk(TrunkNode {
                    keys: vec![crate::VoiceKey {
                        key_id: 137,
                        key: key.to_owned(),
                    }],
                    ..TrunkNode::default()
                }),
            )],
            edges: Vec::new(),
        }
        .validate()
    };

    keyed("58FFA35A8C").expect("a hex key");
    for refused in ["", "58FFA35A8G", &"A".repeat(65)] {
        assert_eq!(
            keyed(refused),
            Err(PatchError::NodeSettings("system".to_owned())),
            "{refused:?} was accepted"
        );
    }
}

#[test]
fn a_dmr_trunk_system_refuses_a_channel_plan_it_cannot_use() {
    let planned = |channel_map: Vec<TrunkChannelEntry>| {
        PatchGraph {
            nodes: vec![node(
                "system",
                NodeBody::Trunk(TrunkNode {
                    channel_map,
                    ..TrunkNode::default()
                }),
            )],
            edges: Vec::new(),
        }
        .validate()
    };

    planned(vec![TrunkChannelEntry {
        lcn: 17,
        freq_hz: 451_012_500,
    }])
    .expect("a channel anyone could tune");
    assert_eq!(
        planned(vec![TrunkChannelEntry {
            lcn: 17,
            freq_hz: 0,
        }]),
        Err(PatchError::NodeSettings("system".to_owned()))
    );
    planned(vec![TrunkChannelEntry {
        lcn: 0x1234,
        freq_hz: 851_068_750,
    }])
    .expect("a channel number past twelve bits, as P25 names them");
}

#[test]
fn an_event_output_accepts_decoder_and_completed_call_events() {
    let output = node(
        "output",
        NodeBody::EventOutput(EventOutputNode {
            message: String::new(),
            target: crate::EventOutputTarget::Webhook {
                account: "a1".to_owned(),
                format: crate::WebhookFormat::Discord,
            },
        }),
    );
    let calls = PatchGraph {
        nodes: vec![
            node("system", NodeBody::Trunk(TrunkNode::default())),
            output.clone(),
        ],
        edges: vec![edge(("system", "events"), ("output", "events"))],
    };
    calls.validate().expect("completed calls");

    let decoded = PatchGraph {
        nodes: vec![channel("carrier", "probe_dv"), output],
        edges: vec![edge(("carrier", "events"), ("output", "events"))],
    };
    decoded.validate().expect("decoded events");
}

#[test]
fn network_export_requires_a_bounded_host_and_nonzero_port() {
    let mut graph = PatchGraph {
        nodes: vec![node(
            "net",
            NodeBody::NetworkExport(NetworkExportNode::default()),
        )],
        edges: Vec::new(),
    };
    graph.validate().expect("default destination");

    let NodeBody::NetworkExport(export) = &mut graph.nodes[0].body else {
        panic!("network export node");
    };
    export.settings.address = "localhost:0".to_owned();
    assert_eq!(
        graph.validate(),
        Err(PatchError::NodeSettings("net".to_owned()))
    );

    let NodeBody::NetworkExport(export) = &mut graph.nodes[0].body else {
        panic!("network export node");
    };
    export.settings.address = "[::1]:7355".to_owned();
    graph.validate().expect("IPv6 destination");
}

#[test]
fn a_network_sink_takes_a_radio_or_a_channel_but_not_both() {
    let graph = |edges: Vec<PatchEdge>| PatchGraph {
        nodes: vec![
            node("dev", NodeBody::Device(DeviceNode::default())),
            channel("ch", "probe_voice"),
            node("net", NodeBody::NetworkExport(NetworkExportNode::default())),
        ],
        edges,
    };

    graph(vec![edge(("dev", "iq"), ("net", "iq"))])
        .validate()
        .expect("a radio's IQ");
    graph(vec![edge(("ch", "baseband"), ("net", "baseband"))])
        .validate()
        .expect("a channel's baseband");
    assert_eq!(
        graph(vec![
            edge(("dev", "iq"), ("net", "iq")),
            edge(("ch", "baseband"), ("net", "baseband")),
        ])
        .validate(),
        Err(refused(
            ("ch", "baseband"),
            ("net", "baseband"),
            Refusal::Group
        ))
    );
}

#[test]
fn a_recorder_takes_every_channel_wired_into_it() {
    let graph = PatchGraph {
        nodes: vec![
            channel("a", "probe_voice"),
            channel("b", "probe_voice"),
            node("files", NodeBody::Recorder(RecorderNode::default())),
        ],
        edges: vec![
            edge(("a", "baseband"), ("files", "baseband")),
            edge(("b", "baseband"), ("files", "baseband")),
        ],
    };
    graph
        .validate_against(&descriptors())
        .expect("a recorder fans channels in");
}

#[test]
fn a_recorder_takes_a_radio_or_channels_but_not_both() {
    let graph = PatchGraph {
        nodes: vec![
            node("dev", NodeBody::Device(DeviceNode::default())),
            channel("ch", "probe_voice"),
            node("rec", NodeBody::Recorder(RecorderNode::default())),
        ],
        edges: vec![
            edge(("dev", "iq"), ("rec", "iq")),
            edge(("ch", "baseband"), ("rec", "baseband")),
        ],
    };
    assert_eq!(
        graph.validate(),
        Err(refused(
            ("ch", "baseband"),
            ("rec", "baseband"),
            Refusal::Group
        ))
    );
}

#[test]
fn a_recorder_holds_a_pre_roll_the_engine_can_afford() {
    let graph = |seconds: u32| PatchGraph {
        nodes: vec![
            node("dev", NodeBody::Device(DeviceNode::default())),
            node(
                "rec",
                NodeBody::Recorder(RecorderNode {
                    recording: false,
                    pre_roll_s: seconds,
                }),
            ),
        ],
        edges: vec![edge(("dev", "iq"), ("rec", "iq"))],
    };
    for allowed in [0, crate::DEFAULT_PRE_ROLL_S, crate::MAX_PRE_ROLL_S] {
        graph(allowed).validate().expect("a pre-roll it can hold");
    }
    assert_eq!(
        graph(crate::MAX_PRE_ROLL_S + 1).validate(),
        Err(PatchError::NodeSettings("rec".to_owned()))
    );
}

#[test]
fn a_dmr_trunk_system_takes_a_radio_and_hands_out_events() {
    let graph = PatchGraph {
        nodes: vec![
            node("radio", NodeBody::Device(DeviceNode::default())),
            node("system", NodeBody::Trunk(TrunkNode::default())),
            node("log", NodeBody::DecoderLog(Default::default())),
        ],
        edges: vec![
            edge(("radio", "iq"), ("system", "iq")),
            edge(("system", "events"), ("log", "events")),
        ],
    };
    graph.validate().expect("matching wire names");

    let carrier = PatchGraph {
        nodes: vec![
            channel("carrier", "probe_dv"),
            node("system", NodeBody::Trunk(TrunkNode::default())),
        ],
        edges: vec![edge(("carrier", "events"), ("system", "events"))],
    };
    assert_eq!(
        carrier.validate(),
        Err(PatchError::Direction(PortRef {
            node: "system".to_owned(),
            port: "events".to_owned()
        })),
        "a system that decodes for itself took a decoder's events"
    );
}

#[test]
fn a_conditional_port_is_refused_on_a_type_that_lacks_it() {
    let mut graph = workspace();
    graph.nodes[2] = channel("ch", "probe_station");
    let err = graph.validate_against(&descriptors()).unwrap_err();
    assert_eq!(
        err,
        PatchError::UnknownPort(PortRef {
            node: "ch".to_owned(),
            port: "audio".to_owned()
        })
    );
}

#[test]
fn edges_must_name_real_ports_of_matching_type_and_direction() {
    let mut wrong_type = workspace();
    wrong_type.edges.push(edge(("dev", "iq"), ("spk", "audio")));
    assert_eq!(
        wrong_type.validate(),
        Err(PatchError::TypeMismatch {
            from: PortType::Iq,
            to: PortType::Audio
        })
    );

    let mut backwards = workspace();
    backwards.edges = vec![edge(("scope", "iq"), ("dev", "iq"))];
    assert_eq!(
        backwards.validate(),
        Err(PatchError::Direction(PortRef {
            node: "scope".to_owned(),
            port: "iq".to_owned()
        }))
    );

    let mut unknown = workspace();
    unknown.edges = vec![edge(("dev", "iq"), ("scope", "tap"))];
    assert_eq!(
        unknown.validate(),
        Err(PatchError::UnknownPort(PortRef {
            node: "scope".to_owned(),
            port: "tap".to_owned()
        }))
    );

    let mut missing = workspace();
    missing.edges = vec![edge(("ghost", "iq"), ("scope", "iq"))];
    assert_eq!(
        missing.validate(),
        Err(PatchError::UnknownNode("ghost".to_owned()))
    );
}

#[test]
fn a_single_input_takes_one_wire_and_an_output_fans_out() {
    let mut two_devices = workspace();
    two_devices
        .nodes
        .push(node("dev2", NodeBody::Device(DeviceNode::default())));
    two_devices
        .edges
        .push(edge(("dev2", "iq"), ("scope", "iq")));
    assert_eq!(
        two_devices.validate(),
        Err(refused(("dev2", "iq"), ("scope", "iq"), Refusal::OneWire))
    );

    let mut fanned = workspace();
    fanned
        .nodes
        .push(node("rec", NodeBody::Recorder(RecorderNode::default())));
    fanned.edges.push(edge(("dev", "iq"), ("rec", "iq")));
    fanned.validate().expect("iq fans out");
}

#[test]
fn duplicate_wires_and_self_wires_are_refused() {
    let mut duplicate = workspace();
    duplicate.edges.push(edge(("dev", "iq"), ("scope", "iq")));
    assert_eq!(
        duplicate.validate(),
        Err(PatchError::DuplicateEdge(PortRef {
            node: "scope".to_owned(),
            port: "iq".to_owned()
        }))
    );

    let mut loop_back = workspace();
    loop_back.edges = vec![edge(("ch", "audio"), ("ch", "iq"))];
    assert_eq!(
        loop_back.validate(),
        Err(PatchError::SelfEdge("ch".to_owned()))
    );
}

const GUARDED_TRANSFORMS: [&str; 4] =
    ["event_filter", "triangulation", "transcriber", "voice_chat"];

fn type_reaches(from: &NodeTypeInfo, to: &NodeTypeInfo) -> bool {
    from.ports
        .iter()
        .filter(|port| port.direction == PortDirection::Out)
        .any(|out| {
            to.ports.iter().any(|input| {
                input.direction == PortDirection::In
                    && input.port_type != PortType::Transmit
                    && wire_allowed(from, out, to, input)
            })
        })
}

fn kinds_on_a_cycle<'a>(nodes: &[&'a NodeTypeInfo]) -> Vec<&'a str> {
    let count = nodes.len();
    let mut reachable = vec![vec![false; count]; count];
    for (a, row) in reachable.iter_mut().enumerate() {
        for (b, cell) in row.iter_mut().enumerate() {
            *cell = type_reaches(nodes[a], nodes[b]);
        }
    }
    for through in 0..count {
        for from in 0..count {
            for to in 0..count {
                reachable[from][to] |= reachable[from][through] && reachable[through][to];
            }
        }
    }
    (0..count)
        .filter(|&kind| reachable[kind][kind])
        .map(|kind| nodes[kind].kind.as_str())
        .collect()
}

#[test]
fn every_type_level_cycle_runs_through_a_guarded_transform() {
    let catalog = PatchCatalog::build();
    let plain: Vec<&NodeTypeInfo> = catalog
        .nodes
        .iter()
        .filter(|node| !GUARDED_TRANSFORMS.contains(&node.kind.as_str()))
        .collect();
    assert_eq!(kinds_on_a_cycle(&plain), Vec::<&str>::new());
}

#[test]
fn a_rotator_closes_a_loop_only_through_an_event_filter() {
    let catalog = PatchCatalog::build();
    let all: Vec<&NodeTypeInfo> = catalog.nodes.iter().collect();
    assert_eq!(
        kinds_on_a_cycle(&all),
        vec![
            "atlas",
            "event_filter",
            "rotator",
            "aim",
            "spectrometer",
            "triangulation",
            "encoder",
            "transcriber",
            "voice_chat"
        ]
    );
}

#[test]
fn an_encoder_hears_no_contact_an_encoder_completed() {
    let encoder = |id: &str| node(id, NodeBody::Encoder(crate::EncoderNode::default()));
    let graph = PatchGraph {
        nodes: vec![encoder("a"), encoder("b")],
        edges: vec![edge(("a", EVENTS_PORT), ("b", EVENTS_PORT))],
    };
    assert!(matches!(
        graph.validate(),
        Err(PatchError::Refused {
            refusal: Refusal::Takes { .. },
            ..
        })
    ));
    let logged = PatchGraph {
        nodes: vec![
            encoder("a"),
            node("log", NodeBody::DecoderLog(Default::default())),
        ],
        edges: vec![edge(("a", EVENTS_PORT), ("log", EVENTS_PORT))],
    };
    assert_eq!(logged.validate(), Ok(()));
}

#[test]
fn two_voice_chats_bridge_one_way_but_never_loop() {
    let chat = |id: &str| node(id, NodeBody::VoiceChat(crate::VoiceChatNode::default()));
    let bridged = PatchGraph {
        nodes: vec![chat("a"), chat("b")],
        edges: vec![edge(("a", AUDIO_PORT), ("b", AUDIO_PORT))],
    };
    assert_eq!(bridged.validate(), Ok(()));
    let looped = PatchGraph {
        edges: vec![
            edge(("a", AUDIO_PORT), ("b", AUDIO_PORT)),
            edge(("b", AUDIO_PORT), ("a", AUDIO_PORT)),
        ],
        ..bridged
    };
    assert!(matches!(looped.validate(), Err(PatchError::Cycle(_))));
}

#[test]
fn every_audio_input_takes_a_voice() {
    let chat = || NodeBody::VoiceChat(crate::VoiceChatNode::default());
    let into = |source: PatchNode, sink: NodeBody| {
        let graph = PatchGraph {
            nodes: vec![source, node("sink", sink)],
            edges: vec![edge(("src", AUDIO_PORT), ("sink", AUDIO_PORT))],
        };
        match graph.validate() {
            Ok(()) => None,
            Err(PatchError::Refused { refusal, .. }) => Some(refusal.text()),
            Err(other) => panic!("expected a refusal, got {other}"),
        }
    };
    let microphone = || {
        node(
            "src",
            NodeBody::Microphone(crate::MicrophoneNode::default()),
        )
    };
    assert_eq!(into(channel("src", "probe_voice"), chat()), None);
    assert_eq!(into(microphone(), chat()), None);
    assert_eq!(into(node("src", chat()), chat()), None);
    let file = || node("src", NodeBody::AudioFile(crate::AudioFileNode::default()));
    assert_eq!(into(file(), chat()), None);
    let encoder = || NodeBody::Encoder(crate::EncoderNode::default());
    assert_eq!(into(file(), encoder()), None);
    assert_eq!(into(microphone(), encoder()), None);
    assert_eq!(into(node("src", chat()), encoder()), None);
    let speaker = || NodeBody::Speaker(crate::SpeakerNode::default());
    assert_eq!(into(microphone(), speaker()), None);
    assert_eq!(into(node("src", chat()), speaker()), None);
    let recorder = || NodeBody::AudioRecorder(crate::AudioRecorderNode::default());
    assert_eq!(into(microphone(), recorder()), None);
    assert_eq!(into(node("src", chat()), recorder()), None);
}

fn wire_allowed(from: &NodeTypeInfo, out: &PortSpec, to: &NodeTypeInfo, input: &PortSpec) -> bool {
    if out.port_type != input.port_type {
        return false;
    }
    let body = |info: &NodeTypeInfo| {
        let mut body = info.default_body.clone();
        if let NodeBody::Channel(channel) = &mut body {
            channel.channel_type = "probe_station".to_owned();
        }
        body
    };
    let graph = PatchGraph {
        nodes: vec![node("a", body(from)), node("b", body(to))],
        edges: vec![edge(("a", &out.name), ("b", &input.name))],
    };
    !matches!(
        graph.validate(),
        Err(PatchError::Refused {
            refusal: Refusal::Takes { .. },
            ..
        })
    )
}

#[test]
fn every_node_the_palette_offers_round_trips_and_validates_on_its_own() {
    for entry in PatchCatalog::build().nodes {
        let json = serde_json::to_string(&entry.default_body).expect("serialize the body");
        let back: NodeBody = serde_json::from_str(&json).unwrap_or_else(|error| {
            panic!("{} does not survive a round trip: {error}", entry.kind)
        });
        assert_eq!(back.kind(), entry.kind);
        assert_eq!(back, entry.default_body);

        let mut node = node("solo", back);
        match &mut node.body {
            NodeBody::Channel(channel) => channel.channel_type = "probe_voice".to_owned(),
            NodeBody::Processor(processor) => processor.processor_type = "probe_meter".to_owned(),
            _ => {}
        }
        let graph = PatchGraph {
            nodes: vec![node],
            edges: Vec::new(),
        };
        graph
            .validate()
            .unwrap_or_else(|error| panic!("a fresh {} is invalid: {error}", entry.kind));
    }
}

#[test]
fn the_json_the_editor_sends_for_a_fresh_filter_parses() {
    let sent = r#"{
            "id": "filter",
            "position": { "x": 0.0, "y": 0.0 },
            "kind": "event_filter",
            "data": {
                "kinds": [],
                "stations": [],
                "talkgroups": [],
                "radios": [],
                "min_duration_ms": 0
            }
        }"#;

    let parsed: PatchNode = serde_json::from_str(sent).expect("a fresh filter parses");

    assert!(
        matches!(parsed.body, NodeBody::EventFilter(ref f) if f == &EventFilterNode::default())
    );
}

#[test]
fn a_loop_of_wires_is_refused_however_long_it_is() {
    let graph = PatchGraph {
        nodes: vec![
            node("a", NodeBody::EventFilter(EventFilterNode::default())),
            node("b", NodeBody::EventFilter(EventFilterNode::default())),
            node("c", NodeBody::EventFilter(EventFilterNode::default())),
        ],
        edges: vec![
            edge(("a", "events"), ("b", "events")),
            edge(("b", "events"), ("c", "events")),
            edge(("c", "events"), ("a", "events")),
        ],
    };
    assert!(matches!(graph.validate(), Err(PatchError::Cycle(_))));
}

#[test]
fn a_chain_of_filters_is_not_a_loop() {
    let graph = PatchGraph {
        nodes: vec![
            node("a", NodeBody::EventFilter(EventFilterNode::default())),
            node("b", NodeBody::EventFilter(EventFilterNode::default())),
        ],
        edges: vec![edge(("a", "events"), ("b", "events"))],
    };
    assert!(graph.validate().is_ok());
}

#[test]
fn a_radio_takes_a_transmitter_and_only_a_transmitter_feeds_it() {
    let ports = ports_for("device");
    assert!(ports.iter().all(|port| {
        port.direction == PortDirection::Out
            || matches!(port.port_type, PortType::Control | PortType::Transmit)
    }));
    let catalog = PatchCatalog::build();
    let feeders: Vec<&str> = catalog
        .nodes
        .iter()
        .filter(|entry| {
            entry.ports.iter().any(|port| {
                port.direction == PortDirection::Out && port.port_type == PortType::Transmit
            })
        })
        .map(|entry| entry.kind.as_str())
        .collect();
    assert_eq!(feeders, ["transmit", "transmit_array"]);
    let mut retransmit = workspace();
    retransmit
        .nodes
        .push(node("dev2", NodeBody::Device(DeviceNode::default())));
    retransmit.edges.push(edge(("dev", "iq"), ("dev2", "tx")));
    assert_eq!(
        retransmit.validate(),
        Err(PatchError::UnknownPort(PortRef {
            node: "dev2".to_owned(),
            port: "tx".to_owned()
        }))
    );
}

#[test]
fn a_scanner_keeps_its_settings() {
    let body: NodeBody =
        serde_json::from_str(r#"{"kind":"scanner","data":{}}"#).expect("an empty scanner");
    assert_eq!(body, NodeBody::Scanner(ScannerNode::default()));

    let kept = NodeBody::Scanner(ScannerNode {
        settings: crate::ScanSettings {
            mode: crate::ScanMode::All,
            lockouts: vec![227_360_000.0],
            ..crate::ScanSettings::default()
        },
        running: true,
    });
    let json = serde_json::to_string(&kept).expect("serialize");
    assert_eq!(
        serde_json::from_str::<NodeBody>(&json).expect("round trip"),
        kept
    );
}

#[test]
fn a_decoder_log_keeps_its_grouping_and_row_limit() {
    let body: NodeBody =
        serde_json::from_str(r#"{"kind":"decoder_log","data":{}}"#).expect("a plain log");
    assert_eq!(body, NodeBody::DecoderLog(DecoderLogNode::default()));

    let grouped: NodeBody =
        serde_json::from_str(r#"{"kind":"decoder_log","data":{"group":"station","limit":2000}}"#)
            .expect("a grouped log");
    assert_eq!(
        grouped,
        NodeBody::DecoderLog(DecoderLogNode {
            group: Some(crate::LogGroupKey::Station),
            limit: Some(2000),
        })
    );
}

#[test]
fn a_scanner_owns_the_one_decoder_its_wire_runs_into() {
    let mut driven = workspace();
    driven
        .nodes
        .push(node("scan", NodeBody::Scanner(ScannerNode::default())));
    driven
        .edges
        .push(edge(("scan", "control"), ("ch", "control")));
    driven.validate().expect("a scanner drives a decoder");

    let mut backwards = driven.clone();
    backwards.edges = vec![edge(("ch", "control"), ("scan", "control"))];
    assert_eq!(
        backwards.validate(),
        Err(PatchError::Direction(PortRef {
            node: "ch".to_owned(),
            port: "control".to_owned()
        }))
    );

    let mut a_radio = driven.clone();
    a_radio
        .nodes
        .push(node("dev2", NodeBody::Device(DeviceNode::default())));
    a_radio
        .edges
        .push(edge(("scan", "control"), ("dev2", "control")));
    assert!(
        matches!(a_radio.validate(), Err(PatchError::Refused { .. })),
        "a radio is swept through its decoders, never directly"
    );

    let mut two_decoders = driven.clone();
    two_decoders.nodes.push(channel("ch2", "probe_am"));
    two_decoders
        .edges
        .push(edge(("scan", "control"), ("ch2", "control")));
    assert_eq!(
        two_decoders.validate(),
        Err(refused(
            ("scan", "control"),
            ("ch2", "control"),
            Refusal::OneTarget
        ))
    );

    let mut two_scanners = driven.clone();
    two_scanners
        .nodes
        .push(node("scan2", NodeBody::Scanner(ScannerNode::default())));
    two_scanners
        .edges
        .push(edge(("scan2", "control"), ("ch", "control")));
    assert_eq!(
        two_scanners.validate(),
        Err(refused(
            ("scan2", "control"),
            ("ch", "control"),
            Refusal::OneWire
        ))
    );
}

#[test]
fn ids_geometry_and_labels_are_bounded() {
    let mut duplicate = workspace();
    duplicate.nodes.push(node("dev", NodeBody::Scope));
    assert_eq!(
        duplicate.validate(),
        Err(PatchError::DuplicateNode("dev".to_owned()))
    );

    let mut empty_id = workspace();
    empty_id.nodes[1].id = String::new();
    assert!(matches!(empty_id.validate(), Err(PatchError::NodeId(_))));

    let mut far_away = workspace();
    far_away.nodes[1].position.x = f32::INFINITY;
    assert_eq!(
        far_away.validate(),
        Err(PatchError::Geometry("scope".to_owned()))
    );

    let mut flat = workspace();
    flat.nodes[1].size = Some(Size { w: 0.0, h: 100.0 });
    assert_eq!(
        flat.validate(),
        Err(PatchError::Geometry("scope".to_owned()))
    );

    let mut long_label = workspace();
    long_label.nodes[1].label = Some("x".repeat(MAX_NAME_LEN + 1));
    assert_eq!(
        long_label.validate(),
        Err(PatchError::Label("scope".to_owned()))
    );
}

#[test]
fn device_refs_match_by_serial_then_key_then_singleton() {
    let hardware = DeviceInfo {
        driver: DeviceBackend::RTLSDR,
        key: "0".to_owned(),
        label: "RTL-SDR".to_owned(),
        serial: Some("00000001".to_owned()),
        profile: None,
    };
    let file = DeviceInfo {
        driver: DeviceBackend::VIRTUAL,
        key: "file:/rec/capture".to_owned(),
        label: "capture".to_owned(),
        serial: None,
        profile: None,
    };
    let band = DeviceInfo {
        driver: DeviceBackend::VIRTUAL,
        key: "band".to_owned(),
        label: "Test band".to_owned(),
        serial: None,
        profile: None,
    };

    let by_serial = DeviceRef::from_info(&hardware);
    assert_eq!(by_serial.key, None, "a serial makes the key redundant");
    assert!(by_serial.matches(&hardware));
    assert!(!by_serial.matches(&DeviceInfo {
        key: "1".to_owned(),
        serial: Some("00000002".to_owned()),
        ..hardware.clone()
    }));
    assert!(by_serial.matches(&DeviceInfo {
        key: "3".to_owned(),
        ..hardware.clone()
    }));

    let duo = DeviceInfo {
        driver: DeviceBackend::SOAPY,
        key: "123456@DT".to_owned(),
        label: "Dual Tuner".to_owned(),
        serial: Some("123456".to_owned()),
        profile: None,
    };
    let by_variant = DeviceRef::from_info(&duo);
    assert_eq!(by_variant.key.as_deref(), Some("123456@DT"));
    assert!(by_variant.matches(&duo));
    assert!(!by_variant.matches(&DeviceInfo {
        key: "123456@ST".to_owned(),
        ..duo
    }));

    let by_key = DeviceRef::from_info(&file);
    assert_eq!(by_key.key.as_deref(), Some("file:/rec/capture"));
    assert!(by_key.matches(&file));
    assert!(
        !by_key.matches(&band),
        "two serial-less devices of one backend stay distinct"
    );

    let singleton = DeviceRef {
        backend: DeviceBackend::HACKRF,
        serial: None,
        key: None,
    };
    assert!(singleton.matches(&DeviceInfo {
        driver: DeviceBackend::HACKRF,
        key: "0".to_owned(),
        label: "HackRF One".to_owned(),
        serial: None,
        profile: None,
    }));
    assert!(!singleton.matches(&hardware));
}

#[test]
fn a_channel_takes_every_radio_that_may_carry_it() {
    let mut graph = workspace();
    graph
        .nodes
        .push(node("dev2", NodeBody::Device(DeviceNode::default())));
    graph.edges.push(edge(("dev2", "iq3"), ("ch", "iq")));
    let patch =
        resolve::compile(&graph, &ResolveCtx::default()).expect("two radios into one channel");
    let lanes: Vec<(&str, &str)> = patch
        .feeds("ch", "iq")
        .iter()
        .map(|feed| (feed.source.as_str(), feed.port.as_str()))
        .collect();
    assert_eq!(lanes, vec![("dev", "iq"), ("dev2", "iq3")]);
    assert!(patch.feeds("spk", "iq").is_empty());
}

#[test]
fn a_decoder_feed_names_the_radio_stream_it_taps() {
    let mut graph = workspace();
    graph.nodes.push(channel("ch2", "probe_station"));
    graph.edges.push(edge(("dev", "iq3"), ("ch2", "iq")));
    let patch = resolve::compile(&graph, &ResolveCtx::default()).expect("a stream-3 wire is valid");
    let taps = |id: &str| -> Vec<(String, String)> {
        patch
            .feeds(id, "iq")
            .iter()
            .map(|feed| (feed.source.clone(), feed.port.clone()))
            .collect()
    };
    assert_eq!(taps("ch"), [("dev".to_owned(), "iq".to_owned())]);
    assert_eq!(taps("ch2"), [("dev".to_owned(), "iq3".to_owned())]);
}

#[test]
fn stream_ports_number_from_two_and_round_trip() {
    for base in ["iq", "tx"] {
        assert_eq!(stream_port(base, 0), base, "stream 0 keeps the bare name");
        assert_eq!(stream_port(base, 1), format!("{base}2"));
        for index in 0..MAX_STREAMS {
            assert_eq!(port_stream(base, &stream_port(base, index)), Some(index));
        }
    }
    assert_eq!(port_stream("iq", "iq3"), Some(2));
    assert_eq!(
        port_stream("iq", "iq16"),
        Some(15),
        "the last storable name"
    );
}

#[test]
fn a_lane_port_is_parsed_against_the_lane_cap_not_the_stream_cap() {
    use crate::array::MAX_ARRAY_LANES;

    for lane in 0..MAX_ARRAY_LANES {
        let name = stream_port(ARRAY_LANE_PORT, lane);
        assert_eq!(port_lane(ARRAY_LANE_PORT, &name), Some(lane));
    }
    let past = stream_port(ARRAY_LANE_PORT, MAX_ARRAY_LANES);
    assert_eq!(port_lane(ARRAY_LANE_PORT, &past), None);
    assert_eq!(
        PortRepeat::PerLane.limit(),
        MAX_ARRAY_LANES,
        "lane ports carry the lane cap"
    );
    assert_eq!(PortRepeat::PerRxStream.limit(), MAX_STREAMS);
}

#[test]
fn a_name_outside_the_family_addresses_no_stream() {
    assert_eq!(port_stream("iq", "iq1"), None);
    assert_eq!(port_stream("iq", "iq0"), None);
    assert_eq!(port_stream("iq", "iqx"), None);
    assert_eq!(port_stream("iq", "iq17"), None, "over MAX_STREAMS");
    assert_eq!(port_stream("iq", "tx2"), None);
    assert_eq!(port_stream("iq", "iq02"), None);
    assert_eq!(port_stream("iq", "iq+2"), None);
    assert_eq!(port_stream("iq", "iq2 "), None);
    assert_eq!(port_stream("iq", ""), None);
}

#[test]
fn a_channels_ports_follow_what_its_type_produces() {
    let names = |descriptor: &ChannelDescriptor| {
        channel_ports(descriptor)
            .into_iter()
            .map(|port| port.name)
            .collect::<Vec<_>>()
    };
    let atv = ChannelDescriptor {
        type_id: "atv".to_owned(),
        name: "ATV".to_owned(),
        has_audio: false,
        has_video: true,
        ..ChannelDescriptor::default()
    };
    assert_eq!(names(&atv), vec!["iq", "control", "baseband", "video"]);
    assert_eq!(
        names(&descriptors()[0]),
        vec!["iq", "control", "baseband", "audio", "events"]
    );
    assert_eq!(
        names(&descriptors()[1]),
        vec!["iq", "control", "baseband", "events"]
    );

    let mut graph = workspace();
    graph.nodes.push(node("vid", NodeBody::Video));
    graph.edges.push(edge(("ch", "audio"), ("vid", "video")));
    assert_eq!(
        graph.validate(),
        Err(PatchError::TypeMismatch {
            from: PortType::Audio,
            to: PortType::Video,
        })
    );
}

#[test]
fn a_channel_tap_cannot_be_wired_where_a_wideband_stream_belongs() {
    let catalog = PatchCatalog::build();
    let ports_of = |kind: &str| {
        catalog
            .nodes
            .iter()
            .find(|entry| entry.kind.as_str() == kind)
            .map_or_default(|entry| entry.ports.clone())
    };
    let takes = |kind: &str, port_type: PortType| {
        ports_of(kind)
            .iter()
            .any(|port| port.direction == PortDirection::In && port.port_type == port_type)
    };

    assert!(
        ports_of("channel").iter().any(
            |port| port.direction == PortDirection::Out && port.port_type == PortType::Baseband
        ),
        "a channel taps out its own passband"
    );
    assert!(!takes("channel", PortType::Baseband));
    assert!(takes("recorder", PortType::Baseband));
    assert!(takes("recorder", PortType::Iq));
    assert!(!takes("recorder", PortType::Audio));
    assert!(takes("audio_recorder", PortType::Audio));
    assert!(!takes("audio_recorder", PortType::Iq));
    assert!(!takes("signal_map", PortType::Baseband));
    assert!(!takes("scope", PortType::Baseband));
    assert!(takes("network_export", PortType::Baseband));

    let mut graph = workspace();
    graph.edges.push(edge(("ch", "baseband"), ("ch", "iq")));
    assert!(graph.validate().is_err());
}

#[test]
fn validation_resolves_the_bounded_stream_family() {
    let mut streamed = workspace();
    streamed.edges[0] = edge(("dev", "iq3"), ("scope", "iq"));
    streamed.validate().expect("iq3 is within the family");
    streamed
        .validate_against(&descriptors())
        .expect("the registry checks do not disturb the family");

    for bad in ["iq17", "iqx", "iq1", "iq0"] {
        let mut graph = workspace();
        graph.edges[0] = edge(("dev", bad), ("scope", "iq"));
        assert_eq!(
            graph.validate(),
            Err(PatchError::UnknownPort(PortRef {
                node: "dev".to_owned(),
                port: bad.to_owned()
            })),
            "{bad} is outside the family"
        );
    }

    let mut channel_family = workspace();
    channel_family.edges[1] = edge(("dev", "iq"), ("ch", "iq2"));
    assert_eq!(
        channel_family.validate(),
        Err(PatchError::UnknownPort(PortRef {
            node: "ch".to_owned(),
            port: "iq2".to_owned()
        }))
    );
}

#[test]
fn arity_is_checked_per_resolved_stream_port() {
    let mut fanned = workspace();
    fanned.edges[0] = edge(("dev", "iq2"), ("scope", "iq"));
    fanned.edges[1] = edge(("dev", "iq2"), ("ch", "iq"));
    fanned.validate().expect("a stream fans out");

    let mut crossed = workspace();
    crossed.edges.push(edge(("dev", "iq3"), ("scope", "iq")));
    assert_eq!(
        crossed.validate(),
        Err(refused(("dev", "iq3"), ("scope", "iq"), Refusal::OneWire))
    );

    let mut doubled = workspace();
    doubled.edges[0] = edge(("dev", "iq2"), ("scope", "iq"));
    doubled.edges.push(edge(("dev", "iq2"), ("scope", "iq")));
    assert_eq!(
        doubled.validate(),
        Err(PatchError::DuplicateEdge(PortRef {
            node: "scope".to_owned(),
            port: "iq".to_owned()
        }))
    );

    let mut backwards = workspace();
    backwards.edges = vec![edge(("ch", "audio"), ("dev", "iq2"))];
    assert_eq!(
        backwards.validate(),
        Err(PatchError::Direction(PortRef {
            node: "dev".to_owned(),
            port: "iq2".to_owned()
        }))
    );
}

#[test]
fn the_rack_is_a_grid_with_no_two_faces_in_one_cell() {
    let graph = workspace();
    let slot = |node: &str, x, y, w, h| RackSlot {
        node: node.to_owned(),
        cell: RackCell { x, y, w, h },
    };

    RackLayout {
        slots: vec![slot("scope", 0, 0, 6, 4), slot("ch", 6, 0, 6, 4)],
    }
    .validate(&graph)
    .expect("side by side");

    assert_eq!(
        RackLayout {
            slots: vec![slot("scope", 0, 0, 6, 4), slot("ch", 3, 2, 6, 4)],
        }
        .validate(&graph),
        Err(PatchError::RackOverlap("ch".to_owned()))
    );

    assert_eq!(
        RackLayout {
            slots: vec![slot("scope", RACK_COLS - 1, 0, 2, 2)],
        }
        .validate(&graph),
        Err(PatchError::RackCell("scope".to_owned()))
    );

    assert_eq!(
        RackLayout {
            slots: vec![slot("ghost", 0, 0, 1, 1)],
        }
        .validate(&graph),
        Err(PatchError::UnknownNode("ghost".to_owned()))
    );

    assert_eq!(
        RackLayout {
            slots: vec![slot("scope", 0, 0, 2, 2), slot("scope", 4, 0, 2, 2)],
        }
        .validate(&graph),
        Err(PatchError::DuplicateRackSlot("scope".to_owned()))
    );
}

#[test]
fn the_catalog_describes_every_node_kind_once() {
    let catalog = PatchCatalog::build();
    for node in &catalog.nodes {
        let mut names: Vec<(PortDirection, &str)> = node
            .ports
            .iter()
            .map(|port| (port.direction, port.name.as_str()))
            .collect();
        let total = names.len();
        names.sort_unstable_by_key(|(direction, name)| (*direction as u8, *name));
        names.dedup();
        assert_eq!(names.len(), total, "{} names a port twice", node.kind);
        assert!(
            node.ports.iter().all(|port| !port.name.is_empty()),
            "{} has an unnamed port",
            node.kind
        );
    }
    let mut kinds: Vec<&str> = catalog.nodes.iter().map(|n| n.kind.as_str()).collect();
    let total = kinds.len();
    kinds.sort_unstable();
    kinds.dedup();
    assert_eq!(kinds.len(), total, "a kind is listed twice");

    let channel = catalog
        .nodes
        .iter()
        .find(|n| n.kind.as_str() == "channel")
        .expect("channel in the palette");
    assert_eq!(channel.picks, Some(Picks::Decoder));
    assert_eq!(
        channel
            .ports
            .iter()
            .find(|p| p.name == "audio")
            .map(|p| p.payload.clone()),
        Some(Payload::audio(&[crate::AudioOrigin::Channel]))
    );

    let json = serde_json::to_value(&catalog).unwrap();
    assert_eq!(json["nodes"][0]["kind"], "device");
    assert_eq!(json["nodes"][0]["name"], "Device");
    assert_eq!(json["nodes"][0]["category"], "source");
    let ports = &json["nodes"][0]["ports"];
    assert_eq!(ports[0]["port_type"], "iq");
    assert_eq!(ports[0]["direction"], "out");
    assert_eq!(ports[0]["repeat"], "per_rx_stream");
    assert_eq!(ports[0]["payload"]["type"], "iq");
    assert_eq!(ports[0]["payload"]["origins"][0], "radio");
    assert_eq!(ports[0]["multi"], "many");
    assert!(
        ports[0].get("exclusive").is_none() && ports[0].get("note").is_none(),
        "the common case stays off the wire"
    );
    let decoder = json["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["kind"] == "channel")
        .unwrap();
    let control = &decoder["ports"][1];
    assert_eq!(control["port_type"], "control");
    assert_eq!(control["direction"], "in");
    assert!(
        control.get("repeat").is_none(),
        "the common case stays off the wire"
    );

    let back: PatchCatalog = serde_json::from_value(json).unwrap();
    assert_eq!(back, catalog);
    let bare: PortSpec = serde_json::from_str(
        r#"{"name":"iq","port_type":"iq","direction":"in","multi":"one","payload":{"type":"iq","origins":["radio"]}}"#,
    )
    .unwrap();
    assert_eq!(bare.repeat, PortRepeat::Once);

    let gps = catalog
        .nodes
        .iter()
        .find(|node| node.kind.as_str() == "gps")
        .expect("GPS source in the palette");
    assert_eq!(gps.ports[0].port_type, PortType::Position);
    let position = channel
        .ports
        .iter()
        .find(|port| port.name == "position")
        .expect("position input");
    assert_eq!(position.multi, Multi::One);

    let signal_map = catalog
        .nodes
        .iter()
        .find(|node| node.kind.as_str() == "signal_map")
        .expect("signal survey in the palette");
    assert_eq!(signal_map.category, NodeCategory::Output);
    assert_eq!(
        signal_map
            .ports
            .iter()
            .map(|port| port.port_type)
            .collect::<Vec<_>>(),
        [PortType::Iq, PortType::Position]
    );
}

#[test]
fn signal_map_settings_are_bounded() {
    let mut graph = PatchGraph {
        nodes: vec![node(
            "survey",
            NodeBody::SignalMap(SignalMapNode::default()),
        )],
        edges: Vec::new(),
    };
    assert_eq!(graph.validate(), Ok(()));

    let NodeBody::SignalMap(settings) = &mut graph.nodes[0].body else {
        panic!("signal map");
    };
    settings.offset_hz = MAX_SIGNAL_MAP_OFFSET_HZ + 1;
    assert_eq!(
        graph.validate(),
        Err(PatchError::NodeSettings("survey".to_owned()))
    );

    let NodeBody::SignalMap(settings) = &mut graph.nodes[0].body else {
        panic!("signal map");
    };
    settings.offset_hz = -(MAX_SIGNAL_MAP_OFFSET_HZ + 1);
    assert_eq!(
        graph.validate(),
        Err(PatchError::NodeSettings("survey".to_owned()))
    );

    let NodeBody::SignalMap(settings) = &mut graph.nodes[0].body else {
        panic!("signal map");
    };
    settings.offset_hz = DEFAULT_SIGNAL_MAP_OFFSET_HZ;
    settings.bandwidth_hz = 0;
    assert_eq!(
        graph.validate(),
        Err(PatchError::NodeSettings("survey".to_owned()))
    );
}

#[test]
fn propagation_takes_decoder_events_and_a_station_position() {
    let catalog = PatchCatalog::build();
    let propagation = catalog
        .nodes
        .iter()
        .find(|node| node.kind.as_str() == "propagation")
        .expect("propagation map in the palette");
    assert_eq!(propagation.category, NodeCategory::Output);
    assert_eq!(
        propagation
            .ports
            .iter()
            .map(|port| (port.port_type, port.direction))
            .collect::<Vec<_>>(),
        [
            (PortType::Events, PortDirection::In),
            (PortType::Position, PortDirection::In),
        ]
    );
}

#[test]
fn propagation_settings_are_bounded() {
    let mut graph = PatchGraph {
        nodes: vec![node(
            "prop",
            NodeBody::Propagation(crate::propagation::PropagationNode::default()),
        )],
        edges: Vec::new(),
    };
    assert_eq!(graph.validate(), Ok(()));

    for broken in [
        crate::propagation::PropagationNode {
            half_life_minutes: 0,
            ..Default::default()
        },
        crate::propagation::PropagationNode {
            reflection_height_km: 1_000,
            ..Default::default()
        },
    ] {
        graph.nodes[0].body = NodeBody::Propagation(broken);
        assert_eq!(
            graph.validate(),
            Err(PatchError::NodeSettings("prop".to_owned()))
        );
    }
}

#[test]
fn gps_source_settings_are_structurally_bounded() {
    let mut graph = PatchGraph {
        nodes: vec![node(
            "gps",
            NodeBody::Gps(GpsNode {
                source: Some(PositionSource::Nmea {
                    device: "/dev/ttyUSB0".to_owned(),
                    baud: 9_600,
                    update_interval_ms: 1_000,
                }),
            }),
        )],
        edges: Vec::new(),
    };
    assert_eq!(graph.validate(), Ok(()));
    if let NodeBody::Gps(gps) = &mut graph.nodes[0].body {
        gps.source = Some(PositionSource::Nmea {
            device: "/dev/ttyUSB0".to_owned(),
            baud: 9_600,
            update_interval_ms: 49,
        });
    }
    assert!(matches!(graph.validate(), Err(PatchError::Gps(_))));
    if let NodeBody::Gps(gps) = &mut graph.nodes[0].body {
        gps.source = Some(PositionSource::Gpsd {
            address: String::new(),
        });
    }
    assert!(matches!(graph.validate(), Err(PatchError::Gps(_))));
    if let NodeBody::Gps(gps) = &mut graph.nodes[0].body {
        gps.source = Some(PositionSource::Gpsd {
            address: "not-an-endpoint".to_owned(),
        });
    }
    assert!(matches!(graph.validate(), Err(PatchError::Gps(_))));
    for address in [
        "localhost:0",
        "localhost:gps",
        "[::1:2947",
        "[::1]]:2947",
        "bad host:2947",
    ] {
        if let NodeBody::Gps(gps) = &mut graph.nodes[0].body {
            gps.source = Some(PositionSource::Gpsd {
                address: address.to_owned(),
            });
        }
        assert!(
            matches!(graph.validate(), Err(PatchError::Gps(_))),
            "accepted invalid GPSD endpoint {address}"
        );
    }
    if let NodeBody::Gps(gps) = &mut graph.nodes[0].body {
        gps.source = Some(PositionSource::Gpsd {
            address: "[::1]:2947".to_owned(),
        });
    }
    assert_eq!(graph.validate(), Ok(()));
    if let NodeBody::Gps(gps) = &mut graph.nodes[0].body {
        gps.source = None;
    }
    assert_eq!(
        graph.validate(),
        Ok(()),
        "a GPS node nobody has pointed at a source yet is a valid node"
    );
}

#[test]
fn a_phone_source_needs_a_valid_id() {
    let gps = |phone: &str| PatchGraph {
        nodes: vec![node(
            "gps",
            NodeBody::Gps(GpsNode {
                source: Some(PositionSource::Phone {
                    phone: phone.to_owned(),
                }),
            }),
        )],
        edges: Vec::new(),
    };
    assert_eq!(gps("p0123456789abcdef").validate(), Ok(()));
    for bad in ["x", "", "p0123456789ABCDEF", "p0123456789abcde"] {
        assert_eq!(
            gps(bad).validate(),
            Err(PatchError::Gps("phone id is not valid".to_owned())),
            "{bad}"
        );
    }
}

#[test]
fn new_settings_take_the_stated_frequency_and_params() {
    assert_eq!(
        ChannelSettings::new(crate::DEFAULT_FREQUENCY_HZ, ChannelParams::bare("probe")),
        serde_json::from_str(r#"{"params":{"type":"probe","settings":{}}}"#).unwrap()
    );
}

fn pinned(id: &str, backend: DeviceBackend, key: Option<&str>) -> PatchNode {
    node(
        id,
        NodeBody::Device(DeviceNode {
            device: Some(DeviceRef {
                backend,
                serial: None,
                key: key.map(str::to_owned),
            }),
            ..DeviceNode::default()
        }),
    )
}

fn recording(id: &str, stem: Option<&str>) -> PatchNode {
    pinned(id, DeviceBackend::RECORDING, stem)
}

#[test]
fn a_device_node_pinned_to_a_recording_opens_the_stem_it_names() {
    let body = recording("rec", Some("2026-09-16T10-00-00")).body;
    assert_eq!(
        body.device_ref("rec"),
        Some(DeviceRef {
            backend: DeviceBackend::RECORDING,
            serial: None,
            key: Some("2026-09-16T10-00-00".to_owned()),
        })
    );
    assert!(recording("rec", None).body.device_ref("rec").is_none());
}

#[test]
fn a_generator_takes_the_key_of_the_node_that_holds_it() {
    let body = pinned("gen:9f2c", DeviceBackend::VIRTUAL, Some("gen-")).body;
    assert_eq!(
        body.device_ref("gen:9f2c"),
        Some(DeviceRef {
            backend: DeviceBackend::VIRTUAL,
            serial: None,
            key: Some("gen-gen-9f2c".to_owned()),
        })
    );
    let copied = body.device_ref("gen:other").expect("a copy opens its own");
    assert_eq!(copied.key.as_deref(), Some("gen-gen-other"));
}

#[test]
fn a_plain_virtual_radio_keeps_the_key_it_was_given() {
    let body = pinned("dev", DeviceBackend::VIRTUAL, Some("band")).body;
    assert_eq!(
        body.device_ref("dev").and_then(|pinned| pinned.key),
        Some("band".to_owned())
    );
}

#[test]
fn a_stopped_generator_stays_stopped_when_the_patch_is_applied_again() {
    let stopped = NodeBody::Device(DeviceNode {
        device: Some(DeviceRef {
            backend: DeviceBackend::VIRTUAL,
            serial: None,
            key: Some("gen-gen".to_owned()),
        }),
        stopped: true,
        ..DeviceNode::default()
    });
    assert!(stopped.device_ref("gen").is_none());
    assert!(stopped.opens_device());

    let saved: NodeBody = serde_json::from_value(serde_json::json!({
        "kind": "device",
        "data": { "device": { "backend": "virtual", "key": "gen-gen" }, "stopped": true }
    }))
    .expect("a stopped generator round-trips");
    assert_eq!(saved, stopped);
}

#[test]
fn a_stopped_radio_keeps_its_reference_and_claims_no_device() {
    let reference = DeviceRef {
        backend: DeviceBackend::RTLSDR,
        serial: Some("00000001".to_owned()),
        key: None,
    };
    let stopped = NodeBody::Device(DeviceNode {
        device: Some(reference.clone()),
        stopped: true,
        ..DeviceNode::default()
    });
    assert!(stopped.device_ref("dev").is_none());
    assert!(stopped.stopped());
    assert!(stopped.opens_device());

    let json = serde_json::to_value(&stopped).expect("serialize the body");
    assert_eq!(json["data"]["stopped"], true);
    assert_eq!(
        serde_json::from_value::<NodeBody>(json).expect("a stopped radio round-trips"),
        stopped
    );

    let running = NodeBody::Device(DeviceNode {
        device: Some(reference),
        ..DeviceNode::default()
    });
    assert!(!running.stopped());
    assert!(
        serde_json::to_value(&running).expect("serialize the body")["data"]
            .get("stopped")
            .is_none()
    );
    assert!(!NodeBody::Device(DeviceNode::default()).stopped());
}

#[test]
fn every_source_that_opens_a_radio_is_bound_like_one() {
    let graph = PatchGraph {
        nodes: vec![
            pinned("dev", DeviceBackend::RTLSDR, Some("0")),
            recording("rec", Some("take")),
            pinned("gen", DeviceBackend::VIRTUAL, Some("gen-")),
            node("scope", NodeBody::Scope),
        ],
        edges: Vec::new(),
    };
    let bound: Vec<&str> = graph.device_nodes().map(|node| node.id.as_str()).collect();
    assert_eq!(bound, ["dev", "rec", "gen"]);
    assert!(!NodeBody::Scope.opens_device());
}

#[test]
fn a_recording_and_a_generator_each_carry_one_iq_output() {
    for node in [
        recording("rec", Some("take")),
        pinned("gen", DeviceBackend::VIRTUAL, Some("gen-")),
    ] {
        let ports = node.body.ports(None);
        let iq: Vec<_> = ports
            .iter()
            .filter(|port| port.port_type == PortType::Iq)
            .collect();
        assert_eq!(iq.len(), 1, "{}", node.id);
        assert_eq!(iq[0].direction, PortDirection::Out);
        assert_eq!(node.body.category(), NodeCategory::Source);
    }
}

#[test]
fn only_a_recording_sends_a_position() {
    let sends = |node: PatchNode| {
        node.body.ports(None).iter().any(|port| {
            port.port_type == PortType::Position && port.direction == PortDirection::Out
        })
    };
    assert!(sends(recording("rec", Some("take"))));
    assert!(!sends(pinned("gen", DeviceBackend::VIRTUAL, Some("gen-"))));
    assert!(!sends(pinned("dev", DeviceBackend::VIRTUAL, Some("band"))));
    assert!(!sends(node(
        "bare",
        NodeBody::Device(DeviceNode::default())
    )));

    let graph = PatchGraph {
        nodes: vec![recording("rec", Some("take")), node("map", NodeBody::Map)],
        edges: vec![edge(("rec", POSITION_PORT), ("map", POSITION_PORT))],
    };
    assert_eq!(graph.validate(), Ok(()));
}

#[test]
fn only_a_generator_sends_synthetic_iq() {
    let synthetic = pinned("gen", DeviceBackend::VIRTUAL, Some("gen-"))
        .body
        .ports(None);
    assert_eq!(
        synthetic[0].payload,
        Payload::iq(&[crate::IqOrigin::Synthetic])
    );
    let radio = pinned("dev", DeviceBackend::VIRTUAL, Some("band"))
        .body
        .ports(None);
    assert_eq!(radio[0].payload, Payload::iq(&[crate::IqOrigin::Radio]));
}

#[test]
fn a_recording_that_reaches_out_of_the_library_is_refused() {
    for stem in ["../escape", "sub/dir", "", "..", "back\\slash"] {
        let graph = PatchGraph {
            nodes: vec![recording("rec", Some(stem))],
            edges: Vec::new(),
        };
        assert_eq!(
            graph.validate(),
            Err(PatchError::NodeSettings("rec".to_owned())),
            "{stem} must be refused"
        );
    }
    let graph = PatchGraph {
        nodes: vec![recording("rec", Some("2026-09-16T10-00-00_rtlsdr"))],
        edges: Vec::new(),
    };
    assert!(graph.validate().is_ok());
}

#[test]
fn every_catalog_entry_has_a_short_summary() {
    for entry in PatchCatalog::build().nodes {
        assert!(!entry.summary.is_empty(), "{} has no summary", entry.kind);
        assert!(
            entry.summary.len() <= 60,
            "{} summary is too long",
            entry.kind
        );
    }
}

#[test]
fn the_catalog_offers_one_source_that_opens_a_radio() {
    let catalog = PatchCatalog::build();
    let sources: Vec<&str> = catalog
        .nodes
        .iter()
        .filter(|entry| entry.role == Role::OpensRadio)
        .map(|entry| entry.kind.as_str())
        .collect();
    assert_eq!(sources, ["device"]);
    let entry = catalog
        .nodes
        .iter()
        .find(|entry| entry.kind == NodeKind::Device)
        .expect("device is in the catalog");
    assert_eq!(entry.category, NodeCategory::Source);
    assert_eq!(entry.picks, None);
    assert_eq!(entry.ports.len(), 3);
    for retired in ["recording", "signal_gen"] {
        assert!(NodeKind::parse(retired).is_none(), "{retired} is retired");
    }
}

#[test]
fn a_decoder_keeps_every_wired_stream_of_the_same_radio() {
    let mut graph = workspace();
    graph.edges.push(edge(("dev", "iq2"), ("ch", "iq")));
    let patch = resolve::compile(&graph, &ResolveCtx::default()).expect("valid");
    let lanes: Vec<&str> = patch
        .feeds("ch", "iq")
        .iter()
        .map(|feed| feed.port.as_str())
        .collect();
    assert_eq!(lanes, vec!["iq", "iq2"]);
}

#[test]
fn spectrum_monitor_takes_a_lane_and_hands_out_events() {
    let monitor = NodeBody::SpectrumMonitor(crate::SpectrumMonitorNode::default());
    let specs = monitor.ports(None);
    let ports: Vec<(&str, PortDirection, Payload)> = specs
        .iter()
        .map(|port| (port.name.as_str(), port.direction, port.payload.clone()))
        .collect();
    assert_eq!(ports.len(), 2);
    assert_eq!((ports[0].0, ports[0].1), ("iq", PortDirection::In));
    assert_eq!((ports[1].0, ports[1].1), ("events", PortDirection::Out));
    let mut graph = PatchGraph {
        nodes: vec![
            node("radio", NodeBody::Device(DeviceNode::default())),
            node("monitor", monitor),
            node("log", NodeBody::DecoderLog(Default::default())),
        ],
        edges: vec![
            edge(("radio", "iq"), ("monitor", "iq")),
            edge(("monitor", "events"), ("log", "events")),
        ],
    };
    graph.validate().unwrap();
    graph
        .edges
        .push(edge(("radio", "iq"), ("monitor", "control")));
    assert!(graph.validate().is_err());
}

#[test]
fn a_spectrum_monitor_carries_the_kinds_of_the_protocols_it_decodes() {
    let mut types = descriptors();
    for descriptor in &mut types {
        descriptor.identifiable = descriptor.type_id != "probe_station";
    }
    let kinds = |monitor: crate::SpectrumMonitorNode| {
        NodeBody::SpectrumMonitor(monitor)
            .ports(Some(&types))
            .into_iter()
            .find(|port| port.port_type == PortType::Events)
            .map(|port| port.payload.kinds())
    };
    let only = |kinds: &[EventKind]| kinds.iter().cloned().collect::<crate::KindSet>();
    assert_eq!(
        kinds(crate::SpectrumMonitorNode::default()),
        Some(only(&[
            EventKind::TRANSMISSION,
            EventKind::SWEEP,
            test_kinds::TEXT,
            EventKind::DV,
        ]))
    );
    assert_eq!(
        kinds(crate::SpectrumMonitorNode {
            disabled_protocols: vec!["probe_dv".to_owned()],
            ..crate::SpectrumMonitorNode::default()
        }),
        Some(only(&[
            EventKind::TRANSMISSION,
            EventKind::SWEEP,
            test_kinds::TEXT,
        ]))
    );
}

#[test]
fn spectrum_monitor_rejects_invalid_confidence_in_workspaces() {
    let graph = PatchGraph {
        nodes: vec![node(
            "monitor",
            NodeBody::SpectrumMonitor(crate::SpectrumMonitorNode {
                min_confidence: 1.01,
                ..Default::default()
            }),
        )],
        edges: Vec::new(),
    };
    assert_eq!(
        graph.validate(),
        Err(PatchError::NodeSettings("monitor".to_owned()))
    );
}

#[test]
fn a_satellite_drives_many_decoders_but_a_decoder_answers_to_one_controller() {
    let decoder = |id: &str| {
        node(
            id,
            NodeBody::Channel(ChannelNode {
                channel_type: "probe_voice".to_owned(),
                tuning_locked: false,
                audio: Default::default(),
            }),
        )
    };
    let wire = |from: &str, to: &str| PatchEdge {
        from: PortRef {
            node: from.to_owned(),
            port: "control".to_owned(),
        },
        to: PortRef {
            node: to.to_owned(),
            port: "control".to_owned(),
        },
    };
    let mut graph = PatchGraph {
        nodes: vec![
            node("sat", NodeBody::Satellite(crate::SatelliteNode::default())),
            node("scan", NodeBody::Scanner(ScannerNode::default())),
            decoder("voice"),
            decoder("telemetry"),
        ],
        edges: vec![wire("sat", "voice"), wire("sat", "telemetry")],
    };
    assert_eq!(graph.validate(), Ok(()));
    graph.edges.push(wire("scan", "voice"));
    assert!(matches!(
        graph.validate(),
        Err(PatchError::Refused {
            refusal: Refusal::OneWire,
            ..
        })
    ));
}

#[test]
fn a_satellite_with_nonsense_settings_is_refused() {
    let graph = PatchGraph {
        nodes: vec![node(
            "sat",
            NodeBody::Satellite(crate::SatelliteNode {
                downlink_hz: Some(-1.0),
                ..crate::SatelliteNode::default()
            }),
        )],
        edges: Vec::new(),
    };
    assert!(matches!(graph.validate(), Err(PatchError::NodeSettings(_))));
}

#[test]
fn a_rotator_follows_whatever_points_and_nothing_else() {
    let mut graph = PatchGraph {
        nodes: vec![
            node("sat", NodeBody::Satellite(crate::SatelliteNode::default())),
            node("aim", NodeBody::Aim(crate::AimNode::default())),
            node("sky", NodeBody::SkyScan(crate::SkyScanNode::default())),
            node("scan", NodeBody::Scanner(ScannerNode::default())),
            node("rot", NodeBody::Rotator(crate::RotatorNode::default())),
        ],
        edges: vec![edge(("sat", "control"), ("rot", "control"))],
    };
    assert_eq!(graph.validate(), Ok(()));
    for pointer in ["aim", "sky"] {
        graph.edges = vec![edge((pointer, "control"), ("rot", "control"))];
        assert_eq!(graph.validate(), Ok(()), "{pointer}");
    }
    graph.edges = vec![edge(("scan", "control"), ("rot", "control"))];
    assert_eq!(
        graph.validate().map_err(|error| error.to_string()),
        Err("Rotator takes pointing".to_owned())
    );
}

#[test]
fn a_transmitter_follows_one_satellite_uplink_and_nothing_else() {
    let mut graph = PatchGraph {
        nodes: vec![
            node("sat", NodeBody::Satellite(crate::SatelliteNode::default())),
            node(
                "other",
                NodeBody::Satellite(crate::SatelliteNode::default()),
            ),
            node("scan", NodeBody::Scanner(ScannerNode::default())),
            node("clock", NodeBody::Schedule(crate::ScheduleNode::default())),
            node("aim", NodeBody::Aim(crate::AimNode::default())),
            node("tx", NodeBody::Transmit(crate::TransmitNode::default())),
        ],
        edges: vec![edge(("sat", "control"), ("tx", "control"))],
    };
    assert_eq!(graph.validate(), Ok(()));
    let mut second = graph.clone();
    second
        .edges
        .push(edge(("other", "control"), ("tx", "control")));
    assert!(matches!(
        second.validate(),
        Err(PatchError::Refused {
            refusal: Refusal::OneWire,
            ..
        })
    ));
    for other in ["scan", "clock", "aim"] {
        graph.edges = vec![edge((other, "control"), ("tx", "control"))];
        assert_eq!(
            graph.validate().map_err(|error| error.to_string()),
            Err("Transmitter takes uplink".to_owned()),
            "{other}"
        );
    }
}

#[test]
fn a_sky_scan_with_nonsense_settings_is_refused() {
    let graph = PatchGraph {
        nodes: vec![node(
            "sky",
            NodeBody::SkyScan(crate::SkyScanNode {
                settings: crate::SkyScanParams {
                    step_deg: 0.0,
                    ..crate::SkyScanParams::default()
                },
            }),
        )],
        edges: Vec::new(),
    };
    assert!(matches!(graph.validate(), Err(PatchError::NodeSettings(_))));
}

#[test]
fn a_rotator_with_nonsense_settings_is_refused() {
    let graph = PatchGraph {
        nodes: vec![node(
            "rot",
            NodeBody::Rotator(crate::RotatorNode {
                tolerance_deg: 90.0,
                ..crate::RotatorNode::default()
            }),
        )],
        edges: Vec::new(),
    };
    assert!(matches!(graph.validate(), Err(PatchError::NodeSettings(_))));
}

#[test]
fn a_decoder_with_audio_settings_out_of_range_is_refused() {
    let mut graph = workspace();
    let NodeBody::Channel(channel) = &mut graph.nodes[2].body else {
        panic!("ch is a decoder");
    };
    channel.audio.denoise.strength = 3.0;
    assert_eq!(
        graph.validate(),
        Err(PatchError::NodeSettings("ch".to_owned()))
    );
}

#[test]
fn a_decoder_runs_its_listeners_through_its_own_audio_chain_only_while_on() {
    let mut graph = workspace();
    assert_eq!(graph.audio_fx("ch"), None);
    let NodeBody::Channel(channel) = &mut graph.nodes[2].body else {
        panic!("ch is a decoder");
    };
    channel.audio.auto_notch = true;
    assert_eq!(graph.audio_fx("ch").as_deref(), Some("ch"));
    assert_eq!(graph.audio_fx("nowhere"), None);
}

#[test]
fn every_node_with_an_audio_output_carries_audio_fx() {
    for kind in NodeKind::ALL {
        let speaks = kind
            .ports()
            .iter()
            .any(|port| port.direction == PortDirection::Out && port.port_type == PortType::Audio);
        let body = NodeBody::default_for(*kind);
        assert_eq!(
            body.audio_chain().is_some(),
            speaks,
            "{} has an audio output exactly when it has Audio FX",
            kind.as_str()
        );
    }
}

#[test]
fn a_microphone_with_audio_settings_out_of_range_is_refused() {
    let mut graph = workspace();
    let mut microphone = crate::MicrophoneNode::default();
    microphone.audio.denoise.strength = 3.0;
    graph.nodes.push(PatchNode {
        id: "mic".to_owned(),
        body: NodeBody::Microphone(microphone),
        position: Position { x: 0.0, y: 0.0 },
        size: None,
        label: None,
    });
    assert_eq!(
        graph.validate(),
        Err(PatchError::NodeSettings("mic".to_owned()))
    );
}

fn radio(key: &str) -> DeviceNode {
    DeviceNode {
        device: Some(DeviceRef {
            backend: DeviceBackend::RTLTCP,
            serial: None,
            key: Some(key.to_owned()),
        }),
        ..DeviceNode::default()
    }
}

fn holding(device: DeviceNode) -> PatchGraph {
    let mut graph = workspace();
    graph.nodes[0].body = NodeBody::Device(device);
    graph
}

#[test]
fn a_device_node_releases_its_radio_when_it_forgets_or_swaps_it() {
    let before = holding(radio("a:1234"));
    assert_eq!(
        holding(DeviceNode::default()).released_radios(&before),
        ["dev"]
    );
    assert_eq!(holding(radio("b:1234")).released_radios(&before), ["dev"]);
    assert!(holding(radio("a:1234")).released_radios(&before).is_empty());
    assert!(before.released_radios(&workspace()).is_empty());
}

#[test]
fn triangulation_without_data_loads_with_defaults() {
    let stored = serde_json::json!({ "kind": "triangulation", "data": {} });
    let body: NodeBody = serde_json::from_value(stored).expect("deserialize");
    assert_eq!(body, NodeBody::Triangulation(TriangulationNode::default()));
    let json = serde_json::to_value(&body).expect("serialize");
    assert_eq!(json["data"]["settings"]["nav"], "auto");
    let back: NodeBody = serde_json::from_value(json).expect("deserialize");
    assert_eq!(back, body);
}

mod arrays;
pub(crate) mod processors;
mod registry;

#[test]
fn a_speaker_with_no_settings_loads_on_the_system_output() {
    let body: NodeBody = serde_json::from_str(r#"{"kind":"speaker","data":{}}"#).expect("speaker");
    assert_eq!(body, NodeBody::Speaker(SpeakerNode::default()));
}

fn speaker(output: Option<SpeakerOutput>) -> SpeakerNode {
    SpeakerNode {
        output,
        ..SpeakerNode::default()
    }
}

#[test]
fn a_speaker_keeps_its_output_by_name() {
    let body = NodeBody::Speaker(speaker(Some(SpeakerOutput::Listener("js8".to_owned()))));
    let json = serde_json::to_string(&body).expect("speaker json");
    assert_eq!(
        json,
        r#"{"kind":"speaker","data":{"output":"js8","volumes":{},"master":1.0}}"#
    );
    assert_eq!(
        serde_json::from_str::<NodeBody>(&json).expect("speaker"),
        body
    );
}

#[test]
fn a_speaker_on_the_server_round_trips() {
    for (server, json) in [
        (
            None,
            r#"{"kind":"speaker","data":{"output":{"server":null},"volumes":{},"master":1.0}}"#,
        ),
        (
            Some("hw".to_owned()),
            r#"{"kind":"speaker","data":{"output":{"server":"hw"},"volumes":{},"master":1.0}}"#,
        ),
    ] {
        let speaker = speaker(Some(SpeakerOutput::Server { server }));
        let body = NodeBody::Speaker(speaker.clone());
        assert_eq!(serde_json::to_string(&body).expect("speaker json"), json);
        assert_eq!(
            serde_json::from_str::<NodeBody>(json).expect("speaker"),
            body
        );
        assert!(speaker.server_output().is_some());
    }
    assert_eq!(SpeakerNode::default().server_output(), None);
}

#[test]
fn a_speaker_output_name_is_bounded() {
    let named = |name: String| speaker(Some(SpeakerOutput::Listener(name)));
    let served = |name: String| speaker(Some(SpeakerOutput::Server { server: Some(name) }));
    assert!(SpeakerNode::default().valid());
    assert!(speaker(Some(SpeakerOutput::Server { server: None })).valid());
    assert!(named("ä".repeat(MAX_AUDIO_DEVICE_LEN)).valid());
    assert!(!named("x".repeat(MAX_AUDIO_DEVICE_LEN + 1)).valid());
    assert!(!named(String::new()).valid());
    assert!(!served(String::new()).valid());
    assert!(!served("x".repeat(MAX_AUDIO_DEVICE_LEN + 1)).valid());
}

#[test]
fn a_speaker_output_with_a_stray_key_is_refused() {
    for output in [r#"{"listener":"js8"}"#, r#"{"server":null,"sever":"hw"}"#] {
        let json = format!(r#"{{"kind":"speaker","data":{{"output":{output}}}}}"#);
        assert!(
            serde_json::from_str::<NodeBody>(&json).is_err(),
            "{output} played on the server"
        );
    }
}

#[test]
fn a_speaker_volume_is_keyed_by_a_node_id() {
    let mut node = SpeakerNode::default();
    node.volumes.insert("n".repeat(MAX_NODE_ID_LEN), 0.5);
    assert!(node.valid());
    node.volumes.insert("n".repeat(MAX_NODE_ID_LEN + 1), 0.5);
    assert!(!node.valid());

    let crowded = SpeakerNode {
        volumes: (0..=MAX_EDGES).map(|n| (format!("n{n}"), 1.0)).collect(),
        ..SpeakerNode::default()
    };
    assert!(!crowded.valid());
}

#[test]
fn a_speaker_keeps_each_wires_volume() {
    let mut node = SpeakerNode::default();
    node.volumes.insert("ch".to_owned(), 0.5);
    let body = NodeBody::Speaker(node.clone());
    let json = serde_json::to_string(&body).expect("speaker json");
    assert_eq!(
        json,
        r#"{"kind":"speaker","data":{"output":null,"volumes":{"ch":0.5},"master":1.0}}"#
    );
    assert_eq!(
        serde_json::from_str::<NodeBody>(&json).expect("speaker"),
        body
    );
    assert!(node.valid());
    assert_eq!(node.volume("other"), 1.0);
    assert_eq!(node.gain("other"), 1.0);
    assert!((node.gain("ch") - 10f32.powf(-1.5)).abs() < 1e-6);
    node.volumes.insert("muted".to_owned(), 0.0);
    assert_eq!(node.gain("muted"), 0.0);
    node.volumes.insert("loud".to_owned(), 1.5);
    assert!(!node.valid());
}

#[test]
fn a_speaker_master_turns_every_wire_down_in_decibels() {
    let mut node = SpeakerNode::default();
    node.volumes.insert("ch".to_owned(), 0.5);
    node.master = 0.75;
    assert!(node.valid());
    assert!((node.gain("other") - 10f32.powf(-0.75)).abs() < 1e-6);
    assert!((node.gain("ch") - 10f32.powf(-2.25)).abs() < 1e-6);
    node.master = 0.0;
    assert_eq!(node.gain("other"), 0.0);
    node.master = 1.5;
    assert!(!node.valid());
    let stored: SpeakerNode = serde_json::from_str(r#"{"volumes":{"ch":0.5}}"#).expect("speaker");
    assert_eq!(stored.master, 1.0);
}

fn repeater(edges: Vec<PatchEdge>) -> PatchGraph {
    use crate::transmit::{EncoderNode, TransmitNode};
    PatchGraph {
        nodes: vec![
            node("radio", NodeBody::Device(DeviceNode::default())),
            node(
                "ch",
                NodeBody::Channel(ChannelNode {
                    channel_type: "nfm".to_owned(),
                    tuning_locked: false,
                    audio: Default::default(),
                }),
            ),
            node(
                "mod",
                NodeBody::Encoder(EncoderNode {
                    encoder_type: "nfm".to_owned(),
                    settings: serde_json::Value::Null,
                    audio: Default::default(),
                }),
            ),
            node("tx", NodeBody::Transmit(TransmitNode::default())),
        ],
        edges,
    }
}

#[test]
fn a_radio_may_send_what_it_hears_because_the_antenna_closes_no_loop() {
    let wires = vec![
        edge(("radio", "iq"), ("ch", "iq")),
        edge(("ch", "audio"), ("mod", "audio")),
        edge(("mod", "baseband"), ("tx", "baseband")),
        edge(("tx", "transmit"), ("radio", "transmit")),
    ];
    repeater(wires.clone()).validate().expect("a repeater");
    let mut reordered = wires;
    reordered.rotate_right(1);
    repeater(reordered)
        .validate()
        .expect("the same patch whichever wire came first");
}

#[test]
fn an_encoder_with_audio_settings_out_of_range_is_refused() {
    let mut graph = repeater(Vec::new());
    let NodeBody::Encoder(encoder) = &mut graph.nodes[2].body else {
        panic!("mod is an encoder");
    };
    encoder.audio.denoise.strength = 3.0;
    assert_eq!(
        graph.validate(),
        Err(PatchError::NodeSettings("mod".to_owned()))
    );
}

#[test]
fn a_transmitter_takes_one_source_and_only_it_feeds_a_radio() {
    assert_eq!(
        repeater(vec![
            edge(("radio", "iq"), ("tx", "iq")),
            edge(("mod", "baseband"), ("tx", "baseband")),
        ])
        .validate(),
        Err(refused(
            ("mod", "baseband"),
            ("tx", "baseband"),
            Refusal::Group
        ))
    );
    assert!(matches!(
        repeater(vec![edge(("mod", "baseband"), ("radio", "transmit"))]).validate(),
        Err(PatchError::TypeMismatch { .. })
    ));
}

#[test]
fn a_recording_and_a_generator_have_nothing_to_transmit_from() {
    let pinned = |backend, key: &str| DeviceRef {
        backend,
        serial: None,
        key: Some(key.to_owned()),
    };
    for device in [
        pinned(DeviceBackend::RECORDING, "2026-09-16T10-00-00"),
        pinned(DeviceBackend::VIRTUAL, &crate::patch::generator_key("node")),
    ] {
        let body = NodeBody::Device(DeviceNode {
            device: Some(device),
            ..DeviceNode::default()
        });
        assert!(
            body.ports(None)
                .iter()
                .all(|port| port.port_type != PortType::Transmit)
        );
    }
}

#[test]
fn a_trunk_system_refuses_a_channel_band_it_cannot_place_channels_with() {
    let banded = |band: TrunkBand| {
        PatchGraph {
            nodes: vec![node(
                "system",
                NodeBody::Trunk(TrunkNode {
                    band: Some(band),
                    ..TrunkNode::default()
                }),
            )],
            edges: Vec::new(),
        }
        .validate()
    };

    banded(TrunkBand {
        base_hz: 423_000_000,
        spacing_hz: 12_500,
    })
    .expect("a band of 12.5 kHz channels");
    for (base_hz, spacing_hz) in [(0, 12_500), (423_000_000, 0), (423_000_000, 2_000_000)] {
        assert_eq!(
            banded(TrunkBand {
                base_hz,
                spacing_hz
            }),
            Err(PatchError::NodeSettings("system".to_owned())),
            "{base_hz} / {spacing_hz} was accepted"
        );
    }
}

#[test]
fn a_band_counts_channels_up_from_its_base() {
    let band = TrunkBand {
        base_hz: 423_000_000,
        spacing_hz: 12_500,
    };
    assert_eq!(band.frequency(0), 423_000_000);
    assert_eq!(band.frequency(48), 423_600_000);
}

#[test]
fn a_device_ref_to_a_backend_this_build_lacks_round_trips() {
    let stored = serde_json::json!({ "backend": "kraken", "serial": "1234" });
    let reference: DeviceRef = serde_json::from_value(stored.clone()).expect("reads back");
    assert_eq!(reference.backend.as_str(), "kraken");
    assert_eq!(serde_json::to_value(&reference).expect("writes"), stored);
}
