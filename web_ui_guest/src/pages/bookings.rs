use std::collections::HashMap;

use chrono::Duration;
use common::addon::BookingAddonSnapshot;
use common::cancellation::RefundQuote;
use common::location::{ListingLocation, LocationPrecision};
use common::models::{
    BookingResponse, ChangeInitiatorRole, ListingResponse, ReservationChangeAddonDelta,
    ReservationChangeRequestResponse, ReservationChangeStatus, UpdatedBookingRequest,
};
use rust_decimal::Decimal;
use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{error::see_other, page, parse_query_params, path_param},
    view::{View, component, view},
};
use uuid::Uuid;
use web_client::{client::ListingSearchParams, get_api_client};
use web_ui_common::components::domain::price_breakdown::money;
use web_ui_common::components::map::{MapKind, MapPoint, map_container};
use web_ui_common::map_config::map_config;

use crate::addons::pricing_unit_label;
use crate::support::{guest, owned_booking, parse_booking_id, service_token};

path_param!(id);

/// How long a pending hold lasts (the hold-cleanup job's window).
const HOLD_HOURS: i64 = 2;

#[derive(Deserialize, Default)]
struct BookingsQuery {
    new_booking: Option<String>,
}

fn status_of(b: &BookingResponse) -> String {
    b.status.to_lowercase()
}

/// One booking card's data.
#[derive(Clone)]
struct BookingCard {
    booking: BookingResponse,
    listing_name: String,
    listing_slug: Option<String>,
    location: String,
    pending_change: Option<ReservationChangeRequestResponse>,
}

/// The exact location of a confirmed or completed stay (spec 103 §1.8): a
/// lazy map with a pin. The API sets `listing_location` only for those
/// bookings; with no location, or maps off, there is no block.
#[component]
async fn booking_location(
    cx: &Cx,
    /// The booking, for the block's id.
    booking_id: Uuid,
    /// The listing's stored point, as the API gave it.
    location: Option<ListingLocation>,
) -> Result<impl View> {
    let point = location
        .filter(|_| map_config(cx).is_some())
        .map(|l| MapPoint {
            lat: l.latitude,
            lng: l.longitude,
            precision: LocationPrecision::Exact,
        });
    Ok(view! {
        if let Some(point) = point {
            <section
                id=(format!("booking-location-{booking_id}"))
                aria-label="Location"
                class="space-y-2"
            >
                map_container(
                    kind: MapKind::Booking,
                    point: Some(point),
                    label: Some("Map of your stay's location".to_string())
                )
                <p class="text-sm text-muted-foreground">
                    "Exact location for your stay."
                </p>
            </section>
        }
    })
}

#[derive(Clone)]
struct BookingAddonLineView {
    id: String,
    name: String,
    meta: String,
    service_date: Option<String>,
    guest_note: Option<String>,
    subtotal: String,
    tax: String,
}

fn booking_addon_views(
    cx: &Cx,
    addons: &[BookingAddonSnapshot],
    currency: &str,
) -> Vec<BookingAddonLineView> {
    addons
        .iter()
        .map(|a| BookingAddonLineView {
            id: a.id.to_string(),
            name: a.name.clone(),
            meta: format!(
                "Qty {} · {}",
                a.quantity,
                pricing_unit_label(cx, a.pricing_unit)
            ),
            service_date: a.service_date.map(|d| d.to_string()),
            guest_note: a
                .guest_note
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_string),
            subtotal: money(currency, a.line_subtotal),
            tax: if a.is_taxable || a.line_tax > Decimal::ZERO {
                money(currency, a.line_tax)
            } else {
                "Tax-exempt".to_string()
            },
        })
        .collect()
}

#[derive(Clone)]
struct QuotedAddonSummaryRow {
    name: String,
    status_or_price: String,
}

fn quoted_change_addon_rows(
    change: &ReservationChangeRequestResponse,
) -> Vec<QuotedAddonSummaryRow> {
    let mut rows: Vec<QuotedAddonSummaryRow> = change
        .pricing_snapshot
        .addons
        .iter()
        .map(|a| QuotedAddonSummaryRow {
            name: format!("{} (×{})", a.name, a.quantity),
            status_or_price: format!(
                "{} (+ {} GCT)",
                money(&change.currency, a.line_subtotal),
                money(&change.currency, a.line_tax)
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
            rows.push(QuotedAddonSummaryRow {
                name: format!("Add-on {listing_addon_id}"),
                status_or_price: "Declined by host".to_string(),
            });
        }
    }
    rows
}

#[component]
async fn booking_card(cx: &Cx, card: BookingCard) -> Result<impl View> {
    let b = card.booking;
    let id = b.id.to_string();
    let status = status_of(&b);
    let is_cancelled = status == "cancelled" || status == "refunded";
    let is_confirmed = status == "confirmed";
    let is_pending = status == "pending";
    let has_receipt = is_confirmed || status == "completed";
    let addon_rows = booking_addon_views(cx, &b.addons, &b.currency);
    let addons_subtotal =
        (b.addons_subtotal > Decimal::ZERO).then(|| money(&b.currency, b.addons_subtotal));
    let held_until = (b.created_at + Duration::hours(HOLD_HOURS))
        .format("%-d %b, %H:%M UTC")
        .to_string();
    let receipt_href = format!(
        "/bookings/{}/documents/{}",
        b.id,
        common::tax_document::document_number(
            common::tax_document::TaxDocumentType::PaymentReceipt,
            chrono::Datelike::year(&b.date_from),
            &b.confirmation_code,
            1,
        )
    );
    let review_href = b
        .review_eligibility
        .as_ref()
        .filter(|r| r.is_eligible)
        .and_then(|r| r.token.clone())
        .map(|t| format!("/reviews/submit?token={t}"));
    let book_again = card.listing_slug.as_ref().map(|slug| {
        format!(
            "/listings/{slug}?check_in={}&check_out={}",
            b.date_from, b.date_to
        )
    });
    let action = "inline-flex h-10 items-center rounded-full border border-border px-4 text-sm font-medium no-underline text-foreground";
    Ok(view! {
        <article
            id=(format!("booking-{id}"))
            class="space-y-4 rounded-[var(--radius-surface,16px)] border border-border bg-card p-6 text-card-foreground"
        >
            <div class="flex flex-wrap items-start justify-between gap-3">
                <div class="space-y-1">
                    <h2 class="font-serif text-2xl">(card.listing_name)</h2>
                    <p class="text-sm text-muted-foreground">
                        (card.location)
                        " · Reservation "
                        <span class="font-mono">(b.confirmation_code.clone())</span>
                    </p>
                    <p class="text-sm">
                        (format!(
                            "{} → {} · {} guest(s)",
                            b.date_from.format("%a %-d %b %Y"),
                            b.date_to.format("%a %-d %b %Y"),
                            b.number_of_persons,
                        ))
                    </p>
                    <p class="text-sm font-medium">
                        (money(&b.currency, b.total_price))
                    </p>
                    if let Some(code) = b.promo_code.clone() {
                        <p
                            id=(format!("booking-promo-{id}"))
                            class="text-sm text-muted-foreground"
                        >
                            (format!(
                                "Includes promo discount ({code}): -{}",
                                money(&b.currency, b.promo_discount),
                            ))
                        </p>
                    }
                </div>
                <span
                    id=(format!("status-badge-{id}"))
                    class="rounded-full border border-border px-3 py-1 text-xs font-medium capitalize"
                >
                    (status.clone())
                </span>
            </div>
            if is_pending {
                <p class="text-sm text-muted-foreground">
                    (format!(
                        "Your dates are held until {held_until} while payment is arranged.",
                    ))
                </p>
            }
            if !addon_rows.is_empty() {
                <section
                    id=(format!("booking-addons-{id}"))
                    aria-label="Add-on services"
                    class="space-y-2 rounded-lg border border-border p-4 text-sm"
                >
                    <div class="flex items-baseline justify-between gap-2">
                        <h3
                            class="text-xs font-semibold tracking-wide text-muted-foreground uppercase"
                        >
                            "Add-on Services"
                        </h3>
                        if let Some(sub) = addons_subtotal {
                            <span class="font-medium tabular-nums">
                                "Subtotal: "
                                (sub)
                            </span>
                        }
                    </div>
                    <ul class="divide-y divide-border">
                        for addon in addon_rows {
                            <li
                                id=(format!("booking-addon-{}", addon.id))
                                class="space-y-1 py-2 first:pt-0 last:pb-0"
                            >
                                <div
                                    class="flex flex-wrap items-baseline justify-between gap-2"
                                >
                                    <div>
                                        <span class="font-medium">(addon.name)</span>
                                        <span class="ml-2 text-xs text-muted-foreground">
                                            (addon.meta)
                                        </span>
                                    </div>
                                    <div class="text-right tabular-nums">
                                        <span class="font-medium">(addon.subtotal)</span>
                                        <span class="ml-2 text-xs text-muted-foreground">
                                            "Tax: "
                                            (addon.tax)
                                        </span>
                                    </div>
                                </div>
                                if let Some(date) = addon.service_date {
                                    <p class="text-xs text-muted-foreground">
                                        "Service date: "
                                        (date)
                                    </p>
                                }
                                if let Some(note) = addon.guest_note {
                                    <p class="text-xs text-muted-foreground">
                                        "Note: "
                                        (note)
                                    </p>
                                }
                            </li>
                        }
                    </ul>
                </section>
            }
            booking_location(booking_id: b.id, location: b.listing_location)
            if is_cancelled {
                if let Some(href) = book_again.clone() {
                    <p class="text-sm">
                        "This reservation is cancelled. "
                        <a href=(href)>"Book again"</a>
                    </p>
                }
            }
            if let Some(change) = card.pending_change.clone() {
                let rid = change.id;
                let by_guest = change.initiated_by_role == ChangeInitiatorRole::Guest;
                let is_quoted_pending_guest = change.status
                    == ReservationChangeStatus::QuotedPendingGuest;
                let is_pending_host_quote = change.status
                    == ReservationChangeStatus::PendingHostQuote;
                let quoted_rows = if is_quoted_pending_guest {
                    quoted_change_addon_rows(&change)
                } else {
                    Vec::new()
                };
                let quote_expires = change.quote_expires_at.map(
                    |ts| ts.format("%a %-d %b, %H:%M UTC").to_string(),
                );
                <section
                    id=(format!("pending-change-banner-{id}"))
                    aria-label="Pending reservation change"
                    class="space-y-2 rounded-lg border border-border p-4 text-sm"
                >
                    <p class="font-medium">
                        (if is_quoted_pending_guest {
                            "Host quoted your reservation change"
                        } else if is_pending_host_quote {
                            "Change request awaiting host quote"
                        } else if by_guest {
                            "Change request pending host approval"
                        } else {
                            "Your host proposed a change"
                        })
                    </p>
                    <p>
                        (format!(
                            "{} → {}, {} guest(s) · new total {} (balance due {})",
                            change.proposed_date_from.format("%a %-d %b %Y"),
                            change.proposed_date_to.format("%a %-d %b %Y"),
                            change.proposed_number_of_persons,
                            money(&change.currency, change.proposed_total_price),
                            money(&change.currency, change.balance_due),
                        ))
                    </p>
                    if let Some(exp) = quote_expires {
                        <p class="text-xs text-muted-foreground">
                            "Quote expires: "
                            (exp)
                        </p>
                    }
                    if !quoted_rows.is_empty() {
                        <ul class="space-y-1 text-xs">
                            for row in quoted_rows {
                                <li class="flex justify-between gap-2">
                                    <span>(row.name)</span>
                                    <span class="font-medium tabular-nums">
                                        (row.status_or_price)
                                    </span>
                                </li>
                            }
                        </ul>
                    }
                    if let Some(reason) = change.pricing_snapshot.promo_lost_reason.clone(

                    ) {
                        <p
                            id=(format!("pending-change-promo-lost-{id}"))
                            role="alert"
                            class="text-destructive"
                        >
                            (format!("This change removes your promo discount. {reason}"))
                        </p>
                    }
                    <div class="flex flex-wrap gap-2">
                        if is_quoted_pending_guest {
                            <form
                                method="post"
                                action=(format!(
                                    "/bookings/{id}/change-requests/{rid}/accept",
                                ))
                            >
                                <button
                                    id=(format!("btn-accept-quoted-change-{rid}"))
                                    type="submit"
                                    class="h-10 rounded-full bg-primary px-4 text-primary-foreground"
                                >
                                    "Accept & Pay / Confirm Change"
                                </button>
                            </form>
                            <form
                                method="post"
                                action=(format!(
                                    "/bookings/{id}/change-requests/{rid}/decline",
                                ))
                            >
                                <button
                                    id=(format!("btn-decline-change-{rid}"))
                                    type="submit"
                                    class="h-10 rounded-full border border-border px-4"
                                >
                                    "Decline"
                                </button>
                            </form>
                        } else if by_guest {
                            <form
                                method="post"
                                action=(format!(
                                    "/bookings/{id}/change-requests/{rid}/cancel",
                                ))
                            >
                                <button
                                    id=(format!("btn-cancel-change-{rid}"))
                                    type="submit"
                                    class="h-10 rounded-full border border-border px-4"
                                >
                                    "Withdraw request"
                                </button>
                            </form>
                        } else {
                            <form
                                method="post"
                                action=(format!(
                                    "/bookings/{id}/change-requests/{rid}/approve",
                                ))
                            >
                                <button
                                    id=(format!("btn-approve-change-{rid}"))
                                    type="submit"
                                    class="h-10 rounded-full bg-primary px-4 text-primary-foreground"
                                >
                                    "Accept change"
                                </button>
                            </form>
                            <form
                                method="post"
                                action=(format!(
                                    "/bookings/{id}/change-requests/{rid}/decline",
                                ))
                            >
                                <button
                                    id=(format!("btn-decline-change-{rid}"))
                                    type="submit"
                                    class="h-10 rounded-full border border-border px-4"
                                >
                                    "Decline"
                                </button>
                            </form>
                        }
                    </div>
                </section>
            }
            <div id=(format!("booking-actions-{id}")) class="flex flex-wrap gap-2">
                if let Some(slug) = card.listing_slug.clone() {
                    <a href=(format!("/listings/{slug}")) class=(action)>
                        "View Listing"
                    </a>
                }
                <a
                    href=(format!("/bookings/{}/messages", b.confirmation_code))
                    class=(action)
                >
                    "Message host"
                </a>
                if is_confirmed {
                    <a
                        id=(format!("btn-change-dates-{id}"))
                        href=(format!("/bookings/{id}/change-dates"))
                        class=(action)
                    >
                        "Modify stay"
                    </a>
                }
                if has_receipt {
                    <a
                        id=(format!("btn-receipt-{id}"))
                        href=(receipt_href)
                        class=(action)
                    >
                        "Tax receipt"
                    </a>
                }
                if let Some(href) = review_href {
                    <a href=(href) class=(action)>"Write a review"</a>
                }
                if !is_cancelled {
                    <button
                        id=(format!("btn-cancel-{id}"))
                        type="button"
                        hx-get=(format!("/bookings/{id}/cancel"))
                        hx-target="#cancel-dialog-slot"
                        hx-swap="innerHTML"
                        class="inline-flex h-10 items-center rounded-full border border-destructive px-4 text-sm font-medium text-destructive"
                    >
                        "Cancel reservation"
                    </button>
                }
            </div>
        </article>
    })
}

/// Listings by id, to name a guest's stays. Includes inactive ones, because a
/// stay still needs its name after the host deactivates the listing.
async fn listing_index(cx: &Cx) -> HashMap<Uuid, ListingResponse> {
    get_api_client(cx)
        .search_listings(ListingSearchParams {
            per_page: Some(100),
            include_inactive: true,
            ..Default::default()
        })
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|l| (l.id, l))
        .collect()
}

/// The signed-in guest's bookings (their own only).
#[page("/bookings")]
pub async fn bookings_page(cx: &Cx) -> Result<impl View> {
    let guest = guest(cx).await?;
    let token = service_token(cx, &guest)?;
    let (bookings, listings) = tokio::join!(
        get_api_client(cx).get_user_bookings_as(guest.user_id, &token),
        listing_index(cx)
    );
    let bookings = bookings.map_err(web_client::app_error)?;
    let mut pending_changes = HashMap::new();
    for b in bookings.iter().filter(|b| status_of(b) == "confirmed") {
        let pending = get_api_client(cx)
            .list_reservation_change_requests(b.id, Some(&token))
            .await
            .unwrap_or_default()
            .into_iter()
            .find(|r| r.status.is_active());
        if let Some(p) = pending {
            pending_changes.insert(b.id, p);
        }
    }
    let cards: Vec<BookingCard> = bookings
        .into_iter()
        .map(|b| {
            let listing = listings.get(&b.listing_id);
            BookingCard {
                listing_name: listing
                    .map(|l| l.name.clone())
                    .unwrap_or_else(|| "Your stay".to_string()),
                // Inactive listings have no public page to link to.
                listing_slug: listing.filter(|l| l.is_active).map(|l| l.slug.clone()),
                location: listing
                    .map(|l| match &l.city {
                        Some(city) => format!("{city}, {}", l.country),
                        None => l.country.clone(),
                    })
                    .unwrap_or_default(),
                pending_change: pending_changes.remove(&b.id),
                booking: b,
            }
        })
        .collect();
    let just_booked = parse_query_params::<BookingsQuery>(cx)
        .ok()
        .and_then(|q| q.new_booking)
        .is_some();
    Ok(view! {
        <div class="space-y-8">
            if just_booked {
                <div
                    id="booking-success-toast"
                    role="status"
                    class="rounded-lg border border-border bg-card p-4 text-sm"
                >
                    "Your dates are held. We'll confirm your reservation once payment is arranged."
                </div>
            }
            <div class="flex flex-wrap items-end justify-between gap-4">
                <h1 class="font-serif text-[clamp(32px,4vw,48px)]">"My bookings"</h1>
                <a href="/listings" class="text-sm font-medium">"Book another stay"</a>
            </div>
            <div id="upcoming-bookings-container" class="space-y-6">
                if cards.is_empty() {
                    <div
                        id="no-bookings-card"
                        class="rounded-[var(--radius-surface,16px)] border border-border bg-card p-10 text-center"
                    >
                        <p class="font-serif text-xl">"No bookings yet"</p>
                        <p class="mt-2 text-sm text-muted-foreground">
                            <a href="/listings">"Explore our villas"</a>
                        </p>
                    </div>
                } else {
                    for card in cards {
                        booking_card(card: card)
                    }
                }
            </div>
            <div id="cancel-dialog-slot"></div>
        </div>
    })
}

async fn refund_quote(cx: &Cx, id: Uuid) -> Result<RefundQuote> {
    let guest = guest(cx).await?;
    owned_booking(cx, &guest, id).await?;
    let token = service_token(cx, &guest)?;
    get_api_client(cx)
        .get_cancellation_quote_as(id, &token)
        .await
        .map_err(|e| web_client::app_error(e).into())
}

#[derive(Clone)]
struct AddonRefundDisplay {
    name: String,
    refund: String,
    original: String,
}

#[component]
async fn quote_details(cx: &Cx, quote: RefundQuote, currency: String) -> Result<impl View> {
    let pct = (quote.policy_pct * Decimal::ONE_HUNDRED).round();
    let has_addons = quote.addons_refund > Decimal::ZERO || !quote.addon_refunds.is_empty();
    let addons_refund = money(&currency, quote.addons_refund);
    let addon_lines: Vec<AddonRefundDisplay> = quote
        .addon_refunds
        .iter()
        .map(|line| {
            let mut refund = money(&currency, line.refund_amount);
            if line.refund_tax > Decimal::ZERO {
                refund.push_str(&format!(" (+ {} tax)", money(&currency, line.refund_tax)));
            }
            let original = money(&currency, line.line_subtotal + line.line_tax);
            AddonRefundDisplay {
                name: line.name.clone(),
                refund,
                original,
            }
        })
        .collect();
    Ok(view! {
        <dl
            id="cancel-modal-quote-details"
            class="space-y-1.5 rounded-lg border border-border p-4 text-sm"
        >
            <div class="flex justify-between">
                <dt>"Refund schedule"</dt>
                <dd>(format!("{pct}% of accommodation & add-ons"))</dd>
            </div>
            if has_addons {
                <div class="flex justify-between">
                    <dt>"Add-ons refund"</dt>
                    <dd id="cancel-addons-refund">(addons_refund)</dd>
                </div>
                if !addon_lines.is_empty() {
                    <div
                        id="cancel-addon-refund-lines"
                        class="space-y-1 border-t border-border pt-1.5 text-xs"
                    >
                        for line in addon_lines {
                            <div
                                class="flex justify-between gap-2 text-muted-foreground"
                            >
                                <dt>
                                    (format!("{} (paid {})", line.name, line.original))
                                </dt>
                                <dd class="tabular-nums">(line.refund)</dd>
                            </div>
                        }
                    </div>
                }
            }
            <div class="flex justify-between border-t border-border pt-1.5 font-medium">
                <dt>"Refund Total"</dt>
                <dd>(money(&currency, quote.refund_total))</dd>
            </div>
            <div class="flex justify-between text-muted-foreground">
                <dt>"Retained / fees"</dt>
                <dd>(money(&currency, quote.retained_total))</dd>
            </div>
        </dl>
    })
}

/// Refund quote for one of the guest's bookings (decision D8: 404 for
/// anyone else's).
#[page("/bookings/{id}/cancellation-quote")]
pub async fn cancellation_quote(cx: &Cx) -> Result<impl View> {
    let id = parse_booking_id(id(cx))?;
    let guest = guest(cx).await?;
    let booking = owned_booking(cx, &guest, id).await?;
    let quote = refund_quote(cx, id).await?;
    let currency = booking.currency;
    Ok(view! { quote_details(quote: quote, currency: currency) })
}

/// The cancel confirmation dialog, swapped into the page and opened by
/// `ui.js` (`data-auto-open`).
#[page("/bookings/{id}/cancel")]
pub async fn cancel_dialog(cx: &Cx) -> Result<impl View> {
    let id = parse_booking_id(id(cx))?;
    let guest = guest(cx).await?;
    let booking = owned_booking(cx, &guest, id).await?;
    let quote = refund_quote(cx, id).await.ok();
    let currency = booking.currency.clone();
    let action = format!("/bookings/{id}/cancel");
    Ok(view! {
        <dialog
            id="cancel-booking-modal"
            data-auto-open=""
            aria-labelledby="cancel-title"
            class="m-auto w-[min(480px,92vw)] rounded-[var(--radius-surface,16px)] bg-card p-6 text-card-foreground backdrop:bg-black/50"
        >
            <div class="space-y-4">
                <h2 id="cancel-title" class="font-serif text-2xl">
                    "Cancel reservation?"
                </h2>
                <p class="text-sm">
                    "Reservation "
                    <span class="font-mono">(booking.confirmation_code.clone())</span>
                </p>
                if let Some(quote) = quote {
                    quote_details(quote: quote, currency: currency)
                } else {
                    <p
                        id="cancel-modal-quote-details"
                        class="text-sm text-muted-foreground"
                    >
                        "Your refund will follow the property's cancellation schedule."
                    </p>
                }
                <form method="post" action=(action) class="flex justify-end gap-2">
                    <button
                        type="button"
                        data-dialog-close=""
                        class="h-10 rounded-full border border-border px-4 text-sm"
                    >
                        "Keep Reservation"
                    </button>
                    <button
                        type="submit"
                        class="h-10 rounded-full bg-destructive px-4 text-sm font-medium text-destructive-foreground"
                    >
                        "Yes, Cancel Booking"
                    </button>
                </form>
            </div>
        </dialog>
    })
}

/// Cancels one of the guest's bookings.
#[page(POST "/bookings/{id}/cancel")]
pub async fn cancel_booking(cx: &Cx) -> Result<()> {
    let id = parse_booking_id(id(cx))?;
    let guest = guest(cx).await?;
    owned_booking(cx, &guest, id).await?;
    let token = service_token(cx, &guest)?;
    let request = UpdatedBookingRequest {
        status: Some("cancelled".to_string()),
        ..Default::default()
    };
    get_api_client(cx)
        .update_booking_with_auth(id, &request, Some(&token))
        .await
        .map_err(web_client::app_error)?;
    tracing::info!(booking_id = %id, "booking cancelled by guest");
    Err(see_other("/bookings").into())
}

#[cfg(test)]
mod bookings_location_tests {
    //! Spec 103 §1.8: the location block on a guest's booking card.
    use super::*;
    use topcoat::view::ViewExt;
    use web_ui_common::map_config::testing::maps_on;

    const POINT: ListingLocation = ListingLocation {
        latitude: 18.012345,
        longitude: -76.790123,
    };

    fn booking(status: &str, location: Option<ListingLocation>) -> BookingResponse {
        let parsed: std::result::Result<BookingResponse, _> = serde_json::from_value(
            serde_json::json!({
                "id": Uuid::now_v7(),
                "confirmation_code": "OP-ABC123",
                "guest_id": Uuid::now_v7(),
                "listing_id": Uuid::now_v7(),
                "status": status,
                "date_from": "2030-08-01",
                "date_to": "2030-08-04",
                "currency": "USD",
                "daily_rate": "200",
                "number_of_persons": 2,
                "total_days": 3,
                "sub_total_price": "600",
                "discount_value": "0",
                "tax_value": "0",
                "total_price": "600",
                "cancellation_policy": "Flexible",
                "metadata": {"num_adults": 2, "num_children": 0, "num_infants": 0, "num_pets": 0, "is_business_trip": false},
                "listing_location": location,
                "created_at": "2030-01-01T00:00:00Z",
                "updated_at": "2030-01-01T00:00:00Z",
            }),
        );
        match parsed {
            Ok(b) => b,
            Err(e) => panic!("{e}"),
        }
    }

    async fn card(cx: &Cx, booking: BookingResponse) -> String {
        let card = BookingCard {
            booking,
            listing_name: "Sea Grape".into(),
            listing_slug: Some("sea-grape".into()),
            location: "Ocho Rios, Jamaica".into(),
            pending_change: None,
        };
        match view! { booking_card(card: card) }.first().await {
            Ok(handle) => handle.render(cx),
            Err(e) => panic!("render failed: {e}"),
        }
    }

    #[tokio::test]
    async fn a_located_booking_shows_its_exact_point() {
        let cx = &maps_on();
        let out = card(cx, booking("Confirmed", Some(POINT))).await;
        for expected in [
            r#"data-map="booking""#,
            r#"data-lat="18.012345""#,
            r#"data-lng="-76.790123""#,
            r#"data-precision="exact""#,
            "Exact location for your stay.",
        ] {
            assert!(out.contains(expected), "missing {expected}: {out}");
        }
        assert_eq!(out.matches("data-map=").count(), 1, "{out}");
    }

    #[tokio::test]
    async fn other_cards_render_as_before() {
        let cx = &maps_on();
        for status in ["Pending", "Confirmed", "Completed", "Cancelled"] {
            let out = card(cx, booking(status, None)).await;
            assert!(!out.contains("data-map"), "{status}: {out}");
            assert!(!out.contains("booking-location-"), "{status}: {out}");
            assert!(!out.contains("Exact location"), "{status}: {out}");
        }
    }

    #[tokio::test]
    async fn maps_off_means_no_block() {
        let cx = &Cx::default();
        let out = card(cx, booking("Confirmed", Some(POINT))).await;
        assert!(!out.contains("booking-location-"), "{out}");
        assert!(!out.contains("18.012345"), "{out}");
    }
}

#[cfg(test)]
mod bookings_addons_tests {
    use super::*;
    use chrono::{DateTime, NaiveDate, Utc};
    use common::addon::AddonPricingUnit;
    use common::cancellation::AddonRefundLine;
    use rust_decimal_macros::dec;
    use topcoat::view::ViewExt;

    #[tokio::test]
    async fn booking_card_renders_itemized_addons_with_escaped_guest_note()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let addon_id = Uuid::now_v7();
        let now = DateTime::<Utc>::from_timestamp(1_700_000_000, 0).unwrap_or_default();
        let mut booking: BookingResponse = serde_json::from_value(serde_json::json!({
            "id": Uuid::now_v7(),
            "confirmation_code": "OP-ADDON1",
            "guest_id": Uuid::now_v7(),
            "listing_id": Uuid::now_v7(),
            "status": "confirmed",
            "date_from": "2030-08-01",
            "date_to": "2030-08-04",
            "currency": "USD",
            "daily_rate": "200",
            "number_of_persons": 2,
            "total_days": 3,
            "sub_total_price": "600",
            "discount_value": "0",
            "tax_value": "120",
            "total_price": "920",
            "cancellation_policy": "Flexible",
            "metadata": {"num_adults": 2, "num_children": 0, "num_infants": 0, "num_pets": 0, "is_business_trip": false},
            "addons_subtotal": "200.00",
            "taxable_addons_subtotal": "200.00",
            "created_at": "2030-01-01T00:00:00Z",
            "updated_at": "2030-01-01T00:00:00Z"
        }))?;
        booking.addons = vec![BookingAddonSnapshot {
            id: addon_id,
            booking_id: booking.id,
            listing_addon_id: Some(Uuid::now_v7()),
            catalogue_id: None,
            name: "Private Chef".to_string(),
            pricing_unit: AddonPricingUnit::PerStay,
            unit_price_listing: dec!(200.00),
            unit_price_payment: dec!(200.00),
            quantity: 1,
            nights: 3,
            guests: 2,
            service_date: NaiveDate::from_ymd_opt(2030, 8, 2),
            guest_note: Some("Allergic to <nuts>".to_string()),
            is_taxable: true,
            line_subtotal: dec!(200.00),
            line_tax: dec!(30.00),
            created_at: now,
        }];

        let card_data = BookingCard {
            booking,
            listing_name: "Sea Grape".into(),
            listing_slug: Some("sea-grape".into()),
            location: "Ocho Rios, Jamaica".into(),
            pending_change: None,
        };
        let cx = &Cx::default();
        let html = view! { booking_card(card: card_data) }
            .first()
            .await
            .map_err(|e| format!("render failed: {e}"))?
            .render(cx);

        assert!(html.contains("Add-on Services"), "{html}");
        assert!(html.contains("Private Chef"), "{html}");
        assert!(html.contains("Qty 1"), "{html}");
        assert!(html.contains("2030-08-02"), "{html}");
        assert!(html.contains("Allergic to &lt;nuts&gt;"), "{html}");
        assert!(!html.contains("Allergic to <nuts>"), "{html}");
        assert!(html.contains("USD $200.00"), "{html}");
        assert!(html.contains("USD $30.00"), "{html}");
        Ok(())
    }

    #[tokio::test]
    async fn cancellation_quote_details_renders_addon_refund_lines_and_total()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let quote = RefundQuote {
            policy_pct: dec!(0.50),
            accommodation_refund: dec!(300.00),
            cleaning_refund: dec!(50.00),
            deposit_refund: dec!(0.00),
            addons_refund: dec!(100.00),
            tax_refund: dec!(67.50),
            platform_fee_refund: dec!(0.00),
            addon_refunds: vec![AddonRefundLine {
                listing_addon_id: Some(Uuid::now_v7()),
                name: "Private Chef".to_string(),
                line_subtotal: dec!(200.00),
                line_tax: dec!(30.00),
                refund_amount: dec!(100.00),
                refund_tax: dec!(15.00),
            }],
            refund_total: dec!(517.50),
            retained_total: dec!(347.50),
        };
        let cx = &Cx::default();
        let html = view! { quote_details(quote: quote, currency: "USD".to_string()) }
            .first()
            .await
            .map_err(|e| format!("render failed: {e}"))?
            .render(cx);

        assert!(html.contains(r#"id="cancel-addons-refund""#), "{html}");
        assert!(html.contains(r#"id="cancel-addon-refund-lines""#), "{html}");
        assert!(html.contains("Private Chef"), "{html}");
        assert!(html.contains("USD $100.00 (+ USD $15.00 tax)"), "{html}");
        Ok(())
    }
}
