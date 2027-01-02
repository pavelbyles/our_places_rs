//! Enquiry and request-to-book API tests (#105).

use super::authz_tests::{booking_request, listing, settings, tax_settings, user};
use super::stay_pricing_pin_tests::test_db;
use actix_web::{App, test, web};
use db_core::models::UserRole;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use uuid::Uuid;

/// `Authorization` for `id`.
pub(super) fn bearer(id: Uuid) -> (&'static str, String) {
    (
        "Authorization",
        format!("Bearer {}", api_core::auth::generate_test_jwt(id)),
    )
}

/// Sets a listing's booking mode.
pub(super) async fn set_mode(pool: &PgPool, villa: Uuid, mode: &str) {
    sqlx::query("UPDATE listing SET booking_mode = $1::booking_mode WHERE id = $2")
        .bind(mode)
        .bind(villa)
        .execute(pool)
        .await
        .expect("set booking mode");
}

#[tokio::test]
async fn booking_mode_hold_an_instant_hold_on_a_request_only_listing_is_a_409() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let host = user(&pool, UserRole::Host).await;
    let guest = user(&pool, UserRole::Booker).await;
    let villa = listing(&pool, host).await;
    set_mode(&pool, villa, "request").await;
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(pool.clone()))
            .app_data(web::Data::new(settings()))
            .app_data(web::Data::new(tax_settings()))
            .configure(crate::apis::configure_routes),
    )
    .await;

    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/bookings")
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(booking_request(guest, villa))
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), 409);
    let body: serde_json::Value = test::read_body_json(resp).await;
    assert_eq!(body["code"], "BOOKING_MODE_NOT_ALLOWED");

    set_mode(&pool, villa, "both").await;
    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/bookings")
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(booking_request(guest, villa))
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), 201);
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

/// A request body for `[check_in, check_out)`.
pub(super) fn request_body(listing: Uuid, check_in: &str, check_out: &str) -> serde_json::Value {
    serde_json::json!({
        "listing_id": listing,
        "check_in": check_in,
        "check_out": check_out,
        "num_adults": 2,
        "currency": "USD",
        "agreed_cancellation_policy": "Flexible",
        "message": "We're celebrating an anniversary.",
    })
}

/// A request-only listing with its host.
pub(super) async fn request_listing(pool: &PgPool) -> (Uuid, Uuid) {
    let host = user(pool, UserRole::Host).await;
    let villa = listing(pool, host).await;
    set_mode(pool, villa, "request").await;
    (villa, host)
}

#[tokio::test]
async fn request_api_tests_submit_and_read_a_request() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let (villa, host) = request_listing(&pool).await;
    let guest = user(&pool, UserRole::Booker).await;
    let other_host = user(&pool, UserRole::Host).await;
    let stranger = user(&pool, UserRole::Booker).await;
    let admin = user(&pool, UserRole::Admin).await;
    let app = app!(pool);

    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/booking-requests")
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(request_body(villa, "2030-08-01", "2030-08-04"))
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), 201);
    let created: serde_json::Value = test::read_body_json(resp).await;
    assert_eq!(created["status"], "open");
    assert_eq!(created["guest_id"], guest.to_string());
    assert_eq!(created["requested_price"]["nights"], 3);
    assert!(
        created["requested_price"]["total"].is_string(),
        "amounts are strings"
    );
    assert_eq!(created["promo_applied"].as_bool(), Some(false));
    let id = created["id"].as_str().expect("id").to_string();

    // The dates are now held.
    let resp = test::call_service(
        &app,
        test::TestRequest::get()
            .uri(&format!(
                "/api/v1/bookings/listing/{villa}/unavailable-ranges?from=2030-07-01&to=2030-09-01"
            ))
            .insert_header(("Accept", "application/json"))
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), 200);
    let ranges: serde_json::Value = test::read_body_json(resp).await;
    assert!(
        ranges.to_string().contains("2030-08-01"),
        "request blocks the calendar: {ranges}"
    );

    // The guest, the host and an admin can read it; nobody else.
    for (who, status) in [
        (guest, 200),
        (host, 200),
        (admin, 200),
        (other_host, 403),
        (stranger, 403),
    ] {
        let resp = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(&format!("/api/v1/booking-requests/{id}"))
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(who))
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), status, "{who}");
        if status == 403 {
            let body: serde_json::Value = test::read_body_json(resp).await;
            assert_eq!(body["code"], "NOT_REQUEST_PARTY");
        }
    }

    // `/mine` lists only the caller's.
    for (who, count) in [(guest, 1), (stranger, 0)] {
        let resp = test::call_service(
            &app,
            test::TestRequest::get()
                .uri("/api/v1/booking-requests/mine")
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(who))
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let mine: serde_json::Value = test::read_body_json(resp).await;
        assert_eq!(mine["requests"].as_array().map(Vec::len), Some(count));
    }

    // A second live request on the listing is refused.
    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/booking-requests")
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(request_body(villa, "2030-09-01", "2030-09-04"))
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), 409);
    let body: serde_json::Value = test::read_body_json(resp).await;
    assert_eq!(body["code"], "REQUEST_ALREADY_LIVE");
}

#[tokio::test]
async fn request_api_tests_refusals_carry_their_codes() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let (villa, host) = request_listing(&pool).await;
    let guest = user(&pool, UserRole::Booker).await;
    let instant_host = user(&pool, UserRole::Host).await;
    let instant = listing(&pool, instant_host).await;
    let app = app!(pool);

    let post = |who: Uuid, body: serde_json::Value| {
        test::TestRequest::post()
            .uri("/api/v1/booking-requests")
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(who))
            .set_json(body)
            .to_request()
    };

    let tomorrow = (common::availability::jamaica_today(chrono::Utc::now())
        + chrono::Duration::days(1))
    .to_string();
    let today = common::availability::jamaica_today(chrono::Utc::now()).to_string();
    let after = (common::availability::jamaica_today(chrono::Utc::now())
        + chrono::Duration::days(4))
    .to_string();
    let soon = common::booking_request::response_window(
        chrono::Utc::now(),
        24,
        common::availability::jamaica_today(chrono::Utc::now()) + chrono::Duration::days(1),
    );

    let cases = [
        (
            host,
            request_body(villa, "2030-08-01", "2030-08-04"),
            403,
            "OWN_LISTING",
        ),
        (
            guest,
            request_body(instant, "2030-08-01", "2030-08-04"),
            409,
            "BOOKING_MODE_NOT_ALLOWED",
        ),
        (
            guest,
            request_body(villa, &today, &after),
            422,
            "REQUEST_WINDOW_TOO_SHORT",
        ),
    ];
    for (who, body, status, code) in cases {
        let resp = test::call_service(&app, post(who, body)).await;
        assert_eq!(resp.status(), status, "{code}");
        let body: serde_json::Value = test::read_body_json(resp).await;
        assert_eq!(body["code"], code);
    }

    // Check-in tomorrow works only while more than an hour is left before it.
    let resp = test::call_service(&app, post(guest, request_body(villa, &tomorrow, &after))).await;
    match soon {
        Ok(_) => assert_eq!(resp.status(), 201),
        Err(_) => assert_eq!(resp.status(), 422),
    }

    // Control characters in the message are refused before anything is stored.
    let mut bad = request_body(villa, "2030-10-01", "2030-10-04");
    bad["message"] = serde_json::json!("hi\u{0007}");
    let resp = test::call_service(&app, post(guest, bad)).await;
    assert_eq!(resp.status(), 400);
}

#[tokio::test]
async fn request_api_tests_message_and_promo_text_stay_out_of_logs() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let (villa, _) = request_listing(&pool).await;
    let guest = user(&pool, UserRole::Booker).await;
    let app = app!(pool);

    let (logs, guard) = super::promo_hold_tests::capture_logs();
    let mut body = request_body(villa, "2030-08-01", "2030-08-04");
    body["message"] = serde_json::json!("PRIVATE-MESSAGE-TEXT");
    body["promo_code"] = serde_json::json!("NOTAREALCODE");
    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/booking-requests")
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(body)
            .to_request(),
    )
    .await;
    drop(guard);
    assert_eq!(resp.status(), 422);
    let text = logs.text();
    assert!(text.contains("promo code refused"), "{text}");
    assert!(!text.contains("PRIVATE-MESSAGE-TEXT"), "{text}");
    assert!(!text.contains("NOTAREALCODE"), "{text}");
}

/// Submits a request as `guest` and returns its id.
pub(super) async fn submit<S, B>(app: &S, guest: Uuid, villa: Uuid, from: &str, to: &str) -> String
where
    S: actix_web::dev::Service<
            actix_http::Request,
            Response = actix_web::dev::ServiceResponse<B>,
            Error = actix_web::Error,
        >,
    B: actix_web::body::MessageBody,
{
    let resp = test::call_service(
        app,
        test::TestRequest::post()
            .uri("/api/v1/booking-requests")
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(request_body(villa, from, to))
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), 201);
    let created: serde_json::Value = test::read_body_json(resp).await;
    created["id"].as_str().expect("id").to_string()
}

/// POSTs an action on a request and returns the status and JSON body.
pub(super) async fn act<S, B>(
    app: &S,
    who: Uuid,
    id: &str,
    action: &str,
    body: serde_json::Value,
) -> (u16, serde_json::Value)
where
    S: actix_web::dev::Service<
            actix_http::Request,
            Response = actix_web::dev::ServiceResponse<B>,
            Error = actix_web::Error,
        >,
    B: actix_web::body::MessageBody,
{
    let resp = test::call_service(
        app,
        test::TestRequest::post()
            .uri(&format!("/api/v1/booking-requests/{id}/{action}"))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(who))
            .set_json(body)
            .to_request(),
    )
    .await;
    let status = resp.status().as_u16();
    let bytes = test::read_body(resp).await;
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

#[tokio::test]
async fn request_respond_api_roles_are_enforced() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let (villa, host) = request_listing(&pool).await;
    let guest = user(&pool, UserRole::Booker).await;
    let other_host = user(&pool, UserRole::Host).await;
    let admin = user(&pool, UserRole::Admin).await;
    let app = app!(pool);
    let decline = serde_json::json!({ "reason": "group_size", "note": "Max 8." });

    let id = submit(&app, guest, villa, "2030-08-01", "2030-08-04").await;
    // Another host can't touch it; the guest can't answer for the host.
    assert_eq!(
        act(&app, other_host, &id, "accept", serde_json::json!({}))
            .await
            .0,
        403
    );
    assert_eq!(
        act(&app, other_host, &id, "decline", decline.clone())
            .await
            .0,
        403
    );
    let (status, body) = act(&app, guest, &id, "accept", serde_json::json!({})).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (403, Some("NOT_REQUEST_PARTY"))
    );
    // A host can't withdraw the guest's request.
    assert_eq!(
        act(&app, host, &id, "withdraw", serde_json::json!({}))
            .await
            .0,
        403
    );

    let (status, body) = act(&app, host, &id, "accept", serde_json::json!({})).await;
    assert_eq!(status, 200);
    assert_eq!(body["status"], "accepted");
    let (status, body) = act(&app, host, &id, "accept", serde_json::json!({})).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (409, Some("REQUEST_NOT_OPEN"))
    );

    // An admin can decline (withdraw the offer) on any listing.
    let (status, body) = act(&app, admin, &id, "decline", decline.clone()).await;
    assert_eq!(status, 200);
    assert_eq!(body["decline_reason"], "group_size");
    assert_eq!(body["decline_note"], "Max 8.");

    // The guest withdraws their own new request.
    let id = submit(&app, guest, villa, "2030-09-01", "2030-09-04").await;
    let (status, body) = act(&app, guest, &id, "withdraw", serde_json::json!({})).await;
    assert_eq!((status, body["status"].as_str()), (200, Some("withdrawn")));

    // `other` needs a note.
    let id = submit(&app, guest, villa, "2030-10-01", "2030-10-04").await;
    let (status, body) = act(
        &app,
        host,
        &id,
        "decline",
        serde_json::json!({ "reason": "other" }),
    )
    .await;
    assert_eq!(
        (status, body["code"].as_str()),
        (400, Some("DECLINE_NOTE_REQUIRED"))
    );
}

#[tokio::test]
async fn request_respond_api_inactive_listings_refuse_accepts_but_not_declines() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let (villa, host) = request_listing(&pool).await;
    let guest = user(&pool, UserRole::Booker).await;
    let app = app!(pool);
    let id = submit(&app, guest, villa, "2030-08-01", "2030-08-04").await;
    sqlx::query("UPDATE listing SET is_active = FALSE WHERE id = $1")
        .bind(villa)
        .execute(&pool)
        .await
        .expect("deactivate");

    let (status, body) = act(&app, host, &id, "accept", serde_json::json!({})).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (409, Some("LISTING_UNAVAILABLE"))
    );
    let (status, _) = act(
        &app,
        host,
        &id,
        "decline",
        serde_json::json!({ "reason": "dates_unavailable" }),
    )
    .await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn request_checkout_api_an_accepted_offer_becomes_a_pending_booking() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let (villa, host) = request_listing(&pool).await;
    let guest = user(&pool, UserRole::Booker).await;
    let app = app!(pool);
    let id = submit(&app, guest, villa, "2030-08-01", "2030-08-04").await;

    // Not yet accepted: nothing to check out.
    let (status, body) = act(&app, guest, &id, "checkout", serde_json::json!({})).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (409, Some("REQUEST_NOT_OPEN"))
    );

    assert_eq!(
        act(&app, host, &id, "accept", serde_json::json!({}))
            .await
            .0,
        200
    );
    // Only the guest can check out.
    let (status, body) = act(&app, host, &id, "checkout", serde_json::json!({})).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (403, Some("NOT_REQUEST_PARTY"))
    );

    let (status, booking) = act(&app, guest, &id, "checkout", serde_json::json!({})).await;
    assert_eq!(status, 201, "{booking}");
    assert_eq!(booking["status"], "Pending");
    let booking_id: Uuid = booking["id"].as_str().expect("id").parse().expect("uuid");
    let held = db_core::booking::get_booking_by_id(&pool, booking_id)
        .await
        .expect("booking");
    assert_eq!(held.status, db_core::models::BookingStatus::Pending);
    assert_eq!(
        (held.date_from.to_string(), held.guest_id),
        ("2030-08-01".to_string(), guest)
    );

    // The resulting hold confirms through the usual status endpoint.
    let admin = user(&pool, UserRole::Admin).await;
    let resp = test::call_service(
        &app,
        test::TestRequest::patch()
            .uri(&format!("/api/v1/bookings/{booking_id}"))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(admin))
            .set_json(serde_json::json!({ "status": "confirmed" }))
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), 200);

    // A second checkout of the same offer is refused.
    let (status, body) = act(&app, guest, &id, "checkout", serde_json::json!({})).await;
    assert_eq!(
        (status, body["code"].as_str()),
        (409, Some("REQUEST_NOT_OPEN"))
    );
}

#[tokio::test]
async fn inbox_api_hosts_see_their_own_admins_all_and_guests_none() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let (villa, host) = request_listing(&pool).await;
    let (other_villa, other_host) = request_listing(&pool).await;
    let guest = user(&pool, UserRole::Booker).await;
    let admin = user(&pool, UserRole::Admin).await;
    let app = app!(pool);
    let mine = submit(&app, guest, villa, "2030-08-01", "2030-08-04").await;
    let theirs = submit(&app, guest, other_villa, "2030-08-01", "2030-08-04").await;
    sqlx::query(
        "INSERT INTO booking_message (id, conversation_id, request_id, sender_id, sender_role,
             sender_name, message_text)
         SELECT gen_random_uuid(), conversation_id, id, guest_id, 'guest', 'Guest', 'Any towels?'
         FROM booking_request WHERE id = $1::uuid",
    )
    .bind(&mine)
    .execute(&pool)
    .await
    .expect("guest message");

    let get = |who: Uuid, query: &str| {
        test::TestRequest::get()
            .uri(&format!("/api/v1/inbox{query}"))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(who))
            .to_request()
    };
    let resp = test::call_service(&app, get(host, "")).await;
    assert_eq!(resp.status(), 200);
    let inbox: serde_json::Value = test::read_body_json(resp).await;
    let ids: Vec<&str> = inbox["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter_map(|i| i["id"].as_str())
        .collect();
    assert_eq!(ids, [mine.as_str()]);
    assert_eq!(inbox["items"][0]["near_expiry"].as_bool(), Some(false));
    assert!(inbox["items"][0]["time_left_secs"].as_i64().is_some());
    assert_eq!(inbox["host_metrics"].as_array().map(Vec::len), Some(1));
    assert_eq!(inbox["host_metrics"][0]["host_id"], host.to_string());
    let threads = inbox["unread_threads"].as_array().expect("unread threads");
    let thread = threads
        .iter()
        .find(|t| t["latest_text"] == "Any towels?")
        .expect("the guest's unread message is listed");
    assert_eq!(thread["subject"]["kind"], "request");
    assert_eq!(thread["subject"]["id"], mine.as_str());
    assert_eq!(thread["check_in"], "2030-08-01");
    assert!(
        thread["listing_name"]
            .as_str()
            .is_some_and(|n| !n.is_empty())
    );

    let resp = test::call_service(&app, get(admin, "")).await;
    let all: serde_json::Value = test::read_body_json(resp).await;
    let all_ids: Vec<&str> = all["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter_map(|i| i["id"].as_str())
        .collect();
    assert!(all_ids.contains(&mine.as_str()) && all_ids.contains(&theirs.as_str()));
    assert!(
        all["host_metrics"]
            .as_array()
            .expect("metrics")
            .iter()
            .any(|m| m["host_id"] == other_host.to_string())
    );

    assert_eq!(test::call_service(&app, get(guest, "")).await.status(), 403);
    assert_eq!(
        test::call_service(&app, get(host, "?kind=booking"))
            .await
            .status(),
        400
    );
}

#[tokio::test]
async fn openapi_includes_requests() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let app = app!(pool);
    let resp = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/api-docs/openapi.json")
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), 200);
    let doc: serde_json::Value = test::read_body_json(resp).await;
    for (path, method) in [
        ("/api/v1/enquiries", "post"),
        ("/api/v1/enquiries/{id}", "get"),
        ("/api/v1/enquiries/{id}/close", "post"),
        ("/api/v1/enquiries/{id}/quote", "post"),
        ("/api/v1/booking-requests", "post"),
        ("/api/v1/booking-requests/mine", "get"),
        ("/api/v1/booking-requests/{id}", "get"),
        ("/api/v1/booking-requests/{id}/accept", "post"),
        ("/api/v1/booking-requests/{id}/decline", "post"),
        ("/api/v1/booking-requests/{id}/withdraw", "post"),
        ("/api/v1/booking-requests/{id}/checkout", "post"),
        ("/api/v1/booking-requests/{id}/quote-preview", "post"),
        ("/api/v1/booking-requests/{id}/quote", "post"),
        ("/api/v1/conversations/{id}/messages", "get"),
        ("/api/v1/conversations/{id}/messages", "post"),
        ("/api/v1/conversations/{id}/messages/read", "patch"),
        ("/api/v1/conversations/unread-count", "get"),
        ("/api/v1/inbox", "get"),
    ] {
        assert!(doc["paths"][path][method].is_object(), "{method} {path}");
    }
}

#[tokio::test]
async fn request_api_addon_instant_bypass_and_validation() {
    use common::addon::{AddonDateMode, AddonPricingUnit, CreateListingAddonRequest};
    use db_core::addon::create_listing_addon;
    use rust_decimal_macros::dec;

    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let host = user(&pool, UserRole::Host).await;
    let guest = user(&pool, UserRole::Booker).await;
    let instant_villa = listing(&pool, host).await;
    let other_villa = listing(&pool, host).await;
    set_mode(&pool, instant_villa, "instant").await;

    let fixed = create_listing_addon(
        &pool,
        instant_villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Airport Transfer".to_string(),
            description: String::default(),
            pricing_unit: AddonPricingUnit::PerTrip,
            unit_price: Some(dec!(80.00)),
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 3,
            date_mode: AddonDateMode::Optional,
            note_prompt: None,
            sort_order: 1,
        },
    )
    .await
    .expect("fixed addon");

    let chef = create_listing_addon(
        &pool,
        instant_villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Private Chef".to_string(),
            description: String::default(),
            pricing_unit: AddonPricingUnit::QuoteOnRequest,
            unit_price: None,
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 2,
            date_mode: AddonDateMode::Required,
            note_prompt: Some("Menu".to_string()),
            sort_order: 2,
        },
    )
    .await
    .expect("chef addon");

    let inactive_quote = create_listing_addon(
        &pool,
        instant_villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Inactive Tour".to_string(),
            description: String::default(),
            pricing_unit: AddonPricingUnit::QuoteOnRequest,
            unit_price: None,
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 1,
            date_mode: AddonDateMode::None,
            note_prompt: None,
            sort_order: 3,
        },
    )
    .await
    .expect("inactive addon");
    sqlx::query("UPDATE listing_addon SET is_active = FALSE WHERE id = $1")
        .bind(inactive_quote.id)
        .execute(&pool)
        .await
        .expect("deactivate");

    let foreign_quote = create_listing_addon(
        &pool,
        other_villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Foreign Chef".to_string(),
            description: String::default(),
            pricing_unit: AddonPricingUnit::QuoteOnRequest,
            unit_price: None,
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 1,
            date_mode: AddonDateMode::None,
            note_prompt: None,
            sort_order: 1,
        },
    )
    .await
    .expect("foreign addon");

    let app = app!(pool);
    let post_req = |addons: serde_json::Value| {
        let mut body = request_body(instant_villa, "2030-08-01", "2030-08-04");
        body["addons"] = addons;
        test::call_service(
            &app,
            test::TestRequest::post()
                .uri("/api/v1/booking-requests")
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(guest))
                .set_json(body)
                .to_request(),
        )
    };

    // 1. No QuoteOnRequest add-on -> 409 BOOKING_MODE_NOT_ALLOWED (empty or fixed-only).
    for addons in [
        serde_json::json!([]),
        serde_json::json!([{ "listing_addon_id": fixed.id, "quantity": 1 }]),
    ] {
        let resp = post_req(addons).await;
        assert_eq!(resp.status(), 409);
        let err: serde_json::Value = test::read_body_json(resp).await;
        assert_eq!(err["code"], "BOOKING_MODE_NOT_ALLOWED");
    }

    // 2. Inactive or cross-listing QuoteOnRequest add-on -> 400 ADDON_UNAVAILABLE.
    for bad_id in [inactive_quote.id, foreign_quote.id] {
        let resp = post_req(serde_json::json!([{
            "listing_addon_id": bad_id,
            "quantity": 1
        }]))
        .await;
        assert_eq!(resp.status(), 400);
        let err: serde_json::Value = test::read_body_json(resp).await;
        assert_eq!(err["code"], "ADDON_UNAVAILABLE");
    }

    // 3. Duplicate, drift, and out-of-bounds validations.
    let dup = post_req(serde_json::json!([
        { "listing_addon_id": chef.id, "quantity": 1, "service_date": "2030-08-02" },
        { "listing_addon_id": chef.id, "quantity": 1, "service_date": "2030-08-02" }
    ]))
    .await;
    assert_eq!(dup.status(), 400);
    let dup_body: serde_json::Value = test::read_body_json(dup).await;
    assert_eq!(dup_body["code"], "DUPLICATE_ADDON");

    let drift = post_req(serde_json::json!([
        {
            "listing_addon_id": fixed.id,
            "quantity": 1,
            "expected_unit_price": "99.00",
            "expected_is_taxable": true
        },
        { "listing_addon_id": chef.id, "quantity": 1, "service_date": "2030-08-02" }
    ]))
    .await;
    assert_eq!(drift.status(), 409);
    let drift_body: serde_json::Value = test::read_body_json(drift).await;
    assert_eq!(drift_body["code"], "ADDON_CHANGED");

    let bad_date = post_req(serde_json::json!([
        { "listing_addon_id": chef.id, "quantity": 1, "service_date": "2030-08-05" }
    ]))
    .await;
    assert_eq!(bad_date.status(), 400);
    let bad_date_body: serde_json::Value = test::read_body_json(bad_date).await;
    assert_eq!(bad_date_body["code"], "INVALID_ADDON_SERVICE_DATE");

    // 4. Valid active QuoteOnRequest + fixed-price add-on succeeds on BookingMode::Instant,
    //    and guest_note stays out of logs.
    let (logs, guard) = super::promo_hold_tests::capture_logs();
    let resp = post_req(serde_json::json!([
        {
            "listing_addon_id": fixed.id,
            "quantity": 2,
            "service_date": "2030-08-01",
            "expected_unit_price": "80.00",
            "expected_is_taxable": true
        },
        {
            "listing_addon_id": chef.id,
            "quantity": 1,
            "service_date": "2030-08-02",
            "guest_note": "SECRET-DIETARY-NOTE"
        }
    ]))
    .await;
    drop(guard);
    assert_eq!(resp.status(), 201);
    assert!(!logs.text().contains("SECRET-DIETARY-NOTE"));

    let created: serde_json::Value = test::read_body_json(resp).await;
    assert_eq!(
        created["requested_addons"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(
        created["requested_addons"][1]["unit_price_listing"],
        serde_json::Value::Null
    );
    assert_eq!(created["requested_price"]["addons_subtotal"], "160.00");
    assert_eq!(
        created["requested_price"]["addons"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    // Stay = 3*200 = 600; platform_fee = 5% of 600 = 30.00 (excludes add-ons).
    assert_eq!(created["requested_price"]["subtotal"], "600.00");
    assert_eq!(created["requested_price"]["platform_fee"], "30.00");
    // Tax = 15% of (600 + 160) = 114.00. Total = 600 + 160 + 114 + 30 = 904.00.
    assert_eq!(created["requested_price"]["tax"], "114.00");
    assert_eq!(created["requested_price"]["total"], "904.00");

    // GET /{id} and GET /mine both return requested_addons.
    let req_id = created["id"].as_str().expect("id");
    let get_one = test::call_service(
        &app,
        test::TestRequest::get()
            .uri(&format!("/api/v1/booking-requests/{req_id}"))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .to_request(),
    )
    .await;
    assert_eq!(get_one.status(), 200);
    let one_body: serde_json::Value = test::read_body_json(get_one).await;
    assert_eq!(
        one_body["requested_addons"].as_array().map(Vec::len),
        Some(2)
    );

    let get_mine = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/api/v1/booking-requests/mine")
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .to_request(),
    )
    .await;
    assert_eq!(get_mine.status(), 200);
    let mine_body: serde_json::Value = test::read_body_json(get_mine).await;
    assert_eq!(
        mine_body["requests"][0]["requested_addons"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );
}

#[tokio::test]
async fn request_api_host_per_line_quoting_partial_decline_and_conversion() {
    use common::addon::{AddonDateMode, AddonPricingUnit, CreateListingAddonRequest};
    use db_core::addon::{create_listing_addon, get_booking_addons};
    use db_core::booking::get_booking_history;
    use rust_decimal_macros::dec;

    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let host = user(&pool, UserRole::Host).await;
    let guest = user(&pool, UserRole::Booker).await;
    let admin = user(&pool, UserRole::Admin).await;
    let villa = listing(&pool, host).await;
    set_mode(&pool, villa, "instant").await;

    sqlx::query(
        "INSERT INTO currency_exchange_rates (base_currency, target_currency, rate, effective_at)
         VALUES ('USD', 'EUR', 0.90, NOW() - INTERVAL '1 hour')",
    )
    .execute(&pool)
    .await
    .expect("seed EUR rate");

    let transfer = create_listing_addon(
        &pool,
        villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Airport Transfer".to_string(),
            description: String::default(),
            pricing_unit: AddonPricingUnit::PerTrip,
            unit_price: Some(dec!(50.00)),
            is_taxable: false,
            min_quantity: 1,
            max_quantity: 2,
            date_mode: AddonDateMode::None,
            note_prompt: None,
            sort_order: 1,
        },
    )
    .await
    .expect("transfer");

    let chef = create_listing_addon(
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
            max_quantity: 3,
            date_mode: AddonDateMode::Optional,
            note_prompt: None,
            sort_order: 2,
        },
    )
    .await
    .expect("chef");

    let yacht = create_listing_addon(
        &pool,
        villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Yacht Charter".to_string(),
            description: String::default(),
            pricing_unit: AddonPricingUnit::QuoteOnRequest,
            unit_price: None,
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 1,
            date_mode: AddonDateMode::None,
            note_prompt: None,
            sort_order: 3,
        },
    )
    .await
    .expect("yacht");

    let app = app!(pool);
    let mut body = request_body(villa, "2030-08-01", "2030-08-04");
    body["currency"] = serde_json::json!("EUR");
    body["addons"] = serde_json::json!([
        { "listing_addon_id": transfer.id, "quantity": 1 },
        {
            "listing_addon_id": chef.id,
            "quantity": 2,
            "service_date": "2030-08-02",
            "guest_note": "No shellfish"
        },
        { "listing_addon_id": yacht.id, "quantity": 1 }
    ]);

    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/booking-requests")
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(guest))
            .set_json(body)
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), 201);
    let created: serde_json::Value = test::read_body_json(resp).await;
    let id = created["id"].as_str().expect("id").to_string();

    // Guest receives 403 on quote and quote-preview.
    let valid_quote_payload = serde_json::json!({
        "stay_price": "1000.00",
        "terms": "Chef confirmed; yacht unavailable.",
        "addon_quotes": [
            { "listing_addon_id": chef.id, "unit_price": "200.00" },
            { "listing_addon_id": yacht.id, "declined": true }
        ]
    });
    assert_eq!(
        act(&app, guest, &id, "quote", valid_quote_payload.clone())
            .await
            .0,
        403
    );
    assert_eq!(
        act(
            &app,
            guest,
            &id,
            "quote-preview",
            valid_quote_payload.clone()
        )
        .await
        .0,
        403
    );

    // Negative unit_price is rejected with 400.
    let (neg_status, neg_body) = act(
        &app,
        host,
        &id,
        "quote",
        serde_json::json!({
            "stay_price": "1000.00",
            "terms": "Invalid",
            "addon_quotes": [
                { "listing_addon_id": chef.id, "unit_price": "-10.00" }
            ]
        }),
    )
    .await;
    assert_eq!(neg_status, 400);
    assert_eq!(neg_body["code"], "INVALID_ADDON_PRICE");

    // Host previews and sends quote: stay 1000 USD -> 900 EUR; Transfer 50*1*0.9 = 45.00 EUR (non-taxable);
    // Chef 200*2*0.9 = 360.00 EUR (taxable); Yacht declined.
    // Tax = 15% of (900 + 360) = 189.00; platform_fee = 5% of 900 = 45.00; total = 900 + 405 + 189 + 45 = 1539.00.
    let (prev_status, preview) = act(
        &app,
        host,
        &id,
        "quote-preview",
        valid_quote_payload.clone(),
    )
    .await;
    assert_eq!(prev_status, 200, "{preview}");
    assert_eq!(preview["addons_subtotal"], "405.00");
    assert_eq!(preview["tax"], "189.00");
    assert_eq!(preview["platform_fee"], "45.00");
    assert_eq!(preview["total"], "1539.00");

    let (quote_status, quoted) = act(&app, host, &id, "quote", valid_quote_payload).await;
    assert_eq!(quote_status, 201, "{quoted}");
    assert_eq!(quoted["quote"]["price"], preview);
    assert_eq!(quoted["requested_addons"].as_array().map(Vec::len), Some(3));
    assert_eq!(
        quoted["requested_addons"][0]["declined"].as_bool(),
        Some(false)
    );
    assert_eq!(
        quoted["requested_addons"][1]["unit_price_listing"],
        "200.00"
    );
    assert_eq!(
        quoted["requested_addons"][1]["declined"].as_bool(),
        Some(false)
    );
    assert_eq!(
        quoted["requested_addons"][2]["declined"].as_bool(),
        Some(true)
    );

    // Admin can also re-quote (e.g. complimentary $0.00 chef, omitting yacht to decline it).
    let (admin_status, admin_quoted) = act(
        &app,
        admin,
        &id,
        "quote",
        serde_json::json!({
            "stay_price": "1000.00",
            "terms": "Complimentary chef included!",
            "addon_quotes": [
                { "listing_addon_id": chef.id, "unit_price": "0.00" }
            ]
        }),
    )
    .await;
    assert_eq!(admin_status, 201, "{admin_quoted}");
    assert_eq!(admin_quoted["quote"]["price"]["addons_subtotal"], "45.00");
    assert_eq!(
        admin_quoted["requested_addons"][1]["unit_price_listing"],
        "0.00"
    );
    assert_eq!(
        admin_quoted["requested_addons"][2]["declined"].as_bool(),
        Some(true)
    );

    // Host sends final quote with chef 200.00, omitting yacht.
    let (final_status, final_quoted) = act(
        &app,
        host,
        &id,
        "quote",
        serde_json::json!({
            "stay_price": "1000.00",
            "terms": "Final quote",
            "addon_quotes": [
                { "listing_addon_id": chef.id, "unit_price": "200.00" }
            ]
        }),
    )
    .await;
    assert_eq!(final_status, 201, "{final_quoted}");
    let quote_id = final_quoted["quote"]["id"]
        .as_str()
        .expect("quote id")
        .to_string();

    // Guest converts quoted request to booking hold -> booking_addon & booking_history.addons_snapshot populated.
    let (chk_status, booking) = act(
        &app,
        guest,
        &id,
        "checkout",
        serde_json::json!({ "quote_id": quote_id }),
    )
    .await;
    assert_eq!(chk_status, 201, "{booking}");
    assert_eq!(booking["addons_subtotal"], "405.00");
    assert_eq!(booking["total_price"], "1539.00");
    assert_eq!(booking["addons"].as_array().map(Vec::len), Some(2));

    let booking_id: Uuid = booking["id"].as_str().expect("id").parse().expect("uuid");
    let rows = get_booking_addons(&pool, booking_id)
        .await
        .expect("booking_addon");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].listing_addon_id, Some(transfer.id));
    assert_eq!(rows[0].unit_price_listing, dec!(50.00));
    assert_eq!(rows[0].unit_price_payment, dec!(45.00));
    assert_eq!(rows[0].line_subtotal, dec!(45.00));
    assert_eq!(rows[0].line_tax, dec!(0.00));

    assert_eq!(rows[1].listing_addon_id, Some(chef.id));
    assert_eq!(rows[1].unit_price_listing, dec!(200.00));
    assert_eq!(rows[1].unit_price_payment, dec!(180.00));
    assert_eq!(rows[1].line_subtotal, dec!(360.00));
    assert_eq!(rows[1].line_tax, dec!(54.00));
    assert_eq!(
        rows[1].service_date.map(|d| d.to_string()),
        Some("2030-08-02".to_string())
    );
    assert_eq!(rows[1].guest_note.as_deref(), Some("No shellfish"));

    let history = get_booking_history(&pool, booking_id)
        .await
        .expect("history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].addons_subtotal, dec!(405.00));
    assert_eq!(history[0].addons_snapshot.0.len(), 2);
}

async fn lead_time_rule(pool: &PgPool, villa: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO listing_early_bird_rule (listing_id, kind, percent, lead_days)
         VALUES ($1, 'lead_time', 10, 30) RETURNING id",
    )
    .bind(villa)
    .fetch_one(pool)
    .await
    .expect("rule")
}

async fn held(pool: &PgPool, booking: &serde_json::Value) -> db_core::models::Booking {
    let id: Uuid = booking["id"].as_str().expect("id").parse().expect("uuid");
    db_core::booking::get_booking_by_id(pool, id)
        .await
        .expect("booking")
}

#[tokio::test]
async fn request_api_early_bird_matched_at_submission_survives_the_rule_being_deleted() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let (villa, host) = request_listing(&pool).await;
    let rule = lead_time_rule(&pool, villa).await;
    let guest = user(&pool, UserRole::Booker).await;
    let app = app!(pool);
    let id = submit(&app, guest, villa, "2030-08-01", "2030-08-04").await;

    sqlx::query("UPDATE listing_early_bird_rule SET deleted_at = NOW() WHERE id = $1")
        .bind(rule)
        .execute(&pool)
        .await
        .expect("delete rule");
    assert_eq!(
        act(&app, host, &id, "accept", serde_json::json!({}))
            .await
            .0,
        200
    );
    let (status, booking) = act(&app, guest, &id, "checkout", serde_json::json!({})).await;
    assert_eq!(status, 201, "{booking}");

    let held = held(&pool, &booking).await;
    assert_eq!(held.early_bird_rule_id, Some(rule));
    assert_eq!(held.early_bird_discount, dec!(60.00));
    // 540 + 81 tax + 27 platform fee.
    assert_eq!(held.total_price, dec!(648.00));
}

#[tokio::test]
async fn request_api_a_host_custom_quote_has_no_early_bird() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let (villa, host) = request_listing(&pool).await;
    lead_time_rule(&pool, villa).await;
    let guest = user(&pool, UserRole::Booker).await;
    let app = app!(pool);
    let id = submit(&app, guest, villa, "2030-08-01", "2030-08-04").await;

    let (status, quoted) = act(
        &app,
        host,
        &id,
        "quote",
        serde_json::json!({ "stay_price": "500.00", "terms": "Flat rate" }),
    )
    .await;
    assert_eq!(status, 201, "{quoted}");
    let quote_id = quoted["quote"]["id"]
        .as_str()
        .expect("quote id")
        .to_string();
    let (status, booking) = act(
        &app,
        guest,
        &id,
        "checkout",
        serde_json::json!({ "quote_id": quote_id }),
    )
    .await;
    assert_eq!(status, 201, "{booking}");

    let held = held(&pool, &booking).await;
    assert_eq!(held.early_bird_rule_id, None);
    assert_eq!(held.early_bird_discount, dec!(0));
    // 500 + 75 tax + 25 platform fee.
    assert_eq!(held.total_price, dec!(600.00));
}
