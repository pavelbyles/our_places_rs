//! The guest portal's languages (spec 108): the `/{locale}` URL prefix, the
//! guest catalog, the remembered-choice cookie and translated API errors.
//!
//! Every guest page lives under `/{locale}` (`/en/…`, `/es/…`, `/fr/…`).
//! [`locale_layer`] reads that segment, rejects anything but an exact
//! supported code with a 404, and puts the locale in the context for the
//! page, its layout and its components. Unprefixed URLs are sent to a
//! prefixed one by [`crate::entry::EntryRedirect`].

use common::booking_request::RequestRefusal;
use common::locale::SupportedLocale;
use common::promo::PromoRefusal;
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
    web_ui_common::l10n::prefix(cx)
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
    if let Some(refusal) = code.and_then(RequestRefusal::from_code) {
        return request_refusal_text(cx, refusal);
    }
    let known = match code {
        Some("DATE_UNAVAILABLE") => Some(t!(error_date_unavailable)),
        Some("LISTING_UNAVAILABLE") => Some(t!(error_listing_unavailable)),
        Some("CURRENCY_INACTIVE") => Some(t!(error_currency_inactive)),
        Some("UNAUTHORIZED" | "HTTP_401") => Some(t!(error_session_expired)),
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

/// Why a request to book, or a host's quote, was refused, in the request's
/// language (the `common` messages are the English source).
pub fn request_refusal_text(cx: &Cx, refusal: RequestRefusal) -> String {
    let text = match refusal {
        RequestRefusal::BookingModeNotAllowed => t!(refusal_booking_mode),
        RequestRefusal::RequestAlreadyLive => t!(refusal_request_live),
        RequestRefusal::RequestNotOpen => t!(refusal_request_not_open),
        RequestRefusal::RequestExpired => t!(refusal_request_expired),
        RequestRefusal::QuoteExpired => t!(refusal_quote_expired),
        RequestRefusal::QuoteSuperseded => t!(refusal_quote_superseded),
        RequestRefusal::InvalidQuotePrice => t!(refusal_invalid_quote_price),
        RequestRefusal::RequestWindowTooShort => t!(refusal_window_too_short),
        RequestRefusal::DeclineNoteRequired => t!(refusal_decline_note),
        RequestRefusal::OwnListing => t!(refusal_own_listing),
        RequestRefusal::NotParty => t!(refusal_not_party),
    };
    strip_isolation(&text.resolve(cx))
}

/// Why a promo code was not applied, in the request's language.
pub fn promo_refusal_text(cx: &Cx, refusal: PromoRefusal) -> String {
    let text = match refusal {
        PromoRefusal::NotFound => t!(promo_not_found),
        PromoRefusal::Deactivated => t!(promo_deactivated),
        PromoRefusal::NotYetValid => t!(promo_not_yet_valid),
        PromoRefusal::Expired => t!(promo_expired),
        PromoRefusal::ListingNotEligible => t!(promo_listing_not_eligible),
        PromoRefusal::FxRateUnavailable => t!(promo_fx_unavailable),
        PromoRefusal::MinNightsNotMet => t!(promo_min_nights),
        PromoRefusal::StayDatesNotEligible => t!(promo_dates_not_eligible),
        PromoRefusal::MinValueNotMet => t!(promo_min_value),
        PromoRefusal::UsageLimitReached => t!(promo_usage_limit),
        PromoRefusal::GuestLimitReached => t!(promo_guest_limit),
    };
    strip_isolation(&text.resolve(cx))
}

/// `amount` in `currency` as the request's language writes money (spec 108
/// FR-12): "US$1,234.50", "1234,50 US$". A currency that cannot be
/// formatted shows a translated "amount unavailable" and is logged; a
/// figure is never guessed.
pub fn money(cx: &Cx, currency: &str, amount: rust_decimal::Decimal) -> String {
    use web_ui_common::l10n::money::{MoneyStyle, format_money};
    format_money(active(cx), currency, amount, MoneyStyle::Item).unwrap_or_else(|error| {
        tracing::error!(currency, %error, "amount could not be formatted");
        strip_isolation(&t!(money_unavailable).resolve(cx))
    })
}

/// A context in `code` (`"en"`, `"es"`, `"fr"`; anything else is English),
/// for rendering in unit tests.
#[cfg(test)]
pub(crate) fn test_cx(code: &str) -> Cx {
    let locale = code.parse::<SupportedLocale>().unwrap_or_default();
    Cx::new().with(to_topcoat(locale))
}
