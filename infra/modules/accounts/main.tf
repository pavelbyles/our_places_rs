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
  account_id   = "sa-build-deploy"
  display_name = "Service account - Build and Deploy"
  description  = "Service account to build and deploy OurPlaces.io app"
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
  for_each  = data.google_service_account.runtime
  project   = var.project
  secret_id = var.db_password_secret_id
  role      = "roles/secretmanager.secretAccessor"
  member    = "serviceAccount:${each.value.email}"
}

data "google_service_account" "portal" {
  for_each   = toset(var.portal_service_account_ids)
  project    = var.project
  account_id = each.value
}

# Cloud Trace OTLP export (telemetry.googleapis.com) requires roles/telemetry.tracesWriter
# on every runtime service account running with TRACE_EXPORTER=gcp.
resource "google_project_iam_member" "telemetry_traces_writer" {
  for_each = merge(data.google_service_account.runtime, data.google_service_account.portal)
  project  = var.project
  role     = "roles/telemetry.tracesWriter"
  member   = "serviceAccount:${each.value.email}"
}
