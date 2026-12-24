#!/bin/bash
# Post-update verify script for 72-domain-verified-by-an-update (#18787).
#
# update.tf set is_verified = true on the domain that existed and added the
# status page's domain. The plan used to show no change for the domain, so it
# stayed unverified and OneUptime refused the status page's domain.

set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/../../scripts/lib.sh"

print_header "Domain Verification (after update)"

validation_failed=0

DOMAIN_ID=$(get_output domain_id)
assert_equals "true" "$(get_output domain_is_verified)" "is_verified after the update" || validation_failed=1
assert_not_empty "$(get_output status_page_address)" "address of the status page" || validation_failed=1

RESPONSE=$(api_get_resource "/api/domain" "$DOMAIN_ID" '{"_id": true, "isVerified": true}')
assert_equals "true" "$(echo "$RESPONSE" | jq -r '.isVerified')" "isVerified in OneUptime" || validation_failed=1

if [ $validation_failed -eq 1 ]; then
    print_failed "Domain Verification (after update)"
fi

print_passed "Domain Verification (after update)"
