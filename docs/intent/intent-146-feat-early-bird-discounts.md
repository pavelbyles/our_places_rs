# Intent: Early-Bird Discounts (Lead-Time and Booking-Deadline Rules)

## Metadata
- **Author**: Originator (via GitHub Issue #146)
- **Date**: 2026-12-07
- **Status**: Draft
- **Target Area**: Fullstack (`common`, `db_core`, `app_api/booking_api`, `app_api/listing_api`, `app_api/email_worker`, `web_client`, `web_ui_common`, `web_ui_guest`, `web_ui_admin`)

---

## 1. Problem Statement & Motivation
Hosts can only reward guests automatically for staying longer, through the weekly/monthly percentage on each listing. They have no way to reward guests for **booking early**. For Jamaican villas, early bookings are what fill peak windows such as Christmas to New Year and Easter. Today an early-booking offer must be arranged by hand or with a promo code, and the guest has to know about the code and remember to enter it.

Like promo codes (#106), an early-bird discount changes what the guest pays, the tax charged and what the host receives. It has to be a step in the priced booking, not a display-only line, and it has to appear the same way on every quote, booking record, email, tax document and payout.

---

## 2. Proposed Outcome (The Vision)
1. **Host-defined rules per listing**, any number of each type:
   - **Lead time**: booked at least **N days** before check-in → **X%** off every night.
   - **Booking deadline**: booked on or before **date D** → **X%** off **only the nights** inside the stay window **[start, end]**.
   - Validation: `0 < X < 100`, `N ≥ 1`, `start ≤ end`.
2. **Automatic matching**: "booked" means the moment the checkout hold is created. Days ahead and deadlines are measured in Jamaica local dates (`common::reference::listing_today`). If several rules match, **only one applies**: the one that saves the guest the most money. Ties go to the earliest-created rule.
3. **Fixed pricing order**: weekly/monthly → **early bird** → promo code. Each step takes its percentage off what the previous step left.
   - **Base**: nightly rates plus extra-guest fees, after weekly/monthly. This is the same base the weekly/monthly discount uses in `common/src/pricing.rs`.
   - **Deadline amount**: X% × the in-window nights' share of the post-weekly/monthly subtotal.
   - **Not discounted**: cleaning fee, add-ons, damage deposit. GCT and the 5% platform fee are calculated from the reduced subtotal, as they are now.
   - **Rounding**: 2 dp at each step, `rust_decimal` only.
   - **Custom quote**: a host's custom quote replaces the early-bird discount, as it already does for weekly/monthly (`with_custom_stay_price`).
4. **Date changes are repriced**: a date change is priced as a new booking made on the day of the change, so the rules are checked again from that date. This closes the loophole of booking far ahead and then moving the stay closer. The host can still keep the original discount through the existing change quote.
5. **Snapshot on the booking**: the applied rule's ID, type, percentage and amount are saved on the booking. Later edits to a rule don't change existing bookings.
6. **Its own line everywhere**: the early bird is a line item separate from `discount_value` in the quote, booking, confirmation and other emails, tax document and payout CSV.
7. **Guest display**:
   - Any price for specific dates includes the discount and shows its own line, translated into EN/ES/FR, e.g. "Early-bird discount (10%) −$1,254". This covers search results with dates, the listing page quote and checkout.
   - The listing page shows a note for each active rule, e.g. "Book 90+ days ahead: 10% off" or "Book by 31 Mar: 10% off 20 Dec–5 Jan".
   - "From US$X / night" prices without dates don't change.
8. **Admin**: rules are managed on each listing's pricing page, next to the weekly/monthly discounts.

---

## 3. Scope Boundaries
### In Scope (MVP)
- A new table for early-bird rules (not columns on `listing`), plus early-bird snapshot columns on `booking`, all in **one new timestamped migration**. The latest migration (`20261205214250_add_user_preferred_locale.sql`) is already on `main`, so a new file is required.
- A pure matching and amount function in `common` that takes `(rules, check_in, check_out, booked_on, post-weekly/monthly nightly lines)` and returns `Option<AppliedEarlyBird>`.
- A new `BookingCalculator` step between `Discounted` and `PromoApplied` in `common/src/pricing.rs`, also wired into `price_before_promo` / `StayPricingInput`. Quotes, holds and search totals all pass through there, so they can't disagree.
- The early-bird line on every pricing path: hold (`bookings.rs`), direct update (`booking_updates.rs`), change quote (`reservation_changes.rs`), stay pricing and quote endpoints (`stay_pricing.rs`), the listing search totals (`listing_api/src/apis.rs`) and request-to-book snapshots (`StayPriceSnapshot` in `common/src/booking_request.rs`).
- Promo terms applied to the post-early-bird subtotal, so `promo_stay_discount` is calculated on the reduced base.
- Host payout, ledger and CSV show the early bird as a separate deduction from the host's gross (`common/src/payout.rs`, `common/src/csv.rs`, `db_core/src/payout_ledger.rs`).
- The early-bird line in tax documents (`common/src/tax_document.rs`, `db_core/src/tax_document.rs`, `web_ui_common/.../tax_document_view.rs`), emails (`common/src/email.rs`, `email_worker`), `price_breakdown.rs`, and the display-currency conversion in `booking_api/src/apis/mod.rs`.
- CRUD endpoints for rules in `booking_api` or `listing_api`, enforced server-side: admin for any listing, host for owned listings only, otherwise 403. Validation errors are typed.
- Rule notes on the listing page, and i18n keys for EN/ES/FR.
- Updates to `openapi.yaml`, `openapi-prod.yaml` and `.sqlx/` metadata, and the pricing order in `docs/ARCHITECTURE.md` §4.2.
- Tests: pure `common` tests for matching boundaries, highest amount wins and the tie-break, in-window share (inside, partly inside, outside), stacking order and rounding. DB integration tests for the booking snapshot, repricing on a date change and a custom quote replacing the discount. Playwright coverage for the admin rule editor and the guest discount line.

### Out of Scope / Non-Goals
- Rules shared across listings or managed centrally (like promo codes).
- Last-minute discounts.
- Linking the early bird to non-refundable terms.
- Exceptions to stacking. It always stacks with weekly/monthly and promo.
- Discounted "from" prices.
- Applying rules to existing bookings, or backfilling snapshot columns on them.
- Rules on cleaning fees, add-ons or deposits.
- Platform-funded early bird. The host pays for it, the same as weekly/monthly and promo.

---

## 4. Affected Systems & Stakeholders
- **User Personas**: Guests (see and receive the discount), Hosts (create rules for their own listings, pay for the discount), Admin (manages rules on any listing, reconciles payouts and tax).
- **System Components**:
  | Layer | Component |
  |---|---|
  | Domain | `common/src/pricing.rs` (new calculator state), new `common/src/early_bird.rs`, `booking_request.rs` snapshot, `payout.rs`, `csv.rs`, `tax_document.rs`, `email.rs` |
  | DB | New migration: rule table + booking snapshot columns; `db_core/src/booking/{hold,update,queries}.rs`, `reservation_change.rs`, `booking_request/{request,quote,convert}.rs`, `payout_ledger.rs`, `tax_document.rs` |
  | APIs | `booking_api` (holds, updates, change quotes, quotes, requests, ledger, documents, notifications), `listing_api` (search totals, rule notes on listing detail) |
  | Worker | `email_worker` templates |
  | Frontend | `web_ui_admin` listing pricing UI; `web_ui_guest` search cards, listing page, quote, checkout, bookings, documents; `web_ui_common` price breakdown and tax document view; locale files |

---

## 5. Constraints & Non-Negotiable Invariants
- **Domain Invariants**:
  - `rust_decimal::Decimal` only. No `f32`/`f64`. Round to 2 dp at each step.
  - Exactly zero or one early-bird rule per booking. The choice is deterministic (highest amount, then earliest `created_at`, then ID as the final tie-break).
  - "Today" is always `listing_today(now)` (Jamaica, UTC−5). The server clock is never read inside pure functions; `booked_on` is passed in.
  - The snapshot on the booking is immutable once written, except when the booking is repriced through a date change or change quote.
  - `fits_booking_columns` must count the new amount so overflow checks still hold.
  - Every money surface (quote, hold, booking, email, tax doc, ledger, CSV) shows the same early-bird amount, a parity test like `web_ui_common/tests/money_parity.rs`.
- **Concurrency**: hold creation keeps `SELECT ... FOR UPDATE` availability locking. Rule lookup happens inside the same transaction, so the price on the hold matches the rules read at that moment.
- **Performance Budgets**: search with dates must not add N+1 queries. Rules load in one batched query per search page. Cloud Run cold start stays within budget (<300 ms p50).
- **Security & Compliance**: rule CRUD is authorized server-side by listing ownership. GCT is calculated on the reduced base, and the tax document must show the discount so the taxable amount reconciles.
- **Error Handling**: typed 4xx for invalid rules (`EARLY_BIRD_INVALID_PERCENT`, `..._INVALID_LEAD_DAYS`, `..._INVALID_WINDOW`), no silent fallbacks on money, `tracing` logs on 5xx.
- **Pre-launch**: no URL or data backward compatibility needed (no prod data).

---

## 6. Success Metrics & Signals
- **Leading Indicators**:
  - For a fixed booking date, the same stay prices identically in search, listing quote, checkout, hold and stored booking (parity tests green).
  - Boundary tests pass: lead time at exactly N days (applies) and N−1 (doesn't); deadline at exactly D (applies) and D+1 (doesn't); window start and end nights included.
  - A date change made after the deadline drops the discount unless the host's change quote keeps it.
- **Lagging Indicators**:
  - Share of peak-window bookings (Dec–Jan, Easter) made more than 90 days ahead on listings with rules, compared with the prior season.
  - No manual price corrections or support tickets about early-bird totals in the first month.

---

## 7. Open Questions & Policy Concerns
- [ ] **Request-to-book / enquiry timing**: requests store a `StayPriceSnapshot` when the guest submits, and `convert_offer_to_hold` reuses that snapshot when the host accepts. Is "booked" the request submission (the guest's price is honoured) or the hold conversion (the issue's literal rule)? Recommendation: price at **submission**, because the guest accepted that price and the host's accept or quote is the override.
- [ ] **Deadline "in-window share"**: is the share calculated from per-night rates (seasonal overrides and extra-guest fees per night), or pro rata by night count? Per-night is more accurate when the window spans a season change. Recommendation: per-night amounts, then the post-weekly/monthly ratio applied.
- [ ] **Interaction with weekly/monthly on the deadline share**: weekly/monthly is a flat percentage, so the share is the same either way. Confirm that the in-window share of the post-weekly/monthly subtotal equals the in-window nights × (1 − weekly%).
- [ ] **Admin location**: weekly/monthly sits in the "Pricing & fees" fieldset of the listing edit form (`web_ui_admin/src/pages/listings/form.rs:1083`), not on a separate pricing page. Rules are a repeating collection: put them inline in that fieldset (HTMX rows), or on a sub-page like `addons.rs`?
- [ ] **Rule lifecycle**: are rules hard-deleted, or soft-deactivated? The booking snapshot keeps the type, % and amount, so a hard delete is safe if the snapshot doesn't need a foreign key. Is a deadline rule hidden from the listing page once D passes, or archived automatically?
- [ ] **Deadline rule that can't apply**: should creation reject `D` after `end`, or `end` in the past? (A booking on day D for nights before D isn't possible.)
- [ ] **Search with dates**: lead time depends on today's date, so search totals are no longer cacheable across days. Confirm there's no response caching on the search endpoint that assumes otherwise.
- [ ] **Booking updates by admin** (`booking_updates.rs`): is an admin edit to dates repriced like a guest date change (rules re-checked from today), or does it keep the snapshot?
- [ ] **Currency of the note**: listing page notes are percentage-only, so no FX is needed. Confirm that the date format in notes follows the guest locale (EN "31 Mar", ES "31 mar", FR "31 mars").
