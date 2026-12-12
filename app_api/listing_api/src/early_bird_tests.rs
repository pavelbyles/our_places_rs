//! Early-bird rule management through `listing_api` (#146): lifecycle,
//! authorization, IDOR, the rule limit, every error code and refusal logs.

use crate::apis::configure_routes;
use crate::apis::tests::logs::capture_logs;
use crate::authz_tests::{bearer, listing_of, settings, test_db, user_with};
use actix_web::dev::{Service, ServiceResponse};
use actix_web::http::{Method, StatusCode};
use actix_web::{App, test, web};
use common::early_bird::{EarlyBirdRuleDto, EarlyBirdRuleStatus};
use rust_decimal_macros::dec;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

macro_rules! app {
    ($pool:expr) => {
        test::init_service(
            App::new()
                .app_data(crate::location_key::test_key_data())
                .app_data(web::Data::new($pool.clone()))
                .app_data(web::Data::new(settings()))
                .configure(configure_routes),
        )
        .await
    };
}

/// Sends `method uri` as `user` (anonymous when `None`) with an optional body.
async fn call<S>(
    app: &S,
    method: Method,
    uri: &str,
    body: Option<Value>,
    user: Option<Uuid>,
) -> ServiceResponse
where
    S: Service<actix_http::Request, Response = ServiceResponse, Error = actix_web::Error>,
{
    let mut req = test::TestRequest::default().method(method).uri(uri);
    if let Some(user) = user {
        req = req.insert_header(bearer(user));
    }
    let req = match body {
        Some(json) => req.set_json(json),
        None => req,
    };
    test::call_service(app, req.to_request()).await
}

fn rules_uri(listing: Uuid) -> String {
    format!("/api/v1/listings/{listing}/early-bird-rules")
}

fn rule_uri(listing: Uuid, rule: Uuid) -> String {
    format!("/api/v1/listings/{listing}/early-bird-rules/{rule}")
}

fn lead_time(percent: &str, lead_days: i32) -> Value {
    json!({ "kind": "lead_time", "lead_days": lead_days, "percent": percent })
}

fn deadline(percent: &str, window_start: &str, window_end: &str) -> Value {
    json!({
        "kind": "booking_deadline",
        "book_by": "2030-01-31",
        "window_start": window_start,
        "window_end": window_end,
        "percent": percent,
    })
}

/// The error code in a `{code, message}` body.
async fn code(resp: ServiceResponse) -> String {
    let body: Value = test::read_body_json(resp).await;
    body["code"].as_str().unwrap_or_default().to_string()
}

/// A rule written straight to the table, past validation (an expired one).
async fn raw_deadline_rule(pool: &PgPool, listing: Uuid, active: bool) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO listing_early_bird_rule
             (listing_id, kind, percent, book_by, window_start, window_end, is_active)
         VALUES ($1, 'booking_deadline', 10, '2020-01-01', '2020-02-01', '2020-02-28', $2)
         RETURNING id",
    )
    .bind(listing)
    .bind(active)
    .fetch_one(pool)
    .await
    .expect("rule")
}

#[actix_web::test]
async fn the_owner_creates_edits_pauses_resumes_and_deletes_a_rule() {
    let db = test_db();
    let pool = db.get_pool().await;
    let host = user_with(&pool, "ARRAY['host']").await;
    let listing = listing_of(&pool, host).await;
    let app = app!(pool);

    let resp = call(
        &app,
        Method::POST,
        &rules_uri(listing),
        Some(lead_time("10", 60)),
        Some(host),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created: EarlyBirdRuleDto = test::read_body_json(resp).await;
    assert_eq!(created.percent, dec!(10));
    assert_eq!(created.status, EarlyBirdRuleStatus::Active);

    let edit = json!({ "terms": lead_time("15", 90) });
    let resp = call(
        &app,
        Method::PATCH,
        &rule_uri(listing, created.id),
        Some(edit),
        Some(host),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let edited: EarlyBirdRuleDto = test::read_body_json(resp).await;
    assert_eq!(edited.percent, dec!(15));
    assert_eq!(
        edited.kind,
        common::early_bird::EarlyBirdKind::LeadTime { lead_days: 90 }
    );

    let pause = json!({ "is_active": false });
    let resp = call(
        &app,
        Method::PATCH,
        &rule_uri(listing, created.id),
        Some(pause),
        Some(host),
    )
    .await;
    let paused: EarlyBirdRuleDto = test::read_body_json(resp).await;
    assert_eq!(paused.status, EarlyBirdRuleStatus::Paused);

    let resume = json!({ "is_active": true });
    let resp = call(
        &app,
        Method::PATCH,
        &rule_uri(listing, created.id),
        Some(resume),
        Some(host),
    )
    .await;
    let resumed: EarlyBirdRuleDto = test::read_body_json(resp).await;
    assert_eq!(resumed.status, EarlyBirdRuleStatus::Active);

    let resp = call(&app, Method::GET, &rules_uri(listing), None, Some(host)).await;
    let listed: Vec<EarlyBirdRuleDto> = test::read_body_json(resp).await;
    assert_eq!(listed, vec![resumed]);

    let resp = call(
        &app,
        Method::DELETE,
        &rule_uri(listing, created.id),
        None,
        Some(host),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let resp = call(&app, Method::GET, &rules_uri(listing), None, Some(host)).await;
    let listed: Vec<EarlyBirdRuleDto> = test::read_body_json(resp).await;
    assert!(listed.is_empty());

    // A deleted rule is gone for edits and deletes too.
    let resp = call(
        &app,
        Method::PATCH,
        &rule_uri(listing, created.id),
        Some(json!({ "is_active": false })),
        Some(host),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let resp = call(
        &app,
        Method::DELETE,
        &rule_uri(listing, created.id),
        None,
        Some(host),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[actix_web::test]
async fn only_the_owner_and_admins_manage_rules() {
    let db = test_db();
    let pool = db.get_pool().await;
    let host = user_with(&pool, "ARRAY['host']").await;
    let other_host = user_with(&pool, "ARRAY['host']").await;
    let guest = user_with(&pool, "ARRAY['booker']").await;
    let admin = user_with(&pool, "ARRAY['admin']").await;
    let listing = listing_of(&pool, host).await;
    let app = app!(pool);

    let resp = call(
        &app,
        Method::POST,
        &rules_uri(listing),
        Some(lead_time("10", 30)),
        Some(admin),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "an admin manages any listing"
    );
    let rule: EarlyBirdRuleDto = test::read_body_json(resp).await;

    let resp = call(&app, Method::GET, &rules_uri(listing), None, None).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    for outsider in [other_host, guest] {
        let attempts = [
            (Method::GET, rules_uri(listing), None),
            (Method::POST, rules_uri(listing), Some(lead_time("10", 30))),
            (
                Method::PATCH,
                rule_uri(listing, rule.id),
                Some(json!({ "is_active": false })),
            ),
            (Method::DELETE, rule_uri(listing, rule.id), None),
        ];
        for (method, uri, body) in attempts {
            let resp = call(&app, method.clone(), &uri, body, Some(outsider)).await;
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method} {uri}");
        }
    }

    let resp = call(&app, Method::GET, &rules_uri(listing), None, Some(host)).await;
    let listed: Vec<EarlyBirdRuleDto> = test::read_body_json(resp).await;
    assert_eq!(listed.len(), 1, "nothing an outsider sent changed the rule");
    assert!(listed[0].is_active);
}

#[actix_web::test]
async fn a_rule_of_another_listing_is_not_found() {
    let db = test_db();
    let pool = db.get_pool().await;
    let host = user_with(&pool, "ARRAY['host']").await;
    let mine = listing_of(&pool, host).await;
    let theirs_owner = user_with(&pool, "ARRAY['host']").await;
    let theirs = listing_of(&pool, theirs_owner).await;
    let app = app!(pool);

    let resp = call(
        &app,
        Method::POST,
        &rules_uri(theirs),
        Some(lead_time("10", 30)),
        Some(theirs_owner),
    )
    .await;
    let their_rule: EarlyBirdRuleDto = test::read_body_json(resp).await;

    // The host manages `mine`, but the rule belongs to `theirs`.
    let resp = call(
        &app,
        Method::PATCH,
        &rule_uri(mine, their_rule.id),
        Some(json!({ "is_active": false })),
        Some(host),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let resp = call(
        &app,
        Method::DELETE,
        &rule_uri(mine, their_rule.id),
        None,
        Some(host),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    let resp = call(
        &app,
        Method::GET,
        &rules_uri(theirs),
        None,
        Some(theirs_owner),
    )
    .await;
    let listed: Vec<EarlyBirdRuleDto> = test::read_body_json(resp).await;
    assert_eq!(listed, vec![their_rule]);
}

#[actix_web::test]
async fn the_twenty_first_rule_is_refused() {
    let db = test_db();
    let pool = db.get_pool().await;
    let host = user_with(&pool, "ARRAY['host']").await;
    let listing = listing_of(&pool, host).await;
    let app = app!(pool);

    for days in 1..=20 {
        let resp = call(
            &app,
            Method::POST,
            &rules_uri(listing),
            Some(lead_time("5", days)),
            Some(host),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
    }
    let resp = call(
        &app,
        Method::POST,
        &rules_uri(listing),
        Some(lead_time("5", 21)),
        Some(host),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(code(resp).await, "EARLY_BIRD_RULE_LIMIT");
}

#[actix_web::test]
async fn every_validation_code_is_returned() {
    let db = test_db();
    let pool = db.get_pool().await;
    let host = user_with(&pool, "ARRAY['host']").await;
    let listing = listing_of(&pool, host).await;
    let app = app!(pool);

    let refused = [
        (lead_time("0", 30), "EARLY_BIRD_INVALID_PERCENT"),
        (lead_time("100", 30), "EARLY_BIRD_INVALID_PERCENT"),
        (lead_time("10.125", 30), "EARLY_BIRD_TOO_MANY_DECIMALS"),
        (lead_time("10", 0), "EARLY_BIRD_INVALID_LEAD_DAYS"),
        (lead_time("10", 1096), "EARLY_BIRD_INVALID_LEAD_DAYS"),
        (
            deadline("10", "2030-06-30", "2030-06-01"),
            "EARLY_BIRD_INVALID_WINDOW",
        ),
        (
            deadline("10", "2020-06-01", "2020-06-30"),
            "EARLY_BIRD_WINDOW_ENDED",
        ),
    ];
    for (body, expected) in refused {
        let resp = call(
            &app,
            Method::POST,
            &rules_uri(listing),
            Some(body.clone()),
            Some(host),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(code(resp).await, expected, "{body}");
    }

    // The kind can't change.
    let resp = call(
        &app,
        Method::POST,
        &rules_uri(listing),
        Some(lead_time("10", 30)),
        Some(host),
    )
    .await;
    let rule: EarlyBirdRuleDto = test::read_body_json(resp).await;
    let edit = json!({ "terms": deadline("10", "2030-06-01", "2030-06-30") });
    let resp = call(
        &app,
        Method::PATCH,
        &rule_uri(listing, rule.id),
        Some(edit),
        Some(host),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(code(resp).await, "EARLY_BIRD_KIND_IMMUTABLE");

    // An edit runs the same checks as a create.
    let edit = json!({ "terms": lead_time("150", 30) });
    let resp = call(
        &app,
        Method::PATCH,
        &rule_uri(listing, rule.id),
        Some(edit),
        Some(host),
    )
    .await;
    assert_eq!(code(resp).await, "EARLY_BIRD_INVALID_PERCENT");

    // An empty edit says what's missing.
    let resp = call(
        &app,
        Method::PATCH,
        &rule_uri(listing, rule.id),
        Some(json!({})),
        Some(host),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(code(resp).await, "VALIDATION_ERROR");
}

#[actix_web::test]
async fn an_expired_rule_is_listed_as_expired_and_cant_be_resumed() {
    let db = test_db();
    let pool = db.get_pool().await;
    let host = user_with(&pool, "ARRAY['host']").await;
    let listing = listing_of(&pool, host).await;
    let expired = raw_deadline_rule(&pool, listing, false).await;
    let app = app!(pool);

    let resp = call(&app, Method::GET, &rules_uri(listing), None, Some(host)).await;
    let listed: Vec<EarlyBirdRuleDto> = test::read_body_json(resp).await;
    assert_eq!(listed[0].status, EarlyBirdRuleStatus::Expired);
    assert!(!listed[0].is_active);

    let resume = json!({ "is_active": true });
    let resp = call(
        &app,
        Method::PATCH,
        &rule_uri(listing, expired),
        Some(resume),
        Some(host),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(code(resp).await, "EARLY_BIRD_WINDOW_ENDED");

    // Pausing or deleting it is still allowed.
    let resp = call(
        &app,
        Method::DELETE,
        &rule_uri(listing, expired),
        None,
        Some(host),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

#[actix_web::test]
async fn a_refusal_is_logged_with_the_listing_rule_and_user() {
    let db = test_db();
    let pool = db.get_pool().await;
    let host = user_with(&pool, "ARRAY['host']").await;
    let listing = listing_of(&pool, host).await;
    let app = app!(pool);
    let resp = call(
        &app,
        Method::POST,
        &rules_uri(listing),
        Some(lead_time("10", 30)),
        Some(host),
    )
    .await;
    let rule: EarlyBirdRuleDto = test::read_body_json(resp).await;

    let (logs, capture) = capture_logs();
    let edit = json!({ "terms": lead_time("0", 30) });
    let resp = call(
        &app,
        Method::PATCH,
        &rule_uri(listing, rule.id),
        Some(edit),
        Some(host),
    )
    .await;
    drop(capture);

    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let text = logs.text();
    let refusal = text
        .lines()
        .find(|l| l.contains("early-bird rule request refused"))
        .unwrap_or_else(|| panic!("no refusal log in:\n{text}"));
    assert!(refusal.contains("WARN"), "{refusal}");
    assert!(
        refusal.contains(&format!("listing_id={listing}")),
        "{refusal}"
    );
    assert!(
        refusal.contains(&format!("rule_id={}", rule.id)),
        "{refusal}"
    );
    assert!(refusal.contains(&format!("user_id={host}")), "{refusal}");
}

#[actix_web::test]
async fn early_bird_offers_show_offered_terms_only() {
    let db = test_db();
    let pool = db.get_pool().await;
    let host = user_with(&pool, "ARRAY['host']").await;
    let listing = listing_of(&pool, host).await;
    let app = app!(pool);

    let resp = call(
        &app,
        Method::POST,
        &rules_uri(listing),
        Some(lead_time("10", 60)),
        Some(host),
    )
    .await;
    let offered: EarlyBirdRuleDto = test::read_body_json(resp).await;
    let resp = call(
        &app,
        Method::POST,
        &rules_uri(listing),
        Some(lead_time("20", 90)),
        Some(host),
    )
    .await;
    let paused: EarlyBirdRuleDto = test::read_body_json(resp).await;
    call(
        &app,
        Method::PATCH,
        &rule_uri(listing, paused.id),
        Some(json!({ "is_active": false })),
        Some(host),
    )
    .await;
    let resp = call(
        &app,
        Method::POST,
        &rules_uri(listing),
        Some(lead_time("30", 120)),
        Some(host),
    )
    .await;
    let deleted: EarlyBirdRuleDto = test::read_body_json(resp).await;
    call(
        &app,
        Method::DELETE,
        &rule_uri(listing, deleted.id),
        None,
        Some(host),
    )
    .await;
    raw_deadline_rule(&pool, listing, true).await; // expired

    // Anonymous: the listing detail is public.
    let resp = call(
        &app,
        Method::GET,
        &format!("/api/v1/listings/{listing}"),
        None,
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = test::read_body_json(resp).await;
    let offers = body["early_bird_offers"].as_array().expect("offers");
    assert_eq!(
        offers,
        &vec![json!({ "kind": "lead_time", "lead_days": 60, "percent": "10" })],
        "only the offered rule, terms only: {body}"
    );
    let text = serde_json::to_string(offers).unwrap_or_default();
    for key in [
        "\"id\"",
        "rule_id",
        "created_at",
        "updated_at",
        "is_active",
        "status",
    ] {
        assert!(!text.contains(key), "{key} leaked: {text}");
    }
    assert!(!text.contains(&offered.id.to_string()));
}
