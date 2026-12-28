terraform {
  required_providers {
    oneuptime = {
      source  = "oneuptime/oneuptime"
      version = "1.0.0"
    }
    random = {
      source  = "hashicorp/random"
      version = "~> 3.0"
    }
  }
}

provider "oneuptime" {
  oneuptime_url = var.oneuptime_url
  api_key       = var.api_key
}

resource "random_id" "suffix" {
  byte_length = 4
}

# The second step: the domain is verified, and the status page answers on it.
# A name under example.com needs no TXT record.
resource "oneuptime_domain" "test" {
  domain      = "verified-later-${random_id.suffix.hex}.example.com"
  is_verified = true
}

resource "oneuptime_status_page" "test" {
  name                     = "TF Domain Verified Later ${random_id.suffix.hex}"
  description              = "Status page created by Terraform E2E tests"
  page_title               = "Terraform Test Status"
  page_description         = "This is a test status page"
  is_public_status_page    = false
  enable_email_subscribers = false
  enable_sms_subscribers   = false
}

# OneUptime takes it only when the domain is verified.
resource "oneuptime_status_page_domain" "test" {
  domain_id      = oneuptime_domain.test.id
  status_page_id = oneuptime_status_page.test.id
  subdomain      = "status"
}

output "domain_id" {
  value       = oneuptime_domain.test.id
  description = "ID of the domain"
}

output "domain_is_verified" {
  value       = oneuptime_domain.test.is_verified
  description = "Whether the domain is verified"
}

output "status_page_address" {
  value       = oneuptime_status_page_domain.test.full_domain
  description = "The address of the status page"
}
