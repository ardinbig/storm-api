//! System user types for authentication and authorization.
//!
//! The `users` table holds station/operator accounts that log in via
//! `/api/v1/auth/login`. Persisted admin and superadmin roles both use the
//! stable JWT claim `role = "admin"`; ordinary accounts use `"user"`.

use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use utoipa::ToSchema;
use uuid::Uuid;

/// Database row for the `users` table — system/station login accounts.
///
/// The `password` field is excluded from JSON serialization via
/// `#[serde(skip_serializing)]`.
#[derive(Debug, Serialize, FromRow)]
pub struct SystemUser {
    /// Primary key (`UUID`).
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// Optional e-mail address.
    pub email: Option<String>,
    /// Argon2-hashed password (never serialized).
    #[serde(skip_serializing)]
    pub password: String,
    /// Unique login identifier.
    pub username: String,
    /// Stored privilege; never inferred from the submitted username.
    #[serde(skip_serializing)]
    pub role: String,
}

/// Request body for `POST /api/v1/auth/login`.
#[derive(Debug, Deserialize, ToSchema)]
pub struct LoginRequest {
    /// The user's login identifier.
    pub username: String,
    /// Plaintext password to verify.
    pub password: String,
}

/// Input for trusted service-layer creation of an ordinary account.
pub struct RegisterRequest {
    /// Display name.
    pub name: String,
    /// Optional e-mail.
    pub email: Option<String>,
    /// Desired login identifier (must be unique).
    pub username: String,
    /// Plaintext password (will be Argon2-hashed before storage).
    pub password: String,
}

/// Roles that can be provisioned through the API. Superadmin is seed-only.
#[derive(Clone, Copy, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ProvisionUserRole {
    /// Station/system user.
    User,
    /// Administrator. Only the superadmin can grant this role.
    Admin,
}

impl ProvisionUserRole {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Admin => "admin",
        }
    }
}

/// Request body for authenticated `POST /api/v1/users`.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ProvisionUserRequest {
    /// Display name, trimmed before storage.
    #[schema(min_length = 1, max_length = 255)]
    pub name: String,
    /// Unique login identifier; `suadmin` is reserved.
    #[schema(min_length = 1, max_length = 255)]
    pub username: String,
    /// Optional email address, trimmed before storage.
    #[schema(max_length = 255)]
    pub email: Option<String>,
    /// Password, preserved byte-for-byte and stored only as an Argon2 hash.
    /// Length is 8 to 128 UTF-8 bytes.
    #[schema(write_only = true, format = Password, min_length = 8, max_length = 128)]
    pub password: String,
    /// Role to grant to the new account.
    pub role: ProvisionUserRole,
}

/// Receipt for a successful system account creation (no password or token).
#[derive(Serialize, ToSchema)]
pub struct ProvisionedUser {
    #[serde(flatten)]
    /// The account's public profile.
    pub user: UserInfo,
    /// The granted role.
    pub role: ProvisionUserRole,
}

/// JWT claims embedded in every token issued by the API.
#[derive(Debug, Serialize, Deserialize)]
pub struct Claims {
    /// Subject — the user or agent UUID as a string.
    pub sub: String,
    /// Expiration timestamp (Unix epoch seconds).
    pub exp: i64,
    /// Issued-at timestamp (Unix epoch seconds).
    pub iat: i64,
    /// Role indicator: `"admin"` for privileged system users, `"user"` for
    /// ordinary system users, and `"agent"` for agents.
    pub role: String,
}

/// Identity extracted from a validated JWT and injected into Axum request
/// extensions by the auth middleware.
#[derive(Debug, Clone)]
pub struct CurrentUser {
    /// The authenticated user's or agent's UUID (as a string).
    pub id: String,
    /// `"admin"`, `"user"`, or `"agent"`.
    pub role: String,
}

/// Successful authentication response returned by login endpoints.
#[derive(Debug, Serialize, ToSchema)]
pub struct AuthResponse {
    /// Signed JWT to include in subsequent `Authorization: Bearer` headers.
    pub token: String,
    /// Summary of the authenticated user (no password).
    pub user: UserInfo,
}

/// Public-facing user information (password omitted).
#[derive(Debug, Serialize, ToSchema)]
pub struct UserInfo {
    /// Primary key.
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// Optional e-mail.
    pub email: Option<String>,
    /// Login identifier.
    pub username: String,
}

/// Response for `GET /api/v1/users/me` — the authenticated identity.
#[derive(Debug, Serialize, ToSchema)]
pub struct MeResponse {
    /// The authenticated user's or agent's UUID (as a string).
    pub id: String,
    /// `"admin"`, `"user"`, or `"agent"`.
    pub role: String,
}
