#!/bin/bash
# Verify script for 71-left-out-is-the-servers (#16938, #18710): rules made
# without a number are numbered one after another, a public note that says
# nothing about its status page subscribers does not tell them of an incident
# that was declared quietly, and a network device and an escalation rule
# without a name are named after the hostname and the level.

set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/../../scripts/lib.sh"

TEST_NAME="Left Out Is The Server's Verification"

print_header "$TEST_NAME"

LISTS=$(terraform output -json lists 2>/dev/null || echo "[]")
COUNT=$(echo "$LISTS" | jq 'length')

if [ "$COUNT" -eq 0 ]; then
    echo "    ✗ FAILED: no lists in the lists output"
    print_failed "$TEST_NAME"
fi

validation_failed=0

for index in $(seq 0 $((COUNT - 1))); do
    label=$(echo "$LISTS" | jq -r ".[$index].label")
    endpoint=$(echo "$LISTS" | jq -r ".[$index].endpoint")
    field=$(echo "$LISTS" | jq -r ".[$index].field")

    expected=""
    for id in $(echo "$LISTS" | jq -r ".[$index].ids[]"); do
        response=$(api_get_resource "$endpoint" "$id" "{\"_id\": true, \"${field}\": true}")
        number=$(echo "$response" | jq -r ".${field} // empty")
        assert_not_empty "$number" "$label: $field of $id" || {
            validation_failed=1
            continue
        }

        # The first may stand after rules the project had before.
        assert_equals "${expected:-$number}" "$number" "$label: $field of $id" || validation_failed=1
        expected=$((number + 1))
    done
done

NOTE_ID=$(get_output note_id)
assert_not_empty "$NOTE_ID" "note_id" || validation_failed=1

NOTIFIED="shouldStatusPageSubscribersBeNotifiedOnNoteCreated"
response=$(api_get_resource "/api/incident-public-note" "$NOTE_ID" "{\"_id\": true, \"${NOTIFIED}\": true}")
validate_field "$response" "$NOTIFIED" "false" || validation_failed=1

DEVICE_ID=$(get_output network_device_id)
assert_not_empty "$DEVICE_ID" "network_device_id" || validation_failed=1
response=$(api_get_resource "/api/network-device" "$DEVICE_ID" '{"_id": true, "name": true}')
validate_field "$response" "name" "terraform-e2e-left-out.example.com" || validation_failed=1

RULE_ID=$(get_output on_call_duty_policy_escalation_rule_id)
assert_not_empty "$RULE_ID" "on_call_duty_policy_escalation_rule_id" || validation_failed=1
response=$(api_get_resource "/api/on-call-duty-policy-escalation-rule" "$RULE_ID" '{"_id": true, "name": true}')
validate_field "$response" "name" "Level 1" || validation_failed=1

if [ $validation_failed -eq 1 ]; then
    print_failed "$TEST_NAME"
fi

print_passed "$TEST_NAME"
