//! `<title>`s of the guest's static pages (spec 102 §1.5.3), in the page's
//! language (spec 108 FR-16). The site name is appended by [`page_title`];
//! `/` keeps the router's default.

use topcoat::{Result, context::Cx, metadata::Metadata};
use web_ui_common::l10n::plain;
use web_ui_common::site_config::page_title;

use crate::l10n::t;

/// A static page with its own title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Title {
    /// `/listings`.
    Listings,
    /// `/about`.
    About,
    /// `/terms`.
    Terms,
    /// `/cancellation-policy`.
    Cancellation,
    /// `/privacy-policy`.
    Privacy,
    /// `/house-rules`.
    HouseRules,
    /// `/login`.
    SignIn,
    /// `/register`.
    Register,
}

/// `/listings`.
pub const LISTINGS: Title = Title::Listings;
/// `/about`.
pub const ABOUT: Title = Title::About;
/// `/terms`.
pub const TERMS: Title = Title::Terms;
/// `/cancellation-policy`.
pub const CANCELLATION: Title = Title::Cancellation;
/// `/privacy-policy`.
pub const PRIVACY: Title = Title::Privacy;
/// `/house-rules`.
pub const HOUSE_RULES: Title = Title::HouseRules;
/// `/login`.
pub const SIGN_IN: Title = Title::SignIn;
/// `/register`.
pub const REGISTER: Title = Title::Register;

/// The full `<title>` text for `title` in the request's language, with the
/// site name appended.
pub fn text(cx: &Cx, title: Title) -> String {
    let name = match title {
        Title::Listings => t!(title_listings),
        Title::About => t!(title_about),
        Title::Terms => t!(title_terms),
        Title::Cancellation => t!(title_cancellation),
        Title::Privacy => t!(title_privacy),
        Title::HouseRules => t!(title_house_rules),
        Title::SignIn => t!(title_sign_in),
        Title::Register => t!(title_register),
    };
    page_title(&plain(cx, name))
}

macro_rules! title_fns {
    ($($fn_name:ident => $title:ident),* $(,)?) => {
        $(
            async fn $fn_name(cx: &Cx) -> Result<Metadata> {
                Ok(Metadata::new().title(text(cx, Title::$title)))
            }
        )*

        /// Page metadata setting `title`, resolved per request so it is in
        /// the page's language.
        pub fn metadata(title: Title) -> Metadata {
            match title {
                $(Title::$title => Metadata::from_fn($fn_name),)*
            }
        }
    };
}

title_fns! {
    listings_title => Listings,
    about_title => About,
    terms_title => Terms,
    cancellation_title => Cancellation,
    privacy_title => Privacy,
    house_rules_title => HouseRules,
    sign_in_title => SignIn,
    register_title => Register,
}
