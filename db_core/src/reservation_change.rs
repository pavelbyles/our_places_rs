//! Bilateral reservation change requests and lifecycle operations.

use chrono::{Duration, NaiveDate, Utc};
use common::addon::{
    AddonDateMode, AddonLineCalculation, AddonLineInput, AddonPricingUnit, AddonValidationError,
    BookingAddonSnapshot, ListingAddonDto, SelectedAddonInput, calculate_addon_line,
    validate_selected_addons, validate_service_date,
};
use common::pricing::{BookingCalculator, fits_booking_columns};
use rust_decimal::Decimal;
use sqlx::{PgConnection, PgExecutor, PgPool, types::Json};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use uuid::Uuid;

use crate::error::{DbError, Result};
use crate::models::{
    Booking, BookingStatus, CancellationPolicy, ChangeInitiatorRole, ChangeSettlementStatus,
    DbPayoutStatus, FeeItem, NewReservationChangeRequest, ReservationChangeAddonDelta,
    ReservationChangeAddonQuoteInput, ReservationChangePricingSnapshot,
    ReservationChangeRequestRow, ReservationChangeStatus, SupplierInfo,
};

/// Result of resolving add-on deltas and recomputations for a proposed reservation change.
#[derive(Debug, Clone)]
pub struct ResolvedChangeAddons {
    /// Final calculated active add-on lines for the proposed booking state (excluding unquoted or declined `quote_on_request` items).
    pub calculated_addons: Vec<AddonLineCalculation>,
    /// Normalized add-on delta operations for persistence on `reservation_change_request`.
    pub normalized_delta: Vec<ReservationChangeAddonDelta>,
    /// Whether any `Add` operation targets a `quote_on_request` add-on.
    pub requires_host_quote: bool,
}

/// Parameters for [`resolve_change_addons`].
#[derive(Debug, Clone)]
pub struct ResolveChangeAddonsInput<'a> {
    /// Current confirmed booking being modified.
    pub booking: &'a Booking,
    /// Statutory tax rate applied to taxable add-ons.
    pub tax_rate: Decimal,
    /// Proposed check-in date.
    pub proposed_date_from: NaiveDate,
    /// Proposed check-out date.
    pub proposed_date_to: NaiveDate,
    /// Proposed total guest count.
    pub proposed_number_of_persons: i32,
    /// Existing `booking_addon` snapshots currently attached to `booking`.
    pub existing_addons: &'a [BookingAddonSnapshot],
    /// All listing add-ons configured on `booking.listing_id` (including inactive for `UpdateServiceDate` checks).
    pub all_listing_addons: &'a [ListingAddonDto],
    /// Requested add-on additions, removals, and service-date updates.
    pub addons_delta: &'a [ReservationChangeAddonDelta],
    /// Whether `quote_on_request` add-ons may remain unquoted (`true` on quote/create, `false` after host quotes).
    pub allow_unquoted_quote_on_request: bool,
}

struct PartitionedAddonDeltas {
    removed_ids: HashSet<Uuid>,
    updated_dates: HashMap<Uuid, Option<NaiveDate>>,
    add_inputs: Vec<SelectedAddonInput>,
    add_raw_indices: Vec<usize>,
}

fn ensure_addon_exists(
    existing_by_id: &HashMap<Uuid, &BookingAddonSnapshot>,
    booking_addon_id: Uuid,
) -> Result<()> {
    if existing_by_id.contains_key(&booking_addon_id) {
        Ok(())
    } else {
        Err(DbError::AddonValidation(AddonValidationError::Unavailable(
            booking_addon_id,
        )))
    }
}

fn partition_addon_deltas(
    addons_delta: &[ReservationChangeAddonDelta],
    existing_by_id: &HashMap<Uuid, &BookingAddonSnapshot>,
) -> Result<PartitionedAddonDeltas> {
    let mut removed_ids: HashSet<Uuid> = HashSet::new();
    let mut updated_dates: HashMap<Uuid, Option<NaiveDate>> = HashMap::new();
    let mut add_inputs: Vec<SelectedAddonInput> = Vec::new();
    let mut add_raw_indices: Vec<usize> = Vec::new();

    for (idx, delta) in addons_delta.iter().enumerate() {
        match delta {
            ReservationChangeAddonDelta::Remove { booking_addon_id } => {
                ensure_addon_exists(existing_by_id, *booking_addon_id)?;
                if updated_dates.contains_key(booking_addon_id) {
                    return Err(DbError::ValidationError(
                        "Cannot both remove and update service date for the same booking add-on"
                            .to_string(),
                    ));
                }
                if !removed_ids.insert(*booking_addon_id) {
                    return Err(DbError::AddonValidation(
                        AddonValidationError::DuplicateAddon(*booking_addon_id),
                    ));
                }
            }
            ReservationChangeAddonDelta::UpdateServiceDate {
                booking_addon_id,
                service_date,
            } => {
                ensure_addon_exists(existing_by_id, *booking_addon_id)?;
                if removed_ids.contains(booking_addon_id) {
                    return Err(DbError::ValidationError(
                        "Cannot both remove and update service date for the same booking add-on"
                            .to_string(),
                    ));
                }
                if updated_dates
                    .insert(*booking_addon_id, *service_date)
                    .is_some()
                {
                    return Err(DbError::AddonValidation(
                        AddonValidationError::DuplicateAddon(*booking_addon_id),
                    ));
                }
            }
            ReservationChangeAddonDelta::Add {
                listing_addon_id,
                quantity,
                service_date,
                guest_note,
                expected_unit_price,
                expected_is_taxable,
                ..
            } => {
                add_inputs.push(SelectedAddonInput {
                    listing_addon_id: *listing_addon_id,
                    quantity: *quantity,
                    service_date: *service_date,
                    guest_note: guest_note.clone(),
                    expected_unit_price: *expected_unit_price,
                    expected_is_taxable: *expected_is_taxable,
                });
                add_raw_indices.push(idx);
            }
        }
    }

    Ok(PartitionedAddonDeltas {
        removed_ids,
        updated_dates,
        add_inputs,
        add_raw_indices,
    })
}

fn recompute_surviving_addons(
    input: &ResolveChangeAddonsInput<'_>,
    removed_ids: &HashSet<Uuid>,
    updated_dates: &HashMap<Uuid, Option<NaiveDate>>,
    new_nights: i32,
    locked_rate: Decimal,
) -> Result<Vec<AddonLineCalculation>> {
    let dates_changed = input.proposed_date_from != input.booking.date_from
        || input.proposed_date_to != input.booking.date_to;
    let guests_changed = input.proposed_number_of_persons != input.booking.number_of_persons;
    let mut lines = Vec::new();

    for existing in input.existing_addons {
        if removed_ids.contains(&existing.id) {
            continue;
        }
        let effective_service_date = if let Some(new_sd) = updated_dates.get(&existing.id) {
            let date_mode = existing
                .listing_addon_id
                .and_then(|lid| input.all_listing_addons.iter().find(|a| a.id == lid))
                .map_or(AddonDateMode::Optional, |a| a.date_mode);
            validate_service_date(
                date_mode,
                *new_sd,
                input.proposed_date_from,
                input.proposed_date_to,
            )?;
            *new_sd
        } else {
            if let Some(sd) = existing.service_date
                && (sd < input.proposed_date_from || sd > input.proposed_date_to)
            {
                return Err(DbError::AddonValidation(
                    AddonValidationError::InvalidServiceDate(
                        "Add-on service date must fall between check-in and check-out.",
                    ),
                ));
            }
            existing.service_date
        };

        let line = if existing.pricing_unit.scales_with_stay() && (dates_changed || guests_changed)
        {
            calculate_addon_line(&AddonLineInput {
                listing_addon_id: existing.listing_addon_id.unwrap_or(existing.id),
                catalogue_id: existing.catalogue_id,
                name: existing.name.clone(),
                pricing_unit: existing.pricing_unit,
                unit_price_listing: Some(existing.unit_price_listing),
                quantity: existing.quantity,
                nights: new_nights,
                guests: input.proposed_number_of_persons,
                service_date: effective_service_date,
                guest_note: existing.guest_note.clone(),
                is_taxable: existing.is_taxable,
                exchange_rate: locked_rate,
                tax_rate: input.tax_rate,
            })?
        } else {
            AddonLineCalculation {
                listing_addon_id: existing.listing_addon_id.unwrap_or(existing.id),
                catalogue_id: existing.catalogue_id,
                name: existing.name.clone(),
                pricing_unit: existing.pricing_unit,
                unit_price_listing: existing.unit_price_listing,
                unit_price_payment: existing.unit_price_payment,
                quantity: existing.quantity,
                nights: existing.nights,
                guests: existing.guests,
                service_date: effective_service_date,
                guest_note: existing.guest_note.clone(),
                is_taxable: existing.is_taxable,
                line_subtotal: existing.line_subtotal,
                line_tax: existing.line_tax,
            }
        };
        lines.push(line);
    }

    Ok(lines)
}

fn resolve_single_added_addon(
    sel: &common::addon::ValidatedAddonSelection,
    raw_delta: &ReservationChangeAddonDelta,
    input: &ResolveChangeAddonsInput<'_>,
    new_nights: i32,
    locked_rate: Decimal,
    calculated_addons: &mut Vec<AddonLineCalculation>,
) -> Result<(bool, ReservationChangeAddonDelta)> {
    let (quoted_unit_price, declined, expected_unit_price, expected_is_taxable) = match raw_delta {
        ReservationChangeAddonDelta::Add {
            quoted_unit_price,
            declined,
            expected_unit_price,
            expected_is_taxable,
            ..
        } => (
            *quoted_unit_price,
            *declined,
            *expected_unit_price,
            *expected_is_taxable,
        ),
        _ => (None, false, None, None),
    };

    if sel.addon.pricing_unit.is_quote_on_request() {
        let (final_quote, final_declined) = if input.allow_unquoted_quote_on_request {
            (None, false)
        } else {
            if !declined {
                let price =
                    quoted_unit_price.ok_or(AddonValidationError::QuoteRequired(sel.addon.id))?;
                let line = calculate_addon_line(&AddonLineInput::from_validated(
                    sel,
                    new_nights,
                    input.proposed_number_of_persons,
                    locked_rate,
                    input.tax_rate,
                    Some(price),
                ))?;
                calculated_addons.push(line);
            }
            (if declined { None } else { quoted_unit_price }, declined)
        };
        return Ok((
            true,
            ReservationChangeAddonDelta::Add {
                listing_addon_id: sel.addon.id,
                quantity: sel.quantity,
                service_date: sel.service_date,
                guest_note: sel.guest_note.clone(),
                expected_unit_price,
                expected_is_taxable,
                quoted_unit_price: final_quote,
                declined: final_declined,
            },
        ));
    }

    let line = calculate_addon_line(&AddonLineInput::from_validated(
        sel,
        new_nights,
        input.proposed_number_of_persons,
        locked_rate,
        input.tax_rate,
        None,
    ))?;
    calculated_addons.push(line);
    Ok((
        false,
        ReservationChangeAddonDelta::Add {
            listing_addon_id: sel.addon.id,
            quantity: sel.quantity,
            service_date: sel.service_date,
            guest_note: sel.guest_note.clone(),
            expected_unit_price,
            expected_is_taxable,
            quoted_unit_price: None,
            declined: false,
        },
    ))
}

/// Resolves add-on deltas, validates service dates against `[proposed_date_from, proposed_date_to]`,
/// and recomputes existing `PerNight`, `PerPerson`, and `PerPersonPerNight` add-ons from their
/// snapshotted `unit_price_listing` and the booking's locked `exchange_rate`.
pub fn resolve_change_addons(input: ResolveChangeAddonsInput<'_>) -> Result<ResolvedChangeAddons> {
    let booking = input.booking;
    let proposed_date_from = input.proposed_date_from;
    let proposed_date_to = input.proposed_date_to;
    let all_listing_addons = input.all_listing_addons;
    let addons_delta = input.addons_delta;
    let existing_by_id: HashMap<Uuid, &BookingAddonSnapshot> =
        input.existing_addons.iter().map(|a| (a.id, a)).collect();

    let partitioned = partition_addon_deltas(addons_delta, &existing_by_id)?;
    let validated_adds = validate_selected_addons(
        &partitioned.add_inputs,
        all_listing_addons,
        proposed_date_from,
        proposed_date_to,
        true,
    )?;

    let new_nights = i32::try_from((proposed_date_to - proposed_date_from).num_days())
        .map_err(|_| DbError::ValidationError("Invalid reservation date range".to_string()))?;
    let locked_rate = if booking.exchange_rate > Decimal::ZERO {
        booking.exchange_rate
    } else {
        Decimal::ONE
    };

    let mut calculated_addons = recompute_surviving_addons(
        &input,
        &partitioned.removed_ids,
        &partitioned.updated_dates,
        new_nights,
        locked_rate,
    )?;

    // 2. Price newly added items and normalize delta entries.
    let mut requires_host_quote = false;
    let mut normalized_add_by_idx: HashMap<usize, ReservationChangeAddonDelta> =
        HashMap::with_capacity(validated_adds.len());

    for (raw_idx, sel) in partitioned
        .add_raw_indices
        .into_iter()
        .zip(validated_adds.iter())
    {
        let (needs_quote, normalized) = resolve_single_added_addon(
            sel,
            &addons_delta[raw_idx],
            &input,
            new_nights,
            locked_rate,
            &mut calculated_addons,
        )?;
        requires_host_quote |= needs_quote;
        normalized_add_by_idx.insert(raw_idx, normalized);
    }

    let normalized_delta = addons_delta
        .iter()
        .enumerate()
        .map(|(idx, delta)| {
            normalized_add_by_idx
                .remove(&idx)
                .unwrap_or_else(|| delta.clone())
        })
        .collect();

    Ok(ResolvedChangeAddons {
        calculated_addons,
        normalized_delta,
        requires_host_quote,
    })
}

/// Refuses a change quoted as keeping a promo when the booking no longer has it,
/// as an admin's direct edit can remove it between the quote and the approval.
pub fn check_promo_still_attached(
    snapshot: &ReservationChangePricingSnapshot,
    promo_code_id: Option<Uuid>,
) -> Result<()> {
    if snapshot.promo_retained && promo_code_id.is_none() {
        return Err(DbError::BookingNotModifiable(
            "This booking's promo code was removed after the change was quoted. Please request the change again."
                .to_string(),
        ));
    }
    Ok(())
}

/// Host payout context for a booking used when computing a reservation change quote.
#[derive(Debug, Clone)]
pub struct BookingPayoutContext {
    /// Whether the booking's host payout has already been processed or paid.
    pub is_payout_processed: bool,
    /// Exchange rate from the booking currency to the host's default currency.
    pub host_exchange_rate: rust_decimal::Decimal,
    /// Existing pending net payout amount if a `host_payout_ledger` row exists.
    pub existing_net_payout: Option<rust_decimal::Decimal>,
    /// Commission recorded on the `host_payout_ledger` row if one exists. Approval
    /// uses this percentage, so the quote must too.
    pub existing_commission_pct: Option<rust_decimal::Decimal>,
}

/// Retrieves the host payout context (status, exchange rate, and current net payout) for a booking.
#[tracing::instrument(skip(pool))]
pub async fn get_booking_payout_context(
    pool: &PgPool,
    booking_id: Uuid,
    host_id: Uuid,
    booking_currency: &str,
) -> Result<BookingPayoutContext> {
    let existing = sqlx::query!(
        r#"
        SELECT status as "status: DbPayoutStatus", exchange_rate, net_payout_amount, platform_fee_pct
        FROM host_payout_ledger
        WHERE booking_id = $1
        ORDER BY created_at DESC
        LIMIT 1
        "#,
        booking_id
    )
    .fetch_optional(pool)
    .await?;

    if let Some(row) = existing {
        return Ok(BookingPayoutContext {
            is_payout_processed: matches!(
                row.status,
                DbPayoutStatus::Processing | DbPayoutStatus::Paid
            ),
            host_exchange_rate: row.exchange_rate,
            existing_net_payout: Some(row.net_payout_amount),
            existing_commission_pct: Some(row.platform_fee_pct),
        });
    }

    let host_currency = sqlx::query_scalar!(
        r#"SELECT default_currency FROM "user" WHERE id = $1"#,
        host_id
    )
    .fetch_one(pool)
    .await?;

    let host_exchange_rate = crate::exchange_rate::get_rate_pool(
        pool,
        booking_currency,
        &host_currency,
        Utc::now(),
        crate::exchange_rate::RateUse::Settlement,
    )
    .await
    .inspect_err(|e| {
        tracing::error!(
            %booking_id,
            from = booking_currency,
            to = %host_currency,
            error = %e,
            "host payout currency conversion failed"
        )
    })?;

    Ok(BookingPayoutContext {
        is_payout_processed: false,
        host_exchange_rate,
        existing_net_payout: None,
        existing_commission_pct: None,
    })
}

/// Transitions any active pre-approval reservation change requests (`pending`,
/// `pending_host_quote`, `quoted_pending_guest`) whose `expires_at_date <= today_jm`
/// or whose `quote_expires_at <= clock_timestamp()` to `expired`.
/// Optionally scopes the sweep to a single `booking_id`.
#[tracing::instrument(skip(executor))]
pub async fn expire_past_due_change_requests<'e, E>(
    executor: E,
    booking_id: Option<Uuid>,
    today_jm: NaiveDate,
) -> Result<u64>
where
    E: PgExecutor<'e>,
{
    let res = sqlx::query!(
        r#"
        UPDATE reservation_change_request
        SET status = 'expired'::reservation_change_status,
            updated_at = NOW()
        WHERE status IN (
            'pending'::reservation_change_status,
            'pending_host_quote'::reservation_change_status,
            'quoted_pending_guest'::reservation_change_status
        )
          AND (
              expires_at_date <= $1
              OR (
                  status = 'quoted_pending_guest'::reservation_change_status
                  AND quote_expires_at IS NOT NULL
                  AND quote_expires_at <= clock_timestamp()
              )
          )
          AND ($2::uuid IS NULL OR booking_id = $2)
        "#,
        today_jm,
        booking_id
    )
    .execute(executor)
    .await?;

    Ok(res.rows_affected())
}

/// Cancels any active pre-approval change requests (`pending`, `pending_host_quote`,
/// or `quoted_pending_guest`) for `booking_id` when the owning booking is cancelled.
#[tracing::instrument(skip(executor))]
pub async fn cancel_active_change_requests_for_booking<'e, E>(
    executor: E,
    booking_id: Uuid,
) -> Result<u64>
where
    E: PgExecutor<'e>,
{
    let res = sqlx::query!(
        r#"
        UPDATE reservation_change_request
        SET status = 'cancelled'::reservation_change_status,
            updated_at = NOW()
        WHERE booking_id = $1
          AND status IN (
              'pending'::reservation_change_status,
              'pending_host_quote'::reservation_change_status,
              'quoted_pending_guest'::reservation_change_status
          )
        "#,
        booking_id
    )
    .execute(executor)
    .await?;

    Ok(res.rows_affected())
}

/// Expires any active pre-approval change requests (`pending`, `pending_host_quote`,
/// or `quoted_pending_guest`) for `booking_id` when the owning stay completes.
#[tracing::instrument(skip(executor))]
pub async fn expire_active_change_requests_for_booking<'e, E>(
    executor: E,
    booking_id: Uuid,
) -> Result<u64>
where
    E: PgExecutor<'e>,
{
    let res = sqlx::query!(
        r#"
        UPDATE reservation_change_request
        SET status = 'expired'::reservation_change_status,
            updated_at = NOW()
        WHERE booking_id = $1
          AND status IN (
              'pending'::reservation_change_status,
              'pending_host_quote'::reservation_change_status,
              'quoted_pending_guest'::reservation_change_status
          )
        "#,
        booking_id
    )
    .execute(executor)
    .await?;

    Ok(res.rows_affected())
}

/// Retrieves a single `reservation_change_request` row by its primary key.
#[tracing::instrument(skip(executor))]
pub async fn get_change_request_by_id<'e, E>(
    executor: E,
    id: Uuid,
) -> Result<Option<ReservationChangeRequestRow>>
where
    E: PgExecutor<'e>,
{
    let row = sqlx::query_as!(
        ReservationChangeRequestRow,
        r#"
        SELECT
            id,
            booking_id,
            listing_id,
            initiated_by_id,
            initiated_by_role as "initiated_by_role: ChangeInitiatorRole",
            status as "status: ReservationChangeStatus",
            previous_date_from,
            previous_date_to,
            proposed_date_from,
            proposed_date_to,
            previous_number_of_persons,
            proposed_number_of_persons,
            proposed_num_adults,
            proposed_num_children,
            proposed_num_infants,
            proposed_num_pets,
            currency,
            previous_total_price,
            proposed_total_price,
            balance_due,
            previous_net_payout,
            proposed_net_payout,
            host_payout_delta,
            pricing_snapshot as "pricing_snapshot: Json<ReservationChangePricingSnapshot>",
            addons_delta as "addons_delta: Json<Vec<ReservationChangeAddonDelta>>",
            requires_host_quote,
            quote_expires_at,
            settlement_status as "settlement_status: ChangeSettlementStatus",
            gateway_reference,
            reason,
            responder_id,
            response_note,
            responded_at,
            expires_at_date,
            created_at,
            updated_at
        FROM reservation_change_request
        WHERE id = $1
        "#,
        id
    )
    .fetch_optional(executor)
    .await?;

    Ok(row)
}

/// Lists all reservation change requests for a booking (most recent first),
/// lazily expiring any past-due active requests first.
#[tracing::instrument(skip(pool))]
pub async fn list_change_requests_for_booking(
    pool: &PgPool,
    booking_id: Uuid,
    today_jm: NaiveDate,
) -> Result<Vec<ReservationChangeRequestRow>> {
    expire_past_due_change_requests(pool, Some(booking_id), today_jm).await?;

    let rows = sqlx::query_as!(
        ReservationChangeRequestRow,
        r#"
        SELECT
            id,
            booking_id,
            listing_id,
            initiated_by_id,
            initiated_by_role as "initiated_by_role: ChangeInitiatorRole",
            status as "status: ReservationChangeStatus",
            previous_date_from,
            previous_date_to,
            proposed_date_from,
            proposed_date_to,
            previous_number_of_persons,
            proposed_number_of_persons,
            proposed_num_adults,
            proposed_num_children,
            proposed_num_infants,
            proposed_num_pets,
            currency,
            previous_total_price,
            proposed_total_price,
            balance_due,
            previous_net_payout,
            proposed_net_payout,
            host_payout_delta,
            pricing_snapshot as "pricing_snapshot: Json<ReservationChangePricingSnapshot>",
            addons_delta as "addons_delta: Json<Vec<ReservationChangeAddonDelta>>",
            requires_host_quote,
            quote_expires_at,
            settlement_status as "settlement_status: ChangeSettlementStatus",
            gateway_reference,
            reason,
            responder_id,
            response_note,
            responded_at,
            expires_at_date,
            created_at,
            updated_at
        FROM reservation_change_request
        WHERE booking_id = $1
        ORDER BY created_at DESC
        "#,
        booking_id
    )
    .fetch_all(pool)
    .await?;

    Ok(rows)
}

/// Locks and loads `listing` -> `booking` -> `promo_code` (when attached) in strict global order.
async fn lock_listing_booking_promo(
    conn: &mut PgConnection,
    listing_id: Uuid,
    booking_id: Uuid,
) -> Result<Booking> {
    sqlx::query!(
        "SELECT id FROM listing WHERE id = $1 FOR UPDATE",
        listing_id
    )
    .fetch_one(&mut *conn)
    .await?;

    let current_booking = sqlx::query_as!(
        Booking,
        r#"
        SELECT id, confirmation_code, guest_id, listing_id, status as "status: BookingStatus",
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
        FROM booking
        WHERE id = $1
        FOR UPDATE
        "#,
        booking_id
    )
    .fetch_one(&mut *conn)
    .await?;

    if let Some(promo_code_id) = current_booking.promo_code_id {
        crate::promo::lock_code(&mut *conn, promo_code_id).await?;
    }

    Ok(current_booking)
}

/// Locks `booking_addon` rows for `booking_id` in deterministic `ORDER BY id` order,
/// returning them sorted by `(created_at, id)` to match [`crate::addon::get_booking_addons`].
async fn lock_booking_addons_ordered(
    conn: &mut PgConnection,
    booking_id: Uuid,
) -> Result<Vec<BookingAddonSnapshot>> {
    let mut rows = sqlx::query_as!(
        BookingAddonSnapshot,
        r#"
        SELECT
            id,
            booking_id,
            listing_addon_id,
            catalogue_id,
            name,
            pricing_unit AS "pricing_unit: AddonPricingUnit",
            unit_price_listing,
            unit_price_payment,
            quantity,
            nights,
            guests,
            service_date,
            guest_note,
            is_taxable,
            line_subtotal,
            line_tax,
            created_at
        FROM booking_addon
        WHERE booking_id = $1
        ORDER BY id ASC
        FOR UPDATE
        "#,
        booking_id
    )
    .fetch_all(&mut *conn)
    .await?;

    rows.sort_by_key(|r| (r.created_at, r.id));
    Ok(rows)
}

/// Locks `reservation_change_request` row `id` `FOR UPDATE` after upstream locks.
async fn lock_change_request_row(
    conn: &mut PgConnection,
    id: Uuid,
) -> Result<ReservationChangeRequestRow> {
    Ok(sqlx::query_as!(
        ReservationChangeRequestRow,
        r#"
        SELECT
            id,
            booking_id,
            listing_id,
            initiated_by_id,
            initiated_by_role as "initiated_by_role: ChangeInitiatorRole",
            status as "status: ReservationChangeStatus",
            previous_date_from,
            previous_date_to,
            proposed_date_from,
            proposed_date_to,
            previous_number_of_persons,
            proposed_number_of_persons,
            proposed_num_adults,
            proposed_num_children,
            proposed_num_infants,
            proposed_num_pets,
            currency,
            previous_total_price,
            proposed_total_price,
            balance_due,
            previous_net_payout,
            proposed_net_payout,
            host_payout_delta,
            pricing_snapshot as "pricing_snapshot: Json<ReservationChangePricingSnapshot>",
            addons_delta as "addons_delta: Json<Vec<ReservationChangeAddonDelta>>",
            requires_host_quote,
            quote_expires_at,
            settlement_status as "settlement_status: ChangeSettlementStatus",
            gateway_reference,
            reason,
            responder_id,
            response_note,
            responded_at,
            expires_at_date,
            created_at,
            updated_at
        FROM reservation_change_request
        WHERE id = $1
        FOR UPDATE
        "#,
        id
    )
    .fetch_one(&mut *conn)
    .await?)
}

/// Creates a new `pending` (or `pending_host_quote` when `quote_on_request` add-ons
/// are included) reservation change request after acquiring row locks in global order
/// (`listing` -> `booking` -> `promo_code` -> `reservation_change_request` -> `booking_addon`),
/// lazily expiring past-due active requests, verifying `Confirmed` status and unpaid payout,
/// checking date availability, and re-validating any add-on deltas.
#[tracing::instrument(skip(pool, req))]
pub async fn create_change_request(
    pool: &PgPool,
    req: &NewReservationChangeRequest,
    today_jm: NaiveDate,
) -> Result<ReservationChangeRequestRow> {
    let mut tx = pool.begin().await?;

    // Global lock ordering: 1. listing -> 2. booking -> 3. promo_code
    let booking_row = lock_listing_booking_promo(&mut tx, req.listing_id, req.booking_id).await?;

    if booking_row.status != BookingStatus::Confirmed {
        return Err(DbError::BookingNotModifiable(
            "Only confirmed bookings can have their reservation terms modified".to_string(),
        ));
    }

    // 4. Expire past-due active requests on this booking before checking uniqueness
    expire_past_due_change_requests(&mut *tx, Some(req.booking_id), today_jm).await?;

    // 5. Lock existing booking_addon rows in ORDER BY id
    let existing_addons = lock_booking_addons_ordered(&mut tx, req.booking_id).await?;

    // Reject if host payout has already been processed or paid
    let processed_payout = sqlx::query_scalar!(
        r#"
        SELECT COUNT(*)
        FROM host_payout_ledger
        WHERE booking_id = $1
          AND status IN ('processing'::payout_status, 'paid'::payout_status)
        "#,
        req.booking_id
    )
    .fetch_one(&mut *tx)
    .await?
    .unwrap_or(0);

    if processed_payout > 0 {
        return Err(DbError::BookingNotModifiable(
            "Reservation cannot be modified after host payout has been processed".to_string(),
        ));
    }

    let dates_changed = req.proposed_date_from != booking_row.date_from
        || req.proposed_date_to != booking_row.date_to;
    if dates_changed {
        let available = crate::booking::check_availability_excluding(
            &mut *tx,
            req.listing_id,
            req.proposed_date_from,
            req.proposed_date_to,
            req.booking_id,
        )
        .await?;

        if !available {
            return Err(DbError::DateUnavailable);
        }
    }

    // Re-validate add-on delta and service-date bounds atomically under lock when
    // add-on deltas or existing add-ons are present.
    let (normalized_delta, requires_host_quote) =
        if !req.addons_delta.is_empty() || !existing_addons.is_empty() {
            let all_listing_addons =
                crate::addon::list_listing_addons(&mut *tx, req.listing_id, true).await?;
            let resolved = resolve_change_addons(ResolveChangeAddonsInput {
                booking: &booking_row,
                tax_rate: req.pricing_snapshot.tax_rate,
                proposed_date_from: req.proposed_date_from,
                proposed_date_to: req.proposed_date_to,
                proposed_number_of_persons: req.proposed_number_of_persons,
                existing_addons: &existing_addons,
                all_listing_addons: &all_listing_addons,
                addons_delta: &req.addons_delta,
                allow_unquoted_quote_on_request: true,
            })?;
            (
                resolved.normalized_delta,
                req.requires_host_quote || resolved.requires_host_quote,
            )
        } else {
            (req.addons_delta.clone(), req.requires_host_quote)
        };

    let initial_status = if requires_host_quote {
        ReservationChangeStatus::PendingHostQuote
    } else {
        ReservationChangeStatus::Pending
    };

    let id = Uuid::now_v7();
    let insert_res = sqlx::query_as!(
        ReservationChangeRequestRow,
        r#"
        INSERT INTO reservation_change_request (
            id,
            booking_id,
            listing_id,
            initiated_by_id,
            initiated_by_role,
            status,
            previous_date_from,
            previous_date_to,
            proposed_date_from,
            proposed_date_to,
            previous_number_of_persons,
            proposed_number_of_persons,
            proposed_num_adults,
            proposed_num_children,
            proposed_num_infants,
            proposed_num_pets,
            currency,
            previous_total_price,
            proposed_total_price,
            balance_due,
            previous_net_payout,
            proposed_net_payout,
            host_payout_delta,
            pricing_snapshot,
            addons_delta,
            requires_host_quote,
            settlement_status,
            reason,
            expires_at_date
        )
        VALUES (
            $1, $2, $3, $4, $5, $6,
            $7, $8, $9, $10,
            $11, $12, $13, $14, $15, $16,
            $17, $18, $19, $20,
            $21, $22, $23,
            $24, $25, $26, $27, $28, $29
        )
        RETURNING
            id,
            booking_id,
            listing_id,
            initiated_by_id,
            initiated_by_role as "initiated_by_role: ChangeInitiatorRole",
            status as "status: ReservationChangeStatus",
            previous_date_from,
            previous_date_to,
            proposed_date_from,
            proposed_date_to,
            previous_number_of_persons,
            proposed_number_of_persons,
            proposed_num_adults,
            proposed_num_children,
            proposed_num_infants,
            proposed_num_pets,
            currency,
            previous_total_price,
            proposed_total_price,
            balance_due,
            previous_net_payout,
            proposed_net_payout,
            host_payout_delta,
            pricing_snapshot as "pricing_snapshot: Json<ReservationChangePricingSnapshot>",
            addons_delta as "addons_delta: Json<Vec<ReservationChangeAddonDelta>>",
            requires_host_quote,
            quote_expires_at,
            settlement_status as "settlement_status: ChangeSettlementStatus",
            gateway_reference,
            reason,
            responder_id,
            response_note,
            responded_at,
            expires_at_date,
            created_at,
            updated_at
        "#,
        id,
        req.booking_id,
        req.listing_id,
        req.initiated_by_id,
        req.initiated_by_role as ChangeInitiatorRole,
        initial_status as ReservationChangeStatus,
        req.previous_date_from,
        req.previous_date_to,
        req.proposed_date_from,
        req.proposed_date_to,
        req.previous_number_of_persons,
        req.proposed_number_of_persons,
        req.proposed_num_adults,
        req.proposed_num_children,
        req.proposed_num_infants,
        req.proposed_num_pets,
        req.currency,
        req.previous_total_price,
        req.proposed_total_price,
        req.balance_due,
        req.previous_net_payout,
        req.proposed_net_payout,
        req.host_payout_delta,
        Json(&req.pricing_snapshot) as _,
        Json(&normalized_delta) as _,
        requires_host_quote,
        req.settlement_status as ChangeSettlementStatus,
        req.reason.as_deref(),
        req.expires_at_date
    )
    .fetch_one(&mut *tx)
    .await;

    let row = match insert_res {
        Ok(r) => r,
        Err(sqlx::Error::Database(db_err)) if db_err.code().as_deref() == Some("23505") => {
            return Err(DbError::ChangeRequestAlreadyPending);
        }
        Err(e) => return Err(DbError::Sqlx(e)),
    };

    tx.commit().await?;
    Ok(row)
}

/// Parameters for a host or admin quoting `quote_on_request` add-ons on a `pending_host_quote` request.
#[derive(Debug, Clone)]
pub struct QuoteChangeRequestParams<'a> {
    /// Target reservation change request UUID.
    pub id: Uuid,
    /// Owning booking UUID scoped from the route path (prevents cross-booking IDOR).
    pub booking_id: Uuid,
    /// Authenticated host or admin user UUID submitting the quote.
    pub responder_id: Uuid,
    /// Host's per-line quotes or declines for requested `quote_on_request` add-ons.
    pub addon_quotes: &'a [ReservationChangeAddonQuoteInput],
    /// Optional response note from the host or admin.
    pub response_note: Option<&'a str>,
    /// Current calendar date in Jamaica (`UTC-5`).
    pub today_jm: NaiveDate,
}

async fn ensure_payout_not_processed(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    booking_id: Uuid,
) -> Result<()> {
    let processed_payout = sqlx::query_scalar!(
        r#"
        SELECT COUNT(*)
        FROM host_payout_ledger
        WHERE booking_id = $1
          AND status IN ('processing'::payout_status, 'paid'::payout_status)
        "#,
        booking_id
    )
    .fetch_one(&mut **tx)
    .await?
    .unwrap_or(0);

    if processed_payout > 0 {
        return Err(DbError::BookingNotModifiable(
            "Reservation cannot be modified after host payout has been processed".to_string(),
        ));
    }
    Ok(())
}

fn apply_host_addon_quotes(
    addons_delta: &[ReservationChangeAddonDelta],
    all_listing_addons: &[ListingAddonDto],
    addon_quotes: &[ReservationChangeAddonQuoteInput],
) -> Result<Vec<ReservationChangeAddonDelta>> {
    let mut quote_map: HashMap<Uuid, Option<Decimal>> = HashMap::with_capacity(addon_quotes.len());
    for entry in addon_quotes {
        if quote_map.contains_key(&entry.listing_addon_id) {
            return Err(DbError::AddonValidation(
                AddonValidationError::DuplicateAddon(entry.listing_addon_id),
            ));
        }
        quote_map.insert(entry.listing_addon_id, entry.validated_unit_price()?);
    }

    let mut quote_addon_ids: HashSet<Uuid> = HashSet::new();
    let mut updated_delta = addons_delta.to_vec();
    for delta in &mut updated_delta {
        if let ReservationChangeAddonDelta::Add {
            listing_addon_id,
            quoted_unit_price,
            declined,
            ..
        } = delta
        {
            let is_quote_unit = all_listing_addons
                .iter()
                .find(|a| a.id == *listing_addon_id)
                .is_some_and(|a| a.pricing_unit.is_quote_on_request());
            if is_quote_unit {
                quote_addon_ids.insert(*listing_addon_id);
                let host_price =
                    quote_map
                        .get(listing_addon_id)
                        .ok_or(DbError::AddonValidation(
                            AddonValidationError::QuoteRequired(*listing_addon_id),
                        ))?;
                *quoted_unit_price = *host_price;
                *declined = host_price.is_none();
            }
        }
    }

    for supplied_id in quote_map.keys() {
        if !quote_addon_ids.contains(supplied_id) {
            return Err(DbError::AddonValidation(AddonValidationError::Unavailable(
                *supplied_id,
            )));
        }
    }

    Ok(updated_delta)
}

fn resolve_change_tax_rate(
    base_snap: &ReservationChangePricingSnapshot,
    booking_tax_rate: Decimal,
    country: &str,
) -> Decimal {
    if base_snap.tax_rate > Decimal::ZERO {
        base_snap.tax_rate
    } else if booking_tax_rate > Decimal::ZERO {
        booking_tax_rate
    } else {
        common::reference::SupportedCountry::tax_rate_for(country)
    }
}

async fn resolve_host_payout_rate(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    booking_id: Uuid,
    booking_currency: &str,
    owner_id: Uuid,
    listing_commission_pct: Decimal,
) -> Result<(Decimal, Decimal)> {
    let existing_ledger = sqlx::query!(
        r#"
        SELECT exchange_rate, platform_fee_pct
        FROM host_payout_ledger
        WHERE booking_id = $1
        ORDER BY created_at DESC
        LIMIT 1
        "#,
        booking_id
    )
    .fetch_optional(&mut **tx)
    .await?;

    if let Some(row) = existing_ledger {
        return Ok((row.exchange_rate, row.platform_fee_pct));
    }

    let host_currency = sqlx::query_scalar!(
        r#"SELECT default_currency FROM "user" WHERE id = $1"#,
        owner_id
    )
    .fetch_one(&mut **tx)
    .await?;
    let rate = crate::exchange_rate::get_rate(
        tx,
        booking_currency,
        &host_currency,
        Utc::now(),
        crate::exchange_rate::RateUse::Settlement,
    )
    .await?;
    Ok((rate, listing_commission_pct))
}

fn compute_change_quote_expiration(
    proposed_date_from: NaiveDate,
    proposed_date_to: NaiveDate,
) -> Result<chrono::DateTime<Utc>> {
    let now = Utc::now();
    let check_in_utc = common::availability::jamaica_midnight_utc(proposed_date_from);
    let cap_utc = if check_in_utc > now {
        check_in_utc
    } else {
        common::availability::jamaica_midnight_utc(proposed_date_to)
    };
    let quote_expires_at = (now + Duration::hours(48)).min(cap_utc);
    if quote_expires_at <= now {
        return Err(DbError::BookingNotModifiable(
            "Quote window has already elapsed before check-in".to_string(),
        ));
    }
    Ok(quote_expires_at)
}

struct LockedQuoteContext {
    listing_user_id: Uuid,
    listing_country: String,
    listing_commission_pct: Decimal,
    current_booking: Booking,
    req_row: ReservationChangeRequestRow,
    existing_addons: Vec<BookingAddonSnapshot>,
}

enum QuoteValidation {
    Ready,
    Expired,
}

struct QuotedChangePricing {
    total_price: Decimal,
    balance_due: Decimal,
    proposed_net_payout: Decimal,
    host_payout_delta: Decimal,
    settlement_status: ChangeSettlementStatus,
    updated_snapshot: ReservationChangePricingSnapshot,
    normalized_delta: Vec<ReservationChangeAddonDelta>,
    quote_expires_at: chrono::DateTime<Utc>,
}

async fn lock_quote_change_entities(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    params: &QuoteChangeRequestParams<'_>,
) -> Result<LockedQuoteContext> {
    let ids = sqlx::query!(
        "SELECT booking_id, listing_id FROM reservation_change_request WHERE id = $1",
        params.id
    )
    .fetch_optional(&mut **tx)
    .await?
    .filter(|row| row.booking_id == params.booking_id)
    .ok_or(DbError::Sqlx(sqlx::Error::RowNotFound))?;

    // Global lock ordering: 1. listing -> 2. booking -> 3. promo_code -> 4. reservation_change_request -> 5. booking_addon
    let listing_row = sqlx::query!(
        "SELECT id, user_id, country, commission_pct FROM listing WHERE id = $1 FOR UPDATE",
        ids.listing_id
    )
    .fetch_one(&mut **tx)
    .await?;

    let current_booking = sqlx::query_as!(
        Booking,
        r#"
        SELECT id, confirmation_code, guest_id, listing_id, status as "status: BookingStatus",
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
        FROM booking
        WHERE id = $1
        FOR UPDATE
        "#,
        ids.booking_id
    )
    .fetch_one(&mut **tx)
    .await?;

    if let Some(promo_code_id) = current_booking.promo_code_id {
        crate::promo::lock_code(tx, promo_code_id).await?;
    }

    let req_row = lock_change_request_row(tx, params.id).await?;
    if req_row.booking_id != params.booking_id {
        return Err(DbError::Sqlx(sqlx::Error::RowNotFound));
    }

    let existing_addons = lock_booking_addons_ordered(tx, current_booking.id).await?;

    Ok(LockedQuoteContext {
        listing_user_id: listing_row.user_id,
        listing_country: listing_row.country,
        listing_commission_pct: listing_row.commission_pct,
        current_booking,
        req_row,
        existing_addons,
    })
}

async fn validate_quote_change_context(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    ctx: &LockedQuoteContext,
    today_jm: NaiveDate,
) -> Result<QuoteValidation> {
    if ctx.req_row.status == ReservationChangeStatus::PendingHostQuote
        && ctx.req_row.expires_at_date <= today_jm
    {
        expire_past_due_change_requests(&mut **tx, Some(ctx.req_row.booking_id), today_jm).await?;
        return Ok(QuoteValidation::Expired);
    }

    if ctx.req_row.status != ReservationChangeStatus::PendingHostQuote {
        return Err(DbError::BookingNotModifiable(
            "Only change requests awaiting a host quote can be quoted".to_string(),
        ));
    }

    if ctx.current_booking.status != BookingStatus::Confirmed {
        return Err(DbError::BookingNotModifiable(
            "Only confirmed bookings can be modified".to_string(),
        ));
    }

    ensure_payout_not_processed(tx, ctx.current_booking.id).await?;
    check_promo_still_attached(
        &ctx.req_row.pricing_snapshot.0,
        ctx.current_booking.promo_code_id,
    )?;

    Ok(QuoteValidation::Ready)
}

async fn compute_quoted_change_pricing(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    ctx: &LockedQuoteContext,
    addon_quotes: &[ReservationChangeAddonQuoteInput],
) -> Result<QuotedChangePricing> {
    let base_snap = &ctx.req_row.pricing_snapshot.0;
    let all_listing_addons =
        crate::addon::list_listing_addons(&mut **tx, ctx.current_booking.listing_id, true).await?;
    let updated_delta = apply_host_addon_quotes(
        &ctx.req_row.addons_delta.0,
        &all_listing_addons,
        addon_quotes,
    )?;

    let tax_rate = resolve_change_tax_rate(
        base_snap,
        ctx.current_booking.tax_rate,
        &ctx.listing_country,
    );
    let resolved = resolve_change_addons(ResolveChangeAddonsInput {
        booking: &ctx.current_booking,
        tax_rate,
        proposed_date_from: ctx.req_row.proposed_date_from,
        proposed_date_to: ctx.req_row.proposed_date_to,
        proposed_number_of_persons: ctx.req_row.proposed_number_of_persons,
        existing_addons: &ctx.existing_addons,
        all_listing_addons: &all_listing_addons,
        addons_delta: &updated_delta,
        allow_unquoted_quote_on_request: false,
    })?;

    let calculator = BookingCalculator::with_subtotal(
        base_snap.daily_rate,
        base_snap.total_days,
        base_snap.discounted_subtotal,
    )
    .apply_discounts(None, None)
    .with_fees(Some(base_snap.cleaning_net), Some(base_snap.damage_deposit))
    .apply_early_bird(None)
    .apply_promo(None)
    .apply_taxes_with_addons(tax_rate, resolved.calculated_addons)
    .finalize();

    if !fits_booking_columns(&calculator) {
        return Err(DbError::AddonValidation(
            AddonValidationError::AmountOverflow,
        ));
    }

    let (host_exchange_rate, commission_pct) = resolve_host_payout_rate(
        tx,
        ctx.current_booking.id,
        &ctx.current_booking.currency,
        ctx.listing_user_id,
        ctx.listing_commission_pct,
    )
    .await?;

    let host_gross_amount = common::pricing::host_gross_with_addons(
        base_snap.discounted_subtotal,
        base_snap.cleaning_net,
        calculator.addons_subtotal,
        host_exchange_rate,
    );
    let (host_platform_fee_amount, proposed_net_payout) =
        common::pricing::calculate_host_payout(host_gross_amount, commission_pct, Decimal::ZERO);
    let host_payout_delta = proposed_net_payout - ctx.req_row.previous_net_payout;
    let balance_due = calculator.total_price - ctx.current_booking.total_price;
    let settlement_status = if balance_due > Decimal::ZERO {
        ChangeSettlementStatus::PendingCharge
    } else if balance_due < Decimal::ZERO {
        ChangeSettlementStatus::PendingRefund
    } else {
        ChangeSettlementStatus::NotRequired
    };

    let mut updated_snapshot = base_snap.clone();
    updated_snapshot.tax_value = calculator.tax_value;
    updated_snapshot.addons_subtotal = calculator.addons_subtotal;
    updated_snapshot.taxable_addons_subtotal = calculator.taxable_addons_subtotal;
    updated_snapshot.addons = calculator.addons;
    updated_snapshot.total_price = calculator.total_price;
    updated_snapshot.host_gross_amount = host_gross_amount;
    updated_snapshot.host_platform_fee_amount = host_platform_fee_amount;
    updated_snapshot.host_net_payout_amount = proposed_net_payout;

    let quote_expires_at = compute_change_quote_expiration(
        ctx.req_row.proposed_date_from,
        ctx.req_row.proposed_date_to,
    )?;

    Ok(QuotedChangePricing {
        total_price: calculator.total_price,
        balance_due,
        proposed_net_payout,
        host_payout_delta,
        settlement_status,
        updated_snapshot,
        normalized_delta: resolved.normalized_delta,
        quote_expires_at,
    })
}

/// Host or admin prices `quote_on_request` add-ons on a `pending_host_quote` change request,
/// computing the updated totals, balance due, host payout delta, and `quote_expires_at`,
/// and transitioning the request to `quoted_pending_guest`.
#[tracing::instrument(skip(pool, params))]
pub async fn quote_change_request(
    pool: &PgPool,
    params: &QuoteChangeRequestParams<'_>,
) -> Result<ReservationChangeRequestRow> {
    let mut tx = pool.begin().await?;
    let ctx = lock_quote_change_entities(&mut tx, params).await?;

    if matches!(
        validate_quote_change_context(&mut tx, &ctx, params.today_jm).await?,
        QuoteValidation::Expired
    ) {
        tx.commit().await?;
        return Err(DbError::BookingNotModifiable(
            "Reservation change request has expired".to_string(),
        ));
    }

    let priced = compute_quoted_change_pricing(&mut tx, &ctx, params.addon_quotes).await?;

    let updated_row = sqlx::query_as!(
        ReservationChangeRequestRow,
        r#"
        UPDATE reservation_change_request
        SET status = 'quoted_pending_guest'::reservation_change_status,
            proposed_total_price = $2,
            balance_due = $3,
            proposed_net_payout = $4,
            host_payout_delta = $5,
            pricing_snapshot = $6,
            addons_delta = $7,
            settlement_status = $8,
            responder_id = $9,
            response_note = $10,
            responded_at = NOW(),
            quote_expires_at = $11,
            updated_at = NOW()
        WHERE id = $1 AND status = 'pending_host_quote'::reservation_change_status
        RETURNING
            id,
            booking_id,
            listing_id,
            initiated_by_id,
            initiated_by_role as "initiated_by_role: ChangeInitiatorRole",
            status as "status: ReservationChangeStatus",
            previous_date_from,
            previous_date_to,
            proposed_date_from,
            proposed_date_to,
            previous_number_of_persons,
            proposed_number_of_persons,
            proposed_num_adults,
            proposed_num_children,
            proposed_num_infants,
            proposed_num_pets,
            currency,
            previous_total_price,
            proposed_total_price,
            balance_due,
            previous_net_payout,
            proposed_net_payout,
            host_payout_delta,
            pricing_snapshot as "pricing_snapshot: Json<ReservationChangePricingSnapshot>",
            addons_delta as "addons_delta: Json<Vec<ReservationChangeAddonDelta>>",
            requires_host_quote,
            quote_expires_at,
            settlement_status as "settlement_status: ChangeSettlementStatus",
            gateway_reference,
            reason,
            responder_id,
            response_note,
            responded_at,
            expires_at_date,
            created_at,
            updated_at
        "#,
        params.id,
        priced.total_price,
        priced.balance_due,
        priced.proposed_net_payout,
        priced.host_payout_delta,
        Json(&priced.updated_snapshot) as _,
        Json(&priced.normalized_delta) as _,
        priced.settlement_status as ChangeSettlementStatus,
        params.responder_id,
        params.response_note,
        priced.quote_expires_at
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        DbError::BookingNotModifiable(
            "Only change requests awaiting a host quote can be quoted".to_string(),
        )
    })?;

    tx.commit().await?;
    Ok(updated_row)
}

/// Declines an active reservation change request (`pending`, `pending_host_quote`, or
/// `quoted_pending_guest`) on behalf of the counterparty.
#[tracing::instrument(skip(pool))]
pub async fn decline_change_request(
    pool: &PgPool,
    id: Uuid,
    responder_id: Uuid,
    response_note: Option<&str>,
    today_jm: NaiveDate,
) -> Result<ReservationChangeRequestRow> {
    let mut tx = pool.begin().await?;

    let ids = sqlx::query!(
        "SELECT booking_id, listing_id FROM reservation_change_request WHERE id = $1",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(DbError::Sqlx(sqlx::Error::RowNotFound))?;

    let _ = lock_listing_booking_promo(&mut tx, ids.listing_id, ids.booking_id).await?;
    let existing = lock_change_request_row(&mut tx, id).await?;

    let is_quote_expired = existing.status == ReservationChangeStatus::QuotedPendingGuest
        && existing
            .quote_expires_at
            .is_some_and(|exp| exp <= Utc::now());

    if existing.status.is_active() && (existing.expires_at_date <= today_jm || is_quote_expired) {
        expire_past_due_change_requests(&mut *tx, Some(existing.booking_id), today_jm).await?;
        tx.commit().await?;
        return Err(DbError::BookingNotModifiable(
            "Reservation change request has expired".to_string(),
        ));
    }

    if !existing.status.is_active() {
        return Err(DbError::BookingNotModifiable(
            "Only active reservation change requests can be declined".to_string(),
        ));
    }

    let row = sqlx::query_as!(
        ReservationChangeRequestRow,
        r#"
        UPDATE reservation_change_request
        SET status = 'declined'::reservation_change_status,
            responder_id = $2,
            response_note = $3,
            responded_at = NOW(),
            updated_at = NOW()
        WHERE id = $1
          AND status IN (
              'pending'::reservation_change_status,
              'pending_host_quote'::reservation_change_status,
              'quoted_pending_guest'::reservation_change_status
          )
        RETURNING
            id,
            booking_id,
            listing_id,
            initiated_by_id,
            initiated_by_role as "initiated_by_role: ChangeInitiatorRole",
            status as "status: ReservationChangeStatus",
            previous_date_from,
            previous_date_to,
            proposed_date_from,
            proposed_date_to,
            previous_number_of_persons,
            proposed_number_of_persons,
            proposed_num_adults,
            proposed_num_children,
            proposed_num_infants,
            proposed_num_pets,
            currency,
            previous_total_price,
            proposed_total_price,
            balance_due,
            previous_net_payout,
            proposed_net_payout,
            host_payout_delta,
            pricing_snapshot as "pricing_snapshot: Json<ReservationChangePricingSnapshot>",
            addons_delta as "addons_delta: Json<Vec<ReservationChangeAddonDelta>>",
            requires_host_quote,
            quote_expires_at,
            settlement_status as "settlement_status: ChangeSettlementStatus",
            gateway_reference,
            reason,
            responder_id,
            response_note,
            responded_at,
            expires_at_date,
            created_at,
            updated_at
        "#,
        id,
        responder_id,
        response_note
    )
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(row)
}

/// Cancels (withdraws) an active reservation change request (`pending`, `pending_host_quote`,
/// or `quoted_pending_guest`) on behalf of the initiator or an admin.
#[tracing::instrument(skip(pool))]
pub async fn cancel_change_request(
    pool: &PgPool,
    id: Uuid,
    actor_id: Uuid,
    is_admin: bool,
    today_jm: NaiveDate,
) -> Result<ReservationChangeRequestRow> {
    let mut tx = pool.begin().await?;

    let ids = sqlx::query!(
        "SELECT booking_id, listing_id FROM reservation_change_request WHERE id = $1",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(DbError::Sqlx(sqlx::Error::RowNotFound))?;

    let _ = lock_listing_booking_promo(&mut tx, ids.listing_id, ids.booking_id).await?;
    let existing = lock_change_request_row(&mut tx, id).await?;

    let is_quote_expired = existing.status == ReservationChangeStatus::QuotedPendingGuest
        && existing
            .quote_expires_at
            .is_some_and(|exp| exp <= Utc::now());

    if existing.status.is_active() && (existing.expires_at_date <= today_jm || is_quote_expired) {
        expire_past_due_change_requests(&mut *tx, Some(existing.booking_id), today_jm).await?;
        tx.commit().await?;
        return Err(DbError::BookingNotModifiable(
            "Reservation change request has expired".to_string(),
        ));
    }

    if !existing.status.is_active() {
        return Err(DbError::BookingNotModifiable(
            "Only active reservation change requests can be cancelled".to_string(),
        ));
    }

    if !is_admin && existing.initiated_by_id != actor_id {
        return Err(DbError::BookingNotModifiable(
            "Only the initiator or an administrator can cancel an active change request"
                .to_string(),
        ));
    }

    let row = sqlx::query_as!(
        ReservationChangeRequestRow,
        r#"
        UPDATE reservation_change_request
        SET status = 'cancelled'::reservation_change_status,
            updated_at = NOW()
        WHERE id = $1
          AND status IN (
              'pending'::reservation_change_status,
              'pending_host_quote'::reservation_change_status,
              'quoted_pending_guest'::reservation_change_status
          )
        RETURNING
            id,
            booking_id,
            listing_id,
            initiated_by_id,
            initiated_by_role as "initiated_by_role: ChangeInitiatorRole",
            status as "status: ReservationChangeStatus",
            previous_date_from,
            previous_date_to,
            proposed_date_from,
            proposed_date_to,
            previous_number_of_persons,
            proposed_number_of_persons,
            proposed_num_adults,
            proposed_num_children,
            proposed_num_infants,
            proposed_num_pets,
            currency,
            previous_total_price,
            proposed_total_price,
            balance_due,
            previous_net_payout,
            proposed_net_payout,
            host_payout_delta,
            pricing_snapshot as "pricing_snapshot: Json<ReservationChangePricingSnapshot>",
            addons_delta as "addons_delta: Json<Vec<ReservationChangeAddonDelta>>",
            requires_host_quote,
            quote_expires_at,
            settlement_status as "settlement_status: ChangeSettlementStatus",
            gateway_reference,
            reason,
            responder_id,
            response_note,
            responded_at,
            expires_at_date,
            created_at,
            updated_at
        "#,
        id
    )
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(row)
}

/// Records that payment settlement failed on an active change request without altering its status.
#[tracing::instrument(skip(pool))]
pub async fn record_failed_settlement(pool: &PgPool, id: Uuid) -> Result<()> {
    sqlx::query!(
        r#"
        UPDATE reservation_change_request
        SET settlement_status = 'failed'::change_settlement_status,
            updated_at = NOW()
        WHERE id = $1
          AND status IN (
              'pending'::reservation_change_status,
              'quoted_pending_guest'::reservation_change_status
          )
        "#,
        id
    )
    .execute(pool)
    .await?;

    Ok(())
}

/// Parameters for atomically approving a `pending` reservation change request.
#[derive(Debug, Clone)]
pub struct ApproveChangeRequestParams<'a> {
    /// Target reservation change request UUID.
    pub id: Uuid,
    /// Authenticated counterparty or Admin user UUID approving the request.
    pub responder_id: Uuid,
    /// Optional response note from the responder.
    pub response_note: Option<&'a str>,
    /// Final settlement status (`charged`, `refunded`, or `not_required`).
    pub settlement_status: ChangeSettlementStatus,
    /// Optional payment gateway reference string.
    pub gateway_reference: Option<&'a str>,
    /// Statutory supplier metadata for issuing the revised payment receipt.
    pub supplier: &'a SupplierInfo,
    /// Current calendar date in Jamaica (`UTC-5`).
    pub today_jm: NaiveDate,
}

/// Parameters for a guest atomically accepting and settling a `quoted_pending_guest` change request.
#[derive(Debug, Clone)]
pub struct AcceptQuotedChangeRequestParams<'a> {
    /// Target reservation change request UUID.
    pub id: Uuid,
    /// Owning booking UUID scoped from the route path.
    pub booking_id: Uuid,
    /// Authenticated booking guest UUID accepting the quote.
    pub guest_id: Uuid,
    /// Optional response note from the guest.
    pub response_note: Option<&'a str>,
    /// Statutory supplier metadata for issuing the revised payment receipt.
    pub supplier: &'a SupplierInfo,
    /// Current calendar date in Jamaica (`UTC-5`).
    pub today_jm: NaiveDate,
}

/// Outcome of accepting and settling a `quoted_pending_guest` reservation change request.
#[derive(Debug)]
pub enum AcceptQuotedError {
    /// Database, authorization/not-found, or state-machine error.
    Db(DbError),
    /// Payment gateway settlement failed with an actionable error message.
    SettlementFailed(String),
}

impl From<DbError> for AcceptQuotedError {
    fn from(err: DbError) -> Self {
        Self::Db(err)
    }
}

impl From<sqlx::Error> for AcceptQuotedError {
    fn from(err: sqlx::Error) -> Self {
        Self::Db(DbError::Sqlx(err))
    }
}

struct ApplyApprovedChangeContext<'a> {
    current_booking: &'a Booking,
    req_row: &'a ReservationChangeRequestRow,
    existing_addons: &'a [BookingAddonSnapshot],
    expected_status: ReservationChangeStatus,
    responder_id: Uuid,
    response_note: Option<&'a str>,
    settlement_status: ChangeSettlementStatus,
    gateway_reference: Option<&'a str>,
    supplier: &'a SupplierInfo,
    history_reason: &'a str,
    turnover_caller: &'a str,
}

/// Shared application helper for both `approve_change_request` (2-step `pending`) and
/// `accept_quoted_change_request` (3-step `quoted_pending_guest`).
///
/// Updates `booking` and `booking_addon` rows **before** calling `record_booking_history`,
/// then issues the revised payment receipt, reprices any pending payout ledger entry,
/// transitions `reservation_change_request` atomically from `expected_status` to `approved`,
/// and reconciles turnovers.
async fn apply_approved_change_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    ctx: ApplyApprovedChangeContext<'_>,
) -> Result<(ReservationChangeRequestRow, Booking)> {
    let current_booking = ctx.current_booking;
    let req_row = ctx.req_row;
    let existing_addons = ctx.existing_addons;
    let expected_status = ctx.expected_status;
    let responder_id = ctx.responder_id;
    let response_note = ctx.response_note;
    let settlement_status = ctx.settlement_status;
    let gateway_reference = ctx.gateway_reference;
    let supplier = ctx.supplier;
    let history_reason = ctx.history_reason;
    let turnover_caller = ctx.turnover_caller;
    let mut updated_metadata = current_booking.metadata.0.clone();
    updated_metadata.num_adults = req_row.proposed_num_adults.max(1) as u32;
    updated_metadata.num_children = req_row.proposed_num_children.max(0) as u32;
    updated_metadata.num_infants = req_row.proposed_num_infants.max(0) as u32;
    updated_metadata.num_pets = req_row.proposed_num_pets.max(0) as u32;

    let snap = &req_row.pricing_snapshot.0;
    check_promo_still_attached(snap, current_booking.promo_code_id)?;

    let updated_booking = sqlx::query_as!(
        Booking,
        r#"
        UPDATE booking
        SET date_from = $1,
            date_to = $2,
            number_of_persons = $3,
            metadata = $4,
            daily_rate = $5,
            total_days = $6,
            sub_total_price = $7,
            discount_value = $8,
            tax_value = $9,
            fee_breakdown = $10,
            total_price = $11,
            cleaning_fee = $12,
            damage_deposit = $13,
            platform_fee = $14,
            tax_rate = $15,
            updated_at = $16,
            promo_code_id = CASE WHEN $18 THEN promo_code_id ELSE NULL END,
            promo_terms = CASE WHEN $18 THEN promo_terms ELSE NULL END,
            promo_stay_discount = $19,
            promo_cleaning_discount = $20,
            addons_subtotal = $21,
            taxable_addons_subtotal = $22,
            early_bird_rule_id = $23,
            early_bird_terms = $24,
            early_bird_discount = $25
        WHERE id = $17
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
        req_row.proposed_date_from,
        req_row.proposed_date_to,
        req_row.proposed_number_of_persons,
        Json(&updated_metadata) as _,
        snap.daily_rate,
        snap.total_days,
        snap.sub_total_price,
        snap.discount_value,
        snap.tax_value,
        Json(&snap.fee_breakdown) as _,
        snap.total_price,
        snap.cleaning_fee,
        snap.damage_deposit,
        snap.platform_fee,
        snap.tax_rate,
        Utc::now(),
        current_booking.id,
        snap.promo_retained,
        snap.promo_stay_discount,
        snap.promo_cleaning_discount,
        snap.addons_subtotal,
        snap.taxable_addons_subtotal,
        snap.early_bird.as_ref().map(|terms| terms.rule_id),
        snap.early_bird.as_ref().map(Json) as _,
        snap.early_bird_discount
    )
    .fetch_one(&mut **tx)
    .await?;

    if !snap.promo_retained && current_booking.promo_code_id.is_some() {
        crate::promo::release_redemption(tx, current_booking.id).await?;
    }

    // Update booking_addon rows BEFORE record_booking_history so history.addons_snapshot is accurate.
    let removed_ids: HashSet<Uuid> = req_row
        .addons_delta
        .0
        .iter()
        .filter_map(|delta| match delta {
            ReservationChangeAddonDelta::Remove { booking_addon_id } => Some(*booking_addon_id),
            _ => None,
        })
        .collect();

    if !removed_ids.is_empty() {
        let ids_vec: Vec<Uuid> = removed_ids.iter().copied().collect();
        sqlx::query!(
            r#"
            DELETE FROM booking_addon
            WHERE booking_id = $1 AND id = ANY($2)
            "#,
            current_booking.id,
            &ids_vec
        )
        .execute(&mut **tx)
        .await?;
    }

    let surviving_existing: Vec<&BookingAddonSnapshot> = existing_addons
        .iter()
        .filter(|a| !removed_ids.contains(&a.id))
        .collect();

    if !snap.addons.is_empty() {
        let update_count = surviving_existing.len().min(snap.addons.len());
        for (existing_row, target_line) in surviving_existing
            .iter()
            .zip(snap.addons.iter())
            .take(update_count)
        {
            sqlx::query!(
                r#"
                UPDATE booking_addon
                SET unit_price_payment = $2,
                    nights = $3,
                    guests = $4,
                    service_date = $5,
                    line_subtotal = $6,
                    line_tax = $7
                WHERE id = $1
                "#,
                existing_row.id,
                target_line.unit_price_payment,
                target_line.nights,
                target_line.guests,
                target_line.service_date,
                target_line.line_subtotal,
                target_line.line_tax
            )
            .execute(&mut **tx)
            .await?;
        }

        if snap.addons.len() > update_count {
            crate::addon::insert_booking_addons(
                tx,
                current_booking.id,
                &snap.addons[update_count..],
            )
            .await?;
        }
    }

    let history_id = crate::booking::record_booking_history(
        tx,
        &updated_booking,
        history_reason,
        Some(responder_id),
    )
    .await?;

    crate::tax_document::issue_payment_receipt(tx, &updated_booking, supplier, Some(history_id))
        .await?;

    // Recalculated rather than copied from the snapshot, so a request quoted
    // under an earlier formula can't write that formula back to the ledger.
    // `reprice_pending_payout` loads `booking.addons_subtotal` via `host_gross_with_addons`.
    crate::payout_ledger::reprice_pending_payout(
        tx,
        updated_booking.id,
        updated_booking.accommodation_net(),
        updated_booking.cleaning_net(),
        updated_booking.promo_stay_discount + updated_booking.promo_cleaning_discount,
        updated_booking.early_bird_discount,
    )
    .await?;

    let updated_req = sqlx::query_as!(
        ReservationChangeRequestRow,
        r#"
        UPDATE reservation_change_request
        SET status = 'approved'::reservation_change_status,
            settlement_status = $2,
            gateway_reference = $3,
            responder_id = $4,
            response_note = $5,
            responded_at = NOW(),
            updated_at = NOW()
        WHERE id = $1 AND status = $6
        RETURNING
            id,
            booking_id,
            listing_id,
            initiated_by_id,
            initiated_by_role as "initiated_by_role: ChangeInitiatorRole",
            status as "status: ReservationChangeStatus",
            previous_date_from,
            previous_date_to,
            proposed_date_from,
            proposed_date_to,
            previous_number_of_persons,
            proposed_number_of_persons,
            proposed_num_adults,
            proposed_num_children,
            proposed_num_infants,
            proposed_num_pets,
            currency,
            previous_total_price,
            proposed_total_price,
            balance_due,
            previous_net_payout,
            proposed_net_payout,
            host_payout_delta,
            pricing_snapshot as "pricing_snapshot: Json<ReservationChangePricingSnapshot>",
            addons_delta as "addons_delta: Json<Vec<ReservationChangeAddonDelta>>",
            requires_host_quote,
            quote_expires_at,
            settlement_status as "settlement_status: ChangeSettlementStatus",
            gateway_reference,
            reason,
            responder_id,
            response_note,
            responded_at,
            expires_at_date,
            created_at,
            updated_at
        "#,
        req_row.id,
        settlement_status as ChangeSettlementStatus,
        gateway_reference,
        responder_id,
        response_note,
        expected_status as ReservationChangeStatus
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| {
        DbError::BookingNotModifiable(
            "Reservation change request state changed concurrently".to_string(),
        )
    })?;

    crate::turnover::reconcile_for_booking_conn(tx, updated_booking.id, turnover_caller).await?;

    Ok((updated_req, updated_booking))
}

/// Atomically approves a `pending` reservation change request under the global lock hierarchy
/// (`listing` -> `booking` -> `promo_code` -> `reservation_change_request` -> `booking_addon`),
/// updating `booking` and `booking_addon` before `booking_history`, superseding and issuing a
/// revised `tax_document`, updating the `pending` `host_payout_ledger` entry, and marking the
/// change request `approved`.
#[tracing::instrument(skip(pool, params))]
pub async fn approve_change_request(
    pool: &PgPool,
    params: &ApproveChangeRequestParams<'_>,
) -> Result<(ReservationChangeRequestRow, Booking)> {
    let mut tx = pool.begin().await?;

    // Lookup IDs first so we can acquire locks in strict global order:
    // 1. listing -> 2. booking -> 3. promo_code -> 4. reservation_change_request -> 5. booking_addon
    let ids = sqlx::query!(
        "SELECT booking_id, listing_id FROM reservation_change_request WHERE id = $1",
        params.id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(DbError::Sqlx(sqlx::Error::RowNotFound))?;

    let current_booking =
        lock_listing_booking_promo(&mut tx, ids.listing_id, ids.booking_id).await?;
    let req_row = lock_change_request_row(&mut tx, params.id).await?;
    let existing_addons = lock_booking_addons_ordered(&mut tx, current_booking.id).await?;

    if req_row.status == ReservationChangeStatus::Pending
        && req_row.expires_at_date <= params.today_jm
    {
        expire_past_due_change_requests(&mut *tx, Some(req_row.booking_id), params.today_jm)
            .await?;
        tx.commit().await?;
        return Err(DbError::BookingNotModifiable(
            "Reservation change request has expired".to_string(),
        ));
    }

    if req_row.status != ReservationChangeStatus::Pending {
        return Err(DbError::BookingNotModifiable(
            "Only pending reservation change requests can be approved".to_string(),
        ));
    }

    if current_booking.status != BookingStatus::Confirmed {
        return Err(DbError::BookingNotModifiable(
            "Only confirmed bookings can be modified".to_string(),
        ));
    }

    common::pricing::validate_reservation_change_dates(
        current_booking.date_from,
        current_booking.date_to,
        req_row.proposed_date_from,
        req_row.proposed_date_to,
        params.today_jm,
    )
    .map_err(|e| DbError::BookingNotModifiable(e.to_string()))?;

    // Verify host payout has not been processed/paid
    let processed_payout = sqlx::query_scalar!(
        r#"
        SELECT COUNT(*)
        FROM host_payout_ledger
        WHERE booking_id = $1
          AND status IN ('processing'::payout_status, 'paid'::payout_status)
        "#,
        current_booking.id
    )
    .fetch_one(&mut *tx)
    .await?
    .unwrap_or(0);

    if processed_payout > 0 {
        return Err(DbError::BookingNotModifiable(
            "Reservation cannot be modified after host payout has been processed".to_string(),
        ));
    }

    // Re-verify date availability under the listing lock
    let dates_changed = req_row.proposed_date_from != current_booking.date_from
        || req_row.proposed_date_to != current_booking.date_to;
    if dates_changed {
        let available = crate::booking::check_availability_excluding(
            &mut *tx,
            current_booking.listing_id,
            req_row.proposed_date_from,
            req_row.proposed_date_to,
            current_booking.id,
        )
        .await?;

        if !available {
            return Err(DbError::DateUnavailable);
        }
    }

    let result = apply_approved_change_tx(
        &mut tx,
        ApplyApprovedChangeContext {
            current_booking: &current_booking,
            req_row: &req_row,
            existing_addons: &existing_addons,
            expected_status: ReservationChangeStatus::Pending,
            responder_id: params.responder_id,
            response_note: params.response_note,
            settlement_status: params.settlement_status,
            gateway_reference: params.gateway_reference,
            supplier: params.supplier,
            history_reason: "Approved reservation change request",
            turnover_caller: "reservation_change::approve_change_request",
        },
    )
    .await?;

    tx.commit().await?;
    Ok(result)
}

enum AcceptPrecondition {
    Ready,
    ExpiredQuote,
}

async fn validate_accept_quoted_preconditions(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    req_row: &ReservationChangeRequestRow,
    current_booking: &Booking,
    today_jm: NaiveDate,
) -> std::result::Result<AcceptPrecondition, AcceptQuotedError> {
    let quote_expired = req_row.quote_expires_at.is_none_or(|exp| exp <= Utc::now());
    if req_row.status == ReservationChangeStatus::QuotedPendingGuest
        && (req_row.expires_at_date <= today_jm || quote_expired)
    {
        expire_past_due_change_requests(&mut **tx, Some(req_row.booking_id), today_jm).await?;
        return Ok(AcceptPrecondition::ExpiredQuote);
    }

    if req_row.status != ReservationChangeStatus::QuotedPendingGuest {
        return Err(AcceptQuotedError::Db(DbError::BookingNotModifiable(
            "Only quoted reservation change requests awaiting guest acceptance can be accepted"
                .to_string(),
        )));
    }

    if current_booking.status != BookingStatus::Confirmed {
        return Err(AcceptQuotedError::Db(DbError::BookingNotModifiable(
            "Only confirmed bookings can be modified".to_string(),
        )));
    }

    common::pricing::validate_reservation_change_dates(
        current_booking.date_from,
        current_booking.date_to,
        req_row.proposed_date_from,
        req_row.proposed_date_to,
        today_jm,
    )
    .map_err(|e| AcceptQuotedError::Db(DbError::BookingNotModifiable(e.to_string())))?;

    ensure_payout_not_processed(tx, current_booking.id).await?;

    let dates_changed = req_row.proposed_date_from != current_booking.date_from
        || req_row.proposed_date_to != current_booking.date_to;
    if dates_changed
        && !crate::booking::check_availability_excluding(
            &mut **tx,
            current_booking.listing_id,
            req_row.proposed_date_from,
            req_row.proposed_date_to,
            current_booking.id,
        )
        .await?
    {
        return Err(AcceptQuotedError::Db(DbError::DateUnavailable));
    }

    check_promo_still_attached(&req_row.pricing_snapshot.0, current_booking.promo_code_id)?;
    Ok(AcceptPrecondition::Ready)
}

/// Guest atomically accepts and settles a `quoted_pending_guest` reservation change request
/// under the global lock hierarchy (`listing` -> `booking` -> `promo_code` ->
/// `reservation_change_request` -> `booking_addon (ORDER BY id)`).
///
/// Payment settlement runs under row locks so concurrent accept calls serialize and at most
/// one invocation settles `balance_due`, backed by the atomic `WHERE status = 'quoted_pending_guest'`
/// transition.
#[tracing::instrument(skip(pool, params, settle_fn))]
pub async fn accept_quoted_change_request<F, Fut>(
    pool: &PgPool,
    params: &AcceptQuotedChangeRequestParams<'_>,
    settle_fn: F,
) -> std::result::Result<(ReservationChangeRequestRow, Booking), AcceptQuotedError>
where
    F: FnOnce(Uuid, Uuid, String, Decimal) -> Fut,
    Fut: Future<Output = std::result::Result<(ChangeSettlementStatus, Option<String>), String>>,
{
    let mut tx = pool.begin().await?;

    let ids = sqlx::query!(
        "SELECT booking_id, listing_id FROM reservation_change_request WHERE id = $1",
        params.id
    )
    .fetch_optional(&mut *tx)
    .await?
    .filter(|row| row.booking_id == params.booking_id)
    .ok_or(DbError::Sqlx(sqlx::Error::RowNotFound))?;

    let current_booking =
        lock_listing_booking_promo(&mut tx, ids.listing_id, ids.booking_id).await?;
    let req_row = lock_change_request_row(&mut tx, params.id).await?;
    if req_row.booking_id != params.booking_id {
        return Err(AcceptQuotedError::Db(DbError::Sqlx(
            sqlx::Error::RowNotFound,
        )));
    }
    let existing_addons = lock_booking_addons_ordered(&mut tx, current_booking.id).await?;

    if matches!(
        validate_accept_quoted_preconditions(&mut tx, &req_row, &current_booking, params.today_jm)
            .await?,
        AcceptPrecondition::ExpiredQuote
    ) {
        tx.commit().await?;
        return Err(AcceptQuotedError::Db(DbError::BookingNotModifiable(
            "Reservation change quote has expired".to_string(),
        )));
    }

    let (settlement_status, gateway_reference) = match settle_fn(
        current_booking.id,
        req_row.id,
        req_row.currency.trim().to_string(),
        req_row.balance_due,
    )
    .await
    {
        Ok(res) => res,
        Err(err_msg) => {
            let _ = tx.rollback().await;
            let _ = record_failed_settlement(pool, req_row.id).await;
            return Err(AcceptQuotedError::SettlementFailed(err_msg));
        }
    };

    let result = apply_approved_change_tx(
        &mut tx,
        ApplyApprovedChangeContext {
            current_booking: &current_booking,
            req_row: &req_row,
            existing_addons: &existing_addons,
            expected_status: ReservationChangeStatus::QuotedPendingGuest,
            responder_id: params.guest_id,
            response_note: params.response_note,
            settlement_status,
            gateway_reference: gateway_reference.as_deref(),
            supplier: params.supplier,
            history_reason: "Accepted quoted reservation change request",
            turnover_caller: "reservation_change::accept_quoted_change_request",
        },
    )
    .await?;

    tx.commit().await?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{
        BookingMetadata, NewBooking, NewHostProfile, NewListing, NewUser, UpdatedBooking, UserRole,
    };
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;
    use sqlx_db_tester::TestPg;
    use std::env;
    use std::path::Path;

    static DATABASE_URL_ENV: &str = "DATABASE_URL";

    async fn setup_test_db() -> TestPg {
        dotenvy::dotenv().ok();
        let db_url = env::var(DATABASE_URL_ENV).unwrap_or_else(|_| {
            "postgres://postgres:password@localhost:5432/our_places".to_string()
        });
        TestPg::new(db_url, Path::new("migrations"))
    }

    #[tokio::test]
    async fn test_reservation_change_lifecycle_and_duplicate_pending_guard() {
        let test_db = setup_test_db().await;
        let pool = test_db.get_pool().await;
        let mut tx = pool.begin().await.unwrap();

        let host_id = Uuid::now_v7();
        let guest_id = Uuid::now_v7();

        crate::user::create_user(
            &mut *tx,
            &NewUser {
                id: host_id,
                email: format!("host_{}@example.com", host_id),
                password_hash: "hash".to_string(),
                first_name: "Host".to_string(),
                last_name: "Owner".to_string(),
                phone_number: None,
                is_active: true,
                is_verified: true,
                verification_code: None,
                verification_code_expires_at: None,
                attributes: serde_json::json!({}),
                roles: Some(vec![UserRole::Host]),
                default_currency: "USD".to_string(),
                preferred_locale: None,
            },
        )
        .await
        .unwrap();

        crate::user::create_host_profile(
            &mut *tx,
            host_id,
            &NewHostProfile {
                description: Some("Host".to_string()),
                verified_status: Some("verified".to_string()),
                payout_details: None,
            },
        )
        .await
        .unwrap();

        crate::user::create_user(
            &mut *tx,
            &NewUser {
                id: guest_id,
                email: format!("guest_{}@example.com", guest_id),
                password_hash: "hash".to_string(),
                first_name: "Guest".to_string(),
                last_name: "Booker".to_string(),
                phone_number: None,
                is_active: true,
                is_verified: true,
                verification_code: None,
                verification_code_expires_at: None,
                attributes: serde_json::json!({}),
                roles: Some(vec![UserRole::Booker]),
                default_currency: "USD".to_string(),
                preferred_locale: None,
            },
        )
        .await
        .unwrap();

        let listing = crate::listing::create_listing(
            &mut *tx,
            &NewListing {
                name: format!("Change Lifecycle Villa {}", Uuid::now_v7()),
                user_id: host_id,
                description: None,
                listing_structure_id: 1,
                country: "JM".to_string(),
                price_per_night: Some(dec!(200.00)),
                weekly_discount_percentage: None,
                monthly_discount_percentage: None,
                max_guests: 6,
                bedrooms: 3,
                beds: 3,
                full_bathrooms: 2,
                half_bathrooms: 0,
                square_meters: None,
                latitude: None,
                longitude: None,
                listing_details: None,
                city: None,
                base_currency: "USD".to_string(),
                minimum_stay: 1,
                days_between_bookings: 0,
                commission_pct: Some(dec!(0.1000)),
                cleaning_fee: Some(dec!(50.00)),
                damage_deposit: Some(dec!(100.00)),
                guests_included: Some(2),
                extra_guest_fee: Some(dec!(25.00)),
                is_active: true,
                location_privacy: None,
            },
        )
        .await
        .unwrap();

        sqlx::query!(
            r#"
            INSERT INTO currency_exchange_rates (base_currency, target_currency, rate, effective_at)
            VALUES ('USD', 'JMD', 160.000000, NOW())
            ON CONFLICT (base_currency, target_currency, effective_at) DO NOTHING
            "#
        )
        .execute(&mut *tx)
        .await
        .unwrap();

        tx.commit().await.unwrap();

        let code = format!("RC{}", Uuid::now_v7().simple())[..8].to_uppercase();
        let booking = crate::booking::create_booking(
            &pool,
            &NewBooking {
                early_bird_check: None,
                early_bird_terms: None,
                early_bird_discount: rust_decimal::Decimal::ZERO,
                confirmation_code: code.clone(),
                guest_id,
                listing_id: listing.id,
                date_from: NaiveDate::from_ymd_opt(2026, 12, 10).unwrap(),
                date_to: NaiveDate::from_ymd_opt(2026, 12, 14).unwrap(),
                currency: "USD".to_string(),
                daily_rate: dec!(200.00),
                number_of_persons: 2,
                total_days: 4,
                sub_total_price: dec!(800.00),
                discount_value: None,
                tax_value: Some(dec!(127.50)),
                fee_breakdown: vec![],
                total_price: dec!(1077.50),
                cancellation_policy: CancellationPolicy::Flexible,
                metadata: BookingMetadata {
                    num_adults: 2,
                    ..Default::default()
                },
                door_access_code: None,
                cleaning_fee: dec!(50.00),
                damage_deposit: dec!(100.00),
                platform_fee: dec!(40.00),
                tax_rate: dec!(0.1500),
                exchange_rate: Decimal::ONE,
                promo: None,
                addons_subtotal: Decimal::ZERO,
                taxable_addons_subtotal: Decimal::ZERO,
                addons: Vec::new(),
                selected_addons: Vec::new(),
            },
            120,
        )
        .await
        .unwrap();

        let supplier = SupplierInfo {
            supplier_name: "Our Places Jamaica Limited".to_string(),
            supplier_address: "Main Street, Ocho Rios, Jamaica".to_string(),
            supplier_trn: "000-111-222".to_string(),
        };

        let confirmed = crate::booking::update_booking(
            &pool,
            booking.id,
            &UpdatedBooking {
                status: Some(BookingStatus::Confirmed),
                ..Default::default()
            },
            &supplier,
        )
        .await
        .unwrap();
        assert_eq!(confirmed.status, BookingStatus::Confirmed);

        let today_jm = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        let snapshot = ReservationChangePricingSnapshot {
            early_bird: None,
            early_bird_discount: rust_decimal::Decimal::ZERO,
            daily_rate: dec!(200.00),
            total_days: 5,
            extra_guests: 2,
            extra_guest_fee_per_night: dec!(25.00),
            extra_guest_fee_total: dec!(250.00),
            sub_total_price: dec!(1250.00),
            discount_value: None,
            discounted_subtotal: dec!(1250.00),
            cleaning_fee: dec!(50.00),
            promo_stay_discount: Decimal::ZERO,
            promo_cleaning_discount: Decimal::ZERO,
            cleaning_net: dec!(50.00),
            promo_retained: false,
            promo_lost_reason: None,
            addons_subtotal: Decimal::ZERO,
            taxable_addons_subtotal: Decimal::ZERO,
            addons: Vec::new(),
            damage_deposit: dec!(100.00),
            platform_fee: dec!(62.50),
            tax_rate: dec!(0.1500),
            tax_value: Some(dec!(195.00)),
            fee_breakdown: vec![],
            total_price: dec!(1657.50),
            host_gross_amount: dec!(1250.00),
            host_platform_fee_amount: dec!(125.00),
            host_net_payout_amount: dec!(1125.00),
        };

        let new_req = NewReservationChangeRequest {
            booking_id: booking.id,
            listing_id: listing.id,
            initiated_by_id: guest_id,
            initiated_by_role: ChangeInitiatorRole::Guest,
            previous_date_from: booking.date_from,
            previous_date_to: booking.date_to,
            proposed_date_from: NaiveDate::from_ymd_opt(2026, 12, 10).unwrap(),
            proposed_date_to: NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(),
            previous_number_of_persons: 2,
            proposed_number_of_persons: 4,
            proposed_num_adults: 3,
            proposed_num_children: 1,
            proposed_num_infants: 0,
            proposed_num_pets: 0,
            currency: "USD".to_string(),
            previous_total_price: dec!(1077.50),
            proposed_total_price: dec!(1657.50),
            balance_due: dec!(580.00),
            previous_net_payout: dec!(720.00),
            proposed_net_payout: dec!(1125.00),
            host_payout_delta: dec!(405.00),
            pricing_snapshot: snapshot,
            addons_delta: Vec::new(),
            requires_host_quote: false,
            settlement_status: ChangeSettlementStatus::PendingCharge,
            reason: Some("Adding family members and 1 extra night".to_string()),
            expires_at_date: NaiveDate::from_ymd_opt(2026, 12, 10).unwrap(),
        };

        // 1. Create pending change request
        let created = create_change_request(&pool, &new_req, today_jm)
            .await
            .expect("Failed to create change request");
        assert_eq!(created.status, ReservationChangeStatus::Pending);

        // 2. Duplicate pending request on same booking is blocked by partial unique index
        let dup_err = create_change_request(&pool, &new_req, today_jm)
            .await
            .unwrap_err();
        assert!(matches!(dup_err, DbError::ChangeRequestAlreadyPending));

        // 3. Approve change request
        let (approved_req, updated_booking) = approve_change_request(
            &pool,
            &ApproveChangeRequestParams {
                id: created.id,
                responder_id: host_id,
                response_note: Some("Welcome!"),
                settlement_status: ChangeSettlementStatus::Charged,
                gateway_reference: Some("SIM-CHG-001"),
                supplier: &supplier,
                today_jm,
            },
        )
        .await
        .expect("Failed to approve change request");

        assert_eq!(approved_req.status, ReservationChangeStatus::Approved);
        assert_eq!(
            approved_req.settlement_status,
            ChangeSettlementStatus::Charged
        );
        assert_eq!(updated_booking.total_days, 5);
        assert_eq!(updated_booking.number_of_persons, 4);
        assert_eq!(updated_booking.metadata.0.num_adults, 3);
        assert_eq!(updated_booking.metadata.0.num_children, 1);
        assert_eq!(updated_booking.total_price, dec!(1657.50));

        // Verify REC-R2 receipt created and R1 superseded
        let docs = crate::tax_document::list_for_booking(&pool, booking.id)
            .await
            .unwrap();
        assert_eq!(docs.len(), 2);
        let r2 = docs.iter().find(|d| d.revision == 2).unwrap();
        assert_eq!(r2.amount_previously_paid, Some(dec!(1077.50)));
        assert_eq!(r2.balance_due, Some(dec!(580.00)));

        // Verify pending payout ledger updated
        let payout_net = sqlx::query_scalar!(
            "SELECT net_payout_amount FROM host_payout_ledger WHERE booking_id = $1",
            booking.id
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        // (1250.00 stay + 50.00 cleaning) less 10% commission, not the snapshot's
        // 1125.00, which was quoted without the cleaning fee.
        assert_eq!(payout_net, dec!(1170.00));

        // 4. Create a second change request and test auto-expiry when today_jm >= expires_at_date
        let second_req = NewReservationChangeRequest {
            previous_date_from: updated_booking.date_from,
            previous_date_to: updated_booking.date_to,
            proposed_date_from: NaiveDate::from_ymd_opt(2026, 12, 11).unwrap(),
            proposed_date_to: NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(),
            expires_at_date: NaiveDate::from_ymd_opt(2026, 12, 10).unwrap(),
            ..new_req
        };
        let created2 = create_change_request(&pool, &second_req, today_jm)
            .await
            .unwrap();
        assert_eq!(created2.status, ReservationChangeStatus::Pending);

        let expired_count = expire_past_due_change_requests(
            &pool,
            Some(booking.id),
            NaiveDate::from_ymd_opt(2026, 12, 10).unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(expired_count, 1);

        let fetched2 = get_change_request_by_id(&pool, created2.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(fetched2.status, ReservationChangeStatus::Expired);
    }
}

#[cfg(test)]
mod promo_tests {
    //! How approving a change treats the booking's promo.

    use super::*;
    use crate::promo_tests::{insert_code, migrated_db, raw_booking, raw_listing, raw_user};
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;
    use sqlx::PgPool;

    fn snapshot(retained: bool) -> ReservationChangePricingSnapshot {
        ReservationChangePricingSnapshot {
            early_bird: None,
            early_bird_discount: rust_decimal::Decimal::ZERO,
            daily_rate: dec!(200.00),
            total_days: 3,
            extra_guests: 0,
            extra_guest_fee_per_night: Decimal::ZERO,
            extra_guest_fee_total: Decimal::ZERO,
            sub_total_price: dec!(600.00),
            discount_value: None,
            discounted_subtotal: if retained { dec!(540.00) } else { dec!(600.00) },
            cleaning_fee: Decimal::ZERO,
            promo_stay_discount: if retained { dec!(60.00) } else { Decimal::ZERO },
            promo_cleaning_discount: Decimal::ZERO,
            cleaning_net: Decimal::ZERO,
            promo_retained: retained,
            promo_lost_reason: (!retained).then(|| "Too short".to_string()),
            addons_subtotal: Decimal::ZERO,
            taxable_addons_subtotal: Decimal::ZERO,
            addons: Vec::new(),
            damage_deposit: Decimal::ZERO,
            platform_fee: dec!(27.00),
            tax_rate: dec!(0.1500),
            tax_value: Some(dec!(81.00)),
            fee_breakdown: vec![],
            total_price: dec!(648.00),
            host_gross_amount: dec!(540.00),
            host_platform_fee_amount: Decimal::ZERO,
            host_net_payout_amount: dec!(540.00),
        }
    }

    /// A confirmed promo booking with a pending change to one more night.
    async fn pending_change(pool: &PgPool, retained: bool) -> (Uuid, Uuid, Uuid) {
        let host = raw_user(pool).await;
        let guest = raw_user(pool).await;
        let villa = raw_listing(pool, host).await;
        let code = insert_code(pool, host, "APPROVED").await;
        let booking = raw_booking(pool, guest, villa, "confirmed").await;
        sqlx::query(
            r#"UPDATE booking SET promo_code_id = $2, promo_stay_discount = 40,
                   promo_terms = '{"code":"APPROVED","discount_type":"percentage","discount_value":"10","scope":"stay","currency":null,"exchange_rate":"1","min_nights":null,"min_booking_value":null,"stay_from":null,"stay_to":null}'
               WHERE id = $1"#,
        )
        .bind(booking)
        .bind(code)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO promo_code_redemption (promo_code_id, booking_id) VALUES ($1, $2)",
        )
        .bind(code)
        .bind(booking)
        .execute(pool)
        .await
        .unwrap();
        let from = NaiveDate::from_ymd_opt(2030, 1, 1).expect("valid date");
        let request = NewReservationChangeRequest {
            booking_id: booking,
            listing_id: villa,
            initiated_by_id: guest,
            initiated_by_role: ChangeInitiatorRole::Guest,
            previous_date_from: from,
            previous_date_to: NaiveDate::from_ymd_opt(2030, 1, 3).expect("valid date"),
            proposed_date_from: from,
            proposed_date_to: NaiveDate::from_ymd_opt(2030, 1, 4).expect("valid date"),
            previous_number_of_persons: 1,
            proposed_number_of_persons: 1,
            proposed_num_adults: 1,
            proposed_num_children: 0,
            proposed_num_infants: 0,
            proposed_num_pets: 0,
            currency: "USD".to_string(),
            previous_total_price: dec!(200.00),
            proposed_total_price: dec!(648.00),
            balance_due: dec!(448.00),
            previous_net_payout: Decimal::ZERO,
            proposed_net_payout: dec!(540.00),
            host_payout_delta: dec!(540.00),
            pricing_snapshot: snapshot(retained),
            addons_delta: Vec::new(),
            requires_host_quote: false,
            settlement_status: ChangeSettlementStatus::PendingCharge,
            reason: None,
            expires_at_date: from,
        };
        let created = create_change_request(pool, &request, today())
            .await
            .expect("create change request");
        (created.id, booking, host)
    }

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2029, 12, 1).expect("valid date")
    }

    async fn approve(pool: &PgPool, id: Uuid, responder_id: Uuid) -> Result<Booking> {
        let supplier = SupplierInfo {
            supplier_name: "Our Places Jamaica Limited".to_string(),
            supplier_address: "Main Street, Ocho Rios, Jamaica".to_string(),
            supplier_trn: "000-111-222".to_string(),
        };
        approve_change_request(
            pool,
            &ApproveChangeRequestParams {
                id,
                responder_id,
                response_note: None,
                settlement_status: ChangeSettlementStatus::Charged,
                gateway_reference: None,
                supplier: &supplier,
                today_jm: today(),
            },
        )
        .await
        .map(|(_, booking)| booking)
    }

    async fn released(pool: &PgPool, booking: Uuid) -> bool {
        sqlx::query_scalar(
            "SELECT released_at IS NOT NULL FROM promo_code_redemption WHERE booking_id = $1",
        )
        .bind(booking)
        .fetch_one(pool)
        .await
        .expect("redemption")
    }

    #[tokio::test]
    async fn approving_a_kept_promo_writes_the_new_amounts() {
        let test_db = migrated_db();
        let pool = test_db.get_pool().await;
        let (id, booking, host) = pending_change(&pool, true).await;

        let updated = approve(&pool, id, host).await.unwrap();

        assert!(updated.promo_code_id.is_some());
        assert!(updated.promo_terms.is_some());
        assert_eq!(updated.promo_stay_discount, dec!(60.00));
        assert_eq!(updated.accommodation_net(), dec!(540.00));
        assert!(!released(&pool, booking).await);
    }

    #[tokio::test]
    async fn approving_a_lost_promo_clears_it_and_frees_the_use() {
        let test_db = migrated_db();
        let pool = test_db.get_pool().await;
        let (id, booking, host) = pending_change(&pool, false).await;

        let updated = approve(&pool, id, host).await.unwrap();

        assert_eq!(updated.promo_code_id, None);
        assert!(updated.promo_terms.is_none());
        assert_eq!(updated.promo_stay_discount, Decimal::ZERO);
        assert!(released(&pool, booking).await);
    }

    #[tokio::test]
    async fn approval_is_refused_when_a_kept_promo_was_removed_after_the_quote() {
        let test_db = migrated_db();
        let pool = test_db.get_pool().await;
        let (id, booking, host) = pending_change(&pool, true).await;
        sqlx::query(
            "UPDATE booking SET promo_code_id = NULL, promo_terms = NULL, promo_stay_discount = 0 WHERE id = $1",
        )
        .bind(booking)
        .execute(&pool)
        .await
        .unwrap();

        let res = approve(&pool, id, host).await;

        assert!(
            matches!(res, Err(DbError::BookingNotModifiable(_))),
            "got {res:?}"
        );
        let current = crate::booking::get_booking_by_id(&pool, booking)
            .await
            .unwrap();
        assert_eq!(current.promo_stay_discount, Decimal::ZERO);
    }

    #[test]
    fn a_snapshot_stored_before_this_release_still_deserializes() {
        let mut stored = serde_json::to_value(snapshot(false)).expect("serialize");
        let fields = stored.as_object_mut().expect("an object");
        for field in [
            "promo_stay_discount",
            "promo_cleaning_discount",
            "cleaning_net",
            "promo_retained",
            "promo_lost_reason",
        ] {
            fields.remove(field);
        }
        let parsed: ReservationChangePricingSnapshot =
            serde_json::from_value(stored).expect("old snapshots still parse");
        assert!(!parsed.promo_retained);
        assert_eq!(parsed.promo_stay_discount, Decimal::ZERO);
        assert_eq!(parsed.promo_lost_reason, None);
    }
}

#[cfg(test)]
mod addon_tests {
    use super::*;
    use crate::models::{
        BookingMetadata, NewBooking, NewHostProfile, NewListing, NewUser, UpdatedBooking, UserRole,
    };
    use common::addon::{
        AddonDateMode, AddonLineInput, AddonPricingUnit, CreateListingAddonRequest,
        calculate_addon_line,
    };
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;
    use sqlx_db_tester::TestPg;
    use std::env;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DATABASE_URL_ENV: &str = "DATABASE_URL";

    fn db_url() -> String {
        dotenvy::dotenv().ok();
        env::var(DATABASE_URL_ENV).unwrap_or_else(|_| {
            "postgres://postgres:password@localhost:5432/our_places".to_string()
        })
    }

    fn migrated_db() -> TestPg {
        TestPg::new(db_url(), Path::new("migrations"))
    }

    fn supplier() -> SupplierInfo {
        SupplierInfo {
            supplier_name: "Our Places Jamaica Limited".to_string(),
            supplier_address: "Main Street, Ocho Rios, Jamaica".to_string(),
            supplier_trn: "000-111-222".to_string(),
        }
    }

    async fn seed_confirmed_booking_with_addons(
        pool: &PgPool,
    ) -> (Uuid, Uuid, Booking, Vec<ListingAddonDto>) {
        let host_id = Uuid::now_v7();
        let guest_id = Uuid::now_v7();

        for (id, role, label) in [
            (host_id, UserRole::Host, "host"),
            (guest_id, UserRole::Booker, "guest"),
        ] {
            crate::user::create_user(
                pool,
                &NewUser {
                    id,
                    email: format!("{label}_{id}@example.com"),
                    password_hash: "hash".to_string(),
                    first_name: label.to_string(),
                    last_name: "Tester".to_string(),
                    phone_number: None,
                    is_active: true,
                    is_verified: true,
                    verification_code: None,
                    verification_code_expires_at: None,
                    attributes: serde_json::json!({}),
                    roles: Some(vec![role]),
                    default_currency: "USD".to_string(),
                    preferred_locale: None,
                },
            )
            .await
            .expect("create user");
        }

        crate::user::create_host_profile(
            pool,
            host_id,
            &NewHostProfile {
                description: Some("Host".to_string()),
                verified_status: Some("verified".to_string()),
                payout_details: None,
            },
        )
        .await
        .expect("create host profile");

        let listing = crate::listing::create_listing(
            pool,
            &NewListing {
                name: format!("Addon RC Villa {}", Uuid::now_v7()),
                user_id: host_id,
                description: None,
                listing_structure_id: 1,
                country: "JM".to_string(),
                price_per_night: Some(dec!(200.00)),
                weekly_discount_percentage: None,
                monthly_discount_percentage: None,
                max_guests: 6,
                bedrooms: 3,
                beds: 3,
                full_bathrooms: 2,
                half_bathrooms: 0,
                square_meters: None,
                latitude: None,
                longitude: None,
                listing_details: None,
                city: None,
                base_currency: "USD".to_string(),
                minimum_stay: 1,
                days_between_bookings: 0,
                commission_pct: Some(dec!(0.1000)),
                cleaning_fee: Some(Decimal::ZERO),
                damage_deposit: Some(Decimal::ZERO),
                guests_included: Some(2),
                extra_guest_fee: Some(Decimal::ZERO),
                is_active: true,
                location_privacy: None,
            },
        )
        .await
        .expect("create listing");

        sqlx::query!(
            "INSERT INTO currency_exchange_rates (base_currency, target_currency, rate, effective_at)
             VALUES ('USD', 'JMD', 160.000000, NOW())
             ON CONFLICT (base_currency, target_currency, effective_at) DO NOTHING"
        )
        .execute(pool)
        .await
        .expect("seed JMD rate");

        let per_night = crate::addon::create_listing_addon(
            pool,
            listing.id,
            &CreateListingAddonRequest {
                catalogue_id: None,
                name: "Housekeeping".to_string(),
                description: "".to_string(),
                pricing_unit: AddonPricingUnit::PerNight,
                unit_price: Some(dec!(40.00)),
                is_taxable: true,
                min_quantity: 1,
                max_quantity: 2,
                date_mode: AddonDateMode::None,
                note_prompt: None,
                sort_order: 1,
            },
        )
        .await
        .expect("per_night");

        let per_person = crate::addon::create_listing_addon(
            pool,
            listing.id,
            &CreateListingAddonRequest {
                catalogue_id: None,
                name: "Welcome Pack".to_string(),
                description: "".to_string(),
                pricing_unit: AddonPricingUnit::PerPerson,
                unit_price: Some(dec!(25.00)),
                is_taxable: true,
                min_quantity: 1,
                max_quantity: 2,
                date_mode: AddonDateMode::None,
                note_prompt: None,
                sort_order: 2,
            },
        )
        .await
        .expect("per_person");

        let per_stay = crate::addon::create_listing_addon(
            pool,
            listing.id,
            &CreateListingAddonRequest {
                catalogue_id: None,
                name: "Grocery Prestock".to_string(),
                description: "".to_string(),
                pricing_unit: AddonPricingUnit::PerStay,
                unit_price: Some(dec!(100.00)),
                is_taxable: false,
                min_quantity: 1,
                max_quantity: 2,
                date_mode: AddonDateMode::None,
                note_prompt: None,
                sort_order: 3,
            },
        )
        .await
        .expect("per_stay");

        let chef_quote = crate::addon::create_listing_addon(
            pool,
            listing.id,
            &CreateListingAddonRequest {
                catalogue_id: None,
                name: "Private Chef".to_string(),
                description: "".to_string(),
                pricing_unit: AddonPricingUnit::QuoteOnRequest,
                unit_price: None,
                is_taxable: true,
                min_quantity: 1,
                max_quantity: 2,
                date_mode: AddonDateMode::Optional,
                note_prompt: None,
                sort_order: 4,
            },
        )
        .await
        .expect("chef_quote");

        // Pre-quoted QuoteOnRequest line (e.g. from Request-to-Book) + scaling + fixed add-ons
        let existing_lines = vec![
            calculate_addon_line(&AddonLineInput {
                listing_addon_id: per_night.id,
                catalogue_id: None,
                name: per_night.name.clone(),
                pricing_unit: AddonPricingUnit::PerNight,
                unit_price_listing: Some(dec!(40.00)),
                quantity: 1,
                nights: 2,
                guests: 2,
                service_date: None,
                guest_note: None,
                is_taxable: true,
                exchange_rate: dec!(0.90),
                tax_rate: dec!(0.15),
            })
            .expect("line 1"),
            calculate_addon_line(&AddonLineInput {
                listing_addon_id: per_person.id,
                catalogue_id: None,
                name: per_person.name.clone(),
                pricing_unit: AddonPricingUnit::PerPerson,
                unit_price_listing: Some(dec!(25.00)),
                quantity: 1,
                nights: 2,
                guests: 2,
                service_date: None,
                guest_note: None,
                is_taxable: true,
                exchange_rate: dec!(0.90),
                tax_rate: dec!(0.15),
            })
            .expect("line 2"),
            calculate_addon_line(&AddonLineInput {
                listing_addon_id: per_stay.id,
                catalogue_id: None,
                name: per_stay.name.clone(),
                pricing_unit: AddonPricingUnit::PerStay,
                unit_price_listing: Some(dec!(100.00)),
                quantity: 1,
                nights: 2,
                guests: 2,
                service_date: None,
                guest_note: None,
                is_taxable: false,
                exchange_rate: dec!(0.90),
                tax_rate: dec!(0.15),
            })
            .expect("line 3"),
            calculate_addon_line(&AddonLineInput {
                listing_addon_id: chef_quote.id,
                catalogue_id: None,
                name: chef_quote.name.clone(),
                pricing_unit: AddonPricingUnit::QuoteOnRequest,
                unit_price_listing: Some(dec!(300.00)),
                quantity: 1,
                nights: 2,
                guests: 2,
                service_date: None,
                guest_note: None,
                is_taxable: true,
                exchange_rate: dec!(0.90),
                tax_rate: dec!(0.15),
            })
            .expect("line 4"),
        ];

        let addons_subtotal: Decimal = existing_lines.iter().map(|l| l.line_subtotal).sum();
        let taxable_addons_subtotal: Decimal = existing_lines
            .iter()
            .filter(|l| l.is_taxable)
            .map(|l| l.line_subtotal)
            .sum();

        let code = format!("AD{}", Uuid::now_v7().simple())[..8].to_uppercase();
        let from = NaiveDate::from_ymd_opt(2030, 10, 1).expect("date");
        let to = NaiveDate::from_ymd_opt(2030, 10, 3).expect("date");
        let booking = crate::booking::create_booking(
            pool,
            &NewBooking {
                early_bird_check: None,
                early_bird_terms: None,
                early_bird_discount: rust_decimal::Decimal::ZERO,
                confirmation_code: code,
                guest_id,
                listing_id: listing.id,
                date_from: from,
                date_to: to,
                currency: "USD".to_string(),
                daily_rate: dec!(200.00),
                number_of_persons: 2,
                total_days: 2,
                sub_total_price: dec!(400.00),
                discount_value: None,
                tax_value: Some(dec!(118.05)),
                fee_breakdown: vec![],
                total_price: dec!(979.05),
                cancellation_policy: CancellationPolicy::Flexible,
                metadata: BookingMetadata {
                    num_adults: 2,
                    ..Default::default()
                },
                door_access_code: None,
                cleaning_fee: Decimal::ZERO,
                damage_deposit: Decimal::ZERO,
                platform_fee: dec!(20.00),
                tax_rate: dec!(0.1500),
                exchange_rate: dec!(0.90),
                promo: None,
                addons_subtotal,
                taxable_addons_subtotal,
                addons: existing_lines,
                selected_addons: Vec::new(),
            },
            120,
        )
        .await
        .expect("create booking");

        let confirmed = crate::booking::update_booking(
            pool,
            booking.id,
            &UpdatedBooking {
                status: Some(BookingStatus::Confirmed),
                ..Default::default()
            },
            &supplier(),
        )
        .await
        .expect("confirm booking");

        (
            host_id,
            guest_id,
            confirmed,
            vec![per_night, per_person, per_stay, chef_quote],
        )
    }

    #[tokio::test]
    async fn resolve_change_addons_recomputes_scaling_units_and_keeps_fixed_units() {
        let test_db = migrated_db();
        let pool = test_db.get_pool().await;
        let (_host, _guest, booking, all_addons) = seed_confirmed_booking_with_addons(&pool).await;
        let existing = crate::addon::get_booking_addons(&pool, booking.id)
            .await
            .expect("booking addons");

        // Change stay from 2 nights / 2 guests to 4 nights / 3 guests
        let new_from = NaiveDate::from_ymd_opt(2030, 10, 1).expect("date");
        let new_to = NaiveDate::from_ymd_opt(2030, 10, 5).expect("date");
        let resolved = resolve_change_addons(ResolveChangeAddonsInput {
            booking: &booking,
            tax_rate: dec!(0.15),
            proposed_date_from: new_from,
            proposed_date_to: new_to,
            proposed_number_of_persons: 3,
            existing_addons: &existing,
            all_listing_addons: &all_addons,
            addons_delta: &[],
            allow_unquoted_quote_on_request: true,
        })
        .expect("resolve");

        assert!(!resolved.requires_host_quote);
        assert_eq!(resolved.calculated_addons.len(), 4);
        // PerNight: 40 * 4 * 0.90 = 144.00
        assert_eq!(resolved.calculated_addons[0].line_subtotal, dec!(144.00));
        // PerPerson: 25 * 3 * 0.90 = 67.50
        assert_eq!(resolved.calculated_addons[1].line_subtotal, dec!(67.50));
        // PerStay: fixed at 100 * 0.90 = 90.00
        assert_eq!(resolved.calculated_addons[2].line_subtotal, dec!(90.00));
        // QuoteOnRequest: fixed at 300 * 0.90 = 270.00
        assert_eq!(resolved.calculated_addons[3].line_subtotal, dec!(270.00));
    }

    #[tokio::test]
    async fn db_3step_quote_flow_concurrent_settlement_and_booking_cancel() {
        let test_db = migrated_db();
        let pool = test_db.get_pool().await;
        let (host, guest, booking, all_addons) = seed_confirmed_booking_with_addons(&pool).await;
        let chef_quote = &all_addons[3];
        let today_jm = NaiveDate::from_ymd_opt(2030, 9, 1).expect("date");

        let snapshot = ReservationChangePricingSnapshot {
            early_bird: None,
            early_bird_discount: rust_decimal::Decimal::ZERO,
            daily_rate: booking.daily_rate,
            total_days: booking.total_days,
            extra_guests: 0,
            extra_guest_fee_per_night: Decimal::ZERO,
            extra_guest_fee_total: Decimal::ZERO,
            sub_total_price: booking.sub_total_price,
            discount_value: None,
            discounted_subtotal: booking.sub_total_price,
            cleaning_fee: Decimal::ZERO,
            promo_stay_discount: Decimal::ZERO,
            promo_cleaning_discount: Decimal::ZERO,
            cleaning_net: Decimal::ZERO,
            promo_retained: false,
            promo_lost_reason: None,
            addons_subtotal: booking.addons_subtotal,
            taxable_addons_subtotal: booking.taxable_addons_subtotal,
            addons: Vec::new(),
            damage_deposit: Decimal::ZERO,
            platform_fee: booking.platform_fee,
            tax_rate: booking.tax_rate,
            tax_value: booking.tax_value,
            fee_breakdown: vec![],
            total_price: booking.total_price,
            host_gross_amount: booking.sub_total_price + booking.addons_subtotal,
            host_platform_fee_amount: dec!(40.00),
            host_net_payout_amount: dec!(720.00),
        };

        let delta = vec![ReservationChangeAddonDelta::Add {
            listing_addon_id: chef_quote.id,
            quantity: 1,
            service_date: Some(NaiveDate::from_ymd_opt(2030, 10, 2).expect("date")),
            guest_note: Some("Birthday cake".to_string()),
            expected_unit_price: None,
            expected_is_taxable: None,
            quoted_unit_price: None,
            declined: false,
        }];

        let created = create_change_request(
            &pool,
            &NewReservationChangeRequest {
                booking_id: booking.id,
                listing_id: booking.listing_id,
                initiated_by_id: guest,
                initiated_by_role: ChangeInitiatorRole::Guest,
                previous_date_from: booking.date_from,
                previous_date_to: booking.date_to,
                proposed_date_from: booking.date_from,
                proposed_date_to: booking.date_to,
                previous_number_of_persons: 2,
                proposed_number_of_persons: 2,
                proposed_num_adults: 2,
                proposed_num_children: 0,
                proposed_num_infants: 0,
                proposed_num_pets: 0,
                currency: "USD".to_string(),
                previous_total_price: booking.total_price,
                proposed_total_price: booking.total_price,
                balance_due: Decimal::ZERO,
                previous_net_payout: dec!(720.00),
                proposed_net_payout: dec!(720.00),
                host_payout_delta: Decimal::ZERO,
                pricing_snapshot: snapshot.clone(),
                addons_delta: delta.clone(),
                requires_host_quote: true,
                settlement_status: ChangeSettlementStatus::NotRequired,
                reason: Some("Extra chef evening".to_string()),
                expires_at_date: booking.date_to,
            },
            today_jm,
        )
        .await
        .expect("create pending_host_quote");
        assert_eq!(created.status, ReservationChangeStatus::PendingHostQuote);

        // Host quotes 200.00 USD -> 180.00 at 0.90 FX
        let quoted = quote_change_request(
            &pool,
            &QuoteChangeRequestParams {
                id: created.id,
                booking_id: booking.id,
                responder_id: host,
                addon_quotes: &[ReservationChangeAddonQuoteInput {
                    listing_addon_id: chef_quote.id,
                    unit_price: Some(dec!(200.00)),
                    declined: false,
                }],
                response_note: Some("Happy to arrange"),
                today_jm,
            },
        )
        .await
        .expect("quote_change_request");
        assert_eq!(quoted.status, ReservationChangeStatus::QuotedPendingGuest);
        assert!(quoted.quote_expires_at.is_some());

        // Concurrent guest accept: strictly 1 succeeds and settles once.
        let calls = Arc::new(AtomicUsize::new(0));
        let sup = supplier();
        let p1 = AcceptQuotedChangeRequestParams {
            id: created.id,
            booking_id: booking.id,
            guest_id: guest,
            response_note: Some("Accept 1"),
            supplier: &sup,
            today_jm,
        };
        let p2 = AcceptQuotedChangeRequestParams {
            id: created.id,
            booking_id: booking.id,
            guest_id: guest,
            response_note: Some("Accept 2"),
            supplier: &sup,
            today_jm,
        };
        let c1 = calls.clone();
        let c2 = calls.clone();
        let (r1, r2) = tokio::join!(
            accept_quoted_change_request(&pool, &p1, |_, _, _, _| async move {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                c1.fetch_add(1, Ordering::SeqCst);
                Ok((ChangeSettlementStatus::Charged, Some("SIM-1".to_string())))
            }),
            accept_quoted_change_request(&pool, &p2, |_, _, _, _| async move {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                c2.fetch_add(1, Ordering::SeqCst);
                Ok((ChangeSettlementStatus::Charged, Some("SIM-2".to_string())))
            }),
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(r1.is_ok() ^ r2.is_ok());

        let updated_booking = r1.or(r2).expect("one succeeded").1;
        let updated_addons = crate::addon::get_booking_addons(&pool, booking.id)
            .await
            .expect("addons");
        assert_eq!(updated_addons.len(), 5);
        assert_eq!(
            updated_booking.addons_subtotal,
            booking.addons_subtotal + dec!(180.00)
        );

        // Verify host_payout_ledger repriced with addons_subtotal included
        let payout_gross = sqlx::query_scalar!(
            "SELECT gross_amount FROM host_payout_ledger WHERE booking_id = $1",
            booking.id
        )
        .fetch_one(&pool)
        .await
        .expect("ledger");
        assert_eq!(payout_gross, dec!(1057.00)); // 400 + 657.00 addons

        // Verify booking cancellation auto-cancels quoted_pending_guest change requests
        let created2 = create_change_request(
            &pool,
            &NewReservationChangeRequest {
                booking_id: booking.id,
                listing_id: booking.listing_id,
                initiated_by_id: guest,
                initiated_by_role: ChangeInitiatorRole::Guest,
                previous_date_from: updated_booking.date_from,
                previous_date_to: updated_booking.date_to,
                proposed_date_from: updated_booking.date_from,
                proposed_date_to: updated_booking.date_to,
                previous_number_of_persons: 2,
                proposed_number_of_persons: 2,
                proposed_num_adults: 2,
                proposed_num_children: 0,
                proposed_num_infants: 0,
                proposed_num_pets: 0,
                currency: "USD".to_string(),
                previous_total_price: updated_booking.total_price,
                proposed_total_price: updated_booking.total_price,
                balance_due: Decimal::ZERO,
                previous_net_payout: dec!(918.90),
                proposed_net_payout: dec!(918.90),
                host_payout_delta: Decimal::ZERO,
                pricing_snapshot: snapshot,
                addons_delta: delta,
                requires_host_quote: true,
                settlement_status: ChangeSettlementStatus::NotRequired,
                reason: None,
                expires_at_date: updated_booking.date_to,
            },
            today_jm,
        )
        .await
        .expect("second request");
        let quoted2 = quote_change_request(
            &pool,
            &QuoteChangeRequestParams {
                id: created2.id,
                booking_id: booking.id,
                responder_id: host,
                addon_quotes: &[ReservationChangeAddonQuoteInput {
                    listing_addon_id: chef_quote.id,
                    unit_price: Some(dec!(150.00)),
                    declined: false,
                }],
                response_note: None,
                today_jm,
            },
        )
        .await
        .expect("quote 2");
        assert_eq!(quoted2.status, ReservationChangeStatus::QuotedPendingGuest);

        crate::booking::update_booking(
            &pool,
            booking.id,
            &UpdatedBooking {
                status: Some(BookingStatus::Cancelled),
                ..Default::default()
            },
            &sup,
        )
        .await
        .expect("cancel booking");

        let after_cancel = get_change_request_by_id(&pool, created2.id)
            .await
            .expect("fetch")
            .expect("exists");
        assert_eq!(after_cancel.status, ReservationChangeStatus::Cancelled);
    }
}
