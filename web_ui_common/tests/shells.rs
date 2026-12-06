//! Render tests for the guest and admin chrome (spec AC 7: a signed-out
//! guest never receives signed-in navigation; hosts never see user admin).

use common::locale::SupportedLocale;
use topcoat::context::Cx;
use topcoat::view::{ViewExt, view};
use web_client::session::AdminRole;
use web_ui_common::shell_admin::{AdminNavUser, AdminShell, admin_chrome};
use web_ui_common::shell_guest::{GuestShell, NavUser, guest_chrome};
use web_ui_common::theme::ThemeChoice;

async fn html(v: impl topcoat::view::View, cx: &Cx) -> String {
    match v.first().await {
        Ok(handle) => handle.render(cx),
        Err(e) => panic!("render failed: {e}"),
    }
}

fn guest(user: Option<NavUser>) -> GuestShell {
    GuestShell {
        user,
        theme: ThemeChoice::Dim,
        currency: None,
        return_to: "/en".into(),
        locale: SupportedLocale::En,
        current: "/en".into(),
        offer: None,
    }
}

fn in_locale(locale: SupportedLocale) -> Cx {
    Cx::new().with(web_ui_common::l10n::to_topcoat(locale))
}

#[tokio::test]
async fn signed_out_guest_gets_no_account_menu() {
    let cx = &in_locale(SupportedLocale::En);
    let out = html(
        view! { guest_chrome(shell: guest(None), <p>"page"</p>) },
        cx,
    )
    .await;
    assert!(!out.contains("nav-user-dropdown"), "{out}");
    assert!(
        !out.contains("/logout") && !out.contains("My bookings"),
        "{out}"
    );
    assert!(
        out.contains(r#"id="nav-guest-actions""#) && out.contains(r#"href="/en/login""#),
        "{out}"
    );
    assert!(
        out.contains(r#"<main id="main""#) && out.contains(r#"id="toast-region""#),
        "{out}"
    );
}

#[tokio::test]
async fn signed_in_guest_gets_account_menu_and_post_logout() {
    let cx = &in_locale(SupportedLocale::En);
    let user = NavUser {
        name: "Casey <E2E>".into(),
        email: "casey@example.com".into(),
    };
    let out = html(view! { guest_chrome(shell: guest(Some(user))) }, cx).await;
    assert!(
        out.contains(r#"id="nav-user-dropdown""#) && out.contains("Casey &lt;E2E&gt;"),
        "{out}"
    );
    assert!(out.contains(r#"method="post" action="/logout""#), "{out}");
    assert!(!out.contains("nav-guest-actions"), "{out}");
}

#[tokio::test]
async fn theme_toggle_names_the_next_theme() {
    let cx = &in_locale(SupportedLocale::En);
    let out = html(view! { guest_chrome(shell: guest(None)) }, cx).await;
    assert!(
        out.contains(r#"aria-label="Switch to dark theme""#),
        "dim -> dark: {out}"
    );
    assert!(out.contains("data-theme-cycle"), "{out}");
}

fn admin(role: Option<AdminRole>) -> AdminShell {
    AdminShell {
        title: "Dashboard".into(),
        user: role.map(|role| AdminNavUser {
            name: "Sam".into(),
            email: "sam@x.io".into(),
            role,
            unread_messages: 0,
        }),
        theme: ThemeChoice::Light,
    }
}

#[test]
fn unread_badge_label_hides_at_zero_and_caps_at_99() {
    use web_ui_common::shell_admin::unread_badge_label;
    assert_eq!(unread_badge_label(0), None);
    assert_eq!(unread_badge_label(-1), None);
    assert_eq!(unread_badge_label(7).as_deref(), Some("(7)"));
    assert_eq!(unread_badge_label(99).as_deref(), Some("(99)"));
    assert_eq!(unread_badge_label(100).as_deref(), Some("(99+)"));
}

#[tokio::test]
async fn admin_nav_shows_unread_guest_messages_on_inbox() {
    let cx = &in_locale(SupportedLocale::En);
    let quiet_shell = admin(Some(AdminRole::Host));
    let quiet = html(view! { admin_chrome(shell: quiet_shell) }, cx).await;
    assert!(
        !quiet.contains("admin-nav-unread"),
        "no badge at 0: {quiet}"
    );

    let mut shell = admin(Some(AdminRole::Host));
    if let Some(user) = shell.user.as_mut() {
        user.unread_messages = 3;
    }
    let out = html(view! { admin_chrome(shell: shell) }, cx).await;
    assert!(out.contains(r#"id="admin-nav-unread""#), "{out}");
    assert!(out.contains(r#"id="admin-mobile-nav-unread""#), "{out}");
    assert!(out.contains(r#"aria-label="3 unread messages""#), "{out}");
    assert!(out.contains(">(3)</span>"), "reads as Inbox (3): {out}");
}

#[tokio::test]
async fn hosts_do_not_see_user_management() {
    let cx = &in_locale(SupportedLocale::En);
    let host = html(
        view! { admin_chrome(shell: admin(Some(AdminRole::Host))) },
        cx,
    )
    .await;
    assert!(!host.contains("/admin/users"), "{host}");
    assert!(
        host.contains(r#"href="/admin/bookings""#) && host.contains("Host"),
        "{host}"
    );
    let full = html(
        view! { admin_chrome(shell: admin(Some(AdminRole::Admin))) },
        cx,
    )
    .await;
    assert!(
        full.contains(r#"id="admin-sidebar-users-link""#) && full.contains("Administrator"),
        "{full}"
    );
}

#[tokio::test]
async fn signed_out_admin_pages_have_no_console_navigation() {
    let cx = &in_locale(SupportedLocale::En);
    let out = html(
        view! { admin_chrome(shell: admin(None), <form id="login"></form>) },
        cx,
    )
    .await;
    assert!(
        !out.contains("/admin/bookings") && !out.contains("/logout"),
        "{out}"
    );
    assert!(out.contains(r#"id="login""#), "{out}");
}

#[tokio::test]
async fn guest_main_is_a_content_grid_with_a_full_bleed_track() {
    let cx = &in_locale(SupportedLocale::En);
    let out = html(
        view! { guest_chrome(shell: guest(None), <p>"page"</p>) },
        cx,
    )
    .await;
    assert!(
        out.contains(r#"<main id="main" class="page-grid">"#),
        "main must be the page grid so pages can opt into full-bleed blocks: {out}"
    );
}

#[test]
fn page_grid_keeps_the_old_content_width_and_offers_full_bleed() {
    let css = include_str!("../src/style/guest.css");
    for rule in [
        ".page-grid {",
        "[content-start] min(1540px - 3rem, 100% - 3rem) [content-end]",
        ".page-flow {",
        ".page-columns > * {",
        "padding-block: 3rem 11rem;",
        ".page-columns > .full-bleed {",
        ".bleed-inner {",
    ] {
        assert!(css.contains(rule), "guest.css is missing `{rule}`");
    }
}

#[tokio::test]
async fn guest_footer_links_explore_and_policy_pages() {
    let cx = &in_locale(SupportedLocale::En);
    let out = html(
        view! { guest_chrome(shell: guest(None), <p>"page"</p>) },
        cx,
    )
    .await;
    for href in [
        "/listings",
        "/about",
        "/register",
        "/terms",
        "/cancellation-policy",
        "/privacy-policy",
        "/house-rules",
    ] {
        assert!(
            out.contains(&format!(r#"href="/en{href}""#)),
            "{href}: {out}"
        );
    }
    assert!(out.contains("Prices include GCT where stated"), "{out}");
    assert!(
        !out.contains("footer-concierge"),
        "no concierge column without GUEST_CONCIERGE_* settings: {out}"
    );
}

#[tokio::test]
async fn staff_session_sees_only_turnover_dispatch_and_sign_out() {
    let cx = &in_locale(SupportedLocale::En);
    let out = html(
        view! { admin_chrome(shell: admin(Some(AdminRole::Staff))) },
        cx,
    )
    .await;
    assert!(
        out.contains(r#"id="admin-top-user-role">Staff</span>"#),
        "expected Staff role badge: {out}"
    );
    assert!(
        out.contains(r#"href="/admin/turnovers""#) && out.contains("Turnover Dispatch"),
        "expected Turnover Dispatch nav link: {out}"
    );
    assert!(
        out.contains(r#"action="/logout""#) && out.contains("Sign out"),
        "expected Sign out action: {out}"
    );
    for forbidden in [
        r#"href="/admin""#,
        "/admin/listings",
        "/admin/bookings",
        "/admin/inbox",
        "/admin/payouts",
        "/admin/promo-codes",
        "/admin/exchange-rates",
        "/admin/users",
        "/admin/staff-users",
        "/admin/message-templates",
        "admin-nav-unread",
    ] {
        assert!(
            !out.contains(forbidden),
            "Staff nav must hide `{forbidden}`: {out}"
        );
    }
}

#[tokio::test]
async fn hosts_and_admins_see_staff_and_crew_link() {
    let cx = &in_locale(SupportedLocale::En);
    for role in [AdminRole::Host, AdminRole::Admin] {
        let out = html(view! { admin_chrome(shell: admin(Some(role))) }, cx).await;
        assert!(
            out.contains(r#"href="/admin/staff-users""#) && out.contains("Staff &amp; Crew"),
            "expected Staff & Crew link for {role:?}: {out}"
        );
    }
}

#[tokio::test]
async fn hosts_and_admins_see_message_templates_link() {
    let cx = &in_locale(SupportedLocale::En);
    for role in [AdminRole::Host, AdminRole::Admin] {
        let out = html(view! { admin_chrome(shell: admin(Some(role))) }, cx).await;
        assert!(
            out.contains(r#"id="admin-sidebar-message-templates-link""#)
                && out.contains(r#"id="admin-mobile-message-templates-link""#)
                && out.contains(r#"href="/admin/message-templates""#)
                && out.contains("Message templates"),
            "expected Message templates nav link for {role:?}: {out}"
        );
    }
}

#[test]
fn ui_js_includes_template_picker_and_alert_reset_guard() {
    let js = include_str!("../src/assets/ui.js");
    for token in [
        "data-template-picker",
        "data-template-body",
        "data-char-count-target",
        "data-submit-on-mod-enter",
        r#"role="alert""#,
        "window.confirm",
        "textarea.value = body",
        "counter.textContent =",
    ] {
        assert!(js.contains(token), "ui.js is missing `{token}`");
    }
}

/// Spec 108 FR-7/FR-8: a French shell links under `/fr`, speaks French, and
/// offers the other languages, each named in itself, returning to this page.
#[tokio::test]
async fn a_french_shell_is_prefixed_translated_and_offers_the_other_languages() {
    let cx = &in_locale(SupportedLocale::Fr);
    let shell = GuestShell {
        locale: SupportedLocale::Fr,
        current: "/fr/listings/villa?check_in=2030-01-01".into(),
        return_to: "/fr/listings/villa".into(),
        ..guest(None)
    };
    let out = html(view! { guest_chrome(shell: shell, <p>"page"</p>) }, cx).await;
    for expected in [
        r#"href="/fr/listings""#,
        r#"href="/fr/login""#,
        r#"href="/fr/terms""#,
        r#"href="/fr""#,
        "Se connecter",
        "Aller au contenu",
        r#"id="language-switcher""#,
        // POST forms, not links (security review): a cross-site page
        // cannot switch a signed-in guest's saved language.
        r#"<form method="post" action="/language/es">"#,
        r#"<form method="post" action="/language/en">"#,
        r#"<input type="hidden" name="next" value="/fr/listings/villa?check_in=2030-01-01"/>"#,
        r#"lang="es""#,
        ">Español</button>",
        ">English</button>",
    ] {
        assert!(out.contains(expected), "{expected}: {out}");
    }
    assert!(
        !out.contains(r#"action="/language/fr""#),
        "no switch to the current language: {out}"
    );
    assert!(!out.contains(r#"href="/language/"#), "{out}");
    assert!(!out.contains(r#"href="/listings""#), "{out}");
}

/// Spec 108 FR-16: `<html lang dir>` follows the locale.
#[test]
fn the_document_declares_the_language_and_direction() {
    use web_ui_common::shell_guest::html_lang_dir;
    assert_eq!(html_lang_dir(SupportedLocale::En), ("en", "ltr"));
    assert_eq!(html_lang_dir(SupportedLocale::Es), ("es", "ltr"));
    assert_eq!(html_lang_dir(SupportedLocale::Fr), ("fr", "ltr"));
}

mod locale_offer {
    use super::*;
    use web_ui_common::shell_guest::locale_offer;

    const PAGE: &str = "/en/listings?guests=2";

    /// FR-9: shown to a signed-in guest whose saved language differs from
    /// the page's, until dismissed for that language.
    #[test]
    fn locale_offer_follows_the_saved_language_and_its_dismissal() {
        let offer = locale_offer(true, SupportedLocale::En, Some("es"), None, PAGE);
        let offer = offer.expect("offered");
        assert_eq!(offer.preferred, SupportedLocale::Es);
        assert_eq!(offer.next, PAGE);
        assert!(locale_offer(false, SupportedLocale::En, Some("es"), None, PAGE).is_none());
        assert!(locale_offer(true, SupportedLocale::Es, Some("es"), None, PAGE).is_none());
        assert!(locale_offer(true, SupportedLocale::En, Some("es"), Some("es"), PAGE).is_none());
        assert!(
            locale_offer(true, SupportedLocale::En, Some("fr"), Some("es"), PAGE).is_some(),
            "a new preference brings the offer back"
        );
        assert!(locale_offer(true, SupportedLocale::En, None, None, PAGE).is_none());
        assert!(locale_offer(true, SupportedLocale::En, Some("de"), None, PAGE).is_none());
    }

    /// The banner speaks the saved language, on any page language.
    #[tokio::test]
    async fn locale_offer_banner_is_in_the_saved_language() {
        let cx = &in_locale(SupportedLocale::En);
        let shell = GuestShell {
            offer: locale_offer(true, SupportedLocale::En, Some("fr"), None, PAGE),
            ..guest(Some(NavUser {
                name: "Ada".into(),
                email: "ada@example.com".into(),
            }))
        };
        let out = html(view! { guest_chrome(shell: shell) }, cx).await;
        assert!(
            out.contains(r#"id="locale-offer" role="status" lang="fr""#),
            "{out}"
        );
        assert!(out.contains("Voir cette page en français"), "{out}");
        assert!(out.contains(">Ignorer</button>"), "{out}");
        for form in [
            r#"<form method="post" action="/language/fr">"#,
            r#"<form method="post" action="/language/offer/dismiss">"#,
        ] {
            assert!(out.contains(form), "{form}: {out}");
        }
        let plain = html(view! { guest_chrome(shell: guest(None)) }, cx).await;
        assert!(!plain.contains("locale-offer"), "{plain}");
    }
}

/// Spec 108 FR-18: the admin portal stays English. Its chrome uses shared
/// translated components; with the admin's pinned `en` or no locale at all,
/// they show English text, never a bare Fluent key or isolation marks.
#[tokio::test]
async fn admin_chrome_is_english_with_no_message_keys() {
    for cx in [&in_locale(SupportedLocale::En), &Cx::new()] {
        let out = html(
            view! { admin_chrome(shell: admin(Some(AdminRole::Admin))) },
            cx,
        )
        .await;
        assert!(out.contains("Switch to"), "{out}");
        for leak in ["client_theme_", "shell_", "{ $", "\u{2068}", "\u{2069}"] {
            assert!(!out.contains(leak), "{leak:?} leaked: {out}");
        }
    }
}
