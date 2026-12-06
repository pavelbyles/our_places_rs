//! The strings `ui.js` shows on guest pages (spec 108 FR-13), as the JSON
//! for `<script type="application/json" id="op-i18n">`.
//!
//! Templates keep a `{name}` placeholder that `ui.js` fills in (the date a
//! guest picked, the month shown). Admin-only strings (photo upload,
//! templates, row reordering) are not here: the admin portal renders no
//! block and `ui.js` keeps its English.

use chrono::Weekday;
use topcoat::context::Cx;

use super::fmt::weekday_short;
use super::{active_or_en, plain, t};

/// The `op-i18n` JSON for the request's language, with `<` escaped so the
/// block can never close its `<script>` element early.
pub fn strings_json(cx: &Cx) -> String {
    let locale = active_or_en(cx);
    let month_names: Vec<String> = (1..=12)
        .map(|month| crate::l10n::fmt::month_name(locale, month).unwrap_or_default())
        .collect();
    let day_names: Vec<String> = [
        Weekday::Sun,
        Weekday::Mon,
        Weekday::Tue,
        Weekday::Wed,
        Weekday::Thu,
        Weekday::Fri,
        Weekday::Sat,
    ]
    .into_iter()
    .map(|day| weekday_short(locale, day))
    .collect();
    let strings = serde_json::json!({
        "theme_light": plain(cx, t!(client_theme_light)),
        "theme_dim": plain(cx, t!(client_theme_dim)),
        "theme_dark": plain(cx, t!(client_theme_dark)),
        "date_picker": plain(cx, t!(client_date_picker)),
        "previous_month": plain(cx, t!(client_previous_month)),
        "next_month": plain(cx, t!(client_next_month)),
        "month_caption": plain(cx, t!(cal_caption, month: "{month}", year: "{year}")),
        "month_names": month_names,
        "day_names": day_names,
        "cal_range_unavailable": plain(cx, t!(client_cal_range_unavailable)),
        "cal_night_unavailable": plain(cx, t!(client_cal_night_unavailable)),
        "cal_check_in_selected": plain(cx, t!(client_cal_check_in_selected, date: "{date}")),
        "cal_check_out_selected": plain(cx, t!(client_cal_check_out_selected, date: "{date}")),
    });
    strings.to_string().replace('<', "\\u003c")
}
