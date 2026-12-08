use crate::common::TestApp;
use serial_test::serial;
use sqlx::PgPool;
use uuid::Uuid;

async fn account(pool: &PgPool, name: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (id, name, username, password) VALUES (gen_random_uuid(), $1, $1, 'unused fixture') RETURNING id")
        .bind(name).fetch_one(pool).await.unwrap()
}

fn rejected(result: Result<sqlx::postgres::PgQueryResult, sqlx::Error>, expected: &str) {
    let error = result.expect_err("database must reject invalid pilot state");
    assert_eq!(
        error
            .as_database_error()
            .and_then(sqlx::error::DatabaseError::constraint),
        Some(expected)
    );
}

#[tokio::test]
#[serial]
async fn pilot_storage_enforces_scope_price_rounding_and_unique_receipts() {
    let app = TestApp::spawn().await;
    let pool = &app.pool;
    let first = account(pool, "pilot-a").await;
    let other = account(pool, "pilot-b").await;
    let agent: Uuid = sqlx::query_scalar("INSERT INTO agent_accounts (id, agent_ref, station_id, balance) VALUES (gen_random_uuid(), 'fixture-pilot', $1, 250) RETURNING id").bind(first).fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO pilot_fuel_products (code) VALUES ('diesel'), ('gasoline')")
        .execute(pool)
        .await
        .unwrap();
    let price: Uuid = sqlx::query_scalar("INSERT INTO pilot_fuel_prices (product_code, unit_price_micro_cdf) VALUES ('diesel', 2900000000) RETURNING id").fetch_one(pool).await.unwrap();
    rejected(
        sqlx::query("UPDATE pilot_fuel_products SET active_price_id = $1 WHERE code = 'gasoline'")
            .bind(price)
            .execute(pool)
            .await,
        "pilot_active_price_product_fk",
    );
    sqlx::query("UPDATE pilot_fuel_products SET active_price_id = $1 WHERE code = 'diesel'")
        .bind(price)
        .execute(pool)
        .await
        .unwrap();
    let shift: Uuid = sqlx::query_scalar(
        "INSERT INTO station_shifts (station_id, opened_by) VALUES ($1,$1) RETURNING id",
    )
    .bind(first)
    .fetch_one(pool)
    .await
    .unwrap();
    rejected(
        sqlx::query("INSERT INTO station_shifts (station_id, opened_by) VALUES ($1,$1)")
            .bind(first)
            .execute(pool)
            .await,
        "pilot_single_open_shift",
    );
    let operation = Uuid::new_v4();
    let store = |station: Uuid, quoted: i64, total: i64, key: Uuid| {
        sqlx::query("INSERT INTO fuel_sales (station_id, shift_id, operator_id, operation_id, product_code, price_version_id, quantity_ml, unit_price_micro_cdf, total_cdf) VALUES ($1, $2, $3, $4, 'diesel', $5, 17425, $6, $7)").bind(station).bind(shift).bind(agent).bind(key).bind(price).bind(quoted).bind(total).execute(pool)
    };
    rejected(
        store(other, 2_900_000_000, 50_533, operation).await,
        "pilot_sale_shift_scope_fk",
    );
    rejected(
        store(first, 2_901_000_000, 50_550, operation).await,
        "pilot_sale_price_snapshot_fk",
    );
    rejected(
        store(first, 2_900_000_000, 50_532, operation).await,
        "pilot_sale_cdf_total_check",
    );
    store(first, 2_900_000_000, 50_533, operation)
        .await
        .unwrap();
    rejected(
        store(first, 2_900_000_000, 50_533, operation).await,
        "pilot_sale_operation_unique",
    );
    let error = sqlx::query("UPDATE fuel_sales SET total_cdf = total_cdf")
        .execute(pool)
        .await
        .expect_err("posted sale cannot be edited");
    assert_eq!(
        error
            .as_database_error()
            .and_then(sqlx::error::DatabaseError::code)
            .as_deref(),
        Some("55000")
    );
    let error = sqlx::query("DELETE FROM pilot_fuel_prices WHERE id = $1")
        .bind(price)
        .execute(pool)
        .await
        .expect_err("price history cannot be deleted");
    assert_eq!(
        error
            .as_database_error()
            .and_then(sqlx::error::DatabaseError::code)
            .as_deref(),
        Some("55000")
    );
    sqlx::query("UPDATE agent_accounts SET station_id = $1 WHERE id = $2")
        .bind(other)
        .bind(agent)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_as::<_, (Uuid, i64)>(
            "SELECT station_id, total_cdf FROM fuel_sales WHERE operation_id = $1"
        )
        .bind(operation)
        .fetch_one(pool)
        .await
        .unwrap(),
        (first, 50_533)
    );
    assert_eq!(
        sqlx::query_scalar::<_, Option<f64>>("SELECT balance FROM agent_accounts WHERE id = $1")
            .bind(agent)
            .fetch_one(pool)
            .await
            .unwrap(),
        Some(250.0)
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM consumptions")
            .fetch_one(pool)
            .await
            .unwrap(),
        0
    );
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT writes_paused FROM pilot_controls")
            .fetch_one(pool)
            .await
            .unwrap()
    );
}
