//! Pilot-only fuel operation API. No legacy money handler is mounted here.

pub(crate) mod contract;
pub(crate) mod readiness;
mod reconciliation;
mod records;
mod scope;
pub(crate) mod session;

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::{models::user::CurrentUser, state::app_state::AppState};
use records::{CloseReceipt, FuelReceipt, OpenReceipt, PriceQuote, SaleInput};

type Result<T> = std::result::Result<T, PilotError>;

pub(super) enum PilotError {
    Problem(StatusCode, &'static str),
    Database(sqlx::Error),
}

impl From<sqlx::Error> for PilotError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

impl IntoResponse for PilotError {
    fn into_response(self) -> Response {
        match self {
            Self::Problem(status, code) => (status, Json(json!({"code": code}))).into_response(),
            Self::Database(error) => {
                let database_code = error
                    .as_database_error()
                    .and_then(sqlx::error::DatabaseError::code);
                tracing::error!(
                    code = database_code.as_deref(),
                    "pilot database request failed"
                );
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"code":"PILOT_STORAGE_ERROR"})),
                )
                    .into_response()
            }
        }
    }
}

fn problem(status: StatusCode, code: &'static str) -> PilotError {
    PilotError::Problem(status, code)
}
pub(crate) const IDEMPOTENCY_HEADER_NAME: &str = "idempotency-key";

fn operation_key(headers: &HeaderMap) -> Result<Uuid> {
    let mut keys = headers.get_all(IDEMPOTENCY_HEADER_NAME).iter();
    let key = keys
        .next()
        .and_then(|raw| raw.to_str().ok())
        .and_then(|raw| Uuid::try_parse(raw).ok())
        .filter(|key| !key.is_nil());
    if keys.next().is_some() {
        return Err(problem(StatusCode::BAD_REQUEST, "INVALID_IDEMPOTENCY_KEY"));
    }
    key.ok_or_else(|| problem(StatusCode::BAD_REQUEST, "INVALID_IDEMPOTENCY_KEY"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyObject {}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/auth/logout", post(session::logout))
        .route("/api/v1/station-shifts", post(open_shift))
        .route("/api/v1/station-shifts/{id}/close", post(close_shift))
        .route("/api/v1/fuel-sales", post(record_sale))
        .route("/api/v1/fuel-sales/{id}", get(get_sale))
        .route("/api/v1/fuel-sales/catalog", get(catalog))
        .route("/api/v1/station-shifts/{id}/summary", get(shift_summary))
        .route("/api/v1/station-shifts/{id}/receipts", get(shift_receipts))
        .route("/api/v1/station-shifts/{id}/reconcile", post(compare_shift))
        .route("/api/v1/fuel-sales/{id}/void", post(void_sale))
        .route("/api/v1/fuel-sales/operations/{key}", get(recover_sale))
}

async fn open_shift(
    State(pool): State<PgPool>,
    Extension(user): Extension<CurrentUser>,
    headers: HeaderMap,
    Json(_): Json<EmptyObject>,
) -> Result<(StatusCode, Json<OpenReceipt>)> {
    let (created, receipt) = records::open(&pool, &user, operation_key(&headers)?).await?;
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(receipt),
    ))
}
async fn close_shift(
    State(pool): State<PgPool>,
    Extension(user): Extension<CurrentUser>,
    Path(id): Path<Uuid>,
    Json(_): Json<EmptyObject>,
) -> Result<Json<CloseReceipt>> {
    Ok(Json(records::close(&pool, &user, id).await?))
}
async fn record_sale(
    State(pool): State<PgPool>,
    Extension(user): Extension<CurrentUser>,
    headers: HeaderMap,
    Json(input): Json<SaleInput>,
) -> Result<(StatusCode, Json<FuelReceipt>)> {
    let (created, receipt) = records::record(&pool, &user, operation_key(&headers)?, input).await?;
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(receipt),
    ))
}
async fn get_sale(
    State(pool): State<PgPool>,
    Extension(user): Extension<CurrentUser>,
    Path(id): Path<Uuid>,
) -> Result<Json<FuelReceipt>> {
    Ok(Json(records::by_id(&pool, &user, id).await?))
}
async fn recover_sale(
    State(pool): State<PgPool>,
    Extension(user): Extension<CurrentUser>,
    Path(key): Path<Uuid>,
) -> Result<Json<FuelReceipt>> {
    Ok(Json(records::recover(&pool, &user, key).await?))
}
async fn catalog(
    State(pool): State<PgPool>,
    Extension(user): Extension<CurrentUser>,
) -> Result<Json<Vec<PriceQuote>>> {
    Ok(Json(records::catalog(&pool, &user).await?))
}

async fn shift_summary(
    State(pool): State<PgPool>,
    Extension(user): Extension<CurrentUser>,
    Path(id): Path<Uuid>,
) -> Result<Json<reconciliation::ShiftSummary>> {
    Ok(Json(reconciliation::summary(&pool, &user, id).await?))
}

async fn void_sale(
    State(pool): State<PgPool>,
    Extension(user): Extension<CurrentUser>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<reconciliation::VoidSale>,
) -> Result<(StatusCode, Json<reconciliation::VoidReceipt>)> {
    let (created, row) =
        reconciliation::void(&pool, &user, id, operation_key(&headers)?, input).await?;
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(row),
    ))
}

async fn compare_shift(
    State(pool): State<PgPool>,
    Extension(user): Extension<CurrentUser>,
    Path(id): Path<Uuid>,
    Json(input): Json<reconciliation::StationTotals>,
) -> Result<Json<reconciliation::Comparison>> {
    Ok(Json(
        reconciliation::compare(&pool, &user, id, input).await?,
    ))
}

async fn shift_receipts(
    State(pool): State<PgPool>,
    Extension(user): Extension<CurrentUser>,
    Path(id): Path<Uuid>,
    Query(page): Query<reconciliation::ReceiptQuery>,
) -> Result<Json<reconciliation::ReceiptPage>> {
    Ok(Json(
        reconciliation::receipts(&pool, &user, id, page).await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn database_errors_are_logged_without_the_raw_reason() {
        #[derive(Clone)]
        struct Capture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Capture {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().write(bytes)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let output = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let writer = Capture(output.clone());
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let error = sqlx::Error::Protocol("fixture-private-error".to_owned());
            assert_eq!(
                PilotError::from(error).into_response().status(),
                StatusCode::INTERNAL_SERVER_ERROR
            );
        });
        let bytes = output.lock().unwrap();
        let logs = std::str::from_utf8(&bytes).unwrap();
        assert!(logs.contains("pilot database request failed"));
        assert!(!logs.contains("fixture-private-error"));
    }
}
