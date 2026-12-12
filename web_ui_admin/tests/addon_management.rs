//! Handler, authorization, rendering, and API-client integration tests for
//! Spec 104 add-on services in `web_ui_admin`.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, NaiveDate, Utc};
use common::addon::{
    AddonCatalogueDto, AddonDateMode, AddonPricingUnit, BookingAddonSnapshot, ListingAddonDto,
};
use common::booking_request::RequestedAddonSnapshot;
use common::http_client::{AuthenticatedClient, TokenProvider};
use common::models::{
    BookingMetadataResponse, BookingResponse, ChangeInitiatorRole, ChangeSettlementStatus,
    ListingDetails, ListingResponse, ReservationChangeAddonDelta, ReservationChangePricingSnapshot,
    ReservationChangeRequestResponse, ReservationChangeStatus, SessionResponse, UserResponse,
};
use common::payout::{PayoutLedgerEntry, PayoutLedgerResponse, PayoutStatus, PayoutSummary};
use reqwest::StatusCode;
use rust_decimal::Decimal;
use tokio::net::TcpListener;
use topcoat::cookie::CookieLayer;
use topcoat::router::{Router, layout};
use topcoat::session::{SessionTokenStore, cookie::CookieTokenStore};
use topcoat::view::{Child, View, view};
use uuid::Uuid;
use web_client::{TopcoatApiClient, jwt::ServiceJwt};
use web_ui_admin::pages::addon_catalogue::{
    addon_catalogue_page, create_addon_catalogue_submit, toggle_addon_catalogue_submit,
    update_addon_catalogue_submit,
};
use web_ui_admin::pages::bookings::detail::{
    ChangeQuoteForm, booking_dialog, parse_change_quote_form, quote_change,
};
use web_ui_admin::pages::listings::addons::{
    create_listing_addon_submit, listing_addons_page, toggle_listing_addon_submit,
    update_listing_addon_submit,
};
use web_ui_admin::pages::payouts::{export_payouts, payouts_page};
use web_ui_admin::pages::requests::{QuoteForm, quote_body};
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

struct FixedIdToken;

#[async_trait::async_trait]
impl TokenProvider for FixedIdToken {
    async fn get_token(&self, _audience: &str) -> anyhow::Result<String> {
        Ok("service-id-token".to_string())
    }
}

#[layout("/")]
async fn test_layout(cx: &topcoat::context::Cx, slot: Child<'_>) -> topcoat::Result<impl View> {
    let _ = cx;
    Ok(view! { <div>(slot)</div> })
}

async fn serve(api: &MockServer) -> Result<String, Box<dyn std::error::Error>> {
    let service_jwt = ServiceJwt::from_secret("test-jwt-secret-for-addon-ui")?;
    let sessions = SessionTokenStore::new(CookieTokenStore::new().name("op_admin_session"));
    let client = TopcoatApiClient::new(
        AuthenticatedClient::with_token_provider(Arc::new(FixedIdToken)),
        api.uri(),
        api.uri(),
        api.uri(),
    );
    let router = Router::builder()
        .layout(test_layout)
        .page(web_ui_admin::pages::auth::login_submit)
        .page(addon_catalogue_page)
        .page(create_addon_catalogue_submit)
        .page(update_addon_catalogue_submit)
        .page(toggle_addon_catalogue_submit)
        .page(listing_addons_page)
        .page(create_listing_addon_submit)
        .page(update_listing_addon_submit)
        .page(toggle_listing_addon_submit)
        .page(booking_dialog)
        .page(quote_change)
        .page(payouts_page)
        .route(export_payouts)
        .layer(CookieLayer::new())
        .with(sessions)
        .with(client)
        .with(service_jwt)
        .build();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = topcoat::serve(listener, router).await;
    });
    Ok(format!("http://{addr}"))
}

fn no_redirect_client() -> Result<reqwest::Client, Box<dyn std::error::Error>> {
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

fn cookie_pair_from(res: &reqwest::Response) -> Option<String> {
    res.headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .find_map(|v| v.to_str().ok()?.split(';').next().map(str::to_string))
}

async fn sign_in_as(
    api: &MockServer,
    base: &str,
    client: &reqwest::Client,
    user_id: Uuid,
    role: &str,
    now: DateTime<Utc>,
) -> Result<String, Box<dyn std::error::Error>> {
    let email = format!("{role}@ourplaces.example");
    let session = SessionResponse {
        token_hash: format!("tok-{role}"),
        user_id,
        email: email.clone(),
        name: format!("Test {role}"),
        role: role.to_string(),
        namespace: "admin".to_string(),
        created_at: now,
        last_accessed_at: now,
        expires_at: now.timestamp() + 3600,
    };
    Mock::given(method("GET"))
        .and(wiremock::matchers::path_regex(
            r"^/api/v1/sessions/[0-9a-f]+$",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(session.clone()))
        .mount(api)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/users/login"))
        .respond_with(ResponseTemplate::new(200).set_body_json(UserResponse {
            id: user_id,
            email,
            first_name: "Test".into(),
            last_name: role.into(),
            phone_number: None,
            is_active: true,
            is_verified: true,
            verification_code: None,
            created_at: now,
            updated_at: now,
            attributes: serde_json::json!({}),
            roles: vec![role.into()],
            default_currency: "USD".into(),
            preferred_locale: None,
            deleted_at: None,
            slug: format!("test-{role}"),
        }))
        .mount(api)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/sessions"))
        .respond_with(ResponseTemplate::new(201).set_body_json(session))
        .mount(api)
        .await;

    let res = client
        .post(format!("{base}/login"))
        .form(&[
            ("email", format!("{role}@ourplaces.example")),
            ("password", "pw".into()),
        ])
        .send()
        .await?;
    cookie_pair_from(&res).ok_or_else(|| "missing session cookie".into())
}

fn sample_listing(owner_id: Uuid, id: Uuid, name: &str, now: DateTime<Utc>) -> ListingResponse {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "user_id": owner_id,
        "name": name,
        "listing_structure": "Villa",
        "country": "Jamaica",
        "is_active": true,
        "added_at": now,
        "max_guests": 6,
        "bedrooms": 3,
        "beds": 3,
        "full_bathrooms": 3,
        "half_bathrooms": 0,
        "base_currency": "USD",
        "slug": format!("v-{}", id.simple()),
        "minimum_stay": 1,
        "days_between_bookings": 0
    }))
    .unwrap_or_else(|e| panic!("listing fixture: {e}"))
}

#[tokio::test]
async fn admin_addon_catalogue_enforces_403_and_handles_crud()
-> Result<(), Box<dyn std::error::Error>> {
    let now = Utc::now();
    let client = no_redirect_client()?;

    // Host gets 403 on GET and POST /admin/addon-catalogue.
    let host_api = MockServer::start().await;
    let host_base = serve(&host_api).await?;
    let host_cookie =
        sign_in_as(&host_api, &host_base, &client, Uuid::now_v7(), "host", now).await?;
    let host_get = client
        .get(format!("{host_base}/admin/addon-catalogue"))
        .header(reqwest::header::COOKIE, &host_cookie)
        .send()
        .await?;
    assert_eq!(host_get.status(), StatusCode::FORBIDDEN);

    let host_post = client
        .post(format!("{host_base}/admin/addon-catalogue"))
        .header(reqwest::header::COOKIE, &host_cookie)
        .form(&[
            ("slug", "chef"),
            ("name", "Chef"),
            ("default_pricing_unit", "per_stay"),
        ])
        .send()
        .await?;
    assert_eq!(host_post.status(), StatusCode::FORBIDDEN);

    // Admin lists active+inactive, creates, and toggles.
    let admin_api = MockServer::start().await;
    let admin_base = serve(&admin_api).await?;
    let admin_cookie = sign_in_as(
        &admin_api,
        &admin_base,
        &client,
        Uuid::now_v7(),
        "admin",
        now,
    )
    .await?;
    let cat_id = Uuid::now_v7();
    let inactive_id = Uuid::now_v7();
    let entries = vec![
        AddonCatalogueDto {
            id: cat_id,
            slug: "airport_transfer".into(),
            name: "Airport Transfer".into(),
            description: "Private SUV".into(),
            default_pricing_unit: AddonPricingUnit::PerTrip,
            default_is_taxable: true,
            is_active: true,
            sort_order: 1,
            created_at: now,
            updated_at: now,
        },
        AddonCatalogueDto {
            id: inactive_id,
            slug: "legacy_tour".into(),
            name: "Legacy Tour".into(),
            description: String::default(),
            default_pricing_unit: AddonPricingUnit::PerPerson,
            default_is_taxable: false,
            is_active: false,
            sort_order: 2,
            created_at: now,
            updated_at: now,
        },
    ];

    Mock::given(method("GET"))
        .and(path("/api/v1/addon-catalogue"))
        .respond_with(ResponseTemplate::new(200).set_body_json(entries.clone()))
        .mount(&admin_api)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/admin/addon-catalogue"))
        .and(body_partial_json(serde_json::json!({
            "slug": "private_chef",
            "name": "Private Chef",
            "default_pricing_unit": "quote_on_request",
            "default_is_taxable": true,
            "sort_order": 5
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(AddonCatalogueDto {
            id: Uuid::now_v7(),
            slug: "private_chef".into(),
            name: "Private Chef".into(),
            description: String::default(),
            default_pricing_unit: AddonPricingUnit::QuoteOnRequest,
            default_is_taxable: true,
            is_active: true,
            sort_order: 5,
            created_at: now,
            updated_at: now,
        }))
        .mount(&admin_api)
        .await;
    Mock::given(method("PATCH"))
        .and(path(format!("/api/v1/admin/addon-catalogue/{cat_id}")))
        .and(body_partial_json(serde_json::json!({ "is_active": false })))
        .respond_with(ResponseTemplate::new(200).set_body_json(AddonCatalogueDto {
            is_active: false,
            ..entries[0].clone()
        }))
        .mount(&admin_api)
        .await;

    let page = client
        .get(format!("{admin_base}/admin/addon-catalogue"))
        .header(reqwest::header::COOKIE, &admin_cookie)
        .send()
        .await?;
    assert_eq!(page.status(), StatusCode::OK);
    let body = page.text().await?;
    assert!(body.contains("airport_transfer"), "{body}");
    assert!(body.contains("legacy_tour"), "{body}");

    let created = client
        .post(format!("{admin_base}/admin/addon-catalogue"))
        .header(reqwest::header::COOKIE, &admin_cookie)
        .form(&[
            ("slug", "private_chef"),
            ("name", "Private Chef"),
            ("description", ""),
            ("default_pricing_unit", "quote_on_request"),
            ("default_is_taxable", "on"),
            ("sort_order", "5"),
        ])
        .send()
        .await?;
    assert_eq!(created.status(), StatusCode::SEE_OTHER);

    let toggled = client
        .post(format!(
            "{admin_base}/admin/addon-catalogue/{cat_id}/toggle"
        ))
        .header(reqwest::header::COOKIE, &admin_cookie)
        .header("HX-Request", "true")
        .form(&[("is_active", "false")])
        .send()
        .await?;
    assert_eq!(toggled.status(), StatusCode::OK);
    let toggle_body = toggled.text().await?;
    assert!(
        toggle_body.contains("Add-on catalogue status updated."),
        "{toggle_body}"
    );

    Ok(())
}

#[tokio::test]
async fn listing_addons_routes_render_and_create_catalogue_and_custom_addons()
-> Result<(), Box<dyn std::error::Error>> {
    let now = Utc::now();
    let client = no_redirect_client()?;
    let api = MockServer::start().await;
    let base = serve(&api).await?;
    let host_id = Uuid::now_v7();
    let cookie = sign_in_as(&api, &base, &client, host_id, "host", now).await?;

    let listing_id = Uuid::now_v7();
    let cat_id = Uuid::now_v7();
    let listing = sample_listing(host_id, listing_id, "Coral Villa", now);
    let details = ListingDetails {
        early_bird_offers: Vec::new(),
        listing: listing.clone(),
        images: Vec::new(),
        host_name: Some("Host".into()),
        rating_summary: None,
        addons: Vec::new(),
    };
    let cat = AddonCatalogueDto {
        id: cat_id,
        slug: "private_chef".into(),
        name: "Private Chef".into(),
        description: "Chef service".into(),
        default_pricing_unit: AddonPricingUnit::QuoteOnRequest,
        default_is_taxable: true,
        is_active: true,
        sort_order: 1,
        created_at: now,
        updated_at: now,
    };

    Mock::given(method("GET"))
        .and(path(format!("/api/v1/listings/{listing_id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(details))
        .mount(&api)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/api/v1/listings/{listing_id}/addons")))
        .respond_with(ResponseTemplate::new(200).set_body_json(Vec::<ListingAddonDto>::new()))
        .mount(&api)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/addon-catalogue"))
        .respond_with(ResponseTemplate::new(200).set_body_json(vec![cat]))
        .mount(&api)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/api/v1/listings/{listing_id}/addons")))
        .and(body_partial_json(serde_json::json!({
            "catalogue_id": cat_id,
            "name": "Private Chef",
            "pricing_unit": "quote_on_request",
            "unit_price": null
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(ListingAddonDto {
            id: Uuid::now_v7(),
            listing_id,
            catalogue_id: Some(cat_id),
            name: "Private Chef".into(),
            description: "Chef service".into(),
            pricing_unit: AddonPricingUnit::QuoteOnRequest,
            unit_price: None,
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 10,
            date_mode: AddonDateMode::Optional,
            note_prompt: Some("Menu preferences".into()),
            is_active: true,
            sort_order: 1,
            created_at: now,
            updated_at: now,
        }))
        .mount(&api)
        .await;

    let res = client
        .get(format!("{base}/admin/listings/{listing_id}/addons"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await?;
    assert_eq!(res.status(), StatusCode::OK);
    let html = res.text().await?;
    assert!(
        html.contains("Taxable (inherited from catalogue)"),
        "{html}"
    );
    assert!(html.contains("create-custom-addon-form"), "{html}");

    let created = client
        .post(format!("{base}/admin/listings/{listing_id}/addons"))
        .header(reqwest::header::COOKIE, &cookie)
        .header("HX-Request", "true")
        .form(&[
            ("catalogue_id", cat_id.to_string().as_str()),
            ("name", "Private Chef"),
            ("description", "Chef service"),
            ("pricing_unit", "quote_on_request"),
            ("unit_price", "999.00"),
            ("min_quantity", "1"),
            ("max_quantity", "10"),
            ("date_mode", "optional"),
            ("note_prompt", "Menu preferences"),
            ("sort_order", "1"),
        ])
        .send()
        .await?;
    assert_eq!(created.status(), StatusCode::OK);
    let created_html = created.text().await?;
    assert!(
        created_html.contains("Add-on added to listing."),
        "{created_html}"
    );

    Ok(())
}

#[tokio::test]
async fn request_quote_submits_addon_quotes_and_booking_change_quotes_pending_host_quote()
-> Result<(), Box<dyn std::error::Error>> {
    let now = Utc::now();
    let client = no_redirect_client()?;
    let api = MockServer::start().await;
    let base = serve(&api).await?;
    let host_id = Uuid::now_v7();
    let cookie = sign_in_as(&api, &base, &client, host_id, "host", now).await?;

    // 1. Verify QuoteForm -> quote_body -> TopcoatApiClient::quote_booking_request
    let req_id = Uuid::now_v7();
    let addon_id = Uuid::now_v7();
    let requested = vec![RequestedAddonSnapshot {
        listing_addon_id: addon_id,
        catalogue_id: None,
        name: "Private Chef".into(),
        pricing_unit: AddonPricingUnit::QuoteOnRequest,
        unit_price_listing: None,
        is_taxable: true,
        quantity: 1,
        service_date: None,
        guest_note: None,
        declined: false,
    }];
    let mut rest = HashMap::new();
    rest.insert(format!("addon_price:{addon_id}"), "240.00".into());
    let quote_req = quote_body(
        &QuoteForm {
            stay_price: "1200.00".into(),
            terms: "Includes setup".into(),
            rest,
        },
        &requested,
    )
    .map_err(|e| format!("{e:?}"))?;

    Mock::given(method("POST"))
        .and(path(format!("/api/v1/booking-requests/{req_id}/quote")))
        .and(body_partial_json(serde_json::json!({
            "stay_price": "1200.00",
            "terms": "Includes setup",
            "addon_quotes": [{
                "listing_addon_id": addon_id,
                "unit_price": "240.00",
                "declined": false
            }]
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
            "id": req_id,
            "conversation_id": Uuid::now_v7(),
            "listing_id": Uuid::now_v7(),
            "guest_id": Uuid::now_v7(),
            "enquiry_id": null,
            "origin": "guest_request",
            "status": "quoted",
            "check_in": "2027-05-01",
            "check_out": "2027-05-04",
            "guests": 2,
            "requested_price": {
                "currency": "USD",
                "nights": 3,
                "nightly_rate": "400.00",
                "subtotal": "1200.00",
                "stay_discount": "0.00",
                "promo_discount": "0.00",
                "cleaning_fee": "0.00",
                "addons_subtotal": "0.00",
                "addons": [],
                "tax": "180.00",
                "platform_fee": "60.00",
                "damage_deposit": "0.00",
                "total": "1440.00"
            },
            "promo_applied": false,
            "quote": null,
            "expires_at": now,
            "first_response_at": now,
            "decline_reason": null,
            "decline_note": null,
            "booking_id": null,
            "requested_addons": requested,
            "created_at": now
        })))
        .mount(&api)
        .await;

    let api_client = TopcoatApiClient::new(
        AuthenticatedClient::with_token_provider(Arc::new(FixedIdToken)),
        api.uri(),
        api.uri(),
        api.uri(),
    );
    let quoted_req = api_client
        .quote_booking_request("jwt", req_id, &quote_req)
        .await?;
    assert_eq!(quoted_req.id, req_id);

    // 2. Verify booking detail dialog + POST /admin/bookings/{id}/change-requests/{req_id}/quote
    let booking_id = Uuid::now_v7();
    let listing_id = Uuid::now_v7();
    let change_id = Uuid::now_v7();
    let chef_id = Uuid::now_v7();
    let date = NaiveDate::from_ymd_opt(2027, 6, 1).ok_or("date")?;
    let date_to = NaiveDate::from_ymd_opt(2027, 6, 4).ok_or("date_to")?;
    let listing = sample_listing(host_id, listing_id, "Sea Breeze", now);

    let booking = BookingResponse {
        early_bird_percent: None,
        early_bird_discount: rust_decimal::Decimal::ZERO,
        id: booking_id,
        confirmation_code: "OP88888".into(),
        guest_id: Uuid::now_v7(),
        listing_id,
        status: "confirmed".into(),
        date_from: date,
        date_to,
        currency: "USD".into(),
        daily_rate: Decimal::new(30000, 2),
        number_of_persons: 2,
        total_days: 3,
        sub_total_price: Decimal::new(90000, 2),
        discount_value: None,
        tax_value: Some(Decimal::new(15000, 2)),
        total_price: Decimal::new(115000, 2),
        cancellation_policy: "Flexible".into(),
        metadata: BookingMetadataResponse::default(),
        review_eligibility: None,
        door_access_code: None,
        cleaning_fee: None,
        damage_deposit: None,
        platform_fee: None,
        tax_rate: Some(Decimal::new(15, 2)),
        exchange_rate: Some(Decimal::ONE),
        promo_code: None,
        promo_discount: Decimal::ZERO,
        addons_subtotal: Decimal::new(10000, 2),
        taxable_addons_subtotal: Decimal::new(10000, 2),
        addons: vec![BookingAddonSnapshot {
            id: Uuid::now_v7(),
            booking_id,
            listing_addon_id: Some(Uuid::now_v7()),
            catalogue_id: None,
            name: "Airport Pickup".into(),
            pricing_unit: AddonPricingUnit::PerTrip,
            unit_price_listing: Decimal::new(10000, 2),
            unit_price_payment: Decimal::new(10000, 2),
            quantity: 1,
            nights: 3,
            guests: 2,
            service_date: Some(date),
            guest_note: None,
            is_taxable: true,
            line_subtotal: Decimal::new(10000, 2),
            line_tax: Decimal::new(1500, 2),
            created_at: now,
        }],
        listing_location: None,
        created_at: now,
        updated_at: now,
    };
    let chef_addon = ListingAddonDto {
        id: chef_id,
        listing_id,
        catalogue_id: None,
        name: "Private Chef".into(),
        description: String::default(),
        pricing_unit: AddonPricingUnit::QuoteOnRequest,
        unit_price: None,
        is_taxable: true,
        min_quantity: 1,
        max_quantity: 4,
        date_mode: AddonDateMode::Optional,
        note_prompt: None,
        is_active: true,
        sort_order: 1,
        created_at: now,
        updated_at: now,
    };
    let change = ReservationChangeRequestResponse {
        id: change_id,
        booking_id,
        listing_id,
        initiated_by_id: booking.guest_id,
        initiated_by_role: ChangeInitiatorRole::Guest,
        status: ReservationChangeStatus::PendingHostQuote,
        previous_date_from: date,
        previous_date_to: date_to,
        proposed_date_from: date,
        proposed_date_to: date_to,
        previous_number_of_persons: 2,
        proposed_number_of_persons: 2,
        proposed_num_adults: 2,
        proposed_num_children: 0,
        proposed_num_infants: 0,
        proposed_num_pets: 0,
        currency: "USD".into(),
        previous_total_price: Decimal::new(115000, 2),
        proposed_total_price: Decimal::new(115000, 2),
        balance_due: Decimal::ZERO,
        previous_net_payout: Decimal::new(90000, 2),
        proposed_net_payout: Decimal::new(90000, 2),
        host_payout_delta: Decimal::ZERO,
        pricing_snapshot: ReservationChangePricingSnapshot {
            early_bird: None,
            early_bird_discount: rust_decimal::Decimal::ZERO,
            daily_rate: Decimal::new(30000, 2),
            total_days: 3,
            extra_guests: 0,
            extra_guest_fee_per_night: Decimal::ZERO,
            extra_guest_fee_total: Decimal::ZERO,
            sub_total_price: Decimal::new(90000, 2),
            discount_value: None,
            discounted_subtotal: Decimal::new(90000, 2),
            cleaning_fee: Decimal::ZERO,
            promo_stay_discount: Decimal::ZERO,
            promo_cleaning_discount: Decimal::ZERO,
            cleaning_net: Decimal::ZERO,
            promo_retained: false,
            promo_lost_reason: None,
            addons_subtotal: Decimal::new(10000, 2),
            taxable_addons_subtotal: Decimal::new(10000, 2),
            addons: Vec::new(),
            damage_deposit: Decimal::ZERO,
            platform_fee: Decimal::ZERO,
            tax_rate: Decimal::new(15, 2),
            tax_value: Some(Decimal::new(15000, 2)),
            fee_breakdown: Vec::new(),
            total_price: Decimal::new(115000, 2),
            host_gross_amount: Decimal::new(100000, 2),
            host_platform_fee_amount: Decimal::new(10000, 2),
            host_net_payout_amount: Decimal::new(90000, 2),
        },
        addons_delta: vec![ReservationChangeAddonDelta::Add {
            listing_addon_id: chef_id,
            quantity: 1,
            service_date: Some(date),
            guest_note: Some("Dinner for 2".into()),
            expected_unit_price: None,
            expected_is_taxable: None,
            quoted_unit_price: None,
            declined: false,
        }],
        requires_host_quote: true,
        quote_expires_at: None,
        settlement_status: ChangeSettlementStatus::NotRequired,
        gateway_reference: None,
        reason: None,
        responder_id: None,
        response_note: None,
        responded_at: None,
        expires_at_date: date,
        created_at: now,
        updated_at: now,
    };

    Mock::given(method("GET"))
        .and(path(format!("/api/v1/bookings/{booking_id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(booking))
        .mount(&api)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/listings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(vec![listing]))
        .mount(&api)
        .await;
    Mock::given(method("POST"))
        .and(path(format!(
            "/api/v1/bookings/{booking_id}/change-requests/{change_id}/quote"
        )))
        .and(body_partial_json(serde_json::json!({
            "addon_quotes": [{
                "listing_addon_id": chef_id,
                "unit_price": "320.00",
                "declined": false
            }],
            "response_note": "Chef confirmed"
        })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(ReservationChangeRequestResponse {
                status: ReservationChangeStatus::QuotedPendingGuest,
                ..change.clone()
            }),
        )
        .mount(&api)
        .await;

    let dialog = client
        .get(format!("{base}/admin/bookings/{booking_id}"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await?;
    assert_eq!(dialog.status(), StatusCode::OK);
    let dialog_html = dialog.text().await?;
    assert!(dialog_html.contains("Airport Pickup"), "{dialog_html}");
    assert!(
        dialog_html.contains("detail-addons-subtotal"),
        "{dialog_html}"
    );

    let mut change_rest = HashMap::new();
    change_rest.insert(format!("addon_price:{chef_id}"), "320.00".into());
    let change_payload = parse_change_quote_form(
        &ChangeQuoteForm {
            response_note: "Chef confirmed".into(),
            rest: change_rest,
        },
        &change.addons_delta,
        &[chef_addon],
    )?;
    let quoted_change = api_client
        .quote_change_request("jwt", booking_id, change_id, &change_payload)
        .await?;
    assert_eq!(
        quoted_change.status,
        ReservationChangeStatus::QuotedPendingGuest
    );

    Ok(())
}

#[tokio::test]
async fn payouts_page_and_csv_include_addons_subtotal() -> Result<(), Box<dyn std::error::Error>> {
    let now = Utc::now();
    let client = no_redirect_client()?;
    let api = MockServer::start().await;
    let base = serve(&api).await?;
    let host_id = Uuid::now_v7();
    let cookie = sign_in_as(&api, &base, &client, host_id, "host", now).await?;

    let entry = PayoutLedgerEntry {
        early_bird_discount_amount: rust_decimal::Decimal::ZERO,
        id: Uuid::now_v7(),
        booking_id: Uuid::now_v7(),
        booking_confirmation_code: Some("OP777".into()),
        listing_id: Uuid::now_v7(),
        listing_name: Some("Lagoon House".into()),
        host_id,
        host_name: Some("Host Owner".into()),
        check_in_date: None,
        check_out_date: None,
        currency: "USD".into(),
        gross_amount: Decimal::new(75000, 2),
        platform_fee_pct: Decimal::new(10, 2),
        platform_fee_amount: Decimal::new(7500, 2),
        tax_withheld_amount: Decimal::ZERO,
        exchange_rate: Decimal::ONE,
        net_payout_amount: Decimal::new(67500, 2),
        cleaning_fee_amount: Decimal::new(5000, 2),
        addons_subtotal: Decimal::new(18000, 2),
        promo_discount_amount: Decimal::ZERO,
        promo_code: None,
        status: PayoutStatus::Pending,
        gateway_reference: None,
        failure_reason: None,
        payout_date: None,
        created_at: now,
        updated_at: now,
    };
    Mock::given(method("GET"))
        .and(path("/api/v1/payouts/ledger"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(PayoutLedgerResponse {
                entries: vec![entry],
                total_count: 1,
                page: 1,
                per_page: 100,
            }),
        )
        .mount(&api)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/payouts/summary"))
        .respond_with(ResponseTemplate::new(200).set_body_json(PayoutSummary::default()))
        .mount(&api)
        .await;

    let page = client
        .get(format!("{base}/admin/payouts"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await?;
    assert_eq!(page.status(), StatusCode::OK);
    let html = page.text().await?;
    assert!(html.contains("Add-ons"), "{html}");

    let csv = client
        .get(format!("{base}/admin/payouts/export.csv"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await?;
    assert_eq!(csv.status(), StatusCode::OK);
    let csv_body = csv.text().await?;
    assert!(csv_body.contains("addons_subtotal"), "{csv_body}");

    Ok(())
}
