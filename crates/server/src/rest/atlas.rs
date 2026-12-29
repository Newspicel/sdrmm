use sdrmm_wire::{AtlasEmitters, AtlasPanorama, Emitter, PanoramaQuery};

use super::{
    ApiError, AppError, AppState, IntoResponse, Json, OpenApiRouter, Path, Query, Response, State,
    header, routes,
};
use crate::{atlas::AtlasRefusal, event_output::csv::field};

pub(super) fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_emitters))
        .routes(routes!(get_panorama))
        .routes(routes!(download_emitters))
}

impl From<AtlasRefusal> for AppError {
    fn from(refusal: AtlasRefusal) -> Self {
        match refusal {
            AtlasRefusal::Missing(node) => Self::not_found(format!("No atlas {node}")),
            AtlasRefusal::NoEmitter(id) => Self::not_found(format!("No signal {id}")),
        }
    }
}

#[utoipa::path(
    get, path = "/api/atlas/{node}/emitters",
    params(("node" = String, Path, description = "Atlas node id")),
    responses(
        (status = 200, description = "Every signal the atlas keeps, by frequency", body = AtlasEmitters),
        (status = 404, description = "No atlas with that id", body = ApiError),
    ),
)]
pub(super) async fn get_emitters(
    State(state): State<AppState>,
    Path(node): Path<String>,
) -> Result<Json<AtlasEmitters>, AppError> {
    Ok(Json(state.atlas.emitters(&node)?))
}

#[utoipa::path(
    get, path = "/api/atlas/{node}/panorama",
    params(("node" = String, Path, description = "Atlas node id"), PanoramaQuery),
    responses(
        (status = 200, description = "The swept band over the stretch asked for", body = AtlasPanorama),
        (status = 404, description = "No atlas with that id", body = ApiError),
    ),
)]
pub(super) async fn get_panorama(
    State(state): State<AppState>,
    Path(node): Path<String>,
    Query(query): Query<PanoramaQuery>,
) -> Result<Json<AtlasPanorama>, AppError> {
    Ok(Json(state.atlas.panorama(&node, query)?))
}

#[utoipa::path(
    get, path = "/api/atlas/{node}/emitters.csv",
    params(("node" = String, Path, description = "Atlas node id")),
    responses(
        (status = 200, description = "Every signal the atlas keeps", content((String = "text/csv"))),
        (status = 404, description = "No atlas with that id", body = ApiError),
    ),
)]
pub(super) async fn download_emitters(
    State(state): State<AppState>,
    Path(node): Path<String>,
) -> Result<Response, AppError> {
    let body = csv(&state.atlas.emitters(&node)?.emitters);
    let stamp = jiff::Timestamp::now().strftime("%Y%m%dT%H%M%SZ");
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"atlas-{stamp}.csv\""),
            ),
        ],
        body,
    )
        .into_response())
}

fn csv(emitters: &[Emitter]) -> String {
    let mut out = String::from(
        "frequency_hz,bandwidth_hz,modulation,protocol,confirmed,snr_db,state,known,first_seen,last_seen,rounds_seen,rounds_looked\r\n",
    );
    for emitter in emitters {
        let row = [
            format!("{:.0}", emitter.frequency_hz),
            format!("{:.0}", emitter.bandwidth_hz),
            field(emitter.modulation.label()),
            field(emitter.protocol.as_deref().unwrap_or_default()),
            emitter.confirmed.to_string(),
            format!("{:.1}", emitter.snr_db),
            emitter.state.label().to_owned(),
            emitter.known.to_string(),
            field(&emitter.first_seen),
            field(&emitter.last_seen),
            emitter.rounds_seen.to_string(),
            emitter.rounds_looked.to_string(),
        ];
        out.push_str(&row.join(","));
        out.push_str("\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::{EmitterState, Modulation};

    use super::*;

    #[test]
    fn a_signal_is_one_row_and_a_comma_in_its_name_stays_in_its_cell() {
        let emitter = Emitter {
            frequency_hz: 390_412_500.4,
            bandwidth_hz: 25_000.0,
            modulation: Modulation::Psk4,
            protocol: Some("TETRA, DMO".to_owned()),
            confirmed: true,
            snr_db: 21.26,
            first_seen: "2026-12-29T10:00:00Z".to_owned(),
            last_seen: "2026-12-29T11:00:00Z".to_owned(),
            rounds_seen: 4,
            rounds_looked: 9,
            known: true,
            state: EmitterState::Known,
            ..Emitter::default()
        };
        let rows: Vec<String> = csv(&[emitter]).lines().map(str::to_owned).collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[1],
            format!(
                "390412500,25000,{},\"TETRA, DMO\",true,21.3,known,true,2026-12-29T10:00:00Z,2026-12-29T11:00:00Z,4,9",
                Modulation::Psk4.label()
            )
        );
    }
}
