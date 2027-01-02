terraform {
  required_providers {
    google = {
      source  = "hashicorp/google"
      version = "6.13.0"
    }
  }
}

locals {
  common_labels = {
    environment = var.env_prefix == "prod" ? "prod" : "non-prod"
    tier        = var.env_prefix
  }
}

provider "google" {
  project        = var.base_project_id
  region         = var.region
  default_labels = local.common_labels
}

module "network" {
  source     = "./modules/network"
  env_prefix = var.env_prefix
  region     = var.region
}

module "db" {
  source                 = "./modules/db"
  env_prefix             = var.env_prefix
  region                 = var.region
  labels                 = local.common_labels
  db_instance_name       = var.db_instance_name
  db_name                = var.db_name
  db_app_user            = var.db_app_user
  db_version             = var.db_version
  db_edition             = var.db_edition
  db_tier                = var.db_tier
  db_availability_type   = var.db_availability_type
  db_disk_type           = var.db_disk_type
  db_disk_size           = var.db_disk_size
  db_disk_autoresize     = var.db_disk_autoresize
  db_deletion_protection = var.db_deletion_protection
  db_backup_enabled      = var.db_backup_enabled
  db_backup_time         = var.db_backup_time
  db_backup_location     = var.db_backup_location
  db_pitr_enabled        = var.db_pitr_enabled
  db_password            = var.db_password
  db_app_api_password    = var.db_app_api_password
  private_network        = var.db_private_network_name != null ? "projects/${var.base_project_id}/global/networks/${var.db_private_network_name}" : null
  db_ipv4_enabled        = var.db_ipv4_enabled
  db_flags               = var.db_flags
}

module "accounts" {
  source                          = "./modules/accounts"
  project                         = var.base_project_id
  env_prefix                      = var.env_prefix
  db_password_secret_id           = module.db.db_password_secret_id
  system_admin_password_secret_id = module.db.system_admin_password_secret_id
  runtime_service_account_ids     = var.runtime_service_account_ids
  portal_service_account_ids      = var.portal_service_account_ids
}
