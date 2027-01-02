//! Composer template loading against a mocked `booking_api` (#134): admins get
//! the listing host's templates grouped, and a failing template API still
//! renders a working reply form.

use std::sync::Arc;

use chrono::Utc;
use common::http_client::{AuthenticatedClient, TokenProvider};
use common::message_template::{MessageTemplateResponse, TemplateContext};
use tokio::net::TcpListener;
use topcoat::router::{Router, layout, page};
use topcoat::view::{Child, View, view};
use uuid::Uuid;
use web_client::TopcoatApiClient;
use web_client::session::{AdminRole, AdminSession};
use web_ui_admin::pages::message_composer::{
    composer_templates, guest_profile_name, load_composer_templates, message_composer,
};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

struct FixedIdToken;

#[async_trait::async_trait]
impl TokenProvider for FixedIdToken {
    async fn get_token(&self, _audience: &str) -> anyhow::Result<String> {
        Ok("service-id-token".to_string())
    }
}

const ADMIN_ID: Uuid = Uuid::from_u128(1);
const HOST_ID: Uuid = Uuid::from_u128(2);
const LISTING_ID: Uuid = Uuid::from_u128(3);
const GUEST_ID: Uuid = Uuid::from_u128(4);

#[layout("/")]
async fn test_layout(cx: &topcoat::context::Cx, slot: Child<'_>) -> topcoat::Result<impl View> {
    let _ = cx;
    Ok(view! { <div>(slot)</div> })
}

async fn composer_for(
    cx: &topcoat::context::Cx,
    role: AdminRole,
    user_id: Uuid,
) -> topcoat::Result<impl View> {
    let user = AdminSession {
        user_id,
        name: "Tester".into(),
        email: "t@ourplaces.example".into(),
        role,
    };
    let (templates, guest) = tokio::join!(
        load_composer_templates(cx, &user, "jwt", LISTING_ID),
        guest_profile_name(cx, GUEST_ID),
    );
    let ctx = TemplateContext {
        guest_name: guest,
        listing_name: Some("Coral Villa".into()),
        check_in_date: None,
        check_out_date: None,
        confirmation_code: None,
    };
    let templates = composer_templates(templates, &ctx, user.user_id);
    Ok(view! { message_composer(action: "/x/messages".into(), templates: templates) })
}

#[page("/t/admin")]
async fn as_admin(cx: &topcoat::context::Cx) -> topcoat::Result<impl View> {
    composer_for(cx, AdminRole::Admin, ADMIN_ID).await
}

#[page("/t/host")]
async fn as_host(cx: &topcoat::context::Cx) -> topcoat::Result<impl View> {
    composer_for(cx, AdminRole::Host, HOST_ID).await
}

async fn serve(api: &MockServer) -> Result<String, Box<dyn std::error::Error>> {
    let client = TopcoatApiClient::new(
        AuthenticatedClient::with_token_provider(Arc::new(FixedIdToken)),
        api.uri(),
        api.uri(),
        api.uri(),
    );
    let router = Router::builder()
        .layout(test_layout)
        .page(as_admin)
        .page(as_host)
        .with(client)
        .build();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = topcoat::serve(listener, router).await;
    });
    Ok(format!("http://{addr}"))
}

fn template(owner: Uuid, title: &str, body: &str) -> MessageTemplateResponse {
    let now = Utc::now();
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
async fn admin_gets_host_templates_grouped_and_rendered() -> Result<(), Box<dyn std::error::Error>>
{
    let api = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/message-templates"))
        .and(query_param("listing_id", LISTING_ID.to_string()))
        .respond_with(ResponseTemplate::new(200).set_body_json(vec![
            template(ADMIN_ID, "Mine", "Hello"),
            template(
                HOST_ID,
                "Arrival",
                "Hi {{guest_name}}, welcome to {{listing_name}}",
            ),
        ]))
        .expect(1)
        .mount(&api)
        .await;
    // Guest profile lookup fails: the name falls back to empty, page still renders.
    Mock::given(method("GET"))
        .and(path(format!("/api/v1/users/user/{GUEST_ID}")))
        .respond_with(ResponseTemplate::new(500))
        .mount(&api)
        .await;
    let base = serve(&api).await?;
    let html = reqwest::get(format!("{base}/t/admin"))
        .await?
        .text()
        .await?;
    assert!(
        html.contains(r#"<optgroup label="My templates">"#),
        "{html}"
    );
    assert!(
        html.contains(r#"<optgroup label="Host templates">"#),
        "{html}"
    );
    assert!(
        html.contains(r#"data-template-body="Hi , welcome to Coral Villa""#),
        "{html}"
    );
    Ok(())
}

#[tokio::test]
async fn template_api_failure_still_renders_reply_form() -> Result<(), Box<dyn std::error::Error>> {
    let api = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/message-templates"))
        .respond_with(ResponseTemplate::new(503))
        .expect(1)
        .mount(&api)
        .await;
    let base = serve(&api).await?;
    let res = reqwest::get(format!("{base}/t/host")).await?;
    assert_eq!(res.status(), reqwest::StatusCode::OK);
    let html = res.text().await?;
    assert!(html.contains(r#"name="message_text""#), "{html}");
    assert!(html.contains("No templates yet"), "{html}");
    assert!(!html.contains("data-template-picker"), "{html}");
    Ok(())
}

#[tokio::test]
async fn host_request_is_not_scoped_by_listing() -> Result<(), Box<dyn std::error::Error>> {
    let api = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/message-templates"))
        .and(query_param("listing_id", LISTING_ID.to_string()))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&api)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/message-templates"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(vec![template(HOST_ID, "Wi-Fi", "reef")]),
        )
        .mount(&api)
        .await;
    let base = serve(&api).await?;
    let html = reqwest::get(format!("{base}/t/host")).await?.text().await?;
    assert!(html.contains(r#"data-template-body="reef""#), "{html}");
    assert!(!html.contains("<optgroup"), "{html}");
    Ok(())
}
