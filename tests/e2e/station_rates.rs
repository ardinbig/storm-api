use crate::common::{TestApp, seed_card_with_customer, system_actor, test_config};
use reqwest::{StatusCode, header};
use serde_json::{Value, json};
use serial_test::serial;
use storm_api::services::auth_service;
use uuid::Uuid;

const RATE: &str = "/api/v1/stations/exchange-rate";

async fn agent(app: &TestApp, station: Option<Uuid>) -> (Uuid, String) {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_accounts (id, agent_ref, name, currency_code, station_id) VALUES ($1, $2, 'Fixture agent', 'USD', $3)")
        .bind(id).bind(id.to_string()).bind(station).execute(&app.pool).await.unwrap();
    let token = auth_service::create_token(&test_config(), &id.to_string(), "agent").unwrap();
    (id, token)
}

async fn put(app: &TestApp, token: &str, rate: &str) -> reqwest::Response {
    app.put_json_auth(RATE, &json!({"cdf_per_usd": rate}), token)
        .await
}

async fn assert_rate(response: reqwest::Response, expected: Option<&str>) {
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({"cdf_per_usd": expected})
    );
}

#[tokio::test]
#[serial]
async fn station_rates_are_isolated_and_follow_live_agent_assignment() {
    let app = TestApp::spawn().await;
    let (station_a, a) = system_actor(&app.pool, "user").await;
    let (station_b, b) = system_actor(&app.pool, "user").await;
    let (agent_id, token) = agent(&app, Some(station_a)).await;
    let (_, unassigned) = agent(&app, None).await;
    assert_rate(app.get_auth(RATE, &a).await, None).await;
    assert_rate(app.get_auth(RATE, &token).await, None).await;
    for _ in 0..2 {
        assert_rate(put(&app, &a, "2750.1250").await, Some("2750.125")).await;
    }
    assert_rate(app.get_auth(RATE, &b).await, None).await;
    assert_rate(put(&app, &b, "2800").await, Some("2800")).await;
    assert_rate(put(&app, &a, "2790.25").await, Some("2790.25")).await;
    assert_rate(app.get_auth(RATE, &token).await, Some("2790.25")).await;
    assert_rate(app.get_auth(RATE, &unassigned).await, None).await;
    let persisted: String =
        sqlx::query_scalar("SELECT trim_scale(cdf_per_usd)::text FROM users WHERE id = $1")
            .bind(station_a)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(persisted, "2790.25");
    sqlx::query("UPDATE agent_accounts SET station_id = $1 WHERE id = $2")
        .bind(station_b)
        .bind(agent_id)
        .execute(&app.pool)
        .await
        .unwrap();
    assert_rate(app.get_auth(RATE, &token).await, Some("2800")).await;
    sqlx::query("UPDATE agent_accounts SET station_id = NULL WHERE id = $1")
        .bind(agent_id)
        .execute(&app.pool)
        .await
        .unwrap();
    assert_rate(app.get_auth(RATE, &token).await, None).await;
    sqlx::query("DELETE FROM agent_accounts WHERE id = $1")
        .bind(agent_id)
        .execute(&app.pool)
        .await
        .unwrap();
    assert_eq!(
        app.get_auth(RATE, &token).await.status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
#[serial]
async fn station_rate_requires_current_station_authority_to_write() {
    let app = TestApp::spawn().await;
    assert_eq!(app.get(RATE).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        app.client
            .put(format!("{}{RATE}", app.addr))
            .json(&json!({"cdf_per_usd": "2800"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let (station, token) = system_actor(&app.pool, "user").await;
    let (_, admin) = system_actor(&app.pool, "admin").await;
    let (_, agent) = agent(&app, Some(station)).await;
    assert_rate(put(&app, &token, "2800").await, Some("2800")).await;
    for other in [&admin, &agent] {
        assert_eq!(
            put(&app, other, "2900").await.status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        app.get_auth(RATE, &admin).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.put_json_auth(
            RATE,
            &json!({"cdf_per_usd":"2900", "station_id": Uuid::new_v4()}),
            &token
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_rate(app.get_auth(RATE, &token).await, Some("2800")).await;
    sqlx::query("UPDATE users SET role = 'admin' WHERE id = $1")
        .bind(station)
        .execute(&app.pool)
        .await
        .unwrap();
    assert_eq!(
        put(&app, &token, "2900").await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get_auth(RATE, &token).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_rate(app.get_auth(RATE, &agent).await, None).await;
}

#[tokio::test]
#[serial]
async fn station_rate_rejects_invalid_decimals_without_overwriting() {
    let app = TestApp::spawn().await;
    let (id, token) = system_actor(&app.pool, "user").await;
    for value in ["0.0001", "999999.9999", "2750.125"] {
        assert_rate(put(&app, &token, value).await, Some(value)).await;
    }
    for value in [
        "", "0", "0.0000", "-1", "NaN", "Infinity", "1000000", "1.00001", "1.", ".1", "1.0.0",
        " 1", "1e3", "1,50", "1０",
    ] {
        let response = put(&app, &token, value).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{value:?}");
    }
    for input in [
        json!({}),
        json!({"cdf_per_usd": null}),
        json!({"cdf_per_usd": 2700.5}),
    ] {
        assert_eq!(
            app.put_json_auth(RATE, &input, &token).await.status(),
            StatusCode::BAD_REQUEST
        );
    }
    for value in ["NaN", "Infinity", "0", "-1", "1000000", "1.00001"] {
        let error = sqlx::query("UPDATE users SET cdf_per_usd = $2::numeric WHERE id = $1")
            .bind(id)
            .bind(value)
            .execute(&app.pool)
            .await
            .unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("23514")
        );
    }
    assert_rate(app.get_auth(RATE, &token).await, Some("2750.125")).await;
}

#[tokio::test]
#[serial]
async fn station_rate_does_not_convert_catalog_or_consumption_prices() {
    let app = TestApp::spawn().await;
    let (station, token) = system_actor(&app.pool, "user").await;
    let (_, admin) = system_actor(&app.pool, "admin").await;
    let (id, agent) = agent(&app, Some(station)).await;
    let customer = seed_card_with_customer(&app.pool).await;
    let price = json!(2500.50);
    assert_eq!(
        app.post_json_auth(
            "/api/v1/prices",
            &json!({"consumption_type": "diesel", "price": price}),
            &admin
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    assert_rate(put(&app, &token, "2800").await, Some("2800")).await;
    let quote = app.get_auth("/api/v1/prices/by-type/diesel", &agent).await;
    assert_eq!(quote.status(), StatusCode::OK);
    assert_eq!(quote.json::<Value>().await.unwrap()["price"], price);
    assert_eq!(app.post_json_auth("/api/v1/consumptions", &json!({"date": "2025-06-15T10:00:00Z", "client_ref": customer, "consumption_type": "diesel", "quantity": 2.0, "price": price, "username": id.to_string(), "is_online": true}), &agent).await.status(), StatusCode::CREATED);
    assert_rate(put(&app, &token, "2900").await, Some("2900")).await;
    let saved: f64 =
        sqlx::query_scalar("SELECT price::float8 FROM consumptions WHERE client_ref = $1")
            .bind(customer.as_str())
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(json!(saved), price);
}

#[tokio::test]
#[serial]
async fn station_rate_openapi_documents_the_actual_contract() {
    let app = TestApp::spawn().await;
    let spec = app
        .get("/api-doc/openapi.json")
        .await
        .json::<Value>()
        .await
        .unwrap();
    for method in ["get", "put"] {
        let op = &spec["paths"][RATE][method];
        assert_eq!(op["security"][0]["bearer"], json!([]));
        assert!(op["responses"]["403"].is_object());
    }
    let schemas = &spec["components"]["schemas"];
    assert_eq!(
        schemas["SetStationRateRequest"]["properties"]["cdf_per_usd"]["type"],
        "string"
    );
    assert_eq!(
        schemas["StationRate"]["properties"]["cdf_per_usd"]["type"],
        json!(["string", "null"])
    );
    for schema in [
        "FuelPrice",
        "CreatePriceRequest",
        "Consumption",
        "CreateConsumptionRequest",
    ] {
        let price = &schemas[schema]["properties"]["price"];
        assert_eq!(price["type"], "number");
        assert!(price["description"].as_str().unwrap().contains("CDF"));
    }
}
