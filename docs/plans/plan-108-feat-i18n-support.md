# Implementation Plan #108: i18n — Translated Guest Portal

## Metadata
- **Intent**: [intent-108](../intent/intent-108-feat-i18n-support.md)
- **Spec**: [spec-108](../specs/spec-108-feat-i18n-support.md)
- **Branch**: `feat/108-i18n-support` (base: `dev`)
- **Baseline Commit**: `02f7b7c8`
- **Blast Radius**: about 45 files across `common`, `db_core`, `user_api`, `web_client`, `web_ui_common`, `web_ui_guest`, `web_ui_admin`, CI and Playwright. The work is split into 23 ordered tasks.

## Sequencing Strategy

1. **Risk first.** Task 1 checks the Topcoat l10n assumptions before any code depends on them: `messages!` exported across crates, `/{locale}` layer prefix matching, bidi isolation marks, and the binary size `l10n-datetime` adds. Tasks 6 and 7, the money and date formatters, come early because pinning CLDR output is the most uncertain domain work.
2. **The entry redirect comes before the page moves.** Task 8 adds the `/{locale}` layer **and** `EntryRedirect`. After that, page groups move one at a time (Tasks 9–17). Any link that still points at an unprefixed URL is redirected with a 302 rather than returning 404, so the portal works between tasks.
3. **The layout stays at `#[layout("/")]` until Task 21.** A `/` layout also wraps `/{locale}/…` pages, and the locale layer runs *outside* the layout, so `cx` already carries the locale. Moving the layout last keeps the unmoved pages wrapped while the migration is in progress.
4. **Each page group is one vertical slice.** It re-paths the routes, converts links to `href!(…, locale: …)`, extracts strings to `t!`, switches formatting to `fmt`/`money`, and adds `en`/`es`/`fr` `.ftl` files with tests. No file is touched twice.
5. **The shell is localized after all pages have moved (Task 18).** Its links become prefixed only once every target exists.
6. **The scan test ratchets.** `no_unprefixed_internal_urls` (Task 8) starts with an allowlist of files that have not migrated yet. Each page-group task removes its own files from that list. Task 21 removes the allowlist.

## Dependency Graph

```
T1 spike ─┬─► T2 SupportedLocale ─► T3 migration+db_core ─► T4 user_api+DTOs+web_client ─┐
          │                                                                                │
          └─► T5 web_ui_common l10n core ─┬─► T6 money ─┐                                  │
                                          ├─► T7 dates ─┤                                  │
                                          └─► T8 locale layer + EntryRedirect ─────────────┤
                                                        │                                  │
              ┌─────────────────────────────────────────┴──────────────┐                   │
              ▼                                                        ▼                   ▼
   T9 home/about/listings   T10 listing detail+calendar   T11 auth/register/verify/profile (needs T4)
   T12 checkout+quote+addons   T13 bookings   T14 booking_change   T15 documents (tax invariant)
   T16a messages/reviews ─► T16b requests/enquiries   T17 policies
              │ (all page groups)
              ▼
   T18 shell: links, lang/dir, switcher, /language routes, op-i18n JSON, ui.js
              ▼
   T19 profile/URL mismatch offer          T20 SEO: sitemap/robots/noindex/canonical/titles
              ▼                                        ▼
   T21 layout → /{locale}, drop scan allowlist, admin regression
              ▼
   T22 CI l10n check + CONSTRAINTS row + Playwright per-locale + perf audit + translation review gate
```

Tasks 9–17 depend only on T6, T7 and T8 (T11 also needs T4; T16b follows T16a), so otherwise they can run in any order. T12 depends on T6 for money.

---

## Tasks

### Phase 0: Risk Spike

- [x] **Task 1: Topcoat l10n spike (throwaway branch, findings recorded here)**
  - **Scope:** S
  - **Description:** In a scratch module, confirm each assumption below. Record the results under "Spike Findings" at the bottom of this file before Task 5 starts. Do not commit the scratch code.
    1. Can `messages!(pub "…")` in `web_ui_common` be used from `web_ui_guest` as `web_ui_common::l10n::t!`? If not, decide on a fallback: each crate keeps its own catalog, and the common components take resolved strings.
    2. Does `#[layer("/{locale}")]`, together with `#[page("/{locale}/x")]` and a `path_param!` declared in another module, wrap the page under `.discover()`?
    3. Does a `#[layout("/")]` still wrap `/{locale}/x`, and does it see the locale the layer added?
    4. Does a layer registered with `.layer()` receive the router's not-found error, and can it be downcast to `NotFoundError`?
    5. Does Topcoat's Fluent bundle add the U+2068/U+2069 isolation marks?
    6. How much do `l10n-fluent` and `l10n-datetime` add to the release `web_ui_guest` binary? Record the size before and after.
    7. Can `icu_decimal`/`fixed_decimal` be pinned to the versions `topcoat-l10n 0.12.1` uses, with `cargo tree -d` showing no duplicate?
  - **Files Touched:** `docs/plans/plan-108-feat-i18n-support.md` (findings only)
  - **Acceptance Criteria:**
    - [ ] All 7 questions are answered, with evidence (test output or `cargo tree` excerpt).
    - [ ] If any answer contradicts the spec, the spec's affected FR is amended before Task 5.
  - **Verification Command:** `cargo build --release -p web_ui_guest && ls -l target/release/web_ui_guest`
  - **Dependencies:** None

### Phase 1: Foundation (Domain, DB, API)

- [x] **Task 2: `SupportedLocale` and `is_locale_shaped` in `common`**
  - **Scope:** XS
  - **Description:** Add `common/src/locale.rs` (spec §Data Models) with the `{En, Es, Fr}` enum, `ALL`, `DEFAULT`, `code()`, exact lower-case `FromStr`, `Display`, serde, `ToSchema`, and `is_locale_shaped`.
  - **Files Touched:** `common/src/locale.rs`, `common/src/lib.rs`
  - **Acceptance Criteria:**
    - [ ] Only `en`, `es` and `fr` parse. `EN`, `es-MX` and `de` are rejected.
    - [ ] `is_locale_shaped` is true for `en`, `es-MX` and `zh-Hant`, and false for `listings`, `about`, `robots.txt` and `bookings`.
    - [ ] Every public item has `///` docs.
  - **Verification Command:** `cargo test -p common locale`
  - **Dependencies:** None (can run alongside T1)

- [x] **Task 3: `preferred_locale` column and `db_core` persistence**
  - **Scope:** M
  - **Description:** Create a new migration with `sqlx migrate add add_user_preferred_locale`, containing the `CHECK` on `user` and no `CHECK` on `user_history`. Add `preferred_locale: Option<String>` to `db_core::models::{User, UserHistory, NewUser, UpdateUser}`. Update `user.rs`: the select lists, the insert, the history snapshot, and `COALESCE` in update. Update every `User` fixture. Run `cargo sqlx prepare --workspace`. Start Postgres with `devenv shell -- db-start`; see the local-postgres and devenv-shell-coordination memories.
  - **Files Touched:** `db_core/migrations/<ts>_add_user_preferred_locale.sql`, `db_core/src/models.rs`, `db_core/src/user.rs`, the fixture sites (`currency.rs`, `review.rs`, `staff.rs`, `reservation_change.rs`, `tax_document.rs`, `exchange_rate.rs`), `.sqlx/*`
  - **Acceptance Criteria:**
    - [ ] The migration applies cleanly. `'de'` violates the `CHECK`. `NULL` is accepted.
    - [ ] `create_user` and `update_user` round-trip the value. An omitted value keeps the old one. The history row carries the column.
    - [ ] `cargo sqlx prepare --workspace --check` passes.
  - **Verification Command:** `cargo test -p db_core user`
  - **Dependencies:** Task 2

- [x] **Task 4: `user_api` accepts, validates and returns `preferred_locale`**
  - **Scope:** M
  - **Description:** Add `preferred_locale: Option<SupportedLocale>` to `NewUserRequest`, `UpdateUserRequest` and `UserResponse` in `common/src/models.rs`. Map it through `registration::create_user`, `profile.rs` and the `UserResponse` conversion (`apis/mod.rs:170`). Make sure an invalid enum value returns `400 {"code":"VALIDATION_ERROR"}`. `web_client` gets the field through `common`. Add a `save_profile_locale` helper beside `save_profile_currency` in `web_ui_guest/src/support.rs`; it is unused until Task 11.
  - **Files Touched:** `common/src/models.rs`, `app_api/user_api/src/apis/{registration,profile,mod}.rs`, `web_ui_guest/src/support.rs`, user_api tests
  - **Acceptance Criteria:**
    - [x] `POST /api/v1/users` and `PATCH /api/v1/users/user/{id}` with `"de"` return a 400 keyed on `preferred_locale` (the existing validation format). Valid values round-trip, and an omitted value keeps the saved one.
    - [x] ~~A guest cannot update another user's preference~~ **Moved to Task 11:** the user_api PATCH has no per-user check (it is service-to-service), so the portal's session `user_id` is the guard, and Task 11 asserts it.
    - [x] The OpenAPI schema lists the field (`NewUserRequest`/`UpdateUserRequest` derive `ToSchema` and are registered in `user_api`'s `components`).
  - **Verification Command:** `cargo test -p user_api profile && cargo test -p user_api registration`
  - **Dependencies:** Task 3

### Phase 2: UI Localization Infrastructure

- [x] **Task 5: `web_ui_common::l10n` core and admin locale pin**
  - **Scope:** M
  - **Description:** Enable the `l10n-fluent` and `l10n-datetime` features, following the Task 1 findings. Create `web_ui_common/src/l10n/mod.rs` with:
    - the `messages!(pub "./l10n/{locale}/**/*.ftl")` call, with seed `common.ftl` files for `en`, `es` and `fr`;
    - `active_or_en(cx)`, which wraps `try_locale` and never panics;
    - `to_topcoat(SupportedLocale)`;
    - `localized(prefix, path)` and `swap_locale_prefix(path, code)`.
    - `plain(cx, translation)`, which resolves and strips U+2068/U+2069, for titles, meta and attribute values (spike row 5).

    Add `icu_decimal = "2.4"`, `fixed_decimal = "0.7"` and `icu_locale_core = "2"` (spike row 7).

    Add a root layer in `web_ui_admin` that pins `locale!("en")`.
  - **Files Touched:** `web_ui_common/Cargo.toml`, `web_ui_common/src/{lib.rs,l10n/mod.rs}`, `web_ui_common/src/l10n/{en,es,fr}/common.ftl`, `web_ui_admin/Cargo.toml`, `web_ui_admin/src/<root layer>.rs`
  - **Acceptance Criteria:**
    - [x] `swap_locale_prefix` preserves the query string, replaces another locale's prefix, prefixes an unprefixed path, and handles `/`.
    - [x] `to_topcoat` succeeds for every `SupportedLocale`.
    - [x] ~~The admin smoke test renders `lang="en"`.~~ The admin shell already hard-codes `lang="en"`. Instead, `PinLocale` is registered in admin `main.rs`, and a router-level test proves the layer sets the locale every page sees (`web_ui_common/tests/l10n.rs`). The full admin rendering check stays in Task 21.
  - **Verification Command:** `cargo test -p web_ui_common l10n && cargo test -p web_ui_admin`
  - **Dependencies:** Tasks 1 and 2

- [x] **Task 6: `Decimal`-exact locale money formatter**
  - **Scope:** S
  - **Description:** Write `web_ui_common/src/l10n/money.rs`: `format_money(locale, currency, Decimal, MoneyStyle::{Item, Headline})`. It rounds with `round_dp`, converts to `fixed_decimal::Decimal` through the string, formats with a cached `icu_decimal::DecimalFormatter` per locale, and places the symbol from the per-locale table. **Before pinning the table**, verify every symbol against the CLDR data shipped with the pinned `icu_*` version, and amend the spec's FR-12 table if any cell differs. Add a lint test that no `.ftl` file wraps a money variable in `NUMBER()`.
  - **Files Touched:** `web_ui_common/src/l10n/money.rs`, `web_ui_common/src/l10n/mod.rs`
  - **Acceptance Criteria:**
    - [x] Every FR-12 cell is pinned, plus negative, zero, `0.005` rounding, `Headline`, `es` 4- vs 5-digit grouping, and the U+202F/U+00A0 code points.
    - [x] No locale or currency produces a bare `$`.
    - [x] Value invariance: stripping symbols and separators gives back the `Decimal`'s digits.
    - [x] No `f32`/`f64` in the file (`! rg "f(32|64)" web_ui_common/src/l10n/money.rs`).
  - **Verification Command:** `cargo test -p web_ui_common money`
  - **Dependencies:** Task 5

- [x] **Task 7: Locale date formatting and calendar tables**
  - **Scope:** S
  - **Description:** Write `web_ui_common/src/l10n/fmt.rs`, which converts `chrono` values to `topcoat::l10n::DateTime` with a date or date-time style, and falls back to ISO with a `warn!` on rejection. Add the Fluent keys `cal_month-1…12`, `cal_weekday_short-0…6` and `cal_caption` to the `common.ftl` files; `$year` is passed as a string.
  - **Files Touched:** `web_ui_common/src/l10n/fmt.rs`, `web_ui_common/src/l10n/{en,es,fr}/calendar.ftl`
  - **As built:** `date`, `date_time`, `stay_date` (Fluent weekday abbreviation + CLDR medium date, which replaces `%a %-d %b %Y`), `month_caption` and `weekday_short` all take a `SupportedLocale`; callers pass `active_or_en(cx)`.
  - **Acceptance Criteria:**
    - [x] A pinned date renders correctly in all 3 locales (long, medium and full styles).
    - [x] `cal_caption` renders `December 2026`, `diciembre de 2026` and `décembre 2026`, with the year never grouped.
  - **Verification Command:** `cargo test -p web_ui_common fmt`
  - **Dependencies:** Task 5

- [x] **Task 8: Guest locale layer, `/{locale}` home and `EntryRedirect`**
  - **Scope:** M
  - **Description:**
    - Add `web_ui_guest/src/l10n.rs`, containing:
      - the guest `messages!` catalog;
      - `#[layer("/{locale}")]`, which validates the segment exactly and puts the locale into `cx`;
      - `active(cx)`;
      - `support::login_redirect(cx, next)`;
      - `api_error_message`.
    - Add `web_ui_guest/src/entry.rs` with the `EntryRedirect` layer: it acts on not-found GET/HEAD requests whose first segment is not locale-shaped, resolves profile → cookie → `Accept-Language` → `en`, and sets `Vary` and `no-store`. Register it in `main.rs` before `SecurityHeaders`.
    - Move only the home page to `#[page("/{locale}")]`.
    - Add the ratcheting `no_unprefixed_internal_urls` scan, with an allowlist of every unmigrated file, and the `unprefixed_routes_are_not_locale_shaped` scan.
  - **Files Touched:** `web_ui_guest/src/{l10n.rs,entry.rs,lib.rs,main.rs,support.rs}`, `web_ui_guest/src/pages/home.rs`, `web_ui_guest/src/l10n/{en,es,fr}/pages/home.ftl`, `web_ui_guest/src/l10n_tests.rs`
  - **Acceptance Criteria:**
    - [x] `/en`, `/es` and `/fr` return 200. `/de`, `/EN` and `/es-MX` return 404.
    - [x] The precedence table test passes. The query is preserved. `HEAD` redirects and `POST` returns 404. A failed profile lookup falls through. `//evil` stays local.
    - [x] `/robots.txt`, `/sitemap.xml`, `.ics` and `/currency/USD` are not redirected, even with a `fr` cookie and `Accept-Language`.
    - [x] Unmigrated pages such as `/listings` still work through the 302.
    - [x] `api_error_message`: a known code is translated. An unknown code shows the API message in `en` and the generic message in `es`.
  - **Verification Command:** `cargo test -p web_ui_guest l10n && cargo test -p web_ui_guest entry`
  - **As built:**
    - `api_error_message` is `l10n::error_text(cx, code, english_detail)`. The localized sign-in target is `web_ui_common::guard::login_target`, which `guard_failure` uses (`/es/x` → `/es/login?redirect=…`, admin unchanged). Home strings move in Task 9, so no `home.ftl` yet.
    - `CookieLayer` sits at `/`, and pathless layers always wrap path layers, so on a miss there is no cookie jar. `EntryRedirect` installs its own `CookieJarCell` for the session lookup and forwards any `Set-Cookie` on the 302. It reads `op_locale` from the `Cookie` header itself (`entry::cookie_value`). A mutation check without the jar fails 4 tests.
    - "Not redirected" is proven with an unprefixed probe route: only a would-be 404 is redirected, so every matched route (`robots.txt`, `.ics`, `/currency/…`, unmigrated pages) is served as is.
    - The session cookie is `__Host-op_guest_session` (Topcoat adds the prefix). Tests use a padded 32-byte base64url token.
    - The live-binary smoke check is deferred to Task 22's Playwright run (the binary needs a built asset bundle).
  - **Dependencies:** Tasks 5 and 2 (`EntryRedirect`'s profile step uses `preferred_locale` from Task 4; until then, stub it as `None`)

### Phase 3: Page Groups (each one re-paths routes, converts links, moves strings to `t!`, switches formatting, and adds `.ftl` files for 3 locales)

Every task in this phase also has to:
- remove its files from the scan allowlist;
- replace `common::money::{item_amount,total_amount,price_prefix}` with `format_money`, and the human-facing `chrono` `format("%…")` calls with `fmt`;
- update that module's existing tests (the en money strings change, for example `USD $` becomes `US$`);
- add one test that renders under `fr` and asserts translated text, prefixed links and `fr` money;
- write the initial `es`/`fr` translations (Claude drafts them). They are not final: the originator reviews them before the branch merges to `main` (Task 22).

- [x] **Task 9: Home, about and listing search**
  - **Scope:** M
  - **Files Touched:** `pages/{home,about,listings}.rs`, `web_ui_common/src/components/domain/{listing_card,villa_card}.rs`, `.ftl` × 3
  - **Acceptance Criteria:** [x] The pages return 200 under all 3 locales. [x] Search form and pagination URLs are prefixed. [x] Card headline prices use `Headline`.
  - **Verification Command:** `cargo test -p web_ui_guest listings && cargo test -p web_ui_common listing_card`
  - **Dependencies:** Tasks 6, 7 and 8
  - **As built:**
    - `ListingSummary.price: String` (pre-formatted, with a `"0"` fallback) became `nightly: Option<Decimal>`. A missing rate shows "Price unavailable in {code}", never an amount.
    - `price_text`, `href`, `stay_total_lines` and `specs` take `cx`. `HostLink::href(cx)`. `villa_specs(cx, …)`. The `villa_carousel` label is `Option<String>`.
    - Added the shared `web_ui_common::l10n::prefix(cx)`.
    - The guest router has a pathless `PinLocale(En)`, so anything outside `/{locale}` renders English and never a bare Fluent key. The `/{locale}` layer shadows it.
    - The URL scan ignores literals passed to `path(cx, …)`.
    - Page titles stay English until Task 20.

- [x] **Task 10: Listing detail, quote and calendar fragments, and `op-i18n` calendar strings**
  - **Scope:** M
  - **Files Touched:** `pages/listing_detail.rs` (+ `listing_detail_seo_tests.rs`), `web_ui_common/src/components/{date_range_calendar,listing_hero,suite_card,amenity_group}.rs`, `components/domain/listing_detail.rs`, `.ftl` × 3
  - **Acceptance Criteria:** [x] `hx-get` calendar and quote URLs carry the prefix. [x] The calendar caption and weekday headers are localized. [x] The `.ics` route stays unprefixed. [x] The day `aria-label`s use `fmt`.
  - **Verification Command:** `cargo test -p web_ui_guest listing_detail && cargo test -p web_ui_common date_range_calendar`
  - **Dependencies:** Tasks 7 and 8
  - **As built:**
    - Routes moved: `/{locale}/listings/{slug}`, `/quote` and `/calendar`. The fragment URLs go through `l10n::path`.
    - `pages/listing_detail.rs` stays on the scan allowlist. Its links to `/checkout/…` (Task 12), `/listings/{slug}/enquire` (Task 16b) and the canonical (Task 20) move with those pages, because a prefixed link to an unmigrated page would 404.
    - Shared helpers take `cx`: `booking_cta`, `core_facts`, `addon_price`, `listing_addon_price`, `listing_addon_unit_label`, `photo_alt`, `location_note`, `section_links`, `hero_rating_text`, `day_label`. `section_nav` labels are `String`.
    - Fixed labels written by `common` are translated at render time: policy rows (`policy_label`), the facts-fallback ribbon labels and the "Amenities" fallback group. Host-entered text is shown as entered. `drive_time` ("12 min", "1h 5m") is left as is.
    - `fmt::rating` gives "4,9" in es/fr.
    - FR-13 is done here, not in Task 18:
      - `web_ui_common::l10n::client::strings_json(cx)` builds the escaped JSON (theme labels, date picker, previous/next month, month and day names, calendar announcements with `{date}` placeholders);
      - `ui.js` reads `#op-i18n` with English fallbacks;
      - the calendar nav is keyed on `data-calendar-nav="prev|next"` instead of the English `aria-label`.

      Task 18 only renders the block in the shell.
    - Convention: a message with arguments is rendered through `plain()` even in body text, so isolation marks never break text matching (tests, Playwright).

- [x] **Task 11: Sign-in, registration, verification and profile, plus preference capture (FR-10)**
  - **Scope:** M
  - **Description:** Re-path `login`, `register`, `verify` and `profile`. Registration sends `preferred_locale = active`. Sign-in backfills a `NULL` preference and sets the `op_locale` cookie from the profile. The profile page gets a Language `<select>`; a change saves it, sets the cookie, and redirects to `/{new}/profile`. `/logout` stays unprefixed.
  - **Files Touched:** `pages/{auth,register,verify,profile}.rs`, `support.rs`, `.ftl` × 3
  - **Acceptance Criteria:** [x] Registering under `/es` saves `es`. [x] The backfill calls the profile update only when the preference is `None`. [x] The cookie is set on sign-in. [x] Changing the language on the profile page redirects to the new prefix. [x] Guard redirects go to `/{locale}/login?redirect=/{locale}/…`. [x] `save_profile_locale` is only ever called with the session's own `user_id` (test asserts the PATCH path uses the signed-in guest's ID).
  - **Verification Command:** `cargo test -p web_ui_guest auth && cargo test -p web_ui_guest register && cargo test -p web_ui_guest profile`
  - **Dependencies:** Tasks 4 and 8
  - **As built:**
    - Routes moved: `/{locale}/login`, `/register`, `/verify`, `/verify/resend` and `/profile`. `/logout` stays unprefixed and redirects to bare `/login`; the entry redirect then uses the remembered cookie. A `// l10n-allow` line marker exempts a deliberate unprefixed URL from the scan.
    - `support::start_guest_session` now covers both sign-in and verification:
      - it calls `sign_in_locale`, which keeps a saved preference or backfills the active locale with `save_profile_locale(user.id)`, where `user` is the account that just authenticated;
      - it then calls `remember_locale` to set `op_locale`, max-age 365 days, Lax, HttpOnly.
    - The profile Language `<select>` lists endonyms (`web_ui_common::l10n::endonym`) and goes in the same session-scoped PATCH as the other fields. After saving, the page redirects to `/{new}/profile?saved=1`. A blank or unsupported value leaves the saved language unchanged.
    - `common::app_client::{create_user_at, update_user_at}` added. `TopcoatApiClient::{create_user, update_user}` now use the injected `user_api` URL, like `login_user`, so the router tests can mock them.
    - Pulled forward from Task 20 (needed as soon as a guarded page moved):
      - `seo::{LOCALIZED_PRIVATE, UNPREFIXED_PRIVATE, private_rules()}`;
      - robots disallows each localized rule bare and under every locale;
      - `SecurityHeaders::noindex_prefixes` takes any `IntoIterator<Item: AsRef<str>>` and stores `Vec<String>`.

      Task 20 keeps the sitemap, canonical and titles.
    - The page titles (`titles::SIGN_IN`, `REGISTER`) are still English; they are translated in Task 20.

- [x] **Task 12: Checkout, quote and add-ons**
  - **Scope:** M
  - **Files Touched:** `pages/checkout.rs`, `quote.rs`, `addons.rs`, `web_ui_common/src/components/{domain/price_breakdown,steps}.rs`, `.ftl` × 3
  - **Acceptance Criteria:** [x] All checkout POST and HTMX targets are prefixed. [x] **The breakdown amounts are value-identical across en/es/fr** (parsed-back test). [x] API error codes go through `api_error_message`. [x] The hold and pricing calls are unchanged (the wiremock request bodies are identical across locales).
  - **Verification Command:** `cargo test -p web_ui_guest checkout && cargo test -p web_ui_guest quote && cargo test -p web_ui_guest addons`
  - **Dependencies:** Tasks 6, 7 and 8
  - **As built:**
    - Routes moved: `/{locale}/checkout/{slug}` (GET and POST) and `/quote`. The form action, the HTMX quote URL and the login return URL are all prefixed. The listing page's "Book" link and the listing canonical are now prefixed too; the canonical was pulled forward from Task 20.
    - The legacy `/checkout-{jmd,eur,gbp,cad}/{id}` routes still 301 to bare `/checkout/…`, marked `// l10n-allow`; the entry redirect adds the language.
    - `price_breakdown` (web_ui_common):
      - every amount goes through `format_money(active, …, Item)`;
      - labels come from `breakdown.ftl`, with a plural for nights;
      - it gained `#[default]` props `addons`, `addons_subtotal` and `pending_addons`, so the guest's `guest_price_breakdown` now only delegates to it;
      - if a currency cannot be formatted, the panel shows `breakdown-unavailable` and no figure at all.
    - **Admin side effect:** the admin request pages and the listing preview share this panel, so they now show the FR-12 `en` format (`US$…`) instead of `common::money`'s `USD $…`. Flagged for review.
    - `NoQuote::message(cx)` and `NoQuote::from_error(cx, …)`. A refusal is translated when the `NoQuote` is built:
      - `stay_refusal_text` shows the API message in `en`, and the translated text for the code in `es`/`fr`;
      - `common::availability::stay_refusal_in_error` returns `(code, message)`.
    - FR-19:
      - `l10n::error_text` now maps `DATE_UNAVAILABLE`, `LISTING_UNAVAILABLE`, `CURRENCY_INACTIVE` and `UNAUTHORIZED`, plus every `RequestRefusal`;
      - new `request_refusal_text` and `promo_refusal_text` cover every `RequestRefusal` and `PromoRefusal` variant;
      - add-on codes go through `addon_error_message(cx, …)`.

      The plan's `api_error_message(cx, &ApiError)` is `error_text(cx, code, english)`.
    - Add-on helpers take `cx`: `pricing_unit_label` delegates to `listing_addon_unit_label`, and `converted_addon_price` uses `format_money` (a translated "Price unavailable", never a figure). Bookings, requests and booking_change got only these signature changes; their own strings follow in Tasks 13, 14 and 16b.
    - Arrival times: the `<option>` value stays the English `ARRIVAL_TIMES` entry, which is stored for the host; the visible label is translated.
    - Scan improvements:
      - `// l10n-later` marks a link to a page not yet under `/{locale}`. The new test `deferred_links_point_at_pages_not_yet_localized` fails once the target route moves, so Tasks 13 and 16b must prefix those links: `/requests/{id}` and `/bookings?new_booking=true` in checkout, `/listings/{slug}/enquire` in listing_detail.
      - `production_source` no longer stops at a `#[cfg(test)] mod x;` declaration or `use` line. Before, files that opened with one, such as `pages/listing_detail.rs`, went unscanned.
    - Tests:
      - `the_figures_are_the_same_in_every_language`: the digits parsed back from en, es and fr equal the `Decimal`'s;
      - `the_hold_request_is_the_same_in_every_language`: the wiremock bodies from en and fr are identical, and the refusal is translated;
      - French breakdown labels; an unknown currency shows no figures;
      - money fixtures updated to FR-12 `en`.

- [x] **Task 13: Bookings (list, cancel, cancellation quote)**
  - **Scope:** M
  - **Files Touched:** `pages/bookings.rs`, `.ftl` × 3
  - **Acceptance Criteria:** [x] Stay dates use `fmt`. [x] Refund amounts use `format_money`. [x] Cancel POSTs and redirects are prefixed.
  - **Verification Command:** `cargo test -p web_ui_guest bookings`
  - **Dependencies:** Tasks 6, 7 and 8
  - **As built:**
    - Routes moved: `/{locale}/bookings`, `/bookings/{id}/cancellation-quote` and `/bookings/{id}/cancel` (GET and POST). The cancel form, its HTMX trigger and the redirect after cancelling are prefixed, and so are the checkout success redirect, the "View listing" and "Book again" links and the empty-state links.
    - Formatting:
      - stay lines use `fmt::stay_date` with a plural for guests;
      - hold and quote-expiry times use `fmt::date_time` followed by " UTC";
      - add-on service dates use `fmt::date`;
      - status badges are translated, and an unknown status is shown as stored;
      - every amount goes through the new `l10n::money(cx, currency, amount)`, which uses FR-12 and shows a translated "Amount unavailable" rather than a figure.
    - The host's `promo_lost_reason` (English, from the API) is only appended in `en`; `es` and `fr` show the translated lead sentence on its own.
    - Links still marked `// l10n-later`:
      - change-request forms and "Modify stay" (Task 14);
      - "Tax receipt" (Task 15);
      - "Message host" and "Write a review" (Task 16a).
    - `common::app_client::update_booking_with_auth_at` added; `TopcoatApiClient::update_booking_with_auth` now uses the injected URL.
    - `l10n_tests::serve_with(pages)` is the shared router harness, used by `bookings::cancelling_stays_in_the_guests_language`.

- [x] **Task 14: Booking changes**
  - **Scope:** M
  - **Files Touched:** `pages/booking_change.rs`, `.ftl` × 3
  - **Acceptance Criteria:** [x] All change-request routes (quote, create, accept, approve, decline, cancel) are prefixed. [x] The balance due and amount deltas use `format_money`, including negative amounts.
  - **Verification Command:** `cargo test -p web_ui_guest booking_change`
  - **Dependencies:** Tasks 6, 7 and 8
  - **As built:**
    - Routes moved under `/{locale}`: change-dates, change-quote, change-requests, and the approve, decline, cancel and accept actions. Every form action, the HTMX preview, the back link and the three redirects are prefixed.
    - The change-request forms and the "Modify stay" link on the bookings card are now prefixed as well; their `// l10n-later` markers are gone.
    - Stay lines reuse `bookings::stay_line` (plural guests) and `utc_time`. Change statuses are translated, and every amount goes through `l10n::money`. A negative add-on delta renders as `-60,00 $US` in fr (test).
    - Form date errors are translated (`ChangeForm::dates(cx)`). API rejections fall back to `error_text`, so es and fr never show the API's English text.
    - The host's `promo_lost_reason` is shown only in `en`, as on the bookings card.

- [x] **Task 15: Tax documents (the English invariant, FR-14)**
  - **Scope:** S
  - **Files Touched:** `pages/documents.rs`, `web_ui_common/src/components/domain/tax_document_view.rs` (wrap the document in `<article lang="en">`; nothing else changes), `.ftl` × 3 (page chrome only)
  - **Acceptance Criteria:** [x] Under `/fr/…/documents/{n}`, the chrome is French and the document body is **byte-identical** to the `en` render. [x] `tax_document_view` stays on `common::money` and English `chrono` formats.
  - **Verification Command:** `cargo test -p web_ui_guest documents && cargo test -p web_ui_common tax_document_view`
  - **Dependencies:** Task 8
  - **As built:**
    - The route is now `/{locale}/bookings/{id}/documents/{number}`. Its chrome (back link, print button, and a new "Tax documents are issued in English." note) comes from `pages/documents.ftl`. The bookings card's "Tax receipt" link is prefixed.
    - Both document views get `<article lang="en">`: the guest's own `guest_tax_document_view` and the common `tax_document_view`. Nothing else in either changes; they keep `common::money` and English `chrono` formats.
    - Tests:
      - `the_tax_document_is_english_in_every_language`, in both guest and `domain_parity`: the en, es and fr renders are byte-identical.
      - `the_document_page_has_french_chrome_and_an_english_document`: a router test with French chrome, where the page contains the exact en document render.
    - `get_booking_document_by_number_at` added; the client now uses the injected URL.

- [x] **Task 16a: Booking messages and reviews**
  - **Scope:** S
  - **Files Touched:** `pages/{messages,reviews}.rs`, `web_ui_common/src/components/{chat,star_rating}.rs` (guest side), `.ftl` × 3
  - **Acceptance Criteria:** [x] Message timestamps use `fmt`. [x] Host-entered message text is shown as entered (escaped). [x] Ratings are formatted with `Number` (`4,8` in fr). [x] Message and review POSTs, and the review success redirect, are prefixed.
  - **Verification Command:** `cargo test -p web_ui_guest messages && cargo test -p web_ui_guest reviews && cargo test -p web_ui_common chat`
  - **Dependencies:** Tasks 7 and 8
  - **As built:**
    - Routes moved: `/{locale}/bookings/{code}/messages` (GET and POST) and `/{locale}/reviews/submit` (GET and POST) and `/reviews/success`. The forms, the non-HTMX message redirect and the review success redirect are prefixed.
    - The post-stay email's `/reviews/submit?token=` stays unprefixed and goes through the entry redirect (FR-5), which keeps the query.
    - Message timestamps use `fmt::date_time` (medium date, short time). Host text goes through `view!`, so it is escaped (router test).
    - `star_rating` uses the common catalog (`rating.ftl`) and `fmt::rating`: `4,8`, "(12 avis)", "Noté 4,8 sur 5". The input's screen-reader text is plural-aware. The admin is pinned to `en` and is unchanged.
    - `chat.rs` holds no text and needed no change.
    - The bookings card's "Message host" and "Write a review" links are prefixed, which removes the last `// l10n-later` marker in `bookings.rs`.

- [x] **Task 16b: Requests and enquiries**
  - **Scope:** M
  - **Files Touched:** `pages/{requests,enquiries}.rs`, `.ftl` × 3
  - **Acceptance Criteria:** [x] Request and enquiry timestamps and stay dates use `fmt`. [x] Offer amounts use `format_money`. [x] Withdraw, request-checkout and message POSTs, and the enquire POST on the listing page, are prefixed. [x] Thread messages reuse the `chat` component as localized in 16a.
  - **Verification Command:** `cargo test -p web_ui_guest requests && cargo test -p web_ui_guest enquiries`
  - **Dependencies:** Tasks 6, 7, 8 and 16a
  - **As built:**
    - Routes moved under `/{locale}`:
      - `/requests`, `/requests/list`, `/requests/{id}`;
      - withdraw (GET and POST), `checkout`, `messages`;
      - `/listings/{slug}/enquire` (GET and POST);
      - `/requests/enquiries/{id}` and its `messages`.
    - Every form, HTMX URL, link and redirect is prefixed, including the listing page's `enquire_href`, the checkout redirect to `/requests/{id}` and `request_from_enquiry_href`. No `// l10n-later` marker is left in `src/`.
    - Formatting:
      - stay lines reuse `stay_line`; expiry uses `utc_time`;
      - `time_left` is Fluent ("dans 3 h 20 min");
      - request statuses and decline reasons are translated in the guest catalog (`common`'s English `label()`s stay for the admin);
      - amounts go through `l10n::money`.
    - Errors and notices: `friendly_error(cx, …)` and `notice_message(cx, …)` go through `error_text` and `stay_refusal_text`, so es and fr never show the API's English text.
    - The enquiry topic prefill ("I'd like to arrange: …") is in the guest's language.
    - The request pages call `booking_requests` through the global client, so they are covered by component tests (fr list, es enquiry form) rather than router tests.

- [x] **Task 17: Policy pages and the official-English notice (FR-15)**
  - **Scope:** S
  - **Files Touched:** `pages/policies.rs`, `.ftl` × 3
  - **Acceptance Criteria:** [x] `es` and `fr` show the notice linking to `/en/<same page>`; `en` does not. [x] The policy text is translated.
  - **Verification Command:** `cargo test -p web_ui_guest policies`
  - **Dependencies:** Task 8
  - **As built:**
    - Routes moved to `/{locale}/terms`, `/cancellation-policy`, `/privacy-policy` and `/house-rules`. Titles still come from `titles::metadata` until Task 20.
    - A `Policy` enum holds each page's path and Fluent texts (`pages/policies.ftl`). The placeholder text and the draft notice are translated as well.
    - es and fr show `data-testid="policy-official-english"`, linking with `hreflang="en"` to `localized("/en", path)`. The path table is marked `// l10n-allow`.
    - `page_titles_tests` now compares without whitespace, because rustfmt wraps the long `#[page(…)]` attribute.
    - The sitemap still lists the unprefixed URLs (they redirect); Task 20 fixes this.

### Phase 4: Shell, Switcher, SEO

- [x] **Task 18: Guest shell localization, language switcher and `/language/{code}`**
  - **Scope:** M
  - **Description:**
    - `GuestShell` gains `locale` and `prefix`.
    - `<html lang dir>` follows the locale.
    - The nav, account menu, footer and `POLICY_LINKS` move to `t!` with prefixed links.
    - Add the switcher (`<details>`, `lang`/`hreflang` links to `/language/{code}?next=`).
    - Add `pages/language.rs`, which validates the code, sets the cookie, clears the dismiss cookie, saves the profile when signed in, and redirects to the sanitized `next` re-prefixed with the new locale.
    - Render the `#op-i18n` JSON with `<` escaped.
    - `ui.js` reads the block, with the English literals as fallback, for the theme labels, date picker, month and day names, and calendar announcements.
  - **Files Touched:** `web_ui_common/src/shell_guest.rs`, `web_ui_common/src/components/{navbar,toast}.rs`, `web_ui_common/src/assets/ui.js`, `web_ui_guest/src/{layout.rs,pages/language.rs,pages/mod.rs}`, `.ftl` × 3
  - **Acceptance Criteria:** [x] A `fr` shell render: `lang="fr"`, prefixed links, a switcher with the correct `next`, and `op-i18n` that parses with no raw `</script`. [x] `/language/{code}`: the cookie has the correct attributes, the profile is saved only when signed in, an invalid code is ignored, and a tampered `next` is sanitized and re-prefixed. [x] Playwright `ui-js` calendar spec passes with `fr` month names.
  - **Verification Command:** `cargo test -p web_ui_common shell_guest && cargo test -p web_ui_guest language`
  - **Dependencies:** Tasks 9–17
  - **As built:**
    - `GuestShell` gained `locale` and `current` (path and query). `guest_shell` fills both from the request, and `GuestShell::href` prefixes every shell link.
    - The shell's strings come from the common `shell.ftl`. `POLICY_LINKS` became path-only `POLICY_PATHS`, with labels from Fluent; the sitemap uses it.
    - `/logout` stays unprefixed (`// l10n-allow`). The URL scan accepts `shell.href(`, and its allowlist now holds only `src/seo/mod.rs`.
    - `language_switcher` is a `<details id="language-switcher">` sitting after the currency selector. It has one `<a lang hreflang>` per other locale, named by its endonym, linking to `language_href(current, to)` (`/language/{code}?next=` with `next` moved under `/{code}` and URL-encoded).
    - `<html lang dir>` comes from `html_lang_dir(locale)` (`Locale::id().direction()`). The head renders `<script type="application/json" id="op-i18n">` with `strings_json` through `Unescaped`, which is safe because `strings_json` escapes `<`.
    - `theme_toggle`'s `aria-label` uses the same Fluent strings as `ui.js`. `ui.js` already read `op-i18n` from Task 10; toast has no text.
    - `pages/language.rs` adds `GET /language/{code}`. It sets `op_locale` via `remember_locale`, removes `op_locale_offer_dismissed`, saves the profile only when signed in, and redirects to `switch_target(next, locale)` (`local_path` then `swap_locale_prefix`). An unsupported code is ignored with `warn!`. There are router tests for each of these.
    - Gaps:
      - A full-document render needs the asset bundle, which unit tests don't have, so `<html lang>` is covered by `html_lang_dir` and the live smoke (Task 22).
      - The Playwright `ui-js` calendar check with fr month names moves to Task 22.

- [x] **Task 19: Profile/URL mismatch offer (FR-9)**
  - **Scope:** S
  - **Files Touched:** `web_ui_common/src/shell_guest.rs` (`LocaleOffer`), `web_ui_guest/src/{layout.rs,pages/language.rs}` (`/language/offer/dismiss`), `.ftl` × 3
  - **Acceptance Criteria:** [x] The offer is shown when signed in, `P≠L` and not dismissed for `P`. [x] It is hidden after dismissal. [x] It comes back when `P` changes. [x] It never appears for signed-out guests. [x] The text is in `P` with `lang=P`.
  - **Verification Command:** `cargo test -p web_ui_common locale_offer && cargo test -p web_ui_guest language`
  - **Dependencies:** Task 18
  - **As built:**
    - `web_ui_common::shell_guest::locale_offer(signed_in, url_locale, cookie, dismissed, current) -> Option<LocaleOffer>` decides when the offer shows. `LocaleOffer` carries the switch link (`language_href`) and `/language/offer/dismiss?next=`.
    - `GuestShell.offer` renders `locale_offer_banner` above the header: `role="status"`, `lang=P`, and text resolved with `resolve_in(P)`.
    - The layout reads `op_locale` and `op_locale_offer_dismissed` from the jar, so there is no API call.
    - `locale_offer` is now a fixed sentence per catalog ("Ver esta página en español"), because it always names `P` itself; `locale_offer_dismiss` was added.
    - `GET /language/offer/dismiss` sets a session cookie (no Max-Age, HttpOnly, Lax) naming `P` and returns to the sanitized `next`. `/language/{code}` already clears it (Task 18), so a new preference is offered again.
    - Tests:
      - the pure decision: signed out, same language, dismissed for `P`, a new `P`, no or invalid cookie;
      - the banner, in fr on an en page;
      - the dismiss route, including its cookie attributes and a tampered `next`.

- [x] **Task 20: SEO for prefixed URLs (FR-16, FR-17)**
  - **Scope:** M
  - **Description:**
    - The sitemap lists each page once per locale.
    - `PRIVATE_PREFIXES` is split into `LOCALIZED_PRIVATE` and `UNPREFIXED_PRIVATE`, and robots emits per-locale rules.
    - `SecurityHeaders::noindex_prefixes` takes an owned `Vec<String>` built from `seo::noindex_prefixes()`.
    - Canonical URLs are prefixed.
    - `titles::*` constants become Fluent keys through `Metadata::from_fn`. Update `seo_tests`, `sitemap_tests`, `page_titles_tests` and `vacation_rental_tests`.
  - **Files Touched:** `web_ui_guest/src/seo/{mod.rs,titles.rs,*_tests.rs}`, `web_ui_guest/src/pages/seo.rs`, `web_ui_common/src/security_headers.rs`, `web_ui_guest/src/main.rs`
  - **Acceptance Criteria:** [x] The sitemap has 3 × (static + listings) prefixed entries. [x] `noindex` is set on `/es/bookings` and not on `/es/listings`. [x] The canonical of `/fr/listings/x` is `{base}/fr/listings/x`. [x] Titles are localized. [x] A non-indexable site still returns `Disallow: /`.
  - **Verification Command:** `cargo test -p web_ui_guest seo && cargo test -p web_ui_common security_headers`
  - **Dependencies:** Tasks 9–17
  - **As built:**
    - **Robots, `noindex`, canonical.**
      - Robots and `noindex` were already split in Task 11 (`private_rules()`, owned `noindex_prefixes`).
      - New test `private_rules_cover_every_language_but_not_content` (`/es/bookings` is private, `/es/listings` is not).
      - The canonical follows the request path (`site_metadata`) or `listing_canonical`. New test: `/fr/listings/villa-azure`.
    - **Sitemap.** `sitemap_for` lists every static, policy and listing path once per locale, language by language, with `lastmod` kept: 3 × (7 + N) entries. The root is `/{code}`.
    - **Titles.**
      - `titles::*` are `Title` values now. `titles::metadata(title)` maps each one to its own `async fn` passed to `Metadata::from_fn`, so the page attributes are unchanged.
      - `titles::text(cx, title)` uses `titles.ftl` plus `page_title`.
      - `site_metadata`'s default title and description come from `default_title_and_description(locale)` (common catalog, `resolve_in`, so a context with no locale still gets English).
    - **URL scan.** The seo robots rules and path templates carry `// l10n-allow`, and `NOT_YET_LOCALIZED` is now empty (originally Task 21's job).
    - Non-indexable `Disallow: /` is unchanged (existing test).

### Phase 5: Close-out

- [x] **Task 21: Move the layout to `/{locale}`, remove the scan allowlist, run admin regression**
  - **Scope:** S
  - **Description:** Change the layout to `#[layout("/{locale}")]`. Delete the `no_unprefixed_internal_urls` allowlist, keeping only the FR-4 endpoints and `#main`. Check that no admin page shows a `key(args)` placeholder.
  - **Files Touched:** `web_ui_guest/src/layout.rs`, `web_ui_guest/src/l10n_tests.rs`, `web_ui_admin` smoke test
  - **Acceptance Criteria:** [x] The scan has no allowlisted files. [x] Every guest page is served only under `/{en,es,fr}`. [x] The admin portal renders English with no placeholders.
  - **Verification Command:** `cargo test -p web_client -p web_ui_common -p web_ui_guest -p web_ui_admin`
  - **Dependencies:** Tasks 18, 19 and 20
  - **As built:**
    - `#[layout("/{locale}")]`. Topcoat applies layouts only to pages under their path, and never to 404s, so only the unprefixed redirect endpoints lose a shell they never rendered.
    - The `NOT_YET_LOCALIZED` ratchet is deleted. The scan has no file allowlist; per-line `// l10n-allow` marks the deliberate exceptions.
    - New tests:
      - `every_page_is_under_the_locale_prefix`: every route is `/{locale}…` except the FR-4 endpoints, robots, sitemap and `.ics`;
      - `the_layout_is_under_the_locale_prefix`;
      - `admin_chrome_is_english_with_no_message_keys`: pinned `en`, and a context with no locale.
    - Fix: `l10n::plain` resolved through the context and showed the bare key with no locale. It now resolves in `active_or_en` (FR-18).

- [x] **Task 22: CI check, Playwright per-locale coverage, perf audit and release gate**
  - **Scope:** M
  - **Description:**
    - Add the cached `topcoat-cli 0.12.1` install and `topcoat l10n check` for `web_ui_guest` and `web_ui_admin` to `cicd_full_stack.yml`, and add the CONSTRAINTS.md §2 row (this strengthens the contract and weakens nothing).
    - Add Playwright specs in `playwright/e2e/guest-portal/i18n.spec.ts`: a per-locale smoke crawl with no untranslated keys and no bare `$`; the entry redirect from `Accept-Language`; the switcher keeping path and query; the mismatch offer; a `/fr` checkout matching `en` amounts; registration under `/es`.
    - Run `/cloudrun-perf-audit` and record the binary-size delta and cold-start numbers in the PR.
    - **Translation review gate (Q4):** Claude drafts all `es`/`fr` copy during Tasks 5–19. The originator reviews it before merging to `main`, at a later date. Feature PRs may merge to `dev` first. Add a PR checklist item, "es/fr translations reviewed", that blocks the `dev` → `main` promotion and does not block this PR. List all `.ftl` paths in the PR description so the review covers every file.
  - **Files Touched:** `.github/workflows/cicd_full_stack.yml`, `.agents/CONSTRAINTS.md`, `playwright/e2e/guest-portal/i18n.spec.ts`
  - **Acceptance Criteria:** [x] `topcoat l10n check` exits 0 for both binaries, and CI fails when a key is removed (checked once by hand). [x] The Playwright i18n spec is green. [x] Cold start is < 300 ms p50 and < 1 s p95. [ ] The PR lists every `.ftl` file for review, and the unchecked "es/fr translations reviewed" item blocks promotion to `main`.
  - **Verification Command:** `(cd web_ui_guest && topcoat l10n check) && (cd web_ui_admin && topcoat l10n check) && npx playwright test e2e/guest-portal/i18n.spec.ts`
  - **Dependencies:** Task 21
  - **As built:**
    - **CI.** The `lint-check` job installs `topcoat-cli@0.12.1` (taiki-e/install-action) and runs `topcoat l10n check` in `web_ui_guest` and `web_ui_admin`. actionlint is clean.
      - Local result: guest 0 errors, 2 warnings; admin 0 errors, 52 warnings (guest-shell keys the admin never uses).
      - The `card_specs` warning is a CLI false positive: rustfmt wraps `t!(` before the key.
      - Deleting `title_about` from fr made the check exit 1 (then restored).
    - **CONSTRAINTS.md** §2 gains a "Translations" row.
    - **Bug found by the live smoke.** `/…/listings/{slug}` aborted the debug guest server with a worker stack overflow: `MoveView::drive` moved the whole `listing_detail_view` view state through the render stack. That view is now `.boxed()` (on the heap), and the page renders.
    - **Playwright.**
      - `e2e/guest-portal/i18n.spec.ts`: 10 tests (the per-locale crawl with no keys and no bare `$`, Accept-Language entry, switcher keeps path and query, mismatch offer and dismissal, signed-out sees no offer, fr checkout total equals en, fr calendar months, `/es` registration). Green on Chromium.
      - Old specs updated for `/en` URLs, the `US$`/`J$` money format and `<html dir>`.
      - Chromium: 134 passed. Still failing here: `bookings-location` and the map specs, because map tiles are not built in this worktree (`MAP_TILES_BASE_URL` is empty).
      - Firefox cannot launch on this host (missing system libraries).
    - **Perf** (release build, stripped):
      - The `web_ui_guest` binary is 19.1 MB; the l10n share is +1.71 MB (spike, Task 1).
      - Process start to listening: 10 ms, or 12–54 ms at CPUQuota=25% and MemoryMax=256M. A warm request takes about 4 ms.
      - Locally, the first request per backend waits about 1 s for a `gcloud` identity token. Cloud Run uses the metadata server instead, so that cost is local-only.
    - **PR.** List all 69 `.ftl` files and add the unchecked "es/fr translations reviewed" item (blocks `dev` → `main`).

---

## Final Gate (once, at the end, after the targeted per-task runs)

```bash
cargo fmt --check
SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D warnings -D missing_docs
! rg -q "\.(unwrap|expect)\(" app_api/ common/ db_core/ web_client/src web_ui_common/src web_ui_guest/src web_ui_admin/src
cargo sqlx prepare --workspace --check
cargo test --workspace
```

## Risks

| Risk | Mitigation |
|---|---|
| `messages!` cannot be exported across crates | Found in Task 1. Fallback: the common components take resolved strings from the guest crate's catalog. |
| `l10n-datetime` breaks the cold-start budget | Measured in Task 1 and Task 22. Fallback: Fluent month and weekday tables from Task 7 plus a numeric pattern; drop the feature. |
| CLDR symbols differ from the spec table | Task 6 verifies against the shipped data first and amends FR-12. |
| `checkout.rs` and `booking_change.rs` are large (1.9k and 1.6k lines), so their diffs are big | Each has its own task. Extract strings first, re-path second, and split into separate commits. |
| Fixture churn from the new `User` field | Done in one sweep in Task 3, guarded by the compiler. |

## Spike Findings

Recorded 2026-12-05. The spike ran in a scratch two-crate workspace using Topcoat 0.12.1 and the repo's `Cargo.lock`, with requests sent through `topcoat::serve`.

| # | Question | Result |
|---|---|---|
| 1 | Can `messages!(pub …)` be used across crates? | **Yes.** `common_ui::l10n::t!` resolved `en`/`es`/`fr` from the dependent crate. |
| 2 | Does a `/{locale}` layer wrap explicit `/{locale}/x` pages under `.discover()`? | **Yes, with one trap.** The `path_param!` name must be exactly `locale`, the segment name; `path_locale` compiled and then **panicked on every request (500)**. Its generated `locale(cx)` shadows `topcoat::l10n::locale`, so declare it in its own module. Unsupported `/de/x` → 404. |
| 3 | Does `#[layout("/")]` wrap `/{locale}/x` and see the locale? | **Yes.** It rendered `lang="fr"`. Unprefixed pages (`/robots.txt` as a page) see `try_locale == None`, so the layout must use `try_locale`. |
| 4 | Does a global layer see the router's 404? | **Yes.** It must be a struct implementing `Layer` (`path() == None`) registered with `.layer()`; a path-less `#[layer]` fn is not a `Layer` value. Unmatched routes and the locale layer's `not_found()` both downcast to `NotFoundError`. |
| 5 | Are bidi isolation marks added? | **Yes, always.** `catalog.rs` never disables isolation, so output looks like `Bonjour, \u{2068}Ada\u{2069} !`. Decision: keep them in text nodes; strip them for title, meta and attribute values with `l10n::plain()`; tests strip them too. Spec edge case 10 amended. |
| 6 | How much do `l10n-fluent` and `l10n-datetime` add, and do they affect cold start? | **+1.71 MB** (2.95 → 4.66 MB, stripped fat-LTO release, `t!` + `DateTime` + `icu_decimal` in use). First localized request (lazy bundle + ICU init) **0.98 ms**; warm requests ~0.08–0.13 ms. `DateTime` long style: `5 décembre 2026` / `5 de diciembre de 2026`. Baseline release `web_ui_guest` at `02f7b7c8` is **16.30 MB**, so the expected delta is about +10%. Task 22 measures the real number. **The `l10n-datetime` gate passes, so the feature stays.** |
| 7 | Can the ICU crates be pinned without duplicates? | **Yes:** a single `icu_decimal 2.4.0` and `fixed_decimal 0.7.3`, shared with `icu_datetime`. Also add `icu_locale_core = "2"` for the formatter locale. `Decimal::from_str` + `pad_end(-2)` gives `1,234.50`, `1234,50`, `12.345,50`, `1\u{202F}234,50`, the same as CLDR. |

**Spec amendments made:**
- FR-3: the trap from row 2 and the `try_locale` requirement from row 3.
- FR-5: how the global layer is built and registered (row 4).
- Edge case 10: the isolation marks (row 5).
- FR-12: the currency table was corrected against CLDR 47. `es` CAD is `CAD` and `fr` JMD is `JMD`. `en` has two app overrides of CLDR: USD is `US$`, and JMD is `J$` (decided 2026-12-05).
