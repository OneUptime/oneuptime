#!/usr/bin/env bash
set -euo pipefail

# This script sets up a lightweight Kubernetes cluster (KinD) on GitHub Actions,
# installs a default storage class, deploys the OneUptime Helm chart, and waits
# for all pods to become Ready.

# Always collect diagnostics (pod descriptions and logs for all containers)
# at the end of the run, regardless of success or failure.
dump_pod_info() {
    echo "\n================= Cluster diagnostics (all namespaces) ================="
    # Pod summary across namespaces
    kubectl get pods -A -o wide || true

    # Describe and fetch logs for each pod and container (including init containers)
    # Extract "namespace name" pairs using jsonpath
    local pods_list
    pods_list=$(kubectl get pods -A -o jsonpath='{range .items[*]}{.metadata.namespace}{" "}{.metadata.name}{"\n"}{end}' 2>/dev/null || true)
    while read -r ns pod; do
        if [ -z "${ns:-}" ] || [ -z "${pod:-}" ]; then continue; fi
        echo "\n----- Describe: $ns/$pod -----"
        kubectl describe pod "$pod" -n "$ns" || true

        # Init containers
        local init_containers
        init_containers=$(kubectl get pod "$pod" -n "$ns" -o jsonpath='{.spec.initContainers[*].name}' 2>/dev/null || true)
        for c in $init_containers; do
            echo "\n>>> Logs for init container $ns/$pod/$c (current, last 200 lines)"
            kubectl logs "$pod" -n "$ns" -c "$c" --tail=200 || true
            echo ">>> Logs for init container $ns/$pod/$c (previous, last 200 lines)"
            kubectl logs "$pod" -n "$ns" -c "$c" -p --tail=200 || true
        done

        # App containers
        local app_containers
        app_containers=$(kubectl get pod "$pod" -n "$ns" -o jsonpath='{.spec.containers[*].name}' 2>/dev/null || true)
        for c in $app_containers; do
            echo "\n>>> Logs for container $ns/$pod/$c (current, last 200 lines)"
            kubectl logs "$pod" -n "$ns" -c "$c" --tail=200 || true
            echo ">>> Logs for container $ns/$pod/$c (previous, last 200 lines)"
            kubectl logs "$pod" -n "$ns" -c "$c" -p --tail=200 || true
        done
    done <<< "$pods_list"

    echo "\n=== Recent cluster events (last 200) ==="
    kubectl get events -A --sort-by=.metadata.creationTimestamp | tail -n 200 || true
    echo "=======================================================================\n"
}

# Register trap to always run diagnostics
trap 'dump_pod_info' EXIT

echo "Setting up Kubernetes (KinD) cluster for Helm chart tests..."

# Install kubectl
if ! command -v kubectl >/dev/null 2>&1; then
    echo "Installing kubectl..."
    curl -sSL -o kubectl "https://storage.googleapis.com/kubernetes-release/release/$(curl -sSL https://storage.googleapis.com/kubernetes-release/release/stable.txt)/bin/linux/amd64/kubectl"
    sudo install -m 0755 kubectl /usr/local/bin/kubectl
    rm -f kubectl
fi

# Install kind
if ! command -v kind >/dev/null 2>&1; then
    echo "Installing kind..."
    curl -sSL -o kind https://kind.sigs.k8s.io/dl/v0.23.0/kind-linux-amd64
    sudo install -m 0755 kind /usr/local/bin/kind
    rm -f kind
fi

# Install Helm
if ! command -v helm >/dev/null 2>&1; then
    echo "Installing Helm..."
    curl -fsSL --retry 5 --retry-all-errors https://raw.githubusercontent.com/helm/helm/main/scripts/get-helm-3 | bash
fi

# Create cluster
CLUSTER_NAME="oneuptime-ci"
if ! kind get clusters | grep -q "^${CLUSTER_NAME}$"; then
    echo "Creating KinD cluster: ${CLUSTER_NAME}"
    kind create cluster --name "${CLUSTER_NAME}" --wait 180s
fi

echo "KinD cluster is ready. Ensuring default StorageClass is available."
# KinD ships with a local-path-provisioner in local-path-storage namespace
# and a StorageClass named "standard". Wait for the provisioner and ensure
# the storage class is marked as default.
kubectl wait --for=condition=Available --timeout=120s -n local-path-storage deploy/local-path-provisioner
kubectl annotate storageclass standard storageclass.kubernetes.io/is-default-class="true" --overwrite || true

echo "Cluster Nodes:"
kubectl get nodes -o wide

echo "Installing OneUptime via Helm"
kubectl get pods -A || true

# Install OneUptime. Override storageClass to local-path for KinD
install_oneuptime() {
    helm install oneuptime ../../HelmChart/Public/oneuptime \
        -f ../../HelmChart/Public/oneuptime/values.yaml \
        -f ./ci-values.yaml
}
install_oneuptime


# Lists workload pods in the default namespace that are not ready yet, one pod
# name per line. Prints "__NO_WORKLOAD_PODS__" when no non-CronJob workload pods
# exist yet, and returns non-zero when kubectl fails.
#
# Readiness rules:
#  - Pods owned by a CronJob's Job (for example, the scheduled oneuptime-doctor
#    CronJob ticking during a cold boot or reinstall) are ignored: a scheduled
#    run that fails before the app finishes starting stays in Job history even
#    after all workloads come up and a later tick succeeds.
#  - Pods owned by a standalone Job (for example, oneuptime-migrate-1) are ready
#    once their owning Job has condition Complete=True (so an earlier failed
#    attempt pod superseded by a successful retry does not fail readiness) or
#    the pod itself is Completed/Succeeded; while the Job is still running or
#    failed without completing, its pods remain not ready.
#  - All other pods (Deployments, StatefulSets, DaemonSets, bare pods) are ready
#    when STATUS is Completed/Succeeded or STATUS is Running with READY x/y
#    where y > 0 and x == y.
list_not_ready_workload_pods() {
    local pods_output pod_owners jobs_info

    pods_output=$(kubectl get pods --no-headers 2>/dev/null) || return 1
    if [ -z "$pods_output" ]; then
        printf '%s\n' "__NO_WORKLOAD_PODS__"
        return 0
    fi

    pod_owners=$(kubectl get pods -o jsonpath='{range .items[*]}{.metadata.name}{"\t"}{range .metadata.ownerReferences[*]}{.kind}{":"}{.name}{","}{end}{"\n"}{end}' 2>/dev/null) || return 1
    jobs_info=$(kubectl get jobs -o jsonpath='{range .items[*]}{.metadata.name}{"\t"}{range .metadata.ownerReferences[*]}{.kind}{","}{end}{"\t"}{range .status.conditions[*]}{.type}{"="}{.status}{","}{end}{"\n"}{end}' 2>/dev/null) || return 1

    printf '%s\n' \
        "---JOBS---" "$jobs_info" \
        "---OWNERS---" "$pod_owners" \
        "---PODS---" "$pods_output" | awk '
        BEGIN { section = ""; workload_pods = 0 }
        $0 == "---JOBS---"   { section = "jobs"; next }
        $0 == "---OWNERS---" { section = "owners"; next }
        $0 == "---PODS---"   { section = "pods"; next }
        $0 == ""             { next }

        section == "jobs" {
            n = split($0, f, "\t")
            job = f[1]
            owners = (n >= 2 ? f[2] : "")
            conds = (n >= 3 ? f[3] : "")
            if (("," owners ",") ~ /,CronJob,/) {
                cron_job[job] = 1
            }
            if (("," conds ",") ~ /,Complete=True,/) {
                complete_job[job] = 1
            }
            next
        }

        section == "owners" {
            n = split($0, f, "\t")
            pod = f[1]
            owners = (n >= 2 ? f[2] : "")
            m = split(owners, refs, ",")
            for (i = 1; i <= m; i++) {
                if (substr(refs[i], 1, 4) == "Job:") {
                    pod_job[pod] = substr(refs[i], 5)
                    break
                }
            }
            next
        }

        section == "pods" {
            name = $1
            ready = $2
            status = $3
            if (name in pod_job) {
                job = pod_job[name]
                if (job in cron_job) {
                    next
                }
                workload_pods++
                if (job in complete_job) {
                    next
                }
                if (status == "Completed" || status == "Succeeded") {
                    next
                }
                print name
                next
            }
            workload_pods++
            if (status == "Completed" || status == "Succeeded") {
                next
            }
            split(ready, arr, "/")
            if (status == "Running" && (arr[2] + 0) > 0 && arr[1] == arr[2]) {
                next
            }
            print name
        }

        END {
            if (workload_pods == 0) {
                print "__NO_WORKLOAD_PODS__"
            }
        }
    '
}

# Wait for all workload pods in the default namespace to be ready, checking up
# to <max attempts> times, 30 seconds apart. Returns non-zero, after printing
# what is not ready, when they never all are.
wait_for_pods_ready() {
    local max_attempts="$1"
    local attempt=1
    local sleep_seconds="${WAIT_FOR_PODS_SLEEP_SECONDS:-30}"
    local not_ready_pods not_ready_snapshot pod

    echo "Waiting for all pods to be ready..."
    while [ $attempt -le "$max_attempts" ]; do
        # Get not-ready workload pods; treat kubectl errors/refusals as not-ready and retry
        if ! not_ready_pods=$(list_not_ready_workload_pods); then
            echo "Attempt $attempt/$max_attempts: kubectl not ready yet (connection error)."
            echo "Waiting for $sleep_seconds seconds before rechecking..."
            sleep "$sleep_seconds"
            attempt=$((attempt + 1))
            continue
        fi

        # If there are no non-CronJob workload pods yet, keep waiting
        if [ "$not_ready_pods" = "__NO_WORKLOAD_PODS__" ]; then
            echo "Attempt $attempt/$max_attempts: No workload pods found yet."
            echo "Waiting for $sleep_seconds seconds before rechecking..."
            sleep "$sleep_seconds"
            attempt=$((attempt + 1))
            continue
        fi

        if [ -z "$not_ready_pods" ]; then
            echo "All pods are ready."
            kubectl get pods -o wide || true
            return 0
        fi

        echo "Attempt $attempt/$max_attempts: Not all pods are ready yet."
        echo "Waiting on pods: $(printf '%s\n' "$not_ready_pods" | tr '\n' ' ')"
        echo "Current pod status:"
        kubectl get pods -o wide || true
        echo "Waiting for $sleep_seconds seconds before rechecking..."
        sleep "$sleep_seconds"
        attempt=$((attempt + 1))
    done

    echo "Pods are not ready after $max_attempts attempts."
    echo "Current pod status:"
    kubectl get pods -o wide || true

    echo "\nCluster events (last 200):"
    kubectl get events --sort-by=.metadata.creationTimestamp | tail -n 200 || true

    # Recompute not-ready pods for diagnostics
    not_ready_snapshot=$(list_not_ready_workload_pods || true)
    if [ -n "$not_ready_snapshot" ] && [ "$not_ready_snapshot" != "__NO_WORKLOAD_PODS__" ]; then
        for pod in $not_ready_snapshot; do
            echo "\nDescribing pod: $pod"
            kubectl describe pod "$pod" || true
            echo "Logs (last 200 lines) for pod: $pod"
            kubectl logs "$pod" --all-containers=true --tail=200 || true
        done
    fi
    return 1
}

wait_for_pods_ready 90 || exit 1

# Every pod is Burstable (or Guaranteed): a stock install requests CPU and
# memory for each container (#12133), so none is BestEffort, the class the
# kubelet evicts first and the scheduler reserves nothing for.
# Tests/Ops/HelmStockResources.test.js holds the rendered chart to the same.
echo "Checking each pod's QoS class..."
kubectl get pods -o jsonpath='{range .items[*]}{.metadata.name}{" "}{.status.qosClass}{"\n"}{end}'
best_effort_pods=$(kubectl get pods -o jsonpath='{range .items[*]}{.metadata.name}{" "}{.status.qosClass}{"\n"}{end}' | awk '$2 == "BestEffort" {print $1}')
if [ -n "$best_effort_pods" ]; then
    echo "These pods are BestEffort: they request no CPU and no memory."
    echo "$best_effort_pods"
    exit 1
fi
echo "No pod is BestEffort."

# Uninstall, and install again under the same name (#12852).
#
# helm uninstall keeps the chart's Secrets and the databases' volumes, and
# installing again is the commonest way people try to fix an install. The new
# install has to take its keys and database passwords back from the kept
# Secrets. With new ones, the kept PostgreSQL refuses OneUptime, which keeps
# the password of its first start, and nobody can sign in: ENCRYPTION_SECRET is
# the pepper of every password hash, and the key of everything encrypted. So
# an account made before the uninstall has to sign in after it, on a
# OneUptime that is Ready again on its kept data.
# suites/secrets-lifecycle.sh checks the same install keeps every value.
REINSTALL_PORT=18080
REINSTALL_EMAIL="reinstall-check@example.com"
REINSTALL_PASSWORD="Reinstall-$(od -An -N12 -tx1 /dev/urandom | tr -d ' \n')"
REINSTALL_ACCOUNT="\"email\":{\"_type\":\"Email\",\"value\":\"${REINSTALL_EMAIL}\"},\"password\":{\"_type\":\"HashedString\",\"value\":\"${REINSTALL_PASSWORD}\"}"

# POSTs JSON to OneUptime through its nginx Service and prints the HTTP status.
oneuptime_post() {
    # oneuptime_post <path> <json body>
    local forward status
    kubectl port-forward service/oneuptime-nginx "${REINSTALL_PORT}:80" >/dev/null 2>&1 &
    forward=$!
    # Until the forward listens. The request itself is sent once.
    curl --silent --output /dev/null --max-time 10 --retry 30 --retry-delay 2 --retry-connrefused \
        "http://localhost:${REINSTALL_PORT}/" || true
    status=$(curl --silent --output /dev/null --write-out '%{http_code}' --max-time 60 \
        --header 'Content-Type: application/json' --data "$2" \
        "http://localhost:${REINSTALL_PORT}$1" || true)
    kill "$forward" 2>/dev/null || true
    wait "$forward" 2>/dev/null || true
    echo "$status"
}

# A new install's first account becomes its admin, and only a sign-up that
# carries the server's setup token creates it (#12837): the token the chart
# keeps in its Secret, which helm install's notes say how to read.
SETUP_TOKEN=$(kubectl get secret oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)
if [ -z "$SETUP_TOKEN" ]; then
    echo "The chart's Secret oneuptime-secrets holds no setup-token."
    exit 1
fi

echo "Signing up an account before the uninstall..."
signup_status=$(oneuptime_post /api/identity/signup \
    "{\"data\":{${REINSTALL_ACCOUNT},\"name\":{\"_type\":\"Name\",\"value\":\"Reinstall Check\"},\"companyName\":\"Reinstall Check\",\"companyPhoneNumber\":{\"_type\":\"Phone\",\"value\":\"+15551234567\"}},\"miscDataProps\":{\"setupToken\":\"${SETUP_TOKEN}\"}}")
if [ "$signup_status" != "200" ]; then
    echo "Signing up answered ${signup_status}, not 200."
    exit 1
fi

echo "Uninstalling OneUptime, keeping its Secrets and volumes..."
helm uninstall oneuptime
attempt=1
while [ -n "$(kubectl get pods --no-headers 2>/dev/null || true)" ]; do
    if [ $attempt -gt 60 ]; then
        echo "The pods are still there 10 minutes after the uninstall."
        kubectl get pods -o wide || true
        exit 1
    fi
    sleep 10
    attempt=$((attempt + 1))
done
kubectl get secrets
kubectl get pvc

echo "Installing OneUptime again under the same name..."
reinstall_output=$(install_oneuptime)
echo "$reinstall_output"
if ! grep -qF "Reused the keys and database passwords kept from an earlier install of oneuptime" <<<"$reinstall_output"; then
    echo "The install notes do not say that the kept keys were reused."
    exit 1
fi

wait_for_pods_ready 40 || exit 1

echo "Signing in with the account made before the uninstall..."
login_status=$(oneuptime_post /api/identity/login "{\"data\":{${REINSTALL_ACCOUNT}}}")
if [ "$login_status" != "200" ]; then
    echo "Signing in after installing again answered ${login_status}, not 200: the install did not keep its keys."
    exit 1
fi
echo "The account made before the uninstall signs in: the install kept its keys and its data."
