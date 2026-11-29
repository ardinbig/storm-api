use crate::common::{TestApp, system_actor, test_config};
use reqwest::StatusCode;
use serde_json::Value;
use serde_json::json;
use serial_test::serial;
use storm_api::services::auth_service;
use uuid::Uuid;

#[tokio::test]
#[serial]
async fn e2e_commission_and_prices() {
    let app = TestApp::spawn().await;
    let token = app.token().await;

    let resp = app
        .post_json_auth("/api/v1/commissions", &json!({"percentage": 4.5}), &token)
        .await;
    assert_eq!(resp.status(), 201);

    let resp = app.get_auth("/api/v1/commissions/current", &token).await;
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["percentage"], 4.5);

    let (_, admin) = system_actor(&app.pool, "admin").await;
    let resp = app
        .post_json_auth(
            "/api/v1/prices",
            &json!({"consumption_type": "Diesel", "price": 1850.0}),
            &admin,
        )
        .await;
    assert_eq!(resp.status(), 201);

    let resp = app.get_auth("/api/v1/prices/by-type/Diesel", &token).await;
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["price"], 1850.0);
}

#[tokio::test]
#[serial]
async fn e2e_commission_tier_crud_flow() {
    let app = TestApp::spawn().await;
    let token = app.token().await;

    let resp = app
        .post_json_auth(
            "/api/v1/commission-tiers",
            &json!({"level1": 2.5, "level2": 1.25, "category": "Bus"}),
            &token,
        )
        .await;
    assert_eq!(resp.status(), 201);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["level1"], 2.5);
    assert_eq!(body["level2"], 1.25);
    assert_eq!(body["category"], "Bus");

    let resp = app.get_auth("/api/v1/commission-tiers", &token).await;
    assert_eq!(resp.status(), 200);
    let list: Vec<Value> = resp.json().await.unwrap();
    assert!(!list.is_empty());

    let resp = app
        .get_auth("/api/v1/commission-tiers/by-category/Bus", &token)
        .await;
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["category"], "Bus");
}

const PRICES: &str = "/api/v1/prices";

async fn post_price(app: &TestApp, token: &str, key: &str, input: &Value) -> reqwest::Response {
    app.client
        .post(format!("{}{PRICES}", app.addr))
        .bearer_auth(token)
        .header("X-Idempotency-Key", key)
        .json(input)
        .send()
        .await
        .unwrap()
}

async fn price_count(app: &TestApp) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM prices")
        .fetch_one(&app.pool)
        .await
        .unwrap()
}

#[tokio::test]
#[serial]
async fn fuel_price_management_checks_write_permissions() {
    let app = TestApp::spawn().await;
    let input = json!({"consumption_type": "Diesel", "price": 2000.0});
    assert_eq!(
        app.post_json(PRICES, &input).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let (_, station) = system_actor(&app.pool, "user").await;
    let agent =
        auth_service::create_token(&test_config(), &Uuid::new_v4().to_string(), "agent").unwrap();
    for token in [&station, &agent] {
        assert_eq!(app.get_auth(PRICES, token).await.status(), StatusCode::OK);
        assert_eq!(
            app.post_json_auth(PRICES, &input, token).await.status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(price_count(&app).await, 0);

    let root: Uuid = sqlx::query_scalar(
        "INSERT INTO users (id, name, username, password, role) VALUES ($1, 'Fixture root', 'suadmin', 'unused-fixture-hash', 'superadmin') RETURNING id",
    )
    .bind(Uuid::new_v4())
    .fetch_one(&app.pool)
    .await
    .unwrap();
    let root_token =
        auth_service::create_token(&test_config(), &root.to_string(), "admin").unwrap();
    assert_eq!(
        app.post_json_auth(PRICES, &input, &root_token)
            .await
            .status(),
        StatusCode::CREATED
    );
    assert_eq!(price_count(&app).await, 1);
}

#[tokio::test]
#[serial]
async fn fuel_price_management_revalidates_authority_before_replay() {
    let app = TestApp::spawn().await;
    let (id, admin) = system_actor(&app.pool, "admin").await;
    let input = json!({"consumption_type": "Diesel", "price": 2100.0});
    let response = post_price(&app, &admin, "price-retry-fixture", &input).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let receipt: Value = response.json().await.unwrap();
    let retry = post_price(&app, &admin, "price-retry-fixture", &input).await;
    assert_eq!(retry.status(), StatusCode::CREATED);
    assert_eq!(retry.json::<Value>().await.unwrap(), receipt);
    sqlx::query("UPDATE users SET role = 'user' WHERE id = $1")
        .bind(id)
        .execute(&app.pool)
        .await
        .unwrap();
    assert_eq!(
        post_price(&app, &admin, "price-retry-fixture", &input)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(price_count(&app).await, 1);
}

#[tokio::test]
#[serial]
async fn fuel_price_management_receipts_are_separate_from_other_writes() {
    let app = TestApp::spawn().await;
    let (_, admin) = system_actor(&app.pool, "admin").await;
    let key = "shared-key-fixture";
    let commission = app
        .client
        .post(format!("{}/api/v1/commissions", app.addr))
        .bearer_auth(&admin)
        .header("X-Idempotency-Key", key)
        .json(&json!({"percentage": 4.5}))
        .send()
        .await
        .unwrap();
    assert_eq!(commission.status(), StatusCode::CREATED);
    let price = post_price(
        &app,
        &admin,
        key,
        &json!({"consumption_type": "Diesel", "price": 2200.0}),
    )
    .await;
    assert_eq!(price.status(), StatusCode::CREATED);
    assert_eq!(price.json::<Value>().await.unwrap()["price"], 2200.0);
    assert_eq!(price_count(&app).await, 1);
}

#[tokio::test]
#[serial]
async fn fuel_price_management_rejects_invalid_input_without_adding_history() {
    let app = TestApp::spawn().await;
    let (_, admin) = system_actor(&app.pool, "admin").await;
    for input in [
        json!({"consumption_type": "   ", "price": 1900.0}),
        json!({"consumption_type": "a".repeat(256), "price": 1900.0}),
        json!({"consumption_type": "Diesel", "price": 0.0}),
        json!({"consumption_type": "Diesel", "price": -1.0}),
    ] {
        let resp = app.post_json_auth(PRICES, &input, &admin).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{input}");
        assert_eq!(resp.json::<Value>().await.unwrap()["code"], 400);
        assert_eq!(price_count(&app).await, 0);
    }
}

#[tokio::test]
#[serial]
async fn fuel_price_management_appends_history_and_refreshes_cached_current_price() {
    let app = TestApp::spawn().await;
    let (_, admin) = system_actor(&app.pool, "admin").await;
    let current = "/api/v1/prices/by-type/Diesel";
    let mut prices = Vec::new();
    for value in [1900.0, 2200.0] {
        let created = app
            .post_json_auth(
                PRICES,
                &json!({"consumption_type": "Diesel", "price": value}),
                &admin,
            )
            .await;
        assert_eq!(created.status(), StatusCode::CREATED);
        let receipt = created.json::<Value>().await.unwrap();
        let current = app.get_auth(current, &admin).await;
        assert_eq!(current.status(), StatusCode::OK);
        assert_eq!(current.json::<Value>().await.unwrap(), receipt);
        prices.push(receipt);
    }
    let listed = app.get_auth(PRICES, &admin).await;
    assert_eq!(listed.status(), StatusCode::OK);
    assert_eq!(
        listed.json::<Vec<Value>>().await.unwrap(),
        vec![prices[1].clone(), prices[0].clone()]
    );
}

#[tokio::test]
#[serial]
async fn fuel_price_management_documents_the_live_write_contract() {
    let app = TestApp::spawn().await;
    let response = app.get("/api-doc/openapi.json").await;
    assert_eq!(response.status(), StatusCode::OK);
    let doc: Value = response.json().await.unwrap();
    let route = &doc["paths"][PRICES];
    let post = &route["post"];
    assert_eq!(post["security"], json!([{"bearer": []}]));
    for status in ["201", "400", "401", "403", "409", "503"] {
        assert!(post["responses"].get(status).is_some(), "missing {status}");
    }
    assert!(
        post["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .any(|parameter| {
                parameter["name"] == "X-Idempotency-Key"
                    && parameter["in"] == "header"
                    && parameter["required"] != true
            })
    );
    assert!(route.get("patch").is_none());
    assert!(route.get("put").is_none());
}
