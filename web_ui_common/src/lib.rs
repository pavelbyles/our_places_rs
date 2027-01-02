//! Topcoat UI components, themes, client script and shared shells for the
//! redesigned guest and admin portals.
#![deny(missing_docs)]

/// Reusable view components.
pub mod components;

/// Light / dim / dark theme selection, rendered on the server.
pub mod theme;

/// Content-Security-Policy and hardening headers for both portals.
pub mod security_headers;

/// Where the map tiles are served from (`MAP_TILES_BASE_URL`).
pub mod map_config;

/// Hashed client assets: `ui.js` and vendored htmx.
pub mod assets;

/// Self-hosted Newsreader and Inter.
pub mod fonts;

/// Guest footer concierge contact, from the environment.
pub mod concierge;

/// Guest portal page shell.
pub mod shell_guest;

/// Admin portal page shell.
pub mod shell_admin;

/// Guard failure → 303 / HX-Redirect / 403 / 503.
pub mod guard;

/// Logging setup and the per-request tracing layer that joins page loads
/// and API calls into one trace.
pub mod request_tracing;

/// Localization: the shared Fluent catalog, the active locale and
/// locale-prefixed paths (spec 108).
pub mod l10n;
/// The guest portal's public origin and SEO switches (`GUEST_PORTAL_URL`,
/// `SEO_INDEXABLE`, `SEO_TWITTER_SITE`), read once at startup.
pub mod site_config;
