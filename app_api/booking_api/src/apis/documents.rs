//! Cancellation quotes and statutory tax documents for a booking.

use super::{authorize_booking_party, check_booking_authorization, is_admin};
use actix_web::{HttpRequest, HttpResponse, Responder, web};
use api_core::error::ApiError;
use chrono::Utc;
use serde::Deserialize;
use sqlx::PgPool;
use uuid::Uuid;

/// Optional query parameters for `GET /api/v1/bookings/{id}/cancellation-quote`.
#[derive(Debug, Deserialize)]
pub(super) struct CancellationQuoteQuery {
    /// Optional initiator override (`"guest"` or `"host"`). Defaults to `"host"`
    /// when called by the listing's host, and `"guest"` otherwise.
    pub cancelled_by: Option<String>,
}

#[tracing::instrument(skip_all)]
#[utoipa::path(
    get,
    path = "/api/v1/bookings/{id}/cancellation-quote",
    tag = "bookings",
    params(
        ("id" = Uuid, Path, description = "Booking ID"),
        ("cancelled_by" = Option<String>, Query, description = "Optional cancellation initiator ('guest' or 'host')"),
    ),
    responses(
        (status = 200, description = "Cancellation refund quote calculated according to policy schedule", body = common::cancellation::RefundQuote),
        (status = 403, description = "Forbidden initiator override"),
        (status = 404, description = "Booking not found or caller unauthorized"),
        (status = 500, description = "Internal server error")
    )
)]
pub(super) async fn get_cancellation_quote(
    req: HttpRequest,
    pool: web::Data<PgPool>,
    id: web::Path<Uuid>,
    query: web::Query<CancellationQuoteQuery>,
) -> Result<impl Responder, ApiError> {
    let booking_id = *id;
    let (parties, user) = authorize_booking_party(&req, pool.get_ref(), booking_id).await?;
    let caller_is_admin = is_admin(&user);
    let caller_is_host = !caller_is_admin && user.id == parties.host_id;

    let host_cancellation = match query.cancelled_by.as_deref().map(str::trim) {
        None | Some("") => caller_is_host,
        Some(raw) if raw.eq_ignore_ascii_case("host") => {
            if caller_is_admin || user.id == parties.host_id {
                true
            } else {
                return Err(ApiError::Forbidden(
                    "Only the host or an administrator can preview a host cancellation quote"
                        .to_string(),
                ));
            }
        }
        Some(raw) if raw.eq_ignore_ascii_case("guest") => false,
        Some(other) => {
            return Err(ApiError::Database(
                db_core::error::DbError::ValidationError(format!(
                    "Invalid cancelled_by value '{other}'; expected 'guest' or 'host'"
                )),
            ));
        }
    };

    let booking = db_core::booking::get_booking_by_id(pool.get_ref(), booking_id)
        .await
        .map_err(ApiError::Database)?;
    let addons = db_core::addon::get_booking_addons(pool.get_ref(), booking_id)
        .await
        .map_err(ApiError::Database)?;
    let refundable_addons: Vec<common::cancellation::RefundableAddon> =
        addons.iter().map(Into::into).collect();

    let now = Utc::now();
    let accommodation_net = booking.accommodation_net();
    let amounts = common::cancellation::RefundableAmounts::new(
        accommodation_net,
        booking.cleaning_net(),
        booking.damage_deposit,
        booking.platform_fee,
        booking.tax_rate,
        booking.total_price,
    )
    .with_addons(refundable_addons);

    let quote = if host_cancellation {
        common::cancellation::quote_host_cancellation(amounts)
    } else {
        common::cancellation::quote_refund(
            booking.cancellation_policy,
            amounts,
            booking.created_at,
            booking.date_from,
            now,
        )
        .map_err(|e| ApiError::Database(db_core::error::DbError::ValidationError(e.to_string())))?
    };

    Ok(HttpResponse::Ok().json(quote))
}

#[tracing::instrument(skip_all)]
#[utoipa::path(
    get,
    path = "/api/v1/bookings/{id}/documents",
    tag = "bookings",
    responses(
        (status = 200, description = "List of statutory tax documents for booking", body = Vec<common::tax_document::TaxDocumentResponse>),
        (status = 404, description = "Booking not found or caller unauthorized"),
        (status = 500, description = "Internal server error")
    )
)]
pub(super) async fn get_booking_documents(
    req: HttpRequest,
    pool: web::Data<PgPool>,
    id: web::Path<Uuid>,
) -> Result<impl Responder, ApiError> {
    check_booking_authorization(&req, pool.get_ref(), *id).await?;

    let docs = db_core::tax_document::list_for_booking(pool.get_ref(), *id)
        .await
        .map_err(ApiError::Database)?;

    let response: Vec<common::tax_document::TaxDocumentResponse> =
        docs.into_iter().map(|d| d.into()).collect();

    Ok(HttpResponse::Ok().json(response))
}

#[tracing::instrument(skip_all)]
#[utoipa::path(
    get,
    path = "/api/v1/bookings/{id}/documents/{number}",
    tag = "bookings",
    responses(
        (status = 200, description = "Statutory tax document found", body = common::tax_document::TaxDocumentResponse),
        (status = 404, description = "Document not found or caller unauthorized"),
        (status = 500, description = "Internal server error")
    )
)]
pub(super) async fn get_booking_document_by_number(
    req: HttpRequest,
    pool: web::Data<PgPool>,
    path: web::Path<(Uuid, String)>,
) -> Result<impl Responder, ApiError> {
    let (booking_id, document_number) = path.into_inner();
    check_booking_authorization(&req, pool.get_ref(), booking_id).await?;

    let doc = db_core::tax_document::get_by_number(pool.get_ref(), booking_id, &document_number)
        .await
        .map_err(ApiError::Database)?
        .ok_or(ApiError::Database(db_core::error::DbError::Sqlx(
            sqlx::Error::RowNotFound,
        )))?;

    let response: common::tax_document::TaxDocumentResponse = doc.into();
    Ok(HttpResponse::Ok().json(response))
}

#[cfg(test)]
mod addon_cancellation_tests {
    use crate::apis::authz_tests::{listing, settings, tax_settings, user};
    use crate::apis::stay_pricing_pin_tests::test_db;
    use actix_web::{App, test, web};
    use chrono::Utc;
    use common::addon::{AddonDateMode, AddonPricingUnit, CreateListingAddonRequest};
    use common::cancellation::RefundQuote;
    use common::tax_document::{InvoiceLineKind, TaxDocumentResponse, TaxDocumentType};
    use db_core::addon::create_listing_addon;
    use db_core::models::UserRole;
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;
    use sqlx::Row;
    use uuid::Uuid;

    fn bearer(id: Uuid) -> (&'static str, String) {
        (
            "Authorization",
            format!("Bearer {}", api_core::auth::generate_test_jwt(id)),
        )
    }

    async fn seed_confirmed_booking_with_addons(
        pool: &sqlx::PgPool,
        policy: &str,
        days_ahead: i64,
    ) -> (Uuid, Uuid, Uuid, Uuid, Uuid, Uuid) {
        let host = user(pool, UserRole::Host).await;
        let guest = user(pool, UserRole::Booker).await;
        let admin = user(pool, UserRole::Admin).await;
        let villa = listing(pool, host).await;

        sqlx::query(
            "UPDATE listing SET price_per_night = 250.00, cleaning_fee = 100.00,
                 damage_deposit = 250.00, commission_pct = 0.1000
             WHERE id = $1",
        )
        .bind(villa)
        .execute(pool)
        .await
        .expect("update listing");

        sqlx::query(
            "INSERT INTO currency_exchange_rates (base_currency, target_currency, rate, effective_at)
             VALUES ('USD', 'JMD', 160.000000, NOW())
             ON CONFLICT (base_currency, target_currency, effective_at) DO NOTHING",
        )
        .execute(pool)
        .await
        .expect("ensure JMD rate");

        let chef = create_listing_addon(
            pool,
            villa,
            &CreateListingAddonRequest {
                catalogue_id: None,
                name: "Private Chef".to_string(),
                description: "Custom dinner".to_string(),
                pricing_unit: AddonPricingUnit::PerStay,
                unit_price: Some(dec!(200.00)),
                is_taxable: true,
                min_quantity: 1,
                max_quantity: 5,
                date_mode: AddonDateMode::None,
                note_prompt: None,
                sort_order: 1,
            },
        )
        .await
        .expect("create chef");

        let transfer = create_listing_addon(
            pool,
            villa,
            &CreateListingAddonRequest {
                catalogue_id: None,
                name: "Airport Transfer".to_string(),
                description: "Private SUV".to_string(),
                pricing_unit: AddonPricingUnit::PerTrip,
                unit_price: Some(dec!(80.00)),
                is_taxable: false,
                min_quantity: 1,
                max_quantity: 5,
                date_mode: AddonDateMode::None,
                note_prompt: None,
                sort_order: 2,
            },
        )
        .await
        .expect("create transfer");

        let check_in =
            common::availability::jamaica_today(Utc::now()) + chrono::Duration::days(days_ahead);
        let check_out = check_in + chrono::Duration::days(4);

        let app = test::init_service(
            App::new()
                .app_data(web::Data::new(pool.clone()))
                .app_data(web::Data::new(settings()))
                .app_data(web::Data::new(tax_settings()))
                .configure(crate::apis::configure_routes),
        )
        .await;

        let hold_resp = test::call_service(
            &app,
            test::TestRequest::post()
                .uri("/api/v1/bookings")
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(guest))
                .set_json(serde_json::json!({
                    "guest_id": guest,
                    "listing_id": villa,
                    "check_in": check_in.to_string(),
                    "check_out": check_out.to_string(),
                    "num_adults": 2,
                    "num_children": 0,
                    "num_infants": 0,
                    "num_pets": 0,
                    "is_business_trip": false,
                    "currency": "USD",
                    "agreed_cancellation_policy": policy,
                    "addons": [
                        {
                            "listing_addon_id": chef.id,
                            "quantity": 1,
                            "guest_note": "<script>alert('xss')</script> No nuts"
                        },
                        {
                            "listing_addon_id": transfer.id,
                            "quantity": 1
                        }
                    ]
                }))
                .to_request(),
        )
        .await;
        assert_eq!(hold_resp.status(), 201);
        let hold_body: serde_json::Value = test::read_body_json(hold_resp).await;
        let booking_id: Uuid = hold_body["id"]
            .as_str()
            .expect("booking id")
            .parse()
            .expect("uuid");

        let confirm_resp = test::call_service(
            &app,
            test::TestRequest::patch()
                .uri(&format!("/api/v1/bookings/{booking_id}"))
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(admin))
                .set_json(serde_json::json!({ "status": "confirmed" }))
                .to_request(),
        )
        .await;
        assert_eq!(confirm_resp.status(), 200);

        (booking_id, host, guest, admin, chef.id, transfer.id)
    }

    #[tokio::test]
    async fn cancellation_quote_and_guest_partial_cancellation_refund_addons_and_retain_payout() {
        let test_db = test_db();
        let pool = test_db.get_pool().await;
        // 4 nights * 250 = 1000 stay; 100 cleaning; 250 deposit; 200 chef (taxable) + 80 transfer (exempt)
        // Tax = 15% of (1000 + 100 + 200) = 195.00; platform fee = 50.00; total = 1875.00
        // Moderate policy 3 days ahead -> 50% refund on stay & add-ons, 100% cleaning & deposit.
        let (booking_id, host, guest, admin, chef_id, transfer_id) =
            seed_confirmed_booking_with_addons(&pool, "Moderate", 3).await;

        let app = test::init_service(
            App::new()
                .app_data(web::Data::new(pool.clone()))
                .app_data(web::Data::new(settings()))
                .app_data(web::Data::new(tax_settings()))
                .configure(crate::apis::configure_routes),
        )
        .await;

        // 1. Guest policy cancellation quote
        let resp = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(&format!("/api/v1/bookings/{booking_id}/cancellation-quote"))
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(guest))
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 200);
        let quote: RefundQuote = test::read_body_json(resp).await;
        assert_eq!(quote.policy_pct, dec!(0.50));
        assert_eq!(quote.accommodation_refund, dec!(500.00));
        assert_eq!(quote.cleaning_refund, dec!(100.00));
        assert_eq!(quote.deposit_refund, dec!(250.00));
        assert_eq!(quote.addons_refund, dec!(140.00));
        assert_eq!(quote.tax_refund, dec!(105.00)); // 15% of (500 + 100 + 100)
        assert_eq!(quote.refund_total, dec!(1095.00));
        assert_eq!(quote.retained_total, dec!(780.00));
        assert_eq!(quote.addon_refunds.len(), 2);
        assert_eq!(quote.addon_refunds[0].listing_addon_id, Some(chef_id));
        assert_eq!(quote.addon_refunds[0].refund_amount, dec!(100.00));
        assert_eq!(quote.addon_refunds[0].refund_tax, dec!(15.00));
        assert_eq!(quote.addon_refunds[1].listing_addon_id, Some(transfer_id));
        assert_eq!(quote.addon_refunds[1].refund_amount, dec!(40.00));
        assert_eq!(quote.addon_refunds[1].refund_tax, dec!(0));

        // 2. Guest cannot request host cancellation quote (403)
        let forbidden = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(&format!(
                    "/api/v1/bookings/{booking_id}/cancellation-quote?cancelled_by=host"
                ))
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(guest))
                .to_request(),
        )
        .await;
        assert_eq!(forbidden.status(), 403);

        // 3. Host cancellation quote returns 100% refund including all add-ons & taxes
        let host_resp = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(&format!("/api/v1/bookings/{booking_id}/cancellation-quote"))
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(host))
                .to_request(),
        )
        .await;
        assert_eq!(host_resp.status(), 200);
        let host_quote: RefundQuote = test::read_body_json(host_resp).await;
        assert_eq!(host_quote.policy_pct, Decimal::ONE);
        assert_eq!(host_quote.addons_refund, dec!(280.00));
        assert_eq!(host_quote.tax_refund, dec!(195.00));
        assert_eq!(host_quote.refund_total, dec!(1875.00));
        assert_eq!(host_quote.retained_total, Decimal::ZERO);

        // Admin can also preview host cancellation explicitly
        let admin_host_resp = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(&format!(
                    "/api/v1/bookings/{booking_id}/cancellation-quote?cancelled_by=host"
                ))
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(admin))
                .to_request(),
        )
        .await;
        assert_eq!(admin_host_resp.status(), 200);
        let admin_host_quote: RefundQuote = test::read_body_json(admin_host_resp).await;
        assert_eq!(admin_host_quote.refund_total, dec!(1875.00));

        // 4. Execute guest cancellation via PATCH /api/v1/bookings/{id}
        let cancel_resp = test::call_service(
            &app,
            test::TestRequest::patch()
                .uri(&format!("/api/v1/bookings/{booking_id}"))
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(guest))
                .set_json(serde_json::json!({ "status": "cancelled" }))
                .to_request(),
        )
        .await;
        assert_eq!(cancel_resp.status(), 200);

        // Verify statutory refund receipt via GET /documents
        let docs_resp = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(&format!("/api/v1/bookings/{booking_id}/documents"))
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(guest))
                .to_request(),
        )
        .await;
        assert_eq!(docs_resp.status(), 200);
        let docs: Vec<TaxDocumentResponse> = test::read_body_json(docs_resp).await;
        let refund_doc = docs
            .iter()
            .find(|d| d.document_type == TaxDocumentType::RefundReceipt)
            .expect("refund receipt");
        assert_eq!(refund_doc.addons_subtotal, dec!(140.00));
        assert_eq!(refund_doc.tax_amount, dec!(105.00));
        assert_eq!(refund_doc.total_amount, dec!(1095.00));
        let addon_doc_lines: Vec<_> = refund_doc
            .line_items
            .iter()
            .filter(|l| l.kind == InvoiceLineKind::Addon)
            .collect();
        assert_eq!(addon_doc_lines.len(), 2);

        // Verify retained payout includes retained stay (500) + retained add-ons (140) = 640 gross, 576 net
        let row = sqlx::query(
            "SELECT status::text AS status, gross_amount, platform_fee_amount, net_payout_amount
             FROM host_payout_ledger WHERE booking_id = $1",
        )
        .bind(booking_id)
        .fetch_one(&pool)
        .await
        .expect("payout row");
        assert_eq!(row.get::<String, _>("status"), "pending");
        assert_eq!(row.get::<Decimal, _>("gross_amount"), dec!(640.00));
        assert_eq!(row.get::<Decimal, _>("platform_fee_amount"), dec!(64.00));
        assert_eq!(row.get::<Decimal, _>("net_payout_amount"), dec!(576.00));
    }

    #[tokio::test]
    async fn host_cancellation_refunds_100_percent_including_addons_and_cancels_payout() {
        let test_db = test_db();
        let pool = test_db.get_pool().await;
        let (booking_id, host, guest, _, _, _) =
            seed_confirmed_booking_with_addons(&pool, "Strict", 3).await;

        let app = test::init_service(
            App::new()
                .app_data(web::Data::new(pool.clone()))
                .app_data(web::Data::new(settings()))
                .app_data(web::Data::new(tax_settings()))
                .configure(crate::apis::configure_routes),
        )
        .await;

        let cancel_resp = test::call_service(
            &app,
            test::TestRequest::patch()
                .uri(&format!("/api/v1/bookings/{booking_id}"))
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(host))
                .set_json(serde_json::json!({ "status": "cancelled" }))
                .to_request(),
        )
        .await;
        assert_eq!(cancel_resp.status(), 200);

        let docs_resp = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(&format!("/api/v1/bookings/{booking_id}/documents"))
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(guest))
                .to_request(),
        )
        .await;
        assert_eq!(docs_resp.status(), 200);
        let docs: Vec<TaxDocumentResponse> = test::read_body_json(docs_resp).await;
        let refund_doc = docs
            .iter()
            .find(|d| d.document_type == TaxDocumentType::RefundReceipt)
            .expect("refund receipt");
        assert_eq!(refund_doc.refund_pct, Some(dec!(1.00)));
        assert_eq!(refund_doc.addons_subtotal, dec!(280.00));
        assert_eq!(refund_doc.tax_amount, dec!(195.00));
        assert_eq!(refund_doc.total_amount, dec!(1875.00));
        assert_eq!(refund_doc.retained_amount, Some(dec!(0.00)));

        let row = sqlx::query(
            "SELECT status::text AS status FROM host_payout_ledger WHERE booking_id = $1",
        )
        .bind(booking_id)
        .fetch_one(&pool)
        .await
        .expect("payout row");
        assert_eq!(row.get::<String, _>("status"), "cancelled");
    }
}
