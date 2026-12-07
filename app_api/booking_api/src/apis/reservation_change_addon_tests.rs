//! Post-booking reservation change tests with add-on services and 3-step quote flows (#104, Task 8).

use super::authz_tests::{listing, settings, tax_settings, user};
use super::request_api_tests::bearer;
use super::stay_pricing_pin_tests::test_db;
use crate::payment_gateway::{PaymentSettlementGateway, SettlementFuture};
use actix_web::{App, test, web};
use common::addon::{
    AddonDateMode, AddonPricingUnit, CreateListingAddonRequest, UpdateListingAddonRequest,
};
use common::models::{
    ChangeSettlementStatus, ReservationChangeRequestResponse, ReservationChangeStatus,
};
use db_core::addon::{create_listing_addon, get_booking_addons, update_listing_addon};
use db_core::booking::get_booking_history;
use db_core::models::UserRole;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use uuid::Uuid;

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
    ($pool:expr, $gateway:expr) => {
        test::init_service(
            App::new()
                .app_data(web::Data::new($pool.clone()))
                .app_data(web::Data::new(settings()))
                .app_data(web::Data::new(tax_settings()))
                .app_data(web::Data::new($gateway))
                .configure(crate::apis::configure_routes),
        )
        .await
    };
}

pub(super) struct CountingGateway {
    pub(super) calls: Arc<AtomicUsize>,
}

impl PaymentSettlementGateway for CountingGateway {
    fn settle_balance_delta<'a>(
        &'a self,
        _booking_id: Uuid,
        _change_request_id: Uuid,
        _currency: &'a str,
        balance_due: Decimal,
    ) -> SettlementFuture<'a> {
        let calls = self.calls.clone();
        Box::pin(async move {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            calls.fetch_add(1, Ordering::SeqCst);
            if balance_due.is_zero() {
                Ok((ChangeSettlementStatus::NotRequired, None))
            } else if balance_due > Decimal::ZERO {
                Ok((
                    ChangeSettlementStatus::Charged,
                    Some(format!("CNT-CHG-{}", Uuid::now_v7().simple())),
                ))
            } else {
                Ok((
                    ChangeSettlementStatus::Refunded,
                    Some(format!("CNT-REF-{}", Uuid::now_v7().simple())),
                ))
            }
        })
    }
}

async fn seed_eur_rate(pool: &PgPool, rate: Decimal) {
    sqlx::query(
        "INSERT INTO currency_exchange_rates (base_currency, target_currency, rate, effective_at)
         VALUES ('USD', 'EUR', $1, NOW() - INTERVAL '1 hour'),
                ('EUR', 'USD', 1.111111, NOW() - INTERVAL '1 hour'),
                ('EUR', 'JMD', 177.777778, NOW() - INTERVAL '1 hour'),
                ('USD', 'JMD', 160.000000, NOW() - INTERVAL '1 hour')
         ON CONFLICT (base_currency, target_currency, effective_at) DO NOTHING",
    )
    .bind(rate)
    .execute(pool)
    .await
    .expect("seed EUR rate");
}

struct TestBookingSeed<'a> {
    guest: Uuid,
    admin: Uuid,
    villa: Uuid,
    check_in: &'a str,
    check_out: &'a str,
    currency: &'a str,
    addons: serde_json::Value,
}

async fn create_and_confirm_booking<S>(app: &S, seed: TestBookingSeed<'_>) -> serde_json::Value
where
    S: actix_web::dev::Service<
            actix_http::Request,
            Response = actix_web::dev::ServiceResponse,
            Error = actix_web::Error,
        >,
{
    let hold_resp = test::call_service(
        app,
        test::TestRequest::post()
            .uri("/api/v1/bookings")
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(seed.guest))
            .set_json(serde_json::json!({
                "guest_id": seed.guest,
                "listing_id": seed.villa,
                "check_in": seed.check_in,
                "check_out": seed.check_out,
                "num_adults": 2,
                "num_children": 0,
                "num_infants": 0,
                "num_pets": 0,
                "is_business_trip": false,
                "currency": seed.currency,
                "agreed_cancellation_policy": "Flexible",
                "addons": seed.addons,
            }))
            .to_request(),
    )
    .await;
    assert_eq!(hold_resp.status(), 201);
    let hold_body: serde_json::Value = test::read_body_json(hold_resp).await;
    let booking_id = hold_body["id"].as_str().expect("booking id");

    let confirm_resp = test::call_service(
        app,
        test::TestRequest::patch()
            .uri(&format!("/api/v1/bookings/{booking_id}"))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(seed.admin))
            .set_json(serde_json::json!({ "status": "confirmed" }))
            .to_request(),
    )
    .await;
    let confirm_status = confirm_resp.status();
    let confirm_body: serde_json::Value = test::read_body_json(confirm_resp).await;
    assert_eq!(confirm_status, 200, "confirm failed: {confirm_body}");
    confirm_body
}

#[tokio::test]
async fn reservation_change_fixed_addon_add_remove_and_history_snapshot() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let host = user(&pool, UserRole::Host).await;
    let guest = user(&pool, UserRole::Booker).await;
    let admin = user(&pool, UserRole::Admin).await;
    let villa = listing(&pool, host).await;

    let grocery = create_listing_addon(
        &pool,
        villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Grocery Pre-Stocking".to_string(),
            description: "Pantry fill".to_string(),
            pricing_unit: AddonPricingUnit::PerStay,
            unit_price: Some(dec!(100.00)),
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 2,
            date_mode: AddonDateMode::None,
            note_prompt: None,
            sort_order: 1,
        },
    )
    .await
    .expect("grocery");

    let transfer = create_listing_addon(
        &pool,
        villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Airport Transfer".to_string(),
            description: "Round-trip SUV".to_string(),
            pricing_unit: AddonPricingUnit::PerTrip,
            unit_price: Some(dec!(160.00)),
            is_taxable: false,
            min_quantity: 1,
            max_quantity: 4,
            date_mode: AddonDateMode::Required,
            note_prompt: Some("Flight details".to_string()),
            sort_order: 2,
        },
    )
    .await
    .expect("transfer");

    let app = app!(pool);
    let booking = create_and_confirm_booking(
        &app,
        TestBookingSeed {
            guest,
            admin,
            villa,
            check_in: "2030-08-01",
            check_out: "2030-08-04",
            currency: "USD",
            addons: serde_json::json!([{ "listing_addon_id": grocery.id, "quantity": 1 }]),
        },
    )
    .await;
    let booking_id: Uuid = booking["id"].as_str().expect("id").parse().expect("uuid");
    let existing = get_booking_addons(&pool, booking_id).await.expect("addons");
    assert_eq!(existing.len(), 1);

    let delta = serde_json::json!([
        { "action": "remove", "booking_addon_id": existing[0].id },
        {
            "action": "add",
            "listing_addon_id": transfer.id,
            "quantity": 1,
            "service_date": "2030-08-01",
            "guest_note": "AA 442",
            "expected_unit_price": "160.00",
            "expected_is_taxable": false
        }
    ]);

    let quote_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!("/api/v1/bookings/{booking_id}/change-quote"))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(serde_json::json!({ "addons_delta": delta }))
            .to_request(),
    )
    .await;
    assert_eq!(quote_resp.status(), 200);
    let quote: serde_json::Value = test::read_body_json(quote_resp).await;
    let dec_json = |val: &serde_json::Value| -> Decimal {
        val.as_str()
            .map_or_else(|| val.to_string(), str::to_string)
            .parse()
            .expect("decimal")
    };
    assert_eq!(quote["requires_host_quote"].as_bool(), Some(false));
    assert_eq!(
        dec_json(&quote["pricing_snapshot"]["addons_subtotal"]),
        dec!(160.00)
    );
    assert_eq!(
        dec_json(&quote["pricing_snapshot"]["taxable_addons_subtotal"]),
        dec!(0)
    );
    // Stay: 600 + 15% GCT 90 + 5% fee 30 = 720.
    // Old grocery: +100 + 15 tax = 835. New transfer: +160 + 0 tax = 880 -> delta = +45.00.
    assert_eq!(dec_json(&quote["balance_due"]), dec!(45.00));

    let create_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!("/api/v1/bookings/{booking_id}/change-requests"))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(serde_json::json!({
                "addons_delta": delta,
                "reason": "Swap grocery stocking for airport transfer"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(create_resp.status(), 201);
    let created: ReservationChangeRequestResponse = test::read_body_json(create_resp).await;
    assert_eq!(created.status, ReservationChangeStatus::Pending);
    assert!(!created.requires_host_quote);

    let approve_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!(
                "/api/v1/bookings/{booking_id}/change-requests/{}/approve",
                created.id
            ))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(host))
            .set_json(serde_json::json!({ "response_note": "Approved" }))
            .to_request(),
    )
    .await;
    assert_eq!(approve_resp.status(), 200);
    let approved: ReservationChangeRequestResponse = test::read_body_json(approve_resp).await;
    assert_eq!(approved.status, ReservationChangeStatus::Approved);
    assert_eq!(approved.settlement_status, ChangeSettlementStatus::Charged);

    let updated_addons = get_booking_addons(&pool, booking_id).await.expect("addons");
    assert_eq!(updated_addons.len(), 1);
    assert_eq!(updated_addons[0].listing_addon_id, Some(transfer.id));
    assert_eq!(updated_addons[0].line_subtotal, dec!(160.00));

    let history = get_booking_history(&pool, booking_id)
        .await
        .expect("history");
    let latest_history = history.last().expect("latest history");
    assert_eq!(latest_history.addons_subtotal, dec!(160.00));
    assert_eq!(latest_history.addons_snapshot.0.len(), 1);
    assert_eq!(
        latest_history.addons_snapshot.0[0].listing_addon_id,
        Some(transfer.id)
    );
}

#[tokio::test]
async fn reservation_change_stay_recomputation_and_service_date_bounds() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let host = user(&pool, UserRole::Host).await;
    let guest = user(&pool, UserRole::Booker).await;
    let admin = user(&pool, UserRole::Admin).await;
    let villa = listing(&pool, host).await;
    seed_eur_rate(&pool, dec!(0.90)).await;

    let per_night = create_listing_addon(
        &pool,
        villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Daily Housekeeping".to_string(),
            description: "".to_string(),
            pricing_unit: AddonPricingUnit::PerNight,
            unit_price: Some(dec!(40.00)),
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 2,
            date_mode: AddonDateMode::None,
            note_prompt: None,
            sort_order: 1,
        },
    )
    .await
    .expect("per_night");

    let per_person = create_listing_addon(
        &pool,
        villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Welcome Basket".to_string(),
            description: "".to_string(),
            pricing_unit: AddonPricingUnit::PerPerson,
            unit_price: Some(dec!(20.00)),
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 2,
            date_mode: AddonDateMode::None,
            note_prompt: None,
            sort_order: 2,
        },
    )
    .await
    .expect("per_person");

    let pp_pn = create_listing_addon(
        &pool,
        villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "All-Inclusive Beverage".to_string(),
            description: "".to_string(),
            pricing_unit: AddonPricingUnit::PerPersonPerNight,
            unit_price: Some(dec!(10.00)),
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 2,
            date_mode: AddonDateMode::None,
            note_prompt: None,
            sort_order: 3,
        },
    )
    .await
    .expect("pp_pn");

    let per_trip = create_listing_addon(
        &pool,
        villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Boat Excursion".to_string(),
            description: "".to_string(),
            pricing_unit: AddonPricingUnit::PerTrip,
            unit_price: Some(dec!(100.00)),
            is_taxable: false,
            min_quantity: 1,
            max_quantity: 2,
            date_mode: AddonDateMode::Required,
            note_prompt: None,
            sort_order: 4,
        },
    )
    .await
    .expect("per_trip");

    let app = app!(pool);
    // 5 nights (Aug 1..Aug 6), 2 adults, EUR @ 0.90; Boat Excursion scheduled on 2030-08-05.
    let booking = create_and_confirm_booking(
        &app,
        TestBookingSeed {
            guest,
            admin,
            villa,
            check_in: "2030-08-01",
            check_out: "2030-08-06",
            currency: "EUR",
            addons: serde_json::json!([
                { "listing_addon_id": per_night.id, "quantity": 1 },
                { "listing_addon_id": per_person.id, "quantity": 1 },
                { "listing_addon_id": pp_pn.id, "quantity": 1 },
                { "listing_addon_id": per_trip.id, "quantity": 1, "service_date": "2030-08-05" }
            ]),
        },
    )
    .await;
    let booking_id: Uuid = booking["id"].as_str().expect("id").parse().expect("uuid");

    // Host raises listing_addon price after booking; recomputation MUST use snapshotted unit_price_listing.
    update_listing_addon(
        &pool,
        villa,
        per_night.id,
        &UpdateListingAddonRequest {
            unit_price: Some(dec!(999.00)),
            ..Default::default()
        },
    )
    .await
    .expect("edit addon");

    // 1. Shrinking stay to Aug 1..Aug 4 without updating Boat Excursion (Aug 5) -> 400 INVALID_ADDON_SERVICE_DATE.
    let bad_shrink = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!("/api/v1/bookings/{booking_id}/change-quote"))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(serde_json::json!({
                "date_from": "2030-08-01",
                "date_to": "2030-08-04",
                "num_adults": 3
            }))
            .to_request(),
    )
    .await;
    assert_eq!(bad_shrink.status(), 400);
    let err_body: serde_json::Value = test::read_body_json(bad_shrink).await;
    assert_eq!(err_body["code"], "INVALID_ADDON_SERVICE_DATE");

    // 2. Shrinking stay to Aug 1..Aug 4 AND 3 adults WITH UpdateServiceDate to 2030-08-03 -> succeeds!
    let existing = get_booking_addons(&pool, booking_id).await.expect("addons");
    let trip_row = existing
        .iter()
        .find(|a| a.listing_addon_id == Some(per_trip.id))
        .expect("trip row");

    let update_delta = serde_json::json!([
        {
            "action": "update_service_date",
            "booking_addon_id": trip_row.id,
            "service_date": "2030-08-03"
        }
    ]);
    let ok_create = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!("/api/v1/bookings/{booking_id}/change-requests"))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(serde_json::json!({
                "date_from": "2030-08-01",
                "date_to": "2030-08-04",
                "num_adults": 3,
                "addons_delta": update_delta
            }))
            .to_request(),
    )
    .await;
    assert_eq!(ok_create.status(), 201);
    let created: ReservationChangeRequestResponse = test::read_body_json(ok_create).await;

    let approve_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!(
                "/api/v1/bookings/{booking_id}/change-requests/{}/approve",
                created.id
            ))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(host))
            .set_json(serde_json::json!({}))
            .to_request(),
    )
    .await;
    assert_eq!(approve_resp.status(), 200);

    // Verify recomputed EUR amounts (3 nights, 3 guests, locked FX 0.90):
    // - PerNight: 40 * 3 * 0.90 = 108.00 (snapshotted 40, NOT edited 999!)
    // - PerPerson: 20 * 3 * 0.90 = 54.00
    // - PerPersonPerNight: 10 * 3 * 3 * 0.90 = 81.00
    // - PerTrip: fixed at 100 * 0.90 = 90.00, service_date updated to 2030-08-03
    let final_addons = get_booking_addons(&pool, booking_id).await.expect("addons");
    let night_row = final_addons
        .iter()
        .find(|a| a.listing_addon_id == Some(per_night.id))
        .expect("night");
    let person_row = final_addons
        .iter()
        .find(|a| a.listing_addon_id == Some(per_person.id))
        .expect("person");
    let pppn_row = final_addons
        .iter()
        .find(|a| a.listing_addon_id == Some(pp_pn.id))
        .expect("pppn");
    let final_trip = final_addons
        .iter()
        .find(|a| a.listing_addon_id == Some(per_trip.id))
        .expect("trip");

    assert_eq!(night_row.line_subtotal, dec!(108.00));
    assert_eq!(person_row.line_subtotal, dec!(54.00));
    assert_eq!(pppn_row.line_subtotal, dec!(81.00));
    assert_eq!(final_trip.line_subtotal, dec!(90.00));
    assert_eq!(
        final_trip.service_date,
        chrono::NaiveDate::from_ymd_opt(2030, 8, 3)
    );
}

#[tokio::test]
async fn reservation_change_3step_quote_flow_idor_expiry_and_concurrent_accept() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let host = user(&pool, UserRole::Host).await;
    let guest = user(&pool, UserRole::Booker).await;
    let admin = user(&pool, UserRole::Admin).await;
    let villa = listing(&pool, host).await;

    let chef = create_listing_addon(
        &pool,
        villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Private Chef".to_string(),
            description: "Bespoke multi-course dinner".to_string(),
            pricing_unit: AddonPricingUnit::QuoteOnRequest,
            unit_price: None,
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 2,
            date_mode: AddonDateMode::Optional,
            note_prompt: Some("Menu preferences".to_string()),
            sort_order: 1,
        },
    )
    .await
    .expect("chef");

    let gateway_calls = Arc::new(AtomicUsize::new(0));
    let gw: Arc<dyn PaymentSettlementGateway> = Arc::new(CountingGateway {
        calls: gateway_calls.clone(),
    });
    let app = app!(pool, gw);

    let booking = create_and_confirm_booking(
        &app,
        TestBookingSeed {
            guest,
            admin,
            villa,
            check_in: "2030-09-10",
            check_out: "2030-09-13",
            currency: "USD",
            addons: serde_json::json!([]),
        },
    )
    .await;
    let booking_id: Uuid = booking["id"].as_str().expect("id").parse().expect("uuid");

    let other_booking = create_and_confirm_booking(
        &app,
        TestBookingSeed {
            guest,
            admin,
            villa,
            check_in: "2030-09-20",
            check_out: "2030-09-22",
            currency: "USD",
            addons: serde_json::json!([]),
        },
    )
    .await;
    let other_booking_id: Uuid = other_booking["id"]
        .as_str()
        .expect("id")
        .parse()
        .expect("uuid");

    // Step 1: Guest creates change request with QuoteOnRequest add-on -> pending_host_quote.
    let create_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!("/api/v1/bookings/{booking_id}/change-requests"))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(serde_json::json!({
                "addons_delta": [{
                    "action": "add",
                    "listing_addon_id": chef.id,
                    "quantity": 1,
                    "service_date": "2030-09-11",
                    "guest_note": "Seafood dinner for 2"
                }],
                "reason": "Anniversary dinner"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(create_resp.status(), 201);
    let created: ReservationChangeRequestResponse = test::read_body_json(create_resp).await;
    assert_eq!(created.status, ReservationChangeStatus::PendingHostQuote);
    assert!(created.requires_host_quote);

    // Single active request guard covers pending_host_quote -> 409 CHANGE_REQUEST_ALREADY_PENDING.
    let dup_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!("/api/v1/bookings/{booking_id}/change-requests"))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(serde_json::json!({ "date_to": "2030-09-14" }))
            .to_request(),
    )
    .await;
    assert_eq!(dup_resp.status(), 409);

    // Role IDOR: guest cannot call /quote -> 403.
    let guest_quote = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!(
                "/api/v1/bookings/{booking_id}/change-requests/{}/quote",
                created.id
            ))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(serde_json::json!({
                "addon_quotes": [{ "listing_addon_id": chef.id, "unit_price": "250.00" }]
            }))
            .to_request(),
    )
    .await;
    assert_eq!(guest_quote.status(), 403);

    // Cross-booking IDOR: host cannot quote with mismatched booking_id -> 404.
    let mismatch_quote = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!(
                "/api/v1/bookings/{other_booking_id}/change-requests/{}/quote",
                created.id
            ))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(host))
            .set_json(serde_json::json!({
                "addon_quotes": [{ "listing_addon_id": chef.id, "unit_price": "250.00" }]
            }))
            .to_request(),
    )
    .await;
    assert_eq!(mismatch_quote.status(), 404);

    // Negative unit_price -> 400 INVALID_ADDON_PRICE.
    let neg_quote = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!(
                "/api/v1/bookings/{booking_id}/change-requests/{}/quote",
                created.id
            ))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(host))
            .set_json(serde_json::json!({
                "addon_quotes": [{ "listing_addon_id": chef.id, "unit_price": "-1.00" }]
            }))
            .to_request(),
    )
    .await;
    assert_eq!(neg_quote.status(), 400);
    let neg_body: serde_json::Value = test::read_body_json(neg_quote).await;
    assert_eq!(neg_body["code"], "INVALID_ADDON_PRICE");

    // Step 2: Host submits valid quote -> quoted_pending_guest with quote_expires_at.
    let host_quote = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!(
                "/api/v1/bookings/{booking_id}/change-requests/{}/quote",
                created.id
            ))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(host))
            .set_json(serde_json::json!({
                "addon_quotes": [{ "listing_addon_id": chef.id, "unit_price": "250.00" }],
                "response_note": "Includes 3-course lobster menu"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(host_quote.status(), 200);
    let quoted: ReservationChangeRequestResponse = test::read_body_json(host_quote).await;
    assert_eq!(quoted.status, ReservationChangeStatus::QuotedPendingGuest);
    assert!(quoted.quote_expires_at.is_some());
    assert_eq!(quoted.pricing_snapshot.addons_subtotal, dec!(250.00));
    // 250 + 15% GCT (37.50) = 287.50.
    assert_eq!(quoted.balance_due, dec!(287.50));

    // Role IDOR: host cannot call /accept -> 403.
    let host_accept = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!(
                "/api/v1/bookings/{booking_id}/change-requests/{}/accept",
                created.id
            ))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(host))
            .set_json(serde_json::json!({}))
            .to_request(),
    )
    .await;
    assert_eq!(host_accept.status(), 403);

    // Cross-booking IDOR: guest cannot accept with mismatched booking_id -> 404.
    let mismatch_accept = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!(
                "/api/v1/bookings/{other_booking_id}/change-requests/{}/accept",
                created.id
            ))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(serde_json::json!({}))
            .to_request(),
    )
    .await;
    assert_eq!(mismatch_accept.status(), 404);

    // Expired quote test: backdate quote_expires_at and verify guest /accept is refused (409) & status becomes expired.
    sqlx::query(
        "UPDATE reservation_change_request SET quote_expires_at = NOW() - INTERVAL '1 minute' WHERE id = $1",
    )
    .bind(created.id)
    .execute(&pool)
    .await
    .expect("expire quote");

    let expired_accept = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!(
                "/api/v1/bookings/{booking_id}/change-requests/{}/accept",
                created.id
            ))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(serde_json::json!({}))
            .to_request(),
    )
    .await;
    assert_eq!(expired_accept.status(), 409);
    let after_expiry = db_core::reservation_change::get_change_request_by_id(&pool, created.id)
        .await
        .expect("fetch")
        .expect("exists");
    assert_eq!(after_expiry.status, ReservationChangeStatus::Expired);
    assert_eq!(gateway_calls.load(Ordering::SeqCst), 0);

    // Step 3: Create a fresh quote-on-request change, host quotes, and race TWO concurrent guest /accept calls!
    let create_resp2 = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!("/api/v1/bookings/{booking_id}/change-requests"))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(serde_json::json!({
                "addons_delta": [{
                    "action": "add",
                    "listing_addon_id": chef.id,
                    "quantity": 1,
                    "guest_note": "Seafood dinner"
                }]
            }))
            .to_request(),
    )
    .await;
    assert_eq!(create_resp2.status(), 201);
    let created2: ReservationChangeRequestResponse = test::read_body_json(create_resp2).await;

    let quote_resp2 = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!(
                "/api/v1/bookings/{booking_id}/change-requests/{}/quote",
                created2.id
            ))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(host))
            .set_json(serde_json::json!({
                "addon_quotes": [{ "listing_addon_id": chef.id, "unit_price": "250.00" }]
            }))
            .to_request(),
    )
    .await;
    assert_eq!(quote_resp2.status(), 200);

    let req_a = test::TestRequest::post()
        .uri(&format!(
            "/api/v1/bookings/{booking_id}/change-requests/{}/accept",
            created2.id
        ))
        .insert_header(("Accept", "application/json"))
        .insert_header(bearer(guest))
        .set_json(serde_json::json!({ "response_note": "Accepted A" }))
        .to_request();
    let req_b = test::TestRequest::post()
        .uri(&format!(
            "/api/v1/bookings/{booking_id}/change-requests/{}/accept",
            created2.id
        ))
        .insert_header(("Accept", "application/json"))
        .insert_header(bearer(guest))
        .set_json(serde_json::json!({ "response_note": "Accepted B" }))
        .to_request();

    let (resp_a, resp_b) = tokio::join!(
        test::call_service(&app, req_a),
        test::call_service(&app, req_b)
    );
    let mut statuses = [resp_a.status().as_u16(), resp_b.status().as_u16()];
    statuses.sort();
    assert_eq!(statuses, [200, 409]);
    // Zero double-settlement: gateway called strictly once!
    assert_eq!(gateway_calls.load(Ordering::SeqCst), 1);

    let addons_after = get_booking_addons(&pool, booking_id).await.expect("addons");
    assert_eq!(addons_after.len(), 1);
    assert_eq!(addons_after[0].line_subtotal, dec!(250.00));

    let history = get_booking_history(&pool, booking_id)
        .await
        .expect("history");
    let latest_history = history.last().expect("latest");
    assert_eq!(latest_history.addons_subtotal, dec!(250.00));
    assert_eq!(latest_history.addons_snapshot.0.len(), 1);

    // Step 4: Verify booking cancellation auto-cancels an active pending_host_quote request.
    let create_other = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&format!(
                "/api/v1/bookings/{other_booking_id}/change-requests"
            ))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(serde_json::json!({
                "addons_delta": [{
                    "action": "add",
                    "listing_addon_id": chef.id,
                    "quantity": 1
                }]
            }))
            .to_request(),
    )
    .await;
    assert_eq!(create_other.status(), 201);
    let created_other: ReservationChangeRequestResponse = test::read_body_json(create_other).await;
    assert_eq!(
        created_other.status,
        ReservationChangeStatus::PendingHostQuote
    );

    let cancel_booking = test::call_service(
        &app,
        test::TestRequest::patch()
            .uri(&format!("/api/v1/bookings/{other_booking_id}"))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(serde_json::json!({ "status": "cancelled" }))
            .to_request(),
    )
    .await;
    assert_eq!(cancel_booking.status(), 200);

    let cancelled_cr =
        db_core::reservation_change::get_change_request_by_id(&pool, created_other.id)
            .await
            .expect("fetch")
            .expect("exists");
    assert_eq!(cancelled_cr.status, ReservationChangeStatus::Cancelled);
}
