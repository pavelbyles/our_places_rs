//! OAuth 2.0 / OpenID Connect account resolution, linking, and identity management handlers.

use actix_web::{HttpRequest, Responder, web};
use api_core::auth::Claims;
use api_core::error::ApiError;
use api_core::response::{Payload, respond};
use api_core::settings::Settings;
use common::oauth::{
    AccountIdentitiesResponse, LinkedIdentitySummary, OAUTH_ACCOUNT_NOT_ELIGIBLE,
    OAUTH_ADMIN_ACCOUNT_REQUIRED, OAUTH_LINK_TOKEN_INVALID, OAUTH_PROVIDER_ALREADY_LINKED,
    OAuthExchangeRequest, OAuthExchangeResponse, OAuthLinkConfirmRequest, OAuthProfileLinkRequest,
    OAuthProvider, PasswordSetupRequest, PortalTarget,
};
use db_core::action_token::{is_password_pending, locked_password_sentinel};
use db_core::error::DbError;
use db_core::models::{NewUser, User, UserRole};
use db_core::user::lock_user_for_update;
use db_core::user_identity::{
    ConvertUnverifiedBookerParams, convert_unverified_booker_to_oauth_conn, find_user_by_identity,
    link_identity_conn, link_identity_idempotent_conn, list_identities_for_user,
    unlink_identity_checked,
};

use super::ActionStatusResponse;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
use validator::Validate;

use crate::oauth::{GoogleOAuthService, VerifiedGoogleClaims};

static OAUTH_CALLBACK_COUNTER: &str = "oauth_callback_total";

pub(super) fn portal_label(portal: PortalTarget) -> &'static str {
    match portal {
        PortalTarget::Guest => "guest",
        PortalTarget::Admin => "admin",
    }
}

pub(super) fn record_callback_metric(portal: PortalTarget, outcome: &'static str) {
    metrics::counter!(
        OAUTH_CALLBACK_COUNTER,
        "portal" => portal_label(portal),
        "outcome" => outcome
    )
    .increment(1);
}

pub(super) fn ensure_user_active(user: &User) -> Result<(), ApiError> {
    if user.is_active && user.deleted_at.is_none() {
        Ok(())
    } else {
        Err(ApiError::OAuthUnauthorized {
            code: OAUTH_ACCOUNT_NOT_ELIGIBLE,
            message: "This account is inactive or disabled.".to_string(),
        })
    }
}

pub(super) fn is_admin_portal_eligible(roles: &[UserRole]) -> bool {
    roles
        .iter()
        .any(|role| matches!(role, UserRole::Host | UserRole::Admin | UserRole::Staff))
}

fn require_admin_role(user: &User) -> Result<(), ApiError> {
    if is_admin_portal_eligible(&user.roles) {
        Ok(())
    } else {
        Err(ApiError::OAuthForbidden {
            code: OAUTH_ADMIN_ACCOUNT_REQUIRED,
            message: "Only existing staff, host, or admin accounts can sign in here.".to_string(),
        })
    }
}

pub(super) fn map_user_to_common_response(user: User) -> common::models::UserResponse {
    common::models::UserResponse {
        id: user.id,
        email: user.email,
        first_name: user.first_name,
        last_name: user.last_name,
        phone_number: user.phone_number,
        is_active: user.is_active,
        is_verified: user.is_verified,
        verification_code: user.verification_code,
        created_at: user.created_at,
        updated_at: user.updated_at,
        attributes: user.attributes,
        roles: user.roles.into_iter().map(|r| r.to_string()).collect(),
        default_currency: user.default_currency,
        preferred_locale: user.preferred_locale,
        deleted_at: user.deleted_at,
        slug: user.slug,
    }
}

/// Acquires the normalized-email transaction advisory lock (`SET LOCAL lock_timeout = '5s'`).
pub(super) async fn acquire_email_advisory_lock(
    conn: &mut PgConnection,
    normalized_email: &str,
    op: &'static str,
) -> Result<(), ApiError> {
    sqlx::query!("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *conn)
        .await
        .map_err(|err| ApiError::Database(DbError::from_sqlx_contended(err, op)))?;
    sqlx::query!(
        "SELECT pg_advisory_xact_lock(hashtext('user_email'), hashtext($1))",
        normalized_email
    )
    .execute(&mut *conn)
    .await
    .map_err(|err| ApiError::Database(DbError::from_sqlx_contended(err, op)))?;
    Ok(())
}

/// Exchanges a Google authorization code + PKCE verifier and resolves or provisions the user.
#[tracing::instrument(skip_all)]
#[utoipa::path(
    post,
    path = "/api/v1/users/oauth/google/exchange",
    tag = "auth",
    request_body = OAuthExchangeRequest,
    responses(
        (status = 200, description = "Authenticated or link confirmation required", body = OAuthExchangeResponse),
        (status = 400, description = "Invalid OAuth payload"),
        (status = 401, description = "Invalid Google code, ID token, or unverified email"),
        (status = 403, description = "Account not eligible for this portal or OAuth login"),
        (status = 409, description = "Google provider conflict"),
        (status = 502, description = "Google token or JWKS upstream error"),
        (status = 503, description = "Google OAuth unavailable or database lock contention")
    )
)]
pub(super) async fn google_exchange(
    req: HttpRequest,
    pool: web::Data<PgPool>,
    oauth_service: web::Data<GoogleOAuthService>,
    settings: web::Data<Settings>,
    body: web::Json<OAuthExchangeRequest>,
) -> Result<impl Responder, ApiError> {
    let payload = body.into_inner();
    payload.validate()?;
    let preferred_locale = super::locale_field(payload.preferred_locale.as_deref())?;

    // Complete external Google HTTP calls before checking out any PostgreSQL connection.
    let claims = match oauth_service
        .exchange_and_verify(
            &payload.code,
            &payload.code_verifier,
            &payload.nonce,
            payload.portal,
        )
        .await
    {
        Ok(claims) => claims,
        Err(err) => {
            record_callback_metric(payload.portal, "google_error");
            return Err(err);
        }
    };

    match resolve_google_exchange(
        pool.get_ref(),
        &oauth_service,
        settings.application.max_attempts,
        &claims,
        payload.portal,
        preferred_locale.as_deref(),
    )
    .await
    {
        Ok((response, outcome)) => {
            record_callback_metric(payload.portal, outcome);
            Ok(respond(
                &req,
                Payload::Item(response),
                |_: Vec<OAuthExchangeResponse>| (),
                actix_web::http::StatusCode::OK,
            ))
        }
        Err(err) => {
            record_callback_metric(payload.portal, "rejected");
            Err(err)
        }
    }
}

enum CreateGuestOutcome {
    Created(Box<User>),
    RetryResolution,
}

async fn resolve_google_exchange(
    pool: &PgPool,
    oauth_service: &GoogleOAuthService,
    max_attempts: u32,
    claims: &VerifiedGoogleClaims,
    portal: PortalTarget,
    preferred_locale: Option<&str>,
) -> Result<(OAuthExchangeResponse, &'static str), ApiError> {
    for _pass in 0..2 {
        // 1. Direct lookup by immutable (provider, subject)
        if let Some((user, _identity)) =
            find_user_by_identity(pool, OAuthProvider::Google, &claims.subject)
                .await
                .map_err(ApiError::Database)?
        {
            ensure_user_active(&user)?;
            if portal == PortalTarget::Admin {
                require_admin_role(&user)?;
            }
            return Ok((
                OAuthExchangeResponse::Authenticated {
                    user: Box::new(map_user_to_common_response(user)),
                },
                "authenticated",
            ));
        }

        // 2. Case-insensitive lookup by verified Google email
        if let Some(user) = db_core::user::get_user_by_email_ci(pool, &claims.email)
            .await
            .map_err(ApiError::Database)?
        {
            ensure_user_active(&user)?;

            if user.is_verified && is_password_pending(&user.password_hash) {
                if portal == PortalTarget::Admin {
                    require_admin_role(&user)?;
                }
                let identities = list_identities_for_user(pool, user.id)
                    .await
                    .map_err(ApiError::Database)?;
                if identities
                    .iter()
                    .any(|id| id.provider == OAuthProvider::Google.as_str())
                {
                    return Err(ApiError::OAuthConflict {
                        code: OAUTH_PROVIDER_ALREADY_LINKED,
                        message: "A different Google account is already linked to this account."
                            .to_string(),
                    });
                }
                return Err(ApiError::OAuthForbidden {
                    code: OAUTH_ACCOUNT_NOT_ELIGIBLE,
                    message:
                        "Set a password first or link Google from your signed-in account settings."
                            .to_string(),
                });
            }

            if user.is_verified {
                if portal == PortalTarget::Admin {
                    require_admin_role(&user)?;
                }
                let link_token = oauth_service.mint_link_token(
                    user.id,
                    &claims.subject,
                    &claims.email,
                    portal,
                )?;
                return Ok((
                    OAuthExchangeResponse::LinkConfirmationRequired {
                        link_token,
                        email: user.email,
                    },
                    "link_required",
                ));
            }

            // Unverified account auto-conversion (`booker` only, guest portal only)
            if portal == PortalTarget::Admin || user.roles != vec![UserRole::Booker] {
                return Err(ApiError::OAuthForbidden {
                    code: OAUTH_ACCOUNT_NOT_ELIGIBLE,
                    message: "This account is not eligible for Google sign-in.".to_string(),
                });
            }

            let mut tx = pool
                .begin()
                .await
                .map_err(|err| ApiError::Database(DbError::Sqlx(err)))?;
            sqlx::query!("SET LOCAL lock_timeout = '5s'")
                .execute(&mut *tx)
                .await
                .map_err(|err| {
                    ApiError::Database(DbError::from_sqlx_contended(err, "oauth conversion"))
                })?;

            let (converted, _) = convert_unverified_booker_to_oauth_conn(
                &mut tx,
                ConvertUnverifiedBookerParams {
                    user_id: user.id,
                    normalized_email: &claims.email,
                    first_name: &claims.first_name,
                    last_name: &claims.last_name,
                    preferred_locale,
                    provider: OAuthProvider::Google,
                    subject: &claims.subject,
                    provider_email: Some(&claims.email),
                },
            )
            .await
            .map_err(ApiError::Database)?;

            tx.commit()
                .await
                .map_err(|err| ApiError::Database(DbError::Sqlx(err)))?;

            return Ok((
                OAuthExchangeResponse::Authenticated {
                    user: Box::new(map_user_to_common_response(converted)),
                },
                "converted",
            ));
        }

        // 3. No matching user
        if portal == PortalTarget::Admin {
            return Err(ApiError::OAuthForbidden {
                code: OAUTH_ADMIN_ACCOUNT_REQUIRED,
                message: "Only existing staff, host, or admin accounts can sign in here."
                    .to_string(),
            });
        }

        match create_first_time_guest(pool, max_attempts, claims, preferred_locale).await? {
            CreateGuestOutcome::Created(created) => {
                return Ok((
                    OAuthExchangeResponse::Authenticated {
                        user: Box::new(map_user_to_common_response(*created)),
                    },
                    "created",
                ));
            }
            CreateGuestOutcome::RetryResolution => continue,
        }
    }

    tracing::error!("OAuth identity resolution exhausted retry passes after 23505 race");
    Err(ApiError::OAuthServiceUnavailable {
        code: common::oauth::OAUTH_NOT_CONFIGURED,
        message: "Unable to complete Google sign-in right now. Please try again.".to_string(),
    })
}

async fn create_first_time_guest(
    pool: &PgPool,
    max_attempts: u32,
    claims: &VerifiedGoogleClaims,
    preferred_locale: Option<&str>,
) -> Result<CreateGuestOutcome, ApiError> {
    let limit = max_attempts.max(1);
    for attempt in 1..=limit {
        let mut tx = pool
            .begin()
            .await
            .map_err(|err| ApiError::Database(DbError::Sqlx(err)))?;
        acquire_email_advisory_lock(&mut tx, &claims.email, "oauth guest creation").await?;

        // Re-check under the advisory lock in case a concurrent signup just committed.
        if find_user_by_identity(&mut *tx, OAuthProvider::Google, &claims.subject)
            .await
            .map_err(ApiError::Database)?
            .is_some()
            || db_core::user::get_user_by_email_ci(&mut *tx, &claims.email)
                .await
                .map_err(ApiError::Database)?
                .is_some()
        {
            let _ = tx.rollback().await;
            return Ok(CreateGuestOutcome::RetryResolution);
        }

        let new_user = NewUser {
            id: Uuid::now_v7(),
            email: claims.email.clone(),
            password_hash: locked_password_sentinel(),
            first_name: claims.first_name.clone(),
            last_name: claims.last_name.clone(),
            phone_number: None,
            is_active: true,
            is_verified: true,
            verification_code: None,
            verification_code_expires_at: None,
            attributes: serde_json::json!({}),
            roles: Some(vec![UserRole::Booker]),
            default_currency: "USD".to_string(),
            preferred_locale: preferred_locale.map(str::to_string),
        };

        let created_user = match db_core::user::create_user(&mut *tx, &new_user).await {
            Ok(user) => user,
            Err(err) => {
                let constraint = match &err {
                    DbError::Sqlx(sqlx_err) => sqlx_err.as_database_error().and_then(|db_err| {
                        (db_err.code().as_deref() == Some("23505"))
                            .then(|| db_err.constraint().unwrap_or("").to_string())
                    }),
                    _ => None,
                };
                let _ = tx.rollback().await;
                match constraint.as_deref() {
                    Some("user_pkey" | "user_slug_unique") => {
                        if attempt >= limit {
                            return Err(ApiError::Internal);
                        }
                        continue;
                    }
                    Some("user_email_key" | "idx_user_email") => {
                        return Ok(CreateGuestOutcome::RetryResolution);
                    }
                    _ => return Err(ApiError::Database(err)),
                }
            }
        };

        sqlx::query!(
            "INSERT INTO booker_profiles (user_id) VALUES ($1) ON CONFLICT (user_id) DO NOTHING",
            created_user.id
        )
        .execute(&mut *tx)
        .await
        .map_err(|err| ApiError::Database(DbError::Sqlx(err)))?;

        match link_identity_conn(
            &mut tx,
            created_user.id,
            OAuthProvider::Google,
            &claims.subject,
            Some(&claims.email),
        )
        .await
        {
            Ok(_) => {}
            Err(DbError::OAuthIdentityAlreadyLinked | DbError::OAuthProviderAlreadyLinked) => {
                let _ = tx.rollback().await;
                return Ok(CreateGuestOutcome::RetryResolution);
            }
            Err(err) => {
                let _ = tx.rollback().await;
                return Err(ApiError::Database(err));
            }
        }

        tx.commit()
            .await
            .map_err(|err| ApiError::Database(DbError::Sqlx(err)))?;

        return Ok(CreateGuestOutcome::Created(Box::new(created_user)));
    }

    Err(ApiError::Internal)
}

const INVALID_CREDENTIALS_CODE: &str = "INVALID_CREDENTIALS";

/// Completes interstitial password confirmation and links the verified Google identity to a
/// pre-existing verified password account.
#[tracing::instrument(skip_all)]
#[utoipa::path(
    post,
    path = "/api/v1/users/oauth/google/link-confirm",
    tag = "auth",
    request_body = OAuthLinkConfirmRequest,
    responses(
        (status = 200, description = "Google identity linked", body = common::models::UserResponse),
        (status = 400, description = "Invalid payload"),
        (status = 401, description = "Invalid or expired link token or password"),
        (status = 403, description = "Account ineligible for linking"),
        (status = 409, description = "Google account or provider already linked"),
        (status = 503, description = "Database lock contention")
    )
)]
pub(super) async fn google_link_confirm(
    req: HttpRequest,
    pool: web::Data<PgPool>,
    oauth_service: web::Data<GoogleOAuthService>,
    body: web::Json<OAuthLinkConfirmRequest>,
) -> Result<impl Responder, ApiError> {
    let payload = body.into_inner();
    payload.validate()?;

    let link_claims = oauth_service.verify_link_token(&payload.link_token, payload.portal)?;

    let user = match db_core::user::get_user_by_id(pool.get_ref(), link_claims.user_id).await {
        Ok(u) => u,
        Err(DbError::Sqlx(sqlx::Error::RowNotFound)) => {
            return Err(ApiError::OAuthUnauthorized {
                code: OAUTH_LINK_TOKEN_INVALID,
                message: "Your link confirmation session is no longer valid.".to_string(),
            });
        }
        Err(err) => return Err(ApiError::Database(err)),
    };

    ensure_user_active(&user)?;
    if payload.portal == PortalTarget::Admin {
        require_admin_role(&user)?;
    }
    if !user.is_verified || is_password_pending(&user.password_hash) {
        return Err(ApiError::OAuthForbidden {
            code: OAUTH_ACCOUNT_NOT_ELIGIBLE,
            message: "This account is not eligible for password-confirmed Google linking."
                .to_string(),
        });
    }

    // Release pool connection completely before running CPU-intensive bcrypt verification.
    let checked_hash = user.password_hash;
    let password = payload.password;
    let hash_for_verify = checked_hash.clone();
    let password_valid =
        tokio::task::spawn_blocking(move || bcrypt::verify(&password, &hash_for_verify))
            .await
            .map_err(|_| ApiError::Internal)?
            .unwrap_or(false);
    if !password_valid {
        return Err(ApiError::OAuthUnauthorized {
            code: INVALID_CREDENTIALS_CODE,
            message: "Incorrect password. Please sign in with Google again.".to_string(),
        });
    }

    let mut tx = pool
        .begin()
        .await
        .map_err(|err| ApiError::Database(DbError::Sqlx(err)))?;
    sqlx::query!("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *tx)
        .await
        .map_err(|err| {
            ApiError::Database(DbError::from_sqlx_contended(err, "oauth link confirm"))
        })?;

    let Some(locked) = lock_user_for_update(&mut tx, link_claims.user_id)
        .await
        .map_err(ApiError::Database)?
    else {
        let _ = tx.rollback().await;
        return Err(ApiError::OAuthUnauthorized {
            code: OAUTH_LINK_TOKEN_INVALID,
            message: "Your link confirmation session is no longer valid.".to_string(),
        });
    };

    if let Err(err) = ensure_user_active(&locked)
        .and_then(|()| {
            if payload.portal == PortalTarget::Admin {
                require_admin_role(&locked)
            } else {
                Ok(())
            }
        })
        .and_then(|()| {
            if !locked.is_verified || is_password_pending(&locked.password_hash) {
                Err(ApiError::OAuthForbidden {
                    code: OAUTH_ACCOUNT_NOT_ELIGIBLE,
                    message: "This account is not eligible for Google linking.".to_string(),
                })
            } else if locked.password_hash != checked_hash {
                Err(ApiError::OAuthUnauthorized {
                    code: INVALID_CREDENTIALS_CODE,
                    message: "Password changed; please sign in with Google again.".to_string(),
                })
            } else {
                Ok(())
            }
        })
    {
        let _ = tx.rollback().await;
        return Err(err);
    }

    if let Err(err) = link_identity_idempotent_conn(
        &mut tx,
        locked.id,
        OAuthProvider::Google,
        &link_claims.subject,
        Some(&link_claims.provider_email),
    )
    .await
    {
        let _ = tx.rollback().await;
        return Err(ApiError::Database(err));
    }

    tx.commit()
        .await
        .map_err(|err| ApiError::Database(DbError::Sqlx(err)))?;

    record_callback_metric(payload.portal, "link_confirmed");
    Ok(respond(
        &req,
        Payload::Item(map_user_to_common_response(locked)),
        |_: Vec<common::models::UserResponse>| (),
        actix_web::http::StatusCode::OK,
    ))
}

const UNSUPPORTED_OAUTH_PROVIDER_CODE: &str = "UNSUPPORTED_OAUTH_PROVIDER";
const USER_NOT_FOUND_CODE: &str = "USER_NOT_FOUND";

async fn load_active_me_user(pool: &PgPool, user_id: Uuid) -> Result<User, ApiError> {
    let user = match db_core::user::get_user_by_id(pool, user_id).await {
        Ok(u) => u,
        Err(DbError::Sqlx(sqlx::Error::RowNotFound)) => {
            return Err(ApiError::OAuthNotFound {
                code: USER_NOT_FOUND_CODE,
                message: "Account not found.".to_string(),
            });
        }
        Err(err) => return Err(ApiError::Database(err)),
    };
    ensure_user_active(&user)?;
    Ok(user)
}

/// Lists external identities linked to the authenticated caller plus `has_password`.
#[tracing::instrument(skip_all)]
#[utoipa::path(
    get,
    path = "/api/v1/users/me/identities",
    tag = "users",
    responses(
        (status = 200, description = "Linked identities and password status", body = AccountIdentitiesResponse),
        (status = 401, description = "Unauthorized or disabled account"),
        (status = 404, description = "User not found")
    )
)]
pub(super) async fn get_my_identities(
    req: HttpRequest,
    pool: web::Data<PgPool>,
    claims: Claims,
) -> Result<impl Responder, ApiError> {
    let user = load_active_me_user(pool.get_ref(), claims.sub).await?;
    let rows = list_identities_for_user(pool.get_ref(), user.id)
        .await
        .map_err(ApiError::Database)?;

    let identities: Vec<LinkedIdentitySummary> = rows
        .into_iter()
        .filter_map(|row| row.to_summary().ok())
        .collect();
    let has_password = !is_password_pending(&user.password_hash);

    Ok(respond(
        &req,
        Payload::Item(AccountIdentitiesResponse {
            has_password,
            identities,
        }),
        |_: Vec<AccountIdentitiesResponse>| (),
        actix_web::http::StatusCode::OK,
    ))
}

/// Links a Google identity to the signed-in caller (`POST /api/v1/users/me/identities/google/link`).
/// Any verified Google email is permitted because the user explicitly authorized the link while signed in.
#[tracing::instrument(skip_all)]
#[utoipa::path(
    post,
    path = "/api/v1/users/me/identities/google/link",
    tag = "users",
    request_body = OAuthProfileLinkRequest,
    responses(
        (status = 200, description = "Google identity linked", body = LinkedIdentitySummary),
        (status = 400, description = "Invalid payload"),
        (status = 401, description = "Unauthorized or invalid Google token"),
        (status = 409, description = "Google account or provider already linked"),
        (status = 502, description = "Google upstream error"),
        (status = 503, description = "OAuth unavailable or database lock contention")
    )
)]
pub(super) async fn link_my_google_identity(
    req: HttpRequest,
    pool: web::Data<PgPool>,
    oauth_service: web::Data<GoogleOAuthService>,
    claims: Claims,
    body: web::Json<OAuthProfileLinkRequest>,
) -> Result<impl Responder, ApiError> {
    let payload = body.into_inner();
    payload.validate()?;
    let user_id = claims.sub;

    // Verify active user without holding a pool connection across external HTTP calls.
    let _ = load_active_me_user(pool.get_ref(), user_id).await?;

    let google_claims = oauth_service
        .exchange_and_verify(
            &payload.code,
            &payload.code_verifier,
            &payload.nonce,
            payload.portal,
        )
        .await?;

    let mut tx = pool
        .begin()
        .await
        .map_err(|err| ApiError::Database(DbError::Sqlx(err)))?;
    sqlx::query!("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *tx)
        .await
        .map_err(|err| ApiError::Database(DbError::from_sqlx_contended(err, "me google link")))?;

    let Some(locked) = lock_user_for_update(&mut tx, user_id)
        .await
        .map_err(ApiError::Database)?
    else {
        let _ = tx.rollback().await;
        return Err(ApiError::OAuthNotFound {
            code: USER_NOT_FOUND_CODE,
            message: "Account not found.".to_string(),
        });
    };

    if let Err(err) = ensure_user_active(&locked) {
        let _ = tx.rollback().await;
        return Err(err);
    }

    let linked = match link_identity_idempotent_conn(
        &mut tx,
        locked.id,
        OAuthProvider::Google,
        &google_claims.subject,
        Some(&google_claims.email),
    )
    .await
    {
        Ok(row) => row,
        Err(err) => {
            let _ = tx.rollback().await;
            return Err(ApiError::Database(err));
        }
    };

    tx.commit()
        .await
        .map_err(|err| ApiError::Database(DbError::Sqlx(err)))?;

    let summary = linked.to_summary().map_err(|_| ApiError::Internal)?;
    Ok(respond(
        &req,
        Payload::Item(summary),
        |_: Vec<LinkedIdentitySummary>| (),
        actix_web::http::StatusCode::OK,
    ))
}

/// Unlinks an external identity provider from the signed-in caller unless it is the last login method.
#[tracing::instrument(skip_all)]
#[utoipa::path(
    delete,
    path = "/api/v1/users/me/identities/{provider}",
    tag = "users",
    params(
        ("provider" = String, Path, description = "External OAuth provider identifier (e.g. 'google')")
    ),
    responses(
        (status = 200, description = "Identity unlinked", body = ActionStatusResponse),
        (status = 400, description = "Unsupported OAuth provider"),
        (status = 401, description = "Unauthorized or disabled account"),
        (status = 404, description = "Identity not linked"),
        (status = 409, description = "Cannot unlink last login method"),
        (status = 503, description = "Database lock contention")
    )
)]
pub(super) async fn unlink_my_identity(
    req: HttpRequest,
    pool: web::Data<PgPool>,
    claims: Claims,
    provider_path: web::Path<String>,
) -> Result<impl Responder, ApiError> {
    let provider = provider_path
        .into_inner()
        .parse::<OAuthProvider>()
        .map_err(|_| ApiError::OAuthBadRequest {
            code: UNSUPPORTED_OAUTH_PROVIDER_CODE,
            message: "Unsupported OAuth provider.".to_string(),
        })?;

    match unlink_identity_checked(pool.get_ref(), claims.sub, provider).await {
        Ok(()) => Ok(respond(
            &req,
            Payload::Item(ActionStatusResponse {
                status: "unlinked".to_string(),
            }),
            |_: Vec<ActionStatusResponse>| (),
            actix_web::http::StatusCode::OK,
        )),
        Err(DbError::Sqlx(sqlx::Error::RowNotFound)) => Err(ApiError::OAuthNotFound {
            code: USER_NOT_FOUND_CODE,
            message: "Account not found.".to_string(),
        }),
        Err(DbError::OAuthAccountNotEligible) => Err(ApiError::OAuthUnauthorized {
            code: OAUTH_ACCOUNT_NOT_ELIGIBLE,
            message: "This account is inactive or disabled.".to_string(),
        }),
        Err(err) => Err(ApiError::Database(err)),
    }
}

/// Issues a portal-aware single-use password setup/reset email link for the signed-in caller.
#[tracing::instrument(skip_all)]
#[utoipa::path(
    post,
    path = "/api/v1/users/me/password-setup",
    tag = "users",
    request_body = PasswordSetupRequest,
    responses(
        (status = 202, description = "Password setup email scheduled", body = ActionStatusResponse),
        (status = 401, description = "Unauthorized or disabled account"),
        (status = 503, description = "Target portal base URL unavailable in cloud")
    )
)]
pub(super) async fn request_my_password_setup(
    req: HttpRequest,
    pool: web::Data<PgPool>,
    oauth_service: web::Data<GoogleOAuthService>,
    claims: Claims,
    body: web::Json<PasswordSetupRequest>,
) -> Result<impl Responder, ApiError> {
    let payload = body.into_inner();
    let user = load_active_me_user(pool.get_ref(), claims.sub).await?;
    let base_url = oauth_service.portal_base_url(payload.portal)?;

    super::account::issue_and_publish_password_reset_email(pool.get_ref(), &user, base_url).await?;

    Ok(respond(
        &req,
        Payload::Item(ActionStatusResponse {
            status: "accepted".to_string(),
        }),
        |_: Vec<ActionStatusResponse>| (),
        actix_web::http::StatusCode::ACCEPTED,
    ))
}
