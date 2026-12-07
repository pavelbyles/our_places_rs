//! Post-booking reservation changes: dates, guests, add-on additions/removals/date
//! updates, live quote previews, and guest acceptance of host-quoted changes.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use common::addon::{AddonDateMode, BookingAddonSnapshot, ListingAddonDto};
use common::models::{
    BookingResponse, ChangeInitiatorRole, CreateReservationChangeRequest,
    ReservationChangeAddonDelta, ReservationChangeQuoteRequest, ReservationChangeQuoteResponse,
    ReservationChangeRequestResponse, ReservationChangeStatus, RespondReservationChangeRequest,
};
use rust_decimal::Decimal;
use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::see_other, page, path_param},
    view::{View, component, view},
};
use web_client::{client::UserCallError, get_api_client};

use crate::addons::{
    addon_error_message, converted_addon_price, parse_selected_addons, pricing_unit_label,
};
use crate::l10n::{active, error_text, money, path, t};
use crate::pages::bookings::{stay_line, utc_time};
use crate::support::{guest, owned_booking, parse_booking_id, service_token};
use common::locale::SupportedLocale;
use web_ui_common::l10n::plain;

path_param!(id);
path_param!(request_id);

/// Change-dates and add-on modification form fields.
#[derive(Deserialize, Clone, Default)]
pub struct ChangeForm {
    /// Proposed check-in.
    pub check_in: Option<NaiveDate>,
    /// Proposed check-out.
    pub check_out: Option<NaiveDate>,
    /// Adults.
    #[serde(default)]
    pub adults: Option<u32>,
    /// Children.
    #[serde(default)]
    pub children: Option<u32>,
    /// Infants.
    #[serde(default)]
    pub infants: Option<u32>,
    /// Pets.
    #[serde(default)]
    pub pets: Option<u32>,
    /// Optional note for the host.
    #[serde(default)]
    pub reason: String,
    /// Dynamic add-on fields (`remove_booking_addon_<id>`, `existing_addon_date_<id>`,
    /// `addon_selected_<id>`, `addon_qty_<id>`, `addon_date_<id>`, `addon_note_<id>`,
    /// `addon_expected_price_<id>`, `addon_expected_taxable_<id>`).
    #[serde(flatten, default)]
    pub fields: BTreeMap<String, String>,
}

impl ChangeForm {
    /// The dates, if check-out is after check-in.
    fn dates(&self, cx: &Cx) -> std::result::Result<(NaiveDate, NaiveDate), String> {
        match (self.check_in, self.check_out) {
            (Some(a), Some(b)) if b > a => Ok((a, b)),
            (Some(_), Some(_)) => Err(plain(cx, t!(change_error_order))),
            _ => Err(plain(cx, t!(change_error_missing))),
        }
    }
}

/// A change request's status as the guest reads it.
fn change_status_label(cx: &Cx, status: ReservationChangeStatus) -> String {
    let text = match status {
        ReservationChangeStatus::Pending => t!(change_status_pending),
        ReservationChangeStatus::PendingHostQuote => t!(change_status_pending_host_quote),
        ReservationChangeStatus::QuotedPendingGuest => t!(change_status_quoted),
        ReservationChangeStatus::Approved => t!(change_status_approved),
        ReservationChangeStatus::Declined => t!(change_status_declined),
        ReservationChangeStatus::Cancelled => t!(change_status_cancelled),
        ReservationChangeStatus::Expired => t!(change_status_expired),
    };
    plain(cx, text)
}

/// "{name} (×{quantity} {unit})" for a priced add-on line.
fn addon_line_name(
    cx: &Cx,
    name: &str,
    quantity: i32,
    unit: common::addon::AddonPricingUnit,
) -> String {
    plain(
        cx,
        t!(
            change_addon_line,
            name: name,
            quantity: quantity.to_string(),
            unit: pricing_unit_label(cx, unit)
        ),
    )
}

/// The promo-lost notice: the host's English reason is appended only in
/// English.
fn promo_lost_text(cx: &Cx, reason: &str) -> String {
    let lead = plain(cx, t!(booking_change_promo_lost));
    match active(cx) {
        SupportedLocale::En => format!("{lead} {reason}"),
        _ => lead,
    }
}

/// Builds `addons_delta` from existing booking add-ons (removals and service-date
/// updates) plus newly selected listing add-ons.
pub fn build_addons_delta(
    fields: &BTreeMap<String, String>,
    existing_addons: &[BookingAddonSnapshot],
    listing_addons: &[ListingAddonDto],
) -> Vec<ReservationChangeAddonDelta> {
    let mut deltas = Vec::new();

    for existing in existing_addons {
        let remove_key = format!("remove_booking_addon_{}", existing.id);
        let removed = fields
            .get(&remove_key)
            .is_some_and(|v| !v.trim().is_empty());
        if removed {
            deltas.push(ReservationChangeAddonDelta::Remove {
                booking_addon_id: existing.id,
            });
            continue;
        }
        let date_key = format!("existing_addon_date_{}", existing.id);
        if let Some(raw_date) = fields.get(&date_key) {
            let trimmed = raw_date.trim();
            let parsed = if trimmed.is_empty() {
                None
            } else {
                NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").ok()
            };
            if parsed != existing.service_date {
                deltas.push(ReservationChangeAddonDelta::UpdateServiceDate {
                    booking_addon_id: existing.id,
                    service_date: parsed,
                });
            }
        }
    }

    for sel in parse_selected_addons(fields, listing_addons) {
        deltas.push(ReservationChangeAddonDelta::Add {
            listing_addon_id: sel.listing_addon_id,
            quantity: sel.quantity,
            service_date: sel.service_date,
            guest_note: sel.guest_note,
            expected_unit_price: sel.expected_unit_price,
            expected_is_taxable: sel.expected_is_taxable,
            quoted_unit_price: None,
            declined: false,
        });
    }

    deltas
}

#[derive(Clone)]
struct ExistingAddonFormRow {
    id: String,
    name: String,
    meta: String,
    price_label: String,
    removed: bool,
    show_date: bool,
    service_date: String,
}

#[derive(Clone)]
struct NewAddonFormRow {
    id: String,
    name: String,
    description: String,
    unit_label: String,
    price_display: String,
    is_quote_on_request: bool,
    selected: bool,
    quantity: i32,
    min_quantity: i32,
    max_quantity: i32,
    date_mode: AddonDateMode,
    service_date: String,
    note_prompt: String,
    guest_note: String,
    expected_unit_price: Option<String>,
    expected_is_taxable: Option<String>,
}

#[derive(Clone)]
struct QuotedLineDisplay {
    name: String,
    detail: String,
}

fn quoted_lines_for_change(
    cx: &Cx,
    change: &ReservationChangeRequestResponse,
    listing_addons: &[ListingAddonDto],
) -> Vec<QuotedLineDisplay> {
    let mut rows: Vec<QuotedLineDisplay> = change
        .pricing_snapshot
        .addons
        .iter()
        .map(|a| QuotedLineDisplay {
            name: addon_line_name(cx, &a.name, a.quantity, a.pricing_unit),
            detail: plain(
                cx,
                t!(
                    change_quoted_line_detail,
                    unit_price: money(cx, &change.currency, a.unit_price_payment),
                    subtotal: money(cx, &change.currency, a.line_subtotal),
                    tax: money(cx, &change.currency, a.line_tax)
                ),
            ),
        })
        .collect();
    for delta in &change.addons_delta {
        if let ReservationChangeAddonDelta::Add {
            listing_addon_id,
            declined: true,
            ..
        } = delta
        {
            let name = listing_addons
                .iter()
                .find(|a| a.id == *listing_addon_id)
                .map_or_else(
                    || {
                        plain(
                            cx,
                            t!(booking_addon_unnamed, id: listing_addon_id.to_string()),
                        )
                    },
                    |a| a.name.clone(),
                );
            rows.push(QuotedLineDisplay {
                name,
                detail: plain(cx, t!(change_addon_declined)),
            });
        }
    }
    rows
}

/// Renders an active reservation change request banner, including full
/// `quoted_pending_guest` per-line host quotes, `quote_expires_at`, and
/// the "Accept & Pay / Confirm Change" action.
#[component]
pub async fn active_change_banner(
    cx: &Cx,
    /// Active change request on the booking.
    change: ReservationChangeRequestResponse,
    /// Listing add-ons for resolving names on declined lines.
    listing_addons: Vec<ListingAddonDto>,
) -> Result<impl View> {
    let booking_id = change.booking_id;
    let rid = change.id;
    let by_guest = change.initiated_by_role == ChangeInitiatorRole::Guest;
    let is_quoted_pending_guest = change.status == ReservationChangeStatus::QuotedPendingGuest;
    let is_pending_host_quote = change.status == ReservationChangeStatus::PendingHostQuote;
    let quote_expires = change.quote_expires_at.map(|ts| utc_time(cx, ts));
    let status_text = change_status_label(cx, change.status);
    let summary = plain(
        cx,
        t!(
            change_summary,
            stay: stay_line(
                cx,
                change.proposed_date_from,
                change.proposed_date_to,
                change.proposed_number_of_persons
            ),
            total: money(cx, &change.currency, change.proposed_total_price),
            balance: money(cx, &change.currency, change.balance_due)
        ),
    );
    let change_base = path(cx, &format!("/bookings/{booking_id}/change-requests/{rid}"));
    let accept_url = format!("{change_base}/accept");
    let decline_url = format!("{change_base}/decline");
    let approve_url = format!("{change_base}/approve");
    let withdraw_url = format!("{change_base}/cancel");
    let lines = quoted_lines_for_change(cx, &change, &listing_addons);
    let response_note = change
        .response_note
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string);
    Ok(view! {
        <section
            id=(format!("active-change-request-{rid}"))
            data-change-status=(change.status.to_string())
            class="space-y-3 rounded-[var(--radius-surface,16px)] border border-border bg-card p-6 text-sm"
        >
            <div class="flex flex-wrap items-center justify-between gap-2">
                <h2 class="font-serif text-xl">
                    (if is_quoted_pending_guest {
                        t!(change_banner_quoted)
                    } else if is_pending_host_quote {
                        t!(change_banner_awaiting_quote)
                    } else if by_guest {
                        t!(change_banner_pending_host)
                    } else {
                        t!(change_banner_host_proposed)
                    })
                </h2>
                <span
                    class="rounded-full border border-border px-3 py-0.5 text-xs font-medium"
                >
                    (status_text)
                </span>
            </div>
            <p>
                (summary)
            </p>
            if let Some(exp) = quote_expires {
                <p id="change-quote-expires-at" class="text-xs text-muted-foreground">
                    (plain(cx, t!(change_quote_expires, time: exp)))
                </p>
            }
            if let Some(note) = response_note {
                <p class="rounded-lg bg-muted/40 p-3 text-xs">
                    (plain(cx, t!(change_host_note, note: note)))
                </p>
            }
            if !lines.is_empty() {
                <div class="space-y-1.5 border-t border-border pt-3">
                    <p
                        class="text-xs font-semibold tracking-wide text-muted-foreground uppercase"
                    >
                        (t!(change_quoted_addons))
                    </p>
                    <ul id="quoted-change-addon-lines" class="space-y-1 text-xs">
                        for line in lines {
                            <li class="flex flex-wrap justify-between gap-2">
                                <span class="font-medium">(line.name)</span>
                                <span class="tabular-nums text-muted-foreground">
                                    (line.detail)
                                </span>
                            </li>
                        }
                    </ul>
                </div>
            }
            <div class="flex flex-wrap gap-2 pt-2">
                if is_quoted_pending_guest {
                    <form
                        method="post"
                        action=(accept_url)
                    >
                        <button
                            id=(format!("btn-accept-quoted-change-{rid}"))
                            type="submit"
                            class="h-10 rounded-full bg-primary px-5 text-sm font-medium text-primary-foreground"
                        >
                            (t!(booking_change_accept_pay))
                        </button>
                    </form>
                    <form
                        method="post"
                        action=(decline_url.clone())
                    >
                        <button
                            id=(format!("btn-decline-change-{rid}"))
                            type="submit"
                            class="h-10 rounded-full border border-border px-4 text-sm font-medium"
                        >
                            (t!(change_decline))
                        </button>
                    </form>
                } else if !by_guest {
                    <form
                        method="post"
                        action=(approve_url)
                    >
                        <button
                            id=(format!("btn-approve-change-{rid}"))
                            type="submit"
                            class="h-10 rounded-full bg-primary px-4 text-sm font-medium text-primary-foreground"
                        >
                            (t!(booking_change_accept))
                        </button>
                    </form>
                    <form
                        method="post"
                        action=(decline_url.clone())
                    >
                        <button
                            id=(format!("btn-decline-change-{rid}"))
                            type="submit"
                            class="h-10 rounded-full border border-border px-4 text-sm font-medium"
                        >
                            (t!(change_decline))
                        </button>
                    </form>
                }
                if by_guest {
                    <form
                        method="post"
                        action=(withdraw_url)
                    >
                        <button
                            id=(format!("btn-cancel-change-{rid}"))
                            type="submit"
                            class="h-10 rounded-full border border-border px-4 text-sm font-medium"
                        >
                            (t!(booking_change_withdraw))
                        </button>
                    </form>
                }
            </div>
        </section>
    })
}

fn build_existing_rows(
    cx: &Cx,
    booking: &BookingResponse,
    listing_addons: &[ListingAddonDto],
    fields: &BTreeMap<String, String>,
) -> Vec<ExistingAddonFormRow> {
    booking
        .addons
        .iter()
        .map(|a| {
            let id_str = a.id.to_string();
            let removed = fields
                .get(&format!("remove_booking_addon_{id_str}"))
                .is_some_and(|v| !v.trim().is_empty());
            let date_mode = a
                .listing_addon_id
                .and_then(|lid| listing_addons.iter().find(|la| la.id == lid))
                .map(|la| la.date_mode);
            let show_date =
                date_mode.is_some_and(|m| m != AddonDateMode::None) || a.service_date.is_some();
            let service_date = fields
                .get(&format!("existing_addon_date_{id_str}"))
                .cloned()
                .unwrap_or_else(|| a.service_date.map(|d| d.to_string()).unwrap_or_default());
            let meta = plain(
                cx,
                t!(
                    booking_addon_meta,
                    quantity: a.quantity.to_string(),
                    unit: pricing_unit_label(cx, a.pricing_unit)
                ),
            );
            ExistingAddonFormRow {
                id: id_str,
                name: a.name.clone(),
                meta,
                price_label: money(cx, &booking.currency, a.line_subtotal),
                removed,
                show_date,
                service_date,
            }
        })
        .collect()
}

fn build_new_addon_rows(
    cx: &Cx,
    booking: &BookingResponse,
    listing_addons: &[ListingAddonDto],
    fields: &BTreeMap<String, String>,
) -> Vec<NewAddonFormRow> {
    let fx_rate = booking
        .exchange_rate
        .filter(|r| *r > Decimal::ZERO)
        .unwrap_or(Decimal::ONE);
    listing_addons
        .iter()
        .filter(|a| a.is_active)
        .map(|a| {
            let id_str = a.id.to_string();
            let is_quote = a.pricing_unit.is_quote_on_request() || a.unit_price.is_none();
            let selected = fields
                .get(&format!("addon_selected_{id_str}"))
                .is_some_and(|v| !v.trim().is_empty());
            let quantity = fields
                .get(&format!("addon_qty_{id_str}"))
                .and_then(|raw| raw.trim().parse::<i32>().ok())
                .unwrap_or(a.min_quantity)
                .clamp(a.min_quantity, a.max_quantity);
            let service_date = fields
                .get(&format!("addon_date_{id_str}"))
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            let guest_note = fields
                .get(&format!("addon_note_{id_str}"))
                .cloned()
                .unwrap_or_default();
            let price_display = if is_quote {
                plain(cx, t!(checkout_quote_on_request))
            } else {
                a.unit_price.map_or_else(
                    || plain(cx, t!(checkout_quote_on_request)),
                    |p| converted_addon_price(cx, p, fx_rate, &booking.currency),
                )
            };
            let (expected_unit_price, expected_is_taxable) = if is_quote {
                (None, None)
            } else {
                let price = fields
                    .get(&format!("addon_expected_price_{id_str}"))
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .or_else(|| a.unit_price.map(|p| p.to_string()));
                let taxable = fields
                    .get(&format!("addon_expected_taxable_{id_str}"))
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .or_else(|| Some(a.is_taxable.to_string()));
                (price, taxable)
            };
            NewAddonFormRow {
                id: id_str,
                name: a.name.clone(),
                description: a.description.clone(),
                unit_label: pricing_unit_label(cx, a.pricing_unit),
                price_display,
                is_quote_on_request: is_quote,
                selected,
                quantity,
                min_quantity: a.min_quantity,
                max_quantity: a.max_quantity,
                date_mode: a.date_mode,
                service_date,
                note_prompt: a
                    .note_prompt
                    .as_deref()
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map_or_else(|| plain(cx, t!(checkout_addon_note_prompt)), str::to_string),
                guest_note,
                expected_unit_price,
                expected_is_taxable,
            }
        })
        .collect()
}

#[component]
async fn change_page(
    cx: &Cx,
    booking: BookingResponse,
    listing_addons: Vec<ListingAddonDto>,
    active_change: Option<ReservationChangeRequestResponse>,
    form: ChangeForm,
    error: Option<String>,
) -> Result<impl View> {
    let id = booking.id;
    let label = "block text-xs font-semibold tracking-wide text-muted-foreground uppercase";
    let input = "mt-1 block h-11 w-full rounded-lg border border-border bg-card px-3 text-sm text-foreground normal-case tracking-normal font-normal";
    let check_in = form.check_in.unwrap_or(booking.date_from).to_string();
    let check_out = form.check_out.unwrap_or(booking.date_to).to_string();
    let default_adults = if booking.metadata.num_adults == 0 && booking.number_of_persons > 0 {
        u32::try_from(booking.number_of_persons).unwrap_or(1)
    } else {
        booking.metadata.num_adults.max(1)
    };
    let adults = form.adults.unwrap_or(default_adults).max(1).to_string();
    let children = form
        .children
        .unwrap_or(booking.metadata.num_children)
        .to_string();
    let infants = form
        .infants
        .unwrap_or(booking.metadata.num_infants)
        .to_string();
    let pets = form.pets.unwrap_or(booking.metadata.num_pets).to_string();
    let existing_rows = build_existing_rows(cx, &booking, &listing_addons, &form.fields);
    let new_addon_rows = build_new_addon_rows(cx, &booking, &listing_addons, &form.fields);
    let listing_addons_for_banner = listing_addons;
    let current = plain(
        cx,
        t!(
            change_current,
            stay: stay_line(cx, booking.date_from, booking.date_to, booking.number_of_persons)
        ),
    );
    let reservation = plain(
        cx,
        t!(change_reservation_number, code: booking.confirmation_code.as_str()),
    );
    Ok(view! {
        <div class="mx-auto max-w-2xl space-y-6">
            <div class="space-y-1">
                <a href=(path(cx, "/bookings")) class="text-sm">(t!(change_back))</a>
                <p class="text-sm text-muted-foreground">
                    (reservation)
                </p>
                <h1 class="font-serif text-[clamp(28px,4vw,40px)]">
                    (t!(change_heading))
                </h1>
                <p class="text-sm text-muted-foreground">
                    (current)
                </p>
            </div>
            if let Some(active) = active_change {
                active_change_banner(
                    change: active,
                    listing_addons: listing_addons_for_banner
                )
            }
            if let Some(error) = error {
                <div
                    id="date-change-error"
                    role="alert"
                    class="rounded-lg border border-destructive p-3 text-sm text-destructive"
                >
                    (error)
                </div>
            }
            <form
                id="date-change-form"
                method="post"
                action=(path(cx, &format!("/bookings/{id}/change-requests")))
                class="space-y-5 rounded-[var(--radius-surface,16px)] border border-border bg-card p-6"
            >
                <div class="grid gap-4 sm:grid-cols-2">
                    <label class=(label) for="new-check-in">
                        (t!(change_new_check_in))
                        <input
                            id="new-check-in"
                            type="text"
                            data-date-picker=""
                            placeholder="yyyy-mm-dd"
                            pattern="\\d{4}-\\d{2}-\\d{2}"
                            name="check_in"
                            value=(check_in.clone())
                            required=(true)
                            class=(input)
                        />
                    </label>
                    <label class=(label) for="new-check-out">
                        (t!(change_new_check_out))
                        <input
                            id="new-check-out"
                            type="text"
                            data-date-picker=""
                            placeholder="yyyy-mm-dd"
                            pattern="\\d{4}-\\d{2}-\\d{2}"
                            name="check_out"
                            value=(check_out.clone())
                            required=(true)
                            class=(input)
                        />
                    </label>
                </div>
                <div class="grid grid-cols-2 gap-4 sm:grid-cols-4">
                    <label class=(label) for="new-adults">
                        (t!(change_adults))
                        <input
                            id="new-adults"
                            type="number"
                            name="adults"
                            min="1"
                            value=(adults)
                            class=(input)
                        />
                    </label>
                    <label class=(label) for="new-children">
                        (t!(change_children))
                        <input
                            id="new-children"
                            type="number"
                            name="children"
                            min="0"
                            value=(children)
                            class=(input)
                        />
                    </label>
                    <label class=(label) for="new-infants">
                        (t!(change_infants))
                        <input
                            id="new-infants"
                            type="number"
                            name="infants"
                            min="0"
                            value=(infants)
                            class=(input)
                        />
                    </label>
                    <label class=(label) for="new-pets">
                        (t!(change_pets))
                        <input
                            id="new-pets"
                            type="number"
                            name="pets"
                            min="0"
                            value=(pets)
                            class=(input)
                        />
                    </label>
                </div>
                if !existing_rows.is_empty() {
                    <fieldset
                        id="change-existing-addons"
                        class="space-y-3 rounded-xl border border-border p-4"
                    >
                        <legend
                            class="px-1 text-xs font-semibold tracking-wide text-muted-foreground uppercase"
                        >
                            (t!(change_current_addons))
                        </legend>
                        <p class="text-xs text-muted-foreground">
                            (t!(change_addons_recompute))
                        </p>
                        for row in existing_rows {
                            <div
                                id=(format!("change-existing-addon-{}", row.id))
                                class="space-y-2 rounded-lg border border-border p-3 text-sm"
                            >
                                <div
                                    class="flex flex-wrap items-center justify-between gap-2"
                                >
                                    <div>
                                        <span class="font-medium">(row.name)</span>
                                        <span class="ml-2 text-xs text-muted-foreground">
                                            (row.meta)
                                        </span>
                                    </div>
                                    <div class="flex items-center gap-4">
                                        <span class="font-medium tabular-nums">
                                            (row.price_label)
                                        </span>
                                        <label
                                            for=(format!("remove-booking-addon-{}", row.id))
                                            class="flex cursor-pointer items-center gap-1.5 text-xs text-destructive"
                                        >
                                            <input
                                                id=(format!("remove-booking-addon-{}", row.id))
                                                type="checkbox"
                                                name=(format!("remove_booking_addon_{}", row.id))
                                                value="on"
                                                checked=(row.removed)
                                                class="size-4 rounded border-border"
                                            />
                                            (t!(checkout_promo_remove))
                                        </label>
                                    </div>
                                </div>
                                if row.show_date {
                                    <label
                                        class=(label)
                                        for=(format!("existing-addon-date-{}", row.id))
                                    >
                                        (t!(change_service_date))
                                        <input
                                            id=(format!("existing-addon-date-{}", row.id))
                                            type="text"
                                            data-date-picker=""
                                            placeholder="yyyy-mm-dd"
                                            pattern="\\d{4}-\\d{2}-\\d{2}"
                                            name=(format!("existing_addon_date_{}", row.id))
                                            value=(row.service_date)
                                            class=(input)
                                        />
                                    </label>
                                }
                            </div>
                        }
                    </fieldset>
                }
                if !new_addon_rows.is_empty() {
                    <fieldset
                        id="change-add-addons"
                        class="space-y-3 rounded-xl border border-border p-4"
                    >
                        <legend
                            class="px-1 text-xs font-semibold tracking-wide text-muted-foreground uppercase"
                        >
                            (t!(change_more_addons))
                        </legend>
                        for addon in new_addon_rows {
                            <div
                                id=(format!("change-new-addon-{}", addon.id))
                                class="space-y-3 rounded-lg border border-border p-3 text-sm"
                            >
                                if let Some(expected_price) = addon.expected_unit_price.clone(

                                ) {
                                    <input
                                        type="hidden"
                                        name=(format!("addon_expected_price_{}", addon.id))
                                        value=(expected_price)
                                    />
                                }
                                if let Some(expected_taxable) = addon.expected_is_taxable.clone(

                                ) {
                                    <input
                                        type="hidden"
                                        name=(format!("addon_expected_taxable_{}", addon.id))
                                        value=(expected_taxable)
                                    />
                                }
                                <div
                                    class="flex flex-wrap items-start justify-between gap-2"
                                >
                                    <label
                                        for=(format!("change-addon-select-{}", addon.id))
                                        class="flex cursor-pointer items-start gap-2.5"
                                    >
                                        <input
                                            id=(format!("change-addon-select-{}", addon.id))
                                            type="checkbox"
                                            name=(format!("addon_selected_{}", addon.id))
                                            value="on"
                                            checked=(addon.selected)
                                            class="mt-1 size-4 rounded border-border"
                                        />
                                        <span>
                                            <span class="block font-medium">(addon.name)</span>
                                            if !addon.description.is_empty() {
                                                <span class="block text-xs text-muted-foreground">
                                                    (addon.description)
                                                </span>
                                            }
                                        </span>
                                    </label>
                                    <div class="text-right">
                                        if addon.is_quote_on_request {
                                            <span
                                                data-addon-quote-badge=""
                                                class="inline-flex rounded-full border border-border bg-muted px-2.5 py-0.5 text-xs font-medium"
                                            >
                                                (t!(checkout_quote_on_request))
                                            </span>
                                        } else {
                                            <span class="font-medium tabular-nums">
                                                (addon.price_display)
                                            </span>
                                            <span class="block text-xs text-muted-foreground">
                                                (addon.unit_label)
                                            </span>
                                        }
                                    </div>
                                </div>
                                <div class="grid gap-3 sm:grid-cols-2">
                                    <label
                                        class=(label)
                                        for=(format!("change-addon-qty-{}", addon.id))
                                    >
                                        (plain(
                                            cx,
                                            t!(
                                                checkout_quantity,
                                                min: addon.min_quantity.to_string(),
                                                max: addon.max_quantity.to_string()
                                            ),
                                        ))
                                        <input
                                            id=(format!("change-addon-qty-{}", addon.id))
                                            type="number"
                                            name=(format!("addon_qty_{}", addon.id))
                                            min=(addon.min_quantity.to_string())
                                            max=(addon.max_quantity.to_string())
                                            value=(addon.quantity.to_string())
                                            class=(input)
                                        />
                                    </label>
                                    if addon.date_mode != AddonDateMode::None {
                                        <label
                                            class=(label)
                                            for=(format!("change-addon-date-{}", addon.id))
                                        >
                                            (if addon.date_mode == AddonDateMode::Required {
                                                t!(checkout_service_date_required)
                                            } else {
                                                t!(checkout_service_date_optional)
                                            })
                                            <input
                                                id=(format!("change-addon-date-{}", addon.id))
                                                type="text"
                                                data-date-picker=""
                                                placeholder="yyyy-mm-dd"
                                                pattern="\\d{4}-\\d{2}-\\d{2}"
                                                name=(format!("addon_date_{}", addon.id))
                                                value=(addon.service_date)
                                                class=(input)
                                            />
                                        </label>
                                    }
                                </div>
                                <label
                                    class=(label)
                                    for=(format!("change-addon-note-{}", addon.id))
                                >
                                    (addon.note_prompt)
                                    <input
                                        id=(format!("change-addon-note-{}", addon.id))
                                        type="text"
                                        name=(format!("addon_note_{}", addon.id))
                                        maxlength="500"
                                        value=(addon.guest_note)
                                        class=(input)
                                    />
                                </label>
                            </div>
                        }
                    </fieldset>
                }
                <label class=(label) for="change-reason">
                    (t!(change_note))
                    <textarea
                        id="change-reason"
                        name="reason"
                        rows="2"
                        maxlength="1000"
                        class=(format!("{input} h-auto py-2"))
                    >
                        (form.reason.clone())
                    </textarea>
                </label>
                <div id="change-quote-preview" hidden=(true)></div>
                <div class="flex flex-wrap gap-2">
                    <button
                        id="btn-preview-change-quote"
                        type="button"
                        hx-post=(path(cx, &format!("/bookings/{id}/change-quote")))
                        hx-include="#date-change-form"
                        hx-target="#change-quote-preview"
                        hx-swap="outerHTML"
                        class="h-11 rounded-full border border-border px-5 text-sm font-medium"
                    >
                        (t!(change_preview))
                    </button>
                    <button
                        id="btn-submit-date-change"
                        type="submit"
                        class="h-11 rounded-full bg-primary px-5 text-sm font-medium text-primary-foreground"
                    >
                        (t!(change_submit))
                    </button>
                </div>
            </form>
        </div>
    })
}

async fn load_change_context(
    cx: &Cx,
    booking: &BookingResponse,
    token: &str,
) -> (
    Vec<ListingAddonDto>,
    Option<ReservationChangeRequestResponse>,
) {
    let api = get_api_client(cx);
    let (addons_res, changes_res) = tokio::join!(
        api.list_listing_addons(booking.listing_id, None, false),
        api.list_reservation_change_requests(booking.id, Some(token))
    );
    let listing_addons = addons_res.unwrap_or_default();
    let active_change = changes_res
        .unwrap_or_default()
        .into_iter()
        .find(|r| r.status.is_active());
    (listing_addons, active_change)
}

/// The change-dates and add-on modification page for one of the guest's bookings.
#[page("/{locale}/bookings/{id}/change-dates")]
pub async fn change_dates_page(cx: &Cx) -> Result<impl View> {
    let id = parse_booking_id(id(cx))?;
    let guest = guest(cx).await?;
    let booking = owned_booking(cx, &guest, id).await?;
    let token = service_token(cx, &guest)?;
    let (listing_addons, active_change) = load_change_context(cx, &booking, &token).await;
    Ok(view! {
        change_page(
            booking: booking,
            listing_addons: listing_addons,
            active_change: active_change,
            form: ChangeForm::default(),
            error: None
        )
    })
}

#[derive(Clone)]
struct PreviewAddonLine {
    name: String,
    amount: String,
}

#[component]
async fn quote_preview(
    cx: &Cx,
    quote: Option<ReservationChangeQuoteResponse>,
    previous_addons_subtotal: Decimal,
    error: Option<String>,
) -> Result<impl View> {
    let addons_delta_text = quote.as_ref().map(|q| {
        let delta = q.pricing_snapshot.addons_subtotal - previous_addons_subtotal;
        money(cx, &q.currency, delta)
    });
    let addons_subtotal_text = quote
        .as_ref()
        .map(|q| money(cx, &q.currency, q.pricing_snapshot.addons_subtotal));
    let headline = quote.as_ref().map(|q| {
        stay_line(
            cx,
            q.proposed_date_from,
            q.proposed_date_to,
            q.proposed_number_of_persons,
        )
    });
    // #146: the early bird before and after the change, when either has one.
    let early_bird_text = quote
        .as_ref()
        .filter(|q| {
            q.previous_early_bird_discount > Decimal::ZERO
                || q.proposed_early_bird_discount > Decimal::ZERO
        })
        .map(|q| {
            plain(
                cx,
                t!(
                    change_early_bird_line,
                    previous: money(cx, &q.currency, q.previous_early_bird_discount),
                    proposed: money(cx, &q.currency, q.proposed_early_bird_discount)
                ),
            )
        });
    let promo_lost = quote
        .as_ref()
        .and_then(|q| q.promo_outcome.lost_reason())
        .map(|reason| promo_lost_text(cx, &reason));
    let addon_lines: Vec<PreviewAddonLine> = quote
        .as_ref()
        .map(|q| {
            q.pricing_snapshot
                .addons
                .iter()
                .map(|a| PreviewAddonLine {
                    name: addon_line_name(cx, &a.name, a.quantity, a.pricing_unit),
                    amount: money(cx, &q.currency, a.line_subtotal),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(view! {
        <div
            id="change-quote-preview"
            aria-live="polite"
            class="space-y-1.5 rounded-lg border border-border p-4 text-sm"
        >
            if let Some(q) = quote {
                <p class="font-medium">
                    (headline.clone().unwrap_or_default())
                </p>
                <p>
                    (plain(cx, t!(change_new_total, amount: money(cx, &q.currency, q.proposed_total_price))))
                </p>
                if let Some(early_bird) = early_bird_text {
                    <p id="change-early-bird" class="text-muted-foreground">(early_bird)</p>
                }
                if let Some(sub) = addons_subtotal_text {
                    <p class="text-muted-foreground">
                        (plain(cx, t!(change_addons_subtotal, amount: sub)))
                        if let Some(delta) = addons_delta_text {
                            " "
                            (plain(cx, t!(change_addons_delta, amount: delta)))
                        }
                    </p>
                }
                if !addon_lines.is_empty() {
                    <ul class="space-y-0.5 text-xs text-muted-foreground">
                        for line in addon_lines {
                            <li class="flex justify-between gap-2">
                                <span>(line.name)</span>
                                <span class="tabular-nums">(line.amount)</span>
                            </li>
                        }
                    </ul>
                }
                <p class="font-medium">
                    (plain(cx, t!(change_balance_due, amount: money(cx, &q.currency, q.balance_due))))
                </p>
                if q.requires_host_quote {
                    <p
                        id="change-requires-host-quote"
                        role="status"
                        class="rounded bg-muted/50 px-2.5 py-1.5 text-xs"
                    >
                        (t!(change_requires_host_quote))
                    </p>
                }
                if let Some(reason) = promo_lost.clone() {
                    <p id="change-promo-lost" role="alert" class="text-destructive">(reason)</p>
                }
            } else if let Some(error) = error {
                <p role="alert" class="text-destructive">(error)</p>
            }
        </div>
    })
}

fn change_call_error(cx: &Cx, err: &UserCallError, fallback: &str) -> String {
    match err {
        UserCallError::Api(rejection) => addon_error_message(cx, &rejection.code)
            .unwrap_or_else(|| error_text(cx, Some(&rejection.code), &rejection.message)),
        _ => fallback.to_string(),
    }
}

/// Price preview for a proposed reservation change (dates, guests, and `addons_delta`).
#[page(POST "/{locale}/bookings/{id}/change-quote")]
pub async fn change_quote(
    cx: &Cx,
    /// The current change form.
    Form(form): Form<ChangeForm>,
) -> Result<impl View> {
    let id = parse_booking_id(id(cx))?;
    let guest = guest(cx).await?;
    let booking = owned_booking(cx, &guest, id).await?;
    let token = service_token(cx, &guest)?;
    let listing_addons = get_api_client(cx)
        .list_listing_addons(booking.listing_id, None, false)
        .await
        .unwrap_or_default();
    let addons_delta = build_addons_delta(&form.fields, &booking.addons, &listing_addons);
    let (quote, error) = match form.dates(cx) {
        Err(message) => (None, Some(message)),
        Ok((date_from, date_to)) => {
            let request = ReservationChangeQuoteRequest {
                date_from: Some(date_from),
                date_to: Some(date_to),
                num_adults: form.adults,
                num_children: form.children,
                num_infants: form.infants,
                num_pets: form.pets,
                addons_delta,
            };
            match get_api_client(cx)
                .quote_reservation_change_as(&token, id, &request)
                .await
            {
                Ok(q) => (Some(q), None),
                Err(e) => {
                    tracing::info!("change quote rejected: {e}");
                    (
                        None,
                        Some(change_call_error(
                            cx,
                            &e,
                            &plain(cx, t!(change_error_quote)),
                        )),
                    )
                }
            }
        }
    };
    Ok(view! {
        quote_preview(
            quote: quote,
            previous_addons_subtotal: booking.addons_subtotal,
            error: error
        )
    })
}

/// Files the guest's change request; the host approves or quotes it.
#[page(POST "/{locale}/bookings/{id}/change-requests")]
pub async fn create_change_request(
    cx: &Cx,
    /// The change form.
    Form(form): Form<ChangeForm>,
) -> Result<impl View> {
    let id = parse_booking_id(id(cx))?;
    let guest = guest(cx).await?;
    let booking = owned_booking(cx, &guest, id).await?;
    let token = service_token(cx, &guest)?;
    let (listing_addons, active_change) = load_change_context(cx, &booking, &token).await;
    let addons_delta = build_addons_delta(&form.fields, &booking.addons, &listing_addons);
    let error = match form.dates(cx) {
        Err(message) => message,
        Ok((date_from, date_to)) => {
            let request = CreateReservationChangeRequest {
                date_from: Some(date_from),
                date_to: Some(date_to),
                num_adults: form.adults,
                num_children: form.children,
                num_infants: form.infants,
                num_pets: form.pets,
                reason: Some(form.reason.trim().to_string()).filter(|r| !r.is_empty()),
                addons_delta,
            };
            match get_api_client(cx)
                .create_reservation_change_request_as(&token, id, &request)
                .await
            {
                Ok(_) => return Err(see_other(path(cx, "/bookings")).into()),
                Err(e) => {
                    tracing::info!("change request rejected: {e}");
                    change_call_error(cx, &e, &plain(cx, t!(change_error_submit)))
                }
            }
        }
    };
    Ok(view! {
        change_page(
            booking: booking,
            listing_addons: listing_addons,
            active_change: active_change,
            form: form,
            error: Some(error)
        )
    })
}

/// What a guest can do with a pending change request.
#[derive(Clone, Copy)]
enum Response {
    Approve,
    Decline,
    Withdraw,
}

async fn respond(cx: &Cx, action: Response) -> Result<()> {
    let id = parse_booking_id(id(cx))?;
    let request_id = parse_booking_id(request_id(cx))?;
    let guest = guest(cx).await?;
    owned_booking(cx, &guest, id).await?;
    let token = service_token(cx, &guest)?;
    let api = get_api_client(cx);
    let note = RespondReservationChangeRequest::default();
    let result = match action {
        Response::Approve => {
            api.approve_reservation_change_request(id, request_id, &note, Some(&token))
                .await
        }
        Response::Decline => {
            api.decline_reservation_change_request(id, request_id, &note, Some(&token))
                .await
        }
        Response::Withdraw => {
            api.cancel_reservation_change_request(id, request_id, Some(&token))
                .await
        }
    };
    result.map_err(web_client::app_error)?;
    Err(see_other(path(cx, "/bookings")).into())
}

/// Approves a change the host proposed.
#[page(POST "/{locale}/bookings/{id}/change-requests/{request_id}/approve")]
pub async fn approve_change(cx: &Cx) -> Result<()> {
    respond(cx, Response::Approve).await
}

/// Declines a change the host proposed (or a host-quoted change).
#[page(POST "/{locale}/bookings/{id}/change-requests/{request_id}/decline")]
pub async fn decline_change(cx: &Cx) -> Result<()> {
    respond(cx, Response::Decline).await
}

/// Withdraws the guest's own change request.
#[page(POST "/{locale}/bookings/{id}/change-requests/{request_id}/cancel")]
pub async fn withdraw_change(cx: &Cx) -> Result<()> {
    respond(cx, Response::Withdraw).await
}

/// Accepts and settles a host-quoted `quoted_pending_guest` reservation change request.
#[page(POST "/{locale}/bookings/{id}/change-requests/{request_id}/accept")]
pub async fn accept_quoted_change(cx: &Cx) -> Result<()> {
    let id = parse_booking_id(id(cx))?;
    let request_id = parse_booking_id(request_id(cx))?;
    let guest = guest(cx).await?;
    owned_booking(cx, &guest, id).await?;
    let token = service_token(cx, &guest)?;
    get_api_client(cx)
        .accept_quoted_change_request(&token, id, request_id)
        .await
        .map_err(web_client::app_error)?;
    Err(see_other(path(cx, "/bookings")).into())
}

#[cfg(test)]
mod booking_change_addons_tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use common::addon::{AddonLineCalculation, AddonPricingUnit};
    use common::http_client::{AuthenticatedClient, TokenProvider};
    use common::models::{ChangeSettlementStatus, ReservationChangePricingSnapshot};
    use common::promo::PromoOutcome;
    use rust_decimal_macros::dec;
    use std::sync::Arc;
    use topcoat::view::ViewExt;
    use uuid::Uuid;
    use web_client::TopcoatApiClient;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap_or_default()
    }

    #[test]
    fn build_addons_delta_handles_remove_update_date_and_add() {
        let existing_remove_id = Uuid::now_v7();
        let existing_update_id = Uuid::now_v7();
        let new_addon_id = Uuid::now_v7();
        let now = DateTime::<Utc>::from_timestamp(1_700_000_000, 0).unwrap_or_default();

        let existing = vec![
            BookingAddonSnapshot {
                id: existing_remove_id,
                booking_id: Uuid::now_v7(),
                listing_addon_id: Some(Uuid::now_v7()),
                catalogue_id: None,
                name: "Airport Transfer".to_string(),
                pricing_unit: AddonPricingUnit::PerTrip,
                unit_price_listing: dec!(80.00),
                unit_price_payment: dec!(80.00),
                quantity: 1,
                nights: 3,
                guests: 2,
                service_date: None,
                guest_note: None,
                is_taxable: false,
                line_subtotal: dec!(80.00),
                line_tax: Decimal::ZERO,
                created_at: now,
            },
            BookingAddonSnapshot {
                id: existing_update_id,
                booking_id: Uuid::now_v7(),
                listing_addon_id: Some(Uuid::now_v7()),
                catalogue_id: None,
                name: "Private Chef".to_string(),
                pricing_unit: AddonPricingUnit::PerStay,
                unit_price_listing: dec!(200.00),
                unit_price_payment: dec!(200.00),
                quantity: 1,
                nights: 3,
                guests: 2,
                service_date: Some(day(2030, 8, 2)),
                guest_note: None,
                is_taxable: true,
                line_subtotal: dec!(200.00),
                line_tax: dec!(30.00),
                created_at: now,
            },
        ];

        let listing_addons = vec![ListingAddonDto {
            id: new_addon_id,
            listing_id: Uuid::now_v7(),
            catalogue_id: None,
            name: "Guided Excursion".to_string(),
            description: "Waterfall tour".to_string(),
            pricing_unit: AddonPricingUnit::QuoteOnRequest,
            unit_price: None,
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 5,
            date_mode: AddonDateMode::Optional,
            note_prompt: None,
            is_active: true,
            sort_order: 0,
            created_at: now,
            updated_at: now,
        }];

        let mut fields = BTreeMap::new();
        fields.insert(
            format!("remove_booking_addon_{existing_remove_id}"),
            "on".to_string(),
        );
        fields.insert(
            format!("existing_addon_date_{existing_update_id}"),
            "2030-08-03".to_string(),
        );
        fields.insert(format!("addon_selected_{new_addon_id}"), "on".to_string());
        fields.insert(format!("addon_qty_{new_addon_id}"), "2".to_string());

        let deltas = build_addons_delta(&fields, &existing, &listing_addons);
        assert_eq!(deltas.len(), 3);
        assert!(matches!(
            deltas[0],
            ReservationChangeAddonDelta::Remove { booking_addon_id } if booking_addon_id == existing_remove_id
        ));
        assert!(matches!(
            deltas[1],
            ReservationChangeAddonDelta::UpdateServiceDate { booking_addon_id, service_date }
                if booking_addon_id == existing_update_id && service_date == Some(day(2030, 8, 3))
        ));
        assert!(matches!(
            deltas[2],
            ReservationChangeAddonDelta::Add { listing_addon_id, quantity: 2, .. }
                if listing_addon_id == new_addon_id
        ));
    }

    #[tokio::test]
    async fn active_change_banner_renders_quoted_pending_guest_with_accept_action_and_expiry()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let booking_id = Uuid::now_v7();
        let req_id = Uuid::now_v7();
        let addon_id = Uuid::now_v7();
        let now = DateTime::<Utc>::from_timestamp(1_700_000_000, 0).unwrap_or_default();
        let expires = DateTime::<Utc>::from_timestamp(1_700_172_800, 0).unwrap_or_default();

        let change = ReservationChangeRequestResponse {
            id: req_id,
            booking_id,
            listing_id: Uuid::now_v7(),
            initiated_by_id: Uuid::now_v7(),
            initiated_by_role: ChangeInitiatorRole::Guest,
            status: ReservationChangeStatus::QuotedPendingGuest,
            previous_date_from: day(2030, 8, 1),
            previous_date_to: day(2030, 8, 4),
            proposed_date_from: day(2030, 8, 1),
            proposed_date_to: day(2030, 8, 4),
            previous_number_of_persons: 2,
            proposed_number_of_persons: 2,
            proposed_num_adults: 2,
            proposed_num_children: 0,
            proposed_num_infants: 0,
            proposed_num_pets: 0,
            currency: "USD".to_string(),
            previous_total_price: dec!(600.00),
            proposed_total_price: dec!(887.50),
            balance_due: dec!(287.50),
            previous_net_payout: dec!(540.00),
            proposed_net_payout: dec!(765.00),
            host_payout_delta: dec!(225.00),
            pricing_snapshot: ReservationChangePricingSnapshot {
                early_bird: None,
                early_bird_discount: rust_decimal::Decimal::ZERO,
                daily_rate: dec!(200.00),
                total_days: 3,
                extra_guests: 0,
                extra_guest_fee_per_night: Decimal::ZERO,
                extra_guest_fee_total: Decimal::ZERO,
                sub_total_price: dec!(600.00),
                discount_value: None,
                discounted_subtotal: dec!(600.00),
                cleaning_fee: Decimal::ZERO,
                promo_stay_discount: Decimal::ZERO,
                promo_cleaning_discount: Decimal::ZERO,
                cleaning_net: Decimal::ZERO,
                promo_retained: false,
                promo_lost_reason: None,
                addons_subtotal: dec!(250.00),
                taxable_addons_subtotal: dec!(250.00),
                addons: vec![AddonLineCalculation {
                    listing_addon_id: addon_id,
                    catalogue_id: None,
                    name: "Private Chef".to_string(),
                    pricing_unit: AddonPricingUnit::QuoteOnRequest,
                    unit_price_listing: dec!(250.00),
                    unit_price_payment: dec!(250.00),
                    quantity: 1,
                    nights: 3,
                    guests: 2,
                    service_date: Some(day(2030, 8, 2)),
                    guest_note: None,
                    is_taxable: true,
                    line_subtotal: dec!(250.00),
                    line_tax: dec!(37.50),
                }],
                damage_deposit: Decimal::ZERO,
                platform_fee: Decimal::ZERO,
                tax_rate: dec!(0.15),
                tax_value: Some(dec!(127.50)),
                fee_breakdown: Vec::new(),
                total_price: dec!(887.50),
                host_gross_amount: dec!(850.00),
                host_platform_fee_amount: dec!(85.00),
                host_net_payout_amount: dec!(765.00),
            },
            addons_delta: vec![ReservationChangeAddonDelta::Add {
                listing_addon_id: addon_id,
                quantity: 1,
                service_date: Some(day(2030, 8, 2)),
                guest_note: None,
                expected_unit_price: None,
                expected_is_taxable: None,
                quoted_unit_price: Some(dec!(250.00)),
                declined: false,
            }],
            requires_host_quote: true,
            quote_expires_at: Some(expires),
            settlement_status: ChangeSettlementStatus::PendingCharge,
            gateway_reference: None,
            reason: None,
            responder_id: Some(Uuid::now_v7()),
            response_note: Some("Includes fresh seafood menu".to_string()),
            responded_at: Some(now),
            expires_at_date: day(2030, 7, 30),
            created_at: now,
            updated_at: now,
        };

        let cx = &crate::l10n::test_cx("en");
        let html = view! {
            active_change_banner(change: change, listing_addons: Vec::new())
        }
        .first()
        .await
        .map_err(|e| format!("render failed: {e}"))?
        .render(cx);

        assert!(html.contains("Host Quote Ready for Confirmation"), "{html}");
        assert!(html.contains(r#"id="change-quote-expires-at""#), "{html}");
        assert!(html.contains("Private Chef"), "{html}");
        assert!(html.contains("US$250.00 subtotal"), "{html}");
        assert!(html.contains("US$37.50 GCT"), "{html}");
        assert!(html.contains("Accept &amp; Pay / Confirm Change"), "{html}");
        assert!(
            html.contains(&format!(
                r#"action="/en/bookings/{booking_id}/change-requests/{req_id}/accept""#
            )),
            "{html}"
        );
        assert!(
            html.contains(&format!(
                r#"action="/en/bookings/{booking_id}/change-requests/{req_id}/decline""#
            )),
            "{html}"
        );
        assert!(
            html.contains(&format!(
                r#"action="/en/bookings/{booking_id}/change-requests/{req_id}/cancel""#
            )),
            "{html}"
        );
        Ok(())
    }

    /// A change quote: 3 nights become 4, with an add-on and a host quote.
    fn sample_change_quote() -> ReservationChangeQuoteResponse {
        ReservationChangeQuoteResponse {
            previous_early_bird_discount: rust_decimal::Decimal::ZERO,
            proposed_early_bird_discount: rust_decimal::Decimal::ZERO,
            booking_id: Uuid::now_v7(),
            previous_date_from: day(2030, 8, 1),
            previous_date_to: day(2030, 8, 4),
            proposed_date_from: day(2030, 8, 1),
            proposed_date_to: day(2030, 8, 5),
            previous_number_of_persons: 2,
            proposed_number_of_persons: 2,
            proposed_num_adults: 2,
            proposed_num_children: 0,
            proposed_num_infants: 0,
            proposed_num_pets: 0,
            currency: "USD".to_string(),
            previous_total_price: dec!(600.00),
            proposed_total_price: dec!(915.00),
            balance_due: dec!(315.00),
            previous_net_payout: dec!(540.00),
            proposed_net_payout: dec!(810.00),
            host_payout_delta: dec!(270.00),
            pricing_snapshot: ReservationChangePricingSnapshot {
                early_bird: None,
                early_bird_discount: rust_decimal::Decimal::ZERO,
                daily_rate: dec!(200.00),
                total_days: 4,
                extra_guests: 0,
                extra_guest_fee_per_night: Decimal::ZERO,
                extra_guest_fee_total: Decimal::ZERO,
                sub_total_price: dec!(800.00),
                discount_value: None,
                discounted_subtotal: dec!(800.00),
                cleaning_fee: Decimal::ZERO,
                promo_stay_discount: Decimal::ZERO,
                promo_cleaning_discount: Decimal::ZERO,
                cleaning_net: Decimal::ZERO,
                promo_retained: true,
                promo_lost_reason: None,
                addons_subtotal: dec!(100.00),
                taxable_addons_subtotal: dec!(100.00),
                addons: vec![],
                damage_deposit: Decimal::ZERO,
                platform_fee: Decimal::ZERO,
                tax_rate: dec!(0.15),
                tax_value: Some(dec!(135.00)),
                fee_breakdown: Vec::new(),
                total_price: dec!(915.00),
                host_gross_amount: dec!(900.00),
                host_platform_fee_amount: dec!(90.00),
                host_net_payout_amount: dec!(810.00),
            },
            promo_outcome: PromoOutcome::None,
            addons_delta: Vec::new(),
            requires_host_quote: true,
            expires_at_date: day(2030, 7, 30),
        }
    }

    #[tokio::test]
    async fn quote_preview_shows_the_early_bird_before_and_after_in_each_language()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let with = ReservationChangeQuoteResponse {
            previous_early_bird_discount: dec!(60.00),
            proposed_early_bird_discount: dec!(0.00),
            ..sample_change_quote()
        };
        for (locale, expected) in [
            (
                "en",
                "Early-bird discount: US$60.00 before, US$0.00 after the change",
            ),
            (
                "es",
                "Descuento por reserva anticipada: 60,00\u{a0}US$ antes, 0,00\u{a0}US$ después del cambio",
            ),
            (
                "fr",
                "Réduction réservation anticipée : 60,00\u{a0}$US avant, 0,00\u{a0}$US après la modification",
            ),
        ] {
            let cx = &crate::l10n::test_cx(locale);
            let q = with.clone();
            let html = view! {
                quote_preview(quote: Some(q), previous_addons_subtotal: dec!(100.00), error: None)
            }
            .first()
            .await
            .map_err(|e| format!("render failed: {e}"))?
            .render(cx);
            assert!(html.contains(r#"id="change-early-bird""#), "{html}");
            let text = html.replace("&nbsp;", "\u{a0}");
            assert!(text.contains(expected), "{locale}: {html}");
        }

        let cx = &crate::l10n::test_cx("en");
        let none = sample_change_quote();
        let html = view! {
            quote_preview(quote: Some(none), previous_addons_subtotal: dec!(100.00), error: None)
        }
        .first()
        .await
        .map_err(|e| format!("render failed: {e}"))?
        .render(cx);
        assert!(!html.contains("change-early-bird"), "{html}");
        Ok(())
    }

    #[tokio::test]
    async fn quote_preview_shows_addons_delta_balance_due_and_host_quote_notice()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let q = sample_change_quote();
        let cx = &crate::l10n::test_cx("en");
        let first = q.clone();
        let html = view! {
            quote_preview(
                quote: Some(first),
                previous_addons_subtotal: dec!(40.00),
                error: None
            )
        }
        .first()
        .await
        .map_err(|e| format!("render failed: {e}"))?
        .render(cx);

        assert!(html.contains("addons delta: US$60.00"), "{html}");
        // A smaller add-on total is a negative delta, written the French way.
        let fr = {
            let cx = &crate::l10n::test_cx("fr");
            view! {
                quote_preview(
                    quote: Some(q),
                    previous_addons_subtotal: dec!(160.00),
                    error: None
                )
            }
            .first()
            .await
            .map_err(|e| format!("render failed: {e}"))?
            .render(cx)
        };
        assert!(fr.contains("Solde dû"), "{fr}");
        assert!(fr.contains("jeu. 1 août 2030"), "{fr}");
        assert!(fr.contains("-60,00\u{a0}$US"), "{fr}");
        assert!(html.contains("Balance due: US$315.00"), "{html}");
        assert!(
            html.contains(r#"id="change-requires-host-quote""#),
            "{html}"
        );
        Ok(())
    }

    struct DummyToken;
    #[async_trait::async_trait]
    impl TokenProvider for DummyToken {
        async fn get_token(&self, _audience: &str) -> anyhow::Result<String> {
            Ok("id-token".to_string())
        }
    }

    #[tokio::test]
    async fn accept_quoted_change_client_calls_accept_endpoint()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let server = MockServer::start().await;
        let booking_id = Uuid::now_v7();
        let req_id = Uuid::now_v7();
        let now = DateTime::<Utc>::from_timestamp(1_700_000_000, 0).unwrap_or_default();
        let mock_resp = ReservationChangeRequestResponse {
            id: req_id,
            booking_id,
            listing_id: Uuid::now_v7(),
            initiated_by_id: Uuid::now_v7(),
            initiated_by_role: ChangeInitiatorRole::Guest,
            status: ReservationChangeStatus::Approved,
            previous_date_from: day(2030, 8, 1),
            previous_date_to: day(2030, 8, 4),
            proposed_date_from: day(2030, 8, 1),
            proposed_date_to: day(2030, 8, 4),
            previous_number_of_persons: 2,
            proposed_number_of_persons: 2,
            proposed_num_adults: 2,
            proposed_num_children: 0,
            proposed_num_infants: 0,
            proposed_num_pets: 0,
            currency: "USD".to_string(),
            previous_total_price: dec!(600.00),
            proposed_total_price: dec!(850.00),
            balance_due: dec!(250.00),
            previous_net_payout: dec!(540.00),
            proposed_net_payout: dec!(765.00),
            host_payout_delta: dec!(225.00),
            pricing_snapshot: ReservationChangePricingSnapshot {
                early_bird: None,
                early_bird_discount: rust_decimal::Decimal::ZERO,
                daily_rate: dec!(200.00),
                total_days: 3,
                extra_guests: 0,
                extra_guest_fee_per_night: Decimal::ZERO,
                extra_guest_fee_total: Decimal::ZERO,
                sub_total_price: dec!(600.00),
                discount_value: None,
                discounted_subtotal: dec!(600.00),
                cleaning_fee: Decimal::ZERO,
                promo_stay_discount: Decimal::ZERO,
                promo_cleaning_discount: Decimal::ZERO,
                cleaning_net: Decimal::ZERO,
                promo_retained: false,
                promo_lost_reason: None,
                addons_subtotal: dec!(250.00),
                taxable_addons_subtotal: Decimal::ZERO,
                addons: Vec::new(),
                damage_deposit: Decimal::ZERO,
                platform_fee: Decimal::ZERO,
                tax_rate: dec!(0.15),
                tax_value: Some(dec!(90.00)),
                fee_breakdown: Vec::new(),
                total_price: dec!(850.00),
                host_gross_amount: dec!(850.00),
                host_platform_fee_amount: dec!(85.00),
                host_net_payout_amount: dec!(765.00),
            },
            addons_delta: Vec::new(),
            requires_host_quote: true,
            quote_expires_at: Some(now),
            settlement_status: ChangeSettlementStatus::Charged,
            gateway_reference: None,
            reason: None,
            responder_id: None,
            response_note: None,
            responded_at: Some(now),
            expires_at_date: day(2030, 7, 30),
            created_at: now,
            updated_at: now,
        };

        Mock::given(method("POST"))
            .and(path(format!(
                "/api/v1/bookings/{booking_id}/change-requests/{req_id}/accept"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(&mock_resp))
            .expect(1)
            .mount(&server)
            .await;

        let api = TopcoatApiClient::new(
            AuthenticatedClient::with_token_provider(Arc::new(DummyToken)),
            server.uri(),
            server.uri(),
            server.uri(),
        );
        let resp = api
            .accept_quoted_change_request("jwt", booking_id, req_id)
            .await?;
        assert_eq!(resp.status, ReservationChangeStatus::Approved);
        Ok(())
    }
}
