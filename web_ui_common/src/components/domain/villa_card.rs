//! Compact villa card and the horizontal carousel that pages through them.
//!
//! The card is a fixed-width portrait photo with a centred, letter-spaced
//! name and a dotted spec line ("Up to 5 Bedrooms · 5 Bathrooms · 10 Guests").
//! The carousel is a scroll-snap track; its arrow buttons are wired by
//! `ui.js` through `data-carousel*` attributes (strict CSP: no inline script).
//! Without JavaScript the arrows stay hidden and the track still scrolls.

use topcoat::{
    Result,
    view::{Attributes, View, attributes, class, component, view},
};

use super::listing_card::{ListingSummary, StayTotalLines};
use super::responsive_image::responsive_image;
use crate::l10n::{plain, t};
use topcoat::context::Cx;

/// Spec parts shown under a [`villa_card`]'s name, e.g.
/// `["Up to 5 Bedrooms", "5 Bathrooms", "10 Guests"]`.
pub fn villa_specs(cx: &Cx, listing: &ListingSummary) -> [String; 3] {
    [
        plain(cx, t!(villa_spec_bedrooms, count: listing.bedrooms)),
        plain(cx, t!(villa_spec_bathrooms, count: listing.full_bathrooms)),
        plain(cx, t!(villa_spec_guests, count: listing.max_guests)),
    ]
}

/// A compact villa card: 4:5 photo, uppercase tracked name, location, a
/// "Hosted by" link to the host's listings, a dotted spec line, and
/// "from {price} / night". The photo and name link to the listing.
#[component]
pub async fn villa_card(
    cx: &Cx,
    /// The listing to show.
    listing: ListingSummary,
    /// Fill the width of a grid cell instead of the carousel's fixed width.
    #[default]
    fluid: bool,
    /// Extra HTML attributes for the root element; `class` is merged with the defaults.
    #[default]
    mut attrs: Attributes,
) -> Result<impl View> {
    let href = listing.href(cx);
    let location = listing.location();
    let specs = villa_specs(cx, &listing);
    let price = listing.price_text(cx);
    let stay_lines = listing.stay_total_lines(cx);
    let early_bird_badge = listing.early_bird_badge(cx);
    let ListingSummary {
        name,
        image_url,
        host,
        ..
    } = listing;
    let alt = name.clone();
    Ok(view! {
        <article
            class=(class!(
                "group flex shrink-0 snap-start flex-col",
                "w-full" if fluid else "w-[240px] sm:w-[280px]",
                attrs.remove("class"),
            ))
            (attrs)
        >
            <a
                href=(href.clone())
                tabindex="-1"
                aria-hidden="true"
                class="block aspect-[4/5] overflow-hidden rounded-[var(--radius-media,12px)] bg-photo-placeholder"
            >
                if let Some(src) = image_url {
                    responsive_image(
                        src: src,
                        alt: alt,
                        sizes: Some("(min-width: 640px) 280px, 240px".to_string()),
                        attrs: attributes! {
                            class="transition-transform duration-700 ease-out group-hover:scale-[1.04] motion-reduce:transition-none"
                        }
                    )
                }
            </a>
            <div class="flex flex-col items-center gap-1.5 px-2 pt-5 text-center">
                <h3 class="text-sm font-semibold tracking-[0.16em] uppercase">
                    <a
                        href=(href.clone())
                        class="text-foreground hover:underline underline-offset-4"
                    >
                        (name)
                    </a>
                </h3>
                <p class="text-xs text-muted-foreground">(location)</p>
                if let Some(host) = host {
                    <p class="text-xs text-muted-foreground">
                        (t!(villa_hosted_by)) " "
                        <a
                            href=(host.href(cx))
                            data-host-link=""
                            class="font-medium text-foreground hover:underline underline-offset-4"
                        >
                            (host.name)
                        </a>
                    </p>
                }
                <ul
                    class="flex flex-wrap justify-center gap-x-2 text-xs text-link"
                    aria-label=(plain(cx, t!(villa_size_label)))
                >
                    for (i, spec) in specs.into_iter().enumerate() {
                        <li class="flex items-center gap-2">
                            if i > 0 {
                                <span
                                    aria-hidden="true"
                                    class="size-1 rounded-full bg-muted-foreground/60"
                                ></span>
                            }
                            (spec)
                        </li>
                    }
                </ul>
                <p class="mt-2 flex items-center gap-3 text-xs">
                    match price {
                        Ok(price) => {
                            <span>
                                <span class="text-muted-foreground">(t!(card_from)) " "</span>
                                <span class="font-medium">(price)</span>
                                <span class="text-muted-foreground">" " (t!(card_per_night_short))</span>
                            </span>
                        }
                        Err(unavailable) => {
                            <span
                                class="text-muted-foreground"
                                data-price-unavailable=""
                            >
                                (unavailable)
                            </span>
                        }
                    }
                </p>
                match stay_lines {
                    Some(StayTotalLines::Total { amount, includes }) => {
                        <div data-stay-total="" class="space-y-0.5 text-xs">
                            <p class="font-medium">(amount)</p>
                            <p class="text-muted-foreground">(includes)</p>
                        </div>
                    }
                    Some(StayTotalLines::Unavailable) => {
                        <p
                            class="text-xs text-muted-foreground"
                            data-stay-total-unavailable=""
                        >
                            (t!(card_total_unavailable))
                        </p>
                    }
                    None => {

                    }
                }
                if let Some(badge) = early_bird_badge {
                    <span
                        data-early-bird-badge=""
                        class="inline-flex rounded-full border border-border px-2 py-0.5 text-xs font-medium"
                    >
                        (badge)
                    </span>
                }
            </div>
        </article>
    })
}

/// Chevron icon for the carousel arrows; `left` flips it.
fn chevron(left: bool) -> &'static str {
    if left {
        "M15 18l-6-6 6-6"
    } else {
        "M9 18l6-6-6-6"
    }
}

/// A horizontally scrolling row of [`villa_card`]s with previous/next arrow
/// buttons. Each card is wrapped in `#listing-card-{slug}`.
#[component]
pub async fn villa_carousel(
    cx: &Cx,
    /// The listings to show, in order.
    listings: Vec<ListingSummary>,
    /// `id` of the scrolling track (the arrows' `aria-controls`).
    track_id: String,
    /// Accessible name of the track; "Villas" in the request's language
    /// when not given.
    #[default]
    label: Option<String>,
) -> Result<impl View> {
    // Arrows sit on the middle of the photos: card width × 5/4 ÷ 2.
    let arrow = "absolute top-[150px] z-10 grid size-11 -translate-y-1/2 place-items-center rounded-full border border-border bg-card/85 text-foreground shadow-sm backdrop-blur transition hover:scale-105 hover:bg-card focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-primary disabled:pointer-events-none disabled:opacity-0 sm:top-[175px]";
    Ok(view! {
        <div class="relative" data-carousel="">
            for (step, aria, side) in [
                ("-1", plain(cx, t!(villa_previous)), "left-2"),
                ("1", plain(cx, t!(villa_next)), "right-2"),
            ] {
                <button
                    type="button"
                    hidden=""
                    data-carousel-step=(step)
                    aria-label=(aria)
                    aria-controls=(track_id.clone())
                    class=(class!(arrow, side))
                >
                    <svg
                        viewBox="0 0 24 24"
                        class="size-5"
                        fill="none"
                        stroke="currentColor"
                        stroke-width="1.75"
                        stroke-linecap="round"
                        stroke-linejoin="round"
                        aria-hidden="true"
                    >
                        <path d=(chevron(step == "-1")) />
                    </svg>
                </button>
            }
            <div
                id=(track_id.clone())
                data-carousel-track=""
                role="region"
                aria-label=(label.unwrap_or_else(|| plain(cx, t!(villa_carousel_label))))
                tabindex="0"
                class="flex snap-x snap-mandatory scroll-px-1 gap-6 overflow-x-auto px-1 pb-4 outline-none motion-safe:scroll-smooth [scrollbar-width:none] focus-visible:ring-2 focus-visible:ring-primary [&::-webkit-scrollbar]:hidden"
            >
                for listing in listings {
                    <div
                        id=(format!("listing-card-{}", listing.slug))
                        class="shrink-0 snap-start"
                    >
                        villa_card(listing: listing)
                    </div>
                }
            </div>
        </div>
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(bedrooms: i32, baths: i32, guests: i32) -> ListingSummary {
        ListingSummary {
            slug: "s".into(),
            name: "n".into(),
            image_url: None,
            nightly: Some(rust_decimal::Decimal::from(650)),
            currency: "USD".into(),
            country: "Jamaica".into(),
            city: None,
            max_guests: guests,
            bedrooms,
            full_bathrooms: baths,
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
    fn specs_pluralise() {
        assert_eq!(
            villa_specs(
                &Cx::new().with(topcoat::l10n::locale!("en")),
                &listing(5, 5, 10)
            ),
            ["Up to 5 Bedrooms", "5 Bathrooms", "10 Guests"]
        );
        assert_eq!(
            villa_specs(
                &Cx::new().with(topcoat::l10n::locale!("en")),
                &listing(1, 1, 1)
            ),
            ["Up to 1 Bedroom", "1 Bathroom", "1 Guest"]
        );
    }
}

#[cfg(test)]
mod villa_card_price_tests {
    use super::*;
    use topcoat::context::Cx;
    use topcoat::view::ViewExt;

    fn summary(unavailable: Option<&str>) -> ListingSummary {
        ListingSummary {
            slug: "villa".into(),
            name: "Villa".into(),
            image_url: None,
            nightly: Some(rust_decimal::Decimal::from(650)),
            currency: "TTD".into(),
            country: "Jamaica".into(),
            city: None,
            max_guests: 4,
            bedrooms: 2,
            full_bathrooms: 2,
            rating: None,
            review_count: None,
            host: None,
            price_unavailable_in: unavailable.map(str::to_string),
            stay_total: None,
            stay_searched: false,
            search_query: None,
            map_point: None,
        }
    }

    async fn html(v: impl View, cx: &Cx) -> String {
        match v.first().await {
            Ok(handle) => handle.render(cx),
            Err(e) => panic!("render failed: {e}"),
        }
    }

    #[tokio::test]
    async fn unavailable_price_shows_the_currency_and_no_amount() {
        let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
        let listing = summary(Some("CAD"));
        let out = html(view! { villa_card(listing: listing) }, cx).await;
        assert!(out.contains("Price unavailable in CAD"), "{out}");
        assert!(!out.contains("650"), "no amount is shown: {out}");
        assert!(!out.contains("/ night"), "{out}");
    }

    #[tokio::test]
    async fn normal_price_is_unchanged() {
        let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
        let listing = summary(None);
        let out = html(view! { villa_card(listing: listing) }, cx).await;
        assert!(out.contains("TTD\u{a0}650"), "{out}");
        assert!(!out.contains("Price unavailable"), "{out}");
    }

    #[test]
    fn price_text_never_invents_an_amount() {
        assert_eq!(
            summary(None).price_text(&Cx::new().with(topcoat::l10n::locale!("en"))),
            Ok("TTD\u{a0}650".to_string())
        );
        assert_eq!(
            summary(Some("JMD")).price_text(&Cx::new().with(topcoat::l10n::locale!("en"))),
            Err("Price unavailable in JMD".to_string())
        );
    }

    /// #146: the badge shows only on a dated card whose total has an early
    /// bird, and the "from" price is the same either way.
    #[tokio::test]
    async fn early_bird_notes_badge_only_on_dated_cards() {
        let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
        let total = |early_bird_percent| common::models::StayTotal {
            nights: 7,
            total_amount: rust_decimal::Decimal::from(1287),
            damage_deposit: rust_decimal::Decimal::ZERO,
            currency: "TTD".into(),
            early_bird_percent,
        };
        let dated = ListingSummary {
            stay_total: Some(total(Some(rust_decimal::Decimal::from(10)))),
            stay_searched: true,
            ..summary(None)
        };
        let nightly = dated.price_text(cx).unwrap_or_default();
        let out = html(view! { villa_card(listing: dated) }, cx).await;
        assert!(out.contains("data-early-bird-badge"), "{out}");
        assert!(out.contains(&nightly), "the from price is unchanged: {out}");
        assert!(out.contains("Early bird −10%"), "{out}");

        let plain_total = ListingSummary {
            stay_total: Some(total(None)),
            stay_searched: true,
            ..summary(None)
        };
        let out = html(view! { villa_card(listing: plain_total) }, cx).await;
        assert!(!out.contains("data-early-bird-badge"), "{out}");

        let undated = html(view! { villa_card(listing: summary(None)) }, cx).await;
        assert!(!undated.contains("data-early-bird-badge"), "{undated}");
        assert!(undated.contains(&nightly), "{undated}");

        let cx = &Cx::new().with(topcoat::l10n::locale!("fr"));
        let fr = ListingSummary {
            stay_total: Some(total(Some(rust_decimal::Decimal::new(125, 1)))),
            stay_searched: true,
            ..summary(None)
        };
        let out = html(view! { villa_card(listing: fr) }, cx).await;
        assert!(out.contains("Réservation anticipée −12,5 %"), "{out}");
    }
}
