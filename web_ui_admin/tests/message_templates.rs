//! Handler, authorization and rendering tests for `/admin/message-templates` (#134).

use std::sync::Arc;

use chrono::{DateTime, Utc};
use common::http_client::{AuthenticatedClient, TokenProvider};
use common::message_template::MessageTemplateResponse;
use common::models::{SessionResponse, UserResponse};
use reqwest::StatusCode;
use tokio::net::TcpListener;
use topcoat::cookie::CookieLayer;
use topcoat::router::{Router, layout};
use topcoat::session::{SessionTokenStore, cookie::CookieTokenStore};
use topcoat::view::{Child, View, view};
use uuid::Uuid;
use web_client::{TopcoatApiClient, jwt::ServiceJwt};
use web_ui_admin::pages::message_templates::{
    create_message_template_submit, delete_message_template_submit, message_templates_page,
    update_message_template_submit,
};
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
    let service_jwt = ServiceJwt::from_secret("test-jwt-secret-for-message-templates")?;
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
        .page(message_templates_page)
        .page(create_message_template_submit)
        .page(update_message_template_submit)
        .page(delete_message_template_submit)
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

fn template(owner: Uuid, title: &str, body: &str, now: DateTime<Utc>) -> MessageTemplateResponse {
    MessageTemplateResponse {
        id: Uuid::now_v7(),
        owner_user_id: owner,
        title: title.into(),
        body: body.into(),
        created_at: now,
        updated_at: now,
    }
}

#[tokio::test]
async fn staff_cannot_open_message_templates() -> Result<(), Box<dyn std::error::Error>> {
    let now = Utc::now();
    let client = no_redirect_client()?;
    let api = MockServer::start().await;
    let base = serve(&api).await?;
    let cookie = sign_in_as(&api, &base, &client, Uuid::now_v7(), "staff", now).await?;
    let res = client
        .get(format!("{base}/admin/message-templates"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await?;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let post = client
        .post(format!("{base}/admin/message-templates"))
        .header(reqwest::header::COOKIE, &cookie)
        .form(&[("title", "T"), ("body", "B")])
        .send()
        .await?;
    assert_eq!(post.status(), StatusCode::FORBIDDEN);
    Ok(())
}

#[tokio::test]
async fn host_lists_and_creates_templates() -> Result<(), Box<dyn std::error::Error>> {
    let now = Utc::now();
    let client = no_redirect_client()?;
    let api = MockServer::start().await;
    let base = serve(&api).await?;
    let host = Uuid::now_v7();
    let cookie = sign_in_as(&api, &base, &client, host, "host", now).await?;

    let existing = template(host, r#"Gate <code> "A&B""#, "Gate: 1234 & Wi-Fi", now);
    Mock::given(method("GET"))
        .and(path("/api/v1/message-templates"))
        .respond_with(ResponseTemplate::new(200).set_body_json(vec![existing.clone()]))
        .mount(&api)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/message-templates"))
        .and(body_partial_json(serde_json::json!({
            "title": "Check-in",
            "body": "Hi {{guest_name}}"
        })))
        .respond_with(
            ResponseTemplate::new(201).set_body_json(template(host, "Check-in", "Hi", now)),
        )
        .expect(1)
        .mount(&api)
        .await;

    let page = client
        .get(format!("{base}/admin/message-templates"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await?;
    assert_eq!(page.status(), StatusCode::OK);
    let html = page.text().await?;
    assert!(html.contains(r#"id="template-placeholders""#), "{html}");
    for token in [
        "{{guest_name}}",
        "{{listing_name}}",
        "{{check_in_date}}",
        "{{check_out_date}}",
        "{{confirmation_code}}",
    ] {
        assert!(html.contains(token), "missing {token}: {html}");
    }
    // Text content escapes markup; attribute values escape quotes and `&`
    // (a bare `<` inside a quoted attribute is inert).
    assert!(
        html.contains("<summary class=\"cursor-pointer font-medium\">Gate &lt;code&gt;"),
        "summary title must be escaped: {html}"
    );
    assert!(
        !html.contains(r#""A&B""#),
        "attribute quotes must be escaped: {html}"
    );
    assert!(!html.contains("<code> \""), "{html}");
    assert!(html.contains(&format!("/admin/message-templates/{}/delete", existing.id)));

    let created = client
        .post(format!("{base}/admin/message-templates"))
        .header(reqwest::header::COOKIE, &cookie)
        .form(&[("title", "  Check-in  "), ("body", "Hi {{guest_name}}")])
        .send()
        .await?;
    assert_eq!(created.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        created
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/admin/message-templates?notice=created")
    );
    Ok(())
}

#[tokio::test]
async fn invalid_template_shows_error_without_calling_api() -> Result<(), Box<dyn std::error::Error>>
{
    let now = Utc::now();
    let client = no_redirect_client()?;
    let api = MockServer::start().await;
    let base = serve(&api).await?;
    let host = Uuid::now_v7();
    let cookie = sign_in_as(&api, &base, &client, host, "host", now).await?;
    Mock::given(method("GET"))
        .and(path("/api/v1/message-templates"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(Vec::<MessageTemplateResponse>::new()),
        )
        .mount(&api)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/message-templates"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&api)
        .await;

    let res = client
        .post(format!("{base}/admin/message-templates"))
        .header(reqwest::header::COOKIE, &cookie)
        .form(&[("title", "   "), ("body", "Body kept")])
        .send()
        .await?;
    assert_eq!(res.status(), StatusCode::OK);
    let html = res.text().await?;
    assert!(html.contains(r#"id="template-error""#), "{html}");
    assert!(html.contains("Body kept"), "draft is kept: {html}");
    assert!(html.contains(r#"id="templates-empty""#), "{html}");
    Ok(())
}

#[tokio::test]
async fn host_updates_and_deletes_templates() -> Result<(), Box<dyn std::error::Error>> {
    let now = Utc::now();
    let client = no_redirect_client()?;
    let api = MockServer::start().await;
    let base = serve(&api).await?;
    let host = Uuid::now_v7();
    let cookie = sign_in_as(&api, &base, &client, host, "host", now).await?;
    let tpl = template(host, "Wi-Fi", "Pass: coral", now);

    Mock::given(method("PUT"))
        .and(path(format!("/api/v1/message-templates/{}", tpl.id)))
        .and(body_partial_json(
            serde_json::json!({ "title": "Wi-Fi 2", "body": "Pass: reef" }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(tpl.clone()))
        .expect(1)
        .mount(&api)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("/api/v1/message-templates/{}", tpl.id)))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&api)
        .await;

    let updated = client
        .post(format!("{base}/admin/message-templates/{}", tpl.id))
        .header(reqwest::header::COOKIE, &cookie)
        .form(&[("title", "Wi-Fi 2"), ("body", "Pass: reef")])
        .send()
        .await?;
    assert_eq!(updated.status(), StatusCode::SEE_OTHER);

    let deleted = client
        .post(format!("{base}/admin/message-templates/{}/delete", tpl.id))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await?;
    assert_eq!(deleted.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        deleted
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/admin/message-templates?notice=deleted")
    );
    Ok(())
}
