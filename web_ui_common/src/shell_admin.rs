//! The admin portal page shell: sidebar navigation, top bar with the
//! signed-in user, and the main area. Signed-out pages (login, host
//! sign-up) get a centred layout without navigation.

use topcoat::{
    Result,
    asset::Asset,
    context::Cx,
    view::{Child, View, component, view},
};
use web_client::session::AdminRole;

use crate::assets::{HTMX_CONFIG, HTMX_JS, UI_JS};
use crate::components::navbar::theme_toggle;
use crate::components::toast::toast_region;
use crate::fonts::{INTER, NEWSREADER};
use crate::theme::{ThemeChoice, theme_for_request};

/// The signed-in admin-portal user shown in the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminNavUser {
    /// Display name.
    pub name: String,
    /// Email address.
    pub email: String,
    /// Role; user management links are shown to admins only.
    pub role: AdminRole,
    /// Unread messages from guests across the user's listings (every
    /// listing for an admin); shown as "Inbox (n)" when above 0.
    pub unread_messages: i64,
}

/// The unread suffix after "Inbox", as in "Inbox (1)": `None` at 0, the
/// count up to 99, then "(99+)".
pub fn unread_badge_label(unread: i64) -> Option<String> {
    match unread {
        n if n <= 0 => None,
        n if n > 99 => Some("(99+)".to_string()),
        n => Some(format!("({n})")),
    }
}

/// Per-request data the admin shell needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminShell {
    /// Page `<title>` (the console name is appended).
    pub title: String,
    /// The signed-in user, or `None` on signed-out pages.
    pub user: Option<AdminNavUser>,
    /// Theme rendered on `<html>`.
    pub theme: ThemeChoice,
}

const NAV_LINK: &str = "flex h-10 items-center rounded-lg px-3 text-sm text-sidebar-foreground hover:bg-sidebar-accent";

/// Sidebar, top bar, main landmark and toast region (or a centred main for
/// signed-out pages). Rendered without the asset bundle, so it is testable.
#[component]
pub async fn admin_chrome(
    cx: &Cx,
    /// Shell data.
    shell: AdminShell,
    /// Page content.
    #[default]
    child: Child<'_>,
) -> Result<impl View> {
    let AdminShell { user, theme, .. } = shell;
    Ok(view! {
        if let Some(user) = user {
            let is_admin = user.role == AdminRole::Admin;
            let is_staff = user.role == AdminRole::Staff;
            let role_label = match user.role {
                AdminRole::Admin => "Administrator",
                AdminRole::Host => "Host",
                AdminRole::Staff => "Staff",
            };
            let brand_href = if is_staff {
                "/admin/turnovers"
            } else {
                "/admin"
            };
            let unread = unread_badge_label(user.unread_messages);
            let unread_aria = format!("{} unread messages", user.unread_messages);
            <div class="flex min-h-screen">
                <aside
                    class="hidden w-60 shrink-0 border-r border-sidebar-border bg-sidebar p-4 md:block"
                >
                    <a
                        href=(brand_href)
                        class="mb-6 block font-serif text-xl text-sidebar-foreground no-underline"
                    >
                        "Our Places"
                    </a>
                    <nav aria-label="Console" class="flex flex-col gap-1">
                        if is_staff {
                            <a
                                id="admin-sidebar-turnovers-link"
                                href="/admin/turnovers"
                                class=(NAV_LINK)
                            >
                                "Turnover Dispatch"
                            </a>
                        } else {
                            <a href="/admin" class=(NAV_LINK)>"Dashboard"</a>
                            <a href="/admin/listings" class=(NAV_LINK)>"Listings"</a>
                            <a href="/admin/bookings" class=(NAV_LINK)>"Bookings"</a>
                            <a
                                id="admin-sidebar-turnovers-link"
                                href="/admin/turnovers"
                                class=(NAV_LINK)
                            >
                                "Turnover Dispatch"
                            </a>
                            <a
                                id="admin-sidebar-staff-users-link"
                                href="/admin/staff-users"
                                class=(NAV_LINK)
                            >
                                "Staff & Crew"
                            </a>
                            <a href="/admin/inbox" class=(NAV_LINK)>
                                "Inbox"
                                if let Some(label) = unread.clone() {
                                    " "
                                    <span
                                        id="admin-nav-unread"
                                        class="ml-1 font-semibold"
                                        aria-label=(unread_aria.clone())
                                    >
                                        (label)
                                    </span>
                                }
                            </a>
                            <a
                                id="admin-sidebar-message-templates-link"
                                href="/admin/message-templates"
                                class=(NAV_LINK)
                            >
                                "Message templates"
                            </a>
                            <a href="/admin/payouts" class=(NAV_LINK)>"Payouts"</a>
                            <a href="/admin/promo-codes" class=(NAV_LINK)>"Promo codes"</a>
                            <a href="/admin/exchange-rates" class=(NAV_LINK)>
                                "Exchange rates"
                            </a>
                            if is_admin {
                                <p
                                    id="admin-sidebar-users-title"
                                    class="mt-4 px-3 text-xs font-semibold tracking-wide text-muted-foreground uppercase"
                                >
                                    "Users"
                                </p>
                                <a
                                    id="admin-sidebar-users-link"
                                    href="/admin/users"
                                    class=(NAV_LINK)
                                >
                                    "All users"
                                </a>
                                <a
                                    id="admin-sidebar-users-new-link"
                                    href="/admin/users/new"
                                    class=(NAV_LINK)
                                >
                                    "Invite user"
                                </a>
                            }
                        }
                    </nav>
                </aside>
                <div class="flex min-w-0 flex-1 flex-col overflow-x-hidden">
                    <header
                        class="flex items-center justify-between gap-2 border-b border-border px-3 py-3 sm:gap-4 sm:px-6"
                    >
                        <details
                            id="admin-mobile-nav"
                            data-dismiss-outside=""
                            class="relative md:hidden"
                        >
                            <summary
                                aria-label="Menu"
                                class="flex size-11 cursor-pointer list-none items-center justify-center rounded-full border border-border"
                            >
                                "☰"
                            </summary>
                            <nav
                                aria-label="Console (mobile)"
                                class="absolute left-0 z-50 mt-2 flex w-56 flex-col rounded-xl border border-border bg-popover p-2 shadow-sm"
                            >
                                if is_staff {
                                    <a
                                        id="admin-mobile-turnovers-link"
                                        href="/admin/turnovers"
                                        class=(NAV_LINK)
                                    >
                                        "Turnover Dispatch"
                                    </a>
                                } else {
                                    <a href="/admin" class=(NAV_LINK)>"Dashboard"</a>
                                    <a href="/admin/listings" class=(NAV_LINK)>"Listings"</a>
                                    <a href="/admin/bookings" class=(NAV_LINK)>"Bookings"</a>
                                    <a
                                        id="admin-mobile-turnovers-link"
                                        href="/admin/turnovers"
                                        class=(NAV_LINK)
                                    >
                                        "Turnover Dispatch"
                                    </a>
                                    <a
                                        id="admin-mobile-staff-users-link"
                                        href="/admin/staff-users"
                                        class=(NAV_LINK)
                                    >
                                        "Staff & Crew"
                                    </a>
                                    <a href="/admin/inbox" class=(NAV_LINK)>
                                        "Inbox"
                                        if let Some(label) = unread.clone() {
                                            " "
                                            <span
                                                id="admin-mobile-nav-unread"
                                                class="ml-1 font-semibold"
                                                aria-label=(unread_aria.clone())
                                            >
                                                (label)
                                            </span>
                                        }
                                    </a>
                                    <a
                                        id="admin-mobile-message-templates-link"
                                        href="/admin/message-templates"
                                        class=(NAV_LINK)
                                    >
                                        "Message templates"
                                    </a>
                                    <a href="/admin/payouts" class=(NAV_LINK)>"Payouts"</a>
                                    <a href="/admin/promo-codes" class=(NAV_LINK)>
                                        "Promo codes"
                                    </a>
                                    if is_admin {
                                        <a href="/admin/users" class=(NAV_LINK)>"Users"</a>
                                    }
                                }
                            </nav>
                        </details>
                        <div class="ml-auto flex min-w-0 items-center gap-2 sm:gap-3">
                            theme_toggle(theme: theme)
                            <div class="min-w-0 flex-1 text-right text-sm leading-tight sm:flex-initial sm:max-w-xs">
                                <p id="admin-top-user-name" class="truncate font-medium">
                                    (user.name)
                                </p>
                                <p class="truncate text-xs text-muted-foreground">
                                    <span id="admin-top-user-role">(role_label)</span>
                                    " · "
                                    (user.email)
                                </p>
                            </div>
                            <a
                                id="admin-top-account-link"
                                href="/account"
                                class="inline-flex h-10 shrink-0 items-center whitespace-nowrap rounded-full border border-border px-3 text-xs no-underline hover:bg-muted sm:px-4 sm:text-sm"
                            >
                                "Account"
                            </a>
                            <form method="post" action="/logout" class="shrink-0">
                                <button
                                    type="submit"
                                    class="h-10 whitespace-nowrap rounded-full border border-border px-3 text-xs sm:px-4 sm:text-sm"
                                >
                                    "Sign out"
                                </button>
                            </form>
                        </div>
                    </header>
                    <main id="main" class="min-w-0 flex-1 px-3 py-5 sm:px-6 sm:py-8">(child)</main>
                </div>
            </div>
        } else {
            <div class="flex min-h-screen flex-col">
                <header class="flex items-center justify-between px-6 py-4">
                    <span class="font-serif text-xl">"Our Places"</span>
                    theme_toggle(theme: theme)
                </header>
                <main
                    id="main"
                    class="flex flex-1 items-start justify-center px-6 py-12"
                >
                    (child)
                </main>
            </div>
        }
        toast_region()
    })
}

/// Chrome mode for [`admin_document_with_chrome`] and [`admin_shell_with_chrome`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminChrome {
    /// Standard admin console shell with sidebar and topbar.
    Standard,
    /// Standalone full-width guest-styled preview document without admin chrome.
    StandalonePreview {
        /// Whether to load the `Newsreader` display serif font.
        include_newsreader: bool,
    },
}

/// The full admin document: `<html class="dim|dark">`, head with the bin's
/// stylesheet, Inter, htmx and `ui.js` (no inline scripts), then the chrome.
#[component]
pub async fn admin_document(
    cx: &Cx,
    /// Shell data.
    shell: AdminShell,
    /// The bin's compiled Tailwind stylesheet (`topcoat::tailwind::stylesheet!()`).
    stylesheet: Asset,
    /// Page content.
    #[default]
    child: Child<'_>,
) -> Result<impl View> {
    let _ = cx;
    Ok(view! {
        admin_document_with_chrome(
            shell: shell,
            stylesheet: stylesheet,
            chrome: AdminChrome::Standard,
            (child)
        )
    })
}

/// Full admin document parameterized by [`AdminChrome`].
#[component]
pub async fn admin_document_with_chrome(
    cx: &Cx,
    /// Shell data.
    shell: AdminShell,
    /// The bin's compiled Tailwind stylesheet (`topcoat::tailwind::stylesheet!()`).
    stylesheet: Asset,
    /// Chrome mode (`Standard` or `StandalonePreview`).
    chrome: AdminChrome,
    /// Page content.
    #[default]
    child: Child<'_>,
) -> Result<impl View> {
    let _ = cx;
    let title = format!("{} · Our Places Admin", shell.title);
    let html_class = shell.theme.html_class();
    let is_preview = matches!(chrome, AdminChrome::StandalonePreview { .. });
    let include_newsreader = matches!(
        chrome,
        AdminChrome::StandalonePreview {
            include_newsreader: true
        }
    );
    Ok(view! {
        <!DOCTYPE html>
        <html lang="en" class=(html_class) data-guest-preview=(is_preview.then_some("true"))>
            <head>
                <meta charset="utf-8" />
                <meta name="viewport" content="width=device-width, initial-scale=1" />
                <title>(title)</title>
                <meta name="htmx-config" content=(HTMX_CONFIG) />
                topcoat::font::link(font: INTER)
                if include_newsreader {
                    topcoat::font::link(font: NEWSREADER, preload: false)
                }
                <link rel="stylesheet" href=(stylesheet) />
                <script src=(HTMX_JS) defer=(true)></script>
                <script src=(UI_JS) defer=(true)></script>
            </head>
            <body>
                if is_preview {
                    <main id="main-content" class="page-grid">(child)</main>
                    toast_region()
                } else {
                    admin_chrome(shell: shell, (child))
                }
            </body>
        </html>
    })
}

/// Renders an admin page: just `slot` for an HTMX partial request,
/// otherwise the full document. `user` must come from the server session.
pub async fn admin_shell<'a>(
    cx: &'a Cx,
    stylesheet: Asset,
    title: impl Into<String>,
    user: Option<AdminNavUser>,
    slot: Child<'a>,
) -> Result<impl View + 'a> {
    admin_shell_with_chrome(cx, stylesheet, title, user, AdminChrome::Standard, slot).await
}

/// Renders an admin page with an explicit [`AdminChrome`] mode, unwrapping
/// HTMX partial requests cleanly.
pub async fn admin_shell_with_chrome<'a>(
    cx: &'a Cx,
    stylesheet: Asset,
    title: impl Into<String>,
    user: Option<AdminNavUser>,
    chrome: AdminChrome,
    slot: Child<'a>,
) -> Result<impl View + 'a> {
    let partial = topcoat::htmx::hx_request(cx) && !topcoat::htmx::hx_boosted(cx);
    let shell = AdminShell {
        title: title.into(),
        user,
        theme: theme_for_request(cx),
    };
    Ok(view! {
        if partial {
            (slot)
        } else {
            admin_document_with_chrome(
                shell: shell,
                stylesheet: stylesheet,
                chrome: chrome,
                (slot)
            )
        }
    })
}
