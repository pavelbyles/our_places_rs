import { test, expect } from '../fixtures/auth.fixture.js';
import { createListingCopy, psql } from '../fixtures/bookings-data.js';
import { earlyBirdRuleState, jamaicaDate, seedEarlyBirdRule } from '../fixtures/early-bird.js';

// #146: early-bird rules on the pricing page. Each test uses its own listing
// copy, so parallel runs and the seeded villa's prices aren't affected.

const ruleFor = (listingId: string, leadDays: number) =>
  psql(`SELECT id FROM listing_early_bird_rule
        WHERE listing_id = '${listingId}' AND lead_days = ${leadDays} AND deleted_at IS NULL;`);

test.describe('Admin Portal - Early-bird discounts', () => {
  test('adds a rule and refuses an invalid one', async ({ authenticatedAdminPage: page }) => {
    const copy = createListingCopy();
    await page.goto(`/admin/listings/${copy.id}/pricing`);
    const section = page.locator('#early-bird-rules-container');
    await expect(section).toBeVisible();
    await expect(page.locator('#early-bird-rule-count')).toHaveText('0/20');

    const add = page.locator('#early-bird-add');
    await add.locator('select[name="kind"]').selectOption('lead_time');
    await add.locator('input[name="percent"]').fill('12.5');
    await add.locator('input[name="lead_days"]').fill('45');
    await add.getByRole('button', { name: 'Add rule' }).click();

    await expect(page.locator('#early-bird-rule-count')).toHaveText('1/20');
    await expect(section.locator('tr', { hasText: 'Book 45+ days ahead' })).toContainText('12.5%');
    await expect.poll(() => ruleFor(copy.id, 45)).not.toBe('');

    // A window that ends before it starts is refused by listing_api.
    await add.locator('select[name="kind"]').selectOption('booking_deadline');
    await add.locator('input[name="percent"]').fill('10');
    await add.locator('input[name="book_by"]').fill(jamaicaDate(10));
    await add.locator('input[name="window_start"]').fill(jamaicaDate(90));
    await add.locator('input[name="window_end"]').fill(jamaicaDate(80));
    await add.getByRole('button', { name: 'Add rule' }).click();
    await expect(page.locator('#early-bird-add-error')).toBeVisible();
    await expect(page.locator('#early-bird-rule-count')).toHaveText('1/20');
    // What was typed stays for the host to fix.
    await expect(page.locator('#early-bird-add input[name="percent"]')).toHaveValue('10');
  });

  test('pauses, resumes and removes a rule', async ({ authenticatedAdminPage: page }) => {
    const copy = createListingCopy();
    const id = seedEarlyBirdRule(copy.id, { kind: 'lead_time', leadDays: 60, percent: 10 });
    await page.goto(`/admin/listings/${copy.id}/pricing`);
    const row = page.locator(`#early-bird-rule-${id}`);
    await expect(row).toContainText('Active');

    await row.getByRole('button', { name: 'Pause' }).click();
    await expect(row).toContainText('Paused');
    await expect.poll(() => earlyBirdRuleState(id)).toBe('false|false');

    await row.getByRole('button', { name: 'Resume' }).click();
    await expect(row).toContainText('Active');
    await expect.poll(() => earlyBirdRuleState(id)).toBe('true|false');

    page.once('dialog', (dialog) => dialog.accept());
    await row.getByRole('button', { name: 'Remove' }).click();
    await expect(row).toHaveCount(0);
    await expect(page.locator('#early-bird-rule-count')).toHaveText('0/20');
    await expect.poll(() => earlyBirdRuleState(id)).toMatch(/\|true$/);
  });

  test('the listing form links to the section', async ({ authenticatedAdminPage: page }) => {
    const copy = createListingCopy();
    await page.goto(`/admin/listings/${copy.id}/edit`);
    await page.getByRole('link', { name: 'pricing page' }).click();
    await expect(page).toHaveURL(new RegExp(`/admin/listings/${copy.id}/pricing#early-bird-rules$`));
    await expect(page.locator('#early-bird-rules-container')).toBeVisible();
  });
});
