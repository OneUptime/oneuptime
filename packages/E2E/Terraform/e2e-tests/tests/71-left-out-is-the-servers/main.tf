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

# Test: OneUptime fills in what a configuration leaves out (#16938, #18710)
#
# A rule made without a number goes to the end of its list, and a public note
# made without should_status_page_subscribers_be_notified_on_note_created
# follows its incident. The API spec once gave both columns a default, which
# the provider writes into every create: each rule went to place 1 of its
# list, and a note on an incident declared quietly was mailed to everybody
# subscribed to the status page. A network device without a name is named after
# its hostname, and an escalation rule after its level.
#
# Each rule waits for the one before it, so the order they are made in is
# known. verify.sh reads their numbers and the note back from the API, and the
# runner's drift gate checks that the next plan is empty.

resource "oneuptime_alert_grouping_rule" "first" {
  name       = "terraform-e2e-left-out-first"
  is_enabled = false
}

resource "oneuptime_alert_grouping_rule" "second" {
  name       = "terraform-e2e-left-out-second"
  is_enabled = false
  depends_on = [oneuptime_alert_grouping_rule.first]
}

resource "oneuptime_alert_grouping_rule" "third" {
  name       = "terraform-e2e-left-out-third"
  is_enabled = false
  depends_on = [oneuptime_alert_grouping_rule.second]
}

resource "oneuptime_incident_sla_rule" "first" {
  name       = "terraform-e2e-left-out-first"
  is_enabled = false
}

resource "oneuptime_incident_sla_rule" "second" {
  name       = "terraform-e2e-left-out-second"
  is_enabled = false
  depends_on = [oneuptime_incident_sla_rule.first]
}

resource "oneuptime_incident_sla_rule" "third" {
  name       = "terraform-e2e-left-out-third"
  is_enabled = false
  depends_on = [oneuptime_incident_sla_rule.second]
}

resource "oneuptime_incident_severity" "severity" {
  name        = "terraform-e2e-left-out"
  description = "Severity of the incident declared quietly"
  color       = "#e74c3c"
}

resource "oneuptime_incident" "quiet" {
  title                                                          = "terraform-e2e-left-out"
  description                                                    = "Declared without telling anybody"
  incident_severity_id                                           = oneuptime_incident_severity.severity.id
  should_status_page_subscribers_be_notified_on_incident_created = false
}

resource "oneuptime_incident_public_note" "note" {
  incident_id = oneuptime_incident.quiet.id
  note        = "A note that says nothing about who is told."
}

resource "oneuptime_network_device" "switch" {
  hostname = "terraform-e2e-left-out.example.com"
}

resource "oneuptime_on_call_policy" "policy" {
  name        = "terraform-e2e-left-out"
  description = "On-call policy whose level has no name of its own"
}

resource "oneuptime_escalation_rule" "level" {
  on_call_duty_policy_id    = oneuptime_on_call_policy.policy.id
  escalate_after_in_minutes = 5
}

output "lists" {
  description = "The rules of each list, in the order they were made"
  value = [
    {
      label    = "alert grouping rules"
      endpoint = "/api/alert-grouping-rule"
      field    = "priority"
      ids = [
        oneuptime_alert_grouping_rule.first.id,
        oneuptime_alert_grouping_rule.second.id,
        oneuptime_alert_grouping_rule.third.id,
      ]
    },
    {
      label    = "incident SLA rules"
      endpoint = "/api/incident-sla-rule"
      field    = "order"
      ids = [
        oneuptime_incident_sla_rule.first.id,
        oneuptime_incident_sla_rule.second.id,
        oneuptime_incident_sla_rule.third.id,
      ]
    },
  ]
}

output "note_id" {
  description = "ID of the public note"
  value       = oneuptime_incident_public_note.note.id
}

# The names of these outputs map to the API routes, so that the runner sees the
# records deleted too.
output "network_device_id" {
  description = "ID of the network device"
  value       = oneuptime_network_device.switch.id
}

output "on_call_duty_policy_escalation_rule_id" {
  description = "ID of the escalation rule"
  value       = oneuptime_escalation_rule.level.id
}
