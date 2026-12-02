import * as crypto from 'node:crypto';
import { test, expect } from '../fixtures/auth.fixture.js';
import { createHost, loginAdminAs } from '../fixtures/admin-data.js';
import { createListingCopy, psql } from '../fixtures/bookings-data.js';

const NEW_ONLY = { tag: '@new-only' };
const uniqueSlug = () => `e2e-addon-${crypto.randomUUID().slice(0, 8)}`;

test.describe('Admin & Host Portal - Add-on Services (#104)', () => {
  test('admin creates, toggles, and persists global add-on catalogue types', NEW_ONLY, async ({
    authenticatedAdminPage: page,
  }) => {
    const slug = uniqueSlug();
    await page.goto('/admin/addon-catalogue');
    await expect(page.locator('#addon-catalogue-table')).toBeVisible();

    await page.locator('#catalogue-slug').fill(slug);
    await page.locator('#catalogue-name').fill('E2E Sunset Catamaran');
    await page.locator('#catalogue-default-unit').selectOption('per_person');
    await page.locator('#catalogue-description').fill('Private catamaran sail at dusk');
    await page.locator('#catalogue-sort-order').fill('99');
    await page.locator('#create-catalogue-submit').click();

    const row = page.locator(`tr[data-catalogue-slug="${slug}"]`);
    await expect(row).toBeVisible();
    await expect(row).toContainText('E2E Sunset Catamaran');
    await expect(row).toHaveAttribute('data-catalogue-active', 'true');

    await row.getByRole('button', { name: 'Deactivate' }).click();
    await expect(row).toHaveAttribute('data-catalogue-active', 'false');

    await row.getByRole('button', { name: 'Activate' }).click();
    await expect(row).toHaveAttribute('data-catalogue-active', 'true');

    expect(psql(`SELECT is_active FROM addon_catalogue WHERE slug = '${slug}';`)).toBe('t');
  });

  test('host enables a catalogue add-on (inherited taxable) and creates a custom quote_on_request add-on', NEW_ONLY, async ({
    page,
  }) => {
    const host = createHost();
    const listing = createListingCopy();
    psql(`UPDATE listing SET user_id = '${host.id}' WHERE id = '${listing.id}';`);

    await loginAdminAs(page, host);
    await page.goto(`/admin/listings/${listing.id}/edit`);
    await expect(page.locator('#listing-addons-panel')).toBeVisible();

    const enableForm = page.locator('#enable-catalogue-addon-airport_transfer');
    await expect(enableForm).toBeVisible();
    await expect(enableForm.locator('[data-inherited-taxable]')).toContainText('inherited from catalogue');
    await enableForm.locator('input[name="unit_price"]').fill('85.00');
    await enableForm.getByRole('button', { name: 'Enable on listing' }).click();

    await expect(page.locator('#listing-addons-panel')).toContainText('Airport Transfer');
    await expect(page.locator('#listing-addons-panel')).toContainText('85.00');

    await page.locator('#custom-addon-name').fill('Custom Sommelier Tasting');
    await page.locator('#custom-addon-pricing-unit').selectOption('quote_on_request');
    await page.locator('#custom-addon-description').fill('Tailored cellar pairing');
    await page.locator('#create-custom-addon-submit').click();

    await expect(page.locator('#listing-addons-panel')).toContainText('Custom Sommelier Tasting');
    const count = psql(`SELECT count(*) FROM listing_addon WHERE listing_id = '${listing.id}';`);
    expect(count).toBe('2');
  });
});
