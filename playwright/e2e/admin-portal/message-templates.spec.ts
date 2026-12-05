import { test, expect } from '../fixtures/auth.fixture.js';
import { createBooking, createGuest, psql } from '../fixtures/bookings-data.js';

/**
 * Pre-arrival message templates (#134): create one, insert it into a booking
 * thread (pre-filled, never auto-sent), guard a non-empty draft, keep the
 * draft on a rejected send, and send with Ctrl+Enter.
 */
test.describe('Admin Portal - Message templates', () => {
  test('creates a template and inserts it into a booking reply', async ({
    authenticatedAdminPage: page,
    request,
  }) => {
    const title = `E2E arrival ${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
    try {
      // Create.
      await page.goto('/admin/message-templates');
      await expect(page.locator('#template-placeholders')).toContainText('{{guest_name}}');
      await page.locator('#new-template-title-input').fill(title);
      await page
        .locator('#new-template-body-input')
        .fill('Hi {{guest_name}}, your code is {{confirmation_code}}.');
      await page.locator('#new-template-form [type="submit"]').click();
      await expect(page).toHaveURL(/\/admin\/message-templates\?notice=created$/);
      await expect(page.locator('#templates-list')).toContainText(title);

      // Insert into a booking thread: pre-filled, not sent.
      const booking = await createBooking(request, createGuest().id, { confirmed: true });
      await page.goto(`/admin/bookings/${booking.confirmationCode}/messages`);
      const textarea = page.locator('#admin-message-text');
      const list = page.locator('#admin-messages-list');
      const resolved = `Hi Casey, your code is ${booking.confirmationCode}.`;
      await page.locator('#template-picker').selectOption({ label: title });
      await expect(textarea).toHaveValue(resolved);
      await expect(page.locator('#template-picker')).toHaveValue('');
      await expect(list).not.toContainText('your code is');

      // Non-empty draft: cancel keeps it, accept replaces it.
      await textarea.fill('my own draft');
      page.once('dialog', (d) => d.dismiss());
      await page.locator('#template-picker').selectOption({ label: title });
      await expect(textarea).toHaveValue('my own draft');
      page.once('dialog', (d) => d.accept());
      await page.locator('#template-picker').selectOption({ label: title });
      await expect(textarea).toHaveValue(resolved);

      // Over-length (script-set values bypass maxlength): inline error, draft kept.
      const tooLong = 'x'.repeat(2001);
      await textarea.evaluate((el, v) => {
        (el as HTMLTextAreaElement).value = v;
        el.dispatchEvent(new Event('input', { bubbles: true }));
      }, tooLong);
      await expect(page.locator('#admin-message-count')).toHaveText('2001 / 2000');
      await textarea.press('Control+Enter');
      await expect(list.locator('[role="alert"]')).toContainText('at most 2000 characters');
      await expect(textarea).toHaveValue(tooLong);

      // Edit and send with Ctrl+Enter: bubble appears, composer clears.
      const sent = `${resolved}\nGate opens at 3pm. ${Date.now()}`;
      await textarea.fill(sent);
      await textarea.press('Control+Enter');
      await expect(list).toContainText('Gate opens at 3pm.');
      await expect(textarea).toHaveValue('');
    } finally {
      psql(`DELETE FROM message_template WHERE title = '${title}';`);
    }
  });
});
