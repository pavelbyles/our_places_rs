//! Early-bird discounts on a listing's pricing page (#146, spec D3).
//!
//! The section lists the listing's rules with their status (Active, Paused,
//! Expired) and an "n/20" counter, and adds, edits, pauses, resumes and
//! removes them. Every change is a POST that answers with the whole
//! `#early-bird-rules-container`, so HTMX swaps it in place; an error from a
//! row's action is shown on that row. Access is `host_or_admin` plus
//! `managed_listing`, as on the rest of the pricing page; `listing_api`
//! checks ownership again on every call.

use std::str::FromStr;

use chrono::NaiveDate;
use common::early_bird::{
    EarlyBirdKind, EarlyBirdRuleDto, EarlyBirdRuleInput, EarlyBirdRuleStatus,
    MAX_RULES_PER_LISTING, UpdateEarlyBirdRuleRequest,
};
use common::models::ListingResponse;
use rust_decimal::Decimal;
use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::not_found, page, path_param},
    view::{View, component, view},
};
use uuid::Uuid;
use web_client::{client::UserCallError, get_api_client};

use crate::pages::listings::managed_listing;
use crate::support::{host_or_admin, service_token};

path_param!(id);
path_param!(rule_id);

/// The add and edit form's fields. Only the fields of the chosen kind are
/// read.
#[derive(Deserialize, Default, Debug, Clone)]
#[serde(default)]
pub struct RuleForm {
    /// `lead_time` or `booking_deadline`.
    pub kind: String,
    /// Percentage off, e.g. `10` or `12.5`.
    pub percent: String,
    /// Lead time: days between booking and check-in, at least.
    pub lead_days: String,
    /// Deadline: last booking date (`yyyy-mm-dd`).
    pub book_by: String,
    /// Deadline: first discounted night.
    pub window_start: String,
    /// Deadline: last discounted night.
    pub window_end: String,
}

impl RuleForm {
    /// The rule to send, or what's missing. Range checks (percent, lead days,
    /// window order, expiry) are `listing_api`'s, so its codes are the only
    /// source of truth.
    pub fn parse(&self) -> std::result::Result<EarlyBirdRuleInput, String> {
        let percent = Decimal::from_str(self.percent.trim())
            .map_err(|_| "Enter the discount as a percentage, e.g. 10.".to_string())?;
        let date = |value: &str, what: &str| {
            NaiveDate::from_str(value.trim()).map_err(|_| format!("Choose the {what}."))
        };
        let kind = match self.kind.as_str() {
            "lead_time" => EarlyBirdKind::LeadTime {
                lead_days: i32::from_str(self.lead_days.trim())
                    .map_err(|_| "Enter how many days ahead guests must book.".to_string())?,
            },
            "booking_deadline" => EarlyBirdKind::BookingDeadline {
                book_by: date(&self.book_by, "booking deadline")?,
                window_start: date(&self.window_start, "first discounted night")?,
                window_end: date(&self.window_end, "last discounted night")?,
            },
            _ => return Err("Choose a rule type.".to_string()),
        };
        Ok(EarlyBirdRuleInput { kind, percent })
    }

    fn from_rule(rule: &EarlyBirdRuleDto) -> Self {
        let day = |d: NaiveDate| d.format("%Y-%m-%d").to_string();
        let mut form = Self {
            kind: rule.kind.name().to_string(),
            percent: rule.percent.normalize().to_string(),
            ..Self::default()
        };
        match rule.kind {
            EarlyBirdKind::LeadTime { lead_days } => form.lead_days = lead_days.to_string(),
            EarlyBirdKind::BookingDeadline {
                book_by,
                window_start,
                window_end,
            } => {
                form.book_by = day(book_by);
                form.window_start = day(window_start);
                form.window_end = day(window_end);
            }
        }
        form
    }
}

/// Pause/resume form: `active` is `true` to resume.
#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct ToggleForm {
    /// `true` resumes the rule, anything else pauses it.
    pub active: String,
}

/// Where an error goes: the add form, or one rule's row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RulesError {
    /// The add form was refused.
    Add(String),
    /// A rule's action was refused.
    Row(Uuid, String),
}

/// The managed listing and the user's token for writes to it. A host who
/// doesn't own the listing gets a 404.
async fn load_as(cx: &Cx) -> Result<(ListingResponse, String)> {
    let user = host_or_admin(cx).await?;
    let raw = id(cx);
    Uuid::parse_str(raw).map_err(|_| not_found())?;
    let listing = managed_listing(cx, &user, raw).await?;
    Ok((listing, service_token(cx, &user)?))
}

/// The rule id in the path; anything else is a 404.
fn path_rule_id(cx: &Cx) -> Result<Uuid> {
    Ok(Uuid::parse_str(rule_id(cx)).map_err(|_| not_found())?)
}

/// What the host is told when `listing_api` refuses: its message for a
/// typed `EARLY_BIRD_*` code, otherwise a generic line (logged).
fn describe_error(err: &UserCallError) -> String {
    match err {
        UserCallError::Api(r) => r.message.clone(),
        UserCallError::Unauthorized => {
            "You do not have permission to manage this listing's discounts.".into()
        }
        UserCallError::NotFound => "That early-bird rule no longer exists.".into(),
        other => {
            tracing::warn!(error = %other, "early-bird rule request failed");
            "The early-bird rule could not be saved. Try again shortly.".into()
        }
    }
}

/// The listing's rules, or an empty list with the failure logged and shown.
pub(crate) async fn rules(
    cx: &Cx,
    jwt: &str,
    listing: &ListingResponse,
) -> (Vec<EarlyBirdRuleDto>, bool) {
    match get_api_client(cx)
        .list_early_bird_rules(jwt, listing.id)
        .await
    {
        Ok(rules) => (rules, true),
        Err(e) => {
            tracing::error!(listing_id = %listing.id, error = %e, "early-bird rules could not be loaded");
            (Vec::new(), false)
        }
    }
}

/// "Book 90+ days ahead" or "Book by Mar 31 · nights Jun 1 – Jun 30, 2027".
fn terms(kind: &EarlyBirdKind) -> String {
    match kind {
        EarlyBirdKind::LeadTime { lead_days } => format!("Book {lead_days}+ days ahead"),
        EarlyBirdKind::BookingDeadline {
            book_by,
            window_start,
            window_end,
        } => format!(
            "Book by {} · nights {} – {}",
            book_by.format("%b %-d, %Y"),
            window_start.format("%b %-d, %Y"),
            window_end.format("%b %-d, %Y"),
        ),
    }
}

fn status_label(status: EarlyBirdRuleStatus) -> (&'static str, &'static str) {
    match status {
        EarlyBirdRuleStatus::Active => ("Active", "border-primary text-primary"),
        EarlyBirdRuleStatus::Paused => ("Paused", "border-border text-muted-foreground"),
        EarlyBirdRuleStatus::Expired => (
            "Expired",
            "border-border text-muted-foreground line-through",
        ),
    }
}

/// One rule as a table row.
struct RuleRow {
    id: Uuid,
    kind: &'static str,
    terms: String,
    percent: String,
    status: (&'static str, &'static str),
    toggle: Option<(&'static str, &'static str)>,
    error: Option<String>,
}

/// The add/edit fields, filled from `form`.
#[component]
async fn rule_fields(cx: &Cx, form: RuleForm, prefix: String) -> Result<impl View> {
    let _ = cx;
    let label = "block text-xs font-medium text-muted-foreground";
    let input = "mt-1 block h-10 w-full rounded-lg border border-border bg-card px-3 text-sm";
    let deadline = form.kind == "booking_deadline";
    Ok(view! {
        <label class=(label)>
            "Rule type"
            <select name="kind" id=(format!("{prefix}-kind")) class=(input)>
                <option value="lead_time" selected=(!deadline)>"Book ahead (lead time)"</option>
                <option value="booking_deadline" selected=(deadline)>"Book by a date"</option>
            </select>
        </label>
        <label class=(label)>
            "Discount (%)"
            <input
                type="number"
                name="percent"
                min="0.01"
                max="99.99"
                step="0.01"
                required=(true)
                value=(form.percent)
                class=(input)
            />
        </label>
        <label class=(label)>
            "Days ahead (book ahead)"
            <input
                type="number"
                name="lead_days"
                min="1"
                max="1095"
                step="1"
                value=(form.lead_days)
                class=(input)
            />
        </label>
        <label class=(label)>
            "Book by (book by a date)"
            <input
                type="text"
                data-date-picker=""
                placeholder="yyyy-mm-dd"
                name="book_by"
                value=(form.book_by)
                class=(input)
            />
        </label>
        <label class=(label)>
            "First discounted night"
            <input
                type="text"
                data-date-picker=""
                placeholder="yyyy-mm-dd"
                name="window_start"
                value=(form.window_start)
                class=(input)
            />
        </label>
        <label class=(label)>
            "Last discounted night"
            <input
                type="text"
                data-date-picker=""
                placeholder="yyyy-mm-dd"
                name="window_end"
                value=(form.window_end)
                class=(input)
            />
        </label>
    })
}

/// The rules section: the add form and the table, swapped as a whole
/// (`outerHTML`) after every change.
#[component]
pub async fn early_bird_rules(
    cx: &Cx,
    /// The listing.
    listing: ListingResponse,
    /// Its live rules.
    rules: Vec<EarlyBirdRuleDto>,
    /// Whether the rules could be loaded.
    loaded: bool,
    /// A refused change, on the add form or a row.
    error: Option<RulesError>,
    /// The add form's fields, kept after a refusal.
    add_form: RuleForm,
) -> Result<impl View> {
    let base = format!("/admin/listings/{}/early-bird", listing.id);
    let add = format!("{base}/add");
    let count = rules.len();
    let max = usize::try_from(MAX_RULES_PER_LISTING).unwrap_or(20);
    let full = count >= max;
    let add_error = match &error {
        Some(RulesError::Add(message)) => Some(message.clone()),
        _ => None,
    };
    let rows: Vec<RuleRow> = rules
        .iter()
        .map(|rule| RuleRow {
            id: rule.id,
            kind: match rule.kind {
                EarlyBirdKind::LeadTime { .. } => "Book ahead",
                EarlyBirdKind::BookingDeadline { .. } => "Book by a date",
            },
            terms: terms(&rule.kind),
            percent: format!("{}%", rule.percent.normalize()),
            status: status_label(rule.status),
            toggle: match rule.status {
                EarlyBirdRuleStatus::Active => Some(("false", "Pause")),
                EarlyBirdRuleStatus::Paused => Some(("true", "Resume")),
                EarlyBirdRuleStatus::Expired => None,
            },
            error: match &error {
                Some(RulesError::Row(id, message)) if *id == rule.id => Some(message.clone()),
                _ => None,
            },
        })
        .collect();
    let empty = rows.is_empty();
    Ok(view! {
        <div id="early-bird-rules-container" class="space-y-4">
            <div class="flex items-baseline justify-between gap-3">
                <h2 class="text-lg font-semibold">"Early-bird discounts"</h2>
                <span id="early-bird-rule-count" class="text-sm text-muted-foreground tabular-nums">
                    (format!("{count}/{max}"))
                </span>
            </div>
            <p class="text-sm text-muted-foreground">
                "Guests who book early enough get a percentage off the nights. Only the best matching rule applies; promo codes still apply after it."
            </p>
            if !loaded {
                <p role="alert" class="rounded-lg border border-destructive p-3 text-sm text-destructive">
                    "The early-bird rules could not be loaded. Try again shortly."
                </p>
            }
            <form
                id="early-bird-add"
                method="post"
                action=(add.clone())
                hx-post=(add)
                hx-target="#early-bird-rules-container"
                hx-swap="outerHTML"
                class="grid gap-3 rounded-xl border border-border p-5 sm:grid-cols-3"
            >
                if let Some(message) = add_error {
                    <p
                        id="early-bird-add-error"
                        role="alert"
                        class="rounded-lg border border-destructive p-3 text-sm text-destructive sm:col-span-3"
                    >
                        (message)
                    </p>
                }
                rule_fields(form: add_form, prefix: "early-bird-add".to_string())
                <div class="flex items-end">
                    <button
                        type="submit"
                        disabled=(full)
                        class="h-10 w-full rounded-lg bg-primary text-sm font-medium text-primary-foreground disabled:opacity-50"
                    >
                        "Add rule"
                    </button>
                </div>
                if full {
                    <p class="text-xs text-muted-foreground sm:col-span-3">
                        (format!("A listing can have at most {max} rules. Remove one to add another."))
                    </p>
                }
            </form>
            <table class="w-full text-sm">
                <thead class="text-left text-xs text-muted-foreground uppercase">
                    <tr>
                        <th scope="col" class="py-2">"Type"</th>
                        <th scope="col" class="py-2">"Terms"</th>
                        <th scope="col" class="py-2 text-right">"Discount"</th>
                        <th scope="col" class="py-2">"Status"</th>
                        <th scope="col" class="py-2 text-right">"Actions"</th>
                    </tr>
                </thead>
                <tbody class="divide-y divide-border">
                    if empty {
                        <tr>
                            <td colspan="5" class="py-4 text-muted-foreground">
                                "No early-bird discounts yet."
                            </td>
                        </tr>
                    }
                    for row in rows {
                        <tr id=(format!("early-bird-rule-{}", row.id))>
                            <td class="py-2">(row.kind)</td>
                            <td class="py-2">
                                (row.terms)
                                if let Some(message) = row.error {
                                    <p
                                        role="alert"
                                        data-rule-error=""
                                        class="mt-1 text-xs text-destructive"
                                    >
                                        (message)
                                    </p>
                                }
                            </td>
                            <td class="py-2 text-right tabular-nums">(row.percent)</td>
                            <td class="py-2">
                                <span class=(format!(
                                    "inline-flex rounded-full border px-2 py-0.5 text-xs font-medium {}",
                                    row.status.1
                                ))>
                                    (row.status.0)
                                </span>
                            </td>
                            <td class="py-2">
                                <div class="flex justify-end gap-3">
                                    <button
                                        type="button"
                                        hx-get=(format!("{base}/{}/edit", row.id))
                                        hx-target=(format!("#early-bird-rule-{}", row.id))
                                        hx-swap="outerHTML"
                                    >
                                        "Edit"
                                    </button>
                                    if let Some((active, label)) = row.toggle {
                                        <form
                                            method="post"
                                            action=(format!("{base}/{}/toggle", row.id))
                                            hx-post=(format!("{base}/{}/toggle", row.id))
                                            hx-target="#early-bird-rules-container"
                                            hx-swap="outerHTML"
                                        >
                                            <input type="hidden" name="active" value=(active) />
                                            <button type="submit">(label)</button>
                                        </form>
                                    }
                                    <form
                                        method="post"
                                        action=(format!("{base}/{}/remove", row.id))
                                        hx-post=(format!("{base}/{}/remove", row.id))
                                        hx-target="#early-bird-rules-container"
                                        hx-swap="outerHTML"
                                        hx-confirm="Remove this early-bird rule? Bookings that already have it keep their discount."
                                    >
                                        <button type="submit" class="text-destructive">"Remove"</button>
                                    </form>
                                </div>
                            </td>
                        </tr>
                    }
                </tbody>
            </table>
        </div>
    })
}

/// Renders the section after a change.
async fn section(
    cx: &Cx,
    listing: ListingResponse,
    jwt: String,
    error: Option<RulesError>,
    add_form: RuleForm,
) -> Result<impl View> {
    let (rules, loaded) = rules(cx, &jwt, &listing).await;
    Ok(view! {
        early_bird_rules(
            listing: listing,
            rules: rules,
            loaded: loaded,
            error: error,
            add_form: add_form
        )
    })
}

/// The section's current state (the pricing page includes it; HTMX can
/// reload it).
#[page("/admin/listings/{id}/early-bird")]
pub async fn early_bird_section(cx: &Cx) -> Result<impl View> {
    let (listing, jwt) = load_as(cx).await?;
    section(cx, listing, jwt, None, RuleForm::default()).await
}

/// One rule's inline edit row, swapped over its table row.
#[page("/admin/listings/{id}/early-bird/{rule_id}/edit")]
pub async fn edit_early_bird_rule(cx: &Cx) -> Result<impl View> {
    let (listing, jwt) = load_as(cx).await?;
    let rule_id = path_rule_id(cx)?;
    let (rules, _) = rules(cx, &jwt, &listing).await;
    let rule = rules
        .iter()
        .find(|r| r.id == rule_id)
        .ok_or_else(not_found)?;
    let form = RuleForm::from_rule(rule);
    let action = format!("/admin/listings/{}/early-bird/{rule_id}/update", listing.id);
    Ok(view! {
        <tr id=(format!("early-bird-rule-{rule_id}"))>
            <td colspan="5" class="py-3">
                <form
                    method="post"
                    action=(action.clone())
                    hx-post=(action)
                    hx-target="#early-bird-rules-container"
                    hx-swap="outerHTML"
                    class="grid gap-3 sm:grid-cols-3"
                >
                    rule_fields(form: form, prefix: format!("early-bird-edit-{rule_id}"))
                    <p class="text-xs text-muted-foreground sm:col-span-3">
                        "A rule's type can't be changed. Remove it and add a new one instead."
                    </p>
                    <div class="flex items-end gap-3">
                        <button
                            type="submit"
                            class="h-10 rounded-lg bg-primary px-4 text-sm font-medium text-primary-foreground"
                        >
                            "Save"
                        </button>
                    </div>
                </form>
            </td>
        </tr>
    })
}

/// Adds a rule.
#[page(POST "/admin/listings/{id}/early-bird/add")]
pub async fn add_early_bird_rule(
    cx: &Cx,
    /// The add form.
    Form(form): Form<RuleForm>,
) -> Result<impl View> {
    let (listing, jwt) = load_as(cx).await?;
    let refused = match form.parse() {
        Err(message) => Some(message),
        Ok(input) => get_api_client(cx)
            .create_early_bird_rule(&jwt, listing.id, &input)
            .await
            .err()
            .map(|e| {
                tracing::info!(listing_id = %listing.id, error = %e, "early-bird rule not added");
                describe_error(&e)
            }),
    };
    // Keep what was typed only when it was refused.
    let add_form = if refused.is_some() {
        form
    } else {
        RuleForm::default()
    };
    section(cx, listing, jwt, refused.map(RulesError::Add), add_form).await
}

/// Saves an edited rule.
#[page(POST "/admin/listings/{id}/early-bird/{rule_id}/update")]
pub async fn update_early_bird_rule(
    cx: &Cx,
    /// The edit form.
    Form(form): Form<RuleForm>,
) -> Result<impl View> {
    let (listing, jwt) = load_as(cx).await?;
    let rule_id = path_rule_id(cx)?;
    let refused = match form.parse() {
        Err(message) => Some(message),
        Ok(terms) => {
            let request = UpdateEarlyBirdRuleRequest {
                terms: Some(terms),
                is_active: None,
            };
            get_api_client(cx)
                .update_early_bird_rule(&jwt, listing.id, rule_id, &request)
                .await
                .err()
                .map(|e| {
                    tracing::info!(listing_id = %listing.id, %rule_id, error = %e, "early-bird rule not updated");
                    describe_error(&e)
                })
        }
    };
    let error = refused.map(|message| RulesError::Row(rule_id, message));
    section(cx, listing, jwt, error, RuleForm::default()).await
}

/// Pauses or resumes a rule.
#[page(POST "/admin/listings/{id}/early-bird/{rule_id}/toggle")]
pub async fn toggle_early_bird_rule(
    cx: &Cx,
    /// `active=true` resumes; anything else pauses.
    Form(form): Form<ToggleForm>,
) -> Result<impl View> {
    let (listing, jwt) = load_as(cx).await?;
    let rule_id = path_rule_id(cx)?;
    let active = form.active == "true";
    let error = get_api_client(cx)
        .toggle_early_bird_rule(&jwt, listing.id, rule_id, active)
        .await
        .err()
        .map(|e| {
            tracing::info!(listing_id = %listing.id, %rule_id, active, error = %e, "early-bird rule not toggled");
            RulesError::Row(rule_id, describe_error(&e))
        });
    section(cx, listing, jwt, error, RuleForm::default()).await
}

/// Removes a rule. Bookings that used it keep their copy.
#[page(POST "/admin/listings/{id}/early-bird/{rule_id}/remove")]
pub async fn remove_early_bird_rule(cx: &Cx) -> Result<impl View> {
    let (listing, jwt) = load_as(cx).await?;
    let rule_id = path_rule_id(cx)?;
    let error = get_api_client(cx)
        .delete_early_bird_rule(&jwt, listing.id, rule_id)
        .await
        .err()
        .map(|e| {
            tracing::info!(listing_id = %listing.id, %rule_id, error = %e, "early-bird rule not removed");
            RulesError::Row(rule_id, describe_error(&e))
        });
    section(cx, listing, jwt, error, RuleForm::default()).await
}

#[cfg(test)]
mod tests {
    use super::RuleForm;
    use common::early_bird::EarlyBirdKind;
    use rust_decimal::Decimal;

    #[test]
    fn a_form_parses_only_its_kinds_fields() {
        let lead = RuleForm {
            kind: "lead_time".into(),
            percent: "12.5".into(),
            lead_days: "60".into(),
            book_by: "garbage".into(),
            ..RuleForm::default()
        };
        let input = lead.parse().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(input.kind, EarlyBirdKind::LeadTime { lead_days: 60 });
        assert_eq!(input.percent, Decimal::new(125, 1));

        let missing = RuleForm {
            kind: "booking_deadline".into(),
            percent: "10".into(),
            book_by: "2027-01-31".into(),
            ..RuleForm::default()
        };
        assert_eq!(
            missing.parse(),
            Err("Choose the first discounted night.".to_string())
        );
        assert!(RuleForm::default().parse().is_err());
    }
}
