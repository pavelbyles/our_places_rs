import { test, expect } from '../fixtures/base.fixture.js';

test.describe('Guest Portal - Home Page', () => {
  test('should render the hero section and luxury branding', async ({ page }) => {
    await page.goto('/');
    await expect(page).toHaveTitle(/Our Places/i);

    const heroHeading = page.locator('h1');
    await expect(heroHeading).toBeVisible();
    await expect(heroHeading).toContainText("Jamaica's Finest Escapes");
    await expect(page.locator('a[href="/en/listings"]').first()).toBeVisible();
  });

  // The search button stays inside the bar on one line, in the longest
  // longest labels too (Spanish, French), from tablet to wide desktop.
  for (const locale of ['en', 'es', 'fr']) {
    for (const width of [768, 1024, 1280, 1440, 1920]) {
      test(`the search button fits the bar (${locale}, ${width}px)`, async ({ page }) => {
        await page.setViewportSize({ width, height: 900 });
        await page.goto(`/${locale}`);
        const form = page.getByRole('search');
        const button = form.locator('button[type="submit"]');
        const bar = await form.boundingBox();
        const box = await button.boundingBox();
        expect(bar && box, 'both rendered').toBeTruthy();
        if (!bar || !box) return;
        expect(box.x).toBeGreaterThanOrEqual(bar.x);
        expect(box.x + box.width).toBeLessThanOrEqual(bar.x + bar.width + 0.5);
        expect(box.y + box.height).toBeLessThanOrEqual(bar.y + bar.height + 0.5);
        const wraps = await button.evaluate((el) => el.scrollHeight > el.clientHeight + 1 || el.scrollWidth > el.clientWidth + 1);
        expect(wraps, 'label overflows its button').toBe(false);
      });
    }
  }
});
