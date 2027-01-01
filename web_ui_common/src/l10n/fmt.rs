//! Dates and calendar labels in the guest's language (spec 108 FR-11).
//!
//! Callers convert to the time zone they show (Jamaica, or the listing's)
//! before calling; these functions only format. Machine formats such as
//! `%Y-%m-%d` in URLs and inputs stay `chrono` and do not come here. Tax
//! documents keep their English `chrono` formats (FR-14).

use chrono::{Datelike, NaiveDate, NaiveDateTime, Timelike, Weekday};
use common::locale::SupportedLocale;
use topcoat::l10n::{DateTime, DateTimeStyle};

use super::{strip_isolation, t, to_topcoat};

/// `day` as `locale` writes it in `style`: "Dec 5, 2026", "5 dic 2026",
/// "5 déc. 2026" for [`DateTimeStyle::Medium`].
pub fn date(locale: SupportedLocale, day: NaiveDate, style: DateTimeStyle) -> String {
    to_datetime(day)
        .map(|value| value.date_style(style).resolve_in(&to_topcoat(locale)))
        .unwrap_or_else(|| iso_fallback(day.to_string()))
}

/// `at` with a date and a time of day: "Dec 5, 2026, 2:05 PM" (en) or
/// "5 dic 2026, 14:05" (es) for medium date and short time. `at` is
/// already in the zone the caller shows.
pub fn date_time(
    locale: SupportedLocale,
    at: NaiveDateTime,
    date_style: DateTimeStyle,
    time_style: DateTimeStyle,
) -> String {
    to_datetime(at.date())
        .and_then(|value| {
            // A leap second (60) is shown as :59.
            let second = u8::try_from(at.second().min(59)).ok()?;
            value.at(
                u8::try_from(at.hour()).ok()?,
                u8::try_from(at.minute()).ok()?,
                second,
            )
        })
        .map(|value| {
            value
                .date_style(date_style)
                .time_style(time_style)
                .resolve_in(&to_topcoat(locale))
        })
        .unwrap_or_else(|| iso_fallback(at.format("%Y-%m-%d %H:%M").to_string()))
}

/// A stay date with its weekday: "Sat, Dec 5, 2026", "sáb, 5 dic 2026",
/// "sam. 5 déc. 2026". Replaces the portals' `%a %-d %b %Y`.
pub fn stay_date(locale: SupportedLocale, day: NaiveDate) -> String {
    let weekday = weekday_abbr(locale, day.weekday());
    let date = date(locale, day, DateTimeStyle::Medium);
    strip_isolation(&t!(stay_date, weekday, date).resolve_in(&to_topcoat(locale)))
}

/// A calendar month heading: "December 2026", "diciembre de 2026",
/// "décembre 2026". A month outside 1–12 is shown as "13/2026".
pub fn month_caption(locale: SupportedLocale, year: i32, month: u32) -> String {
    let Some(month_name) = month_name(locale, month) else {
        tracing::warn!(year, month, "calendar month out of range");
        return format!("{month}/{year}");
    };
    // The year is passed as text: a Fluent number would group it ("2,026").
    let year = year.to_string();
    strip_isolation(&t!(cal_caption, month: month_name, year).resolve_in(&to_topcoat(locale)))
}

/// The two-letter calendar column header for `day`: "Su", "do", "di".
pub fn weekday_short(locale: SupportedLocale, day: Weekday) -> String {
    let translation = match day {
        Weekday::Sun => t!(cal_weekday_short_0),
        Weekday::Mon => t!(cal_weekday_short_1),
        Weekday::Tue => t!(cal_weekday_short_2),
        Weekday::Wed => t!(cal_weekday_short_3),
        Weekday::Thu => t!(cal_weekday_short_4),
        Weekday::Fri => t!(cal_weekday_short_5),
        Weekday::Sat => t!(cal_weekday_short_6),
    };
    translation.resolve_in(&to_topcoat(locale)).into_owned()
}

/// The abbreviated weekday before a stay date: "Sat", "sáb", "sam.".
pub fn weekday_abbr(locale: SupportedLocale, day: Weekday) -> String {
    let translation = match day {
        Weekday::Sun => t!(weekday_abbr_0),
        Weekday::Mon => t!(weekday_abbr_1),
        Weekday::Tue => t!(weekday_abbr_2),
        Weekday::Wed => t!(weekday_abbr_3),
        Weekday::Thu => t!(weekday_abbr_4),
        Weekday::Fri => t!(weekday_abbr_5),
        Weekday::Sat => t!(weekday_abbr_6),
    };
    translation.resolve_in(&to_topcoat(locale)).into_owned()
}

/// The standalone month name, or `None` outside 1–12.
pub fn month_name(locale: SupportedLocale, month: u32) -> Option<String> {
    let translation = match month {
        1 => t!(cal_month_1),
        2 => t!(cal_month_2),
        3 => t!(cal_month_3),
        4 => t!(cal_month_4),
        5 => t!(cal_month_5),
        6 => t!(cal_month_6),
        7 => t!(cal_month_7),
        8 => t!(cal_month_8),
        9 => t!(cal_month_9),
        10 => t!(cal_month_10),
        11 => t!(cal_month_11),
        12 => t!(cal_month_12),
        _ => return None,
    };
    Some(translation.resolve_in(&to_topcoat(locale)).into_owned())
}

/// A review rating to one decimal place: "4.9" (en), "4,9" (es, fr).
/// Ratings are averages, not money, so they may be floating point.
pub fn rating(locale: SupportedLocale, value: f64) -> String {
    let text = format!("{value:.1}");
    match locale {
        SupportedLocale::En => text,
        SupportedLocale::Es | SupportedLocale::Fr => text.replace('.', ","),
    }
}

/// `day` as a Topcoat date, or `None` for a year or day ICU rejects.
fn to_datetime(day: NaiveDate) -> Option<DateTime> {
    let month = u8::try_from(day.month()).ok()?;
    let dom = u8::try_from(day.day()).ok()?;
    DateTime::date(day.year(), month, dom)
}

/// The ISO text shown when a date cannot be localized. Dates are not money,
/// so a readable fallback is allowed (spec 108, edge case 11); it is logged.
fn iso_fallback(iso: String) -> String {
    tracing::warn!(date = %iso, "date could not be localized; showing ISO");
    iso
}
