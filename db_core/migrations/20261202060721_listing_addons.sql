-- Add-on services catalogue, listing add-ons, booking add-on snapshots, and reservation change add-on support (#104).

-- 1. Enums
CREATE TYPE addon_pricing_unit AS ENUM (
    'per_stay',
    'per_night',
    'per_person',
    'per_person_per_night',
    'per_trip',
    'quote_on_request'
);

CREATE TYPE addon_date_mode AS ENUM (
    'none',
    'optional',
    'required'
);

-- 2. Admin-managed add-on catalogue
CREATE TABLE addon_catalogue (
    id                   UUID PRIMARY KEY DEFAULT uuidv7(),
    slug                 TEXT UNIQUE NOT NULL,
    name                 TEXT NOT NULL,
    description          TEXT NOT NULL DEFAULT '',
    default_pricing_unit addon_pricing_unit NOT NULL,
    default_is_taxable   BOOLEAN NOT NULL DEFAULT true,
    is_active            BOOLEAN NOT NULL DEFAULT true,
    sort_order           INT NOT NULL DEFAULT 0,
    created_at           TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at           TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

INSERT INTO addon_catalogue (slug, name, description, default_pricing_unit, default_is_taxable, sort_order)
VALUES
    ('airport_transfer', 'Airport Transfer', 'Private airport pickup and drop-off service.', 'per_trip', true, 1),
    ('private_chef', 'Private Chef', 'Dedicated private chef preparing custom meals at the property.', 'quote_on_request', true, 2),
    ('excursions', 'Guided Excursions', 'Curated local tours, boat charters, and island excursions.', 'quote_on_request', true, 3),
    ('grocery_pre_stocking', 'Grocery Pre-Stocking', 'Pre-arrival pantry and beverage stocking to your list.', 'per_stay', true, 4),
    ('extra_housekeeping', 'Extra Housekeeping', 'Additional mid-stay cleaning and linen refresh.', 'per_trip', true, 5);

-- 3. Host-configured listing add-ons
CREATE TABLE listing_addon (
    id           UUID PRIMARY KEY DEFAULT uuidv7(),
    listing_id   UUID NOT NULL REFERENCES listing(id) ON DELETE CASCADE,
    catalogue_id UUID REFERENCES addon_catalogue(id) ON DELETE RESTRICT,
    name         TEXT NOT NULL,
    description  TEXT NOT NULL DEFAULT '',
    pricing_unit addon_pricing_unit NOT NULL,
    unit_price   NUMERIC(12,2),
    is_taxable   BOOLEAN NOT NULL,
    min_quantity INT NOT NULL DEFAULT 1,
    max_quantity INT NOT NULL DEFAULT 10,
    date_mode    addon_date_mode NOT NULL DEFAULT 'none',
    note_prompt  TEXT,
    is_active    BOOLEAN NOT NULL DEFAULT true,
    sort_order   INT NOT NULL DEFAULT 0,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT chk_listing_addon_price CHECK (
        (pricing_unit = 'quote_on_request' AND unit_price IS NULL)
        OR (pricing_unit <> 'quote_on_request' AND unit_price IS NOT NULL AND unit_price >= 0)
    ),
    CONSTRAINT chk_listing_addon_quantity CHECK (
        min_quantity >= 1 AND max_quantity >= min_quantity
    )
);

CREATE UNIQUE INDEX uq_listing_addon_catalogue
    ON listing_addon (listing_id, catalogue_id)
    WHERE catalogue_id IS NOT NULL;

CREATE INDEX idx_listing_addon_listing_active
    ON listing_addon (listing_id, is_active, sort_order);

-- 4. Immutable booking add-on snapshots
CREATE TABLE booking_addon (
    id                 UUID PRIMARY KEY DEFAULT uuidv7(),
    booking_id         UUID NOT NULL REFERENCES booking(id) ON DELETE CASCADE,
    listing_addon_id   UUID REFERENCES listing_addon(id) ON DELETE RESTRICT,
    catalogue_id       UUID REFERENCES addon_catalogue(id) ON DELETE RESTRICT,
    name               TEXT NOT NULL,
    pricing_unit       addon_pricing_unit NOT NULL,
    unit_price_listing NUMERIC(12,2) NOT NULL CHECK (unit_price_listing >= 0),
    unit_price_payment NUMERIC(12,2) NOT NULL CHECK (unit_price_payment >= 0),
    quantity           INT NOT NULL CHECK (quantity >= 1),
    nights             INT NOT NULL CHECK (nights >= 0),
    guests             INT NOT NULL CHECK (guests >= 1),
    service_date       DATE,
    guest_note         TEXT,
    is_taxable         BOOLEAN NOT NULL,
    line_subtotal      NUMERIC(12,2) NOT NULL CHECK (line_subtotal >= 0),
    line_tax           NUMERIC(12,2) NOT NULL CHECK (line_tax >= 0),
    created_at         TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX idx_booking_addon_booking_id
    ON booking_addon (booking_id);

-- 5. Snapshot and delta columns on existing tables
ALTER TABLE booking
    ADD COLUMN addons_subtotal NUMERIC(12,2) NOT NULL DEFAULT 0 CHECK (addons_subtotal >= 0),
    ADD COLUMN taxable_addons_subtotal NUMERIC(12,2) NOT NULL DEFAULT 0 CHECK (taxable_addons_subtotal >= 0);

ALTER TABLE booking_history
    ADD COLUMN addons_snapshot JSONB NOT NULL DEFAULT '[]'::jsonb,
    ADD COLUMN addons_subtotal NUMERIC(12,2) NOT NULL DEFAULT 0;

ALTER TABLE booking_request
    ADD COLUMN requested_addons JSONB NOT NULL DEFAULT '[]'::jsonb;

ALTER TABLE reservation_change_request
    ADD COLUMN addons_delta JSONB NOT NULL DEFAULT '[]'::jsonb,
    ADD COLUMN requires_host_quote BOOLEAN NOT NULL DEFAULT false,
    ADD COLUMN quote_expires_at TIMESTAMPTZ;

-- 6. Recreate reservation change active partial indexes with new quote states
DROP INDEX IF EXISTS uq_reservation_change_pending;
DROP INDEX IF EXISTS idx_reservation_change_status_expiry;

CREATE UNIQUE INDEX uq_reservation_change_pending
    ON reservation_change_request (booking_id)
    WHERE status IN ('pending', 'pending_host_quote', 'quoted_pending_guest');

CREATE INDEX idx_reservation_change_status_expiry
    ON reservation_change_request (status, expires_at_date)
    WHERE status IN ('pending', 'pending_host_quote', 'quoted_pending_guest');
