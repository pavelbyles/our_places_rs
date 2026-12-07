//! Early birds on reservation changes (#146 D2, D12, D14).
//!
//! The scene is a 200/night villa (cleaning 50, 2 guests included, 25 per
//! extra guest); a 3-night stay is 600 and a 10% early bird takes 60.

use super::booking_update_characterization_tests::{Hold, amount, confirmed_booking, scene};
use super::request_api_tests::bearer;
use super::reservation_change_addon_tests::CountingGateway;
use crate::payment_gateway::PaymentSettlementGateway;
use actix_web::{App, test, web};
use chrono::{Duration, NaiveDate, Utc};
use common::addon::{AddonDateMode, AddonPricingUnit, CreateListingAddonRequest};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use uuid::Uuid;

macro_rules! app {
    ($pool:expr) => {{
        let gateway: Arc<dyn PaymentSettlementGateway> = Arc::new(CountingGateway {
            calls: Arc::new(AtomicUsize::new(0)),
        });
        test::init_service(
            App::new()
                .app_data(web::Data::new($pool.clone()))
                .app_data(web::Data::new(crate::apis::authz_tests::settings()))
                .app_data(web::Data::new(crate::apis::authz_tests::tax_settings()))
                .app_data(web::Data::new(gateway))
                .configure(crate::apis::configure_routes),
        )
        .await
    }};
}

/// Calls the app and reads the JSON body with the status.
macro_rules! call {
    ($app:expr, $req:expr) => {{
        let resp = test::call_service(&$app, $req).await;
        let status = resp.status().as_u16();
        let body: serde_json::Value = test::read_body_json(resp).await;
        (status, body)
    }};
}

fn today() -> NaiveDate {
    common::reference::listing_today(Utc::now())
}

fn hold<'a>(check_in: &'a str, check_out: &'a str) -> Hold<'a> {
    Hold {
        check_in,
        check_out,
        adults: 2,
        currency: "USD",
        promo: None,
    }
}

async fn rule(pool: &PgPool, villa: Uuid, percent: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO listing_early_bird_rule (listing_id, kind, percent, lead_days)
         VALUES ($1, 'lead_time', $2::numeric, 30) RETURNING id",
    )
    .bind(villa)
    .bind(percent)
    .fetch_one(pool)
    .await
    .expect("rule")
}

async fn delete_rule(pool: &PgPool, id: Uuid) {
    sqlx::query("UPDATE listing_early_bird_rule SET deleted_at = NOW() WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await
        .expect("delete rule");
}

async fn stored_early_bird(pool: &PgPool, id: &str) -> (Option<Uuid>, Decimal) {
    sqlx::query_as("SELECT early_bird_rule_id, early_bird_discount FROM booking WHERE id = $1")
        .bind(Uuid::parse_str(id).expect("uuid"))
        .fetch_one(pool)
        .await
        .expect("read booking")
}

fn quote_req(guest: Uuid, id: &str, body: serde_json::Value) -> actix_http::Request {
    test::TestRequest::post()
        .uri(&format!("/api/v1/bookings/{id}/change-quote"))
        .insert_header(("Accept", "application/json"))
        .insert_header(bearer(guest))
        .set_json(body)
        .to_request()
}

/// Previous and proposed early-bird amounts on a change quote.
fn early_birds(q: &serde_json::Value) -> (Decimal, Decimal) {
    (
        amount(&q["previous_early_bird_discount"]),
        amount(&q["proposed_early_bird_discount"]),
    )
}

#[tokio::test]
async fn a_date_change_after_the_deadline_loses_the_discount() {
    let s = scene().await;
    let deadline: Uuid = sqlx::query_scalar(
        "INSERT INTO listing_early_bird_rule
             (listing_id, kind, percent, book_by, window_start, window_end)
         VALUES ($1, 'booking_deadline', 10, $2, '2030-08-01', '2030-08-31') RETURNING id",
    )
    .bind(s.villa)
    .bind(today() + Duration::days(10))
    .fetch_one(&s.pool)
    .await
    .expect("deadline rule");
    let app = app!(s.pool);
    let id = confirmed_booking(&app, &s, hold("2030-08-01", "2030-08-04")).await;
    assert_eq!(
        stored_early_bird(&s.pool, &id).await,
        (Some(deadline), dec!(60.00))
    );
    // The deadline passes.
    sqlx::query("UPDATE listing_early_bird_rule SET book_by = $2 WHERE id = $1")
        .bind(deadline)
        .bind(today() - Duration::days(1))
        .execute(&s.pool)
        .await
        .expect("pass the deadline");

    let (status, q) = call!(
        app,
        quote_req(s.guest, &id, serde_json::json!({ "date_to": "2030-08-05" }))
    );
    assert_eq!(status, 200, "{q}");
    assert_eq!(early_birds(&q), (dec!(60.00), dec!(0)));
    assert!(q["pricing_snapshot"]["early_bird"].is_null(), "{q}");
}

#[tokio::test]
async fn moving_check_out_alone_mid_stay_matches_again_from_today() {
    let s = scene().await;
    rule(&s.pool, s.villa, "10").await;
    let app = app!(s.pool);
    let id = confirmed_booking(&app, &s, hold("2030-08-01", "2030-08-04")).await;
    // The guest has arrived: the stay began yesterday.
    sqlx::query("UPDATE booking SET date_from = $2, date_to = $3 WHERE id = $1")
        .bind(Uuid::parse_str(&id).expect("uuid"))
        .bind(today() - Duration::days(1))
        .bind(today() + Duration::days(3))
        .execute(&s.pool)
        .await
        .expect("move the stay");

    let (status, q) = call!(
        app,
        quote_req(
            s.guest,
            &id,
            serde_json::json!({ "date_to": today() + Duration::days(2) })
        )
    );
    assert_eq!(status, 200, "{q}");
    // A lead-time rule can't match after check-in (D12): 3 nights at full
    // price, 600 + 50 cleaning + 97.50 tax + 30 platform fee.
    assert_eq!(early_birds(&q), (dec!(60.00), dec!(0)));
    assert_eq!(amount(&q["proposed_total_price"]), dec!(777.50));
}

#[tokio::test]
async fn a_booking_without_an_early_bird_gains_one_on_a_date_change() {
    let s = scene().await;
    let app = app!(s.pool);
    let id = confirmed_booking(&app, &s, hold("2030-08-01", "2030-08-04")).await;
    let gained = rule(&s.pool, s.villa, "10").await;

    let (status, q) = call!(
        app,
        quote_req(s.guest, &id, serde_json::json!({ "date_to": "2030-08-05" }))
    );
    assert_eq!(status, 200, "{q}");
    // 4 nights: 800, 10% off.
    assert_eq!(early_birds(&q), (dec!(0), dec!(80.00)));
    assert_eq!(
        q["pricing_snapshot"]["early_bird"]["rule_id"],
        gained.to_string()
    );
}

#[tokio::test]
async fn a_gained_early_bird_that_breaks_a_promo_minimum_drops_the_promo() {
    let s = scene().await;
    sqlx::query(
        "INSERT INTO promo_code (code, discount_type, discount_value, scope, valid_from, valid_to,
             applies_to_all, created_by, currency, min_booking_value)
         VALUES ('MIN580', 'percentage', 10, 'stay', NOW() - INTERVAL '1 day',
             NOW() + INTERVAL '1 day', TRUE, $1, 'USD', 580)",
    )
    .bind(s.admin)
    .execute(&s.pool)
    .await
    .expect("promo");
    let app = app!(s.pool);
    let id = confirmed_booking(
        &app,
        &s,
        Hold {
            promo: Some("MIN580"),
            ..hold("2030-08-01", "2030-08-04")
        },
    )
    .await;
    rule(&s.pool, s.villa, "10").await;

    let (status, q) = call!(
        app,
        quote_req(
            s.guest,
            &id,
            serde_json::json!({ "date_from": "2030-08-02", "date_to": "2030-08-05" })
        )
    );
    assert_eq!(status, 200, "{q}");
    // 600 - 60 = 540 is under the 580 minimum.
    assert_eq!(early_birds(&q), (dec!(0), dec!(60.00)));
    assert_eq!(q["pricing_snapshot"]["promo_retained"], false, "{q}");
    assert_eq!(
        amount(&q["pricing_snapshot"]["promo_stay_discount"]),
        dec!(0)
    );
}

#[tokio::test]
async fn same_dates_reapply_the_saved_terms_after_the_rule_is_deleted() {
    let s = scene().await;
    let id_rule = rule(&s.pool, s.villa, "10").await;
    let app = app!(s.pool);
    let id = confirmed_booking(&app, &s, hold("2030-08-01", "2030-08-04")).await;
    delete_rule(&s.pool, id_rule).await;

    let (status, q) = call!(
        app,
        quote_req(s.guest, &id, serde_json::json!({ "num_adults": 3 }))
    );
    assert_eq!(status, 200, "{q}");
    // 600 + 75 for the third guest, 10% off.
    assert_eq!(early_birds(&q), (dec!(60.00), dec!(67.50)));
    assert_eq!(
        q["pricing_snapshot"]["early_bird"]["rule_id"],
        id_rule.to_string()
    );
}

#[tokio::test]
async fn same_dates_rounding_to_zero_keeps_the_terms() {
    let s = scene().await;
    let id_rule = rule(&s.pool, s.villa, "0.01").await;
    let app = app!(s.pool);
    let id = confirmed_booking(&app, &s, hold("2030-08-01", "2030-08-04")).await;
    assert_eq!(
        stored_early_bird(&s.pool, &id).await,
        (Some(id_rule), dec!(0.06))
    );
    sqlx::query("UPDATE listing SET price_per_night = 1, guests_included = 4 WHERE id = $1")
        .bind(s.villa)
        .execute(&s.pool)
        .await
        .expect("cheapen the villa");

    let (status, q) = call!(
        app,
        quote_req(s.guest, &id, serde_json::json!({ "num_adults": 3 }))
    );
    assert_eq!(status, 200, "{q}");
    // 3 × 0.01% of 3.00 rounds to 0, and the terms stay for a later change.
    assert_eq!(early_birds(&q), (dec!(0.06), dec!(0)));
    assert_eq!(
        q["pricing_snapshot"]["early_bird"]["rule_id"],
        id_rule.to_string()
    );
}

#[tokio::test]
async fn approval_applies_the_stored_snapshot_after_the_rules_change() {
    let s = scene().await;
    let app = app!(s.pool);
    let id = confirmed_booking(&app, &s, hold("2030-08-01", "2030-08-04")).await;
    let gained = rule(&s.pool, s.villa, "10").await;
    let (status, created) = call!(
        app,
        test::TestRequest::post()
            .uri(&format!("/api/v1/bookings/{id}/change-requests"))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(s.guest))
            .set_json(serde_json::json!({ "date_to": "2030-08-05", "reason": "One more night" }))
            .to_request()
    );
    assert_eq!(status, 201, "{created}");
    delete_rule(&s.pool, gained).await;

    let (status, approved) = call!(
        app,
        test::TestRequest::post()
            .uri(&format!(
                "/api/v1/bookings/{id}/change-requests/{}/approve",
                created["id"].as_str().expect("request id")
            ))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(s.admin))
            .set_json(serde_json::json!({}))
            .to_request()
    );
    assert_eq!(status, 200, "{approved}");
    assert_eq!(
        stored_early_bird(&s.pool, &id).await,
        (Some(gained), dec!(80.00))
    );
    let total: Decimal = sqlx::query_scalar("SELECT total_price FROM booking WHERE id = $1")
        .bind(Uuid::parse_str(&id).expect("uuid"))
        .fetch_one(&s.pool)
        .await
        .expect("total");
    assert_eq!(total, amount(&created["pricing_snapshot"]["total_price"]));
}

#[tokio::test]
async fn a_host_add_on_quote_keeps_the_early_bird_and_the_agreed_total() {
    let s = scene().await;
    let id_rule = rule(&s.pool, s.villa, "10").await;
    let chef = db_core::addon::create_listing_addon(
        &s.pool,
        s.villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Private Chef".to_string(),
            description: "Dinner".to_string(),
            pricing_unit: AddonPricingUnit::QuoteOnRequest,
            unit_price: None,
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 2,
            date_mode: AddonDateMode::Optional,
            note_prompt: None,
            sort_order: 1,
        },
    )
    .await
    .expect("chef");
    let app = app!(s.pool);
    let id = confirmed_booking(&app, &s, hold("2030-08-01", "2030-08-04")).await;
    let (status, created) = call!(
        app,
        test::TestRequest::post()
            .uri(&format!("/api/v1/bookings/{id}/change-requests"))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(s.guest))
            .set_json(serde_json::json!({
                "addons_delta": [{ "action": "add", "listing_addon_id": chef.id, "quantity": 1 }],
                "reason": "Dinner"
            }))
            .to_request()
    );
    assert_eq!(status, 201, "{created}");
    let request_id = created["id"].as_str().expect("request id").to_string();
    let (status, quoted) = call!(
        app,
        test::TestRequest::post()
            .uri(&format!(
                "/api/v1/bookings/{id}/change-requests/{request_id}/quote"
            ))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(s.admin))
            .set_json(serde_json::json!({
                "addon_quotes": [{ "listing_addon_id": chef.id, "unit_price": "250.00" }]
            }))
            .to_request()
    );
    assert_eq!(status, 200, "{quoted}");
    assert_eq!(
        amount(&quoted["pricing_snapshot"]["early_bird_discount"]),
        dec!(60.00)
    );
    delete_rule(&s.pool, id_rule).await;

    let (status, accepted) = call!(
        app,
        test::TestRequest::post()
            .uri(&format!(
                "/api/v1/bookings/{id}/change-requests/{request_id}/accept"
            ))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(s.guest))
            .set_json(serde_json::json!({}))
            .to_request()
    );
    assert_eq!(status, 200, "{accepted}");
    assert_eq!(
        stored_early_bird(&s.pool, &id).await,
        (Some(id_rule), dec!(60.00))
    );
    let total: Decimal = sqlx::query_scalar("SELECT total_price FROM booking WHERE id = $1")
        .bind(Uuid::parse_str(&id).expect("uuid"))
        .fetch_one(&s.pool)
        .await
        .expect("total");
    assert_eq!(total, amount(&quoted["pricing_snapshot"]["total_price"]));
}

#[tokio::test]
async fn a_booking_without_a_usable_exchange_rate_is_refused() {
    let s = scene().await;
    let app = app!(s.pool);
    let id = confirmed_booking(&app, &s, hold("2030-08-01", "2030-08-04")).await;
    sqlx::query("UPDATE booking SET exchange_rate = 0 WHERE id = $1")
        .bind(Uuid::parse_str(&id).expect("uuid"))
        .execute(&s.pool)
        .await
        .expect("zero the rate");

    let (status, body) = call!(
        app,
        quote_req(s.guest, &id, serde_json::json!({ "date_to": "2030-08-05" }))
    );
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["code"], "BOOKING_EXCHANGE_RATE_INVALID");
}

mod early_bird_staff_edit {
    //! `PATCH /api/v1/bookings/{id}` as an admin reprices through
    //! `price_before_promo` with the same early-bird rules as a change.

    use super::*;

    fn edit(admin: Uuid, id: &str, body: serde_json::Value) -> actix_http::Request {
        test::TestRequest::patch()
            .uri(&format!("/api/v1/bookings/{id}"))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(admin))
            .set_json(body)
            .to_request()
    }

    #[tokio::test]
    async fn changed_dates_match_again_and_a_cleared_match_writes_null() {
        let s = scene().await;
        let id_rule = rule(&s.pool, s.villa, "10").await;
        let app = app!(s.pool);
        let id = confirmed_booking(&app, &s, hold("2030-08-01", "2030-08-04")).await;
        sqlx::query("UPDATE listing_early_bird_rule SET is_active = false WHERE id = $1")
            .bind(id_rule)
            .execute(&s.pool)
            .await
            .expect("pause rule");

        let (status, body) = call!(
            app,
            edit(s.admin, &id, serde_json::json!({ "date_to": "2030-08-05" }))
        );
        assert_eq!(status, 200, "{body}");
        assert_eq!(stored_early_bird(&s.pool, &id).await, (None, dec!(0)));
        let terms: Option<serde_json::Value> =
            sqlx::query_scalar("SELECT early_bird_terms FROM booking WHERE id = $1")
                .bind(Uuid::parse_str(&id).expect("uuid"))
                .fetch_one(&s.pool)
                .await
                .expect("terms");
        assert_eq!(terms, None);
    }

    #[tokio::test]
    async fn changed_dates_can_gain_an_early_bird() {
        let s = scene().await;
        let app = app!(s.pool);
        let id = confirmed_booking(&app, &s, hold("2030-08-01", "2030-08-04")).await;
        let gained = rule(&s.pool, s.villa, "10").await;

        let (status, body) = call!(
            app,
            edit(s.admin, &id, serde_json::json!({ "date_to": "2030-08-05" }))
        );
        assert_eq!(status, 200, "{body}");
        assert_eq!(
            stored_early_bird(&s.pool, &id).await,
            (Some(gained), dec!(80.00))
        );
    }

    #[tokio::test]
    async fn unchanged_dates_reapply_the_saved_terms() {
        let s = scene().await;
        let id_rule = rule(&s.pool, s.villa, "10").await;
        let app = app!(s.pool);
        let id = confirmed_booking(&app, &s, hold("2030-08-01", "2030-08-04")).await;
        delete_rule(&s.pool, id_rule).await;

        let (status, body) = call!(
            app,
            edit(s.admin, &id, serde_json::json!({ "number_of_persons": 3 }))
        );
        assert_eq!(status, 200, "{body}");
        // 600 + 75 for the third guest, 10% off.
        assert_eq!(
            stored_early_bird(&s.pool, &id).await,
            (Some(id_rule), dec!(67.50))
        );
    }

    #[tokio::test]
    async fn a_booking_without_a_usable_exchange_rate_is_refused() {
        let s = scene().await;
        let app = app!(s.pool);
        let id = confirmed_booking(&app, &s, hold("2030-08-01", "2030-08-04")).await;
        sqlx::query("UPDATE booking SET exchange_rate = 0 WHERE id = $1")
            .bind(Uuid::parse_str(&id).expect("uuid"))
            .execute(&s.pool)
            .await
            .expect("zero the rate");

        let (status, body) = call!(
            app,
            edit(s.admin, &id, serde_json::json!({ "date_to": "2030-08-05" }))
        );
        assert_eq!(status, 422, "{body}");
        assert_eq!(body["code"], "BOOKING_EXCHANGE_RATE_INVALID");
    }
}
