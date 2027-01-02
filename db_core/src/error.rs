use thiserror::Error;

/// Database error variants across domain queries and transactions.
#[derive(Debug, Error)]
pub enum DbError {
    /// Underlying SQLx database error.
    #[error("Database error")]
    Sqlx(#[from] sqlx::Error),
    /// Domain validation failure.
    #[error("Validation error: {0}")]
    ValidationError(String),
    /// Foreign exchange rate unavailable for requested currency pair.
    #[error("Foreign exchange rate unavailable for currency pair: {base} -> {target}")]
    FxRateUnavailable {
        /// Currency to convert from.
        base: String,
        /// Currency to convert to.
        target: String,
    },
    /// Requested calendar dates conflict with an existing reservation.
    #[error("The requested dates are no longer available")]
    DateUnavailable,
    /// The listing is inactive, so it can't be quoted or held.
    #[error("This listing is not available for booking")]
    ListingUnavailable,
    /// Another active listing already uses this URL slug.
    #[error("That listing URL is already in use by another listing.")]
    ListingSlugExists,
    /// Target booking cannot be modified in its current state or dates.
    #[error("Booking is not in a modifiable state: {0}")]
    BookingNotModifiable(String),
    /// A pending reservation change request already exists for this booking.
    #[error("A reservation change request is already pending for this booking")]
    ChangeRequestAlreadyPending,
    /// The pending hold lapsed before the booking was confirmed.
    #[error("The reservation hold has expired")]
    HoldExpired,
    /// Admin addressed a currency code that does not exist (404).
    #[error("Currency not found: {0}")]
    CurrencyNotFound(String),
    /// A write referenced a currency code that does not exist (422).
    #[error("Unknown currency: {0}")]
    CurrencyUnknown(String),
    /// A write referenced a deactivated currency.
    #[error("Currency is inactive: {0}")]
    CurrencyInactive(String),
    /// Deactivation or pair retirement is blocked by live listings.
    #[error("Currency is in use by {} listing(s)", .0.len())]
    CurrencyInUse(Vec<common::currency::ListingRef>),
    /// The currency code already exists.
    #[error("Currency already exists: {0}")]
    CurrencyExists(String),
    /// A rate's effective time is before now minus the grace period.
    #[error("Effective time is in the past")]
    EffectiveAtInPast,
    /// A rate's effective time is beyond the scheduling horizon.
    #[error("Effective time is too far in the future")]
    EffectiveAtTooFar,
    /// A rate version can no longer be deleted because it has taken effect.
    #[error("Rate version has already taken effect")]
    RateAlreadyEffective,
    /// A rate version with the same pair and effective time exists.
    #[error("A rate version for this pair and effective time already exists")]
    RateVersionExists,
    /// The new rate moves more than the guard threshold and was not confirmed.
    #[error("Rate change of {deviation_pct:?}% needs confirmation")]
    RateChangeConfirmationRequired {
        /// The rate the new one is compared with.
        baseline: rust_decimal::Decimal,
        /// The rate submitted.
        proposed: rust_decimal::Decimal,
        /// Absolute deviation in percent, for display.
        deviation_pct: Option<rust_decimal::Decimal>,
    },
    /// A promo code can't be used for this booking.
    #[error("Promo code refused: {0}")]
    PromoRefused(common::promo::PromoRefusal),
    /// A code with this string already exists, in any case.
    #[error("A promo code with this value already exists")]
    PromoCodeExists,
    /// The listing already has the maximum number of early-bird rules (422).
    #[error("This listing already has the maximum number of early-bird rules")]
    EarlyBirdRuleLimit,
    /// No live early-bird rule with this id on this listing (404).
    #[error("Early-bird rule not found")]
    EarlyBirdRuleNotFound,
    /// An early-bird rule was refused (400).
    #[error("Early-bird rule refused: {0}")]
    EarlyBird(common::early_bird::EarlyBirdRuleError),
    /// A stored early-bird rule row breaks its own CHECKs (500).
    #[error("Stored early-bird rule {0} is invalid")]
    EarlyBirdRuleCorrupt(uuid::Uuid),
    /// The early-bird amount couldn't be worked out (500).
    #[error("Early-bird pricing failed: {0}")]
    EarlyBirdPricing(common::early_bird::EarlyBirdError),
    /// The early-bird match changed between pricing and the hold (409, #146 D11).
    #[error("The price changed while booking")]
    PriceChanged,
    /// The promo code has already been deactivated.
    #[error("This promo code has already been deactivated")]
    PromoAlreadyDeactivated,
    /// Stay dates, a guest count or search text were refused.
    #[error("Stay input refused: {0}")]
    StayInput(common::availability::StayInputError),
    /// An enquiry or request action was refused (#105).
    #[error("Request refused: {0}")]
    RequestRefused(common::booking_request::RequestRefusal),
    /// An add-on selection, configuration, or pricing check failed validation.
    #[error("Add-on validation error: {0}")]
    AddonValidation(#[from] common::addon::AddonValidationError),
    /// The listing already has the maximum number of calendar feeds.
    #[error("This listing already has the maximum number of calendars")]
    CalendarFeedLimit,
    /// The listing already imports this calendar URL.
    #[error("This calendar is already imported for the listing")]
    CalendarFeedDuplicate,
    /// The block was imported from a feed, so it can only change through the feed.
    #[error("This blocked date is managed by an imported calendar")]
    CalendarBlockManagedByFeed,
    /// A manual block with exactly these dates already exists.
    #[error("These dates are already blocked")]
    CalendarBlockDuplicate,
    /// The listing's calendars were synced too recently.
    #[error("Calendars were synced too recently; retry in {retry_after_secs}s")]
    CalendarSyncRateLimited {
        /// Seconds until a sync may run again.
        retry_after_secs: u64,
    },
    /// A lock wait timed out or a deadlock was broken; safe to retry.
    #[error("Database lock contention during {0}")]
    LockContention(String),
    /// Caller does not own or is not permitted to act on the target resource.
    #[error("Forbidden: {0}")]
    Forbidden(String),
    /// Actor role or workflow state forbids the requested turnover transition.
    #[error("{0}")]
    TurnoverTransitionForbidden(#[from] common::turnover::TurnoverTransitionError),
    /// Concurrent turnover update rejected by optimistic `expected_status` check.
    #[error("Turnover status changed concurrently (expected {expected}, currently {actual})")]
    TurnoverStatusConflict {
        /// Status caller expected the turnover to be in.
        expected: common::turnover::TurnoverStatus,
        /// Current committed status found under lock.
        actual: common::turnover::TurnoverStatus,
    },
    /// Target external identity is not linked to this account (404).
    #[error("Linked identity not found for provider '{0}'")]
    IdentityNotFound(String),
    /// Unlinking would leave the user with no authentication method (409).
    #[error("Set a password before unlinking your last login provider")]
    CannotUnlinkLastAuthMethod,
    /// External `(provider, subject)` is already linked to another user (409).
    #[error("This external account is already linked to another user")]
    OAuthIdentityAlreadyLinked,
    /// Target user already has an identity linked for this provider (409).
    #[error("An account for this provider is already linked")]
    OAuthProviderAlreadyLinked,
    /// Existing account is not eligible for OAuth conversion or sign-in (403).
    #[error("Account is not eligible for OAuth sign-in or conversion")]
    OAuthAccountNotEligible,
}

/// SQLSTATE: restrict violation (`ON DELETE RESTRICT`).
pub const SQLSTATE_RESTRICT_VIOLATION: &str = "23001";
/// SQLSTATE: foreign key violation.
pub const SQLSTATE_FOREIGN_KEY_VIOLATION: &str = "23503";
/// SQLSTATE: unique violation.
pub const SQLSTATE_UNIQUE_VIOLATION: &str = "23505";
/// SQLSTATE: deadlock detected.
pub const SQLSTATE_DEADLOCK_DETECTED: &str = "40P01";
/// SQLSTATE: lock not available (lock_timeout).
pub const SQLSTATE_LOCK_NOT_AVAILABLE: &str = "55P03";

/// The SQLSTATE of a database error, if it is one.
pub fn sqlstate(e: &sqlx::Error) -> Option<String> {
    e.as_database_error()
        .and_then(|db| db.code())
        .map(|code| code.into_owned())
}

impl DbError {
    /// Maps lock timeouts and deadlocks to retryable [`DbError::LockContention`]
    /// (naming `operation`); every other error is wrapped unchanged.
    pub fn from_sqlx_contended(e: sqlx::Error, operation: &str) -> Self {
        match sqlstate(&e).as_deref() {
            Some(SQLSTATE_DEADLOCK_DETECTED | SQLSTATE_LOCK_NOT_AVAILABLE) => {
                tracing::warn!(operation, error = %e, "database lock contention");
                DbError::LockContention(operation.to_string())
            }
            _ => DbError::Sqlx(e),
        }
    }
}

// A custom `Result` type that defaults to using our `DbError`.
/// A result with a [`DbError`].
pub type Result<T> = std::result::Result<T, DbError>;
