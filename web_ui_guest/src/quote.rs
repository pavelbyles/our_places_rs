//! Stay prices from `booking_api`, so the listing page, checkout and the hold
//! all show the same total.

use chrono::NaiveDate;
use common::addon::AddonLineCalculation;
use common::models::{StayQuoteRequest, StayQuoteResponse};
use common::promo::PromoRefusal;
use rust_decimal::Decimal;
use topcoat::context::Cx;
use topcoat::{
    Result,
    view::{Attributes, View, class, component, view},
};
use uuid::Uuid;
use web_client::{client::UserCallError, get_api_client};
pub use web_ui_common::components::domain::price_breakdown::{
    NoQuote, PriceBreakdown, breakdown, item_amount, total_amount,
};

use crate::addons::{addon_error_message, pricing_unit_label};

/// Stay price breakdown enriched with itemized add-on service lines and any
/// selected `quote_on_request` add-on names awaiting a host quote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestStayQuote {
    /// Core stay figures from `web_ui_common`.
    pub breakdown: PriceBreakdown,
    /// Pre-tax subtotal of priced add-on lines.
    pub addons_subtotal: Decimal,
    /// Itemized calculated add-on lines included in `breakdown`.
    pub addons: Vec<AddonLineCalculation>,
    /// Names of selected `quote_on_request` add-ons pending host pricing.
    pub pending_quote_addons: Vec<String>,
}

impl From<&StayQuoteResponse> for GuestStayQuote {
    fn from(quote: &StayQuoteResponse) -> Self {
        Self {
            breakdown: breakdown(quote),
            addons_subtotal: quote.addons_subtotal,
            addons: quote.addons.clone(),
            pending_quote_addons: Vec::new(),
        }
    }
}

impl From<&common::booking_request::PriceBreakdown> for GuestStayQuote {
    fn from(price: &common::booking_request::PriceBreakdown) -> Self {
        Self {
            breakdown: PriceBreakdown::from(price),
            addons_subtotal: price.addons_subtotal,
            addons: price.addons.clone(),
            pending_quote_addons: Vec::new(),
        }
    }
}

/// The price of a stay for anyone browsing a listing, or why there is none,
/// such as below the minimum stay: no price is shown, never a guess.
pub async fn public_quote(
    cx: &Cx,
    listing_id: Uuid,
    check_in: NaiveDate,
    check_out: NaiveDate,
    guests: u32,
    currency: Option<&str>,
) -> Result<PriceBreakdown, NoQuote> {
    get_api_client(cx)
        .get_public_stay_quote(listing_id, check_in, check_out, guests, currency)
        .await
        .map(|quote| breakdown(&quote))
        .map_err(|e| NoQuote::from_error(&e, &listing_id))
}

/// A signed-in guest's stay price, with why any promo code was refused, or why
/// the stay has no price.
pub async fn signed_in_quote(
    cx: &Cx,
    token: &str,
    request: &StayQuoteRequest,
) -> Result<(PriceBreakdown, Option<String>), NoQuote> {
    let (quote, refusal) = signed_in_quote_with_addons(cx, token, request, Vec::new()).await?;
    Ok((quote.breakdown, refusal))
}

/// A signed-in guest's stay price including itemized add-on lines and any
/// `quote_on_request` add-on names awaiting a host quote.
pub async fn signed_in_quote_with_addons(
    cx: &Cx,
    token: &str,
    request: &StayQuoteRequest,
    pending_quote_addons: Vec<String>,
) -> Result<(GuestStayQuote, Option<String>), NoQuote> {
    let quote = get_api_client(cx)
        .signed_in_quote(token, request)
        .await
        .map_err(|e| quote_error_to_no_quote(&e, &request.listing_id))?;
    let refusal = quote.promo_refusal.as_ref().map(|refusal| {
        PromoRefusal::from_code(&refusal.code)
            .map(PromoRefusal::message)
            .unwrap_or_else(|| refusal.message.clone())
    });
    let mut guest_quote = GuestStayQuote::from(&quote);
    guest_quote.pending_quote_addons = pending_quote_addons;
    Ok((guest_quote, refusal))
}

fn quote_error_to_no_quote(err: &UserCallError, listing_id: &Uuid) -> NoQuote {
    match err {
        UserCallError::Api(rejection) => {
            if let Some(msg) = addon_error_message(&rejection.code) {
                tracing::info!(%listing_id, code = %rejection.code, "stay quote rejected for add-on validation");
                NoQuote::Refused(msg.to_string())
            } else {
                let text = format!(
                    r#"{{"code":"{}","message":"{}"}}"#,
                    rejection.code, rejection.message
                );
                NoQuote::from_error(&text, listing_id)
            }
        }
        other => NoQuote::from_error(other, listing_id),
    }
}

fn positive(amount: Option<Decimal>) -> Option<Decimal> {
    amount.filter(|a| *a > Decimal::ZERO)
}

/// Renders the stay price breakdown including itemized add-on lines,
/// `addons_subtotal`, GCT, and unaffected promo & 5% platform fee rows.
#[component]
pub async fn guest_price_breakdown(
    cx: &Cx,
    /// The quoted stay and add-on figures.
    quote: GuestStayQuote,
    /// Extra HTML attributes for the root element.
    #[default]
    mut attrs: Attributes,
) -> Result<impl View> {
    let _ = cx;
    let b = quote.breakdown;
    let cur = b.currency.as_str();
    let item = |amount: Decimal| item_amount(cur, amount);
    let nights_label = format!(
        "{} × {} {}",
        item(b.effective_nightly_rate),
        b.nights,
        if b.nights == 1 { "night" } else { "nights" }
    );
    let subtotal = item(b.subtotal);
    let discount = positive(b.discount_amount).map(|d| format!("−{}", item(d)));
    let promo = positive(b.promo_discount).map(|d| {
        let code = b.promo_code.clone().unwrap_or_default();
        (format!("Promo code {code}"), format!("−{}", item(d)))
    });
    let cleaning = positive(b.cleaning_fee).map(item);
    let addons_subtotal =
        (quote.addons_subtotal > Decimal::ZERO).then(|| item(quote.addons_subtotal));
    let addon_rows: Vec<(String, String, String, String)> = quote
        .addons
        .iter()
        .map(|line| {
            let tax_note = if line.is_taxable {
                "GCT applies".to_string()
            } else {
                "Tax-exempt".to_string()
            };
            let label = format!(
                "{} (×{} {} · {})",
                line.name,
                line.quantity,
                pricing_unit_label(line.pricing_unit),
                tax_note,
            );
            (
                line.listing_addon_id.to_string(),
                label,
                item(line.line_subtotal),
                item(line.line_tax),
            )
        })
        .collect();
    let pending_addons = quote.pending_quote_addons;
    let has_pending_quotes = !pending_addons.is_empty();
    let tax = item(b.tax_amount);
    let platform_fee = positive(b.platform_fee).map(item);
    let deposit = positive(b.damage_deposit).map(item);
    let total = total_amount(cur, b.total_amount);
    let row = "flex items-baseline justify-between gap-4";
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
                "Price Breakdown"
            </h3>
            <dl class="space-y-1.5 text-sm">
                <div class=(row)>
                    <dt id="breakdown-nights-label">(nights_label)</dt>
                    <dd
                        id="breakdown-subtotal"
                        class="shrink-0 text-right font-medium whitespace-nowrap tabular-nums"
                    >
                        (subtotal)
                    </dd>
                </div>
                if let Some(discount) = discount {
                    <div class=(row)>
                        <dt>"Discount applied"</dt>
                        <dd
                            class="shrink-0 text-right font-medium whitespace-nowrap tabular-nums"
                        >
                            (discount)
                        </dd>
                    </div>
                }
                if let Some((label, amount)) = promo {
                    <div class=(row)>
                        <dt>(label)</dt>
                        <dd
                            id="breakdown-promo"
                            class="shrink-0 text-right font-medium whitespace-nowrap tabular-nums"
                        >
                            (amount)
                        </dd>
                    </div>
                }
                if let Some(cleaning) = cleaning {
                    <div class=(row)>
                        <dt>"Cleaning Fee"</dt>
                        <dd
                            id="breakdown-cleaning-fee"
                            class="shrink-0 text-right font-medium whitespace-nowrap tabular-nums"
                        >
                            (cleaning)
                        </dd>
                    </div>
                }
                for (addon_id, label, line_total, _line_tax) in addon_rows {
                    <div class=(row) data-breakdown-addon=(addon_id)>
                        <dt class="text-muted-foreground">(label)</dt>
                        <dd
                            class="shrink-0 text-right font-medium whitespace-nowrap tabular-nums"
                        >
                            (line_total)
                        </dd>
                    </div>
                }
                for pending_name in pending_addons {
                    <div class=(row) data-breakdown-pending-addon="">
                        <dt class="text-muted-foreground">(pending_name)</dt>
                        <dd class="shrink-0 text-xs font-medium whitespace-nowrap">
                            "Quote on request"
                        </dd>
                    </div>
                }
                if let Some(addons_sub) = addons_subtotal {
                    <div class=(row)>
                        <dt>"Add-ons Subtotal"</dt>
                        <dd
                            id="breakdown-addons-subtotal"
                            class="shrink-0 text-right font-medium whitespace-nowrap tabular-nums"
                        >
                            (addons_sub)
                        </dd>
                    </div>
                }
                <div class=(row)>
                    <dt>"Jamaican GCT (15%)"</dt>
                    <dd
                        id="breakdown-tax"
                        class="shrink-0 text-right font-medium whitespace-nowrap tabular-nums"
                    >
                        (tax)
                    </dd>
                </div>
                if let Some(platform_fee) = platform_fee {
                    <div class=(row)>
                        <dt>"Platform Fee"</dt>
                        <dd
                            id="breakdown-platform-fee"
                            class="shrink-0 text-right font-medium whitespace-nowrap tabular-nums"
                        >
                            (platform_fee)
                        </dd>
                    </div>
                }
                if let Some(deposit) = deposit {
                    <div class=(row)>
                        <dt>"Refundable Damage Deposit"</dt>
                        <dd
                            id="breakdown-damage-deposit"
                            class="shrink-0 text-right font-medium whitespace-nowrap tabular-nums"
                        >
                            (deposit)
                        </dd>
                    </div>
                }
            </dl>
            <div
                class="flex items-baseline justify-between gap-4 border-t border-border pt-3 font-semibold"
            >
                <span>"Total Due"</span>
                <span
                    id="breakdown-total"
                    class="shrink-0 text-right text-lg whitespace-nowrap tabular-nums"
                >
                    (total)
                </span>
            </div>
            if has_pending_quotes {
                <p
                    id="breakdown-pending-quote-note"
                    class="text-xs text-muted-foreground"
                >
                    "Excludes quote-on-request add-ons until your host sends a quote."
                </p>
            }
        </section>
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::addon::AddonPricingUnit;
    use common::models::{StayQuotePromo, StayQuoteRefusal, StayQuoteResponse};
    use rust_decimal_macros::dec;
    use topcoat::view::ViewExt;

    fn quote() -> StayQuoteResponse {
        StayQuoteResponse {
            nights: 7,
            currency: "USD".to_string(),
            effective_nightly_rate: dec!(142.86),
            subtotal: dec!(1000),
            stay_discount: dec!(100),
            promo: Some(StayQuotePromo {
                code: "SUMMER".to_string(),
                discount: dec!(100),
            }),
            promo_refusal: None,
            cleaning_fee: dec!(100),
            addons_subtotal: Decimal::ZERO,
            addons: Vec::new(),
            tax_amount: dec!(135),
            platform_fee: dec!(40.50),
            damage_deposit: dec!(200),
            total_amount: dec!(1275.50),
        }
    }

    #[test]
    fn a_refused_stay_says_why_and_only_a_failure_says_try_again() {
        let id = Uuid::now_v7();
        let short = anyhow::anyhow!(
            r#"Failed to quote stay (400 Bad Request): {{"code":"MINIMUM_STAY_NOT_MET","message":"These dates need a stay of at least 5 nights.","required_nights":5}}"#
        );
        let refused = NoQuote::from_error(&short, &id);
        assert_eq!(
            refused,
            NoQuote::Refused("These dates need a stay of at least 5 nights.".to_string())
        );
        assert!(!refused.message().contains("try again"));

        let down = NoQuote::from_error(
            &anyhow::anyhow!("Failed to connect to booking service"),
            &id,
        );
        assert_eq!(down, NoQuote::Failed);
        assert!(down.message().contains("try again"));
    }

    #[test]
    fn the_breakdown_keeps_every_figure() {
        let b = breakdown(&quote());
        assert_eq!(b.nights, 7);
        assert_eq!(b.discount_amount, Some(dec!(100)));
        assert_eq!(b.promo_code.as_deref(), Some("SUMMER"));
        assert_eq!(b.promo_discount, Some(dec!(100)));
        assert_eq!(b.cleaning_fee, Some(dec!(100)));
        assert_eq!(b.platform_fee, Some(dec!(40.50)));
        assert_eq!(b.damage_deposit, Some(dec!(200)));
        assert_eq!(b.tax_amount, dec!(135));
        assert_eq!(b.total_amount, dec!(1275.50));
    }

    #[test]
    fn zero_amounts_have_no_row() {
        let b = breakdown(&StayQuoteResponse {
            stay_discount: Decimal::ZERO,
            promo: None,
            promo_refusal: Some(StayQuoteRefusal {
                code: "PROMO_EXPIRED".to_string(),
                message: "expired".to_string(),
            }),
            cleaning_fee: Decimal::ZERO,
            platform_fee: Decimal::ZERO,
            damage_deposit: Decimal::ZERO,
            ..quote()
        });
        assert_eq!(b.discount_amount, None);
        assert_eq!(b.promo_code, None);
        assert_eq!(b.promo_discount, None);
        assert_eq!(b.cleaning_fee, None);
        assert_eq!(b.platform_fee, None);
        assert_eq!(b.damage_deposit, None);
    }

    #[tokio::test]
    async fn guest_price_breakdown_renders_addons_subtotal_and_unaffected_fees()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let addon_id = Uuid::now_v7();
        let resp = StayQuoteResponse {
            addons_subtotal: dec!(200.00),
            addons: vec![AddonLineCalculation {
                listing_addon_id: addon_id,
                catalogue_id: None,
                name: "Airport Transfer".to_string(),
                pricing_unit: AddonPricingUnit::PerTrip,
                unit_price_listing: dec!(100.00),
                unit_price_payment: dec!(100.00),
                quantity: 2,
                nights: 7,
                guests: 2,
                service_date: None,
                guest_note: None,
                is_taxable: true,
                line_subtotal: dec!(200.00),
                line_tax: dec!(30.00),
            }],
            tax_amount: dec!(165.00),
            total_amount: dec!(1505.50),
            ..quote()
        };
        let mut guest_quote = GuestStayQuote::from(&resp);
        guest_quote.pending_quote_addons = vec!["Private Chef".to_string()];

        let cx = &Cx::default();
        let handle = view! { guest_price_breakdown(quote: guest_quote) }
            .first()
            .await
            .map_err(|e| format!("render failed: {e}"))?;
        let html = handle.render(cx);

        assert!(html.contains("Airport Transfer"), "{html}");
        assert!(html.contains("×2 per trip"), "{html}");
        assert!(html.contains("$200.00"), "{html}");
        assert!(html.contains(r#"id="breakdown-addons-subtotal""#), "{html}");
        assert!(html.contains("Private Chef"), "{html}");
        assert!(html.contains("Quote on request"), "{html}");
        assert!(html.contains("breakdown-promo"), "{html}");
        assert!(html.contains("$40.50"), "{html}");
        assert!(html.contains("$165.00"), "{html}");
        assert!(html.contains("USD $1,505.50"), "{html}");
        Ok(())
    }
}
