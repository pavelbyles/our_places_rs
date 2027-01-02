# Non-secret Terraform variables for the dev environment.
# Secrets (base_project_id, db_password, db_app_api_password) and service account
# IDs (runtime_service_account_ids, portal_service_account_ids) are injected via
# TF_VAR_* in .github/workflows/terraform.yml.
#
# Verify these match your existing Cloud SQL instance before running apply.

env_prefix              = "dev"
region                  = "us-central1"
project_name            = "ourplaces"
db_instance_name        = "our-places-db-dev"
db_name                 = "our-places"
db_app_user             = "api_usr"
db_version              = "POSTGRES_18"
db_edition              = "ENTERPRISE"
db_tier                 = "db-f1-micro"
db_availability_type    = "ZONAL"
db_disk_size            = 10
db_disk_autoresize      = false
db_disk_type            = "PD_HDD"
db_deletion_protection  = false
db_backup_enabled       = false
db_backup_time          = "16:00"
db_backup_location      = null
db_pitr_enabled         = false
db_ipv4_enabled         = true
db_private_network_name = null
db_flags                = {}
