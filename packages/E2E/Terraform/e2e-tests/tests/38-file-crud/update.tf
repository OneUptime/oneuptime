# Update-phase config: the runner copies this over main.tf after the initial
# apply + drift gate. Changed vs main.tf: the logo is another image under
# another name, and nothing of the favicon. OneUptime has no update for a file,
# so the logo is replaced (#18883).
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

resource "oneuptime_file" "logo" {
  name      = "tf-e2e-logo-2"
  file_type = "image/gif"
  # A transparent 1x1 GIF pixel encoded as base64
  file = "R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7"
}

resource "oneuptime_file" "favicon" {
  name      = "tf-e2e-favicon"
  file_type = "image/png"
  # Same small 1x1 PNG pixel
  file = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg=="
}

output "logo_id" {
  value       = oneuptime_file.logo.id
  description = "ID of the created logo file"
}

output "logo_name" {
  value       = oneuptime_file.logo.name
  description = "Name of the created logo file"
}

output "logo_file_type" {
  value       = oneuptime_file.logo.file_type
  description = "File type of the created logo file"
}

output "logo_is_public" {
  value       = oneuptime_file.logo.is_public
  description = "Whether OneUptime made the uploaded logo public (uploads start private)"
}

output "favicon_id" {
  value       = oneuptime_file.favicon.id
  description = "ID of the created favicon file"
}

output "favicon_name" {
  value       = oneuptime_file.favicon.name
  description = "Name of the created favicon file"
}
