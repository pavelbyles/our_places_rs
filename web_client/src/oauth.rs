//! Portal-side Google OAuth 2.0 configuration, domain-separated HS256 cookie signers,
//! PKCE helpers, and redirect-loop-safe return path sanitization.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{Duration, Utc};
use common::locale::SupportedLocale;
use common::oauth::{
    OAUTH_LINK_DOMAIN, OAUTH_LINK_PURPOSE, OAUTH_STATE_DOMAIN, OAUTH_STATE_PURPOSE,
    OAuthFlowIntent, OAuthLinkClaims, OAuthProvider, PortalTarget,
};
use hmac::{Hmac, KeyInit, Mac};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use thiserror::Error;
use url::Url;

static GOOGLE_CLIENT_ID_ENV: &str = "GOOGLE_CLIENT_ID";
static GOOGLE_OAUTH_AUTH_URL_ENV: &str = "GOOGLE_OAUTH_AUTH_URL";
static GUEST_PORTAL_URL_ENV: &str = "GUEST_PORTAL_URL";
static ADMIN_BASE_URL_ENV: &str = "ADMIN_BASE_URL";
static ENABLE_HSTS_ENV: &str = "ENABLE_HSTS";
static K_SERVICE_ENV: &str = "K_SERVICE";
static RUN_ENV_ENV: &str = "RUN_ENV";
static JWT_SECRET_ENV: &str = "JWT_SECRET";

/// Default Google OAuth 2.0 authorization endpoint.
pub const DEFAULT_GOOGLE_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";

/// Default local guest portal URL when HSTS/cloud mode is off.
pub const LOCAL_GUEST_PORTAL_URL: &str = "http://localhost:3010";

/// Default local admin portal URL when HSTS/cloud mode is off.
pub const LOCAL_ADMIN_BASE_URL: &str = "http://localhost:3012";

/// Transient `HttpOnly` cookie holding signed PKCE/state/nonce/redirect claims.
pub const OAUTH_STATE_COOKIE_NAME: &str = "op_oauth_state";

/// Scoped `HttpOnly` cookie holding the short-lived interstitial password-link confirmation token.
pub const OAUTH_LINK_COOKIE_NAME: &str = "op_oauth_link";

/// Lifetime in seconds of `op_oauth_state` (`10` minutes).
pub const OAUTH_STATE_TTL_SECS: i64 = 600;

/// Lifetime in seconds of `op_oauth_link` (`5` minutes).
pub const OAUTH_LINK_TTL_SECS: i64 = 300;

/// Maximum JWT clock-skew leeway in seconds permitted when decoding OAuth cookies.
pub const OAUTH_JWT_LEEWAY_SECS: u64 = 10;

/// Startup configuration errors for portal Google OAuth setup.
#[derive(Debug, Error)]
pub enum OAuthPortalConfigError {
    /// A mock/test Google authorization URL override was supplied in Cloud Run or Production.
    #[error("Refusing to start in cloud/production with OAuth test override '{0}' set")]
    TestOverrideInCloud(&'static str),
    /// Configured `GOOGLE_OAUTH_AUTH_URL` could not be parsed as an HTTP(S) URL.
    #[error("GOOGLE_OAUTH_AUTH_URL is not a valid URL")]
    InvalidAuthUrl,
}

/// Errors raised when initializing or verifying signed OAuth cookies.
#[derive(Debug, Error)]
pub enum OAuthCookieError {
    /// `JWT_SECRET` environment variable is missing or blank.
    #[error("JWT_SECRET is not set")]
    MissingJwtSecret,
    /// Cookie token encoding or key derivation failed.
    #[error("OAuth cookie token operation failed")]
    CryptoFailure,
    /// Cookie token signature, expiry, purpose, or portal did not validate.
    #[error("OAuth cookie token is missing, expired, or invalid")]
    InvalidToken,
}

/// Portal-level Google OAuth runtime settings (holds only public client ID + endpoints, never
/// `GOOGLE_CLIENT_SECRET`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleOAuthPortalConfig {
    /// Public Google OAuth client ID.
    pub client_id: String,
    /// Authorization endpoint (`https://accounts.google.com/o/oauth2/v2/auth` unless overridden locally).
    pub auth_url: String,
    /// Normalized portal base URL without trailing slash.
    pub portal_base_url: String,
}

fn non_empty_trimmed(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn normalize_base_url(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
}

impl GoogleOAuthPortalConfig {
    /// Reads portal OAuth configuration from process environment variables.
    ///
    /// Returns `Ok(None)` when Google Sign-In is disabled (`GOOGLE_CLIENT_ID` unset or missing
    /// cloud/HSTS base URL). Returns `Err(...)` on Cloud Run test-override safety violations.
    pub fn from_process_env(portal: PortalTarget) -> Result<Option<Self>, OAuthPortalConfigError> {
        Self::from_env(portal, |key| std::env::var(key).ok())
    }

    /// Reads portal OAuth configuration from a custom environment lookup closure.
    pub fn from_env(
        portal: PortalTarget,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Option<Self>, OAuthPortalConfigError> {
        let is_cloud = non_empty_trimmed(env(K_SERVICE_ENV)).is_some()
            || env(RUN_ENV_ENV).is_some_and(|v| v.trim().eq_ignore_ascii_case("production"));

        if is_cloud && non_empty_trimmed(env(GOOGLE_OAUTH_AUTH_URL_ENV)).is_some() {
            return Err(OAuthPortalConfigError::TestOverrideInCloud(
                GOOGLE_OAUTH_AUTH_URL_ENV,
            ));
        }

        let Some(client_id) = non_empty_trimmed(env(GOOGLE_CLIENT_ID_ENV)) else {
            return Ok(None);
        };

        let auth_url = non_empty_trimmed(env(GOOGLE_OAUTH_AUTH_URL_ENV))
            .unwrap_or_else(|| DEFAULT_GOOGLE_AUTH_URL.to_string());
        let parsed = Url::parse(&auth_url).map_err(|_| OAuthPortalConfigError::InvalidAuthUrl)?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(OAuthPortalConfigError::InvalidAuthUrl);
        }

        let hsts_enabled =
            env(ENABLE_HSTS_ENV).is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));

        let portal_base_url = match portal {
            PortalTarget::Guest => match normalize_base_url(env(GUEST_PORTAL_URL_ENV)) {
                Some(url) => url,
                None if is_cloud || hsts_enabled => {
                    tracing::error!(
                        "GOOGLE_CLIENT_ID is set cleanly but GUEST_PORTAL_URL is missing in cloud/HSTS mode; disabling Google Sign-In on guest portal"
                    );
                    return Ok(None);
                }
                None => LOCAL_GUEST_PORTAL_URL.to_string(),
            },
            PortalTarget::Admin => match normalize_base_url(env(ADMIN_BASE_URL_ENV)) {
                Some(url) => url,
                None if is_cloud || hsts_enabled => {
                    tracing::error!(
                        "GOOGLE_CLIENT_ID is set cleanly but ADMIN_BASE_URL is missing in cloud/HSTS mode; disabling Google Sign-In on admin portal"
                    );
                    return Ok(None);
                }
                None => LOCAL_ADMIN_BASE_URL.to_string(),
            },
        };

        Ok(Some(Self {
            client_id,
            auth_url,
            portal_base_url,
        }))
    }

    /// Callback URI registered on Google OAuth for this portal (`{base}/auth/google/callback`).
    pub fn redirect_uri(&self) -> String {
        format!("{}/auth/google/callback", self.portal_base_url)
    }

    /// Extracts strictly `scheme://host[:port]` from `auth_url` for CSP `form-action`.
    pub fn auth_origin(&self) -> Option<String> {
        let parsed = Url::parse(&self.auth_url).ok()?;
        let host = parsed.host_str()?;
        let origin = match parsed.port() {
            Some(port) => format!("{}://{}:{}", parsed.scheme(), host, port),
            None => format!("{}://{}", parsed.scheme(), host),
        };
        Some(origin)
    }

    /// Constructs the full Google OAuth 2.0 / OIDC authorization redirect URL.
    pub fn build_authorize_url(
        &self,
        state: &str,
        nonce: &str,
        code_challenge: &str,
    ) -> Result<String, OAuthPortalConfigError> {
        let mut url =
            Url::parse(&self.auth_url).map_err(|_| OAuthPortalConfigError::InvalidAuthUrl)?;
        url.query_pairs_mut()
            .append_pair("client_id", &self.client_id)
            .append_pair("redirect_uri", &self.redirect_uri())
            .append_pair("response_type", "code")
            .append_pair("scope", "openid email profile")
            .append_pair("state", state)
            .append_pair("nonce", nonce)
            .append_pair("code_challenge", code_challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("prompt", "select_account");
        Ok(url.into())
    }
}

/// Signed claims persisted inside `op_oauth_state` during an OAuth redirect round-trip.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthStateClaims {
    /// Domain purpose discriminator (`OAUTH_STATE_PURPOSE`).
    pub purpose: String,
    /// Portal that initiated the round-trip.
    pub portal: PortalTarget,
    /// CSPRNG CSRF state token.
    pub state: String,
    /// CSPRNG OIDC nonce bound to the Google ID token.
    pub nonce: String,
    /// PKCE code verifier sent later to `user_api` during back-channel exchange.
    pub code_verifier: String,
    /// Validated relative post-login redirect path.
    pub next: String,
    /// Active guest portal locale at initiation time.
    pub locale: SupportedLocale,
    /// Typed intent (`Login` vs `Link { initiating_user_id }`).
    pub flow: OAuthFlowIntent,
    /// Expiration UNIX timestamp in seconds.
    pub exp: i64,
}

impl fmt::Debug for OAuthStateClaims {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthStateClaims")
            .field("purpose", &self.purpose)
            .field("portal", &self.portal)
            .field("state", &"[REDACTED]")
            .field("nonce", &"[REDACTED]")
            .field("code_verifier", &"[REDACTED]")
            .field("next", &self.next)
            .field("locale", &self.locale)
            .field("flow", &self.flow)
            .field("exp", &self.exp)
            .finish()
    }
}

fn derive_domain_key(secret: &str, domain: &str) -> Result<[u8; 32], OAuthCookieError> {
    if secret.trim().is_empty() {
        return Err(OAuthCookieError::MissingJwtSecret);
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
        .map_err(|_| OAuthCookieError::CryptoFailure)?;
    mac.update(domain.as_bytes());
    let digest = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    Ok(out)
}

/// Domain-separated HS256 JWT signer/verifier for `op_oauth_state` and `op_oauth_link` cookies.
#[derive(Clone)]
pub struct OAuthCookieSigner {
    state_key: [u8; 32],
    link_key: [u8; 32],
}

impl fmt::Debug for OAuthCookieSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthCookieSigner")
            .field("state_key", &"[REDACTED]")
            .field("link_key", &"[REDACTED]")
            .finish()
    }
}

impl OAuthCookieSigner {
    /// Initializes cookie signing keys derived via `HMAC-SHA256(JWT_SECRET, domain)`.
    pub fn from_process_env() -> Result<Self, OAuthCookieError> {
        let secret = std::env::var(JWT_SECRET_ENV)
            .ok()
            .filter(|s| !s.trim().is_empty())
            .ok_or(OAuthCookieError::MissingJwtSecret)?;
        Self::new(&secret)
    }

    /// Initializes cookie signing keys from an explicit `JWT_SECRET`.
    pub fn new(jwt_secret: &str) -> Result<Self, OAuthCookieError> {
        Ok(Self {
            state_key: derive_domain_key(jwt_secret, OAUTH_STATE_DOMAIN)?,
            link_key: derive_domain_key(jwt_secret, OAUTH_LINK_DOMAIN)?,
        })
    }

    /// Builds and signs a 10-minute `OAuthStateClaims` JWT for `op_oauth_state`.
    #[allow(clippy::too_many_arguments)]
    pub fn mint_state_token(
        &self,
        portal: PortalTarget,
        state: String,
        nonce: String,
        code_verifier: String,
        next: String,
        locale: SupportedLocale,
        flow: OAuthFlowIntent,
    ) -> Result<String, OAuthCookieError> {
        let claims = OAuthStateClaims {
            purpose: OAUTH_STATE_PURPOSE.to_string(),
            portal,
            state,
            nonce,
            code_verifier,
            next,
            locale,
            flow,
            exp: (Utc::now() + Duration::seconds(OAUTH_STATE_TTL_SECS)).timestamp(),
        };
        self.sign_state(&claims)
    }

    /// Encodes `OAuthStateClaims` using the state cookie HMAC key.
    pub fn sign_state(&self, claims: &OAuthStateClaims) -> Result<String, OAuthCookieError> {
        let encoding_key = EncodingKey::from_secret(&self.state_key)
            .map_err(|_| OAuthCookieError::CryptoFailure)?;
        encode(&Header::new(Algorithm::HS256), claims, &encoding_key)
            .map_err(|_| OAuthCookieError::CryptoFailure)
    }

    /// Verifies an `op_oauth_state` JWT (`leeway <= 10s`, `purpose`, `portal`).
    pub fn verify_state(
        &self,
        token: &str,
        expected_portal: PortalTarget,
    ) -> Result<OAuthStateClaims, OAuthCookieError> {
        let decoding_key = DecodingKey::from_secret(&self.state_key)
            .map_err(|_| OAuthCookieError::CryptoFailure)?;
        let mut validation = Validation::new(Algorithm::HS256);
        validation.leeway = OAUTH_JWT_LEEWAY_SECS;
        validation.validate_exp = true;
        validation.set_required_spec_claims(&["exp"]);

        let data = decode::<OAuthStateClaims>(token.trim(), &decoding_key, &validation)
            .map_err(|_| OAuthCookieError::InvalidToken)?;
        let claims = data.claims;
        if claims.purpose != OAUTH_STATE_PURPOSE || claims.portal != expected_portal {
            return Err(OAuthCookieError::InvalidToken);
        }
        Ok(claims)
    }

    /// Verifies an `op_oauth_link` JWT (`leeway <= 10s`, `purpose`, `portal`).
    pub fn verify_link(
        &self,
        token: &str,
        expected_portal: PortalTarget,
    ) -> Result<OAuthLinkClaims, OAuthCookieError> {
        let decoding_key = DecodingKey::from_secret(&self.link_key)
            .map_err(|_| OAuthCookieError::CryptoFailure)?;
        let mut validation = Validation::new(Algorithm::HS256);
        validation.leeway = OAUTH_JWT_LEEWAY_SECS;
        validation.validate_exp = true;
        validation.set_required_spec_claims(&["exp"]);

        let data = decode::<OAuthLinkClaims>(token.trim(), &decoding_key, &validation)
            .map_err(|_| OAuthCookieError::InvalidToken)?;
        let claims = data.claims;
        if claims.purpose != OAUTH_LINK_PURPOSE
            || claims.portal != expected_portal
            || claims.provider != OAuthProvider::Google
        {
            return Err(OAuthCookieError::InvalidToken);
        }
        Ok(claims)
    }

    #[cfg(test)]
    pub(crate) fn sign_link_for_test(
        &self,
        claims: &OAuthLinkClaims,
    ) -> Result<String, OAuthCookieError> {
        let encoding_key = EncodingKey::from_secret(&self.link_key)
            .map_err(|_| OAuthCookieError::CryptoFailure)?;
        encode(&Header::new(Algorithm::HS256), claims, &encoding_key)
            .map_err(|_| OAuthCookieError::CryptoFailure)
    }
}

/// Generates a 32-byte CSPRNG URL-safe base64 (no-pad) secret for OAuth `state` / `nonce`.
pub fn generate_random_token() -> String {
    let mut bytes = [0u8; 32];
    rand::fill(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Generates a PKCE `(code_verifier, S256 code_challenge)` pair.
pub fn generate_pkce_pair() -> (String, String) {
    let verifier = generate_random_token();
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(digest);
    (verifier, challenge)
}

/// Constant-time equality comparison for OAuth CSRF `state` parameters.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

/// Sanitizes an OAuth post-login redirect target using [`crate::redirect::safe_redirect`] and
/// additionally rejects `/auth/google*` and `/logout` targets to avoid redirect loops.
pub fn safe_oauth_redirect(raw: Option<&str>, fallback: &str) -> String {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return fallback.to_string();
    };

    let sanitized = crate::redirect::safe_redirect(trimmed);
    // `safe_redirect` returns "/" on any rejected target. Distinguish an intentional "/" path from
    // an open-redirect rejection (e.g., "https://evil.com" or "//evil").
    if sanitized != trimmed {
        return fallback.to_string();
    }

    let path_only = sanitized.split(['?', '#']).next().unwrap_or(sanitized);
    if path_only == "/auth/google"
        || path_only.starts_with("/auth/google/")
        || path_only == "/logout"
        || path_only.starts_with("/logout/")
        || path_only.ends_with("/logout")
    {
        return fallback.to_string();
    }

    sanitized.to_string()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use common::oauth::{OAUTH_LINK_PURPOSE, OAuthLinkClaims, OAuthProvider};
    use uuid::Uuid;

    use super::*;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    fn env_lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key: &str| map.get(key).cloned()
    }

    #[test]
    fn oauth_config_cloud_hsts_guards_and_redirect_uri() -> TestResult {
        // Disabled when GOOGLE_CLIENT_ID is unset or blank
        assert_eq!(
            GoogleOAuthPortalConfig::from_env(
                PortalTarget::Guest,
                env_lookup(&[("GOOGLE_CLIENT_ID", "   ")])
            )?,
            None
        );

        // Local fallback without HSTS
        let local_admin = GoogleOAuthPortalConfig::from_env(
            PortalTarget::Admin,
            env_lookup(&[("GOOGLE_CLIENT_ID", "cid-local")]),
        )?
        .ok_or("expected local admin config")?;
        assert_eq!(local_admin.portal_base_url, LOCAL_ADMIN_BASE_URL);
        assert_eq!(
            local_admin.redirect_uri(),
            "http://localhost:3012/auth/google/callback"
        );
        assert_eq!(
            local_admin.auth_origin().as_deref(),
            Some("https://accounts.google.com")
        );

        // Admin under HSTS without ADMIN_BASE_URL disables Google OAuth cleanly (no localhost)
        assert_eq!(
            GoogleOAuthPortalConfig::from_env(
                PortalTarget::Admin,
                env_lookup(&[("GOOGLE_CLIENT_ID", "cid"), ("ENABLE_HSTS", "true")]),
            )?,
            None
        );

        // Cloud Run with GOOGLE_OAUTH_AUTH_URL override aborts startup
        let err = GoogleOAuthPortalConfig::from_env(
            PortalTarget::Guest,
            env_lookup(&[
                ("K_SERVICE", "web-ui-guest"),
                ("GOOGLE_CLIENT_ID", "cid"),
                ("GOOGLE_OAUTH_AUTH_URL", "http://127.0.0.1:4444/authorize"),
            ]),
        );
        assert!(matches!(
            err,
            Err(OAuthPortalConfigError::TestOverrideInCloud(_))
        ));

        // Authorize URL includes PKCE S256 & encoded redirect_uri
        let guest_cfg = GoogleOAuthPortalConfig::from_env(
            PortalTarget::Guest,
            env_lookup(&[
                ("GOOGLE_CLIENT_ID", "cid-1"),
                ("GUEST_PORTAL_URL", "https://ourplaces.example///"),
                ("GOOGLE_OAUTH_AUTH_URL", "http://127.0.0.1:9009/authorize"),
            ]),
        )?
        .ok_or("expected guest config")?;
        assert_eq!(
            guest_cfg.auth_origin().as_deref(),
            Some("http://127.0.0.1:9009")
        );
        let auth_url = guest_cfg.build_authorize_url("st-1", "no-1", "ch-1")?;
        assert!(auth_url.starts_with("http://127.0.0.1:9009/authorize?"));
        assert!(auth_url.contains("code_challenge_method=S256"));
        assert!(
            auth_url.contains(
                "redirect_uri=https%3A%2F%2Fourplaces.example%2Fauth%2Fgoogle%2Fcallback"
            )
        );

        Ok(())
    }

    #[test]
    fn oauth_signer_cross_domain_cross_portal_and_redaction() -> TestResult {
        let secret = "test-jwt-secret-key-with-sufficient-length";
        let signer = OAuthCookieSigner::new(secret)?;
        let service_jwt = crate::jwt::ServiceJwt::from_secret(secret)?;

        let uid = Uuid::now_v7();
        let (verifier, challenge) = generate_pkce_pair();
        assert_ne!(verifier, challenge);
        assert_eq!(verifier.len(), 43);

        let claims = OAuthStateClaims {
            purpose: OAUTH_STATE_PURPOSE.to_string(),
            portal: PortalTarget::Guest,
            state: "secret-state-value".to_string(),
            nonce: "secret-nonce-value".to_string(),
            code_verifier: verifier.clone(),
            next: "/en/checkout?check_in=2026-01-01".to_string(),
            locale: SupportedLocale::Es,
            flow: OAuthFlowIntent::Link {
                initiating_user_id: uid,
            },
            exp: (Utc::now() + Duration::seconds(600)).timestamp(),
        };

        // Debug redacts sensitive fields on both signer & state claims
        let claims_dbg = format!("{claims:?}");
        assert!(!claims_dbg.contains("secret-state-value"));
        assert!(!claims_dbg.contains("secret-nonce-value"));
        assert!(!claims_dbg.contains(&verifier));
        assert!(format!("{signer:?}").contains("[REDACTED]"));

        let state_jwt = signer.sign_state(&claims)?;
        let decoded = signer.verify_state(&state_jwt, PortalTarget::Guest)?;
        assert_eq!(decoded.locale, SupportedLocale::Es);
        assert_eq!(
            decoded.flow,
            OAuthFlowIntent::Link {
                initiating_user_id: uid
            }
        );

        // Wrong portal fails
        assert!(matches!(
            signer.verify_state(&state_jwt, PortalTarget::Admin),
            Err(OAuthCookieError::InvalidToken)
        ));

        // Cross-domain tokens fail (`state` JWT verified as `link`, or `ServiceJwt` as `state`)
        assert!(matches!(
            signer.verify_link(&state_jwt, PortalTarget::Guest),
            Err(OAuthCookieError::InvalidToken)
        ));
        let svc_token = service_jwt.mint(uid)?;
        assert!(matches!(
            signer.verify_state(&svc_token, PortalTarget::Guest),
            Err(OAuthCookieError::InvalidToken)
        ));

        // Link token round-trip
        let link_jwt = signer.sign_link_for_test(&OAuthLinkClaims {
            purpose: OAUTH_LINK_PURPOSE.to_string(),
            user_id: uid,
            provider: OAuthProvider::Google,
            subject: "sub-1".to_string(),
            provider_email: "a@example.com".to_string(),
            portal: PortalTarget::Admin,
            exp: (Utc::now() + Duration::seconds(300)).timestamp(),
        })?;
        let link_claims = signer.verify_link(&link_jwt, PortalTarget::Admin)?;
        assert_eq!(link_claims.user_id, uid);
        assert!(signer.verify_state(&link_jwt, PortalTarget::Admin).is_err());

        Ok(())
    }

    #[test]
    fn oauth_safe_redirect_blocks_open_redirects_and_loops() {
        assert_eq!(safe_oauth_redirect(None, "/en"), "/en");
        assert_eq!(safe_oauth_redirect(Some("   "), "/es"), "/es");
        assert_eq!(
            safe_oauth_redirect(Some("https://evil.example"), "/en"),
            "/en"
        );
        assert_eq!(safe_oauth_redirect(Some("//evil.example"), "/en"), "/en");
        assert_eq!(safe_oauth_redirect(Some("/\\evil.example"), "/en"), "/en");
        assert_eq!(
            safe_oauth_redirect(Some("/auth/google?redirect=/en"), "/en"),
            "/en"
        );
        assert_eq!(
            safe_oauth_redirect(Some("/auth/google/callback"), "/en"),
            "/en"
        );
        assert_eq!(safe_oauth_redirect(Some("/logout"), "/en"), "/en");
        assert_eq!(safe_oauth_redirect(Some("/en/logout"), "/en"), "/en");
        assert_eq!(safe_oauth_redirect(Some("/"), "/en"), "/");
        assert_eq!(
            safe_oauth_redirect(
                Some("/es/checkout?listing_id=123&check_in=2026-06-01"),
                "/es"
            ),
            "/es/checkout?listing_id=123&check_in=2026-06-01"
        );
        assert!(constant_time_eq("abc123", "abc123"));
        assert!(!constant_time_eq("abc123", "abc124"));
    }
}
