//! Application router construction.
//!
//! [`create_app`] assembles the full Axum [`Router`] by merging public routes
//! (authentication, agent login, health checks) with JWT-protected routes
//! (users, cards, customers, agents, transactions, etc.).
//!
//! Middleware layers applied (outer → inner):
//!
//! 1. **Request counter** — atomically increments [`AppState::request_count`]
//!    for every inbound request, surfaced at `/metrics`.
//! 2. **Tracing** — `tower_http` request/response logging.
//! 3. **Compression** — gzip response bodies.
//! 4. **Timeout** — returns `408 Request Timeout` after `REQUEST_TIMEOUT`.
//! 5. **CORS** — permissive cross-origin policy.
//! 6. **Auth** (protected routes only) — validates the `Authorization: Bearer`
//!    header and injects the authenticated user into request extensions.
//! 7. **Agent authorization** (agent directory and management only) — checks
//!    live role and applies station or agent scope before replay.
//! 8. **Idempotency** (protected mutating routes only) — coordinates
//!    idempotency keys via Redis and replays successful cached responses.

mod open_api;

use axum::{
    Router,
    http::{HeaderName, Method, StatusCode, header},
    middleware,
    routing::{get, post},
};
use std::time::Duration;
use tower::ServiceBuilder;
use tower_http::{
    compression::CompressionLayer, cors::CorsLayer, timeout::TimeoutLayer, trace::TraceLayer,
};
use utoipa::OpenApi;
use utoipa_swagger_ui::SwaggerUi;

use crate::{
    handlers::{agent_handler, auth_handler, transaction_handler, user_handler},
    middleware::{auth, idempotency, request_counter},
    routes,
    state::app_state::AppState,
};
use open_api::ApiDoc;

/// Selects the routes available to this process.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DeploymentMode {
    /// Existing development/demo routes, including legacy money operations.
    Legacy,
    /// Allowlisted fuel pilot routes; legacy money operations cannot be mounted.
    Pilot,
}

/// Maximum duration for a single request before the server responds with
/// `408 Request Timeout`.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Constructs the complete Axum [`Router`] with all routes, middleware layers,
/// and shared application state.
///
/// # Route Layout
///
/// | Prefix | Auth | Module |
/// |--------|------|--------|
/// | `/health`, `/ready`, `/metrics` | No | [`routes::health`] |
/// | `/api/v1/auth` | No | [`routes::auth`] |
/// | `/api/v1/agents/login` | No | [`agent_handler::login`] |
/// | `/api/v1/users` | **Yes** | [`routes::users`] |
/// | `/api/v1/cards` | **Yes** | [`routes::cards`] |
/// | `/api/v1/categories` | **Yes** | [`routes::categories`] |
/// | `/api/v1/customers` | **Yes** | [`routes::customers`] |
/// | `/api/v1/consumptions` | **Yes** | [`routes::consumptions`] |
/// | `/api/v1/agents` | **Yes** | [`routes::agents`] |
/// | `/api/v1/transactions` | **Yes** | [`routes::transactions`] |
/// | `/api/v1/activity` | **Yes** | [`transaction_handler::list_activity`] |
/// | `/api/v1/commissions` | **Yes** | [`routes::commissions`] |
/// | `/api/v1/commission-tiers` | **Yes** | [`routes::commission_tiers`] |
/// | `/api/v1/prices` | **Yes** | [`routes::prices`] |
/// | `/api/v1/stations` | **Yes** | [`routes::stations`] |
/// | `/api/v1/docs` | No | Swagger UI (OpenAPI docs) |
/// | `/api-doc/openapi.json` | No | OpenAPI JSON spec |
///
/// Protected routes use JWT authentication. Account provisioning owns its
/// transactional idempotency; other protected routes use Redis middleware.
///
/// Any unmatched path returns **404**.
pub fn create_app(state: AppState) -> Router {
    create_app_for_mode(state, DeploymentMode::Legacy)
}

/// Constructs a router for an explicitly chosen deployment mode.
///
/// Pilot mode mounts an independent allowlist rather than filtering the legacy
/// router. New legacy endpoints therefore do not become reachable in the pilot.
pub fn create_app_for_mode(state: AppState, mode: DeploymentMode) -> Router {
    let routes = match mode {
        DeploymentMode::Legacy => legacy_routes(&state),
        DeploymentMode::Pilot => pilot_routes(&state),
    };
    routes
        .layer(
            ServiceBuilder::new()
                .layer(TraceLayer::new_for_http())
                .layer(CompressionLayer::new())
                .layer(TimeoutLayer::with_status_code(
                    StatusCode::REQUEST_TIMEOUT,
                    REQUEST_TIMEOUT,
                ))
                .layer(cors_layer(mode)),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            request_counter::request_counter,
        ))
        .fallback(not_found)
        .with_state(state)
}

/// Checks the pilot schema and actual runtime grants before accepting traffic.
pub async fn pilot_database_is_ready(pool: &sqlx::PgPool) -> bool {
    crate::pilot::readiness::database_is_ready(pool).await
}

fn pilot_routes(state: &AppState) -> Router<AppState> {
    use crate::handlers::health_handler;
    Router::new()
        .route("/api/v1/users/me", get(user_handler::me))
        .merge(crate::pilot::routes())
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            crate::pilot::session::authenticate,
        ))
        .route("/health", get(health_handler::health))
        .route("/ready", get(crate::pilot::readiness::ready))
        .route(
            "/api/v1/pilot/openapi.json",
            get(crate::pilot::contract::document),
        )
        .route(
            "/api/v1/auth/login",
            post(crate::pilot::session::manager_login),
        )
        .route(
            "/api/v1/agents/login",
            post(crate::pilot::session::operator_login),
        )
}

fn legacy_routes(state: &AppState) -> Router<AppState> {
    Router::new()
        .merge(routes::health::routes())
        .merge(public_routes())
        .merge(protected_routes(state))
        .merge(
            Router::new()
                .nest("/api/v1/agents", routes::agents::routes(state))
                .nest("/api/v1/prices", routes::prices::routes(state))
                .nest("/api/v1/stations", routes::stations::routes())
                .route_layer(middleware::from_fn_with_state(
                    state.clone(),
                    auth::auth_middleware,
                )),
        )
        // Provisioning records the receipt atomically in PostgreSQL instead
        // of passing through the unrelated Redis replay namespace.
        .merge(
            Router::new()
                .route("/api/v1/users", post(user_handler::provision))
                .route_layer(middleware::from_fn_with_state(
                    state.clone(),
                    auth::auth_middleware,
                )),
        )
        .merge(SwaggerUi::new("/api/v1/docs").url("/api-doc/openapi.json", ApiDoc::openapi()))
}

/// Returns the public, unauthenticated routes.
fn public_routes() -> Router<AppState> {
    Router::new()
        .nest("/api/v1/auth", routes::auth::routes())
        .nest(
            "/api/v1/agents/login",
            Router::new().route("/", post(agent_handler::login)),
        )
}

/// Returns all JWT-protected routes with auth and idempotency middleware.
fn protected_routes(state: &AppState) -> Router<AppState> {
    Router::new()
        .route("/api/v1/auth/logout", post(auth_handler::logout))
        .nest("/api/v1/users", routes::users::routes())
        .nest("/api/v1/categories", routes::categories::routes())
        .nest("/api/v1/cards", routes::cards::routes())
        .nest("/api/v1/customers", routes::customers::routes())
        .nest("/api/v1/consumptions", routes::consumptions::routes())
        .nest("/api/v1/transactions", routes::transactions::routes())
        .route("/api/v1/activity", get(transaction_handler::list_activity))
        .nest("/api/v1/commissions", routes::commissions::routes())
        .nest(
            "/api/v1/commission-tiers",
            routes::commission_tiers::routes(),
        )
        .route_layer(
            ServiceBuilder::new()
                .layer(middleware::from_fn_with_state(
                    state.clone(),
                    auth::auth_middleware,
                ))
                .layer(middleware::from_fn_with_state(
                    state.clone(),
                    idempotency::idempotency_middleware,
                )),
        )
}

/// Builds a permissive CORS layer that allows any origin, common HTTP methods,
/// and `Content-Type`, `Authorization`, and the mode-specific operation header.
fn cors_layer(mode: DeploymentMode) -> CorsLayer {
    let operation_header = match mode {
        DeploymentMode::Legacy => idempotency::IDEMPOTENCY_HEADER_NAME,
        DeploymentMode::Pilot => crate::pilot::IDEMPOTENCY_HEADER_NAME,
    };
    CorsLayer::new()
        .allow_origin(tower_http::cors::Any)
        .allow_methods([Method::GET, Method::POST, Method::PUT, Method::DELETE])
        .allow_headers([
            header::CONTENT_TYPE,
            header::AUTHORIZATION,
            HeaderName::from_static(operation_header),
        ])
}

/// Fallback handler for unmatched routes.
///
/// Returns `(404, "404 - Route not found")`.
async fn not_found() -> (StatusCode, &'static str) {
    (StatusCode::NOT_FOUND, "404 - Route not found")
}
