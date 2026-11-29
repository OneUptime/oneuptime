# shellcheck shell=bash
#
# The assertions every suite in Scripts/GHA/Tests scores itself with, and
# their tally. A suite sources this after setting SCRIPT_DIR:
#
#   # shellcheck source=Scripts/GHA/Tests/lib/assertions.sh
#   source "${SCRIPT_DIR}/lib/assertions.sh"
#
# and ends by reading PASS and FAIL. run.sh runs the *_test.sh files only, so
# this is never run as a suite of its own; assertions_test.sh shows that each
# assertion here fails on what it should refuse.
#
# Seventeen suites used to carry their own copies of these, differing only in
# how they worded a failure. An empty needle now fails assert_contains and
# assert_not_contains (#11526): `[[ $haystack == *""* ]]` holds for any text,
# the empty text included, so a needle read from a lookup that came back
# empty checked nothing - the way two Helm suites' needles did before
# HelmChart/Tests/lib/harness.sh refused them (#11403).

PASS=0
FAIL=0

pass() {
	PASS=$((PASS + 1))
	echo "  ✅ $1"
}

fail() {
	FAIL=$((FAIL + 1))
	echo "  ❌ $1" >&2
}

# assert_eq <expected> <actual> <what>
assert_eq() {
	local expected="$1" actual="$2" what="$3"
	if [[ "$expected" == "$actual" ]]; then
		pass "$what"
	else
		fail "$what — expected '${expected}', got '${actual}'"
	fi
}

# assert_contains <haystack> <needle> <what>: the haystack holds the needle,
# as written (a * or ? in it is that character, not a pattern).
assert_contains() {
	local haystack="$1" needle="$2" what="$3"
	if [[ -z "$needle" ]]; then
		fail "$what — the text to look for is empty, which any text holds"
	elif [[ "$haystack" == *"$needle"* ]]; then
		pass "$what"
	else
		fail "$what — '${needle}' not found in:"$'\n'"${haystack}"
	fi
}

# assert_not_contains <haystack> <needle> <what>
assert_not_contains() {
	local haystack="$1" needle="$2" what="$3"
	if [[ -z "$needle" ]]; then
		fail "$what — the text to look for is empty, which any text holds"
	elif [[ "$haystack" != *"$needle"* ]]; then
		pass "$what"
	else
		fail "$what — '${needle}' unexpectedly present in:"$'\n'"${haystack}"
	fi
}

# count_matches <file> <basic regex>: how many of the file's lines match, and
# 0 when there is no such file. grep -c prints "0" and still exits 1 when
# nothing matches, so the obvious `grep -c ... || echo 0` yields two lines:
# this counts in one place instead. An empty pattern matches every line, so
# it counts nothing it was asked about: it answers with a sentence, which no
# expected count equals.
count_matches() {
	local file="$1" pattern="$2"
	if [[ -z "$pattern" ]]; then
		echo "(count_matches was given an empty pattern, which every line matches)"
		return
	fi
	if [[ ! -f "$file" ]]; then
		echo 0
		return
	fi
	grep -c -- "$pattern" "$file" || true
}
