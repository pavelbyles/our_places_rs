# Intent: Standardize PostgreSQL Connection Config, Harden Credentials, and Tune Pool Lifecycle

## Metadata
- **Author**: Pavel Byles (via GitHub Issue #151)
- **Date**: 2026-12-21
- **Status**: Approved
- **Target Area**: Backend / Infrastructure / CI-CD
- **Source Issue**: [#151](https://github.com/pavelbyles/our_places_rs/issues/151) (coordinates with closed [#145](https://github.com/pavelbyles/our_places_rs/issues/145))

## 1. Problem Statement & Motivation
All six backend Cloud Run workloads (`booking_api`, `listing_api`, `user_api`, `image_worker`, `email_worker`, and `calendar_sync_job`) currently rely on fragmented and redundant PostgreSQL connection configuration:
- `DatabaseSettings` in `app_api/api_core/src/settings.rs` maintains a legacy `cloud: bool` / `instance_name` URL-building branch alongside `database_url: Option<String>`.
- `.github/workflows/cicd_full_stack.yml` duplicates `EA__DATABASE__CLOUD`, `EA__DATABASE__INSTANCE_NAME`, `EA__DATABASE__USERNAME`, `EA__DATABASE__PASSWORD`, `EA__DATABASE__DATABASE_NAME`, and `EA__DATABASE__DATABASE_URL` (with hand-escaped `search_path` query parameters and plaintext passwords) across every service and job deployment.
- Database passwords are exposed in plaintext Cloud Run environment variables (`EA__DATABASE__PASSWORD=${{ env.DB_PASS }}`) rather than referenced from GCP Secret Manager, `app_api/image_worker/src/main.rs` and `app_api/email_worker/src/main.rs` log `config.database.connection_string()` (leaking cleartext passwords to Cloud Logging), and Cloud SQL still exposes a public IP (`infra/modules/db/main.tf` has `ip_configuration` commented out while `infra/modules/network/main.tf` contains broken/mixed commented-out VPC definitions).
- `db_core/src/connection.rs` uses a static `max_connections(5)` without `min_connections(0)`, `idle_timeout`, or `max_lifetime` bounds, calls `std::process::exit(1)` (skipping `shutdown_telemetry().await`), and lacks per-service pool sizing for low-concurrency workers (`image_worker`, `email_worker`) versus API services under Cloud Run scale-to-zero. Furthermore, all 5 services call `run_migrations()` (`.expect()`) at startup, negating lazy connection benefits.

Standardizing connection construction, moving credentials into Secret Manager, and tuning pool lifecycle bounds eliminates configuration drift, reduces credential exposure, and keeps Cloud SQL connection counts bounded under scale-to-zero scaling.

## 2. Proposed Outcome (The Vision)
Every backend service and job across local development, CI, and Cloud Run configures and manages PostgreSQL connections through a single, unified, secret-hardened path:
- **Unified Connection Config (`PgConnectOptions`)**: `DatabaseSettings` constructs `sqlx::postgres::PgConnectOptions` from a base connection URL (`EA__DATABASE__DATABASE_URL`, TCP locally/CI or Unix socket `?host=/cloudsql/...` on Cloud Run without embedded passwords), applying `EA__DATABASE__PASSWORD` (when non-empty, overriding any URL password) and `EA__DATABASE__SCHEMA` (`options=-c search_path=...`, when non-empty) without `cloud: bool` / `instance_name` branching or URL-encoded query string hacks in CI YAML.
- **Secret Manager Credentials & Safe Logging**: Cloud Run services and jobs remove any existing plain `EA__DATABASE__PASSWORD` env var (`--remove-env-vars=EA__DATABASE__PASSWORD`) and receive it via `--set-secrets=EA__DATABASE__PASSWORD=db-password-<env>:latest`, with Terraform managing the Secret Manager secret shell and per-environment `roles/secretmanager.secretAccessor` bindings for each `sa-*` service account. Cleartext `connection_string()` logging is removed from `image_worker` and `email_worker` in favor of safe host/database metadata logging.
- **Private IP & Sequenced Migration Cloud Run Job**: `infra/modules/network/main.tf` is repaired to use Private Services Access + Direct VPC Egress (removing broken/mixed PSC references), and `infra/modules/db/main.tf` enables `ipv4_enabled = false`. Per-branch schema creation (`CREATE SCHEMA IF NOT EXISTS`) and `sqlx` migrations move out of public GitHub Actions `cloud-sql-proxy` and out of individual service startups into a dedicated VPC-connected Cloud Run Job executed once per deploy—sequenced so the migration job and VPC egress are active before `ipv4_enabled = false` is applied to Cloud SQL.
- **Scale-to-Zero Pool Lifecycle & Health Verification**: `db_core/src/connection.rs` unifies pool creation to return `Result<PgPool, sqlx::Error>` (propagating errors cleanly so `main.rs` flushes `shutdown_telemetry().await`) and configures `min_connections(0)`, `idle_timeout`, `max_lifetime`, `connect_lazy_with`, and env-configurable `max_connections` (`EA__DATABASE__MAX_CONNECTIONS`, `2–3` for workers, `5` default for APIs). CI adds a post-deploy `/health/readiness` (`SELECT 1`) smoke check so bad secrets or schemas are caught immediately despite lazy pool initialization.
- **Cloud Run Built-in mTLS Preserved**: Continues using `--add-cloudsql-instances` without introducing a Cloud SQL Auth Proxy sidecar, preserving cold-start latency and memory budgets.

## 3. Scope Boundaries
### In Scope (MVP)
- Simplify `DatabaseSettings` in `app_api/api_core/src/settings.rs` and `config/Default.toml` files to remove `cloud` / `instance_name` branching and support base URL + optional `password` + optional `schema` + `max_connections`.
- Construct `PgConnectOptions` cleanly in `api_core` / `db_core` and update all 5 services + `calendar_sync_job` to use the standardized pool/config path.
- Update `db_core/src/connection.rs` to return `Result<PgPool, sqlx::Error>` (removing `std::process::exit(1)`), configure `min_connections(0)`, `idle_timeout`, `max_lifetime`, `connect_lazy_with`, and configurable `max_connections`, with unit tests for config parsing, precedence, and defaults.
- Remove cleartext `connection_string()` logging in `app_api/image_worker/src/main.rs` and `app_api/email_worker/src/main.rs` (log safe host/database metadata only).
- Update local helper scripts (such as `app_api/calendar_sync_job/run_local.sh`, `db_core/src/bin/seed_db.rs`, and `config/Default.toml` files) to match the simplified `DatabaseSettings` schema.
- Provision Secret Manager secret shells (`db-password-<env>`) and per-service-account `roles/secretmanager.secretAccessor` IAM bindings in Terraform; switch `.github/workflows/cicd_full_stack.yml` to `--remove-env-vars=EA__DATABASE__PASSWORD` + `--set-secrets` while removing redundant `EA__DATABASE__*` env vars, and add a post-deploy `/health/readiness` smoke check.
- Repair `infra/modules/network/main.tf` (Private Services Access + Direct VPC Egress), deploy the dedicated Cloud Run migration job (replacing CI `cloud-sql-proxy` and per-service startup `run_migrations` / `.expect()`), and then enable `ipv4_enabled = false` in `infra/modules/db/main.tf`.
- Update `docs/ENVIRONMENT.md` with standardized DB env vars, `EA__DATABASE__SCHEMA`, `EA__DATABASE__MAX_CONNECTIONS`, and secret creation/rotation procedures.

### Out of Scope / Non-Goals
- Adopting a Cloud SQL Auth Proxy sidecar container (explicitly excluded to protect `<300ms` p50 cold-start and `256Mi` memory budgets).
- Changing `sqlx` compile-time query verification, `sqlx-data.json` workflow, or existing database migrations in `db_core/migrations/`.
- Refactoring frontend portals (`web_ui_guest`, `web_ui_admin`), which do not connect directly to PostgreSQL.
- Enabling PgBouncer or external connection poolers beyond `sqlx::PgPoolOptions` tuning in this iteration.

## 4. Affected Systems & Stakeholders
- **User Personas**: Platform Operators / DevOps, Backend Engineers, CI/CD Maintainers.
- **System Components**:
  - `app_api/api_core/src/settings.rs` (`DatabaseSettings`, `Default.toml` across services/workers/jobs)
  - `db_core/src/connection.rs` (`create_connection_pool`, `create_connection_pool_sized`)
  - Backend callers: `booking_api`, `listing_api`, `user_api`, `image_worker`, `email_worker`, `calendar_sync_job`
  - CI/CD: `.github/workflows/cicd_full_stack.yml`
  - Infrastructure: `infra/modules/db/main.tf`, `infra/modules/network/main.tf`, `infra/modules/accounts/` (Secret Manager IAM)
  - Documentation: `docs/ENVIRONMENT.md`

## 5. Constraints & Non-Negotiable Invariants
- **Performance Budgets (`CONSTRAINTS.md`)**: Cloud Run cold start must remain `< 300ms` p50 and `< 1s` p95; service memory stays within `256Mi` (except `image_worker` at `1Gi`).
- **Panic-Free Production Code (`CONSTRAINTS.md`)**: Zero `.unwrap()` or `.expect()` in `app_api/` and `db_core/`; no raw string literals in `std::env::var(...)` (`RS-W1015`); 100% doc comments on new public structs/fields/functions (`RS-D1001`).
- **Zero Secrets in Source / Logs**: Database passwords must never be committed to source, emitted in `tracing` logs, or exposed in plain Cloud Run `env_vars`.
- **Schema Isolation & Offline SQLx**: Per-branch `search_path` schema isolation must continue working for preview deployments, `dev`, `main`, CI migrations, and `SQLX_OFFLINE=true` / `cargo sqlx prepare --workspace --check`.
- **Migration Immutability**: No edits to applied migrations in `db_core/migrations/`.

## 6. Success Metrics & Signals
- **Leading Indicators**:
  - `DatabaseSettings` has no `cloud: bool` or `instance_name` fields/branches, redundant `EA__DATABASE__*` vars are removed from `.github/workflows/cicd_full_stack.yml`, and no service logs `connection_string()` or DB passwords.
  - `gcloud run services describe` (and job describe) across all 5 services + `calendar_sync_job` + migration job shows `EA__DATABASE__PASSWORD` backed by Secret Manager with zero plaintext DB passwords in `env_vars`, and CI `/health/readiness` smoke checks pass after deploy.
  - Unit tests in `api_core` / `db_core` pass for `PgConnectOptions` assembly, `schema` (`search_path`), `password` override, and pool lifecycle defaults.
  - Full workspace `cargo fmt --check`, `cargo clippy --workspace --all-features -- -D warnings`, `-D missing_docs`, and backend/UI test suites pass.
- **Lagging Indicators**:
  - Preview, `dev`, and `main` deployments run migrations and serve traffic with per-branch `search_path` isolation and zero connection-exhaustion errors under scale-to-zero bursts.
  - Cold-start p50/p95 latency remains within `<300ms` / `<1s`.

## 7. Open Questions & Policy Concerns
- [x] **Eager vs. Lazy Connect (`connect_lazy`)**: Resolved — use `connect_lazy` to optimize Cloud Run cold-start latency.
- [x] **Private IP Rollout Timing**: Resolved — immediate rollout of `ipv4_enabled = false` + Private Services Access / Direct VPC Egress in `infra/modules/db/main.tf` and `infra/modules/network/main.tf`, paired with a dedicated Cloud Run Job for schema creation and migrations (removing startup `run_migrations` from the 5 services and removing `cloud-sql-proxy` from public CI runners).
- [x] **Secret Naming & Provisioning**: Resolved — manage the Secret Manager secret shell (`db-password-<env>`) and per-service-account `roles/secretmanager.secretAccessor` IAM bindings in Terraform (importing existing secrets as needed).
- [x] **Local `run_local.sh` Scripts**: Resolved — update all local helper scripts where necessary to match the simplified `DatabaseSettings` schema.
