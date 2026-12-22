#!/usr/bin/env bash
#
# Cluster-backed lifecycle tests for the chart's Secret handling.
#
# The helm-unittest suites (the `unit` suite) render without a cluster: what
# `lookup` reads there is what a test fakes (kubernetesProvider), or nothing.
# The behaviour templates/secrets.yaml exists to provide is that a release
# must NOT change a secret it already generated, on an upgrade or on an
# install after `helm uninstall`. Whether a real API server and Helm's
# adoption of the kept Secrets give that needs a cluster, so it lives here.
#
# Covered:
#   1. helm upgrade preserves every chart-generated secret byte for byte
#      (the `lookup` -> kept copy recovery path, templates/_secrets.tpl).
#   2. Values that YAML would mangle survive the recovery path (the `| quote`s).
#   3. With externalSecrets configured, the chart-managed Secret carries no copy
#      of those keys, and pods read them from the user's own Secret instead.
#      https://github.com/OneUptime/oneuptime/issues/3121
#   4. Switching back to chart-managed secrets does not rotate anything.
#   5. The datastore secrets (valkey / postgres / clickhouse) survive upgrades.
#   6. The Altinity operator's own ClickHouse user: an installation from before
#      this chart rendered its credentials keeps the password its operator runs
#      with, and is told what to do; a password set in values replaces it; a
#      fresh install gets a random one of its own, kept on upgrade.
#   7. helm uninstall keeps the Secrets, and installing again under the same
#      name takes every key and password back from them, and says so; with
#      the Secrets deleted, it makes new ones (#12852). That OneUptime then
#      starts on its kept data is HelmChart/Tests/index.sh's to check: it runs
#      the images.
#   8. gitops: argocd (#12853): the manifest holds no key, two renders are the
#      same, and the hook makes the Secrets in the cluster: every key once,
#      then never changed, a value set in the values written, a Secret of the
#      user's never touched, and an install that switches to it keeps its
#      keys, marked for Argo CD to keep. Its Role reads no other Secret.
#
# No container images are pulled: the release is installed without --wait and
# without hooks, so only the manifests have to apply. The hook of gitops:
# argocd runs its script on this machine's kubectl instead, as the hook's own
# ServiceAccount (kubectl --as), so the API server and the hook's Role decide
# what it may do.

# shellcheck source=../lib/harness.sh
source "$(cd "$(dirname "${BASH_SOURCE[0]}")/../lib" && pwd)/harness.sh"

NAMESPACE="${NAMESPACE:-oneuptime-secrets-test}"
RELEASE="${RELEASE:-ou}"
CHART_DIR="$HELM_CHART_DIR"
CHART_SECRET="${RELEASE}-secrets"

# Reads one key out of a Secret and prints its decoded value. Prints nothing
# when the key is absent.
secret_value() {
    # secret_value <secret-name> <key>
    kubectl -n "$NAMESPACE" get secret "$1" -o "jsonpath={.data.$2}" 2>/dev/null | base64 --decode 2>/dev/null || true
}

secret_keys() {
    # secret_keys <secret-name>
    kubectl -n "$NAMESPACE" get secret "$1" -o jsonpath='{range $.data.*}{""}{end}{.data}' 2>/dev/null |
        tr ',' '\n' | sed 's/[{}"]//g' | cut -d: -f1 | sed 's/^ *//' | sort
}

# Flags every helm command in this script shares. Keda is off so the subchart
# CRDs are not needed; hooks are off so nothing waits on a Job.
HELM_ARGS=(--namespace "$NAMESPACE" --no-hooks --set keda.enabled=false)

EXTERNAL_ARGS=(
    --set externalSecrets.oneuptimeSecret.existingSecret.name=one-uptime
    --set externalSecrets.oneuptimeSecret.existingSecret.passwordKey=one-uptime-secret
    --set externalSecrets.encryptionSecret.existingSecret.name=one-uptime
    --set externalSecrets.encryptionSecret.existingSecret.passwordKey=encryption-secret
    --set externalSecrets.registerProbeKey.existingSecret.name=one-uptime
    --set externalSecrets.registerProbeKey.existingSecret.passwordKey=register-probe-key
)

# Prints the chart-managed Secret document out of a rendered manifest. Written
# without awk's `exit` on purpose: exiting mid-stream closes the pipe and, under
# `set -o pipefail`, kills the whole script with a broken-pipe error.
extract_chart_secret() {
    awk -v n="  name: ${CHART_SECRET}" '
        $0 == "---" { inblock = 0 }
        $0 == n     { inblock = 1 }
        inblock     { print }
    '
}

echo "Chart: $CHART_DIR"

harness_start_cluster
harness_namespace "$NAMESPACE"

# A cluster kept from an earlier run (KEEP_CLUSTER=true) still has the release
# and its secrets; start from nothing either way.
helm uninstall "$RELEASE" -n "$NAMESPACE" >/dev/null 2>&1 || true
kubectl -n "$NAMESPACE" delete secret \
    "$CHART_SECRET" "${RELEASE}-valkey" "${RELEASE}-redis" "${RELEASE}-postgresql" "${RELEASE}-clickhouse" \
    --ignore-not-found >/dev/null 2>&1 || true

echo
echo "=== install ==="
helm install "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" >/dev/null
echo "installed"

ONEUPTIME_SECRET_0=$(secret_value "$CHART_SECRET" 'oneuptime-secret')
ENCRYPTION_SECRET_0=$(secret_value "$CHART_SECRET" 'encryption-secret')
REGISTER_PROBE_KEY_0=$(secret_value "$CHART_SECRET" 'register-probe-key')
PROBE_KEY_0=$(secret_value "$CHART_SECRET" 'probe-one')
GLOBAL_RUNNER_KEY_0=$(secret_value "$CHART_SECRET" 'global-runner-key')
VALKEY_0=$(secret_value "${RELEASE}-valkey" 'valkey-password')
POSTGRES_0=$(secret_value "${RELEASE}-postgresql" 'postgres-password')
CLICKHOUSE_0=$(secret_value "${RELEASE}-clickhouse" 'admin-password')

echo
echo "=== 1. a fresh install generates every chart-managed secret ==="
for pair in "oneuptime-secret:$ONEUPTIME_SECRET_0" "encryption-secret:$ENCRYPTION_SECRET_0" \
    "register-probe-key:$REGISTER_PROBE_KEY_0" "probe-one:$PROBE_KEY_0" "global-runner-key:$GLOBAL_RUNNER_KEY_0" \
    "valkey-password:$VALKEY_0" "postgres-password:$POSTGRES_0" "admin-password:$CLICKHOUSE_0"; do
    name="${pair%%:*}"
    value="${pair#*:}"
    if [ ${#value} -eq 32 ]; then
        pass "$name generated (32 chars)"
    else
        fail "$name should be a 32 char generated value, got ${#value} chars"
    fi
done

echo
echo "=== 2. an upgrade preserves every chart-managed secret ==="
helm upgrade "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" >/dev/null
assert_eq "oneuptime-secret unchanged" "$ONEUPTIME_SECRET_0" "$(secret_value "$CHART_SECRET" 'oneuptime-secret')"
assert_eq "encryption-secret unchanged" "$ENCRYPTION_SECRET_0" "$(secret_value "$CHART_SECRET" 'encryption-secret')"
assert_eq "register-probe-key unchanged" "$REGISTER_PROBE_KEY_0" "$(secret_value "$CHART_SECRET" 'register-probe-key')"
assert_eq "probe-one unchanged" "$PROBE_KEY_0" "$(secret_value "$CHART_SECRET" 'probe-one')"
assert_eq "global-runner-key unchanged" "$GLOBAL_RUNNER_KEY_0" "$(secret_value "$CHART_SECRET" 'global-runner-key')"
assert_eq "valkey-password unchanged" "$VALKEY_0" "$(secret_value "${RELEASE}-valkey" 'valkey-password')"
assert_eq "postgres-password unchanged" "$POSTGRES_0" "$(secret_value "${RELEASE}-postgresql" 'postgres-password')"
assert_eq "clickhouse admin-password unchanged" "$CLICKHOUSE_0" "$(secret_value "${RELEASE}-clickhouse" 'admin-password')"

echo
echo "=== 3. values YAML would mangle survive the recovery path ==="
# Every one of these breaks or silently changes when a recovered value is
# emitted into stringData unquoted.
HOSTILE_ONEUPTIME='abc # not-a-comment'
HOSTILE_ENCRYPTION='*alias-looking'
HOSTILE_REGISTER='key: value'
HOSTILE_PROBE='  padded  '
HOSTILE_GLOBAL_RUNNER='true'
HOSTILE_VALKEY='0123456789'
patch_secret_value() {
    # patch_secret_value <secret> <key> <raw value>
    local encoded
    encoded=$(printf '%s' "$3" | base64 | tr -d '\n')
    kubectl -n "$NAMESPACE" patch secret "$1" --type=json \
        -p "[{\"op\":\"replace\",\"path\":\"/data/$2\",\"value\":\"$encoded\"}]" >/dev/null
}
patch_secret_value "$CHART_SECRET" 'oneuptime-secret' "$HOSTILE_ONEUPTIME"
patch_secret_value "$CHART_SECRET" 'encryption-secret' "$HOSTILE_ENCRYPTION"
patch_secret_value "$CHART_SECRET" 'register-probe-key' "$HOSTILE_REGISTER"
patch_secret_value "$CHART_SECRET" 'probe-one' "$HOSTILE_PROBE"
patch_secret_value "$CHART_SECRET" 'global-runner-key' "$HOSTILE_GLOBAL_RUNNER"
patch_secret_value "${RELEASE}-valkey" 'valkey-password' "$HOSTILE_VALKEY"

if helm upgrade "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" >/dev/null 2>/tmp/hostile-upgrade.log; then
    pass "upgrade renders with YAML-hostile stored values"
else
    fail "upgrade failed on YAML-hostile stored values"
    cat /tmp/hostile-upgrade.log
fi
assert_eq "'$HOSTILE_ONEUPTIME' round-trips" "$HOSTILE_ONEUPTIME" "$(secret_value "$CHART_SECRET" 'oneuptime-secret')"
assert_eq "'$HOSTILE_ENCRYPTION' round-trips" "$HOSTILE_ENCRYPTION" "$(secret_value "$CHART_SECRET" 'encryption-secret')"
assert_eq "'$HOSTILE_REGISTER' round-trips" "$HOSTILE_REGISTER" "$(secret_value "$CHART_SECRET" 'register-probe-key')"
assert_eq "'$HOSTILE_PROBE' round-trips" "$HOSTILE_PROBE" "$(secret_value "$CHART_SECRET" 'probe-one')"
assert_eq "'$HOSTILE_GLOBAL_RUNNER' round-trips" "$HOSTILE_GLOBAL_RUNNER" "$(secret_value "$CHART_SECRET" 'global-runner-key')"
assert_eq "'$HOSTILE_VALKEY' round-trips" "$HOSTILE_VALKEY" "$(secret_value "${RELEASE}-valkey" 'valkey-password')"

# Put the generated values back so the rest of the script reads normally.
patch_secret_value "$CHART_SECRET" 'oneuptime-secret' "$ONEUPTIME_SECRET_0"
patch_secret_value "$CHART_SECRET" 'encryption-secret' "$ENCRYPTION_SECRET_0"
patch_secret_value "$CHART_SECRET" 'register-probe-key' "$REGISTER_PROBE_KEY_0"
patch_secret_value "$CHART_SECRET" 'probe-one' "$PROBE_KEY_0"
patch_secret_value "$CHART_SECRET" 'global-runner-key' "$GLOBAL_RUNNER_KEY_0"
patch_secret_value "${RELEASE}-valkey" 'valkey-password' "$VALKEY_0"

echo
echo "=== 3b. an upgrade adopts a pre-13.0.0 <release>-redis secret ==="
# The cache secret was <release>-redis, keyed redis-password, until the Valkey
# rename. Renaming it without carrying the value over would mint a fresh random
# password on the first upgrade of every existing install -- silently, because
# the app and the server both read the new one, so nothing fails until an
# operator or a sidecar tries the credential they copied out earlier.
#
# Simulate that install: delete the new secret, leave only a legacy one holding
# a known value, and upgrade.
LEGACY_PASSWORD='legacy-password-from-before-the-rename'
kubectl -n "$NAMESPACE" delete secret "${RELEASE}-valkey" --ignore-not-found >/dev/null 2>&1 || true
kubectl -n "$NAMESPACE" create secret generic "${RELEASE}-redis" \
    --from-literal=redis-password="$LEGACY_PASSWORD" >/dev/null 2>&1 ||
    patch_secret_value "${RELEASE}-redis" 'redis-password' "$LEGACY_PASSWORD"

helm upgrade "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" >/dev/null
assert_eq "legacy redis-password is adopted as valkey-password" \
    "$LEGACY_PASSWORD" "$(secret_value "${RELEASE}-valkey" 'valkey-password')"

# And it must stay adopted -- not be re-read from the legacy secret each time in
# a way that would break once the operator deletes it.
kubectl -n "$NAMESPACE" delete secret "${RELEASE}-redis" --ignore-not-found >/dev/null 2>&1 || true
helm upgrade "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" >/dev/null
assert_eq "adopted password survives deleting the legacy secret" \
    "$LEGACY_PASSWORD" "$(secret_value "${RELEASE}-valkey" 'valkey-password')"

# The deprecated Service alias is what keeps not-yet-rolled pods resolving.
assert_present "the deprecated <release>-redis-master Service alias exists" \
    "$(kubectl -n "$NAMESPACE" get svc -o name)" "service/${RELEASE}-redis-master"

VALKEY_0="$LEGACY_PASSWORD"

echo
echo "=== 4. externalSecrets: the chart stops managing those keys (issue 3121) ==="
helm upgrade "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" "${EXTERNAL_ARGS[@]}" >/dev/null
MANIFEST=$(helm get manifest "$RELEASE" -n "$NAMESPACE")
CHART_SECRET_MANIFEST=$(echo "$MANIFEST" | extract_chart_secret)
assert_absent "release manifest has no oneuptime-secret" "$CHART_SECRET_MANIFEST" "oneuptime-secret:"
assert_absent "release manifest has no encryption-secret" "$CHART_SECRET_MANIFEST" "encryption-secret:"
assert_absent "release manifest has no register-probe-key" "$CHART_SECRET_MANIFEST" "register-probe-key:"
assert_present "release manifest still has probe-one" "$CHART_SECRET_MANIFEST" "probe-one:"
assert_present "release manifest still has global-runner-key" "$CHART_SECRET_MANIFEST" "global-runner-key:"

# Rendering the same release twice must produce an identical Secret: that is the
# churn the issue reported.
render_chart_secret() {
    helm upgrade "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" "${EXTERNAL_ARGS[@]}" --dry-run 2>/dev/null |
        extract_chart_secret |
        grep -E 'oneuptime-secret:|encryption-secret:|register-probe-key:' || true
}
assert_eq "repeated renders emit no externally served key" "" "$(render_chart_secret)$(render_chart_secret)"

# The pods have to be reading them from the user's Secret instead.
APP_ENV=$(kubectl -n "$NAMESPACE" get deploy "${RELEASE}-app" -o json |
    tr -d ' \n' | tr '}' '\n')
assert_present "app ONEUPTIME_SECRET points at the external secret" "$APP_ENV" '"key":"one-uptime-secret","name":"one-uptime"'
assert_present "app ENCRYPTION_SECRET points at the external secret" "$APP_ENV" '"key":"encryption-secret","name":"one-uptime"'
assert_present "app REGISTER_PROBE_KEY points at the external secret" "$APP_ENV" '"key":"register-probe-key","name":"one-uptime"'
PROBE_ENV=$(kubectl -n "$NAMESPACE" get deploy "${RELEASE}-probe-one" -o json | tr -d ' \n' | tr '}' '\n')
assert_present "probe PROBE_KEY still points at the chart secret" "$PROBE_ENV" "\"key\":\"probe-one\",\"name\":\"${CHART_SECRET}\""

# The chart still owns the probe and global Runner keys, so they must not have
# been rotated.
assert_eq "probe-one preserved while externalSecrets is on" "$PROBE_KEY_0" "$(secret_value "$CHART_SECRET" 'probe-one')"
assert_eq "global-runner-key preserved while externalSecrets is on" "$GLOBAL_RUNNER_KEY_0" "$(secret_value "$CHART_SECRET" 'global-runner-key')"

echo
echo "=== 5. switching back to chart-managed secrets rotates nothing ==="
helm upgrade "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" >/dev/null
assert_eq "oneuptime-secret recovered" "$ONEUPTIME_SECRET_0" "$(secret_value "$CHART_SECRET" 'oneuptime-secret')"
assert_eq "encryption-secret recovered" "$ENCRYPTION_SECRET_0" "$(secret_value "$CHART_SECRET" 'encryption-secret')"
assert_eq "register-probe-key recovered" "$REGISTER_PROBE_KEY_0" "$(secret_value "$CHART_SECRET" 'register-probe-key')"
APP_ENV=$(kubectl -n "$NAMESPACE" get deploy "${RELEASE}-app" -o json | tr -d ' \n' | tr '}' '\n')
assert_present "app ONEUPTIME_SECRET points back at the chart secret" "$APP_ENV" "\"key\":\"oneuptime-secret\",\"name\":\"${CHART_SECRET}\""

echo
echo "=== 6. a fresh install with externalSecrets never generates the keys ==="
helm uninstall "$RELEASE" -n "$NAMESPACE" >/dev/null 2>&1 || true
kubectl -n "$NAMESPACE" delete secret "$CHART_SECRET" "${RELEASE}-valkey" "${RELEASE}-redis" "${RELEASE}-postgresql" "${RELEASE}-clickhouse" >/dev/null 2>&1 || true
helm install "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" "${EXTERNAL_ARGS[@]}" >/dev/null
KEYS=$(secret_keys "$CHART_SECRET")
assert_absent "install does not create oneuptime-secret" "$KEYS" "oneuptime-secret"
assert_absent "install does not create encryption-secret" "$KEYS" "encryption-secret"
assert_absent "install does not create register-probe-key" "$KEYS" "register-probe-key"
assert_present "install still creates probe-one" "$KEYS" "probe-one"
assert_present "install still creates global-runner-key" "$KEYS" "global-runner-key"

echo
echo "=== 7. the Altinity operator's own user keeps or gets a password of the installation's own ==="
# The Altinity operator manages ClickHouse with a user of its own. Its chart's
# Secret for that user shipped one password to every installation; this chart
# now renders that Secret itself, under the same name. helm installs the
# operator chart's CRDs (its crds/ directory) before anything else, so the
# ClickHouseInstallation applies without hooks.
OPERATOR_SECRET="${RELEASE}-altinity-clickhouse-operator"
OPERATOR_ARGS=(--set clickhouseOperator.altinity.enabled=true)
SHIPPED_OPERATOR_PASSWORD='clickhouse_operator_password'
OPERATOR_NOTE="ACTION RECOMMENDED -- the ClickHouse operator's own user"

reset_release() {
    helm uninstall "$RELEASE" -n "$NAMESPACE" >/dev/null 2>&1 || true
    kubectl -n "$NAMESPACE" delete secret "$CHART_SECRET" "${RELEASE}-valkey" "${RELEASE}-redis" \
        "${RELEASE}-postgresql" "${RELEASE}-clickhouse" "${RELEASE}-clickhouse-altinity" "$OPERATOR_SECRET" \
        --ignore-not-found >/dev/null 2>&1 || true
    # helm uninstall keeps the ClickHouseInstallation too (helm.sh/resource-policy:
    # keep), as it keeps the telemetry in it. Left there, the next install
    # without the operator is refused by the database-layout guard, as it should
    # be. Its operator went with the release, so nothing else clears a finalizer.
    if kubectl get crd clickhouseinstallations.clickhouse.altinity.com >/dev/null 2>&1; then
        kubectl -n "$NAMESPACE" patch clickhouseinstallation "${RELEASE}-clickhouse-altinity" \
            --type merge -p '{"metadata":{"finalizers":null}}' >/dev/null 2>&1 || true
        kubectl -n "$NAMESPACE" delete clickhouseinstallation "${RELEASE}-clickhouse-altinity" \
            --ignore-not-found --timeout=120s >/dev/null ||
            fail "the ClickHouseInstallation ${RELEASE}-clickhouse-altinity, kept by helm uninstall, should be deleted between installs"
    fi
}

# An installation from before: the operator chart rendered the Secret, with the
# password it ships.
reset_release
helm install "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" "${OPERATOR_ARGS[@]}" \
    --set altinity-clickhouse-operator.secret.create=true \
    --set "altinity-clickhouse-operator.secret.password=${SHIPPED_OPERATOR_PASSWORD}" >/dev/null
assert_eq "an installation from before runs its operator with the shipped password" \
    "$SHIPPED_OPERATOR_PASSWORD" "$(secret_value "$OPERATOR_SECRET" 'password')"

# Upgraded to this chart: the Secret moves to this chart's template, keeps the
# password the running operator and its ClickHouse users hold, and the upgrade
# says what to do.
UPGRADE_OUTPUT=$(helm upgrade "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" "${OPERATOR_ARGS[@]}" 2>&1)
assert_eq "the upgrade keeps the password the operator runs with" \
    "$SHIPPED_OPERATOR_PASSWORD" "$(secret_value "$OPERATOR_SECRET" 'password')"
assert_eq "and its username" "clickhouse_operator" "$(secret_value "$OPERATOR_SECRET" 'username')"
assert_present "the upgrade says what to do" "$UPGRADE_OUTPUT" "$OPERATOR_NOTE"
assert_present "naming the operator's deployment" "$UPGRADE_OUTPUT" \
    "kubectl rollout restart deployment/${OPERATOR_SECRET} --namespace=${NAMESPACE}"
assert_present "the Secret is this chart's now" \
    "$(helm get manifest "$RELEASE" -n "$NAMESPACE")" "# Source: oneuptime/templates/secrets.yaml"

# A password set in values replaces it, and then nothing is said.
OWN_OPERATOR_PASSWORD='9f3c1a7e5b2d4f6a8c0e1b3d5f7a9c2e'
UPGRADE_OUTPUT=$(helm upgrade "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" "${OPERATOR_ARGS[@]}" \
    --set "altinity-clickhouse-operator.secret.password=${OWN_OPERATOR_PASSWORD}" 2>&1)
assert_eq "a password set in values replaces it" \
    "$OWN_OPERATOR_PASSWORD" "$(secret_value "$OPERATOR_SECRET" 'password')"
assert_absent "and the upgrade says nothing more" "$UPGRADE_OUTPUT" "$OPERATOR_NOTE"

# Left out of values again, the stored one stays.
helm upgrade "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" "${OPERATOR_ARGS[@]}" >/dev/null
assert_eq "a later upgrade keeps it" "$OWN_OPERATOR_PASSWORD" "$(secret_value "$OPERATOR_SECRET" 'password')"

# A fresh install gets a random password of its own, kept on upgrade.
reset_release
INSTALL_OUTPUT=$(helm install "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" "${OPERATOR_ARGS[@]}" 2>&1)
OPERATOR_0=$(secret_value "$OPERATOR_SECRET" 'password')
if [ ${#OPERATOR_0} -eq 32 ] && [ "$OPERATOR_0" != "$SHIPPED_OPERATOR_PASSWORD" ]; then
    pass "a fresh install gives the operator's user a random password (32 chars)"
else
    fail "a fresh install should give the operator's user a 32 char random password, got ${#OPERATOR_0} chars"
fi
assert_absent "a fresh install is told nothing about it" "$INSTALL_OUTPUT" "$OPERATOR_NOTE"
assert_present "the operator reads that Secret, by its config" \
    "$(kubectl -n "$NAMESPACE" get configmap "${OPERATOR_SECRET}-files" -o jsonpath='{.data.config\.yaml}')" \
    "name: '${OPERATOR_SECRET}'"
helm upgrade "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" "${OPERATOR_ARGS[@]}" >/dev/null
assert_eq "an upgrade keeps the fresh install's password" "$OPERATOR_0" "$(secret_value "$OPERATOR_SECRET" 'password')"

echo
echo "=== 8. installing again after helm uninstall keeps every key and password (#12852) ==="
# helm uninstall keeps the chart's Secrets (helm.sh/resource-policy: keep), and
# the databases' volumes with them. Installing again under the same name adopts
# the kept Secrets and writes what the chart renders into them. An install used
# to render new random values there: the kept PostgreSQL refused the new
# password, and a new encryption key could not read what the old one wrote.
GENERATED=(
    "${CHART_SECRET}:oneuptime-secret"
    "${CHART_SECRET}:encryption-secret"
    "${CHART_SECRET}:register-probe-key"
    "${CHART_SECRET}:probe-one"
    "${CHART_SECRET}:global-runner-key"
    "${RELEASE}-valkey:valkey-password"
    "${RELEASE}-postgresql:postgres-password"
    "${RELEASE}-clickhouse:admin-password"
)
# One "<secret>:<key> <value>" line for each key a stock install generates.
generated_values() {
    local entry
    for entry in "${GENERATED[@]}"; do
        printf '%s %s\n' "$entry" "$(secret_value "${entry%%:*}" "${entry#*:}")"
    done
}
REUSED_NOTE="Reused the keys and database passwords kept from an earlier install of ${RELEASE}, in ${CHART_SECRET}, ${RELEASE}-valkey, ${RELEASE}-postgresql, ${RELEASE}-clickhouse."

reset_release
FIRST_OUTPUT=$(helm install "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" 2>&1) ||
    fail "the first install should succeed: ${FIRST_OUTPUT}"
FIRST_VALUES=$(generated_values)
for entry in "${GENERATED[@]}"; do
    value=$(secret_value "${entry%%:*}" "${entry#*:}")
    if [ ${#value} -eq 32 ]; then
        pass "the first install generates ${entry} (32 chars)"
    else
        fail "the first install should generate ${entry} as a 32 char value, got ${#value} chars"
    fi
done
assert_absent "the first install's notes reuse nothing" "$FIRST_OUTPUT" "Reused the keys"

helm uninstall "$RELEASE" -n "$NAMESPACE" >/dev/null
assert_eq "helm uninstall keeps the Secrets, with every value" "$FIRST_VALUES" "$(generated_values)"

REINSTALL_OUTPUT=$(helm install "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" 2>&1) ||
    fail "installing again under the same name should succeed: ${REINSTALL_OUTPUT}"
assert_eq "installing again under the same name keeps every key and password" "$FIRST_VALUES" "$(generated_values)"
assert_present "its notes say which Secrets it reused" "$REINSTALL_OUTPUT" "$REUSED_NOTE"
assert_present "and how to start fresh instead" "$REINSTALL_OUTPUT" \
    "kubectl delete secret --namespace ${NAMESPACE} ${CHART_SECRET} ${RELEASE}-valkey ${RELEASE}-postgresql ${RELEASE}-clickhouse"
assert_present "the Secrets are the new release's" "$(helm get manifest "$RELEASE" -n "$NAMESPACE")" "name: ${CHART_SECRET}"

# Started fresh, as the notes say: the Secrets deleted after the uninstall, the
# next install makes new values, and its notes say nothing of reusing.
helm uninstall "$RELEASE" -n "$NAMESPACE" >/dev/null
kubectl -n "$NAMESPACE" delete secret "$CHART_SECRET" "${RELEASE}-valkey" "${RELEASE}-postgresql" "${RELEASE}-clickhouse" >/dev/null
FRESH_OUTPUT=$(helm install "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" 2>&1) ||
    fail "installing again with the Secrets deleted should succeed: ${FRESH_OUTPUT}"
FRESH_ENCRYPTION=$(secret_value "$CHART_SECRET" 'encryption-secret')
if [ ${#FRESH_ENCRYPTION} -eq 32 ] && ! grep -qF -- "${CHART_SECRET}:encryption-secret ${FRESH_ENCRYPTION}" <<<"$FIRST_VALUES"; then
    pass "with the Secrets deleted, installing again makes a new encryption key"
else
    fail "with the Secrets deleted, installing again should make a new 32 char encryption key"
fi
assert_absent "and its notes reuse nothing" "$FRESH_OUTPUT" "Reused the keys"

echo
echo "=== 9. gitops: argocd makes the keys in the cluster, and never changes one (#12853) ==="
# Argo CD renders the chart with helm template, which cannot read the cluster:
# every render made new keys, and a sync applied them. With gitops: argocd the
# manifest holds none, and a pre-install/pre-upgrade hook (PreSync under Argo
# CD) writes them. Here the hook's ServiceAccount, Role, RoleBinding and seed
# Secret are applied as Helm and Argo CD create them, before the Job, and the
# Job's script runs on this machine as that ServiceAccount.
ARGOCD_ARGS=(--set gitops=argocd)
HOOK_SA="system:serviceaccount:${NAMESPACE}:${RELEASE}-secrets-generate"
HOOK_DIR="$(mktemp -d)"
mkdir -p "${HOOK_DIR}/bin"
printf '#!/usr/bin/env bash\nexec %q --as=%q "$@"\n' "$(command -v kubectl)" "$HOOK_SA" >"${HOOK_DIR}/bin/kubectl"
chmod +x "${HOOK_DIR}/bin/kubectl"

# run_secrets_hook <helm flags>...: runs the hook those values render, and
# prints what it printed, then "The hook exited with <status>." when it failed.
run_secrets_hook() {
    local file script="" status=0
    rm -f "${HOOK_DIR}"/*.yaml
    kubectl -n "$NAMESPACE" delete serviceaccount,role,rolebinding "${RELEASE}-secrets-generate" --ignore-not-found >/dev/null 2>&1 || true
    kubectl -n "$NAMESPACE" delete secret "${RELEASE}-secrets-seed" --ignore-not-found >/dev/null 2>&1 || true
    helm template "$RELEASE" "$CHART_DIR" --namespace "$NAMESPACE" --set keda.enabled=false "$@" \
        --show-only templates/secrets-generate-job.yaml |
        awk -v dir="$HOOK_DIR" '/^---$/ { n++; next } { print > (dir "/" n ".yaml") }'
    for file in "${HOOK_DIR}"/*.yaml; do
        if grep -q '^kind: Job$' "$file"; then
            script=$(kubectl create --dry-run=client -f "$file" -o 'jsonpath={.spec.template.spec.containers[0].command[2]}')
        else
            kubectl apply -f "$file" >/dev/null
        fi
    done
    PATH="${HOOK_DIR}/bin:${PATH}" bash --norc -c "$script" 2>&1 || status=$?
    if [ "$status" -ne 0 ]; then
        echo "The hook exited with ${status}."
    fi
}

render_argocd() {
    helm template "$RELEASE" "$CHART_DIR" --namespace "$NAMESPACE" --set keda.enabled=false "${ARGOCD_ARGS[@]}" "$@"
}
if [ "$(render_argocd | sha256sum)" = "$(render_argocd | sha256sum)" ]; then
    pass "two renders with gitops: argocd are the same, byte for byte"
else
    fail "two renders with gitops: argocd differ"
fi
# The lines that name a document <release>-secrets (not -secrets-seed).
names_chart_secret() {
    grep -x "  name: ${CHART_SECRET}" || true
}
assert_eq "the render holds none of the chart's Secrets" "" "$(render_argocd | names_chart_secret)"

reset_release
HOOK_OUTPUT=$(run_secrets_hook "${ARGOCD_ARGS[@]}")
helm install "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" "${ARGOCD_ARGS[@]}" >/dev/null
ARGOCD_VALUES=$(generated_values)
for entry in "${GENERATED[@]}"; do
    value=$(secret_value "${entry%%:*}" "${entry#*:}")
    if [ ${#value} -eq 32 ]; then
        pass "the hook makes ${entry} (32 chars)"
    else
        fail "the hook should make ${entry} as a 32 char value, got ${#value} chars"
    fi
done
assert_absent "the hook succeeds on an empty namespace" "$HOOK_OUTPUT" "The hook exited with"
assert_present "it says what it made" "$HOOK_OUTPUT" "Created the Secret ${CHART_SECRET} in ${NAMESPACE}, with"
assert_absent "and prints no value" "$HOOK_OUTPUT" "$(secret_value "$CHART_SECRET" 'encryption-secret')"
assert_eq "the release's manifest holds no generated Secret" "" \
    "$(helm get manifest "$RELEASE" -n "$NAMESPACE" | names_chart_secret)"
assert_eq "the Secrets are marked for Argo CD to keep" "Prune=false,Delete=false IgnoreExtraneous" \
    "$(kubectl -n "$NAMESPACE" get secret "$CHART_SECRET" -o 'jsonpath={.metadata.annotations.argocd\.argoproj\.io/sync-options} {.metadata.annotations.argocd\.argoproj\.io/compare-options}')"
assert_eq "and kept on helm uninstall" "resource-policy: keep" \
    "resource-policy: $(kubectl -n "$NAMESPACE" get secret "$CHART_SECRET" -o 'jsonpath={.metadata.annotations.helm\.sh/resource-policy}')"

# A sync after a hard refresh: rendered again, the hook runs again.
HOOK_OUTPUT=$(run_secrets_hook "${ARGOCD_ARGS[@]}")
helm upgrade "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" "${ARGOCD_ARGS[@]}" >/dev/null
assert_eq "the next sync changes no key nor password" "$ARGOCD_VALUES" "$(generated_values)"
assert_present "and says it kept them" "$HOOK_OUTPUT" "Kept the Secret ${CHART_SECRET} in ${NAMESPACE} as it is."
assert_absent "without an error" "$HOOK_OUTPUT" "The hook exited with"

# The hook's Role reads and patches the release's own Secrets only.
kubectl -n "$NAMESPACE" create secret generic one-uptime \
    --from-literal=one-uptime-secret=own-cluster-key \
    --from-literal=encryption-secret=own-encryption-key \
    --from-literal=register-probe-key=own-register-key >/dev/null 2>&1 || true
assert_eq "its Role cannot read a Secret of the user's" "no" \
    "$(kubectl auth can-i get secret/one-uptime --namespace "$NAMESPACE" --as="$HOOK_SA" 2>/dev/null || true)"
assert_eq "it can read the release's own" "yes" \
    "$(kubectl auth can-i get "secret/${CHART_SECRET}" --namespace "$NAMESPACE" --as="$HOOK_SA" 2>/dev/null || true)"

# A value set in the values replaces the one the Secret holds; a key a Secret
# of the user's serves is neither written nor read.
OWN_ONE_UPTIME=$(kubectl -n "$NAMESPACE" get secret one-uptime -o jsonpath='{.data}')
HOOK_OUTPUT=$(run_secrets_hook "${ARGOCD_ARGS[@]}" \
    --set externalSecrets.encryptionSecret.existingSecret.name=one-uptime \
    --set externalSecrets.encryptionSecret.existingSecret.passwordKey=encryption-secret \
    --set registerProbeKey=register-key-set-in-the-values)
assert_absent "the hook succeeds with a value set and a Secret of the user's" "$HOOK_OUTPUT" "The hook exited with"
assert_eq "a value set in the values is written" "register-key-set-in-the-values" \
    "$(secret_value "$CHART_SECRET" 'register-probe-key')"
assert_eq "a key the user's Secret serves keeps what the chart's Secret held" \
    "$(grep -F "${CHART_SECRET}:encryption-secret " <<<"$ARGOCD_VALUES" | cut -d' ' -f2)" \
    "$(secret_value "$CHART_SECRET" 'encryption-secret')"
assert_eq "the user's Secret is untouched" "$OWN_ONE_UPTIME" \
    "$(kubectl -n "$NAMESPACE" get secret one-uptime -o jsonpath='{.data}')"

# The CloudNativePG superuser's basic-auth Secret needs its keys when it is
# created: the API server refuses one without.
CNPG_OUTPUT=$(run_secrets_hook "${ARGOCD_ARGS[@]}" --set postgresOperator.cnpg.enabled=true)
assert_eq "the hook creates the CloudNativePG superuser's Secret" "postgres kubernetes.io/basic-auth" \
    "$(secret_value "${RELEASE}-postgresql-cnpg-superuser" 'username') $(kubectl -n "$NAMESPACE" get secret "${RELEASE}-postgresql-cnpg-superuser" -o jsonpath='{.type}' 2>/dev/null)"
assert_absent "without an error" "$CNPG_OUTPUT" "The hook exited with"
kubectl -n "$NAMESPACE" delete secret "${RELEASE}-postgresql-cnpg-superuser" one-uptime --ignore-not-found >/dev/null 2>&1 || true

# An install whose Secrets Helm rendered switches to gitops: argocd: the
# upgrade leaves them out of the manifest, and Helm keeps them (resource-policy
# keep), as Argo CD does once the hook has marked them.
reset_release
helm install "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" >/dev/null
RENDERED_VALUES=$(generated_values)
HOOK_OUTPUT=$(run_secrets_hook "${ARGOCD_ARGS[@]}")
helm upgrade "$RELEASE" "$CHART_DIR" "${HELM_ARGS[@]}" "${ARGOCD_ARGS[@]}" >/dev/null
assert_absent "the hook succeeds on the Secrets Helm rendered" "$HOOK_OUTPUT" "The hook exited with"
assert_present "and says it marked them" "$HOOK_OUTPUT" "Marked the Secret ${RELEASE}-postgresql in ${NAMESPACE} for Argo CD to keep"
assert_eq "switching to gitops: argocd keeps every key and password" "$RENDERED_VALUES" "$(generated_values)"
assert_eq "and marks the Secrets for Argo CD to keep" "Prune=false,Delete=false" \
    "$(kubectl -n "$NAMESPACE" get secret "${RELEASE}-postgresql" -o 'jsonpath={.metadata.annotations.argocd\.argoproj\.io/sync-options}')"

kubectl -n "$NAMESPACE" delete serviceaccount,role,rolebinding "${RELEASE}-secrets-generate" --ignore-not-found >/dev/null 2>&1 || true
kubectl -n "$NAMESPACE" delete secret "${RELEASE}-secrets-seed" --ignore-not-found >/dev/null 2>&1 || true
rm -rf "$HOOK_DIR"
reset_release

harness_report
