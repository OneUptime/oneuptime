# Update-phase config: the runner copies this over main.tf after the initial
# apply + drift gate. Changed vs main.tf: another link, address of the cloud
# and note, each written as before, and the runbook's address in OneUptime's
# spelling, which is no change.
terraform {
  required_providers {
    oneuptime = {
      source  = "oneuptime/oneuptime"
      version = "1.0.0"
    }
  }
}

provider "oneuptime" {
  oneuptime_url = var.oneuptime_url
  api_key       = var.api_key
}

resource "oneuptime_openstack_cloud" "cloud" {
  name     = "terraform-e2e-spelling-cloud"
  auth_url = "https://keystone-2.example.com:5000/v3/"
}

resource "oneuptime_vcenter" "vcenter" {
  name        = "terraform-e2e-spelling-vcenter"
  vcenter_url = "https://vcenter.example.com/ui"
}

resource "oneuptime_service" "service" {
  name        = "terraform-e2e-spelling-service"
  runbook_url = "https://runbooks.example.com/"
}

resource "oneuptime_service_ai_note" "note" {
  service_id = oneuptime_service.service.id
  note       = <<-EOT
    Restart the API before the worker.
  EOT
}

resource "oneuptime_domain" "domain" {
  domain      = "terraform-e2e-spelling.example.com"
  is_verified = true
}

resource "oneuptime_status_page" "page" {
  name                     = "terraform-e2e-spelling-page"
  is_public_status_page    = false
  enable_email_subscribers = true
}

resource "oneuptime_status_page_domain" "root" {
  domain_id      = oneuptime_domain.domain.id
  status_page_id = oneuptime_status_page.page.id
  subdomain      = "@"
}

resource "oneuptime_status_page_header_link" "home" {
  status_page_id = oneuptime_status_page.page.id
  title          = "Home"
  link           = "https://status.example.com"
}

resource "oneuptime_status_page_subscriber" "subscriber" {
  status_page_id                   = oneuptime_status_page.page.id
  subscriber_email                 = "Terraform-E2E-Spelling@Example.com"
  send_you_have_subscribed_message = false
}

output "openstack_cloud_id" {
  value = oneuptime_openstack_cloud.cloud.id
}

output "vmware_vcenter_id" {
  value = oneuptime_vcenter.vcenter.id
}

output "service_id" {
  value = oneuptime_service.service.id
}

output "service_ai_note_id" {
  value = oneuptime_service_ai_note.note.id
}

output "status_page_domain_id" {
  value = oneuptime_status_page_domain.root.id
}

output "status_page_header_link_id" {
  value = oneuptime_status_page_header_link.home.id
}

output "status_page_subscriber_id" {
  value = oneuptime_status_page_subscriber.subscriber.id
}
