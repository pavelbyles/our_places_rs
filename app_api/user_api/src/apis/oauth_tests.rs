//! Integration tests for `/api/v1/users/oauth/google/*`, `/api/v1/users/me/*`, and
//! mixed-case registration advisory locking.

use std::env;
use std::path::Path;

use actix_web::{App, test, web};
use chrono::Utc;
use common::oauth::{
    OAUTH_ACCOUNT_NOT_ELIGIBLE, OAUTH_ADMIN_ACCOUNT_REQUIRED, OAUTH_IDENTITY_ALREADY_LINKED,
    OAUTH_LINK_TOKEN_INVALID, OAUTH_PROVIDER_ALREADY_LINKED, OAuthExchangeResponse, OAuthProvider,
    PortalTarget,
};
use db_core::action_token::locked_password_sentinel;
use db_core::models::{NewUser, UserRole};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx_db_tester::TestPg;
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::configure_routes;
use super::tests::{DATABASE_URL_ENV, get_test_settings};
use crate::oauth::config::GoogleOAuthConfig;
use crate::oauth::google::GoogleOAuthService;
use crate::oauth::tests::{TEST_CLIENT_ID, TEST_CLIENT_SECRET, TEST_JWT_SECRET, TestRsaKey};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn setup_oauth_test()
-> TestResult<(TestPg, PgPool, MockServer, TestRsaKey, GoogleOAuthService)> {
    dotenvy::dotenv().ok();
    let db_url = env::var(DATABASE_URL_ENV)?;
    let tdb = TestPg::new(db_url, Path::new("../../db_core/migrations"));
    let pool = tdb.get_pool().await;
    let server = MockServer::start().await;
    let rsa_key = TestRsaKey::generate("kid-api-1")?;
    let svc = GoogleOAuthService::new_with_config(
        GoogleOAuthConfig {
            client_id: Some(TEST_CLIENT_ID.to_string()),
            client_secret: Some(TEST_CLIENT_SECRET.to_string()),
            token_url: format!("{}/token", server.uri()),
            jwks_url: format!("{}/jwks", server.uri()),
            guest_portal_url: Some("https://guest.example.com".to_string()),
            admin_base_url: Some("https://admin.example.com".to_string()),
            is_cloud: false,
        },
        TEST_JWT_SECRET,
    )?;

    Mock::given(method("GET"))
        .and(path("/jwks"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Cache-Control", "public, max-age=3600")
                .set_body_json(json!({ "keys": [rsa_key.jwk_json()] })),
        )
        .mount(&server)
        .await;

    Ok((tdb, pool, server, rsa_key, svc))
}

async fn mount_google_id_token(
    server: &MockServer,
    rsa_key: &TestRsaKey,
    sub: &str,
    email: &str,
    nonce: &str,
    given_name: Option<&str>,
    family_name: Option<&str>,
) -> TestResult {
    let now = Utc::now().timestamp();
    let id_token = rsa_key.sign_jwt(
        &json!({ "alg": "RS256", "typ": "JWT", "kid": "kid-api-1" }),
        &json!({
            "iss": "https://accounts.google.com",
            "aud": TEST_CLIENT_ID,
            "sub": sub,
            "email": email,
            "email_verified": true,
            "nonce": nonce,
            "iat": now,
            "exp": now + 3600,
            "given_name": given_name,
            "family_name": family_name,
            "picture": "https://lh3.googleusercontent.com/should-be-ignored",
        }),
    )?;

    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id_token": id_token,
            "token_type": "Bearer"
        })))
        .mount(server)
        .await;

    Ok(())
}

async fn seed_user(
    pool: &PgPool,
    email: &str,
    password_hash: &str,
    is_active: bool,
    is_verified: bool,
    roles: Vec<UserRole>,
) -> TestResult<Uuid> {
    let new_user = NewUser {
        id: Uuid::now_v7(),
        email: email.to_string(),
        password_hash: password_hash.to_string(),
        first_name: "Seed".to_string(),
        last_name: "User".to_string(),
        phone_number: None,
        is_active,
        is_verified,
        verification_code: None,
        verification_code_expires_at: None,
        attributes: json!({}),
        roles: Some(roles),
        default_currency: "USD".to_string(),
        preferred_locale: None,
    };
    let created = db_core::user::create_user(pool, &new_user).await?;
    Ok(created.id)
}

#[actix_web::test]
async fn oauth_exchange_first_time_guest_and_sub_resolution_ignores_email_change() -> TestResult {
    let (_tdb, pool, server, rsa_key, svc) = setup_oauth_test().await?;
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(pool.clone()))
            .app_data(web::Data::new(get_test_settings()))
            .app_data(web::Data::new(svc))
            .configure(configure_routes),
    )
    .await;

    mount_google_id_token(
        &server,
        &rsa_key,
        "google-sub-guest-1",
        "First.Guest@Example.com",
        "nonce-1",
        Some("Mononym"),
        None,
    )
    .await?;

    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/oauth/google/exchange")
            .set_json(json!({
                "code": "code-1",
                "code_verifier": "verifier-1",
                "nonce": "nonce-1",
                "portal": "guest",
                "preferred_locale": "fr"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body: OAuthExchangeResponse = test::read_body_json(resp).await;
    let user = match body {
        OAuthExchangeResponse::Authenticated { user } => user,
        other => return Err(format!("expected Authenticated, got {other:?}").into()),
    };
    assert_eq!(user.email, "first.guest@example.com");
    assert_eq!(user.first_name, "Mononym");
    assert_eq!(user.last_name, "");
    assert_eq!(user.preferred_locale.as_deref(), Some("fr"));
    assert!(user.is_verified);

    // Booker profile row exists and password_hash is locked sentinel
    let bp_count =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM booker_profiles WHERE user_id = $1")
            .bind(user.id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(bp_count, 1);

    let stored = db_core::user::get_user_by_id(&pool, user.id).await?;
    assert!(db_core::action_token::is_password_pending(
        &stored.password_hash
    ));

    // User changes primary email on Google; same `sub` still resolves the same Our Places user
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/jwks"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "keys": [rsa_key.jwk_json()] })),
        )
        .mount(&server)
        .await;
    mount_google_id_token(
        &server,
        &rsa_key,
        "google-sub-guest-1",
        "new-google-email@example.com",
        "nonce-2",
        Some("Changed"),
        Some("Name"),
    )
    .await?;

    let resp2 = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/oauth/google/exchange")
            .set_json(json!({
                "code": "code-2",
                "code_verifier": "verifier-2",
                "nonce": "nonce-2",
                "portal": "guest"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(resp2.status(), 200);
    let body2: OAuthExchangeResponse = test::read_body_json(resp2).await;
    let user2 = match body2 {
        OAuthExchangeResponse::Authenticated { user } => user,
        other => return Err(format!("expected Authenticated, got {other:?}").into()),
    };
    assert_eq!(user2.id, user.id);

    Ok(())
}

#[actix_web::test]
async fn oauth_exchange_verified_password_interstitial_and_admin_gates() -> TestResult {
    let (_tdb, pool, server, rsa_key, svc) = setup_oauth_test().await?;

    let real_hash = tokio::task::spawn_blocking(|| bcrypt::hash("SecretPass123!", 4)).await??;
    let verified_booker = seed_user(
        &pool,
        "verified.booker@example.com",
        &real_hash,
        true,
        true,
        vec![UserRole::Booker],
    )
    .await?;
    let verified_staff = seed_user(
        &pool,
        "staff.user@example.com",
        &real_hash,
        true,
        true,
        vec![UserRole::Staff],
    )
    .await?;
    let locked_unlinked_staff = seed_user(
        &pool,
        "invited.staff@example.com",
        &locked_password_sentinel(),
        true,
        true,
        vec![UserRole::Staff],
    )
    .await?;
    let locked_linked_guest = seed_user(
        &pool,
        "linked.locked@example.com",
        &locked_password_sentinel(),
        true,
        true,
        vec![UserRole::Booker],
    )
    .await?;
    let mut tx = pool.begin().await?;
    db_core::user_identity::link_identity_conn(
        &mut tx,
        locked_linked_guest,
        common::oauth::OAuthProvider::Google,
        "sub-existing-linked",
        Some("linked.locked@example.com"),
    )
    .await?;
    tx.commit().await?;

    let svc = web::Data::new(svc);
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(pool.clone()))
            .app_data(web::Data::new(get_test_settings()))
            .app_data(svc.clone())
            .configure(configure_routes),
    )
    .await;

    // 1. Admin login with verified booker rejects 403 OAUTH_ADMIN_ACCOUNT_REQUIRED BEFORE link_token
    mount_google_id_token(
        &server,
        &rsa_key,
        "sub-b1",
        "verified.booker@example.com",
        "n1",
        None,
        None,
    )
    .await?;
    let resp_admin_booker = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/oauth/google/exchange")
            .set_json(json!({
                "code": "c1",
                "code_verifier": "v1",
                "nonce": "n1",
                "portal": "admin"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(resp_admin_booker.status(), 403);
    let err_json: Value = test::read_body_json(resp_admin_booker).await;
    assert_eq!(err_json["code"], OAUTH_ADMIN_ACCOUNT_REQUIRED);

    // 2. Guest login with verified booker mints valid 5m link_token
    let resp_guest_booker = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/oauth/google/exchange")
            .set_json(json!({
                "code": "c1",
                "code_verifier": "v1",
                "nonce": "n1",
                "portal": "guest"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(resp_guest_booker.status(), 200);
    let body_link: OAuthExchangeResponse = test::read_body_json(resp_guest_booker).await;
    match body_link {
        OAuthExchangeResponse::LinkConfirmationRequired { link_token, email } => {
            assert_eq!(email, "verified.booker@example.com");
            let claims = svc.verify_link_token(&link_token, PortalTarget::Guest)?;
            assert_eq!(claims.user_id, verified_booker);
        }
        other => return Err(format!("expected LinkConfirmationRequired, got {other:?}").into()),
    }

    // 3. Admin login with verified staff with password mints Admin link_token
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/jwks"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "keys": [rsa_key.jwk_json()] })),
        )
        .mount(&server)
        .await;
    mount_google_id_token(
        &server,
        &rsa_key,
        "sub-staff",
        "staff.user@example.com",
        "n2",
        None,
        None,
    )
    .await?;
    let resp_staff = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/oauth/google/exchange")
            .set_json(json!({
                "code": "c2",
                "code_verifier": "v2",
                "nonce": "n2",
                "portal": "admin"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(resp_staff.status(), 200);
    let staff_link: OAuthExchangeResponse = test::read_body_json(resp_staff).await;
    match staff_link {
        OAuthExchangeResponse::LinkConfirmationRequired { link_token, .. } => {
            let claims = svc.verify_link_token(&link_token, PortalTarget::Admin)?;
            assert_eq!(claims.user_id, verified_staff);
        }
        other => return Err(format!("expected LinkConfirmationRequired, got {other:?}").into()),
    }

    // 4. Verified !locked! unlinked invited staff -> 403 OAUTH_ACCOUNT_NOT_ELIGIBLE (no link_token)
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/jwks"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "keys": [rsa_key.jwk_json()] })),
        )
        .mount(&server)
        .await;
    mount_google_id_token(
        &server,
        &rsa_key,
        "sub-inv-staff",
        "invited.staff@example.com",
        "n3",
        None,
        None,
    )
    .await?;
    let resp_locked_staff = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/oauth/google/exchange")
            .set_json(json!({
                "code": "c3",
                "code_verifier": "v3",
                "nonce": "n3",
                "portal": "admin"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(resp_locked_staff.status(), 403);
    let err_locked: Value = test::read_body_json(resp_locked_staff).await;
    assert_eq!(err_locked["code"], OAUTH_ACCOUNT_NOT_ELIGIBLE);
    let _ = locked_unlinked_staff;

    // 5. Verified !locked! user already linked to another Google sub hitting email lookup -> 409
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/jwks"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "keys": [rsa_key.jwk_json()] })),
        )
        .mount(&server)
        .await;
    mount_google_id_token(
        &server,
        &rsa_key,
        "sub-different-google",
        "linked.locked@example.com",
        "n4",
        None,
        None,
    )
    .await?;
    let resp_dup_provider = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/oauth/google/exchange")
            .set_json(json!({
                "code": "c4",
                "code_verifier": "v4",
                "nonce": "n4",
                "portal": "guest"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(resp_dup_provider.status(), 409);
    let err_dup: Value = test::read_body_json(resp_dup_provider).await;
    assert_eq!(err_dup["code"], OAUTH_PROVIDER_ALREADY_LINKED);

    // 6. Unknown email on Admin portal -> 403 OAUTH_ADMIN_ACCOUNT_REQUIRED (no auto-registration)
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/jwks"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "keys": [rsa_key.jwk_json()] })),
        )
        .mount(&server)
        .await;
    mount_google_id_token(
        &server,
        &rsa_key,
        "sub-stranger",
        "stranger@example.com",
        "n5",
        None,
        None,
    )
    .await?;
    let resp_unknown_admin = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/oauth/google/exchange")
            .set_json(json!({
                "code": "c5",
                "code_verifier": "v5",
                "nonce": "n5",
                "portal": "admin"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(resp_unknown_admin.status(), 403);
    assert!(
        db_core::user::get_user_by_email_ci(&pool, "stranger@example.com")
            .await?
            .is_none()
    );

    Ok(())
}

#[actix_web::test]
async fn oauth_exchange_unverified_booker_converts_and_unverified_staff_rejected() -> TestResult {
    let (_tdb, pool, server, rsa_key, svc) = setup_oauth_test().await?;

    let unverified_booker = seed_user(
        &pool,
        "pending.booker@example.com",
        "old-attacker-hash",
        true,
        false,
        vec![UserRole::Booker],
    )
    .await?;
    let _unverified_staff = seed_user(
        &pool,
        "pending.staff@example.com",
        "staff-hash",
        true,
        false,
        vec![UserRole::Staff],
    )
    .await?;

    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(pool.clone()))
            .app_data(web::Data::new(get_test_settings()))
            .app_data(web::Data::new(svc))
            .configure(configure_routes),
    )
    .await;

    // Guest login converts unverified booker cleanly
    mount_google_id_token(
        &server,
        &rsa_key,
        "sub-conv-1",
        "pending.booker@example.com",
        "n-conv",
        Some("Converted"),
        Some("Booker"),
    )
    .await?;

    let resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/oauth/google/exchange")
            .set_json(json!({
                "code": "c-conv",
                "code_verifier": "v-conv",
                "nonce": "n-conv",
                "portal": "guest"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body: OAuthExchangeResponse = test::read_body_json(resp).await;
    let user = match body {
        OAuthExchangeResponse::Authenticated { user } => user,
        other => return Err(format!("expected Authenticated, got {other:?}").into()),
    };
    assert_eq!(user.id, unverified_booker);
    assert_eq!(user.first_name, "Converted");
    assert!(user.is_verified);

    // Unverified staff on Guest portal is rejected (403 OAUTH_ACCOUNT_NOT_ELIGIBLE)
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/jwks"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "keys": [rsa_key.jwk_json()] })),
        )
        .mount(&server)
        .await;
    mount_google_id_token(
        &server,
        &rsa_key,
        "sub-conv-staff",
        "pending.staff@example.com",
        "n-staff",
        None,
        None,
    )
    .await?;

    let resp_staff = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/oauth/google/exchange")
            .set_json(json!({
                "code": "c-s",
                "code_verifier": "v-s",
                "nonce": "n-staff",
                "portal": "guest"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(resp_staff.status(), 403);
    let err: Value = test::read_body_json(resp_staff).await;
    assert_eq!(err["code"], OAUTH_ACCOUNT_NOT_ELIGIBLE);

    Ok(())
}

#[actix_web::test]
async fn oauth_exchange_concurrent_mixed_case_registration_vs_google_signup() -> TestResult {
    let (_tdb, pool, server, rsa_key, svc) = setup_oauth_test().await?;
    mount_google_id_token(
        &server,
        &rsa_key,
        "sub-race-1",
        "race.case@example.com",
        "n-race",
        Some("Race"),
        Some("User"),
    )
    .await?;

    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(pool.clone()))
            .app_data(web::Data::new(get_test_settings()))
            .app_data(web::Data::new(svc))
            .configure(configure_routes),
    )
    .await;

    let reg_req = test::TestRequest::post()
        .uri("/api/v1/users")
        .set_json(json!({
            "email": "Race.Case@Example.com",
            "password": "Password123!",
            "first_name": "Mixed",
            "last_name": "Case",
            "is_active": true,
            "roles": ["booker"],
            "booker_profile": { "loyalty": {} }
        }))
        .to_request();

    let oauth_req = test::TestRequest::post()
        .uri("/api/v1/users/oauth/google/exchange")
        .set_json(json!({
            "code": "c-race",
            "code_verifier": "v-race",
            "nonce": "n-race",
            "portal": "guest"
        }))
        .to_request();

    let (reg_resp, oauth_resp) = tokio::join!(
        test::call_service(&app, reg_req),
        test::call_service(&app, oauth_req)
    );

    assert!(
        reg_resp.status().is_success() || oauth_resp.status().is_success(),
        "at least one concurrent registration must succeed (reg={}, oauth={})",
        reg_resp.status(),
        oauth_resp.status()
    );

    let count = sqlx::query_scalar::<_, i64>(
        r#"SELECT COUNT(*) FROM "user" WHERE LOWER(email) = 'race.case@example.com'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        count, 1,
        "advisory lock must guarantee exactly one user row"
    );

    Ok(())
}

#[actix_web::test]
async fn oauth_link_confirm_happy_idempotent_and_error_paths() -> TestResult {
    let (_tdb, pool, _server, _rsa_key, svc) = setup_oauth_test().await?;
    let hash = tokio::task::spawn_blocking(|| bcrypt::hash("CorrectPass123!", 4)).await??;

    let user_a = seed_user(
        &pool,
        "confirm.a@example.com",
        &hash,
        true,
        true,
        vec![UserRole::Booker],
    )
    .await?;
    let user_b = seed_user(
        &pool,
        "confirm.b@example.com",
        &hash,
        true,
        true,
        vec![UserRole::Host],
    )
    .await?;
    let locked_user = seed_user(
        &pool,
        "confirm.locked@example.com",
        &locked_password_sentinel(),
        true,
        true,
        vec![UserRole::Booker],
    )
    .await?;

    let svc_data = web::Data::new(svc);
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(pool.clone()))
            .app_data(web::Data::new(get_test_settings()))
            .app_data(svc_data.clone())
            .configure(configure_routes),
    )
    .await;

    let link_a = svc_data.mint_link_token(
        user_a,
        "sub-confirm-a",
        "confirm.a@example.com",
        PortalTarget::Guest,
    )?;

    // Wrong password -> 401 INVALID_CREDENTIALS and does not link
    let bad_pw_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/oauth/google/link-confirm")
            .set_json(json!({
                "link_token": link_a,
                "password": "WrongPassword!",
                "portal": "guest"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(bad_pw_resp.status(), 401);
    let bad_pw_body: Value = test::read_body_json(bad_pw_resp).await;
    assert_eq!(bad_pw_body["code"], "INVALID_CREDENTIALS");

    // Wrong portal -> 401 OAUTH_LINK_TOKEN_INVALID
    let wrong_portal_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/oauth/google/link-confirm")
            .set_json(json!({
                "link_token": link_a,
                "password": "CorrectPass123!",
                "portal": "admin"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(wrong_portal_resp.status(), 401);
    let wrong_portal_body: Value = test::read_body_json(wrong_portal_resp).await;
    assert_eq!(wrong_portal_body["code"], OAUTH_LINK_TOKEN_INVALID);

    // Locked account cannot use link-confirm -> 403 OAUTH_ACCOUNT_NOT_ELIGIBLE
    let link_locked = svc_data.mint_link_token(
        locked_user,
        "sub-confirm-locked",
        "confirm.locked@example.com",
        PortalTarget::Guest,
    )?;
    let locked_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/oauth/google/link-confirm")
            .set_json(json!({
                "link_token": link_locked,
                "password": "CorrectPass123!",
                "portal": "guest"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(locked_resp.status(), 403);
    let locked_body: Value = test::read_body_json(locked_resp).await;
    assert_eq!(locked_body["code"], OAUTH_ACCOUNT_NOT_ELIGIBLE);

    // Happy path confirms link and returns common::models::UserResponse
    let ok_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/oauth/google/link-confirm")
            .set_json(json!({
                "link_token": link_a,
                "password": "CorrectPass123!",
                "portal": "guest"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(ok_resp.status(), 200);
    let ok_user: common::models::UserResponse = test::read_body_json(ok_resp).await;
    assert_eq!(ok_user.id, user_a);

    // Idempotent self-relink (same user, same subject) succeeds 200 without 25P02
    let idem_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/oauth/google/link-confirm")
            .set_json(json!({
                "link_token": link_a,
                "password": "CorrectPass123!",
                "portal": "guest"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(idem_resp.status(), 200);

    // Different subject for already-linked user_a -> 409 OAUTH_PROVIDER_ALREADY_LINKED
    let link_a_other_sub = svc_data.mint_link_token(
        user_a,
        "sub-confirm-other",
        "confirm.a@example.com",
        PortalTarget::Guest,
    )?;
    let dup_provider_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/oauth/google/link-confirm")
            .set_json(json!({
                "link_token": link_a_other_sub,
                "password": "CorrectPass123!",
                "portal": "guest"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(dup_provider_resp.status(), 409);
    let dup_provider_body: Value = test::read_body_json(dup_provider_resp).await;
    assert_eq!(dup_provider_body["code"], OAUTH_PROVIDER_ALREADY_LINKED);

    // Different user_b attempting to link already-owned subject `sub-confirm-a` -> 409 OAUTH_IDENTITY_ALREADY_LINKED
    let link_b_stolen_sub = svc_data.mint_link_token(
        user_b,
        "sub-confirm-a",
        "confirm.b@example.com",
        PortalTarget::Admin,
    )?;
    let dup_identity_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/oauth/google/link-confirm")
            .set_json(json!({
                "link_token": link_b_stolen_sub,
                "password": "CorrectPass123!",
                "portal": "admin"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(dup_identity_resp.status(), 409);
    let dup_identity_body: Value = test::read_body_json(dup_identity_resp).await;
    assert_eq!(dup_identity_body["code"], OAUTH_IDENTITY_ALREADY_LINKED);

    // Clean check that identity belongs solely to user_a
    let owner = db_core::user_identity::find_user_by_identity(
        &pool,
        OAuthProvider::Google,
        "sub-confirm-a",
    )
    .await?;
    assert_eq!(owner.map(|(u, _)| u.id), Some(user_a));

    Ok(())
}

#[actix_web::test]
async fn oauth_me_identities_link_unlink_conflicts_and_race() -> TestResult {
    let (_tdb, pool, server, rsa_key, svc) = setup_oauth_test().await?;
    let hash = tokio::task::spawn_blocking(|| bcrypt::hash("UserPass123!", 4)).await??;

    let pw_user = seed_user(
        &pool,
        "me.pw@example.com",
        &hash,
        true,
        true,
        vec![UserRole::Booker],
    )
    .await?;
    let second_user = seed_user(
        &pool,
        "me.second@example.com",
        &hash,
        true,
        true,
        vec![UserRole::Booker],
    )
    .await?;
    let locked_user = seed_user(
        &pool,
        "me.locked@example.com",
        &locked_password_sentinel(),
        true,
        true,
        vec![UserRole::Booker],
    )
    .await?;
    let inactive_user = seed_user(
        &pool,
        "me.inactive@example.com",
        &hash,
        false,
        true,
        vec![UserRole::Booker],
    )
    .await?;

    let mut tx = pool.begin().await?;
    db_core::user_identity::link_identity_conn(
        &mut tx,
        locked_user,
        OAuthProvider::Google,
        "sub-locked-me",
        Some("me.locked@example.com"),
    )
    .await?;
    tx.commit().await?;

    let svc_data = web::Data::new(svc);
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(pool.clone()))
            .app_data(web::Data::new(get_test_settings()))
            .app_data(svc_data)
            .configure(configure_routes),
    )
    .await;

    // 1. Missing Bearer token -> 401
    let unauth_resp = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/api/v1/users/me/identities")
            .to_request(),
    )
    .await;
    assert_eq!(unauth_resp.status(), 401);

    // 2. Inactive user -> 401
    let inactive_jwt = api_core::auth::generate_test_jwt(inactive_user);
    let inactive_resp = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/api/v1/users/me/identities")
            .insert_header(("Authorization", format!("Bearer {inactive_jwt}")))
            .to_request(),
    )
    .await;
    assert_eq!(inactive_resp.status(), 401);

    // 3. Initial GET /me/identities for password user -> has_password = true, empty list
    let pw_jwt = api_core::auth::generate_test_jwt(pw_user);
    let list_resp = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/api/v1/users/me/identities")
            .insert_header(("Authorization", format!("Bearer {pw_jwt}")))
            .to_request(),
    )
    .await;
    assert_eq!(list_resp.status(), 200);
    let list_body: common::oauth::AccountIdentitiesResponse = test::read_body_json(list_resp).await;
    assert!(list_body.has_password);
    assert!(list_body.identities.is_empty());

    // 4. Link Google with a completely different Google email -> 200 LinkedIdentitySummary
    mount_google_id_token(
        &server,
        &rsa_key,
        "sub-pw-linked",
        "personal.gmail@gmail.com",
        "nonce-me-1",
        None,
        None,
    )
    .await?;
    let link_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/me/identities/google/link")
            .insert_header(("Authorization", format!("Bearer {pw_jwt}")))
            .set_json(json!({
                "code": "c-me-1",
                "code_verifier": "v-me-1",
                "nonce": "nonce-me-1",
                "portal": "guest"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(link_resp.status(), 200);
    let linked_summary: common::oauth::LinkedIdentitySummary =
        test::read_body_json(link_resp).await;
    assert_eq!(linked_summary.provider, OAuthProvider::Google);
    assert_eq!(
        linked_summary.provider_email.as_deref(),
        Some("personal.gmail@gmail.com")
    );

    // 5. Second user attempting to link same Google subject -> 409 OAUTH_IDENTITY_ALREADY_LINKED
    let second_jwt = api_core::auth::generate_test_jwt(second_user);
    let conflict_id_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/me/identities/google/link")
            .insert_header(("Authorization", format!("Bearer {second_jwt}")))
            .set_json(json!({
                "code": "c-me-1",
                "code_verifier": "v-me-1",
                "nonce": "nonce-me-1",
                "portal": "guest"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(conflict_id_resp.status(), 409);
    let conflict_id_body: Value = test::read_body_json(conflict_id_resp).await;
    assert_eq!(conflict_id_body["code"], OAUTH_IDENTITY_ALREADY_LINKED);

    // 6. Same user attempting to link a different Google subject -> 409 OAUTH_PROVIDER_ALREADY_LINKED
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/jwks"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "keys": [rsa_key.jwk_json()] })),
        )
        .mount(&server)
        .await;
    mount_google_id_token(
        &server,
        &rsa_key,
        "sub-other-google",
        "other.gmail@gmail.com",
        "nonce-me-2",
        None,
        None,
    )
    .await?;
    let conflict_prov_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/me/identities/google/link")
            .insert_header(("Authorization", format!("Bearer {pw_jwt}")))
            .set_json(json!({
                "code": "c-me-2",
                "code_verifier": "v-me-2",
                "nonce": "nonce-me-2",
                "portal": "guest"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(conflict_prov_resp.status(), 409);
    let conflict_prov_body: Value = test::read_body_json(conflict_prov_resp).await;
    assert_eq!(conflict_prov_body["code"], OAUTH_PROVIDER_ALREADY_LINKED);

    // 7. DELETE /me/identities validation & errors: 400 unsupported, 404 unlinked, 409 last auth
    let bad_prov = test::call_service(
        &app,
        test::TestRequest::delete()
            .uri("/api/v1/users/me/identities/github")
            .insert_header(("Authorization", format!("Bearer {pw_jwt}")))
            .to_request(),
    )
    .await;
    assert_eq!(bad_prov.status(), 400);

    let not_linked = test::call_service(
        &app,
        test::TestRequest::delete()
            .uri("/api/v1/users/me/identities/google")
            .insert_header(("Authorization", format!("Bearer {second_jwt}")))
            .to_request(),
    )
    .await;
    assert_eq!(not_linked.status(), 404);

    let locked_jwt = api_core::auth::generate_test_jwt(locked_user);
    let last_auth = test::call_service(
        &app,
        test::TestRequest::delete()
            .uri("/api/v1/users/me/identities/google")
            .insert_header(("Authorization", format!("Bearer {locked_jwt}")))
            .to_request(),
    )
    .await;
    assert_eq!(last_auth.status(), 409);
    let last_auth_body: Value = test::read_body_json(last_auth).await;
    assert_eq!(
        last_auth_body["code"],
        common::oauth::CANNOT_UNLINK_LAST_AUTH_METHOD
    );

    // 8. Concurrent DELETE race on pw_user: exactly one 200 and one 404 (never 500)
    let del1 = test::TestRequest::delete()
        .uri("/api/v1/users/me/identities/google")
        .insert_header(("Authorization", format!("Bearer {pw_jwt}")))
        .to_request();
    let del2 = test::TestRequest::delete()
        .uri("/api/v1/users/me/identities/google")
        .insert_header(("Authorization", format!("Bearer {pw_jwt}")))
        .to_request();
    let (r1, r2) = tokio::join!(
        test::call_service(&app, del1),
        test::call_service(&app, del2)
    );
    let mut statuses = [r1.status().as_u16(), r2.status().as_u16()];
    statuses.sort();
    assert_eq!(statuses, [200, 404]);

    Ok(())
}

#[actix_web::test]
async fn oauth_me_password_setup_portal_links_and_locked_legacy_401() -> TestResult {
    let (_tdb, pool, _server, _rsa_key, svc) = setup_oauth_test().await?;
    let locked_guest = seed_user(
        &pool,
        "setup.guest@example.com",
        &locked_password_sentinel(),
        true,
        true,
        vec![UserRole::Booker],
    )
    .await?;
    let mut tx = pool.begin().await?;
    db_core::user_identity::link_identity_conn(
        &mut tx,
        locked_guest,
        OAuthProvider::Google,
        "sub-setup-guest",
        Some("setup.guest@example.com"),
    )
    .await?;
    tx.commit().await?;

    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(pool.clone()))
            .app_data(web::Data::new(get_test_settings()))
            .app_data(web::Data::new(svc))
            .configure(configure_routes),
    )
    .await;

    // 1. Legacy password-gated endpoints return 401 for !locked! users
    for (uri, payload) in [
        (
            "/api/v1/users/login",
            json!({ "email": "setup.guest@example.com", "password": "anything" }),
        ),
        (
            "/api/v1/users/profile/email",
            json!({
                "email": "setup.guest@example.com",
                "current_password": "!locked!",
                "new_email": "new@example.com"
            }),
        ),
        (
            "/api/v1/users/profile/deactivate",
            json!({ "email": "setup.guest@example.com", "current_password": "!locked!" }),
        ),
        (
            "/api/v1/users/profile/password/request",
            json!({ "email": "setup.guest@example.com", "current_password": "!locked!" }),
        ),
    ] {
        let resp = test::call_service(
            &app,
            test::TestRequest::post()
                .uri(uri)
                .set_json(payload)
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 401, "expected 401 for !locked! on {uri}");
    }

    // 2. POST /me/password-setup for guest -> 202 and outbox URL points to guest base URL
    let guest_jwt = api_core::auth::generate_test_jwt(locked_guest);
    let setup_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/me/password-setup")
            .insert_header(("Authorization", format!("Bearer {guest_jwt}")))
            .set_json(json!({ "portal": "guest" }))
            .to_request(),
    )
    .await;
    assert_eq!(setup_resp.status(), 202);

    let outbox_payloads = sqlx::query_scalar::<_, Value>(
        "SELECT payload FROM email_outbox WHERE recipient_email = 'setup.guest@example.com' ORDER BY created_at DESC",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(outbox_payloads.len(), 1);
    let guest_url = outbox_payloads[0]["reset_url"]
        .as_str()
        .ok_or("missing reset_url")?;
    assert!(
        guest_url.starts_with("https://guest.example.com/reset-password?token="),
        "unexpected guest reset_url: {guest_url}"
    );

    // Immediate throttle returns 202 without queueing a second email
    let throttled_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/me/password-setup")
            .insert_header(("Authorization", format!("Bearer {guest_jwt}")))
            .set_json(json!({ "portal": "guest" }))
            .to_request(),
    )
    .await;
    assert_eq!(throttled_resp.status(), 202);
    let count_after = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM email_outbox WHERE recipient_email = 'setup.guest@example.com'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(count_after, 1);

    // 3. Public password-reset/request with portal: admin builds ADMIN_BASE_URL link
    let admin_user = seed_user(
        &pool,
        "setup.admin@example.com",
        &locked_password_sentinel(),
        true,
        true,
        vec![UserRole::Host],
    )
    .await?;
    let _ = admin_user;
    let admin_reset_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/password-reset/request")
            .set_json(json!({ "email": "setup.admin@example.com", "portal": "admin" }))
            .to_request(),
    )
    .await;
    assert_eq!(admin_reset_resp.status(), 202);
    let admin_outbox = sqlx::query_scalar::<_, Value>(
        "SELECT payload FROM email_outbox WHERE recipient_email = 'setup.admin@example.com' ORDER BY created_at DESC",
    )
    .fetch_one(&pool)
    .await?;
    let admin_url = admin_outbox["reset_url"]
        .as_str()
        .ok_or("missing admin reset_url")?;
    assert!(
        admin_url.starts_with("https://admin.example.com/reset-password?token="),
        "unexpected admin reset_url: {admin_url}"
    );

    // 4. Redeem setup token -> has_password becomes true and unlink succeeds
    let raw_token = guest_url
        .split("token=")
        .nth(1)
        .ok_or("missing token query param")?;
    let confirm_resp = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/users/password-reset/confirm")
            .set_json(json!({ "token": raw_token, "new_password": "NewStrongPassword1!" }))
            .to_request(),
    )
    .await;
    assert_eq!(confirm_resp.status(), 200);

    let me_after = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/api/v1/users/me/identities")
            .insert_header(("Authorization", format!("Bearer {guest_jwt}")))
            .to_request(),
    )
    .await;
    let ident_after: common::oauth::AccountIdentitiesResponse =
        test::read_body_json(me_after).await;
    assert!(ident_after.has_password);

    let unlink_after = test::call_service(
        &app,
        test::TestRequest::delete()
            .uri("/api/v1/users/me/identities/google")
            .insert_header(("Authorization", format!("Bearer {guest_jwt}")))
            .to_request(),
    )
    .await;
    assert_eq!(unlink_after.status(), 200);

    Ok(())
}
