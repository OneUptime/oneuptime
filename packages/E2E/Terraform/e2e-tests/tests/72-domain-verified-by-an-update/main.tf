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

# The first step of a custom domain: the domain, not verified yet, and the
# text of the TXT record that proves it is yours.
resource "oneuptime_domain" "test" {
  domain = "verified-later-${random_id.suffix.hex}.example.com"
}

output "domain_id" {
  value       = oneuptime_domain.test.id
  description = "ID of the domain"
}

output "domain_is_verified" {
  value       = oneuptime_domain.test.is_verified
  description = "Whether the domain is verified"
}

output "domain_verification_text" {
  value       = oneuptime_domain.test.domain_verification_text
  description = "The text of the domain's TXT record"
}
