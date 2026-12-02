//! Shared add-on service presentation and form-parsing helpers for the guest portal.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use common::addon::{
    AddonDateMode, AddonPricingUnit, AddonValidationError, ListingAddonDto, SelectedAddonInput,
};
use rust_decimal::Decimal;
use uuid::Uuid;
use web_ui_common::components::domain::price_breakdown::money;

/// Human-readable pricing unit label shown across guest portal views.
pub fn pricing_unit_label(unit: AddonPricingUnit) -> &'static str {
    match unit {
        AddonPricingUnit::PerStay => "per stay",
        AddonPricingUnit::PerNight => "per night",
        AddonPricingUnit::PerPerson => "per guest",
        AddonPricingUnit::PerPersonPerNight => "per guest / night",
        AddonPricingUnit::PerTrip => "per trip",
        AddonPricingUnit::QuoteOnRequest => "Quote on request",
    }
}

/// Converts a listing-currency add-on unit price using `fx_rate` (rounded to
/// 2 decimal places) and formats it in `currency`.
pub fn converted_addon_price(unit_price: Decimal, fx_rate: Decimal, currency: &str) -> String {
    let converted = (unit_price * fx_rate).round_dp(2);
    money(currency, converted)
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

/// Maps backend add-on API error codes to guest-friendly copy.
pub fn addon_error_message(code_or_text: &str) -> Option<&'static str> {
    if code_or_text.contains("ADDON_CHANGED") {
        Some(
            "One or more add-on prices or tax settings changed. Please review the updated quote and try again.",
        )
    } else if code_or_text.contains("ADDON_UNAVAILABLE") {
        Some("One or more selected add-ons are no longer available for this property.")
    } else if code_or_text.contains("ADDON_QUOTE_REQUIRED") {
        Some("One or more selected add-ons require a host quote. Please send a request to book.")
    } else if code_or_text.contains("INVALID_ADDON_QUANTITY") {
        Some("Please choose a valid quantity within each add-on's allowed range.")
    } else if code_or_text.contains("INVALID_ADDON_SERVICE_DATE") {
        Some(
            "Each add-on service date must fall between check-in and check-out (and is required where marked).",
        )
    } else if code_or_text.contains("INVALID_ADDON_NOTE") {
        Some("Add-on notes must be 500 characters or fewer.")
    } else if code_or_text.contains("DUPLICATE_ADDON") {
        Some("Each add-on can only be selected once.")
    } else if code_or_text.contains("ADDON_AMOUNT_OVERFLOW") {
        Some("The selected add-on total exceeds supported limits.")
    } else {
        None
    }
}

/// Formats an [`AddonValidationError`] into guest-friendly copy.
pub fn addon_validation_message(err: &AddonValidationError) -> String {
    addon_error_message(err.code()).map_or_else(|| err.to_string(), str::to_string)
}

/// Looks up a submitted form string for an add-on by field prefix and UUID.
pub fn addon_field<'a>(fields: &'a BTreeMap<String, String>, prefix: &str, id: Uuid) -> &'a str {
    fields
        .get(&format!("{prefix}{id}"))
        .map(String::as_str)
        .unwrap_or("")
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

    #[test]
    fn pricing_unit_labels_match_guest_copy() {
        assert_eq!(pricing_unit_label(AddonPricingUnit::PerStay), "per stay");
        assert_eq!(pricing_unit_label(AddonPricingUnit::PerNight), "per night");
        assert_eq!(pricing_unit_label(AddonPricingUnit::PerPerson), "per guest");
        assert_eq!(
            pricing_unit_label(AddonPricingUnit::PerPersonPerNight),
            "per guest / night"
        );
        assert_eq!(pricing_unit_label(AddonPricingUnit::PerTrip), "per trip");
        assert_eq!(
            pricing_unit_label(AddonPricingUnit::QuoteOnRequest),
            "Quote on request"
        );
    }

    #[test]
    fn converted_price_rounds_and_formats_in_currency() {
        assert_eq!(
            converted_addon_price(dec!(100.00), dec!(158.50), "JMD"),
            "JMD $15,850.00"
        );
        assert_eq!(
            converted_addon_price(dec!(125.00), dec!(1.00), "USD"),
            "USD $125.00"
        );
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
