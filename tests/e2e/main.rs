//! End-to-end tests using testcontainers (Docker) + reqwest.
//!
//! Each test function spins up its own disposable PostgreSQL container and a
//! real Axum HTTP server. Completely isolated: no shared mutable state.

#[path = "../common/mod.rs"]
mod common;

mod cards_categories;
mod customers_agents;
mod infra_auth;
mod pilot;
mod pilot_operability;
mod pilot_operations;
mod pilot_storage;
mod pricing;
mod station_rates;
mod transactions;
mod user_provisioning;
