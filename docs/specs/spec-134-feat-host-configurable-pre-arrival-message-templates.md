# Spec 134: Host-Configurable Pre-Arrival Message Templates

> **Engineering Review Status**: LOCKED
> **Review Date**: 2026-12-03
> **Review Panel**: Lead Architect, Edge Case Analyst, Security Reviewer, DB Guardian, QA Strategist

## Overview

Hosts and administrators frequently send repetitive pre-arrival information to guests—such as check-in instructions, gate and door access notes, driving directions, Wi-Fi details, and welcome notes—through the booking message thread (`web_ui_admin/src/pages/bookings/messages.rs`) and request/enquiry conversation threads (`web_ui_admin/src/pages/requests.rs`). Typing or copy-pasting these instructions from external notes for every booking is slow and error-prone, while fully automated scheduled messages prevent hosts from tailoring stay-specific details before sending.

This specification defines an end-to-end **Pre-Arrival Message Templates** system:
1. **Per-host reusable templates** stored in PostgreSQL (`message_template` table, capped at `MAX_TEMPLATES_PER_HOST = 50` per user) and managed via a dedicated `/admin/message-templates` page in `web_ui_admin`.
2. **Human-in-the-loop compose pre-fill**: Selecting a template in `bookings/messages.rs` or `requests.rs` resolves dynamic stay placeholders (`{{guest_name}}`, `{{listing_name}}`, `{{check_in_date}}`, `{{check_out_date}}`, `{{confirmation_code}}`) via a single-pass scanner and populates a multi-line `<textarea>` without auto-sending.
3. **Admin + host visibility**: Each host or admin manages their own templates; when an admin replies on a booking/request, the compose selector surfaces the admin's own templates plus the listing host's templates (read-only).

---

## Requirements

### Functional Requirements
1. **Template Management (`/admin/message-templates`)**:
   - Hosts and admins can view a list of their saved templates (ordered by `title ASC`, aligned with `idx_message_template_owner`).
   - Hosts and admins can create a new template with a `title` (trimmed 1–100 chars, single-line, no control chars) and `body` (trimmed 1–2,000 chars, matching `booking_message.message_text` limits, allowing `\n`, `\r`, `\t`).
   - Per-host quota: maximum `MAX_TEMPLATES_PER_HOST = 50` templates per user (`400 Bad Request` / `VALIDATION_ERROR` when exceeded).
   - Hosts and admins can edit and delete their own templates.
   - The management UI documents supported placeholders (`{{guest_name}}`, `{{listing_name}}`, `{{check_in_date}}`, `{{check_out_date}}`, `{{confirmation_code}}`).
   - Staff users (`AdminRole::Staff`, who only access `/admin/turnovers`) do not have access to `/admin/message-templates` (guarded by `host_or_admin`).
2. **Compose Selector & Pre-Fill (`bookings/messages.rs` & `requests.rs`)**:
   - Both `/admin/bookings/{code}/messages` and `host_thread` in `requests.rs` (`/admin/requests/{id}` and `/admin/enquiries/{id}`) render a template selector (`<select>`) and a `"Manage templates"` link (`/admin/message-templates`) alongside the compose form.
   - For a host, the selector lists their own templates. For an admin, the selector lists their own templates plus the listing host's templates (grouped via `<optgroup label="My templates">` and `<optgroup label="Host templates">`; deduplicated when the admin is also the listing owner).
   - Selecting a template resolves the supported placeholders using the current booking/request/enquiry `TemplateContext` and populates `<textarea name="message_text">` client-side via `web_ui_common/src/assets/ui.js`.
   - Selecting a template **never** submits the form; the host can review, edit, and append custom details before clicking **Send**.
3. **Overwrite vs. Append Protection**:
   - If the compose `<textarea>` is empty (or whitespace-only), selecting a template populates it immediately.
   - If the compose `<textarea>` already contains text, `ui.js` prompts `window.confirm("Replace your current draft with this template?")` before overwriting (and resets the `<select>` to default if cancelled).
4. **Multi-Line Compose Input (`<textarea>`) & Safe Reset**:
   - Upgrade `<input id="admin-message-text" name="message_text">` in `web_ui_admin/src/pages/bookings/messages.rs` and `web_ui_admin/src/pages/requests.rs` to `<textarea id="admin-message-text" name="message_text" rows="4" maxlength="2000" data-submit-on-mod-enter="" ...>`.
   - `Enter` inserts a newline; `Ctrl+Enter` / `Cmd+Enter` or clicking **Send** submits the form via HTMX (`hx-post`).
   - `ui.js` only resets `[data-reset-on-success]` forms when the HTMX response is successful **and** does not contain a `role="alert"` error fragment, preserving the host's draft on backend validation errors (such as resolved text exceeding 2,000 chars).
5. **Delivery via Existing Pipeline**:
   - Submitting the populated/edited message uses the existing `POST /admin/bookings/{code}/messages`, `POST /admin/requests/{id}/messages`, and `POST /admin/enquiries/{id}/messages` handlers, preserving unread tracking, audit history, and email notifications.

### Exclusions / Non-Goals
- Automated or scheduled message dispatch without host review.
- Per-listing template scoping in v1 (templates are per-host; `{{listing_name}}` and manual edits cover property specifics).
- Rich text / HTML formatting, Markdown rendering, or file attachments in templates.
- Guest-facing visibility of template names or unpopulated templates.
- External OTA/PMS template synchronization.

---

## Edge Cases & Failure States

1. **Populating `TemplateContext` (`guest_name` and `listing_name`)**:
   - `BookingResponse`, `BookingRequestResponse`, and `EnquiryResponse` do not directly carry `guest_name` (and `BookingResponse` does not carry `listing_name` directly).
   - **In `bookings/messages.rs`**:
     - `listing_name` is resolved from the already-loaded `listings` (`scoped_listings`) by matching `booking.listing_id`.
     - `guest_name` is resolved by fetching the guest user profile via `api.get_user_by_id_as(booking.guest_id, &token)` (or falling back to `thread.messages` guest `sender_name`, then `None` if unavailable—never failing the page load).
   - **In `requests.rs`**:
     - `listing_name` is populated from `details.listing.name`.
     - `guest_name` is populated from the request/enquiry guest name if present on the detail payload, or by guest user lookup / `messages` fallback, defaulting to `None` if unavailable.
2. **Missing Optional Placeholders (e.g., Enquiries without Dates or Confirmation Code)**:
   - Enquiries may have `check_in_date = None`, `check_out_date = None`, or `confirmation_code = None`.
   - `render_template_body` substitutes `None` with `""` strictly, without global whitespace collapsing, so intentional multi-line/indented formatting in templates is never corrupted.
3. **Second-Order Placeholder Substitution**:
   - `render_template_body` must be implemented as a **single-pass scanner** over `template_body` (scanning for `{{...}}` tokens and writing to a single output `String`), never sequential `.replace()` calls. Thus, a `guest_name` or `listing_name` containing `{{confirmation_code}}` is emitted literally and never re-expanded.
4. **Resolved Text Exceeds 2,000 Characters & Draft Preservation**:
   - Setting `textarea.value = body` in JS bypasses HTML `maxlength="2000"` enforcement.
   - `ui.js` displays a live character count / over-limit warning when `textarea.value.length > 2000` so the host can trim before submitting.
   - If submitted over-limit, `admin_send_message` / `send_reply` return an inline `<p role="alert">` error; `ui.js` checks that the HTMX response does not contain `role="alert"` before calling `form.reset()`, preventing silent draft loss.
5. **Graceful Degradation on Template Fetch Failure**:
   - `admin_messages_page`, `request_page`, and `enquiry_page` fetch templates concurrently with thread messages via `tokio::join!`.
   - If `list_message_templates_as` fails or times out, the handler logs `tracing::warn!` and falls back to `Vec::new()` so hosts can always read and reply to guests.
6. **Per-Host Quota & Bounded Queries**:
   - `MAX_TEMPLATES_PER_HOST = 50` prevents unbounded SSR HTML payload growth (`<option data-template-body="...">`) and protects the 256MB Cloud Run memory budget under abusive/1000x load.
   - SQL queries include `LIMIT 50` (or `LIMIT 100` for combined admin + host queries).
7. **Control Characters & XSS**:
   - `title` rejects all `char::is_control()` characters (including `\n`, `\r`, `\t`).
   - `body` rejects all `char::is_control()` characters except `\n`, `\r`, `\t`.
   - Topcoat SSR escapes all rendered strings (`title`, `body`, `data-template-body`); `ui.js` writes only to `textarea.value`.
8. **Zero Templates Configured**:
   - If 0 templates are available, the compose area renders a subtle `"No templates yet — Create one"` link to `/admin/message-templates` instead of an empty `<select>`.

---

## Technical Implementation

### Data Models & Schema

#### 1. PostgreSQL Migration (`db_core/migrations/<timestamp>_create_message_template_table.sql`)
Create a new immutable migration via `sqlx migrate add create_message_template_table`:

```sql
CREATE TABLE message_template (
    id UUID PRIMARY KEY,
    owner_user_id UUID NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT chk_message_template_title_len CHECK (char_length(trim(title)) BETWEEN 1 AND 100),
    CONSTRAINT chk_message_template_body_len CHECK (char_length(trim(body)) BETWEEN 1 AND 2000)
);

CREATE INDEX idx_message_template_owner ON message_template(owner_user_id, title ASC);
```

#### 2. `db_core` Module (`db_core/src/message_template.rs`)
- `DbMessageTemplate` struct (`id: Uuid`, `owner_user_id: Uuid`, `title: String`, `body: String`, `created_at: DateTime<Utc>`, `updated_at: DateTime<Utc>`).
- All public items documented with `///` (`#![deny(missing_docs)]` in `db_core/src/lib.rs`) and zero `.unwrap()` / `.expect()`.
- Compile-time verified `sqlx::query_as!` / `sqlx::query!` functions:
  - `list_by_owner(pool, owner_user_id) -> Result<Vec<DbMessageTemplate>>` (`ORDER BY title ASC LIMIT 50`)
  - `list_for_owners(pool, owner_ids: &[Uuid]) -> Result<Vec<DbMessageTemplate>>` (deduplicates `owner_ids`, `WHERE owner_user_id = ANY($1) ORDER BY title ASC LIMIT 100`)
  - `count_by_owner(pool, owner_user_id) -> Result<i64>`
  - `get_by_id(pool, id) -> Result<Option<DbMessageTemplate>>`
  - `create(pool, id, owner_user_id, title, body) -> Result<DbMessageTemplate>`
  - `update(pool, id, owner_user_id, title, body) -> Result<Option<DbMessageTemplate>>` (`SET title = $3, body = $4, updated_at = NOW() WHERE id = $1 AND owner_user_id = $2 RETURNING ...`)
  - `delete(pool, id, owner_user_id) -> Result<bool>` (`WHERE id = $1 AND owner_user_id = $2`)

#### 3. Shared Domain & Validation (`common/src/message_template.rs` & `common/src/models.rs`)
All public structs, fields, enums, and functions have `///` doc comments (`RS-D1001`) and zero `.unwrap()` / `.expect()`.
- `pub const MAX_TEMPLATES_PER_HOST: i64 = 50;`
- `MessageTemplateResponse`: `id: Uuid`, `owner_user_id: Uuid`, `title: String`, `body: String`, `created_at: DateTime<Utc>`, `updated_at: DateTime<Utc>`.
- `CreateMessageTemplateRequest` / `UpdateMessageTemplateRequest` (`Validate` + custom validator):
  - `title`: trimmed `char_length` 1..=100, rejects all `char::is_control()`.
  - `body`: trimmed `char_length` 1..=2000, rejects `char::is_control()` except `\n`, `\r`, `\t`.
- `TemplateContext`:
  - `guest_name: Option<String>`
  - `listing_name: Option<String>`
  - `check_in_date: Option<String>`
  - `check_out_date: Option<String>`
  - `confirmation_code: Option<String>`
- `pub fn render_template_body(template_body: &str, ctx: &TemplateContext) -> String`:
  - Single-pass scanner replacing `{{guest_name}}`, `{{listing_name}}`, `{{check_in_date}}`, `{{check_out_date}}`, and `{{confirmation_code}}` (`None` -> `""`), preserving unrecognized `{{...}}` tokens literally and never re-scanning substituted values.

---

### API Endpoints (`app_api/booking_api/src/apis/message_templates.rs`)

Registered in `app_api/booking_api/src/apis/routes.rs` under `/api/v1/message-templates` with `require_user` middleware and `utoipa` OpenAPI annotations. All handlers annotated with `#[tracing::instrument(skip_all)]` so template bodies (which may contain gate codes or Wi-Fi passwords) are never logged.

| Method | Path | Auth & Scoping | Status Codes |
| :--- | :--- | :--- | :--- |
| `GET` | `/api/v1/message-templates` | Host or Admin (`Claims`). Optional query `?listing_id=<uuid>`: if caller is Admin and `listing_id` is provided, looks up the listing's `user_id` (`404` if listing not found), deduplicates `[claims.sub, listing.user_id]`, and returns combined templates. Non-admin callers ignore `listing_id` and receive only their own templates (`claims.sub`). | `200`, `401`, `403`, `404` |
| `POST` | `/api/v1/message-templates` | Host or Admin (`Claims`). Validates trimmed `title`/`body` and checks `count_by_owner < MAX_TEMPLATES_PER_HOST` before inserting with `owner_user_id = claims.sub`. | `201`, `400`, `401`, `403` |
| `PUT` | `/api/v1/message-templates/{id}` | Host or Admin (`Claims`). Validates trimmed `title`/`body`; updates only if `owner_user_id == claims.sub`. | `200`, `400`, `401`, `403`, `404` |
| `DELETE` | `/api/v1/message-templates/{id}` | Host or Admin (`Claims`). Deletes only if `owner_user_id == claims.sub`. | `204`, `401`, `403`, `404` |

- **Role Guard**: `UserRole::Staff` and `UserRole::Booker` receive `403 Forbidden`.
- **Error Payloads**: Structured JSON via `ApiError` (`VALIDATION_ERROR`, `FORBIDDEN`, `NOT_FOUND`).

---

### `web_client` Integration (`web_client/src/`)
Add typed methods on `ApiClient`:
- `list_message_templates_as(&self, token: &str, listing_id: Option<Uuid>) -> Result<Vec<MessageTemplateResponse>, ApiClientError>`
- `create_message_template_as(&self, req: &CreateMessageTemplateRequest, token: &str) -> Result<MessageTemplateResponse, ApiClientError>`
- `update_message_template_as(&self, id: Uuid, req: &UpdateMessageTemplateRequest, token: &str) -> Result<MessageTemplateResponse, ApiClientError>`
- `delete_message_template_as(&self, id: Uuid, token: &str) -> Result<(), ApiClientError>`

---

### Frontend Views (`web_ui_common` & `web_ui_admin`)

#### 1. Navigation (`web_ui_common/src/shell_admin.rs`)
- Add `"Message templates"` (`/admin/message-templates`) link to the admin sidebar for `AdminRole::Host` and `AdminRole::Admin` (hidden for `AdminRole::Staff`).

#### 2. Template Management Page (`web_ui_admin/src/pages/message_templates.rs`)
- Guarded by `host_or_admin(cx).await?` (rejects `Staff` with `403`).
- `GET /admin/message-templates`: Lists the signed-in user's templates with Edit/Delete actions and a "New template" form. Documents supported placeholders (`{{guest_name}}`, `{{listing_name}}`, `{{check_in_date}}`, `{{check_out_date}}`, `{{confirmation_code}}`).
- `POST /admin/message-templates`: Creates a template and redirects (`303 See Other`) or renders validation error feedback.
- `POST /admin/message-templates/{id}`: Updates a template (`title`, `body`).
- `POST /admin/message-templates/{id}/delete`: Deletes a template.

#### 3. Messaging Compose Integration (`web_ui_admin/src/pages/bookings/messages.rs` & `web_ui_admin/src/pages/requests.rs`)
- Shared Topcoat component used by both `admin_messages_page` and `host_thread`:
  - Renders `<select id="template-picker" data-template-picker="admin-message-text">` with `<option>` elements carrying `data-template-body` (pre-rendered server-side via `common::message_template::render_template_body`).
  - For admins when host templates are present (`t.owner_user_id != user.id`), groups options into `<optgroup label="My templates">` and `<optgroup label="Host templates">`.
  - When 0 templates are available, renders `"No templates yet — Create one"` linking to `/admin/message-templates`.
  - Renders `<textarea id="admin-message-text" name="message_text" rows="4" maxlength="2000" data-submit-on-mod-enter="" required ...>` with live character count indicator and `"Manage templates"` link.
- **`web_ui_common/src/assets/ui.js`**:
  - `[data-template-picker]` `change` handler: checks `textarea.value.trim().length > 0`, prompts `window.confirm` before overwriting (resetting picker if cancelled), sets `textarea.value = body`, dispatches `input` event, focuses `textarea`, and resets picker to `""`.
  - `textarea[data-submit-on-mod-enter]` `keydown` handler: submits form on `(e.ctrlKey || e.metaKey) && e.key === "Enter"`.
  - `[data-reset-on-success]` `htmx:afterRequest` handler: skips `form.reset()` if `event.detail.xhr.responseText` contains `role="alert"` so drafts are preserved on backend validation failures.

#### 4. Background Workers
- No new background workers required. Submitting the message uses the existing `send_booking_message` / `post_conversation_message` email outbox pipeline.

---

## Performance Considerations

- **Database Query Complexity**:
  - `idx_message_template_owner` on `(owner_user_id, title ASC)` satisfies `ORDER BY title ASC LIMIT 50` in $O(\log N + K)$ with $K \le 50$.
  - Fetching templates for a message thread uses a single indexed `SELECT ... WHERE owner_user_id = ANY($1) ORDER BY title ASC LIMIT 100` concurrently with thread messages via `tokio::join!`.
- **Placeholder Substitution**:
  - Single-pass `render_template_body` operates on $\le 2,000$-char templates in $O(L)$ time.
- **Cloud Run Scale-to-Zero Budget**:
  - Zero new crates or heavy dependencies; bounded template count (`MAX_TEMPLATES_PER_HOST = 50`) caps SSR HTML payload size well within the $256\text{MB}$ RAM budget and $< 300\text{ms}$ p50 cold-start budget.

---

## Security Mitigations

- **IDOR / Broken Access Control (OWASP A01)**:
  - `PUT` and `DELETE` execute `WHERE id = $1 AND owner_user_id = $2` using `claims.sub` from the verified JWT.
  - `?listing_id=` is only honoured for `Admin` callers and remains read-only; `Host` callers always receive only `claims.sub` templates.
  - `UserRole::Staff` and `UserRole::Booker` are rejected with `403 Forbidden` on both API and UI routes.
- **XSS / Injection (OWASP A03)**:
  - All SQLx queries are parameterized (`sqlx::query!` / `sqlx::query_as!`).
  - Topcoat SSR escapes `title`, `body`, and `data-template-body`; `ui.js` writes only to `textarea.value` (never `innerHTML`).
- **Sensitive Data Exposure (OWASP A02)**:
  - `#[tracing::instrument(skip_all)]` on `POST`/`PUT` API handlers prevents logging gate codes or Wi-Fi passwords.
  - Templates are never exposed on guest-facing endpoints (`web_ui_guest` or `/api/v1/bookings/{id}/messages`).

---

## Test Plan

### 1. Unit Tests (`cargo test -p common`) — No DB Required
- **P0 Happy Path**: `CreateMessageTemplateRequest` / `UpdateMessageTemplateRequest` valid `title` and multi-line `body`; `render_template_body` substitutes all 5 placeholders accurately.
- **P0 Empty / Invalid Input**: Whitespace-only `title`/`body`, `title` > 100 chars (including multi-byte UTF-8), `body` > 2000 chars, control chars in `title` (`\n`, `\r`, `\t`, `\0`), invalid control chars in `body` (`\0`).
- **P1 Edge Cases**: `None` optional fields replaced with `""` without collapsing intentional whitespace; unknown `{{foo}}` tokens preserved; single-pass safety when `guest_name` contains `{{confirmation_code}}`; HTML special chars preserved.

### 2. Database Tests (`cargo test -p db_core`) — Isolated Transactions / `#[sqlx::test]`
- **P0 Happy Path**: `create`, `get_by_id`, `list_by_owner` (ordered `title ASC`), `list_for_owners` (multi-owner `ANY($1)` and deduplication), `count_by_owner`, `update` (verifying `updated_at` advances), `delete`.
- **P0 Empty / Boundary**: `list_for_owners` with empty slice `&[]`; DB `CHECK` constraints (`chk_message_template_title_len`, `chk_message_template_body_len`); `ON DELETE CASCADE` when owner user is deleted.
- **P1 Ownership**: `update` returns `None` and `delete` returns `false` when `owner_user_id` does not match.

### 3. API Integration Tests (`cargo test -p booking_api`) — Isolated DB Transactions
- **P0 Happy Path**: Full CRUD lifecycle (`POST` 201 -> `GET` 200 -> `PUT` 200 -> `DELETE` 204) as Host.
- **P0 Empty / Invalid Input**: `POST`/`PUT` with empty/whitespace-only or over-length `title`/`body` returns `400`; creating > `MAX_TEMPLATES_PER_HOST` returns `400`.
- **P1 Error Handling**: Unauthenticated requests return `401`; `PUT`/`DELETE` on non-existent ID returns `404`; `GET ?listing_id=<unknown>` as Admin returns `404`.
- **P1 Authorization / IDOR**:
  - `UserRole::Booker` and `UserRole::Staff` receive `403`.
  - Host B attempting `PUT`/`DELETE` on Host A's template receives `404`.
  - Host B passing Host A's `?listing_id=` on `GET` still receives only Host B's templates (never Host A's).
  - Admin calling `GET ?listing_id=<host_a_listing>` receives Admin's + Host A's templates (deduplicated if Admin owns listing); Admin `PUT`/`DELETE` on Host A's template is rejected.

### 4. Client & Shared UI Tests (`cargo test -p web_client -p web_ui_common`)
- **`web_client`**: Unit/mock-HTTP tests for `list_message_templates_as` (with and without `listing_id`), `create_message_template_as`, `update_message_template_as`, `delete_message_template_as`, and `400`/`401`/`403`/`404` -> `ApiClientError` mapping.
- **`web_ui_common`**: `shell_admin` component tests verifying `"Message templates"` nav link is rendered for `Host`/`Admin` and hidden for `Staff`.

### 5. Admin UI & E2E Tests (`cargo test -p web_ui_admin`, Playwright)
- **Topcoat SSR (`web_ui_admin`)**:
  - `/admin/message-templates` GET/POST create/update/delete handlers, validation error rendering, and `AdminRole::Staff` `403` guard.
  - `bookings/messages.rs` and `requests.rs` (`request_page` and `enquiry_page` with `None` dates/code): renders `<textarea name="message_text">`, `<select data-template-picker>`, `"Manage templates"` link, zero-template empty state, and Admin `<optgroup label="My templates">` / `<optgroup label="Host templates">`.
  - Template fetch failure fallback: page still renders compose `<textarea>` when template API returns error.
- **Playwright E2E**:
  - Host creates template with `{{guest_name}}` and `{{confirmation_code}}` at `/admin/message-templates`.
  - Host opens booking thread, selects template, verifies `<textarea>` is pre-filled and **not** auto-sent.
  - Non-empty draft confirmation: typing text, selecting a template, cancelling `confirm` preserves draft; accepting replaces it.
  - `Ctrl/Cmd+Enter` or Send submits customized message; failed submit (`role="alert"`) preserves draft; successful submit appends bubble and clears `<textarea>`.

---

## Acceptance Criteria

- [ ] Hosts and admins can create, edit, and delete per-host pre-arrival message templates (up to 50) at `/admin/message-templates` in `web_ui_admin`.
- [ ] In both booking message threads (`/admin/bookings/{code}/messages`) and request/enquiry threads (`web_ui_admin/src/pages/requests.rs`), hosts can select a template to populate the message compose `<textarea>`.
- [ ] Selecting a template resolves `{{guest_name}}`, `{{listing_name}}`, `{{check_in_date}}`, `{{check_out_date}}`, and `{{confirmation_code}}` in a single pass and prompts before overwriting non-empty draft text.
- [ ] The populated message remains editable in the multi-line `<textarea>` and is only sent when the host submits the form; failed submissions preserve the draft.
- [ ] Sending delivers the customized text through the existing booking/conversation messaging pipeline.
- [ ] `cargo sqlx prepare --workspace --check`, `SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D warnings -D missing_docs`, and all unit/integration/UI/E2E tests pass.
