//! Schema and constraint tests for the early-bird migration (#146).

use crate::promo_tests::{migrated_db, raw_booking, raw_listing, raw_user};
use sqlx::PgPool;
use sqlx_db_tester::TestPg;
use std::path::{Path, PathBuf};
use uuid::Uuid;

const MIGRATION: &str = "_early_bird_rules.sql";

fn migration_path() -> PathBuf {
    let name = std::fs::read_dir("migrations")
        .expect("read migrations dir")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| n.ends_with(MIGRATION))
        .expect("early-bird migration exists");
    Path::new("migrations").join(name)
}

/// A database with every migration before this one applied.
fn db_before_migration() -> (TestPg, PathBuf) {
    let dir = std::env::temp_dir().join(format!("early-bird-before-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&dir).expect("temp migrations dir");
    let ours = migration_path();
    for entry in std::fs::read_dir("migrations").expect("read migrations dir") {
        let path = entry.expect("dir entry").path();
        if let Some(name) = path.file_name().filter(|n| Some(*n) != ours.file_name()) {
            std::fs::copy(&path, dir.join(name)).expect("copy migration");
        }
    }
    dotenvy::dotenv().ok();
    let url = std::env::var(crate::DATABASE_URL_ENV).expect("DATABASE_URL must be set");
    (TestPg::new(url, dir.clone()), dir)
}

async fn rule(pool: &PgPool, listing: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO listing_early_bird_rule (listing_id, kind, percent, lead_days)
         VALUES ($1, 'lead_time', 10, 30) RETURNING id",
    )
    .bind(listing)
    .fetch_one(pool)
    .await
    .expect("insert rule")
}

fn terms(rule_id: Uuid) -> serde_json::Value {
    serde_json::json!({ "rule_id": rule_id, "kind": "lead_time", "lead_days": 30, "percent": "10" })
}

/// Sets a booking's early-bird columns, returning whether the row was accepted.
async fn set_early_bird(
    pool: &PgPool,
    booking: Uuid,
    rule_id: Option<Uuid>,
    terms: Option<serde_json::Value>,
    discount: &str,
) -> bool {
    sqlx::query(
        "UPDATE booking SET early_bird_rule_id = $2, early_bird_terms = $3,
             early_bird_discount = $4::numeric
         WHERE id = $1",
    )
    .bind(booking)
    .bind(rule_id)
    .bind(terms)
    .bind(discount)
    .execute(pool)
    .await
    .is_ok()
}

#[tokio::test]
async fn applies_over_a_legacy_booking_whose_discount_exceeds_its_subtotal() {
    let (db, dir) = db_before_migration();
    let pool = db.get_pool().await;
    let host = raw_user(&pool).await;
    let villa = raw_listing(&pool, host).await;
    let legacy = raw_booking(&pool, host, villa, "confirmed").await;
    sqlx::query("UPDATE booking SET discount_value = 250 WHERE id = $1")
        .bind(legacy)
        .execute(&pool)
        .await
        .expect("legacy discount above the subtotal");

    let sql = std::fs::read_to_string(migration_path()).expect("read migration");
    let mut tx = pool.begin().await.expect("begin");
    sqlx::raw_sql(&sql)
        .execute(&mut *tx)
        .await
        .expect("migration applies over legacy rows");
    tx.commit().await.expect("commit");

    let discount: rust_decimal::Decimal =
        sqlx::query_scalar("SELECT early_bird_discount FROM booking WHERE id = $1")
            .bind(legacy)
            .fetch_one(&pool)
            .await
            .expect("legacy row defaults");
    assert_eq!(discount, rust_decimal::Decimal::ZERO);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn rule_checks_reject_mismatched_kinds_and_three_decimal_percents() {
    let db = migrated_db();
    let pool = db.get_pool().await;
    let villa = raw_listing(&pool, raw_user(&pool).await).await;
    let insert = |sql: &'static str| {
        let pool = pool.clone();
        async move { sqlx::query(sql).bind(villa).execute(&pool).await.is_ok() }
    };

    assert!(
        insert("INSERT INTO listing_early_bird_rule (listing_id, kind, percent, lead_days) VALUES ($1, 'lead_time', 12.5, 30)").await
    );
    assert!(
        insert("INSERT INTO listing_early_bird_rule (listing_id, kind, percent, book_by, window_start, window_end) VALUES ($1, 'booking_deadline', 15, '2030-03-31', '2030-12-20', '2031-01-05')").await
    );
    // Lead time with deadline fields.
    assert!(
        !insert("INSERT INTO listing_early_bird_rule (listing_id, kind, percent, lead_days, book_by) VALUES ($1, 'lead_time', 10, 30, '2030-03-31')").await
    );
    // Deadline without its window.
    assert!(
        !insert("INSERT INTO listing_early_bird_rule (listing_id, kind, percent, book_by) VALUES ($1, 'booking_deadline', 10, '2030-03-31')").await
    );
    // Window ending before it starts.
    assert!(
        !insert("INSERT INTO listing_early_bird_rule (listing_id, kind, percent, book_by, window_start, window_end) VALUES ($1, 'booking_deadline', 10, '2030-03-31', '2030-12-20', '2030-12-19')").await
    );
    // scale(percent) = 3, 0, 100 and an unknown kind.
    assert!(
        !insert("INSERT INTO listing_early_bird_rule (listing_id, kind, percent, lead_days) VALUES ($1, 'lead_time', 12.345, 30)").await
    );
    assert!(
        !insert("INSERT INTO listing_early_bird_rule (listing_id, kind, percent, lead_days) VALUES ($1, 'lead_time', 0, 30)").await
    );
    assert!(
        !insert("INSERT INTO listing_early_bird_rule (listing_id, kind, percent, lead_days) VALUES ($1, 'lead_time', 100, 30)").await
    );
    assert!(
        !insert("INSERT INTO listing_early_bird_rule (listing_id, kind, percent, lead_days) VALUES ($1, 'last_minute', 10, 30)").await
    );
    assert!(
        !insert("INSERT INTO listing_early_bird_rule (listing_id, kind, percent, lead_days) VALUES ($1, 'lead_time', 10, 1096)").await
    );
}

#[tokio::test]
async fn booking_checks_keep_the_rule_terms_and_amount_consistent() {
    let db = migrated_db();
    let pool = db.get_pool().await;
    let guest = raw_user(&pool).await;
    let villa = raw_listing(&pool, raw_user(&pool).await).await;
    let booking = raw_booking(&pool, guest, villa, "confirmed").await; // subtotal 200
    let id = rule(&pool, villa).await;
    let other = rule(&pool, villa).await;

    assert!(
        !set_early_bird(&pool, booking, None, Some(terms(id)), "0").await,
        "terms without a rule id"
    );
    assert!(
        !set_early_bird(&pool, booking, Some(id), None, "0").await,
        "rule id without terms"
    );
    assert!(
        !set_early_bird(&pool, booking, None, None, "10").await,
        "an amount without terms"
    );
    assert!(
        !set_early_bird(&pool, booking, Some(other), Some(terms(id)), "10").await,
        "terms naming another rule"
    );
    assert!(
        !set_early_bird(&pool, booking, Some(id), Some(terms(id)), "200.01").await,
        "more than the stay"
    );
    assert!(
        !set_early_bird(&pool, booking, Some(id), Some(terms(id)), "-1").await,
        "negative"
    );
    assert!(set_early_bird(&pool, booking, Some(id), Some(terms(id)), "200.00").await);
    assert!(set_early_bird(&pool, booking, Some(id), Some(terms(id)), "0").await);
}

#[tokio::test]
async fn deleting_a_listing_cascades_to_unused_rules_but_not_used_ones() {
    let db = migrated_db();
    let pool = db.get_pool().await;
    let host = raw_user(&pool).await;

    let unused = raw_listing(&pool, host).await;
    let unused_rule = rule(&pool, unused).await;
    sqlx::query("DELETE FROM listing WHERE id = $1")
        .bind(unused)
        .execute(&pool)
        .await
        .expect("an unused rule cascades");
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM listing_early_bird_rule WHERE id = $1")
            .bind(unused_rule)
            .fetch_one(&pool)
            .await
            .expect("count");
    assert_eq!(left, 0);

    let used = raw_listing(&pool, host).await;
    let used_rule = rule(&pool, used).await;
    let booking = raw_booking(&pool, host, used, "confirmed").await;
    assert!(
        set_early_bird(
            &pool,
            booking,
            Some(used_rule),
            Some(terms(used_rule)),
            "20"
        )
        .await
    );
    // Delete the rule itself: the booking's own listing FK would mask its RESTRICT.
    let deleted = sqlx::query("DELETE FROM listing_early_bird_rule WHERE id = $1")
        .bind(used_rule)
        .execute(&pool)
        .await;
    assert!(
        deleted.is_err(),
        "a rule a booking used can't be hard-deleted"
    );
}

#[tokio::test]
async fn expiring_a_hold_writes_a_full_history_row() {
    let db = migrated_db();
    let pool = db.get_pool().await;
    let guest = raw_user(&pool).await;
    let villa = raw_listing(&pool, raw_user(&pool).await).await;
    let hold = raw_booking(&pool, guest, villa, "pending").await;
    let id = rule(&pool, villa).await;
    sqlx::query(
        "UPDATE booking SET expires_at = NOW() - INTERVAL '1 minute', addons_subtotal = 75.50,
             early_bird_rule_id = $2, early_bird_terms = $3, early_bird_discount = 20
         WHERE id = $1",
    )
    .bind(hold)
    .bind(id)
    .bind(terms(id))
    .execute(&pool)
    .await
    .expect("expire the hold");
    for (name, price) in [("Airport pickup", "50.50"), ("Chef", "25.00")] {
        sqlx::query(
            "INSERT INTO booking_addon (booking_id, name, pricing_unit, unit_price_listing,
                 unit_price_payment, quantity, nights, guests, is_taxable, line_subtotal, line_tax)
             VALUES ($1, $2, 'per_stay', $3::numeric, $3::numeric, 1, 2, 1, true, $3::numeric, 0)",
        )
        .bind(hold)
        .bind(name)
        .bind(price)
        .execute(&pool)
        .await
        .expect("insert add-on");
    }

    let flipped: i32 = sqlx::query_scalar("SELECT expire_stale_pending_holds()")
        .fetch_one(&pool)
        .await
        .expect("run expiry");
    assert_eq!(flipped, 1);

    let status: String = sqlx::query_scalar("SELECT status::text FROM booking WHERE id = $1")
        .bind(hold)
        .fetch_one(&pool)
        .await
        .expect("status");
    assert_eq!(status, "cancelled");

    let (snapshot, subtotal, rule_id, discount, reason): (
        serde_json::Value,
        rust_decimal::Decimal,
        Option<Uuid>,
        rust_decimal::Decimal,
        String,
    ) = sqlx::query_as(
        "SELECT addons_snapshot, addons_subtotal, early_bird_rule_id, early_bird_discount,
             change_reason
         FROM booking_history WHERE booking_id = $1",
    )
    .bind(hold)
    .fetch_one(&pool)
    .await
    .expect("one history row");
    assert_eq!(reason, "Hold expired");
    assert_eq!(subtotal, rust_decimal_macros::dec!(75.50));
    assert_eq!(rule_id, Some(id));
    assert_eq!(discount, rust_decimal_macros::dec!(20));
    let lines = snapshot.as_array().expect("an array");
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["name"], "Airport pickup");
    assert_eq!(lines[0]["unit_price_payment"], "50.50");
    assert_eq!(lines[0]["pricing_unit"], "per_stay");
    let parsed: Vec<common::addon::BookingAddonSnapshot> =
        serde_json::from_value(snapshot.clone()).expect("the Rust snapshot shape");
    assert_eq!(parsed[1].line_subtotal, rust_decimal_macros::dec!(25.00));

    let again: i32 = sqlx::query_scalar("SELECT expire_stale_pending_holds()")
        .fetch_one(&pool)
        .await
        .expect("run expiry again");
    assert_eq!(again, 0);
}
