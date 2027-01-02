import { test, expect } from '../fixtures/base.fixture.js';
import { KNOWN_LISTINGS } from '../fixtures/test-data.js';
import { createListingCopy, psql } from '../fixtures/bookings-data.js';

test.describe('Guest Portal - Listing Detail & Dynamic Pricing', () => {
  const targetVilla = KNOWN_LISTINGS.courtyardStudio;

  test('should display live listing details for The Courtyard Studio', async ({ page }) => {
    const response = await page.goto(`/listings/${targetVilla.slug}`);
    expect(response?.status()).toBe(200);

    // Fail if listing not found notice is displayed
    await expect(page.locator('text=Listing Not Found')).not.toBeVisible();

    // 1. Heading and villa title
    const heading = page.locator('h1');
    await expect(heading).toBeVisible();
    await expect(heading).toHaveText(targetVilla.name);

    // 2. Location and pricing badge
    await expect(page.locator('text=New Kingston, Jamaica').first()).toBeVisible();
    await expect(page.locator('#book').getByText('US$650')).toBeVisible();

    // 3. Amenities section
    await expect(page.locator('text=What this place offers')).toBeVisible();

    // 4. Reserve button linking to checkout
    const reserveBtn = page.locator(`a[href="/en/checkout/${targetVilla.slug}"]`).first();
    await expect(reserveBtn).toBeVisible();
    // The hold window is deploy configuration, so only the action is asserted.
    await expect(reserveBtn).toContainText('Reserve');

    // 5. Guest capacity dropdown with single-guest increments (1..=max_guests)
    const guestSelect = page.locator('select[name="guests"]');
    await expect(guestSelect).toBeVisible();
    const guestOptions = await guestSelect.locator('option').allInnerTexts();
    expect(guestOptions).toEqual(['1 Guest', '2 Guests', '3 Guests', '4 Guests']);
  });

  test('should recalculate dynamic price and statutory GCT on date selection', async ({ page }) => {
    const response = await page.goto(`/listings/${targetVilla.slug}`);
    expect(response?.status()).toBe(200);

    const checkInInput = page.locator('#reserve-check-in');
    const checkOutInput = page.locator('#reserve-check-out');

    await expect(checkInInput).toBeVisible();
    await expect(checkOutInput).toBeVisible();

    // Set 5-night stay dates starting from a known future date
    const now = new Date();
    const inDate = new Date(now.getTime() + 2 * 86400000);
    const outDate = new Date(inDate.getTime() + 5 * 86400000);

    const inStr = inDate.toISOString().split('T')[0];
    const outStr = outDate.toISOString().split('T')[0];

    await checkInInput.fill(inStr);
    await checkOutInput.fill(outStr);
    await checkOutInput.dispatchEvent('change');

    // Verify quote breakdown updates
    const breakdown = page.locator('#quote-breakdown');
    await expect(breakdown).toBeVisible();

    // Verify statutory GCT (15%) is present in breakdown
    await expect(breakdown).toContainText(/15%|GCT|Tax/i);
    await expect(breakdown).toContainText(/5 night/i);
  });
});

test.describe('Guest Portal - Luxury listing page (#122)', () => {
  const villa = KNOWN_LISTINGS.courtyardStudio;
  const url = `/listings/${villa.slug}`;

  test('shows every section the host filled in, in order', { tag: '@new-only' }, async ({ page }) => {
    await page.goto(url);
    await expect(page.getByTestId('listing-hero').locator('h1')).toHaveText(villa.name);
    const nav = page.getByRole('navigation', { name: 'On this page' });
    await expect(nav.locator('[data-section-link]')).toHaveText([
      'Overview', 'Suites', 'Amenities', 'Services', 'Policies', 'Reviews', 'Location', 'Photos',
    ]);
    await expect(page.locator('#overview-heading')).toHaveText('A private garden hideaway in the heart of New Kingston');

    const ribbon = page.getByTestId('highlights-ribbon');
    await expect(ribbon.locator('li')).toHaveCount(5);
    await expect(ribbon.locator('li').nth(4)).toContainText('Daily');

    await expect(page.getByTestId('suites').locator('[data-suite]')).toHaveCount(2);
    await expect(page.locator('[data-suite]').first()).toContainText('En-suite, rain shower');
    await expect(page.getByTestId('amenity-groups').locator('[data-amenity-group]')).toHaveCount(3);
    await expect(page.getByTestId('services-addons')).toContainText('US$120 each way');
    await expect(page.getByTestId('services-addons')).toContainText('On request');
    await expect(page.getByTestId('house-policies')).toContainText('From 3:00 PM');
    // Guestbook quotes show only while there are no verified reviews (spec
    // D9); reviews.spec may have added one to this listing earlier in the run.
    if ((await page.locator('#reviews-heading').textContent())?.includes('Verified')) {
      await expect(page.getByTestId('guestbook')).toHaveCount(0);
      await expect(page.getByTestId('guestbook-notice')).toHaveCount(0);
    } else {
      await expect(page.getByTestId('guestbook')).toContainText('Danielle');
      await expect(page.getByTestId('guestbook-notice')).toContainText('From the villa guestbook');
    }
    await expect(page.getByTestId('drive-times')).toContainText('30 min');
    await expect(page.getByTestId('plan-your-stay')).toBeVisible();
    await expect(page.getByTestId('site-footer').locator('a[href="/en/terms"]')).toBeVisible();
  });

  test('an add-on opens the enquiry with the service named', { tag: '@new-only' }, async ({ page }) => {
    await page.goto(url);
    const link = page.getByTestId('services-addons').getByRole('link', { name: 'Airport transfer, KIN' });
    await expect(link).toHaveAttribute('href', /\/enquire\?topic=Airport%20transfer%2C%20KIN$/);
  });

  test('phones get a two-column ribbon and a booking bar, with no sideways scroll', { tag: '@new-only' }, async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(url);
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    expect(overflow).toBe(0);
    const columns = await page
      .getByTestId('highlights-ribbon')
      .locator('ul')
      .evaluate((ul) => getComputedStyle(ul).gridTemplateColumns.split(' ').length);
    expect(columns).toBe(2);
    await expect(page.locator('[data-mobile-book-bar]')).toBeVisible();
  });

  test('wide screens keep the booking card beside the content and hide the bar', { tag: '@new-only' }, async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await page.goto(url);
    await expect(page.locator('[data-mobile-book-bar]')).toBeHidden();
    expect(await page.locator('#book').evaluate((el) => getComputedStyle(el).position)).toBe('sticky');
    await page.locator('#location').scrollIntoViewIfNeeded();
    const navTop = await page.locator('[data-section-nav]').evaluate((el) => el.getBoundingClientRect().top);
    expect(navTop).toBe(0);
  });

  for (const theme of ['', 'dim', 'dark']) {
    test(`the ribbon reads clearly in the ${theme || 'light'} theme`, { tag: '@new-only' }, async ({ page }) => {
      await page.goto(url);
      await page.evaluate((t) => {
        document.documentElement.classList.remove('dim', 'dark');
        if (t) document.documentElement.classList.add(t);
      }, theme);
      const [bg, fg] = await page
        .getByTestId('highlights-ribbon')
        .evaluate((el) => [getComputedStyle(el).backgroundColor, getComputedStyle(el).color]);
      expect(bg).not.toBe(fg);
      expect(bg).not.toBe('rgba(0, 0, 0, 0)');
    });
  }

  test('other guest pages keep their layout and never scroll sideways', async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    for (const path of ['/', '/listings', '/about', '/terms']) {
      await page.goto(path);
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      expect(overflow, path).toBe(0);
      const left = await page.locator('main#main > *').first().evaluate((el) => el.getBoundingClientRect().left);
      expect(left, path).toBeGreaterThanOrEqual(24);
    }
  });
});

test.describe('Guest Portal - Photo names (#122)', () => {
  test('a named photo is its alt text and the full-size caption, and nowhere else visible', { tag: '@new-only' }, async ({ page }) => {
    const copy = createListingCopy();
    psql(
      `INSERT INTO listing_image (listing_id, client_file_id, status, upload_url, display_order, is_primary, name) VALUES
         ('${copy.id}', 'n1', 'Processed', 'https://storage.googleapis.com/our-places-e2e/listings/n1', 0, true, 'Ocean terrace'),
         ('${copy.id}', 'n2', 'Processed', 'https://storage.googleapis.com/our-places-e2e/listings/n2', 1, false, NULL);`,
    );
    await page.goto(`/listings/${copy.slug}`);
    await expect(page.locator('#gallery-grid img').first()).toHaveAttribute('alt', 'Ocean terrace');
    await expect(page.locator('#gallery-grid img').nth(1)).toHaveAttribute('alt', `${copy.name}, photo 2`);
    await expect(page.getByTestId('listing-hero').locator('img')).toHaveAttribute('alt', 'Ocean terrace');

    // The gallery dialog shows no captions; only the full-size viewer does.
    await page.getByTestId('listing-hero').getByRole('button', { name: /View all 2 photos/ }).click();
    await expect(page.locator('#gallery-dialog')).toBeVisible();
    await expect(page.locator('#gallery-dialog').getByText('Ocean terrace')).toHaveCount(0);
    await page.locator('#gallery-grid [data-lightbox-index="0"]').click();
    await expect(page.locator('#photo-viewer-caption')).toHaveText('Ocean terrace');
    await expect(page.locator('#photo-viewer-img')).toHaveAttribute('alt', 'Ocean terrace');
    await page.getByRole('button', { name: 'Next photo' }).click();
    await expect(page.locator('#photo-viewer-caption')).toHaveText('');
    await expect(page.locator('#photo-viewer-img')).toHaveAttribute('alt', `${copy.name}, photo 2`);
  });
});

test.describe('Guest Portal - Multi-photo suites and suite photo browsing (#133)', () => {
  test('renders seeded legacy single-photo suite without carousel chrome', async ({ page }) => {
    await page.goto(`/listings/${KNOWN_LISTINGS.courtyardStudio.slug}`);
    const firstSuite = page.getByTestId('suites').locator('[data-suite]').first();
    await expect(firstSuite.locator('[data-lightbox-group="photo-viewer"]')).toBeVisible();
    await expect(firstSuite.locator('[data-carousel-step]')).toHaveCount(0);
    await expect(firstSuite.locator('[data-carousel-counter]')).toHaveCount(0);
  });

  test('browses multi-photo suite via inline scroll-snap carousel and suite-scoped lightbox', { tag: '@new-only' }, async ({ page }) => {
    const cspAndPageErrors: string[] = [];
    page.on('console', (msg) => {
      if (msg.type() === 'error' && /Content Security Policy|CSP/i.test(msg.text())) {
        cspAndPageErrors.push(msg.text());
      }
    });
    page.on('pageerror', (err) => {
      cspAndPageErrors.push(err.message);
    });

    const copy = createListingCopy();
    const suffix = Date.now();
    const inserted = psql(
      `INSERT INTO listing_image (listing_id, client_file_id, status, upload_url, display_order, is_primary, name) VALUES
         ('${copy.id}', 'gst-1-${suffix}', 'Processed', 'https://storage.googleapis.com/our-places-e2e/listings/gst1-${suffix}', 0, true, 'Ocean balcony'),
         ('${copy.id}', 'gst-2-${suffix}', 'Processed', 'https://storage.googleapis.com/our-places-e2e/listings/gst2-${suffix}', 1, false, NULL),
         ('${copy.id}', 'gst-3-${suffix}', 'Processed', 'https://storage.googleapis.com/our-places-e2e/listings/gst3-${suffix}', 2, false, 'Garden terrace')
       RETURNING id;`,
    )
      .split('\n')
      .map((s) => s.trim())
      .filter((s) => /^[0-9a-f-]{36}$/i.test(s));
    expect(inserted).toHaveLength(3);
    const [img1, img2] = inserted;

    psql(
      `UPDATE listing
       SET listing_details = jsonb_set(
         COALESCE(listing_details, '{}'::jsonb),
         '{suites}',
         jsonb_build_array(
           jsonb_build_object(
             'name', 'Master Suite',
             'bed_configuration', '1 king',
             'max_guests', 2,
             'image_ids', jsonb_build_array('${img1}', '${img2}')
           )
         )
       )
       WHERE id = '${copy.id}';`,
    );

    await page.goto(`/listings/${copy.slug}`);
    const suiteCard = page.getByTestId('suites').locator('[data-suite]').first();
    const counter = suiteCard.locator('[data-carousel-counter]');
    const viewer = page.locator('#photo-viewer');

    await expect(counter).toHaveText('1 / 2');
    await suiteCard.locator('[data-carousel-step="1"]').click();
    await expect(viewer).not.toHaveAttribute('open', '');
    await expect(counter).toHaveText('2 / 2');

    // Clicking slide 2 opens #photo-viewer scoped strictly to Suite 1 (2 photos, not 3)
    await suiteCard.locator('[data-lightbox-index="1"]').click();
    await expect(viewer).toHaveAttribute('open', '');
    await expect(page.locator('#photo-viewer-counter')).toHaveText('2 / 2');
    await expect(page.locator('#photo-viewer-caption')).toHaveText('');

    await page.keyboard.press('ArrowRight');
    await expect(page.locator('#photo-viewer-counter')).toHaveText('1 / 2');
    await expect(page.locator('#photo-viewer-caption')).toHaveText('Ocean balcony');

    await page.keyboard.press('Escape');
    await expect(viewer).not.toHaveAttribute('open', '');

    // Mobile viewport keeps zero horizontal overflow with multi-photo suite carousel
    await page.setViewportSize({ width: 390, height: 844 });
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    expect(overflow).toBe(0);
    expect(cspAndPageErrors).toEqual([]);
  });
});

