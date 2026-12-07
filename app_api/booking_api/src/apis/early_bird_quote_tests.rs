//! Early-bird lines on the public, preview and signed-in quotes (#146).

use super::authz_tests::{listing, settings, tax_settings, user};
use super::stay_pricing_pin_tests::test_db;
use actix_web::{App, test, web};
use chrono::{Duration, NaiveDate, Utc};
use db_core::models::UserRole;
use sqlx::PgPool;
use uuid::Uuid;

fn today() -> NaiveDate {
    common::reference::listing_today(Utc::now())
}

fn bearer(user: Uuid) -> (&'static str, String) {
    (
        "Authorization",
        format!("Bearer {}", api_core::auth::generate_test_jwt(user)),
    )
}

/// A 200/night villa with a 10% rule for stays booked 30+ days ahead.
async fn villa_with_rule(pool: &PgPool) -> (Uuid, Uuid) {
    let host = user(pool, UserRole::Host).await;
    let villa = listing(pool, host).await;
    sqlx::query(
        "INSERT INTO listing_early_bird_rule (listing_id, kind, percent, lead_days)
         VALUES ($1, 'lead_time', 10, 30)",
    )
    .bind(villa)
    .execute(pool)
    .await
    .expect("insert rule");
    (host, villa)
}

macro_rules! json {
    ($app:expr, $req:expr $(,)?) => {{
        let resp = test::call_service($app, $req).await;
        let status = resp.status().as_u16();
        let body = test::read_body(resp).await;
        (
            status,
            serde_json::from_slice::<serde_json::Value>(&body).unwrap_or(serde_json::Value::Null),
        )
    }};
}

fn stay(check_in: NaiveDate) -> String {
    format!(
        "check_in={check_in}&check_out={}&guests=2&currency=USD",
        check_in + Duration::days(3)
    )
}

macro_rules! app {
    ($pool:expr) => {
        test::init_service(
            App::new()
                .app_data(web::Data::new($pool.clone()))
                .app_data(web::Data::new(settings()))
                .app_data(web::Data::new(tax_settings()))
                .configure(crate::apis::configure_routes),
        )
        .await
    };
}

#[actix_web::test]
async fn the_public_quote_shows_the_line_from_exactly_the_lead_time() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let (_, villa) = villa_with_rule(&pool).await;
    let app = app!(pool);

    let public = |check_in: NaiveDate| {
        test::TestRequest::get()
            .uri(&format!(
                "/api/v1/bookings/listing/{villa}/quote?{}",
                stay(check_in)
            ))
            .insert_header(("Accept", "application/json"))
            .to_request()
    };
    let (status, quote) = json!(&app, public(today() + Duration::days(30)));
    assert_eq!(status, 200, "{quote}");
    assert_eq!(quote["early_bird"]["percent"], "10");
    assert_eq!(quote["early_bird"]["amount"], "60.00");
    assert_eq!(quote["subtotal"], "600.00");
    // 540 + 81 tax + 27 platform fee.
    assert_eq!(quote["total_amount"], "648.00");

    let (status, quote) = json!(&app, public(today() + Duration::days(29)));
    assert_eq!(status, 200, "{quote}");
    assert!(quote["early_bird"].is_null(), "{quote}");
    assert_eq!(quote["total_amount"], "720.00");
}

#[actix_web::test]
async fn the_preview_and_signed_in_quotes_show_the_line() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let (host, villa) = villa_with_rule(&pool).await;
    let app = app!(pool);
    let check_in = today() + Duration::days(45);

    let (status, preview) = json!(
        &app,
        test::TestRequest::get()
            .uri(&format!(
                "/api/v1/bookings/listing/{villa}/preview-quote?{}",
                stay(check_in)
            ))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(host))
            .to_request(),
    );
    assert_eq!(status, 200, "{preview}");
    assert_eq!(preview["early_bird"]["amount"], "60.00");

    let guest = user(&pool, UserRole::Booker).await;
    let (status, signed_in) = json!(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/bookings/quote")
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(serde_json::json!({
                "listing_id": villa,
                "check_in": check_in,
                "check_out": check_in + Duration::days(3),
                "guests": 2,
                "currency": "USD",
            }))
            .to_request(),
    );
    assert_eq!(status, 200, "{signed_in}");
    assert_eq!(signed_in["early_bird"]["amount"], "60.00");
    assert_eq!(signed_in["total_amount"], preview["total_amount"]);
}

#[actix_web::test]
async fn a_promo_minimum_is_checked_after_the_early_bird() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let (host, villa) = villa_with_rule(&pool).await;
    // 600 passes a 580 minimum; 540 after the early bird doesn't.
    sqlx::query(
        "INSERT INTO promo_code (code, discount_type, discount_value, scope, valid_from, valid_to,
             applies_to_all, created_by, currency, min_booking_value)
         VALUES ('EARLY580', 'percentage', 10, 'stay', NOW() - INTERVAL '1 day',
             NOW() + INTERVAL '1 day', TRUE, $1, 'USD', 580)",
    )
    .bind(host)
    .execute(&pool)
    .await
    .expect("insert promo code");
    let app = app!(pool);
    let guest = user(&pool, UserRole::Booker).await;
    let quote = |check_in: NaiveDate| {
        test::TestRequest::post()
            .uri("/api/v1/bookings/quote")
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(serde_json::json!({
                "listing_id": villa,
                "check_in": check_in,
                "check_out": check_in + Duration::days(3),
                "guests": 2,
                "currency": "USD",
                "promo_code": "EARLY580",
            }))
            .to_request()
    };

    let (status, early) = json!(&app, quote(today() + Duration::days(40)));
    assert_eq!(status, 200, "{early}");
    assert_eq!(early["early_bird"]["amount"], "60.00");
    assert!(early["promo"].is_null(), "{early}");
    assert_eq!(early["promo_refusal"]["code"], "PROMO_MIN_VALUE_NOT_MET");

    let (status, late) = json!(&app, quote(today() + Duration::days(10)));
    assert_eq!(status, 200, "{late}");
    assert!(late["early_bird"].is_null());
    assert_eq!(late["promo"]["discount"], "60.00");
}

#[actix_web::test]
async fn a_rule_load_failure_is_an_error_never_a_quote_without_the_discount() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let (_, villa) = villa_with_rule(&pool).await;
    sqlx::query("ALTER TABLE listing_early_bird_rule RENAME TO listing_early_bird_rule_gone")
        .execute(&pool)
        .await
        .expect("break the rule table");
    let app = app!(pool);

    let (status, body) = json!(
        &app,
        test::TestRequest::get()
            .uri(&format!(
                "/api/v1/bookings/listing/{villa}/quote?{}",
                stay(today() + Duration::days(40))
            ))
            .insert_header(("Accept", "application/json"))
            .to_request(),
    );
    assert_eq!(status, 500, "{body}");
    assert!(body.get("total_amount").is_none(), "{body}");
}

/// AC6: every path that prices a stay agrees on the early bird and the total.
/// A 7-night stay at 200 with 10% weekly (A = 1260), a 10% lead-time rule
/// (E = 126) and a 15% deadline rule over 3 of the nights (E = 81): the lead
/// time wins. Search totals can't be called from this crate; they pin the same
/// figures through the shared golden file.
#[actix_web::test]
async fn early_bird_parity_across_paths() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let (_, villa) = villa_with_rule(&pool).await;
    sqlx::query(
        "UPDATE listing SET weekly_discount_percentage = 10, cleaning_fee = 50 WHERE id = $1",
    )
    .bind(villa)
    .execute(&pool)
    .await
    .expect("weekly discount");
    let check_in = today() + Duration::days(60);
    let check_out = check_in + Duration::days(7);
    sqlx::query(
        "INSERT INTO listing_early_bird_rule
             (listing_id, kind, percent, book_by, window_start, window_end)
         VALUES ($1, 'booking_deadline', 15, $2, $3, $4)",
    )
    .bind(villa)
    .bind(today() + Duration::days(10))
    .bind(check_in + Duration::days(2))
    .bind(check_in + Duration::days(4))
    .execute(&pool)
    .await
    .expect("deadline rule");
    let chef = db_core::addon::create_listing_addon(
        &pool,
        villa,
        &common::addon::CreateListingAddonRequest {
            catalogue_id: None,
            name: "Private Chef".to_string(),
            description: "Dinner".to_string(),
            pricing_unit: common::addon::AddonPricingUnit::PerNight,
            unit_price: Some(rust_decimal_macros::dec!(50.00)),
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 4,
            date_mode: common::addon::AddonDateMode::Optional,
            note_prompt: None,
            sort_order: 1,
        },
    )
    .await
    .expect("chef");
    let app = app!(pool);

    for addons in [
        serde_json::json!([]),
        serde_json::json!([{
            "listing_addon_id": chef.id,
            "quantity": 1,
            "expected_unit_price": "50.00",
            "expected_is_taxable": true
        }]),
    ] {
        let with_addons = !addons.as_array().is_some_and(Vec::is_empty);
        let guest = user(&pool, UserRole::Booker).await;
        let mut figures: Vec<(&str, String, String)> = Vec::new();

        if !with_addons {
            let (status, public) = json!(
                &app,
                test::TestRequest::get()
                    .uri(&format!(
                        "/api/v1/bookings/listing/{villa}/quote?check_in={check_in}&check_out={check_out}&guests=2&currency=USD"
                    ))
                    .insert_header(("Accept", "application/json"))
                    .to_request()
            );
            assert_eq!(status, 200, "{public}");
            figures.push((
                "public quote",
                public["early_bird"]["amount"].to_string(),
                public["total_amount"].to_string(),
            ));
        }

        let (status, signed_in) = json!(
            &app,
            test::TestRequest::post()
                .uri("/api/v1/bookings/quote")
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(guest))
                .set_json(serde_json::json!({
                    "listing_id": villa,
                    "check_in": check_in,
                    "check_out": check_out,
                    "guests": 2,
                    "currency": "USD",
                    "addons": addons,
                }))
                .to_request()
        );
        assert_eq!(status, 200, "{signed_in}");
        assert_eq!(signed_in["early_bird"]["amount"], "126.00");
        figures.push((
            "signed-in quote",
            signed_in["early_bird"]["amount"].to_string(),
            signed_in["total_amount"].to_string(),
        ));

        let (status, held) = json!(
            &app,
            test::TestRequest::post()
                .uri("/api/v1/bookings")
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(guest))
                .set_json(serde_json::json!({
                    "guest_id": guest,
                    "listing_id": villa,
                    "check_in": check_in,
                    "check_out": check_out,
                    "num_adults": 2,
                    "num_children": 0,
                    "num_infants": 0,
                    "num_pets": 0,
                    "is_business_trip": false,
                    "currency": "USD",
                    "agreed_cancellation_policy": "Flexible",
                    "addons": addons,
                }))
                .to_request()
        );
        assert_eq!(status, 201, "{held}");
        let id: Uuid = held["id"].as_str().expect("id").parse().expect("uuid");
        let booking = db_core::booking::get_booking_by_id(&pool, id)
            .await
            .expect("booking");
        figures.push((
            "stored booking",
            format!("\"{}\"", booking.early_bird_discount),
            format!("\"{}\"", booking.total_price),
        ));

        let (_, first_e, first_total) = figures[0].clone();
        for (path, e, total) in &figures {
            assert_eq!(
                (e, total),
                (&first_e, &first_total),
                "{path} disagrees (add-ons: {with_addons}): {figures:?}"
            );
        }
        // Free the dates for the next round.
        sqlx::query("UPDATE booking SET expires_at = NOW() - INTERVAL '1 minute' WHERE id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .expect("lapse the hold");
    }
}
