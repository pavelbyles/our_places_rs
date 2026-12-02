//! Integration tests for checkout holds with add-on services and history snapshots.

use super::unavailable_ranges_tests::{HOLD_MINUTES, day, host, listing, new_booking, user};
use super::{create_booking, expire_stale_holds, get_booking_history, transfer_booking_guest};
use crate::addon::{create_listing_addon, get_booking_addons, update_listing_addon};
use crate::error::DbError;
use crate::models::UserRole;
use common::addon::{
    AddonDateMode, AddonPricingUnit, AddonValidationError, CreateListingAddonRequest,
    SelectedAddonInput, UpdateListingAddonRequest,
};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
use sqlx_db_tester::TestPg;
use std::path::Path;

fn test_db() -> TestPg {
    dotenvy::dotenv().ok();
    let db_url = std::env::var(crate::DATABASE_URL_ENV)
        .unwrap_or_else(|_| "postgres://postgres:password@localhost:5432/our_places".into());
    TestPg::new(db_url, Path::new("migrations"))
}

async fn seed_eur_rate(pool: &PgPool, rate: Decimal) {
    sqlx::query!(
        r#"
        INSERT INTO currency_exchange_rates (base_currency, target_currency, rate, effective_at)
        VALUES ('USD', 'EUR', $1, NOW() - INTERVAL '1 hour')
        "#,
        rate
    )
    .execute(pool)
    .await
    .expect("seed EUR rate");
}

#[tokio::test]
async fn hold_with_addons_calculates_fx_taxes_snapshots_and_survives_edits() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let host_id = host(&pool).await;
    let villa = listing(&pool, host_id).await;
    let guest_id = user(&pool, UserRole::Booker).await;
    let promoted_guest_id = user(&pool, UserRole::Booker).await;
    seed_eur_rate(&pool, dec!(0.90)).await;

    // 1. Taxable per-stay chef add-on (USD 100.00)
    let chef = create_listing_addon(
        &pool,
        villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Private Chef".to_string(),
            description: "Dinner service".to_string(),
            pricing_unit: AddonPricingUnit::PerStay,
            unit_price: Some(dec!(100.00)),
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 5,
            date_mode: AddonDateMode::Optional,
            note_prompt: Some("Allergies".to_string()),
            sort_order: 1,
        },
    )
    .await
    .expect("create chef addon");

    // 2. Non-taxable per-trip airport transfer (USD 80.00)
    let transfer = create_listing_addon(
        &pool,
        villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Airport Transfer".to_string(),
            description: "Round trip".to_string(),
            pricing_unit: AddonPricingUnit::PerTrip,
            unit_price: Some(dec!(80.00)),
            is_taxable: false,
            min_quantity: 1,
            max_quantity: 3,
            date_mode: AddonDateMode::Required,
            note_prompt: Some("Flight number".to_string()),
            sort_order: 2,
        },
    )
    .await
    .expect("create transfer addon");

    let check_in = day(6, 10);
    let check_out = day(6, 12); // 2 nights * 200 = 400 USD -> 360 EUR
    let mut hold_req = new_booking(guest_id, villa, check_in, check_out);
    hold_req.currency = "EUR".to_string();
    hold_req.daily_rate = dec!(180.00);
    hold_req.sub_total_price = dec!(360.00);
    hold_req.tax_rate = dec!(0.15);
    hold_req.exchange_rate = dec!(0.90);
    hold_req.selected_addons = vec![
        SelectedAddonInput {
            listing_addon_id: chef.id,
            quantity: 2, // 200 USD * 0.90 = 180.00 EUR (taxable -> 27.00 EUR tax)
            service_date: Some(check_in),
            guest_note: Some("  No shellfish  ".to_string()),
            expected_unit_price: Some(dec!(100.00)),
            expected_is_taxable: Some(true),
        },
        SelectedAddonInput {
            listing_addon_id: transfer.id,
            quantity: 1, // 80 USD * 0.90 = 72.00 EUR (non-taxable -> 0.00 EUR tax)
            service_date: Some(check_out),
            guest_note: Some("AA 1234".to_string()),
            expected_unit_price: Some(dec!(80.00)),
            expected_is_taxable: Some(false),
        },
    ];

    let booking = create_booking(&pool, &hold_req, HOLD_MINUTES)
        .await
        .expect("create hold with add-ons");

    // Addons subtotal: 180.00 + 72.00 = 252.00; taxable: 180.00
    assert_eq!(booking.addons_subtotal, dec!(252.00));
    assert_eq!(booking.taxable_addons_subtotal, dec!(180.00));
    // Platform fee = 5% of 360.00 = 18.00 (add-ons excluded)
    assert_eq!(booking.platform_fee, dec!(18.00));
    // Tax = 15% of (360.00 + 180.00) = 81.00
    assert_eq!(booking.tax_value, Some(dec!(81.00)));
    // Total = 360.00 + 252.00 + 81.00 + 18.00 = 711.00
    assert_eq!(booking.total_price, dec!(711.00));

    let snapshots = get_booking_addons(&pool, booking.id)
        .await
        .expect("load booking addons");
    assert_eq!(snapshots.len(), 2);
    assert_eq!(snapshots[0].name, "Private Chef");
    assert_eq!(snapshots[0].unit_price_listing, dec!(100.00));
    assert_eq!(snapshots[0].unit_price_payment, dec!(90.00));
    assert_eq!(snapshots[0].line_subtotal, dec!(180.00));
    assert_eq!(snapshots[0].line_tax, dec!(27.00));
    assert_eq!(snapshots[0].guest_note.as_deref(), Some("No shellfish"));

    assert_eq!(snapshots[1].name, "Airport Transfer");
    assert_eq!(snapshots[1].unit_price_listing, dec!(80.00));
    assert_eq!(snapshots[1].unit_price_payment, dec!(72.00));
    assert_eq!(snapshots[1].line_subtotal, dec!(72.00));
    assert_eq!(snapshots[1].line_tax, dec!(0.00));

    let history = get_booking_history(&pool, booking.id)
        .await
        .expect("load history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].addons_subtotal, dec!(252.00));
    assert_eq!(history[0].addons_snapshot.0.len(), 2);
    assert_eq!(history[0].addons_snapshot.0[0].line_subtotal, dec!(180.00));
    assert_eq!(history[0].addons_snapshot.0[1].line_subtotal, dec!(72.00));

    // Mutate and deactivate source listing add-ons; snapshots must stay immutable.
    update_listing_addon(
        &pool,
        villa,
        chef.id,
        &UpdateListingAddonRequest {
            unit_price: Some(dec!(999.00)),
            is_active: Some(false),
            ..Default::default()
        },
    )
    .await
    .expect("update chef addon");

    let after_edit = get_booking_addons(&pool, booking.id)
        .await
        .expect("reload booking addons");
    assert_eq!(after_edit, snapshots);

    // Transfer guest and expire hold; both history transitions preserve addons_snapshot.
    transfer_booking_guest(&pool, booking.id, promoted_guest_id)
        .await
        .expect("transfer guest");

    sqlx::query("UPDATE booking SET expires_at = NOW() - INTERVAL '1 minute' WHERE id = $1")
        .bind(booking.id)
        .execute(&pool)
        .await
        .expect("expire hold");
    let expired = expire_stale_holds(&pool).await.expect("expire sweep");
    assert_eq!(expired.len(), 1);

    let full_history = get_booking_history(&pool, booking.id)
        .await
        .expect("load full history");
    assert_eq!(full_history.len(), 3);
    for entry in &full_history {
        assert_eq!(entry.addons_subtotal, dec!(252.00));
        assert_eq!(entry.addons_snapshot.0.len(), 2);
    }

    // Also verify cancel_guest_holds snapshots add-ons when a new hold supersedes an active one.
    let mut active_hold = new_booking(promoted_guest_id, villa, day(7, 1), day(7, 3));
    active_hold.selected_addons = vec![SelectedAddonInput {
        listing_addon_id: transfer.id,
        quantity: 2,
        service_date: Some(day(7, 1)),
        guest_note: None,
        expected_unit_price: None,
        expected_is_taxable: None,
    }];
    let first = create_booking(&pool, &active_hold, HOLD_MINUTES)
        .await
        .expect("first hold");

    let replacement = new_booking(promoted_guest_id, villa, day(8, 1), day(8, 3));
    create_booking(&pool, &replacement, HOLD_MINUTES)
        .await
        .expect("replacement hold");

    let first_history = get_booking_history(&pool, first.id)
        .await
        .expect("first hold history");
    assert_eq!(first_history.len(), 2);
    assert_eq!(first_history[1].addons_subtotal, dec!(160.00));
    assert_eq!(first_history[1].addons_snapshot.0.len(), 1);
}

#[tokio::test]
async fn hold_rejects_invalid_drift_duplicate_cross_listing_quote_required_and_missing_fx() {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let host_id = host(&pool).await;
    let villa = listing(&pool, host_id).await;
    let other_villa = listing(&pool, host_id).await;
    let guest_id = user(&pool, UserRole::Booker).await;

    let fixed = create_listing_addon(
        &pool,
        villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Grocery Pre-Stocking".to_string(),
            description: String::default(),
            pricing_unit: AddonPricingUnit::PerStay,
            unit_price: Some(dec!(120.00)),
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 2,
            date_mode: AddonDateMode::None,
            note_prompt: None,
            sort_order: 1,
        },
    )
    .await
    .expect("create fixed addon");

    let quote_only = create_listing_addon(
        &pool,
        villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Private Yacht".to_string(),
            description: String::default(),
            pricing_unit: AddonPricingUnit::QuoteOnRequest,
            unit_price: None,
            is_taxable: true,
            min_quantity: 1,
            max_quantity: 1,
            date_mode: AddonDateMode::Optional,
            note_prompt: None,
            sort_order: 2,
        },
    )
    .await
    .expect("create quote-only addon");

    let foreign = create_listing_addon(
        &pool,
        other_villa,
        &CreateListingAddonRequest {
            catalogue_id: None,
            name: "Other Villa Transfer".to_string(),
            description: String::default(),
            pricing_unit: AddonPricingUnit::PerTrip,
            unit_price: Some(dec!(60.00)),
            is_taxable: false,
            min_quantity: 1,
            max_quantity: 2,
            date_mode: AddonDateMode::None,
            note_prompt: None,
            sort_order: 1,
        },
    )
    .await
    .expect("create foreign addon");

    let base_req = |selected: Vec<SelectedAddonInput>| {
        let mut req = new_booking(guest_id, villa, day(9, 1), day(9, 4));
        req.selected_addons = selected;
        req
    };

    // 1. QuoteOnRequest rejected on instant hold
    let err = create_booking(
        &pool,
        &base_req(vec![SelectedAddonInput {
            listing_addon_id: quote_only.id,
            quantity: 1,
            service_date: None,
            guest_note: None,
            expected_unit_price: None,
            expected_is_taxable: None,
        }]),
        HOLD_MINUTES,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(
            err,
            DbError::AddonValidation(AddonValidationError::QuoteRequired(id)) if id == quote_only.id
        ),
        "got {err:?}"
    );

    // 2. Price drift rejected with AddonChanged (409)
    let err = create_booking(
        &pool,
        &base_req(vec![SelectedAddonInput {
            listing_addon_id: fixed.id,
            quantity: 1,
            service_date: None,
            guest_note: None,
            expected_unit_price: Some(dec!(99.00)),
            expected_is_taxable: Some(true),
        }]),
        HOLD_MINUTES,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(
            err,
            DbError::AddonValidation(AddonValidationError::AddonChanged(id)) if id == fixed.id
        ),
        "got {err:?}"
    );

    // 3. Duplicate listing_addon_id rejected
    let err = create_booking(
        &pool,
        &base_req(vec![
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
        ]),
        HOLD_MINUTES,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(
            err,
            DbError::AddonValidation(AddonValidationError::DuplicateAddon(id)) if id == fixed.id
        ),
        "got {err:?}"
    );

    // 4. Cross-listing listing_addon_id rejected as Unavailable
    let err = create_booking(
        &pool,
        &base_req(vec![SelectedAddonInput {
            listing_addon_id: foreign.id,
            quantity: 1,
            service_date: None,
            guest_note: None,
            expected_unit_price: None,
            expected_is_taxable: None,
        }]),
        HOLD_MINUTES,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(
            err,
            DbError::AddonValidation(AddonValidationError::Unavailable(id)) if id == foreign.id
        ),
        "got {err:?}"
    );

    // 5. Missing FX pair when exchange_rate is not locked (Decimal::ZERO) -> FxRateUnavailable
    let mut missing_fx = base_req(vec![SelectedAddonInput {
        listing_addon_id: fixed.id,
        quantity: 1,
        service_date: None,
        guest_note: None,
        expected_unit_price: None,
        expected_is_taxable: None,
    }]);
    missing_fx.currency = "CAD".to_string();
    missing_fx.exchange_rate = Decimal::ZERO;
    let err = create_booking(&pool, &missing_fx, HOLD_MINUTES)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            DbError::FxRateUnavailable { ref base, ref target } if base == "USD" && target == "CAD"
        ),
        "got {err:?}"
    );
}
