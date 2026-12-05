//! The languages the guest portal is offered in (spec 108 FR-1).
//!
//! [`SupportedLocale`] is the single list of supported languages: it backs the
//! `preferred_locale` column's `CHECK`, the API's validation, the portal's
//! `/{locale}` routing and the sitemap. It has no UI dependencies, so the
//! API crates can use it; the portals convert it to a Topcoat locale with
//! `code().parse()`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// A language the guest portal is translated into.
///
/// Codes are lower-case with no region (`"en"`, `"es"`, `"fr"`). Parsing
/// accepts only these exact codes, so `"EN"` or `"es-MX"` is never a locale
/// here (an `Accept-Language` region is matched by negotiation instead).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SupportedLocale {
    /// English, the default.
    En,
    /// Spanish.
    Es,
    /// French.
    Fr,
}

impl SupportedLocale {
    /// Every supported locale, default first.
    pub const ALL: [Self; 3] = [Self::En, Self::Es, Self::Fr];

    /// The locale used when nothing else chooses one.
    pub const DEFAULT: Self = Self::En;

    /// The canonical code, as used in URLs, cookies and the database.
    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Es => "es",
            Self::Fr => "fr",
        }
    }
}

impl Default for SupportedLocale {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl fmt::Display for SupportedLocale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// A string that is not one of the [`SupportedLocale`] codes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unsupported locale: {0:?}")]
pub struct UnsupportedLocale(pub String);

impl FromStr for SupportedLocale {
    type Err = UnsupportedLocale;

    fn from_str(code: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|locale| locale.code() == code)
            .ok_or_else(|| UnsupportedLocale(code.to_string()))
    }
}

/// Whether a URL path segment looks like a language tag (`en`, `es-MX`,
/// `zh-Hant`): two or three letters, then optional `-` subtags of one to
/// eight letters or digits.
///
/// The guest portal does not redirect such paths to a locale prefix: `/de/x`
/// is a 404, not `/en/de/x` (spec 108 FR-5). No unprefixed guest route may
/// start with a locale-shaped segment.
pub fn is_locale_shaped(segment: &str) -> bool {
    let mut parts = segment.split('-');
    let language_ok = parts.next().is_some_and(|lang| {
        (2..=3).contains(&lang.len()) && lang.chars().all(|c| c.is_ascii_alphabetic())
    });
    language_ok
        && parts.all(|sub| {
            (1..=8).contains(&sub.len()) && sub.chars().all(|c| c.is_ascii_alphanumeric())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_lower_case_codes_parse() {
        assert_eq!("en".parse(), Ok(SupportedLocale::En));
        assert_eq!("es".parse(), Ok(SupportedLocale::Es));
        assert_eq!("fr".parse(), Ok(SupportedLocale::Fr));
        for rejected in ["EN", "Es", "es-MX", "de", "", " en", "en "] {
            assert!(
                rejected.parse::<SupportedLocale>().is_err(),
                "{rejected:?} must not parse"
            );
        }
    }

    #[test]
    fn code_display_and_parse_round_trip() {
        for locale in SupportedLocale::ALL {
            assert_eq!(locale.to_string(), locale.code());
            assert_eq!(locale.code().parse(), Ok(locale));
        }
    }

    #[test]
    fn english_is_the_default_and_listed_first() {
        assert_eq!(SupportedLocale::default(), SupportedLocale::En);
        assert_eq!(SupportedLocale::ALL[0], SupportedLocale::DEFAULT);
    }

    #[test]
    fn serde_uses_the_lower_case_code() -> Result<(), serde_json::Error> {
        assert_eq!(serde_json::to_string(&SupportedLocale::Fr)?, r#""fr""#);
        assert_eq!(
            serde_json::from_str::<SupportedLocale>(r#""es""#)?,
            SupportedLocale::Es
        );
        assert!(serde_json::from_str::<SupportedLocale>(r#""de""#).is_err());
        assert!(serde_json::from_str::<SupportedLocale>(r#""EN""#).is_err());
        Ok(())
    }

    #[test]
    fn language_tags_are_locale_shaped() {
        for tag in [
            "en",
            "de",
            "xx",
            "fil",
            "es-MX",
            "zh-Hant",
            "zh-Hant-TW",
            "EN",
            "sr-Latn-RS",
        ] {
            assert!(is_locale_shaped(tag), "{tag:?}");
        }
    }

    #[test]
    fn guest_path_segments_are_not_locale_shaped() {
        for segment in [
            "listings",
            "about",
            "bookings",
            "robots.txt",
            "sitemap.xml",
            "currency",
            "language",
            "logout",
            "",
            "e",
            "en-",
            "en_US",
            "123",
            "es-toolongsubtag",
        ] {
            assert!(!is_locale_shaped(segment), "{segment:?}");
        }
    }
}
