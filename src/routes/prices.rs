//! Fuel price routes (JWT-protected).
//!
//! | Method | Path | Handler |
//! |--------|------|---------|
//! | `GET` | `/` | [`price_handler::list_prices`] |
//! | `POST` | `/` | [`price_handler::create_price`] |
//! | `GET` | `/by-type/{consumption_type}` | [`price_handler::get_by_type`] |

use axum::{
    Extension, Router,
    extract::{Request, State},
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
};
use sqlx::PgPool;
use tower::ServiceBuilder;

use crate::{
    errors::AppError,
    handlers::price_handler,
    middleware::idempotency::{self, PriceCreationReplay},
    models::user::CurrentUser,
    services::price_service,
    state::app_state::AppState,
};

async fn authorize_price_creation(
    State(pool): State<PgPool>,
    Extension(actor): Extension<CurrentUser>,
    mut request: Request,
    next: Next,
) -> Result<Response, AppError> {
    price_service::require_admin(&pool, &actor).await?;
    request.extensions_mut().insert(PriceCreationReplay);
    Ok(next.run(request).await)
}

/// Returns the prices router. Mount behind JWT authentication.
pub fn routes(state: &AppState) -> Router<AppState> {
    Router::new()
        .route(
            "/",
            get(price_handler::list_prices).merge(
                post(price_handler::create_price).route_layer(
                    ServiceBuilder::new()
                        .layer(middleware::from_fn_with_state(
                            state.pool.clone(),
                            authorize_price_creation,
                        ))
                        .layer(middleware::from_fn_with_state(
                            state.clone(),
                            idempotency::idempotency_middleware,
                        )),
                ),
            ),
        )
        .route(
            "/by-type/{consumption_type}",
            get(price_handler::get_by_type),
        )
}
