//! Pending booking holds: creation with a caller-supplied hold window,
//! expiry sweeps and transfer of a hold to a promoted guest account.

use super::history::record_booking_history;
use crate::error::{DbError, Result};
use crate::models::{Booking, BookingStatus, CancellationPolicy, FeeItem, NewBooking};
use chrono::Utc;
use common::addon::{
    AddonLineInput, AddonValidationError, calculate_addon_line, validate_selected_addons,
};
use common::pricing::{BookingCalculator, fits_booking_columns};
use rust_decimal::Decimal;
use sqlx::PgPool;
use sqlx::types::Json;
use uuid::Uuid;

/// Creates a `pending` booking that holds its dates for `hold_minutes`.
///
/// The hold window comes from the caller's configuration
/// (`application.pending_hold_minutes` in booking_api), so it can change per
/// deploy without a rebuild.
///
/// A promo code is checked here, under its row lock, after the guest's other
/// holds are cancelled, so a guest replacing their own hold doesn't count against
/// themselves. A refusal rolls everything back, including those cancellations.
pub async fn create_booking(
    pool: &PgPool,
    new_booking: &NewBooking,
    hold_minutes: i32,
) -> Result<Booking> {
    create_booking_superseding(pool, new_booking, hold_minutes)
        .await
        .map(|(booking, _)| booking)
}

/// Re-runs the early-bird match on the priced stay against the rules offered
/// now. A different rule or amount means the guest's price moved: nothing is
/// written and the guest re-quotes (spec D11).
async fn recheck_early_bird(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    new_booking: &NewBooking,
) -> Result<()> {
    let Some(check) = &new_booking.early_bird_check else {
        return Ok(());
    };
    let rules =
        crate::early_bird::offered_for_listing(&mut **tx, new_booking.listing_id, check.booked_on)
            .await?;
    let now = common::early_bird::select(&rules, &check.stay, check.booked_on)
        .map_err(crate::error::DbError::EarlyBirdPricing)?
        .map(|applied| (applied.terms, applied.amount));
    let priced = new_booking
        .early_bird_terms
        .clone()
        .map(|terms| (terms, new_booking.early_bird_discount));
    if now == priced {
        return Ok(());
    }
    tracing::warn!(
        listing_id = %new_booking.listing_id,
        priced = ?priced.as_ref().map(|(t, e)| (t.rule_id, e)),
        now = ?now.as_ref().map(|(t, e)| (t.rule_id, e)),
        "early-bird match changed before the hold"
    );
    Err(crate::error::DbError::PriceChanged)
}

async fn resolve_locked_booking_addons(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    new_booking: &NewBooking,
    listing_base_currency: &str,
) -> Result<Option<NewBooking>> {
    if new_booking.selected_addons.is_empty() {
        return Ok(None);
    }
    let available =
        crate::addon::list_listing_addons(&mut **tx, new_booking.listing_id, false).await?;
    let validated = validate_selected_addons(
        &new_booking.selected_addons,
        &available,
        new_booking.date_from,
        new_booking.date_to,
        false,
    )?;
    let locked_rate = if new_booking.exchange_rate > Decimal::ZERO {
        new_booking.exchange_rate
    } else {
        crate::exchange_rate::get_rate(
            tx,
            listing_base_currency,
            &new_booking.currency,
            Utc::now(),
            crate::exchange_rate::RateUse::NewQuote,
        )
        .await?
    };
    let mut calculated_addons = Vec::with_capacity(validated.len());
    for sel in &validated {
        let line = calculate_addon_line(&AddonLineInput::from_validated(
            sel,
            new_booking.total_days,
            new_booking.number_of_persons,
            locked_rate,
            new_booking.tax_rate,
            None,
        ))?;
        calculated_addons.push(line);
    }

    let promo_stay_discount = new_booking
        .promo
        .as_ref()
        .map_or(Decimal::ZERO, |p| p.stay_discount);
    let promo_cleaning_discount = new_booking
        .promo
        .as_ref()
        .map_or(Decimal::ZERO, |p| p.cleaning_discount);
    let accommodation_net = new_booking.sub_total_price
        - new_booking.discount_value.unwrap_or(Decimal::ZERO)
        - new_booking.early_bird_discount
        - promo_stay_discount;
    let cleaning_net = new_booking.cleaning_fee - promo_cleaning_discount;

    let calculator = BookingCalculator::with_subtotal(
        new_booking.daily_rate,
        new_booking.total_days,
        accommodation_net,
    )
    .apply_discounts(None, None)
    .with_fees(Some(cleaning_net), Some(new_booking.damage_deposit))
    .apply_early_bird(None)
    .apply_promo(None)
    .apply_taxes_with_addons(new_booking.tax_rate, calculated_addons)
    .finalize();

    if !fits_booking_columns(&calculator) {
        return Err(DbError::AddonValidation(
            AddonValidationError::AmountOverflow,
        ));
    }

    Ok(Some(NewBooking {
        confirmation_code: new_booking.confirmation_code.clone(),
        guest_id: new_booking.guest_id,
        listing_id: new_booking.listing_id,
        date_from: new_booking.date_from,
        date_to: new_booking.date_to,
        currency: new_booking.currency.clone(),
        daily_rate: new_booking.daily_rate,
        number_of_persons: new_booking.number_of_persons,
        total_days: new_booking.total_days,
        sub_total_price: new_booking.sub_total_price,
        discount_value: new_booking.discount_value,
        tax_value: calculator.tax_value,
        fee_breakdown: new_booking.fee_breakdown.clone(),
        total_price: calculator.total_price,
        cancellation_policy: new_booking.cancellation_policy,
        metadata: new_booking.metadata.clone(),
        door_access_code: new_booking.door_access_code.clone(),
        cleaning_fee: new_booking.cleaning_fee,
        damage_deposit: new_booking.damage_deposit,
        platform_fee: calculator.platform_fee,
        tax_rate: new_booking.tax_rate,
        exchange_rate: locked_rate,
        promo: new_booking.promo.clone(),
        early_bird_terms: new_booking.early_bird_terms.clone(),
        early_bird_discount: new_booking.early_bird_discount,
        early_bird_check: new_booking.early_bird_check.clone(),
        addons_subtotal: calculator.addons_subtotal,
        taxable_addons_subtotal: calculator.taxable_addons_subtotal,
        addons: calculator.addons,
        selected_addons: Vec::new(),
    }))
}

/// [`create_booking`], also returning the guest's request and enquiry on the
/// listing that the hold replaced, so the caller can tell both parties.
///
/// Another guest's live request on the dates blocks the hold like a live hold
/// does. The guest's own live request on the listing is cancelled and their
/// open enquiry there closed, in the same transaction.
#[tracing::instrument(
    skip(pool, new_booking),
    fields(listing_id = %new_booking.listing_id, guest_id = %new_booking.guest_id)
)]
pub async fn create_booking_superseding(
    pool: &PgPool,
    new_booking: &NewBooking,
    hold_minutes: i32,
) -> Result<(Booking, crate::booking_request::Superseded)> {
    let mut tx = pool.begin().await?;

    // The gap is read under the lock, so it can't change before this hold commits.
    let listing = sqlx::query!(
        r#"SELECT is_active, base_currency, booking_mode AS "booking_mode: common::booking_request::BookingMode",
            LEAST(GREATEST(days_between_bookings, 0), 365) as "gap!"
        FROM listing WHERE id = $1 FOR UPDATE"#,
        new_booking.listing_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(crate::error::DbError::Sqlx(sqlx::Error::RowNotFound))?;
    if !listing.is_active {
        return Err(crate::error::DbError::ListingUnavailable);
    }
    // Read under the lock, so a mode change can't slip in before this commits.
    if !listing.booking_mode.allows_instant() {
        return Err(crate::error::DbError::RequestRefused(
            common::booking_request::RequestRefusal::BookingModeNotAllowed,
        ));
    }

    // The early-bird match is re-run under the listing lock, which every rule
    // write takes first, so the price can't change between here and the commit.
    recheck_early_bird(&mut tx, new_booking).await?;

    // Re-validate and price selected add-ons under the listing lock so host edits,
    // deactivations, cross-listing substitutions, or drift are caught atomically.
    let resolved_booking =
        resolve_locked_booking_addons(&mut tx, new_booking, &listing.base_currency).await?;
    let effective_booking = resolved_booking.as_ref().unwrap_or(new_booking);

    // Another guest's live request on these dates blocks like a live hold.
    let requested = sqlx::query_scalar!(
        r#"SELECT EXISTS (
            SELECT 1 FROM booking_request r
            WHERE r.listing_id = $1 AND r.guest_id <> $2
              AND r.status IN ('open', 'accepted', 'quoted') AND r.expires_at > NOW()
              AND r.date_from - $5::int4 < $4
              AND r.date_to + $5::int4 > $3
        ) AS "blocked!""#,
        new_booking.listing_id,
        new_booking.guest_id,
        new_booking.date_from,
        new_booking.date_to,
        listing.gap
    )
    .fetch_one(&mut *tx)
    .await?;
    if requested {
        return Err(crate::error::DbError::DateUnavailable);
    }

    // Blocked dates (#58): imported blocks widened by the gap, manual ones not.
    if crate::calendar::blocks::any_block_overlaps(
        &mut tx,
        new_booking.listing_id,
        new_booking.date_from,
        new_booking.date_to,
        listing.gap,
    )
    .await?
    {
        return Err(crate::error::DbError::DateUnavailable);
    }

    // Lock order: listing, then request rows, then currency. The guest's own
    // request on the listing gives way to this hold.
    let superseded = crate::booking_request::supersede_for_instant_hold(
        &mut tx,
        new_booking.listing_id,
        new_booking.guest_id,
    )
    .await?;

    // Lock order: listing, then currency. A concurrent deactivation waits for
    // this hold (and then sees it), or this hold sees the deactivation.
    crate::currency::ensure_active(&mut tx, &new_booking.currency).await?;

    let overlapping = sqlx::query!(
        r#"
        SELECT id, guest_id, status as "status: BookingStatus" FROM booking 
        WHERE listing_id = $1 
          AND (status = 'confirmed' OR (status = 'pending' AND expires_at > NOW()))
          AND date_from - $4::int4 < $3
          AND date_to + $4::int4 > $2
        "#,
        new_booking.listing_id,
        new_booking.date_from,
        new_booking.date_to,
        listing.gap
    )
    .fetch_all(&mut *tx)
    .await?;

    let has_conflict = overlapping.iter().any(|b| {
        b.status == BookingStatus::Confirmed
            || (b.status == BookingStatus::Pending && b.guest_id != new_booking.guest_id)
    });

    if has_conflict {
        return Err(crate::error::DbError::DateUnavailable);
    }

    cancel_guest_holds(&mut tx, new_booking.guest_id).await?;

    if let Some(promo) = &new_booking.promo {
        let (code, usage) =
            crate::promo::lock_and_count(&mut tx, promo.promo_code_id, new_booking.guest_id)
                .await?;
        common::promo::check_status(code.status(), Utc::now())
            .and_then(|()| common::promo::check_usage(usage))
            .map_err(crate::error::DbError::PromoRefused)?;
    }

    let booking = insert_hold(&mut tx, effective_booking, hold_minutes, "Booking created").await?;

    tx.commit().await?;

    Ok((booking, superseded))
}

/// Cancels every `pending` hold of the guest, on any listing, with history: a
/// guest has at most one hold at a time.
pub(crate) async fn cancel_guest_holds(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    guest_id: Uuid,
) -> Result<()> {
    // Cancel any existing pending holds for this guest across all listings
    let existing_guest_holds = sqlx::query_as!(
        Booking,
        r#"
        UPDATE booking
        SET status = 'cancelled', updated_at = $2
        WHERE guest_id = $1 AND status = 'pending'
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
        Utc::now()
    )
    .fetch_all(&mut **tx)
    .await?;

    for cancelled in existing_guest_holds {
        record_booking_history(
            tx,
            &cancelled,
            "Cancelled previous pending hold due to new booking placement",
            Some(guest_id),
        )
        .await?;
    }

    Ok(())
}

/// Inserts a `pending` booking holding its dates for `hold_minutes`, its promo
/// redemption (if any) and its first history row, inside the caller's
/// transaction. The caller has taken every lock and checked availability.
pub(crate) async fn insert_hold(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    new_booking: &NewBooking,
    hold_minutes: i32,
    reason: &str,
) -> Result<Booking> {
    let promo = new_booking.promo.as_ref();
    let booking = sqlx::query_as!(
        Booking,
        r#"
        INSERT INTO booking (
            id, confirmation_code, guest_id, listing_id, status,
            date_from, date_to, currency, daily_rate, number_of_persons, total_days,
            sub_total_price, discount_value, tax_value, fee_breakdown,
            total_price, cancellation_policy, metadata, door_access_code,
            cleaning_fee, damage_deposit, platform_fee, tax_rate, exchange_rate,
            created_at, updated_at, expires_at,
            promo_code_id, promo_terms, promo_stay_discount, promo_cleaning_discount,
            addons_subtotal, taxable_addons_subtotal,
            early_bird_rule_id, early_bird_terms, early_bird_discount
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26,
            NOW() + make_interval(mins => $27), $28, $29, $30, $31, $32, $33, $34, $35, $36)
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
        Uuid::now_v7(),
        new_booking.confirmation_code,
        new_booking.guest_id,
        new_booking.listing_id,
        BookingStatus::Pending as BookingStatus,
        new_booking.date_from,
        new_booking.date_to,
        new_booking.currency,
        new_booking.daily_rate,
        new_booking.number_of_persons,
        new_booking.total_days,
        new_booking.sub_total_price,
        new_booking.discount_value,
        new_booking.tax_value,
        Json(&new_booking.fee_breakdown) as _,
        new_booking.total_price,
        new_booking.cancellation_policy as CancellationPolicy,
        Json(&new_booking.metadata) as _,
        new_booking.door_access_code.as_deref(),
        new_booking.cleaning_fee,
        new_booking.damage_deposit,
        new_booking.platform_fee,
        new_booking.tax_rate,
        new_booking.exchange_rate,
        Utc::now(),
        Utc::now(),
        hold_minutes,
        promo.map(|p| p.promo_code_id),
        promo.map(|p| Json(&p.terms)) as _,
        promo.map_or(Decimal::ZERO, |p| p.stay_discount),
        promo.map_or(Decimal::ZERO, |p| p.cleaning_discount),
        new_booking.addons_subtotal,
        new_booking.taxable_addons_subtotal,
        new_booking.early_bird_terms.as_ref().map(|t| t.rule_id),
        new_booking.early_bird_terms.as_ref().map(Json) as _,
        new_booking.early_bird_discount
    )
    .fetch_one(&mut **tx)
    .await?;

    if let Some(promo) = promo {
        sqlx::query!(
            "INSERT INTO promo_code_redemption (promo_code_id, booking_id) VALUES ($1, $2)",
            promo.promo_code_id,
            booking.id
        )
        .execute(&mut **tx)
        .await?;
    }

    if !new_booking.addons.is_empty() {
        crate::addon::insert_booking_addons(tx, booking.id, &new_booking.addons).await?;
    }

    // Record initial history after inserting add-ons so addons_snapshot captures them.
    record_booking_history(tx, &booking, reason, None).await?;

    Ok(booking)
}

/// Cancels every `pending` hold whose `expires_at` has passed and records a
/// history snapshot for each. Rows locked by an in-flight transaction are
/// skipped and picked up on the next sweep. Returns the cancelled bookings.
///
/// Availability already ignores expired holds; this only tidies their status,
/// so it is safe to run alongside the pg_cron job that does the same.
#[tracing::instrument(skip(pool))]
pub async fn expire_stale_holds(pool: &PgPool) -> Result<Vec<Booking>> {
    let mut tx = pool.begin().await?;

    let expired = sqlx::query_as!(
        Booking,
        r#"
        WITH due AS (
            SELECT id FROM booking
            WHERE status = 'pending' AND expires_at <= NOW()
            FOR UPDATE SKIP LOCKED
        )
        UPDATE booking b
        SET status = 'cancelled', updated_at = NOW()
        FROM due
        WHERE b.id = due.id
        RETURNING b.id, b.confirmation_code, b.guest_id, b.listing_id, b.status as "status: BookingStatus",
            b.date_from, b.date_to, b.currency, b.daily_rate, b.number_of_persons, b.total_days,
            b.sub_total_price, b.discount_value, b.tax_value, b.fee_breakdown as "fee_breakdown: Json<Vec<FeeItem>>",
            b.total_price, b.cancellation_policy as "cancellation_policy: CancellationPolicy",
            b.metadata as "metadata: Json<crate::models::BookingMetadata>",
            b.door_access_code,
            b.cleaning_fee, b.damage_deposit, b.platform_fee, b.tax_rate, b.exchange_rate,
            b.promo_code_id, b.promo_terms as "promo_terms: Json<common::promo::PromoTerms>",
            b.promo_stay_discount, b.promo_cleaning_discount, b.early_bird_rule_id, b.early_bird_terms as "early_bird_terms: Json<common::early_bird::EarlyBirdTerms>", b.early_bird_discount,
            b.addons_subtotal, b.taxable_addons_subtotal,
            b.created_at, b.updated_at
        "#
    )
    .fetch_all(&mut *tx)
    .await?;

    for booking in &expired {
        record_booking_history(&mut tx, booking, "Hold expired", None).await?;
    }

    tx.commit().await?;

    Ok(expired)
}

/// Transfers a pending booking placeholder to a newly authenticated user.
#[tracing::instrument(skip(pool))]
pub async fn transfer_booking_guest(
    pool: &PgPool,
    booking_id: Uuid,
    new_guest_id: Uuid,
) -> Result<Booking> {
    let mut tx = pool.begin().await?;

    let booking = sqlx::query_as!(
        Booking,
        r#"
        UPDATE booking
        SET guest_id = $1,
            updated_at = $2
        WHERE id = $3 AND status = 'pending'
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
        new_guest_id,
        Utc::now(),
        booking_id
    )
    .fetch_one(&mut *tx)
    .await?;

    record_booking_history(
        &mut tx,
        &booking,
        "Transferred booking from guest placeholder to authenticated user",
        Some(new_guest_id),
    )
    .await?;

    // The booking's messages follow it into the new guest's conversation.
    let conversation_id =
        crate::booking_request::upsert_conversation(&mut tx, booking.listing_id, new_guest_id)
            .await?;
    sqlx::query!(
        "UPDATE booking_message SET conversation_id = $2 WHERE booking_id = $1",
        booking.id,
        conversation_id
    )
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    Ok(booking)
}
