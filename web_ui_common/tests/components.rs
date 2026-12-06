//! Render tests for the custom presentational components.

use topcoat::context::Cx;
use topcoat::view::{ViewExt, view};
use web_ui_common::components::{
    amenity_group::amenity_groups,
    chat::{chat_bubble, chat_thread},
    framed_image::{FrameAspect, framed_image},
    hero::hero,
    highlights_ribbon::{highlights_ribbon, ribbon_columns},
    listing_hero::{hero_rating_text, listing_hero},
    section_nav::section_nav,
    star_rating::{star_rating, star_rating_input},
    stat_tile::stat_tile,
    steps::steps,
    toast::{ToastVariant, toast, toast_region},
};

/// Resolves and renders a view to HTML.
async fn html(v: impl topcoat::view::View, cx: &Cx) -> String {
    match v.first().await {
        Ok(handle) => handle.render(cx),
        Err(e) => panic!("render failed: {e}"),
    }
}

#[tokio::test]
async fn toast_is_a_status_with_escaped_text() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let html = html(
        view! {
            toast(message: "<b>Saved</b>".to_string(), variant: ToastVariant::Success)
        },
        cx,
    )
    .await;
    assert!(html.contains(r#"role="status""#), "{html}");
    assert!(html.contains(r#"data-variant="success""#), "{html}");
    assert!(html.contains("&lt;b&gt;Saved&lt;/b&gt;"), "{html}");
    assert!(!html.contains("<b>"), "{html}");
}

#[tokio::test]
async fn toast_region_is_a_polite_live_region() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let html = html(view! { toast_region() }, cx).await;
    assert!(
        html.contains(r#"id="toast-region""#) && html.contains(r#"aria-live="polite""#),
        "{html}"
    );
}

#[tokio::test]
async fn steps_mark_only_the_current_step() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let html = html(
        view! {
            steps(
                labels: vec!["Dates".into(), "Details".into(), "Confirm".into()],
                current: 1
            )
        },
        cx,
    )
    .await;
    assert_eq!(html.matches(r#"aria-current="step""#).count(), 1, "{html}");
    assert!(html.contains(r#"data-state="complete""#), "{html}");
    assert!(html.contains(r#"data-state="upcoming""#), "{html}");
    let current = html.find(r#"aria-current="step""#).unwrap_or(0);
    let details = html.find("Details").unwrap_or(0);
    assert!(
        current < details,
        "aria-current should sit on the Details step: {html}"
    );
}

#[tokio::test]
async fn stat_tile_renders_optional_hint() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let with = html(
        view! {
            stat_tile(
                label: "Active Holds".into(),
                value: "3".into(),
                hint: Some("last 24h".into())
            )
        },
        cx,
    )
    .await;
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let without = html(
        view! { stat_tile(label: "Active Holds".into(), value: "3".into()) },
        cx,
    )
    .await;
    assert!(
        with.contains("last 24h") && with.contains("Active Holds"),
        "{with}"
    );
    assert!(!without.contains("last 24h"), "{without}");
}

#[tokio::test]
async fn framed_image_requires_alt_and_lazy_loads() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let html = html(
        view! {
            framed_image(
                src: "https://storage.googleapis.com/x.jpg".into(),
                alt: "Pool at dusk".into(),
                aspect: FrameAspect::Square
            )
        },
        cx,
    )
    .await;
    assert!(
        html.contains(r#"alt="Pool at dusk""#) && html.contains(r#"loading="lazy""#),
        "{html}"
    );
    assert!(html.contains("aspect-square"), "{html}");
}

#[tokio::test]
async fn hero_renders_headline_as_h1_and_overlays_children() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let html = html(
        view! {
            hero(
                headline: "Wake up to the sea".into(),
                lead: "Villas across Jamaica".into(),
                image_src: "/hero.jpg".into(),
                image_alt: "Coastline".into(),
                <form id="hero-search"></form>
            )
        },
        cx,
    )
    .await;
    assert!(
        html.contains("<h1") && html.contains("Wake up to the sea"),
        "{html}"
    );
    assert!(html.contains(r#"id="hero-search""#), "{html}");
}

#[tokio::test]
async fn star_rating_labels_the_average_or_says_new() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let rated = html(
        view! { star_rating(rating: Some(4.66), review_count: Some(12)) },
        cx,
    )
    .await;
    assert!(
        rated.contains(r#"aria-label="Rated 4.7 out of 5""#),
        "{rated}"
    );
    assert!(rated.contains("(12 reviews)"), "{rated}");
    let unrated = html(view! { star_rating(rating: None) }, cx).await;
    assert!(
        unrated.contains("New") && !unrated.contains("Rated"),
        "{unrated}"
    );
}

#[tokio::test]
async fn star_rating_input_has_five_labelled_required_radios() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let out = html(
        view! {
            star_rating_input(
                name: "value_rating".into(),
                label: "Value".into(),
                value: Some(4)
            )
        },
        cx,
    )
    .await;
    assert_eq!(out.matches(r#"type="radio""#).count(), 5, "{out}");
    assert_eq!(out.matches(r#"name="value_rating""#).count(), 5, "{out}");
    assert_eq!(out.matches(r#" checked=""#).count(), 1, "{out}");
    assert!(
        out.contains("<legend") && out.contains("stars for Value"),
        "{out}"
    );
    assert!(
        out.contains(r#"for="value_rating-3""#) && out.contains(r#"id="value_rating-3""#),
        "{out}"
    );
}

#[tokio::test]
async fn chat_thread_is_a_log_and_bubbles_escape_text() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let out = html(
        view! {
            chat_thread(
                attrs: topcoat::view::attributes! { id="messages-list" },
                chat_bubble(
                    sender: "Host".into(),
                    sent_at: "Jan 02, 14:00".into(),
                    text: "<script>x</script>".into(),
                    mine: false
                )
            )
        },
        cx,
    )
    .await;
    assert!(
        out.contains(r#"role="log""#) && out.contains(r#"id="messages-list""#),
        "{out}"
    );
    assert!(
        out.contains("&lt;script&gt;") && !out.contains("<script>"),
        "{out}"
    );
}

fn ribbon(items: &[(&str, &str)]) -> common::listing_details::Ribbon {
    use common::listing_details::{Ribbon, RibbonIcon, RibbonItem};
    let items = items
        .iter()
        .map(|(value, label)| RibbonItem {
            icon: RibbonIcon::Beach,
            value: value.to_string(),
            label: label.to_string(),
        })
        .collect::<Vec<_>>();
    match Ribbon::try_from(items) {
        Ok(r) => r,
        Err(e) => panic!("test ribbon is invalid: {e}"),
    }
}

#[tokio::test]
async fn highlights_ribbon_renders_one_item_per_entry_full_bleed() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let r = ribbon(&[
        ("6", "Bedrooms"),
        ("5.5", "Bathrooms"),
        ("Direct", "Beach access"),
        ("1", "Pool"),
    ]);
    let out = html(view! { highlights_ribbon(ribbon: r) }, cx).await;
    assert!(out.contains(r#"data-testid="highlights-ribbon""#), "{out}");
    assert!(out.contains(r#"aria-label="Villa at a glance""#), "{out}");
    assert!(out.contains("full-bleed"), "{out}");
    assert_eq!(out.matches("<li").count(), 4, "{out}");
    assert!(
        out.contains("Direct") && out.contains("Beach access"),
        "{out}"
    );
    assert!(
        out.contains(r#"aria-hidden="true""#),
        "icons are decorative: {out}"
    );
    assert!(out.contains("min-[860px]:grid-cols-4"), "{out}");
}

#[tokio::test]
async fn highlights_ribbon_escapes_host_text() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let r = ribbon(&[("<b>6</b>", "Bedrooms"), ("2", "<i>x</i>"), ("3", "Guests")]);
    let out = html(view! { highlights_ribbon(ribbon: r) }, cx).await;
    assert!(!out.contains("<b>") && !out.contains("<i>"), "{out}");
    assert!(out.contains("&lt;b&gt;6&lt;/b&gt;"), "{out}");
}

#[test]
fn ribbon_columns_never_exceed_three_below_860px() {
    for n in 3..=6 {
        let cols = ribbon_columns(n);
        assert!(cols.starts_with("grid-cols-2"), "{n}: {cols}");
        assert!(!cols.contains("min-[600px]:grid-cols-4"), "{n}: {cols}");
        assert!(cols.contains(&format!("grid-cols-{n}")), "{n}: {cols}");
    }
}

fn amenity_group(title: &str, items: &[&str]) -> common::listing_details::AmenityGroup {
    common::listing_details::AmenityGroup {
        title: title.into(),
        icon: common::listing_details::AmenityIcon::Waves,
        items: items.iter().map(|i| i.to_string()).collect(),
    }
}

#[tokio::test]
async fn amenity_groups_render_titled_cards_in_order() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let groups = vec![
        amenity_group("Villa", &["Air conditioning", "Starlink Wi-Fi"]),
        amenity_group("Health & Wellness", &["Infinity pool"]),
    ];
    let out = html(view! { amenity_groups(groups: groups) }, cx).await;
    assert!(out.contains(r#"data-testid="amenity-groups""#), "{out}");
    assert_eq!(out.matches("data-amenity-group").count(), 2, "{out}");
    let villa = out.find("Villa").unwrap_or(usize::MAX);
    let wellness = out.find("Health &amp; Wellness").unwrap_or(0);
    assert!(villa < wellness, "groups keep host order: {out}");
    assert_eq!(out.matches("<li").count(), 3, "{out}");
}

#[tokio::test]
async fn no_amenity_groups_render_nothing() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let out = html(view! { amenity_groups(groups: vec![]) }, cx).await;
    assert!(!out.contains("amenity-groups"), "{out}");
}

#[tokio::test]
async fn listing_hero_uses_the_first_photo_eagerly_and_links_the_gallery() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let out = html(
        view! {
            listing_hero(
                name: "Sea Grape".to_string(),
                location: "Runaway Bay, Jamaica".to_string(),
                rating: Some(4.9),
                review_count: Some(18),
                photo: Some("https://storage.googleapis.com/b/listings/x".to_string()),
                photo_count: 24
            )
        },
        cx,
    )
    .await;
    assert!(out.contains(r#"<h1 id="listing-title""#), "{out}");
    assert!(
        out.contains(r#"loading="eager""#) && out.contains(r#"fetchpriority="high""#),
        "{out}"
    );
    assert!(out.contains("View all 24 photos"), "{out}");
    assert!(
        out.contains(r#"data-dialog-open="gallery-dialog""#),
        "{out}"
    );
    assert!(out.contains("full-bleed"), "{out}");
}

#[tokio::test]
async fn listing_hero_without_photos_is_a_title_band() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let out = html(
        view! {
            listing_hero(
                name: "Sea Grape".to_string(),
                location: "Jamaica".to_string(),
                rating: None,
                review_count: None,
                photo: None,
                photo_count: 0
            )
        },
        cx,
    )
    .await;
    assert!(
        !out.contains("<img") && !out.contains("gallery-dialog"),
        "{out}"
    );
    assert!(out.contains("bg-card"), "{out}");
}

#[tokio::test]
async fn section_nav_links_each_section_and_the_booking_card() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let out = html(
        view! {
            section_nav(
                links: vec![("overview", "Overview".into()), ("reviews", "Reviews".into())],
                price: "US$650".to_string()
            )
        },
        cx,
    )
    .await;
    assert!(out.contains(r#"aria-label="On this page""#), "{out}");
    assert!(
        out.contains(r##"href="#overview""##) && out.contains(r##"href="#reviews""##),
        "{out}"
    );
    assert!(
        out.contains(r##"href="#book""##) && out.contains("US$650"),
        "{out}"
    );
    assert!(out.contains("sticky top-0"), "{out}");
}

#[test]
fn hero_rating_reads_naturally() {
    let en = &Cx::new().with(topcoat::l10n::locale!("en"));
    assert_eq!(
        hero_rating_text(en, Some(4.87), Some(18)),
        "4.9 · 18 reviews"
    );
    assert_eq!(hero_rating_text(en, Some(5.0), Some(1)), "5.0 · 1 review");
    assert_eq!(hero_rating_text(en, Some(4.0), None), "4.0");
    assert_eq!(hero_rating_text(en, None, Some(0)), "New listing");
    let fr = &Cx::new().with(topcoat::l10n::locale!("fr"));
    assert_eq!(hero_rating_text(fr, Some(4.87), Some(18)), "4,9 · 18 avis");
    assert_eq!(hero_rating_text(fr, None, None), "Nouveau logement");
}

fn suite(name: &str) -> common::listing_details::SuiteItem {
    common::listing_details::SuiteItem {
        name: name.into(),
        bed_configuration: "1 king".into(),
        max_guests: 2,
        features: vec!["Direct ocean view".into()],
        en_suite: Some("En-suite, soaking tub".into()),
        image_ids: vec![],
    }
}

fn suite_photo(
    url: &str,
    alt: &str,
    caption: Option<&str>,
) -> web_ui_common::components::suite_card::SuiteCardPhoto {
    web_ui_common::components::suite_card::SuiteCardPhoto {
        url: url.into(),
        alt: alt.into(),
        caption: caption.map(str::to_string),
    }
}

#[tokio::test]
async fn suite_cards_show_beds_guests_bath_and_features() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let suites = vec![(
        suite("Oceanfront Master"),
        vec![suite_photo(
            "https://example.com/a.jpg",
            "Oceanfront Master",
            Some("Bedroom"),
        )],
    )];
    let out = html(
        view! { web_ui_common::components::suite_card::suites_grid(suites: suites) },
        cx,
    )
    .await;
    for text in [
        "Oceanfront Master",
        "1 king",
        "2 guests",
        "En-suite, soaking tub",
        "Direct ocean view",
        r#"data-lightbox-group="photo-viewer""#,
        r#"data-lightbox-index="0""#,
        r#"data-caption="Bedroom""#,
    ] {
        assert!(out.contains(text), "{text}: {out}");
    }
    assert!(out.contains(r#"loading="lazy""#), "{out}");
    assert!(
        !out.contains("data-carousel-step") && !out.contains("data-carousel-counter"),
        "single-photo suite omits carousel chrome: {out}"
    );
    assert!(
        !out.contains("<details"),
        "no Show all for one suite: {out}"
    );
}

#[tokio::test]
async fn suite_card_with_zero_photos_renders_placeholder_without_img_or_lightbox() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let out = html(
        view! { web_ui_common::components::suite_card::suite_card(suite: suite("Empty Suite"), photos: vec![]) },
        cx,
    )
    .await;
    assert!(out.contains("bg-photo-placeholder"), "{out}");
    assert!(
        !out.contains("<img")
            && !out.contains("data-lightbox-group")
            && !out.contains("data-carousel"),
        "{out}"
    );
}

#[tokio::test]
async fn suite_card_with_multiple_photos_renders_scroll_snap_carousel_and_lightbox() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let photos = vec![
        suite_photo(
            "https://example.com/1.jpg",
            "Master — Bedroom",
            Some("Bedroom"),
        ),
        suite_photo(
            "https://example.com/2.jpg",
            "Master — Balcony",
            Some("Balcony"),
        ),
        suite_photo("https://example.com/3.jpg", "Master — Photo 3", None),
    ];
    let out = html(
        view! { web_ui_common::components::suite_card::suite_card(suite: suite("Master"), photos: photos) },
        cx,
    )
    .await;
    for expected in [
        "data-carousel",
        "data-carousel-track",
        "snap-x",
        "motion-safe:scroll-smooth",
        r#"data-lightbox-group="photo-viewer""#,
        r#"data-lightbox-index="0""#,
        r#"data-lightbox-index="1""#,
        r#"data-lightbox-index="2""#,
        r#"data-carousel-step="-1""#,
        r#"data-carousel-step="1""#,
        "data-carousel-counter",
        "1 / 3",
    ] {
        assert!(out.contains(expected), "missing {expected}: {out}");
    }
}

#[tokio::test]
async fn more_than_four_suites_hide_the_rest_behind_show_all() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let suites = (1..=6)
        .map(|i| (suite(&format!("Suite {i}")), vec![]))
        .collect::<Vec<_>>();
    let out = html(
        view! { web_ui_common::components::suite_card::suites_grid(suites: suites) },
        cx,
    )
    .await;
    assert_eq!(out.matches("data-suite").count(), 6, "{out}");
    assert!(out.contains("Show all 6 suites"), "{out}");
    let details = out.find("<details").unwrap_or(0);
    assert!(
        out[details..].contains("Suite 5") && !out[details..].contains("Suite 4"),
        "{out}"
    );
}

mod map_card {
    //! Spec 103 §1.6: what a result card gives the search map.
    use super::html;
    use common::location::LocationPrecision;
    use topcoat::context::Cx;
    use topcoat::view::view;
    use web_ui_common::components::domain::listing_card::{
        ListingSummary, listing_card_map_attrs, map_card_template,
    };
    use web_ui_common::components::map::MapPoint;

    fn summary(point: Option<MapPoint>) -> ListingSummary {
        ListingSummary {
            slug: "sea-grape".into(),
            name: "Sea <Grape> & \"Co\"".into(),
            image_url: None,
            nightly: Some(rust_decimal::Decimal::from(650)),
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
            search_query: Some("check_in=2030-08-01&check_out=2030-08-04&guests=2".into()),
            map_point: point,
        }
    }

    async fn wrapper(listing: ListingSummary) -> String {
        let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
        let attrs = listing_card_map_attrs(cx, &listing);
        html(view! { <div (attrs)></div> }, cx).await
    }

    #[tokio::test]
    async fn map_card_attrs_carry_the_public_point_and_precision() {
        let point = MapPoint {
            lat: 18.40741,
            lng: -77.10313,
            precision: LocationPrecision::Approximate,
        };
        let out = wrapper(summary(Some(point))).await;
        for expected in [
            r#"data-map-lat="18.40741""#,
            r#"data-map-lng="-77.10313""#,
            r#"data-map-precision="approximate""#,
            r#"data-map-price="US$650""#,
        ] {
            assert!(out.contains(expected), "missing {expected}: {out}");
        }
        let exact = MapPoint {
            precision: LocationPrecision::Exact,
            ..point
        };
        let out = wrapper(summary(Some(exact))).await;
        assert!(out.contains(r#"data-map-precision="exact""#), "{out}");
    }

    #[tokio::test]
    async fn map_card_attrs_are_empty_without_a_point() {
        let out = wrapper(summary(None)).await;
        assert!(!out.contains("data-map"), "{out}");
    }

    #[tokio::test]
    async fn map_card_template_escapes_the_name_and_carries_the_search() {
        let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
        let out = html(view! { map_card_template(listing: summary(None)) }, cx).await;
        assert!(
            out.contains(r#"<template data-map-card="sea-grape">"#),
            "{out}"
        );
        assert!(out.contains("Sea &lt;Grape&gt; &amp;"), "{out}");
        assert!(!out.contains("<Grape>"), "{out}");
        assert!(
            out.contains(
                r#"href="/en/listings/sea-grape?check_in=2030-08-01&amp;check_out=2030-08-04&amp;guests=2""#
            ),
            "{out}"
        );
        assert!(out.contains("US$650"), "{out}");
        assert!(out.contains("per night"), "{out}");
    }

    /// Spec 108: the card speaks the request's language, links under its
    /// prefix and writes money the French way.
    #[tokio::test]
    async fn map_card_template_in_french() {
        let cx = &Cx::new().with(topcoat::l10n::locale!("fr"));
        let out = html(view! { map_card_template(listing: summary(None)) }, cx).await;
        assert!(out.contains(r#"href="/fr/listings/sea-grape?"#), "{out}");
        assert!(out.contains("650\u{a0}$US"), "{out}");
        assert!(out.contains("par nuit"), "{out}");
        assert!(out.contains("Voir le logement"), "{out}");
    }
}

// ---- Spec 102 §1.4.7: JSON-LD inside a script element ----

/// The six-character JSON escape of `c` (a backslash, `u`, four hex digits),
/// built at runtime so no tool rewrites it in this source.
fn json_escape_of(c: char) -> String {
    format!("{}u{:04x}", '\\', c as u32)
}

fn separators() -> (char, char) {
    match (char::from_u32(0x2028), char::from_u32(0x2029)) {
        (Some(line), Some(paragraph)) => (line, paragraph),
        _ => panic!("separator code points"),
    }
}

fn hostile_texts() -> Vec<String> {
    let (line, paragraph) = separators();
    vec![
        "</script><script>alert(1)</script>".to_string(),
        "<!-- comment".to_string(),
        "<script".to_string(),
        "Villa &amp; Co".to_string(),
        "a\\<b".to_string(),
        format!("one{line}two{paragraph}three"),
    ]
}

#[test]
fn json_ld_escape_leaves_no_raw_markup_characters() {
    use web_ui_common::components::json_ld::escape_json_for_script;
    let (line, paragraph) = separators();
    for text in hostile_texts() {
        let json = serde_json::json!({ "name": text }).to_string();
        let escaped = escape_json_for_script(&json);
        for bad in ['<', '>', '&', line, paragraph] {
            assert!(!escaped.contains(bad), "{bad:?} left in {escaped}");
        }
    }
}

#[test]
fn json_ld_escape_round_trips_to_the_same_json() {
    use web_ui_common::components::json_ld::escape_json_for_script;
    for text in hostile_texts() {
        let value = serde_json::json!({ "name": text, "nested": [text] });
        let escaped = escape_json_for_script(&value.to_string());
        let back: serde_json::Value = match serde_json::from_str(&escaped) {
            Ok(v) => v,
            Err(e) => panic!("escaped JSON does not parse: {e}: {escaped}"),
        };
        assert_eq!(back, value, "{escaped}");
    }
}

#[test]
fn json_ld_escape_uses_lowercase_json_escapes() {
    use web_ui_common::components::json_ld::escape_json_for_script;
    let (line, paragraph) = separators();
    let input = format!("<>&{line}{paragraph}");
    let expected: String = ['<', '>', '&', line, paragraph]
        .into_iter()
        .map(json_escape_of)
        .collect();
    assert_eq!(escape_json_for_script(&input), expected);
    assert_eq!(json_escape_of('<').len(), 6);
}

#[test]
fn json_ld_escape_leaves_other_text_alone() {
    use web_ui_common::components::json_ld::escape_json_for_script;
    let json = r#"{"name":"Villa Été 🌴","quote":"\"hi\""}"#;
    assert_eq!(escape_json_for_script(json), json);
}

#[tokio::test]
async fn json_ld_component_renders_a_data_script() {
    use web_ui_common::components::json_ld::json_ld;
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let value = serde_json::json!({ "@type": "VacationRental", "name": "Villa & Co </script>" });
    let out = html(view! { json_ld(value: value) }, cx).await;
    assert!(
        out.starts_with(r#"<script type="application/ld+json">"#),
        "{out}"
    );
    assert!(out.ends_with("</script>"), "{out}");
    assert_eq!(out.matches("</script>").count(), 1, "{out}");
    assert!(!out.contains("&amp;"), "& must not be HTML-escaped: {out}");
    assert!(out.contains(&json_escape_of('&')), "{out}");
}

#[tokio::test]
async fn json_ld_component_body_parses_back_to_the_value() {
    use web_ui_common::components::json_ld::json_ld;
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let value = serde_json::json!({ "name": "</script><!-- & more", "n": 3 });
    let rendered = value.clone();
    let out = html(view! { json_ld(value: rendered) }, cx).await;
    let body = out
        .trim_start_matches(r#"<script type="application/ld+json">"#)
        .trim_end_matches("</script>");
    let back: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    assert_eq!(back, value, "{out}");
}
