//! Itemised stay price, in the request's language (spec 108 FR-12): every
//! amount goes through [`format_money`] (`US$11,240.00`, `11 240,00 $US`),
//! never a float and never a fallback figure. The `breakdown-*` element IDs
//! the e2e suite relies on are kept.

use common::addon::AddonLineCalculation;
use common::locale::SupportedLocale;
use common::models::StayQuoteResponse;
use rust_decimal::Decimal;
use topcoat::context::Cx;

use crate::components::domain::listing_detail::listing_addon_unit_label;
use crate::l10n::money::{MoneyFormatError, MoneyStyle, format_money};
use crate::l10n::{active_or_en, plain, t};
use topcoat::{
    Result,
    view::{Attributes, View, class, component, view},
};

/// The figures shown in a [`price_breakdown`], all in `currency`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriceBreakdown {
    /// Number of nights.
    pub nights: i64,
    /// Nightly rate after seasonal pricing.
    pub effective_nightly_rate: Decimal,
    /// Nights × rate.
    pub subtotal: Decimal,
    /// Length-of-stay discount, if any.
    pub discount_amount: Option<Decimal>,
    /// The early-bird percentage, e.g. `10` (#146).
    pub early_bird_percent: Option<Decimal>,
    /// The early-bird discount, if any.
    pub early_bird_discount: Option<Decimal>,
    /// The promo code applied, if any.
    pub promo_code: Option<String>,
    /// The whole promo discount, if any.
    pub promo_discount: Option<Decimal>,
    /// Cleaning fee before any promo, if any.
    pub cleaning_fee: Option<Decimal>,
    /// Refundable damage deposit, if any.
    pub damage_deposit: Option<Decimal>,
    /// Guest platform fee, if any.
    pub platform_fee: Option<Decimal>,
    /// Jamaican GCT.
    pub tax_amount: Decimal,
    /// Amount due.
    pub total_amount: Decimal,
    /// ISO currency code, e.g. `USD`.
    pub currency: String,
}

/// The figures for the breakdown panel. `None` for amounts that are zero, so
/// their rows don't show.
pub fn breakdown(quote: &StayQuoteResponse) -> PriceBreakdown {
    let positive = |amount: Decimal| Some(amount).filter(|a| *a > Decimal::ZERO);
    PriceBreakdown {
        nights: i64::from(quote.nights),
        effective_nightly_rate: quote.effective_nightly_rate,
        subtotal: quote.subtotal,
        discount_amount: positive(quote.stay_discount),
        early_bird_percent: quote.early_bird.as_ref().map(|eb| eb.percent),
        early_bird_discount: quote.early_bird.as_ref().and_then(|eb| positive(eb.amount)),
        promo_code: quote.promo.as_ref().map(|promo| promo.code.clone()),
        promo_discount: quote.promo.as_ref().map(|promo| promo.discount),
        cleaning_fee: positive(quote.cleaning_fee),
        damage_deposit: positive(quote.damage_deposit),
        platform_fee: positive(quote.platform_fee),
        tax_amount: quote.tax_amount,
        total_amount: quote.total_amount,
        currency: quote.currency.clone(),
    }
}

/// Why a stay has no price.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoQuote {
    /// `booking_api` refused the stay as asked; the text, already in the
    /// request's language, tells the guest why and what to change, e.g.
    /// "These dates need a stay of at least 5 nights."
    Refused(String),
    /// The quote failed for another reason, such as the API being down.
    Failed,
}

impl NoQuote {
    /// What the guest is told. Only a failure says to try again: retrying
    /// never fixes a refusal.
    pub fn message(&self, cx: &Cx) -> String {
        match self {
            Self::Refused(message) => message.clone(),
            Self::Failed => plain(cx, t!(bd_quote_failed)),
        }
    }

    /// Sorts a failed quote by its error text, logging it: a refusal is the
    /// guest's input, a failure is ours.
    pub fn from_error(
        cx: &Cx,
        e: &dyn std::fmt::Display,
        listing_id: &dyn std::fmt::Display,
    ) -> Self {
        let text = e.to_string();
        match common::availability::stay_refusal_in_error(&text) {
            Some((code, message)) => {
                tracing::info!(%listing_id, "stay not quoted: {text}");
                Self::Refused(stay_refusal_text(cx, &code, &message))
            }
            None => {
                tracing::warn!(%listing_id, "no stay quote: {text}");
                Self::Failed
            }
        }
    }
}

/// A stay refusal in the request's language (spec 108 FR-19). English shows
/// the API's own message, which carries specifics such as the minimum number
/// of nights; the other languages show the translated text for its code.
pub fn stay_refusal_text(cx: &Cx, code: &str, english: &str) -> String {
    if active_or_en(cx) == SupportedLocale::En {
        return english.to_string();
    }
    let text = match code {
        common::pricing::MINIMUM_STAY_NOT_MET => t!(bd_refused_minimum_stay),
        "INVALID_STAY_DATES" => t!(bd_refused_dates),
        "INVALID_GUESTS" => t!(bd_refused_guests),
        "INVALID_SEARCH_TEXT" => t!(bd_refused_search),
        _ => {
            tracing::debug!(code, "untranslated stay refusal code; showing generic text");
            t!(bd_refused_generic)
        }
    };
    plain(cx, text)
}

impl From<&common::booking_request::PriceBreakdown> for PriceBreakdown {
    /// A request's or quote's price; zero amounts are left off.
    fn from(price: &common::booking_request::PriceBreakdown) -> Self {
        let some = |amount: Decimal| (amount > Decimal::ZERO).then_some(amount);
        Self {
            nights: i64::from(price.nights),
            effective_nightly_rate: price.nightly_rate,
            subtotal: price.subtotal,
            discount_amount: some(price.stay_discount),
            early_bird_percent: price.early_bird_percent,
            early_bird_discount: some(price.early_bird_discount),
            promo_code: None,
            promo_discount: some(price.promo_discount),
            cleaning_fee: some(price.cleaning_fee),
            damage_deposit: some(price.damage_deposit),
            platform_fee: some(price.platform_fee),
            tax_amount: price.tax,
            total_amount: price.total,
            currency: price.currency.clone(),
        }
    }
}

pub use common::money::{currency_symbol, grouped, item_amount, total_amount};

/// Formats a standalone amount the way every portal shows money:
/// `"USD $1,234.50"`. Line items inside a breakdown use [`item_amount`].
pub fn money(currency: &str, amount: Decimal) -> String {
    total_amount(currency, amount)
}

/// A percentage's digits in the request's language: `12.5` in English,
/// `12,5` in Spanish and French.
pub fn percent_text(locale: SupportedLocale, percent: Decimal) -> String {
    let text = percent.normalize().to_string();
    match locale {
        SupportedLocale::En => text,
        _ => text.replace('.', ","),
    }
}

fn positive(amount: Option<Decimal>) -> Option<Decimal> {
    amount.filter(|a| *a > Decimal::ZERO)
}

/// One priced add-on row: `(addon id, label, line subtotal)`.
type AddonRow = (String, String, String);

/// Every figure of a breakdown, formatted, so the panel either shows them
/// all or none.
struct Rows {
    nights_label: String,
    subtotal: String,
    discount: Option<String>,
    early_bird: Option<(String, String)>,
    promo: Option<(String, String)>,
    cleaning: Option<String>,
    addons: Vec<AddonRow>,
    addons_subtotal: Option<String>,
    tax: String,
    platform_fee: Option<String>,
    deposit: Option<String>,
    total: String,
}

fn rows(
    cx: &Cx,
    quote: &PriceBreakdown,
    addons: &[AddonLineCalculation],
    addons_subtotal: Decimal,
) -> std::result::Result<Rows, MoneyFormatError> {
    let locale = active_or_en(cx);
    let cur = quote.currency.as_str();
    let item = |amount: Decimal| format_money(locale, cur, amount, MoneyStyle::Item);
    let less = |amount: Decimal| item(amount).map(|text| format!("−{text}"));
    let rate = item(quote.effective_nightly_rate)?;
    let nights_label = plain(cx, t!(bd_nights, rate: rate, count: quote.nights));
    let early_bird = positive(quote.early_bird_discount)
        .map(|d| {
            let percent = percent_text(locale, quote.early_bird_percent.unwrap_or_default());
            less(d).map(|amount| (plain(cx, t!(bd_early_bird, percent: percent)), amount))
        })
        .transpose()?;
    let promo = positive(quote.promo_discount)
        .map(|d| {
            let code = quote.promo_code.clone().unwrap_or_default();
            less(d).map(|amount| (plain(cx, t!(bd_promo, code: code)), amount))
        })
        .transpose()?;
    let addons = addons
        .iter()
        .map(|line| {
            let tax = if line.is_taxable {
                t!(bd_addon_taxable)
            } else {
                t!(bd_addon_tax_exempt)
            };
            let label = plain(
                cx,
                t!(
                    bd_addon_line,
                    name: line.name.as_str(),
                    quantity: line.quantity.to_string(),
                    unit: listing_addon_unit_label(cx, line.pricing_unit),
                    tax: plain(cx, tax)
                ),
            );
            item(line.line_subtotal)
                .map(|amount| (line.listing_addon_id.to_string(), label, amount))
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(Rows {
        nights_label,
        subtotal: item(quote.subtotal)?,
        discount: positive(quote.discount_amount).map(less).transpose()?,
        early_bird,
        promo,
        cleaning: positive(quote.cleaning_fee).map(item).transpose()?,
        addons,
        addons_subtotal: positive(Some(addons_subtotal)).map(item).transpose()?,
        tax: item(quote.tax_amount)?,
        platform_fee: positive(quote.platform_fee).map(item).transpose()?,
        deposit: positive(quote.damage_deposit).map(item).transpose()?,
        total: item(quote.total_amount)?,
    })
}

/// The price breakdown panel for checkout, the listing quote and requests.
/// Priced add-on lines, their subtotal and add-ons awaiting a host quote
/// show when given.
#[component]
pub async fn price_breakdown(
    cx: &Cx,
    /// The figures to show.
    quote: PriceBreakdown,
    /// Priced add-on lines included in the figures.
    #[default]
    addons: Vec<AddonLineCalculation>,
    /// Pre-tax subtotal of `addons`; zero hides the row.
    #[default]
    addons_subtotal: Decimal,
    /// Names of selected add-ons waiting for the host's price.
    #[default]
    pending_addons: Vec<String>,
    /// Extra HTML attributes for the root element; `class` is merged with the defaults.
    #[default]
    mut attrs: Attributes,
) -> Result<impl View> {
    let rows = rows(cx, &quote, &addons, addons_subtotal).map_err(|error| {
        tracing::error!(currency = %quote.currency, %error, "price breakdown could not be formatted");
    });
    let has_pending_quotes = !pending_addons.is_empty();
    let row = "flex items-baseline justify-between gap-4";
    let amount = "shrink-0 text-right font-medium whitespace-nowrap tabular-nums";
    Ok(view! {
        <section
            aria-labelledby="price-breakdown-heading"
            class=(class!(
                "space-y-3 rounded-[var(--radius-surface,16px)] border border-border bg-card p-4 text-card-foreground",
                attrs.remove("class"),
            ))
            (attrs)
        >
            <h3
                id="price-breakdown-heading"
                class="text-xs font-semibold tracking-wide text-muted-foreground uppercase"
            >
                (t!(bd_heading))
            </h3>
            if let Ok(rows) = rows {
                <dl class="space-y-1.5 text-sm">
                    <div class=(row)>
                        <dt id="breakdown-nights-label">(rows.nights_label)</dt>
                        <dd id="breakdown-subtotal" class=(amount)>(rows.subtotal)</dd>
                    </div>
                    if let Some(discount) = rows.discount {
                        <div class=(row)>
                            <dt>(t!(bd_discount))</dt>
                            <dd class=(amount)>(discount)</dd>
                        </div>
                    }
                    if let Some((label, early_bird)) = rows.early_bird {
                        <div class=(row)>
                            <dt>(label)</dt>
                            <dd id="breakdown-early-bird" class=(amount)>(early_bird)</dd>
                        </div>
                    }
                    if let Some((label, promo)) = rows.promo {
                        <div class=(row)>
                            <dt>(label)</dt>
                            <dd id="breakdown-promo" class=(amount)>(promo)</dd>
                        </div>
                    }
                    if let Some(cleaning) = rows.cleaning {
                        <div class=(row)>
                            <dt>(t!(bd_cleaning))</dt>
                            <dd id="breakdown-cleaning-fee" class=(amount)>(cleaning)</dd>
                        </div>
                    }
                    for (addon_id, label, line_total) in rows.addons {
                        <div class=(row) data-breakdown-addon=(addon_id)>
                            <dt class="text-muted-foreground">(label)</dt>
                            <dd class=(amount)>(line_total)</dd>
                        </div>
                    }
                    for pending_name in pending_addons {
                        <div class=(row) data-breakdown-pending-addon="">
                            <dt class="text-muted-foreground">(pending_name)</dt>
                            <dd class="shrink-0 text-xs font-medium whitespace-nowrap">
                                (t!(detail_quote_on_request))
                            </dd>
                        </div>
                    }
                    if let Some(addons_sub) = rows.addons_subtotal {
                        <div class=(row)>
                            <dt>(t!(bd_addons_subtotal))</dt>
                            <dd id="breakdown-addons-subtotal" class=(amount)>(addons_sub)</dd>
                        </div>
                    }
                    <div class=(row)>
                        <dt>(t!(bd_tax))</dt>
                        <dd id="breakdown-tax" class=(amount)>(rows.tax)</dd>
                    </div>
                    if let Some(platform_fee) = rows.platform_fee {
                        <div class=(row)>
                            <dt>(t!(bd_platform_fee))</dt>
                            <dd id="breakdown-platform-fee" class=(amount)>(platform_fee)</dd>
                        </div>
                    }
                    if let Some(deposit) = rows.deposit {
                        <div class=(row)>
                            <dt>(t!(bd_deposit))</dt>
                            <dd id="breakdown-damage-deposit" class=(amount)>(deposit)</dd>
                        </div>
                    }
                </dl>
                <div
                    class="flex items-baseline justify-between gap-4 border-t border-border pt-3 font-semibold"
                >
                    <span>(t!(bd_total))</span>
                    <span
                        id="breakdown-total"
                        class="shrink-0 text-right text-lg whitespace-nowrap tabular-nums"
                    >
                        (rows.total)
                    </span>
                </div>
                if has_pending_quotes {
                    <p id="breakdown-pending-quote-note" class="text-xs text-muted-foreground">
                        (t!(bd_pending_note))
                    </p>
                }
            } else {
                <p id="breakdown-unavailable" role="alert" class="text-sm text-destructive">
                    (t!(bd_unavailable))
                </p>
            }
        </section>
    })
}
