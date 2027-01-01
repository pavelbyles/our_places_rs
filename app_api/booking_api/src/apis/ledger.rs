//! Host payout ledger and admin payout status.

use actix_web::{HttpRequest, HttpResponse, Responder, web};
use api_core::error::ApiError;
use api_core::response::{Payload, respond};
use common::payout::PayoutFilter;
use db_core::payout_ledger as db_payout_ledger;
use sqlx::PgPool;
use uuid::Uuid;

#[tracing::instrument(skip(pool))]
pub(super) async fn get_host_ledger_entries(
    req: HttpRequest,
    claims: api_core::auth::Claims,
    pool: web::Data<PgPool>,
    filter: web::Query<PayoutFilter>,
) -> Result<impl Responder, ApiError> {
    let user = super::caller(pool.get_ref(), &claims).await?;
    let is_admin = user.roles.contains(&db_core::models::UserRole::Admin);
    let target_host_id = if is_admin {
        filter.host_id
    } else {
        Some(claims.sub)
    };

    let page = filter.page.unwrap_or(1);
    let per_page = filter
        .per_page
        .unwrap_or(db_payout_ledger::DEFAULT_LEDGER_PAGE_SIZE);
    let filter = PayoutFilter {
        host_id: target_host_id,
        page: Some(page),
        per_page: Some(per_page),
        ..filter.into_inner()
    };

    let (entries, total_count) =
        db_payout_ledger::get_payout_ledger_entries(pool.get_ref(), &filter)
            .await
            .map_err(ApiError::Database)?;

    let response = common::payout::PayoutLedgerResponse {
        entries: entries.into_iter().map(Into::into).collect(),
        total_count,
        page,
        per_page,
    };

    Ok(respond(
        &req,
        Payload::Item(response),
        |_| (),
        actix_web::http::StatusCode::OK,
    ))
}

#[tracing::instrument(skip(pool))]
pub(super) async fn get_host_ledger_summary(
    req: HttpRequest,
    claims: api_core::auth::Claims,
    pool: web::Data<PgPool>,
    filter: web::Query<PayoutFilter>,
) -> Result<impl Responder, ApiError> {
    let user = super::caller(pool.get_ref(), &claims).await?;
    let is_admin = user.roles.contains(&db_core::models::UserRole::Admin);
    let target_host_id = if is_admin {
        filter.host_id
    } else {
        Some(claims.sub)
    };

    let summary =
        db_payout_ledger::get_payout_summary(pool.get_ref(), target_host_id, filter.listing_id)
            .await
            .map_err(ApiError::Database)?;

    let common_summary: common::payout::PayoutSummary = summary.into();

    Ok(respond(
        &req,
        Payload::Item(common_summary),
        |_| (),
        actix_web::http::StatusCode::OK,
    ))
}

#[tracing::instrument(skip(pool))]
pub(super) async fn export_host_ledger_csv(
    claims: api_core::auth::Claims,
    pool: web::Data<PgPool>,
    filter: web::Query<PayoutFilter>,
) -> Result<HttpResponse, ApiError> {
    let user = super::caller(pool.get_ref(), &claims).await?;
    let is_admin = user.roles.contains(&db_core::models::UserRole::Admin);
    let target_host_id = if is_admin {
        filter.host_id
    } else {
        Some(claims.sub)
    };

    let filter = PayoutFilter {
        host_id: target_host_id,
        page: Some(1),
        per_page: Some(1000),
        ..filter.into_inner()
    };
    let (entries, _) = db_payout_ledger::get_payout_ledger_entries(pool.get_ref(), &filter)
        .await
        .map_err(ApiError::Database)?;

    let common_entries: Vec<common::payout::PayoutLedgerEntry> =
        entries.into_iter().map(Into::into).collect();
    let csv_content = common::csv::format_payout_ledger_csv(&common_entries);

    Ok(HttpResponse::Ok()
        .content_type("text/csv")
        .insert_header((
            "Content-Disposition",
            "attachment; filename=\"host_payout_ledger.csv\"",
        ))
        .body(csv_content))
}

#[tracing::instrument(skip(pool))]
pub(super) async fn update_admin_payout_status(
    req: HttpRequest,
    claims: api_core::auth::Claims,
    pool: web::Data<PgPool>,
    path: web::Path<Uuid>,
    body: web::Json<common::payout::UpdatePayoutStatusRequest>,
) -> Result<impl Responder, ApiError> {
    super::require_admin(pool.get_ref(), &claims, "change payout status").await?;

    let ledger_id = path.into_inner();

    let updated = db_payout_ledger::update_payout_status(
        pool.get_ref(),
        ledger_id,
        body.status,
        body.gateway_reference.clone(),
        body.failure_reason.clone(),
    )
    .await
    .map_err(ApiError::Database)?;

    let common_entry: common::payout::PayoutLedgerEntry = updated.into();

    Ok(respond(
        &req,
        Payload::Item(common_entry),
        |_| (),
        actix_web::http::StatusCode::OK,
    ))
}

#[cfg(test)]
mod addon_ledger_tests {
    use crate::apis::authz_tests::{listing, settings, tax_settings, user};
    use crate::apis::stay_pricing_pin_tests::test_db;
    use actix_web::{App, test, web};
    use common::addon::{
        AddonDateMode, AddonLineInput, AddonPricingUnit, CreateListingAddonRequest,
        calculate_addon_line,
    };
    use common::payout::PayoutLedgerResponse;
    use db_core::models::{BookingStatus, UpdatedBooking, UserRole};
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;
    use uuid::Uuid;

    fn bearer(id: Uuid) -> (&'static str, String) {
        (
            "Authorization",
            format!("Bearer {}", api_core::auth::generate_test_jwt(id)),
        )
    }

    #[tokio::test]
    async fn host_ledger_json_and_csv_include_addons_subtotal() {
        let test_db = test_db();
        let pool = test_db.get_pool().await;

        let host_id = user(&pool, UserRole::Host).await;
        let guest_id = user(&pool, UserRole::Booker).await;
        let villa_id = listing(&pool, host_id).await;

        sqlx::query(
            "INSERT INTO currency_exchange_rates (base_currency, target_currency, rate, effective_at)
             VALUES ('USD', 'JMD', 160.000000, NOW())
             ON CONFLICT (base_currency, target_currency, effective_at) DO NOTHING",
        )
        .execute(&pool)
        .await
        .expect("ensure JMD rate");

        let transfer = db_core::addon::create_listing_addon(
            &pool,
            villa_id,
            &CreateListingAddonRequest {
                catalogue_id: None,
                name: "Airport Transfer".to_string(),
                description: "Van".to_string(),
                pricing_unit: AddonPricingUnit::PerTrip,
                unit_price: Some(dec!(120.00)),
                is_taxable: false,
                min_quantity: 1,
                max_quantity: 5,
                date_mode: AddonDateMode::None,
                note_prompt: None,
                sort_order: 1,
            },
        )
        .await
        .expect("create addon");

        let booking_id = Uuid::now_v7();
        let code = format!("LG{}", &booking_id.simple().to_string()[26..32]).to_uppercase();
        sqlx::query(
            "INSERT INTO booking (
                id, confirmation_code, guest_id, listing_id, status,
                date_from, date_to, currency, daily_rate, number_of_persons, total_days,
                sub_total_price, discount_value, tax_value, fee_breakdown,
                total_price, cancellation_policy, metadata,
                cleaning_fee, damage_deposit, platform_fee, tax_rate, exchange_rate,
                addons_subtotal, taxable_addons_subtotal, expires_at
             ) VALUES (
                $1, $2, $3, $4, 'pending'::booking_status,
                CURRENT_DATE + 3, CURRENT_DATE + 5, 'USD', 200.00, 2, 2,
                400.00, 0.00, 60.00, '[]'::jsonb,
                600.00, 'moderate'::cancellation_policy, '{\"num_adults\": 2}'::jsonb,
                0.00, 0.00, 20.00, 0.1500, 1.000000,
                120.00, 0.00, NOW() + INTERVAL '1 hour'
             )",
        )
        .bind(booking_id)
        .bind(&code)
        .bind(guest_id)
        .bind(villa_id)
        .execute(&pool)
        .await
        .expect("insert booking");

        let line = calculate_addon_line(&AddonLineInput {
            listing_addon_id: transfer.id,
            catalogue_id: None,
            name: transfer.name,
            pricing_unit: transfer.pricing_unit,
            unit_price_listing: transfer.unit_price,
            quantity: 1,
            nights: 2,
            guests: 2,
            service_date: None,
            guest_note: None,
            is_taxable: false,
            exchange_rate: Decimal::ONE,
            tax_rate: dec!(0.15),
        })
        .expect("calc line");

        let mut tx = pool.begin().await.expect("tx");
        db_core::addon::insert_booking_addons(&mut tx, booking_id, &[line])
            .await
            .expect("insert booking_addon");
        tx.commit().await.expect("commit");

        let supplier = tax_settings().to_supplier_info();
        db_core::booking::update_booking(
            &pool,
            booking_id,
            &UpdatedBooking {
                status: Some(BookingStatus::Confirmed),
                ..Default::default()
            },
            &supplier,
        )
        .await
        .expect("confirm");

        let app = test::init_service(
            App::new()
                .app_data(web::Data::new(pool.clone()))
                .app_data(web::Data::new(settings()))
                .app_data(web::Data::new(tax_settings()))
                .configure(crate::apis::configure_routes),
        )
        .await;

        let json_resp = test::call_service(
            &app,
            test::TestRequest::get()
                .uri("/api/v1/hosts/ledger")
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(host_id))
                .to_request(),
        )
        .await;
        assert_eq!(json_resp.status(), 200);
        let ledger: PayoutLedgerResponse = test::read_body_json(json_resp).await;
        let entry = ledger
            .entries
            .iter()
            .find(|e| e.booking_id == booking_id)
            .expect("ledger entry");
        assert_eq!(entry.gross_amount, dec!(520.00));
        assert_eq!(entry.addons_subtotal, dec!(120.00));

        let csv_resp = test::call_service(
            &app,
            test::TestRequest::get()
                .uri("/api/v1/hosts/ledger/export")
                .insert_header(bearer(host_id))
                .to_request(),
        )
        .await;
        assert_eq!(csv_resp.status(), 200);
        let csv_body = String::from_utf8(test::read_body(csv_resp).await.to_vec()).expect("utf8");
        assert!(csv_body.contains("Add-ons Subtotal"));
        let row_line = csv_body
            .lines()
            .find(|l| l.contains(&code))
            .expect("csv row for booking");
        // Add-ons subtotal, then the early-bird discount (#146) appended after it.
        assert!(row_line.ends_with(",120.00,0"), "{row_line}");
    }
}
