//! Money shown in the guest's language (spec 108 FR-12).
//!
//! Amounts stay `rust_decimal::Decimal` end to end. The figure is rounded
//! the way pricing rounds, handed to ICU as a decimal *string* (so no
//! floating-point value is involved), and grouped with the locale's CLDR
//! separators. The currency
//! symbol and its position come from [`symbol`], which follows CLDR 47 except
//! where CLDR's symbol would be a bare `$`: no locale ever shows one.
//!
//! The admin portal, emails, CSV and tax documents keep `common::money`.

use std::str::FromStr;
use std::sync::LazyLock;

use common::locale::SupportedLocale;
use icu_decimal::DecimalFormatter;
use icu_decimal::input::Decimal as IcuDecimal;
use icu_decimal::preferences::DecimalFormatterPreferences;
use rust_decimal::Decimal;

/// How much of an amount to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoneyStyle {
    /// Two decimal places: line items, totals, balances.
    Item,
    /// Whole units: headline prices such as "from US$1,650 a night".
    Headline,
}

/// Why an amount could not be shown. There is no fallback text for money.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MoneyFormatError {
    /// The currency is not a three-letter ISO 4217 code.
    #[error("not a three-letter currency code: {0:?}")]
    InvalidCurrency(String),
    /// The CLDR number data for the locale could not be loaded.
    #[error("no number formatter for locale {0}")]
    FormatterUnavailable(SupportedLocale),
    /// The rounded amount could not be read back as an ICU decimal.
    #[error("amount {0} could not be prepared for formatting")]
    UnreadableAmount(String),
}

/// Where the symbol goes relative to the figure.
enum Placement {
    /// Directly before the figure: `US$1,234.50`.
    Before,
    /// Before the figure with a no-break space: `TTD 1,234.50`.
    BeforeSpaced,
    /// After the figure with a no-break space: `1234,50 US$`.
    AfterSpaced,
}

const NBSP: char = '\u{a0}';

/// The currency's symbol in `locale` and where it goes. `code` is an
/// upper-case ISO code; one the table does not know shows as itself.
fn symbol(locale: SupportedLocale, code: &str) -> (String, Placement) {
    let known = match (locale, code) {
        // CLDR `en` uses a bare `$` for USD; the app disambiguates (FR-12).
        (SupportedLocale::En, "USD") => Some("US$"),
        // CLDR has `JMD 1,234.50`; the app keeps the local `J$` (2026-12-05).
        (SupportedLocale::En, "JMD") => Some("J$"),
        (SupportedLocale::En, "CAD") => Some("CA$"),
        (SupportedLocale::En, "GBP") => Some("£"),
        (SupportedLocale::En, "EUR") => Some("€"),
        (SupportedLocale::Es, "USD") => Some("US$"),
        (SupportedLocale::Es, "EUR") => Some("€"),
        (SupportedLocale::Fr, "USD") => Some("$US"),
        (SupportedLocale::Fr, "CAD") => Some("$CA"),
        (SupportedLocale::Fr, "GBP") => Some("£GB"),
        (SupportedLocale::Fr, "EUR") => Some("€"),
        _ => None,
    };
    let placement = match (locale, known.is_some()) {
        (SupportedLocale::En, true) => Placement::Before,
        (SupportedLocale::En, false) => Placement::BeforeSpaced,
        (SupportedLocale::Es | SupportedLocale::Fr, _) => Placement::AfterSpaced,
    };
    (known.unwrap_or(code).to_string(), placement)
}

/// One CLDR decimal formatter per locale, built once. `None` (logged) if
/// the compiled data for the locale cannot be loaded.
fn formatter(locale: SupportedLocale) -> Option<&'static DecimalFormatter> {
    static EN: LazyLock<Option<DecimalFormatter>> =
        LazyLock::new(|| build(icu_locale_core::locale!("en"), SupportedLocale::En));
    static ES: LazyLock<Option<DecimalFormatter>> =
        LazyLock::new(|| build(icu_locale_core::locale!("es"), SupportedLocale::Es));
    static FR: LazyLock<Option<DecimalFormatter>> =
        LazyLock::new(|| build(icu_locale_core::locale!("fr"), SupportedLocale::Fr));
    match locale {
        SupportedLocale::En => EN.as_ref(),
        SupportedLocale::Es => ES.as_ref(),
        SupportedLocale::Fr => FR.as_ref(),
    }
}

fn build(icu_locale: icu_locale_core::Locale, locale: SupportedLocale) -> Option<DecimalFormatter> {
    DecimalFormatter::try_new(
        DecimalFormatterPreferences::from(&icu_locale),
        Default::default(),
    )
    .inspect_err(|e| tracing::error!(%locale, error = ?e, "CLDR decimal data unavailable"))
    .ok()
}

/// `amount` of `currency` written the way `locale` writes money, e.g.
/// `US$1,234.50` (en), `1234,50 US$` (es) or `1 234,50 $US` (fr).
///
/// Rounds like pricing (`Decimal::round_dp`): to cents for
/// [`MoneyStyle::Item`], to whole units for [`MoneyStyle::Headline`]. A
/// negative amount puts the minus sign first; an amount that rounds to zero
/// has no sign.
pub fn format_money(
    locale: SupportedLocale,
    currency: &str,
    amount: Decimal,
    style: MoneyStyle,
) -> Result<String, MoneyFormatError> {
    let code = currency.trim().to_ascii_uppercase();
    if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(MoneyFormatError::InvalidCurrency(currency.to_string()));
    }
    let places: u32 = match style {
        MoneyStyle::Item => 2,
        MoneyStyle::Headline => 0,
    };
    let rounded = amount.round_dp(places);
    let negative = rounded.is_sign_negative() && !rounded.is_zero();
    let figure = format_figure(locale, rounded.abs(), places)?;
    let (symbol, placement) = symbol(locale, &code);
    let sign = if negative { "-" } else { "" };
    Ok(match placement {
        Placement::Before => format!("{sign}{symbol}{figure}"),
        Placement::BeforeSpaced => format!("{sign}{symbol}{NBSP}{figure}"),
        Placement::AfterSpaced => format!("{sign}{figure}{NBSP}{symbol}"),
    })
}

/// The unsigned figure with the locale's grouping and decimal separator,
/// padded to `places` decimals.
fn format_figure(
    locale: SupportedLocale,
    unsigned: Decimal,
    places: u32,
) -> Result<String, MoneyFormatError> {
    let formatter = formatter(locale).ok_or(MoneyFormatError::FormatterUnavailable(locale))?;
    let text = unsigned.to_string();
    let mut decimal = IcuDecimal::from_str(&text).map_err(|e| {
        tracing::error!(amount = %text, error = ?e, "Decimal string not accepted by ICU");
        MoneyFormatError::UnreadableAmount(text.clone())
    })?;
    decimal.trim_end();
    // `places` is 0 or 2, so the cast cannot truncate.
    decimal.pad_end(-(places as i16));
    Ok(formatter.format(&decimal).to_string())
}
