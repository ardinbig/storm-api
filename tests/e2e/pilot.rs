use crate::common::TestApp;
use serde_json::json;
use serial_test::serial;

fn build_pilot(state: storm_api::state::app_state::AppState) -> axum::Router {
    storm_api::app::create_app_for_mode(state, storm_api::app::DeploymentMode::Pilot)
}

#[tokio::test]
#[serial]
async fn pilot_mounts_only_the_bootstrap_allowlist() {
    let app = TestApp::spawn_without_redis(build_pilot).await;
    let token = app.token().await;
    assert_eq!(app.get("/health").await.status(), 200);
    assert_eq!(app.get_auth("/api/v1/users/me", &token).await.status(), 200);
    assert_eq!(app.get("/api/v1/users/me").await.status(), 401);
    for route in [
        "/api/v1/transactions/withdrawal",
        "/api/v1/consumptions",
        "/api/v1/commissions",
        "/api/v1/commission-tiers",
        "/api/v1/users",
        "/api/v1/cards",
        "/api/v1/customers",
        "/api/v1/prices",
    ] {
        assert_eq!(
            app.post_json_auth(route, &json!({}), &token).await.status(),
            404,
            "{route}"
        );
    }
    for route in [
        "/metrics",
        "/api/v1/activity",
        "/api-doc/openapi.json",
        "/api/v1/docs/",
    ] {
        assert_eq!(app.get_auth(route, &token).await.status(), 404, "{route}");
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM consumptions")
            .fetch_one(&app.pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM transactions")
            .fetch_one(&app.pool)
            .await
            .unwrap(),
        0
    );
}

#[test]
fn invalid_runtime_mode_refuses_to_start_before_database_access() {
    let dry = std::process::Command::new(env!("CARGO_BIN_EXE_storm-api"))
        .env_clear()
        .env("STORM_API_MODE", "pilto")
        .env("DATABASE_URL", "postgres://fixture@127.0.0.1:1/fixture")
        .output()
        .unwrap();
    assert!(!dry.status.success());
    assert!(
        String::from_utf8_lossy(&dry.stderr).contains("STORM_API_MODE must be legacy or pilot")
    );
}

#[test]
fn pilot_requires_its_own_configuration() {
    for (key, expected) in [
        (None, "pilot mode requires a dedicated JWT_SECRET"),
        (
            Some("too-short"),
            "pilot mode requires a dedicated JWT_SECRET",
        ),
        (
            Some("0123456789abcdef0123456789abcdef"),
            "pilot mode requires an explicit DATABASE_URL",
        ),
    ] {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_storm-api"));
        cmd.env_clear().env("STORM_API_MODE", "pilot");
        if let Some(value) = key {
            cmd.env("JWT_SECRET", value);
        }
        let result = cmd.output().unwrap();
        assert!(!result.status.success());
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains(expected), "{stderr}");
    }
}

#[tokio::test]
#[serial]
async fn pilot_browser_preflight_allows_the_operation_header() {
    let app = TestApp::spawn_without_redis(build_pilot).await;
    let res = app
        .client
        .request(
            reqwest::Method::OPTIONS,
            format!("{}/api/v1/fuel-sales", app.addr),
        )
        .header("Origin", "https://pilot-client.example")
        .header("Access-Control-Request-Method", "POST")
        .header(
            "Access-Control-Request-Headers",
            "authorization,content-type,idempotency-key",
        )
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let allowed = res.headers()["access-control-allow-headers"]
        .to_str()
        .unwrap();
    assert!(
        allowed
            .split(',')
            .any(|header| header.trim().eq_ignore_ascii_case("Idempotency-Key")),
        "pilot browser cannot use the documented operation header: {allowed}"
    );
}
