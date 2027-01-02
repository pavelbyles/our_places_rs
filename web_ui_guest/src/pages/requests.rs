//! My requests (#105): the guest's requests to book and enquiries, a
//! request's detail with its price, quote and thread, and the guest's
//! actions on it (proceed to checkout, accept a quote, withdraw).

use chrono::{DateTime, Utc};
use common::addon::AddonLineCalculation;
use common::app_client::booking_requests::{
    api_error_code, checkout_booking_request, get_booking_request, my_booking_requests,
    withdraw_booking_request,
};
use common::booking_request::{
    BookingRequestList, BookingRequestResponse, DeclineReason, EnquiryResponse, EnquiryStatus,
    PriceBreakdown, RequestStatus, RequestedAddonSnapshot,
};
use rust_decimal::Decimal;
use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{not_found, see_other},
        page, parse_query_params, path_param,
    },
    view::{View, component, view},
};
use uuid::Uuid;
use web_client::{get_api_client, session::GuestSession};
use web_ui_common::components::domain::price_breakdown::PriceBreakdown as BreakdownView;
use web_ui_common::l10n::plain;

use super::enquiries::{ReplyForm, conversation_panel, load_thread, post_reply, reply_result};
use crate::addons::pricing_unit_label;
use crate::l10n::{error_text, money, path, t};
use crate::pages::bookings::{stay_line, utc_time};
use crate::quote::{GuestStayQuote, guest_price_breakdown};
use crate::support::{guest, service_token};

path_param!(id);

/// What the guest may do with a request in `status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestAction {
    /// Turn an accepted request into a hold and pay.
    ProceedToCheckout,
    /// Accept the host's quote and pay.
    AcceptQuote,
    /// Withdraw the request or offer.
    Withdraw,
    /// Open the booking it became.
    ViewBookings,
}

/// The guest's actions for a request in `status`, main action first.
pub fn guest_actions(status: RequestStatus) -> Vec<GuestAction> {
    use GuestAction::*;
    match status {
        RequestStatus::Open => vec![Withdraw],
        RequestStatus::Accepted => vec![ProceedToCheckout, Withdraw],
        RequestStatus::Quoted => vec![AcceptQuote, Withdraw],
        RequestStatus::Converted => vec![ViewBookings],
        RequestStatus::Declined
        | RequestStatus::Expired
        | RequestStatus::Withdrawn
        | RequestStatus::Cancelled => Vec::new(),
    }
}

/// "in 3h 20m", "in 45m", or "now" for a time that has passed, in the
/// request's language.
pub fn time_left(cx: &Cx, until: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let minutes = (until - now).num_minutes();
    let text = match minutes {
        m if m <= 0 => t!(req_time_now),
        m if m < 60 => t!(req_time_minutes, minutes: m),
        m if m < 48 * 60 => t!(req_time_hours, hours: m / 60, minutes: m % 60),
        m => t!(req_time_days, days: m / (24 * 60)),
    };
    plain(cx, text)
}

/// The message for a `?notice=CODE` left by a refused action.
pub fn notice_message(cx: &Cx, code: &str) -> String {
    match code {
        "withdrawn" => plain(cx, t!(req_notice_withdrawn)),
        code => error_text(cx, Some(code), &plain(cx, t!(error_generic))),
    }
}

/// A request's status as the guest reads it.
fn status_label(cx: &Cx, status: RequestStatus) -> String {
    let text = match status {
        RequestStatus::Open => t!(req_status_open),
        RequestStatus::Accepted => t!(req_status_accepted),
        RequestStatus::Quoted => t!(req_status_quoted),
        RequestStatus::Declined => t!(req_status_declined),
        RequestStatus::Expired => t!(req_status_expired),
        RequestStatus::Withdrawn => t!(req_status_withdrawn),
        RequestStatus::Cancelled => t!(req_status_cancelled),
        RequestStatus::Converted => t!(req_status_converted),
    };
    plain(cx, text)
}

/// Why the host declined, as the guest reads it.
fn decline_label(cx: &Cx, reason: DeclineReason) -> String {
    let text = match reason {
        DeclineReason::DatesUnavailable => t!(req_decline_dates),
        DeclineReason::GroupSize => t!(req_decline_group),
        DeclineReason::StayLength => t!(req_decline_length),
        DeclineReason::EventNotPermitted => t!(req_decline_event),
        DeclineReason::Other => t!(req_decline_other),
    };
    plain(cx, text)
}

/// The breakdown component's view of an API price.
pub fn breakdown_view(price: &PriceBreakdown) -> BreakdownView {
    BreakdownView::from(price)
}

/// The price the guest would pay now: the live quote's, else as requested.
fn current_price(r: &BookingRequestResponse) -> &PriceBreakdown {
    r.quote.as_ref().map_or(&r.requested_price, |q| &q.price)
}

#[derive(Clone)]
struct RequestedAddonDisplay {
    id: String,
    name: String,
    meta: String,
    status_label: String,
    price_label: String,
    service_date: Option<String>,
    guest_note: Option<String>,
}

fn build_requested_addon_displays(
    cx: &Cx,
    requested_addons: &[RequestedAddonSnapshot],
    priced_addons: &[AddonLineCalculation],
    currency: &str,
    has_host_quote: bool,
) -> Vec<RequestedAddonDisplay> {
    requested_addons
        .iter()
        .map(|req| {
            let priced = priced_addons
                .iter()
                .find(|line| line.listing_addon_id == req.listing_addon_id);
            let (status_label, price_label) = if req.declined {
                (t!(req_addon_declined), plain(cx, t!(req_addon_omitted)))
            } else if let Some(line) = priced {
                let status = if has_host_quote && req.pricing_unit.is_quote_on_request() {
                    t!(req_addon_quoted)
                } else {
                    t!(req_addon_included)
                };
                let amount = money(cx, currency, line.line_subtotal);
                let amount = if line.line_tax > Decimal::ZERO {
                    plain(
                        cx,
                        t!(
                            booking_amount_plus_gct,
                            amount: amount,
                            tax: money(cx, currency, line.line_tax)
                        ),
                    )
                } else {
                    amount
                };
                (status, amount)
            } else if req.pricing_unit.is_quote_on_request() {
                (
                    t!(req_addon_requested),
                    plain(cx, t!(checkout_quote_on_request)),
                )
            } else {
                (t!(req_addon_requested), plain(cx, t!(req_addon_pending)))
            };
            let status_label = plain(cx, status_label);
            RequestedAddonDisplay {
                id: req.listing_addon_id.to_string(),
                name: req.name.clone(),
                meta: plain(
                    cx,
                    t!(
                        booking_addon_meta,
                        quantity: req.quantity.to_string(),
                        unit: pricing_unit_label(cx, req.pricing_unit)
                    ),
                ),
                status_label,
                price_label,
                service_date: req.service_date.map(|d| {
                    web_ui_common::l10n::fmt::date(
                        crate::l10n::active(cx),
                        d,
                        topcoat::l10n::DateTimeStyle::Medium,
                    )
                }),
                guest_note: req
                    .guest_note
                    .as_deref()
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .map(str::to_string),
            }
        })
        .collect()
}

/// Renders the requested add-on services section on a guest Request-to-Book detail page.
#[component]
pub async fn requested_addons_section(
    cx: &Cx,
    /// Requested add-ons attached to the booking request.
    requested_addons: Vec<RequestedAddonSnapshot>,
    /// Priced add-on lines from the active price breakdown or host quote.
    priced_addons: Vec<AddonLineCalculation>,
    /// Payment currency code.
    currency: String,
    /// Whether the host has sent a custom quote.
    has_host_quote: bool,
) -> Result<impl View> {
    let rows = build_requested_addon_displays(
        cx,
        &requested_addons,
        &priced_addons,
        &currency,
        has_host_quote,
    );
    Ok(view! {
        if !rows.is_empty() {
            <section
                id="request-addons"
                aria-labelledby="request-addons-heading"
                class="space-y-3 rounded-[var(--radius-surface,16px)] border border-border bg-card p-6"
            >
                <h2 id="request-addons-heading" class="font-serif text-xl">
                    (t!(req_addons_heading))
                </h2>
                <ul class="divide-y divide-border text-sm">
                    for row in rows {
                        <li
                            id=(format!("request-addon-{}", row.id))
                            class="space-y-1 py-3 first:pt-0 last:pb-0"
                        >
                            <div
                                class="flex flex-wrap items-baseline justify-between gap-2"
                            >
                                <div>
                                    <span class="font-medium">(row.name)</span>
                                    <span class="ml-2 text-xs text-muted-foreground">
                                        (row.meta)
                                    </span>
                                </div>
                                <div class="flex items-center gap-2">
                                    <span
                                        data-request-addon-status=""
                                        class="inline-flex rounded-full border border-border px-2.5 py-0.5 text-xs font-medium"
                                    >
                                        (row.status_label)
                                    </span>
                                    <span class="font-medium tabular-nums">
                                        (row.price_label)
                                    </span>
                                </div>
                            </div>
                            if let Some(date) = row.service_date {
                                <p class="text-xs text-muted-foreground">
                                    (plain(cx, t!(booking_service_date, date: date)))
                                </p>
                            }
                            if let Some(note) = row.guest_note {
                                <p class="text-xs text-muted-foreground">
                                    (plain(cx, t!(booking_note, note: note)))
                                </p>
                            }
                        </li>
                    }
                </ul>
            </section>
        }
    })
}

#[component]
async fn request_card(
    cx: &Cx,
    request: BookingRequestResponse,
    listing_name: String,
) -> Result<impl View> {
    let price = current_price(&request);
    let total = money(cx, &price.currency, price.total);
    let expires = request.status.is_live().then(|| {
        plain(
            cx,
            t!(req_expires, when: time_left(cx, request.expires_at, Utc::now())),
        )
    });
    let line = format!(
        "{} · {total}",
        stay_line(cx, request.check_in, request.check_out, request.guests)
    );
    let request_id = request.id;
    let href = path(cx, &format!("/requests/{request_id}"));
    let status = status_label(cx, request.status);
    Ok(view! {
        <article
            id=(format!("request-{}", request.id))
            class="space-y-2 rounded-[var(--radius-surface,16px)] border border-border bg-card p-5"
        >
            <div class="flex items-center justify-between gap-3">
                <h2 class="font-serif text-xl">(listing_name)</h2>
                <span
                    data-request-status=(request.status.as_str())
                    class="inline-flex rounded-full border border-border px-3 py-1 text-xs font-medium"
                >
                    (status)
                </span>
            </div>
            <p class="text-sm text-muted-foreground">(line)</p>
            if let Some(expires) = expires {
                <p class="text-sm">(expires)</p>
            }
            <a href=(href) class="text-sm font-medium">(t!(req_view))</a>
        </article>
    })
}

#[component]
async fn enquiry_card(
    cx: &Cx,
    enquiry: EnquiryResponse,
    listing_name: String,
) -> Result<impl View> {
    let open = enquiry.status == EnquiryStatus::Open;
    let heading = plain(cx, t!(req_question_card, listing: listing_name.as_str()));
    let stay = stay_line(cx, enquiry.check_in, enquiry.check_out, enquiry.guests);
    let enquiry_id = enquiry.id;
    let href = path(cx, &format!("/requests/enquiries/{enquiry_id}"));
    Ok(view! {
        <article
            id=(format!("enquiry-{}", enquiry.id))
            class="space-y-2 rounded-[var(--radius-surface,16px)] border border-border bg-card p-5"
        >
            <div class="flex items-center justify-between gap-3">
                <h2 class="font-serif text-xl">
                    (heading)
                </h2>
                <span
                    class="inline-flex rounded-full border border-border px-3 py-1 text-xs font-medium"
                >
                    (if open { t!(enq_status_open) } else { t!(enq_status_closed) })
                </span>
            </div>
            <p class="text-sm text-muted-foreground">
                (stay)
            </p>
            <a
                href=(href)
                class="text-sm font-medium"
            >
                (t!(req_view_conversation))
            </a>
        </article>
    })
}

/// Listing names for the cards, looked up once per listing.
async fn listing_names(
    cx: &Cx,
    list: &BookingRequestList,
) -> std::collections::HashMap<Uuid, String> {
    let mut ids: Vec<Uuid> = list
        .requests
        .iter()
        .map(|r| r.listing_id)
        .chain(list.enquiries.iter().map(|e| e.listing_id))
        .collect();
    ids.sort_unstable();
    ids.dedup();
    let mut names = std::collections::HashMap::new();
    for id in ids {
        if let Ok(details) = get_api_client(cx)
            .get_listing_by_id(&id.to_string(), None)
            .await
        {
            names.insert(id, details.listing.name);
        }
    }
    names
}

#[component]
async fn requests_list(
    cx: &Cx,
    list: BookingRequestList,
    names: std::collections::HashMap<Uuid, String>,
) -> Result<impl View> {
    let fallback = plain(cx, t!(req_a_property));
    let name_of = |id: &Uuid| names.get(id).cloned().unwrap_or_else(|| fallback.clone());
    let empty = list.requests.is_empty() && list.enquiries.is_empty();
    let requests: Vec<(BookingRequestResponse, String)> = list
        .requests
        .into_iter()
        .map(|r| {
            let name = name_of(&r.listing_id);
            (r, name)
        })
        .collect();
    let enquiries: Vec<(EnquiryResponse, String)> = list
        .enquiries
        .into_iter()
        .map(|e| {
            let name = name_of(&e.listing_id);
            (e, name)
        })
        .collect();
    Ok(view! {
        <div
            id="requests-list"
            hx-get=(path(cx, "/requests/list"))
            hx-trigger="every 60s"
            hx-swap="outerHTML"
            class="space-y-4"
        >
            if empty {
                <p class="text-sm text-muted-foreground">
                    (t!(req_none))
                </p>
            }
            for (request, listing_name) in requests {
                request_card(listing_name: listing_name, request: request)
            }
            for (enquiry, listing_name) in enquiries {
                enquiry_card(listing_name: listing_name, enquiry: enquiry)
            }
        </div>
    })
}

async fn load_list(
    cx: &Cx,
    guest: &GuestSession,
) -> Result<(BookingRequestList, std::collections::HashMap<Uuid, String>)> {
    let token = service_token(cx, guest)?;
    let list = my_booking_requests(&token)
        .await
        .map_err(web_client::app_error)?;
    let names = listing_names(cx, &list).await;
    Ok((list, names))
}

/// The guest's requests and enquiries.
#[page("/{locale}/requests")]
pub async fn requests_page(cx: &Cx) -> Result<impl View> {
    let guest = guest(cx).await?;
    let (list, names) = load_list(cx, &guest).await?;
    Ok(view! {
        <div class="mx-auto max-w-3xl space-y-6">
            <h1 class="font-serif text-[clamp(32px,4vw,48px)]">(t!(req_heading))</h1>
            requests_list(list: list, names: names)
        </div>
    })
}

/// The list fragment, refreshed every minute so countdowns stay current.
#[page("/{locale}/requests/list")]
pub async fn requests_list_fragment(cx: &Cx) -> Result<impl View> {
    let guest = guest(cx).await?;
    let (list, names) = load_list(cx, &guest).await?;
    Ok(view! { requests_list(list: list, names: names) })
}

async fn own_request(cx: &Cx, guest: &GuestSession) -> Result<(BookingRequestResponse, String)> {
    let id: Uuid = id(cx).parse().map_err(|_| not_found())?;
    let token = service_token(cx, guest)?;
    let request = get_booking_request(id, &token)
        .await
        .map_err(|_| not_found())?;
    if request.guest_id != guest.user_id {
        return Err(not_found().into());
    }
    Ok((request, token))
}

#[derive(Deserialize, Default)]
struct NoticeQuery {
    notice: Option<String>,
}

/// A request: status, price or quote, the host's decline, actions and thread.
#[page("/{locale}/requests/{id}")]
pub async fn request_page(cx: &Cx) -> Result<impl View> {
    let guest = guest(cx).await?;
    let (request, token) = own_request(cx, &guest).await?;
    let listing_name = get_api_client(cx)
        .get_listing_by_id(&request.listing_id.to_string(), None)
        .await
        .map(|d| d.listing.name)
        .unwrap_or_else(|_| plain(cx, t!(req_a_property)));
    let messages = load_thread(request.conversation_id, &token).await;
    let notice = parse_query_params::<NoticeQuery>(cx)
        .ok()
        .and_then(|q| q.notice)
        .map(|code| notice_message(cx, &code));
    let actions = guest_actions(request.status);
    let active_price = current_price(&request).clone();
    let guest_quote = GuestStayQuote::from(&active_price);
    let requested_addons = request.requested_addons.clone();
    let has_host_quote = request.quote.is_some();
    let promo_dropped = request.promo_applied && request.quote.is_some();
    let id = request.id;
    let reply_action = path(cx, &format!("/requests/{id}/messages"));
    let checkout_action = path(cx, &format!("/requests/{id}/checkout"));
    let withdraw_url = path(cx, &format!("/requests/{id}/withdraw"));
    let stay = stay_line(cx, request.check_in, request.check_out, request.guests);
    let status = status_label(cx, request.status);
    let decline = request
        .decline_reason
        .map(|reason| plain(cx, t!(req_host_declined, reason: decline_label(cx, reason))));
    let quote_id = request
        .quote
        .as_ref()
        .map(|q| q.id.to_string())
        .unwrap_or_default();
    let expires = request.status.is_live().then(|| {
        let at = utc_time(cx, request.expires_at);
        let left = time_left(cx, request.expires_at, Utc::now());
        match request.status {
            RequestStatus::Open => plain(cx, t!(req_expiry_open, at: at, left: left)),
            _ => plain(cx, t!(req_expiry_offer, at: at, left: left)),
        }
    });
    Ok(view! {
        <div class="mx-auto max-w-3xl space-y-6">
            <div class="space-y-1">
                <a href=(path(cx, "/requests")) class="text-sm">(t!(enq_back_requests))</a>
                <h1 class="font-serif text-[clamp(28px,4vw,40px)]">(listing_name)</h1>
                <p class="text-sm text-muted-foreground">(stay)</p>
                <span
                    id="request-status"
                    data-request-status=(request.status.as_str())
                    class="inline-flex rounded-full border border-border px-3 py-1 text-xs font-medium"
                >
                    (status)
                </span>
            </div>
            if let Some(notice) = notice {
                <div
                    id="request-notice"
                    role="alert"
                    class="rounded-lg border border-border p-4 text-sm"
                >
                    (notice)
                </div>
            }
            if let Some(expiry) = expires {
                <p id="request-expiry" class="text-sm">(expiry)</p>
            }
            if let Some(reason) = decline {
                <div
                    id="request-decline"
                    class="space-y-1 rounded-lg border border-border p-4 text-sm"
                >
                    <p class="font-medium">
                        (reason)
                    </p>
                    if let Some(note) = request.decline_note.clone() {
                        <p>(note)</p>
                    }
                </div>
            }
            if let Some(quote) = request.quote.clone() {
                <section
                    id="request-quote"
                    class="space-y-2 rounded-lg border border-border p-4"
                >
                    <h2 class="font-serif text-xl">(t!(req_quote_heading))</h2>
                    if !quote.terms.is_empty() {
                        <p id="request-quote-terms" class="whitespace-pre-line text-sm">
                            (quote.terms.clone())
                        </p>
                    }
                    if promo_dropped {
                        <p
                            id="request-promo-dropped"
                            class="text-sm text-muted-foreground"
                        >
                            (t!(req_promo_dropped))
                        </p>
                    }
                </section>
            }
            requested_addons_section(
                requested_addons: requested_addons,
                priced_addons: active_price.addons,
                currency: active_price.currency,
                has_host_quote: has_host_quote
            )
            guest_price_breakdown(quote: guest_quote)
            <div class="flex flex-wrap gap-3">
                for action in actions {
                    match action {
                        GuestAction::ProceedToCheckout => {
                            <form
                                method="post"
                                action=(checkout_action.clone())
                            >
                                <button
                                    id="request-checkout"
                                    type="submit"
                                    class="h-11 rounded-[var(--radius-control,10px)] bg-primary px-6 text-[15px] font-medium text-primary-foreground"
                                >
                                    (t!(req_proceed))
                                </button>
                            </form>
                        }
                        GuestAction::AcceptQuote => {
                            <form
                                method="post"
                                action=(checkout_action.clone())
                            >
                                <input
                                    type="hidden"
                                    name="quote_id"
                                    value=(quote_id.clone())
                                />
                                <button
                                    id="request-accept-quote"
                                    type="submit"
                                    class="h-11 rounded-[var(--radius-control,10px)] bg-primary px-6 text-[15px] font-medium text-primary-foreground"
                                >
                                    (t!(req_accept_quote))
                                </button>
                            </form>
                        }
                        GuestAction::Withdraw => {
                            <button
                                id="request-withdraw"
                                type="button"
                                hx-get=(withdraw_url.clone())
                                hx-target="#withdraw-dialog-slot"
                                hx-swap="innerHTML"
                                class="h-11 rounded-[var(--radius-control,10px)] border border-destructive px-6 text-[15px] font-medium text-destructive"
                            >
                                (t!(booking_change_withdraw))
                            </button>
                        }
                        GuestAction::ViewBookings => {
                            <a
                                id="request-view-booking"
                                href=(path(cx, "/bookings"))
                                class="inline-flex h-11 items-center rounded-[var(--radius-control,10px)] bg-primary px-6 text-[15px] font-medium text-primary-foreground no-underline"
                            >
                                (t!(req_view_booking))
                            </a>
                        }
                    }
                }
            </div>
            <div id="withdraw-dialog-slot"></div>
            conversation_panel(messages: messages, action: reply_action)
        </div>
    })
}

/// The withdraw confirmation, opened by `ui.js` (`data-auto-open`).
#[page("/{locale}/requests/{id}/withdraw")]
pub async fn withdraw_dialog(cx: &Cx) -> Result<impl View> {
    let guest = guest(cx).await?;
    let (request, _) = own_request(cx, &guest).await?;
    let request_id = request.id;
    let action = path(cx, &format!("/requests/{request_id}/withdraw"));
    Ok(view! {
        <dialog
            id="withdraw-request-modal"
            data-auto-open=""
            aria-labelledby="withdraw-title"
            class="m-auto w-[min(480px,92vw)] rounded-[var(--radius-surface,16px)] bg-card p-6 text-card-foreground backdrop:bg-black/50"
        >
            <div class="space-y-4">
                <h2 id="withdraw-title" class="font-serif text-2xl">
                    (t!(req_withdraw_title))
                </h2>
                <p class="text-sm">
                    (t!(req_withdraw_body))
                </p>
                <form method="post" action=(action) class="flex justify-end gap-2">
                    <button
                        type="button"
                        data-dialog-close=""
                        class="h-10 rounded-full border border-border px-4 text-sm"
                    >
                        (t!(req_withdraw_keep))
                    </button>
                    <button
                        id="request-withdraw-confirm"
                        type="submit"
                        class="h-10 rounded-full bg-destructive px-4 text-sm font-medium text-destructive-foreground"
                    >
                        (t!(req_withdraw_confirm))
                    </button>
                </form>
            </div>
        </dialog>
    })
}

/// Withdraws the request, then shows it again with a notice.
#[page(POST "/{locale}/requests/{id}/withdraw")]
pub async fn withdraw_submit(cx: &Cx) -> Result<()> {
    let guest = guest(cx).await?;
    let (request, token) = own_request(cx, &guest).await?;
    let notice = match withdraw_booking_request(request.id, &token).await {
        Ok(_) => "withdrawn".to_string(),
        Err(e) => api_error_code(&e).unwrap_or("error").to_string(),
    };
    let request_id = request.id;
    Err(see_other(path(cx, &format!("/requests/{request_id}?notice={notice}"))).into())
}

/// The accept-quote form.
#[derive(Deserialize, Default)]
pub struct CheckoutForm {
    /// The quote the guest saw; empty for an accepted request.
    #[serde(default)]
    pub quote_id: String,
}

/// Turns the offer into a hold and continues to payment, or explains why not.
#[page(POST "/{locale}/requests/{id}/checkout")]
pub async fn checkout_submit(
    cx: &Cx,
    /// The accept form.
    Form(form): Form<CheckoutForm>,
) -> Result<()> {
    let guest = guest(cx).await?;
    let (request, token) = own_request(cx, &guest).await?;
    let quote_id = form.quote_id.parse::<Uuid>().ok();
    match checkout_booking_request(request.id, quote_id, &token).await {
        Ok(booking) => {
            tracing::info!(request_id = %request.id, booking_id = %booking.id, "offer taken up");
            Err(see_other(path(cx, "/bookings?new_booking=true")).into())
        }
        Err(e) => {
            let code = api_error_code(&e).unwrap_or("error");
            tracing::info!(request_id = %request.id, code, "checkout refused: {e}");
            let request_id = request.id;
            Err(see_other(path(cx, &format!("/requests/{request_id}?notice={code}"))).into())
        }
    }
}

/// Posts a reply to the request's thread.
#[page(POST "/{locale}/requests/{id}/messages")]
pub async fn request_reply(
    cx: &Cx,
    /// The reply form.
    Form(form): Form<ReplyForm>,
) -> Result<impl View> {
    let guest = guest(cx).await?;
    let (request, token) = own_request(cx, &guest).await?;
    let request_id = request.id;
    let back = path(cx, &format!("/requests/{request_id}"));
    let sent = post_reply(
        cx,
        request.conversation_id,
        &token,
        &form.message_text,
        back,
    )
    .await?;
    Ok(view! { reply_result(sent: sent) })
}

#[cfg(test)]
mod request_pages {
    use super::*;
    use chrono::Duration;
    use common::booking_request::RequestRefusal;
    use rust_decimal::Decimal;

    #[test]
    fn request_pages_actions_follow_the_status() {
        use GuestAction::*;
        assert_eq!(guest_actions(RequestStatus::Open), [Withdraw]);
        assert_eq!(
            guest_actions(RequestStatus::Accepted),
            [ProceedToCheckout, Withdraw]
        );
        assert_eq!(
            guest_actions(RequestStatus::Quoted),
            [AcceptQuote, Withdraw]
        );
        assert_eq!(guest_actions(RequestStatus::Converted), [ViewBookings]);
        for status in [
            RequestStatus::Declined,
            RequestStatus::Expired,
            RequestStatus::Withdrawn,
            RequestStatus::Cancelled,
        ] {
            assert!(guest_actions(status).is_empty(), "{status:?}");
        }
    }

    #[test]
    fn request_pages_time_left_reads_naturally() {
        let now = Utc::now();
        let cx = &crate::l10n::test_cx("en");
        assert_eq!(time_left(cx, now - Duration::minutes(1), now), "now");
        assert_eq!(time_left(cx, now + Duration::minutes(45), now), "in 45m");
        assert_eq!(
            time_left(cx, now + Duration::minutes(200), now),
            "in 3h 20m"
        );
        assert_eq!(time_left(cx, now + Duration::days(5), now), "in 5 days");
        let fr = &crate::l10n::test_cx("fr");
        assert_eq!(
            time_left(fr, now + Duration::minutes(200), now),
            "dans 3 h 20 min"
        );
        assert_eq!(time_left(fr, now + Duration::days(5), now), "dans 5 jours");
    }

    #[test]
    fn request_pages_stale_and_expired_quotes_get_a_prompt_not_an_error_page() {
        let cx = &crate::l10n::test_cx("en");
        assert_eq!(
            notice_message(cx, "QUOTE_SUPERSEDED"),
            RequestRefusal::QuoteSuperseded.message()
        );
        assert_eq!(
            notice_message(cx, "QUOTE_EXPIRED"),
            RequestRefusal::QuoteExpired.message()
        );
        assert!(notice_message(cx, "withdrawn").contains("released"));
        assert!(notice_message(cx, "whatever").contains("try again"));
        let es = &crate::l10n::test_cx("es");
        assert!(notice_message(es, "withdrawn").contains("fechas"));
        assert!(!notice_message(es, "whatever").contains("try again"));
    }

    #[test]
    fn request_pages_a_zero_amount_is_left_off_the_breakdown() {
        let price = PriceBreakdown {
            early_bird_percent: None,
            early_bird_discount: rust_decimal::Decimal::ZERO,
            currency: "USD".into(),
            nights: 3,
            nightly_rate: Decimal::new(20000, 2),
            subtotal: Decimal::new(60000, 2),
            stay_discount: Decimal::ZERO,
            promo_discount: Decimal::ZERO,
            cleaning_fee: Decimal::ZERO,
            addons_subtotal: Decimal::ZERO,
            addons: Vec::new(),
            tax: Decimal::new(9000, 2),
            platform_fee: Decimal::new(3000, 2),
            damage_deposit: Decimal::ZERO,
            total: Decimal::new(72000, 2),
        };
        let view = breakdown_view(&price);
        assert_eq!(view.cleaning_fee, None);
        assert_eq!(view.discount_amount, None);
        assert_eq!(view.platform_fee, Some(Decimal::new(3000, 2)));
        assert_eq!(view.total_amount, Decimal::new(72000, 2));
    }

    #[tokio::test]
    async fn requested_addons_section_renders_requested_quoted_and_declined_statuses()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        use chrono::NaiveDate;
        use common::addon::AddonPricingUnit;
        use rust_decimal_macros::dec;
        use topcoat::view::ViewExt;

        let id_quoted = Uuid::now_v7();
        let id_declined = Uuid::now_v7();
        let id_open = Uuid::now_v7();

        let requested = vec![
            RequestedAddonSnapshot {
                listing_addon_id: id_quoted,
                catalogue_id: None,
                name: "Private Chef".to_string(),
                pricing_unit: AddonPricingUnit::QuoteOnRequest,
                unit_price_listing: Some(dec!(350.00)),
                is_taxable: true,
                quantity: 1,
                service_date: NaiveDate::from_ymd_opt(2030, 8, 2),
                guest_note: Some("Vegan <menu>".to_string()),
                declined: false,
            },
            RequestedAddonSnapshot {
                listing_addon_id: id_declined,
                catalogue_id: None,
                name: "Boat Excursion".to_string(),
                pricing_unit: AddonPricingUnit::QuoteOnRequest,
                unit_price_listing: None,
                is_taxable: false,
                quantity: 2,
                service_date: None,
                guest_note: None,
                declined: true,
            },
            RequestedAddonSnapshot {
                listing_addon_id: id_open,
                catalogue_id: None,
                name: "Airport Transfer".to_string(),
                pricing_unit: AddonPricingUnit::QuoteOnRequest,
                unit_price_listing: None,
                is_taxable: false,
                quantity: 1,
                service_date: None,
                guest_note: None,
                declined: false,
            },
        ];
        let priced = vec![AddonLineCalculation {
            listing_addon_id: id_quoted,
            catalogue_id: None,
            name: "Private Chef".to_string(),
            pricing_unit: AddonPricingUnit::QuoteOnRequest,
            unit_price_listing: dec!(350.00),
            unit_price_payment: dec!(350.00),
            quantity: 1,
            nights: 3,
            guests: 2,
            service_date: NaiveDate::from_ymd_opt(2030, 8, 2),
            guest_note: Some("Vegan <menu>".to_string()),
            is_taxable: true,
            line_subtotal: dec!(350.00),
            line_tax: dec!(52.50),
        }];

        let cx = &crate::l10n::test_cx("en");
        let html = view! {
            requested_addons_section(
                requested_addons: requested,
                priced_addons: priced,
                currency: "USD".to_string(),
                has_host_quote: true
            )
        }
        .first()
        .await
        .map_err(|e| format!("render failed: {e}"))?
        .render(cx);

        assert!(html.contains("Requested Add-on Services"), "{html}");
        assert!(html.contains("Quoted"), "{html}");
        assert!(html.contains("US$350.00"), "{html}");
        assert!(html.contains("Declined / omitted"), "{html}");
        assert!(html.contains("Omitted by host"), "{html}");
        assert!(html.contains("Quote on request"), "{html}");
        assert!(html.contains("Vegan &lt;menu&gt;"), "{html}");
        assert!(!html.contains("Vegan <menu>"), "{html}");
        Ok(())
    }

    fn request_fixture() -> BookingRequestResponse {
        let price = PriceBreakdown {
            early_bird_percent: None,
            early_bird_discount: rust_decimal::Decimal::ZERO,
            currency: "USD".into(),
            nights: 4,
            nightly_rate: Decimal::new(20000, 2),
            subtotal: Decimal::new(80000, 2),
            stay_discount: Decimal::ZERO,
            promo_discount: Decimal::ZERO,
            cleaning_fee: Decimal::ZERO,
            addons_subtotal: Decimal::ZERO,
            addons: Vec::new(),
            tax: Decimal::ZERO,
            platform_fee: Decimal::ZERO,
            damage_deposit: Decimal::ZERO,
            total: Decimal::new(123450, 2),
        };
        BookingRequestResponse {
            id: Uuid::from_u128(1),
            conversation_id: Uuid::from_u128(2),
            listing_id: Uuid::from_u128(3),
            guest_id: Uuid::from_u128(4),
            enquiry_id: None,
            origin: common::booking_request::RequestOrigin::GuestRequest,
            status: RequestStatus::Open,
            check_in: chrono::NaiveDate::from_ymd_opt(2026, 12, 5).unwrap_or_default(),
            check_out: chrono::NaiveDate::from_ymd_opt(2026, 12, 9).unwrap_or_default(),
            guests: 2,
            requested_price: price,
            promo_applied: false,
            quote: None,
            expires_at: Utc::now() + chrono::Duration::minutes(200),
            first_response_at: None,
            decline_reason: None,
            decline_note: None,
            booking_id: None,
            requested_addons: Vec::new(),
            created_at: Utc::now(),
        }
    }

    /// The list under `/fr`: French stay line, money, status and countdown,
    /// with prefixed links and refresh URL.
    #[tokio::test]
    async fn the_requests_list_speaks_french() -> std::result::Result<(), Box<dyn std::error::Error>>
    {
        use topcoat::view::ViewExt;
        let cx = &crate::l10n::test_cx("fr");
        let list = BookingRequestList {
            requests: vec![request_fixture()],
            enquiries: Vec::new(),
        };
        let html = view! {
            requests_list(list: list, names: std::collections::HashMap::new())
        }
        .first()
        .await
        .map_err(|e| format!("render failed: {e}"))?
        .render(cx);
        for expected in [
            r#"hx-get="/fr/requests/list""#,
            &format!(r#"href="/fr/requests/{}""#, Uuid::from_u128(1)),
            "sam. 5 déc. 2026",
            "2 voyageurs",
            "1\u{202f}234,50\u{a0}$US",
            "En attente de l'hôte",
            "Expire dans 3 h",
            "Un logement",
        ] {
            assert!(html.contains(expected), "{expected}: {html}");
        }
        Ok(())
    }
}
