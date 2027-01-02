import { test, expect } from '../fixtures/base.fixture.js';
import { TEST_USERS } from '../fixtures/test-data.js';
import { createGuest, createListingCopy, loginGuest, psql } from '../fixtures/bookings-data.js';
import { jamaicaDate, seedEarlyBirdRule } from '../fixtures/early-bird.js';

// #146: early-bird discounts as guests see them. Rules go on a listing copy
// so the seeded villa's prices stay unchanged for other specs. All dates are
// relative to today in Jamaica.

const plusDays = (date: string, days: number) =>
  new Date(Date.parse(`${date}T00:00:00Z`) + days * 86_400_000).toISOString().slice(0, 10);

/** A copy with a 30-day lead-time rule (10%) and a deadline rule (15%) for nights 300–330 days out. */
function listingWithRules() {
  const copy = createListingCopy();
  seedEarlyBirdRule(copy.id, { kind: 'lead_time', leadDays: 30, percent: 10 });
  seedEarlyBirdRule(copy.id, {
    kind: 'booking_deadline',
    bookBy: jamaicaDate(20),
    windowStart: jamaicaDate(300),
    windowEnd: jamaicaDate(330),
    percent: 15,
  });
  return copy;
}

test.describe('Guest Portal - Early-bird discounts', () => {
  test('the listing page lists the offers in the guest language', async ({ page }) => {
    const copy = listingWithRules();

    await page.goto(`/en/listings/${copy.slug}`);
    const notes = page.locator('#early-bird-notes li');
    await expect(notes).toHaveCount(2);
    await expect(notes.nth(0)).toContainText('Book 30+ days ahead: 10% off');
    await expect(notes.nth(1)).toContainText('Book by');
    await expect(notes.nth(1)).toContainText('15% off nights');

    await page.goto(`/fr/listings/${copy.slug}`);
    await expect(notes.nth(0)).toContainText("Réservez 30 jours ou plus à l'avance");
    await expect(notes.nth(0)).toContainText('10');
    await expect(notes.nth(1)).toContainText('Réservez avant le');
  });

  test('a dated quote shows the discount and checkout holds the same total', async ({ page }) => {
    const copy = listingWithRules();
    const guest = createGuest();
    await loginGuest(page, guest);

    // Too soon for either rule: no early-bird line.
    const soon = jamaicaDate(5);
    await page.goto(`/listings/${copy.slug}?check_in=${soon}&check_out=${plusDays(soon, 3)}&guests=2`);
    await expect(page.locator('#breakdown-total')).toBeVisible();
    await expect(page.locator('#breakdown-early-bird')).toHaveCount(0);

    const checkIn = jamaicaDate(60);
    const stay = `check_in=${checkIn}&check_out=${plusDays(checkIn, 4)}&guests=2`;
    await page.goto(`/listings/${copy.slug}?${stay}`);
    await expect(page.locator('#breakdown-early-bird')).toBeVisible();
    await expect(page.getByText('Early-bird discount (10%)')).toBeVisible();
    const listingTotal = await page.locator('#breakdown-total').innerText();

    await page.goto(`/checkout/${copy.slug}?${stay}`);
    await expect(page.locator('#breakdown-early-bird')).toBeVisible();
    await expect(page.locator('#breakdown-total')).toHaveText(listingTotal);

    await page.locator('#guest-phone').fill(TEST_USERS.guest.phone);
    await page.locator('#checkout-submit-btn').click();
    await expect(page).toHaveURL(/\/bookings\?new_booking=true$/);
    const [total, discount, percent] = psql(
      `SELECT total_price, early_bird_discount, early_bird_terms->>'percent' FROM booking
       WHERE guest_id = '${guest.id}' ORDER BY created_at DESC LIMIT 1;`,
    ).split('|');
    expect(listingTotal.replaceAll(',', '')).toContain(total);
    expect(Number(discount)).toBeGreaterThan(0);
    expect(Number(percent)).toBe(10);
  });

  test('only a dated search shows the badge, and the from price is the same', async ({ page }) => {
    const copy = listingWithRules();
    const card = page.locator(`#listing-card-${copy.slug}`);
    const fromPrice = card.locator('p.mt-2');

    await page.goto(`/en/listings?q=${encodeURIComponent(copy.name)}`);
    await expect(card).toBeVisible();
    await expect(card.locator('[data-early-bird-badge]')).toHaveCount(0);
    const undatedFrom = await fromPrice.innerText();

    const checkIn = jamaicaDate(60);
    await page.goto(
      `/en/listings?q=${encodeURIComponent(copy.name)}&check_in=${checkIn}&check_out=${plusDays(checkIn, 4)}&guests=2`,
    );
    await expect(card.locator('[data-stay-total]')).toBeVisible();
    await expect(card.locator('[data-early-bird-badge]')).toHaveText('Early bird −10%');
    await expect(fromPrice).toHaveText(undatedFrom);
  });
});
