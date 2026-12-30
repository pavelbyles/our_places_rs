variable "env_prefix" {
  type = string
}

variable "region" {
  type = string
}

variable "project_name" {
  type = string
}

variable "private_network" {
  type        = string
  description = "VPC network ID for Cloud SQL Private IP"
}

variable "service_networking_connection_id" {
  type        = string
  description = "Private Services Access peering connection ID (ensures peering exists before DB Private IP)"
}

variable "db_ipv4_enabled" {
  type        = bool
  default     = false
  description = "Whether Cloud SQL exposes a public IPv4 address. Set true only during Step A/B Private IP cutover, then false."
}

variable "db_max_connections" {
  type        = string
  default     = null
  description = "Optional explicit PostgreSQL max_connections database flag override"
}

resource "google_sql_database" "ourplaces_db" {
  name     = "${var.project_name}-db-${var.env_prefix}"
  instance = google_sql_database_instance.ourplaces_db_instance.name
}

resource "google_sql_database_instance" "ourplaces_db_instance" {
  name             = "${var.project_name}-${var.env_prefix}"
  database_version = "POSTGRES_17"
  region           = var.region
  root_password    = var.db_password

  settings {
    tier              = var.db_tier
    edition           = var.db_edition
    availability_type = var.db_availability_type
    disk_type         = var.db_disk_type
    disk_size         = var.db_disk_size
    disk_autoresize   = var.db_disk_autoresize

    backup_configuration {
      start_time = var.db_backup_time
      location   = var.db_backup_location
    }

    ip_configuration {
      private_network = var.private_network
      ipv4_enabled    = var.db_ipv4_enabled
      ssl_mode        = "ENCRYPTED_ONLY"
    }

    dynamic "database_flags" {
      for_each = var.db_max_connections != null ? [var.db_max_connections] : []
      content {
        name  = "max_connections"
        value = database_flags.value
      }
    }
  }

  lifecycle {
    ignore_changes = [root_password]
    precondition {
      condition     = length(var.service_networking_connection_id) > 0
      error_message = "Private Services Access peering must be established before enabling Cloud SQL Private IP."
    }
  }
}

resource "google_sql_user" "users" {
  name     = "api_usr"
  instance = google_sql_database_instance.ourplaces_db_instance.name
  password = var.db_app_api_password

  lifecycle {
    ignore_changes = [password]
  }
}

# Secret Manager shells only — secret version values are populated out-of-band
# (never stored in Terraform state or Git).
resource "google_secret_manager_secret" "db_password" {
  secret_id = "db-password-${var.env_prefix}"

  replication {
    auto {}
  }
}

resource "google_secret_manager_secret" "system_admin_password" {
  secret_id = "system-admin-password-${var.env_prefix}"

  replication {
    auto {}
  }
}

output "db_password_secret_id" {
  description = "Secret Manager secret ID for the Cloud SQL application password"
  value       = google_secret_manager_secret.db_password.secret_id
}

output "system_admin_password_secret_id" {
  description = "Secret Manager secret ID for the bootstrap system admin password"
  value       = google_secret_manager_secret.system_admin_password.secret_id
}
