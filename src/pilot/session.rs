//! PostgreSQL-backed JWT revocation for the fuel pilot. Redis is not required.

use axum::{
    Extension, Json,
    extract::{Request, State},
    http::{StatusCode, header},
    middleware::Next,
    response::Response,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

use super::{Result, problem};
use crate::{
    models::user::CurrentUser,
    services::auth_service,
    state::app_state::{AppState, AuthConfig},
};

#[derive(Clone)]
pub(crate) struct Session {
    fingerprint: [u8; 32],
    expires_at: DateTime<Utc>,
}

pub(crate) async fn authenticate(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response> {
    let unauthorized = || problem(StatusCode::UNAUTHORIZED, "INVALID_SESSION");
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .ok_or_else(unauthorized)?;
    let claims =
        auth_service::verify_token(&state.auth_config, token).map_err(|_| unauthorized())?;
    let expires_at = DateTime::from_timestamp(claims.exp, 0)
        .filter(|expiry| *expiry > Utc::now())
        .ok_or_else(unauthorized)?;
    let fingerprint: [u8; 32] = Sha256::digest(token.as_bytes()).into();
    let blocked = sqlx::query_scalar::<_,bool>("SELECT EXISTS (SELECT 1 FROM pilot_revoked_sessions WHERE token_fingerprint=$1 AND expires_at > now())")
        .bind(fingerprint.as_slice()).fetch_one(&state.pool).await?;
    if blocked {
        return Err(unauthorized());
    }
    request.extensions_mut().insert(Session {
        fingerprint,
        expires_at,
    });
    request.extensions_mut().insert(CurrentUser {
        id: claims.sub,
        role: claims.role,
    });
    Ok(next.run(request).await)
}

pub(super) async fn logout(
    State(pool): State<PgPool>,
    Extension(session): Extension<Session>,
) -> Result<StatusCode> {
    sqlx::query("INSERT INTO pilot_revoked_sessions (token_fingerprint,expires_at) VALUES($1,$2) ON CONFLICT DO NOTHING")
        .bind(session.fingerprint.as_slice()).bind(session.expires_at).execute(&pool).await?;
    Ok(StatusCode::OK)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Credentials {
    username: String,
    password: String,
}

#[derive(Serialize)]
pub(crate) struct LoginSession {
    id: Uuid,
    role: &'static str,
    token: String,
}

pub(crate) async fn manager_login(
    State(pool): State<PgPool>,
    State(config): State<Arc<AuthConfig>>,
    Json(input): Json<Credentials>,
) -> Result<Json<LoginSession>> {
    let account = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT u.id, u.password FROM users u JOIN pilot_stations p ON p.station_id=u.id
         WHERE u.username=$1 AND u.role='user' AND p.enabled",
    )
    .bind(input.username)
    .fetch_optional(&pool)
    .await?;
    issue_session(&config, account, input.password, "user").await
}

pub(crate) async fn operator_login(
    State(pool): State<PgPool>,
    State(config): State<Arc<AuthConfig>>,
    Json(input): Json<Credentials>,
) -> Result<Json<LoginSession>> {
    let account = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT a.id, a.password FROM agent_accounts a JOIN pilot_stations p ON p.station_id=a.station_id
         JOIN users u ON u.id=p.station_id
         WHERE a.agent_ref=$1 AND a.password IS NOT NULL AND p.enabled AND u.role='user'",
    ).bind(input.username).fetch_optional(&pool).await?;
    issue_session(&config, account, input.password, "agent").await
}

async fn issue_session(
    config: &AuthConfig,
    account: Option<(Uuid, String)>,
    password: String,
    role: &'static str,
) -> Result<Json<LoginSession>> {
    let (id, hash) = account.ok_or_else(invalid_credentials)?;
    let verification =
        tokio::task::spawn_blocking(move || auth_service::verify_password(&password, &hash));
    require_verified_password(verification.await)?;
    let token = auth_service::create_pilot_token(config, &id.to_string(), role)
        .map_err(|_| session_unavailable())?;
    Ok(Json(LoginSession { id, role, token }))
}

fn invalid_credentials() -> super::PilotError {
    problem(StatusCode::UNAUTHORIZED, "INVALID_CREDENTIALS")
}

fn session_unavailable() -> super::PilotError {
    problem(
        StatusCode::INTERNAL_SERVER_ERROR,
        "PILOT_SESSION_UNAVAILABLE",
    )
}

fn require_verified_password(
    verification: std::result::Result<bool, tokio::task::JoinError>,
) -> Result<()> {
    match verification {
        Ok(true) => Ok(()),
        Ok(false) => Err(invalid_credentials()),
        Err(_) => Err(session_unavailable()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pilot_does_not_issue_a_session_when_the_password_worker_is_cancelled() {
        let task = tokio::spawn(std::future::pending::<bool>());
        task.abort();
        let result = require_verified_password(task.await);
        assert!(matches!(
            result,
            Err(super::super::PilotError::Problem(
                StatusCode::INTERNAL_SERVER_ERROR,
                "PILOT_SESSION_UNAVAILABLE"
            ))
        ));
    }

    #[tokio::test]
    async fn pilot_rejects_invalid_credentials_and_reports_an_unusable_signer() {
        let correct = "fixture-password";
        let hash = auth_service::hash_password(correct).unwrap();
        let config = AuthConfig {
            jwt_secret: "test-pilot-session-signing-fixture".into(),
            jwt_expiry_hours: i64::MAX,
        };
        assert!(matches!(
            issue_session(
                &config,
                Some((Uuid::nil(), hash.clone())),
                "not-correct".into(),
                "agent"
            )
            .await,
            Err(super::super::PilotError::Problem(
                StatusCode::UNAUTHORIZED,
                "INVALID_CREDENTIALS"
            ))
        ));
        assert!(matches!(
            issue_session(&config, Some((Uuid::nil(), hash)), correct.into(), "agent").await,
            Err(super::super::PilotError::Problem(
                StatusCode::INTERNAL_SERVER_ERROR,
                "PILOT_SESSION_UNAVAILABLE"
            ))
        ));
    }
}
