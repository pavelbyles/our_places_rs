//! Integration tests for admin-portal Google OAuth login, fail-closed role checks,
//! HSTS `ADMIN_BASE_URL` disablement, interstitial linking, and `/account`.

use std::collections::HashMap;
use std::sync::Arc;

use common::http_client::{AuthenticatedClient, TokenProvider};
use common::locale::SupportedLocale;
use common::models::{SessionResponse, UserResponse};
use common::oauth::{
    AccountIdentitiesResponse, CANNOT_UNLINK_LAST_AUTH_METHOD, LinkedIdentitySummary,
    OAuthExchangeResponse, OAuthFlowIntent, OAuthProvider, PortalTarget,
};
use reqwest::StatusCode;
use tokio::net::TcpListener;
use topcoat::context::Cx;
use topcoat::cookie::CookieLayer;
use topcoat::router::{Router, page};
use topcoat::session::{SessionTokenStore, cookie::CookieTokenStore};
use topcoat::view::{View, view};
use uuid::Uuid;
use web_client::TopcoatApiClient;
use web_client::jwt::ServiceJwt;
use web_client::oauth::{
    GoogleOAuthPortalConfig, OAUTH_LINK_COOKIE_NAME, OAUTH_STATE_COOKIE_NAME, OAuthCookieSigner,
    generate_pkce_pair,
};
use web_client::session::AdminRole;
use web_ui_admin::pages::{account, auth, oauth};
use web_ui_admin::support::{HstsEnabled, post_login_target};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TEST_SECRET: &str = "test-jwt-secret-for-admin-oauth-tests-32b";

struct FixedIdToken;

#[async_trait::async_trait]
impl TokenProvider for FixedIdToken {
    async fn get_token(&self, _audience: &str) -> anyhow::Result<String> {
        Ok("service-id-token".to_string())
    }
}

#[page("/admin")]
async fn admin_home_probe(cx: &Cx) -> topcoat::Result<impl View> {
    let _ = cx;
    Ok(view! { <div>"admin-home"</div> })
}

#[page("/admin/bookings")]
async fn admin_bookings_probe(cx: &Cx) -> topcoat::Result<impl View> {
    let _ = cx;
    Ok(view! { <div>"admin-bookings"</div> })
}

#[page("/admin/turnovers")]
async fn staff_turnovers_probe(cx: &Cx) -> topcoat::Result<impl View> {
    let _ = cx;
    Ok(view! { <div>"staff-turnovers"</div> })
}

async fn serve(
    api: &MockServer,
    oauth_cfg: Option<GoogleOAuthPortalConfig>,
    hsts: bool,
) -> Result<(String, OAuthCookieSigner), Box<dyn std::error::Error>> {
    let client = TopcoatApiClient::new(
        AuthenticatedClient::with_token_provider(Arc::new(FixedIdToken)),
        api.uri(),
        api.uri(),
        api.uri(),
    );
    let signer = OAuthCookieSigner::new(TEST_SECRET)?;
    let builder = Router::builder()
        .route(oauth::oauth_google_init)
        .route(oauth::oauth_google_link_init)
        .route(oauth::oauth_google_callback)
        .page(oauth::link_google_page)
        .page(oauth::link_google_submit)
        .page(auth::login_page)
        .page(account::account_page)
        .page(account::unlink_google_submit)
        .page(account::password_setup_submit)
        .page(admin_home_probe)
        .page(admin_bookings_probe)
        .page(staff_turnovers_probe)
        .layer(CookieLayer::new())
        .layer(web_ui_common::l10n::PinLocale::new(SupportedLocale::En))
        .with(SessionTokenStore::new(
            CookieTokenStore::new().name("op_admin_session"),
        ))
        .with(client)
        .with(ServiceJwt::from_secret(TEST_SECRET)?)
        .with(signer.clone())
        .with(HstsEnabled(hsts));
    let router = match oauth_cfg {
        Some(cfg) => builder.with(cfg).build(),
        None => builder.build(),
    };
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = topcoat::serve(listener, router).await;
    });
    Ok((format!("http://{addr}"), signer))
}

fn portal_cfg(base: &str) -> GoogleOAuthPortalConfig {
    GoogleOAuthPortalConfig {
        client_id: "admin-client-id.apps.googleusercontent.com".to_string(),
        auth_url: "http://127.0.0.1:18080/o/oauth2/v2/auth".to_string(),
        portal_base_url: base.to_string(),
    }
}

fn no_redirects() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

fn location(res: &reqwest::Response) -> Option<String> {
    res.headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

fn set_cookie_headers(res: &reqwest::Response) -> Vec<String> {
    res.headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok().map(str::to_string))
        .collect()
}

fn extract_cookie_pair(headers: &[String], name: &str) -> Option<String> {
    headers.iter().find_map(|hdr| {
        let pair = hdr.split(';').next()?.trim();
        let (k, _) = pair.split_once('=')?;
        (k == name || k == format!("__Host-{name}")).then(|| pair.to_string())
    })
}

fn make_user(user_id: Uuid, role: &str) -> UserResponse {
    let now = chrono::Utc::now();
    UserResponse {
        id: user_id,
        email: format!("{role}@ourplaces.example"),
        first_name: "Alex".to_string(),
        last_name: "Manager".to_string(),
        phone_number: None,
        is_active: true,
        is_verified: true,
        verification_code: None,
        created_at: now,
        updated_at: now,
        attributes: serde_json::json!({}),
        roles: vec![role.to_string()],
        default_currency: "USD".to_string(),
        preferred_locale: None,
        deleted_at: None,
        slug: format!("{role}-user"),
    }
}

fn make_session(user_id: Uuid, role: &str) -> SessionResponse {
    let now = chrono::Utc::now();
    SessionResponse {
        token_hash: "mock-admin-token-hash".to_string(),
        user_id,
        email: format!("{role}@ourplaces.example"),
        name: "Alex Manager".to_string(),
        role: role.to_string(),
        namespace: "admin".to_string(),
        created_at: now,
        last_accessed_at: now,
        expires_at: now.timestamp() + 3600,
    }
}

fn signer_encode_link(
    secret: &str,
    claims: &common::oauth::OAuthLinkClaims,
) -> Result<String, Box<dyn std::error::Error>> {
    use hmac::{Hmac, KeyInit, Mac};
    use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
    use sha2::Sha256;

    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())?;
    mac.update(common::oauth::OAUTH_LINK_DOMAIN.as_bytes());
    let key_bytes = mac.finalize().into_bytes();
    let key = EncodingKey::from_secret(&key_bytes)?;
    Ok(encode(&Header::new(Algorithm::HS256), claims, &key)?)
}

#[test]
fn hsts_without_admin_base_url_disables_google_sign_in_cleanly()
-> Result<(), Box<dyn std::error::Error>> {
    let vars = HashMap::from([("GOOGLE_CLIENT_ID", "client-123"), ("ENABLE_HSTS", "true")]);
    let cfg = GoogleOAuthPortalConfig::from_env(PortalTarget::Admin, |k| {
        vars.get(k).map(|v| (*v).to_string())
    })?;
    assert!(
        cfg.is_none(),
        "must disable cleanly when ADMIN_BASE_URL missing under HSTS"
    );

    assert_eq!(post_login_target(AdminRole::Staff, "/account"), "/account");
    assert_eq!(
        post_login_target(AdminRole::Staff, "/account?oauth_linked=1"),
        "/account?oauth_linked=1"
    );
    assert_eq!(
        post_login_target(AdminRole::Staff, "/admin/bookings"),
        "/admin/turnovers"
    );
    Ok(())
}

#[tokio::test]
async fn unconfigured_admin_oauth_hides_button_and_returns_404()
-> Result<(), Box<dyn std::error::Error>> {
    let api = MockServer::start().await;
    let (base, _) = serve(&api, None, false).await?;
    let http = no_redirects()?;

    let login_res = http.get(format!("{base}/login")).send().await?;
    assert_eq!(login_res.status(), StatusCode::OK);
    let html = login_res.text().await?;
    assert!(
        !html.contains("Continue with Google") && !html.contains("/auth/google"),
        "{html}"
    );

    let init_res = http.get(format!("{base}/auth/google")).send().await?;
    assert_eq!(init_res.status(), StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn callback_enforces_console_roles_and_redirects_by_role()
-> Result<(), Box<dyn std::error::Error>> {
    let api = MockServer::start().await;
    let (base, signer) = serve(&api, Some(portal_cfg("http://127.0.0.1")), false).await?;
    let http = no_redirects()?;

    // 1. Login page includes Continue with Google link carrying redirect.
    let login_html = http
        .get(format!("{base}/login?redirect=%2Fadmin%2Fbookings"))
        .send()
        .await?
        .text()
        .await?;
    assert!(
        login_html.contains("/auth/google?redirect=%2Fadmin%2Fbookings"),
        "{login_html}"
    );

    // 2. Callback rejects pure `booker` role even if exchange returns Ok(user).
    let (verifier, _) = generate_pkce_pair();
    let booker_state = signer.mint_state_token(
        PortalTarget::Admin,
        "st-booker".to_string(),
        "nc-1".to_string(),
        verifier.clone(),
        "/admin".to_string(),
        SupportedLocale::En,
        OAuthFlowIntent::Login,
    )?;
    let booker_user = make_user(Uuid::new_v4(), "booker");
    Mock::given(method("POST"))
        .and(path("/api/v1/users/oauth/google/exchange"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            OAuthExchangeResponse::Authenticated {
                user: Box::new(booker_user),
            },
        ))
        .expect(1)
        .mount(&api)
        .await;
    let booker_cb = http
        .get(format!(
            "{base}/auth/google/callback?code=c1&state=st-booker"
        ))
        .header(
            "cookie",
            format!("{OAUTH_STATE_COOKIE_NAME}={booker_state}"),
        )
        .send()
        .await?;
    assert_eq!(booker_cb.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&booker_cb).as_deref(),
        Some("/login?oauth_error=account_not_eligible")
    );
    assert!(extract_cookie_pair(&set_cookie_headers(&booker_cb), "op_admin_session").is_none());

    // 3. Staff user targeting `/admin/bookings` is clamped to `/admin/turnovers`.
    let api_staff = MockServer::start().await;
    let (base_staff, signer_staff) =
        serve(&api_staff, Some(portal_cfg("http://127.0.0.1")), false).await?;
    let staff_id = Uuid::new_v4();
    Mock::given(method("POST"))
        .and(path("/api/v1/users/oauth/google/exchange"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            OAuthExchangeResponse::Authenticated {
                user: Box::new(make_user(staff_id, "staff")),
            },
        ))
        .mount(&api_staff)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/sessions"))
        .respond_with(ResponseTemplate::new(201).set_body_json(make_session(staff_id, "staff")))
        .mount(&api_staff)
        .await;
    let staff_state = signer_staff.mint_state_token(
        PortalTarget::Admin,
        "st-staff".to_string(),
        "nc-2".to_string(),
        verifier.clone(),
        "/admin/bookings".to_string(),
        SupportedLocale::En,
        OAuthFlowIntent::Login,
    )?;
    let staff_cb = http
        .get(format!(
            "{base_staff}/auth/google/callback?code=c2&state=st-staff"
        ))
        .header("cookie", format!("{OAUTH_STATE_COOKIE_NAME}={staff_state}"))
        .send()
        .await?;
    assert_eq!(staff_cb.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&staff_cb).as_deref(), Some("/admin/turnovers"));
    assert!(extract_cookie_pair(&set_cookie_headers(&staff_cb), "op_admin_session").is_some());

    // 4. Admin user targeting `/admin/bookings` lands on `/admin/bookings`.
    let api_admin = MockServer::start().await;
    let (base_admin, signer_admin) =
        serve(&api_admin, Some(portal_cfg("http://127.0.0.1")), false).await?;
    let admin_id = Uuid::new_v4();
    Mock::given(method("POST"))
        .and(path("/api/v1/users/oauth/google/exchange"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            OAuthExchangeResponse::Authenticated {
                user: Box::new(make_user(admin_id, "admin")),
            },
        ))
        .mount(&api_admin)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/sessions"))
        .respond_with(ResponseTemplate::new(201).set_body_json(make_session(admin_id, "admin")))
        .mount(&api_admin)
        .await;
    let admin_state = signer_admin.mint_state_token(
        PortalTarget::Admin,
        "st-admin".to_string(),
        "nc-3".to_string(),
        verifier,
        "/admin/bookings".to_string(),
        SupportedLocale::En,
        OAuthFlowIntent::Login,
    )?;
    let admin_cb = http
        .get(format!(
            "{base_admin}/auth/google/callback?code=c3&state=st-admin"
        ))
        .header("cookie", format!("{OAUTH_STATE_COOKIE_NAME}={admin_state}"))
        .send()
        .await?;
    assert_eq!(admin_cb.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&admin_cb).as_deref(), Some("/admin/bookings"));
    Ok(())
}

#[tokio::test]
async fn admin_interstitial_and_account_page_work_cleanly() -> Result<(), Box<dyn std::error::Error>>
{
    let api = MockServer::start().await;
    let (base, _) = serve(&api, Some(portal_cfg("http://127.0.0.1")), false).await?;
    let http = no_redirects()?;

    let staff_id = Uuid::new_v4();
    let link_claims = common::oauth::OAuthLinkClaims {
        purpose: common::oauth::OAUTH_LINK_PURPOSE.to_string(),
        user_id: staff_id,
        provider: OAuthProvider::Google,
        subject: "sub-admin-1".to_string(),
        provider_email: "staff@ourplaces.example".to_string(),
        portal: PortalTarget::Admin,
        exp: (chrono::Utc::now() + chrono::Duration::minutes(5)).timestamp(),
    };
    let link_token = signer_encode_link(TEST_SECRET, &link_claims)?;

    // GET /auth/link-google shows email with no hidden link_token input.
    let page_res = http
        .get(format!("{base}/auth/link-google?next=%2Faccount"))
        .header("cookie", format!("{OAUTH_LINK_COOKIE_NAME}={link_token}"))
        .send()
        .await?;
    assert_eq!(page_res.status(), StatusCode::OK);
    let page_html = page_res.text().await?;
    assert!(page_html.contains("staff@ourplaces.example"), "{page_html}");
    assert!(!page_html.contains(&link_token), "{page_html}");
    assert!(!page_html.contains("name=\"link_token\""), "{page_html}");

    // Confirm establishes admin session & clears op_oauth_link; staff can visit /account.
    Mock::given(method("POST"))
        .and(path("/api/v1/users/oauth/google/link-confirm"))
        .respond_with(ResponseTemplate::new(200).set_body_json(make_user(staff_id, "staff")))
        .mount(&api)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/sessions"))
        .respond_with(ResponseTemplate::new(201).set_body_json(make_session(staff_id, "staff")))
        .mount(&api)
        .await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/api/v1/sessions/[0-9a-f]+$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(make_session(staff_id, "staff")))
        .mount(&api)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/users/me/identities"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(AccountIdentitiesResponse {
                identities: vec![LinkedIdentitySummary {
                    provider: OAuthProvider::Google,
                    provider_email: Some("staff@ourplaces.example".to_string()),
                    linked_at: chrono::Utc::now(),
                }],
                has_password: false,
            }),
        )
        .mount(&api)
        .await;

    let confirm_res = http
        .post(format!("{base}/auth/link-google"))
        .header("cookie", format!("{OAUTH_LINK_COOKIE_NAME}={link_token}"))
        .form(&[
            ("action", "confirm"),
            ("password", "StaffPass123!"),
            ("next", "/account"),
        ])
        .send()
        .await?;
    assert_eq!(confirm_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&confirm_res).as_deref(), Some("/account"));
    let cookies = set_cookie_headers(&confirm_res);
    assert!(
        cookies
            .iter()
            .any(|h| h.starts_with(&format!("{OAUTH_LINK_COOKIE_NAME}=;"))
                && h.contains("Path=/auth/link-google")
                && h.contains("Max-Age=0")),
        "{cookies:?}"
    );
    let session_cookie =
        extract_cookie_pair(&cookies, "op_admin_session").ok_or("admin session")?;

    // Visit /account as Staff user -> 200 renders Connected Accounts.
    let acct_res = http
        .get(format!("{base}/account"))
        .header("cookie", &session_cookie)
        .send()
        .await?;
    assert_eq!(acct_res.status(), StatusCode::OK);
    let acct_html = acct_res.text().await?;
    assert!(acct_html.contains("Connected Accounts"), "{acct_html}");
    assert!(acct_html.contains("staff@ourplaces.example"), "{acct_html}");

    // Unlink blocked when last method -> ?oauth_error=cannot_unlink_last.
    Mock::given(method("DELETE"))
        .and(path("/api/v1/users/me/identities/google"))
        .respond_with(ResponseTemplate::new(409).set_body_json(serde_json::json!({
            "code": CANNOT_UNLINK_LAST_AUTH_METHOD,
            "message": "Set password first"
        })))
        .mount(&api)
        .await;
    let unlink_res = http
        .post(format!("{base}/account/unlink/google"))
        .header("cookie", &session_cookie)
        .send()
        .await?;
    assert_eq!(unlink_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&unlink_res).as_deref(),
        Some("/account?oauth_error=cannot_unlink_last")
    );

    // Password setup request -> ?password_setup=1.
    Mock::given(method("POST"))
        .and(path("/api/v1/users/me/password-setup"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "status": "ok" })),
        )
        .mount(&api)
        .await;
    let setup_res = http
        .post(format!("{base}/account/password-setup"))
        .header("cookie", &session_cookie)
        .send()
        .await?;
    assert_eq!(setup_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&setup_res).as_deref(),
        Some("/account?password_setup=1")
    );
    Ok(())
}
