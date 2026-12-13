//! Unit and wiremock integration tests for `GoogleOAuthService`, JWKS caching, config guards,
//! and link tokens.

use std::collections::HashMap;
use std::time::Duration;

use api_core::error::ApiError;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use common::oauth::{
    OAUTH_CODE_INVALID_OR_EXPIRED, OAUTH_EMAIL_UNVERIFIED, OAUTH_INVALID_ID_TOKEN,
    OAUTH_LINK_TOKEN_INVALID, OAUTH_NOT_CONFIGURED, OAUTH_TOKEN_EXCHANGE_FAILED, PortalTarget,
};
use serde_json::{Value, json};
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::config::{
    DEFAULT_GOOGLE_JWKS_URL, DEFAULT_GOOGLE_TOKEN_URL, GoogleOAuthConfig, LOCAL_ADMIN_BASE_URL,
    LOCAL_GUEST_PORTAL_URL, OAuthConfigError,
};
use super::google::GoogleOAuthService;
use super::jwks::parse_cache_control_max_age;
use super::link_token::{mint_link_token, verify_link_token};

pub(crate) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(crate) const TEST_CLIENT_ID: &str = "test-google-client-id.apps.googleusercontent.com";
pub(crate) const TEST_CLIENT_SECRET: &str = "super-secret-google-client-secret";
pub(crate) const TEST_JWT_SECRET: &str = "test-jwt-secret-with-plenty-of-entropy-0123456789";

pub(crate) struct TestRsaKey {
    kid: String,
    key_pair: KeyPair,
}

impl TestRsaKey {
    pub(crate) fn generate(kid: &str) -> TestResult<Self> {
        let key_pair = KeyPair::generate(KeySize::Rsa2048)
            .map_err(|_| std::io::Error::other("RSA key generation failed"))?;
        Ok(Self {
            kid: kid.to_string(),
            key_pair,
        })
    }

    pub(crate) fn jwk_json(&self) -> Value {
        let pub_key = self.key_pair.public_key();
        let n = URL_SAFE_NO_PAD.encode(pub_key.modulus().big_endian_without_leading_zero());
        let e = URL_SAFE_NO_PAD.encode(pub_key.exponent().big_endian_without_leading_zero());
        json!({
            "kty": "RSA",
            "alg": "RS256",
            "use": "sig",
            "kid": self.kid,
            "n": n,
            "e": e,
        })
    }

    pub(crate) fn sign_jwt(&self, header: &Value, claims: &Value) -> TestResult<String> {
        let header_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(header)?);
        let payload_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims)?);
        let signing_input = format!("{header_b64}.{payload_b64}");
        let mut sig = vec![0u8; self.key_pair.public_modulus_len()];
        self.key_pair
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                signing_input.as_bytes(),
                &mut sig,
            )
            .map_err(|_| std::io::Error::other("RSA signing failed"))?;
        Ok(format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(&sig)))
    }
}

fn default_claims(nonce: &str) -> Value {
    let now = Utc::now().timestamp();
    json!({
        "iss": "https://accounts.google.com",
        "aud": TEST_CLIENT_ID,
        "sub": "google-sub-12345",
        "email": "Alice.Example@Gmail.com",
        "email_verified": true,
        "nonce": nonce,
        "iat": now,
        "exp": now + 3600,
        "given_name": "Alice",
        "family_name": "Example",
        "picture": "https://lh3.googleusercontent.com/ignored-avatar",
    })
}

fn service_for_mock(server: &MockServer) -> TestResult<GoogleOAuthService> {
    let config = GoogleOAuthConfig {
        client_id: Some(TEST_CLIENT_ID.to_string()),
        client_secret: Some(TEST_CLIENT_SECRET.to_string()),
        token_url: format!("{}/token", server.uri()),
        jwks_url: format!("{}/jwks", server.uri()),
        guest_portal_url: Some("https://guest.example.com".to_string()),
        admin_base_url: Some("https://admin.example.com".to_string()),
        is_cloud: false,
    };
    Ok(GoogleOAuthService::new_with_config(
        config,
        TEST_JWT_SECRET,
    )?)
}

fn env_lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    move |key: &str| map.get(key).cloned()
}

#[test]
fn config_cloud_run_guard_and_portal_urls() -> TestResult {
    let local = GoogleOAuthConfig::from_env(env_lookup(&[
        ("GOOGLE_CLIENT_ID", "cid"),
        ("GOOGLE_CLIENT_SECRET", "csec"),
        ("GOOGLE_OAUTH_TOKEN_URL", "http://127.0.0.1:9999/token"),
    ]))?;
    assert_eq!(local.token_url, "http://127.0.0.1:9999/token");
    assert_eq!(local.jwks_url, DEFAULT_GOOGLE_JWKS_URL);
    assert_eq!(
        local.guest_portal_url.as_deref(),
        Some(LOCAL_GUEST_PORTAL_URL)
    );
    assert_eq!(local.admin_base_url.as_deref(), Some(LOCAL_ADMIN_BASE_URL));

    let dbg = format!("{local:?}");
    assert!(!dbg.contains("csec"));
    assert!(dbg.contains("[REDACTED]"));

    for cloud_marker in [("K_SERVICE", "user-api"), ("RUN_ENV", "Production")] {
        for override_key in [
            "GOOGLE_OAUTH_TOKEN_URL",
            "GOOGLE_JWKS_URL",
            "GOOGLE_OAUTH_AUTH_URL",
        ] {
            let err = GoogleOAuthConfig::from_env(env_lookup(&[
                cloud_marker,
                (override_key, "http://127.0.0.1:4444"),
            ]));
            assert!(
                matches!(err, Err(OAuthConfigError::TestOverrideInCloud(k)) if k == override_key),
                "expected cloud abort for {cloud_marker:?} + {override_key}"
            );
        }
    }

    let cloud = GoogleOAuthConfig::from_env(env_lookup(&[
        ("K_SERVICE", "user-api"),
        ("GOOGLE_CLIENT_ID", "cid"),
        ("GOOGLE_CLIENT_SECRET", "csec"),
        ("GUEST_PORTAL_URL", "https://guest.ourplaces.example///"),
    ]))?;
    assert_eq!(cloud.token_url, DEFAULT_GOOGLE_TOKEN_URL);
    assert_eq!(
        cloud.guest_portal_url.as_deref(),
        Some("https://guest.ourplaces.example")
    );
    assert_eq!(cloud.admin_base_url, None);

    let (_, _, guest_cb) = cloud.portal_credentials(PortalTarget::Guest)?;
    assert_eq!(
        guest_cb,
        "https://guest.ourplaces.example/auth/google/callback"
    );

    let admin_err = cloud.portal_credentials(PortalTarget::Admin);
    assert!(matches!(
        admin_err,
        Err(ApiError::OAuthServiceUnavailable {
            code: OAUTH_NOT_CONFIGURED,
            ..
        })
    ));

    Ok(())
}

#[test]
fn cache_control_max_age_clamping() {
    assert_eq!(parse_cache_control_max_age("public, max-age=18000"), 18_000);
    assert_eq!(parse_cache_control_max_age("public, max-age=10"), 300);
    assert_eq!(parse_cache_control_max_age("max-age=9999999"), 86_400);
    assert_eq!(parse_cache_control_max_age("no-cache"), 3_600);
}

#[test]
fn link_token_round_trip_and_rejections() -> TestResult {
    let uid = Uuid::now_v7();
    let tok = mint_link_token(
        TEST_JWT_SECRET,
        uid,
        "google-sub-1",
        "alice@example.com",
        PortalTarget::Guest,
    )?;

    let verified = verify_link_token(TEST_JWT_SECRET, &tok, PortalTarget::Guest)?;
    assert_eq!(verified.user_id, uid);
    assert_eq!(verified.subject, "google-sub-1");
    assert_eq!(verified.provider_email, "alice@example.com");
    assert_eq!(verified.portal, PortalTarget::Guest);

    let wrong_portal = verify_link_token(TEST_JWT_SECRET, &tok, PortalTarget::Admin);
    assert!(matches!(
        wrong_portal,
        Err(ApiError::OAuthUnauthorized {
            code: OAUTH_LINK_TOKEN_INVALID,
            ..
        })
    ));

    let wrong_secret = verify_link_token("different-secret", &tok, PortalTarget::Guest);
    assert!(matches!(
        wrong_secret,
        Err(ApiError::OAuthUnauthorized {
            code: OAUTH_LINK_TOKEN_INVALID,
            ..
        })
    ));

    let empty = verify_link_token(TEST_JWT_SECRET, "  ", PortalTarget::Guest);
    assert!(matches!(
        empty,
        Err(ApiError::OAuthUnauthorized {
            code: OAUTH_LINK_TOKEN_INVALID,
            ..
        })
    ));

    Ok(())
}

#[tokio::test]
async fn startup_does_zero_network_calls_and_happy_path_verifies() -> TestResult {
    let server = MockServer::start().await;
    let key = TestRsaKey::generate("kid-1")?;
    let svc = service_for_mock(&server)?;

    let received_at_startup = server.received_requests().await.unwrap_or_default();
    assert!(received_at_startup.is_empty());

    let id_token = key.sign_jwt(
        &json!({ "alg": "RS256", "typ": "JWT", "kid": "kid-1" }),
        &default_claims("nonce-abc"),
    )?;

    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id_token": id_token,
            "access_token": "secret-access-token",
            "token_type": "Bearer"
        })))
        .expect(1)
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/jwks"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Cache-Control", "public, max-age=1800")
                .set_body_json(json!({ "keys": [key.jwk_json()] })),
        )
        .expect(1)
        .mount(&server)
        .await;

    let claims = svc
        .exchange_and_verify(
            "auth-code",
            "pkce-verifier",
            "nonce-abc",
            PortalTarget::Guest,
        )
        .await?;
    assert_eq!(claims.subject, "google-sub-12345");
    assert_eq!(claims.email, "alice.example@gmail.com");
    assert_eq!(claims.first_name, "Alice");
    assert_eq!(claims.last_name, "Example");

    Ok(())
}

#[tokio::test]
async fn token_endpoint_errors_redirect_and_oversized_body() -> TestResult {
    let server = MockServer::start().await;
    let svc = service_for_mock(&server)?;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_grant",
            "error_description": "Code was already redeemed."
        })))
        .mount(&server)
        .await;

    let res = svc
        .exchange_and_verify("used-code", "verifier", "nonce", PortalTarget::Guest)
        .await;
    assert!(matches!(
        res,
        Err(ApiError::OAuthUnauthorized {
            code: OAUTH_CODE_INVALID_OR_EXPIRED,
            ..
        })
    ));

    let server_500 = MockServer::start().await;
    let svc_500 = service_for_mock(&server_500)?;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream error"))
        .mount(&server_500)
        .await;

    let res_500 = svc_500
        .exchange_and_verify("code", "verifier", "nonce", PortalTarget::Guest)
        .await;
    assert!(matches!(
        res_500,
        Err(ApiError::OAuthBadGateway {
            code: OAUTH_TOKEN_EXCHANGE_FAILED,
            ..
        })
    ));

    let server_302 = MockServer::start().await;
    let svc_302 = service_for_mock(&server_302)?;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(302).insert_header("Location", "https://evil.example"))
        .mount(&server_302)
        .await;

    let res_302 = svc_302
        .exchange_and_verify("code", "verifier", "nonce", PortalTarget::Guest)
        .await;
    assert!(matches!(
        res_302,
        Err(ApiError::OAuthBadGateway {
            code: OAUTH_TOKEN_EXCHANGE_FAILED,
            ..
        })
    ));

    let server_big = MockServer::start().await;
    let svc_big = service_for_mock(&server_big)?;
    let oversized = "x".repeat(260 * 1024);
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_string(oversized))
        .mount(&server_big)
        .await;

    let res_big = svc_big
        .exchange_and_verify("code", "verifier", "nonce", PortalTarget::Guest)
        .await;
    assert!(matches!(
        res_big,
        Err(ApiError::OAuthBadGateway {
            code: OAUTH_TOKEN_EXCHANGE_FAILED,
            ..
        })
    ));

    Ok(())
}

#[tokio::test]
async fn jwks_missing_kid_rotation_cooldown_backoff_and_stale_retention() -> TestResult {
    let server_no_kid = MockServer::start().await;
    let key1 = TestRsaKey::generate("kid-1")?;
    let svc_no_kid = service_for_mock(&server_no_kid)?;
    let no_kid_token = key1.sign_jwt(
        &json!({ "alg": "RS256", "typ": "JWT" }),
        &default_claims("n1"),
    )?;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id_token": no_kid_token })))
        .mount(&server_no_kid)
        .await;
    Mock::given(method("GET"))
        .and(path("/jwks"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "keys": [key1.jwk_json()] })),
        )
        .expect(0)
        .mount(&server_no_kid)
        .await;

    let no_kid_res = svc_no_kid
        .exchange_and_verify("c", "v", "n1", PortalTarget::Guest)
        .await;
    assert!(matches!(
        no_kid_res,
        Err(ApiError::OAuthUnauthorized {
            code: OAUTH_INVALID_ID_TOKEN,
            ..
        })
    ));

    let server_backoff = MockServer::start().await;
    let svc_backoff = service_for_mock(&server_backoff)?;
    let tok1 = key1.sign_jwt(
        &json!({ "alg": "RS256", "typ": "JWT", "kid": "kid-1" }),
        &default_claims("n2"),
    )?;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id_token": tok1 })))
        .mount(&server_backoff)
        .await;
    Mock::given(method("GET"))
        .and(path("/jwks"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server_backoff)
        .await;

    assert!(matches!(
        svc_backoff
            .exchange_and_verify("c", "v", "n2", PortalTarget::Guest)
            .await,
        Err(ApiError::OAuthBadGateway {
            code: OAUTH_TOKEN_EXCHANGE_FAILED,
            ..
        })
    ));
    assert!(matches!(
        svc_backoff
            .exchange_and_verify("c", "v", "n2", PortalTarget::Guest)
            .await,
        Err(ApiError::OAuthBadGateway {
            code: OAUTH_TOKEN_EXCHANGE_FAILED,
            ..
        })
    ));

    server_backoff.reset().await;
    svc_backoff
        .jwks_cache()
        .test_rewind_timers(false, Some(Duration::from_secs(6)))
        .await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id_token": tok1 })))
        .mount(&server_backoff)
        .await;
    Mock::given(method("GET"))
        .and(path("/jwks"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "keys": [key1.jwk_json()] })),
        )
        .expect(1)
        .mount(&server_backoff)
        .await;
    svc_backoff
        .exchange_and_verify("c", "v", "n2", PortalTarget::Guest)
        .await?;

    let key2 = TestRsaKey::generate("kid-2")?;
    let tok2 = key2.sign_jwt(
        &json!({ "alg": "RS256", "typ": "JWT", "kid": "kid-2" }),
        &default_claims("n3"),
    )?;
    server_backoff.reset().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id_token": tok2 })))
        .mount(&server_backoff)
        .await;
    Mock::given(method("GET"))
        .and(path("/jwks"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "keys": [key2.jwk_json()] })),
        )
        .expect(0)
        .mount(&server_backoff)
        .await;
    assert!(matches!(
        svc_backoff
            .exchange_and_verify("c", "v", "n3", PortalTarget::Guest)
            .await,
        Err(ApiError::OAuthUnauthorized {
            code: OAUTH_INVALID_ID_TOKEN,
            ..
        })
    ));

    svc_backoff
        .jwks_cache()
        .test_rewind_timers(false, Some(Duration::from_secs(61)))
        .await;
    server_backoff.reset().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id_token": tok2 })))
        .mount(&server_backoff)
        .await;
    Mock::given(method("GET"))
        .and(path("/jwks"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "keys": [key2.jwk_json()] })),
        )
        .expect(1)
        .mount(&server_backoff)
        .await;
    svc_backoff
        .exchange_and_verify("c", "v", "n3", PortalTarget::Guest)
        .await?;

    svc_backoff
        .jwks_cache()
        .test_rewind_timers(true, Some(Duration::from_secs(61)))
        .await;
    server_backoff.reset().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id_token": tok2 })))
        .mount(&server_backoff)
        .await;
    Mock::given(method("GET"))
        .and(path("/jwks"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server_backoff)
        .await;
    svc_backoff
        .exchange_and_verify("c", "v", "n3", PortalTarget::Guest)
        .await?;

    Ok(())
}

#[tokio::test]
async fn id_token_claim_validation_rejections() -> TestResult {
    let server = MockServer::start().await;
    let key = TestRsaKey::generate("kid-claims")?;
    let svc = service_for_mock(&server)?;

    let now = Utc::now().timestamp();
    let header = json!({ "alg": "RS256", "typ": "JWT", "kid": "kid-claims" });

    let cases: Vec<(&str, Value, &str)> = vec![
        (
            "wrong issuer",
            {
                let mut c = default_claims("nonce-ok");
                c["iss"] = json!("https://evil.example.com");
                c
            },
            OAUTH_INVALID_ID_TOKEN,
        ),
        (
            "wrong audience",
            {
                let mut c = default_claims("nonce-ok");
                c["aud"] = json!("other-client-id");
                c
            },
            OAUTH_INVALID_ID_TOKEN,
        ),
        (
            "expired token",
            {
                let mut c = default_claims("nonce-ok");
                c["exp"] = json!(now - 120);
                c
            },
            OAUTH_INVALID_ID_TOKEN,
        ),
        (
            "future nbf",
            {
                let mut c = default_claims("nonce-ok");
                c["nbf"] = json!(now + 3600);
                c
            },
            OAUTH_INVALID_ID_TOKEN,
        ),
        (
            "future iat beyond 300s",
            {
                let mut c = default_claims("nonce-ok");
                c["iat"] = json!(now + 600);
                c
            },
            OAUTH_INVALID_ID_TOKEN,
        ),
        (
            "wrong nonce",
            default_claims("wrong-nonce"),
            OAUTH_INVALID_ID_TOKEN,
        ),
        (
            "unverified email",
            {
                let mut c = default_claims("nonce-ok");
                c["email_verified"] = json!(false);
                c
            },
            OAUTH_EMAIL_UNVERIFIED,
        ),
        (
            "empty sub",
            {
                let mut c = default_claims("nonce-ok");
                c["sub"] = json!("   ");
                c
            },
            OAUTH_INVALID_ID_TOKEN,
        ),
    ];

    for (label, claims, expected_code) in cases {
        let token = key.sign_jwt(&header, &claims)?;
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/jwks"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "keys": [key.jwk_json()] })),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id_token": token })))
            .mount(&server)
            .await;

        let err = svc
            .exchange_and_verify("code", "verifier", "nonce-ok", PortalTarget::Guest)
            .await;
        assert!(
            matches!(err, Err(ApiError::OAuthUnauthorized { code, .. }) if code == expected_code),
            "case '{label}' expected {expected_code}, got {err:?}"
        );
    }

    Ok(())
}
