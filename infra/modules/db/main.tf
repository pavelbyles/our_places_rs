resource "google_sql_database" "ourplaces_db" {
  name     = var.db_name
  instance = google_sql_database_instance.ourplaces_db_instance.name
}

resource "google_sql_database_instance" "ourplaces_db_instance" {
  name                = var.db_instance_name
  database_version    = var.db_version
  region              = var.region
  root_password       = var.db_password
  deletion_protection = var.db_deletion_protection

  settings {
    tier                        = var.db_tier
    edition                     = var.db_edition
    availability_type           = var.db_availability_type
    disk_type                   = var.db_disk_type
    disk_size                   = var.db_disk_size
    disk_autoresize             = var.db_disk_autoresize
    deletion_protection_enabled = var.db_deletion_protection
    user_labels                 = var.labels

    backup_configuration {
      enabled                        = var.db_backup_enabled
      start_time                     = var.db_backup_time
      location                       = var.db_backup_location
      point_in_time_recovery_enabled = var.db_pitr_enabled
    }

    ip_configuration {
      private_network = var.private_network
      ipv4_enabled    = var.db_ipv4_enabled
      ssl_mode        = "ENCRYPTED_ONLY"
    }

    dynamic "database_flags" {
      for_each = var.db_flags
      content {
        name  = database_flags.key
        value = database_flags.value
      }
    }
  }

  lifecycle {
    ignore_changes = [
      root_password,
      settings[0].ip_configuration[0].authorized_networks,
    ]
  }
}

resource "google_sql_user" "users" {
  name     = var.db_app_user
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
  labels    = var.labels

  replication {
    auto {}
  }
}

resource "google_secret_manager_secret" "system_admin_password" {
  secret_id = "system-admin-password-${var.env_prefix}"
  labels    = var.labels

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
