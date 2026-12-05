# Intent: i18n — Translated Guest Portal with Locale-Prefixed URLs and Locale Formatting

## Metadata
- **Author**: Originator (via GitHub Issue #108)
- **Date**: 2026-12-05
- **Status**: Approved (all questions resolved 2026-12-05)
- **Target Area**: Frontend (`web_ui_guest`, `web_ui_common`), with small additions in `web_client`, `app_api/user_api` and `db_core` for the stored language preference

---

## 1. Problem Statement & Motivation
The guest portal is English-only. Many of the guests Jamaican villas attract read Spanish or French first: travellers from Latin America, Spain, France, Quebec and the French Caribbean. Today they must read listing pages, the booking flow, prices and dates in English and in US formats. That costs conversions at the point where trust matters most (checkout).

The site is **not yet in production**. No public links, bookmarks or indexed URLs need to be kept, so the URL scheme can be designed from scratch with no redirect or migration burden. Doing this before launch avoids a later URL migration and the SEO reset that comes with it.

---

## 2. Proposed Outcome (The Vision)
A guest can use the whole guest portal in **English (`en`, default), Spanish (`es`) or French (`fr`)**. All UI text is translated, and dates, numbers and money amounts are formatted the way their locale writes them.

### Locale resolution (URL is the source of truth)
Every guest page lives under a locale prefix: `/en/...`, `/es/...`, `/fr/...`.

| Request | Behaviour |
|---|---|
| `/{locale}/...` with a supported locale | Render in that locale. **Never** redirect away based on cookie, profile or `Accept-Language`. |
| `/{locale}/...` with an unsupported locale | 404. |
| Unprefixed path (`/`, `/listings/x`) | 302 to the same path under the chosen locale, picked in this order: **signed-in profile preference → remembered-choice cookie → `Accept-Language` (negotiated) → `en`**. |
| Locale-agnostic endpoint (see list below) | Served without a prefix and never redirected. |

**Locale-agnostic endpoints (Q1):** these stay unprefixed.
- **`/robots.txt`:** crawlers only read it at the host root, so a per-locale `robots.txt` is ignored. There is exactly one, and its rules cover every locale prefix.
- **`/sitemap.xml`:** one sitemap for the site, listing every page in every locale. Splitting it into per-locale sitemaps behind a sitemap index only pays off at tens of thousands of URLs, and this site has a handful of listings.
- **Calendar exports (`*.ics`):** consumed by calendar clients and language-neutral.
- **Action and callback routes:** `/currency/{code}`, logout, auth and payment callbacks, and email verification and password-reset links. These act and then redirect to a prefixed page using the resolution order above. This lets the English-only emails keep working, and it decouples them from the future localized-email follow-up.
- **Static assets.**

**Profile/URL mismatch (Q2):** when a signed-in guest's profile language differs from the URL's locale, the page renders in the URL's locale. The shell shows a dismissible offer, in the profile's language, to switch to it (e.g. "Ver esta página en español"). The offer links to the same page under the profile's locale. Dismissing it is remembered in the cookie for the session, so the offer doesn't follow the guest across pages.

- **Language switcher** in the guest shell links to the **same page** in each other language (same path and query, different prefix). Choosing a language sets the cookie and, for a signed-in guest, saves the profile preference, mirroring today's currency selector (`/currency/{code}`, `support::remember_currency`, `save_profile_currency`).
- `<html lang dir>` matches the active locale.
- **HTMX partial requests**, form posts and every internal link and `hx-*` URL carry the active locale prefix.

**Why the URL rather than a cookie:** a URL with the locale in it can be shared, bookmarked and cached, and it is the approach Google recommends: separate URLs per language, no content negotiation on a single URL, and no automatic redirect away from a URL a user or crawler explicitly requested. Each URL always shows the same language, so a shared `/es/...` link opens in Spanish for the recipient. A cookie-only approach would show the same URL in different languages to different people, which breaks crawling, CDN caching and link sharing. The cookie and profile preference still matter, but only to choose the **entry** locale for unprefixed URLs.

### Locale-aware formatting
- **Dates and times** (stay dates, booking timestamps, message times, calendar labels) are formatted for the active locale.
- **Numbers and money amounts** use locale grouping and decimal separators (`1,234.50` vs `1 234,50`). **The locale decides the whole money presentation (Q3):** symbol or code, its position, spacing and separators (e.g. `US$1,234.50` in `en`, `1 234,50 $US` in `fr`, `1234,50 US$` in `es`), following CLDR conventions. Amounts that need disambiguation (JMD vs USD both use `$`) must still identify the currency unambiguously in every locale.
- **Money stays `rust_decimal::Decimal` end to end.** Only the rendered string changes.

---

## 3. Scope Boundaries
### In Scope (MVP)
- Fluent message catalogs for `en`, `es` and `fr`, embedded at compile time, covering every user-visible string in `web_ui_guest` and the guest-facing parts of `web_ui_common` (guest shell, navbar, footer, components used by guest pages, toasts, validation and error messages shown to guests).
- Locale-prefixed routing for all guest pages, an unprefixed-path redirect, and a language switcher in the guest shell.
- A stored language preference on the user profile (alongside `default_currency`), plus a remembered-choice cookie.
- Locale-aware formatting of dates, numbers and money amounts on guest pages.
- **Updating the existing SEO surfaces (#102) for the new URL shape:** `sitemap.xml` lists the prefixed URLs, `robots.txt` disallow rules cover every locale prefix, and canonical links point at the prefixed URL of the page being viewed.
- A CI check that fails on missing or broken translations (`topcoat l10n check`).
- Initial `es` and `fr` translations, **reviewed by a native speaker before launch (Q4)**. The review is a release gate, not a follow-up.
- **Translated policy pages (Q5):** cancellation, privacy, terms and house policies are translated, and each non-English version shows a translated notice that the English version is the official, legally binding text, with a link to it.
- **New guest locale default (Q7):** when a shadow user is created at checkout (and on registration), the active locale is saved as their profile language preference.

### Out of Scope / Non-Goals
- **Admin and host portal translation.** `web_ui_admin` stays English and unprefixed.
- **Translated listing content** (name, description, house rules, add-on descriptions). Host-entered content shows as entered. Deferred to a follow-up issue.
- **Transactional emails in the recipient's language.** `email_worker` stays English. The stored profile preference added here is the hook a follow-up will use.
- **`hreflang` alternate links and per-language sitemap alternates.** Deferred to a follow-up. The MVP only keeps the sitemap, robots and canonical links correct for prefixed URLs.
- **Statutory documents.** `tax_document` and other statutory documents always stay in English for TAJ compliance, whatever the active locale. This is an invariant, not just a deferral. (Policy pages are different: they are translated, with an "English is official" notice. See Q5.)
- Right-to-left languages, and locales beyond `en`, `es` and `fr`.
- Translating API error payloads. Backend `code` values stay as they are, and the UI maps them to translated messages.

---

## 4. Affected Systems & Stakeholders
- **User Personas**: Spanish- and French-speaking guests (primary); English guests (URLs gain `/en/`); hosts and admins (unaffected UI, profile model gains a field).
- **System Components**:
  - `web_ui_guest`: every `#[page]` and `#[route]` (~64) moves under a locale module or param. About 67 hard-coded `href="/..."` and `hx-*="/..."` URLs, plus `redirect` targets, must become locale-aware. `seo/` (sitemap, robots, canonical), `pages/currency.rs` (switcher precedent), `support.rs`.
  - `web_ui_common`: `shell_guest.rs` (`lang`/`dir`, switcher, navbar links), guest-facing components (`listing_card`, `villa_card`, `listing_detail`, `price_breakdown`, `date_range_calendar`, `currency_selector`, `toast`, `steps`). Around 33 `chrono` `format("%...")` call sites need locale formatting. `tax_document_view` must stay English.
  - `ui.js` / client-side hooks: any client-rendered text or date labels (e.g. the date-range calendar) must receive the locale.
  - `web_client`: profile DTO gains the language preference.
  - `app_api/user_api` and `db_core`: the users table gains a nullable preferred-locale column (constrained to supported codes), and the update-profile request accepts it. Shadow-user creation (`booking_api` checkout path) and registration set it from the active locale (Q7). It is added in a **new** timestamped migration (Q6), because the latest migration on `dev` (`20261204030119_create_message_template_table.sql`) is already in the parent branch.
  - CI workflow: adds the translation check.

---

## 5. Constraints & Non-Negotiable Invariants
- **Domain Invariants**:
  - No `f32`/`f64` for money. Topcoat's `l10n::Number` and Fluent `NUMBER()` are `f64`-backed, so **they must not be used for money amounts**. Money formatting goes through a `Decimal`-based formatter (in `common` or `web_ui_common`), and the formatted string is passed into `t!` as an argument. Fluent's currency style is unsupported anyway.
  - Statutory documents (`tax_document`) render in English regardless of locale.
  - Pricing, tax and currency conversion are untouched; only presentation changes.
- **Performance Budgets**:
  - Message catalogs are embedded at compile time; no file I/O at startup or per request. Cold start stays within budget (< 300 ms p50, < 1 s p95 on 0.25 vCPU / 256 MB).
  - Locale resolution happens once per request in a `#[layer]` and is read from `cx`. No extra backend call on prefixed URLs. The profile lookup only happens on the unprefixed-path redirect for signed-in guests.
- **Security & Compliance**:
  - CSP is unchanged. No `RuntimeLayer` and no `unsafe-eval`. The switcher is plain links.
  - The locale cookie follows the currency cookie's attributes (`HttpOnly`, `SameSite=Lax`, `Secure` over HTTPS). Its value is validated against the supported set and never reflected unvalidated.
  - The locale in the path is validated against the supported set (unknown values return 404 and never reach templates).
  - Translated strings are escaped by `view!` like any other text. Fluent arguments carrying user content are never marked raw.
- **Topcoat conventions**: set the locale in a `#[layer]`, not a `#[layout]`. Use `t!` from `messages!`, `cx: &Cx` first, and no `.unwrap()`/`.expect()` in handlers (the `locale(cx)` accessor panics when no locale is set, so prefer `try_locale` or guarantee the layer runs).

---

## 6. Success Metrics & Signals
- **Leading Indicators**:
  - `topcoat l10n check` passes in CI with 100% key coverage for `en`, `es` and `fr`, and the build fails on any missing key or argument.
  - Every guest page renders under `/en`, `/es` and `/fr` with no untranslated key placeholders (Playwright smoke run per locale).
  - Unprefixed URLs redirect according to the resolution order: profile → cookie → `Accept-Language` → `en`. Prefixed URLs never redirect on preference.
  - The switcher keeps the current path and query, and the choice persists across sessions (cookie) and devices (profile).
  - Money amounts on checkout and price breakdowns are identical in value across locales, and unit tests compare the formatted strings for each locale.
  - Tax documents render in English under every locale prefix. Policy pages render translated, with the "English is official" notice and a link to the English version.
  - A signed-in guest whose profile language differs from the URL sees the switch offer. Dismissing it hides the offer for the session.
  - A shadow user created at checkout under `/fr/...` has `fr` saved as their profile preference.
  - `/robots.txt`, `/sitemap.xml`, `.ics` exports and callback routes respond without a prefix and never redirect on language.
  - A native speaker has signed off on the `es` and `fr` copy.
  - The sitemap, robots and canonical tests (#102) pass against prefixed URLs.
- **Lagging Indicators**:
  - Booking conversion rate for sessions in `es`/`fr` is comparable to `en` sessions after launch.
  - Share of guest sessions served in `es`/`fr`.

---

## 7. Open Questions & Policy Concerns
All originator questions were resolved on 2026-12-05:

- [x] **Q1 — Locale-agnostic routes.** Yes. `robots.txt` (crawlers only read it at the root), one site-wide `sitemap.xml` covering all locales, `.ics` exports, and action and callback routes stay unprefixed (see §2).
- [x] **Q2 — Profile vs. URL.** The URL wins. The guest is offered a switch to their profile language.
- [x] **Q3 — Money presentation.** The locale decides it (CLDR), and the currency must stay unambiguous.
- [x] **Q4 — Translation review.** The originator arranges a native-speaker review, and it gates the release.
- [x] **Q5 — Policy pages.** Translated, with an "English is the official version" notice.
- [x] **Q6 — Migration.** A new migration, because the latest one is already on `dev`.
- [x] **Q7 — New-guest default.** The active locale is saved to the profile for shadow users and registrations.

### Flagged for design (Stage 2)
- [ ] Choose a CLDR-backed money formatter that works from `Decimal` without an `f64` round-trip (e.g. `icu_decimal` with `fixed_decimal` built from the `Decimal` string, plus currency pattern data), and decide how to keep JMD and USD distinct where both render as `$`.
- [ ] Decide how internal links are built (a locale-aware link helper or `href!` throughout) so no hard-coded `/...` URLs remain, and add a test that enforces it.
