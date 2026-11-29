//! Fuel pricing business logic.
//!
//! The most recent price per `consumption_type` is considered the current
//! price. When a [`RedisPool`] is provided, `get_by_type` results are
//! cached for `PRICE_TTL` seconds and invalidated on `create`.

use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    errors::AppError,
    models::{
        price::{CreatePriceRequest, FuelPrice},
        user::CurrentUser,
    },
    state::app_state::RedisPool,
    utils::cache,
};

/// Cache TTL for fuel price lookups (30 minutes).
const PRICE_TTL: u64 = 1800;

/// Lists all fuel prices, most recent first.
///
/// # Errors
///
/// Returns [`AppError::Database`] on query failure.
pub async fn list(pool: &PgPool) -> Result<Vec<FuelPrice>, AppError> {
    let prices = sqlx::query_as::<_, FuelPrice>(
        "SELECT id, consumption_type, price::FLOAT8 AS price, price_date
         FROM prices ORDER BY price_date DESC",
    )
    .fetch_all(pool)
    .await?;

    Ok(prices)
}

/// Retrieves the current (most recent) price for a fuel type.
///
/// Results are cached when `redis` is `Some`.
///
/// # Errors
///
/// - [`AppError::NotFound`] — no price defined for this consumption type.
/// - [`AppError::Database`] — query failure.
pub async fn get_by_type(
    pool: &PgPool,
    consumption_type: &str,
    redis: &RedisPool,
) -> Result<FuelPrice, AppError> {
    let key = cache::price_key(consumption_type);

    if let Some(cached) = cache::get::<FuelPrice>(redis, &key).await {
        return Ok(cached);
    }

    let price = sqlx::query_as::<_, FuelPrice>(
        "SELECT id, consumption_type, price::FLOAT8 AS price, price_date
         FROM prices WHERE consumption_type = $1
         ORDER BY price_date DESC LIMIT 1",
    )
    .bind(consumption_type)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| {
        AppError::NotFound(
            format!("No price found for consumption type: {consumption_type}").into(),
        )
    })?;

    cache::set(redis, &key, &price, PRICE_TTL).await;

    Ok(price)
}

/// Requires a signed admin claim backed by a current privileged system role.
pub(crate) async fn require_admin(pool: &PgPool, actor: &CurrentUser) -> Result<(), AppError> {
    if actor.role != "admin" {
        return Err(AppError::Forbidden);
    }
    let id = Uuid::parse_str(&actor.id).map_err(|_| AppError::Forbidden)?;
    let privileged: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM users WHERE id = $1 AND role IN ('admin', 'superadmin'))",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    if !privileged {
        return Err(AppError::Forbidden);
    }
    Ok(())
}

/// Creates a new fuel price record and invalidates the cached price for
/// the corresponding consumption type.
///
/// # Errors
///
/// - [`AppError::BadRequest`] — invalid fuel name or unit price.
/// - [`AppError::Database`] — constraint violation or query failure.
pub async fn create(
    pool: &PgPool,
    input: &CreatePriceRequest,
    redis: &RedisPool,
) -> Result<FuelPrice, AppError> {
    if input.consumption_type.trim().is_empty() || input.consumption_type.chars().count() > 255 {
        return Err(AppError::BadRequest(
            "Fuel type must be nonblank and at most 255 characters".into(),
        ));
    }
    if !input.price.is_finite() || input.price <= 0.0 {
        return Err(AppError::BadRequest(
            "Unit price must be finite and positive".into(),
        ));
    }
    let id = Uuid::new_v4();
    let price = sqlx::query_as::<_, FuelPrice>(
        "INSERT INTO prices (id, consumption_type, price) VALUES ($1, $2, $3)
         RETURNING id, consumption_type, price::FLOAT8 AS price, price_date",
    )
    .bind(id)
    .bind(&input.consumption_type)
    .bind(input.price)
    .fetch_one(pool)
    .await?;

    // Invalidate cached price for this consumption type
    cache::del(redis, &cache::price_key(&input.consumption_type)).await;

    Ok(price)
}
