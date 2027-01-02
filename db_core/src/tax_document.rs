//! Statutory tax documents and compliance invoicing.

use chrono::{Datelike, Utc};
use rust_decimal::Decimal;
use sqlx::{PgConnection, PgExecutor};
use uuid::Uuid;

use crate::error::Result;
use crate::models::{
    Booking, NewTaxDocument, SupplierInfo, TaxDocumentRow, TaxDocumentStatus, TaxDocumentType,
};

/// Inserts a new statutory tax document into the database.
pub async fn insert_tax_document(
    conn: &mut PgConnection,
    doc: &NewTaxDocument,
) -> Result<TaxDocumentRow> {
    let row = sqlx::query_as!(
        TaxDocumentRow,
        r#"
        INSERT INTO tax_document (
            document_type,
            document_number,
            revision,
            status,
            supersedes_id,
            booking_id,
            booking_history_id,
            recipient_id,
            listing_id,
            issue_date,
            supplier_name,
            supplier_address,
            supplier_trn,
            recipient_name,
            recipient_email,
            recipient_company_name,
            recipient_trn,
            currency,
            exchange_rate,
            jmd_exchange_rate,
            accommodation_net,
            cleaning_fee,
            taxable_amount,
            tax_rate,
            tax_amount,
            platform_fee,
            damage_deposit,
            total_amount,
            amount_previously_paid,
            balance_due,
            refund_pct,
            retained_amount,
            jmd_tax_amount,
            jmd_total_amount,
            line_items,
            promo_code,
            promo_discount,
            early_bird_percent,
            early_bird_discount
        )
        VALUES (
            $1, $2, $3, $4, $5, $6, $7, $8, $9, $10,
            $11, $12, $13, $14, $15, $16, $17, $18, $19, $20,
            $21, $22, $23, $24, $25, $26, $27, $28, $29, $30,
            $31, $32, $33, $34, $35, $36, $37, $38, $39
        )
        RETURNING
            id,
            document_type as "document_type: TaxDocumentType",
            document_number,
            revision,
            status as "status: TaxDocumentStatus",
            supersedes_id,
            booking_id,
            booking_history_id,
            recipient_id,
            listing_id,
            issue_date,
            supplier_name,
            supplier_address,
            supplier_trn,
            recipient_name,
            recipient_email,
            recipient_company_name,
            recipient_trn,
            currency,
            exchange_rate,
            jmd_exchange_rate,
            accommodation_net,
            cleaning_fee,
            taxable_amount,
            tax_rate,
            tax_amount,
            platform_fee,
            damage_deposit,
            total_amount,
            amount_previously_paid,
            balance_due,
            refund_pct,
            retained_amount,
            jmd_tax_amount,
            jmd_total_amount,
            line_items,
            promo_code,
            promo_discount,
            early_bird_percent,
            early_bird_discount,
            created_at
        "#,
        doc.document_type as TaxDocumentType,
        doc.document_number,
        doc.revision,
        doc.status as TaxDocumentStatus,
        doc.supersedes_id,
        doc.booking_id,
        doc.booking_history_id,
        doc.recipient_id,
        doc.listing_id,
        doc.issue_date,
        doc.supplier_name,
        doc.supplier_address,
        doc.supplier_trn,
        doc.recipient_name,
        doc.recipient_email,
        doc.recipient_company_name,
        doc.recipient_trn,
        doc.currency,
        doc.exchange_rate,
        doc.jmd_exchange_rate,
        doc.accommodation_net,
        doc.cleaning_fee,
        doc.taxable_amount,
        doc.tax_rate,
        doc.tax_amount,
        doc.platform_fee,
        doc.damage_deposit,
        doc.total_amount,
        doc.amount_previously_paid,
        doc.balance_due,
        doc.refund_pct,
        doc.retained_amount,
        doc.jmd_tax_amount,
        doc.jmd_total_amount,
        doc.line_items,
        doc.promo_code,
        doc.promo_discount,
        doc.early_bird_percent,
        doc.early_bird_discount
    )
    .fetch_one(&mut *conn)
    .await?;

    Ok(row)
}

/// Supersedes any active (`status = 'issued'`) document of the specified type for a booking.
pub async fn supersede_active(
    conn: &mut PgConnection,
    booking_id: Uuid,
    doc_type: TaxDocumentType,
) -> Result<Option<TaxDocumentRow>> {
    let row = sqlx::query_as!(
        TaxDocumentRow,
        r#"
        UPDATE tax_document
        SET status = 'superseded'::tax_document_status
        WHERE booking_id = $1 AND document_type = $2 AND status = 'issued'::tax_document_status
        RETURNING
            id,
            document_type as "document_type: TaxDocumentType",
            document_number,
            revision,
            status as "status: TaxDocumentStatus",
            supersedes_id,
            booking_id,
            booking_history_id,
            recipient_id,
            listing_id,
            issue_date,
            supplier_name,
            supplier_address,
            supplier_trn,
            recipient_name,
            recipient_email,
            recipient_company_name,
            recipient_trn,
            currency,
            exchange_rate,
            jmd_exchange_rate,
            accommodation_net,
            cleaning_fee,
            taxable_amount,
            tax_rate,
            tax_amount,
            platform_fee,
            damage_deposit,
            total_amount,
            amount_previously_paid,
            balance_due,
            refund_pct,
            retained_amount,
            jmd_tax_amount,
            jmd_total_amount,
            line_items,
            promo_code,
            promo_discount,
            early_bird_percent,
            early_bird_discount,
            created_at
        "#,
        booking_id,
        doc_type as TaxDocumentType
    )
    .fetch_optional(&mut *conn)
    .await?;

    Ok(row)
}

/// Lists all statutory tax documents associated with a booking.
pub async fn list_for_booking<'e, E>(executor: E, booking_id: Uuid) -> Result<Vec<TaxDocumentRow>>
where
    E: PgExecutor<'e>,
{
    let rows = sqlx::query_as!(
        TaxDocumentRow,
        r#"
        SELECT
            id,
            document_type as "document_type: TaxDocumentType",
            document_number,
            revision,
            status as "status: TaxDocumentStatus",
            supersedes_id,
            booking_id,
            booking_history_id,
            recipient_id,
            listing_id,
            issue_date,
            supplier_name,
            supplier_address,
            supplier_trn,
            recipient_name,
            recipient_email,
            recipient_company_name,
            recipient_trn,
            currency,
            exchange_rate,
            jmd_exchange_rate,
            accommodation_net,
            cleaning_fee,
            taxable_amount,
            tax_rate,
            tax_amount,
            platform_fee,
            damage_deposit,
            total_amount,
            amount_previously_paid,
            balance_due,
            refund_pct,
            retained_amount,
            jmd_tax_amount,
            jmd_total_amount,
            line_items,
            promo_code,
            promo_discount,
            early_bird_percent,
            early_bird_discount,
            created_at
        FROM tax_document
        WHERE booking_id = $1
        ORDER BY created_at DESC, revision DESC
        "#,
        booking_id
    )
    .fetch_all(executor)
    .await?;

    Ok(rows)
}

/// Retrieves a specific tax document by booking identifier and document number.
pub async fn get_by_number<'e, E>(
    executor: E,
    booking_id: Uuid,
    document_number: &str,
) -> Result<Option<TaxDocumentRow>>
where
    E: PgExecutor<'e>,
{
    let row = sqlx::query_as!(
        TaxDocumentRow,
        r#"
        SELECT
            id,
            document_type as "document_type: TaxDocumentType",
            document_number,
            revision,
            status as "status: TaxDocumentStatus",
            supersedes_id,
            booking_id,
            booking_history_id,
            recipient_id,
            listing_id,
            issue_date,
            supplier_name,
            supplier_address,
            supplier_trn,
            recipient_name,
            recipient_email,
            recipient_company_name,
            recipient_trn,
            currency,
            exchange_rate,
            jmd_exchange_rate,
            accommodation_net,
            cleaning_fee,
            taxable_amount,
            tax_rate,
            tax_amount,
            platform_fee,
            damage_deposit,
            total_amount,
            amount_previously_paid,
            balance_due,
            refund_pct,
            retained_amount,
            jmd_tax_amount,
            jmd_total_amount,
            line_items,
            promo_code,
            promo_discount,
            early_bird_percent,
            early_bird_discount,
            created_at
        FROM tax_document
        WHERE booking_id = $1 AND document_number = $2
        "#,
        booking_id,
        document_number
    )
    .fetch_optional(executor)
    .await?;

    Ok(row)
}

/// Issues a payment receipt document upon booking confirmation.
pub async fn issue_payment_receipt(
    conn: &mut PgConnection,
    booking: &Booking,
    supplier: &SupplierInfo,
    booking_history_id: Option<Uuid>,
) -> Result<TaxDocumentRow> {
    let issue_date = Utc::now();

    // Look up JMD FX rate
    let jmd_exchange_rate = crate::exchange_rate::get_rate(
        &mut *conn,
        &booking.currency,
        "JMD",
        issue_date,
        crate::exchange_rate::RateUse::Settlement,
    )
    .await?;

    // Determine revision number and supersede active if necessary
    let prev_max_rev = sqlx::query_scalar!(
        r#"
        SELECT COALESCE(MAX(revision), 0)
        FROM tax_document
        WHERE booking_id = $1 AND document_type = 'payment_receipt'::tax_document_type
        "#,
        booking.id
    )
    .fetch_one(&mut *conn)
    .await?
    .unwrap_or(0);

    let revision = prev_max_rev + 1;

    let (supersedes_id, amount_previously_paid, balance_due) = if revision > 1 {
        let superseded =
            supersede_active(conn, booking.id, TaxDocumentType::PaymentReceipt).await?;
        let sid = superseded.as_ref().map(|d| d.id);
        let prev_paid = superseded.as_ref().map(|d| d.total_amount);
        let bdue = prev_paid.map(|p| booking.total_price - p);
        (sid, prev_paid, bdue)
    } else {
        (None, None, None)
    };

    let doc_num = common::tax_document::document_number(
        common::tax_document::TaxDocumentType::PaymentReceipt,
        issue_date.year(),
        &booking.confirmation_code,
        revision,
    );

    // Fetch recipient user details
    let user = sqlx::query!(
        r#"SELECT first_name, last_name, email FROM "user" WHERE id = $1"#,
        booking.guest_id
    )
    .fetch_one(&mut *conn)
    .await?;

    let full_name = format!("{} {}", user.first_name, user.last_name)
        .trim()
        .to_string();
    let recipient_name = if full_name.is_empty() {
        user.email.clone()
    } else {
        full_name
    };

    let addons = crate::addon::get_booking_addons(&mut *conn, booking.id).await?;
    let taxable_addons_subtotal = if addons.is_empty() {
        booking.taxable_addons_subtotal
    } else {
        addons
            .iter()
            .filter(|a| a.is_taxable)
            .fold(Decimal::ZERO, |acc, a| acc + a.line_subtotal)
    };

    let accommodation_net = booking.accommodation_net();
    let cleaning_fee = booking.cleaning_net();
    let taxable_amount = accommodation_net + cleaning_fee + taxable_addons_subtotal;
    let tax_rate = booking.tax_rate;
    let tax_amount = booking
        .tax_value
        .unwrap_or_else(|| (taxable_amount * tax_rate).round_dp(2));
    let platform_fee = booking.platform_fee;
    let damage_deposit = booking.damage_deposit;
    let total_amount = booking.total_price;

    let jmd_tax_amount = (tax_amount * jmd_exchange_rate).round_dp(2);
    let jmd_total_amount = (total_amount * jmd_exchange_rate).round_dp(2);

    let mut line_items = Vec::new();
    line_items.push(common::tax_document::InvoiceLineItem {
        description: format!("Accommodation ({} nights)", booking.total_days),
        quantity: booking.total_days.max(1) as u32,
        unit_price: if booking.total_days > 0 {
            (accommodation_net / Decimal::from(booking.total_days)).round_dp(2)
        } else {
            accommodation_net
        },
        tax_category: common::tax_document::InvoiceTaxCategory::Gct,
        tax_rate,
        tax_amount: (accommodation_net * tax_rate).round_dp(2),
        total_amount: accommodation_net + (accommodation_net * tax_rate).round_dp(2),
        kind: common::tax_document::InvoiceLineKind::Stay,
        listing_addon_id: None,
    });

    if cleaning_fee > Decimal::ZERO {
        line_items.push(common::tax_document::InvoiceLineItem {
            description: "Cleaning fee".to_string(),
            quantity: 1,
            unit_price: cleaning_fee,
            tax_category: common::tax_document::InvoiceTaxCategory::Gct,
            tax_rate,
            tax_amount: (cleaning_fee * tax_rate).round_dp(2),
            total_amount: cleaning_fee + (cleaning_fee * tax_rate).round_dp(2),
            kind: common::tax_document::InvoiceLineKind::Stay,
            listing_addon_id: None,
        });
    }

    for addon in &addons {
        line_items.push(common::tax_document::InvoiceLineItem::from_booking_addon(
            addon, tax_rate,
        ));
    }

    if platform_fee > Decimal::ZERO {
        line_items.push(common::tax_document::InvoiceLineItem {
            description: "Platform fee".to_string(),
            quantity: 1,
            unit_price: platform_fee,
            tax_category: common::tax_document::InvoiceTaxCategory::Exempt,
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            total_amount: platform_fee,
            kind: common::tax_document::InvoiceLineKind::Stay,
            listing_addon_id: None,
        });
    }

    if damage_deposit > Decimal::ZERO {
        line_items.push(common::tax_document::InvoiceLineItem {
            description: "Security deposit (held)".to_string(),
            quantity: 1,
            unit_price: damage_deposit,
            tax_category: common::tax_document::InvoiceTaxCategory::Exempt,
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            total_amount: damage_deposit,
            kind: common::tax_document::InvoiceLineKind::Stay,
            listing_addon_id: None,
        });
    }

    let line_items_val = serde_json::to_value(&line_items)
        .map_err(|e| crate::error::DbError::ValidationError(e.to_string()))?;

    let new_doc = NewTaxDocument {
        document_type: TaxDocumentType::PaymentReceipt,
        document_number: doc_num,
        revision,
        status: TaxDocumentStatus::Issued,
        supersedes_id,
        booking_id: booking.id,
        booking_history_id,
        recipient_id: booking.guest_id,
        listing_id: booking.listing_id,
        issue_date,
        supplier_name: supplier.supplier_name.clone(),
        supplier_address: supplier.supplier_address.clone(),
        supplier_trn: supplier.supplier_trn.clone(),
        recipient_name,
        recipient_email: user.email,
        recipient_company_name: booking.metadata.business_company_name.clone(),
        recipient_trn: booking.metadata.business_tax_id.clone(),
        currency: booking.currency.clone(),
        exchange_rate: booking.exchange_rate,
        jmd_exchange_rate,
        accommodation_net,
        cleaning_fee,
        taxable_amount,
        tax_rate,
        tax_amount,
        platform_fee,
        damage_deposit,
        total_amount,
        amount_previously_paid,
        balance_due,
        refund_pct: None,
        retained_amount: None,
        jmd_tax_amount,
        jmd_total_amount,
        line_items: line_items_val,
        promo_code: promo_code_of(booking),
        promo_discount: booking.promo_stay_discount + booking.promo_cleaning_discount,
        early_bird_percent: early_bird_percent_of(booking),
        early_bird_discount: booking.early_bird_discount,
    };

    insert_tax_document(conn, &new_doc).await
}

/// Issues a statutory tax invoice (`INV-YYYY-{code}`) upon stay completion.
/// Note: Damage deposits are strictly excluded from the final tax invoice total.
pub async fn issue_tax_invoice(
    conn: &mut PgConnection,
    booking: &Booking,
    supplier: &SupplierInfo,
    booking_history_id: Option<Uuid>,
) -> Result<TaxDocumentRow> {
    let issue_date = Utc::now();

    // Idempotency: return existing tax invoice if already issued
    if let Some(existing) =
        get_active_by_type(&mut *conn, booking.id, TaxDocumentType::TaxInvoice).await?
    {
        return Ok(existing);
    }

    // Look up JMD FX rate
    let jmd_exchange_rate = crate::exchange_rate::get_rate(
        &mut *conn,
        &booking.currency,
        "JMD",
        issue_date,
        crate::exchange_rate::RateUse::Settlement,
    )
    .await?;

    let doc_num = common::tax_document::document_number(
        common::tax_document::TaxDocumentType::TaxInvoice,
        issue_date.year(),
        &booking.confirmation_code,
        1,
    );

    // Fetch recipient user details
    let user = sqlx::query!(
        r#"SELECT first_name, last_name, email FROM "user" WHERE id = $1"#,
        booking.guest_id
    )
    .fetch_one(&mut *conn)
    .await?;

    let full_name = format!("{} {}", user.first_name, user.last_name)
        .trim()
        .to_string();
    let recipient_name = if full_name.is_empty() {
        user.email.clone()
    } else {
        full_name
    };

    let addons = crate::addon::get_booking_addons(&mut *conn, booking.id).await?;
    let (addons_subtotal, taxable_addons_subtotal) = if addons.is_empty() {
        (booking.addons_subtotal, booking.taxable_addons_subtotal)
    } else {
        addons
            .iter()
            .fold((Decimal::ZERO, Decimal::ZERO), |(sub, tax_sub), a| {
                (
                    sub + a.line_subtotal,
                    if a.is_taxable {
                        tax_sub + a.line_subtotal
                    } else {
                        tax_sub
                    },
                )
            })
    };

    let accommodation_net = booking.accommodation_net();
    let cleaning_fee = booking.cleaning_net();
    let taxable_amount = accommodation_net + cleaning_fee + taxable_addons_subtotal;
    let tax_rate = booking.tax_rate;
    let tax_amount = booking
        .tax_value
        .unwrap_or_else(|| (taxable_amount * tax_rate).round_dp(2));
    let platform_fee = booking.platform_fee;
    // Damage deposit is strictly excluded from tax invoice total
    let damage_deposit = Decimal::ZERO;
    let total_amount =
        accommodation_net + cleaning_fee + addons_subtotal + tax_amount + platform_fee;

    let jmd_tax_amount = (tax_amount * jmd_exchange_rate).round_dp(2);
    let jmd_total_amount = (total_amount * jmd_exchange_rate).round_dp(2);

    let mut line_items = Vec::new();
    line_items.push(common::tax_document::InvoiceLineItem {
        description: format!("Accommodation ({} nights)", booking.total_days),
        quantity: booking.total_days.max(1) as u32,
        unit_price: if booking.total_days > 0 {
            (accommodation_net / Decimal::from(booking.total_days)).round_dp(2)
        } else {
            accommodation_net
        },
        tax_category: common::tax_document::InvoiceTaxCategory::Gct,
        tax_rate,
        tax_amount: (accommodation_net * tax_rate).round_dp(2),
        total_amount: accommodation_net + (accommodation_net * tax_rate).round_dp(2),
        kind: common::tax_document::InvoiceLineKind::Stay,
        listing_addon_id: None,
    });

    if cleaning_fee > Decimal::ZERO {
        line_items.push(common::tax_document::InvoiceLineItem {
            description: "Cleaning fee".to_string(),
            quantity: 1,
            unit_price: cleaning_fee,
            tax_category: common::tax_document::InvoiceTaxCategory::Gct,
            tax_rate,
            tax_amount: (cleaning_fee * tax_rate).round_dp(2),
            total_amount: cleaning_fee + (cleaning_fee * tax_rate).round_dp(2),
            kind: common::tax_document::InvoiceLineKind::Stay,
            listing_addon_id: None,
        });
    }

    for addon in &addons {
        line_items.push(common::tax_document::InvoiceLineItem::from_booking_addon(
            addon, tax_rate,
        ));
    }

    if platform_fee > Decimal::ZERO {
        line_items.push(common::tax_document::InvoiceLineItem {
            description: "Platform fee".to_string(),
            quantity: 1,
            unit_price: platform_fee,
            tax_category: common::tax_document::InvoiceTaxCategory::Exempt,
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            total_amount: platform_fee,
            kind: common::tax_document::InvoiceLineKind::Stay,
            listing_addon_id: None,
        });
    }

    let line_items_val = serde_json::to_value(&line_items)
        .map_err(|e| crate::error::DbError::ValidationError(e.to_string()))?;

    let new_doc = NewTaxDocument {
        document_type: TaxDocumentType::TaxInvoice,
        document_number: doc_num,
        revision: 1,
        status: TaxDocumentStatus::Issued,
        supersedes_id: None,
        booking_id: booking.id,
        booking_history_id,
        recipient_id: booking.guest_id,
        listing_id: booking.listing_id,
        issue_date,
        supplier_name: supplier.supplier_name.clone(),
        supplier_address: supplier.supplier_address.clone(),
        supplier_trn: supplier.supplier_trn.clone(),
        recipient_name,
        recipient_email: user.email,
        recipient_company_name: booking.metadata.business_company_name.clone(),
        recipient_trn: booking.metadata.business_tax_id.clone(),
        currency: booking.currency.clone(),
        exchange_rate: booking.exchange_rate,
        jmd_exchange_rate,
        accommodation_net,
        cleaning_fee,
        taxable_amount,
        tax_rate,
        tax_amount,
        platform_fee,
        damage_deposit,
        total_amount,
        amount_previously_paid: None,
        balance_due: None,
        refund_pct: None,
        retained_amount: None,
        jmd_tax_amount,
        jmd_total_amount,
        line_items: line_items_val,
        promo_code: promo_code_of(booking),
        promo_discount: booking.promo_stay_discount + booking.promo_cleaning_discount,
        early_bird_percent: early_bird_percent_of(booking),
        early_bird_discount: booking.early_bird_discount,
    };

    insert_tax_document(conn, &new_doc).await
}

/// Retrieves the active (`status = 'issued'`) document of the specified type for a booking.
pub async fn get_active_by_type<'e, E>(
    executor: E,
    booking_id: Uuid,
    doc_type: TaxDocumentType,
) -> Result<Option<TaxDocumentRow>>
where
    E: PgExecutor<'e>,
{
    let row = sqlx::query_as!(
        TaxDocumentRow,
        r#"
        SELECT
            id,
            document_type as "document_type: TaxDocumentType",
            document_number,
            revision,
            status as "status: TaxDocumentStatus",
            supersedes_id,
            booking_id,
            booking_history_id,
            recipient_id,
            listing_id,
            issue_date,
            supplier_name,
            supplier_address,
            supplier_trn,
            recipient_name,
            recipient_email,
            recipient_company_name,
            recipient_trn,
            currency,
            exchange_rate,
            jmd_exchange_rate,
            accommodation_net,
            cleaning_fee,
            taxable_amount,
            tax_rate,
            tax_amount,
            platform_fee,
            damage_deposit,
            total_amount,
            amount_previously_paid,
            balance_due,
            refund_pct,
            retained_amount,
            jmd_tax_amount,
            jmd_total_amount,
            line_items,
            promo_code,
            promo_discount,
            early_bird_percent,
            early_bird_discount,
            created_at
        FROM tax_document
        WHERE booking_id = $1 AND document_type = $2 AND status = 'issued'::tax_document_status
        "#,
        booking_id,
        doc_type as TaxDocumentType
    )
    .fetch_optional(executor)
    .await?;

    Ok(row)
}

/// The early-bird percentage, when the booking has a non-zero early bird
/// to show on its documents (#146).
fn early_bird_percent_of(booking: &Booking) -> Option<Decimal> {
    booking
        .early_bird_terms
        .as_ref()
        .filter(|_| booking.early_bird_discount > Decimal::ZERO)
        .map(|terms| terms.0.percent)
}

/// The code a booking redeemed, for showing on its documents.
fn promo_code_of(booking: &Booking) -> Option<String> {
    booking
        .promo_terms
        .as_ref()
        .map(|terms| terms.0.code.clone())
}

/// Issues a statutory refund receipt (`REF-YYYY-{code}`) upon booking cancellation.
pub async fn issue_refund_receipt(
    conn: &mut PgConnection,
    booking: &Booking,
    supplier: &SupplierInfo,
    booking_history_id: Option<Uuid>,
) -> Result<TaxDocumentRow> {
    issue_refund_receipt_with_initiator(conn, booking, supplier, booking_history_id, false).await
}

/// Issues a statutory refund receipt (`REF-YYYY-{code}`) upon booking
/// cancellation, supporting both policy-based guest cancellation and 100%
/// host-initiated cancellation.
pub async fn issue_refund_receipt_with_initiator(
    conn: &mut PgConnection,
    booking: &Booking,
    supplier: &SupplierInfo,
    booking_history_id: Option<Uuid>,
    host_cancellation: bool,
) -> Result<TaxDocumentRow> {
    let issue_date = Utc::now();

    // Look up JMD FX rate
    let jmd_exchange_rate = crate::exchange_rate::get_rate(
        &mut *conn,
        &booking.currency,
        "JMD",
        issue_date,
        crate::exchange_rate::RateUse::Settlement,
    )
    .await?;

    let doc_num = common::tax_document::document_number(
        common::tax_document::TaxDocumentType::RefundReceipt,
        issue_date.year(),
        &booking.confirmation_code,
        1,
    );

    // Fetch recipient user details
    let user = sqlx::query!(
        r#"SELECT first_name, last_name, email FROM "user" WHERE id = $1"#,
        booking.guest_id
    )
    .fetch_one(&mut *conn)
    .await?;

    let full_name = format!("{} {}", user.first_name, user.last_name)
        .trim()
        .to_string();
    let recipient_name = if full_name.is_empty() {
        user.email.clone()
    } else {
        full_name
    };

    let recipient_company_name = booking.metadata.business_company_name.clone();
    let recipient_trn = booking.metadata.business_tax_id.clone();

    let addons = crate::addon::get_booking_addons(&mut *conn, booking.id).await?;
    let refundable_addons: Vec<common::cancellation::RefundableAddon> =
        addons.iter().map(Into::into).collect();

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
            issue_date,
        )
        .map_err(|e| crate::error::DbError::ValidationError(e.to_string()))?
    };

    let mut line_items = Vec::new();
    if quote.accommodation_refund > Decimal::ZERO {
        let acc_tax = (quote.accommodation_refund * booking.tax_rate).round_dp(2);
        line_items.push(common::tax_document::InvoiceLineItem {
            description: format!(
                "Accommodation refund ({:.0}% policy schedule)",
                quote.policy_pct * Decimal::from(100)
            ),
            quantity: 1,
            unit_price: quote.accommodation_refund,
            tax_category: common::tax_document::InvoiceTaxCategory::Gct,
            tax_rate: booking.tax_rate,
            tax_amount: acc_tax,
            total_amount: quote.accommodation_refund + acc_tax,
            kind: common::tax_document::InvoiceLineKind::Stay,
            listing_addon_id: None,
        });
    }

    if quote.cleaning_refund > Decimal::ZERO {
        let clean_tax = (quote.cleaning_refund * booking.tax_rate).round_dp(2);
        line_items.push(common::tax_document::InvoiceLineItem {
            description: "Cleaning fee refund".to_string(),
            quantity: 1,
            unit_price: quote.cleaning_refund,
            tax_category: common::tax_document::InvoiceTaxCategory::Gct,
            tax_rate: booking.tax_rate,
            tax_amount: clean_tax,
            total_amount: quote.cleaning_refund + clean_tax,
            kind: common::tax_document::InvoiceLineKind::Stay,
            listing_addon_id: None,
        });
    }

    let mut taxable_addons_refund = Decimal::ZERO;
    for (addon_refund, src) in quote.addon_refunds.iter().zip(addons.iter()) {
        if src.is_taxable {
            taxable_addons_refund += addon_refund.refund_amount;
        }
        if addon_refund.refund_amount > Decimal::ZERO || addon_refund.refund_tax > Decimal::ZERO {
            line_items.push(common::tax_document::InvoiceLineItem::from_addon_refund(
                addon_refund,
                booking.tax_rate,
            ));
        }
    }

    if quote.deposit_refund > Decimal::ZERO {
        line_items.push(common::tax_document::InvoiceLineItem {
            description: "Security deposit refund (released)".to_string(),
            quantity: 1,
            unit_price: quote.deposit_refund,
            tax_category: common::tax_document::InvoiceTaxCategory::Exempt,
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            total_amount: quote.deposit_refund,
            kind: common::tax_document::InvoiceLineKind::Stay,
            listing_addon_id: None,
        });
    }

    if quote.platform_fee_refund > Decimal::ZERO {
        line_items.push(common::tax_document::InvoiceLineItem {
            description: "Platform fee refund".to_string(),
            quantity: 1,
            unit_price: quote.platform_fee_refund,
            tax_category: common::tax_document::InvoiceTaxCategory::Exempt,
            tax_rate: Decimal::ZERO,
            tax_amount: Decimal::ZERO,
            total_amount: quote.platform_fee_refund,
            kind: common::tax_document::InvoiceLineKind::Stay,
            listing_addon_id: None,
        });
    }

    let line_items_val = serde_json::to_value(&line_items)
        .map_err(|e| crate::error::DbError::ValidationError(e.to_string()))?;

    let jmd_tax_amount = (quote.tax_refund * jmd_exchange_rate).round_dp(2);
    let jmd_total_amount = (quote.refund_total * jmd_exchange_rate).round_dp(2);

    let new_doc = NewTaxDocument {
        document_type: TaxDocumentType::RefundReceipt,
        document_number: doc_num,
        revision: 1,
        status: TaxDocumentStatus::Issued,
        supersedes_id: None,
        booking_id: booking.id,
        booking_history_id,
        recipient_id: booking.guest_id,
        listing_id: booking.listing_id,
        issue_date,
        supplier_name: supplier.supplier_name.clone(),
        supplier_address: supplier.supplier_address.clone(),
        supplier_trn: supplier.supplier_trn.clone(),
        recipient_name,
        recipient_email: user.email,
        recipient_company_name,
        recipient_trn,
        currency: booking.currency.clone(),
        exchange_rate: booking.exchange_rate,
        jmd_exchange_rate,
        accommodation_net: quote.accommodation_refund,
        cleaning_fee: quote.cleaning_refund,
        taxable_amount: quote.accommodation_refund + quote.cleaning_refund + taxable_addons_refund,
        tax_rate: booking.tax_rate,
        tax_amount: quote.tax_refund,
        platform_fee: quote.platform_fee_refund,
        damage_deposit: quote.deposit_refund,
        total_amount: quote.refund_total,
        amount_previously_paid: None,
        balance_due: None,
        refund_pct: Some(quote.policy_pct),
        retained_amount: Some(quote.retained_total),
        jmd_tax_amount,
        jmd_total_amount,
        line_items: line_items_val,
        promo_code: promo_code_of(booking),
        promo_discount: booking.promo_stay_discount + booking.promo_cleaning_discount,
        early_bird_percent: early_bird_percent_of(booking),
        early_bird_discount: booking.early_bird_discount,
    };

    insert_tax_document(conn, &new_doc).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::BookingStatus;
    use chrono::{Datelike, NaiveDate, Utc};
    use rust_decimal_macros::dec;
    use sqlx::types::Json;
    use sqlx_db_tester::TestPg;
    use std::env;
    use std::path::Path;

    async fn setup_test_db() -> TestPg {
        dotenvy::dotenv().ok();
        let db_url = env::var("DATABASE_URL").unwrap_or_else(|_| {
            "postgres://postgres:password@localhost:5432/our_places".to_string()
        });
        TestPg::new(db_url, Path::new("migrations"))
    }

    #[tokio::test]
    async fn test_issue_payment_receipt_and_supersede() {
        // Dates relative to today in Jamaica (UTC-5, no DST): the stay must
        // still be in the future when the refund (cancellation) is issued.
        let today_jm = (Utc::now() - chrono::Duration::hours(5)).date_naive();
        let check_in: NaiveDate = today_jm + chrono::Duration::days(30);
        let check_out: NaiveDate = check_in + chrono::Duration::days(3);
        let test_db = setup_test_db().await;
        let pool = test_db.get_pool().await;
        let mut tx = pool.begin().await.expect("Failed to begin transaction");

        // 1. Setup host user
        let host_id = Uuid::now_v7();
        let host_user = crate::models::NewUser {
            id: host_id,
            email: format!("host_{}@example.com", host_id),
            password_hash: "hash".to_string(),
            first_name: "Host".to_string(),
            last_name: "Hostson".to_string(),
            phone_number: None,
            is_active: true,
            is_verified: true,
            verification_code: None,
            verification_code_expires_at: None,
            attributes: serde_json::json!({}),
            roles: Some(vec![crate::models::UserRole::Host]),
            default_currency: "USD".to_string(),
            preferred_locale: None,
        };
        crate::user::create_user(&mut *tx, &host_user)
            .await
            .expect("Failed to create host user");

        let profile = crate::models::NewHostProfile {
            description: Some("Host".to_string()),
            verified_status: Some("pending".to_string()),
            payout_details: None,
        };
        crate::user::create_host_profile(&mut *tx, host_id, &profile)
            .await
            .expect("Failed to create host profile");

        // 2. Setup listing
        let listing = crate::listing::create_listing(
            &mut *tx,
            &crate::models::NewListing {
                name: format!("Tax Test Villa {}", Uuid::now_v7()),
                user_id: host_id,
                description: None,
                listing_structure_id: 1,
                country: "JM".to_string(),
                price_per_night: Some(dec!(200.00)),
                weekly_discount_percentage: None,
                monthly_discount_percentage: None,
                max_guests: 4,
                bedrooms: 2,
                beds: 2,
                full_bathrooms: 1,
                half_bathrooms: 0,
                square_meters: None,
                latitude: None,
                longitude: None,
                listing_details: None,
                city: None,
                base_currency: "USD".to_string(),
                minimum_stay: 1,
                days_between_bookings: 0,
                commission_pct: Some(dec!(0.1000)),
                cleaning_fee: Some(dec!(50.00)),
                damage_deposit: Some(dec!(100.00)),
                guests_included: None,
                extra_guest_fee: None,
                is_active: true,
                location_privacy: None,
            },
        )
        .await
        .expect("Failed to create listing");

        // 3. Setup guest user
        let guest_id = Uuid::now_v7();
        let guest_user = crate::models::NewUser {
            id: guest_id,
            email: format!("guest_{}@example.com", guest_id),
            password_hash: "hash".to_string(),
            first_name: "Jane".to_string(),
            last_name: "Doe".to_string(),
            phone_number: None,
            is_active: true,
            is_verified: true,
            verification_code: None,
            verification_code_expires_at: None,
            attributes: serde_json::json!({}),
            roles: Some(vec![crate::models::UserRole::Booker]),
            default_currency: "USD".to_string(),
            preferred_locale: None,
        };
        crate::user::create_user(&mut *tx, &guest_user)
            .await
            .expect("Failed to create guest user");

        // 4. Ensure USD -> JMD exchange rate exists
        sqlx::query!(
            r#"
            INSERT INTO currency_exchange_rates (base_currency, target_currency, rate, effective_at)
            VALUES ('USD', 'JMD', 160.000000, NOW())
            ON CONFLICT (base_currency, target_currency, effective_at) DO NOTHING
            "#
        )
        .execute(&mut *tx)
        .await
        .expect("Failed to ensure exchange rate");

        // 5. Insert test booking
        let booking_id = Uuid::now_v7();
        let code = "TEST01";
        let booking = sqlx::query_as!(
            Booking,
            r#"
            INSERT INTO booking (
                id, confirmation_code, guest_id, listing_id, status,
                date_from, date_to, currency, daily_rate, number_of_persons, total_days,
                sub_total_price, discount_value, tax_value, fee_breakdown,
                total_price, cancellation_policy, metadata, door_access_code,
                cleaning_fee, damage_deposit, platform_fee, tax_rate, exchange_rate,
                created_at, updated_at
            )
            VALUES (
                $1, $2, $3, $4, 'confirmed'::booking_status,
                $5, $6, 'USD', 200.00, 2, 3,
                600.00, 0.00, 97.50, '[]'::jsonb,
                827.50, 'flexible'::cancellation_policy, $7, NULL,
                50.00, 100.00, 30.00, 0.1500, 1.000000,
                NOW(), NOW()
            )
            RETURNING
                id, confirmation_code, guest_id, listing_id, status as "status: BookingStatus",
                date_from, date_to, currency, daily_rate, number_of_persons, total_days,
                sub_total_price, discount_value, tax_value, fee_breakdown as "fee_breakdown: Json<Vec<crate::models::FeeItem>>",
                total_price, cancellation_policy as "cancellation_policy: crate::models::CancellationPolicy",
                metadata as "metadata: Json<crate::models::BookingMetadata>",
                door_access_code,
                cleaning_fee, damage_deposit, platform_fee, tax_rate, exchange_rate,
                promo_code_id, promo_terms as "promo_terms: Json<common::promo::PromoTerms>",
                promo_stay_discount, promo_cleaning_discount, early_bird_rule_id, early_bird_terms as "early_bird_terms: Json<common::early_bird::EarlyBirdTerms>", early_bird_discount,
                addons_subtotal, taxable_addons_subtotal,
                created_at, updated_at
            "#,
            booking_id,
            code,
            guest_id,
            listing.id,
            check_in,
            check_out,
            Json(crate::models::BookingMetadata {
                num_adults: 2,
                num_children: 0,
                num_infants: 0,
                num_pets: 0,
                message_to_host: None,
                estimated_arrival_time: None,
                is_business_trip: true,
                business_company_name: Some("Acme Corp".to_string()),
                business_tax_id: Some("123-456-789".to_string()),
            }) as _
        )
        .fetch_one(&mut *tx)
        .await
        .expect("Failed to insert test booking");

        let supplier = SupplierInfo {
            supplier_name: "Our Places Jamaica Limited".to_string(),
            supplier_address: "Main Street, Ocho Rios, Jamaica".to_string(),
            supplier_trn: "000-111-222".to_string(),
        };

        // 6. Issue first payment receipt (Revision 1)
        let doc1 = issue_payment_receipt(&mut tx, &booking, &supplier, None)
            .await
            .expect("Failed to issue payment receipt rev 1");

        assert_eq!(doc1.document_type, TaxDocumentType::PaymentReceipt);
        assert_eq!(doc1.revision, 1);
        assert_eq!(doc1.status, TaxDocumentStatus::Issued);
        assert_eq!(doc1.supersedes_id, None);
        assert_eq!(doc1.total_amount, dec!(827.50));
        assert_eq!(doc1.jmd_exchange_rate, dec!(160.000000));
        assert_eq!(doc1.jmd_total_amount, dec!(132400.00)); // 827.50 * 160
        assert_eq!(doc1.recipient_company_name.as_deref(), Some("Acme Corp"));
        assert_eq!(doc1.recipient_trn.as_deref(), Some("123-456-789"));
        assert_eq!(
            doc1.document_number,
            format!("REC-{}-{}", Utc::now().year(), code)
        );

        // 7. Verify list_for_booking
        let docs = list_for_booking(&mut *tx, booking.id)
            .await
            .expect("Failed to list docs");
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].id, doc1.id);

        // 8. Verify get_by_number
        let by_num = get_by_number(&mut *tx, booking.id, &doc1.document_number)
            .await
            .expect("Failed to query doc by number")
            .expect("Doc not found by number");
        assert_eq!(by_num.id, doc1.id);

        // 9. Issue second payment receipt (Revision 2 - e.g. after modification)
        let doc2 = issue_payment_receipt(&mut tx, &booking, &supplier, None)
            .await
            .expect("Failed to issue payment receipt rev 2");

        assert_eq!(doc2.revision, 2);
        assert_eq!(doc2.status, TaxDocumentStatus::Issued);
        assert_eq!(doc2.supersedes_id, Some(doc1.id));
        assert_eq!(doc2.amount_previously_paid, Some(dec!(827.50)));
        assert_eq!(doc2.balance_due, Some(dec!(0.00)));
        assert_eq!(
            doc2.document_number,
            format!("REC-{}-{}-R2", Utc::now().year(), code)
        );

        // 10. Verify previous document status is now Superseded
        let old_doc = get_by_number(&mut *tx, booking.id, &doc1.document_number)
            .await
            .expect("Failed to query old doc")
            .expect("Old doc not found");
        assert_eq!(old_doc.status, TaxDocumentStatus::Superseded);

        // 11. Issue refund receipt on cancellation (REF-{year}-{code})
        let ref_doc = issue_refund_receipt(&mut tx, &booking, &supplier, None)
            .await
            .expect("Failed to issue refund receipt");

        assert_eq!(ref_doc.document_type, TaxDocumentType::RefundReceipt);
        assert_eq!(
            ref_doc.document_number,
            format!("REF-{}-{}", Utc::now().year(), code)
        );
        assert_eq!(ref_doc.revision, 1);
        assert_eq!(ref_doc.status, TaxDocumentStatus::Issued);
        assert!(ref_doc.refund_pct.is_some());
        assert!(ref_doc.retained_amount.is_some());
        assert_eq!(
            ref_doc.total_amount + ref_doc.retained_amount.unwrap(),
            booking.total_price
        );
    }
}

#[cfg(test)]
mod promo_tests {
    //! Promo discounts on tax documents.

    use crate::models::{BookingStatus, SupplierInfo, TaxDocumentType, UpdatedBooking};
    use crate::promo_tests::{insert_code, migrated_db, raw_booking, raw_listing, raw_user};
    use common::tax_document::InvoiceLineItem;
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;
    use sqlx::PgPool;
    use uuid::Uuid;

    fn supplier() -> SupplierInfo {
        SupplierInfo {
            supplier_name: "Our Places Jamaica Limited".to_string(),
            supplier_address: "Main Street, Ocho Rios, Jamaica".to_string(),
            supplier_trn: "000-111-222".to_string(),
        }
    }

    /// The worked example, held with 10% off the stay and the cleaning fee.
    async fn promo_hold(pool: &PgPool, with_promo: bool) -> Uuid {
        let host = raw_user(pool).await;
        let guest = raw_user(pool).await;
        let villa = raw_listing(pool, host).await;
        let booking = raw_booking(pool, guest, villa, "pending").await;
        sqlx::query(
            "UPDATE booking SET expires_at = NOW() + INTERVAL '1 hour', sub_total_price = 1000,
                 discount_value = 100, cleaning_fee = 100, damage_deposit = 200, platform_fee = 40.50,
                 tax_rate = 0.15, tax_value = 135, total_price = 1275.50, date_from = '2030-06-01',
                 date_to = '2030-06-08', total_days = 7 WHERE id = $1",
        )
        .bind(booking)
        .execute(pool)
        .await
        .unwrap();
        if with_promo {
            let code = insert_code(pool, host, "DOCUMENTS").await;
            sqlx::query(
                r#"UPDATE booking SET promo_code_id = $2, promo_stay_discount = 90, promo_cleaning_discount = 10,
                       promo_terms = '{"code":"DOCUMENTS","discount_type":"percentage","discount_value":"10","scope":"stay_and_cleaning","currency":null,"exchange_rate":"1","min_nights":null,"min_booking_value":null,"stay_from":null,"stay_to":null}'
                   WHERE id = $1"#,
            )
            .bind(booking)
            .bind(code)
            .execute(pool)
            .await
            .unwrap();
        }
        booking
    }

    async fn set_status(pool: &PgPool, id: Uuid, status: BookingStatus) {
        crate::booking::update_booking(
            pool,
            id,
            &UpdatedBooking {
                status: Some(status),
                ..Default::default()
            },
            &supplier(),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn the_receipt_taxes_the_discounted_amounts_and_its_lines_add_up() {
        let test_db = migrated_db();
        let pool = test_db.get_pool().await;
        let booking = promo_hold(&pool, true).await;

        set_status(&pool, booking, BookingStatus::Confirmed).await;

        let docs = crate::tax_document::list_for_booking(&pool, booking)
            .await
            .unwrap();
        let receipt = docs
            .iter()
            .find(|d| d.document_type == TaxDocumentType::PaymentReceipt)
            .expect("a receipt");
        assert_eq!(receipt.accommodation_net, dec!(810.00));
        assert_eq!(receipt.cleaning_fee, dec!(90.00));
        assert_eq!(receipt.taxable_amount, dec!(900.00));
        assert_eq!(receipt.tax_amount, dec!(135.00));
        assert_eq!(receipt.total_amount, dec!(1275.50));
        assert_eq!(receipt.promo_code.as_deref(), Some("DOCUMENTS"));
        assert_eq!(receipt.promo_discount, dec!(100.00));

        let lines: Vec<InvoiceLineItem> =
            serde_json::from_value(receipt.line_items.clone()).unwrap();
        let sum: Decimal = lines.iter().map(|l| l.total_amount).sum();
        assert_eq!(sum, receipt.total_amount);
    }

    #[tokio::test]
    async fn a_refund_returns_what_a_promo_guest_paid() {
        let test_db = migrated_db();
        let pool = test_db.get_pool().await;
        let booking = promo_hold(&pool, true).await;
        set_status(&pool, booking, BookingStatus::Confirmed).await;

        set_status(&pool, booking, BookingStatus::Cancelled).await;

        let docs = crate::tax_document::list_for_booking(&pool, booking)
            .await
            .unwrap();
        let refund = docs
            .iter()
            .find(|d| d.document_type == TaxDocumentType::RefundReceipt)
            .expect("a refund receipt");
        assert_eq!(refund.total_amount, dec!(1275.50));
        assert_eq!(refund.cleaning_fee, dec!(90.00));
        assert_eq!(refund.promo_code.as_deref(), Some("DOCUMENTS"));
    }

    #[tokio::test]
    async fn a_document_without_a_promo_is_unchanged() {
        let test_db = migrated_db();
        let pool = test_db.get_pool().await;
        let booking = promo_hold(&pool, false).await;
        set_status(&pool, booking, BookingStatus::Confirmed).await;

        let docs = crate::tax_document::list_for_booking(&pool, booking)
            .await
            .unwrap();
        assert_eq!(docs[0].promo_code, None);
        assert_eq!(docs[0].promo_discount, Decimal::ZERO);
        assert_eq!(docs[0].cleaning_fee, dec!(100.00));
    }
}

#[cfg(test)]
mod early_bird_tests {
    //! The early-bird discount on tax documents and refund receipts (#146).

    use crate::models::{
        BookingStatus, SupplierInfo, TaxDocumentRow, TaxDocumentType, UpdatedBooking,
    };
    use crate::promo_tests::{migrated_db, raw_booking, raw_listing, raw_user};
    use common::tax_document::InvoiceLineItem;
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;
    use sqlx::PgPool;
    use uuid::Uuid;

    fn supplier() -> SupplierInfo {
        SupplierInfo {
            supplier_name: "Our Places Jamaica Limited".to_string(),
            supplier_address: "Main Street, Ocho Rios, Jamaica".to_string(),
            supplier_trn: "000-111-222".to_string(),
        }
    }

    /// 7 nights: 1000 less 100 weekly, less a 10% early bird of 90 when
    /// `with_early_bird`; cleaning 100, deposit 200.
    async fn hold(pool: &PgPool, with_early_bird: bool) -> Uuid {
        let host = raw_user(pool).await;
        let guest = raw_user(pool).await;
        let villa = raw_listing(pool, host).await;
        let booking = raw_booking(pool, guest, villa, "pending").await;
        let (tax, platform, total) = if with_early_bird {
            (dec!(136.50), dec!(40.50), dec!(1287.00))
        } else {
            (dec!(150.00), dec!(45.00), dec!(1395.00))
        };
        sqlx::query(
            "UPDATE booking SET expires_at = NOW() + INTERVAL '1 hour', sub_total_price = 1000,
                 discount_value = 100, cleaning_fee = 100, damage_deposit = 200, platform_fee = $2,
                 tax_rate = 0.15, tax_value = $3, total_price = $4, date_from = '2030-06-01',
                 date_to = '2030-06-08', total_days = 7 WHERE id = $1",
        )
        .bind(booking)
        .bind(platform)
        .bind(tax)
        .bind(total)
        .execute(pool)
        .await
        .unwrap();
        if with_early_bird {
            let rule: Uuid = sqlx::query_scalar(
                "INSERT INTO listing_early_bird_rule (listing_id, kind, percent, lead_days)
                 VALUES ($1, 'lead_time', 10, 30) RETURNING id",
            )
            .bind(villa)
            .fetch_one(pool)
            .await
            .unwrap();
            sqlx::query(
                "UPDATE booking SET early_bird_rule_id = $2, early_bird_discount = 90,
                     early_bird_terms = jsonb_build_object('rule_id', $2::text, 'kind', 'lead_time',
                         'lead_days', 30, 'percent', '10')
                 WHERE id = $1",
            )
            .bind(booking)
            .bind(rule)
            .execute(pool)
            .await
            .unwrap();
        }
        booking
    }

    async fn set_status(pool: &PgPool, id: Uuid, status: BookingStatus) {
        crate::booking::update_booking(
            pool,
            id,
            &UpdatedBooking {
                status: Some(status),
                ..Default::default()
            },
            &supplier(),
        )
        .await
        .unwrap();
    }

    async fn document(pool: &PgPool, id: Uuid, kind: TaxDocumentType) -> TaxDocumentRow {
        crate::tax_document::list_for_booking(pool, id)
            .await
            .unwrap()
            .into_iter()
            .find(|d| d.document_type == kind)
            .expect("the document")
    }

    fn lines_add_up(doc: &TaxDocumentRow) {
        let lines: Vec<InvoiceLineItem> = serde_json::from_value(doc.line_items.clone()).unwrap();
        let sum: Decimal = lines.iter().map(|l| l.total_amount).sum();
        assert_eq!(sum, doc.total_amount, "{lines:?}");
    }

    #[tokio::test]
    async fn the_receipt_and_refund_carry_the_early_bird_and_add_up() {
        let test_db = migrated_db();
        let pool = test_db.get_pool().await;
        let booking = hold(&pool, true).await;
        set_status(&pool, booking, BookingStatus::Confirmed).await;

        let receipt = document(&pool, booking, TaxDocumentType::PaymentReceipt).await;
        assert_eq!(receipt.early_bird_percent, Some(dec!(10)));
        assert_eq!(receipt.early_bird_discount, dec!(90.00));
        assert_eq!(receipt.accommodation_net, dec!(810.00));
        assert_eq!(receipt.taxable_amount, dec!(910.00));
        assert_eq!(receipt.tax_amount, dec!(136.50));
        lines_add_up(&receipt);

        set_status(&pool, booking, BookingStatus::Cancelled).await;
        let refund = document(&pool, booking, TaxDocumentType::RefundReceipt).await;
        assert_eq!(refund.early_bird_percent, Some(dec!(10)));
        assert_eq!(refund.early_bird_discount, dec!(90.00));
        assert_eq!(
            refund.total_amount + refund.retained_amount.unwrap_or_default(),
            dec!(1287.00)
        );
    }

    #[tokio::test]
    async fn no_early_bird_means_no_line() {
        let test_db = migrated_db();
        let pool = test_db.get_pool().await;
        let booking = hold(&pool, false).await;
        set_status(&pool, booking, BookingStatus::Confirmed).await;

        let receipt = document(&pool, booking, TaxDocumentType::PaymentReceipt).await;
        assert_eq!(receipt.early_bird_percent, None);
        assert_eq!(receipt.early_bird_discount, Decimal::ZERO);
        lines_add_up(&receipt);
    }
}

#[cfg(test)]
mod addon_tests {
    use super::*;
    use crate::addon::{create_listing_addon, insert_booking_addons};
    use crate::models::{BookingStatus, SupplierInfo, TaxDocumentType, UpdatedBooking};
    use crate::promo_tests::{migrated_db, raw_booking, raw_listing, raw_user};
    use common::addon::{
        AddonDateMode, AddonLineInput, AddonPricingUnit, CreateListingAddonRequest,
        calculate_addon_line,
    };
    use common::tax_document::{
        InvoiceLineItem, InvoiceLineKind, InvoiceTaxCategory, TaxDocumentResponse,
    };
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;
    use sqlx::PgPool;
    use uuid::Uuid;

    fn supplier() -> SupplierInfo {
        SupplierInfo {
            supplier_name: "Our Places Jamaica Limited".to_string(),
            supplier_address: "Main Street, Ocho Rios, Jamaica".to_string(),
            supplier_trn: "000-111-222".to_string(),
        }
    }

    async fn setup_addon_booking(pool: &PgPool, policy: &str, days_out: i64) -> (Uuid, Uuid, Uuid) {
        let host = raw_user(pool).await;
        let guest = raw_user(pool).await;
        let villa = raw_listing(pool, host).await;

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
        .expect("create chef addon");

        let transfer = create_listing_addon(
            pool,
            villa,
            &CreateListingAddonRequest {
                catalogue_id: None,
                name: "Airport Transfer".to_string(),
                description: "Private van".to_string(),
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
        .expect("create transfer addon");

        // Stay: 1000.00, Cleaning: 100.00, Deposit: 250.00
        // Add-ons: 200.00 (taxable) + 80.00 (exempt) = 280.00
        // Taxable base = 1000 + 100 + 200 = 1300 -> tax = 195.00
        // Platform fee = 5% of 1000 = 50.00
        // Total = 1000 + 100 + 280 + 195 + 50 + 250 = 1875.00
        let booking = raw_booking(pool, guest, villa, "pending").await;
        sqlx::query(
            "UPDATE booking SET expires_at = NOW() + INTERVAL '1 hour',
                 date_from = CURRENT_DATE + $2, date_to = CURRENT_DATE + $2 + 4, total_days = 4,
                 sub_total_price = 1000.00, discount_value = 0.00, cleaning_fee = 100.00,
                 damage_deposit = 250.00, platform_fee = 50.00, tax_rate = 0.15, tax_value = 195.00,
                 addons_subtotal = 280.00, taxable_addons_subtotal = 200.00,
                 total_price = 1875.00, cancellation_policy = $3::cancellation_policy
             WHERE id = $1",
        )
        .bind(booking)
        .bind(days_out as i32)
        .bind(policy)
        .execute(pool)
        .await
        .expect("update booking amounts");

        let chef_line = calculate_addon_line(&AddonLineInput {
            listing_addon_id: chef.id,
            catalogue_id: None,
            name: chef.name.clone(),
            pricing_unit: chef.pricing_unit,
            unit_price_listing: chef.unit_price,
            quantity: 1,
            nights: 4,
            guests: 2,
            service_date: None,
            guest_note: None,
            is_taxable: true,
            exchange_rate: Decimal::ONE,
            tax_rate: dec!(0.15),
        })
        .expect("calc chef");

        let transfer_line = calculate_addon_line(&AddonLineInput {
            listing_addon_id: transfer.id,
            catalogue_id: None,
            name: transfer.name.clone(),
            pricing_unit: transfer.pricing_unit,
            unit_price_listing: transfer.unit_price,
            quantity: 1,
            nights: 4,
            guests: 2,
            service_date: None,
            guest_note: None,
            is_taxable: false,
            exchange_rate: Decimal::ONE,
            tax_rate: dec!(0.15),
        })
        .expect("calc transfer");

        let mut tx = pool.begin().await.expect("tx");
        insert_booking_addons(&mut tx, booking, &[chef_line, transfer_line])
            .await
            .expect("insert addons");
        tx.commit().await.expect("commit");

        (booking, chef.id, transfer.id)
    }

    #[tokio::test]
    async fn receipt_invoice_and_partial_refund_itemize_taxable_and_exempt_addons() {
        let test_db = migrated_db();
        let pool = test_db.get_pool().await;
        let (booking_id, chef_id, transfer_id) = setup_addon_booking(&pool, "moderate", 3).await;

        crate::booking::update_booking(
            &pool,
            booking_id,
            &UpdatedBooking {
                status: Some(BookingStatus::Confirmed),
                ..Default::default()
            },
            &supplier(),
        )
        .await
        .expect("confirm booking");

        let docs = list_for_booking(&pool, booking_id)
            .await
            .expect("list docs");
        let receipt_row = docs
            .iter()
            .find(|d| d.document_type == TaxDocumentType::PaymentReceipt)
            .expect("payment receipt");
        let receipt: TaxDocumentResponse = receipt_row.clone().into();
        assert_eq!(receipt.addons_subtotal, dec!(280.00));
        assert_eq!(receipt.taxable_amount, dec!(1300.00));
        assert_eq!(receipt.tax_amount, dec!(195.00));
        assert_eq!(receipt.total_amount, dec!(1875.00));
        assert_eq!(receipt.jmd_tax_amount, dec!(31200.00));
        assert_eq!(receipt.jmd_total_amount, dec!(300000.00));

        let addon_lines: Vec<&InvoiceLineItem> = receipt
            .line_items
            .iter()
            .filter(|l| l.kind == InvoiceLineKind::Addon)
            .collect();
        assert_eq!(addon_lines.len(), 2);
        assert_eq!(addon_lines[0].listing_addon_id, Some(chef_id));
        assert_eq!(addon_lines[0].tax_category, InvoiceTaxCategory::Gct);
        assert_eq!(addon_lines[0].tax_amount, dec!(30.00));
        assert_eq!(addon_lines[0].total_amount, dec!(230.00));
        assert_eq!(addon_lines[1].listing_addon_id, Some(transfer_id));
        assert_eq!(addon_lines[1].tax_category, InvoiceTaxCategory::Exempt);
        assert_eq!(addon_lines[1].tax_amount, dec!(0));
        assert_eq!(addon_lines[1].total_amount, dec!(80.00));

        let line_sum: Decimal = receipt.line_items.iter().map(|l| l.total_amount).sum();
        assert_eq!(line_sum, receipt.total_amount);

        // Tax invoice also reconciles without deposit (1875 - 250 = 1625)
        let mut tx = pool.begin().await.expect("tx");
        let booking = crate::booking::get_booking_by_id(&pool, booking_id)
            .await
            .expect("get booking");
        let inv_row = issue_tax_invoice(&mut tx, &booking, &supplier(), None)
            .await
            .expect("issue tax invoice");
        tx.commit().await.expect("commit");
        let inv: TaxDocumentResponse = inv_row.into();
        assert_eq!(inv.addons_subtotal, dec!(280.00));
        assert_eq!(inv.taxable_amount, dec!(1300.00));
        assert_eq!(inv.tax_amount, dec!(195.00));
        assert_eq!(inv.total_amount, dec!(1625.00));
        let inv_sum: Decimal = inv.line_items.iter().map(|l| l.total_amount).sum();
        assert_eq!(inv_sum, inv.total_amount);

        // Guest partial cancellation (Moderate, 3 days out => 50%)
        // Refunded: acc 500 + clean 100 + addons 140 (100 chef + 40 transfer) + deposit 250 + tax 105 (75+15+15) = 1095.00
        crate::booking::update_booking(
            &pool,
            booking_id,
            &UpdatedBooking {
                status: Some(BookingStatus::Cancelled),
                ..Default::default()
            },
            &supplier(),
        )
        .await
        .expect("cancel booking");

        let docs_after = list_for_booking(&pool, booking_id)
            .await
            .expect("list docs");
        let refund_row = docs_after
            .iter()
            .find(|d| d.document_type == TaxDocumentType::RefundReceipt)
            .expect("refund receipt");
        let refund: TaxDocumentResponse = refund_row.clone().into();
        assert_eq!(refund.policy_pct_or_zero(), dec!(0.50));
        assert_eq!(refund.addons_subtotal, dec!(140.00));
        assert_eq!(refund.taxable_amount, dec!(700.00)); // 500 + 100 + 100
        assert_eq!(refund.tax_amount, dec!(105.00));
        assert_eq!(refund.total_amount, dec!(1095.00));
        assert_eq!(refund.retained_amount, Some(dec!(780.00)));
        assert_eq!(refund.jmd_tax_amount, dec!(16800.00));
        assert_eq!(refund.jmd_total_amount, dec!(175200.00));

        let refund_addons: Vec<&InvoiceLineItem> = refund
            .line_items
            .iter()
            .filter(|l| l.kind == InvoiceLineKind::Addon)
            .collect();
        assert_eq!(refund_addons.len(), 2);
        assert_eq!(refund_addons[0].tax_amount, dec!(15.00));
        assert_eq!(refund_addons[0].total_amount, dec!(115.00));
        assert_eq!(refund_addons[1].tax_amount, dec!(0));
        assert_eq!(refund_addons[1].total_amount, dec!(40.00));

        let refund_line_sum: Decimal = refund.line_items.iter().map(|l| l.total_amount).sum();
        assert_eq!(refund_line_sum, refund.total_amount);
    }

    trait RefundPctExt {
        fn policy_pct_or_zero(&self) -> Decimal;
    }

    impl RefundPctExt for TaxDocumentResponse {
        fn policy_pct_or_zero(&self) -> Decimal {
            self.refund_pct.unwrap_or(Decimal::ZERO)
        }
    }
}
