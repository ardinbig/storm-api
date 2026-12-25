//! PostgreSQL shift, quote and receipt operations.

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::{
    Result, problem,
    scope::{Actor, actor, ensure_unpaused, lock_operation},
};
use crate::models::{
    fuel_amount::{Liters, UnitPriceCdf, total_cdf},
    user::CurrentUser,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SaleInput {
    shift_id: Uuid,
    product_code: String,
    quantity_liters: String,
    price_version_id: Uuid,
    external_reference: Option<String>,
}

#[derive(FromRow, Serialize)]
pub(super) struct OpenReceipt {
    id: Uuid,
    station_id: Uuid,
    opened_at: DateTime<Utc>,
}

#[derive(FromRow, Serialize)]
pub(super) struct CloseReceipt {
    id: Uuid,
    station_id: Uuid,
    closed_by: Uuid,
    closed_at: DateTime<Utc>,
}

#[derive(FromRow)]
struct PriceRow {
    product_code: String,
    price_version_id: Uuid,
    unit_price_micro_cdf: i64,
}

#[derive(Serialize)]
pub(super) struct PriceQuote {
    product_code: String,
    price_version_id: Uuid,
    unit_price_cdf: String,
}

#[derive(FromRow)]
pub(super) struct SaleRow {
    pub(super) id: Uuid,
    station_id: Uuid,
    shift_id: Uuid,
    operator_id: Uuid,
    operation_id: Uuid,
    product_code: String,
    price_version_id: Uuid,
    quantity_ml: i64,
    unit_price_micro_cdf: i64,
    total_cdf: i64,
    external_reference: Option<String>,
    recorded_at: DateTime<Utc>,
}

#[derive(Serialize)]
pub(super) struct FuelReceipt {
    id: Uuid,
    station_id: Uuid,
    shift_id: Uuid,
    operator_id: Uuid,
    operation_id: Uuid,
    product_code: String,
    price_version_id: Uuid,
    quantity_liters: String,
    unit_price_cdf: String,
    total_cdf: String,
    external_reference: Option<String>,
    recorded_at: DateTime<Utc>,
}

impl From<SaleRow> for FuelReceipt {
    fn from(row: SaleRow) -> Self {
        Self {
            id: row.id,
            station_id: row.station_id,
            shift_id: row.shift_id,
            operator_id: row.operator_id,
            operation_id: row.operation_id,
            product_code: row.product_code,
            price_version_id: row.price_version_id,
            quantity_liters: decimal(row.quantity_ml, 3),
            unit_price_cdf: decimal(row.unit_price_micro_cdf, 6),
            total_cdf: row.total_cdf.to_string(),
            external_reference: row.external_reference,
            recorded_at: row.recorded_at,
        }
    }
}

fn decimal(value: i64, width: u32) -> String {
    let scale = 10_i64.pow(width);
    format!(
        "{}.{:0width$}",
        value / scale,
        value % scale,
        width = width as usize
    )
}

fn not_found() -> super::PilotError {
    problem(StatusCode::NOT_FOUND, "PILOT_RECORD_NOT_FOUND")
}
fn conflict() -> super::PilotError {
    problem(StatusCode::CONFLICT, "IDEMPOTENCY_CONFLICT")
}
fn invalid_amount() -> super::PilotError {
    problem(StatusCode::BAD_REQUEST, "INVALID_FUEL_AMOUNT")
}

fn catalog_unit_price(micros: i64) -> Result<UnitPriceCdf> {
    UnitPriceCdf::from_micro_cdf(micros).ok_or_else(|| {
        problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            "PILOT_CATALOG_UNAVAILABLE",
        )
    })
}

pub(super) async fn open(
    pool: &PgPool,
    user: &CurrentUser,
    operation: Uuid,
) -> Result<(bool, OpenReceipt)> {
    let mut tx = pool.begin().await?;
    let Actor::Manager(station) = actor(&mut tx, user).await? else {
        return Err(problem(StatusCode::FORBIDDEN, "PILOT_MANAGER_REQUIRED"));
    };
    lock_operation(&mut tx, "open-shift", station, operation).await?;
    if let Some(row) = sqlx::query_as::<_, OpenReceipt>(
        "SELECT id, station_id, opened_at FROM station_shifts WHERE id = $1 AND station_id = $2",
    )
    .bind(operation)
    .bind(station)
    .fetch_optional(&mut *tx)
    .await?
    {
        tx.commit().await?;
        return Ok((false, row));
    }
    ensure_unpaused(&mut tx).await?;
    let row = sqlx::query_as::<_, OpenReceipt>("INSERT INTO station_shifts(id, station_id, opened_by) VALUES ($1,$2,$2) ON CONFLICT DO NOTHING RETURNING id, station_id, opened_at")
        .bind(operation).bind(station).fetch_optional(&mut *tx).await?
        .ok_or_else(|| problem(StatusCode::CONFLICT,"SHIFT_OPEN_CONFLICT"))?;
    tx.commit().await?;
    Ok((true, row))
}

pub(super) async fn close(pool: &PgPool, user: &CurrentUser, shift: Uuid) -> Result<CloseReceipt> {
    let mut tx = pool.begin().await?;
    let Actor::Manager(station) = actor(&mut tx, user).await? else {
        return Err(problem(StatusCode::FORBIDDEN, "PILOT_MANAGER_REQUIRED"));
    };
    // Lock the pause row before locking the shift, matching the sale path.
    // A paused deployment still accepts a naturally idempotent receipt lookup.
    let paused = sqlx::query_scalar::<_, bool>("SELECT * FROM public.pilot_lock_pause()")
        .fetch_optional(&mut *tx)
        .await?
        != Some(false);
    let state = sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
        "SELECT closed_at FROM station_shifts WHERE id = $1 AND station_id = $2 FOR UPDATE",
    )
    .bind(shift)
    .bind(station)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    let row = if state.is_some() {
        sqlx::query_as::<_,CloseReceipt>("SELECT id,station_id,closed_by,closed_at FROM station_shifts WHERE id=$1 AND station_id=$2")
            .bind(shift).bind(station).fetch_one(&mut *tx).await?
    } else {
        if paused {
            return Err(problem(
                StatusCode::SERVICE_UNAVAILABLE,
                "PILOT_WRITES_PAUSED",
            ));
        }
        sqlx::query_as::<_,CloseReceipt>("UPDATE station_shifts SET closed_by=$2, closed_at=clock_timestamp() WHERE id=$1 AND station_id=$2 RETURNING id,station_id,closed_by,closed_at")
            .bind(shift).bind(station).fetch_one(&mut *tx).await?
    };
    tx.commit().await?;
    Ok(row)
}

async fn replay(
    tx: &mut Transaction<'_, Postgres>,
    operator: Uuid,
    key: Uuid,
) -> Result<Option<SaleRow>> {
    Ok(sqlx::query_as::<_, SaleRow>(
        "SELECT * FROM fuel_sales WHERE operator_id=$1 AND operation_id=$2",
    )
    .bind(operator)
    .bind(key)
    .fetch_optional(&mut **tx)
    .await?)
}

pub(super) async fn record(
    pool: &PgPool,
    user: &CurrentUser,
    key: Uuid,
    input: SaleInput,
) -> Result<(bool, FuelReceipt)> {
    let qty = input
        .quantity_liters
        .parse::<Liters>()
        .map_err(|_| invalid_amount())?;
    if input.external_reference.as_deref().is_some_and(|r| {
        r.trim() != r || r.is_empty() || r.chars().count() > 120 || r.chars().any(char::is_control)
    }) {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "INVALID_EXTERNAL_REFERENCE",
        ));
    }
    let mut tx = pool.begin().await?;
    let Actor::Operator { id, station } = actor(&mut tx, user).await? else {
        return Err(problem(StatusCode::FORBIDDEN, "PILOT_OPERATOR_REQUIRED"));
    };
    lock_operation(&mut tx, "fuel-sale", id, key).await?;
    if let Some(row) = replay(&mut tx, id, key).await? {
        // Recover the original outcome before testing conditions for a new write.
        if row.station_id != station {
            return Err(not_found());
        }
        if row.shift_id != input.shift_id
            || row.product_code != input.product_code
            || row.price_version_id != input.price_version_id
            || row.quantity_ml != qty.milliliters()
            || row.external_reference != input.external_reference
        {
            return Err(conflict());
        }
        tx.commit().await?;
        return Ok((false, row.into()));
    }
    ensure_unpaused(&mut tx).await?;
    let closed = sqlx::query_scalar::<_, bool>(
        "SELECT closed_at IS NOT NULL FROM station_shifts WHERE id=$1 AND station_id=$2 FOR SHARE",
    )
    .bind(input.shift_id)
    .bind(station)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    if closed {
        return Err(problem(StatusCode::CONFLICT, "SHIFT_CLOSED"));
    }
    let active = sqlx::query_scalar::<_, Option<Uuid>>("SELECT * FROM public.pilot_lock_price($1)")
        .bind(&input.product_code)
        .fetch_optional(&mut *tx)
        .await?
        .flatten();
    if active != Some(input.price_version_id) {
        return Err(problem(StatusCode::CONFLICT, "PRICE_CHANGED"));
    }
    let micros = sqlx::query_scalar::<_, i64>(
        "SELECT unit_price_micro_cdf FROM pilot_fuel_prices WHERE id=$1 AND product_code=$2",
    )
    .bind(input.price_version_id)
    .bind(&input.product_code)
    .fetch_one(&mut *tx)
    .await?;
    let price = catalog_unit_price(micros)?;
    let total = total_cdf(qty, price).map_err(|_| invalid_amount())?;
    let saved = sqlx::query_as::<_,SaleRow>("INSERT INTO fuel_sales (station_id,shift_id,operator_id,operation_id,product_code,price_version_id,quantity_ml,unit_price_micro_cdf,total_cdf,external_reference) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING *")
        .bind(station).bind(input.shift_id).bind(id).bind(key).bind(input.product_code).bind(input.price_version_id)
        .bind(qty.milliliters()).bind(micros).bind(total).bind(input.external_reference).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok((true, saved.into()))
}

pub(super) async fn recover(pool: &PgPool, user: &CurrentUser, key: Uuid) -> Result<FuelReceipt> {
    let mut tx = pool.begin().await?;
    let Actor::Operator { id, station } = actor(&mut tx, user).await? else {
        return Err(problem(StatusCode::FORBIDDEN, "PILOT_OPERATOR_REQUIRED"));
    };
    let row = replay(&mut tx, id, key)
        .await?
        .filter(|row| row.station_id == station)
        .ok_or_else(not_found)?;
    tx.commit().await?;
    Ok(row.into())
}

pub(super) async fn by_id(pool: &PgPool, user: &CurrentUser, id: Uuid) -> Result<FuelReceipt> {
    let mut tx = pool.begin().await?;
    let actor = actor(&mut tx, user).await?;
    let operator = match actor {
        Actor::Operator { id, .. } => Some(id),
        Actor::Manager(_) => None,
    };
    let row = sqlx::query_as::<_,SaleRow>("SELECT * FROM fuel_sales WHERE id=$1 AND station_id=$2 AND ($3::uuid IS NULL OR operator_id=$3)")
        .bind(id).bind(actor.station()).bind(operator).fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
    tx.commit().await?;
    Ok(row.into())
}

pub(super) async fn catalog(pool: &PgPool, user: &CurrentUser) -> Result<Vec<PriceQuote>> {
    let mut tx = pool.begin().await?;
    actor(&mut tx, user).await?;
    let rows = sqlx::query_as::<_,PriceRow>("SELECT p.code AS product_code,v.id AS price_version_id,v.unit_price_micro_cdf FROM pilot_fuel_products p JOIN pilot_fuel_prices v ON p.active_price_id=v.id ORDER BY p.code")
        .fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|row| PriceQuote {
            product_code: row.product_code,
            price_version_id: row.price_version_id,
            unit_price_cdf: decimal(row.unit_price_micro_cdf, 6),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_persisted_price_is_a_catalog_error_not_an_operator_input_error() {
        let price = catalog_unit_price(2_900_001_002).ok().unwrap();
        assert_eq!(price.micro_cdf(), 2_900_001_002);
        for bad in [0, -1] {
            assert!(matches!(
                catalog_unit_price(bad),
                Err(super::super::PilotError::Problem(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "PILOT_CATALOG_UNAVAILABLE"
                ))
            ));
        }
    }
}
