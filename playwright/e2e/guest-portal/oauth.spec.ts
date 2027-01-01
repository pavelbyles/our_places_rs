import * as crypto from 'node:crypto';
import { test, expect } from '../fixtures/base.fixture.js';
import { TEST_CONFIG, TEST_USERS, passwordHash } from '../fixtures/test-data.js';
import { createGuest, loginGuest, psql } from '../fixtures/bookings-data.js';
import { setMockOidcPersona } from '../setup/oidc-fixture-server.js';

function createAdminUser(role: 'admin' | 'staff' = 'admin') {
  const id = crypto.randomUUID();
  const email = `e2e.oauth.${role}.${id.slice(0, 8)}@example.com`;
  const password = TEST_USERS.guest.password;
  psql(`
    INSERT INTO "user" (id, email, password_hash, first_name, last_name, roles,
                        is_active, is_verified, default_currency, created_at, updated_at)
    VALUES ('${id}', '${email}', '${passwordHash(password)}', 'Morgan', 'Host',
            '{${role}}', true, true, 'USD', NOW(), NOW());
  `);
  return { id, email, password };
}

test.describe('Google OAuth 2.0 / OIDC Login & Connected Accounts', () => {
  test.describe.configure({ mode: 'serial' });

  test('new mononym guest signs in via Google preserving /es locale, sets password via email outbox, and unlinks', async ({
    page,
    context,
  }) => {
    await context.clearCookies();
    const uid = crypto.randomUUID().slice(0, 8);
    const email = `e2e.mononym.${uid}@example.com`;
    await setMockOidcPersona({
      sub: `google-sub-mono-${uid}`,
      email,
      email_verified: true,
      given_name: 'Cher',
      family_name: '',
    });

    // Start from Spanish login with redirect to Spanish profile
    await page.goto('/es/login?redirect=%2Fes%2Fprofile');
    const googleBtn = page.locator('a[href^="/auth/google"]');
    await expect(googleBtn).toBeVisible();
    await googleBtn.click();

    await expect(page).toHaveURL(/\/es\/profile$/);
    await expect(page.locator('#profile-first-name')).toHaveValue('Cher');
    await expect(page.locator('#profile-last-name')).toHaveValue('');
    await expect(page.getByRole('main')).toContainText(email);

    // Mononym save works cleanly without requiring last_name
    await page.locator('#profile-first-name').fill('Cherilyn');
    await page.getByRole('button', { name: /Guardar cambios|Save/i }).click();
    await expect(page).toHaveURL(/\/es\/profile\?saved=1$/);
    await expect(page.locator('#profile-first-name')).toHaveValue('Cherilyn');

    // Disconnect button is disabled while account is passwordless; trigger Set password link
    const setPwBtn = page.locator('form[action$="/profile/password-setup"] button[type="submit"]');
    await expect(setPwBtn).toBeVisible();
    await setPwBtn.click();
    await expect(page).toHaveURL(/\/es\/profile\?password_setup=1$/);

    // Fetch single-use reset_url from PostgreSQL email_outbox
    let resetUrl = '';
    await expect
      .poll(
        () => {
          resetUrl = psql(`
            SELECT payload->>'reset_url'
            FROM email_outbox
            WHERE lower(recipient_email) = lower('${email}')
              AND template_id = 'password_reset_link'
            ORDER BY created_at DESC
            LIMIT 1;
          `);
          return resetUrl;
        },
        { timeout: 10000 },
      )
      .toContain('/reset-password?token=');

    const parsedReset = new URL(resetUrl);
    await page.goto(`${parsedReset.pathname}${parsedReset.search}`);
    // Unprefixed /reset-password?token=... redirects via EntryRedirect into /{locale}/reset-password
    await expect(page).toHaveURL(/\/(en|es|fr)\/reset-password\?token=/);
    const chosenPassword = 'NewOAuthPassword123!';
    await page.locator('#reset-new-password').fill(chosenPassword);
    await page.locator('#reset-confirm-password').fill(chosenPassword);
    await page.locator('#btn-guest-reset-password').click();

    await expect(page).toHaveURL(/\/(en|es|fr)\/login\?reset=1$/);

    // Log in using the newly set password and unlink Google from profile
    await page.locator('#guest-email').fill(email);
    await page.locator('#guest-password').fill(chosenPassword);
    await page.locator('#btn-guest-login').click();
    await expect(page.locator('#nav-user-dropdown')).toBeVisible();

    await page.goto('/es/profile');
    const unlinkBtn = page.locator('form[action$="/profile/identities/google/unlink"] button[type="submit"]');
    await expect(unlinkBtn).toBeEnabled();
    await unlinkBtn.click();

    await expect(page).toHaveURL(/\/es\/profile\?oauth_unlinked=1$/);
    await expect(page.locator('form[action="/auth/google/link"] button[type="submit"]')).toBeVisible();
  });

  test('existing verified password guest confirms linking via interstitial without hidden link_token input', async ({
    page,
    context,
  }) => {
    await context.clearCookies();
    const guest = createGuest();
    const uid = crypto.randomUUID().slice(0, 8);
    await setMockOidcPersona({
      sub: `google-sub-existing-${uid}`,
      email: guest.email,
      email_verified: true,
      given_name: 'Casey',
      family_name: 'E2E',
    });

    await page.goto('/en/login?redirect=%2Fen%2Fprofile');
    await page.locator('a[href^="/auth/google"]').click();

    await expect(page).toHaveURL(/\/en\/auth\/link-google\?next=/);
    await expect(page.locator('#guest-link-google-form')).toBeVisible();
    await expect(page.locator('input[name="link_token"]')).toHaveCount(0);

    await page.locator('#link-google-password').fill(guest.password);
    await page.locator('#btn-link-google-confirm').click();

    await expect(page).toHaveURL(/\/en\/profile$/);
    await expect(page.getByRole('main')).toContainText(guest.email);

    // Subsequent Google sign-in skips interstitial
    await page.locator('#nav-user-dropdown summary').click();
    await page.getByRole('button', { name: 'Sign out' }).click();
    await expect(page).toHaveURL(/\/login$/);

    await page.locator('a[href^="/auth/google"]').click();
    await expect(page).toHaveURL(/\/en$/);
    await expect(page.locator('#nav-user-dropdown')).toBeVisible();
  });

  test('signed-in guest connects Google via POST /auth/google/link with zero CSP violations and preserves checkout redirect', async ({
    page,
    context,
  }) => {
    await context.clearCookies();
    const cspErrors: string[] = [];
    await page.exposeFunction('__captureOAuthCspViolation', (msg: string) => cspErrors.push(msg));
    await page.addInitScript(() => {
      document.addEventListener('securitypolicyviolation', (e) => {
        const report = (window as unknown as { __captureOAuthCspViolation?: (m: string) => void })
          .__captureOAuthCspViolation;
        if (report) {
          report(`${e.violatedDirective} -> ${e.blockedURI}`);
        }
      });
    });

    const guest = createGuest();
    const uid = crypto.randomUUID().slice(0, 8);
    await setMockOidcPersona({
      sub: `google-sub-link-${uid}`,
      email: `alt.google.${uid}@example.com`,
      email_verified: true,
      given_name: 'Casey',
      family_name: 'E2E',
    });

    await loginGuest(page, guest);
    await page.goto('/en/profile');
    const connectBtn = page.locator('form[action="/auth/google/link"] button[type="submit"]');
    await expect(connectBtn).toBeVisible();
    await connectBtn.click();

    await expect(page).toHaveURL(/\/en\/profile\?oauth_linked=1$/);
    expect(cspErrors).toEqual([]);

    // Sign out and verify checkout ?redirect= continuity
    await page.locator('#nav-user-dropdown summary').click();
    await page.getByRole('button', { name: 'Sign out' }).click();
    await page.goto('/en/login?redirect=%2Fen%2Fabout');
    await page.locator('a[href^="/auth/google"]').click();
    await expect(page).toHaveURL(/\/en\/about$/);
  });

  test('admin portal Google login enforces console roles, completes interstitial linking, and exposes /account', async ({
    page,
    context,
  }) => {
    await context.clearCookies();

    // 1. Booker account is rejected cleanly on admin portal
    const booker = createGuest();
    const bookerUid = crypto.randomUUID().slice(0, 8);
    await setMockOidcPersona({
      sub: `google-sub-booker-denied-${bookerUid}`,
      email: booker.email,
      email_verified: true,
      given_name: 'Casey',
      family_name: 'Booker',
    });

    await page.goto(`${TEST_CONFIG.adminPortalUrl}/login`);
    await expect(page.locator('a[href^="/auth/google"]')).toBeVisible();
    await page.locator('a[href^="/auth/google"]').click();
    await expect(page).toHaveURL(/localhost:3012\/login\?oauth_error=account_not_eligible$/);
    await expect(page.locator('#admin-auth-error')).toBeVisible();

    // 2. Pre-existing admin user confirms via /auth/link-google and opens /account
    const admin = createAdminUser('admin');
    const adminUid = crypto.randomUUID().slice(0, 8);
    await setMockOidcPersona({
      sub: `google-sub-admin-${adminUid}`,
      email: admin.email,
      email_verified: true,
      given_name: 'Morgan',
      family_name: 'Host',
    });

    await page.locator('a[href^="/auth/google"]').click();
    await expect(page).toHaveURL(/localhost:3012\/auth\/link-google\?next=/);
    await page.locator('#admin-link-google-password').fill(admin.password);
    await page.locator('#btn-admin-link-google-confirm').click();

    await expect(page).toHaveURL(/localhost:3012\/admin$/);
    await expect(page.locator('#admin-top-account-link')).toBeVisible();
    await page.locator('#admin-top-account-link').click();
    await expect(page).toHaveURL(/localhost:3012\/account$/);
    await expect(page.getByRole('main')).toContainText('Connected Accounts');
    await expect(page.getByRole('main')).toContainText(admin.email);
  });
});
