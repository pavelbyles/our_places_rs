//! Early-bird rule repository (#146).

use crate::early_bird::{
    create, list_for_listing, offered_for_listing, offered_for_listings, set_active, soft_delete,
    update,
};
use crate::error::DbError;
use crate::promo_tests::{migrated_db, raw_listing, raw_user};
use chrono::{Duration, NaiveDate};
use common::early_bird::{EarlyBirdKind, EarlyBirdRuleError, EarlyBirdRuleInput, is_offered};
use rust_decimal_macros::dec;
use sqlx::PgPool;
use uuid::Uuid;

fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2030, 1, 15).unwrap_or_default()
}

fn lead(days: i32) -> EarlyBirdRuleInput {
    EarlyBirdRuleInput {
        kind: EarlyBirdKind::LeadTime { lead_days: days },
        percent: dec!(10),
    }
}

fn deadline(book_by: NaiveDate, window_end: NaiveDate) -> EarlyBirdRuleInput {
    EarlyBirdRuleInput {
        kind: EarlyBirdKind::BookingDeadline {
            book_by,
            window_start: window_end - Duration::days(3),
            window_end,
        },
        percent: dec!(15),
    }
}

/// Inserts a rule without validation, as an old rule would sit in the table.
async fn raw_deadline(
    pool: &PgPool,
    listing: Uuid,
    book_by: NaiveDate,
    window_end: NaiveDate,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO listing_early_bird_rule (listing_id, kind, percent, book_by, window_start, window_end)
         VALUES ($1, 'booking_deadline', 15, $2, $3 - 3, $3) RETURNING id",
    )
    .bind(listing)
    .bind(book_by)
    .bind(window_end)
    .fetch_one(pool)
    .await
    .expect("insert deadline rule")
}

async fn villa(pool: &PgPool) -> Uuid {
    raw_listing(pool, raw_user(pool).await).await
}

fn not_found<T>(result: Result<T, DbError>) -> bool {
    matches!(result, Err(DbError::EarlyBirdRuleNotFound))
}

fn ids(rules: &[common::early_bird::EarlyBirdRule]) -> Vec<Uuid> {
    rules.iter().map(|r| r.id).collect()
}

#[tokio::test]
async fn paused_deleted_and_expired_rules_are_not_offered() {
    let db = migrated_db();
    let pool = db.get_pool().await;
    let listing = villa(&pool).await;
    let live = create(&pool, listing, &lead(30), today())
        .await
        .expect("live");
    let paused = create(&pool, listing, &lead(60), today())
        .await
        .expect("paused");
    set_active(&pool, listing, paused.rule.id, false, today())
        .await
        .expect("pause");
    let gone = create(&pool, listing, &lead(90), today())
        .await
        .expect("gone");
    soft_delete(&pool, listing, gone.rule.id)
        .await
        .expect("delete");
    let past = today() - Duration::days(1);
    let expired = raw_deadline(&pool, listing, past, today() + Duration::days(30)).await;

    let offered = offered_for_listing(&pool, listing, today())
        .await
        .expect("offered");
    assert_eq!(ids(&offered), vec![live.rule.id]);

    let managed = list_for_listing(&pool, listing, true).await.expect("list");
    let managed_ids: Vec<_> = managed.iter().map(|r| r.rule.id).collect();
    assert_eq!(managed_ids, vec![live.rule.id, paused.rule.id, expired]);
    let active_only = list_for_listing(&pool, listing, false).await.expect("list");
    assert_eq!(
        active_only.len(),
        2,
        "paused rules are hidden, expired ones listed"
    );
}

#[tokio::test]
async fn the_sql_filter_agrees_with_is_offered_at_the_boundaries() {
    let db = migrated_db();
    let pool = db.get_pool().await;
    let listing = villa(&pool).await;
    let (t, y) = (today(), today() - Duration::days(1));
    let mut expected = Vec::new();
    for (book_by, window_end) in [(t, t), (y, t), (t, y), (y, y), (t + Duration::days(9), t)] {
        let id = raw_deadline(&pool, listing, book_by, window_end).await;
        let managed = list_for_listing(&pool, listing, true).await.expect("list");
        let record = managed.iter().find(|r| r.rule.id == id).expect("listed");
        if is_offered(&record.rule, t) {
            expected.push(id);
        }
    }
    let offered = offered_for_listing(&pool, listing, t)
        .await
        .expect("offered");
    assert_eq!(ids(&offered), expected);
    assert_eq!(expected.len(), 2, "only (t, t) and (t+9, t) are offered");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_creates_stop_at_twenty() {
    let db = migrated_db();
    let pool = db.get_pool().await;
    let listing = villa(&pool).await;
    for days in 1..=19 {
        create(&pool, listing, &lead(days), today())
            .await
            .expect("seed");
    }
    // A paused rule still counts, so pause one.
    let first = list_for_listing(&pool, listing, true).await.expect("list")[0]
        .rule
        .id;
    set_active(&pool, listing, first, false, today())
        .await
        .expect("pause");

    let mut racers = tokio::task::JoinSet::new();
    for days in 100..105 {
        let pool = pool.clone();
        racers.spawn(async move { create(&pool, listing, &lead(days), today()).await });
    }
    let mut created = 0;
    let mut refused = 0;
    while let Some(joined) = racers.join_next().await {
        match joined.expect("task") {
            Ok(_) => created += 1,
            Err(DbError::EarlyBirdRuleLimit) => refused += 1,
            Err(e) => panic!("unexpected: {e}"),
        }
    }
    assert_eq!((created, refused), (1, 4));
    assert_eq!(
        list_for_listing(&pool, listing, true)
            .await
            .expect("list")
            .len(),
        20
    );
}

#[tokio::test]
async fn writes_are_scoped_to_the_listing_and_to_live_rules() {
    let db = migrated_db();
    let pool = db.get_pool().await;
    let mine = villa(&pool).await;
    let theirs = villa(&pool).await;
    let rule = create(&pool, theirs, &lead(30), today())
        .await
        .expect("rule")
        .rule
        .id;
    assert!(not_found(
        update(&pool, mine, rule, &lead(45), today()).await
    ));
    assert!(not_found(
        set_active(&pool, mine, rule, false, today()).await
    ));
    assert!(not_found(soft_delete(&pool, mine, rule).await));

    soft_delete(&pool, theirs, rule).await.expect("delete");
    assert!(not_found(
        update(&pool, theirs, rule, &lead(45), today()).await
    ));
    assert!(not_found(soft_delete(&pool, theirs, rule).await));

    let missing = create(&pool, Uuid::now_v7(), &lead(30), today()).await;
    assert!(matches!(
        missing,
        Err(DbError::Sqlx(sqlx::Error::RowNotFound))
    ));
}

#[tokio::test]
async fn edits_keep_the_kind_and_resuming_rechecks_the_window() {
    let db = migrated_db();
    let pool = db.get_pool().await;
    let listing = villa(&pool).await;
    let rule = create(&pool, listing, &lead(30), today())
        .await
        .expect("rule")
        .rule
        .id;

    let edited = update(&pool, listing, rule, &lead(45), today())
        .await
        .expect("edit");
    assert_eq!(edited.rule.kind, EarlyBirdKind::LeadTime { lead_days: 45 });
    let changed_kind = update(&pool, listing, rule, &deadline(today(), today()), today()).await;
    assert!(matches!(
        changed_kind,
        Err(DbError::EarlyBird(EarlyBirdRuleError::KindImmutable))
    ));
    let invalid = create(&pool, listing, &lead(0), today()).await;
    assert!(matches!(
        invalid,
        Err(DbError::EarlyBird(EarlyBirdRuleError::InvalidLeadDays))
    ));

    let ended = raw_deadline(&pool, listing, today(), today() - Duration::days(1)).await;
    set_active(&pool, listing, ended, false, today())
        .await
        .expect("pausing is always allowed");
    let resumed = set_active(&pool, listing, ended, true, today()).await;
    assert!(matches!(
        resumed,
        Err(DbError::EarlyBird(EarlyBirdRuleError::WindowEnded))
    ));
}

#[tokio::test]
async fn offered_rules_for_a_search_page_come_back_by_listing() {
    let db = migrated_db();
    let pool = db.get_pool().await;
    let host = raw_user(&pool).await;
    let mut listings = Vec::new();
    for i in 0..50 {
        let listing = raw_listing(&pool, host).await;
        if i % 2 == 0 {
            create(&pool, listing, &lead(30), today())
                .await
                .expect("rule");
        }
        listings.push(listing);
    }
    let offered = offered_for_listings(&pool, &listings, today())
        .await
        .expect("offered");
    assert_eq!(offered.len(), 25);
    assert!(
        listings
            .iter()
            .step_by(2)
            .all(|l| offered.get(l).is_some_and(|r| r.len() == 1))
    );
    assert!(
        offered_for_listings(&pool, &[], today())
            .await
            .expect("empty")
            .is_empty()
    );
}
