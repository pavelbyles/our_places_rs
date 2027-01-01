# Spec 133: Support Multiple Photos per Suite and Suite Photo Browsing

- **Intent:** [intent-133-feat-support-multiple-photos-per-suite-and-suite-photo-browsing.md](../intent/intent-133-feat-support-multiple-photos-per-suite-and-suite-photo-browsing.md)
- **GitHub Issue:** [#133](https://github.com/pavelbyles/our_places_rs/issues/133)
- **Branch:** `feat/133-support-multiple-photos-per-suite-and-suite-photo-bro`

## Overview

Luxury villas on **Our Places** feature spacious suites with distinct selling points—such as the main bedroom, oceanfront balcony, en-suite bathroom, and private lounge—but `SuiteItem` currently holds only a single `image_id: Option<Uuid>` selected via a plain `<select>` dropdown. Guests cannot inspect multiple angles of a suite in context, and hosts have no way to curate an ordered photo sequence per room.

This specification introduces multi-photo suites across three layers while preserving strict monorepo crate boundaries and zero database migrations:

1. **Shared Domain (`common`)**: Evolve `SuiteItem` to store `image_ids: Vec<Uuid>` with backward-compatible deserialization of legacy `image_id`, canonical `"image_ids"` serialization on write, silent in-order deduplication, and a `MAX_SUITE_PHOTOS = 10` cap.
2. **Admin Studio (`web_ui_admin`)**: Replace the single `<select>` in `suite_field.rs` with a visual thumbnail picker (`[data-suite-photo-picker]`) driven by `ui.js`, supporting add/remove, left/right reordering, a `"Cover"` badge on the first photo, cross-suite photo reuse, and submission via a single ordered comma-separated `suite_{n}_images` field.
3. **Guest & Admin Preview (`web_ui_common` → `web_ui_guest`, `web_ui_admin`)**: Render multi-photo suite cards with an inline CSS `scroll-snap` horizontal carousel (native mobile touch swipe, prev/next buttons, and a `1 / N` counter) plus click-to-open full-screen `data-lightbox` browsing scoped strictly to that suite's photos.

---

## Requirements

### Functional Requirements

1. **FR-1 — Backward-Compatible `SuiteItem` Model**:
   - `SuiteItem` stores `pub image_ids: Vec<Uuid>` instead of `image_id: Option<Uuid>`.
   - Deserializing `listing_details.suites` transparently reads legacy `"image_id": "<uuid>"` into a single-element `image_ids` vector (and `"image_id": null` or omitted into an empty `Vec`).
   - Serializing `SuiteItem` writes only canonical `"image_ids": [...]` (never emitting `"image_id"`).
2. **FR-2 — Per-Suite Cap, Deduplication & Reuse**:
   - Each suite allows up to `MAX_SUITE_PHOTOS = 10` distinct listing photos.
   - Duplicate UUIDs within a single suite are silently deduplicated in first-seen order during deserialization and form parsing.
   - The same listing photo UUID may be assigned to multiple distinct suites on the same listing (e.g., a shared oceanfront terrace or adjoining bath).
3. **FR-3 — Admin Visual Thumbnail Picker (`web_ui_admin`)**:
   - On `/admin/listings/{id}/edit` (and create/edit re-renders), each suite slot renders a visual photo picker displaying:
     - A selected-photo preview strip (`[data-suite-selected-list]`) showing thumbnails, photo labels, a `"Cover"` badge on index `0`, move-left/move-right buttons (`[data-suite-photo-move="-1"|"1"]`), and a remove button (`[data-suite-photo-remove]`).
     - A live photo-count indicator (`N / 10 photos` via `[data-suite-photo-count]`).
     - A collapsible `<details>` thumbnail gallery grid of the listing's processed photos (`[data-suite-photo-option]` buttons with `aria-pressed`), toggling selection and enforcing the 10-photo cap.
4. **FR-4 — Admin Form Encoding & Clone Safety**:
   - Ordered photo IDs submit as a single comma-separated `suite_{n}_images` hidden input (`[data-suite-images-input]`) fitting `ListingFields.slots: BTreeMap<String, String>`.
   - When a listing has zero photos (`photos.is_empty()`), the picker is disabled/omitted and no stale photo IDs are emitted; `clone_listing_page` strips any `suite_*_images` entries from `fields.slots` so cloned listings start with empty suite photo lists.
5. **FR-5 — Inline Suite Card Carousel (`web_ui_common`)**:
   - Suite cards with `2+` resolved photos render a CSS `scroll-snap` horizontal track (`flex snap-x snap-mandatory overflow-x-auto`) supporting native mobile touch swipe (functional even with JS disabled), overlaid prev/next `[data-carousel-step]` buttons, and a `[data-carousel-counter]` badge (`1 / N`).
   - Clicking prev/next arrows scrolls smoothly (respecting `prefers-reduced-motion: reduce`) and updates the counter without opening the lightbox.
6. **FR-6 — Suite-Scoped Full-Screen Lightbox**:
   - Clicking any photo on a `1+` photo suite card opens the shared `<dialog id="photo-viewer" data-lightbox="">` viewer at that slide's index, scoped strictly to that suite's `[data-lightbox-group="photo-viewer"]` items.
   - The lightbox displays responsive `highres`/`srcset` images, the photo's caption (`ListingImageResponse.name`, if set), a `i / N` counter, keyboard `ArrowLeft`/`ArrowRight`/`Escape` navigation, and hides prev/next stepper buttons when the active group has `<= 1` photo.
7. **FR-7 — Graceful Edge-Case Rendering**:
   - **0 photos** (or all assigned IDs deleted/unknown): renders the existing `aspect-[3/2] bg-photo-placeholder` container without broken `<img>` tags or carousel chrome.
   - **1 resolved photo**: renders a single full-bleed clickable photo opening the lightbox (no carousel arrows or `1 / 1` badge).
   - **Suites 5–8**: remain inside the `"Show all N suites"` `<details>` block and initialize carousel arrows/counters properly when expanded.
   - **Deleted/missing IDs**: filtered out silently at render time (`suites_with_photos`) without panicking or blocking listing saves.
8. **FR-8 — Admin Preview Parity**:
   - `/admin/listings/{id}/preview` uses `web_ui_common::components::domain::listing_detail` and automatically receives the identical suite card carousel and suite-scoped lightbox behavior.

### Exclusions / Non-Goals

- Direct image file uploads from inside individual suite slots (uploads continue via the listing's GCS V4 signed URL uploader).
- Per-suite photo captions distinct from `ListingImageResponse.name`.
- Database migrations or relational join tables (`suites` stays in `listing.listing_details` JSONB).
- Third-party JS carousel/lightbox dependencies (all client behavior lives in `web_ui_common/src/assets/ui.js`).
- Automated AI room-tagging or auto-assignment of uploaded photos to suites.
- Server-side database ownership checks in `listing_api` verifying `suite.image_ids` against `listing_images` on save (deliberately excluded so same-page delete-then-save on `/edit` never fails).

---

## Edge Cases & Failure States

1. **Legacy Single `image_id` JSONB Payloads**:
   - `"suites": [{ ..., "image_id": "<uuid>" }]` → `image_ids = vec![<uuid>]`.
   - `"suites": [{ ..., "image_id": null }]` or neither field present → `image_ids = vec![]`.
   - Both `"image_ids"` and `"image_id"` present in a hand-crafted payload → explicit `"image_ids"` takes precedence; `"image_id"` is consulted only when `"image_ids"` is absent or `null`.
2. **Same-Page Photo Delete Followed by Save (`/admin/listings/{id}/edit`)**:
   - Deleting a photo via HTMX `#listing-photos-slot` happens independently of the main listing `<form>`. If a suite slot's hidden `suite_{n}_images` still contains that deleted UUID when `"Save changes"` is clicked, `common` validation succeeds (pure schema check) and `suites_with_photos` filters out the missing ID at render time.
3. **Suites 5–8 Inside Collapsed `<details>` (`"Show all N suites"`)**:
   - On initial `window.load` and `resize`, elements inside a closed `<details>` have `clientWidth === 0`, causing `updateCarousels()` to hide `[data-carousel-step]` arrows and risk `0 / 0` `NaN` division when computing the slide index. `ui.js` must guard `if (total <= 0 || slideWidth <= 0) return;` before writing `[data-carousel-counter]`, guard `distance <= 0` in `stepCarousel`, and listen for capture-phase `toggle` events (`event.target instanceof HTMLDetailsElement && event.target.open`) to re-run `updateCarousel` on descendant `[data-carousel]` elements when opened.
4. **Carousel Arrow Click, Rapid Stepping & Reduced Motion**:
   - Prev/next `[data-carousel-step]` buttons and the `[data-carousel-counter]` badge sit outside `[data-carousel-track]` as siblings inside `[data-carousel]`, never inside `[data-lightbox-index]` buttons, so stepping never triggers the lightbox.
   - `stepCarousel` uses discrete target-index tracking (`track.scrollTo({ left: targetIndex * distance, behavior: ... })`) rather than relative `scrollBy`, preventing `snap-x snap-mandatory` from dropping rapid clicks mid-animation.
   - Tracks use `motion-safe:scroll-smooth` in CSS and `"instant"` (not `"auto"`) in `ui.js` when `prefers-reduced-motion: reduce` matches.
5. **Single-Photo Suite Opening Shared `#photo-viewer` on a Multi-Photo Listing**:
   - Because `#photo-viewer` is shared between the hero gallery (`N` photos) and every suite card (`1` to `10` photos), `#photo-viewer` must always render its prev/next `[data-lightbox-step]` buttons in HTML, and `ui.js` `showPhoto` must guard `Number.isFinite(index)`, clear `data-broken` on `#photo-viewer-img`, and set `stepper.hidden = items.length <= 1` dynamically per active group (with `stepPhoto` short-circuiting when `items.length <= 1`).
6. **Multiple `[data-lightbox-group="photo-viewer"]` Groups on One Page**:
   - `document.querySelector('[data-lightbox-group="photo-viewer"]')` would always grab the hero gallery (first in DOM order). `ui.js` must store `activeLightboxGroup` (a reference to the `[data-lightbox-group]` element of the clicked `[data-lightbox-index]`) and validate `activeLightboxGroup && activeLightboxGroup.isConnected && activeLightboxGroup.getAttribute("data-lightbox-group") === viewer.id` directly via `getAttribute` (zero CSS selector interpolation).
7. **Duplicate UUIDs, Raw Array Flooding & Cap Overflow (`> 10` Photos)**:
   - On API write validation (`validate_suites_section`), inspect raw JSON array lengths **before** deserializing: reject any `"suites"` array with `len() > MAX_SUITES` or any raw suite `"image_ids"` array with `raw_len > MAX_SUITE_PHOTOS` (`SuiteError::Photos(n)`). This closes raw duplicate-UUID flooding into PostgreSQL JSONB.
   - Keep silent in-order deduplication inside `SuiteItem::deserialize` for defensive read compatibility and small (`<= 10`) duplicates, and in `parse_suites` (after pre-parse bounds: raw `suite_{n}_images` length `<= 1024` bytes and non-empty token count `<= MAX_SUITE_PHOTOS`).
   - Submitting `> 10` photos returns `SuiteError::Photos(n)` (`"Suite {n} can have at most 10 photos."`) in `common` and an inline validation error in `web_ui_admin`.
8. **Malformed UUID in `suite_{n}_images`**:
   - `parse_suites` flags `had_invalid` per suite and pushes `"Choose valid photos from the list for suite {n}."` **at most once per suite**, re-rendering the edit form preserving all submitted `ListingFields` values.
9. **Listing Create, Clone (`/admin/listings/clone/{slug}`) & New Listings**:
   - New and cloned listings have zero uploaded photos (`photos.is_empty()`). `suite_fieldset` omits/disables the `suite_{n}_images` input when `photos.is_empty()`, `ListingFields::for_clone(&source)` strips `suite_*_images` keys from `fields.slots`, and `create_listing` (`POST /admin/listings`) strips `suite_*_images` so crafted POSTs cannot inject stale or foreign UUIDs onto brand-new listings.
10. **Strict CSP (`script-src 'self'; style-src 'self'`) & Safe DOM/Selector Handling**:
    - Zero inline event handlers (`onclick`), zero inline `style="..."` attributes, zero `innerHTML` (use `replaceChildren()` + `createElement` + `textContent`), zero `querySelector` string interpolation with photo/group IDs (iterate `[data-suite-photo-option]` + `getAttribute`), and validate `thumbUrl` scheme (`https://`, `http://`, or `/`) before assigning `img.src`.

---

## Technical Implementation

### Data Models & Schema

- **Database Schema (`db_core`)**: No migrations or table changes. Suites remain stored inside `listing.listing_details` (`JSONB`).
- **`common/src/listing_details/mod.rs`**:
  - Add constant:
    - `/// Most photos one suite can show.`
    - `pub const MAX_SUITE_PHOTOS: usize = 10;`
  - Update `SuiteItem`:
    - Replace `pub image_id: Option<Uuid>` with:
      - `/// Ordered listing image IDs for this suite (first is the cover photo).`
      - `pub image_ids: Vec<Uuid>,`
    - Add helper `pub fn cover_image_id(&self) -> Option<Uuid> { self.image_ids.first().copied() }`.
    - Implement `Serialize` (derived or explicit) writing `"image_ids"` only (never `"image_id"`).
    - Implement custom `Deserialize` via an internal `RawSuiteItem` helper struct accepting both `image_ids: Option<Vec<Uuid>>` and legacy `image_id: Option<Uuid>`:
      - If `image_ids` is `Some(ids)` → `dedupe_uuids(ids)`.
      - Else if `image_id` is `Some(id)` → `vec![id]`.
      - Else → `Vec::new()`.
    - Ensure `dedupe_uuids` preserves order without `.unwrap()`/`.expect()` (e.g., `HashSet<Uuid>` insert check in `.filter()`).
  - Update `SuiteError`, `validate_suites`, and `validate_suites_section`:
    - Add `#[error("Suite {0} can have at most 10 photos.")] Photos(usize)` to `SuiteError`.
    - In `validate_suites`, validate `suite.image_ids.len() <= MAX_SUITE_PHOTOS` (returning `Err(SuiteError::Photos(n))`).
    - In `validate_suites_section(details: &Value)`, validate raw JSON array bounds **before** deserializing: reject with `INVALID_SUITES` if raw `"suites"` array has `len() > MAX_SUITES` or any raw suite object's `"image_ids"` array has `raw_len > MAX_SUITE_PHOTOS` (closing raw duplicate-UUID flooding into PostgreSQL JSONB).
    - All new public items and variants include `///` doc comments (`-D missing_docs`), and all code (including inline `#[cfg(test)]` blocks) avoids `.unwrap()`/`.expect()` to satisfy `CONSTRAINTS.md`.

### API Endpoints

- Existing `POST /api/v1/listings` and `PATCH /api/v1/listings/{id}` in `app_api/listing_api/src/apis.rs` continue validating `NewListingRequest.listing_details` and `UpdatedListingRequest.listing_details` via `common::listing_details::validate_listing_details` → `validate_suites_section` → `validate_suites`. No new endpoints or route modifications are required.
- **Canonical `listing_details.suites` JSON payload on write**:
  ```json
  {
    "suites": [
      {
        "name": "Oceanfront Master",
        "bed_configuration": "1 king",
        "max_guests": 2,
        "features": ["Ocean view", "Private balcony"],
        "en_suite": "En-suite, soaking tub",
        "image_ids": [
          "01930000-0000-7000-8000-000000000001",
          "01930000-0000-7000-8000-000000000002"
        ]
      }
    ]
  }
  ```
- **Validation rejection (`400 Bad Request`) when `image_ids.len() > 10`**:
  ```json
  {
    "listing_details": [
      {
        "code": "INVALID_SUITES",
        "message": "Suite 1 can have at most 10 photos."
      }
    ]
  }
  ```

### Frontend Views & Client Scripts

- **`web_ui_admin/src/pages/listings/images.rs` & `suite_field.rs` & `form.rs` & `create.rs`**:
  - Replace `pub type SuitePhoto = (String, String);` in `suite_field.rs` with a documented struct:
    ```rust
    /// A listing photo available for selection in the suite editor.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct SuitePhoto {
        /// Photo UUID string.
        pub id: String,
        /// Display label (host-assigned name or "Photo N").
        pub label: String,
        /// Thumbnail-sized image URL for picker previews.
        pub thumbnail_url: String,
    }
    ```
  - Update `images::suite_photo_choices(photos: &[ListingImageResponse]) -> Vec<SuitePhoto>` to resolve `thumbnail_url` via `variant_url(&p.url, "thumbnail").unwrap_or_else(|| p.url.clone())`.
  - Update `suite_fields`: emit `suite_key(n, "images")` as `s.image_ids.iter().map(Uuid::to_string).collect::<Vec<_>>().join(",")`.
  - Update `parse_suites`:
    - Enforce pre-parse bounds on `suite_{n}_images`: if raw byte length `> 1024` or raw non-empty comma-separated token count `> MAX_SUITE_PHOTOS`, push `format!("Suite {n} can have at most {MAX_SUITE_PHOTOS} photos.")` and stop parsing that slot's images. Otherwise split on `','`, trim, drop empty strings, parse each token with `Uuid::parse_str` (tracking `had_invalid` so `"Choose valid photos from the list for suite {n}."` is pushed at most once per suite), and deduplicate in order.
  - Update `suite_fieldset`:
    - Filter and deduplicate parsed `suite_{n}_images` strictly against `photos` **before** rendering `[data-suite-images-input]` (`selected_csv`), `[data-suite-selected-list]`, and `[data-suite-photo-count]` so deleted/dangling UUIDs self-heal on the next save and cannot invisibly consume slots or displace `"Cover"`.
    - When `photos` is non-empty, render `<div data-suite-photo-picker="" data-max-photos=(MAX_SUITE_PHOTOS.to_string())>` containing:
      - `<input type="hidden" name=(suite_key(n, "images")) value=(selected_csv) data-suite-images-input="" />`
      - Header row with label `"Photos"` and live counter `<span data-suite-photo-count="">(format!("{selected_count} / {MAX_SUITE_PHOTOS}"))</span>`.
      - Selected-photo strip (`<ul data-suite-selected-list="">`): each item shows the 4:3 thumbnail, label (`min-w-0 truncate`), `"Cover"` badge on index `0` (`data-suite-cover-badge`), move-left (`data-suite-photo-move="-1"`, SSR `disabled` when `i == 0`), move-right (`data-suite-photo-move="1"`, SSR `disabled` when `i + 1 == selected.len()`), and remove (`data-suite-photo-remove`) buttons.
      - Collapsible `<details>` (`"Choose photos"`) containing the listing's photos (`max-h-72 overflow-y-auto` grid) as `<button type="button" data-suite-photo-option=(id) data-photo-label=(label) data-photo-thumb=(thumbnail_url) aria-pressed=(is_selected) disabled=(!is_selected && selected.len() >= MAX_SUITE_PHOTOS)>` cards with lazy `<img>` thumbnails and labels.
    - When `photos.is_empty()`, omit the active `suite_{n}_images` input (or disable it) and display the existing prompt to save and upload photos first.
  - Update `form.rs` & `create.rs`:
    - Extract `ListingFields::for_clone(source: &ListingResponse) -> Self` (stripping `suite_*_images` from `slots`) for `clone_listing_page`, and strip `suite_*_images` in `create_listing` (`POST /admin/listings`) so crafted POSTs cannot inject arbitrary UUIDs onto brand-new listings.
- **`web_ui_common/src/components/domain/listing_detail.rs` & `web_ui_common/src/components/suite_card.rs`**:
  - Define `SuiteCardPhoto` in `suite_card.rs` (re-exported or shared cleanly):
    ```rust
    /// A resolved photo rendered inside a suite card and its lightbox.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct SuiteCardPhoto {
        /// Base image URL (used by `responsive_image` and `variant_url` / `variant_srcset`).
        pub url: String,
        /// Accessible alt text (listing/photo context).
        pub alt: String,
        /// Optional host-authored photo caption shown in the lightbox.
        pub caption: Option<String>,
    }
    ```
  - Update `suites_with_photos(suites: &[SuiteItem], images: &[ListingImageResponse]) -> Vec<(SuiteItem, Vec<SuiteCardPhoto>)>`:
    - Index `images` once in a `HashMap<Uuid, (usize, &ListingImageResponse)>`.
    - For each suite, map `suite.image_ids` via `.filter_map(|id| by_id.get(id))` in order, building `SuiteCardPhoto` with `url`, `alt: format!("{} — {}", suite.name, photo_label(photo.name.as_deref(), idx))`, and `caption: photo.name.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(str::to_string)` (keeping `#photo-viewer-caption` `empty:hidden` working on whitespace names).
  - Update `suite_card(cx, suite: SuiteItem, photos: Vec<SuiteCardPhoto>)` and `suites_grid(cx, suites: Vec<(SuiteItem, Vec<SuiteCardPhoto>)>)`:
    - Add `min-w-0` on `<article data-suite="">` to prevent CSS grid mobile blowout.
    - **0 photos**: render the `aspect-[3/2] bg-photo-placeholder` container as before.
    - **1 photo**: render `data-lightbox-group="photo-viewer"` with a single full-size button (`data-lightbox-index="0"`, `data-full-src`, `data-full-srcset`, `data-alt`, `data-caption`) wrapping `responsive_image`. No carousel arrows or counter.
    - **2+ photos**: render `<div class="relative min-w-0 aspect-[3/2] overflow-hidden bg-photo-placeholder" data-carousel="">`:
      - Track `<div data-carousel-track="" data-lightbox-group="photo-viewer" class="flex size-full snap-x snap-mandatory overflow-x-auto motion-safe:scroll-smooth [scrollbar-width:none] [&::-webkit-scrollbar]:hidden">`:
        - Each slide is a `<button type="button" class="relative block h-full w-full shrink-0 snap-start overflow-hidden border-0 p-0 cursor-zoom-in ..." data-lightbox-index=(i.to_string()) data-full-src=... data-full-srcset=... data-alt=... data-caption=... aria-label=(format!("View {} photo {} of {} full size", name, i + 1, count))>` containing `responsive_image(...)` (`overflow-hidden block border-0 p-0` prevents `group-hover:scale-105` seam bleed).
      - Sibling prev/next controls (`data-carousel-step="-1"` and `data-carousel-step="1"`, `aria-label="Previous suite photo"` / `"Next suite photo"`, initially `hidden`, shown by `ui.js` when track overflows).
      - Sibling counter pill `<span data-carousel-counter="" class="...">1 / {count}</span>`.
  - Update `#photo-viewer` in `web_ui_common/src/components/domain/listing_detail.rs`:
    - Render `#photo-viewer` whenever there is at least 1 listing photo OR at least 1 resolved suite photo (typically redundant when suites can only reference listing photos, so `if !images.is_empty()` continues to hold, and render `#photo-viewer`'s `[data-lightbox-step]` buttons unconditionally inside `#photo-viewer` so single-photo vs. multi-photo groups are toggled dynamically by `ui.js`).
- **`web_ui_common/src/assets/ui.js`**:
  - **Scoped Lightbox**:
    - Track `var activeLightboxGroup = null;`.
    - When `[data-lightbox-index]` is clicked, capture `activeLightboxGroup = thumb.closest("[data-lightbox-group]")`.
    - `viewerItems(viewer)` checks `activeLightboxGroup && activeLightboxGroup.isConnected && activeLightboxGroup.getAttribute("data-lightbox-group") === viewer.id` directly via `getAttribute` (no `querySelector` string interpolation), falling back to matching `document.querySelectorAll("[data-lightbox-group]")` safely.
    - In `showPhoto(viewer, index)`, guard `if (!Number.isFinite(index)) return;`, call `img.removeAttribute("data-broken")` before setting `srcset`/`src`, and set `stepper.hidden = items.length <= 1;`. In `stepPhoto(viewer, delta)`, short-circuit when `items.length <= 1`.
  - **Suite & Horizontal Carousels**:
    - In `updateCarousel(root)`: guard `if (total <= 0 || slideWidth <= 0) return;` before updating `[data-carousel-counter]` (`current + " / " + total`), preventing `NaN / N` inside closed `<details>`.
    - In `stepCarousel(root, dir)`: guard `if (distance <= 0) return;`, compute discrete target slide index (`0..slides.length - 1`, tracking pending target index during smooth scroll so rapid clicks advance cleanly under `snap-mandatory`), and call `track.scrollTo({ left: targetIndex * distance, behavior: reduceMotion && reduceMotion.matches ? "instant" : "smooth" })`.
    - Add capture-phase `document.addEventListener("toggle", ..., true)` guarding `event.target instanceof HTMLDetailsElement && event.target.open` so expanding `"Show all N suites"` runs `updateCarousel` on descendant `[data-carousel]` roots.
  - **Admin Suite Photo Picker (`[data-suite-photo-picker]`)**:
    - Delegated `click` handler on `[data-suite-photo-option]`, `[data-suite-photo-remove]`, `[data-suite-photo-move]`.
    - Build option lookup map by iterating `picker.querySelectorAll("[data-suite-photo-option]")` and reading `getAttribute("data-suite-photo-option")` (never interpolate IDs into `querySelector`). Filter selected IDs against present options, enforce `data-max-photos` (`10`), bounds-check `targetIndex` on move, rebuild `[data-suite-selected-list]` using `replaceChildren()` + `createElement` + `textContent` (zero `innerHTML`, `btn.type = "button"` on all created buttons), validate `thumbUrl` starts with `https://`, `http://`, or `/` before setting `img.src`, restore keyboard focus after move/remove, update `[data-suite-images-input]` CSV and `[data-suite-photo-count]`, toggle `aria-pressed`, and disable unselected `[data-suite-photo-option]` buttons when at capacity.
- **Impacted Existing Tests to Update**:
  - `web_ui_admin/tests/listing_suites.rs`, `web_ui_admin/tests/listing_photo_names.rs`, `web_ui_common/tests/components.rs`, `web_ui_guest/src/pages/listing_detail.rs` (unit tests).

### Background Workers

- None. Reuses existing `image_worker` 400px (`thumbnail`), 720px (`mobile`), 1280px (`tablet`), 1920px (`desktop`), and 2560px (`highres`) WebP variants.

---

## Performance Considerations

- **Lookup Complexity**: `suites_with_photos` builds a `HashMap<Uuid, &ListingImageResponse>` once in $O(M)$ and resolves all suites in $O(S \cdot P)$ ($S \le 8$, $P \le 10$, max 80 lookups).
- **Image Payload & Bandwidth**:
  - Admin thumbnail grid lives inside a collapsible `<details>` and uses `thumbnail` (`400px`) WebP with `loading="lazy"`.
  - Guest suite cards use `responsive_image` with `srcset` and `sizes="(min-width: 1024px) 400px, (min-width: 640px) 45vw, 92vw"`, `loading="lazy"`, and `decoding="async"`.
  - Full-resolution `highres`/`desktop` variants are requested only when a user opens the `#photo-viewer` lightbox.
- **DOM & Cold Start Budget**: Single shared `#photo-viewer` `<dialog>` per page; no new crate dependencies, DB queries, or Cloud Run services (`< 300ms` p50, `< 1s` p95 cold-start budget unaffected).

---

## Security Mitigations

- **Strict CSP Compliance**: `web_ui_common/src/security_headers.rs` enforces `script-src 'self'; style-src 'self'`. All carousel, lightbox, and picker interactions use `data-*` attribute delegation in `ui.js`; dynamic DOM nodes in the admin picker are constructed with `createElement` and `textContent` (preventing DOM-based XSS from host-authored photo names).
- **IDOR & Cross-Listing Photo Isolation**: `suites_with_photos` resolves `suite.image_ids` exclusively against the target listing's own `details.images` slice, so an arbitrary or foreign listing UUID injected into JSONB can never render another property's private/unlisted photos.
- **Input & JSONB Size Bounds**: `validate_suites` enforces `MAX_SUITES = 8` and `MAX_SUITE_PHOTOS = 10` (strictly `Uuid` values, never arbitrary image URLs), bounding JSONB payload size and SSR loop iterations.
- **Authz Boundaries Preserved**: `/admin/listings/{id}/edit` and `/admin/listings/{id}/preview` continue enforcing `host_or_admin` + `managed_listing` ownership checks (`403` for `Staff`, `404` for non-owning `Host`).

---

## Test Plan

- **Unit Tests (`cargo test -p common`)**:
  - Deserialize legacy `{"name": ..., "bed_configuration": ..., "max_guests": 2, "image_id": "<uuid>"}` → `image_ids == vec![uuid]`.
  - Deserialize `"image_id": null` and missing field → `image_ids == vec![]`.
  - Deserialize `"image_ids"` alongside `"image_id"` → `"image_ids"` wins.
  - Deserialize duplicate UUIDs in `"image_ids"` → silently deduplicated preserving order.
  - Serialize `SuiteItem` → emits `"image_ids"` array and omits `"image_id"`.
  - `SuiteItem::cover_image_id()` returns `Some(first)` / `None`.
  - `validate_suites` accepts `10` distinct photos and rejects `11` with `Err(SuiteError::Photos(1))`.
  - `validate_listing_details` rejects `11` repeated copies of the same UUID (`code == "INVALID_SUITES"`, `"Suite 1 can have at most 10 photos."`), accepts `["a", "b", "a"]` (deduped to 2), and rejects malformed `image_ids` elements.
- **Component & Form Tests (`cargo test -p web_ui_common -p web_ui_admin -p web_ui_guest`)**:
  - `web_ui_common/tests/components.rs`:
    - `suite_card` with 0 photos renders placeholder without `<img>`, carousel, or lightbox button.
    - `suite_card` with 1 photo renders lightbox trigger without `[data-carousel-step]` or `[data-carousel-counter]`.
    - `suite_card` with 3 photos renders `[data-carousel]`, `[data-carousel-track]` with `snap-x` and `motion-safe:scroll-smooth`, 3 `[data-lightbox-index]` slides, `[data-carousel-step]` arrows, and `1 / 3` counter.
    - `suites_grid` with 6 suites places suites 5–6 inside `<details>`.
    - `listing_detail_view` renders `[data-lightbox-step="-1"|"1"]` inside `#photo-viewer` unconditionally even when `images.len() == 1`.
  - `web_ui_guest/src/pages/listing_detail.rs`:
    - `suites_with_photos` preserves host order, skips unknown/deleted UUIDs, trims whitespace-only `ListingImageResponse.name` to `None` for `caption`, resolves fallback `alt`, and allows the same photo across multiple suites.
  - `web_ui_admin/tests/listing_suites.rs` & `listing_photo_names.rs`:
    - `suite_fields` reads both legacy `image_id` and multi-photo `image_ids` into `suite_{n}_images`.
    - `parse_suites` parses comma-separated UUIDs in order, deduplicates, rejects malformed UUIDs (at most 1 error per suite), enforces pre-parse bounds (`> 1024` bytes or `> 10` raw tokens), and rejects `> 10` photos.
    - `suite_fieldset` `#[tokio::test]` render tests verify validation-failure preservation (selected strip order, `"Cover"` badge, `N / 10` counter, `aria-pressed="true"`, boundary `disabled` states), `photos.is_empty()` omission/disablement, and filtering of stale/deleted UUIDs from both `selected_csv` and `[data-suite-selected-list]`.
    - `ListingFields::for_clone` strips `suite_*_images`; `SuitePhoto` labels and thumbnail URLs render accurately.
- **Browser JS Unit Tests (`devenv shell test-e2e --project=ui-js-chromium playwright/e2e/ui-js/ui-js.spec.ts`)**:
  - Scoped lightbox: hero gallery (`N`) ↔ multi-photo suite (`K`) ↔ 1-photo suite (`1`, hidden steppers, `ArrowRight` no-op) ↔ hero gallery (steppers restored) + `data-caption` rendering.
  - Suite carousel: clicking `[data-carousel-step]` scrolls track without opening `#photo-viewer`, updates `[data-carousel-counter]` (`1 / 3` → `2 / 3`), advances on rapid consecutive clicks, respects `prefers-reduced-motion: reduce` (`"instant"`), never displays `NaN / N` inside closed `<details>`, and reveals overflow arrows when parent `<details>` toggles open.
  - Suite photo picker: selecting thumbnails appends to selected list, marks first item `"Cover"`, reorders left/right (updating `"Cover"` and boundary `disabled` states), removes items, enforces 10-photo cap and re-enables on deselect, supports two independent pickers on one page for cross-suite reuse, ignores malformed/unknown IDs without `DOMException`, and renders HTML-like photo labels safely via `textContent`.
- **E2E Tests (`playwright/e2e/admin-portal/listings-admin.spec.ts`, `playwright/e2e/guest-portal/listing-detail.spec.ts`)**:
  - Use `createListingCopy()` + `psql` inserting 3+ processed `listing_image` rows (named + unnamed) so parallel E2E workers (`fullyParallel: true`, `workers: 4`) never mutate shared `The Courtyard Studio`.
  - Admin: selects 2+ photos for Suite 1, reorders to promote the second photo to cover, saves, reloads `/edit` to confirm order persisted, verifies `/admin/listings/{id}/preview` shows the suite carousel and suite-scoped lightbox, deletes one assigned photo via `#listing-photos-slot` then saves (AC #4) verifying guest/preview renders remaining photos without broken `<img>`, and verifies cloning produces empty suite photo selections.
  - Guest: visits `/listings/{slug}`, verifies seeded single-photo suite renders without carousel chrome, steps inline through multi-photo Suite 1's carousel (`1 / N` → `2 / N`, confirming `[data-carousel-step]` does not open `#photo-viewer`), opens suite-scoped `#photo-viewer`, navigates with button & `ArrowRight` key, closes with `Escape`, asserts mobile (`390x844`) zero horizontal overflow (`scrollWidth === clientWidth`), and confirms zero CSP errors.

---

## Acceptance Criteria

- [ ] `SuiteItem` stores `image_ids: Vec<Uuid>`, reads legacy `image_id` seamlessly, serializes only `image_ids`, deduplicates within a suite, and enforces `MAX_SUITE_PHOTOS = 10`.
- [ ] Hosts/admins can visually select, remove, and reorder up to 10 photos per suite in `web_ui_admin` (with cross-suite photo reuse allowed and cloned listings starting with empty suite photos).
- [ ] Guests on `web_ui_guest` and hosts/admins on `/admin/listings/{id}/preview` can swipe/step through suite photos inline via CSS `scroll-snap` carousel and browse them in the full-screen lightbox scoped to that suite.
- [ ] Deleting a listing photo referenced by a suite never breaks listing saves or renders broken images.
- [ ] Quality gates pass: `cargo fmt --check`, `SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D warnings`, `SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D missing_docs`, zero `.unwrap()`/`.expect()` in production crates, all Rust workspace tests, and Playwright E2E tests.
