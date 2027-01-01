//! Integration tests for guest-portal Google OAuth flows, `EntryRedirect` exclusions,
//! interstitial linking, mononym profile updates, Connected Accounts, and `/reset-password`.

use std::collections::HashMap;
use std::sync::Arc;

use common::http_client::{AuthenticatedClient, TokenProvider};
use common::locale::SupportedLocale;
use common::models::UserResponse;
use common::oauth::{
    AccountIdentitiesResponse, CANNOT_UNLINK_LAST_AUTH_METHOD, LinkedIdentitySummary,
    OAUTH_LINK_TOKEN_INVALID, OAuthExchangeResponse, OAuthFlowIntent, OAuthProvider, PortalTarget,
};
use reqwest::StatusCode;
use tokio::net::TcpListener;
use topcoat::context::Cx;
use topcoat::cookie::CookieLayer;
use topcoat::router::{Router, page};
use topcoat::session::{SessionTokenStore, cookie::CookieTokenStore};
use topcoat::view::view;
use uuid::Uuid;
use web_client::TopcoatApiClient;
use web_client::jwt::ServiceJwt;
use web_client::oauth::{
    GoogleOAuthPortalConfig, OAUTH_LINK_COOKIE_NAME, OAUTH_STATE_COOKIE_NAME, OAuthCookieSigner,
    generate_pkce_pair,
};
use web_ui_guest::entry::EntryRedirect;
use web_ui_guest::l10n::locale_layer;
use web_ui_guest::pages::register;
use web_ui_guest::pages::{auth, oauth, password_reset, profile};
use web_ui_guest::support::HstsEnabled;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TEST_SECRET: &str = "test-jwt-secret-for-guest-oauth-tests-32b";

struct FixedIdToken;

#[async_trait::async_trait]
impl TokenProvider for FixedIdToken {
    async fn get_token(&self, _audience: &str) -> anyhow::Result<String> {
        Ok("service-id-token".to_string())
    }
}

#[page("/{locale}/checkout/{slug}")]
async fn checkout_probe(cx: &Cx) -> topcoat::Result<impl topcoat::view::View> {
    let _ = cx;
    Ok(view! { <div>"checkout-ok"</div> })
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
        .page(register::register_page)
        .page(profile::profile_page)
        .page(profile::profile_submit)
        .page(profile::unlink_google_submit)
        .page(profile::password_setup_submit)
        .page(password_reset::guest_reset_password_page)
        .page(password_reset::guest_reset_password_submit)
        .page(checkout_probe)
        .layer(locale_layer)
        .layer(web_ui_common::l10n::PinLocale::new(SupportedLocale::En))
        .layer(EntryRedirect)
        .layer(CookieLayer::new())
        .with(SessionTokenStore::new(
            CookieTokenStore::new().name("op_guest_session"),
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
        client_id: "guest-client-id.apps.googleusercontent.com".to_string(),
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

fn guest_user(user_id: Uuid, last_name: &str, locale: Option<&str>) -> UserResponse {
    let now = chrono::Utc::now();
    UserResponse {
        id: user_id,
        email: "guest@ourplaces.example".to_string(),
        first_name: "Cher".to_string(),
        last_name: last_name.to_string(),
        phone_number: None,
        is_active: true,
        is_verified: true,
        verification_code: None,
        created_at: now,
        updated_at: now,
        attributes: serde_json::json!({}),
        roles: vec!["booker".to_string()],
        default_currency: "USD".to_string(),
        preferred_locale: locale.map(str::to_string),
        deleted_at: None,
        slug: "cher-guest".to_string(),
    }
}

fn guest_session(user_id: Uuid) -> common::models::SessionResponse {
    let now = chrono::Utc::now();
    common::models::SessionResponse {
        token_hash: "mock-guest-token-hash".to_string(),
        user_id,
        email: "guest@ourplaces.example".to_string(),
        name: "Cher".to_string(),
        role: "booker".to_string(),
        namespace: "guest".to_string(),
        created_at: now,
        last_accessed_at: now,
        expires_at: now.timestamp() + 3600,
    }
}

#[tokio::test]
async fn unconfigured_oauth_hides_buttons_and_returns_direct_404_without_entry_redirect()
-> Result<(), Box<dyn std::error::Error>> {
    let api = MockServer::start().await;
    let (base, _) = serve(&api, None, false).await?;
    let http = no_redirects()?;

    for path_url in ["/en/login", "/en/register"] {
        let res = http.get(format!("{base}{path_url}")).send().await?;
        assert_eq!(res.status(), StatusCode::OK, "{path_url}");
        let html = res.text().await?;
        assert!(
            !html.contains("Continue with Google") && !html.contains("/auth/google"),
            "Google Sign-In button leaked onto {path_url}: {html}"
        );
    }

    for oauth_path in ["/auth/google", "/auth/google/callback"] {
        let res = http.get(format!("{base}{oauth_path}")).send().await?;
        assert_eq!(
            res.status(),
            StatusCode::NOT_FOUND,
            "{oauth_path} must return direct 404 without EntryRedirect"
        );
        assert!(
            location(&res).is_none(),
            "{oauth_path} must never redirect via EntryRedirect"
        );
    }
    Ok(())
}

#[tokio::test]
async fn oauth_init_sets_pkce_state_cookie_and_callback_preserves_es_locale()
-> Result<(), Box<dyn std::error::Error>> {
    let api = MockServer::start().await;
    let (base, _) = serve(&api, Some(portal_cfg("https://guest.ourplaces.test")), true).await?;
    let http = no_redirects()?;

    // 1. Login page renders Continue with Google button carrying locale & redirect.
    let login_html = http
        .get(format!(
            "{base}/es/login?redirect=%2Fes%2Fcheckout%2Fvilla-1"
        ))
        .send()
        .await?
        .text()
        .await?;
    assert!(
        login_html.contains("/auth/google?locale=es&amp;redirect=%2Fes%2Fcheckout%2Fvilla-1"),
        "expected percent-encoded checkout redirect on Google link: {login_html}"
    );

    // 2. Initiate Google OAuth.
    let init_res = http
        .get(format!(
            "{base}/auth/google?locale=es&redirect=%2Fes%2Fcheckout%2Fvilla-1"
        ))
        .send()
        .await?;
    assert_eq!(init_res.status(), StatusCode::FOUND);
    let auth_loc = location(&init_res).ok_or("missing Google authorize location")?;
    let parsed = reqwest::Url::parse(&auth_loc)?;
    let query_map: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
    assert_eq!(
        query_map.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    assert!(
        query_map
            .get("code_challenge")
            .is_some_and(|s| !s.is_empty())
    );
    assert!(query_map.get("nonce").is_some_and(|s| !s.is_empty()));
    let state = query_map.get("state").ok_or("missing state")?.clone();

    let cookies = set_cookie_headers(&init_res);
    let state_hdr = cookies
        .iter()
        .find(|h| h.starts_with(&format!("{OAUTH_STATE_COOKIE_NAME}=")))
        .ok_or("missing op_oauth_state Set-Cookie")?;
    assert!(state_hdr.contains("HttpOnly"), "{state_hdr}");
    assert!(state_hdr.contains("SameSite=Lax"), "{state_hdr}");
    assert!(state_hdr.contains("Path=/auth/google"), "{state_hdr}");
    assert!(state_hdr.contains("Secure"), "{state_hdr}");
    let state_cookie_pair =
        extract_cookie_pair(&cookies, OAUTH_STATE_COOKIE_NAME).ok_or("cookie pair")?;

    // 3. Mock backend exchange + backfill profile PUT on language switch.
    let user_id = Uuid::new_v4();
    let user = guest_user(user_id, "Valdez", None);
    Mock::given(method("POST"))
        .and(path("/api/v1/users/oauth/google/exchange"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            OAuthExchangeResponse::Authenticated {
                user: Box::new(user),
            },
        ))
        .mount(&api)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/sessions"))
        .respond_with(ResponseTemplate::new(201).set_body_json(guest_session(user_id)))
        .mount(&api)
        .await;
    Mock::given(method("PATCH"))
        .and(path(format!("/api/v1/users/user/{user_id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(guest_user(
            user_id,
            "Valdez",
            Some("es"),
        )))
        .mount(&api)
        .await;

    // 4. Hit unprefixed callback -> preserves /es/checkout/villa-1, sets op_locale=es & clears state.
    let cb_res = http
        .get(format!(
            "{base}/auth/google/callback?code=auth-code-123&state={state}"
        ))
        .header("cookie", state_cookie_pair)
        .send()
        .await?;
    assert_eq!(cb_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&cb_res).as_deref(), Some("/es/checkout/villa-1"));
    let cb_cookies = set_cookie_headers(&cb_res);
    assert!(
        cb_cookies.iter().any(|h| h.contains("op_locale=es")),
        "expected op_locale=es after callback: {cb_cookies:?}"
    );
    assert!(
        cb_cookies
            .iter()
            .any(|h| h.starts_with(&format!("{OAUTH_STATE_COOKIE_NAME}=;"))
                && h.contains("Path=/auth/google")
                && h.contains("Max-Age=0")),
        "expected cleared op_oauth_state cookie: {cb_cookies:?}"
    );
    assert!(
        cb_cookies
            .iter()
            .any(|h| h.starts_with("__Host-op_guest_session=")),
        "expected guest session cookie: {cb_cookies:?}"
    );
    Ok(())
}

#[tokio::test]
async fn oauth_callback_unconditionally_clears_state_cookie_on_errors()
-> Result<(), Box<dyn std::error::Error>> {
    let api = MockServer::start().await;
    let (base, signer) = serve(&api, Some(portal_cfg("http://127.0.0.1")), false).await?;
    let http = no_redirects()?;

    let (verifier, _) = generate_pkce_pair();
    let state_jwt = signer.mint_state_token(
        PortalTarget::Guest,
        "expected-state".to_string(),
        "nonce-1".to_string(),
        verifier,
        "/es/listings".to_string(),
        SupportedLocale::Es,
        OAuthFlowIntent::Login,
    )?;

    for (query, expected_error) in [
        ("?error=access_denied&state=expected-state", "cancelled"),
        ("?code=abc&state=wrong-state", "session_expired"),
        ("?code=%ZZ", "session_expired"),
    ] {
        let res = http
            .get(format!("{base}/auth/google/callback{query}"))
            .header("cookie", format!("{OAUTH_STATE_COOKIE_NAME}={state_jwt}"))
            .send()
            .await?;
        assert_eq!(res.status(), StatusCode::SEE_OTHER, "{query}");
        let loc = location(&res).ok_or("missing error redirect")?;
        assert!(
            loc.contains(&format!("oauth_error={expected_error}")),
            "{query} -> {loc}"
        );
        let cookies = set_cookie_headers(&res);
        assert!(
            cookies
                .iter()
                .any(|h| h.starts_with(&format!("{OAUTH_STATE_COOKIE_NAME}=;"))
                    && h.contains("Path=/auth/google")
                    && h.contains("Max-Age=0")),
            "cookie not cleared on {query}: {cookies:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn interstitial_link_confirm_and_cancel_clear_cookie_without_hidden_input()
-> Result<(), Box<dyn std::error::Error>> {
    let api = MockServer::start().await;
    let (base, signer) = serve(&api, Some(portal_cfg("http://127.0.0.1")), false).await?;
    let http = no_redirects()?;

    let (verifier, _) = generate_pkce_pair();
    let state_jwt = signer.mint_state_token(
        PortalTarget::Guest,
        "state-link".to_string(),
        "nonce-link".to_string(),
        verifier,
        "/es/bookings".to_string(),
        SupportedLocale::Es,
        OAuthFlowIntent::Login,
    )?;

    // Generate a valid signed op_oauth_link token using TEST_SECRET (same helper domain).
    let link_claims = common::oauth::OAuthLinkClaims {
        purpose: common::oauth::OAUTH_LINK_PURPOSE.to_string(),
        user_id: Uuid::new_v4(),
        provider: OAuthProvider::Google,
        subject: "sub-123".to_string(),
        provider_email: "existing@ourplaces.example".to_string(),
        portal: PortalTarget::Guest,
        exp: (chrono::Utc::now() + chrono::Duration::minutes(5)).timestamp(),
    };
    let link_token = signer_encode_link(TEST_SECRET, &link_claims)?;

    Mock::given(method("POST"))
        .and(path("/api/v1/users/oauth/google/exchange"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            OAuthExchangeResponse::LinkConfirmationRequired {
                email: "existing@ourplaces.example".to_string(),
                link_token: link_token.clone(),
            },
        ))
        .mount(&api)
        .await;

    // Callback redirects to localized interstitial & sets HttpOnly scoped op_oauth_link cookie.
    let cb = http
        .get(format!(
            "{base}/auth/google/callback?code=code-1&state=state-link"
        ))
        .header("cookie", format!("{OAUTH_STATE_COOKIE_NAME}={state_jwt}"))
        .send()
        .await?;
    assert_eq!(cb.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&cb).as_deref(),
        Some("/es/auth/link-google?next=%2Fes%2Fbookings")
    );
    let cb_cookies = set_cookie_headers(&cb);
    let link_hdr = cb_cookies
        .iter()
        .find(|h| h.starts_with(&format!("{OAUTH_LINK_COOKIE_NAME}=")))
        .ok_or("missing op_oauth_link cookie")?;
    assert!(link_hdr.contains("HttpOnly"), "{link_hdr}");
    assert!(link_hdr.contains("SameSite=Lax"), "{link_hdr}");
    assert!(link_hdr.contains("Path=/es/auth/link-google"), "{link_hdr}");

    // GET interstitial renders email from claim and NEVER embeds link_token in HTML inputs.
    let get_page = http
        .get(format!("{base}/es/auth/link-google?next=%2Fes%2Fbookings"))
        .header("cookie", format!("{OAUTH_LINK_COOKIE_NAME}={link_token}"))
        .send()
        .await?;
    assert_eq!(get_page.status(), StatusCode::OK);
    let html = get_page.text().await?;
    assert!(html.contains("existing@ourplaces.example"), "{html}");
    assert!(!html.contains("name=\"link_token\""), "{html}");
    assert!(!html.contains(&link_token), "{html}");

    // Cancel clears cookie & redirects to login?oauth_error=cancelled.
    let cancel_res = http
        .post(format!("{base}/es/auth/link-google"))
        .header("cookie", format!("{OAUTH_LINK_COOKIE_NAME}={link_token}"))
        .form(&[
            ("action", "cancel"),
            ("password", ""),
            ("next", "/es/bookings"),
        ])
        .send()
        .await?;
    assert_eq!(cancel_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&cancel_res).as_deref(),
        Some("/es/login?oauth_error=cancelled")
    );
    assert!(set_cookie_headers(&cancel_res).iter().any(|h| {
        h.starts_with(&format!("{OAUTH_LINK_COOKIE_NAME}=;"))
            && h.contains("Path=/es/auth/link-google")
            && h.contains("Max-Age=0")
    }));

    // Confirm signs guest in & clears op_oauth_link cookie.
    let user_id = link_claims.user_id;
    let linked_user = guest_user(user_id, "Member", Some("es"));
    Mock::given(method("POST"))
        .and(path("/api/v1/users/oauth/google/link-confirm"))
        .respond_with(ResponseTemplate::new(200).set_body_json(linked_user))
        .mount(&api)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/sessions"))
        .respond_with(ResponseTemplate::new(201).set_body_json(guest_session(user_id)))
        .mount(&api)
        .await;

    let confirm_res = http
        .post(format!("{base}/es/auth/link-google"))
        .header("cookie", format!("{OAUTH_LINK_COOKIE_NAME}={link_token}"))
        .form(&[
            ("action", "confirm"),
            ("password", "MySecret123!"),
            ("next", "/es/bookings"),
        ])
        .send()
        .await?;
    assert_eq!(confirm_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&confirm_res).as_deref(), Some("/es/bookings"));
    assert!(
        set_cookie_headers(&confirm_res)
            .iter()
            .any(|h| h.starts_with("__Host-op_guest_session="))
    );
    Ok(())
}

#[tokio::test]
async fn mononym_profile_connected_accounts_and_localized_reset_password()
-> Result<(), Box<dyn std::error::Error>> {
    let api = MockServer::start().await;
    let (base, _) = serve(&api, Some(portal_cfg("http://127.0.0.1")), false).await?;
    let http = no_redirects()?;

    let user_id = Uuid::new_v4();
    let user = guest_user(user_id, "", Some("en"));
    Mock::given(method("POST"))
        .and(path("/api/v1/users/login"))
        .respond_with(ResponseTemplate::new(200).set_body_json(user.clone()))
        .mount(&api)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/sessions"))
        .respond_with(ResponseTemplate::new(201).set_body_json(guest_session(user_id)))
        .mount(&api)
        .await;
    Mock::given(method("GET"))
        .and(wiremock::matchers::path_regex(
            r"^/api/v1/sessions/[0-9a-f]+$",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(guest_session(user_id)))
        .mount(&api)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/api/v1/users/user/{user_id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(user.clone()))
        .mount(&api)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/users/me/identities"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(AccountIdentitiesResponse {
                identities: vec![LinkedIdentitySummary {
                    provider: OAuthProvider::Google,
                    provider_email: Some("cher@gmail.com".to_string()),
                    linked_at: chrono::Utc::now(),
                }],
                has_password: false,
            }),
        )
        .mount(&api)
        .await;
    Mock::given(method("PATCH"))
        .and(path(format!("/api/v1/users/user/{user_id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(user.clone()))
        .mount(&api)
        .await;

    // Seed session by submitting standard login POST (needs auth::login_submit, or use OAuth exchange!).
    // Use OAuth callback with valid state to seed real session cleanly.
    let init = http
        .get(format!(
            "{base}/auth/google?locale=en&redirect=%2Fen%2Fprofile"
        ))
        .send()
        .await?;
    let auth_url = reqwest::Url::parse(&location(&init).ok_or("auth url")?)?;
    let state = auth_url
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.to_string())
        .ok_or("state")?;
    let state_cookie =
        extract_cookie_pair(&set_cookie_headers(&init), OAUTH_STATE_COOKIE_NAME).ok_or("state")?;

    Mock::given(method("POST"))
        .and(path("/api/v1/users/oauth/google/exchange"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            OAuthExchangeResponse::Authenticated {
                user: Box::new(user),
            },
        ))
        .mount(&api)
        .await;
    let cb = http
        .get(format!("{base}/auth/google/callback?code=c&state={state}"))
        .header("cookie", state_cookie)
        .send()
        .await?;
    let session_cookie =
        extract_cookie_pair(&set_cookie_headers(&cb), "op_guest_session").ok_or("session")?;

    // Profile GET renders Connected Accounts with disabled disconnect when !has_password.
    let profile_res = http
        .get(format!("{base}/en/profile"))
        .header("cookie", &session_cookie)
        .send()
        .await?;
    let status = profile_res.status();
    let profile_html = profile_res.text().await?;
    assert_eq!(status, StatusCode::OK, "{profile_html}");
    assert!(
        profile_html.contains("Connected Accounts"),
        "{profile_html}"
    );
    assert!(profile_html.contains("cher@gmail.com"), "{profile_html}");
    assert!(
        !profile_html.contains("id=\"profile-last-name\" name=\"last_name\" required"),
        "{profile_html}"
    );

    // Mononym save (`last_name` empty) succeeds!
    let save_res = http
        .post(format!("{base}/en/profile"))
        .header("cookie", &session_cookie)
        .form(&[
            ("first_name", "Cher"),
            ("last_name", ""),
            ("phone_number", ""),
            ("slug", "cher-guest"),
            ("default_currency", "USD"),
            ("preferred_locale", "en"),
        ])
        .send()
        .await?;
    assert_eq!(save_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&save_res).as_deref(), Some("/en/profile?saved=1"));

    // Unlink last auth method returns cannot_unlink_last redirect.
    Mock::given(method("DELETE"))
        .and(path("/api/v1/users/me/identities/google"))
        .respond_with(ResponseTemplate::new(409).set_body_json(serde_json::json!({
            "code": CANNOT_UNLINK_LAST_AUTH_METHOD,
            "message": "Set password first"
        })))
        .mount(&api)
        .await;
    let unlink_err = http
        .post(format!("{base}/en/profile/identities/google/unlink"))
        .header("cookie", &session_cookie)
        .send()
        .await?;
    assert_eq!(unlink_err.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&unlink_err).as_deref(),
        Some("/en/profile?oauth_error=cannot_unlink_last")
    );

    // Password setup link request succeeds.
    Mock::given(method("POST"))
        .and(path("/api/v1/users/me/password-setup"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "message": "sent" })),
        )
        .mount(&api)
        .await;
    let setup_res = http
        .post(format!("{base}/en/profile/password-setup"))
        .header("cookie", &session_cookie)
        .send()
        .await?;
    assert_eq!(setup_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&setup_res).as_deref(),
        Some("/en/profile?password_setup=1")
    );

    // Unprefixed /reset-password?token=abc resolves via EntryRedirect -> /es/reset-password?token=abc
    let redir = http
        .get(format!("{base}/reset-password?token=abc"))
        .header("cookie", "op_locale=es")
        .send()
        .await?;
    assert_eq!(redir.status(), StatusCode::FOUND);
    assert_eq!(
        location(&redir).as_deref(),
        Some("/es/reset-password?token=abc")
    );

    // Reset confirm success -> /es/login?reset=1
    Mock::given(method("POST"))
        .and(path("/api/v1/users/password-reset/confirm"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "status": "ok" })),
        )
        .mount(&api)
        .await;
    let confirm = http
        .post(format!("{base}/es/reset-password"))
        .form(&[
            ("token", "abc"),
            ("new_password", "StrongPass123!"),
            ("confirm_password", "StrongPass123!"),
        ])
        .send()
        .await?;
    assert_eq!(confirm.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&confirm).as_deref(), Some("/es/login?reset=1"));

    // Reset invalid token -> renders recovery link to /es/login (not broken /forgot-password)
    let api_err = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/users/password-reset/confirm"))
        .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
            "code": OAUTH_LINK_TOKEN_INVALID,
            "message": "expired"
        })))
        .mount(&api_err)
        .await;
    let (base_err, _) = serve(&api_err, None, false).await?;
    let invalid = http
        .post(format!("{base_err}/es/reset-password"))
        .form(&[
            ("token", "bad"),
            ("new_password", "StrongPass123!"),
            ("confirm_password", "StrongPass123!"),
        ])
        .send()
        .await?;
    assert_eq!(invalid.status(), StatusCode::OK);
    let invalid_html = invalid.text().await?;
    assert!(
        invalid_html.contains("id=\"guest-reset-password-expired\""),
        "{invalid_html}"
    );
    assert!(
        invalid_html.contains("href=\"/es/login\""),
        "{invalid_html}"
    );
    Ok(())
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
