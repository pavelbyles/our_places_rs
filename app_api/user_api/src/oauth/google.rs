//! Shared Google OAuth service for code exchange, ID token verification, and link tokens.

use std::fmt;
use std::time::Duration;

use api_core::error::ApiError;
use common::oauth::{
    OAUTH_CODE_INVALID_OR_EXPIRED, OAUTH_INVALID_ID_TOKEN, OAUTH_TOKEN_EXCHANGE_FAILED,
    OAuthLinkClaims, PortalTarget,
};
use serde::Deserialize;
use uuid::Uuid;

use super::config::{GoogleOAuthConfig, OAuthConfigError};
use super::jwks::{JwksCache, VerifiedGoogleClaims};
use super::{link_token, read_bounded_body};

const OAUTH_HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const OAUTH_HTTP_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_TOKEN_BODY_BYTES: usize = 256 * 1024;

#[derive(Deserialize)]
struct TokenResponse {
    id_token: Option<String>,
    #[allow(dead_code)]
    access_token: Option<String>,
    #[allow(dead_code)]
    refresh_token: Option<String>,
    #[allow(dead_code)]
    token_type: Option<String>,
}

impl fmt::Debug for TokenResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenResponse")
            .field("id_token", &self.id_token.as_ref().map(|_| "[REDACTED]"))
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("token_type", &self.token_type)
            .finish()
    }
}

#[derive(Debug, Deserialize)]
struct TokenErrorResponse {
    error: Option<String>,
}

/// Shared OAuth 2.0 / OIDC service instantiated once per `user_api` process.
pub struct GoogleOAuthService {
    config: GoogleOAuthConfig,
    http: reqwest::Client,
    jwks: JwksCache,
    jwt_secret: String,
}

impl fmt::Debug for GoogleOAuthService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleOAuthService")
            .field("config", &self.config)
            .field("jwks", &self.jwks)
            .field("jwt_secret", &"[REDACTED]")
            .finish()
    }
}

impl GoogleOAuthService {
    /// Builds the shared `GoogleOAuthService` from environment settings with zero network I/O.
    pub fn from_env() -> Result<Self, anyhow::Error> {
        let config = GoogleOAuthConfig::from_process_env().map_err(|err: OAuthConfigError| err)?;
        let jwt_secret = api_core::auth::jwt_secret()?;
        Self::new_with_config(config, jwt_secret)
    }

    /// Constructs a `GoogleOAuthService` from explicit config and JWT secret (used in tests).
    pub fn new_with_config(
        config: GoogleOAuthConfig,
        jwt_secret: impl Into<String>,
    ) -> Result<Self, anyhow::Error> {
        let http = reqwest::Client::builder()
            .connect_timeout(OAUTH_HTTP_CONNECT_TIMEOUT)
            .timeout(OAUTH_HTTP_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;

        Ok(Self {
            config,
            http,
            jwks: JwksCache::default(),
            jwt_secret: jwt_secret.into(),
        })
    }

    /// Returns the portal base URL (`GUEST_PORTAL_URL` or `ADMIN_BASE_URL`), failing closed in cloud.
    pub fn portal_base_url(&self, portal: PortalTarget) -> Result<&str, ApiError> {
        self.config.portal_base_url(portal)
    }

    /// Mints a 5-minute HS256 `op_oauth_link` token binding a verified Google account to `user_id`.
    pub fn mint_link_token(
        &self,
        user_id: Uuid,
        subject: &str,
        provider_email: &str,
        portal: PortalTarget,
    ) -> Result<String, ApiError> {
        link_token::mint_link_token(&self.jwt_secret, user_id, subject, provider_email, portal)
    }

    /// Verifies a `link_token` supplied by `web_client` during interstitial password confirmation.
    pub fn verify_link_token(
        &self,
        token: &str,
        expected_portal: PortalTarget,
    ) -> Result<OAuthLinkClaims, ApiError> {
        link_token::verify_link_token(&self.jwt_secret, token, expected_portal)
    }

    /// Exchanges an authorization `code` + PKCE `code_verifier` with Google and verifies the ID
    /// token against lazily cached JWKS **before** any PostgreSQL connection is acquired.
    #[tracing::instrument(skip_all)]
    pub async fn exchange_and_verify(
        &self,
        code: &str,
        code_verifier: &str,
        nonce: &str,
        portal: PortalTarget,
    ) -> Result<VerifiedGoogleClaims, ApiError> {
        let (client_id, client_secret, redirect_uri) = self.config.portal_credentials(portal)?;

        let form = [
            ("code", code),
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("redirect_uri", redirect_uri.as_str()),
            ("grant_type", "authorization_code"),
            ("code_verifier", code_verifier),
        ];

        let response = self
            .http
            .post(&self.config.token_url)
            .form(&form)
            .send()
            .await
            .map_err(|err| {
                tracing::error!(error = %err.without_url(), "Google OAuth token exchange failed");
                ApiError::OAuthBadGateway {
                    code: OAUTH_TOKEN_EXCHANGE_FAILED,
                    message: "Unable to complete sign-in with Google right now.".to_string(),
                }
            })?;

        let status = response.status();
        let body = read_bounded_body(response, MAX_TOKEN_BODY_BYTES, "token")
            .await
            .map_err(|_| ApiError::OAuthBadGateway {
                code: OAUTH_TOKEN_EXCHANGE_FAILED,
                message: "Google sign-in returned an invalid response.".to_string(),
            })?;

        if !status.is_success() {
            let google_error = serde_json::from_slice::<TokenErrorResponse>(&body)
                .ok()
                .and_then(|parsed| parsed.error);
            if status == reqwest::StatusCode::BAD_REQUEST
                && google_error.as_deref() == Some("invalid_grant")
            {
                tracing::warn!(
                    status = %status,
                    google_error = "invalid_grant",
                    "Google rejected authorization code"
                );
                return Err(ApiError::OAuthUnauthorized {
                    code: OAUTH_CODE_INVALID_OR_EXPIRED,
                    message:
                        "Your Google sign-in code expired or was already used. Please try again."
                            .to_string(),
                });
            }

            tracing::error!(
                status = %status,
                google_error = google_error.as_deref().unwrap_or("unknown"),
                "Google OAuth token endpoint returned failure"
            );
            return Err(ApiError::OAuthBadGateway {
                code: OAUTH_TOKEN_EXCHANGE_FAILED,
                message: "Google sign-in is temporarily unavailable. Please try again.".to_string(),
            });
        }

        let token_response: TokenResponse = serde_json::from_slice(&body).map_err(|err| {
            tracing::error!(error = %err, "Failed to decode Google OAuth token JSON");
            ApiError::OAuthBadGateway {
                code: OAUTH_TOKEN_EXCHANGE_FAILED,
                message: "Google sign-in returned a malformed response.".to_string(),
            }
        })?;

        let id_token = token_response
            .id_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                tracing::warn!("Google token response omitted id_token");
                ApiError::OAuthUnauthorized {
                    code: OAUTH_INVALID_ID_TOKEN,
                    message: "Google sign-in did not return an identity token.".to_string(),
                }
            })?;

        self.jwks
            .verify_id_token(
                &self.http,
                &self.config.jwks_url,
                id_token,
                client_id,
                nonce,
            )
            .await
    }

    #[cfg(test)]
    pub(crate) fn jwks_cache(&self) -> &JwksCache {
        &self.jwks
    }
}
