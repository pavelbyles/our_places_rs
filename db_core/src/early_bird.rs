//! Early-bird rules (#146): a listing's lead-time and booking-deadline
//! discounts.
//!
//! Every write runs in its own transaction that first locks the listing row,
//! the same lock a hold takes first. A rule write is therefore ordered before
//! or after a hold, never in between (spec D11), and the 20-rule limit can't be
//! raced. "Today" is always the Jamaica date passed in, never `CURRENT_DATE`.

use crate::error::{DbError, Result};
use chrono::{DateTime, NaiveDate, Utc};
use common::early_bird::{
    EarlyBirdKind, EarlyBirdRule, EarlyBirdRuleError, EarlyBirdRuleInput, MAX_RULES_PER_LISTING,
    validate_rule,
};
use rust_decimal::Decimal;
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use std::collections::HashMap;
use uuid::Uuid;

/// A rule as the host manages it: the matching rule plus its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EarlyBirdRuleRecord {
    /// The rule as pricing sees it.
    pub rule: EarlyBirdRule,
    /// The listing it belongs to.
    pub listing_id: Uuid,
    /// False while the host has paused it.
    pub is_active: bool,
    /// Last change.
    pub updated_at: DateTime<Utc>,
}

/// A row of `listing_early_bird_rule`.
struct RuleRow {
    id: Uuid,
    listing_id: Uuid,
    kind: String,
    percent: Decimal,
    lead_days: Option<i32>,
    book_by: Option<NaiveDate>,
    window_start: Option<NaiveDate>,
    window_end: Option<NaiveDate>,
    is_active: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl RuleRow {
    /// The row's kind. The table's CHECKs make a mismatch impossible, so one
    /// is a corrupt row, never "no rule".
    fn kind(&self) -> Result<EarlyBirdKind> {
        match (
            self.kind.as_str(),
            self.lead_days,
            self.book_by,
            self.window_start,
            self.window_end,
        ) {
            ("lead_time", Some(lead_days), None, None, None) => {
                Ok(EarlyBirdKind::LeadTime { lead_days })
            }
            ("booking_deadline", None, Some(book_by), Some(window_start), Some(window_end)) => {
                Ok(EarlyBirdKind::BookingDeadline {
                    book_by,
                    window_start,
                    window_end,
                })
            }
            _ => {
                tracing::error!(rule_id = %self.id, kind = %self.kind, "early-bird rule row is inconsistent");
                Err(DbError::EarlyBirdRuleCorrupt(self.id))
            }
        }
    }

    fn into_record(self) -> Result<EarlyBirdRuleRecord> {
        let kind = self.kind()?;
        Ok(EarlyBirdRuleRecord {
            rule: EarlyBirdRule {
                id: self.id,
                kind,
                percent: self.percent,
                created_at: self.created_at,
            },
            listing_id: self.listing_id,
            is_active: self.is_active,
            updated_at: self.updated_at,
        })
    }
}

/// The nullable columns a kind fills: `(lead_days, book_by, window_start, window_end)`.
type KindColumns = (
    Option<i32>,
    Option<NaiveDate>,
    Option<NaiveDate>,
    Option<NaiveDate>,
);

fn kind_columns(kind: &EarlyBirdKind) -> KindColumns {
    match *kind {
        EarlyBirdKind::LeadTime { lead_days } => (Some(lead_days), None, None, None),
        EarlyBirdKind::BookingDeadline {
            book_by,
            window_start,
            window_end,
        } => (None, Some(book_by), Some(window_start), Some(window_end)),
    }
}

/// A listing's live (not deleted) rules, oldest first; paused ones too when
/// `include_inactive`.
#[tracing::instrument(skip(executor))]
pub async fn list_for_listing<'e, E>(
    executor: E,
    listing_id: Uuid,
    include_inactive: bool,
) -> Result<Vec<EarlyBirdRuleRecord>>
where
    E: PgExecutor<'e>,
{
    sqlx::query_as!(
        RuleRow,
        r#"
        SELECT id, listing_id, kind, percent, lead_days, book_by, window_start, window_end,
            is_active, created_at, updated_at
        FROM listing_early_bird_rule
        WHERE listing_id = $1 AND deleted_at IS NULL AND (is_active OR $2)
        ORDER BY created_at, id
        "#,
        listing_id,
        include_inactive
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(RuleRow::into_record)
    .collect()
}

/// The rules a listing offers on `today` (Jamaica date): active, not deleted,
/// and for a deadline rule, `book_by` and `window_end` not yet passed. Agrees
/// with [`common::early_bird::is_offered`].
#[tracing::instrument(skip(executor))]
pub async fn offered_for_listing<'e, E>(
    executor: E,
    listing_id: Uuid,
    today: NaiveDate,
) -> Result<Vec<EarlyBirdRule>>
where
    E: PgExecutor<'e>,
{
    Ok(offered_for_listings_in(executor, &[listing_id], today)
        .await?
        .remove(&listing_id)
        .unwrap_or_default())
}

/// [`offered_for_listing`] for many listings, in one query (a search page).
#[tracing::instrument(skip(pool, listing_ids), fields(listings = listing_ids.len()))]
pub async fn offered_for_listings(
    pool: &PgPool,
    listing_ids: &[Uuid],
    today: NaiveDate,
) -> Result<HashMap<Uuid, Vec<EarlyBirdRule>>> {
    offered_for_listings_in(pool, listing_ids, today).await
}

async fn offered_for_listings_in<'e, E>(
    executor: E,
    listing_ids: &[Uuid],
    today: NaiveDate,
) -> Result<HashMap<Uuid, Vec<EarlyBirdRule>>>
where
    E: PgExecutor<'e>,
{
    let rows = sqlx::query_as!(
        RuleRow,
        r#"
        SELECT id, listing_id, kind, percent, lead_days, book_by, window_start, window_end,
            is_active, created_at, updated_at
        FROM listing_early_bird_rule
        WHERE listing_id = ANY($1) AND is_active AND deleted_at IS NULL
          AND (kind = 'lead_time' OR (book_by >= $2 AND window_end >= $2))
        ORDER BY listing_id, created_at, id
        "#,
        listing_ids,
        today
    )
    .fetch_all(executor)
    .await?;
    rows.into_iter()
        .try_fold(HashMap::new(), |mut by_listing, row| {
            let record = row.into_record()?;
            by_listing
                .entry(record.listing_id)
                .or_insert_with(Vec::new)
                .push(record.rule);
            Ok(by_listing)
        })
}

/// Locks a live listing row, so rule writes and holds are ordered.
async fn lock_listing(tx: &mut Transaction<'_, Postgres>, listing_id: Uuid) -> Result<()> {
    sqlx::query_scalar!(
        "SELECT id FROM listing WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
        listing_id
    )
    .fetch_optional(&mut **tx)
    .await?
    .map(|_| ())
    .ok_or(DbError::Sqlx(sqlx::Error::RowNotFound))
}

/// A live rule of this listing, locked.
async fn locked_rule(
    tx: &mut Transaction<'_, Postgres>,
    listing_id: Uuid,
    rule_id: Uuid,
) -> Result<EarlyBirdRuleRecord> {
    sqlx::query_as!(
        RuleRow,
        r#"
        SELECT id, listing_id, kind, percent, lead_days, book_by, window_start, window_end,
            is_active, created_at, updated_at
        FROM listing_early_bird_rule
        WHERE id = $1 AND listing_id = $2 AND deleted_at IS NULL
        FOR UPDATE
        "#,
        rule_id,
        listing_id
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(DbError::EarlyBirdRuleNotFound)
    .and_then(RuleRow::into_record)
}

/// Creates a rule, checked with [`validate_rule`] against `today`. Fails with
/// [`DbError::EarlyBirdRuleLimit`] when the listing already has
/// [`MAX_RULES_PER_LISTING`] live rules (paused ones count).
#[tracing::instrument(skip(pool))]
pub async fn create(
    pool: &PgPool,
    listing_id: Uuid,
    input: &EarlyBirdRuleInput,
    today: NaiveDate,
) -> Result<EarlyBirdRuleRecord> {
    validate_rule(input, today).map_err(DbError::EarlyBird)?;
    let mut tx = pool.begin().await?;
    lock_listing(&mut tx, listing_id).await?;
    let live = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM listing_early_bird_rule
           WHERE listing_id = $1 AND deleted_at IS NULL"#,
        listing_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if live >= MAX_RULES_PER_LISTING {
        tracing::warn!(%listing_id, live, "early-bird rule limit reached");
        return Err(DbError::EarlyBirdRuleLimit);
    }
    let (lead_days, book_by, window_start, window_end) = kind_columns(&input.kind);
    let record = sqlx::query_as!(
        RuleRow,
        r#"
        INSERT INTO listing_early_bird_rule
            (listing_id, kind, percent, lead_days, book_by, window_start, window_end)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING id, listing_id, kind, percent, lead_days, book_by, window_start, window_end,
            is_active, created_at, updated_at
        "#,
        listing_id,
        input.kind.name(),
        input.percent,
        lead_days,
        book_by,
        window_start,
        window_end
    )
    .fetch_one(&mut *tx)
    .await?
    .into_record()?;
    tx.commit().await?;
    Ok(record)
}

/// Replaces a rule's terms. The kind can't change
/// ([`EarlyBirdRuleError::KindImmutable`]); existing bookings keep their copy.
#[tracing::instrument(skip(pool))]
pub async fn update(
    pool: &PgPool,
    listing_id: Uuid,
    rule_id: Uuid,
    input: &EarlyBirdRuleInput,
    today: NaiveDate,
) -> Result<EarlyBirdRuleRecord> {
    validate_rule(input, today).map_err(DbError::EarlyBird)?;
    let mut tx = pool.begin().await?;
    lock_listing(&mut tx, listing_id).await?;
    let current = locked_rule(&mut tx, listing_id, rule_id).await?;
    if current.rule.kind.name() != input.kind.name() {
        return Err(DbError::EarlyBird(EarlyBirdRuleError::KindImmutable));
    }
    let (lead_days, book_by, window_start, window_end) = kind_columns(&input.kind);
    let record = sqlx::query_as!(
        RuleRow,
        r#"
        UPDATE listing_early_bird_rule
        SET percent = $3, lead_days = $4, book_by = $5, window_start = $6, window_end = $7
        WHERE id = $1 AND listing_id = $2 AND deleted_at IS NULL
        RETURNING id, listing_id, kind, percent, lead_days, book_by, window_start, window_end,
            is_active, created_at, updated_at
        "#,
        rule_id,
        listing_id,
        input.percent,
        lead_days,
        book_by,
        window_start,
        window_end
    )
    .fetch_one(&mut *tx)
    .await?
    .into_record()?;
    tx.commit().await?;
    Ok(record)
}

/// Pauses or resumes a rule. Resuming re-checks it against `today`, so an
/// expired deadline rule can't be resumed.
#[tracing::instrument(skip(pool))]
pub async fn set_active(
    pool: &PgPool,
    listing_id: Uuid,
    rule_id: Uuid,
    active: bool,
    today: NaiveDate,
) -> Result<EarlyBirdRuleRecord> {
    let mut tx = pool.begin().await?;
    lock_listing(&mut tx, listing_id).await?;
    let current = locked_rule(&mut tx, listing_id, rule_id).await?;
    if active {
        let input = EarlyBirdRuleInput {
            kind: current.rule.kind.clone(),
            percent: current.rule.percent,
        };
        validate_rule(&input, today).map_err(DbError::EarlyBird)?;
    }
    let record = sqlx::query_as!(
        RuleRow,
        r#"
        UPDATE listing_early_bird_rule SET is_active = $3
        WHERE id = $1 AND listing_id = $2 AND deleted_at IS NULL
        RETURNING id, listing_id, kind, percent, lead_days, book_by, window_start, window_end,
            is_active, created_at, updated_at
        "#,
        rule_id,
        listing_id,
        active
    )
    .fetch_one(&mut *tx)
    .await?
    .into_record()?;
    tx.commit().await?;
    Ok(record)
}

/// Soft-deletes a rule. Bookings that used it keep their copy of its terms.
#[tracing::instrument(skip(pool))]
pub async fn soft_delete(pool: &PgPool, listing_id: Uuid, rule_id: Uuid) -> Result<()> {
    let mut tx = pool.begin().await?;
    lock_listing(&mut tx, listing_id).await?;
    let deleted = sqlx::query!(
        "UPDATE listing_early_bird_rule SET deleted_at = NOW()
         WHERE id = $1 AND listing_id = $2 AND deleted_at IS NULL",
        rule_id,
        listing_id
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if deleted == 0 {
        return Err(DbError::EarlyBirdRuleNotFound);
    }
    tx.commit().await?;
    Ok(())
}
