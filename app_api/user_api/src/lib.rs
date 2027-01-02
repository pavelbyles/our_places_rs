//! User API: accounts, authentication and sessions.
#![deny(missing_docs)]

/// HTTP route handlers and OpenAPI specifications for the user service.
pub mod apis;
/// Google OAuth 2.0 / OIDC configuration, JWKS validation, and account-link tokens.
pub mod oauth;
