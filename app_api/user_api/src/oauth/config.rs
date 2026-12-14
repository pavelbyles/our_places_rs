//! Google OAuth environment configuration and Cloud Run safety guards.

use std::fmt;

use api_core::error::ApiError;
use common::oauth::{OAUTH_NOT_CONFIGURED, PortalTarget};
use thiserror::Error;

static GOOGLE_CLIENT_ID_ENV: &str = "GOOGLE_CLIENT_ID";
static GOOGLE_CLIENT_SECRET_ENV: &str = "GOOGLE_CLIENT_SECRET";
static GOOGLE_OAUTH_TOKEN_URL_ENV: &str = "GOOGLE_OAUTH_TOKEN_URL";
static GOOGLE_JWKS_URL_ENV: &str = "GOOGLE_JWKS_URL";
static GOOGLE_OAUTH_AUTH_URL_ENV: &str = "GOOGLE_OAUTH_AUTH_URL";
static GUEST_PORTAL_URL_ENV: &str = "GUEST_PORTAL_URL";
static ADMIN_BASE_URL_ENV: &str = "ADMIN_BASE_URL";
static K_SERVICE_ENV: &str = "K_SERVICE";
static RUN_ENV_ENV: &str = "RUN_ENV";

/// Default Google OAuth 2.0 token exchange endpoint.
pub const DEFAULT_GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";

/// Default Google OIDC public JWKS endpoint.
pub const DEFAULT_GOOGLE_JWKS_URL: &str = "https://www.googleapis.com/oauth2/v3/certs";

/// Local development fallback URL for the guest portal when not running in Cloud Run.
pub const LOCAL_GUEST_PORTAL_URL: &str = "http://localhost:3010";

/// Local development fallback URL for the admin portal when not running in Cloud Run.
pub const LOCAL_ADMIN_BASE_URL: &str = "http://localhost:3012";

/// Accepted `iss` claim values on Google OIDC ID tokens.
pub const GOOGLE_ALLOWED_ISSUERS: [&str; 2] =
    ["https://accounts.google.com", "accounts.google.com"];

const CLOUD_FORBIDDEN_OVERRIDE_ENVS: [&str; 3] = [
    GOOGLE_OAUTH_TOKEN_URL_ENV,
    GOOGLE_JWKS_URL_ENV,
    GOOGLE_OAUTH_AUTH_URL_ENV,
];

/// Errors raised when loading Google OAuth configuration at `user_api` startup.
#[derive(Debug, Error)]
pub enum OAuthConfigError {
    /// A mock/test OAuth endpoint override is configured in a Cloud Run or Production environment.
    #[error("Refusing to start in cloud/production with OAuth test override env var '{0}' set")]
    TestOverrideInCloud(&'static str),
}

/// Google OAuth runtime settings loaded once at `user_api` startup.
#[derive(Clone)]
pub struct GoogleOAuthConfig {
    /// Configured Google OAuth client ID, if enabled.
    pub client_id: Option<String>,
    /// Configured Google OAuth client secret, if enabled.
    pub client_secret: Option<String>,
    /// Google OAuth token exchange URL.
    pub token_url: String,
    /// Google OIDC JWKS URL.
    pub jwks_url: String,
    /// Normalized guest portal base URL (never `localhost` in cloud).
    pub guest_portal_url: Option<String>,
    /// Normalized admin portal base URL (never `localhost` in cloud).
    pub admin_base_url: Option<String>,
    /// Whether the process is running in Cloud Run or `RUN_ENV=Production`.
    pub is_cloud: bool,
}

impl fmt::Debug for GoogleOAuthConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleOAuthConfig")
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("token_url", &self.token_url)
            .field("jwks_url", &self.jwks_url)
            .field("guest_portal_url", &self.guest_portal_url)
            .field("admin_base_url", &self.admin_base_url)
            .field("is_cloud", &self.is_cloud)
            .finish()
    }
}

/// Returns true when the environment indicates Cloud Run (`K_SERVICE`) or `RUN_ENV=Production`.
pub fn is_cloud_environment(env: &impl Fn(&str) -> Option<String>) -> bool {
    let has_k_service = env(K_SERVICE_ENV).is_some_and(|v| !v.trim().is_empty());
    let is_prod = env(RUN_ENV_ENV).is_some_and(|v| v.trim().eq_ignore_ascii_case("production"));
    has_k_service || is_prod
}

/// Normalizes a portal base URL by trimming whitespace and stripping trailing slashes.
pub fn normalize_base_url(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
}

fn non_empty_trimmed(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Rejects startup when test OAuth endpoint overrides exist in Cloud Run / Production.
pub fn check_cloud_override_guard(
    env: &impl Fn(&str) -> Option<String>,
) -> Result<(), OAuthConfigError> {
    if !is_cloud_environment(env) {
        return Ok(());
    }
    for key in CLOUD_FORBIDDEN_OVERRIDE_ENVS {
        if non_empty_trimmed(env(key)).is_some() {
            return Err(OAuthConfigError::TestOverrideInCloud(key));
        }
    }
    Ok(())
}

impl GoogleOAuthConfig {
    /// Loads configuration from the process environment, validating Cloud Run safety guards.
    pub fn from_process_env() -> Result<Self, OAuthConfigError> {
        Self::from_env(|key| std::env::var(key).ok())
    }

    /// Loads configuration from a custom environment lookup closure (for deterministic tests).
    pub fn from_env(env: impl Fn(&str) -> Option<String>) -> Result<Self, OAuthConfigError> {
        check_cloud_override_guard(&env)?;
        let is_cloud = is_cloud_environment(&env);
        let client_id = non_empty_trimmed(env(GOOGLE_CLIENT_ID_ENV));
        let client_secret = non_empty_trimmed(env(GOOGLE_CLIENT_SECRET_ENV));
        let token_url = non_empty_trimmed(env(GOOGLE_OAUTH_TOKEN_URL_ENV))
            .unwrap_or_else(|| DEFAULT_GOOGLE_TOKEN_URL.to_string());
        let jwks_url = non_empty_trimmed(env(GOOGLE_JWKS_URL_ENV))
            .unwrap_or_else(|| DEFAULT_GOOGLE_JWKS_URL.to_string());

        let guest_portal_url = normalize_base_url(env(GUEST_PORTAL_URL_ENV)).or_else(|| {
            if is_cloud {
                None
            } else {
                Some(LOCAL_GUEST_PORTAL_URL.to_string())
            }
        });
        let admin_base_url = normalize_base_url(env(ADMIN_BASE_URL_ENV)).or_else(|| {
            if is_cloud {
                None
            } else {
                Some(LOCAL_ADMIN_BASE_URL.to_string())
            }
        });

        Ok(Self {
            client_id,
            client_secret,
            token_url,
            jwks_url,
            guest_portal_url,
            admin_base_url,
            is_cloud,
        })
    }

    /// Returns `(client_id, client_secret, redirect_uri)` for `portal`, failing closed (`503`)
    /// if credentials are unset or if the target portal URL is missing in Cloud Run.
    pub fn portal_credentials(
        &self,
        portal: PortalTarget,
    ) -> Result<(&str, &str, String), ApiError> {
        let Some(client_id) = self.client_id.as_deref() else {
            return Err(ApiError::OAuthServiceUnavailable {
                code: OAUTH_NOT_CONFIGURED,
                message: "Google sign-in is not configured on this server.".to_string(),
            });
        };
        let Some(client_secret) = self.client_secret.as_deref() else {
            tracing::error!("GOOGLE_CLIENT_ID is set but GOOGLE_CLIENT_SECRET is missing");
            return Err(ApiError::OAuthServiceUnavailable {
                code: OAUTH_NOT_CONFIGURED,
                message: "Google sign-in is not configured on this server.".to_string(),
            });
        };

        let base = self.portal_base_url(portal)?;
        Ok((
            client_id,
            client_secret,
            format!("{base}/auth/google/callback"),
        ))
    }

    /// Resolves the normalized base URL for `portal`, failing closed (`503`) when missing in cloud.
    pub fn portal_base_url(&self, portal: PortalTarget) -> Result<&str, ApiError> {
        let maybe_url = match portal {
            PortalTarget::Guest => self.guest_portal_url.as_deref(),
            PortalTarget::Admin => self.admin_base_url.as_deref(),
        };
        maybe_url.ok_or_else(|| {
            tracing::error!(
                ?portal,
                "OAuth portal base URL is missing in cloud environment"
            );
            ApiError::OAuthServiceUnavailable {
                code: OAUTH_NOT_CONFIGURED,
                message: "Google sign-in is temporarily unavailable for this portal.".to_string(),
            }
        })
    }
}
