# Implementation Plan: Add-on Services on Listings (#104)

**Spec Reference:** [`docs/specs/spec-104-feat-add-on-services-on-listings.md`](../docs/specs/spec-104-feat-add-on-services-on-listings.md)
**Baseline Commit:** `86d8d01f`
**Branch:** `feat/104-add-on-services-on-listings-airport-transfer-chef-exc`

## Cross-Cutting Rules (Apply to Every Task)
- **Task Gates (`CONSTRAINTS.md`):** After each task run `cargo fmt --check`, `SQLX_OFFLINE=true cargo clippy -p <touched crates> --all-targets --all-features -- -D warnings`, and `SQLX_OFFLINE=true cargo clippy -p <touched crates> --all-features -- -D missing_docs`. Every new public struct, enum, variant, field, and function requires a `///` doc comment.
- **Financial & Panic Hygiene:** Zero `.unwrap()` / `.expect()` in production crates; zero `f32` / `f64` in financial paths (`rust_decimal::Decimal` only).
- **Locking & IDOR:** Follow global lock order (`listing -> booking -> promo_code -> reservation_change_request -> booking_addon (ORDER BY id)`) and scope all queries by `listing_id` / `booking_id` / `PartyRole`.

---

## Tasks

- [x] **Task 1: Database Migrations for Add-on Catalogue, Listing Add-ons & Snapshots (`db_core`)**
  - **Scope:** S
  - **Description:** Add timestamped migration(s) in `db_core/migrations/` extending `reservation_change_status` with `'pending_host_quote'` and `'quoted_pending_guest'` (separate enum migration so PostgreSQL allows referencing new values in the partial unique index), creating `addon_pricing_unit` and `addon_date_mode` enums, `addon_catalogue` (with 5 seeded types), `listing_addon` (with `CHECK` constraints and `UNIQUE (listing_id, catalogue_id) WHERE catalogue_id IS NOT NULL`), `booking_addon` (`ON DELETE RESTRICT` on `listing_addon_id` and `catalogue_id`), and adding snapshot/status columns to `booking`, `booking_history`, `booking_request`, and `reservation_change_request` (updating the active change-request partial unique index).
  - **Files Touched:**
    - `db_core/migrations/<ts1>_addon_change_status_enums.sql`
    - `db_core/migrations/<ts2>_listing_addons.sql`
  - **Acceptance Criteria:**
    - [ ] `sqlx migrate run` applies cleanly on a fresh and existing DB without modifying prior migrations.
    - [ ] All `CHECK`, `UNIQUE`, and `ON DELETE RESTRICT` constraints enforce `spec-104` invariants.
  - **Verification Command:** `sqlx migrate run && cargo test -p db_core --lib`
  - **Dependencies:** None

- [x] **Task 2: Add-on Domain Models & Pure Line Pricing (`common`)**
  - **Scope:** S
  - **Description:** Create `common/src/addon.rs` defining `AddonPricingUnit` (6 variants), `AddonDateMode`, `AddonCatalogueDto`, `ListingAddonDto`, `SelectedAddonInput` (with `expected_unit_price` and `expected_is_taxable`), `BookingAddonSnapshot`, `AddonLineCalculation`, and pure `Decimal` `calculate_addon_line(...)` with overflow checks and validation helpers (`quantity`, `service_date` in `[check_in, check_out]`, `guest_note <= 500`, `unit_price >= 0`, duplicate `listing_addon_id` rejection). Export from `common/src/lib.rs`.
  - **Files Touched:**
    - `common/src/addon.rs`
    - `common/src/lib.rs`
  - **Acceptance Criteria:**
    - [ ] All 6 pricing units, boundary validations, and overflow errors are covered by DB-free unit tests.
    - [ ] Zero `f32`/`f64`, zero `.unwrap()`/`.expect()`, 100% `///` doc comments.
  - **Verification Command:** `cargo test -p common addon && cargo clippy -p common --all-targets -- -D warnings -D missing_docs`
  - **Dependencies:** None

- [x] **Task 3: Integrate Add-ons into `BookingCalculator`, Payouts & Cancellation (`common`)**
  - **Scope:** M
  - **Description:** Update `common/src/pricing.rs` (`BookingCalculator` + `host_gross`) to accept add-on lines, include `taxable_addons_subtotal` in GCT with deterministic 1-cent `line_tax` remainder reconciliation, exclude add-ons from promo codes (`min_booking_value` & discount) and 5% `platform_fee`, and include `addons_subtotal` in `host_gross`. Extend `common/src/cancellation.rs` (`AddonRefundLine` using `accommodation_refund_pct`), `common/src/payout.rs`, `common/src/csv.rs`, `common/src/tax_document.rs`, and `common/src/booking_request.rs`.
  - **Files Touched:**
    - `common/src/pricing.rs`
    - `common/src/cancellation.rs`
    - `common/src/payout.rs`
    - `common/src/tax_document.rs`
    - `common/src/booking_request.rs`
  - **Acceptance Criteria:**
    - [ ] Pure unit tests verify GCT math, `line_tax` reconciliation, promo/5%-fee exclusion, `host_gross` commission, all 5 cancellation policies, and zero-addon regression.
  - **Verification Command:** `cargo test -p common && cargo clippy -p common --all-targets -- -D warnings -D missing_docs`
  - **Dependencies:** Task 2

- [x] **Task 4: Add-on Repository & Query Helpers (`db_core`)**
  - **Scope:** S
  - **Description:** Create `db_core/src/addon.rs` with compile-time verified `sqlx::query!` / `sqlx::query_as!` functions for `addon_catalogue` CRUD, `listing_addon` CRUD (enforcing `WHERE id = $1 AND listing_id = $2`, `catalogue_id` `is_taxable` inheritance, and 50-item cap), `booking_addon` batch read (`WHERE booking_id = ANY($1)`) and insert helpers. Export from `db_core/src/lib.rs`.
  - **Files Touched:**
    - `db_core/src/addon.rs`
    - `db_core/src/lib.rs`
  - **Acceptance Criteria:**
    - [ ] DB tests verify `ON DELETE RESTRICT` protection, `is_taxable` inheritance, `listing_id` scoping, and batch loading.
  - **Verification Command:** `cargo test -p db_core addon && cargo clippy -p db_core --all-targets -- -D warnings -D missing_docs`
  - **Dependencies:** Task 1, Task 2

- [ ] **Task 5: Admin Catalogue & Host Listing Add-on Endpoints (`listing_api`)**
  - **Scope:** M
  - **Description:** Implement `addon_catalogue` endpoints (`GET /api/v1/addon-catalogue`, `POST/PATCH /api/v1/admin/addon-catalogue`) and `listing_addon` endpoints (`GET/POST /api/v1/listings/{id}/addons`, `PATCH /api/v1/listings/{id}/addons/{addon_id}`) in `app_api/listing_api`, using `Claims` + `caller`, `is_admin`, `require_listing_manager`, `listing -> listing_addon (ORDER BY id)` locking, and hydrating active add-ons on listing detail responses.
  - **Files Touched:**
    - `app_api/listing_api/src/addons.rs` (or `apis.rs`)
    - `app_api/listing_api/src/lib.rs`
    - `app_api/listing_api/src/apis_test.rs`
  - **Acceptance Criteria:**
    - [ ] `403` enforced for non-admins on catalogue mutations, non-owners on listing add-ons, and cross-listing `addon_id` on `PATCH`.
    - [ ] `is_taxable` inheritance and `unit_price` nullability/non-negativity enforced on create/update.
  - **Verification Command:** `cargo test -p listing_api && cargo clippy -p listing_api --all-targets -- -D warnings -D missing_docs`
  - **Dependencies:** Task 4

- [x] **Task 6: Checkout Quote & Instant Hold with Add-ons (`db_core` + `booking_api`)**
  - **Scope:** M
  - **Description:** Update `stay_pricing.rs`, `db_core/src/booking/hold.rs`, `db_core/src/booking/history.rs`, and `app_api/booking_api/src/apis/bookings.rs` to accept `addons: Vec<SelectedAddonInput>`, validate `listing_id` & `is_active`, reject `quote_on_request` (`400 ADDON_QUOTE_REQUIRED`) and price/tax drift (`409 ADDON_CHANGED`) and missing FX (`422 FX_RATE_UNAVAILABLE`), insert `booking_addon` *before* `record_booking_history`, and use `#[instrument(skip_all)]` on `guest_note`-accepting handlers.
  - **Files Touched:**
    - `db_core/src/booking/hold.rs`
    - `db_core/src/booking/history.rs`
    - `app_api/booking_api/src/apis/stay_pricing.rs`
    - `app_api/booking_api/src/apis/bookings.rs`
    - `app_api/booking_api/src/apis/quote_api_tests.rs`
  - **Acceptance Criteria:**
    - [ ] Quotes and holds share pricing/validation; `booking_history.addons_snapshot` accurately records add-ons at hold time.
    - [ ] Integration tests cover `400 ADDON_QUOTE_REQUIRED`, `409 ADDON_CHANGED`, `422 FX_RATE_UNAVAILABLE`, `400 DUPLICATE_ADDON`, and immutable snapshots.
  - **Verification Command:** `cargo test -p db_core hold && cargo test -p booking_api quote && cargo clippy -p booking_api --all-targets -- -D warnings -D missing_docs`
  - **Dependencies:** Task 3, Task 4

- [ ] **Task 7: Request-to-Book Add-on Selection & Per-Line Host Quoting (`db_core` + `booking_api`)**
  - **Scope:** M
  - **Description:** Update `db_core/src/booking_request/` (`request.rs`, `quote.rs`, `convert.rs`, `queries.rs`) and `app_api/booking_api/src/apis/booking_requests.rs` to snapshot requested add-ons, allow `BookingMode::Instant` bypass only when an active `quote_on_request` add-on belongs to `listing_id`, enforce `PartyRole::Host | PartyRole::Admin` (`403` for guest) on `POST /api/v1/booking-requests/{id}/quote` with per-line pricing (`unit_price >= 0`) and partial decline/omit, and snapshot included add-ons into `booking_addon` upon conversion.
  - **Files Touched:**
    - `db_core/src/booking_request/request.rs`
    - `db_core/src/booking_request/quote.rs`
    - `db_core/src/booking_request/convert.rs`
    - `app_api/booking_api/src/apis/booking_requests.rs`
    - `app_api/booking_api/src/apis/request_api_tests.rs`
  - **Acceptance Criteria:**
    - [ ] `BookingMode::Instant` bypass succeeds only with valid active `quote_on_request` add-on on that listing.
    - [ ] Host can quote each `quote_on_request` line individually or omit declined lines; guest receives `403` on quote endpoint.
  - **Verification Command:** `cargo test -p db_core booking_request && cargo test -p booking_api request_api && cargo clippy -p booking_api --all-targets -- -D warnings -D missing_docs`
  - **Dependencies:** Task 6

- [ ] **Task 8: Post-Booking Reservation Changes & 3-Step Quote Flow (`db_core` + `booking_api`)**
  - **Scope:** M
  - **Description:** Update `db_core/src/reservation_change.rs` and `app_api/booking_api/src/apis/reservation_changes.rs` for adding/removing add-ons, `service_date` updates (`400 INVALID_ADDON_SERVICE_DATE` on out-of-bounds stay shrinking), auto-recomputing `per_night`/`per_person`/`per_person_per_night` on date/guest changes, 3-step `quote_on_request` flow (`pending_host_quote` → `quoted_pending_guest` → guest `accept` with `quote_expires_at`), single-active-change-request enforcement, and strict lock order (`listing -> booking -> promo_code -> reservation_change_request -> booking_addon (ORDER BY id)`).
  - **Files Touched:**
    - `db_core/src/reservation_change.rs`
    - `app_api/booking_api/src/apis/reservation_changes.rs`
    - `app_api/booking_api/src/apis/routes.rs`
    - `app_api/booking_api/src/apis/tests.rs`
  - **Acceptance Criteria:**
    - [ ] Integration tests verify fixed-price add/remove, 3-step `quote_on_request` flow, stay-change recomputation, `403` role-direction & `booking_id` IDOR checks, and concurrent settlement safety.
  - **Verification Command:** `cargo test -p db_core reservation_change && cargo test -p booking_api reservation_change && cargo clippy -p booking_api --all-targets -- -D warnings -D missing_docs`
  - **Dependencies:** Task 6

- [ ] **Task 9: Cancellation Refunds, Payout Ledger, Tax Documents & Emails (`common` + `db_core` + `booking_api`)**
  - **Scope:** M
  - **Description:** Wire itemized add-ons into `booking_api/src/apis/documents.rs` (`GET /cancellation-quote`), `booking_updates.rs` (`DELETE /bookings/{id}`), `db_core/src/payout_ledger.rs` (including retained payout on partial cancellation), `db_core/src/tax_document.rs`, `common/src/email.rs`, and `booking_api/src/apis/notifications.rs` (HTML-escaped `guest_note`).
  - **Files Touched:**
    - `common/src/email.rs`
    - `db_core/src/payout_ledger.rs`
    - `db_core/src/tax_document.rs`
    - `app_api/booking_api/src/apis/documents.rs`
    - `app_api/booking_api/src/apis/notifications.rs`
  - **Acceptance Criteria:**
    - [ ] Cancellation quote & execution return per-add-on refund lines and proportional tax refunds; retained payout includes retained add-on share.
    - [ ] Tax documents, payout ledger/CSV, and email outbox payloads itemize add-ons cleanly.
  - **Verification Command:** `cargo test -p booking_api && cargo clippy -p booking_api --all-targets -- -D warnings -D missing_docs`
  - **Dependencies:** Task 3, Task 6

- [ ] **Task 10: Typed API Client & Admin/Host Portal UI (`web_client` + `web_ui_admin`)**
  - **Scope:** M
  - **Description:** Add typed add-on methods to `web_client` and build `/admin/addon-catalogue`, listing edit add-ons panel (catalogue + custom with inherited `is_taxable` badge), Request-to-Book per-line quoting UI (`requests.rs`), reservation change quoting/review (`bookings/`), and itemized booking/payout views (`payouts.rs`) in `web_ui_admin`.
  - **Files Touched:**
    - `web_client/src/client.rs`
    - `web_ui_admin/src/pages/addon_catalogue.rs`
    - `web_ui_admin/src/pages/listings/`
    - `web_ui_admin/src/pages/requests.rs`
    - `web_ui_admin/src/pages/payouts.rs`
  - **Acceptance Criteria:**
    - [ ] Admin can manage catalogue; hosts can configure listing add-ons and quote `quote_on_request` requests/changes; all SSR templates HTML-escape user/host text.
  - **Verification Command:** `cargo test -p web_client -p web_ui_admin && cargo clippy -p web_client -p web_ui_admin --all-targets -- -D warnings -D missing_docs`
  - **Dependencies:** Task 5, Task 7, Task 8, Task 9

- [ ] **Task 11: Guest Portal UI (`web_ui_guest`)**
  - **Scope:** M
  - **Description:** Update `listing_detail.rs` (available add-ons with converted prices / `"Quote on request"`), `checkout.rs` (quantity stepper, `[check_in, check_out]` date picker, note input, 300ms debounced HTMX quote refresh excluding `guest_note`, and auto-routing to Request-to-Book when any `quote_on_request` add-on is selected), `requests.rs`, `bookings.rs`, `booking_change.rs` (add/remove + accept quoted change), and `documents.rs` (cancellation refund lines & tax document itemization).
  - **Files Touched:**
    - `web_ui_guest/src/pages/listing_detail.rs`
    - `web_ui_guest/src/pages/checkout.rs`
    - `web_ui_guest/src/pages/booking_change.rs`
    - `web_ui_guest/src/pages/bookings.rs`
    - `web_ui_guest/src/pages/documents.rs`
  - **Acceptance Criteria:**
    - [ ] Guest checkout updates quotes via 300ms-debounced HTMX and routes `quote_on_request` selections into Request-to-Book.
    - [ ] Cancellation preview and tax documents display itemized add-on lines.
  - **Verification Command:** `cargo test -p web_ui_guest && cargo clippy -p web_ui_guest --all-targets -- -D warnings -D missing_docs`
  - **Dependencies:** Task 10

- [ ] **Task 12: OpenAPI, SQLx Offline Metadata, `ARCHITECTURE.md` & Playwright E2E**
  - **Scope:** M
  - **Description:** Regenerate `openapi.yaml`, `openapi-prod.yaml`, and `.sqlx/` (`cargo sqlx prepare --workspace`), update `docs/ARCHITECTURE.md` §4.2 with add-on pricing order, add Playwright E2E tests covering admin catalogue, host add-on setup, guest checkout (fixed + `quote_on_request`), host quoting, post-booking change, and cancellation preview, and run full `CONSTRAINTS.md` sanity checks.
  - **Files Touched:**
    - `openapi.yaml`
    - `openapi-prod.yaml`
    - `.sqlx/`
    - `docs/ARCHITECTURE.md`
    - `e2e/` (Playwright specs)
  - **Acceptance Criteria:**
    - [ ] `cargo sqlx prepare --workspace --check` passes.
    - [ ] Full workspace `fmt`, `clippy -D warnings -D missing_docs`, backend tests, Web UI tests, and Playwright E2E tests pass.
  - **Verification Command:** `cargo sqlx prepare --workspace --check && SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D warnings -D missing_docs`
  - **Dependencies:** Task 11
