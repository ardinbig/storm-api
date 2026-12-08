//! Verify the actual database and migration ledger before declaring readiness.

use std::{sync::atomic::Ordering, time::Duration};

use axum::{extract::State, http::StatusCode};
use sqlx::migrate::Migrator;

use crate::state::app_state::AppState;

static MIGRATIONS: Migrator = sqlx::migrate!("./migrations");

pub(crate) async fn ready(
    State(state): State<AppState>,
) -> std::result::Result<&'static str, (StatusCode, &'static str)> {
    let not_ready = (StatusCode::SERVICE_UNAVAILABLE, "not ready");
    if !state.ready.load(Ordering::SeqCst) {
        return Err(not_ready);
    }
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        sqlx::query_as::<_, (i64, bool, Vec<u8>)>(
            "SELECT version,success,checksum FROM _sqlx_migrations ORDER BY version",
        )
        .fetch_all(&state.pool),
    )
    .await;
    let Ok(Ok(applied)) = result else {
        return Err(not_ready);
    };
    let mut expected = MIGRATIONS
        .iter()
        .filter(|migration| !migration.migration_type.is_down_migration());
    for (version, success, checksum) in applied {
        if !success
            || !expected.next().is_some_and(|migration| {
                migration.version == version && migration.checksum.as_ref() == checksum
            })
        {
            return Err(not_ready);
        }
    }
    if expected.next().is_some() {
        return Err(not_ready);
    }
    Ok("ready")
}
