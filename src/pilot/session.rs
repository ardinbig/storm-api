//! PostgreSQL-backed JWT revocation for the fuel pilot. Redis is not required.

use axum::{
    Extension,
    extract::{Request, State},
    http::{StatusCode, header},
    middleware::Next,
    response::Response,
};
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use super::{Result, problem};
use crate::{models::user::CurrentUser, services::auth_service, state::app_state::AppState};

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
