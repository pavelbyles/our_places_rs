//! The price breakdown shows each figure rounded to cents (as pricing rounds,
//! not truncated), with thousands separators and the spec 108 FR-12 symbol
//! for the request's language on every line (`US$`, `J$`, `CA$`; never a
//! bare `$`).

use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use topcoat::context::Cx;
use topcoat::view::{ViewExt, view};
use web_ui_common::components::domain::{
    currency_selector::currency_menu,
    price_breakdown::{PriceBreakdown, price_breakdown},
};

async fn html(v: impl topcoat::view::View, cx: &Cx) -> String {
    match v.first().await {
        Ok(handle) => handle.render(cx),
        Err(e) => panic!("render failed: {e}"),
    }
}

/// Text content of the element with `id` (the markup inside has no tags).
fn text_of(html: &str, id: &str) -> Option<String> {
    let at = html.find(&format!(r#"id="{id}""#))?;
    let start = html[at..].find('>')? + at + 1;
    let end = html[start..].find('<')? + start;
    Some(html[start..end].to_string())
}

const IDS: [&str; 6] = [
    "breakdown-nights-label",
    "breakdown-subtotal",
    "breakdown-cleaning-fee",
    "breakdown-tax",
    "breakdown-damage-deposit",
    "breakdown-total",
];

async fn compare(q: PriceBreakdown, legacy: [Option<&str>; 6], legacy_discount: bool) {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let r = q.clone();
    let redesigned = html(view! { price_breakdown(quote: r) }, cx).await;
    for (id, expected) in IDS.into_iter().zip(legacy) {
        assert_eq!(
            text_of(&redesigned, id).as_deref(),
            expected,
            "{id} differs for {}",
            q.currency
        );
    }
    let discount = redesigned.contains("Discount applied");
    assert_eq!(discount, legacy_discount, "discount row");
}

fn quote(currency: &str, scale: Decimal) -> PriceBreakdown {
    PriceBreakdown {
        early_bird_percent: None,
        early_bird_discount: None,
        nights: 5,
        effective_nightly_rate: dec!(650.00) * scale,
        subtotal: dec!(3250.00) * scale,
        discount_amount: Some(dec!(325.125) * scale),
        promo_code: None,
        promo_discount: None,
        platform_fee: None,
        cleaning_fee: Some(dec!(75.00) * scale),
        damage_deposit: Some(dec!(150.00) * scale),
        tax_amount: dec!(498.75) * scale,
        total_amount: dec!(3648.625) * scale,
        currency: currency.to_string(),
    }
}

#[tokio::test]
async fn every_display_currency_gets_its_symbol_and_separators() {
    let cases = [
        (
            "USD",
            dec!(1),
            [
                "US$650.00 × 5 nights",
                "US$3,250.00",
                "US$75.00",
                "US$498.75",
                "US$150.00",
                "US$3,648.62",
            ],
        ),
        (
            "JMD",
            dec!(157.3245),
            [
                "J$102,260.92 × 5 nights",
                "J$511,304.62",
                "J$11,799.34",
                "J$78,465.59",
                "J$23,598.68",
                "J$574,018.10",
            ],
        ),
        (
            "EUR",
            dec!(0.9213),
            [
                "€598.84 × 5 nights",
                "€2,994.22",
                "€69.10",
                "€459.50",
                "€138.20",
                "€3,361.48",
            ],
        ),
        (
            "GBP",
            dec!(0.7891),
            [
                "£512.92 × 5 nights",
                "£2,564.58",
                "£59.18",
                "£393.56",
                "£118.36",
                "£2,879.13",
            ],
        ),
        (
            "CAD",
            dec!(1.3602),
            [
                "CA$884.13 × 5 nights",
                "CA$4,420.65",
                "CA$102.02",
                "CA$678.40",
                "CA$204.03",
                "CA$4,962.86",
            ],
        ),
    ];
    for (currency, rate, legacy) in cases {
        compare(quote(currency, rate), legacy.map(Some), true).await;
    }
}

#[tokio::test]
async fn optional_fees_that_are_absent_or_zero_are_left_off() {
    compare(
        PriceBreakdown {
            discount_amount: None,
            promo_code: None,
            promo_discount: None,
            platform_fee: None,
            cleaning_fee: Some(Decimal::ZERO),
            damage_deposit: None,
            ..quote("USD", dec!(1))
        },
        [
            Some("US$650.00 × 5 nights"),
            Some("US$3,250.00"),
            None,
            Some("US$498.75"),
            None,
            Some("US$3,648.62"),
        ],
        false,
    )
    .await;
}

#[test]
fn grouped_inserts_thousands_separators() {
    use web_ui_common::components::domain::price_breakdown::{grouped, total_amount};
    assert_eq!(grouped(dec!(0)), "0.00");
    assert_eq!(grouped(dec!(999.5)), "999.50");
    assert_eq!(grouped(dec!(1000)), "1,000.00");
    assert_eq!(grouped(dec!(11240)), "11,240.00");
    assert_eq!(grouped(dec!(1234567.891)), "1,234,567.89");
    assert_eq!(grouped(dec!(-325125.5)), "-325,125.50");
    assert_eq!(total_amount("USD", dec!(14133)), "USD $14,133.00");
    assert_eq!(total_amount("GBP", dec!(14133)), "GBP £14,133.00");
}

#[tokio::test]
async fn one_night_is_singular() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let q = PriceBreakdown {
        nights: 1,
        ..quote("USD", dec!(1))
    };
    let out = html(view! { price_breakdown(quote: q) }, cx).await;
    assert_eq!(
        text_of(&out, "breakdown-nights-label").as_deref(),
        Some("US$650.00 × 1 night")
    );
}

#[tokio::test]
async fn currency_selector_links_every_currency_and_marks_the_active_one() {
    let cx = &Cx::default();
    let codes: Vec<String> = ["CAD", "EUR", "GBP", "JMD", "USD"]
        .iter()
        .map(|c| c.to_string())
        .collect();
    let menu_codes = codes.clone();
    let out = html(
        view! { currency_menu(codes: menu_codes, current_currency: Some("jmd".into())) },
        cx,
    )
    .await;
    for c in &codes {
        assert!(
            out.contains(&format!(r#"href="/currency/{c}?next=%2F""#)),
            "{c}: {out}"
        );
    }
    assert_eq!(out.matches(r#"aria-current="true""#).count(), 1, "{out}");
    assert!(out.contains("Display currency: JMD"), "{out}");

    // A code that is no longer offered (e.g. deactivated) prompts a choice
    // instead of pretending to be USD.
    let unknown_codes = codes.clone();
    let unknown = html(
        view! {
            currency_menu(codes: unknown_codes, current_currency: Some("XYZ".into()))
        },
        cx,
    )
    .await;
    assert!(unknown.contains("Choose a currency"), "{unknown}");
    assert_eq!(
        unknown.matches(r#"aria-current="true""#).count(),
        0,
        "{unknown}"
    );

    // No list (backend unreachable): the menu is hidden.
    let hidden = html(
        view! { currency_menu(codes: Vec::new(), current_currency: None) },
        cx,
    )
    .await;
    assert!(!hidden.contains("<details"), "{hidden}");
}

/// Spec 108 FR-12: only the presentation changes with the language. Every
/// figure, stripped of symbols and separators, has the same digits in en, es
/// and fr, and those are the `Decimal`'s own digits.
#[tokio::test]
async fn the_figures_are_the_same_in_every_language() {
    let q = quote("JMD", dec!(157.3245));
    let mut per_locale = Vec::new();
    for in_locale in [
        Cx::new().with(topcoat::l10n::locale!("en")),
        Cx::new().with(topcoat::l10n::locale!("es")),
        Cx::new().with(topcoat::l10n::locale!("fr")),
    ] {
        let r = q.clone();
        let cx = &in_locale;
        let out = html(view! { price_breakdown(quote: r) }, cx).await;
        let digits: Vec<String> = IDS[1..]
            .iter()
            .map(|id| {
                text_of(&out, id)
                    .unwrap_or_default()
                    .chars()
                    .filter(char::is_ascii_digit)
                    .collect()
            })
            .collect();
        per_locale.push(digits);
    }
    assert_eq!(per_locale[0], per_locale[1], "en vs es");
    assert_eq!(per_locale[0], per_locale[2], "en vs fr");
    let expected: Vec<String> = [
        q.subtotal,
        q.cleaning_fee.unwrap_or_default(),
        q.tax_amount,
        q.damage_deposit.unwrap_or_default(),
        q.total_amount,
    ]
    .iter()
    .map(|amount| {
        format!("{:.2}", amount.round_dp(2))
            .chars()
            .filter(char::is_ascii_digit)
            .collect()
    })
    .collect();
    assert_eq!(per_locale[0], expected);
}

#[tokio::test]
async fn the_breakdown_speaks_french() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("fr"));
    let q = quote("USD", dec!(1));
    let out = html(view! { price_breakdown(quote: q) }, cx).await;
    assert_eq!(
        text_of(&out, "breakdown-nights-label").as_deref(),
        Some("650,00\u{a0}$US × 5 nuits")
    );
    for label in [
        "Détail du prix",
        "Frais de ménage",
        "Total dû",
        "Réduction appliquée",
    ] {
        assert!(out.contains(label), "{label}: {out}");
    }
}

#[tokio::test]
async fn an_unknown_currency_shows_no_figures_at_all() {
    let cx = &Cx::new().with(topcoat::l10n::locale!("es"));
    let q = quote("US", dec!(1));
    let out = html(view! { price_breakdown(quote: q) }, cx).await;
    assert!(out.contains(r#"id="breakdown-unavailable""#), "{out}");
    assert!(!out.contains("650"), "no figure may show: {out}");
}

/// #146: the early-bird row sits after the weekly/monthly discount and before
/// the promo row, hides at 0, and shows the same digits in every language.
#[tokio::test]
async fn the_early_bird_row_is_ordered_hidden_at_zero_and_language_neutral() {
    let q = PriceBreakdown {
        early_bird_percent: Some(dec!(12.5)),
        early_bird_discount: Some(dec!(1234.5)),
        promo_code: Some("SUMMER".to_string()),
        promo_discount: Some(dec!(100)),
        ..quote("USD", dec!(1))
    };
    let mut digits = Vec::new();
    for (locale, label, discount_label) in [
        (
            topcoat::l10n::locale!("en"),
            "Early-bird discount (12.5%)",
            "Discount applied",
        ),
        (
            topcoat::l10n::locale!("es"),
            "Descuento por reserva anticipada (12,5\u{a0}%)",
            "Descuento aplicado",
        ),
        (
            topcoat::l10n::locale!("fr"),
            "Réduction réservation anticipée (12,5\u{a0}%)",
            "Réduction appliquée",
        ),
    ] {
        let cx = &Cx::new().with(locale);
        let r = q.clone();
        let out = html(view! { price_breakdown(quote: r) }, cx).await;
        let at = |needle: &str| {
            out.find(needle)
                .unwrap_or_else(|| panic!("{needle}: {out}"))
        };
        assert!(
            out.contains(label) || out.contains(&label.replace('\u{a0}', " ")),
            "{label}: {out}"
        );
        let discount = at(discount_label);
        let early = at("breakdown-early-bird");
        let promo = at("breakdown-promo");
        assert!(discount < early && early < promo, "row order: {out}");
        digits.push(
            text_of(&out, "breakdown-early-bird")
                .unwrap_or_default()
                .chars()
                .filter(char::is_ascii_digit)
                .collect::<String>(),
        );
    }
    assert_eq!(digits, vec!["123450".to_string(); 3]);

    let cx = &Cx::new().with(topcoat::l10n::locale!("en"));
    let zero = PriceBreakdown {
        early_bird_percent: Some(dec!(10)),
        early_bird_discount: None,
        ..quote("USD", dec!(1))
    };
    let out = html(view! { price_breakdown(quote: zero) }, cx).await;
    assert!(!out.contains("breakdown-early-bird"), "{out}");
    assert!(!out.contains("Early-bird"), "{out}");
}
