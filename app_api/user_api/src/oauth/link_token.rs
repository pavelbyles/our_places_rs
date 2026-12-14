//! Short-lived domain-separated HS256 token minting and verification for interstitial account linking.

use api_core::error::ApiError;
use chrono::{Duration, Utc};
use common::oauth::{
    OAUTH_LINK_DOMAIN, OAUTH_LINK_PURPOSE, OAUTH_LINK_TOKEN_INVALID, OAuthLinkClaims,
    OAuthProvider, PortalTarget, normalize_oauth_email, normalize_oauth_subject,
};
use hmac::{Hmac, KeyInit, Mac};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use sha2::Sha256;
use uuid::Uuid;

const LINK_TOKEN_TTL_SECONDS: i64 = 300;
const LINK_TOKEN_LEEWAY_SECONDS: u64 = 10;

fn derive_link_signing_key(jwt_secret: &str) -> Result<[u8; 32], ApiError> {
    let mut mac = Hmac::<Sha256>::new_from_slice(jwt_secret.as_bytes()).map_err(|err| {
        tracing::error!(error = %err, "failed to initialize link token HMAC key");
        ApiError::Internal
    })?;
    mac.update(OAUTH_LINK_DOMAIN.as_bytes());
    let result = mac.finalize().into_bytes();
    let mut key = [0u8; 32];
    key.copy_from_slice(&result);
    Ok(key)
}

/// Mints a 5-minute HS256 `op_oauth_link` token binding the verified Google identity to `user_id`.
pub fn mint_link_token(
    jwt_secret: &str,
    user_id: Uuid,
    subject: &str,
    provider_email: &str,
    portal: PortalTarget,
) -> Result<String, ApiError> {
    let key = derive_link_signing_key(jwt_secret)?;
    let exp = (Utc::now() + Duration::seconds(LINK_TOKEN_TTL_SECONDS)).timestamp();

    let claims = OAuthLinkClaims {
        purpose: OAUTH_LINK_PURPOSE.to_string(),
        user_id,
        provider: OAuthProvider::Google,
        subject: subject.to_string(),
        provider_email: provider_email.to_string(),
        portal,
        exp,
    };

    let encoding_key = EncodingKey::from_secret(&key).map_err(|err| {
        tracing::error!(error = %err, "failed to create OAuth link encoding key");
        ApiError::Internal
    })?;

    encode(&Header::new(Algorithm::HS256), &claims, &encoding_key).map_err(|err| {
        tracing::error!(error = %err, "failed to encode OAuth link token");
        ApiError::Internal
    })
}

/// Verifies a `link_token` against domain-separated HMAC key, `purpose`, `portal`, and `exp`.
pub fn verify_link_token(
    jwt_secret: &str,
    token: &str,
    expected_portal: PortalTarget,
) -> Result<OAuthLinkClaims, ApiError> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Err(ApiError::OAuthUnauthorized {
            code: OAUTH_LINK_TOKEN_INVALID,
            message: "Link confirmation session is missing or expired.".to_string(),
        });
    }

    let key = derive_link_signing_key(jwt_secret)?;
    let decoding_key = DecodingKey::from_secret(&key).map_err(|err| {
        tracing::error!(error = %err, "failed to create OAuth link decoding key");
        ApiError::Internal
    })?;
    let mut validation = Validation::new(Algorithm::HS256);
    validation.leeway = LINK_TOKEN_LEEWAY_SECONDS;
    validation.validate_exp = true;
    validation.set_required_spec_claims(&["exp"]);

    let data = decode::<OAuthLinkClaims>(trimmed, &decoding_key, &validation).map_err(|err| {
        tracing::warn!(error = %err, "invalid or expired OAuth link token");
        ApiError::OAuthUnauthorized {
            code: OAUTH_LINK_TOKEN_INVALID,
            message:
                "Your link confirmation session has expired. Please sign in with Google again."
                    .to_string(),
        }
    })?;

    let claims = data.claims;
    if claims.purpose != OAUTH_LINK_PURPOSE
        || claims.portal != expected_portal
        || claims.provider != OAuthProvider::Google
        || normalize_oauth_subject(&claims.subject).is_none()
        || normalize_oauth_email(&claims.provider_email).is_none()
    {
        tracing::warn!("OAuth link token claim validation failed");
        return Err(ApiError::OAuthUnauthorized {
            code: OAUTH_LINK_TOKEN_INVALID,
            message: "Invalid link confirmation token. Please sign in with Google again."
                .to_string(),
        });
    }

    Ok(claims)
}
