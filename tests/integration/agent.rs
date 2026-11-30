use crate::common::{
    body_to_value, create_test_app, create_test_app_with_token, seed_agent,
    seed_agent_with_station, seed_card, seed_customer, seed_house_account, system_actor,
};
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower_service::Service;
use uuid::Uuid;

// Request helpers
// ===============

async fn send(
    app: &mut Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    let req_body = body.map_or_else(Body::empty, |v| Body::from(v.to_string()));
    let resp = app.call(builder.body(req_body).unwrap()).await.unwrap();
    let status = resp.status();
    (status, body_to_value(resp.into_body()).await)
}

async fn auth_get(app: &mut Router, uri: &str, t: &str) -> (StatusCode, Value) {
    send(app, "GET", uri, Some(t), None).await
}

async fn auth_post(app: &mut Router, uri: &str, b: Value, t: &str) -> (StatusCode, Value) {
    send(app, "POST", uri, Some(t), Some(b)).await
}

async fn auth_patch(app: &mut Router, uri: &str, b: Value, t: &str) -> (StatusCode, Value) {
    send(app, "PATCH", uri, Some(t), Some(b)).await
}

async fn auth_put(app: &mut Router, uri: &str, b: Value, t: &str) -> (StatusCode, Value) {
    send(app, "PUT", uri, Some(t), Some(b)).await
}

async fn auth_delete(app: &mut Router, uri: &str, t: &str) -> (StatusCode, Value) {
    send(app, "DELETE", uri, Some(t), None).await
}

async fn public_post(app: &mut Router, uri: &str, b: Value) -> (StatusCode, Value) {
    send(app, "POST", uri, None, Some(b)).await
}

// Agent login
// ===========

#[sqlx::test]
async fn agent_login_fails_closed_when_token_expiry_is_out_of_range(pool: PgPool) {
    use storm_api::{errors::AppError, models::agent::AgentLoginRequest, services::agent_service};

    let fixture_password = Uuid::new_v4().to_string();
    seed_agent(
        &pool,
        "AGENT-EXPIRY",
        "Test Agent",
        fixture_password.as_str(),
        0.0,
    )
    .await;

    let mut config = crate::common::test_config();
    config.jwt_expiry_hours = i64::MAX;
    let result = agent_service::authenticate(
        &pool,
        &config,
        &AgentLoginRequest {
            username: "AGENT-EXPIRY".into(),
            password: fixture_password,
        },
    )
    .await;

    assert!(matches!(result, Err(AppError::Internal)));
}

#[sqlx::test]
async fn agent_login_success(pool: PgPool) {
    seed_agent(&pool, "AGENT-001", "Test Agent", "agent.pass", 1000.0).await;
    let mut app = create_test_app(pool);

    let (status, body) = public_post(
        &mut app,
        "/api/v1/agents/login",
        json!({"username": "AGENT-001", "password": "agent.pass"}),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert!(body["token"].is_string());
    assert_eq!(body["agent"]["agent_ref"], "AGENT-001");
}

#[sqlx::test]
async fn agent_login_wrong_password(pool: PgPool) {
    seed_agent(&pool, "AGENT-002", "Test Agent", "agent.pass", 0.0).await;
    let mut app = create_test_app(pool);

    let (status, _) = public_post(
        &mut app,
        "/api/v1/agents/login",
        json!({"username": "AGENT-002", "password": "wrong"}),
    )
    .await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn agent_login_nonexistent(pool: PgPool) {
    let mut app = create_test_app(pool);

    let (status, _) = public_post(
        &mut app,
        "/api/v1/agents/login",
        json!({"username": "GHOST", "password": "x"}),
    )
    .await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn agent_login_no_password_in_db(pool: PgPool) {
    sqlx::query(
        "INSERT INTO agent_accounts (id, agent_ref, name, password, balance, currency_code, station_id)
         VALUES ($1, 'AGENT-NO.PASS', 'No Pass Agent', NULL, 0, 'CDF', NULL)",
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await
    .unwrap();

    let mut app = create_test_app(pool);

    let (status, _) = public_post(
        &mut app,
        "/api/v1/agents/login",
        json!({"username": "AGENT-NO.PASS", "password": "x"}),
    )
    .await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

// Agent CRUD
// ==========

#[sqlx::test]
async fn list_create_get_delete_agent(pool: PgPool) {
    let (_, token) = system_actor(&pool, "admin").await;
    let mut app = create_test_app(pool);

    // List (house account is seeded at startup)
    let (status, body) = auth_get(&mut app, "/api/v1/agents", &token).await;
    assert_eq!(status, StatusCode::OK);
    let agents = body.as_array().unwrap();
    assert_eq!(agents.len(), 1);
    assert_eq!(
        agents[0]["agent_ref"],
        storm_api::models::agent::HOUSE_ACCOUNT_REF
    );

    // Create
    let (status, agent) = auth_post(
        &mut app,
        "/api/v1/agents",
        json!({"agent_ref": "NEW-AGENT-001", "name": "New Agent", "password": "new.pass"}),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let agent_id = agent["id"].as_str().unwrap();

    // Get
    let (status, _) = auth_get(&mut app, &format!("/api/v1/agents/{agent_id}"), &token).await;
    assert_eq!(status, StatusCode::OK);

    // Delete
    let (status, _) = auth_delete(&mut app, &format!("/api/v1/agents/{agent_id}"), &token).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[sqlx::test]
async fn create_agent_with_custom_currency(pool: PgPool) {
    let (mut app, token) = create_test_app_with_token(pool).await;

    let (status, body) = auth_post(
        &mut app,
        "/api/v1/agents",
        json!({"agent_ref": "AG-USD", "name": "USD Agent", "password": "pass", "currency_code": "USD"}),
        &token,
    )
    .await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["currency_code"], "USD");
}

#[sqlx::test]
async fn get_agent_not_found(pool: PgPool) {
    let (mut app, token) = create_test_app_with_token(pool).await;

    let (status, _) = auth_get(
        &mut app,
        &format!("/api/v1/agents/{}", Uuid::new_v4()),
        &token,
    )
    .await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn delete_agent_not_found(pool: PgPool) {
    let (_, token) = system_actor(&pool, "admin").await;
    let mut app = create_test_app(pool);

    let (status, _) = auth_delete(
        &mut app,
        &format!("/api/v1/agents/{}", Uuid::new_v4()),
        &token,
    )
    .await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn cannot_delete_house_account(pool: PgPool) {
    seed_house_account(&pool).await;

    let row: (Uuid,) = sqlx::query_as("SELECT id FROM agent_accounts WHERE agent_ref = $1")
        .bind(storm_api::models::agent::HOUSE_ACCOUNT_REF)
        .fetch_one(&pool)
        .await
        .unwrap();

    let (_, token) = system_actor(&pool, "admin").await;
    let mut app = create_test_app(pool);

    let (status, _) = auth_delete(&mut app, &format!("/api/v1/agents/{}", row.0), &token).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
}

// Agent update
// ============

#[sqlx::test]
async fn update_agent_partial_fields(pool: PgPool) {
    let (_, token) = system_actor(&pool, "admin").await;
    let mut app = create_test_app(pool);

    let (status, agent) = auth_post(
        &mut app,
        "/api/v1/agents",
        json!({"agent_ref": "AG-UPD-001", "name": "Original", "password": "pass"}),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let uri = format!("/api/v1/agents/{}", agent["id"].as_str().unwrap());

    // Patch name only → currency unchanged
    let (status, body) = auth_patch(&mut app, &uri, json!({"name": "Updated"}), &token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "Updated");
    assert_eq!(body["currency_code"], "CDF");

    // Patch currency only → name preserved
    let (status, body) = auth_patch(&mut app, &uri, json!({"currency_code": "USD"}), &token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["currency_code"], "USD");
    assert_eq!(body["name"], "Updated");

    // Empty patch → no-op
    let (status, body) = auth_patch(&mut app, &uri, json!({}), &token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "Updated");
    assert_eq!(body["currency_code"], "USD");
}

#[sqlx::test]
async fn update_agent_not_found(pool: PgPool) {
    let (_, token) = system_actor(&pool, "admin").await;
    let mut app = create_test_app(pool);

    let (status, _) = auth_patch(
        &mut app,
        &format!("/api/v1/agents/{}", Uuid::new_v4()),
        json!({"name": "Ghost"}),
        &token,
    )
    .await;

    assert_eq!(status, StatusCode::NOT_FOUND);
}

// Agent balance / history / customer registration
// ===============================================

#[sqlx::test]
async fn agent_history_empty(pool: PgPool) {
    let (mut app, token) = create_test_app_with_token(pool).await;

    let (status, body) = auth_get(&mut app, "/api/v1/agents/AGENT-X/history", &token).await;

    assert_eq!(status, StatusCode::OK);
    assert!(body.as_array().unwrap().is_empty());
}

#[sqlx::test(fixtures(path = "../../fixtures", scripts("seed_categories")))]
async fn agent_register_customer(pool: PgPool) {
    seed_card(&pool, "NFC-ARES-001").await;
    let (mut app, token) = create_test_app_with_token(pool).await;

    let (status, _) = auth_post(
        &mut app,
        "/api/v1/agents/customers",
        json!({
            "name": "Agent Customer",
            "last_name": "Customer",
            "first_name": "Agent",
            "phone": "0899999",
            "card_id": "NFC-ARES-001"
        }),
        &token,
    )
    .await;

    assert_eq!(status, StatusCode::CREATED);
}

#[sqlx::test]
async fn agent_register_customer_card_conflict(pool: PgPool) {
    let nfc = "NFC-CONFLICT-001";
    seed_card(&pool, nfc).await;
    sqlx::query(
        "INSERT INTO card_details (nfc_ref, client_code, password)
         VALUES ($1, 'REG-CONF', 'hash')",
    )
    .bind(nfc)
    .execute(&pool)
    .await
    .unwrap();

    let (mut app, token) = create_test_app_with_token(pool).await;

    let (status, _) = auth_post(
        &mut app,
        "/api/v1/agents/customers",
        json!({
            "name": "Dup",
            "last_name": "Dup",
            "first_name": "Dup",
            "phone": "000",
            "card_id": nfc
        }),
        &token,
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT);
}

// Agent password
// ==============

#[sqlx::test]
async fn agent_update_password(pool: PgPool) {
    seed_agent(&pool, "AGENT-PWD", "Test Agent", "agent.pass", 0.0).await;
    let (mut app, token) = create_test_app_with_token(pool).await;

    let (status, _) = auth_put(
        &mut app,
        "/api/v1/agents/password",
        json!({"agent_ref": "AGENT-PWD", "last_password": "agent.pass", "new_password": "new.agent.pass"}),
        &token,
    )
    .await;

    assert_eq!(status, StatusCode::OK);
}

#[sqlx::test]
async fn agent_update_password_wrong_old(pool: PgPool) {
    seed_agent(&pool, "AGENT-PWD.BAD", "Test Agent", "agent.pass", 0.0).await;
    let (mut app, token) = create_test_app_with_token(pool).await;

    let (status, _) = auth_put(
        &mut app,
        "/api/v1/agents/password",
        json!({"agent_ref": "AGENT-PWD.BAD", "last_password": "wrong", "new_password": "new"}),
        &token,
    )
    .await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn agent_update_password_nonexistent(pool: PgPool) {
    let (mut app, token) = create_test_app_with_token(pool).await;

    let (status, _) = auth_put(
        &mut app,
        "/api/v1/agents/password",
        json!({"agent_ref": "NONEXISTENT", "last_password": "x", "new_password": "y"}),
        &token,
    )
    .await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn agent_update_password_null_stored(pool: PgPool) {
    sqlx::query(
        "INSERT INTO agent_accounts (id, agent_ref, name, password, balance, currency_code, station_id)
         VALUES ($1, 'AGENT-NULL.PW', 'Null Pw', NULL, 0, 'CDF', NULL)",
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await
    .unwrap();

    let (mut app, token) = create_test_app_with_token(pool).await;

    let (status, _) = auth_put(
        &mut app,
        "/api/v1/agents/password",
        json!({"agent_ref": "AGENT-NULL.PW", "last_password": "x", "new_password": "y"}),
        &token,
    )
    .await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

// Station (user) link tests
// =========================

#[sqlx::test]
async fn create_agent_with_station_id(pool: PgPool) {
    let user = storm_api::services::user_service::register(
        &pool,
        &storm_api::models::user::RegisterRequest {
            name: "Station Alpha".into(),
            email: None,
            username: "station.alpha".into(),
            password: "pass".into(),
        },
    )
    .await
    .unwrap();

    let (_, token) = system_actor(&pool, "admin").await;
    let mut app = create_test_app(pool);

    let (status, body) = auth_post(
        &mut app,
        "/api/v1/agents",
        json!({
            "agent_ref": "AG-STATION-001",
            "name": "Station Agent",
            "password": "pass",
            "station_id": user.id
        }),
        &token,
    )
    .await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["station_id"], user.id.to_string());
}

#[sqlx::test]
async fn create_agent_without_station_id_has_null_station(pool: PgPool) {
    let (_, token) = system_actor(&pool, "admin").await;
    let mut app = create_test_app(pool);

    let (status, body) = auth_post(
        &mut app,
        "/api/v1/agents",
        json!({"agent_ref": "AG-NO-STATION", "name": "Free Agent", "password": "pass"}),
        &token,
    )
    .await;

    assert_eq!(status, StatusCode::CREATED);
    assert!(body["station_id"].is_null());
}

#[sqlx::test]
async fn update_agent_assigns_station(pool: PgPool) {
    let user = storm_api::services::user_service::register(
        &pool,
        &storm_api::models::user::RegisterRequest {
            name: "Station Beta".into(),
            email: None,
            username: "station.beta".into(),
            password: "pass".into(),
        },
    )
    .await
    .unwrap();

    let (_, token) = system_actor(&pool, "admin").await;
    let mut app = create_test_app(pool);

    let (_, agent) = auth_post(
        &mut app,
        "/api/v1/agents",
        json!({"agent_ref": "AG-ASSIGN-STA", "name": "Unassigned", "password": "pass"}),
        &token,
    )
    .await;
    let uri = format!("/api/v1/agents/{}", agent["id"].as_str().unwrap());

    let (status, body) = auth_patch(&mut app, &uri, json!({"station_id": user.id}), &token).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["station_id"], user.id.to_string());
}

#[sqlx::test]
async fn get_agent_exposes_station_id(pool: PgPool) {
    let user = storm_api::services::user_service::register(
        &pool,
        &storm_api::models::user::RegisterRequest {
            name: "Station Gamma".into(),
            email: None,
            username: "station.gamma".into(),
            password: "pass".into(),
        },
    )
    .await
    .unwrap();

    seed_agent_with_station(&pool, "AG-GET-STA", "Get Station", "pass", 0.0, user.id).await;

    let (_, token) = system_actor(&pool, "admin").await;
    let mut app = create_test_app(pool.clone());

    let row: (Uuid,) =
        sqlx::query_as("SELECT id FROM agent_accounts WHERE agent_ref = 'AG-GET-STA'")
            .fetch_one(&pool)
            .await
            .unwrap();

    let (status, body) = auth_get(&mut app, &format!("/api/v1/agents/{}", row.0), &token).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["station_id"], user.id.to_string());
}

#[sqlx::test]
async fn list_agents_includes_station_id_field(pool: PgPool) {
    let user = storm_api::services::user_service::register(
        &pool,
        &storm_api::models::user::RegisterRequest {
            name: "Station Delta".into(),
            email: None,
            username: "station.delta".into(),
            password: "pass".into(),
        },
    )
    .await
    .unwrap();

    seed_agent_with_station(&pool, "AG-LIST-STA", "Listed Agent", "pass", 0.0, user.id).await;

    let (_, token) = system_actor(&pool, "admin").await;
    let mut app = create_test_app(pool);

    let (status, body) = auth_get(&mut app, "/api/v1/agents", &token).await;

    assert_eq!(status, StatusCode::OK);
    let agents = body.as_array().unwrap();
    let found = agents
        .iter()
        .find(|a| a["agent_ref"] == "AG-LIST-STA")
        .unwrap();
    assert_eq!(found["station_id"], user.id.to_string());
}

#[sqlx::test]
async fn deleting_station_user_clears_agent_station_id(pool: PgPool) {
    let user = storm_api::services::user_service::register(
        &pool,
        &storm_api::models::user::RegisterRequest {
            name: "Station Ephemeral".into(),
            email: None,
            username: "station.ephemeral".into(),
            password: "pass".into(),
        },
    )
    .await
    .unwrap();

    seed_agent_with_station(
        &pool,
        "AG-DEL-STA",
        "Agent Del Station",
        "pass",
        0.0,
        user.id,
    )
    .await;

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user.id)
        .execute(&pool)
        .await
        .unwrap();

    let station_id: Option<Uuid> =
        sqlx::query_scalar("SELECT station_id FROM agent_accounts WHERE agent_ref = 'AG-DEL-STA'")
            .fetch_one(&pool)
            .await
            .unwrap();

    assert!(station_id.is_none());
}

#[sqlx::test]
async fn station_agent_directory_assigns_own_station_and_filters_refresh(pool: PgPool) {
    let (station, token) = system_actor(&pool, "user").await;
    let (other, other_token) = system_actor(&pool, "user").await;
    seed_agent_with_station(
        &pool,
        "AGENT-OTHER",
        "Other Agent",
        "fixture pass",
        0.0,
        other,
    )
    .await;
    let mut app = create_test_app(pool.clone());
    let path = "/api/v1/agents";

    let (status, receipt) = auth_post(
        &mut app, path,
        json!({"agent_ref":"AGENT-OWN", "name":"Own Agent", "password":"fixture pass", "currency_code":"USD"}),
        &token,
    ).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(receipt["station_id"], station.to_string());
    assert_eq!(receipt["name"], "Own Agent");
    assert_eq!(receipt["currency_code"], "USD");
    assert_eq!(receipt["balance"].as_f64(), Some(0.0));
    assert!(receipt.get("password").is_none());

    let (status, agents) = auth_get(&mut app, path, &token).await;
    assert_eq!((status, agents), (StatusCode::OK, json!([receipt])));
    let (status, agents) = auth_get(&mut app, path, &other_token).await;
    assert_eq!(status, StatusCode::OK);
    let agents = agents.as_array().unwrap();
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0]["agent_ref"], "AGENT-OTHER");
    let owner: Uuid =
        sqlx::query_scalar("SELECT station_id FROM agent_accounts WHERE agent_ref = 'AGENT-OWN'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(owner, station);
    let (status, _) = public_post(
        &mut app,
        "/api/v1/agents/login",
        json!({"username":"AGENT-OWN", "password":"fixture pass"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[sqlx::test]
async fn station_agent_directory_is_empty_for_new_station(pool: PgPool) {
    let (_, token) = system_actor(&pool, "user").await;
    let mut app = create_test_app(pool);
    let (status, body) = auth_get(&mut app, "/api/v1/agents", &token).await;
    assert_eq!((status, body), (StatusCode::OK, json!([])));
}

#[sqlx::test]
async fn station_agent_directory_keeps_detail_and_mutation_roles_separate(pool: PgPool) {
    let (station, token) = system_actor(&pool, "user").await;
    let (_, other_token) = system_actor(&pool, "user").await;
    seed_agent_with_station(
        &pool,
        "AGENT-OWN",
        "Own Agent",
        "fixture pass",
        0.0,
        station,
    )
    .await;
    let agent: Uuid =
        sqlx::query_scalar("SELECT id FROM agent_accounts WHERE agent_ref = 'AGENT-OWN'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let agent_token = storm_api::services::auth_service::create_token(
        &crate::common::test_config(),
        &agent.to_string(),
        "agent",
    )
    .unwrap();
    seed_card(&pool, "HISTORY-FIXTURE").await;
    seed_customer(&pool, "HISTORY-CLIENT", "Fixture", "HISTORY-FIXTURE").await;
    let transaction = Uuid::new_v4();
    sqlx::query("INSERT INTO transactions (id, client_account, agent_account, amount) VALUES ($1, 'HISTORY-FIXTURE', 'AGENT-OWN', 12)")
        .bind(transaction).execute(&pool).await.unwrap();
    let mut app = create_test_app(pool);
    let detail = format!("/api/v1/agents/{agent}");
    let history = "/api/v1/agents/AGENT-OWN/history";

    for allowed in [&token, &agent_token] {
        assert_eq!(auth_get(&mut app, &detail, allowed).await.0, StatusCode::OK);
        let (status, rows) = auth_get(&mut app, history, allowed).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["id"], transaction.to_string());
    }
    assert_eq!(
        auth_get(&mut app, &detail, &other_token).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        auth_get(&mut app, history, &other_token).await,
        (StatusCode::OK, json!([]))
    );
    assert_eq!(
        auth_get(&mut app, "/api/v1/agents", &agent_token).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        auth_post(
            &mut app,
            "/api/v1/agents",
            json!({"agent_ref":"AGENT-NEW", "password":"fixture pass"}),
            &agent_token
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    for denied in [&token, &agent_token] {
        assert_eq!(
            auth_patch(&mut app, &detail, json!({"name":"New name"}), denied)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            auth_delete(&mut app, &detail, denied).await.0,
            StatusCode::FORBIDDEN
        );
    }
}

#[sqlx::test]
async fn trusted_agent_service_helpers_preserve_the_admin_contract(pool: PgPool) {
    use storm_api::{models::agent::CreateAgentRequest, services::agent_service};

    let created = agent_service::create(
        &pool,
        &CreateAgentRequest {
            agent_ref: "SERVICE-AGENT".into(),
            name: None,
            password: "fixture pass".into(),
            currency_code: None,
            station_id: None,
        },
    )
    .await
    .unwrap();
    let detail = agent_service::get_by_id(&pool, created.id).await.unwrap();
    assert_eq!(detail.agent_ref, "SERVICE-AGENT");
    assert_eq!(detail.currency_code, "CDF");
    assert!(detail.station_id.is_none());
    assert!(
        agent_service::history(&pool, "SERVICE-AGENT")
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test]
async fn station_agent_directory_requires_a_valid_system_identity(pool: PgPool) {
    let mut app = create_test_app(pool);
    let path = "/api/v1/agents";
    let response = app
        .call(Request::builder().uri(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let token = storm_api::services::auth_service::create_token(
        &crate::common::test_config(),
        "invalid-subject",
        "user",
    )
    .unwrap();
    assert_eq!(
        auth_get(&mut app, path, &token).await.0,
        StatusCode::FORBIDDEN
    );
}
