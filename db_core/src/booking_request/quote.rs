//! Custom quotes: an adjusted stay price plus special terms, on a request or
//! straight on an enquiry. A quote is an offer that holds its dates until it
//! expires; a newer quote replaces the previous one.

use super::enquiry::close_open;
use super::history::{Actor, HistorySubject, record_history};
use super::request::{
    NewRequest, check_dates_free, expire_lapsed_for_guest, insert_row, lock_listing_for_request,
    map_live_violation, recompute_snapshot_with_addons, refuse_if_live, upsert_conversation,
};
use super::respond::{check_move, lock_request};
use crate::error::{DbError, Result};
use crate::models::{BookingMetadata, DbBookingRequest, DbRequestQuote};
use chrono::{DateTime, NaiveDate, Utc};
use common::addon::{AddonLineInput, AddonValidationError, calculate_addon_line};
use common::booking_request::{
    AddonQuoteInput, DeclineReason, EnquiryClosedReason, EnquiryStatus, RequestOrigin,
    RequestRefusal, RequestStatus, RequestedAddonSnapshot, StayPriceSnapshot, offer_window,
};
use rust_decimal::Decimal;
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Add-on quoting inputs and optimistic quote-version lock for [`send_quote_with_addons`].
#[derive(Debug, Clone, Copy, Default)]
pub struct QuoteAddonOptions<'a> {
    /// Host's per-line quotes or declines for requested add-ons.
    pub addon_quotes: &'a [AddonQuoteInput],
    /// Expected `current_quote_id` read before acquiring the lock; mismatches return `QuoteSuperseded`.
    pub expected_quote_id: Option<Option<Uuid>>,
}

/// Inputs for resolving host add-on quotes onto a [`StayPriceSnapshot`].
#[derive(Debug, Clone, Copy)]
pub struct QuoteAddonResolutionInput<'a> {
    /// Base stay snapshot (promo-free) whose stay, fees, and deposit are preserved.
    pub snapshot: &'a StayPriceSnapshot,
    /// Add-ons requested by the guest on the booking request.
    pub requested_addons: &'a [RequestedAddonSnapshot],
    /// Host's per-line quotes or declines.
    pub addon_quotes: &'a [AddonQuoteInput],
    /// Check-in date.
    pub check_in: NaiveDate,
    /// Check-out date.
    pub check_out: NaiveDate,
    /// Total guest count.
    pub guests: i32,
    /// Booking request's frozen FX rate (`listing.base_currency -> payment_currency`).
    pub exchange_rate: Decimal,
    /// Booking request's frozen statutory tax rate.
    pub tax_rate: Decimal,
}

/// Validates host `addon_quotes` against `requested_addons`, applies per-line
/// pricing or decline/omission decisions, and recomputes `StayPriceSnapshot`
/// via [`BookingCalculator::apply_taxes_with_addons`](common::pricing::BookingCalculator::apply_taxes_with_addons).
pub fn resolve_and_price_quote_addons(
    input: QuoteAddonResolutionInput<'_>,
) -> Result<(StayPriceSnapshot, Vec<RequestedAddonSnapshot>)> {
    let mut seen = HashSet::with_capacity(input.addon_quotes.len());
    let mut quote_map: HashMap<Uuid, Option<Decimal>> =
        HashMap::with_capacity(input.addon_quotes.len());
    for aq in input.addon_quotes {
        if !seen.insert(aq.listing_addon_id) {
            return Err(DbError::AddonValidation(
                AddonValidationError::DuplicateAddon(aq.listing_addon_id),
            ));
        }
        if !input
            .requested_addons
            .iter()
            .any(|req| req.listing_addon_id == aq.listing_addon_id)
        {
            return Err(DbError::AddonValidation(AddonValidationError::Unavailable(
                aq.listing_addon_id,
            )));
        }
        let validated_price = aq.validated_unit_price()?;
        quote_map.insert(aq.listing_addon_id, validated_price);
    }

    let nights =
        i32::try_from((input.check_out - input.check_in).num_days().max(0)).unwrap_or(i32::MAX);
    let mut updated_requested = Vec::with_capacity(input.requested_addons.len());
    let mut calculated_addons = Vec::new();

    for req_addon in input.requested_addons {
        let (declined, unit_price_listing) = match quote_map.get(&req_addon.listing_addon_id) {
            Some(Some(price)) => (false, Some(*price)),
            Some(None) => (
                true,
                if req_addon.pricing_unit.is_quote_on_request() {
                    None
                } else {
                    req_addon.unit_price_listing
                },
            ),
            None => {
                if req_addon.pricing_unit.is_quote_on_request() {
                    (true, None)
                } else {
                    (false, req_addon.unit_price_listing)
                }
            }
        };

        if !declined {
            let line = calculate_addon_line(&AddonLineInput {
                listing_addon_id: req_addon.listing_addon_id,
                catalogue_id: req_addon.catalogue_id,
                name: req_addon.name.clone(),
                pricing_unit: req_addon.pricing_unit,
                unit_price_listing,
                quantity: req_addon.quantity,
                nights,
                guests: input.guests,
                service_date: req_addon.service_date,
                guest_note: req_addon.guest_note.clone(),
                is_taxable: req_addon.is_taxable,
                exchange_rate: input.exchange_rate,
                tax_rate: input.tax_rate,
            })?;
            calculated_addons.push(line);
        }

        updated_requested.push(RequestedAddonSnapshot {
            unit_price_listing,
            declined,
            ..req_addon.clone()
        });
    }

    let base = StayPriceSnapshot {
        exchange_rate: input.exchange_rate,
        tax_rate: input.tax_rate,
        promo: None,
        ..input.snapshot.clone()
    };
    let recomputed = recompute_snapshot_with_addons(&base, calculated_addons)?;
    Ok((recomputed, updated_requested))
}

/// A priced quote to send.
#[derive(Debug, Clone)]
pub struct NewQuote<'a> {
    /// The stay price the host entered, in the listing's base currency.
    pub stay_price_base: Decimal,
    /// The host's special terms (user text).
    pub terms: &'a str,
    /// The quoted price, promo-free.
    pub snapshot: StayPriceSnapshot,
    /// How long the quote stays open (`quote_valid_hours`), capped at check-in.
    pub valid_hours: i64,
}

/// A sent quote and the request it now makes an offer of.
#[derive(Debug, Clone)]
pub struct SentQuote {
    /// The request, now `quoted`.
    pub request: DbBookingRequest,
    /// The new quote.
    pub quote: DbRequestQuote,
}

/// When a quote is sent and how it is recorded.
struct Sending<'a> {
    /// The request's status before the quote; `None` for one just created.
    from: Option<RequestStatus>,
    /// Who sent it.
    actor: Actor,
    /// When the quote expires.
    valid_until: DateTime<Utc>,
    /// The database clock, read under the locks.
    now: DateTime<Utc>,
    /// The history reason.
    reason: &'a str,
}

/// Inserts a quote, replacing any live one, and marks the request quoted.
async fn insert_quote(
    conn: &mut PgConnection,
    request: &DbBookingRequest,
    quote: &NewQuote<'_>,
    snapshot: &StayPriceSnapshot,
    requested_addons: &[RequestedAddonSnapshot],
    sending: Sending<'_>,
) -> Result<SentQuote> {
    let Sending {
        from,
        actor,
        valid_until,
        now,
        reason,
    } = sending;
    sqlx::query!(
        "UPDATE booking_request_quote SET superseded_at = $2
         WHERE request_id = $1 AND superseded_at IS NULL",
        request.id,
        now
    )
    .execute(&mut *conn)
    .await?;
    let inserted = sqlx::query_as!(
        DbRequestQuote,
        r#"
        INSERT INTO booking_request_quote (request_id, stay_price_base, terms, price_snapshot,
            valid_until, created_by)
        VALUES ($1, $2, $3, $4, $5, $6)
        RETURNING id, request_id, stay_price_base, terms,
            price_snapshot AS "price_snapshot: Json<StayPriceSnapshot>",
            valid_until, superseded_at, created_by, created_at
        "#,
        request.id,
        quote.stay_price_base,
        quote.terms.trim(),
        Json(snapshot) as _,
        valid_until,
        actor.id
    )
    .fetch_one(&mut *conn)
    .await?;
    let updated = sqlx::query_as!(
        DbBookingRequest,
        r#"
        UPDATE booking_request
        SET status = 'quoted', current_quote_id = $2, expires_at = $3,
            first_response_at = COALESCE(first_response_at, $4),
            requested_addons = $5,
            updated_at = $4
        WHERE id = $1
        RETURNING id, conversation_id, listing_id, guest_id, enquiry_id,
            origin AS "origin: RequestOrigin", status AS "status: RequestStatus",
            date_from, date_to, number_of_persons, currency,
            price_snapshot AS "price_snapshot: Json<StayPriceSnapshot>",
            metadata AS "metadata: Json<BookingMetadata>",
            promo_code_id, current_quote_id, expires_at, first_response_at,
            decline_reason AS "decline_reason: DeclineReason", decline_note, booking_id,
            requested_addons AS "requested_addons: Json<Vec<RequestedAddonSnapshot>>",
            created_at, updated_at
        "#,
        request.id,
        inserted.id,
        valid_until,
        now,
        Json(requested_addons) as _
    )
    .fetch_one(&mut *conn)
    .await?;
    record_history(
        conn,
        HistorySubject::Request(request.id),
        from.map(RequestStatus::as_str),
        RequestStatus::Quoted.as_str(),
        Some(inserted.id),
        Some(actor),
        reason,
    )
    .await?;
    Ok(SentQuote {
        request: updated,
        quote: inserted,
    })
}

/// The host or an admin quotes on an open or already quoted request. The
/// quote drops any promo code, so the request no longer reserves a use.
#[tracing::instrument(skip(pool, actor, quote), fields(actor_id = %actor.id))]
pub async fn send_quote(
    pool: &PgPool,
    request_id: Uuid,
    actor: Actor,
    quote: &NewQuote<'_>,
) -> Result<SentQuote> {
    send_quote_with_addons(pool, request_id, actor, quote, QuoteAddonOptions::default()).await
}

/// The host or an admin quotes on an open or already quoted request with
/// per-line add-on quotes/declines and optimistic quote-version locking.
#[tracing::instrument(skip(pool, actor, quote, options), fields(actor_id = %actor.id))]
pub async fn send_quote_with_addons(
    pool: &PgPool,
    request_id: Uuid,
    actor: Actor,
    quote: &NewQuote<'_>,
    options: QuoteAddonOptions<'_>,
) -> Result<SentQuote> {
    let mut tx = pool.begin().await?;
    let locked = lock_request(&mut tx, request_id).await?;
    check_move(&locked, RequestStatus::Quoted)?;
    if let Some(expected) = options.expected_quote_id
        && locked.request.current_quote_id != expected
    {
        return Err(DbError::RequestRefused(RequestRefusal::QuoteSuperseded));
    }
    if !locked.listing_active {
        return Err(DbError::ListingUnavailable);
    }
    let valid_until = offer_window(locked.now, quote.valid_hours, locked.request.date_from)
        .map_err(DbError::RequestRefused)?;
    let (snapshot, requested_addons) =
        if locked.request.requested_addons.0.is_empty() && options.addon_quotes.is_empty() {
            (quote.snapshot.clone(), Vec::new())
        } else {
            resolve_and_price_quote_addons(QuoteAddonResolutionInput {
                snapshot: &quote.snapshot,
                requested_addons: &locked.request.requested_addons.0,
                addon_quotes: options.addon_quotes,
                check_in: locked.request.date_from,
                check_out: locked.request.date_to,
                guests: locked.request.number_of_persons,
                exchange_rate: locked.request.price_snapshot.0.exchange_rate,
                tax_rate: locked.request.price_snapshot.0.tax_rate,
            })?
        };
    let sent = insert_quote(
        &mut tx,
        &locked.request,
        quote,
        &snapshot,
        &requested_addons,
        Sending {
            from: Some(locked.request.status),
            actor,
            valid_until,
            now: locked.now,
            reason: "Custom quote sent",
        },
    )
    .await?;
    tx.commit().await?;
    Ok(sent)
}

/// The host or an admin quotes straight on an open enquiry. The enquiry's
/// dates start being held here, so they are checked under the listing lock;
/// the enquiry becomes a quoted request and closes.
#[tracing::instrument(skip(pool, actor, quote), fields(actor_id = %actor.id))]
pub async fn quote_enquiry(
    pool: &PgPool,
    enquiry_id: Uuid,
    actor: Actor,
    quote: &NewQuote<'_>,
) -> Result<SentQuote> {
    let mut tx = pool.begin().await?;
    let pair = sqlx::query!(
        "SELECT listing_id, guest_id FROM booking_enquiry WHERE id = $1",
        enquiry_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(DbError::Sqlx(sqlx::Error::RowNotFound))?;
    let listing = lock_listing_for_request(&mut tx, pair.listing_id, pair.guest_id, false).await?;
    let enquiry = sqlx::query!(
        r#"SELECT status AS "status: EnquiryStatus", date_from, date_to, number_of_persons
        FROM booking_enquiry WHERE id = $1 FOR UPDATE"#,
        enquiry_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if enquiry.status != EnquiryStatus::Open {
        return Err(DbError::RequestRefused(RequestRefusal::RequestNotOpen));
    }
    expire_lapsed_for_guest(&mut tx, pair.listing_id, pair.guest_id).await?;
    refuse_if_live(&mut tx, pair.listing_id, pair.guest_id).await?;
    crate::currency::ensure_active(&mut tx, &quote.snapshot.currency).await?;
    check_dates_free(
        &mut tx,
        pair.listing_id,
        pair.guest_id,
        enquiry.date_from,
        enquiry.date_to,
        listing.gap,
        None,
    )
    .await?;
    let now = sqlx::query_scalar!(r#"SELECT clock_timestamp() AS "now!""#)
        .fetch_one(&mut *tx)
        .await?;
    let valid_until =
        offer_window(now, quote.valid_hours, enquiry.date_from).map_err(DbError::RequestRefused)?;

    let conversation_id = upsert_conversation(&mut tx, pair.listing_id, pair.guest_id).await?;
    let request = insert_row(
        &mut tx,
        &NewRequest {
            listing_id: pair.listing_id,
            guest_id: pair.guest_id,
            enquiry_id: Some(enquiry_id),
            date_from: enquiry.date_from,
            date_to: enquiry.date_to,
            number_of_persons: enquiry.number_of_persons,
            snapshot: quote.snapshot.clone(),
            metadata: BookingMetadata {
                num_adults: u32::try_from(enquiry.number_of_persons).unwrap_or(1),
                ..BookingMetadata::default()
            },
            expires_at: valid_until,
            selected_addons: Vec::new(),
        },
        &quote.snapshot,
        &[],
        conversation_id,
        RequestOrigin::EnquiryQuote,
    )
    .await
    .map_err(|e| match e {
        DbError::Sqlx(e) => map_live_violation(e),
        other => other,
    })?;
    let sent = insert_quote(
        &mut tx,
        &request,
        quote,
        &quote.snapshot,
        &[],
        Sending {
            from: None,
            actor,
            valid_until,
            now,
            reason: "Custom quote on an enquiry",
        },
    )
    .await?;
    close_open(
        &mut tx,
        enquiry_id,
        EnquiryClosedReason::Quoted,
        Some(actor),
    )
    .await?;
    tx.commit().await?;
    Ok(sent)
}
