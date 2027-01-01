# Non-secret Terraform variables for the prod environment.
# Secrets (base_project_id, db_password, db_app_api_password) and service account
# IDs (runtime_service_account_ids, portal_service_account_ids) are injected via
# TF_VAR_* in .github/workflows/terraform.yml.
#
# Verify these match your existing Cloud SQL instance before running apply.

env_prefix           = "prod"
region               = "us-central1"
project_name         = "ourplaces"
db_edition           = "ENTERPRISE"
db_tier              = "db-custom-1-3840"
db_availability_type = "REGIONAL"
db_disk_size         = 20
db_disk_autoresize   = true
db_disk_type         = "PD_SSD"
db_backup_time       = "03:00"
db_backup_location   = "us"
db_ipv4_enabled      = false
