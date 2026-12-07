//! Shared listing detail presentation helpers, map, and booking/preview CTAs
//! used by both `web_ui_guest` and `web_ui_admin`'s listing preview.

use std::collections::HashMap;

use common::addon::{AddonPricingUnit, ListingAddonDto};
use common::booking_request::BookingMode;
use common::listing_details::{
    CuratedTestimonial, Ribbon, ServiceAddon, StructuredListingDetails, SuiteItem,
    amenity_groups_for, drive_time, photo_label,
};
use common::location::LocationPrecision;
use common::models::{ListingDetails, ListingImageResponse, ListingResponse, ReviewResponse};
use common::query::urlencode;
use rust_decimal::Decimal;
use topcoat::context::Cx;
use topcoat::{
    Result,
    view::{View, ViewExt, attributes, component, view},
};

use crate::components::amenity_group::{amenity_groups, check_list};
use crate::components::date_range_calendar::{CalendarProps, date_range_calendar};
use crate::components::domain::listing_card::ListingSummary;
use crate::components::domain::price_breakdown::{NoQuote, PriceBreakdown, price_breakdown};
use crate::components::domain::responsive_image::{responsive_image, variant_srcset, variant_url};
use crate::components::highlights_ribbon::highlights_ribbon;
use crate::components::listing_hero::listing_hero;
use crate::components::map::{MapKind, MapPoint, map_container};
use crate::components::section_nav::{PILL, PILL_SM, section_nav};
use crate::components::star_rating::star_rating;
use crate::components::suite_card::{SuiteCardPhoto, suites_grid};
use crate::l10n::money::{MoneyStyle, format_money};
use crate::l10n::{active_or_en, plain, t};
use crate::map_config::map_config;
use chrono::{Datelike, NaiveDate};
use common::early_bird::{EarlyBirdKind, EarlyBirdOffer};

/// Maximum gallery tiles shown in the hero grid.
pub const GALLERY_TILES: usize = 5;

/// Most guestbook quotes shown.
pub const GUESTBOOK_SHOWN: usize = 4;

/// Controls whether booking and enquiry actions link to live checkout/enquiry
/// routes (`Live`) or render as disabled buttons (`Preview`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CtaMode {
    /// Guest portal mode with active checkout and enquiry links.
    Live {
        /// Checkout URL (with selected dates/guests/currency when present).
        checkout_href: String,
        /// Enquiry URL (with selected dates/guests when present).
        enquire_href: String,
    },
    /// Admin preview mode: booking and enquiry actions are disabled.
    Preview,
}

impl CtaMode {
    /// Returns `true` when in admin preview mode.
    pub fn is_preview(&self) -> bool {
        matches!(self, Self::Preview)
    }

    /// Returns the enquiry href in `Live` mode, or `None` in `Preview` mode.
    pub fn enquire_href(&self) -> Option<&str> {
        match self {
            Self::Live { enquire_href, .. } => Some(enquire_href.as_str()),
            Self::Preview => None,
        }
    }
}

/// Result of quoting the currently selected stay dates, if any.
pub type StayQuote = Option<std::result::Result<PriceBreakdown, NoQuote>>;

/// The booking card's call to action for a listing's booking mode: the main
/// button's label and the note under it.
pub fn booking_cta(cx: &Cx, mode: BookingMode) -> (String, String) {
    let (label, note) = match mode {
        BookingMode::Instant => (t!(detail_cta_reserve), t!(detail_cta_instant_note)),
        BookingMode::Request => (t!(detail_cta_request), t!(detail_cta_request_note)),
        BookingMode::Both => (t!(detail_cta_reserve), t!(detail_cta_both_note)),
    };
    (plain(cx, label), plain(cx, note))
}

/// Renders the `#quote` fragment inner body: price breakdown, refusal, prompt,
/// or `"Rate not set"`, plus `#listing-book-cta` and `#listing-enquire-cta`.
#[component]
pub async fn quote_panel(
    cx: &Cx,
    /// Listing slug for `data-listing`.
    slug: String,
    /// Quoted stay breakdown or refusal, if dates were evaluated.
    quote: StayQuote,
    /// Instant vs. request booking mode.
    mode: BookingMode,
    /// Live links vs. disabled preview buttons.
    cta_mode: CtaMode,
    /// True when `listing.price_per_night` is `None` (draft without rate).
    rate_unset: bool,
) -> Result<impl View> {
    let (label, note) = booking_cta(cx, mode);
    let (breakdown, no_quote) = match quote {
        Some(Ok(b)) => (Some(b), None),
        Some(Err(why)) => (None, Some(why.message(cx))),
        None => (None, None),
    };
    Ok(view! {
        if rate_unset {
            <p id="quote-rate-unset" class="text-sm text-muted-foreground">
                (t!(detail_rate_not_set))
            </p>
        } else if let Some(b) = breakdown {
            <div id="quote-breakdown">price_breakdown(quote: b)</div>
        } else if let Some(why) = no_quote {
            <p id="quote-refusal" role="alert" class="text-sm text-destructive">
                (why)
            </p>
        } else {
            <p class="text-sm text-muted-foreground">
                (t!(detail_choose_dates))
            </p>
        }
        match cta_mode {
            CtaMode::Live { checkout_href, enquire_href } => {
                <a
                    id="listing-book-cta"
                    href=(checkout_href)
                    data-listing=(slug)
                    data-booking-mode=(mode.as_str())
                    class="flex h-11 w-full items-center justify-center rounded-[var(--radius-control,10px)] bg-primary text-[15px] font-medium text-primary-foreground no-underline"
                >
                    (label)
                </a>
                <p class="text-center text-xs text-muted-foreground">(note)</p>
                <a
                    id="listing-enquire-cta"
                    href=(enquire_href)
                    class="flex h-11 w-full items-center justify-center rounded-[var(--radius-control,10px)] border border-border text-[15px] font-medium no-underline"
                >
                    (t!(detail_ask_question))
                </a>
            }
            CtaMode::Preview => {
                <button
                    type="button"
                    id="listing-book-cta"
                    disabled=(true)
                    aria-disabled="true"
                    data-listing=(slug)
                    data-booking-mode=(mode.as_str())
                    class="flex h-11 w-full items-center justify-center rounded-[var(--radius-control,10px)] bg-primary/50 text-[15px] font-medium text-primary-foreground cursor-not-allowed opacity-60"
                >
                    (label)
                </button>
                <p class="text-center text-xs text-muted-foreground">(note)</p>
                <button
                    type="button"
                    id="listing-enquire-cta"
                    disabled=(true)
                    aria-disabled="true"
                    class="flex h-11 w-full items-center justify-center rounded-[var(--radius-control,10px)] border border-border text-[15px] font-medium text-muted-foreground cursor-not-allowed opacity-60"
                >
                    (t!(detail_ask_question))
                </button>
                <p
                    data-testid="preview-disabled-notice"
                    class="text-center text-xs text-muted-foreground"
                >
                    (t!(detail_preview_disabled))
                </p>
            }
        }
    })
}

/// The listing's headline facts. A bed count of 0 means the host never
/// entered one, so it is left out rather than shown as "0 beds".
pub fn core_facts(
    cx: &Cx,
    max_guests: i32,
    bedrooms: i32,
    beds: i32,
    bathrooms: i32,
) -> Vec<String> {
    [
        Some(t!(detail_fact_guests, count: max_guests)),
        Some(t!(detail_fact_bedrooms, count: bedrooms)),
        (beds > 0).then(|| t!(detail_fact_beds, count: beds)),
        Some(t!(detail_fact_bathrooms, count: bathrooms)),
    ]
    .into_iter()
    .flatten()
    .map(|fact| plain(cx, fact))
    .collect()
}

/// The description as paragraphs, split on blank lines.
pub fn paragraphs(description: Option<&str>) -> Vec<String> {
    description
        .unwrap_or_default()
        .replace("\r\n", "\n")
        .split("\n\n")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

/// Each suite with its resolved photos in host order. Any ID that isn't one of
/// this listing's own images is omitted.
pub fn suites_with_photos(
    suites: &[SuiteItem],
    images: &[ListingImageResponse],
) -> Vec<(SuiteItem, Vec<SuiteCardPhoto>)> {
    let by_id: HashMap<_, _> = images
        .iter()
        .enumerate()
        .map(|(i, image)| (image.id, (i, image)))
        .collect();
    suites
        .iter()
        .map(|suite| {
            let photos = suite
                .image_ids
                .iter()
                .filter_map(|id| by_id.get(id))
                .map(|&(idx, image)| {
                    let label = photo_label(image.name.as_deref(), idx);
                    let caption = image
                        .name
                        .as_deref()
                        .map(str::trim)
                        .filter(|n| !n.is_empty())
                        .map(str::to_string);
                    SuiteCardPhoto {
                        url: image.url.clone(),
                        alt: format!("{} — {label}", suite.name),
                        caption,
                    }
                })
                .collect();
            (suite.clone(), photos)
        })
        .collect()
}

/// `href` with `topic` added as a query parameter.
pub fn with_topic(href: &str, topic: &str) -> String {
    let sep = if href.contains('?') { '&' } else { '?' };
    format!("{href}{sep}topic={}", urlencode(topic))
}

/// An add-on's price in the listing's currency, e.g. "US$180 each way",
/// "US$220 / day", or "On request" without a price. The unit is the host's
/// own text and is shown as entered.
pub fn addon_price(cx: &Cx, addon: &ServiceAddon, currency: &str) -> String {
    match addon.price {
        Some(price) => {
            let style = if price.fract().is_zero() {
                MoneyStyle::Headline
            } else {
                MoneyStyle::Item
            };
            let amount = match format_money(active_or_en(cx), currency, price, style) {
                Ok(amount) => amount,
                Err(error) => {
                    tracing::error!(%error, addon = %addon.name, "add-on price could not be formatted");
                    return plain(cx, t!(card_price_unavailable, currency));
                }
            };
            let unit = addon
                .unit
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .map(|u| {
                    let lower = u.to_lowercase();
                    if lower.starts_with("each") || lower.starts_with("per") {
                        format!(" {u}")
                    } else {
                        format!(" / {u}")
                    }
                })
                .unwrap_or_default();
            format!("{amount}{unit}")
        }
        None => plain(cx, t!(detail_on_request)),
    }
}

/// Human-readable unit label for a structured listing add-on.
pub fn listing_addon_unit_label(cx: &Cx, unit: AddonPricingUnit) -> String {
    let label = match unit {
        AddonPricingUnit::PerStay => t!(addon_unit_per_stay),
        AddonPricingUnit::PerNight => t!(addon_unit_per_night),
        AddonPricingUnit::PerPerson => t!(addon_unit_per_guest),
        AddonPricingUnit::PerPersonPerNight => t!(addon_unit_per_guest_night),
        AddonPricingUnit::PerTrip => t!(addon_unit_per_trip),
        AddonPricingUnit::QuoteOnRequest => t!(detail_quote_on_request),
    };
    plain(cx, label)
}

/// Formatted price and unit string for a live [`ListingAddonDto`] row in the
/// display `currency` using `fx_rate`.
pub fn listing_addon_price(
    cx: &Cx,
    addon: &ListingAddonDto,
    currency: &str,
    fx_rate: Option<Decimal>,
) -> String {
    if addon.pricing_unit.is_quote_on_request() || addon.unit_price.is_none() {
        return plain(cx, t!(detail_quote_on_request));
    }
    let at_checkout = || plain(cx, t!(detail_addon_at_checkout, currency));
    match (addon.unit_price, fx_rate) {
        (Some(price), Some(rate)) => {
            let amount = (price * rate).round_dp(2);
            match format_money(active_or_en(cx), currency, amount, MoneyStyle::Item) {
                Ok(amount) => format!(
                    "{amount} {}",
                    listing_addon_unit_label(cx, addon.pricing_unit)
                ),
                Err(error) => {
                    tracing::error!(%error, addon_id = %addon.id, "add-on price could not be formatted");
                    at_checkout()
                }
            }
        }
        _ => at_checkout(),
    }
}

#[derive(Clone)]
struct ConciergeAddonRow {
    id: Option<String>,
    name: String,
    description: Option<String>,
    cost_display: String,
    is_quote_on_request: bool,
    note_prompt: Option<String>,
    ask_href: Option<String>,
}

#[component]
async fn concierge_addon_item_body(cx: &Cx, row: ConciergeAddonRow) -> Result<impl View> {
    Ok(view! {
        <div class="flex items-baseline justify-between gap-3">
            if let Some(ask_href) = row.ask_href {
                <a href=(ask_href) class="text-foreground no-underline hover:underline">
                    (row.name)
                </a>
            } else {
                <button
                    type="button"
                    disabled=(true)
                    aria-disabled="true"
                    class="text-left text-muted-foreground cursor-not-allowed"
                >
                    (row.name)
                </button>
            }
            if row.is_quote_on_request {
                <span
                    data-addon-quote-badge=""
                    class="inline-flex shrink-0 rounded-full border border-border bg-muted px-2.5 py-0.5 text-xs font-medium"
                >
                    (t!(detail_quote_on_request))
                </span>
            } else {
                <span class="shrink-0 font-medium tabular-nums">
                    (row.cost_display)
                </span>
            }
        </div>
        if let Some(desc) = row.description {
            <p class="mt-1 text-xs text-muted-foreground">(desc)</p>
        }
        if let Some(prompt) = row.note_prompt {
            <p class="mt-1 text-xs text-muted-foreground">
                (t!(detail_note_prompt)) " "
                (prompt)
            </p>
        }
    })
}

/// "Danielle · Toronto · March 2026".
pub fn guestbook_credit(quote: &CuratedTestimonial) -> String {
    [
        Some(quote.guest_name.trim()),
        quote.location.as_deref().map(str::trim),
        Some(quote.stay_date.trim()),
    ]
    .into_iter()
    .flatten()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" · ")
}

/// A photo's alt text: the host's name for it, or "{listing}, photo N".
pub fn photo_alt(cx: &Cx, listing_name: &str, index: usize, name: Option<&str>) -> String {
    name.map(str::trim).filter(|n| !n.is_empty()).map_or_else(
        || {
            plain(
                cx,
                t!(detail_photo_alt, listing: listing_name, number: index + 1),
            )
        },
        str::to_string,
    )
}

/// The listing's public point for the map (spec 103 §1.7). Coordinates
/// outside the mapped area are logged, without the coordinates: the host
/// entered something the map can't show.
pub fn listing_map_point(listing: &ListingResponse) -> Option<MapPoint> {
    let point = MapPoint::of_listing(listing);
    if point.is_none() && listing.latitude.is_some() && listing.longitude.is_some() {
        tracing::warn!(listing_id = %listing.id, "listing coordinates are outside the mapped area");
    }
    point
}

/// The line under the location heading.
pub fn location_note(cx: &Cx, point: Option<&MapPoint>) -> String {
    let note = match point.map(|p| p.precision) {
        Some(LocationPrecision::Exact) => t!(detail_location_exact),
        _ => t!(detail_location_approximate),
    };
    plain(cx, note)
}

/// A house-policy row's label in the request's language. The labels are
/// the fixed ones `HousePolicies::rows` writes; the policy texts beside them
/// are the host's own and are shown as entered.
pub fn policy_label(cx: &Cx, label: &str) -> String {
    let translated = match label {
        "Check-in" => t!(policy_check_in),
        "Check-out" => t!(policy_check_out),
        "Minimum stay" => t!(policy_minimum_stay),
        "Cancellation" => t!(policy_cancellation),
        "Security deposit" => t!(policy_security_deposit),
        "House rules" => t!(policy_house_rules),
        other => {
            tracing::warn!(label = other, "house policy label has no translation");
            return other.to_string();
        }
    };
    plain(cx, translated)
}

/// The map box of `#location`: the map when there is a point and maps are on,
/// the decorative placeholder when maps are off, and "Location not mapped"
/// when there is no point. All three keep the same `min-h-56` box.
#[component]
pub async fn location_map(
    cx: &Cx,
    /// Public coordinate point, if valid.
    point: Option<MapPoint>,
) -> Result<impl View> {
    const BOX: &str = "relative min-h-56 overflow-hidden rounded-[var(--radius-media,12px)]";
    let maps_on = map_config(cx).is_some();
    Ok(view! {
        if let Some(point) = point {
            if maps_on {
                map_container(
                    kind: MapKind::Listing,
                    point: Some(point),
                    label: Some(plain(cx, t!(detail_map_label))),
                    attrs: attributes! { class="min-h-56 h-full" }
                )
            } else {
                <div
                    aria-hidden="true"
                    class=(format!(
                        "{BOX} bg-linear-to-br from-chip to-photo-placeholder",
                    ))
                >
                    <span
                        class="absolute top-1/2 left-1/2 size-14 -translate-1/2 rounded-full bg-primary/20"
                    ></span>
                    <span
                        class="absolute top-1/2 left-1/2 size-3.5 -translate-1/2 rounded-full bg-primary ring-4 ring-card"
                    ></span>
                </div>
            }
        } else {
            <div class=(format!("{BOX} grid place-items-center bg-muted"))>
                <p
                    data-testid="location-not-mapped"
                    class="text-sm text-muted-foreground"
                >
                    (t!(detail_location_not_mapped))
                </p>
            </div>
        }
    })
}

/// Which optional sections the page shows.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Sections {
    /// Whether suites section is shown.
    pub suites: bool,
    /// Whether services section is shown.
    pub services: bool,
    /// Whether policies section is shown.
    pub policies: bool,
    /// Whether reviews section is shown.
    pub reviews: bool,
    /// Whether location section is shown.
    pub location: bool,
    /// Whether photos section is shown.
    pub photos: bool,
}

/// Section nav links, in page order, for the sections that are shown.
pub fn section_links(cx: &Cx, s: &Sections) -> Vec<(&'static str, String)> {
    [
        (true, "overview", t!(detail_nav_overview)),
        (s.suites, "suites", t!(detail_nav_suites)),
        (true, "amenities", t!(detail_nav_amenities)),
        (s.services, "services", t!(detail_nav_services)),
        (s.policies, "policies", t!(detail_nav_policies)),
        (s.reviews, "reviews", t!(detail_nav_reviews)),
        (s.location, "location", t!(detail_nav_location)),
        (s.photos, "photos", t!(detail_nav_photos)),
    ]
    .into_iter()
    .filter_map(|(shown, id, label)| shown.then(|| (id, plain(cx, label))))
    .collect()
}

/// The photo grid for `count` photos: the section's classes and one class
/// list per tile shown. Phones show only the first photo; from `md` the
/// grid has a fixed height and the tiles fill it, so no column is left empty.
pub fn gallery_layout(count: usize) -> (&'static str, Vec<(&'static str, &'static str)>) {
    const SECTION: &str = "grid gap-3 md:h-[460px] md:grid-cols-4 md:grid-rows-2";
    const FULL: &str = "(min-width: 1540px) 1492px, 100vw";
    const HALF: &str = "(min-width: 1540px) 746px, (min-width: 768px) 50vw, 100vw";
    const QUARTER: &str = "(min-width: 1540px) 373px, (min-width: 768px) 25vw, 100vw";
    const LEAD: (&str, &str) = ("md:col-span-2 md:row-span-2", HALF);
    const HIDDEN_WIDE: (&str, &str) = ("hidden md:block md:col-span-2", HALF);
    const HIDDEN_SMALL: (&str, &str) = ("hidden md:block", QUARTER);
    let tiles = match count.min(GALLERY_TILES) {
        0 => Vec::new(),
        1 => vec![("md:col-span-4 md:row-span-2", FULL)],
        2 => vec![LEAD, ("hidden md:block md:col-span-2 md:row-span-2", HALF)],
        3 => vec![LEAD, HIDDEN_WIDE, HIDDEN_WIDE],
        4 => vec![LEAD, HIDDEN_WIDE, HIDDEN_SMALL, HIDDEN_SMALL],
        n => std::iter::once(LEAD)
            .chain(std::iter::repeat_n(HIDDEN_SMALL, n - 1))
            .collect(),
    };
    (SECTION, tiles)
}

/// One guest note per offered early-bird rule (#146): lead-time rules first,
/// then deadline rules, each by percentage, highest first. Dates are in the
/// guest's language, with the year only outside this year and next (`today`
/// is the Jamaica date).
pub fn early_bird_notes(cx: &Cx, offers: &[EarlyBirdOffer], today: NaiveDate) -> Vec<String> {
    let locale = active_or_en(cx);
    let day = |date: NaiveDate| note_date(locale, date, today);
    let mut sorted: Vec<&EarlyBirdOffer> = offers.iter().collect();
    sorted.sort_by(|a, b| {
        let rank = |o: &EarlyBirdOffer| match o.kind {
            EarlyBirdKind::LeadTime { .. } => 0,
            EarlyBirdKind::BookingDeadline { .. } => 1,
        };
        rank(a).cmp(&rank(b)).then(b.percent.cmp(&a.percent))
    });
    sorted
        .into_iter()
        .map(|offer| {
            let percent =
                crate::components::domain::price_breakdown::percent_text(locale, offer.percent);
            match offer.kind {
                EarlyBirdKind::LeadTime { lead_days } => plain(
                    cx,
                    t!(detail_early_bird_lead, days: lead_days, percent: percent),
                ),
                EarlyBirdKind::BookingDeadline {
                    book_by,
                    window_start,
                    window_end,
                } => plain(
                    cx,
                    t!(
                        detail_early_bird_deadline,
                        book_by: day(book_by),
                        percent: percent,
                        from: day(window_start),
                        to: day(window_end)
                    ),
                ),
            }
        })
        .collect()
}

/// A note's date: "Mar 31" (en), "31 mar" (es), "31 mars" (fr), with the
/// year only when it isn't this year or next.
fn note_date(locale: common::locale::SupportedLocale, date: NaiveDate, today: NaiveDate) -> String {
    let full = crate::l10n::fmt::date(locale, date, topcoat::l10n::DateTimeStyle::Medium);
    if date.year() == today.year() || date.year() == today.year() + 1 {
        let year = date.year().to_string();
        full.replace(&format!(", {year}"), "")
            .replace(&format!(" {year}"), "")
            .trim()
            .to_string()
    } else {
        full
    }
}

/// Shared listing detail presentation used by both `web_ui_guest` (`CtaMode::Live`)
/// and `web_ui_admin` preview (`CtaMode::Preview`).
#[component]
pub async fn listing_detail_view(
    cx: &Cx,
    /// Full listing details and images.
    details: ListingDetails,
    /// Verified guest reviews to display.
    reviews: Vec<ReviewResponse>,
    /// Availability calendar props.
    calendar: CalendarProps,
    /// Initial stay quote, if dates were preselected.
    quote: StayQuote,
    /// HTMX endpoint for `#quote` updates.
    quote_url: String,
    /// Live links vs. disabled preview buttons.
    cta_mode: CtaMode,
    /// Display currency without an exchange rate, if any.
    no_rate_for: Option<String>,
    /// Active display currency, if any.
    currency: Option<String>,
    /// Currency code used to display live `details.addons` prices.
    addon_currency: String,
    /// FX multiplier from `listing.base_currency` to `addon_currency` (`None` if unavailable).
    addon_fx_rate: Option<Decimal>,
    /// Default guest count selected in the form.
    default_guests: i32,
) -> Result<impl View> {
    let summary = ListingSummary::from(&details.listing);
    let listing = details.listing.clone();
    let rate_unset = listing.price_per_night.is_none();
    let price = if rate_unset {
        plain(cx, t!(detail_rate_not_set))
    } else {
        summary
            .price_text(cx)
            .unwrap_or_else(|unavailable| unavailable)
    };
    let early_bird_notes = early_bird_notes(
        cx,
        &details.early_bird_offers,
        common::reference::listing_today(chrono::Utc::now()),
    );
    let max_guests = listing.max_guests.max(1);
    let default_guests = default_guests.clamp(1, max_guests);
    let rating = details
        .rating_summary
        .as_ref()
        .and_then(|r| r.overall_rating);
    let review_count = details
        .rating_summary
        .as_ref()
        .map(|r| i64::from(r.review_count));
    let facts = core_facts(
        cx,
        listing.max_guests,
        listing.bedrooms,
        listing.beds,
        listing.full_bathrooms,
    )
    .join(" · ");
    let structured = StructuredListingDetails::from_json(listing.listing_details.as_ref());
    let ribbon = {
        let _listing = tracing::info_span!("listing_ribbon", listing_id = %listing.id).entered();
        Ribbon::resolve(
            structured.ribbon.clone(),
            Ribbon::fallback(
                listing.bedrooms,
                listing.full_bathrooms,
                listing.half_bathrooms,
                listing.max_guests,
            ),
        )
    };
    let groups = amenity_groups_for(structured.amenity_groups.as_deref(), &structured.amenities)
        .into_iter()
        .map(|mut group| {
            // The only title `common` writes itself; hosts' titles stay as entered.
            if structured.amenity_groups.is_none() && group.title == "Amenities" {
                group.title = plain(cx, t!(detail_nav_amenities));
            }
            group
        })
        .collect();
    let images: Vec<(String, String)> = details
        .images
        .iter()
        .enumerate()
        .map(|(n, i)| {
            (
                i.url.clone(),
                photo_alt(cx, &listing.name, n, i.name.as_deref()),
            )
        })
        .collect();
    let captions: Vec<String> = details
        .images
        .iter()
        .map(|i| {
            i.name
                .as_deref()
                .map(str::trim)
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    let gallery = gallery_layout(images.len());
    let intro_photo = images.get(1).cloned();
    let suites = suites_with_photos(&structured.suites, &details.images);
    let suites_heading = plain(cx, t!(detail_suites_heading, count: suites.len()));
    let tiles_shown = gallery.1.len();
    let eyebrow = plain(
        cx,
        t!(detail_eyebrow, structure: listing.listing_structure.to_lowercase()),
    );
    let story = paragraphs(listing.description.as_deref());
    let services = structured.staff_services.clone();
    let base_enquire = cta_mode.enquire_href().map(str::to_string);
    let live_addons: Vec<ConciergeAddonRow> = details
        .addons
        .iter()
        .filter(|a| a.is_active)
        .map(|a| ConciergeAddonRow {
            id: Some(format!("listing-addon-{}", a.id)),
            name: a.name.clone(),
            description: (!a.description.trim().is_empty()).then(|| a.description.clone()),
            cost_display: listing_addon_price(cx, a, &addon_currency, addon_fx_rate),
            is_quote_on_request: a.pricing_unit.is_quote_on_request() || a.unit_price.is_none(),
            note_prompt: a
                .note_prompt
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_string),
            ask_href: base_enquire.as_deref().map(|e| with_topic(e, &a.name)),
        })
        .collect();
    let addons: Vec<ConciergeAddonRow> = if live_addons.is_empty() {
        services
            .addons
            .iter()
            .map(|a| ConciergeAddonRow {
                id: None,
                name: a.name.clone(),
                description: None,
                cost_display: addon_price(cx, a, &listing.base_currency),
                is_quote_on_request: false,
                note_prompt: None,
                ask_href: base_enquire.as_deref().map(|e| with_topic(e, &a.name)),
            })
            .collect()
    } else {
        live_addons
    };
    let has_services = !services.included.is_empty() || !addons.is_empty();
    let arrange_href = base_enquire
        .as_deref()
        .map(|e| with_topic(e, "concierge add-ons"));
    let policies: Vec<(String, String)> = structured
        .policies
        .rows()
        .into_iter()
        .map(|(label, text)| (policy_label(cx, label), text))
        .collect();
    let nearby: Vec<(String, String)> = structured
        .nearby
        .iter()
        .map(|p| (p.name.clone(), drive_time(p.drive_minutes)))
        .collect();
    let guestbook: Vec<CuratedTestimonial> = structured
        .curated_testimonials
        .iter()
        .filter(|q| !q.quote.trim().is_empty())
        .take(GUESTBOOK_SHOWN)
        .cloned()
        .collect();
    let map_point = listing_map_point(&details.listing);
    let links = section_links(
        cx,
        &Sections {
            services: has_services,
            policies: !policies.is_empty(),
            location: !nearby.is_empty() || map_point.is_some(),
            suites: !suites.is_empty(),
            reviews: !reviews.is_empty() || !guestbook.is_empty(),
            photos: !images.is_empty(),
        },
    );
    let bar_price = price.clone();
    let panel_cta_mode = cta_mode.clone();

    Ok(view! {
        <article class="page-flow">
            listing_hero(
                name: listing.name.clone(),
                location: summary.location(),
                rating: rating,
                review_count: review_count,
                photo: images.first().map(|(src, _)| src.clone()),
                photo_alt: images
                    .first()
                    .map(|(_, alt)| alt.clone())
                    .unwrap_or_default(),
                photo_count: images.len()
            )
            <div
                data-mobile-book-bar=""
                class="fixed inset-x-0 bottom-0 z-30 flex items-center justify-between gap-3 border-t border-border bg-card px-6 pt-3 pb-[calc(0.75rem+env(safe-area-inset-bottom,0px))] text-card-foreground lg:hidden"
            >
                <span>
                    <strong class="font-serif text-xl font-normal">(bar_price)</strong>
                    if !rate_unset {
                        <span class="text-sm text-muted-foreground">" " (t!(card_per_night_short))</span>
                    }
                </span>
                <a
                    href="#book"
                    class="inline-flex h-10 items-center rounded-full bg-primary px-5 text-sm font-medium text-primary-foreground no-underline"
                >
                    (t!(detail_check_dates))
                </a>
            </div>
            <div id="listing-body" class="full-bleed">
                section_nav(links: links, price: price.clone())
                <div class="page-columns gap-y-12 lg:gap-y-16">
                    if let Some(code) = no_rate_for {
                        <p
                            id="currency-notice"
                            role="status"
                            class="mt-8 rounded-lg border border-border bg-muted/40 px-4 py-3 text-sm"
                        >
                            (plain(cx, t!(detail_currency_notice, code: code.as_str(), base: listing.base_currency.as_str())))
                        </p>
                    }
                    <section
                        id="overview"
                        aria-labelledby="overview-heading"
                        class=(format!(
                            "grid scroll-mt-24 items-center gap-10 pt-10 lg:gap-14 lg:pt-16 {}",
                            if intro_photo.is_some() {
                                "lg:grid-cols-[1.05fr_1fr]"
                            } else {
                                ""
                            },
                        ))
                    >
                        <div class="min-w-0">
                            <p
                                class="text-xs font-medium tracking-[0.22em] text-primary uppercase"
                            >
                                (eyebrow)
                            </p>
                            if let Some(quote) = structured.pull_quote.clone() {
                                <h2
                                    id="overview-heading"
                                    class="mt-3.5 mb-6 font-serif text-[clamp(30px,3.6vw,46px)] leading-tight font-light text-balance italic"
                                >
                                    (quote)
                                </h2>
                            } else {
                                <h2
                                    id="overview-heading"
                                    class="mt-3.5 mb-6 font-serif text-[clamp(28px,3vw,38px)] leading-tight"
                                >
                                    (plain(cx, t!(detail_about, name: listing.name.as_str())))
                                </h2>
                            }
                            <div
                                data-testid="listing-story"
                                class="grid max-w-[60ch] gap-4 text-[17px] leading-relaxed text-muted-foreground"
                            >
                                for paragraph in story {
                                    <p>(paragraph)</p>
                                }
                            </div>
                            <div class="mt-8 flex flex-wrap gap-3.5">
                                if !structured.suites.is_empty() {
                                    <a href="#suites" class=(PILL)>(t!(detail_explore_suites))</a>
                                }
                                <a href="#book" class=(PILL)>(t!(detail_check_availability))</a>
                            </div>
                            if let Some(host) = details.host_name.clone() {
                                <p class="mt-7 text-sm text-muted-foreground">
                                    (t!(villa_hosted_by)) " "
                                    <span class="text-foreground">(host)</span>
                                </p>
                            }
                        </div>
                        if let Some((src, alt)) = intro_photo {
                            <div
                                class="relative aspect-[4/3] max-w-full overflow-hidden rounded-[var(--radius-media,12px)] bg-photo-placeholder lg:aspect-[4/5]"
                            >
                                responsive_image(
                                    src: src,
                                    alt: alt,
                                    sizes: Some("(min-width: 1024px) 45vw, 92vw".to_string())
                                )
                            </div>
                        }
                    </section>

                    highlights_ribbon(ribbon: ribbon)

                    <div class="grid gap-12 lg:grid-cols-[1fr_380px]">
                        <div class="min-w-0 space-y-16">
                            if !suites.is_empty() {
                                <section
                                    id="suites"
                                    aria-labelledby="suites-heading"
                                    class="scroll-mt-24 space-y-6"
                                >
                                    <div class="space-y-2.5">
                                        <p
                                            class="text-xs font-medium tracking-[0.22em] text-primary uppercase"
                                        >
                                            (t!(detail_sleeping_arrangements))
                                        </p>
                                        <h2
                                            id="suites-heading"
                                            class="font-serif text-[clamp(28px,3vw,38px)]"
                                        >
                                            (suites_heading)
                                        </h2>
                                    </div>
                                    suites_grid(suites: suites)
                                </section>
                            }
                            <section
                                id="amenities"
                                aria-labelledby="amenities-heading"
                                class="scroll-mt-24 space-y-4"
                            >
                                <h2 id="amenities-heading" class="font-serif text-2xl">
                                    (t!(detail_offers))
                                </h2>
                                <p
                                    id="listing-facts"
                                    class="text-sm text-muted-foreground"
                                >
                                    (facts)
                                </p>
                                amenity_groups(groups: groups)
                            </section>
                            if has_services {
                                <section
                                    id="services"
                                    aria-labelledby="services-heading"
                                    class="scroll-mt-24 space-y-6 border-t border-border pt-12"
                                >
                                    <div class="space-y-2.5">
                                        <p
                                            class="text-xs font-medium tracking-[0.22em] text-primary uppercase"
                                        >
                                            (t!(detail_staff_services))
                                        </p>
                                        <h2
                                            id="services-heading"
                                            class="font-serif text-[clamp(28px,3vw,38px)]"
                                        >
                                            (t!(detail_looked_after))
                                        </h2>
                                    </div>
                                    <div class="grid gap-5 md:grid-cols-2">
                                        if !services.included.is_empty() {
                                            <div
                                                data-testid="services-included"
                                                class="grid content-start gap-4 rounded-[var(--radius-surface,16px)] border border-border bg-card p-6 text-card-foreground"
                                            >
                                                <h3 class="font-serif text-[22px]">
                                                    (t!(detail_included))
                                                </h3>
                                                check_list(items: services.included.clone())
                                                if let Some(note) = services.included_note.clone() {
                                                    <p class="text-[13px] text-muted-foreground">(note)</p>
                                                }
                                            </div>
                                        }
                                        if !addons.is_empty() {
                                            <div
                                                data-testid="services-addons"
                                                class="grid content-start gap-3 rounded-[var(--radius-surface,16px)] border border-dashed border-border p-6"
                                            >
                                                <h3 class="font-serif text-[22px]">(t!(detail_concierge_addons))</h3>
                                                <ul class="divide-y divide-divider text-sm">
                                                    for row in addons {
                                                        if let Some(row_id) = row.id.clone() {
                                                            <li id=(row_id) class="py-2.5">
                                                                concierge_addon_item_body(row: row)
                                                            </li>
                                                        } else {
                                                            <li class="py-2.5">concierge_addon_item_body(row: row)</li>
                                                        }
                                                    }
                                                </ul>
                                                if let Some(href) = arrange_href {
                                                    <a href=(href) class=(format!("{PILL_SM} w-fit"))>
                                                        (t!(detail_ask_arrange))
                                                    </a>
                                                } else {
                                                    <button
                                                        type="button"
                                                        disabled=(true)
                                                        aria-disabled="true"
                                                        class=(format!(
                                                            "{PILL_SM} w-fit cursor-not-allowed opacity-60",
                                                        ))
                                                    >
                                                        (t!(detail_ask_arrange))
                                                    </button>
                                                }
                                            </div>
                                        }
                                    </div>
                                </section>
                            }
                            if !policies.is_empty() {
                                <section
                                    id="policies"
                                    aria-labelledby="policies-heading"
                                    class="scroll-mt-24 space-y-6 border-t border-border pt-12"
                                >
                                    <div class="space-y-2.5">
                                        <p
                                            class="text-xs font-medium tracking-[0.22em] text-primary uppercase"
                                        >
                                            (t!(detail_before_you_book))
                                        </p>
                                        <h2
                                            id="policies-heading"
                                            class="font-serif text-[clamp(28px,3vw,38px)]"
                                        >
                                            (t!(detail_house_policies))
                                        </h2>
                                    </div>
                                    <dl
                                        data-testid="house-policies"
                                        class="grid overflow-hidden rounded-[var(--radius-surface,16px)] border border-border bg-card text-card-foreground sm:grid-cols-2"
                                    >
                                        for (label, text) in policies {
                                            <div
                                                class="grid gap-1 border-b border-divider px-5 py-4 last:border-b-0 sm:odd:border-r sm:[&:nth-last-child(2):nth-child(odd)]:border-b-0"
                                            >
                                                <dt
                                                    class="text-xs tracking-[0.14em] text-muted-foreground uppercase"
                                                >
                                                    (label)
                                                </dt>
                                                <dd>(text)</dd>
                                            </div>
                                        }
                                    </dl>
                                </section>
                            }
                            if !reviews.is_empty() || !guestbook.is_empty() {
                                <section
                                    id="reviews"
                                    aria-labelledby="reviews-heading"
                                    class="scroll-mt-24 space-y-6 border-t border-border pt-12"
                                >
                                    <div class="space-y-2.5">
                                        <p
                                            class="text-xs font-medium tracking-[0.22em] text-primary uppercase"
                                        >
                                            (t!(detail_guests_eyebrow))
                                        </p>
                                        <h2
                                            id="reviews-heading"
                                            class="font-serif text-[clamp(28px,3vw,38px)]"
                                        >
                                            if reviews.is_empty() {
                                                (t!(detail_what_guests_say))
                                            } else {
                                                (t!(detail_verified_reviews))
                                            }
                                        </h2>
                                    </div>
                                    if reviews.is_empty() {
                                        <div
                                            data-testid="guestbook"
                                            class="grid gap-6 sm:grid-cols-2"
                                        >
                                            for quote in guestbook {
                                                <figure
                                                    class="m-0 grid content-start gap-2.5 border-l-2 border-primary py-1 pl-5"
                                                >
                                                    <blockquote
                                                        class="m-0 font-serif text-xl leading-snug font-light italic"
                                                    >
                                                        (format!("\u{201c}{}\u{201d}", quote.quote.trim()))
                                                    </blockquote>
                                                    <figcaption
                                                        class="flex flex-wrap items-center gap-2 text-[13px] text-muted-foreground"
                                                    >
                                                        (guestbook_credit(&quote))
                                                        star_rating(
                                                            rating: Some(f64::from(quote.rating.clamp(1, 5)))
                                                        )
                                                    </figcaption>
                                                </figure>
                                            }
                                        </div>
                                        <p
                                            data-testid="guestbook-notice"
                                            class="rounded-[var(--radius-control,10px)] bg-chip px-3.5 py-2.5 text-[13px] text-muted-foreground"
                                        >
                                            (t!(detail_guestbook_notice))
                                        </p>
                                    } else {
                                        <ul class="space-y-6">
                                            for review in reviews {
                                                <li class="space-y-1">
                                                    <p class="flex items-center gap-2 text-sm font-medium">
                                                        (review.guest_first_name.clone())
                                                        star_rating(rating: Some(review.overall_rating))
                                                    </p>
                                                    if let Some(text) = review.public_review_text.clone() {
                                                        <p class="text-sm">(text)</p>
                                                    }
                                                    if let Some(reply) = review.host_reply_text.clone() {
                                                        <p
                                                            class="border-l-2 border-border pl-3 text-sm text-muted-foreground"
                                                        >
                                                            (t!(detail_host_reply)) " "
                                                            (reply)
                                                        </p>
                                                    }
                                                </li>
                                            }
                                        </ul>
                                    }
                                </section>
                            }
                            if !nearby.is_empty() || map_point.is_some() {
                                <section
                                    id="location"
                                    aria-labelledby="location-heading"
                                    class="scroll-mt-24 space-y-6 border-t border-border pt-12"
                                >
                                    <div class="space-y-2.5">
                                        <p
                                            class="text-xs font-medium tracking-[0.22em] text-primary uppercase"
                                        >
                                            (t!(detail_nav_location))
                                        </p>
                                        <h2
                                            id="location-heading"
                                            class="font-serif text-[clamp(28px,3vw,38px)]"
                                        >
                                            (summary.location())
                                        </h2>
                                        <p class="text-sm text-muted-foreground">
                                            (location_note(cx, map_point.as_ref()))
                                        </p>
                                    </div>
                                    <div class="grid gap-6 md:grid-cols-[1.2fr_1fr]">
                                        location_map(point: map_point)
                                        if !nearby.is_empty() {
                                            <ul
                                                data-testid="drive-times"
                                                class="divide-y divide-divider text-sm"
                                            >
                                                for (name, time) in nearby {
                                                    <li class="flex justify-between gap-3 py-3">
                                                        <span>(name)</span>
                                                        <span class="shrink-0 font-medium tabular-nums">
                                                            (time)
                                                        </span>
                                                    </li>
                                                }
                                            </ul>
                                        }
                                    </div>
                                </section>
                            }
                        </div>

                        <aside
                            id="book"
                            aria-label=(plain(cx, t!(detail_book_label)))
                            class="h-fit space-y-4 rounded-[var(--radius-surface,16px)] border border-border bg-card p-6 text-card-foreground scroll-mt-24 lg:sticky lg:top-20"
                        >
                            <p>
                                <span class="text-2xl font-medium">(price)</span>
                                if !rate_unset {
                                    <span class="text-muted-foreground">" " (t!(card_per_night))</span>
                                }
                            </p>
                            if !early_bird_notes.is_empty() {
                                <ul id="early-bird-notes" class="space-y-1 text-sm">
                                    for note in early_bird_notes {
                                        <li>(note)</li>
                                    }
                                </ul>
                            }
                            if listing.booking_mode == BookingMode::Request {
                                <span
                                    id="listing-approval-badge"
                                    class="inline-flex rounded-full border border-border px-3 py-1 text-xs font-medium"
                                >
                                    (t!(detail_host_approval))
                                </span>
                            }
                            <form
                                id="reserve-form"
                                novalidate=(true)
                                hx-get=(quote_url)
                                hx-trigger="change"
                                hx-target="#quote"
                                hx-swap="innerHTML"
                                class="space-y-4"
                            >
                                if let Some(c) = currency {
                                    <input type="hidden" name="currency" value=(c) />
                                }
                                date_range_calendar(props: calendar)
                                <label
                                    class="block text-xs font-semibold tracking-wide text-muted-foreground uppercase"
                                >
                                    (t!(detail_guests_label))
                                    <select
                                        name="guests"
                                        class="mt-1 block h-11 w-full rounded-lg border border-border bg-card px-3 text-sm text-foreground normal-case"
                                    >
                                        for n in 1..=max_guests {
                                            <option
                                                value=(n.to_string())
                                                selected=(n == default_guests)
                                            >
                                                (plain(cx, t!(villa_spec_guests, count: n)))
                                            </option>
                                        }
                                    </select>
                                </label>
                            </form>
                            <div id="quote" aria-live="polite" class="space-y-3">
                                quote_panel(
                                    slug: listing.slug.clone(),
                                    quote: quote,
                                    mode: listing.booking_mode,
                                    cta_mode: panel_cta_mode,
                                    rate_unset: rate_unset
                                )
                            </div>
                        </aside>
                    </div>
                    if !images.is_empty() {
                        <section
                            id="photos"
                            aria-labelledby="photos-heading"
                            class="scroll-mt-24 space-y-6 border-t border-border pt-12"
                        >
                            <div class="flex flex-wrap items-end justify-between gap-4">
                                <div class="space-y-2.5">
                                    <p
                                        class="text-xs font-medium tracking-[0.22em] text-primary uppercase"
                                    >
                                        (t!(detail_gallery))
                                    </p>
                                    <h2
                                        id="photos-heading"
                                        class="font-serif text-[clamp(28px,3vw,38px)]"
                                    >
                                        (t!(detail_around_house))
                                    </h2>
                                </div>
                                <button
                                    type="button"
                                    data-dialog-open="gallery-dialog"
                                    class=(PILL_SM)
                                >
                                    (plain(cx, t!(detail_all_photos, count: images.len())))
                                </button>
                            </div>
                            <div data-testid="photo-mosaic" class=(gallery.0)>
                                for (i, ((src, alt), (span, sizes))) in images
                                    .iter()
                                    .cloned()
                                    .zip(gallery.1.iter().copied())
                                    .enumerate() {
                                    <button
                                        type="button"
                                        data-dialog-open="gallery-dialog"
                                        aria-label=(plain(cx, t!(detail_open_photo, number: i + 1, total: images.len())))
                                        class=(format!(
                                            "group relative overflow-hidden rounded-[var(--radius-media,12px)] bg-photo-placeholder aspect-[4/3] md:aspect-auto {span}",
                                        ))
                                    >
                                        responsive_image(
                                            src: src,
                                            alt: alt,
                                            sizes: Some(sizes.to_string()),
                                            attrs: attributes! {
                                                class="transition-transform duration-700 ease-out group-hover:scale-105 motion-reduce:transition-none"
                                            }
                                        )
                                        if i + 1 == tiles_shown && images.len() > tiles_shown {
                                            <span
                                                class="absolute right-3 bottom-3 rounded-full bg-card px-3.5 py-1.5 text-sm text-card-foreground"
                                            >
                                                (plain(cx, t!(detail_all_photos, count: images.len())))
                                            </span>
                                        }
                                    </button>
                                }
                            </div>
                        </section>
                        <dialog
                            id="gallery-dialog"
                            aria-label=(plain(cx, t!(detail_photo_gallery)))
                            class="m-auto h-[94dvh] max-h-none w-[96vw] max-w-none overflow-y-auto rounded-[var(--radius-surface,16px)] bg-card p-4 text-card-foreground backdrop:bg-black/70 sm:p-6"
                        >
                            <div class="flex items-center justify-between gap-4">
                                <p class="text-sm text-muted-foreground">
                                    (plain(cx, t!(detail_gallery_hint, count: images.len())))
                                </p>
                                <button
                                    type="button"
                                    data-dialog-close=""
                                    class="h-11 rounded-full border border-border px-4 text-sm"
                                >
                                    (t!(detail_close))
                                </button>
                            </div>
                            <div
                                id="gallery-grid"
                                data-lightbox-group="photo-viewer"
                                class="mt-4 grid grid-cols-1 gap-3 md:grid-cols-2 md:gap-4"
                            >
                                for (i, (src, alt)) in images.iter().cloned().enumerate() {
                                    <button
                                        type="button"
                                        data-lightbox-index=(i.to_string())
                                        data-full-src=(variant_url(&src, "highres").unwrap_or_else(
                                            || src.clone(),
                                        ))
                                        data-full-srcset=(variant_srcset(&src).unwrap_or_default())
                                        data-alt=(alt.clone())
                                        data-caption=(captions.get(i).cloned().unwrap_or_default())
                                        aria-label=(plain(cx, t!(detail_view_photo, number: i + 1, total: images.len())))
                                        class="block aspect-[4/3] cursor-zoom-in overflow-hidden rounded-[var(--radius-media,12px)] bg-photo-placeholder"
                                    >
                                        responsive_image(
                                            src: src,
                                            alt: alt,
                                            sizes: Some("(min-width: 768px) 48vw, 96vw".to_string())
                                        )
                                    </button>
                                }
                            </div>
                        </dialog>
                        <dialog
                            id="photo-viewer"
                            data-lightbox=""
                            aria-label=(plain(cx, t!(detail_photo_viewer)))
                            class="m-0 h-dvh max-h-none w-screen max-w-none bg-black/95 p-0 text-white backdrop:bg-black/80"
                        >
                            <div
                                class="relative flex h-full w-full items-center justify-center"
                            >
                                <img
                                    id="photo-viewer-img"
                                    data-lightbox-img=""
                                    sizes="92vw"
                                    alt=""
                                    class="max-h-[88dvh] max-w-[92vw] object-contain"
                                />
                                <button
                                    type="button"
                                    data-lightbox-step="-1"
                                    aria-label=(plain(cx, t!(detail_previous_photo)))
                                    class="absolute top-1/2 left-3 size-12 -translate-y-1/2 rounded-full bg-white/15 text-3xl leading-none hover:bg-white/25"
                                >
                                    "‹"
                                </button>
                                <button
                                    type="button"
                                    data-lightbox-step="1"
                                    aria-label=(plain(cx, t!(detail_next_photo)))
                                    class="absolute top-1/2 right-3 size-12 -translate-y-1/2 rounded-full bg-white/15 text-3xl leading-none hover:bg-white/25"
                                >
                                    "›"
                                </button>
                                <p
                                    id="photo-viewer-caption"
                                    data-lightbox-caption=""
                                    aria-live="polite"
                                    class="absolute bottom-11 left-1/2 max-w-[80vw] -translate-x-1/2 text-center text-base empty:hidden"
                                ></p>
                                <p
                                    id="photo-viewer-counter"
                                    data-lightbox-counter=""
                                    aria-live="polite"
                                    class="absolute bottom-4 left-1/2 -translate-x-1/2 text-sm"
                                ></p>
                                <button
                                    type="button"
                                    data-dialog-close=""
                                    aria-label=(plain(cx, t!(detail_close_viewer)))
                                    class="absolute top-3 right-3 h-11 rounded-full bg-white/15 px-4 text-sm hover:bg-white/25"
                                >
                                    (t!(detail_close))
                                </button>
                            </div>
                        </dialog>
                    }

                    <section
                        data-testid="plan-your-stay"
                        aria-labelledby="plan-heading"
                        class="full-bleed bg-primary text-primary-foreground"
                    >
                        <div
                            class="bleed-inner grid justify-items-center gap-5 py-16 text-center lg:py-24"
                        >
                            <p
                                class="text-xs font-medium tracking-[0.22em] uppercase opacity-80"
                            >
                                (t!(detail_plan_stay))
                            </p>
                            <h2
                                id="plan-heading"
                                class="max-w-[22ch] font-serif text-[clamp(30px,4vw,50px)] leading-tight font-light text-balance italic"
                            >
                                (t!(detail_plan_heading))
                            </h2>
                            <div class="flex flex-wrap justify-center gap-3.5">
                                <a
                                    href="#book"
                                    class="inline-flex h-11 items-center rounded-full border border-primary-foreground px-6 text-xs font-medium tracking-[0.16em] text-primary-foreground uppercase no-underline transition-colors hover:bg-primary-foreground hover:text-primary"
                                >
                                    "Check availability"
                                </a>
                                if let Some(enquire) = base_enquire {
                                    <a
                                        href=(enquire)
                                        class="inline-flex h-11 items-center rounded-full px-6 text-xs font-medium tracking-[0.16em] text-primary-foreground uppercase no-underline underline-offset-4 hover:underline"
                                    >
                                        "Ask a question"
                                    </a>
                                } else {
                                    <button
                                        type="button"
                                        disabled=(true)
                                        aria-disabled="true"
                                        class="inline-flex h-11 items-center rounded-full px-6 text-xs font-medium tracking-[0.16em] text-primary-foreground/60 uppercase cursor-not-allowed"
                                    >
                                        "Ask a question"
                                    </button>
                                }
                            </div>
                        </div>
                    </section>
                </div>
            </div>
        </article>
    }
    // On the heap: the whole page's view state is too large to be moved
    // through the render stack in a debug build (a worker stack overflow).
    .boxed())
}

#[cfg(test)]
mod listing_map_tests {
    //! Spec 103 §1.7: the listing page map.
    use super::{ListingResponse, listing_map_point, location_map, location_note};
    use crate::map_config::testing::maps_on;
    use std::io::Write;
    use std::sync::{Arc, Mutex};
    use topcoat::context::Cx;
    use topcoat::view::{View, ViewExt, view};
    use uuid::Uuid;

    fn listing(coords: Option<(f64, f64)>, precision: Option<&str>) -> ListingResponse {
        let response: Result<ListingResponse, _> = serde_json::from_value(serde_json::json!({
            "id": Uuid::now_v7(),
            "user_id": Uuid::now_v7(),
            "name": "Sea Grape",
            "listing_structure": "Villa",
            "country": "Jamaica",
            "price_per_night": "650",
            "is_active": true,
            "added_at": "2030-01-01T00:00:00Z",
            "max_guests": 4,
            "bedrooms": 2,
            "beds": 2,
            "full_bathrooms": 2,
            "half_bathrooms": 0,
            "slug": "sea-grape",
            "base_currency": "USD",
            "minimum_stay": 1,
            "days_between_bookings": 0,
            "guests_included": 1,
            "latitude": coords.map(|c| c.0),
            "longitude": coords.map(|c| c.1),
            "location_precision": precision,
        }));
        match response {
            Ok(listing) => listing,
            Err(e) => panic!("{e}"),
        }
    }

    async fn html(v: impl View, cx: &Cx) -> String {
        match v.first().await {
            Ok(handle) => handle.render(cx),
            Err(e) => panic!("render failed: {e}"),
        }
    }

    async fn render(listing: &ListingResponse, cx: &Cx) -> (String, String) {
        let point = listing_map_point(listing);
        let note = location_note(cx, point.as_ref());
        (html(view! { location_map(point: point) }, cx).await, note)
    }

    #[derive(Clone, Default)]
    struct Logged(Arc<Mutex<Vec<u8>>>);

    impl Write for Logged {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if let Ok(mut lines) = self.0.lock() {
                lines.extend_from_slice(buf);
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Logged {
        type Writer = Self;
        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    #[tokio::test]
    async fn approximate_shows_the_public_point_and_the_after_you_book_copy() {
        let cx = &maps_on().with(topcoat::l10n::locale!("en"));
        let (out, note) = render(
            &listing(Some((18.40741, -77.10313)), Some("approximate")),
            cx,
        )
        .await;
        for expected in [
            r#"data-map="listing""#,
            r#"data-lat="18.40741""#,
            r#"data-lng="-77.10313""#,
            r#"data-precision="approximate""#,
        ] {
            assert!(out.contains(expected), "missing {expected}: {out}");
        }
        assert_eq!(note, "The exact address is shared after you book.");
    }

    #[tokio::test]
    async fn exact_shows_a_pin_and_says_so() {
        let cx = &maps_on().with(topcoat::l10n::locale!("en"));
        let (out, note) = render(&listing(Some((18.4, -77.1)), Some("exact")), cx).await;
        assert!(out.contains(r#"data-precision="exact""#), "{out}");
        assert_eq!(note, "Exact location shown.");
    }

    #[tokio::test]
    async fn unknown_precision_is_never_shown_as_exact() {
        let cx = &maps_on().with(topcoat::l10n::locale!("en"));
        let (out, note) = render(&listing(Some((18.4, -77.1)), None), cx).await;
        assert!(out.contains(r#"data-precision="approximate""#), "{out}");
        assert_eq!(note, "The exact address is shared after you book.");
    }

    #[tokio::test]
    async fn no_coordinates_means_not_mapped_and_no_map() {
        let cx = &maps_on().with(topcoat::l10n::locale!("en"));
        let (out, _) = render(&listing(None, None), cx).await;
        assert!(out.contains("Location not mapped"), "{out}");
        assert!(!out.contains("data-map"), "{out}");
    }

    #[tokio::test]
    async fn out_of_bounds_is_not_mapped_and_logged_with_the_listing_id() {
        let cx = &maps_on().with(topcoat::l10n::locale!("en"));
        let far = listing(Some((40.7128, -74.006)), Some("exact"));
        let logs = Logged::default();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(logs.clone())
            .finish();
        let point = tracing::subscriber::with_default(subscriber, || {
            tracing::callsite::rebuild_interest_cache();
            listing_map_point(&far)
        });
        assert_eq!(point, None);
        let text = match logs.0.lock() {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) => panic!("{e}"),
        };
        assert!(text.contains("WARN"), "{text}");
        assert!(text.contains(&far.id.to_string()), "{text}");
        assert!(
            !text.contains("40.71"),
            "coordinates must not be logged: {text}"
        );
        let (out, _) = render(&far, cx).await;
        assert!(out.contains("Location not mapped"), "{out}");
        assert!(!out.contains("data-map"), "{out}");
    }

    #[tokio::test]
    async fn without_map_config_no_map_but_the_box_stays() {
        let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
        let (out, note) = render(&listing(Some((18.4, -77.1)), Some("approximate")), cx).await;
        assert!(!out.contains("data-map"), "{out}");
        assert!(out.contains("min-h-56"), "{out}");
        assert_eq!(note, "The exact address is shared after you book.");
    }
}

#[cfg(test)]
mod quote_panel_tests {
    use super::{CtaMode, quote_panel};
    use common::booking_request::BookingMode;
    use topcoat::context::Cx;
    use topcoat::view::{View, ViewExt, view};

    async fn render(v: impl View, cx: &Cx) -> String {
        match v.first().await {
            Ok(handle) => handle.render(cx),
            Err(e) => panic!("render failed: {e}"),
        }
    }

    #[tokio::test]
    async fn preview_disables_book_and_enquire_buttons_and_shows_rate_unset() {
        let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
        let out = render(
            view! {
                quote_panel(
                    slug: "draft-villa".to_string(),
                    quote: None,
                    mode: BookingMode::Instant,
                    cta_mode: CtaMode::Preview,
                    rate_unset: true
                )
            },
            cx,
        )
        .await;
        assert!(out.contains("Rate not set"), "{out}");
        assert!(
            out.contains(r#"<button type="button" id="listing-book-cta" disabled"#),
            "{out}"
        );
        assert!(
            out.contains(r#"<button type="button" id="listing-enquire-cta" disabled"#),
            "{out}"
        );
        assert!(
            out.contains(r#"data-testid="preview-disabled-notice""#),
            "{out}"
        );
        assert!(!out.contains("href="), "{out}");
    }

    #[tokio::test]
    async fn live_mode_renders_checkout_and_enquire_links() {
        let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
        let out = render(
            view! {
                quote_panel(
                    slug: "active-villa".to_string(),
                    quote: None,
                    mode: BookingMode::Request,
                    cta_mode: CtaMode::Live {
                        checkout_href: "/checkout/active-villa".to_string(),
                        enquire_href: "/listings/active-villa/enquire".to_string(),
                    },
                    rate_unset: false
                )
            },
            cx,
        )
        .await;
        assert!(out.contains(r#"href="/checkout/active-villa""#), "{out}");
        assert!(
            out.contains(r#"href="/listings/active-villa/enquire""#),
            "{out}"
        );
        assert!(!out.contains("preview-disabled-notice"), "{out}");
    }
}

#[cfg(test)]
mod concierge_addons_tests {
    use super::{CtaMode, listing_addon_price, listing_detail_view};
    use crate::components::date_range_calendar::CalendarProps;
    use chrono::{DateTime, NaiveDate, Utc};
    use common::addon::{AddonDateMode, AddonPricingUnit, ListingAddonDto};
    use common::models::{ListingDetails, ListingResponse};
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;
    use topcoat::context::Cx;
    use topcoat::view::{View, ViewExt, view};
    use uuid::Uuid;

    fn make_addon(
        name: &str,
        unit: AddonPricingUnit,
        price: Option<Decimal>,
        prompt: Option<&str>,
        is_active: bool,
    ) -> ListingAddonDto {
        let now = DateTime::<Utc>::from_timestamp(1_700_000_000, 0).unwrap_or_default();
        ListingAddonDto {
            id: Uuid::now_v7(),
            listing_id: Uuid::now_v7(),
            catalogue_id: None,
            name: name.to_string(),
            description: format!("Description for {name}"),
            pricing_unit: unit,
            unit_price: price,
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 5,
            date_mode: AddonDateMode::Optional,
            note_prompt: prompt.map(str::to_string),
            is_active,
            sort_order: 0,
            created_at: now,
            updated_at: now,
        }
    }

    fn base_listing(listing_details: Option<serde_json::Value>) -> ListingResponse {
        let response: Result<ListingResponse, _> = serde_json::from_value(serde_json::json!({
            "id": Uuid::now_v7(),
            "user_id": Uuid::now_v7(),
            "name": "The Courtyard Studio",
            "listing_structure": "Villa",
            "country": "Jamaica",
            "price_per_night": "650",
            "is_active": true,
            "added_at": "2030-01-01T00:00:00Z",
            "max_guests": 4,
            "bedrooms": 2,
            "beds": 2,
            "full_bathrooms": 2,
            "half_bathrooms": 0,
            "slug": "the-courtyard-studio",
            "base_currency": "USD",
            "minimum_stay": 1,
            "days_between_bookings": 0,
            "guests_included": 1,
            "listing_details": listing_details,
        }));
        match response {
            Ok(listing) => listing,
            Err(e) => panic!("{e}"),
        }
    }

    fn calendar() -> CalendarProps {
        let today = NaiveDate::from_ymd_opt(2030, 1, 1).unwrap_or_default();
        CalendarProps {
            calendar_url_prefix: "/listings/the-courtyard-studio/calendar".to_string(),
            month: today,
            months: 2,
            today,
            ranges: Vec::new(),
            check_in: None,
            check_out: None,
            check_in_id: "reserve-check-in".to_string(),
            check_out_id: "reserve-check-out".to_string(),
        }
    }

    async fn render(v: impl View, cx: &Cx) -> String {
        match v.first().await {
            Ok(handle) => handle.render(cx),
            Err(e) => panic!("render failed: {e}"),
        }
    }

    #[test]
    fn listing_addon_price_covers_all_units_fx_and_missing_rate() {
        let trip = make_addon(
            "Airport Transfer",
            AddonPricingUnit::PerTrip,
            Some(dec!(100.00)),
            None,
            true,
        );
        assert_eq!(
            listing_addon_price(
                &Cx::new().with(topcoat::l10n::locale!("en")),
                &trip,
                "JMD",
                Some(dec!(158.50))
            ),
            "J$15,850.00 per trip"
        );
        assert_eq!(
            listing_addon_price(
                &Cx::new().with(topcoat::l10n::locale!("en")),
                &trip,
                "EUR",
                None
            ),
            "Available in EUR at checkout"
        );

        let night = make_addon(
            "Housekeeping",
            AddonPricingUnit::PerNight,
            Some(dec!(50.00)),
            None,
            true,
        );
        assert_eq!(
            listing_addon_price(
                &Cx::new().with(topcoat::l10n::locale!("en")),
                &night,
                "USD",
                Some(dec!(1.00))
            ),
            "US$50.00 per night"
        );

        let person = make_addon(
            "Snorkel",
            AddonPricingUnit::PerPerson,
            Some(dec!(25.00)),
            None,
            true,
        );
        assert_eq!(
            listing_addon_price(
                &Cx::new().with(topcoat::l10n::locale!("en")),
                &person,
                "USD",
                Some(dec!(1.00))
            ),
            "US$25.00 per guest"
        );

        let person_night = make_addon(
            "Breakfast",
            AddonPricingUnit::PerPersonPerNight,
            Some(dec!(30.00)),
            None,
            true,
        );
        assert_eq!(
            listing_addon_price(
                &Cx::new().with(topcoat::l10n::locale!("en")),
                &person_night,
                "USD",
                Some(dec!(1.00))
            ),
            "US$30.00 per guest / night"
        );

        let stay = make_addon(
            "Grocery",
            AddonPricingUnit::PerStay,
            Some(dec!(80.00)),
            None,
            true,
        );
        assert_eq!(
            listing_addon_price(
                &Cx::new().with(topcoat::l10n::locale!("en")),
                &stay,
                "USD",
                Some(dec!(1.00))
            ),
            "US$80.00 per stay"
        );

        let quote = make_addon(
            "Private Chef",
            AddonPricingUnit::QuoteOnRequest,
            None,
            None,
            true,
        );
        assert_eq!(
            listing_addon_price(
                &Cx::new().with(topcoat::l10n::locale!("en")),
                &quote,
                "USD",
                Some(dec!(1.00))
            ),
            "Quote on request"
        );
    }

    #[tokio::test]
    async fn listing_detail_view_renders_live_addons_and_skips_inactive_and_editorial() {
        let editorial = serde_json::json!({
            "staff_services": {
                "included": [],
                "addons": [
                    { "name": "Stale Editorial Addon", "price": "120", "unit": "each way" }
                ]
            }
        });
        let details = ListingDetails {
            early_bird_offers: vec![common::early_bird::EarlyBirdOffer {
                kind: common::early_bird::EarlyBirdKind::LeadTime { lead_days: 60 },
                percent: dec!(10),
            }],
            listing: base_listing(Some(editorial)),
            images: Vec::new(),
            host_name: None,
            rating_summary: None,
            addons: vec![
                make_addon(
                    "Airport <Transfer>",
                    AddonPricingUnit::PerTrip,
                    Some(dec!(100.00)),
                    Some("Flight & <script>arrival</script>"),
                    true,
                ),
                make_addon(
                    "Private Chef",
                    AddonPricingUnit::QuoteOnRequest,
                    None,
                    None,
                    true,
                ),
                make_addon(
                    "Hidden Inactive",
                    AddonPricingUnit::PerStay,
                    Some(dec!(45.00)),
                    None,
                    false,
                ),
            ],
        };

        let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
        let out = render(
            view! {
                listing_detail_view(
                    details: details,
                    reviews: Vec::new(),
                    calendar: calendar(),
                    quote: None,
                    quote_url: "/listings/the-courtyard-studio/quote".to_string(),
                    cta_mode: CtaMode::Live {
                        checkout_href: "/checkout/the-courtyard-studio".to_string(),
                        enquire_href: "/listings/the-courtyard-studio/enquire".to_string(

                        ),
                    },
                    no_rate_for: None,
                    currency: Some("JMD".to_string()),
                    addon_currency: "JMD".to_string(),
                    addon_fx_rate: Some(dec!(158.50)),
                    default_guests: 2
                )
            },
            cx,
        )
        .await;

        assert!(out.contains(r#"data-testid="services-addons""#), "{out}");
        assert!(out.contains(r#"id="early-bird-notes""#), "{out}");
        assert!(out.contains("Book 60+ days ahead: 10% off"), "{out}");
        assert!(out.contains("J$15,850.00 per trip"), "{out}");
        assert!(out.contains("Private Chef"), "{out}");
        assert!(out.contains("Quote on request"), "{out}");
        assert!(out.contains("Airport &lt;Transfer&gt;"), "{out}");
        assert!(
            out.contains("Flight &amp; &lt;script&gt;arrival&lt;/script&gt;"),
            "{out}"
        );
        assert!(!out.contains("<script>arrival</script>"), "{out}");
        assert!(!out.contains("Stale Editorial Addon"), "{out}");
        assert!(!out.contains("Hidden Inactive"), "{out}");
    }

    #[tokio::test]
    async fn listing_detail_view_falls_back_to_editorial_addons_when_no_active_live_addons() {
        let editorial = serde_json::json!({
            "staff_services": {
                "included": ["Daily housekeeping"],
                "addons": [
                    { "name": "Airport transfer, KIN", "price": "120", "unit": "each way" },
                    { "name": "Pre-arrival grocery stocking" }
                ]
            }
        });
        let details = ListingDetails {
            early_bird_offers: Vec::new(),
            listing: base_listing(Some(editorial)),
            images: Vec::new(),
            host_name: None,
            rating_summary: None,
            addons: vec![make_addon(
                "Inactive Only",
                AddonPricingUnit::PerStay,
                Some(dec!(50.00)),
                None,
                false,
            )],
        };

        let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
        let out = render(
            view! {
                listing_detail_view(
                    details: details,
                    reviews: Vec::new(),
                    calendar: calendar(),
                    quote: None,
                    quote_url: "/admin/listings/1/preview/quote".to_string(),
                    cta_mode: CtaMode::Preview,
                    no_rate_for: None,
                    currency: None,
                    addon_currency: "USD".to_string(),
                    addon_fx_rate: Some(dec!(1.00)),
                    default_guests: 1
                )
            },
            cx,
        )
        .await;

        assert!(out.contains(r#"data-testid="services-addons""#), "{out}");
        assert!(out.contains("Airport transfer, KIN"), "{out}");
        assert!(out.contains("US$120 each way"), "{out}");
        assert!(out.contains("Pre-arrival grocery stocking"), "{out}");
        assert!(out.contains("On request"), "{out}");
        assert!(!out.contains("Inactive Only"), "{out}");
    }

    #[tokio::test]
    async fn listing_detail_view_renders_photo_viewer_steppers_even_with_one_listing_image() {
        let details = ListingDetails {
            early_bird_offers: Vec::new(),
            listing: base_listing(None),
            images: vec![common::models::ListingImageResponse {
                id: Uuid::now_v7(),
                url: "https://storage.googleapis.com/b/listings/only.webp".to_string(),
                name: Some("Pool".to_string()),
                is_primary: false,
            }],
            host_name: None,
            rating_summary: None,
            addons: Vec::new(),
        };

        let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
        let out = render(
            view! {
                listing_detail_view(
                    details: details,
                    reviews: Vec::new(),
                    calendar: calendar(),
                    quote: None,
                    quote_url: "/listings/the-courtyard-studio/quote".to_string(),
                    cta_mode: CtaMode::Preview,
                    no_rate_for: None,
                    currency: None,
                    addon_currency: "USD".to_string(),
                    addon_fx_rate: Some(dec!(1.00)),
                    default_guests: 1
                )
            },
            cx,
        )
        .await;

        assert!(out.contains(r#"id="photo-viewer""#), "{out}");
        assert!(out.contains(r#"data-lightbox-step="-1""#), "{out}");
        assert!(out.contains(r#"data-lightbox-step="1""#), "{out}");
    }
}

#[cfg(test)]
mod early_bird_notes_tests {
    //! The guest notes for a listing's early-bird offers (#146).

    use super::early_bird_notes;
    use chrono::NaiveDate;
    use common::early_bird::{EarlyBirdKind, EarlyBirdOffer};
    use rust_decimal::Decimal;
    use topcoat::context::Cx;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap_or(NaiveDate::MIN)
    }

    fn lead(days: i32, percent: i64) -> EarlyBirdOffer {
        EarlyBirdOffer {
            kind: EarlyBirdKind::LeadTime { lead_days: days },
            percent: Decimal::from(percent),
        }
    }

    fn deadline(
        book_by: NaiveDate,
        from: NaiveDate,
        to: NaiveDate,
        percent: i64,
    ) -> EarlyBirdOffer {
        EarlyBirdOffer {
            kind: EarlyBirdKind::BookingDeadline {
                book_by,
                window_start: from,
                window_end: to,
            },
            percent: Decimal::from(percent),
        }
    }

    fn cx(locale: &str) -> Cx {
        match locale {
            "fr" => Cx::new().with(topcoat::l10n::locale!("fr")),
            "es" => Cx::new().with(topcoat::l10n::locale!("es")),
            _ => Cx::new().with(topcoat::l10n::locale!("en")),
        }
    }

    /// Fluent isolates arguments with invisible marks; compare the words.
    fn clean(text: &str) -> String {
        text.chars()
            .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
            .map(|c| {
                if c == '\u{a0}' || c == '\u{202f}' {
                    ' '
                } else {
                    c
                }
            })
            .collect()
    }

    #[test]
    fn early_bird_notes_sort_by_kind_then_percent() {
        let today = day(2026, 12, 7);
        let offers = [
            deadline(day(2027, 3, 31), day(2027, 12, 20), day(2028, 1, 5), 15),
            lead(30, 5),
            deadline(day(2027, 2, 1), day(2027, 6, 1), day(2027, 6, 30), 20),
            lead(90, 10),
        ];
        let notes: Vec<String> = early_bird_notes(&cx("en"), &offers, today)
            .iter()
            .map(|n| clean(n))
            .collect();
        assert_eq!(
            notes,
            [
                "Book 90+ days ahead: 10% off",
                "Book 30+ days ahead: 5% off",
                "Book by Feb 1: 20% off nights Jun 1 – Jun 30",
                "Book by Mar 31: 15% off nights Dec 20 – Jan 5, 2028",
            ]
        );
    }

    #[test]
    fn early_bird_notes_dates_follow_the_language_and_the_year_rule() {
        let today = day(2026, 12, 7);
        let offers = [deadline(
            day(2027, 3, 31),
            day(2027, 12, 20),
            day(2028, 1, 5),
            10,
        )];
        let fr = clean(&early_bird_notes(&cx("fr"), &offers, today)[0]);
        assert!(fr.contains("31 mars"), "{fr}");
        assert!(
            !fr.contains("2027"),
            "this year and next have no year: {fr}"
        );
        assert!(fr.contains("2028"), "two years out shows the year: {fr}");
        let es = clean(&early_bird_notes(&cx("es"), &offers, today)[0]);
        assert!(es.contains("31 mar"), "{es}");
        assert!(!es.contains("31 mar 2027"), "{es}");

        // From 2027 on, 2028 is "next year" and loses its year too.
        let later = clean(&early_bird_notes(&cx("en"), &offers, day(2027, 1, 2))[0]);
        assert!(!later.contains("2028"), "{later}");
    }

    #[test]
    fn early_bird_notes_are_empty_without_offers() {
        assert!(early_bird_notes(&cx("en"), &[], day(2026, 12, 7)).is_empty());
    }
}
