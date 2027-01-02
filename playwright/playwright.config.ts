import { defineConfig, devices } from '@playwright/test';
import * as path from 'node:path';

const currentDir = __dirname;
const rootDir = path.resolve(currentDir, '..');
const oidcPort = process.env.OIDC_FIXTURE_PORT || '18085';
const oidcAuthUrl =
  process.env.GOOGLE_OAUTH_AUTH_URL || `http://127.0.0.1:${oidcPort}/o/oauth2/v2/auth`;
const oidcClientId =
  process.env.GOOGLE_CLIENT_ID || 'mock-google-client-id.apps.googleusercontent.com';

/**
 * See https://playwright.dev/docs/test-configuration.
 */
export default defineConfig({
  testDir: path.resolve(currentDir, 'e2e'),
  outputDir: path.resolve(currentDir, 'test-results'),
  /* Maximum time one test can run for. */
  timeout: 30 * 1000,
  expect: {
    timeout: 5000,
  },
  /* Run tests in files in parallel */
  fullyParallel: true,
  /* Fail the build on CI if you accidentally left test.only in the source code. */
  forbidOnly: !!process.env.CI,
  /* Retry on CI only */
  retries: process.env.CI ? 2 : 0,
  /* Above 4 local workers the portals overload and tests time out, with no time saved. */
  workers: process.env.CI ? 2 : 4,
  /* Reporter to use. See https://playwright.dev/docs/test-reporters */
  reporter: [
    ['list'],
    ['html', { outputFolder: path.resolve(__dirname, 'playwright-report'), open: 'never' }],
  ],

  /* Global setup to verify DB and backend microservices */
  globalSetup: path.resolve(__dirname, 'e2e/setup/global-setup.ts'),

  /* Shared settings for all the projects below. See https://playwright.dev/docs/api/class-testoptions. */
  use: {
    /* Collect trace when retrying the failed test. See https://playwright.dev/docs/trace-viewer */
    trace: 'on-first-retry',
    screenshot: 'only-on-failure',
    video: 'retain-on-failure',
  },

  /* Configure projects for major browsers and portals */
  projects: [
    // ----------------------------------------------------
    // Portals (web_ui_guest on :3010, web_ui_admin on :3012). base.fixture
    // fails any test with a CSP violation.
    // ----------------------------------------------------
    {
      name: 'guest-portal-chromium',
      testDir: path.resolve(__dirname, 'e2e/guest-portal'),
      use: {
        ...devices['Desktop Chrome'],
        baseURL: 'http://localhost:3010',
      },
    },
    {
      name: 'guest-portal-firefox',
      testDir: path.resolve(__dirname, 'e2e/guest-portal'),
      use: {
        ...devices['Desktop Firefox'],
        baseURL: 'http://localhost:3010',
        launchOptions: {
          env: {
            ...process.env,
            LD_LIBRARY_PATH: `/usr/lib/x86_64-linux-gnu:/lib/x86_64-linux-gnu:${process.env.LD_LIBRARY_PATH || ''}`,
          },
        },
      },
    },
    {
      name: 'admin-portal-chromium',
      testDir: path.resolve(__dirname, 'e2e/admin-portal'),
      use: {
        ...devices['Desktop Chrome'],
        baseURL: 'http://localhost:3012',
      },
    },
    {
      name: 'admin-portal-firefox',
      testDir: path.resolve(__dirname, 'e2e/admin-portal'),
      use: {
        ...devices['Desktop Firefox'],
        baseURL: 'http://localhost:3012',
        launchOptions: {
          env: {
            ...process.env,
            LD_LIBRARY_PATH: `/usr/lib/x86_64-linux-gnu:/lib/x86_64-linux-gnu:${process.env.LD_LIBRARY_PATH || ''}`,
          },
        },
      },
    },
    // ----------------------------------------------------
    // web_ui_common/src/assets/ui.js in a bare page (no server needed).
    // ----------------------------------------------------
    {
      name: 'ui-js-chromium',
      testDir: path.resolve(__dirname, 'e2e/ui-js'),
      use: { ...devices['Desktop Chrome'] },
    },
    {
      name: 'ui-js-firefox',
      testDir: path.resolve(__dirname, 'e2e/ui-js'),
      use: {
        ...devices['Desktop Firefox'],
        launchOptions: {
          env: {
            ...process.env,
            LD_LIBRARY_PATH: `/usr/lib/x86_64-linux-gnu:/lib/x86_64-linux-gnu:${process.env.LD_LIBRARY_PATH || ''}`,
          },
        },
      },
    },
    // ----------------------------------------------------
    // Backend API Validation
    // ----------------------------------------------------
    {
      name: 'backend-api',
      testDir: path.resolve(__dirname, 'e2e/api'),
    },
  ],

  /* Run local Topcoat web servers if they aren't already running */
  webServer: [
    {
      command: 'cd web_ui_guest && PORT=3010 CARGO_TARGET_DIR=../target/ui_guest topcoat dev',
      // The new portals refuse to start without JWT_SECRET. Local backends
      // fall back to "secret" when it is unset, so match that here.
      env: {
        ...process.env,
        JWT_SECRET: process.env.JWT_SECRET || 'secret',
        // Currency lists must reflect admin changes immediately in e2e (#100).
        CURRENCY_CACHE_TTL_SECONDS: process.env.CURRENCY_CACHE_TTL_SECONDS || '0',
        // Required by the guest portal (#102): canonical and sitemap URLs.
        GUEST_PORTAL_URL: process.env.GUEST_PORTAL_URL || 'http://localhost:3010',
        GOOGLE_CLIENT_ID: oidcClientId,
        GOOGLE_OAUTH_AUTH_URL: oidcAuthUrl,
      } as Record<string, string>,
      cwd: rootDir,
      url: 'http://localhost:3010',
      reuseExistingServer: !process.env.CI,
      stdout: 'pipe',
      stderr: 'pipe',
      timeout: 180 * 1000,
    },
    {
      command: 'cd web_ui_admin && PORT=3012 CARGO_TARGET_DIR=../target/ui_admin topcoat dev',
      // The new portals refuse to start without JWT_SECRET. Local backends
      // fall back to "secret" when it is unset, so match that here.
      env: {
        ...process.env,
        JWT_SECRET: process.env.JWT_SECRET || 'secret',
        // Currency lists must reflect admin changes immediately in e2e (#100).
        CURRENCY_CACHE_TTL_SECONDS: process.env.CURRENCY_CACHE_TTL_SECONDS || '0',
        ADMIN_BASE_URL: process.env.ADMIN_BASE_URL || 'http://localhost:3012',
        GOOGLE_CLIENT_ID: oidcClientId,
        GOOGLE_OAUTH_AUTH_URL: oidcAuthUrl,
      } as Record<string, string>,
      cwd: rootDir,
      url: 'http://localhost:3012',
      reuseExistingServer: !process.env.CI,
      stdout: 'pipe',
      stderr: 'pipe',
      timeout: 180 * 1000,
    },
  ],
});
