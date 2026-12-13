/// About page.
pub mod about;
/// Sign in and sign out.
pub mod auth;
/// Change dates and respond to change requests.
pub mod booking_change;
/// My bookings, cancellation and refund quotes.
pub mod bookings;
/// The public `.ics` export feed.
pub mod calendar_export;
#[cfg(test)]
mod calendar_export_tests;
/// Checkout and legacy per-currency checkout redirects.
pub mod checkout;
/// Choosing the display currency.
pub mod currency;
/// Tax documents.
pub mod documents;
/// Enquiries and the guest–host thread.
pub mod enquiries;
/// Landing page.
pub mod home;
/// Choosing the language.
pub mod language;
/// Listing detail, quote and calendar fragments.
pub mod listing_detail;
/// Listing search.
pub mod listings;
/// Guest–host messaging.
pub mod messages;
/// Google OAuth sign-in, linking, callback, and interstitial confirmation.
pub mod oauth;
/// Password setup and reset confirmation.
pub mod password_reset;
/// Footer policy pages (draft placeholder text).
pub mod policies;
/// The guest's profile.
pub mod profile;
/// Guest registration.
pub mod register;
/// The guest's requests to book and their detail.
pub mod requests;
/// Verified reviews.
pub mod reviews;
/// `/robots.txt` and `/sitemap.xml` for search engines.
pub mod seo;
/// Email verification and resend.
pub mod verify;
