# Spec 146: Early-Bird Discounts (Lead-Time and Booking-Deadline Rules)

> Driven by GitHub Issue #146. Intent: [intent-146](../intent/intent-146-feat-early-bird-discounts.md). Design decisions D1–D15 were settled on 2026-12-07 (§1.9).
>
> **Engineering Review Status**: LOCKED
> **Review Date**: 2026-12-07 (2 rounds)
> **Review Panel**: Lead Architect, Edge Case Analyst, Security Reviewer, DB Guardian, QA Strategist

## Overview
Hosts give guests a percentage off for booking early. A rule belongs to one listing and is one of two kinds:

- **Lead time**: booked at least N days before check-in → X% off every night.
- **Booking deadline**: booked on or before date D → X% off only the nights inside the window [start, end].

Matching rules are applied automatically. Only one rule applies per booking, the one that saves the guest the most. Pricing runs in a fixed order: weekly/monthly → early bird → promo code → tax → platform fee. That order is enforced by a new `BookingCalculator` type-state, so no pricing path can skip the early-bird step.

Each booking keeps an immutable snapshot of the rule that applied. The early bird is its own line on every surface: search totals, quotes, checkout, the booking, emails, tax documents, and the payout ledger and CSV.

The host pays for the discount, the same as weekly/monthly and promo discounts. This raises the value of early bookings for peak windows (Christmas to New Year, Easter) without manual offers or codes.

**Personas**: Guest (sees and receives the discount) · Host (manages rules on their own listings, pays for the discount) · Admin (manages rules on any listing, reconciles tax and payouts).

---

## 1. Requirements

### 1.1. Rules
1. **Kinds**:
   - `lead_time` (`lead_days`)
   - `booking_deadline` (`book_by`, `window_start`, `window_end`)
   - Each listing can have any number of rules of each kind, up to **20 live rules per listing** (live means not deleted).
2. **Percentage**: `0 < percent < 100`, with at most 2 decimal places. Values with more decimal places are rejected, not rounded.
3. **Lead days**: `1 ≤ lead_days ≤ 1095`.
4. **Deadline window**:
   - `window_start ≤ window_end`. Both dates are inclusive, and a night is identified by its date (the night of `d` runs from `d` to `d+1`).
   - On create and edit, `window_end ≥ today` (Jamaica). A window that has already ended can never apply.
   - `book_by` has no ordering constraint against the window. It may fall before, inside or after the window.
5. **Lifecycle (D4)**:
   - Rules are editable.
   - Each rule has an `is_active` toggle (pause and resume).
   - **Delete is a soft delete** (`deleted_at`), so the rule ID in a booking snapshot can always be traced.
   - Edits, pauses and deletes never change existing bookings, requests, quotes or change requests, because those carry snapshots.
6. **Visibility**: a rule is **offered** when it is active, not deleted, and its deadline (if it has one) has not passed: `book_by ≥ today` and `window_end ≥ today`. Only offered rules are matched or shown to guests. A rule whose deadline has passed stays in the admin list, labelled "Expired".

### 1.2. Authorization
| Action | Admin | Host |
|---|---|---|
| List, including paused and expired rules | Any listing | Own listings (`listing.user_id = caller`) |
| Create, edit, pause, delete | Any listing | Own listings |

- Every other staff or guest caller gets 403. A listing that doesn't exist, or a rule that doesn't belong to the listing in the path, gets 404.
- Guests see only offered rules, through the public listing detail response (§3.4).
- The checks follow the existing `listing_api` add-on pattern (`addons.rs`, the owner-or-admin check).

### 1.3. Matching
Inputs: the offered rules, `check_in`, `check_out`, `booked_on` (a Jamaica `NaiveDate`, never read from the clock inside `common`), and the stay's per-night amounts.

| Kind | Matches when |
|---|---|
| `lead_time` | `(check_in − booked_on).num_days() ≥ lead_days` |
| `booking_deadline` | `booked_on ≤ book_by` **and** at least one night of the stay is in `[window_start, window_end]` |

**Which date counts as `booked_on`** (D1, D2):

| Path | `booked_on` |
|---|---|
| Public, preview and signed-in quote; search totals; checkout hold | today (Jamaica) when priced. The hold re-checks the match under the listing lock (D11). |
| Request-to-book (#105) | the **submission** date; the snapshot is honoured when the request converts |
| Reservation change, dates changed | the date the change was **quoted or created**; approval applies the stored snapshot, as today |
| Staff booking edit (`booking_updates.rs`), dates changed | the date of the edit |
| Reservation change or staff edit, **dates unchanged** | not matched again: the booking's saved terms are re-applied (§1.5) |

**One clock**: `booked_on` always comes from the server, never from a request body. It is `common::reference::listing_today(now)`, and `common::availability::jamaica_today` is changed to delegate to it, so the two can't drift. In `booking_api` and `db_core`, the date is passed in as a parameter (`today`/`booked_on`) to `price_stay`, `search_stay_totals` (`listing_api/src/apis.rs:211`), the hold insert, and the change and edit pricing functions, following `compute_reservation_change_quote(…, today_jm)`. Only the HTTP handlers read `Utc::now()`, so integration tests can fix the date.

**Selection**: calculate the amount (§1.4) for every matching rule and keep the largest. Ties go to the earliest `created_at`, then the lowest `id`, so the choice is fully deterministic. A rule whose calculated amount is 0 doesn't count as a match.

### 1.4. Pricing Order and Amounts
All amounts are in the payment currency. `round` is `round_dp(2)`, as in `common::pricing`. Each discount step rounds once.

```text
n_d = converted nightly rate for night d + extra_guests × extra_guest_fee_per_night
S   = Σ n_d over all nights                (sub_total_price, unchanged)
L   = weekly/monthly discount              (discount_value, unchanged)
A   = S − L

lead_time:          E = round(A × p / 100)
booking_deadline:   W = Σ n_d for nights d in [window_start, window_end]
                    E = round(A × W × p / (S × 100))      (W = 0 → no match)

A_e = A − E                                 (early_bird_discount = E)
promo applies to A_e (and the cleaning fee, depending on scope), exactly as today:
A'  = A_e − P_A
C'  = C − P_C

tax       = round((A' + C' + taxable add-ons) × tax_rate)
platform  = round(A' × 5%)
total     = A' + C' + add-ons + tax + platform + deposit
host gross = round((A' + C' + add-ons) × host_rate)       (host pays E)
```

- Weekly/monthly is one flat percentage, so the in-window share of `A` is `A × W / S`. This is the issue's "in-window nights' share of the post-weekly/monthly subtotal", worked out from the actual per-night amounts. Seasonal overrides inside or outside the window are weighted correctly.
- **Promo eligibility** (`min_booking_value`) and promo amounts use the post-early-bird `A_e`, because each step works on what the previous step left.
- **Not discounted**: the cleaning fee, add-ons and the damage deposit.
- **Custom price** (`with_custom_stay_price`: a request quote or a host change quote): the early bird is zero. A custom price replaces the whole stay subtotal, as it already does for weekly/monthly and promo.

**Worked example**: 10 nights at 1,000, no extra guests, weekly 10%, cleaning 200, deposit 500, 15% GCT. Rules: lead time 10% (matches), and a deadline at 15% whose window covers 4 of the nights (matches). Promo 10%, scope `stay`.

| Line | Amount |
|---|---|
| `S` / `L` / `A` | 10,000.00 / 1,000.00 / 9,000.00 |
| Lead-time `E` | round(9,000 × 10%) = **900.00** |
| Deadline `E` | round(9,000 × 4,000 × 15 / (10,000 × 100)) = 540.00 |
| Applied (largest) | lead time, 900.00 → `A_e` = 8,100.00 |
| Promo `P_A` / `A'` | 810.00 / 7,290.00 |
| Tax | round((7,290 + 200) × 15%) = 1,123.50 |
| Platform | round(7,290 × 5%) = 364.50 |
| **Total** | 7,290 + 200 + 1,123.50 + 364.50 + 500 = **9,478.00** |

The example goes into `common/testdata/stay_pricing_golden.json` as a new case.

### 1.5. Booking Changes (D2)
- **Dates changed** (reservation change, or staff edit; this includes a change to the check-out date alone, D12):
  - The booking is priced as a new booking on the day of the change. This applies to bookings with no saved discount too (D14), so a date change can gain an early bird as well as lose one. Offered rules are matched with the `booked_on` from §1.3. The result replaces the snapshot, or clears it when nothing matches.
  - The change quote shows the old and new early-bird lines, so the guest sees a lost discount before accepting.
  - The host can keep the original discount by **quoting** the change with a custom price, which uses the existing host-quote flow.
- **Dates unchanged** (only the guest count or add-ons change): the booking's saved `early_bird_terms` are re-applied to the new subtotal.
  - Lead time always applies again.
  - A deadline rule recalculates `W` over the same nights.
  - The rule's current state (edited, paused, deleted) is ignored.
  - The saved terms are re-read under the booking lock, not taken from the pre-transaction read.
  - If the re-applied amount rounds to 0, the terms are kept with `early_bird_discount = 0`. A later change with unchanged dates can restore the amount.
- A booking without a snapshot never gains one from a change with unchanged dates.
- When a gained or changed discount makes a kept promo fail `min_booking_value`, `promo::reevaluate` drops the promo as it does today, and the change quote shows both outcomes.

### 1.6. Recording
- The booking stores `early_bird_rule_id`, `early_bird_terms` (an immutable JSONB copy of the kind, percentage and kind fields), and `early_bird_discount` (E).
- `booking_history` rows carry the same three columns, so the audit trail shows each repricing.
- `early_bird_discount` is separate from `discount_value` everywhere. The two are never summed into one stored field.
- Request (`StayPriceSnapshot`), request quote, and change-request (`ReservationChangePricingSnapshot`) snapshots carry the same fields. Converting or approving one writes them to the booking unchanged.

### 1.7. Display
1. **Dated prices** show the discounted total with its own line, "Early-bird discount (10%) −US$900.00", translated into EN/ES/FR. This applies to the listing-page quote, checkout, the request and change pages, the guest booking detail, and the admin booking detail.
2. **Search cards with dates** show the discounted `stay_total` and a small badge, "Early bird −10%" (translated). Cards don't have room for a full breakdown.
3. **Listing page notes** list one line per offered rule, sorted by kind and then percentage descending:
   - "Book 90+ days ahead: 10% off"
   - "Book by 31 Mar: 10% off nights 20 Dec – 5 Jan"

   Dates use the guest's locale ("31 mars" in FR). The year is shown only when the date isn't in the current or next calendar year.
4. **"From US$X / night"** prices without dates don't change.
5. **Emails** show the early-bird line in the guest confirmation, host booking notification, change, and cancellation/refund emails. Host emails state it as part of what the host is paying for.
6. **Tax documents** show the early-bird line between the weekly/monthly and promo lines. The net amounts already include it.
7. **Payout ledger and CSV** add `early_bird_discount_amount`. In the ledger UI it sits next to `promo_discount_amount`. In the CSV it is **appended as the last column**, following the rule in `csv.rs:14` that keeps existing imports working.

### 1.8. Admin UI (D3)
- The rules sit in a new **"Early-bird discounts"** section on the listing's existing pricing page, `/admin/listings/{id}/pricing` (`web_ui_admin/src/pages/pricing.rs`), below the seasonal overrides. It follows that page's pattern: a container swapped by `hx-post`, with add, list and remove.
- The "Pricing & fees" fieldset of the listing edit form, which holds weekly and monthly, gets a link: "Early-bird discounts → Pricing page".
- Each row shows the kind, terms, percentage and status (Active, Paused or Expired), with Edit, Pause/Resume and Delete actions.
- Add and edit use an inline HTMX row form that posts to the rule endpoints on its own, separate from the main listing form submit.
- Validation errors render on the row (`hx-target` is the row).
- Delete asks for confirmation (DaisyUI modal).
- The listing preview (#128) shows the same guest notes as the public listing page.

### 1.9. Decisions Log
| ID | Decision |
|---|---|
| D1 | Request-to-book matches at **submission**. Acceptance converts at the snapshot price. A host custom quote drops the early bird. |
| D2 | Changes with unchanged dates **re-apply the saved terms**. Only a date change matches again from today. This applies to change requests and staff edits alike. |
| D3 | Rules are managed on the listing's existing **pricing page** (`/admin/listings/{id}/pricing`), next to seasonal overrides, through HTMX rows and their own endpoints. The edit form links to it. (Revised 2026-12-07: the first answer rested on the wrong belief that no pricing page existed.) |
| D4 | Rules can be edited and paused. Delete is a **soft delete**. Deadline rules whose deadline has passed stop showing to guests automatically. |
| D5 | Deadline share = `A × W / S`, from per-night amounts (including extra-guest fees per night). |
| D6 | Promo eligibility and amounts use the post-early-bird subtotal. |
| D7 | At most 20 live rules per listing, `lead_days ≤ 1095`, and `window_end ≥ today` on save. |
| D8 | Search cards show a badge, not a breakdown line. |
| D9 | Rule CRUD lives in `listing_api`. Pricing reads rules through `db_core`. |
| D10 | `reservation_changes.rs` and `booking_updates.rs` stop pricing by hand and call `price_before_promo` with the booking's locked rate, so every path computes the deadline share the same way. The add-on rebuild in the hold (`hold.rs::resolve_locked_booking_addons`) carries the early bird through. |
| D11 | Inside the hold transaction, after the listing lock, the offered rules are read again and `select` is run again on the nights already priced. If the applied `(rule_id, terms, amount)` differs from the priced stay, the hold returns **409 `PRICE_CHANGED`** and the guest re-quotes. Every rule write locks the listing row, so a write is ordered before or after a hold, never in between. |
| D12 | **Strict**: any date change, including a change to check-out alone, is matched again from today. The host keeps a discount only through a custom change quote. |
| D13 | **No extra percentage cap**: `0 < X < 100`, as the issue states. Fee-avoidance risk is accepted and left to admin oversight. |
| D14 | A dates-changed booking with no saved discount is matched as a new booking and may gain one. The project is pre-launch and has no production bookings, so the "existing bookings" exclusion means no backfill only. |
| D15 | `listing_early_bird_rule.listing_id` is `ON DELETE CASCADE`, as for `listing_addon` and price overrides. `booking.early_bird_rule_id` stays `RESTRICT`, and `booking.listing_id` already blocks deleting a listing that has bookings. |

### 1.10. Exclusions / Non-Goals
- Rules shared across listings or managed centrally.
- Last-minute discounts.
- Linking the early bird to non-refundable terms.
- Exceptions to stacking.
- Discounted "from" prices.
- Backfilling existing bookings with discounts. A later date change prices them under D14.
- An admin cap on the percentage beyond `< 100` (D13).
- Platform-funded early birds.
- Discounts on cleaning, add-ons or the deposit.
- Bulk rule copying between listings.
- Early-bird analytics dashboards.

---

## 2. Edge Cases & Failure States
| Case | Behaviour |
|---|---|
| Lead time with `check_in − booked_on == lead_days` | Matches (boundary inclusive). At `lead_days − 1`, it doesn't. |
| Deadline with `booked_on == book_by` | Matches. At `book_by + 1`, it doesn't, and the rule is no longer offered. |
| Night on `window_start` or `window_end` | Included. Check-out day isn't a night. |
| Stay entirely outside the window | `W = 0`, no match. |
| Quote at 23:30 Jamaica, hold at 00:10 the next day | The hold is priced on the new date (`price_stay`, then checked again under the lock). The guest's quote can differ from the hold, which is authoritative, and checkout shows the hold's total. |
| Host edits or pauses a rule between `price_stay` and the hold's lock | The check under the lock (D11) finds a different match and returns 409 `PRICE_CHANGED`. Nothing is written, and the guest re-quotes. |
| A new early bird pushes `A_e` below a promo's `min_booking_value` at hold | The hold fails with the existing typed promo refusal (`OnRefusal::Fail`). The message names the minimum, so the guest can drop the code or change the stay. |
| Resuming (`is_active=true`) an expired deadline rule | `validate_rule` runs on every PATCH and returns 400 `EARLY_BIRD_WINDOW_ENDED`. Expired and paused rules still count toward the 20-rule limit, and the admin UI shows "n/20". |
| Double-submitted create | Two rules are created. This is harmless, and the limit bounds it. No idempotency key in the MVP. |
| Booking `exchange_rate ≤ 0` (legacy or corrupt) in the change or edit paths | Refused with a typed 422 and an `error` log before pricing. The paths never fetch a rate silently. |
| Same-dates re-apply rounds to 0 | The terms are kept and the amount is 0 (§1.5). |
| Hold with add-ons and an early bird | The add-on rebuild subtracts `early_bird_discount` (D10). Tax, platform fee and total match `price_stay`. |
| Mid-stay change that moves check-out earlier | Matched again from today (D12). A lead-time rule can't match after check-in, so the shorter stay can cost more per night. The change quote shows the lost line, the host can override with a custom quote, and a test pins the result. |
| Checkout gets 409 `PRICE_CHANGED` | The page re-quotes automatically **once** and shows the new total for the guest to confirm. A second 409 shows an error and doesn't retry, so it can't loop. |
| Saved terms with amount 0 | Every surface hides the line, including the quote, booking, emails, tax document, ledger and CSV, where the value is 0. |
| Corrupt stored terms on re-apply or conversion | `EarlyBirdError::CorruptTerms`, mapped to 5xx and logged at `error` with `booking_id`. Never priced without the discount. |
| Rule edited after a request was submitted | The request snapshot is unaffected (D1). |
| Two matching rules with equal amounts | Earliest `created_at`, then the lowest `id`. |
| Custom request quote or host change quote | Early bird is 0 and the snapshot is cleared. |
| Dates changed after the deadline | Nothing matches, so the snapshot is cleared. The change quote shows the lost line. The host can keep the discount by quoting the change with a custom price. |
| Same-dates change on a booking whose rule was deleted | Saved terms are re-applied (D2). |
| Weekly/monthly at 100% (legacy row) | `A = 0`, so `E = 0`, no match. `discount_in_range` in search still guards against out-of-range values. |
| `S = 0` (deadline formula denominator) | No match. The calculator never divides by zero. |
| Amount overflow | `fits_booking_columns` includes `early_bird_discount`. Overflow returns a 400, as today. |
| 21st live rule | 422 `EARLY_BIRD_RULE_LIMIT`. The count is checked under a `FOR UPDATE` lock on the listing row, so concurrent creates can't go over the limit. |
| Rule request with a `listing_id` the caller doesn't own | 403. A `rule_id` that isn't on that listing gets 404 (no cross-listing IDOR). |
| Rule load fails during a quote, hold or search | The request fails (5xx, logged). There is never a silent "no discount" fallback. Search keeps its existing per-listing "no total" behaviour only for pricing errors, not for load errors. |

---

## 3. Technical Implementation

### 3.1. Data Model (one new migration: `sqlx migrate add early_bird_rules`)
The last migration (`20261205214250_add_user_preferred_locale.sql`) is already on `main`, so a new file is required. Its lock header uses a subset of the promo migration's lock order (`promo_codes.sql:13-16`):

```sql
SET LOCAL lock_timeout = '5s';
LOCK TABLE listing, booking, booking_history, host_payout_ledger, tax_document
    IN ACCESS EXCLUSIVE MODE;

-- `kind` is TEXT + CHECK rather than a PG enum: two values, never extended in SQL,
-- and it avoids an enum type the sqlx macros must map (deliberate deviation from promo_discount_type).
CREATE TABLE listing_early_bird_rule (
    id            UUID PRIMARY KEY DEFAULT uuidv7(),
    listing_id    UUID NOT NULL REFERENCES listing(id) ON DELETE CASCADE,   -- D15
    kind          TEXT NOT NULL CHECK (kind IN ('lead_time', 'booking_deadline')),
    percent       NUMERIC NOT NULL CHECK (percent > 0 AND percent < 100 AND scale(percent) <= 2),
    lead_days     INTEGER CHECK (lead_days BETWEEN 1 AND 1095),
    book_by       DATE,
    window_start  DATE,
    window_end    DATE,
    is_active     BOOLEAN NOT NULL DEFAULT true,
    deleted_at    TIMESTAMPTZ,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CHECK (
      (kind = 'lead_time' AND lead_days IS NOT NULL
         AND book_by IS NULL AND window_start IS NULL AND window_end IS NULL)
   OR (kind = 'booking_deadline' AND lead_days IS NULL
         AND book_by IS NOT NULL AND window_start IS NOT NULL AND window_end IS NOT NULL
         AND window_start <= window_end)
    )
);
CREATE INDEX idx_early_bird_rule_listing
    ON listing_early_bird_rule (listing_id) WHERE deleted_at IS NULL;
CREATE TRIGGER update_listing_early_bird_rule_updated_at
    BEFORE UPDATE ON listing_early_bird_rule
    FOR EACH ROW EXECUTE FUNCTION update_updated_at_column();   -- same function promo_codes.sql:51-54 uses

ALTER TABLE booking
    ADD COLUMN early_bird_rule_id  UUID REFERENCES listing_early_bird_rule(id) ON DELETE RESTRICT,
    ADD COLUMN early_bird_terms    JSONB,
    ADD COLUMN early_bird_discount NUMERIC(10,2) NOT NULL DEFAULT 0 CHECK (early_bird_discount >= 0),
    ADD CONSTRAINT booking_early_bird_consistent
        CHECK ((early_bird_terms IS NULL) = (early_bird_rule_id IS NULL)
           AND (early_bird_terms IS NOT NULL OR early_bird_discount = 0)
           AND (early_bird_terms IS NULL
                OR (early_bird_terms->>'rule_id')::uuid = early_bird_rule_id)),
    ADD CONSTRAINT booking_early_bird_within_stay
        CHECK (early_bird_discount = 0
               OR early_bird_discount <= sub_total_price - COALESCE(discount_value, 0));
        -- `= 0 OR`: legacy rows may hold discount_value > sub_total_price (unconstrained weekly/monthly %),
        -- which must not abort ADD CONSTRAINT.
CREATE INDEX idx_booking_early_bird_rule
    ON booking (early_bird_rule_id) WHERE early_bird_rule_id IS NOT NULL;

ALTER TABLE booking_history
    ADD COLUMN early_bird_rule_id  UUID,
    ADD COLUMN early_bird_terms    JSONB,
    ADD COLUMN early_bird_discount NUMERIC(10,2) NOT NULL DEFAULT 0;

ALTER TABLE host_payout_ledger
    ADD COLUMN early_bird_discount_amount NUMERIC(12,2) NOT NULL DEFAULT 0;

ALTER TABLE tax_document
    ADD COLUMN early_bird_percent  NUMERIC(5,2),
    ADD COLUMN early_bird_discount NUMERIC(12,2) NOT NULL DEFAULT 0;
```

- **Expiry job as a function.** The current `cleanup_stale_pending_holds` body (`promo_codes.sql:114-131`) is already out of date: `listing_addons.sql` added `addons_snapshot` and `addons_subtotal` to `booking_history` but never re-scheduled the job. The migration therefore:
  1. **Unguarded**: creates `expire_stale_pending_holds() RETURNS integer`. It flips expired `pending` holds and writes a complete `booking_history` row, using the same column set as `db_core::booking::history::record_booking_history`. That set includes the three early-bird columns, `addons_subtotal`, and `addons_snapshot` (a `jsonb_agg` over `booking_addon` in the `BookingAddonSnapshot` shape, ordered by `created_at, id`). Money fields (`unit_price_listing`, `unit_price_payment`, `line_subtotal`, `line_tax`) are emitted as `::text`, because Rust serializes `Decimal` as a JSON string and a JSON number would go through f64. `pricing_unit::text` gives the snake_case serde names.
  2. **Inside the existing guarded `DO $$` block**: re-schedules the job as `SELECT expire_stale_pending_holds()`.

  Test databases get the function, so it can be called directly in integration tests.
- `booking_request.price_snapshot`, `booking_request_quote.price_snapshot` and `reservation_change_request.pricing_snapshot` are JSONB. New fields are added with `#[serde(default)]`, so no DDL is needed.
- Existing rows get the defaults: no rule, discount 0. No backfill.

### 3.2. Domain (`common`)
**New `common/src/early_bird.rs`** (pure, no I/O, no clock):
```rust
/// What a rule offers.
pub enum EarlyBirdKind {
    LeadTime { lead_days: i32 },
    BookingDeadline { book_by: NaiveDate, window_start: NaiveDate, window_end: NaiveDate },
}
/// A rule as matched (from `listing_early_bird_rule`).
pub struct EarlyBirdRule { pub id: Uuid, pub kind: EarlyBirdKind, pub percent: Decimal, pub created_at: DateTime<Utc> }
/// Immutable copy saved on bookings and snapshots (serde, `#[serde(tag = "kind")]`).
pub struct EarlyBirdTerms { pub rule_id: Uuid, pub kind: EarlyBirdKind, pub percent: Decimal }
/// The chosen rule and its amount.
pub struct AppliedEarlyBird { pub terms: EarlyBirdTerms, pub amount: Decimal }
/// The stay as the early-bird step sees it (amounts after conversion).
pub struct EarlyBirdStay<'a> { pub check_in: NaiveDate, pub nights: &'a [(NaiveDate, Decimal)], pub sub_total: Decimal, pub after_length_discount: Decimal }

pub fn validate_rule(input: &EarlyBirdRuleInput, today: NaiveDate) -> Result<(), EarlyBirdRuleError>;
pub fn is_offered(rule: &EarlyBirdRule, today: NaiveDate) -> bool;           // active/deleted filtered in SQL
pub fn select(rules: &[EarlyBirdRule], stay: &EarlyBirdStay, booked_on: NaiveDate) -> Option<AppliedEarlyBird>;
pub fn reapply(terms: &EarlyBirdTerms, stay: &EarlyBirdStay) -> Option<AppliedEarlyBird>; // D2, no booked_on
pub fn amount(kind: &EarlyBirdKind, percent: Decimal, stay: &EarlyBirdStay) -> Decimal;
```
- `EarlyBirdRuleError` (`thiserror`) has `InvalidPercent`, `InvalidLeadDays`, `InvalidWindow`, `WindowEnded` and `TooManyDecimals`, each with a `code()` for the JSON error payload (`EARLY_BIRD_INVALID_PERCENT`, …).
- `select` uses iterator combinators (`filter_map` → `max_by` with an explicit `(amount, Reverse(created_at), Reverse(id))` key). No `unwrap`.
- `amount` is the **only** place the formula exists. It is evaluated as `(A × W × p) / (S × 100)` (lead time: `(A × p) / 100`), with exactly one `round_dp(2)`, and it returns `0` when `S ≤ 0` or `A ≤ 0`. The result is clamped to `0 ≤ E ≤ A`.
- `reapply` treats stored JSON as untrusted. It re-checks `0 < percent < 100` and the window ordering, and returns `Result<Option<AppliedEarlyBird>, EarlyBirdError>`. Bad terms are `EarlyBirdError::CorruptTerms`, which maps to a 5xx and is logged at `error` with `booking_id`. It never silently falls back to no discount (the error-handling standard).

**`common/src/pricing.rs`**:
- Add the `EarlyBirdApplied` marker. Chain: `BaseRate --apply_discounts--> Discounted --apply_early_bird--> EarlyBirdApplied --apply_promo--> PromoApplied --> Taxed`.
- `Discounted` keeps only `apply_early_bird(self, Option<AppliedEarlyBird>) -> BookingCalculator<EarlyBirdApplied>`. It sets `early_bird: Option<EarlyBirdTerms>` and `early_bird_discount` and subtracts from `discounted_subtotal`.
- `with_fees`, `with_addons`, `with_custom_stay_price` and `apply_promo` move to `impl BookingCalculator<EarlyBirdApplied>`. `with_custom_stay_price` also clears `early_bird` and `early_bird_discount`. The compiler then rejects any path that skips the step.
- New fields: `early_bird_discount: Decimal`, `early_bird: Option<EarlyBirdTerms>`. Update the `discounted_subtotal` doc to "after every discount, including early bird and promo".
- `fits_booking_columns` includes `early_bird_discount`.
- `StayPricingInput` gains `early_bird: EarlyBirdInput<'a>`, which is one of `None`, `Match { rules: &'a [EarlyBirdRule], booked_on: NaiveDate }` or `Reapply(&'a EarlyBirdTerms)`.
  - `price_before_promo` builds `nights` from `DynamicPricingQuote::nightly_breakdown` plus the per-night extra-guest fee, runs `select` or `reapply`, and returns `BookingCalculator<EarlyBirdApplied>`.
  - The function keeps its name: it is still everything before the promo.
- `ARCHITECTURE.md` §4.2 step 2 is updated with the new order.
- Invariant: every consumer that rebuilds amounts from a priced snapshot reads `discounted_subtotal` (post-early-bird, post-promo) or subtracts `early_bird_discount` explicitly. This covers `booking_request/request.rs:133` and `reservation_change.rs:1398`, which already read `snapshot.discounted_subtotal`. Test it.

**`db_core::models::Booking`** (it holds money logic shared by about 74 call sites):
- `accommodation_net()` becomes `sub_total_price − discount_value − early_bird_discount − promo_stay_discount`. This one change fixes host gross (`booking/update.rs:374,407`), refund retention (`update.rs:447`), tax documents and refund receipts (`tax_document.rs:416,610,858`, `documents.rs:78`), notifications (`notifications.rs:284,302`), and the previous-payout fallback (`reservation_changes.rs:313`).
- `Booking`, `NewBooking` and `BookingHistory` gain `early_bird_rule_id`, `early_bird_terms` and `early_bird_discount` (history: `Decimal`, not `Option`).

**Snapshots and DTOs**:
- Add `early_bird_discount: Decimal` and `early_bird: Option<EarlyBirdTerms>` (both `#[serde(default)]`) to:
  - `StayPriceSnapshot` (and `from_calculator`)
  - `ReservationChangePricingSnapshot`
  - `StayQuoteResponse`, with `early_bird: Option<StayQuoteEarlyBird { percent, amount }>`
  - `StayTotal`, with `early_bird_percent: Option<Decimal>` for the card badge
  - the booking response DTOs in `common/src/models.rs`
- `ReservationChangeQuoteResponse` adds `previous_early_bird_discount` and `proposed_early_bird_discount`.
- `payout.rs` (`PayoutLedgerEntry`, the payout calculation inputs), `csv.rs` (a numeric column appended last), `tax_document.rs` and `email.rs` (`early_bird_percent`, `early_bird_discount: Option<Decimal>` on the guest and host payloads) each gain the line.
- A public listing DTO `EarlyBirdOffer { kind, percent, lead_days?, book_by?, window_start?, window_end? }` (no IDs, no timestamps) is added to the listing detail response.

### 3.3. Database Layer (`db_core`)
- **New `db_core/src/early_bird.rs`**:
  - `list_for_listing(pool, listing_id, include_inactive)`
  - `offered_for_listing(executor, listing_id, today)`
  - `offered_for_listings(pool, &[Uuid], today)`: one query with `listing_id = ANY($1)`, returning `HashMap<Uuid, Vec<EarlyBirdRule>>`
  - `create`, `update`, `set_active` and `soft_delete` each run in a transaction that first locks the listing with `SELECT … FROM listing WHERE id = $1 AND deleted_at IS NULL FOR UPDATE` (404 if absent). This orders every rule write against holds, which take the same lock first (D11). It also repeats the deleted-listing check under the lock. `create` then counts live rules and inserts.
  - Every write is scoped by `WHERE id = $1 AND listing_id = $2 AND deleted_at IS NULL`.
- The offered filter in SQL is `is_active AND deleted_at IS NULL AND (kind = 'lead_time' OR (book_by >= $today AND window_end >= $today))`. `$today` is always bound from the Jamaica date, never `CURRENT_DATE` (the server's date in UTC). A unit test checks the SQL filter and `common::early_bird::is_offered` agree at the date boundaries.
- **Hold** (`booking/hold.rs`). The full lock order today is listing → request (`hold.rs:224`) → currency → guest pending bookings → promo code.
  - `NewBooking` carries the `early_bird` terms and amount from `price_stay`, plus `booked_on` and the `EarlyBirdStay` inputs: `nights: Vec<(NaiveDate, Decimal)>`, `sub_total` and `after_length_discount`. The check under the lock re-runs `select` on exactly what was priced, with no second pricing pass.
  - After the listing lock, `offered_for_listing(&mut *tx, listing_id, booked_on)` is read and `select` runs again on the stay's nights. If the `(rule_id, terms, amount)` differs from `NewBooking`, the hold returns `DbError::PriceChanged` (409 `PRICE_CHANGED`) and writes nothing (D11).
  - Request conversion (`convert_offer_to_hold`) skips this check, because it honours the snapshot (D1). The snapshot's terms still go through the same terms validation as `reapply` (`0 < p < 100`, window order, `0 ≤ E ≤ A`) before they are written, and bad terms are a typed error.
  - `resolve_locked_booking_addons` (`hold.rs:86-98`) subtracts `early_bird_discount` when it rebuilds `accommodation_net`. It still prices through the type-state chain, with `apply_early_bird(None)` because the amount is already netted. Its field-by-field `NewBooking` rebuild (`hold.rs:105-135`) copies the three early-bird fields.
  - The three columns are written in every `RETURNING` list (hold.rs ×4, update.rs, reservation_change.rs ×3, request.rs, ledger.rs, queries.rs). The compiler catches any that are missed.
- **Update, change and history**: `booking/update.rs`, `reservation_change.rs` and `booking/history.rs` write the three columns. The `booking/queries.rs` selects return them. A staff edit with unchanged dates re-reads `early_bird_terms` under the booking lock (`update.rs:84`). Every repricing writes the three early-bird columns **outright**: never `COALESCE($n, column)` as `update.rs:259-260` does for other amounts. NULL/0 is written when nothing matches, so stale terms can never sit next to a new subtotal.
- **Request conversion** (`booking_request/convert.rs`): copies the snapshot's early-bird fields to the hold, with no new matching (D1).
- **Payout ledger** (`payout_ledger.rs`): writes `early_bird_discount_amount`, converted to the host currency at the confirmation rate.
  - It is written on revisions (`payout_ledger.rs:91-96`; `reprice_pending_payout` at `update.rs:404-411` gains the early-bird argument).
  - It is zeroed by `reopen_payout_as_retained` (`payout_ledger.rs:140`), in the same way as `promo_discount_amount`.
- **Tax documents** (`tax_document.rs`): copy the percentage and amount when the document is issued.
- All three sqlx offline caches are regenerated: root `.sqlx/`, `db_core/.sqlx/` and `app_api/listing_api/.sqlx/`. Test-only setup SQL uses runtime `sqlx::query`, never the `query!` macros, so `SQLX_OFFLINE` builds stay green.

### 3.4. APIs
**`listing_api`** (new `early_bird.rs`, registered under `/api/v1/listings`):

| Method | Path | Auth | Success | Errors |
|---|---|---|---|---|
| GET | `/{id}/early-bird-rules` | owner or admin | 200 `[EarlyBirdRuleDto]` (all live rules, with status) | 403, 404 |
| POST | `/{id}/early-bird-rules` | owner or admin | 201 `EarlyBirdRuleDto` | 400 typed codes, 403, 404, 422 `EARLY_BIRD_RULE_LIMIT` |
| PATCH | `/{id}/early-bird-rules/{rule_id}` | owner or admin | 200 | 400, 403, 404 |
| DELETE | `/{id}/early-bird-rules/{rule_id}` | owner or admin | 204 (soft delete) | 403, 404 |

- PATCH accepts the terms and/or `is_active`. Changing `kind` isn't allowed (400 `EARLY_BIRD_KIND_IMMUTABLE`); delete the rule and create a new one instead. `validate_rule` runs on every PATCH, including a resume.
- Authorization uses `authz::require_listing_manager` (`api_core/src/authz.rs:53-79`), which checks the live `listing.user_id`, so an ownership transfer takes effect immediately.
- **Error payloads**:
  - Validation and limit errors use `{ "code", "message" }`, through a new `ApiError::EarlyBird(EarlyBirdRuleError)` variant mapped in `api_core/src/error.rs`. The codes are `EARLY_BIRD_INVALID_PERCENT`, `EARLY_BIRD_INVALID_LEAD_DAYS`, `EARLY_BIRD_INVALID_WINDOW`, `EARLY_BIRD_WINDOW_ENDED`, `EARLY_BIRD_TOO_MANY_DECIMALS`, `EARLY_BIRD_KIND_IMMUTABLE` and `EARLY_BIRD_RULE_LIMIT`.
  - 403 keeps the existing `ApiError::Forbidden` shape (`{ "error" }`, `error.rs:237`). Changing the shared 403 payload is out of scope.
  - 4xx responses log at `warn` with `listing_id`, `rule_id` and `user_id`, and 5xx responses at `error`.
- The public listing detail gets `early_bird_offers: Vec<EarlyBirdOffer>` (offered rules only).
- **Search** (`apis.rs`): `search_stay_totals` loads `offered_for_listings` once per page, **concurrently** with the batched override load (`tokio::try_join!`). A failed rule load fails the page, the same as a failed override load. It moves the rules into each `StayToPrice` and prices on the existing blocking thread with `booked_on = listing_today(now)`. `StayTotal.early_bird_percent` carries the badge.

**`booking_api`**:
- `stay_pricing::price_stay`:
  - `StayRequest` gains `early_bird: EarlyBirdRequest`, which is one of `Match`, `Reapply(terms)` or `None`.
  - For `Match`, the rules are loaded with `offered_for_listing(pool, listing_id, request.today)` and `booked_on = request.today`.
  - `PricedStay` exposes the applied terms.
  - `quote_response` adds the early-bird line.
  - Promo resolution is passed the post-early-bird subtotal (D6).
- `price_stay` takes `today` from its caller, as it already does through `StayRequest.today`. The handlers call `stay_today()`, and tests pass fixed dates.
- **Hold** (`bookings.rs`): `price_stay` matches against the pool. The hold transaction then re-checks the match under the listing lock (§3.3, D11) and maps `DbError::PriceChanged` to 409 `{ "code": "PRICE_CHANGED" }`. The guest checkout page handles 409 by re-quoting and showing the new total.
- **Requests** (`booking_requests.rs`): submission uses `Match`. `price_quote` (custom price) uses `None`.
- **Enquiries** (`enquiries.rs:63-77`): the host's earnings estimate uses `Match` at today, so it doesn't overstate what the host will receive.
- **Changes** (`reservation_changes.rs`) and **staff edits** (`booking_updates.rs`):
  - Both move onto `price_before_promo` with `rate = booking.exchange_rate` (D10). The hand-built `BookingCalculator::with_subtotal` chains and their `scale_by_rate` / `in_payment_currency` duplicates are removed.
  - **Rounding parity**: `price_before_promo` always rounds the converted nightly rate (`pricing.rs:550`), while the old helpers skip rounding at rate 1. Listing rates are stored as `NUMERIC(…,2)`, so the results are the same. The characterization tests below prove it before the switch.
  - Before pricing, `booking.exchange_rate ≤ 0` is refused with a typed 422 and an `error` log, never a silent rate fetch.
  - Dates changed → `Match` at `today_jm`. Dates unchanged → `Reapply(booking.early_bird_terms)`, or `None` when the booking has none.
  - The change pricing snapshot stores the result. Approval applies the snapshot as it does today.
- **Ledger, documents, notifications and the display-currency conversion** in `apis/mod.rs` carry the new fields, converting `early_bird_discount` the same way as `discount_value`.
- `openapi.yaml` and `openapi-prod.yaml` are updated for the new routes and fields.

### 3.5. Clients & Frontend
- **`common/src/app_client` and `web_client`**: methods for list, create, update and delete rules, and the new response fields.
- **`web_ui_common`**:
  - `price_breakdown.rs`: an "Early-bird discount (p%)" row after the weekly/monthly row and before the promo row, shown only when the amount is greater than 0.
  - `tax_document_view.rs`: the same row.
  - `money_parity.rs` and `domain_parity.rs`: extended.
- **`web_ui_guest`**:
  - The listing page renders the notes (§1.7.3) from `early_bird_offers`, with locale date formatting.
  - The quote, checkout, request, booking-change, bookings and documents pages show the line.
  - Search cards show the badge.
  - New keys go in the `l10n/{en,es,fr}` `.ftl` files: `early-bird-line`, `early-bird-badge`, `early-bird-note-lead`, `early-bird-note-deadline`.
  - `topcoat l10n check` and `l10n_tests` must pass.
- **`web_ui_admin`**:
  - A new module, `web_ui_admin/src/pages/early_bird.rs`, renders the section on the pricing page (D3), swapping `#early-bird-rules-container`. It uses `managed_listing` + `host_or_admin`, as `pages/pricing.rs` does.
    - **GET**, read-only fragments: `/admin/listings/{id}/pricing/early-bird` (table), `…/early-bird/{rule_id}/edit` (row form).
    - **POST only**, for every change: `…/early-bird/add`, `…/early-bird/{rule_id}/update`, `…/early-bird/{rule_id}/toggle`, `…/early-bird/{rule_id}/remove`.
    - Legacy `/listings/{id}/pricing/...` aliases (`aliases.rs`) aren't added. The project is pre-launch, so there's no URL compatibility to keep.
    - No change is ever made over GET.
  - Cross-site request protection comes from Topcoat's origin policy (`web_ui_common/src/security_headers.rs:64`), which blocks cross-origin state-changing methods. The admin forms have no CSRF tokens, and none are added.
  - The table shows the live rule count as "n/20".
  - Note text is built only from typed values (integer, `Decimal`, `NaiveDate`). Fluent arguments are rendered through `view!` escaping, never as raw HTML.
  - The admin booking detail and ledger views (and CSV download) show the line or column.
  - The listing preview shows the guest notes.

### 3.6. Background Workers
- `email_worker`: the guest confirmation, host notification, change and cancellation templates render the early-bird line from the new payload fields, localized through the guest's `preferred_locale` (#108). `email_worker/src/tests.rs` covers it.
- No new Pub/Sub topics or cron jobs. The expiry job now calls `expire_stale_pending_holds()` (§3.1).
- Payloads already queued in `email_outbox` without the new fields still render, because the fields are `#[serde(default)]`.

---

## 4. Performance Considerations
- **Matching**: `select` builds a prefix sum over the nights once, so each deadline rule is an O(log N) window lookup. The cost is O(N + R log N) per stay (R ≤ 20 rules, N = nights). Search runs on the existing `spawn_blocking` thread, so the cost is O(listings × R × N) per page, the same order as override pricing today.
- **Queries**:
  - One extra batched query per search page (`ANY($1)`), served by the partial index on `listing_id`.
  - One indexed query per quote. A hold makes two: one in `price_stay`, and the check under the lock.
  - No N+1 queries.
  - Rule CRUD adds one row lock on `listing`.
- **Memory**: at most 20 small structs per listing, which is negligible against the 256 MB budget. No new dependencies, so no effect on cold start (<300 ms p50).
- **Caching**: search and quote responses aren't cached server-side (confirm during build, §8). Lead-time results change daily, so no cache may span Jamaica midnight.

## 5. Security Mitigations
- **IDOR**: every rule route checks `listing.user_id = caller OR is_admin`, and every rule query also filters by `listing_id`. A rule ID from another listing returns 404. A non-owner gets 403 on the listing itself, which only reveals that a public listing ID exists.
- **Trust boundary**:
  - Percent, days and dates are validated server-side in `common::early_bird::validate_rule`, with DB `CHECK` constraints as defence in depth.
  - Clients never send a discount amount. Amounts are always recalculated on the server.
  - The checkout hold never trusts the quote's figures.
- **SQL**: only `sqlx::query!` and `query_as!`, with no string building. The `ANY($1)` arrays are bound parameters.
- **Information exposure**: guests get `EarlyBirdOffer` only, without IDs, paused or deleted rules, or timestamps.
- **Cross-site requests and sessions**: the admin HTMX routes reuse the session guards and `load_managed`. Every change is POST-only, behind Topcoat's origin policy (§3.5). There are no CSRF tokens, matching every other admin form.
- **`booked_on`** always comes from the server clock (§1.3). No request field can set or influence it.
- **Hold integrity**: a rule change racing a checkout can't grant a discount the rules no longer offer (D11, 409).
- **Stored terms**: re-applied terms are re-validated, and the database enforces `early_bird_discount ≤ sub_total − discount_value` and `terms.rule_id = early_bird_rule_id`.
- **Fee avoidance** (accepted risk, D13): a host can set up to 99.99%, which reduces the platform fee. Admin oversight is the control. Rule writes log `listing_id`, `rule_id`, `user_id` and the percentage at `info`.
- **CSV injection**: the new column is numeric and appended last.
- **Tax integrity**: GCT is calculated on the post-discount base, and the tax document shows each discount, so `net + tax` reconciles with the receipt.
- **Rate abuse**: rule writes need a staff session. Public quote rate limits are unchanged (#110 is still open).

---

## 6. Test Plan

### Unit Tests (`cargo test -p common`)
- `early_bird::validate_rule`:
  - percent bounds: 0, 0.01, 99.99, 100 and 3 decimal places
  - `lead_days` of 0, 1, 1095 and 1096
  - `window_start > window_end`
  - `window_end < today`
- `select`, lead time: boundary at exactly N days ahead (applies) and N−1 (doesn't); check-in on `booked_on`.
- `select`, deadline: `booked_on` equal to `book_by` and to `book_by + 1`; stays fully inside, partly inside (window start, window end, both), and fully outside the window.
- `amount`, deadline share:
  - flat rates
  - seasonal override inside the window and outside it
  - extra guests
  - weekly and monthly present
- `select` tie-breaks: highest amount wins; equal amounts → earliest `created_at`; equal `created_at` → lowest `id`; zero amounts are skipped.
- `reapply`: lead-time terms apply regardless of date; deadline terms recalculate `W` over the same nights.
- Calculator: stacking order with weekly/monthly + early bird + promo (`stay` and `stay_and_cleaning`); promo `min_booking_value` measured on the post-early-bird amount; `with_custom_stay_price` clears the early bird; `fits_booking_columns` with a large early-bird amount; one rounding per step.
- **Golden schema**: `stay_pricing_golden.json` cases gain optional `early_bird_rules[]` and a fixed `booked_on`. Seeding through runtime SQL deliberately bypasses `validate_rule` (`window_end ≥ today` isn't a database constraint), so historic dates are fine. Don't route golden seeding through the API. Its three consumers are `pricing.rs:1476`, `listing_api/src/stay_total_tests.rs:118` and `booking_api/.../stay_pricing_pin_tests.rs`.
  - The unit consumer passes `booked_on` straight in.
  - The integration consumers seed the rules with runtime `sqlx::query` and pass `today = booked_on` through the injectable date (§1.3).
  - Cases without rules must give `early_bird_discount = 0` in all three consumers.
  - The worked example in §1.4 is added. The existing golden cases are unchanged (`custom_quote_golden.json` too).
- `jamaica_today` / `listing_today` roll over at exactly 05:00 UTC, and the two agree.
- AC3 is enforced by a `compile_fail` doctest: calling `apply_promo` on `BookingCalculator<Discounted>` must not compile.
- `amount`: a seeded deterministic loop (`common` has no `proptest` or `quickcheck` dev-dependency, and none is added) over random rates, percentages and windows checks `0 ≤ E ≤ A`, and that the sum of the lines equals the total after `finalize`.
- `reapply` with corrupt terms (`percent` 0 or 150, window reversed) returns `None` without panicking.
- Serde: old `StayPriceSnapshot`, `ReservationChangePricingSnapshot` and email payload JSON without the new fields still deserializes.
- `payout` and `csv`: the CSV column is last and the header order is pinned. `tax_document`: net + tax = total with E > 0.
- **`web_ui_common` parity** (`money_parity.rs`, `domain_parity.rs`): the early-bird row sits between the weekly/monthly and promo rows, is hidden when 0, and shows the same figures in EN/ES/FR.
- **`web_ui_guest` notes** (unit tests, today injected): sort order; the year appears only outside the current and next year; FR "31 mars", ES "31 mar"; the badge appears only on dated cards.
- **`web_ui_admin` rows**: the table, new and edit fragments render; a validation error renders on its row; the "n/20" counter; a GET to any change path returns 405 or 404.
- **`email_worker`** (`src/tests.rs`, next to the promo cases at `:254`, `:285` and `:300`): guest, host, change and cancellation emails show the line; nothing is shown when the amount is 0; old queued payloads still render.
- `EarlyBirdOffer` serialization: no IDs, no timestamps, offered rules only.

### Integration Tests (`cargo test -p db_core -p booking_api -p listing_api`)
Each DB test gets its own database through `sqlx_db_tester::TestPg`, and every date is fixed through the injectable `today`/`booked_on`.

**P0, step 0 — characterization, its own commit before D10.** Pin the current `booking_updates.rs` repricing (dates changed, guest count changed, promo kept and dropped, weekly/monthly stops applying) and the current change-quote figures. These tests must pass unchanged after the switch to `price_before_promo`.

- **CRUD auth**:
  - The owner host can create, edit, pause and delete.
  - Another host gets 403.
  - An admin can manage any listing.
  - A guest gets 403.
  - A `rule_id` from another listing gets 404.
  - The 21st rule gets 422.
  - Concurrent creates at 19 rules end with exactly 20 (`join_all`, the pattern in `reservation_change_addon_tests.rs`).
- **P0 invalid input over HTTP**:
  - each `EARLY_BIRD_*` code returns 400 with a `{code,message}` body
  - `window_end < today` on edit, and resuming an expired rule, return `EARLY_BIRD_WINDOW_ENDED`
  - PATCH changing `kind` returns `EARLY_BIRD_KIND_IMMUTABLE`
  - PATCH or DELETE on a soft-deleted rule returns 404
  - the 4xx `warn` log carries `listing_id`, `rule_id` and `user_id` (`capture_logs`, `promo_hold_tests.rs:339`)
- **P1 errors**:
  - a rule-load failure during a quote, a hold or a search returns 5xx with an `error` log and never falls back to "no discount" (lazy pool on `127.0.0.1:1`, the template at `stay_total_tests.rs:306`)
  - an amount overflow (`fits_booking_columns`, including E) returns 400 over HTTP
  - a change or edit on a booking with `exchange_rate ≤ 0` returns 422
- **Database constraints**: the kind/field consistency CHECK, `booking_early_bird_consistent` (including the `rule_id` match), `booking_early_bird_within_stay`, `scale(percent) ≤ 2`, CASCADE when a listing whose rules no booking references is hard-deleted, and the expected `RESTRICT` failure when a booking references one of its rules (`booking.listing_id` blocks that delete first anyway).
- **Visibility**: paused, deleted and expired-deadline rules are excluded from `offered_*` and from `early_bird_offers`. The SQL filter agrees with `is_offered` at `book_by = today`, `today − 1`, `window_end = today` and `today − 1`.
- **Hold snapshot**: the booking stores the rule ID, terms and amount. A later edit or delete of the rule doesn't change the booking. The history row has the columns.
- **Hold check (D11)**, at `db_core` level, because HTTP has no hook between the steps: build `NewBooking` from `price_stay`, change the rule with raw SQL, then call the hold insert. A rule paused, edited, or newly created with a higher amount between `price_stay` and the lock returns 409 `PRICE_CHANGED`, and no booking row is written. With no change, the hold succeeds.
- **Hold with add-ons**: with an early bird, the tax, platform fee and total equal `price_stay`'s figures, and `accommodation_net()` subtracts E.
- **Expiry function**: `SELECT expire_stale_pending_holds()` on an expired hold with add-ons and an early bird writes a history row equal (on shared columns) to what `record_booking_history` writes, with `addons_snapshot` compared byte for byte. This replaces the promo test, which parses only the old cron body (`promo_tests.rs:12,37`).
- **Parity (AC6, one named test, `early_bird_parity_across_paths`)**: on a fixed `booked_on`, the public quote, the signed-in quote, the hold, the search `stay_total` and the stored booking agree on E and the total.
- **Request-to-book**: the request snapshot is matched at submission. The rule is deleted, then the host accepts: the hold has the snapshot's discount (`convert_tests.rs` checks the copied fields). A host custom quote gives no early bird. The enquiry host estimate includes E.
- **Date change** (all on fixed dates):
  - A change quoted after the deadline loses the discount, and the response shows both lines.
  - A change to check-out alone, closer to arrival, re-matches (D12).
  - A booking with no saved discount gains one on a date change (D14).
  - A newly gained E that breaks a promo's minimum drops the promo.
  - A host-quoted custom change price keeps the agreed total.
  - Approval applies the stored change snapshot even if the rules changed in between.
- **Same-dates change**: a guest-count change re-applies the saved terms even when the rule is deleted. A booking with no saved discount stays without one. A re-apply that rounds to 0 keeps the terms with an amount of 0.
- **Staff edit** (`booking_updates.rs`): dates changed → matched again; dates unchanged → terms re-applied from the locked row.
- **Payout, refund and tax**, all with E > 0:
  - the ledger `early_bird_discount_amount` is in the host currency and updated on revision
  - `reopen_payout_as_retained` zeroes it
  - the gross is reduced
  - full and partial refunds, and the host's retained share, use the post-E net
  - the tax document and refund receipt reconcile (net + tax = total)
- **Display currency**: the conversion in `apis/mod.rs` converts `early_bird_discount`.
- **Search query count**: the `stay_total_tests.rs:353` count test is extended so that rules add exactly one query per page.
- **D10 regression**: the step-0 characterization tests and the existing `reservation_change*`, `stay_override*` and `rate_tests` suites pass unchanged.

### E2E Tests (Playwright)
They run with `--project=guest-portal-chromium` and `--project=admin-portal-chromium`, because Firefox can't launch locally. Rules are seeded through a new `seedEarlyBirdRule(listingId, {...})` helper in `playwright/e2e/fixtures/`, which calls the admin API with dates computed relative to today. No date is hard-coded.
- **Admin**: add a lead-time rule and a deadline rule inline; see a validation error on the row; pause and resume; delete with confirmation.
- **Guest**:
  - The listing page shows the notes in EN and FR.
  - A dated quote shows the "Early-bird discount" line.
  - Checkout total matches the quote.
  - Checkout handles a 409 `PRICE_CHANGED` by re-quoting and showing the new total.
  - The search card badge appears for dated search only.
  - Undated "from" prices don't change.

### Gates
These follow `.agents/skills/sanity-check-workflow/SKILL.md`. The `.agents/workflows/*.md.bak` copy is stale and isn't used.
- `cargo fmt --check`
- `SQLX_OFFLINE=true cargo check --workspace --all-features --tests`
- `SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D warnings -D missing_docs`
- `cargo sqlx prepare --workspace --check -- --all-targets` (root `.sqlx`), plus `(cd db_core && cargo sqlx prepare --check -- --all-targets)` and `(cd app_api/listing_api && cargo sqlx prepare --check -- --all-targets)` for the two crate-local caches
- the backend and web UI test commands from CONSTRAINTS.md
- `topcoat l10n check` (guest and admin) and `cargo test -p web_ui_guest l10n_tests`
- the float, panic and `env::var` `rg` checks
- `cargo audit`
- Playwright on the chromium projects

---

## 7. Acceptance Criteria
- [ ] 1. A new migration adds `listing_early_bird_rule` (CASCADE on listing), the booking, history, ledger and tax-document columns, and `expire_stale_pending_holds()` with the job re-scheduled to call it. No existing migration is edited.
- [ ] 2. `common::early_bird` implements validation, matching, amounts, selection and re-application as pure functions, with every unit test in §6 passing.
- [ ] 3. `BookingCalculator` has the `EarlyBirdApplied` state. No path reaches `apply_promo` without going through `apply_early_bird`, and a custom price clears the early bird.
- [ ] 4. The worked example in §1.4 is a golden case, and every existing golden case is unchanged.
- [ ] 5. Owners and admins can list, create, edit, pause and soft-delete rules. Others get 403, a mismatched rule gets 404, and the 21st rule gets 422.
- [ ] 6. Search with dates, listing quotes, checkout holds and stored bookings show the same early-bird amount for the same stay and day.
- [ ] 7. Request-to-book matches at submission and converts at the snapshot price (D1).
- [ ] 8. Date changes are matched again on the day of the change. Same-dates changes re-apply the saved terms (D2). Both reprice paths use `price_before_promo` (D10).
- [ ] 9. The booking stores the rule ID, terms and amount. Rule edits and deletes never change existing bookings.
- [ ] 10. The early-bird line is separate from `discount_value` in quotes, bookings, emails (guest and host), tax documents, the ledger UI and the payout CSV.
- [ ] 11. The listing page shows translated notes for offered rules, and search cards with dates show the badge. Undated "from" prices don't change.
- [ ] 12. The listing pricing page (`/admin/listings/{id}/pricing`) manages rules through HTMX, and the edit form links to it (D3).
- [ ] 13. `ARCHITECTURE.md` §4.2 and the OpenAPI files are updated, and `.sqlx/` is regenerated.
- [ ] 14. Every CONSTRAINTS.md gate passes: no floats, no `unwrap`/`expect`, docs on every public item, l10n keys in EN/ES/FR.
- [ ] 15. `Booking::accommodation_net()` and the hold's add-on rebuild subtract the early bird. Refunds, retained payouts and tax documents reconcile with E > 0.
- [ ] 16. A rule change racing a hold returns 409 `PRICE_CHANGED` (D11). Rule writes lock the listing row.
- [ ] 17. Admin rule changes are POST-only under `/admin/listings/{id}/pricing/early-bird/…`.
- [ ] 18. `today`/`booked_on` can be injected into every pricing path, and the golden cases are independent of the date.

---

## 8. Open Items (non-blocking)
- [ ] Confirm during build that no proxy or CDN caches `/api/v1/listings` dated searches or quotes across days.
- [ ] Copy review: the exact EN wording of the notes and badge, and the ES/FR translations before merge.
- [ ] CONSTRAINTS.md **EX-001** (`listing_api/src/handlers/search.rs`, `too_many_arguments`) expired on 2026-11-30, and the file it names no longer exists (search is in `listing_api/src/apis.rs`). The owner should remove the stale row before T10. The contract isn't relaxed to make room for it.
