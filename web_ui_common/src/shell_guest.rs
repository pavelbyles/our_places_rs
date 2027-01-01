//! The guest portal page shell: document head, header (wordmark, nav,
//! currency, theme toggle, server-rendered account menu), main and footer.

use chrono::Datelike;
use common::locale::SupportedLocale;
use topcoat::{
    Result,
    asset::Asset,
    context::Cx,
    router::request::uri,
    view::{Child, Unescaped, View, component, view},
};

use crate::l10n::{active_or_en, endonym, localized, plain, strip_isolation, t, to_topcoat};

use crate::assets::{HTMX_CONFIG, HTMX_JS, UI_JS};
use crate::components::domain::currency_selector::{currency_selector, return_to};
use crate::components::navbar::theme_toggle;
use crate::components::toast::toast_region;
use crate::fonts::{INTER, NEWSREADER};
use crate::theme::{ThemeChoice, theme_for_request};

/// The signed-in guest shown in the header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavUser {
    /// Display name.
    pub name: String,
    /// Email address.
    pub email: String,
}

/// Per-request data the guest shell needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestShell {
    /// The signed-in guest, or `None`. Signed-in navigation is rendered only
    /// when this is `Some`; nothing is toggled on the client.
    pub user: Option<NavUser>,
    /// Theme rendered on `<html>`.
    pub theme: ThemeChoice,
    /// Display currency for the selector.
    pub currency: Option<String>,
    /// The page the currency selector's links return to (path and search).
    /// Comes from the request, so [`guest_shell`] fills it in, and tests can
    /// render with no request.
    pub return_to: String,
    /// The page's language; every shell link carries its `/{code}` prefix.
    pub locale: SupportedLocale,
    /// The page's own path and query, for the language switcher's `next`.
    pub current: String,
    /// The offer to switch to the guest's saved language, if any.
    pub offer: Option<LocaleOffer>,
}

/// The offer to view the page in the guest's saved language (spec 108
/// FR-9), shown in that language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocaleOffer {
    /// The saved language `P`.
    pub preferred: SupportedLocale,
    /// The page's path and query, posted as `next` by both actions.
    pub next: String,
}

/// Where the offer's dismiss form posts (spec 108 FR-9).
pub const OFFER_DISMISS_ACTION: &str = "/language/offer/dismiss";

/// The offer for a page in `url_locale`, or `None`. Shown only to a
/// signed-in guest whose remembered language (`cookie`, kept in step with
/// the profile) differs from the page's and who has not dismissed the offer
/// for that language (`dismissed`). A new preference brings it back, since
/// the dismissal names the old one. `current` is the page's path and query.
pub fn locale_offer(
    signed_in: bool,
    url_locale: SupportedLocale,
    cookie: Option<&str>,
    dismissed: Option<&str>,
    current: &str,
) -> Option<LocaleOffer> {
    let preferred = cookie.and_then(|code| code.parse::<SupportedLocale>().ok())?;
    let show = signed_in && preferred != url_locale && dismissed != Some(preferred.code());
    show.then(|| LocaleOffer {
        preferred,
        next: current.to_string(),
    })
}

/// The offer banner, written in the saved language with `lang` to match.
#[component]
pub async fn locale_offer_banner(
    cx: &Cx,
    /// The offer.
    offer: LocaleOffer,
) -> Result<impl View> {
    let _ = cx;
    let in_preferred = to_topcoat(offer.preferred);
    let text = strip_isolation(&t!(locale_offer).resolve_in(&in_preferred));
    let dismiss = strip_isolation(&t!(locale_offer_dismiss).resolve_in(&in_preferred));
    Ok(view! {
        <div
            id="locale-offer"
            role="status"
            lang=(offer.preferred.code())
            class="flex items-center justify-center gap-4 border-b border-border bg-chip px-4 py-2 text-sm"
        >
            // POSTs, so another site cannot change the guest's saved
            // language (Topcoat rejects cross-site form posts).
            <form method="post" action=(language_action(offer.preferred))>
                <input type="hidden" name="next" value=(offer.next.clone()) />
                <button type="submit" class="cursor-pointer font-medium underline">(text)</button>
            </form>
            <form method="post" action=(OFFER_DISMISS_ACTION)>
                <input type="hidden" name="next" value=(offer.next) />
                <button type="submit" class="cursor-pointer text-muted-foreground">(dismiss)</button>
            </form>
        </div>
    })
}

impl GuestShell {
    /// `path` under the shell's locale prefix.
    fn href(&self, path: &str) -> String {
        localized(&format!("/{}", self.locale.code()), path)
    }
}

/// The footer's policy pages, without the locale prefix.
pub const POLICY_PATHS: [&str; 4] = [
    "/terms",               // l10n-allow: joined under the locale below
    "/cancellation-policy", // l10n-allow
    "/privacy-policy",      // l10n-allow
    "/house-rules",         // l10n-allow
];

/// The footer's policy links: (prefixed path, label).
fn policy_links(cx: &Cx, shell: &GuestShell) -> Vec<(String, String)> {
    let labels = [
        t!(shell_policy_terms),
        t!(shell_policy_cancellation),
        t!(shell_policy_privacy),
        t!(shell_policy_house_rules),
    ];
    POLICY_PATHS
        .into_iter()
        .zip(labels)
        .map(|(path, label)| (shell.href(path), plain(cx, label)))
        .collect()
}

/// Where a switch to `to` posts: `/language/{code}`, with the current page
/// as the form's `next` (the server moves it under `to`).
pub fn language_action(to: SupportedLocale) -> String {
    format!("/language/{}", to.code())
}

/// A `<details>` menu with one small form per other language, each named in
/// its own language (spec 108 FR-8). No JavaScript. A POST, not a link, so
/// a cross-site page cannot change a signed-in guest's saved language.
#[component]
pub async fn language_switcher(
    cx: &Cx,
    /// The page's language.
    locale: SupportedLocale,
    /// The page's path and query.
    current: String,
) -> Result<impl View> {
    let others: Vec<SupportedLocale> = SupportedLocale::ALL
        .into_iter()
        .filter(|other| *other != locale)
        .collect();
    Ok(view! {
        <details id="language-switcher" data-dismiss-outside="" class="relative">
            <summary
                aria-label=(t!(shell_language_menu))
                class="flex h-11 cursor-pointer list-none items-center rounded-full border border-border px-3 text-sm font-medium uppercase"
            >
                (locale.code())
            </summary>
            <ul
                class="absolute right-0 z-50 mt-2 w-40 rounded-xl border border-border bg-popover p-2 text-popover-foreground shadow-sm"
            >
                for other in others {
                    <li>
                        <form method="post" action=(language_action(other))>
                            <input type="hidden" name="next" value=(current.clone()) />
                            <button
                                type="submit"
                                lang=(other.code())
                                class="block w-full cursor-pointer rounded-lg px-3 py-2 text-left text-sm"
                            >
                                (endonym(other))
                            </button>
                        </form>
                    </li>
                }
            </ul>
        </details>
    })
}

/// Header, main landmark, footer and toast region. Separate from the
/// document head so it can be rendered without the asset bundle.
#[component]
pub async fn guest_chrome(
    cx: &Cx,
    /// Shell data.
    shell: GuestShell,
    /// Page content.
    #[default]
    child: Child<'_>,
) -> Result<impl View> {
    let policies = policy_links(cx, &shell);
    let home = shell.href("/");
    let listings = shell.href("/listings");
    let about = shell.href("/about");
    let bookings = shell.href("/bookings");
    let requests = shell.href("/requests");
    let profile = shell.href("/profile");
    let login = shell.href("/login");
    let register = shell.href("/register");
    let GuestShell {
        user,
        theme,
        currency,
        return_to,
        locale,
        current,
        offer,
    } = shell;
    let contact = crate::concierge::concierge().links();
    let footer_currency = currency.clone();
    let pill = "inline-flex h-11 items-center whitespace-nowrap rounded-full px-3 text-sm font-medium sm:px-5";
    Ok(view! {
        <a
            href="#main"
            class="sr-only focus:not-sr-only focus:absolute focus:top-2 focus:left-2 focus:rounded-full focus:bg-card focus:px-4 focus:py-2"
        >
            (t!(shell_skip))
        </a>
        if let Some(offer) = offer {
            locale_offer_banner(offer: offer)
        }
        <header class="border-b border-border">
            <div
                class="mx-auto flex max-w-[1540px] items-center justify-between gap-2 px-3 py-4 sm:gap-4 sm:px-6"
            >
                <a
                    href=(home)
                    class="shrink-0 whitespace-nowrap font-serif text-[20px] text-foreground no-underline sm:text-[26px]"
                >
                    "Our Places"
                </a>
                <nav
                    aria-label=(t!(shell_nav_main))
                    class="hidden items-center gap-6 text-[15px] font-medium md:flex"
                >
                    <a href=(listings.clone()) class="text-foreground">(t!(shell_listings))</a>
                    <a href=(about.clone()) class="text-foreground">(t!(shell_about))</a>
                </nav>
                <div class="flex items-center gap-1 sm:gap-2 [&>*]:shrink-0">
                    currency_selector(current_currency: currency, return_to: return_to)
                    language_switcher(locale: locale, current: current)
                    // Below 380px the toggle moves into the menu so the bar fits.
                    <span class="hidden min-[380px]:contents">
                        theme_toggle(theme: theme)
                    </span>
                    if let Some(user) = user.clone() {
                        <details
                            id="nav-user-dropdown"
                            data-dismiss-outside=""
                            class="relative"
                        >
                            <summary
                                aria-label=(t!(shell_account_menu))
                                class="flex h-11 cursor-pointer list-none items-center gap-2 rounded-full border border-border px-4 text-sm"
                            >
                                <span
                                    id="nav-user-name"
                                    class="max-w-[7rem] truncate sm:max-w-none"
                                >
                                    (user.name)
                                </span>
                            </summary>
                            <div
                                class="absolute right-0 z-50 mt-2 w-56 rounded-xl border border-border bg-popover p-2 text-popover-foreground shadow-sm"
                            >
                                <p
                                    id="nav-user-email"
                                    class="px-3 py-2 text-xs text-muted-foreground"
                                >
                                    (user.email)
                                </p>
                                <a
                                    href=(bookings.clone())
                                    class="block rounded-lg px-3 py-2 text-sm"
                                >
                                    (t!(shell_my_bookings))
                                </a>
                                <a
                                    href=(requests.clone())
                                    class="block rounded-lg px-3 py-2 text-sm"
                                >
                                    (t!(shell_my_requests))
                                </a>
                                <a
                                    href=(profile)
                                    class="block rounded-lg px-3 py-2 text-sm"
                                >
                                    (t!(shell_profile))
                                </a>
                                <form method="post" action="/logout"> // l10n-allow: shared logout
                                    <button
                                        type="submit"
                                        class="w-full rounded-lg px-3 py-2 text-left text-sm"
                                    >
                                        (t!(shell_sign_out))
                                    </button>
                                </form>
                            </div>
                        </details>
                    } else {
                        <div id="nav-guest-actions" class="flex items-center gap-2">
                            <a
                                href=(login)
                                class=(format!("{pill} bg-primary text-primary-foreground"))
                            >
                                (t!(shell_sign_in))
                            </a>
                        </div>
                    }
                    <details
                        id="mobile-nav"
                        data-dismiss-outside=""
                        class="relative md:hidden"
                    >
                        <summary
                            aria-label=(t!(shell_menu))
                            class="flex size-11 cursor-pointer list-none items-center justify-center rounded-full border border-border"
                        >
                            "☰"
                        </summary>
                        <nav
                            aria-label=(t!(shell_nav_mobile))
                            class="absolute right-0 z-50 mt-2 flex w-56 flex-col rounded-xl border border-border bg-popover p-2 shadow-sm"
                        >
                            <a href=(listings.clone()) class="rounded-lg px-3 py-2 text-sm">
                                (t!(shell_listings))
                            </a>
                            <a href=(about.clone()) class="rounded-lg px-3 py-2 text-sm">
                                (t!(shell_about))
                            </a>
                            <div
                                class="flex items-center justify-between px-3 py-1 text-sm min-[380px]:hidden"
                            >
                                <span>(t!(shell_theme))</span>
                                theme_toggle(theme: theme)
                            </div>
                            if user.is_some() {
                                <a href=(bookings.clone()) class="rounded-lg px-3 py-2 text-sm">
                                    (t!(shell_my_bookings))
                                </a>
                                <a href=(requests.clone()) class="rounded-lg px-3 py-2 text-sm">
                                    (t!(shell_my_requests))
                                </a>
                            } else {
                                <a href=(register.clone()) class="rounded-lg px-3 py-2 text-sm">
                                    (t!(shell_create_account))
                                </a>
                            }
                        </nav>
                    </details>
                </div>
            </div>
        </header>
        <main id="main" class="page-grid">(child)</main>
        <footer data-testid="site-footer" class="border-t border-border bg-card text-card-foreground">
            <div
                class="mx-auto grid max-w-[1540px] gap-8 px-6 pt-14 pb-8 text-sm sm:grid-cols-2 lg:grid-cols-[1.4fr_1fr_1fr_1.2fr]"
            >
                <div class="space-y-2.5">
                    <p class="font-serif text-xl">"Our Places"</p>
                    <p class="max-w-[32ch] text-muted-foreground">
                        (t!(shell_tagline))
                    </p>
                </div>
                <nav aria-labelledby="footer-explore" class="space-y-3">
                    <p
                        id="footer-explore"
                        class="text-xs font-medium tracking-[0.18em] text-muted-foreground uppercase"
                    >
                        (t!(shell_explore))
                    </p>
                    <ul class="grid gap-2">
                        <li><a href=(listings) class="no-underline">(t!(shell_villas))</a></li>
                        <li><a href=(about) class="no-underline">(t!(shell_about))</a></li>
                        <li>
                            <a href=(register) class="no-underline">(t!(shell_list_property))</a>
                        </li>
                    </ul>
                </nav>
                <nav aria-labelledby="footer-policies" class="space-y-3">
                    <p
                        id="footer-policies"
                        class="text-xs font-medium tracking-[0.18em] text-muted-foreground uppercase"
                    >
                        (t!(shell_policies))
                    </p>
                    <ul class="grid gap-2">
                        for (href, label) in policies {
                            <li><a href=(href) class="no-underline">(label)</a></li>
                        }
                    </ul>
                </nav>
                if !contact.is_empty() {
                    <div data-testid="footer-concierge" class="space-y-3">
                        <p class="text-xs font-medium tracking-[0.18em] text-muted-foreground uppercase">
                            (t!(shell_concierge))
                        </p>
                        <ul class="grid gap-2">
                            for (label, href) in contact {
                                <li>
                                    <a
                                        href=(href.clone())
                                        rel=(href.starts_with("https://").then_some("noopener"))
                                        class="no-underline"
                                    >
                                        (label)
                                    </a>
                                </li>
                            }
                        </ul>
                    </div>
                }
            </div>
            <div
                class="mx-auto flex max-w-[1540px] flex-wrap justify-between gap-2 border-t border-divider px-6 py-5 text-[13px] text-muted-foreground"
            >
                <span>(format!("\u{a9} {} Our Places", chrono::Utc::now().year()))</span>
                <span>
                    (t!(shell_prices_include_gct))
                    if let Some(code) = footer_currency {
                        " \u{b7} "
                        (plain(cx, t!(shell_shown_in, currency: code)))
                    }
                </span>
            </div>
        </footer>
        toast_region()
    })
}

/// The `<html lang dir>` values for `locale` (spec 108 FR-16).
pub fn html_lang_dir(locale: SupportedLocale) -> (&'static str, &'static str) {
    (locale.code(), to_topcoat(locale).id().direction().as_str())
}

/// The full guest document: `<html class="dim|dark">`, head with the bin's
/// stylesheet, fonts, htmx and `ui.js` (no inline scripts), then the chrome.
#[component]
pub async fn guest_document(
    cx: &Cx,
    /// Shell data.
    shell: GuestShell,
    /// The bin's compiled Tailwind stylesheet (`topcoat::tailwind::stylesheet!()`).
    stylesheet: Asset,
    /// Page content.
    #[default]
    child: Child<'_>,
) -> Result<impl View> {
    let html_class = shell.theme.html_class();
    let (lang, dir) = html_lang_dir(shell.locale);
    // `strings_json` escapes `<`, so the block cannot close the element.
    let client_strings = Unescaped::new_unchecked(crate::l10n::client::strings_json(cx));
    // `tags()` comes first in <head>, so `<meta charset>` is within the
    // first 1024 bytes: charset, viewport, title, description, canonical,
    // Open Graph and X tags, combined from the router, layout and page
    // (spec 102 §1.5).
    Ok(view! {
        <!DOCTYPE html>
        <html lang=(lang) dir=(dir) class=(html_class)>
            <head>
                topcoat::metadata::tags()
                <meta name="htmx-config" content=(HTMX_CONFIG) />
                topcoat::font::link(font: INTER)
                topcoat::font::link(font: NEWSREADER, preload: false)
                <link rel="stylesheet" href=(stylesheet) />
                <script src=(HTMX_JS) defer=(true)></script>
                <script type="application/json" id="op-i18n">(client_strings)</script>
                <script src=(UI_JS) defer=(true)></script>
            </head>
            <body>guest_chrome(shell: shell, (child))</body>
        </html>
    })
}

/// Renders a guest page: just `slot` for an HTMX partial request, otherwise
/// the full document. `user` must come from the server session.
pub async fn guest_shell<'a>(
    cx: &'a Cx,
    stylesheet: Asset,
    user: Option<NavUser>,
    currency: Option<String>,
    offer: Option<LocaleOffer>,
    slot: Child<'a>,
) -> Result<impl View + 'a> {
    let partial = topcoat::htmx::hx_request(cx) && !topcoat::htmx::hx_boosted(cx);
    let current = uri(cx)
        .path_and_query()
        .map_or_else(|| "/".to_string(), |pq| pq.as_str().to_string());
    let shell = GuestShell {
        user,
        theme: theme_for_request(cx),
        currency,
        return_to: return_to(uri(cx).path(), uri(cx).query().unwrap_or_default()),
        locale: active_or_en(cx),
        current,
        offer,
    };
    Ok(view! {
        if partial {
            (slot)
        } else {
            guest_document(shell: shell, stylesheet: stylesheet, (slot))
        }
    })
}
