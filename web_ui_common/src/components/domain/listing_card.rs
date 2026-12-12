//! Portrait villa card for listing grids (docs/design/guest-theme.md §4).

use common::models::StayTotal;
use common::query::urlencode;
use rust_decimal::Decimal;
use topcoat::{
    Result,
    view::{Attributes, View, attributes, class, component, view},
};

use super::responsive_image::responsive_image;
use crate::components::map::MapPoint;
use crate::components::star_rating::star_rating;
use crate::l10n::money::{MoneyStyle, format_money};
use crate::l10n::{active_or_en, plain, prefix, t};
use topcoat::context::Cx;

/// A listing's host, for "Hosted by" links to `/listings?host={slug}`.
#[derive(Debug, Clone, PartialEq)]
pub struct HostLink {
    /// Display name.
    pub name: String,
    /// Unique public handle.
    pub slug: String,
}

impl HostLink {
    /// `/listings?host={slug}`.
    pub fn href(&self, cx: &Cx) -> String {
        format!("{}/listings?host={}", prefix(cx), urlencode(&self.slug))
    }
}

/// What a [`listing_card`] shows.
#[derive(Debug, Clone, PartialEq)]
pub struct ListingSummary {
    /// URL slug, used for `/listings/{slug}`.
    pub slug: String,
    /// Listing name.
    pub name: String,
    /// Primary photo URL, if any.
    pub image_url: Option<String>,
    /// Nightly rate in `currency`; `None` when the listing has none, which
    /// the card shows as unavailable rather than as an amount.
    pub nightly: Option<Decimal>,
    /// Currency of `price`.
    pub currency: String,
    /// Country.
    pub country: String,
    /// City, if known.
    pub city: Option<String>,
    /// Maximum guests.
    pub max_guests: i32,
    /// Bedrooms.
    pub bedrooms: i32,
    /// Full bathrooms.
    pub full_bathrooms: i32,
    /// Average rating, if the listing has reviews.
    pub rating: Option<f64>,
    /// Number of reviews.
    pub review_count: Option<i64>,
    /// The host, when known.
    pub host: Option<HostLink>,
    /// Set when search could not quote this listing in the chosen currency:
    /// the card shows "Price unavailable in {code}" instead of an amount.
    pub price_unavailable_in: Option<String>,
    /// What the searched stay costs here, when it could be priced.
    pub stay_total: Option<StayTotal>,
    /// Whether this card comes from a search with dates.
    pub stay_searched: bool,
    /// The search, as a query string, for the card's links to carry.
    pub search_query: Option<String>,
    /// The public point for the search map; `None` when the listing has no
    /// coordinates or they lie outside the mapped area.
    pub map_point: Option<MapPoint>,
}

/// What a card's links carry from a search, as the guest gave it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchLink {
    /// First night of the stay.
    pub check_in: Option<String>,
    /// Departure date of the stay.
    pub check_out: Option<String>,
    /// Party size.
    pub guests: Option<String>,
    /// Display currency.
    pub currency: Option<String>,
}

impl SearchLink {
    /// The query string, or `None` when there's nothing to carry. Dates count
    /// only as a pair, and a stay with no guest count is priced for one guest,
    /// so the link says so and the next page agrees.
    pub fn query(&self) -> Option<String> {
        let given = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let dates = given(&self.check_in).zip(given(&self.check_out));
        let guests = given(&self.guests).or_else(|| dates.as_ref().map(|_| "1".to_string()));
        let mut pairs: Vec<(&str, String)> = Vec::new();
        if let Some((check_in, check_out)) = dates {
            pairs.push(("check_in", check_in));
            pairs.push(("check_out", check_out));
        }
        if let Some(guests) = guests {
            pairs.push(("guests", guests));
        }
        if let Some(currency) = given(&self.currency) {
            pairs.push(("currency", currency));
        }
        (!pairs.is_empty()).then(|| {
            pairs
                .iter()
                .map(|(key, value)| format!("{key}={}", urlencode(value)))
                .collect::<Vec<_>>()
                .join("&")
        })
    }
}

/// The lines a card shows about a searched stay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StayTotalLines {
    /// The total, and what it includes.
    Total {
        /// E.g. `USD $3,420.00 total for 5 nights`.
        amount: String,
        /// E.g. `Includes taxes, fees and a USD $500.00 refundable deposit`.
        includes: String,
    },
    /// The stay was searched, but this listing couldn't be priced.
    Unavailable,
}

impl ListingSummary {
    /// The card's price line in the request's language: `Ok("US$1,650")`,
    /// or `Err("Price unavailable in JMD")` when no rate could quote it or
    /// it cannot be formatted (never a made-up amount).
    pub fn price_text(&self, cx: &Cx) -> std::result::Result<String, String> {
        let unavailable = |code: &str| plain(cx, t!(card_price_unavailable, currency: code));
        if let Some(code) = &self.price_unavailable_in {
            return Err(unavailable(code));
        }
        let Some(nightly) = self.nightly else {
            tracing::warn!(slug = %self.slug, "listing has no nightly rate");
            return Err(unavailable(&self.currency));
        };
        format_money(
            active_or_en(cx),
            &self.currency,
            nightly,
            MoneyStyle::Headline,
        )
        .map_err(|error| {
            tracing::error!(slug = %self.slug, %error, "nightly rate could not be formatted");
            unavailable(&self.currency)
        })
    }

    /// `/{locale}/listings/{slug}`, carrying any search.
    pub fn href(&self, cx: &Cx) -> String {
        let base = format!("{}/listings/{}", prefix(cx), self.slug);
        match &self.search_query {
            Some(query) => format!("{base}?{query}"),
            None => base,
        }
    }

    /// The lines about a searched stay. `None` with no dates, and when a missing
    /// rate already says "Price unavailable" on the card.
    /// A total that cannot be formatted is shown as unavailable.
    pub fn stay_total_lines(&self, cx: &Cx) -> Option<StayTotalLines> {
        match &self.stay_total {
            Some(total) => {
                let locale = active_or_en(cx);
                let item = |amount| format_money(locale, &total.currency, amount, MoneyStyle::Item);
                let lines = item(total.total_amount).and_then(|amount| {
                    let includes = if total.damage_deposit > Decimal::ZERO {
                        let deposit = item(total.damage_deposit)?;
                        plain(cx, t!(card_includes_deposit, deposit))
                    } else {
                        plain(cx, t!(card_includes))
                    };
                    let amount = plain(cx, t!(card_stay_total, amount, nights: total.nights));
                    Ok(StayTotalLines::Total { amount, includes })
                });
                Some(lines.unwrap_or_else(|error| {
                    tracing::error!(slug = %self.slug, %error, "stay total could not be formatted");
                    StayTotalLines::Unavailable
                }))
            }
            None => (self.stay_searched && self.price_unavailable_in.is_none())
                .then_some(StayTotalLines::Unavailable),
        }
    }

    /// The "Early bird −10%" badge on a dated search card (#146). `None`
    /// without dates, so undated "from" cards never show it.
    pub fn early_bird_badge(&self, cx: &Cx) -> Option<String> {
        self.stay_total
            .as_ref()
            .and_then(|total| total.early_bird_percent)
            .map(|percent| {
                let percent = crate::components::domain::price_breakdown::percent_text(
                    active_or_en(cx),
                    percent,
                );
                plain(cx, t!(card_early_bird_badge, percent))
            })
    }

    /// "City, Country", or just the country.
    pub fn location(&self) -> String {
        match &self.city {
            Some(city) => format!("{city}, {}", self.country),
            None => self.country.clone(),
        }
    }

    /// "4 Guests · 2 Bedrooms · 2 Baths", in the request's language.
    pub fn specs(&self, cx: &Cx) -> String {
        plain(
            cx,
            t!(
                card_specs,
                guests: self.max_guests,
                bedrooms: self.bedrooms,
                baths: self.full_bathrooms
            ),
        )
    }
}

/// A listing card: 4:5 photo, serif name, location and specs, rating, and
/// "from {price} per night" with a View Listing link. Unlike the legacy card,
/// it shows no invented rating or amenities.
#[component]
pub async fn listing_card(
    cx: &Cx,
    /// The listing to show.
    listing: ListingSummary,
    /// Extra HTML attributes for the root element; `class` is merged with the defaults.
    #[default]
    mut attrs: Attributes,
) -> Result<impl View> {
    let href = listing.href(cx);
    let location = listing.location();
    let specs = listing.specs(cx);
    let price = listing.price_text(cx);
    let stay_lines = listing.stay_total_lines(cx);
    let ListingSummary {
        name,
        image_url,
        rating,
        review_count,
        ..
    } = listing;
    let alt = name.clone();
    Ok(view! {
        <article class=(class!("flex flex-col gap-3", attrs.remove("class"))) (attrs)>
            <a
                href=(href.clone())
                tabindex="-1"
                aria-hidden="true"
                class="block overflow-hidden rounded-[var(--radius-media,12px)] bg-photo-placeholder aspect-[4/5]"
            >
                if let Some(src) = image_url {
                    responsive_image(
                        src: src,
                        alt: alt,
                        sizes: Some(
                            "(min-width: 1024px) 33vw, (min-width: 640px) 50vw, 100vw".to_string(

                            ),
                        )
                    )
                }
            </a>
            <div class="flex items-start justify-between gap-3">
                <h3 class="font-serif text-[22px] leading-tight">
                    <a href=(href.clone()) class="text-foreground hover:underline">
                        (name)
                    </a>
                </h3>
                star_rating(rating: rating, review_count: review_count)
            </div>
            <p class="text-sm text-muted-foreground">
                (location)
                " · "
                (specs)
            </p>
            <div class="flex items-center justify-between">
                match price {
                    Ok(price) => {
                        <p class="text-sm">
                            <span class="text-muted-foreground">(t!(card_from)) " "</span>
                            <span class="font-medium">(price)</span>
                            <span class="text-muted-foreground">" " (t!(card_per_night))</span>
                        </p>
                    }
                    Err(unavailable) => {
                        <p
                            class="text-sm text-muted-foreground"
                            data-price-unavailable=""
                        >
                            (unavailable)
                        </p>
                    }
                }
                <a href=(href) class="text-sm font-medium">(t!(card_view_listing))</a>
            </div>
            match stay_lines {
                Some(StayTotalLines::Total { amount, includes }) => {
                    <div data-stay-total="">
                        <p class="text-sm font-medium">(amount)</p>
                        <p class="text-xs text-muted-foreground">(includes)</p>
                    </div>
                }
                Some(StayTotalLines::Unavailable) => {
                    <p
                        class="text-sm text-muted-foreground"
                        data-stay-total-unavailable=""
                    >
                        (t!(card_total_unavailable))
                    </p>
                }
                None => {

                }
            }
        </article>
    })
}

impl From<&common::models::ListingResponse> for ListingSummary {
    fn from(l: &common::models::ListingResponse) -> Self {
        Self {
            slug: l.slug.clone(),
            name: l.name.clone(),
            image_url: l.primary_image_url.clone(),
            nightly: l.price_per_night,
            currency: l.base_currency.clone(),
            country: l.country.clone(),
            city: l.city.clone(),
            max_guests: l.max_guests,
            bedrooms: l.bedrooms,
            full_bathrooms: l.full_bathrooms,
            rating: l.overall_rating,
            review_count: None,
            host: l
                .owner_name
                .clone()
                .zip(l.owner_slug.clone())
                .map(|(name, slug)| HostLink { name, slug }),
            price_unavailable_in: l.price_unavailable_in.clone(),
            stay_total: l.stay_total.clone(),
            stay_searched: false,
            search_query: None,
            map_point: MapPoint::of_listing(l),
        }
    }
}

/// The marker data for a result card's wrapper (`#listing-card-{slug}`,
/// spec 103 §1.6): the public point, its precision, the badge price and the
/// name. Nothing when the listing has no point, so it gets no marker.
pub fn listing_card_map_attrs(cx: &Cx, listing: &ListingSummary) -> Attributes {
    match listing.map_point {
        Some(point) => {
            let price = listing
                .price_text(cx)
                .unwrap_or_else(|unavailable| unavailable);
            attributes! {
                data-map-lat=(point.lat.to_string())
                data-map-lng=(point.lng.to_string())
                data-map-precision=(point.precision_str())
                data-map-price=(price)
                data-map-name=(listing.name.clone())
            }
        }
        None => Attributes::default(),
    }
}

/// The compact card a search map popup shows (spec 103 §1.6): photo, name,
/// price or stay total, and a link carrying the search. `map.js` clones it
/// into the popup, so no HTML is ever built in JavaScript.
#[component]
pub async fn map_card_template(
    cx: &Cx,
    /// The listing to show.
    listing: ListingSummary,
) -> Result<impl View> {
    let href = listing.href(cx);
    let price = listing.price_text(cx);
    let total = match listing.stay_total_lines(cx) {
        Some(StayTotalLines::Total { amount, .. }) => Some(amount),
        _ => None,
    };
    let ListingSummary {
        slug,
        name,
        image_url,
        ..
    } = listing;
    let alt = name.clone();
    Ok(view! {
        <template data-map-card=(slug)>
            <a href=(href) class="flex w-64 gap-3 text-foreground no-underline">
                <span class="block size-20 shrink-0 overflow-hidden rounded-lg bg-photo-placeholder">
                    if let Some(src) = image_url {
                        responsive_image(src: src, alt: alt, sizes: Some("80px".to_string()))
                    }
                </span>
                <span class="flex min-w-0 flex-col gap-1">
                    <span class="truncate font-serif text-base leading-tight">(name)</span>
                    match price {
                        Ok(price) => {
                            <span class="text-sm">
                                <span class="font-medium">(price)</span>
                                <span class="text-muted-foreground">" " (t!(card_per_night))</span>
                            </span>
                        }
                        Err(unavailable) => {
                            <span class="text-sm text-muted-foreground">(unavailable)</span>
                        }
                    }
                    if let Some(total) = total {
                        <span class="text-xs text-muted-foreground">(total)</span>
                    }
                    <span class="text-sm font-medium text-primary">(t!(card_view_listing))</span>
                </span>
            </a>
        </template>
    })
}

#[cfg(test)]
mod stay_card_tests {
    use super::super::villa_card::villa_card;
    use super::*;
    use topcoat::context::Cx;
    use topcoat::view::ViewExt;

    fn summary() -> ListingSummary {
        ListingSummary {
            slug: "sea-grape".into(),
            name: "Sea Grape".into(),
            image_url: None,
            nightly: Some(Decimal::from(650)),
            currency: "USD".into(),
            country: "Jamaica".into(),
            city: None,
            max_guests: 4,
            bedrooms: 2,
            full_bathrooms: 2,
            rating: None,
            review_count: None,
            host: None,
            price_unavailable_in: None,
            stay_total: None,
            stay_searched: false,
            search_query: None,
            map_point: None,
        }
    }

    #[test]
    fn price_text_has_one_unambiguous_prefix() {
        assert_eq!(
            summary().price_text(&Cx::new().with(topcoat::l10n::locale!("en"))),
            Ok("US$650".to_string())
        );
        let jmd = ListingSummary {
            currency: "JMD".into(),
            ..summary()
        };
        assert_eq!(
            jmd.price_text(&Cx::new().with(topcoat::l10n::locale!("en"))),
            Ok("J$650".to_string())
        );
    }

    #[test]
    fn specs_name_bedrooms_as_bedrooms() {
        assert_eq!(
            summary().specs(&Cx::new().with(topcoat::l10n::locale!("en"))),
            "4 Guests · 2 Bedrooms · 2 Baths"
        );
    }

    fn total(nights: i32, deposit: Decimal) -> StayTotal {
        StayTotal {
            nights,
            total_amount: Decimal::new(342_050, 2),
            damage_deposit: deposit,
            currency: "USD".into(),
            early_bird_percent: None,
        }
    }

    async fn html(v: impl View, cx: &Cx) -> String {
        match v.first().await {
            Ok(handle) => handle.render(cx),
            Err(e) => panic!("render failed: {e}"),
        }
    }

    async fn both_cards(listing: ListingSummary) -> [String; 2] {
        let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
        let other = listing.clone();
        [
            html(view! { listing_card(listing: listing) }, cx).await,
            html(view! { villa_card(listing: other) }, cx).await,
        ]
    }

    #[tokio::test]
    async fn a_total_with_a_deposit_keeps_its_cents_and_names_the_deposit() {
        let listing = ListingSummary {
            stay_total: Some(total(5, Decimal::new(50_000, 2))),
            stay_searched: true,
            ..summary()
        };
        for out in both_cards(listing).await {
            assert!(out.contains("US$3,420.50 total for 5 nights"), "{out}");
            assert!(
                out.contains("Includes taxes, fees and a US$500.00 refundable deposit"),
                "{out}"
            );
            assert!(out.contains("US$650"), "the nightly line stays: {out}");
        }
    }

    #[tokio::test]
    async fn a_total_without_a_deposit_doesnt_mention_one() {
        let listing = ListingSummary {
            stay_total: Some(total(1, Decimal::ZERO)),
            stay_searched: true,
            ..summary()
        };
        for out in both_cards(listing).await {
            assert!(out.contains("US$3,420.50 total for 1 night"), "{out}");
            assert!(!out.contains("1 nights"), "{out}");
            assert!(out.contains("Includes taxes and fees"), "{out}");
            assert!(!out.contains("deposit"), "{out}");
        }
    }

    #[tokio::test]
    async fn a_searched_stay_with_no_total_says_so() {
        let listing = ListingSummary {
            stay_searched: true,
            ..summary()
        };
        for out in both_cards(listing).await {
            assert!(out.contains("Total unavailable for these dates"), "{out}");
        }
    }

    #[tokio::test]
    async fn a_missing_rate_says_price_unavailable_and_not_total_unavailable() {
        let listing = ListingSummary {
            stay_searched: true,
            price_unavailable_in: Some("JMD".into()),
            ..summary()
        };
        for out in both_cards(listing).await {
            assert!(out.contains("Price unavailable in JMD"), "{out}");
            assert!(!out.contains("Total unavailable"), "{out}");
        }
    }

    #[tokio::test]
    async fn with_no_search_the_cards_dont_change() {
        for out in both_cards(summary()).await {
            assert!(!out.contains("total for"), "{out}");
            assert!(!out.contains("Total unavailable"), "{out}");
            assert!(!out.contains("data-stay-total"), "{out}");
            assert!(out.contains(r#"href="/en/listings/sea-grape""#), "{out}");
        }
    }

    #[tokio::test]
    async fn links_carry_the_search() {
        let listing = ListingSummary {
            search_query: Some("check_in=2030-08-01&check_out=2030-08-04&guests=2".into()),
            ..summary()
        };
        for out in both_cards(listing).await {
            assert!(
                out.contains(
                    r#"href="/en/listings/sea-grape?check_in=2030-08-01&amp;check_out=2030-08-04&amp;guests=2""#
                ),
                "{out}"
            );
        }
    }

    fn link(check_in: &str, check_out: &str, guests: &str, currency: &str) -> SearchLink {
        let some = |v: &str| Some(v.to_string());
        SearchLink {
            check_in: some(check_in),
            check_out: some(check_out),
            guests: some(guests),
            currency: some(currency),
        }
    }

    #[test]
    fn dates_with_no_guests_link_as_one_guest() {
        assert_eq!(
            link("2030-08-01", "2030-08-04", "", "").query().as_deref(),
            Some("check_in=2030-08-01&check_out=2030-08-04&guests=1")
        );
    }

    #[test]
    fn empty_values_are_left_out() {
        assert_eq!(link("", "", "", "").query(), None);
        assert_eq!(SearchLink::default().query(), None);
        assert_eq!(link("", "", "2", "").query().as_deref(), Some("guests=2"));
        assert_eq!(
            link("", "", "", "JMD").query().as_deref(),
            Some("currency=JMD")
        );
        // One date isn't a stay.
        assert_eq!(link("2030-08-01", "", "", "").query(), None);
    }

    #[test]
    fn hostile_values_stay_inside_their_own_parameter() {
        for value in ["a&currency=XXX#", "a+b", "a=b", "a\"b", "a<b"] {
            let query = link("", "", value, "").query().unwrap_or_default();
            assert_eq!(query.matches('&').count(), 0, "{query}");
            assert_eq!(query.matches('=').count(), 1, "{query}");
            assert!(!query.contains('#'), "{query}");
            assert!(!query.contains('<'), "{query}");
            assert!(!query.contains('"'), "{query}");
            let encoded = query.trim_start_matches("guests=");
            assert_eq!(encoded, urlencode(value));
        }
    }
}
