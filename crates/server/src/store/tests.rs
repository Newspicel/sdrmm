use sdrmm_channels::AdsbMessage;
use sdrmm_channels::AprsPacket;
use sdrmm_channels::NfmParams;
use sdrmm_wire::{
    ChannelParams, ChannelSettings, DecodedRecord, DecoderEvent, DeviceBackend, DeviceSettings,
    PRESET_SNAPSHOT_VERSION, PresetDevice,
};

use super::*;

mod codeplugs;
mod decoder_log;
mod recordings;
mod saved;
mod schema;
mod sinks;
mod undo;
mod upgrades;
mod workspaces;

const ME: Option<&str> = Some("me");

fn snapshot() -> PresetSnapshot {
    PresetSnapshot {
        version: PRESET_SNAPSHOT_VERSION,
        devices: vec![PresetDevice {
            node: "device".to_string(),
            device_id: "virtual:band".to_string(),
            settings: DeviceSettings {
                center_hz: Some(100_000_000.0),
                sample_rate: Some(2_048_000.0),
                ..DeviceSettings::default()
            },
            channels: vec![ChannelSettings {
                frequency_hz: 100_100_000.0,
                squelch: sdrmm_wire::Squelch::Manual { level_db: -60.0 },
                params: ChannelParams::new("nfm", &NfmParams::default()).expect("nfm settings"),
                blanker: Default::default(),
                if_filter: Default::default(),
            }],
        }],
    }
}

fn adsb(icao: &str, callsign: &str) -> DecoderEvent {
    DecoderEvent::of(&AdsbMessage {
        icao: icao.to_string(),
        df: Some(17),
        callsign: Some(callsign.to_string()),
        raw: "8D3C6444".to_string(),
        ..AdsbMessage::default()
    })
}

fn aprs(source: &str, tnc2: &str) -> DecoderEvent {
    DecoderEvent::of(&AprsPacket {
        source: source.to_string(),
        destination: "APRS".to_string(),
        tnc2: tnc2.to_string(),
        ..AprsPacket::default()
    })
}

fn record(at: &str, device_set: u32, event: DecoderEvent) -> DecodedRecord {
    DecodedRecord {
        origin: None,
        sinks: Vec::new(),
        callsign: None,
        device_set,
        channel: 0,
        at: at.to_string(),
        freq_hz: 1_090_000_000.0,
        event,
        view: None,
    }
}

fn active(store: &Store) -> i64 {
    store
        .active_workspace_id()
        .expect("read the active workspace")
        .expect("open seeds and activates one")
}

fn query(store: &Store, filter: &DecoderLogQuery) -> (Vec<DecoderLogEntry>, u64) {
    store.query_decoder_log(filter).expect("query")
}

fn without(node: &str) -> WorkspaceSnapshot {
    let mut snapshot = WorkspaceSnapshot::starter();
    snapshot.graph.nodes.retain(|held| held.id != node);
    snapshot
        .graph
        .edges
        .retain(|edge| edge.from.node != node && edge.to.node != node);
    snapshot
}

fn write(store: &Store, id: i64, snapshot: &WorkspaceSnapshot) -> u64 {
    let revision = store.workspace(id).expect("read").info.revision;
    store
        .update_workspace(
            id,
            &UpdateWorkspaceRequest {
                revision,
                name: None,
                snapshot: Some(snapshot.clone()),
            },
            ME,
        )
        .expect("update")
        .info
        .revision
}

fn labelled(node: &str, label: &str) -> WorkspaceSnapshot {
    let mut snapshot = WorkspaceSnapshot::starter();
    if let Some(held) = snapshot.graph.nodes.iter_mut().find(|held| held.id == node) {
        held.label = Some(label.to_owned());
    }
    snapshot
}

fn send(
    store: &Store,
    id: i64,
    revision: u64,
    snapshot: WorkspaceSnapshot,
    author: &str,
) -> WorkspaceDetail {
    store
        .update_workspace(
            id,
            &UpdateWorkspaceRequest {
                revision,
                name: None,
                snapshot: Some(snapshot),
            },
            Some(author),
        )
        .expect("write")
}
