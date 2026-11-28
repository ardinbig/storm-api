use sqlx::PgPool;
use storm_api::services::user_service;
use uuid::Uuid;

#[sqlx::test]
async fn user_login_fails_closed_when_token_expiry_is_out_of_range(pool: PgPool) {
    use storm_api::{errors::AppError, models::user::RegisterRequest};

    let fixture_password = format!("fixture-{}", Uuid::new_v4());

    user_service::register(
        &pool,
        &RegisterRequest {
            name: "Fixture User".into(),
            email: None,
            username: "fixture-expiry".into(),
            password: fixture_password.clone(),
        },
    )
        .await
        .unwrap();
    let mut config = crate::common::test_config();
    config.jwt_expiry_hours = i64::MAX;

    let result =
        user_service::authenticate(&pool, &config, "fixture-expiry", &fixture_password).await;

    assert!(matches!(result, Err(AppError::Internal)));
}

fn set_default_admin_password() {
    let admin_password = format!("TestAdminPass-{}", Uuid::new_v4());
    unsafe {
        std::env::set_var("SUPER_ADMIN_PASSWORD", admin_password);
    }
}

// The database trigger installed by 003_protect_suadmin.sql must reject any
// attempt to DELETE the suadmin row.
#[sqlx::test]
#[serial_test::serial]
async fn suadmin_cannot_be_deleted_from_users_table(pool: PgPool) {
    set_default_admin_password();
    user_service::seed_super_admin(&pool).await.unwrap();

    let result = sqlx::query("DELETE FROM users WHERE username = 'suadmin'")
        .execute(&pool)
        .await;

    assert!(
        result.is_err(),
        "DELETE suadmin should be rejected by the trigger"
    );
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("suadmin account is protected"),
        "unexpected error message: {err}"
    );

    // The row must still be present.
    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users WHERE username = 'suadmin'")
        .fetch_one(&pool)
        .await
        .unwrap();

    assert_eq!(count.0, 1);
}

#[sqlx::test]
#[serial_test::serial]
async fn seed_super_admin_creates_suadmin_user_on_empty_db(pool: PgPool) {
    set_default_admin_password();
    user_service::seed_super_admin(&pool).await.unwrap();

    let row: (String, String, Option<String>) =
        sqlx::query_as("SELECT username, name, email FROM users WHERE username = 'suadmin'")
            .fetch_one(&pool)
            .await
            .unwrap();

    assert_eq!(row.0, "suadmin");
    assert_eq!(row.1, "Super Administrator");
    assert_eq!(row.2.as_deref(), Some("info@ardinbig.com"));
}

#[sqlx::test]
#[serial_test::serial]
async fn seed_super_admin_is_idempotent_when_called_twice(pool: PgPool) {
    set_default_admin_password();
    user_service::seed_super_admin(&pool).await.unwrap();
    user_service::seed_super_admin(&pool).await.unwrap();

    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users WHERE username = 'suadmin'")
        .fetch_one(&pool)
        .await
        .unwrap();

    assert_eq!(count.0, 1);
}

// The upsert re-hashes with a fresh salt on every call, so the stored hash
// bytes change — but there must still be exactly one suadmin row.
#[sqlx::test]
#[serial_test::serial]
async fn seed_super_admin_upsert_keeps_exactly_one_row(pool: PgPool) {
    set_default_admin_password();
    user_service::seed_super_admin(&pool).await.unwrap();
    user_service::seed_super_admin(&pool).await.unwrap();

    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users WHERE username = 'suadmin'")
        .fetch_one(&pool)
        .await
        .unwrap();

    assert_eq!(count.0, 1);
}

// Changing SUPER_ADMIN_PASSWORD and re-seeding must let the new password work.
#[sqlx::test]
#[serial_test::serial]
async fn seed_super_admin_picks_up_new_password_after_env_change(pool: PgPool) {
    unsafe {
        std::env::set_var("SUPER_ADMIN_PASSWORD", "OldPassword1");
    }
    user_service::seed_super_admin(&pool).await.unwrap();

    unsafe {
        std::env::set_var("SUPER_ADMIN_PASSWORD", "NewPassword2");
    }
    user_service::seed_super_admin(&pool).await.unwrap();
    unsafe {
        std::env::remove_var("SUPER_ADMIN_PASSWORD");
    }

    let config = storm_api::state::app_state::AuthConfig {
        jwt_secret: "test-secret".into(),
        jwt_expiry_hours: 24,
    };

    assert!(
        user_service::authenticate(&pool, &config, "suadmin", "NewPassword2")
            .await
            .is_ok()
    );

    assert!(
        user_service::authenticate(&pool, &config, "suadmin", "OldPassword1")
            .await
            .is_err()
    );
}

#[sqlx::test]
#[serial_test::serial]
async fn seed_super_admin_password_authenticates_with_env_value(pool: PgPool) {
    unsafe {
        std::env::set_var("SUPER_ADMIN_PASSWORD", "MyEnvP@ssw0rd");
    }
    user_service::seed_super_admin(&pool).await.unwrap();
    unsafe {
        std::env::remove_var("SUPER_ADMIN_PASSWORD");
    }

    let config = storm_api::state::app_state::AuthConfig {
        jwt_secret: "test-secret".into(),
        jwt_expiry_hours: 24,
    };

    let result = user_service::authenticate(&pool, &config, "suadmin", "MyEnvP@ssw0rd").await;
    assert!(result.is_ok());
}

#[sqlx::test]
#[serial_test::serial]
async fn seed_super_admin_password_wrong_password_is_rejected(pool: PgPool) {
    unsafe {
        std::env::set_var("SUPER_ADMIN_PASSWORD", "CorrectHorseBatteryStaple");
    }
    user_service::seed_super_admin(&pool).await.unwrap();
    unsafe {
        std::env::remove_var("SUPER_ADMIN_PASSWORD");
    }

    let config = storm_api::state::app_state::AuthConfig {
        jwt_secret: "test-secret".into(),
        jwt_expiry_hours: 24,
    };

    let result = user_service::authenticate(&pool, &config, "suadmin", "wrong-password").await;
    assert!(result.is_err());
}

// When the env var is absent the seed must fail.
#[sqlx::test]
#[serial_test::serial]
async fn seed_super_admin_fails_when_env_absent(pool: PgPool) {
    unsafe {
        std::env::remove_var("SUPER_ADMIN_PASSWORD");
    }

    let result = user_service::seed_super_admin(&pool).await;
    assert!(result.is_err());
}

#[sqlx::test]
#[serial_test::serial]
async fn seed_super_admin_issued_token_carries_admin_role(pool: PgPool) {
    unsafe {
        std::env::set_var("SUPER_ADMIN_PASSWORD", "RoleCheckPass1");
    }
    user_service::seed_super_admin(&pool).await.unwrap();
    unsafe {
        std::env::remove_var("SUPER_ADMIN_PASSWORD");
    }

    let config = storm_api::state::app_state::AuthConfig {
        jwt_secret: "role-check-secret".into(),
        jwt_expiry_hours: 24,
    };

    let auth = user_service::authenticate(&pool, &config, "suadmin", "RoleCheckPass1")
        .await
        .unwrap();

    let claims = storm_api::services::auth_service::verify_token(&config, &auth.token).unwrap();

    assert_eq!(claims.role, "admin");
}

#[sqlx::test]
#[serial_test::serial]
async fn regular_system_user_issued_token_still_carries_user_role(pool: PgPool) {
    user_service::register(
        &pool,
        &storm_api::models::user::RegisterRequest {
            name: "Alice".into(),
            email: Some("alice@example.com".into()),
            username: "alice".into(),
            password: "alice.pass".into(),
        },
    )
        .await
        .unwrap();

    let config = storm_api::state::app_state::AuthConfig {
        jwt_secret: "role-check-secret".into(),
        jwt_expiry_hours: 24,
    };

    let auth = user_service::authenticate(&pool, &config, "alice", "alice.pass")
        .await
        .unwrap();

    let claims = storm_api::services::auth_service::verify_token(&config, &auth.token).unwrap();

    assert_eq!(claims.role, "user");
}

#[sqlx::test]
#[serial_test::serial]
async fn seed_super_admin_does_not_affect_other_users(pool: PgPool) {
    user_service::register(
        &pool,
        &storm_api::models::user::RegisterRequest {
            name: "Alice".into(),
            email: None,
            username: "alice".into(),
            password: "alice.pass".into(),
        },
    )
        .await
        .unwrap();

    set_default_admin_password();
    user_service::seed_super_admin(&pool).await.unwrap();

    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();

    assert_eq!(count.0, 2);
}

#[sqlx::test]
async fn persisted_admin_role_is_used_for_login(pool: PgPool) {
    let input = storm_api::models::user::RegisterRequest {
        name: "Delegated administrator".into(),
        email: None,
        username: "delegated".into(),
        password: "fixture-pass-681".into(),
    };
    let user = user_service::register(&pool, &input).await.unwrap();
    let role: String = sqlx::query_scalar("SELECT role FROM users WHERE id = $1")
        .bind(user.id)
        .fetch_one(&pool)
        .await
        .expect("stored role exists after migration");
    assert_eq!(role, "user");
    sqlx::query("UPDATE users SET role = 'admin' WHERE id = $1")
        .bind(user.id)
        .execute(&pool)
        .await
        .unwrap();
    let cfg = crate::common::test_config();
    let auth = user_service::authenticate(&pool, &cfg, &input.username, &input.password)
        .await
        .unwrap();
    let claims = storm_api::services::auth_service::verify_token(&cfg, &auth.token).unwrap();
    assert_eq!(claims.role, "admin");
    let forbidden_root = sqlx::query("UPDATE users SET role = 'superadmin' WHERE id = $1")
        .bind(user.id)
        .execute(&pool)
        .await;
    assert!(forbidden_root.is_err());
}

#[sqlx::test(migrations = false)]
async fn system_roles_migration_preserves_existing_credentials(pool: PgPool) {
    for migration in [
        include_str!("../../migrations/001_init.sql"),
        include_str!("../../migrations/002_agent_station_link.sql"),
        include_str!("../../migrations/003_protect_suadmin.sql"),
        include_str!("../../migrations/004_house_account.sql"),
    ] {
        sqlx::raw_sql(migration).execute(&pool).await.unwrap();
    }
    let root = Uuid::new_v4();
    let user = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO users (id, name, username, password) VALUES
         ($1, 'Previous Administrator', 'suadmin', 'old-root-hash'),
         ($2, 'Previous Station User', 'existing', 'old-user-hash')",
    )
        .bind(root)
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../../migrations/005_system_user_roles.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let rows: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT id, role, password FROM users WHERE id IN ($1, $2) ORDER BY username",
    )
        .bind(root)
        .bind(user)
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(
        rows,
        [
            (user, "user".into(), "old-user-hash".into()),
            (root, "superadmin".into(), "old-root-hash".into()),
        ]
    );
}
