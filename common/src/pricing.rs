use crate::addon::{AddonLineCalculation, round_currency};
use crate::early_bird::{
    AppliedEarlyBird, EarlyBirdError, EarlyBirdRule, EarlyBirdStay, EarlyBirdTerms,
};
use crate::models::{DynamicPricingQuote, FeeItem, NightlyRateBreakdown, PriceOverride};
use crate::promo::PromoTerms;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use thiserror::Error;

/// Why a stay can't be priced.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PricingError {
    /// Check-out isn't after check-in.
    #[error("Invalid date range: check-out must be after check-in")]
    InvalidDateRange,

    #[error("Minimum night stay requirement not met: required {required}, requested {provided}")]
    /// The stay is shorter than the minimum.
    MinNightsNotMet {
        /// The minimum that applies.
        required: i32,
        /// The nights asked for.
        provided: i32,
    },

    /// The early-bird step failed: saved terms are corrupt, or the amounts
    /// overflowed. A server-side failure, never answered with "no discount".
    #[error("Early-bird discount could not be priced: {0}")]
    EarlyBird(EarlyBirdError),
}

impl PricingError {
    /// The machine-readable error code an API returns for this refusal.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidDateRange => "INVALID_STAY_DATES",
            Self::MinNightsNotMet { .. } => MINIMUM_STAY_NOT_MET,
            Self::EarlyBird(_) => "EARLY_BIRD_PRICING_FAILED",
        }
    }

    /// The message a guest sees.
    pub fn message(&self) -> String {
        match self {
            Self::InvalidDateRange => {
                crate::availability::StayInputError::CheckOutNotAfterCheckIn.message()
            }
            Self::MinNightsNotMet { required, .. } => {
                format!("These dates need a stay of at least {required} nights.")
            }
            Self::EarlyBird(_) => "This stay can't be priced right now.".to_string(),
        }
    }
}

/// The code for a stay shorter than the minimum for its dates.
pub const MINIMUM_STAY_NOT_MET: &str = "MINIMUM_STAY_NOT_MET";

/// Adds up a stay's nightly rates, applying overrides and checking the minimum stay.
pub fn calculate_dynamic_quote(
    base_nightly_rate: Decimal,
    base_min_nights: i32,
    overrides: &[PriceOverride],
    check_in: NaiveDate,
    check_out: NaiveDate,
) -> Result<DynamicPricingQuote, PricingError> {
    if check_out <= check_in {
        return Err(PricingError::InvalidDateRange);
    }

    let total_nights = (check_out - check_in).num_days() as i32;
    let mut nightly_breakdown = Vec::with_capacity(total_nights as usize);
    let mut subtotal = Decimal::ZERO;
    let mut required_min_nights = base_min_nights;

    let mut current_date = check_in;
    while current_date < check_out {
        let active_override = overrides
            .iter()
            .find(|o| current_date >= o.start_date && current_date < o.end_date);

        let (night_rate, is_override) = match active_override {
            Some(ovr) => {
                if ovr.min_nights > required_min_nights {
                    required_min_nights = ovr.min_nights;
                }
                (ovr.nightly_rate, true)
            }
            None => (base_nightly_rate, false),
        };

        subtotal += night_rate;
        nightly_breakdown.push(NightlyRateBreakdown {
            date: current_date,
            rate: night_rate,
            is_override,
        });

        current_date += chrono::Duration::days(1);
    }

    if total_nights < required_min_nights {
        return Err(PricingError::MinNightsNotMet {
            required: required_min_nights,
            provided: total_nights,
        });
    }

    let effective_daily_rate = subtotal / Decimal::from(total_nights);

    Ok(DynamicPricingQuote {
        nightly_breakdown,
        subtotal,
        effective_daily_rate,
        required_min_nights,
    })
}

/// Marker state for initial base rate calculation.
pub struct BaseRate;
/// Marker state after applying weekly or monthly stay discounts.
pub struct Discounted;
/// Marker state after the early-bird step, which every pricing path must pass
/// through before the promo step (#146). A promo can't be applied without it:
///
/// ```compile_fail
/// use common::pricing::BookingCalculator;
/// use rust_decimal::Decimal;
/// let _ = BookingCalculator::with_subtotal(Decimal::ONE, 1, Decimal::ONE)
///     .apply_discounts(None, None)
///     .apply_promo(None);
/// ```
pub struct EarlyBirdApplied;
/// Marker state after the promo step, which every pricing path must pass through.
pub struct PromoApplied;
/// Marker state after applying statutory taxes.
pub struct Taxed;

/// Type-state calculator for booking accommodation, extra-guest fees, discounts, taxes, and fees.
pub struct BookingCalculator<State> {
    /// Effective nightly base rate in checkout currency.
    pub actual_daily_rate: Decimal,
    /// Number of nights in the reservation.
    pub total_days: i32,
    /// Number of extra guests above `guests_included`.
    pub extra_guests: i32,
    /// Per-night fee per extra guest in checkout currency.
    pub extra_guest_fee_per_night: Decimal,
    /// Total extra-guest fee across all nights (`extra_guests * extra_guest_fee_per_night * total_days`).
    pub extra_guest_fee_total: Decimal,
    /// Gross accommodation subtotal before discounts (includes seasonal nights + `extra_guest_fee_total`).
    pub sub_total_price: Decimal,
    /// Discount amount subtracted for weekly/monthly stays.
    pub discount_value: Option<Decimal>,
    /// Early-bird discount taken from the stay, after weekly or monthly
    /// discounts and before any promo (#146).
    pub early_bird_discount: Decimal,
    /// The early-bird rule applied, if any.
    pub early_bird: Option<EarlyBirdTerms>,
    /// Net accommodation subtotal after every discount: `discount_value`,
    /// `early_bird_discount` and `promo_stay_discount`.
    pub discounted_subtotal: Decimal,
    /// One-time host cleaning fee, before any promo.
    pub cleaning_fee: Decimal,
    /// Cleaning fee after subtracting `promo_cleaning_discount`.
    pub cleaning_net: Decimal,
    /// Promo discount taken from the stay.
    pub promo_stay_discount: Decimal,
    /// Promo discount taken from the cleaning fee.
    pub promo_cleaning_discount: Decimal,
    /// Refundable security damage deposit.
    pub damage_deposit: Decimal,
    /// Guest platform service fee (5% of `discounted_subtotal`).
    pub platform_fee: Decimal,
    /// Statutory tax rate (e.g., `0.15` for 15% GCT).
    pub tax_rate: Decimal,
    /// Computed statutory tax amount.
    pub tax_value: Option<Decimal>,
    /// Selected add-on service line calculations in checkout currency.
    pub addons: Vec<AddonLineCalculation>,
    /// Pre-tax subtotal across all add-on lines (`Σ line_subtotal`).
    pub addons_subtotal: Decimal,
    /// Pre-tax subtotal across taxable add-on lines.
    pub taxable_addons_subtotal: Decimal,
    /// Total statutory tax across all taxable add-on lines after remainder reconciliation.
    pub addons_tax: Decimal,
    /// Itemized fee breakdown for receipts and UI display.
    pub fee_breakdown: Vec<FeeItem>,
    /// Final guest total price (`discounted_subtotal + cleaning_net + addons_subtotal + tax_value + platform_fee + damage_deposit`).
    pub total_price: Decimal,
    /// Current type-state marker.
    pub state: State,
}

impl<State> BookingCalculator<State> {
    fn with_state<NextState>(self, state: NextState) -> BookingCalculator<NextState> {
        BookingCalculator {
            actual_daily_rate: self.actual_daily_rate,
            total_days: self.total_days,
            extra_guests: self.extra_guests,
            extra_guest_fee_per_night: self.extra_guest_fee_per_night,
            extra_guest_fee_total: self.extra_guest_fee_total,
            sub_total_price: self.sub_total_price,
            discount_value: self.discount_value,
            early_bird_discount: self.early_bird_discount,
            early_bird: self.early_bird,
            discounted_subtotal: self.discounted_subtotal,
            cleaning_fee: self.cleaning_fee,
            cleaning_net: self.cleaning_net,
            promo_stay_discount: self.promo_stay_discount,
            promo_cleaning_discount: self.promo_cleaning_discount,
            damage_deposit: self.damage_deposit,
            platform_fee: self.platform_fee,
            tax_rate: self.tax_rate,
            tax_value: self.tax_value,
            addons: self.addons,
            addons_subtotal: self.addons_subtotal,
            taxable_addons_subtotal: self.taxable_addons_subtotal,
            addons_tax: self.addons_tax,
            fee_breakdown: self.fee_breakdown,
            total_price: self.total_price,
            state,
        }
    }

    fn attach_addons_inner(&mut self, addons: Vec<AddonLineCalculation>) {
        let (addons_subtotal, taxable_addons_subtotal) = summarize_addons(&addons);
        self.addons = addons;
        self.addons_subtotal = addons_subtotal;
        self.taxable_addons_subtotal = taxable_addons_subtotal;
    }
}

impl BookingCalculator<BaseRate> {
    /// Initializes a calculator from a flat nightly rate and stay duration.
    pub fn new(actual_daily_rate: Decimal, total_days: i32) -> Self {
        let sub_total_price = actual_daily_rate * Decimal::from(total_days.max(0));
        Self::with_subtotal(actual_daily_rate, total_days, sub_total_price)
    }

    /// Initializes a calculator with a pre-computed dynamic seasonal subtotal.
    pub fn with_subtotal(
        actual_daily_rate: Decimal,
        total_days: i32,
        sub_total_price: Decimal,
    ) -> Self {
        Self {
            actual_daily_rate,
            total_days,
            extra_guests: 0,
            extra_guest_fee_per_night: Decimal::ZERO,
            extra_guest_fee_total: Decimal::ZERO,
            sub_total_price,
            discount_value: None,
            early_bird_discount: Decimal::ZERO,
            early_bird: None,
            discounted_subtotal: sub_total_price,
            cleaning_fee: Decimal::ZERO,
            cleaning_net: Decimal::ZERO,
            promo_stay_discount: Decimal::ZERO,
            promo_cleaning_discount: Decimal::ZERO,
            damage_deposit: Decimal::ZERO,
            platform_fee: Decimal::ZERO,
            tax_rate: Decimal::ZERO,
            tax_value: None,
            addons: Vec::new(),
            addons_subtotal: Decimal::ZERO,
            taxable_addons_subtotal: Decimal::ZERO,
            addons_tax: Decimal::ZERO,
            fee_breakdown: Vec::new(),
            total_price: Decimal::ZERO,
            state: BaseRate,
        }
    }

    /// Adds extra-guest charges (`max(0, number_of_persons - guests_included) * extra_guest_fee_per_night * total_days`)
    /// to `sub_total_price` prior to discount calculation so that weekly and monthly discounts
    /// apply to the overall stay subtotal.
    pub fn with_extra_guests(
        mut self,
        number_of_persons: i32,
        guests_included: i32,
        extra_guest_fee_per_night: Decimal,
    ) -> Self {
        let extra_guests = (number_of_persons - guests_included.max(1)).max(0);
        let fee_per_night = extra_guest_fee_per_night.max(Decimal::ZERO).round_dp(2);
        let days = Decimal::from(self.total_days.max(0));
        let extra_guest_fee_total =
            (Decimal::from(extra_guests) * fee_per_night * days).round_dp(2);

        self.extra_guests = extra_guests;
        self.extra_guest_fee_per_night = fee_per_night;
        self.extra_guest_fee_total = extra_guest_fee_total;
        self.sub_total_price += extra_guest_fee_total;
        self.discounted_subtotal = self.sub_total_price;
        self
    }

    /// Applies monthly (`>= 28` nights) or weekly (`>= 7` nights) percentage discounts
    /// to the overall stay `sub_total_price` (including any extra-guest fees).
    pub fn apply_discounts(
        mut self,
        monthly_pct: Option<Decimal>,
        weekly_pct: Option<Decimal>,
    ) -> BookingCalculator<Discounted> {
        if let (Some(pct), true) = (monthly_pct, self.total_days >= 28) {
            let discount = (self.sub_total_price * (pct / Decimal::new(100, 0))).round_dp(2);
            self.discount_value = Some(discount);
            self.discounted_subtotal = self.sub_total_price - discount;
        } else if let (Some(pct), true) = (weekly_pct, self.total_days >= 7) {
            let discount = (self.sub_total_price * (pct / Decimal::new(100, 0))).round_dp(2);
            self.discount_value = Some(discount);
            self.discounted_subtotal = self.sub_total_price - discount;
        }

        self.with_state(Discounted)
    }
}

/// The stages at which fees and add-ons may be attached: before and after the
/// early-bird step, never after the promo.
mod fee_stage {
    /// Sealed marker for [`super::Discounted`] and [`super::EarlyBirdApplied`].
    pub trait FeeStage {}
    impl FeeStage for super::Discounted {}
    impl FeeStage for super::EarlyBirdApplied {}
}

impl<S: fee_stage::FeeStage> BookingCalculator<S> {
    /// Configures host cleaning fee and security damage deposit.
    pub fn with_fees(
        mut self,
        cleaning_fee: Option<Decimal>,
        damage_deposit: Option<Decimal>,
    ) -> Self {
        self.cleaning_fee = cleaning_fee.unwrap_or(Decimal::ZERO).max(Decimal::ZERO);
        self.cleaning_net = self.cleaning_fee;
        self.damage_deposit = damage_deposit.unwrap_or(Decimal::ZERO).max(Decimal::ZERO);
        self
    }

    /// Attaches itemized add-on lines to the booking calculation.
    ///
    /// Add-ons are excluded from early-bird and promo discounts and from the
    /// 5% guest platform fee, and are taxed according to each line's
    /// `is_taxable`.
    pub fn with_addons(mut self, addons: Vec<AddonLineCalculation>) -> Self {
        self.attach_addons_inner(addons);
        self
    }
}

impl BookingCalculator<Discounted> {
    /// Takes the early-bird discount off the stay, after weekly or monthly
    /// discounts (#146). Pass `None` when no rule applies. The amount comes
    /// from [`crate::early_bird::select`] or [`crate::early_bird::reapply`].
    pub fn apply_early_bird(
        mut self,
        applied: Option<AppliedEarlyBird>,
    ) -> BookingCalculator<EarlyBirdApplied> {
        if let Some(applied) = applied {
            let amount = applied
                .amount
                .clamp(Decimal::ZERO, self.discounted_subtotal);
            self.early_bird_discount = amount;
            self.discounted_subtotal -= amount;
            self.early_bird = Some(applied.terms);
        }
        self.with_state(EarlyBirdApplied)
    }
}

impl BookingCalculator<EarlyBirdApplied> {
    /// Replaces the whole accommodation subtotal (seasonal nights, extra-guest
    /// fees, any weekly or monthly discount and any early bird) with a host's
    /// custom quote, already in the payment currency. Cleaning fee and deposit
    /// are kept, and the promo, tax and platform-fee steps that follow
    /// recalculate from it.
    ///
    /// The nightly rate becomes the total spread over the nights, for display.
    pub fn with_custom_stay_price(mut self, stay_total: Decimal) -> Self {
        let stay_total = stay_total.round_dp(2);
        self.actual_daily_rate = if self.total_days > 0 {
            (stay_total / Decimal::from(self.total_days)).round_dp(2)
        } else {
            stay_total
        };
        self.extra_guests = 0;
        self.extra_guest_fee_per_night = Decimal::ZERO;
        self.extra_guest_fee_total = Decimal::ZERO;
        self.sub_total_price = stay_total;
        self.discount_value = None;
        self.early_bird_discount = Decimal::ZERO;
        self.early_bird = None;
        self.discounted_subtotal = stay_total;
        self
    }

    /// Applies a promo code's discount, after the weekly or monthly and
    /// early-bird discounts and before tax. Pass `None` for a booking with no
    /// code. Whether the code may be used is checked before this step, by the
    /// rules in [`crate::promo`].
    pub fn apply_promo(mut self, terms: Option<&PromoTerms>) -> BookingCalculator<PromoApplied> {
        if let Some(terms) = terms {
            let (stay, cleaning) = terms.discounts(self.discounted_subtotal, self.cleaning_fee);
            self.promo_stay_discount = stay;
            self.promo_cleaning_discount = cleaning;
            self.discounted_subtotal -= stay;
            self.cleaning_net = self.cleaning_fee - cleaning;
        }

        self.with_state(PromoApplied)
    }
}

impl BookingCalculator<PromoApplied> {
    /// Attaches itemized add-on lines to the booking calculation prior to tax.
    ///
    /// Add-ons are excluded from promo discounts and from the 5% guest platform
    /// fee, and are taxed according to each line's `is_taxable`.
    pub fn with_addons(mut self, addons: Vec<AddonLineCalculation>) -> Self {
        self.attach_addons_inner(addons);
        self
    }

    /// Computes statutory tax on the taxable base
    /// (`discounted_subtotal + cleaning_net + taxable_addons_subtotal`) and
    /// reconciles per-line `line_tax` values on any attached add-ons.
    pub fn apply_taxes(mut self, tax_rate: Decimal) -> BookingCalculator<Taxed> {
        let stay_and_cleaning_base = self.discounted_subtotal + self.cleaning_net;
        let stay_and_cleaning_tax = round_currency(stay_and_cleaning_base * tax_rate);

        let (addons_subtotal, taxable_addons_subtotal) = summarize_addons(&self.addons);
        let total_tax =
            round_currency((stay_and_cleaning_base + taxable_addons_subtotal) * tax_rate);
        let addons_tax = reconcile_addon_line_taxes(
            &mut self.addons,
            tax_rate,
            total_tax - stay_and_cleaning_tax,
        );

        self.addons_subtotal = addons_subtotal;
        self.taxable_addons_subtotal = taxable_addons_subtotal;
        self.addons_tax = addons_tax;
        self.tax_rate = tax_rate;
        self.tax_value = Some(total_tax);

        self.with_state(Taxed)
    }

    /// Attaches add-on lines and computes statutory tax with per-line tax
    /// reconciliation in a single step.
    pub fn apply_taxes_with_addons(
        self,
        tax_rate: Decimal,
        addons: Vec<AddonLineCalculation>,
    ) -> BookingCalculator<Taxed> {
        self.with_addons(addons).apply_taxes(tax_rate)
    }
}

impl BookingCalculator<Taxed> {
    /// Finalizes the calculation by computing the 5% platform fee (on
    /// `discounted_subtotal` only, excluding add-ons) and total price.
    pub fn finalize(mut self) -> Self {
        let platform_fee = (self.discounted_subtotal * Decimal::new(5, 2)).round_dp(2);
        self.platform_fee = platform_fee;

        if self.cleaning_fee > Decimal::ZERO {
            self.fee_breakdown.push(FeeItem {
                name: "Cleaning Fee".to_string(),
                amount: self.cleaning_fee,
            });
        }
        if self.damage_deposit > Decimal::ZERO {
            self.fee_breakdown.push(FeeItem {
                name: "Damage Deposit".to_string(),
                amount: self.damage_deposit,
            });
        }
        self.fee_breakdown.push(FeeItem {
            name: "Platform Fee".to_string(),
            amount: platform_fee,
        });

        let taxable_base = self.discounted_subtotal + self.cleaning_net;
        self.total_price = taxable_base
            + self.addons_subtotal
            + self.tax_value.unwrap_or(Decimal::ZERO)
            + platform_fee
            + self.damage_deposit;

        self
    }
}

fn summarize_addons(addons: &[AddonLineCalculation]) -> (Decimal, Decimal) {
    let mut addons_subtotal = Decimal::ZERO;
    let mut taxable_addons_subtotal = Decimal::ZERO;
    for line in addons {
        addons_subtotal += line.line_subtotal;
        if line.is_taxable {
            taxable_addons_subtotal += line.line_subtotal;
        }
    }
    (addons_subtotal, taxable_addons_subtotal)
}

/// Computes each add-on line's rounded statutory tax and allocates any 1-cent
/// rounding difference vs. `expected_addons_tax` onto the last taxable line
/// (spilling backward only if needed to keep every `line_tax >= 0`).
fn reconcile_addon_line_taxes(
    addons: &mut [AddonLineCalculation],
    tax_rate: Decimal,
    expected_addons_tax: Decimal,
) -> Decimal {
    let mut sum_line_tax = Decimal::ZERO;
    for line in addons.iter_mut() {
        line.line_tax = if line.is_taxable {
            round_currency(line.line_subtotal * tax_rate)
        } else {
            Decimal::ZERO
        };
        sum_line_tax += line.line_tax;
    }

    let mut remainder = expected_addons_tax - sum_line_tax;
    if remainder != Decimal::ZERO {
        for line in addons.iter_mut().rev().filter(|l| l.is_taxable) {
            if remainder > Decimal::ZERO || line.line_tax + remainder >= Decimal::ZERO {
                line.line_tax += remainder;
                break;
            }
            if line.line_tax > Decimal::ZERO {
                remainder += line.line_tax;
                line.line_tax = Decimal::ZERO;
            }
        }
    }

    addons
        .iter()
        .fold(Decimal::ZERO, |acc, line| acc + line.line_tax)
}

/// Largest amount the booking table's `NUMERIC(10,2)` money columns can hold.
const MAX_STORED_AMOUNT: Decimal = Decimal::from_parts(1_410_065_407, 2, 0, false, 2);

/// Whether every amount of a priced stay fits the booking's money columns.
pub fn fits_booking_columns(calculator: &BookingCalculator<Taxed>) -> bool {
    [
        calculator.sub_total_price,
        calculator.discount_value.unwrap_or(Decimal::ZERO),
        calculator.early_bird_discount,
        calculator.promo_stay_discount,
        calculator.promo_cleaning_discount,
        calculator.tax_value.unwrap_or(Decimal::ZERO),
        calculator.cleaning_fee,
        calculator.addons_subtotal,
        calculator.taxable_addons_subtotal,
        calculator.damage_deposit,
        calculator.platform_fee,
        calculator.total_price,
    ]
    .iter()
    .all(|amount| *amount <= MAX_STORED_AMOUNT)
}

/// Everything needed to price a stay. Amounts are in the listing's base currency.
pub struct StayPricingInput<'a> {
    /// The listing's nightly rate.
    pub base_nightly_rate: Decimal,
    /// The listing's minimum stay.
    pub minimum_stay: i32,
    /// Overrides touching the stay.
    pub overrides: &'a [PriceOverride],
    /// Listing currency to payment currency.
    pub rate: Decimal,
    /// First night.
    pub check_in: NaiveDate,
    /// Departure date.
    pub check_out: NaiveDate,
    /// Guests staying.
    pub number_of_persons: i32,
    /// Guests the nightly rate covers.
    pub guests_included: i32,
    /// Fee per extra guest per night.
    pub extra_guest_fee: Decimal,
    /// One-time cleaning fee.
    pub cleaning_fee: Decimal,
    /// Refundable damage deposit.
    pub damage_deposit: Decimal,
    /// Discount percentage for stays of 7 nights or more.
    pub weekly_discount_percentage: Option<Decimal>,
    /// Discount percentage for stays of 28 nights or more.
    pub monthly_discount_percentage: Option<Decimal>,
    /// How the early-bird step is decided for this stay (#146).
    pub early_bird: EarlyBirdInput<'a>,
}

/// How a stay's early-bird discount is decided.
#[derive(Debug, Clone, Copy)]
pub enum EarlyBirdInput<'a> {
    /// No early bird: a custom price, or a path without rules.
    NotApplicable,
    /// Match the offered `rules` for a stay booked on `booked_on` (Jamaica).
    Match {
        /// The listing's offered rules.
        rules: &'a [EarlyBirdRule],
        /// The date the stay is booked.
        booked_on: NaiveDate,
    },
    /// Re-apply a booking's saved terms to the same dates (spec D2).
    Reapply(&'a EarlyBirdTerms),
}

/// A stay priced up to the promo step, with the nights the early-bird step saw.
pub struct PricedBeforePromo {
    /// The calculation so far.
    pub calculator: BookingCalculator<EarlyBirdApplied>,
    /// The stay as the early-bird step sees it, for re-checking the match later
    /// (a hold re-runs it under the listing lock, spec D11).
    pub early_bird_stay: EarlyBirdStay,
}

/// [`price_before_promo`], also returning the [`EarlyBirdStay`] it matched on.
pub fn price_before_promo_detailed(
    input: StayPricingInput<'_>,
) -> Result<PricedBeforePromo, PricingError> {
    price_stay_before_promo(input)
}

/// Converts and prices a stay up to the promo step, including the early bird.
/// Quotes, holds, search totals, changes and staff edits all start here, so
/// they can't disagree.
///
/// The nightly rate always rounds to 2 places. Other amounts are left as they
/// are at a rate of 1, and round otherwise.
pub fn price_before_promo(
    input: StayPricingInput<'_>,
) -> Result<BookingCalculator<EarlyBirdApplied>, PricingError> {
    price_stay_before_promo(input).map(|priced| priced.calculator)
}

fn price_stay_before_promo(input: StayPricingInput<'_>) -> Result<PricedBeforePromo, PricingError> {
    let total_days = i32::try_from((input.check_out - input.check_in).num_days())
        .map_err(|_| PricingError::InvalidDateRange)?;
    let convert = |amount: Decimal| {
        if input.rate == Decimal::ONE {
            amount
        } else {
            (amount * input.rate).round_dp(2)
        }
    };
    let base_nightly_rate = (input.base_nightly_rate * input.rate).round_dp(2);
    let converted_overrides: Vec<PriceOverride> = input
        .overrides
        .iter()
        .cloned()
        .map(|mut ovr| {
            ovr.nightly_rate = convert(ovr.nightly_rate);
            ovr
        })
        .collect();

    let dynamic_quote = calculate_dynamic_quote(
        base_nightly_rate,
        input.minimum_stay,
        &converted_overrides,
        input.check_in,
        input.check_out,
    )?;

    let discounted = BookingCalculator::with_subtotal(
        dynamic_quote.effective_daily_rate,
        total_days,
        dynamic_quote.subtotal,
    )
    .with_extra_guests(
        input.number_of_persons,
        input.guests_included,
        convert(input.extra_guest_fee),
    )
    .apply_discounts(
        input.monthly_discount_percentage,
        input.weekly_discount_percentage,
    );
    let stay = early_bird_stay(&discounted, &dynamic_quote, input.check_in);
    let applied = match input.early_bird {
        EarlyBirdInput::NotApplicable => None,
        EarlyBirdInput::Match { rules, booked_on } => {
            crate::early_bird::select(rules, &stay, booked_on).map_err(PricingError::EarlyBird)?
        }
        EarlyBirdInput::Reapply(terms) => {
            Some(crate::early_bird::reapply(terms, &stay).map_err(PricingError::EarlyBird)?)
        }
    };
    let calculator = discounted.apply_early_bird(applied).with_fees(
        Some(convert(input.cleaning_fee)),
        Some(convert(input.damage_deposit)),
    );
    Ok(PricedBeforePromo {
        calculator,
        early_bird_stay: stay,
    })
}

/// The stay as the early-bird step sees it: each night's converted rate plus
/// its extra-guest fees, the subtotal `S`, and `A` after weekly or monthly.
pub fn early_bird_stay(
    discounted: &BookingCalculator<Discounted>,
    quote: &DynamicPricingQuote,
    check_in: NaiveDate,
) -> EarlyBirdStay {
    let extra_per_night =
        Decimal::from(discounted.extra_guests) * discounted.extra_guest_fee_per_night;
    let nights = quote
        .nightly_breakdown
        .iter()
        .map(|night| (night.date, night.rate + extra_per_night))
        .collect();
    EarlyBirdStay::new(
        check_in,
        nights,
        discounted.sub_total_price,
        discounted.discounted_subtotal,
    )
}

/// Converts a host's custom stay price from the listing's base currency into
/// the payment currency at `rate`, rounded to 2 places like every converted
/// amount.
pub fn custom_stay_total(base_price: Decimal, rate: Decimal) -> Decimal {
    (base_price * rate).round_dp(2)
}

/// Computes a host's gross payout in the host's currency, covering net
/// accommodation, net cleaning fee, and add-on services subtotal.
///
/// The refundable deposit, GCT, and the guest platform fee are never part of
/// the host's gross payout.
pub fn host_gross_with_addons(
    accommodation_net: Decimal,
    cleaning_net: Decimal,
    addons_subtotal: Decimal,
    rate: Decimal,
) -> Decimal {
    ((accommodation_net + cleaning_net + addons_subtotal) * rate).round_dp(2)
}

/// The one formula for a host's gross payout, in the host's currency. It covers
/// the net accommodation and the net cleaning fee (delegating to
/// [`host_gross_with_addons`] with zero add-ons). The refundable deposit, GCT
/// and the guest platform fee are never part of it.
pub fn host_gross(accommodation_net: Decimal, cleaning_net: Decimal, rate: Decimal) -> Decimal {
    host_gross_with_addons(accommodation_net, cleaning_net, Decimal::ZERO, rate)
}

/// Calculates host platform commission fee and net payout amount using Banker's rounding.
/// Formula:
/// fee_amount = (gross_amount * platform_fee_pct).round_dp(2)
/// net_payout = max(0, gross_amount - fee_amount - tax_withheld)
pub fn calculate_host_payout(
    gross_amount: Decimal,
    platform_fee_pct: Decimal,
    tax_withheld: Decimal,
) -> (Decimal, Decimal) {
    let fee_amount = (gross_amount * platform_fee_pct).round_dp(2);
    let net_payout = (gross_amount - fee_amount - tax_withheld).max(Decimal::ZERO);
    (fee_amount, net_payout)
}

/// Domain validation error when evaluating a proposed reservation change.
#[derive(Debug, Error, PartialEq, Eq, Clone)]
pub enum ReservationChangeValidationError {
    /// Neither dates nor guest count were modified from the current booking.
    #[error("At least one reservation term (dates or guest count) must change")]
    NoMaterialChange,

    /// Check-out date is on or before check-in date.
    #[error("Invalid date range: check-out must be after check-in")]
    InvalidDateRange,

    /// Attempted to modify a reservation whose stay has already ended.
    #[error("Reservation cannot be modified after check-out date has arrived")]
    StayAlreadyEnded,

    /// Attempted to modify check-in date on or after the current or proposed check-in date.
    #[error("Check-in date cannot be modified once check-in has arrived")]
    CheckInAlreadyArrived,

    /// Attempted to set check-out date to today or a past date.
    #[error("Proposed check-out date must be in the future")]
    CheckOutNotInFuture,

    /// Party size or adult count is invalid or exceeds listing capacity.
    #[error("Guest count must be between 1 and {max_guests} with at least 1 adult")]
    InvalidGuestCount {
        /// Maximum allowed guests on the listing.
        max_guests: i32,
    },
}

/// Validates proposed reservation date changes against `America/Jamaica` (`today_jm`)
/// pre-stay and mid-stay rules, returning the auto-expiry cutoff date (`expires_at_date`).
pub fn validate_reservation_change_dates(
    current_from: NaiveDate,
    current_to: NaiveDate,
    proposed_from: NaiveDate,
    proposed_to: NaiveDate,
    today_jm: NaiveDate,
) -> Result<NaiveDate, ReservationChangeValidationError> {
    if current_to <= today_jm {
        return Err(ReservationChangeValidationError::StayAlreadyEnded);
    }
    if proposed_to <= proposed_from {
        return Err(ReservationChangeValidationError::InvalidDateRange);
    }
    if proposed_from != current_from && (current_from <= today_jm || proposed_from <= today_jm) {
        return Err(ReservationChangeValidationError::CheckInAlreadyArrived);
    }
    if proposed_to != current_to && proposed_to <= today_jm {
        return Err(ReservationChangeValidationError::CheckOutNotInFuture);
    }

    let expires_at_date = if proposed_from != current_from {
        current_from.min(proposed_from)
    } else {
        current_to.min(proposed_to)
    };

    Ok(expires_at_date)
}

#[cfg(test)]
mod promo_tests {
    use super::*;
    use crate::promo::{PromoDiscountType, PromoScope};
    use rust_decimal_macros::dec;

    fn terms(discount_type: PromoDiscountType, value: Decimal, scope: PromoScope) -> PromoTerms {
        PromoTerms {
            code: "SUMMER".to_string(),
            discount_type,
            discount_value: value,
            scope,
            currency: None,
            exchange_rate: Decimal::ONE,
            min_nights: None,
            min_booking_value: None,
            stay_from: None,
            stay_to: None,
        }
    }

    /// `S` 1,000 with a 100 weekly discount, 100 cleaning and 200 deposit, at 15% GCT.
    fn priced(promo: Option<&PromoTerms>, cleaning: Decimal) -> BookingCalculator<Taxed> {
        BookingCalculator::with_subtotal(dec!(142.86), 7, dec!(1000))
            .apply_discounts(None, Some(dec!(10)))
            .with_fees(Some(cleaning), Some(dec!(200)))
            .apply_early_bird(None)
            .apply_promo(promo)
            .apply_taxes(dec!(0.15))
            .finalize()
    }

    #[test]
    fn matches_the_worked_example_exactly() {
        let promo = terms(
            PromoDiscountType::Percentage,
            dec!(10),
            PromoScope::StayAndCleaning,
        );
        let c = priced(Some(&promo), dec!(100));

        assert_eq!(c.discount_value, Some(dec!(100.00)));
        assert_eq!(c.promo_stay_discount, dec!(90.00));
        assert_eq!(c.promo_cleaning_discount, dec!(10.00));
        assert_eq!(c.discounted_subtotal, dec!(810.00));
        assert_eq!(c.cleaning_fee, dec!(100));
        assert_eq!(c.cleaning_net, dec!(90.00));
        assert_eq!(c.tax_value, Some(dec!(135.00)));
        assert_eq!(c.platform_fee, dec!(40.50));
        assert_eq!(c.damage_deposit, dec!(200));
        assert_eq!(c.total_price, dec!(1275.50));
        assert_eq!(
            host_gross(c.discounted_subtotal, c.cleaning_net, Decimal::ONE),
            dec!(900.00)
        );
    }

    #[test]
    fn no_promo_prices_as_before() {
        let c = priced(None, dec!(100));
        assert_eq!(c.promo_stay_discount, Decimal::ZERO);
        assert_eq!(c.promo_cleaning_discount, Decimal::ZERO);
        assert_eq!(c.cleaning_net, dec!(100));
        assert_eq!(c.discounted_subtotal, dec!(900.00));
        assert_eq!(c.tax_value, Some(dec!(150.00)));
        assert_eq!(c.platform_fee, dec!(45.00));
        assert_eq!(c.total_price, dec!(1395.00));
    }

    #[test]
    fn stay_scope_leaves_the_cleaning_fee_alone() {
        let promo = terms(PromoDiscountType::Percentage, dec!(10), PromoScope::Stay);
        let c = priced(Some(&promo), dec!(100));
        assert_eq!(c.promo_cleaning_discount, Decimal::ZERO);
        assert_eq!(c.cleaning_net, dec!(100));
        assert_eq!(c.tax_value, Some(dec!(136.50)));
        assert_eq!(c.platform_fee, dec!(40.50));
        assert_eq!(c.total_price, dec!(1287.00));
    }

    #[test]
    fn a_fixed_discount_goes_to_the_stay_first_and_is_capped() {
        let over = terms(
            PromoDiscountType::Fixed,
            dec!(950),
            PromoScope::StayAndCleaning,
        );
        let c = priced(Some(&over), dec!(100));
        assert_eq!(c.promo_stay_discount, dec!(900));
        assert_eq!(c.promo_cleaning_discount, dec!(50));
        assert_eq!(c.discounted_subtotal, Decimal::ZERO);
        assert_eq!(c.cleaning_net, dec!(50));

        let huge = terms(PromoDiscountType::Fixed, dec!(99999), PromoScope::Stay);
        let c = priced(Some(&huge), dec!(100));
        assert_eq!(c.promo_stay_discount, dec!(900));
        assert_eq!(c.discounted_subtotal, Decimal::ZERO);
        assert_eq!(c.cleaning_net, dec!(100));
    }

    #[test]
    fn a_full_discount_leaves_only_the_deposit() {
        let all = terms(
            PromoDiscountType::Percentage,
            dec!(100),
            PromoScope::StayAndCleaning,
        );
        let c = priced(Some(&all), dec!(100));
        assert_eq!(c.tax_value, Some(dec!(0.00)));
        assert_eq!(c.platform_fee, dec!(0.00));
        assert_eq!(c.total_price, dec!(200));
    }

    #[test]
    fn stay_and_cleaning_with_no_cleaning_fee_takes_nothing_from_it() {
        let promo = terms(
            PromoDiscountType::Percentage,
            dec!(10),
            PromoScope::StayAndCleaning,
        );
        let c = priced(Some(&promo), Decimal::ZERO);
        assert_eq!(c.promo_cleaning_discount, Decimal::ZERO);
        assert_eq!(c.cleaning_net, Decimal::ZERO);
    }

    #[test]
    fn the_promo_applies_after_the_weekly_discount() {
        let fixed_pct = terms(PromoDiscountType::Percentage, dec!(50), PromoScope::Stay);
        let c = priced(Some(&fixed_pct), dec!(100));
        // 50% of 900, not of the 1,000 before the weekly discount.
        assert_eq!(c.promo_stay_discount, dec!(450.00));
    }
}

#[cfg(test)]
mod host_gross_tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn host_gross_adds_the_cleaning_fee_before_converting_and_rounding_once() {
        assert_eq!(host_gross(dec!(810), dec!(90), Decimal::ONE), dec!(900));
        assert_eq!(
            host_gross(dec!(100.01), dec!(100.01), dec!(0.5)),
            dec!(100.01)
        );
    }

    #[test]
    fn host_gross_with_commission_is_charged_on_the_whole_gross() {
        let gross = host_gross(dec!(400), dec!(100), Decimal::ONE);
        assert_eq!(
            calculate_host_payout(gross, dec!(0.1), Decimal::ZERO),
            (dec!(50.0), dec!(450.0))
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use uuid::Uuid;

    #[test]
    fn test_calculate_host_payout_precision() {
        // Standard 3% commission on $1,250.50 gross, 0 tax
        let (fee, net) =
            calculate_host_payout(Decimal::new(125050, 2), Decimal::new(3, 2), Decimal::ZERO);
        // 1250.50 * 0.03 = 37.515 => rounds to 37.52
        assert_eq!(fee, Decimal::new(3752, 2));
        assert_eq!(net, Decimal::new(121298, 2));

        // Zero commission
        let (fee_zero, net_zero) =
            calculate_host_payout(Decimal::new(50000, 2), Decimal::ZERO, Decimal::ZERO);
        assert_eq!(fee_zero, Decimal::ZERO);
        assert_eq!(net_zero, Decimal::new(50000, 2));

        // With tax withholding
        let (fee_tax, net_tax) = calculate_host_payout(
            Decimal::new(100000, 2),
            Decimal::new(5, 2),    // 5% = 50.00
            Decimal::new(1500, 2), // 15.00 tax withheld
        );
        assert_eq!(fee_tax, Decimal::new(5000, 2));
        assert_eq!(net_tax, Decimal::new(93500, 2)); // 1000 - 50 - 15 = 935.00
    }

    #[test]
    fn test_calculator_basic_stay() {
        let daily_rate = Decimal::new(100, 0); // $100
        let calc = BookingCalculator::new(daily_rate, 3)
            .apply_discounts(None, None)
            .apply_early_bird(None)
            .apply_promo(None)
            .apply_taxes(Decimal::new(15, 2))
            .finalize();

        assert_eq!(calc.sub_total_price, Decimal::new(300, 0));
        assert_eq!(calc.discount_value, None);
        assert_eq!(calc.discounted_subtotal, Decimal::new(300, 0));
        assert_eq!(calc.tax_rate, Decimal::new(15, 2));
        assert_eq!(calc.tax_value, Some(Decimal::new(4500, 2))); // 15% = 45.00
        assert_eq!(calc.fee_breakdown.len(), 1);
        assert_eq!(calc.fee_breakdown[0].amount, Decimal::new(1500, 2)); // 5% platform fee = 15.00
        assert_eq!(calc.total_price, Decimal::new(36000, 2)); // 300 + 45 + 15 = 360.00
    }

    #[test]
    fn test_weekly_discount_application() {
        let daily_rate = Decimal::new(100, 0);
        let calc = BookingCalculator::new(daily_rate, 7)
            .apply_discounts(Some(Decimal::new(20, 0)), Some(Decimal::new(10, 0)))
            .apply_early_bird(None)
            .apply_promo(None)
            .apply_taxes(Decimal::new(15, 2))
            .finalize();

        assert_eq!(calc.sub_total_price, Decimal::new(700, 0));
        assert_eq!(calc.discount_value, Some(Decimal::new(70, 0)));
        assert_eq!(calc.discounted_subtotal, Decimal::new(630, 0));
        assert_eq!(calc.tax_value, Some(Decimal::new(9450, 2))); // 15% of 630 = 94.50
        assert_eq!(calc.fee_breakdown[0].amount, Decimal::new(3150, 2)); // 5% of 630 = 31.50
        assert_eq!(calc.total_price, Decimal::new(75600, 2)); // 630 + 94.50 + 31.50 = 756.00
    }

    #[test]
    fn test_monthly_discount_application() {
        let daily_rate = Decimal::new(100, 0);
        let calc = BookingCalculator::new(daily_rate, 30)
            .apply_discounts(Some(Decimal::new(25, 0)), Some(Decimal::new(10, 0)))
            .apply_early_bird(None)
            .apply_promo(None)
            .apply_taxes(Decimal::new(15, 2))
            .finalize();

        assert_eq!(calc.sub_total_price, Decimal::new(3000, 0));
        assert_eq!(calc.discount_value, Some(Decimal::new(750, 0)));
        assert_eq!(calc.discounted_subtotal, Decimal::new(2250, 0));
        assert_eq!(calc.tax_value, Some(Decimal::new(33750, 2))); // 15% of 2250 = 337.50
        assert_eq!(calc.fee_breakdown[0].amount, Decimal::new(11250, 2)); // 5% of 2250 = 112.50
        assert_eq!(calc.total_price, Decimal::new(270000, 2)); // 2250 + 337.50 + 112.50 = 2700.00
    }

    #[test]
    fn test_zero_and_negative_days_guard() {
        let daily_rate = Decimal::new(100, 0);
        let calc = BookingCalculator::new(daily_rate, -2)
            .apply_discounts(None, None)
            .apply_early_bird(None)
            .apply_promo(None)
            .apply_taxes(Decimal::new(15, 2))
            .finalize();

        assert_eq!(calc.sub_total_price, Decimal::ZERO);
        assert_eq!(calc.total_price, Decimal::ZERO);
    }

    #[test]
    fn test_dynamic_quote_base_rate_fallback() {
        let base_rate = Decimal::new(150, 0);
        let check_in = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        let check_out = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();

        let quote = calculate_dynamic_quote(base_rate, 1, &[], check_in, check_out).unwrap();

        assert_eq!(quote.subtotal, Decimal::new(450, 0));
        assert_eq!(quote.effective_daily_rate, Decimal::new(150, 0));
        assert_eq!(quote.nightly_breakdown.len(), 3);
        assert!(!quote.nightly_breakdown[0].is_override);
    }

    #[test]
    fn test_dynamic_quote_single_override() {
        let base_rate = Decimal::new(150, 0);
        let check_in = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
        let check_out = NaiveDate::from_ymd_opt(2026, 12, 23).unwrap();

        let overrides = vec![PriceOverride {
            id: Uuid::new_v4(),
            listing_id: Uuid::new_v4(),
            start_date: NaiveDate::from_ymd_opt(2026, 12, 20).unwrap(),
            end_date: NaiveDate::from_ymd_opt(2026, 12, 26).unwrap(),
            nightly_rate: Decimal::new(300, 0),
            min_nights: 2,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }];

        let quote = calculate_dynamic_quote(base_rate, 1, &overrides, check_in, check_out).unwrap();

        assert_eq!(quote.subtotal, Decimal::new(900, 0)); // 3 nights @ $300
        assert_eq!(quote.effective_daily_rate, Decimal::new(300, 0));
        assert!(quote.nightly_breakdown.iter().all(|n| n.is_override));
    }

    #[test]
    fn test_dynamic_quote_partial_override() {
        let base_rate = Decimal::new(100, 0);
        let check_in = NaiveDate::from_ymd_opt(2026, 12, 18).unwrap();
        let check_out = NaiveDate::from_ymd_opt(2026, 12, 22).unwrap();

        let overrides = vec![PriceOverride {
            id: Uuid::new_v4(),
            listing_id: Uuid::new_v4(),
            start_date: NaiveDate::from_ymd_opt(2026, 12, 20).unwrap(),
            end_date: NaiveDate::from_ymd_opt(2026, 12, 25).unwrap(),
            nightly_rate: Decimal::new(250, 0),
            min_nights: 1,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }];

        let quote = calculate_dynamic_quote(base_rate, 1, &overrides, check_in, check_out).unwrap();

        // Nights: Dec 18 ($100), Dec 19 ($100), Dec 20 ($250), Dec 21 ($250) = $700
        assert_eq!(quote.subtotal, Decimal::new(700, 0));
        assert_eq!(quote.effective_daily_rate, Decimal::new(175, 0));
        assert!(!quote.nightly_breakdown[0].is_override);
        assert!(!quote.nightly_breakdown[1].is_override);
        assert!(quote.nightly_breakdown[2].is_override);
        assert!(quote.nightly_breakdown[3].is_override);
    }

    #[test]
    fn test_dynamic_quote_min_nights_enforcement() {
        let base_rate = Decimal::new(150, 0);
        let check_in = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
        let check_out = NaiveDate::from_ymd_opt(2026, 12, 26).unwrap(); // 2 nights

        let overrides = vec![PriceOverride {
            id: Uuid::new_v4(),
            listing_id: Uuid::new_v4(),
            start_date: NaiveDate::from_ymd_opt(2026, 12, 20).unwrap(),
            end_date: NaiveDate::from_ymd_opt(2026, 12, 30).unwrap(),
            nightly_rate: Decimal::new(400, 0),
            min_nights: 4, // Requires 4 nights
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }];

        let result = calculate_dynamic_quote(base_rate, 1, &overrides, check_in, check_out);
        assert_eq!(
            result,
            Err(PricingError::MinNightsNotMet {
                required: 4,
                provided: 2
            })
        );
    }

    #[test]
    fn test_dynamic_quote_invalid_dates() {
        let base_rate = Decimal::new(150, 0);
        let check_in = NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        let check_out = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();

        let result = calculate_dynamic_quote(base_rate, 1, &[], check_in, check_out);
        assert_eq!(result, Err(PricingError::InvalidDateRange));
    }

    #[test]
    fn test_booking_calculator_with_dynamic_quote_single_override() {
        let base_rate = Decimal::new(150, 0);
        let check_in = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
        let check_out = NaiveDate::from_ymd_opt(2026, 12, 23).unwrap(); // 3 nights

        let overrides = vec![PriceOverride {
            id: Uuid::new_v4(),
            listing_id: Uuid::new_v4(),
            start_date: NaiveDate::from_ymd_opt(2026, 12, 20).unwrap(),
            end_date: NaiveDate::from_ymd_opt(2026, 12, 26).unwrap(),
            nightly_rate: Decimal::new(300, 0), // Peak rate $300
            min_nights: 2,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }];

        let quote = calculate_dynamic_quote(base_rate, 1, &overrides, check_in, check_out).unwrap();
        let total_days = (check_out - check_in).num_days() as i32;

        let calc = BookingCalculator::with_subtotal(
            quote.effective_daily_rate,
            total_days,
            quote.subtotal,
        )
        .apply_discounts(None, None)
        .apply_early_bird(None)
        .apply_promo(None)
        .apply_taxes(Decimal::new(15, 2))
        .finalize();

        assert_eq!(calc.sub_total_price, Decimal::new(900, 0)); // 3 * $300 = $900
        assert_eq!(calc.tax_value, Some(Decimal::new(13500, 2))); // 15% = $135.00
        assert_eq!(calc.fee_breakdown[0].amount, Decimal::new(4500, 2)); // 5% = $45.00
        assert_eq!(calc.total_price, Decimal::new(108000, 2)); // 900 + 135 + 45 = $1080.00
    }

    #[test]
    fn test_booking_calculator_with_dynamic_quote_partial_override() {
        let base_rate = Decimal::new(100, 0);
        let check_in = NaiveDate::from_ymd_opt(2026, 12, 18).unwrap();
        let check_out = NaiveDate::from_ymd_opt(2026, 12, 22).unwrap(); // 4 nights

        let overrides = vec![PriceOverride {
            id: Uuid::new_v4(),
            listing_id: Uuid::new_v4(),
            start_date: NaiveDate::from_ymd_opt(2026, 12, 20).unwrap(),
            end_date: NaiveDate::from_ymd_opt(2026, 12, 25).unwrap(),
            nightly_rate: Decimal::new(250, 0),
            min_nights: 1,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }];

        let quote = calculate_dynamic_quote(base_rate, 1, &overrides, check_in, check_out).unwrap();
        let total_days = (check_out - check_in).num_days() as i32;

        let calc = BookingCalculator::with_subtotal(
            quote.effective_daily_rate,
            total_days,
            quote.subtotal,
        )
        .apply_discounts(None, None)
        .apply_early_bird(None)
        .apply_promo(None)
        .apply_taxes(Decimal::new(15, 2))
        .finalize();

        // Subtotal: 100 + 100 + 250 + 250 = 700
        assert_eq!(calc.sub_total_price, Decimal::new(700, 0));
        assert_eq!(calc.tax_value, Some(Decimal::new(10500, 2))); // 15% of 700 = $105.00
        assert_eq!(calc.fee_breakdown[0].amount, Decimal::new(3500, 2)); // $35.00
        assert_eq!(calc.total_price, Decimal::new(84000, 2)); // 700 + 105 + 35 = $840.00
    }

    #[test]
    fn test_booking_calculator_with_exchange_rate_and_override() {
        let base_rate = Decimal::new(100, 0);
        let check_in = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
        let check_out = NaiveDate::from_ymd_opt(2026, 12, 22).unwrap(); // 2 nights

        let conversion_rate = Decimal::new(150, 2); // 1.50 exchange rate (e.g. USD to EUR)

        let mut overrides = vec![PriceOverride {
            id: Uuid::new_v4(),
            listing_id: Uuid::new_v4(),
            start_date: NaiveDate::from_ymd_opt(2026, 12, 20).unwrap(),
            end_date: NaiveDate::from_ymd_opt(2026, 12, 25).unwrap(),
            nightly_rate: Decimal::new(200, 0), // $200 base currency
            min_nights: 1,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }];

        // Apply exchange rate to overrides
        overrides.iter_mut().for_each(|o| {
            o.nightly_rate = (o.nightly_rate * conversion_rate).round_dp(2);
        });

        let converted_base_rate = (base_rate * conversion_rate).round_dp(2);

        let quote =
            calculate_dynamic_quote(converted_base_rate, 1, &overrides, check_in, check_out)
                .unwrap();
        let total_days = (check_out - check_in).num_days() as i32;

        let calc = BookingCalculator::with_subtotal(
            quote.effective_daily_rate,
            total_days,
            quote.subtotal,
        )
        .apply_discounts(None, None)
        .apply_early_bird(None)
        .apply_promo(None)
        .apply_taxes(Decimal::new(15, 2))
        .finalize();

        // 2 nights @ $200 * 1.50 = $300 per night => Subtotal $600
        assert_eq!(calc.sub_total_price, Decimal::new(600, 0));
        assert_eq!(calc.tax_value, Some(Decimal::new(9000, 2))); // 15% of 600 = $90.00
        assert_eq!(calc.fee_breakdown[0].amount, Decimal::new(3000, 2)); // 5% of 600 = $30.00
        assert_eq!(calc.total_price, Decimal::new(72000, 2)); // 600 + 90 + 30 = $720.00
    }

    #[test]
    fn test_pricing_reconciliation_with_fees() {
        let daily_rate = Decimal::new(200, 0); // $200/night
        let cleaning_fee = Decimal::new(75, 0); // $75 cleaning fee
        let damage_deposit = Decimal::new(300, 0); // $300 deposit
        let tax_rate = Decimal::new(15, 2); // 15% JM GCT

        let calc = BookingCalculator::new(daily_rate, 4) // 4 nights = $800
            .apply_discounts(None, None)
            .with_fees(Some(cleaning_fee), Some(damage_deposit))
            .apply_early_bird(None)
            .apply_promo(None)
            .apply_taxes(tax_rate)
            .finalize();

        let accommodation_net = calc.discounted_subtotal; // 800.00
        let taxable_base = accommodation_net + calc.cleaning_fee; // 875.00
        let tax_value = (taxable_base * tax_rate).round_dp(2); // 131.25
        let platform_fee = (accommodation_net * Decimal::new(5, 2)).round_dp(2); // 40.00

        assert_eq!(calc.sub_total_price, Decimal::new(800, 0));
        assert_eq!(calc.cleaning_fee, cleaning_fee);
        assert_eq!(calc.damage_deposit, damage_deposit);
        assert_eq!(calc.platform_fee, platform_fee);
        assert_eq!(calc.tax_value, Some(tax_value));
        assert_eq!(
            calc.total_price,
            taxable_base + tax_value + platform_fee + damage_deposit
        );
        // 875 + 131.25 + 40 + 300 = 1346.25
        assert_eq!(calc.total_price, Decimal::new(134625, 2));
    }

    #[test]
    fn test_pricing_reconciliation_invariant_randomized() {
        use rand::RngExt;
        let mut rng = rand::rng();

        for _ in 0..1000 {
            let daily_cents: i64 = rng.random_range(1000..500000); // $10.00 to $5000.00
            let daily_rate = Decimal::new(daily_cents, 2);
            let days: i32 = rng.random_range(1..60);

            let weekly_discount = if rng.random_bool(0.5) {
                Some(Decimal::new(rng.random_range(5..20), 0))
            } else {
                None
            };
            let monthly_discount = if rng.random_bool(0.5) {
                Some(Decimal::new(rng.random_range(10..35), 0))
            } else {
                None
            };

            let cleaning_fee = if rng.random_bool(0.7) {
                Some(Decimal::new(rng.random_range(0..25000), 2)) // $0 to $250
            } else {
                None
            };

            let damage_deposit = if rng.random_bool(0.7) {
                Some(Decimal::new(rng.random_range(0..100000), 2)) // $0 to $1000
            } else {
                None
            };

            let tax_rate = Decimal::new(15, 2);

            let guests_included: i32 = rng.random_range(1..=4);
            let number_of_persons: i32 = rng.random_range(1..=8);
            let extra_guest_fee = if rng.random_bool(0.6) {
                Decimal::new(rng.random_range(0..15000), 2)
            } else {
                Decimal::ZERO
            };

            let calc = BookingCalculator::new(daily_rate, days)
                .with_extra_guests(number_of_persons, guests_included, extra_guest_fee)
                .apply_discounts(monthly_discount, weekly_discount)
                .with_fees(cleaning_fee, damage_deposit)
                .apply_early_bird(None)
                .apply_promo(None)
                .apply_taxes(tax_rate)
                .finalize();

            let accommodation_net = calc.discounted_subtotal;
            let taxable_base = accommodation_net + calc.cleaning_fee;
            let tax_value = calc.tax_value.expect("Tax value must be present");
            let platform_fee = calc.platform_fee;
            let damage_deposit_val = calc.damage_deposit;

            // Enforce §1.2 Reconciliation Invariant:
            // total_price = taxable_base + tax_value + platform_fee + damage_deposit
            assert_eq!(
                calc.total_price,
                taxable_base + tax_value + platform_fee + damage_deposit_val,
                "Reconciliation invariant failed for daily={}, days={}",
                daily_rate,
                days
            );
        }
    }

    #[test]
    fn test_extra_guest_fee_within_and_above_included() {
        let daily_rate = Decimal::new(200, 0); // $200/night
        let extra_fee = Decimal::new(35, 0); // $35/extra guest/night

        // Within guests_included (2 guests, 2 included) => 0 extra fee
        let within = BookingCalculator::new(daily_rate, 4)
            .with_extra_guests(2, 2, extra_fee)
            .apply_discounts(None, None)
            .apply_early_bird(None)
            .apply_promo(None)
            .apply_taxes(Decimal::new(15, 2))
            .finalize();
        assert_eq!(within.extra_guests, 0);
        assert_eq!(within.extra_guest_fee_total, Decimal::ZERO);
        assert_eq!(within.sub_total_price, Decimal::new(800, 0));

        // Above guests_included (4 guests, 2 included => 2 extra * $35 * 4 nights = $280)
        let above = BookingCalculator::new(daily_rate, 4)
            .with_extra_guests(4, 2, extra_fee)
            .apply_discounts(None, None)
            .apply_early_bird(None)
            .apply_promo(None)
            .apply_taxes(Decimal::new(15, 2))
            .finalize();
        assert_eq!(above.extra_guests, 2);
        assert_eq!(above.extra_guest_fee_per_night, Decimal::new(35, 0));
        assert_eq!(above.extra_guest_fee_total, Decimal::new(280, 0));
        assert_eq!(above.sub_total_price, Decimal::new(1080, 0)); // 800 + 280
        assert_eq!(above.discounted_subtotal, Decimal::new(1080, 0));
        assert_eq!(above.tax_value, Some(Decimal::new(16200, 2))); // 15% of 1080 = 162.00
        assert_eq!(above.platform_fee, Decimal::new(5400, 2)); // 5% of 1080 = 54.00
        assert_eq!(above.total_price, Decimal::new(129600, 2)); // 1080 + 162 + 54 = 1296.00
    }

    #[test]
    fn test_overall_stay_discounts_include_extra_guest_fee() {
        let daily_rate = Decimal::new(100, 0); // $100/night
        let extra_fee = Decimal::new(25, 0); // $25/extra guest/night

        // 7-night weekly stay with 2 extra guests:
        // Base = 700, Extra = 2 * 25 * 7 = 350 => sub_total_price = 1050.00
        // 10% weekly discount applies to overall stay (1050.00) => discount = 105.00, net = 945.00
        let weekly = BookingCalculator::new(daily_rate, 7)
            .with_extra_guests(4, 2, extra_fee)
            .apply_discounts(Some(Decimal::new(20, 0)), Some(Decimal::new(10, 0)))
            .apply_early_bird(None)
            .apply_promo(None)
            .apply_taxes(Decimal::new(15, 2))
            .finalize();

        assert_eq!(weekly.extra_guest_fee_total, Decimal::new(350, 0));
        assert_eq!(weekly.sub_total_price, Decimal::new(1050, 0));
        assert_eq!(weekly.discount_value, Some(Decimal::new(105, 0)));
        assert_eq!(weekly.discounted_subtotal, Decimal::new(945, 0));

        // 28-night monthly stay with 1 extra guest:
        // Base = 2800, Extra = 1 * 25 * 28 = 700 => sub_total_price = 3500.00
        // 20% monthly discount applies to overall stay (3500.00) => discount = 700.00, net = 2800.00
        let monthly = BookingCalculator::new(daily_rate, 28)
            .with_extra_guests(3, 2, extra_fee)
            .apply_discounts(Some(Decimal::new(20, 0)), Some(Decimal::new(10, 0)))
            .apply_early_bird(None)
            .apply_promo(None)
            .apply_taxes(Decimal::new(15, 2))
            .finalize();

        assert_eq!(monthly.extra_guest_fee_total, Decimal::new(700, 0));
        assert_eq!(monthly.sub_total_price, Decimal::new(3500, 0));
        assert_eq!(monthly.discount_value, Some(Decimal::new(700, 0)));
        assert_eq!(monthly.discounted_subtotal, Decimal::new(2800, 0));
    }

    #[test]
    fn test_validate_reservation_change_dates_pre_stay_and_mid_stay() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 10).unwrap();

        // 1. Pre-stay: moving check-in earlier (still after today) -> allowed, expires on proposed_from
        let pre_from = NaiveDate::from_ymd_opt(2026, 11, 15).unwrap();
        let pre_to = NaiveDate::from_ymd_opt(2026, 11, 20).unwrap();
        let prop_from_earlier = NaiveDate::from_ymd_opt(2026, 11, 12).unwrap();
        assert_eq!(
            validate_reservation_change_dates(pre_from, pre_to, prop_from_earlier, pre_to, today),
            Ok(prop_from_earlier)
        );

        // 2. Pre-stay: moving check-in later -> allowed, expires on current_from
        let prop_from_later = NaiveDate::from_ymd_opt(2026, 11, 17).unwrap();
        assert_eq!(
            validate_reservation_change_dates(pre_from, pre_to, prop_from_later, pre_to, today),
            Ok(pre_from)
        );

        // 3. Pre-stay: moving check-in to today or past -> rejected (CheckInAlreadyArrived)
        assert_eq!(
            validate_reservation_change_dates(pre_from, pre_to, today, pre_to, today),
            Err(ReservationChangeValidationError::CheckInAlreadyArrived)
        );

        // 4. Mid-stay: current_from <= today < current_to
        let mid_from = NaiveDate::from_ymd_opt(2026, 11, 8).unwrap();
        let mid_to = NaiveDate::from_ymd_opt(2026, 11, 15).unwrap();

        // Mid-stay check-in modification -> rejected (CheckInAlreadyArrived)
        let new_from = NaiveDate::from_ymd_opt(2026, 11, 12).unwrap();
        assert_eq!(
            validate_reservation_change_dates(mid_from, mid_to, new_from, mid_to, today),
            Err(ReservationChangeValidationError::CheckInAlreadyArrived)
        );

        // Mid-stay check-out shortening (still > today) -> allowed, expires on proposed_to
        let short_to = NaiveDate::from_ymd_opt(2026, 11, 12).unwrap();
        assert_eq!(
            validate_reservation_change_dates(mid_from, mid_to, mid_from, short_to, today),
            Ok(short_to)
        );

        // Mid-stay check-out extension -> allowed, expires on current_to
        let ext_to = NaiveDate::from_ymd_opt(2026, 11, 18).unwrap();
        assert_eq!(
            validate_reservation_change_dates(mid_from, mid_to, mid_from, ext_to, today),
            Ok(mid_to)
        );

        // Mid-stay check-out set to today -> rejected (CheckOutNotInFuture)
        assert_eq!(
            validate_reservation_change_dates(mid_from, mid_to, mid_from, today, today),
            Err(ReservationChangeValidationError::CheckOutNotInFuture)
        );

        // 5. Stay already ended (current_to <= today) -> rejected (StayAlreadyEnded)
        let past_from = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
        let past_to = NaiveDate::from_ymd_opt(2026, 11, 10).unwrap();
        assert_eq!(
            validate_reservation_change_dates(past_from, past_to, past_from, ext_to, today),
            Err(ReservationChangeValidationError::StayAlreadyEnded)
        );

        // 6. Invalid date range (proposed_to <= proposed_from)
        assert_eq!(
            validate_reservation_change_dates(pre_from, pre_to, pre_from, pre_from, today),
            Err(ReservationChangeValidationError::InvalidDateRange)
        );
    }
}

#[cfg(test)]
mod pricing_core_tests {
    use super::*;
    use crate::reference::SupportedCountry;
    use rust_decimal_macros::dec;
    use std::str::FromStr;
    use uuid::Uuid;

    const GOLDEN: &str = include_str!("../testdata/stay_pricing_golden.json");

    fn amount(value: &serde_json::Value) -> Decimal {
        let text = value.as_str().map(str::to_string).unwrap_or_default();
        match Decimal::from_str(&text) {
            Ok(amount) => amount,
            Err(e) => panic!("bad amount {value}: {e}"),
        }
    }

    fn optional(value: &serde_json::Value) -> Option<Decimal> {
        (!value.is_null()).then(|| amount(value))
    }

    fn date(value: &serde_json::Value) -> NaiveDate {
        match NaiveDate::parse_from_str(value.as_str().unwrap_or_default(), "%Y-%m-%d") {
            Ok(date) => date,
            Err(e) => panic!("bad date {value}: {e}"),
        }
    }

    fn whole(value: &serde_json::Value) -> i32 {
        match value.as_i64().and_then(|n| i32::try_from(n).ok()) {
            Some(n) => n,
            None => panic!("bad number {value}"),
        }
    }

    fn override_row(
        rate: Decimal,
        from: NaiveDate,
        to: NaiveDate,
        min_nights: i32,
    ) -> PriceOverride {
        PriceOverride {
            id: Uuid::new_v4(),
            listing_id: Uuid::new_v4(),
            start_date: from,
            end_date: to,
            nightly_rate: rate,
            min_nights,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    /// A case's early-bird rules, created in file order.
    fn early_bird_rules(case: &serde_json::Value) -> Vec<crate::early_bird::EarlyBirdRule> {
        case["early_bird_rules"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(i, row)| {
                let input: crate::early_bird::EarlyBirdRuleInput =
                    match serde_json::from_value(row.clone()) {
                        Ok(input) => input,
                        Err(e) => panic!("early_bird_rules[{i}]: {e}"),
                    };
                crate::early_bird::EarlyBirdRule {
                    id: uuid::Uuid::from_u128(i as u128 + 1),
                    kind: input.kind,
                    percent: input.percent,
                    created_at: chrono::DateTime::<chrono::Utc>::UNIX_EPOCH
                        + chrono::Duration::seconds(i as i64),
                }
            })
            .collect()
    }

    /// A case's percentage promo, if it has one.
    fn promo_terms(value: &serde_json::Value) -> Option<PromoTerms> {
        (!value.is_null()).then(|| PromoTerms {
            code: "GOLDEN".to_string(),
            discount_type: crate::promo::PromoDiscountType::Percentage,
            discount_value: amount(&value["percent"]),
            scope: match value["scope"].as_str() {
                Some("stay_and_cleaning") => crate::promo::PromoScope::StayAndCleaning,
                _ => crate::promo::PromoScope::Stay,
            },
            currency: None,
            exchange_rate: Decimal::ONE,
            min_nights: None,
            min_booking_value: None,
            stay_from: None,
            stay_to: None,
        })
    }

    fn finish_with(
        calculator: BookingCalculator<EarlyBirdApplied>,
        promo: Option<&PromoTerms>,
    ) -> BookingCalculator<Taxed> {
        calculator
            .apply_promo(promo)
            .apply_taxes(SupportedCountry::tax_rate_for("Jamaica"))
            .finalize()
    }

    fn finish(calculator: BookingCalculator<EarlyBirdApplied>) -> BookingCalculator<Taxed> {
        calculator
            .apply_promo(None)
            .apply_taxes(SupportedCountry::tax_rate_for("Jamaica"))
            .finalize()
    }

    #[test]
    fn every_golden_case_prices_as_worked_out_by_hand() {
        let cases: Vec<serde_json::Value> = match serde_json::from_str(GOLDEN) {
            Ok(cases) => cases,
            Err(e) => panic!("golden file: {e}"),
        };
        assert!(!cases.is_empty());
        for case in cases {
            let name = case["name"].as_str().unwrap_or_default();
            let fields = &case["listing"];
            let overrides: Vec<PriceOverride> = case["overrides"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|row| {
                    override_row(
                        amount(&row["nightly_rate"]),
                        date(&row["start_date"]),
                        date(&row["end_date"]),
                        whole(&row["min_nights"]),
                    )
                })
                .collect();
            let rules = early_bird_rules(&case);
            let early_bird = match case["booked_on"].as_str() {
                Some(_) => EarlyBirdInput::Match {
                    rules: &rules,
                    booked_on: date(&case["booked_on"]),
                },
                None => EarlyBirdInput::NotApplicable,
            };
            let promo = promo_terms(&case["promo"]);
            let priced = price_before_promo(StayPricingInput {
                base_nightly_rate: amount(&fields["price_per_night"]),
                minimum_stay: 1,
                overrides: &overrides,
                rate: optional(&case["rate"]).unwrap_or(Decimal::ONE),
                check_in: date(&case["check_in"]),
                check_out: date(&case["check_out"]),
                number_of_persons: whole(&case["guests"]),
                guests_included: whole(&fields["guests_included"]),
                extra_guest_fee: amount(&fields["extra_guest_fee"]),
                cleaning_fee: amount(&fields["cleaning_fee"]),
                damage_deposit: amount(&fields["damage_deposit"]),
                weekly_discount_percentage: optional(&fields["weekly"]),
                monthly_discount_percentage: optional(&fields["monthly"]),
                early_bird,
            })
            .map(|calculator| finish_with(calculator, promo.as_ref()));
            let priced = match priced {
                Ok(priced) => priced,
                Err(e) => panic!("{name}: {e}"),
            };
            let expected = &case["expected"];
            assert_eq!(priced.total_days, whole(&expected["nights"]), "{name}");
            assert_eq!(
                priced.sub_total_price,
                amount(&expected["subtotal"]),
                "{name}"
            );
            assert_eq!(
                priced.discount_value.unwrap_or(Decimal::ZERO),
                amount(&expected["stay_discount"]),
                "{name}"
            );
            assert_eq!(
                priced.early_bird_discount,
                optional(&expected["early_bird_discount"]).unwrap_or(Decimal::ZERO),
                "{name}"
            );
            assert_eq!(
                priced.promo_stay_discount,
                optional(&expected["promo_stay_discount"]).unwrap_or(Decimal::ZERO),
                "{name}"
            );
            assert_eq!(
                priced.cleaning_fee,
                amount(&expected["cleaning_fee"]),
                "{name}"
            );
            assert_eq!(priced.tax_value, Some(amount(&expected["tax"])), "{name}");
            assert_eq!(
                priced.platform_fee,
                amount(&expected["platform_fee"]),
                "{name}"
            );
            assert_eq!(
                priced.damage_deposit,
                amount(&expected["damage_deposit"]),
                "{name}"
            );
            assert_eq!(priced.total_price, amount(&expected["total"]), "{name}");
        }
    }

    fn three_decimal_input(rate: Decimal, overrides: &[PriceOverride]) -> StayPricingInput<'_> {
        let day = |d| NaiveDate::from_ymd_opt(2030, 8, d).unwrap_or_default();
        StayPricingInput {
            base_nightly_rate: dec!(100.125),
            minimum_stay: 1,
            overrides,
            rate,
            check_in: day(1),
            check_out: day(3),
            number_of_persons: 1,
            guests_included: 1,
            extra_guest_fee: Decimal::ZERO,
            cleaning_fee: dec!(33.335),
            damage_deposit: dec!(10.005),
            weekly_discount_percentage: None,
            monthly_discount_percentage: None,
            early_bird: EarlyBirdInput::NotApplicable,
        }
    }

    /// The nightly rate always rounds, and other amounts only round when
    /// converted. Stored values have 2 places, so this can only show here.
    #[test]
    fn the_nightly_rate_always_rounds_and_other_amounts_only_when_converted() {
        let at_one = match price_before_promo(three_decimal_input(Decimal::ONE, &[])) {
            Ok(priced) => priced,
            Err(e) => panic!("{e}"),
        };
        assert_eq!(at_one.sub_total_price, dec!(200.24), "100.12 × 2 nights");
        assert_eq!(at_one.cleaning_fee, dec!(33.335));
        assert_eq!(at_one.damage_deposit, dec!(10.005));

        let converted = match price_before_promo(three_decimal_input(dec!(2), &[])) {
            Ok(priced) => priced,
            Err(e) => panic!("{e}"),
        };
        assert_eq!(converted.sub_total_price, dec!(400.50), "200.25 × 2 nights");
        assert_eq!(converted.cleaning_fee, dec!(66.67));
        assert_eq!(converted.damage_deposit, dec!(20.01));
    }

    #[test]
    fn an_override_rate_is_left_as_it_is_at_a_rate_of_one() {
        let day = |d| NaiveDate::from_ymd_opt(2030, 8, d).unwrap_or_default();
        let overrides = [override_row(dec!(150.125), day(1), day(3), 1)];
        let priced = match price_before_promo(three_decimal_input(Decimal::ONE, &overrides)) {
            Ok(priced) => priced,
            Err(e) => panic!("{e}"),
        };
        assert_eq!(priced.sub_total_price, dec!(300.250));
    }

    #[test]
    fn a_stay_below_the_override_minimum_is_refused() {
        let day = |d| NaiveDate::from_ymd_opt(2030, 8, d).unwrap_or_default();
        let overrides = [override_row(dec!(150), day(1), day(3), 5)];
        let refused = price_before_promo(three_decimal_input(Decimal::ONE, &overrides)).err();
        assert_eq!(
            refused,
            Some(PricingError::MinNightsNotMet {
                required: 5,
                provided: 2
            })
        );
    }

    #[test]
    fn the_stored_amount_limit_matches_the_column() {
        assert_eq!(MAX_STORED_AMOUNT, dec!(99999999.99));
    }

    #[test]
    fn amounts_too_large_for_the_booking_columns_are_flagged() {
        let day = |d| NaiveDate::from_ymd_opt(2030, 8, d).unwrap_or_default();
        let priced = |nightly: Decimal| {
            let input = StayPricingInput {
                base_nightly_rate: nightly,
                ..three_decimal_input(Decimal::ONE, &[])
            };
            assert_eq!(input.check_in, day(1));
            match price_before_promo(input) {
                Ok(calculator) => finish(calculator),
                Err(e) => panic!("{e}"),
            }
        };
        assert!(fits_booking_columns(&priced(dec!(100))));
        assert!(!fits_booking_columns(&priced(dec!(99999999))));
    }
}

#[cfg(test)]
mod custom_stay_price_tests {
    use super::*;
    use crate::reference::SupportedCountry;
    use rust_decimal_macros::dec;
    use std::str::FromStr;

    const GOLDEN: &str = include_str!("../testdata/custom_quote_golden.json");

    fn amount(value: &serde_json::Value) -> Decimal {
        match Decimal::from_str(value.as_str().unwrap_or_default()) {
            Ok(amount) => amount,
            Err(e) => panic!("bad amount {value}: {e}"),
        }
    }

    fn optional(value: &serde_json::Value) -> Option<Decimal> {
        (!value.is_null()).then(|| amount(value))
    }

    fn date(value: &serde_json::Value) -> NaiveDate {
        match NaiveDate::parse_from_str(value.as_str().unwrap_or_default(), "%Y-%m-%d") {
            Ok(date) => date,
            Err(e) => panic!("bad date {value}: {e}"),
        }
    }

    fn whole(value: &serde_json::Value) -> i32 {
        match value.as_i64().and_then(|n| i32::try_from(n).ok()) {
            Some(n) => n,
            None => panic!("bad number {value}"),
        }
    }

    fn quote(case: &serde_json::Value) -> BookingCalculator<Taxed> {
        let fields = &case["listing"];
        let rate = optional(&case["rate"]).unwrap_or(Decimal::ONE);
        let discounted = match price_before_promo(StayPricingInput {
            base_nightly_rate: amount(&fields["price_per_night"]),
            minimum_stay: 1,
            overrides: &[],
            rate,
            check_in: date(&case["check_in"]),
            check_out: date(&case["check_out"]),
            number_of_persons: whole(&case["guests"]),
            guests_included: whole(&fields["guests_included"]),
            extra_guest_fee: amount(&fields["extra_guest_fee"]),
            cleaning_fee: amount(&fields["cleaning_fee"]),
            damage_deposit: amount(&fields["damage_deposit"]),
            weekly_discount_percentage: optional(&fields["weekly"]),
            monthly_discount_percentage: optional(&fields["monthly"]),
            early_bird: EarlyBirdInput::NotApplicable,
        }) {
            Ok(discounted) => discounted,
            Err(e) => panic!("{}: {e}", case["name"]),
        };
        discounted
            .with_custom_stay_price(custom_stay_total(amount(&case["custom_stay_price"]), rate))
            .apply_promo(None)
            .apply_taxes(SupportedCountry::tax_rate_for("Jamaica"))
            .finalize()
    }

    #[test]
    fn every_custom_quote_golden_case_prices_as_worked_out_by_hand() {
        let cases: Vec<serde_json::Value> = match serde_json::from_str(GOLDEN) {
            Ok(cases) => cases,
            Err(e) => panic!("golden file: {e}"),
        };
        assert!(!cases.is_empty());
        for case in &cases {
            let name = case["name"].as_str().unwrap_or_default();
            let priced = quote(case);
            let expected = &case["expected"];
            assert_eq!(priced.total_days, whole(&expected["nights"]), "{name}");
            assert_eq!(
                priced.actual_daily_rate,
                amount(&expected["daily_rate"]),
                "{name}"
            );
            assert_eq!(
                priced.sub_total_price,
                amount(&expected["subtotal"]),
                "{name}"
            );
            assert_eq!(
                priced.discounted_subtotal,
                amount(&expected["subtotal"]),
                "{name}"
            );
            assert_eq!(
                priced.discount_value.unwrap_or(Decimal::ZERO),
                amount(&expected["stay_discount"]),
                "{name}"
            );
            assert_eq!(
                priced.cleaning_fee,
                amount(&expected["cleaning_fee"]),
                "{name}"
            );
            assert_eq!(priced.tax_value, Some(amount(&expected["tax"])), "{name}");
            assert_eq!(
                priced.platform_fee,
                amount(&expected["platform_fee"]),
                "{name}"
            );
            assert_eq!(
                priced.damage_deposit,
                amount(&expected["damage_deposit"]),
                "{name}"
            );
            assert_eq!(priced.total_price, amount(&expected["total"]), "{name}");
        }
    }

    #[test]
    fn custom_price_discards_extra_guest_fees_and_stay_discounts() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(GOLDEN).unwrap_or_default();
        let priced = quote(&cases[0]);
        assert_eq!(priced.extra_guests, 0);
        assert_eq!(priced.extra_guest_fee_total, Decimal::ZERO);
        assert_eq!(priced.extra_guest_fee_per_night, Decimal::ZERO);
        assert_eq!(priced.discount_value, None);
        assert_eq!(priced.promo_stay_discount, Decimal::ZERO);
    }

    #[test]
    fn host_gross_of_a_custom_quote_covers_the_custom_stay_and_cleaning() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(GOLDEN).unwrap_or_default();
        let priced = quote(&cases[0]);
        assert_eq!(
            host_gross(
                priced.discounted_subtotal,
                priced.cleaning_net,
                Decimal::ONE
            ),
            dec!(730.00)
        );
    }

    #[test]
    fn custom_stay_total_rounds_once_to_two_places() {
        assert_eq!(custom_stay_total(dec!(30000), dec!(0.0064)), dec!(192.00));
        assert_eq!(custom_stay_total(dec!(100.01), dec!(0.333333)), dec!(33.34));
        assert_eq!(custom_stay_total(dec!(650.00), Decimal::ONE), dec!(650.00));
    }
}

#[cfg(test)]
mod addon_pricing_tests {
    use super::*;
    use crate::addon::{AddonLineInput, AddonPricingUnit, calculate_addon_line};
    use crate::promo::{
        PromoDiscountType, PromoRefusal, PromoScope, PromoStay, PromoTerms, check_stay_rules,
    };
    use rust_decimal_macros::dec;
    use uuid::Uuid;

    fn sample_line(
        name: &str,
        unit: AddonPricingUnit,
        unit_price: Decimal,
        quantity: i32,
        is_taxable: bool,
    ) -> Result<AddonLineCalculation, Box<dyn std::error::Error>> {
        let line = calculate_addon_line(&AddonLineInput {
            listing_addon_id: Uuid::new_v4(),
            catalogue_id: None,
            name: name.to_string(),
            pricing_unit: unit,
            unit_price_listing: Some(unit_price),
            quantity,
            nights: 3,
            guests: 2,
            service_date: None,
            guest_note: None,
            is_taxable,
            exchange_rate: Decimal::ONE,
            tax_rate: dec!(0.15),
        })?;
        Ok(line)
    }

    #[test]
    fn zero_addons_matches_legacy_calculation_exactly() -> Result<(), Box<dyn std::error::Error>> {
        let without_call = BookingCalculator::new(dec!(200.00), 4)
            .apply_discounts(None, None)
            .with_fees(Some(dec!(75.00)), Some(dec!(300.00)))
            .apply_early_bird(None)
            .apply_promo(None)
            .apply_taxes(dec!(0.15))
            .finalize();

        let with_empty = BookingCalculator::new(dec!(200.00), 4)
            .apply_discounts(None, None)
            .with_fees(Some(dec!(75.00)), Some(dec!(300.00)))
            .with_addons(Vec::new())
            .apply_early_bird(None)
            .apply_promo(None)
            .apply_taxes(dec!(0.15))
            .finalize();

        assert_eq!(with_empty.addons_subtotal, Decimal::ZERO);
        assert_eq!(with_empty.taxable_addons_subtotal, Decimal::ZERO);
        assert_eq!(with_empty.addons_tax, Decimal::ZERO);
        assert_eq!(with_empty.tax_value, without_call.tax_value);
        assert_eq!(with_empty.platform_fee, without_call.platform_fee);
        assert_eq!(with_empty.total_price, without_call.total_price);
        assert_eq!(
            host_gross(dec!(800.00), dec!(75.00), Decimal::ONE),
            host_gross_with_addons(dec!(800.00), dec!(75.00), Decimal::ZERO, Decimal::ONE)
        );
        Ok(())
    }

    #[test]
    fn taxable_and_non_taxable_addons_gct_and_platform_fee_exclusion()
    -> Result<(), Box<dyn std::error::Error>> {
        // Stay: 3 nights * 200 = 600; Cleaning: 100; Deposit: 250.
        // Taxable chef: 150 * 1 = 150.00; Exempt transfer: 80 * 1 = 80.00.
        let chef = sample_line(
            "Private Chef",
            AddonPricingUnit::PerStay,
            dec!(150.00),
            1,
            true,
        )?;
        let transfer = sample_line(
            "Airport Transfer",
            AddonPricingUnit::PerTrip,
            dec!(80.00),
            1,
            false,
        )?;

        let calc = BookingCalculator::new(dec!(200.00), 3)
            .apply_discounts(None, None)
            .with_fees(Some(dec!(100.00)), Some(dec!(250.00)))
            .with_addons(vec![chef, transfer])
            .apply_early_bird(None)
            .apply_promo(None)
            .apply_taxes(dec!(0.15))
            .finalize();

        assert_eq!(calc.addons_subtotal, dec!(230.00));
        assert_eq!(calc.taxable_addons_subtotal, dec!(150.00));
        // GCT = (600 + 100 + 150) * 0.15 = 850 * 0.15 = 127.50
        assert_eq!(calc.tax_value, Some(dec!(127.50)));
        assert_eq!(calc.addons_tax, dec!(22.50));
        assert_eq!(calc.addons[0].line_tax, dec!(22.50));
        assert_eq!(calc.addons[1].line_tax, Decimal::ZERO);
        // 5% platform fee applies ONLY to discounted_subtotal (600), excluding add-ons
        assert_eq!(calc.platform_fee, dec!(30.00));
        // Total = 600 + 100 + 230 + 127.50 + 30 + 250 = 1337.50
        assert_eq!(calc.total_price, dec!(1337.50));
        Ok(())
    }

    #[test]
    fn line_tax_reconciles_positive_and_negative_one_cent_remainders()
    -> Result<(), Box<dyn std::error::Error>> {
        // Positive +0.01 remainder:
        // Stay = 100.00 -> stay_tax = 15.00
        // Taxable line1 = 10.03 -> raw 1.5045 -> 1.50
        // Taxable line2 = 10.03 -> raw 1.5045 -> 1.50
        // Non-taxable line3 = 50.00 -> 0.00
        // Combined taxable = 120.06 -> total_tax = 18.009 -> 18.01
        // Expected addons tax = 18.01 - 15.00 = 3.01; remainder +0.01 goes to last TAXABLE line (line2)
        let l1 = sample_line("Taxable 1", AddonPricingUnit::PerStay, dec!(10.03), 1, true)?;
        let l2 = sample_line("Taxable 2", AddonPricingUnit::PerStay, dec!(10.03), 1, true)?;
        let l3 = sample_line("Exempt 3", AddonPricingUnit::PerStay, dec!(50.00), 1, false)?;

        let pos = BookingCalculator::with_subtotal(dec!(100.00), 1, dec!(100.00))
            .apply_discounts(None, None)
            .apply_early_bird(None)
            .apply_promo(None)
            .apply_taxes_with_addons(dec!(0.15), vec![l1, l2, l3])
            .finalize();

        assert_eq!(pos.tax_value, Some(dec!(18.01)));
        assert_eq!(pos.addons_tax, dec!(3.01));
        assert_eq!(pos.addons[0].line_tax, dec!(1.50));
        assert_eq!(pos.addons[1].line_tax, dec!(1.51));
        assert_eq!(pos.addons[2].line_tax, dec!(0));

        // Negative remainder with zero-subtotal trailing taxable line:
        // Stay = 0.10 -> stay_tax = 0.015 -> 0.02
        // Line1 = 0.10 (taxable) -> raw 0.015 -> 0.02
        // Line2 = 0.00 (taxable) -> raw 0.00
        // Combined taxable = 0.20 -> total_tax = 0.03
        // Expected addons tax = 0.03 - 0.02 = 0.01 -> remainder = -0.01 spills to Line1 so Line2 stays >= 0
        let z1 = sample_line("Small 1", AddonPricingUnit::PerStay, dec!(0.10), 1, true)?;
        let z2 = sample_line("Zero 2", AddonPricingUnit::PerStay, dec!(0.00), 1, true)?;
        let neg = BookingCalculator::with_subtotal(dec!(0.10), 1, dec!(0.10))
            .apply_discounts(None, None)
            .apply_early_bird(None)
            .apply_promo(None)
            .apply_taxes_with_addons(dec!(0.15), vec![z1, z2])
            .finalize();

        assert_eq!(neg.tax_value, Some(dec!(0.03)));
        assert_eq!(neg.addons_tax, dec!(0.01));
        assert_eq!(neg.addons[0].line_tax, dec!(0.01));
        assert_eq!(neg.addons[1].line_tax, dec!(0.00));
        Ok(())
    }

    #[test]
    fn addons_are_excluded_from_promo_min_value_and_discounts()
    -> Result<(), Box<dyn std::error::Error>> {
        let terms = PromoTerms {
            code: "VIP500".to_string(),
            discount_type: PromoDiscountType::Percentage,
            discount_value: dec!(20),
            scope: PromoScope::StayAndCleaning,
            currency: None,
            exchange_rate: Decimal::ONE,
            min_nights: None,
            min_booking_value: Some(dec!(500.00)),
            stay_from: None,
            stay_to: None,
        };
        let stay = PromoStay {
            check_in: NaiveDate::from_ymd_opt(2026, 9, 1).ok_or("bad date")?,
            check_out: NaiveDate::from_ymd_opt(2026, 9, 4).ok_or("bad date")?,
        };

        // Stay = 300, Cleaning = 50 (eligible = 350 < 500), Add-ons = 400.
        // Even though stay + cleaning + addons = 750 >= 500, promo min_booking_value must fail.
        let eligible = terms.eligible_amount(dec!(300.00), dec!(50.00));
        assert_eq!(eligible, dec!(350.00));
        assert_eq!(
            check_stay_rules(&terms, stay, eligible),
            Err(PromoRefusal::MinValueNotMet)
        );

        // When eligible >= 500 (stay = 500, cleaning = 100), promo discounts stay & cleaning only,
        // leaving add-ons (400) completely untouched.
        let addon = sample_line("Chef", AddonPricingUnit::PerStay, dec!(400.00), 1, true)?;
        let calc = BookingCalculator::with_subtotal(dec!(200.00), 3, dec!(500.00))
            .apply_discounts(None, None)
            .with_fees(Some(dec!(100.00)), None)
            .with_addons(vec![addon])
            .apply_early_bird(None)
            .apply_promo(Some(&terms))
            .apply_taxes(dec!(0.15))
            .finalize();

        assert_eq!(calc.promo_stay_discount, dec!(100.00));
        assert_eq!(calc.promo_cleaning_discount, dec!(20.00));
        assert_eq!(calc.discounted_subtotal, dec!(400.00));
        assert_eq!(calc.cleaning_net, dec!(80.00));
        assert_eq!(calc.addons_subtotal, dec!(400.00));
        // GCT = (400 + 80 + 400) * 0.15 = 132.00; platform_fee = 5% of 400 = 20.00
        assert_eq!(calc.tax_value, Some(dec!(132.00)));
        assert_eq!(calc.platform_fee, dec!(20.00));
        assert_eq!(calc.total_price, dec!(1032.00));
        Ok(())
    }

    #[test]
    fn host_gross_and_commission_include_addons() {
        // Stay net = 810.00, Cleaning net = 90.00, Add-ons = 230.00, FX rate = 1.50
        // Gross = round((810 + 90 + 230) * 1.50) = round(1130 * 1.50) = 1695.00
        let gross = host_gross_with_addons(dec!(810.00), dec!(90.00), dec!(230.00), dec!(1.50));
        assert_eq!(gross, dec!(1695.00));
        let (commission, net) = calculate_host_payout(gross, dec!(0.10), Decimal::ZERO);
        assert_eq!(commission, dec!(169.50));
        assert_eq!(net, dec!(1525.50));
    }
}

#[cfg(test)]
mod early_bird_calc_tests {
    use super::*;
    use crate::early_bird::{EarlyBirdKind, EarlyBirdRule};
    use crate::promo::{PromoDiscountType, PromoRefusal, PromoScope, PromoStay, check_stay_rules};
    use rust_decimal_macros::dec;

    fn day(m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2030, m, d).unwrap_or_default()
    }

    fn lead_rule(pct: Decimal) -> EarlyBirdRule {
        EarlyBirdRule {
            id: uuid::Uuid::from_u128(1),
            kind: EarlyBirdKind::LeadTime { lead_days: 90 },
            percent: pct,
            created_at: chrono::DateTime::<chrono::Utc>::UNIX_EPOCH,
        }
    }

    /// 10 nights at 1000 from 18 Dec, weekly 10%, cleaning 200.
    fn input<'a>(rate: Decimal, early_bird: EarlyBirdInput<'a>) -> StayPricingInput<'a> {
        StayPricingInput {
            base_nightly_rate: rate,
            minimum_stay: 1,
            overrides: &[],
            rate: Decimal::ONE,
            check_in: day(12, 18),
            check_out: day(12, 28),
            number_of_persons: 2,
            guests_included: 2,
            extra_guest_fee: Decimal::ZERO,
            cleaning_fee: dec!(200),
            damage_deposit: Decimal::ZERO,
            weekly_discount_percentage: Some(dec!(10)),
            monthly_discount_percentage: None,
            early_bird,
        }
    }

    fn priced(input: StayPricingInput<'_>) -> BookingCalculator<EarlyBirdApplied> {
        match price_before_promo(input) {
            Ok(c) => c,
            Err(e) => panic!("{e}"),
        }
    }

    fn promo(scope: PromoScope, min: Option<Decimal>) -> PromoTerms {
        PromoTerms {
            code: "TEN".to_string(),
            discount_type: PromoDiscountType::Percentage,
            discount_value: dec!(10),
            scope,
            currency: None,
            exchange_rate: Decimal::ONE,
            min_nights: None,
            min_booking_value: min,
            stay_from: None,
            stay_to: None,
        }
    }

    #[test]
    fn weekly_then_early_bird_then_a_stay_promo() {
        let rules = [lead_rule(dec!(10))];
        let calc = priced(input(
            dec!(1000),
            EarlyBirdInput::Match {
                rules: &rules,
                booked_on: day(1, 1),
            },
        ));
        assert_eq!(calc.discount_value, Some(dec!(1000.00)));
        assert_eq!(calc.early_bird_discount, dec!(900.00));
        assert_eq!(calc.discounted_subtotal, dec!(8100.00));
        assert_eq!(
            calc.early_bird.as_ref().map(|t| t.rule_id),
            Some(rules[0].id)
        );
        let done = calc.apply_promo(Some(&promo(PromoScope::Stay, None)));
        assert_eq!(done.promo_stay_discount, dec!(810.00));
        assert_eq!(done.promo_cleaning_discount, dec!(0));
        assert_eq!(done.discounted_subtotal, dec!(7290.00));
    }

    #[test]
    fn a_stay_and_cleaning_promo_leaves_cleaning_out_of_the_early_bird() {
        let rules = [lead_rule(dec!(10))];
        let done = priced(input(
            dec!(1000),
            EarlyBirdInput::Match {
                rules: &rules,
                booked_on: day(1, 1),
            },
        ))
        .apply_promo(Some(&promo(PromoScope::StayAndCleaning, None)));
        assert_eq!(done.early_bird_discount, dec!(900.00));
        assert_eq!(done.promo_stay_discount, dec!(810.00));
        assert_eq!(done.promo_cleaning_discount, dec!(20.00));
        assert_eq!(done.cleaning_net, dec!(180.00));
    }

    #[test]
    fn a_promo_minimum_is_measured_after_the_early_bird() {
        // A = 9000 passes a 8500 minimum; A_e = 8100 doesn't (D6).
        let rules = [lead_rule(dec!(10))];
        let calc = priced(input(
            dec!(1000),
            EarlyBirdInput::Match {
                rules: &rules,
                booked_on: day(1, 1),
            },
        ));
        let terms = promo(PromoScope::Stay, Some(dec!(8500)));
        let stay = PromoStay {
            check_in: day(12, 18),
            check_out: day(12, 28),
        };
        let eligible = terms.eligible_amount(calc.discounted_subtotal, calc.cleaning_fee);
        assert_eq!(
            check_stay_rules(&terms, stay, eligible),
            Err(PromoRefusal::MinValueNotMet)
        );
        assert_eq!(check_stay_rules(&terms, stay, dec!(9000)), Ok(()));
    }

    #[test]
    fn no_match_leaves_the_stay_unchanged() {
        let rules = [lead_rule(dec!(10))];
        let calc = priced(input(
            dec!(1000),
            EarlyBirdInput::Match {
                rules: &rules,
                booked_on: day(12, 1),
            },
        ));
        assert_eq!(calc.early_bird_discount, dec!(0));
        assert_eq!(calc.early_bird, None);
        assert_eq!(calc.discounted_subtotal, dec!(9000.00));
    }

    #[test]
    fn a_custom_price_clears_the_early_bird() {
        let rules = [lead_rule(dec!(10))];
        let calc = priced(input(
            dec!(1000),
            EarlyBirdInput::Match {
                rules: &rules,
                booked_on: day(1, 1),
            },
        ))
        .with_custom_stay_price(dec!(5000));
        assert_eq!(calc.early_bird_discount, dec!(0));
        assert_eq!(calc.early_bird, None);
        assert_eq!(calc.discounted_subtotal, dec!(5000.00));
    }

    #[test]
    fn overflowing_deadline_math_is_an_error_not_no_discount() {
        let rules = [EarlyBirdRule {
            kind: EarlyBirdKind::BookingDeadline {
                book_by: day(3, 31),
                window_start: day(12, 18),
                window_end: day(12, 31),
            },
            ..lead_rule(dec!(99.99))
        }];
        let huge = Decimal::from(10_u64.pow(15));
        let result = price_before_promo(input(
            huge,
            EarlyBirdInput::Match {
                rules: &rules,
                booked_on: day(1, 1),
            },
        ));
        assert!(
            matches!(
                result,
                Err(PricingError::EarlyBird(EarlyBirdError::Overflow))
            ),
            "{:?}",
            result.err()
        );
    }

    #[test]
    fn a_large_early_bird_is_checked_against_the_columns() {
        let rules = [lead_rule(dec!(50))];
        let done = priced(input(
            dec!(30000000),
            EarlyBirdInput::Match {
                rules: &rules,
                booked_on: day(1, 1),
            },
        ))
        .apply_promo(None)
        .apply_taxes(Decimal::ZERO)
        .finalize();
        // E = 135,000,000 is one of the amounts checked against the column.
        assert_eq!(done.early_bird_discount, dec!(135000000.00));
        assert!(!fits_booking_columns(&done));
    }

    #[test]
    fn corrupt_saved_terms_fail_pricing() {
        let terms = EarlyBirdTerms {
            rule_id: uuid::Uuid::nil(),
            kind: EarlyBirdKind::LeadTime { lead_days: 0 },
            percent: dec!(10),
        };
        let result = price_before_promo(input(dec!(1000), EarlyBirdInput::Reapply(&terms)));
        assert!(matches!(
            result,
            Err(PricingError::EarlyBird(EarlyBirdError::CorruptTerms))
        ));
    }
}
