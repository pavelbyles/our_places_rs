# Implementation Plan: Support Multiple Photos per Suite and Suite Photo Browsing (#133)

**Spec Reference:** [`docs/specs/spec-133-feat-support-multiple-photos-per-suite-and-suite-photo-browsing.md`](../docs/specs/spec-133-feat-support-multiple-photos-per-suite-and-suite-photo-browsing.md)
**Intent Reference:** [`docs/intent/intent-133-feat-support-multiple-photos-per-suite-and-suite-photo-browsing.md`](../intent/intent-133-feat-support-multiple-photos-per-suite-and-suite-photo-browsing.md)
**Baseline Commit:** `00965307`
**Branch:** `feat/133-support-multiple-photos-per-suite-and-suite-photo-bro`

> **Engineering Review Status**: LOCKED
> **Review Date**: 2026-12-02
> **Review Panel**: Lead Architect, Edge Case Analyst, Security Reviewer, DB Guardian, QA Strategist

## Cross-Cutting Rules (Apply to Every Task)
- **Task Gates (`CONSTRAINTS.md`):** After each task run `cargo fmt --check`, `topcoat fmt --check <modified UI files>` (scoped to modified files so pre-existing formatting drift elsewhere is not touched), `SQLX_OFFLINE=true cargo clippy -p <touched crates> --all-targets --all-features -- -D warnings`, and `SQLX_OFFLINE=true cargo clippy -p <touched crates> --all-features -- -D missing_docs`. Every new public struct, enum, variant, field, and function requires a `///` doc comment.
- **Panic & CSP Hygiene:** Zero `.unwrap()` or `.expect()` in production crates (`common/`, `web_ui_common/src`, `web_ui_guest/src`, `web_ui_admin/src`) — including inline `#[cfg(test)]` blocks scanned by `CONSTRAINTS.md`; zero inline `onclick`, zero inline `style="..."`, zero `innerHTML` (use `replaceChildren()` + `createElement` + `textContent`), and zero `querySelector` string interpolation with photo/group IDs in `ui.js`.

## Dependency DAG

```text
Task 1 (common SuiteItem) ────────┬──────────────────────────────┐
                                  ▼                              ▼
Task 2 (ui.js carousel/lightbox) ─┼─► Task 3 (suite_card + SSR)  │
         │                        │       │                      │
         └─► Task 4 (ui.js picker)┼───────┼──────────────────────┼─► Task 5 (web_ui_admin)
                                          │                      │       │
                                          └──────────────────────┴───────┴─► Task 6 (E2E + Gates)
```

## Tasks

- [x] **Task 1: Backward-Compatible Multi-Photo `SuiteItem` Model (`common`)**
  - **Scope:** M
  - **Description:** Add `pub const MAX_SUITE_PHOTOS: usize = 10;`, `SuiteError::Photos(usize)`, replace `SuiteItem.image_id: Option<Uuid>` with `pub image_ids: Vec<Uuid>`, add `pub fn cover_image_id(&self) -> Option<Uuid>`, implement custom `Deserialize` via internal `RawSuiteItem` (transparently reading legacy `image_id`, letting explicit `image_ids` take precedence, silently deduplicating UUIDs in first-seen order), keep `Serialize` emitting only canonical `"image_ids"`, and enforce `suite.image_ids.len() <= MAX_SUITE_PHOTOS` in `validate_suites` (`common/src/listing_details/mod.rs`). In `validate_suites_section(details: &Value)`, validate raw JSON array bounds **before** deserializing (reject with `INVALID_SUITES` if raw `"suites"` array has `len() > MAX_SUITES` or any raw suite object's `"image_ids"` array has `raw_len > MAX_SUITE_PHOTOS`) so direct `listing_api` callers cannot bypass the cap with thousands of duplicate UUIDs. Apply minimal 1-line mechanical compile/serde updates across existing callers (`web_ui_common/src/components/domain/listing_detail.rs`, `web_ui_common/tests/components.rs`, `web_ui_admin/src/pages/listings/suite_field.rs`, `web_ui_admin/tests/listing_suites.rs`, `web_ui_guest/src/pages/listing_detail.rs`). Add unit tests in `common` (without `.unwrap()`/`.expect()`) covering legacy/canonical deserialization, `cover_image_id()`, dedupe-preserving-order, `validate_suites` 10-vs-11 cap, `validate_listing_details` rejecting 11 repeated copies of the same UUID (`code == "INVALID_SUITES"`), accepting `["a", "b", "a"]`, and rejecting malformed `image_ids` elements.
  - **Files Touched:**
    - `common/src/listing_details/mod.rs`
    - `web_ui_common/src/components/domain/listing_detail.rs` (mechanical compile adapter)
    - `web_ui_common/tests/components.rs` (mechanical compile adapter)
    - `web_ui_admin/src/pages/listings/suite_field.rs` (mechanical compile adapter)
    - `web_ui_admin/tests/listing_suites.rs` (mechanical compile adapter)
    - `web_ui_guest/src/pages/listing_detail.rs` (mechanical compile adapter)
  - **Acceptance Criteria:**
    - [x] Legacy `"image_id": "<uuid>"` deserializes into `vec![uuid]`; `"image_id": null` and omitted field deserialize into `Vec::new()`; explicit `"image_ids"` takes precedence over `"image_id"`.
    - [x] Duplicate UUIDs in `"image_ids"` are silently deduplicated preserving first-seen order; `Serialize` emits `"image_ids"` only (never `"image_id"`).
    - [x] `validate_suites_section` rejects raw `"suites"` arrays `> MAX_SUITES` and raw `"image_ids"` arrays `> MAX_SUITE_PHOTOS` (even when all UUIDs are identical); `validate_suites` accepts `10` distinct UUIDs and rejects `11` with `SuiteError::Photos(n)`.
    - [x] Full workspace compiles (`SQLX_OFFLINE=true cargo check --workspace --all-features --tests`) and affected crates pass tests and clippy with zero warnings and zero `.unwrap()`/`.expect()` in `common`.
  - **Verification Command:** `cargo test -p common && cargo test -p web_ui_common -p web_ui_admin -p web_ui_guest && SQLX_OFFLINE=true cargo check --workspace --all-features --tests && SQLX_OFFLINE=true cargo clippy -p common -p web_ui_common -p web_ui_admin -p web_ui_guest --all-targets --all-features -- -D warnings && SQLX_OFFLINE=true cargo clippy -p common --all-features -- -D missing_docs`
  - **Dependencies:** None

- [x] **Task 2: Scoped Lightbox & Scroll-Snap Carousel JS (`web_ui_common`, `playwright/ui-js`)**
  - **Scope:** S
  - **Description:** Update `web_ui_common/src/assets/ui.js` to: (1) track `activeLightboxGroup` when `[data-lightbox-index]` is clicked inside any `[data-lightbox-group]`, validate `activeLightboxGroup && activeLightboxGroup.isConnected && activeLightboxGroup.getAttribute("data-lightbox-group") === viewer.id` via `getAttribute` (no `querySelector` string interpolation, falling back safely), guard `if (!Number.isFinite(index)) return;` and clear `data-broken` on `#photo-viewer-img` in `showPhoto`, set `stepper.hidden = items.length <= 1`, and short-circuit `stepPhoto` when `items.length <= 1`; (2) in `updateCarousel(root)`, guard `if (total <= 0 || slideWidth <= 0) return;` before updating `[data-carousel-counter]` (`"i / N"`) so closed `<details>` never display `"NaN / N"`; (3) in `stepCarousel(root, dir)`, guard `if (distance <= 0) return;`, compute discrete target slide index (clamped `0..slides.length - 1`, tracking pending target index during smooth scroll so rapid double-clicks under `snap-x snap-mandatory` advance cleanly), and call `track.scrollTo({ left: targetIndex * distance, behavior: reduceMotion && reduceMotion.matches ? "instant" : "smooth" })`; and (4) add a capture-phase `toggle` listener guarding `event.target instanceof HTMLDetailsElement && event.target.open` to run `updateCarousel` on descendant `[data-carousel]` roots. Expand `playwright/e2e/ui-js/ui-js.spec.ts` covering: hero (`N`) ↔ multi-photo suite (`K`) ↔ 1-photo suite (`1`, hidden steppers, `ArrowRight` no-op) ↔ hero (steppers restored) + `data-caption`; clicking `[data-carousel-step]` does not open `#photo-viewer`; closed `<details>` avoids `NaN / N` and reveals arrows when toggled open; rapid clicks advance multiple slides; and `prefers-reduced-motion: reduce` uses `"instant"`.
  - **Files Touched:**
    - `web_ui_common/src/assets/ui.js`
    - `playwright/e2e/ui-js/ui-js.spec.ts`
  - **Acceptance Criteria:**
    - [x] Clicking a `[data-lightbox-index]` inside one of multiple `[data-lightbox-group="photo-viewer"]` groups scopes `#photo-viewer` stepping and keyboard navigation to that clicked group only, and restores properly when switching back to another group.
    - [x] Opening a 1-photo group hides `[data-lightbox-step]` buttons and ignores `ArrowLeft`/`ArrowRight`; opening a multi-photo group reveals them.
    - [x] `[data-carousel]` updates `[data-carousel-counter]` without `NaN` inside closed `<details>`, reveals overflow arrows when `<details>` opens, advances cleanly on rapid clicks, uses `"instant"` under reduced motion, and does not open `#photo-viewer` on arrow clicks.
  - **Verification Command:** `devenv shell test-e2e --project=ui-js-chromium playwright/e2e/ui-js/ui-js.spec.ts`
  - **Dependencies:** None

- [x] **Task 3: Multi-Photo Suite Cards & Photo Resolution (`web_ui_common`, `web_ui_guest`)**
  - **Scope:** M
  - **Description:** Define documented `pub struct SuiteCardPhoto { pub url: String, pub alt: String, pub caption: Option<String> }` in `web_ui_common/src/components/suite_card.rs` and update `suite_card` / `suites_grid`: add `min-w-0` on `<article data-suite="">` (preventing 2-column CSS Grid blowout); 0 photos renders unchanged placeholder; 1 photo renders clickable `data-lightbox-group="photo-viewer"` button without carousel arrows/counter; 2+ photos renders `[data-carousel]` (`min-w-0`) with CSS `scroll-snap` `[data-carousel-track]` (`motion-safe:scroll-smooth`, `data-lightbox-group="photo-viewer"`), slides with `overflow-hidden block border-0 p-0` (preventing `group-hover:scale-105` seam bleed), sibling `[data-carousel-step="-1"|"1"]` arrows (server-rendered `hidden`), and sibling `[data-carousel-counter]` badge (`1 / N`). Update `suites_with_photos` in `web_ui_common/src/components/domain/listing_detail.rs` to index `details.images` once in a `HashMap<Uuid, ...>` ($O(M)$) and resolve ordered `Vec<SuiteCardPhoto>` (skipping missing/deleted IDs, supporting cross-suite reuse, using `photo_label` for `alt` and trimming whitespace-only `ListingImageResponse.name` to `None` for `caption`). Always render prev/next `[data-lightbox-step]` buttons inside `#photo-viewer` so `ui.js` toggles them dynamically per active group. Update component & resolver tests in `web_ui_common/tests/components.rs` (including `#photo-viewer` steppers rendered when `images.len() == 1`) and `web_ui_guest/src/pages/listing_detail.rs` (zero `.unwrap()`/`.expect()`).
  - **Files Touched:**
    - `web_ui_common/src/components/suite_card.rs`
    - `web_ui_common/src/components/domain/listing_detail.rs`
    - `web_ui_common/tests/components.rs`
    - `web_ui_guest/src/pages/listing_detail.rs`
  - **Acceptance Criteria:**
    - [x] `suites_with_photos` preserves `suite.image_ids` order, omits unknown/deleted IDs, trims whitespace-only captions to `None`, resolves `alt`, and supports reusing one photo across multiple suites.
    - [x] `suite_card` renders placeholder for 0 photos, single lightbox trigger (no carousel chrome) for 1 photo, and `min-w-0` + `motion-safe:scroll-smooth` track + overflow-clipped slides + arrows + `1 / N` counter + lightbox triggers for 2+ photos.
    - [x] `#photo-viewer` renders prev/next `[data-lightbox-step]` controls unconditionally (verified even when `images.len() == 1`).
  - **Verification Command:** `topcoat fmt --check web_ui_common/src/components/suite_card.rs web_ui_common/src/components/domain/listing_detail.rs && cargo test -p web_ui_common -p web_ui_guest && SQLX_OFFLINE=true cargo clippy -p web_ui_common -p web_ui_guest --all-targets --all-features -- -D warnings && SQLX_OFFLINE=true cargo clippy -p web_ui_common -p web_ui_guest --all-features -- -D missing_docs`
  - **Dependencies:** Task 1, Task 2

- [x] **Task 4: Admin Suite Photo Picker Client Logic (`web_ui_common`, `playwright/ui-js`)**
  - **Scope:** S
  - **Description:** Add delegated `[data-suite-photo-picker]` click handlers to `web_ui_common/src/assets/ui.js` (strict CSP, zero inline handlers, zero `innerHTML`, zero `querySelector` string interpolation with photo IDs — build an option lookup map by iterating `picker.querySelectorAll("[data-suite-photo-option]")` and reading `getAttribute`). Support toggling `[data-suite-photo-option]` photos up to `data-max-photos` (`10`), reordering via `[data-suite-photo-move="-1"|"1"]` with bounds checking on `targetIndex` (keeping `"Cover"` badge on index 0 and disabling boundary arrows), removing via `[data-suite-photo-remove]`, filtering selected IDs against present option keys, validating `thumbUrl` scheme (`https://`, `http://`, or `/` excluding protocol-relative `//`) before setting `img.src`, setting `btn.type = "button"` on all created move/remove buttons, rebuilding `[data-suite-selected-list]` via `replaceChildren()` + `createElement` + `textContent`, restoring keyboard focus after move/remove, and syncing `[data-suite-images-input]` CSV, `[data-suite-photo-count]` (`N / 10`), `aria-pressed`, and unselected option `disabled` state at cap. Expand `playwright/e2e/ui-js/ui-js.spec.ts` covering add/remove/reorder, 10/10 cap disable & deselect re-enable, two independent pickers on one page (cross-suite reuse), malformed/unknown initial CSV IDs without `DOMException`, and HTML-like photo labels rendered safely as text.
  - **Files Touched:**
    - `web_ui_common/src/assets/ui.js`
    - `playwright/e2e/ui-js/ui-js.spec.ts`
  - **Acceptance Criteria:**
    - [x] Clicking `[data-suite-photo-option]` toggles photo membership and updates `[data-suite-images-input]` CSV, `[data-suite-photo-count]`, and `aria-pressed` without selector injection on malformed IDs.
    - [x] Reordering via `[data-suite-photo-move]` moves items left/right with bounds checks, keeps `"Cover"` badge on index 0, disables boundary move arrows, and restores keyboard focus.
    - [x] Reaching `data-max-photos` (`10`) disables unselected options and deselecting re-enables them; two pickers on one page operate independently; malicious labels and untrusted `thumbUrl` schemes are neutralized.
  - **Verification Command:** `devenv shell test-e2e --project=ui-js-chromium playwright/e2e/ui-js/ui-js.spec.ts`
  - **Dependencies:** Task 2

- [x] **Task 5: Admin Visual Suite Thumbnail Picker, Form Parsing & Clone Safety (`web_ui_admin`)**
  - **Scope:** M
  - **Description:** Replace `pub type SuitePhoto = (String, String)` in `web_ui_admin/src/pages/listings/suite_field.rs` with documented `pub struct SuitePhoto { pub id: String, pub label: String, pub thumbnail_url: String }`. Update `suite_photo_choices` in `web_ui_admin/src/pages/listings/images.rs` to populate `thumbnail_url` via `variant_url(&p.url, "thumbnail").unwrap_or_else(|| p.url.clone())`. Update `suite_fields` to emit `suite_{n}_images` CSV. Update `parse_suites` to enforce pre-parse bounds (reject raw byte length `> 1024` or raw non-empty token count `> MAX_SUITE_PHOTOS` immediately with `"Suite {n} can have at most 10 photos."`), track `had_invalid` per suite so `"Choose valid photos from the list for suite {n}."` is emitted at most once per suite, and deduplicate UUIDs in order. Update `suite_fieldset` to filter/deduplicate parsed IDs strictly against `photos` **before** rendering `[data-suite-images-input]` (`selected_csv`), `[data-suite-selected-list]`, and `[data-suite-photo-count]` (self-healing deleted/stale IDs on next save), emit SSR `disabled` states on boundary move buttons and at-cap unselected options, use `min-w-0 truncate` on selected labels and `max-h-72 overflow-y-auto` on the `<details>` grid, and omit/disable `suite_{n}_images` when `photos.is_empty()`. Extract pure `ListingFields::for_clone(&source)` in `form.rs` (stripping `suite_*_images` from `slots`) for `clone_listing_page`, and strip `suite_*_images` in `create_listing` (`POST /admin/listings`) in `create.rs`. Update and add `#[tokio::test]` render tests for `suite_fieldset` (validation-error preservation, empty photos, stale-ID filtering) and unit tests for `ListingFields::for_clone` and `parse_suites` bounds in `web_ui_admin/tests/listing_suites.rs` and `web_ui_admin/tests/listing_photo_names.rs`.
  - **Files Touched:**
    - `web_ui_admin/src/pages/listings/suite_field.rs`
    - `web_ui_admin/src/pages/listings/images.rs`
    - `web_ui_admin/src/pages/listings/form.rs`
    - `web_ui_admin/src/pages/listings/create.rs`
    - `web_ui_admin/tests/listing_suites.rs`
    - `web_ui_admin/tests/listing_photo_names.rs`
  - **Acceptance Criteria:**
    - [x] `suite_fields` populates `suite_{n}_images` from both legacy `image_id` and multi-photo `image_ids`; `parse_suites` enforces pre-parse bounds (`<= 1024` bytes, `<= 10` raw tokens), emits at most one invalid-UUID error per suite, and preserves order.
    - [x] `suite_fieldset` filters stale/deleted UUIDs from `selected_csv`, `[data-suite-selected-list]`, and `[data-suite-photo-count]`, emits SSR `disabled` boundary/cap attributes, preserves selections on form re-render, and omits/disables `suite_{n}_images` when `photos.is_empty()`.
    - [x] `ListingFields::for_clone` and `create_listing` (`POST /admin/listings`) strip `suite_*_images` from `slots`.
  - **Verification Command:** `topcoat fmt --check web_ui_admin/src/pages/listings/suite_field.rs web_ui_admin/src/pages/listings/images.rs web_ui_admin/src/pages/listings/create.rs web_ui_admin/src/pages/listings/form.rs && cargo test -p web_ui_admin && SQLX_OFFLINE=true cargo clippy -p web_ui_admin --all-targets --all-features -- -D warnings && SQLX_OFFLINE=true cargo clippy -p web_ui_admin --all-features -- -D missing_docs`
  - **Dependencies:** Task 1, Task 4

- [x] **Task 6: Playwright E2E Coverage & Full Workspace Quality Gate (`playwright`, workspace)**
  - **Scope:** S
  - **Description:** Using `createListingCopy()` + `psql` inserting 3+ processed `listing_image` rows (named + unnamed) so parallel E2E workers never mutate shared `The Courtyard Studio`, add E2E tests in: (1) `playwright/e2e/admin-portal/listings-admin.spec.ts` covering multi-photo Suite 1 selection, cover reordering, save/reload persistence, `/admin/listings/{id}/preview` carousel/lightbox parity, **AC #4 delete-then-save** (delete one assigned photo via `#listing-photos-slot`, save, verify guest/preview renders remaining photos without broken `<img>`), and extending `'pre-fills the studio when cloning'` to verify empty suite photo selections; and (2) `playwright/e2e/guest-portal/listing-detail.spec.ts` covering untouched seeded single-photo suite (no carousel chrome), inline multi-photo suite carousel stepping & counter update (verifying `[data-carousel-step]` does not open `#photo-viewer`), suite-scoped `#photo-viewer` navigation (buttons, `ArrowRight`, `Escape`, captions), mobile (`390x844`) zero horizontal overflow (`scrollWidth === clientWidth`), and zero CSP errors. Execute the isolated CI-mirrored Rust sanity gates (`CONSTRAINTS.md` §2) and Playwright E2E gates separately.
  - **Files Touched:**
    - `playwright/e2e/admin-portal/listings-admin.spec.ts`
    - `playwright/e2e/guest-portal/listing-detail.spec.ts`
  - **Acceptance Criteria:**
    - [x] Admin E2E verifies multi-photo suite selection, cover reordering, save/reload persistence, `/admin/listings/{id}/preview` parity, delete-then-save resiliency (AC #4), and empty suite photos on clone.
    - [x] Guest E2E verifies seeded 1-photo suite without carousel chrome, inline suite carousel stepping, suite-scoped lightbox navigation (button + keyboard + Escape), mobile `390x844` zero horizontal overflow, and zero CSP errors.
    - [x] All `CONSTRAINTS.md` §2 Rust sanity gates (isolated backend/UI test split, formatting, SQLx offline check/prepare, clippy `-D warnings` and `-D missing_docs`, zero `.unwrap()`/`.expect()` in new production/inline-test diff) and Chromium Playwright E2E gates pass (`ui-js-firefox` blocked locally by missing host GTK/X11/`libstdc++.so.6` shared libraries).
  - **Verification Command:**
    - *Rust Sanity Gate:* `cargo fmt --check && topcoat fmt --check web_ui_common/src/components/suite_card.rs web_ui_common/src/components/domain/listing_detail.rs web_ui_admin/src/pages/listings/suite_field.rs web_ui_admin/src/pages/listings/images.rs web_ui_admin/src/pages/listings/create.rs web_ui_admin/src/pages/listings/form.rs && SQLX_OFFLINE=true cargo check --workspace --all-features --tests && SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D warnings && SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D missing_docs && ! git diff 00965307 -- app_api/ common/ db_core/ web_client/src web_ui_common/src web_ui_guest/src web_ui_admin/src | rg -q '^\+.*\.(unwrap|expect)\(' && cargo sqlx prepare --workspace --check && cargo test --verbose --workspace --exclude web_client --exclude web_ui_common --exclude web_ui_guest --exclude web_ui_admin && cargo test -p web_client -p web_ui_common -p web_ui_guest -p web_ui_admin --verbose`
    - *Playwright E2E Gate:* `devenv shell test-e2e --project=ui-js-chromium --project=ui-js-firefox playwright/e2e/ui-js/ui-js.spec.ts && devenv shell test-e2e --project=admin-portal-chromium playwright/e2e/admin-portal/listings-admin.spec.ts && devenv shell test-e2e --project=guest-portal-chromium playwright/e2e/guest-portal/listing-detail.spec.ts`
  - **Dependencies:** Task 3, Task 5
