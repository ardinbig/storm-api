//! Agent account business logic: CRUD, authentication, customer registration,
//! and transaction history.
//!
//! Agents are field operators who perform customer withdrawals.  This module
//! handles the full agent lifecycle including login, password changes, and
//! the agent-initiated customer onboarding flow.

use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    errors::AppError,
    models::agent::{
        Agent, AgentAuthResponse, AgentDirectory, AgentHistoryRow, AgentInfo, AgentLoginRequest,
        AgentReadScope, AgentRegisterCustomerRequest, CreateAgentRequest, DEFAULT_NETWORK,
        HOUSE_ACCOUNT_REF, UpdateAgentPasswordRequest, UpdateAgentRequest,
    },
    models::user::CurrentUser,
    services::{auth_service, card_service},
    state::app_state::{AuthConfig, RedisPool},
    utils::{cache, client_code, password},
};

/// Precomputed queries, all fully expanded at compile time, zero runtime allocation.
const SELECT_ALL: &str = "SELECT id, agent_ref, name, balance, currency_code, station_id \
    FROM agent_accounts ORDER BY agent_ref";

const SELECT_STATION: &str = "SELECT id, agent_ref, name, balance, currency_code, station_id \
    FROM agent_accounts WHERE station_id = $1 ORDER BY agent_ref";

const SELECT_VISIBLE_BY_ID: &str =
    "SELECT id, agent_ref, name, balance, currency_code, station_id FROM agent_accounts
     WHERE id = $1 AND ($2::uuid IS NULL OR station_id = $2) AND ($3::uuid IS NULL OR id = $3)";

const SELECT_BY_REF: &str = "SELECT id, agent_ref, name, password, balance, currency_code, station_id \
    FROM agent_accounts WHERE agent_ref = $1";

const INSERT_AGENT: &str = "\
    INSERT INTO agent_accounts \
    (id, agent_ref, name, password, balance, currency_code, station_id) \
    VALUES ($1, $2, $3, $4, 0, $5, $6) \
    ON CONFLICT (agent_ref) DO NOTHING \
    RETURNING id, agent_ref, name, balance, currency_code, station_id";

const UPDATE_AGENT: &str = "\
    UPDATE agent_accounts SET \
        name          = COALESCE($2, name), \
        currency_code = COALESCE($3, currency_code), \
        station_id    = COALESCE($4, station_id) \
    WHERE id = $1 \
    RETURNING id, agent_ref, name, password, balance, currency_code, station_id";

const INSERT_CUSTOMER: &str = "\
    INSERT INTO customers \
        (id, client_code, first_name, middle_name, last_name, address, \
         networks, phone, category_ref, card_id, gender, marital_status, affiliation) \
    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, \
            (SELECT id FROM categories WHERE name = 'Motorbike' LIMIT 1), \
            $9, $10, $11, $12)";

const INSERT_CARD_DETAIL: &str = "\
    INSERT INTO card_details (nfc_ref, client_code, password, network) \
    VALUES ($1, $2, $3, $4) \
    ON CONFLICT (nfc_ref) DO UPDATE SET \
        client_code = EXCLUDED.client_code, \
        password    = EXCLUDED.password, \
        network     = EXCLUDED.network";

// Private helpers
// ===============

/// Looks up an agent by `agent_ref`, verifies the supplied password, and
/// returns the full [`Agent`] row.
///
/// # Errors
///
/// Returns [`AppError::Unauthorized`] if the account does not exist, has no
/// password set, or the password does not match.
async fn fetch_and_verify(
    pool: &PgPool,
    agent_ref: &str,
    plain_password: &str,
) -> Result<Agent, AppError> {
    let agent = sqlx::query_as::<_, Agent>(SELECT_BY_REF)
        .bind(agent_ref)
        .fetch_optional(pool)
        .await?
        .ok_or(AppError::Unauthorized)?;

    let stored = agent.password.as_deref().ok_or(AppError::Unauthorized)?;
    if !auth_service::verify_password(plain_password, stored) {
        return Err(AppError::Unauthorized);
    }

    Ok(agent)
}

/// Resolve a signed principal against the system user's persisted role.
pub(crate) async fn access(pool: &PgPool, actor: &CurrentUser) -> Result<AgentReadScope, AppError> {
    let id = Uuid::parse_str(&actor.id).map_err(|_| AppError::Forbidden)?;
    if actor.role == "agent" {
        return Ok(AgentReadScope::Agent(id));
    }
    let role: Option<String> = sqlx::query_scalar("SELECT role FROM users WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    let directory = match (actor.role.as_str(), role.as_deref()) {
        ("admin", Some("admin" | "superadmin")) => AgentDirectory::Admin,
        ("user", Some("user")) => AgentDirectory::Station(id),
        _ => return Err(AppError::Forbidden),
    };
    Ok(AgentReadScope::System(directory))
}

impl AgentReadScope {
    const fn filters(self) -> (Option<Uuid>, Option<Uuid>) {
        match self {
            Self::System(AgentDirectory::Admin) => (None, None),
            Self::System(AgentDirectory::Station(id)) => (Some(id), None),
            Self::Agent(id) => (None, Some(id)),
        }
    }
}

/// Returns all agent accounts ordered by `agent_ref`.
///
/// # Errors
///
/// Returns [`AppError::Database`] on query failure.
pub async fn list(pool: &PgPool) -> Result<Vec<AgentInfo>, AppError> {
    Ok(sqlx::query_as(SELECT_ALL).fetch_all(pool).await?)
}

pub(crate) async fn list_for(
    pool: &PgPool,
    scope: AgentDirectory,
) -> Result<Vec<AgentInfo>, AppError> {
    match scope {
        AgentDirectory::Admin => list(pool).await,
        AgentDirectory::Station(id) => Ok(sqlx::query_as(SELECT_STATION)
            .bind(id)
            .fetch_all(pool)
            .await?),
    }
}

/// Retrieves a single agent by primary key.
///
/// # Errors
///
/// - [`AppError::NotFound`] — no agent with this `id`.
/// - [`AppError::Database`] — query failure.
pub async fn get_by_id(pool: &PgPool, id: Uuid) -> Result<AgentInfo, AppError> {
    get_visible_by_id(pool, id, AgentReadScope::System(AgentDirectory::Admin)).await
}

pub(crate) async fn get_visible_by_id(
    pool: &PgPool,
    id: Uuid,
    scope: AgentReadScope,
) -> Result<AgentInfo, AppError> {
    let (station_id, agent_id) = scope.filters();
    sqlx::query_as(SELECT_VISIBLE_BY_ID)
        .bind(id)
        .bind(station_id)
        .bind(agent_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AppError::NotFound("Agent not found".into()))
}

/// Creates a new agent account.
///
/// The password is Argon2-hashed before storage.  The initial balance is
/// set to `0`.  If `currency_code` is omitted it defaults to `"CDF"`.
///
/// # Errors
///
/// - [`AppError::Internal`] — password hashing failure.
/// - [`AppError::Conflict`] — the agent reference already exists.
/// - [`AppError::Database`] — another database error.
pub async fn create(pool: &PgPool, input: &CreateAgentRequest) -> Result<AgentInfo, AppError> {
    create_for(pool, input, AgentDirectory::Admin).await
}

pub(crate) async fn create_for(
    pool: &PgPool,
    input: &CreateAgentRequest,
    scope: AgentDirectory,
) -> Result<AgentInfo, AppError> {
    let station_id = match scope {
        AgentDirectory::Admin => input.station_id,
        AgentDirectory::Station(id) => Some(id),
    };
    let hashed = password::hash(&input.password)?;
    let id = Uuid::new_v4();
    let currency = input.currency_code.as_deref().unwrap_or("CDF");

    sqlx::query_as(INSERT_AGENT)
        .bind(id)
        .bind(&input.agent_ref)
        .bind(&input.name)
        .bind(&hashed)
        .bind(currency)
        .bind(station_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AppError::Conflict("Agent reference already exists".into()))
}

/// Partially updates an agent account.
///
/// Only non-`None` fields in `input` are applied; existing values are
/// preserved via `COALESCE`.
///
/// # Errors
///
/// - [`AppError::NotFound`] — no agent with this `id`.
/// - [`AppError::Database`] — query failure.
pub async fn update(
    pool: &PgPool,
    id: Uuid,
    input: &UpdateAgentRequest,
) -> Result<AgentInfo, AppError> {
    let agent = sqlx::query_as::<_, Agent>(UPDATE_AGENT)
        .bind(id)
        .bind(input.name.as_ref())
        .bind(input.currency_code.as_ref())
        .bind(input.station_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AppError::NotFound("Agent not found".into()))?;

    Ok(AgentInfo::from(agent))
}

/// Deletes an agent account by primary key.
///
/// The house account ([`HOUSE_ACCOUNT_REF`]) cannot be deleted.
///
/// # Errors
///
/// - [`AppError::NotFound`] — no agent with this `id`.
/// - [`AppError::BadRequest`] — attempted deletion of the house account.
/// - [`AppError::Database`] — query failure.
pub async fn delete(pool: &PgPool, id: Uuid) -> Result<(), AppError> {
    let agent_ref: Option<String> =
        sqlx::query_scalar("SELECT agent_ref FROM agent_accounts WHERE id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?;

    match agent_ref.as_deref() {
        None => return Err(AppError::NotFound("Agent not found".into())),
        Some(HOUSE_ACCOUNT_REF) => {
            return Err(AppError::BadRequest(
                "Cannot delete the house commission account".into(),
            ));
        }
        _ => {}
    }

    sqlx::query("DELETE FROM agent_accounts WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;

    Ok(())
}

/// Authenticates an agent and returns a JWT with `role = "agent"`.
///
/// # Errors
///
/// - [`AppError::Unauthorized`] — bad credentials.
/// - [`AppError::Internal`] — JWT signing failure.
pub async fn authenticate(
    pool: &PgPool,
    config: &AuthConfig,
    input: &AgentLoginRequest,
) -> Result<AgentAuthResponse, AppError> {
    let agent = fetch_and_verify(pool, &input.username, &input.password).await?;
    let token = auth_service::create_token(config, &agent.id.to_string(), "agent")
        .map_err(|_| AppError::Internal)?;

    Ok(AgentAuthResponse {
        token,
        agent: AgentInfo::from(agent),
    })
}

/// Returns the transaction history for a given agent, with client names
/// resolved from the `customers` table.
///
/// # Errors
///
/// Returns [`AppError::Database`] on query failure.
pub async fn history(pool: &PgPool, agent_id: &str) -> Result<Vec<AgentHistoryRow>, AppError> {
    visible_history(
        pool,
        agent_id,
        AgentReadScope::System(AgentDirectory::Admin),
    )
    .await
}

pub(crate) async fn visible_history(
    pool: &PgPool,
    agent_ref: &str,
    scope: AgentReadScope,
) -> Result<Vec<AgentHistoryRow>, AppError> {
    let (station_id, agent_id) = scope.filters();
    Ok(sqlx::query_as::<_, AgentHistoryRow>(
        "SELECT t.id, t.date, t.transaction_type, t.currency_code, t.amount,
                CONCAT(c.first_name, ' ', c.last_name) AS client
         FROM transactions t
         JOIN customers c ON c.card_id = t.client_account
         JOIN agent_accounts a ON a.agent_ref = t.agent_account
         WHERE a.agent_ref = $1 AND ($2::uuid IS NULL OR a.station_id = $2)
            AND ($3::uuid IS NULL OR a.id = $3)
         ORDER BY t.date DESC",
    )
    .bind(agent_ref)
    .bind(station_id)
    .bind(agent_id)
    .fetch_all(pool)
    .await?)
}

/// Agent-initiated customer registration (transactional).
///
/// 1. Checks that the NFC card is not already assigned.
/// 2. Generates a unique `client_code`.
/// 3. Inserts a `customers` row (category defaults to `"Motorbike"`).
/// 4. Upserts a `card_details` row with a default password of `"1234"`.
///
/// The entire operation runs in a single database transaction.
///
/// # Errors
///
/// - [`AppError::Conflict`] — card is already assigned to another customer.
/// - [`AppError::Internal`] — password hashing failure.
/// - [`AppError::Database`] — constraint violation or query failure.
pub async fn register_customer(
    pool: &PgPool,
    input: &AgentRegisterCustomerRequest,
    redis: &RedisPool,
) -> Result<(), AppError> {
    if card_service::get_detail_by_nfc(pool, &input.card_id, redis)
        .await?
        .is_some()
    {
        return Err(AppError::Conflict(
            "Card is already assigned to a customer".into(),
        ));
    }

    let mut tx = pool.begin().await?;

    let client_code = client_code::generate_client_code();
    let default_password_hash = password::hash("1234")?;
    let customer_id = Uuid::new_v4();

    sqlx::query(INSERT_CUSTOMER)
        .bind(customer_id)
        .bind(&client_code)
        .bind(&input.first_name)
        .bind(&input.middle_name)
        .bind(&input.last_name)
        .bind(&input.address)
        .bind(DEFAULT_NETWORK)
        .bind(&input.phone)
        .bind(&input.card_id)
        .bind(&input.gender)
        .bind(&input.marital_status)
        .bind(&input.affiliation)
        .execute(&mut *tx)
        .await?;

    sqlx::query(INSERT_CARD_DETAIL)
        .bind(&input.card_id)
        .bind(&client_code)
        .bind(&default_password_hash)
        .bind(DEFAULT_NETWORK)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    // Invalidate cached card detail for this NFC ref
    cache::del(redis, &cache::card_detail_key(&input.card_id)).await;

    Ok(())
}

/// Ensures the house commission account exists.
///
/// The row is treated as immutable infrastructure and is created only when
/// missing.
///
/// # Errors
///
/// Returns [`AppError::Database`] on constraint violation or query failure.
pub async fn seed_house_account(pool: &PgPool) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO agent_accounts (id, agent_ref, name, password, balance, currency_code)
         VALUES (gen_random_uuid(), $1, 'House Account', NULL, 0, 'CDF')
         ON CONFLICT (agent_ref) DO NOTHING",
    )
    .bind(HOUSE_ACCOUNT_REF)
    .execute(pool)
    .await?;

    Ok(())
}

/// Changes an agent's password after verifying the current one.
///
/// # Errors
///
/// - [`AppError::Unauthorized`] — current password mismatch.
/// - [`AppError::Internal`] — hashing failure.
/// - [`AppError::Database`] — query failure.
pub async fn update_password(
    pool: &PgPool,
    input: &UpdateAgentPasswordRequest,
) -> Result<(), AppError> {
    fetch_and_verify(pool, &input.agent_ref, &input.last_password).await?;

    let hashed = password::hash(&input.new_password)?;
    sqlx::query("UPDATE agent_accounts SET password = $1 WHERE agent_ref = $2")
        .bind(&hashed)
        .bind(&input.agent_ref)
        .execute(pool)
        .await?;

    Ok(())
}
