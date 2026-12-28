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

# Test: texts that OneUptime keeps in another spelling (#18815)
#
# Each text below is written the way people write it, and kept by OneUptime in
# a spelling of its own (verify.sh says which). The apply holds, the next plan
# is empty, and so is the plan after an import: the runner checks all three.

resource "oneuptime_openstack_cloud" "cloud" {
  name     = "terraform-e2e-spelling-cloud"
  auth_url = "https://keystone.example.com:5000/v3"
}

resource "oneuptime_vcenter" "vcenter" {
  name        = "terraform-e2e-spelling-vcenter"
  vcenter_url = "https://vcenter.example.com/ui"
}

resource "oneuptime_service" "service" {
  name        = "terraform-e2e-spelling-service"
  runbook_url = "https://runbooks.example.com"
}

resource "oneuptime_service_ai_note" "note" {
  service_id = oneuptime_service.service.id
  note       = <<-EOT
    Restart the worker before the API.
    Then wait for its first job.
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
  link           = "https://www.example.com"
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
