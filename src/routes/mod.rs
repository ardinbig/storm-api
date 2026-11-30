//! Axum [`Router`](axum::Router) definitions for each domain.
//!
//! Each submodule exposes a `routes() -> Router<AppState>` function that
//! is mounted in [`crate::app::create_app`].

pub mod agents;
pub mod auth;
pub mod cards;
pub mod categories;
pub mod commission_tiers;
pub mod commissions;
pub mod consumptions;
pub mod customers;
pub mod health;
pub mod prices;
pub mod stations;
pub mod transactions;
pub mod users;
