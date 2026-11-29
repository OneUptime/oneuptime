#!/usr/bin/env bash

# Tests for lib/assertions.sh, the assertions every suite here sources.
#
# The other suites show each script passing their assertions, which says
# nothing about whether an assertion could fail. So this plants what each
# one should refuse and requires it to: an empty needle above all, which
# `[[ $haystack == *""* ]]` finds in any text (#11526), as grep found it for
# the Helm harness's assert_present before #11403. It also holds every suite
# to the shared assertions: one that defines its own copy of them again
# keeps whatever that copy lets through.
#
# Run with: npm run test-gha-scripts   (or bash Scripts/GHA/Tests/assertions_test.sh)

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# shellcheck source=Scripts/GHA/Tests/lib/assertions.sh
source "${SCRIPT_DIR}/lib/assertions.sh"

# outcome <assertion> <its arguments...>: "pass" or "fail", as the tally
# scores it, kept apart from this suite's own tally.
outcome() {
	(
		PASS=0
		FAIL=0
		"$@" >/dev/null 2>&1
		if ((FAIL > 0)); then
			echo fail
		elif ((PASS > 0)); then
			echo pass
		else
			echo none
		fi
	)
}

TEXT="pushed ghcr.io/oneuptime/app:12.0.27"

echo "assert_contains"
assert_eq fail "$(outcome assert_contains "$TEXT" "" x)" "fails on an empty needle, which any text holds"
assert_eq fail "$(outcome assert_contains "" "" x)" "fails on an empty needle in an empty text"
assert_eq fail "$(outcome assert_contains "$TEXT" "docker.io" x)" "fails on a needle the text lacks"
assert_eq pass "$(outcome assert_contains "$TEXT" "ghcr.io/oneuptime" x)" "passes on a needle the text holds"
assert_eq fail "$(outcome assert_contains "$TEXT" "app:*" x)" "reads a * in the needle as that character, not as a pattern"
assert_eq pass "$(outcome assert_contains "a [b] c" "[b]" x)" "finds brackets as written"

echo "assert_not_contains"
assert_eq fail "$(outcome assert_not_contains "$TEXT" "" x)" "fails on an empty needle"
assert_eq fail "$(outcome assert_not_contains "$TEXT" "ghcr.io" x)" "fails on a needle the text holds"
assert_eq pass "$(outcome assert_not_contains "$TEXT" "docker.io" x)" "passes on a needle the text lacks"
assert_eq pass "$(outcome assert_not_contains "$TEXT" "app:1?" x)" "reads a ? in the needle as that character"

echo "assert_eq"
assert_eq fail "$(outcome assert_eq "a" "b" x)" "fails on two values that differ"
assert_eq fail "$(outcome assert_eq "" "a" x)" "fails on an empty value and one that is not"
assert_eq pass "$(outcome assert_eq "a" "a" x)" "passes on two that are the same"

echo "the failure says why"
said="$(assert_contains "$TEXT" "" "the tag was pushed" 2>&1)"
assert_contains "$said" "the text to look for is empty, which any text holds" "an empty needle is named as the reason"
said="$(assert_contains "$TEXT" "docker.io" "the tag was pushed" 2>&1)"
assert_contains "$said" "'docker.io' not found in:"$'\n'"$TEXT" "a missing needle is shown beside the text it was looked for in"

echo "count_matches"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT
printf '%s\n' "sign docker.io/oneuptime/app" "sign ghcr.io/oneuptime/app" "-- a line that starts with dashes" >"${WORK_DIR}/log"
assert_eq 2 "$(count_matches "${WORK_DIR}/log" '^sign ')" "counts the lines that match"
assert_eq 0 "$(count_matches "${WORK_DIR}/log" '^verify ')" "counts 0 when none does, on one line"
assert_eq 0 "$(count_matches "${WORK_DIR}/no-such-log" '^sign ')" "counts 0 for a file that is not there"
assert_eq 1 "$(count_matches "${WORK_DIR}/log" '-- a line')" "takes a pattern that starts with a dash"
assert_eq fail "$(outcome assert_eq 3 "$(count_matches "${WORK_DIR}/log" "")" x)" "an empty pattern counts nothing a count can equal"
assert_eq fail "$(outcome assert_eq 0 "$(count_matches "${WORK_DIR}/no-such-log" "")" x)" "not even 0 for a file that is not there"

echo "every suite scores itself with these"
suites=0
for suite in "${SCRIPT_DIR}"/*_test.sh; do
	name="$(basename "$suite")"
	suites=$((suites + 1))
	own="$(grep -nE '^(pass|fail|assert_[a-z_]+|count_matches)[[:space:]]*\(\)' "$suite" || true)"
	assert_eq "" "$own" "${name} defines no assertion of its own (put a new one in lib/assertions.sh)"
	if grep -qxF 'source "${SCRIPT_DIR}/lib/assertions.sh"' "$suite"; then
		pass "${name} sources lib/assertions.sh"
	else
		fail "${name} does not source lib/assertions.sh"
	fi
done
# 18 when this was written, this one among them.
if ((suites >= 18)); then
	pass "found the suites (${suites})"
else
	fail "found only ${suites} suites in ${SCRIPT_DIR}"
fi

echo ""
if ((FAIL > 0)); then
	echo "❌ ${FAIL} failed, ${PASS} passed" >&2
	exit 1
fi

echo "✅ ${PASS} passed"
