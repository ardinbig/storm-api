//! Shift totals and append-only operational corrections. Not a payment ledger.

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

use super::{
    Result, problem,
    records::{FuelReceipt, SaleRow},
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

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StationTotals {
    source_reference: String,
    total_cdf: String,
    products: Vec<ReportedProduct>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ReportedProduct {
    product_code: String,
    quantity_liters: String,
    total_cdf: String,
}

#[derive(Serialize)]
pub(super) struct Comparison {
    matches: bool,
    recorded: ShiftSummary,
    station_totals: StationTotals,
}

fn canonical(raw: &str, scale: usize) -> Option<String> {
    let (whole, fraction) = match raw.split_once('.') {
        Some(parts) if scale > 0 && !parts.1.is_empty() => parts,
        Some(_) => return None,
        None => (raw, ""),
    };
    if whole.is_empty()
        || whole.len() > 39
        || fraction.len() > scale
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let int = whole.trim_start_matches('0');
    let int = if int.is_empty() { "0" } else { int };
    if scale == 0 {
        Some(int.to_owned())
    } else {
        Some(format!("{int}.{fraction:0<scale$}"))
    }
}

pub(super) async fn compare(
    pool: &PgPool,
    user: &CurrentUser,
    shift: Uuid,
    mut external: StationTotals,
) -> Result<Comparison> {
    use std::collections::BTreeMap;
    let invalid = || problem(StatusCode::BAD_REQUEST, "INVALID_STATION_TOTALS");
    if external.source_reference.is_empty()
        || external.source_reference.trim() != external.source_reference
        || external.source_reference.chars().count() > 120
        || external.source_reference.chars().any(char::is_control)
        || external.products.len() > 256
    {
        return Err(invalid());
    }
    let recorded = summary(pool, user, shift).await?;
    external.total_cdf = canonical(&external.total_cdf, 0).ok_or_else(invalid)?;
    let mut expected = BTreeMap::new();
    for product in &mut external.products {
        if product.product_code.is_empty()
            || product.product_code.len() > 64
            || !product
                .product_code
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        {
            return Err(invalid());
        }
        product.quantity_liters = canonical(&product.quantity_liters, 3).ok_or_else(invalid)?;
        product.total_cdf = canonical(&product.total_cdf, 0).ok_or_else(invalid)?;
        if expected
            .insert(
                product.product_code.as_str(),
                (product.quantity_liters.as_str(), product.total_cdf.as_str()),
            )
            .is_some()
        {
            return Err(invalid());
        }
    }
    expected.retain(|_, values| *values != ("0.000", "0"));
    let actual = recorded
        .products
        .iter()
        .filter(|p| p.quantity_liters != "0.000" || p.total_cdf != "0")
        .map(|p| {
            (
                p.product_code.as_str(),
                (p.quantity_liters.as_str(), p.total_cdf.as_str()),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let matches = external.total_cdf == recorded.total_cdf && expected == actual;
    Ok(Comparison {
        matches,
        recorded,
        station_totals: external,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReceiptQuery {
    limit: Option<u16>,
    after_id: Option<Uuid>,
}

#[derive(Serialize)]
struct AuditedReceipt {
    receipt: FuelReceipt,
    correction: Option<VoidReceipt>,
}

#[derive(Serialize)]
pub(super) struct ReceiptPage {
    items: Vec<AuditedReceipt>,
    next_after_id: Option<Uuid>,
}

pub(super) async fn receipts(
    pool: &PgPool,
    user: &CurrentUser,
    shift: Uuid,
    page: ReceiptQuery,
) -> Result<ReceiptPage> {
    let limit = page.limit.unwrap_or(100);
    if !(1..=200).contains(&limit) {
        return Err(problem(StatusCode::BAD_REQUEST, "INVALID_PAGE_LIMIT"));
    }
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
    if !closed {
        return Err(problem(StatusCode::CONFLICT, "SHIFT_NOT_CLOSED"));
    }
    let mut sales = sqlx::query_as::<_, SaleRow>(
        "SELECT * FROM fuel_sales WHERE station_id=$1 AND shift_id=$2 AND ($3::uuid IS NULL OR id>$3) ORDER BY id LIMIT $4",
    ).bind(station).bind(shift).bind(page.after_id).bind(i64::from(limit) + 1).fetch_all(&mut *tx).await?;
    let has_more = sales.len() > usize::from(limit);
    sales.truncate(usize::from(limit));
    let next_after_id = if has_more {
        sales.last().map(|row| row.id)
    } else {
        None
    };
    let ids: Vec<_> = sales.iter().map(|row| row.id).collect();
    let mut corrections: std::collections::HashMap<_,_> = sqlx::query_as::<_, VoidReceipt>(
        "SELECT sale_id,manager_id,operation_id,reason,recorded_at FROM fuel_sale_voids WHERE sale_id=ANY($1)",
    ).bind(&ids).fetch_all(&mut *tx).await?.into_iter().map(|row| (row.sale_id,row)).collect();
    tx.commit().await?;
    let items = sales
        .into_iter()
        .map(|row| AuditedReceipt {
            correction: corrections.remove(&row.id),
            receipt: row.into(),
        })
        .collect();
    Ok(ReceiptPage {
        items,
        next_after_id,
    })
}
