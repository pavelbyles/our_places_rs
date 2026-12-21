# Spec 151: Standardize PostgreSQL Connection Config, Harden Credentials, and Tune Pool Lifecycle

> Driven by GitHub Issue #151 (coordinates with #145). Intent: [intent-151](../intent/intent-151-standardize-postgres-connection-config-harden-credent.md).
>
> **Engineering Review Status**: LOCKED
> **Review Date**: 2026-12-21 (2 rounds)
> **Review Panel**: Lead Architect, Edge Case Analyst, Security Reviewer, DB Guardian, QA Strategist

## Overview

Standardize how all backend services and jobs (`booking_api`, `listing_api`, `user_api`, `image_worker`, `email_worker`, `calendar_sync_job`, and the new `db_migrate` job) configure, secure, and manage PostgreSQL connections across local development, CI, and GCP Cloud Run.

Key architectural shifts:
1. **Single `PgConnectOptions` Config Path**: Replace the legacy `cloud: bool` / `instance_name` URL-building branches and duplicated `EA__DATABASE__*` CI variables with a unified builder in `db_core::connection` driven by a base URL (`EA__DATABASE__DATABASE_URL`), optional password override (`EA__DATABASE__PASSWORD`), and optional schema (`EA__DATABASE__SCHEMA` → `options=-c search_path=<schema>`).
2. **Secret Manager & Safe Logging**: Remove plaintext database passwords and `SYSTEM_ADMIN_PASSWORD` from Cloud Run `env_vars` and URLs, inject `EA__DATABASE__PASSWORD` (`db-password-<env>:latest`) and `SYSTEM_ADMIN_PASSWORD` (`system-admin-password-<env>:latest`, scoped exclusively to `db_migrate`) from GCP Secret Manager, redact credentials via a shared `redact_database_url` helper (covering both `userinfo` and `?password=` query params), and remove cleartext `connection_string()` logging in `image_worker` and `email_worker`.
3. **Scale-to-Zero Lazy Pools**: Configure `min_connections(0)`, `idle_timeout(60s)`, `max_lifetime(1800s)`, `acquire_timeout(10s)`, `connect_lazy_with`, and validated env-configurable `max_connections` (`EA__DATABASE__MAX_CONNECTIONS`). Return `Result<PgPool, DbConnectionError>` instead of calling `std::process::exit(1)`.
4. **Private IP + VPC-Connected `db_migrate` Cloud Run Job**: Repair `infra/modules/network/main.tf` (VPC + `/20` subnet + Private Services Access) and `infra/modules/db/main.tf` (`private_network`, `ssl_mode = "ENCRYPTED_ONLY"`, `lifecycle.ignore_changes` on passwords, two-phase `db_ipv4_enabled` cutover to `false`), keep Cloud Run's built-in `--add-cloudsql-instances` mTLS proxy paired with Direct VPC Egress (no Auth Proxy sidecar), and move schema creation, `sqlx` migrations, `initialize_system_admin`, and feature-branch `DROP SCHEMA` out of service startups and public CI `cloud-sql-proxy` into a dedicated Rust Cloud Run Job (`db_migrate`) executed in an upstream `migrate-db` CI job.

**Personas**: Platform Operators / DevOps · Backend Engineers · CI/CD Maintainers.

---

## Requirements

### Functional Requirements

1. **Unified Connection Options (`db_core::connection` & `api_core::settings`)**
   - `DatabaseSettings` removes `cloud: bool` and `instance_name: String` and provides:
     - `database_url: Option<String>` (primary base URL, TCP or Cloud SQL Unix socket `?host=/cloudsql/...`, without embedded password in cloud)
     - `password: Option<String>` (optional override; when `pw.trim()` is non-empty, applies the raw untrimmed `pw` via `PgConnectOptions::password`, overriding any password in `database_url` or fallback TCP fields; whitespace-only or `None` applies no override)
     - `schema: Option<String>` (optional PostgreSQL schema name; when trimmed value is non-empty, validated and attached via `.options([("search_path", trimmed_schema)])`)
     - `max_connections: u32` (default `5`, overridden via `EA__DATABASE__MAX_CONNECTIONS`, strictly validated `>= 1`)
     - `idle_timeout_secs: u64` (default `60`, strictly validated `>= 1`)
     - `max_lifetime_secs: u64` (default `1800`, strictly validated `>= 1` and `>= idle_timeout_secs`)
     - `acquire_timeout_secs: u64` (default `10`, strictly validated `>= 1`)
     - Local TCP fallback fields (`username`, `host`, `port`, `database_name`) remain supported when `database_url` is unset, with `password` **removed from all `config/Default.toml` files** so `Default.toml` never clobbers a password embedded in `EA__DATABASE__DATABASE_URL` or masks a missing Secret Manager mount.
   - `DatabaseSettings::connect_options(&self) -> Result<PgConnectOptions, DbConnectionError>` delegates to `db_core::connection::build_connect_options`.
   - `DatabaseSettings::safe_target_summary(&self) -> String` uses `db_core::connection::redact_database_url` and returns non-sensitive host/socket, database, and schema metadata only.
   - `common/src/app_client/mod.rs`: extract pure injectable `pub(crate) fn is_cloud_env(env: impl Fn(&str) -> Option<String>) -> bool` checking `K_SERVICE` or `CLOUD_RUN_JOB` constants (removing `EA__DATABASE__CLOUD` and raw string literals per `RS-W1015`), and update `common/src/http_client.rs` doc comments.

2. **Pool Lifecycle Tuning & Strict Validation (`db_core::connection`)**
   - `DbPoolConfig::validate(&self) -> Result<(), DbConnectionError>` enforces:
     - `max_connections >= 1`
     - `acquire_timeout_secs >= 1`
     - `idle_timeout_secs >= 1`
     - `max_lifetime_secs >= 1`
     - `max_lifetime_secs >= idle_timeout_secs`
     Returns `DbConnectionError::InvalidPoolConfig` on any violation (no silent `.max(1)` clamping).
   - Provide `create_connection_pool_lazy(options: PgConnectOptions, cfg: &DbPoolConfig) -> Result<PgPool, DbConnectionError>` for all 5 HTTP services (`booking_api`, `listing_api`, `user_api`, `image_worker`, `email_worker`).
   - Provide `create_connection_pool_eager(options: PgConnectOptions, cfg: &DbPoolConfig) -> Result<PgPool, DbConnectionError>` for CLI/batch jobs (`calendar_sync_job`, `db_migrate`).
   - Both configure `min_connections(0)`, `max_connections(cfg.max_connections)`, `idle_timeout(Duration::from_secs(cfg.idle_timeout_secs))`, `max_lifetime(Duration::from_secs(cfg.max_lifetime_secs))`, and `acquire_timeout(Duration::from_secs(cfg.acquire_timeout_secs))`.
   - Remove `std::thread::sleep` and `std::process::exit(1)` from `db_core/src/connection.rs`; propagate errors cleanly to `main()` so `api_core::tracing_utils::shutdown_telemetry().await` flushes buffered spans before exit.
   - Update `db_core::run_migrations(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError>` to return `Result` (removing `.expect("Failed to run migrations")`) and update any callers.

3. **Dedicated `db_migrate` Cloud Run Job (`db_core/src/bin/db_migrate.rs`)**
   - Add binary target `db-migrate` in `db_core/Cargo.toml` (adding `tracing-subscriber` dependency to `db_core` for JSON logging) and build image via `Dockerfile.db_migrate` (matching `Dockerfile.calendar_sync_job`'s `cargo-chef` non-root pattern).
   - Subcommand `migrate`:
     1. Reads `EA__DATABASE__DATABASE_URL` (falling back to `DATABASE_URL` for local dev), `EA__DATABASE__PASSWORD`, `EA__DATABASE__SCHEMA` (defaulting to `"public"` when unset/empty), and optional `SYSTEM_ADMIN_PASSWORD`.
     2. Validates trimmed schema identifier via `validate_schema_name`.
     3. Connects eagerly with `schema: None` (`max_connections = 2`), acquires a session-level PostgreSQL advisory lock keyed by schema name (`pg_advisory_lock(hashtext('db_migrate:' || $1))`), and executes `CREATE SCHEMA IF NOT EXISTS "<validated>"` (tolerating `23505` `unique_violation` on `pg_namespace_nspname_index` for defense-in-depth).
     4. Opens a schema-scoped pool (`options = [("search_path", validated)]` — explicitly setting `search_path=public` even for `"public"` so `"$user", public` never drifts), runs `db_core::run_migrations(&pool).await?`, and runs `db_core::user::initialize_system_admin(&pool, admin_password.as_deref()).await?` (preserving fail-fast when no admin exists and `SYSTEM_ADMIN_PASSWORD` is missing/invalid).
     5. Releases the advisory lock and exits `0`.
   - Subcommand `drop-schema`:
     1. Reads `EA__DATABASE__DATABASE_URL` (fallback `DATABASE_URL`), `EA__DATABASE__PASSWORD`, and required `EA__DATABASE__SCHEMA`.
     2. Validates via `ensure_droppable_schema` (which runs `validate_schema_name` and **hard-refuses** `public`, `information_schema`, and any `pg_*` prefix).
     3. Connects eagerly with `schema: None` and executes `DROP SCHEMA IF EXISTS "<validated>" CASCADE`.
   - Remove `run_migrations(&db_connection_pool).await` from all 5 HTTP services (`booking_api`, `listing_api`, `user_api`, `image_worker`, `email_worker`) and remove `initialize_system_admin` + `SYSTEM_ADMIN_PASSWORD` from `user_api/src/main.rs`.

4. **Secret Manager & Safe Logging**
   - Provision two `google_secret_manager_secret` shells in Terraform (`infra/modules/db/`):
     - `db-password-${var.env_prefix}` (automatic replication; secret version populated out-of-band, never in Terraform state or Git).
     - `system-admin-password-${var.env_prefix}` (automatic replication; secret version populated out-of-band).
   - Add `lifecycle { ignore_changes = [root_password] }` on `google_sql_database_instance.ourplaces_db_instance` and `lifecycle { ignore_changes = [password] }` on `google_sql_user.users` in `infra/modules/db/main.tf` so future `terraform apply` runs never revert out-of-band password rotations.
   - Grant secret-scoped `roles/secretmanager.secretAccessor`:
     - On `db-password-${var.env_prefix}`: all 7 runtime/job SAs (`sa-booking-api`, `sa-listing-api`, `sa-user-api`, `sa-image-worker`, `sa-email-worker`, `sa-calendar-sync-job`, `sa-db-migrate`). Reference existing 6 runtime SAs via `data "google_service_account"` and create `sa-db-migrate-${var.env_prefix}` as a managed resource.
     - On `system-admin-password-${var.env_prefix}`: **exclusively** `sa-db-migrate-${var.env_prefix}`.
   - Update `.github/workflows/cicd_full_stack.yml`:
     - On the 5 HTTP services (`google-github-actions/deploy-cloudrun@v3.0.1`, which defaults to `--update-env-vars` merge): explicitly pass `--remove-env-vars=EA__DATABASE__CLOUD,EA__DATABASE__INSTANCE_NAME,EA__DATABASE__USERNAME,EA__DATABASE__DATABASE_NAME,EA__DATABASE__PASSWORD` (plus `,SYSTEM_ADMIN_PASSWORD` on `user_api`) alongside `--set-secrets=EA__DATABASE__PASSWORD=db-password-<env>:latest` so zero legacy plain env vars remain orphaned on existing `main`/`dev` revisions.
     - On `calendar_sync_job` and `db_migrate` (`gcloud run jobs deploy`, which uses `--set-env-vars`): omit legacy vars from `--set-env-vars` and do **not** pass `--remove-env-vars` (mutually exclusive with `--set-env-vars` in `gcloud`). Mount `--set-secrets=EA__DATABASE__PASSWORD=db-password-<env>:latest` (and `,SYSTEM_ADMIN_PASSWORD=system-admin-password-<env>:latest` on `db_migrate`).
     - Pass `EA__DATABASE__DATABASE_URL=postgres://${{ env.DB_USER }}@localhost/${{ env.DB_NAME }}?host=/cloudsql/$INSTANCE` (no embedded password, no URL-encoded `search_path`), `EA__DATABASE__SCHEMA=$SCHEMA_NAME`, and per-service `EA__DATABASE__MAX_CONNECTIONS` (`3` for `booking_api`, `listing_api`, `user_api`; `2` for `image_worker`, `email_worker`).
   - Remove `config.database.connection_string()` logging in `image_worker/src/main.rs` and `email_worker/src/main.rs`; log `safe_target_summary()` only.

5. **Private IP, Direct VPC Egress & Zero-Downtime Cutover (`infra/` & CI/CD)**
   - Repair `infra/modules/network/main.tf` to provision:
     - Custom VPC `vpc-${var.env_prefix}` (`auto_create_subnetworks = false`)
     - Subnetwork `${var.env_prefix}-subnet-a` sized to `/20` (`10.0.0.0/20`, 4,092 usable IPs to prevent Direct VPC Egress IP exhaustion across concurrent `dev` preview branches, `private_ip_google_access = true`)
     - Global internal IP range `google_compute_global_address` (`purpose = "VPC_PEERING"`, `prefix_length = 16`, `address = "10.10.0.0"` — non-overlapping with `10.0.0.0/20`)
     - `google_service_networking_connection` for `servicenetworking.googleapis.com`
     - Outputs: `network_id`, `network_name`, `subnet_name`, `service_networking_connection_id`.
   - Update `infra/modules/db/main.tf`:
     - Enable `ip_configuration { ipv4_enabled = var.db_ipv4_enabled; private_network = var.private_network; ssl_mode = "ENCRYPTED_ONLY" }`.
     - Add optional `db_max_connections` variable (wiring `database_flags { name = "max_connections"; value = var.db_max_connections }` when set) so Cloud SQL tier connection capacity is explicit and auditable.
     - Wire `depends_on` / module dependency on `module.network.service_networking_connection_id`.
   - Attach Direct VPC Egress (`--network=vpc-<env> --subnet=<env>-subnet-a --vpc-egress=private-ranges-only`) alongside `--add-cloudsql-instances` / `--set-cloudsql-instances` on all 5 services, `calendar_sync_job`, and `db_migrate`.
   - **CI Ordering & Schema Length Safety**:
     - Truncate `SAFE_SCHEMA_name` to 63 chars (`cut -c 1-63`) *after* adding any leading `_` prefix across all branch-sanitization steps in `cicd_full_stack.yml` and `cleanup_feature.yml`.
     - Extract `db_migrate` build, deploy, and execution (`gcloud run jobs execute db-migrate-<suffix> --args=migrate --wait`) into a dedicated upstream CI job (`migrate-db`) and add `migrate-db` to `needs:` for `deploy-api`, `deploy-image-worker`, and `deploy-email-worker` so workers never deploy before schema/migrations complete.
   - **`cleanup_feature.yml` Teardown**:
     - Replace `cloud-sql-proxy` + `psql DROP SCHEMA` with executing the long-lived `db-migrate-dev` job: `gcloud run jobs execute db-migrate-dev --region "${{ env.REGION }}" --args=drop-schema --update-env-vars="EA__DATABASE__SCHEMA=$SCHEMA_NAME" --wait`.
     - Delete the branch's `db-migrate-<suffix>` job with `|| echo "Job not found"` tolerance alongside `calendar-sync-<suffix>` (handling docs-only branches and dual `pull_request` + `delete` triggers safely).
   - **Step B Private IP Verification Before Step C Cutover**:
     - Because Cloud Run's `--add-cloudsql-instances` proxy prefers Public IP while `ipv4_enabled = true`, before flipping `db_ipv4_enabled = false` in Step C, verify Direct VPC Egress → Cloud SQL Private IP reachability explicitly (e.g., via a one-shot `db-migrate` or connectivity check targeting the Cloud SQL Private IP over the VPC, or testing on `dev` first).

6. **Post-Deploy Readiness Verification**
   - In `cicd_full_stack.yml`, verify `/health/readiness` (`SELECT 1`) after each API deploy (`booking_api`, `listing_api`, `user_api`, which use `--ingress=all --no-allow-unauthenticated`) via authenticated OIDC curl (`gcloud auth print-identity-token --audiences=$SERVICE_URL`).
   - For `--ingress=internal` workers (`image_worker`, `email_worker`), configure Cloud Run's native HTTP startup probe using `gcloud_component: beta` with `--startup-probe=httpGet.path=/health/readiness,httpGet.port=8080,initialDelaySeconds=2,periodSeconds=5,timeoutSeconds=3,failureThreshold=3` (`timeoutSeconds=3` exceeds `/health/readiness`'s 2s DB timeout so cold starts don't false-fail).

7. **Local Development & Documentation**
   - Update all 6 `app_api/*/config/Default.toml` files to remove `cloud`, `instance_name`, and `password`, setting local defaults cleanly (local password supplied via `.env` / `run_local.sh` / `docker-compose.yml`).
   - Update all 6 `app_api/*/run_local.sh` scripts to use standardized `EA__DATABASE__*` variables.
   - Update `docker-compose.yml` to add a `db_migrate` init service (`condition: service_completed_successfully` before API/worker containers start) and remove `EA__DATABASE__CLOUD`.
   - Update `devenv.nix` (`apis`, `apis-start`, `fullstack`) to run `db-migrate migrate` instead of raw `sqlx migrate run` so fresh local DBs receive both migrations and `initialize_system_admin`.
   - Update `docs/ENVIRONMENT.md` with standardized `EA__DATABASE__*` variables, `db_migrate` job, VPC egress requirements, Cloud SQL tier `max_connections` sizing, Terraform state encryption & `terraform import` instructions, and Secret Manager creation/rotation runbook (explicitly mandating `printf '%s'` rather than `echo` to avoid trailing newlines).

### Exclusions / Non-Goals

- Adopting a Cloud SQL Auth Proxy sidecar container (excluded to protect `<300ms` p50 cold-start and `256Mi` memory budgets).
- Introducing PgBouncer or external connection poolers in this iteration.
- Splitting PostgreSQL DB roles (`migrate_usr` DDL-only vs `api_usr` DML-only) — tracked as a follow-up hardening item.
- Modifying applied migrations in `db_core/migrations/` or changing the `.sqlx/` offline verification workflow.
- Refactoring frontend portals (`web_ui_guest`, `web_ui_admin`), which never connect to PostgreSQL directly.
- Migrating non-database secrets (`JWT_SECRET`, `LOCATION_OFFSET_KEY`, `SMTP_PASS`, `CRON_SECRET`) to Secret Manager in this issue.

---

## Edge Cases & Failure States

| Scenario | Expected Behavior |
| :--- | :--- |
| **Empty or whitespace-only `EA__DATABASE__PASSWORD` / `EA__DATABASE__SCHEMA`** | `pw.trim().is_empty()` / `schema.trim().is_empty()` treated as `None` (no override). Non-empty `password` is passed verbatim (untrimmed) to `PgConnectOptions::password`; non-empty `schema` is trimmed before validation and application. |
| **Both URL password and `EA__DATABASE__PASSWORD` set** | Non-empty `EA__DATABASE__PASSWORD` deterministically overrides the URL password via `PgConnectOptions::password(...)`. |
| **`Default.toml` vs `EA__DATABASE__DATABASE_URL`** | `Default.toml` omits `password` entirely, so `config-rs` never injects a default `"password"` that would overwrite a URL-embedded password or mask a missing Secret Manager mount. |
| **Special characters in password (`@`, `/`, `:`, `%`, `#`, `,`)** | Applied via `PgConnectOptions::password()` rather than URL string interpolation or comma-delimited `--set-env-vars`; arbitrary characters work without escaping. |
| **URL already has `?options=-c search_path=...` and `EA__DATABASE__SCHEMA` is also set** | In `sqlx-postgres` 0.8.6, `.options([("search_path", schema)])` replaces startup options parsed from the URL, so `EA__DATABASE__SCHEMA` deterministically wins (documented in `db_core/src/connection.rs` and unit-tested). |
| **Branch name `> 63` chars** | CI truncates `SAFE_SCHEMA_name` via `cut -c 1-63` *after* any leading `_` prefix in both `cicd_full_stack.yml` and `cleanup_feature.yml`, matching `validate_schema_name`'s 63-byte PostgreSQL `NAMEDATALEN - 1` limit. |
| **Invalid `EA__DATABASE__SCHEMA` (SQLi, uppercase, hyphen, `>63` chars)** | `validate_schema_name` rejects before any connection or SQL execution with `DbConnectionError::InvalidSchema`. |
| **`drop-schema` called with `public`, `pg_*`, or `information_schema`** | Hard-refused by `ensure_droppable_schema` with non-zero exit before opening a connection. |
| **Invalid `DbPoolConfig` (`max_connections == 0`, any timeout `== 0`, or `max_lifetime_secs < idle_timeout_secs`)** | Rejected fail-fast by `DbPoolConfig::validate()` with `DbConnectionError::InvalidPoolConfig` before binding HTTP port (no silent clamping). |
| **Cloud Run `--set-secrets` & orphaned plain env vars** | HTTP services (`deploy-cloudrun` merge mode) pass `--remove-env-vars=EA__DATABASE__CLOUD,EA__DATABASE__INSTANCE_NAME,EA__DATABASE__USERNAME,EA__DATABASE__DATABASE_NAME,EA__DATABASE__PASSWORD` (+ `,SYSTEM_ADMIN_PASSWORD` on `user_api`). Cloud Run Jobs (`--set-env-vars` full replace) omit legacy vars and never pass `--remove-env-vars`. |
| **Concurrent `db_migrate` execution (`cancel-in-progress: true`)** | Session-level `pg_advisory_lock(hashtext('db_migrate:' || $1))` serializes schema creation, migrations, and `initialize_system_admin` per schema; `CREATE SCHEMA IF NOT EXISTS` also tolerates `23505` `unique_violation`. |
| **Worker deployed before branch schema exists** | Prevented by extracting `migrate-db` as an upstream CI job required via `needs:` by `deploy-api`, `deploy-image-worker`, and `deploy-email-worker`. |
| **`cleanup_feature.yml` on docs-only PR or dual trigger (`pull_request` + `delete`)** | Always executes long-lived `db-migrate-dev` (`DROP SCHEMA IF EXISTS` is idempotent) and deletes `db-migrate-<suffix>` with `|| echo` tolerance. |
| **Bad secret or unreachable DB with `connect_lazy_with`** | Service binds `<300ms`, `/health/readiness` (`SELECT 1`, 2s timeout) returns `503`. CI OIDC smoke check (APIs) and Cloud Run beta HTTP startup probe (`timeoutSeconds=3`, workers) fail the deploy immediately. |
| **Malformed URL with embedded password or `?password=` query param** | `redact_database_url` redacts both `userinfo` password and `?password=` query params (returning `"[REDACTED_URL]"` on parse failure), ensuring zero credential leakage in `Debug`, logs, or `InvalidUrl` errors. |
| **Telemetry flush on DB config error** | `create_connection_pool_*` returns `Result` (no `std::process::exit(1)`); `main()` logs the error, calls `shutdown_telemetry().await`, and exits non-zero. |

---

## Technical Implementation

### Data Models & Shared Connection Layer (`db_core`)

#### `db_core/src/connection.rs`
- **Constants**:
  - `pub const DEFAULT_MAX_CONNECTIONS: u32 = 5;`
  - `pub const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 60;`
  - `pub const DEFAULT_MAX_LIFETIME_SECS: u64 = 1800;`
  - `pub const DEFAULT_ACQUIRE_TIMEOUT_SECS: u64 = 10;`
- **Error Enum (`DbConnectionError`)** (using `thiserror::Error`, 100% `///` documented):
  - `InvalidUrl(String)` — URL failed `PgConnectOptions::from_str`; error message includes only `redact_database_url(raw)` (never raw password or underlying parser echo containing credentials).
  - `InvalidSchema(String)` — schema failed `validate_schema_name`.
  - `ReservedSchema(String)` — attempted destructive operation on `public` / `pg_*` / `information_schema`.
  - `InvalidPoolConfig(String)` — failed `DbPoolConfig::validate()`.
  - `PoolConnect(#[from] sqlx::Error)` — eager pool connection failure.
- **Types**:
  - `DbConnectConfig`: `database_url: Option<String>`, `host: String`, `port: u16`, `username: String`, `password: Option<String>`, `database_name: String`, `schema: Option<String>`. Custom `fmt::Debug` redacts `password` as `"[REDACTED]"` and formats `database_url` through `redact_database_url`.
  - `DbPoolConfig`: `max_connections: u32`, `idle_timeout_secs: u64`, `max_lifetime_secs: u64`, `acquire_timeout_secs: u64` (with `Default` impl and `pub fn validate(&self) -> Result<(), DbConnectionError>`).
- **Functions**:
  - `pub fn redact_database_url(raw: &str) -> String` — parses with `url::Url::parse`; if valid, replaces non-empty `password()` with `"REDACTED"` and replaces any query pair whose key is `"password"` (case-insensitive) with `"REDACTED"`; on parse failure returns `"[REDACTED_URL]"`.
  - `pub fn validate_schema_name(schema: &str) -> Result<&str, DbConnectionError>` — trims input, enforces `1..=63` ASCII bytes, first char `[a-z_]`, remaining `[a-z0-9_]`, returns the trimmed `&str`.
  - `pub fn ensure_droppable_schema(schema: &str) -> Result<&str, DbConnectionError>` — calls `validate_schema_name` and rejects `"public"`, `"information_schema"`, and `schema.starts_with("pg_")`.
  - `pub fn build_connect_options(cfg: &DbConnectConfig) -> Result<PgConnectOptions, DbConnectionError>`:
    1. Parse `database_url` (if `Some` and non-empty after trim) via `PgConnectOptions::from_str`, mapping error via `redact_database_url`, else construct from `host`, `port`, `username`, `database_name`.
    2. If `password` is `Some(pw)` and `!pw.trim().is_empty()`, apply `.password(pw)` verbatim.
    3. If `schema` is `Some(s)` and `!s.trim().is_empty()`, validate via `validate_schema_name(s)` and apply `.options([("search_path", validated)])`. Document invariant: `search_path` is strictly `<schema>` (never `<schema>,public`) so `sqlx::migrate!` creates/reads `_sqlx_migrations` inside the branch schema rather than resolving `public._sqlx_migrations`, and document `sqlx` 0.8.6 `.options()` replacement semantics.
  - `pub fn create_connection_pool_lazy(options: PgConnectOptions, pool_cfg: &DbPoolConfig) -> Result<PgPool, DbConnectionError>` — calls `pool_cfg.validate()?`, then builds `PgPoolOptions::new().min_connections(0).max_connections(pool_cfg.max_connections).idle_timeout(...).max_lifetime(...).acquire_timeout(...).connect_lazy_with(options)`.
  - `pub async fn create_connection_pool_eager(options: PgConnectOptions, pool_cfg: &DbPoolConfig) -> Result<PgPool, DbConnectionError>` — calls `pool_cfg.validate()?`, same options, `.connect_with(options).await`.

#### `db_core/src/lib.rs` & `db_core/Cargo.toml`
- Update `pub async fn run_migrations(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError>` (no `.expect()`).
- Add `tracing-subscriber` (with `env-filter`, `json` features) and `[[bin]] name = "db-migrate" path = "src/bin/db_migrate.rs"` to `db_core/Cargo.toml`.

#### `db_core/src/bin/db_migrate.rs`
- Pure testable CLI parser (`parse_args`) supporting `migrate`, `drop-schema`, and `--help`.
- Pure testable env loader using `const` env var names (`RS-W1015` compliant): `EA__DATABASE__DATABASE_URL`, `DATABASE_URL`, `EA__DATABASE__PASSWORD`, `EA__DATABASE__SCHEMA`, `SYSTEM_ADMIN_PASSWORD`, `LOG_FORMAT`.
- `migrate`:
  - Validates schema (default `"public"`), connects eagerly with `schema: None` (`max_connections = 2`), acquires a dedicated `PoolConnection` (`let mut lock_conn = bootstrap_pool.acquire().await?`), runs `pg_advisory_lock(hashtext('db_migrate:' || $1))` and `CREATE SCHEMA IF NOT EXISTS "<validated>"` (ignoring `23505`) on `&mut *lock_conn`, holds `lock_conn` alive while opening a schema-scoped pool (`schema: Some(validated)`) to run `db_core::run_migrations(&pool).await?` and `db_core::user::initialize_system_admin(&pool, admin_password.as_deref()).await?`, then calls `pg_advisory_unlock` on that same `&mut *lock_conn`.
- `drop-schema`:
  - Requires `EA__DATABASE__SCHEMA`, validates via `ensure_droppable_schema`, connects eagerly with `schema: None`, runs `DROP SCHEMA IF EXISTS "<validated>" CASCADE`.

### Settings & Service Entrypoints (`api_core`, `app_api/*`, `common`)

- **`app_api/api_core/src/settings.rs`**:
  - Simplify `DatabaseSettings`: remove `cloud` and `instance_name`; `password: Option<String>`, `schema: Option<String>`, `max_connections: u32` (default `5`), `idle_timeout_secs: u64` (default `60`), `max_lifetime_secs: u64` (default `1800`), `acquire_timeout_secs: u64` (default `10`). Implement `Default` for clean test fixtures.
  - Custom `fmt::Debug` redacting `password` and applying `redact_database_url` to `database_url`.
  - Replace `connection_string(&self)` with `connect_options(&self)`, `pool_config(&self)`, and `safe_target_summary(&self)`.
- **All 5 HTTP services (`booking_api`, `listing_api`, `user_api`, `image_worker`, `email_worker`)**:
  - Use `config.database.connect_options()` + `create_connection_pool_lazy(...)`; propagate errors so `shutdown_telemetry().await` flushes cleanly.
  - Remove `run_migrations(&db_connection_pool).await` from all 5 `main.rs`; remove `initialize_system_admin` + `SYSTEM_ADMIN_PASSWORD_ENV` from `user_api/src/main.rs`.
  - Replace cleartext `connection_string()` logs in `image_worker/src/main.rs` and `email_worker/src/main.rs` with `config.database.safe_target_summary()`.
- **`app_api/calendar_sync_job`**:
  - Update `JobConfig` to hold `connect_options: PgConnectOptions` (removing `database_url: String`) and call `create_connection_pool_eager(options, &pool_cfg)` with `max_connections = u32::from(concurrency.max(1)) + 2`.
- **`common/src/app_client/mod.rs` & `common/src/http_client.rs`**:
  - Extract `pub(crate) fn is_cloud_env(env: impl Fn(&str) -> Option<String>) -> bool` using `const K_SERVICE_ENV: &str = "K_SERVICE"; const CLOUD_RUN_JOB_ENV: &str = "CLOUD_RUN_JOB";`; remove `EA__DATABASE__CLOUD`.
- **Affected existing test fixtures (6 files / 7 struct literals)**:
  - `app_api/user_api/src/apis/tests.rs:21`
  - `app_api/listing_api/src/apis_test.rs:85`
  - `app_api/booking_api/src/apis/tests.rs:2180`, `:3080`
  - `app_api/booking_api/src/apis/rate_tests.rs:137`
  - `app_api/booking_api/src/apis/authz_tests.rs:97`
  - `app_api/calendar_sync_job/src/run_tests.rs:97` (`JobConfig`)

### Infrastructure (`infra/`)

- **`infra/modules/network/main.tf`**:
  - `google_compute_network.vpc_network` (`vpc-${var.env_prefix}`, `auto_create_subnetworks = false`)
  - `google_compute_subnetwork.subnet_a` (`${var.env_prefix}-subnet-a`, `10.0.0.0/20`, `private_ip_google_access = true`)
  - `google_compute_global_address.private_ip_range` (`purpose = "VPC_PEERING"`, `address_type = "INTERNAL"`, `prefix_length = 16`, `address = "10.10.0.0"`)
  - `google_service_networking_connection.service_networking` (`service = "servicenetworking.googleapis.com"`)
  - Outputs: `network_id`, `network_name`, `subnet_name`, `service_networking_connection_id`.
- **`infra/modules/db/main.tf`**:
  - Variables: `private_network`, `db_ipv4_enabled` (bool, default `false`), `service_networking_connection_id`, optional `db_max_connections` (string, default `null`).
  - `ip_configuration { ipv4_enabled = var.db_ipv4_enabled; private_network = var.private_network; ssl_mode = "ENCRYPTED_ONLY" }`.
  - Dynamic `database_flags` block for `max_connections` when `var.db_max_connections != null`.
  - `lifecycle { ignore_changes = [root_password] }` on `google_sql_database_instance.ourplaces_db_instance` and `lifecycle { ignore_changes = [password] }` on `google_sql_user.users`.
  - Secret shells: `google_secret_manager_secret.db_password` (`db-password-${var.env_prefix}`) and `google_secret_manager_secret.system_admin_password` (`system-admin-password-${var.env_prefix}`), exporting `db_password_secret_id` and `system_admin_password_secret_id`.
- **`infra/modules/accounts/main.tf`**:
  - Create `sa-db-migrate-${var.env_prefix}` with `roles/cloudsql.client`, `roles/iam.serviceAccountUser` for `sa-build-deploy`, `roles/secretmanager.secretAccessor` on both `db-password-${var.env_prefix}` and `system-admin-password-${var.env_prefix}`.
  - Reference existing 6 runtime SAs via `data "google_service_account"` and attach `google_secret_manager_secret_iam_member` (`roles/secretmanager.secretAccessor`) scoped strictly to `db-password-${var.env_prefix}`.

### CI/CD Workflows (`.github/workflows/`)

- **`cicd_full_stack.yml`**:
  - Truncate `SAFE_SCHEMA_name` with `cut -c 1-63` after leading `_` in every Sanitize step.
  - Add upstream `migrate-db` job (with an `if:` condition covering the union of `deploy-api`, `deploy-image-worker`, and `deploy-email-worker` triggers so worker-only pushes are never skipped): builds/pushes `Dockerfile.db_migrate`, deploys `db-migrate-<suffix>` with Direct VPC Egress + `--set-secrets=EA__DATABASE__PASSWORD=db-password-<env>:latest,SYSTEM_ADMIN_PASSWORD=system-admin-password-<env>:latest`, and executes `gcloud run jobs execute db-migrate-<suffix> --args=migrate --wait`.
  - Add `migrate-db` to `needs:` for `deploy-api`, `deploy-image-worker`, and `deploy-email-worker`.
  - Across all 5 HTTP services (`deploy-cloudrun`): add `--remove-env-vars=EA__DATABASE__CLOUD,EA__DATABASE__INSTANCE_NAME,EA__DATABASE__USERNAME,EA__DATABASE__DATABASE_NAME,EA__DATABASE__PASSWORD` (plus `,SYSTEM_ADMIN_PASSWORD` on `user_api`), `--set-secrets=EA__DATABASE__PASSWORD=db-password-<env>:latest`, Direct VPC Egress (`--network=vpc-<env> --subnet=<env>-subnet-a --vpc-egress=private-ranges-only`), `EA__DATABASE__SCHEMA=$SCHEMA_NAME`, and `EA__DATABASE__MAX_CONNECTIONS` (`3` for APIs, `2` for workers).
  - For `image_worker` and `email_worker`: enable `gcloud_component: beta` and `--startup-probe=httpGet.path=/health/readiness,httpGet.port=8080,initialDelaySeconds=2,periodSeconds=5,timeoutSeconds=3,failureThreshold=3`.
  - For `booking_api`, `listing_api`, `user_api`: add post-deploy OIDC `curl -sf` `/health/readiness` smoke check.
  - For `calendar_sync_job`: remove legacy `EA__DATABASE__*` from `--set-env-vars` (no `--remove-env-vars`), add `--set-secrets=EA__DATABASE__PASSWORD=db-password-<env>:latest` and Direct VPC Egress.
- **`cleanup_feature.yml`**:
  - Truncate `SAFE_SCHEMA_name` with `cut -c 1-63` after leading `_`.
  - Replace `cloud-sql-proxy` + `psql DROP SCHEMA` with `gcloud run jobs execute db-migrate-dev --region "${{ env.REGION }}" --args=drop-schema --update-env-vars="EA__DATABASE__SCHEMA=$SCHEMA_NAME" --wait`.
  - Delete `db-migrate-<suffix>` with `|| echo "Job not found"` tolerance.

---

## Performance Considerations

- **Cold-Start Budget (`<300ms` p50 / `<1s` p95)**:
  - Removing eager DB connect, `run_migrations`, and `initialize_system_admin` from all 5 HTTP service startups eliminates all DB I/O before `TcpListener::bind`, saving ~100–400ms per cold start and eliminating migration advisory-lock contention during concurrent scale-out.
  - Keeping Cloud Run's built-in `--add-cloudsql-instances` mTLS proxy avoids adding an Auth Proxy sidecar (~40–80Mi RAM), preserving the `256Mi` memory budget (`1Gi` for `image_worker`).
- **Connection Budget & Cloud SQL Tier Headroom**:
  - Cloud SQL default `max_connections` varies by tier (`db-f1-micro` = 25, `db-g1-small` = 50, `db-custom-1-3840` = 100), and PostgreSQL `superuser_reserved_connections` (3) + Cloud SQL internal agents (~5–7) reserve ~10 connections.
  - With tuned Cloud Run overrides (`EA__DATABASE__MAX_CONNECTIONS=3` for APIs, `2` for `image_worker`, `2` for `email_worker`, `calendar_sync_job` = `concurrency + 2` = 10, `db_migrate` = 2 transient):
    - Per-branch worst-case at 100% simultaneous `max-instances=4`: `booking_api` (12) + `listing_api` (12) + `user_api` (12) + `image_worker` (8) + `email_worker` (8) + `calendar_sync_job` (10) + `db_migrate` (2) = **64 max connections** (down from 112+, leaving ~26 connections of headroom on a 100-connection tier).
    - Because `min_connections(0)` + `idle_timeout(60s)` releases idle connections promptly, shared `dev` multi-branch active connections remain low in practice; `infra/modules/db/main.tf` also exposes `db_max_connections` and `docs/ENVIRONMENT.md` documents minimum tier sizing for `dev` and `prod`.
- **VPC Subnet IP Headroom**:
  - Sizing `${var.env_prefix}-subnet-a` to `/20` (4,092 usable IPs) prevents Direct VPC Egress `VPC_EGRESS_IP_EXHAUSTION` across concurrent `dev` preview branches and rolling deployments.
- **Async Hygiene**:
  - Zero blocking calls on Tokio workers; `std::thread::sleep(2s)` removed from `db_core/src/connection.rs`.

---

## Security Mitigations

- **Secret Isolation (OWASP A02)**:
  - Both `EA__DATABASE__PASSWORD` (`db-password-<env>`) and `SYSTEM_ADMIN_PASSWORD` (`system-admin-password-<env>`, `db_migrate` only) move out of plain Cloud Run `env_vars` and URLs into GCP Secret Manager.
  - `lifecycle { ignore_changes }` on `google_sql_database_instance.root_password` and `google_sql_user.password` prevents Terraform from clobbering out-of-band password rotations.
  - `redact_database_url` redacts both `userinfo` passwords and `?password=` query parameters (returning `"[REDACTED_URL]"` on parse failure) across `Debug`, `safe_target_summary()`, and `DbConnectionError::InvalidUrl`.
  - Cleartext `connection_string()` log statements removed from `image_worker` and `email_worker`.
- **SQL Injection & Destructive DDL Prevention (OWASP A03)**:
  - Strict allowlist `validate_schema_name` (`^[a-z_][a-z0-9_]{0,62}$`) runs on trimmed input before any `search_path`, `CREATE SCHEMA`, or `DROP SCHEMA` operation.
  - `ensure_droppable_schema` hard-blocks `public`, `information_schema`, and `pg_*`.
- **Network & IAM Least Privilege (OWASP A05)**:
  - Cloud SQL enforces `ssl_mode = "ENCRYPTED_ONLY"` and disables Public IP (`ipv4_enabled = false`) behind Private Services Access + Direct VPC Egress (`--vpc-egress=private-ranges-only`).
  - `roles/secretmanager.secretAccessor` granted strictly at the secret resource level (`db-password-<env>` for the 7 workloads; `system-admin-password-<env>` for `sa-db-migrate-<env>` alone).
  - `sa-db-migrate-<env>` has no GCS, Pub/Sub, or Cloud Run admin permissions.
- **Observability & Fail-Fast Verification (OWASP A09)**:
  - Startup errors propagate cleanly so OpenTelemetry flushes spans before exit.
  - Post-deploy `/health/readiness` probes (OIDC curl for APIs, Cloud Run beta startup probe for internal workers) catch bad secrets, VPC egress, or schemas immediately.

---

## Test Plan

All new tests in `app_api/`, `common/`, and `db_core/` must comply with `CONSTRAINTS.md` regex hygiene (zero `.unwrap()`/`.expect()`, zero raw `env::var("...")` string literals, runtime `sqlx::query(...)` in test setup to stay `SQLX_OFFLINE=true` clean).

### Unit Tests (DB-Free, Deterministic)
- **`db_core::connection`** (`cargo test -p db_core --lib`):
  - **P0 Happy Path**: `build_connect_options` for TCP URL, Cloud SQL Unix socket URL (`?host=/cloudsql/...`), and fallback host/port/user/db fields; `EA__DATABASE__PASSWORD` overrides URL password (including special chars `@`, `/`, `:`, `%`, `#`, `,`, and preserving untrimmed non-empty passwords); `schema` attaches `search_path` and overrides a legacy URL `search_path`.
  - **P0 Empty / Invalid Inputs**: empty/whitespace `password` and `schema` treated as `None`; `validate_schema_name` accepts valid snake_case / `_` prefixed names up to 63 chars and rejects empty, uppercase, hyphens, spaces, quotes, semicolons, `>63` chars, and leading digits; `ensure_droppable_schema` rejects `public`, `information_schema`, `pg_catalog`, `pg_toast`, `pg_temp_1`; `DbPoolConfig::validate()` rejects `max_connections == 0`, `acquire_timeout_secs == 0`, `idle_timeout_secs == 0`, `max_lifetime_secs == 0`, and `max_lifetime_secs < idle_timeout_secs`.
  - **P1 Security & Error Handling**: `redact_database_url` redacts `userinfo` passwords, `?password=`/`&password=` query params, and returns `"[REDACTED_URL]"` on malformed URLs with embedded passwords; `DbConnectionError::InvalidUrl` `Display`/`Debug` and `DbConnectConfig` `Debug` never contain the password; `create_connection_pool_eager` returns `DbConnectionError::PoolConnect` against a closed ephemeral loopback port.
- **`db_core::bin::db_migrate`** (`cargo test -p db_core --bin db-migrate`):
  - **P0/P1 CLI & Env Validation**: `parse_args` accepts `migrate`, `drop-schema`, `--help`, and rejects missing/unknown subcommands; env loader rejects missing DB URL, missing `EA__DATABASE__SCHEMA` for `drop-schema`, and reserved schemas (`public`, `information_schema`, `pg_*`).
- **`api_core::settings`** (`cargo test -p api_core --lib`):
  - **P0/P1 Config & Redaction** (using `config::Environment::source(Some(HashMap))`, zero process-env mutation): deserialization of simplified `DatabaseSettings` + `EA__DATABASE__*` overrides (`DATABASE_URL`, `PASSWORD`, `SCHEMA`, `MAX_CONNECTIONS`); rejects `EA__DATABASE__MAX_CONNECTIONS=0`, negative, and non-numeric values; `safe_target_summary()` and `Debug` redact passwords across all 3 input shapes (TCP URL with password, Unix socket URL, fallback TCP fields); deserialization smoke test verifying all 6 `app_api/*/config/Default.toml` files load cleanly into `Settings`.
- **`common::app_client`** (`cargo test -p common`):
  - **P0/P1 Cloud Detection**: `is_cloud_env` tested deterministically with injected env closures for `K_SERVICE` set, `CLOUD_RUN_JOB` set, neither set, and legacy `EA__DATABASE__CLOUD` set alone (returns `false`).
- **`calendar_sync_job`** (`cargo test -p calendar_sync_job`):
  - Pool sizing test verifying `max_connections = u32::from(concurrency.max(1)) + 2` and updated `JobConfig` fixture in `run_tests.rs`.

### Integration Tests (Isolated PostgreSQL)
- **`db_core` integration tests** (using `sqlx_db_tester::TestPg` or UUID-suffixed schemas with guaranteed `DROP SCHEMA ... CASCADE` teardown):
  - **P0**: `create_connection_pool_lazy` succeeds without DB I/O and executes `SELECT 1` + `SHOW search_path` on first query.
  - **P0**: `db_migrate migrate` creates an isolated UUID schema, applies all migrations, and runs `initialize_system_admin` idempotently (and fails fast when no admin exists and `SYSTEM_ADMIN_PASSWORD` is missing/invalid); `db_migrate drop-schema` drops the isolated schema cleanly.
  - **P1 Concurrency**: Pool configured with `max_connections = 2` and `acquire_timeout_secs = 1` enforces the cap under 3 concurrent held connections (3rd acquire returns `PoolTimedOut` cleanly without deadlock).
- **`api_core` actuator tests** (`app_api/api_core/src/actuator/actuator_test.rs`):
  - **P1 Readiness**: `/health/readiness` returns `200` with a lazy pool against Postgres and `503` within `<2s` against a closed ephemeral loopback port (`acquire_timeout_secs = 1`, offline-capable).
- **Updated API test fixtures**: All 6 existing test files (`user_api/src/apis/tests.rs`, `listing_api/src/apis_test.rs`, `booking_api/src/apis/tests.rs`, `rate_tests.rs`, `authz_tests.rs`, `calendar_sync_job/src/run_tests.rs`) compile and pass.

### Infrastructure, CI & Full Workspace Sanity Gates (`CONSTRAINTS.md` §2)
- `terraform init -backend=false && terraform validate` on root `infra/` (verifying cross-module variable/output wiring) and `terraform fmt -check -recursive infra/`.
- CI workflow static check confirming zero leftover `EA__DATABASE__CLOUD`, `EA__DATABASE__INSTANCE_NAME`, `cloud-sql-proxy`, or plain `EA__DATABASE__PASSWORD=` in `.github/workflows/`.
- Mandatory workspace gates:
  - `cargo fmt --check`
  - `SQLX_OFFLINE=true cargo check --workspace --all-features --tests`
  - `SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D warnings`
  - `SQLX_OFFLINE=true cargo clippy --workspace --all-features -- -D missing_docs`
  - `! rg -q "\.(unwrap|expect)\(" app_api/ common/ db_core/ web_client/src web_ui_common/src web_ui_guest/src web_ui_admin/src`
  - `! rg -q 'env::var\("[A-Z0-9_]+"\)' app_api/ common/ db_core/`
  - `cargo sqlx prepare --workspace --check`
  - `cargo test --verbose --workspace --exclude web_client --exclude web_ui_common --exclude web_ui_guest --exclude web_ui_admin`
  - `cargo test -p web_client -p web_ui_common -p web_ui_guest -p web_ui_admin --verbose`
  - `cargo audit`
- Live Cloud Run verification (post-deploy on preview/`dev`):
  - `gcloud run services describe` / `gcloud run jobs describe` confirms `EA__DATABASE__PASSWORD` (and `SYSTEM_ADMIN_PASSWORD` on `db_migrate`) are Secret Manager refs and absent from plain `env_vars`, with zero orphaned `EA__DATABASE__CLOUD` / `INSTANCE_NAME` / `USERNAME` / `DATABASE_NAME` / `SYSTEM_ADMIN_PASSWORD` (on `user_api`).
  - `/health/readiness` returns `200 OK` on all services; Cloud SQL shows `ipv4Enabled: false` and `sslMode: ENCRYPTED_ONLY` after Step C cutover.

---

## Acceptance Criteria

- [ ] `DatabaseSettings` has no `cloud: bool` or `instance_name` fields/branches; `config/Default.toml` files omit `password`; `common` uses `is_cloud_env` (`K_SERVICE` / `CLOUD_RUN_JOB`) with no `EA__DATABASE__CLOUD` reference.
- [ ] `db_core::connection` builds `PgConnectOptions` cleanly (base URL + optional verbatim `password` + optional validated `schema`), enforces `DbPoolConfig::validate()` (`>= 1` on `max_connections` and all timeouts, `max_lifetime_secs >= idle_timeout_secs`), configures `min_connections(0)`, returns `Result` (no `std::process::exit(1)` or `thread::sleep`), and redacts credentials via `redact_database_url` across `Debug`, `safe_target_summary()`, and `InvalidUrl`.
- [ ] `db_core::run_migrations` returns `Result` (no `.expect()`), and all 5 HTTP services use `create_connection_pool_lazy` with zero startup migrations and zero `initialize_system_admin` calls.
- [ ] `image_worker` and `email_worker` log `safe_target_summary()` only (no `connection_string()`).
- [ ] `db_core/src/bin/db_migrate.rs` (`migrate` with advisory lock + `drop-schema` with reserved-schema guard) and `Dockerfile.db_migrate` are implemented and wired into `cicd_full_stack.yml` (upstream `migrate-db` job needed by APIs and workers) and `cleanup_feature.yml` (executing `db-migrate-dev`), with `SAFE_SCHEMA_name` truncated to 63 chars after `_` prefixing.
- [ ] Terraform (`infra/modules/network`, `infra/modules/db`, `infra/modules/accounts`) provisions VPC + `/20` subnet + Private Services Access, `db-password-<env>` and `system-admin-password-<env>` secret shells, `lifecycle.ignore_changes` on DB passwords, `sa-db-migrate-<env>`, least-privilege per-secret `roles/secretmanager.secretAccessor` bindings, `ssl_mode = "ENCRYPTED_ONLY"`, optional `db_max_connections`, and `db_ipv4_enabled` cutover variable.
- [ ] All 5 HTTP services (`--remove-env-vars=...` + `--set-secrets`), `calendar_sync_job`, and `db_migrate` (`--set-env-vars` + `--set-secrets`) use Secret Manager, Direct VPC Egress, and tuned `EA__DATABASE__MAX_CONNECTIONS` (`3` APIs, `2` workers), with OIDC `/health/readiness` smoke checks on APIs and beta HTTP startup probes (`timeoutSeconds=3`) on workers.
- [ ] `docker-compose.yml` (with `db_migrate` init service), `devenv.nix`, `run_local.sh` scripts, and `docs/ENVIRONMENT.md` (including `printf '%s'` secret rotation & tier sizing) are updated.
- [ ] All 6 affected test fixture files are updated, all new P0/P1 unit and integration tests pass, `terraform validate` passes, and every `CONSTRAINTS.md` §2 gate (including Web UI tests, `cargo sqlx prepare --workspace --check`, and `cargo audit`) passes.
