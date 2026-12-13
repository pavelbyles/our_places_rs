# Implementation Plan: Social Login with Google (#107)

**Spec Reference:** [`docs/specs/spec-107-feat-social-login-with-google.md`](../specs/spec-107-feat-social-login-with-google.md) (LOCKED 2026-12-12)
**Intent Reference:** [`docs/intent/intent-107-feat-social-login-with-google.md`](../intent/intent-107-feat-social-login-with-google.md)
**Baseline Commit:** `938ba6e2`
**Branch:** `feat/107-social-login-with-google` (base: `dev`)

---

## Cross-Cutting Rules (Apply to Every Task)
- **Local database**: PostgreSQL runs inside the `devenv` shell, not Docker. Run `sqlx`, `psql`, and database tests through `devenv shell -- <command>`.
- **SQLx metadata**: After changing any SQLx query, regenerate `.sqlx/` offline metadata via `devenv shell -- cargo sqlx prepare --workspace -- --all-targets` and verify `devenv shell -- cargo sqlx prepare --workspace --check`. Test setup SQL uses runtime `sqlx::query(...).bind(...)`, never `query!` macros.
- **Task gates (`CONSTRAINTS.md` §2)**: After each task run:
  - `cargo fmt --check`
  - `SQLX_OFFLINE=true cargo check --workspace --all-features --tests`
  - `SQLX_OFFLINE=true cargo clippy -p <touched crates> --all-targets --all-features -- -D warnings -D missing_docs`
- **Zero panic & env hygiene**: Zero `.unwrap()` or `.expect()` anywhere in `app_api/`, `common/`, `db_core/`, `web_client/src`, `web_ui_common/src`, `web_ui_guest/src`, or `web_ui_admin/src` (including tests — return `-> Result<(), Box<dyn std::error::Error>>` with `?`); zero raw `env::var("LITERAL")` (`RS-W1015`); zero new `#[allow(...)]`; every new public struct, enum, variant, field, and function has a `///` doc comment (`RS-D1001`).
- **TDD**: Write failing tests first in named modules, implement minimal code, and confirm targeted test filters report `> 0 passed`.
- **Immutable migrations**: Never alter existing migrations in `db_core/migrations/`; create new timestamped migrations via `sqlx migrate add`.

---

## Dependency DAG

```text
Phase A: Domain & Schema Foundation
Task 1 (common::oauth DTOs & sanitization)
    ├──► Task 2 (db_core migration, idx_user_email_lower & identity queries)
    │        ├──► Task 3 (db_core transactional sessions, conversion & locked unlink)
    │        └──► Task 4 (api_core structured OAuth ApiError contracts)
    │
Phase B: Private OAuth Engine & Endpoints (user_api)
Task 1 + Task 4 ──► Task 5 (user_api GoogleOAuthService: config, Cloud Run guard, HTTP, JWKS)
                        ├──► Task 6 (user_api POST /oauth/google/exchange + registration lock) [← Task 3]
                        ├──► Task 7 (user_api POST /oauth/google/link-confirm) [← Task 6]
                        └──► Task 8 (user_api /me/* identities & portal password-setup) [← Task 3]

Phase C: Portal Client & Shared UI
Task 1 + Task 6 + Task 7 + Task 8 ──► Task 9 (web_client cookie signer, PKCE, safe redirect & API calls)
                                          └──► Task 10 (web_ui_common button, connected accounts, CSP & l10n)

Phase D: Guest & Admin Portals
Task 9 + Task 10 ──► Task 11 (web_ui_guest OAuth routes, interstitial & EntryRedirect)
                         └──► Task 12 (web_ui_guest profile, mononym fix, /{locale}/reset-password, SEO & l10n)
Task 9 + Task 10 ──► Task 13 (web_ui_admin OAuth routes, interstitial & /account)

Phase E: E2E, CI/CD, Docs & Sanity Gate
Task 12 + Task 13 ──► Task 14 (Playwright mock OIDC E2E, cicd_full_stack.yml, docs & full sanity suite)
```

---

## Tasks

- [ ] **Task 1: Shared OAuth DTOs, Domain Constants & Claim Sanitization (`common`)**
  - **Scope:** S
  - **Description:** Create `common/src/oauth.rs` and export it in `common/src/lib.rs`. Define `OAuthProvider` (`Google`), `PortalTarget` (`Guest`, `Admin`), `OAuthFlowIntent` (`Login | Link { initiating_user_id: Uuid }`), `OAuthLinkClaims`, `OAUTH_STATE_DOMAIN`, `OAUTH_LINK_DOMAIN`, `OAuthExchangeRequest`, `OAuthExchangeResponse` (using `common::models::UserResponse`), `OAuthLinkConfirmRequest`, `OAuthProfileLinkRequest`, `PasswordSetupRequest`, `LinkedIdentitySummary`, `AccountIdentitiesResponse`, error code constants (`OAUTH_NOT_CONFIGURED`, `OAUTH_CODE_INVALID_OR_EXPIRED`, `OAUTH_TOKEN_EXCHANGE_FAILED`, `OAUTH_INVALID_ID_TOKEN`, `OAUTH_EMAIL_UNVERIFIED`, `OAUTH_ADMIN_ACCOUNT_REQUIRED`, `OAUTH_ACCOUNT_NOT_ELIGIBLE`, `OAUTH_LINK_TOKEN_INVALID`, `OAUTH_IDENTITY_ALREADY_LINKED`, `OAUTH_PROVIDER_ALREADY_LINKED`, `OAUTH_IDENTITY_NOT_FOUND`, `CANNOT_UNLINK_LAST_AUTH_METHOD`), and manual redacting `Debug` impls on secret/token-carrying structs (`OAuthExchangeRequest`, `OAuthExchangeResponse`, `OAuthLinkConfirmRequest`, `OAuthProfileLinkRequest`). Implement pure claim sanitization helpers (strip NUL/control chars, `email.trim().to_lowercase()`, length bounds `<= 255` / `<= 2048`, `given_name`/`family_name` fallback splitting `name` or email local-part + `""`, UTF-8 char-boundary truncation to `<= 100` chars). Add `#[serde(default)] pub portal: Option<PortalTarget>` to `PasswordResetRequest` in `common/src/turnover.rs`. Add DB-free unit tests for serialization, redacting `Debug`, and name/claim edge cases.
  - **Files Touched:**
    - `common/src/oauth.rs`
    - `common/src/lib.rs`
    - `common/src/turnover.rs`
  - **Acceptance Criteria:**
    - [ ] All public items have `///` doc comments (`RS-D1001`) and zero `.unwrap()` / `.expect()`.
    - [ ] `PasswordResetRequest` remains backwards-compatible when `portal` is omitted in JSON.
    - [ ] Manual `Debug` impls redact codes, verifiers, tokens, and passwords.
    - [ ] Name fallback and UTF-8 100-char boundary truncation pass DB-free unit tests.
  - **Verification Command:** `cargo test -p common oauth`
  - **Dependencies:** None

- [ ] **Task 2: `user_identities` Migration, `idx_user_email_lower` & Core Identity Queries (`db_core`)**
  - **Scope:** M
  - **Description:** Create a new timestamped SQLx migration `create_user_identities` defining `user_identities` (`id UUID PRIMARY KEY DEFAULT uuidv7()`, `user_id` FK `ON DELETE CASCADE`, `provider TEXT CHECK (provider IN ('google'))`, `subject TEXT CHECK (char_length(btrim(subject)) > 0)`, `provider_email TEXT`, `created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()`, `UNIQUE(provider, subject)`, `UNIQUE(user_id, provider)`) and `CREATE INDEX idx_user_email_lower ON "user" (LOWER(email))` (no redundant `user_id` index). Add dedicated `DbError` variants in `db_core/src/error.rs` (`IdentityNotFound`, `CannotUnlinkLastAuthMethod`, `OAuthIdentityAlreadyLinked`, `OAuthProviderAlreadyLinked`, `OAuthAccountNotEligible`). Create `db_core/src/user_identity.rs` (wired in `db_core/src/lib.rs`) with `UserIdentity`, `find_user_by_identity` (compile-time `sqlx::query!` aliased projection assembling `(User, UserIdentity)`), `list_identities_for_user`, and `link_identity_conn` (explicitly disambiguating `uq_user_identities_provider_subject` vs `uq_user_identities_user_provider` `23505` errors). Add `get_user_by_email_ci` (`WHERE LOWER(email) = $1 ORDER BY created_at ASC LIMIT 1`, returning inactive/deleted rows too) and expose `pub(crate) record_user_history` in `db_core/src/user.rs`. Update `.sqlx/` via `cargo sqlx prepare`.
  - **Files Touched:**
    - `db_core/migrations/<timestamp>_create_user_identities.sql`
    - `db_core/src/error.rs`
    - `db_core/src/user_identity.rs`
    - `db_core/src/user.rs`
    - `db_core/src/lib.rs`
  - **Acceptance Criteria:**
    - [ ] Migration applies cleanly and enforces `(provider, subject)` and `(user_id, provider)` uniqueness + non-blank subject check.
    - [ ] `find_user_by_identity` uses compile-time `sqlx::query!` with aliased colliding columns (`id`, `created_at`, `roles as "roles: Vec<UserRole>"`).
    - [ ] `get_user_by_email_ci` returns inactive/soft-deleted users so callers reject them explicitly.
    - [ ] `.sqlx/` metadata is synced (`cargo sqlx prepare --workspace --check`).
  - **Verification Command:** `devenv shell -- cargo test -p db_core user_identity`
  - **Dependencies:** Task 1

- [ ] **Task 3: Transactional Session Revocation, Unverified Conversion & Locked Unlink (`db_core`)**
  - **Scope:** M
  - **Description:** Add transactional `delete_user_sessions_conn(conn: &mut PgConnection, user_id: Uuid) -> Result<u64>` to `db_core/src/sessions.rs` (avoiding a 2nd `PgPool` checkout inside open transactions). Implement `unlink_identity_checked` (`SET LOCAL lock_timeout = '5s'`, `DbError::from_sqlx_contended`, `SELECT ... FROM "user" WHERE id = $1 FOR UPDATE`, verify `is_active && deleted_at.is_none()`, `SELECT provider FROM user_identities WHERE user_id = $1 FOR UPDATE`, return `IdentityNotFound` if absent *before* checking `!is_password_pending || other_identities > 0` -> `CannotUnlinkLastAuthMethod`). Implement `convert_unverified_booker_to_oauth_conn` (`SET LOCAL lock_timeout = '5s'`, `"user" FOR UPDATE` first, re-verify `is_active && deleted_at.is_none() && !is_verified && email.eq_ignore_ascii_case && roles == [UserRole::Booker]` + `NOT EXISTS (user_identities)` + `NOT EXISTS (user_history WHERE is_verified = TRUE)`, call `record_user_history`, `delete_user_sessions_conn`, mark open `account_action_token` rows used, `INSERT INTO booker_profiles ... ON CONFLICT DO NOTHING`, set `locked_password_sentinel()`, overwrite names, mark `is_verified = true`, backfill `preferred_locale` if `None`, insert `user_identities`). Write `db_core/src/user_identity_tests.rs` including multi-connection `tokio::join!` concurrency tests on `TestPg` and update `.sqlx/`.
  - **Files Touched:**
    - `db_core/src/sessions.rs`
    - `db_core/src/user_identity.rs`
    - `db_core/src/user_identity_tests.rs`
  - **Acceptance Criteria:**
    - [ ] `unlink_identity_checked` returns `IdentityNotFound` before `CannotUnlinkLastAuthMethod` and prevents concurrent unlink into zero login methods.
    - [ ] `convert_unverified_booker_to_oauth_conn` rejects `update_user_email` hijack attempts (`user_history.is_verified = TRUE`) and privileged roles under `FOR UPDATE`.
    - [ ] Multi-connection `tokio::join!` concurrency tests pass with zero `.unwrap()`/`.expect()` in test code.
  - **Verification Command:** `devenv shell -- cargo test -p db_core user_identity_tests`
  - **Dependencies:** Task 2

- [ ] **Task 4: Structured OAuth `ApiError` Contracts (`api_core`)**
  - **Scope:** S
  - **Description:** Update `app_api/api_core/src/error.rs` to add structured `{ "code": "...", "message": "..." }` JSON error responses for OAuth `401`, `403`, `404`, `409`, `502`, and `503` failures, and map the new `DbError` variants (`IdentityNotFound`, `CannotUnlinkLastAuthMethod`, `OAuthIdentityAlreadyLinked`, `OAuthProviderAlreadyLinked`, `OAuthAccountNotEligible`) cleanly (`DbError::LockContention` remains `503 SERVICE_UNAVAILABLE`). Preserve all existing non-OAuth `ApiError` behavior. Add unit tests verifying exact HTTP status codes and JSON `{ "code", "message" }` payloads.
  - **Files Touched:**
    - `app_api/api_core/src/error.rs`
  - **Acceptance Criteria:**
    - [ ] Every OAuth error variant serializes `{ "code": "<CONST>", "message": "..." }` with the exact HTTP status code required by Spec 107.
    - [ ] Existing `api_core` error tests continue passing unchanged.
  - **Verification Command:** `cargo test -p api_core oauth_error`
  - **Dependencies:** Task 1, Task 2

- [ ] **Task 5: `GoogleOAuthService` — Config, Cloud Run Guard, Token Client & Lazy JWKS Cache (`user_api`)**
  - **Scope:** M
  - **Description:** Add `wiremock` and `aws-lc-rs` to `app_api/user_api/Cargo.toml` `[dev-dependencies]` (already locked in `Cargo.lock`). Implement `app_api/user_api/src/oauth/{mod.rs, config.rs, jwks.rs, google.rs, link_token.rs}` and construct `GoogleOAuthService` **once** in `app_api/user_api/src/main.rs` injected via `web::Data`. Enforce `RS-W1015` static env constants; abort `user_api` startup on Cloud Run (`K_SERVICE` or `RUN_ENV=Production`) if any test URL override (`GOOGLE_OAUTH_TOKEN_URL`, `GOOGLE_JWKS_URL`, `GOOGLE_OAUTH_AUTH_URL`) is set; never fall back to `localhost` for `GUEST_PORTAL_URL`/`ADMIN_BASE_URL` in cloud (fail closed per portal at request time with `503 OAUTH_NOT_CONFIGURED`). Configure `reqwest::Client` (`connect_timeout = 3s`, `timeout = 6s`, `Policy::none()`, bounded `response.chunk().await` 256 KB cap, `.without_url()`). Implement lazy `RwLock<JwksState>` + single-flight `Mutex<()>` (no `.await` under `RwLock`, `Cache-Control: max-age` clamped `[300s, 86400s]` fallback `3600s`, early reject missing `kid`, `60s` `kid`-miss cooldown, `5s` empty-cache backoff, stale retention on error). Validate `iss`, `aud`, `exp`, `iat`, `validate_nbf = true`, `nonce` (`ConstantTimeEq`), `sub`, `email_verified == true`. Implement `link_token` mint/verify (`HMAC-SHA256(JWT_SECRET, OAUTH_LINK_DOMAIN)`, 5m TTL, `leeway <= 10s`) and manual redacting `Debug` on config & `TokenResponse`. Add `wiremock` + `aws-lc-rs` ephemeral RSA unit/integration tests.
  - **Files Touched:**
    - `app_api/user_api/Cargo.toml`
    - `app_api/user_api/src/oauth/mod.rs`
    - `app_api/user_api/src/oauth/config.rs`
    - `app_api/user_api/src/oauth/jwks.rs`
    - `app_api/user_api/src/oauth/google.rs`
    - `app_api/user_api/src/oauth/link_token.rs`
    - `app_api/user_api/src/main.rs`
    - `app_api/user_api/src/lib.rs`
  - **Acceptance Criteria:**
    - [ ] Zero network calls at `user_api` startup; `GoogleOAuthService` shared across all Actix workers.
    - [ ] Cloud Run test override startup abort and per-portal `503` missing base URL behavior verified by unit tests.
    - [ ] `wiremock` + `aws-lc-rs` tests pass for token exchange errors (`400 invalid_grant` -> `401`, `5xx`/timeout -> `502`, >256 KB body rejection), JWKS rotation + 60s cooldown + 5s empty-cache backoff, and all ID token claim rejections.
  - **Verification Command:** `devenv shell -- cargo test -p user_api oauth::tests`
  - **Dependencies:** Task 1, Task 4

- [ ] **Task 6: `POST /api/v1/users/oauth/google/exchange` & Registration Advisory Lock (`user_api`)**
  - **Scope:** M
  - **Description:** Create `app_api/user_api/src/apis/oauth.rs` and wire `POST /api/v1/users/oauth/google/exchange` in `app_api/user_api/src/apis/mod.rs`. Execute Google token exchange + JWKS verification *before* checking out a `PgPool` connection. Implement FR-5/FR-6/FR-7 resolution: `(provider, sub)` lookup -> `get_user_by_email_ci` -> `is_active && deleted_at.is_none()` check -> `PortalTarget::Admin` `portal_role` gate -> closed `(is_verified && is_password_pending)` fail-closed check -> `LinkConfirmationRequired` (`5m` `link_token`) -> `convert_unverified_booker_to_oauth_conn` -> first-time guest creation under `pg_advisory_xact_lock(hashtext('user_email'), hashtext($1))` + re-check + `23505` rollback & single retry (`user_pkey`/`user_slug_unique` retry up to `max_attempts`). Update `registration::create_user` in `app_api/user_api/src/apis/registration.rs` to acquire the same advisory lock *after* `bcrypt::hash` and check `get_user_by_email_ci`. Annotate with `#[instrument(skip_all)]` and emit `oauth_callback_total` / `oauth_jwks_refresh_total` counters. Add `TestPg` + `wiremock` P0/P1/concurrency (`tokio::join!` mixed-case `create_user` vs Google signup) tests in `oauth_tests.rs`.
  - **Files Touched:**
    - `app_api/user_api/src/apis/oauth.rs`
    - `app_api/user_api/src/apis/registration.rs`
    - `app_api/user_api/src/apis/mod.rs`
    - `app_api/user_api/src/apis/oauth_tests.rs`
  - **Acceptance Criteria:**
    - [ ] All FR-5, FR-6 (minting), and FR-7 branches behave as specified, including admin pre-check before `link_token` and `!locked!` closed quadrant.
    - [ ] Concurrent mixed-case `POST /api/v1/users` vs Google exchange produces exactly one `"user"` row.
    - [ ] `.sqlx/` metadata synced via `cargo sqlx prepare --workspace -- --all-targets`.
  - **Verification Command:** `devenv shell -- cargo test -p user_api oauth_exchange`
  - **Dependencies:** Task 3, Task 5

- [ ] **Task 7: `POST /api/v1/users/oauth/google/link-confirm` (`user_api`)**
  - **Scope:** S
  - **Description:** Implement `POST /api/v1/users/oauth/google/link-confirm` in `app_api/user_api/src/apis/oauth.rs` and mount it in `mod.rs`. Verify `link_token` (`purpose == "oauth_link"`, matching `portal`, `leeway <= 10s`), load `"user"`, verify `is_active && deleted_at.is_none() && is_verified && !is_password_pending` and (for `Admin`) `portal_role`, **release the `PgPool` connection before** running `tokio::task::spawn_blocking(|| bcrypt::verify(...))`, then open a short transaction (`SET LOCAL lock_timeout = '5s'`, `DbError::from_sqlx_contended`), lock `"user" FOR UPDATE`, re-verify all preconditions + `password_hash == checked_hash`, check `SELECT subject FROM user_identities WHERE user_id = $1 AND provider = $2` before `INSERT` (supporting clean idempotent self-relink without `25P02`), and map `uq_user_identities_provider_subject` vs `uq_user_identities_user_provider` `23505` errors. Add P0/P1/concurrency tests to `oauth_tests.rs`.
  - **Files Touched:**
    - `app_api/user_api/src/apis/oauth.rs`
    - `app_api/user_api/src/apis/mod.rs`
    - `app_api/user_api/src/apis/oauth_tests.rs`
  - **Acceptance Criteria:**
    - [ ] `PgPool` connection is released before `bcrypt::verify` and re-locked under `FOR UPDATE` afterward.
    - [ ] Both `409` uniqueness conflicts and `401`/`403` failure paths return structured `{ "code", "message" }` errors.
  - **Verification Command:** `devenv shell -- cargo test -p user_api oauth_link_confirm`
  - **Dependencies:** Task 5, Task 6

- [ ] **Task 8: `/api/v1/users/me/*` Identities & Portal-Aware Password Setup (`user_api`)**
  - **Scope:** M
  - **Description:** Nest `web::scope("/me").wrap(from_fn(api_core::auth::require_user))` inside `web::scope("/api/v1/users")` in `app_api/user_api/src/apis/mod.rs` with `GET /identities`, `POST /identities/google/link`, `DELETE /identities/{provider}`, and `POST /password-setup`. Verify `user.is_active && user.deleted_at.is_none()` on every `/me/*` handler. For `POST /me/identities/google/link`, complete Google HTTP calls before DB transaction, lock `"user" FOR UPDATE` with `from_sqlx_contended`, allow any Google email, and disambiguate `409` conflicts. Extend `account::request_password_reset` (`app_api/user_api/src/apis/account.rs`) and `POST /me/password-setup` to build `{GUEST_PORTAL_URL}/reset-password?token=...` vs `{ADMIN_BASE_URL}/reset-password?token=...` (returning `503 OAUTH_NOT_CONFIGURED` if target portal URL is missing in cloud; `has_recent_password_reset_conn` throttle returns `202 Accepted`; `EmailPublisher` spawns only after `tx.commit()`). Add P0/P1/concurrency (`tokio::join!` unlink) and `!locked!` legacy `401` tests to `oauth_tests.rs` and update `.sqlx/`.
  - **Files Touched:**
    - `app_api/user_api/src/apis/oauth.rs`
    - `app_api/user_api/src/apis/account.rs`
    - `app_api/user_api/src/apis/mod.rs`
    - `app_api/user_api/src/apis/oauth_tests.rs`
  - **Acceptance Criteria:**
    - [ ] All `/me/*` endpoints reject missing/invalid `Claims` (`401`) and inactive/deleted users.
    - [ ] `DELETE /me/identities/{provider}` returns `400` on invalid provider, `404` if unlinked, and `409 CANNOT_UNLINK_LAST_AUTH_METHOD` when last login method.
    - [ ] `POST /me/password-setup` and `PasswordResetRequest` target `GUEST_PORTAL_URL` or `ADMIN_BASE_URL` cleanly.
  - **Verification Command:** `devenv shell -- cargo test -p user_api oauth_me`
  - **Dependencies:** Task 3, Task 5

- [ ] **Task 9: Portal OAuth Cookie Signer, PKCE, Safe Redirect & API Client Methods (`web_client`)**
  - **Scope:** M
  - **Description:** Create `web_client/src/oauth.rs` (exported in `web_client/src/lib.rs`) containing `GoogleOAuthPortalConfig::from_env` (`GOOGLE_CLIENT_ID`, optional `GOOGLE_OAUTH_AUTH_URL` with Cloud Run startup abort, HSTS/cloud `ADMIN_BASE_URL` fail-closed logging `tracing::error!`, trailing-slash normalization), `OAuthCookieSigner` (deriving keys via `HMAC-SHA256(JWT_SECRET, OAUTH_STATE_DOMAIN)` and `OAUTH_LINK_DOMAIN`, signing/verifying `OAuthStateClaims` with `portal: PortalTarget` + `OAuthFlowIntent` + `SupportedLocale` and verifying `OAuthLinkClaims` with `leeway <= 10s`, manual redacting `Debug` on `OAuthStateClaims` & `OAuthCookieSigner`), PKCE S256 + CSPRNG `state`/`nonce`, `safe_oauth_redirect` (rejecting `/auth/google*`, `/logout`, external URLs, `//`, `/\`), and `build_google_authorize_url`. Add bounded `15s` timeout OAuth methods to `TopcoatApiClient` (`web_client/src/api_client.rs`, `web_client/src/client.rs`) with an OAuth-specific decoder preserving `ApiRejection` error codes across `400`/`401`/`403`/`404`/`409`/`502`/`503` without altering existing `decode_api`. Add DB-free unit tests.
  - **Files Touched:**
    - `web_client/src/oauth.rs`
    - `web_client/src/client.rs`
    - `web_client/src/api_client.rs`
    - `web_client/src/lib.rs`
  - **Acceptance Criteria:**
    - [ ] Cross-domain JWT verification (`oauth_state` vs `oauth_link` vs `ServiceJwt`) fails cleanly.
    - [ ] `OAuthUiError` / `ApiRejection` preserves backend error codes across all OAuth HTTP status codes.
    - [ ] `web_client` tests pass with `SQLX_OFFLINE=true` and zero DB dependencies.
  - **Verification Command:** `SQLX_OFFLINE=true cargo test -p web_client oauth`
  - **Dependencies:** Task 1, Task 6, Task 7, Task 8

- [ ] **Task 10: Shared Google Button, Connected Accounts Card, CSP Origin & L10n (`web_ui_common`)**
  - **Scope:** M
  - **Description:** Add `web_ui_common/src/components/domain/google_sign_in_button.rs` (inline Google G SVG, DaisyUI `btn btn-outline w-full`, hidden when `Option<GoogleOAuthPortalConfig>` is `None`) and `web_ui_common/src/components/domain/connected_accounts.rs` (shared Connected Accounts card with `POST /auth/google/link`, disconnect `POST` button disabled with explanation when `!has_password`, and "Set a password" `POST` action when `!has_password`), exported in `web_ui_common/src/components/domain/mod.rs`. Add `SecurityHeaders::with_google_oauth_origin(Option<String>)` in `web_ui_common/src/security_headers.rs` parsing via `url::Url` to emit strictly `scheme://host[:port]` into `form-action` (rejecting `;`, `,`, `'`, whitespace, `\r`, `\n`, `\t`), and updating the L191 early-return guard. Add `en`, `es`, and `fr` Fluent strings in `web_ui_common/src/l10n/{en,es,fr}/` and unit tests for guest/admin CSP combinations.
  - **Files Touched:**
    - `web_ui_common/src/components/domain/google_sign_in_button.rs`
    - `web_ui_common/src/components/domain/connected_accounts.rs`
    - `web_ui_common/src/components/domain/mod.rs`
    - `web_ui_common/src/security_headers.rs`
    - `web_ui_common/src/l10n/en/`
    - `web_ui_common/src/l10n/es/`
    - `web_ui_common/src/l10n/fr/`
  - **Acceptance Criteria:**
    - [ ] `SecurityHeaders::with_google_oauth_origin` works with and without storage/map overrides on both guest and admin policies, leaving `script-src 'self'` unchanged.
    - [ ] All shared `en`/`es`/`fr` Fluent keys resolve cleanly.
  - **Verification Command:** `SQLX_OFFLINE=true cargo test -p web_ui_common oauth`
  - **Dependencies:** Task 9

- [ ] **Task 11: Guest OAuth Login/Register/Callback, Interstitial & `EntryRedirect` (`web_ui_guest`)**
  - **Scope:** M
  - **Description:** Wire `Option<GoogleOAuthPortalConfig>` and `SecurityHeaders::with_google_oauth_origin(...)` in `web_ui_guest/src/main.rs`. Update `web_ui_guest/src/entry.rs` to exclude `/auth/google` from `EntryRedirect::is_redirectable` so unconfigured `/auth/google*` routes return a direct `StatusCode::NOT_FOUND` (never `302 /en/auth/google*`). Add `start_guest_session_with_locale(cx, &user, oauth_locale)` in `web_ui_guest/src/support.rs` preserving `es`/`fr` across unprefixed callbacks. Create `web_ui_guest/src/pages/oauth.rs` (`GET /auth/google`, `POST /auth/google/link`, `GET /auth/google/callback`, `GET`/`POST /{locale}/auth/link-google`) with unconditional `op_oauth_state` removal (matching `Path` & `Secure = hsts || is_https(cx)`), closed `OAuthUiError` mapping, tight `Path=/{locale}/auth/link-google` `op_oauth_link` verification (claim-sourced email on `GET`, `safe_oauth_redirect` + terminal error on `POST`), and checkout `redirect` percent-encoding via `common::query::urlencode`. Update `web_ui_guest/src/pages/auth.rs` (`?reset=1` notice on `LoginQuery`, Google button, `OAuthUiError` banner), `register.rs`, and `web_ui_guest/src/l10n/{en,es,fr}/`.
  - **Files Touched:**
    - `web_ui_guest/src/pages/oauth.rs`
    - `web_ui_guest/src/pages/auth.rs`
    - `web_ui_guest/src/pages/register.rs`
    - `web_ui_guest/src/pages/mod.rs`
    - `web_ui_guest/src/entry.rs`
    - `web_ui_guest/src/support.rs`
    - `web_ui_guest/src/main.rs`
    - `web_ui_guest/src/l10n/{en,es,fr}/`
  - **Acceptance Criteria:**
    - [ ] Unprefixed callback preserves `es`/`fr` `op_locale` and `preferred_locale` backfill.
    - [ ] Unconfigured `/auth/google*` returns `404` directly without `EntryRedirect`.
    - [ ] `op_oauth_link` never appears in HTML hidden inputs and `GET` verifies the cookie before rendering email.
  - **Verification Command:** `SQLX_OFFLINE=true cargo test -p web_ui_guest oauth`
  - **Dependencies:** Task 9, Task 10

- [ ] **Task 12: Guest Profile Connected Accounts, Mononym Fix, `/{locale}/reset-password`, SEO & L10n Gates (`web_ui_guest`)**
  - **Scope:** M
  - **Description:** Update `web_ui_guest/src/pages/profile.rs` to remove HTML `required=(true)` and Rust `|| last.is_empty()` for mononym users, embed `connected_accounts`, and add `POST /{locale}/profile/identities/google/unlink` + `POST /{locale}/profile/password-setup`. Create `web_ui_guest/src/pages/password_reset.rs` (`#[page("/{locale}/reset-password")]` and `#[page(POST "/{locale}/reset-password")]`, expired-token link -> `/{locale}/login`, redirecting to `/{locale}/login?reset=1` on success). Update `web_ui_guest/src/seo/mod.rs` (`UNPREFIXED_PRIVATE` += `"/auth/google"`, `LOCALIZED_PRIVATE` += `"/auth/link-google"`, `"/reset-password"` with `// l10n-allow: robots rule`), `seo/seo_tests.rs`, and `web_ui_guest/src/l10n_tests.rs` (`UNPREFIXED`, `GUEST_SEGMENTS` += `"auth"`, `"reset-password"`, `COMMON_GUEST_FILES`). Add guest portal integration tests in `web_ui_guest/tests/oauth.rs`.
  - **Files Touched:**
    - `web_ui_guest/src/pages/profile.rs`
    - `web_ui_guest/src/pages/password_reset.rs`
    - `web_ui_guest/src/pages/mod.rs`
    - `web_ui_guest/src/seo/mod.rs`
    - `web_ui_guest/src/seo/seo_tests.rs`
    - `web_ui_guest/src/l10n_tests.rs`
    - `web_ui_guest/src/l10n/{en,es,fr}/`
    - `web_ui_guest/tests/oauth.rs`
  - **Acceptance Criteria:**
    - [ ] Mononym Google guest (`last_name = ""`) saves profile currency/language updates cleanly.
    - [ ] `/reset-password?token=...` resolves via `EntryRedirect` to `/{locale}/reset-password?token=...` and completes password setup.
    - [ ] `cargo test -p web_ui_guest l10n_tests`, `seo` tests, and `(cd web_ui_guest && topcoat l10n check)` all pass.
  - **Verification Command:** `SQLX_OFFLINE=true cargo test -p web_ui_guest --test oauth && SQLX_OFFLINE=true cargo test -p web_ui_guest l10n_tests && SQLX_OFFLINE=true cargo test -p web_ui_guest seo && (cd web_ui_guest && topcoat l10n check)`
  - **Dependencies:** Task 11

- [ ] **Task 13: Admin OAuth Login/Callback, Interstitial & Minimal `/account` Page (`web_ui_admin`)**
  - **Scope:** M
  - **Description:** Wire `Option<GoogleOAuthPortalConfig>` and `SecurityHeaders::with_google_oauth_origin(...)` in `web_ui_admin/src/main.rs`. Add Google Sign-In button (`urlencode` on `redirect`) and closed `OAuthUiError` banner to `web_ui_admin/src/pages/auth.rs`. Create `web_ui_admin/src/pages/oauth.rs` (`GET /auth/google`, `POST /auth/google/link`, `GET /auth/google/callback`, `GET /auth/link-google`, `POST /auth/link-google`) enforcing `portal_role` + `start_admin_session`, redirecting profile-link success directly to `/account`. Create `web_ui_admin/src/pages/account.rs` (`#[page("/account")]`, `#[page(POST "/account/unlink/google")]`, `#[page(POST "/account/password-setup")]` guarded by `require_admin(cx)`), link it from `web_ui_common/src/shell_admin.rs`'s header next to the user summary / Sign out form, and permit `/account` in `web_ui_admin/src/support.rs::post_login_target` for `AdminRole::Staff` (`safe == "/account" || safe.starts_with("/account?") || safe.starts_with("/account#")`). Add admin integration tests (including HSTS missing `ADMIN_BASE_URL` disablement test) in `web_ui_admin/tests/oauth.rs`.
  - **Files Touched:**
    - `web_ui_admin/src/pages/oauth.rs`
    - `web_ui_admin/src/pages/auth.rs`
    - `web_ui_admin/src/pages/account.rs`
    - `web_ui_admin/src/pages/mod.rs`
    - `web_ui_admin/src/support.rs`
    - `web_ui_admin/src/main.rs`
    - `web_ui_common/src/shell_admin.rs`
    - `web_ui_admin/tests/oauth.rs`
  - **Acceptance Criteria:**
    - [ ] Pre-existing `staff`/`host`/`admin`/`superadmin` sign-in succeeds; `booker` or unknown Google accounts are rejected (`403`) without interstitial.
    - [ ] `/account` renders Connected Accounts, links/unlinks Google, triggers password setup, and is reachable by `AdminRole::Staff`.
    - [ ] HSTS mode with missing `ADMIN_BASE_URL` disables Google OAuth and logs `tracing::error!`.
  - **Verification Command:** `SQLX_OFFLINE=true cargo test -p web_ui_admin --test oauth && (cd web_ui_admin && topcoat l10n check)`
  - **Dependencies:** Task 9, Task 10

- [ ] **Task 14: Playwright Mock OIDC E2E, CI/CD Workflow, Docs Sync & Full Workspace Sanity Gate**
  - **Scope:** M
  - **Description:** Build `playwright/e2e/setup/oidc-fixture-server.ts` (using `node:crypto`, mirroring `ical-fixture-server.ts`) and wire `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET`, `GOOGLE_OAUTH_AUTH_URL`, `GOOGLE_OAUTH_TOKEN_URL`, `GOOGLE_JWKS_URL`, and `ADMIN_BASE_URL` into `playwright/e2e/setup/global-setup.ts`, `playwright/playwright.config.ts`, and `devenv.nix` (local-only). Create `playwright/e2e/guest-portal/oauth.spec.ts` covering guest `/en/` & `/es/` register/login, checkout `?redirect=...` continuity, interstitial confirm, profile link → `/reset-password` → unlink, admin `/login` + `/account` link/unlink, and strict CSP zero-violation assertions (`POST /auth/google/link`). Update `.github/workflows/cicd_full_stack.yml` (`configure-email-links` propagating `GUEST_PORTAL_URL` to `user-api` and `ADMIN_BASE_URL` to `web-ui-admin`, guarding missing peer portals). Update `docs/ENVIRONMENT.md` and `docs/ARCHITECTURE.md`, and run all `CONSTRAINTS.md` §2 workspace gates.
  - **Files Touched:**
    - `playwright/e2e/setup/oidc-fixture-server.ts`
    - `playwright/e2e/setup/global-setup.ts`
    - `playwright/playwright.config.ts`
    - `devenv.nix`
    - `playwright/e2e/guest-portal/oauth.spec.ts`
    - `.github/workflows/cicd_full_stack.yml`
    - `docs/ENVIRONMENT.md`
    - `docs/ARCHITECTURE.md`
  - **Acceptance Criteria:**
    - [ ] All Playwright Chromium OAuth E2E tests pass with zero CSP violations.
    - [ ] `cicd_full_stack.yml`, `docs/ENVIRONMENT.md`, and `docs/ARCHITECTURE.md` match Spec 107.
    - [ ] All `CONSTRAINTS.md` §2 gates pass (`fmt`, `check`, `clippy -D warnings -D missing_docs`, panic & `env::var` scans, split backend/UI test suites, `sqlx prepare --workspace --check`, `topcoat l10n check`, `l10n_tests`, `cargo audit`).
  - **Verification Command:** `cargo fmt --check && SQLX_OFFLINE=true cargo check --workspace --all-features --tests && SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D warnings -D missing_docs && ! rg -q "\.(unwrap|expect)\(" app_api/ common/ db_core/ web_client/src web_ui_common/src web_ui_guest/src web_ui_admin/src && ! rg -q 'env::var\("[A-Z0-9_]+"\)' app_api/ common/ db_core/ && devenv shell -- cargo test --verbose --workspace --exclude web_client --exclude web_ui_common --exclude web_ui_guest --exclude web_ui_admin && SQLX_OFFLINE=true cargo test -p web_client -p web_ui_common -p web_ui_guest -p web_ui_admin --verbose && devenv shell -- cargo sqlx prepare --workspace --check && (cd web_ui_guest && topcoat l10n check) && (cd web_ui_admin && topcoat l10n check) && cargo audit`
  - **Dependencies:** Task 12, Task 13
