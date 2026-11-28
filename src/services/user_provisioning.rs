//! Server-authoritative provisioning of system accounts.
use sqlx::{PgConnection, PgPool};
use tokio::task::{JoinError, spawn_blocking};
use uuid::Uuid;

use crate::{
    errors::AppError,
    models::user::{CurrentUser, ProvisionUserRequest, ProvisionedUser, SystemUser, UserInfo},
    services::auth_service,
    utils::password,
};

fn validate(input: &mut ProvisionUserRequest) -> Result<(), AppError> {
    input.name = input.name.trim().to_owned();
    input.username = input.username.trim().to_owned();
    if input.name.is_empty() || input.name.chars().count() > 255 {
        return Err(AppError::BadRequest("Invalid name".into()));
    }
    if input.username.is_empty()
        || input.username.chars().count() > 255
        || input.username.eq_ignore_ascii_case("suadmin")
    {
        return Err(AppError::BadRequest("Invalid username".into()));
    }
    if !(8..=128).contains(&input.password.len()) || input.password.trim().is_empty() {
        return Err(AppError::BadRequest("Invalid password".into()));
    }
    if let Some(email) = input.email.as_mut() {
        *email = email.trim().to_owned();
        let valid = email.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty() && !domain.is_empty() && !domain.contains('@')
        });
        if !valid || email.chars().count() > 255 || email.chars().any(char::is_whitespace) {
            return Err(AppError::BadRequest("Invalid email".into()));
        }
    }
    if [input.name.as_str(), input.username.as_str()]
        .into_iter()
        .chain(input.email.as_deref())
        .any(|field| field.contains('\0'))
    {
        return Err(AppError::BadRequest("Invalid text field".into()));
    }
    Ok(())
}

async fn receipt(
    connection: &mut PgConnection,
    actor: Uuid,
    key: &str,
) -> Result<Option<SystemUser>, sqlx::Error> {
    sqlx::query_as::<_, SystemUser>(
        "SELECT id, name, email, password, username, role FROM users
         WHERE provisioned_by = $1 AND provisioning_key = $2",
    )
    .bind(actor)
    .bind(key)
    .fetch_optional(connection)
    .await
}

fn credential_worker_failed(_: JoinError) -> AppError {
    AppError::Internal
}

async fn matching_receipt(
    user: SystemUser,
    input: &ProvisionUserRequest,
    password: String,
) -> Result<SystemUser, AppError> {
    if user.username != input.username
        || user.name != input.name
        || user.email != input.email
        || user.role != input.role.as_str()
    {
        return Err(intent_conflict());
    }
    let (matches, user) = spawn_blocking(move || {
        (
            auth_service::verify_password(&password, &user.password),
            user,
        )
    })
    .await
    .map_err(credential_worker_failed)?;
    if matches {
        Ok(user)
    } else {
        Err(intent_conflict())
    }
}

fn intent_conflict() -> AppError {
    AppError::Conflict("Idempotency key already used for a different request".into())
}

pub(crate) async fn create(
    pool: &PgPool,
    caller: CurrentUser,
    key: &str,
    mut input: ProvisionUserRequest,
) -> Result<ProvisionedUser, AppError> {
    let actor = caller.id.parse::<Uuid>().map_err(|_| AppError::Forbidden)?;
    let mut tx = pool.begin().await?;
    let live_role: Option<String> =
        sqlx::query_scalar("SELECT role FROM users WHERE id = $1 FOR SHARE")
            .bind(actor)
            .fetch_optional(&mut *tx)
            .await?;
    match live_role.as_deref() {
        Some("superadmin") => {}
        Some("admin") if input.role.as_str() == "user" => {}
        _ => return Err(AppError::Forbidden),
    }
    validate(&mut input)?;
    let password = std::mem::take(&mut input.password);
    let user = if let Some(row) = receipt(&mut tx, actor, key).await? {
        matching_receipt(row, &input, password).await?
    } else {
        let (password, hashed) = spawn_blocking(move || {
            let hashed = password::hash(&password)?;
            Ok::<_, AppError>((password, hashed))
        })
        .await
        .map_err(credential_worker_failed)??;
        let created = sqlx::query_as::<_, SystemUser>(
            "INSERT INTO users (id, name, username, email, password, role, provisioned_by, provisioning_key)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT DO NOTHING
             RETURNING id, name, email, password, username, role",
        )
        .bind(Uuid::new_v4())
        .bind(&input.name)
        .bind(&input.username)
        .bind(&input.email)
        .bind(&hashed)
        .bind(input.role.as_str())
        .bind(actor)
        .bind(key)
        .fetch_optional(&mut *tx)
        .await?;
        match created {
            Some(row) => row,
            None => {
                // A concurrent commit may have inserted a receipt after the first read.
                let row = receipt(&mut tx, actor, key)
                    .await?
                    .ok_or_else(|| AppError::Conflict("Username already taken".into()))?;
                matching_receipt(row, &input, password).await?
            }
        }
    };
    tx.commit().await?;
    Ok(ProvisionedUser {
        role: input.role,
        user: UserInfo {
            id: user.id,
            name: user.name,
            email: user.email,
            username: user.username,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn credential_worker_failure_is_internal() {
        let task = tokio::spawn(std::future::pending::<()>());
        task.abort();
        assert!(matches!(
            credential_worker_failed(task.await.unwrap_err()),
            AppError::Internal
        ));
    }
}
