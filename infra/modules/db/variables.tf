variable "env_prefix" {
  type = string
}

variable "region" {
  type = string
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

variable "private_network" {
  type        = string
  default     = null
  description = "Optional VPC network ID for Cloud SQL Private IP"
}

variable "db_ipv4_enabled" {
  type        = bool
  default     = true
  description = "Whether Cloud SQL exposes a public IPv4 address"
}

variable "db_flags" {
  type        = map(string)
  default     = {}
  description = "PostgreSQL database flags (e.g., cloudsql.iam_authentication, max_connections)"
}

variable "labels" {
  type        = map(string)
  default     = {}
  description = "GCP resource labels applied for cost attribution (e.g., environment, tier)"
}
