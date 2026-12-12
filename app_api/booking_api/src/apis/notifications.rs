//! Transactional emails sent when a booking or change request changes state.

use super::{admin_base_url, enqueue_email, guest_base_url};
use chrono::Datelike;
use common::models::{BookingMaterialTerms, is_material_booking_change};
use db_core::listing as db_listing;
use db_core::models::{Booking, BookingStatus, User};
use rust_decimal::Decimal;
use sqlx::PgPool;

pub(super) async fn dispatch_booking_status_notifications(
    pool: &PgPool,
    old_b: Booking,
    new_b: Booking,
) {
    let pool_clone = pool.clone();

    tokio::spawn(async move {
        let Some(recipients) = Recipients::load(&pool_clone, &new_b).await else {
            return;
        };

        if became(&old_b, &new_b, BookingStatus::Confirmed) {
            send_confirmation_emails(&pool_clone, &recipients, &new_b).await;
        } else if became(&old_b, &new_b, BookingStatus::Cancelled) {
            send_cancellation_emails(&pool_clone, &recipients, &new_b).await;
        } else if new_b.status == BookingStatus::Confirmed {
            send_update_emails(&pool_clone, &recipients, &old_b, &new_b).await;
        } else if became(&old_b, &new_b, BookingStatus::Completed) {
            send_completion_email(&pool_clone, &recipients, &new_b).await;
        }
    });
}

/// Who a booking's status emails go to, and the listing they are about.
struct Recipients {
    listing_name: String,
    guest: User,
    host: User,
}

impl Recipients {
    /// Loads the listing, guest and host; logs and returns `None` if any is missing.
    async fn load(pool: &PgPool, booking: &Booking) -> Option<Self> {
        let listing = db_listing::get_listing_by_id(pool, booking.listing_id)
            .await
            .map_err(|e| {
                tracing::error!(booking_id = %booking.id, error = ?e, "notification not sent: listing lookup failed");
            })
            .ok()?;
        let guest = db_core::user::get_user_by_id(pool, booking.guest_id)
            .await
            .map_err(|e| {
                tracing::error!(booking_id = %booking.id, error = ?e, "notification not sent: guest lookup failed");
            })
            .ok()?;
        let host = db_core::user::get_user_by_id(pool, listing.listing.user_id)
            .await
            .map_err(|e| {
                tracing::error!(booking_id = %booking.id, error = ?e, "notification not sent: host lookup failed");
            })
            .ok()?;
        Some(Self {
            listing_name: listing.listing.name,
            guest,
            host,
        })
    }

    fn guest_name(&self) -> String {
        format!("{} {}", self.guest.first_name, self.guest.last_name)
    }

    fn host_name(&self) -> String {
        format!("{} {}", self.host.first_name, self.host.last_name)
    }

    /// Email subject such as "Booking Confirmed - Villa (Code: ABC123)".
    fn subject(&self, prefix: &str, booking: &Booking) -> String {
        format!(
            "{} - {} (Code: {})",
            prefix, self.listing_name, booking.confirmation_code
        )
    }
}

/// Whether the booking moved into `status` with this change.
fn became(old_b: &Booking, new_b: &Booking, status: BookingStatus) -> bool {
    old_b.status != status && new_b.status == status
}

/// Guest-portal link to one of the booking's tax documents.
fn document_url(booking: &Booking, document_number: &str) -> String {
    format!(
        "{}/bookings/{}/documents/{}",
        guest_base_url(),
        booking.id,
        document_number
    )
}

/// Everyone staying, as counted for material-change checks.
fn party_size(booking: &Booking) -> i32 {
    (booking.metadata.num_adults + booking.metadata.num_children + booking.metadata.num_infants)
        as i32
}

fn material_terms(booking: &Booking) -> BookingMaterialTerms {
    BookingMaterialTerms {
        date_from: booking.date_from,
        date_to: booking.date_to,
        number_of_persons: party_size(booking),
        total_price: booking.total_price,
    }
}

/// Human-readable list of what changed, e.g. "Guest count changed from 2 to 3".
fn changes_summary(old_b: &Booking, new_b: &Booking) -> String {
    let (old_persons, new_persons) = (party_size(old_b), party_size(new_b));
    let mut changes = Vec::new();
    if old_b.date_from != new_b.date_from || old_b.date_to != new_b.date_to {
        changes.push(format!(
            "Dates changed from {} - {} to {} - {}",
            old_b.date_from, old_b.date_to, new_b.date_from, new_b.date_to
        ));
    }
    if old_persons != new_persons {
        changes.push(format!(
            "Guest count changed from {} to {}",
            old_persons, new_persons
        ));
    }
    if old_b.total_price != new_b.total_price {
        changes.push(format!(
            "Total price changed from {} to {}",
            old_b.total_price, new_b.total_price
        ));
    }
    changes.join(", ")
}

/// The booking's active tax document of `doc_type`. A failed lookup is logged
/// and treated as no document, so the email still goes out without the link.
async fn active_document_or_none(
    pool: &PgPool,
    booking: &Booking,
    doc_type: db_core::models::TaxDocumentType,
) -> Option<db_core::models::TaxDocumentRow> {
    db_core::tax_document::get_active_by_type(pool, booking.id, doc_type)
        .await
        .unwrap_or_else(|e| {
            tracing::error!(booking_id = %booking.id, error = ?e, "tax document lookup failed; email sent without document link");
            None
        })
}

/// The code a booking redeemed and its whole discount, for showing in an email.
pub(super) fn promo_summary(booking: &Booking) -> (Option<String>, Option<Decimal>) {
    let code = booking
        .promo_terms
        .as_ref()
        .map(|terms| terms.0.code.clone());
    let discount = code
        .as_ref()
        .map(|_| booking.promo_stay_discount + booking.promo_cleaning_discount);
    (code, discount)
}

/// Loads snapshotted add-on lines for a booking, logging and returning empty on failure
/// so transactional notifications still proceed.
async fn booking_addons(
    pool: &PgPool,
    booking_id: uuid::Uuid,
) -> Vec<common::addon::BookingAddonSnapshot> {
    match db_core::addon::get_booking_addons(pool, booking_id).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::error!(%booking_id, error = ?e, "failed to load booking_addon rows for email");
            Vec::new()
        }
    }
}

fn guest_email_addons(
    addons: &[common::addon::BookingAddonSnapshot],
    currency: &str,
) -> (Vec<common::email::EmailAddonLine>, Option<String>) {
    let lines: Vec<common::email::EmailAddonLine> = addons
        .iter()
        .map(common::email::EmailAddonLine::from)
        .collect();
    let html = common::email::render_addon_lines_html(&lines, currency);
    let addons_html = if html.is_empty() { None } else { Some(html) };
    (lines, addons_html)
}

fn host_email_addons(
    addons: &[common::addon::BookingAddonSnapshot],
    exchange_rate: Decimal,
    currency: &str,
) -> (Vec<common::email::EmailAddonLine>, Option<String>) {
    let lines: Vec<common::email::EmailAddonLine> = addons
        .iter()
        .map(|a| common::email::EmailAddonLine::converted(a, exchange_rate))
        .collect();
    let html = common::email::render_addon_lines_html(&lines, currency);
    let addons_html = if html.is_empty() { None } else { Some(html) };
    (lines, addons_html)
}

fn addon_refund_lines_from_doc(
    addons: &[common::addon::BookingAddonSnapshot],
    doc: Option<&db_core::models::TaxDocumentRow>,
) -> (Option<Decimal>, Vec<common::email::EmailAddonRefundLine>) {
    let Some(doc) = doc else {
        return (None, Vec::new());
    };
    let resp: common::tax_document::TaxDocumentResponse = doc.clone().into();
    let doc_addon_items: Vec<&common::tax_document::InvoiceLineItem> = resp
        .line_items
        .iter()
        .filter(|item| item.kind == common::tax_document::InvoiceLineKind::Addon)
        .collect();

    let mut refunds = Vec::with_capacity(addons.len());
    let mut doc_idx = 0usize;
    for addon in addons {
        let matched = doc_addon_items.get(doc_idx).copied().filter(|item| {
            item.listing_addon_id == addon.listing_addon_id
                || item.description.starts_with(&addon.name)
        });
        let (refund_amount, refund_tax) = match matched {
            Some(item) => {
                doc_idx += 1;
                (item.total_amount - item.tax_amount, item.tax_amount)
            }
            None => (Decimal::ZERO, Decimal::ZERO),
        };
        refunds.push(common::email::EmailAddonRefundLine {
            name: addon.name.clone(),
            line_subtotal: addon.line_subtotal,
            refund_amount,
            refund_tax,
        });
    }
    (Some(resp.addons_subtotal), refunds)
}

/// What the guest's confirmation email shows. All amounts are after any promo.
#[allow(dead_code)]
pub(super) fn guest_confirmation_payload(
    new_b: &Booking,
    listing_name: String,
    guest_name: String,
    receipt_url: String,
) -> common::email::BookingConfirmationGuestPayload {
    guest_confirmation_payload_with_addons(new_b, listing_name, guest_name, receipt_url, &[])
}

/// What the guest's confirmation email shows, including itemized add-on lines.
pub(super) fn guest_confirmation_payload_with_addons(
    new_b: &Booking,
    listing_name: String,
    guest_name: String,
    receipt_url: String,
    addons: &[common::addon::BookingAddonSnapshot],
) -> common::email::BookingConfirmationGuestPayload {
    let (promo_code, promo_discount) = promo_summary(new_b);
    let (early_bird_percent, early_bird_discount) = early_bird_summary(new_b);
    let (addon_lines, addons_html) = guest_email_addons(addons, &new_b.currency);
    let addons_subtotal = if addon_lines.is_empty() && new_b.addons_subtotal == Decimal::ZERO {
        None
    } else {
        Some(new_b.addons_subtotal)
    };
    common::email::BookingConfirmationGuestPayload {
        booking_id: new_b.id,
        confirmation_code: new_b.confirmation_code.clone(),
        listing_name,
        date_from: new_b.date_from.to_string(),
        date_to: new_b.date_to.to_string(),
        total_price: new_b.total_price,
        currency: new_b.currency.clone(),
        guest_name,
        accommodation_net: Some(new_b.accommodation_net()),
        cleaning_fee: Some(new_b.cleaning_net()),
        tax_rate: Some(new_b.tax_rate),
        tax_amount: new_b.tax_value,
        platform_fee: Some(new_b.platform_fee),
        damage_deposit: Some(new_b.damage_deposit),
        receipt_url: Some(receipt_url),
        promo_code,
        promo_discount,
        early_bird_percent,
        early_bird_discount,
        addons_subtotal,
        addons: addon_lines,
        addons_html,
    }
}

/// The early-bird percentage and discount for an email, when the booking's
/// early bird took something off (#146). An early bird that rounded to zero
/// shows no line.
fn early_bird_summary(booking: &Booking) -> (Option<Decimal>, Option<Decimal>) {
    booking
        .early_bird_terms
        .as_ref()
        .filter(|_| booking.early_bird_discount > Decimal::ZERO)
        .map_or((None, None), |terms| {
            (Some(terms.0.percent), Some(booking.early_bird_discount))
        })
}

/// The figures on the guest's stay invoice email, which match the tax invoice:
/// net accommodation, net cleaning fee, tax and total.
fn completion_amounts(new_b: &Booking) -> (Decimal, Decimal, Decimal, Decimal) {
    let accommodation_net = new_b.accommodation_net();
    let cleaning_fee = new_b.cleaning_net();
    let tax_amount = new_b.tax_value.unwrap_or_else(|| {
        ((accommodation_net + cleaning_fee + new_b.taxable_addons_subtotal) * new_b.tax_rate)
            .round_dp(2)
    });
    let total_price =
        accommodation_net + cleaning_fee + new_b.addons_subtotal + tax_amount + new_b.platform_fee;
    (accommodation_net, cleaning_fee, tax_amount, total_price)
}

/// A booking's ledger row. A missing row or failed lookup is logged, and the
/// email goes out with no payout figure rather than a wrong one.
async fn booking_payout(
    pool: &PgPool,
    booking: &Booking,
) -> Option<db_core::payout_ledger::BookingPayout> {
    match db_core::payout_ledger::get_booking_payout(pool, booking.id).await {
        Ok(Some(payout)) => Some(payout),
        Ok(None) => {
            tracing::error!(booking_id = %booking.id, "host email sent without a payout figure: no ledger row");
            None
        }
        Err(e) => {
            tracing::error!(booking_id = %booking.id, error = ?e, "host email sent without a payout figure: ledger lookup failed");
            None
        }
    }
}

/// What a host's email states about their payout.
struct HostFigures {
    total_payout: Option<Decimal>,
    currency: String,
    promo_code: Option<String>,
    promo_discount: Option<Decimal>,
    early_bird_percent: Option<Decimal>,
    early_bird_discount: Option<Decimal>,
    addons_subtotal: Option<Decimal>,
    exchange_rate: Decimal,
}

/// The ledger's figures in the ledger's currency, with no figure at all when
/// there's no ledger row.
fn host_figures(
    booking: &Booking,
    payout: Option<db_core::payout_ledger::BookingPayout>,
) -> HostFigures {
    let (promo_code, _) = promo_summary(booking);
    let (early_bird_percent, _) = early_bird_summary(booking);
    match payout {
        Some(payout) => {
            // The ledger's own amount, in its currency; no line if it is zero.
            let early_bird_percent =
                early_bird_percent.filter(|_| payout.early_bird_discount_amount > Decimal::ZERO);
            HostFigures {
                total_payout: Some(payout.net_payout_amount),
                early_bird_discount: early_bird_percent.map(|_| payout.early_bird_discount_amount),
                early_bird_percent,
                promo_discount: promo_code.as_ref().map(|_| payout.promo_discount_amount),
                promo_code,
                currency: payout.currency,
                addons_subtotal: (payout.addons_subtotal > Decimal::ZERO
                    || booking.addons_subtotal > Decimal::ZERO)
                    .then_some(payout.addons_subtotal),
                exchange_rate: payout.exchange_rate,
            }
        }
        None => HostFigures {
            total_payout: None,
            promo_discount: None,
            early_bird_percent: None,
            early_bird_discount: None,
            promo_code,
            currency: booking.currency.clone(),
            addons_subtotal: None,
            exchange_rate: Decimal::ONE,
        },
    }
}

/// What a host still receives after a cancellation: the retained net, or no
/// figure when nothing is retained.
fn cancelled_host_figures(
    booking: &Booking,
    payout: Option<db_core::payout_ledger::BookingPayout>,
) -> HostFigures {
    let retained = payout.filter(|p| p.pending);
    host_figures(booking, retained)
}

async fn send_confirmation_emails(pool: &PgPool, recipients: &Recipients, new_b: &Booking) {
    let doc_number = common::tax_document::document_number(
        common::tax_document::TaxDocumentType::PaymentReceipt,
        new_b.date_from.year(),
        &new_b.confirmation_code,
        1,
    );
    let addons = booking_addons(pool, new_b.id).await;

    let guest_payload = guest_confirmation_payload_with_addons(
        new_b,
        recipients.listing_name.clone(),
        recipients.guest_name(),
        document_url(new_b, &doc_number),
        &addons,
    );
    enqueue_email(
        pool,
        &recipients.guest.email,
        &recipients.subject("Booking Confirmed", new_b),
        common::email::EmailTemplate::BookingConfirmationGuest.as_str(),
        &guest_payload,
    )
    .await;

    let host = host_figures(new_b, booking_payout(pool, new_b).await);
    let (host_addons, host_addons_html) =
        host_email_addons(&addons, host.exchange_rate, &host.currency);
    let host_payload = common::email::BookingConfirmationHostPayload {
        booking_id: new_b.id,
        confirmation_code: new_b.confirmation_code.clone(),
        listing_name: recipients.listing_name.clone(),
        date_from: new_b.date_from.to_string(),
        date_to: new_b.date_to.to_string(),
        total_payout: host.total_payout,
        currency: host.currency,
        guest_name: recipients.guest_name(),
        host_name: recipients.host_name(),
        promo_code: host.promo_code,
        promo_discount: host.promo_discount,
        early_bird_percent: host.early_bird_percent,
        early_bird_discount: host.early_bird_discount,
        addons_subtotal: host.addons_subtotal,
        addons: host_addons,
        addons_html: host_addons_html,
    };
    enqueue_email(
        pool,
        &recipients.host.email,
        &recipients.subject("New Booking Confirmed", new_b),
        common::email::EmailTemplate::BookingConfirmationHost.as_str(),
        &host_payload,
    )
    .await;

    publish_pending_booking_turnover_emails(pool, new_b.id).await;
}

/// Publishes any pending `turnover_created` outbox rows inserted in the booking-confirmation
/// transaction so assigned maintenance staff are notified immediately.
async fn publish_pending_booking_turnover_emails(pool: &PgPool, booking_id: uuid::Uuid) {
    let template_id = common::email::EmailTemplate::TurnoverCreated.as_str();
    let email_ids = match sqlx::query_scalar!(
        r#"
        SELECT eo.id
        FROM email_outbox eo
        INNER JOIN turnover t
          ON eo.payload->>'turnover_url' LIKE ('%/admin/turnovers/' || t.id::text)
        WHERE t.booking_id = $1
          AND t.source_kind = 'booking'
          AND eo.template_id = $2
          AND eo.status = 'pending'::email_status
        "#,
        booking_id,
        template_id,
    )
    .fetch_all(pool)
    .await
    {
        Ok(ids) => ids,
        Err(e) => {
            tracing::warn!(%booking_id, error = ?e, "failed to look up pending turnover_created outbox rows");
            return;
        }
    };

    if email_ids.is_empty() {
        return;
    }

    let publisher = api_core::email_publisher::EmailPublisher::from_env();
    for email_id in email_ids {
        if let Err(e) = publisher.publish_email_event(email_id).await {
            tracing::warn!(%booking_id, %email_id, error = ?e, "turnover_created email queued but publish failed");
        }
    }
}

async fn send_cancellation_emails(pool: &PgPool, recipients: &Recipients, new_b: &Booking) {
    let ref_doc = match db_core::tax_document::get_active_by_type(
        pool,
        new_b.id,
        db_core::models::TaxDocumentType::RefundReceipt,
    )
    .await
    {
        Ok(doc) => doc,
        Err(e) => {
            // Without the receipt the refund amount is unknown; skip rather than email a wrong figure.
            tracing::error!(booking_id = %new_b.id, error = ?e, "cancellation emails not sent: refund receipt lookup failed");
            return;
        }
    };

    let addons = booking_addons(pool, new_b.id).await;
    let (addons_refund, addon_refunds) = addon_refund_lines_from_doc(&addons, ref_doc.as_ref());
    let guest_addons_html = {
        let html = common::email::render_addon_refunds_html(&addon_refunds, &new_b.currency);
        if html.is_empty() { None } else { Some(html) }
    };

    let (refund_amount, refund_pct, retained_amount) = match ref_doc {
        Some(doc) => (doc.total_amount, doc.refund_pct, doc.retained_amount),
        None => (Decimal::ZERO, Some(Decimal::ZERO), Some(Decimal::ZERO)),
    };

    let guest_early_bird = early_bird_summary(new_b);
    let guest_payload = common::email::BookingCancelledGuestPayload {
        booking_id: new_b.id,
        confirmation_code: new_b.confirmation_code.clone(),
        listing_name: recipients.listing_name.clone(),
        date_from: new_b.date_from.to_string(),
        date_to: new_b.date_to.to_string(),
        refund_amount,
        currency: new_b.currency.clone(),
        cancellation_policy: format!("{:?}", new_b.cancellation_policy),
        refund_pct,
        retained_amount,
        addons_refund,
        addon_refunds,
        addons_html: guest_addons_html,
        early_bird_percent: guest_early_bird.0,
        early_bird_discount: guest_early_bird.1,
    };
    enqueue_email(
        pool,
        &recipients.guest.email,
        &recipients.subject("Booking Cancelled", new_b),
        common::email::EmailTemplate::BookingCancelledGuest.as_str(),
        &guest_payload,
    )
    .await;

    let host = cancelled_host_figures(new_b, booking_payout(pool, new_b).await);
    let (host_addons, host_addons_html) = if host.total_payout.is_some() {
        host_email_addons(&addons, host.exchange_rate, &host.currency)
    } else {
        (Vec::new(), None)
    };
    let retained_addons_subtotal = host.total_payout.and(host.addons_subtotal);
    let host_payload = common::email::BookingCancelledHostPayload {
        booking_id: new_b.id,
        confirmation_code: new_b.confirmation_code.clone(),
        listing_name: recipients.listing_name.clone(),
        date_from: new_b.date_from.to_string(),
        date_to: new_b.date_to.to_string(),
        guest_name: recipients.guest_name(),
        payout_impact: host.total_payout,
        currency: host.currency,
        retained_addons_subtotal,
        addons: host_addons,
        addons_html: host_addons_html,
    };
    enqueue_email(
        pool,
        &recipients.host.email,
        &recipients.subject("Booking Cancelled", new_b),
        common::email::EmailTemplate::BookingCancelledHost.as_str(),
        &host_payload,
    )
    .await;
}

/// Emails guest and host when a confirmed booking's dates, party size or
/// price changed; other edits send nothing.
async fn send_update_emails(
    pool: &PgPool,
    recipients: &Recipients,
    old_b: &Booking,
    new_b: &Booking,
) {
    if !is_material_booking_change(&material_terms(old_b), &material_terms(new_b)) {
        return;
    }
    let changes_summary = changes_summary(old_b, new_b);

    let active_receipt = active_document_or_none(
        pool,
        new_b,
        db_core::models::TaxDocumentType::PaymentReceipt,
    )
    .await;
    let (receipt_url, balance_due) = match active_receipt {
        Some(doc) => (
            Some(document_url(new_b, &doc.document_number)),
            doc.balance_due,
        ),
        None => (None, None),
    };

    let addons = booking_addons(pool, new_b.id).await;
    let (guest_addons, guest_addons_html) = guest_email_addons(&addons, &new_b.currency);
    let guest_addons_subtotal = if guest_addons.is_empty() && new_b.addons_subtotal == Decimal::ZERO
    {
        None
    } else {
        Some(new_b.addons_subtotal)
    };

    let guest_early_bird = early_bird_summary(new_b);
    let guest_payload = common::email::BookingUpdatedGuestPayload {
        booking_id: new_b.id,
        confirmation_code: new_b.confirmation_code.clone(),
        listing_name: recipients.listing_name.clone(),
        date_from: new_b.date_from.to_string(),
        date_to: new_b.date_to.to_string(),
        total_price: new_b.total_price,
        currency: new_b.currency.clone(),
        changes_summary: changes_summary.clone(),
        receipt_url,
        balance_due,
        early_bird_percent: guest_early_bird.0,
        early_bird_discount: guest_early_bird.1,
        addons_subtotal: guest_addons_subtotal,
        addons: guest_addons,
        addons_html: guest_addons_html,
    };
    enqueue_email(
        pool,
        &recipients.guest.email,
        &recipients.subject("Booking Updated", new_b),
        common::email::EmailTemplate::BookingUpdatedGuest.as_str(),
        &guest_payload,
    )
    .await;

    let host = host_figures(new_b, booking_payout(pool, new_b).await);
    let (host_addons, host_addons_html) =
        host_email_addons(&addons, host.exchange_rate, &host.currency);
    let host_payload = common::email::BookingUpdatedHostPayload {
        booking_id: new_b.id,
        confirmation_code: new_b.confirmation_code.clone(),
        listing_name: recipients.listing_name.clone(),
        date_from: new_b.date_from.to_string(),
        date_to: new_b.date_to.to_string(),
        total_payout: host.total_payout,
        currency: host.currency,
        guest_name: recipients.guest_name(),
        changes_summary,
        promo_code: host.promo_code,
        promo_discount: host.promo_discount,
        early_bird_percent: host.early_bird_percent,
        early_bird_discount: host.early_bird_discount,
        addons_subtotal: host.addons_subtotal,
        addons: host_addons,
        addons_html: host_addons_html,
    };
    enqueue_email(
        pool,
        &recipients.host.email,
        &recipients.subject("Booking Updated", new_b),
        common::email::EmailTemplate::BookingUpdatedHost.as_str(),
        &host_payload,
    )
    .await;
}

async fn send_completion_email(pool: &PgPool, recipients: &Recipients, new_b: &Booking) {
    let invoice_number =
        active_document_or_none(pool, new_b, db_core::models::TaxDocumentType::TaxInvoice)
            .await
            .map(|doc| doc.document_number)
            .unwrap_or_else(|| {
                common::tax_document::document_number(
                    common::tax_document::TaxDocumentType::TaxInvoice,
                    new_b.date_to.year(),
                    &new_b.confirmation_code,
                    1,
                )
            });
    let invoice_url = document_url(new_b, &invoice_number);

    let (accommodation_net, cleaning_fee, tax_amount, total_price) = completion_amounts(new_b);
    let addons = booking_addons(pool, new_b.id).await;
    let (guest_addons, guest_addons_html) = guest_email_addons(&addons, &new_b.currency);

    let guest_payload = common::email::BookingCompletedGuestPayload {
        booking_id: new_b.id,
        confirmation_code: new_b.confirmation_code.clone(),
        listing_name: recipients.listing_name.clone(),
        date_from: new_b.date_from.to_string(),
        date_to: new_b.date_to.to_string(),
        total_price,
        currency: new_b.currency.clone(),
        invoice_url,
        invoice_number,
        accommodation_net,
        cleaning_fee,
        tax_amount,
        addons_subtotal: new_b.addons_subtotal,
        addons: guest_addons,
        addons_html: guest_addons_html,
    };
    enqueue_email(
        pool,
        &recipients.guest.email,
        &recipients.subject("Your Stay Invoice", new_b),
        common::email::EmailTemplate::BookingCompletedGuest.as_str(),
        &guest_payload,
    )
    .await;
}

pub(super) async fn dispatch_reservation_change_requested_notification(
    pool: &PgPool,
    booking: &Booking,
    change_req: &db_core::models::ReservationChangeRequestRow,
) {
    let listing = match db_listing::get_listing_by_id(pool, booking.listing_id).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!(booking_id = %booking.id, error = ?e, "notification not sent: listing lookup failed");
            return;
        }
    };
    let guest = match db_core::user::get_user_by_id(pool, booking.guest_id).await {
        Ok(u) => u,
        Err(e) => {
            tracing::error!(booking_id = %booking.id, error = ?e, "notification not sent: guest lookup failed");
            return;
        }
    };
    let host = match db_core::user::get_user_by_id(pool, listing.listing.user_id).await {
        Ok(u) => u,
        Err(e) => {
            tracing::error!(booking_id = %booking.id, error = ?e, "notification not sent: host lookup failed");
            return;
        }
    };

    let base_url = guest_base_url();
    let guest_name = format!("{} {}", guest.first_name, guest.last_name);
    let host_name = format!("{} {}", host.first_name, host.last_name);

    let targets: Vec<(&str, String, String, String)> = match change_req.initiated_by_role {
        common::models::ChangeInitiatorRole::Guest => vec![(
            host.email.as_str(),
            host_name,
            guest_name,
            format!("{}/admin/bookings", admin_base_url()),
        )],
        common::models::ChangeInitiatorRole::Host => vec![(
            guest.email.as_str(),
            guest_name,
            host_name,
            format!("{}/bookings", base_url),
        )],
        common::models::ChangeInitiatorRole::Admin => vec![
            (
                guest.email.as_str(),
                guest_name,
                "Our Places Admin".to_string(),
                format!("{}/bookings", base_url),
            ),
            (
                host.email.as_str(),
                host_name,
                "Our Places Admin".to_string(),
                format!("{}/admin/bookings", admin_base_url()),
            ),
        ],
    };

    let addons = booking_addons(pool, booking.id).await;
    let change_currency = change_req.currency.trim().to_string();
    let (addon_lines, addons_html) = guest_email_addons(&addons, &change_currency);
    let addons_subtotal = if addon_lines.is_empty() && booking.addons_subtotal == Decimal::ZERO {
        None
    } else {
        Some(booking.addons_subtotal)
    };

    for (recipient_email, recipient_name, initiator_name, action_url) in targets {
        let payload = common::email::ReservationChangeRequestedPayload {
            booking_id: booking.id,
            change_request_id: change_req.id,
            confirmation_code: booking.confirmation_code.clone(),
            listing_name: listing.listing.name.clone(),
            recipient_name,
            initiator_name,
            initiated_by_role: change_req.initiated_by_role.to_string(),
            previous_date_from: change_req.previous_date_from.to_string(),
            previous_date_to: change_req.previous_date_to.to_string(),
            proposed_date_from: change_req.proposed_date_from.to_string(),
            proposed_date_to: change_req.proposed_date_to.to_string(),
            previous_number_of_persons: change_req.previous_number_of_persons,
            proposed_number_of_persons: change_req.proposed_number_of_persons,
            previous_total_price: change_req.previous_total_price,
            proposed_total_price: change_req.proposed_total_price,
            balance_due: change_req.balance_due,
            currency: change_currency.clone(),
            reason: change_req.reason.clone(),
            action_url,
            addons_subtotal,
            addons: addon_lines.clone(),
            addons_html: addons_html.clone(),
        };
        enqueue_email(
            pool,
            recipient_email,
            &format!(
                "Reservation Change Requested - {} (Code: {})",
                listing.listing.name, booking.confirmation_code
            ),
            common::email::EmailTemplate::ReservationChangeRequested.as_str(),
            &payload,
        )
        .await;
    }
}

pub(super) async fn dispatch_reservation_change_approved_notification(
    pool: &PgPool,
    booking: &Booking,
    change_req: &db_core::models::ReservationChangeRequestRow,
    responder: &db_core::models::User,
) {
    let listing = match db_listing::get_listing_by_id(pool, booking.listing_id).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!(booking_id = %booking.id, error = ?e, "notification not sent: listing lookup failed");
            return;
        }
    };
    let guest = match db_core::user::get_user_by_id(pool, booking.guest_id).await {
        Ok(u) => u,
        Err(e) => {
            tracing::error!(booking_id = %booking.id, error = ?e, "notification not sent: guest lookup failed");
            return;
        }
    };
    let host = match db_core::user::get_user_by_id(pool, listing.listing.user_id).await {
        Ok(u) => u,
        Err(e) => {
            tracing::error!(booking_id = %booking.id, error = ?e, "notification not sent: host lookup failed");
            return;
        }
    };

    let active_receipt = db_core::tax_document::get_active_by_type(
        pool,
        booking.id,
        db_core::models::TaxDocumentType::PaymentReceipt,
    )
    .await
    .unwrap_or_else(|e| {
        tracing::error!(booking_id = %booking.id, error = ?e, "tax document lookup failed; email sent without document link");
        None
    });

    let base_url = guest_base_url();
    let receipt_url = active_receipt.map(|doc| {
        format!(
            "{}/bookings/{}/documents/{}",
            base_url, booking.id, doc.document_number
        )
    });

    let responder_name = format!("{} {}", responder.first_name, responder.last_name);
    let recipients = [
        (
            guest.email.as_str(),
            format!("{} {}", guest.first_name, guest.last_name),
        ),
        (
            host.email.as_str(),
            format!("{} {}", host.first_name, host.last_name),
        ),
    ];

    let addons = booking_addons(pool, booking.id).await;
    let change_currency = change_req.currency.trim().to_string();
    let (addon_lines, addons_html) = guest_email_addons(&addons, &change_currency);
    let addons_subtotal = if addon_lines.is_empty() && booking.addons_subtotal == Decimal::ZERO {
        None
    } else {
        Some(booking.addons_subtotal)
    };

    for (recipient_email, recipient_name) in recipients {
        let payload = common::email::ReservationChangeApprovedPayload {
            booking_id: booking.id,
            change_request_id: change_req.id,
            confirmation_code: booking.confirmation_code.clone(),
            listing_name: listing.listing.name.clone(),
            recipient_name,
            responder_name: responder_name.clone(),
            date_from: booking.date_from.to_string(),
            date_to: booking.date_to.to_string(),
            number_of_persons: booking.number_of_persons,
            total_price: booking.total_price,
            balance_due: change_req.balance_due,
            currency: change_currency.clone(),
            settlement_status: change_req.settlement_status.to_string(),
            response_note: change_req.response_note.clone(),
            receipt_url: receipt_url.clone(),
            addons_subtotal,
            addons: addon_lines.clone(),
            addons_html: addons_html.clone(),
        };
        enqueue_email(
            pool,
            recipient_email,
            &format!(
                "Reservation Change Approved - {} (Code: {})",
                listing.listing.name, booking.confirmation_code
            ),
            common::email::EmailTemplate::ReservationChangeApproved.as_str(),
            &payload,
        )
        .await;
    }
}

pub(super) async fn dispatch_reservation_change_declined_notification(
    pool: &PgPool,
    booking: &Booking,
    change_req: &db_core::models::ReservationChangeRequestRow,
    responder: &db_core::models::User,
) {
    let listing = match db_listing::get_listing_by_id(pool, booking.listing_id).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!(booking_id = %booking.id, error = ?e, "notification not sent: listing lookup failed");
            return;
        }
    };
    let initiator = match db_core::user::get_user_by_id(pool, change_req.initiated_by_id).await {
        Ok(u) => u,
        Err(e) => {
            tracing::error!(booking_id = %booking.id, error = ?e, "notification not sent: initiator lookup failed");
            return;
        }
    };

    let base_url = guest_base_url();
    let booking_url = match change_req.initiated_by_role {
        common::models::ChangeInitiatorRole::Guest => {
            format!("{}/bookings", base_url)
        }
        common::models::ChangeInitiatorRole::Host | common::models::ChangeInitiatorRole::Admin => {
            format!("{}/admin/bookings", admin_base_url())
        }
    };

    let payload = common::email::ReservationChangeDeclinedPayload {
        booking_id: booking.id,
        change_request_id: change_req.id,
        confirmation_code: booking.confirmation_code.clone(),
        listing_name: listing.listing.name.clone(),
        recipient_name: format!("{} {}", initiator.first_name, initiator.last_name),
        responder_name: format!("{} {}", responder.first_name, responder.last_name),
        proposed_date_from: change_req.proposed_date_from.to_string(),
        proposed_date_to: change_req.proposed_date_to.to_string(),
        proposed_number_of_persons: change_req.proposed_number_of_persons,
        response_note: change_req.response_note.clone(),
        booking_url,
    };

    enqueue_email(
        pool,
        &initiator.email,
        &format!(
            "Reservation Change Declined - {} (Code: {})",
            listing.listing.name, booking.confirmation_code
        ),
        common::email::EmailTemplate::ReservationChangeDeclined.as_str(),
        &payload,
    )
    .await;
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use chrono::{NaiveDate, Utc};
    use common::promo::{PromoDiscountType, PromoScope, PromoTerms};
    use db_core::models::{BookingMetadata, CancellationPolicy};
    use rust_decimal_macros::dec;
    use sqlx::types::Json;
    use uuid::Uuid;

    /// The worked example, with or without its 10% promo on the stay and cleaning.
    pub(in crate::apis) fn booking(with_promo: bool) -> Booking {
        let (terms, stay, cleaning, tax, platform, total) = if with_promo {
            (
                Some(Json(PromoTerms {
                    code: "SUMMER".to_string(),
                    discount_type: PromoDiscountType::Percentage,
                    discount_value: dec!(10),
                    scope: PromoScope::StayAndCleaning,
                    currency: None,
                    exchange_rate: Decimal::ONE,
                    min_nights: None,
                    min_booking_value: None,
                    stay_from: None,
                    stay_to: None,
                })),
                dec!(90),
                dec!(10),
                dec!(135),
                dec!(40.50),
                dec!(1275.50),
            )
        } else {
            (
                None,
                Decimal::ZERO,
                Decimal::ZERO,
                dec!(150),
                dec!(45),
                dec!(1395),
            )
        };
        Booking {
            early_bird_rule_id: None,
            early_bird_terms: None,
            early_bird_discount: rust_decimal::Decimal::ZERO,
            id: Uuid::nil(),
            confirmation_code: "ABC123".to_string(),
            guest_id: Uuid::nil(),
            listing_id: Uuid::nil(),
            status: BookingStatus::Confirmed,
            date_from: NaiveDate::from_ymd_opt(2030, 6, 1).expect("valid date"),
            date_to: NaiveDate::from_ymd_opt(2030, 6, 8).expect("valid date"),
            currency: "USD".to_string(),
            daily_rate: dec!(142.86),
            number_of_persons: 2,
            total_days: 7,
            sub_total_price: dec!(1000),
            discount_value: Some(dec!(100)),
            tax_value: Some(tax),
            fee_breakdown: Json(vec![]),
            total_price: total,
            cancellation_policy: CancellationPolicy::Flexible,
            metadata: Json(BookingMetadata::default()),
            door_access_code: None,
            cleaning_fee: dec!(100),
            damage_deposit: dec!(200),
            platform_fee: platform,
            tax_rate: dec!(0.15),
            exchange_rate: Decimal::ONE,
            promo_code_id: terms.as_ref().map(|_| Uuid::nil()),
            promo_terms: terms,
            promo_stay_discount: stay,
            promo_cleaning_discount: cleaning,
            addons_subtotal: Decimal::ZERO,
            taxable_addons_subtotal: Decimal::ZERO,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    fn ledger(pending: bool) -> db_core::payout_ledger::BookingPayout {
        db_core::payout_ledger::BookingPayout {
            early_bird_discount_amount: rust_decimal::Decimal::ZERO,
            currency: "JMD".to_string(),
            net_payout_amount: dec!(129600.00),
            promo_discount_amount: dec!(16000.00),
            addons_subtotal: Decimal::ZERO,
            exchange_rate: dec!(160.00),
            pending,
        }
    }

    #[test]
    fn host_figures_come_from_the_ledger_in_its_currency() {
        let figures = host_figures(&booking(true), Some(ledger(true)));
        assert_eq!(figures.total_payout, Some(dec!(129600.00)));
        assert_eq!(figures.currency, "JMD");
        assert_eq!(figures.promo_code.as_deref(), Some("SUMMER"));
        assert_eq!(figures.promo_discount, Some(dec!(16000.00)));

        let figures = host_figures(&booking(false), Some(ledger(true)));
        assert_eq!(figures.total_payout, Some(dec!(129600.00)));
        assert_eq!(figures.promo_code, None);
        assert_eq!(figures.promo_discount, None);
    }

    /// The worked booking with a 10% lead-time early bird of `amount`.
    pub(in crate::apis) fn early_bird_booking(amount: Decimal) -> Booking {
        Booking {
            early_bird_rule_id: Some(Uuid::nil()),
            early_bird_terms: Some(sqlx::types::Json(common::early_bird::EarlyBirdTerms {
                rule_id: Uuid::nil(),
                kind: common::early_bird::EarlyBirdKind::LeadTime { lead_days: 30 },
                percent: dec!(10),
            })),
            early_bird_discount: amount,
            ..booking(false)
        }
    }

    #[test]
    fn emails_carry_the_early_bird_only_when_it_took_something_off() {
        assert_eq!(
            early_bird_summary(&early_bird_booking(dec!(90))),
            (Some(dec!(10)), Some(dec!(90)))
        );
        assert_eq!(
            early_bird_summary(&early_bird_booking(Decimal::ZERO)),
            (None, None)
        );
        assert_eq!(early_bird_summary(&booking(false)), (None, None));

        let payload = guest_confirmation_payload(
            &early_bird_booking(dec!(90)),
            "Villa".to_string(),
            "Guest".to_string(),
            "https://example.test/receipt".to_string(),
        );
        assert_eq!(payload.early_bird_percent, Some(dec!(10)));
        assert_eq!(payload.early_bird_discount, Some(dec!(90)));
    }

    #[test]
    fn the_host_sees_the_ledger_early_bird_in_its_currency() {
        let ledger = db_core::payout_ledger::BookingPayout {
            early_bird_discount_amount: dec!(14400.00),
            ..ledger(true)
        };
        let figures = host_figures(&early_bird_booking(dec!(90)), Some(ledger.clone()));
        assert_eq!(figures.early_bird_percent, Some(dec!(10)));
        assert_eq!(figures.early_bird_discount, Some(dec!(14400.00)));
        assert_eq!(figures.currency, "JMD");

        let figures = host_figures(&booking(false), Some(ledger));
        assert_eq!(figures.early_bird_discount, None);
        let figures = host_figures(&early_bird_booking(dec!(90)), None);
        assert_eq!(figures.early_bird_discount, None);
    }

    #[test]
    fn host_figures_show_no_amount_without_a_ledger_row() {
        let figures = host_figures(&booking(true), None);
        assert_eq!(figures.total_payout, None);
        assert_eq!(figures.promo_discount, None);
        assert_eq!(figures.currency, "USD");
    }

    #[test]
    fn host_cancellation_figures_show_only_a_retained_amount() {
        let retained = cancelled_host_figures(&booking(false), Some(ledger(true)));
        assert_eq!(retained.total_payout, Some(dec!(129600.00)));
        let nothing = cancelled_host_figures(&booking(false), Some(ledger(false)));
        assert_eq!(nothing.total_payout, None);
    }

    #[test]
    fn the_confirmation_shows_after_promo_figures_and_the_code() {
        let payload = guest_confirmation_payload(
            &booking(true),
            "Villa".to_string(),
            "Guest".to_string(),
            "https://example.test/receipt".to_string(),
        );
        assert_eq!(payload.accommodation_net, Some(dec!(810)));
        assert_eq!(payload.cleaning_fee, Some(dec!(90)));
        assert_eq!(payload.total_price, dec!(1275.50));
        assert_eq!(payload.promo_code.as_deref(), Some("SUMMER"));
        assert_eq!(payload.promo_discount, Some(dec!(100)));
    }

    #[test]
    fn the_confirmation_has_no_promo_fields_without_a_code() {
        let payload = guest_confirmation_payload(
            &booking(false),
            "Villa".to_string(),
            "Guest".to_string(),
            "https://example.test/receipt".to_string(),
        );
        assert_eq!(payload.cleaning_fee, Some(dec!(100)));
        assert_eq!(payload.promo_code, None);
        assert_eq!(payload.promo_discount, None);
    }

    #[test]
    fn the_completion_figures_use_the_after_promo_cleaning_fee() {
        // 810.00 + 90.00 + 135.00 tax + 40.50 platform fee, with no deposit, as
        // on the tax invoice.
        assert_eq!(
            completion_amounts(&booking(true)),
            (dec!(810), dec!(90), dec!(135), dec!(1075.50))
        );
    }

    #[tokio::test]
    async fn email_outbox_payloads_itemize_addons_and_html_escape_guest_note() {
        use crate::apis::authz_tests::{listing, tax_settings, user};
        use crate::apis::stay_pricing_pin_tests::test_db;
        use common::addon::{
            AddonDateMode, AddonLineInput, AddonPricingUnit, CreateListingAddonRequest,
            calculate_addon_line,
        };
        use db_core::models::{BookingStatus, UpdatedBooking, UserRole};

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

        let chef = db_core::addon::create_listing_addon(
            &pool,
            villa_id,
            &CreateListingAddonRequest {
                catalogue_id: None,
                name: "<b>Private Chef</b>".to_string(),
                description: "Dinner".to_string(),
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
        .expect("create addon");

        let booking_id = Uuid::now_v7();
        let code = format!("EM{}", &booking_id.simple().to_string()[26..32]).to_uppercase();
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
                400.00, 0.00, 97.50, '[]'::jsonb,
                867.50, 'moderate'::cancellation_policy, '{\"num_adults\": 2}'::jsonb,
                50.00, 100.00, 20.00, 0.1500, 1.000000,
                200.00, 200.00, NOW() + INTERVAL '1 hour'
             )",
        )
        .bind(booking_id)
        .bind(code)
        .bind(guest_id)
        .bind(villa_id)
        .execute(&pool)
        .await
        .expect("insert booking");

        let chef_line = calculate_addon_line(&AddonLineInput {
            listing_addon_id: chef.id,
            catalogue_id: None,
            name: chef.name.clone(),
            pricing_unit: chef.pricing_unit,
            unit_price_listing: chef.unit_price,
            quantity: 1,
            nights: 2,
            guests: 2,
            service_date: None,
            guest_note: Some("<script>alert('xss')</script> Gluten free".to_string()),
            is_taxable: true,
            exchange_rate: Decimal::ONE,
            tax_rate: dec!(0.15),
        })
        .expect("calc line");

        let mut tx = pool.begin().await.expect("tx");
        db_core::addon::insert_booking_addons(&mut tx, booking_id, &[chef_line])
            .await
            .expect("insert booking_addon");
        tx.commit().await.expect("commit");

        let supplier = tax_settings().to_supplier_info();
        let confirmed = db_core::booking::update_booking(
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

        let recipients = Recipients::load(&pool, &confirmed)
            .await
            .expect("recipients");
        send_confirmation_emails(&pool, &recipients, &confirmed).await;

        let cancelled = db_core::booking::update_booking(
            &pool,
            booking_id,
            &UpdatedBooking {
                status: Some(BookingStatus::Cancelled),
                ..Default::default()
            },
            &supplier,
        )
        .await
        .expect("cancel");
        send_cancellation_emails(&pool, &recipients, &cancelled).await;

        let rows: Vec<(String, serde_json::Value)> = sqlx::query_as(
            "SELECT template_id, payload FROM email_outbox
             WHERE payload->>'booking_id' = $1
             ORDER BY created_at ASC",
        )
        .bind(booking_id.to_string())
        .fetch_all(&pool)
        .await
        .expect("query outbox");

        let (_, gc_payload) = rows
            .iter()
            .find(|(t, _)| t == "booking_confirmation_guest")
            .expect("booking_confirmation_guest");
        assert_eq!(gc_payload["addons_subtotal"], "200.00");
        assert_eq!(gc_payload["addons"].as_array().map(Vec::len), Some(1));
        let addons_html = gc_payload["addons_html"]
            .as_str()
            .expect("addons_html present");
        assert!(!addons_html.contains("<script>"));
        assert!(!addons_html.contains("<b>Private Chef</b>"));
        assert!(
            addons_html.contains("&lt;script&gt;alert(&#x27;xss&#x27;)&lt;/script&gt; Gluten free")
        );
        assert!(addons_html.contains("&lt;b&gt;Private Chef&lt;/b&gt;"));

        let (_, gcan_payload) = rows
            .iter()
            .find(|(t, _)| t == "booking_cancelled_guest")
            .expect("booking_cancelled_guest");
        assert_eq!(gcan_payload["addons_refund"], "100.00");
        assert_eq!(
            gcan_payload["addon_refunds"].as_array().map(Vec::len),
            Some(1)
        );
        let cancel_html = gcan_payload["addons_html"].as_str().expect("cancel html");
        assert!(!cancel_html.contains("<b>Private Chef</b>"));
        assert!(cancel_html.contains("&lt;b&gt;Private Chef&lt;/b&gt;"));

        let (_, hcan_payload) = rows
            .iter()
            .find(|(t, _)| t == "booking_cancelled_host")
            .expect("booking_cancelled_host");
        assert_eq!(hcan_payload["retained_addons_subtotal"], "100.00");
    }
}
