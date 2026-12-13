//! External OAuth / OIDC identity links (`user_identities`) and lookup helpers.

use chrono::{DateTime, Utc};
use common::oauth::{LinkedIdentitySummary, OAuthProvider};
use sqlx::{PgConnection, PgExecutor};
use uuid::Uuid;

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

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::PgPool;
    use sqlx_db_tester::TestPg;
    use std::path::Path;

    fn test_db() -> TestPg {
        dotenvy::dotenv().ok();
        let db_url = match std::env::var(crate::DATABASE_URL_ENV) {
            Ok(url) => url,
            Err(_) => "postgres://postgres:password@localhost:5432/our_places".to_string(),
        };
        TestPg::new(db_url, Path::new("./migrations"))
    }

    async fn seed_user(
        pool: &PgPool,
        email: &str,
        is_active: bool,
        deleted: bool,
    ) -> std::result::Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::now_v7();
        sqlx::query(
            r#"
            INSERT INTO "user" (id, email, password_hash, first_name, last_name, is_active, is_verified, attributes, roles, default_currency, deleted_at)
            VALUES ($1, $2, 'hash', 'Test', 'User', $3, TRUE, '{}'::jsonb, ARRAY['booker']::user_role[], 'USD', CASE WHEN $4 THEN NOW() ELSE NULL END)
            "#,
        )
        .bind(id)
        .bind(email)
        .bind(is_active)
        .bind(deleted)
        .execute(pool)
        .await?;
        Ok(id)
    }

    #[tokio::test]
    async fn link_find_list_and_unique_constraints()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let tdb = test_db();
        let pool = tdb.get_pool().await;

        let u1 = seed_user(&pool, "Alice@Example.com", true, false).await?;
        let u2 = seed_user(&pool, "bob@example.com", false, true).await?;

        let mut tx = pool.begin().await?;
        let created = link_identity_conn(
            &mut tx,
            u1,
            OAuthProvider::Google,
            "sub-123",
            Some("alice@gmail.com"),
        )
        .await?;
        tx.commit().await?;

        let found = find_user_by_identity(&pool, OAuthProvider::Google, "sub-123").await?;
        let (found_user, found_identity) = found.ok_or("expected identity match")?;
        assert_eq!(found_user.id, u1);
        assert_eq!(found_identity.id, created.id);

        let listed = list_identities_for_user(&pool, u1).await?;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].to_summary()?.provider, OAuthProvider::Google);

        // Duplicate (provider, subject) across different users -> OAuthIdentityAlreadyLinked
        let mut tx2 = pool.begin().await?;
        let dup_sub = link_identity_conn(
            &mut tx2,
            u2,
            OAuthProvider::Google,
            "sub-123",
            Some("bob@gmail.com"),
        )
        .await;
        assert!(matches!(dup_sub, Err(DbError::OAuthIdentityAlreadyLinked)));
        tx2.rollback().await?;

        // Second Google identity for same user -> OAuthProviderAlreadyLinked
        let mut tx3 = pool.begin().await?;
        let dup_user = link_identity_conn(
            &mut tx3,
            u1,
            OAuthProvider::Google,
            "sub-999",
            Some("alice2@gmail.com"),
        )
        .await;
        assert!(matches!(dup_user, Err(DbError::OAuthProviderAlreadyLinked)));
        tx3.rollback().await?;

        // get_user_by_email_ci matches mixed case and also returns inactive/deleted accounts
        let ci_u1 = crate::user::get_user_by_email_ci(&pool, "  ALICE@example.COM ")
            .await?
            .ok_or("expected ci match for u1")?;
        assert_eq!(ci_u1.id, u1);

        let ci_u2 = crate::user::get_user_by_email_ci(&pool, "BOB@example.com")
            .await?
            .ok_or("expected ci match for inactive/deleted u2")?;
        assert_eq!(ci_u2.id, u2);
        assert!(!ci_u2.is_active);
        assert!(ci_u2.deleted_at.is_some());

        Ok(())
    }
}
