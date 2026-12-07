//! A booking's early-bird columns (#146): stored on the hold, netted out of
//! the host's gross and refunds, written outright on repricing, and copied
//! into history the same way by Rust and by the expiry function.

use super::unavailable_ranges_tests::{HOLD_MINUTES, day, host, listing, new_booking, user};
use super::{create_booking, get_booking_history, update_booking};
use crate::models::{Booking, BookingStatus, SupplierInfo, UpdatedBooking, UserRole};
use common::early_bird::{EarlyBirdKind, EarlyBirdTerms};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::{PgPool, Row};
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

fn set_status(status: BookingStatus) -> UpdatedBooking {
    UpdatedBooking {
        status: Some(status),
        ..Default::default()
    }
}

/// A 10% lead-time rule on `listing_id`, as saved terms.
async fn lead_time_terms(pool: &PgPool, listing_id: Uuid) -> EarlyBirdTerms {
    let rule_id: Uuid = sqlx::query_scalar(
        "INSERT INTO listing_early_bird_rule (listing_id, kind, percent, lead_days)
         VALUES ($1, 'lead_time', 10, 30) RETURNING id",
    )
    .bind(listing_id)
    .fetch_one(pool)
    .await
    .unwrap();
    EarlyBirdTerms {
        rule_id,
        kind: EarlyBirdKind::LeadTime { lead_days: 30 },
        percent: dec!(10),
    }
}

/// A 400.00 hold with a 40.00 early bird (net 360.00), at 10% commission.
async fn early_bird_hold(pool: &PgPool) -> Booking {
    let villa = listing(pool, host(pool).await).await;
    let terms = lead_time_terms(pool, villa).await;
    let guest = user(pool, UserRole::Booker).await;
    let mut hold = new_booking(guest, villa, day(4, 1), day(4, 3));
    hold.early_bird_terms = Some(terms);
    hold.early_bird_discount = dec!(40.00);
    create_booking(pool, &hold, HOLD_MINUTES).await.unwrap()
}

async fn ledger_rows(pool: &PgPool, booking_id: Uuid) -> Vec<(String, Decimal)> {
    sqlx::query(
        "SELECT status::text AS status, gross_amount FROM host_payout_ledger
         WHERE booking_id = $1 ORDER BY created_at",
    )
    .bind(booking_id)
    .fetch_all(pool)
    .await
    .unwrap()
    .iter()
    .map(|r| (r.get("status"), r.get("gross_amount")))
    .collect()
}

#[tokio::test]
async fn a_hold_stores_the_early_bird_and_nets_it_out_of_the_stay() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let hold = early_bird_hold(&pool).await;

    assert_eq!(hold.early_bird_discount, dec!(40.00));
    let terms = hold.early_bird_terms.as_ref().map(|t| t.0.clone());
    assert_eq!(hold.early_bird_rule_id, terms.as_ref().map(|t| t.rule_id));
    assert_eq!(hold.accommodation_net(), dec!(360.00));

    let history = get_booking_history(&pool, hold.id).await.unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].early_bird_discount, dec!(40.00));
    assert_eq!(history[0].early_bird_rule_id, hold.early_bird_rule_id);
    assert_eq!(
        history[0].early_bird_terms.as_ref().map(|t| t.0.clone()),
        terms
    );
}

#[tokio::test]
async fn the_host_is_paid_on_the_stay_after_the_early_bird() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let hold = early_bird_hold(&pool).await;
    update_booking(
        &pool,
        hold.id,
        &set_status(BookingStatus::Confirmed),
        &supplier(),
    )
    .await
    .unwrap();

    assert_eq!(
        ledger_rows(&pool, hold.id).await,
        vec![("pending".to_string(), dec!(360.00))]
    );
}

#[tokio::test]
async fn a_partial_refund_retains_half_of_the_net_after_the_early_bird() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let hold = early_bird_hold(&pool).await;
    update_booking(
        &pool,
        hold.id,
        &set_status(BookingStatus::Confirmed),
        &supplier(),
    )
    .await
    .unwrap();
    // Moderate, 3 days out: half the accommodation is refunded.
    sqlx::query(
        "UPDATE booking SET cancellation_policy = 'moderate',
             date_from = CURRENT_DATE + 3, date_to = CURRENT_DATE + 5 WHERE id = $1",
    )
    .bind(hold.id)
    .execute(&pool)
    .await
    .unwrap();

    update_booking(
        &pool,
        hold.id,
        &set_status(BookingStatus::Cancelled),
        &supplier(),
    )
    .await
    .unwrap();

    assert_eq!(
        ledger_rows(&pool, hold.id).await,
        vec![("pending".to_string(), dec!(180.00))]
    );
}

#[tokio::test]
async fn a_full_refund_retains_nothing_with_an_early_bird() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let hold = early_bird_hold(&pool).await;
    update_booking(
        &pool,
        hold.id,
        &set_status(BookingStatus::Confirmed),
        &supplier(),
    )
    .await
    .unwrap();

    update_booking(
        &pool,
        hold.id,
        &set_status(BookingStatus::Cancelled),
        &supplier(),
    )
    .await
    .unwrap();

    assert_eq!(
        ledger_rows(&pool, hold.id).await,
        vec![("cancelled".to_string(), dec!(360.00))]
    );
}

#[tokio::test]
async fn repricing_writes_the_early_bird_outright_and_other_updates_keep_it() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let hold = early_bird_hold(&pool).await;

    let kept = update_booking(
        &pool,
        hold.id,
        &UpdatedBooking {
            door_access_code: Some("1234".to_string()),
            ..Default::default()
        },
        &supplier(),
    )
    .await
    .unwrap();
    assert_eq!(kept.early_bird_discount, dec!(40.00));
    assert!(kept.early_bird_terms.is_some());
    let confirmed = update_booking(
        &pool,
        hold.id,
        &set_status(BookingStatus::Confirmed),
        &supplier(),
    )
    .await
    .unwrap();
    assert_eq!(confirmed.early_bird_discount, dec!(40.00));

    let cleared = update_booking(
        &pool,
        hold.id,
        &UpdatedBooking {
            date_to: Some(day(4, 4)),
            total_days: Some(3),
            sub_total_price: Some(dec!(600.00)),
            replace_discounts: true,
            ..Default::default()
        },
        &supplier(),
    )
    .await
    .unwrap();
    assert_eq!(cleared.early_bird_rule_id, None);
    assert!(cleared.early_bird_terms.is_none());
    assert_eq!(cleared.early_bird_discount, Decimal::ZERO);
    assert_eq!(cleared.accommodation_net(), dec!(600.00));
}

#[tokio::test]
async fn the_expiry_function_writes_the_same_history_as_rust() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let hold = early_bird_hold(&pool).await;
    for (name, price) in [("Airport pickup", "50.50"), ("Chef", "25.00")] {
        sqlx::query(
            "INSERT INTO booking_addon (booking_id, name, pricing_unit, unit_price_listing,
                 unit_price_payment, quantity, nights, guests, is_taxable, line_subtotal, line_tax,
                 created_at)
             VALUES ($1, $2, 'per_stay', $3::numeric, $3::numeric, 1, 2, 1, true, $3::numeric, 0,
                 date_trunc('second', NOW()) + make_interval(secs => length($2) / 1000.0))",
        )
        .bind(hold.id)
        .bind(name)
        .bind(price)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query("UPDATE booking SET addons_subtotal = 75.50 WHERE id = $1")
        .bind(hold.id)
        .execute(&pool)
        .await
        .unwrap();
    // A Rust-written row with the add-ons, then the function's.
    update_booking(
        &pool,
        hold.id,
        &UpdatedBooking {
            door_access_code: Some("1234".to_string()),
            ..Default::default()
        },
        &supplier(),
    )
    .await
    .unwrap();
    sqlx::query("UPDATE booking SET expires_at = NOW() - INTERVAL '1 minute' WHERE id = $1")
        .bind(hold.id)
        .execute(&pool)
        .await
        .unwrap();
    let flipped: i32 = sqlx::query_scalar("SELECT expire_stale_pending_holds()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(flipped, 1);

    let shared = "booking_id, confirmation_code, guest_id, listing_id, date_from, date_to,
        currency, daily_rate, number_of_persons, total_days, sub_total_price, discount_value,
        tax_value, fee_breakdown::text, total_price, cancellation_policy::text, metadata::text,
        door_access_code, cleaning_fee, damage_deposit, platform_fee, tax_rate, exchange_rate,
        promo_code_id, promo_terms::text, promo_stay_discount, promo_cleaning_discount,
        addons_subtotal, early_bird_rule_id, early_bird_terms::text, early_bird_discount";
    let rows: Vec<String> = sqlx::query_scalar(&format!(
        "SELECT row({shared})::text FROM booking_history
         WHERE booking_id = $1 AND change_reason <> 'Booking created'
         ORDER BY created_at, (change_reason = 'Hold expired')"
    ))
    .bind(hold.id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2, "{rows:#?}");
    assert_eq!(rows[0], rows[1]);

    // Add-on snapshots match as values: sqlx gives a zero amount scale 0 ("0"
    // rather than "0.00") and chrono writes "Z" rather than "+00:00", so the
    // bytes differ but every amount is a JSON string, never a float.
    let snapshots: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT addons_snapshot FROM booking_history
         WHERE booking_id = $1 AND change_reason <> 'Booking created'
         ORDER BY created_at, (change_reason = 'Hold expired')",
    )
    .bind(hold.id)
    .fetch_all(&pool)
    .await
    .unwrap();
    let parsed: Vec<Vec<common::addon::BookingAddonSnapshot>> = snapshots
        .iter()
        .map(|s| serde_json::from_value(s.clone()).unwrap())
        .collect();
    assert_eq!(parsed[0], parsed[1]);
    assert_eq!(parsed[1].len(), 2);
    for line in snapshots[1].as_array().unwrap() {
        for money in [
            "unit_price_listing",
            "unit_price_payment",
            "line_subtotal",
            "line_tax",
        ] {
            assert!(line[money].is_string(), "{money} is {}", line[money]);
        }
    }
}

#[tokio::test]
async fn a_same_dates_repricing_on_stale_terms_is_refused_under_the_lock() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let hold = early_bird_hold(&pool).await;
    update_booking(
        &pool,
        hold.id,
        &set_status(BookingStatus::Confirmed),
        &supplier(),
    )
    .await
    .unwrap();
    let saved = hold.early_bird_terms.as_ref().map(|t| t.0.clone());
    let stale = saved.clone().map(|terms| EarlyBirdTerms {
        percent: dec!(15),
        ..terms
    });
    let repriced = |expected: Option<EarlyBirdTerms>| UpdatedBooking {
        number_of_persons: Some(3),
        replace_discounts: true,
        early_bird_terms: saved.clone(),
        early_bird_discount: dec!(40.00),
        expected_early_bird: Some(crate::models::ExpectedEarlyBird { terms: expected }),
        ..Default::default()
    };

    let refused = update_booking(&pool, hold.id, &repriced(stale), &supplier()).await;
    assert!(
        matches!(refused, Err(crate::error::DbError::PriceChanged)),
        "{refused:?}"
    );
    let refused = update_booking(&pool, hold.id, &repriced(None), &supplier()).await;
    assert!(
        matches!(refused, Err(crate::error::DbError::PriceChanged)),
        "{refused:?}"
    );

    let updated = update_booking(&pool, hold.id, &repriced(saved.clone()), &supplier())
        .await
        .unwrap();
    assert_eq!(updated.number_of_persons, 3);
    assert_eq!(updated.early_bird_terms.map(|t| t.0), saved);
}
