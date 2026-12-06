//! Shared add-on service presentation and form-parsing helpers for the guest portal.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use common::addon::{
    AddonDateMode, AddonPricingUnit, AddonValidationError, ListingAddonDto, SelectedAddonInput,
};
use rust_decimal::Decimal;
use topcoat::context::Cx;
use uuid::Uuid;
use web_ui_common::components::domain::listing_detail::listing_addon_unit_label;
use web_ui_common::l10n::money::{MoneyStyle, format_money};
use web_ui_common::l10n::plain;

use crate::l10n::{active, t};

/// The pricing unit as guests read it ("per night", "por noche").
pub fn pricing_unit_label(cx: &Cx, unit: AddonPricingUnit) -> String {
    listing_addon_unit_label(cx, unit)
}

/// Converts a listing-currency add-on unit price using `fx_rate` (rounded to
/// 2 decimal places) and formats it in `currency` for the request's language.
/// A currency that cannot be formatted shows a translated "price unavailable",
/// never a guessed figure.
pub fn converted_addon_price(
    cx: &Cx,
    unit_price: Decimal,
    fx_rate: Decimal,
    currency: &str,
) -> String {
    let converted = (unit_price * fx_rate).round_dp(2);
    format_money(active(cx), currency, converted, MoneyStyle::Item).unwrap_or_else(|error| {
        tracing::error!(currency, %error, "add-on price could not be formatted");
        plain(cx, t!(addon_price_unavailable))
    })
}

/// Parses selected add-ons from flattened form fields (`addon_selected_<id>`,
/// `addon_qty_<id>`, `addon_date_<id>`, `addon_note_<id>`,
/// `addon_expected_price_<id>`, `addon_expected_taxable_<id>`).
///
/// Preserves the listing's `sort_order` and returns each selected item in
/// deterministic order for quoting and booking/request submission.
pub fn parse_selected_addons(
    fields: &BTreeMap<String, String>,
    available: &[ListingAddonDto],
) -> Vec<SelectedAddonInput> {
    let mut selected = Vec::new();
    for addon in available.iter().filter(|a| a.is_active) {
        let id = addon.id;
        let is_selected = fields
            .get(&format!("addon_selected_{id}"))
            .is_some_and(|v| !v.trim().is_empty());
        if !is_selected {
            continue;
        }
        let quantity = fields
            .get(&format!("addon_qty_{id}"))
            .and_then(|raw| raw.trim().parse::<i32>().ok())
            .unwrap_or(addon.min_quantity);
        let service_date = if addon.date_mode == AddonDateMode::None {
            None
        } else {
            fields
                .get(&format!("addon_date_{id}"))
                .map(|raw| raw.trim())
                .filter(|raw| !raw.is_empty())
                .and_then(|raw| NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok())
        };
        let guest_note = fields
            .get(&format!("addon_note_{id}"))
            .map(|raw| raw.trim())
            .filter(|raw| !raw.is_empty())
            .map(str::to_string);
        let (expected_unit_price, expected_is_taxable) = if addon.pricing_unit.is_quote_on_request()
        {
            (None, None)
        } else {
            let price = fields
                .get(&format!("addon_expected_price_{id}"))
                .and_then(|raw| raw.trim().parse::<Decimal>().ok())
                .or(addon.unit_price);
            let taxable = fields
                .get(&format!("addon_expected_taxable_{id}"))
                .and_then(|raw| raw.trim().parse::<bool>().ok())
                .or(Some(addon.is_taxable));
            (price, taxable)
        };
        selected.push(SelectedAddonInput {
            listing_addon_id: id,
            quantity,
            service_date,
            guest_note,
            expected_unit_price,
            expected_is_taxable,
        });
    }
    selected
}

/// Returns `true` when any selected add-on has `pricing_unit == QuoteOnRequest`.
pub fn has_quote_on_request(
    selected: &[SelectedAddonInput],
    available: &[ListingAddonDto],
) -> bool {
    selected.iter().any(|item| {
        available
            .iter()
            .find(|a| a.id == item.listing_addon_id)
            .is_some_and(|a| a.pricing_unit.is_quote_on_request())
    })
}

/// Filters `selected` down to fixed-price add-ons so `/api/v1/bookings/quote`
/// can price stay + fixed add-ons while `quote_on_request` items stay flagged as
/// pending host quote.
pub fn fixed_price_selected_addons(
    selected: &[SelectedAddonInput],
    available: &[ListingAddonDto],
) -> Vec<SelectedAddonInput> {
    selected
        .iter()
        .filter(|item| {
            available
                .iter()
                .find(|a| a.id == item.listing_addon_id)
                .is_some_and(|a| !a.pricing_unit.is_quote_on_request())
        })
        .cloned()
        .collect()
}

/// Names of selected `quote_on_request` add-ons, preserving selection order.
pub fn quote_on_request_names(
    selected: &[SelectedAddonInput],
    available: &[ListingAddonDto],
) -> Vec<String> {
    selected
        .iter()
        .filter_map(|item| {
            available
                .iter()
                .find(|a| a.id == item.listing_addon_id && a.pricing_unit.is_quote_on_request())
                .map(|a| a.name.clone())
        })
        .collect()
}

/// Maps backend add-on API error codes to guest-friendly copy in the
/// request's language.
pub fn addon_error_message(cx: &Cx, code_or_text: &str) -> Option<String> {
    let text = if code_or_text.contains("ADDON_CHANGED") {
        t!(addon_error_changed)
    } else if code_or_text.contains("ADDON_UNAVAILABLE") {
        t!(addon_error_unavailable)
    } else if code_or_text.contains("ADDON_QUOTE_REQUIRED") {
        t!(addon_error_quote_required)
    } else if code_or_text.contains("INVALID_ADDON_QUANTITY") {
        t!(addon_error_quantity)
    } else if code_or_text.contains("INVALID_ADDON_SERVICE_DATE") {
        t!(addon_error_service_date)
    } else if code_or_text.contains("INVALID_ADDON_NOTE") {
        t!(addon_error_note)
    } else if code_or_text.contains("DUPLICATE_ADDON") {
        t!(addon_error_duplicate)
    } else if code_or_text.contains("ADDON_AMOUNT_OVERFLOW") {
        t!(addon_error_overflow)
    } else {
        return None;
    };
    Some(plain(cx, text))
}

/// Formats an [`AddonValidationError`] into guest-friendly copy.
pub fn addon_validation_message(cx: &Cx, err: &AddonValidationError) -> String {
    addon_error_message(cx, err.code())
        .unwrap_or_else(|| crate::l10n::error_text(cx, Some(err.code()), &err.to_string()))
}

/// Looks up a submitted form string for an add-on by field prefix and UUID.
pub fn addon_field<'a>(fields: &'a BTreeMap<String, String>, prefix: &str, id: Uuid) -> &'a str {
    fields
        .get(&format!("{prefix}{id}"))
        .map_or("", String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use rust_decimal_macros::dec;

    fn sample_addon(id: Uuid, unit: AddonPricingUnit, price: Option<Decimal>) -> ListingAddonDto {
        let now = DateTime::<Utc>::from_timestamp(1_700_000_000, 0).unwrap_or_default();
        ListingAddonDto {
            id,
            listing_id: Uuid::now_v7(),
            catalogue_id: None,
            name: "Private Chef".to_string(),
            description: "In-villa dinner".to_string(),
            pricing_unit: unit,
            unit_price: price,
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 4,
            date_mode: AddonDateMode::Optional,
            note_prompt: Some("Dietary needs".to_string()),
            is_active: true,
            sort_order: 0,
            created_at: now,
            updated_at: now,
        }
    }

    fn cx(code: &str) -> topcoat::context::Cx {
        match code {
            "es" => topcoat::context::Cx::new().with(topcoat::l10n::locale!("es")),
            "fr" => topcoat::context::Cx::new().with(topcoat::l10n::locale!("fr")),
            _ => topcoat::context::Cx::new().with(topcoat::l10n::locale!("en")),
        }
    }

    #[test]
    fn pricing_unit_labels_match_guest_copy() {
        let en = cx("en");
        let label = |unit| pricing_unit_label(&en, unit);
        assert_eq!(label(AddonPricingUnit::PerStay), "per stay");
        assert_eq!(label(AddonPricingUnit::PerNight), "per night");
        assert_eq!(label(AddonPricingUnit::PerPerson), "per guest");
        assert_eq!(
            label(AddonPricingUnit::PerPersonPerNight),
            "per guest / night"
        );
        assert_eq!(label(AddonPricingUnit::PerTrip), "per trip");
        assert_eq!(label(AddonPricingUnit::QuoteOnRequest), "Quote on request");
        assert_eq!(
            pricing_unit_label(&cx("es"), AddonPricingUnit::PerNight),
            "por noche"
        );
    }

    #[test]
    fn converted_price_rounds_and_formats_in_currency() {
        assert_eq!(
            converted_addon_price(&cx("en"), dec!(100.00), dec!(158.50), "JMD"),
            "J$15,850.00"
        );
        assert_eq!(
            converted_addon_price(&cx("en"), dec!(125.00), dec!(1.00), "USD"),
            "US$125.00"
        );
        assert_eq!(
            converted_addon_price(&cx("fr"), dec!(125.00), dec!(1.00), "USD"),
            "125,00\u{a0}$US"
        );
    }

    #[test]
    fn an_unformattable_currency_shows_no_figure() {
        let text = converted_addon_price(&cx("es"), dec!(125.00), dec!(1.00), "US");
        assert_eq!(text, "Precio no disponible");
    }

    #[test]
    fn addon_errors_are_translated_by_code() {
        assert_eq!(
            addon_error_message(&cx("fr"), "DUPLICATE_ADDON").as_deref(),
            Some("Chaque service ne peut être choisi qu'une seule fois.")
        );
        assert!(addon_error_message(&cx("en"), "SOMETHING_ELSE").is_none());
    }

    #[test]
    fn parse_selected_addons_extracts_drift_and_excludes_unselected() {
        let fixed_id = Uuid::now_v7();
        let quote_id = Uuid::now_v7();
        let available = vec![
            sample_addon(fixed_id, AddonPricingUnit::PerStay, Some(dec!(200.00))),
            sample_addon(quote_id, AddonPricingUnit::QuoteOnRequest, None),
        ];
        let mut fields = BTreeMap::new();
        fields.insert(format!("addon_selected_{fixed_id}"), "on".to_string());
        fields.insert(format!("addon_qty_{fixed_id}"), "2".to_string());
        fields.insert(format!("addon_date_{fixed_id}"), "2030-08-02".to_string());
        fields.insert(
            format!("addon_note_{fixed_id}"),
            "  No shellfish  ".to_string(),
        );
        fields.insert(
            format!("addon_expected_price_{fixed_id}"),
            "190.00".to_string(),
        );
        fields.insert(
            format!("addon_expected_taxable_{fixed_id}"),
            "false".to_string(),
        );
        // Unselected quote_id still has default qty/note fields from HTML form
        fields.insert(format!("addon_qty_{quote_id}"), "1".to_string());

        let parsed = parse_selected_addons(&fields, &available);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].listing_addon_id, fixed_id);
        assert_eq!(parsed[0].quantity, 2);
        assert_eq!(parsed[0].service_date, NaiveDate::from_ymd_opt(2030, 8, 2));
        assert_eq!(parsed[0].guest_note.as_deref(), Some("No shellfish"));
        assert_eq!(parsed[0].expected_unit_price, Some(dec!(190.00)));
        assert_eq!(parsed[0].expected_is_taxable, Some(false));
        assert!(!has_quote_on_request(&parsed, &available));
    }
}
