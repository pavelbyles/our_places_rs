//! Add-on service domain models, pure `Decimal` line pricing, and validation.
//!
//! Covers admin-managed catalogue items (`addon_catalogue`), host-configured
//! listing add-ons (`listing_addon`), guest selection inputs and drift checks,
//! immutable booking add-on snapshots (`booking_addon`), and DB-free line-item
//! pricing across all six [`AddonPricingUnit`] variants.

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;
use std::str::FromStr;
use thiserror::Error;
use utoipa::ToSchema;
use uuid::Uuid;

/// Maximum character length of an add-on name.
pub const MAX_ADDON_NAME_LEN: usize = 120;

/// Maximum character length of an add-on description.
pub const MAX_ADDON_DESCRIPTION_LEN: usize = 1000;

/// Maximum character length of a host note prompt.
pub const MAX_ADDON_NOTE_PROMPT_LEN: usize = 200;

/// Maximum character length of a catalogue add-on slug.
pub const MAX_ADDON_SLUG_LEN: usize = 80;

/// Maximum character length of a guest note attached to a selected add-on.
pub const MAX_ADDON_GUEST_NOTE_LEN: usize = 500;

/// Maximum number of active add-ons permitted per listing.
pub const MAX_LISTING_ADDONS: usize = 50;

/// Default minimum quantity for a listing add-on.
pub const DEFAULT_ADDON_MIN_QUANTITY: i32 = 1;

/// Default maximum quantity for a listing add-on.
pub const DEFAULT_ADDON_MAX_QUANTITY: i32 = 10;

/// Maximum unit price supported by PostgreSQL `NUMERIC(12, 2)` (`9,999,999,999.99`).
pub const MAX_ADDON_UNIT_PRICE: Decimal = Decimal::from_parts(
    (999_999_999_999_u64 & 0xFFFF_FFFF) as u32,
    (999_999_999_999_u64 >> 32) as u32,
    0,
    false,
    2,
);

fn default_true() -> bool {
    true
}

fn default_min_quantity() -> i32 {
    DEFAULT_ADDON_MIN_QUANTITY
}

fn default_max_quantity() -> i32 {
    DEFAULT_ADDON_MAX_QUANTITY
}

/// How a listing add-on's price scales with stay duration, guest count, and quantity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[cfg_attr(feature = "sqlx", derive(sqlx::Type))]
#[cfg_attr(
    feature = "sqlx",
    sqlx(type_name = "addon_pricing_unit", rename_all = "snake_case")
)]
#[serde(rename_all = "snake_case")]
pub enum AddonPricingUnit {
    /// Charged once per stay multiplied by quantity (`unit_price * quantity`).
    PerStay,
    /// Charged per night multiplied by quantity (`unit_price * nights * quantity`).
    PerNight,
    /// Charged per guest multiplied by quantity (`unit_price * guests * quantity`).
    PerPerson,
    /// Charged per guest per night multiplied by quantity (`unit_price * guests * nights * quantity`).
    PerPersonPerNight,
    /// Charged per trip multiplied by quantity (`unit_price * quantity`).
    PerTrip,
    /// Custom-quoted by the host via Request-to-Book or reservation change (`unit_price` is `None`).
    QuoteOnRequest,
}

impl AddonPricingUnit {
    /// Every pricing unit in display order.
    pub const ALL: [Self; 6] = [
        Self::PerStay,
        Self::PerNight,
        Self::PerPerson,
        Self::PerPersonPerNight,
        Self::PerTrip,
        Self::QuoteOnRequest,
    ];

    /// Snake-case identifier matching the PostgreSQL `addon_pricing_unit` enum.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PerStay => "per_stay",
            Self::PerNight => "per_night",
            Self::PerPerson => "per_person",
            Self::PerPersonPerNight => "per_person_per_night",
            Self::PerTrip => "per_trip",
            Self::QuoteOnRequest => "quote_on_request",
        }
    }

    /// Human-readable label shown in guest and host portals.
    pub const fn label(self) -> &'static str {
        match self {
            Self::PerStay => "per stay",
            Self::PerNight => "per night",
            Self::PerPerson => "per person",
            Self::PerPersonPerNight => "per person / night",
            Self::PerTrip => "per trip",
            Self::QuoteOnRequest => "quote on request",
        }
    }

    /// Returns `true` when the add-on requires an explicit host quote instead of an upfront price.
    pub const fn is_quote_on_request(self) -> bool {
        matches!(self, Self::QuoteOnRequest)
    }

    /// Returns `true` when the line total depends on stay nights or guest count.
    pub const fn scales_with_stay(self) -> bool {
        matches!(
            self,
            Self::PerNight | Self::PerPerson | Self::PerPersonPerNight
        )
    }
}

impl fmt::Display for AddonPricingUnit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AddonPricingUnit {
    type Err = AddonValidationError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = s.trim().to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|unit| unit.as_str() == normalized)
            .ok_or(AddonValidationError::InvalidText("pricing_unit"))
    }
}

/// Whether a guest may or must provide a service date within `[check_in, check_out]`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[cfg_attr(feature = "sqlx", derive(sqlx::Type))]
#[cfg_attr(
    feature = "sqlx",
    sqlx(type_name = "addon_date_mode", rename_all = "snake_case")
)]
#[serde(rename_all = "snake_case")]
pub enum AddonDateMode {
    /// Service date is not applicable and must not be supplied.
    #[default]
    None,
    /// Service date may optionally be supplied by the guest.
    Optional,
    /// Service date is required from the guest.
    Required,
}

impl AddonDateMode {
    /// Every date mode in display order.
    pub const ALL: [Self; 3] = [Self::None, Self::Optional, Self::Required];

    /// Snake-case identifier matching the PostgreSQL `addon_date_mode` enum.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Optional => "optional",
            Self::Required => "required",
        }
    }
}

impl fmt::Display for AddonDateMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AddonDateMode {
    type Err = AddonValidationError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = s.trim().to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|mode| mode.as_str() == normalized)
            .ok_or(AddonValidationError::InvalidText("date_mode"))
    }
}

/// Admin-managed global add-on service catalogue entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AddonCatalogueDto {
    /// Unique catalogue entry identifier.
    pub id: Uuid,
    /// Unique machine-readable slug (e.g. `airport_transfer`).
    pub slug: String,
    /// Display name shown to hosts and guests.
    pub name: String,
    /// Optional explanatory description.
    pub description: String,
    /// Default pricing unit suggested when hosts enable this catalogue item.
    pub default_pricing_unit: AddonPricingUnit,
    /// Authoritative statutory taxability inherited by catalogue-backed listing add-ons.
    pub default_is_taxable: bool,
    /// Whether this catalogue entry can be newly enabled on listings.
    pub is_active: bool,
    /// Display sort order.
    pub sort_order: i32,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Last modification timestamp.
    pub updated_at: DateTime<Utc>,
}

/// Admin payload to create a new global add-on catalogue entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CreateAddonCatalogueRequest {
    /// Unique machine-readable slug (1-80 characters).
    pub slug: String,
    /// Display name (1-120 characters).
    pub name: String,
    /// Description (0-1000 characters).
    #[serde(default)]
    pub description: String,
    /// Default pricing unit suggested to hosts.
    pub default_pricing_unit: AddonPricingUnit,
    /// Authoritative taxability flag inherited by listing add-ons using this catalogue item.
    #[serde(default = "default_true")]
    pub default_is_taxable: bool,
    /// Display sort order.
    #[serde(default)]
    pub sort_order: i32,
}

impl CreateAddonCatalogueRequest {
    /// Trims text fields and enforces catalogue length and slug rules.
    pub fn validated(self) -> Result<Self, AddonValidationError> {
        let slug = validate_addon_slug(&self.slug)?;
        let name = validate_addon_name(&self.name)?;
        let description = validate_addon_description(&self.description)?;
        Ok(Self {
            slug,
            name,
            description,
            default_pricing_unit: self.default_pricing_unit,
            default_is_taxable: self.default_is_taxable,
            sort_order: self.sort_order,
        })
    }
}

/// Admin payload to update an existing add-on catalogue entry. Absent fields stay unchanged.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UpdateAddonCatalogueRequest {
    /// Updated display name (1-120 characters).
    #[serde(default)]
    pub name: Option<String>,
    /// Updated description (0-1000 characters).
    #[serde(default)]
    pub description: Option<String>,
    /// Updated default pricing unit.
    #[serde(default)]
    pub default_pricing_unit: Option<AddonPricingUnit>,
    /// Updated authoritative taxability flag.
    #[serde(default)]
    pub default_is_taxable: Option<bool>,
    /// Updated active status (soft-deactivation sets `false`).
    #[serde(default)]
    pub is_active: Option<bool>,
    /// Updated display sort order.
    #[serde(default)]
    pub sort_order: Option<i32>,
}

impl UpdateAddonCatalogueRequest {
    /// Trims and validates any supplied text fields.
    pub fn validated(self) -> Result<Self, AddonValidationError> {
        let name = self.name.as_deref().map(validate_addon_name).transpose()?;
        let description = self
            .description
            .as_deref()
            .map(validate_addon_description)
            .transpose()?;
        Ok(Self {
            name,
            description,
            default_pricing_unit: self.default_pricing_unit,
            default_is_taxable: self.default_is_taxable,
            is_active: self.is_active,
            sort_order: self.sort_order,
        })
    }
}

/// Host-configured add-on service attached to a specific listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ListingAddonDto {
    /// Unique listing add-on identifier.
    pub id: Uuid,
    /// Owning listing identifier.
    pub listing_id: Uuid,
    /// Optional parent catalogue entry (`None` for custom host add-ons).
    #[serde(default)]
    pub catalogue_id: Option<Uuid>,
    /// Display name shown to guests.
    pub name: String,
    /// Guest-facing service description.
    pub description: String,
    /// How the price scales across nights, guests, and quantity.
    pub pricing_unit: AddonPricingUnit,
    /// Unit price in `listing.base_currency` (`None` iff `pricing_unit == QuoteOnRequest`).
    #[serde(default)]
    pub unit_price: Option<Decimal>,
    /// Whether this add-on is subject to statutory tax.
    pub is_taxable: bool,
    /// Minimum selectable quantity (`>= 1`).
    pub min_quantity: i32,
    /// Maximum selectable quantity (`>= min_quantity`).
    pub max_quantity: i32,
    /// Whether a service date is prohibited, optional, or required.
    pub date_mode: AddonDateMode,
    /// Optional prompt guiding the guest's free-text note.
    #[serde(default)]
    pub note_prompt: Option<String>,
    /// Whether the add-on is currently offered to guests.
    pub is_active: bool,
    /// Display sort order on the listing.
    pub sort_order: i32,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Last modification timestamp.
    pub updated_at: DateTime<Utc>,
}

/// Host or admin payload to attach a catalogue or custom add-on to a listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CreateListingAddonRequest {
    /// Optional catalogue entry to link (`None` for a custom add-on).
    #[serde(default)]
    pub catalogue_id: Option<Uuid>,
    /// Display name (1-120 characters).
    pub name: String,
    /// Service description (0-1000 characters).
    #[serde(default)]
    pub description: String,
    /// Pricing unit rule.
    pub pricing_unit: AddonPricingUnit,
    /// Unit price in `listing.base_currency`; must be `None` for `QuoteOnRequest` and `Some(>= 0)` otherwise.
    #[serde(default)]
    pub unit_price: Option<Decimal>,
    /// Taxability flag (ignored and inherited from `addon_catalogue` when `catalogue_id` is `Some`).
    #[serde(default = "default_true")]
    pub is_taxable: bool,
    /// Minimum selectable quantity (`>= 1`).
    #[serde(default = "default_min_quantity")]
    pub min_quantity: i32,
    /// Maximum selectable quantity (`>= min_quantity`).
    #[serde(default = "default_max_quantity")]
    pub max_quantity: i32,
    /// Service date requirement mode.
    #[serde(default)]
    pub date_mode: AddonDateMode,
    /// Optional prompt for the guest's note (0-200 characters).
    #[serde(default)]
    pub note_prompt: Option<String>,
    /// Display sort order.
    #[serde(default)]
    pub sort_order: i32,
}

impl CreateListingAddonRequest {
    /// Trims text fields and validates text bounds, quantity bounds, and price/unit invariants.
    pub fn validated(self) -> Result<Self, AddonValidationError> {
        let name = validate_addon_name(&self.name)?;
        let description = validate_addon_description(&self.description)?;
        let note_prompt = validate_addon_note_prompt(self.note_prompt.as_deref())?;
        let unit_price = validate_addon_unit_price(self.pricing_unit, self.unit_price)?;
        let (min_quantity, max_quantity) =
            validate_quantity_bounds(self.min_quantity, self.max_quantity)?;

        Ok(Self {
            catalogue_id: self.catalogue_id,
            name,
            description,
            pricing_unit: self.pricing_unit,
            unit_price,
            is_taxable: self.is_taxable,
            min_quantity,
            max_quantity,
            date_mode: self.date_mode,
            note_prompt,
            sort_order: self.sort_order,
        })
    }
}

/// Host or admin payload to update a listing add-on. Absent fields stay unchanged.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UpdateListingAddonRequest {
    /// Updated display name (1-120 characters).
    #[serde(default)]
    pub name: Option<String>,
    /// Updated service description (0-1000 characters).
    #[serde(default)]
    pub description: Option<String>,
    /// Updated pricing unit rule.
    #[serde(default)]
    pub pricing_unit: Option<AddonPricingUnit>,
    /// Updated unit price in `listing.base_currency`.
    #[serde(default)]
    pub unit_price: Option<Decimal>,
    /// Updated taxability flag (ignored for catalogue-backed add-ons).
    #[serde(default)]
    pub is_taxable: Option<bool>,
    /// Updated minimum selectable quantity (`>= 1`).
    #[serde(default)]
    pub min_quantity: Option<i32>,
    /// Updated maximum selectable quantity (`>= min_quantity`).
    #[serde(default)]
    pub max_quantity: Option<i32>,
    /// Updated service date requirement mode.
    #[serde(default)]
    pub date_mode: Option<AddonDateMode>,
    /// Updated guest note prompt (0-200 characters; whitespace clears it to `None`).
    #[serde(default)]
    pub note_prompt: Option<String>,
    /// Updated active flag.
    #[serde(default)]
    pub is_active: Option<bool>,
    /// Updated display sort order.
    #[serde(default)]
    pub sort_order: Option<i32>,
}

impl UpdateListingAddonRequest {
    /// Trims and validates any supplied text, quantity, and price fields in isolation.
    ///
    /// Combined `pricing_unit`/`unit_price` and `min_quantity`/`max_quantity` invariants
    /// should additionally be checked against the existing row via
    /// [`validate_addon_unit_price`] and [`validate_quantity_bounds`] after merging.
    pub fn validated(self) -> Result<Self, AddonValidationError> {
        let name = self.name.as_deref().map(validate_addon_name).transpose()?;
        let description = self
            .description
            .as_deref()
            .map(validate_addon_description)
            .transpose()?;
        let unit_price = self
            .unit_price
            .map(validate_non_negative_price)
            .transpose()?;
        if let (Some(min_q), Some(max_q)) = (self.min_quantity, self.max_quantity) {
            validate_quantity_bounds(min_q, max_q)?;
        } else if let Some(min_q) = self.min_quantity
            && min_q < 1
        {
            return Err(AddonValidationError::InvalidQuantity {
                quantity: min_q,
                min: 1,
                max: i32::MAX,
            });
        } else if let Some(max_q) = self.max_quantity
            && max_q < 1
        {
            return Err(AddonValidationError::InvalidQuantity {
                quantity: max_q,
                min: 1,
                max: i32::MAX,
            });
        }
        let note_prompt = match self.note_prompt.as_deref() {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.chars().count() > MAX_ADDON_NOTE_PROMPT_LEN {
                    return Err(AddonValidationError::InvalidText("note_prompt"));
                }
                Some(trimmed.to_string())
            }
            None => None,
        };

        Ok(Self {
            name,
            description,
            pricing_unit: self.pricing_unit,
            unit_price,
            is_taxable: self.is_taxable,
            min_quantity: self.min_quantity,
            max_quantity: self.max_quantity,
            date_mode: self.date_mode,
            note_prompt,
            is_active: self.is_active,
            sort_order: self.sort_order,
        })
    }
}

/// Guest selection payload for a single add-on at checkout, quote, or request submission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SelectedAddonInput {
    /// Listing add-on identifier being selected.
    pub listing_addon_id: Uuid,
    /// Requested quantity (`min_quantity..=max_quantity`).
    #[serde(default = "default_min_quantity")]
    pub quantity: i32,
    /// Requested service date within `[check_in, check_out]` (according to `date_mode`).
    #[serde(default)]
    pub service_date: Option<NaiveDate>,
    /// Optional free-text guest note (at most 500 characters).
    #[serde(default)]
    pub guest_note: Option<String>,
    /// Quoted unit price in `listing.base_currency` expected by the client, used for drift detection (`409 ADDON_CHANGED`).
    #[serde(default)]
    pub expected_unit_price: Option<Decimal>,
    /// Quoted taxability flag expected by the client, used for drift detection (`409 ADDON_CHANGED`).
    #[serde(default)]
    pub expected_is_taxable: Option<bool>,
}

/// A guest add-on selection validated against the listing's active add-on configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedAddonSelection {
    /// Matched active listing add-on configuration.
    pub addon: ListingAddonDto,
    /// Validated quantity.
    pub quantity: i32,
    /// Validated optional service date within `[check_in, check_out]`.
    pub service_date: Option<NaiveDate>,
    /// Trimmed, length-validated guest note (`None` if omitted or whitespace-only).
    pub guest_note: Option<String>,
}

/// Input parameters for pure line-item pricing via [`calculate_addon_line`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AddonLineInput {
    /// Listing add-on identifier.
    pub listing_addon_id: Uuid,
    /// Optional parent catalogue identifier.
    #[serde(default)]
    pub catalogue_id: Option<Uuid>,
    /// Display name snapshotted on the line.
    pub name: String,
    /// Pricing unit rule used to compute the multiplier.
    pub pricing_unit: AddonPricingUnit,
    /// Unit price in `listing.base_currency` (`None` if unquoted `QuoteOnRequest`).
    #[serde(default)]
    pub unit_price_listing: Option<Decimal>,
    /// Quantity selected (`>= 1`).
    pub quantity: i32,
    /// Stay length in nights (`>= 0`).
    pub nights: i32,
    /// Total guests on the stay (`>= 1`).
    pub guests: i32,
    /// Optional service date chosen by the guest.
    #[serde(default)]
    pub service_date: Option<NaiveDate>,
    /// Optional free-text guest note.
    #[serde(default)]
    pub guest_note: Option<String>,
    /// Whether statutory tax applies to this line.
    pub is_taxable: bool,
    /// Exchange rate converting `listing.base_currency` into the payment currency.
    pub exchange_rate: Decimal,
    /// Statutory tax rate (e.g. `0.15` for 15% GCT).
    pub tax_rate: Decimal,
}

impl AddonLineInput {
    /// Builds an [`AddonLineInput`] from a validated selection and booking stay parameters.
    ///
    /// Pass `quoted_unit_price` when pricing a host-quoted `QuoteOnRequest` line;
    /// for fixed-price add-ons it defaults to `selection.addon.unit_price`.
    pub fn from_validated(
        selection: &ValidatedAddonSelection,
        nights: i32,
        guests: i32,
        exchange_rate: Decimal,
        tax_rate: Decimal,
        quoted_unit_price: Option<Decimal>,
    ) -> Self {
        Self {
            listing_addon_id: selection.addon.id,
            catalogue_id: selection.addon.catalogue_id,
            name: selection.addon.name.clone(),
            pricing_unit: selection.addon.pricing_unit,
            unit_price_listing: quoted_unit_price.or(selection.addon.unit_price),
            quantity: selection.quantity,
            nights,
            guests,
            service_date: selection.service_date,
            guest_note: selection.guest_note.clone(),
            is_taxable: selection.addon.is_taxable,
            exchange_rate,
            tax_rate,
        }
    }
}

/// Pure `Decimal` pricing output for a single add-on line in the payment currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AddonLineCalculation {
    /// Listing add-on identifier.
    pub listing_addon_id: Uuid,
    /// Optional parent catalogue identifier.
    #[serde(default)]
    pub catalogue_id: Option<Uuid>,
    /// Display name snapshotted on the line.
    pub name: String,
    /// Pricing unit rule applied.
    pub pricing_unit: AddonPricingUnit,
    /// Unit price in `listing.base_currency`.
    pub unit_price_listing: Decimal,
    /// Unit price converted into the payment currency (`round_currency(unit_price_listing * exchange_rate)`).
    pub unit_price_payment: Decimal,
    /// Quantity selected.
    pub quantity: i32,
    /// Stay nights applied at calculation time.
    pub nights: i32,
    /// Guest count applied at calculation time.
    pub guests: i32,
    /// Optional service date chosen by the guest.
    #[serde(default)]
    pub service_date: Option<NaiveDate>,
    /// Optional sanitized guest note.
    #[serde(default)]
    pub guest_note: Option<String>,
    /// Whether this line is taxable.
    pub is_taxable: bool,
    /// Rounded pre-tax line subtotal in the payment currency.
    pub line_subtotal: Decimal,
    /// Rounded statutory tax on `line_subtotal` (`0` when `!is_taxable`).
    pub line_tax: Decimal,
}

/// Immutable add-on snapshot persisted in `booking_addon` and `booking_history.addons_snapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct BookingAddonSnapshot {
    /// Unique `booking_addon` row identifier.
    pub id: Uuid,
    /// Owning booking identifier.
    pub booking_id: Uuid,
    /// Source listing add-on identifier (`None` only if unlinked).
    #[serde(default)]
    pub listing_addon_id: Option<Uuid>,
    /// Source catalogue identifier (`None` for custom add-ons).
    #[serde(default)]
    pub catalogue_id: Option<Uuid>,
    /// Snapshotted add-on display name at booking time.
    pub name: String,
    /// Snapshotted pricing unit rule.
    pub pricing_unit: AddonPricingUnit,
    /// Snapshotted unit price in `listing.base_currency`.
    pub unit_price_listing: Decimal,
    /// Snapshotted unit price in the booking's payment currency.
    pub unit_price_payment: Decimal,
    /// Snapshotted quantity.
    pub quantity: i32,
    /// Snapshotted stay nights.
    pub nights: i32,
    /// Snapshotted guest count.
    pub guests: i32,
    /// Snapshotted service date.
    #[serde(default)]
    pub service_date: Option<NaiveDate>,
    /// Snapshotted guest note.
    #[serde(default)]
    pub guest_note: Option<String>,
    /// Snapshotted taxability flag.
    pub is_taxable: bool,
    /// Snapshotted pre-tax subtotal in the payment currency.
    pub line_subtotal: Decimal,
    /// Snapshotted statutory tax in the payment currency.
    pub line_tax: Decimal,
    /// Timestamp when the snapshot row was created.
    pub created_at: DateTime<Utc>,
}

/// Validation and pricing errors for add-on configuration, guest selection, and calculation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AddonValidationError {
    /// A `quote_on_request` add-on was submitted to an instant checkout or priced without a host quote.
    #[error("Add-on {0} requires a host quote via Request to Book before booking.")]
    QuoteRequired(Uuid),

    /// The add-on's price or taxability changed since the guest's quote was generated.
    #[error("Add-on {0} price or taxability changed; please refresh your quote.")]
    AddonChanged(Uuid),

    /// The requested add-on does not exist on the listing or is inactive.
    #[error("Add-on {0} is unavailable for this listing.")]
    Unavailable(Uuid),

    /// The same `listing_addon_id` was included more than once in a selection list.
    #[error("Duplicate add-on {0} in selection.")]
    DuplicateAddon(Uuid),

    /// Multiplying unit price, stay/guest multipliers, and FX rate overflowed `Decimal`.
    #[error("Add-on amount exceeds supported monetary precision.")]
    AmountOverflow,

    /// Selected quantity or configured `min_quantity`/`max_quantity` bounds are invalid.
    #[error("Add-on quantity {quantity} must be between {min} and {max}.")]
    InvalidQuantity {
        /// Quantity supplied.
        quantity: i32,
        /// Minimum allowed quantity.
        min: i32,
        /// Maximum allowed quantity.
        max: i32,
    },

    /// Service date violates the add-on's `date_mode` or falls outside `[check_in, check_out]`.
    #[error("{0}")]
    InvalidServiceDate(&'static str),

    /// Guest note exceeds [`MAX_ADDON_GUEST_NOTE_LEN`] characters.
    #[error("Add-on guest note must be at most {MAX_ADDON_GUEST_NOTE_LEN} characters.")]
    InvalidNote,

    /// Unit price is negative, missing for a fixed unit, non-empty for `quote_on_request`, or exceeds precision/bounds.
    #[error("Add-on unit price is invalid for the selected pricing unit.")]
    InvalidPrice,

    /// An add-on text field (`name`, `description`, `note_prompt`, or `slug`) is empty or exceeds its character bound.
    #[error("Add-on text field '{0}' is invalid or exceeds its maximum length.")]
    InvalidText(&'static str),
}

impl AddonValidationError {
    /// Machine-readable error code returned in structured API error payloads.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::QuoteRequired(_) => "ADDON_QUOTE_REQUIRED",
            Self::AddonChanged(_) => "ADDON_CHANGED",
            Self::Unavailable(_) => "ADDON_UNAVAILABLE",
            Self::DuplicateAddon(_) => "DUPLICATE_ADDON",
            Self::AmountOverflow => "ADDON_AMOUNT_OVERFLOW",
            Self::InvalidQuantity { .. } => "INVALID_ADDON_QUANTITY",
            Self::InvalidServiceDate(_) => "INVALID_ADDON_SERVICE_DATE",
            Self::InvalidNote => "INVALID_ADDON_NOTE",
            Self::InvalidPrice => "INVALID_ADDON_PRICE",
            Self::InvalidText(_) => "INVALID_ADDON_TEXT",
        }
    }

    /// HTTP status code associated with this error (`409` for price/tax drift, `400` otherwise).
    pub const fn http_status(&self) -> u16 {
        match self {
            Self::AddonChanged(_) => 409,
            Self::QuoteRequired(_)
            | Self::Unavailable(_)
            | Self::DuplicateAddon(_)
            | Self::AmountOverflow
            | Self::InvalidQuantity { .. }
            | Self::InvalidServiceDate(_)
            | Self::InvalidNote
            | Self::InvalidPrice
            | Self::InvalidText(_) => 400,
        }
    }
}

/// Rounds a monetary `Decimal` amount to 2 decimal places using Banker's rounding
/// (`MidpointNearestEven`), matching [`crate::pricing`] and [`crate::money`].
pub fn round_currency(amount: Decimal) -> Decimal {
    amount.round_dp(2)
}

/// Trims and validates a catalogue slug (`1..=MAX_ADDON_SLUG_LEN`, `[a-z0-9_-]`).
pub fn validate_addon_slug(slug: &str) -> Result<String, AddonValidationError> {
    let trimmed = slug.trim();
    let len = trimmed.chars().count();
    if len == 0
        || len > MAX_ADDON_SLUG_LEN
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err(AddonValidationError::InvalidText("slug"));
    }
    Ok(trimmed.to_string())
}

/// Trims and validates an add-on display name (`1..=MAX_ADDON_NAME_LEN`).
pub fn validate_addon_name(name: &str) -> Result<String, AddonValidationError> {
    let trimmed = name.trim();
    let len = trimmed.chars().count();
    if len == 0 || len > MAX_ADDON_NAME_LEN {
        return Err(AddonValidationError::InvalidText("name"));
    }
    Ok(trimmed.to_string())
}

/// Trims and validates an add-on description (`0..=MAX_ADDON_DESCRIPTION_LEN`).
pub fn validate_addon_description(description: &str) -> Result<String, AddonValidationError> {
    let trimmed = description.trim();
    if trimmed.chars().count() > MAX_ADDON_DESCRIPTION_LEN {
        return Err(AddonValidationError::InvalidText("description"));
    }
    Ok(trimmed.to_string())
}

/// Trims and validates an optional host note prompt (`<= MAX_ADDON_NOTE_PROMPT_LEN`; empty becomes `None`).
pub fn validate_addon_note_prompt(
    note_prompt: Option<&str>,
) -> Result<Option<String>, AddonValidationError> {
    match note_prompt {
        None => Ok(None),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else if trimmed.chars().count() > MAX_ADDON_NOTE_PROMPT_LEN {
                Err(AddonValidationError::InvalidText("note_prompt"))
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
    }
}

/// Validates and normalizes an optional guest note (`<= MAX_ADDON_GUEST_NOTE_LEN`; empty becomes `None`).
pub fn validate_guest_note(
    guest_note: Option<&str>,
) -> Result<Option<String>, AddonValidationError> {
    match guest_note {
        None => Ok(None),
        Some(raw) => {
            if raw.chars().count() > MAX_ADDON_GUEST_NOTE_LEN {
                return Err(AddonValidationError::InvalidNote);
            }
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
    }
}

/// Validates that a monetary unit price is non-negative, has at most 2 decimal places, and fits `NUMERIC(12, 2)`.
pub fn validate_non_negative_price(price: Decimal) -> Result<Decimal, AddonValidationError> {
    if price < Decimal::ZERO || price.normalize().scale() > 2 || price > MAX_ADDON_UNIT_PRICE {
        return Err(AddonValidationError::InvalidPrice);
    }
    Ok(price)
}

/// Validates that `unit_price` satisfies the nullability rule of `pricing_unit` and is non-negative.
pub fn validate_addon_unit_price(
    pricing_unit: AddonPricingUnit,
    unit_price: Option<Decimal>,
) -> Result<Option<Decimal>, AddonValidationError> {
    match (pricing_unit, unit_price) {
        (AddonPricingUnit::QuoteOnRequest, None) => Ok(None),
        (AddonPricingUnit::QuoteOnRequest, Some(_)) | (_, None) => {
            Err(AddonValidationError::InvalidPrice)
        }
        (_, Some(price)) => validate_non_negative_price(price).map(Some),
    }
}

/// Validates configured `min_quantity` and `max_quantity` bounds (`min >= 1`, `max >= min`).
pub fn validate_quantity_bounds(
    min_quantity: i32,
    max_quantity: i32,
) -> Result<(i32, i32), AddonValidationError> {
    if min_quantity < 1 || max_quantity < min_quantity {
        return Err(AddonValidationError::InvalidQuantity {
            quantity: min_quantity.min(max_quantity),
            min: 1,
            max: max_quantity.max(1),
        });
    }
    Ok((min_quantity, max_quantity))
}

/// Validates a guest's `service_date` against `date_mode` and `[check_in, check_out]` (inclusive).
pub fn validate_service_date(
    date_mode: AddonDateMode,
    service_date: Option<NaiveDate>,
    check_in: NaiveDate,
    check_out: NaiveDate,
) -> Result<(), AddonValidationError> {
    match (date_mode, service_date) {
        (AddonDateMode::None, Some(_)) => Err(AddonValidationError::InvalidServiceDate(
            "Service date is not allowed for this add-on.",
        )),
        (AddonDateMode::Required, None) => Err(AddonValidationError::InvalidServiceDate(
            "Service date is required for this add-on.",
        )),
        (_, Some(date)) if date < check_in || date > check_out => {
            Err(AddonValidationError::InvalidServiceDate(
                "Add-on service date must fall between check-in and check-out.",
            ))
        }
        _ => Ok(()),
    }
}

/// Validates a guest's selected add-ons against a listing's active add-ons and stay dates.
///
/// Enforces:
/// - No duplicate `listing_addon_id` entries (`DUPLICATE_ADDON`)
/// - Add-on exists in `available` and has `is_active == true` (`ADDON_UNAVAILABLE`)
/// - Expected price/taxability drift detection (`ADDON_CHANGED`, HTTP 409)
/// - `QuoteOnRequest` rejection when `!allow_quote_on_request` (`ADDON_QUOTE_REQUIRED`)
/// - Quantity within `[min_quantity, max_quantity]` (`INVALID_ADDON_QUANTITY`)
/// - `service_date` matching `date_mode` and `[check_in, check_out]` inclusive (`INVALID_ADDON_SERVICE_DATE`)
/// - `guest_note` at most 500 characters (`INVALID_ADDON_NOTE`)
pub fn validate_selected_addons(
    selected: &[SelectedAddonInput],
    available: &[ListingAddonDto],
    check_in: NaiveDate,
    check_out: NaiveDate,
    allow_quote_on_request: bool,
) -> Result<Vec<ValidatedAddonSelection>, AddonValidationError> {
    let mut seen = HashSet::with_capacity(selected.len());
    let mut validated = Vec::with_capacity(selected.len());

    for item in selected {
        if !seen.insert(item.listing_addon_id) {
            return Err(AddonValidationError::DuplicateAddon(item.listing_addon_id));
        }

        let addon = available
            .iter()
            .find(|candidate| candidate.id == item.listing_addon_id && candidate.is_active)
            .ok_or(AddonValidationError::Unavailable(item.listing_addon_id))?;

        if let Some(expected_price) = item.expected_unit_price
            && addon.unit_price != Some(expected_price)
        {
            return Err(AddonValidationError::AddonChanged(addon.id));
        }

        if let Some(expected_taxable) = item.expected_is_taxable
            && addon.is_taxable != expected_taxable
        {
            return Err(AddonValidationError::AddonChanged(addon.id));
        }

        if addon.pricing_unit.is_quote_on_request() && !allow_quote_on_request {
            return Err(AddonValidationError::QuoteRequired(addon.id));
        }

        if !addon.pricing_unit.is_quote_on_request() && addon.unit_price.is_none() {
            return Err(AddonValidationError::InvalidPrice);
        }

        if addon.min_quantity < 1
            || addon.max_quantity < addon.min_quantity
            || item.quantity < addon.min_quantity
            || item.quantity > addon.max_quantity
        {
            return Err(AddonValidationError::InvalidQuantity {
                quantity: item.quantity,
                min: addon.min_quantity,
                max: addon.max_quantity,
            });
        }

        validate_service_date(addon.date_mode, item.service_date, check_in, check_out)?;
        let guest_note = validate_guest_note(item.guest_note.as_deref())?;

        validated.push(ValidatedAddonSelection {
            addon: addon.clone(),
            quantity: item.quantity,
            service_date: item.service_date,
            guest_note,
        });
    }

    Ok(validated)
}

/// Pure `Decimal` line-item calculation for a single add-on across all six [`AddonPricingUnit`] variants.
///
/// Uses checked multiplication (`checked_mul`) to return [`AddonValidationError::AmountOverflow`]
/// instead of panicking or overflowing, and rounds currency values to 2 decimal places using
/// [`round_currency`].
pub fn calculate_addon_line(
    input: &AddonLineInput,
) -> Result<AddonLineCalculation, AddonValidationError> {
    if input.quantity < 1 {
        return Err(AddonValidationError::InvalidQuantity {
            quantity: input.quantity,
            min: 1,
            max: i32::MAX,
        });
    }
    if input.nights < 0 {
        return Err(AddonValidationError::InvalidQuantity {
            quantity: input.nights,
            min: 0,
            max: i32::MAX,
        });
    }
    if input.guests < 1 {
        return Err(AddonValidationError::InvalidQuantity {
            quantity: input.guests,
            min: 1,
            max: i32::MAX,
        });
    }

    let unit_price_listing = input
        .unit_price_listing
        .ok_or(AddonValidationError::QuoteRequired(input.listing_addon_id))
        .and_then(validate_non_negative_price)?;

    if input.exchange_rate <= Decimal::ZERO || input.tax_rate < Decimal::ZERO {
        return Err(AddonValidationError::InvalidPrice);
    }

    let guest_note = validate_guest_note(input.guest_note.as_deref())?;

    let quantity = i64::from(input.quantity);
    let nights = i64::from(input.nights);
    let guests = i64::from(input.guests);

    let multiplier_i64 = match input.pricing_unit {
        AddonPricingUnit::PerStay
        | AddonPricingUnit::PerTrip
        | AddonPricingUnit::QuoteOnRequest => Some(quantity),
        AddonPricingUnit::PerNight => nights.checked_mul(quantity),
        AddonPricingUnit::PerPerson => guests.checked_mul(quantity),
        AddonPricingUnit::PerPersonPerNight => guests
            .checked_mul(nights)
            .and_then(|gn| gn.checked_mul(quantity)),
    }
    .ok_or(AddonValidationError::AmountOverflow)?;

    let multiplier = Decimal::from(multiplier_i64);

    let listing_line_total = unit_price_listing
        .checked_mul(multiplier)
        .ok_or(AddonValidationError::AmountOverflow)?;

    let line_subtotal = listing_line_total
        .checked_mul(input.exchange_rate)
        .map(round_currency)
        .ok_or(AddonValidationError::AmountOverflow)?;

    let unit_price_payment = if input.exchange_rate == Decimal::ONE {
        unit_price_listing
    } else {
        unit_price_listing
            .checked_mul(input.exchange_rate)
            .map(round_currency)
            .ok_or(AddonValidationError::AmountOverflow)?
    };

    let line_tax = if input.is_taxable {
        line_subtotal
            .checked_mul(input.tax_rate)
            .map(round_currency)
            .ok_or(AddonValidationError::AmountOverflow)?
    } else {
        Decimal::ZERO
    };

    Ok(AddonLineCalculation {
        listing_addon_id: input.listing_addon_id,
        catalogue_id: input.catalogue_id,
        name: input.name.clone(),
        pricing_unit: input.pricing_unit,
        unit_price_listing,
        unit_price_payment,
        quantity: input.quantity,
        nights: input.nights,
        guests: input.guests,
        service_date: input.service_date,
        guest_note,
        is_taxable: input.is_taxable,
        line_subtotal,
        line_tax,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn sample_date(year: i32, month: u32, day: u32) -> Result<NaiveDate, &'static str> {
        NaiveDate::from_ymd_opt(year, month, day).ok_or("invalid date")
    }

    fn sample_listing_addon(
        pricing_unit: AddonPricingUnit,
        unit_price: Option<Decimal>,
    ) -> ListingAddonDto {
        let now = DateTime::<Utc>::from_timestamp(1_700_000_000, 0).unwrap_or_default();
        ListingAddonDto {
            id: Uuid::new_v4(),
            listing_id: Uuid::new_v4(),
            catalogue_id: None,
            name: "Private Chef".to_string(),
            description: "In-villa chef service".to_string(),
            pricing_unit,
            unit_price,
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 5,
            date_mode: AddonDateMode::Optional,
            note_prompt: Some("Dietary notes".to_string()),
            is_active: true,
            sort_order: 0,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn pricing_unit_and_date_mode_serde_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        let units = [
            (AddonPricingUnit::PerStay, "\"per_stay\""),
            (AddonPricingUnit::PerNight, "\"per_night\""),
            (AddonPricingUnit::PerPerson, "\"per_person\""),
            (
                AddonPricingUnit::PerPersonPerNight,
                "\"per_person_per_night\"",
            ),
            (AddonPricingUnit::PerTrip, "\"per_trip\""),
            (AddonPricingUnit::QuoteOnRequest, "\"quote_on_request\""),
        ];
        for (unit, expected_json) in units {
            let json = serde_json::to_string(&unit)?;
            assert_eq!(json, expected_json);
            let parsed: AddonPricingUnit = serde_json::from_str(&json)?;
            assert_eq!(parsed, unit);
            assert_eq!(unit.as_str().parse::<AddonPricingUnit>()?, unit);
        }

        let modes = [
            (AddonDateMode::None, "\"none\""),
            (AddonDateMode::Optional, "\"optional\""),
            (AddonDateMode::Required, "\"required\""),
        ];
        for (mode, expected_json) in modes {
            let json = serde_json::to_string(&mode)?;
            assert_eq!(json, expected_json);
            let parsed: AddonDateMode = serde_json::from_str(&json)?;
            assert_eq!(parsed, mode);
            assert_eq!(mode.as_str().parse::<AddonDateMode>()?, mode);
        }
        Ok(())
    }

    #[test]
    fn calculate_addon_line_covers_all_six_pricing_units() -> Result<(), Box<dyn std::error::Error>>
    {
        let base_input = |unit: AddonPricingUnit, unit_price: Option<Decimal>| AddonLineInput {
            listing_addon_id: Uuid::new_v4(),
            catalogue_id: None,
            name: "Service".to_string(),
            pricing_unit: unit,
            unit_price_listing: unit_price,
            quantity: 2,
            nights: 3,
            guests: 4,
            service_date: None,
            guest_note: None,
            is_taxable: true,
            exchange_rate: dec!(1),
            tax_rate: dec!(0.15),
        };

        // 1. PerStay: 100 * 2 = 200.00, tax = 30.00
        let per_stay =
            calculate_addon_line(&base_input(AddonPricingUnit::PerStay, Some(dec!(100))))?;
        assert_eq!(per_stay.line_subtotal, dec!(200.00));
        assert_eq!(per_stay.line_tax, dec!(30.00));

        // 2. PerNight: 50 * 3 * 2 = 300.00, tax = 45.00
        let per_night =
            calculate_addon_line(&base_input(AddonPricingUnit::PerNight, Some(dec!(50))))?;
        assert_eq!(per_night.line_subtotal, dec!(300.00));
        assert_eq!(per_night.line_tax, dec!(45.00));

        // 3. PerPerson: 25 * 4 * 2 = 200.00, tax = 30.00
        let per_person =
            calculate_addon_line(&base_input(AddonPricingUnit::PerPerson, Some(dec!(25))))?;
        assert_eq!(per_person.line_subtotal, dec!(200.00));
        assert_eq!(per_person.line_tax, dec!(30.00));

        // 4. PerPersonPerNight: 10 * 4 * 3 * 2 = 240.00, tax = 36.00
        let pp_pn = calculate_addon_line(&base_input(
            AddonPricingUnit::PerPersonPerNight,
            Some(dec!(10)),
        ))?;
        assert_eq!(pp_pn.line_subtotal, dec!(240.00));
        assert_eq!(pp_pn.line_tax, dec!(36.00));

        // 5. PerTrip: 80 * 2 = 160.00, tax = 24.00
        let per_trip =
            calculate_addon_line(&base_input(AddonPricingUnit::PerTrip, Some(dec!(80))))?;
        assert_eq!(per_trip.line_subtotal, dec!(160.00));
        assert_eq!(per_trip.line_tax, dec!(24.00));

        // 6a. QuoteOnRequest without price -> ADDON_QUOTE_REQUIRED
        let unquoted = calculate_addon_line(&base_input(AddonPricingUnit::QuoteOnRequest, None));
        assert!(matches!(
            unquoted,
            Err(AddonValidationError::QuoteRequired(_))
        ));
        if let Err(err) = unquoted {
            assert_eq!(err.code(), "ADDON_QUOTE_REQUIRED");
            assert_eq!(err.http_status(), 400);
        }

        // 6b. QuoteOnRequest once quoted by host -> unit_price * quantity
        let quoted = calculate_addon_line(&base_input(
            AddonPricingUnit::QuoteOnRequest,
            Some(dec!(175.50)),
        ))?;
        assert_eq!(quoted.line_subtotal, dec!(351.00));
        assert_eq!(quoted.line_tax, dec!(52.65));

        Ok(())
    }

    #[test]
    fn calculate_addon_line_fx_rounding_and_non_taxable() -> Result<(), Box<dyn std::error::Error>>
    {
        let input = AddonLineInput {
            listing_addon_id: Uuid::new_v4(),
            catalogue_id: Some(Uuid::new_v4()),
            name: "Airport Transfer".to_string(),
            pricing_unit: AddonPricingUnit::PerTrip,
            unit_price_listing: Some(dec!(33.33)),
            quantity: 3,
            nights: 4,
            guests: 2,
            service_date: Some(sample_date(2026, 7, 10)?),
            guest_note: Some("  AA 1234  ".to_string()),
            is_taxable: false,
            exchange_rate: dec!(1.555),
            tax_rate: dec!(0.15),
        };
        let calc = calculate_addon_line(&input)?;
        // 33.33 * 3 = 99.99; 99.99 * 1.555 = 155.48445 -> 155.48
        assert_eq!(calc.line_subtotal, dec!(155.48));
        // 33.33 * 1.555 = 51.82815 -> 51.83
        assert_eq!(calc.unit_price_payment, dec!(51.83));
        assert_eq!(calc.line_tax, dec!(0));
        assert_eq!(calc.guest_note.as_deref(), Some("AA 1234"));
        Ok(())
    }

    #[test]
    fn calculate_addon_line_overflow_and_price_boundaries() {
        let overflow_input = AddonLineInput {
            listing_addon_id: Uuid::new_v4(),
            catalogue_id: None,
            name: "Huge".to_string(),
            pricing_unit: AddonPricingUnit::PerPersonPerNight,
            unit_price_listing: Some(MAX_ADDON_UNIT_PRICE),
            quantity: i32::MAX,
            nights: i32::MAX,
            guests: i32::MAX,
            service_date: None,
            guest_note: None,
            is_taxable: true,
            exchange_rate: dec!(1),
            tax_rate: dec!(0.15),
        };
        let err = calculate_addon_line(&overflow_input);
        assert_eq!(err, Err(AddonValidationError::AmountOverflow));
        if let Err(e) = err {
            assert_eq!(e.code(), "ADDON_AMOUNT_OVERFLOW");
        }

        // Decimal multiplication overflow after i64 multiplier succeeds
        let dec_overflow = AddonLineInput {
            listing_addon_id: Uuid::new_v4(),
            catalogue_id: None,
            name: "Dec Overflow".to_string(),
            pricing_unit: AddonPricingUnit::PerPersonPerNight,
            unit_price_listing: Some(MAX_ADDON_UNIT_PRICE),
            quantity: 1_000_000,
            nights: 1_000_000,
            guests: 1_000_000,
            service_date: None,
            guest_note: None,
            is_taxable: true,
            exchange_rate: dec!(1000),
            tax_rate: dec!(0.15),
        };
        assert_eq!(
            calculate_addon_line(&dec_overflow),
            Err(AddonValidationError::AmountOverflow)
        );

        // Zero price is valid; negative and >2 decimal places are invalid
        let zero_price = AddonLineInput {
            listing_addon_id: Uuid::new_v4(),
            catalogue_id: None,
            name: "Complimentary".to_string(),
            pricing_unit: AddonPricingUnit::PerStay,
            unit_price_listing: Some(dec!(0.00)),
            quantity: 1,
            nights: 1,
            guests: 1,
            service_date: None,
            guest_note: None,
            is_taxable: false,
            exchange_rate: dec!(1),
            tax_rate: dec!(0.15),
        };
        assert!(calculate_addon_line(&zero_price).is_ok());

        let negative = AddonLineInput {
            unit_price_listing: Some(dec!(-0.01)),
            ..zero_price.clone()
        };
        assert_eq!(
            calculate_addon_line(&negative),
            Err(AddonValidationError::InvalidPrice)
        );

        let three_dp = AddonLineInput {
            unit_price_listing: Some(dec!(12.345)),
            ..zero_price
        };
        assert_eq!(
            calculate_addon_line(&three_dp),
            Err(AddonValidationError::InvalidPrice)
        );
    }

    #[test]
    fn validate_selected_addons_enforces_duplicates_availability_and_quote_mode()
    -> Result<(), Box<dyn std::error::Error>> {
        let check_in = sample_date(2026, 8, 1)?;
        let check_out = sample_date(2026, 8, 5)?;
        let fixed = sample_listing_addon(AddonPricingUnit::PerStay, Some(dec!(120.00)));
        let mut inactive = sample_listing_addon(AddonPricingUnit::PerStay, Some(dec!(50.00)));
        inactive.is_active = false;
        let quote_addon = sample_listing_addon(AddonPricingUnit::QuoteOnRequest, None);

        let available = vec![fixed.clone(), inactive.clone(), quote_addon.clone()];

        // Duplicate IDs
        let dup_err = validate_selected_addons(
            &[
                SelectedAddonInput {
                    listing_addon_id: fixed.id,
                    quantity: 1,
                    service_date: None,
                    guest_note: None,
                    expected_unit_price: None,
                    expected_is_taxable: None,
                },
                SelectedAddonInput {
                    listing_addon_id: fixed.id,
                    quantity: 1,
                    service_date: None,
                    guest_note: None,
                    expected_unit_price: None,
                    expected_is_taxable: None,
                },
            ],
            &available,
            check_in,
            check_out,
            false,
        );
        assert_eq!(dup_err, Err(AddonValidationError::DuplicateAddon(fixed.id)));

        // Inactive or unknown listing addon
        let inactive_err = validate_selected_addons(
            &[SelectedAddonInput {
                listing_addon_id: inactive.id,
                quantity: 1,
                service_date: None,
                guest_note: None,
                expected_unit_price: None,
                expected_is_taxable: None,
            }],
            &available,
            check_in,
            check_out,
            false,
        );
        assert_eq!(
            inactive_err,
            Err(AddonValidationError::Unavailable(inactive.id))
        );

        let unknown_id = Uuid::new_v4();
        let missing_err = validate_selected_addons(
            &[SelectedAddonInput {
                listing_addon_id: unknown_id,
                quantity: 1,
                service_date: None,
                guest_note: None,
                expected_unit_price: None,
                expected_is_taxable: None,
            }],
            &available,
            check_in,
            check_out,
            false,
        );
        assert_eq!(
            missing_err,
            Err(AddonValidationError::Unavailable(unknown_id))
        );

        // QuoteOnRequest blocked for instant checkout, allowed for Request-to-Book
        let quote_sel = [SelectedAddonInput {
            listing_addon_id: quote_addon.id,
            quantity: 1,
            service_date: None,
            guest_note: None,
            expected_unit_price: None,
            expected_is_taxable: None,
        }];
        assert_eq!(
            validate_selected_addons(&quote_sel, &available, check_in, check_out, false),
            Err(AddonValidationError::QuoteRequired(quote_addon.id))
        );
        let allowed = validate_selected_addons(&quote_sel, &available, check_in, check_out, true)?;
        assert_eq!(allowed.len(), 1);
        assert_eq!(allowed[0].addon.id, quote_addon.id);

        Ok(())
    }

    #[test]
    fn validate_selected_addons_enforces_quantity_dates_notes_and_drift()
    -> Result<(), Box<dyn std::error::Error>> {
        let check_in = sample_date(2026, 8, 10)?;
        let check_out = sample_date(2026, 8, 15)?;

        let mut required_date = sample_listing_addon(AddonPricingUnit::PerTrip, Some(dec!(90.00)));
        required_date.date_mode = AddonDateMode::Required;
        required_date.min_quantity = 2;
        required_date.max_quantity = 4;

        let mut no_date = sample_listing_addon(AddonPricingUnit::PerStay, Some(dec!(40.00)));
        no_date.date_mode = AddonDateMode::None;

        let available = vec![required_date.clone(), no_date.clone()];

        // Quantity bounds
        let low_qty = validate_selected_addons(
            &[SelectedAddonInput {
                listing_addon_id: required_date.id,
                quantity: 1,
                service_date: Some(check_in),
                guest_note: None,
                expected_unit_price: None,
                expected_is_taxable: None,
            }],
            &available,
            check_in,
            check_out,
            false,
        );
        assert_eq!(
            low_qty,
            Err(AddonValidationError::InvalidQuantity {
                quantity: 1,
                min: 2,
                max: 4
            })
        );

        let high_qty = validate_selected_addons(
            &[SelectedAddonInput {
                listing_addon_id: required_date.id,
                quantity: 5,
                service_date: Some(check_in),
                guest_note: None,
                expected_unit_price: None,
                expected_is_taxable: None,
            }],
            &available,
            check_in,
            check_out,
            false,
        );
        assert_eq!(
            high_qty,
            Err(AddonValidationError::InvalidQuantity {
                quantity: 5,
                min: 2,
                max: 4
            })
        );

        // Date mode rules & inclusive [check_in, check_out] bounds
        let missing_date = validate_selected_addons(
            &[SelectedAddonInput {
                listing_addon_id: required_date.id,
                quantity: 2,
                service_date: None,
                guest_note: None,
                expected_unit_price: None,
                expected_is_taxable: None,
            }],
            &available,
            check_in,
            check_out,
            false,
        );
        assert!(matches!(
            missing_date,
            Err(AddonValidationError::InvalidServiceDate(_))
        ));

        let forbidden_date = validate_selected_addons(
            &[SelectedAddonInput {
                listing_addon_id: no_date.id,
                quantity: 1,
                service_date: Some(check_in),
                guest_note: None,
                expected_unit_price: None,
                expected_is_taxable: None,
            }],
            &available,
            check_in,
            check_out,
            false,
        );
        assert!(matches!(
            forbidden_date,
            Err(AddonValidationError::InvalidServiceDate(_))
        ));

        let before_check_in = validate_selected_addons(
            &[SelectedAddonInput {
                listing_addon_id: required_date.id,
                quantity: 2,
                service_date: Some(sample_date(2026, 8, 9)?),
                guest_note: None,
                expected_unit_price: None,
                expected_is_taxable: None,
            }],
            &available,
            check_in,
            check_out,
            false,
        );
        assert!(matches!(
            before_check_in,
            Err(AddonValidationError::InvalidServiceDate(_))
        ));

        let after_check_out = validate_selected_addons(
            &[SelectedAddonInput {
                listing_addon_id: required_date.id,
                quantity: 2,
                service_date: Some(sample_date(2026, 8, 16)?),
                guest_note: None,
                expected_unit_price: None,
                expected_is_taxable: None,
            }],
            &available,
            check_in,
            check_out,
            false,
        );
        assert!(matches!(
            after_check_out,
            Err(AddonValidationError::InvalidServiceDate(_))
        ));

        // Exact inclusive boundaries (check_in and check_out) + 500-char guest note
        let exact_ok = validate_selected_addons(
            &[SelectedAddonInput {
                listing_addon_id: required_date.id,
                quantity: 4,
                service_date: Some(check_out),
                guest_note: Some("x".repeat(MAX_ADDON_GUEST_NOTE_LEN)),
                expected_unit_price: Some(dec!(90)),
                expected_is_taxable: Some(true),
            }],
            &available,
            check_in,
            check_out,
            false,
        )?;
        assert_eq!(exact_ok.len(), 1);
        assert_eq!(
            exact_ok[0].guest_note.as_ref().map(|s| s.chars().count()),
            Some(MAX_ADDON_GUEST_NOTE_LEN)
        );

        // 501-char guest note rejected
        let long_note = validate_selected_addons(
            &[SelectedAddonInput {
                listing_addon_id: required_date.id,
                quantity: 2,
                service_date: Some(check_in),
                guest_note: Some("x".repeat(MAX_ADDON_GUEST_NOTE_LEN + 1)),
                expected_unit_price: None,
                expected_is_taxable: None,
            }],
            &available,
            check_in,
            check_out,
            false,
        );
        assert_eq!(long_note, Err(AddonValidationError::InvalidNote));

        // Price drift and taxability drift -> 409 ADDON_CHANGED
        let price_drift = validate_selected_addons(
            &[SelectedAddonInput {
                listing_addon_id: required_date.id,
                quantity: 2,
                service_date: Some(check_in),
                guest_note: None,
                expected_unit_price: Some(dec!(85.00)),
                expected_is_taxable: Some(true),
            }],
            &available,
            check_in,
            check_out,
            false,
        );
        assert_eq!(
            price_drift,
            Err(AddonValidationError::AddonChanged(required_date.id))
        );
        if let Err(err) = price_drift {
            assert_eq!(err.code(), "ADDON_CHANGED");
            assert_eq!(err.http_status(), 409);
        }

        let tax_drift = validate_selected_addons(
            &[SelectedAddonInput {
                listing_addon_id: required_date.id,
                quantity: 2,
                service_date: Some(check_in),
                guest_note: None,
                expected_unit_price: Some(dec!(90.00)),
                expected_is_taxable: Some(false),
            }],
            &available,
            check_in,
            check_out,
            false,
        );
        assert_eq!(
            tax_drift,
            Err(AddonValidationError::AddonChanged(required_date.id))
        );

        Ok(())
    }

    #[test]
    fn request_text_and_price_invariants_are_enforced() {
        let valid_cat = CreateAddonCatalogueRequest {
            slug: "airport_transfer".to_string(),
            name: "  Airport Transfer  ".to_string(),
            description: "  Round-trip private SUV  ".to_string(),
            default_pricing_unit: AddonPricingUnit::PerTrip,
            default_is_taxable: true,
            sort_order: 1,
        }
        .validated();
        assert!(valid_cat.is_ok());
        if let Ok(cat) = valid_cat {
            assert_eq!(cat.name, "Airport Transfer");
            assert_eq!(cat.description, "Round-trip private SUV");
        }

        // Slug bounds & charset
        let bad_slug = CreateAddonCatalogueRequest {
            slug: "a".repeat(MAX_ADDON_SLUG_LEN + 1),
            name: "Valid".to_string(),
            description: String::default(),
            default_pricing_unit: AddonPricingUnit::PerStay,
            default_is_taxable: true,
            sort_order: 0,
        }
        .validated();
        assert_eq!(bad_slug, Err(AddonValidationError::InvalidText("slug")));

        let upper_slug = CreateAddonCatalogueRequest {
            slug: "Airport_Transfer".to_string(),
            name: "Valid".to_string(),
            description: String::default(),
            default_pricing_unit: AddonPricingUnit::PerStay,
            default_is_taxable: true,
            sort_order: 0,
        }
        .validated();
        assert_eq!(upper_slug, Err(AddonValidationError::InvalidText("slug")));

        // Name, description, note_prompt bounds
        let long_name = CreateListingAddonRequest {
            catalogue_id: None,
            name: "n".repeat(MAX_ADDON_NAME_LEN + 1),
            description: String::default(),
            pricing_unit: AddonPricingUnit::PerStay,
            unit_price: Some(dec!(10.00)),
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 2,
            date_mode: AddonDateMode::None,
            note_prompt: None,
            sort_order: 0,
        }
        .validated();
        assert_eq!(long_name, Err(AddonValidationError::InvalidText("name")));

        let long_desc = CreateListingAddonRequest {
            catalogue_id: None,
            name: "Chef".to_string(),
            description: "d".repeat(MAX_ADDON_DESCRIPTION_LEN + 1),
            pricing_unit: AddonPricingUnit::PerStay,
            unit_price: Some(dec!(10.00)),
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 2,
            date_mode: AddonDateMode::None,
            note_prompt: None,
            sort_order: 0,
        }
        .validated();
        assert_eq!(
            long_desc,
            Err(AddonValidationError::InvalidText("description"))
        );

        let long_prompt = CreateListingAddonRequest {
            catalogue_id: None,
            name: "Chef".to_string(),
            description: String::default(),
            pricing_unit: AddonPricingUnit::PerStay,
            unit_price: Some(dec!(10.00)),
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 2,
            date_mode: AddonDateMode::None,
            note_prompt: Some("p".repeat(MAX_ADDON_NOTE_PROMPT_LEN + 1)),
            sort_order: 0,
        }
        .validated();
        assert_eq!(
            long_prompt,
            Err(AddonValidationError::InvalidText("note_prompt"))
        );

        // Pricing unit / price nullability mismatch
        let quote_with_price = CreateListingAddonRequest {
            catalogue_id: None,
            name: "Custom Tour".to_string(),
            description: String::default(),
            pricing_unit: AddonPricingUnit::QuoteOnRequest,
            unit_price: Some(dec!(50.00)),
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 2,
            date_mode: AddonDateMode::Optional,
            note_prompt: None,
            sort_order: 0,
        }
        .validated();
        assert_eq!(quote_with_price, Err(AddonValidationError::InvalidPrice));

        let fixed_without_price = CreateListingAddonRequest {
            catalogue_id: None,
            name: "Transfer".to_string(),
            description: String::default(),
            pricing_unit: AddonPricingUnit::PerTrip,
            unit_price: None,
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 2,
            date_mode: AddonDateMode::Optional,
            note_prompt: None,
            sort_order: 0,
        }
        .validated();
        assert_eq!(fixed_without_price, Err(AddonValidationError::InvalidPrice));
    }
}
