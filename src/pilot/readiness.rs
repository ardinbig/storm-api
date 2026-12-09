//! Verify the database, migration ledger, and actual runtime privileges.

use std::{sync::atomic::Ordering, time::Duration};

use axum::{extract::State, http::StatusCode};
use sqlx::{PgPool, migrate::Migrator};

use crate::state::app_state::AppState;

static MIGRATIONS: Migrator = sqlx::migrate!("./migrations");

// These checks mirror ops/pilot-runtime-grants.sql. Privileges on legacy
// finances or pilot controls, schema ownership, and missing grants all fail.
const RUNTIME_PERMISSIONS: &str = r"
WITH full_reads(table_name) AS (VALUES
    ('_sqlx_migrations'), ('pilot_fuel_products'), ('pilot_fuel_prices'),
    ('station_shifts'), ('fuel_sales'), ('fuel_sale_voids'), ('pilot_revoked_sessions')
), full_inserts(table_name) AS (VALUES ('fuel_sales'), ('fuel_sale_voids'), ('pilot_revoked_sessions')),
column_grants(table_name, column_name, permission) AS (VALUES
    ('users', 'id', 'SELECT'), ('users', 'username', 'SELECT'),
    ('users', 'role', 'SELECT'), ('users', 'password', 'SELECT'),
    ('agent_accounts', 'id', 'SELECT'), ('agent_accounts', 'agent_ref', 'SELECT'),
    ('agent_accounts', 'password', 'SELECT'), ('agent_accounts', 'station_id', 'SELECT'),
    ('pilot_stations', 'station_id', 'SELECT'), ('pilot_stations', 'enabled', 'SELECT'),
    ('station_shifts', 'id', 'INSERT'), ('station_shifts', 'station_id', 'INSERT'),
    ('station_shifts', 'opened_by', 'INSERT'), ('station_shifts', 'closed_by', 'UPDATE'),
    ('station_shifts', 'closed_at', 'UPDATE')
), control_tables(table_name) AS (VALUES
    ('users'), ('agent_accounts'), ('pilot_stations'), ('pilot_controls'),
    ('pilot_fuel_products'), ('pilot_fuel_prices')
), append_only_tables(table_name) AS (VALUES
    ('fuel_sales'), ('fuel_sale_voids'), ('pilot_revoked_sessions'), ('_sqlx_migrations')
), lock_functions(signature) AS (VALUES
    ('public.pilot_lock_manager(uuid)'), ('public.pilot_lock_operator(uuid)'),
    ('public.pilot_lock_pause()'), ('public.pilot_lock_price(text)')
)
SELECT NOT (rolsuper OR rolcreatedb OR rolcreaterole OR rolreplication OR rolbypassrls)
    AND NOT pg_has_role((SELECT datdba FROM pg_database WHERE datname=current_database()), 'MEMBER')
    AND has_schema_privilege('public', 'USAGE') AND NOT has_schema_privilege('public', 'CREATE')
    AND NOT EXISTS (SELECT FROM full_reads WHERE NOT has_table_privilege('public.' || table_name, 'SELECT'))
    AND NOT EXISTS (SELECT FROM full_inserts WHERE NOT has_table_privilege('public.' || table_name, 'INSERT'))
    AND NOT EXISTS (SELECT FROM column_grants WHERE NOT has_column_privilege('public.' || table_name, column_name, permission))
    AND NOT EXISTS (SELECT FROM lock_functions WHERE NOT has_function_privilege(signature, 'EXECUTE'))
    AND NOT EXISTS (SELECT FROM control_tables WHERE
        has_any_column_privilege('public.' || table_name, 'INSERT,UPDATE')
        OR has_table_privilege('public.' || table_name, 'DELETE,TRUNCATE,TRIGGER'))
    AND NOT EXISTS (SELECT FROM append_only_tables WHERE
        has_any_column_privilege('public.' || table_name, 'UPDATE')
        OR has_table_privilege('public.' || table_name, 'DELETE,TRUNCATE,TRIGGER'))
    AND NOT has_table_privilege('public.station_shifts','DELETE,TRUNCATE,TRIGGER')
    AND NOT has_table_privilege('public._sqlx_migrations','INSERT')
FROM pg_roles WHERE rolname=current_user
";

pub(crate) async fn database_is_ready(pool: &PgPool) -> bool {
    let probe = async {
        let applied = sqlx::query_as::<_, (i64, bool, Vec<u8>)>(
            "SELECT version,success,checksum FROM _sqlx_migrations ORDER BY version",
        )
        .fetch_all(pool)
        .await?;
        let mut expected = MIGRATIONS
            .iter()
            .filter(|m| !m.migration_type.is_down_migration());
        for (version, success, checksum) in applied {
            if !success
                || !expected
                    .next()
                    .is_some_and(|m| m.version == version && m.checksum.as_ref() == checksum)
            {
                return Ok(false);
            }
        }
        if expected.next().is_some() {
            return Ok(false);
        }
        sqlx::query_scalar::<_, bool>(RUNTIME_PERMISSIONS)
            .fetch_one(pool)
            .await
    };
    matches!(
        tokio::time::timeout(Duration::from_secs(2), probe).await,
        Ok(Ok(true))
    )
}

pub(crate) async fn ready(
    State(state): State<AppState>,
) -> std::result::Result<&'static str, (StatusCode, &'static str)> {
    if state.ready.load(Ordering::SeqCst) && database_is_ready(&state.pool).await {
        Ok("ready")
    } else {
        Err((StatusCode::SERVICE_UNAVAILABLE, "not ready"))
    }
}
