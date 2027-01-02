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
use web_ui_common::components::map::{MapKind, MapPoint, map_container};
use web_ui_common::map_config::map_config;

use crate::addons::pricing_unit_label;
use crate::l10n::{active, money, path, t};
use crate::support::{guest, owned_booking, parse_booking_id, service_token};
use common::locale::SupportedLocale;
use topcoat::l10n::DateTimeStyle;
use web_ui_common::l10n::{fmt, plain};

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

/// A booking status as the guest reads it; an unknown one is shown as stored.
fn status_label(cx: &Cx, status: &str) -> String {
    let text = match status {
        "pending" => t!(booking_status_pending),
        "confirmed" => t!(booking_status_confirmed),
        "completed" => t!(booking_status_completed),
        "cancelled" => t!(booking_status_cancelled),
        "refunded" => t!(booking_status_refunded),
        other => return other.to_string(),
    };
    plain(cx, text)
}

/// A moment in UTC, as the request's language writes it, marked "UTC".
pub(crate) fn utc_time(cx: &Cx, at: chrono::DateTime<chrono::Utc>) -> String {
    let when = fmt::date_time(
        active(cx),
        at.naive_utc(),
        DateTimeStyle::Medium,
        DateTimeStyle::Short,
    );
    format!("{when} UTC")
}

/// "Sat, Dec 5, 2026 → Wed, Dec 9, 2026 · 2 guests".
pub(crate) fn stay_line(
    cx: &Cx,
    from: chrono::NaiveDate,
    to: chrono::NaiveDate,
    guests: i32,
) -> String {
    let locale = active(cx);
    plain(
        cx,
        t!(
            booking_stay_line,
            check_in: fmt::stay_date(locale, from),
            check_out: fmt::stay_date(locale, to),
            count: guests
        ),
    )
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
            meta: plain(
                cx,
                t!(
                    booking_addon_meta,
                    quantity: a.quantity.to_string(),
                    unit: pricing_unit_label(cx, a.pricing_unit)
                ),
            ),
            service_date: a
                .service_date
                .map(|d| fmt::date(active(cx), d, DateTimeStyle::Medium)),
            guest_note: a
                .guest_note
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_string),
            subtotal: money(cx, currency, a.line_subtotal),
            tax: if a.is_taxable || a.line_tax > Decimal::ZERO {
                money(cx, currency, a.line_tax)
            } else {
                plain(cx, t!(booking_tax_exempt))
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
    cx: &Cx,
    change: &ReservationChangeRequestResponse,
) -> Vec<QuotedAddonSummaryRow> {
    let mut rows: Vec<QuotedAddonSummaryRow> = change
        .pricing_snapshot
        .addons
        .iter()
        .map(|a| QuotedAddonSummaryRow {
            name: format!("{} (×{})", a.name, a.quantity),
            status_or_price: plain(
                cx,
                t!(
                    booking_amount_plus_gct,
                    amount: money(cx, &change.currency, a.line_subtotal),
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
            rows.push(QuotedAddonSummaryRow {
                name: plain(
                    cx,
                    t!(booking_addon_unnamed, id: listing_addon_id.to_string()),
                ),
                status_or_price: plain(cx, t!(booking_addon_declined)),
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
        (b.addons_subtotal > Decimal::ZERO).then(|| money(cx, &b.currency, b.addons_subtotal));
    let held_until = utc_time(cx, b.created_at + Duration::hours(HOLD_HOURS));
    let stay = stay_line(cx, b.date_from, b.date_to, b.number_of_persons);
    let total = money(cx, &b.currency, b.total_price);
    let promo_line = b.promo_code.clone().map(|code| {
        plain(
            cx,
            t!(
                booking_promo_line,
                code: code,
                amount: money(cx, &b.currency, b.promo_discount)
            ),
        )
    });
    let early_bird_line = (b.early_bird_discount > Decimal::ZERO).then(|| {
        let percent = web_ui_common::components::domain::price_breakdown::percent_text(
            web_ui_common::l10n::active_or_en(cx),
            b.early_bird_percent.unwrap_or_default(),
        );
        plain(
            cx,
            t!(
                booking_early_bird_line,
                percent: percent,
                amount: money(cx, &b.currency, b.early_bird_discount)
            ),
        )
    });
    let status_text = status_label(cx, &status);
    let receipt = common::tax_document::document_number(
        common::tax_document::TaxDocumentType::PaymentReceipt,
        chrono::Datelike::year(&b.date_from),
        &b.confirmation_code,
        1,
    );
    let booking_id = b.id;
    let receipt_href = path(cx, &format!("/bookings/{booking_id}/documents/{receipt}"));
    let review_href = b
        .review_eligibility
        .as_ref()
        .filter(|r| r.is_eligible)
        .and_then(|r| r.token.clone())
        .map(|t| path(cx, &format!("/reviews/submit?token={t}")));
    let book_again = card.listing_slug.as_ref().map(|slug| {
        path(cx, &format!("/listings/{slug}"))
            + &format!("?check_in={}&check_out={}", b.date_from, b.date_to)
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
                        " · "
                        (t!(booking_reservation))
                        " "
                        <span class="font-mono">(b.confirmation_code.clone())</span>
                    </p>
                    <p class="text-sm">
                        (stay)
                    </p>
                    <p class="text-sm font-medium">
                        (total)
                    </p>
                    if let Some(early_bird) = early_bird_line {
                        <p
                            id=(format!("booking-early-bird-{id}"))
                            class="text-sm text-muted-foreground"
                        >
                            (early_bird)
                        </p>
                    }
                    if let Some(promo) = promo_line {
                        <p
                            id=(format!("booking-promo-{id}"))
                            class="text-sm text-muted-foreground"
                        >
                            (promo)
                        </p>
                    }
                </div>
                <span
                    id=(format!("status-badge-{id}"))
                    class="rounded-full border border-border px-3 py-1 text-xs font-medium capitalize"
                >
                    (status_text)
                </span>
            </div>
            if is_pending {
                <p class="text-sm text-muted-foreground">
                    (plain(cx, t!(booking_held_until, time: held_until)))
                </p>
            }
            if !addon_rows.is_empty() {
                <section
                    id=(format!("booking-addons-{id}"))
                    aria-label=(t!(booking_addons_heading))
                    class="space-y-2 rounded-lg border border-border p-4 text-sm"
                >
                    <div class="flex items-baseline justify-between gap-2">
                        <h3
                            class="text-xs font-semibold tracking-wide text-muted-foreground uppercase"
                        >
                            (t!(booking_addons_heading))
                        </h3>
                        if let Some(sub) = addons_subtotal {
                            <span class="font-medium tabular-nums">
                                (plain(cx, t!(booking_subtotal, amount: sub)))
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
                                            (plain(cx, t!(booking_tax, amount: addon.tax)))
                                        </span>
                                    </div>
                                </div>
                                if let Some(date) = addon.service_date {
                                    <p class="text-xs text-muted-foreground">
                                        (plain(cx, t!(booking_service_date, date: date)))
                                    </p>
                                }
                                if let Some(note) = addon.guest_note {
                                    <p class="text-xs text-muted-foreground">
                                        (plain(cx, t!(booking_note, note: note)))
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
                        (t!(booking_cancelled_note)) " "
                        <a href=(href)>(t!(booking_book_again))</a>
                    </p>
                }
            }
            if let Some(change) = card.pending_change.clone() {
                let rid = change.id;
                let change_base = path(cx, &format!("/bookings/{id}/change-requests/{rid}"));
                let by_guest = change.initiated_by_role == ChangeInitiatorRole::Guest;
                let is_quoted_pending_guest = change.status
                    == ReservationChangeStatus::QuotedPendingGuest;
                let is_pending_host_quote = change.status
                    == ReservationChangeStatus::PendingHostQuote;
                let quoted_rows = if is_quoted_pending_guest {
                    quoted_change_addon_rows(cx, &change)
                } else {
                    Vec::new()
                };
                let quote_expires = change.quote_expires_at.map(|ts| utc_time(cx, ts));
                let change_line = plain(
                    cx,
                    t!(
                        booking_change_line,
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
                let promo_lost = change.pricing_snapshot.promo_lost_reason.clone().map(
                    |reason| {
                        let lead = plain(cx, t!(booking_change_promo_lost));
                        match active(cx) {
                            SupportedLocale::En => format!("{lead} {reason}"),
                            _ => lead,
                        }
                    },
                );
                <section
                    id=(format!("pending-change-banner-{id}"))
                    aria-label=(t!(booking_change_pending_label))
                    class="space-y-2 rounded-lg border border-border p-4 text-sm"
                >
                    <p class="font-medium">
                        (if is_quoted_pending_guest {
                            t!(booking_change_quoted)
                        } else if is_pending_host_quote {
                            t!(booking_change_awaiting_quote)
                        } else if by_guest {
                            t!(booking_change_pending_host)
                        } else {
                            t!(booking_change_host_proposed)
                        })
                    </p>
                    <p>
                        (change_line)
                    </p>
                    if let Some(exp) = quote_expires {
                        <p class="text-xs text-muted-foreground">
                            (plain(cx, t!(booking_quote_expires, time: exp)))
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
                    if let Some(reason) = promo_lost {
                        <p
                            id=(format!("pending-change-promo-lost-{id}"))
                            role="alert"
                            class="text-destructive"
                        >
                            (reason)
                        </p>
                    }
                    <div class="flex flex-wrap gap-2">
                        if is_quoted_pending_guest {
                            <form
                                method="post"
                                action=(format!("{change_base}/accept"))
                            >
                                <button
                                    id=(format!("btn-accept-quoted-change-{rid}"))
                                    type="submit"
                                    class="h-10 rounded-full bg-primary px-4 text-primary-foreground"
                                >
                                    (t!(booking_change_accept_pay))
                                </button>
                            </form>
                            <form
                                method="post"
                                action=(format!("{change_base}/decline"))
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
                                action=(format!("{change_base}/cancel"))
                            >
                                <button
                                    id=(format!("btn-cancel-change-{rid}"))
                                    type="submit"
                                    class="h-10 rounded-full border border-border px-4"
                                >
                                    (t!(booking_change_withdraw))
                                </button>
                            </form>
                        } else {
                            <form
                                method="post"
                                action=(format!("{change_base}/approve"))
                            >
                                <button
                                    id=(format!("btn-approve-change-{rid}"))
                                    type="submit"
                                    class="h-10 rounded-full bg-primary px-4 text-primary-foreground"
                                >
                                    (t!(booking_change_accept))
                                </button>
                            </form>
                            <form
                                method="post"
                                action=(format!("{change_base}/decline"))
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
                    <a href=(path(cx, &format!("/listings/{slug}"))) class=(action)>
                        (t!(booking_view_listing))
                    </a>
                }
                <a
                    href=(path(cx, &format!("/bookings/{}/messages", b.confirmation_code)))
                    class=(action)
                >
                    (t!(booking_message_host))
                </a>
                if is_confirmed {
                    <a
                        id=(format!("btn-change-dates-{id}"))
                        href=(path(cx, &format!("/bookings/{id}/change-dates")))
                        class=(action)
                    >
                        (t!(booking_modify_stay))
                    </a>
                }
                if has_receipt {
                    <a
                        id=(format!("btn-receipt-{id}"))
                        href=(receipt_href)
                        class=(action)
                    >
                        (t!(booking_tax_receipt))
                    </a>
                }
                if let Some(href) = review_href {
                    <a href=(href) class=(action)>(t!(booking_write_review))</a>
                }
                if !is_cancelled {
                    <button
                        id=(format!("btn-cancel-{id}"))
                        type="button"
                        hx-get=(path(cx, &format!("/bookings/{id}/cancel")))
                        hx-target="#cancel-dialog-slot"
                        hx-swap="innerHTML"
                        class="inline-flex h-10 items-center rounded-full border border-destructive px-4 text-sm font-medium text-destructive"
                    >
                        (t!(booking_cancel))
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
#[page("/{locale}/bookings")]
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
                    .unwrap_or_else(|| plain(cx, t!(booking_your_stay))),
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
                    (t!(booking_just_booked))
                </div>
            }
            <div class="flex flex-wrap items-end justify-between gap-4">
                <h1 class="font-serif text-[clamp(32px,4vw,48px)]">(t!(booking_heading))</h1>
                <a href=(path(cx, "/listings")) class="text-sm font-medium">
                    (t!(booking_book_another))
                </a>
            </div>
            <div id="upcoming-bookings-container" class="space-y-6">
                if cards.is_empty() {
                    <div
                        id="no-bookings-card"
                        class="rounded-[var(--radius-surface,16px)] border border-border bg-card p-10 text-center"
                    >
                        <p class="font-serif text-xl">(t!(booking_none))</p>
                        <p class="mt-2 text-sm text-muted-foreground">
                            <a href=(path(cx, "/listings"))>(t!(booking_explore))</a>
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
    let addons_refund = money(cx, &currency, quote.addons_refund);
    let addon_lines: Vec<AddonRefundDisplay> = quote
        .addon_refunds
        .iter()
        .map(|line| {
            let amount = money(cx, &currency, line.refund_amount);
            let refund = if line.refund_tax > Decimal::ZERO {
                plain(
                    cx,
                    t!(
                        booking_refund_plus_tax,
                        amount: amount,
                        tax: money(cx, &currency, line.refund_tax)
                    ),
                )
            } else {
                amount
            };
            let original = money(cx, &currency, line.line_subtotal + line.line_tax);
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
                <dt>(t!(booking_refund_schedule))</dt>
                <dd>(plain(cx, t!(booking_refund_pct, pct: pct.to_string())))</dd>
            </div>
            if has_addons {
                <div class="flex justify-between">
                    <dt>(t!(booking_addons_refund))</dt>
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
                                    (plain(
                                        cx,
                                        t!(booking_refund_line, name: line.name, paid: line.original),
                                    ))
                                </dt>
                                <dd class="tabular-nums">(line.refund)</dd>
                            </div>
                        }
                    </div>
                }
            }
            <div class="flex justify-between border-t border-border pt-1.5 font-medium">
                <dt>(t!(booking_refund_total))</dt>
                <dd>(money(cx, &currency, quote.refund_total))</dd>
            </div>
            <div class="flex justify-between text-muted-foreground">
                <dt>(t!(booking_retained))</dt>
                <dd>(money(cx, &currency, quote.retained_total))</dd>
            </div>
        </dl>
    })
}

/// Refund quote for one of the guest's bookings (decision D8: 404 for
/// anyone else's).
#[page("/{locale}/bookings/{id}/cancellation-quote")]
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
#[page("/{locale}/bookings/{id}/cancel")]
pub async fn cancel_dialog(cx: &Cx) -> Result<impl View> {
    let id = parse_booking_id(id(cx))?;
    let guest = guest(cx).await?;
    let booking = owned_booking(cx, &guest, id).await?;
    let quote = refund_quote(cx, id).await.ok();
    let currency = booking.currency.clone();
    let action = path(cx, &format!("/bookings/{id}/cancel"));
    Ok(view! {
        <dialog
            id="cancel-booking-modal"
            data-auto-open=""
            aria-labelledby="cancel-title"
            class="m-auto w-[min(480px,92vw)] rounded-[var(--radius-surface,16px)] bg-card p-6 text-card-foreground backdrop:bg-black/50"
        >
            <div class="space-y-4">
                <h2 id="cancel-title" class="font-serif text-2xl">
                    (t!(booking_cancel_title))
                </h2>
                <p class="text-sm">
                    (t!(booking_reservation)) " "
                    <span class="font-mono">(booking.confirmation_code.clone())</span>
                </p>
                if let Some(quote) = quote {
                    quote_details(quote: quote, currency: currency)
                } else {
                    <p
                        id="cancel-modal-quote-details"
                        class="text-sm text-muted-foreground"
                    >
                        (t!(booking_refund_follows_schedule))
                    </p>
                }
                <form method="post" action=(action) class="flex justify-end gap-2">
                    <button
                        type="button"
                        data-dialog-close=""
                        class="h-10 rounded-full border border-border px-4 text-sm"
                    >
                        (t!(booking_keep))
                    </button>
                    <button
                        type="submit"
                        class="h-10 rounded-full bg-destructive px-4 text-sm font-medium text-destructive-foreground"
                    >
                        (t!(booking_confirm_cancel))
                    </button>
                </form>
            </div>
        </dialog>
    })
}

/// Cancels one of the guest's bookings.
#[page(POST "/{locale}/bookings/{id}/cancel")]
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
    Err(see_other(path(cx, "/bookings")).into())
}

/// A booking fixture for other modules' tests.
#[cfg(test)]
pub(crate) fn test_booking(status: &str) -> BookingResponse {
    bookings_location_tests::booking(status, None)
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

    pub(super) fn booking(status: &str, location: Option<ListingLocation>) -> BookingResponse {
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
    async fn the_card_shows_the_early_bird_in_each_language() {
        let mut with = booking("Confirmed", None);
        with.currency = "USD".into();
        with.early_bird_percent = Some(rust_decimal::Decimal::new(125, 1));
        with.early_bird_discount = rust_decimal::Decimal::new(9000, 2);
        for (locale, expected) in [
            ("en", "Includes early-bird discount (12.5%): -US$90.00"),
            (
                "es",
                "Incluye descuento por reserva anticipada (12,5\u{a0}%): -90,00\u{a0}US$",
            ),
            (
                "fr",
                "Comprend une réduction réservation anticipée (12,5\u{a0}%)\u{a0}: -90,00\u{a0}$US",
            ),
        ] {
            let cx = &crate::l10n::test_cx(locale);
            // Money uses a no-break space, the message text a plain one.
            let spaced = |text: &str| text.replace("&nbsp;", " ").replace('\u{a0}', " ");
            let out = spaced(&card(cx, with.clone()).await);
            assert!(out.contains("booking-early-bird-"), "{locale}: {out}");
            assert!(out.contains(&spaced(expected)), "{locale}: {out}");
        }
        let cx = &crate::l10n::test_cx("en");
        let out = card(cx, booking("Confirmed", None)).await;
        assert!(!out.contains("booking-early-bird-"), "{out}");
    }

    #[tokio::test]
    async fn maps_off_means_no_block() {
        let cx = &crate::l10n::test_cx("en");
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
        let cx = &crate::l10n::test_cx("en");
        let html = view! { booking_card(card: card_data) }
            .first()
            .await
            .map_err(|e| format!("render failed: {e}"))?
            .render(cx);

        assert!(html.contains("Add-on Services"), "{html}");
        assert!(html.contains("Private Chef"), "{html}");
        assert!(html.contains("Qty 1"), "{html}");
        assert!(html.contains("Aug 2, 2030"), "{html}");
        assert!(html.contains("Allergic to &lt;nuts&gt;"), "{html}");
        assert!(!html.contains("Allergic to <nuts>"), "{html}");
        assert!(html.contains("US$200.00"), "{html}");
        assert!(html.contains("US$30.00"), "{html}");
        Ok(())
    }

    fn quote_fixture() -> RefundQuote {
        RefundQuote {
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
        }
    }

    #[tokio::test]
    async fn cancellation_quote_details_renders_addon_refund_lines_and_total()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let quote = quote_fixture();
        let cx = &crate::l10n::test_cx("en");
        let html = view! { quote_details(quote: quote, currency: "USD".to_string()) }
            .first()
            .await
            .map_err(|e| format!("render failed: {e}"))?
            .render(cx);

        assert!(html.contains(r#"id="cancel-addons-refund""#), "{html}");
        assert!(html.contains(r#"id="cancel-addon-refund-lines""#), "{html}");
        assert!(html.contains("Private Chef"), "{html}");
        assert!(html.contains("US$100.00 (+ US$15.00 tax)"), "{html}");
        let cx = &crate::l10n::test_cx("es");
        let quote = RefundQuote {
            addon_refunds: Vec::new(),
            ..quote_fixture()
        };
        let html = view! { quote_details(quote: quote, currency: "USD".to_string()) }
            .first()
            .await
            .map_err(|e| format!("render failed: {e}"))?
            .render(cx);
        for expected in [
            "Total del reembolso",
            "517,50\u{a0}US$",
            "50 % del alojamiento",
        ] {
            assert!(html.contains(expected), "{expected}: {html}");
        }
        Ok(())
    }

    /// Cancelling under `/es` posts to the prefixed route and lands back on
    /// the Spanish bookings list.
    #[tokio::test]
    async fn cancelling_stays_in_the_guests_language()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        use crate::l10n_tests::{
            SESSION_TOKEN, location, no_redirects, post_form, serve_with, sign_in,
        };
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (base, api) = serve_with(|router| {
            router
                .page(super::bookings_page)
                .page(super::cancel_dialog)
                .page(super::cancel_booking)
        })
        .await?;
        let user_id = sign_in(&api, Some("es")).await;
        let mut stay = super::test_booking("confirmed");
        stay.guest_id = user_id;
        let id = stay.id;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/bookings/{id}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(&stay))
            .mount(&api)
            .await;
        stay.status = "cancelled".to_string();
        Mock::given(method("PATCH"))
            .and(path(format!("/api/v1/bookings/{id}")))
            .and(body_partial_json(
                serde_json::json!({ "status": "cancelled" }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(&stay))
            .expect(1)
            .mount(&api)
            .await;
        let res = post_form(
            &no_redirects()?,
            format!("{base}/es/bookings/{id}/cancel"),
            &[],
        )
        .header("cookie", format!("__Host-op_guest_session={SESSION_TOKEN}"))
        .send()
        .await?;
        assert_eq!(res.status(), reqwest::StatusCode::SEE_OTHER);
        assert_eq!(location(&res).as_deref(), Some("/es/bookings"));

        let dialog = no_redirects()?
            .get(format!("{base}/es/bookings/{id}/cancel"))
            .header("cookie", format!("__Host-op_guest_session={SESSION_TOKEN}"))
            .send()
            .await?
            .text()
            .await?;
        assert!(
            dialog.contains(&format!(r#"action="/es/bookings/{id}/cancel""#)),
            "{dialog}"
        );
        assert!(dialog.contains("¿Cancelar la reserva?"), "{dialog}");
        Ok(())
    }
}
