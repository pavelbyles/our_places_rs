//! The host payout ledger records the early-bird discount the host funded
//! (#146): in the host's currency at confirmation, again on a revision, and
//! zero when a cancelled payout reopens for the retained amount.

use super::unavailable_ranges_tests::{HOLD_MINUTES, day, host, listing, new_booking, user};
use super::{create_booking, update_booking};
use crate::models::{BookingStatus, SupplierInfo, UpdatedBooking, UserRole};
use common::early_bird::{EarlyBirdKind, EarlyBirdTerms};
use rust_decimal::Decimal;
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

fn supplier() -> SupplierInfo {
    SupplierInfo {
        supplier_name: "Our Places Jamaica Limited".to_string(),
        supplier_address: "Main Street, Ocho Rios, Jamaica".to_string(),
        supplier_trn: "000-111-222".to_string(),
    }
}

/// A confirmed 2-night stay at 200 (400) with a 40.00 early bird, whose host
/// is paid in JMD at 160.
async fn confirmed_in_jmd(pool: &PgPool) -> Uuid {
    let host_id = host(pool).await;
    sqlx::query(r#"UPDATE "user" SET default_currency = 'JMD' WHERE id = $1"#)
        .bind(host_id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO currency_exchange_rates (base_currency, target_currency, rate, effective_at)
         VALUES ('USD', 'JMD', 160, NOW() - INTERVAL '1 hour')
         ON CONFLICT DO NOTHING",
    )
    .execute(pool)
    .await
    .unwrap();
    let villa = listing(pool, host_id).await;
    let rule_id: Uuid = sqlx::query_scalar(
        "INSERT INTO listing_early_bird_rule (listing_id, kind, percent, lead_days)
         VALUES ($1, 'lead_time', 10, 30) RETURNING id",
    )
    .bind(villa)
    .fetch_one(pool)
    .await
    .unwrap();
    let guest = user(pool, UserRole::Booker).await;
    let mut hold = new_booking(guest, villa, day(4, 1), day(4, 3));
    hold.early_bird_terms = Some(EarlyBirdTerms {
        rule_id,
        kind: EarlyBirdKind::LeadTime { lead_days: 30 },
        percent: dec!(10),
    });
    hold.early_bird_discount = dec!(40.00);
    let booking = create_booking(pool, &hold, HOLD_MINUTES).await.unwrap();
    update_booking(
        pool,
        booking.id,
        &UpdatedBooking {
            status: Some(BookingStatus::Confirmed),
            ..Default::default()
        },
        &supplier(),
    )
    .await
    .unwrap();
    booking.id
}

async fn ledger(pool: &PgPool, booking_id: Uuid) -> (String, Decimal, Decimal) {
    sqlx::query_as(
        "SELECT currency, gross_amount, early_bird_discount_amount
         FROM host_payout_ledger WHERE booking_id = $1",
    )
    .bind(booking_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn confirmation_records_the_early_bird_in_the_host_currency() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let id = confirmed_in_jmd(&pool).await;

    // Gross is the stay after the early bird: 360 × 160; E is 40 × 160.
    let (currency, gross, early_bird) = ledger(&pool, id).await;
    assert_eq!(currency.trim(), "JMD");
    assert_eq!(gross, dec!(57600.00));
    assert_eq!(early_bird, dec!(6400.00));
}

#[tokio::test]
async fn a_revision_updates_it_and_a_reopen_zeroes_it() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let id = confirmed_in_jmd(&pool).await;

    let current = super::get_booking_by_id(&pool, id).await.unwrap();
    update_booking(
        &pool,
        id,
        &UpdatedBooking {
            number_of_persons: Some(3),
            replace_discounts: true,
            early_bird_terms: current.early_bird_terms.map(|t| t.0),
            early_bird_discount: dec!(20.00),
            sub_total_price: Some(dec!(400.00)),
            total_price: Some(dec!(380.00)),
            ..Default::default()
        },
        &supplier(),
    )
    .await
    .unwrap();
    let (_, gross, early_bird) = ledger(&pool, id).await;
    assert_eq!(early_bird, dec!(3200.00));
    assert_eq!(gross, dec!(60800.00));

    let ledger_id: Uuid = sqlx::query_scalar(
        "UPDATE host_payout_ledger SET status = 'cancelled'
         WHERE booking_id = $1 RETURNING id",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    crate::payout_ledger::reopen_payout_as_retained(&mut conn, ledger_id, dec!(100.00))
        .await
        .unwrap();
    let (_, gross, early_bird) = ledger(&pool, id).await;
    assert_eq!(gross, dec!(16000.00));
    assert_eq!(early_bird, Decimal::ZERO);
}
