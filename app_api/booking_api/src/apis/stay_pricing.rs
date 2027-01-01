//! Prices a stay. Quotes and holds share this, so they can't disagree.
//!
//! Promo code strings never enter a log or span field: only a hash of them does.

use super::{map_pricing_error, nightly_price};
use actix_web::{HttpResponse, web};
use api_core::auth::Claims;
use api_core::error::ApiError;
use api_core::settings::Settings;
use chrono::{NaiveDate, Utc};
use common::availability::{StayInputError, validate_stay_dates};
use common::booking_request::RequestRefusal;
use common::currency::CurrencyCode;
use common::early_bird::EarlyBirdStay;
use common::models::{
    StayQuoteEarlyBird, StayQuotePromo, StayQuoteRefusal, StayQuoteRequest, StayQuoteResponse,
};
use common::pricing::{
    BookingCalculator, EarlyBirdApplied, EarlyBirdInput, PricedBeforePromo, PricingError,
    StayPricingInput, Taxed, custom_stay_total, fits_booking_columns, price_before_promo_detailed,
};
use common::promo::{
    PromoRefusal, PromoStay, PromoTerms, check_status, check_stay_rules, check_usage,
    normalize_code,
};
use db_core::error::DbError;
use db_core::exchange_rate::{RateUse, get_rate_pool};
use db_core::listing as db_listing;
use db_core::models::{Listing, NewBookingPromo};
use db_core::promo::PromoCode;
use rust_decimal::Decimal;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;
use validator::Validate;

/// What to do when a code can't be used.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OnRefusal {
    /// Fail with the reason: a hold must not continue at a different price.
    Fail,
    /// Price without the code and report why: a quote shows the full price.
    Report,
}

/// A code to apply to a stay.
#[derive(Clone, Copy)]
pub(super) struct PromoRequest<'a> {
    /// The code as typed.
    pub(super) raw_code: &'a str,
    /// The guest it's for.
    pub(super) guest_id: Uuid,
    /// What to do when it can't be used.
    pub(super) on_refusal: OnRefusal,
}

/// How a stay's early-bird discount is decided (#146).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum EarlyBirdRequest {
    /// No early bird: paths that don't store one yet.
    None,
    /// Match the listing's offered rules for a stay booked `today`.
    Match,
}

/// The stay to price.
pub(super) struct StayRequest<'a> {
    /// The listing being booked.
    pub(super) listing: &'a Listing,
    /// First night.
    pub(super) check_in: NaiveDate,
    /// Departure date.
    pub(super) check_out: NaiveDate,
    /// Guests staying.
    pub(super) number_of_persons: i32,
    /// Requested payment currency, as sent.
    pub(super) currency: &'a str,
    /// The code to apply, if any.
    pub(super) promo: Option<PromoRequest<'a>>,
    /// Longest stay that may be priced.
    pub(super) max_stay_nights: i64,
    /// Today in Jamaica: earlier check-ins are refused.
    pub(super) today: NaiveDate,
    /// A rate frozen on a request's snapshot, so a quote on it doesn't move
    /// with later rate changes. `None` uses the current rate for a new quote.
    pub(super) locked_rate: Option<Decimal>,
    /// A host's custom stay price in the listing's base currency. It replaces
    /// the accommodation subtotal, and drops any promo code.
    pub(super) stay_override: Option<Decimal>,
    /// Selected add-on services to validate and price into the stay breakdown.
    pub(super) addons: &'a [common::addon::SelectedAddonInput],
    /// How the early-bird discount is decided.
    pub(super) early_bird: EarlyBirdRequest,
}

/// Today's date for a stay being priced now.
pub(super) fn stay_today() -> NaiveDate {
    common::availability::jamaica_today(Utc::now())
}

/// A priced stay.
pub(super) struct PricedStay {
    /// The finished calculation.
    pub(super) calculator: BookingCalculator<Taxed>,
    /// Listing currency to payment currency.
    pub(super) conversion_rate: Decimal,
    /// The payment currency.
    pub(super) currency: String,
    /// The code being redeemed, if it can be used.
    pub(super) promo: Option<NewBookingPromo>,
    /// Why the code couldn't be used, when asked to report it.
    pub(super) promo_refusal: Option<PromoRefusal>,
    /// The stay the early-bird step matched on, so a hold can re-run the match
    /// under the listing lock (spec D11).
    pub(super) early_bird_stay: EarlyBirdStay,
}

fn bad_request(message: String) -> ApiError {
    ApiError::Database(DbError::ValidationError(message))
}

/// Records a refused code for spotting guessing, with a hash, never the code.
pub(super) fn log_promo_refusal(guest_id: Uuid, refusal: PromoRefusal, raw_code: &str) {
    let normalized = normalize_code(raw_code).ok().flatten();
    let hashed = normalized.as_deref().unwrap_or_else(|| raw_code.trim());
    let code_hash: String = Sha256::digest(hashed.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    tracing::warn!(%guest_id, reason = refusal.code(), %code_hash, "promo code refused");
}

/// Whether a code can be used, and its terms if so. Follows the documented
/// check order, so a code failing several checks gives a predictable reason.
/// At a hold, status and usage are checked again under the code's lock.
async fn resolve_promo(
    pool: &PgPool,
    code: &str,
    listing_id: Uuid,
    promo: PromoRequest<'_>,
    payment_currency: &str,
    stay: PromoStay,
    amounts: (Decimal, Decimal),
) -> Result<Result<(PromoCode, PromoTerms), PromoRefusal>, ApiError> {
    let now = Utc::now();
    let Some(found) = db_core::promo::get_by_code(pool, code).await? else {
        return Ok(Err(PromoRefusal::NotFound));
    };
    if let Err(refusal) = check_status(found.status(), now) {
        return Ok(Err(refusal));
    }
    if !db_core::promo::covers_listing(pool, &found, listing_id).await? {
        return Ok(Err(PromoRefusal::ListingNotEligible));
    }
    let rate = match found.currency.as_deref().map(str::trim) {
        None => Decimal::ONE,
        Some(currency) => {
            match get_rate_pool(pool, currency, payment_currency, now, RateUse::NewQuote).await {
                Ok(rate) => rate,
                Err(
                    DbError::FxRateUnavailable { .. }
                    | DbError::CurrencyInactive(_)
                    | DbError::CurrencyUnknown(_),
                ) => return Ok(Err(PromoRefusal::FxRateUnavailable)),
                Err(e) => return Err(ApiError::Database(e)),
            }
        }
    };
    let terms = found.terms(rate);
    let eligible = terms.eligible_amount(amounts.0, amounts.1);
    if let Err(refusal) = check_stay_rules(&terms, stay, eligible) {
        return Ok(Err(refusal));
    }
    if promo.on_refusal == OnRefusal::Report {
        let usage = db_core::promo::usage_for_quote(pool, &found, promo.guest_id).await?;
        if let Err(refusal) = check_usage(usage) {
            return Ok(Err(refusal));
        }
    }
    Ok(Ok((found, terms)))
}

/// Refuses a stay whose amounts wouldn't fit the booking's money columns, rather
/// than quoting a price the hold can't store.
fn check_amounts_fit(calculator: &BookingCalculator<Taxed>) -> Result<(), ApiError> {
    if !fits_booking_columns(calculator) {
        return Err(bad_request(
            "This stay's total is too large to book online. Please choose fewer nights."
                .to_string(),
        ));
    }
    Ok(())
}

/// Replaces a stay's accommodation subtotal with a host's custom price, given
/// in the listing's base currency and converted at `rate`. The price must be
/// above zero with at most 2 decimal places, and still above zero once
/// converted; anything else is [`RequestRefusal::InvalidQuotePrice`].
pub(super) fn apply_stay_override(
    discounted: BookingCalculator<EarlyBirdApplied>,
    base_price: Decimal,
    rate: Decimal,
) -> Result<BookingCalculator<EarlyBirdApplied>, RequestRefusal> {
    let valid_input = base_price > Decimal::ZERO && base_price.normalize().scale() <= 2;
    let stay_total = custom_stay_total(base_price, rate);
    (valid_input && stay_total > Decimal::ZERO)
        .then(|| discounted.with_custom_stay_price(stay_total))
        .ok_or(RequestRefusal::InvalidQuotePrice)
}

async fn resolve_stay_promo(
    pool: &PgPool,
    request: &StayRequest<'_>,
    currency: &str,
    stay_and_cleaning: (Decimal, Decimal),
) -> Result<(Option<(PromoCode, PromoTerms)>, Option<PromoRefusal>), ApiError> {
    // A custom quote sets the final price, so a promo code never applies to it.
    let Some(promo) = request.promo.filter(|_| request.stay_override.is_none()) else {
        return Ok((None, None));
    };
    let outcome = match normalize_code(promo.raw_code) {
        Ok(Some(code)) => {
            resolve_promo(
                pool,
                &code,
                request.listing.id,
                promo,
                currency,
                PromoStay {
                    check_in: request.check_in,
                    check_out: request.check_out,
                },
                stay_and_cleaning,
            )
            .await?
        }
        Ok(None) => return Ok((None, None)),
        Err(refusal) => Err(refusal),
    };
    match outcome {
        Ok(found) => Ok((Some(found), None)),
        Err(refusal) => {
            log_promo_refusal(promo.guest_id, refusal, promo.raw_code);
            if promo.on_refusal == OnRefusal::Fail {
                return Err(ApiError::Database(DbError::PromoRefused(refusal)));
            }
            Ok((None, Some(refusal)))
        }
    }
}

async fn price_stay_addons(
    pool: &PgPool,
    request: &StayRequest<'_>,
    nights: i32,
    conversion_rate: Decimal,
    tax_rate: Decimal,
) -> Result<Vec<common::addon::AddonLineCalculation>, ApiError> {
    if request.addons.is_empty() {
        return Ok(Vec::new());
    }
    let available_addons = db_core::addon::list_listing_addons(pool, request.listing.id, false)
        .await
        .map_err(ApiError::Database)?;
    let validated = common::addon::validate_selected_addons(
        request.addons,
        &available_addons,
        request.check_in,
        request.check_out,
        false,
    )
    .map_err(ApiError::AddonValidation)?;
    let mut lines = Vec::with_capacity(validated.len());
    for sel in &validated {
        let line =
            common::addon::calculate_addon_line(&common::addon::AddonLineInput::from_validated(
                sel,
                nights,
                request.number_of_persons,
                conversion_rate,
                tax_rate,
                None,
            ))
            .map_err(ApiError::AddonValidation)?;
        lines.push(line);
    }
    Ok(lines)
}

/// Prices a stay in the requested currency, with any promo code.
pub(super) async fn price_stay(
    pool: &PgPool,
    request: StayRequest<'_>,
) -> Result<PricedStay, ApiError> {
    let listing = request.listing;
    validate_stay_dates(
        request.check_in,
        request.check_out,
        request.today,
        request.max_stay_nights,
    )
    .map_err(|refused| {
        tracing::warn!(listing_id = %listing.id, code = refused.code(), "stay dates refused");
        ApiError::Database(DbError::StayInput(refused))
    })?;
    // `max_stay_nights` has no upper bound, and the calculator counts in `i32`.
    let nights =
        i32::try_from((request.check_out - request.check_in).num_days()).map_err(|_| {
            ApiError::Database(DbError::StayInput(StayInputError::TooLong {
                max_nights: request.max_stay_nights,
            }))
        })?;

    let currency = request.currency.trim().to_ascii_uppercase();
    CurrencyCode::try_from(currency.as_str()).map_err(|e| {
        tracing::warn!(error = %e, "rejected malformed checkout currency");
        bad_request(e.to_string())
    })?;

    // Every amount is priced in the checkout currency. A missing rate is a 422,
    // never a silent fallback that would label base-currency amounts wrongly.
    let conversion_rate = match request.locked_rate {
        Some(rate) => rate,
        None => get_rate_pool(
            pool,
            &listing.base_currency,
            &currency,
            Utc::now(),
            RateUse::NewQuote,
        )
        .await
        .map_err(|e| {
            // A warning: visitors can ask for any currency on the public quote.
            tracing::warn!(
                listing_id = %listing.id,
                from = %listing.base_currency,
                to = %currency,
                error = %e,
                "checkout currency conversion failed"
            );
            ApiError::Database(e)
        })?,
    };
    let raw_overrides = db_listing::get_active_overrides_for_dates(
        pool,
        listing.id,
        request.check_in,
        request.check_out,
    )
    .await
    .map_err(|e| {
        tracing::error!(listing_id = %listing.id, error = %e, "failed to load price overrides for checkout");
        ApiError::Database(e)
    })?;
    let rules = early_bird_rules(pool, &request).await?;
    let early_bird = match request.early_bird {
        EarlyBirdRequest::None => EarlyBirdInput::NotApplicable,
        EarlyBirdRequest::Match => EarlyBirdInput::Match {
            rules: &rules,
            booked_on: request.today,
        },
    };
    let PricedBeforePromo {
        calculator: discounted,
        early_bird_stay,
    } = price_before_promo_detailed(StayPricingInput {
        base_nightly_rate: nightly_price(listing)?,
        minimum_stay: listing.minimum_stay,
        overrides: &raw_overrides,
        rate: conversion_rate,
        check_in: request.check_in,
        check_out: request.check_out,
        number_of_persons: request.number_of_persons,
        guests_included: listing.guests_included,
        extra_guest_fee: listing.extra_guest_fee,
        cleaning_fee: listing.cleaning_fee,
        damage_deposit: listing.damage_deposit,
        weekly_discount_percentage: listing.weekly_discount_percentage,
        monthly_discount_percentage: listing.monthly_discount_percentage,
        early_bird,
    })
    .map_err(|e| {
        if let PricingError::EarlyBird(err) = &e {
            tracing::error!(listing_id = %listing.id, error = %err, "early-bird pricing failed");
        }
        map_pricing_error(e)
    })?;
    let discounted = match request.stay_override {
        Some(base_price) => apply_stay_override(discounted, base_price, conversion_rate)
            .map_err(|refused| {
                tracing::warn!(listing_id = %listing.id, code = refused.code(), "custom stay price refused");
                ApiError::Database(DbError::RequestRefused(refused))
            })?,
        None => discounted,
    };

    let (resolved, promo_refusal) = resolve_stay_promo(
        pool,
        &request,
        &currency,
        (discounted.discounted_subtotal, discounted.cleaning_fee),
    )
    .await?;

    let tax_rate = common::reference::SupportedCountry::tax_rate_for(&listing.country);
    let calculated_addons =
        price_stay_addons(pool, &request, nights, conversion_rate, tax_rate).await?;

    let calculator = discounted
        .apply_promo(resolved.as_ref().map(|(_, terms)| terms))
        .apply_taxes_with_addons(tax_rate, calculated_addons)
        .finalize();
    if request.stay_override.is_some() && !fits_booking_columns(&calculator) {
        return Err(ApiError::Database(DbError::RequestRefused(
            RequestRefusal::InvalidQuotePrice,
        )));
    }
    check_amounts_fit(&calculator)?;

    let promo = resolved.map(|(found, terms)| NewBookingPromo {
        promo_code_id: found.id,
        terms,
        stay_discount: calculator.promo_stay_discount,
        cleaning_discount: calculator.promo_cleaning_discount,
    });

    Ok(PricedStay {
        calculator,
        conversion_rate,
        currency,
        promo,
        promo_refusal,
        early_bird_stay,
    })
}

/// The rules to match, loaded only when matching. A custom stay price replaces
/// the early bird, so it needs none. A failed load is a 5xx, never a quote
/// without the discount.
async fn early_bird_rules(
    pool: &PgPool,
    request: &StayRequest<'_>,
) -> Result<Vec<common::early_bird::EarlyBirdRule>, ApiError> {
    if request.early_bird != EarlyBirdRequest::Match || request.stay_override.is_some() {
        return Ok(Vec::new());
    }
    db_core::early_bird::offered_for_listing(pool, request.listing.id, request.today)
        .await
        .map_err(|e| {
            tracing::error!(listing_id = %request.listing.id, error = %e, "failed to load early-bird rules");
            ApiError::Database(e)
        })
}

/// Checks the guest count a stay is priced for.
pub(super) fn check_guest_count(listing: &Listing, number_of_persons: i32) -> Result<(), ApiError> {
    if number_of_persons > listing.max_guests {
        return Err(bad_request(format!(
            "Number of guests ({}) exceeds listing max_guests ({})",
            number_of_persons, listing.max_guests
        )));
    }
    Ok(())
}

/// Loads the listing a new stay is quoted for. Inactive listings are refused.
pub(super) async fn load_listing(pool: &PgPool, listing_id: Uuid) -> Result<Listing, ApiError> {
    db_listing::get_listing_by_id(pool, listing_id)
        .await
        .map(|details| details.listing)
        .map_err(|e| {
            if let DbError::Sqlx(sqlx::Error::RowNotFound) = e {
                bad_request("Listing not found".to_string())
            } else {
                ApiError::Database(e)
            }
        })
        .and_then(|listing| {
            if listing.is_active {
                Ok(listing)
            } else {
                Err(ApiError::Database(DbError::ListingUnavailable))
            }
        })
}

fn quote_response(priced: PricedStay) -> StayQuoteResponse {
    let c = &priced.calculator;
    StayQuoteResponse {
        nights: c.total_days,
        currency: priced.currency.clone(),
        effective_nightly_rate: c.actual_daily_rate,
        subtotal: c.sub_total_price,
        stay_discount: c.discount_value.unwrap_or(Decimal::ZERO),
        early_bird: c.early_bird.as_ref().map(|terms| StayQuoteEarlyBird {
            percent: terms.percent,
            amount: c.early_bird_discount,
        }),
        promo: priced.promo.as_ref().map(|promo| StayQuotePromo {
            code: promo.terms.code.clone(),
            discount: promo.stay_discount + promo.cleaning_discount,
        }),
        promo_refusal: priced.promo_refusal.map(|refusal| StayQuoteRefusal {
            code: refusal.code().to_string(),
            message: refusal.message(),
        }),
        cleaning_fee: c.cleaning_fee,
        addons_subtotal: c.addons_subtotal,
        addons: c.addons.clone(),
        tax_amount: c.tax_value.unwrap_or(Decimal::ZERO),
        platform_fee: c.platform_fee,
        damage_deposit: c.damage_deposit,
        total_amount: c.total_price,
    }
}

/// Query for the public listing quote.
#[derive(serde::Deserialize, utoipa::IntoParams)]
pub(super) struct PublicQuoteQuery {
    /// First night.
    check_in: NaiveDate,
    /// Departure date.
    check_out: NaiveDate,
    /// Guests staying. Defaults to one.
    guests: Option<u32>,
    /// Payment currency. Defaults to the listing's.
    currency: Option<String>,
}

async fn quote_stay_for_listing(
    pool: &PgPool,
    settings: &Settings,
    listing: &Listing,
    check_in: NaiveDate,
    check_out: NaiveDate,
    guests: Option<u32>,
    currency: &str,
) -> Result<StayQuoteResponse, ApiError> {
    let guests = i32::try_from(guests.unwrap_or(1).max(1))
        .map_err(|_| bad_request("Invalid number of guests".to_string()))?;
    check_guest_count(listing, guests)?;
    let priced = price_stay(
        pool,
        StayRequest {
            listing,
            check_in,
            check_out,
            number_of_persons: guests,
            currency,
            promo: None,
            max_stay_nights: settings.application.max_stay_nights,
            today: stay_today(),
            locked_rate: None,
            stay_override: None,
            addons: &[],
            early_bird: EarlyBirdRequest::Match,
        },
    )
    .await?;
    Ok(quote_response(priced))
}

/// What a stay costs, for anyone browsing a listing. Takes no promo code, so
/// codes can't be tested signed out.
#[tracing::instrument(skip_all)]
#[utoipa::path(
    get,
    path = "/api/v1/bookings/listing/{id}/quote",
    tag = "bookings",
    params(PublicQuoteQuery),
    responses(
        (status = 200, description = "The stay's price", body = StayQuoteResponse),
        (status = 400, description = "Invalid stay, too many guests, or a stay over the limit"),
        (status = 422, description = "FX_RATE_UNAVAILABLE")
    )
)]
pub(super) async fn public_listing_quote(
    pool: web::Data<PgPool>,
    settings: web::Data<Settings>,
    id: web::Path<Uuid>,
    query: web::Query<PublicQuoteQuery>,
) -> Result<HttpResponse, ApiError> {
    let listing = load_listing(pool.get_ref(), *id).await?;
    let currency = query.currency.as_deref().unwrap_or(&listing.base_currency);
    let resp = quote_stay_for_listing(
        pool.get_ref(),
        &settings,
        &listing,
        query.check_in,
        query.check_out,
        query.guests,
        currency,
    )
    .await?;
    Ok(HttpResponse::Ok().json(resp))
}

/// What a stay costs for an admin or the listing's owning host previewing an
/// active or inactive draft listing in its base currency.
#[tracing::instrument(skip_all, fields(user_id = %claims.sub))]
#[utoipa::path(
    get,
    path = "/api/v1/bookings/listing/{id}/preview-quote",
    tag = "bookings",
    params(PublicQuoteQuery),
    responses(
        (status = 200, description = "The stay's price in listing base currency", body = StayQuoteResponse),
        (status = 400, description = "Invalid stay, too many guests, missing nightly rate, or a stay over the limit"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Forbidden for staff or guest roles"),
        (status = 404, description = "Listing not found or not owned by host")
    )
)]
pub(super) async fn preview_listing_quote(
    claims: Claims,
    pool: web::Data<PgPool>,
    settings: web::Data<Settings>,
    id: web::Path<Uuid>,
    query: web::Query<PublicQuoteQuery>,
) -> Result<HttpResponse, ApiError> {
    let user =
        super::require_host_or_admin(pool.get_ref(), &claims, "preview listing quotes").await?;
    let listing = db_listing::get_listing_by_id(pool.get_ref(), *id)
        .await
        .map(|details| details.listing)
        .map_err(|e| match e {
            DbError::Sqlx(sqlx::Error::RowNotFound) => super::not_found(),
            other => ApiError::Database(other),
        })?;
    if !super::is_admin(&user) && listing.user_id != user.id {
        return Err(super::not_found());
    }
    let resp = quote_stay_for_listing(
        pool.get_ref(),
        &settings,
        &listing,
        query.check_in,
        query.check_out,
        query.guests,
        &listing.base_currency,
    )
    .await?;
    Ok(HttpResponse::Ok().json(resp))
}

/// What a stay costs a signed-in guest, with any promo code. A refused code
/// returns the full price and the reason.
#[tracing::instrument(skip_all, fields(guest_id = %claims.sub))]
#[utoipa::path(
    post,
    path = "/api/v1/bookings/quote",
    tag = "bookings",
    request_body = StayQuoteRequest,
    responses(
        (status = 200, description = "The stay's price, with the discount or the reason a code was refused", body = StayQuoteResponse),
        (status = 400, description = "Invalid stay, too many guests, or a stay over the limit"),
        (status = 401, description = "Not signed in"),
        (status = 422, description = "FX_RATE_UNAVAILABLE for the payment currency")
    )
)]
pub(super) async fn signed_in_quote(
    claims: Claims,
    pool: web::Data<PgPool>,
    settings: web::Data<Settings>,
    body: web::Json<StayQuoteRequest>,
) -> Result<HttpResponse, ApiError> {
    body.validate().map_err(ApiError::ValidationError)?;
    let guest = super::caller(pool.get_ref(), &claims).await?;
    let listing = load_listing(pool.get_ref(), body.listing_id).await?;
    let guests = i32::try_from(body.guests.max(1))
        .map_err(|_| bad_request("Invalid number of guests".to_string()))?;
    check_guest_count(&listing, guests)?;
    let priced = price_stay(
        pool.get_ref(),
        StayRequest {
            listing: &listing,
            check_in: body.check_in,
            check_out: body.check_out,
            number_of_persons: guests,
            currency: body.currency.as_deref().unwrap_or(&listing.base_currency),
            promo: body.promo_code.as_deref().map(|raw_code| PromoRequest {
                raw_code,
                guest_id: guest.id,
                on_refusal: OnRefusal::Report,
            }),
            max_stay_nights: settings.application.max_stay_nights,
            today: stay_today(),
            locked_rate: None,
            stay_override: None,
            addons: &body.addons,
            early_bird: EarlyBirdRequest::Match,
        },
    )
    .await?;
    Ok(HttpResponse::Ok().json(quote_response(priced)))
}
