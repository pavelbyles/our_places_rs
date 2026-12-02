use std::collections::BTreeMap;

use chrono::NaiveDate;
use common::addon::{AddonDateMode, ListingAddonDto, SelectedAddonInput, validate_selected_addons};
use common::booking_request::{BookingMode, CreateBookingRequestBody, RequestRefusal};
use common::models::{ListingDetails, NewBookingRequest, StayQuoteRequest};
use rust_decimal::Decimal;
use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{not_found, redirect_permanent, see_other},
        page, parse_query_params, path_param,
    },
    view::{View, component, view},
};
use uuid::Uuid;
use web_client::{
    client::UserCallError,
    get_api_client,
    session::{GuardError, GuestSession, login_redirect, require_guest},
};
use web_ui_common::components::domain::currency_selector::active_currency_codes;
use web_ui_common::components::{domain::listing_card::ListingSummary, steps::steps};
use web_ui_common::guard::guard_failure;

use crate::addons::{
    addon_error_message, addon_validation_message, converted_addon_price,
    fixed_price_selected_addons, has_quote_on_request, parse_selected_addons, pricing_unit_label,
    quote_on_request_names,
};
use crate::quote::{GuestStayQuote, NoQuote, guest_price_breakdown, signed_in_quote_with_addons};
use crate::support::{display_currency, guests_or_default, jamaica_today, service_token};
use common::query::urlencode;

path_param!(slug);
path_param!(id);

/// Display currencies accepted at checkout.
const ARRIVAL_TIMES: [&str; 4] = [
    "3:00 PM (Standard Check-in)",
    "5:00 PM",
    "7:00 PM",
    "9:00 PM (Late arrival)",
];

#[derive(Deserialize, Default, Clone)]
struct StayQuery {
    check_in: Option<NaiveDate>,
    check_out: Option<NaiveDate>,
    guests: Option<u32>,
    /// The guest's enquiry this request follows from, if any.
    enquiry_id: Option<Uuid>,
}

/// Checkout form fields.
#[derive(Deserialize, Clone)]
pub struct CheckoutForm {
    /// Check-in date.
    pub check_in: NaiveDate,
    /// Check-out date.
    pub check_out: NaiveDate,
    /// Number of adults.
    pub guests: u32,
    /// Display currency.
    #[serde(default)]
    pub currency: String,
    /// Guest first name.
    pub first_name: String,
    /// Guest last name.
    pub last_name: String,
    /// Contact email.
    pub email: String,
    /// Contact phone.
    #[serde(default)]
    pub phone: String,
    /// Estimated arrival time.
    #[serde(default)]
    pub arrival_time: String,
    /// Optional note to the host.
    #[serde(default)]
    pub message_to_host: String,
    /// Promo code as typed.
    #[serde(default)]
    pub promo_code: String,
    /// Which button was pressed: `apply_promo`, `remove_promo`, `request` to
    /// send a request to book, or empty to book.
    #[serde(default)]
    pub intent: String,
    /// The guest's enquiry this request follows from, if any.
    #[serde(default)]
    pub enquiry_id: Option<Uuid>,
    /// Dynamic add-on selector fields (`addon_selected_<uuid>`,
    /// `addon_qty_<uuid>`, `addon_date_<uuid>`, `addon_note_<uuid>`,
    /// `addon_expected_price_<uuid>`, `addon_expected_taxable_<uuid>`).
    #[serde(flatten, default)]
    pub fields: BTreeMap<String, String>,
}

/// The submit buttons for a listing's booking mode: `(intent, label)`. An
/// empty intent places an instant hold; `request` sends a request to book.
pub fn checkout_actions(mode: BookingMode) -> Vec<(&'static str, &'static str)> {
    match mode {
        BookingMode::Instant => vec![("", "Confirm reservation")],
        BookingMode::Request => vec![("request", "Send request to book")],
        BookingMode::Both => vec![
            ("", "Confirm reservation"),
            ("request", "Request to book instead"),
        ],
    }
}

/// Submit buttons accounting for selected `quote_on_request` add-ons.
/// Selecting any `quote_on_request` add-on routes checkout into Request-to-Book
/// even when `listing.booking_mode == BookingMode::Instant`.
pub fn effective_checkout_actions(
    mode: BookingMode,
    has_quote_on_request: bool,
) -> Vec<(&'static str, &'static str)> {
    if has_quote_on_request {
        vec![("request", "Send request to book")]
    } else {
        checkout_actions(mode)
    }
}

/// The note under the form for a listing's booking mode and selected add-ons.
fn checkout_note(mode: BookingMode, has_quote_on_request: bool) -> &'static str {
    if has_quote_on_request {
        "Your selected add-on(s) require a host quote before payment. Your card isn't charged until you accept the host's quote."
    } else {
        match mode {
            BookingMode::Request => {
                "Your card isn't charged. The host has 24 hours to respond, and your dates are held meanwhile."
            }
            _ => "Confirming places a hold on these dates for 2 hours while payment is arranged.",
        }
    }
}

/// What to tell the guest when a request to book is refused.
pub fn request_error_message(err: &anyhow::Error, max_guests: u32) -> String {
    match common::app_client::booking_requests::api_error_code(err) {
        Some(code) => match RequestRefusal::from_code(code) {
            Some(refusal) => refusal.message(),
            None => booking_error_message(code, max_guests),
        },
        None => "We couldn't send your request. Please try again.".to_string(),
    }
}

fn user_call_error_message(err: &UserCallError, max_guests: u32, is_request: bool) -> String {
    match err {
        UserCallError::Api(rejection) => {
            if is_request && let Some(refusal) = RequestRefusal::from_code(&rejection.code) {
                return refusal.message();
            }
            if let Some(msg) = addon_error_message(&rejection.code) {
                return msg.to_string();
            }
            let combined = format!(
                r#"{{"code":"{}","message":"{}"}}"#,
                rejection.code, rejection.message
            );
            booking_error_message(&combined, max_guests)
        }
        UserCallError::Unauthorized => {
            "Your session has expired. Please sign in and try again.".to_string()
        }
        _ if is_request => "We couldn't send your request. Please try again.".to_string(),
        _ => "We couldn't place your booking. Please try again.".to_string(),
    }
}

/// Where the form posts. A valid stay stays in the URL, so a page re-rendered
/// after a refusal still knows the stay when the guest switches currency. The
/// handler books from the form's fields, never from this query.
fn form_action(
    slug: &str,
    stay: Option<(NaiveDate, NaiveDate)>,
    guests: u32,
    currency: &str,
) -> String {
    match stay {
        Some((check_in, check_out)) => checkout_url(slug, check_in, check_out, guests, currency),
        None => format!("/checkout/{slug}"),
    }
}

fn checkout_url(
    slug: &str,
    check_in: NaiveDate,
    check_out: NaiveDate,
    guests: u32,
    currency: &str,
) -> String {
    let mut url =
        format!("/checkout/{slug}?check_in={check_in}&check_out={check_out}&guests={guests}");
    if !currency.is_empty() {
        url.push_str(&format!("&currency={}", urlencode(currency)));
    }
    url
}

fn split_name(name: &str) -> (String, String) {
    let mut parts = name.split_whitespace();
    let first = parts.next().unwrap_or_default().to_string();
    (first, parts.collect::<Vec<_>>().join(" "))
}

/// Prepared add-on row rendered in the checkout add-on selector.
#[derive(Clone)]
struct CheckoutAddonRow {
    id: String,
    name: String,
    description: String,
    unit_label: &'static str,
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

/// Everything the checkout page renders.
#[derive(Clone)]
struct CheckoutView {
    summary: ListingSummary,
    slug: String,
    max_guests: u32,
    stay: Option<(NaiveDate, NaiveDate)>,
    guests: u32,
    currency: String,
    breakdown: Option<GuestStayQuote>,
    /// Why there is no breakdown for the chosen dates, as shown to the guest.
    no_quote: Option<String>,
    first_name: String,
    last_name: String,
    email: String,
    phone: String,
    arrival_time: String,
    message: String,
    error: Option<String>,
    promo_code: String,
    promo_refusal: Option<String>,
    mode: BookingMode,
    enquiry_id: Option<Uuid>,
    addons: Vec<CheckoutAddonRow>,
    has_quote_on_request: bool,
}

fn build_addon_rows(
    available: &[ListingAddonDto],
    fields: &BTreeMap<String, String>,
    addon_currency: &str,
    addon_fx_rate: Option<Decimal>,
) -> Vec<CheckoutAddonRow> {
    available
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
                "Quote on request".to_string()
            } else {
                match (a.unit_price, addon_fx_rate) {
                    (Some(price), Some(rate)) => converted_addon_price(price, rate, addon_currency),
                    _ => format!("Priced in {addon_currency}"),
                }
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
            CheckoutAddonRow {
                id: id_str,
                name: a.name.clone(),
                description: a.description.clone(),
                unit_label: pricing_unit_label(a.pricing_unit),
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
                    .unwrap_or("Optional note for your host")
                    .to_string(),
                guest_note,
                expected_unit_price,
                expected_is_taxable,
            }
        })
        .collect()
}

#[component]
async fn checkout_quote_summary(
    cx: &Cx,
    summary_name: String,
    summary_location: String,
    stay: Option<(NaiveDate, NaiveDate)>,
    guests: u32,
    breakdown: Option<GuestStayQuote>,
) -> Result<impl View> {
    let _ = cx;
    Ok(view! {
        <aside
            id="checkout-quote-summary"
            aria-label="Your stay"
            class="h-fit space-y-4 rounded-[var(--radius-surface,16px)] border border-border bg-card p-6"
        >
            <p class="font-serif text-xl">(summary_name)</p>
            <p class="text-sm text-muted-foreground">(summary_location)</p>
            if let Some((a, b)) = stay {
                <p class="text-sm">
                    (format!(
                        "{} → {} · {} guest(s)",
                        a.format("%a %-d %b %Y"),
                        b.format("%a %-d %b %Y"),
                        guests,
                    ))
                </p>
            }
            if let Some(b) = breakdown {
                guest_price_breakdown(quote: b)
            }
        </aside>
    })
}

#[component]
async fn checkout_mode_and_actions(
    cx: &Cx,
    mode: BookingMode,
    has_quote_on_request: bool,
    no_quote: Option<String>,
    can_submit: bool,
    oob: bool,
) -> Result<impl View> {
    let _ = cx;
    let actions = effective_checkout_actions(mode, has_quote_on_request);
    let note = checkout_note(mode, has_quote_on_request);
    Ok(view! {
        <div
            id="checkout-mode-and-actions"
            hx-swap-oob=(oob.then_some("outerHTML"))
            class="space-y-4"
        >
            if has_quote_on_request {
                <div
                    id="checkout-addon-quote-notice"
                    role="status"
                    class="space-y-1 rounded-lg border border-border bg-muted/40 p-3 text-sm"
                >
                    <span
                        data-addon-quote-badge=""
                        class="inline-flex rounded-full border border-border bg-card px-2.5 py-0.5 text-xs font-medium"
                    >
                        "Host quote required before payment"
                    </span>
                    <p class="text-xs text-muted-foreground">
                        "Your selection includes a Quote-on-Request add-on. Submitting sends a Request to Book so your host can price it before payment."
                    </p>
                </div>
            }
            <p id="checkout-mode-note" class="text-sm text-muted-foreground">(note)</p>
            if let Some(why) = no_quote {
                <p id="checkout-no-quote" role="alert" class="text-sm text-destructive">
                    (why)
                </p>
            }
            for (i, (intent, button_label)) in actions.into_iter().enumerate() {
                if intent.is_empty() {
                    <button
                        id="checkout-submit-btn"
                        type="submit"
                        disabled=(!can_submit)
                        class="h-11 w-full rounded-[var(--radius-control,10px)] bg-primary text-[15px] font-medium text-primary-foreground disabled:opacity-50"
                    >
                        (button_label)
                    </button>
                } else {
                    <button
                        id="checkout-request-btn"
                        type="submit"
                        name="intent"
                        value=(intent)
                        disabled=(!can_submit)
                        class=(if i == 0 {
                            "h-11 w-full rounded-[var(--radius-control,10px)] bg-primary text-[15px] font-medium text-primary-foreground disabled:opacity-50"
                        } else {
                            "h-11 w-full rounded-[var(--radius-control,10px)] border border-border text-[15px] font-medium disabled:opacity-50"
                        })
                    >
                        (button_label)
                    </button>
                }
            }
        </div>
    })
}

#[component]
async fn checkout_view(cx: &Cx, v: CheckoutView) -> Result<impl View> {
    let label = "block text-xs font-semibold tracking-wide text-muted-foreground uppercase";
    let input = "mt-1 block h-11 w-full rounded-lg border border-border bg-card px-3 text-sm text-foreground normal-case tracking-normal font-normal";
    let today = jamaica_today().to_string();
    let current_step = if v.stay.is_some() { 1 } else { 0 };
    let action = form_action(&v.slug, v.stay, v.guests, &v.currency);
    let quote_url = format!("/checkout/{}/quote", v.slug);
    let (check_in, check_out) = v
        .stay
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .unwrap_or_default();
    let summary_name = v.summary.name.clone();
    let summary_location = v.summary.location();
    let can_submit = v.breakdown.is_some();
    Ok(view! {
        <div class="space-y-8">
            <div class="space-y-3">
                <h1 class="font-serif text-[clamp(32px,4vw,48px)]">
                    "Confirm and book"
                </h1>
                steps(
                    labels: vec!["Dates".into(), "Your details".into(), "Confirm".into()],
                    current: current_step
                )
            </div>
            if let Some(error) = v.error.clone() {
                <div
                    id="checkout-error-banner"
                    role="alert"
                    class="rounded-lg border border-destructive p-4 text-sm text-destructive"
                >
                    <span id="checkout-error-text">(error)</span>
                </div>
            }
            <div class="grid gap-10 lg:grid-cols-[1fr_380px]">
                if v.stay.is_none() {
                    <form
                        method="get"
                        action=(action.clone())
                        class="space-y-4 rounded-[var(--radius-surface,16px)] border border-border bg-card p-6"
                    >
                        <h2 class="font-serif text-2xl">"Choose your dates"</h2>
                        <div class="grid gap-3 sm:grid-cols-3">
                            <label class=(label)>
                                "Check in"
                                <input
                                    id="checkout-check-in"
                                    type="text"
                                    data-date-picker=""
                                    placeholder="yyyy-mm-dd"
                                    pattern="\\d{4}-\\d{2}-\\d{2}"
                                    name="check_in"
                                    min=(today.clone())
                                    required=(true)
                                    class=(input)
                                />
                            </label>
                            <label class=(label)>
                                "Check out"
                                <input
                                    id="checkout-check-out"
                                    type="text"
                                    data-date-picker=""
                                    placeholder="yyyy-mm-dd"
                                    pattern="\\d{4}-\\d{2}-\\d{2}"
                                    name="check_out"
                                    min=(today)
                                    required=(true)
                                    class=(input)
                                />
                            </label>
                            <label class=(label)>
                                "Guests"
                                <input
                                    type="number"
                                    name="guests"
                                    min="1"
                                    max=(v.max_guests.to_string())
                                    value=(v.guests.to_string())
                                    class=(input)
                                />
                            </label>
                        </div>
                        if !v.currency.is_empty() {
                            <input
                                type="hidden"
                                name="currency"
                                value=(v.currency.clone())
                            />
                        }
                        <button
                            type="submit"
                            class="h-11 rounded-[var(--radius-control,10px)] bg-primary px-6 text-[15px] font-medium text-primary-foreground"
                        >
                            "See price"
                        </button>
                    </form>
                } else {
                    <form
                        id="checkout-form"
                        method="post"
                        action=(action)
                        class="space-y-6 rounded-[var(--radius-surface,16px)] border border-border bg-card p-6"
                    >
                        <input type="hidden" name="check_in" value=(check_in.clone()) />
                        <input
                            type="hidden"
                            name="check_out"
                            value=(check_out.clone())
                        />
                        <input
                            type="hidden"
                            name="guests"
                            value=(v.guests.to_string())
                        />
                        <input
                            type="hidden"
                            name="currency"
                            value=(v.currency.clone())
                        />
                        if let Some(enquiry) = v.enquiry_id {
                            <input
                                type="hidden"
                                name="enquiry_id"
                                value=(enquiry.to_string())
                            />
                        }
                        <h2 class="font-serif text-2xl">"Your details"</h2>
                        <div class="grid gap-4 sm:grid-cols-2">
                            <label class=(label) for="guest-first-name">
                                "First name"
                                <input
                                    id="guest-first-name"
                                    name="first_name"
                                    required=(true)
                                    autocomplete="given-name"
                                    value=(v.first_name.clone())
                                    class=(input)
                                />
                            </label>
                            <label class=(label) for="guest-last-name">
                                "Last name"
                                <input
                                    id="guest-last-name"
                                    name="last_name"
                                    required=(true)
                                    autocomplete="family-name"
                                    value=(v.last_name.clone())
                                    class=(input)
                                />
                            </label>
                            <label class=(label) for="guest-email">
                                "Email"
                                <input
                                    id="guest-email"
                                    name="email"
                                    type="email"
                                    required=(true)
                                    autocomplete="email"
                                    value=(v.email.clone())
                                    class=(input)
                                />
                            </label>
                            <label class=(label) for="guest-phone">
                                "Phone"
                                <input
                                    id="guest-phone"
                                    name="phone"
                                    type="tel"
                                    autocomplete="tel"
                                    value=(v.phone.clone())
                                    class=(input)
                                />
                            </label>
                        </div>
                        <label class=(label) for="guest-arrival-time">
                            "Estimated arrival"
                            <select
                                id="guest-arrival-time"
                                name="arrival_time"
                                class=(input)
                            >
                                for t in ARRIVAL_TIMES {
                                    <option value=(t) selected=(v.arrival_time == t)>
                                        (t)
                                    </option>
                                }
                            </select>
                        </label>
                        if !v.addons.is_empty() {
                            <fieldset
                                id="checkout-addons-selector"
                                class="space-y-4 rounded-xl border border-border p-4"
                            >
                                <legend
                                    class="px-1 text-xs font-semibold tracking-wide text-muted-foreground uppercase"
                                >
                                    "Add-on Services (Optional)"
                                </legend>
                                for addon in v.addons {
                                    <div
                                        id=(format!("checkout-addon-row-{}", addon.id))
                                        class="space-y-3 rounded-lg border border-border p-4"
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
                                            class="flex flex-wrap items-start justify-between gap-3"
                                        >
                                            <label
                                                for=(format!("addon-select-{}", addon.id))
                                                class="flex cursor-pointer items-start gap-3"
                                            >
                                                <input
                                                    id=(format!("addon-select-{}", addon.id))
                                                    type="checkbox"
                                                    name=(format!("addon_selected_{}", addon.id))
                                                    value="on"
                                                    checked=(addon.selected)
                                                    hx-post=(quote_url.clone())
                                                    hx-trigger="change delay:300ms"
                                                    hx-include="#checkout-form"
                                                    hx-target="#checkout-quote-summary"
                                                    hx-swap="outerHTML"
                                                    class="mt-1 size-4 rounded border-border"
                                                />
                                                <span class="space-y-0.5">
                                                    <span class="block text-sm font-medium text-foreground">
                                                        (addon.name.clone())
                                                    </span>
                                                    if !addon.description.is_empty() {
                                                        <span class="block text-xs text-muted-foreground">
                                                            (addon.description.clone())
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
                                                        "Quote on request"
                                                    </span>
                                                } else {
                                                    <span class="text-sm font-medium tabular-nums">
                                                        (addon.price_display.clone())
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
                                                for=(format!("addon-qty-{}", addon.id))
                                            >
                                                (format!(
                                                    "Quantity ({}–{})",
                                                    addon.min_quantity,
                                                    addon.max_quantity,
                                                ))
                                                <input
                                                    id=(format!("addon-qty-{}", addon.id))
                                                    type="number"
                                                    name=(format!("addon_qty_{}", addon.id))
                                                    min=(addon.min_quantity.to_string())
                                                    max=(addon.max_quantity.to_string())
                                                    value=(addon.quantity.to_string())
                                                    hx-post=(quote_url.clone())
                                                    hx-trigger="input changed delay:300ms, change delay:300ms"
                                                    hx-include="#checkout-form"
                                                    hx-target="#checkout-quote-summary"
                                                    hx-swap="outerHTML"
                                                    class=(input)
                                                />
                                            </label>
                                            if addon.date_mode != AddonDateMode::None {
                                                <label
                                                    class=(label)
                                                    for=(format!("addon-date-{}", addon.id))
                                                >
                                                    (if addon.date_mode == AddonDateMode::Required {
                                                        "Service date (required)"
                                                    } else {
                                                        "Service date (optional)"
                                                    })
                                                    <input
                                                        id=(format!("addon-date-{}", addon.id))
                                                        type="text"
                                                        data-date-picker=""
                                                        placeholder="yyyy-mm-dd"
                                                        pattern="\\d{4}-\\d{2}-\\d{2}"
                                                        name=(format!("addon_date_{}", addon.id))
                                                        min=(check_in.clone())
                                                        max=(check_out.clone())
                                                        required=(addon.selected
                                                            && addon.date_mode == AddonDateMode::Required)
                                                        aria-required=((addon.date_mode == AddonDateMode::Required).then_some(
                                                            "true",
                                                        ))
                                                        value=(addon.service_date.clone())
                                                        hx-post=(quote_url.clone())
                                                        hx-trigger="change delay:300ms"
                                                        hx-include="#checkout-form"
                                                        hx-target="#checkout-quote-summary"
                                                        hx-swap="outerHTML"
                                                        class=(input)
                                                    />
                                                </label>
                                            }
                                        </div>
                                        <label
                                            class=(label)
                                            for=(format!("addon-note-{}", addon.id))
                                        >
                                            (addon.note_prompt.clone())
                                            <input
                                                id=(format!("addon-note-{}", addon.id))
                                                type="text"
                                                name=(format!("addon_note_{}", addon.id))
                                                maxlength="500"
                                                data-addon-note=""
                                                value=(addon.guest_note.clone())
                                                class=(input)
                                            />
                                        </label>
                                    </div>
                                }
                            </fieldset>
                        }
                        <div class="space-y-2">
                            <label class=(label) for="checkout-promo-code">
                                "Promo code"
                            </label>
                            <div class="flex gap-2">
                                <input
                                    id="checkout-promo-code"
                                    name="promo_code"
                                    maxlength="64"
                                    autocomplete="off"
                                    value=(v.promo_code.clone())
                                    class=(format!("{input} mt-0 uppercase"))
                                />
                                <button
                                    id="checkout-promo-apply"
                                    type="submit"
                                    name="intent"
                                    value="apply_promo"
                                    formnovalidate=(true)
                                    class="h-11 shrink-0 rounded-[var(--radius-control,10px)] border border-border px-4 text-sm font-medium"
                                >
                                    "Apply"
                                </button>
                                if !v.promo_code.is_empty() {
                                    <button
                                        id="checkout-promo-remove"
                                        type="submit"
                                        name="intent"
                                        value="remove_promo"
                                        formnovalidate=(true)
                                        class="h-11 shrink-0 rounded-[var(--radius-control,10px)] border border-border px-4 text-sm font-medium"
                                    >
                                        "Remove"
                                    </button>
                                }
                            </div>
                            if let Some(refusal) = v.promo_refusal.clone() {
                                <p
                                    id="checkout-promo-refusal"
                                    role="alert"
                                    class="text-sm text-destructive"
                                >
                                    (refusal)
                                </p>
                            }
                        </div>
                        <label class=(label) for="guest-message">
                            "Message to your host (optional)"
                            <textarea
                                id="guest-message"
                                name="message_to_host"
                                rows="3"
                                maxlength="2000"
                                class=(format!("{input} h-auto py-2"))
                            >
                                (v.message.clone())
                            </textarea>
                        </label>
                        checkout_mode_and_actions(
                            mode: v.mode,
                            has_quote_on_request: v.has_quote_on_request,
                            no_quote: v.no_quote.clone(),
                            can_submit: can_submit,
                            oob: false
                        )
                    </form>
                }
                checkout_quote_summary(
                    summary_name: summary_name,
                    summary_location: summary_location,
                    stay: v.stay,
                    guests: v.guests,
                    breakdown: v.breakdown
                )
            </div>
        </div>
    })
}

async fn load(cx: &Cx, slug: &str, currency: Option<&str>) -> Result<ListingDetails> {
    get_api_client(cx)
        .get_listing_by_id(slug, currency)
        .await
        .ok()
        .filter(|details| details.listing.is_active)
        .ok_or_else(|| not_found().into())
}

async fn resolve_checkout_addon_fx(
    cx: &Cx,
    slug: &str,
    details: &ListingDetails,
    currency: &str,
) -> (String, Option<Decimal>) {
    let fallback_currency = details.listing.base_currency.clone();
    if currency.is_empty() {
        return (fallback_currency, Some(Decimal::ONE));
    }
    let has_fixed_addons = details
        .addons
        .iter()
        .any(|a| a.is_active && !a.pricing_unit.is_quote_on_request() && a.unit_price.is_some());
    if !has_fixed_addons {
        return (currency.to_string(), Some(Decimal::ONE));
    }
    let Ok(base_details) = get_api_client(cx).get_listing_by_id(slug, None).await else {
        return (fallback_currency, None);
    };
    if base_details
        .listing
        .base_currency
        .eq_ignore_ascii_case(currency)
    {
        return (currency.to_string(), Some(Decimal::ONE));
    }
    match (
        base_details.listing.price_per_night,
        details.listing.price_per_night,
    ) {
        (Some(base_ppn), Some(conv_ppn))
            if base_ppn > Decimal::ZERO && conv_ppn > Decimal::ZERO =>
        {
            (currency.to_string(), Some(conv_ppn / base_ppn))
        }
        _ => (base_details.listing.base_currency, Some(Decimal::ONE)),
    }
}

fn valid_stay(
    check_in: Option<NaiveDate>,
    check_out: Option<NaiveDate>,
) -> Option<(NaiveDate, NaiveDate)> {
    match (check_in, check_out) {
        (Some(a), Some(b)) if b > a && a >= jamaica_today() => Some((a, b)),
        _ => None,
    }
}

struct CheckoutStayContext<'a> {
    details: &'a ListingDetails,
    guest: &'a GuestSession,
    stay: Option<(NaiveDate, NaiveDate)>,
    guests: u32,
    currency: &'a str,
    selected_addons: &'a [SelectedAddonInput],
}

async fn quote_checkout(
    cx: &Cx,
    ctx: &CheckoutStayContext<'_>,
    promo_code: &str,
) -> (Option<GuestStayQuote>, Option<String>, Option<String>) {
    let max_guests = u32::try_from(ctx.details.listing.max_guests.max(1)).unwrap_or(1);
    let quoted = match ctx.stay {
        Some((check_in, check_out)) => {
            let fixed_addons =
                fixed_price_selected_addons(ctx.selected_addons, &ctx.details.addons);
            let pending_names = quote_on_request_names(ctx.selected_addons, &ctx.details.addons);
            let request = StayQuoteRequest {
                listing_id: ctx.details.listing.id,
                check_in,
                check_out,
                guests: ctx.guests.clamp(1, max_guests),
                currency: (!ctx.currency.is_empty()).then(|| ctx.currency.to_string()),
                promo_code: Some(promo_code.to_string()).filter(|code| !code.trim().is_empty()),
                addons: fixed_addons,
            };
            let quote = match service_token(cx, ctx.guest) {
                Ok(token) => signed_in_quote_with_addons(cx, &token, &request, pending_names).await,
                Err(e) => {
                    tracing::error!(guest_id = %ctx.guest.user_id, error = ?e, "no checkout quote: could not mint the guest's API token");
                    Err(NoQuote::Failed)
                }
            };
            Some(quote)
        }
        None => None,
    };
    match quoted {
        Some(Ok((breakdown, refusal))) => (Some(breakdown), refusal, None),
        Some(Err(why)) => (None, None, Some(why.message())),
        None => (None, None, None),
    }
}

async fn build_view(
    cx: &Cx,
    ctx: &CheckoutStayContext<'_>,
    promo_code: String,
    fields: &BTreeMap<String, String>,
) -> CheckoutView {
    let (first_name, last_name) = split_name(&ctx.guest.name);
    let max_guests = u32::try_from(ctx.details.listing.max_guests.max(1)).unwrap_or(1);
    let has_quote_req = has_quote_on_request(ctx.selected_addons, &ctx.details.addons);
    let (addon_currency, addon_fx_rate) =
        resolve_checkout_addon_fx(cx, &ctx.details.listing.slug, ctx.details, ctx.currency).await;
    let addon_rows = build_addon_rows(&ctx.details.addons, fields, &addon_currency, addon_fx_rate);
    let (breakdown, promo_refusal, no_quote) = quote_checkout(cx, ctx, &promo_code).await;
    CheckoutView {
        summary: ListingSummary::from(&ctx.details.listing),
        slug: ctx.details.listing.slug.clone(),
        max_guests,
        stay: ctx.stay,
        guests: ctx.guests.clamp(1, max_guests),
        currency: ctx.currency.to_string(),
        breakdown,
        no_quote,
        first_name,
        last_name,
        email: ctx.guest.email.clone(),
        phone: String::default(),
        arrival_time: ARRIVAL_TIMES
            .first()
            .copied()
            .unwrap_or_default()
            .to_string(),
        message: String::default(),
        error: None,
        promo_code,
        promo_refusal,
        mode: ctx.details.listing.booking_mode,
        enquiry_id: None,
        addons: addon_rows,
        has_quote_on_request: has_quote_req,
    }
}

/// Checkout. Signed-in guests only; without dates it asks for them first.
#[page("/checkout/{slug}")]
pub async fn checkout_page(cx: &Cx) -> Result<impl View> {
    let slug: &str = slug(cx);
    let guest = require_guest(cx).await.map_err(|e| guard_failure(cx, e))?;
    let currency = display_currency(cx).await.unwrap_or_default();
    let details = load(
        cx,
        slug,
        (!currency.is_empty()).then_some(currency.as_str()),
    )
    .await?;
    let q = parse_query_params::<StayQuery>(cx).unwrap_or_default();
    let stay = valid_stay(q.check_in, q.check_out);
    let empty_fields = BTreeMap::new();
    let ctx = CheckoutStayContext {
        details: &details,
        guest: &guest,
        stay,
        guests: guests_or_default(q.guests),
        currency: &currency,
        selected_addons: &[],
    };
    let mut view_data = build_view(cx, &ctx, String::default(), &empty_fields).await;
    view_data.enquiry_id = q.enquiry_id;
    Ok(view! { checkout_view(v: view_data) })
}

/// Live HTMX quote refresh triggered (debounced 300ms) when add-on selection,
/// quantity, or service date inputs change (explicitly excluding `guest_note`).
#[page(POST "/checkout/{slug}/quote")]
pub async fn checkout_quote(
    cx: &Cx,
    /// Current checkout form fields for re-quoting.
    Form(form): Form<CheckoutForm>,
) -> Result<impl View> {
    let slug: &str = slug(cx);
    let guest = require_guest(cx).await.map_err(|e| guard_failure(cx, e))?;
    let currency = if active_currency_codes(cx).await.contains(&form.currency) {
        form.currency.clone()
    } else {
        String::default()
    };
    let details = load(
        cx,
        slug,
        (!currency.is_empty()).then_some(currency.as_str()),
    )
    .await?;
    let stay = valid_stay(Some(form.check_in), Some(form.check_out));
    let selected_addons = parse_selected_addons(&form.fields, &details.addons);
    let has_quote_req = has_quote_on_request(&selected_addons, &details.addons);
    let max_guests = u32::try_from(details.listing.max_guests.max(1)).unwrap_or(1);
    let ctx = CheckoutStayContext {
        details: &details,
        guest: &guest,
        stay,
        guests: form.guests,
        currency: &currency,
        selected_addons: &selected_addons,
    };
    let (breakdown, _promo_refusal, no_quote) =
        quote_checkout(cx, &ctx, form.promo_code.trim()).await;
    let can_submit = breakdown.is_some();
    let summary = ListingSummary::from(&details.listing);
    let summary_location = summary.location();
    let mode = details.listing.booking_mode;
    Ok(view! {
        checkout_quote_summary(
            summary_name: summary.name,
            summary_location: summary_location,
            stay: stay,
            guests: form.guests.clamp(1, max_guests),
            breakdown: breakdown
        )
        checkout_mode_and_actions(
            mode: mode,
            has_quote_on_request: has_quote_req,
            no_quote: no_quote,
            can_submit: can_submit,
            oob: true
        )
    })
}

/// Places the booking hold (or Request-to-Book when `intent == "request"` or
/// any `quote_on_request` add-on is selected) for the signed-in guest.
#[page(POST "/checkout/{slug}")]
pub async fn checkout_submit(
    cx: &Cx,
    /// The submitted checkout form.
    Form(form): Form<CheckoutForm>,
) -> Result<impl View> {
    let slug: &str = slug(cx);
    let guest = match require_guest(cx).await {
        Ok(guest) => guest,
        Err(GuardError::Unauthenticated) => {
            let back = checkout_url(
                slug,
                form.check_in,
                form.check_out,
                form.guests,
                &form.currency,
            );
            return Err(see_other(login_redirect(&back)).into());
        }
        Err(e) => return Err(guard_failure(cx, e)),
    };
    let currency = if active_currency_codes(cx).await.contains(&form.currency) {
        form.currency.clone()
    } else {
        String::default()
    };
    let details = load(
        cx,
        slug,
        (!currency.is_empty()).then_some(currency.as_str()),
    )
    .await?;
    let stay = valid_stay(Some(form.check_in), Some(form.check_out));
    let promo_code = if form.intent == "remove_promo" {
        String::default()
    } else {
        form.promo_code.trim().to_string()
    };
    let selected_addons = parse_selected_addons(&form.fields, &details.addons);
    let has_quote_req = has_quote_on_request(&selected_addons, &details.addons);
    let ctx = CheckoutStayContext {
        details: &details,
        guest: &guest,
        stay,
        guests: form.guests,
        currency: &currency,
        selected_addons: &selected_addons,
    };
    let mut view_data = build_view(cx, &ctx, promo_code, &form.fields).await;
    view_data.first_name = form.first_name.clone();
    view_data.last_name = form.last_name.clone();
    view_data.email = form.email.clone();
    view_data.phone = form.phone.clone();
    view_data.arrival_time = form.arrival_time.clone();
    view_data.message = form.message_to_host.clone();
    view_data.enquiry_id = form.enquiry_id;

    // Applying or removing a code only reprices the page. Selecting any
    // `quote_on_request` add-on routes into Request-to-Book automatically,
    // even if `listing.booking_mode == BookingMode::Instant`.
    let repricing = form.intent == "apply_promo" || form.intent == "remove_promo";
    if !repricing && (form.intent == "request" || has_quote_req) {
        match place_request(cx, &ctx, &form, view_data.max_guests).await {
            Ok(id) => return Err(see_other(format!("/requests/{id}")).into()),
            Err(message) => view_data.error = Some(message),
        }
    } else if !repricing && form.intent.is_empty() {
        match place_booking(cx, &ctx, &form, view_data.max_guests).await {
            Ok(()) => return Err(see_other("/bookings?new_booking=true").into()),
            Err(message) => view_data.error = Some(message),
        }
    }
    Ok(view! { checkout_view(v: view_data) })
}

/// Validates add-on selections locally (quantity, date bounds, required date,
/// note length) without overriding server-side `expected_unit_price` /
/// `expected_is_taxable` drift checks.
fn validate_client_addons(
    selected: &[SelectedAddonInput],
    available: &[ListingAddonDto],
    check_in: NaiveDate,
    check_out: NaiveDate,
    allow_quote_on_request: bool,
) -> std::result::Result<(), String> {
    if selected.is_empty() {
        return Ok(());
    }
    let without_drift: Vec<SelectedAddonInput> = selected
        .iter()
        .map(|s| SelectedAddonInput {
            expected_unit_price: None,
            expected_is_taxable: None,
            ..s.clone()
        })
        .collect();
    validate_selected_addons(
        &without_drift,
        available,
        check_in,
        check_out,
        allow_quote_on_request,
    )
    .map(|_| ())
    .map_err(|e| addon_validation_message(&e))
}

/// Validates the stay and asks `booking_api` for a hold. `Err` carries the
/// message to show the guest.
async fn place_booking(
    cx: &Cx,
    ctx: &CheckoutStayContext<'_>,
    form: &CheckoutForm,
    max_guests: u32,
) -> std::result::Result<(), String> {
    let (check_in, check_out) = ctx.stay.ok_or_else(|| {
        "Please choose valid dates: check-out must be after check-in, starting today or later."
            .to_string()
    })?;
    if form.guests == 0 || form.guests > max_guests {
        return Err(format!("This stay allows 1 to {max_guests} guests."));
    }
    validate_client_addons(
        ctx.selected_addons,
        &ctx.details.addons,
        check_in,
        check_out,
        false,
    )?;
    let request = NewBookingRequest {
        guest_id: ctx.guest.user_id,
        listing_id: ctx.details.listing.id,
        check_in,
        check_out,
        num_adults: form.guests,
        num_children: 0,
        num_infants: 0,
        num_pets: 0,
        message_to_host: Some(form.message_to_host.trim().to_string()).filter(|m| !m.is_empty()),
        estimated_arrival_time: ARRIVAL_TIMES
            .contains(&form.arrival_time.as_str())
            .then(|| form.arrival_time.clone()),
        is_business_trip: false,
        business_company_name: None,
        business_tax_id: None,
        currency: if ctx.currency.is_empty() {
            ctx.details.listing.base_currency.clone()
        } else {
            ctx.currency.to_string()
        },
        agreed_cancellation_policy: "Flexible".to_string(),
        promo_code: Some(form.promo_code.trim().to_string()).filter(|code| !code.is_empty()),
        addons: ctx.selected_addons.to_vec(),
    };
    let token = service_token(cx, ctx.guest).map_err(|_| {
        tracing::error!(guest_id = %ctx.guest.user_id, "booking not placed: could not mint the guest's API token");
        "We couldn't place your booking. Please try again.".to_string()
    })?;
    match get_api_client(cx).create_booking_as(&token, &request).await {
        Ok(booking) => {
            tracing::info!(booking_id = %booking.id, "booking hold placed");
            Ok(())
        }
        Err(e) => {
            tracing::info!("booking rejected: {e}");
            Err(user_call_error_message(&e, max_guests, false))
        }
    }
}

/// Sends a request to book for the signed-in guest. `Err` carries the
/// message to show; `Ok` is the new request's id.
async fn place_request(
    cx: &Cx,
    ctx: &CheckoutStayContext<'_>,
    form: &CheckoutForm,
    max_guests: u32,
) -> std::result::Result<Uuid, String> {
    let (check_in, check_out) = ctx.stay.ok_or_else(|| {
        "Please choose valid dates: check-out must be after check-in, starting today or later."
            .to_string()
    })?;
    if form.guests == 0 || form.guests > max_guests {
        return Err(format!("This stay allows 1 to {max_guests} guests."));
    }
    validate_client_addons(
        ctx.selected_addons,
        &ctx.details.addons,
        check_in,
        check_out,
        true,
    )?;
    let body = CreateBookingRequestBody {
        listing_id: ctx.details.listing.id,
        check_in,
        check_out,
        num_adults: form.guests,
        num_children: 0,
        num_infants: 0,
        num_pets: 0,
        message: Some(form.message_to_host.trim().to_string()).filter(|m| !m.is_empty()),
        estimated_arrival_time: ARRIVAL_TIMES
            .contains(&form.arrival_time.as_str())
            .then(|| form.arrival_time.clone()),
        is_business_trip: false,
        business_company_name: None,
        business_tax_id: None,
        currency: if ctx.currency.is_empty() {
            ctx.details.listing.base_currency.clone()
        } else {
            ctx.currency.to_string()
        },
        agreed_cancellation_policy: "Flexible".to_string(),
        promo_code: Some(form.promo_code.trim().to_string()).filter(|code| !code.is_empty()),
        enquiry_id: form.enquiry_id,
        addons: ctx.selected_addons.to_vec(),
    };
    let token = service_token(cx, ctx.guest).map_err(|_| {
        tracing::error!(guest_id = %ctx.guest.user_id, "request not sent: could not mint the guest's API token");
        "We couldn't send your request. Please try again.".to_string()
    })?;
    match get_api_client(cx)
        .create_booking_request(&token, &body)
        .await
    {
        Ok(request) => {
            tracing::info!(request_id = %request.id, "request to book sent");
            Ok(request.id)
        }
        Err(e) => {
            tracing::info!("request to book refused: {e}");
            Err(user_call_error_message(&e, max_guests, true))
        }
    }
}

/// What to tell the guest when `booking_api` refuses a hold. A refused promo code
/// comes first: nothing else should hide why the discount wasn't given.
fn booking_error_message(text: &str, max_guests: u32) -> String {
    // Codes come first: "unavailable" in a currency error's message would also
    // match the word check below.
    if let Some(refusal) = common::app_client::promo_refusal_in_error(text) {
        refusal.message()
    } else if let Some(msg) = addon_error_message(text) {
        msg.to_string()
    } else if text.contains("DATE_UNAVAILABLE") {
        "Those dates are no longer available. Please choose different dates.".to_string()
    } else if text.contains("BOOKING_MODE_NOT_ALLOWED") {
        "This property takes requests to book. Please send a request instead.".to_string()
    } else if text.contains("LISTING_UNAVAILABLE") {
        "This property is no longer taking bookings.".to_string()
    } else if text.contains("INVALID_STAY_DATES")
        || text.contains(common::pricing::MINIMUM_STAY_NOT_MET)
    {
        common::availability::stay_refusal_message_in_error(text)
            .unwrap_or_else(|| "Please choose valid dates.".to_string())
    } else if text.contains("CURRENCY_INACTIVE") {
        "This currency is no longer offered. Please choose another currency.".to_string()
    } else if text.contains("FX_RATE_UNAVAILABLE") {
        "We can't take payment in this currency right now. Please choose another currency."
            .to_string()
    } else if text.contains("available") || text.contains("overlap") || text.contains("conflict") {
        "Those dates are no longer available. Please choose different dates.".to_string()
    } else if text.contains("max_guests") {
        format!("This stay allows 1 to {max_guests} guests.")
    } else {
        "We couldn't place your booking. Please try again.".to_string()
    }
}

macro_rules! legacy_currency_checkout {
    ($name:ident, $path:literal, $currency:literal) => {
        /// Legacy per-currency checkout URL; redirects permanently.
        #[page($path)]
        pub async fn $name(cx: &Cx) -> Result<()> {
            let id: &str = id(cx);
            Err(redirect_permanent(format!("/checkout/{id}?currency={}", $currency)).into())
        }
    };
}

legacy_currency_checkout!(checkout_jmd, "/checkout-jmd/{id}", "JMD");
legacy_currency_checkout!(checkout_eur, "/checkout-eur/{id}", "EUR");
legacy_currency_checkout!(checkout_gbp, "/checkout-gbp/{id}", "GBP");
legacy_currency_checkout!(checkout_cad, "/checkout-cad/{id}", "CAD");

#[cfg(test)]
mod promo_tests {
    use super::*;
    use common::promo::PromoRefusal;

    #[test]
    fn each_promo_refusal_shows_its_own_message() {
        for refusal in PromoRefusal::ALL {
            if refusal == PromoRefusal::FxRateUnavailable {
                continue;
            }
            let text = format!(
                r#"Failed to create booking (422): {{"code":"{}","message":"x"}}"#,
                refusal.code()
            );
            assert_eq!(booking_error_message(&text, 4), refusal.message());
        }
    }

    #[test]
    fn other_refusals_keep_their_messages() {
        assert!(
            booking_error_message("Listing is not available", 4).contains("no longer available")
        );
        assert!(
            booking_error_message(r#"{"code":"LISTING_UNAVAILABLE"}"#, 4)
                .contains("no longer taking bookings")
        );
        assert!(booking_error_message("exceeds listing max_guests", 4).contains("1 to 4"));
        assert!(booking_error_message("FX_RATE_UNAVAILABLE", 4).contains("currency"));
        assert!(booking_error_message("boom", 4).contains("try again"));
        let short = r#"Failed to create booking (400 Bad Request): {"code":"MINIMUM_STAY_NOT_MET","message":"These dates need a stay of at least 5 nights.","required_nights":5}"#;
        assert_eq!(
            booking_error_message(short, 4),
            "These dates need a stay of at least 5 nights."
        );
    }
}

#[cfg(test)]
mod booking_error_codes {
    use super::booking_error_message;

    #[test]
    fn a_currency_problem_never_says_the_dates_are_gone() {
        let text = r#"Failed to create booking (422 Unprocessable Entity): {"code":"FX_RATE_UNAVAILABLE","message":"Foreign exchange rate unavailable for currency pair: USD -> CAD"}"#;
        let message = booking_error_message(text, 4);
        assert!(message.contains("currency"), "{message}");
        assert!(!message.contains("dates"), "{message}");
    }

    #[test]
    fn taken_dates_ask_for_other_dates() {
        let text = r#"Failed to create booking (409 Conflict): {"code":"DATE_UNAVAILABLE","message":"The requested dates are no longer available."}"#;
        assert!(booking_error_message(text, 4).contains("no longer available"));
    }

    #[test]
    fn invalid_stay_dates_show_their_own_message() {
        let text = r#"Failed to create booking (400 Bad Request): {"code":"INVALID_STAY_DATES","message":"Invalid date range: dates can't be in the past."}"#;
        assert_eq!(
            booking_error_message(text, 4),
            "Invalid date range: dates can't be in the past."
        );
    }

    #[test]
    fn an_unreadable_invalid_stay_dates_body_still_says_something_useful() {
        let message = booking_error_message("INVALID_STAY_DATES", 4);
        assert!(message.contains("valid dates"), "{message}");
    }
}

#[cfg(test)]
mod checkout_form_action {
    use super::form_action;
    use chrono::NaiveDate;

    fn day(d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2030, 8, d).unwrap_or_default()
    }

    #[test]
    fn a_valid_stay_stays_in_the_url() {
        assert_eq!(
            form_action("sea-grape", Some((day(1), day(4))), 2, "JMD"),
            "/checkout/sea-grape?check_in=2030-08-01&check_out=2030-08-04&guests=2&currency=JMD"
        );
    }

    #[test]
    fn no_stay_posts_to_the_plain_url() {
        assert_eq!(
            form_action("sea-grape", None, 2, "JMD"),
            "/checkout/sea-grape"
        );
    }

    #[test]
    fn the_currency_menu_keeps_the_stay_from_that_url() {
        let action = form_action("sea-grape", Some((day(1), day(4))), 2, "JMD");
        let query = action.split_once('?').map(|(_, q)| q).unwrap_or_default();
        let kept =
            web_ui_common::components::domain::currency_selector::search_params_from_query(query);
        assert_eq!(
            kept,
            ["check_in=2030-08-01", "check_out=2030-08-04", "guests=2"]
        );
    }
}

#[cfg(test)]
mod checkout_request {
    use super::*;
    use common::app_client::booking_requests::ApiCallError;

    #[test]
    fn checkout_request_buttons_follow_the_booking_mode() {
        let intents = |mode| {
            checkout_actions(mode)
                .into_iter()
                .map(|(intent, _)| intent)
                .collect::<Vec<_>>()
        };
        assert_eq!(intents(BookingMode::Instant), [""]);
        assert_eq!(intents(BookingMode::Request), ["request"]);
        assert_eq!(intents(BookingMode::Both), ["", "request"]);
    }

    #[test]
    fn checkout_request_refusals_become_friendly_messages() {
        let err = |code: &str| -> anyhow::Error {
            ApiCallError::from_body(409, &format!(r#"{{"code":"{code}","message":"raw"}}"#)).into()
        };
        assert_eq!(
            request_error_message(&err("REQUEST_ALREADY_LIVE"), 4),
            RequestRefusal::RequestAlreadyLive.message()
        );
        assert_eq!(
            request_error_message(&err("REQUEST_WINDOW_TOO_SHORT"), 4),
            RequestRefusal::RequestWindowTooShort.message()
        );
        assert!(request_error_message(&err("DATE_UNAVAILABLE"), 4).contains("no longer available"));
        assert_eq!(
            request_error_message(&err("PROMO_EXPIRED"), 4),
            "That promo code has expired."
        );
        assert!(request_error_message(&anyhow::anyhow!("network down"), 4).contains("try again"));
    }

    #[test]
    fn checkout_request_a_hold_refused_by_mode_says_to_request() {
        assert!(
            booking_error_message(r#"{"code":"BOOKING_MODE_NOT_ALLOWED"}"#, 4).contains("request")
        );
    }
}

#[cfg(test)]
mod checkout_addons_tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use common::addon::{AddonLineCalculation, AddonPricingUnit};
    use common::http_client::{AuthenticatedClient, TokenProvider};
    use common::models::ListingResponse;
    use rust_decimal_macros::dec;
    use std::sync::Arc;
    use topcoat::context::Cx;
    use topcoat::view::ViewExt;
    use web_client::TopcoatApiClient;
    use web_ui_common::components::domain::price_breakdown::PriceBreakdown;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap_or_default()
    }

    fn sample_listing_addon(
        id: Uuid,
        name: &str,
        unit: AddonPricingUnit,
        price: Option<Decimal>,
        date_mode: AddonDateMode,
        prompt: Option<&str>,
    ) -> ListingAddonDto {
        let now = DateTime::<Utc>::from_timestamp(1_700_000_000, 0).unwrap_or_default();
        ListingAddonDto {
            id,
            listing_id: Uuid::now_v7(),
            catalogue_id: None,
            name: name.to_string(),
            description: format!("Service: {name}"),
            pricing_unit: unit,
            unit_price: price,
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 4,
            date_mode,
            note_prompt: prompt.map(str::to_string),
            is_active: true,
            sort_order: 0,
            created_at: now,
            updated_at: now,
        }
    }

    fn sample_listing(booking_mode: BookingMode) -> ListingResponse {
        let json = serde_json::json!({
            "id": "0190a0a0-0000-7000-8000-000000000001",
            "user_id": "0190a0a0-0000-7000-8000-000000000002",
            "name": "Sea Grape",
            "listing_structure": "Villa",
            "country": "Jamaica",
            "city": "Ocho Rios",
            "price_per_night": "200.00",
            "is_active": true,
            "added_at": "2026-01-01T00:00:00Z",
            "max_guests": 6,
            "bedrooms": 3,
            "beds": 3,
            "full_bathrooms": 2,
            "half_bathrooms": 0,
            "base_currency": "USD",
            "slug": "sea-grape",
            "minimum_stay": 2,
            "days_between_bookings": 0,
            "booking_mode": booking_mode
        });
        match serde_json::from_value(json) {
            Ok(l) => l,
            Err(e) => panic!("listing fixture: {e}"),
        }
    }

    #[test]
    fn quote_on_request_addon_forces_request_to_book_even_on_instant_listing() {
        assert_eq!(
            effective_checkout_actions(BookingMode::Instant, false),
            vec![("", "Confirm reservation")]
        );
        assert_eq!(
            effective_checkout_actions(BookingMode::Instant, true),
            vec![("request", "Send request to book")]
        );
        assert_eq!(
            effective_checkout_actions(BookingMode::Both, true),
            vec![("request", "Send request to book")]
        );
    }

    #[tokio::test]
    async fn checkout_view_renders_addon_controls_300ms_debounce_excluding_note_and_drift_fields()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let fixed_id = Uuid::now_v7();
        let quote_id = Uuid::now_v7();
        let addons = vec![
            sample_listing_addon(
                fixed_id,
                "Airport Transfer",
                AddonPricingUnit::PerTrip,
                Some(dec!(120.00)),
                AddonDateMode::Required,
                Some("Flight number & <arrival>"),
            ),
            sample_listing_addon(
                quote_id,
                "Private Chef",
                AddonPricingUnit::QuoteOnRequest,
                None,
                AddonDateMode::Optional,
                Some("Dietary notes"),
            ),
        ];

        let mut fields = BTreeMap::new();
        fields.insert(format!("addon_selected_{fixed_id}"), "on".to_string());
        fields.insert(format!("addon_qty_{fixed_id}"), "2".to_string());
        fields.insert(format!("addon_date_{fixed_id}"), "2030-08-02".to_string());
        fields.insert(
            format!("addon_note_{fixed_id}"),
            r#"Say "hi" & <script>"#.to_string(),
        );
        fields.insert(format!("addon_selected_{quote_id}"), "on".to_string());

        let rows = build_addon_rows(&addons, &fields, "USD", Some(Decimal::ONE));
        let listing = sample_listing(BookingMode::Instant);
        let check_in = day(2030, 8, 1);
        let check_out = day(2030, 8, 5);
        let breakdown = GuestStayQuote {
            breakdown: PriceBreakdown {
                nights: 4,
                effective_nightly_rate: dec!(200.00),
                subtotal: dec!(800.00),
                discount_amount: None,
                promo_code: Some("SAVE10".to_string()),
                promo_discount: Some(dec!(80.00)),
                cleaning_fee: None,
                damage_deposit: None,
                platform_fee: Some(dec!(36.00)),
                tax_amount: dec!(144.00),
                total_amount: dec!(1140.00),
                currency: "USD".to_string(),
            },
            addons_subtotal: dec!(240.00),
            addons: vec![AddonLineCalculation {
                listing_addon_id: fixed_id,
                catalogue_id: None,
                name: "Airport Transfer".to_string(),
                pricing_unit: AddonPricingUnit::PerTrip,
                unit_price_listing: dec!(120.00),
                unit_price_payment: dec!(120.00),
                quantity: 2,
                nights: 4,
                guests: 2,
                service_date: Some(day(2030, 8, 2)),
                guest_note: None,
                is_taxable: true,
                line_subtotal: dec!(240.00),
                line_tax: dec!(36.00),
            }],
            pending_quote_addons: vec!["Private Chef".to_string()],
        };

        let view_data = CheckoutView {
            summary: ListingSummary::from(&listing),
            slug: "sea-grape".to_string(),
            max_guests: 6,
            stay: Some((check_in, check_out)),
            guests: 2,
            currency: "USD".to_string(),
            breakdown: Some(breakdown),
            no_quote: None,
            first_name: "Ada".to_string(),
            last_name: "Lovelace".to_string(),
            email: "ada@example.com".to_string(),
            phone: String::default(),
            arrival_time: ARRIVAL_TIMES[0].to_string(),
            message: String::default(),
            error: None,
            promo_code: "SAVE10".to_string(),
            promo_refusal: None,
            mode: BookingMode::Instant,
            enquiry_id: None,
            addons: rows,
            has_quote_on_request: true,
        };

        let cx = &Cx::default();
        let html = view! { checkout_view(v: view_data) }
            .first()
            .await
            .map_err(|e| format!("render failed: {e}"))?
            .render(cx);

        // Interactive controls & bounds
        assert!(
            html.contains(&format!(r#"id="addon-select-{fixed_id}""#)),
            "{html}"
        );
        assert!(
            html.contains(&format!(r#"id="addon-qty-{fixed_id}""#)),
            "{html}"
        );
        assert!(html.contains(r#"min="1" max="4""#), "{html}");
        assert!(
            html.contains(&format!(r#"id="addon-date-{fixed_id}""#)),
            "{html}"
        );
        assert!(
            html.contains(r#"min="2030-08-01" max="2030-08-05""#),
            "{html}"
        );
        assert!(html.contains("required"), "{html}");
        assert!(html.contains(r#"maxlength="500""#), "{html}");

        // 300ms debounce on selection/qty/date, and note input excluded from hx-post/hx-trigger
        assert!(
            html.contains(r#"hx-post="/checkout/sea-grape/quote""#),
            "{html}"
        );
        assert!(html.contains("delay:300ms"), "{html}");
        let note_input_marker = format!(r#"id="addon-note-{fixed_id}""#);
        let note_idx = html.find(&note_input_marker).ok_or("missing note input")?;
        let note_tag_end = html[note_idx..].find('>').ok_or("missing tag end")?;
        let note_tag = &html[note_idx..note_idx + note_tag_end];
        assert!(!note_tag.contains("hx-post"), "{note_tag}");
        assert!(!note_tag.contains("hx-trigger"), "{note_tag}");
        assert!(note_tag.contains("data-addon-note"), "{note_tag}");

        // Drift detection hidden inputs for fixed-price add-on, none for quote_on_request
        assert!(
            html.contains(&format!(
                r#"name="addon_expected_price_{fixed_id}" value="120.00""#
            )),
            "{html}"
        );
        assert!(
            html.contains(&format!(
                r#"name="addon_expected_taxable_{fixed_id}" value="true""#
            )),
            "{html}"
        );
        assert!(
            !html.contains(&format!("addon_expected_price_{quote_id}")),
            "{html}"
        );

        // QuoteOnRequest routing notice & Request-to-Book CTA on Instant listing
        assert!(
            html.contains("Host quote required before payment"),
            "{html}"
        );
        assert!(html.contains("Send request to book"), "{html}");
        assert!(!html.contains("Confirm reservation"), "{html}");

        // Breakdown + HTML escaping
        assert!(html.contains("breakdown-addons-subtotal"), "{html}");
        assert!(
            html.contains("Flight number &amp; &lt;arrival&gt;"),
            "{html}"
        );
        assert!(
            html.contains(r#"value="Say &quot;hi&quot; &amp; <script>""#),
            "{html}"
        );
        assert!(!html.contains(r#"value="Say "hi""#), "{html}");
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
    async fn place_request_routes_quote_on_request_addon_to_booking_requests_api()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let server = MockServer::start().await;
        let addon_id = Uuid::now_v7();
        let req_id = Uuid::now_v7();
        let listing = sample_listing(BookingMode::Instant);
        let details = ListingDetails {
            listing: listing.clone(),
            images: Vec::new(),
            host_name: None,
            rating_summary: None,
            addons: vec![sample_listing_addon(
                addon_id,
                "Private Chef",
                AddonPricingUnit::QuoteOnRequest,
                None,
                AddonDateMode::Optional,
                None,
            )],
        };

        Mock::given(method("POST"))
            .and(path("/api/v1/booking-requests"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "id": req_id,
                "conversation_id": Uuid::now_v7(),
                "listing_id": listing.id,
                "guest_id": Uuid::now_v7(),
                "enquiry_id": null,
                "origin": "guest_request",
                "status": "open",
                "check_in": "2030-08-01",
                "check_out": "2030-08-05",
                "guests": 2,
                "requested_price": {
                    "currency": "USD",
                    "nights": 4,
                    "nightly_rate": "200.00",
                    "subtotal": "800.00",
                    "stay_discount": "0.00",
                    "promo_discount": "0.00",
                    "cleaning_fee": "0.00",
                    "addons_subtotal": "0.00",
                    "addons": [],
                    "tax": "120.00",
                    "platform_fee": "40.00",
                    "damage_deposit": "0.00",
                    "total": "960.00"
                },
                "promo_applied": false,
                "quote": null,
                "expires_at": "2030-07-02T00:00:00Z",
                "first_response_at": null,
                "decline_reason": null,
                "decline_note": null,
                "booking_id": null,
                "requested_addons": [],
                "created_at": "2030-07-01T00:00:00Z"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let api = TopcoatApiClient::new(
            AuthenticatedClient::with_token_provider(Arc::new(DummyToken)),
            server.uri(),
            server.uri(),
            server.uri(),
        );
        let jwt = web_client::jwt::ServiceJwt::from_secret("test-secret-key-for-unit-tests-1234")?;
        let cx = Cx::default().with(api).with(jwt);
        let guest = GuestSession {
            user_id: Uuid::now_v7(),
            email: "guest@example.com".to_string(),
            name: "Guest User".to_string(),
        };
        let mut fields = BTreeMap::new();
        fields.insert(format!("addon_selected_{addon_id}"), "on".to_string());
        fields.insert(format!("addon_qty_{addon_id}"), "1".to_string());
        let selected = parse_selected_addons(&fields, &details.addons);
        assert!(has_quote_on_request(&selected, &details.addons));

        let form = CheckoutForm {
            check_in: day(2030, 8, 1),
            check_out: day(2030, 8, 5),
            guests: 2,
            currency: "USD".to_string(),
            first_name: "Guest".to_string(),
            last_name: "User".to_string(),
            email: "guest@example.com".to_string(),
            phone: String::default(),
            arrival_time: ARRIVAL_TIMES[0].to_string(),
            message_to_host: String::default(),
            promo_code: String::default(),
            intent: String::default(),
            enquiry_id: None,
            fields,
        };
        let ctx = CheckoutStayContext {
            details: &details,
            guest: &guest,
            stay: Some((day(2030, 8, 1), day(2030, 8, 5))),
            guests: 2,
            currency: "USD",
            selected_addons: &selected,
        };
        let created_id = place_request(&cx, &ctx, &form, 6)
            .await
            .map_err(|e| format!("expected request creation to succeed: {e}"))?;
        assert_eq!(created_id, req_id);
        Ok(())
    }
}
