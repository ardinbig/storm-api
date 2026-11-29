//! Business logic and database access layer.
//!
//! Each submodule exposes free functions (not methods on structs) that
//! accept `&PgPool` as their first argument. All SQL queries are written
//! inline.

pub mod agent_service;
pub mod auth_service;
pub mod card_service;
pub(crate) mod category_service;
pub(crate) mod commission_service;
pub(crate) mod commission_tier_service;
pub mod consumption_service;
pub(crate) mod customer_service;
pub mod price_service;
pub(crate) mod station_rate_service;
pub mod transaction_service;
pub(crate) mod user_provisioning;
pub mod user_service;
