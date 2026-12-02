//! Host and admin add-on services management for a listing.
//!
//! Embedded on `/admin/listings/{id}/edit` as `#listing-addons-panel` and
//! exposed as `/admin/listings/{id}/addons` with HTMX mutation endpoints.

use std::collections::HashSet;
use std::str::FromStr;

use common::addon::{
    AddonCatalogueDto, AddonDateMode, AddonPricingUnit, CreateListingAddonRequest,
    DEFAULT_ADDON_MAX_QUANTITY, DEFAULT_ADDON_MIN_QUANTITY, ListingAddonDto,
    UpdateListingAddonRequest, validate_addon_unit_price, validate_non_negative_price,
    validate_quantity_bounds,
};
use common::models::ListingResponse;
use rust_decimal::Decimal;
use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{forbidden, not_found, see_other},
        page, path_param,
    },
    view::{View, component, view},
};
use uuid::Uuid;
use web_client::{client::UserCallError, get_api_client};
use web_ui_common::components::domain::price_breakdown::money;

use super::managed_listing;
use crate::support::{host_or_admin, service_token};

path_param!(id);
path_param!(addon_id);

/// Form payload to attach a catalogue-backed or custom add-on to a listing.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct ListingAddonForm {
    /// Catalogue entry UUID when enabling a catalogue add-on, empty for custom.
    #[serde(default)]
    pub catalogue_id: String,
    /// Display name.
    #[serde(default)]
    pub name: String,
    /// Service description.
    #[serde(default)]
    pub description: String,
    /// Pricing unit (`per_stay`, `per_night`, ..., `quote_on_request`).
    #[serde(default)]
    pub pricing_unit: String,
    /// Unit price in `listing.base_currency` (ignored/cleared for `quote_on_request`).
    #[serde(default)]
    pub unit_price: String,
    /// Taxability checkbox (`Some("on")` when checked; ignored for catalogue-backed add-ons).
    #[serde(default)]
    pub is_taxable: Option<String>,
    /// Minimum quantity (`>= 1`).
    #[serde(default)]
    pub min_quantity: String,
    /// Maximum quantity (`>= min_quantity`).
    #[serde(default)]
    pub max_quantity: String,
    /// Service date requirement (`none`, `optional`, `required`).
    #[serde(default)]
    pub date_mode: String,
    /// Optional note prompt for the guest.
    #[serde(default)]
    pub note_prompt: String,
    /// Display sort order.
    #[serde(default)]
    pub sort_order: String,
}

impl ListingAddonForm {
    /// Blank form defaults for a new custom listing add-on.
    pub fn blank_custom() -> Self {
        Self {
            pricing_unit: AddonPricingUnit::PerStay.as_str().to_string(),
            is_taxable: Some("on".to_string()),
            min_quantity: DEFAULT_ADDON_MIN_QUANTITY.to_string(),
            max_quantity: DEFAULT_ADDON_MAX_QUANTITY.to_string(),
            date_mode: AddonDateMode::None.as_str().to_string(),
            sort_order: "0".to_string(),
            ..Self::default()
        }
    }
}

/// Form payload for toggling active/inactive status on a listing add-on.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct ToggleListingAddonForm {
    /// Target active state (`"true"` or `"false"`).
    #[serde(default)]
    pub is_active: String,
}

fn parse_unit(raw: &str) -> std::result::Result<AddonPricingUnit, String> {
    AddonPricingUnit::from_str(raw).map_err(|_| "Choose a valid pricing unit.".to_string())
}

fn parse_date_mode(raw: &str) -> std::result::Result<AddonDateMode, String> {
    if raw.trim().is_empty() {
        return Ok(AddonDateMode::None);
    }
    AddonDateMode::from_str(raw).map_err(|_| "Choose a valid service date mode.".to_string())
}

fn parse_int_or(raw: &str, default: i32, label: &str) -> std::result::Result<i32, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(default);
    }
    i32::from_str(trimmed).map_err(|_| format!("{label} must be a whole number."))
}

fn parse_unit_price(
    pricing_unit: AddonPricingUnit,
    raw: &str,
) -> std::result::Result<Option<Decimal>, String> {
    if pricing_unit.is_quote_on_request() {
        return Ok(None);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter a unit price for fixed-price add-ons.".to_string());
    }
    let price = Decimal::from_str(trimmed)
        .map_err(|_| "Enter the unit price as a valid decimal number.".to_string())?;
    validate_non_negative_price(price).map_err(|e| e.to_string())?;
    validate_addon_unit_price(pricing_unit, Some(price)).map_err(|e| e.to_string())
}

/// Parses and validates [`ListingAddonForm`] into a [`CreateListingAddonRequest`].
///
/// Clears `unit_price` to `None` when `pricing_unit` is `quote_on_request`.
pub fn to_create_request(
    form: &ListingAddonForm,
) -> std::result::Result<CreateListingAddonRequest, String> {
    let catalogue_id = {
        let trimmed = form.catalogue_id.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(
                Uuid::parse_str(trimmed)
                    .map_err(|_| "Unknown add-on catalogue entry.".to_string())?,
            )
        }
    };
    let pricing_unit = parse_unit(&form.pricing_unit)?;
    let unit_price = parse_unit_price(pricing_unit, &form.unit_price)?;
    let min_quantity = parse_int_or(
        &form.min_quantity,
        DEFAULT_ADDON_MIN_QUANTITY,
        "Minimum quantity",
    )?;
    let max_quantity = parse_int_or(
        &form.max_quantity,
        DEFAULT_ADDON_MAX_QUANTITY,
        "Maximum quantity",
    )?;
    validate_quantity_bounds(min_quantity, max_quantity).map_err(|e| e.to_string())?;
    let date_mode = parse_date_mode(&form.date_mode)?;
    let sort_order = parse_int_or(&form.sort_order, 0, "Sort order")?;
    let note_prompt = {
        let trimmed = form.note_prompt.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    };
    let request = CreateListingAddonRequest {
        catalogue_id,
        name: form.name.clone(),
        description: form.description.clone(),
        pricing_unit,
        unit_price,
        // Catalogue-backed add-ons always inherit taxability server-side;
        // custom add-ons use the host's checkbox.
        is_taxable: if catalogue_id.is_some() {
            true
        } else {
            form.is_taxable.is_some()
        },
        min_quantity,
        max_quantity,
        date_mode,
        note_prompt,
        sort_order,
    };
    request.validated().map_err(|e| e.to_string())
}

/// Parses and validates [`ListingAddonForm`] into an [`UpdateListingAddonRequest`].
///
/// Leaves `is_taxable` as `None` when `is_catalogue_backed` is `true` so
/// catalogue taxability is never overridden, and clears `unit_price` to `None`
/// when switching to `quote_on_request`.
pub fn to_update_request(
    form: &ListingAddonForm,
    is_catalogue_backed: bool,
) -> std::result::Result<UpdateListingAddonRequest, String> {
    let pricing_unit = parse_unit(&form.pricing_unit)?;
    let unit_price = parse_unit_price(pricing_unit, &form.unit_price)?;
    let min_quantity = parse_int_or(
        &form.min_quantity,
        DEFAULT_ADDON_MIN_QUANTITY,
        "Minimum quantity",
    )?;
    let max_quantity = parse_int_or(
        &form.max_quantity,
        DEFAULT_ADDON_MAX_QUANTITY,
        "Maximum quantity",
    )?;
    validate_quantity_bounds(min_quantity, max_quantity).map_err(|e| e.to_string())?;
    let date_mode = parse_date_mode(&form.date_mode)?;
    let sort_order = parse_int_or(&form.sort_order, 0, "Sort order")?;
    let request = UpdateListingAddonRequest {
        name: Some(form.name.clone()),
        description: Some(form.description.clone()),
        pricing_unit: Some(pricing_unit),
        unit_price,
        is_taxable: (!is_catalogue_backed).then(|| form.is_taxable.is_some()),
        min_quantity: Some(min_quantity),
        max_quantity: Some(max_quantity),
        date_mode: Some(date_mode),
        note_prompt: Some(form.note_prompt.trim().to_string()),
        is_active: None,
        sort_order: Some(sort_order),
    };
    request.validated().map_err(|e| e.to_string())
}

fn describe_error(err: &UserCallError) -> String {
    match err {
        UserCallError::Api(r) => r.message.clone(),
        UserCallError::Unauthorized => {
            "You do not have permission to edit add-ons for this listing.".into()
        }
        UserCallError::NotFound => "That listing add-on was not found.".into(),
        other => {
            tracing::warn!(error = %other, "listing add-on request failed");
            "The add-on could not be saved. Try again shortly.".into()
        }
    }
}

/// Loads a listing's add-ons (including inactive) and the active global catalogue.
pub async fn load_panel_data(
    cx: &Cx,
    listing_id: Uuid,
    token: &str,
) -> Result<(Vec<ListingAddonDto>, Vec<AddonCatalogueDto>, Vec<String>)> {
    let api = get_api_client(cx);
    let mut errors = Vec::new();
    let addons = match api.list_listing_addons(listing_id, Some(token), true).await {
        Ok(list) => list,
        Err(UserCallError::Unauthorized) => return Err(forbidden().into()),
        Err(e) => {
            tracing::error!(%listing_id, error = %e, "could not load listing add-ons");
            errors.push("Listing add-ons could not be loaded. Try again shortly.".to_string());
            Vec::new()
        }
    };
    let catalogue = match api.list_addon_catalogue(token, false).await {
        Ok(list) => list,
        Err(UserCallError::Unauthorized) => return Err(forbidden().into()),
        Err(e) => {
            tracing::warn!(%listing_id, error = %e, "could not load add-on catalogue");
            errors.push("Add-on catalogue could not be loaded.".to_string());
            Vec::new()
        }
    };
    Ok((addons, catalogue, errors))
}

fn format_price(base_currency: &str, addon: &ListingAddonDto) -> String {
    match (addon.pricing_unit, addon.unit_price) {
        (AddonPricingUnit::QuoteOnRequest, _) | (_, None) => "Quote on request".to_string(),
        (_, Some(price)) => money(base_currency, price),
    }
}

/// Interactive panel displaying existing `listing_addon` rows, unconfigured
/// active catalogue items to enable, and a form to create a custom add-on.
#[component]
pub async fn listing_addons_panel(
    cx: &Cx,
    /// Listing identifier.
    listing_id: Uuid,
    /// Listing base currency (e.g. `USD`, `JMD`).
    base_currency: String,
    /// Existing add-ons configured on this listing (active + inactive).
    addons: Vec<ListingAddonDto>,
    /// Active global catalogue items available to enable.
    catalogue: Vec<AddonCatalogueDto>,
    /// Errors to display at the top of the panel.
    errors: Vec<String>,
    /// Optional status notice.
    notice: Option<String>,
) -> Result<impl View> {
    let field = "mt-1 block h-9 w-full rounded-lg border border-border bg-card px-2 text-sm text-foreground";
    let label = "text-xs text-muted-foreground";
    let button = "h-9 rounded-lg border border-border px-3 text-sm font-medium";
    let configured_catalogue: HashSet<Uuid> =
        addons.iter().filter_map(|a| a.catalogue_id).collect();
    let available_catalogue: Vec<AddonCatalogueDto> = catalogue
        .into_iter()
        .filter(|c| c.is_active && !configured_catalogue.contains(&c.id))
        .collect();
    let create_action = format!("/admin/listings/{listing_id}/addons");
    Ok(view! {
        <section
            id="listing-addons-panel"
            aria-labelledby="listing-addons-heading"
            class="space-y-6 rounded-xl border border-border p-6"
        >
            <div class="flex flex-wrap items-baseline justify-between gap-2">
                <div>
                    <h2 id="listing-addons-heading" class="text-lg font-semibold">
                        "Listing Add-on Services"
                    </h2>
                    <p class="text-sm text-muted-foreground">
                        (format!(
                            "Offer optional services priced in {base_currency}. Catalogue add-ons inherit taxability automatically; custom add-ons let you set taxability.",
                        ))
                    </p>
                </div>
                <span class="text-xs text-muted-foreground">
                    (format!("{} configured", addons.len()))
                </span>
            </div>

            if let Some(msg) = notice {
                <p
                    id="listing-addons-notice"
                    role="status"
                    class="rounded-lg border border-border p-3 text-sm"
                >
                    (msg)
                </p>
            }
            for message in errors {
                <p
                    role="alert"
                    class="rounded-lg border border-destructive p-3 text-sm text-destructive"
                >
                    (message)
                </p>
            }

            <div class="space-y-3">
                <h3 class="text-sm font-semibold">"Configured add-ons"</h3>
                if addons.is_empty() {
                    <p class="text-sm text-muted-foreground">
                        "No add-ons configured on this listing yet."
                    </p>
                } else {
                    <div class="space-y-3">
                        for addon in addons {
                            let is_catalogue = addon.catalogue_id.is_some();
                            let is_quote = addon.pricing_unit.is_quote_on_request();
                            let price_label = format_price(&base_currency, &addon);
                            let price_input_value = if is_quote {
                                String::default()
                            } else {
                                addon
                                    .unit_price
                                    .map(|p| p.normalize().to_string())
                                    .unwrap_or_default()
                            };
                            let update_action = format!(
                                "/admin/listings/{listing_id}/addons/{}",
                                addon.id,
                            );
                            let toggle_action = format!(
                                "/admin/listings/{listing_id}/addons/{}/toggle",
                                addon.id,
                            );
                            let next_active = if addon.is_active {
                                "false"
                            } else {
                                "true"
                            };
                            <div
                                id=(format!("listing-addon-{}", addon.id))
                                data-listing-addon-id=(addon.id.to_string())
                                data-catalogue-backed=(is_catalogue.to_string())
                                class="rounded-lg border border-border p-4 space-y-3"
                            >
                                <div
                                    class="flex flex-wrap items-start justify-between gap-3"
                                >
                                    <div class="space-y-1">
                                        <div class="flex flex-wrap items-center gap-2">
                                            <span class="font-medium">(addon.name.clone())</span>
                                            <span class="badge badge-outline">
                                                (addon.pricing_unit.label())
                                            </span>
                                            <span class="text-sm font-medium tabular-nums">
                                                (price_label)
                                            </span>
                                            if is_catalogue {
                                                <span
                                                    data-taxable-inherited="true"
                                                    class="badge badge-info"
                                                >
                                                    (if addon.is_taxable {
                                                        "Taxable (inherited from catalogue)"
                                                    } else {
                                                        "Non-taxable (inherited from catalogue)"
                                                    })
                                                </span>
                                            } else {
                                                <span
                                                    data-taxable-inherited="false"
                                                    class="badge badge-ghost"
                                                >
                                                    (if addon.is_taxable {
                                                        "Custom · Taxable"
                                                    } else {
                                                        "Custom · Non-taxable"
                                                    })
                                                </span>
                                            }
                                            if addon.is_active {
                                                <span class="badge badge-success">"Active"</span>
                                            } else {
                                                <span class="badge badge-ghost">"Inactive"</span>
                                            }
                                        </div>
                                        if !addon.description.is_empty() {
                                            <p class="text-xs text-muted-foreground">
                                                (addon.description.clone())
                                            </p>
                                        }
                                        <p class="text-xs text-muted-foreground">
                                            (format!(
                                                "Qty {}–{} · Date: {} · Order {}{}",
                                                addon.min_quantity,
                                                addon.max_quantity,
                                                addon.date_mode.as_str(),
                                                addon.sort_order,
                                                addon
                                                    .note_prompt
                                                    .as_ref()
                                                    .map(|p| format!(" · Note prompt: {p}"))
                                                    .unwrap_or_default(),
                                            ))
                                        </p>
                                    </div>
                                    <form
                                        method="post"
                                        action=(toggle_action.clone())
                                        hx-post=(toggle_action)
                                        hx-target="#listing-addons-panel"
                                        hx-swap="outerHTML"
                                        hx-disabled-elt="find button"
                                    >
                                        <input
                                            type="hidden"
                                            name="is_active"
                                            value=(next_active)
                                        />
                                        <button type="submit" class=(button)>
                                            (if addon.is_active { "Deactivate" } else { "Activate" })
                                        </button>
                                    </form>
                                </div>
                                <details>
                                    <summary
                                        class="cursor-pointer text-xs font-medium underline"
                                    >
                                        "Edit add-on"
                                    </summary>
                                    <form
                                        method="post"
                                        action=(update_action.clone())
                                        hx-post=(update_action)
                                        hx-target="#listing-addons-panel"
                                        hx-swap="outerHTML"
                                        hx-disabled-elt="find button"
                                        class="mt-3 grid gap-3 rounded-lg border border-border bg-muted/20 p-3 sm:grid-cols-3"
                                    >
                                        <label class=(label)>
                                            "Name"
                                            <input
                                                name="name"
                                                required=(true)
                                                maxlength="120"
                                                value=(addon.name.clone())
                                                class=(field)
                                            />
                                        </label>
                                        <label class=(label)>
                                            "Pricing unit"
                                            <select name="pricing_unit" data-addon-pricing-unit="" class=(field)>
                                                for unit in AddonPricingUnit::ALL {
                                                    <option
                                                        value=(unit.as_str())
                                                        selected=(addon.pricing_unit == unit)
                                                    >
                                                        (unit.label())
                                                    </option>
                                                }
                                            </select>
                                        </label>
                                        <label class=(label)>
                                            (format!("Unit price ({base_currency})"))
                                            <input
                                                name="unit_price"
                                                inputmode="decimal"
                                                data-addon-unit-price=""
                                                value=(price_input_value)
                                                placeholder=(if is_quote {
                                                    "Cleared when quote on request"
                                                } else {
                                                    "0.00"
                                                })
                                                class=(field)
                                            />
                                        </label>
                                        <label class=(format!("{label} sm:col-span-3"))>
                                            "Description"
                                            <input
                                                name="description"
                                                maxlength="1000"
                                                value=(addon.description.clone())
                                                class=(field)
                                            />
                                        </label>
                                        <label class=(label)>
                                            "Min quantity"
                                            <input
                                                type="number"
                                                min="1"
                                                name="min_quantity"
                                                value=(addon.min_quantity.to_string())
                                                class=(field)
                                            />
                                        </label>
                                        <label class=(label)>
                                            "Max quantity"
                                            <input
                                                type="number"
                                                min="1"
                                                name="max_quantity"
                                                value=(addon.max_quantity.to_string())
                                                class=(field)
                                            />
                                        </label>
                                        <label class=(label)>
                                            "Service date"
                                            <select name="date_mode" class=(field)>
                                                for mode in AddonDateMode::ALL {
                                                    <option
                                                        value=(mode.as_str())
                                                        selected=(addon.date_mode == mode)
                                                    >
                                                        (mode.as_str())
                                                    </option>
                                                }
                                            </select>
                                        </label>
                                        <label class=(format!("{label} sm:col-span-2"))>
                                            "Guest note prompt (optional)"
                                            <input
                                                name="note_prompt"
                                                maxlength="200"
                                                value=(addon.note_prompt.clone().unwrap_or_default())
                                                class=(field)
                                            />
                                        </label>
                                        <label class=(label)>
                                            "Sort order"
                                            <input
                                                type="number"
                                                name="sort_order"
                                                value=(addon.sort_order.to_string())
                                                class=(field)
                                            />
                                        </label>
                                        if is_catalogue {
                                            <p class="sm:col-span-3 text-xs text-muted-foreground">
                                                (if addon.is_taxable {
                                                    "Taxable: inherited from catalogue (cannot be overridden)."
                                                } else {
                                                    "Non-taxable: inherited from catalogue (cannot be overridden)."
                                                })
                                            </p>
                                        } else {
                                            <label
                                                class="flex items-center gap-2 text-xs text-foreground sm:col-span-3"
                                            >
                                                <input
                                                    type="checkbox"
                                                    name="is_taxable"
                                                    value="on"
                                                    checked=(addon.is_taxable)
                                                />
                                                "Taxable (GCT)"
                                            </label>
                                        }
                                        <div class="sm:col-span-3">
                                            <button
                                                type="submit"
                                                class="h-9 rounded-lg bg-primary px-4 text-xs font-medium text-primary-foreground"
                                            >
                                                "Save add-on"
                                            </button>
                                        </div>
                                    </form>
                                </details>
                            </div>
                        }
                    </div>
                }
            </div>

            if !available_catalogue.is_empty() {
                <div class="space-y-3 border-t border-border pt-4">
                    <h3 class="text-sm font-semibold">"Enable a catalogue add-on"</h3>
                    <div class="space-y-3">
                        for cat in available_catalogue {
                            let default_quote = cat.default_pricing_unit.is_quote_on_request(

                            );
                            <form
                                id=(format!("enable-catalogue-addon-{}", cat.slug))
                                method="post"
                                action=(create_action.clone())
                                hx-post=(create_action.clone())
                                hx-target="#listing-addons-panel"
                                hx-swap="outerHTML"
                                hx-disabled-elt="find button"
                                class="space-y-3 rounded-lg border border-border p-4"
                            >
                                <input
                                    type="hidden"
                                    name="catalogue_id"
                                    value=(cat.id.to_string())
                                />
                                <div
                                    class="flex flex-wrap items-center justify-between gap-2"
                                >
                                    <div class="flex flex-wrap items-center gap-2">
                                        <span class="font-medium">(cat.name.clone())</span>
                                        <span class="font-mono text-xs text-muted-foreground">
                                            (cat.slug.clone())
                                        </span>
                                    </div>
                                    <span
                                        data-inherited-taxable=(cat.default_is_taxable.to_string())
                                        class="badge badge-info"
                                    >
                                        (if cat.default_is_taxable {
                                            "Taxable (inherited from catalogue)"
                                        } else {
                                            "Non-taxable (inherited from catalogue)"
                                        })
                                    </span>
                                </div>
                                <div class="grid gap-3 sm:grid-cols-3">
                                    <label class=(label)>
                                        "Name"
                                        <input
                                            name="name"
                                            required=(true)
                                            maxlength="120"
                                            value=(cat.name.clone())
                                            class=(field)
                                        />
                                    </label>
                                    <label class=(label)>
                                        "Pricing unit"
                                        <select name="pricing_unit" data-addon-pricing-unit="" class=(field)>
                                            for unit in AddonPricingUnit::ALL {
                                                <option
                                                    value=(unit.as_str())
                                                    selected=(cat.default_pricing_unit == unit)
                                                >
                                                    (unit.label())
                                                </option>
                                            }
                                        </select>
                                    </label>
                                    <label class=(label)>
                                        (format!("Unit price ({base_currency})"))
                                        <input
                                            name="unit_price"
                                            inputmode="decimal"
                                            data-addon-unit-price=""
                                            placeholder=(if default_quote {
                                                "Quote on request (cleared)"
                                            } else {
                                                "0.00"
                                            })
                                            class=(field)
                                        />
                                    </label>
                                    <label class=(format!("{label} sm:col-span-3"))>
                                        "Description"
                                        <input
                                            name="description"
                                            maxlength="1000"
                                            value=(cat.description.clone())
                                            class=(field)
                                        />
                                    </label>
                                    <label class=(label)>
                                        "Min quantity"
                                        <input
                                            type="number"
                                            min="1"
                                            name="min_quantity"
                                            value=(DEFAULT_ADDON_MIN_QUANTITY.to_string())
                                            class=(field)
                                        />
                                    </label>
                                    <label class=(label)>
                                        "Max quantity"
                                        <input
                                            type="number"
                                            min="1"
                                            name="max_quantity"
                                            value=(DEFAULT_ADDON_MAX_QUANTITY.to_string())
                                            class=(field)
                                        />
                                    </label>
                                    <label class=(label)>
                                        "Service date"
                                        <select name="date_mode" class=(field)>
                                            for mode in AddonDateMode::ALL {
                                                <option value=(mode.as_str())>(mode.as_str())</option>
                                            }
                                        </select>
                                    </label>
                                    <label class=(format!("{label} sm:col-span-2"))>
                                        "Guest note prompt (optional)"
                                        <input
                                            name="note_prompt"
                                            maxlength="200"
                                            placeholder="e.g. Flight number & arrival time"
                                            class=(field)
                                        />
                                    </label>
                                    <label class=(label)>
                                        "Sort order"
                                        <input
                                            type="number"
                                            name="sort_order"
                                            value=(cat.sort_order.to_string())
                                            class=(field)
                                        />
                                    </label>
                                </div>
                                <button
                                    type="submit"
                                    class="h-9 rounded-lg bg-primary px-4 text-xs font-medium text-primary-foreground"
                                >
                                    "Enable on listing"
                                </button>
                            </form>
                        }
                    </div>
                </div>
            }

            <div class="space-y-3 border-t border-border pt-4">
                <h3 class="text-sm font-semibold">"Create custom add-on"</h3>
                <form
                    id="create-custom-addon-form"
                    method="post"
                    action=(create_action.clone())
                    hx-post=(create_action.clone())
                    hx-target="#listing-addons-panel"
                    hx-swap="outerHTML"
                    hx-disabled-elt="find button"
                    class="grid gap-3 rounded-lg border border-border p-4 sm:grid-cols-3"
                >
                    <label class=(label)>
                        "Name"
                        <input
                            id="custom-addon-name"
                            name="name"
                            required=(true)
                            maxlength="120"
                            placeholder="Sunset Catamaran Sail"
                            class=(field)
                        />
                    </label>
                    <label class=(label)>
                        "Pricing unit"
                        <select
                            id="custom-addon-pricing-unit"
                            name="pricing_unit"
                            data-addon-pricing-unit=""
                            class=(field)
                        >
                            for unit in AddonPricingUnit::ALL {
                                <option value=(unit.as_str())>(unit.label())</option>
                            }
                        </select>
                    </label>
                    <label class=(label)>
                        (format!("Unit price ({base_currency})"))
                        <input
                            id="custom-addon-unit-price"
                            name="unit_price"
                            inputmode="decimal"
                            data-addon-unit-price=""
                            placeholder="Leave blank if quote on request"
                            class=(field)
                        />
                    </label>
                    <label class=(format!("{label} sm:col-span-3"))>
                        "Description"
                        <input
                            id="custom-addon-description"
                            name="description"
                            maxlength="1000"
                            class=(field)
                        />
                    </label>
                    <label class=(label)>
                        "Min quantity"
                        <input
                            type="number"
                            min="1"
                            name="min_quantity"
                            value=(DEFAULT_ADDON_MIN_QUANTITY.to_string())
                            class=(field)
                        />
                    </label>
                    <label class=(label)>
                        "Max quantity"
                        <input
                            type="number"
                            min="1"
                            name="max_quantity"
                            value=(DEFAULT_ADDON_MAX_QUANTITY.to_string())
                            class=(field)
                        />
                    </label>
                    <label class=(label)>
                        "Service date"
                        <select name="date_mode" class=(field)>
                            for mode in AddonDateMode::ALL {
                                <option value=(mode.as_str())>(mode.as_str())</option>
                            }
                        </select>
                    </label>
                    <label class=(format!("{label} sm:col-span-2"))>
                        "Guest note prompt (optional)"
                        <input name="note_prompt" maxlength="200" class=(field) />
                    </label>
                    <label class=(label)>
                        "Sort order"
                        <input
                            type="number"
                            name="sort_order"
                            value="0"
                            class=(field)
                        />
                    </label>
                    <label
                        class="flex items-center gap-2 text-xs text-foreground sm:col-span-3"
                    >
                        <input
                            id="custom-addon-is-taxable"
                            type="checkbox"
                            name="is_taxable"
                            value="on"
                            checked=(true)
                        />
                        "Taxable (GCT)"
                    </label>
                    <div class="sm:col-span-3">
                        <button
                            id="create-custom-addon-submit"
                            type="submit"
                            class="h-10 rounded-lg bg-primary px-4 text-sm font-medium text-primary-foreground"
                        >
                            "Create custom add-on"
                        </button>
                    </div>
                </form>
            </div>
        </section>
    })
}

async fn load_managed(cx: &Cx) -> Result<(ListingResponse, String)> {
    let user = host_or_admin(cx).await?;
    let raw = id(cx);
    Uuid::parse_str(raw).map_err(|_| not_found())?;
    let listing = managed_listing(cx, &user, raw).await?;
    let token = service_token(cx, &user)?;
    Ok((listing, token))
}

/// Dedicated add-on management view for a listing (`/admin/listings/{id}/addons`).
#[page("/admin/listings/{id}/addons")]
pub async fn listing_addons_page(cx: &Cx) -> Result<impl View> {
    let (listing, token) = load_managed(cx).await?;
    let (addons, catalogue, errors) = load_panel_data(cx, listing.id, &token).await?;
    Ok(view! {
        <div class="space-y-6">
            <div>
                <a
                    href=(format!("/admin/listings/{}/edit", listing.id))
                    class="text-sm"
                >
                    "← Edit listing"
                </a>
                <h1 class="text-2xl font-semibold">
                    (format!("Add-ons · {}", listing.name))
                </h1>
            </div>
            listing_addons_panel(
                listing_id: listing.id,
                base_currency: listing.base_currency,
                addons: addons,
                catalogue: catalogue,
                errors: errors,
                notice: None
            )
        </div>
    })
}

/// Attaches a catalogue-backed or custom add-on to a listing.
#[page(POST "/admin/listings/{id}/addons")]
pub async fn create_listing_addon_submit(
    cx: &Cx,
    /// Submitted add-on form.
    Form(form): Form<ListingAddonForm>,
) -> Result<impl View> {
    let (listing, token) = load_managed(cx).await?;
    let (mut notice, mut errors) = (None, Vec::new());
    match to_create_request(&form) {
        Err(msg) => errors.push(msg),
        Ok(req) => match get_api_client(cx)
            .create_listing_addon(&token, listing.id, &req)
            .await
        {
            Ok(created) => {
                tracing::info!(
                    listing_id = %listing.id,
                    addon_id = %created.id,
                    "listing add-on created"
                );
                notice = Some("Add-on added to listing.".to_string());
            }
            Err(UserCallError::Unauthorized) => return Err(forbidden().into()),
            Err(e) => errors.push(describe_error(&e)),
        },
    }
    if !topcoat::htmx::hx_request(cx) {
        return Err(see_other(format!(
            "/admin/listings/{}/edit#listing-addons-panel",
            listing.id
        ))
        .into());
    }
    let (addons, catalogue, mut load_errors) = load_panel_data(cx, listing.id, &token).await?;
    errors.append(&mut load_errors);
    Ok(view! {
        listing_addons_panel(
            listing_id: listing.id,
            base_currency: listing.base_currency,
            addons: addons,
            catalogue: catalogue,
            errors: errors,
            notice: notice
        )
    })
}

/// Updates an existing listing add-on.
#[page(POST "/admin/listings/{id}/addons/{addon_id}")]
pub async fn update_listing_addon_submit(
    cx: &Cx,
    /// Submitted edit form.
    Form(form): Form<ListingAddonForm>,
) -> Result<impl View> {
    let (listing, token) = load_managed(cx).await?;
    let target_addon_id = Uuid::parse_str(addon_id(cx)).map_err(|_| not_found())?;
    let (existing_list, _, mut errors) = load_panel_data(cx, listing.id, &token).await?;
    let existing = existing_list
        .iter()
        .find(|a| a.id == target_addon_id)
        .ok_or_else(not_found)?;
    let is_catalogue_backed = existing.catalogue_id.is_some();
    let mut notice = None;
    match to_update_request(&form, is_catalogue_backed) {
        Err(msg) => errors.push(msg),
        Ok(req) => match get_api_client(cx)
            .update_listing_addon(&token, listing.id, target_addon_id, &req)
            .await
        {
            Ok(_) => {
                tracing::info!(
                    listing_id = %listing.id,
                    addon_id = %target_addon_id,
                    "listing add-on updated"
                );
                notice = Some("Listing add-on updated.".to_string());
            }
            Err(UserCallError::Unauthorized) => return Err(forbidden().into()),
            Err(e) => errors.push(describe_error(&e)),
        },
    }
    if !topcoat::htmx::hx_request(cx) {
        return Err(see_other(format!(
            "/admin/listings/{}/edit#listing-addons-panel",
            listing.id
        ))
        .into());
    }
    let (addons, catalogue, mut load_errors) = load_panel_data(cx, listing.id, &token).await?;
    errors.append(&mut load_errors);
    Ok(view! {
        listing_addons_panel(
            listing_id: listing.id,
            base_currency: listing.base_currency,
            addons: addons,
            catalogue: catalogue,
            errors: errors,
            notice: notice
        )
    })
}

/// Toggles active/inactive status on a listing add-on.
#[page(POST "/admin/listings/{id}/addons/{addon_id}/toggle")]
pub async fn toggle_listing_addon_submit(
    cx: &Cx,
    /// Submitted toggle payload.
    Form(form): Form<ToggleListingAddonForm>,
) -> Result<impl View> {
    let (listing, token) = load_managed(cx).await?;
    let target_addon_id = Uuid::parse_str(addon_id(cx)).map_err(|_| not_found())?;
    let is_active = match form.is_active.trim() {
        "true" => true,
        "false" => false,
        _ => return Err(web_client::app_error("invalid active flag").into()),
    };
    let req = UpdateListingAddonRequest {
        is_active: Some(is_active),
        ..Default::default()
    };
    let (mut notice, mut errors) = (None, Vec::new());
    match get_api_client(cx)
        .update_listing_addon(&token, listing.id, target_addon_id, &req)
        .await
    {
        Ok(_) => {
            tracing::info!(
                listing_id = %listing.id,
                addon_id = %target_addon_id,
                is_active,
                "listing add-on status toggled"
            );
            notice = Some("Listing add-on status updated.".to_string());
        }
        Err(UserCallError::Unauthorized) => return Err(forbidden().into()),
        Err(e) => errors.push(describe_error(&e)),
    }
    if !topcoat::htmx::hx_request(cx) {
        return Err(see_other(format!(
            "/admin/listings/{}/edit#listing-addons-panel",
            listing.id
        ))
        .into());
    }
    let (addons, catalogue, mut load_errors) = load_panel_data(cx, listing.id, &token).await?;
    errors.append(&mut load_errors);
    Ok(view! {
        listing_addons_panel(
            listing_id: listing.id,
            base_currency: listing.base_currency,
            addons: addons,
            catalogue: catalogue,
            errors: errors,
            notice: notice
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use topcoat::view::ViewExt;

    async fn html(v: impl View, cx: &Cx) -> String {
        match v.first().await {
            Ok(handle) => handle.render(cx),
            Err(e) => panic!("render failed: {e}"),
        }
    }

    #[test]
    fn quote_on_request_clears_unit_price_on_create_and_update() {
        let create = to_create_request(&ListingAddonForm {
            name: "Private Chef".into(),
            pricing_unit: "quote_on_request".into(),
            unit_price: "250.00".into(),
            min_quantity: "1".into(),
            max_quantity: "2".into(),
            date_mode: "optional".into(),
            ..ListingAddonForm::default()
        });
        assert!(create.is_ok(), "{create:?}");
        if let Ok(req) = create {
            assert_eq!(req.unit_price, None);
            assert_eq!(req.pricing_unit, AddonPricingUnit::QuoteOnRequest);
        }

        let update = to_update_request(
            &ListingAddonForm {
                name: "Airport Transfer".into(),
                pricing_unit: "quote_on_request".into(),
                unit_price: "100.00".into(),
                min_quantity: "1".into(),
                max_quantity: "4".into(),
                date_mode: "required".into(),
                ..ListingAddonForm::default()
            },
            true,
        );
        assert!(update.is_ok(), "{update:?}");
        if let Ok(req) = update {
            assert_eq!(req.unit_price, None);
            assert_eq!(req.is_taxable, None);
        }
    }

    #[test]
    fn fixed_price_requires_valid_non_negative_decimal() {
        let missing = to_create_request(&ListingAddonForm {
            name: "Airport Transfer".into(),
            pricing_unit: "per_trip".into(),
            unit_price: String::default(),
            ..ListingAddonForm::blank_custom()
        });
        assert!(missing.is_err());

        let negative = to_create_request(&ListingAddonForm {
            name: "Airport Transfer".into(),
            pricing_unit: "per_trip".into(),
            unit_price: "-10.00".into(),
            ..ListingAddonForm::blank_custom()
        });
        assert!(negative.is_err());
    }

    #[tokio::test]
    async fn panel_shows_inherited_taxable_badge_and_escapes_html() {
        let cx = &Cx::default();
        let now = Utc::now();
        let listing_id = Uuid::from_u128(10);
        let cat_id = Uuid::from_u128(20);
        let available_cat_id = Uuid::from_u128(21);

        let existing = ListingAddonDto {
            id: Uuid::from_u128(30),
            listing_id,
            catalogue_id: Some(cat_id),
            name: "Transfer <script>alert(1)</script>".into(),
            description: "Pickup <img src=x onerror=alert(1)>".into(),
            pricing_unit: AddonPricingUnit::PerTrip,
            unit_price: Some(Decimal::new(7500, 2)),
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 4,
            date_mode: AddonDateMode::Required,
            note_prompt: Some("Flight <b>number</b>".into()),
            is_active: true,
            sort_order: 1,
            created_at: now,
            updated_at: now,
        };
        let catalogue = vec![
            AddonCatalogueDto {
                id: cat_id,
                slug: "airport_transfer".into(),
                name: "Airport Transfer".into(),
                description: String::default(),
                default_pricing_unit: AddonPricingUnit::PerTrip,
                default_is_taxable: true,
                is_active: true,
                sort_order: 1,
                created_at: now,
                updated_at: now,
            },
            AddonCatalogueDto {
                id: available_cat_id,
                slug: "private_chef".into(),
                name: "Private Chef".into(),
                description: "Custom menu".into(),
                default_pricing_unit: AddonPricingUnit::QuoteOnRequest,
                default_is_taxable: false,
                is_active: true,
                sort_order: 2,
                created_at: now,
                updated_at: now,
            },
        ];

        let out = html(
            view! {
                listing_addons_panel(
                    listing_id: listing_id,
                    base_currency: "USD".into(),
                    addons: vec![existing],
                    catalogue: catalogue,
                    errors: Vec::new(),
                    notice: None
                )
            },
            cx,
        )
        .await;

        assert!(out.contains("Taxable (inherited from catalogue)"), "{out}");
        assert!(
            out.contains("Non-taxable (inherited from catalogue)"),
            "{out}"
        );
        assert!(out.contains("enable-catalogue-addon-private_chef"), "{out}");
        assert!(out.contains("create-custom-addon-form"), "{out}");
        assert!(
            out.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
            "{out}"
        );
        assert!(out.contains("&lt;img src=x onerror=alert(1)&gt;"), "{out}");
        assert!(out.contains("&lt;b&gt;number&lt;/b&gt;"), "{out}");
        assert!(
            !out.contains(">Transfer <script>alert(1)</script><"),
            "{out}"
        );
        assert!(
            !out.contains(">Pickup <img src=x onerror=alert(1)><"),
            "{out}"
        );
        assert!(out.contains("data-addon-pricing-unit"), "{out}");
        assert!(out.contains("data-addon-unit-price"), "{out}");

        // Quote-on-request catalogue forms must not bake `disabled` into SSR HTML;
        // progressive enhancement in `ui.js` toggles `disabled` dynamically on load and change.
        if let Some((_, tail)) = out.split_once("enable-catalogue-addon-private_chef")
            && let Some((form_html, _)) = tail.split_once("</form>")
        {
            assert!(form_html.contains("data-addon-pricing-unit"), "{form_html}");
            assert!(form_html.contains("data-addon-unit-price"), "{form_html}");
            assert!(!form_html.contains(" disabled"), "{form_html}");
        } else {
            panic!("missing enable-catalogue-addon-private_chef form in {out}");
        }
    }
}
