//! Spec 108 FR-12: locale money formatting from `Decimal`, with no `f64`.
//! Every cell of the spec table is pinned here (verified against CLDR 47).

use common::locale::SupportedLocale::{self, En, Es, Fr};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use std::path::{Path, PathBuf};
use web_ui_common::l10n::money::{MoneyFormatError, MoneyStyle, format_money};

const NBSP: char = '\u{a0}';
const NNBSP: char = '\u{202f}';

fn item(locale: SupportedLocale, currency: &str, amount: Decimal) -> String {
    match format_money(locale, currency, amount, MoneyStyle::Item) {
        Ok(text) => text,
        Err(e) => panic!("{locale} {currency} {amount}: {e}"),
    }
}

fn headline(locale: SupportedLocale, currency: &str, amount: Decimal) -> String {
    match format_money(locale, currency, amount, MoneyStyle::Headline) {
        Ok(text) => text,
        Err(e) => panic!("{locale} {currency} {amount}: {e}"),
    }
}

/// The spec's FR-12 table, with its spaces written out: U+00A0 between an
/// amount and a code or suffix symbol, U+202F as the French group separator.
#[test]
fn every_cell_of_the_spec_table() {
    let amount = dec!(1234.50);
    let table: [(&str, [String; 3]); 6] = [
        (
            "USD",
            [
                "US$1,234.50".into(),
                format!("1234,50{NBSP}US$"),
                format!("1{NNBSP}234,50{NBSP}$US"),
            ],
        ),
        (
            "JMD",
            [
                "J$1,234.50".into(),
                format!("1234,50{NBSP}JMD"),
                format!("1{NNBSP}234,50{NBSP}JMD"),
            ],
        ),
        (
            "CAD",
            [
                "CA$1,234.50".into(),
                format!("1234,50{NBSP}CAD"),
                format!("1{NNBSP}234,50{NBSP}$CA"),
            ],
        ),
        (
            "GBP",
            [
                "£1,234.50".into(),
                format!("1234,50{NBSP}GBP"),
                format!("1{NNBSP}234,50{NBSP}£GB"),
            ],
        ),
        (
            "EUR",
            [
                "€1,234.50".into(),
                format!("1234,50{NBSP}€"),
                format!("1{NNBSP}234,50{NBSP}€"),
            ],
        ),
        (
            "TTD",
            [
                format!("TTD{NBSP}1,234.50"),
                format!("1234,50{NBSP}TTD"),
                format!("1{NNBSP}234,50{NBSP}TTD"),
            ],
        ),
    ];
    for (currency, [en, es, fr]) in table {
        assert_eq!(item(En, currency, amount), en, "en {currency}");
        assert_eq!(item(Es, currency, amount), es, "es {currency}");
        assert_eq!(item(Fr, currency, amount), fr, "fr {currency}");
    }
}

#[test]
fn currency_codes_are_case_insensitive() {
    assert_eq!(item(En, "usd", dec!(5)), "US$5.00");
    assert_eq!(item(Fr, "jmd", dec!(5)), format!("5,00{NBSP}JMD"));
}

#[test]
fn spanish_groups_only_from_five_digits() {
    assert_eq!(item(Es, "EUR", dec!(1234.5)), format!("1234,50{NBSP}€"));
    assert_eq!(item(Es, "EUR", dec!(12345.5)), format!("12.345,50{NBSP}€"));
    assert_eq!(
        item(Es, "EUR", dec!(1234567.89)),
        format!("1.234.567,89{NBSP}€")
    );
}

#[test]
fn negative_amounts_put_the_sign_first() {
    assert_eq!(item(En, "USD", dec!(-325.5)), "-US$325.50");
    assert_eq!(item(En, "TTD", dec!(-325.5)), format!("-TTD{NBSP}325.50"));
    assert_eq!(item(Es, "USD", dec!(-325.5)), format!("-325,50{NBSP}US$"));
    assert_eq!(item(Fr, "USD", dec!(-325.5)), format!("-325,50{NBSP}$US"));
}

#[test]
fn zero_and_amounts_that_round_to_zero_have_no_sign() {
    assert_eq!(item(En, "USD", Decimal::ZERO), "US$0.00");
    assert_eq!(item(En, "USD", dec!(-0.001)), "US$0.00");
    assert_eq!(item(Fr, "EUR", dec!(-0.004)), format!("0,00{NBSP}€"));
}

/// Rounding matches pricing (`Decimal::round_dp`, banker's rounding) and
/// `common::money::grouped`, so a figure never differs by a cent from the
/// one pricing stored.
#[test]
fn rounding_matches_pricing() {
    for amount in [
        dec!(0.005),
        dec!(0.015),
        dec!(2.345),
        dec!(2.355),
        dec!(19.999),
        dec!(1234.5678),
    ] {
        let expected = format!("US${}", common::money::grouped(amount));
        assert_eq!(item(En, "USD", amount), expected, "{amount}");
    }
}

#[test]
fn headline_prices_are_whole_units() {
    assert_eq!(headline(En, "USD", dec!(1650.4)), "US$1,650");
    assert_eq!(headline(En, "JMD", dec!(1650.00)), "J$1,650");
    assert_eq!(headline(Es, "USD", dec!(1650.4)), format!("1650{NBSP}US$"));
    assert_eq!(
        headline(Fr, "USD", dec!(12345.6)),
        format!("12{NNBSP}346{NBSP}$US")
    );
    assert_eq!(
        headline(En, "USD", dec!(1650.5)),
        format!("US${}", common::money::grouped_whole(dec!(1650.5))),
        "rounds like common::money"
    );
}

#[test]
fn no_locale_ever_shows_a_bare_dollar_sign() {
    for locale in SupportedLocale::ALL {
        for currency in ["USD", "JMD", "CAD", "TTD", "BBD", "XCD"] {
            let text = item(locale, currency, dec!(1234.5));
            let bare = text
                .char_indices()
                .filter(|(_, c)| *c == '$')
                .any(|(i, _)| {
                    let before = text[..i].chars().next_back();
                    let after = text[i + 1..].chars().next();
                    !before.is_some_and(char::is_alphabetic)
                        && !after.is_some_and(char::is_alphabetic)
                });
            assert!(!bare, "{locale} {currency}: {text:?}");
        }
    }
}

/// Only the presentation changes: the digits of every rendering are the
/// digits of the rounded `Decimal`.
#[test]
fn every_locale_shows_the_same_value() {
    for amount in [
        dec!(0),
        dec!(0.01),
        dec!(7.5),
        dec!(999.99),
        dec!(1234.5),
        dec!(98765432.1),
        dec!(-325.5),
    ] {
        let expected: String = format!("{:.2}", amount.round_dp(2).abs())
            .chars()
            .filter(char::is_ascii_digit)
            .collect();
        for locale in SupportedLocale::ALL {
            for currency in ["USD", "JMD", "EUR"] {
                let digits: String = item(locale, currency, amount)
                    .chars()
                    .filter(char::is_ascii_digit)
                    .collect();
                assert_eq!(digits, expected, "{locale} {currency} {amount}");
            }
        }
    }
}

#[test]
fn malformed_currency_codes_are_an_error_not_a_guess() {
    for bad in ["", "US", "USDX", "U$D", "12E"] {
        assert!(
            matches!(
                format_money(En, bad, dec!(1), MoneyStyle::Item),
                Err(MoneyFormatError::InvalidCurrency(_))
            ),
            "{bad:?}"
        );
    }
}

fn ftl_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            ftl_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "ftl") {
            out.push(path);
        }
    }
}

/// Fluent's `NUMBER()` is `f64`-backed, so money must reach a message as an
/// already formatted string (spec 108 FR-12), never through `NUMBER()`.
#[test]
fn no_message_formats_money_with_number() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for krate in ["web_ui_common/src", "web_ui_guest/src", "web_ui_admin/src"] {
        ftl_files(&workspace.join(krate), &mut files);
    }
    assert!(!files.is_empty(), "the catalogs were found");
    let money = [
        "amount", "total", "price", "balance", "refund", "deposit", "fee", "subtotal",
    ];
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            panic!("read {}", file.display());
        };
        for (line_no, line) in text.lines().enumerate() {
            for call in line.split("NUMBER(").skip(1) {
                let arg = call
                    .trim_start()
                    .trim_start_matches('$')
                    .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
                    .next()
                    .unwrap_or_default()
                    .to_lowercase();
                assert!(
                    !money.iter().any(|m| arg.contains(m)),
                    "{}:{}: money variable ${arg} must be passed pre-formatted, not via NUMBER()",
                    file.display(),
                    line_no + 1
                );
            }
        }
    }
}
