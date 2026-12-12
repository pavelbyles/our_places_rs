import * as crypto from 'node:crypto';
import { psql } from './bookings-data.js';

/**
 * Early-bird rule seeding (#146). Rules go on a listing copy
 * (`createListingCopy`), never on the seeded villa, so tests that check exact
 * totals on it don't see a discount. Rules cascade with the copy, which
 * global setup deletes next run.
 */

/** A date `days` from today in Jamaica (UTC−5, no DST), as `yyyy-mm-dd`. */
export function jamaicaDate(days = 0): string {
  return new Date(Date.now() - 5 * 3_600_000 + days * 86_400_000).toISOString().slice(0, 10);
}

/** What a rule offers. Dates are `yyyy-mm-dd`, best built with `jamaicaDate`. */
export type EarlyBirdRuleSeed =
  | { kind: 'lead_time'; leadDays: number; percent: number }
  | { kind: 'booking_deadline'; bookBy: string; windowStart: string; windowEnd: string; percent: number };

/** Inserts a live rule on `listingId` and returns its id. */
export function seedEarlyBirdRule(listingId: string, rule: EarlyBirdRuleSeed, isActive = true): string {
  const id = crypto.randomUUID();
  const fields =
    rule.kind === 'lead_time'
      ? `lead_days, book_by, window_start, window_end) VALUES ('${id}', '${listingId}', 'lead_time', ${rule.percent}, ${rule.leadDays}, NULL, NULL, NULL`
      : `lead_days, book_by, window_start, window_end) VALUES ('${id}', '${listingId}', 'booking_deadline', ${rule.percent}, NULL, '${rule.bookBy}', '${rule.windowStart}', '${rule.windowEnd}'`;
  psql(`INSERT INTO listing_early_bird_rule (id, listing_id, kind, percent, ${fields});
        UPDATE listing_early_bird_rule SET is_active = ${isActive} WHERE id = '${id}';`);
  return id;
}

/** `is_active|deleted` for a rule, e.g. `true|false`. */
export function earlyBirdRuleState(id: string): string {
  return psql(`SELECT is_active::text || '|' || (deleted_at IS NOT NULL)::text
               FROM listing_early_bird_rule WHERE id = '${id}';`);
}
