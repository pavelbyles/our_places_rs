# Implementation Plan: Drag-and-Drop Reordering for Listing Photos (#131)

**Spec Reference:** [`docs/specs/spec-131-feat-drag-and-drop-reordering-for-listing-photos.md`](../docs/specs/spec-131-feat-drag-and-drop-reordering-for-listing-photos.md)
**Intent Reference:** [`docs/intent/intent-131-feat-drag-and-drop-reordering-for-listing-photos.md`](../docs/intent/intent-131-feat-drag-and-drop-reordering-for-listing-photos.md)
**Baseline Commit:** `9d29b482`
**Branch:** `feat/131-drag-and-drop-reordering-for-listing-photos`

## Cross-Cutting Rules (Apply to Every Task)
- **Task Gates (`CONSTRAINTS.md`):** After each task run `cargo fmt --check`, `topcoat fmt --check <modified UI files>` (scoped to modified files), `SQLX_OFFLINE=true cargo clippy -p <touched crates> --all-targets --all-features -- -D warnings`, and `SQLX_OFFLINE=true cargo clippy -p <touched crates> --all-features -- -D missing_docs`. Every new public struct, enum, variant, field, and function requires a `///` doc comment.
- **Panic & CSP Hygiene:** Zero `.unwrap()` or `.expect()` in production crates (`app_api/`, `common/`, `db_core/`, `web_client/src`, `web_ui_common/src`, `web_ui_guest/src`, `web_ui_admin/src` — including inline `#[cfg(test)]` blocks scanned by `CONSTRAINTS.md`); zero new `#[allow(...)]`; zero inline `onclick`, zero inline `style="..."`, zero `innerHTML`, and zero `querySelector` string interpolation with photo IDs in `ui.js`.
- **DB Error Convention:** `db_core::error::DbError` does not define a `NotFound` variant; missing/cross-listing/variant photo IDs return `DbError::Sqlx(sqlx::Error::RowNotFound)` (matching `delete_listing_image` and `rename_listing_image`, mapped by `api_core` to HTTP `404 Not Found`), and duplicate photo IDs return `DbError::ValidationError(...)`.

## Dependency DAG

```text
Task 1 (common DTOs + api_core photo_images) ──┬──► Task 2 (db_core reorder & primary + SQLx)
                                               │        │
                                               │        ▼
                                               │    Task 3 (listing_api endpoints + app_client)
                                               │        │
                                               │        ▼
Task 4 (ui.js DnD/move + CSS + ui-js E2E) ─────┴──► Task 5 (web_ui_admin photo_grid & handlers)
                                                        │
                                                        ▼
                                                    Task 6 (Admin/Guest E2E + Full Quality Gates)
```

## Tasks

- [x] **Task 1: Photo Primary Flag & Reorder Request DTOs (`common`, `app_api/api_core`)**
  - **Scope:** S
  - **Description:** Extend `ListingImageResponse` in `common/src/models.rs` with documented `#[serde(default)] pub is_primary: bool`, and add documented `ReorderListingImagesRequest { pub image_ids: Vec<Uuid> }` (`#[derive(Debug, Serialize, Deserialize, Clone, ToSchema, PartialEq, Eq, Default)]`). Update `photo_images` in `app_api/api_core/src/models.rs` to set `is_primary: photo.is_primary`. Apply minimal mechanical compile adapters (`is_primary: false`) to existing test literals in `web_ui_common/src/components/domain/listing_detail.rs`, `web_ui_guest/src/pages/listing_detail.rs`, and `web_ui_admin/tests/listing_photo_names.rs`. Add unit tests (zero `.unwrap()`/`.expect()`) verifying backward-compatible `ListingImageResponse` deserialization (missing `is_primary` defaults to `false`), `ReorderListingImagesRequest` JSON round-trip, and `photo_images` propagating `is_primary`.
  - **Files Touched:**
    - `common/src/models.rs`
    - `common/src/listing_details/mod.rs` (unit tests alongside existing `ListingImageResponse` serde test)
    - `app_api/api_core/src/models.rs`
    - `web_ui_common/src/components/domain/listing_detail.rs` (mechanical compile adapter)
    - `web_ui_guest/src/pages/listing_detail.rs` (mechanical compile adapter)
    - `web_ui_admin/tests/listing_photo_names.rs` (mechanical compile adapter)
  - **Acceptance Criteria:**
    - [x] `ListingImageResponse` without `"is_primary"` deserializes with `is_primary == false`, and with `"is_primary": true` deserializes with `true`.
    - [x] `ReorderListingImagesRequest` serializes/deserializes `{ "image_ids": [...] }` cleanly and derives `ToSchema`.
    - [x] `api_core::models::photo_images` maps `photo.is_primary` from `db_core::models::ListingImage`.
    - [x] Full workspace compiles (`SQLX_OFFLINE=true cargo check --workspace --all-features --tests`) with zero clippy/doc warnings.
  - **Verification Command:** `cargo test -p common -p api_core && SQLX_OFFLINE=true cargo check --workspace --all-features --tests && SQLX_OFFLINE=true cargo clippy -p common -p api_core --all-targets --all-features -- -D warnings && SQLX_OFFLINE=true cargo clippy -p common -p api_core --all-features -- -D missing_docs`
  - **Dependencies:** None

- [x] **Task 2: Database Photo Reordering & Primary Selection (`db_core`)**
  - **Scope:** S
  - **Description:** Implement and document `pub async fn reorder_listing_images(tx: &mut sqlx::PgConnection, listing_id: Uuid, image_ids: &[Uuid]) -> Result<Vec<Uuid>>` and `pub async fn set_primary_listing_image(tx: &mut sqlx::PgConnection, listing_id: Uuid, image_id: Uuid) -> Result<()>` in `db_core/src/listing/images.rs`, and re-export both in `db_core/src/listing/mod.rs`. Both functions bump `UPDATE listing SET updated_at = NOW() WHERE id = $1` first (enforcing `listing` -> `listing_image` lock order to prevent deadlocks and keep `listing_last_modified` accurate). `reorder_listing_images` locks processed parent rows (`WHERE listing_id = $1 AND parent_id IS NULL AND status = 'Processed' ORDER BY display_order ASC, created_at ASC FOR UPDATE`), rejects duplicate IDs with `DbError::ValidationError`, rejects unknown/cross-listing/variant/non-processed IDs with `DbError::Sqlx(sqlx::Error::RowNotFound)` without modifying rows, appends any newly processed locked parent IDs not in `image_ids` preserving their existing order, executes a single `UNNEST($2::uuid[], $3::int4[])` batch `UPDATE` (skipping when `final_order.is_empty()`), and returns `final_order`. `set_primary_listing_image` verifies the target is a processed parent photo on `listing_id` (`FOR UPDATE`, returning `RowNotFound` otherwise) and updates all parent photos on `listing_id` via `UPDATE listing_image SET is_primary = (id = $2), updated_at = NOW() WHERE listing_id = $1 AND parent_id IS NULL`. Run `cargo sqlx prepare --workspace` if compile-time `query!` macros are added. Add PostgreSQL integration tests in `db_core/src/listing/tests.rs`.
  - **Files Touched:**
    - `db_core/src/listing/images.rs`
    - `db_core/src/listing/mod.rs`
    - `db_core/src/listing/tests.rs`
    - `.sqlx/` (if `sqlx::query!` / `sqlx::query_scalar!` metadata updated)
  - **Acceptance Criteria:**
    - [x] `reorder_listing_images` updates `display_order` sequentially (`0..n`), preserves `is_primary`, appends concurrently processed parent photos at the end, and bumps `listing.updated_at`.
    - [x] `reorder_listing_images` rejects duplicate UUIDs (`DbError::ValidationError`) and cross-listing, unknown, non-processed, or variant (`parent_id IS NOT NULL`) UUIDs (`RowNotFound`) without modifying any rows.
    - [x] `set_primary_listing_image` sets `is_primary = true` on the target and `false` on all other parent photos on that listing without changing `display_order`, and returns `RowNotFound` for missing/cross-listing/variant/non-processed IDs.
    - [x] `cargo sqlx prepare --workspace --check` passes.
  - **Verification Command:** `cargo test -p db_core listing::tests:: && cargo sqlx prepare --workspace --check && SQLX_OFFLINE=true cargo clippy -p db_core --all-targets --all-features -- -D warnings && SQLX_OFFLINE=true cargo clippy -p db_core --all-features -- -D missing_docs`
  - **Dependencies:** Task 1

- [x] **Task 3: Listing API Image Order/Primary Endpoints & Client (`app_api/listing_api`, `common`)**
  - **Scope:** M
  - **Description:** Add `PUT /api/v1/listings/{id}/images/order` (`reorder_listing_images`) and `PUT /api/v1/listings/{id}/images/{image_id}/primary` (`set_primary_listing_image`) in `app_api/listing_api/src/apis.rs`. Both require `Claims` + `authz::require_listing_manager(pool.get_ref(), &claims, listing_id, ...).await?` and execute their `db_core` function inside a transaction. In `reorder_listing_images`, reject duplicate `image_ids` with `400 Bad Request` (`ApiError::ValidationError` with code `"INVALID_PHOTO_ORDER"`) and return `200 OK` `{ "image_ids": final_order }`. In `set_primary_listing_image`, return `204 No Content`. Register `/{id}/images/order` **before** `/{id}/images/{image_id}` in `configure_routes`, and register both handlers plus `common::models::ReorderListingImagesRequest` in `ApiDoc`. Add documented `pub async fn reorder_listing_images(listing_id: Uuid, image_ids: &[Uuid], user_jwt: &str) -> Result<Vec<Uuid>>` and `pub async fn set_primary_listing_image(listing_id: Uuid, image_id: Uuid, user_jwt: &str) -> Result<()>` in `common/src/app_client/listings.rs` and re-export in `common/src/app_client/mod.rs`. Add both routes to `writes(listing)` in `app_api/listing_api/src/authz_tests.rs` and add integration tests in `app_api/listing_api/src/apis_test.rs` verifying `200`/`204`, `400` (`INVALID_PHOTO_ORDER`), `404` unknown/cross-listing ID, `GET /api/v1/listings/{id}` photo order and `is_primary`, and `GET /api/v1/listings` `primary_image_url`.
  - **Files Touched:**
    - `app_api/listing_api/src/apis.rs`
    - `app_api/listing_api/src/authz_tests.rs`
    - `app_api/listing_api/src/apis_test.rs`
    - `common/src/app_client/listings.rs`
    - `common/src/app_client/mod.rs`
  - **Acceptance Criteria:**
    - [x] `PUT /api/v1/listings/{id}/images/order` returns `200 OK` `{ "image_ids": [...] }`, `400` (`INVALID_PHOTO_ORDER`) on duplicate IDs, `401` unauthenticated, `403` for Staff/Guest, and `404` for non-owning Host or unknown/cross-listing photo ID.
    - [x] `PUT /api/v1/listings/{id}/images/{image_id}/primary` returns `204 No Content`, updates `is_primary` on `GET /api/v1/listings/{id}` and `primary_image_url` on `GET /api/v1/listings` without altering `display_order`, and enforces the same authz/404 matrix.
    - [x] `common::app_client::{reorder_listing_images, set_primary_listing_image}` are documented and re-exported.
  - **Verification Command:** `cargo test -p listing_api && cargo test -p common && SQLX_OFFLINE=true cargo clippy -p listing_api -p common --all-targets --all-features -- -D warnings && SQLX_OFFLINE=true cargo clippy -p listing_api -p common --all-features -- -D missing_docs`
  - **Dependencies:** Task 2

- [x] **Task 4: Client-Side Drag-and-Drop Controller & Visual Feedback (`web_ui_common`, `playwright/ui-js`)**
  - **Scope:** S
  - **Description:** Add an event-delegated photo reorder controller to `web_ui_common/src/assets/ui.js` (strict CSP, zero inline handlers, zero `innerHTML`, zero `querySelector` string interpolation with UUIDs). Handle HTML5 drag-and-drop (`dragstart`, `dragover`, `dragenter`, `dragleave`, `drop`, `dragend`) on `#listing-photos > li[data-photo]` and clicks on `#listing-photos [data-photo-move]` buttons. Guard `dragstart` against drags initiated inside `input, textarea, select, button` so photo name inputs stay selectable/editable. Use DOM-index comparison (`dragIndex < overIndex` -> insert after, `dragIndex > overIndex` -> insert before) for deterministic 2D grid & Playwright `dragTo()` placement, skipping no-op drops on the card's own position. Reorder existing `<li>` nodes atomically using `list.moveBefore(node, null)` with `list.appendChild(node)` fallback (preserving unsaved `<input name="name">` values and image state). Re-index `input[name="index"]`, `input[name="name"]` placeholder (`"Photo N"`), name `<label>`, move button `disabled`/`aria-label`, remove `aria-label`, and set-primary `aria-label` in place. Restore keyboard focus after button moves (staying on the activated move button or shifting to the opposite move button when reaching a boundary). Announce moves once via `#listing-photos-status`. Persist immediately via `POST` (`application/x-www-form-urlencoded`, `HX-Request: true`) to `data-reorder-url`, tracking a monotonic sequence counter and last-confirmed DOM order to roll back cleanly with an error toast on failure. Add drag-handle (`cursor: grab`/`grabbing`, `-webkit-user-select: none; user-select: none`), `[data-dragging]`, and `[data-drop-target]` styles respecting `prefers-reduced-motion` in `web_ui_common/src/style/base.css`. Add isolated Playwright `ui-js` tests in `playwright/e2e/ui-js/ui-js.spec.ts`.
  - **Files Touched:**
    - `web_ui_common/src/assets/ui.js`
    - `web_ui_common/src/style/base.css`
    - `playwright/e2e/ui-js/ui-js.spec.ts`
  - **Acceptance Criteria:**
    - [x] Dragging card A onto card B reorders DOM nodes via `moveBefore`/fallback, sets `[data-dragging]`/`[data-drop-target]` during drag and cleans them up on drop/cancel, posts ordered `image_ids` to `data-reorder-url`, updates `index`/placeholders/labels/boundary `disabled` states, preserves unsaved name input values, and announces in `#listing-photos-status`.
    - [x] Dropping a card onto itself sends zero network requests.
    - [x] Clicking `[data-photo-move="-1"|"1"]` reorders, persists, announces, and shifts focus cleanly at boundaries.
    - [x] Failed `POST` rolls back DOM order and indices to the last confirmed order and displays an error toast in `#toast-region`.
    - [x] Replacing `#listing-photos-slot` in the DOM leaves drag-and-drop and move controls working immediately via document delegation.
  - **Verification Command:** `devenv shell test-e2e --project=ui-js-chromium playwright/e2e/ui-js/ui-js.spec.ts`
  - **Dependencies:** None

- [x] **Task 5: Admin Photo Grid Controls & Reorder/Primary Handlers (`web_ui_admin`)**
  - **Scope:** M
  - **Description:** Update `photo_grid` in `web_ui_admin/src/pages/listings/images.rs`: add `<p id="listing-photos-status" role="status" aria-live="polite" class="sr-only"></p>` inside `#listing-photos-slot`; add `data-reorder-url=(format!("/admin/listings/{listing_id}/images/order"))` on `<ul id="listing-photos">`; mark each `<li data-photo=(photo.id.to_string()) draggable="true" ...>`; render a compact action bar between `[data-photo-frame]` and `photo_name_form` (preserving existing layout invariants where `[data-photo-name-form]` sits below `[data-photo-frame]` and Save fits inside the tile) containing a drag-handle affordance (`data-photo-drag-handle=""`), `"Primary"` badge (`data-photo-primary-badge=""`) when `photo.is_primary` is `true` or `"Set primary"` HTMX form (`POST /admin/listings/{id}/images/primary`, `hx-target="#listing-photos-slot"`, `hx-swap="outerHTML"`, `data-photo-set-primary=""`) when `false`, and accessible `Move earlier` (`←`, `data-photo-move="-1"`, `disabled=(i == 0)`) / `Move later` (`→`, `data-photo-move="1"`, `disabled=(i + 1 == total)`) form buttons posting to `/admin/listings/{id}/images/move` as non-JS fallback. Add documented Topcoat handlers `reorder_images` (`POST /admin/listings/{id}/images/order`), `set_primary_image` (`POST /admin/listings/{id}/images/primary`), and `move_image` (`POST /admin/listings/{id}/images/move`) with `host_or_admin` + `managed_listing` guards, returning non-2xx on `reorder_images` failure so `ui.js` triggers rollback, and returning updated `photo_grid` + OOB `toast` (or `see_other` for non-HTMX) on success. Expand render and form-parsing tests in `web_ui_admin/tests/listing_photo_names.rs`.
  - **Files Touched:**
    - `web_ui_admin/src/pages/listings/images.rs`
    - `web_ui_admin/tests/listing_photo_names.rs`
  - **Acceptance Criteria:**
    - [x] `photo_grid` renders `#listing-photos-status` (`aria-live="polite"`), `data-reorder-url`, `draggable="true"` on each card, `"Primary"` badge on primary photo and `"Set primary"` form on non-primary photos, and `Move earlier`/`Move later` buttons with correct `aria-label`s and boundary `disabled` states (both disabled for a 1-photo gallery).
    - [x] `POST /admin/listings/{id}/images/order`, `.../primary`, and `.../move` enforce `host_or_admin` + `managed_listing` (`404` for non-owners) and parse form payloads cleanly (unit tested).
    - [x] `topcoat fmt --check web_ui_admin/src/pages/listings/images.rs` and `web_ui_admin` tests + clippy pass.
  - **Verification Command:** `topcoat fmt --check web_ui_admin/src/pages/listings/images.rs && cargo test -p web_ui_admin && SQLX_OFFLINE=true cargo clippy -p web_ui_admin --all-targets --all-features -- -D warnings && SQLX_OFFLINE=true cargo clippy -p web_ui_admin --all-features -- -D missing_docs`
  - **Dependencies:** Task 1, Task 3, Task 4

- [ ] **Task 6: Full-Stack Playwright E2E Coverage & Workspace Quality Gates (`playwright`, workspace)**
  - **Scope:** S
  - **Description:** Add end-to-end tests in `playwright/e2e/admin-portal/listing-images.spec.ts` using `createListingCopy()` + `psql` inserting 3 processed photos (with distinct names and `display_order` 0, 1, 2; photo 1 `is_primary = true`): (1) reorder via drag-and-drop (`dragTo`) and via `Move earlier`/`Move later` button, verify `#listing-photos-status` announcement, verify persistence across `page.reload()`, and verify `is_primary` remains on photo 1 after reordering; (2) click `Set primary` on a non-first photo, verify `"Primary"` badge moves without changing gallery order and persists across reload; (3) verify updated gallery order on `/admin/listings/{id}/preview` and on the guest portal (`http://localhost:3010/listings/{slug}`); and (4) verify a non-owning host receives `404` when posting to `/admin/listings/{id}/images/order` or `.../primary`. Run all `CONSTRAINTS.md` §2 Rust sanity gates and Playwright E2E gates.
  - **Files Touched:**
    - `playwright/e2e/admin-portal/listing-images.spec.ts`
  - **Acceptance Criteria:**
    - [ ] Drag-and-drop and button reordering persist immediately across page reload without changing `is_primary`.
    - [ ] Setting an independent primary photo persists across reload without altering `display_order`.
    - [ ] Updated gallery order is reflected on admin preview and guest listing detail pages, and unauthorized hosts are blocked (`404`).
    - [ ] All `CONSTRAINTS.md` §2 Rust sanity gates and Playwright E2E suites pass with zero regressions.
  - **Verification Command:**
    - *Rust Sanity Gate:* `cargo fmt --check && topcoat fmt --check web_ui_admin/src/pages/listings/images.rs && SQLX_OFFLINE=true cargo check --workspace --all-features --tests && SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D warnings && SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D missing_docs && ! git diff 9d29b482 -- app_api/ common/ db_core/ web_client/src web_ui_common/src web_ui_guest/src web_ui_admin/src | rg -q '^\+.*\.(unwrap|expect)\(' && cargo sqlx prepare --workspace --check && cargo test --verbose --workspace --exclude web_client --exclude web_ui_common --exclude web_ui_guest --exclude web_ui_admin && cargo test -p web_client -p web_ui_common -p web_ui_guest -p web_ui_admin --verbose`
    - *Playwright E2E Gate:* `devenv shell test-e2e --project=ui-js-chromium playwright/e2e/ui-js/ui-js.spec.ts && devenv shell test-e2e --project=admin-portal-chromium playwright/e2e/admin-portal/listing-images.spec.ts`
  - **Dependencies:** Task 5
