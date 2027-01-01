//! Spec 108 FR-11: dates and calendar labels in the guest's language.
//! Expected strings are CLDR 47 output (checked against Node's ICU 77).

use chrono::{NaiveDate, Weekday};
use common::locale::SupportedLocale::{En, Es, Fr};
use topcoat::l10n::DateTimeStyle;
use web_ui_common::l10n::fmt::{date, date_time, month_caption, stay_date, weekday_short};

fn day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 5).unwrap_or_default()
}

/// Spaces normalised: CLDR uses U+202F/U+00A0 in some patterns.
fn spaced(text: &str) -> String {
    text.replace(['\u{202f}', '\u{a0}'], " ")
}

#[test]
fn dates_follow_each_locale() {
    assert_eq!(date(En, day(), DateTimeStyle::Medium), "Dec 5, 2026");
    assert_eq!(date(Es, day(), DateTimeStyle::Medium), "5 dic 2026");
    assert_eq!(date(Fr, day(), DateTimeStyle::Medium), "5 déc. 2026");
    assert_eq!(date(En, day(), DateTimeStyle::Long), "December 5, 2026");
    assert_eq!(
        date(Es, day(), DateTimeStyle::Long),
        "5 de diciembre de 2026"
    );
    assert_eq!(date(Fr, day(), DateTimeStyle::Long), "5 décembre 2026");
    assert_eq!(
        date(Es, day(), DateTimeStyle::Full),
        "sábado, 5 de diciembre de 2026"
    );
    assert_eq!(
        date(Fr, day(), DateTimeStyle::Full),
        "samedi 5 décembre 2026"
    );
}

#[test]
fn stay_dates_name_the_weekday() {
    assert_eq!(stay_date(En, day()), "Sat, Dec 5, 2026");
    assert_eq!(stay_date(Es, day()), "sáb, 5 dic 2026");
    assert_eq!(stay_date(Fr, day()), "sam. 5 déc. 2026");
}

#[test]
fn timestamps_use_the_locale_clock() {
    let at = day().and_hms_opt(14, 5, 0).unwrap_or_default();
    let short = DateTimeStyle::Short;
    let medium = DateTimeStyle::Medium;
    assert_eq!(
        spaced(&date_time(En, at, medium, short)),
        "Dec 5, 2026, 2:05 PM"
    );
    assert_eq!(
        spaced(&date_time(Es, at, medium, short)),
        "5 dic 2026, 14:05"
    );
    assert_eq!(
        spaced(&date_time(Fr, at, medium, short)),
        "5 déc. 2026, 14:05"
    );
}

#[test]
fn calendar_captions_never_group_the_year() {
    assert_eq!(month_caption(En, 2026, 12), "December 2026");
    assert_eq!(month_caption(Es, 2026, 12), "diciembre de 2026");
    assert_eq!(month_caption(Fr, 2026, 12), "décembre 2026");
    assert_eq!(month_caption(Fr, 2027, 8), "août 2027");
    assert_eq!(month_caption(Es, 2027, 1), "enero de 2027");
}

#[test]
fn every_month_has_a_name_in_every_locale() {
    for locale in common::locale::SupportedLocale::ALL {
        for month in 1..=12 {
            let caption = month_caption(locale, 2026, month);
            assert!(caption.ends_with("2026"), "{locale} {month}: {caption:?}");
            assert!(
                !caption.contains("cal_month"),
                "untranslated key: {caption:?}"
            );
            assert!(!caption.contains('\u{2068}'), "isolation marks stripped");
        }
    }
}

#[test]
fn an_out_of_range_month_is_shown_numerically() {
    assert_eq!(month_caption(En, 2026, 13), "13/2026");
}

#[test]
fn calendar_weekday_headers() {
    let week = [
        Weekday::Sun,
        Weekday::Mon,
        Weekday::Tue,
        Weekday::Wed,
        Weekday::Thu,
        Weekday::Fri,
        Weekday::Sat,
    ];
    let en: Vec<String> = week.iter().map(|d| weekday_short(En, *d)).collect();
    let es: Vec<String> = week.iter().map(|d| weekday_short(Es, *d)).collect();
    let fr: Vec<String> = week.iter().map(|d| weekday_short(Fr, *d)).collect();
    assert_eq!(en, ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"]);
    assert_eq!(es, ["do", "lu", "ma", "mi", "ju", "vi", "sá"]);
    assert_eq!(fr, ["di", "lu", "ma", "me", "je", "ve", "sa"]);
}

#[test]
fn ratings_use_the_locale_decimal_separator() {
    use web_ui_common::l10n::fmt::rating;
    assert_eq!(rating(En, 4.84), "4.8");
    assert_eq!(rating(Es, 4.9), "4,9");
    assert_eq!(rating(Fr, 5.0), "5,0");
}
