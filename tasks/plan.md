# Implementation Plan: Standardize PostgreSQL Connection Config, Harden Credentials, and Tune Pool Lifecycle (#151)

**Spec Reference:** [`docs/specs/spec-151-standardize-postgres-connection-config-harden-credent.md`](../docs/specs/spec-151-standardize-postgres-connection-config-harden-credent.md) (LOCKED 2026-12-21, 9.0/10)
**Intent Reference:** [`docs/intent/intent-151-standardize-postgres-connection-config-harden-credent.md`](../docs/intent/intent-151-standardize-postgres-connection-config-harden-credent.md)
**Baseline Commit:** `091d9bd5`
**Branch:** `feat/151-standardize-postgres-connection-config-harden-credent` (base: `dev`)

---

## Cross-Cutting Rules (Apply to Every Task)
- **Local database**: PostgreSQL runs via `devenv` or local Postgres on `localhost:5432`. Database integration tests run in isolated schemas (`sqlx_db_tester::TestPg` or UUID-suffixed schemas with guaranteed `DROP SCHEMA ... CASCADE` teardown) and use runtime `sqlx::query(...)` in test setup so `SQLX_OFFLINE=true` stays clean.
- **Task gates (`CONSTRAINTS.md` §2)**: After each task run:
  - `cargo fmt --check`
  - `SQLX_OFFLINE=true cargo check --workspace --all-features --tests`
  - `SQLX_OFFLINE=true cargo clippy -p <touched crates> --all-targets --all-features -- -D warnings -D missing_docs`
- **Zero panic & env hygiene**: Zero `.unwrap()` or `.expect()` anywhere in `app_api/`, `common/`, `db_core/`, `web_client/src`, `web_ui_common/src`, `web_ui_guest/src`, or `web_ui_admin/src` (including inline `#[cfg(test)]` modules — use `Result` test returns or `match`/`panic!`); zero raw `env::var("LITERAL")` (`RS-W1015`); zero new `#[allow(...)]`; 100% `///` doc comments on new public structs, enums, variants, fields, and functions (`RS-D1001`).
- **TDD**: Write failing tests first (RED), implement minimal code (GREEN), verify targeted tests report `> 0 passed`, then commit atomically.
- **Immutable migrations**: Never alter existing migrations in `db_core/migrations/`.

---

## Dependency DAG

```text
Phase A: Core Connection, Cloud Detection & Settings
Task 1 (db_core::connection unified PgConnectOptions, redaction, validation & pools + run_migrations Result)
    ├──► Task 2 (db_core/src/bin/db_migrate.rs + Dockerfile.db_migrate)
    ├──► Task 3 (common::app_client::is_cloud_env — remove EA__DATABASE__CLOUD)
    └──► Task 4 (api_core::settings DatabaseSettings simplification, Default.toml & actuator readiness tests)

Phase B: Service & Job Cutover
Task 1 + Task 4 ──► Task 5 (5 HTTP services + calendar_sync_job + 6 test fixture files)

Phase C: Infrastructure, CI/CD & Local Dev
Task 2 + Task 5 ──► Task 6 (Terraform: VPC /20 + PSA, Cloud SQL Private IP/SSL/ignore_changes, Secret Manager shells & IAM)
Task 2 + Task 5 + Task 6 ──► Task 7 (CI/CD: cicd_full_stack.yml upstream migrate-db, Secret Manager, Direct VPC Egress, probes, 63-char truncation + cleanup_feature.yml)
Task 2 + Task 5 ──► Task 8 (Local dev: docker-compose.yml, devenv.nix, 6 run_local.sh scripts & docs/ENVIRONMENT.md)
```

---

## Tasks

- [x] **Task 1: Implement Unified `db_core::connection` Builder, Redaction, Pool Tuning & Fallible `run_migrations`**
  - **Scope:** M
  - **Description:** Refactor `db_core/src/connection.rs` to provide `DbConnectionError`, `DbConnectConfig` (with redacted `Debug`), `DbPoolConfig` (with strict `validate()`), `redact_database_url` (userinfo + `?password=` + parse-failure fallback), `validate_schema_name`, `ensure_droppable_schema`, `build_connect_options`, `create_connection_pool_lazy`, and `create_connection_pool_eager` (removing `std::thread::sleep` and `std::process::exit(1)`). Update `db_core::run_migrations` to return `Result<(), sqlx::migrate::MigrateError>` (removing `.expect()`). Keep temporary compatibility wrappers only if needed until Task 5, or update directly in Task 1/5 cleanly.
  - **Files Touched:**
    - `db_core/src/connection.rs`
    - `db_core/src/lib.rs`
  - **Acceptance Criteria:**
    - [ ] `DbPoolConfig::validate()` rejects `max_connections == 0`, any timeout `== 0`, and `max_lifetime_secs < idle_timeout_secs` (no `.max(1)` clamping).
    - [ ] `build_connect_options` supports TCP URL, Unix socket `?host=/cloudsql/...`, and fallback TCP fields; non-empty `password` overrides verbatim; trimmed `schema` sets `options = [("search_path", schema)]`.
    - [ ] `redact_database_url` redacts `userinfo` passwords, case-insensitive `?password=`/`&password=` query params, and returns `"[REDACTED_URL]"` on parse failure; `Debug` and `InvalidUrl` never leak passwords.
    - [ ] `validate_schema_name` enforces `^[a-z_][a-z0-9_]{0,62}$`; `ensure_droppable_schema` rejects `public`, `information_schema`, and `pg_*`.
    - [ ] `create_connection_pool_lazy` and `create_connection_pool_eager` configure `min_connections(0)`, `idle_timeout`, `max_lifetime`, and `acquire_timeout`.
    - [ ] Unit tests (P0/P1) and DB integration tests (lazy connect + `SHOW search_path`, P1 pool cap timeout) pass.
  - **Verification Command:** `cargo test -p db_core --lib connection && SQLX_OFFLINE=true cargo clippy -p db_core --all-targets --all-features -- -D warnings -D missing_docs`
  - **Dependencies:** None

- [ ] **Task 2: Build `db_migrate` Binary (`migrate` + `drop-schema`) and `Dockerfile.db_migrate`**
  - **Scope:** M
  - **Description:** Add `tracing-subscriber` and `[[bin]] name = "db-migrate"` to `db_core/Cargo.toml`. Implement `db_core/src/bin/db_migrate.rs` with pure testable CLI/env parsing (`migrate`, `drop-schema`, `--help`), dedicated `PoolConnection`-pinned `pg_advisory_lock(hashtext('db_migrate:' || $1))`, `CREATE SCHEMA IF NOT EXISTS` (tolerating `23505`), explicit `search_path` (`public` when unset), `db_core::run_migrations`, `initialize_system_admin`, and guarded `DROP SCHEMA IF EXISTS ... CASCADE`. Add `Dockerfile.db_migrate` matching `Dockerfile.calendar_sync_job`.
  - **Files Touched:**
    - `db_core/Cargo.toml`
    - `db_core/src/bin/db_migrate.rs`
    - `Dockerfile.db_migrate`
  - **Acceptance Criteria:**
    - [ ] `parse_args` and env loader are unit-tested for `migrate`, `drop-schema`, `--help`, missing/unknown subcommands, missing DB URL, missing schema on `drop-schema`, and reserved schemas (`public`, `information_schema`, `pg_*`).
    - [ ] `migrate` holds `pg_advisory_lock` on a single dedicated `PoolConnection` across `CREATE SCHEMA`, `run_migrations`, and `initialize_system_admin`, then unlocks on that same connection.
    - [ ] Integration test verifies `migrate` (including concurrent invocation / idempotency and missing `SYSTEM_ADMIN_PASSWORD` fail-fast) and `drop-schema` against UUID-isolated schemas.
    - [ ] Zero `.unwrap()`/`.expect()`, zero raw `env::var("...")`, 100% `///` docs.
  - **Verification Command:** `cargo test -p db_core --bin db-migrate && SQLX_OFFLINE=true cargo clippy -p db_core --all-targets --all-features -- -D warnings -D missing_docs`
  - **Dependencies:** Task 1

- [ ] **Task 3: Replace `EA__DATABASE__CLOUD` Detection in `common` with Injectable `is_cloud_env`**
  - **Scope:** XS
  - **Description:** Extract `pub(crate) fn is_cloud_env(env: impl Fn(&str) -> Option<String>) -> bool` in `common/src/app_client/mod.rs` using `const K_SERVICE_ENV` and `const CLOUD_RUN_JOB_ENV` (removing `EA__DATABASE__CLOUD` and raw string literals), update `common/src/http_client.rs` doc comments, and add deterministic unit tests for all 4 env states.
  - **Files Touched:**
    - `common/src/app_client/mod.rs`
    - `common/src/http_client.rs`
  - **Acceptance Criteria:**
    - [ ] `is_cloud_env` returns `true` for `K_SERVICE` or `CLOUD_RUN_JOB`, `false` when unset, and `false` when only `EA__DATABASE__CLOUD` is set.
    - [ ] Zero raw `env::var("...")` literals in touched code.
    - [ ] Unit tests in `common` and Web UI crate tests pass.
  - **Verification Command:** `cargo test -p common && cargo test -p web_client -p web_ui_common -p web_ui_guest -p web_ui_admin --verbose`
  - **Dependencies:** None

- [ ] **Task 4: Simplify `api_core::settings::DatabaseSettings`, Update `Default.toml` Files & Add Readiness Probe Tests**
  - **Scope:** M
  - **Description:** Refactor `DatabaseSettings` in `app_api/api_core/src/settings.rs` to remove `cloud` and `instance_name`, make `password: Option<String>`, add `schema: Option<String>` and pool config fields (`max_connections`, `idle_timeout_secs`, `max_lifetime_secs`, `acquire_timeout_secs`), implement `Default` and redacted `fmt::Debug`, and add `connect_options()`, `pool_config()`, and `safe_target_summary()`. Remove `cloud`, `instance_name`, and `password` from all 6 `app_api/*/config/Default.toml` files. Add offline-capable `/health/readiness` `503` lazy-pool test in `app_api/api_core/src/actuator/actuator_test.rs`.
  - **Files Touched:**
    - `app_api/api_core/src/settings.rs`
    - `app_api/api_core/src/actuator/actuator_test.rs`
    - `app_api/booking_api/config/Default.toml`
    - `app_api/listing_api/config/Default.toml`
    - `app_api/user_api/config/Default.toml`
    - `app_api/image_worker/config/Default.toml`
    - `app_api/email_worker/config/Default.toml`
    - `app_api/calendar_sync_job/config/Default.toml`
  - **Acceptance Criteria:**
    - [ ] Unit tests cover `DatabaseSettings` deserialization via `HashMap` env source (`DATABASE_URL`, `PASSWORD`, `SCHEMA`, `MAX_CONNECTIONS`), rejection of `0`/negative/non-numeric `MAX_CONNECTIONS`, `safe_target_summary()` redaction across all 3 input shapes, and deserialization of all 6 `Default.toml` files.
    - [ ] `/health/readiness` returns `503` within `<2s` for a lazy pool pointed at a closed ephemeral loopback port (`acquire_timeout_secs = 1`).
  - **Verification Command:** `cargo test -p api_core && SQLX_OFFLINE=true cargo clippy -p api_core --all-targets --all-features -- -D warnings -D missing_docs`
  - **Dependencies:** Task 1

- [ ] **Task 5: Migrate All 5 HTTP Services, `calendar_sync_job`, and All 6 Affected Test Fixture Files**
  - **Scope:** M
  - **Description:** Update `booking_api`, `listing_api`, `user_api`, `image_worker`, and `email_worker` `main.rs` to use `config.database.connect_options()` + `create_connection_pool_lazy` with proper error propagation (flushing `shutdown_telemetry().await`), remove startup `run_migrations` from all 5 services, remove `initialize_system_admin` + `SYSTEM_ADMIN_PASSWORD` from `user_api`, and replace cleartext `connection_string()` logging in `image_worker` and `email_worker` with `safe_target_summary()`. Update `calendar_sync_job` (`main.rs`, `run.rs`, `run_tests.rs`) to pass `PgConnectOptions` into `create_connection_pool_eager` with `concurrency + 2`. Update all 6 existing test files (`user_api/src/apis/tests.rs`, `listing_api/src/apis_test.rs`, `booking_api/src/apis/tests.rs`, `rate_tests.rs`, `authz_tests.rs`, `calendar_sync_job/src/run_tests.rs`) and remove deprecated `connection.rs` wrappers if any remain.
  - **Files Touched:**
    - `app_api/booking_api/src/main.rs`
    - `app_api/listing_api/src/main.rs`
    - `app_api/user_api/src/main.rs`
    - `app_api/image_worker/src/main.rs`
    - `app_api/email_worker/src/main.rs`
    - `app_api/calendar_sync_job/src/main.rs`
    - `app_api/calendar_sync_job/src/run.rs`
    - `app_api/calendar_sync_job/src/run_tests.rs`
    - `app_api/user_api/src/apis/tests.rs`
    - `app_api/listing_api/src/apis_test.rs`
    - `app_api/booking_api/src/apis/tests.rs`
    - `app_api/booking_api/src/apis/rate_tests.rs`
    - `app_api/booking_api/src/apis/authz_tests.rs`
  - **Acceptance Criteria:**
    - [ ] Zero calls to `connection_string()` or startup `run_migrations` remain in any HTTP service.
    - [ ] `calendar_sync_job` unit test verifies `max_connections = u32::from(concurrency.max(1)) + 2`.
    - [ ] Full workspace compiles and all backend tests pass.
  - **Verification Command:** `SQLX_OFFLINE=true cargo check --workspace --all-features --tests && cargo test --verbose --workspace --exclude web_client --exclude web_ui_common --exclude web_ui_guest --exclude web_ui_admin`
  - **Dependencies:** Task 1, Task 4

- [ ] **Task 6: Provision Terraform VPC (`/20` + PSA), Cloud SQL Private IP/SSL/`ignore_changes`, Secret Manager Shells & IAM**
  - **Scope:** M
  - **Description:** Repair `infra/modules/network/main.tf` (custom VPC, `/20` subnet `10.0.0.0/20`, `VPC_PEERING` `/16` at `10.10.0.0`, `google_service_networking_connection`, outputs). Update `infra/modules/db/main.tf` (`ip_configuration` with `db_ipv4_enabled` default `false`, `private_network`, `ssl_mode = "ENCRYPTED_ONLY"`, optional `db_max_connections` flag, `lifecycle { ignore_changes }` on `root_password` and `password`, `db-password-${var.env_prefix}` and `system-admin-password-${var.env_prefix}` secret shells + outputs). Update `infra/modules/accounts/main.tf` (`sa-db-migrate-${var.env_prefix}`, `data "google_service_account"` for the 6 existing runtime SAs, secret-scoped `roles/secretmanager.secretAccessor` bindings). Wire modules in `infra/main.tf` and `infra/variables.tf`.
  - **Files Touched:**
    - `infra/main.tf`
    - `infra/variables.tf`
    - `infra/modules/network/main.tf`
    - `infra/modules/db/main.tf`
    - `infra/modules/accounts/main.tf`
  - **Acceptance Criteria:**
    - [ ] `terraform fmt -check -recursive infra/` passes.
    - [ ] `terraform init -backend=false && terraform validate` on `infra/` passes cleanly.
    - [ ] `system-admin-password-${var.env_prefix}` accessor IAM is granted exclusively to `sa-db-migrate-${var.env_prefix}`.
  - **Verification Command:** `terraform fmt -check -recursive infra/ && (cd infra && terraform init -backend=false && terraform validate)`
  - **Dependencies:** Task 2, Task 5

- [ ] **Task 7: Harden CI/CD Workflows (`cicd_full_stack.yml` & `cleanup_feature.yml`)**
  - **Scope:** M
  - **Description:** Update `.github/workflows/cicd_full_stack.yml` to: truncate `SAFE_SCHEMA_name` via `cut -c 1-63` after leading `_` in every Sanitize step; add upstream `migrate-db` job (union `if:` covering APIs and workers) building `Dockerfile.db_migrate`, deploying `db-migrate-<suffix>` with Direct VPC Egress + Secret Manager (`db-password-<env>` + `system-admin-password-<env>`), and executing `migrate`; add `migrate-db` to `needs:` for `deploy-api`, `deploy-image-worker`, and `deploy-email-worker`; remove `cloud-sql-proxy` + `sqlx-cli` from `deploy-api`; update all 5 HTTP services (`--remove-env-vars=...` + `--set-secrets` + Direct VPC Egress + `EA__DATABASE__MAX_CONNECTIONS` `3`/`2`) with OIDC `/health/readiness` smoke checks on APIs and beta HTTP startup probes (`timeoutSeconds=3`) on workers; update `calendar_sync_job` (`--set-env-vars` without `--remove-env-vars` + `--set-secrets` + Direct VPC Egress). Update `.github/workflows/cleanup_feature.yml` to truncate `SAFE_SCHEMA_name` to 63 chars, execute `db-migrate-dev --args=drop-schema`, and delete `db-migrate-<suffix>` with `|| echo`.
  - **Files Touched:**
    - `.github/workflows/cicd_full_stack.yml`
    - `.github/workflows/cleanup_feature.yml`
  - **Acceptance Criteria:**
    - [ ] Zero occurrences of `EA__DATABASE__CLOUD`, `EA__DATABASE__INSTANCE_NAME`, `cloud-sql-proxy`, or plain `EA__DATABASE__PASSWORD=` remain in `.github/workflows/`.
    - [ ] Valid YAML syntax across both workflow files.
    - [ ] No `--remove-env-vars` paired with `--set-env-vars` on `gcloud run jobs deploy`.
  - **Verification Command:** `python3 -c "import yaml; yaml.safe_load(open('.github/workflows/cicd_full_stack.yml')); yaml.safe_load(open('.github/workflows/cleanup_feature.yml'))" && ! rg -n 'EA__DATABASE__CLOUD|EA__DATABASE__INSTANCE_NAME|cloud-sql-proxy|EA__DATABASE__PASSWORD=' .github/workflows/`
  - **Dependencies:** Task 2, Task 5, Task 6

- [ ] **Task 8: Update Local Dev (`docker-compose.yml`, `devenv.nix`, `run_local.sh`) and `docs/ENVIRONMENT.md`**
  - **Scope:** M
  - **Description:** Update `docker-compose.yml` to add a `db_migrate` init service (`condition: service_completed_successfully`) and remove `EA__DATABASE__CLOUD`. Update `devenv.nix` (`apis`, `apis-start`, `fullstack`) to run `db-migrate migrate`. Update all 6 `app_api/*/run_local.sh` scripts for the standardized `EA__DATABASE__*` config (including local password since `Default.toml` omits `password`). Update `docs/ENVIRONMENT.md` with the standardized DB variables, `db_migrate` job, Direct VPC Egress, Cloud SQL tier `max_connections` sizing, two-phase Private IP rollout + Step B Private IP check, Terraform `ignore_changes`/import guidance, and Secret Manager rotation runbook (`printf '%s'`).
  - **Files Touched:**
    - `docker-compose.yml`
    - `devenv.nix`
    - `app_api/booking_api/run_local.sh`
    - `app_api/listing_api/run_local.sh`
    - `app_api/user_api/run_local.sh`
    - `app_api/image_worker/run_local.sh`
    - `app_api/email_worker/run_local.sh`
    - `app_api/calendar_sync_job/run_local.sh`
    - `docs/ENVIRONMENT.md`
  - **Acceptance Criteria:**
    - [ ] Zero occurrences of `EA__DATABASE__CLOUD` in `docker-compose.yml` or `run_local.sh`.
    - [ ] `bash -n` passes on all 6 `run_local.sh` scripts and `docker-compose.yml` is valid YAML.
    - [ ] `docs/ENVIRONMENT.md` documents `EA__DATABASE__DATABASE_URL`, `EA__DATABASE__PASSWORD`, `EA__DATABASE__SCHEMA`, `EA__DATABASE__MAX_CONNECTIONS`, `db_migrate`, `printf '%s'` Secret Manager rotation, `terraform import`, and two-phase Private IP rollout.
  - **Verification Command:** `bash -n app_api/*/run_local.sh && python3 -c "import yaml; yaml.safe_load(open('docker-compose.yml'))" && ! rg -n 'EA__DATABASE__CLOUD' docker-compose.yml app_api/*/run_local.sh`
  - **Dependencies:** Task 2, Task 5
