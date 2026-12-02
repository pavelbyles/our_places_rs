//! Custom quote API tests (#105, plan T25).

use super::authz_tests::{listing, settings, tax_settings, user};
use super::request_api_tests::{act, bearer, request_listing, submit};
use super::stay_pricing_pin_tests::test_db;
use actix_web::{App, test, web};
use db_core::models::UserRole;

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

fn quote(price: serde_json::Value) -> serde_json::Value {
    serde_json::json!({ "stay_price": price, "terms": "Wedding allowed until 10pm." })
}

#[tokio::test]
async fn quote_api_tests_preview_matches_the_sent_quote_and_the_hand_figures() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let (villa, host) = request_listing(&pool).await;
    let guest = user(&pool, UserRole::Booker).await;
    let app = app!(pool);
    let id = submit(&app, guest, villa, "2030-08-01", "2030-08-04").await;

    let (status, preview) = act(&app, host, &id, "quote-preview", quote("600.00".into())).await;
    assert_eq!(status, 200, "{preview}");
    assert_eq!(preview["subtotal"], "600.00");
    assert_eq!(preview["tax"], "90.00");
    assert_eq!(preview["platform_fee"], "30.00");
    assert_eq!(preview["total"], "720.00");

    let (status, sent) = act(&app, host, &id, "quote", quote("600.00".into())).await;
    assert_eq!(status, 201, "{sent}");
    assert_eq!(sent["status"], "quoted");
    assert_eq!(sent["quote"]["price"], preview);
    assert_eq!(sent["quote"]["terms"], "Wedding allowed until 10pm.");
    let quote_id = sent["quote"]["id"].as_str().expect("quote id").to_string();

    // The guest accepts the quote they saw and gets a hold at its total.
    let (status, booking) = act(
        &app,
        guest,
        &id,
        "checkout",
        serde_json::json!({ "quote_id": quote_id }),
    )
    .await;
    assert_eq!(status, 201, "{booking}");
    let total: rust_decimal::Decimal = booking["total_price"]
        .as_str()
        .expect("total is a string")
        .parse()
        .expect("a decimal");
    assert_eq!(total.to_string(), "720.00");
}

#[tokio::test]
async fn quote_api_tests_prices_must_be_strings_and_only_the_host_side_may_quote() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let (villa, host) = request_listing(&pool).await;
    let guest = user(&pool, UserRole::Booker).await;
    let other_host = user(&pool, UserRole::Host).await;
    let app = app!(pool);
    let id = submit(&app, guest, villa, "2030-08-01", "2030-08-04").await;

    assert_eq!(
        act(&app, host, &id, "quote", quote(600.5.into())).await.0,
        400
    );
    let (status, body) = act(&app, host, &id, "quote", quote("0".into())).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (400, Some("INVALID_QUOTE_PRICE"))
    );
    assert_eq!(
        act(&app, other_host, &id, "quote-preview", quote("600".into()))
            .await
            .0,
        403
    );
    assert_eq!(
        act(&app, other_host, &id, "quote", quote("600".into()))
            .await
            .0,
        403
    );
    assert_eq!(
        act(&app, guest, &id, "quote", quote("600".into())).await.0,
        403
    );

    sqlx::query(
        "UPDATE booking_request SET expires_at = NOW() - INTERVAL '1 minute' WHERE id = $1::uuid",
    )
    .bind(&id)
    .execute(&pool)
    .await
    .expect("lapse");
    let (status, body) = act(&app, host, &id, "quote", quote("600".into())).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (409, Some("REQUEST_EXPIRED"))
    );
}

#[tokio::test]
async fn quote_api_tests_a_quote_on_an_enquiry_becomes_a_quoted_request() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let host = user(&pool, UserRole::Host).await;
    let villa = listing(&pool, host).await;
    let guest = user(&pool, UserRole::Booker).await;
    let app = app!(pool);

    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/enquiries")
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(serde_json::json!({
                "listing_id": villa,
                "check_in": "2030-08-01",
                "check_out": "2030-08-04",
                "guests": 2,
                "currency": "USD",
                "message": "Can you do a better price?",
            }))
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), 201);
    let enquiry: serde_json::Value = test::read_body_json(resp).await;
    let uri = format!(
        "/api/v1/enquiries/{}/quote",
        enquiry["id"].as_str().expect("id")
    );
    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri(&uri)
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(host))
            .set_json(quote("500.00".into()))
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), 201);
    let request: serde_json::Value = test::read_body_json(resp).await;
    assert_eq!(request["status"], "quoted");
    assert_eq!(request["origin"], "enquiry_quote");
    assert_eq!(request["quote"]["price"]["total"], "600.00");
}

mod addon_checkout_quote_and_hold_tests {
    use super::super::authz_tests::{listing, settings, tax_settings, user};
    use super::super::request_api_tests::bearer;
    use super::super::stay_pricing_pin_tests::test_db;
    use actix_web::{App, test, web};
    use common::addon::{
        AddonDateMode, AddonPricingUnit, CreateListingAddonRequest, UpdateListingAddonRequest,
    };
    use db_core::addon::{create_listing_addon, get_booking_addons, update_listing_addon};
    use db_core::booking::get_booking_history;
    use db_core::models::UserRole;
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;
    use sqlx::PgPool;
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
    }

    fn dec_json(val: &serde_json::Value) -> Decimal {
        val.as_str()
            .map(str::to_string)
            .unwrap_or_else(|| val.to_string())
            .parse()
            .expect("decimal")
    }

    async fn seed_eur_rate(pool: &PgPool, rate: Decimal) {
        sqlx::query(
            "INSERT INTO currency_exchange_rates (base_currency, target_currency, rate, effective_at)
             VALUES ('USD', 'EUR', $1, NOW() - INTERVAL '1 hour')",
        )
        .bind(rate)
        .execute(pool)
        .await
        .expect("seed EUR rate");
    }

    async fn seed_promo_with_min_value(
        pool: &PgPool,
        created_by: Uuid,
        code: &str,
        min_value_usd: Decimal,
    ) {
        sqlx::query(
            "INSERT INTO promo_code (code, discount_type, discount_value, scope, min_booking_value,
                 currency, valid_from, valid_to, applies_to_all, created_by)
             VALUES ($1, 'percentage', 10, 'stay', $2, 'USD', NOW() - INTERVAL '1 day',
                 NOW() + INTERVAL '1 day', TRUE, $3)",
        )
        .bind(code)
        .bind(min_value_usd)
        .bind(created_by)
        .execute(pool)
        .await
        .expect("seed promo");
    }

    #[tokio::test]
    async fn quote_and_hold_with_addons_promo_exclusion_platform_fee_fx_and_snapshots() {
        let test_db = test_db();
        let pool = test_db.get_pool().await;
        let host = user(&pool, UserRole::Host).await;
        let guest = user(&pool, UserRole::Booker).await;
        let villa = listing(&pool, host).await;
        seed_eur_rate(&pool, dec!(0.90)).await;
        // 10% off stay, requires at least USD 700 stay subtotal (add-ons excluded).
        seed_promo_with_min_value(&pool, host, "STAY700", dec!(700.00)).await;

        // Listing has USD 200/night; add USD 100 cleaning fee & USD 250 deposit.
        sqlx::query(
            "UPDATE listing SET cleaning_fee = 100.00, damage_deposit = 250.00 WHERE id = $1",
        )
        .bind(villa)
        .execute(&pool)
        .await
        .expect("update listing fees");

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
                note_prompt: Some("Dietary notes".to_string()),
                sort_order: 1,
            },
        )
        .await
        .expect("chef addon");

        let transfer = create_listing_addon(
            &pool,
            villa,
            &CreateListingAddonRequest {
                catalogue_id: None,
                name: "Airport Transfer".to_string(),
                description: "One-way SUV".to_string(),
                pricing_unit: AddonPricingUnit::PerTrip,
                unit_price: Some(dec!(80.00)),
                is_taxable: false,
                min_quantity: 1,
                max_quantity: 4,
                date_mode: AddonDateMode::Required,
                note_prompt: Some("Flight number".to_string()),
                sort_order: 2,
            },
        )
        .await
        .expect("transfer addon");

        let app = app!(pool);

        // 1. 3 nights = USD 600 (< 700 min_booking_value). Even with USD 230 of add-ons,
        // promo eligibility MUST refuse because add-ons are excluded from min_booking_value.
        let short_addons = serde_json::json!([
            {
                "listing_addon_id": chef.id,
                "quantity": 1,
                "service_date": "2030-08-02",
                "guest_note": "Vegan",
                "expected_unit_price": "50.00",
                "expected_is_taxable": true
            },
            {
                "listing_addon_id": transfer.id,
                "quantity": 1,
                "service_date": "2030-08-01",
                "guest_note": "Flight AA100",
                "expected_unit_price": "80.00",
                "expected_is_taxable": false
            }
        ]);
        let resp = test::call_service(
            &app,
            test::TestRequest::post()
                .uri("/api/v1/bookings/quote")
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(guest))
                .set_json(serde_json::json!({
                    "listing_id": villa,
                    "check_in": "2030-08-01",
                    "check_out": "2030-08-04",
                    "guests": 2,
                    "currency": "EUR",
                    "promo_code": "STAY700",
                    "addons": short_addons,
                }))
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let short_quote: serde_json::Value = test::read_body_json(resp).await;
        assert!(short_quote["promo"].is_null());
        assert_eq!(
            short_quote["promo_refusal"]["code"],
            "PROMO_MIN_VALUE_NOT_MET"
        );

        // 2. 4 nights = USD 800 * 0.90 = 720.00 EUR (>= 630.00 EUR threshold).
        // Promo discount = 10% of 720.00 = 72.00 EUR (add-ons excluded!).
        // Discounted stay = 648.00 EUR; cleaning = 90.00 EUR; deposit = 225.00 EUR.
        // Chef (PerNight, 4 nights, qty 1): 50 * 4 * 0.90 = 180.00 EUR (taxable).
        // Transfer (PerTrip, qty 2): 80 * 2 * 0.90 = 144.00 EUR (non-taxable).
        // Addons subtotal = 180.00 + 144.00 = 324.00 EUR.
        // Taxable base = 648.00 + 90.00 + 180.00 = 918.00 EUR -> GCT 15% = 137.70 EUR.
        // Platform fee = 5% of 648.00 = 32.40 EUR (add-ons excluded!).
        // Total = 648.00 + 90.00 + 324.00 + 137.70 + 32.40 + 225.00 = 1457.10 EUR.
        let selected_addons = serde_json::json!([
            {
                "listing_addon_id": chef.id,
                "quantity": 1,
                "service_date": "2030-08-02",
                "guest_note": "  Gluten free  ",
                "expected_unit_price": "50.00",
                "expected_is_taxable": true
            },
            {
                "listing_addon_id": transfer.id,
                "quantity": 2,
                "service_date": "2030-08-01",
                "guest_note": "Flight AA200",
                "expected_unit_price": "80.00",
                "expected_is_taxable": false
            }
        ]);
        let quote_resp = test::call_service(
            &app,
            test::TestRequest::post()
                .uri("/api/v1/bookings/quote")
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(guest))
                .set_json(serde_json::json!({
                    "listing_id": villa,
                    "check_in": "2030-08-01",
                    "check_out": "2030-08-05",
                    "guests": 2,
                    "currency": "EUR",
                    "promo_code": "STAY700",
                    "addons": selected_addons,
                }))
                .to_request(),
        )
        .await;
        assert_eq!(quote_resp.status(), 200);
        let quote: serde_json::Value = test::read_body_json(quote_resp).await;
        assert_eq!(quote["promo"]["code"], "STAY700");
        assert_eq!(dec_json(&quote["promo"]["discount"]), dec!(72.00));
        assert_eq!(dec_json(&quote["addons_subtotal"]), dec!(324.00));
        assert_eq!(dec_json(&quote["platform_fee"]), dec!(32.40));
        assert_eq!(dec_json(&quote["tax_amount"]), dec!(137.70));
        assert_eq!(dec_json(&quote["total_amount"]), dec!(1457.10));
        assert_eq!(quote["addons"].as_array().map(Vec::len), Some(2));
        assert_eq!(dec_json(&quote["addons"][0]["line_subtotal"]), dec!(180.00));
        assert_eq!(dec_json(&quote["addons"][0]["line_tax"]), dec!(27.00));
        assert_eq!(dec_json(&quote["addons"][1]["line_subtotal"]), dec!(144.00));
        assert_eq!(dec_json(&quote["addons"][1]["line_tax"]), dec!(0));

        // 3. Place instant hold with exact same add-ons and verify parity & snapshots.
        let hold_resp = test::call_service(
            &app,
            test::TestRequest::post()
                .uri("/api/v1/bookings")
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(guest))
                .set_json(serde_json::json!({
                    "guest_id": guest,
                    "listing_id": villa,
                    "check_in": "2030-08-01",
                    "check_out": "2030-08-05",
                    "num_adults": 2,
                    "num_children": 0,
                    "num_infants": 0,
                    "num_pets": 0,
                    "is_business_trip": false,
                    "currency": "EUR",
                    "agreed_cancellation_policy": "Flexible",
                    "promo_code": "STAY700",
                    "addons": selected_addons,
                }))
                .to_request(),
        )
        .await;
        assert_eq!(hold_resp.status(), 201);
        let hold_body: serde_json::Value = test::read_body_json(hold_resp).await;
        assert_eq!(dec_json(&hold_body["addons_subtotal"]), dec!(324.00));
        assert_eq!(
            dec_json(&hold_body["taxable_addons_subtotal"]),
            dec!(180.00)
        );
        assert_eq!(dec_json(&hold_body["platform_fee"]), dec!(32.40));
        assert_eq!(dec_json(&hold_body["tax_value"]), dec!(137.70));
        assert_eq!(dec_json(&hold_body["total_price"]), dec!(1457.10));
        assert_eq!(hold_body["addons"].as_array().map(Vec::len), Some(2));

        let booking_id: Uuid = hold_body["id"]
            .as_str()
            .expect("booking id")
            .parse()
            .expect("uuid");

        let history = get_booking_history(&pool, booking_id)
            .await
            .expect("history");
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].addons_subtotal, dec!(324.00));
        assert_eq!(history[0].addons_snapshot.0.len(), 2);

        // 4. Subsequent listing_addon edits leave snapshots untouched.
        update_listing_addon(
            &pool,
            villa,
            chef.id,
            &UpdateListingAddonRequest {
                unit_price: Some(dec!(999.00)),
                is_active: Some(false),
                ..Default::default()
            },
        )
        .await
        .expect("mutate listing addon");

        let persisted_addons = get_booking_addons(&pool, booking_id)
            .await
            .expect("booking addons");
        assert_eq!(persisted_addons[0].unit_price_listing, dec!(50.00));
        assert_eq!(persisted_addons[0].line_subtotal, dec!(180.00));

        let get_resp = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(&format!("/api/v1/bookings/{booking_id}"))
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(guest))
                .to_request(),
        )
        .await;
        assert_eq!(get_resp.status(), 200);
        let fetched: serde_json::Value = test::read_body_json(get_resp).await;
        assert_eq!(fetched["addons"].as_array().map(Vec::len), Some(2));
        assert_eq!(
            dec_json(&fetched["addons"][0]["unit_price_listing"]),
            dec!(50.00)
        );
    }

    #[tokio::test]
    async fn quote_and_hold_reject_invalid_addon_inputs_drift_and_missing_fx() {
        let test_db = test_db();
        let pool = test_db.get_pool().await;
        let host = user(&pool, UserRole::Host).await;
        let guest = user(&pool, UserRole::Booker).await;
        let villa = listing(&pool, host).await;
        let other_villa = listing(&pool, host).await;

        let fixed_req_date = create_listing_addon(
            &pool,
            villa,
            &CreateListingAddonRequest {
                catalogue_id: None,
                name: "Airport Transfer".to_string(),
                description: String::default(),
                pricing_unit: AddonPricingUnit::PerTrip,
                unit_price: Some(dec!(80.00)),
                is_taxable: true,
                min_quantity: 2,
                max_quantity: 4,
                date_mode: AddonDateMode::Required,
                note_prompt: None,
                sort_order: 1,
            },
        )
        .await
        .expect("fixed req date addon");

        let no_date_addon = create_listing_addon(
            &pool,
            villa,
            &CreateListingAddonRequest {
                catalogue_id: None,
                name: "Grocery Pre-Stocking".to_string(),
                description: String::default(),
                pricing_unit: AddonPricingUnit::PerStay,
                unit_price: Some(dec!(60.00)),
                is_taxable: false,
                min_quantity: 1,
                max_quantity: 2,
                date_mode: AddonDateMode::None,
                note_prompt: None,
                sort_order: 2,
            },
        )
        .await
        .expect("no date addon");

        let quote_only = create_listing_addon(
            &pool,
            villa,
            &CreateListingAddonRequest {
                catalogue_id: None,
                name: "Private Chef".to_string(),
                description: String::default(),
                pricing_unit: AddonPricingUnit::QuoteOnRequest,
                unit_price: None,
                is_taxable: true,
                min_quantity: 1,
                max_quantity: 1,
                date_mode: AddonDateMode::Optional,
                note_prompt: None,
                sort_order: 3,
            },
        )
        .await
        .expect("quote only addon");

        let foreign_addon = create_listing_addon(
            &pool,
            other_villa,
            &CreateListingAddonRequest {
                catalogue_id: None,
                name: "Other Villa Chef".to_string(),
                description: String::default(),
                pricing_unit: AddonPricingUnit::PerStay,
                unit_price: Some(dec!(120.00)),
                is_taxable: true,
                min_quantity: 1,
                max_quantity: 2,
                date_mode: AddonDateMode::None,
                note_prompt: None,
                sort_order: 1,
            },
        )
        .await
        .expect("foreign addon");

        let app = app!(pool);

        let post_hold = |currency: &str, addons: serde_json::Value| {
            let req = test::TestRequest::post()
                .uri("/api/v1/bookings")
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(guest))
                .set_json(serde_json::json!({
                    "guest_id": guest,
                    "listing_id": villa,
                    "check_in": "2030-08-01",
                    "check_out": "2030-08-05",
                    "num_adults": 2,
                    "num_children": 0,
                    "num_infants": 0,
                    "num_pets": 0,
                    "is_business_trip": false,
                    "currency": currency,
                    "agreed_cancellation_policy": "Flexible",
                    "addons": addons,
                }))
                .to_request();
            test::call_service(&app, req)
        };

        let post_quote = |currency: &str, addons: serde_json::Value| {
            let req = test::TestRequest::post()
                .uri("/api/v1/bookings/quote")
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(guest))
                .set_json(serde_json::json!({
                    "listing_id": villa,
                    "check_in": "2030-08-01",
                    "check_out": "2030-08-05",
                    "guests": 2,
                    "currency": currency,
                    "addons": addons,
                }))
                .to_request();
            test::call_service(&app, req)
        };

        let cases: Vec<(&str, serde_json::Value, u16, &str)> = vec![
            (
                "USD",
                serde_json::json!([{ "listing_addon_id": quote_only.id, "quantity": 1 }]),
                400,
                "ADDON_QUOTE_REQUIRED",
            ),
            (
                "USD",
                serde_json::json!([{
                    "listing_addon_id": fixed_req_date.id,
                    "quantity": 2,
                    "service_date": "2030-08-01",
                    "expected_unit_price": "75.00",
                    "expected_is_taxable": true
                }]),
                409,
                "ADDON_CHANGED",
            ),
            (
                "USD",
                serde_json::json!([{
                    "listing_addon_id": fixed_req_date.id,
                    "quantity": 2,
                    "service_date": "2030-08-01",
                    "expected_unit_price": "80.00",
                    "expected_is_taxable": false
                }]),
                409,
                "ADDON_CHANGED",
            ),
            (
                "USD",
                serde_json::json!([
                    { "listing_addon_id": no_date_addon.id, "quantity": 1 },
                    { "listing_addon_id": no_date_addon.id, "quantity": 1 }
                ]),
                400,
                "DUPLICATE_ADDON",
            ),
            (
                "USD",
                serde_json::json!([{ "listing_addon_id": fixed_req_date.id, "quantity": 2 }]),
                400,
                "INVALID_ADDON_SERVICE_DATE",
            ),
            (
                "USD",
                serde_json::json!([{
                    "listing_addon_id": fixed_req_date.id,
                    "quantity": 2,
                    "service_date": "2030-07-31"
                }]),
                400,
                "INVALID_ADDON_SERVICE_DATE",
            ),
            (
                "USD",
                serde_json::json!([{
                    "listing_addon_id": no_date_addon.id,
                    "quantity": 1,
                    "service_date": "2030-08-02"
                }]),
                400,
                "INVALID_ADDON_SERVICE_DATE",
            ),
            (
                "USD",
                serde_json::json!([{
                    "listing_addon_id": fixed_req_date.id,
                    "quantity": 1,
                    "service_date": "2030-08-01"
                }]),
                400,
                "INVALID_ADDON_QUANTITY",
            ),
            (
                "USD",
                serde_json::json!([{
                    "listing_addon_id": no_date_addon.id,
                    "quantity": 1,
                    "guest_note": "a".repeat(501)
                }]),
                400,
                "INVALID_ADDON_NOTE",
            ),
            (
                "USD",
                serde_json::json!([{ "listing_addon_id": foreign_addon.id, "quantity": 1 }]),
                400,
                "ADDON_UNAVAILABLE",
            ),
            (
                "CAD",
                serde_json::json!([{ "listing_addon_id": no_date_addon.id, "quantity": 1 }]),
                422,
                "FX_RATE_UNAVAILABLE",
            ),
        ];

        for (currency, addons, expected_status, expected_code) in cases {
            let quote_res = post_quote(currency, addons.clone()).await;
            assert_eq!(
                quote_res.status().as_u16(),
                expected_status,
                "quote {expected_code}"
            );
            let quote_json: serde_json::Value = test::read_body_json(quote_res).await;
            assert_eq!(quote_json["code"].as_str(), Some(expected_code));

            let hold_res = post_hold(currency, addons).await;
            assert_eq!(
                hold_res.status().as_u16(),
                expected_status,
                "hold {expected_code}"
            );
            let hold_json: serde_json::Value = test::read_body_json(hold_res).await;
            assert_eq!(hold_json["code"].as_str(), Some(expected_code));
        }
    }
}
