use sqlx::PgPool;
use storm_api::{models, services::user_service, state::app_state::AuthConfig};
use uuid::Uuid;

/// Register a user with a unique username and return the JWT token.
pub async fn register_and_login(pool: &PgPool, config: &AuthConfig) -> String {
    let unique = &Uuid::new_v4().to_string()[..8];
    let username = format!("test.user-{unique}");

    user_service::register(
        pool,
        &models::user::RegisterRequest {
            name: "Test User".into(),
            email: Some(format!("{username}@example.com")),
            username: username.clone(),
            password: "password123".into(),
        },
    )
    .await
    .unwrap();

    user_service::authenticate(pool, config, &username, "password123")
        .await
        .unwrap()
        .token
}

/// Seed a system account for route authorization tests and issue its login-role token.
pub async fn system_actor(pool: &PgPool, role: &str) -> (Uuid, String) {
    let id = Uuid::new_v4();
    let username = format!("actor-{id}");
    sqlx::query(
        "INSERT INTO users (id, name, username, password, role) VALUES ($1, $2, $2, $3, $4)",
    )
    .bind(id)
    .bind(username)
    .bind(storm_api::services::auth_service::hash_password("fixture account password").unwrap())
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
    let token = storm_api::services::auth_service::create_token(
        &crate::common::test_config(),
        &id.to_string(),
        if role == "user" { "user" } else { "admin" },
    )
    .unwrap();
    (id, token)
}
