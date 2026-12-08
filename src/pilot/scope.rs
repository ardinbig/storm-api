//! Resolve live station authority inside the operation's database transaction.

use axum::http::StatusCode;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{Result, problem};
use crate::models::user::CurrentUser;

pub(super) enum Actor {
    Manager(Uuid),
    Operator { id: Uuid, station: Uuid },
}

impl Actor {
    pub(super) const fn station(&self) -> Uuid {
        match *self {
            Self::Manager(station) | Self::Operator { station, .. } => station,
        }
    }
}

pub(super) async fn actor(tx: &mut Transaction<'_, Postgres>, user: &CurrentUser) -> Result<Actor> {
    let denied = || problem(StatusCode::FORBIDDEN, "PILOT_SCOPE_REQUIRED");
    let id = Uuid::try_parse(&user.id).map_err(|_| denied())?;
    match user.role.as_str() {
        "user" => sqlx::query_scalar::<_, Uuid>("SELECT u.id FROM users u JOIN pilot_stations p ON p.station_id = u.id WHERE u.id = $1 AND u.role = 'user' AND p.enabled FOR SHARE OF u, p")
            .bind(id).fetch_optional(&mut **tx).await?.map(Actor::Manager).ok_or_else(denied),
        "agent" => sqlx::query_scalar::<_, Uuid>("SELECT a.station_id FROM agent_accounts a JOIN pilot_stations p ON p.station_id = a.station_id JOIN users u ON u.id = p.station_id WHERE a.id = $1 AND a.password IS NOT NULL AND p.enabled AND u.role = 'user' FOR SHARE OF a, p, u")
            .bind(id).fetch_optional(&mut **tx).await?.map(|station| Actor::Operator { id, station }).ok_or_else(denied),
        _ => Err(denied()),
    }
}

pub(super) async fn ensure_unpaused(tx: &mut Transaction<'_, Postgres>) -> Result<()> {
    let paused = sqlx::query_scalar::<_, bool>(
        "SELECT writes_paused FROM pilot_controls WHERE singleton FOR SHARE",
    )
    .fetch_optional(&mut **tx)
    .await?;
    if paused != Some(false) {
        return Err(problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "PILOT_WRITES_PAUSED",
        ));
    }
    Ok(())
}

// A transaction-scoped lock coordinates claims even before a receipt exists.
// A hash collision serializes unrelated claims but never changes their scope.
pub(super) async fn lock_operation(
    tx: &mut Transaction<'_, Postgres>,
    purpose: &str,
    actor: Uuid,
    operation: Uuid,
) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("storm-pilot:{purpose}:{actor}:{operation}"))
        .execute(&mut **tx)
        .await?;
    Ok(())
}
