# Intent: Social Login with Google (OAuth 2.0 / OIDC)

## Metadata
- **Author**: Pavel Byles (via GitHub Issue #107)
- **Date**: 2026-12-12
- **Status**: Approved (all questions resolved 2026-12-12)
- **Target Area**: Backend (`app_api/user_api`, `db_core`, `common`), Frontend (`web_client`, `web_ui_common`, `web_ui_guest`, `web_ui_admin`), Infrastructure (`docs/ENVIRONMENT.md`, GCP Secret Manager, CSP & callback URLs)

---

## 1. Problem Statement & Motivation
Guests currently must create and verify a password-based account (entering name, email, password, and completing a 6-character email OTP verification) to sign in, manage bookings, message hosts, or promote a guest checkout session. This extra friction increases drop-off during registration and repeat visits, especially on mobile devices where travellers expect one-tap sign-in with an existing Google account.

Adding Google Sign-In reduces sign-up and login friction for guests (and pre-existing hosts/admins) while keeping identity verification strong (relying on Google's verified email and cryptographically verified OIDC ID tokens) and preserving the existing session, JWT, and booking-hold architecture.

---

## 2. Proposed Outcome (The Vision)
Guests can click **"Continue with Google"** on the guest portal login and registration pages, and pre-existing hosts/admins can click **"Continue with Google"** on the admin portal login page (Q1), to sign in in a single redirect flow without creating or remembering a separate password.

### End-to-End Behaviour
- **OAuth 2.0 / OIDC Authorization Code Flow**: The portal initiates an authorization code flow with **PKCE (`S256`)**, **`state`** (CSRF protection), and **`nonce`** (ID token replay protection). The transient PKCE `code_verifier`, `state`, `nonce`, and `next` redirect target are stored in a **signed/encrypted `HttpOnly` cookie** (`SameSite=Lax`, `Secure` over HTTPS, 10-minute TTL, cleared on callback) so the flow is stateless across Cloud Run instances with zero DB writes on abandoned attempts (Q6). Callback handling exchanges the authorization code and delegates ID token verification to `user_api`, which validates `iss`, `aud`, `exp`, `nonce`, and the RS256 signature against Google's JWKS.
- **First-Time Sign-In (Guest Portal)**: When no linked identity or matching email exists, `user_api` creates a new `booker` user with `is_verified = true`, pre-fills `first_name` and `last_name` from Google's `given_name`/`family_name` claims (with safe fallback when absent) while ignoring Google's `picture` claim to keep CSP `img-src` unchanged (Q4), saves the active guest locale as `preferred_locale` (per spec 108), creates the `booker_profile`, and stores the provider identity (`provider = 'google'`, `subject = <sub>`) in a dedicated `user_identities` table.
- **Admin Portal Sign-In (Q1)**: `web_ui_admin` shows "Continue with Google" on its login page for **pre-existing** `host`, `admin`, and `superadmin` accounts only. It never auto-registers new admin/host users and enforces `is_authorized_for_admin_portal()`.
- **Shadow / Guest User Promotion**: If the guest has an in-flight checkout hold or shadow guest context, signing in with Google promotes the shadow/guest session and transfers any active booking hold the same way current registration does, without invalidating date holds.
- **Linking to Existing Accounts**: When a verified Google email (`email_verified = true`) matches an existing user who does not yet have Google linked:
  - If the existing account is **verified and has a password**, the user is shown an **interstitial confirmation page** prompting for their existing Our Places password to confirm ownership before attaching the Google identity and signing in (Q2).
  - If the existing account is **unverified** (`is_verified = false`), no password confirmation is required: the account is converted to a verified Google-linked account (`is_verified = true`, clearing the unverified password hash so an unverified pre-registrant cannot retain password access) and signed in immediately (Q5).
  - If `email_verified` is `false` or absent, automatic matching/linking is rejected.
  - If the existing account is deactivated (`is_active = false`) or soft-deleted (`deleted_at IS NOT NULL`), login is rejected just like password login.
- **Profile Link, Unlink & Password Setup (Q3)**: Authenticated users can link a Google account from their profile or unlink it at any time, **provided they still have at least one valid login method** (e.g., a password is set). Unlinking the last remaining authentication method is blocked. To support unlinking for Google-only users without adding a separate password system, the existing profile password-change flow (`request_password_change` / `confirm_password_change`) is updated so that when `password_hash` is `None`, the "Current password" field is hidden and `bcrypt::verify` is skipped (relying on the authenticated session + existing email OTP confirmation).
- **Unified Sessions & JWTs**: Once authenticated via Google, `user_api` and the portals issue the exact same JWT and server-side session (`sessions` table / cookies) as password login.

---

## 3. Scope Boundaries

### In Scope (MVP)
- "Continue with Google" button on guest portal login (`/login`) and registration (`/register`) pages, localized in `en`, `es`, and `fr` (per spec 108), and on `web_ui_admin` login (`/login`) for pre-existing `host`/`admin`/`superadmin` accounts (Q1).
- OAuth 2.0 / OIDC authorization code flow with PKCE (`S256`), `state`, and `nonce`, with transient state in a signed/encrypted `HttpOnly` cookie (Q6) and ID token verification (issuer, audience, expiry, nonce, Google JWKS signature) in `app_api/user_api`.
- New `user_identities` table keyed on `(provider, subject)` (immutable Google `sub`, not email), plus schema support for passwordless/social-only users (`password_hash` nullable on `user` and `user_history`) in a new timestamped migration.
- First-time guest user creation (`is_verified = true`, `booker` role, `given_name`/`family_name` pre-fill, `picture` ignored (Q4), `preferred_locale` from active locale) and shadow/guest hold promotion parity with current registration.
- Safe account linking when Google's verified email matches an existing account: interstitial password confirmation for verified password accounts (Q2), direct conversion without password confirmation for unverified accounts (Q5), and rejection when `email_verified != true`.
- Profile UI and `user_api` endpoints to link and unlink Google, enforcing the "never leave user with no login method" invariant, plus updating the existing profile password-change flow to allow passwordless users to set an initial password (Q3).
- Unified session and JWT issuance identical to password login.
- Environment/Secret Manager configuration for Google OAuth client ID, client secret, and redirect/callback URLs across local, staging, and production, documented in `docs/ENVIRONMENT.md`.
- CSP updates (if required by redirect/form submission) and unprefixed callback route registration (per spec 108 locale-agnostic callback rules).

### Out of Scope / Non-Goals
- **Other social providers** (Apple, Facebook, GitHub, Microsoft). The `user_identities` table is provider-agnostic (`provider`, `subject`) to support them later, but only `google` is implemented here.
- **Google One Tap / FedCM client-side JS SDKs**. Avoiding third-party scripts preserves the strict `script-src 'self'` CSP and keeps cold start and page weight minimal.
- **Storing or refreshing Google OAuth access/refresh tokens** for calling Google APIs (Calendar, Drive, etc.). Only OIDC authentication (`openid email profile`) is needed.
- **Syncing Google profile avatars** or proxying Google profile images (Q4).
- **Auto-registering new `host`, `admin`, or `superadmin` accounts** via Google Sign-In. Privileged roles are always provisioned explicitly (Q1).

---

## 4. Affected Systems & Stakeholders
- **User Personas**:
  - **Guests (Primary)**: Faster one-click registration, login, and post-checkout account promotion across `en`, `es`, and `fr`.
  - **Hosts & Admins**: Faster sign-in to `web_ui_admin` for already-provisioned accounts (Q1).
- **System Components**:
  - `db_core`: New timestamped migration (after `20261207064051_early_bird_rules.sql`) adding `user_identities` (`id`, `user_id`, `provider`, `subject`, `provider_email`, `created_at`, unique on `(provider, subject)`) and making `user.password_hash` (and `user_history.password_hash`) nullable for social-only accounts; new `db_core` query module and `sqlx-data.json` offline metadata update.
  - `common`: Shared OAuth/OIDC request/response DTOs, linked-identity summary types, and error codes (e.g., `OAUTH_LINK_CONFIRMATION_REQUIRED`, `OAUTH_EMAIL_UNVERIFIED`, `CANNOT_UNLINK_LAST_AUTH_METHOD`).
  - `app_api/user_api`: Google JWKS fetching & caching (non-blocking, with key-rotation refresh), ID token verification, OAuth login/register/link/unlink endpoints, shadow-user promotion support, and updates to `request_password_change` / login / deactivation for users with `password_hash = None` (Q3).
  - `web_client`: Typed API client methods for Google OIDC callback exchange, interstitial link confirmation, and profile identity link/unlink.
  - `web_ui_common`: Reusable "Continue with Google" button component (inline SVG icon, no external assets), OAuth cookie signing/encryption helper (Q6), CSP updates in `security_headers.rs` if needed, and localized strings (`en`, `es`, `fr`).
  - `web_ui_guest`: Login and register pages, unprefixed OAuth initiation/callback routes, interstitial password-confirmation view for linking existing verified password accounts (Q2), and profile "Connected Accounts" + updated password-setup UI (Q3). All guest copy translated in `en`, `es`, `fr`.
  - `web_ui_admin`: Login page "Continue with Google" button, unprefixed OAuth initiation/callback routes, interstitial link confirmation for pre-existing password accounts, and strict `is_authorized_for_admin_portal()` gate with no self-registration (Q1).
  - `docs/ENVIRONMENT.md` & `infra/`: Secret Manager entries and env var documentation for Google OAuth credentials, OAuth cookie signing key, and per-environment callback URLs.

---

## 5. Constraints & Non-Negotiable Invariants
- **Security & OIDC Invariants**:
  - Must use OAuth 2.0 Authorization Code Flow with **PKCE (`S256`)**, cryptographic **`state`**, and **`nonce`**; implicit flow is forbidden.
  - Transient OAuth state (`code_verifier`, `state`, `nonce`, `next`) is stored in a signed/encrypted `HttpOnly`, `SameSite=Lax`, `Secure` (over HTTPS) cookie with short TTL (10 min) and cleared on callback (Q6).
  - ID token verification in `user_api` must validate signature (via Google's JWKS with `kid` lookup and cache refresh on rotation), `iss` (`https://accounts.google.com` or `accounts.google.com`), `aud` (configured client ID), `exp`/`iat`, and `nonce`.
  - `email_verified` must be strictly `true` before matching or marking an account verified.
  - Provider identities are keyed on immutable `(provider, subject)` (`sub`), never on mutable email addresses.
  - Existing verified password accounts must confirm via their existing password on an interstitial page before linking (Q2); unverified accounts converted to Google sign-in must clear their unverified password hash when marking `is_verified = true` (Q5).
  - Users must never be left with zero login methods (cannot unlink Google if `password_hash` is `None`).
  - Client ID and client secret must live in GCP Secret Manager / env config — **never** in source code. Env var access must follow `CONSTRAINTS.md` (`RS-W1015`, no raw string literals in `env::var`).
  - CSP must remain strict (`script-src 'self'`, no `unsafe-inline`/`unsafe-eval`; `img-src` unchanged since Google `picture` is ignored).
- **Domain & Data Invariants**:
  - Shadow-user promotion via Google must not invalidate active `pending` booking holds or violate `SELECT ... FOR UPDATE` locking rules.
  - Applied migrations in `db_core/migrations/` are immutable; all schema changes go in a new timestamped migration.
  - `user_history` snapshots must continue working when `password_hash` is `NULL`.
- **Code Quality & Performance Budgets**:
  - Zero `.unwrap()` / `.expect()` in production crates; use monadic `Result`/`Option` chains and `AppError`/`ApiError`.
  - JWKS fetch and token exchange must be fully async and cached in memory with TTL/rotation fallback — no blocking I/O on Tokio workers and no cold-start regression ($< 300\text{ms}$ p50, $< 1\text{s}$ p95 on Cloud Run $0.25\text{ vCPU}$ / $256\text{MB}$).
  - Every new guest-portal string must exist in `en`, `es`, and `fr` and pass `topcoat l10n check`.
  - 100% doc comments on public items (`-D missing_docs`).

---

## 6. Success Metrics & Signals
- **Leading Indicators**:
  - A new guest can click "Continue with Google" on `/en/login` or `/en/register`, complete the OIDC flow, and land signed in with `is_verified = true`, `first_name`/`last_name` populated, `preferred_locale` set, and a valid session/JWT.
  - A pre-existing `host`/`admin`/`superadmin` can sign in via Google on `web_ui_admin`; an unknown or guest-only Google account is rejected on `web_ui_admin` without creating a user.
  - A returning Google user signs in via `(provider = 'google', sub)` even if their email changed on Google or in Our Places.
  - A Google sign-in matching an existing verified password account shows the interstitial password-confirmation page; cancelling leaves the account unlinked, confirming attaches the Google identity and signs the user in.
  - A Google sign-in matching an unverified account converts it to a verified Google-linked account without password confirmation and clears the unverified password hash.
  - A Google sign-in with `email_verified = false`, invalid signature, wrong `aud`/`iss`, expired token, or mismatched `state`/`nonce` is rejected with a structured error and logged via `tracing::warn!`.
  - A Google-only user cannot unlink Google until they set a password via the updated profile password flow; once a password is set, unlinking succeeds.
  - A guest with an active checkout hold who signs in via Google retains ownership of their hold without losing dates.
  - All workspace quality gates pass (`cargo fmt`, `cargo clippy -- -D warnings`, `cargo test --workspace`, `topcoat l10n check`, `cargo sqlx prepare --check`).
- **Lagging Indicators**:
  - Share of new guest registrations completed via Google vs. email/password.
  - Reduction in registration-to-verified-account drop-off rate.

---

## 7. Resolved Decisions (2026-12-12)
- [x] **Q1 — Admin Portal Scope**: Include "Continue with Google" on `web_ui_admin` for pre-existing `host`/`admin`/`superadmin` accounts only (no auto-registration).
- [x] **Q2 — Existing Password Account Link Confirmation**: Use an interstitial confirmation page prompting for the existing Our Places password before linking.
- [x] **Q3 — Password Setup Before Unlinking**: Update the existing profile password-change flow (`request_password_change` / `confirm_password_change`) so users with `password_hash = None` can set an initial password without supplying a current password.
- [x] **Q4 — Google Profile Fields**: Pre-fill `first_name` and `last_name` from Google's `given_name`/`family_name` claims (with safe fallback) and ignore `picture` to keep CSP `img-src` unchanged.
- [x] **Q5 — Unverified Existing Account Handling**: Do not require password confirmation when converting an unverified (`is_verified = false`) account to a Google-linked account (mark verified and clear the unverified password hash).
- [x] **Q6 — OAuth Transient State Storage**: Store PKCE `code_verifier`, `state`, `nonce`, and `next` URL in a signed/encrypted `HttpOnly`, `SameSite=Lax`, `Secure` cookie on the portal (stateless across Cloud Run, 10-min TTL, cleared on callback).
