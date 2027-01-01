variable "project" {
  type = string
}

variable "env_prefix" {
  type        = string
  description = "Environment prefix (e.g., dev, prod)"
}

variable "db_password_secret_id" {
  type        = string
  description = "Secret Manager secret ID for the Cloud SQL application password"
}

variable "system_admin_password_secret_id" {
  type        = string
  description = "Secret Manager secret ID for the bootstrap system admin password"
}

variable "runtime_service_account_ids" {
  type        = list(string)
  description = "Existing DB-accessing runtime service account IDs (without @project.iam.gserviceaccount.com) granted access to db-password-<env> and roles/telemetry.tracesWriter"
}

variable "portal_service_account_ids" {
  type        = list(string)
  default     = []
  description = "Existing portal runtime service account IDs (without @project.iam.gserviceaccount.com) granted roles/telemetry.tracesWriter without DB secret access"
}

resource "google_service_account" "service_account_build" {
  account_id   = "sa-build-deploy-${var.env_prefix}"
  display_name = "Service account - Build and Deploy (${var.env_prefix})"
  description  = "Service account to build and deploy OurPlaces.io app (${var.env_prefix})"
}

resource "google_project_iam_member" "cloud_run_admin_to_service_account_build" {
  project = var.project
  role    = "roles/run.admin"
  member  = "serviceAccount:${google_service_account.service_account_build.email}"
}

resource "google_project_iam_member" "storage_admin_to_service_account_build" {
  project = var.project
  role    = "roles/storage.admin"
  member  = "serviceAccount:${google_service_account.service_account_build.email}"
}

resource "google_project_iam_member" "artifact_registry_writer_to_service_account_build" {
  project = var.project
  role    = "roles/artifactregistry.writer"
  member  = "serviceAccount:${google_service_account.service_account_build.email}"
}

resource "google_project_iam_member" "pubsub_admin_to_service_account_build" {
  project = var.project
  role    = "roles/pubsub.admin"
  member  = "serviceAccount:${google_service_account.service_account_build.email}"
}

resource "google_project_iam_member" "cloud_scheduler_admin_to_service_account_build" {
  project = var.project
  role    = "roles/cloudscheduler.admin"
  member  = "serviceAccount:${google_service_account.service_account_build.email}"
}

# Minimal read-only project metadata access (e.g. `gcloud projects describe` for projectNumber).
resource "google_project_iam_member" "browser_to_service_account_build" {
  project = var.project
  role    = "roles/browser"
  member  = "serviceAccount:${google_service_account.service_account_build.email}"
}

# Required by `gcloud storage buckets notifications` (sends X-Goog-User-Project billing/quota header).
resource "google_project_iam_member" "service_usage_consumer_to_service_account_build" {
  project = var.project
  role    = "roles/serviceusage.serviceUsageConsumer"
  member  = "serviceAccount:${google_service_account.service_account_build.email}"
}

# Dedicated service account for the db-migrate Cloud Run Job.
resource "google_service_account" "db_migrate" {
  account_id   = "sa-db-migrate-${var.env_prefix}"
  display_name = "Database migration job (${var.env_prefix})"
  description  = "Least-privilege service account for the db-migrate Cloud Run Job"
}

resource "google_project_iam_member" "db_migrate_cloudsql_client" {
  project = var.project
  role    = "roles/cloudsql.client"
  member  = "serviceAccount:${google_service_account.db_migrate.email}"
}

resource "google_service_account_iam_member" "build_deploy_uses_db_migrate" {
  service_account_id = google_service_account.db_migrate.name
  role               = "roles/iam.serviceAccountUser"
  member             = "serviceAccount:${google_service_account.service_account_build.email}"
}

resource "google_secret_manager_secret_iam_member" "db_migrate_db_password" {
  project   = var.project
  secret_id = var.db_password_secret_id
  role      = "roles/secretmanager.secretAccessor"
  member    = "serviceAccount:${google_service_account.db_migrate.email}"
}

# SYSTEM_ADMIN_PASSWORD is scoped exclusively to sa-db-migrate (never mounted on runtime APIs).
resource "google_secret_manager_secret_iam_member" "db_migrate_system_admin_password" {
  project   = var.project
  secret_id = var.system_admin_password_secret_id
  role      = "roles/secretmanager.secretAccessor"
  member    = "serviceAccount:${google_service_account.db_migrate.email}"
}

# Existing runtime service accounts (created out-of-band per docs/ENVIRONMENT.md).
data "google_service_account" "runtime" {
  for_each   = toset(var.runtime_service_account_ids)
  project    = var.project
  account_id = each.value
}

resource "google_secret_manager_secret_iam_member" "runtime_db_password" {
  for_each  = toset(var.runtime_service_account_ids)
  project   = var.project
  secret_id = var.db_password_secret_id
  role      = "roles/secretmanager.secretAccessor"
  member    = "serviceAccount:${data.google_service_account.runtime[each.key].email}"
}

data "google_service_account" "portal" {
  for_each   = toset(var.portal_service_account_ids)
  project    = var.project
  account_id = each.value
}

locals {
  workload_sa_emails = merge(
    { for k in var.runtime_service_account_ids : k => data.google_service_account.runtime[k].email },
    { for k in var.portal_service_account_ids : k => data.google_service_account.portal[k].email },
  )
  workload_sa_names = merge(
    { for k in var.runtime_service_account_ids : k => data.google_service_account.runtime[k].name },
    { for k in var.portal_service_account_ids : k => data.google_service_account.portal[k].name },
  )
}

# Cloud Trace OTLP export (telemetry.googleapis.com) requires roles/telemetry.tracesWriter
# on every runtime service account running with TRACE_EXPORTER=gcp.
resource "google_project_iam_member" "telemetry_traces_writer" {
  for_each = local.workload_sa_emails
  project  = var.project
  role     = "roles/telemetry.tracesWriter"
  member   = "serviceAccount:${each.value}"
}

# Allow this environment's build/deploy SA to deploy Cloud Run services/jobs running as
# this environment's runtime and portal service accounts (and never the other environment's).
resource "google_service_account_iam_member" "build_deploy_uses_workload_sas" {
  for_each           = local.workload_sa_names
  service_account_id = each.value
  role               = "roles/iam.serviceAccountUser"
  member             = "serviceAccount:${google_service_account.service_account_build.email}"
}

# Allow CI/CD to set SA-level IAM bindings (e.g. iam.serviceAccountTokenCreator on listing/email SAs)
# scoped strictly to this environment's runtime service accounts.
resource "google_service_account_iam_member" "build_deploy_manages_runtime_sa_iam" {
  for_each           = toset(var.runtime_service_account_ids)
  service_account_id = data.google_service_account.runtime[each.key].name
  role               = "roles/iam.serviceAccountAdmin"
  member             = "serviceAccount:${google_service_account.service_account_build.email}"
}
