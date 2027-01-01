//! UI-free web client shared by the Topcoat portals: backend API client,
//! application errors, and session/auth extraction.
#![deny(missing_docs)]

/// Backend API wrappers and request helpers.
pub mod api_client;
/// Authenticated user model and session lookup for guest and admin portals.
pub mod auth;
/// Calendar sync calls: feeds, blocks, conflicts and the export feed.
pub mod calendar;
/// HTTP client for the backend services, registered in Topcoat's app context.
pub mod client;
/// In-process cache of the active currency list.
pub mod currency_cache;
/// Application error type for Topcoat SSR handlers.
pub mod error;
/// Short-lived service tokens for backend calls on behalf of a user.
pub mod jwt;
/// Google OAuth 2.0 configuration, signed cookies, PKCE, and safe redirect helpers.
pub mod oauth;
/// Open-redirect protection for `redirect` parameters.
pub mod redirect;
/// Typed guest and admin sessions and the route guards that produce them.
pub mod session;

pub use client::{TopcoatApiClient, get_api_client};
pub use error::{AppError, app_error};
