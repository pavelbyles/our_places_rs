//! Localization shared by the portals (spec 108): the shared Fluent catalog,
//! the active locale, locale-prefixed paths, and pinning a portal to one
//! locale.
//!
//! The guest portal sets the locale per request from its `/{locale}` URL
//! prefix. The admin portal stays English and registers [`PinLocale`], so
//! the shared components that call [`t!`] always have a locale to render in.

use common::locale::SupportedLocale;
use topcoat::{
    context::Cx,
    l10n::{Locale, Translation, locale, try_locale},
    router::{Body, LayerFuture, Next, Path},
};

/// The strings `ui.js` shows, as `op-i18n` JSON (spec 108 FR-13).
pub mod client;
/// Dates and calendar labels in the locale's format (spec 108 FR-11).
pub mod fmt;
/// Money in the locale's format, from `Decimal` (spec 108 FR-12).
pub mod money;

topcoat::l10n::fluent::messages!(pub "./{locale}/**/*.ftl");

/// The Topcoat locale for `supported`. Built from literals, so it cannot
/// fail.
pub fn to_topcoat(supported: SupportedLocale) -> Locale {
    match supported {
        SupportedLocale::En => locale!("en"),
        SupportedLocale::Es => locale!("es"),
        SupportedLocale::Fr => locale!("fr"),
    }
}

/// The request's locale, or English when the context has none (unprefixed
/// routes) or has one that is not supported. Never panics, unlike
/// `topcoat::l10n::locale`.
pub fn active_or_en(cx: &Cx) -> SupportedLocale {
    try_locale(cx)
        .and_then(|active| active.to_string().parse().ok())
        .unwrap_or_default()
}

/// The request's locale URL prefix, e.g. `"/es"` (`"/en"` outside one).
pub fn prefix(cx: &Cx) -> String {
    format!("/{}", active_or_en(cx).code())
}

/// `path` (with any query or fragment) under the locale `prefix` (`"/es"`):
/// `("/es", "/listings")` → `"/es/listings"`, and the root `"/"` becomes
/// the bare prefix `"/es"`.
pub fn localized(prefix: &str, path: &str) -> String {
    match path {
        "" | "/" => prefix.to_string(),
        _ if path.starts_with(['?', '#']) => format!("{prefix}{path}"),
        _ if path.starts_with('/') => format!("{prefix}{path}"),
        _ => format!("{prefix}/{path}"),
    }
}

/// `path_and_query` moved under `to`: a leading supported-locale segment is
/// replaced, and any other path is prefixed. The query and fragment are
/// kept. The result always starts with `/{to}`, so it stays on this site
/// whatever `path_and_query` holds.
pub fn swap_locale_prefix(path_and_query: &str, to: SupportedLocale) -> String {
    let split_at = path_and_query
        .find(['?', '#'])
        .unwrap_or(path_and_query.len());
    let (path, rest) = path_and_query.split_at(split_at);
    let tail = path.strip_prefix('/').unwrap_or(path);
    // `None`: the path was only a locale (`/en`). `Some(t)`: what follows
    // the locale segment, or the whole path when it has none.
    let tail = match tail.split_once('/') {
        Some((first, after)) if first.parse::<SupportedLocale>().is_ok() => Some(after),
        None if tail.parse::<SupportedLocale>().is_ok() => None,
        _ => Some(tail),
    };
    let base = format!("/{}", to.code());
    let new_path = match tail {
        None => base,
        Some("") if path == "/" => base,
        Some(tail) => format!("{base}/{tail}"),
    };
    format!("{new_path}{rest}")
}

/// The language's own name, as a language picker lists it: "English",
/// "Español", "Français" (never translated, so a reader finds their own).
pub fn endonym(locale: SupportedLocale) -> &'static str {
    match locale {
        SupportedLocale::En => "English",
        SupportedLocale::Es => "Español",
        SupportedLocale::Fr => "Français",
    }
}

/// `text` without the bidi isolation marks (U+2068, U+2069) Fluent puts
/// around every argument (spec 108, edge case 10).
pub fn strip_isolation(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
        .collect()
}

/// `translation` resolved for the request's locale, as plain text for
/// places the isolation marks do not belong: `<title>`, `<meta>` content
/// and attribute values such as `aria-label`, `title` or `placeholder`.
/// Text nodes in a view keep the marks and render the translation directly.
/// Outside any locale (spec 108 FR-18) it is English, never the bare key.
pub fn plain(cx: &Cx, translation: Translation) -> String {
    strip_isolation(&translation.resolve_in(&to_topcoat(active_or_en(cx))))
}

/// A layer that sets one locale for every request, for a portal that is not
/// translated (the admin portal pins English, spec 108 FR-18).
#[derive(Debug, Clone)]
pub struct PinLocale {
    locale: Locale,
}

impl PinLocale {
    /// Pins every request to `locale`.
    pub fn new(locale: SupportedLocale) -> Self {
        Self {
            locale: to_topcoat(locale),
        }
    }
}

impl topcoat::router::Layer for PinLocale {
    fn path(&self) -> Option<&Path> {
        None
    }

    fn handle<'a>(&'a self, cx: &'a Cx, body: Body, next: Next<'a>) -> LayerFuture<'a> {
        Box::pin(async move { next.run(&cx.with(self.locale.clone()), body).await })
    }
}
