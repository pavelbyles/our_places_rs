//! External OAuth / OIDC identity links (`user_identities`) and lookup helpers.

use chrono::{DateTime, Utc};
use common::oauth::{LinkedIdentitySummary, OAuthProvider};
use sqlx::{PgConnection, PgExecutor, PgPool};
use uuid::Uuid;

use crate::action_token::{is_password_pending, locked_password_sentinel};
use crate::error::{DbError, Result, SQLSTATE_UNIQUE_VIOLATION, sqlstate};
use crate::models::{User, UserRole};

/// Constraint name enforcing global uniqueness of `(provider, subject)`.
pub const UQ_PROVIDER_SUBJECT: &str = "uq_user_identities_provider_subject";

/// Constraint name enforcing at most one linked identity per `(user_id, provider)`.
pub const UQ_USER_PROVIDER: &str = "uq_user_identities_user_provider";

/// Database row from `user_identities`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserIdentity {
    /// Unique row ID.
    pub id: Uuid,
    /// Owning user ID.
    pub user_id: Uuid,
    /// Lowercase provider identifier (e.g. `"google"`).
    pub provider: String,
    /// Immutable provider subject identifier (`sub`).
    pub subject: String,
    /// Email address reported by the provider at link time.
    pub provider_email: Option<String>,
    /// Timestamp when the link was created.
    pub created_at: DateTime<Utc>,
}

impl UserIdentity {
    /// Converts this row to the public [`LinkedIdentitySummary`] DTO.
    pub fn to_summary(&self) -> std::result::Result<LinkedIdentitySummary, String> {
        let provider = self.provider.parse::<OAuthProvider>()?;
        Ok(LinkedIdentitySummary {
            provider,
            provider_email: self.provider_email.clone(),
            linked_at: self.created_at,
        })
    }
}

/// Looks up a user and linked identity row by `(provider, subject)`.
#[tracing::instrument(skip(executor, subject))]
pub async fn find_user_by_identity<'e, E>(
    executor: E,
    provider: OAuthProvider,
    subject: &str,
) -> Result<Option<(User, UserIdentity)>>
where
    E: PgExecutor<'e>,
{
    let provider_str = provider.as_str();
    let row = sqlx::query!(
        r#"
        SELECT
            u.id AS user_id,
            u.email,
            u.password_hash,
            u.first_name,
            u.last_name,
            u.phone_number,
            u.is_active,
            u.is_verified,
            u.verification_code,
            u.verification_code_expires_at,
            u.created_at AS user_created_at,
            u.updated_at AS user_updated_at,
            u.attributes,
            u.roles AS "roles: Vec<UserRole>",
            u.default_currency,
            u.preferred_locale,
            u.deleted_at,
            u.slug,
            ui.id AS identity_id,
            ui.provider AS identity_provider,
            ui.subject AS identity_subject,
            ui.provider_email AS identity_provider_email,
            ui.created_at AS identity_created_at
        FROM user_identities ui
        INNER JOIN "user" u ON u.id = ui.user_id
        WHERE ui.provider = $1
          AND ui.subject = $2
        "#,
        provider_str,
        subject,
    )
    .fetch_optional(executor)
    .await?;

    Ok(row.map(|r| {
        let user = User {
            id: r.user_id,
            email: r.email,
            password_hash: r.password_hash,
            first_name: r.first_name,
            last_name: r.last_name,
            phone_number: r.phone_number,
            is_active: r.is_active,
            is_verified: r.is_verified,
            verification_code: r.verification_code,
            verification_code_expires_at: r.verification_code_expires_at,
            created_at: r.user_created_at,
            updated_at: r.user_updated_at,
            attributes: r.attributes,
            roles: r.roles,
            default_currency: r.default_currency,
            preferred_locale: r.preferred_locale,
            deleted_at: r.deleted_at,
            slug: r.slug,
        };
        let identity = UserIdentity {
            id: r.identity_id,
            user_id: r.user_id,
            provider: r.identity_provider,
            subject: r.identity_subject,
            provider_email: r.identity_provider_email,
            created_at: r.identity_created_at,
        };
        (user, identity)
    }))
}

/// Lists all external identities linked to `user_id`.
#[tracing::instrument(skip(executor))]
pub async fn list_identities_for_user<'e, E>(
    executor: E,
    user_id: Uuid,
) -> Result<Vec<UserIdentity>>
where
    E: PgExecutor<'e>,
{
    let rows = sqlx::query_as!(
        UserIdentity,
        r#"
        SELECT id, user_id, provider, subject, provider_email, created_at
        FROM user_identities
        WHERE user_id = $1
        ORDER BY created_at ASC
        "#,
        user_id,
    )
    .fetch_all(executor)
    .await?;

    Ok(rows)
}

/// Maps `user_identities` `23505` unique constraint violations to explicit domain [`DbError`] variants.
pub(crate) fn map_identity_unique_err(err: sqlx::Error) -> DbError {
    if sqlstate(&err).as_deref() == Some(SQLSTATE_UNIQUE_VIOLATION)
        && let Some(db) = err.as_database_error()
    {
        match db.constraint() {
            Some(UQ_PROVIDER_SUBJECT) => return DbError::OAuthIdentityAlreadyLinked,
            Some(UQ_USER_PROVIDER) => return DbError::OAuthProviderAlreadyLinked,
            _ => {}
        }
    }
    DbError::Sqlx(err)
}

/// Inserts a new external identity link on an active transaction connection.
#[tracing::instrument(skip(conn, subject, provider_email))]
pub async fn link_identity_conn(
    conn: &mut PgConnection,
    user_id: Uuid,
    provider: OAuthProvider,
    subject: &str,
    provider_email: Option<&str>,
) -> Result<UserIdentity> {
    let id = Uuid::now_v7();
    let provider_str = provider.as_str();
    let row = sqlx::query_as!(
        UserIdentity,
        r#"
        INSERT INTO user_identities (id, user_id, provider, subject, provider_email)
        VALUES ($1, $2, $3, $4, $5)
        RETURNING id, user_id, provider, subject, provider_email, created_at
        "#,
        id,
        user_id,
        provider_str,
        subject,
        provider_email,
    )
    .fetch_one(conn)
    .await
    .map_err(map_identity_unique_err)?;

    Ok(row)
}

/// Checks whether `(user_id, provider)` is already linked *before* inserting, returning the
/// existing row cleanly for idempotent self-relink (`existing.subject == subject`), returning
/// `OAuthProviderAlreadyLinked` (`409`) when a different subject is already attached for that
/// provider, or inserting and mapping `uq_user_identities_provider_subject` / `uq_user_identities_user_provider`.
#[tracing::instrument(skip(conn, subject, provider_email))]
pub async fn link_identity_idempotent_conn(
    conn: &mut PgConnection,
    user_id: Uuid,
    provider: OAuthProvider,
    subject: &str,
    provider_email: Option<&str>,
) -> Result<UserIdentity> {
    let provider_str = provider.as_str();
    if let Some(existing) = sqlx::query_as!(
        UserIdentity,
        r#"
        SELECT id, user_id, provider, subject, provider_email, created_at
        FROM user_identities
        WHERE user_id = $1 AND provider = $2
        "#,
        user_id,
        provider_str,
    )
    .fetch_optional(&mut *conn)
    .await?
    {
        if existing.subject == subject {
            return Ok(existing);
        }
        return Err(DbError::OAuthProviderAlreadyLinked);
    }

    link_identity_conn(conn, user_id, provider, subject, provider_email).await
}

/// Unlinks `provider` from `user_id` under a `FOR UPDATE` row lock, returning:
/// - [`DbError::IdentityNotFound`] (`404`) if `provider` is not linked
/// - [`DbError::CannotUnlinkLastAuthMethod`] (`409`) if unlinking would leave no password and no other identity
#[tracing::instrument(skip(pool))]
pub async fn unlink_identity_checked(
    pool: &PgPool,
    user_id: Uuid,
    provider: OAuthProvider,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query!("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *tx)
        .await?;

    let user_row = sqlx::query!(
        r#"
        SELECT password_hash, is_active, deleted_at
        FROM "user"
        WHERE id = $1
        FOR UPDATE
        "#,
        user_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| DbError::from_sqlx_contended(e, "unlink identity user lock"))?
    .ok_or(DbError::Sqlx(sqlx::Error::RowNotFound))?;

    if !user_row.is_active || user_row.deleted_at.is_some() {
        return Err(DbError::OAuthAccountNotEligible);
    }

    let linked_providers = sqlx::query_scalar!(
        r#"
        SELECT provider
        FROM user_identities
        WHERE user_id = $1
        FOR UPDATE
        "#,
        user_id,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(|e| DbError::from_sqlx_contended(e, "unlink identity rows lock"))?;

    let target_provider = provider.as_str();
    if !linked_providers.iter().any(|p| p == target_provider) {
        return Err(DbError::IdentityNotFound(target_provider.to_string()));
    }

    let other_identities = linked_providers
        .iter()
        .filter(|p| p.as_str() != target_provider)
        .count();
    let has_password = !is_password_pending(&user_row.password_hash);

    if !has_password && other_identities == 0 {
        return Err(DbError::CannotUnlinkLastAuthMethod);
    }

    sqlx::query!(
        r#"
        DELETE FROM user_identities
        WHERE user_id = $1
          AND provider = $2
        "#,
        user_id,
        target_provider,
    )
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

/// Parameters for atomically converting an unverified `booker` account to an OAuth-linked account.
#[derive(Debug, Clone)]
pub struct ConvertUnverifiedBookerParams<'a> {
    /// Target user row ID.
    pub user_id: Uuid,
    /// Normalized lowercase email verified by the provider.
    pub normalized_email: &'a str,
    /// Sanitized first name from provider claims.
    pub first_name: &'a str,
    /// Sanitized last name from provider claims.
    pub last_name: &'a str,
    /// Active guest portal locale to backfill if `preferred_locale` is `NULL`.
    pub preferred_locale: Option<&'a str>,
    /// External identity provider (`google`).
    pub provider: OAuthProvider,
    /// Immutable provider subject (`sub`).
    pub subject: &'a str,
    /// Provider email stored on `user_identities`.
    pub provider_email: Option<&'a str>,
}

/// Atomically converts an unverified `booker` account into a verified OAuth-linked user.
///
/// Locks `"user"` `FOR UPDATE` first and re-verifies every eligibility invariant
/// (`is_active`, `deleted_at IS NULL`, `!is_verified`, matching email, strictly `[Booker]` role,
/// zero existing `user_identities`, and zero prior verified `user_history` rows).
#[tracing::instrument(skip(conn, params))]
pub async fn convert_unverified_booker_to_oauth_conn(
    conn: &mut PgConnection,
    params: ConvertUnverifiedBookerParams<'_>,
) -> Result<(User, UserIdentity)> {
    sqlx::query!("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *conn)
        .await?;

    let current = crate::user::lock_user_for_update(conn, params.user_id)
        .await?
        .ok_or(DbError::OAuthAccountNotEligible)?;

    let eligible_row = current.is_active
        && current.deleted_at.is_none()
        && !current.is_verified
        && current.email.eq_ignore_ascii_case(params.normalized_email)
        && current.roles == vec![UserRole::Booker];

    if !eligible_row {
        return Err(DbError::OAuthAccountNotEligible);
    }

    let has_identities = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM user_identities WHERE user_id = $1) AS "exists!""#,
        current.id,
    )
    .fetch_one(&mut *conn)
    .await?;

    let had_verified_history = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM user_history WHERE user_id = $1 AND is_verified = TRUE) AS "exists!""#,
        current.id,
    )
    .fetch_one(&mut *conn)
    .await?;

    if has_identities || had_verified_history {
        return Err(DbError::OAuthAccountNotEligible);
    }

    crate::user::record_user_history(conn, &current).await?;
    crate::sessions::delete_user_sessions_conn(conn, current.id).await?;

    sqlx::query!(
        r#"
        UPDATE account_action_token
        SET used_at = NOW()
        WHERE user_id = $1
          AND used_at IS NULL
        "#,
        current.id,
    )
    .execute(&mut *conn)
    .await
    .map_err(|e| DbError::from_sqlx_contended(e, "revoke action tokens during oauth conversion"))?;

    sqlx::query!(
        r#"
        INSERT INTO booker_profiles (user_id)
        VALUES ($1)
        ON CONFLICT (user_id) DO NOTHING
        "#,
        current.id,
    )
    .execute(&mut *conn)
    .await?;

    let locked_hash = locked_password_sentinel();
    let updated_user = crate::user::finalize_unverified_booker_oauth_update(
        conn,
        current.id,
        &locked_hash,
        params.first_name,
        params.last_name,
        params.preferred_locale,
    )
    .await?;

    let identity = link_identity_conn(
        conn,
        current.id,
        params.provider,
        params.subject,
        params.provider_email,
    )
    .await?;

    Ok((updated_user, identity))
}
