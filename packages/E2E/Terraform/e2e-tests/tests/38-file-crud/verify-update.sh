#!/bin/bash
# Post-update verify script for 38-file-crud (#18883): OneUptime has no update
# for a file, so another image is another file. The one that did not change
# stays. terraform.tfstate.backup is the state before the update.

set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/../../scripts/lib.sh"

TEST_NAME="File Replacement Verification"

print_header "$TEST_NAME"

id_before() {
    jq -r --arg name "$1" '.resources[] | select(.type == "oneuptime_file" and .name == $name) | .instances[0].attributes.id' terraform.tfstate.backup
}

validation_failed=0

LOGO_BEFORE=$(id_before logo)
assert_not_empty "$LOGO_BEFORE" "Logo ID before the update" || validation_failed=1
assert_not_empty "$(get_output logo_id)" "Logo ID" || validation_failed=1
if [ "$(get_output logo_id)" = "$LOGO_BEFORE" ]; then
    echo "    ✗ FAILED: the logo is the file it was before the update"
    validation_failed=1
fi
assert_equals "tf-e2e-logo-2" "$(get_output logo_name)" "Logo name" || validation_failed=1
assert_equals "image/gif" "$(get_output logo_file_type)" "Logo file_type" || validation_failed=1
assert_equals "$(id_before favicon)" "$(get_output favicon_id)" "Favicon ID" || validation_failed=1

if [ $validation_failed -eq 1 ]; then
    print_failed "$TEST_NAME"
fi

print_passed "$TEST_NAME"
