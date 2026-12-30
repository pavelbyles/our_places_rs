variable "env_prefix" {
  type        = string
  description = "Environment prefix (e.g., dev, prod)"
}

variable "region" {
  type        = string
  description = "GCP region for subnetwork"
}

resource "google_compute_network" "vpc_network" {
  name                    = "vpc-${var.env_prefix}"
  auto_create_subnetworks = false
}

# /20 provides 4,092 usable IPs to prevent Direct VPC Egress IP exhaustion
# across concurrent preview branches and rolling Cloud Run deployments.
resource "google_compute_subnetwork" "subnet_a" {
  name                     = "${var.env_prefix}-subnet-a"
  ip_cidr_range            = "10.0.0.0/20"
  region                   = var.region
  network                  = google_compute_network.vpc_network.id
  private_ip_google_access = true

  log_config {
    aggregation_interval = "INTERVAL_10_MIN"
    flow_sampling        = 0.5
    metadata             = "INCLUDE_ALL_METADATA"
  }
}

# Non-overlapping /16 range reserved for Cloud SQL Private Services Access peering.
resource "google_compute_global_address" "private_ip_range" {
  name          = "${var.env_prefix}-private-ip-range"
  purpose       = "VPC_PEERING"
  address_type  = "INTERNAL"
  prefix_length = 16
  address       = "10.10.0.0"
  network       = google_compute_network.vpc_network.id
}

resource "google_service_networking_connection" "service_networking" {
  network                 = google_compute_network.vpc_network.id
  service                 = "servicenetworking.googleapis.com"
  reserved_peering_ranges = [google_compute_global_address.private_ip_range.name]
}
