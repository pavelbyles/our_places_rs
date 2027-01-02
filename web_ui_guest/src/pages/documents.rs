//! Statutory tax document views for signed-in guests, including itemized
//! `InvoiceLineKind::Addon` lines and `addons_subtotal`.

use common::tax_document::{
    InvoiceLineKind, InvoiceTaxCategory, TaxDocumentResponse, TaxDocumentStatus,
};
use rust_decimal::Decimal;
use topcoat::{
    Result,
    context::Cx,
    router::{error::not_found, page, path_param},
    view::{View, class, component, view},
};
use web_client::{get_api_client, session::require_guest};
use web_ui_common::components::domain::price_breakdown::{item_amount, money};
use web_ui_common::components::domain::tax_document_view::document_title;

use crate::l10n::{path, t};
use crate::support::{owned_booking, parse_booking_id, service_token};

path_param!(id);
path_param!(number);

fn percent(rate: Decimal, places: usize) -> String {
    format!("{:.*}%", places, rate * Decimal::ONE_HUNDRED)
}

#[derive(Clone)]
struct LineRow {
    description: String,
    is_addon: bool,
    quantity: String,
    unit_price: String,
    category: &'static str,
    tax_rate: String,
    tax_amount: String,
    total: String,
}

/// Renders a guest tax document HTML view including itemized `InvoiceLineKind::Addon`
/// rows and `addons_subtotal`.
#[component]
pub async fn guest_tax_document_view(
    cx: &Cx,
    /// The tax document returned by `booking_api`.
    doc: TaxDocumentResponse,
) -> Result<impl View> {
    let _ = cx;
    let cur = doc.currency.clone();
    let title = document_title(doc.document_type);
    let superseded = doc.status == TaxDocumentStatus::Superseded;
    let status = if superseded { "Superseded" } else { "Issued" };
    let issue_date = doc.issue_date.format("%B %d, %Y").to_string();
    let gct_label = format!("Jamaican GCT ({}):", percent(doc.tax_rate, 1));
    let fx = format!("1 {cur} = {:.4} JMD", doc.jmd_exchange_rate);
    let jmd_tax = money("JMD", doc.jmd_tax_amount);
    let jmd_total = money("JMD", doc.jmd_total_amount);
    let item = |amount: Decimal| item_amount(&cur, amount);
    let acc = item(doc.accommodation_net);
    let early_bird = (doc.early_bird_discount > Decimal::ZERO).then(|| {
        let label = doc.early_bird_percent.map_or_else(
            || "Includes early-bird discount:".to_string(),
            |p| format!("Includes early-bird discount ({}%):", p.normalize()),
        );
        (label, format!("-{}", item(doc.early_bird_discount)))
    });
    let promo = doc.promo_code.clone().map(|code| {
        (
            format!("Includes promo discount ({code}):"),
            format!("-{}", item(doc.promo_discount)),
        )
    });
    let cleaning = (doc.cleaning_fee > Decimal::ZERO).then(|| item(doc.cleaning_fee));
    let addons_subtotal = (doc.addons_subtotal > Decimal::ZERO).then(|| item(doc.addons_subtotal));
    let taxable = item(doc.taxable_amount);
    let tax = item(doc.tax_amount);
    let platform = (doc.platform_fee > Decimal::ZERO).then(|| item(doc.platform_fee));
    let deposit = (doc.damage_deposit > Decimal::ZERO).then(|| item(doc.damage_deposit));
    let total = money(&cur, doc.total_amount);
    let previously_paid = doc.amount_previously_paid.map(item);
    let balance = doc.balance_due.map(|b| {
        if b > Decimal::ZERO {
            ("Balance Due:", money(&cur, b))
        } else if b < Decimal::ZERO {
            ("Refund Due:", money(&cur, -b))
        } else {
            ("Balance Due:", money(&cur, Decimal::ZERO))
        }
    });
    let refund_pct = doc.refund_pct.map(|p| percent(p, 0));
    let retained = doc.retained_amount.map(item);
    let lines: Vec<LineRow> = doc
        .line_items
        .iter()
        .map(|i| LineRow {
            description: i.description.clone(),
            is_addon: i.kind == InvoiceLineKind::Addon,
            quantity: i.quantity.to_string(),
            unit_price: item(i.unit_price),
            category: match i.tax_category {
                InvoiceTaxCategory::Gct => "GCT",
                InvoiceTaxCategory::Exempt => "Exempt",
            },
            tax_rate: percent(i.tax_rate, 1),
            tax_amount: item(i.tax_amount),
            total: item(i.total_amount),
        })
        .collect();
    let addon_lines: Vec<LineRow> = lines.iter().filter(|l| l.is_addon).cloned().collect();
    let row = "flex justify-between gap-4";
    Ok(view! {
        // Statutory documents stay English in every language (spec 108 FR-14).
        <article
            lang="en"
            class="tax-document-container space-y-8 rounded-[var(--radius-surface,16px)] border border-border bg-card p-6 text-card-foreground sm:p-10"
        >
            if superseded {
                <div
                    role="note"
                    class="rounded-xl border border-destructive p-4 text-sm"
                >
                    <p class="font-semibold">"SUPERSEDED DOCUMENT"</p>
                    <p class="text-muted-foreground">
                        "This document has been revised. Please refer to the latest revision for accounting purposes."
                    </p>
                </div>
            }
            <header class="flex flex-col justify-between gap-6 sm:flex-row">
                <div>
                    <p class="font-serif text-2xl">"Our Places"</p>
                    <p class="text-sm text-muted-foreground">
                        "Luxury Short-Term Rentals & Villas"
                    </p>
                </div>
                <div class="space-y-1 sm:text-right">
                    <div class="flex items-center gap-2 sm:justify-end">
                        <h1 id="tax-doc-title" class="font-serif text-2xl">(title)</h1>
                        <span
                            id="tax-doc-status"
                            class="rounded-full border border-border px-2 py-0.5 text-xs font-medium"
                        >
                            (status)
                        </span>
                    </div>
                    <p id="tax-doc-number" class="font-mono text-sm">
                        (doc.document_number.clone())
                    </p>
                    <p class="text-sm text-muted-foreground">
                        "Issue Date: "
                        <span id="tax-doc-issue-date">(issue_date)</span>
                    </p>
                    if doc.revision > 1 {
                        <p class="text-sm text-muted-foreground">
                            "Revision: "
                            (doc.revision.to_string())
                        </p>
                    }
                </div>
            </header>

            <section class="grid gap-6 text-sm sm:grid-cols-2">
                <div class="space-y-1">
                    <p
                        class="text-xs font-semibold tracking-wide text-muted-foreground uppercase"
                    >
                        "Supplier / Merchant of Record"
                    </p>
                    <p id="supplier-name" class="font-medium">
                        (doc.supplier_name.clone())
                    </p>
                    <p id="supplier-address">(doc.supplier_address.clone())</p>
                    <p>
                        "TAJ TRN: "
                        <span id="supplier-trn">(doc.supplier_trn.clone())</span>
                    </p>
                </div>
                <div class="space-y-1">
                    <p
                        class="text-xs font-semibold tracking-wide text-muted-foreground uppercase"
                    >
                        "Recipient / Guest"
                    </p>
                    <p id="recipient-name" class="font-medium">
                        (doc.recipient_name.clone())
                    </p>
                    <p id="recipient-email">(doc.recipient_email.clone())</p>
                    if let Some(company) = doc.recipient_company_name.clone() {
                        <p id="recipient-company">
                            "Company: "
                            (company)
                        </p>
                    }
                    if let Some(trn) = doc.recipient_trn.clone() {
                        <p id="recipient-trn">
                            "Recipient TRN: "
                            <span>(trn)</span>
                        </p>
                    }
                    <p>
                        "Booking Reference: "
                        <span>(doc.booking_id.to_string())</span>
                    </p>
                </div>
            </section>

            <div class="overflow-x-auto">
                <table class="w-full text-sm">
                    <thead class="text-left text-xs text-muted-foreground uppercase">
                        <tr>
                            <th scope="col">"Description"</th>
                            <th scope="col" class="text-right">"Qty"</th>
                            <th scope="col" class="text-right">"Unit Price"</th>
                            <th scope="col">"Tax Category"</th>
                            <th scope="col" class="text-right">"Tax Rate"</th>
                            <th scope="col" class="text-right">"Tax Amount"</th>
                            <th scope="col" class="text-right">"Total"</th>
                        </tr>
                    </thead>
                    <tbody id="tax-line-items" class="divide-y divide-border">
                        if lines.is_empty() {
                            <tr>
                                <td colspan="7" class="py-3 text-muted-foreground">
                                    "Accommodation and turnover services itemized below."
                                </td>
                            </tr>
                        } else {
                            for line in lines {
                                <tr
                                    data-line-kind=(if line.is_addon {
                                        "addon"
                                    } else {
                                        "stay"
                                    })
                                >
                                    <td class="py-2">
                                        (line.description)
                                        if line.is_addon {
                                            <span
                                                class="ml-2 inline-flex rounded-full border border-border px-2 py-0.5 text-[11px] font-medium"
                                            >
                                                "Add-on"
                                            </span>
                                        }
                                    </td>
                                    <td class="py-2 text-right tabular-nums">
                                        (line.quantity)
                                    </td>
                                    <td class="py-2 text-right tabular-nums">
                                        (line.unit_price)
                                    </td>
                                    <td class="py-2">(line.category)</td>
                                    <td class="py-2 text-right tabular-nums">
                                        (line.tax_rate)
                                    </td>
                                    <td class="py-2 text-right tabular-nums">
                                        (line.tax_amount)
                                    </td>
                                    <td class="py-2 text-right tabular-nums">(line.total)</td>
                                </tr>
                            }
                        }
                    </tbody>
                </table>
            </div>

            if !addon_lines.is_empty() {
                <section
                    id="tax-doc-addons-summary"
                    aria-label="Itemized Add-on Services"
                    class="space-y-2 rounded-xl border border-border p-4 text-sm"
                >
                    <h2
                        class="text-xs font-semibold tracking-wide text-muted-foreground uppercase"
                    >
                        "Itemized Add-on Services"
                    </h2>
                    <ul class="space-y-1 text-xs">
                        for addon in addon_lines {
                            <li class="flex justify-between gap-4">
                                <span>
                                    (format!("{} (×{})", addon.description, addon.quantity))
                                </span>
                                <span class="tabular-nums">
                                    (format!("{} incl. {} tax", addon.total, addon.tax_amount))
                                </span>
                            </li>
                        }
                    </ul>
                </section>
            }

            <section class="grid gap-6 sm:grid-cols-2">
                <div class="space-y-2 rounded-xl border border-border p-4 text-sm">
                    <p class="font-semibold">"TAJ Statutory Compliance (Jamaica)"</p>
                    <p class="text-muted-foreground">
                        "Pursuant to the General Consumption Tax Act of Jamaica, tax amounts are converted and reported in statutory Jamaican Dollars (JMD) at the official operational exchange rate on the transaction date."
                    </p>
                    <div class=(row)>
                        <span>"Conversion Rate:"</span>
                        <span id="statutory-fx-rate" class="tabular-nums">(fx)</span>
                    </div>
                    <div class=(row)>
                        <span>"Statutory GCT (JMD):"</span>
                        <span id="statutory-jmd-tax" class="tabular-nums">
                            (jmd_tax)
                        </span>
                    </div>
                    <div class=(row)>
                        <span>"Total Statutory Amount (JMD):"</span>
                        <span id="statutory-jmd-total" class="tabular-nums">
                            (jmd_total)
                        </span>
                    </div>
                </div>
                <dl class="space-y-2 text-sm">
                    <div class=(row)>
                        <dt>"Accommodation (Net):"</dt>
                        <dd id="tot-acc" class="tabular-nums">(acc)</dd>
                    </div>
                    if let Some(cleaning) = cleaning {
                        <div class=(row)>
                            <dt>"Departure Cleaning Fee:"</dt>
                            <dd id="tot-cleaning" class="tabular-nums">(cleaning)</dd>
                        </div>
                    }
                    if let Some(addons_sub) = addons_subtotal {
                        <div class=(row)>
                            <dt>"Add-on Services Subtotal:"</dt>
                            <dd id="tot-addons" class="tabular-nums">(addons_sub)</dd>
                        </div>
                    }
                    if let Some((label, amount)) = early_bird {
                        <div class=(row)>
                            <dt>(label)</dt>
                            <dd id="tot-early-bird" class="tabular-nums">(amount)</dd>
                        </div>
                    }
                    if let Some((label, amount)) = promo {
                        <div class=(row)>
                            <dt>(label)</dt>
                            <dd id="tot-promo" class="tabular-nums">(amount)</dd>
                        </div>
                    }
                    <div class=(row)>
                        <dt>"Taxable Subtotal:"</dt>
                        <dd id="tot-taxable" class="tabular-nums">(taxable)</dd>
                    </div>
                    <div class=(row)>
                        <dt>(gct_label)</dt>
                        <dd id="tot-tax" class="tabular-nums">(tax)</dd>
                    </div>
                    if let Some(platform) = platform {
                        <div class=(row)>
                            <dt>"Platform & Service Fee:"</dt>
                            <dd id="tot-platform" class="tabular-nums">(platform)</dd>
                        </div>
                    }
                    if let Some(deposit) = deposit {
                        <div class=(row)>
                            <dt>
                                "Security Damage Deposit: "
                                <span class="text-muted-foreground">"Held"</span>
                            </dt>
                            <dd id="tot-deposit" class="tabular-nums">(deposit)</dd>
                        </div>
                    }
                    <div
                        class=(class!("border-t border-border pt-2 font-semibold", row))
                    >
                        <dt>"Total Amount Paid:"</dt>
                        <dd id="tot-total" class="tabular-nums">(total)</dd>
                    </div>
                    if let Some(prev) = previously_paid {
                        <div class=(row)>
                            <dt>"Amount Previously Paid:"</dt>
                            <dd class="tabular-nums">(prev)</dd>
                        </div>
                        if let Some((label, amount)) = balance {
                            <div class=(row)>
                                <dt>(label)</dt>
                                <dd class="tabular-nums">(amount)</dd>
                            </div>
                        }
                    }
                    if let Some(pct) = refund_pct {
                        <div class=(row)>
                            <dt>"Refund Schedule:"</dt>
                            <dd>(pct)</dd>
                        </div>
                        if let Some(retained) = retained {
                            <div class=(row)>
                                <dt>"Amount Retained by Host:"</dt>
                                <dd class="tabular-nums">(retained)</dd>
                            </div>
                        }
                    }
                </dl>
            </section>

            <footer class="border-t border-border pt-4 text-xs text-muted-foreground">
                <p>"Our Places Jamaica Limited • Registered in Jamaica"</p>
                <p>
                    "Questions regarding this tax document? Contact concierge@ourplaces.io"
                </p>
            </footer>
        </article>
    })
}

/// A tax document for one of the guest's bookings. Signed-out visitors and
/// other guests get a 404 (as in the legacy portal), never a hint that the
/// document exists.
#[page("/{locale}/bookings/{id}/documents/{number}")]
pub async fn document_page(cx: &Cx) -> Result<impl View> {
    let id = parse_booking_id(id(cx))?;
    let number = number(cx).to_string();
    let guest = require_guest(cx).await.map_err(|_| not_found())?;
    owned_booking(cx, &guest, id).await?;
    let token = service_token(cx, &guest)?;
    let doc = get_api_client(cx)
        .get_booking_document_by_number(id, &number, Some(&token))
        .await
        .map_err(|_| not_found())?;
    Ok(view! {
        <div class="mx-auto max-w-4xl space-y-6">
            <div class="no-print flex items-center justify-between">
                <a href=(path(cx, "/bookings")) class="text-sm">(t!(doc_back))</a>
                <button
                    type="button"
                    data-print=""
                    class="h-10 rounded-full bg-primary px-4 text-sm font-medium text-primary-foreground"
                >
                    (t!(doc_print))
                </button>
            </div>
            <p class="no-print text-xs text-muted-foreground">(t!(doc_english_notice))</p>
            guest_tax_document_view(doc: doc)
        </div>
    })
}

#[cfg(test)]
mod document_addons_tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use common::tax_document::{InvoiceLineItem, TaxDocumentType};
    use rust_decimal_macros::dec;
    use topcoat::view::ViewExt;
    use uuid::Uuid;

    fn document_fixture() -> TaxDocumentResponse {
        let now = DateTime::<Utc>::from_timestamp(1_700_000_000, 0).unwrap_or_default();
        TaxDocumentResponse {
            early_bird_percent: None,
            early_bird_discount: rust_decimal::Decimal::ZERO,
            id: Uuid::from_u128(1),
            document_type: TaxDocumentType::PaymentReceipt,
            document_number: "REC-2030-OP123".to_string(),
            revision: 1,
            status: TaxDocumentStatus::Issued,
            supersedes_id: None,
            booking_id: Uuid::from_u128(2),
            booking_history_id: None,
            recipient_id: Uuid::from_u128(3),
            listing_id: Uuid::from_u128(4),
            issue_date: now,
            supplier_name: "Our Places Jamaica Limited".to_string(),
            supplier_address: "Kingston, Jamaica".to_string(),
            supplier_trn: "123-456-789".to_string(),
            recipient_name: "Ada Lovelace".to_string(),
            recipient_email: "ada@example.com".to_string(),
            recipient_company_name: None,
            recipient_trn: None,
            currency: "USD".to_string(),
            exchange_rate: Decimal::ONE,
            jmd_exchange_rate: dec!(158.5000),
            accommodation_net: dec!(600.00),
            cleaning_fee: dec!(50.00),
            addons_subtotal: dec!(200.00),
            taxable_amount: dec!(850.00),
            tax_rate: dec!(0.15),
            tax_amount: dec!(127.50),
            platform_fee: dec!(30.00),
            damage_deposit: Decimal::ZERO,
            total_amount: dec!(1007.50),
            amount_previously_paid: None,
            balance_due: None,
            refund_pct: None,
            retained_amount: None,
            jmd_tax_amount: dec!(20208.75),
            jmd_total_amount: dec!(159688.75),
            line_items: vec![
                InvoiceLineItem {
                    description: "Accommodation (3 nights)".to_string(),
                    quantity: 3,
                    unit_price: dec!(200.00),
                    tax_category: InvoiceTaxCategory::Gct,
                    tax_rate: dec!(0.15),
                    tax_amount: dec!(90.00),
                    total_amount: dec!(690.00),
                    kind: InvoiceLineKind::Stay,
                    listing_addon_id: None,
                },
                InvoiceLineItem {
                    description: "Private <Chef>".to_string(),
                    quantity: 1,
                    unit_price: dec!(200.00),
                    tax_category: InvoiceTaxCategory::Gct,
                    tax_rate: dec!(0.15),
                    tax_amount: dec!(30.00),
                    total_amount: dec!(230.00),
                    kind: InvoiceLineKind::Addon,
                    listing_addon_id: Some(Uuid::from_u128(5)),
                },
            ],
            promo_code: None,
            promo_discount: Decimal::ZERO,
            created_at: now,
        }
    }

    /// FR-14: the document body is byte-identical whatever the language.
    #[tokio::test]
    async fn the_tax_document_is_english_in_every_language()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let mut renders = Vec::new();
        for code in ["en", "es", "fr"] {
            let cx = &crate::l10n::test_cx(code);
            let doc = document_fixture();
            renders.push(
                view! { guest_tax_document_view(doc: doc) }
                    .first()
                    .await
                    .map_err(|e| format!("render failed: {e}"))?
                    .render(cx),
            );
        }
        assert!(
            renders[0].contains(r#"<article lang="en""#),
            "{}",
            renders[0]
        );
        assert_eq!(renders[0], renders[1]);
        assert_eq!(renders[0], renders[2]);
        Ok(())
    }

    /// Under `/fr` the page chrome is French and the document is the English
    /// render, untouched.
    #[tokio::test]
    async fn the_document_page_has_french_chrome_and_an_english_document()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        use crate::l10n_tests::{SESSION_TOKEN, no_redirects, serve_with, sign_in};
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let (base, api) = serve_with(|router| router.page(super::document_page)).await?;
        let user_id = sign_in(&api, Some("fr")).await;
        let mut stay = crate::pages::bookings::test_booking("confirmed");
        stay.guest_id = user_id;
        let id = stay.id;
        let doc = document_fixture();
        let number = doc.document_number.clone();
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/bookings/{id}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(&stay))
            .mount(&api)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/bookings/{id}/documents/{number}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(&doc))
            .mount(&api)
            .await;
        let page = no_redirects()?
            .get(format!("{base}/fr/bookings/{id}/documents/{number}"))
            .header("cookie", format!("__Host-op_guest_session={SESSION_TOKEN}"))
            .send()
            .await?
            .text()
            .await?;
        assert!(page.contains("Imprimer / Télécharger le PDF"), "{page}");
        assert!(page.contains(r#"href="/fr/bookings""#), "{page}");
        let english = {
            let cx = &crate::l10n::test_cx("en");
            view! { guest_tax_document_view(doc: document_fixture()) }
                .first()
                .await
                .map_err(|e| format!("render failed: {e}"))?
                .render(cx)
        };
        assert!(
            page.contains(&english),
            "document body differs from the en render"
        );
        Ok(())
    }

    #[tokio::test]
    async fn tax_document_renders_addon_lines_and_addons_subtotal()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let doc = document_fixture();

        let cx = &crate::l10n::test_cx("en");
        let html = view! { guest_tax_document_view(doc: doc) }
            .first()
            .await
            .map_err(|e| format!("render failed: {e}"))?
            .render(cx);

        assert!(html.contains(r#"data-line-kind="addon""#), "{html}");
        assert!(html.contains("Private &lt;Chef&gt;"), "{html}");
        assert!(!html.contains("Private <Chef>"), "{html}");
        assert!(html.contains("Add-on"), "{html}");
        assert!(html.contains(r#"id="tot-addons""#), "{html}");
        assert!(html.contains("$200.00"), "{html}");
        assert!(html.contains(r#"id="tax-doc-addons-summary""#), "{html}");
        Ok(())
    }

    #[tokio::test]
    async fn the_early_bird_line_shows_only_with_a_discount()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let cx = &crate::l10n::test_cx("en");
        let mut doc = document_fixture();
        doc.early_bird_percent = Some(Decimal::new(10, 0));
        doc.early_bird_discount = Decimal::new(9000, 2);
        let html = view! { guest_tax_document_view(doc: doc) }
            .first()
            .await
            .map_err(|e| format!("render failed: {e}"))?
            .render(cx);
        assert!(html.contains(r#"id="tot-early-bird""#), "{html}");
        assert!(
            html.contains("Includes early-bird discount (10%):"),
            "{html}"
        );
        assert!(html.contains("-$90.00"), "{html}");

        let html = view! { guest_tax_document_view(doc: document_fixture()) }
            .first()
            .await
            .map_err(|e| format!("render failed: {e}"))?
            .render(cx);
        assert!(!html.contains("tot-early-bird"), "{html}");
        Ok(())
    }
}
