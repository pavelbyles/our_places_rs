//! Spec 102 §1.5.3: static pages set their own `<title>`. Rendering a guest
//! page needs the asset bundle, so E6 checks the rendered titles; this
//! checks the table and that each page attaches its entry.

use super::titles;

const PAGES: [(&str, &str, &str); 8] = [
    ("listings.rs", "/{locale}/listings", "LISTINGS"),
    ("about.rs", "/{locale}/about", "ABOUT"),
    ("policies.rs", "/{locale}/terms", "TERMS"),
    (
        "policies.rs",
        "/{locale}/cancellation-policy",
        "CANCELLATION",
    ),
    ("policies.rs", "/{locale}/privacy-policy", "PRIVACY"),
    ("policies.rs", "/{locale}/house-rules", "HOUSE_RULES"),
    ("auth.rs", "/{locale}/login", "SIGN_IN"),
    ("register.rs", "/{locale}/register", "REGISTER"),
];

#[test]
fn page_titles_end_with_the_site_name() {
    let cx = &crate::l10n::test_cx("en");
    for (title, expected) in [
        (titles::LISTINGS, "Villas in Jamaica · Our Places"),
        (titles::ABOUT, "About Our Places · Our Places"),
        (titles::TERMS, "Terms and conditions · Our Places"),
        (titles::CANCELLATION, "Cancellation policy · Our Places"),
        (titles::PRIVACY, "Privacy policy · Our Places"),
        (titles::HOUSE_RULES, "House rules · Our Places"),
        (titles::SIGN_IN, "Sign in · Our Places"),
        (titles::REGISTER, "Register · Our Places"),
    ] {
        assert_eq!(titles::text(cx, title), expected);
    }
}

/// Spec 108 FR-16: titles are in the page's language.
#[test]
fn page_titles_are_localized() {
    let fr = &crate::l10n::test_cx("fr");
    assert_eq!(
        titles::text(fr, titles::LISTINGS),
        "Villas en Jamaïque · Our Places"
    );
    let es = &crate::l10n::test_cx("es");
    assert_eq!(
        titles::text(es, titles::SIGN_IN),
        "Iniciar sesión · Our Places"
    );
}

#[test]
fn page_titles_attach_each_title_to_its_page() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/pages");
    for (file, path, constant) in PAGES {
        let src = std::fs::read_to_string(dir.join(file)).unwrap_or_default();
        let expected = format!(r#"#[page("{path}", with(titles::metadata(titles::{constant})))]"#);
        // rustfmt may wrap a long attribute; compare without whitespace.
        let squash = |text: &str| text.split_whitespace().collect::<String>();
        let found = squash(&src)
            .replace(",)]", ")]")
            .contains(&squash(&expected));
        assert!(found, "{file} lacks {expected}");
    }
}
