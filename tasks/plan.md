# Implementation Plan: Host-Configurable Pre-Arrival Message Templates (#134)

**Spec Reference:** [`docs/specs/spec-134-feat-host-configurable-pre-arrival-message-templates.md`](../docs/specs/spec-134-feat-host-configurable-pre-arrival-message-templates.md)
**Intent Reference:** [`docs/intent/intent-134-feat-host-configurable-pre-arrival-message-templates.md`](../docs/intent/intent-134-feat-host-configurable-pre-arrival-message-templates.md)
**Baseline Commit:** `c95279af`
**Branch:** `feat/134-host-configurable-pre-arrival-message-templates`

## Cross-Cutting Rules (Apply to Every Task)
- **Task Gates (`CONSTRAINTS.md`):** After each task run `cargo fmt --check`, `SQLX_OFFLINE=true cargo clippy -p <touched crates> --all-targets --all-features -- -D warnings`, and `SQLX_OFFLINE=true cargo clippy -p <touched crates> --all-features -- -D missing_docs`. Every new public struct, enum, variant, field, and function requires a `///` doc comment (`RS-D1001`).
- **Panic & CSP Hygiene:** Zero `.unwrap()` or `.expect()` in production crates (`app_api/`, `common/`, `db_core/`, `web_client/src`, `web_ui_common/src`, `web_ui_guest/src`, `web_ui_admin/src`); zero new `#[allow(...)]`; zero inline `onclick`, zero `innerHTML`, and write only to `textarea.value` in `ui.js`.
- **DB Error & Migration Hygiene:** Applied migrations in `db_core/migrations/` are strictly immutable. Always create a new timestamped migration via `sqlx migrate add` and update offline SQLx metadata via `cargo sqlx prepare --workspace`.

## Dependency DAG

```text
Task 1 (common DTOs, validation & single-pass renderer)
    ├──► Task 2 (db_core migration, queries & SQLx prepare)
    │        └──► Task 3 (booking_api endpoints & integration tests)
    │                 └──► Task 4 (web_client ApiClient methods & tests)
    │                          ├──► Task 6 (web_ui_admin /admin/message-templates CRUD)
    │                          └──► Task 7 (web_ui_admin composer in messages.rs & requests.rs)
    └──► Task 5 (web_ui_common shell_admin nav & ui.js template-picker)
                                       │
                                       ▼
                                   Task 8 (Playwright E2E & Full Workspace Quality Gates)
```

## Tasks

- [x] **Task 1: Shared Template DTOs, Validation & Single-Pass Renderer (`common`)**
  - **Scope:** S
  - **Description:** Create `common/src/message_template.rs` and wire it into `common/src/lib.rs` (and re-export in `common/src/models.rs` if appropriate). Define `MAX_TEMPLATES_PER_HOST = 50`, `MessageTemplateResponse`, `CreateMessageTemplateRequest`, `UpdateMessageTemplateRequest`, `TemplateContext`, validation helpers (trimmed `title` 1..=100 chars rejecting all `char::is_control()`; trimmed `body` 1..=2000 chars rejecting `char::is_control()` except `\n`, `\r`, `\t`), and a single-pass `render_template_body(template_body: &str, ctx: &TemplateContext) -> String` scanner supporting `{{guest_name}}`, `{{listing_name}}`, `{{check_in_date}}`, `{{check_out_date}}`, and `{{confirmation_code}}` (`None` -> `""`, no second-order substitution, unknown tokens preserved). Add DB-free unit tests covering P0 happy path, boundary lengths, UTF-8, whitespace-only rejection, control-char rejection, `None` fields, and second-order `{{...}}` safety.
  - **Files Touched:**
    - `common/src/message_template.rs`
    - `common/src/lib.rs`
    - `common/src/models.rs`
  - **Acceptance Criteria:**
    - [x] All public items have `///` doc comments and zero `.unwrap()` / `.expect()`.
    - [x] `render_template_body` is strictly single-pass and preserves whitespace/newlines.
    - [x] Unit tests pass without database dependencies.
  - **Verification Command:** `cargo test -p common message_template`
  - **Dependencies:** None

- [x] **Task 2: PostgreSQL Migration, `db_core` Queries & Offline SQLx Metadata (`db_core`)**
  - **Scope:** S
  - **Description:** Run `sqlx migrate add create_message_template_table` to create the `message_template` table (`id`, `owner_user_id` FK -> `"user"(id) ON DELETE CASCADE`, `title`, `body`, `created_at`, `updated_at`, `CHECK` constraints, `idx_message_template_owner(owner_user_id, title ASC)`). Implement `db_core/src/message_template.rs` (`DbMessageTemplate`, `list_by_owner`, `list_for_owners` with deduplicated `owner_ids` and `= ANY($1)`, `count_by_owner`, `get_by_id`, `create`, `update` with `updated_at = NOW()` and `WHERE id = $1 AND owner_user_id = $2`, `delete` with `WHERE id = $1 AND owner_user_id = $2`). Run `cargo sqlx prepare --workspace` and add isolated `#[sqlx::test]` / transaction DB tests covering CRUD, ordering, empty slice, ownership isolation, `CHECK` constraints, and `ON DELETE CASCADE`.
  - **Files Touched:**
    - `db_core/migrations/<timestamp>_create_message_template_table.sql`
    - `db_core/src/message_template.rs`
    - `db_core/src/lib.rs`
    - `.sqlx/` (offline metadata)
  - **Acceptance Criteria:**
    - [x] Migration applies cleanly and existing migrations are untouched.
    - [x] `cargo sqlx prepare --workspace --check` passes.
    - [x] All `db_core` message template tests pass.
  - **Verification Command:** `cargo test -p db_core message_template`
  - **Dependencies:** Task 1

- [x] **Task 3: `booking_api` Template Endpoints, OpenAPI Routes & Integration Tests (`app_api/booking_api`)**
  - **Scope:** M
  - **Description:** Implement `app_api/booking_api/src/apis/message_templates.rs` and register `/api/v1/message-templates` (`GET`, `POST`, `PUT /{id}`, `DELETE /{id}`) in `routes.rs` with `require_user` middleware and `utoipa` OpenAPI schemas/paths. Annotate `POST`/`PUT` handlers with `#[tracing::instrument(skip_all)]`. Enforce `Host`/`Admin` role check (`UserRole::Staff` and `UserRole::Booker` -> `403`), `MAX_TEMPLATES_PER_HOST` quota on `POST` (`400`), ownership checks on `PUT`/`DELETE` (`404`), and Admin-only `?listing_id=<uuid>` lookup (`404` if listing unknown, deduplicated `[claims.sub, listing.user_id]`). Add isolated-DB integration tests covering P0 CRUD, P0 validation/quota (`400`), P1 errors (`401`, `404`, malformed UUID), and P1 IDOR/role guards (`403`, Host-to-Host `?listing_id=` isolation, Admin read-only access to host templates).
  - **Files Touched:**
    - `app_api/booking_api/src/apis/message_templates.rs`
    - `app_api/booking_api/src/apis/mod.rs`
    - `app_api/booking_api/src/apis/routes.rs`
    - `app_api/booking_api/src/apis/message_template_tests.rs`
  - **Acceptance Criteria:**
    - [x] All 4 endpoints return structured `ApiError` JSON payloads and pass `utoipa` schema checks.
    - [x] Sensitive template bodies are never logged by `tracing`.
    - [x] Integration tests pass for all P0/P1/IDOR scenarios.
  - **Verification Command:** `cargo test -p booking_api message_template`
  - **Dependencies:** Task 2

- [x] **Task 4: Typed `ApiClient` Methods & Tests (`web_client`)**
  - **Scope:** S
  - **Description:** Add `list_message_templates_as`, `create_message_template_as`, `update_message_template_as`, and `delete_message_template_as` to `ApiClient` in `web_client/src/client.rs` (propagating `?listing_id=` when `Some`). Add unit/mock-HTTP tests verifying query serialization, `200`/`201`/`204` handling, and `400`/`401`/`403`/`404` -> `ApiClientError` mapping.
  - **Files Touched:**
    - `web_client/src/client.rs`
  - **Acceptance Criteria:**
    - [x] All 4 methods have `///` doc comments and zero `.unwrap()` / `.expect()`.
    - [x] `web_client` tests pass for success and error responses.
  - **Verification Command:** `cargo test -p web_client message_template`
  - **Dependencies:** Task 3

- [x] **Task 5: Admin Sidebar Link & `ui.js` Composer Interactions (`web_ui_common`)**
  - **Scope:** S
  - **Description:** Add `"Message templates"` (`/admin/message-templates`) to the sidebar in `web_ui_common/src/shell_admin.rs` for `AdminRole::Host` and `AdminRole::Admin` (hidden for `AdminRole::Staff`). Update `web_ui_common/src/assets/ui.js` with: (1) `[data-template-picker]` `change` handler that checks non-empty draft via `window.confirm`, sets `textarea.value = body`, dispatches `input`, focuses `textarea`, and resets the `<select>`; (2) live character counter / >2000-char warning; (3) `textarea[data-submit-on-mod-enter]` `Ctrl/Cmd+Enter` submit; (4) `[data-reset-on-success]` guard checking `!responseText.includes('role="alert"')` so failed submissions preserve the draft. Add `shell_admin` component tests for role-gated nav visibility.
  - **Files Touched:**
    - `web_ui_common/src/shell_admin.rs`
    - `web_ui_common/src/assets/ui.js`
  - **Acceptance Criteria:**
    - [x] `"Message templates"` link renders for `Host`/`Admin` and is absent for `Staff`.
    - [x] `ui.js` uses zero `innerHTML` and preserves drafts on `role="alert"` responses.
    - [x] `web_ui_common` tests pass.
  - **Verification Command:** `cargo test -p web_ui_common`
  - **Dependencies:** Task 1

- [x] **Task 6: Dedicated `/admin/message-templates` Management Page (`web_ui_admin`)**
  - **Scope:** M
  - **Description:** Create `web_ui_admin/src/pages/message_templates.rs` and register it in `web_ui_admin/src/pages/mod.rs`. Implement `GET /admin/message-templates` (template list, placeholder reference card, create form, inline edit/delete forms) and `POST` handlers (`/admin/message-templates`, `/admin/message-templates/{id}`, `/admin/message-templates/{id}/delete`) guarded by `host_or_admin`. Add Topcoat SSR/handler tests covering CRUD submissions, validation error rendering, and `AdminRole::Staff` `403` rejection.
  - **Files Touched:**
    - `web_ui_admin/src/pages/message_templates.rs`
    - `web_ui_admin/src/pages/mod.rs`
  - **Acceptance Criteria:**
    - [x] Hosts and admins can create, edit, and delete templates via `/admin/message-templates`.
    - [x] `AdminRole::Staff` is rejected with `403`.
    - [x] `web_ui_admin` template page tests pass.
  - **Verification Command:** `cargo test -p web_ui_admin message_templates`
  - **Dependencies:** Task 4, Task 5

- [x] **Task 7: Messaging Composer Integration in `bookings/messages.rs` & `requests.rs` (`web_ui_admin`)**
  - **Scope:** M
  - **Description:** Create a shared Topcoat composer component (e.g. `web_ui_admin/src/components/message_composer.rs` or helper in `web_ui_admin/src/pages/`) rendering `<select data-template-picker="admin-message-text">` (with `<optgroup label="My templates">` / `<optgroup label="Host templates">` for admins, or `"No templates yet — Create one"` empty state), `"Manage templates"` link, and `<textarea id="admin-message-text" name="message_text" rows="4" maxlength="2000" data-submit-on-mod-enter="" ...>`. Wire it into `admin_messages_page` (`bookings/messages.rs`) and `host_thread` (`requests.rs` for `request_page` and `enquiry_page`), fetching templates concurrently via `tokio::join!` with graceful `Vec::new()` fallback on error, and resolving `TemplateContext` (`guest_name`, `listing_name`, dates, `confirmation_code`). Add SSR tests for both pages, empty state, admin `<optgroup>`, enquiry `None` fields, and template-fetch failure fallback.
  - **Files Touched:**
    - `web_ui_admin/src/pages/message_composer.rs` (shared composer; tests in `web_ui_admin/tests/message_composer.rs`)
    - `web_ui_admin/src/pages/bookings/messages.rs`
    - `web_ui_admin/src/pages/requests.rs`
    - `web_ui_admin/src/lib.rs` / `web_ui_admin/src/pages/mod.rs`
  - **Acceptance Criteria:**
    - [x] Both `bookings/messages.rs` and `requests.rs` render the template picker and `<textarea name="message_text">`.
    - [x] Template fetch failure logs `tracing::warn!` and still renders the working compose form.
    - [x] All `web_ui_admin` SSR tests pass.
  - **Verification Command:** `cargo test -p web_ui_admin`
  - **Dependencies:** Task 4, Task 5

- [x] **Task 8: Playwright E2E Flows & Full Workspace Quality Gates**
  - **Scope:** S
  - **Description:** Add Playwright E2E tests covering: creating a template with `{{guest_name}}` and `{{confirmation_code}}` at `/admin/message-templates`, selecting it in a booking thread to pre-fill `<textarea>` without auto-sending, non-empty draft `confirm` accept/cancel, editing and submitting via `Ctrl/Cmd+Enter` or Send, and verifying draft preservation on error. Run all `CONSTRAINTS.md` quality gates (`cargo fmt --check`, `SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D warnings`, `-D missing_docs`, `cargo sqlx prepare --workspace --check`, panic/float/env hygiene checks, and full workspace tests).
  - **Files Touched:**
    - `playwright/e2e/admin-portal/message-templates.spec.ts`
    - `playwright/e2e/guest-portal/booking-requests.spec.ts` (composer is now a textarea: send with Ctrl+Enter)
  - **Acceptance Criteria:**
    - [x] Playwright E2E tests pass.
    - [x] All `CONSTRAINTS.md` gates and workspace tests pass with zero warnings or regressions.
  - **Verification Command:** `SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D warnings && cargo test --workspace`
  - **Dependencies:** Task 6, Task 7
