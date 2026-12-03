# Intent: Drag-and-Drop Reordering for Listing Photos (Issue #131)

## Metadata
- **Author**: Pavel Byles
- **Date**: 2026-12-03
- **Status**: Approved
- **Target Area**: Full Stack (`common`, `db_core`, `app_api/listing_api`, `web_client`, `web_ui_common`, `web_ui_admin`, `web_ui_guest`)
- **GitHub Issue**: [#131](https://github.com/pavelbyles/our_places_rs/issues/131)

---

## 1. Problem Statement & Motivation

Managing a villa's photo gallery requires curating the exact sequence of images so the most compelling shots (such as the hero exterior, oceanfront pool, and primary living spaces) appear first. Currently, `listing_image.display_order` is assigned sequentially at upload time (`MAX(display_order) + 1`), and `web_ui_admin` (`web_ui_admin/src/pages/listings/images.rs`) provides only upload, rename, and remove actions.

Without direct visual reordering, hosts and administrators cannot rearrange an existing gallery after upload—forcing them to delete and re-upload photos in the desired order, which is tedious, error-prone, and impractical for large galleries.

---

## 2. Proposed Outcome (The Vision)

1. **Visual Drag-and-Drop Gallery Reordering (`web_ui_admin` & `web_ui_common/src/assets/ui.js`)**: Hosts and administrators on `/admin/listings/{id}/edit` can drag any processed photo card in `#listing-photos` and drop it into a new position in the grid, with clear visual feedback for both the dragged card and the target drop position.
2. **Independent Primary Photo Selection**: `display_order` (gallery sequence) and `is_primary` (search/listing card cover image) remain decoupled. Hosts and admins can explicitly designate any processed photo as the primary image without forcing it to be first in the gallery.
3. **Accessible Fallback Controls**: Alongside pointer/drag-and-drop manipulation, each photo card provides per-card `Move earlier` / `Move later` (`←` / `→`) buttons (disabled at the first/last position, with descriptive `aria-label`s) and `aria-live` status announcements for keyboard, touch, and screen-reader users.
4. **Immediate Persistent Ordering (`listing_api` & `db_core`)**: Reordering or changing the primary photo persists immediately on each action (with optimistic UI and error rollback/toast) via dedicated `listing_api` endpoints, survives page reloads, and drives both the admin photo grid and the guest-facing listing gallery (`web_ui_guest` and `web_ui_admin` preview) consistently.

---

## 3. Scope Boundaries

### In Scope (MVP)
- **Drag-and-drop reordering UI (`web_ui_admin` + `web_ui_common/src/assets/ui.js`)**: Enable dragging and dropping processed photo cards within `#listing-photos` on `/admin/listings/{id}/edit`, with clear visual indicators for the dragged item and drop target/placeholder, persisting immediately on drop with optimistic UI and error rollback/toast.
- **Accessible move fallback**: Provide per-card `Move earlier` / `Move later` buttons (disabled at first/last position, with `aria-label`s like `"Move photo 2 earlier"`) and `aria-live` status announcements alongside drag-and-drop.
- **Independent primary photo selection**: Provide a per-card primary indicator and action (e.g., `Set primary` / `Primary` badge) that updates `listing_image.is_primary` independently of `display_order` and persists immediately.
- **Backend reorder & primary endpoints (`listing_api`, `db_core`, `common`, `web_client`)**: Add `host_or_admin`-authorized endpoints in `app_api/listing_api` backed by atomic `db_core` transactions to update `display_order` (rejecting unknown/cross-listing IDs while appending any concurrently added processed photos) and `is_primary`.
- **Admin portal handlers (`web_ui_admin`)**: Add routes in `web_ui_admin/src/pages/listings/images.rs` for immediate reorder and set-primary persistence, keeping `photo_name_form` indices (`index` / `"Photo N"` placeholders) accurate after reordering.
- **Cross-portal consistency**: Ensure persisted `display_order` is reflected in `web_ui_admin` (photo grid and suite photo choices), `web_ui_admin` preview, and `web_ui_guest` listing galleries.
- **Test coverage**: Unit, DB integration, and Playwright E2E tests covering `db_core`, `listing_api`, `web_ui_admin`, and `web_ui_guest`.

### Out of Scope / Non-Goals
- Reordering photos across different listings.
- Uploading new photos or changing GCS storage paths/variants during reorder.
- Third-party JavaScript drag-and-drop libraries (use lightweight native browser APIs in `web_ui_common/src/assets/ui.js`).
- Per-suite photo ordering (covered separately by Issue #133).
- Custom keyboard-only drag mode beyond standard button focus/activation (`Move earlier` / `Move later`).

---

## 4. Critical User Journeys (CUJs)

### CUJ 1: Host Reorders Listing Photos via Drag and Drop
- **Given**: A host or admin opens `/admin/listings/{id}/edit` for a listing with multiple processed photos.
- **When**: They drag a photo card and drop it into a new position in the `#listing-photos` grid.
- **Then**: Clear visual feedback highlights the dragged card and target position during the drag; on drop, the grid updates to the new sequence, persists `display_order` via `listing_api` to `db_core`, and retains the new order after a full page reload.

### CUJ 2: Accessible Keyboard / Button Reordering
- **Given**: A host or admin navigates the photo grid using keyboard focus or prefers button controls (e.g., on touch devices or with assistive technology).
- **When**: They activate a photo's move control (or keyboard reorder shortcut).
- **Then**: The photo moves to the adjacent position, the new order persists to `db_core`, and focus/status feedback remains clear and predictable.

### CUJ 3: Guest Gallery Reflects Reordered Photos
- **Given**: A host has reordered photos on `/admin/listings/{id}/edit` and saved/persisted the new order.
- **When**: A guest visits `/listings/{slug}` on `web_ui_guest` (or a host opens `/admin/listings/{id}/preview`).
- **Then**: The hero and gallery photos render in the exact updated `display_order`.

### CUJ 4: Reorder Failure & Concurrency Safety
- **Given**: A host attempts to reorder photos when a network error occurs or a photo was concurrently deleted.
- **When**: The `listing_api` reorder request fails or rejects an invalid/stale photo ID set.
- **Then**: The UI surfaces a clear error message/toast without silent data corruption, and the database transaction rolls back cleanly.

---

## 5. Affected Systems & Stakeholders

- **User Personas**:
  - **Hosts & Administrators**: Curate listing photo sequences in `web_ui_admin`.
  - **Guests**: View curated photo galleries on `web_ui_guest`.
- **System Components**:
  - `common/src/models.rs` & `common/src/app_client.rs`: Shared reorder request DTO and client method.
  - `db_core/src/listing/images.rs`: Atomic `listing_image.display_order` update query (and `is_primary` handling if applicable).
  - `app_api/listing_api/src/apis.rs`: Authenticated, `require_listing_manager`-gated reorder endpoint (e.g., `PUT`/`PATCH /api/v1/listings/{id}/images/order`).
  - `web_client/src/client.rs`: API client wrapper if used by `web_ui_admin`.
  - `web_ui_admin/src/pages/listings/images.rs`: `photo_grid` markup (draggable attributes, accessible move controls, reorder endpoint/action).
  - `web_ui_common/src/assets/ui.js`: Drag-and-drop event handlers, visual drop-target state, accessible move handling, and persistence request.
  - `web_ui_guest/src/pages/listing_detail.rs` (via `web_ui_common`): Already consumes `details.images` ordered by `display_order ASC`.
  - `playwright/e2e/`: End-to-end tests for admin drag-and-drop/accessible reorder and guest gallery order verification.

---

## 6. Constraints & Non-Negotiable Invariants

- **Monorepo Crate Boundaries**: Shared DTOs live in `common`; `web_ui_admin` and `web_ui_guest` remain strictly decoupled sibling crates; `listing_api` owns all `listing_image` mutations.
- **Authorization**: Only `Admin` or the owning `Host` (`require_listing_manager`) may reorder a listing's photos; non-owners and `Staff` must be rejected.
- **Data Integrity, Decoupling & Atomicity**: `display_order` and `is_primary` remain independent (`is_primary` is never implicitly overwritten by reordering). Reordering and primary updates execute inside PostgreSQL transactions scoped strictly to `listing_id` and `parent_id IS NULL`; `listing_api` rejects unknown/cross-listing IDs (`400`/`404`) and appends any concurrently added processed photos after the submitted order.
- **Zero Migrations**: Reuse existing `listing_image.display_order` and `is_primary` columns without adding database migrations.
- **Quality Contract (`CONSTRAINTS.md`)**:
  - Zero `.unwrap()` or `.expect()` calls in production crates (`common/`, `db_core/`, `app_api/`, `web_client/`, `web_ui_common/`, `web_ui_admin/`).
  - Zero Clippy warnings (`-D warnings`), 100% `///` doc coverage (`-D missing_docs`), and `SQLX_OFFLINE=true` compatibility (`cargo sqlx prepare --workspace --check`).
- **Image Pipeline Invariant**: Never proxy or re-upload image bytes; reorder metadata only.
- **Performance & Accessibility**: Preserve Cloud Run scale-to-zero cold-start budgets (`< 300ms` p50, `< 1s` p95), avoid layout shift during drag/drop, respect `prefers-reduced-motion`, and maintain keyboard and screen-reader accessibility.

---

## 7. Success Metrics & Signals

- **Leading Indicators**:
  - Hosts and admins can drag-and-drop any photo card in `web_ui_admin` and see clear drag/target visual feedback.
  - Accessible keyboard/button move controls reorder photos and persist identically.
  - Reordered `display_order` persists to `db_core` via `listing_api`, survives page reloads, and appears in the same order on `web_ui_guest`.
  - All workspace unit/integration tests, `cargo fmt --check`, `cargo clippy --workspace --all-features -- -D warnings`, `-D missing_docs`, and Playwright E2E tests pass.
- **Lagging Indicators**:
  - Fewer photo delete-and-reupload cycles by hosts during listing onboarding and maintenance.

---

## 8. Resolved Decisions (Formerly Open Questions)

- [x] **Primary Image Synchronization (`is_primary`)**: Gallery order (`display_order`) and primary card image (`is_primary`) remain decoupled; users explicitly choose which photo is primary via a dedicated control.
- [x] **Save Timing**: Reordering and primary selection persist immediately on drop/action with optimistic UI and error rollback/toast.
- [x] **Partial / Stale Photo Lists**: `listing_api` rejects unknown/cross-listing IDs (`400`/`404`) and appends any newly processed listing photos not present in the submitted list after the submitted order.
- [x] **Mobile / Touch & Accessibility Fallback UX**: Per-card `Move earlier` / `Move later` buttons (disabled at boundaries, with `aria-label`s) plus `aria-live` announcements.
