#!/usr/bin/env bash
#
# Every refusal the charts' helm-unittest suites hold can fail (#11403).
#
# The unit suite shows each assertion passing on the real charts, which says
# nothing about whether it could fail. helm-unittest 0.5.1, which CI pinned
# until #11403, has no failedTemplate errorPattern: it read one as no
# assertion, and 72 tests passed whatever their messages said. So this suite
# plants mistakes and requires each check to catch them:
#
#   0. The harness's own assertions, which the other suites use: each fails
#      on a value it should refuse, an empty needle among them (grep finds
#      the empty string in any text, so assert_present once passed one).
#   1. The pinned helm-unittest itself, on a chart of the suite's own: a
#      template's `fail` and a values.schema.json refusal, each held to its
#      whole message by errorMessage and to a pattern by errorPattern. Each
#      right one must pass and each wrong one fail; failedTemplate must fail on
#      a render that succeeds, notFailedTemplate on one that fails; and
#      --strict must refuse a key a test does not have.
#      And a negated assertion (notExists, notEqual, notContains and the
#      rest, or a positive one with `not: true`) on a template that renders
#      no document must pass, as on this version it does, having checked
#      nothing - and the probe part 3 puts before one must fail there.
#   2. Every refusal in both charts' suites. In a copy of each chart, every
#      errorMessage is replaced by a planted one no message says, and each
#      suite file with any is run on its own: every test that holds one must
#      fail, and no other. A test that still passes holds a refusal that
#      cannot fail.
#   3. Every negated assertion in both charts' suites sees a document
#      (#11511). In a copy of each chart, each one gets a probe before it on
#      the same template, which fails where that template renders none, and
#      every test must still pass. A probe that fails names an assertion that
#      passes whatever the template would render. The same is run first on a
#      chart planted with such tests, each of which it must name.
#
# Parts 2 and 3 rewrite the suites line by line (the helm-test job has no YAML
# library), so they rely on the layout Tests/Ops/HelmUnittestAssertions.test.js
# holds them to: every failedTemplate a block mapping whose errorMessage key
# starts its own line, its value on that line or indented below it, and none
# shared between tests by a YAML alias; and every assertion an item of a
# block-style asserts list, with its type, not, template and documentSelector
# plain keys of the item (lib/probe-negated-assertions.awk says more).

# shellcheck source=../lib/harness.sh
source "$(cd "$(dirname "${BASH_SOURCE[0]}")/../lib" && pwd)/harness.sh"

harness_install_helm
harness_install_unittest_plugin

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

assert_eq "the suites run the helm-unittest the harness pins" \
    "${HELM_UNITTEST_VERSION#v}" "$(harness_unittest_installed_version)"

# junit_outcomes <JUnit file>: one "<pass|fail><TAB><test name>" line per test,
# in the order helm-unittest ran them. A test that errored (a render error no
# assertion expected) counts as failed.
junit_outcomes() {
    awk '
        function unescape(s) {
            gsub(/&#39;/, "\047", s)
            gsub(/&#34;/, "\"", s)
            gsub(/&quot;/, "\"", s)
            gsub(/&lt;/, "<", s)
            gsub(/&gt;/, ">", s)
            gsub(/&amp;/, "\\&", s)
            return s
        }
        function flush() {
            if (have) {
                print outcome "\t" name
            }
            have = 0
        }
        /<testcase / {
            flush()
            line = $0
            sub(/.* name="/, "", line)
            sub(/".*/, "", line)
            name = unescape(line)
            outcome = "pass"
            have = 1
        }
        /<failure|<error/ {
            outcome = "fail"
        }
        END {
            flush()
        }
    ' "$1"
}

# ---------------------------------------------------------------------------
# 0. The harness's own assertions
# ---------------------------------------------------------------------------

# harness_outcome <assertion> <its arguments...>: "pass" or "fail", as the
# harness's tally scores it, kept apart from this suite's tally.
harness_outcome() {
    (
        PASSES=0
        FAILURES=0
        "$@" >/dev/null
        if [ "$FAILURES" -gt 0 ]; then
            echo fail
        elif [ "$PASSES" -gt 0 ]; then
            echo pass
        else
            echo none
        fi
    )
}

assert_eq "assert_present fails on an empty needle, which any text holds" \
    fail "$(harness_outcome assert_present "x" "the CronJob runs kubectl" "")"
assert_eq "assert_present fails on an empty needle in an empty text" \
    fail "$(harness_outcome assert_present "x" "" "")"
assert_eq "assert_present fails on a needle the text lacks" \
    fail "$(harness_outcome assert_present "x" "the CronJob runs kubectl" "helm")"
assert_eq "assert_present passes on a needle the text holds" \
    pass "$(harness_outcome assert_present "x" "the CronJob runs kubectl" "kubectl")"
assert_eq "assert_absent fails on an empty needle" \
    fail "$(harness_outcome assert_absent "x" "the CronJob runs kubectl" "")"
assert_eq "assert_absent fails on a needle the text holds" \
    fail "$(harness_outcome assert_absent "x" "the CronJob runs kubectl" "kubectl")"
assert_eq "assert_absent passes on a needle the text lacks" \
    pass "$(harness_outcome assert_absent "x" "the CronJob runs kubectl" "helm")"
assert_eq "assert_eq fails on two values that differ" \
    fail "$(harness_outcome assert_eq "x" "a" "b")"
assert_eq "assert_eq passes on two that are the same" \
    pass "$(harness_outcome assert_eq "x" "a" "a")"

# ---------------------------------------------------------------------------
# 1. The pinned helm-unittest, on a chart of this suite's own
# ---------------------------------------------------------------------------

CANARY="${WORK_DIR}/canary"
mkdir -p "${CANARY}/templates" "${CANARY}/tests"

cat >"${CANARY}/Chart.yaml" <<'YAML'
apiVersion: v2
name: canary
version: 0.1.0
YAML

cat >"${CANARY}/values.yaml" <<'YAML'
mode: ok
flag: true
optional: false
YAML

cat >"${CANARY}/values.schema.json" <<'JSON'
{
  "$schema": "http://json-schema.org/draft-07/schema#",
  "type": "object",
  "properties": {
    "mode": { "type": "string" },
    "flag": { "type": "boolean" },
    "optional": { "type": "boolean" }
  }
}
JSON

cat >"${CANARY}/templates/configmap.yaml" <<'YAML'
{{- if eq .Values.mode "refuse" }}
{{- fail "mode is refuse, which this chart refuses." }}
{{- end }}
apiVersion: v1
kind: ConfigMap
metadata:
  name: canary
data:
  mode: {{ .Values.mode | quote }}
YAML

# Renders no document unless `optional` is set: the template a negated
# assertion checks nothing on (#11511).
cat >"${CANARY}/templates/optional.yaml" <<'YAML'
{{- if .Values.optional }}
apiVersion: v1
kind: ConfigMap
metadata:
  name: optional
data:
  mode: "on"
{{- end }}
YAML

# Each test's name says what it must do. The schema's message is Helm's, from
# the Helm helm-unittest is built on.
cat >"${CANARY}/tests/canary_test.yaml" <<'YAML'
suite: canary
templates:
  - templates/configmap.yaml
tests:
  - it: "passes: the right message for a template's fail"
    set:
      mode: refuse
    asserts:
      - failedTemplate:
          errorMessage: mode is refuse, which this chart refuses.
  - it: "fails: a wrong message for a template's fail"
    set:
      mode: refuse
    asserts:
      - failedTemplate:
          errorMessage: mode is refuse, which this chart takes.
  - it: "fails: the right message cut short, for a template's fail"
    set:
      mode: refuse
    asserts:
      - failedTemplate:
          errorMessage: mode is refuse
  - it: "passes: the right pattern for a template's fail"
    set:
      mode: refuse
    asserts:
      - failedTemplate:
          errorPattern: '^mode is refuse, which this chart refuses\.$'
  - it: "fails: a wrong pattern for a template's fail"
    set:
      mode: refuse
    asserts:
      - failedTemplate:
          errorPattern: '^no message says this$'
  - it: "passes: the right message for a schema refusal"
    set:
      flag: "yes"
    asserts:
      - failedTemplate:
          errorMessage: |
            values don't meet the specifications of the schema(s) in the following chart(s):
            canary:
            - at '/flag': got string, want boolean
  - it: "fails: a wrong message for a schema refusal"
    set:
      flag: "yes"
    asserts:
      - failedTemplate:
          errorMessage: |
            values don't meet the specifications of the schema(s) in the following chart(s):
            canary:
            - at '/flag': got number, want boolean
  - it: "fails: a wrong pattern for a schema refusal"
    set:
      flag: "yes"
    asserts:
      - failedTemplate:
          errorPattern: 'no message says this'
  - it: "fails: failedTemplate on a render that succeeds"
    asserts:
      - failedTemplate:
          errorMessage: mode is refuse, which this chart refuses.
  - it: "fails: an empty failedTemplate on a render that succeeds"
    asserts:
      - failedTemplate: {}
  - it: "fails: notFailedTemplate on a template's fail"
    set:
      mode: refuse
    asserts:
      - notFailedTemplate: {}
  - it: "fails: notFailedTemplate on a schema refusal"
    set:
      flag: "yes"
    asserts:
      - notFailedTemplate: {}
  - it: "passes: notFailedTemplate on a render that succeeds"
    asserts:
      - notFailedTemplate: {}
YAML

# Run on its own: --strict refuses the whole file.
cat >"${CANARY}/tests/misspelt-key_test.yaml" <<'YAML'
suite: canary with a misspelt key
templates:
  - templates/configmap.yaml
tests:
  - it: would pass on the chart's defaults, which it was never meant to test
    sets:
      mode: refuse
    asserts:
      - notFailedTemplate: {}
YAML

# run_canary <suite file in the canary chart>: runs it, and requires each test
# to do what its name says it does ("passes: ..." or "fails: ...").
run_canary() {
    local suite="$1" label xml log outcomes names name want got failures_before
    label="$(basename "$suite" _test.yaml)"
    xml="${WORK_DIR}/canary-${label}.xml"
    log="${WORK_DIR}/canary-${label}.log"
    failures_before="$FAILURES"
    if harness_helm_unittest -t JUnit -o "$xml" -f "tests/$(basename "$suite")" "$CANARY" >"$log" 2>&1; then
        fail "helm unittest passed every test of the canary's ${label} suite, though some of them must fail"
    else
        pass "helm unittest fails the canary's ${label} suite, which holds tests that must fail"
    fi

    outcomes="$(junit_outcomes "$xml")"
    names="$(awk '/^  - it: / { sub(/^  - it: "/, ""); sub(/"$/, ""); print }' "$suite")"
    while IFS= read -r name; do
        [ -n "$name" ] || continue
        want="pass"
        case "$name" in
            fails:*) want="fail" ;;
        esac
        got="$(awk -F '\t' -v n="$name" '$2 == n { print $1; exit }' <<<"$outcomes")"
        if [ -z "$got" ]; then
            fail "canary: helm-unittest ran no test named '${name}'"
        elif [ "$got" = "$want" ]; then
            pass "canary: ${name}"
        else
            fail "canary: ${name} (it ${got}ed)"
        fi
    done <<<"$names"
    if [ "$FAILURES" -ne "$failures_before" ]; then
        sed 's/^/        /' "$log"
    fi
}

run_canary "${CANARY}/tests/canary_test.yaml"

# A template that renders no document (#11511). Each line is one validator,
# written as its positive type and as its antonym (or - where it has none),
# with a body both read. On 1.2.1 every one of them run negated - the
# antonym, or the positive type with `not: true` - passes over no document,
# having checked nothing, and run as written fails ("no manifest found"):
# what part 3's probes are for. The probe itself must fail there, and pass
# where the template renders one. If a version starts failing a negation
# over no document, the "passes:" cases here say so, and part 3 may no
# longer be needed.
EMPTY_RENDER_PAIRS='equal notEqual {path: data.mode, value: "on"}
greaterOrEqual notGreaterOrEqual {path: data.count, value: 1}
lessOrEqual notLessOrEqual {path: data.count, value: 1}
equalRaw notEqualRaw {value: "on"}
exists notExists {path: data.mode}
isNotNull isNull {path: data.mode}
matchRegex notMatchRegex {path: data.mode, pattern: ^on$}
matchRegexRaw notMatchRegexRaw {pattern: ^on$}
contains notContains {path: data.list, content: "on"}
isSubset isNotSubset {path: data, content: {mode: "on"}}
isNullOrEmpty isNotNullOrEmpty {path: data.mode}
isEmpty isNotEmpty {path: data.mode}
lengthEqual notLengthEqual {path: data.list, count: 1}
isType isNotType {path: data.mode, type: string}
isKind - {of: ConfigMap}
isAPIVersion - {of: v1}'

# empty_render_case <passes|fails> <type> <not|-> <body>
empty_render_case() {
    if [ "$3" = "not" ]; then
        echo "  - it: \"$1: $2 with not: true, on a template that renders nothing\""
        echo "    asserts:"
        echo "      - not: true"
        echo "        $2: $4"
    else
        echo "  - it: \"$1: $2, on a template that renders nothing\""
        echo "    asserts:"
        echo "      - $2: $4"
    fi
}

{
    echo "suite: canary, a template that renders nothing"
    echo "templates:"
    echo "  - templates/optional.yaml"
    echo "tests:"
    while read -r positive antonym body; do
        empty_render_case fails "$positive" - "$body"
        empty_render_case passes "$positive" not "$body"
        if [ "$antonym" != "-" ]; then
            empty_render_case passes "$antonym" - "$body"
            empty_render_case fails "$antonym" not "$body"
        fi
    done <<<"$EMPTY_RENDER_PAIRS"
    cat <<'YAML'
  - it: "passes: hasDocuments count 0, on a template that renders nothing, which it counts"
    asserts:
      - hasDocuments:
          count: 0
  - it: "passes: containsDocument with not: true, on a template that renders nothing, which holds no such document"
    asserts:
      - not: true
        containsDocument:
          kind: ConfigMap
          apiVersion: v1
  - it: "passes: notFailedTemplate, on a template that renders nothing, whose render did not fail"
    asserts:
      - notFailedTemplate: {}
  - it: "fails: the probe, on a template that renders nothing"
    asserts:
      - not: true
        hasDocuments:
          count: 0
  - it: "passes: the probe, on a template that renders a document"
    set:
      optional: true
    asserts:
      - not: true
        hasDocuments:
          count: 0
YAML
} >"${CANARY}/tests/empty-render_test.yaml"

run_canary "${CANARY}/tests/empty-render_test.yaml"

# The canary holds a case for each type part 3 reads as negated or not: a
# type added to the reader's tables, or to helm-unittest, gets one here.
canary_names="$(cat "${CANARY}/tests/empty-render_test.yaml")"
while IFS=$'\t' read -r _ type antonym whole; do
    if [ "$whole" = "whole" ]; then
        continue
    fi
    if [ "$antonym" = "antonym" ]; then
        negated="passes: ${type}, on" written="fails: ${type} with not: true, on"
    else
        negated="passes: ${type} with not: true, on" written="fails: ${type}, on"
    fi
    if grep -qF -- "\"${negated}" <<<"$canary_names" && grep -qF -- "\"${written}" <<<"$canary_names"; then
        pass "canary: ${type} is tested on a template that renders nothing, negated and as written"
    else
        fail "canary: ${type} has no empty-render case both ways: add it to EMPTY_RENDER_PAIRS"
    fi
done < <(awk -v tables=1 -f "${HARNESS_LIB_DIR}/probe-negated-assertions.awk" | sort)

if harness_helm_unittest -f tests/misspelt-key_test.yaml "$CANARY" >"${WORK_DIR}/misspelt.log" 2>&1; then
    fail "--strict let a test with a misspelt key (sets: for set:) run on the chart's defaults"
    sed 's/^/        /' "${WORK_DIR}/misspelt.log"
else
    assert_present "--strict refuses a test with a misspelt key (sets: for set:)" \
        "$(cat "${WORK_DIR}/misspelt.log")" "field sets not found"
fi

# ---------------------------------------------------------------------------
# 2. Every refusal in both charts' suites, with a mistake planted in each
# ---------------------------------------------------------------------------

# plant_mistakes <suite file> <out file>: writes the suite with every
# errorMessage replaced by a planted one, and prints how many tests hold one.
# An errorMessage's value is the rest of its line and every line indented
# deeper below it (a block scalar, or a quoted one that wraps). A test holds
# one when it is written in its own asserts, or when its asserts are an alias
# (`asserts: *name`) of an earlier test's that hold one (`asserts: &name`):
# host_test.yaml holds one refusal in several templates that way.
plant_mistakes() {
    awk -v out="$2" '
        function indent_of(s) {
            match(s, /^ */)
            return RLENGTH
        }
        # The name after `asserts: &` or `asserts: *` on a line, or nothing.
        function asserts_ref(s, sigil,    ref) {
            if (!match(s, "asserts:[ \t]*[" sigil "][A-Za-z0-9_.-]+")) {
                return ""
            }
            ref = substr(s, RSTART, RLENGTH)
            sub(/^asserts:[ \t]*./, "", ref)
            return ref
        }
        function count_test() {
            if (!test_planted) {
                tests++
                test_planted = 1
            }
        }
        {
            line = $0
            if (skipping) {
                if (line ~ /^[ \t]*$/ || indent_of(line) > key_indent) {
                    next
                }
                skipping = 0
            }
            if (line ~ /^[ \t]*-[ \t]+it:/) {
                test_planted = 0
                anchor = ""
            }
            ref = asserts_ref(line, "&")
            if (ref != "") {
                anchor = ref
            }
            ref = asserts_ref(line, "*")
            if (ref != "" && (ref in planted_anchor)) {
                count_test()
            }
            if (line ~ /^[ \t]*errorMessage:/) {
                key_indent = indent_of(line)
                planted++
                count_test()
                if (anchor != "") {
                    planted_anchor[anchor] = 1
                }
                print substr(line, 1, key_indent) "errorMessage: \"planted mistake " planted ": no message says this\"" > out
                skipping = 1
                next
            }
            print line > out
        }
        END {
            print tests + 0
        }
    ' "$1"
}

for chart in "$HELM_CHART_DIR" "$KUBERNETES_AGENT_CHART_DIR"; do
    chart_name="$(basename "$chart")"
    copy="${WORK_DIR}/planted/${chart_name}"
    mkdir -p "$(dirname "$copy")"
    cp -R "$chart" "$copy"

    files=0
    tests_planted=0
    failures_before="$FAILURES"
    for suite_file in "${chart}"/tests/*_test.yaml; do
        name="$(basename "$suite_file")"
        planted="$(plant_mistakes "$suite_file" "${copy}/tests/${name}")"
        if [ "$planted" -eq 0 ]; then
            continue
        fi
        files=$((files + 1))
        tests_planted=$((tests_planted + planted))

        xml="${WORK_DIR}/planted/${chart_name}-${name%.yaml}.xml"
        harness_helm_unittest -t JUnit -o "$xml" -f "tests/${name}" "$copy" >"${xml%.xml}.log" 2>&1 || true
        outcomes="$(junit_outcomes "$xml" 2>/dev/null || true)"
        failed="$(grep -c "^fail" <<<"$outcomes" || true)"
        ran="$(grep -c "^\(pass\|fail\)" <<<"$outcomes" || true)"
        if [ "$ran" -eq 0 ]; then
            fail "${chart_name}/tests/${name}: with its refusals planted, helm-unittest ran none of its tests"
            sed 's/^/        /' "${xml%.xml}.log" | tail -20
        elif [ "$failed" -ne "$planted" ]; then
            fail "${chart_name}/tests/${name}: tests that hold a planted refusal: ${planted}; tests that failed: ${failed} (of ${ran})"
            echo "        the tests that still pass (a refusal among them cannot fail):"
            awk -F '\t' '$1 == "pass" { print "          " $2 }' <<<"$outcomes"
        fi
    done

    if [ "$files" -eq 0 ]; then
        fail "${chart_name}: found no errorMessage to plant a mistake in"
    elif [ "$FAILURES" -eq "$failures_before" ]; then
        pass "${chart_name}: each of the ${tests_planted} tests in ${files} suites that holds a refusal fails when its message is wrong"
    fi
done

# ---------------------------------------------------------------------------
# 3. Every negated assertion in both charts' suites sees a document
# ---------------------------------------------------------------------------

# probe_chart <chart> <work dir>: copies the chart to <work dir>/chart with a
# probe before each negated assertion of its suites, runs them all, and
# writes what lib/probe-negated-assertions.awk read of each assertion to
# <work dir>/records (each line led by its suite file) and what failed to
# <work dir>/findings (probe_findings).
probe_chart() {
    local chart="$1" work="$2" suite_file name
    mkdir -p "$work"
    cp -R "$chart" "${work}/chart"
    : >"${work}/records"
    for suite_file in "${chart}"/tests/*_test.yaml; do
        name="tests/$(basename "$suite_file")"
        awk -v out="${work}/chart/${name}" -f "${HARNESS_LIB_DIR}/probe-negated-assertions.awk" "$suite_file" |
            awk -v file="$name" '{ print file "\t" $0 }' >>"${work}/records"
    done
    harness_helm_unittest -t JUnit -o "${work}/junit.xml" "${work}/chart" >"${work}/log" 2>&1 || true
    probe_findings "${work}/records" "${work}/junit.xml" >"${work}/findings"
}

# probe_findings <records> <JUnit file>: one line for each probe that failed,
# naming the assertion after it - "probe<TAB><file>:<line><TAB><type><TAB>
# <template><TAB><test>" - and "other<TAB>-<TAB>-<TAB>-<TAB><test>" for a test
# that failed with none of its probes failing. A test whose asserts are an
# alias of another's has that test's probes. helm-unittest's JUnit message
# lists every assertion of a failed test, and the ones that failed with what
# they found: a failed probe is "asserts[N] NOT `hasDocuments` fail ,
# Template:<template> , ...".
probe_findings() {
    awk -F '\t' '
        function unescape(s) {
            gsub(/&#39;/, "\047", s)
            gsub(/&#34;/, "\"", s)
            gsub(/&quot;/, "\"", s)
            gsub(/&lt;/, "<", s)
            gsub(/&gt;/, ">", s)
            gsub(/&amp;/, "\\&", s)
            return s
        }
        function attribute(s, name) {
            if (!match(s, " " name "=\"[^\"]*\"")) {
                return ""
            }
            return unescape(substr(s, RSTART + length(name) + 3, RLENGTH - length(name) - 4))
        }
        FNR == NR {
            if ($2 == "item" && $11 != "-") {
                probe[$3 SUBSEP $4 SUBSEP $11] = $1 ":" $6 "\t" $7
            } else if ($2 == "anchor") {
                anchored[$1 SUBSEP $5] = $4
            } else if ($2 == "alias") {
                shares[$3 SUBSEP $4] = anchored[$1 SUBSEP $5]
            }
            next
        }
        /<testcase / {
            suite = attribute($0, "classname")
            test = attribute($0, "name")
        }
        /<failure|<error/ {
            text = $0
            owner = ((suite SUBSEP test) in shares) ? shares[suite SUBSEP test] : test
            found = 0
            while (match(text, /asserts\[[0-9]+] NOT `hasDocuments` fail , Template:[^ ]+ /)) {
                hit = substr(text, RSTART, RLENGTH)
                text = substr(text, RSTART + RLENGTH)
                at = hit
                sub(/^asserts\[/, "", at)
                sub(/].*$/, "", at)
                template = hit
                sub(/^.*Template:/, "", template)
                sub(/ $/, "", template)
                if ((suite SUBSEP owner SUBSEP at) in probe) {
                    print "probe\t" probe[suite SUBSEP owner SUBSEP at] "\t" template "\t" test
                    found = 1
                }
            }
            if (!found) {
                print "other\t-\t-\t-\t" test
            }
        }
    ' "$1" "$2"
}

# First a chart planted with tests whose negated assertions see no document,
# each of which must be named, beside some that are not to be.
PLANTED="${WORK_DIR}/planted-empty"
mkdir -p "${PLANTED}/templates" "${PLANTED}/tests"
sed 's/^name: canary$/name: planted/' "${CANARY}/Chart.yaml" >"${PLANTED}/Chart.yaml"
cp "${CANARY}/values.yaml" "${CANARY}/values.schema.json" "${PLANTED}/"
cp "${CANARY}/templates/configmap.yaml" "${CANARY}/templates/optional.yaml" "${PLANTED}/templates/"
cat >"${PLANTED}/tests/planted_test.yaml" <<'YAML'
suite: planted
templates:
  - templates/optional.yaml
  - templates/configmap.yaml
tests:
  - it: names the template it checks, which renders nothing
    asserts:
      - template: templates/optional.yaml
        notExists:
          path: data.secret
  - it: checks the suite's templates, one of which renders nothing
    asserts:
      - notMatchRegex:
          path: metadata.name
          pattern: ^secret$
  - it: holds a positive assertion turned round
    asserts:
      - isKind:
          of: ConfigMap
        template: templates/configmap.yaml
      - not: true
        equal:
          path: data.mode
          value: "off"
        template: templates/optional.yaml
  - it: shares its asserts with the next test, and renders the template
    set:
      optional: true
    asserts: &shared
      - template: templates/optional.yaml
        notContains:
          path: data.list
          content: secret
  - it: shares the asserts of the one before, with the template off
    asserts: *shared
  - it: checks a template that renders a document
    asserts:
      - template: templates/configmap.yaml
        notExists:
          path: data.secret
  - it: selects its documents itself, among templates one of which renders nothing
    asserts:
      - documentSelector:
          path: metadata.name
          value: canary
        notExists:
          path: data.secret
  - it: says the template renders no such document
    asserts:
      - template: templates/optional.yaml
        not: true
        containsDocument:
          kind: Secret
          apiVersion: v1
  - it: says the template renders nothing
    asserts:
      - template: templates/optional.yaml
        hasDocuments:
          count: 0
YAML

probe_chart "$PLANTED" "${WORK_DIR}/probed/planted"
planted_found="$(awk -F '\t' '{ print $1 "|" $3 "|" $4 "|" $5 }' "${WORK_DIR}/probed/planted/findings" | sort)"
planted_wanted="$(sort <<'FOUND'
probe|equal|planted/templates/optional.yaml|holds a positive assertion turned round
probe|notContains|planted/templates/optional.yaml|shares the asserts of the one before, with the template off
probe|notExists|planted/templates/optional.yaml|names the template it checks, which renders nothing
probe|notMatchRegex|planted/templates/optional.yaml|checks the suite's templates, one of which renders nothing
FOUND
)"
assert_eq "a probe names each planted negated assertion that sees no document, and no other" \
    "$planted_wanted" "$planted_found"
assert_eq "and points at the line the assertion starts on" \
    "tests/planted_test.yaml:13" "$(awk -F '\t' '$3 == "notMatchRegex" { print $2 }' "${WORK_DIR}/probed/planted/findings")"

# Then both charts' suites.
for chart in "$HELM_CHART_DIR" "$KUBERNETES_AGENT_CHART_DIR"; do
    chart_name="$(basename "$chart")"
    work="${WORK_DIR}/probed/${chart_name}"
    failures_before="$FAILURES"
    probe_chart "$chart" "$work"

    probes="$(awk -F '\t' '$2 == "item" && $11 != "-"' "${work}/records" | wc -l | tr -d ' ')"
    suites="$(awk -F '\t' '$2 == "item" && $11 != "-" { print $1 }' "${work}/records" | sort -u | wc -l | tr -d ' ')"
    while IFS=$'\t' read -r file kind _ _ _ line _; do
        fail "${chart_name}/${file}:${line}: lib/probe-negated-assertions.awk cannot read this assertion's type: write it as Tests/Ops/HelmUnittestAssertions.test.js asks"
    done < <(awk -F '\t' '$2 == "item" && $7 == "?"' "${work}/records")
    if ! grep -q '<testcase ' "${work}/junit.xml" 2>/dev/null; then
        fail "${chart_name}: with its probes in, helm-unittest ran none of its tests"
        sed 's/^/        /' "${work}/log" | tail -20
    fi
    while IFS=$'\t' read -r kind where type template test; do
        if [ "$kind" = "probe" ]; then
            fail "${chart_name}/${where}: ${type} reads ${template}, which renders no document in \"${test}\", so it passes whatever the template would say: assert what renders there, or that nothing does (hasDocuments)"
        else
            fail "${chart_name}: \"${test}\" fails with its probes in, though none of them failed (does it pass in the unit suite?)"
        fi
    done <"${work}/findings"

    if [ "$probes" -eq 0 ]; then
        fail "${chart_name}: found no negated assertion to probe"
    elif [ "$FAILURES" -eq "$failures_before" ]; then
        pass "${chart_name}: each of the ${probes} negated assertions in ${suites} suites sees a document"
    fi
done

harness_report
