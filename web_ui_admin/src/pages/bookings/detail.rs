//! The booking-details dialog ("audit view") and its actions.

use std::collections::HashMap;
use std::str::FromStr;

use chrono::NaiveDate;
use common::addon::{ListingAddonDto, validate_non_negative_price};
use common::models::{
    BookingResponse, ChangeInitiatorRole, CreateReservationChangeRequest,
    QuoteReservationChangeRequest, ReservationChangeAddonDelta, ReservationChangeAddonQuoteInput,
    ReservationChangeRequestResponse, ReservationChangeStatus, RespondReservationChangeRequest,
    UpdatedBookingRequest,
};
use common::tax_document::TaxDocumentResponse;
use rust_decimal::Decimal;
use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{forbidden, not_found},
        page, path_param,
    },
    view::{View, component, view},
};
use uuid::Uuid;
use web_client::{client::UserCallError, get_api_client, session::AdminRole};
use web_ui_common::components::domain::{
    price_breakdown::{item_amount, money},
    tax_document_view::tax_document_view,
};

use super::{STATUSES, managed_booking};
use crate::support::{admin_only, host_or_admin, service_token};

path_param!(id);
path_param!(number);

/// Door code form.
#[derive(Deserialize)]
pub struct DoorCodeForm {
    /// The keyless entry code (empty clears it).
    #[serde(default)]
    pub door_access_code: String,
}

/// Status form.
#[derive(Deserialize)]
pub struct StatusForm {
    /// The new booking status.
    pub status: String,
}

/// The row's Details button. `data-door-code` mirrors the saved code, and
/// the door-code action swaps a fresh copy in out-of-band.
#[component]
pub async fn details_button(
    cx: &Cx,
    /// The booking.
    booking_id: Uuid,
    /// Saved door code (empty if none).
    door_code: String,
    /// Set when sent as an out-of-band swap.
    #[default]
    oob: bool,
) -> Result<impl View> {
    Ok(view! {
        <button
            id=(format!("btn-details-{booking_id}"))
            type="button"
            data-door-code=(door_code)
            hx-get=(format!("/admin/bookings/{booking_id}"))
            hx-target="#booking-dialog-slot"
            hx-swap="innerHTML"
            hx-swap-oob=(oob.then_some("true"))
            class="font-medium"
        >
            "Details"
        </button>
    })
}

/// The door-code panel inside the dialog.
#[component]
async fn door_code_panel(
    cx: &Cx,
    booking_id: Uuid,
    code: String,
    message: Option<String>,
) -> Result<impl View> {
    let configured = !code.is_empty();
    let action = format!("/admin/bookings/{booking_id}/door-code");
    Ok(view! {
        <section
            id="door-code-panel"
            class="space-y-2 rounded-lg border border-border p-4"
        >
            <div class="flex items-center justify-between">
                <h4 class="text-sm font-semibold">"Door Access Code"</h4>
                <span
                    id="detail-door-code-badge"
                    data-state=(if configured { "configured" } else { "unset" })
                    class="rounded-full border border-border px-2 py-0.5 text-xs"
                >
                    (if configured {
                        format!("Configured ({code})")
                    } else {
                        "Not set".to_string()
                    })
                </span>
            </div>
            <form
                method="post"
                action=(action.clone())
                hx-post=(action)
                hx-target="#door-code-panel"
                hx-swap="outerHTML"
                class="flex gap-2"
            >
                <label for="detail-door-code-input" class="sr-only">
                    "Door access code"
                </label>
                <input
                    id="detail-door-code-input"
                    name="door_access_code"
                    value=(code.clone())
                    maxlength="32"
                    autocomplete="off"
                    class="h-10 flex-1 rounded-lg border border-border bg-card px-3 font-mono text-sm"
                />
                <button
                    id="btn-save-door-code"
                    type="submit"
                    class="h-10 rounded-lg bg-primary px-4 text-sm font-medium text-primary-foreground"
                >
                    "Save code"
                </button>
            </form>
            if let Some(message) = message {
                <p id="door-code-status-msg" role="status" class="text-sm">(message)</p>
            }
        </section>
    })
}

/// Booking + its documents, as the user sees them.
#[derive(Clone)]
pub struct DialogData {
    /// Booking record including snapshotted add-ons.
    pub booking: BookingResponse,
    /// Issued statutory tax documents.
    pub documents: Vec<TaxDocumentResponse>,
    /// Active reservation change request, if any (`pending`, `pending_host_quote`, or `quoted_pending_guest`).
    pub pending_change: Option<ReservationChangeRequestResponse>,
    /// Listing add-on configurations for resolving `addons_delta` names and pricing units.
    pub listing_addons: Vec<ListingAddonDto>,
    /// Whether to display the admin-only cancellation quote trigger.
    pub show_quote: bool,
    /// Status dropdown choices allowed for the caller.
    pub status_options: Vec<&'static str>,
}

/// Statuses `role` may pick for a booking currently in `current`. Mirrors
/// booking_api: hosts may confirm a pending booking (standing in for payment
/// confirmation) and cancel; completing is for admins (and the stay-completion
/// job).
fn status_options(role: AdminRole, current: &str) -> Vec<&'static str> {
    STATUSES
        .into_iter()
        .filter(|s| {
            *s == current
                || role == AdminRole::Admin
                || (*s == "confirmed" && current == "pending")
                || (*s == "cancelled" && matches!(current, "pending" | "confirmed"))
        })
        .collect()
}

/// Renders the booking-details audit dialog.
#[component]
pub async fn dialog_view(
    cx: &Cx,
    /// Booking audit payload.
    data: DialogData,
) -> Result<impl View> {
    let b = data.booking;
    let id = b.id;
    let cur = b.currency.clone();
    let rate = b
        .exchange_rate
        .map(|r| format!("{r:.4}"))
        .unwrap_or_else(|| "—".into());
    let status_action = format!("/admin/bookings/{id}/status");
    let current = b.status.to_lowercase();
    let code = b.door_access_code.clone().unwrap_or_default();
    let doc_count = data.documents.len();
    let addon_count = b.addons.len();
    let listing_addons = data.listing_addons;
    let booking_addons = b.addons.clone();
    Ok(view! {
        <dialog
            id="admin-booking-details-dialog"
            data-auto-open=""
            aria-labelledby="booking-dialog-title"
            class="m-auto max-h-[90vh] w-[min(760px,95vw)] overflow-y-auto rounded-xl bg-card p-6 text-card-foreground backdrop:bg-black/50"
        >
            <div class="space-y-5">
                <div class="flex items-start justify-between gap-4">
                    <div>
                        <h2 id="booking-dialog-title" class="text-xl font-semibold">
                            (format!("Reservation {}", b.confirmation_code))
                        </h2>
                        <p class="text-sm text-muted-foreground">
                            (format!(
                                "{} → {} · {} guest(s) · {}",
                                b.date_from,
                                b.date_to,
                                b.number_of_persons,
                                current,
                            ))
                        </p>
                    </div>
                    <button
                        type="button"
                        data-dialog-close=""
                        class="h-10 rounded-lg border border-border px-4 text-sm"
                    >
                        "Close Audit View"
                    </button>
                </div>

                <section class="space-y-2 rounded-lg border border-border p-4">
                    <h3 class="text-sm font-semibold">
                        "Statutory Tri-Currency Financial Audit"
                    </h3>
                    <dl class="grid grid-cols-2 gap-x-6 gap-y-1 text-sm">
                        <dt>"Subtotal"</dt>
                        <dd id="detail-subtotal" class="text-right tabular-nums">
                            (item_amount(&cur, b.sub_total_price))
                        </dd>
                        <dt>"Discount"</dt>
                        <dd class="text-right tabular-nums">
                            (b
                                .discount_value
                                .map(|d| item_amount(&cur, d))
                                .unwrap_or_else(|| "—".into()))
                        </dd>
                        if let Some((label, amount)) = early_bird_line(&cur, &b) {
                            <dt>(label)</dt>
                            <dd id="detail-early-bird" class="text-right tabular-nums">
                                (amount)
                            </dd>
                        }
                        if let Some(code) = b.promo_code.clone() {
                            <dt>(format!("Promo code {code}"))</dt>
                            <dd id="detail-promo" class="text-right tabular-nums">
                                (format!("-{}", item_amount(&cur, b.promo_discount)))
                            </dd>
                        }
                        <dt>"Cleaning fee"</dt>
                        <dd class="text-right tabular-nums">
                            (b
                                .cleaning_fee
                                .map(|d| item_amount(&cur, d))
                                .unwrap_or_else(|| "—".into()))
                        </dd>
                        if b.addons_subtotal > Decimal::ZERO || !b.addons.is_empty() {
                            <dt>"Add-on services"</dt>
                            <dd
                                id="detail-addons-subtotal"
                                class="text-right tabular-nums"
                            >
                                (item_amount(&cur, b.addons_subtotal))
                            </dd>
                        }
                        <dt>"Jamaican GCT"</dt>
                        <dd id="detail-tax" class="text-right tabular-nums">
                            (b
                                .tax_value
                                .map(|d| item_amount(&cur, d))
                                .unwrap_or_else(
                                    || item_amount(&cur, rust_decimal::Decimal::ZERO),
                                ))
                        </dd>
                        <dt>"Platform fee"</dt>
                        <dd class="text-right tabular-nums">
                            (b
                                .platform_fee
                                .map(|d| item_amount(&cur, d))
                                .unwrap_or_else(|| "—".into()))
                        </dd>
                        <dt>"Damage deposit"</dt>
                        <dd class="text-right tabular-nums">
                            (b
                                .damage_deposit
                                .map(|d| item_amount(&cur, d))
                                .unwrap_or_else(|| "—".into()))
                        </dd>
                        <dt class="font-semibold">"Total"</dt>
                        <dd
                            id="detail-total"
                            class="text-right font-semibold tabular-nums"
                        >
                            (money(&cur, b.total_price))
                        </dd>
                        <dt class="text-muted-foreground">
                            "Exchange rate at booking"
                        </dt>
                        <dd class="text-right text-muted-foreground">(rate)</dd>
                    </dl>
                </section>

                <section
                    id="admin-booking-addons-section"
                    class="space-y-2 rounded-lg border border-border p-4"
                >
                    <div class="flex items-center justify-between">
                        <h4 class="text-sm font-semibold">"Add-on services"</h4>
                        <span
                            id="detail-addons-count-badge"
                            class="rounded-full border border-border px-2 py-0.5 text-xs"
                        >
                            (format!("{addon_count} item(s)"))
                        </span>
                    </div>
                    if b.addons.is_empty() {
                        <p class="text-sm text-muted-foreground">
                            "No add-on services attached."
                        </p>
                    } else {
                        <ul
                            id="admin-booking-addons-list"
                            class="divide-y divide-border text-sm"
                        >
                            for a in b.addons {
                                <li
                                    data-booking-addon-id=(a.id.to_string())
                                    class="space-y-1 py-2 first:pt-0 last:pb-0"
                                >
                                    <div
                                        class="flex flex-wrap items-center justify-between gap-2"
                                    >
                                        <div class="flex flex-wrap items-center gap-2">
                                            <span class="font-medium">(a.name.clone())</span>
                                            <span class="badge badge-outline">
                                                (a.pricing_unit.label())
                                            </span>
                                            <span class="text-xs text-muted-foreground">
                                                (format!("Qty {}", a.quantity))
                                            </span>
                                            if a.is_taxable {
                                                <span class="badge badge-ghost">"Taxable"</span>
                                            } else {
                                                <span class="badge badge-ghost">"Non-taxable"</span>
                                            }
                                        </div>
                                        <span class="font-medium tabular-nums">
                                            (format!(
                                                "{}{}",
                                                item_amount(&cur, a.line_subtotal),
                                                if a.line_tax > Decimal::ZERO {
                                                    format!(" + {} GCT", item_amount(&cur, a.line_tax))
                                                } else {
                                                    String::default()
                                                },
                                            ))
                                        </span>
                                    </div>
                                    <p class="text-xs text-muted-foreground">
                                        (format!(
                                            "Unit: {} ({} listing) · {} night(s) · {} guest(s){}",
                                            item_amount(&cur, a.unit_price_payment),
                                            a.unit_price_listing,
                                            a.nights,
                                            a.guests,
                                            a
                                                .service_date
                                                .map(|d| format!(" · Date: {d}"))
                                                .unwrap_or_default(),
                                        ))
                                    </p>
                                    if let Some(note) = a.guest_note.clone() {
                                        <p class="text-xs text-muted-foreground">
                                            "Guest note: "
                                            (note)
                                        </p>
                                    }
                                </li>
                            }
                        </ul>
                    }
                </section>

                door_code_panel(booking_id: id, code: code, message: None)

                <section
                    id="admin-change-requests"
                    class="space-y-2 rounded-lg border border-border p-4"
                >
                    <h4 class="text-sm font-semibold">"Reservation changes"</h4>

                    if let Some(change) = data.pending_change.clone() {
                        let rid = change.id;

                        let from_guest = change.initiated_by_role
                            == ChangeInitiatorRole::Guest;
                        let change_status_label = match change.status {
                            ReservationChangeStatus::Pending => "Pending approval",
                            ReservationChangeStatus::PendingHostQuote => "Awaiting host quote",
                            ReservationChangeStatus::QuotedPendingGuest => {
                                "Quoted · awaiting guest"
                            }
                            ReservationChangeStatus::Approved => "Approved",
                            ReservationChangeStatus::Declined => "Declined",
                            ReservationChangeStatus::Cancelled => "Cancelled",
                            ReservationChangeStatus::Expired => "Expired",
                        };

                        <div class="flex flex-wrap items-center gap-2">
                            <span
                                data-change-status=(change.status.to_string())
                                class="badge badge-outline"
                            >
                                (change_status_label)
                            </span>
                            <p class="text-sm">
                                (format!(
                                    "{} → {}, {} guest(s) · new total {}",
                                    change.proposed_date_from,
                                    change.proposed_date_to,
                                    change.proposed_number_of_persons,
                                    money(&change.currency, change.proposed_total_price),
                                ))
                            </p>
                        </div>
                        if !change.addons_delta.is_empty() {
                            <div class="space-y-1">
                                <p class="text-xs font-medium text-muted-foreground">
                                    "Requested add-on changes"
                                </p>
                                <ul
                                    id="change-request-addons-delta"
                                    class="space-y-1.5 rounded-lg border border-border bg-muted/20 p-3 text-xs"
                                >
                                    for delta in change.addons_delta.clone() {
                                        match delta {
                                            ReservationChangeAddonDelta::Add {
                                                listing_addon_id,
                                                quantity,
                                                service_date,
                                                guest_note,
                                                quoted_unit_price,
                                                declined,
                                                ..
                                            } => {
                                                let meta = listing_addons
                                                    .iter()
                                                    .find(|a| a.id == listing_addon_id);
                                                let addon_name = meta.map_or_else(
                                                    || format!("Add-on {listing_addon_id}"),
                                                    |a| a.name.clone(),
                                                );
                                                let unit_label = meta
                                                    .map(|a| a.pricing_unit.label())
                                                    .unwrap_or("add-on");
                                                let status_hint = if declined {
                                                    " · Declined".to_string()
                                                } else if let Some(price) = quoted_unit_price {
                                                    format!(" · Quoted unit price: {price}")
                                                } else if meta.is_some_and(
                                                    |a| { a.pricing_unit.is_quote_on_request() },
                                                ) {
                                                    " · Quote required".to_string()
                                                } else {
                                                    String::default()
                                                };
                                                <li data-delta-kind="add">
                                                    <span class="font-medium">
                                                        (format!(
                                                            "Add: {addon_name} × {quantity} ({unit_label}){status_hint}",
                                                        ))
                                                    </span>
                                                    if let Some(date) = service_date {
                                                        <span class="text-muted-foreground">
                                                            (format!(" · Date: {date}"))
                                                        </span>
                                                    }
                                                    if let Some(note) = guest_note {
                                                        <p class="text-muted-foreground">
                                                            "Guest note: "
                                                            (note)
                                                        </p>
                                                    }
                                                </li>
                                            }
                                            ReservationChangeAddonDelta::Remove { booking_addon_id } => {
                                                let addon_name = booking_addons
                                                    .iter()
                                                    .find(|a| a.id == booking_addon_id)
                                                    .map_or_else(
                                                        || format!("Add-on {booking_addon_id}"),
                                                        |a| a.name.clone(),
                                                    );
                                                <li data-delta-kind="remove">
                                                    (format!("Remove: {addon_name}"))
                                                </li>
                                            }
                                            ReservationChangeAddonDelta::UpdateServiceDate {
                                                booking_addon_id,
                                                service_date,
                                            } => {
                                                let addon_name = booking_addons
                                                    .iter()
                                                    .find(|a| a.id == booking_addon_id)
                                                    .map_or_else(
                                                        || format!("Add-on {booking_addon_id}"),
                                                        |a| a.name.clone(),
                                                    );
                                                let date_text = service_date.map_or_else(
                                                    || "cleared".to_string(),
                                                    |d| d.to_string(),
                                                );
                                                <li data-delta-kind="update-service-date">
                                                    (format!(
                                                        "Update service date: {addon_name} → {date_text}",
                                                    ))
                                                </li>
                                            }
                                        }
                                    }
                                </ul>
                            </div>
                        }
                        if let Some(reason) = change.pricing_snapshot.promo_lost_reason.clone(

                        ) {
                            <p role="alert" class="text-sm text-destructive">
                                (format!("This change removes the promo discount. {reason}"))
                            </p>
                        }

                        if change.status == ReservationChangeStatus::PendingHostQuote {
                            let quotable_lines = change_quotable_addons(
                                &change.addons_delta,
                                &listing_addons,
                            );
                            <form
                                id="change-request-quote-form"
                                method="post"
                                action=(format!(
                                    "/admin/bookings/{id}/change-requests/{rid}/quote",
                                ))
                                class="space-y-3 rounded-lg border border-border p-3"
                            >
                                <h5
                                    class="text-xs font-semibold tracking-wide text-muted-foreground uppercase"
                                >
                                    "Quote requested add-ons"
                                </h5>
                                for line in quotable_lines {
                                    let price_name = format!(
                                        "{CHANGE_ADDON_PRICE_PREFIX}{}",
                                        line.listing_addon_id,
                                    );
                                    let decline_name = format!(
                                        "{CHANGE_ADDON_DECLINE_PREFIX}{}",
                                        line.listing_addon_id,
                                    );
                                    <div
                                        data-change-quote-addon=(line.listing_addon_id.to_string())
                                        class="space-y-2 rounded-lg border border-border bg-muted/20 p-3 text-sm"
                                    >
                                        <div
                                            class="flex flex-wrap items-center justify-between gap-2"
                                        >
                                            <span class="font-medium">(line.name.clone())</span>
                                            <span class="text-xs text-muted-foreground">
                                                (format!(
                                                    "Qty {}{}",
                                                    line.quantity,
                                                    line
                                                        .service_date
                                                        .map(|d| format!(" · Date: {d}"))
                                                        .unwrap_or_default(),
                                                ))
                                            </span>
                                        </div>
                                        if let Some(note) = line.guest_note.clone() {
                                            <p class="text-xs text-muted-foreground">
                                                "Guest note: "
                                                (note)
                                            </p>
                                        }
                                        <label class="block text-xs text-muted-foreground">
                                            "Quoted unit price (listing currency, >= 0)"
                                            <input
                                                name=(price_name)
                                                type="text"
                                                inputmode="decimal"
                                                placeholder="0.00"
                                                class="mt-1 block h-9 w-full rounded-lg border border-border bg-card px-3 text-sm text-foreground"
                                            />
                                        </label>
                                        <label class="flex items-center gap-2 text-xs">
                                            <input type="checkbox" name=(decline_name) value="on" />
                                            "Decline / omit this add-on"
                                        </label>
                                    </div>
                                }
                                <label class="block text-xs text-muted-foreground">
                                    "Response note to guest (optional)"
                                    <textarea
                                        name="response_note"
                                        rows="2"
                                        maxlength="1000"
                                        class="mt-1 block w-full rounded-lg border border-border bg-card px-3 py-2 text-sm text-foreground"
                                    ></textarea>
                                </label>
                                <button
                                    id="btn-submit-change-quote"
                                    type="submit"
                                    class="h-10 rounded-lg bg-primary px-4 text-sm font-medium text-primary-foreground"
                                >
                                    "Send add-on quote"
                                </button>
                            </form>
                            if from_guest {
                                <form
                                    method="post"
                                    action=(format!(
                                        "/admin/bookings/{id}/change-requests/{rid}/decline",
                                    ))
                                >
                                    <button
                                        type="submit"
                                        class="h-10 rounded-lg border border-border px-4 text-sm"
                                    >
                                        "Decline change"
                                    </button>
                                </form>
                            }
                        } else if change.status
                            == ReservationChangeStatus::QuotedPendingGuest {
                            <p class="text-sm text-muted-foreground">
                                (format!(
                                    "Add-on quote sent — waiting for the guest to accept and settle.{}",
                                    change
                                        .quote_expires_at
                                        .map(
                                            |exp| format!(
                                                    " Expires {}.",
                                                    exp.format("%a %-d %b, %H:%M UTC"),
                                                ),
                                        )
                                        .unwrap_or_default(),
                                ))
                            </p>
                            if !from_guest {
                                <form
                                    method="post"
                                    action=(format!(
                                        "/admin/bookings/{id}/change-requests/{rid}/cancel",
                                    ))
                                >
                                    <button
                                        type="submit"
                                        class="h-10 rounded-lg border border-border px-4 text-sm"
                                    >
                                        "Withdraw proposal"
                                    </button>
                                </form>
                            }
                        } else if from_guest {
                            <div class="flex gap-2">
                                <form
                                    method="post"
                                    action=(format!(
                                        "/admin/bookings/{id}/change-requests/{rid}/approve",
                                    ))
                                >
                                    <button
                                        type="submit"
                                        class="h-10 rounded-lg bg-primary px-4 text-sm font-medium text-primary-foreground"
                                    >
                                        "Approve change"
                                    </button>
                                </form>

                                <form
                                    method="post"
                                    action=(format!(
                                        "/admin/bookings/{id}/change-requests/{rid}/decline",
                                    ))
                                >
                                    <button
                                        type="submit"
                                        class="h-10 rounded-lg border border-border px-4 text-sm"
                                    >
                                        "Decline change"
                                    </button>
                                </form>
                            </div>
                        } else {
                            <p class="text-sm text-muted-foreground">
                                "Waiting for the guest to respond."
                            </p>

                            <form
                                method="post"
                                action=(format!(
                                    "/admin/bookings/{id}/change-requests/{rid}/cancel",
                                ))
                            >
                                <button
                                    type="submit"
                                    class="h-10 rounded-lg border border-border px-4 text-sm"
                                >
                                    "Withdraw proposal"
                                </button>
                            </form>
                        }
                    } else {
                        <form
                            method="post"
                            action=(format!("/admin/bookings/{id}/change-requests"))
                            class="flex flex-wrap items-end gap-2"
                        >
                            <label class="text-xs text-muted-foreground">
                                "New check-in"
                                <input
                                    type="text"
                                    data-date-picker=""
                                    placeholder="yyyy-mm-dd"
                                    pattern="\\d{4}-\\d{2}-\\d{2}"
                                    name="check_in"
                                    required=(true)
                                    class="mt-1 block h-10 rounded-lg border border-border bg-card px-3 text-sm"
                                />
                            </label>

                            <label class="text-xs text-muted-foreground">
                                "New check-out"
                                <input
                                    type="text"
                                    data-date-picker=""
                                    placeholder="yyyy-mm-dd"
                                    pattern="\\d{4}-\\d{2}-\\d{2}"
                                    name="check_out"
                                    required=(true)
                                    class="mt-1 block h-10 rounded-lg border border-border bg-card px-3 text-sm"
                                />
                            </label>

                            <button
                                type="submit"
                                class="h-10 rounded-lg border border-border px-4 text-sm"
                            >
                                "Propose change to guest"
                            </button>
                        </form>
                    }
                </section>

                <section class="space-y-2 rounded-lg border border-border p-4">
                    <h4 class="text-sm font-semibold">"Status"</h4>
                    <form method="post" action=(status_action) class="flex gap-2">
                        <label for="detail-status" class="sr-only">
                            "Booking status"
                        </label>
                        <select
                            id="detail-status"
                            name="status"
                            class="h-10 rounded-lg border border-border bg-card px-3 text-sm"
                        >
                            for s in data.status_options.iter() {
                                <option value=(s) selected=(current == *s)>(s)</option>
                            }
                        </select>
                        <button
                            type="submit"
                            class="h-10 rounded-lg border border-border px-4 text-sm"
                        >
                            "Update status"
                        </button>
                    </form>
                    if data.show_quote {
                        <button
                            type="button"
                            hx-get=(format!("/admin/bookings/{id}/cancellation-quote"))
                            hx-target="#admin-quote-slot"
                            hx-swap="innerHTML"
                            class="text-sm font-medium"
                        >
                            "Show refund quote"
                        </button>
                        <div id="admin-quote-slot"></div>
                    }
                </section>

                <section
                    id="admin-booking-documents-section"
                    class="space-y-2 rounded-lg border border-border p-4"
                >
                    <div class="flex items-center justify-between">
                        <h4 class="text-sm font-semibold">"Statutory tax documents"</h4>
                        <span
                            id="detail-docs-count-badge"
                            class="rounded-full border border-border px-2 py-0.5 text-xs"
                        >
                            (format!("{doc_count} document(s)"))
                        </span>
                    </div>
                    <ul id="admin-booking-documents-list" class="space-y-1 text-sm">
                        if data.documents.is_empty() {
                            <li class="text-muted-foreground">
                                "No documents issued yet."
                            </li>
                        }
                        for d in data.documents {
                            <li>
                                <a
                                    href=(format!(
                                        "/admin/bookings/{id}/documents/{}",
                                        d.document_number,
                                    ))
                                >
                                    (d.document_number.clone())
                                </a>
                                " · "
                                (format!("{:?}", d.status))
                            </li>
                        }
                    </ul>
                </section>
            </div>
        </dialog>
    })
}

/// The booking-details dialog fragment.
#[page("/admin/bookings/{id}")]
pub async fn booking_dialog(cx: &Cx) -> Result<impl View> {
    let user = host_or_admin(cx).await?;
    let booking = managed_booking(cx, &user, id(cx)).await?;
    let token = service_token(cx, &user)?;
    let documents = get_api_client(cx)
        .list_booking_documents(booking.id, Some(&token))
        .await
        .unwrap_or_default();
    let pending_change = get_api_client(cx)
        .list_reservation_change_requests(booking.id, Some(&token))
        .await
        .unwrap_or_default()
        .into_iter()
        .find(|r| r.status.is_active());
    let listing_addons = if pending_change
        .as_ref()
        .is_some_and(|c| !c.addons_delta.is_empty())
    {
        get_api_client(cx)
            .list_listing_addons(booking.listing_id, Some(&token), true)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let status_options = status_options(user.role, &booking.status.to_lowercase());
    let data = DialogData {
        booking,
        documents,
        pending_change,
        listing_addons,
        show_quote: user.role == AdminRole::Admin,
        status_options,
    };
    Ok(view! { dialog_view(data: data) })
}

/// Sets or clears the keyless door code (hosts of the listing and admins).
#[page(POST "/admin/bookings/{id}/door-code")]
pub async fn save_door_code(
    cx: &Cx,
    /// The door code form.
    Form(form): Form<DoorCodeForm>,
) -> Result<impl View> {
    let user = host_or_admin(cx).await?;
    let booking = managed_booking(cx, &user, id(cx)).await?;
    let token = service_token(cx, &user)?;
    let code: String = form.door_access_code.trim().chars().take(32).collect();
    let request = UpdatedBookingRequest {
        door_access_code: Some(code.clone()),
        ..Default::default()
    };
    let (saved, message) = match get_api_client(cx)
        .update_booking_with_auth(booking.id, &request, Some(&token))
        .await
    {
        Ok(updated) => (
            updated.door_access_code.unwrap_or_default(),
            "Door access code updated successfully.".to_string(),
        ),
        Err(e) => {
            tracing::info!("door code rejected: {e}");
            (
                booking.door_access_code.clone().unwrap_or_default(),
                "The door code could not be saved.".to_string(),
            )
        }
    };
    let id = booking.id;
    let oob_code = saved.clone();
    Ok(view! {
        door_code_panel(booking_id: id, code: saved, message: Some(message))
        details_button(booking_id: id, door_code: oob_code, oob: true)
    })
}

/// Changes the booking status (hosts of the listing and admins), then
/// returns to the schedule.
#[page(POST "/admin/bookings/{id}/status")]
pub async fn update_status(
    cx: &Cx,
    /// The status form.
    Form(form): Form<StatusForm>,
) -> Result<()> {
    let user = host_or_admin(cx).await?;
    let booking = managed_booking(cx, &user, id(cx)).await?;
    if !STATUSES.contains(&form.status.as_str()) {
        return Err(web_client::app_error("unknown status").into());
    }
    let token = service_token(cx, &user)?;
    let request = UpdatedBookingRequest {
        status: Some(form.status.clone()),
        ..Default::default()
    };
    get_api_client(cx)
        .update_booking_with_auth(booking.id, &request, Some(&token))
        .await
        .map_err(web_client::app_error)?;
    tracing::info!(booking_id = %booking.id, status = %form.status, "booking status changed");
    Err(topcoat::router::error::see_other("/admin/bookings").into())
}

/// Refund quote for a booking: administrators only (decision D8).
#[page("/admin/bookings/{id}/cancellation-quote")]
pub async fn admin_cancellation_quote(cx: &Cx) -> Result<impl View> {
    let user = admin_only(cx).await?;
    let booking = managed_booking(cx, &user, id(cx)).await?;
    let token = service_token(cx, &user)?;
    let quote = get_api_client(cx)
        .get_cancellation_quote_as(booking.id, &token)
        .await
        .map_err(web_client::app_error)?;
    let cur = booking.currency;
    let pct = (quote.policy_pct * rust_decimal::Decimal::ONE_HUNDRED).round();
    Ok(view! {
        <dl id="admin-cancellation-quote" class="mt-2 space-y-1 text-sm">
            <div class="flex justify-between">
                <dt>"Refund schedule"</dt>
                <dd>(format!("{pct}% of accommodation"))</dd>
            </div>
            <div class="flex justify-between font-medium">
                <dt>"Refund total"</dt>
                <dd>(money(&cur, quote.refund_total))</dd>
            </div>
            <div class="flex justify-between text-muted-foreground">
                <dt>"Retained"</dt>
                <dd>(money(&cur, quote.retained_total))</dd>
            </div>
        </dl>
    })
}

/// A booking's tax document, for its host or an admin.
#[page("/admin/bookings/{id}/documents/{number}")]
pub async fn admin_document(cx: &Cx) -> Result<impl View> {
    let user = host_or_admin(cx).await?;
    let booking = managed_booking(cx, &user, id(cx)).await?;
    let token = service_token(cx, &user)?;
    let number = number(cx).to_string();
    let doc = get_api_client(cx)
        .get_booking_document_by_number(booking.id, &number, Some(&token))
        .await
        .map_err(|_| not_found())?;
    Ok(view! {
        <div class="mx-auto max-w-4xl space-y-4">
            <div class="no-print flex justify-between">
                <a href="/admin/bookings" class="text-sm">"← Bookings"</a>
                <button
                    type="button"
                    data-print=""
                    class="h-10 rounded-lg bg-primary px-4 text-sm font-medium text-primary-foreground"
                >
                    "Print / Download PDF"
                </button>
            </div>
            tax_document_view(doc: doc)
        </div>
    })
}

path_param!(request_id);

/// Proposed dates for a host/admin change proposal.
#[derive(Deserialize)]
pub struct ProposeForm {
    /// New check-in.
    pub check_in: NaiveDate,
    /// New check-out.
    pub check_out: NaiveDate,
}

/// Proposes new dates to the guest (the guest accepts or declines).
#[page(POST "/admin/bookings/{id}/change-requests")]
pub async fn propose_change(
    cx: &Cx,
    /// The proposal form.
    Form(form): Form<ProposeForm>,
) -> Result<()> {
    let user = host_or_admin(cx).await?;
    let booking = managed_booking(cx, &user, id(cx)).await?;
    if form.check_out <= form.check_in {
        return Err(web_client::app_error("check-out must be after check-in").into());
    }
    let token = service_token(cx, &user)?;
    let request = CreateReservationChangeRequest {
        date_from: Some(form.check_in),
        date_to: Some(form.check_out),
        num_adults: None,
        num_children: None,
        num_infants: None,
        num_pets: None,
        reason: Some("Proposed by the host".to_string()),
        addons_delta: Vec::new(),
    };
    get_api_client(cx)
        .create_reservation_change_request(booking.id, &request, Some(&token))
        .await
        .map_err(web_client::app_error)?;
    Err(topcoat::router::error::see_other("/admin/bookings").into())
}

/// What a host/admin can do with a pending change request.
#[derive(Clone, Copy)]
enum ChangeAction {
    Approve,
    Decline,
    Withdraw,
}

async fn respond(cx: &Cx, action: ChangeAction) -> Result<()> {
    let user = host_or_admin(cx).await?;
    let booking = managed_booking(cx, &user, id(cx)).await?;
    let request_id = Uuid::parse_str(request_id(cx)).map_err(|_| not_found())?;
    let token = service_token(cx, &user)?;
    let api = get_api_client(cx);
    let note = RespondReservationChangeRequest::default();
    let result = match action {
        ChangeAction::Approve => {
            api.approve_reservation_change_request(booking.id, request_id, &note, Some(&token))
                .await
        }
        ChangeAction::Decline => {
            api.decline_reservation_change_request(booking.id, request_id, &note, Some(&token))
                .await
        }
        ChangeAction::Withdraw => {
            api.cancel_reservation_change_request(booking.id, request_id, Some(&token))
                .await
        }
    };
    result.map_err(web_client::app_error)?;
    tracing::info!(booking_id = %booking.id, request_id = %request_id, "change request answered");
    Err(topcoat::router::error::see_other("/admin/bookings").into())
}

/// Prefix for per-line add-on quote prices on reservation change requests.
const CHANGE_ADDON_PRICE_PREFIX: &str = "addon_price:";
/// Prefix for per-line add-on decline checkboxes on reservation change requests.
const CHANGE_ADDON_DECLINE_PREFIX: &str = "addon_decline:";

#[derive(Debug, Clone)]
struct QuotableChangeAddon {
    listing_addon_id: Uuid,
    name: String,
    quantity: i32,
    service_date: Option<NaiveDate>,
    guest_note: Option<String>,
}

fn change_quotable_addons(
    deltas: &[ReservationChangeAddonDelta],
    listing_addons: &[ListingAddonDto],
) -> Vec<QuotableChangeAddon> {
    deltas
        .iter()
        .filter_map(|delta| match delta {
            ReservationChangeAddonDelta::Add {
                listing_addon_id,
                quantity,
                service_date,
                guest_note,
                quoted_unit_price,
                declined,
                ..
            } => {
                let meta = listing_addons.iter().find(|a| a.id == *listing_addon_id);
                let is_quote_unit = meta.map_or(quoted_unit_price.is_none() && !declined, |a| {
                    a.pricing_unit.is_quote_on_request()
                });
                if !is_quote_unit {
                    return None;
                }
                Some(QuotableChangeAddon {
                    listing_addon_id: *listing_addon_id,
                    name: meta
                        .map_or_else(|| format!("Add-on {listing_addon_id}"), |a| a.name.clone()),
                    quantity: *quantity,
                    service_date: *service_date,
                    guest_note: guest_note.clone(),
                })
            }
            ReservationChangeAddonDelta::Remove { .. }
            | ReservationChangeAddonDelta::UpdateServiceDate { .. } => None,
        })
        .collect()
}

/// Host or admin per-line quote form for a `pending_host_quote` change request.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChangeQuoteForm {
    /// Optional note from host/admin to the guest.
    #[serde(default)]
    pub response_note: String,
    /// Dynamic per-line fields (`addon_price:<uuid>`, `addon_decline:<uuid>`).
    #[serde(flatten)]
    pub rest: HashMap<String, String>,
}

/// Parses and validates [`ChangeQuoteForm`] against `deltas` and `listing_addons`.
pub fn parse_change_quote_form(
    form: &ChangeQuoteForm,
    deltas: &[ReservationChangeAddonDelta],
    listing_addons: &[ListingAddonDto],
) -> std::result::Result<QuoteReservationChangeRequest, String> {
    let note = form.response_note.trim();
    if note.chars().count() > 1000 {
        return Err("Response note cannot exceed 1000 characters.".to_string());
    }
    let quotable = change_quotable_addons(deltas, listing_addons);
    let mut addon_quotes = Vec::with_capacity(quotable.len());
    for line in quotable {
        let declined = form.rest.contains_key(&format!(
            "{CHANGE_ADDON_DECLINE_PREFIX}{}",
            line.listing_addon_id
        ));
        if declined {
            addon_quotes.push(ReservationChangeAddonQuoteInput {
                listing_addon_id: line.listing_addon_id,
                unit_price: None,
                declined: true,
            });
            continue;
        }
        let raw = form
            .rest
            .get(&format!(
                "{CHANGE_ADDON_PRICE_PREFIX}{}",
                line.listing_addon_id
            ))
            .map_or("", |s| s.trim());
        if raw.is_empty() {
            return Err(format!(
                "Enter a unit price (>= 0) or decline {}.",
                line.name
            ));
        }
        let parsed = Decimal::from_str(raw)
            .map_err(|_| format!("Enter the price for {} as a valid decimal >= 0.", line.name))?;
        validate_non_negative_price(parsed).map_err(|_| {
            format!(
                "Enter the price for {} as 0 or more with at most 2 decimal places.",
                line.name
            )
        })?;
        addon_quotes.push(ReservationChangeAddonQuoteInput {
            listing_addon_id: line.listing_addon_id,
            unit_price: Some(parsed),
            declined: false,
        });
    }
    Ok(QuoteReservationChangeRequest {
        addon_quotes,
        response_note: (!note.is_empty()).then(|| note.to_string()),
    })
}

/// Quotes `quote_on_request` add-ons on a `pending_host_quote` reservation change request.
#[page(POST "/admin/bookings/{id}/change-requests/{request_id}/quote")]
pub async fn quote_change(
    cx: &Cx,
    /// Submitted per-line add-on quote form.
    Form(form): Form<ChangeQuoteForm>,
) -> Result<()> {
    let user = host_or_admin(cx).await?;
    let booking = managed_booking(cx, &user, id(cx)).await?;
    let request_id = Uuid::parse_str(request_id(cx)).map_err(|_| not_found())?;
    let token = service_token(cx, &user)?;
    let api = get_api_client(cx);
    let change = api
        .list_reservation_change_requests(booking.id, Some(&token))
        .await
        .map_err(web_client::app_error)?
        .into_iter()
        .find(|r| r.id == request_id)
        .ok_or_else(not_found)?;
    let listing_addons = api
        .list_listing_addons(booking.listing_id, Some(&token), true)
        .await
        .unwrap_or_default();
    let payload = parse_change_quote_form(&form, &change.addons_delta, &listing_addons)
        .map_err(web_client::app_error)?;
    match api
        .quote_change_request(&token, booking.id, request_id, &payload)
        .await
    {
        Ok(_) => {
            tracing::info!(
                booking_id = %booking.id,
                request_id = %request_id,
                actor_id = %user.user_id,
                "reservation change add-on quote sent"
            );
            Err(topcoat::router::error::see_other("/admin/bookings").into())
        }
        Err(UserCallError::Unauthorized) => Err(forbidden().into()),
        Err(e) => Err(web_client::app_error(e).into()),
    }
}

/// Approves a guest's change request.
#[page(POST "/admin/bookings/{id}/change-requests/{request_id}/approve")]
pub async fn approve_change(cx: &Cx) -> Result<()> {
    respond(cx, ChangeAction::Approve).await
}

/// Declines a guest's change request.
#[page(POST "/admin/bookings/{id}/change-requests/{request_id}/decline")]
pub async fn decline_change(cx: &Cx) -> Result<()> {
    respond(cx, ChangeAction::Decline).await
}

/// Withdraws a host/admin proposal.
#[page(POST "/admin/bookings/{id}/change-requests/{request_id}/cancel")]
pub async fn withdraw_change(cx: &Cx) -> Result<()> {
    respond(cx, ChangeAction::Withdraw).await
}

/// The early-bird row (#146): "Early bird (10%)" and "-$60.00", or `None`
/// when the booking has no early-bird discount.
fn early_bird_line(currency: &str, b: &BookingResponse) -> Option<(String, String)> {
    (b.early_bird_discount > Decimal::ZERO).then(|| {
        let label = b.early_bird_percent.map_or_else(
            || "Early bird".to_string(),
            |p| format!("Early bird ({}%)", p.normalize()),
        );
        (
            label,
            format!("-{}", item_amount(currency, b.early_bird_discount)),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_may_confirm_pending_or_cancel() {
        assert_eq!(
            status_options(AdminRole::Host, "pending"),
            ["pending", "confirmed", "cancelled"]
        );
        assert_eq!(
            status_options(AdminRole::Host, "confirmed"),
            ["confirmed", "cancelled"]
        );
        assert_eq!(status_options(AdminRole::Host, "cancelled"), ["cancelled"]);
        assert_eq!(status_options(AdminRole::Admin, "pending"), STATUSES);
    }

    #[test]
    fn change_quote_form_parses_quote_on_request_lines_and_declines() {
        let chef_id = Uuid::from_u128(51);
        let butler_id = Uuid::from_u128(52);
        let now = chrono::Utc::now();
        let listing_addons = vec![
            ListingAddonDto {
                id: chef_id,
                listing_id: Uuid::nil(),
                catalogue_id: None,
                name: "Private Chef".into(),
                description: String::default(),
                pricing_unit: common::addon::AddonPricingUnit::QuoteOnRequest,
                unit_price: None,
                is_taxable: true,
                min_quantity: 1,
                max_quantity: 5,
                date_mode: common::addon::AddonDateMode::Optional,
                note_prompt: None,
                is_active: true,
                sort_order: 1,
                created_at: now,
                updated_at: now,
            },
            ListingAddonDto {
                id: butler_id,
                listing_id: Uuid::nil(),
                catalogue_id: None,
                name: "Butler".into(),
                description: String::default(),
                pricing_unit: common::addon::AddonPricingUnit::QuoteOnRequest,
                unit_price: None,
                is_taxable: false,
                min_quantity: 1,
                max_quantity: 5,
                date_mode: common::addon::AddonDateMode::None,
                note_prompt: None,
                is_active: true,
                sort_order: 2,
                created_at: now,
                updated_at: now,
            },
        ];
        let deltas = vec![
            ReservationChangeAddonDelta::Add {
                listing_addon_id: chef_id,
                quantity: 1,
                service_date: None,
                guest_note: None,
                expected_unit_price: None,
                expected_is_taxable: None,
                quoted_unit_price: None,
                declined: false,
            },
            ReservationChangeAddonDelta::Add {
                listing_addon_id: butler_id,
                quantity: 1,
                service_date: None,
                guest_note: None,
                expected_unit_price: None,
                expected_is_taxable: None,
                quoted_unit_price: None,
                declined: false,
            },
        ];
        let mut rest = HashMap::new();
        rest.insert(
            format!("{CHANGE_ADDON_PRICE_PREFIX}{chef_id}"),
            "275.50".into(),
        );
        rest.insert(
            format!("{CHANGE_ADDON_DECLINE_PREFIX}{butler_id}"),
            "on".into(),
        );
        let form = ChangeQuoteForm {
            response_note: "Happy to cook!".into(),
            rest,
        };
        let parsed = parse_change_quote_form(&form, &deltas, &listing_addons);
        assert!(parsed.is_ok(), "{parsed:?}");
        if let Ok(req) = parsed {
            assert_eq!(req.addon_quotes.len(), 2);
            assert_eq!(req.addon_quotes[0].unit_price, Some(Decimal::new(27550, 2)));
            assert!(!req.addon_quotes[0].declined);
            assert_eq!(req.addon_quotes[1].unit_price, None);
            assert!(req.addon_quotes[1].declined);
            assert_eq!(req.response_note.as_deref(), Some("Happy to cook!"));
        }
    }

    /// The dialog's sample booking: 3 nights, one add-on, no early bird.
    fn sample_booking(now: chrono::DateTime<chrono::Utc>) -> BookingResponse {
        use common::addon::BookingAddonSnapshot;
        use common::models::BookingMetadataResponse;
        let booking_id = Uuid::from_u128(100);
        let listing_id = Uuid::from_u128(101);
        let date = NaiveDate::from_ymd_opt(2027, 4, 1).unwrap_or(NaiveDate::MIN);
        let date_to = NaiveDate::from_ymd_opt(2027, 4, 4).unwrap_or(NaiveDate::MIN);
        BookingResponse {
            early_bird_percent: None,
            early_bird_discount: rust_decimal::Decimal::ZERO,
            id: booking_id,
            confirmation_code: "OP12345".into(),
            guest_id: Uuid::from_u128(103),
            listing_id,
            status: "confirmed".into(),
            date_from: date,
            date_to,
            currency: "USD".into(),
            daily_rate: Decimal::new(20000, 2),
            number_of_persons: 2,
            total_days: 3,
            sub_total_price: Decimal::new(60000, 2),
            discount_value: None,
            tax_value: Some(Decimal::new(10500, 2)),
            total_price: Decimal::new(80500, 2),
            cancellation_policy: "Flexible".into(),
            metadata: BookingMetadataResponse::default(),
            review_eligibility: None,
            door_access_code: None,
            cleaning_fee: None,
            damage_deposit: None,
            platform_fee: None,
            tax_rate: Some(Decimal::new(15, 2)),
            exchange_rate: Some(Decimal::ONE),
            promo_code: None,
            promo_discount: Decimal::ZERO,
            addons_subtotal: Decimal::new(10000, 2),
            taxable_addons_subtotal: Decimal::new(10000, 2),
            addons: vec![BookingAddonSnapshot {
                id: Uuid::from_u128(104),
                booking_id,
                listing_addon_id: Some(Uuid::from_u128(105)),
                catalogue_id: None,
                name: "Transfer <script>alert(1)</script>".into(),
                pricing_unit: common::addon::AddonPricingUnit::PerTrip,
                unit_price_listing: Decimal::new(10000, 2),
                unit_price_payment: Decimal::new(10000, 2),
                quantity: 1,
                nights: 3,
                guests: 2,
                service_date: Some(date),
                guest_note: Some("Flight <b>AA123</b>".into()),
                is_taxable: true,
                line_subtotal: Decimal::new(10000, 2),
                line_tax: Decimal::new(1500, 2),
                created_at: now,
            }],
            listing_location: None,
            created_at: now,
            updated_at: now,
        }
    }

    async fn dialog_html(booking: BookingResponse) -> String {
        let cx = &Cx::default();
        use topcoat::view::ViewExt;
        let data = DialogData {
            booking,
            documents: Vec::new(),
            pending_change: None,
            listing_addons: Vec::new(),
            show_quote: false,
            status_options: vec!["confirmed"],
        };
        match view! { dialog_view(data: data) }.first().await {
            Ok(h) => h.render(cx),
            Err(e) => panic!("render failed: {e}"),
        }
    }

    /// #146: the dialog shows the early-bird row only with a discount.
    #[tokio::test]
    async fn early_bird_admin_views_detail_row() {
        let now = chrono::Utc::now();
        let plain = dialog_html(sample_booking(now)).await;
        assert!(!plain.contains("detail-early-bird"), "{plain}");

        let early = BookingResponse {
            early_bird_percent: Some(Decimal::new(125, 1)),
            early_bird_discount: Decimal::new(7500, 2),
            ..sample_booking(now)
        };
        let out = dialog_html(early).await;
        assert!(out.contains("Early bird (12.5%)"), "{out}");
        assert!(out.contains(r#"id="detail-early-bird""#), "{out}");
        assert!(out.contains("75.00"), "{out}");
    }

    #[tokio::test]
    async fn dialog_renders_booking_addons_addons_delta_and_pending_host_quote_form() {
        use common::models::{ChangeSettlementStatus, ReservationChangePricingSnapshot};
        use topcoat::view::ViewExt;

        let cx = &Cx::default();
        let now = chrono::Utc::now();
        let booking_id = Uuid::from_u128(100);
        let listing_id = Uuid::from_u128(101);
        let chef_id = Uuid::from_u128(102);
        let date = NaiveDate::from_ymd_opt(2027, 4, 1).unwrap_or(NaiveDate::MIN);
        let date_to = NaiveDate::from_ymd_opt(2027, 4, 4).unwrap_or(NaiveDate::MIN);

        let booking = sample_booking(now);
        let listing_addons = vec![ListingAddonDto {
            id: chef_id,
            listing_id,
            catalogue_id: None,
            name: "Private Chef".into(),
            description: String::default(),
            pricing_unit: common::addon::AddonPricingUnit::QuoteOnRequest,
            unit_price: None,
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 5,
            date_mode: common::addon::AddonDateMode::Optional,
            note_prompt: None,
            is_active: true,
            sort_order: 1,
            created_at: now,
            updated_at: now,
        }];
        let change = ReservationChangeRequestResponse {
            id: Uuid::from_u128(106),
            booking_id,
            listing_id,
            initiated_by_id: Uuid::from_u128(103),
            initiated_by_role: ChangeInitiatorRole::Guest,
            status: ReservationChangeStatus::PendingHostQuote,
            previous_date_from: date,
            previous_date_to: date_to,
            proposed_date_from: date,
            proposed_date_to: date_to,
            previous_number_of_persons: 2,
            proposed_number_of_persons: 2,
            proposed_num_adults: 2,
            proposed_num_children: 0,
            proposed_num_infants: 0,
            proposed_num_pets: 0,
            currency: "USD".into(),
            previous_total_price: Decimal::new(80500, 2),
            proposed_total_price: Decimal::new(80500, 2),
            balance_due: Decimal::ZERO,
            previous_net_payout: Decimal::new(63000, 2),
            proposed_net_payout: Decimal::new(63000, 2),
            host_payout_delta: Decimal::ZERO,
            pricing_snapshot: ReservationChangePricingSnapshot {
                early_bird: None,
                early_bird_discount: rust_decimal::Decimal::ZERO,
                daily_rate: Decimal::new(20000, 2),
                total_days: 3,
                extra_guests: 0,
                extra_guest_fee_per_night: Decimal::ZERO,
                extra_guest_fee_total: Decimal::ZERO,
                sub_total_price: Decimal::new(60000, 2),
                discount_value: None,
                discounted_subtotal: Decimal::new(60000, 2),
                cleaning_fee: Decimal::ZERO,
                promo_stay_discount: Decimal::ZERO,
                promo_cleaning_discount: Decimal::ZERO,
                cleaning_net: Decimal::ZERO,
                promo_retained: false,
                promo_lost_reason: None,
                addons_subtotal: Decimal::new(10000, 2),
                taxable_addons_subtotal: Decimal::new(10000, 2),
                addons: Vec::new(),
                damage_deposit: Decimal::ZERO,
                platform_fee: Decimal::ZERO,
                tax_rate: Decimal::new(15, 2),
                tax_value: Some(Decimal::new(10500, 2)),
                fee_breakdown: Vec::new(),
                total_price: Decimal::new(80500, 2),
                host_gross_amount: Decimal::new(70000, 2),
                host_platform_fee_amount: Decimal::new(7000, 2),
                host_net_payout_amount: Decimal::new(63000, 2),
            },
            addons_delta: vec![ReservationChangeAddonDelta::Add {
                listing_addon_id: chef_id,
                quantity: 1,
                service_date: Some(date),
                guest_note: Some("Seafood <script>alert(2)</script>".into()),
                expected_unit_price: None,
                expected_is_taxable: None,
                quoted_unit_price: None,
                declined: false,
            }],
            requires_host_quote: true,
            quote_expires_at: None,
            settlement_status: ChangeSettlementStatus::NotRequired,
            gateway_reference: None,
            reason: None,
            responder_id: None,
            response_note: None,
            responded_at: None,
            expires_at_date: date,
            created_at: now,
            updated_at: now,
        };
        let data = DialogData {
            booking,
            documents: Vec::new(),
            pending_change: Some(change),
            listing_addons,
            show_quote: false,
            status_options: vec!["confirmed", "cancelled"],
        };
        let out = match view! { dialog_view(data: data) }.first().await {
            Ok(h) => h.render(cx),
            Err(e) => panic!("render failed: {e}"),
        };
        assert!(out.contains("admin-booking-addons-list"), "{out}");
        assert!(out.contains("detail-addons-subtotal"), "{out}");
        assert!(out.contains("change-request-addons-delta"), "{out}");
        assert!(out.contains("change-request-quote-form"), "{out}");
        assert!(out.contains(&format!("addon_price:{chef_id}")), "{out}");
        assert!(!out.contains("<script>alert(1)</script>"), "{out}");
        assert!(!out.contains("<b>AA123</b>"), "{out}");
        assert!(!out.contains("<script>alert(2)</script>"), "{out}");
    }
}
