use crate::common::{TestApp, test_config};
use reqwest::StatusCode;
use serde_json::{Value, json};
use serial_test::serial;
use sqlx::PgPool;
use storm_api::{
    app::{DeploymentMode, create_app_for_mode},
    services::auth_service::create_token,
};
use uuid::Uuid;

async fn station(pool: &PgPool, username: &str) -> (Uuid, String) {
    let id: Uuid = sqlx::query_scalar("INSERT INTO users (id, name, username, password) VALUES (gen_random_uuid(), $1, $1, 'fixture') RETURNING id").bind(username).fetch_one(pool).await.unwrap();
    (
        id,
        create_token(&test_config(), &id.to_string(), "user").unwrap(),
    )
}
async fn agent(pool: &PgPool, station: Uuid, agent_ref: &str) -> (Uuid, String) {
    let id: Uuid = sqlx::query_scalar("INSERT INTO agent_accounts (id, agent_ref, password, station_id, balance) VALUES (gen_random_uuid(), $1, 'fixture', $2, 250) RETURNING id").bind(agent_ref).bind(station).fetch_one(pool).await.unwrap();
    (
        id,
        create_token(&test_config(), &id.to_string(), "agent").unwrap(),
    )
}
async fn price(pool: &PgPool, micros: i64) -> Uuid {
    let id: Uuid = sqlx::query_scalar("INSERT INTO pilot_fuel_prices (product_code, unit_price_micro_cdf) VALUES ('diesel',$1) RETURNING id").bind(micros).fetch_one(pool).await.unwrap();
    sqlx::query("UPDATE pilot_fuel_products SET active_price_id = $1 WHERE code = 'diesel'")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    id
}
async fn write(
    app: &TestApp,
    path: &str,
    token: &str,
    key: Uuid,
    body: &Value,
) -> reqwest::Response {
    app.client
        .post(format!("{}{path}", app.addr))
        .bearer_auth(token)
        .header("Idempotency-Key", key.to_string())
        .json(body)
        .send()
        .await
        .unwrap()
}

#[tokio::test]
#[serial]
async fn enrolled_station_records_and_recovers_one_receipt_without_wallet_effect() {
    let app =
        TestApp::spawn_without_redis(|state| create_app_for_mode(state, DeploymentMode::Pilot))
            .await;
    let (station_a, manager) = station(&app.pool, "pilot-a").await;
    let (station_b, other_manager) = station(&app.pool, "pilot-b").await;
    let (agent_id, token) = agent(&app.pool, station_a, "pilot-agent").await;
    let (_, other) = agent(&app.pool, station_b, "other-agent").await;
    let shifts = "/api/v1/station-shifts";
    let sales = "/api/v1/fuel-sales";
    let shift_key = Uuid::new_v4();
    assert_eq!(
        write(&app, shifts, &manager, shift_key, &json!({}))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query("INSERT INTO pilot_stations (station_id) VALUES ($1),($2)")
        .bind(station_a)
        .bind(station_b)
        .execute(&app.pool)
        .await
        .unwrap();
    assert_eq!(
        write(&app, shifts, &manager, shift_key, &json!({}))
            .await
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    sqlx::query("UPDATE pilot_controls SET writes_paused = false")
        .execute(&app.pool)
        .await
        .unwrap();
    assert_eq!(
        write(&app, shifts, &token, shift_key, &json!({}))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let opened = write(&app, shifts, &manager, shift_key, &json!({})).await;
    assert_eq!(opened.status(), StatusCode::CREATED);
    let shift: Value = opened.json().await.unwrap();
    let shift_id = shift["id"].as_str().unwrap();
    assert_eq!(shift["station_id"], json!(station_a));
    assert_eq!(
        write(&app, shifts, &manager, shift_key, &json!({}))
            .await
            .json::<Value>()
            .await
            .unwrap(),
        shift
    );
    assert_eq!(
        write(&app, shifts, &manager, Uuid::new_v4(), &json!({}))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    sqlx::query("INSERT INTO pilot_fuel_products (code) VALUES ('diesel')")
        .execute(&app.pool)
        .await
        .unwrap();
    let old_price = price(&app.pool, 2_900_000_000).await;
    let catalog: Value = app
        .get_auth("/api/v1/fuel-sales/catalog", &token)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(catalog[0]["price_version_id"], json!(old_price));
    let body = json!({"shift_id": shift_id, "product_code":"diesel", "quantity_liters":"17.425", "price_version_id":old_price});
    let key = Uuid::new_v4();
    assert_eq!(
        write(&app, sales, &other, key, &body).await.status(),
        StatusCode::NOT_FOUND
    );
    let (a, b) = tokio::join!(
        write(&app, sales, &token, key, &body),
        write(&app, sales, &token, key, &body)
    );
    assert!(a.status().is_success() && b.status().is_success());
    let receipt = a.json::<Value>().await.unwrap();
    assert_eq!(receipt, b.json::<Value>().await.unwrap());
    assert_eq!(receipt["total_cdf"], json!("50533"));
    assert_eq!(receipt["station_id"], json!(station_a));
    let mut changed = body.clone();
    changed["quantity_liters"] = json!("18.000");
    let conflict = write(&app, sales, &token, key, &changed).await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert_eq!(
        conflict.json::<Value>().await.unwrap()["code"],
        "IDEMPOTENCY_CONFLICT"
    );
    let summary = format!("{shifts}/{shift_id}/summary");
    assert_eq!(
        app.get_auth(&summary, &other_manager).await.status(),
        StatusCode::NOT_FOUND
    );
    let found = app.get_auth(&summary, &manager).await;
    assert_eq!(found.status(), StatusCode::OK);
    let report: Value = found.json().await.unwrap();
    assert_eq!(
        report["products"],
        json!([{"product_code":"diesel","quantity_liters":"17.425","total_cdf":"50533","sales":1}])
    );
    assert_eq!(report["total_cdf"], "50533");
    let compare = format!("{shifts}/{shift_id}/reconcile");
    let mut independent = json!({"source_reference":"paper-shift-001","total_cdf":"50532","products":[{"product_code":"diesel","quantity_liters":"17.425","total_cdf":"50532"}]});
    let comparison = write(&app, &compare, &manager, Uuid::new_v4(), &independent).await;
    assert_eq!(comparison.status(), StatusCode::OK);
    let mismatch: Value = comparison.json().await.unwrap();
    assert_eq!(mismatch["matches"], false);
    assert_eq!(mismatch["recorded"]["total_cdf"], "50533");
    independent["total_cdf"] = json!("50533");
    independent["products"][0]["total_cdf"] = json!("50533");
    assert_eq!(
        write(&app, &compare, &manager, Uuid::new_v4(), &independent)
            .await
            .json::<Value>()
            .await
            .unwrap()["matches"],
        true
    );
    assert_eq!(
        write(&app, &compare, &other_manager, Uuid::new_v4(), &independent)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let spec: Value = app
        .get("/api/v1/pilot/openapi.json")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(spec["info"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        spec["paths"]["/api/v1/fuel-sales"]["post"]["parameters"][0]["name"],
        "Idempotency-Key"
    );
    assert!(spec["paths"]["/api/v1/transactions/withdrawal"].is_null());

    let sale = receipt["id"].as_str().unwrap();
    let void = format!("{sales}/{sale}/void");
    let void_key = Uuid::new_v4();
    let reason = json!({"reason":"duplicate paper ticket"});
    assert_eq!(
        write(&app, &void, &token, void_key, &reason).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        write(&app, &void, &other_manager, void_key, &reason)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let response = write(&app, &void, &manager, void_key, &reason).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let adjustment: Value = response.json().await.unwrap();
    assert_eq!(adjustment["sale_id"], sale);
    assert_eq!(
        write(&app, &void, &manager, void_key, &reason)
            .await
            .json::<Value>()
            .await
            .unwrap(),
        adjustment
    );
    assert_eq!(
        write(&app, &void, &manager, Uuid::new_v4(), &reason)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let report: Value = app.get_auth(&summary, &manager).await.json().await.unwrap();
    assert_eq!(report["total_cdf"], "0");
    assert_eq!(report["voided_sales"], 1);
    price(&app.pool, 3_000_000_000).await;
    let stale = write(&app, sales, &token, Uuid::new_v4(), &body).await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert_eq!(
        stale.json::<Value>().await.unwrap()["code"],
        "PRICE_CHANGED"
    );
    let close = format!("{shifts}/{shift_id}/close");
    assert_eq!(
        write(&app, &close, &other_manager, Uuid::new_v4(), &json!({}))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        write(&app, &close, &manager, Uuid::new_v4(), &json!({}))
            .await
            .status(),
        StatusCode::OK
    );
    sqlx::query("UPDATE pilot_controls SET writes_paused = true")
        .execute(&app.pool)
        .await
        .unwrap();
    assert_eq!(
        write(&app, sales, &token, key, &body)
            .await
            .json::<Value>()
            .await
            .unwrap(),
        receipt
    );
    let report: Value = app.get_auth(&summary, &manager).await.json().await.unwrap();
    assert_eq!(report["closed"], true);
    assert_eq!(report["voided_sales"], 1);
    let recover = format!("{sales}/operations/{key}");
    assert_eq!(
        app.get_auth(&recover, &other).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.get_auth(&recover, &token)
            .await
            .json::<Value>()
            .await
            .unwrap(),
        receipt
    );
    sqlx::query("UPDATE agent_accounts SET station_id = NULL WHERE id = $1")
        .bind(agent_id)
        .execute(&app.pool)
        .await
        .unwrap();
    assert_eq!(
        app.get_auth(&recover, &token).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fuel_sales")
            .fetch_one(&app.pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, f64>("SELECT balance FROM agent_accounts WHERE id = $1")
            .bind(agent_id)
            .fetch_one(&app.pool)
            .await
            .unwrap(),
        250.0
    );
}

/// Wait for PostgreSQL, not a timer guess, to observe the HTTP transaction
/// blocked by the fixture's uncommitted administrative change.
async fn wait_for_pilot_lock(pool: &PgPool, blocker: i32) {
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
            )
            .bind(blocker)
            .fetch_one(pool)
            .await
            .unwrap();
            if blocked { break; }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the fuel write must wait for the authoritative row lock");
}

#[tokio::test]
#[serial]
async fn concurrent_shift_open_close_and_transfer_preserve_posted_station() {
    let app =
        TestApp::spawn_without_redis(|state| create_app_for_mode(state, DeploymentMode::Pilot))
            .await;
    let (station_a, manager_a) = station(&app.pool, "race-station-a").await;
    let (station_b, manager_b) = station(&app.pool, "race-station-b").await;
    let (agent_id, operator) = agent(&app.pool, station_a, "race-agent").await;
    sqlx::query("INSERT INTO pilot_stations (station_id) VALUES ($1),($2)")
        .bind(station_a)
        .bind(station_b)
        .execute(&app.pool)
        .await
        .unwrap();
    sqlx::raw_sql("UPDATE pilot_controls SET writes_paused=false; INSERT INTO pilot_fuel_products(code) VALUES ('diesel')")
        .execute(&app.pool).await.unwrap();
    let price = price(&app.pool, 2_900_000_000).await;
    let shifts = "/api/v1/station-shifts";
    let sales = "/api/v1/fuel-sales";
    let empty = json!({});
    let (one, two) = tokio::join!(
        write(&app, shifts, &manager_a, Uuid::new_v4(), &empty),
        write(&app, shifts, &manager_a, Uuid::new_v4(), &empty),
    );
    let (created, refused) = if one.status() == StatusCode::CREATED {
        (one, two)
    } else {
        (two, one)
    };
    assert_eq!(created.status(), StatusCode::CREATED);
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    let first: Value = created.json().await.unwrap();
    let shift_a: Uuid = first["id"].as_str().unwrap().parse().unwrap();
    let body_a = json!({"shift_id":shift_a,"product_code":"diesel","quantity_liters":"17.425","price_version_id":price});
    let accepted_key = Uuid::new_v4();
    let accepted = write(&app, sales, &operator, accepted_key, &body_a).await;
    assert_eq!(accepted.status(), StatusCode::CREATED);
    let accepted: Value = accepted.json().await.unwrap();
    let closed_shift = format!("{shifts}/{shift_a}/close");
    // Simulate the close winning the row lock, before its result is visible.
    let mut tx = app.pool.begin().await.unwrap();
    let tx_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE station_shifts SET closed_at=clock_timestamp(), closed_by=$2 WHERE id=$1")
        .bind(shift_a)
        .bind(station_a)
        .execute(&mut *tx)
        .await
        .unwrap();
    let (blocked_sale, ()) = tokio::join!(
        write(&app, sales, &operator, Uuid::new_v4(), &body_a),
        async {
            wait_for_pilot_lock(&app.pool, tx_pid).await;
            tx.commit().await.unwrap();
        }
    );
    assert_eq!(blocked_sale.status(), StatusCode::CONFLICT);
    assert_eq!(
        blocked_sale.json::<Value>().await.unwrap()["code"],
        "SHIFT_CLOSED"
    );
    assert_eq!(
        write(&app, &closed_shift, &manager_a, Uuid::new_v4(), &empty)
            .await
            .status(),
        StatusCode::OK
    );
    let next: Value = write(&app, shifts, &manager_a, Uuid::new_v4(), &empty)
        .await
        .json()
        .await
        .unwrap();
    let second: Value = write(&app, shifts, &manager_b, Uuid::new_v4(), &empty)
        .await
        .json()
        .await
        .unwrap();
    let attempted = json!({"shift_id":next["id"],"product_code":"diesel","quantity_liters":"17.425","price_version_id":price});
    // The same token remains authenticated, but must re-resolve its live station.
    let mut tx = app.pool.begin().await.unwrap();
    let tx_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE agent_accounts SET station_id=$2 WHERE id=$1")
        .bind(agent_id)
        .bind(station_b)
        .execute(&mut *tx)
        .await
        .unwrap();
    let (blocked_sale, ()) = tokio::join!(
        write(&app, sales, &operator, Uuid::new_v4(), &attempted),
        async {
            wait_for_pilot_lock(&app.pool, tx_pid).await;
            tx.commit().await.unwrap();
        }
    );
    // A live membership join rechecked after a concurrent transfer can deny
    // scope itself, or resolve the new station and deny the old shift. Both
    // must leave the old shift untouched; the stable outcomes are below.
    assert!(matches!(
        blocked_sale.status(),
        StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
    ));
    let path = format!("{sales}/{}", accepted["id"].as_str().unwrap());
    assert_eq!(
        app.get_auth(&path, &operator).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.get_auth(&path, &manager_a)
            .await
            .json::<Value>()
            .await
            .unwrap(),
        accepted
    );
    assert_eq!(
        app.get_auth(&path, &manager_b).await.status(),
        StatusCode::NOT_FOUND
    );
    let new_intent = json!({"shift_id":second["id"],"product_code":"diesel","quantity_liters":"17.425","price_version_id":price});
    assert_eq!(
        write(&app, sales, &operator, accepted_key, &new_intent)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let new_sale = write(&app, sales, &operator, Uuid::new_v4(), &new_intent).await;
    assert_eq!(new_sale.status(), StatusCode::CREATED);
    assert_eq!(
        new_sale.json::<Value>().await.unwrap()["station_id"],
        json!(station_b)
    );
    let rows: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT station_id,total_cdf FROM fuel_sales WHERE operator_id=$1 ORDER BY recorded_at",
    )
    .bind(agent_id)
    .fetch_all(&app.pool)
    .await
    .unwrap();
    assert_eq!(rows, vec![(station_a, 50_533), (station_b, 50_533)]);
}

#[tokio::test]
#[serial]
async fn manager_can_audit_a_closed_shift_across_products_without_hiding_voided_receipts() {
    let app =
        TestApp::spawn_without_redis(|state| create_app_for_mode(state, DeploymentMode::Pilot))
            .await;
    let (station_id, manager) = station(&app.pool, "audit-station").await;
    let (other_station, other_manager) = station(&app.pool, "audit-other").await;
    let (_, operator) = agent(&app.pool, station_id, "audit-agent").await;
    sqlx::query("INSERT INTO pilot_stations(station_id) VALUES ($1),($2)")
        .bind(station_id)
        .bind(other_station)
        .execute(&app.pool)
        .await
        .unwrap();
    sqlx::raw_sql("UPDATE pilot_controls SET writes_paused=false;
        INSERT INTO pilot_fuel_products(code) VALUES ('diesel'),('gasoline');
        INSERT INTO pilot_fuel_prices(product_code,unit_price_micro_cdf) VALUES ('gasoline',3200000000);
        UPDATE pilot_fuel_products SET active_price_id=(SELECT id FROM pilot_fuel_prices WHERE product_code='gasoline') WHERE code='gasoline'")
        .execute(&app.pool).await.unwrap();
    let diesel = price(&app.pool, 2_900_000_000).await;
    let gasoline: Uuid =
        sqlx::query_scalar("SELECT active_price_id FROM pilot_fuel_products WHERE code='gasoline'")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    let shifts = "/api/v1/station-shifts";
    let sales = "/api/v1/fuel-sales";
    let opened = write(&app, shifts, &manager, Uuid::new_v4(), &json!({})).await;
    assert_eq!(opened.status(), StatusCode::CREATED);
    let opened: Value = opened.json().await.unwrap();
    let shift = opened["id"].as_str().unwrap();
    let audit = format!("{shifts}/{shift}/receipts");
    let res = app.get_auth(&audit, &manager).await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(
        res.json::<Value>().await.unwrap()["code"],
        "SHIFT_NOT_CLOSED"
    );
    let mut recorded = std::collections::BTreeMap::new();
    for (product, liters, quote, reference, expected) in [
        ("diesel", "17.425", diesel, "paper-101", "50533"),
        ("gasoline", "1.250", gasoline, "paper-102", "4000"),
        ("gasoline", "1.250", gasoline, "paper-duplicate", "4000"),
    ] {
        let input = json!({"shift_id":shift,"product_code":product,"quantity_liters":liters,"price_version_id":quote,"external_reference":reference});
        let res = write(&app, sales, &operator, Uuid::new_v4(), &input).await;
        assert_eq!(res.status(), StatusCode::CREATED);
        let receipt: Value = res.json().await.unwrap();
        assert_eq!(receipt["total_cdf"], expected);
        recorded.insert(reference, receipt);
    }
    let voided = recorded["paper-duplicate"]["id"].as_str().unwrap();
    let correction = write(
        &app,
        &format!("{sales}/{voided}/void"),
        &manager,
        Uuid::new_v4(),
        &json!({"reason":"duplicate station ticket"}),
    )
    .await;
    assert_eq!(correction.status(), StatusCode::CREATED);
    let correction: Value = correction.json().await.unwrap();
    assert_eq!(
        write(
            &app,
            &format!("{shifts}/{shift}/close"),
            &manager,
            Uuid::new_v4(),
            &json!({})
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        app.get_auth(&audit, &other_manager).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.get_auth(&audit, &operator).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get_auth(&format!("{audit}?limit=0"), &manager)
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let mut request = format!("{audit}?limit=1");
    let mut seen = std::collections::BTreeSet::new();
    for index in 0..3 {
        let res = app.get_auth(&request, &manager).await;
        assert_eq!(res.status(), StatusCode::OK);
        let page: Value = res.json().await.unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        let item = &page["items"][0];
        let reference = item["receipt"]["external_reference"].as_str().unwrap();
        assert!(seen.insert(reference.to_owned()));
        assert_eq!(item["receipt"], recorded[reference]);
        if reference == "paper-duplicate" {
            assert_eq!(item["correction"], correction);
        } else {
            assert!(item["correction"].is_null());
        }
        if index < 2 {
            assert_eq!(page["next_after_id"], item["receipt"]["id"]);
            request = format!(
                "{audit}?limit=1&after_id={}",
                page["next_after_id"].as_str().unwrap()
            );
        } else {
            assert!(page["next_after_id"].is_null());
        }
    }
    assert_eq!(seen.len(), 3);
    let compare = format!("{shifts}/{shift}/reconcile");
    let mut external = json!({"source_reference":"fixture-register","total_cdf":"54533","products":[
        {"product_code":"diesel","quantity_liters":"17.425","total_cdf":"50533"},
        {"product_code":"gasoline","quantity_liters":"1.250","total_cdf":"4000"}
    ]});
    let compare_response: Value = write(&app, &compare, &manager, Uuid::new_v4(), &external)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(compare_response["matches"], true);
    assert_eq!(compare_response["recorded"]["voided_sales"], 1);
    external["products"][0]["total_cdf"] = json!("50532");
    external["products"][1]["total_cdf"] = json!("4001");
    let compare_response: Value = write(&app, &compare, &manager, Uuid::new_v4(), &external)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(compare_response["matches"], false);
}

#[tokio::test]
#[serial]
async fn pilot_rejects_invalid_intent_without_claiming_an_operation_or_moving_balance() {
    let app =
        TestApp::spawn_without_redis(|state| create_app_for_mode(state, DeploymentMode::Pilot))
            .await;
    let (station_id, manager) = station(&app.pool, "validation-station").await;
    let (agent_id, operator) = agent(&app.pool, station_id, "validation-operator").await;
    sqlx::query("INSERT INTO pilot_stations(station_id) VALUES ($1)")
        .bind(station_id)
        .execute(&app.pool)
        .await
        .unwrap();
    sqlx::raw_sql("UPDATE pilot_controls SET writes_paused=false; INSERT INTO pilot_fuel_products(code) VALUES ('diesel')")
        .execute(&app.pool).await.unwrap();
    let price_id = price(&app.pool, 2_900_000_000).await;
    let shifts = "/api/v1/station-shifts";
    let sales = "/api/v1/fuel-sales";
    let empty = json!({});
    let opened: Value = write(&app, shifts, &manager, Uuid::new_v4(), &empty)
        .await
        .json()
        .await
        .unwrap();
    let shift_id = opened["id"].as_str().unwrap();
    let body = json!({"shift_id":shift_id,"product_code":"diesel","quantity_liters":"17.425","price_version_id":price_id});
    let key = Uuid::new_v4();
    let mut invalid = body.clone();
    invalid["quantity_liters"] = json!("17.4251");
    let res = write(&app, sales, &operator, key, &invalid).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        res.json::<Value>().await.unwrap()["code"],
        "INVALID_FUEL_AMOUNT"
    );
    invalid = body.clone();
    invalid["external_reference"] = json!("bad\nreference");
    let res = write(&app, sales, &operator, key, &invalid).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        res.json::<Value>().await.unwrap()["code"],
        "INVALID_EXTERNAL_REFERENCE"
    );
    let old_url = format!("{}{sales}", app.addr);
    let key_text = key.to_string();
    let res = app
        .client
        .post(&old_url)
        .bearer_auth(&operator)
        .json(&body)
        .header("Idempotency-Key", key_text.as_str())
        .header("Idempotency-Key", key_text.as_str())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        res.json::<Value>().await.unwrap()["code"],
        "INVALID_IDEMPOTENCY_KEY"
    );
    assert_eq!(
        write(&app, sales, &manager, key, &body).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get_auth(&format!("{sales}/operations/{key}"), &manager)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let price_max = price(&app.pool, i64::MAX).await;
    let overflow = json!({"shift_id":shift_id,"product_code":"diesel","quantity_liters":"9223372036854775.807","price_version_id":price_max});
    let res = write(&app, sales, &operator, key, &overflow).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        res.json::<Value>().await.unwrap()["code"],
        "INVALID_FUEL_AMOUNT"
    );
    let active = price(&app.pool, 2_900_000_000).await;
    let mut body = body;
    body["price_version_id"] = json!(active);
    let close = format!("{shifts}/{shift_id}/close");
    let summary = format!("{shifts}/{shift_id}/summary");
    assert_eq!(
        write(&app, &close, &operator, key, &empty).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get_auth(&summary, &operator).await.status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE pilot_controls SET writes_paused=true")
        .execute(&app.pool)
        .await
        .unwrap();
    let res = write(&app, &close, &manager, key, &empty).await;
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        res.json::<Value>().await.unwrap()["code"],
        "PILOT_WRITES_PAUSED"
    );
    assert_eq!(
        write(&app, sales, &operator, key, &body).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fuel_sales")
            .fetch_one(&app.pool)
            .await
            .unwrap(),
        0
    );
    sqlx::query("UPDATE pilot_controls SET writes_paused=false")
        .execute(&app.pool)
        .await
        .unwrap();
    let res = write(&app, sales, &operator, key, &body).await;
    assert_eq!(res.status(), StatusCode::CREATED);
    let receipt: Value = res.json().await.unwrap();
    assert_eq!(receipt["total_cdf"], "50533");
    assert_eq!(
        app.get_auth(
            &format!("{sales}/{}", receipt["id"].as_str().unwrap()),
            &operator
        )
        .await
        .json::<Value>()
        .await
        .unwrap(),
        receipt
    );
    assert_eq!(
        sqlx::query_scalar::<_, f64>("SELECT balance FROM agent_accounts WHERE id=$1")
            .bind(agent_id)
            .fetch_one(&app.pool)
            .await
            .unwrap(),
        250.0
    );
}

#[tokio::test]
#[serial]
async fn reconciliation_rejects_invalid_external_totals_and_denies_changes_to_closed_sales() {
    let app =
        TestApp::spawn_without_redis(|state| create_app_for_mode(state, DeploymentMode::Pilot))
            .await;
    let (station_id, manager) = station(&app.pool, "reports-station").await;
    let (_, operator) = agent(&app.pool, station_id, "reports-operator").await;
    sqlx::query("INSERT INTO pilot_stations(station_id) VALUES ($1)")
        .bind(station_id)
        .execute(&app.pool)
        .await
        .unwrap();
    sqlx::raw_sql("UPDATE pilot_controls SET writes_paused=false; INSERT INTO pilot_fuel_products(code) VALUES ('diesel')")
        .execute(&app.pool).await.unwrap();
    let quote = price(&app.pool, 2_900_000_000).await;
    let shifts = "/api/v1/station-shifts";
    let sales = "/api/v1/fuel-sales";
    let opened: Value = write(&app, shifts, &manager, Uuid::new_v4(), &json!({}))
        .await
        .json()
        .await
        .unwrap();
    let shift_id = opened["id"].as_str().unwrap();
    let compare = format!("{shifts}/{shift_id}/reconcile");
    let product = json!({"product_code":"diesel","quantity_liters":"17.425","total_cdf":"50533"});
    let mut report =
        json!({"source_reference":"shift-register","total_cdf":"50533","products":[product]});
    for (field, value) in [
        ("source_reference", json!("")),
        ("total_cdf", json!("50533.0")),
        ("total_cdf", json!("five")),
        (
            "products",
            json!([{"product_code":"diesel:","quantity_liters":"17.425","total_cdf":"50533"}]),
        ),
        ("products", json!([product, product])),
    ] {
        let mut invalid = report.clone();
        invalid[field] = value;
        let res = write(&app, &compare, &manager, Uuid::new_v4(), &invalid).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            res.json::<Value>().await.unwrap()["code"],
            "INVALID_STATION_TOTALS"
        );
    }
    let input = json!({"shift_id":shift_id,"product_code":"diesel","quantity_liters":"17.425","price_version_id":quote});
    let first: Value = write(&app, sales, &operator, Uuid::new_v4(), &input)
        .await
        .json()
        .await
        .unwrap();
    let second: Value = write(&app, sales, &operator, Uuid::new_v4(), &input)
        .await
        .json()
        .await
        .unwrap();
    let void_path = |receipt: &Value| format!("{sales}/{}/void", receipt["id"].as_str().unwrap());
    let void_key = Uuid::new_v4();
    let invalid = write(
        &app,
        &void_path(&first),
        &manager,
        void_key,
        &json!({"reason":""}),
    )
    .await;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        invalid.json::<Value>().await.unwrap()["code"],
        "INVALID_CORRECTION_REASON"
    );
    let reason = json!({"reason":"duplicate ticket"});
    assert_eq!(
        write(&app, &void_path(&first), &manager, void_key, &reason)
            .await
            .status(),
        StatusCode::CREATED
    );
    let conflict = write(&app, &void_path(&second), &manager, void_key, &reason).await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert_eq!(
        conflict.json::<Value>().await.unwrap()["code"],
        "IDEMPOTENCY_CONFLICT"
    );
    let close = format!("{shifts}/{shift_id}/close");
    assert_eq!(
        write(&app, &close, &manager, Uuid::new_v4(), &json!({}))
            .await
            .status(),
        StatusCode::OK
    );
    let res = write(&app, &void_path(&second), &manager, Uuid::new_v4(), &reason).await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(res.json::<Value>().await.unwrap()["code"], "SHIFT_CLOSED");
    report["total_cdf"] = json!("050533");
    let res = write(&app, &compare, &manager, Uuid::new_v4(), &report).await;
    assert_eq!(res.status(), StatusCode::OK);
    let check: Value = res.json().await.unwrap();
    assert_eq!(check["matches"], true);
    assert_eq!(check["recorded"]["voided_sales"], 1);
    assert_eq!(check["recorded"]["total_cdf"], "50533");
}

#[tokio::test]
#[serial]
async fn pilot_reports_storage_unavailable_without_returning_internal_details() {
    let app =
        TestApp::spawn_without_redis(|state| create_app_for_mode(state, DeploymentMode::Pilot))
            .await;
    let unknown_role =
        create_token(&test_config(), &Uuid::new_v4().to_string(), "customer").unwrap();
    let catalog = "/api/v1/fuel-sales/catalog";
    assert_eq!(
        app.get_auth(catalog, &unknown_role).await.status(),
        StatusCode::FORBIDDEN
    );
    app.pool.close().await;
    let res = app.get_auth(catalog, &unknown_role).await;
    assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        res.json::<Value>().await.unwrap(),
        json!({"code":"PILOT_STORAGE_ERROR"})
    );
}

#[tokio::test]
#[serial]
async fn pilot_denies_invalid_identity_and_requires_a_non_nil_operation_key() {
    let app =
        TestApp::spawn_without_redis(|state| create_app_for_mode(state, DeploymentMode::Pilot))
            .await;
    let identity = "/api/v1/users/me";
    let res = app.get_auth(identity, "malformed-fixture-token").await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        res.json::<Value>().await.unwrap()["code"],
        "INVALID_SESSION"
    );

    // A signature is not sufficient: the subject must identify a real actor.
    let invalid_subject = create_token(&test_config(), "not-a-fixture-actor-id", "agent").unwrap();
    let res = app
        .get_auth("/api/v1/fuel-sales/catalog", &invalid_subject)
        .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        res.json::<Value>().await.unwrap()["code"],
        "PILOT_SCOPE_REQUIRED"
    );

    let (id, manager) = station(&app.pool, "invalid-key-fixture").await;
    sqlx::query("INSERT INTO pilot_stations(station_id) VALUES ($1)")
        .bind(id)
        .execute(&app.pool)
        .await
        .unwrap();
    let shifts = "/api/v1/station-shifts";
    for key in [
        None,
        Some("not-a-uuid"),
        Some("00000000-0000-0000-0000-000000000000"),
    ] {
        let request = app
            .client
            .post(format!("{}{shifts}", app.addr))
            .bearer_auth(&manager)
            .json(&json!({}));
        let request = match key {
            Some(value) => request.header("Idempotency-Key", value),
            None => request,
        };
        let res = request.send().await.unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            res.json::<Value>().await.unwrap()["code"],
            "INVALID_IDEMPOTENCY_KEY"
        );
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM station_shifts WHERE station_id=$1")
        .bind(id)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}
