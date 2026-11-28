//! Current-user identity and protected account provisioning.
use axum::{
    Json,
    extract::{Extension, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
};
use sqlx::PgPool;

use crate::{
    errors::{AppError, ErrorResponse},
    middleware::idempotency::parse_idempotency_key,
    models::user::{CurrentUser, MeResponse, ProvisionUserRequest, ProvisionedUser},
    services::user_provisioning,
};

/// `GET /api/v1/users/me`
///
/// Returns the identity of the currently authenticated user (extracted
/// from the JWT by the auth middleware).
#[utoipa::path(
    get,
    path = "/api/v1/users/me",
    tag = "Users",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "Current user identity", body = MeResponse),
        (status = 401, description = "Unauthorized"),
    ),
)]
pub async fn me(Extension(user): Extension<CurrentUser>) -> Json<MeResponse> {
    Json(MeResponse {
        id: user.id,
        role: user.role,
    })
}

/// `POST /api/v1/users`
///
/// Admins create ordinary system users. Only the seeded superadmin can also
/// create admins. Reuse the key on an identical retry to receive the same
/// account receipt; changed intent under the same key returns a conflict.
///
/// # Errors
/// Invalid inputs or keys return `400`; insufficient privilege returns `403`.
/// Reusing a username or key for a different submission returns `409`.
/// Unexpected persistence failures return `500`.
#[utoipa::path(
    post,
    path = "/api/v1/users",
    tag = "Users",
    security(("bearer" = [])),
    params(("X-Idempotency-Key" = String, Header, description = "Required caller-scoped key (1–128 bytes). Reuse only for the same creation intent.")),
    request_body = ProvisionUserRequest,
    responses(
        (status = 201, description = "Account created or original receipt replayed", body = ProvisionedUser),
        (status = 400, description = "Invalid input or idempotency key", body = ErrorResponse),
        (status = 401, description = "Missing, invalid, expired or revoked bearer token"),
        (status = 403, description = "Caller may not grant the requested role", body = ErrorResponse),
        (status = 409, description = "Username already used or key reused with different intent", body = ErrorResponse),
        (status = 500, description = "Provisioning failed", body = ErrorResponse),
    ),
)]
pub async fn provision(
    State(pool): State<PgPool>,
    Extension(caller): Extension<CurrentUser>,
    headers: HeaderMap,
    body: Result<Json<ProvisionUserRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<ProvisionedUser>), AppError> {
    if caller.role != "admin" {
        return Err(AppError::Forbidden);
    }
    let key = parse_idempotency_key(&headers)?
        .filter(|key| key.len() <= 128)
        .ok_or_else(|| AppError::BadRequest("A valid X-Idempotency-Key is required".into()))?;
    let Json(input) =
        body.map_err(|_| AppError::BadRequest("Invalid user creation request".into()))?;
    let result = user_provisioning::create(&pool, caller, &key, input).await?;
    Ok((StatusCode::CREATED, Json(result)))
}
