//! A hold stores the early bird it was quoted, add-ons included (#146).

use super::authz_tests::{listing, settings, tax_settings, user};
use super::request_api_tests::bearer;
use super::stay_pricing_pin_tests::test_db;
use actix_web::{App, test, web};
use chrono::{Duration, Utc};
use common::addon::{AddonDateMode, AddonPricingUnit, CreateListingAddonRequest};
use db_core::addon::create_listing_addon;
use db_core::models::UserRole;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use std::str::FromStr;
use uuid::Uuid;

fn dec_json(value: &serde_json::Value) -> Decimal {
    value
        .as_str()
        .and_then(|s| Decimal::from_str(s).ok())
        .unwrap_or_else(|| panic!("not a decimal: {value}"))
}

#[actix_web::test]
async fn a_hold_with_add_ons_and_an_early_bird_matches_its_quote() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let host = user(&pool, UserRole::Host).await;
    let guest = user(&pool, UserRole::Booker).await;
    let villa = listing(&pool, host).await;
    sqlx::query("UPDATE listing SET cleaning_fee = 100.00 WHERE id = $1")
        .bind(villa)
        .execute(&pool)
        .await
        .expect("cleaning fee");
    let rule: Uuid = sqlx::query_scalar(
        "INSERT INTO listing_early_bird_rule (listing_id, kind, percent, lead_days)
         VALUES ($1, 'lead_time', 10, 30) RETURNING id",
    )
    .bind(villa)
    .fetch_one(&pool)
    .await
    .expect("rule");
    let chef = create_listing_addon(
        &pool,
        villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Private Chef".to_string(),
            description: "Daily dinner".to_string(),
            pricing_unit: AddonPricingUnit::PerNight,
            unit_price: Some(dec!(50.00)),
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 4,
            date_mode: AddonDateMode::Optional,
            note_prompt: None,
            sort_order: 1,
        },
    )
    .await
    .expect("chef add-on");
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(pool.clone()))
            .app_data(web::Data::new(settings()))
            .app_data(web::Data::new(tax_settings()))
            .configure(crate::apis::configure_routes),
    )
    .await;
    let check_in = common::reference::listing_today(Utc::now()) + Duration::days(40);
    let check_out = check_in + Duration::days(3);
    let addons = serde_json::json!([{
        "listing_addon_id": chef.id,
        "quantity": 1,
        "expected_unit_price": "50.00",
        "expected_is_taxable": true
    }]);

    let resp = test::call_service(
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
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), 200);
    let quote: serde_json::Value = test::read_body_json(resp).await;
    assert_eq!(dec_json(&quote["early_bird"]["amount"]), dec!(60.00));

    let resp = test::call_service(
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
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), 201);

    let id: Uuid = sqlx::query_scalar("SELECT id FROM booking WHERE guest_id = $1")
        .bind(guest)
        .fetch_one(&pool)
        .await
        .expect("the hold");
    let booking = db_core::booking::get_booking_by_id(&pool, id)
        .await
        .expect("read the hold");
    assert_eq!(booking.early_bird_rule_id, Some(rule));
    assert_eq!(booking.early_bird_discount, dec!(60.00));
    assert_eq!(booking.accommodation_net(), dec!(540.00));
    assert_eq!(booking.addons_subtotal, dec_json(&quote["addons_subtotal"]));
    assert_eq!(
        booking.tax_value.unwrap_or_default(),
        dec_json(&quote["tax_amount"])
    );
    assert_eq!(booking.platform_fee, dec_json(&quote["platform_fee"]));
    assert_eq!(booking.total_price, dec_json(&quote["total_amount"]));
}
