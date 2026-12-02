//! Admin-managed global add-on service catalogue (`/admin/addon-catalogue`).
//!
//! Administrators view all catalogue entries (active and inactive), create
//! new catalogue types, edit details, and soft-deactivate or reactivate items.
//! Hosts and staff receive `403 Forbidden`.

use std::str::FromStr;

use common::addon::{
    AddonCatalogueDto, AddonPricingUnit, CreateAddonCatalogueRequest, UpdateAddonCatalogueRequest,
};
use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{forbidden, not_found, see_other},
        page, parse_query_params, path_param,
    },
    view::{View, component, view},
};
use uuid::Uuid;
use web_client::{client::UserCallError, get_api_client};

use crate::support::{admin_only, service_token};

path_param!(id);

/// Route path for the admin add-on catalogue page.
const PAGE: &str = "/admin/addon-catalogue";

#[derive(Deserialize, Default)]
struct NoticeQuery {
    #[serde(default)]
    notice: Option<String>,
}

fn notice_text(code: &str) -> Option<&'static str> {
    match code {
        "created" => Some("Add-on catalogue type created."),
        "updated" => Some("Add-on catalogue type updated."),
        "toggled" => Some("Add-on catalogue status updated."),
        _ => None,
    }
}

/// Form payload for creating a global add-on catalogue entry.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct CreateCatalogueForm {
    /// Machine-readable slug (`[a-z0-9_-]`).
    #[serde(default)]
    pub slug: String,
    /// Display name.
    #[serde(default)]
    pub name: String,
    /// Explanatory description.
    #[serde(default)]
    pub description: String,
    /// Default pricing unit (`per_stay`, `per_night`, etc.).
    #[serde(default)]
    pub default_pricing_unit: String,
    /// Checkbox value (`Some("on")` when checked).
    #[serde(default)]
    pub default_is_taxable: Option<String>,
    /// Display sort order as text.
    #[serde(default)]
    pub sort_order: String,
}

impl CreateCatalogueForm {
    /// Returns a blank create form with sensible defaults (`per_stay`, taxable, sort order `0`).
    pub fn blank() -> Self {
        Self {
            default_pricing_unit: AddonPricingUnit::PerStay.as_str().to_string(),
            default_is_taxable: Some("on".to_string()),
            sort_order: "0".to_string(),
            ..Self::default()
        }
    }
}

/// Form payload for updating an existing global add-on catalogue entry.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct UpdateCatalogueForm {
    /// Updated display name.
    #[serde(default)]
    pub name: String,
    /// Updated description.
    #[serde(default)]
    pub description: String,
    /// Updated default pricing unit.
    #[serde(default)]
    pub default_pricing_unit: String,
    /// Updated authoritative taxability checkbox (`Some("on")` when checked).
    #[serde(default)]
    pub default_is_taxable: Option<String>,
    /// Updated sort order as text.
    #[serde(default)]
    pub sort_order: String,
}

/// Form payload for toggling an add-on catalogue entry's active flag.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct ToggleCatalogueForm {
    /// Target active state (`"true"` or `"false"`).
    #[serde(default)]
    pub is_active: String,
}

fn parse_sort_order(raw: &str) -> std::result::Result<i32, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    i32::from_str(trimmed).map_err(|_| "Sort order must be a whole number.".to_string())
}

fn parse_pricing_unit(raw: &str) -> std::result::Result<AddonPricingUnit, String> {
    AddonPricingUnit::from_str(raw).map_err(|_| "Choose a valid default pricing unit.".to_string())
}

/// Validates and converts [`CreateCatalogueForm`] into a [`CreateAddonCatalogueRequest`].
pub fn to_create_request(
    form: &CreateCatalogueForm,
) -> std::result::Result<CreateAddonCatalogueRequest, String> {
    let default_pricing_unit = parse_pricing_unit(&form.default_pricing_unit)?;
    let sort_order = parse_sort_order(&form.sort_order)?;
    let request = CreateAddonCatalogueRequest {
        slug: form.slug.clone(),
        name: form.name.clone(),
        description: form.description.clone(),
        default_pricing_unit,
        default_is_taxable: form.default_is_taxable.is_some(),
        sort_order,
    };
    request.validated().map_err(|e| e.to_string())
}

/// Validates and converts [`UpdateCatalogueForm`] into an [`UpdateAddonCatalogueRequest`].
pub fn to_update_request(
    form: &UpdateCatalogueForm,
) -> std::result::Result<UpdateAddonCatalogueRequest, String> {
    let default_pricing_unit = parse_pricing_unit(&form.default_pricing_unit)?;
    let sort_order = parse_sort_order(&form.sort_order)?;
    let request = UpdateAddonCatalogueRequest {
        name: Some(form.name.clone()),
        description: Some(form.description.clone()),
        default_pricing_unit: Some(default_pricing_unit),
        default_is_taxable: Some(form.default_is_taxable.is_some()),
        is_active: None,
        sort_order: Some(sort_order),
    };
    request.validated().map_err(|e| e.to_string())
}

fn describe_error(err: &UserCallError) -> String {
    match err {
        UserCallError::Api(r) => r.message.clone(),
        UserCallError::Unauthorized => {
            "Only administrators can manage the add-on catalogue.".into()
        }
        UserCallError::NotFound => "Add-on catalogue entry was not found.".into(),
        other => {
            tracing::warn!(error = %other, "add-on catalogue request failed");
            "The add-on catalogue could not be updated. Try again shortly.".into()
        }
    }
}

async fn load_catalogue(cx: &Cx, token: &str) -> Result<(Vec<AddonCatalogueDto>, Vec<String>)> {
    match get_api_client(cx).list_addon_catalogue(token, true).await {
        Ok(items) => Ok((items, Vec::new())),
        Err(UserCallError::Unauthorized) => Err(forbidden().into()),
        Err(e) => {
            tracing::error!(error = %e, "could not load add-on catalogue");
            Ok((
                Vec::new(),
                vec!["Add-on catalogue could not be loaded. Try again shortly.".to_string()],
            ))
        }
    }
}

/// Table of all add-on catalogue entries (active + inactive), with inline edit
/// and activate/deactivate actions.
#[component]
pub async fn catalogue_card(
    cx: &Cx,
    /// All catalogue entries.
    entries: Vec<AddonCatalogueDto>,
    /// Errors to display above the table.
    errors: Vec<String>,
    /// Optional status notice message.
    notice: Option<String>,
) -> Result<impl View> {
    let field = "mt-1 block h-9 w-full rounded-lg border border-border bg-card px-2 text-sm text-foreground";
    let button = "h-9 rounded-lg border border-border px-3 text-sm font-medium";
    Ok(view! {
        <section
            id="addon-catalogue-card"
            class="space-y-4 rounded-xl border border-border p-6"
        >
            <div class="flex flex-wrap items-baseline justify-between gap-2">
                <div>
                    <h2 class="text-lg font-semibold">"Catalogue entries"</h2>
                    <p class="text-sm text-muted-foreground">
                        "Entries are soft-deactivated rather than deleted so existing listing add-ons and historical bookings stay intact."
                    </p>
                </div>
                <span class="text-xs text-muted-foreground">
                    (format!("{} entry(ies)", entries.len()))
                </span>
            </div>
            if let Some(msg) = notice {
                <p
                    id="addon-catalogue-notice"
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
            <div class="overflow-x-auto">
                <table id="addon-catalogue-table" class="w-full text-sm">
                    <thead class="text-left text-xs text-muted-foreground uppercase">
                        <tr>
                            <th scope="col" class="py-2 pr-3">"Slug"</th>
                            <th scope="col" class="py-2 pr-3">"Name & description"</th>
                            <th scope="col" class="py-2 pr-3">"Default unit"</th>
                            <th scope="col" class="py-2 pr-3">"Taxability"</th>
                            <th scope="col" class="py-2 pr-3 text-right">"Order"</th>
                            <th scope="col" class="py-2 pr-3">"Status"</th>
                            <th scope="col" class="py-2 text-right">"Actions"</th>
                        </tr>
                    </thead>
                    <tbody class="divide-y divide-border">
                        if entries.is_empty() {
                            <tr>
                                <td
                                    colspan="7"
                                    class="py-6 text-center text-muted-foreground"
                                >
                                    "No add-on catalogue entries yet."
                                </td>
                            </tr>
                        }
                        for entry in entries {
                            let update_action = format!("{PAGE}/{}", entry.id);
                            let toggle_action = format!("{PAGE}/{}/toggle", entry.id);
                            let next_active = if entry.is_active {
                                "false"
                            } else {
                                "true"
                            };
                            <tr
                                id=(format!("catalogue-row-{}", entry.id))
                                data-catalogue-slug=(entry.slug.clone())
                                data-catalogue-active=(entry.is_active.to_string())
                            >
                                <td class="py-3 pr-3 align-top font-mono text-xs">
                                    (entry.slug.clone())
                                </td>
                                <td class="py-3 pr-3 align-top">
                                    <div class="font-medium">(entry.name.clone())</div>
                                    if !entry.description.is_empty() {
                                        <p class="mt-0.5 text-xs text-muted-foreground">
                                            (entry.description.clone())
                                        </p>
                                    }
                                    <details class="mt-2">
                                        <summary
                                            class="cursor-pointer text-xs font-medium underline"
                                        >
                                            "Edit"
                                        </summary>
                                        <form
                                            method="post"
                                            action=(update_action.clone())
                                            hx-post=(update_action)
                                            hx-target="#addon-catalogue-card"
                                            hx-swap="outerHTML"
                                            hx-disabled-elt="find button"
                                            class="mt-2 grid gap-2 rounded-lg border border-border bg-muted/20 p-3 sm:grid-cols-2"
                                        >
                                            <label class="text-xs text-muted-foreground">
                                                "Name"
                                                <input
                                                    name="name"
                                                    required=(true)
                                                    maxlength="120"
                                                    value=(entry.name.clone())
                                                    class=(field)
                                                />
                                            </label>
                                            <label class="text-xs text-muted-foreground">
                                                "Default pricing unit"
                                                <select name="default_pricing_unit" class=(field)>
                                                    for unit in AddonPricingUnit::ALL {
                                                        <option
                                                            value=(unit.as_str())
                                                            selected=(entry.default_pricing_unit == unit)
                                                        >
                                                            (unit.label())
                                                        </option>
                                                    }
                                                </select>
                                            </label>
                                            <label class="text-xs text-muted-foreground sm:col-span-2">
                                                "Description"
                                                <input
                                                    name="description"
                                                    maxlength="1000"
                                                    value=(entry.description.clone())
                                                    class=(field)
                                                />
                                            </label>
                                            <label class="text-xs text-muted-foreground">
                                                "Sort order"
                                                <input
                                                    type="number"
                                                    name="sort_order"
                                                    value=(entry.sort_order.to_string())
                                                    class=(field)
                                                />
                                            </label>
                                            <label
                                                class="flex items-center gap-2 self-end pb-2 text-xs text-foreground"
                                            >
                                                <input
                                                    type="checkbox"
                                                    name="default_is_taxable"
                                                    value="on"
                                                    checked=(entry.default_is_taxable)
                                                />
                                                "Taxable (GCT)"
                                            </label>
                                            <div class="sm:col-span-2">
                                                <button
                                                    type="submit"
                                                    class="h-9 rounded-lg bg-primary px-4 text-xs font-medium text-primary-foreground"
                                                >
                                                    "Save changes"
                                                </button>
                                            </div>
                                        </form>
                                    </details>
                                </td>
                                <td class="py-3 pr-3 align-top whitespace-nowrap">
                                    (entry.default_pricing_unit.label())
                                </td>
                                <td class="py-3 pr-3 align-top whitespace-nowrap">
                                    if entry.default_is_taxable {
                                        <span class="badge badge-outline">"Taxable"</span>
                                    } else {
                                        <span class="badge badge-ghost">"Non-taxable"</span>
                                    }
                                </td>
                                <td class="py-3 pr-3 align-top text-right tabular-nums">
                                    (entry.sort_order.to_string())
                                </td>
                                <td class="py-3 pr-3 align-top whitespace-nowrap">
                                    if entry.is_active {
                                        <span class="badge badge-success">"Active"</span>
                                    } else {
                                        <span class="badge badge-ghost">"Inactive"</span>
                                    }
                                </td>
                                <td class="py-3 align-top text-right">
                                    <form
                                        method="post"
                                        action=(toggle_action.clone())
                                        hx-post=(toggle_action)
                                        hx-target="#addon-catalogue-card"
                                        hx-swap="outerHTML"
                                        hx-disabled-elt="find button"
                                    >
                                        <input
                                            type="hidden"
                                            name="is_active"
                                            value=(next_active)
                                        />
                                        <button type="submit" class=(button)>
                                            (if entry.is_active { "Deactivate" } else { "Activate" })
                                        </button>
                                    </form>
                                </td>
                            </tr>
                        }
                    </tbody>
                </table>
            </div>
        </section>
    })
}

/// Form to create a new global add-on catalogue entry.
#[component]
pub async fn create_catalogue_form(
    cx: &Cx,
    /// Current form input values.
    form: CreateCatalogueForm,
    /// Validation or API error, if any.
    error: Option<String>,
) -> Result<impl View> {
    let label = "text-xs text-muted-foreground";
    let field = "mt-1 block h-9 w-full rounded-lg border border-border bg-card px-2 text-sm text-foreground";
    Ok(view! {
        <form
            id="create-catalogue-form"
            method="post"
            action=(PAGE)
            class="space-y-4 rounded-xl border border-border p-6"
        >
            <div>
                <h2 class="text-lg font-semibold">"Add catalogue type"</h2>
                <p class="text-sm text-muted-foreground">
                    "Hosts can enable active catalogue types on their listings. Catalogue taxability is authoritative and cannot be overridden by hosts."
                </p>
            </div>
            if let Some(message) = error {
                <p
                    id="create-catalogue-error"
                    role="alert"
                    class="rounded-lg border border-destructive p-3 text-sm text-destructive"
                >
                    (message)
                </p>
            }
            <div class="grid gap-3 sm:grid-cols-3">
                <label class=(label)>
                    "Slug"
                    <input
                        id="catalogue-slug"
                        name="slug"
                        required=(true)
                        maxlength="80"
                        pattern="[a-z0-9_-]+"
                        placeholder="airport_transfer"
                        value=(form.slug.clone())
                        class=(format!("{field} font-mono"))
                    />
                </label>
                <label class=(label)>
                    "Name"
                    <input
                        id="catalogue-name"
                        name="name"
                        required=(true)
                        maxlength="120"
                        placeholder="Airport Transfer"
                        value=(form.name.clone())
                        class=(field)
                    />
                </label>
                <label class=(label)>
                    "Default pricing unit"
                    <select
                        id="catalogue-default-unit"
                        name="default_pricing_unit"
                        class=(field)
                    >
                        for unit in AddonPricingUnit::ALL {
                            <option
                                value=(unit.as_str())
                                selected=(form.default_pricing_unit == unit.as_str())
                            >
                                (unit.label())
                            </option>
                        }
                    </select>
                </label>
                <label class=(format!("{label} sm:col-span-2"))>
                    "Description"
                    <input
                        id="catalogue-description"
                        name="description"
                        maxlength="1000"
                        placeholder="Private round-trip airport pickup"
                        value=(form.description.clone())
                        class=(field)
                    />
                </label>
                <label class=(label)>
                    "Sort order"
                    <input
                        id="catalogue-sort-order"
                        type="number"
                        name="sort_order"
                        value=(form.sort_order.clone())
                        class=(field)
                    />
                </label>
            </div>
            <label class="flex items-center gap-2 text-sm">
                <input
                    id="catalogue-default-taxable"
                    type="checkbox"
                    name="default_is_taxable"
                    value="on"
                    checked=(form.default_is_taxable.is_some())
                />
                "Subject to statutory tax (GCT) by default"
            </label>
            <button
                id="create-catalogue-submit"
                type="submit"
                class="h-10 rounded-lg bg-primary px-4 text-sm font-medium text-primary-foreground"
            >
                "Create add-on type"
            </button>
        </form>
    })
}

/// Full page view combining the catalogue table and create form.
#[component]
pub async fn addon_catalogue_view(
    cx: &Cx,
    /// Catalogue entries to show.
    entries: Vec<AddonCatalogueDto>,
    /// Errors loading or mutating the list.
    errors: Vec<String>,
    /// Optional status notice.
    notice: Option<String>,
    /// Form state for creating a new entry.
    form: CreateCatalogueForm,
    /// Create form error, if any.
    form_error: Option<String>,
) -> Result<impl View> {
    Ok(view! {
        <div class="space-y-6">
            <div>
                <p
                    class="text-xs font-medium tracking-wide text-muted-foreground uppercase"
                >
                    "Platform Administration"
                </p>
                <h1 class="text-2xl font-semibold">"Add-on Catalogue"</h1>
                <p class="text-sm text-muted-foreground">
                    "Manage global add-on service types and statutory taxability defaults."
                </p>
            </div>
            catalogue_card(entries: entries, errors: errors, notice: notice)
            create_catalogue_form(form: form, error: form_error)
        </div>
    })
}

/// Admin add-on catalogue page (`/admin/addon-catalogue`). Admin role required.
#[page("/admin/addon-catalogue")]
pub async fn addon_catalogue_page(cx: &Cx) -> Result<impl View> {
    let admin = admin_only(cx).await?;
    let token = service_token(cx, &admin)?;
    let q = parse_query_params::<NoticeQuery>(cx).unwrap_or_default();
    let notice = q
        .notice
        .as_deref()
        .and_then(notice_text)
        .map(str::to_string);
    let (entries, errors) = load_catalogue(cx, &token).await?;
    Ok(view! {
        addon_catalogue_view(
            entries: entries,
            errors: errors,
            notice: notice,
            form: CreateCatalogueForm::blank(),
            form_error: None
        )
    })
}

/// Creates a new catalogue entry (admins only).
#[page(POST "/admin/addon-catalogue")]
pub async fn create_addon_catalogue_submit(
    cx: &Cx,
    /// Submitted form values.
    Form(form): Form<CreateCatalogueForm>,
) -> Result<impl View> {
    let admin = admin_only(cx).await?;
    let token = service_token(cx, &admin)?;
    let form_error = match to_create_request(&form) {
        Err(msg) => Some(msg),
        Ok(req) => match get_api_client(cx)
            .create_addon_catalogue(&token, &req)
            .await
        {
            Ok(created) => {
                tracing::info!(
                    catalogue_id = %created.id,
                    slug = %created.slug,
                    admin_id = %admin.user_id,
                    "add-on catalogue entry created"
                );
                return Err(see_other(format!("{PAGE}?notice=created")).into());
            }
            Err(UserCallError::Unauthorized) => return Err(forbidden().into()),
            Err(e) => Some(describe_error(&e)),
        },
    };
    let (entries, errors) = load_catalogue(cx, &token).await?;
    Ok(view! {
        addon_catalogue_view(
            entries: entries,
            errors: errors,
            notice: None,
            form: form,
            form_error: form_error
        )
    })
}

/// Edits an existing catalogue entry (admins only).
#[page(POST "/admin/addon-catalogue/{id}")]
pub async fn update_addon_catalogue_submit(
    cx: &Cx,
    /// Submitted edit form values.
    Form(form): Form<UpdateCatalogueForm>,
) -> Result<impl View> {
    let admin = admin_only(cx).await?;
    let entry_id = Uuid::parse_str(id(cx)).map_err(|_| not_found())?;
    let token = service_token(cx, &admin)?;
    let (mut notice, mut errors) = (None, Vec::new());
    match to_update_request(&form) {
        Err(msg) => errors.push(msg),
        Ok(req) => match get_api_client(cx)
            .update_addon_catalogue(&token, entry_id, &req)
            .await
        {
            Ok(_) => {
                tracing::info!(
                    catalogue_id = %entry_id,
                    admin_id = %admin.user_id,
                    "add-on catalogue entry updated"
                );
                notice = Some("Add-on catalogue type updated.".to_string());
            }
            Err(UserCallError::Unauthorized) => return Err(forbidden().into()),
            Err(e) => errors.push(describe_error(&e)),
        },
    }
    if !topcoat::htmx::hx_request(cx) {
        return Err(see_other(format!("{PAGE}?notice=updated")).into());
    }
    let (entries, mut load_errors) = load_catalogue(cx, &token).await?;
    errors.append(&mut load_errors);
    Ok(view! { catalogue_card(entries: entries, errors: errors, notice: notice) })
}

/// Toggles active/inactive status on a catalogue entry (admins only).
#[page(POST "/admin/addon-catalogue/{id}/toggle")]
pub async fn toggle_addon_catalogue_submit(
    cx: &Cx,
    /// Submitted toggle payload.
    Form(form): Form<ToggleCatalogueForm>,
) -> Result<impl View> {
    let admin = admin_only(cx).await?;
    let entry_id = Uuid::parse_str(id(cx)).map_err(|_| not_found())?;
    let token = service_token(cx, &admin)?;
    let is_active = match form.is_active.trim() {
        "true" => true,
        "false" => false,
        _ => return Err(web_client::app_error("invalid active flag").into()),
    };
    let req = UpdateAddonCatalogueRequest {
        is_active: Some(is_active),
        ..Default::default()
    };
    let (mut notice, mut errors) = (None, Vec::new());
    match get_api_client(cx)
        .update_addon_catalogue(&token, entry_id, &req)
        .await
    {
        Ok(_) => {
            tracing::info!(
                catalogue_id = %entry_id,
                is_active,
                admin_id = %admin.user_id,
                "add-on catalogue status toggled"
            );
            notice = Some("Add-on catalogue status updated.".to_string());
        }
        Err(UserCallError::Unauthorized) => return Err(forbidden().into()),
        Err(e) => errors.push(describe_error(&e)),
    }
    if !topcoat::htmx::hx_request(cx) {
        return Err(see_other(format!("{PAGE}?notice=toggled")).into());
    }
    let (entries, mut load_errors) = load_catalogue(cx, &token).await?;
    errors.append(&mut load_errors);
    Ok(view! { catalogue_card(entries: entries, errors: errors, notice: notice) })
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

    fn sample_entry(active: bool, name: &str) -> AddonCatalogueDto {
        let now = Utc::now();
        AddonCatalogueDto {
            id: Uuid::nil(),
            slug: "airport_transfer".into(),
            name: name.into(),
            description: "Private transfer \"quoted\" <script>alert(1)</script>".into(),
            default_pricing_unit: AddonPricingUnit::PerTrip,
            default_is_taxable: true,
            is_active: active,
            sort_order: 10,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn create_and_update_forms_validate_fields() {
        let ok = to_create_request(&CreateCatalogueForm {
            slug: " private_chef ".into(),
            name: " Private Chef ".into(),
            description: " Evening dinner ".into(),
            default_pricing_unit: "per_person_per_night".into(),
            default_is_taxable: Some("on".into()),
            sort_order: "5".into(),
        });
        assert!(ok.is_ok(), "{ok:?}");
        if let Ok(req) = ok {
            assert_eq!(req.slug, "private_chef");
            assert_eq!(req.name, "Private Chef");
            assert!(req.default_is_taxable);
            assert_eq!(req.sort_order, 5);
        }

        let bad_slug = to_create_request(&CreateCatalogueForm {
            slug: "BAD SLUG!".into(),
            name: "Chef".into(),
            default_pricing_unit: "per_stay".into(),
            ..CreateCatalogueForm::default()
        });
        assert!(bad_slug.is_err());

        let bad_sort = to_update_request(&UpdateCatalogueForm {
            name: "Chef".into(),
            default_pricing_unit: "per_stay".into(),
            sort_order: "abc".into(),
            ..UpdateCatalogueForm::default()
        });
        assert!(bad_sort.is_err());
    }

    #[tokio::test]
    async fn renders_active_and_inactive_entries_and_escapes_html() {
        let cx = &Cx::default();
        let active = sample_entry(true, "Airport \"onfocus\" <script>alert(1)</script>");
        let mut inactive = sample_entry(false, "Retired Service");
        inactive.id = Uuid::from_u128(2);
        inactive.slug = "retired_service".into();
        inactive.default_is_taxable = false;

        let out = html(
            view! {
                addon_catalogue_view(
                    entries: vec![active, inactive],
                    errors: Vec::new(),
                    notice: None,
                    form: CreateCatalogueForm::blank(),
                    form_error: None
                )
            },
            cx,
        )
        .await;

        assert!(out.contains("airport_transfer"), "{out}");
        assert!(out.contains("retired_service"), "{out}");
        assert!(
            out.contains("Active") && out.contains("Deactivate"),
            "{out}"
        );
        assert!(
            out.contains("Inactive") && out.contains("Activate"),
            "{out}"
        );
        assert!(out.contains("create-catalogue-form"), "{out}");
        assert!(
            out.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
            "{out}"
        );
        assert!(
            !out.contains(">Airport \"onfocus\" <script>alert(1)</script><"),
            "{out}"
        );
        assert!(out.contains("&quot;onfocus&quot;"), "{out}");
    }
}
