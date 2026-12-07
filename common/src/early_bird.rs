//! Early-bird discounts (#146): rules a host sets per listing that take a
//! percentage off a stay booked early enough.
//!
//! Two kinds exist:
//! - **Lead time**: booked at least `lead_days` before check-in, `percent` off
//!   every night.
//! - **Booking deadline**: booked on or before `book_by`, `percent` off only the
//!   nights in `[window_start, window_end]`.
//!
//! Everything here is pure: no I/O, and no clock. The date a stay is booked
//! (`booked_on`, Jamaica time) is always passed in. [`amount`] is the only place
//! the discount formula exists.

use std::cmp::Reverse;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Most live (not deleted) rules one listing may have.
pub const MAX_RULES_PER_LISTING: i64 = 20;

/// Longest lead time a rule may ask for, in days.
pub const MAX_LEAD_DAYS: i32 = 1095;

/// What a rule offers, with the fields its kind needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EarlyBirdKind {
    /// Booked at least `lead_days` before check-in: every night is discounted.
    LeadTime {
        /// Days between the booking date and check-in, at least.
        lead_days: i32,
    },
    /// Booked on or before `book_by`: only nights in the window are discounted.
    BookingDeadline {
        /// Last booking date that qualifies (inclusive).
        book_by: NaiveDate,
        /// First discounted night (inclusive).
        window_start: NaiveDate,
        /// Last discounted night (inclusive).
        window_end: NaiveDate,
    },
}

impl EarlyBirdKind {
    /// The stored name of this kind (`lead_time` or `booking_deadline`).
    pub fn name(&self) -> &'static str {
        match self {
            Self::LeadTime { .. } => "lead_time",
            Self::BookingDeadline { .. } => "booking_deadline",
        }
    }
}

/// A rule as it is matched: an offered row of `listing_early_bird_rule`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EarlyBirdRule {
    /// The rule's id.
    pub id: Uuid,
    /// What it offers.
    pub kind: EarlyBirdKind,
    /// Percentage off, `0 < percent < 100`.
    pub percent: Decimal,
    /// When it was created; the earlier rule wins a tie.
    pub created_at: DateTime<Utc>,
}

/// The immutable copy of a rule saved on a booking, request or change snapshot,
/// so later edits to the rule can't reprice them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct EarlyBirdTerms {
    /// The rule this copy came from.
    pub rule_id: Uuid,
    /// What it offered.
    #[serde(flatten)]
    pub kind: EarlyBirdKind,
    /// Percentage off.
    #[schema(value_type = String, example = "10")]
    pub percent: Decimal,
}

impl From<&EarlyBirdRule> for EarlyBirdTerms {
    fn from(rule: &EarlyBirdRule) -> Self {
        Self {
            rule_id: rule.id,
            kind: rule.kind.clone(),
            percent: rule.percent,
        }
    }
}

/// The rule chosen for a stay and the amount it takes off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedEarlyBird {
    /// The rule's terms.
    pub terms: EarlyBirdTerms,
    /// Amount off, in the payment currency (`0 ≤ amount ≤ A`).
    pub amount: Decimal,
}

/// A stay as the early-bird step sees it, in the payment currency.
///
/// Built once per priced stay. It keeps a running total over the nights, so a
/// deadline window's share is a lookup, not a pass over every night.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EarlyBirdStay {
    check_in: NaiveDate,
    nights: Vec<(NaiveDate, Decimal)>,
    prefix: Vec<Decimal>,
    sub_total: Decimal,
    after_length_discount: Decimal,
}

impl EarlyBirdStay {
    /// A stay from its nights (date and amount, including extra-guest fees,
    /// in date order), its subtotal `S` and the amount left after the
    /// weekly or monthly discount `A`.
    pub fn new(
        check_in: NaiveDate,
        mut nights: Vec<(NaiveDate, Decimal)>,
        sub_total: Decimal,
        after_length_discount: Decimal,
    ) -> Self {
        nights.sort_by_key(|(date, _)| *date);
        let prefix = std::iter::once(Decimal::ZERO)
            .chain(nights.iter().scan(Decimal::ZERO, |running, (_, amount)| {
                *running += *amount;
                Some(*running)
            }))
            .collect();
        Self {
            check_in,
            nights,
            prefix,
            sub_total,
            after_length_discount,
        }
    }

    /// First night of the stay.
    pub fn check_in(&self) -> NaiveDate {
        self.check_in
    }

    /// Each night's date and amount, in date order.
    pub fn nights(&self) -> &[(NaiveDate, Decimal)] {
        &self.nights
    }

    /// The stay subtotal `S` (nights plus extra-guest fees).
    pub fn sub_total(&self) -> Decimal {
        self.sub_total
    }

    /// `A`: the subtotal after the weekly or monthly discount.
    pub fn after_length_discount(&self) -> Decimal {
        self.after_length_discount
    }

    /// `W`: the total of the nights dated in `[start, end]`.
    fn window_total(&self, start: NaiveDate, end: NaiveDate) -> Decimal {
        let lo = self.nights.partition_point(|(date, _)| *date < start);
        let hi = self.nights.partition_point(|(date, _)| *date <= end);
        match (self.prefix.get(hi), self.prefix.get(lo)) {
            (Some(upper), Some(lower)) if hi > lo => *upper - *lower,
            _ => Decimal::ZERO,
        }
    }
}

/// A rule as a host submits it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct EarlyBirdRuleInput {
    /// What it offers.
    #[serde(flatten)]
    pub kind: EarlyBirdKind,
    /// Percentage off.
    #[schema(value_type = String, example = "10")]
    pub percent: Decimal,
}

/// Where a rule stands in its listing manager's list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EarlyBirdRuleStatus {
    /// Offered to guests.
    Active,
    /// Paused by the host; it can be resumed.
    Paused,
    /// A deadline rule whose deadline or window has passed. It is never
    /// offered again and can't be resumed; it still counts toward the limit.
    Expired,
}

/// A rule as its listing's manager sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct EarlyBirdRuleDto {
    /// The rule's id.
    pub id: Uuid,
    /// What it offers.
    #[serde(flatten)]
    pub kind: EarlyBirdKind,
    /// Percentage off.
    #[schema(value_type = String, example = "10")]
    pub percent: Decimal,
    /// False while the host has paused it.
    pub is_active: bool,
    /// Where it stands today.
    pub status: EarlyBirdRuleStatus,
    /// When it was created.
    pub created_at: DateTime<Utc>,
    /// Last change.
    pub updated_at: DateTime<Utc>,
}

impl EarlyBirdRuleDto {
    /// The manager's view of `rule` on `today` (Jamaica date). An expired rule
    /// shows as expired even when paused, since it can't be resumed.
    pub fn new(
        rule: &EarlyBirdRule,
        is_active: bool,
        updated_at: DateTime<Utc>,
        today: NaiveDate,
    ) -> Self {
        let status = if !is_offered(rule, today) {
            EarlyBirdRuleStatus::Expired
        } else if is_active {
            EarlyBirdRuleStatus::Active
        } else {
            EarlyBirdRuleStatus::Paused
        };
        Self {
            id: rule.id,
            kind: rule.kind.clone(),
            percent: rule.percent,
            is_active,
            status,
            created_at: rule.created_at,
            updated_at,
        }
    }
}

/// What a guest sees of an offered rule: its terms only, without its id,
/// state or timestamps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct EarlyBirdOffer {
    /// What it offers.
    #[serde(flatten)]
    pub kind: EarlyBirdKind,
    /// Percentage off.
    #[schema(value_type = String, example = "10")]
    pub percent: Decimal,
}

impl From<&EarlyBirdRule> for EarlyBirdOffer {
    fn from(rule: &EarlyBirdRule) -> Self {
        Self {
            kind: rule.kind.clone(),
            percent: rule.percent,
        }
    }
}

/// A rule edit: new terms, a pause or resume, or both.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateEarlyBirdRuleRequest {
    /// Replacement terms. The kind must stay the same.
    #[serde(default)]
    pub terms: Option<EarlyBirdRuleInput>,
    /// `false` pauses the rule, `true` resumes it.
    #[serde(default)]
    pub is_active: Option<bool>,
}

/// Why a rule was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EarlyBirdRuleError {
    /// The percentage isn't above 0 and below 100.
    #[error("The discount must be more than 0% and less than 100%.")]
    InvalidPercent,
    /// The percentage has more than 2 decimal places.
    #[error("The discount can have at most 2 decimal places.")]
    TooManyDecimals,
    /// The lead time isn't between 1 and [`MAX_LEAD_DAYS`].
    #[error("Days ahead must be between 1 and 1095.")]
    InvalidLeadDays,
    /// The window starts after it ends.
    #[error("The discounted nights must start on or before they end.")]
    InvalidWindow,
    /// The window ended before today, so it can never apply.
    #[error("The discounted nights have already passed.")]
    WindowEnded,
    /// An edit tried to change a rule's kind; delete it and create a new one.
    #[error("A rule's type can't be changed. Delete it and add a new one.")]
    KindImmutable,
}

impl EarlyBirdRuleError {
    /// The error code returned to clients.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidPercent => "EARLY_BIRD_INVALID_PERCENT",
            Self::TooManyDecimals => "EARLY_BIRD_TOO_MANY_DECIMALS",
            Self::InvalidLeadDays => "EARLY_BIRD_INVALID_LEAD_DAYS",
            Self::InvalidWindow => "EARLY_BIRD_INVALID_WINDOW",
            Self::WindowEnded => "EARLY_BIRD_WINDOW_ENDED",
            Self::KindImmutable => "EARLY_BIRD_KIND_IMMUTABLE",
        }
    }
}

/// Why an early-bird amount couldn't be worked out. Never answered with "no
/// discount": the caller fails the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EarlyBirdError {
    /// Saved terms are invalid (stored JSON is untrusted).
    #[error("saved early-bird terms are invalid")]
    CorruptTerms,
    /// The amounts are too large to calculate with.
    #[error("early-bird amount overflowed")]
    Overflow,
}

/// Checks a rule a host submits. `today` is the Jamaica date.
pub fn validate_rule(
    input: &EarlyBirdRuleInput,
    today: NaiveDate,
) -> Result<(), EarlyBirdRuleError> {
    check_percent(input.percent)?;
    match input.kind {
        EarlyBirdKind::LeadTime { lead_days } => check_lead_days(lead_days),
        EarlyBirdKind::BookingDeadline {
            window_start,
            window_end,
            ..
        } => check_window(window_start, window_end).and_then(|()| {
            (window_end >= today)
                .then_some(())
                .ok_or(EarlyBirdRuleError::WindowEnded)
        }),
    }
}

fn check_percent(percent: Decimal) -> Result<(), EarlyBirdRuleError> {
    if percent <= Decimal::ZERO || percent >= Decimal::ONE_HUNDRED {
        return Err(EarlyBirdRuleError::InvalidPercent);
    }
    (percent.normalize().scale() <= 2)
        .then_some(())
        .ok_or(EarlyBirdRuleError::TooManyDecimals)
}

fn check_lead_days(lead_days: i32) -> Result<(), EarlyBirdRuleError> {
    (1..=MAX_LEAD_DAYS)
        .contains(&lead_days)
        .then_some(())
        .ok_or(EarlyBirdRuleError::InvalidLeadDays)
}

fn check_window(start: NaiveDate, end: NaiveDate) -> Result<(), EarlyBirdRuleError> {
    (start <= end)
        .then_some(())
        .ok_or(EarlyBirdRuleError::InvalidWindow)
}

/// Whether a rule is still offered on `today`: a lead-time rule always is, a
/// deadline rule until its deadline or window has passed. Paused and deleted
/// rules are filtered out by the database.
pub fn is_offered(rule: &EarlyBirdRule, today: NaiveDate) -> bool {
    match rule.kind {
        EarlyBirdKind::LeadTime { .. } => true,
        EarlyBirdKind::BookingDeadline {
            book_by,
            window_end,
            ..
        } => book_by >= today && window_end >= today,
    }
}

/// The amount a rule takes off `stay`, rounded once to 2 places and kept
/// within `0 ≤ E ≤ A`. It doesn't check whether the rule matches.
///
/// ```text
/// lead time:  E = round(A × p / 100)
/// deadline:   E = round(A × W × p / (S × 100))
/// ```
pub fn amount(
    kind: &EarlyBirdKind,
    percent: Decimal,
    stay: &EarlyBirdStay,
) -> Result<Decimal, EarlyBirdError> {
    let a = stay.after_length_discount;
    let s = stay.sub_total;
    if a <= Decimal::ZERO || s <= Decimal::ZERO {
        return Ok(Decimal::ZERO);
    }
    let (numerator, denominator) = match *kind {
        EarlyBirdKind::LeadTime { .. } => (a.checked_mul(percent), Some(Decimal::ONE_HUNDRED)),
        EarlyBirdKind::BookingDeadline {
            window_start,
            window_end,
            ..
        } => {
            let w = stay.window_total(window_start, window_end);
            (
                a.checked_mul(w).and_then(|aw| aw.checked_mul(percent)),
                s.checked_mul(Decimal::ONE_HUNDRED),
            )
        }
    };
    numerator
        .zip(denominator)
        .and_then(|(n, d)| n.checked_div(d))
        .map(|e| e.round_dp(2).clamp(Decimal::ZERO, a))
        .ok_or(EarlyBirdError::Overflow)
}

/// Whether a rule applies to a stay booked on `booked_on` (before its amount).
fn matches(rule: &EarlyBirdRule, check_in: NaiveDate, booked_on: NaiveDate) -> bool {
    match rule.kind {
        EarlyBirdKind::LeadTime { lead_days } => {
            (check_in - booked_on).num_days() >= i64::from(lead_days)
        }
        EarlyBirdKind::BookingDeadline { book_by, .. } => booked_on <= book_by,
    }
}

/// The best rule for a stay booked on `booked_on`: the largest amount, then the
/// earliest `created_at`, then the lowest `id`. A rule worth 0 doesn't count.
pub fn select(
    rules: &[EarlyBirdRule],
    stay: &EarlyBirdStay,
    booked_on: NaiveDate,
) -> Result<Option<AppliedEarlyBird>, EarlyBirdError> {
    let candidates = rules
        .iter()
        .filter(|rule| matches(rule, stay.check_in, booked_on))
        .map(|rule| amount(&rule.kind, rule.percent, stay).map(|e| (rule, e)))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(candidates
        .into_iter()
        .filter(|(_, e)| *e > Decimal::ZERO)
        .max_by_key(|(rule, e)| (*e, Reverse(rule.created_at), Reverse(rule.id)))
        .map(|(rule, e)| AppliedEarlyBird {
            terms: EarlyBirdTerms::from(rule),
            amount: e,
        }))
}

/// Re-applies a booking's saved terms to a repriced stay on the same dates
/// (spec D2), without matching them again. The terms are kept even when the
/// amount rounds to 0. Invalid stored terms are an error, never "no discount".
pub fn reapply(
    terms: &EarlyBirdTerms,
    stay: &EarlyBirdStay,
) -> Result<AppliedEarlyBird, EarlyBirdError> {
    check_terms(terms)?;
    amount(&terms.kind, terms.percent, stay).map(|e| AppliedEarlyBird {
        terms: terms.clone(),
        amount: e,
    })
}

/// Checks terms read back from storage, which are untrusted.
pub fn check_terms(terms: &EarlyBirdTerms) -> Result<(), EarlyBirdError> {
    let valid = check_percent(terms.percent).is_ok()
        && match terms.kind {
            EarlyBirdKind::LeadTime { lead_days } => check_lead_days(lead_days).is_ok(),
            EarlyBirdKind::BookingDeadline {
                window_start,
                window_end,
                ..
            } => check_window(window_start, window_end).is_ok(),
        };
    valid.then_some(()).ok_or(EarlyBirdError::CorruptTerms)
}

#[cfg(test)]
mod early_bird_tests {
    use super::*;
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    fn day(s: &str) -> NaiveDate {
        match NaiveDate::parse_from_str(s, "%Y-%m-%d") {
            Ok(d) => d,
            Err(e) => panic!("bad date {s}: {e}"),
        }
    }

    fn at(secs: i64) -> DateTime<Utc> {
        match Utc.timestamp_opt(1_900_000_000 + secs, 0).single() {
            Some(t) => t,
            None => panic!("bad time"),
        }
    }

    /// `n` nights from `check_in` at `rate`, with weekly `discount_pct` taken off.
    fn flat_stay(check_in: &str, n: i64, rate: Decimal, discount_pct: Decimal) -> EarlyBirdStay {
        let start = day(check_in);
        let nights: Vec<_> = (0..n)
            .map(|i| (start + chrono::Duration::days(i), rate))
            .collect();
        let s = rate * Decimal::from(n);
        let l = (s * discount_pct / dec!(100)).round_dp(2);
        EarlyBirdStay::new(start, nights, s, s - l)
    }

    fn lead(id: u128, days: i32, pct: Decimal) -> EarlyBirdRule {
        EarlyBirdRule {
            id: Uuid::from_u128(id),
            kind: EarlyBirdKind::LeadTime { lead_days: days },
            percent: pct,
            created_at: at(id as i64),
        }
    }

    fn deadline(id: u128, book_by: &str, start: &str, end: &str, pct: Decimal) -> EarlyBirdRule {
        EarlyBirdRule {
            id: Uuid::from_u128(id),
            kind: EarlyBirdKind::BookingDeadline {
                book_by: day(book_by),
                window_start: day(start),
                window_end: day(end),
            },
            percent: pct,
            created_at: at(id as i64),
        }
    }

    fn picked(
        rules: &[EarlyBirdRule],
        stay: &EarlyBirdStay,
        booked_on: &str,
    ) -> Option<(Uuid, Decimal)> {
        match select(rules, stay, day(booked_on)) {
            Ok(found) => found.map(|a| (a.terms.rule_id, a.amount)),
            Err(e) => panic!("select failed: {e}"),
        }
    }

    mod validation {
        use super::*;

        fn input(kind: EarlyBirdKind, pct: Decimal) -> EarlyBirdRuleInput {
            EarlyBirdRuleInput { kind, percent: pct }
        }

        fn lead_input(days: i32, pct: Decimal) -> EarlyBirdRuleInput {
            input(EarlyBirdKind::LeadTime { lead_days: days }, pct)
        }

        fn window_input(start: &str, end: &str) -> EarlyBirdRuleInput {
            input(
                EarlyBirdKind::BookingDeadline {
                    book_by: day("2030-03-31"),
                    window_start: day(start),
                    window_end: day(end),
                },
                dec!(10),
            )
        }

        const TODAY: &str = "2030-01-15";

        #[test]
        fn percent_bounds() {
            let today = day(TODAY);
            for (pct, expected) in [
                (dec!(0), Err(EarlyBirdRuleError::InvalidPercent)),
                (dec!(-5), Err(EarlyBirdRuleError::InvalidPercent)),
                (dec!(0.01), Ok(())),
                (dec!(99.99), Ok(())),
                (dec!(100), Err(EarlyBirdRuleError::InvalidPercent)),
                (dec!(12.345), Err(EarlyBirdRuleError::TooManyDecimals)),
                (dec!(12.300), Ok(())),
            ] {
                assert_eq!(
                    validate_rule(&lead_input(30, pct), today),
                    expected,
                    "{pct}"
                );
            }
        }

        #[test]
        fn lead_days_bounds() {
            let today = day(TODAY);
            for (days, expected) in [
                (0, Err(EarlyBirdRuleError::InvalidLeadDays)),
                (1, Ok(())),
                (1095, Ok(())),
                (1096, Err(EarlyBirdRuleError::InvalidLeadDays)),
            ] {
                assert_eq!(
                    validate_rule(&lead_input(days, dec!(10)), today),
                    expected,
                    "{days}"
                );
            }
        }

        #[test]
        fn window_rules() {
            let today = day(TODAY);
            assert_eq!(
                validate_rule(&window_input("2030-12-20", "2030-12-19"), today),
                Err(EarlyBirdRuleError::InvalidWindow)
            );
            assert_eq!(
                validate_rule(&window_input("2030-01-01", "2030-01-14"), today),
                Err(EarlyBirdRuleError::WindowEnded)
            );
            assert_eq!(
                validate_rule(&window_input("2030-01-01", TODAY), today),
                Ok(())
            );
            assert_eq!(
                validate_rule(&window_input("2030-12-20", "2030-12-20"), today),
                Ok(())
            );
        }

        #[test]
        fn codes_are_stable() {
            assert_eq!(
                EarlyBirdRuleError::InvalidPercent.code(),
                "EARLY_BIRD_INVALID_PERCENT"
            );
            assert_eq!(
                EarlyBirdRuleError::TooManyDecimals.code(),
                "EARLY_BIRD_TOO_MANY_DECIMALS"
            );
            assert_eq!(
                EarlyBirdRuleError::InvalidLeadDays.code(),
                "EARLY_BIRD_INVALID_LEAD_DAYS"
            );
            assert_eq!(
                EarlyBirdRuleError::InvalidWindow.code(),
                "EARLY_BIRD_INVALID_WINDOW"
            );
            assert_eq!(
                EarlyBirdRuleError::WindowEnded.code(),
                "EARLY_BIRD_WINDOW_ENDED"
            );
            assert_eq!(
                EarlyBirdRuleError::KindImmutable.code(),
                "EARLY_BIRD_KIND_IMMUTABLE"
            );
        }
    }

    mod offered {
        use super::*;

        #[test]
        fn deadline_rules_stop_being_offered_after_book_by_or_window_end() {
            let rule = deadline(1, "2030-03-31", "2030-12-20", "2031-01-05", dec!(10));
            assert!(is_offered(&rule, day("2030-03-31")));
            assert!(!is_offered(&rule, day("2030-04-01")));
            let late = deadline(2, "2031-02-01", "2030-12-20", "2031-01-05", dec!(10));
            assert!(is_offered(&late, day("2031-01-05")));
            assert!(!is_offered(&late, day("2031-01-06")));
            assert!(is_offered(&lead(3, 30, dec!(10)), day("2099-01-01")));
        }
    }

    mod matching {
        use super::*;

        #[test]
        fn lead_time_boundary_is_inclusive() {
            let stay = flat_stay("2030-04-01", 3, dec!(100), dec!(0));
            let rules = [lead(1, 30, dec!(10))];
            // 2030-03-02 → 30 days ahead.
            assert_eq!(
                picked(&rules, &stay, "2030-03-02"),
                Some((Uuid::from_u128(1), dec!(30.00)))
            );
            assert_eq!(picked(&rules, &stay, "2030-03-03"), None);
            assert_eq!(
                picked(&rules, &stay, "2030-04-01"),
                None,
                "check-in on booked_on"
            );
        }

        #[test]
        fn deadline_boundary_is_inclusive() {
            let stay = flat_stay("2030-12-20", 3, dec!(100), dec!(0));
            let rules = [deadline(
                1,
                "2030-03-31",
                "2030-12-20",
                "2031-01-05",
                dec!(10),
            )];
            assert_eq!(
                picked(&rules, &stay, "2030-03-31"),
                Some((Uuid::from_u128(1), dec!(30.00)))
            );
            assert_eq!(picked(&rules, &stay, "2030-04-01"), None);
        }

        #[test]
        fn window_nights_by_overlap() {
            let rules = [deadline(
                1,
                "2030-03-31",
                "2030-12-20",
                "2030-12-22",
                dec!(10),
            )];
            // Fully inside: 3 nights 20, 21, 22.
            let inside = flat_stay("2030-12-20", 3, dec!(100), dec!(0));
            assert_eq!(
                picked(&rules, &inside, "2030-01-01").map(|p| p.1),
                Some(dec!(30.00))
            );
            // Starts before: 18, 19 outside; 20, 21, 22 in; 23 outside.
            let around = flat_stay("2030-12-18", 6, dec!(100), dec!(0));
            assert_eq!(
                picked(&rules, &around, "2030-01-01").map(|p| p.1),
                Some(dec!(30.00))
            );
            // Only the window's last night: 22 in, 23 out. Check-out day isn't a night.
            let tail = flat_stay("2030-12-22", 2, dec!(100), dec!(0));
            assert_eq!(
                picked(&rules, &tail, "2030-01-01").map(|p| p.1),
                Some(dec!(10.00))
            );
            // Check-out on window_start: no night inside.
            let before = flat_stay("2030-12-17", 3, dec!(100), dec!(0));
            assert_eq!(picked(&rules, &before, "2030-01-01"), None);
            // Fully after.
            let after = flat_stay("2030-12-23", 3, dec!(100), dec!(0));
            assert_eq!(picked(&rules, &after, "2030-01-01"), None);
        }
    }

    mod amounts {
        use super::*;

        #[test]
        fn deadline_share_weights_seasonal_nights() {
            // 4 nights: 100, 100 outside; 300, 300 inside the window.
            let start = day("2030-12-18");
            let nights = vec![
                (start, dec!(100)),
                (start + chrono::Duration::days(1), dec!(100)),
                (start + chrono::Duration::days(2), dec!(300)),
                (start + chrono::Duration::days(3), dec!(300)),
            ];
            let stay = EarlyBirdStay::new(start, nights, dec!(800), dec!(800));
            let kind = deadline(1, "2030-03-31", "2030-12-20", "2030-12-31", dec!(10)).kind;
            // 800 × 600 × 10 / (800 × 100) = 60.
            assert_eq!(amount(&kind, dec!(10), &stay), Ok(dec!(60.00)));
        }

        #[test]
        fn deadline_share_with_extra_guests_and_a_weekly_discount() {
            // 8 nights at 200 + 25 extra-guest fee = 225; weekly 10%.
            let stay = flat_stay("2030-12-16", 8, dec!(225), dec!(10));
            assert_eq!(stay.sub_total(), dec!(1800));
            assert_eq!(stay.after_length_discount(), dec!(1620.00));
            // Window covers 20..23 = 4 nights → W = 900; 1620 × 900 × 15 / (1800 × 100) = 121.50.
            let kind = deadline(1, "2030-03-31", "2030-12-20", "2030-12-23", dec!(15)).kind;
            assert_eq!(amount(&kind, dec!(15), &stay), Ok(dec!(121.50)));
        }

        #[test]
        fn lead_time_uses_a_after_the_length_discount() {
            let stay = flat_stay("2030-12-16", 8, dec!(225), dec!(10));
            let kind = EarlyBirdKind::LeadTime { lead_days: 30 };
            assert_eq!(amount(&kind, dec!(12.5), &stay), Ok(dec!(202.50)));
        }

        #[test]
        fn rounds_once() {
            // 3 nights at 33.33 = 99.99; 15% = 14.9985 → 15.00.
            let stay = flat_stay("2030-04-01", 3, dec!(33.33), dec!(0));
            let kind = EarlyBirdKind::LeadTime { lead_days: 1 };
            assert_eq!(amount(&kind, dec!(15), &stay), Ok(dec!(15.00)));
        }

        #[test]
        fn zero_bases_give_zero() {
            let zero = EarlyBirdStay::new(
                day("2030-04-01"),
                vec![(day("2030-04-01"), dec!(0))],
                dec!(0),
                dec!(0),
            );
            let kind = deadline(1, "2030-03-31", "2030-04-01", "2030-04-05", dec!(10)).kind;
            assert_eq!(amount(&kind, dec!(10), &zero), Ok(dec!(0)));
            // A = 0 (a 100% legacy weekly discount).
            let full = flat_stay("2030-04-01", 7, dec!(100), dec!(100));
            assert_eq!(
                amount(&EarlyBirdKind::LeadTime { lead_days: 1 }, dec!(10), &full),
                Ok(dec!(0))
            );
        }

        #[test]
        fn seeded_random_stays_stay_within_zero_and_a() {
            // A small xorshift: deterministic, no new dependency.
            let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
            let mut next = |bound: u64| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state % bound
            };
            for _ in 0..10_000 {
                let n = 1 + next(60) as i64;
                let start = day("2030-01-01") + chrono::Duration::days(next(700) as i64);
                let nights: Vec<_> = (0..n)
                    .map(|i| {
                        (
                            start + chrono::Duration::days(i),
                            Decimal::new(next(500_000) as i64, 2),
                        )
                    })
                    .collect();
                let s: Decimal = nights.iter().map(|(_, a)| *a).sum();
                let length_pct = Decimal::from(next(40));
                let a = s - (s * length_pct / dec!(100)).round_dp(2);
                let stay = EarlyBirdStay::new(start, nights, s, a);
                let pct = Decimal::new(1 + next(9_998) as i64, 2);
                let ws = start + chrono::Duration::days(next(80) as i64 - 10);
                let we = ws + chrono::Duration::days(next(30) as i64);
                for kind in [
                    EarlyBirdKind::LeadTime { lead_days: 1 },
                    EarlyBirdKind::BookingDeadline {
                        book_by: start,
                        window_start: ws,
                        window_end: we,
                    },
                ] {
                    let e = match amount(&kind, pct, &stay) {
                        Ok(e) => e,
                        Err(err) => panic!("amount failed: {err}"),
                    };
                    assert!(
                        e >= Decimal::ZERO && e <= a.max(Decimal::ZERO),
                        "E {e} outside 0..={a}"
                    );
                    assert!(e.scale() <= 2, "E {e} not rounded");
                }
            }
        }
    }

    mod selection {
        use super::*;

        #[test]
        fn the_largest_amount_wins() {
            // 10 nights at 1000, weekly 10% → A = 9000 (the spec's worked example).
            let stay = flat_stay("2030-12-18", 10, dec!(1000), dec!(10));
            let rules = [
                lead(1, 90, dec!(10)),
                deadline(2, "2030-03-31", "2030-12-20", "2030-12-23", dec!(15)),
            ];
            // Lead 900 vs deadline 9000 × 4000 × 15 / (10000 × 100) = 540.
            assert_eq!(
                picked(&rules, &stay, "2030-01-01"),
                Some((Uuid::from_u128(1), dec!(900.00)))
            );
        }

        #[test]
        fn ties_go_to_the_earliest_created_then_the_lowest_id() {
            let stay = flat_stay("2030-12-18", 3, dec!(100), dec!(0));
            let early = lead(5, 30, dec!(10));
            let late = lead(9, 30, dec!(10));
            assert_eq!(
                picked(&[late.clone(), early.clone()], &stay, "2030-01-01").map(|p| p.0),
                Some(early.id)
            );

            let mut same_time_high = lead(8, 30, dec!(10));
            let mut same_time_low = lead(7, 30, dec!(10));
            same_time_high.created_at = at(0);
            same_time_low.created_at = at(0);
            assert_eq!(
                picked(
                    &[same_time_high, same_time_low.clone()],
                    &stay,
                    "2030-01-01"
                )
                .map(|p| p.0),
                Some(same_time_low.id)
            );
        }

        #[test]
        fn zero_amount_rules_are_skipped() {
            // A deadline whose window misses the stay is worth 0 and doesn't match.
            let stay = flat_stay("2030-06-01", 3, dec!(100), dec!(0));
            let rules = [deadline(
                1,
                "2030-03-31",
                "2030-12-20",
                "2030-12-23",
                dec!(50),
            )];
            assert_eq!(picked(&rules, &stay, "2030-01-01"), None);
        }
    }

    mod reapplying {
        use super::*;

        fn terms(kind: EarlyBirdKind, pct: Decimal) -> EarlyBirdTerms {
            EarlyBirdTerms {
                rule_id: Uuid::from_u128(1),
                kind,
                percent: pct,
            }
        }

        #[test]
        fn lead_time_terms_apply_whatever_the_date() {
            let stay = flat_stay("2030-04-01", 4, dec!(100), dec!(0));
            let applied = reapply(
                &terms(EarlyBirdKind::LeadTime { lead_days: 365 }, dec!(10)),
                &stay,
            );
            assert_eq!(applied.map(|a| a.amount), Ok(dec!(40.00)));
        }

        #[test]
        fn deadline_terms_recompute_the_window_share() {
            let stay = flat_stay("2030-12-18", 4, dec!(100), dec!(0));
            let kind = EarlyBirdKind::BookingDeadline {
                book_by: day("2030-03-31"),
                window_start: day("2030-12-20"),
                window_end: day("2030-12-31"),
            };
            assert_eq!(
                reapply(&terms(kind, dec!(10)), &stay).map(|a| a.amount),
                Ok(dec!(20.00))
            );
        }

        #[test]
        fn a_zero_amount_keeps_the_terms() {
            let stay = EarlyBirdStay::new(
                day("2030-04-01"),
                vec![(day("2030-04-01"), dec!(0.01))],
                dec!(0.01),
                dec!(0.01),
            );
            let applied = reapply(
                &terms(EarlyBirdKind::LeadTime { lead_days: 1 }, dec!(10)),
                &stay,
            );
            assert_eq!(applied.map(|a| a.amount), Ok(dec!(0.00)));
        }

        #[test]
        fn corrupt_terms_are_an_error() {
            let stay = flat_stay("2030-04-01", 2, dec!(100), dec!(0));
            for bad in [
                terms(EarlyBirdKind::LeadTime { lead_days: 30 }, dec!(0)),
                terms(EarlyBirdKind::LeadTime { lead_days: 30 }, dec!(150)),
                terms(EarlyBirdKind::LeadTime { lead_days: 0 }, dec!(10)),
                terms(
                    EarlyBirdKind::BookingDeadline {
                        book_by: day("2030-03-31"),
                        window_start: day("2030-12-31"),
                        window_end: day("2030-12-20"),
                    },
                    dec!(10),
                ),
            ] {
                assert_eq!(
                    reapply(&bad, &stay),
                    Err(EarlyBirdError::CorruptTerms),
                    "{bad:?}"
                );
            }
        }
    }

    mod serde_shape {
        use super::*;

        #[test]
        fn terms_round_trip_tagged_by_kind() {
            let t = EarlyBirdTerms {
                rule_id: Uuid::from_u128(7),
                kind: EarlyBirdKind::BookingDeadline {
                    book_by: day("2030-03-31"),
                    window_start: day("2030-12-20"),
                    window_end: day("2031-01-05"),
                },
                percent: dec!(12.50),
            };
            let json = match serde_json::to_value(&t) {
                Ok(v) => v,
                Err(e) => panic!("serialize: {e}"),
            };
            assert_eq!(json["kind"], "booking_deadline");
            assert_eq!(json["book_by"], "2030-03-31");
            let back: EarlyBirdTerms = match serde_json::from_value(json) {
                Ok(v) => v,
                Err(e) => panic!("deserialize: {e}"),
            };
            assert_eq!(back, t);
        }
    }
}
