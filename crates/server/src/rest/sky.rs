use sdrmm_wire::SpectrumQuery;

use super::{
    ApiError, AppError, AppState, IntoResponse, OpenApiRouter, Path, Query, Response, State,
    header, routes,
};
use crate::{sky_maps::SkyMapRefusal, spectrometers::SpectrometerRefusal};

const FITS: &str = "application/fits";

pub(super) fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(download_spectrum))
        .routes(routes!(download_sky_map))
}

/// A FITS file as a download named after what it holds and when it was taken.
fn fits_download(name: &str, body: Vec<u8>) -> Response {
    let stamp = jiff::Timestamp::now().strftime("%Y%m%dT%H%M%SZ");
    (
        [
            (header::CONTENT_TYPE, FITS.to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}-{stamp}.fits\""),
            ),
        ],
        body,
    )
        .into_response()
}

impl From<SpectrometerRefusal> for AppError {
    fn from(refusal: SpectrometerRefusal) -> Self {
        match refusal {
            SpectrometerRefusal::Missing(node) => {
                Self::not_found(format!("No spectrometer {node}"))
            }
            SpectrometerRefusal::Empty => Self::conflict("Nothing integrated yet"),
        }
    }
}

impl From<SkyMapRefusal> for AppError {
    fn from(refusal: SkyMapRefusal) -> Self {
        match refusal {
            SkyMapRefusal::Missing(node) => Self::not_found(format!("No sky map {node}")),
            SkyMapRefusal::Failed(error) => Self::internal(error),
        }
    }
}

#[utoipa::path(
    get, path = "/api/spectrometer/{node}/spectrum.fits",
    params(("node" = String, Path, description = "Spectrometer node id"), SpectrumQuery),
    responses(
        (
            status = 200,
            description = "The reduced spectrum as a FITS image on its frequency axis",
            content((Vec<u8> = "application/fits")),
        ),
        (status = 404, description = "No spectrometer with that id", body = ApiError),
        (status = 409, description = "Nothing integrated yet", body = ApiError),
    ),
)]
pub(super) async fn download_spectrum(
    State(state): State<AppState>,
    Path(node): Path<String>,
    Query(query): Query<SpectrumQuery>,
) -> Result<Response, AppError> {
    let body = state.spectrometers.fits(&node, query.take)?;
    Ok(fits_download("spectrum", body))
}

#[utoipa::path(
    get, path = "/api/sky-map/{node}/map.fits",
    params(("node" = String, Path, description = "Sky map node id")),
    responses(
        (
            status = 200,
            description = "The map as an all sky FITS image in plate carree",
            content((Vec<u8> = "application/fits")),
        ),
        (status = 404, description = "No sky map with that id", body = ApiError),
    ),
)]
pub(super) async fn download_sky_map(
    State(state): State<AppState>,
    Path(node): Path<String>,
) -> Result<Response, AppError> {
    let body = state.sky_maps.fits(&node)?;
    Ok(fits_download("sky-map", body))
}
