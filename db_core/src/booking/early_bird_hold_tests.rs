//! The hold re-checks the early-bird match under the listing lock (#146 D11).

use super::unavailable_ranges_tests::{HOLD_MINUTES, day, host, listing, new_booking, user};
use super::{create_booking, get_booking_by_id};
use crate::error::DbError;
use crate::models::{EarlyBirdCheck, NewBooking, UserRole};
use chrono::NaiveDate;
use common::early_bird::{EarlyBirdRule, EarlyBirdStay, select};
use rust_decimal_macros::dec;
use sqlx::PgPool;
use sqlx_db_tester::TestPg;
use std::path::Path;
use uuid::Uuid;

fn test_db() -> TestPg {
    dotenvy::dotenv().ok();
    let db_url = std::env::var(crate::DATABASE_URL_ENV)
        .unwrap_or_else(|_| "postgres://postgres:password@localhost:5432/our_places".into());
    TestPg::new(db_url, Path::new("migrations"))
}

fn booked_on() -> NaiveDate {
    NaiveDate::from_ymd_opt(2030, 1, 15).unwrap_or_default()
}

/// The 2 nights at 200.00 that `new_booking` prices, from 1 April.
fn stay() -> EarlyBirdStay {
    EarlyBirdStay::new(
        day(4, 1),
        vec![(day(4, 1), dec!(200.00)), (day(4, 2), dec!(200.00))],
        dec!(400.00),
        dec!(400.00),
    )
}

async fn rule(pool: &PgPool, listing_id: Uuid, percent: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO listing_early_bird_rule (listing_id, kind, percent, lead_days)
         VALUES ($1, 'lead_time', $2::numeric, 30) RETURNING id",
    )
    .bind(listing_id)
    .bind(percent)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A hold priced the way `price_stay` would: matched against the offered rules.
async fn priced_hold(pool: &PgPool, listing_id: Uuid) -> NewBooking {
    let rules: Vec<EarlyBirdRule> =
        crate::early_bird::offered_for_listing(pool, listing_id, booked_on())
            .await
            .unwrap();
    let applied = select(&rules, &stay(), booked_on()).unwrap();
    let guest = user(pool, UserRole::Booker).await;
    let mut hold = new_booking(guest, listing_id, day(4, 1), day(4, 3));
    hold.early_bird_terms = applied.as_ref().map(|a| a.terms.clone());
    hold.early_bird_discount = applied.map_or(dec!(0), |a| a.amount);
    hold.total_price -= hold.early_bird_discount;
    hold.early_bird_check = Some(EarlyBirdCheck {
        booked_on: booked_on(),
        stay: stay(),
    });
    hold
}

async fn rows_for(pool: &PgPool, guest: Uuid) -> (i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM booking WHERE guest_id = $1),
                (SELECT count(*) FROM booking_history WHERE guest_id = $1)",
    )
    .bind(guest)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn an_unchanged_match_holds_and_stores_the_rule() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let villa = listing(&pool, host(&pool).await).await;
    let id = rule(&pool, villa, "10").await;
    let hold = priced_hold(&pool, villa).await;

    let booking = create_booking(&pool, &hold, HOLD_MINUTES).await.unwrap();
    assert_eq!(booking.early_bird_rule_id, Some(id));
    assert_eq!(booking.early_bird_discount, dec!(40.00));
    assert_eq!(booking.early_bird_terms.map(|t| t.0), hold.early_bird_terms);
}

#[tokio::test]
async fn a_stay_with_no_rule_holds_with_no_early_bird() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let villa = listing(&pool, host(&pool).await).await;
    let hold = priced_hold(&pool, villa).await;

    let booking = create_booking(&pool, &hold, HOLD_MINUTES).await.unwrap();
    assert_eq!(booking.early_bird_rule_id, None);
    assert_eq!(booking.early_bird_discount, dec!(0));
}

/// A named change to a rule, as the SQL that makes it.
type RuleChange = (&'static str, fn(Uuid) -> String);

#[tokio::test]
async fn a_rule_change_before_the_lock_refuses_the_hold_and_writes_nothing() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let changes: [RuleChange; 3] = [
        ("paused", |id| {
            format!("UPDATE listing_early_bird_rule SET is_active = false WHERE id = '{id}'")
        }),
        ("edited", |id| {
            format!("UPDATE listing_early_bird_rule SET percent = 15 WHERE id = '{id}'")
        }),
        ("outbid", |id| {
            format!(
                "INSERT INTO listing_early_bird_rule (listing_id, kind, percent, lead_days)
             SELECT listing_id, 'lead_time', 20, 7 FROM listing_early_bird_rule WHERE id = '{id}'"
            )
        }),
    ];
    for (name, change) in changes {
        let villa = listing(&pool, host(&pool).await).await;
        let id = rule(&pool, villa, "10").await;
        let hold = priced_hold(&pool, villa).await;
        sqlx::query(&change(id)).execute(&pool).await.unwrap();

        let refused = create_booking(&pool, &hold, HOLD_MINUTES).await;
        assert!(
            matches!(refused, Err(DbError::PriceChanged)),
            "{name}: {refused:?}"
        );
        assert_eq!(rows_for(&pool, hold.guest_id).await, (0, 0), "{name}");
    }
}

#[tokio::test]
async fn a_new_rule_on_a_stay_priced_without_one_refuses_the_hold() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let villa = listing(&pool, host(&pool).await).await;
    let hold = priced_hold(&pool, villa).await;
    rule(&pool, villa, "5").await;

    let refused = create_booking(&pool, &hold, HOLD_MINUTES).await;
    assert!(matches!(refused, Err(DbError::PriceChanged)), "{refused:?}");
}

#[tokio::test]
async fn a_hold_without_a_check_honours_its_price() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let villa = listing(&pool, host(&pool).await).await;
    rule(&pool, villa, "10").await;
    let mut hold = priced_hold(&pool, villa).await;
    hold.early_bird_check = None;
    sqlx::query("UPDATE listing_early_bird_rule SET is_active = false WHERE listing_id = $1")
        .bind(villa)
        .execute(&pool)
        .await
        .unwrap();

    let booking = create_booking(&pool, &hold, HOLD_MINUTES).await.unwrap();
    assert_eq!(booking.early_bird_discount, dec!(40.00));
}

#[tokio::test]
async fn editing_or_deleting_the_rule_later_leaves_the_booking_alone() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let villa = listing(&pool, host(&pool).await).await;
    let id = rule(&pool, villa, "10").await;
    let booking = create_booking(&pool, &priced_hold(&pool, villa).await, HOLD_MINUTES)
        .await
        .unwrap();

    crate::early_bird::update(
        &pool,
        villa,
        id,
        &common::early_bird::EarlyBirdRuleInput {
            kind: common::early_bird::EarlyBirdKind::LeadTime { lead_days: 60 },
            percent: dec!(25),
        },
        booked_on(),
    )
    .await
    .unwrap();
    crate::early_bird::soft_delete(&pool, villa, id)
        .await
        .unwrap();

    let after = get_booking_by_id(&pool, booking.id).await.unwrap();
    assert_eq!(after.early_bird_discount, dec!(40.00));
    assert_eq!(after.early_bird_terms.map(|t| t.0.percent), Some(dec!(10)));
}
