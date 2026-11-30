//! Self-scoped station exchange-rate routes. Mount behind JWT authentication.

use axum::{Router, routing::get};

use crate::{handlers::station_rate_handler, state::app_state::AppState};

/// Exchange-rate reads and replacements never use cached mutation receipts.
pub fn routes() -> Router<AppState> {
    Router::new().route(
        "/exchange-rate",
        get(station_rate_handler::get).put(station_rate_handler::set),
    )
}
