use crate::common::{self, TestApp, system_actor};
use reqwest::StatusCode;
use serde_json::Value;
use serde_json::json;
use serial_test::serial;
use uuid::Uuid;

#[tokio::test]
#[serial]
async fn e2e_customer_crud() {
    let app = TestApp::spawn().await;
    let token = app.token().await;

    let resp = app
        .post_json_auth("/api/v1/cards", &json!({"card_id": "NFC-CUST-E2E"}), &token)
        .await;
    assert_eq!(resp.status(), 201);

    let resp = app
        .post_json_auth(
            "/api/v1/customers",
            &json!({
                "card_id": "NFC-CUST-E2E",
                "name": "E2E Customer",
                "last_name": "Customer",
                "first_name": "E2E",
                "phone": "0800000",
                "password": "customer.pass"
            }),
            &token,
        )
        .await;
    assert_eq!(resp.status(), 201);

    let custom_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO customers (id, client_code, first_name, last_name, phone, card_id)
         VALUES ($1, 'CC-CUST-E2E', 'E2E', 'Customer', '0800000', 'NFC-CUST-E2E')",
    )
    .bind(custom_id)
    .execute(&app.pool)
    .await
    .unwrap();

    let resp = app.get_auth("/api/v1/customers", &token).await;
    assert_eq!(resp.status(), 200);
    let list: Vec<serde_json::Value> = resp.json().await.unwrap();
    assert!(!list.is_empty());

    let resp = app
        .get_auth(&format!("/api/v1/customers/{custom_id}"), &token)
        .await;
    assert_eq!(resp.status(), 200);

    let resp = app
        .put_json_auth(
            &format!("/api/v1/customers/{custom_id}"),
            &json!({"first_name": "Updated"}),
            &token,
        )
        .await;
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["first_name"], "Updated");

    let resp = app
        .delete_auth(&format!("/api/v1/customers/{custom_id}"), &token)
        .await;
    assert_eq!(resp.status(), 204);
}

#[tokio::test]
#[serial]
async fn e2e_agent_crud_and_login() {
    let app = TestApp::spawn().await;
    let (_, token) = system_actor(&app.pool, "admin").await;

    let resp = app
        .post_json_auth(
            "/api/v1/agents",
            &json!({
                "agent_ref": "E2E-AGENT-001",
                "name": "E2E Agent",
                "password": "agent.pw"
            }),
            &token,
        )
        .await;
    assert_eq!(resp.status(), 201);
    let agent: serde_json::Value = resp.json().await.unwrap();
    let agent_id = agent["id"].as_str().unwrap();

    let resp = app
        .post_json(
            "/api/v1/agents/login",
            &json!({"username": "E2E-AGENT-001", "password": "agent.pw"}),
        )
        .await;
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert!(body["token"].is_string());

    let resp = app.get_auth("/api/v1/agents", &token).await;
    assert_eq!(resp.status(), 200);
    let list: Vec<serde_json::Value> = resp.json().await.unwrap();
    assert!(!list.is_empty());

    let resp = app
        .get_auth(&format!("/api/v1/agents/{agent_id}"), &token)
        .await;
    assert_eq!(resp.status(), 200);

    // Patch (update name)
    let resp = app
        .patch_json_auth(
            &format!("/api/v1/agents/{agent_id}"),
            &json!({"name": "Updated E2E Agent"}),
            &token,
        )
        .await;
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["name"], "Updated E2E Agent");

    let resp = app
        .delete_auth(&format!("/api/v1/agents/{agent_id}"), &token)
        .await;
    assert_eq!(resp.status(), 204);
}

#[tokio::test]
#[serial]
async fn e2e_agent_password_update_flow() {
    let app = TestApp::spawn().await;
    let token = app.token().await;

    app.post_json_auth(
        "/api/v1/agents",
        &json!({
            "agent_ref": "AGENT-PWD-E2E",
            "name": "Pwd Agent",
            "password": "old.pass"
        }),
        &token,
    )
    .await;

    let resp = app
        .post_json(
            "/api/v1/agents/login",
            &json!({"username": "AGENT-PWD-E2E", "password": "old.pass"}),
        )
        .await;
    assert_eq!(resp.status(), 200);

    let resp = app
        .put_json_auth(
            "/api/v1/agents/password",
            &json!({
                "agent_ref": "AGENT-PWD-E2E",
                "last_password": "old.pass",
                "new_password": "newpass"
            }),
            &token,
        )
        .await;
    assert_eq!(resp.status(), 200);

    let resp = app
        .post_json(
            "/api/v1/agents/login",
            &json!({"username": "AGENT-PWD-E2E", "password": "old.pass"}),
        )
        .await;
    assert_eq!(resp.status(), 401);

    let resp = app
        .post_json(
            "/api/v1/agents/login",
            &json!({"username": "AGENT-PWD-E2E", "password": "newpass"}),
        )
        .await;
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
#[serial]
async fn e2e_agent_token_accesses_user_me() {
    let app = TestApp::spawn().await;

    common::seed_agent(&app.pool, "AGENT-ROLE-TEST", "Role Agent", "agent.pw", 0.0).await;

    let resp = app
        .post_json(
            "/api/v1/agents/login",
            &json!({"username": "AGENT-ROLE-TEST", "password": "agent.pw"}),
        )
        .await;
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    let agent_token = body["token"].as_str().unwrap();

    let resp = app.get_auth("/api/v1/users/me", agent_token).await;
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["role"], "agent");
}

#[tokio::test]
#[serial]
async fn e2e_duplicate_agent_ref_returns_error() {
    let app = TestApp::spawn().await;
    let token = app.token().await;

    let body = json!({
        "agent_ref": "DUP-AGENT-E2E",
        "name": "Dup Agent",
        "password": "pass"
    });

    let resp = app.post_json_auth("/api/v1/agents", &body, &token).await;
    assert_eq!(resp.status(), 201);

    let resp = app.post_json_auth("/api/v1/agents", &body, &token).await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
}

#[tokio::test]
#[serial]
async fn station_agent_replay_preserves_the_original_receipt() {
    let app = TestApp::spawn().await;
    let (station, token) = system_actor(&app.pool, "user").await;
    let (other, other_token) = system_actor(&app.pool, "user").await;
    let url = format!("{}/api/v1/agents", app.addr);
    let key = "station-agent-creation";
    let body = json!({"agent_ref":"REPLAY-OWN", "password":"fixture pass", "station_id": other});
    let send = || {
        app.client
            .post(&url)
            .bearer_auth(&token)
            .header("X-Idempotency-Key", key)
            .json(&body)
            .send()
    };
    let first = send().await.unwrap();
    assert_eq!(first.status(), StatusCode::CREATED);
    let first = first.json::<Value>().await.unwrap();
    assert_eq!(first["station_id"], station.to_string());
    let second = send().await.unwrap();
    assert_eq!(second.status(), StatusCode::CREATED);
    assert_eq!(second.json::<Value>().await.unwrap(), first);
    let another = app
        .client
        .post(&url)
        .bearer_auth(&other_token)
        .header("X-Idempotency-Key", key)
        .json(&json!({"agent_ref":"REPLAY-OTHER", "password":"fixture pass"}))
        .send()
        .await
        .unwrap();
    assert_eq!(another.status(), StatusCode::CREATED);
    assert_eq!(
        another.json::<Value>().await.unwrap()["station_id"],
        other.to_string()
    );
    let created: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM agent_accounts WHERE station_id = $1")
            .bind(station)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(created, 1);
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(station)
        .execute(&app.pool)
        .await
        .unwrap();
    assert_eq!(send().await.unwrap().status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
#[serial]
async fn station_agent_replay_does_not_cross_management_operations() {
    let app = TestApp::spawn().await;
    let (admin, token) = system_actor(&app.pool, "admin").await;
    let url = format!("{}/api/v1/agents", app.addr);
    let key = "directory-admin-operations";
    let post = || {
        app.client
            .post(&url)
            .bearer_auth(&token)
            .header("X-Idempotency-Key", key)
            .json(&json!({"agent_ref":"REPLAY-ADMIN", "password":"fixture pass"}))
            .send()
    };
    let created = post().await.unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let created = created.json::<Value>().await.unwrap();
    let path = format!("{url}/{}", created["id"].as_str().unwrap());
    let update = || {
        app.client
            .patch(&path)
            .bearer_auth(&token)
            .header("X-Idempotency-Key", key)
            .json(&json!({"name":"Updated agent"}))
            .send()
    };
    let patched = update().await.unwrap();
    assert_eq!(patched.status(), StatusCode::OK);
    assert_eq!(
        patched.json::<Value>().await.unwrap()["name"],
        "Updated agent"
    );
    sqlx::query("UPDATE users SET role = 'user' WHERE id = $1")
        .bind(admin)
        .execute(&app.pool)
        .await
        .unwrap();
    assert_eq!(update().await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(post().await.unwrap().status(), StatusCode::FORBIDDEN);
}
