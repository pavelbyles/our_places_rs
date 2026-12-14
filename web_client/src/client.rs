use chrono::NaiveDate;
use common::addon::{
    AddonCatalogueDto, CreateAddonCatalogueRequest, CreateListingAddonRequest, ListingAddonDto,
    UpdateAddonCatalogueRequest, UpdateListingAddonRequest,
};
use common::booking_request::{
    BookingRequestResponse, CreateBookingRequestBody, PriceBreakdown, QuoteRequestBody,
};
use common::models::{
    BookingMessageResponse, BookingMessagesWrapper, BookingResponse, CreateBookingMessageRequest,
    CreateReservationChangeRequest, CreateSessionRequest, ListingDetails, ListingResponse,
    LoginRequest, MarkMessagesReadResponse, NewBookingRequest, NewUserRequest, PriceOverride,
    QuoteReservationChangeRequest, ResendVerificationRequest, ReservationChangeQuoteRequest,
    ReservationChangeQuoteResponse, ReservationChangeRequestResponse,
    RespondReservationChangeRequest, ReviewResponse, SessionResponse, StayQuoteRequest,
    StayQuoteResponse, UpdateUserRequest, UpdatedBookingRequest, UserResponse, VerifyRequest,
};

pub use common::app_client::{ListingSearchParams, ListingSearchRefusal};
use common::app_client::{booking_api_audience, listing_api_audience, user_api_audience};
use common::http_client::AuthenticatedClient;
use common::oauth::{
    AccountIdentitiesResponse, LinkedIdentitySummary, OAuthExchangeRequest, OAuthExchangeResponse,
    OAuthLinkConfirmRequest, OAuthProfileLinkRequest, OAuthProvider, PasswordSetupRequest,
    PortalTarget,
};
use common::turnover::{
    CreateManualTurnoverRequest, CreateTurnoverCommentRequest, InviteStaffRequest,
    PasswordResetRequest, PasswordTokenRedeemRequest, StaffInviteAcceptRequest,
    StaffInviteResponse, StaffListQuery, StaffListResponse, StaffListingAssignment,
    StaffMemberSummary, TransitionTurnoverRequest, TurnoverCommentResponse, TurnoverDetailResponse,
    TurnoverListQuery, TurnoverListResponse, TurnoverResponse, UpdateStaffAssignmentsRequest,
};
use std::sync::Arc;
use topcoat::context::{Cx, try_context};
use uuid::Uuid;

/// Strongly-typed HTTP Client & API Gateway Service registered in the Topcoat router context.
#[derive(Clone)]
pub struct TopcoatApiClient {
    /// Shared authenticated HTTP client used for every backend call.
    pub client: Arc<common::http_client::AuthenticatedClient>,
    /// Base URL of `listing_api`.
    pub listing_api_url: String,
    /// Base URL of `booking_api`.
    pub booking_api_url: String,
    /// Base URL of `user_api`.
    pub user_api_url: String,
    /// Active-currency cache shared by every clone of this client.
    pub currency_cache: Arc<crate::currency_cache::CurrencyCache>,
}

impl std::fmt::Debug for TopcoatApiClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TopcoatApiClient")
            .field("listing_api_url", &self.listing_api_url)
            .field("booking_api_url", &self.booking_api_url)
            .field("user_api_url", &self.user_api_url)
            .finish()
    }
}

impl Default for TopcoatApiClient {
    fn default() -> Self {
        Self::from_env()
    }
}

impl TopcoatApiClient {
    /// Initialize API client reading service URLs from environment variables
    pub fn from_env() -> Self {
        Self {
            client: Arc::new(common::app_client::get_client().clone()),
            listing_api_url: common::app_client::listing_api_url(),
            booking_api_url: common::app_client::booking_api_url(),
            user_api_url: common::app_client::user_api_url(),
            currency_cache: Arc::new(crate::currency_cache::CurrencyCache::new(
                common::app_client::currency_cache_ttl(),
            )),
        }
    }

    /// Builds a client from explicit service URLs, trimming trailing slashes.
    pub fn new(
        client: common::http_client::AuthenticatedClient,
        listing_api_url: String,
        booking_api_url: String,
        user_api_url: String,
    ) -> Self {
        Self {
            client: Arc::new(client),
            listing_api_url: listing_api_url.trim_end_matches('/').to_string(),
            booking_api_url: booking_api_url.trim_end_matches('/').to_string(),
            user_api_url: user_api_url.trim_end_matches('/').to_string(),
            currency_cache: Arc::new(crate::currency_cache::CurrencyCache::new(
                common::app_client::currency_cache_ttl(),
            )),
        }
    }

    /// Search listings with optional filtering
    pub async fn search_listings(
        &self,
        params: ListingSearchParams,
    ) -> anyhow::Result<Vec<ListingResponse>> {
        common::app_client::search_listings_at(
            &self.client,
            &self.listing_api_url,
            &common::app_client::listing_api_audience(),
            params,
        )
        .await
    }

    /// Create a new listing
    pub async fn create_listing(
        &self,
        req: &common::models::NewListingRequest,
        user_jwt: &str,
    ) -> anyhow::Result<common::models::ListingResponse> {
        common::app_client::create_listing(req, user_jwt).await
    }

    /// Get listing details by slug or UUID
    pub async fn get_listing_by_id(
        &self,
        id_or_slug: &str,
        currency: Option<&str>,
    ) -> anyhow::Result<ListingDetails> {
        common::app_client::get_listing_by_id_at(
            &self.client,
            &self.listing_api_url,
            &common::app_client::listing_api_audience(),
            id_or_slug,
            currency,
        )
        .await
    }

    /// Get reviews for a listing
    pub async fn get_listing_reviews(
        &self,
        listing_id: Uuid,
        page: i64,
        per_page: i64,
    ) -> anyhow::Result<Vec<ReviewResponse>> {
        common::app_client::get_listing_reviews(listing_id, page, per_page).await
    }

    /// What a stay costs, for anyone browsing a listing
    pub async fn get_public_stay_quote(
        &self,
        listing_id: Uuid,
        check_in: NaiveDate,
        check_out: NaiveDate,
        guests: u32,
        currency: Option<&str>,
    ) -> anyhow::Result<common::models::StayQuoteResponse> {
        common::app_client::get_public_stay_quote(listing_id, check_in, check_out, guests, currency)
            .await
    }

    /// What a stay costs for an admin or owning host previewing an active or
    /// draft listing in its base currency.
    pub async fn preview_listing_quote(
        &self,
        listing_id: Uuid,
        check_in: NaiveDate,
        check_out: NaiveDate,
        guests: u32,
        jwt: &str,
    ) -> anyhow::Result<common::models::StayQuoteResponse> {
        common::app_client::get_preview_stay_quote(listing_id, check_in, check_out, guests, jwt)
            .await
    }

    /// What a stay costs the guest who owns `jwt`, with any promo code
    pub async fn get_stay_quote(
        &self,
        req: &common::models::StayQuoteRequest,
        jwt: &str,
    ) -> anyhow::Result<common::models::StayQuoteResponse> {
        common::app_client::get_stay_quote(req, jwt).await
    }

    /// Create a pending booking hold as the guest who owns `jwt`
    pub async fn create_booking(
        &self,
        req: &NewBookingRequest,
        jwt: &str,
    ) -> anyhow::Result<BookingResponse> {
        common::app_client::create_booking(req, jwt).await
    }

    /// Bookings visible to the user who owns `jwt` (all for admins, own
    /// listings' for hosts)
    pub async fn get_all_bookings(
        &self,
        page: Option<u32>,
        per_page: Option<u32>,
        jwt: &str,
    ) -> anyhow::Result<Vec<BookingResponse>> {
        common::app_client::get_all_bookings(page, per_page, jwt).await
    }

    /// Update a booking
    pub async fn update_booking(
        &self,
        id: Uuid,
        req: &UpdatedBookingRequest,
    ) -> anyhow::Result<BookingResponse> {
        common::app_client::update_booking(id, req).await
    }

    /// Update booking with optional user JWT token
    pub async fn update_booking_with_auth(
        &self,
        id: Uuid,
        req: &UpdatedBookingRequest,
        user_jwt: Option<&str>,
    ) -> anyhow::Result<BookingResponse> {
        common::app_client::update_booking_with_auth_at(
            &self.client,
            &self.booking_api_url,
            &booking_api_audience(),
            id,
            req,
            user_jwt,
        )
        .await
    }

    /// Get cancellation quote
    pub async fn get_cancellation_quote(
        &self,
        id: Uuid,
    ) -> anyhow::Result<common::cancellation::RefundQuote> {
        common::app_client::get_cancellation_quote(id).await
    }

    /// Get booking messages
    pub async fn get_booking_messages(&self, id: Uuid) -> anyhow::Result<BookingMessagesWrapper> {
        common::app_client::get_booking_messages(id).await
    }

    /// Send a booking message
    pub async fn send_booking_message(
        &self,
        id: Uuid,
        req: &CreateBookingMessageRequest,
    ) -> anyhow::Result<BookingMessageResponse> {
        common::app_client::send_booking_message(id, req).await
    }

    /// Mark booking messages as read
    pub async fn mark_booking_messages_read(
        &self,
        id: Uuid,
    ) -> anyhow::Result<MarkMessagesReadResponse> {
        common::app_client::mark_booking_messages_read(id).await
    }

    /// Retrieve a specific statutory tax document or receipt by number
    pub async fn get_booking_document_by_number(
        &self,
        booking_id: Uuid,
        document_number: &str,
        user_jwt: Option<&str>,
    ) -> anyhow::Result<common::tax_document::TaxDocumentResponse> {
        common::app_client::get_booking_document_by_number_at(
            &self.client,
            &self.booking_api_url,
            &booking_api_audience(),
            booking_id,
            document_number,
            user_jwt,
        )
        .await
    }

    /// List all statutory tax documents for a booking
    pub async fn list_booking_documents(
        &self,
        booking_id: Uuid,
        user_jwt: Option<&str>,
    ) -> anyhow::Result<Vec<common::tax_document::TaxDocumentResponse>> {
        common::app_client::list_booking_documents(booking_id, user_jwt).await
    }

    /// Quote a reservation change (dates & guest counts)
    pub async fn quote_reservation_change(
        &self,
        booking_id: Uuid,
        req: &common::models::ReservationChangeQuoteRequest,
        user_jwt: Option<&str>,
    ) -> anyhow::Result<common::models::ReservationChangeQuoteResponse> {
        common::app_client::quote_reservation_change(booking_id, req, user_jwt).await
    }

    /// Create a bilateral reservation change request
    pub async fn create_reservation_change_request(
        &self,
        booking_id: Uuid,
        req: &common::models::CreateReservationChangeRequest,
        user_jwt: Option<&str>,
    ) -> anyhow::Result<common::models::ReservationChangeRequestResponse> {
        common::app_client::create_reservation_change_request(booking_id, req, user_jwt).await
    }

    /// List reservation change requests for a booking
    pub async fn list_reservation_change_requests(
        &self,
        booking_id: Uuid,
        user_jwt: Option<&str>,
    ) -> anyhow::Result<Vec<common::models::ReservationChangeRequestResponse>> {
        common::app_client::list_reservation_change_requests(booking_id, user_jwt).await
    }

    /// Approve a pending reservation change request
    pub async fn approve_reservation_change_request(
        &self,
        booking_id: Uuid,
        request_id: Uuid,
        req: &common::models::RespondReservationChangeRequest,
        user_jwt: Option<&str>,
    ) -> anyhow::Result<common::models::ReservationChangeRequestResponse> {
        common::app_client::approve_reservation_change_request(
            booking_id, request_id, req, user_jwt,
        )
        .await
    }

    /// Decline a pending reservation change request
    pub async fn decline_reservation_change_request(
        &self,
        booking_id: Uuid,
        request_id: Uuid,
        req: &common::models::RespondReservationChangeRequest,
        user_jwt: Option<&str>,
    ) -> anyhow::Result<common::models::ReservationChangeRequestResponse> {
        common::app_client::decline_reservation_change_request(
            booking_id, request_id, req, user_jwt,
        )
        .await
    }

    /// Withdraw (cancel) a pending reservation change request
    pub async fn cancel_reservation_change_request(
        &self,
        booking_id: Uuid,
        request_id: Uuid,
        user_jwt: Option<&str>,
    ) -> anyhow::Result<common::models::ReservationChangeRequestResponse> {
        common::app_client::cancel_reservation_change_request(booking_id, request_id, user_jwt)
            .await
    }

    /// Get all registered users for admin
    pub async fn get_all_users(
        &self,
        page: Option<u32>,
        per_page: Option<u32>,
        role: Option<String>,
    ) -> anyhow::Result<Vec<UserResponse>> {
        common::app_client::get_all_users(page, per_page, role).await
    }

    /// Get all users with optional pagination, search filtering, and soft-delete filtering
    pub async fn get_all_users_filtered(
        &self,
        page: Option<u32>,
        per_page: Option<u32>,
        search: Option<String>,
        is_deleted: Option<bool>,
    ) -> anyhow::Result<Vec<UserResponse>> {
        // The shared client puts `search` into the URL as-is.
        let search = search.map(|s| encode_query_value(&s));
        common::app_client::get_all_users_filtered(page, per_page, search, is_deleted).await
    }

    /// Soft deletes a user account (marks as deleted and deactivated)
    pub async fn soft_delete_user(&self, id: Uuid) -> anyhow::Result<UserResponse> {
        common::app_client::soft_delete_user(id).await
    }

    /// Permanently purges a user from the database
    pub async fn hard_delete_user(&self, id: Uuid) -> anyhow::Result<()> {
        common::app_client::hard_delete_user(id).await
    }

    /// Restores an archived / soft-deleted user
    pub async fn restore_user(&self, id: Uuid) -> anyhow::Result<UserResponse> {
        common::app_client::restore_user(id).await
    }

    /// Fetch a single user by ID
    pub async fn get_user_by_id(&self, id: Uuid) -> anyhow::Result<UserResponse> {
        let res = common::app_client::fetch_user_profile(&id.to_string()).await?;
        if !res.status().is_success() {
            anyhow::bail!("Failed to fetch user {}: status {}", id, res.status());
        }
        res.json::<UserResponse>()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to parse user: {}", e))
    }

    /// Create user account for admin
    pub async fn create_user(&self, req: &NewUserRequest) -> anyhow::Result<UserResponse> {
        common::app_client::create_user_at(
            &self.client,
            &self.user_api_url,
            &user_api_audience(),
            req,
        )
        .await
    }

    /// Update user credentials and profile for admin
    pub async fn update_user(
        &self,
        id: Uuid,
        req: &UpdateUserRequest,
    ) -> anyhow::Result<UserResponse> {
        common::app_client::update_user_at(
            &self.client,
            &self.user_api_url,
            &user_api_audience(),
            id,
            req,
        )
        .await
    }

    /// Get seasonal price overrides for a listing
    pub async fn get_price_overrides(
        &self,
        listing_id: Uuid,
    ) -> anyhow::Result<Vec<PriceOverride>> {
        common::app_client::get_price_overrides(listing_id).await
    }

    /// Create and persist session in user_api
    pub async fn create_session(
        &self,
        req: &CreateSessionRequest,
    ) -> anyhow::Result<SessionResponse> {
        common::app_client::create_session_at(
            &self.client,
            &self.user_api_url,
            &user_api_audience(),
            req,
        )
        .await
    }

    /// Retrieve session from user_api
    pub async fn get_session(
        &self,
        token_hash: &str,
        namespace: Option<&str>,
    ) -> anyhow::Result<Option<SessionResponse>> {
        common::app_client::get_session_at(
            &self.client,
            &self.user_api_url,
            &user_api_audience(),
            token_hash,
            namespace,
        )
        .await
    }

    /// Delete session in user_api
    pub async fn delete_session(&self, token_hash: &str) -> anyhow::Result<()> {
        common::app_client::delete_session(token_hash).await
    }

    /// Authenticate user credentials with user_api
    pub async fn login_user(&self, req: &LoginRequest) -> anyhow::Result<UserResponse> {
        common::app_client::login_user_at(
            &self.client,
            &self.user_api_url,
            &user_api_audience(),
            req,
        )
        .await
    }

    /// Verifies a user's email address with their 6-character OTP code
    pub async fn verify_user(&self, req: &VerifyRequest) -> anyhow::Result<UserResponse> {
        common::app_client::verify_user_at(
            &self.client,
            &self.user_api_url,
            &user_api_audience(),
            req,
        )
        .await
    }

    /// Resends the 6-character OTP verification code to a user's email address
    pub async fn resend_verification(
        &self,
        req: &ResendVerificationRequest,
    ) -> anyhow::Result<UserResponse> {
        common::app_client::resend_verification(req).await
    }

    /// Retrieve host payout ledger entries
    pub async fn get_host_payout_ledger(
        &self,
        filter: &common::payout::PayoutFilter,
        jwt: &str,
    ) -> anyhow::Result<common::payout::PayoutLedgerResponse> {
        common::app_client::get_host_payout_ledger(filter, jwt).await
    }

    /// Retrieve host payout summary statistics
    pub async fn get_host_payout_summary(
        &self,
        filter: &common::payout::PayoutFilter,
        jwt: &str,
    ) -> anyhow::Result<common::payout::PayoutSummary> {
        common::app_client::get_host_payout_summary(filter, jwt).await
    }

    /// Update payout status (admin only)
    pub async fn update_admin_payout_status(
        &self,
        id: Uuid,
        req: &common::payout::UpdatePayoutStatusRequest,
    ) -> anyhow::Result<common::payout::PayoutLedgerEntry> {
        common::app_client::update_admin_payout_status(id, req).await
    }
}

static DEFAULT_CLIENT: std::sync::OnceLock<TopcoatApiClient> = std::sync::OnceLock::new();

/// Extracts the `TopcoatApiClient` registered on the router (`.with(..)`) from `Cx`.
/// Falls back to environment-configured default instance if not registered in context (useful for isolated unit tests).
pub fn get_api_client(cx: &Cx) -> &TopcoatApiClient {
    if let Some(client) = try_context::<TopcoatApiClient>(cx) {
        client
    } else {
        DEFAULT_CLIENT.get_or_init(TopcoatApiClient::from_env)
    }
}

/// Why a backend call made on behalf of a user failed.
#[derive(Debug, thiserror::Error)]
pub enum UserCallError {
    /// 404: the resource does not exist, or the user may not see it (the
    /// backend answers 404 to strangers to prevent ID enumeration).
    #[error("not found")]
    NotFound,
    /// 401/403: the user token was missing, invalid or not allowed.
    #[error("unauthorized")]
    Unauthorized,
    /// Any other non-success status.
    #[error("backend returned status {0}")]
    Status(u16),
    /// The request could not be sent or the body could not be decoded.
    #[error("backend request failed: {0}")]
    Transport(#[from] reqwest::Error),
    /// No Google ID token could be obtained for the backend (Cloud Run IAM).
    #[error("could not get a service identity token: {0}")]
    Identity(anyhow::Error),
    /// The backend did not answer within the allowed time.
    #[error("backend request timed out after {0:?}")]
    TimedOut(std::time::Duration),
    /// A structured business rejection (`{ "code", "message", ... }`), kept
    /// whole so pages can show its details (e.g. blocking listings).
    #[error("backend rejected the request ({}): {}", .0.code, .0.message)]
    Api(ApiRejection),
}

/// A backend error body with an explicit code.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiRejection {
    /// HTTP status.
    pub status: u16,
    /// Machine-readable code, e.g. `CURRENCY_IN_USE`.
    pub code: String,
    /// Human-readable message.
    pub message: String,
    /// The whole body, for code-specific fields.
    pub body: serde_json::Value,
}

const OAUTH_BACKEND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

fn build_api_rejection(status: u16, body: serde_json::Value) -> ApiRejection {
    let field = |k: &str| body[k].as_str().map(str::to_string);
    ApiRejection {
        status,
        code: field("code").unwrap_or_else(|| format!("HTTP_{status}")),
        message: field("message")
            .or_else(|| field("error"))
            .unwrap_or_else(|| format!("request rejected with status {status}")),
        body,
    }
}

/// Like [`decode`], but keeps structured 400/409/422/429/503 bodies as
/// [`UserCallError::Api`].
pub(crate) async fn decode_api<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, UserCallError> {
    let status = response.status().as_u16();
    match status {
        200..=299 => Ok(response.json::<T>().await?),
        404 => Err(UserCallError::NotFound),
        401 | 403 => Err(UserCallError::Unauthorized),
        400 | 409 | 422 | 429 | 503 => {
            let body: serde_json::Value = response.json().await?;
            Err(UserCallError::Api(build_api_rejection(status, body)))
        }
        other => Err(UserCallError::Status(other)),
    }
}

/// OAuth-specific decoder preserving structured `{ "code", "message" }` [`ApiRejection`] payloads
/// across `400`/`401`/`403`/`404`/`409`/`502`/`503` without altering legacy [`decode_api`].
async fn decode_oauth_api<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, UserCallError> {
    let status = response.status().as_u16();
    match status {
        200..=299 => Ok(response.json::<T>().await?),
        400 | 401 | 403 | 404 | 409 | 502 | 503 => {
            let raw = response.bytes().await?;
            let body: serde_json::Value =
                serde_json::from_slice(&raw).unwrap_or_else(|_| serde_json::json!({}));
            Err(UserCallError::Api(build_api_rejection(status, body)))
        }
        other => Err(UserCallError::Status(other)),
    }
}

async fn send_oauth_request<T: serde::de::DeserializeOwned>(
    request: reqwest::RequestBuilder,
) -> Result<T, UserCallError> {
    let response = request
        .timeout(OAUTH_BACKEND_TIMEOUT)
        .send()
        .await
        .map_err(|err| {
            if err.is_timeout() {
                UserCallError::TimedOut(OAUTH_BACKEND_TIMEOUT)
            } else {
                UserCallError::Transport(err)
            }
        })?;
    decode_oauth_api(response).await
}

impl TopcoatApiClient {
    /// Lists the bookings of `user_id`, authenticated as that user.
    pub async fn get_user_bookings_as(
        &self,
        user_id: Uuid,
        jwt: &str,
    ) -> Result<Vec<BookingResponse>, UserCallError> {
        let url = format!("{}/api/v1/bookings/user/{user_id}", self.booking_api_url);
        get_json_as(&self.client, &url, &booking_api_audience(), jwt).await
    }

    /// A listing's stored location and setting, authenticated as a user who
    /// may manage it (spec 103 §2.2). 403/404 for anyone else.
    pub async fn get_listing_location_as(
        &self,
        id: Uuid,
        jwt: &str,
    ) -> Result<common::location::ListingLocationResponse, UserCallError> {
        let url = format!("{}/api/v1/listings/{id}/location", self.listing_api_url);
        get_json_as(
            &self.client,
            &url,
            &common::app_client::listing_api_audience(),
            jwt,
        )
        .await
    }

    /// Fetches one booking, authenticated as the user who owns `jwt`.
    pub async fn get_booking_as(
        &self,
        id: Uuid,
        jwt: &str,
    ) -> Result<BookingResponse, UserCallError> {
        let url = format!("{}/api/v1/bookings/{id}", self.booking_api_url);
        get_json_as(&self.client, &url, &booking_api_audience(), jwt).await
    }

    /// Fetches a booking's cancellation refund quote, authenticated as the
    /// user who owns `jwt`.
    pub async fn get_cancellation_quote_as(
        &self,
        id: Uuid,
        jwt: &str,
    ) -> Result<common::cancellation::RefundQuote, UserCallError> {
        self.get_cancellation_quote_for(jwt, id, None).await
    }

    /// Fetches a booking's cancellation refund quote (including itemized
    /// `addon_refunds`), optionally overriding `cancelled_by` (`"guest"` or
    /// `"host"`).
    pub async fn get_cancellation_quote_for(
        &self,
        jwt: &str,
        id: Uuid,
        cancelled_by: Option<&str>,
    ) -> Result<common::cancellation::RefundQuote, UserCallError> {
        let mut url = format!(
            "{}/api/v1/bookings/{id}/cancellation-quote",
            self.booking_api_url
        );
        if let Some(initiator) = cancelled_by.map(str::trim).filter(|s| !s.is_empty()) {
            url.push_str(&format!("?cancelled_by={}", encode_query_value(initiator)));
        }
        get_api_json(&self.client, &url, &booking_api_audience(), Some(jwt)).await
    }

    /// Cancels a booking as the user who owns `jwt`, optionally specifying
    /// `cancelled_by` (`"guest"` or `"host"`).
    pub async fn cancel_booking(
        &self,
        jwt: &str,
        booking_id: Uuid,
        cancelled_by: Option<&str>,
    ) -> Result<BookingResponse, UserCallError> {
        let url = format!("{}/api/v1/bookings/{booking_id}", self.booking_api_url);
        let req = UpdatedBookingRequest {
            status: Some("cancelled".to_string()),
            cancelled_by: cancelled_by
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            ..Default::default()
        };
        send_api_json(
            &self.client,
            reqwest::Method::PATCH,
            &url,
            &booking_api_audience(),
            Some(jwt),
            &req,
        )
        .await
    }
}

impl TopcoatApiClient {
    /// Lists global add-on catalogue items (`listing_api` `GET /api/v1/addon-catalogue`).
    pub async fn list_addon_catalogue(
        &self,
        jwt: &str,
        include_inactive: bool,
    ) -> Result<Vec<AddonCatalogueDto>, UserCallError> {
        let url = if include_inactive {
            format!(
                "{}/api/v1/addon-catalogue?include_inactive=true",
                self.listing_api_url
            )
        } else {
            format!("{}/api/v1/addon-catalogue", self.listing_api_url)
        };
        get_api_json(&self.client, &url, &listing_api_audience(), Some(jwt)).await
    }

    /// Creates a new global add-on catalogue entry (`listing_api` `POST /api/v1/admin/addon-catalogue`).
    pub async fn create_addon_catalogue(
        &self,
        jwt: &str,
        req: &CreateAddonCatalogueRequest,
    ) -> Result<AddonCatalogueDto, UserCallError> {
        let url = format!("{}/api/v1/admin/addon-catalogue", self.listing_api_url);
        send_api_json(
            &self.client,
            reqwest::Method::POST,
            &url,
            &listing_api_audience(),
            Some(jwt),
            req,
        )
        .await
    }

    /// Updates or soft-deactivates a global add-on catalogue entry (`listing_api` `PATCH /api/v1/admin/addon-catalogue/{id}`).
    pub async fn update_addon_catalogue(
        &self,
        jwt: &str,
        id: Uuid,
        req: &UpdateAddonCatalogueRequest,
    ) -> Result<AddonCatalogueDto, UserCallError> {
        let url = format!("{}/api/v1/admin/addon-catalogue/{id}", self.listing_api_url);
        send_api_json(
            &self.client,
            reqwest::Method::PATCH,
            &url,
            &listing_api_audience(),
            Some(jwt),
            req,
        )
        .await
    }

    /// Lists add-on services configured on a listing (`listing_api` `GET /api/v1/listings/{id}/addons`).
    pub async fn list_listing_addons(
        &self,
        listing_id: Uuid,
        jwt: Option<&str>,
        include_inactive: bool,
    ) -> Result<Vec<ListingAddonDto>, UserCallError> {
        let url = if include_inactive {
            format!(
                "{}/api/v1/listings/{listing_id}/addons?include_inactive=true",
                self.listing_api_url
            )
        } else {
            format!(
                "{}/api/v1/listings/{listing_id}/addons",
                self.listing_api_url
            )
        };
        get_api_json(&self.client, &url, &listing_api_audience(), jwt).await
    }

    /// Attaches a catalogue-backed or custom add-on service to a listing (`listing_api` `POST /api/v1/listings/{id}/addons`).
    pub async fn create_listing_addon(
        &self,
        jwt: &str,
        listing_id: Uuid,
        req: &CreateListingAddonRequest,
    ) -> Result<ListingAddonDto, UserCallError> {
        let url = format!(
            "{}/api/v1/listings/{listing_id}/addons",
            self.listing_api_url
        );
        send_api_json(
            &self.client,
            reqwest::Method::POST,
            &url,
            &listing_api_audience(),
            Some(jwt),
            req,
        )
        .await
    }

    /// Updates a listing add-on scoped to `(listing_id, addon_id)` (`listing_api` `PATCH /api/v1/listings/{id}/addons/{addon_id}`).
    pub async fn update_listing_addon(
        &self,
        jwt: &str,
        listing_id: Uuid,
        addon_id: Uuid,
        req: &UpdateListingAddonRequest,
    ) -> Result<ListingAddonDto, UserCallError> {
        let url = format!(
            "{}/api/v1/listings/{listing_id}/addons/{addon_id}",
            self.listing_api_url
        );
        send_api_json(
            &self.client,
            reqwest::Method::PATCH,
            &url,
            &listing_api_audience(),
            Some(jwt),
            req,
        )
        .await
    }

    /// A listing's early-bird rules, paused and expired ones included
    /// (`listing_api` `GET /api/v1/listings/{id}/early-bird-rules`).
    pub async fn list_early_bird_rules(
        &self,
        jwt: &str,
        listing_id: Uuid,
    ) -> Result<Vec<common::early_bird::EarlyBirdRuleDto>, UserCallError> {
        let url = format!(
            "{}/api/v1/listings/{listing_id}/early-bird-rules",
            self.listing_api_url
        );
        get_api_json(&self.client, &url, &listing_api_audience(), Some(jwt)).await
    }

    /// Adds an early-bird rule to a listing
    /// (`listing_api` `POST /api/v1/listings/{id}/early-bird-rules`).
    pub async fn create_early_bird_rule(
        &self,
        jwt: &str,
        listing_id: Uuid,
        req: &common::early_bird::EarlyBirdRuleInput,
    ) -> Result<common::early_bird::EarlyBirdRuleDto, UserCallError> {
        let url = format!(
            "{}/api/v1/listings/{listing_id}/early-bird-rules",
            self.listing_api_url
        );
        send_api_json(
            &self.client,
            reqwest::Method::POST,
            &url,
            &listing_api_audience(),
            Some(jwt),
            req,
        )
        .await
    }

    /// Edits, pauses or resumes a rule
    /// (`listing_api` `PATCH /api/v1/listings/{id}/early-bird-rules/{rule_id}`).
    pub async fn update_early_bird_rule(
        &self,
        jwt: &str,
        listing_id: Uuid,
        rule_id: Uuid,
        req: &common::early_bird::UpdateEarlyBirdRuleRequest,
    ) -> Result<common::early_bird::EarlyBirdRuleDto, UserCallError> {
        let url = format!(
            "{}/api/v1/listings/{listing_id}/early-bird-rules/{rule_id}",
            self.listing_api_url
        );
        send_api_json(
            &self.client,
            reqwest::Method::PATCH,
            &url,
            &listing_api_audience(),
            Some(jwt),
            req,
        )
        .await
    }

    /// Pauses (`active = false`) or resumes a rule; see
    /// [`Self::update_early_bird_rule`].
    pub async fn toggle_early_bird_rule(
        &self,
        jwt: &str,
        listing_id: Uuid,
        rule_id: Uuid,
        active: bool,
    ) -> Result<common::early_bird::EarlyBirdRuleDto, UserCallError> {
        let req = common::early_bird::UpdateEarlyBirdRuleRequest {
            terms: None,
            is_active: Some(active),
        };
        self.update_early_bird_rule(jwt, listing_id, rule_id, &req)
            .await
    }

    /// Deletes a rule
    /// (`listing_api` `DELETE /api/v1/listings/{id}/early-bird-rules/{rule_id}`).
    pub async fn delete_early_bird_rule(
        &self,
        jwt: &str,
        listing_id: Uuid,
        rule_id: Uuid,
    ) -> Result<(), UserCallError> {
        let url = format!(
            "{}/api/v1/listings/{listing_id}/early-bird-rules/{rule_id}",
            self.listing_api_url
        );
        let request = service_request(
            &self.client,
            reqwest::Method::DELETE,
            &url,
            &listing_api_audience(),
            Some(jwt),
        )
        .await?;
        let response = request.send().await?;
        if response.status().as_u16() == 204 {
            Ok(())
        } else {
            decode_api::<serde_json::Value>(response).await.map(|_| ())
        }
    }

    /// Quotes a stay (including promo code and selected `addons`) for the signed-in guest
    /// (`booking_api` `POST /api/v1/bookings/quote`).
    pub async fn signed_in_quote(
        &self,
        jwt: &str,
        req: &StayQuoteRequest,
    ) -> Result<StayQuoteResponse, UserCallError> {
        let url = format!("{}/api/v1/bookings/quote", self.booking_api_url);
        send_api_json(
            &self.client,
            reqwest::Method::POST,
            &url,
            &booking_api_audience(),
            Some(jwt),
            req,
        )
        .await
    }

    /// Places a pending booking hold (including selected `addons`) as the signed-in guest
    /// (`booking_api` `POST /api/v1/bookings`), preserving structured `ApiRejection` codes.
    pub async fn create_booking_as(
        &self,
        jwt: &str,
        req: &NewBookingRequest,
    ) -> Result<BookingResponse, UserCallError> {
        let url = format!("{}/api/v1/bookings", self.booking_api_url);
        send_api_json(
            &self.client,
            reqwest::Method::POST,
            &url,
            &booking_api_audience(),
            Some(jwt),
            req,
        )
        .await
    }

    /// Submits a Request-to-Book (including `addons`, such as `quote_on_request` items)
    /// (`booking_api` `POST /api/v1/booking-requests`).
    pub async fn create_booking_request(
        &self,
        jwt: &str,
        req: &CreateBookingRequestBody,
    ) -> Result<BookingRequestResponse, UserCallError> {
        let url = format!("{}/api/v1/booking-requests", self.booking_api_url);
        send_api_json(
            &self.client,
            reqwest::Method::POST,
            &url,
            &booking_api_audience(),
            Some(jwt),
            req,
        )
        .await
    }

    /// Sends a custom quote (with per-line `addon_quotes`) on a Request-to-Book
    /// (`booking_api` `POST /api/v1/booking-requests/{id}/quote`).
    pub async fn quote_booking_request(
        &self,
        jwt: &str,
        request_id: Uuid,
        req: &QuoteRequestBody,
    ) -> Result<BookingRequestResponse, UserCallError> {
        let url = format!(
            "{}/api/v1/booking-requests/{request_id}/quote",
            self.booking_api_url
        );
        send_api_json(
            &self.client,
            reqwest::Method::POST,
            &url,
            &booking_api_audience(),
            Some(jwt),
            req,
        )
        .await
    }

    /// Previews a custom quote (with per-line `addon_quotes`) without sending it
    /// (`booking_api` `POST /api/v1/booking-requests/{id}/quote-preview`).
    pub async fn preview_booking_request_quote(
        &self,
        jwt: &str,
        request_id: Uuid,
        req: &QuoteRequestBody,
    ) -> Result<PriceBreakdown, UserCallError> {
        let url = format!(
            "{}/api/v1/booking-requests/{request_id}/quote-preview",
            self.booking_api_url
        );
        send_api_json(
            &self.client,
            reqwest::Method::POST,
            &url,
            &booking_api_audience(),
            Some(jwt),
            req,
        )
        .await
    }

    /// Quotes a proposed reservation change including `addons_delta`
    /// (`booking_api` `POST /api/v1/bookings/{id}/change-quote`).
    pub async fn quote_reservation_change_as(
        &self,
        jwt: &str,
        booking_id: Uuid,
        req: &ReservationChangeQuoteRequest,
    ) -> Result<ReservationChangeQuoteResponse, UserCallError> {
        let url = format!(
            "{}/api/v1/bookings/{booking_id}/change-quote",
            self.booking_api_url
        );
        send_api_json(
            &self.client,
            reqwest::Method::POST,
            &url,
            &booking_api_audience(),
            Some(jwt),
            req,
        )
        .await
    }

    /// Submits a reservation change request including `addons_delta`
    /// (`booking_api` `POST /api/v1/bookings/{id}/change-requests`).
    pub async fn create_reservation_change_request_as(
        &self,
        jwt: &str,
        booking_id: Uuid,
        req: &CreateReservationChangeRequest,
    ) -> Result<ReservationChangeRequestResponse, UserCallError> {
        let url = format!(
            "{}/api/v1/bookings/{booking_id}/change-requests",
            self.booking_api_url
        );
        send_api_json(
            &self.client,
            reqwest::Method::POST,
            &url,
            &booking_api_audience(),
            Some(jwt),
            req,
        )
        .await
    }

    /// Quotes `quote_on_request` add-on lines on a `pending_host_quote` reservation change request
    /// (`booking_api` `POST /api/v1/bookings/{id}/change-requests/{req_id}/quote`).
    pub async fn quote_change_request(
        &self,
        jwt: &str,
        booking_id: Uuid,
        request_id: Uuid,
        req: &QuoteReservationChangeRequest,
    ) -> Result<ReservationChangeRequestResponse, UserCallError> {
        let url = format!(
            "{}/api/v1/bookings/{booking_id}/change-requests/{request_id}/quote",
            self.booking_api_url
        );
        send_api_json(
            &self.client,
            reqwest::Method::POST,
            &url,
            &booking_api_audience(),
            Some(jwt),
            req,
        )
        .await
    }

    /// Accepts and settles a `quoted_pending_guest` reservation change request as the booking guest
    /// (`booking_api` `POST /api/v1/bookings/{id}/change-requests/{req_id}/accept`).
    pub async fn accept_quoted_change_request(
        &self,
        jwt: &str,
        booking_id: Uuid,
        request_id: Uuid,
    ) -> Result<ReservationChangeRequestResponse, UserCallError> {
        let url = format!(
            "{}/api/v1/bookings/{booking_id}/change-requests/{request_id}/accept",
            self.booking_api_url
        );
        send_api_json(
            &self.client,
            reqwest::Method::POST,
            &url,
            &booking_api_audience(),
            Some(jwt),
            &RespondReservationChangeRequest::default(),
        )
        .await
    }
}

impl TopcoatApiClient {
    /// A booking's message thread, as the user who owns `jwt` (guest, host or
    /// admin of that booking).
    pub async fn get_booking_messages_as(
        &self,
        id: Uuid,
        jwt: &str,
    ) -> Result<BookingMessagesWrapper, UserCallError> {
        let url = format!("{}/api/v1/bookings/{id}/messages", self.booking_api_url);
        get_json_as(&self.client, &url, &booking_api_audience(), jwt).await
    }

    /// Posts a message to a booking's thread as the user who owns `jwt`.
    pub async fn send_booking_message_as(
        &self,
        id: Uuid,
        text: &str,
        jwt: &str,
    ) -> Result<BookingMessageResponse, UserCallError> {
        let url = format!("{}/api/v1/bookings/{id}/messages", self.booking_api_url);
        let body = CreateBookingMessageRequest {
            message_text: text.to_string(),
        };
        send_json_as(
            &self.client,
            reqwest::Method::POST,
            &url,
            &booking_api_audience(),
            jwt,
            &body,
        )
        .await
    }

    /// Marks the other party's messages read, as the user who owns `jwt`.
    pub async fn mark_booking_messages_read_as(
        &self,
        id: Uuid,
        jwt: &str,
    ) -> Result<MarkMessagesReadResponse, UserCallError> {
        let url = format!(
            "{}/api/v1/bookings/{id}/messages/read",
            self.booking_api_url
        );
        send_json_as(
            &self.client,
            reqwest::Method::PATCH,
            &url,
            &booking_api_audience(),
            jwt,
            &serde_json::json!({}),
        )
        .await
    }

    /// Lists saved pre-arrival message templates for the signed-in host or admin
    /// (`booking_api` `GET /api/v1/message-templates`).
    pub async fn list_message_templates_as(
        &self,
        jwt: &str,
        listing_id: Option<Uuid>,
    ) -> Result<Vec<common::message_template::MessageTemplateResponse>, UserCallError> {
        let mut url = format!("{}/api/v1/message-templates", self.booking_api_url);
        if let Some(lid) = listing_id {
            url.push_str(&format!("?listing_id={lid}"));
        }
        get_api_json(&self.client, &url, &booking_api_audience(), Some(jwt)).await
    }

    /// Creates a new pre-arrival message template owned by the signed-in user
    /// (`booking_api` `POST /api/v1/message-templates`).
    pub async fn create_message_template_as(
        &self,
        req: &common::message_template::CreateMessageTemplateRequest,
        jwt: &str,
    ) -> Result<common::message_template::MessageTemplateResponse, UserCallError> {
        let url = format!("{}/api/v1/message-templates", self.booking_api_url);
        send_api_json(
            &self.client,
            reqwest::Method::POST,
            &url,
            &booking_api_audience(),
            Some(jwt),
            req,
        )
        .await
    }

    /// Updates an existing pre-arrival message template owned by the signed-in user
    /// (`booking_api` `PUT /api/v1/message-templates/{id}`).
    pub async fn update_message_template_as(
        &self,
        id: Uuid,
        req: &common::message_template::UpdateMessageTemplateRequest,
        jwt: &str,
    ) -> Result<common::message_template::MessageTemplateResponse, UserCallError> {
        let url = format!("{}/api/v1/message-templates/{id}", self.booking_api_url);
        send_api_json(
            &self.client,
            reqwest::Method::PUT,
            &url,
            &booking_api_audience(),
            Some(jwt),
            req,
        )
        .await
    }

    /// Deletes a pre-arrival message template owned by the signed-in user
    /// (`booking_api` `DELETE /api/v1/message-templates/{id}`).
    pub async fn delete_message_template_as(
        &self,
        id: Uuid,
        jwt: &str,
    ) -> Result<(), UserCallError> {
        let url = format!("{}/api/v1/message-templates/{id}", self.booking_api_url);
        let request = service_request(
            &self.client,
            reqwest::Method::DELETE,
            &url,
            &booking_api_audience(),
            Some(jwt),
        )
        .await?;
        let response = request.send().await?;
        if response.status().as_u16() == 204 {
            Ok(())
        } else {
            decode_api::<serde_json::Value>(response).await.map(|_| ())
        }
    }
}

impl TopcoatApiClient {
    /// One user's account, from `user_api`'s `/api/v1/users/user/{id}`.
    pub async fn get_user_profile(&self, id: Uuid) -> Result<UserResponse, UserCallError> {
        let url = format!("{}/api/v1/users/user/{id}", self.user_api_url);
        let request = service_request(
            &self.client,
            reqwest::Method::GET,
            &url,
            &user_api_audience(),
            None,
        )
        .await?;
        decode(request.send().await?).await
    }

    /// Initiates a password-reset email link for `req.email` (`202 Accepted`).
    pub async fn request_password_reset(
        &self,
        req: &PasswordResetRequest,
    ) -> Result<(), UserCallError> {
        let url = format!("{}/api/v1/users/password-reset/request", self.user_api_url);
        let _: serde_json::Value = send_api_json(
            &self.client,
            reqwest::Method::POST,
            &url,
            &user_api_audience(),
            None,
            req,
        )
        .await?;
        Ok(())
    }

    /// Redeems a single-use invite or password-reset token to set a new password.
    pub async fn confirm_password_reset(
        &self,
        req: &PasswordTokenRedeemRequest,
    ) -> Result<(), UserCallError> {
        let url = format!("{}/api/v1/users/password-reset/confirm", self.user_api_url);
        let _: serde_json::Value = send_api_json(
            &self.client,
            reqwest::Method::POST,
            &url,
            &user_api_audience(),
            None,
            req,
        )
        .await?;
        Ok(())
    }

    /// Lists host-scoped staff users visible to the authenticated host/admin caller.
    pub async fn list_staff_users(
        &self,
        query: &StaffListQuery,
        user_jwt: &str,
    ) -> Result<StaffListResponse, UserCallError> {
        let url = common::app_client::staff_users_list_url(&self.user_api_url, query);
        let request = service_request(
            &self.client,
            reqwest::Method::GET,
            &url,
            &user_api_audience(),
            Some(user_jwt),
        )
        .await?;
        decode_api(request.send().await?).await
    }

    /// Invites a staff user via `POST /api/v1/staff-users`.
    pub async fn invite_staff_user(
        &self,
        req: &InviteStaffRequest,
        user_jwt: &str,
    ) -> Result<StaffInviteResponse, UserCallError> {
        let url = format!("{}/api/v1/staff-users", self.user_api_url);
        send_api_json(
            &self.client,
            reqwest::Method::POST,
            &url,
            &user_api_audience(),
            Some(user_jwt),
            req,
        )
        .await
    }

    /// Redeems a single-use `staff_accept` invitation token (`POST /api/v1/users/staff-invite/accept`).
    pub async fn accept_staff_invite(
        &self,
        req: &StaffInviteAcceptRequest,
    ) -> Result<(), UserCallError> {
        let url = format!("{}/api/v1/users/staff-invite/accept", self.user_api_url);
        let _: serde_json::Value = send_api_json(
            &self.client,
            reqwest::Method::POST,
            &url,
            &user_api_audience(),
            None,
            req,
        )
        .await?;
        Ok(())
    }

    /// Replaces the target staff user's assigned listings within the caller's ownership scope.
    pub async fn update_staff_listings(
        &self,
        staff_user_id: Uuid,
        req: &UpdateStaffAssignmentsRequest,
        user_jwt: &str,
    ) -> Result<StaffMemberSummary, UserCallError> {
        let url = format!(
            "{}/api/v1/staff-users/{staff_user_id}/listings",
            self.user_api_url
        );
        send_api_json(
            &self.client,
            reqwest::Method::PUT,
            &url,
            &user_api_audience(),
            Some(user_jwt),
            req,
        )
        .await
    }

    /// Invalidates prior unused invite links and emails a fresh onboarding link.
    pub async fn resend_staff_invite(
        &self,
        staff_user_id: Uuid,
        user_jwt: &str,
    ) -> Result<(), UserCallError> {
        let url = format!(
            "{}/api/v1/staff-users/{staff_user_id}/resend-invite",
            self.user_api_url
        );
        let request = service_request(
            &self.client,
            reqwest::Method::POST,
            &url,
            &user_api_audience(),
            Some(user_jwt),
        )
        .await?;
        let _: serde_json::Value = decode_api(request.send().await?).await?;
        Ok(())
    }

    /// Removes a staff user from the caller's roster and owned listings.
    pub async fn remove_staff_user(
        &self,
        staff_user_id: Uuid,
        user_jwt: &str,
    ) -> Result<(), UserCallError> {
        let url = format!("{}/api/v1/staff-users/{staff_user_id}", self.user_api_url);
        let request = service_request(
            &self.client,
            reqwest::Method::DELETE,
            &url,
            &user_api_audience(),
            Some(user_jwt),
        )
        .await?;
        let _: serde_json::Value = decode_api(request.send().await?).await?;
        Ok(())
    }

    /// Lists all active properties accessible to `user_jwt` for turnover filtering and creation
    /// (`booking_api` `GET /api/v1/turnovers/listings`).
    pub async fn list_turnover_listings(
        &self,
        user_jwt: &str,
    ) -> Result<Vec<StaffListingAssignment>, UserCallError> {
        let url = format!("{}/api/v1/turnovers/listings", self.booking_api_url);
        let request = service_request(
            &self.client,
            reqwest::Method::GET,
            &url,
            &booking_api_audience(),
            Some(user_jwt),
        )
        .await?;
        decode_api(request.send().await?).await
    }

    /// Lists turnover dispatch cards visible to `user_jwt` (`booking_api` `GET /api/v1/turnovers`).
    pub async fn list_turnovers(
        &self,
        query: &TurnoverListQuery,
        user_jwt: &str,
    ) -> Result<TurnoverListResponse, UserCallError> {
        let url = common::app_client::turnovers_list_url(&self.booking_api_url, query);
        let request = service_request(
            &self.client,
            reqwest::Method::GET,
            &url,
            &booking_api_audience(),
            Some(user_jwt),
        )
        .await?;
        decode_api(request.send().await?).await
    }

    /// Fetches a single scoped turnover detail (`booking_api` `GET /api/v1/turnovers/{id}`).
    pub async fn get_turnover_detail(
        &self,
        turnover_id: Uuid,
        user_jwt: &str,
    ) -> Result<TurnoverDetailResponse, UserCallError> {
        let url = common::app_client::turnover_detail_url(&self.booking_api_url, turnover_id);
        let request = service_request(
            &self.client,
            reqwest::Method::GET,
            &url,
            &booking_api_audience(),
            Some(user_jwt),
        )
        .await?;
        decode_api(request.send().await?).await
    }

    /// Creates a manual turnover (`booking_api` `POST /api/v1/turnovers`).
    pub async fn create_manual_turnover(
        &self,
        req: &CreateManualTurnoverRequest,
        user_jwt: &str,
    ) -> Result<TurnoverResponse, UserCallError> {
        let url = common::app_client::turnovers_create_url(&self.booking_api_url);
        let request = service_request(
            &self.client,
            reqwest::Method::POST,
            &url,
            &booking_api_audience(),
            Some(user_jwt),
        )
        .await?;
        decode_api(request.json(req).send().await?).await
    }

    /// Transitions a turnover's operational status (`booking_api` `POST /api/v1/turnovers/{id}/status`).
    pub async fn transition_turnover_status(
        &self,
        turnover_id: Uuid,
        req: &TransitionTurnoverRequest,
        user_jwt: &str,
    ) -> Result<TurnoverResponse, UserCallError> {
        let url = common::app_client::turnover_status_url(&self.booking_api_url, turnover_id);
        let request = service_request(
            &self.client,
            reqwest::Method::POST,
            &url,
            &booking_api_audience(),
            Some(user_jwt),
        )
        .await?;
        decode_api(request.json(req).send().await?).await
    }

    /// Posts a comment on a turnover (`booking_api` `POST /api/v1/turnovers/{id}/comments`).
    pub async fn post_turnover_comment(
        &self,
        turnover_id: Uuid,
        req: &CreateTurnoverCommentRequest,
        user_jwt: &str,
    ) -> Result<TurnoverCommentResponse, UserCallError> {
        let url = common::app_client::turnover_comments_url(&self.booking_api_url, turnover_id);
        let request = service_request(
            &self.client,
            reqwest::Method::POST,
            &url,
            &booking_api_audience(),
            Some(user_jwt),
        )
        .await?;
        decode_api(request.json(req).send().await?).await
    }
}

impl TopcoatApiClient {
    /// Asks `listing_api` for GCP V4 signed upload URLs for new listing
    /// photos (the browser then uploads straight to Cloud Storage).
    pub async fn presign_listing_images(
        &self,
        listing_id: Uuid,
        req: &common::models::ImagePresignRequest,
        user_jwt: &str,
    ) -> anyhow::Result<Vec<common::models::ImagePresignResponse>> {
        let url = format!(
            "{}/api/v1/listings/{listing_id}/images/presign",
            self.listing_api_url
        );
        let audience = common::app_client::listing_api_audience();
        let res = self
            .client
            .user_request(reqwest::Method::POST, &url, &audience, Some(user_jwt))
            .await?
            .json(req)
            .send()
            .await?;
        if !res.status().is_success() {
            anyhow::bail!("presign failed with status {}", res.status());
        }
        Ok(res.json().await?)
    }
}

impl TopcoatApiClient {
    /// Overrides a payout's status as the admin who owns `jwt` (`booking_api`
    /// requires the admin role; the legacy call sent no user token).
    pub async fn update_payout_status_as(
        &self,
        id: Uuid,
        req: &common::payout::UpdatePayoutStatusRequest,
        jwt: &str,
    ) -> Result<common::payout::PayoutLedgerEntry, UserCallError> {
        let url = format!("{}/api/v1/admin/ledger/{id}/status", self.booking_api_url);
        send_json_as(
            &self.client,
            reqwest::Method::PATCH,
            &url,
            &booking_api_audience(),
            jwt,
            req,
        )
        .await
    }

    /// Active currencies for selectors, from the in-process cache.
    pub async fn active_currencies(
        &self,
    ) -> Result<Arc<Vec<common::currency::Currency>>, UserCallError> {
        let url = format!("{}/api/v1/currencies", self.booking_api_url);
        self.currency_cache
            .get_or_refresh(|| async {
                let request = service_request(
                    &self.client,
                    reqwest::Method::GET,
                    &url,
                    &booking_api_audience(),
                    None,
                )
                .await?;
                decode::<common::currency::CurrenciesResponse>(request.send().await?)
                    .await
                    .map(|r| r.currencies)
            })
            .await
            .map_err(|e| match e {
                crate::currency_cache::RefreshError::Fetch(e) => e,
                crate::currency_cache::RefreshError::TimedOut(after) => {
                    UserCallError::TimedOut(after)
                }
            })
    }

    /// Drops the cached currency list (call after a currency change).
    pub async fn invalidate_currencies(&self) {
        self.currency_cache.invalidate().await;
    }

    /// Every currency including inactive ones, as the admin who owns `jwt`.
    pub async fn list_all_currencies_as(
        &self,
        jwt: &str,
    ) -> Result<common::currency::CurrenciesResponse, UserCallError> {
        let url = format!("{}/api/v1/admin/currencies", self.booking_api_url);
        let request = service_request(
            &self.client,
            reqwest::Method::GET,
            &url,
            &booking_api_audience(),
            Some(jwt),
        )
        .await?;
        decode_api(request.send().await?).await
    }

    /// Adds a currency, as the admin who owns `jwt`.
    pub async fn create_currency_as(
        &self,
        jwt: &str,
        req: &common::currency::CreateCurrencyRequest,
    ) -> Result<common::currency::Currency, UserCallError> {
        let url = format!("{}/api/v1/admin/currencies", self.booking_api_url);
        let request = service_request(
            &self.client,
            reqwest::Method::POST,
            &url,
            &booking_api_audience(),
            Some(jwt),
        )
        .await?;
        let created = decode_api(request.json(req).send().await?).await;
        self.invalidate_currencies().await;
        created
    }

    /// One page of promo codes the user who owns `jwt` manages.
    pub async fn list_promo_codes_as(
        &self,
        jwt: &str,
        page: u32,
    ) -> Result<common::promo::PromoCodesResponse, UserCallError> {
        let url = format!(
            "{}/api/v1/admin/promo-codes?page={page}",
            self.booking_api_url
        );
        let request = service_request(
            &self.client,
            reqwest::Method::GET,
            &url,
            &booking_api_audience(),
            Some(jwt),
        )
        .await?;
        decode_api(request.send().await?).await
    }

    /// Creates a promo code, as the admin or host who owns `jwt`.
    pub async fn create_promo_code_as(
        &self,
        jwt: &str,
        req: &common::promo::CreatePromoCodeRequest,
    ) -> Result<common::promo::PromoCodeResponse, UserCallError> {
        let url = format!("{}/api/v1/admin/promo-codes", self.booking_api_url);
        let request = service_request(
            &self.client,
            reqwest::Method::POST,
            &url,
            &booking_api_audience(),
            Some(jwt),
        )
        .await?;
        decode_api(request.json(req).send().await?).await
    }

    /// Deactivates a promo code, as the admin or host who owns `jwt`.
    pub async fn deactivate_promo_code_as(
        &self,
        jwt: &str,
        id: Uuid,
    ) -> Result<common::promo::PromoCodeResponse, UserCallError> {
        let url = format!(
            "{}/api/v1/admin/promo-codes/{id}/deactivate",
            self.booking_api_url
        );
        let request = service_request(
            &self.client,
            reqwest::Method::POST,
            &url,
            &booking_api_audience(),
            Some(jwt),
        )
        .await?;
        decode_api(request.send().await?).await
    }

    /// Renames and/or (de)activates a currency, as the admin who owns `jwt`.
    pub async fn update_currency_as(
        &self,
        jwt: &str,
        code: &common::currency::CurrencyCode,
        req: &common::currency::UpdateCurrencyRequest,
    ) -> Result<common::currency::Currency, UserCallError> {
        let url = format!("{}/api/v1/admin/currencies/{code}", self.booking_api_url);
        let request = service_request(
            &self.client,
            reqwest::Method::PATCH,
            &url,
            &booking_api_audience(),
            Some(jwt),
        )
        .await?;
        let updated = decode_api(request.json(req).send().await?).await;
        self.invalidate_currencies().await;
        updated
    }

    /// Publishes a rate version, as the admin who owns `jwt`.
    pub async fn publish_rate_as(
        &self,
        jwt: &str,
        req: &common::exchange_rate::PublishRateRequest,
    ) -> Result<common::exchange_rate::RateVersion, UserCallError> {
        let url = format!("{}/api/v1/admin/exchange-rates", self.booking_api_url);
        let request = self.admin_request(reqwest::Method::POST, &url, jwt).await?;
        decode_api(request.json(req).send().await?).await
    }

    /// Deletes a scheduled rate version, as the admin who owns `jwt`.
    pub async fn delete_scheduled_rate_as(&self, jwt: &str, id: Uuid) -> Result<(), UserCallError> {
        let url = format!("{}/api/v1/admin/exchange-rates/{id}", self.booking_api_url);
        let request = self
            .admin_request(reqwest::Method::DELETE, &url, jwt)
            .await?;
        let response = request.send().await?;
        if response.status().as_u16() == 204 {
            Ok(())
        } else {
            decode_api::<serde_json::Value>(response).await.map(|_| ())
        }
    }

    /// Retires `base → target`, as the admin who owns `jwt`.
    pub async fn retire_pair_as(
        &self,
        jwt: &str,
        base: &common::currency::CurrencyCode,
        target: &common::currency::CurrencyCode,
    ) -> Result<common::exchange_rate::PairHistoryResponse, UserCallError> {
        let url = format!(
            "{}/api/v1/admin/exchange-rates/{base}/{target}/retire",
            self.booking_api_url
        );
        let request = self.admin_request(reqwest::Method::POST, &url, jwt).await?;
        decode_api(request.send().await?).await
    }

    /// Every version of `base → target`, as the admin who owns `jwt`.
    pub async fn pair_history_as(
        &self,
        jwt: &str,
        base: &common::currency::CurrencyCode,
        target: &common::currency::CurrencyCode,
    ) -> Result<common::exchange_rate::PairHistoryResponse, UserCallError> {
        let url = format!(
            "{}/api/v1/admin/exchange-rates/{base}/{target}/history",
            self.booking_api_url
        );
        let request = self.admin_request(reqwest::Method::GET, &url, jwt).await?;
        decode_api(request.send().await?).await
    }

    /// Listing base currencies that cannot be quoted in an active currency.
    pub async fn rate_coverage_as(
        &self,
        jwt: &str,
    ) -> Result<Vec<common::exchange_rate::RateCoverageGap>, UserCallError> {
        let url = format!(
            "{}/api/v1/admin/exchange-rates/coverage",
            self.booking_api_url
        );
        let request = self.admin_request(reqwest::Method::GET, &url, jwt).await?;
        decode_api(request.send().await?).await
    }

    /// A request to `booking_api` as the user who owns `jwt`.
    async fn admin_request(
        &self,
        method: reqwest::Method,
        url: &str,
        jwt: &str,
    ) -> Result<reqwest::RequestBuilder, UserCallError> {
        service_request(
            &self.client,
            method,
            url,
            &booking_api_audience(),
            Some(jwt),
        )
        .await
    }

    /// The newest rate per currency pair, as the admin or host who owns `jwt`.
    pub async fn get_exchange_rates_as(
        &self,
        jwt: &str,
    ) -> Result<common::exchange_rate::ExchangeRatesResponse, UserCallError> {
        let url = format!("{}/api/v1/admin/exchange-rates", self.booking_api_url);
        get_json_as(&self.client, &url, &booking_api_audience(), jwt).await
    }

    /// Exchanges a Google OAuth code + PKCE verifier via `user_api` within a bounded `15s` timeout.
    pub async fn oauth_google_exchange(
        &self,
        req: &OAuthExchangeRequest,
    ) -> Result<OAuthExchangeResponse, UserCallError> {
        let url = format!("{}/api/v1/users/oauth/google/exchange", self.user_api_url);
        let request = service_request(
            &self.client,
            reqwest::Method::POST,
            &url,
            &user_api_audience(),
            None,
        )
        .await?;
        send_oauth_request(request.json(req)).await
    }

    /// Completes interstitial password confirmation for Google account linking via `user_api`.
    pub async fn oauth_google_link_confirm(
        &self,
        req: &OAuthLinkConfirmRequest,
    ) -> Result<UserResponse, UserCallError> {
        let url = format!(
            "{}/api/v1/users/oauth/google/link-confirm",
            self.user_api_url
        );
        let request = service_request(
            &self.client,
            reqwest::Method::POST,
            &url,
            &user_api_audience(),
            None,
        )
        .await?;
        send_oauth_request(request.json(req)).await
    }

    /// Lists external identities and `has_password` for the authenticated user (`jwt`).
    pub async fn get_my_identities_as(
        &self,
        jwt: &str,
    ) -> Result<AccountIdentitiesResponse, UserCallError> {
        let url = format!("{}/api/v1/users/me/identities", self.user_api_url);
        let request = service_request(
            &self.client,
            reqwest::Method::GET,
            &url,
            &user_api_audience(),
            Some(jwt),
        )
        .await?;
        send_oauth_request(request).await
    }

    /// Links a Google account to the authenticated user (`jwt`) from profile/account settings.
    pub async fn link_my_google_identity_as(
        &self,
        req: &OAuthProfileLinkRequest,
        jwt: &str,
    ) -> Result<LinkedIdentitySummary, UserCallError> {
        let url = format!(
            "{}/api/v1/users/me/identities/google/link",
            self.user_api_url
        );
        let request = service_request(
            &self.client,
            reqwest::Method::POST,
            &url,
            &user_api_audience(),
            Some(jwt),
        )
        .await?;
        send_oauth_request(request.json(req)).await
    }

    /// Unlinks `provider` from the authenticated user (`jwt`), failing with `409` if last auth.
    pub async fn unlink_my_identity_as(
        &self,
        provider: OAuthProvider,
        jwt: &str,
    ) -> Result<(), UserCallError> {
        let url = format!(
            "{}/api/v1/users/me/identities/{}",
            self.user_api_url,
            provider.as_str()
        );
        let request = service_request(
            &self.client,
            reqwest::Method::DELETE,
            &url,
            &user_api_audience(),
            Some(jwt),
        )
        .await?;
        let _: serde_json::Value = send_oauth_request(request).await?;
        Ok(())
    }

    /// Triggers a single-use password setup/reset link email for the signed-in user (`jwt`).
    pub async fn request_my_password_setup_as(
        &self,
        portal: PortalTarget,
        jwt: &str,
    ) -> Result<(), UserCallError> {
        let url = format!("{}/api/v1/users/me/password-setup", self.user_api_url);
        let request = service_request(
            &self.client,
            reqwest::Method::POST,
            &url,
            &user_api_audience(),
            Some(jwt),
        )
        .await?;
        let _: serde_json::Value =
            send_oauth_request(request.json(&PasswordSetupRequest { portal })).await?;
        Ok(())
    }
}

/// A request carrying the service identity token (Cloud Run IAM), the gateway
/// API key if configured, and the user's JWT when given.
pub(crate) async fn service_request(
    client: &AuthenticatedClient,
    method: reqwest::Method,
    url: &str,
    audience: &str,
    jwt: Option<&str>,
) -> Result<reqwest::RequestBuilder, UserCallError> {
    client
        .user_request(method, url, audience, jwt)
        .await
        .map_err(UserCallError::Identity)
}

/// Sends a GET (optionally authenticated by `jwt`) and decodes structured API rejections.
async fn get_api_json<T: serde::de::DeserializeOwned>(
    client: &AuthenticatedClient,
    url: &str,
    audience: &str,
    jwt: Option<&str>,
) -> Result<T, UserCallError> {
    let request = service_request(client, reqwest::Method::GET, url, audience, jwt).await?;
    decode_api(request.send().await?).await
}

/// Sends a JSON body (optionally authenticated by `jwt`) and decodes structured API rejections.
pub(crate) async fn send_api_json<B: serde::Serialize + ?Sized, T: serde::de::DeserializeOwned>(
    client: &AuthenticatedClient,
    method: reqwest::Method,
    url: &str,
    audience: &str,
    jwt: Option<&str>,
    body: &B,
) -> Result<T, UserCallError> {
    let request = service_request(client, method, url, audience, jwt).await?;
    decode_api(request.json(body).send().await?).await
}

/// Sends a JSON body as the user who owns `jwt` and decodes a JSON response.
async fn send_json_as<B: serde::Serialize + ?Sized, T: serde::de::DeserializeOwned>(
    client: &AuthenticatedClient,
    method: reqwest::Method,
    url: &str,
    audience: &str,
    jwt: &str,
    body: &B,
) -> Result<T, UserCallError> {
    let request = service_request(client, method, url, audience, Some(jwt)).await?;
    decode(request.json(body).send().await?).await
}

async fn decode<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, UserCallError> {
    match response.status().as_u16() {
        200..=299 => Ok(response.json::<T>().await?),
        404 => Err(UserCallError::NotFound),
        401 | 403 => Err(UserCallError::Unauthorized),
        status => Err(UserCallError::Status(status)),
    }
}

/// Sends a GET as the user who owns `jwt` and decodes a JSON body.
async fn get_json_as<T: serde::de::DeserializeOwned>(
    client: &AuthenticatedClient,
    url: &str,
    audience: &str,
    jwt: &str,
) -> Result<T, UserCallError> {
    let request = service_request(client, reqwest::Method::GET, url, audience, Some(jwt)).await?;
    decode(request.send().await?).await
}

impl TopcoatApiClient {
    /// Booked date ranges for a listing within `[from, to)`. Public data
    /// (dates only), so no user token is sent.
    pub async fn get_unavailable_ranges(
        &self,
        listing_id: Uuid,
        from: chrono::NaiveDate,
        to: chrono::NaiveDate,
    ) -> Result<Vec<common::availability::UnavailableRange>, UserCallError> {
        let url = format!(
            "{}/api/v1/bookings/listing/{listing_id}/unavailable-ranges?from={from}&to={to}",
            self.booking_api_url
        );
        let request = service_request(
            &self.client,
            reqwest::Method::GET,
            &url,
            &booking_api_audience(),
            None,
        )
        .await?;
        decode::<common::availability::UnavailableRangesResponse>(request.send().await?)
            .await
            .map(|body| body.ranges)
    }
}

/// Percent-encodes everything except RFC 3986 unreserved characters.
fn encode_query_value(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::encode_query_value;

    #[test]
    fn encodes_reserved_characters() {
        assert_eq!(encode_query_value("a.b+c@x.com"), "a.b%2Bc%40x.com");
        assert_eq!(encode_query_value("x&per_page=1000"), "x%26per_page%3D1000");
        assert_eq!(encode_query_value("José"), "Jos%C3%A9");
    }
}

/// Spec 102 (plan T8): the listing lookup honours the client's configured
/// `listing_api_url`, so pages that use it can be tested against a mock.
#[cfg(test)]
mod get_listing_by_id_at_tests {
    use super::TopcoatApiClient;
    use common::http_client::{AuthenticatedClient, TokenProvider};
    use std::sync::Arc;
    use wiremock::matchers::{method, path, path_regex, query_param, query_param_is_missing};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    struct FixedIdToken;

    #[async_trait::async_trait]
    impl TokenProvider for FixedIdToken {
        async fn get_token(&self, _audience: &str) -> anyhow::Result<String> {
            Ok("service-id-token".to_string())
        }
    }

    fn client_for(server: &MockServer) -> TopcoatApiClient {
        TopcoatApiClient::new(
            AuthenticatedClient::with_token_provider(Arc::new(FixedIdToken)),
            server.uri(),
            server.uri(),
            server.uri(),
        )
    }

    fn details_json() -> serde_json::Value {
        serde_json::json!({
            "listing": {
                "id": "0190a0a0-0000-7000-8000-000000000001",
                "user_id": "0190a0a0-0000-7000-8000-000000000002",
                "name": "Villa Azure",
                "listing_structure": "Villa",
                "country": "Jamaica",
                "is_active": true,
                "added_at": "2026-01-01T00:00:00Z",
                "max_guests": 6, "bedrooms": 3, "beds": 3,
                "full_bathrooms": 2, "half_bathrooms": 0,
                "base_currency": "USD", "slug": "villa-azure",
                "minimum_stay": 2, "days_between_bookings": 0
            },
            "images": []
        })
    }

    #[tokio::test]
    async fn get_listing_by_id_at_uses_the_configured_listing_api() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/listings/villa-azure"))
            .and(query_param("currency", "EUR"))
            .respond_with(ResponseTemplate::new(200).set_body_json(details_json()))
            .expect(1)
            .mount(&server)
            .await;
        let details = client_for(&server)
            .get_listing_by_id("villa-azure", Some("EUR"))
            .await;
        assert_eq!(
            details.map(|d| d.listing.slug).ok().as_deref(),
            Some("villa-azure")
        );
    }

    #[tokio::test]
    async fn early_bird_offers_parse_and_default_to_none() -> Result<(), Box<dyn std::error::Error>>
    {
        let server = MockServer::start().await;
        let mut with_offers = details_json();
        with_offers["early_bird_offers"] = serde_json::json!([
            { "kind": "lead_time", "lead_days": 60, "percent": "10" }
        ]);
        Mock::given(method("GET"))
            .and(path("/api/v1/listings/villa-azure"))
            .respond_with(ResponseTemplate::new(200).set_body_json(with_offers))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/listings/villa-old"))
            .respond_with(ResponseTemplate::new(200).set_body_json(details_json()))
            .expect(1)
            .mount(&server)
            .await;
        let client = client_for(&server);

        let details = client.get_listing_by_id("villa-azure", None).await?;
        assert_eq!(
            details.early_bird_offers,
            vec![common::early_bird::EarlyBirdOffer {
                kind: common::early_bird::EarlyBirdKind::LeadTime { lead_days: 60 },
                percent: rust_decimal::Decimal::TEN,
            }]
        );
        // A listing service from before #146 sends no offers.
        let old = client.get_listing_by_id("villa-old", None).await?;
        assert!(old.early_bird_offers.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn get_listing_by_id_at_encodes_the_slug() {
        let server = MockServer::start().await;
        // A crafted path value must not smuggle query parameters upstream.
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v1/listings/x%3F"))
            .and(query_param_is_missing("currency"))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;
        let result = client_for(&server)
            .get_listing_by_id("x?currency=EUR", None)
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn password_reset_client_methods_handle_success_401_and_400()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = MockServer::start().await;
        let client = client_for(&server);

        Mock::given(method("POST"))
            .and(path("/api/v1/users/password-reset/request"))
            .respond_with(
                ResponseTemplate::new(202)
                    .set_body_json(serde_json::json!({ "status": "accepted" })),
            )
            .expect(1)
            .mount(&server)
            .await;

        client
            .request_password_reset(&common::turnover::PasswordResetRequest {
                email: "crew@ourplaces.example".into(),
                portal: None,
            })
            .await?;

        Mock::given(method("POST"))
            .and(path("/api/v1/users/password-reset/confirm"))
            .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
                "code": "UNAUTHORIZED",
                "message": "Invalid or expired token"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let err = client
            .confirm_password_reset(&common::turnover::PasswordTokenRedeemRequest {
                token: "expired".into(),
                new_password: "new-password-123".into(),
            })
            .await;
        assert!(matches!(err, Err(super::UserCallError::Unauthorized)));

        Ok(())
    }
}

#[cfg(test)]
mod addon_client_tests {
    //! Unit tests for typed add-on service client methods across `listing_api`
    //! and `booking_api` (wiremock, zero live servers).

    use super::{TopcoatApiClient, UserCallError};
    use chrono::{DateTime, NaiveDate, Utc};
    use common::addon::{
        AddonDateMode, AddonPricingUnit, CreateAddonCatalogueRequest, CreateListingAddonRequest,
        SelectedAddonInput, UpdateAddonCatalogueRequest, UpdateListingAddonRequest,
    };
    use common::booking_request::{AddonQuoteInput, CreateBookingRequestBody, QuoteRequestBody};
    use common::http_client::{AuthenticatedClient, TokenProvider};
    use common::models::{
        CreateReservationChangeRequest, NewBookingRequest, QuoteReservationChangeRequest,
        ReservationChangeAddonDelta, ReservationChangeAddonQuoteInput,
        ReservationChangeQuoteRequest, ReservationChangeStatus, StayQuoteRequest,
    };
    use rust_decimal_macros::dec;
    use std::sync::Arc;
    use uuid::Uuid;
    use wiremock::matchers::{
        body_json, header, method, path, query_param, query_param_is_missing,
    };
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const JWT: &str = "user-jwt-token";
    const ID_TOKEN: &str = "service-id-token";

    struct FixedIdToken;

    #[async_trait::async_trait]
    impl TokenProvider for FixedIdToken {
        async fn get_token(&self, _audience: &str) -> anyhow::Result<String> {
            Ok(ID_TOKEN.to_string())
        }
    }

    fn client_for(server: &MockServer) -> TopcoatApiClient {
        TopcoatApiClient::new(
            AuthenticatedClient::with_token_provider(Arc::new(FixedIdToken)),
            server.uri(),
            server.uri(),
            server.uri(),
        )
    }

    fn sample_date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap_or(NaiveDate::MIN)
    }

    fn sample_timestamp() -> DateTime<Utc> {
        DateTime::from_timestamp(1_767_225_600, 0).unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
    }

    fn sample_catalogue_json(id: Uuid, is_active: bool) -> serde_json::Value {
        let ts = sample_timestamp();
        serde_json::json!({
            "id": id,
            "slug": "airport_transfer",
            "name": "Airport Transfer",
            "description": "Private van from MBJ",
            "default_pricing_unit": "per_trip",
            "default_is_taxable": true,
            "is_active": is_active,
            "sort_order": 1,
            "created_at": ts,
            "updated_at": ts
        })
    }

    fn sample_listing_addon_json(id: Uuid, listing_id: Uuid) -> serde_json::Value {
        let ts = sample_timestamp();
        serde_json::json!({
            "id": id,
            "listing_id": listing_id,
            "catalogue_id": null,
            "name": "Private Chef",
            "description": "3-course Jamaican dinner",
            "pricing_unit": "per_person_per_night",
            "unit_price": "75.00",
            "is_taxable": true,
            "min_quantity": 1,
            "max_quantity": 4,
            "date_mode": "optional",
            "note_prompt": "Dietary preferences",
            "is_active": true,
            "sort_order": 2,
            "created_at": ts,
            "updated_at": ts
        })
    }

    fn sample_booking_json(
        booking_id: Uuid,
        listing_id: Uuid,
        guest_id: Uuid,
        status: &str,
    ) -> serde_json::Value {
        let ts = sample_timestamp();
        serde_json::json!({
            "id": booking_id,
            "confirmation_code": "OP-ADDON1",
            "guest_id": guest_id,
            "listing_id": listing_id,
            "status": status,
            "date_from": "2027-03-10",
            "date_to": "2027-03-13",
            "currency": "USD",
            "daily_rate": "200.00",
            "number_of_persons": 2,
            "total_days": 3,
            "sub_total_price": "600.00",
            "discount_value": null,
            "tax_value": "105.00",
            "total_price": "835.00",
            "cancellation_policy": "flexible",
            "metadata": {
                "num_adults": 2,
                "num_children": 0,
                "num_infants": 0,
                "num_pets": 0,
                "message_to_host": null,
                "estimated_arrival_time": null,
                "is_business_trip": false
            },
            "addons_subtotal": "100.00",
            "taxable_addons_subtotal": "100.00",
            "addons": [{
                "id": Uuid::now_v7(),
                "booking_id": booking_id,
                "listing_addon_id": Uuid::now_v7(),
                "catalogue_id": null,
                "name": "Airport Transfer",
                "pricing_unit": "per_trip",
                "unit_price_listing": "100.00",
                "unit_price_payment": "100.00",
                "quantity": 1,
                "nights": 3,
                "guests": 2,
                "service_date": "2027-03-10",
                "guest_note": "Flight AA123",
                "is_taxable": true,
                "line_subtotal": "100.00",
                "line_tax": "15.00",
                "created_at": ts
            }],
            "created_at": ts,
            "updated_at": ts
        })
    }

    fn sample_change_snapshot_json(addon_id: Uuid) -> serde_json::Value {
        serde_json::json!({
            "daily_rate": "200.00",
            "total_days": 3,
            "extra_guests": 0,
            "extra_guest_fee_per_night": "0.00",
            "extra_guest_fee_total": "0.00",
            "sub_total_price": "600.00",
            "discount_value": null,
            "discounted_subtotal": "600.00",
            "cleaning_fee": "0.00",
            "promo_stay_discount": "0.00",
            "promo_cleaning_discount": "0.00",
            "cleaning_net": "0.00",
            "promo_retained": false,
            "promo_lost_reason": null,
            "addons_subtotal": "150.00",
            "taxable_addons_subtotal": "150.00",
            "addons": [{
                "listing_addon_id": addon_id,
                "catalogue_id": null,
                "name": "Private Chef",
                "pricing_unit": "quote_on_request",
                "unit_price_listing": "150.00",
                "unit_price_payment": "150.00",
                "quantity": 1,
                "nights": 3,
                "guests": 2,
                "service_date": "2027-03-11",
                "guest_note": null,
                "is_taxable": true,
                "line_subtotal": "150.00",
                "line_tax": "22.50"
            }],
            "damage_deposit": "0.00",
            "platform_fee": "30.00",
            "tax_rate": "0.15",
            "tax_value": "112.50",
            "fee_breakdown": [],
            "total_price": "892.50",
            "host_gross_amount": "750.00",
            "host_platform_fee_amount": "75.00",
            "host_net_payout_amount": "675.00"
        })
    }

    fn sample_change_request_json(
        id: Uuid,
        booking_id: Uuid,
        listing_id: Uuid,
        addon_id: Uuid,
        status: &str,
    ) -> serde_json::Value {
        let ts = sample_timestamp();
        serde_json::json!({
            "id": id,
            "booking_id": booking_id,
            "listing_id": listing_id,
            "initiated_by_id": Uuid::now_v7(),
            "initiated_by_role": "guest",
            "status": status,
            "previous_date_from": "2027-03-10",
            "previous_date_to": "2027-03-13",
            "proposed_date_from": "2027-03-10",
            "proposed_date_to": "2027-03-13",
            "previous_number_of_persons": 2,
            "proposed_number_of_persons": 2,
            "proposed_num_adults": 2,
            "proposed_num_children": 0,
            "proposed_num_infants": 0,
            "proposed_num_pets": 0,
            "currency": "USD",
            "previous_total_price": "720.00",
            "proposed_total_price": "892.50",
            "balance_due": "172.50",
            "previous_net_payout": "540.00",
            "proposed_net_payout": "675.00",
            "host_payout_delta": "135.00",
            "pricing_snapshot": sample_change_snapshot_json(addon_id),
            "addons_delta": [{
                "action": "add",
                "listing_addon_id": addon_id,
                "quantity": 1,
                "service_date": "2027-03-11",
                "guest_note": null,
                "expected_unit_price": null,
                "expected_is_taxable": null,
                "quoted_unit_price": "150.00",
                "declined": false
            }],
            "requires_host_quote": true,
            "quote_expires_at": ts,
            "settlement_status": "not_required",
            "gateway_reference": null,
            "reason": "Add chef dinner",
            "responder_id": null,
            "response_note": null,
            "responded_at": null,
            "expires_at_date": "2027-03-09",
            "created_at": ts,
            "updated_at": ts
        })
    }

    #[tokio::test]
    async fn addon_catalogue_crud_and_errors() -> Result<(), Box<dyn std::error::Error>> {
        let server = MockServer::start().await;
        let client = client_for(&server);
        let cat_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path("/api/v1/addon-catalogue"))
            .and(query_param_is_missing("include_inactive"))
            .and(header(
                "x-forwarded-authorization",
                format!("Bearer {JWT}").as_str(),
            ))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(vec![sample_catalogue_json(cat_id, true)]),
            )
            .expect(1)
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/api/v1/addon-catalogue"))
            .and(query_param("include_inactive", "true"))
            .respond_with(ResponseTemplate::new(200).set_body_json(vec![
                sample_catalogue_json(cat_id, true),
                sample_catalogue_json(Uuid::now_v7(), false),
            ]))
            .expect(1)
            .mount(&server)
            .await;

        let active = client.list_addon_catalogue(JWT, false).await?;
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].slug, "airport_transfer");

        let all = client.list_addon_catalogue(JWT, true).await?;
        assert_eq!(all.len(), 2);
        assert!(!all[1].is_active);

        let create_req = CreateAddonCatalogueRequest {
            slug: "airport_transfer".to_string(),
            name: "Airport Transfer".to_string(),
            description: "Private van from MBJ".to_string(),
            default_pricing_unit: AddonPricingUnit::PerTrip,
            default_is_taxable: true,
            sort_order: 1,
        };
        Mock::given(method("POST"))
            .and(path("/api/v1/admin/addon-catalogue"))
            .and(body_json(&create_req))
            .respond_with(
                ResponseTemplate::new(201).set_body_json(sample_catalogue_json(cat_id, true)),
            )
            .expect(1)
            .mount(&server)
            .await;

        let created = client.create_addon_catalogue(JWT, &create_req).await?;
        assert_eq!(created.id, cat_id);

        let update_req = UpdateAddonCatalogueRequest {
            is_active: Some(false),
            ..Default::default()
        };
        Mock::given(method("PATCH"))
            .and(path(format!("/api/v1/admin/addon-catalogue/{cat_id}")))
            .and(body_json(&update_req))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(sample_catalogue_json(cat_id, false)),
            )
            .expect(1)
            .mount(&server)
            .await;

        let updated = client
            .update_addon_catalogue(JWT, cat_id, &update_req)
            .await?;
        assert!(!updated.is_active);

        let forbidden_id = Uuid::now_v7();
        Mock::given(method("PATCH"))
            .and(path(format!(
                "/api/v1/admin/addon-catalogue/{forbidden_id}"
            )))
            .respond_with(ResponseTemplate::new(403))
            .expect(1)
            .mount(&server)
            .await;
        let err = client
            .update_addon_catalogue(JWT, forbidden_id, &update_req)
            .await;
        assert!(matches!(err, Err(UserCallError::Unauthorized)));

        Ok(())
    }

    #[tokio::test]
    async fn listing_addons_public_manager_and_errors() -> Result<(), Box<dyn std::error::Error>> {
        let server = MockServer::start().await;
        let client = client_for(&server);
        let listing_id = Uuid::now_v7();
        let addon_id = Uuid::now_v7();

        Mock::given(method("GET"))
            .and(path(format!("/api/v1/listings/{listing_id}/addons")))
            .and(query_param_is_missing("include_inactive"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(vec![sample_listing_addon_json(addon_id, listing_id)]),
            )
            .expect(1)
            .mount(&server)
            .await;

        let public_addons = client.list_listing_addons(listing_id, None, false).await?;
        assert_eq!(public_addons.len(), 1);
        assert_eq!(public_addons[0].unit_price, Some(dec!(75.00)));

        let create_req = CreateListingAddonRequest {
            catalogue_id: None,
            name: "Private Chef".to_string(),
            description: "3-course Jamaican dinner".to_string(),
            pricing_unit: AddonPricingUnit::PerPersonPerNight,
            unit_price: Some(dec!(75.00)),
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 4,
            date_mode: AddonDateMode::Optional,
            note_prompt: Some("Dietary preferences".to_string()),
            sort_order: 2,
        };
        Mock::given(method("POST"))
            .and(path(format!("/api/v1/listings/{listing_id}/addons")))
            .and(body_json(&create_req))
            .respond_with(
                ResponseTemplate::new(201)
                    .set_body_json(sample_listing_addon_json(addon_id, listing_id)),
            )
            .expect(1)
            .mount(&server)
            .await;
        let created = client
            .create_listing_addon(JWT, listing_id, &create_req)
            .await?;
        assert_eq!(created.id, addon_id);

        let update_req = UpdateListingAddonRequest {
            unit_price: Some(dec!(85.00)),
            ..Default::default()
        };
        Mock::given(method("PATCH"))
            .and(path(format!(
                "/api/v1/listings/{listing_id}/addons/{addon_id}"
            )))
            .and(body_json(&update_req))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;
        let missing = client
            .update_listing_addon(JWT, listing_id, addon_id, &update_req)
            .await;
        assert!(matches!(missing, Err(UserCallError::NotFound)));

        Ok(())
    }

    #[tokio::test]
    async fn early_bird_rules_round_trip() -> Result<(), Box<dyn std::error::Error>> {
        use common::early_bird::{
            EarlyBirdKind, EarlyBirdRuleInput, EarlyBirdRuleStatus, UpdateEarlyBirdRuleRequest,
        };
        let server = MockServer::start().await;
        let client = client_for(&server);
        let listing_id = Uuid::now_v7();
        let rule_id = Uuid::now_v7();
        let base = format!("/api/v1/listings/{listing_id}/early-bird-rules");
        let one = format!("{base}/{rule_id}");
        let ts = sample_timestamp();
        let rule = |status: &str, active: bool| {
            serde_json::json!({
                "id": rule_id, "kind": "booking_deadline", "book_by": "2027-01-31",
                "window_start": "2027-06-01", "window_end": "2027-06-30", "percent": "12.5",
                "is_active": active, "status": status, "created_at": ts, "updated_at": ts
            })
        };

        Mock::given(method("GET"))
            .and(path(base.clone()))
            .and(header(
                "authorization",
                format!("Bearer {ID_TOKEN}").as_str(),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(vec![rule("expired", false)]))
            .expect(1)
            .mount(&server)
            .await;
        let listed = client.list_early_bird_rules(JWT, listing_id).await?;
        assert_eq!(listed[0].status, EarlyBirdRuleStatus::Expired);
        assert_eq!(listed[0].percent, dec!(12.5));
        assert_eq!(
            listed[0].kind,
            EarlyBirdKind::BookingDeadline {
                book_by: sample_date(2027, 1, 31),
                window_start: sample_date(2027, 6, 1),
                window_end: sample_date(2027, 6, 30),
            }
        );

        let create = EarlyBirdRuleInput {
            kind: EarlyBirdKind::LeadTime { lead_days: 60 },
            percent: dec!(10),
        };
        Mock::given(method("POST"))
            .and(path(base.clone()))
            .and(body_json(
                serde_json::json!({ "kind": "lead_time", "lead_days": 60, "percent": "10" }),
            ))
            .respond_with(ResponseTemplate::new(201).set_body_json(rule("active", true)))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            client
                .create_early_bird_rule(JWT, listing_id, &create)
                .await?
                .id,
            rule_id
        );

        Mock::given(method("PATCH"))
            .and(path(one.clone()))
            .and(body_json(
                serde_json::json!({ "terms": null, "is_active": false }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(rule("paused", false)))
            .expect(1)
            .mount(&server)
            .await;
        let paused = client
            .toggle_early_bird_rule(JWT, listing_id, rule_id, false)
            .await?;
        assert_eq!(paused.status, EarlyBirdRuleStatus::Paused);

        let edit = UpdateEarlyBirdRuleRequest {
            terms: Some(create.clone()),
            is_active: None,
        };
        Mock::given(method("PATCH"))
            .and(path(one.clone()))
            .and(body_json(serde_json::json!({
                "terms": { "kind": "lead_time", "lead_days": 60, "percent": "10" },
                "is_active": null
            })))
            .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
                "code": "EARLY_BIRD_KIND_IMMUTABLE",
                "message": "A rule's type can't be changed."
            })))
            .expect(1)
            .mount(&server)
            .await;
        let refused = client
            .update_early_bird_rule(JWT, listing_id, rule_id, &edit)
            .await;
        assert!(
            matches!(&refused, Err(UserCallError::Api(r)) if r.code == "EARLY_BIRD_KIND_IMMUTABLE"),
            "{refused:?}"
        );

        Mock::given(method("DELETE"))
            .and(path(one))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        client
            .delete_early_bird_rule(JWT, listing_id, rule_id)
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn quote_hold_and_request_to_book_with_addons() -> Result<(), Box<dyn std::error::Error>>
    {
        let server = MockServer::start().await;
        let client = client_for(&server);
        let listing_id = Uuid::now_v7();
        let guest_id = Uuid::now_v7();
        let addon_id = Uuid::now_v7();
        let booking_id = Uuid::now_v7();
        let req_id = Uuid::now_v7();

        let quote_req = StayQuoteRequest {
            listing_id,
            check_in: sample_date(2027, 3, 10),
            check_out: sample_date(2027, 3, 13),
            guests: 2,
            currency: Some("USD".to_string()),
            promo_code: None,
            addons: vec![SelectedAddonInput {
                listing_addon_id: addon_id,
                quantity: 1,
                service_date: Some(sample_date(2027, 3, 10)),
                guest_note: Some("Flight AA123".to_string()),
                expected_unit_price: Some(dec!(100.00)),
                expected_is_taxable: Some(true),
            }],
        };

        Mock::given(method("POST"))
            .and(path("/api/v1/bookings/quote"))
            .and(body_json(&quote_req))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "nights": 3,
                "currency": "USD",
                "effective_nightly_rate": "200.00",
                "subtotal": "600.00",
                "stay_discount": "0.00",
                "promo": null,
                "promo_refusal": null,
                "cleaning_fee": "0.00",
                "addons_subtotal": "100.00",
                "addons": [{
                    "listing_addon_id": addon_id,
                    "catalogue_id": null,
                    "name": "Airport Transfer",
                    "pricing_unit": "per_trip",
                    "unit_price_listing": "100.00",
                    "unit_price_payment": "100.00",
                    "quantity": 1,
                    "nights": 3,
                    "guests": 2,
                    "service_date": "2027-03-10",
                    "guest_note": "Flight AA123",
                    "is_taxable": true,
                    "line_subtotal": "100.00",
                    "line_tax": "15.00"
                }],
                "tax_amount": "105.00",
                "platform_fee": "30.00",
                "damage_deposit": "0.00",
                "total_amount": "835.00"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let quote = client.signed_in_quote(JWT, &quote_req).await?;
        assert_eq!(quote.addons_subtotal, dec!(100.00));
        assert_eq!(quote.addons.len(), 1);
        assert_eq!(quote.addons[0].line_tax, dec!(15.00));

        let hold_req = NewBookingRequest {
            guest_id,
            listing_id,
            check_in: sample_date(2027, 3, 10),
            check_out: sample_date(2027, 3, 13),
            num_adults: 2,
            num_children: 0,
            num_infants: 0,
            num_pets: 0,
            message_to_host: None,
            estimated_arrival_time: None,
            is_business_trip: false,
            business_company_name: None,
            business_tax_id: None,
            currency: "USD".to_string(),
            agreed_cancellation_policy: "flexible".to_string(),
            promo_code: None,
            addons: quote_req.addons.clone(),
        };

        Mock::given(method("POST"))
            .and(path("/api/v1/bookings"))
            .respond_with(ResponseTemplate::new(409).set_body_json(serde_json::json!({
                "code": "ADDON_CHANGED",
                "message": "Add-on price or taxability changed; please refresh your quote."
            })))
            .expect(1)
            .mount(&server)
            .await;

        let drift = client.create_booking_as(JWT, &hold_req).await;
        assert!(matches!(
            &drift,
            Err(UserCallError::Api(r)) if r.status == 409 && r.code == "ADDON_CHANGED"
        ));

        let server_ok = MockServer::start().await;
        let client_ok = client_for(&server_ok);
        Mock::given(method("POST"))
            .and(path("/api/v1/bookings"))
            .and(body_json(&hold_req))
            .respond_with(
                ResponseTemplate::new(201).set_body_json(sample_booking_json(
                    booking_id, listing_id, guest_id, "pending",
                )),
            )
            .expect(1)
            .mount(&server_ok)
            .await;
        let booking = client_ok.create_booking_as(JWT, &hold_req).await?;
        assert_eq!(booking.addons_subtotal, dec!(100.00));
        assert_eq!(booking.addons.len(), 1);

        let rtb_req = CreateBookingRequestBody {
            listing_id,
            check_in: sample_date(2027, 3, 10),
            check_out: sample_date(2027, 3, 13),
            num_adults: 2,
            num_children: 0,
            num_infants: 0,
            num_pets: 0,
            message: None,
            estimated_arrival_time: None,
            is_business_trip: false,
            business_company_name: None,
            business_tax_id: None,
            currency: "USD".to_string(),
            agreed_cancellation_policy: "flexible".to_string(),
            promo_code: None,
            enquiry_id: None,
            addons: vec![SelectedAddonInput {
                listing_addon_id: addon_id,
                quantity: 1,
                service_date: None,
                guest_note: None,
                expected_unit_price: None,
                expected_is_taxable: None,
            }],
        };

        let ts = sample_timestamp();
        let rtb_resp = serde_json::json!({
            "id": req_id,
            "conversation_id": Uuid::now_v7(),
            "listing_id": listing_id,
            "guest_id": guest_id,
            "enquiry_id": null,
            "origin": "guest_request",
            "status": "quoted",
            "check_in": "2027-03-10",
            "check_out": "2027-03-13",
            "guests": 2,
            "requested_price": {
                "currency": "USD",
                "nights": 3,
                "nightly_rate": "200.00",
                "subtotal": "600.00",
                "stay_discount": "0.00",
                "promo_discount": "0.00",
                "cleaning_fee": "0.00",
                "addons_subtotal": "0.00",
                "addons": [],
                "tax": "90.00",
                "platform_fee": "30.00",
                "damage_deposit": "0.00",
                "total": "720.00"
            },
            "promo_applied": false,
            "quote": null,
            "expires_at": ts,
            "first_response_at": null,
            "decline_reason": null,
            "decline_note": null,
            "booking_id": null,
            "requested_addons": [{
                "listing_addon_id": addon_id,
                "catalogue_id": null,
                "name": "Private Chef",
                "pricing_unit": "quote_on_request",
                "unit_price_listing": null,
                "is_taxable": true,
                "quantity": 1,
                "service_date": null,
                "guest_note": null,
                "declined": false
            }],
            "created_at": ts
        });

        Mock::given(method("POST"))
            .and(path("/api/v1/booking-requests"))
            .and(body_json(&rtb_req))
            .respond_with(ResponseTemplate::new(201).set_body_json(rtb_resp.clone()))
            .expect(1)
            .mount(&server_ok)
            .await;

        let created_rtb = client_ok.create_booking_request(JWT, &rtb_req).await?;
        assert_eq!(created_rtb.requested_addons.len(), 1);

        let host_quote = QuoteRequestBody {
            stay_price: dec!(600.00),
            terms: "Chef included".to_string(),
            cancellation_policy: None,
            addon_quotes: vec![AddonQuoteInput {
                listing_addon_id: addon_id,
                unit_price: Some(dec!(180.00)),
                declined: false,
            }],
        };

        Mock::given(method("POST"))
            .and(path(format!("/api/v1/booking-requests/{req_id}/quote")))
            .and(body_json(&host_quote))
            .respond_with(ResponseTemplate::new(200).set_body_json(rtb_resp))
            .expect(1)
            .mount(&server_ok)
            .await;

        let quoted = client_ok
            .quote_booking_request(JWT, req_id, &host_quote)
            .await?;
        assert_eq!(quoted.id, req_id);

        Ok(())
    }

    #[tokio::test]
    async fn reservation_change_and_cancellation_addon_flows()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = MockServer::start().await;
        let client = client_for(&server);
        let booking_id = Uuid::now_v7();
        let listing_id = Uuid::now_v7();
        let guest_id = Uuid::now_v7();
        let addon_id = Uuid::now_v7();
        let change_id = Uuid::now_v7();

        let delta = vec![ReservationChangeAddonDelta::Add {
            listing_addon_id: addon_id,
            quantity: 1,
            service_date: Some(sample_date(2027, 3, 11)),
            guest_note: None,
            expected_unit_price: None,
            expected_is_taxable: None,
            quoted_unit_price: None,
            declined: false,
        }];

        let change_quote_req = ReservationChangeQuoteRequest {
            addons_delta: delta.clone(),
            ..Default::default()
        };
        Mock::given(method("POST"))
            .and(path(format!("/api/v1/bookings/{booking_id}/change-quote")))
            .and(body_json(&change_quote_req))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "booking_id": booking_id,
                "previous_date_from": "2027-03-10",
                "previous_date_to": "2027-03-13",
                "proposed_date_from": "2027-03-10",
                "proposed_date_to": "2027-03-13",
                "previous_number_of_persons": 2,
                "proposed_number_of_persons": 2,
                "proposed_num_adults": 2,
                "proposed_num_children": 0,
                "proposed_num_infants": 0,
                "proposed_num_pets": 0,
                "currency": "USD",
                "previous_total_price": "720.00",
                "proposed_total_price": "892.50",
                "balance_due": "172.50",
                "previous_net_payout": "540.00",
                "proposed_net_payout": "675.00",
                "host_payout_delta": "135.00",
                "pricing_snapshot": sample_change_snapshot_json(addon_id),
                "promo_outcome": { "status": "none" },
                "addons_delta": delta,
                "requires_host_quote": true,
                "expires_at_date": "2027-03-09"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let change_quote = client
            .quote_reservation_change_as(JWT, booking_id, &change_quote_req)
            .await?;
        assert!(change_quote.requires_host_quote);
        assert_eq!(change_quote.pricing_snapshot.addons_subtotal, dec!(150.00));

        let create_change_req = CreateReservationChangeRequest {
            reason: Some("Add chef dinner".to_string()),
            addons_delta: delta,
            ..Default::default()
        };
        Mock::given(method("POST"))
            .and(path(format!(
                "/api/v1/bookings/{booking_id}/change-requests"
            )))
            .and(body_json(&create_change_req))
            .respond_with(
                ResponseTemplate::new(201).set_body_json(sample_change_request_json(
                    change_id,
                    booking_id,
                    listing_id,
                    addon_id,
                    "pending_host_quote",
                )),
            )
            .expect(1)
            .mount(&server)
            .await;

        let created_change = client
            .create_reservation_change_request_as(JWT, booking_id, &create_change_req)
            .await?;
        assert_eq!(
            created_change.status,
            ReservationChangeStatus::PendingHostQuote
        );

        let host_change_quote = QuoteReservationChangeRequest {
            addon_quotes: vec![ReservationChangeAddonQuoteInput {
                listing_addon_id: addon_id,
                unit_price: Some(dec!(150.00)),
                declined: false,
            }],
            response_note: Some("Confirmed".to_string()),
        };
        Mock::given(method("POST"))
            .and(path(format!(
                "/api/v1/bookings/{booking_id}/change-requests/{change_id}/quote"
            )))
            .and(body_json(&host_change_quote))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(sample_change_request_json(
                    change_id,
                    booking_id,
                    listing_id,
                    addon_id,
                    "quoted_pending_guest",
                )),
            )
            .expect(1)
            .mount(&server)
            .await;

        let quoted_change = client
            .quote_change_request(JWT, booking_id, change_id, &host_change_quote)
            .await?;
        assert_eq!(
            quoted_change.status,
            ReservationChangeStatus::QuotedPendingGuest
        );

        Mock::given(method("POST"))
            .and(path(format!(
                "/api/v1/bookings/{booking_id}/change-requests/{change_id}/accept"
            )))
            .and(body_json(serde_json::json!({ "response_note": null })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(sample_change_request_json(
                    change_id, booking_id, listing_id, addon_id, "approved",
                )),
            )
            .expect(1)
            .mount(&server)
            .await;

        let accepted_change = client
            .accept_quoted_change_request(JWT, booking_id, change_id)
            .await?;
        assert_eq!(accepted_change.status, ReservationChangeStatus::Approved);

        Mock::given(method("GET"))
            .and(path(format!(
                "/api/v1/bookings/{booking_id}/cancellation-quote"
            )))
            .and(query_param("cancelled_by", "host"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "policy_pct": "1",
                "accommodation_refund": "600.00",
                "cleaning_refund": "0.00",
                "deposit_refund": "0.00",
                "addons_refund": "100.00",
                "tax_refund": "105.00",
                "platform_fee_refund": "30.00",
                "addon_refunds": [{
                    "listing_addon_id": addon_id,
                    "name": "Airport Transfer",
                    "line_subtotal": "100.00",
                    "line_tax": "15.00",
                    "refund_amount": "100.00",
                    "refund_tax": "15.00"
                }],
                "refund_total": "835.00",
                "retained_total": "0.00"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let cancel_quote = client
            .get_cancellation_quote_for(JWT, booking_id, Some("host"))
            .await?;
        assert_eq!(cancel_quote.addons_refund, dec!(100.00));
        assert_eq!(cancel_quote.addon_refunds.len(), 1);
        assert_eq!(cancel_quote.addon_refunds[0].refund_tax, dec!(15.00));

        Mock::given(method("PATCH"))
            .and(path(format!("/api/v1/bookings/{booking_id}")))
            .and(body_json(serde_json::json!({
                "status": "cancelled",
                "metadata": null,
                "door_access_code": null,
                "date_from": null,
                "date_to": null,
                "number_of_persons": null,
                "cancelled_by": "host"
            })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(sample_booking_json(
                    booking_id,
                    listing_id,
                    guest_id,
                    "cancelled",
                )),
            )
            .expect(1)
            .mount(&server)
            .await;

        let cancelled = client.cancel_booking(JWT, booking_id, Some("host")).await?;
        assert_eq!(cancelled.status, "cancelled");

        Ok(())
    }
}

#[cfg(test)]
mod message_template_client_tests {
    use super::{TopcoatApiClient, UserCallError};
    use common::http_client::{AuthenticatedClient, TokenProvider};
    use common::message_template::{
        CreateMessageTemplateRequest, MessageTemplateResponse, UpdateMessageTemplateRequest,
    };
    use std::sync::Arc;
    use uuid::Uuid;
    use wiremock::matchers::{method, path, query_param, query_param_is_missing};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    struct FixedIdToken;

    #[async_trait::async_trait]
    impl TokenProvider for FixedIdToken {
        async fn get_token(&self, _audience: &str) -> anyhow::Result<String> {
            Ok("service-id-token".to_string())
        }
    }

    fn client_for(server: &MockServer) -> TopcoatApiClient {
        TopcoatApiClient::new(
            AuthenticatedClient::with_token_provider(Arc::new(FixedIdToken)),
            server.uri(),
            server.uri(),
            server.uri(),
        )
    }

    fn sample_template(id: Uuid, owner_user_id: Uuid, title: &str) -> MessageTemplateResponse {
        MessageTemplateResponse {
            id,
            owner_user_id,
            title: title.to_string(),
            body: "Hi {{guest_name}}".to_string(),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[tokio::test]
    async fn message_template_client_crud_and_query_serialization()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = MockServer::start().await;
        let client = client_for(&server);
        let owner = Uuid::new_v4();
        let tpl_id = Uuid::new_v4();
        let listing_id = Uuid::new_v4();

        Mock::given(method("GET"))
            .and(path("/api/v1/message-templates"))
            .and(query_param_is_missing("listing_id"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(vec![sample_template(tpl_id, owner, "Welcome")]),
            )
            .expect(1)
            .mount(&server)
            .await;

        let list = client.list_message_templates_as("jwt-token", None).await?;
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "Welcome");

        Mock::given(method("GET"))
            .and(path("/api/v1/message-templates"))
            .and(query_param("listing_id", listing_id.to_string()))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(vec![sample_template(tpl_id, owner, "Scoped")]),
            )
            .expect(1)
            .mount(&server)
            .await;

        let scoped = client
            .list_message_templates_as("jwt-token", Some(listing_id))
            .await?;
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].title, "Scoped");

        Mock::given(method("POST"))
            .and(path("/api/v1/message-templates"))
            .respond_with(
                ResponseTemplate::new(201).set_body_json(sample_template(tpl_id, owner, "Created")),
            )
            .expect(1)
            .mount(&server)
            .await;

        let created = client
            .create_message_template_as(
                &CreateMessageTemplateRequest {
                    title: "Created".to_string(),
                    body: "Hi {{guest_name}}".to_string(),
                },
                "jwt-token",
            )
            .await?;
        assert_eq!(created.id, tpl_id);

        Mock::given(method("PUT"))
            .and(path(format!("/api/v1/message-templates/{tpl_id}")))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(sample_template(tpl_id, owner, "Updated")),
            )
            .expect(1)
            .mount(&server)
            .await;

        let updated = client
            .update_message_template_as(
                tpl_id,
                &UpdateMessageTemplateRequest {
                    title: "Updated".to_string(),
                    body: "Updated body".to_string(),
                },
                "jwt-token",
            )
            .await?;
        assert_eq!(updated.title, "Updated");

        Mock::given(method("DELETE"))
            .and(path(format!("/api/v1/message-templates/{tpl_id}")))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;

        client
            .delete_message_template_as(tpl_id, "jwt-token")
            .await?;

        Ok(())
    }

    #[tokio::test]
    async fn message_template_client_maps_400_401_403_404() -> Result<(), Box<dyn std::error::Error>>
    {
        let server = MockServer::start().await;
        let client = client_for(&server);
        let tpl_id = Uuid::new_v4();

        Mock::given(method("POST"))
            .and(path("/api/v1/message-templates"))
            .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
                "code": "VALIDATION_ERROR",
                "message": "Template title cannot be empty"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let bad = client
            .create_message_template_as(
                &CreateMessageTemplateRequest {
                    title: " ".to_string(),
                    body: "Body".to_string(),
                },
                "jwt-token",
            )
            .await;
        assert!(matches!(
            bad,
            Err(UserCallError::Api(ref r)) if r.status == 400 && r.code == "VALIDATION_ERROR"
        ));

        Mock::given(method("GET"))
            .and(path("/api/v1/message-templates"))
            .respond_with(ResponseTemplate::new(401))
            .expect(1)
            .mount(&server)
            .await;
        assert!(matches!(
            client.list_message_templates_as("bad-jwt", None).await,
            Err(UserCallError::Unauthorized)
        ));

        Mock::given(method("PUT"))
            .and(path(format!("/api/v1/message-templates/{tpl_id}")))
            .respond_with(ResponseTemplate::new(403))
            .expect(1)
            .mount(&server)
            .await;
        assert!(matches!(
            client
                .update_message_template_as(
                    tpl_id,
                    &UpdateMessageTemplateRequest {
                        title: "T".to_string(),
                        body: "B".to_string()
                    },
                    "staff-jwt",
                )
                .await,
            Err(UserCallError::Unauthorized)
        ));

        Mock::given(method("DELETE"))
            .and(path(format!("/api/v1/message-templates/{tpl_id}")))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;
        assert!(matches!(
            client.delete_message_template_as(tpl_id, "jwt-token").await,
            Err(UserCallError::NotFound)
        ));

        Ok(())
    }

    #[tokio::test]
    async fn oauth_api_methods_preserve_structured_rejections_and_bounded_timeout()
    -> Result<(), Box<dyn std::error::Error>> {
        use common::oauth::{OAuthExchangeRequest, OAuthProvider, PortalTarget};

        let server = MockServer::start().await;
        let client = client_for(&server);

        // Structured codes preserved across 401 / 403 / 404 / 409 / 502 / 503
        for (status, code) in [
            (400u16, "BAD_REQUEST"),
            (401, common::oauth::OAUTH_CODE_INVALID_OR_EXPIRED),
            (403, common::oauth::OAUTH_ADMIN_ACCOUNT_REQUIRED),
            (404, common::oauth::OAUTH_IDENTITY_NOT_FOUND),
            (409, common::oauth::OAUTH_IDENTITY_ALREADY_LINKED),
            (502, common::oauth::OAUTH_TOKEN_EXCHANGE_FAILED),
            (503, common::oauth::OAUTH_NOT_CONFIGURED),
        ] {
            server.reset().await;
            Mock::given(method("POST"))
                .and(path("/api/v1/users/oauth/google/exchange"))
                .respond_with(
                    ResponseTemplate::new(status).set_body_json(serde_json::json!({
                        "code": code,
                        "message": format!("Error {code}")
                    })),
                )
                .mount(&server)
                .await;

            let err = client
                .oauth_google_exchange(&OAuthExchangeRequest {
                    code: "c".to_string(),
                    code_verifier: "v".to_string(),
                    nonce: "n".to_string(),
                    portal: PortalTarget::Guest,
                    preferred_locale: None,
                })
                .await;
            assert!(
                matches!(
                    err,
                    Err(UserCallError::Api(ref r)) if r.status == status && r.code == code
                ),
                "expected ApiRejection({status}, {code}), got {err:?}"
            );
        }

        // Non-JSON 502 HTML gateway error falls back cleanly to ApiRejection with HTTP_502
        server.reset().await;
        Mock::given(method("DELETE"))
            .and(path("/api/v1/users/me/identities/google"))
            .respond_with(ResponseTemplate::new(502).set_body_string("<html>Bad Gateway</html>"))
            .mount(&server)
            .await;
        let bad_gw = client
            .unlink_my_identity_as(OAuthProvider::Google, "jwt-1")
            .await;
        assert!(matches!(
            bad_gw,
            Err(UserCallError::Api(ref r)) if r.status == 502 && r.code == "HTTP_502"
        ));

        // Authenticated /me calls round-trip cleanly
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/users/me/identities"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "has_password": false,
                "identities": [{
                    "provider": "google",
                    "provider_email": "guest@gmail.com",
                    "linked_at": "2026-12-12T00:00:00Z"
                }]
            })))
            .mount(&server)
            .await;
        let ids = client.get_my_identities_as("jwt-1").await?;
        assert!(!ids.has_password);
        assert_eq!(ids.identities.len(), 1);

        Mock::given(method("POST"))
            .and(path("/api/v1/users/me/password-setup"))
            .respond_with(
                ResponseTemplate::new(202)
                    .set_body_json(serde_json::json!({ "status": "accepted" })),
            )
            .mount(&server)
            .await;
        client
            .request_my_password_setup_as(PortalTarget::Guest, "jwt-1")
            .await?;

        Ok(())
    }
}
