# Intent: Social Login with Google (OAuth 2.0 / OIDC)

## Metadata
- **Author**: Pavel Byles (via [GitHub Issue #107](https://github.com/pavelbyles/our_places_rs/issues/107))
- **Date**: 2026-12-12
- **Status**: Approved (revised after EGM Goldfish review 2026-12-12)
- **Target Area**: Backend (`app_api/user_api`, `db_core`, `common`), Frontend (`web_client`, `web_ui_common`, `web_ui_guest`, `web_ui_admin`), Documentation & Infrastructure ([docs/ARCHITECTURE.md](../ARCHITECTURE.md), [docs/ENVIRONMENT.md](../ENVIRONMENT.md), GCP Secret Manager, CSP & callback URLs)

---

## 1. Problem Statement & Motivation
Guests currently must complete a multi-step password and 6-character email OTP registration flow before they can sign in, check out, manage bookings, or message hosts. This extra onboarding friction is expected to increase drop-off during registration and repeat visits, particularly on mobile devices where travelers expect to sign in with an existing Google account.

Adding redirect-based Google Sign-In removes password creation and email OTP friction for guests (and pre-existing hosts, staff, and admins) while maintaining identity verification through verified Google emails and cryptographically verified OIDC ID tokens, and preserving the existing session, JWT, and checkout workflows.

---

## 2. Proposed Outcome & Architecture
Guests can select **"Continue with Google"** on the guest portal login and registration pages, and pre-existing `staff`, `host`, `admin`, and `superadmin` users can select **"Continue with Google"** on the admin portal login page, to sign in via an OIDC redirect flow (with one extra password-confirmation step only when linking to an existing verified password account).

### High-Level Auth Flow
Public portals (`web_ui_guest`, `web_ui_admin`) hold only the public `GOOGLE_CLIENT_ID` and never hold `GOOGLE_CLIENT_SECRET`. All OAuth authorization code exchanges and ID token verifications execute inside the private IAM-gated `user_api` service, while `web_client` owns portal-side cookie signing, redirect validation, and HS256 user JWT minting (per [docs/ARCHITECTURE.md](../ARCHITECTURE.md)).

```mermaid
sequenceDiagram
    actor B as Browser
    participant P as Portal (web_ui_* / web_client)
    participant G as Google OAuth & JWKS
    participant U as user_api (private)
    participant DB as PostgreSQL (db_core)

    B->>P: GET /auth/google (login/register) or POST (profile link)
    P->>P: Generate PKCE S256, state, nonce; validate next; pack locale & flow_intent
    P-->>B: 302 Google Authorize + Set-Cookie oauth_state (HttpOnly, HS256, 10m TTL)
    B->>G: User authenticates & consents
    G-->>B: 302 /auth/google/callback?code=...&state=...
    B->>P: GET /auth/google/callback
    P->>P: Verify & clear oauth_state cookie; check state & safe_redirect(next)
    P->>U: IAM-authenticated exchange (code, code_verifier, nonce, portal, link_user_id?)
    U->>G: POST token endpoint (with GOOGLE_CLIENT_SECRET + allowlisted redirect_uri)
    G-->>U: ID token (RS256 JWT)
    U->>G: Lazy GET JWKS (cached in memory on cache/kid miss, 60s cooldown)
    U->>U: Verify iss, aud, exp, iat, nonce, RS256 signature, email_verified
    U->>DB: Resolve/create/link user & user_identities; create session on sign-in
    alt Verified password account needs link confirmation
        U-->>P: OAUTH_LINK_CONFIRMATION_REQUIRED + 5m signed link_token
        P-->>B: 302 /{locale}/auth/link-google (Set-Cookie oauth_link, HttpOnly, 5m TTL)
        B->>P: POST password confirmation (Topcoat origin check)
        P->>U: Verify link_token + bcrypt password & attach user_identities
    end
    U-->>P: Authenticated user + session
    P->>P: Mint short-lived HS256 user JWT (web_client) & set session cookies
    P-->>B: 302 validated next (or portal home under active locale)
```

### Account Resolution, Linking & Checkout Continuity
- **First-Time Guest Sign-In**: When no linked identity or matching email exists, `user_api` creates a `booker` account with `is_verified = true`, assigns the existing `!locked!` passwordless sentinel (avoiding dual encodings for passwordless users), populates `first_name` and `last_name` from Google's `given_name` and `family_name` claims (falling back to splitting `name` on whitespace, or using the email local-part with an empty `last_name` when absent), ignores Google's `picture` claim so CSP `img-src` stays unchanged, records the active guest `locale` as `preferred_locale`, creates the booker profile, and persists `(provider = 'google', subject = <sub>)` in `user_identities` (`UNIQUE(provider, subject)` and `UNIQUE(user_id, provider)`).
- **Checkout Redirect Continuity**: Unauthenticated guests redirected from checkout to `/login?redirect=...` carry the `next` target (validated via `web_client` safe-redirect rules rejecting external schemes, `//`, and `/\`) inside the transient OAuth state cookie and return directly to checkout after signing in.
- **Existing Verified Password Account (Interstitial Link Confirmation)**: When a verified Google email matches an existing verified password account without Google linked, `user_api` issues a 5-minute domain-separated HS256 signed `link_token` (`purpose = "oauth_link"`, target user, provider, subject, email, expiry). The portal clears the OAuth state cookie, stores `link_token` in an `HttpOnly`, `SameSite=Lax`, `Secure` cookie (never in hidden form fields), and renders an interstitial password prompt (`/{locale}/...` on the guest portal). Submitting a valid password links the Google identity and signs the user in; cancelling, submitting a failed password, or expiry clears the pending-link cookie without DB writes. On `web_ui_admin`, admin portal role eligibility is checked before rendering the interstitial.
- **Existing Unverified Account Conversion**: Restricted strictly to `booker` accounts (never auto-converts privileged roles). When a verified Google email matches an unverified (`is_verified = false`) `booker` account, no password confirmation is required. Inside one transaction, `user_api` revokes all active sessions for that user, invalidates pending verification OTPs and password-reset tokens, resets the password hash to the `!locked!` sentinel, overwrites untrusted pre-registered names with Google claims, marks `is_verified = true`, and links the Google identity.
- **Rejected Sign-Ins**: Reject when Google `email_verified` is not `true`, or when the matching local account is deactivated or soft-deleted (matching password login behavior).
- **Admin Portal Sign-In**: `web_ui_admin` enables "Continue with Google" for pre-existing `staff`, `host`, `admin`, and `superadmin` accounts using `web_ui_admin`'s existing portal-role gate. It never auto-registers new accounts or promotes `booker` accounts.
- **Profile Link, Unlink & Initial Password Setup**:
  - Authenticated users can link any verified Google account from their profile (the Google email does not need to match their Our Places email). Initiation uses a `POST` request (protected by Topcoat's origin policy) and shares `/auth/google/callback` by recording `flow_intent = link` and `initiating_user_id` in the OAuth state cookie, verified against the active session on callback. Requests fail with `409` if `(provider, subject)` is already linked to another user or if the user already has a Google identity linked.
  - Unlinking acquires a row-level lock (`SELECT ... FOR UPDATE`) on the user row and blocks unlinking if no password is set (no user may be left with zero login methods).
  - Passwordless Google users set an initial password via their profile by triggering the existing single-use `account_action_token` password-setup email flow rather than modifying unauthenticated legacy password-change endpoints. Until a password is set, password-gated legacy endpoints (password login, email change, deactivation) reject requests with standard `401` invalid credentials.

### Locale Routing & Multi-Environment Configuration
- **Locale Routing (per [spec-108-feat-i18n-support.md](../specs/spec-108-feat-i18n-support.md))**: Guest portal pages live under `/{locale}/...` (`en`, `es`, `fr`), while OAuth initiation and callback routes remain unprefixed (registered with `// l10n-allow` and `noindex`). Carrying `locale` in the OAuth state cookie preserves the user's active language for error redirects (`/{locale}/login`) and `preferred_locale` persistence.
- **Single Client ID & Base-URL Callbacks**: One Google OAuth Client ID is shared across both portals with multiple Authorized Redirect URIs derived from each portal's configured base URL (`GUEST_BASE_URL`, `ADMIN_BASE_URL`).
- **Graceful Branch Degradation**: When `GOOGLE_CLIENT_ID` is unset (such as on ephemeral Cloud Run branch previews), portals hide the "Continue with Google" button and disable OAuth routes.
- **CSP Alignment**: Login and registration initiation uses a plain same-origin `GET` navigation so `form-action 'self'` stays unchanged; profile-link `POST` initiation either redirects cleanly or updates `form-action` for `https://accounts.google.com` only when Google OAuth is enabled, while `script-src 'self'` and `img-src` remain untouched.

---

## 3. Scope Boundaries

### In Scope (MVP)
- "Continue with Google" UI on `web_ui_guest` login and registration pages (translated in `en`, `es`, `fr`), on `web_ui_admin` login for pre-existing `staff`/`host`/`admin`/`superadmin` accounts, and checkout `redirect` preservation across the OAuth flow.
- OAuth 2.0 / OIDC Authorization Code Flow with PKCE (`S256`), `state`, and `nonce`, with transient cookie management in `web_client` and back-channel code exchange + ID token verification in `user_api`.
- New `user_identities` table in `db_core` keyed on immutable `(provider, subject)` (with one Google identity per user), reusing the existing `!locked!` passwordless sentinel.
- Account resolution rules: first-time `booker` creation (`is_verified = true`), interstitial password confirmation for existing verified password accounts, atomic transaction cleanup for unverified `booker` conversion, and strict rejection when `email_verified != true`.
- Profile "Connected Accounts" UI and endpoints for linking/unlinking Google with row-level lock protection, plus triggering the existing `account_action_token` password-setup flow for Google-only users.
- Unified session creation in `user_api` and HS256 JWT minting in `web_client` matching password login.
- GCP Secret Manager and environment configuration documented in [docs/ENVIRONMENT.md](../ENVIRONMENT.md) and [docs/ARCHITECTURE.md](../ARCHITECTURE.md), with graceful hide when `GOOGLE_CLIENT_ID` is unset.

### Out of Scope / Non-Goals
- **Other social providers** (Apple, Facebook, GitHub, Microsoft). `user_identities` uses `(provider, subject)` to allow future providers, but only `google` is implemented here.
- **Google One Tap / FedCM client-side JS SDKs**. Avoiding third-party scripts preserves the strict `script-src 'self'` CSP and avoids adding third-party JS payload to portal pages.
- **Storing or refreshing Google OAuth access/refresh tokens** for calling external Google APIs. Only OIDC identity authentication (`openid email profile`) is used.
- **Syncing or proxying Google profile avatars** (keeps `img-src` CSP unchanged).
- **Auto-registering `staff`, `host`, `admin`, or `superadmin` accounts** via Google Sign-In.
- **Passwordless email-change or account-deactivation re-auth flows** (YAGNI; users without a password set one first via profile setup).
- **Custom brute-force rate limiting on the interstitial page** (global auth rate limiting is tracked separately in `#110`; the 5-minute `link_token` cookie clears on failed attempts).

---

## 4. Affected Systems & Stakeholders

### User Personas
- **Guests (Primary)**: Sign in, register, and return to checkout across `en`, `es`, and `fr` without creating or verifying a password.
- **Staff, Hosts & Admins**: Sign in to `web_ui_admin` for already-provisioned accounts without entering a password.

### System Components
- **`db_core`**: New timestamped migration adding `user_identities` (`UNIQUE(provider, subject)`, `UNIQUE(user_id, provider)`), query functions for identity lookup/link/unlink with `SELECT ... FOR UPDATE`, and `.sqlx/` offline metadata updates.
- **`common`**: Shared OAuth/OIDC request/response DTOs, linked-identity summary types, and structured error codes.
- **`app_api/user_api`**: Sole holder of `GOOGLE_CLIENT_SECRET`; back-channel Google token exchange with allowlisted `redirect_uri` derivation, lazy in-memory JWKS cache, ID token verification, account resolution/conversion/linking, `link_token` minting, and `account_action_token` password-setup trigger for authenticated passwordless users.
- **`web_client`**: OAuth state cookie helper (HS256 signed JWT via domain-separated `JWT_SECRET`), `link_token` cookie helper, safe-redirect enforcement, and typed API client methods for OAuth exchange, interstitial confirmation, and profile link/unlink.
- **`web_ui_common`**: Localized "Continue with Google" button component, `en`/`es`/`fr` auth strings, and conditional CSP updates if needed for `POST` profile-link initiation.
- **`web_ui_guest`**: Login/register buttons, unprefixed OAuth initiation/callback routes (`// l10n-allow`, `noindex`), localized `/{locale}` interstitial password-confirmation page, and profile "Connected Accounts" + initial password-setup trigger UI.
- **`web_ui_admin`**: Login button, unprefixed OAuth initiation/callback routes, admin-gated interstitial confirmation page, and existing portal-role gate (`staff`, `host`, `admin`, `superadmin`).
- **Docs & Infrastructure**: [docs/ARCHITECTURE.md](../ARCHITECTURE.md), [docs/ENVIRONMENT.md](../ENVIRONMENT.md), and `infra/` Secret Manager / Cloud Run env var configuration.

---

## 5. Constraints & Non-Negotiable Invariants

### Security & OIDC Invariants
- Use OAuth 2.0 Authorization Code Flow with PKCE (`S256`), cryptographic `state`, and `nonce`; implicit flow is forbidden.
- Transient OAuth state (`code_verifier`, `state`, `nonce`, `next`, `locale`, `flow_intent`, and `initiating_user_id` for linking) and the 5-minute `link_token` are stored in `HttpOnly`, `SameSite=Lax`, `Secure` (over HTTPS; `Secure` disabled only on local HTTP) cookies signed as HS256 JWTs with domain-separated keys derived via `HMAC-SHA256` from `JWT_SECRET`.
- `user_api` is the sole holder of `GOOGLE_CLIENT_SECRET` and validates `redirect_uri` against configured portal base URLs.
- ID token verification in `user_api` must validate `iss` (`https://accounts.google.com` or `accounts.google.com`), `aud` (configured `GOOGLE_CLIENT_ID`), `exp`, `iat`, `nonce`, RS256 signature via Google's JWKS, and `email_verified = true`.
- Provider identities are keyed on immutable `(provider, subject)`, never on mutable email addresses.
- Verified password accounts require password confirmation via the interstitial before linking; unverified `booker` conversion atomically revokes sessions/OTPs/reset tokens and sets `!locked!`.
- Unlinking acquires `SELECT ... FOR UPDATE` on the user row and is blocked if the user has no password set.
- OAuth secrets live in GCP Secret Manager / env config and never in source control.
- Handlers handling codes, verifiers, tokens, secrets, or passwords must redact sensitive values from logs and traces (`#[instrument(skip_all)]`).

### Operational & Performance Invariants
- Both token exchange and JWKS fetching use non-blocking async HTTP with strict connect/request timeouts, executed outside any PostgreSQL connection checkout (preserving the 5-connection pool limit).
- Only Google JWKS public keys are cached in memory (single-use token exchanges are never cached): lazy-initialized `RwLock` cache honoring `Cache-Control` `max-age` (with fallback TTL), on-demand `kid`-miss refresh guarded by a 60-second cooldown, zero startup fetch, and no background refresh tasks, preserving Cloud Run scale-to-zero latency (`< 300 ms` p50, `< 1 s` p95 on `0.25 vCPU / 256 MB`).
- Telemetry emits structured counters for OAuth outcomes (by failure reason) and JWKS refreshes/errors.

### Project Quality Contract
- All implementation and verification must satisfy [CONSTRAINTS.md](../../CONSTRAINTS.md) (no `.unwrap()`/`.expect()` in production crates, immutable migrations, `-D warnings` and `-D missing_docs`, `.sqlx/` offline sync, guest and admin `topcoat l10n check`, `l10n_tests`, and `cargo audit`).

---

## 6. Alternatives Considered

| Decision | Chosen Approach | Rejected Alternatives | Trade-Off Rationale |
| :--- | :--- | :--- | :--- |
| **OAuth & Link State Storage** | Domain-separated HS256 `HttpOnly` cookies derived from `JWT_SECRET` | PostgreSQL state table; new AEAD crate + `OAUTH_COOKIE_KEY` | Zero DB writes on abandoned flows, stateless across Cloud Run, reuses existing `jsonwebtoken`/`hmac`/`sha2` crates and secrets |
| **Back-Channel Token Exchange** | Private `user_api` exchanges code and verifies ID token | Public portals exchange code and pass ID token to `user_api` | Isolates `GOOGLE_CLIENT_SECRET` and outbound Google egress to one private service |
| **Passwordless Encoding** | Reuse existing `!locked!` sentinel | Nullable `password_hash` on `"user"` and `user_history` | Prevents dual "no password" encodings with invited staff and avoids altering `"user"`/`user_history` schemas |
| **Verified Account Linking** | Interstitial password prompt | Silent email auto-link; out-of-band email link | Prevents account takeover on recycled/pre-hijacked emails without forcing an extra email round-trip |
| **Initial Password Setup** | Reuse `account_action_token` setup email link | Mutate unauthenticated `request_password_change` to skip `bcrypt` | Reuses existing throttled, single-use token verification without creating an auth bypass on legacy endpoints |
| **Provider Identity Storage** | Dedicated `user_identities` table keyed on `(provider, subject)` | Columns on `"user"` keyed on email | Immutable `sub` survives email changes and leaves the schema ready for future providers |

---

## 7. Risks & Mitigations

| Risk / Failure Mode | Impact | Mitigation |
| :--- | :--- | :--- |
| **Google OAuth/JWKS outage or slowness** | Login timeouts or DB pool exhaustion | Enforce strict HTTP timeouts outside any DB connection checkout; return clear localized fallback error suggesting password login |
| **`kid`-miss JWKS refresh amplification** | Crafted invalid `kid` tokens flood Google JWKS | Guard on-demand `kid`-miss refresh with a 60-second cooldown and fail invalid keys locally |
| **Login CSRF / account swap on interstitial** | Attacker tricks victim into linking attacker's Google account | Store `link_token` in a 5-min `HttpOnly; SameSite=Lax` cookie, enforce Topcoat POST origin checks, and clear cookie on submit/cancel/failure |
| **Pre-registration hijacking (unverified accounts)** | Attacker retains session/OTP or planted name after victim signs in with Google | Restrict auto-conversion to `booker` only; atomically revoke sessions/OTPs/reset tokens, reset password to `!locked!`, and overwrite names from Google claims |
| **Open-redirect abuse via `next`** | Phishing redirect after OAuth callback | Validate `next` with `web_client` safe-redirect relative-path rules before setting cookie and before final redirect |
| **Branch deploy `redirect_uri_mismatch`** | Broken UI on ephemeral Cloud Run PR deploys | Hide Google Sign-In button and disable OAuth routes when `GOOGLE_CLIENT_ID` is unset |
| **Concurrent unlink race** | User ends up with neither password nor Google login | Acquire `SELECT ... FOR UPDATE` on the user row inside the unlink transaction before checking password presence and deleting |

---

## 8. Verification & Success Metrics

### Acceptance Criteria
- A new guest can click "Continue with Google" on `/en/login` or `/en/register`, complete the OIDC flow, and land signed in with `is_verified = true`, populated names, active `preferred_locale`, and a valid session/JWT.
- An unauthenticated guest redirected from checkout to login returns directly to the checkout URL after Google Sign-In.
- A pre-existing `staff`, `host`, `admin`, or `superadmin` can sign in via Google on `web_ui_admin`; unknown or `booker`-only Google accounts are rejected on `web_ui_admin` without creating a user or showing the interstitial.
- A returning Google user signs in via `(provider = 'google', subject)` even if their email changed on Google or in Our Places.
- A Google sign-in matching an existing verified password account shows the interstitial password prompt; cancelling or failing clears the pending-link cookie and leaves the account unlinked, while confirming links the identity and signs the user in.
- A Google sign-in matching an unverified `booker` account converts it atomically (revoking sessions/OTPs/reset tokens, resetting password to `!locked!`, overwriting names, marking `is_verified = true`).
- Invalid signatures, wrong `aud`/`iss`, expired tokens, `email_verified != true`, or mismatched `state`/`nonce` are rejected with structured errors and logged without leaking secrets.
- A signed-in user can link a Google account from profile (rejecting `409` if already linked elsewhere or already linked to Google) and unlink it only after setting a password via the `account_action_token` flow.
- When `GOOGLE_CLIENT_ID` is unset, the Google button is hidden and OAuth routes are disabled cleanly.
- All [CONSTRAINTS.md](../../CONSTRAINTS.md) §2 workspace gates pass (`cargo fmt --check`, `cargo clippy --workspace --all-features -- -D warnings -D missing_docs`, `cargo test --workspace`, `cargo sqlx prepare --workspace --check`, guest & admin `topcoat l10n check`, `cargo test -p web_ui_guest l10n_tests`, and `cargo audit`).

### Success Metrics
- **OAuth Callback Completion Rate**: Percentage of initiated Google OAuth flows that complete sign-in without user-visible errors.
- **OAuth Failure Rate by Reason**: Callback error rate broken down by validation, upstream Google error, and link-conflict rejections.
- **Google Registration Share**: Share of new guest registrations completed via Google vs. email/password.
- **Registration Verification Conversion**: Change in registration-to-verified-account completion rate after launch.

---

## 9. Settled Decisions

| ID | Topic | Decision |
| :--- | :--- | :--- |
| **Q1** | **Admin Portal Scope** | Include "Continue with Google" on `web_ui_admin` for pre-existing `staff`, `host`, `admin`, and `superadmin` accounts only (no auto-registration). |
| **Q2** | **Verified Account Link Confirmation** | Use an interstitial password-confirmation page backed by a 5-minute `HttpOnly; SameSite=Lax` signed `link_token` cookie. |
| **Q3** | **Initial Password Setup Before Unlink** | Trigger the existing `account_action_token` password-setup flow from the profile page for `!locked!` users; leave legacy email-change/deactivation endpoints untouched in MVP. |
| **Q4** | **Google Profile Fields** | Populate `first_name`/`last_name` from `given_name`/`family_name` (with `name`/email local-part fallback) and ignore `picture` to keep `img-src` CSP unchanged. |
| **Q5** | **Unverified Account Conversion** | Auto-convert unverified `booker` accounts without password confirmation inside a transaction that revokes active sessions/OTPs/reset tokens, resets password to `!locked!`, and overwrites names. |
| **Q6** | **Transient OAuth State** | Store PKCE `code_verifier`, `state`, `nonce`, `next`, `locale`, `flow_intent`, and `initiating_user_id` in an `HttpOnly; SameSite=Lax; Secure` HS256-signed JWT cookie via `web_client` using a domain-separated key derived from `JWT_SECRET`. |
