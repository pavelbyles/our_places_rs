# Spec 131: Drag-and-Drop Reordering for Listing Photos

> **Engineering Review Status**: LOCKED
> **Review Date**: 2026-12-03
> **Review Panel**: Lead Architect, Edge Case Analyst, Security Reviewer, DB Guardian, QA Strategist

## Overview

Hosts and administrators curating a villa's photo gallery in `web_ui_admin` currently have no way to rearrange uploaded photos or change which photo serves as the listing's primary card thumbnail without deleting and re-uploading images. This specification adds:

1. **Visual drag-and-drop photo reordering** in `web_ui_admin` (`#listing-photos` on `/admin/listings/{id}/edit`) with clear drag and drop-target visual feedback.
2. **Accessible fallback controls** via per-card `Move earlier` / `Move later` buttons and `aria-live` status announcements.
3. **Independent primary photo selection** (`is_primary`) decoupled from gallery sequence (`display_order`), allowing hosts to choose any photo as the primary listing card image regardless of its position in the gallery.
4. **Immediate persistence** to `db_core` through `listing_api` with optimistic UI updates, error rollback, and cross-portal consistency across `web_ui_admin`, `web_ui_admin` preview, and `web_ui_guest`.

---

## Requirements

### Functional Requirements
1. **Drag-and-Drop Reordering (`web_ui_admin`)**:
   - Hosts and admins on `/admin/listings/{id}/edit` can drag any processed photo card in `#listing-photos` and drop it onto another position in the grid.
   - During dragging, the UI clearly distinguishes the dragged card (e.g., reduced opacity/outline) and the target drop position (e.g., border/ring highlight or insertion indicator).
2. **Accessible Move Controls**:
   - Each photo card provides `Move earlier` (`←`) and `Move later` (`→`) buttons with descriptive `aria-label`s (e.g., `"Move photo 2 earlier"`).
   - Boundary buttons are disabled (`disabled`) for the first (`Move earlier`) and last (`Move later`) cards.
   - Reordering announces the updated position to assistive technology via an `aria-live="polite"` status region inside `#listing-photos-slot`.
3. **Independent Primary Photo Selection**:
   - `display_order` (gallery order) and `is_primary` (search/listing card thumbnail) remain decoupled; reordering photos never implicitly changes `is_primary`.
   - Each photo card displays either a `"Primary"` badge (when `photo.is_primary` is `true`) or a `"Set primary"` action button that designates that photo as primary.
4. **Immediate Persistence & Optimistic UI**:
   - Dropping a photo card, clicking a move button, or clicking `"Set primary"` persists immediately via `web_ui_admin` -> `listing_api` -> `db_core`.
   - Drag-and-drop / button moves update DOM order optimistically, update `photo_name_form` hidden `index` inputs and `"Photo N"` placeholders, and roll back to the previous DOM order with an error toast if the server request fails.
5. **Concurrent / Stale List Resilience**:
   - When `listing_api` receives an ordered list of `image_ids`, any unknown, duplicate, or cross-listing IDs are rejected (`400 Bad Request` / `404 Not Found`).
   - If the listing has newly processed parent photos that were not in the submitted `image_ids` (e.g., `image_worker` finished processing a concurrent upload), `db_core` preserves the submitted order for known IDs and appends the newly processed photos sequentially at the end.
6. **Cross-Portal Consistency**:
   - `details.images` (`ORDER BY display_order ASC`) drives `web_ui_admin` photo grid, suite photo choices (`suite_photo_choices`), `web_ui_admin` preview, and `web_ui_guest` listing detail galleries.
   - Listing search and card queries (`ORDER BY parent_img.is_primary DESC, parent_img.display_order LIMIT 1`) reflect the chosen `is_primary` photo.

### Exclusions / Non-Goals
- Moving photos between different listings.
- Re-uploading or modifying GCS image objects/variants during reorder.
- Third-party JavaScript drag-and-drop libraries (use native HTML5 Drag and Drop + vanilla JS in `web_ui_common/src/assets/ui.js`).
- Custom keyboard-only drag mode beyond standard button focus/activation (`Move earlier` / `Move later`).
- Per-suite photo ordering (covered by Issue #133).
- New PostgreSQL schema migrations (`listing_image.display_order` and `listing_image.is_primary` already exist).

---

## Edge Cases & Failure States

1. **Duplicate or Cross-Listing Photo IDs**:
   - Submitting duplicate UUIDs or a photo ID belonging to another listing (or a resized variant with `parent_id IS NOT NULL`) must be rejected without modifying any `display_order` rows.
2. **Concurrent Upload or Deletion**:
   - If `image_worker` marks a new photo `Processed` while a host is dragging, appending missing processed parent IDs after the submitted order prevents a spurious error and preserves the user's arrangement.
   - If a photo in the submitted list was deleted in another tab before the reorder request lands, the ID is no longer among the listing's processed parent photos; `listing_api` returns `404 Not Found` / `400 Bad Request`, and the UI rolls back and refreshes or prompts reload.
3. **Single-Photo or Empty Gallery**:
   - With `0` photos, `#listing-photos` is not rendered; `reorder_listing_images` returns `Ok(Vec::new())` early on empty galleries without running `UNNEST`.
   - With `1` photo, both `Move earlier` and `Move later` are disabled, and dragging onto itself is a no-op (no unnecessary API call).
4. **Drop on Same Position**:
   - Dropping a card onto its original index does not send an API request.
5. **Out-of-Order / Concurrent Reorder Requests in `ui.js`**:
   - Rapid `Move earlier`/`Move later` clicks or back-to-back drag-and-drop operations must not race out of order. `ui.js` serializes reorder requests via a single in-flight queue (coalescing pending updates to the latest DOM order) and tracks a monotonic request generation counter so stale responses never overwrite newer state and stale failure rollbacks never revert a newer successful reorder.
   - On `404` (photo deleted in another tab), `ui.js` refreshes `#listing-photos-slot` from the server rather than rolling back to a deleted photo.
6. **HTMX & Upload Polling DOM Replacement (`waitForPhotos`)**:
   - `remove_image` (HTMX `outerHTML` swap on `#listing-photos-slot`) and `waitForPhotos` (`slot.replaceWith(fresh)`) replace `#listing-photos`. `ui.js` uses document/container event delegation for drag-and-drop and move buttons so listeners survive swaps.
   - `waitForPhotos` re-queries `document.getElementById("listing-photos-slot")` on every poll tick (avoiding stale detached references after HTMX swaps) and defers replacement while a drag is active or an input inside `#listing-photos-slot` is focused.
7. **`draggable="true"` vs. Form Inputs & Unsaved Photo Name Input**:
   - `ui.js` cancels `dragstart` when the event originates inside `input, textarea, button, form` (so text selection inside `photo_name_form` never triggers card dragging).
   - Reordering updates DOM order and `photo_name_form` `index` / placeholder attributes in place without clobbering an in-progress name input value; on `200 OK`, `ui.js` keeps the optimistic DOM unless `final_order` introduces newly processed photo IDs.
8. **Unauthorized Caller**:
   - `Staff` users (`403 Forbidden`) and non-owning `Host` users (`403 Forbidden` in `listing_api` via `require_listing_manager`; `404 Not Found` in `web_ui_admin` via `managed_listing`) are rejected.

---

## Technical Implementation

### Data Models & Schema
- **Database Schema**: No migrations required. Uses existing `listing_image` columns `display_order INTEGER NOT NULL DEFAULT 0` and `is_primary BOOLEAN NOT NULL DEFAULT FALSE`.
- **`common/src/models.rs`**:
  - Extend `ListingImageResponse`:
    ```rust
    pub struct ListingImageResponse {
        pub id: Uuid,
        pub url: String,
        #[serde(default)]
        pub name: Option<String>,
        /// Whether this photo is the listing's primary card image.
        #[serde(default)]
        pub is_primary: bool,
    }
    ```
  - Add `ReorderListingImagesRequest`:
    ```rust
    /// Ordered list of processed parent photo IDs for a listing.
    #[derive(Debug, Serialize, Deserialize, Clone, ToSchema, PartialEq, Eq, Default)]
    pub struct ReorderListingImagesRequest {
        /// Photo IDs in their desired display order.
        pub image_ids: Vec<Uuid>,
    }
    ```
- **`app_api/api_core/src/models.rs`**:
  - Update `photo_images` to populate `is_primary: photo.is_primary`.
- **`db_core/src/listing/images.rs`**:
  - `pub async fn reorder_listing_images(tx: &mut sqlx::PgConnection, listing_id: Uuid, image_ids: &[Uuid]) -> Result<Vec<Uuid>>`:
    1. Bump `UPDATE listing SET updated_at = NOW() WHERE id = $1` (matching `delete_listing_image` lock order `listing` -> `listing_image` to avoid deadlocks).
    2. Lock and fetch existing processed parent photo IDs for `listing_id`:
       `SELECT id FROM listing_image WHERE listing_id = $1 AND parent_id IS NULL AND status = 'Processed' ORDER BY display_order ASC, created_at ASC FOR UPDATE`.
    3. Validate `image_ids` contains no duplicates (`DbError::ValidationError`) and every submitted ID exists in the locked set (`DbError::Sqlx(sqlx::Error::RowNotFound)` if missing, matching `delete_listing_image` and `rename_listing_image`).
    4. Build `final_order`: `image_ids` followed by any locked IDs not in `image_ids`. If `final_order.is_empty()`, return `Ok(Vec::new())` early.
    5. Convert indices with `i32::try_from` (never `.unwrap()`) and execute a single compile-time `sqlx::query!` batch update using `UNNEST($2::uuid[], $3::int4[])`:
       ```sql
       UPDATE listing_image AS li
       SET display_order = v.ord, updated_at = NOW()
       FROM UNNEST($2::uuid[], $3::int4[]) AS v(id, ord)
       WHERE li.id = v.id AND li.listing_id = $1 AND li.parent_id IS NULL
       ```
    6. Return `final_order`.
  - `pub async fn set_primary_listing_image(tx: &mut sqlx::PgConnection, listing_id: Uuid, image_id: Uuid) -> Result<()>`:
    1. Bump `UPDATE listing SET updated_at = NOW() WHERE id = $1`.
    2. Verify `image_id` is a processed parent photo on `listing_id` (`SELECT id FROM listing_image WHERE id = $1 AND listing_id = $2 AND parent_id IS NULL AND status = 'Processed' FOR UPDATE`); return `RowNotFound` if absent.
    3. Update all parent photos on `listing_id` in one statement:
       `UPDATE listing_image SET is_primary = (id = $2), updated_at = NOW() WHERE listing_id = $1 AND parent_id IS NULL`.

### API Endpoints
- **`app_api/listing_api/src/apis.rs`**:
  - `PUT /api/v1/listings/{id}/images/order`:
    - Auth: `Claims` + `authz::require_listing_manager(pool.get_ref(), &claims, listing_id, "reorder_images").await?`.
    - Body: `web::Json<common::models::ReorderListingImagesRequest>`.
    - Executes `db_listing::reorder_listing_images` in a transaction. Duplicate IDs map to an explicit `validator::ValidationError::new("INVALID_PHOTO_ORDER")` (`ApiError::ValidationError`, matching `rename_listing_image`'s `INVALID_PHOTO_NAME` pattern).
    - Responses:
      - `200 OK`: `{ "image_ids": [...] }`
      - `400 Bad Request`: duplicate photo IDs (`INVALID_PHOTO_ORDER`)
      - `403 Forbidden` / `404 Not Found`: unauthorized (`Staff` or non-owning `Host` -> `403`) or unknown listing/photo ID (`404`)
  - `PUT /api/v1/listings/{id}/images/{image_id}/primary`:
    - Auth: `Claims` + `authz::require_listing_manager(pool.get_ref(), &claims, listing_id, "set_primary_image").await?`.
    - Executes `db_listing::set_primary_listing_image` in a transaction.
    - Responses:
      - `204 No Content`
      - `403 Forbidden` / `404 Not Found`: unauthorized or photo not found on listing
  - Route registration in `configure_routes`: register `/{id}/images/order` before `/{id}/images/{image_id}`.
- **`common/src/app_client/listings.rs`** (re-exported in `common/src/app_client/mod.rs`):
  - `pub async fn reorder_listing_images(listing_id: Uuid, image_ids: &[Uuid], user_jwt: &str) -> Result<Vec<Uuid>>`
  - `pub async fn set_primary_listing_image(listing_id: Uuid, image_id: Uuid, user_jwt: &str) -> Result<()>`

### Frontend Views
- **`web_ui_admin/src/pages/listings/images.rs`**:
  - Update `photo_grid`:
    - Add an `aria-live="polite"` status region (`id="listing-photos-status"`, `class="sr-only"`) inside `#listing-photos-slot`.
    - Add `data-reorder-url=(format!("/admin/listings/{listing_id}/images/order"))` on `<ul id="listing-photos">`.
    - On each `<li data-photo=(photo.id.to_string()) draggable="true">`:
      - Add drag-handle affordance and primary indicator (`"Primary"` badge when `photo.is_primary`, or `"Set primary"` form posting to `/admin/listings/{listing_id}/images/primary` via HTMX `#listing-photos-slot` `outerHTML` swap).
      - Add accessible move buttons (`Move earlier` / `Move later`, `disabled` at `i == 0` and `i + 1 == total`) with `aria-label`s and form fallback posting to `/admin/listings/{listing_id}/images/move` (guarded by `host_or_admin` + `managed_listing`).
  - Add Topcoat handlers (all enforcing `host_or_admin(cx).await?` -> `Uuid::parse_str` -> `managed_listing(cx, &user, raw).await?`):
    - `#[page(POST "/admin/listings/{id}/images/order")]` (`reorder_images`): parses `image_ids` strictly (rejecting empty strings, trailing commas, or malformed UUIDs with `400 Bad Request`), calls `common::app_client::reorder_listing_images`, and returns updated `photo_grid` + OOB `toast` (or redirects via `see_other` for non-HTMX).
    - `#[page(POST "/admin/listings/{id}/images/move")]` (`move_image`): non-JS fallback handler taking `image_id` and `direction` (`earlier` | `later`), computing the swapped order, calling `reorder_listing_images`, and returning `photo_grid` + OOB `toast` (or `see_other`).
    - `#[page(POST "/admin/listings/{id}/images/primary")]` (`set_primary_image`): accepts `image_id`, calls `common::app_client::set_primary_listing_image`, and returns updated `photo_grid` + OOB `toast`.
- **`web_ui_common/src/assets/ui.js`**:
  - Event-delegated drag-and-drop controller on `#listing-photos` (`dragstart`, `dragover`, `dragenter`, `dragleave`, `drop`, `dragend`, ignoring `dragstart` from `input, textarea, button, form`) + click handler for `[data-photo-move]` buttons.
  - All DOM updates use safe node APIs (`insertBefore`, `textContent`, `setAttribute`, `.disabled`, `.value`, `.placeholder` — zero `innerHTML`) and `credentials: "same-origin"`.
  - Serialized single in-flight reorder queue + generation-guarded rollback:
    1. Optimistically reorder `<li>` elements in `#listing-photos`.
    2. Re-index `photo_name_form` hidden `input[name="index"]` and input `placeholder` (`"Photo N"`), and update `disabled` / `aria-label` on move buttons.
    3. Announce the move in `#listing-photos-status`.
    4. Queue `POST` of ordered `image_ids` to `data-reorder-url` (coalescing rapid subsequent moves to the latest DOM order). On `200 OK`, keep the optimistic DOM (or refresh `#listing-photos-slot` only if newly processed IDs were appended) and show a toast via `OurPlacesUi.showToast`. On failure, if no newer reorder is pending/completed, roll back to the previous DOM order/indices (or refresh on `404`) and show a generic user-facing error toast.
- **`web_ui_guest` & `web_ui_admin` preview**:
  - No structural changes required; both already consume `details.images` ordered by `display_order ASC`.

---

## Performance Considerations

- **Database**: `reorder_listing_images` uses a single `FOR UPDATE` select plus a single `UNNEST` batch `UPDATE`, executing in `O(1)` SQL round-trips regardless of gallery size (typically 5–30 photos). `set_primary_listing_image` uses one `UPDATE` statement.
- **Memory & Cold Start**: No new dependencies or large allocations; Cloud Run cold start budget (`< 300ms` p50, `< 1s` p95, `256MB` RAM) is unaffected.
- **Async Safety**: All I/O is async SQLx/reqwest; zero blocking operations on Tokio worker threads.
- **Frontend**: Event delegation in `ui.js` avoids per-card listener leaks across HTMX swaps and respects `prefers-reduced-motion`.

---

## Security Mitigations

- **IDOR / Authorization**: Both `listing_api` endpoints enforce `Claims` extraction and `authz::require_listing_manager` before touching any database rows. Both `web_ui_admin` handlers enforce `host_or_admin` + `managed_listing`.
- **Cross-Listing & Variant Tampering**: All SQL updates filter by `listing_id = $1 AND parent_id IS NULL AND status = 'Processed'`, and `reorder_listing_images` rejects any ID not belonging to that listing.
- **SQL Injection**: 100% parameterized SQLx queries (`$1`, `$2`, `UNNEST`), zero dynamic SQL string concatenation.
- **Panic & Leak Prevention**: Zero `.unwrap()` / `.expect()` in production crates; errors are logged with `tracing` and mapped to structured `ApiError` / user-facing toast messages without leaking internal details.

---

## Test Plan

- **Unit Tests (`common`, `web_ui_admin`)**:
  - `ListingImageResponse` backward-compatible deserialization (missing `is_primary` defaults to `false`).
  - `ReorderListingImagesRequest` serialization/deserialization.
  - `photo_grid` rendering and form-parsing tests in `web_ui_admin/tests/listing_photo_names.rs` verifying `draggable="true"`, `Move earlier`/`Move later` boundary `disabled` states, `0`/`1`-photo edge states, `Primary` badge / `Set primary` button, `aria-live` status region, and strict UUID-list parsing.
- **Integration Tests (`db_core`, `app_api/listing_api`)**:
  - `db_core`: `reorder_listing_images` updates `display_order`, preserves `is_primary`, handles empty `image_ids` (`&[]`), appends concurrently processed photos, rejects duplicate, variant (`parent_id IS NOT NULL`), non-`Processed`, or cross-listing IDs, and bumps `listing.updated_at` (also covered in `db_core/src/listing/updated_at_tests.rs`).
  - `db_core`: `set_primary_listing_image` updates `is_primary` without modifying `display_order` and bumps `listing.updated_at`.
  - `listing_api`: register `PUT /api/v1/listings/{id}/images/order` and `PUT /api/v1/listings/{id}/images/{image_id}/primary` in `authz_tests.rs` `writes()` (`401`, `403` for Staff and non-owning Host, `404` for deleted listing/missing photo, `200`/`204` for owner/Admin) and verify `GET /api/v1/listings/{id}` order.
- **Browser Unit & E2E Tests (`playwright/e2e/`)**:
  - `playwright/e2e/ui-js/ui-js.spec.ts`: drop-on-same-position no-op, optimistic DOM reorder + `photo_name_form` re-indexing without clobbering unsaved name input, serialized rapid-reorder queue / generation-guarded rollback on failure, and continued drag-and-drop after `#listing-photos-slot` replacement / `waitForPhotos`.
  - `playwright/e2e/admin-portal/listing-images.spec.ts` & guest portal: non-owning host `404` on `/images/order` and `/images/primary`, drag-and-drop + `Move earlier`/`Move later` persistence across reload, independent `Set primary` updating listing card thumbnail without changing gallery order, and updated gallery order on `web_ui_guest` and `web_ui_admin` preview.

---

## Acceptance Criteria

- [ ] Processed listing photos can be reordered via drag-and-drop in `web_ui_admin` with clear visual drag and drop-target feedback.
- [ ] Accessible `Move earlier` / `Move later` buttons and `aria-live` announcements work for keyboard, touch, and screen-reader users.
- [ ] Hosts and admins can independently designate any processed photo as `is_primary` without changing `display_order`, and reordering does not overwrite `is_primary`.
- [ ] Reordering and primary changes persist immediately to `db_core` via `listing_api` and survive page reloads.
- [ ] Updated photo order is reflected consistently in `web_ui_admin`, `web_ui_admin` preview, and `web_ui_guest`.
- [ ] `cargo fmt --check`, `SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D warnings`, `-D missing_docs`, workspace tests, and Playwright E2E tests pass.
