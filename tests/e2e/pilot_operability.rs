use crate::common::TestApp;
use reqwest::StatusCode;
use serial_test::serial;
use storm_api::app::{DeploymentMode, create_app_for_mode};

#[tokio::test]
#[serial]
async fn pilot_requires_exact_schema_and_revokes_sessions_without_redis() {
    let app = TestApp::spawn_with(|mut state| {
        state.redis = None;
        create_app_for_mode(state, DeploymentMode::Pilot)
    })
    .await;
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
    app.pool.close().await;
    assert_eq!(app.get("/health").await.status(), StatusCode::OK);
    assert_eq!(
        app.get("/ready").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}
