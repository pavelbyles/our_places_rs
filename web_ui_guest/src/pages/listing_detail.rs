use chrono::{Months, NaiveDate};
use common::addon::ListingAddonDto;
#[cfg(test)]
use common::booking_request::BookingMode;
#[cfg(test)]
use common::listing_details::{CuratedTestimonial, ServiceAddon, SuiteItem};
#[cfg(test)]
use common::models::ListingImageResponse;
use common::models::{ListingDetails, ListingResponse, ReviewResponse};
use rust_decimal::Decimal;
use serde::Deserialize;
use topcoat::{
    Result,
    context::{Cx, memoize, try_base_url},
    metadata::{Image, Metadata, OpenGraph},
    router::{error::not_found, page, parse_query_params, path_param},
    view::{View, component, view},
};
use web_client::get_api_client;
#[cfg(test)]
use web_ui_common::components::domain::listing_detail::{
    Sections, addon_price, booking_cta, core_facts, gallery_layout, guestbook_credit, paragraphs,
    section_links, suites_with_photos, with_topic,
};
use web_ui_common::components::{
    date_range_calendar::{CalendarProps, date_range_calendar, first_of_month},
    domain::{
        listing_detail::{CtaMode, StayQuote, listing_detail_view, photo_alt, quote_panel},
        responsive_image::variant_url,
    },
    json_ld::json_ld,
};
use web_ui_common::site_config::page_title;

use crate::addons::{converted_addon_price, pricing_unit_label};
use crate::quote::public_quote;
use crate::support::{display_currency, guests_or_default, jamaica_today};
use common::app_client::booking_requests::{ApiCallError, api_error_code};

path_param!(slug);

/// Months shown side by side in the booking calendar.
const CALENDAR_MONTHS: u32 = 2;

#[derive(Deserialize, Default)]
struct StayQuery {
    check_in: Option<NaiveDate>,
    check_out: Option<NaiveDate>,
    guests: Option<i32>,
    month: Option<String>,
}

fn stay_query(cx: &Cx) -> StayQuery {
    parse_query_params::<StayQuery>(cx).unwrap_or_default()
}

/// A valid stay: check-out after check-in, check-in not in the past.
fn stay_dates(q: &StayQuery) -> Option<(NaiveDate, NaiveDate)> {
    match (q.check_in, q.check_out) {
        (Some(a), Some(b)) if b > a && a >= jamaica_today() => Some((a, b)),
        _ => None,
    }
}

/// Builds the calendar for `details`, starting at `month`.
async fn calendar_props(
    cx: &Cx,
    details: &ListingDetails,
    month: NaiveDate,
    q: &StayQuery,
) -> CalendarProps {
    let month = first_of_month(month);
    let until = month
        .checked_add_months(Months::new(CALENDAR_MONTHS))
        .unwrap_or(month);
    let ranges = get_api_client(cx)
        .get_unavailable_ranges(details.listing.id, month, until)
        .await
        .unwrap_or_else(|e| {
            // The server re-checks availability at quote and checkout.
            tracing::warn!("calendar availability unavailable: {e}");
            Vec::new()
        });
    CalendarProps {
        calendar_url_prefix: format!("/listings/{}/calendar", details.listing.slug),
        month,
        months: CALENDAR_MONTHS,
        today: jamaica_today(),
        ranges,
        check_in: q.check_in,
        check_out: q.check_out,
        check_in_id: "reserve-check-in".into(),
        check_out_id: "reserve-check-out".into(),
    }
}

fn checkout_href(slug: &str, q: &StayQuery, currency: Option<&str>) -> String {
    let mut href = format!("/checkout/{slug}");
    if let Some((a, b)) = stay_dates(q) {
        href.push_str(&format!("?check_in={a}&check_out={b}"));
        if let Some(g) = q.guests {
            href.push_str(&format!("&guests={g}"));
        }
        if let Some(c) = currency {
            href.push_str(&format!("&currency={c}"));
        }
    }
    href
}

/// The enquiry form's URL, keeping the stay chosen so far.
fn enquire_href(slug: &str, q: &StayQuery) -> String {
    let mut href = format!("/listings/{slug}/enquire");
    if let Some((a, b)) = stay_dates(q) {
        href.push_str(&format!("?check_in={a}&check_out={b}"));
        if let Some(g) = q.guests {
            href.push_str(&format!("&guests={g}"));
        }
    }
    href
}

/// A listing priced for the page.
#[derive(Clone)]
struct Loaded {
    details: ListingDetails,
    /// The currency prices are in: the display currency, or `None` (the
    /// listing's own currency) when there is no rate to it.
    currency: Option<String>,
    /// The display currency that had no exchange rate, for the notice.
    no_rate_for: Option<String>,
    /// Currency code used to render `details.addons` prices.
    addon_currency: String,
    /// FX multiplier converting `listing.base_currency` -> `addon_currency`.
    addon_fx_rate: Option<Decimal>,
}

/// Resolves the currency and FX rate for `details.addons` when a guest display
/// currency is active.
async fn resolve_addon_fx(
    cx: &Cx,
    slug: &str,
    details: &ListingDetails,
    currency: Option<&str>,
) -> (String, Option<Decimal>) {
    let listing_currency = details.listing.base_currency.clone();
    let Some(target) = currency else {
        return (listing_currency, Some(Decimal::ONE));
    };
    let has_fixed_addons = details
        .addons
        .iter()
        .any(|a| a.is_active && !a.pricing_unit.is_quote_on_request() && a.unit_price.is_some());
    if !has_fixed_addons {
        return (target.to_string(), Some(Decimal::ONE));
    }
    let Ok(base_details) = get_api_client(cx).get_listing_by_id(slug, None).await else {
        return (listing_currency, None);
    };
    if base_details
        .listing
        .base_currency
        .eq_ignore_ascii_case(target)
    {
        return (target.to_string(), Some(Decimal::ONE));
    }
    match (
        base_details.listing.price_per_night,
        details.listing.price_per_night,
    ) {
        (Some(base_ppn), Some(conv_ppn))
            if base_ppn > Decimal::ZERO && conv_ppn > Decimal::ZERO =>
        {
            (target.to_string(), Some(conv_ppn / base_ppn))
        }
        _ => (base_details.listing.base_currency, Some(Decimal::ONE)),
    }
}

/// The active listing in the guest's display currency. With no exchange rate
/// to that currency right now, the listing is shown in its own currency
/// (labelled as such) with a notice, rather than failing. Only a listing the
/// API cannot find, or an inactive one, is a 404.
///
/// Memoized per request: the page and [`listing_metadata`] share one API
/// call (spec 102 §1.5.4).
#[memoize(as_ref)]
async fn load(cx: &Cx, slug: &str) -> Result<Loaded> {
    let currency = display_currency(cx).await;
    let api = get_api_client(cx);
    let mut loaded = match api.get_listing_by_id(slug, currency.as_deref()).await {
        Ok(details) => {
            let addon_currency = details.listing.base_currency.clone();
            Loaded {
                details,
                currency,
                no_rate_for: None,
                addon_currency,
                addon_fx_rate: Some(Decimal::ONE),
            }
        }
        Err(e) if api_error_code(&e) == Some("FX_RATE_UNAVAILABLE") => {
            tracing::warn!(slug, currency = ?currency, error = %e, "no exchange rate for the display currency; showing the listing's own currency");
            let details = api
                .get_listing_by_id(slug, None)
                .await
                .map_err(|e| listing_error(slug, None, e))?;
            let addon_currency = details.listing.base_currency.clone();
            Loaded {
                details,
                currency: None,
                no_rate_for: currency,
                addon_currency,
                addon_fx_rate: Some(Decimal::ONE),
            }
        }
        Err(e) => return Err(listing_error(slug, currency.as_deref(), e)),
    };
    if !loaded.details.listing.is_active {
        return Err(not_found().into());
    }
    if loaded.currency.is_some() {
        let (addon_currency, addon_fx_rate) =
            resolve_addon_fx(cx, slug, &loaded.details, loaded.currency.as_deref()).await;
        loaded.addon_currency = addon_currency;
        loaded.addon_fx_rate = addon_fx_rate;
    }
    Ok(loaded)
}

/// The listing's canonical URL, from its slug: a listing also answers at
/// `/listings/<uuid>`, which must not compete with the slug URL (spec 102
/// D10). `None` only without a configured origin (never in a running portal).
pub fn listing_canonical(cx: &Cx, listing: &ListingResponse) -> Option<String> {
    try_base_url(cx).map(|base| base.join(&format!("/listings/{}", listing.slug)))
}

/// The listing's `VacationRental` JSON-LD (spec 102 §1.4), identified by
/// the same slug canonical as the head. `None` without a configured origin,
/// or if it can't be serialized (logged): the page works without it.
fn listing_structured_data(cx: &Cx, details: &ListingDetails) -> Option<serde_json::Value> {
    let canonical = listing_canonical(cx, &details.listing)?;
    serde_json::to_value(crate::seo::json_ld::vacation_rental(details, &canonical))
        .inspect_err(|e| {
            tracing::warn!(listing_id = %details.listing.id, error = %e, "listing JSON-LD not rendered");
        })
        .ok()
}

/// Head metadata for a listing page (spec 102 §1.5.4): its name, a
/// description, the slug canonical and its first photo for previews.
///
/// A load error is not passed on: Topcoat would let it replace the page's
/// own (more accurate) status (plan T1). The page raises the error itself,
/// and the head falls back to the site defaults.
async fn listing_metadata(cx: &Cx) -> Result<Metadata> {
    let raw: &str = slug(cx);
    Ok(match load(cx, raw).await {
        Ok(loaded) => listing_head(cx, &loaded.details),
        Err(e) => {
            tracing::debug!(slug = raw, error = %e, "listing head uses the site defaults");
            Metadata::new()
        }
    })
}

fn listing_head(cx: &Cx, details: &ListingDetails) -> Metadata {
    let listing = &details.listing;
    let head = Metadata::new()
        .title(page_title(&listing.name))
        .description(crate::seo::meta_description(listing));
    let head = match listing_canonical(cx, listing) {
        Some(url) => head.canonical(url),
        None => head,
    };
    match details.images.first() {
        Some(photo) => {
            let url = variant_url(&photo.url, "desktop").unwrap_or_else(|| photo.url.clone());
            head.open_graph(OpenGraph::new().image(Image::new(url).alt(photo_alt(
                &listing.name,
                0,
                photo.name.as_deref(),
            ))))
        }
        None => head,
    }
}

/// A 404 when the API has no such listing; otherwise the failure is logged
/// and shown as an error page (not a misleading "not found").
fn listing_error(slug: &str, currency: Option<&str>, e: anyhow::Error) -> topcoat::Error {
    let status = e.downcast_ref::<ApiCallError>().map(|c| c.status);
    if status == Some(404) {
        not_found().into()
    } else {
        tracing::error!(slug, currency, status, error = ?e, "failed to load listing");
        web_client::app_error(e).into()
    }
}

/// Prepared add-on card model for rendering in [`available_addons_section`].
#[derive(Clone)]
struct AddonCardDisplay {
    id: String,
    name: String,
    description: String,
    unit_label: &'static str,
    price_display: String,
    is_quote_on_request: bool,
    note_prompt: Option<String>,
}

/// Renders the "Available Add-on Services" section from `listing.addons` on
/// the guest listing detail page.
#[component]
pub async fn available_addons_section(
    cx: &Cx,
    /// Active listing add-ons configured by the host.
    addons: Vec<ListingAddonDto>,
    /// Guest display currency code (e.g. `USD`, `JMD`).
    currency: String,
    /// FX multiplier from listing base currency to `currency` (`None` if unavailable).
    fx_rate: Option<Decimal>,
) -> Result<impl View> {
    let _ = cx;
    let items: Vec<AddonCardDisplay> = addons
        .into_iter()
        .filter(|a| a.is_active)
        .map(|a| {
            let is_quote = a.pricing_unit.is_quote_on_request() || a.unit_price.is_none();
            let unit_label = pricing_unit_label(a.pricing_unit);
            let price_display = if is_quote {
                "Quote on request".to_string()
            } else {
                match (a.unit_price, fx_rate) {
                    (Some(price), Some(rate)) => converted_addon_price(price, rate, &currency),
                    _ => format!("Available in {currency} at checkout"),
                }
            };
            AddonCardDisplay {
                id: a.id.to_string(),
                name: a.name,
                description: a.description,
                unit_label,
                price_display,
                is_quote_on_request: is_quote,
                note_prompt: a.note_prompt.filter(|p| !p.trim().is_empty()),
            }
        })
        .collect();
    Ok(view! {
        if !items.is_empty() {
            <section
                id="available-addons"
                aria-labelledby="available-addons-heading"
                class="page-columns border-t border-border py-12"
            >
                <div class="space-y-6">
                    <div class="space-y-2">
                        <p
                            class="text-xs font-medium tracking-[0.22em] text-primary uppercase"
                        >
                            "Enhance your stay"
                        </p>
                        <h2
                            id="available-addons-heading"
                            class="font-serif text-[clamp(28px,3vw,38px)]"
                        >
                            "Available Add-on Services"
                        </h2>
                        <p class="text-sm text-muted-foreground">
                            "Select add-on services at checkout or request a custom host quote."
                        </p>
                    </div>
                    <div class="grid gap-4 md:grid-cols-2">
                        for item in items {
                            <article
                                id=(format!("listing-addon-{}", item.id))
                                class="flex flex-col justify-between gap-3 rounded-[var(--radius-surface,16px)] border border-border bg-card p-5 text-card-foreground"
                            >
                                <div class="space-y-2">
                                    <div class="flex items-start justify-between gap-3">
                                        <h3 class="font-serif text-xl">(item.name)</h3>
                                        if item.is_quote_on_request {
                                            <span
                                                data-addon-quote-badge=""
                                                class="inline-flex shrink-0 rounded-full border border-border bg-muted px-3 py-1 text-xs font-medium"
                                            >
                                                "Quote on request"
                                            </span>
                                        } else {
                                            <span class="shrink-0 text-right font-medium tabular-nums">
                                                (item.price_display)
                                            </span>
                                        }
                                    </div>
                                    <p
                                        class="text-xs font-medium tracking-wide text-muted-foreground uppercase"
                                    >
                                        (item.unit_label)
                                    </p>
                                    if !item.description.is_empty() {
                                        <p class="text-sm text-muted-foreground">
                                            (item.description)
                                        </p>
                                    }
                                </div>
                                if let Some(prompt) = item.note_prompt {
                                    <p
                                        class="rounded-lg bg-muted/50 px-3 py-2 text-xs text-muted-foreground"
                                    >
                                        "Note prompt: "
                                        (prompt)
                                    </p>
                                }
                            </article>
                        }
                    </div>
                </div>
            </section>
        }
    })
}

/// Most photos shown on the page; the rest are in the gallery dialog.
/// Listing detail: gallery, facts, reviews and the booking card.
#[page("/listings/{slug}", with(Metadata::from_fn(listing_metadata)))]
pub async fn listing_detail_page(cx: &Cx) -> Result<impl View> {
    let slug: &str = slug(cx);
    let Loaded {
        details,
        currency,
        no_rate_for,
        addon_currency,
        addon_fx_rate,
    } = load(cx, slug).await?.clone();
    let structured_data = listing_structured_data(cx, &details);
    let q = stay_query(cx);
    let month = q.check_in.unwrap_or_else(jamaica_today);
    let (calendar, reviews) = tokio::join!(
        calendar_props(cx, &details, month, &q),
        get_api_client(cx).get_listing_reviews(details.listing.id, 1, 6)
    );
    let reviews: Vec<ReviewResponse> = reviews.unwrap_or_default();
    let default_guests = guests_or_default(q.guests);
    let quote_url = format!("/listings/{}/quote", details.listing.slug);
    let checkout = checkout_href(&details.listing.slug, &q, currency.as_deref());
    let enquire = enquire_href(&details.listing.slug, &q);
    let breakdown = initial_breakdown(cx, &details, &q, currency.as_deref()).await;
    let active_addons = details.addons.clone();
    Ok(view! {
        listing_detail_view(
            details: details,
            reviews: reviews,
            calendar: calendar,
            quote: breakdown,
            quote_url: quote_url,
            cta_mode: CtaMode::Live { checkout_href: checkout, enquire_href: enquire },
            no_rate_for: no_rate_for,
            currency: currency,
            default_guests: default_guests
        )
        available_addons_section(
            addons: active_addons,
            currency: addon_currency,
            fx_rate: addon_fx_rate
        )
        if let Some(structured_data) = structured_data {
            json_ld(value: structured_data)
        }
    })
}

/// The quote for the request's dates, if they form a valid stay.
async fn initial_breakdown(
    cx: &Cx,
    details: &ListingDetails,
    q: &StayQuery,
    currency: Option<&str>,
) -> StayQuote {
    let (check_in, check_out) = stay_dates(q)?;
    let guests = u32::try_from(guests_or_default(q.guests))
        .unwrap_or(1)
        .max(1);
    Some(
        public_quote(
            cx,
            details.listing.id,
            check_in,
            check_out,
            guests,
            currency,
        )
        .await,
    )
}

/// Quote fragment for the booking card (`hx-get` on date/guest change).
#[page("/listings/{slug}/quote")]
pub async fn listing_quote(cx: &Cx) -> Result<impl View> {
    let slug: &str = slug(cx);
    let Loaded {
        details, currency, ..
    } = load(cx, slug).await?.clone();
    let q = stay_query(cx);
    let breakdown = initial_breakdown(cx, &details, &q, currency.as_deref()).await;
    let href = checkout_href(&details.listing.slug, &q, currency.as_deref());
    let slug = details.listing.slug.clone();
    let mode = details.listing.booking_mode;
    let enquire = enquire_href(&slug, &q);
    let rate_unset = details.listing.price_per_night.is_none();
    Ok(view! {
        quote_panel(
            slug: slug,
            quote: breakdown,
            mode: mode,
            cta_mode: CtaMode::Live { checkout_href: href, enquire_href: enquire },
            rate_unset: rate_unset
        )
    })
}

/// Calendar fragment for prev/next month navigation.
#[page("/listings/{slug}/calendar")]
pub async fn listing_calendar(cx: &Cx) -> Result<impl View> {
    let slug: &str = slug(cx);
    let details = load(cx, slug).await?.details.clone();
    let q = stay_query(cx);
    let month = q
        .month
        .as_deref()
        .and_then(|m| NaiveDate::parse_from_str(&format!("{m}-01"), "%Y-%m-%d").ok())
        .unwrap_or_else(jamaica_today);
    let props = calendar_props(cx, &details, month, &q).await;
    Ok(view! { date_range_calendar(props: props) })
}

#[cfg(test)]
mod booking_mode_cta {
    use super::{BookingMode, booking_cta};

    #[test]
    fn booking_mode_cta_labels_follow_the_mode() {
        assert_eq!(booking_cta(BookingMode::Instant).0, "Reserve");
        assert_eq!(booking_cta(BookingMode::Request).0, "Request to book");
        assert_eq!(booking_cta(BookingMode::Both).0, "Reserve");
        assert!(booking_cta(BookingMode::Both).1.contains("request"));
        assert!(booking_cta(BookingMode::Request).1.contains("not charged"));
    }
}

#[cfg(test)]
mod photo_alt_tests {
    use super::photo_alt;

    #[test]
    fn named_photos_use_their_name_and_others_fall_back() {
        assert_eq!(
            photo_alt("Sea Grape", 0, Some(" Ocean terrace ")),
            "Ocean terrace"
        );
        assert_eq!(photo_alt("Sea Grape", 2, None), "Sea Grape, photo 3");
        assert_eq!(photo_alt("Sea Grape", 0, Some("  ")), "Sea Grape, photo 1");
    }
}

#[cfg(test)]
mod guestbook_tests {
    use super::{CuratedTestimonial, guestbook_credit};

    #[test]
    fn guestbook_credits_skip_missing_parts() {
        let quote = |location: Option<&str>| CuratedTestimonial {
            guest_name: "Danielle".into(),
            location: location.map(str::to_string),
            stay_date: "March 2026".into(),
            quote: "Lovely".into(),
            rating: 5,
        };
        assert_eq!(
            guestbook_credit(&quote(Some("Toronto"))),
            "Danielle · Toronto · March 2026"
        );
        assert_eq!(guestbook_credit(&quote(None)), "Danielle · March 2026");
        assert_eq!(guestbook_credit(&quote(Some(" "))), "Danielle · March 2026");
    }
}

#[cfg(test)]
mod services_tests {
    use super::{ServiceAddon, addon_price, with_topic};
    use rust_decimal::Decimal;

    fn addon(price: Option<Decimal>, unit: Option<&str>) -> ServiceAddon {
        ServiceAddon {
            name: "Airport transfer".into(),
            price,
            unit: unit.map(str::to_string),
        }
    }

    #[test]
    fn addon_prices_use_the_listing_currency_and_unit() {
        assert_eq!(
            addon_price(&addon(Some(Decimal::new(180, 0)), Some("each way")), "USD"),
            "US$180 each way"
        );
        assert_eq!(
            addon_price(&addon(Some(Decimal::new(1250, 0)), None), "JMD"),
            "J$1,250"
        );
        assert_eq!(
            addon_price(&addon(Some(Decimal::new(9950, 2)), Some(" ")), "USD"),
            "US$99.50"
        );
        assert_eq!(addon_price(&addon(None, Some("day")), "USD"), "On request");
        assert_eq!(
            addon_price(&addon(Some(Decimal::new(220, 0)), Some("day")), "USD"),
            "US$220 / day"
        );
        assert_eq!(
            addon_price(&addon(Some(Decimal::new(40, 0)), Some("per guest")), "USD"),
            "US$40 per guest"
        );
    }

    #[test]
    fn topics_are_added_to_the_enquiry_link() {
        assert_eq!(
            with_topic("/listings/x/enquire", "Airport transfer"),
            "/listings/x/enquire?topic=Airport%20transfer"
        );
        assert_eq!(
            with_topic("/listings/x/enquire?check_in=2027-01-10", "Chef & butler"),
            "/listings/x/enquire?check_in=2027-01-10&topic=Chef%20%26%20butler"
        );
    }
}

#[cfg(test)]
mod layout_tests {
    use super::{
        ListingImageResponse, Sections, SuiteItem, paragraphs, section_links, suites_with_photos,
    };
    use uuid::Uuid;

    #[test]
    fn suite_photos_come_only_from_the_listings_own_images() {
        let own = Uuid::now_v7();
        let images = vec![ListingImageResponse {
            id: own,
            url: "https://storage.googleapis.com/b/listings/own".into(),
            name: None,
        }];
        let suite = |image_id| SuiteItem {
            name: "Master".into(),
            bed_configuration: "1 king".into(),
            max_guests: 2,
            features: vec![],
            en_suite: None,
            image_id,
        };
        let resolved = suites_with_photos(
            &[suite(Some(own)), suite(Some(Uuid::now_v7())), suite(None)],
            &images,
        );
        let photos: Vec<_> = resolved.iter().map(|(_, p)| p.as_deref()).collect();
        assert_eq!(
            photos,
            [
                Some("https://storage.googleapis.com/b/listings/own"),
                None,
                None
            ]
        );
    }

    #[test]
    fn descriptions_split_into_paragraphs_on_blank_lines() {
        assert_eq!(
            paragraphs(Some(
                "First line\nstill first.\r\n\r\nSecond.\n\n\n  \nThird."
            )),
            ["First line\nstill first.", "Second.", "Third."]
        );
        assert!(paragraphs(None).is_empty());
        assert!(paragraphs(Some("  ")).is_empty());
    }

    #[test]
    fn the_section_nav_links_only_shown_sections_in_page_order() {
        let ids = |s: &Sections| {
            section_links(s)
                .into_iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&Sections::default()), ["overview", "amenities"]);
        let all = Sections {
            suites: true,
            services: true,
            policies: true,
            reviews: true,
            location: true,
            photos: true,
        };
        assert_eq!(
            ids(&all),
            [
                "overview",
                "suites",
                "amenities",
                "services",
                "policies",
                "reviews",
                "location",
                "photos"
            ]
        );
    }
}

#[cfg(test)]
mod facts_tests {
    use super::core_facts;

    #[test]
    fn a_missing_bed_count_is_left_out() {
        let facts = core_facts(10, 5, 0, 5);
        assert_eq!(facts, ["Up to 10 guests", "5 bedrooms", "5 bathrooms"]);
        assert!(core_facts(10, 5, 6, 5).contains(&"6 beds".to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::gallery_layout;

    /// Grid cells each tile covers from `md` (4 columns x 2 rows).
    fn cells(tile: &str) -> usize {
        let span = |prefix: &str| {
            tile.split_whitespace()
                .find_map(|c| c.strip_prefix(prefix))
                .and_then(|n| n.parse::<usize>().ok())
                .unwrap_or(1)
        };
        span("md:col-span-") * span("md:row-span-")
    }

    #[test]
    fn every_photo_count_fills_the_grid() {
        for count in 1..=8 {
            let (_, tiles) = gallery_layout(count);
            assert_eq!(tiles.len(), count.min(5), "{count} photos");
            assert_eq!(
                tiles.iter().map(|(t, _)| cells(t)).sum::<usize>(),
                8,
                "{count} photos"
            );
        }
        assert!(gallery_layout(0).1.is_empty());
    }

    #[test]
    fn phones_show_only_the_first_photo() {
        let (_, tiles) = gallery_layout(5);
        assert!(!tiles[0].0.contains("hidden"));
        assert!(tiles[1..].iter().all(|(t, _)| t.starts_with("hidden ")));
    }

    /// Each tile's `sizes` matches its width, so the browser loads the photo
    /// variant nearest the drawn size rather than one for the whole screen.
    #[test]
    fn tile_sizes_match_their_column_span() {
        for count in 1..=8 {
            for (tile, sizes) in gallery_layout(count).1 {
                let cols = tile
                    .split_whitespace()
                    .find_map(|c| c.strip_prefix("md:col-span-"))
                    .and_then(|n| n.parse::<usize>().ok())
                    .unwrap_or(1);
                let capped = format!("(min-width: 1540px) {}px", 1492 / 4 * cols);
                let md = format!("(min-width: 768px) {}vw", cols * 25);
                assert!(sizes.starts_with(&capped), "{count}: {tile} -> {sizes}");
                assert!(
                    cols == 4 || sizes.contains(&md),
                    "{count}: {tile} -> {sizes}"
                );
                assert!(sizes.ends_with("100vw"), "{count}: {tile} -> {sizes}");
            }
        }
    }
}

#[cfg(test)]
#[path = "listing_detail_seo_tests.rs"]
mod listing_detail_seo_tests;

#[cfg(test)]
mod available_addons_tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use common::addon::{AddonDateMode, AddonPricingUnit};
    use rust_decimal_macros::dec;
    use topcoat::view::ViewExt;
    use uuid::Uuid;

    fn make_addon(
        name: &str,
        unit: AddonPricingUnit,
        price: Option<Decimal>,
        prompt: Option<&str>,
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
            is_active: true,
            sort_order: 0,
            created_at: now,
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn renders_all_pricing_units_converted_currency_and_escaped_fields()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let addons = vec![
            make_addon(
                "Airport <Transfer>",
                AddonPricingUnit::PerTrip,
                Some(dec!(100.00)),
                Some("Flight & <script>arrival</script>"),
            ),
            make_addon(
                "Daily Housekeeping",
                AddonPricingUnit::PerNight,
                Some(dec!(50.00)),
                None,
            ),
            make_addon(
                "Snorkel Gear",
                AddonPricingUnit::PerPerson,
                Some(dec!(25.00)),
                None,
            ),
            make_addon(
                "Breakfast Plan",
                AddonPricingUnit::PerPersonPerNight,
                Some(dec!(30.00)),
                None,
            ),
            make_addon(
                "Grocery Pre-Stocking",
                AddonPricingUnit::PerStay,
                Some(dec!(80.00)),
                None,
            ),
            make_addon("Private Chef", AddonPricingUnit::QuoteOnRequest, None, None),
        ];

        let cx = &Cx::default();
        let handle = view! {
            available_addons_section(
                addons: addons,
                currency: "JMD".to_string(),
                fx_rate: Some(dec!(158.50))
            )
        }
        .first()
        .await
        .map_err(|e| format!("render failed: {e}"))?;
        let html = handle.render(cx);

        assert!(html.contains("Available Add-on Services"), "{html}");
        assert!(html.contains("JMD $15,850.00"), "{html}");
        assert!(html.contains("per trip"), "{html}");
        assert!(html.contains("per night"), "{html}");
        assert!(html.contains("per guest"), "{html}");
        assert!(html.contains("per guest / night"), "{html}");
        assert!(html.contains("per stay"), "{html}");
        assert!(html.contains("Quote on request"), "{html}");
        assert!(html.contains("Airport &lt;Transfer&gt;"), "{html}");
        assert!(
            html.contains("Flight &amp; &lt;script&gt;arrival&lt;/script&gt;"),
            "{html}"
        );
        assert!(!html.contains("<script>arrival</script>"), "{html}");
        Ok(())
    }
}
