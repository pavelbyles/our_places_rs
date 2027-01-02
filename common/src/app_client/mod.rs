//! Typed HTTP client for the backend APIs, shared by the portals.
//!
//! One module per area; everything is re-exported here so callers keep using
//! `common::app_client::<fn>`.

use crate::http_client::AuthenticatedClient;
use std::env;
use std::sync::OnceLock;

static CLIENT: OnceLock<AuthenticatedClient> = OnceLock::new();

/// Env var set automatically by Cloud Run on services.
const K_SERVICE_ENV: &str = "K_SERVICE";
/// Env var set automatically by Cloud Run on jobs.
const CLOUD_RUN_JOB_ENV: &str = "CLOUD_RUN_JOB";

/// Returns `true` when running inside a Cloud Run service or job.
pub(crate) fn is_cloud_env(env_fn: impl Fn(&str) -> Option<String>) -> bool {
    [K_SERVICE_ENV, CLOUD_RUN_JOB_ENV]
        .iter()
        .any(|key| env_fn(key).is_some_and(|v| !v.trim().is_empty()))
}

/// Returns a global instance of the AuthenticatedClient
pub fn get_client() -> &'static AuthenticatedClient {
    CLIENT.get_or_init(|| {
        let is_cloud = is_cloud_env(|k| env::var(k).ok());
        AuthenticatedClient::new(is_cloud)
    })
}

/// Env var holding the active-currency cache TTL, in seconds.
static CURRENCY_CACHE_TTL_ENV: &str = "CURRENCY_CACHE_TTL_SECONDS";

/// Default active-currency cache TTL.
pub const DEFAULT_CURRENCY_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// TTL of the portals' active-currency cache (`CURRENCY_CACHE_TTL_SECONDS`,
/// default 60, `0` disables caching). An unparseable value logs a warning and
/// uses the default: this caches display data, never money.
pub fn currency_cache_ttl() -> std::time::Duration {
    match env::var(CURRENCY_CACHE_TTL_ENV) {
        Err(_) => DEFAULT_CURRENCY_CACHE_TTL,
        Ok(raw) => raw
            .trim()
            .parse::<u64>()
            .map(std::time::Duration::from_secs)
            .unwrap_or_else(|e| {
                tracing::warn!(value = %raw, error = %e, "invalid CURRENCY_CACHE_TTL_SECONDS; using 60");
                DEFAULT_CURRENCY_CACHE_TTL
            }),
    }
}

// Env vars for API URLs
/// Base URL of the listing API.
pub fn listing_api_url() -> String {
    env::var("LISTING_API_URL")
        .unwrap_or_else(|_| "http://localhost:8082".to_string())
        .trim_end_matches('/')
        .to_string()
}

/// Base URL of the booking API.
pub fn booking_api_url() -> String {
    env::var("BOOKING_API_URL")
        .unwrap_or_else(|_| "http://localhost:8081".to_string())
        .trim_end_matches('/')
        .to_string()
}

/// Base URL of the user API.
pub fn user_api_url() -> String {
    env::var("USER_API_URL")
        .unwrap_or_else(|_| "http://localhost:8083".to_string())
        .trim_end_matches('/')
        .to_string()
}

/// Audience for tokens sent to the listing API. Defaults to its URL.
pub fn listing_api_audience() -> String {
    env::var("LISTING_API_AUDIENCE")
        .unwrap_or_else(|_| listing_api_url())
        .trim_end_matches('/')
        .to_string()
}

/// Audience for tokens sent to the booking API. Defaults to its URL.
pub fn booking_api_audience() -> String {
    env::var("BOOKING_API_AUDIENCE")
        .unwrap_or_else(|_| booking_api_url())
        .trim_end_matches('/')
        .to_string()
}

/// Audience for tokens sent to the user API. Defaults to its URL.
pub fn user_api_audience() -> String {
    env::var("USER_API_AUDIENCE")
        .unwrap_or_else(|_| user_api_url())
        .trim_end_matches('/')
        .to_string()
}

/// Enquiries, requests to book, conversations and the inbox.
pub mod booking_requests;
mod bookings;
mod listings;
mod payouts;
mod promo;
mod reservation_changes;
mod reviews;
mod turnovers;
mod users;
pub use bookings::{
    cancel_booking, create_booking, delete_booking, get_all_bookings, get_booking_by_id,
    get_booking_document_by_number, get_booking_document_by_number_at, get_booking_messages,
    get_cancellation_quote, get_cancellation_quote_for, get_listing_bookings, get_user_bookings,
    list_booking_documents, mark_booking_messages_read, send_booking_message, transfer_booking,
    update_booking, update_booking_with_auth, update_booking_with_auth_at,
};
pub use listings::{
    ListingSearchParams, ListingSearchRefusal, create_listing, create_price_override,
    delete_listing, delete_listing_image, delete_price_override, get_listing_by_id,
    get_listing_by_id_at, get_price_overrides, rename_listing_image, reorder_listing_images,
    search_listings, search_listings_at, set_primary_listing_image, update_listing,
};
pub use payouts::{get_host_payout_ledger, get_host_payout_summary, update_admin_payout_status};
pub use promo::{
    get_preview_stay_quote, get_public_stay_quote, get_stay_quote, promo_refusal_in_error,
};
pub use reservation_changes::{
    accept_quoted_reservation_change_request, approve_reservation_change_request,
    cancel_reservation_change_request, create_reservation_change_request,
    decline_reservation_change_request, list_reservation_change_requests, quote_reservation_change,
    quote_reservation_change_request,
};
pub use reviews::{
    get_booking_review_token, get_listing_reviews, get_review_token_info, submit_host_reply,
    submit_review,
};
pub use turnovers::{
    create_manual_turnover, create_manual_turnover_at, get_turnover_detail, get_turnover_detail_at,
    list_turnovers, list_turnovers_at, post_turnover_comment, post_turnover_comment_at,
    transition_turnover_status, transition_turnover_status_at, turnover_comments_url,
    turnover_detail_url, turnover_status_url, turnovers_create_url, turnovers_list_url,
};
pub use users::{
    confirm_password_reset, create_session, create_session_at, create_user, create_user_at,
    delete_session, encode_query_component, fetch_user_profile, get_all_users,
    get_all_users_filtered, get_session, get_session_at, hard_delete_user, invite_staff_user,
    list_staff_users, login_user, login_user_at, remove_staff_user, request_password_reset,
    resend_staff_invite, resend_verification, restore_user, soft_delete_user, staff_users_list_url,
    update_staff_listings, update_user, update_user_at, verify_user, verify_user_at,
};

#[cfg(test)]
mod cloud_env_tests {
    use super::*;
    use std::collections::HashMap;

    fn map_env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |k: &str| map.get(k).cloned()
    }

    #[test]
    fn is_cloud_env_detects_cloud_run_vars_and_ignores_legacy_db_cloud() {
        assert!(is_cloud_env(map_env(&[(K_SERVICE_ENV, "booking-api-dev")])));
        assert!(is_cloud_env(map_env(&[(
            CLOUD_RUN_JOB_ENV,
            "calendar-sync-dev"
        )])));
        assert!(!is_cloud_env(map_env(&[])));
        assert!(!is_cloud_env(map_env(&[(K_SERVICE_ENV, "   ")])));
        assert!(!is_cloud_env(map_env(&[("EA__DATABASE__CLOUD", "true")])));
    }
}
