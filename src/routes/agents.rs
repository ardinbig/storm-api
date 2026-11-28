//! Agent routes (JWT-protected).
//!
//! | Method | Path | Handler |
//! |--------|------|---------|
//! | `GET` | `/` | [`agent_handler::list_agents`] |
//! | `POST` | `/` | [`agent_handler::create_agent`] |
//! | `PATCH` | `/{id}` | [`agent_handler::update_agent`] |
//! | `GET` | `/{id}` | [`agent_handler::get_agent`] |
//! | `DELETE` | `/{id}` | [`agent_handler::delete_agent`] |
//! | `GET` | `/{agent_id}/history` | [`agent_handler::history`] |
//! | `POST` | `/customers` | [`agent_handler::register_customer`] |
//! | `PUT` | `/password` | [`agent_handler::update_password`] |

use axum::{
    Extension, Router,
    extract::{Request, State},
    middleware::{self, Next},
    response::Response,
    routing::{get, patch, post, put},
};
use sqlx::PgPool;
use tower::ServiceBuilder;

use crate::{
    errors::AppError,
    handlers::agent_handler,
    middleware::idempotency::{self, AgentReplayScope},
    models::{
        agent::{AgentDirectory, AgentReadScope},
        user::CurrentUser,
    },
    services::agent_service,
    state::app_state::AppState,
};

#[derive(Clone, Copy)]
enum AgentPolicy {
    Directory,
    Read,
    AdminWrite,
}

async fn authorize_agent_route(
    State((pool, policy)): State<(PgPool, AgentPolicy)>,
    Extension(actor): Extension<CurrentUser>,
    mut request: Request,
    next: Next,
) -> Result<Response, AppError> {
    let access = agent_service::access(&pool, &actor).await?;
    let directory = match (policy, access) {
        (AgentPolicy::Read, access) => {
            request.extensions_mut().insert(access);
            return Ok(next.run(request).await);
        }
        (AgentPolicy::Directory, AgentReadScope::System(directory)) => directory,
        (AgentPolicy::AdminWrite, AgentReadScope::System(AgentDirectory::Admin)) => {
            AgentDirectory::Admin
        }
        _ => return Err(AppError::Forbidden),
    };
    let authority = match directory {
        AgentDirectory::Admin => AgentReplayScope::Admin,
        AgentDirectory::Station(_) => AgentReplayScope::Station,
    };
    request.extensions_mut().insert(directory);
    request.extensions_mut().insert(authority);
    Ok(next.run(request).await)
}

/// Returns the agents router. Mount behind JWT authentication.
pub fn routes(state: &AppState) -> Router<AppState> {
    // Authorize management and read scope before allowing any cached response.
    let guard = |policy| {
        middleware::from_fn_with_state((state.pool.clone(), policy), authorize_agent_route)
    };
    let replay =
        || middleware::from_fn_with_state(state.clone(), idempotency::idempotency_middleware);
    Router::new()
        .route(
            "/",
            get(agent_handler::list_agents)
                .post(agent_handler::create_agent)
                .route_layer(
                    ServiceBuilder::new()
                        .layer(guard(AgentPolicy::Directory))
                        .layer(replay()),
                ),
        )
        .route(
            "/{id}",
            get(agent_handler::get_agent)
                .route_layer(guard(AgentPolicy::Read))
                .merge(
                    patch(agent_handler::update_agent)
                        .delete(agent_handler::delete_agent)
                        .route_layer(
                            ServiceBuilder::new()
                                .layer(guard(AgentPolicy::AdminWrite))
                                .layer(replay()),
                        ),
                ),
        )
        .route(
            "/{agent_id}/history",
            get(agent_handler::history).route_layer(guard(AgentPolicy::Read)),
        )
        .route(
            "/customers",
            post(agent_handler::register_customer).route_layer(replay()),
        )
        .route(
            "/password",
            put(agent_handler::update_password).route_layer(replay()),
        )
}
