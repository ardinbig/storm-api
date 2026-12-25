use crate::common::TestApp;
use reqwest::StatusCode;
use serial_test::serial;
use storm_api::app::{DeploymentMode, create_app_for_mode};

async fn restricted_pilot_app() -> (TestApp, sqlx::PgPool) {
    use sqlx::postgres::PgPoolOptions;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let app = TestApp::spawn_without_redis(|mut state| {
        let options = state
            .pool
            .connect_options()
            .as_ref()
            .clone()
            .username("storm_pilot_runtime")
            .password("fixture-runtime-role");
        state.pool = PgPoolOptions::new().connect_lazy_with(options);
        sender.send(state.pool.clone()).unwrap();
        create_app_for_mode(state, DeploymentMode::Pilot)
    })
    .await;
    sqlx::query("CREATE ROLE storm_pilot_runtime LOGIN PASSWORD 'fixture-runtime-role'")
        .execute(&app.pool)
        .await
        .unwrap();
    apply_runtime_grants(&app).await;
    (app, receiver.await.unwrap())
}

async fn apply_runtime_grants(app: &TestApp) {
    let grants = include_str!("../../ops/pilot-runtime-grants.sql")
        .replace(":\"runtime_role\"", "storm_pilot_runtime");
    // The only interpolation is a fixed fixture role, never caller input.
    sqlx::raw_sql(sqlx::AssertSqlSafe(grants))
        .execute(&app.pool)
        .await
        .unwrap();
}

#[tokio::test]
#[serial]
async fn pilot_requires_exact_schema_and_revokes_sessions_without_redis() {
    let (app, runtime_pool) = restricted_pilot_app().await;
    assert!(storm_api::app::pilot_database_is_ready(&runtime_pool).await);
    assert_eq!(app.get("/ready").await.status(), StatusCode::OK);
    let (version, checksum): (i64, Vec<u8>) = sqlx::query_as(
        "SELECT version,checksum FROM _sqlx_migrations ORDER BY version DESC LIMIT 1",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE _sqlx_migrations SET checksum = $1 WHERE version = $2")
        .bind(vec![0_u8])
        .bind(version)
        .execute(&app.pool)
        .await
        .unwrap();
    assert_eq!(app.get("/health").await.status(), StatusCode::OK);
    assert_eq!(
        app.get("/ready").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    sqlx::query("UPDATE _sqlx_migrations SET checksum = $1 WHERE version = $2")
        .bind(checksum)
        .bind(version)
        .execute(&app.pool)
        .await
        .unwrap();
    assert_eq!(app.get("/ready").await.status(), StatusCode::OK);
    sqlx::query(
        "REVOKE EXECUTE ON FUNCTION public.pilot_lock_manager(uuid) FROM storm_pilot_runtime",
    )
    .execute(&app.pool)
    .await
    .unwrap();
    assert_eq!(
        app.get("/ready").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    apply_runtime_grants(&app).await;
    assert_eq!(app.get("/ready").await.status(), StatusCode::OK);
    let token = app.token().await;
    assert_eq!(
        app.get_auth("/api/v1/users/me", &token).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        app.post_auth("/api/v1/auth/logout", &token).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        app.get_auth("/api/v1/users/me", &token).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        sqlx::query_scalar::<_, i32>(
            "SELECT octet_length(token_fingerprint) FROM pilot_revoked_sessions"
        )
        .fetch_one(&app.pool)
        .await
        .unwrap(),
        32
    );
    // This is the end of a disposable fixture; remove the last migration row to
    // distinguish a clean but behind schema ledger from a checksum mismatch.
    sqlx::query("DELETE FROM _sqlx_migrations WHERE version=$1")
        .bind(version)
        .execute(&app.pool)
        .await
        .unwrap();
    assert_eq!(
        app.get("/ready").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert!(!storm_api::app::pilot_database_is_ready(&runtime_pool).await);
    runtime_pool.close().await;
    assert_eq!(app.get("/health").await.status(), StatusCode::OK);
    assert_eq!(
        app.get("/ready").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[tokio::test]
#[serial]
async fn pilot_sign_in_is_scoped_and_issues_independent_sessions() {
    use serde_json::{Value, json};
    use storm_api::services::auth_service::hash_password;

    let app =
        TestApp::spawn_without_redis(|state| create_app_for_mode(state, DeploymentMode::Pilot))
            .await;
    let password = "test-fixture-password";
    let hash = hash_password(password).unwrap();
    let station: uuid::Uuid = sqlx::query_scalar("INSERT INTO users(id,name,username,password) VALUES(gen_random_uuid(),'Station','pilot-station',$1) RETURNING id")
        .bind(&hash).fetch_one(&app.pool).await.unwrap();
    sqlx::query("INSERT INTO agent_accounts(id,agent_ref,password,station_id,balance) VALUES(gen_random_uuid(),'pilot-operator',$1,$2,250)")
        .bind(&hash).bind(station).execute(&app.pool).await.unwrap();
    let auth = "/api/v1/auth/login";
    let agents = "/api/v1/agents/login";
    let manager = json!({"username":"pilot-station","password":password});
    let operator = json!({"username":"pilot-operator","password":password});
    assert_eq!(
        app.post_json(auth, &manager).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.post_json(agents, &operator).await.status(),
        StatusCode::UNAUTHORIZED
    );
    sqlx::query("INSERT INTO pilot_stations(station_id) VALUES ($1)")
        .bind(station)
        .execute(&app.pool)
        .await
        .unwrap();
    let manager_session = app.post_json(auth, &manager).await;
    assert_eq!(manager_session.status(), StatusCode::OK);
    let manager_session: Value = manager_session.json().await.unwrap();
    assert_eq!(manager_session["role"], "user");
    let (first, second) = tokio::join!(
        app.post_json(agents, &operator),
        app.post_json(agents, &operator)
    );
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(second.status(), StatusCode::OK);
    let first: Value = first.json().await.unwrap();
    let second: Value = second.json().await.unwrap();
    assert_eq!(first.as_object().unwrap().len(), 3);
    assert_eq!(first["role"], "agent");
    assert!(first["id"].as_str().is_some());
    assert!(first.get("agent").is_none());
    let one = first["token"].as_str().unwrap();
    let two = second["token"].as_str().unwrap();
    assert_ne!(one, two);
    assert_eq!(
        app.post_auth("/api/v1/auth/logout", one).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        app.get_auth("/api/v1/users/me", one).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.get_auth("/api/v1/users/me", two).await.status(),
        StatusCode::OK
    );
    sqlx::query("UPDATE pilot_stations SET enabled=false WHERE station_id=$1")
        .bind(station)
        .execute(&app.pool)
        .await
        .unwrap();
    assert_eq!(
        app.post_json(agents, &operator).await.status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
#[serial]
async fn pilot_runtime_records_with_no_update_privileges_on_legacy_or_controls() {
    use serde_json::{Value, json};
    use storm_api::services::auth_service::hash_password;

    let (app, _) = restricted_pilot_app().await;
    let hash = hash_password("test-fixture-password").unwrap();
    let station: uuid::Uuid = sqlx::query_scalar("INSERT INTO users(id,name,username,password) VALUES(gen_random_uuid(),'Station','restricted-station',$1) RETURNING id")
        .bind(&hash).fetch_one(&app.pool).await.unwrap();
    sqlx::query("INSERT INTO agent_accounts(id,agent_ref,password,station_id,balance) VALUES(gen_random_uuid(),'restricted-agent',$1,$2,250)")
        .bind(&hash).bind(station).execute(&app.pool).await.unwrap();
    sqlx::query("INSERT INTO pilot_stations(station_id) VALUES ($1)")
        .bind(station)
        .execute(&app.pool)
        .await
        .unwrap();
    sqlx::raw_sql("INSERT INTO pilot_fuel_products(code) VALUES ('diesel');
        INSERT INTO pilot_fuel_prices(product_code,unit_price_micro_cdf) VALUES ('diesel',2900000000);
        UPDATE pilot_fuel_products SET active_price_id=(SELECT id FROM pilot_fuel_prices WHERE product_code='diesel');
        UPDATE pilot_controls SET writes_paused=false;")
        .execute(&app.pool).await.unwrap();
    assert_eq!(app.get("/ready").await.status(), StatusCode::OK);
    let creds = |username| json!({"username":username,"password":"test-fixture-password"});
    let login = app
        .post_json("/api/v1/auth/login", &creds("restricted-station"))
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let manager: Value = login.json().await.unwrap();
    let login = app
        .post_json("/api/v1/agents/login", &creds("restricted-agent"))
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let agent: Value = login.json().await.unwrap();
    let manager = manager["token"].as_str().unwrap();
    let agent = agent["token"].as_str().unwrap();
    async fn post(app: &TestApp, path: &str, token: &str, body: &Value) -> reqwest::Response {
        app.client
            .post(format!("{}{path}", app.addr))
            .bearer_auth(token)
            .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
            .json(body)
            .send()
            .await
            .unwrap()
    }
    let opened = post(&app, "/api/v1/station-shifts", manager, &json!({})).await;
    assert_eq!(opened.status(), StatusCode::CREATED);
    let opened: Value = opened.json().await.unwrap();
    let quote = app.get_auth("/api/v1/fuel-sales/catalog", agent).await;
    assert_eq!(quote.status(), StatusCode::OK);
    let quote: Value = quote.json().await.unwrap();
    let sale = post(&app, "/api/v1/fuel-sales", agent, &json!({"shift_id":opened["id"], "product_code":"diesel", "quantity_liters":"17.425", "price_version_id":quote[0]["price_version_id"]})).await;
    assert_eq!(sale.status(), StatusCode::CREATED);
    let sale: Value = sale.json().await.unwrap();
    assert_eq!(sale["total_cdf"], "50533");
    let path = format!(
        "/api/v1/station-shifts/{}/close",
        opened["id"].as_str().unwrap()
    );
    assert_eq!(
        post(&app, &path, manager, &json!({})).await.status(),
        StatusCode::OK
    );

    let mut tx = app.pool.begin().await.unwrap();
    sqlx::query("SET LOCAL ROLE storm_pilot_runtime")
        .execute(&mut *tx)
        .await
        .unwrap();
    for statement in [
        "UPDATE agent_accounts SET balance=0",
        "UPDATE pilot_controls SET writes_paused=false",
        "UPDATE pilot_fuel_products SET active_price_id=NULL",
        "UPDATE pilot_stations SET enabled=false",
        "DELETE FROM fuel_sales",
    ] {
        use sqlx::Acquire;
        let mut savepoint = tx.begin().await.unwrap();
        let denied = sqlx::query(statement)
            .execute(&mut *savepoint)
            .await
            .unwrap_err();
        assert_eq!(
            denied.as_database_error().unwrap().code().as_deref(),
            Some("42501")
        );
        savepoint.rollback().await.unwrap();
    }
    let denied = sqlx::query("UPDATE station_shifts SET closed_at=NULL, closed_by=NULL")
        .execute(&mut *tx)
        .await
        .expect_err("the runtime role must never reopen a closed shift");
    assert_eq!(
        denied.as_database_error().unwrap().code().as_deref(),
        Some("55000")
    );
    tx.rollback().await.unwrap();
}

#[tokio::test]
#[serial]
async fn pilot_ready_rejects_schema_owner_credentials() {
    let app =
        TestApp::spawn_without_redis(|state| create_app_for_mode(state, DeploymentMode::Pilot))
            .await;
    assert_eq!(app.get("/health").await.status(), StatusCode::OK);
    assert_eq!(
        app.get("/ready").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[tokio::test]
#[serial]
async fn pilot_login_with_unrepresentable_token_expiry_returns_a_typed_server_error() {
    use serde_json::{Value, json};
    use storm_api::{services::auth_service::hash_password, state::app_state::AuthConfig};
    let app = TestApp::spawn_without_redis(|mut state| {
        state.auth_config = std::sync::Arc::new(AuthConfig {
            jwt_secret: state.auth_config.jwt_secret.clone(),
            jwt_expiry_hours: i64::MAX,
        });
        create_app_for_mode(state, DeploymentMode::Pilot)
    })
    .await;
    let password = "fixture-login-password";
    let hash = hash_password(password).unwrap();
    sqlx::query("WITH station AS (INSERT INTO users(id,name,username,password) VALUES(gen_random_uuid(),'Session fixture','overflow-expiry',$1) RETURNING id) INSERT INTO pilot_stations(station_id) SELECT id FROM station")
        .bind(hash).execute(&app.pool).await.unwrap();
    let response = app
        .post_json(
            "/api/v1/auth/login",
            &json!({"username":"overflow-expiry","password":password}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({"code":"PILOT_SESSION_UNAVAILABLE"})
    );
}
