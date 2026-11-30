//! Read or update a station rate without converting any stored prices.

use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    errors::AppError,
    models::{
        station_rate::{CdfPerUsd, StationRate},
        user::CurrentUser,
    },
};

/// Read with a live station role or agent assignment, not a token-supplied station ID.
pub(crate) async fn get(pool: &PgPool, actor: &CurrentUser) -> Result<StationRate, AppError> {
    let sql = match actor.role.as_str() {
        "user" => "SELECT trim_scale(cdf_per_usd)::text FROM users WHERE id = $1 AND role = 'user'",
        "agent" => "SELECT trim_scale(u.cdf_per_usd)::text
                    FROM agent_accounts a LEFT JOIN users u ON u.id = a.station_id AND u.role = 'user'
                    WHERE a.id = $1",
        _ => return Err(AppError::Forbidden),
    };
    let cdf_per_usd = sqlx::query_scalar(sql)
        .bind(actor_id(actor)?)
        .fetch_optional(pool)
        .await?
        .ok_or(AppError::Forbidden)?;
    Ok(StationRate { cdf_per_usd })
}

/// Check current role in the same statement as to write.
pub(crate) async fn set(
    pool: &PgPool,
    actor: &CurrentUser,
    cdf_per_usd: String,
) -> Result<StationRate, AppError> {
    if actor.role != "user" {
        return Err(AppError::Forbidden);
    }
    let rate = CdfPerUsd::try_from(cdf_per_usd)?;
    let stored = sqlx::query_scalar(
        "UPDATE users SET cdf_per_usd = $2::numeric WHERE id = $1 AND role = 'user'
         RETURNING trim_scale(cdf_per_usd)::text",
    )
    .bind(actor_id(actor)?)
    .bind(rate.as_str())
    .fetch_optional(pool)
    .await?
    .ok_or(AppError::Forbidden)?;
    Ok(StationRate {
        cdf_per_usd: Some(stored),
    })
}

fn actor_id(actor: &CurrentUser) -> Result<Uuid, AppError> {
    Uuid::parse_str(&actor.id).map_err(|_| AppError::Forbidden)
}
