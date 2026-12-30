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
  description = "SSD or HDD"
}

variable "db_backup_time" {
  type = string
}

variable "db_backup_location" {
  type = string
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
  default     = false
  description = "Enable Cloud SQL public IPv4 only during Step A/B Private IP cutover, then set false."
}

variable "db_max_connections" {
  type        = string
  default     = null
  description = "Optional explicit PostgreSQL max_connections database flag override."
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
