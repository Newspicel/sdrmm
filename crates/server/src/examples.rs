use sdrmm_wire::{ExampleInfo, ExampleNeeds, WorkspaceExport, kinds_in};

use crate::packed::{inflate, packed_data};

struct Example {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    body: &'static [u8],
}

static EXAMPLES: &[Example] = &[
    Example {
        id: "no-radio",
        name: "No radio",
        description: "A receiver on a signal generator, for learning the canvas with no hardware.",
        body: packed_data!("examples/no-radio.json"),
    },
    Example {
        id: "satellite-pass",
        name: "Satellite pass",
        description: "Predicts a pass, points a rotator, keeps the IQ.",
        body: packed_data!("examples/satellite-pass.json"),
    },
    Example {
        id: "radiosonde-track",
        name: "Radiosonde track",
        description: "Points a rotator at the radiosonde a channel decodes.",
        body: packed_data!("examples/radiosonde-track.json"),
    },
    Example {
        id: "sky-scan",
        name: "Sky scan",
        description: "Sweeps a rotator round the sky and maps the level it hears.",
        body: packed_data!("examples/sky-scan.json"),
    },
    Example {
        id: "hydrogen-line",
        name: "Hydrogen line",
        description: "Integrates 1420 MHz, tracks a source and maps the sky.",
        body: packed_data!("examples/hydrogen-line.json"),
    },
    Example {
        id: "record-replay",
        name: "Record and replay",
        description: "Play an IQ file back, keep the channel, hold the last 30 seconds.",
        body: packed_data!("examples/record-replay.json"),
    },
    Example {
        id: "scanner-sweep",
        name: "Scanner sweep",
        description: "A scanner drives the decoder while a monitor names what else is there.",
        body: packed_data!("examples/scanner-sweep.json"),
    },
    Example {
        id: "hf-station",
        name: "HF station",
        description: "FT8 and WSPR on one radio, into a propagation map.",
        body: packed_data!("examples/hf-station.json"),
    },
    Example {
        id: "trunked-talkgroups",
        name: "Trunked talkgroups",
        description: "A trunk system follows its own traffic, cleaned and recorded.",
        body: packed_data!("examples/trunked-talkgroups.json"),
    },
    Example {
        id: "sstv-stream",
        name: "SSTV stream",
        description: "Decoded pictures, live in VLC or OBS.",
        body: packed_data!("examples/sstv-stream.json"),
    },
    Example {
        id: "network-feed",
        name: "Network feed",
        description: "Decodes to a file, a webhook, and raw IQ over the network.",
        body: packed_data!("examples/network-feed.json"),
    },
    Example {
        id: "df-drive",
        name: "DF drive",
        description: "Five coherent lanes into bearings, crossed into a fix as you drive.",
        body: packed_data!("examples/df-drive.json"),
    },
    Example {
        id: "vor-fix",
        name: "VOR fix",
        description: "Two VOR radials crossed into your position on the Map.",
        body: packed_data!("examples/vor-fix.json"),
    },
    Example {
        id: "passive-radar",
        name: "Passive radar",
        description: "Aircraft echoes of a broadcast FM station, without transmitting.",
        body: packed_data!("examples/passive-radar.json"),
    },
    Example {
        id: "beam-steer",
        name: "Beam steering",
        description: "Aim the array at whatever the direction finder currently sees.",
        body: packed_data!("examples/beam-steer.json"),
    },
    Example {
        id: "stitch-wide",
        name: "Stitch wide",
        description: "Lanes on adjacent slices, joined into one band wider than the radio.",
        body: packed_data!("examples/stitch-wide.json"),
    },
    Example {
        id: "array-lab",
        name: "Array lab",
        description: "Bearing over frequency, baseline visibilities and polarisation.",
        body: packed_data!("examples/array-lab.json"),
    },
    Example {
        id: "fm-transceiver",
        name: "FM transceiver",
        description: "Talk and listen on 2 m FM with a transmit-capable radio.",
        body: packed_data!("examples/fm-transceiver.json"),
    },
    Example {
        id: "dmr-transceiver",
        name: "DMR transceiver",
        description: "Talk, listen and send texts to DMR radios on 70 cm.",
        body: packed_data!("examples/dmr-transceiver.json"),
    },
    Example {
        id: "fm-broadcast",
        name: "FM broadcast",
        description: "Plays an audio file as broadcast FM and listens to it.",
        body: packed_data!("examples/fm-broadcast.json"),
    },
    Example {
        id: "hf-transceiver",
        name: "SSB transceiver",
        description: "Voice on 20 m upper sideband, both ways.",
        body: packed_data!("examples/hf-transceiver.json"),
    },
    Example {
        id: "am-transceiver",
        name: "AM transceiver",
        description: "AM voice on 10 m, both ways.",
        body: packed_data!("examples/am-transceiver.json"),
    },
    Example {
        id: "aprs-beacon",
        name: "APRS beacon",
        description: "Sends your position as APRS and maps what others send.",
        body: packed_data!("examples/aprs-beacon.json"),
    },
    Example {
        id: "keyboard-modes",
        name: "Keyboard modes",
        description: "RTTY, PSK and CW on 20 m, both ways.",
        body: packed_data!("examples/keyboard-modes.json"),
    },
    Example {
        id: "ft8-contacts",
        name: "FT8 contacts",
        description: "Decode FT8 and FT4 and answer in your slot.",
        body: packed_data!("examples/ft8-contacts.json"),
    },
    Example {
        id: "signal-lab",
        name: "Signal lab",
        description: "Tones, sweeps and ISM codes into a contained link.",
        body: packed_data!("examples/signal-lab.json"),
    },
    Example {
        id: "mimo-link",
        name: "MIMO link",
        description: "Two streams over two antennas, sent and taken apart again.",
        body: packed_data!("examples/mimo-link.json"),
    },
    Example {
        id: "voice-chat-gateway",
        name: "Voice chat gateway",
        description: "A 2 m FM channel linked to Discord, TeamSpeak or Matrix.",
        body: packed_data!("examples/voice-chat-gateway.json"),
    },
    Example {
        id: "weekly-net",
        name: "Weekly net",
        description: "Opens the radio and records the club net every Wednesday evening.",
        body: packed_data!("examples/weekly-net.json"),
    },
];

#[derive(Debug)]
pub(crate) enum ExampleError {
    Unknown(String),
    Malformed { id: String, detail: String },
}

impl std::fmt::Display for ExampleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown(id) => write!(f, "no such example: {id}"),
            Self::Malformed { id, detail } => write!(f, "the {id} example is malformed: {detail}"),
        }
    }
}

impl std::error::Error for ExampleError {}

fn parse(id: &str, body: &[u8]) -> Result<serde_json::Value, ExampleError> {
    let malformed = |detail: String| ExampleError::Malformed {
        id: id.to_owned(),
        detail,
    };
    let raw = inflate(body).map_err(|err| malformed(err.to_string()))?;
    serde_json::from_slice(&raw).map_err(|err| malformed(err.to_string()))
}

pub(crate) fn export(id: &str) -> Result<serde_json::Value, ExampleError> {
    let example = EXAMPLES
        .iter()
        .find(|example| example.id == id)
        .ok_or_else(|| ExampleError::Unknown(id.to_owned()))?;
    parse(example.id, example.body)
}

pub(crate) fn all() -> Result<Vec<ExampleInfo>, ExampleError> {
    EXAMPLES
        .iter()
        .map(|example| {
            let document = parse(example.id, example.body)?;
            let parsed: WorkspaceExport =
                crate::json::from_value(&document).map_err(|err| ExampleError::Malformed {
                    id: example.id.to_owned(),
                    detail: err.to_string(),
                })?;
            Ok(ExampleInfo {
                id: example.id.to_owned(),
                name: example.name.to_owned(),
                description: example.description.to_owned(),
                needs: ExampleNeeds::of(&parsed.snapshot.graph, &parsed.state),
                node_kinds: kinds_in(&parsed.snapshot.graph),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use sdrmm_wire::{NodeKind, WorkspaceExport};

    use super::*;

    #[test]
    fn every_example_parses_and_lists() {
        let listed = all().expect("examples list");
        assert_eq!(listed.len(), EXAMPLES.len());
    }

    #[test]
    fn ids_are_unique_and_match_their_filenames() {
        let mut seen = BTreeSet::new();
        for example in EXAMPLES {
            assert!(seen.insert(example.id), "duplicate id {}", example.id);
            let path = format!("data/examples/{}.json", example.id);
            assert!(std::path::Path::new(&path).exists(), "missing {path}");
        }
    }

    #[test]
    fn every_example_carries_a_note() {
        for info in all().expect("examples list") {
            assert!(
                info.node_kinds.contains(&NodeKind::Note),
                "{} has no note",
                info.id
            );
        }
    }

    #[test]
    fn an_unknown_id_is_an_unknown_error() {
        assert!(matches!(export("nope"), Err(ExampleError::Unknown(_))));
    }

    #[test]
    fn malformed_bytes_name_the_example() {
        let err = parse("broken", b"not gzip").expect_err("malformed");
        assert!(matches!(&err, ExampleError::Malformed { id, .. } if id == "broken"));
    }

    #[test]
    fn the_no_radio_example_needs_no_hardware() {
        let info = all()
            .expect("examples list")
            .into_iter()
            .find(|e| e.id == "no-radio")
            .expect("no-radio");
        assert_eq!(info.needs.radios, 0);
        assert_eq!(info.needs.recordings, 0);
    }

    #[test]
    fn each_example_asks_for_the_hardware_its_graph_implies() {
        let listed = all().expect("examples list");
        let needs = |id: &str| {
            listed
                .iter()
                .find(|e| e.id == id)
                .map(|e| (e.needs.radios, e.needs.recordings, e.needs.lanes))
                .expect(id)
        };
        assert_eq!(needs("no-radio"), (0, 0, 0));
        assert_eq!(needs("satellite-pass"), (1, 0, 0));
        assert_eq!(needs("radiosonde-track"), (1, 0, 0));
        assert_eq!(needs("sky-scan"), (1, 0, 0));
        assert_eq!(needs("hydrogen-line"), (1, 0, 0));
        assert_eq!(needs("record-replay"), (0, 1, 0));
        assert_eq!(needs("scanner-sweep"), (1, 0, 0));
        assert_eq!(needs("hf-station"), (1, 0, 0));
        assert_eq!(needs("trunked-talkgroups"), (1, 0, 0));
        assert_eq!(needs("network-feed"), (1, 0, 0));
        assert_eq!(needs("vor-fix"), (1, 0, 0));
        assert_eq!(needs("fm-transceiver"), (1, 0, 0));
        assert_eq!(needs("dmr-transceiver"), (1, 0, 0));
        assert_eq!(needs("fm-broadcast"), (1, 0, 0));
        assert_eq!(needs("aprs-beacon"), (1, 0, 0));
        assert_eq!(needs("keyboard-modes"), (1, 0, 0));
        assert_eq!(needs("ft8-contacts"), (1, 0, 0));
        assert_eq!(needs("signal-lab"), (1, 0, 0));
        assert_eq!(needs("voice-chat-gateway"), (1, 0, 0));
        assert_eq!(needs("weekly-net"), (1, 0, 0));
    }

    #[test]
    fn every_node_kind_has_an_example() {
        let mut covered = BTreeSet::new();
        for info in all().expect("examples list") {
            covered.extend(info.node_kinds);
        }
        for template in crate::templates::all() {
            if let Some(patch) = &template.patch {
                covered.extend(patch.nodes.iter().map(|node| node.body.kind()));
            }
        }
        let missing: Vec<NodeKind> = NodeKind::ALL
            .iter()
            .filter(|kind| !covered.contains(kind))
            .copied()
            .collect();
        assert!(missing.is_empty(), "no example shows {missing:?}");
    }

    fn graphs() -> Vec<(&'static str, sdrmm_wire::PatchGraph)> {
        EXAMPLES
            .iter()
            .map(|example| {
                let parsed: WorkspaceExport =
                    crate::json::from_value(&export(example.id).expect("export"))
                        .expect(example.id);
                (example.id, parsed.snapshot.graph)
            })
            .collect()
    }

    #[test]
    fn every_encoder_has_an_example() {
        let used: BTreeSet<String> = graphs()
            .iter()
            .flat_map(|(_, graph)| graph.nodes.iter())
            .filter_map(|node| match &node.body {
                sdrmm_wire::NodeBody::Encoder(encoder) => Some(encoder.encoder_type.clone()),
                _ => None,
            })
            .collect();
        let missing: Vec<String> = sdrmm_engine::Engine::new(None)
            .encoder_types()
            .into_iter()
            .map(|encoder| encoder.type_id)
            .filter(|type_id| !used.contains(type_id))
            .collect();
        assert!(missing.is_empty(), "no example sends {missing:?}");
    }

    #[test]
    fn every_example_resolves_without_a_refused_wire() {
        let descriptors = sdrmm_engine::Engine::new(None).channel_types();
        let ctx = sdrmm_wire::patch::resolve::ResolveCtx {
            descriptors: Some(&descriptors),
            live: None,
        };
        for (id, graph) in graphs() {
            let (_, refused) = sdrmm_wire::patch::resolve::compile_draft(&graph, &ctx);
            assert!(refused.is_empty(), "{id}: {refused:?}");
        }
    }

    #[test]
    fn the_array_examples_ask_for_lanes() {
        let listed = all().expect("examples list");
        for id in [
            "df-drive",
            "passive-radar",
            "beam-steer",
            "stitch-wide",
            "array-lab",
        ] {
            let info = listed.iter().find(|e| e.id == id).expect(id);
            assert!(
                info.needs.lanes >= 2,
                "{id} asks for {} lanes",
                info.needs.lanes
            );
        }
    }

    #[test]
    fn no_example_loses_a_wire_on_import() {
        for example in EXAMPLES {
            let shipped: WorkspaceExport =
                crate::json::from_value(&export(example.id).expect("export")).expect(example.id);
            let mut document = export(example.id).expect("export");
            let notices = crate::store::upgrade_import(&mut document);
            assert!(
                notices.is_empty(),
                "{} imports with notices: {notices:?}",
                example.id
            );
            let imported: WorkspaceExport = crate::json::from_value(&document).expect(example.id);
            assert_eq!(
                imported.snapshot.graph.edges, shipped.snapshot.graph.edges,
                "{} loses wires on import",
                example.id
            );
        }
    }

    #[test]
    fn every_example_imports() {
        let store = crate::store::Store::open(None).expect("store");
        for example in EXAMPLES {
            let mut document = export(example.id).expect("export");
            let notices = crate::store::upgrade_import(&mut document);
            let parsed: WorkspaceExport = crate::json::from_value(&document).expect(example.id);
            store.import_workspace(&parsed, &notices).expect(example.id);
        }
    }
}
