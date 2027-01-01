//! Submitting a request to book.

use super::history::{Actor, HistorySubject, record_history};
use crate::booking::record_booking_history;
use crate::error::{DbError, Result, SQLSTATE_UNIQUE_VIOLATION, sqlstate};
use crate::models::{
    Booking, BookingMetadata, BookingStatus, CancellationPolicy, DbBookingRequest,
    DbMessageSenderRole, FeeItem,
};
use chrono::{DateTime, NaiveDate, Utc};
use common::addon::{
    AddonLineCalculation, AddonLineInput, AddonValidationError, SelectedAddonInput,
    calculate_addon_line, validate_selected_addons,
};
use common::booking_request::{
    BookingMode, DeclineReason, RequestOrigin, RequestRefusal, RequestStatus,
    RequestedAddonSnapshot, StayPriceSnapshot,
};
use common::pricing::{BookingCalculator, fits_booking_columns};
use rust_decimal::Decimal;
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

/// A request to book, priced and ready to store.
#[derive(Debug, Clone)]
pub struct NewRequest {
    /// The listing requested.
    pub listing_id: Uuid,
    /// The signed-in guest.
    pub guest_id: Uuid,
    /// The guest's enquiry it was prefilled from, if any.
    pub enquiry_id: Option<Uuid>,
    /// Check-in date.
    pub date_from: NaiveDate,
    /// Check-out date.
    pub date_to: NaiveDate,
    /// Total guests.
    pub number_of_persons: i32,
    /// The price as requested.
    pub snapshot: StayPriceSnapshot,
    /// Guest breakdown and arrival details.
    pub metadata: BookingMetadata,
    /// End of the host's response window (already capped at check-in).
    pub expires_at: DateTime<Utc>,
    /// Optional add-on services selected by the guest for transactional validation and snapshotting.
    pub selected_addons: Vec<SelectedAddonInput>,
}

/// A stored request and what its creation changed.
#[derive(Debug, Clone)]
pub struct CreatedRequest {
    /// The new request.
    pub request: DbBookingRequest,
    /// The guest's own `pending` holds on the listing that it replaced.
    pub superseded_holds: Vec<Uuid>,
    /// The enquiry it closed, if it came from one.
    pub closed_enquiry: Option<Uuid>,
}

/// Stores a request to book, blocking its dates until `expires_at`.
///
/// One transaction, under the listing lock: checks the listing is active and
/// takes requests; expires this guest's lapsed requests on the listing (so the
/// one-live-request index can't trip on one no sweep has reached); refuses a
/// second live request; checks the dates against confirmed stays, other
/// guests' live holds and live requests, widened by the listing's gap; then
/// cancels the guest's own pending holds on the listing, checks the promo
/// code's usage, and inserts the request with its history.
#[tracing::instrument(
    skip(pool, new),
    fields(listing_id = %new.listing_id, guest_id = %new.guest_id)
)]
pub async fn create_request(pool: &PgPool, new: &NewRequest) -> Result<CreatedRequest> {
    let mut tx = pool.begin().await?;
    let created = insert_request(&mut tx, new, RequestOrigin::GuestRequest).await?;
    tx.commit().await.map_err(map_live_violation)?;
    Ok(created)
}

/// The listing facts a request needs, read under its row lock.
pub(super) struct LockedListing {
    pub(super) gap: i32,
    pub(super) booking_mode: BookingMode,
}

/// Locks the listing row and checks it is active, takes requests, and isn't
/// the guest's own.
pub(super) async fn lock_listing_for_request(
    conn: &mut PgConnection,
    listing_id: Uuid,
    guest_id: Uuid,
    check_mode: bool,
) -> Result<LockedListing> {
    let listing = sqlx::query!(
        r#"SELECT is_active, user_id, booking_mode AS "booking_mode: BookingMode",
            LEAST(GREATEST(days_between_bookings, 0), 365) AS "gap!"
        FROM listing WHERE id = $1 FOR UPDATE"#,
        listing_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(DbError::Sqlx(sqlx::Error::RowNotFound))?;
    if listing.user_id == guest_id {
        return Err(DbError::RequestRefused(RequestRefusal::OwnListing));
    }
    if !listing.is_active {
        return Err(DbError::ListingUnavailable);
    }
    if check_mode && !listing.booking_mode.allows_request() {
        return Err(DbError::RequestRefused(
            RequestRefusal::BookingModeNotAllowed,
        ));
    }
    Ok(LockedListing {
        gap: listing.gap,
        booking_mode: listing.booking_mode,
    })
}

/// Recomputes `addons_subtotal`, `taxable_addons_subtotal`, `addons`,
/// `tax_value`, `platform_fee`, and `total_price` on a [`StayPriceSnapshot`]
/// from `calculated_addons` via [`BookingCalculator::apply_taxes_with_addons`].
pub(super) fn recompute_snapshot_with_addons(
    snapshot: &StayPriceSnapshot,
    calculated_addons: Vec<AddonLineCalculation>,
) -> Result<StayPriceSnapshot> {
    let cleaning_net = snapshot.cleaning_fee
        - snapshot
            .promo
            .as_ref()
            .map_or(Decimal::ZERO, |p| p.cleaning_discount);
    let calculator = BookingCalculator::with_subtotal(
        snapshot.daily_rate,
        snapshot.total_days,
        snapshot.discounted_subtotal,
    )
    .apply_discounts(None, None)
    .with_fees(Some(cleaning_net), Some(snapshot.damage_deposit))
    .apply_early_bird(None)
    .apply_promo(None)
    .apply_taxes_with_addons(snapshot.tax_rate, calculated_addons)
    .finalize();
    if !fits_booking_columns(&calculator) {
        return Err(DbError::AddonValidation(
            AddonValidationError::AmountOverflow,
        ));
    }
    Ok(StayPriceSnapshot {
        addons_subtotal: calculator.addons_subtotal,
        taxable_addons_subtotal: calculator.taxable_addons_subtotal,
        addons: calculator.addons,
        tax_value: calculator.tax_value,
        platform_fee: calculator.platform_fee,
        total_price: calculator.total_price,
        ..snapshot.clone()
    })
}

struct ResolveRequestAddons<'a> {
    listing_id: Uuid,
    booking_mode: BookingMode,
    date_from: NaiveDate,
    date_to: NaiveDate,
    number_of_persons: i32,
    snapshot: &'a StayPriceSnapshot,
    selected_addons: &'a [SelectedAddonInput],
}

/// Validates guest-selected add-ons under the listing lock, enforces
/// `BookingMode::allows_request()` (bypassing it only when at least one active
/// `QuoteOnRequest` add-on belonging to `listing_id` is included), and
/// snapshots requested add-ons plus fixed-price line calculations.
async fn resolve_request_addons(
    conn: &mut PgConnection,
    input: ResolveRequestAddons<'_>,
) -> Result<(StayPriceSnapshot, Vec<RequestedAddonSnapshot>)> {
    let ResolveRequestAddons {
        listing_id,
        booking_mode,
        date_from,
        date_to,
        number_of_persons,
        snapshot,
        selected_addons,
    } = input;
    if selected_addons.is_empty() {
        if !booking_mode.allows_request() {
            return Err(DbError::RequestRefused(
                RequestRefusal::BookingModeNotAllowed,
            ));
        }
        return Ok((snapshot.clone(), Vec::new()));
    }

    let available = crate::addon::list_listing_addons(&mut *conn, listing_id, false).await?;
    let validated =
        validate_selected_addons(selected_addons, &available, date_from, date_to, true)?;
    let has_quote_on_request = validated
        .iter()
        .any(|sel| sel.addon.pricing_unit.is_quote_on_request());
    if !booking_mode.allows_request() && !has_quote_on_request {
        return Err(DbError::RequestRefused(
            RequestRefusal::BookingModeNotAllowed,
        ));
    }

    let requested_addons: Vec<RequestedAddonSnapshot> = validated
        .iter()
        .map(|sel| RequestedAddonSnapshot {
            listing_addon_id: sel.addon.id,
            catalogue_id: sel.addon.catalogue_id,
            name: sel.addon.name.clone(),
            pricing_unit: sel.addon.pricing_unit,
            unit_price_listing: sel.addon.unit_price,
            is_taxable: sel.addon.is_taxable,
            quantity: sel.quantity,
            service_date: sel.service_date,
            guest_note: sel.guest_note.clone(),
            declined: false,
        })
        .collect();

    let nights = i32::try_from((date_to - date_from).num_days().max(0)).unwrap_or(i32::MAX);
    let mut calculated_addons = Vec::new();
    for sel in &validated {
        if sel.addon.pricing_unit.is_quote_on_request() {
            continue;
        }
        let line = calculate_addon_line(&AddonLineInput::from_validated(
            sel,
            nights,
            number_of_persons,
            snapshot.exchange_rate,
            snapshot.tax_rate,
            None,
        ))?;
        calculated_addons.push(line);
    }

    let effective_snapshot = if calculated_addons.is_empty() {
        snapshot.clone()
    } else {
        recompute_snapshot_with_addons(snapshot, calculated_addons)?
    };
    Ok((effective_snapshot, requested_addons))
}

/// Expires this guest's live requests on the listing whose window has
/// passed, with history, so a new one can take their place.
pub(super) async fn expire_lapsed_for_guest(
    conn: &mut PgConnection,
    listing_id: Uuid,
    guest_id: Uuid,
) -> Result<()> {
    let lapsed = sqlx::query!(
        r#"
        WITH due AS (
            SELECT id, status::text AS from_status FROM booking_request
            WHERE listing_id = $1 AND guest_id = $2
              AND status IN ('open', 'accepted', 'quoted')
              AND expires_at <= clock_timestamp()
            FOR UPDATE
        )
        UPDATE booking_request r
        SET status = 'expired', updated_at = NOW()
        FROM due
        WHERE r.id = due.id
        RETURNING r.id, due.from_status AS "from_status!"
        "#,
        listing_id,
        guest_id
    )
    .fetch_all(&mut *conn)
    .await?;
    for row in lapsed {
        record_history(
            conn,
            HistorySubject::Request(row.id),
            Some(&row.from_status),
            RequestStatus::Expired.as_str(),
            None,
            None,
            "Expired before a new request",
        )
        .await?;
    }
    Ok(())
}

/// Refuses a second live request from the guest on the listing.
pub(super) async fn refuse_if_live(
    conn: &mut PgConnection,
    listing_id: Uuid,
    guest_id: Uuid,
) -> Result<()> {
    let live = sqlx::query_scalar!(
        r#"SELECT EXISTS (
            SELECT 1 FROM booking_request
            WHERE listing_id = $1 AND guest_id = $2
              AND status IN ('open', 'accepted', 'quoted')
        ) AS "live!""#,
        listing_id,
        guest_id
    )
    .fetch_one(&mut *conn)
    .await?;
    if live {
        Err(DbError::RequestRefused(RequestRefusal::RequestAlreadyLive))
    } else {
        Ok(())
    }
}

/// Checks the stay is free for `guest_id`: no confirmed stay, no other
/// guest's live hold and no other live request overlaps it, all widened by
/// the gap. The guest's own live holds don't count; callers cancel them.
pub(super) async fn check_dates_free(
    conn: &mut PgConnection,
    listing_id: Uuid,
    guest_id: Uuid,
    date_from: NaiveDate,
    date_to: NaiveDate,
    gap: i32,
    exclude_request: Option<Uuid>,
) -> Result<()> {
    let blocked = sqlx::query_scalar!(
        r#"SELECT (
            EXISTS (
                SELECT 1 FROM booking b
                WHERE b.listing_id = $1
                  AND (b.status = 'confirmed'
                       OR (b.status = 'pending' AND b.expires_at > NOW() AND b.guest_id <> $2))
                  AND b.date_from - $5::int4 < $4
                  AND b.date_to + $5::int4 > $3
            )
            OR EXISTS (
                SELECT 1 FROM booking_request r
                WHERE r.listing_id = $1
                  AND r.status IN ('open', 'accepted', 'quoted') AND r.expires_at > NOW()
                  AND r.id IS DISTINCT FROM $6
                  AND r.date_from - $5::int4 < $4
                  AND r.date_to + $5::int4 > $3
            )
        ) AS "blocked!""#,
        listing_id,
        guest_id,
        date_from,
        date_to,
        gap,
        exclude_request
    )
    .fetch_one(&mut *conn)
    .await?;
    let blocked = blocked
        || crate::calendar::blocks::any_block_overlaps(conn, listing_id, date_from, date_to, gap)
            .await?;
    if blocked {
        Err(DbError::DateUnavailable)
    } else {
        Ok(())
    }
}

/// Cancels the guest's own `pending` holds on the listing, with history.
pub(super) async fn cancel_own_holds_on_listing(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    listing_id: Uuid,
    guest_id: Uuid,
    reason: &str,
) -> Result<Vec<Uuid>> {
    let cancelled = sqlx::query_as!(
        Booking,
        r#"
        UPDATE booking
        SET status = 'cancelled', updated_at = NOW()
        WHERE guest_id = $1 AND listing_id = $2 AND status = 'pending'
        RETURNING id, confirmation_code, guest_id, listing_id, status as "status: BookingStatus",
            date_from, date_to, currency, daily_rate, number_of_persons, total_days,
            sub_total_price, discount_value, tax_value, fee_breakdown as "fee_breakdown: Json<Vec<FeeItem>>",
            total_price, cancellation_policy as "cancellation_policy: CancellationPolicy",
            metadata as "metadata: Json<crate::models::BookingMetadata>",
            door_access_code,
            cleaning_fee, damage_deposit, platform_fee, tax_rate, exchange_rate,
            promo_code_id, promo_terms as "promo_terms: Json<common::promo::PromoTerms>",
            promo_stay_discount, promo_cleaning_discount, early_bird_rule_id, early_bird_terms as "early_bird_terms: Json<common::early_bird::EarlyBirdTerms>", early_bird_discount,
            addons_subtotal, taxable_addons_subtotal,
            created_at, updated_at
        "#,
        guest_id,
        listing_id
    )
    .fetch_all(&mut **tx)
    .await?;
    for booking in &cancelled {
        record_booking_history(tx, booking, reason, Some(guest_id)).await?;
    }
    Ok(cancelled.into_iter().map(|b| b.id).collect())
}

/// The guest × listing conversation, created on first use.
pub(crate) async fn upsert_conversation(
    conn: &mut PgConnection,
    listing_id: Uuid,
    guest_id: Uuid,
) -> Result<Uuid> {
    let id = sqlx::query_scalar!(
        r#"
        INSERT INTO conversation (listing_id, guest_id) VALUES ($1, $2)
        ON CONFLICT (listing_id, guest_id) DO UPDATE SET listing_id = EXCLUDED.listing_id
        RETURNING id
        "#,
        listing_id,
        guest_id
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(id)
}

/// Inserts a request row (status `open`, or `quoted` for a quote on an
/// enquiry, set by the caller afterwards) and returns it.
pub(super) async fn insert_row(
    conn: &mut PgConnection,
    new: &NewRequest,
    snapshot: &StayPriceSnapshot,
    requested_addons: &[RequestedAddonSnapshot],
    conversation_id: Uuid,
    origin: RequestOrigin,
) -> Result<DbBookingRequest> {
    let promo_code_id = snapshot.promo.as_ref().map(|p| p.promo_code_id);
    let request = sqlx::query_as!(
        DbBookingRequest,
        r#"
        INSERT INTO booking_request (
            conversation_id, listing_id, guest_id, enquiry_id, origin, status,
            date_from, date_to, number_of_persons, currency, price_snapshot, metadata,
            promo_code_id, expires_at, requested_addons
        )
        VALUES ($1, $2, $3, $4, $5, 'open', $6, $7, $8, $9, $10, $11, $12, $13, $14)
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
        conversation_id,
        new.listing_id,
        new.guest_id,
        new.enquiry_id,
        origin as RequestOrigin,
        new.date_from,
        new.date_to,
        new.number_of_persons,
        snapshot.currency,
        Json(snapshot) as _,
        Json(&new.metadata) as _,
        promo_code_id,
        new.expires_at,
        Json(requested_addons) as _
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(request)
}

/// Checks `enquiry_id` is the guest's own enquiry on the listing, and closes it
/// with `reason` if it is still open. Returns its id when it was closed.
pub(super) async fn close_source_enquiry(
    conn: &mut PgConnection,
    enquiry_id: Uuid,
    listing_id: Uuid,
    guest_id: Uuid,
    reason: common::booking_request::EnquiryClosedReason,
    actor: Option<Actor>,
) -> Result<Option<Uuid>> {
    let owned = sqlx::query_scalar!(
        r#"SELECT status AS "status: common::booking_request::EnquiryStatus"
        FROM booking_enquiry WHERE id = $1 AND listing_id = $2 AND guest_id = $3 FOR UPDATE"#,
        enquiry_id,
        listing_id,
        guest_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(DbError::RequestRefused(RequestRefusal::NotParty))?;
    if owned != common::booking_request::EnquiryStatus::Open {
        return Ok(None);
    }
    sqlx::query!(
        r#"UPDATE booking_enquiry
        SET status = 'closed', closed_reason = $2, updated_at = NOW()
        WHERE id = $1"#,
        enquiry_id,
        reason as common::booking_request::EnquiryClosedReason
    )
    .execute(&mut *conn)
    .await?;
    record_history(
        conn,
        HistorySubject::Enquiry(enquiry_id),
        Some(common::booking_request::EnquiryStatus::Open.as_str()),
        common::booking_request::EnquiryStatus::Closed.as_str(),
        None,
        actor,
        reason.as_str(),
    )
    .await?;
    Ok(Some(enquiry_id))
}

/// Maps a commit-time or insert-time hit on the one-live-request index to its
/// typed refusal.
pub(super) fn map_live_violation(e: sqlx::Error) -> DbError {
    let live_pair = e
        .as_database_error()
        .and_then(|db| db.constraint())
        .is_some_and(|c| c == "uq_request_live_pair");
    if live_pair && sqlstate(&e).as_deref() == Some(SQLSTATE_UNIQUE_VIOLATION) {
        DbError::RequestRefused(RequestRefusal::RequestAlreadyLive)
    } else {
        DbError::Sqlx(e)
    }
}

/// The body of [`create_request`], inside the caller's transaction.
async fn insert_request(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    new: &NewRequest,
    origin: RequestOrigin,
) -> Result<CreatedRequest> {
    let listing = lock_listing_for_request(tx, new.listing_id, new.guest_id, false).await?;
    let (effective_snapshot, requested_addons) = resolve_request_addons(
        tx,
        ResolveRequestAddons {
            listing_id: new.listing_id,
            booking_mode: listing.booking_mode,
            date_from: new.date_from,
            date_to: new.date_to,
            number_of_persons: new.number_of_persons,
            snapshot: &new.snapshot,
            selected_addons: &new.selected_addons,
        },
    )
    .await?;
    expire_lapsed_for_guest(tx, new.listing_id, new.guest_id).await?;
    refuse_if_live(tx, new.listing_id, new.guest_id).await?;
    crate::currency::ensure_active(tx, &effective_snapshot.currency).await?;
    check_dates_free(
        tx,
        new.listing_id,
        new.guest_id,
        new.date_from,
        new.date_to,
        listing.gap,
        None,
    )
    .await?;
    let superseded_holds = cancel_own_holds_on_listing(
        tx,
        new.listing_id,
        new.guest_id,
        "Cancelled pending hold: superseded by a request to book",
    )
    .await?;

    // Last in the lock order. The guest's own holds here are already
    // cancelled, so they don't count against them.
    if let Some(promo) = &effective_snapshot.promo {
        let (code, usage) =
            crate::promo::lock_and_count(tx, promo.promo_code_id, new.guest_id).await?;
        common::promo::check_status(code.status(), Utc::now())
            .and_then(|()| common::promo::check_usage(usage))
            .map_err(DbError::PromoRefused)?;
    }

    let conversation_id = upsert_conversation(tx, new.listing_id, new.guest_id).await?;
    let request = insert_row(
        tx,
        new,
        &effective_snapshot,
        &requested_addons,
        conversation_id,
        origin,
    )
    .await
    .map_err(|e| match e {
        DbError::Sqlx(e) => map_live_violation(e),
        other => other,
    })?;
    let guest = Some(Actor {
        id: new.guest_id,
        role: DbMessageSenderRole::Guest,
    });
    record_history(
        tx,
        HistorySubject::Request(request.id),
        None,
        RequestStatus::Open.as_str(),
        None,
        guest,
        "Request submitted",
    )
    .await?;

    if let Some(text) = new.metadata.message_to_host.as_deref() {
        let name = sqlx::query_scalar!(
            r#"SELECT first_name FROM "user" WHERE id = $1"#,
            new.guest_id
        )
        .fetch_one(&mut **tx)
        .await?;
        crate::conversation::insert_message_tx(
            tx,
            &crate::conversation::NewMessage {
                conversation_id,
                sender_id: new.guest_id,
                sender_role: DbMessageSenderRole::Guest,
                sender_name: &name,
                text,
                booking_id: None,
                enquiry_id: new.enquiry_id,
                request_id: Some(request.id),
            },
        )
        .await?;
    }

    let closed_enquiry = match new.enquiry_id {
        Some(enquiry_id) => {
            close_source_enquiry(
                tx,
                enquiry_id,
                new.listing_id,
                new.guest_id,
                common::booking_request::EnquiryClosedReason::RequestSubmitted,
                guest,
            )
            .await?
        }
        None => None,
    };

    Ok(CreatedRequest {
        request,
        superseded_holds,
        closed_enquiry,
    })
}
