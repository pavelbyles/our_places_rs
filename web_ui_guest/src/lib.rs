//! Redesigned Topcoat UI guest portal.
#![deny(missing_docs)]

/// Shared add-on service presentation and form helpers.
pub mod addons;
/// Redirects unprefixed URLs to their locale-prefixed page.
pub mod entry;
/// The `/{locale}` prefix, the guest catalog and translated API errors.
pub mod l10n;
#[cfg(test)]
mod l10n_tests;
/// The `/` layout wrapping every page in the guest shell.
pub mod layout;
/// Routed pages of the guest portal.
pub mod pages;
/// Stay prices from the booking API.
pub mod quote;
/// Search-engine output: private paths, robots.txt, sitemap, JSON-LD.
pub mod seo;
/// Shared helpers for guest pages (session, service tokens, shell).
pub mod support;

/// Port the guest portal listens on when `PORT` is unset.
pub const DEFAULT_PORT: u16 = 3010;
