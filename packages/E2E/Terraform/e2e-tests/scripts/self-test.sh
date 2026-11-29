#!/bin/bash
#
# Self-tests for the E2E harness itself — the plumbing that decides *which*
# engine the suite drives, not the provider behaviour the suite asserts.
#
# These are hermetic and fast (no network, no Docker, no OneUptime stack, no
# real terraform/tofu binary): engine dispatch is exercised against fake
# binaries on PATH, and the rest are static contract checks over the fixtures
# and the workflow. CI runs this before the expensive bring-up so a broken
# harness fails in seconds instead of after a stack boot.
#
#   ./scripts/self-test.sh
#
# Exit code is the number of failed checks (0 = all passed).

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TEST_DIR="$(dirname "$SCRIPT_DIR")"
REPO_ROOT="$(cd "$TEST_DIR/../../../.." && pwd)"
LIB="$SCRIPT_DIR/lib.sh"
RUNNER="$SCRIPT_DIR/run-tests.sh"
CLEANUP="$SCRIPT_DIR/cleanup.sh"
INDEX="$SCRIPT_DIR/index.sh"
WORKFLOW="$REPO_ROOT/.github/workflows/terraform-provider-e2e.yml"
DEV_COMPOSE="$REPO_ROOT/Scripts/Dev/docker-compose.dev.yml"

PASSED=0
FAILED=0

pass() {
    PASSED=$((PASSED + 1))
    printf '  \xe2\x9c\x93 %s\n' "$1"
}

fail() {
    FAILED=$((FAILED + 1))
    printf '  \xe2\x9c\x97 %s\n      %s\n' "$1" "$2"
}

assert_eq() { # expected actual description
    if [ "$1" = "$2" ]; then
        pass "$3"
    else
        fail "$3" "expected '$1', got '$2'"
    fi
}

# The haystack goes to grep as a here-string, never through a pipe: grep -q
# exits at the first match, and a printf still writing into the pipe then dies
# of SIGPIPE, which pipefail turns into a failed match. On Ubuntu that failed
# checks against the fetch step (a few KB) about one run in ten.
#
# An empty needle or pattern fails each of these (#11526): grep finds the
# empty string in any text, so assert_contains and assert_file_matches passed
# one whatever the text held, and a needle read from a lookup that came back
# empty checked nothing. The first group below plants one in each.
assert_contains() { # haystack needle description
    if [ -z "$2" ]; then
        fail "$3" "the text to look for is empty, which any text holds"
    elif grep -qF -- "$2" <<<"$1"; then
        pass "$3"
    else
        fail "$3" "expected output to contain '$2', got '$1'"
    fi
}

assert_file_matches() { # file regex description
    if [ -z "$2" ]; then
        fail "$3" "the pattern to look for is empty, which every line matches"
    elif grep -Eq -- "$2" "$1"; then
        pass "$3"
    else
        fail "$3" "no line in $(basename "$1") matched /$2/"
    fi
}

assert_file_not_matches() { # file regex description
    if [ -z "$2" ]; then
        fail "$3" "the pattern to look for is empty, which every line matches"
    elif grep -Eq -- "$2" "$1"; then
        fail "$3" "$(basename "$1") unexpectedly matched /$2/: $(grep -En -- "$2" "$1" | head -3)"
    else
        pass "$3"
    fi
}

# outcome <assertion> <its arguments...>: "pass" or "fail", as the tally
# scores it, kept apart from the tally of this run.
outcome() {
    (
        PASSED=0
        FAILED=0
        "$@" >/dev/null 2>&1
        if [ "$FAILED" -gt 0 ]; then
            echo fail
        elif [ "$PASSED" -gt 0 ]; then
            echo pass
        else
            echo none
        fi
    )
}

group() {
    printf '\n%s\n' "$1"
}

# Line number of the first non-comment line in <file> matching <regex> (ERE),
# or 0 when there is none — for checks on the order of workflow steps.
first_line() { # file regex
    local n
    n="$(grep -nE -- "$2" "$1" | grep -vE '^[0-9]+:[[:space:]]*#' | head -1 | cut -d: -f1)"
    echo "${n:-0}"
}

# Prints each workflow step (from its `- name:` line up to the next step,
# comments dropped) that has a line matching <regex> (ERE), so a check can look
# at one step instead of the whole file.
workflow_steps_with() { # regex
    STEP_RE="$1" awk '
        function flush() {
            if (in_step && hit) printf "%s", block
            block = ""
            hit = 0
        }
        /^[[:space:]]*#/ { next }
        {
            match($0, /^ */)
            if ($0 !~ /^[[:space:]]*$/ && RLENGTH < 6) { flush(); in_step = 0 }
        }
        /^      - / { flush(); in_step = 1 }
        {
            block = block $0 "\n"
            if ($0 ~ ENVIRON["STEP_RE"]) hit = 1
        }
        END { flush() }
    ' "$WORKFLOW"
}

# The value of a `key: value` line in a step printed by workflow_steps_with.
step_value() { # step-text key
    printf '%s\n' "$1" | sed -nE "s/^[[:space:]]+$2:[[:space:]]*//p" | head -1
}

# The script under <key> (`run`, or a retry step's `command`) in a step printed
# by workflow_steps_with, as the shell receives it: an inline value as it is, a
# `|` block without its indentation.
step_script() { # step-text key
    printf '%s\n' "$1" | KEY="$2" awk '
        in_block {
            if ($0 ~ /^[[:space:]]*$/) { print ""; next }
            match($0, /^ */)
            if (RLENGTH <= key_indent) exit
            if (!indent) indent = RLENGTH
            print substr($0, indent + 1)
            next
        }
        $0 ~ ("^ +(- )?" ENVIRON["KEY"] ":") {
            match($0, /^ */)
            key_indent = RLENGTH
            value = $0
            sub(/^[^:]*:[[:space:]]*/, "", value)
            if (value ~ /^\|/) { in_block = 1; next }
            print value
            exit
        }
    '
}

# Each line of the workflow as a shell reads it, after the number of the line
# it starts on: comment lines are skipped, and a line continued with a
# backslash is joined to the lines that continue it. A position in these,
# "<line> <column>", orders two commands even when they share a line.
command_lines() {
    awk '
        /^[[:space:]]*#/ && !joined { next }
        {
            if (!joined) start = NR
            line = (joined ? line " " : "") $0
            joined = sub(/\\[[:space:]]*$/, "", line)
            if (!joined) print start, line
        }
    ' "$WORKFLOW"
}

# The position of the first <text> in command_lines, or "0 0" when there is
# none.
command_at() { # text
    command_lines | TEXT="$1" awk '
        !found && (column = index(substr($0, length($1) + 2), ENVIRON["TEXT"])) {
            print $1, column
            found = 1
        }
        END { if (!found) print 0, 0 }
    '
}

# Whether position <a> comes before position <b>.
precedes() { # a b
    [ "${1% *}" -lt "${2% *}" ] || { [ "${1% *}" -eq "${2% *}" ] && [ "${1#* }" -lt "${2#* }" ]; }
}

# One "<line> <column> <dockerfile>" per Dockerfile a warm_base_images.sh call
# in command_lines names, at the position of the call, so a check can tell
# which warm-ups run before a command. The arguments end at the first flag
# (--image) or shell operator, as in Tests/Ops/KubernetesAiAgentRelease.test.js.
warm_calls() {
    command_lines | awk '
        {
            line = substr($0, length($1) + 2)
            if (line !~ /warm_base_images\.sh/) next
            rest = line
            sub(/.*warm_base_images\.sh/, "", rest)
            column = length(line) - length(rest) - length("warm_base_images.sh") + 1
            sub(/[;&|#>)].*/, "", rest)
            count = split(rest, words, /[[:space:]]+/)
            for (i = 1; i <= count; i++) {
                if (words[i] == "") continue
                if (words[i] ~ /^-/) break
                gsub(/["\047]/, "", words[i])
                print $1, column, words[i]
            }
        }
    '
}

# The Dockerfile Scripts/Dev/docker-compose.dev.yml builds <service> from,
# relative to the repository root the way a workflow step names it
# (./packages/App/Dockerfile), or nothing when the service has no build
# section. Compose reads `dockerfile` relative to the build `context`, so the
# two are joined. Only keys directly under `services:` count as services: the
# depends_on anchor, `volumes:` and `networks:` indent names the same way.
compose_dockerfile() { # service
    SERVICE="$1" awk '
        function value(line) {
            sub(/^[[:space:]]+[a-z]+:[[:space:]]*/, "", line)
            return line
        }
        /^[^[:space:]#]/ { in_services = ($0 ~ /^services:/); in_service = 0; next }
        in_services && /^  [^[:space:]#]/ { in_service = ($1 == ENVIRON["SERVICE"] ":"); next }
        in_service && /^[[:space:]]+context:/ { context = value($0) }
        in_service && /^[[:space:]]+dockerfile:/ { dockerfile = value($0) }
        END {
            if (dockerfile == "") exit
            if (context == "" || context == ".") print dockerfile
            else { sub(/^\.\//, "", dockerfile); print context "/" dockerfile }
        }
    ' "$DEV_COMPOSE"
}

#######################################
# Fake engines
#
# Each one echoes its identity and the arguments it received, so a test can
# assert both *which* binary ran and that arguments were forwarded intact.
#######################################

FAKE_BIN="$(mktemp -d)"
trap 'rm -rf "$FAKE_BIN"' EXIT

printf '#!/bin/bash\necho "TERRAFORM $*"\n' > "$FAKE_BIN/terraform"
printf '#!/bin/bash\necho "TOFU $*"\n' > "$FAKE_BIN/tofu"
chmod +x "$FAKE_BIN/terraform" "$FAKE_BIN/tofu"
export PATH="$FAKE_BIN:$PATH"

# Run a snippet in a fresh bash with lib.sh sourced. A fresh process each time
# matters: an exported TF_CLI or `terraform` function leaking between cases
# would make these tests pass for the wrong reason.
in_engine() { # engine ("" = unset) , snippet
    local engine="$1"
    local snippet="$2"
    if [ -z "$engine" ]; then
        env -u TF_CLI bash -c "source '$LIB'; $snippet" 2>&1
    else
        env TF_CLI="$engine" bash -c "source '$LIB'; $snippet" 2>&1
    fi
}

#######################################
group "The self-test's own assertions can fail"
#######################################

# Each one on what it should refuse, scored apart from this run's tally.
PLANTED="$FAKE_BIN/planted-workflow.yml"
printf '%s\n' "      - name: Fetch the pinned engine" \
    "        run: bash ./Scripts/GHA/fetch_pinned_artifact.sh" >"$PLANTED"

assert_eq fail "$(outcome assert_contains "the fetch step ran" "" x)" \
    "assert_contains fails on an empty needle, which any text holds"
assert_eq fail "$(outcome assert_contains "" "" x)" \
    "assert_contains fails on an empty needle in an empty text"
assert_eq fail "$(outcome assert_contains "the fetch step ran" "the build" x)" \
    "assert_contains fails on a needle the text lacks"
assert_eq pass "$(outcome assert_contains "the fetch step ran" "fetch step" x)" \
    "assert_contains passes on a needle the text holds"
assert_eq fail "$(outcome assert_file_matches "$PLANTED" "" x)" \
    "assert_file_matches fails on an empty pattern, which every line matches"
assert_eq fail "$(outcome assert_file_matches "$PLANTED" '^ +run: npm ' x)" \
    "assert_file_matches fails on a pattern no line matches"
assert_eq pass "$(outcome assert_file_matches "$PLANTED" 'fetch_pinned_artifact\.sh$' x)" \
    "assert_file_matches passes on a pattern a line matches"
assert_eq fail "$(outcome assert_file_not_matches "$PLANTED" "" x)" \
    "assert_file_not_matches fails on an empty pattern"
assert_eq fail "$(outcome assert_file_not_matches "$PLANTED" 'fetch_pinned' x)" \
    "assert_file_not_matches fails on a pattern a line matches"
assert_eq pass "$(outcome assert_file_not_matches "$PLANTED" '^ +run: npm ' x)" \
    "assert_file_not_matches passes on a pattern no line matches"
assert_eq fail "$(outcome assert_eq a b x)" \
    "assert_eq fails on two values that differ"
assert_eq pass "$(outcome assert_eq a a x)" \
    "assert_eq passes on two that are the same"

#######################################
group "Engine dispatch"
#######################################

assert_eq "TERRAFORM plan" "$(in_engine "" 'terraform plan')" \
    "TF_CLI unset defaults to terraform (unchanged legacy behaviour)"

assert_eq "TERRAFORM plan" "$(in_engine terraform 'terraform plan')" \
    "TF_CLI=terraform dispatches to the terraform binary"

assert_eq "TOFU plan" "$(in_engine tofu 'terraform plan')" \
    "TF_CLI=tofu dispatches a 'terraform' call to the tofu binary"

assert_eq "TOFU output -raw monitor_id" \
    "$(in_engine tofu 'terraform output -raw monitor_id')" \
    "arguments are forwarded through the dispatch function unchanged"

# `command` inside the function is what stops `terraform` recursing into
# itself when TF_CLI is literally "terraform". Losing it hangs the whole suite.
assert_eq "TERRAFORM version" "$(in_engine terraform 'terraform version')" \
    "TF_CLI=terraform does not recurse into the shell function"

# Note: a test that sets TF_CLI via the environment cannot tell whether lib.sh
# exports it — the environment already carries it. The meaningful case is the
# defaulted one, covered in the next group.

#######################################
group "Dispatch reaches spawned verify.sh scripts"
#######################################

# The runner spawns each verify.sh as its own bash process. 19 of the 69
# checked-in verify scripts do not source lib.sh, so they can only inherit the
# dispatch through `export -f` — this is the mechanism that makes the fixtures
# engine-agnostic, and it is worth pinning.
CHILD_DIR="$(mktemp -d)"
trap 'rm -rf "$FAKE_BIN" "$CHILD_DIR"' EXIT

printf '#!/bin/bash\nset -e\nterraform output -raw thing\n' > "$CHILD_DIR/no-lib.sh"
printf '#!/bin/bash\nset -e\nsource "%s"\nget_output thing\n' "$LIB" > "$CHILD_DIR/with-lib.sh"
chmod +x "$CHILD_DIR/no-lib.sh" "$CHILD_DIR/with-lib.sh"

assert_eq "TOFU output -raw thing" "$(in_engine tofu "'$CHILD_DIR/no-lib.sh'")" \
    "a verify.sh that does NOT source lib.sh still reaches the selected engine"

assert_eq "TERRAFORM output -raw thing" "$(in_engine terraform "'$CHILD_DIR/no-lib.sh'")" \
    "the same script reaches terraform when that is selected"

assert_eq "TOFU output -raw thing" "$(in_engine tofu "'$CHILD_DIR/with-lib.sh'")" \
    "lib.sh's get_output helper routes through the selected engine"

# The defaulted case, and the reason lib.sh must `export TF_CLI` rather than
# only defaulting it. With TF_CLI unset, `: "${TF_CLI:=terraform}"` creates a
# plain shell variable; a child that inherits the exported dispatch function but
# not the variable runs `command "" ...` and dies with "command not found".
# That breaks the *default* Terraform-only path, so it must stay covered.
assert_eq "TERRAFORM output -raw thing" "$(in_engine "" "'$CHILD_DIR/no-lib.sh'")" \
    "with TF_CLI unset, a non-lib.sh child still resolves an engine (TF_CLI is exported)"

#######################################
group "Engine-derived paths"
#######################################

assert_eq "registry.terraform.io" "$(in_engine terraform 'tf_registry_host')" \
    "terraform resolves against registry.terraform.io"

assert_eq "registry.opentofu.org" "$(in_engine tofu 'tf_registry_host')" \
    "tofu resolves against registry.opentofu.org"

assert_eq "registry.terraform.io" "$(in_engine "" 'tf_registry_host')" \
    "registry host falls back to the terraform default when TF_CLI is unset"

assert_contains "$(in_engine tofu 'tf_cli_version')" "TOFU" \
    "the run header reports the selected engine's version"

#######################################
group "CLI config handling"
#######################################

# Regression guard. The harness used to write dev_overrides straight into
# ~/.terraformrc and delete it afterwards, which could destroy a developer's
# own config. It now writes a temp file and points TF_CLI_CONFIG_FILE at it.
assert_file_not_matches "$RUNNER" '^[^#]*>[[:space:]]*"?\$HOME/\.terraformrc' \
    "run-tests.sh never writes to ~/.terraformrc"

assert_file_not_matches "$RUNNER" '^[^#]*>[[:space:]]*"?\$HOME/\.tofurc' \
    "run-tests.sh never writes to ~/.tofurc"

assert_file_matches "$RUNNER" 'export TF_CLI_CONFIG_FILE=' \
    "run-tests.sh points TF_CLI_CONFIG_FILE at its own config (honoured by both engines)"

assert_file_matches "$RUNNER" 'dev_overrides' \
    "run-tests.sh still installs the provider via dev_overrides"

# restore_terraformrc restores a backup from a pre-change run...
HOME_DIR="$(mktemp -d)"
trap 'rm -rf "$FAKE_BIN" "$CHILD_DIR" "$HOME_DIR"' EXIT
printf 'ORIGINAL\n' > "$HOME_DIR/.terraformrc.oneuptime-e2e-backup"
env HOME="$HOME_DIR" bash -c "source '$LIB'; restore_terraformrc" > /dev/null 2>&1
assert_eq "ORIGINAL" "$(cat "$HOME_DIR/.terraformrc" 2>/dev/null)" \
    "restore_terraformrc restores a backup left by a pre-change run"

# ...and must never delete a config it did not create. Before the change this
# branch removed any ~/.terraformrc mentioning oneuptime/oneuptime, which would
# now hit a developer's own dev_overrides.
rm -f "$HOME_DIR/.terraformrc.oneuptime-e2e-backup"
printf 'provider_installation { dev_overrides { "oneuptime/oneuptime" = "/my/build" } }\n' \
    > "$HOME_DIR/.terraformrc"
env HOME="$HOME_DIR" bash -c "source '$LIB'; restore_terraformrc" > /dev/null 2>&1
assert_eq "0" "$([ -f "$HOME_DIR/.terraformrc" ] && echo 0 || echo 1)" \
    "restore_terraformrc leaves a developer's own ~/.terraformrc alone"

#######################################
group "Per-engine isolation"
#######################################

assert_file_matches "$RUNNER" 'INSTALL_DIR=.*tf_registry_host' \
    "the provider install path is keyed by engine, so runs cannot read each other's build"

assert_file_matches "$RUNNER" 'RANDOM_PROVIDER_DIR=.*\$TF_CLI' \
    "the random-provider download is per-engine (each resolves against its own registry)"

# The pre-downloaded provider tree must be planted whole. Copying one hard-coded
# registry host's subtree silently produced an empty provider dir under the
# other engine.
assert_file_not_matches "$RUNNER" '^[^#]*cp .*providers/registry\.(terraform\.io|opentofu\.org)' \
    "the runner does not copy a hard-coded registry host's provider subtree"

assert_file_matches "$CLEANUP" 'registry\.opentofu\.org/oneuptime' \
    "cleanup.sh removes the OpenTofu provider install"

assert_file_matches "$CLEANUP" 'registry\.terraform\.io/oneuptime' \
    "cleanup.sh removes the Terraform provider install"

assert_file_matches "$INDEX" 'TF_CLI=tofu' \
    "index.sh runs the OpenTofu pass as well"

#######################################
group "Random provider installation"
#######################################

# run-tests.sh installs hashicorp/random once per engine through
# tf_prepare_random_provider (lib.sh) and plants the result into each test. In
# CI that must come from the pinned mirror in TF_E2E_PROVIDER_MIRROR and never
# from a registry: OpenTofu's registry serves the provider from GitHub's
# release CDN, whose 500/504 bursts beat tofu's own retry three times in two
# weeks. Exercised against a fake engine whose `init` records the CLI config it
# was handed and leaves behind what a real init would, so these checks see
# exactly what the real engine is told.
assert_file_matches "$RUNNER" '^[^#]*tf_prepare_random_provider "\$RANDOM_PROVIDER_DIR" "\$RANDOM_PROVIDER_VERSION"' \
    "run-tests.sh installs hashicorp/random through tf_prepare_random_provider"

PROVIDER_WORK="$(mktemp -d)"
trap 'rm -rf "$FAKE_BIN" "$CHILD_DIR" "$HOME_DIR" "$PROVIDER_WORK"' EXIT

mkdir -p "$PROVIDER_WORK/bin"
cat > "$PROVIDER_WORK/bin/terraform" << 'EOF'
#!/bin/bash
case "$(basename "$0")" in
    tofu) host=registry.opentofu.org ;;
    *) host=registry.terraform.io ;;
esac
echo "$*" >> "$FAKE_ENGINE_LOG"
echo "${TF_CLI_CONFIG_FILE:-<unset>}" > "$FAKE_ENGINE_CONFIG_PATH"
[ -n "${TF_CLI_CONFIG_FILE:-}" ] && cp "$TF_CLI_CONFIG_FILE" "$FAKE_ENGINE_CONFIG"
version="$(sed -n 's/^ *version *= *"\(.*\)"$/\1/p' main.tf)"
mkdir -p ".terraform/providers/$host/hashicorp/random/$version/linux_amd64"
if [ "${FAKE_INIT_NO_LOCK:-0}" != 1 ]; then
    printf 'provider "%s/hashicorp/random" {\n  version     = "%s"\n}\n' "$host" "$version" > .terraform.lock.hcl
fi
# A failing init still leaves a complete-looking result behind, so only its
# exit status can tell the caller it failed.
[ "${FAKE_INIT_FAIL:-0}" = 1 ] && exit 1
exit 0
EOF
cp "$PROVIDER_WORK/bin/terraform" "$PROVIDER_WORK/bin/tofu"
chmod +x "$PROVIDER_WORK/bin/terraform" "$PROVIDER_WORK/bin/tofu"

# A packed-layout mirror holding both engines' zips, as the workflow stages it,
# and one holding only Terraform's.
MIRROR="$PROVIDER_WORK/mirror"
TF_ONLY_MIRROR="$PROVIDER_WORK/tf-only-mirror"
for host in registry.terraform.io registry.opentofu.org; do
    mkdir -p "$MIRROR/$host/hashicorp/random"
    echo zip > "$MIRROR/$host/hashicorp/random/terraform-provider-random_3.8.0_linux_amd64.zip"
done
mkdir -p "$TF_ONLY_MIRROR/registry.terraform.io/hashicorp/random"
echo zip > "$TF_ONLY_MIRROR/registry.terraform.io/hashicorp/random/terraform-provider-random_3.8.0_linux_amd64.zip"
MIRROR="$(cd "$MIRROR" && pwd)"
MIRROR_EXCLUDE='exclude = ["registry.terraform.io/hashicorp/random", "registry.opentofu.org/hashicorp/random"]'

# prepare_random <engine> <mirror, "" for unset>: runs tf_prepare_random_provider
# in a fresh bash, as run-tests.sh does. Sets PREP_STATUS and PREP_OUTPUT; what
# the engine saw is in $PROVIDER_WORK/engine.*.
prepare_random() {
    rm -rf "$PROVIDER_WORK/out" "$PROVIDER_WORK"/engine.*
    PREP_STATUS=0
    PREP_OUTPUT="$(env -u TF_E2E_PROVIDER_MIRROR ${2:+"TF_E2E_PROVIDER_MIRROR=$2"} TF_CLI="$1" \
        PATH="$PROVIDER_WORK/bin:$PATH" \
        FAKE_ENGINE_LOG="$PROVIDER_WORK/engine.log" \
        FAKE_ENGINE_CONFIG_PATH="$PROVIDER_WORK/engine.config-path" \
        FAKE_ENGINE_CONFIG="$PROVIDER_WORK/engine.tfrc" \
        bash -c "source '$LIB'; tf_prepare_random_provider '$PROVIDER_WORK/out' 3.8.0 linux_amd64" 2>&1)" ||
        PREP_STATUS=$?
}

engine_config() {
    cat "$PROVIDER_WORK/engine.tfrc" 2>/dev/null
}

for engine in terraform tofu; do
    prepare_random "$engine" "$MIRROR"
    if [ "$PREP_STATUS" -eq 0 ]; then
        pass "TF_CLI=${engine} with TF_E2E_PROVIDER_MIRROR set installs hashicorp/random"
    else
        fail "TF_CLI=${engine} with TF_E2E_PROVIDER_MIRROR set installs hashicorp/random" \
            "exit ${PREP_STATUS}: ${PREP_OUTPUT}"
    fi
    assert_contains "$(engine_config)" "path    = \"$MIRROR\"" \
        "TF_CLI=${engine}: init is pointed at the mirror as a filesystem_mirror"
    assert_contains "$(engine_config | sed -n '/^  direct {/,/^  }/p')" "$MIRROR_EXCLUDE" \
        "TF_CLI=${engine}: the registry is excluded for hashicorp/random, so a mirror miss cannot fall back to the network"
done

# The mirror lacks the zip for the engine being run: fail up front, naming the
# file, rather than running init against a config that cannot satisfy it.
prepare_random tofu "$TF_ONLY_MIRROR"
assert_eq "1" "$PREP_STATUS" \
    "a mirror without the running engine's zip fails the install"
assert_contains "$PREP_OUTPUT" "registry.opentofu.org/hashicorp/random/terraform-provider-random_3.8.0_linux_amd64.zip" \
    "...and names the file it expected"
assert_eq "0" "$([ -e "$PROVIDER_WORK/engine.log" ] && echo 1 || echo 0)" \
    "...without ever running the engine"

# run-tests.sh has changed directory before it gets here, so a relative mirror
# path would silently point somewhere else.
prepare_random terraform "relative/mirror"
assert_eq "1" "$PREP_STATUS" \
    "a relative TF_E2E_PROVIDER_MIRROR is refused"
assert_contains "$PREP_OUTPUT" "must be an absolute path" \
    "...saying why"

# Local runs: no mirror, so the engine downloads from its registry as before —
# with an empty harness-owned CLI config, never the developer's own.
prepare_random terraform ""
assert_eq "0" "$PREP_STATUS" \
    "without TF_E2E_PROVIDER_MIRROR, hashicorp/random is still installed"
assert_eq "$PROVIDER_WORK/out/random-provider.tfrc" "$(cat "$PROVIDER_WORK/engine.config-path" 2>/dev/null)" \
    "...with TF_CLI_CONFIG_FILE pointing at the harness's own config"
assert_eq "" "$(engine_config)" \
    "...which is empty, so the engine uses its default registry"

FAKE_INIT_FAIL=1 prepare_random terraform "$MIRROR"
assert_eq "1" "$PREP_STATUS" \
    "a failed init fails the install, even when it left a lock file behind"

FAKE_INIT_NO_LOCK=1 prepare_random terraform "$MIRROR"
assert_eq "1" "$PREP_STATUS" \
    "an init that leaves no lock file fails the install"

#######################################
group "Fixture contract"
#######################################

# `export -f` only crosses into bash children. A verify script with a /bin/sh
# or zsh shebang would silently run the real terraform binary and quietly test
# the wrong engine — a green run that proves nothing.
BAD_SHEBANG=""
while IFS= read -r script; do
    if [ "$(head -1 "$script")" != "#!/bin/bash" ]; then
        BAD_SHEBANG="$BAD_SHEBANG $script"
    fi
done < <(find "$TEST_DIR/tests" -name "verify*.sh")
assert_eq "" "$BAD_SHEBANG" \
    "every verify script is #!/bin/bash (required to inherit the dispatch function)"

# The runner makes a verify script executable before it runs it, so one
# committed without the executable bit still runs - and leaves a mode change
# in the working tree after every local run (01-label and 33-team-crud's
# verify-update.sh did). A checkout carries each file's committed mode, so
# this reads what git has.
NOT_EXECUTABLE=""
while IFS= read -r script; do
    if [ ! -x "$script" ]; then
        NOT_EXECUTABLE="$NOT_EXECUTABLE $script"
    fi
done < <(find "$TEST_DIR/tests" -name "verify*.sh")
assert_eq "" "$NOT_EXECUTABLE" \
    "every verify script is committed executable (mode 755)"

# The fixtures being identical across both runs is the compatibility claim. A
# fixture that names a binary tests one engine twice.
HARDCODED="$(grep -rlE '(^|[^a-zA-Z_-])tofu +(init|plan|apply|destroy|output|state|show|import|version)' \
    "$TEST_DIR/tests" 2>/dev/null)"
assert_eq "" "$HARDCODED" \
    "no fixture or verify script invokes 'tofu' directly"

HOSTED_SOURCE="$(grep -rlE '^[[:space:]]*source[[:space:]]*=.*registry\.(terraform\.io|opentofu\.org)' \
    "$TEST_DIR/tests" 2>/dev/null)"
assert_eq "" "$HOSTED_SOURCE" \
    "no fixture pins a provider source to a specific registry host"

#######################################
group "Import round trip"
#######################################

# run_import_phase imports each resource as import-ids.txt says, plans right
# after the import, and lets that plan change only what import-settles.txt
# names. Its two helpers are pure enough to run here: they are read out of
# run-tests.sh (which runs the whole suite when executed) and called against
# a canned state and a canned plan, with `terraform show` faked.
IMPORT_HELPERS="$(sed -n '/^import_id_for() {/,/^}/p; /^planned_changes() {/,/^}/p' "$RUNNER")"
assert_contains "$IMPORT_HELPERS" "planned_changes() {" \
    "run-tests.sh defines planned_changes"
assert_contains "$IMPORT_HELPERS" "import_id_for() {" \
    "run-tests.sh defines import_id_for"

IMPORT_DIR="$(mktemp -d)"
cat > "$IMPORT_DIR/import-ids.txt" <<'IDS'
# A comment is no address.
oneuptime_team_member.me {team_id}/{user_email}
oneuptime_monitor_team_owner.sre {monitor_id}/{team_id}
oneuptime_escalation_rule_user.empty {on_call_duty_policy_escalation_rule_id}/{user_email}
IDS
IMPORT_STATE='{"values":{"root_module":{"resources":[
  {"address":"oneuptime_team_member.me","values":{"id":"m-1","team_id":"t-1","user_email":"alice@example.com"}},
  {"address":"oneuptime_monitor_team_owner.sre","values":{"id":"o-1","monitor_id":"mon-1","team_id":"t-1"}},
  {"address":"oneuptime_escalation_rule_user.empty","values":{"id":"e-1","on_call_duty_policy_escalation_rule_id":"r-1","user_email":null}},
  {"address":"oneuptime_monitor.api","values":{"id":"mon-1"}}
]}}}'

import_id() { # address
    bash -c "$IMPORT_HELPERS"'
        import_id_for "$1" "$2" "$3"' _ "$IMPORT_DIR" "$1" "$IMPORT_STATE" 2>/dev/null
}

assert_eq "t-1/alice@example.com" "$(import_id oneuptime_team_member.me)" \
    "import-ids.txt imports a membership by its team and the person's address"
assert_eq "mon-1/t-1" "$(import_id oneuptime_monitor_team_owner.sre)" \
    "import-ids.txt imports an owner team by its monitor and team"
assert_eq "mon-1" "$(import_id oneuptime_monitor.api)" \
    "an address import-ids.txt does not list imports by its id"
if import_id oneuptime_escalation_rule_user.empty >/dev/null; then
    fail "an import id naming an empty attribute fails" "import_id_for succeeded"
else
    pass "an import id naming an empty attribute fails"
fi

# A plan right after an import, as `terraform show -json` writes it.
cat > "$IMPORT_DIR/plan.json" <<'PLAN'
{"resource_changes":[
  {"address":"oneuptime_on_call_schedule_layer.layer","change":{"actions":["update"],
    "before":{"name":"Layer","restriction_times":"{\"a\":1,\"b\":[]}","updated_at":"x"},
    "after":{"name":"Layer","restriction_times":"{\"a\":1}"},
    "after_unknown":{"updated_at":true}}},
  {"address":"oneuptime_status_page_private_user.user","change":{"actions":["update"],
    "before":{"email":"a@b.c","password":null},
    "after":{"email":"a@b.c","password":"hunter2"},
    "before_sensitive":{"password":true},"after_sensitive":{"password":true}}},
  {"address":"oneuptime_monitor.only_unknowns","change":{"actions":["update"],
    "before":{"updated_at":"x"},"after":{},"after_unknown":{"updated_at":true}}},
  {"address":"oneuptime_probe.replaced","change":{"actions":["delete","create"],
    "before":{"key":"k"},"after":{"key":"k"}}},
  {"address":"oneuptime_label.unchanged","change":{"actions":["no-op"],"before":{"name":"a"},"after":{"name":"a"}}},
  {"address":"data.oneuptime_user.me","change":{"actions":["read"],"before":null,"after":{"id":"u"}}}
]}
PLAN

CHANGES="$(bash -c "$IMPORT_HELPERS"'
    terraform() { if [ "$1 $2" = "show -json" ]; then cat "$3"; fi; }
    planned_changes "$1"' _ "$IMPORT_DIR/plan.json" 2>/dev/null)"

assert_contains "$CHANGES" 'oneuptime_on_call_schedule_layer.layer restriction_times: "{\"a\":1,\"b\":[]}" -> "{\"a\":1}"' \
    "planned_changes names each attribute a change sets, with its values"
assert_contains "$CHANGES" "oneuptime_status_page_private_user.user password: (sensitive)" \
    "planned_changes masks a sensitive value"
assert_contains "$CHANGES" "oneuptime_monitor.only_unknowns (updated)" \
    "an update that only leaves values (known after apply) is still a change"
assert_contains "$CHANGES" "oneuptime_probe.replaced (replaced)" \
    "a replacement is a change"
if grep -qE 'updated_at|layer name|oneuptime_label.unchanged|data\.oneuptime_user' <<<"$CHANGES"; then
    fail "planned_changes leaves out what does not change" "got: $CHANGES"
else
    pass "planned_changes leaves out what does not change"
fi
if grep -qF "hunter2" <<<"$CHANGES"; then
    fail "planned_changes never prints a sensitive value" "got: $CHANGES"
else
    pass "planned_changes never prints a sensitive value"
fi
rm -rf "$IMPORT_DIR"

# The plan right after the import is the gate: no blanket settling apply
# before it, and a change import-settles.txt does not name fails the test.
assert_file_matches "$RUNNER" 'plan -detailed-exitcode -input=false -out="\$plan_file"' \
    "the runner plans right after the import"
assert_file_matches "$RUNNER" "the plan right after import changes what nothing changed" \
    "a change right after the import fails the test"
assert_file_matches "$RUNNER" 'apply -input=false -auto-approve "\$plan_file"' \
    "only the plan of what import-settles.txt names is applied"
assert_file_not_matches "$RUNNER" '^[[:space:]]*if ! terraform apply -input=false -auto-approve > /dev/null 2>&1; then' \
    "no settling apply runs before the post-import plan is checked"

# Every import-settles.txt line names an address and an attribute, and says
# why the API never sends it back.
BAD_SETTLES=""
while IFS= read -r settles; do
    while IFS= read -r line; do
        case "$line" in
            ""|\#*) continue ;;
        esac
        if ! grep -qE '^oneuptime_[a-z0-9_]+\.[a-z0-9_]+ [a-z0-9_]+[[:space:]]+# .+' <<<"$line"; then
            BAD_SETTLES="$BAD_SETTLES $settles: '$line'"
        fi
    done < "$settles"
done < <(find "$TEST_DIR/tests" -name "import-settles.txt")
assert_eq "" "$BAD_SETTLES" \
    "every import-settles.txt line is '<address> <attribute>  # why the API never sends it back'"

# Every import-ids.txt line names an address and an import id of {attribute}s.
BAD_IDS=""
while IFS= read -r ids; do
    while IFS= read -r line; do
        case "$line" in
            ""|\#*) continue ;;
        esac
        if ! grep -qE '^oneuptime_[a-z0-9_]+\.[a-z0-9_]+ [^ ]*\{[a-z0-9_]+\}[^ ]*$' <<<"$line"; then
            BAD_IDS="$BAD_IDS $ids: '$line'"
        fi
    done < "$ids"
done < <(find "$TEST_DIR/tests" -name "import-ids.txt")
assert_eq "" "$BAD_IDS" \
    "every import-ids.txt line is '<address> <import id of {attribute}s>'"

#######################################
group "CI workflow contract"
#######################################

if [ ! -f "$WORKFLOW" ]; then
    fail "workflow exists" "$WORKFLOW not found"
else
    # Both engines are installed by hand rather than through
    # hashicorp/setup-terraform / opentofu/setup-opentofu, which download from
    # an external host with no retry and inject a wrapper (below). The release
    # archives stay the first source.
    assert_file_matches "$WORKFLOW" 'releases\.hashicorp\.com/terraform/' \
        "the workflow installs Terraform from its release archive"

    assert_file_matches "$WORKFLOW" 'github\.com/opentofu/opentofu/releases' \
        "the workflow installs OpenTofu from its release archive"

    # The real binaries must land on PATH (not a wrapper). Installing them
    # directly is also what removes the stdout-buffering wrapper the setup
    # actions inject, which used to break command substitution and
    # -detailed-exitcode — so the actions must not be reintroduced.
    assert_file_matches "$WORKFLOW" 'install -m 0755 .*/usr/local/bin/terraform' \
        "the Terraform binary is installed on PATH"

    assert_file_matches "$WORKFLOW" 'install -m 0755 .*/usr/local/bin/tofu' \
        "the OpenTofu binary is installed on PATH"

    assert_file_not_matches "$WORKFLOW" 'uses: *hashicorp/setup-terraform' \
        "the wrapper-injecting Terraform setup action is not used"

    assert_file_not_matches "$WORKFLOW" 'uses: *opentofu/setup-opentofu' \
        "the wrapper-injecting OpenTofu setup action is not used"

    # Retrying the downloads was not enough: GitHub's release CDN answers
    # 500/504 in bursts longer than any per-step retry (on 2026-09-21 it failed
    # "Setup OpenTofu" on master after ~54s of retries). The engines and the
    # random provider now come from the Actions cache, keyed on sha256 pins
    # checked into the workflow, and are only downloaded — by
    # Scripts/GHA/fetch_pinned_artifact.sh, which verifies every copy against
    # its pin — on a cache miss. Each check below is one leg of that.
    FETCH_STEP="$(workflow_steps_with 'fetch_pinned_artifact\.sh')"
    CACHE_RESTORE_STEP="$(workflow_steps_with 'uses: *actions/cache/restore@')"
    CACHE_SAVE_STEP="$(workflow_steps_with 'uses: *actions/cache/save@')"
    CACHE_PATH="$(step_value "$CACHE_RESTORE_STEP" path)"
    CACHE_KEY="$(step_value "$CACHE_RESTORE_STEP" key)"

    if [ -n "$CACHE_PATH" ] && [ -n "$CACHE_KEY" ] && [ -n "$FETCH_STEP" ]; then
        pass "the engines and providers are restored from the Actions cache before any download"
    else
        fail "the engines and providers are restored from the Actions cache before any download" \
            "expected an actions/cache/restore step with a path and key (got path='${CACHE_PATH}', key='${CACHE_KEY}') and a step running fetch_pinned_artifact.sh"
    fi

    for pin in TERRAFORM_SHA256 TOFU_SHA256 \
        RANDOM_PROVIDER_TERRAFORM_REGISTRY_SHA256 RANDOM_PROVIDER_OPENTOFU_REGISTRY_SHA256; do
        if ! grep -Eq "^ +${pin}: \"?[0-9a-f]{64}\"?$" "$WORKFLOW"; then
            fail "$pin is pinned and enforced" "no '${pin}: <64 hex chars>' line in the job env"
        elif ! grep -qF -- "--sha256 \"\$${pin}\"" <<<"$FETCH_STEP"; then
            fail "$pin is pinned and enforced" "the fetch_pinned_artifact.sh step never passes --sha256 \"\$${pin}\""
        elif ! grep -qF -- "env.${pin}" <<<"$CACHE_KEY"; then
            fail "$pin is pinned and enforced" "the cache key '${CACHE_KEY}' does not include env.${pin}, so a new pin would restore the old file"
        else
            pass "$pin is pinned in the job env, keys the cache, and is checked by fetch_pinned_artifact.sh"
        fi
    done

    # A hand-rolled download next to the pinned one would reintroduce exactly
    # the per-run CDN dependency (and the unverified binary) this replaced.
    assert_file_not_matches "$WORKFLOW" '^[^#]*(curl|wget)[^#]*(releases\.hashicorp\.com|github\.com/[^ ]*/releases|packages\.opentofu\.org)' \
        "no engine or provider is downloaded outside fetch_pinned_artifact.sh"

    # On a miss the engines have a second source that is not a GitHub release
    # asset, so a CDN outage alone cannot fail a cold run.
    assert_contains "$FETCH_STEP" 'deb:./usr/bin/tofu "https://packages.opentofu.org/' \
        "OpenTofu falls back to its own package repository, off GitHub's release CDN"

    assert_contains "$FETCH_STEP" 'deb:./usr/bin/terraform "https://apt.releases.hashicorp.com/' \
        "Terraform falls back to HashiCorp's apt repository"

    assert_eq "$CACHE_PATH" "$(step_value "$FETCH_STEP" PINNED_DIR)" \
        "the fetch step fills the directory the cache restores and saves"

    assert_eq "$CACHE_PATH" "$(step_value "$CACHE_SAVE_STEP" path)" \
        "the cache is saved from the same path it is restored to"

    # Under the key the restore computed, so the two cannot drift apart and
    # leave every run missing the entry the previous one saved.
    CACHE_RESTORE_ID="$(step_value "$CACHE_RESTORE_STEP" id)"
    assert_eq "\${{ steps.${CACHE_RESTORE_ID:-<no id>}.outputs.cache-primary-key }}" \
        "$(step_value "$CACHE_SAVE_STEP" key)" \
        "the cache is saved under the key the restore step computed"

    # Saved straight away on a miss, not by a post step that only runs when the
    # whole job passes — otherwise a red run never fills the cache.
    assert_contains "$CACHE_SAVE_STEP" "cache-hit != 'true'" \
        "the cache is saved as soon as a restore misses"

    RESTORE_AT="$(first_line "$WORKFLOW" 'uses: *actions/cache/restore@')"
    FETCH_AT="$(first_line "$WORKFLOW" 'fetch_pinned_artifact\.sh')"
    SAVE_AT="$(first_line "$WORKFLOW" 'uses: *actions/cache/save@')"
    INSTALL_AT="$(first_line "$WORKFLOW" 'install -m 0755 .*/usr/local/bin/terraform')"
    if [ "$RESTORE_AT" -gt 0 ] && [ "$RESTORE_AT" -lt "$FETCH_AT" ] &&
        [ "$FETCH_AT" -lt "$SAVE_AT" ] && [ "$SAVE_AT" -lt "$INSTALL_AT" ]; then
        pass "restore, verify-or-fetch, save and install run in that order"
    else
        fail "restore, verify-or-fetch, save and install run in that order" \
            "restore@${RESTORE_AT} fetch@${FETCH_AT} save@${SAVE_AT} install@${INSTALL_AT}"
    fi

    # The random provider zips are staged as a packed provider mirror — one per
    # engine's registry host — which both test runs point run-tests.sh at.
    assert_contains "$FETCH_STEP" '${PINNED_DIR}/provider-mirror/registry.terraform.io/hashicorp/random' \
        "Terraform's hashicorp/random is staged in the mirror under registry.terraform.io"

    assert_contains "$FETCH_STEP" '${PINNED_DIR}/provider-mirror/registry.opentofu.org/hashicorp/random' \
        "OpenTofu's hashicorp/random is staged in the mirror under registry.opentofu.org"

    for engine in terraform tofu; do
        assert_eq "${CACHE_PATH}/provider-mirror" \
            "$(step_value "$(workflow_steps_with "^ +TF_CLI: ${engine}\$")" TF_E2E_PROVIDER_MIRROR)" \
            "the TF_CLI=${engine} run is pointed at the cached provider mirror (TF_E2E_PROVIDER_MIRROR)"
    done

    # The version the mirror holds must be the one the runner asks for, or the
    # runner fails before its first test. Caught here in seconds instead.
    WORKFLOW_RANDOM="$(sed -nE 's/^ +RANDOM_PROVIDER_VERSION: *"?([^"]*)"?$/\1/p' "$WORKFLOW")"
    RUNNER_RANDOM="$(sed -nE 's/^RANDOM_PROVIDER_VERSION="([^"]*)"$/\1/p' "$RUNNER")"
    if [ -n "$RUNNER_RANDOM" ] && [ "$WORKFLOW_RANDOM" = "$RUNNER_RANDOM" ]; then
        pass "the workflow stages the hashicorp/random version run-tests.sh requires ($RUNNER_RANDOM)"
    else
        fail "the workflow stages the hashicorp/random version run-tests.sh requires" \
            "workflow RANDOM_PROVIDER_VERSION='${WORKFLOW_RANDOM}', run-tests.sh RANDOM_PROVIDER_VERSION='${RUNNER_RANDOM}'"
    fi

    # `npm run dev` → prerun → configure.sh downloads gomplate from the same
    # CDN unless it is already on PATH; the composite action puts the pinned,
    # cached copy there. It reads configure.sh, so it needs the checkout.
    CHECKOUT_AT="$(first_line "$WORKFLOW" 'uses: *actions/checkout@')"
    GOMPLATE_AT="$(first_line "$WORKFLOW" 'uses: *\./\.github/actions/setup-gomplate')"
    DEV_AT="$(first_line "$WORKFLOW" 'npm run dev')"
    if [ "$GOMPLATE_AT" -gt "$CHECKOUT_AT" ] && [ "$DEV_AT" -gt "$GOMPLATE_AT" ] && [ "$CHECKOUT_AT" -gt 0 ]; then
        pass "gomplate is set up from the pinned cache after checkout and before npm run dev"
    else
        fail "gomplate is set up from the pinned cache after checkout and before npm run dev" \
            "checkout@${CHECKOUT_AT} setup-gomplate@${GOMPLATE_AT} npm-run-dev@${DEV_AT}"
    fi

    # Every image the bring-up builds starts FROM a public.ecr.aws Node image,
    # and public.ecr.aws serves anonymous pullers from one data quota that a
    # busy CI window exhausts. When it is gone the compose build dies before
    # building anything, on every attempt (run 36471665086). What gets past it
    # is Scripts/GHA/warm_base_images.sh seeding those images into the local
    # store first, from Docker Hub if need be. It reads the FROM lines of the
    # rendered Dockerfiles, and a fresh checkout has none until `npm run
    # prerun` renders them, which takes gomplate. So prerun has to run after
    # gomplate is set up and before the first warm-up. Both are found as
    # command_lines positions, so they are ordered even when they share a line.
    WARM_AT="$(command_at 'warm_base_images.sh')"
    PRERUN_AT="$(command_at 'npm run prerun')"
    if [ "${PRERUN_AT% *}" -gt "$GOMPLATE_AT" ] && [ "${WARM_AT% *}" -gt 0 ] && precedes "$PRERUN_AT" "$WARM_AT"; then
        pass "the Dockerfiles are rendered (npm run prerun) after gomplate is set up and before the base images are warmed"
    else
        fail "the Dockerfiles are rendered (npm run prerun) after gomplate is set up and before the base images are warmed" \
            "setup-gomplate@${GOMPLATE_AT} npm-run-prerun@${PRERUN_AT/ /:} warm_base_images.sh@${WARM_AT/ /:}"
    fi

    # And it has to warm the right images, before `npm run dev` builds them:
    # those of each service the bring-up names, read from the compose file that
    # builds them. A service added to --services without its Dockerfile in a
    # warm-up would build straight from ECR again, and so would one whose
    # Dockerfile is warmed only after the bring-up. Which FROM lines count as
    # ECR is base_images.sh's answer, the same one the warm script acts on. A
    # service with no build section pulls its image, and one built from no ECR
    # image has nothing to warm, but at least one service has to be found
    # building from ECR: nothing found means this read nothing, whether the
    # compose file, the --services flag or base_images.sh changed shape, and
    # would pass with nothing warmed at all.
    #
    # What the named services depend_on (postgres, valkey, clickhouse) comes up
    # with them, but pulls its image and builds nothing, so it is not followed
    # here. Tests/Ops/KubernetesAiAgentRelease.test.js reads the same bring-up
    # with depends_on followed, and fails too if a dependency ever builds from
    # a Dockerfile this step does not warm.
    # shellcheck source=Scripts/GHA/base_images.sh
    source "$REPO_ROOT/Scripts/GHA/base_images.sh"
    DEV_SERVICES="$(sed -nE 's/^[^#]*npm run dev --services="([^"]*)".*/\1/p' "$WORKFLOW" | head -1)"
    DEV_POSITION="$(command_at 'npm run dev')"
    WARM_CALLS="$(warm_calls)"
    if ! declare -F collect_ecr_base_images > /dev/null; then
        fail "Scripts/GHA/base_images.sh defines collect_ecr_base_images, which the warm-up checks read" \
            "sourcing it left no such function, so no Dockerfile's base images could be read"
    else
        BUILT_SERVICES=0
        ECR_SERVICES=0
        for service in $DEV_SERVICES; do
            DOCKERFILE="$(compose_dockerfile "$service")"
            [ -n "$DOCKERFILE" ] || continue
            BUILT_SERVICES=$((BUILT_SERVICES + 1))
            CHECK="the base images of \`${service}\` (${DOCKERFILE}) are warmed before the bring-up builds it"
            # prerun renders most Dockerfiles from a Dockerfile.tpl beside them,
            # so a checkout may hold only the template. No template renders the
            # image a FROM line names (the App's `{{ if }}` blocks only choose
            # between its stages), so either one names the same base images.
            SOURCE="$REPO_ROOT/${DOCKERFILE#./}"
            [ -f "$SOURCE" ] || SOURCE="${SOURCE}.tpl"
            if [ ! -f "$SOURCE" ]; then
                fail "$CHECK" "$(basename "$DEV_COMPOSE") builds it from ${DOCKERFILE}, which does not exist, nor does a .tpl for it"
                continue
            fi
            if ! ECR_IMAGES="$(collect_ecr_base_images "$SOURCE")"; then
                fail "$CHECK" "collect_ecr_base_images failed on ${SOURCE#"$REPO_ROOT"/}"
                continue
            fi
            [ -n "$ECR_IMAGES" ] || continue
            ECR_SERVICES=$((ECR_SERVICES + 1))
            WARMED_AT=""
            WARMED_BEFORE=0
            while read -r warm_line warm_column warmed; do
                [ "$warmed" = "$DOCKERFILE" ] || continue
                WARMED_AT="${WARMED_AT}${WARMED_AT:+,}${warm_line}:${warm_column}"
                if precedes "$warm_line $warm_column" "$DEV_POSITION"; then
                    WARMED_BEFORE=1
                fi
            done <<<"$WARM_CALLS"
            if [ -z "$WARMED_AT" ]; then
                fail "$CHECK" "no warm_base_images.sh call in $(basename "$WORKFLOW") names ${DOCKERFILE}"
            elif [ "$WARMED_BEFORE" -eq 0 ]; then
                fail "$CHECK" "it is warmed only after the bring-up builds it: warm_base_images.sh@${WARMED_AT} npm-run-dev@${DEV_POSITION/ /:}"
            else
                pass "$CHECK"
            fi
        done
        if [ "$ECR_SERVICES" -eq 0 ]; then
            fail "the bring-up is found building at least one image FROM public.ecr.aws, which the checks above read" \
                "of the services '${DEV_SERVICES}' named by npm run dev --services, $(basename "$DEV_COMPOSE") builds ${BUILT_SERVICES}, and base_images.sh finds a public.ecr.aws FROM line in none of them"
        fi
    fi

    # nick-fields/retry runs its `command` with `bash -c`, without the -e a
    # `run:` step gets, so each line of a multi-line command runs whatever the
    # line before it did. The bring-up used to be `npm run dev` and `npm run
    # status-check` on two lines, and when the build died on the 429 above,
    # status-check still spent five minutes on HTTP 000 before the attempt
    # failed, on all three attempts, with the build's error far up the log. So
    # run the command the way the action does, with an npm that only logs what
    # it is asked to run and fails `npm run dev` on request, and nothing else on
    # PATH so no real tool is reached: a failed build has to end the attempt
    # there, with its exit code, and a good one has to go on to status-check,
    # or this proves nothing.
    BRINGUP_COMMAND="$(step_script "$(workflow_steps_with 'npm run dev --services=')" command)"
    FAKE_NPM="$(mktemp -d)"
    trap 'rm -rf "$FAKE_BIN" "$CHILD_DIR" "$HOME_DIR" "$PROVIDER_WORK" "$FAKE_NPM"' EXIT
    printf '#!/bin/bash\necho "npm $*" >> "$NPM_LOG"\nif [ "$1 $2" = "run dev" ]; then exit "$DEV_EXIT"; fi\n' \
        > "$FAKE_NPM/npm"
    chmod +x "$FAKE_NPM/npm"
    bring_up() { # exit code of `npm run dev`
        : > "$FAKE_NPM/log"
        env PATH="$FAKE_NPM" NPM_LOG="$FAKE_NPM/log" DEV_EXIT="$1" \
            "$BASH" -c "$BRINGUP_COMMAND" > /dev/null 2>&1
        printf 'exit %s: %s' "$?" "$(paste -sd ';' "$FAKE_NPM/log")"
    }
    assert_eq "exit 17: npm run dev --services=${DEV_SERVICES}" "$(bring_up 17)" \
        "a bring-up attempt whose build fails ends there, with the build's exit code, before status-check"
    assert_eq "exit 0: npm run dev --services=${DEV_SERVICES};npm run status-check" "$(bring_up 0)" \
        "a bring-up attempt whose build succeeds goes on to status-check"

    # The bring-up starts the App in dev mode, where a watcher per frontend
    # builds its frontend again, the five at once beside the API's first boot,
    # and holds it in memory: more than the runner's 16 GB, and the job lost
    # its runner in "Start OneUptime services". ONEUPTIME_DEV_WATCH_FRONTENDS
    # set to false starts none (packages/App/scripts/dev.sh), in the step's
    # env or else the job's (six spaces in) or the workflow's (two);
    # Tests/Ops/DevFrontendWatchers.test.js holds dev.sh and the dev compose
    # file to it.
    WATCH_FRONTENDS="$(step_value "$(workflow_steps_with 'npm run dev --services=')" ONEUPTIME_DEV_WATCH_FRONTENDS)"
    for indent in '      ' '  '; do
        [ -z "$WATCH_FRONTENDS" ] || break
        WATCH_FRONTENDS="$(sed -nE "s/^${indent}ONEUPTIME_DEV_WATCH_FRONTENDS:[[:space:]]*//p" "$WORKFLOW" | head -1)"
    done
    assert_eq "false" "$(tr -d "\"'" <<<"$WATCH_FRONTENDS")" \
        "the bring-up starts the App without its frontend watchers (ONEUPTIME_DEV_WATCH_FRONTENDS=false)"

    assert_file_matches "$WORKFLOW" 'TF_CLI: terraform' \
        "the workflow runs the suite against Terraform"

    assert_file_matches "$WORKFLOW" 'TF_CLI: tofu' \
        "the workflow runs the suite against OpenTofu"

    RUN_COUNT="$(grep -cE '^ +run: \./packages/E2E/Terraform/e2e-tests/scripts/run-tests\.sh' "$WORKFLOW")"
    assert_eq "2" "$RUN_COUNT" \
        "the suite is invoked exactly twice — once per engine"
fi

#######################################
# Summary
#######################################

printf '\n==========================================\n'
printf 'Harness self-test: %d passed, %d failed\n' "$PASSED" "$FAILED"
printf '==========================================\n'

exit "$FAILED"
