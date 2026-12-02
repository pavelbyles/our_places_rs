# Intent: Add-on Services on Listings

## Metadata
- **Author**: Originator (via GitHub Issue #104)
- **Date**: 2026-12-02
- **Status**: Confirmed
- **Target Area**: Fullstack (`common`, `db_core`, `app_api/listing_api`, `app_api/booking_api`, `common/src/app_client`, `web_client`, `web_ui_guest`, `web_ui_admin`)

---

## 1. Problem Statement & Motivation
Add-on services — such as airport transfers, private chef dinners, guided excursions, grocery pre-stocking, and extra housekeeping — are a core revenue driver and guest expectation for luxury Jamaican villa rentals. Today, the platform only prices the stay, extra-guest fees, cleaning fee, and refundable damage deposit. Any ancillary service has to be discussed over messages, priced manually, and billed outside the checkout and payout system.

Because add-ons affect what the guest pays, statutory GCT tax (where applicable), currency conversion, host payouts, cancellation refunds, and post-booking reservation changes, they cannot be bolted on as free-text notes. They must be first-class, priced line items flowing consistently through listing pages, checkout quotes, booking records, Request-to-Book quotes, emails, tax documents, and the host payout ledger.

---

## 2. Proposed Outcome (The Vision)
1. **Admin-managed add-on catalogue**: Administrators manage a database-backed catalogue of predefined add-on types (seeded with airport transfer, private chef, excursions, grocery pre-stocking, housekeeping/extra cleaning, and others) rather than hardcoded lists. Each catalogue type defines defaults such as name, slug, description, default pricing unit, and default taxability (`is_taxable`).
2. **Host-configured listing add-ons**:
   - Hosts enable predefined catalogue add-ons on any of their listings and set their own price (in the listing's currency), description, taxability override (if applicable), and structured booking options (min/max quantity, whether a service date is requested, and an optional guest note prompt such as flight number or dietary needs).
   - Hosts can also create **custom add-ons** scoped to a specific listing (name, description, pricing unit, price, taxability, and the same structured booking options).
3. **Flexible pricing units**: Support six pricing units:
   - `per_stay` (flat fee × quantity)
   - `per_night` (unit price × nights × quantity)
   - `per_person` (unit price × guests × quantity)
   - `per_person_per_night` (unit price × guests × nights × quantity)
   - `per_trip` (unit price × quantity, e.g., 1 = one-way, 2 = round-trip)
   - `quote_on_request` (no fixed upfront price; requires host quote)
4. **Guest discovery & checkout selection**:
   - Listing detail pages display available add-ons with their pricing unit, price (converted to the guest's display currency), and description.
   - At checkout, guests select desired add-ons with quantity, service date (where configured), and optional notes.
   - Selecting any `quote_on_request` add-on routes checkout into the existing **Request-to-Book** flow (`booking_request`) so the host quotes the add-on(s) before the guest pays.
5. **End-to-end financial integration**:
   - Priced add-ons appear in the checkout price breakdown, GCT tax calculation (for taxable add-ons), currency conversion (using the booking's locked exchange rate), immutable booking snapshots, confirmation emails, statutory tax documents, and the host payout ledger (subject to host commission).
   - Add-ons are excluded from promo code discounts and the 5% guest platform fee.
6. **Post-booking modifications**: Guests can add or remove add-ons after booking through the existing bilateral **reservation change request** flow (`reservation_changes`).
7. **Unified cancellation semantics**: Cancellation follows the stay. Add-ons have no independent cancellation rules — when a booking is cancelled (by guest or host), each add-on is refunded by the exact same percentage as the stay under the listing's `cancellation_policy`, and cancellation quotes/refunds itemize one line per add-on before confirmation.

---

## 3. Scope Boundaries

### In Scope (MVP)
- **Database schema** (single new timestamped migration in `db_core/migrations/`):
  - Admin-managed `addon_catalogue` table (seeded with initial types: airport transfer, private chef, excursions, grocery pre-stocking, housekeeping/extra cleaning, etc.) with active/deactivated status and default `is_taxable` flag.
  - Per-listing `listing_addon` table supporting both catalogue-linked add-ons and host-created custom add-ons, storing price in `listing.currency`, pricing unit, description, `is_taxable`, active status, and structured booking controls (`min_quantity`, `max_quantity`, `date_mode`, `note_prompt`).
  - Immutable booking snapshot table `booking_addon` (and snapshot propagation into `booking_history`) capturing add-on name, pricing unit, unit price in listing currency and payment currency, quantity, service date, guest note, `is_taxable`, line subtotal, and line tax at hold/confirmation time.
  - Extension of `booking_request` (Request-to-Book) and `reservation_change_request` snapshots to carry selected add-ons and host-quoted add-on prices.
- **Pricing & cancellation engine (`common`)**:
  - Pure `rust_decimal::Decimal` add-on line pricing module supporting all 6 pricing units and quantity/nights/guests calculation.
  - Integration into `BookingCalculator` (`common/src/pricing.rs`) so add-on subtotals and taxable add-on amounts flow into GCT tax and `total_price`, while keeping promo discounts and the 5% guest platform fee unaffected by add-ons.
  - Extension of `common/src/cancellation.rs` to refund each add-on by the stay's refund percentage and emit one itemized refund line per add-on.
  - Extension of `common/src/payout.rs` and `common/src/csv.rs` so host gross includes add-ons (converted at `host_exchange_rate`) and host commission (`commission_pct`) applies to the combined gross.
- **Backend APIs**:
  - `listing_api`: Admin CRUD/deactivation for `addon_catalogue`; host/admin CRUD/enable/disable for `listing_addon` (enforcing host ownership on `listing.user_id`); inclusion of active listing add-ons on listing detail responses.
  - `booking_api`:
    - Checkout quote (`POST /bookings/quote` or equivalent) and booking hold (`bookings.rs`) accepting selected add-ons, validating against `listing_addon` constraints, converting via the booking's locked exchange rate, and rejecting instant holds that include unquoted `quote_on_request` add-ons.
    - Request-to-Book (`booking_requests.rs`) accepting add-on selections (including `quote_on_request`) and allowing hosts to quote them before conversion into a booking hold.
    - Reservation changes (`reservation_changes.rs`) allowing guests to add or remove add-ons post-booking with full price/tax/payout delta quoting and settlement.
    - Cancellation quote & execution returning itemized per-add-on refund lines and updating retained host payouts accordingly.
    - Confirmation, update, and cancellation email payloads (`notifications.rs`, `common/src/email.rs`) and statutory tax documents (`db_core/src/tax_document.rs`) itemizing selected add-ons.
- **Portals (`web_ui_admin`, `web_ui_guest`, `web_client`)**:
  - Admin portal: Catalogue management page (admin only); listing add-ons configuration panel on listing edit pages (hosts for own listings, admins for any); add-on columns/lines on booking detail, Request-to-Book quoting UI, reservation change review, and payout ledger views.
  - Guest portal: Available add-ons section on `listing_detail.rs`; interactive add-on selector (quantity, service date, guest note) on `checkout.rs` with live server-priced quote updates and automatic routing to Request-to-Book when a `quote_on_request` add-on is chosen; add/remove add-ons in `booking_change.rs`; itemized add-ons on booking detail, cancellation confirmation preview, and tax document views.
- **Contracts & verification**: Updates to `openapi.yaml`, `openapi-prod.yaml`, `.sqlx/` offline metadata, `docs/ARCHITECTURE.md` §4.2 (pricing order), unit/integration tests, and Playwright E2E coverage.

### Out of Scope / Non-Goals
- **Selectable sub-variants / pricing tiers** within a single add-on (e.g., "Sedan $80 vs. Van $140"); hosts can model distinct tiers as separate custom add-ons in MVP.
- **Per-add-on independent currencies**; all add-ons on a listing are priced in `listing.currency`.
- **Per-add-on cancellation policies** or partial add-on cancellation independent of the reservation change request flow.
- **Promo code discounts or guest platform fee (5%) applied to add-ons**.
- **Third-party vendor dispatch, inventory/calendar capacity limits, or external supplier payouts** (e.g., paying a chef or driver directly from the platform).
- **Hard-deleting catalogue types or listing add-ons** that have been referenced by historical bookings (soft-deactivate only; snapshots remain immutable).
- **Retroactively modifying existing bookings, tax documents, or payout ledger rows**.

---

## 4. Affected Systems & Stakeholders
- **User Personas**:
  - **Guest**: Discovers available add-ons on a listing, selects them at checkout (or submits a Request-to-Book for quoted services), sees itemized pricing/tax/refunds, and can add or remove add-ons after booking.
  - **Host**: Enables predefined catalogue add-ons or creates custom add-ons on their own listings, sets prices/descriptions/options, quotes `quote_on_request` add-ons in Request-to-Book, reviews post-booking add-on changes, and sees add-on revenue in their payout ledger.
  - **Admin**: Manages the global add-on catalogue, can manage add-ons on any listing, and audits bookings, tax documents, and payouts.
- **System Components**:

  | Component | Change |
  |---|---|
  | `common/src/pricing.rs` & new `common/src/addon.rs` | Pricing unit enum, add-on line math, `BookingCalculator` integration, pure unit tests |
  | `common/src/cancellation.rs` | Per-add-on refund line calculation following stay refund percentage |
  | `common/src/payout.rs`, `common/src/csv.rs`, `common/src/email.rs`, `common/src/tax_document.rs` | Add-on totals/itemization in payout DTOs, CSV export, email templates, and tax document models |
  | `common/src/booking_request.rs` & `common/src/app_client/` | Request-to-Book add-on DTOs and typed API client methods |
  | `db_core/migrations/` | New timestamped migration for `addon_catalogue`, `listing_addon`, `booking_addon`, and request/change/history snapshot columns |
  | `db_core/src/` | New `addon.rs` repo; updates to `booking/hold.rs`, `booking/update.rs`, `booking/history.rs`, `booking_request/`, `reservation_change.rs`, `tax_document.rs`, `payout_ledger.rs`, `models.rs` |
  | `app_api/listing_api` | Catalogue management endpoints (admin) and listing add-on CRUD endpoints (host/admin) + listing detail hydration |
  | `app_api/booking_api` | Quote, hold, Request-to-Book, reservation change, cancellation, ledger, document, and email notification handlers |
  | `web_client` | Client wrappers for catalogue, listing add-ons, checkout quotes, and change requests |
  | `web_ui_guest` | `listing_detail.rs`, `checkout.rs`, `requests.rs`, `bookings.rs`, `booking_change.rs`, `documents.rs` |
  | `web_ui_admin` | New catalogue page, listing add-on editor, `requests.rs`, `bookings/`, `payouts.rs` |

---

## 5. Constraints & Non-Negotiable Invariants
- **Domain & Financial Invariants**:
  - **Decimal-only math**: `rust_decimal::Decimal` everywhere (unit prices, totals, taxes, FX conversion, refunds, payouts). Zero `f32`/`f64`.
  - **Pricing order**:
    1. Stay subtotal (seasonal nights + extra-guest fees) → weekly/monthly discount → promo discount → `discounted_subtotal` & `cleaning_net`.
    2. Add-ons subtotal (`addons_subtotal = Σ line_total`, split into `taxable_addons_subtotal` and `non_taxable_addons_subtotal`), converted from `listing.currency` using the booking's locked exchange rate.
    3. Statutory tax (GCT): `(discounted_subtotal + cleaning_net + taxable_addons_subtotal) × tax_rate`.
    4. Guest platform fee: `5% × discounted_subtotal` (add-ons excluded).
    5. Final `total_price`: `discounted_subtotal + cleaning_net + addons_subtotal + tax_value + platform_fee + damage_deposit`.
  - **Host payout gross**: `(accommodation_net + cleaning_net + addons_subtotal) × host_exchange_rate`. Host commission (`commission_pct`) applies to this combined gross.
  - **Immutable snapshots**: Each selected add-on's name, pricing unit, unit price (listing & payment currency), quantity, date, note, `is_taxable`, line subtotal, and line tax are snapshotted on the booking at hold/conversion time. Later host edits or deactivation of `listing_addon` or `addon_catalogue` never alter existing bookings, tax documents, or payout ledger rows.
  - **Single locked exchange rate**: Add-on prices in `listing.currency` are converted using the exact exchange rate locked on the booking (no secondary FX lookup or fallback `1.0` rate).
  - **Cancellation parity**: Add-ons are refunded at the exact same percentage as the stay (`accommodation_refund_pct` under `cancellation_policy`, or 100% on host cancellation). Tax on refunded taxable add-ons is refunded proportionally. Retained host payout on partial cancellation includes the retained share of both accommodation and add-ons.
  - **No silent price drift**: Quote and hold share the same validation and pricing logic. If a listing add-on is deactivated or its price changes between quote and hold, the hold must either fail with a typed error or re-price explicitly rather than silently charging a different amount.
  - **History & auditability**: All booking state transitions and reservation changes continue recording snapshots in `booking_history`, including add-on totals/line items.
- **Concurrency & Data Integrity**:
  - Booking holds and reservation change approvals continue acquiring PostgreSQL row-level locks (`SELECT ... FOR UPDATE`) in deterministic lock order.
  - Foreign keys from `booking_addon` to `listing_addon` / `addon_catalogue` must not break history (`ON DELETE SET NULL` on optional reference IDs while preserving full snapshot columns, or `ON DELETE RESTRICT` with soft-deactivation).
- **Performance Budgets**:
  - Cloud Run cold start budget unchanged: $< 300\text{ms}$ p50, $< 1\text{s}$ p95 ($0.25\text{ vCPU}$, $256\text{MB RAM}$).
  - Listing add-on lookups use indexed queries by `listing_id` with no N+1 queries on listing detail or checkout.
- **Security & Compliance**:
  - Strict role & ownership enforcement: only admins can mutate `addon_catalogue`; hosts can only create/edit/toggle `listing_addon` rows for listings where `listing.user_id == claims.sub` (otherwise `403`).
  - Guest note inputs are length-bounded and escaped cleanly in Topcoat SSR templates and email templates (no XSS / HTML injection).
  - Full compliance with `CONSTRAINTS.md` (zero `.unwrap()`/`.expect()` in production crates, `///` doc comments on all new public items, zero suppression pragmas, immutable migrations, synchronized `.sqlx/` metadata).

---

## 6. Success Metrics & Signals
- **Leading Indicators (Automated Verification)**:
  - Pure unit tests in `common` covering all 6 pricing units, `is_taxable` true/false GCT math, exclusion from promo codes and 5% guest platform fee, currency conversion rounding, host payout gross + commission, and per-add-on cancellation refund lines across all 5 cancellation policies.
  - Integration tests in `db_core` and `booking_api` verifying: immutable booking snapshots surviving subsequent host price edits; instant checkout rejecting unquoted `quote_on_request` add-ons and Request-to-Book accepting + quoting them; post-booking add/remove via `reservation_changes`; and itemized add-ons in `tax_document`, `host_payout_ledger`, and email outbox payloads.
  - Authorization tests verifying hosts cannot manage `addon_catalogue` or edit another host's `listing_addon` rows (`403`).
  - Playwright E2E tests covering admin catalogue management, host listing add-on setup, guest checkout with fixed and quote-on-request add-ons, cancellation preview, and post-booking change request.
- **Lagging Indicators (Post-Launch)**:
  - Attach rate of add-on services across confirmed bookings and incremental gross booking value per stay.
  - Reduction in manual off-platform add-on invoicing/messaging overhead for hosts.

---

## 7. Open Questions & Policy Concerns (Resolved)
- [x] **Quote-on-request on `Instant`-only listings**: Allow Request-to-Book when a `quote_on_request` add-on is selected, even on `Instant`-only listings (bypassing `BookingMode::allows_request()` for that request).
- [x] **Host quoting granularity in Request-to-Book**: In `booking_request`, the host quotes each `quote_on_request` add-on line individually alongside the stay price (preserving per-add-on line snapshots for tax, emails, and cancellation), and may decline/omit individual requested add-ons while quoting the stay.
- [x] **Post-booking `quote_on_request` add-ons in reservation changes**: `reservation_changes` supports requesting `quote_on_request` add-ons post-booking by adding a host-quote step before guest settlement.
- [x] **Recomputing quantity-dependent add-ons on stay changes**: When a reservation change alters check-in/check-out dates or guest count (without explicitly editing add-ons), existing `per_night`, `per_person`, and `per_person_per_night` add-ons automatically recompute their line total from the snapshotted unit price and new nights/guests.
- [x] **Service date validation bounds**: For add-ons with a service date, `service_date` is constrained strictly to `[check_in, check_out]` (inclusive, allowing check-in/check-out day transfers).
- [x] **Taxability override authority**: Catalogue-backed add-ons inherit `is_taxable` from `addon_catalogue`; `is_taxable` is host-configurable only on host-created custom add-ons.
