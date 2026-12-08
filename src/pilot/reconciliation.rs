//! Shift totals and append-only operational corrections. Not a payment ledger.

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

use super::{
    Result, problem,
    scope::{Actor, actor, ensure_unpaused, lock_operation},
};
use crate::models::user::CurrentUser;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct VoidSale {
    reason: String,
}

#[derive(FromRow, Serialize)]
pub(super) struct VoidReceipt {
    sale_id: Uuid,
    manager_id: Uuid,
    operation_id: Uuid,
    reason: String,
    recorded_at: DateTime<Utc>,
}

#[derive(Serialize)]
pub(super) struct ShiftSummary {
    shift_id: Uuid,
    station_id: Uuid,
    closed: bool,
    total_cdf: String,
    voided_sales: i64,
    products: Vec<ProductTotals>,
}

#[derive(FromRow)]
struct SummaryRow {
    product_code: Option<String>,
    quantity_ml: String,
    total_cdf: String,
    sales: i64,
    voided_sales: i64,
}

#[derive(Serialize)]
struct ProductTotals {
    product_code: String,
    quantity_liters: String,
    total_cdf: String,
    sales: i64,
}

const SUMMARIZE: &str = "SELECT s.product_code,
    coalesce(sum(s.quantity_ml) FILTER (WHERE v.sale_id IS NULL),0)::text AS quantity_ml,
    coalesce(sum(s.total_cdf) FILTER (WHERE v.sale_id IS NULL),0)::text AS total_cdf,
    count(*) FILTER (WHERE v.sale_id IS NULL) AS sales,
    count(v.sale_id) AS voided_sales
FROM fuel_sales s LEFT JOIN fuel_sale_voids v ON v.sale_id=s.id
WHERE s.station_id=$1 AND s.shift_id=$2
GROUP BY GROUPING SETS ((s.product_code), ()) ORDER BY s.product_code NULLS FIRST";

fn denied() -> super::PilotError {
    problem(StatusCode::FORBIDDEN, "PILOT_MANAGER_REQUIRED")
}
fn missing() -> super::PilotError {
    problem(StatusCode::NOT_FOUND, "PILOT_RECORD_NOT_FOUND")
}
fn format_liters(milliliters: &str) -> String {
    let Some((int, fraction)) = milliliters.split_at_checked(milliliters.len().saturating_sub(3))
    else {
        return String::new();
    };
    let whole = if int.is_empty() { "0" } else { int };
    format!("{whole}.{fraction:0>3}")
}

pub(super) async fn summary(
    pool: &PgPool,
    user: &CurrentUser,
    shift: Uuid,
) -> Result<ShiftSummary> {
    let mut tx = pool.begin().await?;
    let Actor::Manager(station) = actor(&mut tx, user).await? else {
        return Err(denied());
    };
    let closed = sqlx::query_scalar::<_, bool>(
        "SELECT closed_at IS NOT NULL FROM station_shifts WHERE id=$1 AND station_id=$2 FOR SHARE",
    )
    .bind(shift)
    .bind(station)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(missing)?;
    let mut totals = sqlx::query_as::<_, SummaryRow>(SUMMARIZE)
        .bind(station)
        .bind(shift)
        .fetch_all(&mut *tx)
        .await?
        .into_iter();
    let grand = totals.next().ok_or_else(|| {
        problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            "PILOT_SUMMARY_UNAVAILABLE",
        )
    })?;
    let products = totals
        .filter_map(|p| {
            p.product_code.map(|product_code| ProductTotals {
                product_code,
                quantity_liters: format_liters(&p.quantity_ml),
                total_cdf: p.total_cdf,
                sales: p.sales,
            })
        })
        .collect();
    tx.commit().await?;
    Ok(ShiftSummary {
        shift_id: shift,
        station_id: station,
        closed,
        total_cdf: grand.total_cdf,
        voided_sales: grand.voided_sales,
        products,
    })
}

pub(super) async fn void(
    pool: &PgPool,
    user: &CurrentUser,
    sale: Uuid,
    key: Uuid,
    input: VoidSale,
) -> Result<(bool, VoidReceipt)> {
    if input.reason.trim() != input.reason
        || input.reason.is_empty()
        || input.reason.chars().count() > 240
        || input.reason.chars().any(char::is_control)
    {
        return Err(problem(
            StatusCode::BAD_REQUEST,
            "INVALID_CORRECTION_REASON",
        ));
    }
    let mut tx = pool.begin().await?;
    let Actor::Manager(station) = actor(&mut tx, user).await? else {
        return Err(denied());
    };
    lock_operation(&mut tx, "void-sale", station, key).await?;
    if let Some(existing) = sqlx::query_as::<_, VoidReceipt>("SELECT sale_id,manager_id,operation_id,reason,recorded_at FROM fuel_sale_voids WHERE manager_id=$1 AND operation_id=$2")
    .bind(station)
    .bind(key)
    .fetch_optional(&mut *tx)
    .await?
    {
        if existing.sale_id != sale || existing.reason != input.reason {
            return Err(problem(StatusCode::CONFLICT, "IDEMPOTENCY_CONFLICT"));
        }
        tx.commit().await?;
        return Ok((false, existing));
    }
    ensure_unpaused(&mut tx).await?;
    let closed = sqlx::query_scalar::<_,bool>("SELECT s.closed_at IS NOT NULL FROM station_shifts s JOIN fuel_sales f ON f.station_id=s.station_id AND f.shift_id=s.id WHERE f.id=$1 AND s.station_id=$2 FOR UPDATE OF s")
        .bind(sale).bind(station).fetch_optional(&mut *tx).await?.ok_or_else(missing)?;
    if closed {
        return Err(problem(StatusCode::CONFLICT, "SHIFT_CLOSED"));
    }
    let row=sqlx::query_as::<_,VoidReceipt>("INSERT INTO fuel_sale_voids (sale_id,manager_id,operation_id,reason) VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING RETURNING sale_id,manager_id,operation_id,reason,recorded_at")
        .bind(sale).bind(station).bind(key).bind(input.reason).fetch_optional(&mut *tx).await?.ok_or_else(||problem(StatusCode::CONFLICT,"SALE_ALREADY_VOIDED"))?;
    tx.commit().await?;
    Ok((true, row))
}
