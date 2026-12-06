//! Choosing the language (spec 108 FR-8): remembered in the `op_locale`
//! cookie (and a signed-in guest's profile), then back to the same page in
//! the chosen language.

use common::locale::SupportedLocale;
use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    cookie::{Cookie, Cookies, cookies},
    router::{error::see_other, page, parse_query_params, path_param},
};
use web_client::session::require_guest;
use web_ui_common::l10n::swap_locale_prefix;

use crate::l10n::LOCALE_COOKIE;
use crate::pages::currency::local_path;
use crate::support::{remember_locale, remember_offer_dismissed, save_profile_locale};

path_param!(code);

/// Set when a guest dismisses the profile/URL mismatch offer (FR-9); a new
/// choice clears it so the offer can come back for a later preference.
pub const OFFER_DISMISSED_COOKIE: &str = "op_locale_offer_dismissed";

#[derive(Deserialize, Default)]
struct Next {
    next: Option<String>,
}

/// Where the switch lands: `next` if it is a path on this site (else the
/// home page), moved under `locale`, so a tampered `next` can neither leave
/// the site nor land in another language.
pub fn switch_target(next: Option<&str>, locale: SupportedLocale) -> String {
    swap_locale_prefix(local_path(next), locale)
}

/// Remembers the chosen language, saves it to a signed-in guest's profile,
/// and returns to `?next=` in that language. An unsupported code is
/// ignored, as the currency route does.
#[page("/language/{code}")]
pub async fn choose_language(cx: &Cx) -> Result<()> {
    let requested: &str = code(cx);
    let next = parse_query_params::<Next>(cx).unwrap_or_default().next;
    let Ok(locale) = requested.parse::<SupportedLocale>() else {
        tracing::warn!(requested, "language not supported; choice ignored");
        return Err(see_other(local_path(next.as_deref())).into());
    };
    remember_locale(cx, locale);
    cookies(cx).remove(Cookie::build(OFFER_DISMISSED_COOKIE).path("/"));
    if let Ok(session) = require_guest(cx).await {
        save_profile_locale(cx, session.user_id, locale).await;
    }
    Err(see_other(switch_target(next.as_deref(), locale)).into())
}

/// Hides the offer to switch to the saved language for the rest of the
/// browser session, then returns to `?next=` (spec 108 FR-9). The cookie
/// names the language dismissed, so a later preference is offered again.
#[page("/language/offer/dismiss")]
pub async fn dismiss_offer(cx: &Cx) -> Result<()> {
    let next = parse_query_params::<Next>(cx).unwrap_or_default().next;
    let preferred = cookies(cx)
        .get(LOCALE_COOKIE)
        .and_then(|c| c.value().parse::<SupportedLocale>().ok());
    match preferred {
        Some(locale) => remember_offer_dismissed(cx, locale),
        None => tracing::debug!("offer dismissed with no remembered language"),
    }
    Err(see_other(local_path(next.as_deref())).into())
}

#[cfg(test)]
mod language_tests {
    use super::switch_target;
    use common::locale::SupportedLocale::{Es, Fr};

    #[test]
    fn the_switch_returns_to_the_same_page_in_the_new_language() {
        assert_eq!(
            switch_target(Some("/en/listings/villa?check_in=2030-01-01"), Fr),
            "/fr/listings/villa?check_in=2030-01-01"
        );
        assert_eq!(switch_target(Some("/es"), Fr), "/fr");
        assert_eq!(switch_target(Some("/bookings"), Es), "/es/bookings");
        for tampered in [
            "https://evil.example",
            "//evil.example",
            "/\\evil",
            "evil",
            "",
        ] {
            assert_eq!(switch_target(Some(tampered), Es), "/es", "{tampered:?}");
        }
        assert_eq!(switch_target(None, Fr), "/fr");
    }

    use crate::l10n_tests::{SESSION_TOKEN, location, no_redirects, serve_with, sign_in, user};
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, ResponseTemplate};

    fn set_cookies(res: &reqwest::Response) -> Vec<String> {
        res.headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok().map(str::to_string))
            .collect()
    }

    /// A signed-out switch: the cookie with the currency cookie's
    /// attributes, the dismissed offer cleared, no profile call, and the
    /// same page in the new language.
    #[tokio::test]
    async fn switching_remembers_the_language_and_returns_to_the_page()
    -> Result<(), Box<dyn std::error::Error>> {
        let (base, api) = serve_with(|router| {
            router
                .page(super::choose_language)
                .page(crate::pages::policies::terms_page)
        })
        .await?;
        Mock::given(method("PATCH"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&api)
            .await;
        let res = no_redirects()?
            .get(format!(
                "{base}/language/fr?next=%2Fen%2Flistings%2Fvilla%3Fguests%3D2"
            ))
            .header("cookie", "op_locale_offer_dismissed=es")
            .send()
            .await?;
        assert_eq!(res.status(), reqwest::StatusCode::SEE_OTHER);
        assert_eq!(
            location(&res).as_deref(),
            Some("/fr/listings/villa?guests=2")
        );
        let cookies = set_cookies(&res);
        let locale = cookies
            .iter()
            .find(|c| c.starts_with("op_locale="))
            .ok_or("no op_locale cookie")?;
        for attribute in [
            "op_locale=fr",
            "HttpOnly",
            "SameSite=Lax",
            "Path=/",
            "Max-Age=31536000",
        ] {
            assert!(locale.contains(attribute), "{attribute}: {locale}");
        }
        assert!(
            cookies
                .iter()
                .any(|c| c.starts_with("op_locale_offer_dismissed=") && c.contains("Max-Age=0")),
            "{cookies:?}"
        );
        Ok(())
    }

    /// A signed-in switch is saved to the guest's own profile.
    #[tokio::test]
    async fn a_signed_in_switch_is_saved_to_the_profile() -> Result<(), Box<dyn std::error::Error>>
    {
        let (base, api) = serve_with(|router| {
            router
                .page(super::choose_language)
                .page(crate::pages::policies::terms_page)
        })
        .await?;
        let user_id = sign_in(&api, Some("en")).await;
        Mock::given(method("PATCH"))
            .and(path(format!("/api/v1/users/user/{user_id}")))
            .and(body_partial_json(
                serde_json::json!({ "preferred_locale": "es" }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(user(user_id, Some("es"))))
            .expect(1)
            .mount(&api)
            .await;
        let res = no_redirects()?
            .get(format!("{base}/language/es?next=%2Fen%2Fbookings"))
            .header("cookie", format!("__Host-op_guest_session={SESSION_TOKEN}"))
            .send()
            .await?;
        assert_eq!(location(&res).as_deref(), Some("/es/bookings"));
        Ok(())
    }

    /// An unsupported code changes nothing; a tampered `next` stays on the
    /// site, in the chosen language.
    #[tokio::test]
    async fn bad_codes_and_tampered_next_are_contained() -> Result<(), Box<dyn std::error::Error>> {
        let (base, _api) = serve_with(|router| {
            router
                .page(super::choose_language)
                .page(crate::pages::policies::terms_page)
        })
        .await?;
        let res = no_redirects()?
            .get(format!("{base}/language/de?next=%2Fen%2Fabout"))
            .send()
            .await?;
        assert_eq!(location(&res).as_deref(), Some("/en/about"));
        assert!(
            !set_cookies(&res)
                .iter()
                .any(|c| c.starts_with("op_locale=")),
            "an unsupported code is not remembered"
        );
        let res = no_redirects()?
            .get(format!(
                "{base}/language/fr?next=https%3A%2F%2Fevil.example"
            ))
            .send()
            .await?;
        assert_eq!(location(&res).as_deref(), Some("/fr"));
        Ok(())
    }

    /// Dismissing names the remembered language in a session cookie and
    /// returns to the page.
    #[tokio::test]
    async fn dismissing_the_offer_is_remembered_for_the_session()
    -> Result<(), Box<dyn std::error::Error>> {
        let (base, _api) = serve_with(|router| {
            router
                .page(super::dismiss_offer)
                .page(super::choose_language)
                .page(crate::pages::policies::terms_page)
        })
        .await?;
        let res = no_redirects()?
            .get(format!(
                "{base}/language/offer/dismiss?next=%2Fen%2Flistings%3Fguests%3D2"
            ))
            .header("cookie", "op_locale=es")
            .send()
            .await?;
        assert_eq!(res.status(), reqwest::StatusCode::SEE_OTHER);
        assert_eq!(location(&res).as_deref(), Some("/en/listings?guests=2"));
        let cookies = set_cookies(&res);
        let dismissed = cookies
            .iter()
            .find(|c| c.starts_with("op_locale_offer_dismissed="))
            .ok_or("no dismissal cookie")?;
        assert!(
            dismissed.starts_with("op_locale_offer_dismissed=es;"),
            "{dismissed}"
        );
        assert!(
            !dismissed.contains("Max-Age"),
            "a session cookie: {dismissed}"
        );
        assert!(dismissed.contains("HttpOnly"), "{dismissed}");

        let res = no_redirects()?
            .get(format!(
                "{base}/language/offer/dismiss?next=https%3A%2F%2Fevil.example"
            ))
            .send()
            .await?;
        assert_eq!(location(&res).as_deref(), Some("/"));
        Ok(())
    }
}
