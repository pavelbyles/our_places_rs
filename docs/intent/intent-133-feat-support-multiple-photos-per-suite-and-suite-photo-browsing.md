# Intent: Support Multiple Photos per Suite and Suite Photo Browsing (Issue #133)

## Metadata
- **Author**: Pavel Byles
- **Date**: 2026-12-02
- **Status**: Approved
- **Target Area**: Frontend / Shared Domain (`common`, `web_ui_common`, `web_ui_admin`, `web_ui_guest`)
- **GitHub Issue**: [#133](https://github.com/pavelbyles/our_places_rs/issues/133)

---

## 1. Problem Statement & Motivation

Currently, each suite or bedroom in a property listing (`SuiteItem` in `common/src/listing_details/mod.rs`) stores only a single `image_id: Option<Uuid>`, and the admin listing editor (`web_ui_admin/src/pages/listings/suite_field.rs`) renders a single `<select>` dropdown per suite slot.

Luxury villas feature spacious suites with multiple distinct selling points—such as the main bedroom, oceanfront balcony, en-suite soaking tub, and private lounge area. Restricting each suite to one photo prevents guests from inspecting the full suite experience before booking and forces hosts to rely on the unstructured full-property photo gallery, where room context is lost.

---

## 2. Proposed Outcome (The Vision)

1. **Multi-Photo Selection & Ordering (`web_ui_admin`)**: Hosts and administrators can visually browse the listing's uploaded photos in the suite editor, attach up to 10 photos to each suite, remove photos, and arrange their display order (with the first photo serving as the suite's cover photo). The visual picker submits a single ordered comma-separated `suite_{n}_images` field driven by `ui.js` (omitting/clearing photo IDs when a listing has no photos, so cloned listings naturally start clean).
2. **Suite Photo Browsing (`web_ui_guest` & `web_ui_admin` Preview via `web_ui_common`)**: Guests on `/listings/{slug}` and hosts/admins on `/admin/listings/{id}/preview` can step or swipe through all photos assigned to a suite using an inline CSS `scroll-snap` horizontal carousel on the suite card (native mobile touch swipe, previous/next controls, and photo count indicator—remaining swipeable even if JS is off) and click any suite photo to open the full-screen `data-lightbox` viewer scoped to that suite's photos.
3. **Backward-Compatible Data Model (`common`)**: `SuiteItem` stores and serializes canonical `"image_ids": [...]` on save while transparently deserializing legacy single `"image_id"` entries on read, with pure schema validation in `common` (`MAX_SUITE_PHOTOS = 10`, silent deduplication within a suite on parse/deserialize), render-time filtering for missing/deleted photos, and zero database schema migrations.

---

## 3. Scope Boundaries

### In Scope (MVP)
- **`SuiteItem` data model evolution**: Evolve `SuiteItem` in `common/src/listing_details/mod.rs` to store `image_ids: Vec<Uuid>`, serialize only canonical `"image_ids": [...]` on save, and transparently deserialize legacy single `"image_id": Option<Uuid>` entries in `listing_details` JSONB.
- **Per-suite limits, validation & reuse rules**: Enforce pure schema validation in `common` with `MAX_SUITE_PHOTOS = 10` per suite, silently deduplicate photo IDs within a single suite on parse/deserialize, and allow the same listing photo to be reused across multiple suites (for example, a shared terrace or adjoining bathroom).
- **Visual suite photo picker (`web_ui_admin`)**: Replace the single-photo `<select>` in `suite_field.rs` (backed by thumbnail URLs from `images.rs`) with a visual thumbnail picker driven by `ui.js` featuring selected-photo previews, a cover-photo indicator on the first item, add/remove controls, and ordering controls (move left/right or set as cover), submitting a single ordered comma-separated `suite_{n}_images` field (fitting `ListingFields.slots: BTreeMap<String, String>`) and clearing/omitting photo IDs when a listing has no photos (such as cloned listings).
- **Suite card carousel & scoped lightbox (`web_ui_common`)**: Update `suite_card` / `suites_grid` (`suite_card.rs`), `suites_with_photos` (`domain/listing_detail.rs`), and `web_ui_common/src/assets/ui.js` so multi-photo suites render an inline CSS `scroll-snap` horizontal track (native mobile touch swipe, swipeable even when JS is off) with prev/next controls and a photo-count indicator, and clicking opens the full-screen lightbox scoped to that suite's photos. Because `web_ui_common` is shared, both `web_ui_guest` and `web_ui_admin` preview receive this behavior identically.
- **Graceful edge-case rendering**: Filter out deleted or missing listing photo IDs at render time without panicking (avoiding a `listing_api` DB ownership rejection that would break same-page delete-then-save); render single-photo suites cleanly without unnecessary carousel controls; preserve the existing placeholder box for 0-photo suites.
- **Test coverage**: Unit, component, and Playwright E2E tests covering `common`, `web_ui_common`, `web_ui_admin`, and `web_ui_guest`.

### Out of Scope / Non-Goals
- Uploading new image files directly from within a suite editor slot (photos continue to be uploaded via the listing's existing GCS V4 signed URL uploader).
- Per-suite photo captions distinct from each listing photo's existing name (`ListingImageResponse.name`).
- PostgreSQL schema migrations or new relational join tables (`suites` remains stored in `listing.listing_details` JSONB).
- Third-party JavaScript carousel or lightbox libraries (continue extending lightweight vanilla JS in `web_ui_common/src/assets/ui.js`).
- Automated AI room tagging or auto-assignment of uploaded photos to suites.

---

## 4. Critical User Journeys (CUJs)

### CUJ 1: Host Assigns, Orders, and Previews Multiple Suite Photos
- **Given**: A host or admin opens `/admin/listings/{id}/edit` on a listing with multiple uploaded photos.
- **When**: They open a suite slot, visually select multiple photos (e.g., bedroom, balcony, en-suite bathroom), reorder them to choose the cover photo, and click `"Save changes"`, then open `/admin/listings/{id}/preview`.
- **Then**: All selected photos persist in the chosen order; the preview page renders the suite card with the chosen cover photo, inline carousel controls, and a working suite-scoped full-screen lightbox.

### CUJ 2: Guest Browses Suite Photos Inline and in Full-Screen Lightbox
- **Given**: A guest visits `/listings/{slug}` where a suite has multiple assigned photos.
- **When**: The guest clicks the inline next/previous controls on the suite card, then clicks the suite photo to open the full-screen lightbox and navigates with arrow buttons or keyboard arrow keys.
- **Then**: The inline carousel cycles through that suite's photos with an accurate counter, and the lightbox displays only that suite's photos with responsive high-resolution sources and existing photo captions.

### CUJ 3: Legacy Single-Photo Suite Backward Compatibility
- **Given**: An existing listing in PostgreSQL stores `"suites": [{ ..., "image_id": "<uuid>" }]` in `listing_details` JSONB.
- **When**: A guest views `/listings/{slug}`, or a host loads and re-saves `/admin/listings/{id}/edit`.
- **Then**: The legacy photo renders on the guest page (without multi-photo carousel controls), pre-populates as the single selected photo in the admin suite editor, and saves without data loss.

### CUJ 4: Deleting a Listing Photo Referenced by a Suite
- **Given**: A listing photo is assigned to one or more suites, and the host deletes that photo from the listing's photo grid.
- **When**: The guest page or admin preview/edit page renders afterwards.
- **Then**: Missing photo IDs are ignored safely without errors or broken `<img>` elements; remaining suite photos continue to render in order.

### CUJ 5: Per-Suite Cap and Cross-Suite Photo Reuse
- **Given**: A listing has 12+ uploaded photos and 2 suites.
- **When**: A host attempts to assign more than 10 photos to one suite, and also assigns the same shared-balcony photo to both Suite 1 and Suite 2.
- **Then**: The 10-photo per-suite limit is clearly enforced (UI and server validation), while reusing the same photo across distinct suites succeeds.

---

## 5. Affected Systems & Stakeholders

- **User Personas**:
  - **Guests**: Browse suite-by-suite photography on `web_ui_guest` before booking.
  - **Hosts & Administrators**: Select, order, remove, and preview suite photos in `web_ui_admin`.
- **System Components**:
  - `common/src/listing_details/mod.rs`: `SuiteItem`, `MAX_SUITE_PHOTOS` (`10`), `SuiteError`, `validate_suites`, and backward-compatible JSONB deserialization for `image_id` / `image_ids`.
  - `web_ui_admin/src/pages/listings/images.rs`: Extend `suite_photo_choices` (or companion photo descriptor) to provide thumbnail URLs alongside photo IDs and labels.
  - `web_ui_admin/src/pages/listings/suite_field.rs` & `form.rs`: Visual thumbnail picker, add/remove/reorder UX, `suite_fields`, `parse_suites`, and `ListingFields.slots` (`BTreeMap<String, String>`) encoding compatibility.
  - `web_ui_common/src/components/domain/listing_detail.rs`: Update `suites_with_photos` to resolve an ordered `Vec` of suite photos (URLs and captions/alt text) filtered against `details.images`.
  - `web_ui_common/src/components/suite_card.rs`: Update `suite_card` and `suites_grid` to render inline carousel controls and suite-scoped `data-lightbox-group` / `data-lightbox` hooks.
  - `web_ui_common/src/assets/ui.js`: Add inline suite carousel stepping and wire per-suite lightbox navigation (preserving existing full-listing gallery lightbox behavior).
  - `web_ui_guest/src/pages/listing_detail.rs` & `web_ui_admin/src/pages/listings/preview.rs`: Consumers of `web_ui_common`'s shared listing detail view; update tests as needed.
  - `playwright/e2e/`: Add end-to-end coverage for admin multi-photo suite editing and guest suite photo browsing.

---

## 6. Constraints & Non-Negotiable Invariants

- **Monorepo Crate Boundaries**: Shared domain types and validation live in `common`; shared UI components live in `web_ui_common`; `web_ui_guest` and `web_ui_admin` remain strictly decoupled sibling crates.
- **Backward Compatibility, Canonical Write Shape & Zero Migrations**: Existing `listing_details.suites[*].image_id` JSONB payloads must continue to deserialize transparently on read, while saves write only canonical `"image_ids": [...]` without requiring a database migration.
- **Pure Validation & Same-Page Delete Safety**: Validation stays pure and stateless in `common` (cap at 10, silent deduplication within a suite) with render-time filtering for missing/deleted photos in `web_ui_common`—avoiding a `listing_api` DB ownership check so same-page delete-then-save on `/admin/listings/{id}/edit` never fails.
- **Form Encoding & Clone Behavior**: `ListingFields.slots` deserializes URL-encoded form submissions via `serde_urlencoded` into `BTreeMap<String, String>`; suite photo IDs submit as a single ordered comma-separated `suite_{n}_images` field driven by `ui.js`, and the suite editor omits/clears `suite_{n}_images` when a listing has no photos (such as cloned listings).
- **Quality Contract (`CONSTRAINTS.md`)**:
  - Zero `.unwrap()` or `.expect()` calls in production crates (`common/`, `web_ui_common/`, `web_ui_admin/`, `web_ui_guest/`).
  - Monadic `Result<T, E>` / `Option<T>` error propagation and pure validation helpers.
  - 100% `///` doc coverage (`-D missing_docs`) and zero Clippy warnings (`-D warnings`).
- **Image Pipeline Invariant**: Reuse existing GCS responsive image variants (`mobile`, `tablet`, `desktop`, `highres`) via `<picture>` / `srcset`; never stream or proxy raw image bytes through Actix or Topcoat.
- **Performance & Accessibility**: Preserve Cloud Run scale-to-zero cold-start budgets (`< 300ms` p50, `< 1s` p95), avoid layout shift on suite cards, respect `prefers-reduced-motion`, and ensure keyboard accessibility, ARIA labels, and native `<dialog>` focus management.

---

## 7. Success Metrics & Signals

- **Leading Indicators**:
  - 100% of existing listings with legacy single `image_id` suite entries load, render, and save without data loss.
  - Hosts can attach, remove, and reorder up to 10 photos per suite in `web_ui_admin`.
  - Guests can browse multi-photo suites inline on suite cards and via suite-scoped full-screen lightbox on desktop and mobile viewports.
  - All workspace unit/integration tests, `cargo fmt --check`, `cargo clippy --workspace --all-features -- -D warnings`, `-D missing_docs`, and Playwright E2E tests pass.
- **Lagging Indicators**:
  - Increased guest engagement with suite cards and photo viewers on listing detail pages.
  - Fewer pre-booking guest enquiries requesting additional bedroom or bathroom photos.

---

## 8. Open Questions & Policy Concerns

- [x] **Canonical JSONB serialization on re-save**: Resolved — serialize only `"image_ids": [...]` on save (one canonical field; legacy `"image_id"` continues to deserialize transparently on read).
- [x] **Duplicate photo IDs in API validation**: Resolved — pure schema validation in `common` enforcing `MAX_SUITE_PHOTOS = 10` with silent deduplication within a suite on parse/deserialization.
- [x] **Form encoding & no-JS fallback in `web_ui_admin`**: Resolved — single ordered comma-separated `suite_{n}_images` field driven by `ui.js` (fitting `BTreeMap<String, String>` and matching the existing photo uploader and map picker).
- [x] **Mobile touch swipe on inline suite carousels**: Resolved — CSS `scroll-snap` horizontal track + prev/next tap controls + click-to-lightbox (native mobile touch swipe and swipeable even without JS).
- [x] **Backend ownership verification in `listing_api`**: Resolved — keep pure schema validation in `common` and render-time filtering for missing/deleted photos in `web_ui_common` (avoids failing saves when a host deletes a photo on the same `/edit` page before clicking `"Save changes"`).
- [x] **Listing clone behavior**: Resolved — cloned listings have no uploaded photos, so the suite editor omits/clears `suite_{n}_images` when `photos.is_empty()`.
