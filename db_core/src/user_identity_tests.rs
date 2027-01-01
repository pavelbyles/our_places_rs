//! Tests for `db_core::user_identity`, transactional unverified conversion, and locked unlink.

use std::path::Path;

use common::oauth::OAuthProvider;
use sqlx::PgPool;
use sqlx_db_tester::TestPg;
use uuid::Uuid;

use crate::action_token::{is_password_pending, locked_password_sentinel};
use crate::error::DbError;
use crate::user_identity::{
    ConvertUnverifiedBookerParams, convert_unverified_booker_to_oauth_conn, find_user_by_identity,
    link_identity_conn, list_identities_for_user, unlink_identity_checked,
};

fn test_db() -> TestPg {
    dotenvy::dotenv().ok();
    let db_url = match std::env::var(crate::DATABASE_URL_ENV) {
        Ok(url) => url,
        Err(_) => "postgres://postgres:password@localhost:5432/our_places".to_string(),
    };
    TestPg::new(db_url, Path::new("./migrations"))
}

async fn seed_user(
    pool: &PgPool,
    email: &str,
    password_hash: &str,
    is_active: bool,
    is_verified: bool,
    deleted: bool,
    roles: &[&str],
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id = Uuid::now_v7();
    sqlx::query(
        r#"
        INSERT INTO "user" (id, email, password_hash, first_name, last_name, is_active, is_verified, attributes, roles, default_currency, deleted_at)
        VALUES ($1, $2, $3, 'Old', 'Name', $4, $5, '{}'::jsonb, $6::user_role[], 'USD', CASE WHEN $7 THEN NOW() ELSE NULL END)
        "#,
    )
    .bind(id)
    .bind(email)
    .bind(password_hash)
    .bind(is_active)
    .bind(is_verified)
    .bind(roles)
    .bind(deleted)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn user_identity_tests_link_find_list_and_unique_constraints()
-> Result<(), Box<dyn std::error::Error>> {
    let tdb = test_db();
    let pool = tdb.get_pool().await;

    let u1 = seed_user(
        &pool,
        "Alice@Example.com",
        "hash",
        true,
        true,
        false,
        &["booker"],
    )
    .await?;
    let u2 = seed_user(
        &pool,
        "bob@example.com",
        "hash",
        false,
        true,
        true,
        &["booker"],
    )
    .await?;

    let mut tx = pool.begin().await?;
    let created = link_identity_conn(
        &mut tx,
        u1,
        OAuthProvider::Google,
        "sub-123",
        Some("alice@gmail.com"),
    )
    .await?;
    tx.commit().await?;

    let found = find_user_by_identity(&pool, OAuthProvider::Google, "sub-123").await?;
    let (found_user, found_identity) = found.ok_or("expected identity match")?;
    assert_eq!(found_user.id, u1);
    assert_eq!(found_identity.id, created.id);

    let listed = list_identities_for_user(&pool, u1).await?;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].to_summary()?.provider, OAuthProvider::Google);

    let mut tx2 = pool.begin().await?;
    let dup_sub = link_identity_conn(
        &mut tx2,
        u2,
        OAuthProvider::Google,
        "sub-123",
        Some("bob@gmail.com"),
    )
    .await;
    assert!(matches!(dup_sub, Err(DbError::OAuthIdentityAlreadyLinked)));
    tx2.rollback().await?;

    let mut tx3 = pool.begin().await?;
    let dup_user = link_identity_conn(
        &mut tx3,
        u1,
        OAuthProvider::Google,
        "sub-999",
        Some("alice2@gmail.com"),
    )
    .await;
    assert!(matches!(dup_user, Err(DbError::OAuthProviderAlreadyLinked)));
    tx3.rollback().await?;

    let ci_u1 = crate::user::get_user_by_email_ci(&pool, "  ALICE@example.COM ")
        .await?
        .ok_or("expected ci match for u1")?;
    assert_eq!(ci_u1.id, u1);

    let ci_u2 = crate::user::get_user_by_email_ci(&pool, "BOB@example.com")
        .await?
        .ok_or("expected ci match for inactive/deleted u2")?;
    assert_eq!(ci_u2.id, u2);
    Ok(())
}

#[tokio::test]
async fn user_identity_tests_unlink_404_before_409_and_concurrent_race()
-> Result<(), Box<dyn std::error::Error>> {
    let tdb = test_db();
    let pool = tdb.get_pool().await;

    let locked = locked_password_sentinel();
    let passwordless = seed_user(
        &pool,
        "nopass@example.com",
        &locked,
        true,
        true,
        false,
        &["booker"],
    )
    .await?;

    // Missing provider returns 404 IdentityNotFound BEFORE 409 CannotUnlinkLastAuthMethod
    let missing_res = unlink_identity_checked(&pool, passwordless, OAuthProvider::Google).await;
    assert!(matches!(missing_res, Err(DbError::IdentityNotFound(_))));

    // Link Google -> now unlinking is blocked by CannotUnlinkLastAuthMethod
    let mut tx = pool.begin().await?;
    link_identity_conn(&mut tx, passwordless, OAuthProvider::Google, "sub-np", None).await?;
    tx.commit().await?;

    let blocked_res = unlink_identity_checked(&pool, passwordless, OAuthProvider::Google).await;
    assert!(matches!(
        blocked_res,
        Err(DbError::CannotUnlinkLastAuthMethod)
    ));

    // User with password can unlink concurrently; exactly one succeeds and the second gets 404
    let with_pass = seed_user(
        &pool,
        "withpass@example.com",
        "$2b$12$realhash",
        true,
        true,
        false,
        &["booker"],
    )
    .await?;
    let mut tx2 = pool.begin().await?;
    link_identity_conn(&mut tx2, with_pass, OAuthProvider::Google, "sub-wp", None).await?;
    tx2.commit().await?;

    let (r1, r2) = tokio::join!(
        unlink_identity_checked(&pool, with_pass, OAuthProvider::Google),
        unlink_identity_checked(&pool, with_pass, OAuthProvider::Google),
    );
    let ok_count = [&r1, &r2].into_iter().filter(|r| r.is_ok()).count();
    let not_found_count = [&r1, &r2]
        .into_iter()
        .filter(|r| matches!(r, Err(DbError::IdentityNotFound(_))))
        .count();
    assert_eq!(ok_count, 1);
    assert_eq!(not_found_count, 1);

    Ok(())
}

#[tokio::test]
async fn user_identity_tests_convert_unverified_booker_and_hijack_guards()
-> Result<(), Box<dyn std::error::Error>> {
    let tdb = test_db();
    let pool = tdb.get_pool().await;

    let booker_id = seed_user(
        &pool,
        "victim@example.com",
        "attacker-hash",
        true,
        false,
        false,
        &["booker"],
    )
    .await?;

    // Seed an active session and open action token belonging to the pre-registrant
    sqlx::query(
        r#"INSERT INTO sessions (id, user_id, email, namespace, state, ttl) VALUES ('sess-1', $1, 'victim@example.com', 'guest', '\x01'::bytea, $2)"#,
    )
    .bind(booker_id)
    .bind(chrono::Utc::now().timestamp() + 3600)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO account_action_token (user_id, purpose, token_hash, expires_at) VALUES ($1, 'password_reset', 'tokhash-1', NOW() + INTERVAL '1 hour')"#,
    )
    .bind(booker_id)
    .execute(&pool)
    .await?;

    let mut tx = pool.begin().await?;
    let (updated, identity) = convert_unverified_booker_to_oauth_conn(
        &mut tx,
        ConvertUnverifiedBookerParams {
            user_id: booker_id,
            normalized_email: "victim@example.com",
            first_name: "Alice",
            last_name: "Verified",
            preferred_locale: Some("fr"),
            provider: OAuthProvider::Google,
            subject: "sub-victim",
            provider_email: Some("victim@example.com"),
        },
    )
    .await?;
    tx.commit().await?;

    assert!(updated.is_verified);
    assert!(is_password_pending(&updated.password_hash));
    assert_eq!(updated.first_name, "Alice");
    assert_eq!(updated.last_name, "Verified");
    assert_eq!(updated.preferred_locale.as_deref(), Some("fr"));
    assert_eq!(identity.subject, "sub-victim");

    // Pre-existing session and action token were revoked atomically
    let sess_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE user_id = $1")
        .bind(booker_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(sess_count, 0);

    let open_tokens: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM account_action_token WHERE user_id = $1 AND used_at IS NULL",
    )
    .bind(booker_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(open_tokens, 0);

    // Hijack guard 1: unverified user with prior verified history row (update_user_email hijack) is rejected
    let hijack_id = seed_user(
        &pool,
        "hijack@example.com",
        "hash",
        true,
        false,
        false,
        &["booker"],
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO user_history (user_id, email, password_hash, first_name, last_name, is_active, is_verified, valid_from, attributes, roles, default_currency)
           VALUES ($1, 'old@example.com', 'hash', 'Old', 'User', TRUE, TRUE, NOW() - INTERVAL '1 day', '{}'::jsonb, ARRAY['booker']::user_role[], 'USD')"#,
    )
    .bind(hijack_id)
    .execute(&pool)
    .await?;

    let mut tx_h = pool.begin().await?;
    let hijack_res = convert_unverified_booker_to_oauth_conn(
        &mut tx_h,
        ConvertUnverifiedBookerParams {
            user_id: hijack_id,
            normalized_email: "hijack@example.com",
            first_name: "Attacker",
            last_name: "Test",
            preferred_locale: None,
            provider: OAuthProvider::Google,
            subject: "sub-hijack",
            provider_email: Some("hijack@example.com"),
        },
    )
    .await;
    assert!(matches!(hijack_res, Err(DbError::OAuthAccountNotEligible)));
    tx_h.rollback().await?;

    // Hijack guard 2: unverified staff user is rejected
    let staff_id = seed_user(
        &pool,
        "staff@example.com",
        "hash",
        true,
        false,
        false,
        &["staff"],
    )
    .await?;
    let mut tx_s = pool.begin().await?;
    let staff_res = convert_unverified_booker_to_oauth_conn(
        &mut tx_s,
        ConvertUnverifiedBookerParams {
            user_id: staff_id,
            normalized_email: "staff@example.com",
            first_name: "Staff",
            last_name: "One",
            preferred_locale: None,
            provider: OAuthProvider::Google,
            subject: "sub-staff",
            provider_email: Some("staff@example.com"),
        },
    )
    .await;
    assert!(matches!(staff_res, Err(DbError::OAuthAccountNotEligible)));
    tx_s.rollback().await?;

    Ok(())
}
