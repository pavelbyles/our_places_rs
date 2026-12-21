output "network_id" {
  description = "Self-link/ID of the environment VPC network"
  value       = google_compute_network.vpc_network.id
}

output "network_name" {
  description = "Name of the environment VPC network"
  value       = google_compute_network.vpc_network.name
}

output "subnet_name" {
  description = "Name of the Direct VPC Egress subnetwork"
  value       = google_compute_subnetwork.subnet_a.name
}

output "service_networking_connection_id" {
  description = "ID of the Private Services Access peering connection for ordering dependencies"
  value       = google_service_networking_connection.service_networking.id
}
