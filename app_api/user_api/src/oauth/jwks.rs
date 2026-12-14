//! Lazy, single-flight Google JWKS cache and OIDC ID token verifier.

use std::time::{Duration, Instant};

use api_core::error::ApiError;
use chrono::Utc;
use common::oauth::{
    OAUTH_EMAIL_UNVERIFIED, OAUTH_INVALID_ID_TOKEN, OAUTH_TOKEN_EXCHANGE_FAILED,
    normalize_oauth_email, normalize_oauth_subject, resolve_oauth_names,
};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::JwkSet};
use serde::Deserialize;
use subtle::ConstantTimeEq;
use tokio::sync::{Mutex, RwLock};

use super::config::GOOGLE_ALLOWED_ISSUERS;
use super::read_bounded_body;

const MIN_JWKS_TTL_SECS: u64 = 300;
const MAX_JWKS_TTL_SECS: u64 = 86_400;
const DEFAULT_JWKS_TTL_SECS: u64 = 3_600;
const KID_MISS_COOLDOWN: Duration = Duration::from_secs(60);
const EMPTY_CACHE_BACKOFF: Duration = Duration::from_secs(5);
const MAX_FUTURE_IAT_SKEW_SECS: i64 = 300;
const EXP_LEEWAY_SECS: u64 = 60;
const MAX_JWKS_BODY_BYTES: usize = 256 * 1024;
const JWKS_REFRESH_COUNTER: &str = "oauth_jwks_refresh_total";

/// Validated, normalized Google OIDC identity claims extracted from an ID token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedGoogleClaims {
    /// Immutable Google OpenID `sub` identifier (trimmed, validated).
    pub subject: String,
    /// Verified, normalized lowercase email address.
    pub email: String,
    /// Sanitized first name derived from `given_name` / `name` / email local-part.
    pub first_name: String,
    /// Sanitized last name (empty allowed for mononym users).
    pub last_name: String,
}

#[derive(Debug, Deserialize)]
struct GoogleIdTokenClaims {
    sub: String,
    email: Option<String>,
    #[serde(default)]
    email_verified: Option<bool>,
    nonce: Option<String>,
    iat: i64,
    given_name: Option<String>,
    family_name: Option<String>,
    name: Option<String>,
}

#[derive(Default)]
struct JwksState {
    keys: Option<JwkSet>,
    expires_at: Option<Instant>,
    last_refresh_attempt: Option<Instant>,
}

/// Shared lazy Google JWKS cache protected by `RwLock` + single-flight `Mutex`.
#[derive(Default)]
pub struct JwksCache {
    state: RwLock<JwksState>,
    refresh_lock: Mutex<()>,
}

impl std::fmt::Debug for JwksCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JwksCache").finish_non_exhaustive()
    }
}

/// Parses `Cache-Control: max-age=<secs>` clamped into `[300, 86400]`, defaulting to `3600`.
pub fn parse_cache_control_max_age(header_value: &str) -> u64 {
    for directive in header_value.split(',') {
        let trimmed = directive.trim();
        if let Some((name, val)) = trimmed.split_once('=')
            && name.trim().eq_ignore_ascii_case("max-age")
        {
            let clean = val.trim().trim_matches('"');
            if let Ok(secs) = clean.parse::<u64>() {
                return secs.clamp(MIN_JWKS_TTL_SECS, MAX_JWKS_TTL_SECS);
            }
        }
    }
    DEFAULT_JWKS_TTL_SECS
}

fn find_decoding_key(jwk_set: &JwkSet, kid: &str) -> Result<DecodingKey, ApiError> {
    let jwk = jwk_set.find(kid).ok_or_else(|| {
        tracing::warn!(kid, "Google ID token kid not found in JWKS");
        ApiError::OAuthUnauthorized {
            code: OAUTH_INVALID_ID_TOKEN,
            message: "Unable to verify Google sign-in token key.".to_string(),
        }
    })?;
    DecodingKey::from_jwk(jwk).map_err(|err| {
        tracing::warn!(kid, error = %err, "Google JWK conversion failed");
        ApiError::OAuthUnauthorized {
            code: OAUTH_INVALID_ID_TOKEN,
            message: "Unable to verify Google sign-in token key.".to_string(),
        }
    })
}

async fn fetch_jwks(client: &reqwest::Client, jwks_url: &str) -> Result<(JwkSet, u64), ApiError> {
    let response = client.get(jwks_url).send().await.map_err(|err| {
        tracing::error!(error = %err.without_url(), "Google JWKS request failed");
        ApiError::OAuthBadGateway {
            code: OAUTH_TOKEN_EXCHANGE_FAILED,
            message: "Unable to reach Google sign-in verification service.".to_string(),
        }
    })?;

    let status = response.status();
    if !status.is_success() {
        tracing::error!(status = %status, "Google JWKS endpoint returned error status");
        return Err(ApiError::OAuthBadGateway {
            code: OAUTH_TOKEN_EXCHANGE_FAILED,
            message: "Google sign-in verification service returned an error.".to_string(),
        });
    }

    let ttl = response
        .headers()
        .get(reqwest::header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .map(parse_cache_control_max_age)
        .unwrap_or(DEFAULT_JWKS_TTL_SECS);

    let bytes = read_bounded_body(response, MAX_JWKS_BODY_BYTES, "jwks")
        .await
        .map_err(|_| ApiError::OAuthBadGateway {
            code: OAUTH_TOKEN_EXCHANGE_FAILED,
            message: "Google sign-in verification payload was invalid or too large.".to_string(),
        })?;

    let jwk_set: JwkSet = serde_json::from_slice(&bytes).map_err(|err| {
        tracing::error!(error = %err, "Failed to parse Google JWKS JSON");
        ApiError::OAuthBadGateway {
            code: OAUTH_TOKEN_EXCHANGE_FAILED,
            message: "Google sign-in verification payload was malformed.".to_string(),
        }
    })?;

    Ok((jwk_set, ttl))
}

impl JwksCache {
    /// Verifies a Google OIDC RS256 ID token against lazily cached JWKS and full claim rules.
    #[tracing::instrument(skip_all)]
    pub async fn verify_id_token(
        &self,
        client: &reqwest::Client,
        jwks_url: &str,
        id_token: &str,
        expected_audience: &str,
        expected_nonce: &str,
    ) -> Result<VerifiedGoogleClaims, ApiError> {
        let header = decode_header(id_token).map_err(|err| {
            tracing::warn!(error = %err, "Failed to decode Google ID token header");
            ApiError::OAuthUnauthorized {
                code: OAUTH_INVALID_ID_TOKEN,
                message: "Google sign-in returned an invalid token header.".to_string(),
            }
        })?;

        if header.alg != Algorithm::RS256 {
            tracing::warn!(alg = ?header.alg, "Rejected non-RS256 Google ID token");
            return Err(ApiError::OAuthUnauthorized {
                code: OAUTH_INVALID_ID_TOKEN,
                message: "Google sign-in returned an unsupported token algorithm.".to_string(),
            });
        }

        let Some(kid) = header
            .kid
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(str::to_string)
        else {
            tracing::warn!("Rejected Google ID token missing kid header before JWKS refresh");
            return Err(ApiError::OAuthUnauthorized {
                code: OAUTH_INVALID_ID_TOKEN,
                message: "Google sign-in token is missing a key identifier.".to_string(),
            });
        };

        let decoding_key = self.resolve_decoding_key(client, jwks_url, &kid).await?;
        validate_id_token_claims(id_token, &decoding_key, expected_audience, expected_nonce)
    }

    async fn resolve_decoding_key(
        &self,
        client: &reqwest::Client,
        jwks_url: &str,
        kid: &str,
    ) -> Result<DecodingKey, ApiError> {
        if let Some(key) = self.try_read_fresh_key(kid).await {
            return Ok(key);
        }

        let _refresh_guard = self.refresh_lock.lock().await;

        {
            let state = self.state.read().await;
            let now = Instant::now();
            let is_fresh = state.expires_at.is_some_and(|exp| now < exp);

            if let Some(keys) = state.keys.as_ref()
                && is_fresh
                && let Ok(key) = find_decoding_key(keys, kid)
            {
                return Ok(key);
            }

            if state.keys.is_none() {
                if state
                    .last_refresh_attempt
                    .is_some_and(|t| t.elapsed() < EMPTY_CACHE_BACKOFF)
                {
                    tracing::warn!("Google JWKS empty-cache backoff active; failing fast");
                    return Err(ApiError::OAuthBadGateway {
                        code: OAUTH_TOKEN_EXCHANGE_FAILED,
                        message: "Google sign-in verification is temporarily unavailable."
                            .to_string(),
                    });
                }
            } else if is_fresh
                && state
                    .last_refresh_attempt
                    .is_some_and(|t| t.elapsed() < KID_MISS_COOLDOWN)
            {
                tracing::warn!(kid, "Google JWKS kid-miss cooldown active; failing fast");
                return Err(ApiError::OAuthUnauthorized {
                    code: OAUTH_INVALID_ID_TOKEN,
                    message: "Google sign-in token key is unrecognized.".to_string(),
                });
            } else if !is_fresh
                && state
                    .last_refresh_attempt
                    .is_some_and(|t| t.elapsed() < EMPTY_CACHE_BACKOFF)
                && let Some(keys) = state.keys.as_ref()
            {
                if let Ok(key) = find_decoding_key(keys, kid) {
                    return Ok(key);
                }
                return Err(ApiError::OAuthBadGateway {
                    code: OAUTH_TOKEN_EXCHANGE_FAILED,
                    message: "Google sign-in verification is temporarily unavailable.".to_string(),
                });
            }
        }

        let attempt_started = Instant::now();
        match fetch_jwks(client, jwks_url).await {
            Ok((new_keys, ttl_secs)) => {
                metrics::counter!(JWKS_REFRESH_COUNTER, "outcome" => "ok").increment(1);
                let result = find_decoding_key(&new_keys, kid);
                let mut state = self.state.write().await;
                state.keys = Some(new_keys);
                state.expires_at = Some(Instant::now() + Duration::from_secs(ttl_secs));
                state.last_refresh_attempt = Some(attempt_started);
                result
            }
            Err(fetch_err) => {
                metrics::counter!(JWKS_REFRESH_COUNTER, "outcome" => "error").increment(1);
                let mut state = self.state.write().await;
                state.last_refresh_attempt = Some(attempt_started);
                if let Some(stale_keys) = state.keys.as_ref()
                    && let Ok(key) = find_decoding_key(stale_keys, kid)
                {
                    tracing::warn!(
                        kid,
                        "Using retained stale Google JWKS key after transient refresh failure"
                    );
                    return Ok(key);
                }
                Err(fetch_err)
            }
        }
    }

    async fn try_read_fresh_key(&self, kid: &str) -> Option<DecodingKey> {
        let state = self.state.read().await;
        let is_fresh = state.expires_at.is_some_and(|exp| Instant::now() < exp);
        if !is_fresh {
            return None;
        }
        state
            .keys
            .as_ref()
            .and_then(|keys| find_decoding_key(keys, kid).ok())
    }

    #[cfg(test)]
    pub(crate) async fn test_rewind_timers(
        &self,
        expire_cache: bool,
        rewind_attempt_by: Option<Duration>,
    ) {
        let mut state = self.state.write().await;
        if expire_cache {
            state.expires_at = Instant::now().checked_sub(Duration::from_secs(1));
        }
        if let Some(delta) = rewind_attempt_by {
            state.last_refresh_attempt = Instant::now().checked_sub(delta);
        }
    }
}

fn validate_id_token_claims(
    id_token: &str,
    decoding_key: &DecodingKey,
    expected_audience: &str,
    expected_nonce: &str,
) -> Result<VerifiedGoogleClaims, ApiError> {
    let mut validation = Validation::new(Algorithm::RS256);
    validation.set_audience(&[expected_audience]);
    validation.set_issuer(&GOOGLE_ALLOWED_ISSUERS);
    validation.leeway = EXP_LEEWAY_SECS;
    validation.validate_exp = true;
    validation.validate_nbf = true;
    validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);

    let token_data =
        decode::<GoogleIdTokenClaims>(id_token, decoding_key, &validation).map_err(|err| {
            tracing::warn!(error = %err, "Google ID token verification failed");
            ApiError::OAuthUnauthorized {
                code: OAUTH_INVALID_ID_TOKEN,
                message: "Google sign-in token verification failed.".to_string(),
            }
        })?;

    let claims = token_data.claims;
    let now_ts = Utc::now().timestamp();
    if claims.iat > now_ts + MAX_FUTURE_IAT_SKEW_SECS {
        tracing::warn!(
            iat = claims.iat,
            now_ts,
            "Rejected Google ID token issued in the future"
        );
        return Err(ApiError::OAuthUnauthorized {
            code: OAUTH_INVALID_ID_TOKEN,
            message: "Google sign-in token timestamp is invalid.".to_string(),
        });
    }

    let nonce_matches = claims
        .nonce
        .as_deref()
        .is_some_and(|actual| bool::from(actual.as_bytes().ct_eq(expected_nonce.as_bytes())));
    if !nonce_matches {
        tracing::warn!("Rejected Google ID token with missing or mismatched nonce");
        return Err(ApiError::OAuthUnauthorized {
            code: OAUTH_INVALID_ID_TOKEN,
            message: "Google sign-in session verification failed.".to_string(),
        });
    }

    if claims.email_verified != Some(true) {
        tracing::warn!("Rejected Google ID token without email_verified=true");
        return Err(ApiError::OAuthUnauthorized {
            code: OAUTH_EMAIL_UNVERIFIED,
            message: "Your Google account email must be verified before signing in.".to_string(),
        });
    }

    let subject = normalize_oauth_subject(&claims.sub).ok_or_else(|| {
        tracing::warn!("Rejected Google ID token with invalid sub claim");
        ApiError::OAuthUnauthorized {
            code: OAUTH_INVALID_ID_TOKEN,
            message: "Google sign-in token contained an invalid account identifier.".to_string(),
        }
    })?;

    let email =
        normalize_oauth_email(claims.email.as_deref().unwrap_or_default()).ok_or_else(|| {
            tracing::warn!("Rejected Google ID token with invalid email claim");
            ApiError::OAuthUnauthorized {
                code: OAUTH_INVALID_ID_TOKEN,
                message: "Google sign-in did not provide a valid email address.".to_string(),
            }
        })?;

    let (first_name, last_name) = resolve_oauth_names(
        claims.given_name.as_deref(),
        claims.family_name.as_deref(),
        claims.name.as_deref(),
        &email,
    );

    Ok(VerifiedGoogleClaims {
        subject,
        email,
        first_name,
        last_name,
    })
}
