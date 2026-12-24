#!/bin/bash
# Verify script for 73-texts-in-another-spelling (#18815): what OneUptime keeps
# of each text that main.tf writes.

set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/../../scripts/lib.sh"

TEST_NAME="Texts In Another Spelling Verification"

print_header "$TEST_NAME"

validation_failed=0

# check <endpoint> <id> <field> <what OneUptime keeps>
check() {
    local response
    response=$(api_get_resource "$1" "$2" "{\"_id\": true, \"$3\": true}")
    validate_field "$response" "$3" "$4" || validation_failed=1
}

check /api/openstack-cloud "$(get_output openstack_cloud_id)" authUrl "https://keystone.example.com:5000"
check /api/vmware-vcenter "$(get_output vmware_vcenter_id)" vcenterUrl "https://vcenter.example.com"
check /api/service "$(get_output service_id)" runbookUrl "https://runbooks.example.com/"
check /api/service-ai-note "$(get_output service_ai_note_id)" note $'Restart the worker before the API.\nThen wait for its first job.'
check /api/status-page-domain "$(get_output status_page_domain_id)" subdomain ""
check /api/status-page-header-link "$(get_output status_page_header_link_id)" link "https://www.example.com/"
check /api/status-page-subscriber "$(get_output status_page_subscriber_id)" subscriberEmail "terraform-e2e-spelling@example.com"

if [ $validation_failed -eq 1 ]; then
    print_failed "$TEST_NAME"
fi

print_passed "$TEST_NAME"
