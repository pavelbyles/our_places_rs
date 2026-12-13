# Spec 107: Social Login with Google (OAuth 2.0 / OIDC)

> **Base branch**: `dev`
> **Engineering Review Status**: LOCKED
> **Review Date**: 2026-12-12
> **Review Panel**: Lead Architect, Edge Case Analyst, Security Reviewer, DB Guardian, QA Strategist
> **Source intent**: [`docs/intent/intent-107-feat-social-login-with-google.md`](../intent/intent-107-feat-social-login-with-google.md) (approved & EGM-reviewed 2026-12-12)
> **Stage 2 decisions**: (1) Add localized `/{locale}/reset-password` to `web_ui_guest` (with unprefixed `/reset-password?token=...` resolving via `EntryRedirect` per [Spec 108](./spec-108-feat-i18n-support.md) FR-5) and extend `account_action_token` password-reset/setup links to target either `guest` or `admin`; (2) Add a minimal `/account` ("Connected Accounts") page in `web_ui_admin` linked from the `shell_admin.rs` header so `staff`, `host`, `admin`, and `superadmin` users can link/unlink Google and trigger initial password setup directly inside the admin portal.
> **Dependencies**: Zero new production crates required — reuses `reqwest = "0.13.5"`, `jsonwebtoken = "12.0.0"` (`aws_lc_rs`, `jwk::JwkSet`), `hmac = "0.13.0"`, `sha2 = "0.11.2"`, `base64 = "0.23.1"`, and `subtle = "2.6.1"` already in `Cargo.toml`. Add `wiremock` and `aws-lc-rs` to `app_api/user_api/Cargo.toml` `[dev-dependencies]` (both already present in `Cargo.lock`; zero new crates added to `Cargo.lock`).

---

## Overview

Guests currently must complete a password and 6-character email OTP registration flow before signing in, checking out, managing bookings, or messaging hosts. This specification adds redirect-based **Google Sign-In (OAuth 2.0 / OpenID Connect)** across:

1. **Guest portal (`web_ui_guest`)**: "Continue with Google" on `/{locale}/login` and `/{locale}/register`, checkout `redirect` preservation across the OAuth round-trip, localized interstitial password confirmation for linking existing verified password accounts, "Connected Accounts" management on `/{locale}/profile`, and localized `/{locale}/reset-password` for initial password setup.
2. **Admin portal (`web_ui_admin`)**: "Continue with Google" on `/login` strictly for pre-existing `staff`, `host`, `admin`, and `superadmin` accounts (no auto-registration), interstitial password confirmation for existing verified password accounts, and a minimal `/account` ("Connected Accounts") page.
3. **Backend & Shared Crates (`app_api/user_api`, `api_core`, `db_core`, `common`, `web_client`, `web_ui_common`)**: Back-channel authorization code exchange and JWKS-backed ID token verification isolated inside private `user_api`, immutable `(provider, subject)` persistence in `user_identities`, reuse of the existing `!locked!` passwordless sentinel, structured `{ "code", "message" }` OAuth errors, and domain-separated HS256 signed cookies in `web_client`.

**Target Personas**: Guests (`en`, `es`, `fr`); Staff, Hosts, and Administrators (`en` only).

```mermaid
sequenceDiagram
    actor B as Browser
    participant P as Portal (web_ui_* / web_client)
    participant G as Google OAuth & JWKS
    participant U as user_api (private)
    participant DB as PostgreSQL (db_core)

    B->>P: GET /auth/google (login/register) or POST /auth/google/link (profile)
    P->>P: Generate PKCE S256, state, nonce; validate next; pack locale & flow
    P-->>B: 302 Google Authorize + Set-Cookie op_oauth_state (HttpOnly, HS256, 10m TTL)
    B->>G: User authenticates & consents
    G-->>B: 302 /auth/google/callback?code=...&state=...
    B->>P: GET /auth/google/callback
    P->>P: Verify & clear op_oauth_state; check state & safe_redirect(next)
    P->>U: IAM-authenticated exchange (code, code_verifier, nonce, portal, link_user_id?)
    U->>G: POST token endpoint (GOOGLE_CLIENT_SECRET + allowlisted redirect_uri)
    G-->>U: ID token (RS256 JWT)
    U->>G: Lazy GET JWKS (shared cache + single-flight Mutex; 60s kid-miss cooldown)
    U->>U: Verify iss, aud, exp, iat, nbf, nonce, RS256 signature, email_verified
    U->>DB: Resolve/create/link user & user_identities
    alt Verified password account needs link confirmation
        U-->>P: link_confirmation_required + 5m signed link_token
        P-->>B: 302 /{locale}/auth/link-google + Set-Cookie op_oauth_link (HttpOnly, scoped Path, 5m TTL)
        B->>P: POST password confirmation (Topcoat origin check)
        P->>U: Verify link_token + bcrypt (outside tx) & attach user_identities
    end
    U-->>P: Authenticated UserResponse
    P->>U: Create session row (user_api /sessions)
    P->>P: Mint short-lived HS256 ServiceJwt (web_client) & set session + locale cookies
    P-->>B: 302 validated next (or portal home under active locale)
```

---

## Requirements

### Functional Requirements

**FR-1: Feature Toggle, Cloud Run Safety & `EntryRedirect` 404 Fix.**
- On `web_ui_guest` and `web_ui_admin`, Google Sign-In is enabled if and only if `GOOGLE_CLIENT_ID` is set and non-whitespace. When unset or blank (e.g., ephemeral Cloud Run branch deploys), portals omit the "Continue with Google" UI and return a **direct `StatusCode::NOT_FOUND` response** (bypassing Topcoat's `NotFoundError`, and excluding `/auth/google` from `EntryRedirect::is_redirectable` in `web_ui_guest/src/entry.rs`) so `/auth/google*` returns `404` instead of `302 /en/auth/google*`.
- On `web_ui_admin`, when `GOOGLE_CLIENT_ID` is set and `ENABLE_HSTS=true` (or `K_SERVICE` is set), refuse silent fallback to `http://localhost:3012` for `ADMIN_BASE_URL`; instead disable Google OAuth and log `tracing::error!`. Normalize trailing slashes on `GUEST_PORTAL_URL` and `ADMIN_BASE_URL` consistently across portals and `user_api`.
- On `user_api`, Google OAuth endpoints require non-whitespace `GOOGLE_CLIENT_ID` and `GOOGLE_CLIENT_SECRET`; otherwise `user_api` returns `503 Service Unavailable` with `{ "code": "OAUTH_NOT_CONFIGURED", "message": "..." }`.
- **Cloud Run startup safety & deploy ordering**: Refuse `user_api` (and portal) startup when `K_SERVICE` is set or `RUN_ENV=Production` if any OAuth endpoint test override env var (`GOOGLE_OAUTH_TOKEN_URL`, `GOOGLE_JWKS_URL`, `GOOGLE_OAUTH_AUTH_URL`) is set. For `GUEST_PORTAL_URL` and `ADMIN_BASE_URL` on `user_api` in cloud (`K_SERVICE` set or `RUN_ENV=Production`), **never** fall back to `localhost` AND **never** crash startup (because `.github/workflows/cicd_full_stack.yml` deploys `user-api` in `deploy-api` before `deploy-web-ui-guest`/`deploy-web-ui-admin` and `configure-email-links`); instead, fail closed per portal at request time (`tracing::error!` + `503 OAUTH_NOT_CONFIGURED` / `503 SERVICE_UNAVAILABLE`).

**FR-2: OAuth Initiation, Typestate Cookie, URL Encoding & `Secure` Flag.**
- **Authorization endpoint**: Optional `GOOGLE_OAUTH_AUTH_URL` env override (default `https://accounts.google.com/o/oauth2/v2/auth`, forbidden when `K_SERVICE` is set or `RUN_ENV=Production`) enables local mock OIDC E2E testing.
- **Login / Registration initiation**: `GET /auth/google` (optional query params `redirect` and, on guest, `locale`). Using plain `GET` navigation keeps `form-action 'self'` CSP unchanged on login/register pages.
- **Profile-link initiation**: `POST /auth/google/link` (requires signed-in session; protected by Topcoat's default cross-origin policy).
- On initiation, the portal generates 32 CSPRNG bytes each for `code_verifier` (base64url no-pad; `code_challenge = BASE64URL_NOPAD(SHA256(code_verifier))`, `code_challenge_method = S256`), `state` (base64url no-pad), and `nonce` (base64url no-pad).
- **Locale & `redirect` validation**:
  - Parse `locale` on `web_ui_guest` strictly as `common::locale::SupportedLocale` (falling back to `SupportedLocale::En` if absent/invalid so unvalidated input never enters `Set-Cookie` or `Location`).
  - Sanitize `redirect` via `web_client::redirect::safe_redirect` AND reject `/auth/google*` and `/logout` targets to prevent redirect loops (empty/rejected values fall back to `/{locale}` on guest, `/` on admin).
  - Percent-encode `redirect` and `next` query arguments using `common::query::urlencode` when building `/auth/google?redirect=...` or `/{locale}/auth/link-google?next=...` links so multi-parameter checkout URLs (`&check_out=...`) never truncate.
- **Typestate `OAuthStateClaims` & cookie**: Pack `{ purpose: "oauth_state", portal: PortalTarget, state, nonce, code_verifier, next, locale: SupportedLocale, flow: OAuthFlowIntent, exp: now + 600 }` — where `OAuthFlowIntent` is a tagged enum `Login | Link { initiating_user_id: Uuid }` so a link flow without `initiating_user_id` is unrepresentable, and `portal` binds cross-portal separation — signed as HS256 JWT (`leeway <= 10s` on decode) using `HMAC-SHA256(JWT_SECRET, "our_places:oauth_state:v1")`. Set cookie `op_oauth_state` (`HttpOnly`, `SameSite=Lax`, `Path=/auth/google`, `Max-Age=600`, `Secure = hsts || is_https(cx)`).
- Redirect `302` to configured `GOOGLE_OAUTH_AUTH_URL` with `client_id`, `redirect_uri`, `response_type=code`, `scope=openid email profile`, `state`, `nonce`, `code_challenge`, `code_challenge_method=S256`, and `prompt=select_account`.

**FR-3: Unprefixed Callback, Closed Error Enum & Bounded Portal Timeout.**
- Both portals register `GET /auth/google/callback` (unprefixed on `web_ui_guest`, marked `// l10n-allow` and `noindex`, consistent with [Spec 108](./spec-108-feat-i18n-support.md) FR-4).
- Every callback request immediately clears `op_oauth_state` with exact matching attributes (`Path=/auth/google`, `HttpOnly`, `SameSite=Lax`, `Secure = hsts || is_https(cx)`, `Max-Age=0`), including when `parse_query_params` fails (e.g., malformed/duplicate params) or Google returns `?error=...` (e.g., `access_denied`).
- **Closed `?oauth_error=...` enum**: Portals map all OAuth errors through a closed `OAuthUiError` enum to static/Fluent messages (never echoing raw query text into HTML alert banners).
- **State & link-session verification**: Verify `op_oauth_state` JWT (`purpose == "oauth_state"`, `leeway <= 10s`), constant-time compare query `state` against `cookie.state` (`subtle::ConstantTimeEq`). For `OAuthFlowIntent::Link { initiating_user_id }`:
  - If the caller has no active session, redirect to login (`/{locale}/login` or `/login`).
  - If the active session's user ID differs from `initiating_user_id`, redirect to `/{locale}/profile` (guest) or `/account` (admin) with an error banner.
  - On admin link success, redirect directly to `/account` (never via `post_login_target`, which routes `AdminRole::Staff` to `/admin/turnovers`).
- **Bounded portal timeout**: `web_client` OAuth calls to `user_api` use a dedicated `reqwest` timeout of `15s` (never inheriting `AuthenticatedClient`'s unbounded `Client::new()`).

**FR-4: Shared `GoogleOAuthService`, Safe JWKS Cache, Redirect/Size Limits & Claim Sanitization (`user_api`).**
- `user_api` constructs `GoogleOAuthService` (shared `reqwest::Client` + `JwksCache`) **once** in `user_api/src/main.rs` and injects it via `web::Data` (never inside `configure_routes`, which Actix runs once per worker thread).
- `user_api` is the sole holder of `GOOGLE_CLIENT_SECRET`, deriving `redirect_uri` strictly from normalized `GUEST_PORTAL_URL` + `/auth/google/callback` (guest) or `ADMIN_BASE_URL` + `/auth/google/callback` (admin).
- `reqwest::Client` enforces `connect_timeout = 3s`, `timeout = 6s` (worst-case token + JWKS `<= 12s`, fitting within portal's `15s` timeout), `reqwest::redirect::Policy::none()`, and a `256 KB` max response body cap enforced via a bounded `response.chunk().await` streaming loop (not `Content-Length` alone). All external HTTP calls complete **before** checking out a `PgPool` connection.
- Token endpoint error mapping: map Google `400 invalid_grant` to `401 OAUTH_CODE_INVALID_OR_EXPIRED` and `5xx`/timeouts to `502 OAUTH_TOKEN_EXCHANGE_FAILED`; log only HTTP status and structured Google `error` code (never raw token response bodies).
- **JWKS cache (`RwLock<JwksState>` + single-flight `tokio::sync::Mutex<()>`)**:
  - Zero network calls at `user_api` startup (`< 300 ms` Cloud Run cold start).
  - Never hold the `RwLock` write guard across `.await` network I/O; acquire the refresh `Mutex`, double-check freshness, fetch outside the `RwLock`, then swap state cleanly.
  - Honor `Cache-Control: max-age` clamped `[300s, 86400s]` with a `3600s` fallback; no background refresh tasks.
  - Retain stale keys on transient fetch failure. Reject ID tokens missing a `kid` header before any JWKS refresh; guard on-demand `kid`-miss refresh with a `60s` cooldown when keys are already cached, and a `5s` failed-refresh backoff when the cache is empty (so a cold-start blip does not lock out Google sign-in for 60s).
- **ID token & claim validation/sanitization**:
  - Verify RS256 signature against JWKS; enforce `iss` in `{"https://accounts.google.com", "accounts.google.com"}`, `aud == GOOGLE_CLIENT_ID`, `exp` (`60s` leeway), `iat` (`<= 300s` in future), `validate_nbf = true`, `nonce` (`subtle::ConstantTimeEq`), `sub` non-empty (`<= 255` chars, no control/NUL chars), `email_verified == true` (`401 OAUTH_EMAIL_UNVERIFIED` otherwise).
  - Normalize `email = email.trim().to_lowercase()`, reject if empty, `> 255` chars, or containing control/NUL chars.
  - Strip control/NUL chars from `given_name`, `family_name`, and `name`; build `first_name` / `last_name` (from `given_name`/`family_name`, fallback to splitting `name` on first whitespace, else email local-part + `""`) and truncate each on UTF-8 char boundaries to `<= 100` chars.
  - Validate `preferred_locale` via `locale_field()` before DB writes. Enforce max lengths (`<= 2048` bytes) on OAuth DTO input fields (`code`, `code_verifier`, `nonce`).

**FR-5: Identity Resolution, Closed Quadrant, Case-Insensitive Lookup & First-Time Guest Sign-In.**
1. **Identity lookup**: Query `user_identities` by `(provider = 'google', subject = sub)` via compile-time `sqlx::query!` flat aliased projection assembled into `(User, UserIdentity)`. Reject `401` if `!user.is_active` or `user.deleted_at.is_some()`. For `PortalTarget::Admin`, verify `portal_role` (`staff`, `host`, `admin`, `superadmin`) before returning `200`; reject `booker`-only accounts with `403 OAUTH_ADMIN_ACCOUNT_REQUIRED`.
2. **Email lookup**: If no `user_identities` row matches, query `db_core::user::get_user_by_email_ci` (`WHERE LOWER(email) = $1 ORDER BY created_at ASC LIMIT 1`, backed by `idx_user_email_lower`) using normalized lowercase `email`. Reject `401` if `!is_active` or `deleted_at.is_some()`.
3. **Closed verified-passwordless quadrant (`is_verified == true && is_password_pending(&user.password_hash)`)**: Never auto-link and never mint a `link_token`. On `PortalTarget::Admin`, verify `portal_role` eligibility first (`403 OAUTH_ADMIN_ACCOUNT_REQUIRED` if ineligible); otherwise if the user already has a Google identity linked in `user_identities`, return `409 OAUTH_PROVIDER_ALREADY_LINKED`, else return `403 OAUTH_ACCOUNT_NOT_ELIGIBLE` (e.g., verified `!locked!` invited staff must set a password or link from `/account`).
4. **No matching user + `PortalTarget::Admin`**: Reject `403 OAUTH_ADMIN_ACCOUNT_REQUIRED` (no auto-registration).
5. **No matching user + `PortalTarget::Guest`**: Inside a single DB transaction (`SET LOCAL lock_timeout = '5s'`, `DbError::from_sqlx_contended`):
   - Acquire `SELECT pg_advisory_xact_lock(hashtext('user_email'), hashtext($1))` on the normalized lowercase email to serialize concurrent mixed-case signups, and immediately re-check `find_user_by_identity` / `get_user_by_email_ci` under the lock (also acquire the same advisory lock and check `get_user_by_email_ci` inside `registration::create_user` in `app_api/user_api/src/apis/registration.rs` so concurrent mixed-case password registration and Google sign-in cannot create duplicate `"user"` rows).
   - Create `"user"` (`id = Uuid::now_v7()`, normalized lowercase `email`, `is_verified = true`, `is_active = true`, `roles = [UserRole::Booker]`, `password_hash = locked_password_sentinel()`, sanitized `first_name`/`last_name`, `default_currency = "USD"`, `preferred_locale`, ignoring `picture`), `INSERT INTO booker_profiles`, and insert `user_identities`.
   - **Unique constraint (`23505`) recovery**: On `user_email_key`, `uq_user_identities_provider_subject`, or `uq_user_identities_user_provider`, explicitly roll back the aborted transaction (`25P02`) and re-run the full resolution pass (Step 1 → Step 2) once; retry `user_pkey` and `user_slug_unique` collisions up to `max_attempts` (matching `registration.rs`).
   - Relax `web_ui_guest/src/pages/profile.rs` (both HTML `required` attribute and Rust `|| last.is_empty()` check) to permit an empty `last_name` so mononym Google guests can still update currency, language, or phone settings.

**FR-6: Verified Password Account Interstitial Link Confirmation.**
- If email lookup matches an existing user with `is_verified == true && !is_password_pending(&user.password_hash)`:
  - For `PortalTarget::Admin`, verify `portal_role` eligibility **before** issuing a `link_token` (`403 OAUTH_ADMIN_ACCOUNT_REQUIRED` if ineligible).
  - Mint a 5-minute HS256 `link_token` (`leeway <= 10s` on decode) signed with `HMAC-SHA256(JWT_SECRET, "our_places:oauth_link:v1")` carrying `{ purpose: "oauth_link", user_id, provider: "google", subject, provider_email, portal, exp: now + 300 }` and return `200 OAuthExchangeResponse::LinkConfirmationRequired { link_token, email }`.
- Portal stores `link_token` in cookie `op_oauth_link` scoped tightly to `Path=/{locale}/auth/link-google` (guest) or `Path=/auth/link-google` (admin) with `HttpOnly`, `SameSite=Lax`, `Secure = hsts || is_https(cx)`, `Max-Age=300` (never in hidden HTML inputs) and redirects `303` to `/{locale}/auth/link-google?next=...` (guest) or `/auth/link-google?next=...` (admin).
- `GET` on `/auth/link-google` MUST verify `op_oauth_link` (`purpose == "oauth_link"`, matching `portal`, valid `exp`) and display the email strictly from the verified cookie claims (clearing any invalid/expired `op_oauth_link` with matching `Path` and redirecting to login with error).
- `POST` on `/auth/link-google` re-validates `next` with `safe_oauth_redirect` (and `post_login_target` on admin), clears `op_oauth_link` with matching `Path` and attributes on both `action = "cancel"` and `action = "confirm"` (and on any error), and on confirmation failure redirects to login with a closed `OAuthUiError` (or renders a terminal error card without the form) so users cannot re-submit an empty-cookie form.
- `POST /api/v1/users/oauth/google/link-confirm` in `user_api`:
  1. Verify `link_token` (`purpose == "oauth_link"`, matching `portal`).
  2. Load `"user"` by `user_id` and check `is_active && deleted_at.is_none() && is_verified && !is_password_pending(&user.password_hash)` and (for `Admin`) `portal_role`, then **release the `PgPool` connection before** running `tokio::task::spawn_blocking(|| bcrypt::verify(...))`.
  3. Open a short transaction (`SET LOCAL lock_timeout = '5s'`, `DbError::from_sqlx_contended`), lock `"user"` `FOR UPDATE`, re-verify `is_active`, `deleted_at.is_none()`, `is_verified`, `!is_password_pending`, `password_hash == checked_hash`, and `portal_role`; if handling idempotent self-relink, check `SELECT subject FROM user_identities WHERE user_id = $1 AND provider = $2` *before* `INSERT` (never querying on an aborted transaction after `23505`):
     - Map `uq_user_identities_provider_subject` `23505` to `409 OAUTH_IDENTITY_ALREADY_LINKED`.
     - Map `uq_user_identities_user_provider` `23505` to `409 OAUTH_PROVIDER_ALREADY_LINKED`.

**FR-7: Unverified Account Auto-Conversion (`booker` Only, TOCTOU & Hijack Safe).**
- If email lookup matches an existing user with `is_verified == false`:
  - Reject immediately with `403 OAUTH_ACCOUNT_NOT_ELIGIBLE` if `portal == PortalTarget::Admin` or `user.roles != vec![UserRole::Booker]`.
  - Inside `convert_unverified_booker_to_oauth_conn` (`SET LOCAL lock_timeout = '5s'`, `DbError::from_sqlx_contended`):
    1. Acquire `SELECT ... FROM "user" WHERE id = $1 FOR UPDATE` **first** on the transaction connection.
    2. Re-verify on the locked row: `current.is_active && current.deleted_at.is_none() && !current.is_verified && current.email.eq_ignore_ascii_case(&normalized_email) && current.roles == vec![UserRole::Booker]`, AND `NOT EXISTS (SELECT 1 FROM user_identities WHERE user_id = $1)` AND `NOT EXISTS (SELECT 1 FROM user_history WHERE user_id = $1 AND is_verified = TRUE)` (prevents `update_user_email` hijack of previously verified accounts). If any precondition fails, roll back and return `403 OAUTH_ACCOUNT_NOT_ELIGIBLE`.
    3. Call `record_user_history(&mut tx, &current)` to snapshot pre-conversion state.
    4. Revoke all active sessions via new transactional `db_core::sessions::delete_user_sessions_conn(&mut tx, current.id)` (never checking out a second pool connection).
    5. Mark all open `account_action_token` rows (`used_at IS NULL`) for `current.id` as used.
    6. `INSERT INTO booker_profiles (user_id) VALUES ($1) ON CONFLICT (user_id) DO NOTHING`.
    7. Clear `verification_code` / `verification_code_expires_at`, set `password_hash = locked_password_sentinel()`, overwrite `first_name` and `last_name` with sanitized Google claims, set `is_verified = true`, set `preferred_locale` if `None`, and insert `user_identities`.

**FR-8: Unified Sessions, JWTs & Locale-Safe Checkout Continuity.**
- On guest authentication (`Authenticated`), pass the verified `SupportedLocale` from `op_oauth_state` into `start_guest_session_with_locale(cx, &user, oauth_locale)` so unprefixed `/auth/google/callback` (which runs under `PinLocale::new(En)`) backfills `preferred_locale` (when `None`) and sets `op_locale` to the user's active locale (`es`/`fr`/`en`) instead of overwriting with `"en"`. Empty/root `safe_redirect(&next)` resolves to `/{oauth_locale}`.
- On admin authentication, resolve `portal_role(&user)`, call `start_admin_session(cx, &user, role)`, and redirect `303` to `post_login_target(role, &next)`.

**FR-9: Profile Connected Accounts (Link & Unlink under `/api/v1/users/me` Scope).**
- Nest `web::scope("/me").wrap(from_fn(api_core::auth::require_user))` inside `web::scope("/api/v1/users")` in `user_api/src/apis/mod.rs` (ensuring prefix routing never shadows it). Every `/me/*` handler verifies `user.is_active && user.deleted_at.is_none()`.
- `GET /api/v1/users/me/identities`: returns `AccountIdentitiesResponse { has_password: bool, identities: Vec<LinkedIdentitySummary> }`.
- `POST /api/v1/users/me/identities/google/link`: completes Google code exchange + ID token verification (`email_verified == true`) before acquiring a DB connection, then opens a transaction (`SET LOCAL lock_timeout = '5s'`, `DbError::from_sqlx_contended`), locks `"user"` `FOR UPDATE`, verifies `is_active && deleted_at.is_none()`, and inserts `user_identities` (any Google email allowed). Disambiguates `uq_user_identities_provider_subject` (`409 OAUTH_IDENTITY_ALREADY_LINKED`) and `uq_user_identities_user_provider` (`409 OAUTH_PROVIDER_ALREADY_LINKED`).
- `DELETE /api/v1/users/me/identities/{provider}`: inside a transaction (`SET LOCAL lock_timeout = '5s'`, `DbError::from_sqlx_contended`), locks `"user"` `FOR UPDATE`, verifies `is_active && deleted_at.is_none()`, locks `SELECT provider FROM user_identities WHERE user_id = $1 FOR UPDATE`, returns `404` (`OAUTH_IDENTITY_NOT_FOUND`) if `{provider}` is absent **before** checking `!is_password_pending(&user.password_hash) || other_identities > 0`, returning `409` (`CANNOT_UNLINK_LAST_AUTH_METHOD`) if no other login method remains, otherwise deleting the row.

**FR-10: Initial Password Setup for Passwordless Users & Guest `/reset-password`.**
- Add `#[serde(default)] portal: Option<PortalTarget>` to `PasswordResetRequest` (defaulting to `PortalTarget::Admin` for backwards compatibility).
- Add `POST /api/v1/users/me/password-setup` (under `/me` `require_user` scope): verifies `is_active && deleted_at.is_none()`, executes `has_recent_password_reset_conn` (returning consistent `202 Accepted` `{ "status": "accepted" }` when throttled), `issue_action_token_conn`, and `insert_email_outbox_conn` in one transaction, and spawns `EmailPublisher::publish_email_event` only *after* `tx.commit()`.
  - `PortalTarget::Admin`: `{ADMIN_BASE_URL}/reset-password?token={raw_token}`.
  - `PortalTarget::Guest`: `{GUEST_PORTAL_URL}/reset-password?token={raw_token}` (unprefixed, so [Spec 108](./spec-108-feat-i18n-support.md) FR-5 `EntryRedirect` resolves the guest's locale to `/{locale}/reset-password?token={raw_token}`).
- Add `#[page("/{locale}/reset-password")]` and `#[page(POST "/{locale}/reset-password")]` to `web_ui_guest` (localized in `en`, `es`, `fr`), redeeming tokens via existing `POST /api/v1/users/password-reset/confirm` and redirecting to `/{locale}/login?reset=1` (add `reset: Option<String>` to `web_ui_guest/src/pages/auth.rs` `LoginQuery` for the password-updated notice banner). Expired/invalid token recovery links to `/{locale}/login` (no guest `/forgot-password` exists).
- On guest `/{locale}/profile` and admin `/account`, when `has_password == false`, disable the Google "Unlink" action with explanatory text and provide a "Set a password" `POST` action triggering `POST /api/v1/users/me/password-setup`.
- Passwordless (`!locked!`) users calling password-gated legacy endpoints (`/login`, `/profile/email`, `/profile/deactivate`, `/profile/password/request`) receive `401 Unauthorized` (`"Invalid credentials"`) via `bcrypt::verify` until a password is set.

**FR-11: Minimal Admin `/account` Page.**
- Add `#[page("/account")]`, `#[page(POST "/account/unlink/google")]`, and `#[page(POST "/account/password-setup")]` in `web_ui_admin/src/pages/account.rs` guarded by `require_admin(cx)`, linked from `shell_admin.rs`'s header alongside the signed-in user summary and Sign out form. Permit `/account` in `support::post_login_target` for `AdminRole::Staff`.

**FR-12: CSP Origin Derivation for `POST /auth/google/link`.**
- Add `with_google_oauth_origin(origin: Option<String>)` to `web_ui_common::security_headers::SecurityHeaders`: parses `GOOGLE_OAUTH_AUTH_URL` via `url::Url` to extract strictly `scheme://host[:port]` (rejecting `;`, `,`, `'`, whitespace, `\r`, `\n`, `\t`, mirroring `with_storage_origin`), appends it to `form-action` when present, and updates the early-return guard in `SecurityHeaders::content_security_policy()` (`self.storage_origin.is_none() && self.map.is_none() && self.google_auth_origin.is_none()`). When `GOOGLE_CLIENT_ID` is unset, CSP is byte-for-byte unchanged. `script-src 'self'` and `img-src` never change.

**FR-13: Localization & SEO Gates (`l10n_tests` & `seo`).**
- Add Fluent strings for the Google button, interstitial confirmation page, "Connected Accounts" card, guest reset-password page, and `OAuthUiError` variants across `en`, `es`, and `fr` in `web_ui_common` and `web_ui_guest`.
- Update `web_ui_guest/src/l10n_tests.rs`: add `"/auth/google"`, `"/auth/google/link"`, `"/auth/google/callback"` to `UNPREFIXED`; add `"auth"` and `"reset-password"` to `GUEST_SEGMENTS`; add new shared OAuth component files in `web_ui_common` to `COMMON_GUEST_FILES`; annotate unprefixed links with `// l10n-allow`.
- Update `web_ui_guest/src/seo/mod.rs`: add `"/auth/google"` (annotated `// l10n-allow: robots rule`) to `UNPREFIXED_PRIVATE`, add `"/auth/link-google"` and `"/reset-password"` (`// l10n-allow: robots rule`) to `LOCALIZED_PRIVATE`, and verify coverage in `web_ui_guest/src/seo/seo_tests.rs`.

**FR-14: Structured Error Contracts, Observability & Secret Redaction.**
- Add structured `{ "code", "message" }` `ApiError` mappings (backed by dedicated `DbError` variants — never `DbError::ValidationError` — and dedicated OAuth HTTP error variants for `401`, `403`, `409`, `502`, `503`), plus an OAuth-specific decoder in `web_client` preserving `ApiRejection` error codes across `400`/`401`/`403`/`404`/`409`/`502`/`503` without altering existing `decode_api` behavior.
- Implement manual redacting `Debug` impls on `GoogleOAuthConfig`, `OAuthExchangeRequest`, `OAuthExchangeResponse`, `OAuthLinkConfirmRequest`, `OAuthProfileLinkRequest`, `OAuthStateClaims`, `OAuthCookieSigner`, and internal Google `TokenResponse`. Annotate all OAuth handlers and HTTP helpers with `#[instrument(skip_all)]` and `.without_url()`.
- Emit structured `tracing` events / Prometheus counters (`oauth_callback_total{portal,outcome}`, `oauth_jwks_refresh_total{outcome}`).

**FR-15: Documentation & CI/CD Sync.**
- Update [`docs/ENVIRONMENT.md`](../ENVIRONMENT.md) (`GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET`, `GOOGLE_OAUTH_AUTH_URL` dev-only, `GUEST_PORTAL_URL` on `user_api`, `ADMIN_BASE_URL` on `web_ui_admin`, per-environment Authorized Redirect URIs), [`docs/ARCHITECTURE.md`](../ARCHITECTURE.md) (`user_identities`, Google OIDC integration boundary, guest `/reset-password`, admin `/account`), and `.github/workflows/cicd_full_stack.yml` (`configure-email-links` job propagating `GUEST_PORTAL_URL` to `user-api` and `ADMIN_BASE_URL` to `web-ui-admin`).

### Exclusions / Non-Goals
- Social providers other than Google (schema uses `(provider, subject)` for future extensibility, only `google` is implemented).
- Google One Tap / FedCM client-side JS SDKs.
- Storing or refreshing Google OAuth access/refresh tokens for calling external Google APIs.
- Syncing or proxying Google profile avatars (`picture` claim ignored).
- Auto-registering `staff`, `host`, `admin`, or `superadmin` accounts via Google Sign-In.
- Passwordless `change_email` or `deactivate_account` re-auth flows (users set a password first via FR-10).
- Custom brute-force rate limiting on the interstitial page (global auth rate limiting is tracked in `#110`; clearing `op_oauth_link` on failed submit limits compliant browsers to one attempt per OAuth round-trip, while stateless 5-minute `op_oauth_link` replay by direct HTTP clients remains bounded by the short TTL until `#110`).

---

## Edge Cases & Failure States

| # | Scenario | Expected System Behavior |
| :--- | :--- | :--- |
| **1** | **User cancels on Google consent screen** (`?error=access_denied`) | Callback clears `op_oauth_state` (matching `Path`) and redirects to `/{locale}/login?oauth_error=cancelled` (guest) or `/login?oauth_error=cancelled` (admin); no DB writes. |
| **2** | **Missing, expired (>10m), tampered `op_oauth_state`, malformed query params, or `state`/`nonce` mismatch** | Callback clears `op_oauth_state`, logs `tracing::warn!` (without secrets/tokens), and redirects to login with `OAuthUiError::SessionExpired`. |
| **3** | **`email_verified = false`, missing/empty `email`/`sub`, or oversized/control-char claims** | `user_api` rejects `401 OAUTH_EMAIL_UNVERIFIED` / `OAUTH_INVALID_ID_TOKEN`; portal redirects with closed `OAuthUiError`; no DB writes. |
| **4** | **User changed email on Google or in Our Places after linking** | Lookup 1 (`(provider = 'google', subject = sub)`) resolves the existing user directly regardless of email change. |
| **5** | **Concurrent first-time Google sign-ins (`sub`, `email`, or mixed-case email race)** | Advisory lock `pg_advisory_xact_lock` serializes per normalized email; any residual `23505` rolls back the aborted tx (`25P02`) and re-runs resolution once; `user_pkey`/`user_slug_unique` retry up to `max_attempts`. |
| **6** | **Concurrent unlink vs. another unlink/mutation** | `unlink_identity_checked` locks `"user"` `FOR UPDATE` + `user_identities` `FOR UPDATE` (`lock_timeout = 5s`); returns `404` if provider absent, `409 CANNOT_UNLINK_LAST_AUTH_METHOD` if last auth method. |
| **7** | **Google token or JWKS endpoint outage / timeout (>6s per call / >15s portal)** | `reqwest` aborts with `502 OAUTH_TOKEN_EXCHANGE_FAILED` before any DB connection is checked out; portal clears transient cookie and redirects to login with `OAuthUiError::ProviderUnavailable`. |
| **8** | **Google JWKS key rotation vs. invalid `kid` DoS** | Unknown `kid` triggers 1 single-flight JWKS fetch if `>= 60s` since last refresh (or `5s` backoff if cache was empty); stale keys are retained on fetch failure; invalid `kid` bursts within cooldown fail fast locally. |
| **9** | **Interstitial link confirmation failure / cancel / expiry / Login CSRF** | `GET` verifies `op_oauth_link` and displays email strictly from claims; wrong password or expired `op_oauth_link` clears cookie (matching `Path`) and redirects/renders error; Topcoat POST origin check + `HttpOnly; SameSite=Lax` stop Login CSRF. |
| **10** | **Unverified `booker` pre-registration or `update_user_email` hijack attempt** | Locked `"user"` row checks `!is_verified && roles == [Booker]` AND `NOT EXISTS user_identities` AND `NOT EXISTS (user_history WHERE is_verified = TRUE)`; revokes sessions + action tokens atomically and resets password to `!locked!`. |
| **11** | **Verified or unverified `!locked!` invited `staff` clicking Google** | Unverified staff rejected by FR-7 (`403 OAUTH_ACCOUNT_NOT_ELIGIBLE`); verified unlinked `!locked!` staff rejected by FR-5 (`403 OAUTH_ACCOUNT_NOT_ELIGIBLE`) without minting `link_token` — must set password or link from `/account`. |
| **12** | **Guest locale `es`/`fr` preserved across unprefixed callback** | `locale: SupportedLocale` in `op_oauth_state` drives error redirects (`/{locale}/login`), interstitial path (`/{locale}/auth/link-google`), and `start_guest_session_with_locale` (`op_locale` + `preferred_locale` backfill). |
| **13** | **Local HTTP development (`http://localhost:3010`, `:3012`) vs. HTTPS** | Cookie `Secure` attribute uses `hsts || is_https(cx)`, matching HTTPS Cloud Run deploys and working over local `http://localhost`. |
| **14** | **Missing `given_name` / `family_name`, mononym (`last_name = ""`), >100 char names** | Sanitized fallback (`name` split → email local-part + `""`) truncated to `<= 100` UTF-8 chars; `web_ui_guest/src/pages/profile.rs` allows empty `last_name`. |

---

## Technical Implementation

### Data Models & Schema

1. **New Migration (`db_core/migrations/<timestamp>_create_user_identities.sql`)**:
   - No alterations to `"user"` or `user_history`; passwordless users reuse `db_core::action_token::locked_password_sentinel()`.
   - Adds `idx_user_email_lower` so case-insensitive email resolution uses an index scan; omits any separate `user_id` index because `uq_user_identities_user_provider` already creates a composite B-tree index leading with `user_id`.
   ```sql
   CREATE TABLE user_identities (
       id UUID PRIMARY KEY DEFAULT uuidv7(),
       user_id UUID NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
       provider TEXT NOT NULL CHECK (provider IN ('google')),
       subject TEXT NOT NULL CHECK (char_length(btrim(subject)) > 0),
       provider_email TEXT,
       created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
       CONSTRAINT uq_user_identities_provider_subject UNIQUE (provider, subject),
       CONSTRAINT uq_user_identities_user_provider UNIQUE (user_id, provider)
   );

   CREATE INDEX idx_user_email_lower ON "user" (LOWER(email));
   ```

2. **`db_core/src/user_identity.rs`, `db_core/src/sessions.rs`, `db_core/src/user.rs` & `db_core/src/error.rs`**:
   - Dedicated `DbError` variants (mapped to structured `{ "code", "message" }` `ApiError` responses, never `DbError::ValidationError`): `IdentityNotFound` (`404`), `CannotUnlinkLastAuthMethod` (`409`), `OAuthIdentityAlreadyLinked` (`409`), `OAuthProviderAlreadyLinked` (`409`), `OAuthAccountNotEligible` (`403`).
   - `find_user_by_identity(executor, provider, subject) -> Result<Option<(User, UserIdentity)>>`: uses compile-time `sqlx::query!` with aliased projection and assembles `(User, UserIdentity)` in Rust.
   - `list_identities_for_user(executor, user_id)` & `link_identity_conn(conn, user_id, provider, subject, provider_email)`: maps `uq_user_identities_provider_subject` vs `uq_user_identities_user_provider` `23505` explicitly.
   - `unlink_identity_checked(pool, user_id, provider) -> Result<()>`: `SET LOCAL lock_timeout = '5s'`, locks `"user"` `FOR UPDATE`, verifies `is_active && deleted_at.is_none()`, locks `SELECT provider FROM user_identities WHERE user_id = $1 FOR UPDATE`, returns `IdentityNotFound` (`404`) if `provider` is absent, then checks `!is_password_pending(&user.password_hash) || other_identities > 0` before deleting (else `CannotUnlinkLastAuthMethod` `409`).
   - `db_core::sessions::delete_user_sessions_conn(conn: &mut PgConnection, user_id: Uuid) -> Result<()>`: transactional session deletion matching `SessionsDb::delete_user_sessions`.
   - `get_user_by_email_ci(executor, normalized_email) -> Result<Option<User>>`: `WHERE LOWER(email) = $1 ORDER BY created_at ASC LIMIT 1` (includes inactive/deleted rows so deactivated accounts are rejected cleanly).
   - `convert_unverified_booker_to_oauth_conn(...) -> Result<User>`: `SET LOCAL lock_timeout = '5s'`, locks `"user"` `FOR UPDATE` first, re-verifies `is_active && deleted_at.is_none() && !is_verified && roles == [UserRole::Booker]` AND `NOT EXISTS (user_identities)` AND `NOT EXISTS (user_history WHERE is_verified = TRUE)`, then records `user_history`, calls `delete_user_sessions_conn`, marks open `account_action_token` rows used, ensures `booker_profiles` (`ON CONFLICT DO NOTHING`), sets `!locked!`, overwrites names, marks verified, and inserts `user_identities`.
   - Run `cargo sqlx prepare --workspace -- --all-targets` to update `.sqlx/` offline metadata.

3. **`common/src/oauth.rs`**:
   - `OAuthProvider` (`Google`), `PortalTarget` (`Guest`, `Admin`), `OAuthFlowIntent` (`Login` | `Link { initiating_user_id: Uuid }`).
   - Shared `OAuthLinkClaims`, `OAUTH_STATE_DOMAIN = "our_places:oauth_state:v1"`, and `OAUTH_LINK_DOMAIN = "our_places:oauth_link:v1"` shared between `user_api` and `web_client`.
   - `OAuthExchangeRequest { code, code_verifier, nonce, portal, preferred_locale }` (manual redacting `Debug` impl; length validation).
   - `OAuthExchangeResponse`: enum with `Authenticated { user: UserResponse }` (unified on `common::models::UserResponse`) and `LinkConfirmationRequired { link_token: String, email: String }` (manual redacting `Debug` impl).
   - `OAuthLinkConfirmRequest { link_token, password, portal }` & `OAuthProfileLinkRequest { code, code_verifier, nonce, portal }` (manual redacting `Debug` impls).
   - `PasswordSetupRequest { portal: PortalTarget }`, `LinkedIdentitySummary`, `AccountIdentitiesResponse`.
   - Error code constants: `OAUTH_NOT_CONFIGURED`, `OAUTH_CODE_INVALID_OR_EXPIRED`, `OAUTH_TOKEN_EXCHANGE_FAILED`, `OAUTH_INVALID_ID_TOKEN`, `OAUTH_EMAIL_UNVERIFIED`, `OAUTH_ADMIN_ACCOUNT_REQUIRED`, `OAUTH_ACCOUNT_NOT_ELIGIBLE`, `OAUTH_LINK_TOKEN_INVALID`, `OAUTH_IDENTITY_ALREADY_LINKED`, `OAUTH_PROVIDER_ALREADY_LINKED`, `OAUTH_IDENTITY_NOT_FOUND`, `CANNOT_UNLINK_LAST_AUTH_METHOD`.

### API Endpoints (`app_api/user_api`)

New modules: `app_api/user_api/src/apis/oauth.rs` and `app_api/user_api/src/oauth/{mod.rs, config.rs, google.rs, jwks.rs, link_token.rs}`. `GoogleOAuthService` instantiated once in `user_api/src/main.rs` and passed as `web::Data`. `registration::create_user` (`app_api/user_api/src/apis/registration.rs`) also acquires `pg_advisory_xact_lock(hashtext('user_email'), hashtext(normalized_email))` and checks `get_user_by_email_ci` inside its transaction so concurrent mixed-case password registration and Google sign-in cannot create duplicate `"user"` rows.

| Method & Path | Auth | Request Body | Success Response | Error Codes |
| :--- | :--- | :--- | :--- | :--- |
| `POST /api/v1/users/oauth/google/exchange` | Service IAM (`web_client`) | `OAuthExchangeRequest` | `200` `OAuthExchangeResponse` | `400`, `401` (`OAUTH_CODE_INVALID_OR_EXPIRED`, `OAUTH_INVALID_ID_TOKEN`, `OAUTH_EMAIL_UNVERIFIED`), `403` (`OAUTH_ADMIN_ACCOUNT_REQUIRED`, `OAUTH_ACCOUNT_NOT_ELIGIBLE`), `409` (`OAUTH_PROVIDER_ALREADY_LINKED`), `502` (`OAUTH_TOKEN_EXCHANGE_FAILED`), `503` (`OAUTH_NOT_CONFIGURED`, `SERVICE_UNAVAILABLE`) |
| `POST /api/v1/users/oauth/google/link-confirm` | Service IAM + `link_token` | `OAuthLinkConfirmRequest` | `200` `UserResponse` | `401` (`OAUTH_LINK_TOKEN_INVALID` / invalid credentials), `403` (`OAUTH_ADMIN_ACCOUNT_REQUIRED`, `OAUTH_ACCOUNT_NOT_ELIGIBLE`), `409` (`OAUTH_IDENTITY_ALREADY_LINKED`, `OAUTH_PROVIDER_ALREADY_LINKED`), `503` (`OAUTH_NOT_CONFIGURED`, `SERVICE_UNAVAILABLE`) |
| `GET /api/v1/users/me/identities` | `Claims` (`/me` `require_user` scope) | — | `200` `AccountIdentitiesResponse` | `401`, `404` |
| `POST /api/v1/users/me/identities/google/link` | `Claims` (`/me` `require_user` scope) | `OAuthProfileLinkRequest` | `200` `LinkedIdentitySummary` | `401`, `409` (`OAUTH_IDENTITY_ALREADY_LINKED`, `OAUTH_PROVIDER_ALREADY_LINKED`), `502`, `503` (`OAUTH_NOT_CONFIGURED`, `SERVICE_UNAVAILABLE`) |
| `DELETE /api/v1/users/me/identities/{provider}` | `Claims` (`/me` `require_user` scope) | — | `200` `ActionStatusResponse` | `400`, `401`, `404` (`OAUTH_IDENTITY_NOT_FOUND`), `409` (`CANNOT_UNLINK_LAST_AUTH_METHOD`), `503` (`SERVICE_UNAVAILABLE`) |
| `POST /api/v1/users/me/password-setup` | `Claims` (`/me` `require_user` scope) | `PasswordSetupRequest` | `202` `ActionStatusResponse` | `401` |
| `POST /api/v1/users/password-reset/request` | Public | `PasswordResetRequest` (`#[serde(default)] portal: Option<PortalTarget>`) | `202` `ActionStatusResponse` | `400` |

### Frontend Views & Portal Flows

1. **`web_client/src/oauth.rs` & `web_client/src/client.rs`**:
   - `GoogleOAuthPortalConfig::from_env() -> Option<Self>`: reads `GOOGLE_CLIENT_ID` + optional `GOOGLE_OAUTH_AUTH_URL` (refusing startup on Cloud Run if override is set) + portal base URL.
   - `OAuthCookieSigner`: derives two 32-byte keys from `JWT_SECRET` using `hmac::Hmac<sha2::Sha256>` with domain labels `"our_places:oauth_state:v1"` and `"our_places:oauth_link:v1"`. Signs/verifies `OAuthStateClaims` (10-min TTL, `leeway <= 10s`) via `jsonwebtoken` HS256.
   - PKCE (`generate_pkce_pair()`), `generate_random_token()`, `build_google_authorize_url(...)`, and `safe_oauth_redirect(raw, fallback)` (calling `safe_redirect` + rejecting `/auth/google*` and `/logout`).
   - OAuth-specific `TopcoatApiClient` decoder preserving structured `ApiRejection` codes across `400`/`401`/`403`/`404`/`409`/`502`/`503` with a bounded `15s` request timeout.

2. **`web_ui_common`**:
   - `components/domain/google_sign_in_button.rs`: renders DaisyUI `btn btn-outline w-full` with inline Google G SVG icon and localized label (hidden when `Option<GoogleOAuthPortalConfig>` is `None`).
   - `components/domain/connected_accounts.rs`: shared "Connected Accounts" card (Link Google `POST /auth/google/link`, Disconnect `POST`, "Set a password" `POST` when `!has_password`).
   - `security_headers.rs`: `SecurityHeaders::with_google_oauth_origin(Option<String>)` appending validated auth origin to `form-action` and updating the L191 early-return guard.
   - `l10n/{en,es,fr}/`: Fluent translations for Google button, connected accounts, and `OAuthUiError`.

3. **`web_ui_guest`**:
   - `entry.rs`: exclude `/auth/google` from `EntryRedirect::is_redirectable` (and return direct `404` when unconfigured).
   - `support.rs`: add `start_guest_session_with_locale(cx, &user, oauth_locale)` so callback backfill preserves `es`/`fr`.
   - `pages/auth.rs` & `pages/register.rs`: render Google button (`<a href="/auth/google?redirect=...&locale={locale}">` using `urlencode`, `// l10n-allow`), closed `OAuthUiError` banner, and `reset: Option<String>` notice banner on `LoginQuery`.
   - `pages/oauth.rs`: `GET /auth/google`, `POST /auth/google/link`, `GET /auth/google/callback`, `GET /{locale}/auth/link-google`, `POST /{locale}/auth/link-google`.
   - `pages/profile.rs`: remove HTML `required=(true)` and Rust `|| last.is_empty()` for mononym users, embed `connected_accounts`, `POST /{locale}/profile/identities/google/unlink`, `POST /{locale}/profile/password-setup`.
   - `pages/password_reset.rs`: `#[page("/{locale}/reset-password")]` and `#[page(POST "/{locale}/reset-password")]` (expired-token fallback links to `/{locale}/login`).
   - `l10n_tests.rs` & `seo/mod.rs` / `seo_tests.rs`: update `UNPREFIXED`, `GUEST_SEGMENTS`, `COMMON_GUEST_FILES`, `UNPREFIXED_PRIVATE` (`/auth/google`, `// l10n-allow: robots rule`), and `LOCALIZED_PRIVATE` (`/auth/link-google`, `/reset-password`, `// l10n-allow: robots rule`).

4. **`web_ui_admin`**:
   - `pages/auth.rs`: render Google button (`GET /auth/google?redirect=...` using `urlencode`) on `/login` and closed `OAuthUiError` banner.
   - `pages/oauth.rs`: `GET /auth/google`, `POST /auth/google/link`, `GET /auth/google/callback`, `GET /auth/link-google`, `POST /auth/link-google`.
   - `pages/account.rs` & `shell_admin.rs` & `support.rs`: `#[page("/account")]`, `POST /account/unlink/google`, `POST /account/password-setup`, linked from `shell_admin.rs` header and permitted in `post_login_target` for `AdminRole::Staff` strictly as `safe == "/account" || safe.starts_with("/account?") || safe.starts_with("/account#")`.

### Configuration, Environment & Background Workers

| Variable | Services | Required | Purpose |
| :--- | :--- | :--- | :--- |
| `GOOGLE_CLIENT_ID` | `user_api`, `web_ui_guest`, `web_ui_admin` | Optional (feature off if unset) | Public Google OAuth 2.0 Client ID |
| `GOOGLE_CLIENT_SECRET` | `user_api` **only** | Required if `GOOGLE_CLIENT_ID` set | Private OAuth Client Secret (GCP Secret Manager) |
| `GUEST_PORTAL_URL` | `user_api`, `web_ui_guest` | Propagated by CI `configure-email-links` (local `http://localhost:3010`) | Builds guest callback URI & guest password-setup email links; fails closed (`503`) if missing in cloud |
| `ADMIN_BASE_URL` | `user_api`, `web_ui_admin` | Propagated by CI `configure-email-links` (local `http://localhost:3012`) | Builds admin callback URI & admin password-setup email links; fails closed if missing in cloud |
| `JWT_SECRET` | `user_api`, `web_ui_guest`, `web_ui_admin` | Yes | Existing secret; derives domain-separated `op_oauth_state` / `op_oauth_link` keys |
| `GOOGLE_OAUTH_AUTH_URL` | `web_ui_guest`, `web_ui_admin` | Forbidden in cloud (`K_SERVICE`/`Production`) | Local mock OIDC authorize URL override for E2E tests |
| `GOOGLE_OAUTH_TOKEN_URL`, `GOOGLE_JWKS_URL` | `user_api` | Forbidden in cloud (`K_SERVICE`/`Production`) | Local mock token/JWKS endpoint overrides for tests |

- **`email_worker`**: Zero changes needed; `EmailTemplate::PasswordResetLink` renders `{GUEST_PORTAL_URL}/reset-password?token=...` or `{ADMIN_BASE_URL}/reset-password?token=...`.
- **Authorized Redirect URIs**: Register `{GUEST_PORTAL_URL}/auth/google/callback` and `{ADMIN_BASE_URL}/auth/google/callback` in Google Cloud Console for local, dev, and prod.

---

## Performance Considerations

- **Database Indexing & Complexity**: All lookups use unique/B-tree indexes (`uq_user_identities_provider_subject`, `uq_user_identities_user_provider`, and `idx_user_email_lower`). Zero N+1 queries.
- **Connection Pool Discipline (`5` connections / Cloud Run instance)**: All outbound HTTP calls complete before checking out a `PgPool` connection; transactional session revocation uses `delete_user_sessions_conn` on the active connection (never checking out a second connection). `link-confirm` releases its connection before `bcrypt::verify`.
- **Cloud Run Scale-to-Zero (`< 300 ms` p50, `< 1 s` p95 on `0.25 vCPU / 256 MB`)**: Lazy JWKS cache (`RwLock` + single-flight `Mutex`), zero startup HTTP calls, zero background tasks, `spawn_blocking` for `bcrypt::verify`, and zero new production Cargo dependencies.

---

## Security Mitigations

| Threat / OWASP Category | Mitigation |
| :--- | :--- |
| **OAuth CSRF / Authorization Code Injection** | 32-byte CSPRNG `state` + PKCE `S256` + `nonce` in HS256 JWT cookie (`op_oauth_state`, `Path=/auth/google`, 10m TTL, `leeway <= 10s`), cleared unconditionally on callback; `subtle::ConstantTimeEq` on `state`/`nonce`. |
| **ID Token Forgery / Claim Substitution** | RS256 JWKS verification; `iss`, `aud`, `exp`, `iat`, `nbf`, `nonce`, `sub`, `email_verified == true` enforced in `user_api`; redirects disabled (`Policy::none()`), 256 KB body cap. |
| **Test Override Leakage** | Startup aborts on Cloud Run (`K_SERVICE` or `RUN_ENV=Production`) if any `GOOGLE_OAUTH_*_URL` / `GOOGLE_JWKS_URL` override is present; missing `GUEST_PORTAL_URL` / `ADMIN_BASE_URL` in cloud fails closed at request time (`503`) without `localhost` fallback or `deploy-api` startup deadlock. |
| **Secret Isolation & Key Confusion** | `GOOGLE_CLIENT_SECRET` confined to private `user_api`; `RS-W1015` static env constants; domain-separated `HMAC-SHA256` derived keys + `purpose` claims prevent cross-token confusion with `Claims`. |
| **Broken Access Control / IDOR** | Dedicated `/api/v1/users/me` scope wrapped in `require_user`; `is_active && deleted_at.is_none()` verified on all `/me/*` and `link-confirm` paths; `OAuthFlowIntent::Link { initiating_user_id }` verified against active session; admin `portal_role` checked before interstitial. |
| **Login CSRF / Account Swap on Interstitial** | `op_oauth_link` scoped tightly (`Path=/auth/link-google` or `/{locale}/auth/link-google`), `HttpOnly; SameSite=Lax; Secure = hsts || is_https(cx)`, cleared on submit/cancel/failure; `GET` renders email from verified claims; Topcoat POST origin check enforced. |
| **Account Takeover / Hijack Races** | Closed `(is_verified, !locked!)` rejection; `convert_unverified_booker_to_oauth_conn` locks `"user"` `FOR UPDATE` first, verifies `roles == [Booker]` + zero `user_identities` + zero verified `user_history`, revokes sessions/tokens atomically, and sets `!locked!`. |
| **Zero-Auth-Method Unlink Race** | `unlink_identity_checked` locks `"user"` `FOR UPDATE` + `user_identities` `FOR UPDATE` (`lock_timeout = 5s`), returning `404` if absent before `409 CANNOT_UNLINK_LAST_AUTH_METHOD`. |
| **Open Redirect & XSS/Spoofing** | `safe_oauth_redirect` + `urlencode` + server-side `redirect_uri`; closed `OAuthUiError` enum (never reflects raw query text); claim control-char/NUL stripping. |
| **JWKS DoS & Secret Logging** | 60s `kid`-miss cooldown (5s empty-cache backoff), 3s/6s HTTP timeouts; manual redacting `Debug` impls + `#[instrument(skip_all)]` + `.without_url()`. |

---

## Test Plan

All inline `#[cfg(test)]` setup and any `tests/` files under `app_api/` and `db_core/` use runtime `sqlx::query(...).bind(...)` and `-> Result<(), Box<dyn std::error::Error>>` with `?` (zero `.unwrap()`/`.expect()` anywhere matched by `CONSTRAINTS.md` §2).

### P0 Happy Path
- **Unit (`common`, `web_client`, `web_ui_common`)**: PKCE S256 generation, `OAuthCookieSigner` round-trip (`op_oauth_state` & `op_oauth_link`), `build_google_authorize_url` params (`prompt=select_account`, `S256`), name fallback & UTF-8 100-char truncation, `SecurityHeaders::with_google_oauth_origin` for guest & admin (with and without storage/map origins).
- **`db_core` & `user_api` (`TestPg` + `wiremock` + `aws-lc-rs` ephemeral RSA)**:
  - First-time guest creation (`is_verified = true`, lowercase `email`, `!locked!`, `preferred_locale`, `booker_profile`, `user_identities`).
  - Returning user sign-in via immutable `(provider, sub)` after email change on Google.
  - Verified password account returns `LinkConfirmationRequired`; `link-confirm` succeeds (releasing DB connection before `bcrypt`) and attaches `user_identities`.
  - Unverified `booker` conversion atomically records `user_history`, revokes `sessions`, marks `account_action_token` used, sets `!locked!`, overwrites names, and links Google.
  - Pre-existing admin (`staff`, `host`, `admin`, `superadmin`) Google sign-in succeeds.
  - Profile `GET /me/identities`, `POST /me/identities/google/link` (differing email allowed), `DELETE /me/identities/google` (after password set), and `POST /me/password-setup` generating `GUEST_PORTAL_URL` vs. `ADMIN_BASE_URL` links (and `PasswordResetRequest` default `Admin` backwards compatibility).
- **Portal (`web_ui_guest`, `web_ui_admin`)**: Initiation cookie issuance, callback session + `ServiceJwt` + `es`/`fr` `preferred_locale` backfill, checkout `redirect` preservation (`urlencode` multi-param), `/{locale}/auth/link-google`, `/{locale}/reset-password` + `EntryRedirect` from `/reset-password?token=...` + `?reset=1` banner, and admin `/account` link/unlink/password-setup (including `AdminRole::Staff`).

### P0 Invalid, Tampered & Security Gates
- Tampered/expired/cross-domain `op_oauth_state` and `op_oauth_link` tokens rejected (`leeway <= 10s`); `OAuthFlowIntent::Link` without session or mismatched `initiating_user_id` rejected.
- ID token rejections: `email_verified = false`, wrong `aud`, wrong `iss`, expired `exp`, future `iat > 300s`, `nbf` in future, mismatched `nonce`, invalid signature, empty/missing `sub` or `email`, control/NUL chars.
- Closed quadrant & eligibility gates: `is_verified && is_password_pending` rejected (`403`/`409`) without `link_token`; unknown or `booker` user on `PortalTarget::Admin` rejected (`403`) before interstitial; unverified `staff`/`host`/`admin` or unverified `booker` with prior verified `user_history` rejected (`403 OAUTH_ACCOUNT_NOT_ELIGIBLE`); inactive/soft-deleted accounts rejected (`401`) on both identity and email lookups; `/me/*` routes reject `401` without `Claims` and for inactive/deleted users.
- Legacy password-gated endpoints (`/login`, `/profile/email`, `/profile/deactivate`, `/profile/password/request`) reject `!locked!` accounts with `401`; cross-origin `POST /auth/google/link` and `POST /auth/link-google` rejected by Topcoat origin policy; `link_token` never present in HTML hidden inputs; `GET /auth/link-google` rejects missing cookie; `?oauth_error=` ignores unknown strings.
- `safe_oauth_redirect` rejects external URLs, `//evil.com`, `/\evil.com`, `/auth/google*`, `/logout`; log-redaction test confirms secrets/tokens/codes/passwords absent from logs and `Debug` outputs.

### P1 Error, Outage, Config & Lifecycle
- Feature toggle off (`GOOGLE_CLIENT_ID` unset/blank): portals hide Google button and return direct `404` on `/auth/google*` (bypassing `EntryRedirect` `302`); `user_api` returns `503 OAUTH_NOT_CONFIGURED`.
- Cloud Run safety: `user_api` and portals refuse startup when `K_SERVICE` or `RUN_ENV=Production` has `GOOGLE_OAUTH_*_URL` / `GOOGLE_JWKS_URL` overrides; missing `GUEST_PORTAL_URL`/`ADMIN_BASE_URL` in cloud fails closed per portal (`503 OAUTH_NOT_CONFIGURED`) without crashing `user_api` startup or falling back to `localhost`; `web_ui_admin` with `GOOGLE_CLIENT_ID` set + `ENABLE_HSTS=true` and unset `ADMIN_BASE_URL` disables Google OAuth and logs `tracing::error!`.
- Consent cancellation (`?error=access_denied`) and malformed/duplicate callback query params clear `op_oauth_state` cleanly; `action=cancel` and failed password confirm clear `op_oauth_link` with matching `Path`.
- Google `400 invalid_grant` → `401 OAUTH_CODE_INVALID_OR_EXPIRED`; `5xx`/timeout → `502 OAUTH_TOKEN_EXCHANGE_FAILED` before DB checkout; `ENABLE_HSTS` / `is_https` toggles cookie `Secure` flag; `POST /me/password-setup` 60s throttle returns `202`; `DELETE /me/identities/{bad_provider}` → `400`, unlinked provider → `404`, last auth method → `409`; profile `link` duplicate identity/provider → `409`.
- Mononym Google user (`last_name = ""`) saves profile currency/locale updates cleanly on `/{locale}/profile`.

### P1 Concurrency & Locking
- **Simultaneous first-time Google sign-ins (`tokio::join!` on `TestPg`)**: verifies advisory lock / `23505` rollback-and-retry produces exactly one `"user"` + one `user_identities` row and zero `500`s, including a concurrent mixed-case `POST /api/v1/users` (`Alice@Example.com`) vs. Google sign-in (`alice@example.com`) race.
- **Concurrent `DELETE /me/identities/google` and concurrent `link-confirm` (`tokio::join!` on `TestPg`)**: verifies `SELECT ... FOR UPDATE` + `lock_timeout` preserves the last-auth-method invariant and clean `409` handling.
- **JWKS rotation & `kid`-miss cooldown**: valid `kid` rotation triggers one single-flight refresh; repeated unknown `kid` requests within 60s fail locally with zero upstream HTTP calls; transient refresh failure keeps cached keys and uses 5s backoff when cache is empty.

### L10n, SEO & E2E (Playwright)
- **L10n & SEO**: `(cd web_ui_guest && topcoat l10n check) && (cd web_ui_admin && topcoat l10n check)`, `cargo test -p web_ui_guest l10n_tests`, and `seo_tests` asserting `UNPREFIXED_PRIVATE` (`/auth/google`) and `LOCALIZED_PRIVATE` (`/auth/link-google`, `/reset-password`).
- **Playwright E2E (`playwright/e2e/setup/oidc-fixture-server.ts` using `node:crypto`, wired into `playwright.config.ts` and `global-setup.ts` with `GOOGLE_OAUTH_AUTH_URL`, `GOOGLE_OAUTH_TOKEN_URL`, `GOOGLE_JWKS_URL`)**: guest register/login in `/en/` and `/es/`, checkout `?redirect=...` return continuity, interstitial password link confirmation, profile link → `/reset-password` setup → unlink, admin `/login` + `/account` link/unlink, and strict CSP zero-violation assertion (`security.spec.ts` + `POST /auth/google/link`).

---

## Acceptance Criteria

- [ ] **AC-1**: Guest login (`/{locale}/login`) and registration (`/{locale}/register`) display localized "Continue with Google" buttons when `GOOGLE_CLIENT_ID` is set and hide them (returning direct `404` on `/auth/google*`, bypassing `EntryRedirect`) when unset.
- [ ] **AC-2**: Admin `/login` displays "Continue with Google" for pre-existing `staff`, `host`, `admin`, and `superadmin` accounts, rejects unknown or `booker`-only accounts (`403`) before any interstitial, and never auto-registers users.
- [ ] **AC-3**: OAuth initiation uses PKCE `S256`, `state`, and `nonce` in a domain-separated HS256 `op_oauth_state` `HttpOnly` cookie (`web_client`, `Secure = hsts || is_https(cx)`), cleared unconditionally on `/auth/google/callback` with matching `Path`.
- [ ] **AC-4**: `user_api` alone holds `GOOGLE_CLIENT_SECRET`, refuses startup with test endpoint overrides on Cloud Run, derives allowlisted `redirect_uri` values, executes HTTP calls (`Policy::none()`, 3s/6s timeouts, 256 KB cap) outside DB connections, and verifies ID tokens (`iss`, `aud`, `exp`, `iat`, `nbf`, `nonce`, RS256 JWKS, `email_verified == true`) using a single shared `GoogleOAuthService` lazy `RwLock` + single-flight `Mutex` cache.
- [ ] **AC-5**: First-time Google guest sign-in normalizes lowercase `email`, serializes creation via advisory lock, and creates a verified `booker` user with `!locked!` sentinel, sanitized names (mononym-safe in `profile.rs`), `preferred_locale`, `booker_profile`, and `user_identities` row.
- [ ] **AC-6**: Returning Google users resolve by immutable `(provider, subject)` across email changes, preserve `es`/`fr` locales via `start_guest_session_with_locale`, and return to percent-encoded checkout `redirect` targets.
- [ ] **AC-7**: Verified password accounts confirm via `op_oauth_link` cookie scoped to the interstitial `Path` (`bcrypt` executed outside DB connections; `GET` renders claim-sourced email; `POST` re-validates `next`), while verified `!locked!` unlinked accounts fail closed without a `link_token`.
- [ ] **AC-8**: Unverified `booker` accounts convert atomically under `FOR UPDATE` (`roles == [Booker]`, no `user_identities`, no prior verified `user_history`, transactional `delete_user_sessions_conn`), while unverified privileged accounts are rejected.
- [ ] **AC-9**: `/api/v1/users/me/*` runs under `require_user` with active-user checks; guest `/{locale}/profile` and admin `/account` expose "Connected Accounts" (`404` before `409` on unlink under `FOR UPDATE`) and trigger `account_action_token` password setup redeemed on `/{locale}/reset-password` or `/reset-password`.
- [ ] **AC-10**: `docs/ARCHITECTURE.md`, `docs/ENVIRONMENT.md`, and `.github/workflows/cicd_full_stack.yml` (`configure-email-links`) are updated, `cargo sqlx prepare --workspace -- --all-targets` updates `.sqlx/` and `cargo sqlx prepare --workspace --check` passes, and all [`CONSTRAINTS.md`](../../CONSTRAINTS.md) §2 gates pass:
  - `cargo fmt --check`
  - `SQLX_OFFLINE=true cargo check --workspace --all-features --tests`
  - `SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D warnings -D missing_docs`
  - `! rg -q "\.(unwrap|expect)\(" app_api/ common/ db_core/ web_client/src web_ui_common/src web_ui_guest/src web_ui_admin/src`
  - `! rg -q 'env::var\("[A-Z0-9_]+"\)' app_api/ common/ db_core/`
  - `cargo test --verbose --workspace --exclude web_client --exclude web_ui_common --exclude web_ui_guest --exclude web_ui_admin`
  - `SQLX_OFFLINE=true cargo test -p web_client -p web_ui_common -p web_ui_guest -p web_ui_admin --verbose`
  - `(cd web_ui_guest && topcoat l10n check) && (cd web_ui_admin && topcoat l10n check)` and `cargo test -p web_ui_guest l10n_tests`
  - `cargo audit`
