//! Shared OAuth 2.0 / OIDC types, error codes, and claim sanitizers for Google Sign-In.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;
use validator::Validate;

use crate::locale::SupportedLocale;
use crate::models::UserResponse;

/// Domain separation label for the transient OAuth initiation state cookie JWT.
pub const OAUTH_STATE_DOMAIN: &str = "our_places:oauth_state:v1";

/// Domain separation label for the verified interstitial link-confirmation cookie JWT.
pub const OAUTH_LINK_DOMAIN: &str = "our_places:oauth_link:v1";

/// Explicit `purpose` claim stored inside `op_oauth_state` JWTs.
pub const OAUTH_STATE_PURPOSE: &str = "oauth_state";

/// Explicit `purpose` claim stored inside `op_oauth_link` JWTs.
pub const OAUTH_LINK_PURPOSE: &str = "oauth_link";

/// Maximum length in bytes accepted for OAuth codes, verifiers, and nonces.
pub const MAX_OAUTH_CREDENTIAL_LEN: usize = 2048;

/// Maximum length in bytes accepted for an email address in `"user"`.
pub const MAX_EMAIL_LEN: usize = 255;

/// Maximum length in characters for `"user".first_name` and `"user".last_name`.
pub const MAX_PROFILE_NAME_CHARS: usize = 100;

/// Machine-readable error code when Google OAuth is not configured on the service.
pub const OAUTH_NOT_CONFIGURED: &str = "OAUTH_NOT_CONFIGURED";
/// Machine-readable error code when Google rejects an authorization code (`invalid_grant`).
pub const OAUTH_CODE_INVALID_OR_EXPIRED: &str = "OAUTH_CODE_INVALID_OR_EXPIRED";
/// Machine-readable error code when Google's token or JWKS endpoint fails or times out.
pub const OAUTH_TOKEN_EXCHANGE_FAILED: &str = "OAUTH_TOKEN_EXCHANGE_FAILED";
/// Machine-readable error code when an OIDC ID token fails claim or signature validation.
pub const OAUTH_INVALID_ID_TOKEN: &str = "OAUTH_INVALID_ID_TOKEN";
/// Machine-readable error code when Google's `email_verified` claim is false or missing.
pub const OAUTH_EMAIL_UNVERIFIED: &str = "OAUTH_EMAIL_UNVERIFIED";
/// Machine-readable error code when an unlinked or non-privileged user attempts admin OAuth login.
pub const OAUTH_ADMIN_ACCOUNT_REQUIRED: &str = "OAUTH_ADMIN_ACCOUNT_REQUIRED";
/// Machine-readable error code when an existing account is ineligible for Google sign-in or conversion.
pub const OAUTH_ACCOUNT_NOT_ELIGIBLE: &str = "OAUTH_ACCOUNT_NOT_ELIGIBLE";
/// Machine-readable error code when an interstitial link token is missing, expired, or invalid.
pub const OAUTH_LINK_TOKEN_INVALID: &str = "OAUTH_LINK_TOKEN_INVALID";
/// Machine-readable error code when a Google `(provider, subject)` is already linked to another user.
pub const OAUTH_IDENTITY_ALREADY_LINKED: &str = "OAUTH_IDENTITY_ALREADY_LINKED";
/// Machine-readable error code when the target user already has a Google identity linked.
pub const OAUTH_PROVIDER_ALREADY_LINKED: &str = "OAUTH_PROVIDER_ALREADY_LINKED";
/// Machine-readable error code when unlinking a provider that is not linked to the user.
pub const OAUTH_IDENTITY_NOT_FOUND: &str = "OAUTH_IDENTITY_NOT_FOUND";
/// Machine-readable error code when unlinking would leave the user with no authentication method.
pub const CANNOT_UNLINK_LAST_AUTH_METHOD: &str = "CANNOT_UNLINK_LAST_AUTH_METHOD";

/// Supported external identity providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OAuthProvider {
    /// Google OpenID Connect provider.
    Google,
}

impl OAuthProvider {
    /// Canonical lowercase database identifier stored in `user_identities.provider`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Google => "google",
        }
    }
}

impl fmt::Display for OAuthProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for OAuthProvider {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "google" => Ok(Self::Google),
            other => Err(format!("Unsupported OAuth provider: {other}")),
        }
    }
}

/// Target portal originating an OAuth flow or password-setup email link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PortalTarget {
    /// Public guest portal (`web_ui_guest`).
    Guest,
    /// Staff, host, and administrator console (`web_ui_admin`).
    Admin,
}

impl PortalTarget {
    /// Canonical lowercase string identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Guest => "guest",
            Self::Admin => "admin",
        }
    }
}

/// Typestate intent carried inside the transient OAuth state cookie.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OAuthFlowIntent {
    /// Standard sign-in or guest registration flow.
    Login,
    /// Authenticated profile linking flow bound to the initiating user ID.
    Link {
        /// Authenticated user ID that initiated the profile link request.
        initiating_user_id: Uuid,
    },
}

/// Claims signed into the short-lived `op_oauth_link` interstitial confirmation cookie.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthLinkClaims {
    /// Purpose tag (`OAUTH_LINK_PURPOSE`) preventing cross-protocol JWT reuse.
    pub purpose: String,
    /// Target existing verified user ID to attach the identity to.
    pub user_id: Uuid,
    /// Identity provider (`google`).
    pub provider: OAuthProvider,
    /// Immutable Google subject identifier (`sub`).
    pub subject: String,
    /// Verified Google email address displayed on the confirmation prompt.
    pub provider_email: String,
    /// Target portal that initiated the OAuth handshake.
    pub portal: PortalTarget,
    /// Expiration Unix timestamp (seconds).
    pub exp: i64,
}

impl fmt::Debug for OAuthLinkClaims {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthLinkClaims")
            .field("purpose", &self.purpose)
            .field("user_id", &self.user_id)
            .field("provider", &self.provider)
            .field("portal", &self.portal)
            .field("exp", &self.exp)
            .finish_non_exhaustive()
    }
}

/// Portal-to-`user_api` request to exchange a Google authorization code and resolve the user.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Validate, ToSchema)]
pub struct OAuthExchangeRequest {
    /// Single-use authorization code returned by Google's authorize endpoint.
    #[validate(length(min = 1, max = 2048))]
    pub code: String,
    /// PKCE `code_verifier` matching the `S256` challenge sent on initiation.
    #[validate(length(min = 1, max = 2048))]
    pub code_verifier: String,
    /// Cryptographic OIDC `nonce` expected inside the verified Google ID token.
    #[validate(length(min = 1, max = 2048))]
    pub nonce: String,
    /// Originating portal (`guest` or `admin`).
    pub portal: PortalTarget,
    /// Active guest portal locale saved on first-time guest registration.
    #[serde(default)]
    pub preferred_locale: Option<String>,
}

impl fmt::Debug for OAuthExchangeRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthExchangeRequest")
            .field("code", &"[REDACTED]")
            .field("code_verifier", &"[REDACTED]")
            .field("nonce", &"[REDACTED]")
            .field("portal", &self.portal)
            .field("preferred_locale", &self.preferred_locale)
            .finish()
    }
}

/// Result returned by `POST /api/v1/users/oauth/google/exchange`.
#[derive(Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum OAuthExchangeResponse {
    /// Sign-in succeeded and the user is authenticated.
    Authenticated {
        /// Authenticated user record.
        user: Box<UserResponse>,
    },
    /// Verified password account exists; portal must prompt for password confirmation.
    LinkConfirmationRequired {
        /// Short-lived signed `link_token` stored in an `HttpOnly` cookie.
        link_token: String,
        /// Verified account email displayed on the confirmation page.
        email: String,
    },
}

impl fmt::Debug for OAuthExchangeResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Authenticated { user } => f
                .debug_struct("Authenticated")
                .field("user_id", &user.id)
                .finish(),
            Self::LinkConfirmationRequired { email, .. } => f
                .debug_struct("LinkConfirmationRequired")
                .field("link_token", &"[REDACTED]")
                .field("email", email)
                .finish(),
        }
    }
}

/// Request confirming a pending Google identity link with the user's Our Places password.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Validate, ToSchema)]
pub struct OAuthLinkConfirmRequest {
    /// Short-lived signed `link_token` retrieved from the `op_oauth_link` cookie.
    #[validate(length(min = 1, max = 4096))]
    pub link_token: String,
    /// Existing Our Places password entered on the interstitial form.
    #[validate(length(min = 1, max = 1024))]
    pub password: String,
    /// Portal submitting the confirmation (`guest` or `admin`).
    pub portal: PortalTarget,
}

impl fmt::Debug for OAuthLinkConfirmRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthLinkConfirmRequest")
            .field("link_token", &"[REDACTED]")
            .field("password", &"[REDACTED]")
            .field("portal", &self.portal)
            .finish()
    }
}

/// Authenticated user request to exchange an authorization code and link Google to their account.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Validate, ToSchema)]
pub struct OAuthProfileLinkRequest {
    /// Single-use authorization code returned by Google's authorize endpoint.
    #[validate(length(min = 1, max = 2048))]
    pub code: String,
    /// PKCE `code_verifier` matching the `S256` challenge sent on initiation.
    #[validate(length(min = 1, max = 2048))]
    pub code_verifier: String,
    /// Cryptographic OIDC `nonce` expected inside the verified Google ID token.
    #[validate(length(min = 1, max = 2048))]
    pub nonce: String,
    /// Originating portal (`guest` or `admin`).
    pub portal: PortalTarget,
}

impl fmt::Debug for OAuthProfileLinkRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthProfileLinkRequest")
            .field("code", &"[REDACTED]")
            .field("code_verifier", &"[REDACTED]")
            .field("nonce", &"[REDACTED]")
            .field("portal", &self.portal)
            .finish()
    }
}

/// Authenticated user request to trigger an initial password-setup email link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PasswordSetupRequest {
    /// Target portal whose `/reset-password` route will redeem the setup token.
    pub portal: PortalTarget,
}

/// Public summary of a linked external identity displayed on profile/account pages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LinkedIdentitySummary {
    /// Identity provider (`google`).
    pub provider: OAuthProvider,
    /// Provider email address recorded at link time, if available.
    pub provider_email: Option<String>,
    /// Timestamp when the identity was linked.
    pub linked_at: DateTime<Utc>,
}

/// Response payload for `GET /api/v1/users/me/identities`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AccountIdentitiesResponse {
    /// Whether the user currently has a non-locked password set.
    pub has_password: bool,
    /// Linked external identities for the user.
    pub identities: Vec<LinkedIdentitySummary>,
}

/// Closed set of user-visible OAuth error reasons carried via `?oauth_error=...`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthUiError {
    /// User cancelled on Google's consent screen.
    Cancelled,
    /// Transient cookie expired, missing, or state/nonce check failed.
    SessionExpired,
    /// Google OIDC claims invalid or email unverified.
    VerificationFailed,
    /// Account is ineligible (e.g. unlinked admin, wrong role, deactivated, or unverified staff).
    AccountNotEligible,
    /// Interstitial confirmation failed (wrong password or expired link session).
    LinkConfirmationFailed,
    /// Google account already linked to another user or user already has Google linked.
    AlreadyLinked,
    /// Upstream Google endpoint or backend API unavailable.
    ProviderUnavailable,
}

impl OAuthUiError {
    /// Stable query parameter value for `?oauth_error=...`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::SessionExpired => "session_expired",
            Self::VerificationFailed => "verification_failed",
            Self::AccountNotEligible => "account_not_eligible",
            Self::LinkConfirmationFailed => "link_confirmation_failed",
            Self::AlreadyLinked => "already_linked",
            Self::ProviderUnavailable => "provider_unavailable",
        }
    }

    /// Maps an arbitrary query parameter through the closed allowlist.
    pub fn from_query(raw: &str) -> Option<Self> {
        match raw.trim() {
            "cancelled" => Some(Self::Cancelled),
            "session_expired" => Some(Self::SessionExpired),
            "verification_failed" => Some(Self::VerificationFailed),
            "account_not_eligible" => Some(Self::AccountNotEligible),
            "link_confirmation_failed" => Some(Self::LinkConfirmationFailed),
            "already_linked" => Some(Self::AlreadyLinked),
            "provider_unavailable" => Some(Self::ProviderUnavailable),
            _ => None,
        }
    }

    /// English admin-portal message for this closed error variant.
    pub const fn admin_message(self) -> &'static str {
        match self {
            Self::Cancelled => "Google sign-in was cancelled.",
            Self::SessionExpired => "Your Google sign-in session expired. Please try again.",
            Self::VerificationFailed => {
                "We could not verify your Google account. Please use a verified Google email."
            }
            Self::AccountNotEligible => {
                "Access is restricted to active pre-existing staff, host, and administrator accounts."
            }
            Self::LinkConfirmationFailed => {
                "Password confirmation failed or expired. Start Google sign-in again to link your account."
            }
            Self::AlreadyLinked => {
                "That Google account is already linked to another Our Places account."
            }
            Self::ProviderUnavailable => {
                "Google sign-in is temporarily unavailable. Please sign in with your email and password."
            }
        }
    }
}

/// Strips NUL and all control characters from an external string claim and trims whitespace.
pub fn sanitize_claim_text(raw: &str) -> String {
    raw.replace(char::is_control, "").trim().to_string()
}

/// Truncates `s` to at most `max_chars` Unicode scalar values without splitting UTF-8 sequences.
pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// Validates and normalizes an OIDC `sub` claim (`1..=255` chars, no control/NUL chars).
pub fn normalize_oauth_subject(raw: &str) -> Option<String> {
    if raw.chars().any(|c| c.is_control() || c == '\0') {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_EMAIL_LEN {
        return None;
    }
    Some(trimmed.to_string())
}

/// Validates and normalizes an OIDC `email` claim (`trim().to_lowercase()`, `<= 255` bytes, no control/NUL chars).
pub fn normalize_oauth_email(raw: &str) -> Option<String> {
    if raw.chars().any(|c| c.is_control() || c == '\0') {
        return None;
    }
    let normalized = raw.trim().to_lowercase();
    if normalized.is_empty() || normalized.len() > MAX_EMAIL_LEN || !normalized.contains('@') {
        return None;
    }
    Some(normalized)
}

/// Resolves sanitized `(first_name, last_name)` from Google ID token claims, bounded to 100 chars each.
///
/// Fallback order:
/// 1. `given_name` / `family_name`
/// 2. Split `name` on the first whitespace run
/// 3. Email local-part for `first_name` and `""` for `last_name`
pub fn resolve_oauth_names(
    given_name: Option<&str>,
    family_name: Option<&str>,
    full_name: Option<&str>,
    normalized_email: &str,
) -> (String, String) {
    let clean_given = given_name
        .map(sanitize_claim_text)
        .filter(|s| !s.is_empty());
    let clean_family = family_name
        .map(sanitize_claim_text)
        .filter(|s| !s.is_empty());

    let (first, last) = match (clean_given, clean_family) {
        (Some(g), Some(f)) => (g, f),
        (Some(g), None) => (g, String::default()),
        (None, Some(f)) => {
            let local = email_local_part(normalized_email);
            (local, f)
        }
        (None, None) => {
            let clean_full = full_name.map(sanitize_claim_text).filter(|s| !s.is_empty());
            match clean_full {
                Some(name) => match name.split_once(char::is_whitespace) {
                    Some((first_part, rest)) => {
                        let first_part = first_part.trim().to_string();
                        let rest = rest.trim().to_string();
                        if first_part.is_empty() {
                            (email_local_part(normalized_email), String::default())
                        } else {
                            (first_part, rest)
                        }
                    }
                    None => (name, String::default()),
                },
                None => (email_local_part(normalized_email), String::default()),
            }
        }
    };

    (
        truncate_chars(&first, MAX_PROFILE_NAME_CHARS),
        truncate_chars(&last, MAX_PROFILE_NAME_CHARS),
    )
}

fn email_local_part(normalized_email: &str) -> String {
    let local = normalized_email
        .split('@')
        .next()
        .map(sanitize_claim_text)
        .unwrap_or_default();
    if local.is_empty() {
        "Guest".to_string()
    } else {
        local
    }
}

/// Ensures a `SupportedLocale` code round-trips cleanly.
pub fn canonical_locale_code(locale: SupportedLocale) -> &'static str {
    locale.code()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth_provider_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(OAuthProvider::from_str("google")?, OAuthProvider::Google);
        assert_eq!(OAuthProvider::from_str(" GOOGLE ")?, OAuthProvider::Google);
        assert!(OAuthProvider::from_str("github").is_err());
        Ok(())
    }

    #[test]
    fn debug_redacts_secrets_and_tokens() -> Result<(), Box<dyn std::error::Error>> {
        let exchange = OAuthExchangeRequest {
            code: "secret-auth-code".to_string(),
            code_verifier: "secret-pkce-verifier".to_string(),
            nonce: "secret-nonce".to_string(),
            portal: PortalTarget::Guest,
            preferred_locale: Some("es".to_string()),
        };
        let exchange_dbg = format!("{exchange:?}");
        assert!(!exchange_dbg.contains("secret-auth-code"));
        assert!(!exchange_dbg.contains("secret-pkce-verifier"));
        assert!(!exchange_dbg.contains("secret-nonce"));
        assert!(exchange_dbg.contains("[REDACTED]"));

        let resp = OAuthExchangeResponse::LinkConfirmationRequired {
            link_token: "signed-link-jwt".to_string(),
            email: "guest@example.com".to_string(),
        };
        let resp_dbg = format!("{resp:?}");
        assert!(!resp_dbg.contains("signed-link-jwt"));
        assert!(resp_dbg.contains("guest@example.com"));

        let confirm = OAuthLinkConfirmRequest {
            link_token: "signed-link-jwt".to_string(),
            password: "super-secret-password".to_string(),
            portal: PortalTarget::Admin,
        };
        let confirm_dbg = format!("{confirm:?}");
        assert!(!confirm_dbg.contains("signed-link-jwt"));
        assert!(!confirm_dbg.contains("super-secret-password"));

        let profile_link = OAuthProfileLinkRequest {
            code: "secret-profile-code".to_string(),
            code_verifier: "secret-profile-verifier".to_string(),
            nonce: "secret-profile-nonce".to_string(),
            portal: PortalTarget::Guest,
        };
        let profile_dbg = format!("{profile_link:?}");
        assert!(!profile_dbg.contains("secret-profile-code"));
        assert!(!profile_dbg.contains("secret-profile-verifier"));
        assert!(!profile_dbg.contains("secret-profile-nonce"));

        let claims = OAuthLinkClaims {
            purpose: OAUTH_LINK_PURPOSE.to_string(),
            user_id: Uuid::nil(),
            provider: OAuthProvider::Google,
            subject: "109876543210".to_string(),
            provider_email: "guest@example.com".to_string(),
            portal: PortalTarget::Guest,
            exp: 1_900_000_000,
        };
        let claims_dbg = format!("{claims:?}");
        assert!(!claims_dbg.contains("109876543210"));
        assert!(!claims_dbg.contains("guest@example.com"));
        Ok(())
    }

    #[test]
    fn name_fallback_and_utf8_truncation() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            resolve_oauth_names(Some("  Alice\0 "), Some(" Smith\n"), None, "a@example.com"),
            ("Alice".to_string(), "Smith".to_string())
        );
        assert_eq!(
            resolve_oauth_names(None, None, Some("  José   María López "), "j@example.com"),
            ("José".to_string(), "María López".to_string())
        );
        assert_eq!(
            resolve_oauth_names(None, None, None, "mononym@example.com"),
            ("mononym".to_string(), String::new())
        );

        let long_emoji = "é".repeat(120);
        let (f, l) = resolve_oauth_names(Some(&long_emoji), Some("Doe"), None, "a@example.com");
        assert_eq!(f.chars().count(), 100);
        assert_eq!(l, "Doe");
        Ok(())
    }

    #[test]
    fn normalize_email_and_subject_reject_control_chars() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(
            normalize_oauth_email("  Alice@Example.COM "),
            Some("alice@example.com".to_string())
        );
        assert_eq!(normalize_oauth_email("bad\0@example.com"), None);
        assert_eq!(normalize_oauth_email("no-at-sign"), None);
        assert_eq!(normalize_oauth_subject("12345"), Some("12345".to_string()));
        assert_eq!(normalize_oauth_subject("  "), None);
        assert_eq!(normalize_oauth_subject("sub\nline"), None);
        Ok(())
    }

    #[test]
    fn ui_error_closed_allowlist() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            OAuthUiError::from_query("cancelled"),
            Some(OAuthUiError::Cancelled)
        );
        assert_eq!(OAuthUiError::from_query("<script>alert(1)</script>"), None);
        Ok(())
    }

    #[test]
    fn password_reset_request_portal_defaults_to_none() -> Result<(), Box<dyn std::error::Error>> {
        let req: crate::turnover::PasswordResetRequest =
            serde_json::from_str(r#"{"email":"guest@example.com"}"#)?;
        assert_eq!(req.portal, None);
        let req_guest: crate::turnover::PasswordResetRequest =
            serde_json::from_str(r#"{"email":"guest@example.com","portal":"guest"}"#)?;
        assert_eq!(req_guest.portal, Some(PortalTarget::Guest));
        Ok(())
    }
}
