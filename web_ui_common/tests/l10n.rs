//! Spec 108: the shared localization helpers in `web_ui_common::l10n`.

use common::locale::SupportedLocale::{self, En, Es, Fr};
use tokio::net::TcpListener;
use topcoat::context::Cx;
use topcoat::l10n::locale;
use topcoat::router::{Router, page};
use topcoat::view::{View, view};
use web_ui_common::l10n::{
    PinLocale, active_or_en, localized, plain, strip_isolation, swap_locale_prefix, t, to_topcoat,
};

#[test]
fn every_supported_locale_converts_to_its_topcoat_locale() {
    for supported in SupportedLocale::ALL {
        assert_eq!(to_topcoat(supported).to_string(), supported.code());
    }
}

#[test]
fn the_active_locale_falls_back_to_english() {
    assert_eq!(active_or_en(&Cx::new()), En, "no locale in the context");
    assert_eq!(active_or_en(&Cx::new().with(locale!("fr"))), Fr);
    assert_eq!(active_or_en(&Cx::new().with(locale!("es"))), Es);
    assert_eq!(
        active_or_en(&Cx::new().with(locale!("de"))),
        En,
        "an unsupported locale"
    );
}

#[test]
fn paths_are_joined_under_a_locale_prefix() {
    assert_eq!(localized("/es", "/"), "/es");
    assert_eq!(localized("/es", ""), "/es");
    assert_eq!(localized("/es", "/listings"), "/es/listings");
    assert_eq!(
        localized("/fr", "/listings/villa?check_in=2030-01-01"),
        "/fr/listings/villa?check_in=2030-01-01"
    );
    assert_eq!(localized("/fr", "?page=2"), "/fr?page=2");
}

#[test]
fn the_locale_prefix_is_swapped_and_the_query_kept() {
    assert_eq!(
        swap_locale_prefix("/es/listings/villa?a=1&b=2", Fr),
        "/fr/listings/villa?a=1&b=2"
    );
    assert_eq!(swap_locale_prefix("/en", Es), "/es");
    assert_eq!(swap_locale_prefix("/en/", Es), "/es/");
    assert_eq!(swap_locale_prefix("/en?x=1", Es), "/es?x=1");
    assert_eq!(swap_locale_prefix("/", Fr), "/fr");
    assert_eq!(
        swap_locale_prefix("/listings", Fr),
        "/fr/listings",
        "unprefixed"
    );
    assert_eq!(
        swap_locale_prefix("/fr/about", Fr),
        "/fr/about",
        "same locale"
    );
    assert_eq!(
        swap_locale_prefix("/de/x", Es),
        "/es/de/x",
        "only supported prefixes are swapped"
    );
    assert_eq!(
        swap_locale_prefix("/english", Es),
        "/es/english",
        "a whole segment, not a prefix"
    );
    assert_eq!(swap_locale_prefix("/fr#top", En), "/en#top");
}

#[test]
fn a_swapped_path_always_stays_on_this_site() {
    for hostile in [
        "//evil.example",
        "/\\evil.example",
        "https://evil.example",
        "evil",
    ] {
        let swapped = swap_locale_prefix(hostile, Es);
        assert!(
            swapped.starts_with("/es/") || swapped == "/es",
            "{hostile:?} became {swapped:?}"
        );
        assert!(!swapped.starts_with("//"), "{swapped:?}");
    }
}

#[test]
fn each_language_is_named_in_itself() {
    assert_eq!(t!(language_name).resolve_in(&locale!("en")), "English");
    assert_eq!(t!(language_name).resolve_in(&locale!("es")), "Español");
    assert_eq!(t!(language_name).resolve_in(&locale!("fr")), "Français");
}

#[test]
fn plain_text_has_no_isolation_marks() {
    let cx = Cx::new().with(locale!("es"));
    let language = "español";
    let raw = t!(locale_offer, language).resolve(&cx);
    assert!(
        raw.contains('\u{2068}'),
        "Fluent isolates arguments: {raw:?}"
    );
    let text = plain(&cx, t!(locale_offer, language));
    assert_eq!(text, "Ver esta página en español");
    assert_eq!(strip_isolation("a\u{2068}b\u{2069}c"), "abc");
}

#[page("/probe")]
async fn probe(cx: &Cx) -> topcoat::Result<impl View> {
    Ok(view! { (active_or_en(cx).code()) "|" (t!(language_name)) })
}

#[tokio::test]
async fn the_pin_layer_sets_the_locale_for_every_page() -> Result<(), Box<dyn std::error::Error>> {
    let router = Router::builder()
        .page(probe)
        .layer(PinLocale::new(Fr))
        .build();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = topcoat::serve(listener, router).await;
    });
    let body = reqwest::get(format!("http://{addr}/probe"))
        .await?
        .text()
        .await?;
    assert_eq!(body, "fr|Français");
    Ok(())
}

#[test]
fn guest_pages_sign_in_under_their_own_locale() {
    use web_ui_common::guard::login_target;
    assert_eq!(
        login_target("/es/bookings?x=1"),
        "/es/login?redirect=%2Fes%2Fbookings%3Fx%3D1"
    );
    assert_eq!(login_target("/fr"), "/fr/login?redirect=%2Ffr");
    assert_eq!(
        login_target("/admin/listings"),
        "/login?redirect=%2Fadmin%2Flistings",
        "admin keeps its unprefixed sign-in"
    );
    assert_eq!(
        login_target("/english/x"),
        "/login?redirect=%2Fenglish%2Fx",
        "a whole segment, not a prefix"
    );
}

/// Spec 108 FR-13: the strings ui.js shows, as JSON it can parse.
#[test]
fn client_strings_are_translated_json_with_placeholders() {
    use web_ui_common::l10n::client::strings_json;
    let json = strings_json(&topcoat::context::Cx::new().with(locale!("es")));
    assert!(!json.contains('<'), "no raw '<': {json}");
    let value: serde_json::Value = match serde_json::from_str(&json) {
        Ok(value) => value,
        Err(e) => panic!("{e}: {json}"),
    };
    assert_eq!(value["next_month"], "Mes siguiente");
    assert_eq!(value["month_caption"], "{month} de {year}");
    assert_eq!(value["month_names"][11], "diciembre");
    assert_eq!(value["day_names"][0], "do");
    assert_eq!(
        value["cal_check_out_selected"],
        "Salida el {date} seleccionada."
    );
    let en = strings_json(&topcoat::context::Cx::new().with(locale!("en")));
    assert!(en.contains("Switch to dark theme"), "{en}");
}

/// Ratings use the language's decimal comma and plural review counts.
#[tokio::test]
async fn star_ratings_are_written_the_guests_way() -> Result<(), Box<dyn std::error::Error>> {
    use topcoat::view::ViewExt;
    use web_ui_common::components::star_rating::star_rating;
    let render = |code: SupportedLocale, rating: Option<f64>, count: Option<i64>| async move {
        let cx = &Cx::new().with(to_topcoat(code));
        view! { star_rating(rating: rating, review_count: count) }
            .first()
            .await
            .map(|v| v.render(cx))
            .map_err(|e| e.to_string())
    };
    let fr = render(Fr, Some(4.8), Some(12)).await?;
    assert!(fr.contains(">4,8<") || fr.contains("4,8</span>"), "{fr}");
    assert!(fr.contains("(12 avis)"), "{fr}");
    assert!(fr.contains("Noté 4,8 sur 5"), "{fr}");
    let en = render(En, Some(4.8), Some(1)).await?;
    assert!(en.contains("4.8"), "{en}");
    assert!(en.contains("(1 review)"), "{en}");
    let es = render(Es, None, None).await?;
    assert!(es.contains("Nuevo"), "{es}");
    Ok(())
}
