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
    view::{View, component, view},
};
use uuid::Uuid;
use web_client::{client::UserCallError, get_api_client};
pub use web_ui_common::components::domain::price_breakdown::{
    NoQuote, PriceBreakdown, breakdown, item_amount, price_breakdown, total_amount,
};

use crate::addons::addon_error_message;
use crate::l10n::promo_refusal_text;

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
        .map_err(|e| NoQuote::from_error(cx, &e, &listing_id))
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
        .map_err(|e| quote_error_to_no_quote(cx, &e, &request.listing_id))?;
    let refusal = quote.promo_refusal.as_ref().map(|refusal| {
        PromoRefusal::from_code(&refusal.code).map_or_else(
            || crate::l10n::error_text(cx, Some(&refusal.code), &refusal.message),
            |known| promo_refusal_text(cx, known),
        )
    });
    let mut guest_quote = GuestStayQuote::from(&quote);
    guest_quote.pending_quote_addons = pending_quote_addons;
    Ok((guest_quote, refusal))
}

fn quote_error_to_no_quote(cx: &Cx, err: &UserCallError, listing_id: &Uuid) -> NoQuote {
    match err {
        UserCallError::Api(rejection) => {
            if let Some(msg) = addon_error_message(cx, &rejection.code) {
                tracing::info!(%listing_id, code = %rejection.code, "stay quote rejected for add-on validation");
                NoQuote::Refused(msg)
            } else {
                let text = format!(
                    r#"{{"code":"{}","message":"{}"}}"#,
                    rejection.code, rejection.message
                );
                NoQuote::from_error(cx, &text, listing_id)
            }
        }
        other => NoQuote::from_error(cx, other, listing_id),
    }
}

/// The stay price breakdown with itemized add-on lines, their subtotal and
/// any add-ons awaiting the host's quote (the shared [`price_breakdown`]).
#[component]
pub async fn guest_price_breakdown(
    cx: &Cx,
    /// The quoted stay and add-on figures.
    quote: GuestStayQuote,
) -> Result<impl View> {
    let _ = cx;
    Ok(view! {
        price_breakdown(
            quote: quote.breakdown,
            addons: quote.addons,
            addons_subtotal: quote.addons_subtotal,
            pending_addons: quote.pending_quote_addons
        )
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
            early_bird: None,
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
        let refused = NoQuote::from_error(&crate::l10n::test_cx("en"), &short, &id);
        assert_eq!(
            refused,
            NoQuote::Refused("These dates need a stay of at least 5 nights.".to_string())
        );
        assert!(
            !refused
                .message(&crate::l10n::test_cx("en"))
                .contains("try again")
        );

        let down = NoQuote::from_error(
            &crate::l10n::test_cx("en"),
            &anyhow::anyhow!("Failed to connect to booking service"),
            &id,
        );
        assert_eq!(down, NoQuote::Failed);
        assert!(
            down.message(&crate::l10n::test_cx("en"))
                .contains("try again")
        );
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
    fn the_early_bird_reaches_the_breakdown_only_when_it_took_something_off() {
        let with = breakdown(&StayQuoteResponse {
            early_bird: Some(common::models::StayQuoteEarlyBird {
                percent: dec!(10),
                amount: dec!(90),
            }),
            ..quote()
        });
        assert_eq!(with.early_bird_percent, Some(dec!(10)));
        assert_eq!(with.early_bird_discount, Some(dec!(90)));

        let zero = breakdown(&StayQuoteResponse {
            early_bird: Some(common::models::StayQuoteEarlyBird {
                percent: dec!(10),
                amount: Decimal::ZERO,
            }),
            ..quote()
        });
        assert_eq!(zero.early_bird_discount, None);

        // A request's price carries its snapshot's early bird.
        let request_price = common::booking_request::PriceBreakdown {
            currency: "USD".to_string(),
            nights: 7,
            nightly_rate: dec!(100),
            subtotal: dec!(700),
            stay_discount: Decimal::ZERO,
            promo_discount: Decimal::ZERO,
            early_bird_percent: Some(dec!(10)),
            early_bird_discount: dec!(70),
            cleaning_fee: Decimal::ZERO,
            addons_subtotal: Decimal::ZERO,
            addons: Vec::new(),
            tax: dec!(94.50),
            platform_fee: Decimal::ZERO,
            damage_deposit: Decimal::ZERO,
            total: dec!(724.50),
        };
        let shown = GuestStayQuote::from(&request_price).breakdown;
        assert_eq!(shown.early_bird_percent, Some(dec!(10)));
        assert_eq!(shown.early_bird_discount, Some(dec!(70)));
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

        let cx = &crate::l10n::test_cx("en");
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
        assert!(html.contains("US$1,505.50"), "{html}");
        Ok(())
    }
}
