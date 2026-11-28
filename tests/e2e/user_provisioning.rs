use crate::common::{TestApp, test_config};
use reqwest::{Response, StatusCode};
use serde_json::{Value, json};
use storm_api::services::{auth_service, user_service};
use uuid::Uuid;

const FIXTURE_PASSWORD: &str = "Fixture provision password 70";

async fn privileged_token(app: &TestApp, username: &str, role: &str) -> String {
    sqlx::query("INSERT INTO users (id,name,username,password,role) VALUES ($1,$2,$2,$3,$4)")
        .bind(Uuid::new_v4())
        .bind(username)
        .bind(auth_service::hash_password(FIXTURE_PASSWORD).unwrap())
        .bind(role)
        .execute(&app.pool)
        .await
        .unwrap();
    login(app, username, FIXTURE_PASSWORD).await
}

async fn login(app: &TestApp, username: &str, password: &str) -> String {
    app.post_json(
        "/api/v1/auth/login",
        &json!({"username": username, "password": password}),
    )
        .await
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["token"]
        .as_str()
        .unwrap()
        .into()
}

fn payload(username: &str, role: &str) -> Value {
    json!({"name":"Provisioning Fixture", "username":username, "password":FIXTURE_PASSWORD, "role":role})
}

async fn provision(app: &TestApp, token: &str, key: Option<&str>, body: &Value) -> Response {
    let mut req = app
        .client
        .post(format!("{}/api/v1/users", app.addr))
        .bearer_auth(token)
        .json(body);
    if let Some(key) = key {
        req = req.header("X-Idempotency-Key", key);
    }
    req.send().await.unwrap()
}

#[tokio::test]
#[serial_test::serial]
async fn roles_control_provisioning_and_logins() {
    let app = TestApp::spawn().await;
    let root = privileged_token(&app, "suadmin", "superadmin").await;
    let admin = privileged_token(&app, "fixture-admin", "admin").await;
    let user = app.token().await;
    let agent =
        auth_service::create_token(&test_config(), &Uuid::new_v4().to_string(), "agent").unwrap();
    let standard = payload("new-station", "user");
    assert_eq!(
        app.post_json("/api/v1/users", &standard).await.status(),
        StatusCode::UNAUTHORIZED
    );
    for actor in [&user, &agent] {
        assert_eq!(
            provision(&app, actor, Some("denied"), &standard)
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    let admin_payload = payload("new-admin", "admin");
    assert_eq!(
        provision(&app, &admin, Some("admin-not-allowed"), &admin_payload)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        provision(
            &app,
            &root,
            Some("no-root"),
            &payload("root2", "superadmin")
        )
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        provision(&app, &root, Some("reserved"), &payload(" SuAdmin ", "user"))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        provision(
            &app,
            &root,
            Some("root-can-create-user"),
            &payload("root-created-user", "user")
        )
            .await
            .status(),
        StatusCode::CREATED
    );
    for (token, body, expected) in [
        (&admin, &standard, "user"),
        (&root, &admin_payload, "admin"),
    ] {
        let response = provision(&app, token, Some("same-key-different-actor"), body).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let user: Value = response.json().await.unwrap();
        assert_eq!(user["username"], body["username"]);
        assert_eq!(user["role"], expected);
        assert!(!user.as_object().unwrap().contains_key("password"));
        assert!(!user.as_object().unwrap().contains_key("token"));
        let token = login(&app, user["username"].as_str().unwrap(), FIXTURE_PASSWORD).await;
        assert_eq!(
            auth_service::verify_token(&test_config(), &token)
                .unwrap()
                .role,
            expected
        );
    }
}

#[tokio::test]
#[serial_test::serial]
async fn concurrent_retry_replays_the_same_row_and_rechecks_authority() {
    let app = TestApp::spawn().await;
    let token = privileged_token(&app, "fixture-admin", "admin").await;
    let body = payload("replay-station", "user");
    let (first, second) = tokio::join!(
        provision(&app, &token, Some("once"), &body),
        provision(&app, &token, Some("once"), &body),
    );
    assert_eq!(first.status(), StatusCode::CREATED);
    assert_eq!(second.status(), StatusCode::CREATED);
    let original = first.json::<Value>().await.unwrap();
    assert_eq!(original, second.json::<Value>().await.unwrap());
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM users WHERE username = 'replay-station'")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(count, 1);
    for field in ["name", "username", "email", "password"] {
        let mut changed = body.clone();
        changed[field] = json!(if field == "email" {
            "changed@example.com"
        } else {
            "changed value"
        });
        assert_eq!(
            provision(&app, &token, Some("once"), &changed)
                .await
                .status(),
            StatusCode::CONFLICT,
            "different {field}"
        );
    }
    assert_eq!(
        provision(&app, &token, Some("another-key"), &body)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE users SET role = 'user' WHERE username = 'fixture-admin'")
        .execute(&app.pool)
        .await
        .unwrap();
    assert_eq!(
        provision(&app, &token, Some("once"), &body).await.status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
#[serial_test::serial]
async fn provisioning_validates_keys_and_normalizes_public_fields() {
    let app = TestApp::spawn().await;
    let token = privileged_token(&app, "suadmin", "superadmin").await;
    let body = payload("validation-user", "user");
    let oversized = "x".repeat(129);
    for key in [None, Some("a,b"), Some(oversized.as_str())] {
        assert_eq!(
            provision(&app, &token, key, &body).await.status(),
            StatusCode::BAD_REQUEST
        );
    }
    for (field, value) in [
        ("name", json!("  ")),
        ("name", json!("nul\0field")),
        ("name", json!("x".repeat(256))),
        ("username", json!("  ")),
        ("username", json!("x".repeat(256))),
        ("password", json!("short")),
        ("password", json!("        ")),
        ("password", json!("x".repeat(129))),
        ("email", json!("not mail")),
        ("email", json!("x".repeat(256))),
    ] {
        let mut invalid = body.clone();
        invalid[field] = value;
        assert_eq!(
            provision(&app, &token, Some("valid-key"), &invalid)
                .await
                .status(),
            StatusCode::BAD_REQUEST,
            "invalid {field}"
        );
    }
    let mut padded = body.clone();
    padded["username"] = json!(" validation-user ");
    padded["email"] = json!(" valid@example.com ");
    padded["name"] = json!(" Provisioning Fixture ");
    padded["password"] = json!("  Intentional whitespace  ");
    let response = provision(&app, &token, Some("valid-key"), &padded).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let payload: Value = response.json().await.unwrap();
    assert_eq!(payload["username"], "validation-user");
    assert_eq!(payload["name"], "Provisioning Fixture");
    assert_eq!(payload["email"], "valid@example.com");
    assert!(
        user_service::authenticate(
            &app.pool,
            &test_config(),
            "validation-user",
            "  Intentional whitespace  "
        )
            .await
            .is_ok()
    );
}
