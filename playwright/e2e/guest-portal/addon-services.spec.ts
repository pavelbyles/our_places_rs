import * as crypto from 'node:crypto';
import { test, expect } from '../fixtures/base.fixture.js';
import { createBooking, createGuest, createListingCopy, loginGuest, psql } from '../fixtures/bookings-data.js';
import { farStay, hostPage, listingInMode, requestStatus } from '../fixtures/requests-data.js';
import { TEST_USERS } from '../fixtures/test-data.js';

const NEW_ONLY = { tag: '@new-only' };

const addDays = (iso: string, n: number) =>
  new Date(Date.parse(`${iso}T00:00:00Z`) + n * 86_400_000).toISOString().slice(0, 10);

function insertListingAddon(opts: {
  listingId: string;
  name: string;
  pricingUnit: 'per_stay' | 'per_night' | 'per_person' | 'per_person_per_night' | 'per_trip' | 'quote_on_request';
  unitPrice: string | null;
  isTaxable?: boolean;
  dateMode?: 'none' | 'optional' | 'required';
}): string {
  const id = crypto.randomUUID();
  const priceSql = opts.unitPrice === null ? 'NULL' : `'${opts.unitPrice}'`;
  psql(`
    INSERT INTO listing_addon (
      id, listing_id, catalogue_id, name, description, pricing_unit, unit_price,
      is_taxable, min_quantity, max_quantity, date_mode, is_active, sort_order
    ) VALUES (
      '${id}', '${opts.listingId}', NULL, '${opts.name}', 'E2E service',
      '${opts.pricingUnit}'::addon_pricing_unit, ${priceSql},
      ${opts.isTaxable ?? true}, 1, 5, '${opts.dateMode ?? 'none'}'::addon_date_mode, true, 1
    );
  `);
  return id;
}

test.describe('Guest Portal - Add-on Services (#104)', () => {
  test('listing detail shows add-ons and checkout prices fixed add-ons into the hold', NEW_ONLY, async ({
    page,
  }) => {
    const villa = listingInMode('instant');
    const stay = farStay();
    const addonId = insertListingAddon({
      listingId: villa.id,
      name: 'E2E Airport Transfer',
      pricingUnit: 'per_trip',
      unitPrice: '100.00',
      isTaxable: true,
    });
    const guest = createGuest();
    await loginGuest(page, guest);

    await page.goto(`/listings/${villa.slug}?check_in=${stay.checkIn}&check_out=${stay.checkOut}&guests=2`);
    await expect(page.getByTestId('services-addons')).toContainText('E2E Airport Transfer');
    await expect(page.locator('#available-addons')).toHaveCount(0);

    await page.goto(`/checkout/${villa.slug}?check_in=${stay.checkIn}&check_out=${stay.checkOut}&guests=2`);
    await expect(page.locator('#checkout-addons-selector')).toContainText('E2E Airport Transfer');
    const baseTotal = await page.locator('#breakdown-total').innerText();

    await page.locator(`#addon-select-${addonId}`).check();
    await expect(page.locator('#breakdown-addons-subtotal')).toContainText('100.00', { timeout: 10_000 });
    await expect(page.locator('#breakdown-total')).not.toHaveText(baseTotal);

    await page.locator('#guest-phone').fill(TEST_USERS.guest.phone);
    await page.locator('#checkout-submit-btn').click();
    await expect(page).toHaveURL(/\/bookings\?new_booking=true$/);

    const storedAddons = psql(
      `SELECT count(*) FROM booking_addon ba JOIN booking b ON b.id = ba.booking_id WHERE b.guest_id = '${guest.id}';`,
    );
    expect(storedAddons).toBe('1');
  });

  test('quote_on_request add-on on an Instant listing routes to Request-to-Book and host quotes per line', NEW_ONLY, async ({
    page,
    browser,
  }) => {
    const villa = listingInMode('instant');
    const stay = farStay();
    const addonId = insertListingAddon({
      listingId: villa.id,
      name: 'E2E Private Chef',
      pricingUnit: 'quote_on_request',
      unitPrice: null,
      isTaxable: true,
    });
    const guest = createGuest();
    await loginGuest(page, guest);

    await page.goto(`/checkout/${villa.slug}?check_in=${stay.checkIn}&check_out=${stay.checkOut}&guests=2`);
    await expect(page.locator('#checkout-submit-btn')).toBeVisible();

    await page.locator(`#addon-select-${addonId}`).check();
    await expect(page.locator('#checkout-addon-quote-notice')).toBeVisible({ timeout: 10_000 });
    await expect(page.locator('#checkout-request-btn')).toBeVisible();

    await page.locator('#checkout-request-btn').click();
    await page.waitForURL(/\/requests\/[0-9a-f-]{36}$/);
    const requestId = page.url().split('/').pop() ?? '';
    expect(requestStatus(requestId)).toBe('open');
    await expect(page.locator('#request-addons')).toContainText('E2E Private Chef');

    const host = await hostPage(browser, villa.host);
    await host.goto(`/admin/requests/${requestId}`);
    await expect(host.locator('#quote-requested-addons')).toContainText('E2E Private Chef');
    await host.locator('#quote-stay-price').fill('1950');
    await host.locator(`input[name="addon_price:${addonId}"]`).fill('250.00');
    await host.locator('#quote-terms').fill('Chef menu confirmed.');
    await host.locator('#quote-send').click();
    await expect(host.locator('#request-notice')).toContainText('Quote sent');
    await host.context().close();

    await page.goto(`/requests/${requestId}`);
    await expect(page.locator('#request-addons')).toContainText('250.00');
    await page.locator('#request-accept-quote').click();
    await expect(page).toHaveURL(/\/bookings\?new_booking=true$/);

    const convertedAddons = psql(
      `SELECT ba.line_subtotal FROM booking_addon ba JOIN booking b ON b.id = ba.booking_id WHERE b.guest_id = '${guest.id}' ORDER BY ba.created_at DESC LIMIT 1;`,
    );
    expect(convertedAddons).toBe('250.00');
  });

  test('post-booking add-on change and cancellation preview show itemized add-ons', NEW_ONLY, async ({
    page,
    request,
  }) => {
    const guest = createGuest();
    const listing = createListingCopy();
    const booking = await createBooking(request, guest.id, { confirmed: true, listingId: listing.id });
    const listingId = listing.id;
    const extraAddonId = insertListingAddon({
      listingId,
      name: `E2E Grocery ${crypto.randomUUID().slice(0, 6)}`,
      pricingUnit: 'per_stay',
      unitPrice: '75.00',
      isTaxable: true,
    });
    const existingAddonId = insertListingAddon({
      listingId,
      name: `E2E Housekeeping ${crypto.randomUUID().slice(0, 6)}`,
      pricingUnit: 'per_stay',
      unitPrice: '60.00',
      isTaxable: true,
    });
    psql(`
      INSERT INTO booking_addon (
        booking_id, listing_addon_id, name, pricing_unit, unit_price_listing, unit_price_payment,
        quantity, nights, guests, is_taxable, line_subtotal, line_tax
      ) VALUES (
        '${booking.id}', '${existingAddonId}', 'E2E Housekeeping', 'per_stay'::addon_pricing_unit,
        60.00, 60.00, 1, 2, 2, true, 60.00, 9.00
      );
      UPDATE booking
      SET addons_subtotal = 60.00,
          taxable_addons_subtotal = 60.00,
          tax_value = COALESCE(tax_value, 0) + 9.00,
          total_price = total_price + 69.00
      WHERE id = '${booking.id}';
    `);

    await loginGuest(page, guest);

    await page.goto('/bookings');
    await page.locator(`#btn-cancel-${booking.id}`).click();
    await expect(page.locator('#cancel-addons-refund')).toBeVisible({ timeout: 10_000 });
    await expect(page.locator('#cancel-addon-refund-lines')).toContainText('E2E Housekeeping');

    await page.goto(`/bookings/${booking.id}/change-dates`);
    await expect(page.locator('#change-existing-addons')).toContainText('E2E Housekeeping');
    await expect(page.locator('#change-add-addons')).toContainText('E2E Grocery');
    await page.locator(`#change-addon-select-${extraAddonId}`).check();
    await page.locator('#new-check-in').fill(booking.checkIn);
    await page.locator('#new-check-out').fill(addDays(booking.checkOut, 1));
    await page.locator('#btn-preview-change-quote').click();
    await expect(page.locator('#change-quote-preview')).toBeVisible({ timeout: 10_000 });
    await page.locator('#btn-submit-date-change').click();
    await expect(page).toHaveURL(/\/bookings$/, { timeout: 10_000 });
  });
});
