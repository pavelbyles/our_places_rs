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
