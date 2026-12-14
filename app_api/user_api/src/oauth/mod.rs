//! Google OAuth 2.0 / OIDC verification, configuration, JWKS cache, and link tokens.

/// Environment-driven OAuth 2.0 / OIDC provider configuration.
pub mod config;
/// Google authorization code exchange and OIDC identity resolution service.
pub mod google;
/// Bounded Google JWKS cache and RS256 ID token claim verification.
pub mod jwks;
/// Domain-separated short-lived tokens for password-confirmed OAuth account linking.
pub mod link_token;

pub use config::{GoogleOAuthConfig, OAuthConfigError};
pub use google::GoogleOAuthService;
pub use jwks::VerifiedGoogleClaims;

#[cfg(test)]
pub(crate) mod tests;

/// Reads a `reqwest::Response` body up to `max_bytes` via streaming chunks without trusting
/// `Content-Length` alone, logging safely without exposing URLs.
pub(crate) async fn read_bounded_body(
    mut response: reqwest::Response,
    max_bytes: usize,
    context: &'static str,
) -> Result<Vec<u8>, ()> {
    if let Some(declared) = response.content_length()
        && declared > max_bytes as u64
    {
        tracing::warn!(
            context,
            declared,
            max_bytes,
            "OAuth response exceeded Content-Length cap"
        );
        return Err(());
    }

    let initial_cap = response
        .content_length()
        .and_then(|len| usize::try_from(len).ok())
        .map(|len| len.min(max_bytes))
        .unwrap_or(4096);
    let mut buf = Vec::with_capacity(initial_cap);

    while let Some(chunk) = response.chunk().await.map_err(|err| {
        tracing::error!(context, error = %err.without_url(), "Failed streaming OAuth response chunk");
    })? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            tracing::warn!(context, max_bytes, "OAuth streamed response exceeded byte cap");
            return Err(());
        }
        buf.extend_from_slice(&chunk);
    }

    Ok(buf)
}
