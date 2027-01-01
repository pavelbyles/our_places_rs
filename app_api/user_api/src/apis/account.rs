//! Self-service account changes: password, email, deactivation.

use super::{
    ActionStatusResponse, DeactivateRequest, EmailChangeRequest, PasswordChangeConfirm,
    PasswordChangeRequest, PasswordResetRequest, PasswordTokenRedeemRequest, UserResponse,
    map_user_to_response,
};
use actix_web::{HttpRequest, Responder, web};
use api_core::error::ApiError;
use api_core::response::{Payload, respond};
use chrono::Utc;
use common::oauth::PortalTarget;
use db_core::action_token::ActionTokenPurpose;
use db_core::models::{User, UserRole};
use rand::distr::{Alphanumeric, SampleString};
use sqlx::PgPool;
use tracing::Instrument;
use validator::Validate;

use crate::oauth::{GoogleOAuthConfig, GoogleOAuthService};

static ADMIN_BASE_URL_ENV: &str = "ADMIN_BASE_URL";

/// Base URL of the admin portal used when generating password setup/reset links.
pub(super) fn admin_base_url() -> String {
    std::env::var(ADMIN_BASE_URL_ENV)
        .unwrap_or_else(|_| "http://localhost:3012".to_string())
        .trim_end_matches('/')
        .to_string()
}

#[tracing::instrument(skip_all)]
#[utoipa::path(
    post,
    path = "/api/v1/users/profile/password/request",
    tag = "users",
    request_body = PasswordChangeRequest,
    responses(
        (status = 200, description = "Password change requested", body = UserResponse),
        (status = 400, description = "Validation error"),
        (status = 401, description = "Invalid credentials"),
        (status = 500, description = "Internal server error")
    )
)]
pub(super) async fn request_password_change(
    req: actix_web::HttpRequest,
    pool: web::Data<PgPool>,
    req_data: web::Json<PasswordChangeRequest>,
) -> Result<impl Responder, ApiError> {
    let payload = req_data.into_inner();
    payload.validate()?;

    let user = db_core::user::get_user_by_email(pool.get_ref(), &payload.email)
        .await
        .map_err(|_| ApiError::Unauthorized("Invalid credentials".to_string()))?;

    let current_password = payload.current_password.clone();
    let hash = user.password_hash.clone();
    let valid = tokio::task::spawn_blocking(move || bcrypt::verify(&current_password, &hash))
        .await
        .map_err(|_| ApiError::Internal)?
        .map_err(|_| ApiError::Unauthorized("Invalid credentials".to_string()))?;

    if !valid {
        return Err(ApiError::Unauthorized("Invalid credentials".to_string()));
    }

    let otp: String = Alphanumeric
        .sample_string(&mut rand::rng(), 6)
        .to_uppercase();

    tracing::info!("PASSWORD CHANGE CODE FOR {}: {}", payload.email, otp);

    let expiry = chrono::Utc::now() + chrono::Duration::minutes(30);

    // Reuse regenerate_verification_code, it just sets the code and expiry
    let updated =
        db_core::user::regenerate_verification_code(pool.get_ref(), &payload.email, &otp, expiry)
            .await
            .map_err(ApiError::Database)?;

    let user = updated.ok_or(ApiError::Internal)?;

    let pool_clone = pool.get_ref().clone();
    let email_clone = payload.email.clone();
    let first_name = user.first_name.clone();
    let otp_clone = otp.clone();

    tokio::spawn(async move {
        if let Ok(outbox) = db_core::email_outbox::insert_email_outbox(
            &pool_clone,
            &email_clone,
            "Password change request",
            common::email::EmailTemplate::PasswordResetOtp.as_str(),
            &serde_json::json!({
                "token": otp_clone,
                "code": otp_clone,
                "first_name": first_name,
            }),
            3,
        )
        .await
        {
            let publisher = api_core::email_publisher::EmailPublisher::from_env();
            let _ = publisher.publish_email_event(outbox.id).await;
        }
    });

    Ok(respond(
        &req,
        Payload::Item(map_user_to_response(user)),
        |_: Vec<UserResponse>| (),
        actix_web::http::StatusCode::OK,
    ))
}

#[tracing::instrument(skip_all)]
#[utoipa::path(
    post,
    path = "/api/v1/users/profile/password/confirm",
    tag = "users",
    request_body = PasswordChangeConfirm,
    responses(
        (status = 200, description = "Password updated", body = UserResponse),
        (status = 400, description = "Validation error / Invalid code"),
        (status = 401, description = "Invalid credentials / Expired code"),
        (status = 500, description = "Internal server error")
    )
)]
pub(super) async fn confirm_password_change(
    req: HttpRequest,
    pool: web::Data<PgPool>,
    req_data: web::Json<PasswordChangeConfirm>,
) -> Result<impl Responder, ApiError> {
    let payload = req_data.into_inner();
    payload.validate()?;

    let user = db_core::user::get_user_by_email(pool.get_ref(), &payload.email)
        .await
        .map_err(|_| ApiError::Unauthorized("Invalid user".to_string()))?;

    if let Some(code) = &user.verification_code
        && code == &payload.code
        && let Some(expiry) = user.verification_code_expires_at
        && expiry > Utc::now()
    {
        let new_password = payload.new_password.clone();
        let new_hash =
            tokio::task::spawn_blocking(move || bcrypt::hash(&new_password, bcrypt::DEFAULT_COST))
                .await
                .map_err(|_| ApiError::Internal)?
                .map_err(|_| ApiError::Internal)?;

        let updated = db_core::user::update_user_password(pool.get_ref(), user.id, new_hash)
            .await
            .map_err(ApiError::Database)?;

        return Ok(respond(
            &req,
            Payload::Item(map_user_to_response(updated)),
            |_: Vec<UserResponse>| (),
            actix_web::http::StatusCode::OK,
        ));
    }

    Err(ApiError::Unauthorized(
        "Invalid or expired verification code".to_string(),
    ))
}

#[tracing::instrument(skip_all)]
#[utoipa::path(
    post,
    path = "/api/v1/users/profile/email",
    tag = "users",
    request_body = EmailChangeRequest,
    responses(
        (status = 200, description = "Email updated", body = UserResponse),
        (status = 400, description = "Validation error / Email taken"),
        (status = 401, description = "Invalid credentials"),
        (status = 500, description = "Internal server error")
    )
)]
pub(super) async fn change_email(
    req: HttpRequest,
    pool: web::Data<PgPool>,
    req_data: web::Json<EmailChangeRequest>,
) -> Result<impl Responder, ApiError> {
    let payload = req_data.into_inner();
    payload.validate()?;

    let user = db_core::user::get_user_by_email(pool.get_ref(), &payload.email)
        .await
        .map_err(|_| ApiError::Unauthorized("Invalid credentials".to_string()))?;

    let current_password = payload.current_password.clone();
    let hash = user.password_hash.clone();
    let valid = tokio::task::spawn_blocking(move || bcrypt::verify(&current_password, &hash))
        .await
        .map_err(|_| ApiError::Internal)?
        .map_err(|_| ApiError::Unauthorized("Invalid credentials".to_string()))?;

    if !valid {
        return Err(ApiError::Unauthorized("Invalid credentials".to_string()));
    }

    let otp: String = Alphanumeric
        .sample_string(&mut rand::rng(), 6)
        .to_uppercase();

    tracing::info!(
        "VERIFICATION CODE FOR NEW EMAIL {}: {}",
        payload.new_email,
        otp
    );

    let expiry = chrono::Utc::now() + chrono::Duration::minutes(30);

    match db_core::user::update_user_email(pool.get_ref(), user.id, payload.new_email, otp, expiry)
        .await
    {
        Ok(updated) => Ok(respond(
            &req,
            Payload::Item(map_user_to_response(updated)),
            |_: Vec<UserResponse>| (),
            actix_web::http::StatusCode::OK,
        )),
        Err(e) => {
            if let db_core::error::DbError::Sqlx(ref sqlx_error) = e
                && let Some(db_error) = sqlx_error.as_database_error()
                && db_error.code().as_deref() == Some("23505")
            {
                let mut map = std::collections::HashMap::new();
                map.insert(
                    std::borrow::Cow::from("new_email"),
                    validator::ValidationErrorsKind::Field(vec![
                        validator::ValidationError::new("unique")
                            .with_message("Email already taken".into()),
                    ]),
                );
                return Err(ApiError::ValidationError(validator::ValidationErrors(map)));
            }
            Err(ApiError::Database(e))
        }
    }
}

#[tracing::instrument(skip_all)]
#[utoipa::path(
    post,
    path = "/api/v1/users/profile/deactivate",
    tag = "users",
    request_body = DeactivateRequest,
    responses(
        (status = 200, description = "Account deactivated", body = UserResponse),
        (status = 400, description = "Validation error"),
        (status = 401, description = "Invalid credentials"),
        (status = 500, description = "Internal server error")
    )
)]
pub(super) async fn deactivate_account(
    req: HttpRequest,
    pool: web::Data<PgPool>,
    req_data: web::Json<DeactivateRequest>,
) -> Result<impl Responder, ApiError> {
    let payload = req_data.into_inner();
    payload.validate()?;

    let user = db_core::user::get_user_by_email(pool.get_ref(), &payload.email)
        .await
        .map_err(|_| ApiError::Unauthorized("Invalid credentials".to_string()))?;

    let current_password = payload.current_password.clone();
    let hash = user.password_hash.clone();
    let valid = tokio::task::spawn_blocking(move || bcrypt::verify(&current_password, &hash))
        .await
        .map_err(|_| ApiError::Internal)?
        .map_err(|_| ApiError::Unauthorized("Invalid credentials".to_string()))?;

    if !valid {
        return Err(ApiError::Unauthorized("Invalid credentials".to_string()));
    }

    if user.roles.contains(&UserRole::Admin) {
        let other_admins = db_core::user::count_other_active_admins(pool.get_ref(), user.id)
            .await
            .map_err(ApiError::Database)?;
        if other_admins == 0 {
            return Err(ApiError::Forbidden(
                "Cannot deactivate the last active admin".to_string(),
            ));
        }
    }

    let updated = db_core::user::deactivate_user(pool.get_ref(), user.id)
        .await
        .map_err(ApiError::Database)?;

    Ok(respond(
        &req,
        Payload::Item(map_user_to_response(updated)),
        |_: Vec<UserResponse>| (),
        actix_web::http::StatusCode::OK,
    ))
}

/// Throttled (`60s`) transactional issuance and post-commit email dispatch of a single-use
/// password reset / initial password setup link targeting `base_url`.
pub(super) async fn issue_and_publish_password_reset_email(
    pool: &PgPool,
    user: &User,
    base_url: &str,
) -> Result<(), ApiError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| ApiError::Database(db_core::error::DbError::Sqlx(e)))?;

    if db_core::action_token::has_recent_password_reset_conn(&mut tx, user.id, 60)
        .await
        .map_err(ApiError::Database)?
    {
        let _ = tx.rollback().await;
        return Ok(());
    }

    let expires_at = Utc::now() + ActionTokenPurpose::PasswordReset.default_ttl();
    let raw_token = db_core::action_token::issue_action_token_conn(
        &mut tx,
        user.id,
        ActionTokenPurpose::PasswordReset,
        expires_at,
    )
    .await
    .map_err(ApiError::Database)?;

    let reset_url = format!("{base_url}/reset-password?token={raw_token}");
    let outbox_payload = serde_json::to_value(common::email::PasswordResetLinkEmailPayload {
        first_name: user.first_name.clone(),
        reset_url,
        expires_minutes: 30,
    })
    .map_err(|_| ApiError::Internal)?;
    let outbox = db_core::email_outbox::insert_email_outbox_conn(
        &mut tx,
        &user.email,
        "Reset your Our Places password",
        common::email::EmailTemplate::PasswordResetLink.as_str(),
        &outbox_payload,
        3,
    )
    .await
    .map_err(ApiError::Database)?;

    tx.commit()
        .await
        .map_err(|e| ApiError::Database(db_core::error::DbError::Sqlx(e)))?;

    let email_id = outbox.id;
    let user_id = user.id;
    tokio::spawn(
        async move {
            let publisher = api_core::email_publisher::EmailPublisher::from_env();
            if let Err(e) = publisher.publish_email_event(email_id).await {
                tracing::error!(%email_id, %user_id, error = ?e, "failed to publish password reset email event");
            }
        }
        .instrument(tracing::Span::current()),
    );

    Ok(())
}

/// Public endpoint requesting a single-use password-reset link.
/// Always returns `202 Accepted` regardless of whether an active account exists.
#[tracing::instrument(skip_all)]
#[utoipa::path(
    post,
    path = "/api/v1/users/password-reset/request",
    tag = "users",
    request_body = PasswordResetRequest,
    responses(
        (status = 202, description = "Reset request accepted", body = ActionStatusResponse),
        (status = 400, description = "Validation error"),
        (status = 500, description = "Internal server error"),
        (status = 503, description = "Target portal base URL unavailable in cloud")
    )
)]
pub(super) async fn request_password_reset(
    req: HttpRequest,
    pool: web::Data<PgPool>,
    oauth_service: Option<web::Data<GoogleOAuthService>>,
    req_data: web::Json<PasswordResetRequest>,
) -> Result<impl Responder, ApiError> {
    let payload = req_data.into_inner();
    payload.validate()?;

    let target_portal = payload.portal.unwrap_or(PortalTarget::Admin);
    let base_url = match oauth_service.as_ref() {
        Some(svc) => svc.portal_base_url(target_portal)?.to_string(),
        None => GoogleOAuthConfig::from_process_env()
            .map_err(|err| {
                tracing::error!(error = %err, "invalid OAuth portal config during password reset");
                ApiError::Internal
            })?
            .portal_base_url(target_portal)?
            .to_string(),
    };

    let normalized_email = payload.email.trim().to_lowercase();
    if let Some(user) =
        db_core::user::get_active_user_by_email_ci(pool.get_ref(), &normalized_email)
            .await
            .map_err(ApiError::Database)?
    {
        issue_and_publish_password_reset_email(pool.get_ref(), &user, &base_url).await?;
    }

    Ok(respond(
        &req,
        Payload::Item(ActionStatusResponse {
            status: "accepted".to_string(),
        }),
        |_: Vec<ActionStatusResponse>| (),
        actix_web::http::StatusCode::ACCEPTED,
    ))
}

/// Public endpoint redeeming a single-use password-setup or password-reset token.
#[tracing::instrument(skip_all)]
#[utoipa::path(
    post,
    path = "/api/v1/users/password-reset/confirm",
    tag = "users",
    request_body = PasswordTokenRedeemRequest,
    responses(
        (status = 200, description = "Password updated and active sessions revoked", body = ActionStatusResponse),
        (status = 400, description = "Validation error"),
        (status = 401, description = "Invalid or expired token"),
        (status = 500, description = "Internal server error")
    )
)]
pub(super) async fn confirm_password_reset(
    req: HttpRequest,
    pool: web::Data<PgPool>,
    req_data: web::Json<PasswordTokenRedeemRequest>,
) -> Result<impl Responder, ApiError> {
    let payload = req_data.into_inner();
    payload.validate()?;

    if !db_core::action_token::verify_open_password_token(pool.get_ref(), &payload.token)
        .await
        .map_err(ApiError::Database)?
    {
        return Err(ApiError::Unauthorized(
            "Invalid or expired password reset token".to_string(),
        ));
    }

    let new_password = payload.new_password;
    let password_hash =
        tokio::task::spawn_blocking(move || bcrypt::hash(&new_password, bcrypt::DEFAULT_COST))
            .await
            .map_err(|_| ApiError::Internal)?
            .map_err(|_| ApiError::Internal)?;

    let user_id = db_core::action_token::consume_action_token_and_set_password(
        pool.get_ref(),
        &payload.token,
        &password_hash,
    )
    .await
    .map_err(ApiError::Database)?
    .ok_or_else(|| ApiError::Unauthorized("Invalid or expired password reset token".to_string()))?;

    db_core::sessions::SessionsDb::new(pool.get_ref().clone())
        .delete_user_sessions(user_id, None)
        .await
        .map_err(|e| {
            tracing::error!(%user_id, error = ?e, "failed to revoke user sessions after password reset");
            ApiError::Internal
        })?;

    Ok(respond(
        &req,
        Payload::Item(ActionStatusResponse {
            status: "password_updated".to_string(),
        }),
        |_: Vec<ActionStatusResponse>| (),
        actix_web::http::StatusCode::OK,
    ))
}
