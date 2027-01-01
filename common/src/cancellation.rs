//! 5-Policy typestate refund calculator and cancellation schedule engine.

use std::fmt;
use std::marker::PhantomData;
use std::str::FromStr;

use crate::addon::{AddonLineCalculation, BookingAddonSnapshot, round_currency};
use chrono::{DateTime, FixedOffset, NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// Standard check-in hour in America/Jamaica (3:00 PM local time).
pub const STANDARD_CHECK_IN_HOUR: u32 = 15;
/// Standard check-in minute in America/Jamaica.
pub const STANDARD_CHECK_IN_MINUTE: u32 = 0;

/// Persisted cancellation policy identifier.
#[derive(Debug, Serialize, Deserialize, ToSchema, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "sqlx", derive(sqlx::Type))]
#[cfg_attr(
    feature = "sqlx",
    sqlx(type_name = "cancellation_policy", rename_all = "lowercase")
)]
#[serde(rename_all = "lowercase")]
pub enum CancellationPolicy {
    /// Full refund up to 24 hours prior to check-in.
    Flexible,
    /// Full refund up to 5 days prior to check-in.
    Moderate,
    /// Full refund up to 14 days prior to check-in, 50% thereafter.
    Strict,
    /// Full refund up to 30 days prior to check-in.
    Firm,
    /// Non-refundable or minimal refund window.
    Limited,
}

impl CancellationPolicy {
    /// The policy's name, as stored.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Flexible => "flexible",
            Self::Moderate => "moderate",
            Self::Strict => "strict",
            Self::Firm => "firm",
            Self::Limited => "limited",
        }
    }
}

impl fmt::Display for CancellationPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CancellationPolicy {
    type Err = CancellationError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "flexible" => Ok(Self::Flexible),
            "moderate" => Ok(Self::Moderate),
            "strict" => Ok(Self::Strict),
            "firm" => Ok(Self::Firm),
            "limited" => Ok(Self::Limited),
            _ => Err(CancellationError::InvalidPolicy(s.to_string())),
        }
    }
}

/// Policy marker for Flexible cancellation:
/// >= 24h before check-in: 100% accommodation refund; < 24h: 0% refund (100% host payout).
#[derive(Debug, Clone, Copy, Default)]
pub struct Flexible;

/// Policy marker for Moderate cancellation:
/// >= 5 days before check-in: 100%; 5 days to 24 hours: 50%; < 24 hours: 0%.
#[derive(Debug, Clone, Copy, Default)]
pub struct Moderate;

/// Policy marker for Strict cancellation:
/// Within 48h of booking (if booked >= 14 days out): 100%; >= 7 days before check-in: 50%; < 7 days: 0%.
#[derive(Debug, Clone, Copy, Default)]
pub struct Strict;

/// Policy marker for Firm cancellation:
/// >= 30 days before check-in (or within 48h if booked >= 14d out): 100%; 7 to 30 days: 50%; < 7 days: 0%.
#[derive(Debug, Clone, Copy, Default)]
pub struct Firm;

/// Policy marker for Limited cancellation:
/// >= 14 days before check-in: 100%; 7 to 14 days: 50%; < 7 days: 0%.
#[derive(Debug, Clone, Copy, Default)]
pub struct Limited;

/// Policy-specific refund schedule evaluated at compile time.
pub trait RefundSchedule {
    /// Share of the accommodation refunded at this timing, as a percentage.
    fn accommodation_refund_pct(t: &CancellationTiming) -> Decimal;
}

impl RefundSchedule for Flexible {
    fn accommodation_refund_pct(t: &CancellationTiming) -> Decimal {
        if t.hours_before_check_in >= 24 {
            Decimal::ONE
        } else {
            Decimal::ZERO
        }
    }
}

impl RefundSchedule for Moderate {
    fn accommodation_refund_pct(t: &CancellationTiming) -> Decimal {
        if t.days_before_check_in >= 5 {
            Decimal::ONE
        } else if t.hours_before_check_in >= 24 {
            Decimal::new(50, 2)
        } else {
            Decimal::ZERO
        }
    }
}

impl RefundSchedule for Strict {
    fn accommodation_refund_pct(t: &CancellationTiming) -> Decimal {
        if t.hours_since_booking <= 48 && t.days_booked_ahead >= 14 {
            Decimal::ONE
        } else if t.days_before_check_in >= 7 {
            Decimal::new(50, 2)
        } else {
            Decimal::ZERO
        }
    }
}

impl RefundSchedule for Firm {
    fn accommodation_refund_pct(t: &CancellationTiming) -> Decimal {
        if t.days_before_check_in >= 30
            || (t.hours_since_booking <= 48 && t.days_booked_ahead >= 14)
        {
            Decimal::ONE
        } else if t.days_before_check_in >= 7 {
            Decimal::new(50, 2)
        } else {
            Decimal::ZERO
        }
    }
}

impl RefundSchedule for Limited {
    fn accommodation_refund_pct(t: &CancellationTiming) -> Decimal {
        if t.days_before_check_in >= 14 {
            Decimal::ONE
        } else if t.days_before_check_in >= 7 {
            Decimal::new(50, 2)
        } else {
            Decimal::ZERO
        }
    }
}

/// Evaluated timing intervals relative to check-in and booking creation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancellationTiming {
    /// Whole days from cancelling to check-in.
    pub days_before_check_in: i64,
    /// Whole hours from cancelling to check-in.
    pub hours_before_check_in: i64,
    /// Whole hours from booking to cancelling.
    pub hours_since_booking: i64,
    /// Whole days from booking to check-in.
    pub days_booked_ahead: i64,
}

/// Typestate marker: amounts loaded, timing not yet evaluated.
#[derive(Debug, Clone, Copy, Default)]
pub struct Pending;

/// Typestate marker: timing evaluated, ready to produce immutable quote.
#[derive(Debug, Clone, Copy, Default)]
pub struct Timed;

/// Typestate marker: quote generated.
#[derive(Debug, Clone, Copy, Default)]
pub struct Quoted;

/// Snapshotted add-on service line eligible for policy-aligned cancellation refund.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RefundableAddon {
    /// Source listing add-on identifier (`None` only if unlinked).
    #[serde(default)]
    pub listing_addon_id: Option<Uuid>,
    /// Snapshotted add-on display name.
    pub name: String,
    /// Whether statutory tax applies to this add-on line.
    pub is_taxable: bool,
    /// Pre-tax line subtotal paid in the booking's payment currency.
    pub line_subtotal: Decimal,
    /// Statutory tax paid on this add-on line.
    pub line_tax: Decimal,
}

impl From<&BookingAddonSnapshot> for RefundableAddon {
    fn from(snapshot: &BookingAddonSnapshot) -> Self {
        Self {
            listing_addon_id: snapshot.listing_addon_id,
            name: snapshot.name.clone(),
            is_taxable: snapshot.is_taxable,
            line_subtotal: snapshot.line_subtotal,
            line_tax: snapshot.line_tax,
        }
    }
}

impl From<&AddonLineCalculation> for RefundableAddon {
    fn from(line: &AddonLineCalculation) -> Self {
        Self {
            listing_addon_id: Some(line.listing_addon_id),
            name: line.name.clone(),
            is_taxable: line.is_taxable,
            line_subtotal: line.line_subtotal,
            line_tax: line.line_tax,
        }
    }
}

/// Itemized cancellation refund calculation for a single booking add-on line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AddonRefundLine {
    /// Source listing add-on identifier (`None` only if unlinked).
    #[serde(default)]
    pub listing_addon_id: Option<Uuid>,
    /// Snapshotted add-on display name.
    pub name: String,
    /// Original pre-tax line subtotal paid.
    pub line_subtotal: Decimal,
    /// Original statutory tax paid on this line.
    pub line_tax: Decimal,
    /// Pre-tax amount refunded under the active cancellation schedule.
    pub refund_amount: Decimal,
    /// Proportional statutory tax refunded for this line.
    pub refund_tax: Decimal,
}

/// Financial component snapshot required to calculate a refund.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefundableAmounts {
    /// Accommodation after discounts.
    pub accommodation_net: Decimal,
    /// Cleaning fee paid.
    pub cleaning_fee: Decimal,
    /// Refundable deposit paid.
    pub damage_deposit: Decimal,
    /// Guest platform fee paid.
    pub platform_fee: Decimal,
    /// Tax rate as a fraction.
    pub tax_rate: Decimal,
    /// Total the guest paid.
    pub total_price: Decimal,
    /// Snapshotted booking add-ons eligible for policy-aligned refund.
    #[serde(default)]
    pub addons: Vec<RefundableAddon>,
}

impl RefundableAmounts {
    /// Collects a booking's amounts for a refund calculation (without add-ons).
    pub fn new(
        accommodation_net: Decimal,
        cleaning_fee: Decimal,
        damage_deposit: Decimal,
        platform_fee: Decimal,
        tax_rate: Decimal,
        total_price: Decimal,
    ) -> Self {
        Self {
            accommodation_net,
            cleaning_fee,
            damage_deposit,
            platform_fee,
            tax_rate,
            total_price,
            addons: Vec::new(),
        }
    }

    /// Attaches snapshotted booking add-ons to the refundable amounts.
    pub fn with_addons(mut self, addons: Vec<RefundableAddon>) -> Self {
        self.addons = addons;
        self
    }
}

/// Immutable result of a cancellation quote calculation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RefundQuote {
    /// Share of the accommodation (and add-ons) the policy refunds, as a percentage.
    pub policy_pct: Decimal,
    /// Accommodation refunded.
    pub accommodation_refund: Decimal,
    /// Cleaning fee refunded.
    pub cleaning_refund: Decimal,
    /// Deposit refunded.
    pub deposit_refund: Decimal,
    /// Pre-tax add-on subtotal refunded (`Σ addon_refunds[i].refund_amount`).
    #[serde(default)]
    pub addons_refund: Decimal,
    /// Tax refunded (stay, cleaning, and proportional add-on tax).
    pub tax_refund: Decimal,
    /// Platform fee refunded.
    pub platform_fee_refund: Decimal,
    /// Itemized refund breakdown per booking add-on.
    #[serde(default)]
    pub addon_refunds: Vec<AddonRefundLine>,
    /// Total refunded.
    pub refund_total: Decimal,
    /// Total kept.
    pub retained_total: Decimal,
}

impl RefundQuote {
    /// Whether the guest gets everything back.
    pub fn is_full_refund(&self) -> bool {
        self.policy_pct == Decimal::ONE
    }

    /// Whether the guest gets nothing back.
    pub fn is_zero_refund(&self) -> bool {
        self.policy_pct == Decimal::ZERO
    }
}

/// Domain errors encountered during cancellation timing evaluation or quotation.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum CancellationError {
    /// Cancelling at or after check-in.
    #[error(
        "Cancellation attempted at or after check-in: cancelled_at ({cancelled_at}) >= check_in ({check_in})"
    )]
    AlreadyCheckedIn {
        /// When cancellation was attempted.
        cancelled_at: DateTime<Utc>,
        /// When check-in was.
        check_in: DateTime<Utc>,
    },
    /// A cancellation time earlier than the booking.
    #[error(
        "Cancellation attempted before booking time: cancelled_at ({cancelled_at}) < booked_at ({booked_at})"
    )]
    CancelledBeforeBooking {
        /// When cancellation was attempted.
        cancelled_at: DateTime<Utc>,
        /// When the booking was made.
        booked_at: DateTime<Utc>,
    },
    /// The text isn't a known policy.
    #[error("Unknown cancellation policy: '{0}'")]
    InvalidPolicy(String),
    /// A date or time couldn't be worked out.
    #[error("Invalid date or time calculation")]
    InvalidDate,
}

/// Typestate refund calculator enforcing compile-time schedule resolution.
pub struct RefundCalculator<P: RefundSchedule, S = Pending> {
    amounts: RefundableAmounts,
    timing: Option<CancellationTiming>,
    _p: PhantomData<(P, S)>,
}

impl<P: RefundSchedule> RefundCalculator<P, Pending> {
    /// Constructs a new calculator in the `Pending` state.
    pub fn new(amounts: RefundableAmounts) -> Self {
        Self {
            amounts,
            timing: None,
            _p: PhantomData,
        }
    }

    /// Evaluates cancellation timing relative to check-in in America/Jamaica.
    ///
    /// Check-in is evaluated at standard 15:00 America/Jamaica local time (UTC-5).
    /// Returns `Err(CancellationError::AlreadyCheckedIn)` if `cancelled_at >= check_in`.
    pub fn at(
        self,
        booked_at: DateTime<Utc>,
        check_in: NaiveDate,
        cancelled_at: DateTime<Utc>,
    ) -> Result<RefundCalculator<P, Timed>, CancellationError> {
        let jamaica_offset =
            FixedOffset::west_opt(5 * 3600).ok_or(CancellationError::InvalidDate)?;

        let check_in_naive = check_in
            .and_hms_opt(STANDARD_CHECK_IN_HOUR, STANDARD_CHECK_IN_MINUTE, 0)
            .ok_or(CancellationError::InvalidDate)?;

        // Jamaica is UTC-5 constantly without daylight saving time.
        // 15:00 Jamaica is 20:00 UTC.
        let check_in_utc = jamaica_offset
            .from_local_datetime(&check_in_naive)
            .single()
            .ok_or(CancellationError::InvalidDate)?
            .with_timezone(&Utc);

        if cancelled_at >= check_in_utc {
            return Err(CancellationError::AlreadyCheckedIn {
                cancelled_at,
                check_in: check_in_utc,
            });
        }

        if cancelled_at < booked_at {
            return Err(CancellationError::CancelledBeforeBooking {
                cancelled_at,
                booked_at,
            });
        }

        let duration_before_check_in = check_in_utc - cancelled_at;
        let hours_before_check_in = duration_before_check_in.num_hours();
        let days_before_check_in = hours_before_check_in / 24;

        let duration_since_booking = cancelled_at - booked_at;
        let hours_since_booking = duration_since_booking.num_hours();

        let booking_duration = check_in_utc - booked_at;
        let days_booked_ahead = booking_duration.num_hours() / 24;

        let timing = CancellationTiming {
            days_before_check_in,
            hours_before_check_in,
            hours_since_booking,
            days_booked_ahead,
        };

        Ok(RefundCalculator {
            amounts: self.amounts,
            timing: Some(timing),
            _p: PhantomData,
        })
    }
}

impl<P: RefundSchedule> RefundCalculator<P, Timed> {
    /// Returns a reference to the calculated timing parameters.
    pub fn timing(&self) -> &CancellationTiming {
        const DEFAULT_TIMING: CancellationTiming = CancellationTiming {
            days_before_check_in: 0,
            hours_before_check_in: 0,
            hours_since_booking: 0,
            days_booked_ahead: 0,
        };
        self.timing.as_ref().unwrap_or(&DEFAULT_TIMING)
    }

    /// Returns a reference to the snapshot amounts.
    pub fn amounts(&self) -> &RefundableAmounts {
        &self.amounts
    }

    /// Evaluates the policy schedule and calculates the watertight refund component breakdown.
    ///
    /// Invariant: `refund_total + retained_total == total_price`
    pub fn quote(self) -> RefundQuote {
        let pct = P::accommodation_refund_pct(self.timing());
        quote_at_pct(&self.amounts, pct)
    }
}

/// Computes per-add-on refund lines at `refund_pct` with proportional statutory
/// tax reconciliation.
pub fn quote_addon_refund_lines(
    addons: &[RefundableAddon],
    refund_pct: Decimal,
    tax_rate: Decimal,
) -> Vec<AddonRefundLine> {
    let (lines, ..) =
        quote_addon_refund_lines_with_base(addons, refund_pct, tax_rate, Decimal::ZERO);
    lines
}

fn quote_addon_refund_lines_with_base(
    addons: &[RefundableAddon],
    pct: Decimal,
    tax_rate: Decimal,
    stay_and_cleaning_refund_base: Decimal,
) -> (Vec<AddonRefundLine>, Decimal, Decimal) {
    let stay_and_cleaning_tax = round_currency(stay_and_cleaning_refund_base * tax_rate);
    if addons.is_empty() {
        return (Vec::new(), Decimal::ZERO, stay_and_cleaning_tax);
    }

    if pct == Decimal::ONE {
        let mut addons_refund = Decimal::ZERO;
        let mut addons_tax = Decimal::ZERO;
        let lines = addons
            .iter()
            .map(|addon| {
                addons_refund += addon.line_subtotal;
                addons_tax += addon.line_tax;
                AddonRefundLine {
                    listing_addon_id: addon.listing_addon_id,
                    name: addon.name.clone(),
                    line_subtotal: addon.line_subtotal,
                    line_tax: addon.line_tax,
                    refund_amount: addon.line_subtotal,
                    refund_tax: addon.line_tax,
                }
            })
            .collect();
        return (lines, addons_refund, stay_and_cleaning_tax + addons_tax);
    }

    if pct == Decimal::ZERO {
        let lines = addons
            .iter()
            .map(|addon| AddonRefundLine {
                listing_addon_id: addon.listing_addon_id,
                name: addon.name.clone(),
                line_subtotal: addon.line_subtotal,
                line_tax: addon.line_tax,
                refund_amount: Decimal::ZERO,
                refund_tax: Decimal::ZERO,
            })
            .collect();
        return (lines, Decimal::ZERO, stay_and_cleaning_tax);
    }

    let mut lines = Vec::with_capacity(addons.len());
    let mut addons_refund = Decimal::ZERO;
    let mut taxable_addons_refund = Decimal::ZERO;
    let mut max_addons_tax = Decimal::ZERO;
    let mut sum_line_tax = Decimal::ZERO;

    for addon in addons {
        let refund_amount = round_currency(addon.line_subtotal * pct).min(addon.line_subtotal);
        let refund_tax = if addon.is_taxable {
            round_currency(refund_amount * tax_rate).min(addon.line_tax)
        } else {
            Decimal::ZERO
        };

        addons_refund += refund_amount;
        if addon.is_taxable {
            taxable_addons_refund += refund_amount;
        }
        max_addons_tax += addon.line_tax;
        sum_line_tax += refund_tax;

        lines.push(AddonRefundLine {
            listing_addon_id: addon.listing_addon_id,
            name: addon.name.clone(),
            line_subtotal: addon.line_subtotal,
            line_tax: addon.line_tax,
            refund_amount,
            refund_tax,
        });
    }

    let combined_tax =
        round_currency((stay_and_cleaning_refund_base + taxable_addons_refund) * tax_rate);
    let expected_addons_tax = if max_addons_tax <= Decimal::ZERO {
        Decimal::ZERO
    } else {
        (combined_tax - stay_and_cleaning_tax).clamp(Decimal::ZERO, max_addons_tax)
    };
    let mut remainder = expected_addons_tax - sum_line_tax;

    if remainder != Decimal::ZERO {
        for (line, source) in lines
            .iter_mut()
            .zip(addons.iter())
            .rev()
            .filter(|(_, src)| src.is_taxable)
        {
            if remainder > Decimal::ZERO {
                let headroom = source.line_tax - line.refund_tax;
                let add = remainder.min(headroom);
                line.refund_tax += add;
                remainder -= add;
            } else {
                let take = (-remainder).min(line.refund_tax);
                line.refund_tax -= take;
                remainder += take;
            }
            if remainder == Decimal::ZERO {
                break;
            }
        }
    }

    let reconciled_addons_tax = lines
        .iter()
        .fold(Decimal::ZERO, |acc, line| acc + line.refund_tax);
    (
        lines,
        addons_refund,
        stay_and_cleaning_tax + reconciled_addons_tax,
    )
}

fn quote_at_pct(amounts: &RefundableAmounts, pct: Decimal) -> RefundQuote {
    let accommodation_refund = round_currency(amounts.accommodation_net * pct);
    let cleaning_refund = amounts.cleaning_fee;
    let deposit_refund = amounts.damage_deposit;
    let stay_and_cleaning_refund_base = accommodation_refund + cleaning_refund;

    let (addon_refunds, addons_refund, tax_refund) = quote_addon_refund_lines_with_base(
        &amounts.addons,
        pct,
        amounts.tax_rate,
        stay_and_cleaning_refund_base,
    );

    let platform_fee_refund = if pct == Decimal::ONE {
        amounts.platform_fee
    } else {
        Decimal::ZERO
    };

    let refund_total = accommodation_refund
        + cleaning_refund
        + deposit_refund
        + addons_refund
        + tax_refund
        + platform_fee_refund;
    let retained_total = amounts.total_price - refund_total;

    RefundQuote {
        policy_pct: pct,
        accommodation_refund,
        cleaning_refund,
        deposit_refund,
        addons_refund,
        tax_refund,
        platform_fee_refund,
        addon_refunds,
        refund_total,
        retained_total,
    }
}

/// Evaluates a full 100% refund quote for a host-initiated cancellation,
/// returning all accommodation, cleaning fee, deposit, platform fee, add-on
/// lines, and statutory taxes.
pub fn quote_host_cancellation(amounts: RefundableAmounts) -> RefundQuote {
    quote_at_pct(&amounts, Decimal::ONE)
}

/// Runtime dispatch evaluating cancellation refund quote from persisted policy enum.
pub fn quote_refund(
    policy: CancellationPolicy,
    amounts: RefundableAmounts,
    booked_at: DateTime<Utc>,
    check_in: NaiveDate,
    cancelled_at: DateTime<Utc>,
) -> Result<RefundQuote, CancellationError> {
    match policy {
        CancellationPolicy::Flexible => RefundCalculator::<Flexible>::new(amounts)
            .at(booked_at, check_in, cancelled_at)
            .map(|c| c.quote()),
        CancellationPolicy::Moderate => RefundCalculator::<Moderate>::new(amounts)
            .at(booked_at, check_in, cancelled_at)
            .map(|c| c.quote()),
        CancellationPolicy::Strict => RefundCalculator::<Strict>::new(amounts)
            .at(booked_at, check_in, cancelled_at)
            .map(|c| c.quote()),
        CancellationPolicy::Firm => RefundCalculator::<Firm>::new(amounts)
            .at(booked_at, check_in, cancelled_at)
            .map(|c| c.quote()),
        CancellationPolicy::Limited => RefundCalculator::<Limited>::new(amounts)
            .at(booked_at, check_in, cancelled_at)
            .map(|c| c.quote()),
    }
}

#[cfg(test)]
mod promo {
    use super::*;
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    /// The worked example with 10% off the stay and cleaning: 810.00 stay, 90.00
    /// cleaning, 135.00 tax, 40.50 platform fee, 200.00 deposit, 1,275.50 total.
    fn amounts() -> RefundableAmounts {
        RefundableAmounts::new(
            dec!(810.00),
            dec!(90.00),
            dec!(200.00),
            dec!(40.50),
            dec!(0.15),
            dec!(1275.50),
        )
    }

    fn quote(policy: CancellationPolicy, days_ahead: i64) -> RefundQuote {
        let cancelled_at = Utc
            .with_ymd_and_hms(2030, 1, 10, 12, 0, 0)
            .single()
            .expect("valid time");
        let check_in = cancelled_at.date_naive() + chrono::Duration::days(days_ahead);
        let booked_at = cancelled_at - chrono::Duration::days(30);
        quote_refund(policy, amounts(), booked_at, check_in, cancelled_at).expect("quote")
    }

    #[test]
    fn a_full_refund_returns_exactly_what_a_promo_guest_paid() {
        let q = quote(CancellationPolicy::Flexible, 10);
        assert_eq!(q.refund_total, dec!(1275.50));
        assert_eq!(q.retained_total, Decimal::ZERO);
    }

    #[test]
    fn a_partial_refund_adds_up_with_a_promo_and_never_goes_negative() {
        let q = quote(CancellationPolicy::Moderate, 3);
        assert_eq!(q.accommodation_refund, dec!(405.00));
        assert_eq!(q.cleaning_refund, dec!(90.00));
        assert_eq!(q.refund_total + q.retained_total, dec!(1275.50));
        assert!(q.retained_total >= Decimal::ZERO);
    }
}

#[cfg(test)]
mod addon_refund_tests {
    use super::*;
    use crate::addon::{AddonLineInput, AddonPricingUnit, calculate_addon_line};
    use crate::pricing::BookingCalculator;
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    fn sample_addons() -> Result<Vec<RefundableAddon>, Box<dyn std::error::Error>> {
        let chef = calculate_addon_line(&AddonLineInput {
            listing_addon_id: Uuid::new_v4(),
            catalogue_id: None,
            name: "Private Chef".to_string(),
            pricing_unit: AddonPricingUnit::PerStay,
            unit_price_listing: Some(dec!(200.00)),
            quantity: 1,
            nights: 3,
            guests: 2,
            service_date: None,
            guest_note: None,
            is_taxable: true,
            exchange_rate: Decimal::ONE,
            tax_rate: dec!(0.15),
        })?;
        let transfer = calculate_addon_line(&AddonLineInput {
            listing_addon_id: Uuid::new_v4(),
            catalogue_id: None,
            name: "Airport Transfer".to_string(),
            pricing_unit: AddonPricingUnit::PerTrip,
            unit_price_listing: Some(dec!(80.00)),
            quantity: 1,
            nights: 3,
            guests: 2,
            service_date: None,
            guest_note: None,
            is_taxable: false,
            exchange_rate: Decimal::ONE,
            tax_rate: dec!(0.15),
        })?;
        Ok(vec![
            RefundableAddon::from(&chef),
            RefundableAddon::from(&transfer),
        ])
    }

    fn amounts_with_addons() -> Result<RefundableAmounts, Box<dyn std::error::Error>> {
        // Stay: 1000.00, Cleaning: 100.00, Deposit: 250.00, Add-ons: 200 (taxable) + 80 (exempt) = 280.00
        // Taxable base = 1000 + 100 + 200 = 1300 -> tax = 195.00 (150 + 15 + 30)
        // Platform fee = 5% of 1000 = 50.00
        // Total = 1000 + 100 + 280 + 195 + 50 + 250 = 1875.00
        let addons = sample_addons()?;
        Ok(RefundableAmounts::new(
            dec!(1000.00),
            dec!(100.00),
            dec!(250.00),
            dec!(50.00),
            dec!(0.15),
            dec!(1875.00),
        )
        .with_addons(addons))
    }

    #[test]
    fn zero_addon_regression_leaves_refund_quote_unchanged()
    -> Result<(), Box<dyn std::error::Error>> {
        let check_in = NaiveDate::from_ymd_opt(2030, 6, 15).ok_or("bad date")?;
        let cancelled_at = Utc
            .with_ymd_and_hms(2030, 6, 12, 12, 0, 0)
            .single()
            .ok_or("bad time")?;
        let booked_at = cancelled_at - chrono::Duration::days(30);
        let amounts = RefundableAmounts::new(
            dec!(1000.00),
            dec!(100.00),
            dec!(250.00),
            dec!(50.00),
            dec!(0.15),
            dec!(1565.00),
        );
        let quote = quote_refund(
            CancellationPolicy::Moderate,
            amounts,
            booked_at,
            check_in,
            cancelled_at,
        )?;
        assert_eq!(quote.policy_pct, dec!(0.50));
        assert_eq!(quote.addons_refund, Decimal::ZERO);
        assert!(quote.addon_refunds.is_empty());
        assert_eq!(quote.refund_total + quote.retained_total, dec!(1565.00));
        Ok(())
    }

    #[test]
    fn all_five_policies_refund_addons_at_accommodation_pct()
    -> Result<(), Box<dyn std::error::Error>> {
        let check_in = NaiveDate::from_ymd_opt(2030, 7, 20).ok_or("bad date")?;
        let check_in_utc = Utc
            .with_ymd_and_hms(2030, 7, 20, 20, 0, 0)
            .single()
            .ok_or("bad time")?;
        let booked_30d = check_in_utc - chrono::Duration::days(30);
        let base_amounts = amounts_with_addons()?;

        // (policy, hours_before_check_in, hours_since_booking, expected_pct)
        let cases = [
            // Flexible: >=24h -> 100%, <24h -> 0%
            (CancellationPolicy::Flexible, 25, 29 * 24, dec!(1)),
            (CancellationPolicy::Flexible, 12, 29 * 24, dec!(0)),
            // Moderate: >=5d -> 100%, 24h..5d -> 50%, <24h -> 0%
            (CancellationPolicy::Moderate, 6 * 24, 24 * 24, dec!(1)),
            (CancellationPolicy::Moderate, 3 * 24, 27 * 24, dec!(0.50)),
            (CancellationPolicy::Moderate, 12, 29 * 24, dec!(0)),
            // Strict: <=48h grace & >=14d ahead -> 100%, >=7d -> 50%, <7d -> 0%
            (CancellationPolicy::Strict, 29 * 24, 24, dec!(1)),
            (CancellationPolicy::Strict, 10 * 24, 20 * 24, dec!(0.50)),
            (CancellationPolicy::Strict, 5 * 24, 25 * 24, dec!(0)),
            // Firm: >=30d -> 100%, 7..30d -> 50%, <7d -> 0%
            (CancellationPolicy::Firm, 30 * 24, 10 * 24, dec!(1)),
            (CancellationPolicy::Firm, 10 * 24, 20 * 24, dec!(0.50)),
            (CancellationPolicy::Firm, 4 * 24, 26 * 24, dec!(0)),
            // Limited: >=14d -> 100%, 7..14d -> 50%, <7d -> 0%
            (CancellationPolicy::Limited, 14 * 24, 16 * 24, dec!(1)),
            (CancellationPolicy::Limited, 10 * 24, 20 * 24, dec!(0.50)),
            (CancellationPolicy::Limited, 3 * 24, 27 * 24, dec!(0)),
        ];

        for (policy, hours_before, hours_since_booking, expected_pct) in cases {
            let cancel_at = check_in_utc - chrono::Duration::hours(hours_before);
            let booked_at = cancel_at - chrono::Duration::hours(hours_since_booking);
            let quote = quote_refund(policy, base_amounts.clone(), booked_at, check_in, cancel_at)?;

            assert_eq!(quote.policy_pct, expected_pct, "{policy:?}");
            assert_eq!(quote.addon_refunds.len(), 2, "{policy:?}");
            assert_eq!(
                quote.refund_total + quote.retained_total,
                dec!(1875.00),
                "{policy:?}"
            );

            if expected_pct == dec!(1) {
                assert_eq!(quote.addons_refund, dec!(280.00));
                assert_eq!(quote.addon_refunds[0].refund_amount, dec!(200.00));
                assert_eq!(quote.addon_refunds[0].refund_tax, dec!(30.00));
                assert_eq!(quote.addon_refunds[1].refund_amount, dec!(80.00));
                assert_eq!(quote.addon_refunds[1].refund_tax, dec!(0));
                assert_eq!(quote.refund_total, dec!(1875.00));
                assert_eq!(quote.retained_total, dec!(0));
            } else if expected_pct == dec!(0.50) {
                assert_eq!(quote.addons_refund, dec!(140.00));
                assert_eq!(quote.addon_refunds[0].refund_amount, dec!(100.00));
                assert_eq!(quote.addon_refunds[0].refund_tax, dec!(15.00));
                assert_eq!(quote.addon_refunds[1].refund_amount, dec!(40.00));
                assert_eq!(quote.addon_refunds[1].refund_tax, dec!(0));
                // Stay refund 500 + Cleaning 100 + Addon taxable refund 100 = 700 -> tax = 105.00
                assert_eq!(quote.tax_refund, dec!(105.00));
                // Refund total = 500 + 100 + 250 + 140 + 105 = 1095.00; retained = 780.00
                assert_eq!(quote.refund_total, dec!(1095.00));
                assert_eq!(quote.retained_total, dec!(780.00));
            } else {
                assert_eq!(quote.addons_refund, dec!(0.00));
                assert_eq!(quote.addon_refunds[0].refund_amount, dec!(0.00));
                assert_eq!(quote.addon_refunds[0].refund_tax, dec!(0.00));
                assert_eq!(quote.addon_refunds[1].refund_amount, dec!(0.00));
                assert_eq!(quote.addon_refunds[1].refund_tax, dec!(0.00));
                // Cleaning 100 -> tax 15.00
                assert_eq!(quote.tax_refund, dec!(15.00));
                // Refund total = 100 + 250 + 15 = 365.00; retained = 1510.00 (1000 stay + 280 addons + 180 tax + 50 fee)
                assert_eq!(quote.refund_total, dec!(365.00));
                assert_eq!(quote.retained_total, dec!(1510.00));
            }
        }

        // Host cancellation always refunds 100% including all add-ons and taxes
        let host_quote = quote_host_cancellation(base_amounts);
        assert_eq!(host_quote.policy_pct, dec!(1));
        assert_eq!(host_quote.addons_refund, dec!(280.00));
        assert_eq!(host_quote.tax_refund, dec!(195.00));
        assert_eq!(host_quote.refund_total, dec!(1875.00));
        assert_eq!(host_quote.retained_total, Decimal::ZERO);
        let _ = booked_30d;
        Ok(())
    }

    #[test]
    fn partial_addon_refund_reconciles_one_cent_tax_remainder()
    -> Result<(), Box<dyn std::error::Error>> {
        let l1 = calculate_addon_line(&AddonLineInput {
            listing_addon_id: Uuid::new_v4(),
            catalogue_id: None,
            name: "Item 1".to_string(),
            pricing_unit: AddonPricingUnit::PerStay,
            unit_price_listing: Some(dec!(10.03)),
            quantity: 1,
            nights: 1,
            guests: 1,
            service_date: None,
            guest_note: None,
            is_taxable: true,
            exchange_rate: Decimal::ONE,
            tax_rate: dec!(0.15),
        })?;
        let l2 = calculate_addon_line(&AddonLineInput {
            listing_addon_id: Uuid::new_v4(),
            catalogue_id: None,
            name: "Item 2".to_string(),
            pricing_unit: AddonPricingUnit::PerStay,
            unit_price_listing: Some(dec!(10.03)),
            quantity: 1,
            nights: 1,
            guests: 1,
            service_date: None,
            guest_note: None,
            is_taxable: true,
            exchange_rate: Decimal::ONE,
            tax_rate: dec!(0.15),
        })?;

        let calc = BookingCalculator::with_subtotal(dec!(100.00), 1, dec!(100.00))
            .apply_discounts(None, None)
            .apply_early_bird(None)
            .apply_promo(None)
            .apply_taxes_with_addons(dec!(0.15), vec![l1, l2])
            .finalize();

        let refundable: Vec<RefundableAddon> =
            calc.addons.iter().map(RefundableAddon::from).collect();
        let amounts = RefundableAmounts::new(
            calc.discounted_subtotal,
            calc.cleaning_net,
            calc.damage_deposit,
            calc.platform_fee,
            calc.tax_rate,
            calc.total_price,
        )
        .with_addons(refundable);

        let check_in = NaiveDate::from_ymd_opt(2030, 8, 10).ok_or("bad date")?;
        let check_in_utc = Utc
            .with_ymd_and_hms(2030, 8, 10, 20, 0, 0)
            .single()
            .ok_or("bad time")?;
        let cancel_at = check_in_utc - chrono::Duration::days(3);
        let booked_at = cancel_at - chrono::Duration::days(30);

        // Moderate @ 3 days = 50%:
        // Stay refund = 50.00 (tax = 7.50)
        // Addon1 refund = 5.02, Addon2 refund = 5.02 -> taxable addons refund = 10.04
        // Combined tax = round(60.04 * 0.15) = round(9.006) = 9.01 -> addons tax = 1.51
        let quote = quote_refund(
            CancellationPolicy::Moderate,
            amounts,
            booked_at,
            check_in,
            cancel_at,
        )?;
        assert_eq!(quote.addons_refund, dec!(10.04));
        assert_eq!(quote.tax_refund, dec!(9.01));
        assert_eq!(quote.addon_refunds[0].refund_tax, dec!(0.75));
        assert_eq!(quote.addon_refunds[1].refund_tax, dec!(0.76));
        assert_eq!(quote.refund_total + quote.retained_total, calc.total_price);

        // Standalone helper matches zero stay base
        let standalone = quote_addon_refund_lines(
            &calc
                .addons
                .iter()
                .map(RefundableAddon::from)
                .collect::<Vec<_>>(),
            dec!(0.50),
            dec!(0.15),
        );
        assert_eq!(standalone.len(), 2);
        assert_eq!(
            standalone[0].refund_tax + standalone[1].refund_tax,
            dec!(1.51)
        );
        Ok(())
    }
}
