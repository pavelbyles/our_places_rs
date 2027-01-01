# Spec 108: i18n — Translated Guest Portal, Locale-Prefixed URLs and Locale Formatting

> **Source intent**: [`docs/intent/intent-108-feat-i18n-support.md`](../intent/intent-108-feat-i18n-support.md) (Q1–Q7 resolved 2026-12-05)
> **Design review**: 2026-12-05. Q7 refined: the codebase has no shadow-user path, because checkout requires sign-in (`web_ui_guest/src/pages/checkout.rs:1029`). The locale is therefore saved at **registration**, and **backfilled once at sign-in** when the profile preference is still `NULL`.
> **Framework**: Topcoat 0.12.1 `l10n` (`l10n-fluent`, `l10n-datetime`), verified against `topcoat-0.12.1/docs/l10n.md` and `topcoat-l10n-0.12.1/src`.

## Overview

The guest portal is English-only, and the Spanish- and French-speaking travellers Jamaican villas attract (from Latin America, Spain, France, Quebec and the French Caribbean) read listings, prices and checkout in English with US formats. This spec makes the whole guest portal available in **`en` (default), `es` and `fr`**:

1. Every guest page moves under a **locale path prefix** (`/en/…`, `/es/…`, `/fr/…`). The URL alone decides the language, so links can be shared, cached and crawled.
2. Unprefixed URLs (`/`, links in emails, old bookmarks) **302 to the prefixed page**. The locale is chosen in this order: signed-in profile preference, then the remembered-choice cookie, then `Accept-Language`, then `en`.
3. All UI text comes from **Fluent catalogs embedded at compile time**. Dates and numbers are formatted by the locale, and money goes through a **`Decimal`-exact, CLDR-patterned** formatter.
4. The user profile gains a nullable **`preferred_locale`**. It is set at registration, from the language switcher and on the profile page, and backfilled at sign-in.
5. The SEO surfaces from #102 (sitemap, robots, canonical, `noindex`) are updated for prefixed URLs.

**Personas**: Spanish- and French-speaking guests (primary). English guests, whose URLs gain `/en/`. Hosts and admins see no UI change; only the profile model gains a column.

The site is **pre-launch**, so there are no URL-compatibility or legacy-redirect obligations.

---

## Requirements

### Functional Requirements

**FR-1: Supported locales.** `common::locale::SupportedLocale` is a closed enum `{ En, Es, Fr }`. Its canonical codes are `"en"`, `"es"` and `"fr"`: lower-case, with no region. `En` is the default. It is the single source of truth for the API, the database `CHECK` constraint, the UI routing and the sitemap.

**FR-2: Prefixed routing.** Every guest `#[page]` and every HTML-rendering `#[route]` path in `web_ui_guest` gains a leading `/{locale}` segment. For example, `#[page("/listings/{slug}")]` becomes `#[page("/{locale}/listings/{slug}")]`, and `#[page("/")]` becomes `#[page("/{locale}")]`. This includes the HTMX fragments and the POST handlers that render views: quote, calendar, enquire, checkout, booking changes, messages and reviews.

**FR-3: Locale layer.** `#[layer("/{locale}")]` in `web_ui_guest/src/l10n.rs` parses the segment, accepts **only** the exact canonical codes from FR-1, and inserts the matching `topcoat::l10n::Locale` into the context with `cx.with(...)`. Anything else returns `404` before any page code runs. That includes `/de/…`, `/EN/…`, `/es-MX/…` and `/xx/…`. The guest layout moves from `#[layout("/")]` to `#[layout("/{locale}")]`. **Spike findings:** (1) The `path_param!` name **must** be `locale`, the same as the `{locale}` segment; any other name compiles and then panics on every request with a 500. Declare it in its own module (its generated `locale(cx)` would shadow `topcoat::l10n::locale`) and cover it with a request-level test. (2) Unprefixed pages see `try_locale(cx) == None`, so the layout and shared helpers must use `try_locale`.

**FR-4: Locale-agnostic endpoints** stay unprefixed and are **never** redirected on language:

| Endpoint | Why |
|---|---|
| `GET /robots.txt`, `GET /sitemap.xml` | Crawlers read them at the root. There is one of each for the whole site (Q1). |
| `GET /listings/{slug}/calendar.ics` | Calendar clients; language-neutral. |
| `GET /currency/{code}?next=` | Action route: it acts, then redirects to `next`, which already carries a prefix. |
| `POST /language/{code}`, `POST /language/offer/dismiss` (form field `next`) | New action routes (FR-8, FR-9). POST so Topcoat's origin policy refuses them cross-site. |
| `GET\|POST /logout` | Action route. It redirects to `/`, and the entry redirect then picks the locale. |
| Asset bundle URLs | Static. |

**FR-5: Entry redirect.** A global layer, `EntryRedirect`, is a struct implementing `topcoat::router::Layer` with `path() == None`, like `SecurityHeaders`. It is registered explicitly with `.layer(...)` in `main.rs`; a path-less `#[layer]` fn is not a `Layer` value and cannot be. The spike confirmed it receives a `NotFoundError` both for unmatched routes and for the locale layer's `not_found()`. It runs `next.run(...)` first. It acts only when the result is the router's **not-found error**, the method is `GET` or `HEAD`, and the first path segment is **not locale-shaped** (see below). In that case it responds `302 Location: /{resolved}{path}{?query}`. The headers are `Vary: Cookie, Accept-Language` and `Cache-Control: private, no-store`. The locale is resolved in this order:
1. A signed-in guest's `preferred_locale`, from one `get_user_profile` call. This is the only backend call this feature adds. It happens only on this redirect, and only when the browser has no valid `op_locale` cookie: that cookie mirrors the profile (it is set at sign-in and on every switch), so a stream of unmatched URLs from a signed-in browser costs no `user_api` calls (security review, low finding).
2. The `op_locale` cookie, validated against FR-1.
3. `topcoat::l10n::negotiate(accept_language(cx), SupportedLocale::LOCALES)`. `es-MX` → `es`, and `fr-CA` → `fr`.
4. `en`.

   - *Locale-shaped* means the segment matches `^[A-Za-z]{2,3}(-[A-Za-z0-9]{1,8})*$`. Such paths fall through to the `404` instead of being redirected, so `/de/listings` is a 404 and not `/en/de/listings`. A unit test asserts that no unprefixed guest route's first segment is locale-shaped.
   - Because the redirect only fires on a 404, every registered unprefixed route (FR-4) is served as-is without an allowlist.
   - Unprefixed `POST`, `PUT` and `DELETE` requests stay `404`. Redirecting them would turn the method into a `GET`, and every internal form is prefixed anyway.
   - **Email links** built by `booking_api` and `user_api` (`{guest_base_url}/bookings`, `/requests/{id}` and so on) stay unprefixed and resolve through this redirect. No email or backend URL changes are needed.

**FR-6: Links carry the locale.** Every internal `href`, form `action`, `hx-get`/`hx-post`, `see_other`/`HX-Redirect` target and `login_redirect` in guest code carries the active prefix:
   - In `web_ui_guest`, routed pages are linked with `href!(handler, locale: active(cx), …)`, so the links are compile-checked.
   - `web_ui_common` cannot depend on `web_ui_guest` (monorepo rule). Its guest-facing components (`shell_guest`, `listing_card`, `villa_card`, `listing_detail`, `currency_selector`, `date_range_calendar`) take a `prefix: &str` (`"/es"`) or fully built URLs as props, and join paths with `web_ui_common::l10n::localized(prefix, path)`.
   - `web_client::session::login_redirect(next)` is unchanged for the admin portal. The guest portal uses its own `support::login_redirect(cx, next)`, which returns `/{locale}/login?redirect=…`.
   - **Enforcement**: the source-scan test `no_unprefixed_internal_urls` (§Test Plan) fails on any literal `href="/`, `action="/`, `hx-(get|post|put|delete)="/`, `see_other("/` or `HX-Redirect` value starting with `/` in `web_ui_guest/src/**` or the guest-facing `web_ui_common` files. Its allowlist is the FR-4 endpoints and `#main`.

**FR-7: Translated UI.** Every user-visible string in `web_ui_guest` and in the guest-facing parts of `web_ui_common` comes from `t!`. That covers the shell, navbar, footer, toasts, steps, components, validation messages, `<title>`/meta descriptions, `aria-label`s and `alt` text. Host-entered content (listing name, description, house rules, add-on text, messages) is shown **as entered**.

**FR-8: Language switcher.** The guest shell gets a switcher next to `currency_selector`. It is a `<details>` menu with no JavaScript holding one small form per other locale: `POST /language/{code}` with a hidden `next` = the current path and query (the handler moves it under `/{code}`). It is a POST, not a link, because a signed-in switch also saves the profile: Topcoat's default origin policy then refuses a cross-site switch with 403 (security review, low finding). The `/language/{code}` handler:
   - validates `code` against FR-1 and ignores invalid codes with a `warn!`, as the currency route does;
   - sets the `op_locale` cookie with the currency cookie's attributes: `HttpOnly`, `SameSite=Lax`, `Secure` over HTTPS, `Path=/` and a 365-day max-age;
   - clears `op_locale_offer_dismissed`;
   - saves the profile for a signed-in guest (`save_profile_locale`). A failed save is logged with `warn!` and never blocks the switch;
   - redirects to `next` after `currency::local_path` sanitisation, **re-prefixed** with the chosen code (`swap_locale_prefix`), so a tampered `next` can neither leave the site nor land in another language.

   Each link has a `hreflang` attribute and its label in its own language with a matching `lang` attribute (`<a lang="es" hreflang="es">Español</a>`).

**FR-9: Profile/URL mismatch offer (Q2).** The guest layout compares the active URL locale `L` with the **`op_locale` cookie** `P`, which stands in for the profile preference: sign-in and every choice keep the cookie in sync with the profile, so the comparison needs no per-page API call. When the guest is signed in, `P ≠ L`, and `op_locale_offer_dismissed ≠ P`, the shell renders a dismissible `role="status"` banner with `lang=P`. Its text is resolved in `P` (`t!(locale_offer).resolve_in(&P)`, e.g. "Ver esta página en español") and it has two links:
   - **Switch**: a form posting `next={current page}` to `/language/{P}`.
   - **Dismiss**: a form posting `next={current page}` to `/language/offer/dismiss`. This sets the session cookie `op_locale_offer_dismissed={P}` (no Max-Age) and redirects back. If the preference later changes, the stored `P` no longer matches and the offer comes back.

**FR-10: Stored preference (Q7, refined).**
   - **Registration**: `NewUserRequest.preferred_locale = active(cx)`.
   - **Sign-in backfill**: after a successful `POST /{locale}/login`, if `UserResponse.preferred_locale` is `None`, the active locale is saved (best-effort, `warn!` on failure). Either way, the `op_locale` cookie is set from the resulting preference, as sign-in already does for currency.
   - **Profile page**: `/{locale}/profile` gains a **Language** `<select>`. Saving a different value updates the profile and the cookie, then redirects to `/{new}/profile`.
   - An existing non-null preference is **never** overwritten implicitly.

**FR-11: Locale formatting.**
   - **Dates and times**: `web_ui_common::l10n::fmt` wraps `topcoat::l10n::DateTime` (`l10n-datetime`), converting from `chrono::NaiveDate` / `DateTime<Tz>` after the call site's existing time-zone conversion (Jamaica, or listing-local). This replaces the ~33 human-facing `chrono` `format("%…")` calls. Machine formats stay as they are: `%Y-%m-%d` in input values, URLs and query params, and `%Y-%m` in calendar URLs.
   - **Month captions and weekday headers** in the calendar use Fluent messages: `cal_month-1…12`, `cal_weekday_short-0…6`, and `cal_caption = { $month } { $year }` with `$year` passed **as a string**, because a Fluent number would group it as `2,026`. Example captions: es `diciembre de 2026`, fr `décembre 2026`.
   - **Non-money numbers** (guest counts, bedrooms, star ratings such as `4,8`) may use `topcoat::l10n::Number` or Fluent `NUMBER()`.
   - **Money**: see FR-12.

**FR-12: Money formatting (Q3; the flagged design item is resolved here).** `web_ui_common::l10n::money::format_money(locale, currency, amount: Decimal, style) -> String`, where `style` is `Item` (2 dp) or `Headline` (whole units, `round_dp(0)`). It works in three steps:
   1. Round with `Decimal::round_dp` (the same rounding as `common::money`). Then build `fixed_decimal::Decimal::from_str(&amount.abs().to_string())`, an **exact string round-trip with no `f64`**.
   2. Format the figure with `icu_decimal::DecimalFormatter` (compiled CLDR data, already in the tree through `topcoat-l10n`). This gives the locale's grouping, decimal separator and minimum-grouping rule (`es`: `1234,50` but `12.345,50`; `fr`: U+202F narrow no-break space grouping).
   3. Place the symbol from an app-owned per-locale table. The pattern is a prefix in `en` and a suffix with U+00A0 in `es`/`fr`, and the minus sign comes first.

   | Currency | `en` | `es` | `fr` |
   |---|---|---|---|
   | USD | `US$1,234.50` | `1234,50 US$` | `1 234,50 $US` |
   | JMD | `J$1,234.50` | `1234,50 JMD` | `1 234,50 JMD` |
   | CAD | `CA$1,234.50` | `1234,50 CAD` | `1 234,50 $CA` |
   | GBP | `£1,234.50` | `1234,50 GBP` | `1 234,50 £GB` |
   | EUR | `€1,234.50` | `1234,50 €` | `1 234,50 €` |
   | other | `TTD 1,234.50` | `1234,50 TTD` | `1 234,50 TTD` |

   - **Verified against CLDR 47** (Task 1 spike, 2026-12-05, using Node ICU 77.1 / CLDR 47 as the reference and `icu_decimal` 2.4.0 for separators). Every cell is CLDR output with two app overrides in `en`: USD is `US$` (CLDR's bare `$` is ambiguous) and JMD is `J$` (decision 2026-12-05: keep the local convention, which is also today's display; CLDR has `JMD 1,234.50`). **No locale ever renders a bare `$`.** An ISO-code symbol is separated from the figure by U+00A0 (`1234,50 JMD`, `TTD 1,234.50`). Currencies not in the table use their ISO code. Unit tests pin every cell.
   - The guest portal's `common::money::{item_amount, total_amount, price_prefix}` call sites switch to `format_money`. This changes `en` output (for example `USD $14,133.00` becomes `US$14,133.00`), and the guest tests are updated to match. `common::money` itself is **unchanged** and stays the formatter for the admin portal, emails, CSV and tax documents.
   - Fluent messages receive money **as pre-formatted `String` arguments** (`$amount`, `$total`, `$price`) and must never wrap them in `NUMBER()`.

**FR-13: Client-side strings.** The guest shell renders `<script type="application/json" id="op-i18n">`. It holds the strings `ui.js` shows on guest pages: theme-toggle labels, the date-picker `aria-label`s, "Previous/Next month", unavailable-night announcements, `MONTH_NAMES` and `DAY_NAMES`. The JSON is serialised with `serde_json` and `<` is escaped as `<`. `ui.js` reads it once and keeps its current English literals as the fallback when the block is absent. Strings used only by the admin portal (photo upload, templates, row reordering) stay English.

**FR-14: Statutory documents stay English (invariant).** `/{locale}/bookings/{id}/documents/{number}` translates the page chrome. `tax_document_view` is wrapped in `<article lang="en">` and keeps `common::money` and English `chrono` formats whatever the locale.

**FR-15: Policy pages (Q5).** `/terms`, `/cancellation-policy`, `/privacy-policy` and `/house-rules` are translated. In `es` and `fr` they start with a translated notice that the English version is the official, legally binding text, linking to `/en/<same page>`.

**FR-16: `<html lang dir>`** comes from `locale(cx).id()` and `.direction()`. Page titles use Fluent keys, through `Metadata::from_fn` instead of the `titles::*` `&'static str` constants, and keep `site_config::page_title` appending the site name.

**FR-17: SEO (#102) for prefixed URLs.**
   - **Sitemap**: every static path and every listing, **once per locale** (`/en/listings/x`, `/es/listings/x`, `/fr/listings/x`). That is 3 × (3 + N) entries, sorted.
   - **robots.txt**: `PRIVATE_PREFIXES` splits into `LOCALIZED_PRIVATE` (`/checkout/`, `/bookings`, `/profile`, `/requests`, `/reviews/`, `/login`, `/register`, `/verify`, `/listings/*/quote|enquire|calendar`), which is emitted **once per locale** (`Disallow: /es/bookings`), and `UNPREFIXED_PRIVATE` (`/currency/`, `/language/`, `/logout`, `/listings/*/calendar`, which covers `.ics`). On a non-indexable site, `Disallow: /` is unchanged.
   - **`X-Robots-Tag: noindex`**: `SecurityHeaders::noindex_prefixes` changes from `&'static [&'static str]` to an owned `Vec<String>`, built once at startup by `seo::noindex_prefixes()` from both lists.
   - **Canonical** is the prefixed URL of the page being viewed.
   - `hreflang` alternates and `og:locale` remain **out of scope**.

**FR-18: Admin portal.** `web_ui_admin` stays English and unprefixed. Because the shared components now call `t!`, a root admin layer pins `locale!("en")` into the context. Shared `web_ui_common` helpers read the locale with `try_locale(cx)`, falling back to `en`, and never call the panicking `locale(cx)`.

### Exclusions / Non-Goals
- Translating the admin and host portals.
- Translating host-entered listing content (name, description, house rules, add-on descriptions).
- Localized transactional emails. `email_worker` stays English, and `preferred_locale` is the hook the follow-up will use.
- `hreflang` alternate links, per-language sitemap alternates and `og:locale`.
- Translating statutory documents (`tax_document`), which are permanently English for TAJ compliance.
- Right-to-left scripts, and locales beyond `en`, `es` and `fr`.
- Translating API error `message` text. The UI maps API `code` values instead (FR-19).
- Any change to pricing, tax or conversion math.

**FR-19: API errors in the UI.** `web_ui_guest::l10n::api_error_message(cx, &ApiError)` maps known `code`s (`DATE_UNAVAILABLE`, `VALIDATION_ERROR`, `HOLD_EXPIRED`, `NOT_FOUND`, `FORBIDDEN`, …; the list is enumerated from `api_core::AppError` during implementation) to `t!` keys. For an **unknown** code it shows the API's message in `en` and the translated generic `error_generic` in `es`/`fr`, and it logs the unmapped code once at `debug!`.

---

## Edge Cases & Failure States

| # | Case | Behaviour |
|---|---|---|
| 1 | `/de/listings`, `/EN/`, `/es-MX/` | `404` from the locale layer. Not redirected, because the segment is locale-shaped. |
| 2 | `/listings/about` | Matches `/{locale}/about` with `locale=listings` → `404` from the locale layer. The entry redirect then sees a 404 with a first segment that is not locale-shaped → `302 /en/listings/about` → `404` in `en`. Acceptable; no loop. |
| 3 | `//evil.example` (unprefixed) | The entry redirect targets `/en//evil.example`, which is a local path. A test asserts that the `Location` always starts with `/{code}/` or equals `/{code}`. |
| 4 | Tampered `next` posted to `/language/fr` (`https://evil`) | `local_path` → `/`, then re-prefixed → `/fr`. |
| 5 | `next` already prefixed with another locale (`/es/x` on `/language/fr`) | `swap_locale_prefix` → `/fr/x`. |
| 6 | Profile lookup fails during the entry redirect | `warn!`, then fall through to the cookie, `Accept-Language` and `en`. The redirect never errors. |
| 7 | Garbage or oversized `Accept-Language` | Topcoat's parser ignores invalid entries. Header size is bounded by hyper's limits. Falls back to `en`. |
| 8 | Invalid `op_locale` cookie (`xx`, script injection) | Ignored, never reflected. The next explicit choice overwrites it. |
| 9 | Missing translation at runtime | Topcoat renders the key and arguments (it does not fall back to another language). This is prevented by the CI `topcoat l10n check`, which fails on missing keys or arguments, and by the Playwright untranslated-key smoke test. |
| 10 | Fluent bidi isolation marks (U+2068/U+2069) around placeables | **Confirmed (spike):** Topcoat always adds them and cannot turn them off (`catalog.rs` never calls `set_use_isolating`). They are invisible in text nodes and kept there. For `<title>`, `<meta>` content and attribute values (`aria-label`, `title`, `alt`, `placeholder`), use `web_ui_common::l10n::plain(cx, t!(…))`, which resolves and strips U+2068/U+2069. Tests compare through the same stripping helper. |
| 11 | `DateTime::date(y,m,d)` rejects a value | `warn!`, then render the ISO date. Dates are not money, so this fallback is permitted (no money fallbacks). |
| 12 | Unknown currency code | The ISO code serves as the symbol, never a bare `$`. |
| 13 | Negative or zero amounts | `-US$325.50` / `-325,50 US$`; zero renders without a sign (matching `common::money`). |
| 14 | HTMX partial under `/{locale}/…` | The locale layer runs for fragments too. `hx-*` URLs come from `href!`, so a fragment can never come back in the wrong language. |
| 15 | Guest switches language mid-checkout (hold active) | Only presentation changes. `next` keeps the path and query (`slug`, dates, currency), and the hold is unaffected. |
| 16 | Signed-in guest with `preferred_locale = NULL` (pre-existing account) | Backfilled at the next sign-in (FR-10). Until then the entry redirect skips step 1. |
| 17 | Offer dismissed, then the guest changes language on another device | The cookie syncs at the next sign-in. The dismiss flag stores `P`, so a new `P` brings the offer back. |
| 18 | Two tabs, switch in one | Each URL keeps its language. Only the cookie and profile change. |
| 19 | Email link to `/bookings` for a signed-out user on a new device | Redirects to `/{AL or en}/bookings`, then the guard redirects to `/{locale}/login?redirect=/{locale}/bookings`. |
| 20 | Calendar `.ics`, robots and sitemap requests with `Accept-Language: fr` | Served directly, never redirected (FR-4). |
| 21 | `user_history` snapshot | It carries `preferred_locale` with no `CHECK`, so history rows stay valid if the supported set ever shrinks. |

---

## Technical Implementation

### Data Models & Schema

**Migration** (new, created with `sqlx migrate add add_user_preferred_locale`; the latest migration on `dev`, `20261204030119`, is already in the parent branch, per Q6):
```sql
ALTER TABLE "user" ADD COLUMN preferred_locale TEXT NULL
    CONSTRAINT user_preferred_locale_supported CHECK (preferred_locale IN ('en', 'es', 'fr'));
ALTER TABLE user_history ADD COLUMN preferred_locale TEXT NULL;
```
No index is needed, because the column is only ever read by primary key.

**`common/src/locale.rs`** (new):
- `pub enum SupportedLocale { En, Es, Fr }` with `ALL`, `DEFAULT`, `code() -> &'static str`, `FromStr` (exact lower-case only), `Display`, and serde as a lower-case string. Plus `ToSchema` for utoipa.
- `pub fn is_locale_shaped(segment: &str) -> bool`.
- It has no `topcoat` dependency, so the API crates stay free of UI dependencies. The UI converts to a `topcoat::l10n::Locale` with `code().parse()`, and a test asserts that this conversion succeeds for every variant.

**`common/src/models.rs`**: `NewUserRequest`, `UpdateUserRequest` and `UserResponse` (and `user_api`'s own `UserResponse`) gain `preferred_locale: Option<String>` with `#[serde(default)]`. *(Changed in Task 4: the field is a string that `user_api::locale_field` validates into `SupportedLocale`. A typed enum field would fail inside actix's JSON extractor, which returns a plain-text 400 instead of the structured validation error.)*

**`db_core`**:
- `models::{User, UserHistory, NewUser, UpdateUser}` gain `preferred_locale: Option<String>`.
- `user.rs` changes: select lists (lines 22 and 359), `create_user` insert (44), the history snapshot (83), and `update_user` (`preferred_locale = COALESCE($n, preferred_locale)`).
- Update every test fixture that builds `User` (`currency.rs`, `review.rs`, `staff.rs`, `reservation_change.rs`, `tax_document.rs`, `exchange_rate.rs`, `user.rs`).
- Run `cargo sqlx prepare --workspace`.

### API Endpoints (`app_api/user_api`)

| Endpoint | Change | Errors |
|---|---|---|
| `POST /api/v1/users` (`registration::create_user`) | Accepts `preferred_locale`, which is persisted. | Invalid value → `400` with the existing field-keyed validation body (`{"preferred_locale": [...]}`, like `slug`) |
| `PATCH /api/v1/users/user/{id}` (`profile::update_user`) | Accepts `preferred_locale`; omitted keeps the saved value. | Same |
| `GET /profile`, `GET /users/{id}` | `UserResponse.preferred_locale` | — |

No new endpoints. `booking_api` and `email_worker` are unchanged.

### `web_client`
- `UserResponse` gets the new field through `common`.
- `update_user_profile` passes `preferred_locale` through. There is no new method, because `save_profile_locale` reuses the existing profile-update call that `save_profile_currency` uses.

### Frontend Views

**Cargo features**: add `l10n-fluent` and `l10n-datetime` to `topcoat` in `web_ui_common` and `web_ui_guest`, and `l10n` in `web_ui_admin` (for the pinning layer). Add `icu_decimal` and `fixed_decimal` to `web_ui_common`, pinned to the versions `topcoat-l10n 0.12.1` uses, so there is one copy of the CLDR data.

**Catalogs**:
- `web_ui_common/src/l10n/{locale}/**/*.ftl` hold the shell, components and calendar strings. They are loaded by `messages!(pub "./l10n/{locale}/**/*.ftl")` in `web_ui_common/src/l10n/mod.rs`, which also holds `fmt`, `money`, `localized` and `swap_locale_prefix`.
- `web_ui_guest/src/l10n/{locale}/pages/*.ftl` hold one file per page module. They are loaded by `messages!("./l10n/{locale}/**/*.ftl")` in `web_ui_guest/src/l10n.rs`, which also holds the locale layer, `active(cx)`, `api_error_message` and `login_redirect`.
- **Key style**: snake_case, prefixed by page or component (`checkout_title`, `listing_card_per_night`), so `t!` calls survive rustfmt without string literals.
- `en` is the source. Claude drafts the initial `es` and `fr` translations during implementation. The originator reviews them **before the branch is merged to `main`** (Q4 gate). Merging to `dev` first is allowed.

**Routing changes (`web_ui_guest`)**:
- All ~64 handlers in `pages/*.rs` are re-pathed (FR-2).
- `layout.rs` moves to `#[layout("/{locale}")]`.
- New: `l10n.rs` (layer), `pages/language.rs` (`/language/{code}`, `/language/offer/dismiss`) and `entry.rs` (`EntryRedirect`, registered in `main.rs` *before* `SecurityHeaders` so redirects get the same headers).

**`web_ui_common/src/shell_guest.rs`**:
- `GuestShell` gains `locale: Locale`, `prefix: String` and `locale_offer: Option<LocaleOffer>`.
- `POLICY_LINKS` labels become keys.
- The nav, account menu, footer and mobile nav links use `prefix`.
- `<html lang dir>` comes from the locale. The shell adds the language switcher (DaisyUI `dropdown` styled like `currency_selector`), the offer banner (DaisyUI `alert`), and the `op-i18n` JSON block.

**Components**: `listing_card`, `villa_card`, `listing_detail`, `price_breakdown`, `date_range_calendar`, `currency_selector`, `toast`, `steps` and `chat` (guest side) switch to `t!`, `fmt`/`money` and prefixed URLs. `tax_document_view` is **excluded** (FR-14).

**`ui.js`**: reads `#op-i18n` for `MONTH_NAMES`, `DAY_NAMES` and the guest-facing labels listed in FR-13. CSP is unchanged: the block is `type="application/json"`, so it is never executed, and there is no `RuntimeLayer` and no `unsafe-eval`.

### Background Workers
None. `email_worker` stays English. Its links stay unprefixed and resolve through FR-5.

### CI
`.github/workflows/cicd_full_stack.yml`: install `topcoat-cli 0.12.1` (cached `cargo install --locked`), then run `topcoat l10n check` in `web_ui_guest` and `web_ui_admin`. A non-zero exit fails the build. Add the matching row to `CONSTRAINTS.md` §2. This adds a check; it weakens nothing.

---

## Performance Considerations

| Concern | Analysis / Budget |
|---|---|
| Catalog loading | `messages!` embeds the `.ftl` files at compile time, so there is no file I/O at startup or per request. Bundles are built per locale on first use. Measure the first-request parse cost; expected < 5 ms for a few hundred messages. |
| Binary size and cold start | `l10n-datetime` pulls in `icu_datetime` compiled data. **Gate**: measure the release `web_ui_guest` binary before and after. Cold start must stay < 300 ms p50 and < 1 s p95 on 0.25 vCPU / 256 MB (`/cloudrun-perf-audit`). If it regresses, replace `DateTime` with Fluent month/weekday tables (already needed for the calendar, FR-11) and drop the feature. |
| Per-request cost | The locale layer does O(1) parsing and a lookup in a 3-element set. The mismatch offer reads cookies only. **No backend calls are added on prefixed URLs.** |
| Entry redirect | Unprefixed GETs only. The router miss is cheap. It makes at most one `get_user_profile`, and only when there is a session. |
| Money formatting | One `DecimalFormatter` per locale, cached in a `LazyLock`/`OnceLock` map (construction loads data once). O(digits) per amount. |
| Sitemap | O(L × N) with L = 3. The listing pagination (`SITEMAP_PAGE_SIZE`, `SITEMAP_MAX_PAGES`) is unchanged. It stays far under the 50k-URL sitemap limit. |
| Memory | The catalogs (~3 × tens of KB) and the CLDR decimal data are static. They fit comfortably within 256 MB. |
| Blocking | All work is CPU-trivial, and there is no blocking I/O. No `spawn_blocking` is needed. |

---

## Security Mitigations

| Threat (OWASP) | Mitigation |
|---|---|
| **A01 Open redirect** via `next` or entry paths | `currency::local_path` sanitisation, then a forced `/{code}` re-prefix. The entry redirect builds `Location` only from the request path, under a validated prefix. Tests cover `//`, `/\`, control characters and absolute URLs. |
| **A01 IDOR** on preference saves | `PATCH /api/v1/users/user/{id}` is a service-to-service endpoint with **no per-user check** (verified in Task 4), so the portal is the trust boundary. `save_profile_locale` only ever takes the `user_id` of the signed-in session, never an ID from the request, and a Task 11 test asserts this. |
| **A03 Injection (XSS)** | The path locale, cookie and `code` are validated against a closed enum before use, and only canonical codes are ever rendered. Translations and Fluent arguments are escaped by `view!`, and nothing is marked raw. The `op-i18n` JSON escapes `<`. Host content stays in arguments, never in message source. |
| **A03 SQL** | All new queries are `sqlx::query!` with bound parameters. The `CHECK` constraint backs up the enum. |
| **A04 Insecure design: cache poisoning** | Prefixed responses depend only on the URL. Entry redirects carry `Vary: Cookie, Accept-Language` and `Cache-Control: private, no-store`. |
| **A05 Misconfiguration** | CSP is unchanged. Locale cookies copy the currency cookie's `HttpOnly`, `SameSite=Lax` and `Secure` attributes. Private pages stay `noindex` under every prefix (FR-17). |
| **A07 Auth** | Guards are unchanged. Login redirects keep the prefix, and `redirect` targets go through the existing local-path sanitisation. |
| **CSRF** | `/language/*` are POST forms, so Topcoat's default origin policy rejects cross-site submissions (403) before the route runs; a third-party page cannot change a signed-in guest's saved language. The profile save also needs a valid session cookie (`SameSite=Lax`). |
| **Compliance** | The tax-document English invariant (FR-14) is enforced by a test. |

---

## Test Plan

### Unit Tests (`cargo test -p common`)
- `SupportedLocale`: parse only the exact lower-case codes, serde round trip, `ALL`/`DEFAULT`, and every code parses as a topcoat `Locale`. The last one is tested in `web_ui_common`, because `common` has no topcoat dependency.
- `is_locale_shaped`: `en`, `es-MX` and `zh-Hant` are locale-shaped; `listings`, `about`, `bookings` and `robots.txt` are not.

### `web_ui_common` (`cargo test -p web_ui_common`)
- `money::format_money`: every cell of the FR-12 table, plus negative, zero, `0.005` rounding (matching `round_dp`), `Headline` whole units, `es` 4-digit vs 5-digit grouping, and the U+202F/U+00A0 code points. **Value invariance**: for each locale, stripping symbols and separators recovers the same digits as the `Decimal`.
- Lint test: no `.ftl` file applies `NUMBER()` to `$amount`, `$total`, `$price` or `$*_amount`.
- `fmt`: dates in all three locales; calendar captions `diciembre de 2026` and `décembre 2026`; the year is not grouped.
- `localized` and `swap_locale_prefix`: root, nested paths, query preserved, other-locale prefix replaced, unprefixed input.
- `shell_guest` render under `fr`: `lang="fr"`, prefixed nav links, a switcher of POST forms to `/language/en|es` carrying `next`, and `op-i18n` JSON that parses with no raw `</script`.
- Offer banner: shown when `P≠L` and not dismissed; hidden when dismissed for the same `P`; shown again for a new `P`; never shown when signed out.
- `tax_document_view`: output is identical when rendered under `en`, `es` and `fr` contexts.

### `web_ui_guest` (`cargo test -p web_ui_guest`, wiremock backends)
- **Routing**: each page responds `200` under `/en`, `/es` and `/fr`; `/de/listings`, `/EN` and `/es-MX/x` return `404`.
- **Entry redirect** table test: profile → cookie → `Accept-Language` → `en` precedence. Query preserved. The `Vary` and `Cache-Control` headers are set. `HEAD` redirects and `POST` returns 404. Profile API failure falls through. `//evil` stays local.
- **Agnostic endpoints**: `/robots.txt`, `/sitemap.xml`, `.ics`, `/currency/USD` and `/logout` with `Accept-Language: fr` and a `fr` cookie are not redirected.
- **`/language/{code}`**: sets the cookie with the right attributes, clears the dismiss flag, calls the profile update only when signed in, and re-prefixes `next`. An invalid code is ignored. Tampered `next` values are sanitised. A cross-site POST is refused with 403 and saves nothing; there is no GET switch.
- **Registration** sends `preferred_locale = es` under `/es/register`. **Sign-in backfill** updates the profile when it is `None` and does not call the update when it is set; both set the cookie. **Profile language change** redirects to `/{new}/profile`.
- **`no_unprefixed_internal_urls`**: a source scan in the style of the existing `seo_tests::routes` scanner (FR-6).
- **`unprefixed_routes_are_not_locale_shaped`**: a source scan.
- **SEO**: the sitemap has 3 × (static + listings) prefixed entries; robots has per-locale disallows plus the unprefixed ones; `noindex` is set on `/es/bookings` and not on `/es/listings`; the canonical of `/fr/listings/x` is `{base}/fr/listings/x`. Update the existing `seo_tests`, `sitemap_tests` and `page_titles_tests` (titles are now per locale).
- **Tax documents**: `/fr/bookings/{id}/documents/{n}` has a French page chrome and an English `<article lang="en">` with `common::money` figures.
- **Policies**: `es` and `fr` show the official-English notice linking to `/en/<page>`; `en` does not.
- **API errors**: `DATE_UNAVAILABLE` is translated in `fr`; an unknown code shows the API message in `en` and the generic message in `es`.
- **Money value invariance**: the checkout breakdown has the same amounts in all three locales (parsed back).

### Backend (`cargo test -p db_core -p user_api`, local Postgres)
- Migration applies. The `CHECK` rejects `'de'`. `NULL` is allowed.
- `create_user` and `update_user` persist `preferred_locale`. `COALESCE` keeps the old value when the request omits it. The history snapshot includes the column.
- `POST /api/v1/users` and `PATCH /api/v1/users/user/{id}` with `"preferred_locale":"de"` → `400` keyed on `preferred_locale`. A valid value round-trips in `UserResponse`, and an omitted value keeps the saved one.

### Admin (`cargo test -p web_ui_admin`)
- Admin pages render in English with `lang="en"`, and no `t!` key placeholders show in shared components.

### CI / tooling
- `topcoat l10n check` passes for `web_ui_guest` and `web_ui_admin` with zero errors.

### E2E (Playwright, `playwright/`)
- For each locale: a smoke crawl of the public pages (home, listings, listing detail, about, policies) asserts `lang`, no untranslated `key(args)` patterns, and no bare `$` amounts.
- `/` with `Accept-Language: es` → `/es`. The switcher on a listing page with dates keeps the slug and dates. After a reload of `/`, the remembered choice wins.
- Signed-in `fr` guest on `/en/listings` → the offer appears; dismissing it hides it on the next page; switching goes to `/fr/listings`.
- Full checkout under `/fr` up to the payment hand-off: amounts match the `en` run.
- Register under `/es` → the profile shows Español.

---

## Acceptance Criteria

- [ ] 1. The `SupportedLocale` enum exists, and the migration `add_user_preferred_locale` is a **new** file with the `CHECK` constraint. `sqlx prepare` is up to date.
- [ ] 2. `user_api` accepts, validates and returns `preferred_locale`. Invalid values → `400` keyed on `preferred_locale`.
- [ ] 3. Every guest page and HTML fragment is served only under `/en`, `/es` or `/fr`. Any other prefix returns 404.
- [ ] 4. Unprefixed GET/HEAD requests 302 with the order profile → cookie → `Accept-Language` → `en`, with `Vary` and `no-store`. Prefixed URLs never redirect on preference.
- [ ] 5. The FR-4 agnostic endpoints are served unprefixed and never language-redirected.
- [ ] 6. The language switcher keeps the path and query, sets the cookie, and saves the profile for signed-in guests.
- [ ] 7. The profile/URL mismatch offer appears in the profile's language, links correctly, and stays dismissed for the session.
- [ ] 8. Registration saves the active locale; sign-in backfills a `NULL` preference only; the profile page edits it.
- [ ] 9. No literal unprefixed internal URL remains in guest code (scan test green).
- [ ] 10. All guest-visible strings come from Fluent. `topcoat l10n check` passes in CI for the guest and admin binaries.
- [ ] 11. Dates are locale-formatted. Money goes through `format_money` (`Decimal`, no `f64`, no bare `$`). Amounts are value-identical across locales.
- [ ] 12. `tax_document_view` renders in English under every locale (test). Policy pages are translated with the official-English notice.
- [ ] 13. The sitemap lists every page once per locale. Robots and `noindex` cover private paths under every prefix. Canonical links point to the prefixed URL.
- [ ] 14. The admin portal is English and unprefixed, with no key placeholders.
- [ ] 15. The cold-start budget is met (< 300 ms p50, < 1 s p95) and the binary-size delta is recorded in the PR.
- [ ] 16. The originator has reviewed the `es` and `fr` translations, which Claude drafted, before the merge to `main` (Q4 gate; does not block `dev`).
- [ ] 17. Clippy (`-D warnings`, `missing_docs`), fmt, the unwrap scan and the full test suite are green.
