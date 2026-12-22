#!/usr/bin/env bash
#
# Runs the E2E suite (packages/E2E/Tests) against the Rust app image in place
# of oneuptime/app, as .github/workflows/test-release.yaml's test-e2e-test-saas
# job runs it against the Node one: the same compose files and settings, the
# Node release's images for everything else, and the suite's own image.
#
#   bash Scripts/RustE2E/run.sh                              # build the image, run, tear down
#   RUST_APP_IMAGE=my/app:tag bash Scripts/RustE2E/run.sh    # an image built already
#   E2E_WORKERS=8 bash Scripts/RustE2E/run.sh                # sooner, on a big machine
#   E2E_APP=node E2E_SPECS="Tests/Home" bash Scripts/RustE2E/run.sh   # the Node app, as a baseline
#
# It prints, and writes to $RUST_E2E_WORK_DIR/summary.md, each spec's result
# (pass, fail with its first failing test's first error line, or skipped) and
# the counts per folder.
#
# Settings (environment):
#   RUST_APP_IMAGE        the Rust app image; built from rust/Dockerfile.app when unset
#   E2E_APP=node          run the Node app (oneuptime/app:$E2E_APP_TAG) instead, to tell
#                         the Rust app's failures from the environment's
#   E2E_APP_TAG           the Node release's images for the rest of the stack and
#                         the suite (default enterprise-<package.json version>-test-amd64);
#                         the suite's specs are the ones in ghcr.io/oneuptime/e2e:<tag>
#   E2E_PROJECT           the compose project name (default ourustappe2e)
#   E2E_PROJECTS          Playwright projects (default chromium; CI runs chromium firefox)
#   E2E_SPECS             spec files or folders to run, e.g. "Tests/Home Tests/App/SingleSignOn.spec.ts"
#   E2E_GREP              only the tests whose titles match
#   E2E_SHARD             a shard of the suite, as CI's matrix gives it (e.g. 1/4)
#   E2E_RETRIES           retries of a failing test (default the suite's own, 2)
#   E2E_WORKERS           tests run at once (default the suite's own, 1; its specs make
#                         their own accounts, so more finish a red run sooner)
#   E2E_TIMEOUT_MS        a test's time limit (default the suite's own, 240000)
#   E2E_PULL=true         pull the release's images first, the suite's among them, so
#                         they are the latest of their tag and match one another
#   RUST_E2E_WORK_DIR     where the settings, logs and report go (default a new
#                         directory under ${TMPDIR:-/tmp})
#   RUST_E2E_KEEP=true    leave the stack running at the end
#
# Ports 80, 127.0.0.1:8443, 127.0.0.1:5400 and 127.0.0.1:8189 must be free, as in CI.

set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root"

version="$(node -p "require('./package.json').version" 2>/dev/null || echo "")"
E2E_APP_TAG="${E2E_APP_TAG:-enterprise-${version}-test-amd64}"
E2E_PROJECT="${E2E_PROJECT:-ourustappe2e}"
E2E_PROJECTS="${E2E_PROJECTS:-chromium}"
E2E_APP="${E2E_APP:-rust}"
RUST_E2E_WORK_DIR="${RUST_E2E_WORK_DIR:-$(mktemp -d "${TMPDIR:-/tmp}/rust-e2e.XXXXXX")}"
mkdir -p "$RUST_E2E_WORK_DIR/report"

log() {
    printf '[rust-e2e] %s\n' "$*" >&2
}

for port in 80 8443 5400 8189; do
    if ss -ltnH "( sport = :$port )" 2>/dev/null | grep -q .; then
        log "port $port is taken; the stack needs it free, as in CI"
        exit 1
    fi
done

# The Rust app image.
if [ "$E2E_APP" = "node" ]; then
    RUST_APP_IMAGE="oneuptime/app:$E2E_APP_TAG"
elif [ -z "${RUST_APP_IMAGE:-}" ]; then
    RUST_APP_IMAGE="oneuptime/app-rust:e2e-$(git rev-parse --short HEAD)"
    log "building $RUST_APP_IMAGE from rust/Dockerfile.app"
    docker build -f rust/Dockerfile.app -t "$RUST_APP_IMAGE" \
        --build-arg APP_VERSION="$version" \
        --build-arg GIT_SHA="$(git rev-parse HEAD)" .
fi
export RUST_APP_IMAGE

# config.env, as CI writes it: the example merged and its secrets made
# (npm run prerun's configure.sh), billing on with the cloud settings
# (Tests/Scripts/enable-billing-env-var.sh), the enterprise test release's
# images, and the switches the suite needs. Written in the work directory,
# so a config.env of your own is left alone.
config_dir="$RUST_E2E_WORK_DIR/config"
mkdir -p "$config_dir"
cp config.example.env config.cloud.example.env "$config_dir/"
touch "$config_dir/config.env"
(
    cd "$config_dir"
    node "$repo_root/Scripts/Install/MergeEnvTemplate.js" >/dev/null
    node "$repo_root/Scripts/Install/ReplacePlaceholderSecrets.js" >/dev/null
    bash "$repo_root/Tests/Scripts/enable-billing-env-var.sh"
)
config_env="$config_dir/config.env"
set_setting() {
    local name="$1" value="$2"
    if grep -q "^${name}=" "$config_env"; then
        sed -i "s|^${name}=.*|${name}=${value}|" "$config_env"
    else
        printf '%s=%s\n' "$name" "$value" >>"$config_env"
    fi
}
# CI injects the Stripe account's keys and plans from its secrets; there are
# none here, so the specs that pay fail on either app.
for name in BILLING_PUBLIC_KEY BILLING_PRIVATE_KEY BILLING_WEBHOOK_SECRET \
    SUBSCRIPTION_PLAN_BASIC SUBSCRIPTION_PLAN_GROWTH SUBSCRIPTION_PLAN_SCALE \
    SUBSCRIPTION_PLAN_ENTERPRISE; do
    if [ -z "$(grep "^${name}=" "$config_env" | cut -d= -f2-)" ]; then
        set_setting "$name" "not-set-for-local-e2e"
    fi
done
set_setting APP_TAG "$E2E_APP_TAG"
set_setting EXPOSE_VERIFICATION_CODE_IN_API_RESPONSE_FOR_E2E true
set_setting SESSION_REPLAY_ENABLED_BY_DEFAULT true
set_setting STATUS_PAGE_HTTPS_PORT 127.0.0.1:8443

set -a
# shellcheck disable=SC1090
source "$config_env"
set +a
export APP_TAG="$E2E_APP_TAG"
export RUST_E2E_REPORT_DIR="$RUST_E2E_WORK_DIR/report"

stack_files=(-f docker-compose.yml -f packages/E2E/docker-compose.billing.yml
    -f packages/E2E/docker-compose.e2e-clickhouse.yml)
if [ "$E2E_APP" != "node" ]; then
    stack_files+=(-f Scripts/RustE2E/docker-compose.rust-app.yml)
fi
e2e_files=(-f docker-compose.yml -f packages/E2E/docker-compose.e2e.yml
    -f Scripts/RustE2E/docker-compose.e2e-report.yml)

teardown() {
    docker compose -p "$E2E_PROJECT" "${stack_files[@]}" logs --no-color app \
        >"$RUST_E2E_WORK_DIR/app.log" 2>&1 || true
    docker compose -p "$E2E_PROJECT" "${stack_files[@]}" logs --no-color \
        >"$RUST_E2E_WORK_DIR/stack.log" 2>&1 || true
    if [ "${RUST_E2E_KEEP:-false}" = "true" ]; then
        log "the stack is left running (project $E2E_PROJECT)"
        return
    fi
    docker compose -p "$E2E_PROJECT" "${e2e_files[@]}" rm -sfv e2e >/dev/null 2>&1 || true
    docker compose -p "$E2E_PROJECT" "${stack_files[@]}" down -v --remove-orphans >/dev/null 2>&1 || true
}
trap teardown EXIT

if [ "${E2E_PULL:-false}" = "true" ]; then
    log "pulling the $APP_TAG images"
    docker compose -p "$E2E_PROJECT" "${stack_files[@]}" pull --ignore-pull-failures --quiet
    docker compose -p "$E2E_PROJECT" "${e2e_files[@]}" pull --quiet e2e
fi

log "starting the stack (project $E2E_PROJECT, app $RUST_APP_IMAGE, the rest $APP_TAG)"
docker compose -p "$E2E_PROJECT" "${stack_files[@]}" up --remove-orphans -d

log "waiting for the app through the ingress (http://localhost/status/ready)"
deadline=$((SECONDS + 1200))
until curl -fsS -o /dev/null http://localhost/status/ready; do
    if [ "$SECONDS" -ge "$deadline" ]; then
        log "the app was not ready in 20 minutes"
        exit 1
    fi
    sleep 5
done

# The suite's own limits unless asked otherwise (Harness/NavigationBudget.spec.ts
# checks the test timeout against the navigation timeout); no limit on the
# whole run, which CI splits into shards.
playwright_args="--global-timeout=0"
if [ -n "${E2E_RETRIES:-}" ]; then
    playwright_args="$playwright_args --retries=${E2E_RETRIES}"
fi
if [ -n "${E2E_WORKERS:-}" ]; then
    playwright_args="$playwright_args --workers=${E2E_WORKERS}"
fi
if [ -n "${E2E_TIMEOUT_MS:-}" ]; then
    playwright_args="$playwright_args --timeout=${E2E_TIMEOUT_MS}"
fi
for project in $E2E_PROJECTS; do
    playwright_args="$playwright_args --project=$project"
done
if [ -n "${E2E_GREP:-}" ]; then
    playwright_args="$playwright_args --grep=${E2E_GREP}"
fi
if [ -n "${E2E_SPECS:-}" ]; then
    playwright_args="$playwright_args ${E2E_SPECS}"
fi
export RUST_E2E_PLAYWRIGHT_ARGS="$playwright_args"
export E2E_SHARD="${E2E_SHARD:-}"

log "running the suite: playwright test $playwright_args ${E2E_SHARD:+(shard $E2E_SHARD)}"
status=0
docker compose -p "$E2E_PROJECT" "${e2e_files[@]}" up --exit-code-from e2e \
    --abort-on-container-exit e2e >"$RUST_E2E_WORK_DIR/e2e.log" 2>&1 || status=$?

if [ -s "$RUST_E2E_REPORT_DIR/report.json" ]; then
    python3 "$repo_root/Scripts/RustE2E/summarize.py" "$RUST_E2E_REPORT_DIR/report.json" \
        "$RUST_E2E_WORK_DIR/summary.md"
else
    log "no report was written; see $RUST_E2E_WORK_DIR/e2e.log"
fi
log "logs and report: $RUST_E2E_WORK_DIR"
exit "$status"
