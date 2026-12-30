#!/bin/bash
# Verify script for 72-domain-verified-by-an-update (#18787): a new domain is
# not verified, and the configuration can read the text of its TXT record.

set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/../../scripts/lib.sh"

print_header "Domain Verification"

validation_failed=0

DOMAIN_ID=$(get_output domain_id)
assert_equals "false" "$(get_output domain_is_verified)" "is_verified of a new domain" || validation_failed=1
assert_not_empty "$(get_output domain_verification_text)" "text of the TXT record" || validation_failed=1

RESPONSE=$(api_get_resource "/api/domain" "$DOMAIN_ID" '{"_id": true, "isVerified": true}')
assert_equals "false" "$(echo "$RESPONSE" | jq -r '.isVerified')" "isVerified in OneUptime" || validation_failed=1

if [ $validation_failed -eq 1 ]; then
    print_failed "Domain Verification"
fi

print_passed "Domain Verification"
