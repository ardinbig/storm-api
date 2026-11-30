//! Station-supplied rates for displaying USD equivalents.

use axum::{
    Extension, Json,
    extract::{State, rejection::JsonRejection},
    http::header::{self, HeaderName},
};
use sqlx::PgPool;

use crate::{
    errors::{AppError, ErrorResponse},
    models::{
        station_rate::{SetStationRateRequest, StationRate},
        user::CurrentUser,
    },
    services::station_rate_service,
};

type RateResponse = ([(HeaderName, &'static str); 1], Json<StationRate>);

fn rate_response(rate: StationRate) -> RateResponse {
    ([(header::CACHE_CONTROL, "no-store")], Json(rate))
}

/// Read your station's rate. Agents use their current assignment. An
/// unassigned agent or a station without a rate receives `cdf_per_usd: null`.
#[utoipa::path(
    get,
    path = "/api/v1/stations/exchange-rate",
    tag = "Stations",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "Current station rate or null", body = StationRate),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "A current station or agent account is required", body = ErrorResponse),
    ),
)]
pub async fn get(
    State(pool): State<PgPool>,
    Extension(actor): Extension<CurrentUser>,
) -> Result<RateResponse, AppError> {
    station_rate_service::get(&pool, &actor)
        .await
        .map(rate_response)
}

/// Replace the current CDF-per-USD display rate for your own station. This
/// does not change any catalog price, consumption record or wallet balance.
#[utoipa::path(
    put,
    path = "/api/v1/stations/exchange-rate",
    tag = "Stations",
    security(("bearer" = [])),
    request_body = SetStationRateRequest,
    responses(
        (status = 200, description = "Saved station rate", body = StationRate),
        (status = 400, description = "Invalid rate or request body", body = ErrorResponse),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "A current station account is required", body = ErrorResponse),
    ),
)]
pub async fn set(
    State(pool): State<PgPool>,
    Extension(actor): Extension<CurrentUser>,
    input: Result<Json<SetStationRateRequest>, JsonRejection>,
) -> Result<RateResponse, AppError> {
    let Json(input) =
        input.map_err(|_| AppError::BadRequest("invalid station rate request".into()))?;
    station_rate_service::set(&pool, &actor, input.cdf_per_usd)
        .await
        .map(rate_response)
}
