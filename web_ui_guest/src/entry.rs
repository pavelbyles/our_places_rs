//! Sends unprefixed guest URLs to their locale-prefixed page (spec 108 FR-5).
//!
//! `/`, `/listings/villa`, or a `/bookings` link in an email has no locale
//! in it. When such a `GET` or `HEAD` finds no route, [`EntryRedirect`]
//! answers `302` to the same path and query under the guest's language,
//! chosen in this order: a signed-in guest's saved preference, the
//! remembered-choice cookie, the browser's `Accept-Language`, then English.
//!
//! Only a request that would otherwise be a 404 is redirected, so routes
//! that are meant to stay unprefixed (`/robots.txt`, `/sitemap.xml`, `.ics`
//! feeds, `/currency/…`, `/logout`, assets) are served as they are, with no
//! list to keep in sync. A prefixed URL is never redirected on preference.

use common::locale::{SupportedLocale, is_locale_shaped};
use topcoat::{
    context::Cx,
    cookie::{CookieJarCell, write_cookies},
    l10n::{Locale, accept_language, negotiate},
    router::{
        Body, LayerFuture, Next, Path, StatusCode,
        error::NotFoundError,
        header::{CACHE_CONTROL, COOKIE, HeaderValue, LOCATION, VARY},
        request::{headers, method, uri},
        response::IntoResponse,
        response::response_headers,
    },
};
use web_client::{get_api_client, session::require_guest};
use web_ui_common::l10n::{swap_locale_prefix, to_topcoat};

use crate::l10n::LOCALE_COOKIE;

/// The locale for an unprefixed URL: the saved `profile` preference, else
/// the `cookie`, else the best match for the browser's `accepted` languages,
/// else English. A cookie that is not an exact supported code is ignored.
pub fn resolve_entry_locale(
    profile: Option<SupportedLocale>,
    cookie: Option<&str>,
    accepted: &[Locale],
) -> SupportedLocale {
    profile
        .or_else(|| cookie.and_then(|value| value.parse().ok()))
        .or_else(|| negotiated(accepted))
        .unwrap_or_default()
}

/// The supported locale that best matches `accepted` (`es-MX` → `es`).
fn negotiated(accepted: &[Locale]) -> Option<SupportedLocale> {
    let supported = SupportedLocale::ALL.map(to_topcoat);
    negotiate(accepted, &supported).and_then(|best| best.to_string().parse().ok())
}

/// Whether an unmatched request may be redirected: a `GET` or `HEAD` whose
/// first path segment is not a language tag. `/de/x` stays a 404 rather
/// than becoming `/en/de/x`, and a form `POST` is never turned into a `GET`.
pub fn is_redirectable(method: &topcoat::router::Method, path: &str) -> bool {
    let first = path.trim_start_matches('/').split('/').next().unwrap_or("");
    matches!(
        *method,
        topcoat::router::Method::GET | topcoat::router::Method::HEAD
    ) && !is_locale_shaped(first)
}

/// Redirects unprefixed guest URLs to their localized page. Register it with
/// `.layer(EntryRedirect)`; it wraps every request.
#[derive(Debug, Clone, Copy, Default)]
pub struct EntryRedirect;

impl topcoat::router::Layer for EntryRedirect {
    fn path(&self) -> Option<&Path> {
        None
    }

    fn handle<'a>(&'a self, cx: &'a Cx, body: Body, next: Next<'a>) -> LayerFuture<'a> {
        Box::pin(async move {
            let result = next.run(cx, body).await;
            let unmatched =
                matches!(&result, Err(e) if e.downcast_ref::<NotFoundError>().is_some());
            if !unmatched || !is_redirectable(method(cx), uri(cx).path()) {
                return result;
            }
            // `CookieLayer` sits at `/` and so never ran for this miss: give
            // the session lookup a jar of its own, and send on any cookie
            // it sets (the sliding session refresh) with the redirect.
            let jar = cx.with(CookieJarCell::new());
            let cx = &jar;
            let locale = resolve_entry_locale(
                profile_locale(cx).await,
                locale_cookie(cx),
                accept_language(cx),
            );
            let target = uri(cx)
                .path_and_query()
                .map_or_else(|| "/".to_string(), |pq| pq.as_str().to_string());
            let target = swap_locale_prefix(&target, locale);
            let Ok(location) = HeaderValue::from_str(&target) else {
                tracing::warn!(%target, "entry redirect target is not a valid header; serving the 404");
                return result;
            };
            let mut set_cookies = topcoat::router::header::HeaderMap::new();
            write_cookies(cx, &mut set_cookies);
            response_headers(cx).extend(set_cookies);
            (
                StatusCode::FOUND,
                (
                    [
                        (LOCATION, location),
                        (VARY, HeaderValue::from_static("Cookie, Accept-Language")),
                        (CACHE_CONTROL, HeaderValue::from_static("private, no-store")),
                    ],
                    (),
                ),
            )
                .into_response(cx)
        })
    }
}

/// The `op_locale` cookie's value, read from the request's `Cookie`
/// headers, so it needs no jar.
fn locale_cookie(cx: &Cx) -> Option<&str> {
    cookie_value(
        headers(cx)
            .get_all(COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok()),
        LOCALE_COOKIE,
    )
}

/// The value of the first `name=value` pair named `name` in `headers`.
pub fn cookie_value<'a>(headers: impl Iterator<Item = &'a str>, name: &str) -> Option<&'a str> {
    headers
        .flat_map(|header| header.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.trim_matches('"'))
}

/// A signed-in guest's saved language, if any. The only backend call the
/// languages feature adds, and only on an unprefixed URL.
async fn profile_locale(cx: &Cx) -> Option<SupportedLocale> {
    let session = require_guest(cx).await.ok()?;
    match get_api_client(cx).get_user_profile(session.user_id).await {
        Ok(user) => user.preferred_locale.as_deref().and_then(|code| {
            code.parse()
                .inspect_err(|_| tracing::warn!(user_id = %session.user_id, code, "stored preferred_locale is not supported"))
                .ok()
        }),
        Err(e) => {
            tracing::warn!(user_id = %session.user_id, error = %e, "profile language not fetched; using cookie or browser");
            None
        }
    }
}
