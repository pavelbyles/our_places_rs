//! Header controls shared by both portals.

use topcoat::{
    Result,
    icon::iconify::iconify_icon,
    view::{Attributes, View, attributes, class, component, view},
};

use crate::components::svg_icon::svg_icon;

use crate::l10n::{plain, t};
use crate::theme::ThemeChoice;
use topcoat::context::Cx;

/// The 44px pill that cycles light → dim → dark (`ui.js`). Its label names
/// the theme it switches to.
#[component]
pub async fn theme_toggle(
    cx: &Cx,
    /// The theme the page was rendered with.
    theme: ThemeChoice,
    /// Extra HTML attributes for the button; `class` is merged with the defaults.
    #[default]
    mut attrs: Attributes,
) -> Result<impl View> {
    // The same strings `ui.js` uses once the theme cycles (`op-i18n`).
    let label = plain(
        cx,
        match theme.next() {
            ThemeChoice::Light => t!(client_theme_light),
            ThemeChoice::Dim => t!(client_theme_dim),
            ThemeChoice::Dark => t!(client_theme_dark),
        },
    );
    Ok(view! {
        <button
            type="button"
            data-theme-cycle=""
            data-theme-current=(theme.cookie_value())
            aria-label=(label)
            class=(class!(
                "inline-flex size-11 items-center justify-center rounded-full border border-border text-foreground",
                attrs.remove("class"),
            ))
            (attrs)
        >
            svg_icon(
                data: iconify_icon!("lucide:moon"),
                attrs: attributes! { class="size-5" aria-hidden="true" }
            )
        </button>
    })
}
