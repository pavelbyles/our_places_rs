//! Listing API: listings, search, images, price overrides and reviews.
#![deny(missing_docs)]

/// Add-on catalogue and listing add-on routes.
pub mod addons;
#[cfg(test)]
mod addons_tests;
/// Listing, search, image and price override routes.
pub mod apis;
/// Who may change a listing.
pub mod authz;
#[cfg(test)]
mod authz_tests;
/// Calendar sync routes.
pub mod calendar;
#[cfg(test)]
mod calendar_tests;
/// Early-bird rule routes.
pub mod early_bird;
#[cfg(test)]
mod early_bird_tests;
/// The location offset key, loaded at startup.
pub mod location_key;
/// Public coordinates and the echo guard.
pub mod public_location;
/// Review routes.
pub mod reviews;
