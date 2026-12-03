import { test, expect, type Page } from '@playwright/test';
import * as path from 'node:path';

/**
 * Unit-level browser tests for web_ui_common's ui.js, loaded into a bare
 * page. CSP compliance is covered by the portal e2e suites.
 */
const UI_JS = path.resolve(__dirname, '../../../web_ui_common/src/assets/ui.js');

const FIXTURE = `
<html><body>
  <button id="toggle" data-theme-cycle>Theme</button>
  <button id="open" data-dialog-open="dlg">Open</button>
  <dialog id="dlg"><p>Hello</p><button id="close" data-dialog-close>Close</button></dialog>
  <details id="menu" data-dismiss-outside><summary>Menu</summary><a href="#">Item</a></details>
  <p id="outside">Outside</p>
  <button id="print" data-print>Print</button>
  <div id="toast-region" aria-live="polite"></div>
</body></html>`;

async function load(page: Page, htmlClass = ''): Promise<void> {
  await page.goto('about:blank');
  await page.setContent(FIXTURE.replace('<html>', `<html class="${htmlClass}">`));
  await page.addScriptTag({ path: UI_JS });
}

test.describe('ui.js', () => {
  test('cycles light -> dim -> dark -> light and labels the next theme', async ({ page }) => {
    await load(page);
    const html = page.locator('html');
    const toggle = page.locator('#toggle');
    await expect(toggle).toHaveAttribute('aria-label', 'Switch to dim theme');

    await toggle.click();
    await expect(html).toHaveClass('dim');
    await expect(toggle).toHaveAttribute('aria-label', 'Switch to dark theme');
    await toggle.click();
    await expect(html).toHaveClass('dark');
    await toggle.click();
    await expect(html).not.toHaveClass(/dim|dark/);
    await expect(toggle).toHaveAttribute('aria-label', 'Switch to dim theme');
  });

  test('picks up a server-rendered theme', async ({ page }) => {
    await load(page, 'dark');
    await expect(page.locator('#toggle')).toHaveAttribute('aria-label', 'Switch to light theme');
  });

  test('opens and closes dialogs, including from the backdrop and Escape', async ({ page }) => {
    await load(page);
    const dialog = page.locator('#dlg');
    await page.locator('#open').click();
    await expect(dialog).toBeVisible();
    await page.locator('#close').click();
    await expect(dialog).toBeHidden();

    await page.locator('#open').click();
    await page.mouse.click(5, 5); // backdrop
    await expect(dialog).toBeHidden();

    await page.locator('#open').click();
    await page.keyboard.press('Escape');
    await expect(dialog).toBeHidden();
  });

  test('closes dropdowns on outside click and Escape', async ({ page }) => {
    await load(page);
    const menu = page.locator('#menu');
    await page.locator('#menu summary').click();
    await expect(menu).toHaveAttribute('open', '');
    await page.locator('#outside').click();
    await expect(menu).not.toHaveAttribute('open');

    await page.locator('#menu summary').click();
    await page.keyboard.press('Escape');
    await expect(menu).not.toHaveAttribute('open');
  });

  test('renders toasts as text, never HTML', async ({ page }) => {
    await load(page);
    await page.evaluate(() =>
      document.body.dispatchEvent(
        new CustomEvent('toast', { bubbles: true, detail: { message: '<img src=x onerror=alert(1)>', variant: 'success' } }),
      ),
    );
    const toast = page.locator('#toast-region [role="status"]');
    await expect(toast).toHaveText('<img src=x onerror=alert(1)>');
    await expect(toast).toHaveAttribute('data-variant', 'success');
    await expect(page.locator('#toast-region img')).toHaveCount(0);
  });

  test('print button calls window.print', async ({ page }) => {
    await load(page);
    await page.evaluate(() => {
      (window as unknown as { printed: number }).printed = 0;
      window.print = () => { (window as unknown as { printed: number }).printed += 1; };
    });
    await page.locator('#print').click();
    expect(await page.evaluate(() => (window as unknown as { printed: number }).printed)).toBe(1);
  });
});

test.describe('ui.js cookies', () => {
  test('stores the theme choice and time-zone offset', async ({ page, context }) => {
    // Cookies need a real origin; serve the fixture from a routed URL.
    await page.route('http://ui-js.test/', (route) => route.fulfill({ contentType: 'text/html', body: FIXTURE }));
    await page.goto('http://ui-js.test/');
    await page.addScriptTag({ path: UI_JS });
    await page.locator('#toggle').click();

    const cookies = Object.fromEntries((await context.cookies()).map((c) => [c.name, c]));
    expect(cookies.op_theme?.value).toBe('dim');
    expect(cookies.op_theme?.sameSite).toBe('Lax');
    const expectedOffset = await page.evaluate(() => String(-new Date().getTimezoneOffset()));
    expect(cookies.op_tz_offset?.value).toBe(expectedOffset);
  });
});

const GALLERY = `
<html><body>
  <div data-lightbox-group="viewer">
    <button id="p0" data-lightbox-index="0" data-full-src="/a.webp" data-alt="Pool">A</button>
    <button id="p1" data-lightbox-index="1" data-full-src="/b.webp" data-full-srcset="/b-720.webp 720w, /b-1280.webp 1280w" data-alt="Deck">B</button>
    <button id="p2" data-lightbox-index="2" data-full-src="/c.webp" data-alt="Bedroom">C</button>
  </div>
  <dialog id="viewer" data-lightbox>
    <img id="img" data-lightbox-img alt="">
    <button id="prev" data-lightbox-step="-1">Prev</button>
    <button id="next" data-lightbox-step="1">Next</button>
    <p id="counter" data-lightbox-counter></p>
    <button id="close" data-dialog-close>Close</button>
  </dialog>
  <textarea id="desc" maxlength="20"></textarea>
  <p id="desc-count" data-char-count="desc">0 / 20</p>
</body></html>`;

test.describe('ui.js photo viewer and counters', () => {
  test.beforeEach(async ({ page }) => {
    await page.goto('about:blank');
    await page.setContent(GALLERY);
    await page.addScriptTag({ path: UI_JS });
  });

  test('opens the clicked photo full size and steps through, wrapping', async ({ page }) => {
    const img = page.locator('#img');
    await page.locator('#p1').click();
    await expect(page.locator('#viewer')).toHaveAttribute('open', '');
    await expect(img).toHaveAttribute('src', '/b.webp');
    await expect(img).toHaveAttribute('alt', 'Deck');
    await expect(img).toHaveAttribute('srcset', '/b-720.webp 720w, /b-1280.webp 1280w');
    await expect(page.locator('#counter')).toHaveText('2 / 3');

    await page.locator('#next').click();
    await expect(img).toHaveAttribute('src', '/c.webp');
    // A photo without variants clears the previous photo's srcset.
    await expect(img).toHaveAttribute('srcset', '');
    await page.locator('#next').click();
    await expect(img).toHaveAttribute('src', '/a.webp');
    await expect(page.locator('#counter')).toHaveText('1 / 3');
    await page.locator('#prev').click();
    await expect(img).toHaveAttribute('src', '/c.webp');

    await page.keyboard.press('ArrowLeft');
    await expect(img).toHaveAttribute('src', '/b.webp');
    await page.keyboard.press('ArrowRight');
    await expect(img).toHaveAttribute('src', '/c.webp');

    await page.locator('#close').click();
    await expect(page.locator('#viewer')).not.toHaveAttribute('open', '');
  });

  test('counts characters against maxlength as the user types', async ({ page }) => {
    await page.locator('#desc').fill('Ocean view');
    await expect(page.locator('#desc-count')).toHaveText('10 / 20');
    await page.locator('#desc').pressSequentially('0123456789ABC');
    await expect(page.locator('#desc-count')).toHaveText('20 / 20');
  });
});

const ADDON_PRICING_FORM = `
<html><body>
  <form id="addon-form">
    <select id="pricing-unit" name="pricing_unit" data-addon-pricing-unit>
      <option value="per_stay">Per stay</option>
      <option value="per_night">Per night</option>
      <option value="quote_on_request" selected>Quote on request</option>
    </select>
    <input id="unit-price" name="unit_price" data-addon-unit-price placeholder="0.00" />
  </form>
</body></html>`;

test.describe('ui.js add-on pricing unit toggle', () => {
  test('enables unit price when switching away from quote_on_request and disables/clears when switching back', async ({ page }) => {
    await page.goto('about:blank');
    await page.setContent(ADDON_PRICING_FORM);
    await page.addScriptTag({ path: UI_JS });

    const pricingUnit = page.locator('#pricing-unit');
    const unitPrice = page.locator('#unit-price');

    await expect(unitPrice).toBeDisabled();
    await expect(unitPrice).toHaveAttribute('placeholder', 'Quote on request (cleared)');

    await pricingUnit.selectOption('per_stay');
    await expect(unitPrice).toBeEnabled();
    await expect(unitPrice).toHaveAttribute('placeholder', '0.00');
    await unitPrice.fill('250.00');
    await expect(unitPrice).toHaveValue('250.00');

    await pricingUnit.selectOption('quote_on_request');
    await expect(unitPrice).toBeDisabled();
    await expect(unitPrice).toHaveValue('');
    await expect(unitPrice).toHaveAttribute('placeholder', 'Quote on request (cleared)');
  });
});

const SCOPED_AND_CAROUSEL = `
<html><head><style>
  .track { display: flex; overflow-x: auto; width: 200px; scrollbar-width: none; }
  .slide { flex: 0 0 200px; width: 200px; height: 120px; border: 0; padding: 0; }
</style></head><body>
  <div id="hero-group" data-lightbox-group="viewer">
    <button id="h0" data-lightbox-index="0" data-full-src="/h1.webp" data-alt="Hero 1" data-caption="Hero 1">H1</button>
    <button id="h1" data-lightbox-index="1" data-full-src="/h2.webp" data-alt="Hero 2">H2</button>
    <button id="h2" data-lightbox-index="2" data-full-src="/h3.webp" data-alt="Hero 3" data-caption="Hero 3">H3</button>
  </div>

  <div id="suite-carousel" data-carousel style="width: 200px;">
    <div class="track" data-carousel-track data-lightbox-group="viewer">
      <button id="s1a" class="slide" data-lightbox-index="0" data-full-src="/s1a.webp" data-alt="Suite 1A" data-caption="Suite 1A">S1A</button>
      <button id="s1b" class="slide" data-lightbox-index="1" data-full-src="/s1b.webp" data-alt="Suite 1B" data-caption="Suite 1B">S1B</button>
      <button id="s1c" class="slide" data-lightbox-index="2" data-full-src="/s1c.webp" data-alt="Suite 1C">S1C</button>
    </div>
    <button id="c-prev" type="button" data-carousel-step="-1" hidden>Prev</button>
    <button id="c-next" type="button" data-carousel-step="1" hidden>Next</button>
    <span id="c-counter" data-carousel-counter>1 / 3</span>
  </div>

  <div id="suite-single" data-lightbox-group="viewer">
    <button id="s2a" data-lightbox-index="0" data-full-src="/s2a.webp" data-alt="Suite 2A" data-caption="Suite 2A">S2A</button>
  </div>

  <details id="more-suites">
    <summary>Show all suites</summary>
    <div id="hidden-carousel" data-carousel style="width: 200px;">
      <div class="track" data-carousel-track data-lightbox-group="viewer">
        <button id="s5a" class="slide" data-lightbox-index="0" data-full-src="/s5a.webp" data-alt="Suite 5A">S5A</button>
        <button id="s5b" class="slide" data-lightbox-index="1" data-full-src="/s5b.webp" data-alt="Suite 5B">S5B</button>
      </div>
      <button id="hc-prev" type="button" data-carousel-step="-1" hidden>Prev</button>
      <button id="hc-next" type="button" data-carousel-step="1" hidden>Next</button>
      <span id="hc-counter" data-carousel-counter>1 / 2</span>
    </div>
  </details>

  <dialog id="viewer" data-lightbox>
    <img id="img" data-lightbox-img alt="">
    <button id="prev" data-lightbox-step="-1">Prev</button>
    <button id="next" data-lightbox-step="1">Next</button>
    <p id="caption" data-lightbox-caption></p>
    <p id="counter" data-lightbox-counter></p>
    <button id="close" data-dialog-close>Close</button>
  </dialog>
</body></html>`;

test.describe('ui.js scoped lightbox and suite carousels', () => {
  test('scopes lightbox per clicked group and hides steppers for 1-photo groups', async ({ page }) => {
    await page.goto('about:blank');
    await page.setContent(SCOPED_AND_CAROUSEL);
    await page.addScriptTag({ path: UI_JS });

    const viewer = page.locator('#viewer');
    const img = page.locator('#img');
    const prev = page.locator('#prev');
    const next = page.locator('#next');
    const counter = page.locator('#counter');
    const caption = page.locator('#caption');

    // Multi-photo suite group
    await page.locator('#s1a').click();
    await expect(viewer).toHaveAttribute('open', '');
    await expect(img).toHaveAttribute('src', '/s1a.webp');
    await expect(caption).toHaveText('Suite 1A');
    await expect(counter).toHaveText('1 / 3');
    await expect(prev).toBeVisible();
    await expect(next).toBeVisible();

    await next.click();
    await expect(img).toHaveAttribute('src', '/s1b.webp');
    await expect(caption).toHaveText('Suite 1B');
    await expect(counter).toHaveText('2 / 3');

    await next.click();
    await expect(img).toHaveAttribute('src', '/s1c.webp');
    await expect(caption).toHaveText('');
    await expect(counter).toHaveText('3 / 3');

    // Wraps within suite group only
    await next.click();
    await expect(img).toHaveAttribute('src', '/s1a.webp');
    await expect(counter).toHaveText('1 / 3');

    await page.locator('#close').click();
    await expect(viewer).not.toHaveAttribute('open', '');

    // Single-photo suite hides steppers and ignores ArrowRight
    await page.locator('#s2a').click();
    await expect(viewer).toHaveAttribute('open', '');
    await expect(img).toHaveAttribute('src', '/s2a.webp');
    await expect(caption).toHaveText('Suite 2A');
    await expect(counter).toHaveText('1 / 1');
    await expect(prev).toBeHidden();
    await expect(next).toBeHidden();

    await page.keyboard.press('ArrowRight');
    await expect(img).toHaveAttribute('src', '/s2a.webp');
    await expect(counter).toHaveText('1 / 1');

    await page.locator('#close').click();

    // Switching back to hero group restores steppers and hero scope
    await page.locator('#h1').click();
    await expect(viewer).toHaveAttribute('open', '');
    await expect(img).toHaveAttribute('src', '/h2.webp');
    await expect(caption).toHaveText('');
    await expect(counter).toHaveText('2 / 3');
    await expect(prev).toBeVisible();
    await expect(next).toBeVisible();
  });

  test('updates carousel counter, handles rapid clicks, guards closed details, and honors reduced motion', async ({ page }) => {
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await page.goto('about:blank');
    await page.setContent(SCOPED_AND_CAROUSEL);
    await page.addScriptTag({ path: UI_JS });

    const cPrev = page.locator('#c-prev');
    const cNext = page.locator('#c-next');
    const cCounter = page.locator('#c-counter');
    const viewer = page.locator('#viewer');

    await expect(cCounter).toHaveText('1 / 3');
    await expect(cPrev).toBeDisabled();
    await expect(cNext).toBeEnabled();

    // Closed <details> must never become "NaN / 2"
    await expect(page.locator('#hc-counter')).toHaveText('1 / 2');

    // Spy on scrollTo behavior under reducedMotion: reduce
    await page.evaluate(() => {
      const track = document.querySelector('#suite-carousel [data-carousel-track]') as HTMLElement;
      const origScrollTo = track.scrollTo.bind(track);
      (window as unknown as { scrollBehaviors: string[] }).scrollBehaviors = [];
      track.scrollTo = ((opts: ScrollToOptions) => {
        (window as unknown as { scrollBehaviors: string[] }).scrollBehaviors.push(String(opts?.behavior ?? ''));
        return origScrollTo(opts);
      }) as typeof track.scrollTo;
    });

    // Clicking carousel arrow must not open lightbox
    await cNext.click();
    await expect(viewer).not.toHaveAttribute('open', '');
    await expect(cCounter).toHaveText('2 / 3');
    await expect(cPrev).toBeEnabled();

    const behaviors = await page.evaluate(() => (window as unknown as { scrollBehaviors: string[] }).scrollBehaviors);
    expect(behaviors[0]).toBe('instant');

    // Rapid consecutive clicks advance cleanly to the end
    await page.evaluate(() => {
      const track = document.querySelector('#suite-carousel [data-carousel-track]') as HTMLElement;
      track.scrollLeft = 0;
      (document.querySelector('#c-next') as HTMLButtonElement).click();
      (document.querySelector('#c-next') as HTMLButtonElement).click();
    });
    await expect(cCounter).toHaveText('3 / 3');
    await expect(cNext).toBeDisabled();

    // Opening <details> initializes hidden carousel arrows without NaN
    await page.locator('#more-suites summary').click();
    await expect(page.locator('#hc-next')).toBeVisible();
    await expect(page.locator('#hc-next')).toBeEnabled();
    await expect(page.locator('#hc-counter')).toHaveText('1 / 2');
  });
});

function buildPickerHtml(): string {
  const options = Array.from({ length: 12 }, (_, i) => {
    const id = `00000000-0000-7000-8000-0000000000${String(i + 1).padStart(2, '0')}`;
    const label = i === 1 ? '<img src=x onerror=alert(1)>' : `Photo ${i + 1}`;
    const thumb = i === 2 ? 'javascript:alert(1)' : i === 3 ? '//evil.test/x.png' : `/img/${i + 1}.webp`;
    return `<button type="button" data-suite-photo-option="${id}" data-photo-label="${label.replace(/"/g, '&quot;')}" data-photo-thumb="${thumb}" aria-pressed="false">${label}</button>`;
  }).join('');
  const secondOptions = [1, 2].map((n) => {
    const id = `00000000-0000-7000-8000-00000000000${n}`;
    return `<button type="button" data-suite-photo-option="${id}" data-photo-label="Photo ${n}" data-photo-thumb="/img/${n}.webp" aria-pressed="false">Photo ${n}</button>`;
  }).join('');
  return `<html><body>
    <div id="picker-1" data-suite-photo-picker data-max-photos="10">
      <input type="hidden" name="suite_1_images" value='bad"id,unknown-id' data-suite-images-input />
      <span data-suite-photo-count>0 / 10</span>
      <p data-suite-selected-empty>No photos selected</p>
      <ul data-suite-selected-list></ul>
      <details><summary>Choose photos</summary>${options}</details>
    </div>
    <div id="picker-2" data-suite-photo-picker data-max-photos="10">
      <input type="hidden" name="suite_2_images" value="" data-suite-images-input />
      <span data-suite-photo-count>0 / 10</span>
      <p data-suite-selected-empty>No photos selected</p>
      <ul data-suite-selected-list></ul>
      <details><summary>Choose photos</summary>${secondOptions}</details>
    </div>
  </body></html>`;
}

test.describe('ui.js admin suite photo picker', () => {
  test('adds, reorders, removes, enforces 10-photo cap, supports cross-suite reuse, and sanitizes labels/urls', async ({ page }) => {
    const pageErrors: string[] = [];
    page.on('pageerror', (e) => pageErrors.push(e.message));
    await page.goto('about:blank');
    await page.setContent(buildPickerHtml());
    await page.addScriptTag({ path: UI_JS });

    const p1 = page.locator('#picker-1');
    const p1Input = p1.locator('[data-suite-images-input]');
    const p1Count = p1.locator('[data-suite-photo-count]');
    const p1List = p1.locator('[data-suite-selected-list]');
    const p1Opts = p1.locator('[data-suite-photo-option]');

    await p1.locator('summary').click();

    // Select photo 1, photo 2 (malicious label), photo 3 (javascript: thumb), photo 4 (//evil thumb)
    await p1Opts.nth(0).click();
    await p1Opts.nth(1).click();
    await p1Opts.nth(2).click();
    await p1Opts.nth(3).click();

    const id1 = '00000000-0000-7000-8000-000000000001';
    const id2 = '00000000-0000-7000-8000-000000000002';
    const id3 = '00000000-0000-7000-8000-000000000003';
    const id4 = '00000000-0000-7000-8000-000000000004';
    await expect(p1Input).toHaveValue(`${id1},${id2},${id3},${id4}`);
    await expect(p1Count).toHaveText('4 / 10');
    await expect(p1Opts.nth(0)).toHaveAttribute('aria-pressed', 'true');
    await expect(p1List.locator('[data-suite-selected-item]')).toHaveCount(4);
    await expect(p1List.locator('[data-suite-selected-item]').nth(0).locator('[data-suite-cover-badge]')).toHaveText('Cover');
    await expect(p1List.locator('[data-suite-selected-item]').nth(1).locator('[data-suite-cover-badge]')).toHaveCount(0);

    // Malicious label rendered as text, untrusted thumb URLs not assigned
    await expect(p1List.locator('[data-suite-selected-item]').nth(1)).toContainText('<img src=x onerror=alert(1)>');
    expect(await p1List.locator('[data-suite-selected-item]').nth(2).locator('img').count()).toBe(0);
    expect(await p1List.locator('[data-suite-selected-item]').nth(3).locator('img').count()).toBe(0);

    // Move photo 2 left to index 0 -> becomes Cover, boundary disabled states update
    const secondMoveLeft = p1List.locator('[data-suite-selected-item]').nth(1).locator('[data-suite-photo-move="-1"]');
    await secondMoveLeft.click();
    await expect(p1Input).toHaveValue(`${id2},${id1},${id3},${id4}`);
    await expect(p1List.locator('[data-suite-selected-item]').nth(0).locator('[data-suite-cover-badge]')).toHaveText('Cover');
    await expect(p1List.locator('[data-suite-selected-item]').nth(0).locator('[data-suite-photo-move="-1"]')).toBeDisabled();
    await expect(p1List.locator('[data-suite-selected-item]').nth(3).locator('[data-suite-photo-move="1"]')).toBeDisabled();

    // Remove photo 3
    await p1List.locator('[data-suite-selected-item]').nth(2).locator('[data-suite-photo-remove]').click();
    await expect(p1Input).toHaveValue(`${id2},${id1},${id4}`);
    await expect(p1Count).toHaveText('3 / 10');

    // Fill to 10-photo cap -> remaining unselected options disable; deselect re-enables
    for (let idx = 4; idx < 11; idx++) {
      await p1Opts.nth(idx).click();
    }
    await expect(p1Count).toHaveText('10 / 10');
    await expect(p1Opts.nth(11)).toBeDisabled();
    await p1Opts.nth(10).click(); // deselect
    await expect(p1Count).toHaveText('9 / 10');
    await expect(p1Opts.nth(11)).toBeEnabled();

    // Second picker works independently and allows reusing id1
    const p2 = page.locator('#picker-2');
    await p2.locator('summary').click();
    await p2.locator('[data-suite-photo-option]').nth(0).click();
    await expect(p2.locator('[data-suite-images-input]')).toHaveValue(id1);
    await expect(p2.locator('[data-suite-photo-count]')).toHaveText('1 / 10');

    expect(pageErrors).toEqual([]);
  });
});

function buildPhotoGridSlotHtml(order: string[]): string {
  const items = order
    .map((id, i) => {
      const total = order.length;
      const isPrimary = id === 'p1';
      return `
      <li data-photo="${id}" draggable="true" style="display:inline-block;width:160px;padding:8px;border:1px solid #ccc;">
        <div data-photo-frame style="height:80px;background:#eee;">Photo ${id}</div>
        <div>
          <span data-photo-drag-handle aria-hidden="true">⋮⋮</span>
          ${
            isPrimary
              ? '<span data-photo-primary-badge>Primary</span>'
              : `<form method="post" action="/admin/listings/1/images/primary">
                   <input type="hidden" name="image_id" value="${id}" />
                   <button type="submit" data-photo-set-primary aria-label="Set photo ${i + 1} as primary">Set primary</button>
                 </form>`
          }
          <form method="post" action="/admin/listings/1/images/move">
            <input type="hidden" name="image_id" value="${id}" />
            <input type="hidden" name="direction" value="-1" />
            <button type="submit" data-photo-move="-1" ${i === 0 ? 'disabled' : ''} aria-label="Move photo ${i + 1} earlier">←</button>
          </form>
          <form method="post" action="/admin/listings/1/images/move">
            <input type="hidden" name="image_id" value="${id}" />
            <input type="hidden" name="direction" value="1" />
            <button type="submit" data-photo-move="1" ${i + 1 === total ? 'disabled' : ''} aria-label="Move photo ${i + 1} later">→</button>
          </form>
        </div>
        <form method="post" action="/admin/listings/1/images/remove">
          <input type="hidden" name="image_id" value="${id}" />
          <button type="submit" aria-label="Remove photo ${i + 1}">Remove</button>
        </form>
        <form data-photo-name-form method="post" action="/admin/listings/1/images/name">
          <input type="hidden" name="image_id" value="${id}" />
          <input type="hidden" name="index" value="${i}" />
          <label for="photo-name-${id}">Name for Photo ${i + 1}</label>
          <input id="photo-name-${id}" name="name" placeholder="Photo ${i + 1}" value="" />
        </form>
      </li>`;
    })
    .join('');
  return `
    <div id="listing-photos-slot" data-photo-count="${order.length}">
      <p id="listing-photos-status" role="status" aria-live="polite"></p>
      <ul id="listing-photos" data-reorder-url="/admin/listings/1/images/order" style="display:flex;gap:8px;list-style:none;padding:0;">
        ${items}
      </ul>
    </div>`;
}

test.describe('ui.js listing photo drag-and-drop and move controls', () => {
  test('reorders via drag-and-drop and move buttons, skips self-drop, rolls back on error, and survives slot replacement', async ({ page }) => {
    const pageErrors: string[] = [];
    page.on('pageerror', (e) => pageErrors.push(e.message));

    let nextStatus = 200;
    const postedOrders: string[] = [];

    await page.route('https://ui-js.test/**', async (route) => {
      const url = new URL(route.request().url());
      if (url.pathname === '/edit') {
        await route.fulfill({
          status: 200,
          contentType: 'text/html',
          body: `<html><body>${buildPhotoGridSlotHtml(['p1', 'p2', 'p3'])}<div id="toast-region" aria-live="polite"></div></body></html>`,
        });
        return;
      }
      if (url.pathname === '/admin/listings/1/images/order') {
        const params = new URLSearchParams(route.request().postData() ?? '');
        postedOrders.push(params.get('image_ids') ?? '');
        await route.fulfill({
          status: nextStatus,
          contentType: 'text/html',
          body: nextStatus === 200 ? '<div>ok</div>' : '<div>fail</div>',
        });
        return;
      }
      await route.fulfill({ status: 404, body: '' });
    });

    await page.goto('https://ui-js.test/edit');
    await page.addScriptTag({ path: UI_JS });

    const cards = page.locator('#listing-photos > li[data-photo]');
    const cardIds = () => cards.evaluateAll((els) => els.map((el) => el.getAttribute('data-photo')));

    // Preserve an unsaved name input on p1 across reorders
    await page.locator('#photo-name-p1').fill('Unsaved Terrace');

    // Drag p1 (index 0) onto p3 (index 2) -> [p2, p3, p1]
    await cards.nth(0).locator('[data-photo-frame]').dragTo(cards.nth(2).locator('[data-photo-frame]'));
    await expect.poll(() => postedOrders.length).toBe(1);
    expect(postedOrders[0]).toBe('p2,p3,p1');
    expect(await cardIds()).toEqual(['p2', 'p3', 'p1']);
    await expect(page.locator('#photo-name-p1')).toHaveValue('Unsaved Terrace');
    await expect(cards.nth(2).locator('input[name="index"]')).toHaveValue('2');
    await expect(cards.nth(2).locator('input[name="name"]')).toHaveAttribute('placeholder', 'Photo 3');
    await expect(cards.nth(0).locator('[data-photo-move="-1"]')).toBeDisabled();
    await expect(cards.nth(2).locator('[data-photo-move="1"]')).toBeDisabled();
    await expect(page.locator('#listing-photos-status')).toContainText('Unsaved Terrace');
    await expect(page.locator('[data-dragging], [data-drop-target]')).toHaveCount(0);

    // Drag p3 (now index 1) back to p2 (index 0) -> [p3, p2, p1]
    await cards.nth(1).locator('[data-photo-frame]').dragTo(cards.nth(0).locator('[data-photo-frame]'));
    await expect.poll(() => postedOrders.length).toBe(2);
    expect(postedOrders[1]).toBe('p3,p2,p1');
    expect(await cardIds()).toEqual(['p3', 'p2', 'p1']);

    // Drop on self sends no request
    await cards.nth(0).locator('[data-photo-frame]').dragTo(cards.nth(0).locator('[data-photo-frame]'));
    await page.waitForTimeout(100);
    expect(postedOrders.length).toBe(2);

    // Move button click: move index 1 ("p2") earlier -> moves to index 0, focus shifts to Move later since Move earlier disables
    const p2MoveEarlier = cards.nth(1).locator('[data-photo-move="-1"]');
    await p2MoveEarlier.focus();
    await p2MoveEarlier.click();
    await expect.poll(() => postedOrders.length).toBe(3);
    expect(postedOrders[2]).toBe('p2,p3,p1');
    expect(await cardIds()).toEqual(['p2', 'p3', 'p1']);
    await expect(cards.nth(0).locator('[data-photo-move="1"]')).toBeFocused();

    // Server error rolls back to [p2, p3, p1] and shows an error toast
    nextStatus = 500;
    await cards.nth(2).locator('[data-photo-move="-1"]').click();
    await expect.poll(() => postedOrders.length).toBe(4);
    await expect.poll(cardIds).toEqual(['p2', 'p3', 'p1']);
    await expect(page.locator('#toast-region [data-variant="error"]')).toBeVisible();

    // Replace #listing-photos-slot (simulating HTMX / waitForPhotos swap): controls continue working
    nextStatus = 200;
    const replacementHtml = buildPhotoGridSlotHtml(['p1', 'p2', 'p3']);
    await page.evaluate((html) => {
      const slot = document.getElementById('listing-photos-slot');
      const fresh = new DOMParser().parseFromString(html, 'text/html').getElementById('listing-photos-slot');
      if (slot && fresh) slot.replaceWith(fresh);
    }, replacementHtml);
    await cards.nth(0).locator('[data-photo-move="1"]').click();
    await expect.poll(() => postedOrders.length).toBe(5);
    expect(postedOrders[4]).toBe('p2,p1,p3');
    expect(await cardIds()).toEqual(['p2', 'p1', 'p3']);

    expect(pageErrors).toEqual([]);
  });
});
