//! The guest portal's languages (spec 108): the `/{locale}` URL prefix, the
//! guest catalog, the remembered-choice cookie and translated API errors.
//!
//! Every guest page lives under `/{locale}` (`/en/…`, `/es/…`, `/fr/…`).
//! [`locale_layer`] reads that segment, rejects anything but an exact
//! supported code with a 404, and puts the locale in the context for the
//! page, its layout and its components. Unprefixed URLs are sent to a
//! prefixed one by [`crate::entry::EntryRedirect`].

use common::locale::SupportedLocale;
use topcoat::{
    Result,
    context::Cx,
    router::{Body, Next, error::not_found, layer, response::Response},
};
use web_ui_common::l10n::{active_or_en, strip_isolation, to_topcoat};

topcoat::l10n::fluent::messages!(pub "./l10n/{locale}/**/*.ftl");

/// Cookie remembering the guest's chosen language (spec 108 FR-8). Only
/// consulted to pick the locale for an unprefixed URL; a prefixed URL always
/// shows its own language.
pub const LOCALE_COOKIE: &str = "op_locale";

mod segment {
    // The name must be `locale`, the `{locale}` segment's own name: any
    // other name compiles but panics on every request (spike finding 2).
    // Untyped, so the raw text is checked exactly (`/EN` is not `/en`).
    topcoat::router::path_param!(pub locale);
}

/// Sets the request's locale from the `/{locale}` prefix. Anything but an
/// exact supported code (`/de`, `/EN`, `/es-MX`) is a 404 before any page
/// code runs (spec 108 FR-3).
#[layer("/{locale}")]
pub async fn locale_layer(cx: &Cx, body: Body, next: Next<'_>) -> Result<Response> {
    let raw: &str = segment::locale(cx);
    let Ok(supported) = raw.parse::<SupportedLocale>() else {
        tracing::debug!(segment = raw, "unsupported locale prefix");
        return Err(not_found().into());
    };
    next.run(&cx.with(to_topcoat(supported)), body).await
}

/// The request's locale (English outside a `/{locale}` prefix).
pub fn active(cx: &Cx) -> SupportedLocale {
    active_or_en(cx)
}

/// The request's URL prefix, e.g. `"/es"`.
pub fn prefix(cx: &Cx) -> String {
    format!("/{}", active(cx).code())
}

/// `path` under the request's locale prefix: `"/listings"` → `"/es/listings"`.
pub fn path(cx: &Cx, path: &str) -> String {
    web_ui_common::l10n::localized(&prefix(cx), path)
}

/// Text for a backend rejection with `code`, in the request's language
/// (spec 108 FR-19). Codes shared across pages are translated here; a page
/// maps its own codes first. For any other code, English shows the API's
/// own `english_detail` and the other languages show a generic message.
pub fn error_text(cx: &Cx, code: Option<&str>, english_detail: &str) -> String {
    let known = match code {
        Some("HTTP_503" | "SERVICE_UNAVAILABLE") => Some(t!(error_unavailable)),
        Some("HTTP_429" | "RATE_LIMITED") => Some(t!(error_rate_limited)),
        Some("FX_RATE_UNAVAILABLE") => Some(t!(error_fx_unavailable)),
        _ => None,
    };
    match (known, active(cx)) {
        (Some(translation), _) => strip_isolation(&translation.resolve(cx)),
        (None, SupportedLocale::En) => english_detail.to_string(),
        (None, _) => {
            tracing::debug!(code, "untranslated API error code; showing generic text");
            strip_isolation(&t!(error_generic).resolve(cx))
        }
    }
}
