use std::time::Duration;

use sdrmm_wire::{DecodedRecord, DecoderLogEntry, DecoderLogQuery};
use serde_json::{Value, json};
use tokio::{sync::broadcast::error::RecvError, time::Instant};

use super::{
    Refused,
    args::{ListenArgs, LogArgs},
};
use crate::AppState;

const ROWS: u32 = 50;
const MAX_ROWS: u32 = 1_000;
const LISTEN_S: u64 = 10;
const MAX_LISTEN_S: u64 = 50;
const HEARD: usize = 50;
const MAX_HEARD: usize = 500;

/// A moment as RFC 3339, from the same or from an age such as "15m".
pub(super) fn moment(text: &str, now: jiff::Timestamp) -> Result<String, Refused> {
    if text.parse::<jiff::Timestamp>().is_ok() {
        return Ok(text.to_owned());
    }
    let unusable = || {
        Refused::new(format!(
            "{text:?} is no time; use RFC 3339 or an age such as 15m, 6h, 2d"
        ))
    };
    let unit = text.chars().last().ok_or_else(unusable)?;
    let count: i64 = text[..text.len() - unit.len_utf8()]
        .trim()
        .parse()
        .map_err(|_| unusable())?;
    let seconds = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3_600,
        'd' => 86_400,
        _ => return Err(unusable()),
    };
    let age = count.checked_mul(seconds).ok_or_else(unusable)?;
    now.checked_sub(jiff::SignedDuration::from_secs(age))
        .map(|at| at.to_string())
        .map_err(|_| unusable())
}

fn list(items: &[String]) -> Option<String> {
    (!items.is_empty()).then(|| items.join(","))
}

fn time(text: Option<&str>) -> Result<Option<String>, Refused> {
    text.map(|text| moment(text, jiff::Timestamp::now()))
        .transpose()
}

pub(super) fn log(state: &AppState, args: &LogArgs) -> Result<Value, Refused> {
    let filter = DecoderLogQuery {
        kinds: list(&args.kinds),
        nodes: list(&args.nodes),
        since: time(args.since.as_deref())?,
        until: time(args.until.as_deref())?,
        q: args.query.clone(),
        limit: Some(args.limit.unwrap_or(ROWS).clamp(1, MAX_ROWS)),
        ..DecoderLogQuery::default()
    };
    let dropped = state.decoder_log_dropped() + state.engine.decoded_dropped();
    let row = |entry: &DecoderLogEntry| {
        if args.detailed {
            json!(entry)
        } else {
            entry_line(entry)
        }
    };
    if let Some(by) = args.group_by {
        let (groups, total) = state
            .store
            .group_decoder_log(&filter, by)
            .map_err(crate::rest::AppError::from)?;
        let groups: Vec<Value> = groups
            .iter()
            .map(|group| {
                json!({
                    "count": group.count,
                    "first_at": group.first_at,
                    "last_at": group.last_at,
                    "airtime_ms": group.airtime_ms,
                    "latest": row(&group.latest),
                })
            })
            .collect();
        return Ok(json!({ "total": total, "groups": groups, "dropped": dropped }));
    }
    let (entries, total) = state
        .store
        .query_decoder_log(&filter)
        .map_err(crate::rest::AppError::from)?;
    let entries: Vec<Value> = entries.iter().map(row).collect();
    Ok(json!({ "total": total, "entries": entries, "dropped": dropped }))
}

fn entry_line(entry: &DecoderLogEntry) -> Value {
    let mut line = json!({
        "id": entry.id,
        "at": entry.at,
        "kind": entry.kind,
        "freq_hz": entry.freq_hz,
        "summary": entry.summary,
    });
    if let Some(station) = &entry.station {
        line["station"] = json!(station);
    }
    if let Some(node) = &entry.node {
        line["node"] = json!(node);
    }
    if entry.repeats > 1 {
        line["repeats"] = json!(entry.repeats);
    }
    line
}

/// The node a live decode comes from: the one it names, or the one its channel was opened for.
fn source(state: &AppState, record: &DecodedRecord) -> Option<String> {
    if let Some(origin) = &record.origin {
        return Some(origin.node.clone());
    }
    state
        .engine
        .snapshot()
        .device_sets
        .iter()
        .find(|set| set.id == record.device_set)?
        .channels
        .iter()
        .find(|channel| channel.id == record.channel)?
        .node
        .clone()
}

pub(super) async fn listen(state: &AppState, args: &ListenArgs) -> Value {
    let mut records = state.engine.subscribe_decoded();
    let started = Instant::now();
    let wait = args.seconds.unwrap_or(LISTEN_S).clamp(1, MAX_LISTEN_S);
    let until = started + Duration::from_secs(wait);
    let most = args.max.unwrap_or(HEARD).clamp(1, MAX_HEARD);
    let mut heard = Vec::new();
    let mut missed = 0;
    while heard.len() < most {
        match tokio::time::timeout_at(until, records.recv()).await {
            Err(_) | Ok(Err(RecvError::Closed)) => break,
            Ok(Err(RecvError::Lagged(count))) => missed += count,
            Ok(Ok(record)) => heard.extend(wanted(state, args, &record)),
        }
    }
    json!({
        "listened_s": started.elapsed().as_secs_f32().round(),
        "count": heard.len(),
        "missed": missed,
        "events": heard,
    })
}

fn wanted(state: &AppState, args: &ListenArgs, record: &DecodedRecord) -> Option<Value> {
    let kind = record.event.kind().to_string();
    if !args.kinds.is_empty() && !args.kinds.contains(&kind) {
        return None;
    }
    let node = source(state, record);
    if !args.nodes.is_empty() && !node.as_ref().is_some_and(|node| args.nodes.contains(node)) {
        return None;
    }
    let summary = match &record.view {
        Some(view) => view.summary.clone(),
        None => record.event.present().summary,
    };
    let mut line = json!({
        "at": record.at,
        "kind": kind,
        "node": node,
        "freq_hz": record.freq_hz,
        "summary": summary,
    });
    if args.detailed {
        line["event"] = json!(record.event);
    }
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_age_counts_back_from_now() {
        let now: jiff::Timestamp = "2026-01-02T00:00:00Z".parse().expect("a time");
        let at = |text| moment(text, now).expect("a moment");
        assert_eq!(at("1d"), "2026-01-01T00:00:00Z");
        assert_eq!(at("90m"), "2026-01-01T22:30:00Z");
        assert_eq!(at("2025-12-01T00:00:00Z"), "2025-12-01T00:00:00Z");
        for bad in ["", "m", "yesterday", "5w", "9223372036854775807d", "5é"] {
            assert!(moment(bad, now).is_err(), "{bad:?}");
        }
    }
}
