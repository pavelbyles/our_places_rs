//! Admin pricing-page early-bird rules (#146, spec D3): listing, adding,
//! editing, pausing and removing, row-level errors, and host isolation.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use common::http_client::{AuthenticatedClient, TokenProvider};
use common::models::{ListingDetails, ListingResponse, SessionResponse, UserResponse};
use reqwest::StatusCode;
use tokio::net::TcpListener;
use topcoat::cookie::CookieLayer;
use topcoat::router::{Router, layout};
use topcoat::session::{SessionTokenStore, cookie::CookieTokenStore};
use topcoat::view::{Child, View, view};
use uuid::Uuid;
use web_client::{TopcoatApiClient, jwt::ServiceJwt};
use web_ui_admin::pages::early_bird::{
    add_early_bird_rule, early_bird_section, edit_early_bird_rule, remove_early_bird_rule,
    toggle_early_bird_rule, update_early_bird_rule,
};
use web_ui_admin::pages::pricing::pricing_page;
use wiremock::matchers::{body_json, body_partial_json, method, path};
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
    let service_jwt = ServiceJwt::from_secret("test-jwt-secret-for-early-bird-ui")?;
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
        .page(pricing_page)
        .page(early_bird_section)
        .page(edit_early_bird_rule)
        .page(add_early_bird_rule)
        .page(update_early_bird_rule)
        .page(toggle_early_bird_rule)
        .page(remove_early_bird_rule)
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

/// Mounts the listing (owned by `owner`) and its price overrides.
async fn mount_listing(api: &MockServer, owner: Uuid, listing_id: Uuid, now: DateTime<Utc>) {
    let details = ListingDetails {
        listing: sample_listing(owner, listing_id, "Sea Grape", now),
        images: Vec::new(),
        host_name: None,
        rating_summary: None,
        addons: Vec::new(),
        early_bird_offers: Vec::new(),
    };
    Mock::given(method("GET"))
        .and(path(format!("/api/v1/listings/{listing_id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(details))
        .mount(api)
        .await;
}

fn rule_json(id: Uuid, status: &str, now: DateTime<Utc>) -> serde_json::Value {
    let active = status == "active";
    match status {
        "expired" => serde_json::json!({
            "id": id, "kind": "booking_deadline", "book_by": "2026-01-31",
            "window_start": "2026-06-01", "window_end": "2026-06-30", "percent": "15",
            "is_active": false, "status": status, "created_at": now, "updated_at": now
        }),
        _ => serde_json::json!({
            "id": id, "kind": "lead_time", "lead_days": 90, "percent": "12.5",
            "is_active": active, "status": status, "created_at": now, "updated_at": now
        }),
    }
}

async fn mount_rules(api: &MockServer, listing_id: Uuid, rules: serde_json::Value) {
    Mock::given(method("GET"))
        .and(path(format!(
            "/api/v1/listings/{listing_id}/early-bird-rules"
        )))
        .respond_with(ResponseTemplate::new(200).set_body_json(rules))
        .mount(api)
        .await;
}

struct Signed {
    api: MockServer,
    base: String,
    cookie: String,
    client: reqwest::Client,
    listing_id: Uuid,
    now: DateTime<Utc>,
}

/// A host signed in, managing their own listing.
async fn host_with_listing() -> Result<Signed, Box<dyn std::error::Error>> {
    let now = Utc::now();
    let client = no_redirect_client()?;
    let api = MockServer::start().await;
    let base = serve(&api).await?;
    let host = Uuid::now_v7();
    let cookie = sign_in_as(&api, &base, &client, host, "host", now).await?;
    let listing_id = Uuid::now_v7();
    mount_listing(&api, host, listing_id, now).await;
    Mock::given(method("GET"))
        .and(path(format!(
            "/api/v1/listings/{listing_id}/price-overrides"
        )))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(&api)
        .await;
    Ok(Signed {
        api,
        base,
        cookie,
        client,
        listing_id,
        now,
    })
}

impl Signed {
    async fn get(&self, url: &str) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
        let res = self
            .client
            .get(format!("{}{url}", self.base))
            .header(reqwest::header::COOKIE, &self.cookie)
            .send()
            .await?;
        Ok((res.status(), res.text().await?))
    }

    async fn post(
        &self,
        url: &str,
        form: &[(&str, &str)],
    ) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
        let res = self
            .client
            .post(format!("{}{url}", self.base))
            .header(reqwest::header::COOKIE, &self.cookie)
            .form(form)
            .send()
            .await?;
        Ok((res.status(), res.text().await?))
    }
}

#[tokio::test]
async fn early_bird_rules_show_on_the_pricing_page_with_status_and_count()
-> Result<(), Box<dyn std::error::Error>> {
    let s = host_with_listing().await?;
    let (active, paused, expired) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    mount_rules(
        &s.api,
        s.listing_id,
        serde_json::json!([
            rule_json(active, "active", s.now),
            rule_json(paused, "paused", s.now),
            rule_json(expired, "expired", s.now),
        ]),
    )
    .await;
    let (status, html) = s
        .get(&format!("/admin/listings/{}/pricing", s.listing_id))
        .await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(
        html.contains(r#"id="early-bird-rules-container""#),
        "{html}"
    );
    assert!(html.contains("3/20"), "{html}");
    assert!(html.contains("Book 90+ days ahead"), "{html}");
    assert!(html.contains("12.5%"), "{html}");
    assert!(html.contains("Book by Jan 31, 2026"), "{html}");
    for label in ["Active", "Paused", "Expired", "Pause", "Resume"] {
        assert!(html.contains(&format!(">{label}<")), "{label}: {html}");
    }
    // An expired rule can't be resumed: only two toggle forms.
    assert_eq!(html.matches("/toggle\"").count() / 2, 2, "{html}");
    Ok(())
}

#[tokio::test]
async fn early_bird_rules_are_404_on_another_hosts_listing()
-> Result<(), Box<dyn std::error::Error>> {
    let s = host_with_listing().await?;
    let other = Uuid::now_v7();
    mount_listing(&s.api, Uuid::now_v7(), other, s.now).await;
    let (status, _) = s
        .get(&format!("/admin/listings/{other}/early-bird"))
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = s
        .post(
            &format!("/admin/listings/{other}/early-bird/add"),
            &[
                ("kind", "lead_time"),
                ("percent", "10"),
                ("lead_days", "30"),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Changes are POST-only.
    let own = s.listing_id;
    let rule = Uuid::now_v7();
    for change in [
        format!("/admin/listings/{own}/early-bird/add"),
        format!("/admin/listings/{own}/early-bird/{rule}/update"),
        format!("/admin/listings/{own}/early-bird/{rule}/toggle"),
        format!("/admin/listings/{own}/early-bird/{rule}/remove"),
    ] {
        let (status, _) = s.get(&change).await?;
        assert!(
            matches!(
                status,
                StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
            ),
            "GET {change}: {status}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn early_bird_rules_add_sends_the_rule_and_shows_refusals()
-> Result<(), Box<dyn std::error::Error>> {
    let s = host_with_listing().await?;
    let id = Uuid::now_v7();
    mount_rules(
        &s.api,
        s.listing_id,
        serde_json::json!([rule_json(id, "active", s.now)]),
    )
    .await;
    let rules = format!("/api/v1/listings/{}/early-bird-rules", s.listing_id);
    Mock::given(method("POST"))
        .and(path(rules.clone()))
        .and(body_json(
            serde_json::json!({ "kind": "lead_time", "lead_days": 90, "percent": "12.5" }),
        ))
        .respond_with(ResponseTemplate::new(201).set_body_json(rule_json(id, "active", s.now)))
        .expect(1)
        .mount(&s.api)
        .await;
    Mock::given(method("POST"))
        .and(path(rules))
        .and(body_json(
            serde_json::json!({ "kind": "lead_time", "lead_days": 7, "percent": "5" }),
        ))
        .respond_with(ResponseTemplate::new(422).set_body_json(serde_json::json!({
            "code": "EARLY_BIRD_RULE_LIMIT",
            "message": "A listing can have at most 20 early-bird rules."
        })))
        .expect(1)
        .mount(&s.api)
        .await;
    let add = format!("/admin/listings/{}/early-bird/add", s.listing_id);

    let (status, html) = s
        .post(
            &add,
            &[
                ("kind", "lead_time"),
                ("percent", "12.5"),
                ("lead_days", "90"),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        html.contains(r#"<div id="early-bird-rules-container""#),
        "{html}"
    );
    assert!(!html.contains("early-bird-add-error"), "{html}");

    let (_, html) = s
        .post(
            &add,
            &[("kind", "lead_time"), ("percent", "5"), ("lead_days", "7")],
        )
        .await?;
    assert!(html.contains("early-bird-add-error"), "{html}");
    assert!(html.contains("at most 20 early-bird rules"), "{html}");
    assert!(
        html.contains(r#"value="7""#),
        "what was typed is kept: {html}"
    );

    // A form that doesn't parse never reaches the API.
    let (_, html) = s
        .post(&add, &[("kind", "booking_deadline"), ("percent", "10")])
        .await?;
    assert!(html.contains("Choose the booking deadline."), "{html}");
    Ok(())
}

#[tokio::test]
async fn early_bird_rules_edit_toggle_and_remove_show_errors_on_the_row()
-> Result<(), Box<dyn std::error::Error>> {
    let s = host_with_listing().await?;
    let (id, other) = (Uuid::now_v7(), Uuid::now_v7());
    mount_rules(
        &s.api,
        s.listing_id,
        serde_json::json!([
            rule_json(id, "active", s.now),
            rule_json(other, "paused", s.now)
        ]),
    )
    .await;
    let one = format!("/api/v1/listings/{}/early-bird-rules/{id}", s.listing_id);
    let page = format!("/admin/listings/{}/early-bird/{id}", s.listing_id);

    let (status, html) = s.get(&format!("{page}/edit")).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        html.contains(&format!(r#"<tr id="early-bird-rule-{id}""#)),
        "{html}"
    );
    assert!(
        html.contains(r#"value="12.5""#) && html.contains(r#"value="90""#),
        "{html}"
    );
    let (status, _) = s
        .get(&format!(
            "/admin/listings/{}/early-bird/{}/edit",
            s.listing_id,
            Uuid::now_v7()
        ))
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    Mock::given(method("PATCH"))
        .and(path(one.clone()))
        .and(body_partial_json(
            serde_json::json!({ "terms": { "kind": "booking_deadline",
            "book_by": "2027-01-31", "window_start": "2027-06-01",
            "window_end": "2027-06-30", "percent": "10" } }),
        ))
        .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "code": "EARLY_BIRD_KIND_IMMUTABLE",
            "message": "A rule's type can't be changed."
        })))
        .expect(1)
        .mount(&s.api)
        .await;
    let (_, html) = s
        .post(
            &format!("{page}/update"),
            &[
                ("kind", "booking_deadline"),
                ("percent", "10"),
                ("book_by", "2027-01-31"),
                ("window_start", "2027-06-01"),
                ("window_end", "2027-06-30"),
            ],
        )
        .await?;
    let row = |html: &str, rule: Uuid| {
        let start = html
            .find(&format!(r#"id="early-bird-rule-{rule}""#))
            .unwrap_or(0);
        let end = html[start..]
            .find("</tr>")
            .map_or(html.len(), |e| start + e);
        html[start..end].to_string()
    };
    assert!(
        row(&html, id).contains("A rule's type can't be changed."),
        "{html}"
    );
    assert!(!row(&html, other).contains("data-rule-error"), "{html}");

    Mock::given(method("PATCH"))
        .and(path(one.clone()))
        .and(body_partial_json(serde_json::json!({ "is_active": false })))
        .respond_with(ResponseTemplate::new(200).set_body_json(rule_json(id, "paused", s.now)))
        .expect(1)
        .mount(&s.api)
        .await;
    let (_, html) = s
        .post(&format!("{page}/toggle"), &[("active", "false")])
        .await?;
    assert!(!html.contains("data-rule-error"), "{html}");

    Mock::given(method("DELETE"))
        .and(path(one))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&s.api)
        .await;
    let (_, html) = s.post(&format!("{page}/remove"), &[]).await?;
    assert!(
        row(&html, id).contains("That early-bird rule no longer exists."),
        "{html}"
    );
    assert!(
        html.contains("Bookings that already have it keep their discount."),
        "{html}"
    );
    Ok(())
}
