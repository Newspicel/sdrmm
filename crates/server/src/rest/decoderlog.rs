use super::{
    ApiError, AppError, AppState, DecoderLogEntry, DecoderLogGroupsResponse, DecoderLogQuery,
    DecoderLogResponse, DeletedCount, ExportFormat, IntoResponse, Json, LogGroupKey, Path, Query,
    Response, State, StateScope, header,
};
use crate::event_output::{adif, csv::field, text};

#[utoipa::path(
    get, path = "/api/decoderlog",
    params(DecoderLogQuery),
    responses(
        (
            status = 200,
            description = "Stored decodes, newest first, with the total the filter matches \
                           and the frames lost on the way to the log",
            body = DecoderLogResponse,
        ),
        (status = 400, description = "Malformed filter (`since`/`until`, `limit`)", body = ApiError),
    ),
)]
pub(super) async fn list_decoder_log(
    State(state): State<AppState>,
    Query(filter): Query<DecoderLogQuery>,
) -> Result<Json<DecoderLogResponse>, AppError> {
    let app = state.clone();
    let (entries, total) = tokio::task::spawn_blocking(move || -> Result<_, AppError> {
        let (mut entries, total) = app.store.query_decoder_log(&filter)?;
        present(&app, filter.sink.as_deref(), &mut entries);
        Ok((entries, total))
    })
    .await??;
    Ok(Json(DecoderLogResponse {
        entries,
        total,
        dropped: state.decoder_log_dropped() + state.engine.decoded_dropped(),
    }))
}

#[utoipa::path(
    get, path = "/api/decoderlog/groups/{by}",
    params(("by" = LogGroupKey, Path, description = "What each row stands for"), DecoderLogQuery),
    responses(
        (
            status = 200,
            description = "One row per frequency or station, most recently heard first",
            body = DecoderLogGroupsResponse,
        ),
        (status = 400, description = "Unknown grouping or malformed filter", body = ApiError),
    ),
)]
pub(super) async fn group_decoder_log(
    State(state): State<AppState>,
    Path(by): Path<LogGroupKey>,
    Query(filter): Query<DecoderLogQuery>,
) -> Result<Json<DecoderLogGroupsResponse>, AppError> {
    let store = state.store.clone();
    let (groups, total) =
        tokio::task::spawn_blocking(move || store.group_decoder_log(&filter, by)).await??;
    Ok(Json(DecoderLogGroupsResponse {
        groups,
        total,
        dropped: state.decoder_log_dropped() + state.engine.decoded_dropped(),
    }))
}

#[utoipa::path(
    delete, path = "/api/decoderlog",
    params(DecoderLogQuery),
    responses(
        (status = 200, description = "Entries removed", body = DeletedCount),
        (status = 400, description = "Malformed filter (`since`/`until`, `limit`)", body = ApiError),
    ),
)]
pub(super) async fn clear_decoder_log(
    State(state): State<AppState>,
    Query(filter): Query<DecoderLogQuery>,
) -> Result<Json<DeletedCount>, AppError> {
    let engine = state.engine.clone();
    let store = state.store.clone();
    let deleted = tokio::task::spawn_blocking(move || -> Result<u64, AppError> {
        let deleted = store.delete_decoder_log(&filter)?;
        engine.emit_scope(StateScope::DecoderLog);
        Ok(deleted)
    })
    .await??;
    Ok(Json(DeletedCount { deleted }))
}

#[utoipa::path(
    get, path = "/api/decoderlog/export/{format}",
    params(("format" = ExportFormat, Path, description = "Export encoding"), DecoderLogQuery),
    responses(
        (
            status = 200,
            description = "The matching entries as a downloadable file, capped at the \
                           server's export limit; `limit` is ignored",
            content(
                (String = "text/csv"),
                (Vec<DecoderLogEntry> = "application/json"),
                (String = "text/plain"),
            ),
        ),
        (status = 400, description = "Unknown format or malformed filter", body = ApiError),
    ),
)]
pub(super) async fn export_decoder_log(
    State(state): State<AppState>,
    Path(format): Path<ExportFormat>,
    Query(mut filter): Query<DecoderLogQuery>,
) -> Result<Response, AppError> {
    if matches!(format, ExportFormat::Adif) {
        adif::contacts_only(&mut filter);
    }
    let (content_type, body) = tokio::task::spawn_blocking(move || -> Result<_, AppError> {
        let mut entries = state.store.export_decoder_log(&filter)?;
        present(&state, filter.sink.as_deref(), &mut entries);
        encode(format, &entries)
    })
    .await??;
    let extension = match format {
        ExportFormat::Csv => "csv",
        ExportFormat::Json => "json",
        ExportFormat::Txt => "txt",
        ExportFormat::Adif => "adi",
    };
    let stamp = jiff::Timestamp::now().strftime("%Y%m%dT%H%M%SZ");
    Ok((
        [
            (header::CONTENT_TYPE, content_type.to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"decoderlog-{stamp}.{extension}\""),
            ),
        ],
        body,
    )
        .into_response())
}

fn encode(
    format: ExportFormat,
    entries: &[DecoderLogEntry],
) -> Result<(&'static str, String), AppError> {
    let (content_type, body) = match format {
        ExportFormat::Csv => ("text/csv; charset=utf-8", csv_export(entries)),
        ExportFormat::Json => ("application/json", serde_json::to_string(entries)),
        ExportFormat::Txt => ("text/plain; charset=utf-8", Ok(text_export(entries))),
        ExportFormat::Adif => ("text/plain; charset=utf-8", Ok(adif_export(entries))),
    };
    let body = body
        .map_err(|err| AppError::internal(format!("serializing the decoder-log export: {err}")))?;
    Ok((content_type, body))
}

fn present(state: &AppState, sink: Option<&str>, entries: &mut [DecoderLogEntry]) {
    let resolved = state.resolved.current();
    let keeps_clips = sink.is_none_or(|sink| {
        resolved
            .patch
            .takes_kept(sink, sdrmm_wire::EVENTS_PORT, sdrmm_wire::Keeps::Clips)
    });
    for entry in entries {
        if !keeps_clips {
            entry.event.strip_clip();
        }
        let view = entry.event.present();
        entry.callsign = view
            .callsign
            .as_deref()
            .and_then(|call| state.reference.callsign(call));
        entry.view = Some(view);
    }
}

pub(super) fn csv_export(entries: &[DecoderLogEntry]) -> Result<String, serde_json::Error> {
    let mut out = String::from("at,device_set,channel,kind,freq_hz,station,summary,event\r\n");
    for entry in entries {
        let event = serde_json::to_string(&entry.event)?;
        out.push_str(&field(&entry.at));
        out.push(',');
        out.push_str(&entry.device_set.to_string());
        out.push(',');
        out.push_str(&entry.channel.to_string());
        out.push(',');
        out.push_str(&field(&entry.kind));
        out.push(',');
        out.push_str(&entry.freq_hz.to_string());
        out.push(',');
        out.push_str(&field(entry.station.as_deref().unwrap_or_default()));
        out.push(',');
        out.push_str(&field(&entry.summary));
        out.push(',');
        out.push_str(&field(&event));
        out.push_str("\r\n");
    }
    Ok(out)
}

fn adif_export(entries: &[DecoderLogEntry]) -> String {
    let contacts = entries
        .iter()
        .filter_map(|entry| adif::contact(&entry.event));
    adif::document(contacts, jiff::Timestamp::now())
}

pub(super) fn text_export(entries: &[DecoderLogEntry]) -> String {
    entries
        .iter()
        .map(|entry| {
            text::line(
                &entry.at,
                &entry.kind,
                entry.freq_hz,
                entry.station.as_deref(),
                &entry.summary,
            )
        })
        .collect()
}
