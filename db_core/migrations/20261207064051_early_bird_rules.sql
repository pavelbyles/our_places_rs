-- Early-bird discounts (#146).
--
-- * Hosts set rules per listing: lead time (booked N+ days ahead) or booking
--   deadline (booked by a date, for nights in a window). Rules are paused with
--   `is_active` and soft-deleted with `deleted_at`.
-- * A booking keeps an immutable copy of the applied rule's terms and the
--   amount, so later rule edits can't reprice it.
-- * Existing rows only get defaults: no rule, discount 0. No backfill.
-- * Expired holds are now flipped by `expire_stale_pending_holds()`, which writes
--   the same history row as the Rust writer, add-ons and early bird included.

-- 0. Take every lock up front, in the promo migration's order.
SET LOCAL lock_timeout = '5s';
LOCK TABLE listing, booking, booking_history, host_payout_ledger, tax_document
    IN ACCESS EXCLUSIVE MODE;

-- 1. Rules. `kind` is TEXT + CHECK rather than a PG enum: two values, never
--    extended in SQL, and no enum type for the sqlx macros to map.
CREATE TABLE listing_early_bird_rule (
    id            UUID PRIMARY KEY DEFAULT uuidv7(),
    listing_id    UUID NOT NULL REFERENCES listing(id) ON DELETE CASCADE,
    kind          TEXT NOT NULL CHECK (kind IN ('lead_time', 'booking_deadline')),
    percent       NUMERIC NOT NULL
                  CHECK (percent > 0 AND percent < 100 AND scale(percent) <= 2),
    lead_days     INTEGER CHECK (lead_days BETWEEN 1 AND 1095),
    book_by       DATE,
    window_start  DATE,
    window_end    DATE,
    is_active     BOOLEAN NOT NULL DEFAULT true,
    deleted_at    TIMESTAMPTZ,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT listing_early_bird_rule_kind_fields CHECK (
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
    FOR EACH ROW EXECUTE FUNCTION update_updated_at_column();

-- 2. The booking's copy. RESTRICT: a rule a booking used can only be
--    soft-deleted, so the listing can't be hard-deleted under it.
ALTER TABLE booking
    ADD COLUMN early_bird_rule_id  UUID REFERENCES listing_early_bird_rule(id) ON DELETE RESTRICT,
    ADD COLUMN early_bird_terms    JSONB,
    ADD COLUMN early_bird_discount NUMERIC(10,2) NOT NULL DEFAULT 0
        CHECK (early_bird_discount >= 0),
    ADD CONSTRAINT booking_early_bird_consistent
        CHECK ((early_bird_terms IS NULL) = (early_bird_rule_id IS NULL)
           AND (early_bird_terms IS NOT NULL OR early_bird_discount = 0)
           AND (early_bird_terms IS NULL
                OR (early_bird_terms->>'rule_id')::uuid = early_bird_rule_id)),
    -- `= 0 OR`: legacy rows may hold discount_value > sub_total_price (the
    -- weekly/monthly percentage was never constrained), which must not abort
    -- ADD CONSTRAINT.
    ADD CONSTRAINT booking_early_bird_within_stay
        CHECK (early_bird_discount = 0
               OR early_bird_discount <= sub_total_price - COALESCE(discount_value, 0));

CREATE INDEX idx_booking_early_bird_rule
    ON booking (early_bird_rule_id) WHERE early_bird_rule_id IS NOT NULL;

-- 3. History, ledger and tax documents.
ALTER TABLE booking_history
    ADD COLUMN early_bird_rule_id  UUID,
    ADD COLUMN early_bird_terms    JSONB,
    ADD COLUMN early_bird_discount NUMERIC(10,2) NOT NULL DEFAULT 0;

ALTER TABLE host_payout_ledger
    ADD COLUMN early_bird_discount_amount NUMERIC(12,2) NOT NULL DEFAULT 0;

ALTER TABLE tax_document
    ADD COLUMN early_bird_percent  NUMERIC(5,2),
    ADD COLUMN early_bird_discount NUMERIC(12,2) NOT NULL DEFAULT 0;

-- 4. Expiring holds. Writes the same columns as
--    db_core::booking::history::record_booking_history. Add-on money is emitted
--    as text, because Rust serializes Decimal as a JSON string; a JSON number
--    would be read back through f64.
CREATE OR REPLACE FUNCTION expire_stale_pending_holds() RETURNS integer
LANGUAGE sql
AS $fn$
    WITH due AS (
        SELECT id FROM booking
        WHERE status = 'pending' AND expires_at <= NOW()
        FOR UPDATE SKIP LOCKED
    ), expired AS (
        UPDATE booking b
        SET status = 'cancelled', updated_at = NOW()
        FROM due
        WHERE b.id = due.id
        RETURNING b.*
    ), written AS (
        INSERT INTO booking_history (
            booking_id, confirmation_code, guest_id, listing_id, status,
            date_from, date_to, currency, daily_rate, number_of_persons, total_days,
            sub_total_price, discount_value, tax_value, fee_breakdown, total_price,
            cancellation_policy, metadata, door_access_code,
            cleaning_fee, damage_deposit, platform_fee, tax_rate, exchange_rate,
            change_reason, changed_by_id,
            promo_code_id, promo_terms, promo_stay_discount, promo_cleaning_discount,
            addons_snapshot, addons_subtotal,
            early_bird_rule_id, early_bird_terms, early_bird_discount,
            created_at
        )
        SELECT
            e.id, e.confirmation_code, e.guest_id, e.listing_id, e.status,
            e.date_from, e.date_to, e.currency, e.daily_rate, e.number_of_persons, e.total_days,
            e.sub_total_price, e.discount_value, e.tax_value, e.fee_breakdown, e.total_price,
            e.cancellation_policy, e.metadata, e.door_access_code,
            e.cleaning_fee, e.damage_deposit, e.platform_fee, e.tax_rate, e.exchange_rate,
            'Hold expired', NULL,
            e.promo_code_id, e.promo_terms, e.promo_stay_discount, e.promo_cleaning_discount,
            COALESCE((
                SELECT jsonb_agg(jsonb_build_object(
                    'id', a.id,
                    'booking_id', a.booking_id,
                    'listing_addon_id', a.listing_addon_id,
                    'catalogue_id', a.catalogue_id,
                    'name', a.name,
                    'pricing_unit', a.pricing_unit::text,
                    'unit_price_listing', a.unit_price_listing::text,
                    'unit_price_payment', a.unit_price_payment::text,
                    'quantity', a.quantity,
                    'nights', a.nights,
                    'guests', a.guests,
                    'service_date', a.service_date,
                    'guest_note', a.guest_note,
                    'is_taxable', a.is_taxable,
                    'line_subtotal', a.line_subtotal::text,
                    'line_tax', a.line_tax::text,
                    'created_at', a.created_at
                ) ORDER BY a.created_at, a.id)
                FROM booking_addon a
                WHERE a.booking_id = e.id
            ), '[]'::jsonb),
            e.addons_subtotal,
            e.early_bird_rule_id, e.early_bird_terms, e.early_bird_discount,
            NOW()
        FROM expired e
        RETURNING 1
    )
    SELECT count(*)::integer FROM written;
$fn$;

-- Housekeeping only: booking_api's `run_sweeps` also releases holds, so they
-- still expire where pg_cron is unavailable. Test databases skip this.
DO $$
BEGIN
    IF current_database() NOT LIKE '%test%' THEN
        BEGIN
            PERFORM cron.unschedule(jobid) FROM cron.job
            WHERE jobname = 'cleanup_stale_pending_holds';

            PERFORM cron.schedule('cleanup_stale_pending_holds', '*/15 * * * *',
                'SELECT expire_stale_pending_holds()');
        EXCEPTION WHEN OTHERS THEN
            RAISE WARNING 'pg_cron unavailable (%); expired holds will be released by booking_api run_sweeps only', SQLERRM;
        END;
    END IF;
END
$$;
