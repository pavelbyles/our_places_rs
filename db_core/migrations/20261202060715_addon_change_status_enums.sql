-- Add quote-based reservation change status variants before referencing them in partial indexes.
ALTER TYPE reservation_change_status ADD VALUE IF NOT EXISTS 'pending_host_quote';
ALTER TYPE reservation_change_status ADD VALUE IF NOT EXISTS 'quoted_pending_guest';
