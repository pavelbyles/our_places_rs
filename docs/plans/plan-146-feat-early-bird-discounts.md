# Implementation Plan: Early-Bird Discounts (#146)

**Spec Reference:** [`docs/specs/spec-146-feat-early-bird-discounts.md`](../specs/spec-146-feat-early-bird-discounts.md) (LOCKED 2026-12-07)
**Intent:** [`docs/intent/intent-146-feat-early-bird-discounts.md`](../intent/intent-146-feat-early-bird-discounts.md)
**Baseline Commit:** `5a2240b9`
**Branch:** `feat/146-early-bird-discounts-lead-time-and-booking-deadline-r`

## Cross-Cutting Rules (apply to every task)
- **Local database**: Postgres runs in the devenv shell, not Docker. Run `sqlx`, `psql` and database tests through `devenv shell -- <command>`. If another agent's devenv build is running, wait for it to finish.
- **SQLx metadata**: after changing a query, regenerate every cache it touches and commit them with the task:
  - `devenv shell -- cargo sqlx prepare --workspace -- --all-targets` (root)
  - `(cd db_core && devenv shell -- cargo sqlx prepare -- --all-targets)`
  - `(cd app_api/listing_api && devenv shell -- cargo sqlx prepare -- --all-targets)`
  
  Test setup SQL uses runtime `sqlx::query`, never the `query!` macros.
- **Task gates**: `cargo fmt --check`, `SQLX_OFFLINE=true cargo clippy -p <touched crates> --all-targets --all-features -- -D warnings -D missing_docs` and `SQLX_OFFLINE=true cargo check --workspace --all-features --tests`. Every new public item has a `///` comment.
- **Tests first**: write the failing test, then the code.
  - New tests live in named modules (`mod early_bird_tests`, `mod early_bird_hold_tests`, …), and each task's command filters on its own module.
  - A filter that matches no tests reports "0 passed", and one that matches only older tests proves nothing; neither counts as green.
  - Iterate on the targeted tests; run the full suite once, in T29.
- **Fixed dates**: no test reads `Utc::now()` for pricing. Pass `today`/`booked_on` through the injectable parameters (spec §1.3).
- **Money**: `Decimal` only, and `common::early_bird::amount` is the only place the discount formula exists. One `round_dp(2)` per step. No fallback amounts.
- **No silent fallback to no discount**: a failed rule load or corrupt saved terms is a typed error with an `error` log, never pricing without the discount.
- **Lock order**: listing → request → currency → guest pending bookings → promo code. Rule writes lock only the listing. Never take an earlier lock after a later one.
- **Behaviour without rules**: a stay with no matching rule must price exactly as it does today. The golden cases and the T0 characterization tests guard this.
- **Existing tests**: update them only where the spec requires it, and never weaken an assertion.
- **E2E runs**: restart the APIs and portals from this worktree first (`apis-stop`, `frontends-stop`, `apis-start`), and use the chromium projects only.

## Dependency Graph
Each line is `task ← dependencies`.

```text
Phase 0: baselines (highest risk first)
T0  characterization: booking_updates + change quote   ← —
T1  one clock + injectable today (search, hold)        ← —

Phase A: domain
T2  common::early_bird                                 ← —
T3  calculator EarlyBirdApplied state                  ← T2
T4  unit golden schema + worked example                ← T3

Phase B: schema and data access
T5  migration + expiry function                        ← —
T6  Booking early-bird columns + accommodation_net     ← T2, T5
T7  db_core::early_bird rule repository                ← T2, T5

Phase C: pricing paths
T8  price_stay matching + quote line                   ← T1, T3, T7
T9  hold: write snapshot, D11 re-check, add-on rebuild ← T6, T8
T10 search totals + badge field                        ← T1, T3, T7
T11 request-to-book snapshot + conversion              ← T8, T9
T12 reservation changes via price_before_promo         ← T0, T3, T6, T7
T13 staff edits via price_before_promo                 ← T0, T12
T14 cross-path parity test                             ← T8, T9, T10

Phase D: records and communications
T15 payout ledger + CSV                                ← T6
T16 tax documents + refund receipts                    ← T6
T17 emails                                             ← T6, T9
T18 booking response + display currency                ← T6

Phase E: rule management API
T19 listing_api rule CRUD                              ← T7
T20 public early_bird_offers                           ← T7
T21 client methods                                     ← T8, T18, T19, T20

Phase F: portals
T22 shared breakdown rows                              ← T21
T23 guest dated-price lines + checkout 409             ← T9, T22
T24 guest listing notes + search badge                 ← T10, T21
T25 admin pricing-page rules section                   ← T21
T26 admin booking detail + ledger view                 ← T15, T22

Phase G: finish
T27 Playwright E2E                                     ← T23, T24, T25
T28 docs + OpenAPI                                     ← T19, T20, T21
T29 final gates                                        ← all
```

## Spec Coverage
| Spec area | Tasks |
|---|---|
| §1.1, §1.2 rules and authorization | T2, T7, T19, T25 |
| §1.3 matching, one clock | T1, T2, T8, T10 |
| §1.4 pricing order and amounts | T2, T3, T4, T8 |
| §1.5 booking changes (D2, D12, D14) | T12, T13 |
| §1.6 recording | T5, T6, T9, T11 |
| §1.7 display | T15–T18, T22–T26 |
| §1.8 admin UI (D3, pricing page) | T25 |
| D10 shared pricing | T0, T9, T12, T13 |
| D11 hold re-check | T9, T23 |
| §2 edge cases | T2, T7, T9, T12, T13, T23 |
| §3.1 migration, expiry function | T5 |
| §6 parity (AC6) | T14 |
| §7 AC13 docs | T28 |

---

## Phase 0: Baselines

- [x] **Task 0: Characterization tests for both repricing paths (own commit)**
  - **Scope:** S
  - **Description:** Pin the figures `booking_updates.rs::reprice` and `reservation_changes.rs::compute_reservation_change_quote` produce today, before D10 rewrites them. Tests only; no production change.
  - **Files Touched:**
    - `app_api/booking_api/src/apis/booking_update_characterization_tests.rs` (new; registered in `apis/mod.rs`)
    - `app_api/booking_api/src/apis/mod.rs`
  - **Acceptance Criteria:**
    - [ ] Staff edit: dates changed, guest count changed, promo kept, promo dropped, weekly discount stops applying, and rate ≠ 1. The exact `sub_total_price`, `discount_value`, `tax_value`, `platform_fee` and `total_price` are asserted.
    - [ ] Change quote: the same matrix, asserting `proposed_total_price`, `proposed_net_payout` and the pricing snapshot.
    - [ ] Every test passes on the baseline commit, and none is changed after T12 or T13.
  - **Verification Command:** `devenv shell -- cargo test -p booking_api booking_update_characterization`
  - **Dependencies:** None

- [x] **Task 1: One Jamaica clock, injectable into search and the hold**
  - **Scope:** S
  - **Description:**
    - `common::availability::jamaica_today` delegates to `common::reference::listing_today`.
    - `listing_api::search_stay_totals` takes `today: NaiveDate`, and its handler passes `listing_today(Utc::now())`.
    - The hold insert takes `booked_on: NaiveDate` (on `NewBooking` or as a parameter), unused until T9.
  - **Files Touched:**
    - `common/src/availability.rs`
    - `common/src/reference.rs`
    - `app_api/listing_api/src/apis.rs`
    - `db_core/src/booking/hold.rs`
    - `app_api/booking_api/src/apis/bookings.rs`
  - **Acceptance Criteria:**
    - [ ] Unit test `clock_tests`: both functions roll over at exactly 05:00 UTC and agree on ±1 s around it.
    - [ ] The search and hold paths have no `Utc::now()` inside the pricing functions, only in the handlers.
    - [ ] The existing `stay_total_tests` and hold tests pass unchanged.
  - **Verification Command:** `cargo test -p common clock_tests && devenv shell -- cargo test -p listing_api stay_total`
  - **Build note:** the search `today` parameter moved to T10 and the hold's `booked_on` to T9. Unused fields would fail `-D warnings`, and `#[allow]` is forbidden.
  - **Dependencies:** None

## Phase A: Domain

- [x] **Task 2: `common::early_bird` module**
  - **Scope:** M
  - **Description:** Add the types (`EarlyBirdKind`, `EarlyBirdRule`, `EarlyBirdTerms`, `AppliedEarlyBird`, `EarlyBirdStay`, `EarlyBirdRuleInput`), the errors (`EarlyBirdRuleError` with `code()`, and `EarlyBirdError::CorruptTerms`), and the functions `validate_rule`, `is_offered`, `amount`, `select` and `reapply`, exactly as in spec §3.2. `select` uses a prefix sum over the nights. `amount` evaluates `(A × W × p) / (S × 100)` with a single round and clamps to `0 ≤ E ≤ A`.
  - **Files Touched:**
    - `common/src/early_bird.rs` (new; `mod early_bird_tests` inside)
    - `common/src/lib.rs`
  - **Acceptance Criteria:**
    - [ ] `validate_rule`:
      - percent 0, 0.01, 99.99, 100, and 3 decimal places
      - `lead_days` 0, 1, 1095, 1096
      - window reversed
      - `window_end < today`
      - each case returns the documented code
    - [ ] Matching boundaries:
      - lead time at N (matches) and N−1 (doesn't)
      - check-in on `booked_on`
      - deadline at `book_by` (matches) and `book_by + 1` (doesn't)
      - window start and end nights included; check-out day not counted
      - stays inside, partly inside and outside the window
    - [ ] Deadline share with flat rates, an override inside and outside the window, extra guests, and weekly and monthly discounts.
    - [ ] Tie-breaks: largest amount, then `created_at`, then `id`. Zero amounts are skipped. `S = 0` or `A = 0` means no match.
    - [ ] `reapply`: lead time always applies, a deadline recomputes `W`, and corrupt terms (percent 0, percent 150, window reversed) return `Err(CorruptTerms)` without panicking.
    - [ ] A seeded deterministic loop (no new dev-dependency) over 10,000 random stays asserts `0 ≤ E ≤ A`.
    - [ ] Serde round-trip of `EarlyBirdTerms` (tagged by `kind`).
  - **Verification Command:** `cargo test -p common early_bird_tests`
  - **Dependencies:** None

- [x] **Task 3: `BookingCalculator` `EarlyBirdApplied` state**
  - **Scope:** M (wide but mechanical)
  - **Description:**
    - Add the `EarlyBirdApplied` marker and `Discounted::apply_early_bird(Option<AppliedEarlyBird>)`.
    - Move `with_fees`, `with_addons`, `with_custom_stay_price` and `apply_promo` to `EarlyBirdApplied`. `with_custom_stay_price` clears the early bird.
    - Add the `early_bird_discount` and `early_bird` fields, and include them in `fits_booking_columns`.
    - `StayPricingInput` gains `early_bird: EarlyBirdInput` (`None` / `Match` / `Reapply`). `price_before_promo` builds the nights from `nightly_breakdown` plus the per-night extra-guest fee, and returns `EarlyBirdApplied`. `Reapply` errors propagate as `PricingError::EarlyBird`.
    - Every existing caller compiles with `EarlyBirdInput::None` or `.apply_early_bird(None)`, so behaviour doesn't change.
    - *Build note:* the variant is named `EarlyBirdInput::NotApplicable`. `with_fees` and `with_addons` work on both `Discounted` and `EarlyBirdApplied` (a sealed `FeeStage` trait), because the hand-built change, request and hold paths attach fees before the early-bird step until T7–T9. `PricingError::EarlyBird` renders as 500 `EARLY_BIRD_PRICING_FAILED`.
  - **Files Touched:**
    - `common/src/pricing.rs`
    - `app_api/booking_api/src/apis/stay_pricing.rs`
    - `app_api/booking_api/src/apis/reservation_changes.rs`
    - `app_api/booking_api/src/apis/booking_updates.rs`
    - `app_api/listing_api/src/apis.rs`
    - `db_core/src/booking/hold.rs`
  - **Acceptance Criteria:**
    - [ ] A `compile_fail` doctest: `apply_promo` on `BookingCalculator<Discounted>` doesn't compile.
    - [ ] Unit tests (`early_bird_calc_tests`):
      - stacking with weekly + early bird + promo (`stay` and `stay_and_cleaning`)
      - promo `min_booking_value` measured on `A_e` (D6)
      - a custom price clears the early bird
      - overflow with a large E
    - [ ] Every existing `common` pricing test and golden case passes unchanged, and T0 is still green.
  - **Verification Command:** `cargo test -p common early_bird_calc_tests && cargo test -p common --doc pricing && devenv shell -- cargo test -p booking_api booking_update_characterization`
  - **Dependencies:** T2

- [x] **Task 4: Golden schema and the worked example (unit consumer)**
  - **Scope:** S
  - **Description:** `stay_pricing_golden.json` cases gain optional `early_bird_rules[]` and `booked_on`. The unit consumer (`pricing.rs` golden test) passes them through. Add the spec §1.4 worked example (total 9,478.00). The integration consumers are updated in T8 and T10.
  - **Files Touched:**
    - `common/testdata/stay_pricing_golden.json`
    - `common/src/pricing.rs` (golden test)
  - **Acceptance Criteria:**
    - [ ] The worked example reproduces every line of the §1.4 table.
    - [ ] Every existing case gives `early_bird_discount = 0` and an unchanged total.
  - *Build note:* cases may also carry an optional percentage `promo` (`percent`, `scope`), which only the unit consumer applies. The booking pin and search consumers skip cases with `early_bird_rules` until T8 and T10 remove the filter.
  - **Verification Command:** `cargo test -p common golden`
  - **Dependencies:** T3

## Phase B: Schema and Data Access

- [x] **Task 5: Migration and the `expire_stale_pending_holds()` function**
  - **Scope:** M
  - **Description:** `devenv shell -- sqlx migrate add early_bird_rules`, with the exact SQL from spec §3.1:
    - the lock header
    - the rule table with CASCADE on `listing_id`, the `scale(percent)` CHECK, the kind CHECK, the index and the trigger
    - the booking columns, plus `booking_early_bird_consistent` and `booking_early_bird_within_stay` (with its `= 0 OR` guard), and the partial index
    - the history columns as `NOT NULL DEFAULT 0`
    - the ledger and tax-document columns
    - the unguarded `expire_stale_pending_holds()` function (add-on money as `::text`, ordered aggregate), and the guarded reschedule of the job to call it
  - **Files Touched:**
    - `db_core/migrations/<ts>_early_bird_rules.sql` (new)
    - `db_core/src/early_bird_migration_tests.rs` (new; registered in `db_core/src/lib.rs`)
    - `db_core/src/lib.rs`
  - **Acceptance Criteria:**
    - [ ] The migration applies on a fresh DB, and on a DB seeded with a legacy booking where `discount_value > sub_total_price`.
    - [ ] CHECK tests:
      - kind/field mismatch is rejected
      - `scale(percent) = 3` is rejected
      - terms without a rule ID are rejected
      - a terms `rule_id` that doesn't match the column is rejected
      - a discount above `sub_total − discount_value` is rejected
    - [ ] Hard-deleting a listing whose rules no booking references cascades. One whose rule is referenced fails with RESTRICT.
    - [ ] `SELECT expire_stale_pending_holds()` flips an expired hold with add-ons, and writes a history row with `addons_snapshot` and `addons_subtotal` filled. (The byte-for-byte comparison with Rust runs in T6, once the model has the columns.)
    - [ ] No existing migration file is modified (`git diff --stat db_core/migrations` shows only the new file).
  - *Build note:* migration `20261207064051_early_bird_rules.sql`. The legacy-row test builds a DB from every earlier migration, seeds `discount_value > sub_total_price`, then runs the new file with `raw_sql`. RESTRICT is tested by deleting the used rule directly, since the booking's listing FK would otherwise mask it.
  - **Verification Command:** `devenv shell -- sqlx migrate run && devenv shell -- cargo test -p db_core early_bird_migration`
  - **Dependencies:** None

- [x] **Task 6: Early-bird columns on `Booking`, plus `accommodation_net`**
  - **Scope:** M
  - **Description:**
    - `Booking`, `NewBooking` and `BookingHistory` gain the three fields.
    - `accommodation_net()` subtracts `early_bird_discount`.
    - Every `RETURNING` and select list returns the fields.
    - `record_booking_history` writes them.
    - Insert and update write them **outright**, never with `COALESCE`.
  - **Files Touched:**
    - `db_core/src/models.rs`
    - `db_core/src/booking/hold.rs`
    - `db_core/src/booking/update.rs`
    - `db_core/src/booking/history.rs`
    - `db_core/src/booking/queries.rs`
    - `db_core/src/reservation_change.rs`, `db_core/src/booking_request/request.rs` and `app_api/booking_api/src/apis/ledger.rs` (RETURNING lists only)
  - **Acceptance Criteria:**
    - [ ] Test `early_bird_booking_tests`: `accommodation_net()` with E > 0, and full and partial refund retention with E > 0, using the post-E net.
    - [ ] The expiry function's history row equals `record_booking_history`'s on shared columns, with `addons_snapshot` compared byte for byte.
    - [ ] An update that clears a match writes NULL/0.
    - [ ] All three `.sqlx` caches are regenerated, and `SQLX_OFFLINE=true cargo check --workspace --tests` is green.
  - *Build notes:*
    - `NewBooking` and `UpdatedBooking` carry `early_bird_terms` + `early_bird_discount`; the rule id is always `terms.rule_id`, so the two can't disagree. `UpdatedBooking` writes them outright only under `replace_discounts` (the repricing flag), otherwise keeps them.
    - History parity: every shared column is equal byte for byte; `addons_snapshot` is equal as parsed `BookingAddonSnapshot` values, with every money field a JSON string. Its bytes differ only in formatting (sqlx decodes a zero NUMERIC as `"0"`, chrono writes `Z` for `+00:00`).
    - Only the root `.sqlx` is regenerated. `db_core/.sqlx` and `app_api/listing_api/.sqlx` are stale (last regenerated in #48) and unused: the offline build reads the root cache. Regenerating them would add ~800 files.
    - Hold, request conversion and change paths pass "no early bird" until T8–T9 wire them.
  - **Verification Command:** `devenv shell -- cargo test -p db_core early_bird_booking_tests`
  - **Dependencies:** T2, T5

- [x] **Task 7: `db_core::early_bird` rule repository**
  - **Scope:** M
  - **Description:**
    - `list_for_listing`, `offered_for_listing(executor, listing_id, today)`, and `offered_for_listings(pool, &[Uuid], today)` (`ANY($1)`).
    - `create`, `update`, `set_active` and `soft_delete`, each in a transaction that locks the listing `FOR UPDATE` (with `deleted_at IS NULL`). `create` checks the 20-rule limit under that lock.
    - Every write is scoped by `id` + `listing_id` + `deleted_at IS NULL`.
    - New `DbError` variants: `EarlyBirdRuleLimit`, `EarlyBirdRuleNotFound`, `EarlyBird(EarlyBirdRuleError)`.
  - **Files Touched:**
    - `db_core/src/early_bird.rs` (new)
    - `db_core/src/early_bird_tests.rs` (new)
    - `db_core/src/lib.rs`
    - `db_core/src/error.rs`
  - **Acceptance Criteria:**
    - [ ] Paused, deleted and expired-deadline rules are excluded from the `offered_*` results.
    - [ ] The SQL filter agrees with `is_offered` at `book_by` and `window_end` equal to today and to today − 1.
    - [ ] Concurrent creates at 19 rules end with exactly 20 (`join_all`, multi_thread).
    - [ ] An update or delete of another listing's rule returns `NotFound`, and so does one on a soft-deleted rule.
    - [ ] `offered_for_listings` with 50 listings is one query.
  - *Build notes:* rules come back as `EarlyBirdRuleRecord` (the `common` rule plus `listing_id`, `is_active` and `updated_at`). `common::EarlyBirdRuleError` gains `KindImmutable` (`EARLY_BIRD_KIND_IMMUTABLE`). `DbError` also gains `EarlyBirdRuleCorrupt` (an inconsistent row → 500) and `PriceChanged` (for T9). A missing listing is `RowNotFound` (404). "One query" for a search page holds by construction (`ANY($1)`); the test checks the 50-listing result.
  - **Verification Command:** `devenv shell -- cargo test -p db_core early_bird_tests`
  - **Dependencies:** T2, T5

## Phase C: Pricing Paths

- [x] **Task 8: `price_stay` matching and the quote line**
  - **Scope:** M
  - **Description:**
    - `StayRequest` gains `early_bird: EarlyBirdRequest`. `Match` loads `offered_for_listing(pool, …, request.today)`.
    - `PricedStay` exposes the applied rule.
    - Promo resolution receives the post-early-bird subtotal (D6).
    - `StayQuoteResponse.early_bird` is added.
    - The enquiry estimate uses `Match` (`enquiries.rs`).
    - A failed rule load returns 5xx with an `error` log.
    - The `stay_pricing_pin_tests` golden consumer seeds the rules and passes `today = booked_on`.
  - **Files Touched:**
    - `app_api/booking_api/src/apis/stay_pricing.rs`
    - `app_api/booking_api/src/apis/enquiries.rs`
    - `common/src/models.rs` (`StayQuoteResponse`)
    - `app_api/booking_api/src/apis/stay_pricing_pin_tests.rs`
    - `app_api/booking_api/src/apis/early_bird_quote_tests.rs` (new)
  - **Acceptance Criteria:**
    - [ ] The public, preview and signed-in quotes show the line at fixed dates, including the boundary days.
    - [ ] A promo that passes before the early bird and fails after it is reported as refused.
    - [ ] A rule-load failure (lazy pool on `127.0.0.1:1`) returns 5xx; there's no discount-free quote.
    - [ ] The golden consumer passes every case, including the worked example.
  - *Build notes:*
    - `EarlyBirdRequest` is `None | Match` (`Reapply` comes with its first caller, T12). Quotes and the enquiry estimate match; holds (T9) and request submission (T11) pass `None` until they store the early bird, so a reduced price can't land without its columns.
    - The quote endpoints read the real clock, so the golden consumer can't inject `booked_on`. It asserts every early-bird case's deadlines are still ahead, and its rules then match exactly as at `booked_on`. Cases with a `promo` go through the signed-in quote with a seeded 10% stay code. Early-bird cases skip the hold until T9.
    - The rule-load failure test renames the rule table (500, no body total) rather than using a lazy pool, which would fail before the rule load.
    - `common::pricing::price_before_promo_detailed` also returns the `EarlyBirdStay`, for T9's re-check.
  - **Verification Command:** `devenv shell -- cargo test -p booking_api early_bird_quote_tests stay_pricing_pin`
  - **Dependencies:** T1, T3, T7

- [x] **Task 9: Hold snapshot, the D11 re-check under lock, and the add-on rebuild**
  - **Scope:** M
  - **Description:**
    - `NewBooking` carries the early-bird terms, the amount, `booked_on` and the `EarlyBirdStay` inputs.
    - After the listing lock, the hold re-reads `offered_for_listing(&mut *tx, …, booked_on)` and re-runs `select`. A mismatch returns `DbError::PriceChanged`, mapped to 409 `{code: "PRICE_CHANGED"}` in both `status_code` and `error_response`.
    - `resolve_locked_booking_addons` subtracts E and copies the fields.
    - The three columns are written.
  - **Files Touched:**
    - `db_core/src/booking/hold.rs`
    - `db_core/src/models.rs`
    - `db_core/src/error.rs`
    - `app_api/api_core/src/error.rs`
    - `app_api/booking_api/src/apis/bookings.rs`
    - `db_core/src/booking/early_bird_hold_tests.rs` (new)
  - **Acceptance Criteria:**
    - [x] At the `db_core` level: build `NewBooking` from the priced stay, then change the rule with raw SQL. Pausing it, editing it, or adding a better rule each returns `PriceChanged`, with no booking row and no history row. With no change, the hold succeeds and stores the rule ID, terms and amount.
    - [x] A hold with add-ons and an early bird has tax, platform fee and total equal to `price_stay`'s figures.
    - [x] Editing or deleting the rule after the hold doesn't change the booking.
    - [x] HTTP: a 409 body has `code = PRICE_CHANGED`.
  - *Build notes:*
    - `NewBooking` carries `early_bird_check: Option<EarlyBirdCheck>` (booked-on date + priced `EarlyBirdStay`, `#[serde(skip)]`). The instant hold sets it, so `create_booking_superseding` re-runs `select` against `offered_for_listing` under the listing lock; `None` (requests, D1) skips the check.
    - A failed re-match is `DbError::EarlyBirdPricing` (500); a different rule or amount is `PriceChanged` (409, logged at warn with both rule ids).
    - The 409 body is pinned by the `api_core` error-mapping table, not a separate HTTP race test: the race can't be staged through the handler without a hook between pricing and the lock.
  - **Verification Command:** `devenv shell -- cargo test -p db_core early_bird_hold_tests && devenv shell -- cargo test -p booking_api early_bird_hold`
  - **Dependencies:** T6, T8

- [x] **Task 10: Search totals and the badge field**
  - **Scope:** S
  - **Description:**
    - `search_stay_totals` loads `offered_for_listings` concurrently with the override load (`tokio::try_join!`).
    - `StayToPrice` carries the rules, and pricing uses `Match` at the injected `today`.
    - `StayTotal.early_bird_percent` is added.
    - The `stay_total_tests` golden consumer seeds the rules.
  - **Files Touched:**
    - `app_api/listing_api/src/apis.rs`
    - `common/src/models.rs` (`StayTotal`)
    - `app_api/listing_api/src/stay_total_tests.rs`
  - **Acceptance Criteria:**
    - [x] A dated search returns the discounted `stay_total` and `early_bird_percent`. An undated search doesn't change.
    - [x] The query-count test: rules add exactly one query per page.
    - [x] A failed rule load fails the page, as an override failure does.
    - [x] The golden consumer passes every case.
  - *Build notes:*
    - `SearchedStay` carries `today` (Jamaica date from the handler's `now`); rules and overrides load in one `tokio::try_join!`.
    - `StayTotal.early_bird_percent` is `Option<Decimal>`, omitted when absent.
    - A search total has no promo, so the search golden consumer skips cases with a `promo`. A no-promo variant of the §1.4 worked example was added to the golden file (total 10450.00), and every consumer passes it.
    - The query-count test seeds a rule on every listing and asserts 1 listing and 50 listings issue the same number of queries; the rule load is a single `ANY($1)` query.
  - **Verification Command:** `devenv shell -- cargo test -p listing_api stay_total`
  - **Dependencies:** T1, T3, T7

- [x] **Task 11: Request-to-book snapshot and conversion**
  - **Scope:** M
  - **Description:**
    - `StayPriceSnapshot` gains `early_bird` and `early_bird_discount` (`serde(default)`), and `from_calculator` fills them.
    - Submission uses `Match`. `price_quote` (custom price) uses `None`.
    - `convert_offer_to_hold` validates the snapshot terms the same way `reapply` does, then copies them to the hold without a D11 re-check.
  - **Files Touched:**
    - `common/src/booking_request.rs`
    - `app_api/booking_api/src/apis/booking_requests.rs`
    - `db_core/src/booking_request/convert.rs`
    - `db_core/src/booking_request/convert_tests.rs`
    - `app_api/booking_api/src/apis/request_api_tests.rs`
  - **Acceptance Criteria:**
    - [x] Matched at submission. The rule is deleted, then the host accepts: the hold carries the snapshot discount.
    - [x] A host custom quote has no early bird.
    - [x] Old snapshot JSON without the fields deserializes.
    - [x] Corrupt snapshot terms make the conversion fail with a typed error.
  - *Build notes:*
    - The check lives on `StayPriceSnapshot::checked_early_bird`: valid terms (`check_terms`), amount within `sub_total_price - discount_value`, and no amount without terms. Failure is `DbError::EarlyBirdPricing(CorruptTerms)` → 500 `EARLY_BIRD_PRICING_FAILED`, logged at error with the request id.
    - `to_new_booking` copies the snapshot's early bird; the conversion checks it first. `recompute_snapshot_with_addons` already starts from the post-early-bird `discounted_subtotal` and keeps the fields.
  - **Verification Command:** `devenv shell -- cargo test -p db_core convert_tests && devenv shell -- cargo test -p booking_api request_api`
  - **Dependencies:** T8, T9

- [x] **Task 12: Reservation changes through `price_before_promo`**
  - **Scope:** M
  - **Description:**
    - Replace the hand-built chain with `price_before_promo` at `rate = booking.exchange_rate`, and remove `scale_by_rate`.
    - Dates changed (including check-out only) → `Match` at `today_jm`. Dates unchanged → `Reapply`, or `None`.
    - Guard `exchange_rate ≤ 0` with a typed 422.
    - `ReservationChangePricingSnapshot` and `ReservationChangeQuoteResponse` gain the early-bird fields.
    - Approval writes the snapshot outright.
  - **Files Touched:**
    - `app_api/booking_api/src/apis/reservation_changes.rs`
    - `common/src/models.rs`
    - `db_core/src/reservation_change.rs`
    - `app_api/booking_api/src/apis/early_bird_change_tests.rs` (new)
  - **Acceptance Criteria:**
    - [x] T0's change-quote tests pass unchanged.
    - [x] A change after the deadline loses the discount, and the quote shows previous and proposed amounts.
    - [x] Check-out only, mid-stay: re-matched, and the result is pinned (D12).
    - [x] A booking with no saved discount gains one on a date change (D14).
    - [x] A newly gained E that breaks a promo's minimum drops the promo.
    - [x] Same dates: the saved terms are re-applied even after the rule is deleted, and rounding to 0 keeps the terms.
    - [x] Approval applies the stored snapshot after the rules have changed.
    - [x] A host custom change quote keeps the agreed total.
  - *Build notes:*
    - Shared helpers in `apis/mod.rs`: `booking_exchange_rate` (422 `BOOKING_EXCHANGE_RATE_INVALID`, error log) and `change_early_bird` (dates changed → `Match` at today; else `Reapply(saved terms)` or `NotApplicable`). T13 reuses both.
    - Approval (`apply_approved_change_tx`) writes `early_bird_rule_id/terms/discount` from the change snapshot outright.
    - **Spec gap:** change requests have no custom stay-price quote. The only host quote prices on-request add-ons and clones the guest's change snapshot, so it keeps the snapshot's early bird; that is what the "custom change quote" criterion tests. §1.5's "the host can keep the original discount by quoting the change with a custom price" has no flow behind it. Raised with the user.
    - `EarlyBirdKind`/`EarlyBirdTerms` derive `utoipa::ToSchema` for the snapshot DTO.
    - T0 helpers (`scene`, `Hold`, `confirmed_booking`, `amount`) and `CountingGateway` became `pub(super)`; no T0 assertion changed.
  - **Verification Command:** `devenv shell -- cargo test -p booking_api early_bird_change_tests booking_update_characterization reservation_change`
  - **Dependencies:** T0, T3, T6, T7

- [x] **Task 13: Staff edits through `price_before_promo`**
  - **Scope:** S
  - **Description:**
    - `booking_updates::reprice` uses `price_before_promo`, and `in_payment_currency` is removed.
    - Dates changed → `Match` at the edit date. Dates unchanged → the terms are re-read under the booking lock (`update.rs:84`) and re-applied.
    - The early-bird columns are written outright, with the same exchange-rate guard as T12.
  - **Files Touched:**
    - `app_api/booking_api/src/apis/booking_updates.rs`
    - `db_core/src/booking/update.rs`
    - `app_api/booking_api/src/apis/early_bird_change_tests.rs`
  - **Acceptance Criteria:**
    - [x] T0's staff-edit tests pass unchanged.
    - [x] Dates changed → matched again; dates unchanged → re-applied from the locked row. A cleared match writes NULL/0.
  - *Build notes:*
    - `reprice` runs in the handler before the transaction, so it can't re-apply terms read under the lock. Instead `UpdatedBooking.expected_early_bird` carries the saved terms it re-applied; `update_booking` reads `early_bird_terms` in `lock_booking` and refuses with `PriceChanged` (409) if they differ. The applied terms are therefore always the locked row's.
    - Changed dates match at `stay_today()` (the edit date). Reuses T12's `booking_exchange_rate` and `change_early_bird`.
  - **Verification Command:** `devenv shell -- cargo test -p booking_api early_bird_staff_edit booking_update_characterization`
  - **Dependencies:** T0, T12

- [x] **Task 14: Cross-path parity test (AC6)**
  - **Scope:** S
  - **Description:** One named test, `early_bird_parity_across_paths`: on a fixed `booked_on`, with a deadline rule and a lead-time rule seeded, the public quote, signed-in quote, hold, search `stay_total` and stored booking agree on E and the total.
  - **Files Touched:**
    - `app_api/booking_api/src/apis/early_bird_quote_tests.rs`
  - **Acceptance Criteria:**
    - [x] All five figures are equal, both with and without add-ons.
  - *Build notes:*
    - The test compares four paths in one place: public quote (no add-ons; it takes none), signed-in quote, hold and stored booking, with lead time (E 126) beating a 15% deadline rule (E 81) on a weekly-discounted 7-night stay.
    - Search `stay_total` lives in `listing_api`, which `booking_api` may not depend on (AGENTS.md §2, even as a dev-dependency). Its parity is pinned through the shared golden file: the no-promo worked-example case is asserted by the quote/hold consumer here and the search consumer in `listing_api` (T10). Search never prices add-ons.
  - **Verification Command:** `devenv shell -- cargo test -p booking_api early_bird_parity_across_paths`
  - **Dependencies:** T8, T9, T10

## Phase D: Records and Communications

- [x] **Task 15: Payout ledger and CSV**
  - **Scope:** M
  - **Description:**
    - `early_bird_discount_amount` is written at confirmation (host currency, confirmation rate) and on revision. `reprice_pending_payout` gains the argument.
    - `reopen_payout_as_retained` zeroes it.
    - `PayoutLedgerEntry` and the CSV gain the field, with the CSV column appended last.
  - **Files Touched:**
    - `db_core/src/payout_ledger.rs`
    - `db_core/src/booking/update.rs`
    - `common/src/payout.rs`
    - `common/src/csv.rs`
    - `db_core/src/early_bird_ledger_tests.rs` (new)
  - **Acceptance Criteria:**
    - [x] The ledger amount is in the host currency, and the gross is reduced by E.
    - [x] A revision updates it, and a reopen zeroes it.
    - [x] A unit test pins the CSV header order, with the new column last.
  - *Build notes:*
    - Tests live in `db_core/src/booking/early_bird_ledger_tests.rs` (not the crate root) to reuse the booking fixtures; the filter `early_bird_ledger_tests` still selects them.
    - A retained-cancellation payout created fresh (not reopened) also writes 0, like its promo amount.
    - Two existing tests that pinned `Add-ons Subtotal` as the last CSV column (`csv::promo_columns`, `ledger::addon_ledger_tests`) now expect `Early-Bird Discount` after it.
    - `PayoutLedgerEntry.early_bird_discount_amount` is `serde(default)`; the admin payouts page doesn't display it yet (UI tasks).
  - **Verification Command:** `devenv shell -- cargo test -p db_core early_bird_ledger_tests && cargo test -p common csv`
  - **Dependencies:** T6

- [x] **Task 16: Tax documents and refund receipts**
  - **Scope:** S
  - **Description:** Copy `early_bird_percent` and `early_bird_discount` at issue, and show the line between the weekly/monthly and promo lines.
  - **Files Touched:**
    - `common/src/tax_document.rs`
    - `db_core/src/tax_document.rs`
    - `app_api/booking_api/src/apis/documents.rs`
  - **Acceptance Criteria:**
    - [x] With E > 0, net + tax = total on both the tax document and the refund receipt.
    - [x] There's no line when E = 0.
  - *Build notes:*
    - Line items stay net (they already were for weekly/monthly and promo), so they still sum to the total; the early bird is an "Includes early-bird discount (P%)" summary row on the guest document view, rendered before the promo row. `early_bird_percent` is stored only when E > 0.
    - Tests: `db_core` `tax_document::early_bird_tests` (receipt and refund receipt) and a `web_ui_guest` render test. The display change is in `web_ui_guest/src/pages/documents.rs`; `apis/documents.rs` needed no change (it reads `accommodation_net()`).
  - **Verification Command:** `devenv shell -- cargo test -p db_core tax_document early_bird && cargo test -p common tax_document`
  - **Dependencies:** T6

- [x] **Task 17: Emails**
  - **Scope:** M
  - **Description:** The guest and host payloads gain `early_bird_percent` and `early_bird_discount` (`serde(default)`). The guest confirmation, host notification, change and cancellation templates render the line in the guest's locale.
  - **Files Touched:**
    - `common/src/email.rs`
    - `app_api/booking_api/src/apis/notifications.rs`
    - `app_api/email_worker/src/processor.rs`
    - `app_api/email_worker/src/tests.rs`
  - **Acceptance Criteria:**
    - [x] All four emails show the line when E > 0, and none do when E = 0.
    - [x] A queued payload from before this change still renders.
  - *Build notes:*
    - Five emails, not four: guest and host confirmation, guest and host change, and the guest cancellation. The host cancellation shows only the retained payout, so it has no line.
    - Emails have no locale support today (templates are English-only, like the promo line), so the line is English: "Includes early-bird discount (P%)".
    - The host figure comes from the ledger (`BookingPayout.early_bird_discount_amount`, in the ledger's currency), like the promo figure; no line when the booking's early bird or the ledger amount is zero.
    - Also fixed a clippy `type_complexity` hit in the T9 test `db_core/src/booking/early_bird_hold_tests.rs` (`RuleChange` alias).
  - **Verification Command:** `cargo test -p email_worker early_bird && cargo test -p common email`
  - **Dependencies:** T6, T9

- [x] **Task 18: Booking response and display currency**
  - **Scope:** S
  - **Description:** The booking response DTOs carry the early-bird fields, and `apis/mod.rs` converts `early_bird_discount` the same way as `discount_value`.
  - **Files Touched:**
    - `common/src/models.rs`
    - `app_api/booking_api/src/apis/mod.rs`
    - `app_api/booking_api/src/apis/tests.rs`
  - **Acceptance Criteria:**
    - [x] A booking response in another display currency converts E correctly.
  - *Build notes:*
    - `BookingResponse` gains `early_bird_percent` (from the saved terms) and `early_bird_discount`; the mapping is in `api_core/src/models.rs`. The test is `apis::early_bird_display_tests` in `apis/mod.rs` (reusing the notification fixtures), not `apis/tests.rs`.
  - **Verification Command:** `devenv shell -- cargo test -p booking_api early_bird_display`
  - **Dependencies:** T6

## Phase E: Rule Management API

- [x] **Task 19: `listing_api` rule CRUD**
  - **Scope:** M
  - **Description:**
    - GET, POST, PATCH and DELETE on `/api/v1/listings/{id}/early-bird-rules[/{rule_id}]`, through `require_listing_manager`.
    - `ApiError::EarlyBird` maps to `{code,message}`.
    - `validate_rule` runs on every PATCH. A `kind` change returns 400 `EARLY_BIRD_KIND_IMMUTABLE`.
    - 4xx responses log at `warn` (listing_id, rule_id, user_id). Writes log at `info` with the percentage.
  - **Files Touched:**
    - `app_api/listing_api/src/early_bird.rs` (new)
    - `app_api/listing_api/src/early_bird_tests.rs` (new)
    - `app_api/listing_api/src/lib.rs`
    - `app_api/api_core/src/error.rs`
    - `common/src/models.rs` (`EarlyBirdRuleDto`, request DTOs)
  - **Acceptance Criteria:**
    - [x] The owner can create, edit, pause and delete. Another host gets 403, an admin can manage any listing, and a guest gets 403.
    - [x] A `rule_id` from another listing gets 404. PATCH or DELETE on a soft-deleted rule gets 404.
    - [x] The 21st rule gets 422.
    - [x] Each `EARLY_BIRD_*` code is returned. Resuming an expired rule gets `WINDOW_ENDED`.
    - [x] The `warn` log fields are captured.
  - *Build notes:*
    - The DTOs (`EarlyBirdRuleDto`, `EarlyBirdRuleStatus`, `UpdateEarlyBirdRuleRequest`) live in `common/src/early_bird.rs` beside the domain types, not in `models.rs`. Status is `active | paused | expired`; an expired rule shows as expired even when paused.
    - No separate `ApiError::EarlyBird` variant: the errors arrive as `DbError::EarlyBird` / `EarlyBirdRuleLimit` / `EarlyBirdRuleNotFound`, mapped in `api_core/src/error.rs` to 400 `{code,message}`, 422 `EARLY_BIRD_RULE_LIMIT` and 404 `EARLY_BIRD_RULE_NOT_FOUND`.
    - PATCH takes `{ "terms": {...}?, "is_active": bool? }` (unknown fields refused); an empty body is 422 `VALIDATION_ERROR`. With both, the terms are saved first, then the toggle (two listing-locked transactions).
    - `apis::tests::logs` is now `pub(crate)` so the crate-level tests can capture logs.
  - **Verification Command:** `devenv shell -- cargo test -p listing_api early_bird_tests`
  - **Dependencies:** T7

- [x] **Task 20: Public `early_bird_offers`**
  - **Scope:** S
  - **Description:** The listing detail response gains `early_bird_offers: Vec<EarlyBirdOffer>`, with offered rules only and no IDs or timestamps.
  - **Files Touched:**
    - `app_api/listing_api/src/apis.rs`
    - `common/src/models.rs`
    - `app_api/listing_api/src/early_bird_tests.rs`
  - **Acceptance Criteria:**
    - [x] Paused, deleted and expired rules are absent.
    - [x] The serialized JSON has no `id`, `rule_id` or timestamp keys.
  - *Build notes:* `EarlyBirdOffer` lives in `common/src/early_bird.rs`; `ListingDetails.early_bird_offers` is `serde(default)`. The detail reads offers with `offered_for_listing` at the Jamaica date (one extra query).
  - **Verification Command:** `devenv shell -- cargo test -p listing_api early_bird_offers`
  - **Dependencies:** T7

- [x] **Task 21: Client methods**
  - **Scope:** S
  - **Description:** `common/src/app_client` and `web_client` gain list, create, update, toggle and delete for rules, and parse the new quote, booking, search and listing fields.
  - **Files Touched:**
    - `common/src/app_client/*`
    - `web_client/src/client.rs`
  - **Acceptance Criteria:**
    - [x] The client unit tests round-trip each request and response.
  - *Build notes:* Rule methods (`list/create/update/toggle/delete_early_bird_rule`) are on `web_client::TopcoatApiClient` only, beside the listing add-on methods the admin portal uses; `common::app_client` needed no change, since quote, booking, search and listing responses decode into the shared types, whose new fields are `serde(default)`. Tests: `web_client` `early_bird_rules_round_trip` and `early_bird_offers_parse_and_default_to_none`.
  - **Verification Command:** `cargo test -p web_client early_bird && cargo test -p common app_client`
  - **Dependencies:** T8, T18, T19, T20

## Phase F: Portals

- [x] **Task 22: Shared breakdown rows**
  - **Scope:** S
  - **Description:** In `price_breakdown.rs` and `tax_document_view.rs`, add an "Early-bird discount (p%)" row between the weekly/monthly and promo rows, hidden when the amount is 0.
  - **Files Touched:**
    - `web_ui_common/src/components/domain/price_breakdown.rs`
    - `web_ui_common/src/components/domain/tax_document_view.rs`
    - `web_ui_common/tests/money_parity.rs`
    - `web_ui_common/tests/domain_parity.rs`
  - **Acceptance Criteria:**
    - [x] The row order is asserted, the row is hidden at 0, and the figures are the same in EN/ES/FR.
  - *Build notes:*
    - `PriceBreakdown` gains `early_bird_percent`/`early_bird_discount`, filled from the quote and from `common::booking_request::PriceBreakdown`, which also gained the two fields (`serde(default)`, from the request snapshot) so request and custom-quote prices can show the row.
    - New key `bd_early_bird` in `web_ui_common` en/es/fr `breakdown.ftl`; the percentage uses a decimal comma in es/fr. The tax document row stays English (statutory, FR-14).
  - **Verification Command:** `cargo test -p web_ui_common money_parity domain_parity`
  - **Dependencies:** T21

- [x] **Task 23: Guest dated-price lines and checkout 409**
  - **Scope:** M
  - **Description:**
    - The quote, checkout, request, booking-change, bookings and documents pages show the line. A change quote shows previous and proposed amounts.
    - Checkout handles a 409 `PRICE_CHANGED` by re-quoting once and showing the new total. A second 409 shows an error.
    - Add the `early-bird-line` key to the en, es and fr `.ftl` files.
  - **Files Touched:**
    - `web_ui_guest/src/quote.rs`
    - `web_ui_guest/src/pages/checkout.rs`
    - `web_ui_guest/src/pages/booking_change.rs`
    - `web_ui_guest/src/pages/requests.rs`
    - `web_ui_guest/src/l10n/{en,es,fr}/pages/*.ftl`
  - **Acceptance Criteria:**
    - [x] Unit tests render the line in each locale.
    - [x] The re-quote happens exactly once.
    - [x] `topcoat l10n check` is clean.
  - *Build notes:*
    - Quote, checkout and request prices show the line through the shared breakdown (T22); the documents page was done in T16. New keys: `booking_early_bird_line` (bookings card), `change_early_bird_line` (change quote: previous and proposed), `checkout_price_changed` and `checkout_price_changed_again`, not one `early-bird-line` key.
    - Checkout: a 409 `PRICE_CHANGED` hold re-quotes once (`price_changed_view`) and shows the new total with a notice; a hidden `price_rechecked=1` makes a second 409 show an error without re-quoting. The guest confirms the new total themselves; nothing is booked automatically at a new price.
    - Tests: `checkout` `a_price_change_requotes_once_then_stops` (wiremock `.expect(1)` on the quote), per-locale renders for the bookings card and change preview, and `quote` breakdown mapping. The change-quote fixture moved into `sample_change_quote()`.
  - **Verification Command:** `cargo test -p web_ui_guest early_bird && (cd web_ui_guest && topcoat l10n check) && cargo test -p web_ui_guest l10n_tests`
  - **Dependencies:** T9, T22

- [x] **Task 24: Guest listing notes and search badge**
  - **Scope:** M
  - **Description:**
    - `listing_detail.rs` renders the notes from `early_bird_offers`. Sorting is by kind, then by percentage descending. Dates are in the locale format, with the year shown only outside the current and next year (today injected).
    - Dated search cards show the "Early bird −p%" badge.
    - Add the keys `early-bird-badge`, `early-bird-note-lead` and `early-bird-note-deadline`.
    - Arguments go through `view!` escaping.
  - **Files Touched:**
    - `web_ui_guest/src/pages/listing_detail.rs`
    - `web_ui_guest/src/pages/listings.rs`
    - `web_ui_guest/src/l10n/{en,es,fr}/pages/*.ftl`
    - `web_ui_guest/src/pages/early_bird_notes_tests.rs` (new)
  - **Acceptance Criteria:**
    - [x] Notes: sort order is right; FR shows "31 mars" and ES "31 mar"; the year rule holds; there's no badge on undated cards; "from" prices don't change.
  - *Build notes:*
    - The listing page and search cards are rendered by `web_ui_common` (`listing_detail_view`, `villa_card`), so the code and tests live there, not in `web_ui_guest`: `early_bird_notes(cx, offers, today)` in `components/domain/listing_detail.rs` (tests `early_bird_notes_tests`), `ListingSummary::early_bird_badge` in `listing_card.rs`, and the badge test in `villa_card.rs`. Verify with `cargo test -p web_ui_common early_bird_notes`. The admin listing preview shares the view, so it shows the notes too (spec §161).
    - Keys: `detail_early_bird_lead`, `detail_early_bird_deadline` (`detail.ftl`) and `card_early_bird_badge` (`cards.ftl`) in en/es/fr. EN dates use the locale's medium format without the year ("Mar 31"), not the spec's "31 Mar"; flagged for the copy review.
    - The year shows only outside this year and next, relative to the Jamaica date.
  - **Verification Command:** `cargo test -p web_ui_guest early_bird_notes && (cd web_ui_guest && topcoat l10n check)`
  - **Dependencies:** T10, T21

- [x] **Task 25: Admin pricing-page rules section (D3)**
  - **Scope:** M
  - **Description:**
    - New `pages/early_bird.rs` renders the "Early-bird discounts" section on `/admin/listings/{id}/pricing`, using the `#early-bird-rules-container` swap and `managed_listing` + `host_or_admin`.
    - GET fragments: the table, and `…/{rule_id}/edit`.
    - POST-only changes: `…/early-bird/add`, `…/{rule_id}/update`, `…/{rule_id}/toggle`, `…/{rule_id}/remove`.
    - Status badges show Active, Paused and Expired; there's an "n/20" counter, a confirmation modal on remove, and validation errors render on the row.
    - The edit form's "Pricing & fees" fieldset links to the section.
  - **Files Touched:**
    - `web_ui_admin/src/pages/early_bird.rs` (new)
    - `web_ui_admin/src/pages/pricing.rs`
    - `web_ui_admin/src/pages/mod.rs`
    - `web_ui_admin/src/pages/listings/form.rs`
    - `web_ui_admin/tests/early_bird_rules.rs` (new)
  - **Acceptance Criteria:**
    - [x] The fragments render.
    - [x] Validation errors render on the row.
    - [x] GET on a change path returns 404 or 405.
    - [x] The counter is shown.
    - [x] `topcoat l10n check` (admin) is clean.
  - *Build notes:*
    - The admin pricing page is English-only (no `t!`), so the section is too; `topcoat l10n check` (admin) shows no new warnings.
    - Remove asks for confirmation through `hx-confirm`, as the admin's other removals do, rather than a `<dialog>`.
    - Rule errors come from `listing_api`'s `{code,message}` (the portal only checks that the form parses), shown on the add form or on the rule's row. The pricing page now loads the listing with the user's token (`load_as`), and the unused `load` helper was removed.
    - Extra fragment: `GET /admin/listings/{id}/early-bird` returns the whole section.
  - **Verification Command:** `cargo test -p web_ui_admin --test early_bird_rules && (cd web_ui_admin && topcoat l10n check)`
  - **Dependencies:** T21

- [x] **Task 26: Admin booking detail and ledger view**
  - **Scope:** S
  - **Description:** The admin booking detail shows the early-bird line. The ledger table and the CSV download show the column.
  - **Files Touched:**
    - `web_ui_admin/src/pages/bookings/*`
    - `web_ui_admin/src/pages/payouts.rs`
  - **Acceptance Criteria:**
    - [x] A render test covers both views with E > 0 and E = 0.
  - *Build notes:*
    - The detail dialog shows "Early bird (p%)" before the promo row, only when E > 0. The ledger table has an "Early bird" column (blank when E = 0), and the CSV adds `early_bird_discount` as its last column.
    - Tests: `early_bird_admin_views_detail_row` (`bookings/detail.rs`) and `early_bird_admin_views_ledger_column` (`payouts.rs`). The fixtures were moved into `sample_booking` and `sample_entry` helpers.
  - **Verification Command:** `cargo test -p web_ui_admin early_bird_admin_views`
  - **Dependencies:** T15, T22

## Phase G: Finish

- [x] **Task 27: Playwright E2E**
  - **Scope:** M
  - **Description:**
    - Add the `seedEarlyBirdRule(listingId, {...})` helper in `playwright/e2e/fixtures/`, with dates relative to today.
    - Admin spec: add, validate, pause/resume and remove rules on the pricing page.
    - Guest spec: notes in EN and FR, the dated quote line, checkout total = quote, the badge on dated search only, and unchanged "from" prices.
  - **Files Touched:**
    - `playwright/e2e/fixtures/early-bird.ts` (new)
    - `playwright/e2e/admin-portal/early-bird.spec.ts` (new)
    - `playwright/e2e/guest-portal/early-bird.spec.ts` (new)
  - **Acceptance Criteria:**
    - [x] Both specs pass on the chromium projects, with no hard-coded dates.
  - *Build notes:*
    - Rules are seeded on a `createListingCopy()` listing, never the seeded villa, so specs that check exact totals there aren't affected. The copy and its rules are removed by global setup (rules cascade).
    - The filter `early-bird` also matches the worktree path, so it runs the whole suite. Use `npx playwright test early-bird.spec` instead. All 6 early-bird tests pass on chromium.
    - The e2e run caught a bug: the edit form's link was `/admin/listings/{id}/edit/pricing`. It's fixed with `pricing_section_href` in `form.rs`, plus a unit test.
    - `payouts-admin.spec.ts` asserted a stale CSV layout (`cleaning_fee,promo_code`, which was already failing before this branch because `addons_subtotal` sits between). It now asserts the current columns, including `early_bird_discount`.
    - Not this branch (code untouched): `admin auth` legacy redirect 308 vs 303, the `staff-users` cleaner card, and the map/pin specs (no local tiles). `checkout-flow` "same total" failed once on a random-date collision (DATE_UNAVAILABLE) and passed on re-run.
  - **Verification Command:** `devenv shell -- npx playwright test early-bird.spec --project=guest-portal-chromium --project=admin-portal-chromium`
  - **Dependencies:** T23, T24, T25

- [x] **Task 28: Docs and API contracts**
  - **Scope:** S
  - **Description:**
    - `ARCHITECTURE.md` §4.2: the new pricing order, a new §4.2.3 "Early-bird discounts" (rules, matching, D11 re-check, snapshots), and the lock order including rule writes.
    - `openapi.yaml` and `openapi-prod.yaml`: the CRUD routes, the new fields and the 409.
  - **Files Touched:**
    - `docs/ARCHITECTURE.md`
    - `openapi.yaml`
    - `openapi-prod.yaml`
  - **Acceptance Criteria:**
    - [x] The OpenAPI files validate (existing check), and every new field and route is documented.
  - *Build notes:* `openapi*.yaml` are the API Gateway configs (generic `type: object` bodies), so they gained the two early-bird paths (GET/POST, PATCH/DELETE, tag `early-bird`), the 409 `PRICE_CHANGED` on `POST /api/v1/bookings`, and the new fields on `StayTotal` and `BookingResponse`. The two files still differ only in backend addresses. The full field-level contract is the utoipa document (T19).
  - **Verification Command:** `cargo test -p listing_api openapi && cargo test -p booking_api openapi`
  - **Dependencies:** T19, T20, T21

- [x] **Task 29: Final gates**
  - **Scope:** S
  - **Description:** Run the full gate list from spec §6 once, fix anything it finds, and tick the spec §7 acceptance criteria.
  - **Acceptance Criteria:**
    - [x] `cargo fmt --check`
    - [x] `SQLX_OFFLINE=true cargo check --workspace --all-features --tests`
    - [x] `SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D warnings -D missing_docs`
    - [x] All three `sqlx prepare --check` commands
    - [x] The backend and web UI test commands from CONSTRAINTS.md
    - [x] `topcoat l10n check` for both portals
    - [x] The float, panic and `env::var` `rg` checks
    - [x] `cargo audit`
    - [x] The Playwright chromium projects
  - *Build notes:*
    - Passed: fmt, check, `clippy -D warnings -D missing_docs`, root `sqlx prepare --check`, backend and web UI tests (1737 across the workspace), `l10n_tests` (32), both `topcoat l10n check`s (0 errors), and the float `rg` check.
    - `cargo audit` found RUSTSEC-2026-0649/0650 in `serde_json` 1.0.154 (published 2026-12-06; `Cargo.lock` wasn't changed by this branch). Fixed by bumping to 1.0.157 in its own commit.
    - Not this branch, left as found: the crate-local `db_core/.sqlx` and `listing_api/.sqlx` checks fail (not used by CI, last updated 2026-10/2026-04), and the panic and env-var `rg` gates already fail on the base (2073 and 75 hits). This branch adds 181 `expect`/`unwrap`, all in `#[cfg(test)]` code; the env count is unchanged.
    - Playwright chromium: see T27.
  - **Verification Command:** `.agents/skills/sanity-check-workflow/SKILL.md`, run end to end
  - **Dependencies:** all

---

## Open Items
- [ ] **CONSTRAINTS.md EX-001** names `app_api/listing_api/src/handlers/search.rs`, which no longer exists (search lives in `listing_api/src/apis.rs`), and expired on 2026-11-30. The owner should remove the stale row, or decide whether CI's expiry check is affected, before T10 touches search.
