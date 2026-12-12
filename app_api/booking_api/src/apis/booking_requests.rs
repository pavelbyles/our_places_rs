//! Requests to book (#105): submission, reading, and (in later handlers) the
//! host's responses and the guest's checkout.
//!
//! Message text and promo codes never enter a log or span: handlers use
//! `skip_all` and log ids only.

use super::request_notifications::{RequestEvent, Subject, notify};
use super::stay_pricing::{
    EarlyBirdRequest, OnRefusal, PromoRequest, StayRequest, check_guest_count, load_listing,
    price_stay, stay_today,
};
use super::{
    caller, generate_confirmation_code, is_admin, is_confirmation_code_collision, not_found,
};
use actix_web::{HttpRequest, Responder, web};
use api_core::auth::Claims;
use api_core::error::ApiError;
use api_core::response::{Payload, respond};
use api_core::settings::Settings;
use chrono::Utc;
use common::booking_request::{
    BookingRequestList, BookingRequestResponse, CheckoutRequestBody, CreateBookingRequestBody,
    DeclineRequestBody, PriceBreakdown, QuoteRequestBody, QuoteSummary, RequestRefusal,
    StayPriceSnapshot, response_window,
};
use db_core::booking_request as db_request;
use db_core::error::DbError;
use db_core::models::{
    BookingMetadata, CancellationPolicy, DbBookingRequest, DbMessageSenderRole, DbRequestQuote,
};
use sqlx::PgPool;
use uuid::Uuid;
use validator::Validate;

/// Most requests a guest's list returns.
const GUEST_LIST_LIMIT: i64 = 50;

/// How the caller relates to a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PartyRole {
    /// The guest who made it.
    Guest,
    /// The listing's host.
    Host,
    /// An admin, acting for the host.
    Admin,
}

impl PartyRole {
    /// The history and message role for a host-side action, or a refusal if
    /// the caller is the guest.
    pub(super) fn host_side_actor(self, id: Uuid) -> Result<db_request::Actor, ApiError> {
        let role = match self {
            Self::Host => DbMessageSenderRole::Host,
            Self::Admin => DbMessageSenderRole::Admin,
            Self::Guest => return Err(refused(RequestRefusal::NotParty)),
        };
        Ok(db_request::Actor { id, role })
    }
}

fn refused(refusal: RequestRefusal) -> ApiError {
    ApiError::Database(DbError::RequestRefused(refusal))
}

/// Loads a request and checks the caller is its guest, the listing's host or
/// an admin. Anyone else gets 403 `NOT_REQUEST_PARTY`.
pub(super) async fn authorize_request_party(
    pool: &PgPool,
    claims: &Claims,
    request_id: Uuid,
) -> Result<(db_request::RequestDetail, PartyRole), ApiError> {
    let detail = db_request::get_request(pool, request_id)
        .await
        .map_err(|e| {
            tracing::error!(%request_id, error = ?e, "failed to load request");
            ApiError::Database(e)
        })?
        .ok_or_else(not_found)?;
    let user = caller(pool, claims).await?;
    let role = if claims.sub == detail.request.guest_id {
        PartyRole::Guest
    } else if claims.sub == detail.host_id {
        PartyRole::Host
    } else if is_admin(&user) {
        PartyRole::Admin
    } else {
        tracing::warn!(%request_id, user_id = %claims.sub, "request access denied: caller is not a party");
        return Err(refused(RequestRefusal::NotParty));
    };
    Ok((detail, role))
}

fn quote_summary(quote: &DbRequestQuote) -> QuoteSummary {
    QuoteSummary {
        id: quote.id,
        stay_price_base: quote.stay_price_base,
        terms: quote.terms.clone(),
        price: PriceBreakdown::from(&quote.price_snapshot.0),
        valid_until: quote.valid_until,
        created_at: quote.created_at,
    }
}

/// The API view of a stored request.
pub(super) fn request_response(
    request: &DbBookingRequest,
    quote: Option<&DbRequestQuote>,
) -> BookingRequestResponse {
    let snapshot: &StayPriceSnapshot = &request.price_snapshot.0;
    BookingRequestResponse {
        id: request.id,
        conversation_id: request.conversation_id,
        listing_id: request.listing_id,
        guest_id: request.guest_id,
        enquiry_id: request.enquiry_id,
        origin: request.origin,
        status: request.status,
        check_in: request.date_from,
        check_out: request.date_to,
        guests: request.number_of_persons,
        requested_price: PriceBreakdown::from(snapshot),
        promo_applied: snapshot.promo.is_some(),
        quote: quote.map(quote_summary),
        expires_at: request.expires_at,
        first_response_at: request.first_response_at,
        decline_reason: request.decline_reason,
        decline_note: request.decline_note.clone(),
        booking_id: request.booking_id,
        requested_addons: request.requested_addons.0.clone(),
        created_at: request.created_at,
    }
}

/// Rejects control characters other than line breaks and tabs in user text.
pub(super) fn check_user_text(text: &str) -> Result<(), ApiError> {
    if text
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\r' && c != '\t')
    {
        return Err(ApiError::Database(DbError::ValidationError(
            "Text contains invalid characters".to_string(),
        )));
    }
    Ok(())
}

#[tracing::instrument(skip_all, fields(listing_id, guest_id))]
#[utoipa::path(
    post,
    path = "/api/v1/booking-requests",
    tag = "booking-requests",
    request_body = CreateBookingRequestBody,
    responses(
        (status = 201, description = "Request submitted; its dates are held", body = BookingRequestResponse),
        (status = 400, description = "Invalid stay, guests or text"),
        (status = 403, description = "OWN_LISTING"),
        (status = 409, description = "BOOKING_MODE_NOT_ALLOWED, DATE_UNAVAILABLE, REQUEST_ALREADY_LIVE or LISTING_UNAVAILABLE"),
        (status = 422, description = "PROMO_*, FX_RATE_UNAVAILABLE or REQUEST_WINDOW_TOO_SHORT"),
        (status = 503, description = "Lock contention; retry")
    )
)]
/// Submits a request to book. The stay is priced now and the dates are held
/// until the host responds or the window ends.
pub(super) async fn create_booking_request(
    req: HttpRequest,
    claims: Claims,
    pool: web::Data<PgPool>,
    settings: web::Data<Settings>,
    body: web::Json<CreateBookingRequestBody>,
) -> Result<impl Responder, ApiError> {
    body.validate().map_err(ApiError::ValidationError)?;
    let body = body.into_inner();
    tracing::Span::current().record("listing_id", tracing::field::display(body.listing_id));
    tracing::Span::current().record("guest_id", tracing::field::display(claims.sub));
    if let Some(message) = &body.message {
        check_user_text(message)?;
    }
    for addon in &body.addons {
        if let Some(note) = &addon.guest_note {
            check_user_text(note)?;
        }
    }
    caller(pool.get_ref(), &claims).await?;

    let listing = load_listing(pool.get_ref(), body.listing_id).await?;
    if listing.user_id == claims.sub {
        return Err(refused(RequestRefusal::OwnListing));
    }
    if body.num_adults < 1 {
        return Err(ApiError::Database(DbError::ValidationError(
            "A request must include at least 1 adult".to_string(),
        )));
    }
    let guests = body.num_adults + body.num_children + body.num_infants;
    let number_of_persons = i32::try_from(guests)
        .map_err(|_| ApiError::Database(DbError::ValidationError("Too many guests".to_string())))?;
    check_guest_count(&listing, number_of_persons)?;
    let policy = body
        .agreed_cancellation_policy
        .parse::<CancellationPolicy>()
        .map_err(|_| {
            ApiError::Database(DbError::ValidationError(format!(
                "Unknown cancellation policy '{}'",
                body.agreed_cancellation_policy
            )))
        })?;

    let priced = price_stay(
        pool.get_ref(),
        StayRequest {
            listing: &listing,
            check_in: body.check_in,
            check_out: body.check_out,
            number_of_persons,
            currency: &body.currency,
            promo: body.promo_code.as_deref().map(|raw_code| PromoRequest {
                raw_code,
                guest_id: claims.sub,
                on_refusal: OnRefusal::Fail,
            }),
            max_stay_nights: settings.application.max_stay_nights,
            today: stay_today(),
            locked_rate: None,
            stay_override: None,
            addons: &[],
            early_bird: EarlyBirdRequest::Match,
        },
    )
    .await?;
    let snapshot = StayPriceSnapshot::from_calculator(
        &priced.calculator,
        priced.currency.clone(),
        priced.conversion_rate,
        policy,
        priced.promo.map(|p| (p.promo_code_id, p.terms)),
    );
    let expires_at = response_window(
        Utc::now(),
        settings.application.request_response_hours,
        body.check_in,
    )
    .map_err(|refusal| {
        tracing::warn!(code = refusal.code(), "request window refused");
        refused(refusal)
    })?;

    let message = body
        .message
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_string);
    let created = db_request::create_request(
        pool.get_ref(),
        &db_request::NewRequest {
            listing_id: body.listing_id,
            guest_id: claims.sub,
            enquiry_id: body.enquiry_id,
            date_from: body.check_in,
            date_to: body.check_out,
            number_of_persons,
            snapshot,
            metadata: BookingMetadata {
                num_adults: body.num_adults,
                num_children: body.num_children,
                num_infants: body.num_infants,
                num_pets: body.num_pets,
                message_to_host: message,
                estimated_arrival_time: body.estimated_arrival_time,
                is_business_trip: body.is_business_trip,
                business_company_name: body.business_company_name,
                business_tax_id: body.business_tax_id,
            },
            expires_at,
            selected_addons: body.addons,
        },
    )
    .await
    .map_err(|e| {
        if let DbError::PromoRefused(refusal) = &e {
            tracing::warn!(guest_id = %claims.sub, reason = refusal.code(), "promo code refused at request");
        }
        ApiError::Database(e)
    })?;
    tracing::info!(
        request_id = %created.request.id,
        superseded_holds = created.superseded_holds.len(),
        "request to book submitted"
    );
    notify(
        pool.get_ref(),
        RequestEvent::Submitted,
        Subject::Request(created.request.id),
        created.request.metadata.message_to_host.clone(),
    );

    Ok(respond(
        &req,
        Payload::Item(request_response(&created.request, None)),
        |_| (),
        actix_web::http::StatusCode::CREATED,
    ))
}

#[tracing::instrument(skip_all, fields(request_id = %id))]
#[utoipa::path(
    get,
    path = "/api/v1/booking-requests/{id}",
    tag = "booking-requests",
    responses(
        (status = 200, description = "The request", body = BookingRequestResponse),
        (status = 403, description = "NOT_REQUEST_PARTY"),
        (status = 404, description = "No such request")
    )
)]
/// A request, for its guest, the listing's host or an admin.
pub(super) async fn get_booking_request(
    req: HttpRequest,
    claims: Claims,
    pool: web::Data<PgPool>,
    id: web::Path<Uuid>,
) -> Result<impl Responder, ApiError> {
    let (detail, _) = authorize_request_party(pool.get_ref(), &claims, *id).await?;
    Ok(respond(
        &req,
        Payload::Item(request_response(&detail.request, detail.quote.as_ref())),
        |_| (),
        actix_web::http::StatusCode::OK,
    ))
}

#[tracing::instrument(skip_all)]
#[utoipa::path(
    get,
    path = "/api/v1/booking-requests/mine",
    tag = "booking-requests",
    responses(
        (status = 200, description = "The caller's requests, newest first", body = BookingRequestList)
    )
)]
/// The signed-in guest's own requests, newest first.
pub(super) async fn my_booking_requests(
    req: HttpRequest,
    claims: Claims,
    pool: web::Data<PgPool>,
) -> Result<impl Responder, ApiError> {
    caller(pool.get_ref(), &claims).await?;
    let rows = db_request::list_for_guest(pool.get_ref(), claims.sub, GUEST_LIST_LIMIT)
        .await
        .map_err(ApiError::Database)?;
    let requests = rows
        .iter()
        .map(|(request, quote)| request_response(request, quote.as_ref()))
        .collect();
    let enquiries =
        db_request::list_enquiries_for_guest(pool.get_ref(), claims.sub, GUEST_LIST_LIMIT)
            .await
            .map_err(ApiError::Database)?
            .iter()
            .map(super::enquiries::enquiry_response)
            .collect();
    Ok(respond(
        &req,
        Payload::Item(BookingRequestList {
            requests,
            enquiries,
        }),
        |_| (),
        actix_web::http::StatusCode::OK,
    ))
}

fn ok(req: &HttpRequest, request: &DbBookingRequest) -> actix_web::HttpResponse {
    respond(
        req,
        Payload::Item(request_response(request, None)),
        |_| (),
        actix_web::http::StatusCode::OK,
    )
}

#[tracing::instrument(skip_all, fields(request_id = %id))]
#[utoipa::path(
    post,
    path = "/api/v1/booking-requests/{id}/accept",
    tag = "booking-requests",
    responses(
        (status = 200, description = "Accepted; the dates are held as an offer", body = BookingRequestResponse),
        (status = 403, description = "NOT_REQUEST_PARTY"),
        (status = 404, description = "No such request"),
        (status = 409, description = "REQUEST_NOT_OPEN, REQUEST_EXPIRED or LISTING_UNAVAILABLE")
    )
)]
/// The listing's host or an admin accepts a request at its requested price.
pub(super) async fn accept_booking_request(
    req: HttpRequest,
    claims: Claims,
    pool: web::Data<PgPool>,
    settings: web::Data<Settings>,
    id: web::Path<Uuid>,
) -> Result<actix_web::HttpResponse, ApiError> {
    let (_, role) = authorize_request_party(pool.get_ref(), &claims, *id).await?;
    let actor = role.host_side_actor(claims.sub)?;
    let accepted = db_request::accept_request(
        pool.get_ref(),
        *id,
        actor,
        settings.application.quote_valid_hours,
    )
    .await
    .map_err(ApiError::Database)?;
    tracing::info!(actor_id = %claims.sub, request_id = %id, action = "accept", "request accepted");
    notify(
        pool.get_ref(),
        RequestEvent::Accepted,
        Subject::Request(*id),
        None,
    );
    Ok(ok(&req, &accepted))
}

#[tracing::instrument(skip_all, fields(request_id = %id))]
#[utoipa::path(
    post,
    path = "/api/v1/booking-requests/{id}/decline",
    tag = "booking-requests",
    request_body = DeclineRequestBody,
    responses(
        (status = 200, description = "Declined; the dates are released", body = BookingRequestResponse),
        (status = 400, description = "DECLINE_NOTE_REQUIRED or invalid text"),
        (status = 403, description = "NOT_REQUEST_PARTY"),
        (status = 404, description = "No such request"),
        (status = 409, description = "REQUEST_NOT_OPEN, REQUEST_EXPIRED or QUOTE_EXPIRED")
    )
)]
/// The listing's host or an admin declines a request, or withdraws an offer.
pub(super) async fn decline_booking_request(
    req: HttpRequest,
    claims: Claims,
    pool: web::Data<PgPool>,
    id: web::Path<Uuid>,
    body: web::Json<DeclineRequestBody>,
) -> Result<actix_web::HttpResponse, ApiError> {
    body.validate().map_err(ApiError::ValidationError)?;
    if let Some(note) = &body.note {
        check_user_text(note)?;
    }
    let (_, role) = authorize_request_party(pool.get_ref(), &claims, *id).await?;
    let actor = role.host_side_actor(claims.sub)?;
    let declined = db_request::decline_request(
        pool.get_ref(),
        *id,
        actor,
        body.reason,
        body.note.as_deref(),
    )
    .await
    .map_err(ApiError::Database)?;
    tracing::info!(
        actor_id = %claims.sub,
        request_id = %id,
        action = "decline",
        reason = body.reason.as_str(),
        "request declined"
    );
    notify(
        pool.get_ref(),
        RequestEvent::Declined,
        Subject::Request(*id),
        None,
    );
    Ok(ok(&req, &declined))
}

#[tracing::instrument(skip_all, fields(request_id = %id))]
#[utoipa::path(
    post,
    path = "/api/v1/booking-requests/{id}/withdraw",
    tag = "booking-requests",
    responses(
        (status = 200, description = "Withdrawn; the dates are released", body = BookingRequestResponse),
        (status = 403, description = "NOT_REQUEST_PARTY"),
        (status = 404, description = "No such request"),
        (status = 409, description = "REQUEST_NOT_OPEN, REQUEST_EXPIRED or QUOTE_EXPIRED")
    )
)]
/// The guest withdraws their own request or offer.
pub(super) async fn withdraw_booking_request(
    req: HttpRequest,
    claims: Claims,
    pool: web::Data<PgPool>,
    id: web::Path<Uuid>,
) -> Result<actix_web::HttpResponse, ApiError> {
    let (_, role) = authorize_request_party(pool.get_ref(), &claims, *id).await?;
    if role != PartyRole::Guest {
        return Err(refused(RequestRefusal::NotParty));
    }
    let withdrawn = db_request::withdraw_request(pool.get_ref(), *id, claims.sub)
        .await
        .map_err(ApiError::Database)?;
    tracing::info!(actor_id = %claims.sub, request_id = %id, action = "withdraw", "request withdrawn");
    notify(
        pool.get_ref(),
        RequestEvent::Withdrawn,
        Subject::Request(*id),
        None,
    );
    Ok(ok(&req, &withdrawn))
}

#[tracing::instrument(skip_all, fields(request_id = %id))]
#[utoipa::path(
    post,
    path = "/api/v1/booking-requests/{id}/checkout",
    tag = "booking-requests",
    request_body = CheckoutRequestBody,
    responses(
        (status = 201, description = "The offer is now a pending hold", body = api_core::models::BookingResponse),
        (status = 403, description = "NOT_REQUEST_PARTY"),
        (status = 404, description = "No such request"),
        (status = 409, description = "REQUEST_NOT_OPEN, REQUEST_EXPIRED, QUOTE_EXPIRED, QUOTE_SUPERSEDED, LISTING_UNAVAILABLE or DATE_UNAVAILABLE"),
        (status = 422, description = "CURRENCY_INACTIVE"),
        (status = 503, description = "No unique confirmation code; retry")
    )
)]
/// The guest takes up an accepted request or a quote: it becomes a `pending`
/// hold at the price they accepted, and payment continues as for any hold.
pub(super) async fn checkout_booking_request(
    req: HttpRequest,
    claims: Claims,
    pool: web::Data<PgPool>,
    settings: web::Data<Settings>,
    id: web::Path<Uuid>,
    body: Option<web::Json<CheckoutRequestBody>>,
) -> Result<actix_web::HttpResponse, ApiError> {
    let quote_id = body.and_then(|b| b.into_inner().quote_id);
    let (_, role) = authorize_request_party(pool.get_ref(), &claims, *id).await?;
    if role != PartyRole::Guest {
        return Err(refused(RequestRefusal::NotParty));
    }
    let max_attempts = settings.application.max_attempts.max(1);
    let mut attempts = 0;
    loop {
        attempts += 1;
        let checkout = db_request::OfferCheckout {
            request_id: *id,
            guest_id: claims.sub,
            quote_id,
            confirmation_code: generate_confirmation_code(),
            hold_minutes: settings.application.pending_hold_minutes,
        };
        match db_request::convert_offer_to_hold(pool.get_ref(), &checkout).await {
            Ok(converted) => {
                tracing::info!(
                    actor_id = %claims.sub,
                    request_id = %id,
                    booking_id = %converted.booking.id,
                    action = "checkout",
                    "offer converted to a pending hold"
                );
                notify(
                    pool.get_ref(),
                    RequestEvent::Converted,
                    Subject::Request(*id),
                    None,
                );
                let addons = if converted.request.requested_addons.0.is_empty() {
                    Vec::new()
                } else {
                    db_core::addon::get_booking_addons(pool.get_ref(), converted.booking.id)
                        .await
                        .map_err(ApiError::Database)?
                };
                return Ok(respond(
                    &req,
                    Payload::Item(api_core::models::map_booking_with_addons_to_response(
                        converted.booking,
                        addons,
                    )),
                    |_| (),
                    actix_web::http::StatusCode::CREATED,
                ));
            }
            Err(e) if is_confirmation_code_collision(&e) && attempts < max_attempts => {
                tracing::warn!(request_id = %id, attempt = attempts, "confirmation code collision, retrying");
            }
            Err(e) if is_confirmation_code_collision(&e) => {
                tracing::error!(request_id = %id, attempts, "gave up generating a unique confirmation code");
                return Err(ApiError::ServiceUnavailable(
                    "We couldn't reserve a confirmation code. Please try again.".to_string(),
                ));
            }
            Err(e) => return Err(ApiError::Database(e)),
        }
    }
}

/// What to price a custom quote on.
pub(super) struct QuoteStay<'a> {
    /// The listing.
    pub(super) listing_id: Uuid,
    /// First night.
    pub(super) check_in: chrono::NaiveDate,
    /// Departure date.
    pub(super) check_out: chrono::NaiveDate,
    /// Total guests.
    pub(super) guests: i32,
    /// Payment currency.
    pub(super) currency: &'a str,
    /// The request's frozen rate, or `None` for the current one.
    pub(super) locked_rate: Option<rust_decimal::Decimal>,
    /// The policy the quote carries.
    pub(super) policy: CancellationPolicy,
}

/// Prices a host's custom stay price into a promo-free snapshot.
pub(super) async fn price_quote(
    pool: &PgPool,
    settings: &Settings,
    stay: QuoteStay<'_>,
    body: &QuoteRequestBody,
) -> Result<StayPriceSnapshot, ApiError> {
    check_user_text(&body.terms)?;
    let listing = load_listing(pool, stay.listing_id).await?;
    let priced = price_stay(
        pool,
        StayRequest {
            listing: &listing,
            check_in: stay.check_in,
            check_out: stay.check_out,
            number_of_persons: stay.guests,
            currency: stay.currency,
            promo: None,
            max_stay_nights: settings.application.max_stay_nights,
            today: stay_today(),
            locked_rate: stay.locked_rate,
            stay_override: Some(body.stay_price),
            addons: &[],
            early_bird: EarlyBirdRequest::None,
        },
    )
    .await?;
    Ok(StayPriceSnapshot::from_calculator(
        &priced.calculator,
        priced.currency,
        priced.conversion_rate,
        stay.policy,
        None,
    ))
}

fn request_quote_stay(request: &DbBookingRequest) -> QuoteStay<'_> {
    QuoteStay {
        listing_id: request.listing_id,
        check_in: request.date_from,
        check_out: request.date_to,
        guests: request.number_of_persons,
        currency: &request.currency,
        locked_rate: Some(request.price_snapshot.0.exchange_rate),
        policy: request.price_snapshot.0.cancellation_policy,
    }
}

async fn price_request_quote(
    pool: &PgPool,
    settings: &Settings,
    request: &DbBookingRequest,
    body: &QuoteRequestBody,
) -> Result<StayPriceSnapshot, ApiError> {
    let base_snapshot = price_quote(pool, settings, request_quote_stay(request), body).await?;
    if request.requested_addons.0.is_empty() && body.addon_quotes.is_empty() {
        return Ok(base_snapshot);
    }
    let (recomputed, _) =
        db_request::resolve_and_price_quote_addons(db_request::QuoteAddonResolutionInput {
            snapshot: &base_snapshot,
            requested_addons: &request.requested_addons.0,
            addon_quotes: &body.addon_quotes,
            check_in: request.date_from,
            check_out: request.date_to,
            guests: request.number_of_persons,
            exchange_rate: request.price_snapshot.0.exchange_rate,
            tax_rate: request.price_snapshot.0.tax_rate,
        })
        .map_err(ApiError::Database)?;
    Ok(recomputed)
}

#[tracing::instrument(skip_all, fields(request_id = %id))]
#[utoipa::path(
    post,
    path = "/api/v1/booking-requests/{id}/quote-preview",
    tag = "booking-requests",
    request_body = QuoteRequestBody,
    responses(
        (status = 200, description = "What the guest would pay; nothing is saved", body = PriceBreakdown),
        (status = 400, description = "INVALID_QUOTE_PRICE"),
        (status = 403, description = "NOT_REQUEST_PARTY")
    )
)]
/// Prices a custom quote without sending it, for the host's form.
pub(super) async fn preview_quote(
    req: HttpRequest,
    claims: Claims,
    pool: web::Data<PgPool>,
    settings: web::Data<Settings>,
    id: web::Path<Uuid>,
    body: web::Json<QuoteRequestBody>,
) -> Result<actix_web::HttpResponse, ApiError> {
    body.validate().map_err(ApiError::ValidationError)?;
    let (detail, role) = authorize_request_party(pool.get_ref(), &claims, *id).await?;
    role.host_side_actor(claims.sub)?;
    let snapshot = price_request_quote(pool.get_ref(), &settings, &detail.request, &body).await?;
    Ok(respond(
        &req,
        Payload::Item(PriceBreakdown::from(&snapshot)),
        |_| (),
        actix_web::http::StatusCode::OK,
    ))
}

#[tracing::instrument(skip_all, fields(request_id = %id))]
#[utoipa::path(
    post,
    path = "/api/v1/booking-requests/{id}/quote",
    tag = "booking-requests",
    request_body = QuoteRequestBody,
    responses(
        (status = 201, description = "Quote sent; the dates are held until it expires", body = BookingRequestResponse),
        (status = 400, description = "INVALID_QUOTE_PRICE or invalid terms"),
        (status = 403, description = "NOT_REQUEST_PARTY"),
        (status = 409, description = "REQUEST_NOT_OPEN, REQUEST_EXPIRED, QUOTE_EXPIRED, QUOTE_SUPERSEDED or LISTING_UNAVAILABLE")
    )
)]
/// The host or an admin sends a custom quote on a request. The quote drops
/// any promo code; the response says so through `promo_applied` and the quote.
pub(super) async fn send_quote(
    req: HttpRequest,
    claims: Claims,
    pool: web::Data<PgPool>,
    settings: web::Data<Settings>,
    id: web::Path<Uuid>,
    body: web::Json<QuoteRequestBody>,
) -> Result<actix_web::HttpResponse, ApiError> {
    body.validate().map_err(ApiError::ValidationError)?;
    let (detail, role) = authorize_request_party(pool.get_ref(), &claims, *id).await?;
    let actor = role.host_side_actor(claims.sub)?;
    let snapshot = price_request_quote(pool.get_ref(), &settings, &detail.request, &body).await?;
    let sent = db_request::send_quote_with_addons(
        pool.get_ref(),
        *id,
        actor,
        &db_request::NewQuote {
            stay_price_base: body.stay_price,
            terms: &body.terms,
            snapshot,
            valid_hours: settings.application.quote_valid_hours,
        },
        db_request::QuoteAddonOptions {
            addon_quotes: &body.addon_quotes,
            expected_quote_id: Some(detail.request.current_quote_id),
        },
    )
    .await
    .map_err(ApiError::Database)?;
    tracing::info!(actor_id = %claims.sub, request_id = %id, quote_id = %sent.quote.id, action = "quote", "custom quote sent");
    notify(
        pool.get_ref(),
        RequestEvent::Quoted,
        Subject::Request(*id),
        None,
    );
    Ok(respond(
        &req,
        Payload::Item(request_response(&sent.request, Some(&sent.quote))),
        |_| (),
        actix_web::http::StatusCode::CREATED,
    ))
}
