//! Agent account handlers: CRUD, login, history, customer
//! registration, and password update.

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

use crate::{
    errors::{AppError, ErrorResponse},
    models::agent::{
        AgentAuthResponse, AgentDirectory, AgentHistoryRow, AgentInfo, AgentLoginRequest,
        AgentReadScope, AgentRegisterCustomerRequest, CreateAgentRequest,
        UpdateAgentPasswordRequest, UpdateAgentRequest,
    },
    services::agent_service,
    state::app_state::{AuthConfig, RedisPool},
};

/// `GET /api/v1/agents`
///
/// Lists all agents for admins and only the caller's agents for a station.
#[utoipa::path(
    get,
    path = "/api/v1/agents",
    tag = "Agents",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "List of agents", body = Vec<AgentInfo>),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Active administrative or station account required", body = ErrorResponse),
    ),
)]
pub async fn list_agents(
    State(pool): State<PgPool>,
    Extension(scope): Extension<AgentDirectory>,
) -> Result<Json<Vec<AgentInfo>>, AppError> {
    let agents = agent_service::list_for(&pool, scope).await?;
    Ok(Json(agents))
}

/// `GET /api/v1/agents/{id}`
///
/// Retrieves a visible agent by UUID. Stations may only see their own agents; agents may read themselves.
#[utoipa::path(
    get,
    path = "/api/v1/agents/{id}",
    tag = "Agents",
    security(("bearer" = [])),
    params(
        ("id" = Uuid, Path, description = "Agent UUID"),
    ),
    responses(
        (status = 200, description = "Agent found", body = AgentInfo),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Inactive system account or role no longer matches", body = ErrorResponse),
        (status = 404, description = "Agent not found or not visible to the caller", body = ErrorResponse),
    ),
)]
pub async fn get_agent(
    State(pool): State<PgPool>,
    Path(id): Path<Uuid>,
    Extension(scope): Extension<AgentReadScope>,
) -> Result<Json<AgentInfo>, AppError> {
    let agent = agent_service::get_visible_by_id(&pool, id, scope).await?;
    Ok(Json(agent))
}

/// `POST /api/v1/agents`
///
/// Creates an agent account and returns `201 Created`.
///
/// Station callers always create agents for their own station; `station_id`
/// is only honored for admins. Reuse an idempotency key only for the same request.
#[utoipa::path(
    post,
    path = "/api/v1/agents",
    tag = "Agents",
    security(("bearer" = [])),
    request_body = CreateAgentRequest,
    params(("X-Idempotency-Key" = Option<String>, Header, description = "Optional Redis replay key. Reuse only for the same request.")),
    responses(
        (status = 201, description = "Agent created", body = AgentInfo),
        (status = 400, description = "Invalid replay key", body = ErrorResponse),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Active administrative or station account required", body = ErrorResponse),
        (status = 409, description = "Agent ref already exists or request is processing", body = ErrorResponse),
        (status = 500, description = "Database or replay storage unavailable", body = ErrorResponse),
    ),
)]
pub async fn create_agent(
    State(pool): State<PgPool>,
    Extension(scope): Extension<AgentDirectory>,
    Json(input): Json<CreateAgentRequest>,
) -> Result<(StatusCode, Json<AgentInfo>), AppError> {
    let agent = agent_service::create_for(&pool, &input, scope).await?;
    Ok((StatusCode::CREATED, Json(agent)))
}

/// `PATCH /api/v1/agents/{id}`
///
/// Partially updates an agent account (admin only).
#[utoipa::path(
    patch,
    path = "/api/v1/agents/{id}",
    tag = "Agents",
    security(("bearer" = [])),
    params(
        ("id" = Uuid, Path, description = "Agent UUID"),
    ),
    request_body = UpdateAgentRequest,
    responses(
        (status = 200, description = "Agent updated", body = AgentInfo),
        (status = 403, description = "Active administrator required", body = ErrorResponse),
        (status = 404, description = "Agent not found", body = ErrorResponse),
    ),
)]
pub async fn update_agent(
    State(pool): State<PgPool>,
    Path(id): Path<Uuid>,
    Json(input): Json<UpdateAgentRequest>,
) -> Result<Json<AgentInfo>, AppError> {
    let agent = agent_service::update(&pool, id, &input).await?;
    Ok(Json(agent))
}

/// `DELETE /api/v1/agents/{id}`
///
/// Deletes an agent account (admin only). Returns `204 No Content`.
#[utoipa::path(
    delete,
    path = "/api/v1/agents/{id}",
    tag = "Agents",
    security(("bearer" = [])),
    params(
        ("id" = Uuid, Path, description = "Agent UUID"),
    ),
    responses(
        (status = 204, description = "Agent deleted"),
        (status = 403, description = "Active administrator required", body = ErrorResponse),
        (status = 400, description = "Cannot delete house account", body = ErrorResponse),
        (status = 404, description = "Agent not found", body = ErrorResponse),
    ),
)]
pub async fn delete_agent(
    State(pool): State<PgPool>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    agent_service::delete(&pool, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/v1/agents/login` (public route)
///
/// Authenticates an agent and returns a JWT.
#[utoipa::path(
    post,
    path = "/api/v1/agents/login",
    operation_id = "agent_login",
    tag = "Agents",
    request_body = AgentLoginRequest,
    responses(
        (status = 200, description = "Agent login successful", body = AgentAuthResponse),
        (status = 401, description = "Invalid credentials", body = ErrorResponse),
    ),
)]
pub async fn login(
    State(pool): State<PgPool>,
    State(config): State<Arc<AuthConfig>>,
    Json(input): Json<AgentLoginRequest>,
) -> Result<Json<AgentAuthResponse>, AppError> {
    let response = agent_service::authenticate(&pool, &config, &input).await?;
    Ok(Json(response))
}

/// `GET /api/v1/agents/{agent_id}/history`
///
/// Returns transaction history for a visible agent. Out-of-scope references have no visible history.
#[utoipa::path(
    get,
    path = "/api/v1/agents/{agent_id}/history",
    tag = "Agents",
    security(("bearer" = [])),
    params(
        ("agent_id" = String, Path, description = "Agent reference code (not a UUID)"),
    ),
    responses(
        (status = 200, description = "Visible agent transaction history", body = Vec<AgentHistoryRow>),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Inactive system account or role no longer matches", body = ErrorResponse),
    ),
)]
pub async fn history(
    State(pool): State<PgPool>,
    Path(agent_id): Path<String>,
    Extension(scope): Extension<AgentReadScope>,
) -> Result<Json<Vec<AgentHistoryRow>>, AppError> {
    let rows = agent_service::visible_history(&pool, &agent_id, scope).await?;
    Ok(Json(rows))
}

/// `POST /api/v1/agents/customers`
///
/// Agent-initiated customer registration. Returns `201 Created`.
#[utoipa::path(
    post,
    path = "/api/v1/agents/customers",
    tag = "Agents",
    security(("bearer" = [])),
    request_body = AgentRegisterCustomerRequest,
    responses(
        (status = 201, description = "Customer registered by agent"),
        (status = 404, description = "Card not found", body = ErrorResponse),
        (status = 409, description = "Card already assigned", body = ErrorResponse),
    ),
)]
pub async fn register_customer(
    State(pool): State<PgPool>,
    State(redis): State<RedisPool>,
    Json(input): Json<AgentRegisterCustomerRequest>,
) -> Result<StatusCode, AppError> {
    agent_service::register_customer(&pool, &input, &redis).await?;
    Ok(StatusCode::CREATED)
}

/// `PUT /api/v1/agents/password`
///
/// Changes an agent's password after verifying the current one.
#[utoipa::path(
    put,
    path = "/api/v1/agents/password",
    tag = "Agents",
    security(("bearer" = [])),
    request_body = UpdateAgentPasswordRequest,
    responses(
        (status = 200, description = "Password updated"),
        (status = 401, description = "Current password incorrect", body = ErrorResponse),
    ),
)]
pub async fn update_password(
    State(pool): State<PgPool>,
    Json(input): Json<UpdateAgentPasswordRequest>,
) -> Result<StatusCode, AppError> {
    agent_service::update_password(&pool, &input).await?;
    Ok(StatusCode::OK)
}
