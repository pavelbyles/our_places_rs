use topcoat::cookie::{Cookies, cookies};
use topcoat::router::request::uri;
use topcoat::{
    Result,
    context::Cx,
    router::layout,
    view::{Child, View},
};
use web_ui_common::shell_guest::{guest_shell, locale_offer};

use crate::l10n::{LOCALE_COOKIE, active};
use crate::pages::language::OFFER_DISMISSED_COOKIE;
use crate::support::{display_currency, nav_user};

/// Wraps every page in the guest shell (full document, or just the page
/// for HTMX partial requests).
#[layout("/{locale}")]
pub async fn guest_layout(
    cx: &Cx,
    /// The page being wrapped.
    slot: Child<'_>,
) -> Result<impl View> {
    let user = nav_user(cx).await;
    // FR-9: the remembered language stands in for the profile's, so the
    // offer costs no API call.
    let jar = cookies(cx);
    let current = uri(cx)
        .path_and_query()
        .map_or_else(|| "/".to_string(), |pq| pq.as_str().to_string());
    let offer = locale_offer(
        user.is_some(),
        active(cx),
        jar.get(LOCALE_COOKIE).as_ref().map(|c| c.value()),
        jar.get(OFFER_DISMISSED_COOKIE).as_ref().map(|c| c.value()),
        &current,
    );
    guest_shell(
        cx,
        topcoat::tailwind::stylesheet!(),
        user,
        display_currency(cx).await,
        offer,
        slot,
    )
    .await
}
