//! PostgreSQL persistence for per-host pre-arrival message templates.

use crate::error::Result;
use chrono::{DateTime, Utc};
use common::message_template::MessageTemplateResponse;
use sqlx::PgPool;
use uuid::Uuid;

/// Maximum number of templates returned for a single owner.
const OWNER_LIST_LIMIT: i64 = 50;

/// Maximum number of templates returned when combining multiple owners (e.g. admin + host).
const MULTI_OWNER_LIST_LIMIT: i64 = 100;

/// Database row representation for `message_template`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct DbMessageTemplate {
    /// Unique template identifier.
    pub id: Uuid,
    /// User identifier of the template owner (host or admin).
    pub owner_user_id: Uuid,
    /// Short display title.
    pub title: String,
    /// Template message body.
    pub body: String,
    /// Creation timestamp (UTC).
    pub created_at: DateTime<Utc>,
    /// Last modification timestamp (UTC).
    pub updated_at: DateTime<Utc>,
}

impl From<DbMessageTemplate> for MessageTemplateResponse {
    fn from(row: DbMessageTemplate) -> Self {
        Self {
            id: row.id,
            owner_user_id: row.owner_user_id,
            title: row.title,
            body: row.body,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// Lists up to 50 templates owned by `owner_user_id`, ordered alphabetically by title.
pub async fn list_by_owner(pool: &PgPool, owner_user_id: Uuid) -> Result<Vec<DbMessageTemplate>> {
    let rows = sqlx::query_as!(
        DbMessageTemplate,
        r#"
        SELECT id, owner_user_id, title, body, created_at, updated_at
        FROM message_template
        WHERE owner_user_id = $1
        ORDER BY title ASC
        LIMIT $2
        "#,
        owner_user_id,
        OWNER_LIST_LIMIT
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Lists up to 100 templates owned by any deduplicated user in `owner_ids`, ordered by title.
pub async fn list_for_owners(pool: &PgPool, owner_ids: &[Uuid]) -> Result<Vec<DbMessageTemplate>> {
    let mut unique_ids = Vec::with_capacity(owner_ids.len());
    for &id in owner_ids {
        if !unique_ids.contains(&id) {
            unique_ids.push(id);
        }
    }
    if unique_ids.is_empty() {
        return Ok(Vec::new());
    }

    let rows = sqlx::query_as!(
        DbMessageTemplate,
        r#"
        SELECT id, owner_user_id, title, body, created_at, updated_at
        FROM message_template
        WHERE owner_user_id = ANY($1)
        ORDER BY title ASC
        LIMIT $2
        "#,
        &unique_ids,
        MULTI_OWNER_LIST_LIMIT
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Counts total templates currently saved by `owner_user_id`.
pub async fn count_by_owner(pool: &PgPool, owner_user_id: Uuid) -> Result<i64> {
    let count = sqlx::query_scalar!(
        r#"
        SELECT COUNT(*) AS "count!"
        FROM message_template
        WHERE owner_user_id = $1
        "#,
        owner_user_id
    )
    .fetch_one(pool)
    .await?;
    Ok(count)
}

/// Fetches a single message template by `id`.
pub async fn get_by_id(pool: &PgPool, id: Uuid) -> Result<Option<DbMessageTemplate>> {
    let row = sqlx::query_as!(
        DbMessageTemplate,
        r#"
        SELECT id, owner_user_id, title, body, created_at, updated_at
        FROM message_template
        WHERE id = $1
        "#,
        id
    )
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// Inserts a new pre-arrival message template for `owner_user_id`.
pub async fn create(
    pool: &PgPool,
    id: Uuid,
    owner_user_id: Uuid,
    title: &str,
    body: &str,
) -> Result<DbMessageTemplate> {
    let row = sqlx::query_as!(
        DbMessageTemplate,
        r#"
        INSERT INTO message_template (id, owner_user_id, title, body)
        VALUES ($1, $2, $3, $4)
        RETURNING id, owner_user_id, title, body, created_at, updated_at
        "#,
        id,
        owner_user_id,
        title,
        body
    )
    .fetch_one(pool)
    .await?;
    Ok(row)
}

/// Updates an existing template only if it belongs to `owner_user_id`, advancing `updated_at`.
pub async fn update(
    pool: &PgPool,
    id: Uuid,
    owner_user_id: Uuid,
    title: &str,
    body: &str,
) -> Result<Option<DbMessageTemplate>> {
    let row = sqlx::query_as!(
        DbMessageTemplate,
        r#"
        UPDATE message_template
        SET title = $3,
            body = $4,
            updated_at = NOW()
        WHERE id = $1 AND owner_user_id = $2
        RETURNING id, owner_user_id, title, body, created_at, updated_at
        "#,
        id,
        owner_user_id,
        title,
        body
    )
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// Deletes a template only if it belongs to `owner_user_id`, returning whether a row was removed.
pub async fn delete(pool: &PgPool, id: Uuid, owner_user_id: Uuid) -> Result<bool> {
    let res = sqlx::query!(
        r#"
        DELETE FROM message_template
        WHERE id = $1 AND owner_user_id = $2
        "#,
        id,
        owner_user_id
    )
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::promo_tests::{migrated_db, raw_user};

    #[tokio::test]
    async fn message_template_crud_ordering_and_ownership()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let test_db = migrated_db();
        let pool = test_db.get_pool().await;
        let host_a = raw_user(&pool).await;
        let host_b = raw_user(&pool).await;

        assert!(list_for_owners(&pool, &[]).await?.is_empty());
        assert_eq!(count_by_owner(&pool, host_a).await?, 0);

        let id_z = Uuid::new_v4();
        let id_a = Uuid::new_v4();
        let id_b = Uuid::new_v4();

        let created_z = create(&pool, id_z, host_a, "Zebra check-in", "Gate: 999").await?;
        create(&pool, id_a, host_a, "Arrival directions", "Turn left").await?;
        create(&pool, id_b, host_b, "Host B Wi-Fi", "Pass: coral").await?;

        assert_eq!(count_by_owner(&pool, host_a).await?, 2);
        let fetched = get_by_id(&pool, id_z).await?;
        assert_eq!(fetched.as_ref().map(|r| r.id), Some(id_z));

        let host_a_list = list_by_owner(&pool, host_a).await?;
        let titles_a: Vec<&str> = host_a_list.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles_a, vec!["Arrival directions", "Zebra check-in"]);

        let combined = list_for_owners(&pool, &[host_a, host_b, host_a]).await?;
        assert_eq!(combined.len(), 3);
        let combined_titles: Vec<&str> = combined.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(
            combined_titles,
            vec!["Arrival directions", "Host B Wi-Fi", "Zebra check-in"]
        );

        // Wrong owner cannot update or delete.
        assert!(
            update(&pool, id_z, host_b, "Hijack", "Bad")
                .await?
                .is_none()
        );
        assert!(!delete(&pool, id_z, host_b).await?);

        // Owner update succeeds and advances updated_at.
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let updated = update(&pool, id_z, host_a, "Updated Zebra", "Gate: 888").await?;
        let Some(updated_row) = updated else {
            return Err("expected updated template row".into());
        };
        assert_eq!(updated_row.title, "Updated Zebra");
        assert_eq!(updated_row.body, "Gate: 888");
        assert!(updated_row.updated_at >= created_z.updated_at);

        assert!(delete(&pool, id_z, host_a).await?);
        assert!(!delete(&pool, id_z, host_a).await?);
        assert!(get_by_id(&pool, id_z).await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn message_template_check_constraints_and_cascade()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let test_db = migrated_db();
        let pool = test_db.get_pool().await;
        let host = raw_user(&pool).await;

        // Blank title and >2000 body rejected by DB CHECK constraints.
        assert!(
            create(&pool, Uuid::new_v4(), host, "   ", "Body")
                .await
                .is_err()
        );
        assert!(
            create(&pool, Uuid::new_v4(), host, "Title", &"a".repeat(2001))
                .await
                .is_err()
        );

        let id = Uuid::new_v4();
        create(&pool, id, host, "Valid", "Body").await?;

        // Deleting user cascades to message_template.
        sqlx::query("DELETE FROM \"user\" WHERE id = $1")
            .bind(host)
            .execute(&pool)
            .await?;
        assert!(get_by_id(&pool, id).await?.is_none());
        Ok(())
    }
}
