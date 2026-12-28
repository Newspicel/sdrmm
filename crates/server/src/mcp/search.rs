use axum::http::Method;
use sdrmm_wire::{DeviceRef, NodeKind, PatchCatalog};
use serde_json::{Value, json};

use super::{
    Refused,
    api::{Api, Caller},
    args::{Scope, SearchArgs},
    guides, look,
};
use crate::{AppState, rest::AppError};

const HITS: usize = 20;
const MAX_HITS: usize = 200;
const ABOUT_CHARS: usize = 160;
const EVERYWHERE: &[Scope] = &[
    Scope::Node,
    Scope::NodeType,
    Scope::Decoder,
    Scope::Encoder,
    Scope::Processor,
    Scope::Device,
    Scope::Workspace,
    Scope::Example,
    Scope::Template,
    Scope::Preset,
    Scope::Bookmark,
    Scope::Recording,
    Scope::AudioRecording,
    Scope::Band,
    Scope::Tool,
    Scope::Guide,
    Scope::Api,
];

pub(super) struct Hit {
    scope: Scope,
    id: String,
    name: String,
    about: String,
    range_hz: Option<(f64, f64)>,
    more: Value,
}

impl Hit {
    fn new(scope: Scope, id: &str, name: &str, about: &str) -> Self {
        Self {
            scope,
            id: id.to_owned(),
            name: name.to_owned(),
            about: about.to_owned(),
            range_hz: None,
            more: Value::Null,
        }
    }

    fn view(&self) -> Value {
        let mut view = json!({
            "ref": format!("{}:{}", tag(self.scope), self.id),
            "name": self.name,
        });
        if !self.about.is_empty() {
            let about: String = self.about.chars().take(ABOUT_CHARS).collect();
            view["about"] = json!(about);
        }
        if let Some((from, to)) = self.range_hz {
            view["hz"] = if from == to {
                json!(from)
            } else {
                json!([from, to])
            };
        }
        if let Some(more) = self.more.as_object() {
            for (key, value) in more {
                view[key] = value.clone();
            }
        }
        view
    }
}

fn tag(scope: Scope) -> String {
    json!(scope).as_str().unwrap_or_default().to_owned()
}

pub(super) enum Wanted {
    Words(Vec<String>),
    Hz(f64),
}

/// The frequency a query names, such as "446 MHz", "446.00625mhz" or "7074 khz".
pub(super) fn wanted(query: &str) -> Wanted {
    let text = query.trim().to_lowercase();
    let units = [("ghz", 1e9), ("mhz", 1e6), ("khz", 1e3), ("hz", 1.0)];
    let hz = units.iter().find_map(|(unit, scale)| {
        let number: f64 = text.strip_suffix(unit)?.trim().parse().ok()?;
        number.is_finite().then_some(number * scale)
    });
    match hz {
        Some(hz) => Wanted::Hz(hz),
        None => Wanted::Words(text.split_whitespace().map(str::to_owned).collect()),
    }
}

/// How well `hit` answers, lower first. None when a word is missing.
fn rank(hit: &Hit, wanted: &Wanted) -> Option<u32> {
    let words = match wanted {
        Wanted::Hz(hz) => {
            let (from, to) = hit.range_hz?;
            let near = if from == to { 5_000.0 } else { 0.0 };
            return (from - near..=to + near)
                .contains(hz)
                .then_some(((to - from) / 1e3).min(f64::from(u32::MAX)) as u32);
        }
        Wanted::Words(words) => words,
    };
    let (id, name) = (hit.id.to_lowercase(), hit.name.to_lowercase());
    let about = hit.about.to_lowercase();
    words.iter().try_fold(0, |sum, word| {
        let score = if id == *word || name == *word {
            0
        } else if id.starts_with(word) || name.starts_with(word) {
            2
        } else if id.contains(word) || name.contains(word) {
            4
        } else if about.contains(word) {
            10
        } else {
            return None;
        };
        Some(sum + score)
    })
}

pub(super) async fn search(
    state: &AppState,
    (api, caller): (&Api, &Caller),
    args: &SearchArgs,
) -> Result<Value, Refused> {
    let scopes = if args.scopes.is_empty() {
        if args.query.trim().is_empty() {
            return Err(Refused::new("give a query, or scopes to list"));
        }
        EVERYWHERE
    } else {
        &args.scopes
    };
    let mut hits = Vec::new();
    let mut unavailable = Vec::new();
    for &scope in scopes {
        let found = match remote(scope, &args.query) {
            Some(path) => api
                .json(caller, Method::GET, &path, None)
                .await
                .map(|answer| listed(scope, &answer)),
            None => local(state, api, scope).await,
        };
        match found {
            Ok(found) => hits.extend(found),
            Err(err) => unavailable.push(json!({ "scope": scope, "why": err.text() })),
        }
    }
    let wanted = wanted(&args.query);
    let mut ranked: Vec<(u32, Hit)> = hits
        .into_iter()
        .filter_map(|hit| {
            let rank = if hit.scope == Scope::Satellite {
                Some(0)
            } else {
                rank(&hit, &wanted)
            };
            Some((rank?, hit))
        })
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    let total = ranked.len();
    let shown = args.limit.unwrap_or(HITS).clamp(1, MAX_HITS);
    let hits: Vec<Value> = ranked
        .iter()
        .take(shown)
        .map(|(_, hit)| hit.view())
        .collect();
    let mut answer = json!({ "total": total, "hits": hits });
    if total > shown {
        answer["more"] = json!("raise limit, add words or name scopes");
    }
    if !unavailable.is_empty() {
        answer["unavailable"] = json!(unavailable);
    }
    Ok(answer)
}

fn remote(scope: Scope, query: &str) -> Option<String> {
    let path = match scope {
        Scope::Example => "/api/examples",
        Scope::Template => "/api/templates",
        Scope::Preset => "/api/presets",
        Scope::Bookmark => "/api/bookmarks",
        Scope::Recording => "/api/recordings",
        Scope::AudioRecording => "/api/audiorecordings",
        Scope::Tool => "/api/tools",
        Scope::Satellite => {
            let query: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
            return Some(format!("/api/satellites?q={query}"));
        }
        _ => return None,
    };
    Some(path.to_owned())
}

/// The rows of a list answer, whatever it calls their id and name.
fn listed(scope: Scope, answer: &Value) -> Vec<Hit> {
    let rows = answer
        .as_array()
        .or_else(|| answer.as_object()?.values().find_map(Value::as_array));
    let text = |row: &Value, keys: &[&str]| {
        keys.iter().find_map(|key| match row.get(*key)? {
            Value::String(text) => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
    };
    rows.into_iter()
        .flatten()
        .filter_map(|row| {
            let id = text(row, &["id", "catalog", "file", "name"])?;
            let name = text(row, &["name", "label", "title", "file"]).unwrap_or_else(|| id.clone());
            let about = text(row, &["description", "summary", "note", "group"]);
            let hz = ["freq_hz", "center_hz"]
                .iter()
                .find_map(|key| row.get(*key)?.as_f64());
            Some(Hit {
                range_hz: hz.map(|hz| (hz, hz)),
                ..Hit::new(scope, &id, &name, &about.unwrap_or_default())
            })
        })
        .collect()
}

async fn local(state: &AppState, api: &Api, scope: Scope) -> Result<Vec<Hit>, Refused> {
    match scope {
        Scope::Device => devices(state).await,
        Scope::Node | Scope::Workspace => {
            let state = state.clone();
            let found = tokio::task::spawn_blocking(move || stored(&state, scope))
                .await
                .map_err(AppError::from)??;
            Ok(found)
        }
        Scope::Api => Ok(api
            .operations()
            .map(|call| {
                let id = format!("{} {}", call.method, call.path);
                Hit::new(scope, &id, &call.id.replace('_', " "), call.about)
            })
            .collect()),
        Scope::Guide => Ok(guides::GUIDES
            .iter()
            .map(|guide| Hit::new(scope, guide.id, guide.title, guide.about))
            .collect()),
        Scope::Band => Ok(bands()),
        _ => Ok(kinds(state, scope)),
    }
}

async fn devices(state: &AppState) -> Result<Vec<Hit>, Refused> {
    let engine = state.engine.clone();
    let found = tokio::task::spawn_blocking(move || engine.probe_devices())
        .await
        .map_err(AppError::from)?;
    Ok(found
        .iter()
        .map(|info| Hit {
            more: json!({ "device": DeviceRef::from_info(info) }),
            ..Hit::new(Scope::Device, &info.id(), &info.label, "")
        })
        .collect())
}

fn stored(state: &AppState, scope: Scope) -> Result<Vec<Hit>, AppError> {
    if scope == Scope::Workspace {
        let stored = state.store.list_workspaces()?;
        return Ok(stored
            .workspaces
            .iter()
            .map(|info| Hit::new(scope, &info.id.to_string(), &info.name, ""))
            .collect());
    }
    let Some(detail) = state.store.active_workspace()? else {
        return Ok(Vec::new());
    };
    Ok(detail
        .snapshot
        .graph
        .nodes
        .iter()
        .map(|node| {
            let name = look::title(node);
            let about = format!(
                "{} {}",
                node.body.kind(),
                look::picked(&node.body).unwrap_or_default()
            );
            let saved = detail.state.channel(&node.id);
            Hit {
                range_hz: saved
                    .map(|saved| (saved.settings.frequency_hz, saved.settings.frequency_hz)),
                ..Hit::new(scope, &node.id, &name, about.trim())
            }
        })
        .collect())
}

fn kinds(state: &AppState, scope: Scope) -> Vec<Hit> {
    match scope {
        Scope::NodeType => NodeKind::ALL
            .iter()
            .map(|kind| Hit::new(scope, kind.as_str(), kind.name(), kind.summary()))
            .collect(),
        Scope::Decoder => state
            .engine
            .channel_types()
            .iter()
            .map(|decoder| Hit {
                more: json!({ "bandwidth_hz": decoder.bandwidth_hz }),
                ..Hit::new(scope, &decoder.type_id, &decoder.name, &decoder.summary)
            })
            .collect(),
        Scope::Encoder => sdrmm_decoder::encoder::encoders()
            .iter()
            .map(|encoder| Hit::new(scope, &encoder.type_id, &encoder.name, &encoder.summary))
            .collect(),
        Scope::Processor => PatchCatalog::build()
            .processors
            .iter()
            .map(|kind| Hit::new(scope, &kind.type_id, &kind.name, &kind.summary))
            .collect(),
        _ => Vec::new(),
    }
}

fn bands() -> Vec<Hit> {
    let regions = crate::bandplan::regions();
    let mut hits: Vec<Hit> = regions
        .regions
        .iter()
        .map(|region| Hit::new(Scope::Band, &region.id, &region.name, "band plan region"))
        .collect();
    if let Some(plan) = crate::bandplan::plan(&regions.default_region) {
        hits.extend(plan.allocations.iter().map(|band| Hit {
            range_hz: Some((band.start_hz, band.stop_hz)),
            ..Hit::new(Scope::Band, &band.id, &band.name, &band.official_name)
        }));
    }
    hits
}

pub(super) fn describe(state: &AppState, api: &Api, reference: &str) -> Result<Value, Refused> {
    let unknown = || {
        Refused::new(format!(
            "nothing to describe at {reference:?}; search gives refs of node_type, decoder, \
             encoder, processor, guide and api"
        ))
    };
    let (scope, id) = reference.split_once(':').ok_or_else(unknown)?;
    let found = match scope {
        "node_type" => NodeKind::parse(id).map(|kind| node_type(api, kind)),
        "decoder" => state
            .engine
            .channel_types()
            .iter()
            .find(|decoder| decoder.type_id == id)
            .map(|decoder| {
                let mut view = json!(decoder);
                if let Some(fields) = view.as_object_mut() {
                    fields.remove("signatures");
                    fields.remove("trial");
                }
                view
            }),
        "encoder" => sdrmm_decoder::encoder::encoders()
            .iter()
            .find(|encoder| encoder.type_id == id)
            .map(|encoder| json!(encoder)),
        "processor" => PatchCatalog::build()
            .processors
            .iter()
            .find(|kind| kind.type_id == id)
            .map(|kind| json!(kind)),
        "guide" => {
            guides::guide(id).map(|guide| json!({ "title": guide.title, "text": guide.text }))
        }
        "api" => api.describe(id),
        "schema" => api.schema(id),
        _ => None,
    };
    found.ok_or_else(unknown)
}

fn node_type(api: &Api, kind: NodeKind) -> Value {
    let info = kind.info();
    let ports: Vec<Value> = info
        .ports
        .iter()
        .map(|port| {
            json!({
                "name": port.name,
                "direction": port.direction,
                "type": port.port_type,
                "note": port.note,
            })
        })
        .collect();
    json!({
        "kind": kind.as_str(),
        "name": info.name,
        "summary": info.summary,
        "takes_type_from": info.picks,
        "ports": ports,
        "default_data": json!(info.default_body).get("data"),
        "data_schema": api.node_data(kind.as_str()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frequency_is_read_with_its_unit() {
        let hz = |text| match wanted(text) {
            Wanted::Hz(hz) => hz,
            Wanted::Words(words) => panic!("read as {words:?}"),
        };
        assert_eq!(hz("446 MHz"), 446e6);
        assert_eq!(hz("7074khz"), 7_074_000.0);
        assert!(matches!(wanted("dmr voice"), Wanted::Words(words) if words.len() == 2));
        assert!(matches!(wanted("mhz"), Wanted::Words(_)));
    }

    #[test]
    fn an_exact_name_beats_a_mention() {
        let words = wanted("nfm");
        let exact = Hit::new(Scope::Decoder, "nfm", "Narrow FM", "");
        let mention = Hit::new(Scope::Decoder, "pocsag", "POCSAG", "pagers over nfm");
        assert!(rank(&exact, &words) < rank(&mention, &words));
        assert_eq!(rank(&exact, &wanted("nfm tetra")), None);
    }
}
