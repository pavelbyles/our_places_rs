# Spec 104: Add-on Services on Listings

> **Engineering Review Status**: LOCKED
> **Review Date**: 2026-12-02
> **Review Panel**: Lead Architect, Edge Case Analyst, Security Reviewer, DB Guardian, QA Strategist

## Overview
Add-on services (airport transfers, private chefs, guided excursions, grocery pre-stocking, extra housekeeping, and host-defined custom services) are first-class, `rust_decimal::Decimal`-priced line items on listings. They flow end-to-end through listing discovery, checkout quotes, instant holds, Request-to-Book (`booking_request`) quoting, post-booking reservation changes (`reservation_change_request`), statutory GCT tax, single-rate FX conversion, cancellation refunds, transactional emails, statutory tax documents, and the host payout ledger.

**Target Personas**:
- **Guest**: Discovers add-ons on listing pages, selects quantities/dates/notes at checkout (routing into Request-to-Book if any `quote_on_request` add-on is chosen), views itemized quotes/refunds/tax documents, and adds/removes add-ons post-booking.
- **Host**: Enables admin-managed catalogue add-ons or creates custom add-ons on their own listings, quotes `quote_on_request` add-ons individually in Request-to-Book and reservation changes, and earns payout revenue (net of `commission_pct`).
- **Admin**: Manages the global `addon_catalogue` (create, edit, soft-deactivate), can manage add-ons on any listing, and audits bookings, tax documents, and payouts.

---

## Requirements

### Functional Requirements
1. **Admin-Managed Add-on Catalogue (`addon_catalogue`)**:
   - Database-backed catalogue seeded via migration with initial types (`airport_transfer`, `private_chef`, `excursions`, `grocery_pre_stocking`, `extra_housekeeping`).
   - Each entry defines `id`, `slug` (unique), `name`, `description`, `default_pricing_unit`, `default_is_taxable`, `is_active`, `sort_order`, `created_at`, `updated_at`.
   - Admins can create, update, and soft-deactivate (`is_active = false`) catalogue entries; hard deletion is disallowed once referenced by any `listing_addon` or `booking_addon`.
2. **Host-Configured Listing Add-ons (`listing_addon`)**:
   - Hosts (for listings where `listing.user_id == claims.sub`) and admins (for any listing) can enable catalogue-backed add-ons or create custom add-ons (`catalogue_id IS NULL`) scoped to a listing.
   - Six pricing units (`addon_pricing_unit` enum):
     - `per_stay`: `unit_price * quantity`
     - `per_night`: `unit_price * nights * quantity`
     - `per_person`: `unit_price * guests * quantity`
     - `per_person_per_night`: `unit_price * guests * nights * quantity`
     - `per_trip`: `unit_price * quantity`
     - `quote_on_request`: no upfront fixed price (`unit_price` nullable/`None`); requires host quote.
   - All fixed-price add-ons are priced in `listing.base_currency`.
   - Structured booking controls: `min_quantity` (>= 1), `max_quantity` (>= `min_quantity`), `date_mode` (`none`, `optional`, `required`), and optional `note_prompt` (e.g., `"Flight number & arrival time"`).
   - **Taxability authority**: Catalogue-backed add-ons inherit `is_taxable` from `addon_catalogue` (host cannot override); custom add-ons allow the host/admin to set `is_taxable`.
3. **Guest Discovery & Checkout**:
   - Listing detail page displays active `listing_addon` items with pricing unit label, price converted to guest display currency (or `"Quote on request"`), description, and booking controls.
   - Checkout (`checkout.rs`) allows selecting add-ons with `quantity`, `service_date` (when `date_mode != 'none'`), and `guest_note` (max 500 chars), updating the server-side quote live.
   - Instant booking holds (`POST /api/v1/bookings`) reject any unquoted `quote_on_request` add-on with `400 ADDON_QUOTE_REQUIRED`.
   - Selecting any `quote_on_request` add-on routes checkout into **Request-to-Book** (`POST /api/v1/booking-requests`), **even when `listing.booking_mode` is `Instant`** (bypassing `BookingMode::allows_request()` for requests carrying a `quote_on_request` add-on).
4. **Pricing, Tax, FX & Payout Math**:
   - **Pricing & FX rounding reconciliation**:
     - `line_subtotal = round_currency(unit_price_listing * multiplier * exchange_rate)`.
     - `addons_subtotal = Σ line_subtotal`; `taxable_addons_subtotal = Σ (taxable line_subtotal)`.
     - Statutory tax (GCT 15%): `total_tax = round_currency((discounted_subtotal + cleaning_net + taxable_addons_subtotal) * tax_rate)`. Per-line `line_tax` is `round_currency(line_subtotal * tax_rate)` for taxable lines (`0` otherwise), with any 1-cent rounding remainder vs. `total_tax - stay_and_cleaning_tax` deterministically allocated to the last taxable add-on line so `Σ line_tax` reconciles exactly with `booking` and `tax_document`.
     - Guest platform fee: `5% * discounted_subtotal` (**add-ons excluded**).
     - Promo discounts & `min_booking_value` checks: **add-ons excluded**.
     - Final `total_price`: `discounted_subtotal + cleaning_net + addons_subtotal + total_tax + platform_fee + damage_deposit`.
   - **Host Payout (`host_gross`)**: `round((accommodation_net + cleaning_net + addons_subtotal) * host_exchange_rate)`; `commission = round(gross * commission_pct)`; `net = max(0, gross - commission)`.
5. **Request-to-Book (`booking_request`) Quoting**:
   - Guests can attach selected add-ons (fixed-price and `quote_on_request`) to a `booking_request`.
   - Hosts quote each `quote_on_request` add-on line individually alongside the stay price, and may decline/omit individual requested add-ons while still quoting the stay.
   - Converting an accepted/quoted request into a booking hold snapshots all included add-ons into `booking_addon` at the locked `exchange_rate`.
6. **Post-Booking Reservation Changes (`reservation_change_request`)**:
   - Guests can add or remove add-ons post-booking via `reservation_changes`.
   - **Fixed-price add-on changes**: Follow the existing 2-step bilateral flow (guest requests with quoted delta → host approves/declines → immediate settlement & `booking_addon` update).
   - **`quote_on_request` add-on changes**: Support a 3-step flow (`pending_host_quote` → `quoted_pending_guest` → `approved`/settled) where the host enters per-line prices (`unit_price >= 0`) with a `quote_expires_at` window (48h, capped at `check_in`) before the guest confirms and settles. Only one active pre-approval change request (`pending`, `pending_host_quote`, `quoted_pending_guest`) is permitted per booking at a time, and any active change request is auto-cancelled if the booking is cancelled.
   - **Stay-change recomputation**: When a reservation change alters `check_in`/`check_out` or `guests` without explicitly editing add-ons, existing `per_night`, `per_person`, and `per_person_per_night` add-ons automatically recompute their line totals from their snapshotted `unit_price` and new nights/guests.
7. **Unified Cancellation Semantics**:
   - Add-ons have no independent cancellation policies; on guest or host cancellation, each `booking_addon` is refunded at the exact same percentage as the stay (`accommodation_refund_pct`, or 100% on host cancellation).
   - Tax on refunded taxable add-ons is refunded proportionally.
   - Cancellation quote & confirmation responses itemize one refund line per add-on.
   - Retained host payout on partial cancellation includes the retained share of both accommodation and add-ons.
8. **Immutable Snapshots, Documents & Notifications**:
   - `booking_addon` snapshots `name`, `pricing_unit`, `unit_price_listing`, `unit_price_payment`, `quantity`, `service_date`, `guest_note`, `is_taxable`, `line_subtotal`, `line_tax` at hold/conversion time.
   - `booking_history` captures add-on snapshots on every state transition and reservation change.
   - Confirmation, update, and cancellation emails (`email_outbox`) and statutory tax documents (`tax_document`) itemize add-ons.

### Exclusions / Non-Goals
- Selectable sub-variants or pricing tiers within a single add-on (hosts model distinct tiers as separate custom add-ons).
- Per-add-on currencies independent of `listing.base_currency`.
- Per-add-on cancellation policies or partial add-on cancellation outside `reservation_changes`.
- Applying promo codes or the 5% guest platform fee to add-ons.
- Third-party vendor dispatch, capacity/inventory limits, or external supplier payouts.
- Hard-deleting `addon_catalogue` or `listing_addon` rows referenced by historical bookings.
- Retroactively modifying existing bookings, tax documents, or payout ledger rows.

---

## Edge Cases & Failure States
- **Price/status drift between quote and hold**: `SelectedAddonInput` includes `expected_unit_price: Option<Decimal>` and `expected_is_taxable: Option<bool>`. Inside `create_booking`, after locking `listing`, `listing_addon` rows are validated; if an add-on is inactive/missing (`400 ADDON_UNAVAILABLE`) or its `unit_price`/`is_taxable` differs from the client's quoted expectations (`409 ADDON_CHANGED`), the hold fails rather than silently charging a different price.
- **Duplicate `listing_addon_id` & numeric overflow**: Duplicate `listing_addon_id` entries in `addons: Vec<SelectedAddonInput>` are rejected with `400 DUPLICATE_ADDON` (preventing `max_quantity` bypass). `Decimal` multiplication overflow maps to `400 ADDON_AMOUNT_OVERFLOW` rather than a `500` DB error.
- **`BookingMode::Instant` bypass validation**: `POST /api/v1/booking-requests` validates inside the transaction that every `quote_on_request` `listing_addon_id` belongs to `listing_id` and has `is_active = true` *before* bypassing `BookingMode::allows_request()`.
- **Unquoted `quote_on_request` on instant hold**: Rejected with `400 ADDON_QUOTE_REQUIRED`.
- **Service date bounds**: `service_date` is required when `date_mode == 'required'`, forbidden when `date_mode == 'none'`, and whenever present must satisfy `check_in <= service_date <= check_out` (else `400 INVALID_ADDON_SERVICE_DATE`). On a reservation change that shrinks `[check_in, check_out]`, `addons_delta` supports updating `service_date` on an existing `booking_addon` (or removing/re-adding it); submitting a stay-shrinking change with an out-of-range `service_date` returns `400 INVALID_ADDON_SERVICE_DATE`.
- **Quantity, price & text bounds**: `quantity < min_quantity || quantity > max_quantity` fails with `400 INVALID_ADDON_QUANTITY`. Negative `unit_price` (`< 0`) on `listing_addon` or host-submitted `quote_on_request` quotes fails with `400 INVALID_ADDON_PRICE`. `guest_note` > 500 chars fails with `400 INVALID_ADDON_NOTE`; `listing_addon` is capped at 50 active items per listing, and `name` (<= 120 chars), `description` (<= 1000 chars), `note_prompt` (<= 200 chars), and `slug` (<= 80 chars) are bounded.
- **Catalogue deactivation**: Deactivating an `addon_catalogue` entry hides it from new `listing_addon` creation; existing `listing_addon` rows and `booking_addon` snapshots remain intact.
- **Concurrent reservation change / hold & lock hierarchy**: All mutations acquire `SELECT ... FOR UPDATE` in deterministic global lock order: `listing` → `booking` → `promo_code` → `reservation_change_request` → `booking_addon (ORDER BY id)` (and `listing` → `listing_addon (ORDER BY id)` in `listing_api`). Guest settlement of `quoted_pending_guest` change requests uses an atomic `WHERE status = 'quoted_pending_guest'` guard under lock to prevent double-settlement.
- **Missing FX pair**: No fallback `1.0` rate; missing `listing.base_currency → payment_currency` returns `422 FX_RATE_UNAVAILABLE`.

---

## Technical Implementation

### Data Models & Schema
- **Migration (`db_core/migrations/<timestamp>_listing_addons.sql`)**:
  - `CREATE TYPE addon_pricing_unit AS ENUM ('per_stay', 'per_night', 'per_person', 'per_person_per_night', 'per_trip', 'quote_on_request');`
  - `CREATE TYPE addon_date_mode AS ENUM ('none', 'optional', 'required');`
  - `addon_catalogue`: `id UUID PK`, `slug TEXT UNIQUE NOT NULL`, `name TEXT NOT NULL`, `description TEXT NOT NULL DEFAULT ''`, `default_pricing_unit addon_pricing_unit NOT NULL`, `default_is_taxable BOOLEAN NOT NULL DEFAULT true`, `is_active BOOLEAN NOT NULL DEFAULT true`, `sort_order INT NOT NULL DEFAULT 0`, `created_at TIMESTAMPTZ NOT NULL`, `updated_at TIMESTAMPTZ NOT NULL`. Seeded with 5 initial types.
  - `listing_addon`: `id UUID PK`, `listing_id UUID NOT NULL REFERENCES listing(id) ON DELETE CASCADE`, `catalogue_id UUID REFERENCES addon_catalogue(id) ON DELETE RESTRICT`, `name TEXT NOT NULL`, `description TEXT NOT NULL DEFAULT ''`, `pricing_unit addon_pricing_unit NOT NULL`, `unit_price NUMERIC(12,2)`, `is_taxable BOOLEAN NOT NULL`, `min_quantity INT NOT NULL DEFAULT 1`, `max_quantity INT NOT NULL DEFAULT 10`, `date_mode addon_date_mode NOT NULL DEFAULT 'none'`, `note_prompt TEXT`, `is_active BOOLEAN NOT NULL DEFAULT true`, `sort_order INT NOT NULL DEFAULT 0`, `created_at TIMESTAMPTZ NOT NULL`, `updated_at TIMESTAMPTZ NOT NULL`. Constraints: `CHECK ((pricing_unit = 'quote_on_request' AND unit_price IS NULL) OR (pricing_unit <> 'quote_on_request' AND unit_price IS NOT NULL AND unit_price >= 0))`, `CHECK (min_quantity >= 1 AND max_quantity >= min_quantity)`, `UNIQUE (listing_id, catalogue_id) WHERE catalogue_id IS NOT NULL`. Index on `(listing_id, is_active, sort_order)`.
  - `booking_addon`: `id UUID PK`, `booking_id UUID NOT NULL REFERENCES booking(id) ON DELETE CASCADE`, `listing_addon_id UUID REFERENCES listing_addon(id) ON DELETE RESTRICT`, `catalogue_id UUID REFERENCES addon_catalogue(id) ON DELETE RESTRICT`, `name TEXT NOT NULL`, `pricing_unit addon_pricing_unit NOT NULL`, `unit_price_listing NUMERIC(12,2) NOT NULL CHECK (unit_price_listing >= 0)`, `unit_price_payment NUMERIC(12,2) NOT NULL CHECK (unit_price_payment >= 0)`, `quantity INT NOT NULL CHECK (quantity >= 1)`, `nights INT NOT NULL CHECK (nights >= 0)`, `guests INT NOT NULL CHECK (guests >= 1)`, `service_date DATE`, `guest_note TEXT`, `is_taxable BOOLEAN NOT NULL`, `line_subtotal NUMERIC(12,2) NOT NULL CHECK (line_subtotal >= 0)`, `line_tax NUMERIC(12,2) NOT NULL CHECK (line_tax >= 0)`, `created_at TIMESTAMPTZ NOT NULL`. Index on `(booking_id)`.
  - `booking`: add `addons_subtotal NUMERIC(12,2) NOT NULL DEFAULT 0 CHECK (addons_subtotal >= 0)`, `taxable_addons_subtotal NUMERIC(12,2) NOT NULL DEFAULT 0 CHECK (taxable_addons_subtotal >= 0)`.
  - `booking_history`: add `addons_snapshot JSONB NOT NULL DEFAULT '[]'::jsonb`, `addons_subtotal NUMERIC(12,2) NOT NULL DEFAULT 0`. In `insert_hold`, `cancel_guest_holds`, `expire_stale_holds`, `transfer_booking_guest`, and `approve_change_request`, `booking_addon` rows must be inserted/updated *before* calling `record_booking_history` (or passed directly into it) so `addons_snapshot` is never empty when add-ons exist.
  - `booking_request`: store selected/quoted add-on snapshots (including `name`, `pricing_unit`, `unit_price_listing`, `is_taxable`) in `price_snapshot` (JSONB `StayPriceSnapshot`) and `requested_addons JSONB NOT NULL DEFAULT '[]'::jsonb`.
  - `reservation_change_request`: add `addons_delta JSONB NOT NULL DEFAULT '[]'::jsonb`, `requires_host_quote BOOLEAN NOT NULL DEFAULT false`, `quote_expires_at TIMESTAMPTZ`, and extend `reservation_change_status` enum with `'pending_host_quote'` and `'quoted_pending_guest'` (using `-- no-transaction` or a split migration before recreating the partial unique index `WHERE status IN ('pending', 'pending_host_quote', 'quoted_pending_guest')`, and updating `expire_past_due_change_requests` / `cancel_change_request`).
- **Domain (`common/`)**:
  - New `common/src/addon.rs`: `AddonPricingUnit`, `AddonDateMode`, `AddonCatalogueDto`, `ListingAddonDto`, `SelectedAddonInput`, `BookingAddonSnapshot`, `AddonLineCalculation`, and pure `Decimal` `calculate_addon_line(...)` supporting all 6 units.
  - `common/src/pricing.rs`: Extend `BookingCalculator` to accept `Vec<AddonLineCalculation>`, compute `addons_subtotal` & `taxable_addons_subtotal`, include `taxable_addons_subtotal` in GCT, exclude add-ons from promo & 5% `platform_fee`, and update `host_gross` to include `addons_subtotal`.
  - `common/src/cancellation.rs`: Extend refund calculation to emit `Vec<AddonRefundLine>` using `accommodation_refund_pct` (and proportional tax refund).
  - `common/src/payout.rs`, `common/src/csv.rs`, `common/src/email.rs`, `common/src/tax_document.rs`, `common/src/booking_request.rs`: Add add-on totals and itemized lines.
- **Data Access (`db_core/`)**:
  - New `db_core/src/addon.rs`: CRUD for `addon_catalogue` and `listing_addon`, `get_booking_addons`, `insert_booking_addons`.
  - Updates to `booking/hold.rs`, `booking/update.rs`, `booking/history.rs`, `booking_request/`, `reservation_change.rs`, `payout_ledger.rs`, `tax_document.rs`.

### API Endpoints
- **`listing_api`**:
  - `GET /api/v1/addon-catalogue` (authenticated host/admin; active catalogue items)
  - `POST /api/v1/admin/addon-catalogue`, `PATCH /api/v1/admin/addon-catalogue/{id}` (admin only; `403` otherwise)
  - `GET /api/v1/listings/{id}/addons` (public active add-ons; or all for listing manager)
  - `POST /api/v1/listings/{id}/addons`, `PATCH /api/v1/listings/{id}/addons/{addon_id}` (`require_listing_manager` — owner or admin; `403` otherwise; `PATCH` scopes query by `WHERE id = $1 AND listing_id = $2` to prevent cross-listing IDOR; enforces `is_taxable` inheritance when `catalogue_id.is_some()` and `unit_price >= 0` / nullability on unit switching).
  - Hydrate active `addons` on listing detail responses.
- **`booking_api`**:
  - `stay_pricing` quote endpoints (`public_listing_quote`, `preview_listing_quote`, `signed_in_quote`): accept optional `addons: Vec<SelectedAddonInput>` and return itemized add-on lines + updated breakdown.
  - `POST /api/v1/bookings`: accept `addons`, re-validate & re-price inside transaction, reject `quote_on_request` with `400 ADDON_QUOTE_REQUIRED`, snapshot into `booking_addon`.
  - `POST /api/v1/booking-requests`: accept `addons` (including `quote_on_request`, scoped to `listing_id` and `is_active = true`), bypass `BookingMode::allows_request()` only after validating the active `quote_on_request` add-on belongs to `listing_id`; host-only `POST /api/v1/booking-requests/{id}/quote` (`PartyRole::Host | PartyRole::Admin`, `403` for guest) prices each `quote_on_request` line individually (`unit_price >= 0`) or omits declined lines.
  - `POST /api/v1/bookings/{id}/change-requests/quote` & `POST /api/v1/bookings/{id}/change-requests`: support adding/removing add-ons, updating `service_date`, and auto-recomputing `per_night`/`per_person`/`per_person_per_night` on date/guest changes; host-only `POST /api/v1/bookings/{id}/change-requests/{req_id}/quote` (`PartyRole::Host | PartyRole::Admin`, `403` for guest, verifying `req_row.booking_id == booking_id`) quotes `quote_on_request` lines; guest-only `POST /api/v1/bookings/{id}/change-requests/{req_id}/accept` (`PartyRole::Guest`, `403` for host, verifying `req_row.booking_id == booking_id`) settles `quoted_pending_guest` requests atomically.
  - `GET /api/v1/bookings/{id}/cancellation-quote` & `DELETE /api/v1/bookings/{id}`: return itemized `addon_refunds` and update retained payout.
  - Update `openapi.yaml` and `openapi-prod.yaml`.

### Frontend Views
- **`web_client`**: Typed client methods for catalogue, listing add-ons, quote with add-ons, Request-to-Book add-on quoting, and reservation change add-on flows.
- **`web_ui_admin`**:
  - New `/admin/addon-catalogue` page (admin-only CRUD & toggle).
  - Add-ons management panel on listing edit pages (`web_ui_admin/src/pages/listings/`): enable catalogue add-ons (with inherited `is_taxable` badge) or create custom add-ons.
  - Request-to-Book quoting UI (`requests.rs`): per-line price inputs and omit/decline toggles for `quote_on_request` add-ons.
  - Reservation change review (`bookings/`): quote `quote_on_request` add-ons or approve/decline fixed-price add-on changes.
  - Payouts (`payouts.rs`) & booking detail (`bookings/`): itemized add-on lines.
- **`web_ui_guest`**:
  - `listing_detail.rs`: Available add-ons section with converted prices / `"Quote on request"` badge.
  - `checkout.rs`: Interactive add-on selector (quantity stepper, service date picker bounded to `[check_in, check_out]`, note input), debounced (300ms, excluding `guest_note`) live HTMX quote refresh, and automatic routing to Request-to-Book when any `quote_on_request` add-on is selected.
  - `requests.rs`, `bookings.rs`, `booking_change.rs`, `documents.rs`: Itemized add-ons, post-booking add/remove & quote-acceptance UI, cancellation refund preview lines, and tax document itemization.

### Background Workers & Documents
- `notifications.rs` & `common/src/email.rs`: Include itemized add-on lines in booking confirmation, update, request-quote, reservation-change, and cancellation emails.
- `db_core/src/tax_document.rs`: Include taxable and non-taxable add-on lines in generated GCT tax invoices/receipts using the document's JMD exchange rate.

---

## Performance Considerations
- **Zero N+1 queries**: Listing detail and checkout load `listing_addon` in a single indexed query (`WHERE listing_id = $1 AND is_active = true ORDER BY sort_order`); booking detail/ledger/documents batch-load `booking_addon` via `WHERE booking_id = ANY($1)`.
- **No extra FX lookups**: All add-on conversions on a booking reuse the single locked `booking.exchange_rate` in memory (`O(k)` over selected add-ons, typically $k \le 20$).
- **Cloud Run scale-to-zero**: No new dependencies or heavy startup initialization; keeps binary size and cold start well within `< 300ms` p50 / `< 1s` p95 and `256MB` RAM.

---

## Security Mitigations
- **Authorization & IDOR**:
  - Handlers extract `claims: Claims` and validate active user status via `caller(pool, &claims).await?`.
  - `addon_catalogue` mutations require `UserRole::Admin` (`403` otherwise).
  - `listing_addon` mutations use `require_listing_manager` (`listing.user_id == claims.sub || is_admin`, `403` otherwise) and scope `PATCH` by `WHERE id = $1 AND listing_id = $2`.
  - All guest `selected_addons` lookups scope `WHERE id = ANY($1) AND listing_id = $2 AND is_active = true` to prevent cross-listing add-on substitution.
  - Role-direction & parent-resource IDOR: `POST /api/v1/booking-requests/{id}/quote` and `POST /api/v1/bookings/{id}/change-requests/{req_id}/quote` require `PartyRole::Host | PartyRole::Admin` (`403` for guest); guest settlement requires `PartyRole::Guest` (`403` for host); change-request endpoints verify `req_row.booking_id == booking_id`.
- **Price Integrity**: Server always ignores client-submitted prices (using `expected_unit_price` / `expected_is_taxable` strictly for `409 ADDON_CHANGED` drift detection) and computes line totals from DB `listing_addon` rows or validated (`unit_price >= 0`) host quote rows inside the transaction.
- **XSS / Injection / Log Hygiene**: All SQL queries use parameterized `sqlx::query!` / `sqlx::query_as!`; `guest_note`, `listing_addon.name`, `description`, and `note_prompt` are length-bounded and HTML-escaped by Topcoat SSR and email templates; handlers accepting `guest_note` use `#[instrument(skip_all)]` so free-text notes are not logged.

---

## Test Plan
- **Unit Tests (`cargo test -p common`, strictly DB-free)**:
  - All 6 pricing units (`per_stay`, `per_night`, `per_person`, `per_person_per_night`, `per_trip`, `quote_on_request`), zero-addon regression, and `Decimal` overflow bounds.
  - `is_taxable` true/false GCT math, deterministic 1-cent `line_tax` remainder reconciliation, exclusion from promo codes (`min_booking_value` & discount) and 5% guest platform fee.
  - FX conversion rounding, `host_gross` + `commission_pct` payout math, and per-add-on cancellation refund lines across all 5 `CancellationPolicy` variants.
  - Validation boundary tests: `INVALID_ADDON_QUANTITY`, `INVALID_ADDON_SERVICE_DATE`, `INVALID_ADDON_NOTE`, `INVALID_ADDON_PRICE`, `DUPLICATE_ADDON`, and `unit_price` nullability.
- **Integration Tests (`cargo test -p db_core -p listing_api -p booking_api`, isolated transactions)**:
  - Immutable `booking_addon` & `booking_history.addons_snapshot` surviving subsequent `listing_addon` price edits or deactivation; `ON DELETE RESTRICT` preventing hard-deletion of referenced add-ons.
  - Quote-vs-hold drift (`409 ADDON_CHANGED`), missing FX pair (`422 FX_RATE_UNAVAILABLE`), `is_taxable` inheritance enforcement on catalogue add-ons, and zero-addon regression.
  - Instant hold rejecting `quote_on_request` (`400 ADDON_QUOTE_REQUIRED`); Request-to-Book succeeding on `BookingMode::Instant` only with valid active `quote_on_request` add-on, per-line host quoting + partial decline, and conversion to hold.
  - Post-booking `reservation_changes`: fixed-price add/remove, `quote_on_request` 3-step host-quote flow (`pending_host_quote` → `quoted_pending_guest` → settled), stay-shrinking `service_date` rejection (`400 INVALID_ADDON_SERVICE_DATE`), and automatic recomputation of `per_night`/`per_person`/`per_person_per_night`.
  - Concurrency: parallel `reservation_change_request` / hold execution under `SELECT ... FOR UPDATE` lock ordering without deadlocks or double-settlement.
  - Cancellation API (`GET /cancellation-quote`, `DELETE /bookings/{id}`): itemized `addon_refunds`, proportional tax refund, host 100% cancellation, and retained host payout.
  - Authorization & IDOR (`403` for non-admin on `addon_catalogue`, `403` for non-owner or cross-listing `addon_id` on `listing_addon`, `403` role-direction checks on quoting/settlement).
  - Itemized add-ons in `tax_document`, `host_payout_ledger`, and `email_outbox` (including HTML-escaped `guest_note`).
- **Web UI Tests (`cargo test -p web_client -p web_ui_common -p web_ui_guest -p web_ui_admin`) & E2E (Playwright)**:
  - Unit/render tests for Topcoat SSR views and `web_client` methods.
  - Playwright E2E: admin catalogue management, host listing add-on setup, guest checkout (fixed + `quote_on_request` routing to Request-to-Book), host quoting, post-booking add-on change, and cancellation preview.

---

## Acceptance Criteria
- [ ] `db_core/migrations/` contains new immutable migration(s) for `addon_catalogue` (5 seeded types), `listing_addon`, `booking_addon`, and snapshot/status columns on `booking`, `booking_history`, `booking_request`, and `reservation_change_request` (with updated partial unique index).
- [ ] `SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D warnings -D missing_docs` passes with zero warnings.
- [ ] Zero `.unwrap()` / `.expect()` and zero `f32`/`f64` in financial/production paths (`CONSTRAINTS.md` gates pass).
- [ ] Backend tests (`cargo test --verbose --workspace --exclude web_client --exclude web_ui_common --exclude web_ui_guest --exclude web_ui_admin`), Web UI tests (`cargo test -p web_client -p web_ui_common -p web_ui_guest -p web_ui_admin --verbose`), and Playwright E2E tests pass.
- [ ] `openapi.yaml`, `openapi-prod.yaml`, `.sqlx/` offline metadata, and `docs/ARCHITECTURE.md` §4.2 are updated and synchronized.
