variable "base_project_id" {
  type        = string
  description = "Base GCP Project ID"
}

variable "project_name" {
  type        = string
  description = "The cancnonical name of the project (not the project id)"
  default     = "ourplaces"
}

variable "env_prefix" {
  type        = string
  description = "Environment Prefix (dev, uat, prod)"
}

variable "region" {
  type        = string
  description = "GCP Region"
}

variable "image_tag" {
  type        = string
  default     = ""
  description = "Docker Image Tag (unused by root module)"
}

variable "db_instance_name" {
  type        = string
  description = "Cloud SQL instance name (e.g., our-places-db-dev, our-places-db-prod)"
}

variable "db_name" {
  type        = string
  description = "PostgreSQL database name"
}

variable "db_app_user" {
  type        = string
  description = "PostgreSQL application user name"
}

variable "db_version" {
  type        = string
  default     = "POSTGRES_18"
  description = "Cloud SQL PostgreSQL major version"
}

variable "db_edition" {
  type = string
}

variable "db_tier" {
  type = string
}

variable "db_availability_type" {
  type = string
}

variable "db_disk_size" {
  type = number
}

variable "db_disk_autoresize" {
  type = bool
}

variable "db_disk_type" {
  type        = string
  description = "PD_SSD or PD_HDD"
}

variable "db_deletion_protection" {
  type        = bool
  default     = true
  description = "Whether Cloud SQL deletion protection is enabled"
}

variable "db_backup_enabled" {
  type        = bool
  default     = true
  description = "Whether automated backups are enabled"
}

variable "db_backup_time" {
  type = string
}

variable "db_backup_location" {
  type    = string
  default = null
}

variable "db_pitr_enabled" {
  type        = bool
  default     = false
  description = "Whether point-in-time recovery is enabled"
}

variable "db_password" {
  type      = string
  sensitive = true
}

variable "db_app_api_password" {
  type      = string
  sensitive = true
}

variable "db_ipv4_enabled" {
  type        = bool
  default     = true
  description = "Whether Cloud SQL exposes a public IPv4 address"
}

variable "db_private_network_name" {
  type        = string
  default     = null
  description = "Optional VPC network name for Cloud SQL Private IP (e.g., default, or null for public-only)"
}

variable "db_flags" {
  type        = map(string)
  default     = {}
  description = "PostgreSQL database flags (e.g., cloudsql.iam_authentication, max_connections)"
}

variable "runtime_service_account_ids" {
  type        = list(string)
  default     = []
  description = "Existing DB-accessing runtime service account IDs (APIs, workers, calendar job) granted roles/secretmanager.secretAccessor on db-password-<env> and roles/telemetry.tracesWriter."
}

variable "portal_service_account_ids" {
  type        = list(string)
  default     = []
  description = "Existing portal runtime service account IDs (e.g., web_ui_guest / web_ui_admin) granted roles/telemetry.tracesWriter without DB secret access."
}
