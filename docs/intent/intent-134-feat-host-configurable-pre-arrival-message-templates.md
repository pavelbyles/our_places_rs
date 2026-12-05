# Intent: Host-Configurable Pre-Arrival Message Templates (Issue #134)

## Metadata
- **Author**: Pavel Byles
- **Date**: 2026-12-03
- **Status**: Approved
- **Target Area**: Full-Stack (`common`, `db_core`, `app_api/booking_api`, `web_client`, `web_ui_common`, `web_ui_admin`)
- **GitHub Issue**: [#134](https://github.com/pavelbyles/our_places_rs/issues/134)

---

## 1. Problem Statement & Motivation

Hosts frequently send similar pre-arrival information to guests—such as check-in instructions, gate and door access notes, driving directions, Wi-Fi credentials, or personalized welcome notes—via the host-to-guest messaging threads in `web_ui_admin` (`web_ui_admin/src/pages/bookings/messages.rs` and `web_ui_admin/src/pages/requests.rs`).

Currently, the compose form in both views is a blank single-line text input (`name="message_text"`). Typing or copy-pasting multi-part arrival instructions from external notes for every booking is repetitive and error-prone, while fully automated scheduled messages do not allow hosts to tailor details to a specific guest's stay (e.g., adding flight arrival times, custom gate codes, or personalizing the greeting).

---

## 2. Proposed Outcome (The Vision)

1. **Per-Host Pre-Arrival Message Template Management (`web_ui_admin`)**: Hosts and administrators can create, edit, and delete their own reusable pre-arrival message templates on a dedicated `/admin/message-templates` page (linked from the admin nav/inbox, with a quick "Manage templates" link next to the compose selector).
2. **Template Selection & Dynamic Pre-Fill in Messaging (`web_ui_admin`)**: When composing a message to a guest in `/admin/bookings/{code}/messages` (`messages.rs`) or request/enquiry threads (`requests.rs`), the host can pick a saved template from a selector. Selecting a template resolves simple placeholders (`{{guest_name}}`, `{{listing_name}}`, `{{check_in_date}}`, `{{check_out_date}}`, `{{confirmation_code}}`) and populates the multi-line `<textarea>` compose box.
   - When an admin replies on a booking/request, the selector includes the admin's own templates plus the listing host's templates (read-only).
   - If the compose box is empty, the template populates it directly; if non-empty, the UI prompts for confirmation before replacing (or allows appending).
3. **Human-in-the-Loop Customization Before Send**: Selecting a template **never sends immediately**. The host reviews and customizes the text in the `<textarea>` (supporting Enter-to-newline and Ctrl/Cmd+Enter or Send button to submit), then clicks **Send** to deliver the customized text as a normal message through the existing messaging pipeline.

---

## 3. Scope Boundaries

### In Scope (MVP)
- **PostgreSQL Storage (`db_core`)**: New immutable SQLx migration creating a per-host message template table (keyed by owner `user_id`, with title/label, body, and timestamps) and compile-time verified queries.
- **Shared Domain & Validation (`common`)**: Shared DTOs, pure validation rules (title/body length limits), and pure placeholder substitution helper (`{{guest_name}}`, `{{listing_name}}`, `{{check_in_date}}`, `{{check_out_date}}`, `{{confirmation_code}}`).
- **API Endpoints (`app_api/booking_api` & `web_client`)**:
  - Authenticated CRUD endpoints for the current user's templates (`GET`, `POST`, `PATCH`/`PUT`, `DELETE`).
  - Endpoint/query support for fetching templates usable in a booking/conversation context (current user's templates + listing host's templates when the caller is an admin).
- **Admin Management UI (`web_ui_admin`)**:
  - Dedicated `/admin/message-templates` page linked from admin nav/inbox.
  - Create, edit, and delete templates with clear documentation of supported placeholders.
- **Messaging Compose Integration (`web_ui_admin` + `web_ui_common`)**:
  - Upgrade `name="message_text"` in `web_ui_admin/src/pages/bookings/messages.rs` and `web_ui_admin/src/pages/requests.rs` to a multi-line `<textarea>` (Enter for newline, Ctrl/Cmd+Enter or Send button to submit).
  - Add a template selector and "Manage templates" link alongside the compose form.
  - Lightweight vanilla JS in `web_ui_common/src/assets/ui.js` to pre-fill the `<textarea>` with placeholder-resolved text, prompting before overwriting non-empty draft text (or offering append).
- **Test Coverage**: Unit tests in `common`, API/DB authorization and CRUD tests in `booking_api`, and Topcoat UI / E2E tests in `web_ui_admin`.

### Out of Scope / Non-Goals
- **Automated / Scheduled Sending**: Automatically dispatching pre-arrival messages N days before check-in without host review.
- **Per-Listing Template Scoping**: Templates are per-host in v1 (using `{{listing_name}}` and manual edits for property specifics).
- **Rich Text / HTML Formatting or Attachments**: Plain text only, compatible with `booking_message.message_text` (max 2000 characters).
- **Guest-Facing Template Visibility**: Guests only see the final sent message.
- **Third-Party Channel Sync**: Pushing templates to external PMS/OTA messaging APIs.

---

## 4. Affected Systems & Stakeholders

- **User Personas**:
  - **Hosts**: Create/maintain their own pre-arrival templates and insert/customize them when messaging guests.
  - **Administrators**: Manage their own templates and can use a listing host's templates (read-only) when replying on that host's bookings/requests.
  - **Guests**: Indirectly benefit from clearer, faster, and more consistent pre-arrival communication.
- **System Components**:
  - **`common`**: Template DTOs, validation, and pure placeholder substitution logic.
  - **`db_core`**: New immutable SQLx migration for per-host templates.
  - **`app_api/booking_api`**: Authenticated CRUD endpoints and host/admin visibility scoping.
  - **`web_client`**: Typed API client methods for template CRUD and thread template listing.
  - **`web_ui_common`**: `ui.js` support for template pre-fill, non-empty overwrite confirmation/append, and Ctrl/Cmd+Enter submit on `<textarea>`.
  - **`web_ui_admin`**: `/admin/message-templates` page, nav/inbox links, and compose-box integration in `bookings/messages.rs` and `requests.rs`.

---

## 5. Constraints & Non-Negotiable Invariants

- **Domain & Data Integrity**:
  - Applied migrations in `db_core/migrations/` are strictly immutable; create a new timestamped migration via `sqlx migrate add`.
  - Sending a message populated from a template must use the exact same persistence, unread-tracking, and notification path (`booking_message` / `conversations`) as manually typed messages.
  - Zero `.unwrap()` or `.expect()` in production crates (`app_api/`, `common/`, `db_core/`, `web_client/`, `web_ui_*/`).
  - 100% `///` doc-comment coverage on all new public structs, fields, enums, and functions (`RS-D1001`).
- **Performance Budgets**:
  - Cloud Run scale-to-zero cold start budget: $< 300\text{ms}$ p50, $< 1\text{s}$ p95 ($0.25\text{ vCPU}$, $256\text{MB RAM}$).
  - Zero blocking synchronous I/O on Tokio async worker threads.
- **Security & Compliance**:
  - Strict ownership enforcement: hosts can only read, edit, or delete their own templates; admins can read (but not mutate) a listing host's templates when replying on that host's booking/request.
  - Input validation and HTML escaping via Topcoat SSR to prevent XSS when rendering template titles, bodies, or resolved guest/listing names.
  - Sensitive property access details (gate codes, Wi-Fi passwords) in templates must never be exposed on unauthenticated or guest-facing endpoints prior to explicit host send.

---

## 6. Success Metrics & Signals

- **Leading Indicator**:
  - Hosts can create/save a pre-arrival template at `/admin/message-templates`, insert it into a booking or request/enquiry `<textarea>` with placeholder substitution, customize it, and send it without page errors.
  - Zero regressions in existing booking/conversation messaging tests.
- **Lagging Indicator**:
  - Reduction in time hosts spend composing repetitive pre-arrival messages and fewer guest follow-up questions regarding check-in/access details.

---

## 7. Open Questions & Policy Concerns

All Stage 1 policy and scoping questions resolved via `/grill-me`:
- [x] **Template Scoping**: Per-host templates (shared across all listings owned by a host).
- [x] **Storage Architecture**: New PostgreSQL table via a new SQLx migration.
- [x] **Dynamic Placeholders**: Simple token substitution on pre-fill (`{{guest_name}}`, `{{listing_name}}`, `{{check_in_date}}`, `{{check_out_date}}`, `{{confirmation_code}}`).
- [x] **Compose Input UX**: Upgrade `<input name="message_text">` to a multi-line `<textarea>` (Enter for newline, Ctrl/Cmd+Enter or Send button to submit) in both `messages.rs` and `requests.rs`.
- [x] **Overwrite vs. Append**: Replace if empty; prompt for confirmation before replacing (or append) if non-empty.
- [x] **Management UI Placement**: Dedicated `/admin/message-templates` page linked from admin nav/inbox, plus a quick "Manage templates" link next to the compose selector.
- [x] **Admin vs. Host Ownership**: Each user manages their own templates; admins see their own + the listing host's templates (read-only) when replying on a booking/request.
