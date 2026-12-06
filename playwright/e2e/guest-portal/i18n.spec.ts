import { randomInt } from 'node:crypto';
import { test, expect } from '../fixtures/base.fixture.js';
import { createGuest, loginGuest } from '../fixtures/bookings-data.js';
import { KNOWN_LISTINGS } from '../fixtures/test-data.js';

/**
 * Spec 108: the guest portal in English, Spanish and French. Every page
 * lives under /{locale}; unprefixed URLs redirect to the guest's language.
 */
const LOCALES = ['en', 'es', 'fr'] as const;
const villa = KNOWN_LISTINGS.courtyardStudio;

/** Message ids leak as `prefix_words`; Fluent placeables as `{ $x }`. */
const LEAKED_KEY =
  /\b(?:shell|card|detail|checkout|title|client|cal|booking|bookings|change|documents|policy|policies|requests|enquiry|enquiries|profile|auth|register|reviews|messages|listings|error|promo|refusal|money|site|locale)_[a-z0-9_]+\b/;

/** A random 5-night stay far enough ahead to be free of other bookings. */
function freeStay(): { checkIn: string; checkOut: string } {
  const start = new Date(Date.UTC(2039, 0, 1 + randomInt(1000)));
  const end = new Date(start.getTime() + 5 * 86_400_000);
  return { checkIn: start.toISOString().slice(0, 10), checkOut: end.toISOString().slice(0, 10) };
}

test.describe('Guest Portal - Languages (spec 108)', () => {
  for (const locale of LOCALES) {
    test(`/${locale} pages render in ${locale} with no leaked keys or bare $`, async ({ page }) => {
      for (const path of ['', '/listings', `/listings/${villa.slug}`, '/about', '/terms', '/login', '/register']) {
        const url = `/${locale}${path}`;
        const resp = await page.goto(url);
        expect(resp?.status(), url).toBe(200);
        await expect(page.locator('html'), url).toHaveAttribute('lang', locale);
        const text = await page.locator('body').innerText();
        expect(text, `${url}: Fluent placeable`).not.toContain('{ $');
        expect(text.match(LEAKED_KEY)?.[0], `${url}: message key`).toBeUndefined();
        // Money always names its currency (US$, J$, $US): never a bare "$".
        expect(text.match(/(?<![A-Za-z])\$(?![A-Za-z])/)?.[0], `${url}: bare $`).toBeUndefined();
      }
    });
  }

  test('an unprefixed URL follows the browser language', async ({ browser }) => {
    // The context's locale sets the browser's Accept-Language.
    const context = await browser.newContext({ locale: 'fr-CA' });
    const page = await context.newPage();
    await page.goto('/listings?guests=2');
    await expect(page).toHaveURL(/\/fr\/listings\?guests=2$/);
    await expect(page.locator('html')).toHaveAttribute('lang', 'fr');
    await context.close();
  });

  test('the switcher keeps the page and its query, and is remembered', async ({ page }) => {
    await page.goto('/en/listings?guests=2');
    await page.locator('#language-switcher summary').click();
    await page.locator('#language-switcher button[lang="es"]').click();
    await expect(page).toHaveURL(/\/es\/listings\?guests=2$/);
    await expect(page.locator('html')).toHaveAttribute('lang', 'es');
    // The choice is remembered for unprefixed links.
    await page.goto('/about');
    await expect(page).toHaveURL(/\/es\/about$/);
  });

  test('a signed-in guest is offered their saved language until they dismiss it', async ({ page }) => {
    const guest = createGuest();
    await loginGuest(page, guest);
    // The switch is a same-origin POST (the browser context's cookies).
    await page.goto('/en');
    await page.locator('#language-switcher summary').click();
    await page.locator('#language-switcher button[lang="fr"]').click();
    await expect(page).toHaveURL(/\/fr$/);
    await expect(page.locator('#locale-offer')).toHaveCount(0);

    await page.goto('/en/about');
    const offer = page.locator('#locale-offer');
    await expect(offer).toHaveAttribute('lang', 'fr');
    await expect(offer).toContainText('Voir cette page en français');
    await offer.getByRole('button', { name: 'Ignorer' }).click();
    await expect(page).toHaveURL(/\/en\/about$/);
    await expect(page.locator('#locale-offer')).toHaveCount(0);
    await page.reload();
    await expect(page.locator('#locale-offer')).toHaveCount(0);
  });

  test('signed-out guests never see the offer', async ({ page }) => {
    await page.goto('/en');
    await page.locator('#language-switcher summary').click();
    await page.locator('#language-switcher button[lang="es"]').click();
    await expect(page).toHaveURL(/\/es$/);
    await page.goto('/en/about');
    await expect(page.locator('#locale-offer')).toHaveCount(0);
  });

  test('a French checkout charges the same amount as the English one', async ({ page }) => {
    const guest = createGuest();
    await loginGuest(page, guest);
    const { checkIn, checkOut } = freeStay();
    const query = `check_in=${checkIn}&check_out=${checkOut}&guests=2&currency=USD`;
    const digits = (s: string) => s.replace(/\D/g, '');

    await page.goto(`/en/checkout/${villa.slug}?${query}`);
    const en = (await page.locator('#breakdown-total').innerText()).trim();
    await page.goto(`/fr/checkout/${villa.slug}?${query}`);
    const fr = (await page.locator('#breakdown-total').innerText()).trim();

    expect(en).toMatch(/^US\$[\d,]+\.\d{2}$/);
    expect(fr).toMatch(/\$US$/);
    expect(digits(fr)).toBe(digits(en));
  });

  test('the French calendar names its months in French', async ({ page }) => {
    await page.goto(`/fr/listings/${villa.slug}`);
    const caption = page.locator('caption').first();
    await expect(caption).toHaveText(
      /^(janvier|février|mars|avril|mai|juin|juillet|août|septembre|octobre|novembre|décembre) \d{4}$/,
    );
  });

  test('registering under /es continues in Spanish', async ({ page }) => {
    const email = `e2e.es.${randomInt(1e9)}@example.com`;
    await page.goto('/es/register');
    await page.locator('#reg-first-name').fill('Lucía');
    await page.locator('#reg-last-name').fill('E2E');
    await page.locator('#reg-email').fill(email);
    await page.locator('#reg-password').fill('Sup3r-secret-pass!');
    await page.locator('#btn-guest-reg').click();
    await expect(page).toHaveURL(/\/es\/verify\?/);
    await expect(page.locator('html')).toHaveAttribute('lang', 'es');
  });

  test('another site cannot switch the language', async ({ page }) => {
    await loginGuest(page, createGuest());
    const res = await page.request.post('/language/fr', {
      form: { next: '/en' },
      headers: { Origin: 'https://evil.example', 'Sec-Fetch-Site': 'cross-site' },
      maxRedirects: 0,
    });
    expect(res.status()).toBe(403);
    await page.goto('/about');
    await expect(page).toHaveURL(/\/en\/about$/);
  });
});
