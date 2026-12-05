//! The host and admin side of enquiries and requests to book (#105): the
//! inbox with response times, a request's detail with accept, decline and
//! custom quotes, and an enquiry's detail.

use std::collections::HashMap;
use std::str::FromStr;

use common::addon::{AddonLineCalculation, validate_non_negative_price};
use common::app_client::booking_requests::{
    accept_booking_request, api_error_code, close_enquiry, decline_booking_request,
    get_booking_request, get_conversation_messages, get_enquiry, get_inbox, mark_conversation_read,
    post_conversation_message, quote_enquiry,
};
use common::booking_request::{
    AddonQuoteInput, BookingRequestResponse, DeclineReason, DeclineRequestBody, EnquiryStatus,
    HostEarningsEstimate, HostResponseMetrics, InboxItem, InboxQuery,
    PriceBreakdown as RequestPriceBreakdown, QuoteRequestBody, RequestRefusal, RequestStatus,
    RequestedAddonSnapshot, ThreadSubject, UnreadThread,
};
use common::message_template::TemplateContext;
use common::models::{BookingMessageResponse, MessageSenderRole};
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
use web_client::{client::UserCallError, get_api_client, session::AdminSession};
use web_ui_common::components::chat::{chat_bubble, chat_thread};
use web_ui_common::components::domain::price_breakdown::{
    PriceBreakdown, item_amount, money, price_breakdown,
};

use crate::pages::message_composer::{
    ComposerTemplate, composer_templates, guest_profile_name, load_composer_templates,
    message_composer, template_date, thread_guest_name,
};
use crate::support::{host_or_admin, service_token};

path_param!(id);

/// A whole number of seconds as "2d 3h", "4h 05m" or "12m".
pub fn format_duration(secs: i64) -> String {
    let minutes = secs.max(0) / 60;
    match minutes {
        m if m < 60 => format!("{m}m"),
        m if m < 24 * 60 => format!("{}h {:02}m", m / 60, m % 60),
        m => format!("{}d {}h", m / (24 * 60), (m % (24 * 60)) / 60),
    }
}

/// What the host or admin may do with a request in `status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostAction {
    /// Accept at the requested price.
    Accept,
    /// Send (or replace) a custom quote.
    Quote,
    /// Decline, or withdraw an offer already made.
    Decline,
}

/// The actions for a request in `status`, main action first.
pub fn host_actions(status: RequestStatus) -> Vec<HostAction> {
    use HostAction::*;
    match status {
        RequestStatus::Open => vec![Accept, Quote, Decline],
        RequestStatus::Quoted => vec![Quote, Decline],
        RequestStatus::Accepted => vec![Decline],
        _ => Vec::new(),
    }
}

/// Reads a stay price as typed: digits with at most 2 decimal places and no
/// thousands separators. The API checks it again.
pub fn parse_stay_price(text: &str) -> std::result::Result<Decimal, String> {
    let text = text.trim();
    let well_formed = !text.is_empty()
        && text.chars().all(|c| c.is_ascii_digit() || c == '.')
        && text.matches('.').count() <= 1
        && text.split('.').nth(1).is_none_or(|dp| dp.len() <= 2);
    well_formed
        .then(|| text.parse::<Decimal>().ok())
        .flatten()
        .filter(|price| *price > Decimal::ZERO)
        .ok_or_else(|| {
            "Enter the stay price as a number above zero, like 1500 or 1500.50.".to_string()
        })
}

/// The message for a `?notice=CODE` left by an action.
pub fn notice_message(code: &str) -> String {
    match code {
        "accepted" => "Accepted. The guest has been told and the dates are held for them.".into(),
        "declined" => "Declined. The guest has been told and the dates are free again.".into(),
        "quoted" => "Quote sent. The guest has been told.".into(),
        "closed" => "Enquiry closed.".into(),
        "LISTING_UNAVAILABLE" => {
            "This listing is inactive, so the request can't be accepted.".into()
        }
        "DATE_UNAVAILABLE" => "Those dates have been taken in the meantime.".into(),
        "FX_RATE_UNAVAILABLE" => {
            "There's no exchange rate for the guest's currency right now.".into()
        }
        "INVALID_ADDON_PRICE" => {
            "Enter each included add-on price as 0 or more with at most 2 decimal places.".into()
        }
        "ADDON_QUOTE_REQUIRED" => {
            "Quote or decline every quote-on-request add-on before sending.".into()
        }
        "ADDON_UNAVAILABLE" => "One of the requested add-ons is no longer available.".into(),
        "DUPLICATE_ADDON" => "Each add-on may only be quoted once.".into(),
        "ADDON_AMOUNT_OVERFLOW" => "Add-on amount exceeds supported monetary precision.".into(),
        code => RequestRefusal::from_code(code)
            .map(RequestRefusal::message)
            .unwrap_or_else(|| "Something went wrong. Please try again.".into()),
    }
}

fn user_call_notice_code(err: &UserCallError) -> String {
    match err {
        UserCallError::Api(r) => r.code.clone(),
        UserCallError::Unauthorized => RequestRefusal::NotParty.code().to_string(),
        _ => "error".to_string(),
    }
}

fn notice_code(code: Option<&str>) -> String {
    code.unwrap_or("error").to_string()
}

#[derive(Deserialize, Default)]
struct NoticeQuery {
    notice: Option<String>,
}

fn notice(cx: &Cx) -> Option<String> {
    parse_query_params::<NoticeQuery>(cx)
        .ok()
        .and_then(|q| q.notice)
        .map(|code| notice_message(&code))
}

// ---------------------------------------------------------------- inbox

#[component]
async fn metrics_card(cx: &Cx, metrics: Vec<HostResponseMetrics>) -> Result<impl View> {
    Ok(view! {
        <section
            id="inbox-metrics"
            aria-label="Response times"
            class="grid gap-3 sm:grid-cols-3"
        >
            for m in metrics {
                <div class="rounded-xl border border-border p-4 text-sm">
                    <p class="font-semibold">(m.host_name.clone())</p>
                    <p>
                        "Median first response: "
                        (m
                            .median_first_response_secs
                            .map(format_duration)
                            .unwrap_or_else(|| "–".to_string()))
                    </p>
                    <p class="text-muted-foreground">
                        (format!(
                            "{} received · {} of {} requests ({}%) expired unanswered",
                            m.received,
                            m.expired_unanswered,
                            m.requests,
                            m.expired_unanswered_pct,
                        ))
                    </p>
                </div>
            }
        </section>
    })
}

/// Where an unread thread opens: the booking's messages, or the request or
/// enquiry page (each shows the whole thread and marks it read).
pub fn thread_href(subject: &ThreadSubject) -> String {
    match subject {
        ThreadSubject::Booking {
            confirmation_code, ..
        } => format!("/admin/bookings/{confirmation_code}/messages"),
        ThreadSubject::Request { id } => format!("/admin/requests/{id}"),
        ThreadSubject::Enquiry { id } => format!("/admin/enquiries/{id}"),
    }
}

/// What a thread is about, as in "Booking HMEJYC3P9B · 3 Mar → 6 Mar 2027".
pub fn thread_context(thread: &UnreadThread) -> String {
    let what = match &thread.subject {
        Some(ThreadSubject::Booking {
            confirmation_code, ..
        }) => format!("Booking {confirmation_code}"),
        Some(ThreadSubject::Request { .. }) => "Request to book".to_string(),
        Some(ThreadSubject::Enquiry { .. }) => "Enquiry".to_string(),
        None => "Conversation".to_string(),
    };
    match thread.check_in.zip(thread.check_out) {
        Some((from, to)) => format!(
            "{what} · {} → {}",
            from.format("%-d %b"),
            to.format("%-d %b %Y")
        ),
        None => what,
    }
}

/// The first `max` characters of `text`, with "…" if it was longer.
pub fn preview(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        format!("{}…", head.trim_end())
    } else {
        head
    }
}

#[component]
async fn unread_thread_row(
    cx: &Cx,
    thread: UnreadThread,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<impl View> {
    let href = thread.subject.as_ref().map(thread_href);
    let context = thread_context(&thread);
    let heading = format!("{} · {}", thread.guest_name, thread.listing_name);
    let unread = if thread.unread == 1 {
        "1 unread".to_string()
    } else {
        format!("{} unread", thread.unread)
    };
    let ago = format!(
        "{} ago",
        format_duration((now - thread.latest_at).num_seconds())
    );
    let text = preview(&thread.latest_text, 140);
    Ok(view! {
        <li
            id=(format!("unread-{}", thread.conversation_id))
            class="flex flex-wrap items-start justify-between gap-x-4 gap-y-1 px-4 py-3"
        >
            <div class="min-w-0 flex-1 space-y-0.5">
                <p class="font-semibold">
                    if let Some(href) = href {
                        <a href=(href) class="hover:underline underline-offset-4">
                            (heading)
                        </a>
                    } else {
                        (heading)
                    }
                </p>
                <p class="text-sm">(context)</p>
                <p class="truncate text-sm text-muted-foreground">
                    (format!("“{text}”"))
                </p>
            </div>
            <div
                class="flex shrink-0 flex-col items-end gap-1 text-xs text-muted-foreground"
            >
                <span class="badge badge-primary">(unread)</span>
                <span>(ago)</span>
            </div>
        </li>
    })
}

#[component]
async fn inbox_row(cx: &Cx, item: InboxItem) -> Result<impl View> {
    let href = if item.kind == "request" {
        format!("/admin/requests/{}", item.id)
    } else {
        format!("/admin/enquiries/{}", item.id)
    };
    Ok(view! {
        <tr id=(format!("inbox-{}", item.id)) class="border-t border-border">
            <td class="px-3 py-2">
                <a href=(href)>
                    (if item.kind == "request" { "Request" } else { "Enquiry" })
                </a>
            </td>
            <td class="px-3 py-2">(item.listing_name.clone())</td>
            <td class="px-3 py-2">(item.guest_name.clone())</td>
            <td class="px-3 py-2">
                (format!(
                    "{} → {}",
                    item.check_in.format("%-d %b"),
                    item.check_out.format("%-d %b %Y"),
                ))
            </td>
            <td class="px-3 py-2">(item.guests.to_string())</td>
            <td class="px-3 py-2">(item.status.clone())</td>
            <td class="px-3 py-2">(format_duration(item.age_secs))</td>
            <td class="px-3 py-2">
                (item
                    .first_response_secs
                    .map(format_duration)
                    .unwrap_or_else(|| "awaiting".to_string()))
            </td>
            <td class="px-3 py-2">
                (item
                    .time_left_secs
                    .map(format_duration)
                    .unwrap_or_else(|| "–".to_string()))
                if item.near_expiry {
                    " "
                    <span data-near-expiry="" class="badge badge-warning">
                        "Expiring soon"
                    </span>
                }
            </td>
        </tr>
    })
}

/// Open enquiries and live requests on the user's listings (all, for admins).
#[page("/admin/inbox")]
pub async fn inbox_page(cx: &Cx) -> Result<impl View> {
    let user = host_or_admin(cx).await?;
    let token = service_token(cx, &user)?;
    let mut query = parse_query_params::<InboxQuery>(cx).unwrap_or_default();
    query.kind = query.kind.filter(|k| k == "enquiry" || k == "request");
    let page = query.page.unwrap_or(1).max(1);
    let inbox = get_inbox(&query, &token)
        .await
        .map_err(web_client::app_error)?;
    let kind = query.kind.clone().unwrap_or_default();
    let more = inbox.items.len() as u32 >= inbox.per_page;
    let now = chrono::Utc::now();
    Ok(view! {
        <div class="space-y-6">
            <h1 class="text-2xl font-semibold">"Inbox"</h1>
            metrics_card(metrics: inbox.host_metrics.clone())
            if !inbox.unread_threads.is_empty() {
                <section aria-labelledby="inbox-unread-heading" class="space-y-3">
                    <h2 id="inbox-unread-heading" class="text-lg font-semibold">
                        "Unread messages"
                    </h2>
                    <ul
                        id="inbox-unread"
                        class="divide-y divide-border rounded-xl border border-border"
                    >
                        for thread in inbox.unread_threads.clone() {
                            unread_thread_row(thread: thread, now: now)
                        }
                    </ul>
                </section>
            }
            <form
                method="get"
                action="/admin/inbox"
                class="flex flex-wrap items-end gap-3"
            >
                <label class="text-sm">
                    "Show"
                    <select
                        name="kind"
                        class="mt-1 block h-10 rounded-lg border border-border bg-card px-3 text-sm"
                    >
                        <option value="" selected=(kind.is_empty())>
                            "Everything"
                        </option>
                        <option value="request" selected=(kind == "request")>
                            "Requests"
                        </option>
                        <option value="enquiry" selected=(kind == "enquiry")>
                            "Enquiries"
                        </option>
                    </select>
                </label>
                <button
                    type="submit"
                    class="h-10 rounded-lg border border-border px-4 text-sm"
                >
                    "Filter"
                </button>
            </form>
            if inbox.items.is_empty() {
                <p id="inbox-empty" class="text-sm text-muted-foreground">
                    (if inbox.unread_threads.is_empty() {
                        "Nothing waiting for a response."
                    } else {
                        "No open enquiries or requests."
                    })
                </p>
            } else {
                <div class="overflow-x-auto rounded-xl border border-border">
                    <table id="inbox-table" class="w-full text-left text-sm">
                        <thead class="bg-muted/40 text-xs uppercase">
                            <tr>
                                <th class="px-3 py-2">"Type"</th>
                                <th class="px-3 py-2">"Listing"</th>
                                <th class="px-3 py-2">"Guest"</th>
                                <th class="px-3 py-2">"Dates"</th>
                                <th class="px-3 py-2">"Guests"</th>
                                <th class="px-3 py-2">"Status"</th>
                                <th class="px-3 py-2">"Age"</th>
                                <th class="px-3 py-2">"First response"</th>
                                <th class="px-3 py-2">"Time left"</th>
                            </tr>
                        </thead>
                        <tbody>
                            for item in inbox.items {
                                inbox_row(item: item)
                            }
                        </tbody>
                    </table>
                </div>
            }
            <nav aria-label="Pages" class="flex gap-3 text-sm">
                if page > 1 {
                    <a href=(format!("/admin/inbox?kind={kind}&page={}", page - 1))>
                        "← Newer"
                    </a>
                }
                if more {
                    <a href=(format!("/admin/inbox?kind={kind}&page={}", page + 1))>
                        "Older →"
                    </a>
                }
            </nav>
        </div>
    })
}

// --------------------------------------------------------------- thread

#[component]
async fn host_bubble(cx: &Cx, message: BookingMessageResponse) -> Result<impl View> {
    let mine = message.sender_role != MessageSenderRole::Guest;
    let sent_at = message.created_at.format("%b %d, %H:%M").to_string();
    Ok(view! {
        chat_bubble(
            sender: message.sender_name.clone(),
            sent_at: sent_at,
            text: message.message_text.clone(),
            mine: mine,
            attrs: topcoat::view::attributes! { id=(format!("msg-{}", message.id)) }
        )
    })
}

#[component]
async fn host_thread(
    cx: &Cx,
    messages: Vec<BookingMessageResponse>,
    action: String,
    templates: Vec<ComposerTemplate>,
) -> Result<impl View> {
    Ok(view! {
        <section aria-label="Messages" class="space-y-3">
            <h2 class="text-lg font-semibold">"Messages"</h2>
            chat_thread(
                attrs: topcoat::view::attributes! {
                    id="admin-messages-list"
                    class="rounded-xl border border-border p-4"
                },
                if messages.is_empty() {
                    <p class="text-sm text-muted-foreground">"No messages yet."</p>
                }
                for message in messages {
                    host_bubble(message: message)
                }
            )
            message_composer(action: action, templates: templates)
        </section>
    })
}

async fn load_thread(conversation_id: Uuid, token: &str) -> Vec<BookingMessageResponse> {
    match get_conversation_messages(conversation_id, token).await {
        Ok(thread) => {
            if thread.unread_count > 0
                && let Err(e) = mark_conversation_read(conversation_id, token).await
            {
                tracing::warn!(%conversation_id, "failed to mark messages read: {e}");
            }
            thread.messages
        }
        Err(e) => {
            tracing::warn!(%conversation_id, "thread unavailable: {e}");
            Vec::new()
        }
    }
}

/// Reply form fields.
#[derive(Deserialize)]
pub struct ReplyForm {
    /// The message text.
    pub message_text: String,
}

#[component]
async fn reply_result(
    cx: &Cx,
    sent: std::result::Result<BookingMessageResponse, String>,
) -> Result<impl View> {
    Ok(view! {
        match sent {
            Ok(message) => {
                host_bubble(message: message)
            }
            Err(error) => {
                <p role="alert" class="text-sm text-destructive">(error)</p>
            }
        }
    })
}

async fn send_reply(
    cx: &Cx,
    conversation_id: Uuid,
    token: &str,
    text: &str,
    back: String,
) -> Result<std::result::Result<BookingMessageResponse, String>> {
    let text = text.trim().to_string();
    let sent = if text.is_empty() {
        Err("Write a message first.".to_string())
    } else {
        post_conversation_message(conversation_id, &text, token)
            .await
            .map_err(|e| notice_message(&notice_code(api_error_code(&e))))
    };
    if !topcoat::htmx::hx_request(cx) {
        return Err(see_other(back).into());
    }
    Ok(sent)
}

// -------------------------------------------------------------- request

async fn managed_request(cx: &Cx, user: &AdminSession) -> Result<(BookingRequestResponse, String)> {
    let id: Uuid = id(cx).parse().map_err(|_| not_found())?;
    let token = service_token(cx, user)?;
    let request = get_booking_request(id, &token)
        .await
        .map_err(|_| not_found())?;
    if request.guest_id == user.user_id {
        return Err(not_found().into());
    }
    Ok((request, token))
}

/// Form field prefix for per-line add-on quote prices.
const ADDON_PRICE_PREFIX: &str = "addon_price:";
/// Form field prefix for per-line add-on decline toggles.
const ADDON_DECLINE_PREFIX: &str = "addon_decline:";

#[component]
async fn addon_breakdown_lines(
    cx: &Cx,
    currency: String,
    addons_subtotal: Decimal,
    addons: Vec<AddonLineCalculation>,
) -> Result<impl View> {
    Ok(view! {
        if !addons.is_empty() || addons_subtotal > Decimal::ZERO {
            <div class="space-y-1 border-t border-border pt-2 text-xs">
                <div class="flex justify-between font-medium">
                    <span>"Add-on services subtotal"</span>
                    <span class="tabular-nums">
                        (item_amount(&currency, addons_subtotal))
                    </span>
                </div>
                for line in addons {
                    <div class="flex justify-between gap-2 text-muted-foreground">
                        <span>
                            (format!(
                                "{} × {} ({})",
                                line.name,
                                line.quantity,
                                line.pricing_unit.label(),
                            ))
                        </span>
                        <span class="tabular-nums">
                            (format!(
                                "{}{}",
                                item_amount(&currency, line.line_subtotal),
                                if line.line_tax > Decimal::ZERO {
                                    format!(" + {} GCT", item_amount(&currency, line.line_tax))
                                } else {
                                    String::default()
                                },
                            ))
                        </span>
                    </div>
                }
            </div>
        }
    })
}

/// Requested add-ons card shown on request detail.
#[component]
pub async fn requested_addons_section(
    cx: &Cx,
    /// Listing base currency.
    base_currency: String,
    /// Requested add-ons attached by the guest.
    addons: Vec<RequestedAddonSnapshot>,
) -> Result<impl View> {
    Ok(view! {
        if !addons.is_empty() {
            <section
                id="request-requested-addons"
                class="space-y-3 rounded-xl border border-border p-4"
            >
                <h2 class="font-semibold">"Requested add-on services"</h2>
                <ul class="divide-y divide-border text-sm">
                    for addon in addons {
                        let price_text = if addon.declined {
                            "Declined".to_string()
                        } else if addon.pricing_unit.is_quote_on_request()
                            && addon.unit_price_listing.is_none() {
                            "Quote on request".to_string()
                        } else {
                            addon.unit_price_listing.map_or_else(
                                || "Quote on request".to_string(),
                                |p| money(&base_currency, p),
                            )
                        };
                        <li
                            data-requested-addon-id=(addon.listing_addon_id.to_string())
                            class="space-y-1 py-2.5 first:pt-0 last:pb-0"
                        >
                            <div
                                class="flex flex-wrap items-center justify-between gap-2"
                            >
                                <div class="flex flex-wrap items-center gap-2">
                                    <span class="font-medium">(addon.name.clone())</span>
                                    <span class="badge badge-outline">
                                        (addon.pricing_unit.label())
                                    </span>
                                    <span class="text-xs text-muted-foreground">
                                        (format!("Qty {}", addon.quantity))
                                    </span>
                                    if addon.is_taxable {
                                        <span class="badge badge-ghost">"Taxable"</span>
                                    } else {
                                        <span class="badge badge-ghost">"Non-taxable"</span>
                                    }
                                </div>
                                <span
                                    class=(if addon.declined {
                                        "text-xs font-medium text-destructive"
                                    } else {
                                        "font-medium tabular-nums"
                                    })
                                >
                                    (price_text)
                                </span>
                            </div>
                            if let Some(date) = addon.service_date {
                                <p class="text-xs text-muted-foreground">
                                    (format!("Service date: {date}"))
                                </p>
                            }
                            if let Some(note) = addon.guest_note.clone() {
                                <p class="text-xs text-muted-foreground">
                                    "Guest note: "
                                    (note)
                                </p>
                            }
                        </li>
                    }
                </ul>
            </section>
        }
    })
}

/// The custom quote form, shared by requests and enquiries. `preview` is
/// where the HTMX preview posts, if there is one.
#[component]
pub async fn quote_form(
    cx: &Cx,
    /// Submission action URL.
    action: String,
    /// Optional HTMX preview URL.
    preview: Option<String>,
    /// Listing base currency.
    base_currency: String,
    /// Requested add-ons to quote or decline per line.
    #[default]
    requested_addons: Vec<RequestedAddonSnapshot>,
) -> Result<impl View> {
    Ok(view! {
        <form
            id="quote-form"
            method="post"
            action=(action)
            class="space-y-3 rounded-xl border border-border p-4"
        >
            <h3 class="font-semibold">"Send a custom quote"</h3>
            <label class="block text-sm">
                (format!(
                    "Stay price for the whole stay ({base_currency}), before fees and GCT",
                ))
                <input
                    id="quote-stay-price"
                    name="stay_price"
                    type="text"
                    inputmode="decimal"
                    required=(true)
                    autocomplete="off"
                    class="mt-1 block h-10 w-full rounded-lg border border-border bg-card px-3 text-sm"
                />
            </label>
            if !requested_addons.is_empty() {
                <fieldset
                    id="quote-requested-addons"
                    class="space-y-3 rounded-lg border border-border p-3"
                >
                    <legend
                        class="px-1 text-xs font-semibold tracking-wide text-muted-foreground uppercase"
                    >
                        "Requested add-ons"
                    </legend>
                    for addon in requested_addons {
                        let price_name = format!(
                            "{ADDON_PRICE_PREFIX}{}",
                            addon.listing_addon_id,
                        );
                        let decline_name = format!(
                            "{ADDON_DECLINE_PREFIX}{}",
                            addon.listing_addon_id,
                        );
                        let prefill = addon
                            .unit_price_listing
                            .map(|p| p.normalize().to_string())
                            .unwrap_or_default();
                        let needs_quote = addon.pricing_unit.is_quote_on_request();
                        <div
                            data-quote-addon-id=(addon.listing_addon_id.to_string())
                            class="space-y-2 rounded-lg border border-border bg-muted/20 p-3 text-sm"
                        >
                            <div
                                class="flex flex-wrap items-center justify-between gap-2"
                            >
                                <span class="font-medium">(addon.name.clone())</span>
                                <span class="text-xs text-muted-foreground">
                                    (format!(
                                        "Qty {} · {}{}",
                                        addon.quantity,
                                        addon.pricing_unit.label(),
                                        if needs_quote { " · Quote required" } else { "" },
                                    ))
                                </span>
                            </div>
                            if let Some(note) = addon.guest_note.clone() {
                                <p class="text-xs text-muted-foreground">
                                    "Guest note: "
                                    (note)
                                </p>
                            }
                            <label class="block text-xs text-muted-foreground">
                                (format!("Unit price ({base_currency}, >= 0)"))
                                <input
                                    name=(price_name)
                                    type="text"
                                    inputmode="decimal"
                                    autocomplete="off"
                                    placeholder="0.00"
                                    value=(prefill)
                                    class="mt-1 block h-9 w-full rounded-lg border border-border bg-card px-3 text-sm text-foreground"
                                />
                            </label>
                            <label class="flex items-center gap-2 text-xs">
                                <input
                                    type="checkbox"
                                    name=(decline_name)
                                    value="on"
                                    checked=(addon.declined)
                                />
                                "Decline / omit this add-on from the quote"
                            </label>
                        </div>
                    }
                </fieldset>
            }
            <label class="block text-sm">
                "Special terms (shown to the guest)"
                <textarea
                    id="quote-terms"
                    name="terms"
                    rows="3"
                    maxlength="2000"
                    class="mt-1 block w-full rounded-lg border border-border bg-card px-3 py-2 text-sm"
                ></textarea>
            </label>
            if let Some(preview) = preview {
                <button
                    id="quote-preview"
                    type="button"
                    hx-post=(preview)
                    hx-include="#quote-form"
                    hx-target="#quote-preview-result"
                    hx-swap="innerHTML"
                    class="h-10 rounded-lg border border-border px-4 text-sm"
                >
                    "Preview guest total"
                </button>
                <div id="quote-preview-result" aria-live="polite"></div>
            }
            <p class="text-xs text-muted-foreground">
                "A custom quote replaces any promo code the guest used."
            </p>
            <button
                id="quote-send"
                type="submit"
                class="h-10 rounded-lg bg-primary px-5 text-sm font-medium text-primary-foreground"
            >
                "Send quote"
            </button>
        </form>
    })
}

/// A request with its price, quote, actions and thread.
#[page("/admin/requests/{id}")]
pub async fn request_page(cx: &Cx) -> Result<impl View> {
    let user = host_or_admin(cx).await?;
    let (request, token) = managed_request(cx, &user).await?;
    let listing_id = request.listing_id.to_string();
    let (details, messages, templates, profile_name) = tokio::join!(
        get_api_client(cx).get_listing_by_id(&listing_id, None),
        load_thread(request.conversation_id, &token),
        load_composer_templates(cx, &user, &token, request.listing_id),
        guest_profile_name(cx, request.guest_id),
    );
    let details = details.map_err(|_| not_found())?;
    let templates = composer_templates(
        templates,
        &TemplateContext {
            guest_name: profile_name.or_else(|| thread_guest_name(&messages)),
            listing_name: Some(details.listing.name.clone()),
            check_in_date: Some(template_date(request.check_in)),
            check_out_date: Some(template_date(request.check_out)),
            confirmation_code: None,
        },
        user.user_id,
    );
    let notice = notice(cx);
    let id = request.id;
    let actions = host_actions(request.status);
    let requested = PriceBreakdown::from(&request.requested_price);
    let requested_price_raw = request.requested_price.clone();
    let requested_addons = request.requested_addons.clone();
    let quote = request.quote.clone();
    let expires = request.status.is_live().then(|| {
        request
            .expires_at
            .format("%a %-d %b, %H:%M UTC")
            .to_string()
    });
    Ok(view! {
        <div class="mx-auto max-w-4xl space-y-6">
            <div class="space-y-1">
                <a href="/admin/inbox" class="text-sm">"← Inbox"</a>
                <h1 class="text-2xl font-semibold">
                    (format!("Request · {}", details.listing.name))
                </h1>
                <p class="text-sm text-muted-foreground">
                    (format!(
                        "{} → {} · {} guest(s)",
                        request.check_in.format("%a %-d %b %Y"),
                        request.check_out.format("%a %-d %b %Y"),
                        request.guests,
                    ))
                </p>
                <span
                    id="request-status"
                    data-request-status=(request.status.as_str())
                    class="badge"
                >
                    (request.status.label())
                </span>
                if let Some(expires) = expires {
                    <p id="request-expiry" class="text-sm">
                        "Held until "
                        (expires)
                    </p>
                }
            </div>
            if let Some(notice) = notice {
                <div
                    id="request-notice"
                    role="status"
                    class="rounded-lg border border-border p-4 text-sm"
                >
                    (notice)
                </div>
            }
            <div class="grid gap-6 md:grid-cols-2">
                <section class="space-y-2 rounded-xl border border-border p-4">
                    <h2 class="font-semibold">"Requested price"</h2>
                    price_breakdown(quote: requested)
                    addon_breakdown_lines(
                        currency: requested_price_raw.currency,
                        addons_subtotal: requested_price_raw.addons_subtotal,
                        addons: requested_price_raw.addons
                    )
                    if request.promo_applied {
                        <p class="text-xs text-muted-foreground">
                            "Includes the guest's promo code."
                        </p>
                    }
                </section>
                if let Some(q) = quote {
                    <section
                        id="request-quote"
                        class="space-y-2 rounded-xl border border-border p-4"
                    >
                        <h2 class="font-semibold">"Your quote"</h2>
                        price_breakdown(quote: PriceBreakdown::from(&q.price))
                        addon_breakdown_lines(
                            currency: q.price.currency.clone(),
                            addons_subtotal: q.price.addons_subtotal,
                            addons: q.price.addons.clone()
                        )
                        if !q.terms.is_empty() {
                            <p class="whitespace-pre-line text-sm">(q.terms.clone())</p>
                        }
                    </section>
                }
            </div>
            requested_addons_section(
                base_currency: details.listing.base_currency.clone(),
                addons: requested_addons.clone()
            )
            if let Some(reason) = request.decline_reason {
                <p id="request-decline" class="text-sm">
                    "Declined: "
                    (reason.label())
                    (request
                        .decline_note
                        .clone()
                        .map(|n| format!(" — {n}"))
                        .unwrap_or_default())
                </p>
            }
            <div class="grid gap-4 md:grid-cols-2">
                for action in actions {
                    match action {
                        HostAction::Accept => {
                            <form
                                method="post"
                                action=(format!("/admin/requests/{id}/accept"))
                            >
                                <button
                                    id="request-accept"
                                    type="submit"
                                    class="h-10 rounded-lg bg-primary px-5 text-sm font-medium text-primary-foreground"
                                >
                                    "Accept at this price"
                                </button>
                            </form>
                        }
                        HostAction::Quote => {
                            quote_form(
                                action: format!("/admin/requests/{id}/quote"),
                                preview: Some(format!("/admin/requests/{id}/quote-preview")),
                                base_currency: details.listing.base_currency.clone(),
                                requested_addons: requested_addons.clone()
                            )
                        }
                        HostAction::Decline => {
                            <form
                                id="decline-form"
                                method="post"
                                action=(format!("/admin/requests/{id}/decline"))
                                class="space-y-3 rounded-xl border border-border p-4"
                            >
                                <h3 class="font-semibold">
                                    (if request.status == RequestStatus::Open {
                                        "Decline"
                                    } else {
                                        "Withdraw the offer"
                                    })
                                </h3>
                                <label class="block text-sm">
                                    "Reason"
                                    <select
                                        id="decline-reason"
                                        name="reason"
                                        class="mt-1 block h-10 w-full rounded-lg border border-border bg-card px-3 text-sm"
                                    >
                                        for reason in DeclineReason::ALL {
                                            <option value=(reason.as_str())>(reason.label())</option>
                                        }
                                    </select>
                                </label>
                                <label class="block text-sm">
                                    "Note to the guest (required for Other)"
                                    <textarea
                                        id="decline-note"
                                        name="note"
                                        rows="2"
                                        maxlength="1000"
                                        class="mt-1 block w-full rounded-lg border border-border bg-card px-3 py-2 text-sm"
                                    ></textarea>
                                </label>
                                <button
                                    id="request-decline-submit"
                                    type="submit"
                                    class="h-10 rounded-lg border border-destructive px-5 text-sm font-medium text-destructive"
                                >
                                    "Decline"
                                </button>
                            </form>
                        }
                    }
                }
            </div>
            host_thread(
                messages: messages,
                action: format!("/admin/requests/{id}/messages"),
                templates: templates
            )
        </div>
    })
}

/// Accepts a request.
#[page(POST "/admin/requests/{id}/accept")]
pub async fn accept_submit(cx: &Cx) -> Result<()> {
    let user = host_or_admin(cx).await?;
    let (request, token) = managed_request(cx, &user).await?;
    let code = match accept_booking_request(request.id, &token).await {
        Ok(_) => "accepted".to_string(),
        Err(e) => notice_code(api_error_code(&e)),
    };
    Err(see_other(format!("/admin/requests/{}?notice={code}", request.id)).into())
}

/// Decline form fields.
#[derive(Deserialize)]
pub struct DeclineForm {
    /// Reason, as stored.
    pub reason: String,
    /// Note to the guest.
    #[serde(default)]
    pub note: String,
}

/// Declines a request, or withdraws an offer.
#[page(POST "/admin/requests/{id}/decline")]
pub async fn decline_submit(
    cx: &Cx,
    /// The decline form.
    Form(form): Form<DeclineForm>,
) -> Result<()> {
    let user = host_or_admin(cx).await?;
    let (request, token) = managed_request(cx, &user).await?;
    let back = |code: &str| see_other(format!("/admin/requests/{}?notice={code}", request.id));
    let Some(reason) = DeclineReason::parse(&form.reason) else {
        return Err(back("error").into());
    };
    let body = DeclineRequestBody {
        reason,
        note: Some(form.note.trim().to_string()).filter(|n| !n.is_empty()),
    };
    let code = match decline_booking_request(request.id, &body, &token).await {
        Ok(_) => "declined".to_string(),
        Err(e) => notice_code(api_error_code(&e)),
    };
    Err(back(&code).into())
}

/// Quote form fields.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct QuoteForm {
    /// Stay price as typed, in the listing's base currency.
    #[serde(default)]
    pub stay_price: String,
    /// Special terms.
    #[serde(default)]
    pub terms: String,
    /// Dynamic per-line add-on fields (`addon_price:<uuid>`, `addon_decline:<uuid>`).
    #[serde(flatten)]
    pub rest: HashMap<String, String>,
}

/// Reason a [`QuoteForm`] could not be converted into a [`QuoteRequestBody`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuoteParseError {
    /// Stay price was missing or invalid.
    StayPrice(String),
    /// An add-on line price was missing or invalid.
    AddonPrice(String),
}

impl QuoteParseError {
    fn message(self) -> String {
        match self {
            Self::StayPrice(m) | Self::AddonPrice(m) => m,
        }
    }

    fn notice_code(&self) -> &'static str {
        match self {
            Self::StayPrice(_) => "INVALID_QUOTE_PRICE",
            Self::AddonPrice(_) => "INVALID_ADDON_PRICE",
        }
    }
}

/// Parses [`QuoteForm`] and per-line requested add-on decisions into [`QuoteRequestBody`].
pub fn quote_body(
    form: &QuoteForm,
    requested_addons: &[RequestedAddonSnapshot],
) -> std::result::Result<QuoteRequestBody, QuoteParseError> {
    let stay_price = parse_stay_price(&form.stay_price).map_err(QuoteParseError::StayPrice)?;
    let mut addon_quotes = Vec::with_capacity(requested_addons.len());
    for addon in requested_addons {
        let declined = form
            .rest
            .contains_key(&format!("{ADDON_DECLINE_PREFIX}{}", addon.listing_addon_id));
        if declined {
            addon_quotes.push(AddonQuoteInput {
                listing_addon_id: addon.listing_addon_id,
                unit_price: None,
                declined: true,
            });
            continue;
        }
        let raw_price = form
            .rest
            .get(&format!("{ADDON_PRICE_PREFIX}{}", addon.listing_addon_id))
            .map_or("", |s| s.trim());
        let unit_price = if raw_price.is_empty() {
            if addon.pricing_unit.is_quote_on_request() {
                return Err(QuoteParseError::AddonPrice(format!(
                    "Enter a quote price (0 or more) or decline {}.",
                    addon.name
                )));
            }
            addon.unit_price_listing
        } else {
            let parsed = Decimal::from_str(raw_price).map_err(|_| {
                QuoteParseError::AddonPrice(format!(
                    "Enter the price for {} as 0 or more with at most 2 decimal places.",
                    addon.name
                ))
            })?;
            validate_non_negative_price(parsed).map_err(|_| {
                QuoteParseError::AddonPrice(format!(
                    "Enter the price for {} as 0 or more with at most 2 decimal places.",
                    addon.name
                ))
            })?;
            Some(parsed)
        };
        addon_quotes.push(AddonQuoteInput {
            listing_addon_id: addon.listing_addon_id,
            unit_price,
            declined: false,
        });
    }
    Ok(QuoteRequestBody {
        stay_price,
        terms: form.terms.trim().to_string(),
        cancellation_policy: None,
        addon_quotes,
    })
}

/// Sends a custom quote on a request.
#[page(POST "/admin/requests/{id}/quote")]
pub async fn quote_submit(
    cx: &Cx,
    /// The quote form.
    Form(form): Form<QuoteForm>,
) -> Result<()> {
    let user = host_or_admin(cx).await?;
    let (request, token) = managed_request(cx, &user).await?;
    let code = match quote_body(&form, &request.requested_addons) {
        Err(err) => err.notice_code().to_string(),
        Ok(body) => match get_api_client(cx)
            .quote_booking_request(&token, request.id, &body)
            .await
        {
            Ok(_) => "quoted".to_string(),
            Err(e) => user_call_notice_code(&e),
        },
    };
    Err(see_other(format!("/admin/requests/{}?notice={code}", request.id)).into())
}

#[component]
async fn preview_result(
    cx: &Cx,
    outcome: std::result::Result<RequestPriceBreakdown, String>,
) -> Result<impl View> {
    Ok(view! {
        match outcome {
            Ok(price) => {
                let summary = PriceBreakdown::from(&price);
                <div id="quote-preview-breakdown" class="space-y-2">
                    price_breakdown(quote: summary)
                    addon_breakdown_lines(
                        currency: price.currency,
                        addons_subtotal: price.addons_subtotal,
                        addons: price.addons
                    )
                </div>
            }
            Err(error) => {
                <p role="alert" class="text-sm text-destructive">(error)</p>
            }
        }
    })
}

/// The guest's total for a custom quote, without sending it (HTMX fragment).
#[page(POST "/admin/requests/{id}/quote-preview")]
pub async fn quote_preview(
    cx: &Cx,
    /// The quote form.
    Form(form): Form<QuoteForm>,
) -> Result<impl View> {
    let user = host_or_admin(cx).await?;
    let (request, token) = managed_request(cx, &user).await?;
    let outcome = match quote_body(&form, &request.requested_addons) {
        Err(err) => Err(err.message()),
        Ok(body) => get_api_client(cx)
            .preview_booking_request_quote(&token, request.id, &body)
            .await
            .map_err(|e| notice_message(&user_call_notice_code(&e))),
    };
    Ok(view! { preview_result(outcome: outcome) })
}

/// Replies on a request's thread.
#[page(POST "/admin/requests/{id}/messages")]
pub async fn request_reply(
    cx: &Cx,
    /// The reply form.
    Form(form): Form<ReplyForm>,
) -> Result<impl View> {
    let user = host_or_admin(cx).await?;
    let (request, token) = managed_request(cx, &user).await?;
    let back = format!("/admin/requests/{}", request.id);
    let sent = send_reply(
        cx,
        request.conversation_id,
        &token,
        &form.message_text,
        back,
    )
    .await?;
    Ok(view! { reply_result(sent: sent) })
}

// -------------------------------------------------------------- enquiry

async fn managed_enquiry(
    cx: &Cx,
    user: &AdminSession,
) -> Result<(common::booking_request::EnquiryResponse, String)> {
    let id: Uuid = id(cx).parse().map_err(|_| not_found())?;
    let token = service_token(cx, user)?;
    let enquiry = get_enquiry(id, &token).await.map_err(|_| not_found())?;
    if enquiry.guest_id == user.user_id {
        return Err(not_found().into());
    }
    Ok((enquiry, token))
}

/// The estimate card's rows: label, then amount in the listing's currency.
pub fn earnings_rows(e: &HostEarningsEstimate) -> Vec<(String, String)> {
    let money = |amount: Decimal| common::money::item_amount(&e.currency, amount);
    let pct = (e.commission_pct * Decimal::from(100)).normalize();
    let nights = if e.nights == 1 { "night" } else { "nights" };
    vec![
        (
            format!("Stay ({} {nights})", e.nights),
            money(e.stay_subtotal),
        ),
        ("Cleaning fee".to_string(), money(e.cleaning_fee)),
        ("Gross".to_string(), money(e.gross)),
        (
            format!("Commission ({pct}%)"),
            format!("− {}", money(e.commission)),
        ),
    ]
}

/// What the host could earn from the enquiry, or why there is no figure.
#[component]
async fn earnings_card(
    cx: &Cx,
    /// The estimate, if the stay could be priced.
    estimate: Option<HostEarningsEstimate>,
) -> Result<impl View> {
    Ok(view! {
        <section
            id="enquiry-earnings"
            class="rounded-lg border border-border p-4 space-y-2"
        >
            <h2 class="text-sm font-semibold">"Estimated earnings"</h2>
            if let Some(estimate) = estimate {
                <dl class="space-y-1 text-sm">
                    for (label, value) in earnings_rows(&estimate) {
                        <div class="flex justify-between gap-4">
                            <dt class="text-muted-foreground">(label)</dt>
                            <dd>(value)</dd>
                        </div>
                    }
                    <div
                        class="flex justify-between gap-4 border-t border-border pt-1 font-semibold"
                    >
                        <dt>"You could earn about"</dt>
                        <dd id="enquiry-earnings-net">
                            (common::money::total_amount(
                                &estimate.currency,
                                estimate.net,
                            ))
                        </dd>
                    </div>
                </dl>
                <p class="text-xs text-muted-foreground">
                    "Approximate: standard rates for these dates, before any custom quote. GCT, guest fees and the refundable deposit aren't part of your payout."
                </p>
            } else {
                <p
                    id="enquiry-earnings-unavailable"
                    class="text-sm text-muted-foreground"
                >
                    "An estimate isn't available for these dates."
                </p>
            }
        </section>
    })
}

/// An enquiry with its thread, a quote form and Close.
#[page("/admin/enquiries/{id}")]
pub async fn enquiry_page(cx: &Cx) -> Result<impl View> {
    let user = host_or_admin(cx).await?;
    let (enquiry, token) = managed_enquiry(cx, &user).await?;
    let listing_id = enquiry.listing_id.to_string();
    let (details, messages, templates, profile_name) = tokio::join!(
        get_api_client(cx).get_listing_by_id(&listing_id, None),
        load_thread(enquiry.conversation_id, &token),
        load_composer_templates(cx, &user, &token, enquiry.listing_id),
        guest_profile_name(cx, enquiry.guest_id),
    );
    let details = details.map_err(|_| not_found())?;
    let templates = composer_templates(
        templates,
        &TemplateContext {
            guest_name: profile_name.or_else(|| thread_guest_name(&messages)),
            listing_name: Some(details.listing.name.clone()),
            check_in_date: Some(template_date(enquiry.check_in)),
            check_out_date: Some(template_date(enquiry.check_out)),
            confirmation_code: None,
        },
        user.user_id,
    );
    let notice = notice(cx);
    let open = enquiry.status == EnquiryStatus::Open;
    let id = enquiry.id;
    let estimate = enquiry.host_estimate.clone();
    Ok(view! {
        <div class="mx-auto max-w-4xl space-y-6">
            <div class="space-y-1">
                <a href="/admin/inbox" class="text-sm">"← Inbox"</a>
                <h1 class="text-2xl font-semibold">
                    (format!("Enquiry · {}", details.listing.name))
                </h1>
                <p class="text-sm text-muted-foreground">
                    (format!(
                        "{} → {} · {} guest(s) · {}",
                        enquiry.check_in.format("%a %-d %b %Y"),
                        enquiry.check_out.format("%a %-d %b %Y"),
                        enquiry.guests,
                        enquiry.currency,
                    ))
                </p>
                <span id="enquiry-status" class="badge">
                    (if open { "Open" } else { "Closed" })
                </span>
            </div>
            if let Some(notice) = notice {
                <div
                    id="enquiry-notice"
                    role="status"
                    class="rounded-lg border border-border p-4 text-sm"
                >
                    (notice)
                </div>
            }
            earnings_card(estimate: estimate)
            if open {
                <div class="grid gap-4 md:grid-cols-2">
                    quote_form(
                        action: format!("/admin/enquiries/{id}/quote"),
                        preview: None,
                        base_currency: details.listing.base_currency.clone()
                    )
                    <form method="post" action=(format!("/admin/enquiries/{id}/close"))>
                        <button
                            id="enquiry-close"
                            type="submit"
                            class="h-10 rounded-lg border border-border px-5 text-sm"
                        >
                            "Close enquiry"
                        </button>
                    </form>
                </div>
            }
            host_thread(
                messages: messages,
                action: format!("/admin/enquiries/{id}/messages"),
                templates: templates
            )
        </div>
    })
}

/// Quotes straight on an enquiry; on success, shows the request it became.
#[page(POST "/admin/enquiries/{id}/quote")]
pub async fn enquiry_quote_submit(
    cx: &Cx,
    /// The quote form.
    Form(form): Form<QuoteForm>,
) -> Result<()> {
    let user = host_or_admin(cx).await?;
    let (enquiry, token) = managed_enquiry(cx, &user).await?;
    let back = |code: &str| see_other(format!("/admin/enquiries/{}?notice={code}", enquiry.id));
    let body = match quote_body(&form, &[]) {
        Ok(body) => body,
        Err(_) => return Err(back(RequestRefusal::InvalidQuotePrice.code()).into()),
    };
    match quote_enquiry(enquiry.id, &body, &token).await {
        Ok(request) => {
            Err(see_other(format!("/admin/requests/{}?notice=quoted", request.id)).into())
        }
        Err(e) => Err(back(&notice_code(api_error_code(&e))).into()),
    }
}

/// Closes an enquiry.
#[page(POST "/admin/enquiries/{id}/close")]
pub async fn enquiry_close_submit(cx: &Cx) -> Result<()> {
    let user = host_or_admin(cx).await?;
    let (enquiry, token) = managed_enquiry(cx, &user).await?;
    let code = match close_enquiry(enquiry.id, &token).await {
        Ok(_) => "closed".to_string(),
        Err(e) => notice_code(api_error_code(&e)),
    };
    Err(see_other(format!("/admin/enquiries/{}?notice={code}", enquiry.id)).into())
}

/// Replies on an enquiry's thread.
#[page(POST "/admin/enquiries/{id}/messages")]
pub async fn enquiry_reply(
    cx: &Cx,
    /// The reply form.
    Form(form): Form<ReplyForm>,
) -> Result<impl View> {
    let user = host_or_admin(cx).await?;
    let (enquiry, token) = managed_enquiry(cx, &user).await?;
    let back = format!("/admin/enquiries/{}", enquiry.id);
    let sent = send_reply(
        cx,
        enquiry.conversation_id,
        &token,
        &form.message_text,
        back,
    )
    .await?;
    Ok(view! { reply_result(sent: sent) })
}

#[cfg(test)]
mod admin_request_pages {
    use super::*;

    #[test]
    fn enquiry_page_earnings_rows_show_the_payout_breakdown() {
        let dec = |cents: i64, scale: u32| Decimal::new(cents, scale);
        let estimate = HostEarningsEstimate::from_stay(
            "USD".into(),
            3,
            dec(60000, 2),
            dec(5000, 2),
            dec(1000, 4),
        );
        assert_eq!(
            earnings_rows(&estimate),
            vec![
                ("Stay (3 nights)".to_string(), "$600.00".to_string()),
                ("Cleaning fee".to_string(), "$50.00".to_string()),
                ("Gross".to_string(), "$650.00".to_string()),
                ("Commission (10%)".to_string(), "− $65.00".to_string()),
            ]
        );
        assert_eq!(estimate.net, dec(58500, 2));
    }

    #[test]
    fn inbox_page_durations_read_naturally() {
        assert_eq!(format_duration(-5), "0m");
        assert_eq!(format_duration(12 * 60), "12m");
        assert_eq!(format_duration(4 * 3600 + 5 * 60), "4h 05m");
        assert_eq!(format_duration(2 * 86400 + 3 * 3600), "2d 3h");
    }

    #[test]
    fn request_detail_page_actions_follow_the_status() {
        use HostAction::*;
        assert_eq!(host_actions(RequestStatus::Open), [Accept, Quote, Decline]);
        assert_eq!(host_actions(RequestStatus::Quoted), [Quote, Decline]);
        assert_eq!(host_actions(RequestStatus::Accepted), [Decline]);
        for terminal in [
            RequestStatus::Declined,
            RequestStatus::Expired,
            RequestStatus::Withdrawn,
            RequestStatus::Cancelled,
            RequestStatus::Converted,
        ] {
            assert!(host_actions(terminal).is_empty(), "{terminal:?}");
        }
    }

    #[test]
    fn request_detail_page_malformed_prices_are_refused() {
        assert_eq!(parse_stay_price(" 1500.50 "), Ok(Decimal::new(150050, 2)));
        assert_eq!(parse_stay_price("1500"), Ok(Decimal::new(1500, 0)));
        for bad in ["1,000", "abc", "1.234", "", "0", "-5", "1.2.3"] {
            assert!(parse_stay_price(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn enquiry_detail_page_a_taken_date_quote_reads_plainly() {
        assert!(notice_message("DATE_UNAVAILABLE").contains("taken"));
        assert_eq!(
            notice_message("REQUEST_ALREADY_LIVE"),
            RequestRefusal::RequestAlreadyLive.message()
        );
        assert!(notice_message("quoted").contains("Quote sent"));
    }

    #[test]
    fn quote_body_collects_per_line_addon_prices_and_declines() {
        let quote_id = Uuid::from_u128(1);
        let fixed_id = Uuid::from_u128(2);
        let requested = vec![
            RequestedAddonSnapshot {
                listing_addon_id: quote_id,
                catalogue_id: None,
                name: "Private Chef".into(),
                pricing_unit: common::addon::AddonPricingUnit::QuoteOnRequest,
                unit_price_listing: None,
                is_taxable: true,
                quantity: 1,
                service_date: None,
                guest_note: Some("Vegan menu".into()),
                declined: false,
            },
            RequestedAddonSnapshot {
                listing_addon_id: fixed_id,
                catalogue_id: None,
                name: "Airport Transfer".into(),
                pricing_unit: common::addon::AddonPricingUnit::PerTrip,
                unit_price_listing: Some(Decimal::new(8000, 2)),
                is_taxable: true,
                quantity: 2,
                service_date: None,
                guest_note: None,
                declined: false,
            },
        ];

        let mut rest = HashMap::new();
        rest.insert(format!("{ADDON_PRICE_PREFIX}{quote_id}"), "0.00".into());
        rest.insert(format!("{ADDON_DECLINE_PREFIX}{fixed_id}"), "on".into());
        let form = QuoteForm {
            stay_price: "1500.00".into(),
            terms: "Welcome".into(),
            rest,
        };
        let body = quote_body(&form, &requested);
        assert!(body.is_ok(), "{body:?}");
        if let Ok(parsed) = body {
            assert_eq!(parsed.stay_price, Decimal::new(150000, 2));
            assert_eq!(parsed.addon_quotes.len(), 2);
            assert_eq!(parsed.addon_quotes[0].unit_price, Some(Decimal::ZERO));
            assert!(!parsed.addon_quotes[0].declined);
            assert_eq!(parsed.addon_quotes[1].unit_price, None);
            assert!(parsed.addon_quotes[1].declined);
        }

        let missing_quote_price = QuoteForm {
            stay_price: "1500.00".into(),
            terms: String::default(),
            rest: HashMap::new(),
        };
        assert!(matches!(
            quote_body(&missing_quote_price, &requested),
            Err(QuoteParseError::AddonPrice(_))
        ));
    }

    #[tokio::test]
    async fn request_quote_form_renders_requested_addons_and_escapes_notes() {
        use topcoat::view::ViewExt;

        let cx = &Cx::default();
        let addon_id = Uuid::from_u128(99);
        let addons = vec![RequestedAddonSnapshot {
            listing_addon_id: addon_id,
            catalogue_id: None,
            name: "Chef <script>alert(1)</script>".into(),
            pricing_unit: common::addon::AddonPricingUnit::QuoteOnRequest,
            unit_price_listing: None,
            is_taxable: true,
            quantity: 2,
            service_date: None,
            guest_note: Some("No nuts <b>please</b>".into()),
            declined: false,
        }];
        let view = view! {
            <div>
                requested_addons_section(
                    base_currency: "USD".into(),
                    addons: addons.clone()
                )
                quote_form(
                    action: "/admin/requests/1/quote".into(),
                    preview: None,
                    base_currency: "USD".into(),
                    requested_addons: addons
                )
            </div>
        };
        let out = match view.first().await {
            Ok(h) => h.render(cx),
            Err(e) => panic!("render failed: {e}"),
        };
        assert!(out.contains("request-requested-addons"), "{out}");
        assert!(out.contains(&format!("addon_price:{addon_id}")), "{out}");
        assert!(out.contains(&format!("addon_decline:{addon_id}")), "{out}");
        assert!(!out.contains("<script>alert(1)</script>"), "{out}");
        assert!(
            out.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
            "{out}"
        );
        assert!(!out.contains("<b>please</b>"), "{out}");
    }
}

#[cfg(test)]
mod unread_thread_tests {
    use super::{preview, thread_context, thread_href};
    use chrono::{NaiveDate, Utc};
    use common::booking_request::{ThreadSubject, UnreadThread};
    use uuid::Uuid;

    fn thread(subject: Option<ThreadSubject>, dates: bool) -> UnreadThread {
        UnreadThread {
            conversation_id: Uuid::nil(),
            listing_id: Uuid::nil(),
            listing_name: "Villa Azure".into(),
            guest_name: "Casey".into(),
            unread: 1,
            latest_at: Utc::now(),
            latest_text: "Is the pool heated?".into(),
            subject,
            check_in: dates.then(|| NaiveDate::from_ymd_opt(2027, 3, 3)).flatten(),
            check_out: dates.then(|| NaiveDate::from_ymd_opt(2027, 3, 6)).flatten(),
        }
    }

    #[test]
    fn each_subject_links_to_its_thread() {
        let id = Uuid::nil();
        let booking = ThreadSubject::Booking {
            id,
            confirmation_code: "HMEJYC3P9B".into(),
        };
        assert_eq!(thread_href(&booking), "/admin/bookings/HMEJYC3P9B/messages");
        assert_eq!(
            thread_href(&ThreadSubject::Request { id }),
            format!("/admin/requests/{id}")
        );
        assert_eq!(
            thread_href(&ThreadSubject::Enquiry { id }),
            format!("/admin/enquiries/{id}")
        );
    }

    #[test]
    fn context_names_the_booking_and_its_dates() {
        let booking = ThreadSubject::Booking {
            id: Uuid::nil(),
            confirmation_code: "HMEJYC3P9B".into(),
        };
        assert_eq!(
            thread_context(&thread(Some(booking), true)),
            "Booking HMEJYC3P9B · 3 Mar → 6 Mar 2027"
        );
        assert_eq!(
            thread_context(&thread(
                Some(ThreadSubject::Enquiry { id: Uuid::nil() }),
                false
            )),
            "Enquiry"
        );
        assert_eq!(thread_context(&thread(None, false)), "Conversation");
    }

    #[test]
    fn preview_cuts_long_text_on_characters() {
        assert_eq!(preview("short", 10), "short");
        assert_eq!(preview("exactly10!", 10), "exactly10!");
        assert_eq!(preview("Is the pool heated?", 7), "Is the…");
        assert_eq!(preview("Ça va très bien", 4), "Ça v…");
    }
}
