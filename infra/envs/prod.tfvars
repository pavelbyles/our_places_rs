# Non-secret Terraform variables for the prod environment.
# Secrets (base_project_id, db_password, db_app_api_password) and service account
# IDs (runtime_service_account_ids, portal_service_account_ids) are injected via
# TF_VAR_* in .github/workflows/terraform.yml.
#
# Verify these match your existing Cloud SQL instance before running apply.

env_prefix              = "prod"
region                  = "us-central1"
project_name            = "ourplaces"
db_instance_name        = "our-places-db-prod"
db_name                 = "our-places-prod"
db_app_user             = "api_usr_prod"
db_version              = "POSTGRES_18"
db_edition              = "ENTERPRISE"
db_tier                 = "db-custom-1-3840"
db_availability_type    = "ZONAL"
db_disk_size            = 10
db_disk_autoresize      = true
db_disk_type            = "PD_HDD"
db_deletion_protection  = true
db_backup_enabled       = true
db_backup_time          = "07:00"
db_backup_location      = "us"
db_pitr_enabled         = true
db_ipv4_enabled         = true
db_private_network_name = "default"
db_flags = {
  "cloudsql.iam_authentication" = "on"
}
