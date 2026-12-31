# Deployment Architecture

As-built deployment, infrastructure provisioning, runtime networking, and secrets/configuration boundary for **Our Places** on Google Cloud Platform (`us-central1`).

- For monorepo crate structure and domain flows, see [ARCHITECTURE.md](ARCHITECTURE.md) and [arch-diagram.mmd](arch-diagram.mmd).
- For exhaustive per-service runtime environment variables and local `devenv` defaults, see [ENVIRONMENT.md](ENVIRONMENT.md).

## Branch-to-Environment Mapping

| Git Branch | Target Env (`ENV_PREFIX` / `ENV_SUFFIX`) | Cloud SQL Instance & Schema | Build Profile | Cloud Scheduler Jobs | Lifecycle |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `main` | `prod` / `PROD` | `ourplaces-prod` (`db-custom-1-3840`, Regional) · `public` schema | `--release` | `our-places-sweeps-main` (hourly `:05`), `calendar-sync-main` (every 15m) | Long-lived; Terraform apply gated by GitHub `prod` environment approval |
| `dev` | `dev` / `DEV` | `ourplaces-dev` (`db-f1-micro`, Zonal) · `dev` schema | `debug` | `our-places-sweeps-dev` (hourly `:05`) | Long-lived; automatic Terraform apply on `infra/**` push |
| `feature/*` | `dev` / `DEV` | `ourplaces-dev` · `<branch_slug>` schema | `debug` | None (manual `gcloud run jobs execute`) | Ephemeral preview; isolated buckets, topics, subs, services & jobs torn down by `cleanup_feature.yml` |

---

## 1. CI/CD & Infrastructure Provisioning Pipeline

Three GitHub Actions workflows manage infrastructure, full-stack deployments, and ephemeral feature-branch cleanup:

- [`.github/workflows/terraform.yml`](../.github/workflows/terraform.yml) — provisions VPC, Private Services Access peering, Cloud SQL PostgreSQL 17, Secret Manager secret shells, and core IAM/Service Accounts.
- [`.github/workflows/cicd_full_stack.yml`](../.github/workflows/cicd_full_stack.yml) — validates, tests, builds Docker images (`cargo-chef`, `SQLX_OFFLINE=true`, Buildx `type=registry` cache `:buildcache-<env>` in Artifact Registry), pushes to Artifact Registry, runs `db-migrate`, provisions per-branch GCS/Pub/Sub/Scheduler wiring, and deploys Cloud Run Services and Jobs in parallel.
- [`.github/workflows/cleanup_feature.yml`](../.github/workflows/cleanup_feature.yml) — deletes feature-branch Cloud Run Services/Jobs, GCS buckets, Pub/Sub topics/subscriptions, and drops the feature DB schema via `db-migrate-dev --args=drop-schema` on PR close or branch delete.

```mermaid
flowchart TB
    GH["GitHub Repository<br/>our_places_rs"]

    subgraph TF["Workflow: terraform.yml (infra/** on dev, main, dispatch)"]
        TFV["validate<br/>terraform fmt + validate"]
        TFP["plan<br/>init -backend-config=prefix=env<br/>terraform plan"]
        TFAD["apply-dev<br/>auto on push to dev"]
        TFAP["apply-prod<br/>GitHub 'prod' approval gate"]
        TFV --> TFP
        TFP --> TFAD
        TFP --> TFAP
    end

    subgraph CICD["Workflow: cicd_full_stack.yml (push, workflow_dispatch)"]
        CHG["changes<br/>path filters & docs_only"]
        AUD["audit<br/>cargo-audit"]
        LNT["lint-check<br/>clippy, topcoat l10n, actionlint"]
        TAPI["test-api<br/>local Postgres + sqlx migrate + cargo test"]
        TUI["test-web-ui<br/>web_client & web_ui_* tests"]
        MT["build-map-tiles (no secrets)<br/>Protomaps/OSM extract -> artifact"]

        GCS_SETUP["setup-gcs-image-gcs-items<br/>create raw/public/map-tiles buckets,<br/>IAM, upload tiles, image Pub/Sub + notification"]
        MIG["migrate-db<br/>build & push db-migrate image<br/>deploy & execute db-migrate-branch --args=migrate"]
        IMGW["deploy-image-worker<br/>build, push, deploy image_worker<br/>+ Pub/Sub push sub"]
        EMLW["deploy-email-worker<br/>ensure email Pub/Sub, build, push,<br/>deploy email_worker + push sub"]
        BAPI["deploy-booking-api<br/>build, push, deploy booking_api<br/>+ hourly sweeps Scheduler"]
        LAPI["deploy-listing-api<br/>build, push, deploy listing_api"]
        UAPI["deploy-user-api<br/>build, push, deploy user_api"]
        CJOB["deploy-calendar-sync-job<br/>build, push, deploy calendar-sync Job<br/>+ 15m Scheduler (main)"]
        GPORT["deploy-web-ui-guest<br/>build, push, grant run.invoker,<br/>deploy guest portal + reconcile URL"]
        APORT["deploy-web-ui-admin<br/>build, push, grant run.invoker,<br/>deploy admin portal + raw bucket CORS"]
        LINKS["configure-email-links<br/>patch BASE_URL, ADMIN_BASE_URL,<br/>GUEST_PORTAL_URL on booking_api"]

        CHG & AUD & LNT & TAPI & MT --> GCS_SETUP
        CHG & AUD & LNT & TAPI --> MIG
        GCS_SETUP & MIG --> IMGW
        MIG --> EMLW
        MIG --> BAPI & LAPI & UAPI & CJOB
        BAPI & LAPI & UAPI & TUI & GCS_SETUP & MT --> GPORT
        BAPI & LAPI & UAPI & TUI & GCS_SETUP & MT --> APORT
        BAPI & GPORT & APORT --> LINKS
    end

    subgraph CLN["Workflow: cleanup_feature.yml (PR closed / branch deleted, non-main/dev)"]
        TEARDOWN["cleanup<br/>delete Cloud Run Services & Jobs,<br/>GCS raw/public buckets, Pub/Sub topics/subs,<br/>exec db-migrate-dev --args=drop-schema"]
    end

    subgraph GCP_TARGET["GCP Deployment Targets (us-central1)"]
        TFSTATE[("GCS State Bucket<br/>ourplaces-terraform-state<br/>prefixes: dev/, prod/")]
        GAR[("Artifact Registry<br/>us-central1-docker.pkg.dev/<br/>PROJECT/GAR_REPO<br/>9 images + :buildcache-env<br/>cleanup: delete >14d, keep 5 + active tags")]
        INFRA_RES["Terraform-Managed Infra<br/>VPC, Subnet, PSA Peering,<br/>Cloud SQL, Secret Shells, IAM"]
        CR_JOBS["Cloud Run Jobs<br/>db-migrate-branch<br/>calendar-sync-branch"]
        CR_SVCS["Cloud Run Services<br/>2 Portals, 3 APIs, 2 Workers"]
        PIPE_RES["Branch Wiring<br/>GCS Buckets, Pub/Sub,<br/>Cloud Scheduler"]
    end

    GH --> TF
    GH --> CICD
    GH --> CLN

    TFP & TFAD & TFAP --> TFSTATE
    TFAD & TFAP --> INFRA_RES

    MIG & IMGW & EMLW & BAPI & LAPI & UAPI & CJOB & GPORT & APORT -- "docker buildx --push<br/>(:sha, :branch, :buildcache-env)" --> GAR
    GAR --> CR_JOBS
    GAR --> CR_SVCS

    MIG & CJOB --> CR_JOBS
    IMGW & EMLW & BAPI & LAPI & UAPI & GPORT & APORT & LINKS --> CR_SVCS
    GCS_SETUP & EMLW & BAPI & LAPI & UAPI & CJOB & APORT --> PIPE_RES

    TEARDOWN -. "deletes preview resources" .-> CR_SVCS
    TEARDOWN -. "deletes preview jobs & drops schema" .-> CR_JOBS
    TEARDOWN -. "deletes preview buckets & topics" .-> PIPE_RES
```

---

## 2. GCP Runtime, Networking & Data Topology

- **Ingress & Auth**: Only `web_ui_guest` and `web_ui_admin` allow unauthenticated public traffic. The three Actix-web APIs deploy with `--no-allow-unauthenticated` and verify both the portal's Google ID token (`Authorization`) and the user's HS256 JWT (`X-Forwarded-Authorization`). Both workers deploy with `--ingress=internal --no-allow-unauthenticated` and accept OIDC-authenticated Pub/Sub push requests.
- **Database Networking**: Every DB-accessing service and job connects via Direct VPC Egress (`vpc-<env>` / `<env>-subnet-a`, `10.0.0.0/20`, `--vpc-egress=private-ranges-only`) and the Cloud SQL Auth Proxy Unix socket (`--add-cloudsql-instances` / `--set-cloudsql-instances`) over Private Services Access (`10.10.0.0/16`) to Cloud SQL PostgreSQL 17 (`ipv4_enabled=false`, `ssl_mode=ENCRYPTED_ONLY`).
- **Scaling**: All Cloud Run Services scale to zero (`--min-instances=0`, `--max-instances=4`).

```mermaid
flowchart TB
    USER["Guests & Hosts (Browser)"]

    subgraph EXT["External Services"]
        SMTP["SMTP Relay<br/>STARTTLS :587"]
        GOAUTH["Google OAuth 2.0 / OIDC<br/>accounts.google.com + JWKS"]
        ICAL["External iCal Feeds<br/>Airbnb / VRBO / Channel Mgrs"]
    end

    subgraph GCP["Google Cloud Platform (us-central1)"]
        subgraph PORTALS["Cloud Run Services — Public Portals (SA: INFRA_SA_WEB_APP)"]
            WG["web_ui_guest<br/>Topcoat SSR + HTMX"]
            WA["web_ui_admin<br/>Admin & Host Dashboard"]
        end

        subgraph APIS["Cloud Run Services — Private APIs (--no-allow-unauthenticated)"]
            LA["listing_api<br/>SA: INFRA_SA_LISTING_API"]
            BA["booking_api<br/>SA: INFRA_SA_BOOKING_API"]
            UA["user_api<br/>SA: INFRA_SA_USER_API"]
        end

        subgraph WORKERS["Cloud Run Services — Internal Workers (--ingress=internal)"]
            IW["image_worker<br/>SA: INFRA_SA_IMAGE_WORKER"]
            EW["email_worker<br/>SA: INFRA_SA_EMAIL_WORKER"]
        end

        subgraph JOBS["Cloud Run Jobs"]
            DBM["db-migrate-branch<br/>SA: sa-db-migrate-env<br/>migrate / drop-schema / admin bootstrap"]
            CSJ["calendar-sync-branch<br/>SA: INFRA_SA_CALENDAR_JOB"]
        end

        subgraph SCHED["Cloud Scheduler"]
            SCH_SW["our-places-sweeps-branch<br/>dev & main, hourly :05"]
            SCH_CS["calendar-sync-main<br/>main only, every 15m"]
        end

        subgraph NET["Private Networking (Terraform)"]
            VPC["VPC: vpc-env<br/>Subnet: env-subnet-a (10.0.0.0/20)<br/>Direct VPC Egress (private-ranges-only)"]
            PSA["Private Services Access<br/>10.10.0.0/16 Peering"]
        end

        subgraph DATA["Cloud SQL & Secret Manager"]
            SQL[("Cloud SQL PostgreSQL 17<br/>ourplaces-env<br/>Private IP, ENCRYPTED_ONLY<br/>isolated branch schemas")]
            SM[("Secret Manager<br/>db-password-env<br/>system-admin-password-env")]
        end

        subgraph STORAGE["Cloud Storage (GCS)"]
            GCSR[("Raw Image Bucket<br/>prefix-branch<br/>CORS PUT from admin")]
            GCSP[("Public Image Bucket<br/>prefix-branch<br/>WebP assets")]
            GCSM[("Map Tiles Bucket<br/>prefix-env/vYYYYMMDD<br/>public-read, shared")]
        end

        subgraph PUBSUB["Cloud Pub/Sub"]
            PSI["Topic: our-places-image-uploads-raw-branch<br/>+ OIDC Push Sub"]
            PSE["Topic: our-places-email-notifications-branch<br/>+ OIDC Push Sub"]
        end

        OBS["Cloud Trace & Cloud Logging<br/>telemetry.googleapis.com (OTLP)<br/>traceparent propagation"]
    end

    USER -- "HTTPS" --> WG & WA
    USER -- "V4 Signed URL PUT" --> GCSR
    USER -- "Public WebP & Map Tiles" --> GCSP & GCSM
    USER -- "OAuth Redirect (PKCE)" --> GOAUTH

    WG & WA -- "Google ID Token + User JWT" --> LA & BA & UA
    UA -- "Code Exchange + JWKS Verify" --> GOAUTH
    LA -- "V4 Signed URL" --> WA

    GCSR -- "OBJECT_FINALIZE" --> PSI
    PSI -- "OIDC Push" --> IW
    IW -- "Resized WebP" --> GCSP

    LA & BA & UA & CSJ -- "Publish Outbox ID" --> PSE
    PSE -- "OIDC Push" --> EW
    EW -- "Send Email" --> SMTP

    SCH_SW -- "OIDC + x-cron-secret" --> BA
    SCH_CS -- "OAuth -> Run Admin API" --> CSJ
    CSJ -- "HTTPS Fetch" --> ICAL

    LA & BA & UA & IW & EW & DBM & CSJ -- "Direct VPC Egress +<br/>Cloud SQL Unix Socket" --> VPC
    VPC --> PSA --> SQL

    SM -- "--set-secrets<br/>db-password-env" --> LA & BA & UA & IW & EW & DBM & CSJ
    SM -- "--set-secrets<br/>system-admin-password-env" --> DBM

    WG & WA & LA & BA & UA & IW & EW -. "OTLP Spans + JSON Logs" .-> OBS
```

---

## 3. Secrets & Configuration Boundary (GitHub Actions vs. GCP Secret Manager)

Configuration is split across three stores:

1. **GCP Secret Manager** — stores runtime database credentials (`db-password-<env>`) and the initial admin bootstrap password (`system-admin-password-<env>`). Terraform creates the secret resource shells; secret version values are populated out-of-band (never stored in Git or Terraform state). Cloud Run mounts them directly at container startup via `--set-secrets`.
2. **GitHub Actions Secrets** — stores GCP service account credentials for CI/CD and Terraform, Cloud SQL bootstrap passwords consumed only by `terraform.yml`, and application secrets injected into Cloud Run environment variables by `cicd_full_stack.yml`.
3. **GitHub Actions Variables** — stores non-sensitive identifiers (Artifact Registry repo, bucket prefixes, service account names, Cloud SQL instance/DB/user names, SMTP relay metadata, supplier tax block, public origins, map tile version, OAuth client ID, trace sample ratio).

```mermaid
flowchart LR
    subgraph OOB["Out-of-Band Operator Setup"]
        OP["Manual gcloud / Console<br/>Secret Versions"]
    end

    subgraph GHA_VAR["GitHub Actions Variables (Non-Secret)"]
        V_INFRA["GAR_REPO, GCS Bucket Prefixes,<br/>DB_INSTANCE_NAME_*, DB_NAME_*, DB_USER_*,<br/>INFRA_SA_*"]
        V_APP["SMTP_HOST/USER/FROM_*, TAJ_SUPPLIER_*,<br/>GUEST/ADMIN_PORTAL_URL_*, MAP_TILES_VERSION_*,<br/>GOOGLE_CLIENT_ID_*, TRACE_SAMPLE_RATIO"]
    end

    subgraph GHA_SEC["GitHub Actions Secrets"]
        S_AUTH["GCP_PROJECT<br/>GCP_CREDENTIALS_DEV / _PROD (deploy/cleanup)<br/>GCP_TERRAFORM_CREDENTIALS (terraform)"]
        S_TF["DB_ROOT_PASSWORD_DEV / _PROD<br/>DB_PASSWORD_DEV / _PROD"]
        S_APP["JWT_SECRET_*<br/>SMTP_PASS_*<br/>CRON_SECRET_*<br/>LOCATION_OFFSET_KEY_*<br/>GOOGLE_CLIENT_SECRET_*"]
    end

    subgraph WF["GitHub Actions Workflows"]
        W_TF["terraform.yml"]
        W_CI["cicd_full_stack.yml"]
        W_CL["cleanup_feature.yml"]
    end

    subgraph SM["GCP Secret Manager"]
        SM_DB["db-password-env:latest"]
        SM_ADM["system-admin-password-env:latest"]
    end

    subgraph RUNTIME["GCP Runtime Targets"]
        SQL["Cloud SQL Users<br/>postgres, api_usr (initial create)"]
        CR_MIG["db-migrate Job"]
        CR_DB["APIs, Workers &<br/>calendar-sync Job"]
        CR_UI["Portals<br/>web_ui_guest, web_ui_admin"]
    end

    OP -- "adds secret versions" --> SM_DB & SM_ADM
    W_TF -- "creates secret shells + IAM" --> SM_DB & SM_ADM

    S_AUTH --> W_TF & W_CI & W_CL
    S_TF --> W_TF
    V_INFRA --> W_TF & W_CI
    V_APP --> W_CI
    S_APP --> W_CI

    W_TF -- "TF_VAR_db_*<br/>(ignore_changes after create)" --> SQL
    W_CI -- "--set-env-vars<br/>JWT_SECRET, CRON_SECRET,<br/>LOCATION_OFFSET_KEY, SMTP_PASS,<br/>GOOGLE_CLIENT_SECRET + non-secrets" --> CR_DB
    W_CI -- "--set-env-vars<br/>JWT_SECRET + non-secrets" --> CR_UI
    W_CI -- "--set-env-vars<br/>DB URL, SCHEMA" --> CR_MIG

    SM_DB -- "--set-secrets<br/>EA__DATABASE__PASSWORD" --> CR_MIG & CR_DB
    SM_ADM -- "--set-secrets<br/>SYSTEM_ADMIN_PASSWORD" --> CR_MIG
```

### GCP Secret Manager

| Secret ID | Provisioned By | Value Populated By | Mounted As | Target Workloads |
| :--- | :--- | :--- | :--- | :--- |
| `db-password-<env>` | `infra/modules/db` (shell) | Out-of-band (manual) | `EA__DATABASE__PASSWORD` (`:latest`) | `db-migrate`, `booking_api`, `listing_api`, `user_api`, `image_worker`, `email_worker`, `calendar-sync` |
| `system-admin-password-<env>` | `infra/modules/db` (shell) | Out-of-band (manual) | `SYSTEM_ADMIN_PASSWORD` (`:latest`) | `db-migrate` **only** (never mounted on runtime APIs or portals) |

### GitHub Actions Secrets

| Secret | Workflow(s) | How It Is Used |
| :--- | :--- | :--- |
| `GCP_PROJECT` | `terraform`, `cicd_full_stack`, `cleanup_feature` | Target GCP Project ID for `gcloud`, Terraform, and Artifact Registry paths |
| `GCP_CREDENTIALS_DEV` / `GCP_CREDENTIALS_PROD` | `cicd_full_stack`, `cleanup_feature` | Per-environment service account JSON key (`sa-build-deploy-dev` / `sa-build-deploy-prod`) for builds, deploys, bucket/Pub/Sub/Scheduler wiring, and preview teardown |
| `GCP_TERRAFORM_CREDENTIALS` | `terraform` | Dedicated Terraform service account JSON key for GCS state and GCP infra provisioning |
| `DB_ROOT_PASSWORD_DEV` / `_PROD` | `terraform` only | Initial Cloud SQL `postgres` root password (`TF_VAR_db_password`, falls back to `DB_PASSWORD_*`; `ignore_changes` after creation) |
| `DB_PASSWORD_DEV` / `_PROD` | `terraform` only | Initial Cloud SQL `api_usr` password (`TF_VAR_db_app_api_password`; `ignore_changes` after creation; not read by `cicd_full_stack.yml`) |
| `JWT_SECRET_DEV` / `_PROD` | `cicd_full_stack` | Injected as `JWT_SECRET` env var on `web_ui_guest`, `web_ui_admin`, `booking_api`, `listing_api`, `user_api` |
| `SMTP_PASS_DEV` / `_PROD` | `cicd_full_stack` | Injected as `SMTP_PASS` env var on `email_worker` |
| `CRON_SECRET_DEV` / `_PROD` | `cicd_full_stack` | Injected as `CRON_SECRET` env var on `booking_api` and `x-cron-secret` header on Cloud Scheduler sweeps |
| `LOCATION_OFFSET_KEY_DEV` / `_PROD` | `cicd_full_stack` | Injected as `LOCATION_OFFSET_KEY` env var on `listing_api` (immutable once set) |
| `GOOGLE_CLIENT_SECRET_DEV` / `_PROD` | `cicd_full_stack` | Optional; injected as `GOOGLE_CLIENT_SECRET` env var on `user_api` only (never portals) |

### GitHub Actions Variables

| Category | Variable(s) | Workflow(s) |
| :--- | :--- | :--- |
| **Artifact Registry & Storage** | `GAR_REPO`, `INFRA_GCS_BUCKET_RAW_PREFIX`, `INFRA_GCS_BUCKET_PUBLIC_PREFIX`, `INFRA_GCS_MAP_TILES_BUCKET_PREFIX` | `cicd_full_stack` |
| **Service Accounts** | `INFRA_SA_LISTING_API_*`, `INFRA_SA_BOOKING_API_*`, `INFRA_SA_USER_API_*`, `INFRA_SA_IMAGE_WORKER_*`, `INFRA_SA_EMAIL_WORKER_*`, `INFRA_SA_CALENDAR_JOB_*`, `INFRA_SA_WEB_APP_*`, `INFRA_SA_DB_MIGRATE_*` | `terraform` (except `DB_MIGRATE`), `cicd_full_stack` |
| **Database Identifiers** | `DB_INSTANCE_NAME_*`, `DB_NAME_*`, `DB_USER_*` | `cicd_full_stack` |
| **SMTP & Tax Metadata** | `SMTP_HOST_*`, `SMTP_USER_*`, `SMTP_FROM_*`, `TAJ_SUPPLIER_TRN_*`, `TAJ_SUPPLIER_NAME_*`, `TAJ_SUPPLIER_ADDRESS_*` | `cicd_full_stack` |
| **Origins, Maps, OAuth & Tracing** | `GUEST_PORTAL_URL_DEV`/`_PROD`, `ADMIN_PORTAL_URL_DEV`/`_PROD`, `MAP_TILES_VERSION_DEV`/`_PROD`, `GOOGLE_CLIENT_ID_*` (falls back to Secret), `TRACE_SAMPLE_RATIO` | `cicd_full_stack` |

---

## 4. Service Account & IAM Matrix

| Service Account | Created By | Key IAM Roles & Scoped Bindings |
| :--- | :--- | :--- |
| Terraform SA (`GCP_TERRAFORM_CREDENTIALS`) | Manual bootstrap | GCS state bucket (`ourplaces-terraform-state`), Network, Cloud SQL, Secret Manager, and IAM admin |
| `sa-build-deploy-<env>` (`GCP_CREDENTIALS_<ENV>`) | Terraform (`modules/accounts`) | `roles/run.admin`, `roles/storage.admin`, `roles/artifactregistry.writer`, `roles/pubsub.admin`, `roles/cloudscheduler.admin`, `roles/browser`, `roles/serviceusage.serviceUsageConsumer`; `roles/iam.serviceAccountUser` on workload/portal/migrate SAs; `roles/iam.serviceAccountAdmin` on runtime SAs |
| `sa-db-migrate-<env>` | Terraform (`modules/accounts`) | `roles/cloudsql.client`; `roles/secretmanager.secretAccessor` on `db-password-<env>` and `system-admin-password-<env>` |
| `INFRA_SA_LISTING_API_*` | Manual bootstrap + Terraform/CI IAM | `roles/cloudsql.client`, `roles/secretmanager.secretAccessor` (`db-password-<env>`), `roles/telemetry.tracesWriter`, `roles/storage.objectCreator` (raw bucket), `roles/iam.serviceAccountTokenCreator` (self, for V4 signed URLs), `roles/pubsub.publisher` (email topic) |
| `INFRA_SA_BOOKING_API_*` | Manual bootstrap + Terraform/CI IAM | `roles/cloudsql.client`, `roles/secretmanager.secretAccessor` (`db-password-<env>`), `roles/telemetry.tracesWriter`, `roles/pubsub.publisher` (email topic), `roles/run.invoker` (self, for Cloud Scheduler sweeps) |
| `INFRA_SA_USER_API_*` | Manual bootstrap + Terraform/CI IAM | `roles/cloudsql.client`, `roles/secretmanager.secretAccessor` (`db-password-<env>`), `roles/telemetry.tracesWriter`, `roles/pubsub.publisher` (email topic) |
| `INFRA_SA_IMAGE_WORKER_*` | Manual bootstrap + Terraform/CI IAM | `roles/cloudsql.client`, `roles/secretmanager.secretAccessor` (`db-password-<env>`), `roles/telemetry.tracesWriter`, GCS raw/public bucket permissions, `roles/run.invoker` (for Pub/Sub push) |
| `INFRA_SA_EMAIL_WORKER_*` | Manual bootstrap + Terraform/CI IAM | `roles/cloudsql.client`, `roles/secretmanager.secretAccessor` (`db-password-<env>`), `roles/telemetry.tracesWriter`, `roles/run.invoker` (for Pub/Sub push) |
| `INFRA_SA_CALENDAR_JOB_*` | Manual bootstrap + Terraform/CI IAM | `roles/cloudsql.client`, `roles/secretmanager.secretAccessor` (`db-password-<env>`), `roles/telemetry.tracesWriter`, `roles/pubsub.publisher` (email topic), `roles/run.invoker` (on its own job for Cloud Scheduler) |
| `INFRA_SA_WEB_APP_*` | Manual bootstrap + Terraform/CI IAM | `roles/telemetry.tracesWriter`, `roles/run.invoker` on `listing_api`, `booking_api`, `user_api` (no DB secret access) |
