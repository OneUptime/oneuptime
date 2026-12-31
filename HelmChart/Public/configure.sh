#!/usr/bin/env bash
#
# OneUptime on Kubernetes: the Helm values for your cluster
#
# Asks what the Docker Compose installer asks - the address people open
# OneUptime at, how they reach it, HTTPS, the size, databases of your own,
# GitOps - after reading your cluster, and writes a commented values.yaml for
# the OneUptime Helm chart:
#
#   curl -fsSL https://helm-chart.oneuptime.com/configure.sh | bash
#
# Then it prints the helm command that installs OneUptime with it. It changes
# nothing in the cluster: it runs kubectl get, and helm template to check the
# values it wrote against the chart.
#
# What it reads, with kubectl's current context:
#   - the nodes: the cloud they run on, and the CPU and memory they have to
#     allocate, which scale: auto chooses a size from;
#   - whether a LoadBalancer Service gets an address here: a cloud's load
#     balancers, MetalLB or Cilium, or a LoadBalancer Service that has one;
#   - the ingress classes, Gateway API's Gateways and their classes, and
#     cert-manager's ClusterIssuers;
#   - the StorageClasses, and which one is the default;
#   - the namespace's Pod Security level, and whether this is OpenShift or
#     GKE Autopilot;
#   - whether KEDA or CloudNativePG already run here;
#   - what the address resolves to.
#
# Without questions (CI, a script of your own), set any of these; it asks for
# the rest when there is someone to ask, and takes its defaults otherwise:
#
#   ONEUPTIME_HOST=oneuptime.example.com   the address people open (host)
#   ONEUPTIME_EXPOSURE=loadBalancer|ingress|gateway|nodePort
#   ONEUPTIME_INGRESS_CLASS=nginx          your ingress controller's class
#   ONEUPTIME_GATEWAY=namespace/name       your Gateway
#   ONEUPTIME_PROXIES_IN_FRONT=0           CDNs or proxies in front of that,
#                                          adding to X-Forwarded-For
#   ONEUPTIME_METALLB_ADDRESSES=192.0.2.10-192.0.2.20
#   ONEUPTIME_TLS=letsEncrypt|external|none
#   ONEUPTIME_LETS_ENCRYPT_EMAIL=ops@example.com
#   ONEUPTIME_CLUSTER_ISSUER=letsencrypt   cert-manager's, for your ingress
#   ONEUPTIME_SCALE=small|medium|large|petabyte|auto
#   ONEUPTIME_STORAGE_CLASS=standard
#   ONEUPTIME_EXTERNAL_POSTGRES=host[:port]       or no; with
#     ONEUPTIME_EXTERNAL_POSTGRES_USER, ONEUPTIME_EXTERNAL_POSTGRES_DATABASE
#   ONEUPTIME_EXTERNAL_CLICKHOUSE=host[:port]     or no; with
#     ONEUPTIME_EXTERNAL_CLICKHOUSE_USER, ONEUPTIME_EXTERNAL_CLICKHOUSE_DATABASE,
#     ONEUPTIME_EXTERNAL_CLICKHOUSE_HTTPS=yes|no
#   ONEUPTIME_EXTERNAL_VALKEY=host[:port]         or no; with
#     ONEUPTIME_EXTERNAL_VALKEY_PASSWORD=yes|no   whether it asks for one
#   ONEUPTIME_GITOPS=no|argocd|flux|other  what installs the chart
#   ONEUPTIME_NAMESPACE=oneuptime          ONEUPTIME_RELEASE=oneuptime
#   ONEUPTIME_KUBE_CONTEXT=staging         a kubectl context, not the current
#   ONEUPTIME_VALUES_FILE=values.yaml      where to write the values
#   ONEUPTIME_CHART=./oneuptime            the chart to check them with, or
#                                          none. Empty: ./oneuptime beside
#                                          this script, or the published one
#   ONEUPTIME_SKIP_CLUSTER=true            write the values without reading
#                                          a cluster
#
# And, for tests:
#   ONEUPTIME_CONFIGURE_INPUT   where answers are read from (/dev/tty)
#   ONEUPTIME_KUBECTL, ONEUPTIME_HELM   the commands it runs (kubectl, helm)
#
# A values file already there is kept, as <file>.<time>.bak. A password is
# never asked here, nor written to a file: for a database of your own, and
# for the keys of a GitOps tool that renders with helm template, it writes
# the kubectl commands that make those Secrets, in oneuptime-secrets.sh.
#
# Exit codes: 0, the values are written (and the chart takes them, when it
# could check); 1, it stopped, or the chart refuses them, and says why.
#
# Bash 3.2 or later: the /bin/bash macOS ships runs it.
# Tests/Ops/HelmConfigure.test.js runs it against a fake cluster, and checks
# the values it writes with the chart.

set -u
set -o pipefail
set -f

NAMESPACE="${ONEUPTIME_NAMESPACE:-oneuptime}"
RELEASE="${ONEUPTIME_RELEASE:-oneuptime}"
KUBE_CONTEXT="${ONEUPTIME_KUBE_CONTEXT:-}"
VALUES_FILE="${ONEUPTIME_VALUES_FILE:-values.yaml}"
INPUT="${ONEUPTIME_CONFIGURE_INPUT:-/dev/tty}"
KUBECTL_COMMAND="${ONEUPTIME_KUBECTL:-kubectl}"
HELM_COMMAND="${ONEUPTIME_HELM:-helm}"
SKIP_CLUSTER="${ONEUPTIME_SKIP_CLUSTER:-false}"
CHART_REPOSITORY="https://helm-chart.oneuptime.com/"
DOCS="https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs"

# The ingress classes the chart knows, which it sets trustedProxyHops and
# annotations for (templates/_edge.tpl).
KNOWN_INGRESS_CLASSES="nginx traefik alb gce gce-internal"

case "${1:-}" in
  -h | --help)
    awk 'NR == 1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "${BASH_SOURCE[0]:-configure.sh}" 2>/dev/null ||
      echo "See https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/configure.sh"
    exit 0
    ;;
  "") ;;
  *)
    echo "configure.sh takes no arguments: it asks, or reads ONEUPTIME_* variables. Run it with --help for them." >&2
    exit 1
    ;;
esac

# ---------------------------------------------------------------------------
# Output
# ---------------------------------------------------------------------------

if [ -t 1 ] && [ -z "${NO_COLOR:-}" ]; then
  RED=$'\033[0;31m'
  GREEN=$'\033[0;32m'
  YELLOW=$'\033[1;33m'
  BLUE=$'\033[0;34m'
  BOLD=$'\033[1m'
  NC=$'\033[0m'
else
  RED=""
  GREEN=""
  YELLOW=""
  BLUE=""
  BOLD=""
  NC=""
fi

say() {
  printf '%s\n' "$*"
}

step() {
  say ""
  say "${BLUE}==>${NC} ${BOLD}$*${NC}"
}

done_line() {
  say "${GREEN}✓${NC} $*"
}

warn() {
  say "${YELLOW}!${NC} $*"
}

note() {
  say "  $*"
}

fail() {
  say "${RED}✗${NC} $*" >&2
  exit 1
}

TMP_DIR=$(mktemp -d 2>/dev/null || mktemp -d -t oneuptime-configure)
trap 'rm -rf "$TMP_DIR"' EXIT

# ---------------------------------------------------------------------------
# Text
# ---------------------------------------------------------------------------

trim() {
  printf '%s' "$1" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//'
}

lower() {
  printf '%s' "$1" | tr '[:upper:]' '[:lower:]'
}

# A double-quoted YAML scalar, for any text.
yaml_string() {
  printf '"%s"' "$(printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g')"
}

# kubectl's tab-separated lines ($1) with | between the fields, for read.
fields() {
  printf '%s\n' "$1" | tr '\t' '|'
}

# Text ($1) as YAML comment lines of at most 79 characters.
comment() {
  printf '%s\n' "$1" | fold -s -w 77 | sed -e 's/[[:space:]]*$//' -e 's/^/# /'
}

# Whether $1 is a whole number.
is_number() {
  case "$1" in
    "" | *[!0-9]*) return 1 ;;
  esac
  return 0
}

# CPU (250m, 4, 0.5) in millicores.
millicores() {
  awk -v q="$1" 'BEGIN {
    if (q ~ /m$/) { sub(/m$/, "", q); printf "%.0f", q + 0; exit }
    if (q ~ /u$/) { sub(/u$/, "", q); printf "%.0f", q / 1000; exit }
    if (q ~ /n$/) { sub(/n$/, "", q); printf "%.0f", q / 1000000; exit }
    printf "%.0f", q * 1000
  }'
}

# Memory (16318412Ki, 32Gi, 1000M, 1073741824) in bytes.
bytes() {
  awk -v q="$1" 'BEGIN {
    n = q; unit = q
    sub(/[A-Za-z]+$/, "", n); sub(/^[0-9.]+/, "", unit)
    f = 1
    if (unit == "Ki") f = 1024; else if (unit == "Mi") f = 1024 ^ 2
    else if (unit == "Gi") f = 1024 ^ 3; else if (unit == "Ti") f = 1024 ^ 4
    else if (unit == "Pi") f = 1024 ^ 5; else if (unit == "k") f = 1000
    else if (unit == "M") f = 1000 ^ 2; else if (unit == "G") f = 1000 ^ 3
    else if (unit == "T") f = 1000 ^ 4; else if (unit == "P") f = 1000 ^ 5
    printf "%.0f", n * f
  }'
}

# Millicores ($1) and bytes ($2) as "11.6 CPUs and 44.9 GiB".
cpu_and_memory() {
  awk -v c="$1" -v m="$2" 'BEGIN { printf "%.1f CPUs and %.1f GiB", c / 1000, m / 1073741824 }'
}

# The address people open, as typed: without http(s)://, a path, spaces or
# capitals.
cleaned_host() {
  local value
  value=$(lower "$(trim "$1")")
  value="${value#http://}"
  value="${value#https://}"
  value="${value%%/*}"
  printf '%s' "$value"
}

# host without its port, in lower case; an IPv6 address keeps its brackets.
host_name_of() {
  case "$1" in
    \[*) printf '%s]' "${1%%]*}" ;;
    *) lower "${1%%:*}" ;;
  esac
}

# Whether a name ($1, without port) is one Let's Encrypt and DNS have nothing
# for: localhost, or an IP address.
is_ip_or_local() {
  case "$1" in
    \[* | localhost | *.localhost) return 0 ;;
  esac
  printf '%s' "$1" | grep -Eq '^[0-9]{1,3}(\.[0-9]{1,3}){3}$'
}

# ---------------------------------------------------------------------------
# Questions
# ---------------------------------------------------------------------------

# Whether there is someone to ask: a terminal (also under curl | bash, whose
# input is the script), or the answers file the tests give.
can_ask() {
  if [ "$INPUT" != "/dev/tty" ]; then
    [ -r "$INPUT" ]
    return
  fi
  (: </dev/tty) 2>/dev/null
}

ASKING="false"
if can_ask && exec 3<"$INPUT"; then
  ASKING="true"
fi

# One line from the person, or "" at the end of the answers.
read_answer() {
  local answer=""
  IFS= read -r answer <&3 || true
  if [ "$INPUT" != "/dev/tty" ]; then
    printf '%s\n' "$answer" >&2
  fi
  trim "$answer"
}

# ask PROMPT [DEFAULT]: the answer, or DEFAULT for none, or when there is
# nobody to ask. Prompts go to stderr, as the answer is the output.
ask() {
  local prompt="$1"
  local default="${2:-}"
  local answer
  if [ "$ASKING" != "true" ]; then
    printf '%s' "$default"
    return 0
  fi
  if [ -n "$default" ]; then
    printf '%s [%s]: ' "$prompt" "$default" >&2
  else
    printf '%s: ' "$prompt" >&2
  fi
  answer=$(read_answer)
  printf '%s' "${answer:-$default}"
}

# yes_no PROMPT DEFAULT(yes|no): yes or no.
yes_no() {
  local answer
  answer=$(lower "$(ask "$1 (yes/no)" "$2")")
  case "$answer" in
    y | yes | true | 1) printf 'yes' ;;
    n | no | false | 0) printf 'no' ;;
    *) printf '%s' "$2" ;;
  esac
}

# choose PROMPT DEFAULT "VALUE|DESCRIPTION"...: one of the VALUEs, by its
# number or its name, or DEFAULT.
choose() {
  local prompt="$1"
  local default="$2"
  shift 2
  local option value index default_index="" answer tries=0
  if [ "$ASKING" != "true" ]; then
    printf '%s' "$default"
    return 0
  fi
  printf '\n%s\n' "$prompt" >&2
  index=1
  for option in "$@"; do
    value="${option%%|*}"
    printf '  %d) %-13s %s\n' "$index" "$value" "${option#*|}" >&2
    if [ "$value" = "$default" ]; then
      default_index="$index"
    fi
    index=$((index + 1))
  done
  while [ "$tries" -lt 3 ]; do
    printf 'Choice [%s]: ' "${default_index:-$default}" >&2
    answer=$(read_answer)
    if [ -z "$answer" ]; then
      printf '%s' "$default"
      return 0
    fi
    index=1
    for option in "$@"; do
      value="${option%%|*}"
      if [ "$answer" = "$index" ] || [ "$(lower "$answer")" = "$(lower "$value")" ]; then
        printf '%s' "$value"
        return 0
      fi
      index=$((index + 1))
    done
    printf '  %s is not one of these: give its number or its name.\n' "$answer" >&2
    tries=$((tries + 1))
  done
  printf '%s' "$default"
}

# yes for y, yes, true or 1 ($1), and no for anything else.
yes_or_no() {
  case "$(lower "$1")" in
    y | yes | true | 1) printf 'yes' ;;
    *) printf 'no' ;;
  esac
}

# What ends TLS in front of the chart's gateway, for exposure $EXPOSURE.
front_of_gateway() {
  case "$EXPOSURE" in
    ingress) printf 'ingress controller' ;;
    gateway) printf 'Gateway' ;;
    *) printf 'load balancer, proxy or CDN' ;;
  esac
}

# The canonical value of an answer, or "" when it is none of the choices.
canonical_exposure() {
  case "$(lower "$1")" in
    loadbalancer | load-balancer | lb) printf 'loadBalancer' ;;
    ingress | ingress-controller) printf 'ingress' ;;
    gateway | gateway-api | gatewayapi) printf 'gateway' ;;
    nodeport | node-port) printf 'nodePort' ;;
  esac
}

canonical_tls() {
  case "$(lower "$1")" in
    letsencrypt | lets-encrypt | le) printf 'letsEncrypt' ;;
    external | ingress | proxy | gateway) printf 'external' ;;
    none | http | no) printf 'none' ;;
  esac
}

canonical_scale() {
  case "$(lower "$1")" in
    small | medium | large | petabyte | auto) lower "$1" ;;
  esac
}

canonical_gitops() {
  case "$(lower "$1")" in
    no | none | false | "") printf 'no' ;;
    argocd | argo | argo-cd) printf 'argocd' ;;
    flux | fluxcd) printf 'flux' ;;
    other | helm-template | kustomize) printf 'other' ;;
  esac
}

# An ONEUPTIME_* value ($2, named $1) checked by canonical_$3; or, when it is
# none of the choices ($4), says so and returns 1, for the caller to stop:
#   EXPOSURE=$(from_environment ...) || exit 1
from_environment() {
  local value
  value=$("canonical_$3" "$2")
  if [ -z "$value" ]; then
    say "${RED}✗${NC} $1=$2 is not one of $4." >&2
    return 1
  fi
  printf '%s' "$value"
}

# ---------------------------------------------------------------------------
# The cluster, read-only
# ---------------------------------------------------------------------------

CLUSTER="unread"
CONTEXT_NAME=""
# How long a call may take. Empty in a pod, where kubectl has no context: there
# it reads the pod's service account, but not when a flag changes its
# configuration (#22198).
KUBECTL_LIMIT="--request-timeout=15s"

kc() {
  # shellcheck disable=SC2086
  if [ -n "$KUBE_CONTEXT" ]; then
    $KUBECTL_COMMAND --context "$KUBE_CONTEXT" $KUBECTL_LIMIT "$@" </dev/null
  else
    $KUBECTL_COMMAND $KUBECTL_LIMIT "$@" </dev/null
  fi
}

# kubectl get $@: KGET_OUT holds what it printed, KGET_STATUS says how it
# went: ok, missing (no such kind or object here), forbidden, or failed.
KGET_OUT=""
KGET_STATUS=""
KGET_ERROR=""
kget() {
  KGET_OUT=""
  KGET_ERROR=""
  if KGET_OUT=$(kc get "$@" 2>"$TMP_DIR/kget.err"); then
    KGET_STATUS="ok"
    return 0
  fi
  KGET_ERROR=$(head -n 1 "$TMP_DIR/kget.err")
  if grep -Eqi "doesn't have a resource type|could not find the requested resource|no matches for kind|notfound|not found" "$TMP_DIR/kget.err"; then
    KGET_STATUS="missing"
  elif grep -qi 'forbidden' "$TMP_DIR/kget.err"; then
    KGET_STATUS="forbidden"
  else
    KGET_STATUS="failed"
  fi
  return 1
}

# Facts the questions and the values use.
NODE_COUNT=0
USABLE_NODES=0
OTHER_OS_NODES=0
NODE_CPU=0
NODE_MEMORY=0
NODES_READ="no"
PLATFORM=""
AUTOPILOT="no"
LB_SERVICES=""
METALLB="no"
METALLB_POOLS=""
CILIUM_POOLS=""
INGRESS_CLASSES=""
GATEWAY_API="unknown"
GATEWAYS=""
GATEWAY_CLASSES=""
ISSUERS=""
STORAGE_READ="no"
STORAGE_CLASSES=""
DEFAULT_STORAGE_CLASS=""
PSA_LEVEL=""
NAMESPACE_EXISTS="unknown"
OPENSHIFT="no"
KEDA_PRESENT="no"
CNPG_PRESENT="no"

# The cloud or distribution a node's providerID ($1) or name ($2) names.
platform_of() {
  case "$1" in
    aws://*) printf 'aws' ;;
    gce://*) printf 'gce' ;;
    azure://*) printf 'azure' ;;
    digitalocean://*) printf 'digitalocean' ;;
    linode://*) printf 'linode' ;;
    hcloud://*) printf 'hetzner' ;;
    oci://* | ocid1.*) printf 'oracle' ;;
    ibm://*) printf 'ibm' ;;
    scaleway://*) printf 'scaleway' ;;
    vultr://*) printf 'vultr' ;;
    civo://*) printf 'civo' ;;
    exoscale://*) printf 'exoscale' ;;
    openstack://*) printf 'openstack' ;;
    vsphere://*) printf 'vsphere' ;;
    k3s://*) printf 'k3s' ;;
    kind://*) printf 'kind' ;;
    *)
      case "$2" in
        minikube | minikube-*) printf 'minikube' ;;
        docker-desktop) printf 'docker-desktop' ;;
      esac
      ;;
  esac
}

platform_label() {
  case "$1" in
    aws) printf 'AWS' ;;
    gce) printf 'Google Cloud' ;;
    azure) printf 'Azure' ;;
    digitalocean) printf 'DigitalOcean' ;;
    linode) printf 'Akamai (Linode)' ;;
    hetzner) printf 'Hetzner Cloud' ;;
    oracle) printf 'Oracle Cloud' ;;
    ibm) printf 'IBM Cloud' ;;
    scaleway) printf 'Scaleway' ;;
    vultr) printf 'Vultr' ;;
    civo) printf 'Civo' ;;
    exoscale) printf 'Exoscale' ;;
    openstack) printf 'OpenStack' ;;
    vsphere) printf 'vSphere' ;;
    k3s) printf 'k3s' ;;
    kind) printf 'kind' ;;
    minikube) printf 'minikube' ;;
    docker-desktop) printf 'Docker Desktop' ;;
    *) printf '%s' "$1" ;;
  esac
}

read_nodes() {
  local name provider unschedulable cpu memory taints ready os usable
  kget nodes -o 'jsonpath={range .items[*]}{.metadata.name}{"\t"}{.spec.providerID}{"\t"}{.spec.unschedulable}{"\t"}{.status.allocatable.cpu}{"\t"}{.status.allocatable.memory}{"\t"}{range .spec.taints[*]}{.effect}{" "}{end}{"\t"}{range .status.conditions[?(@.type=="Ready")]}{.status}{end}{"\t"}{.metadata.labels.kubernetes\.io/os}{"\n"}{end}'
  if [ "$KGET_STATUS" != "ok" ]; then
    NODES_READ="$KGET_STATUS"
    warn "Could not list the nodes ($KGET_ERROR): the size and the load balancer are not checked against them."
    return
  fi
  NODES_READ="yes"
  while IFS='|' read -r name provider unschedulable cpu memory taints ready os; do
    [ -z "$name" ] && continue
    NODE_COUNT=$((NODE_COUNT + 1))
    if [ -z "$PLATFORM" ]; then
      PLATFORM=$(platform_of "$provider" "$name")
    fi
    case "$name" in
      gk3-*) AUTOPILOT="yes" ;;
    esac
    # As scale: auto counts them (templates/_scale.tpl): ready, schedulable,
    # without a NoSchedule or NoExecute taint, and not labelled with another
    # OS than Linux: every pod pins kubernetes.io/os: linux, as every image
    # the chart runs is built for Linux only, so a Windows node of a mixed
    # cluster runs none of them. The chart also counts what its chart-wide
    # nodeSelector, affinity and tolerations allow, which this script does
    # not write.
    usable="yes"
    [ "$unschedulable" = "true" ] && usable="no"
    case " $taints " in
      *" NoSchedule "* | *" NoExecute "*) usable="no" ;;
    esac
    [ "$ready" = "True" ] || usable="no"
    if [ -n "$os" ] && [ "$os" != "linux" ]; then
      usable="no"
      OTHER_OS_NODES=$((OTHER_OS_NODES + 1))
    fi
    if [ "$usable" = "yes" ]; then
      USABLE_NODES=$((USABLE_NODES + 1))
      NODE_CPU=$((NODE_CPU + $(millicores "${cpu:-0}")))
      NODE_MEMORY=$((NODE_MEMORY + $(bytes "${memory:-0}")))
    fi
  done <<<"$(fields "$KGET_OUT")"
  if [ "$USABLE_NODES" -gt 0 ]; then
    done_line "$NODE_COUNT node(s)$([ -n "$PLATFORM" ] && printf ' on %s' "$(platform_label "$PLATFORM")"); OneUptime can run on $USABLE_NODES of them, with $(cpu_and_memory "$NODE_CPU" "$NODE_MEMORY") to allocate.$([ "$OTHER_OS_NODES" -gt 0 ] && printf ' It runs on Linux nodes only, which leaves out %s.' "$OTHER_OS_NODES")"
  elif [ "$OTHER_OS_NODES" -gt 0 ]; then
    warn "$NODE_COUNT node(s), none of which OneUptime can run on: cordoned, tainted NoSchedule or NoExecute, not ready, or not Linux."
  else
    warn "$NODE_COUNT node(s), none of which OneUptime can run on: cordoned, tainted NoSchedule or NoExecute, or not ready."
  fi
}

read_load_balancers() {
  if kget services --all-namespaces -o 'jsonpath={range .items[?(@.spec.type=="LoadBalancer")]}{.metadata.namespace}/{.metadata.name}{"\t"}{.status.loadBalancer.ingress[0].ip}{.status.loadBalancer.ingress[0].hostname}{"\n"}{end}'; then
    LB_SERVICES=$(printf '%s\n' "$KGET_OUT" | awk -F '\t' '$1 != "" && $2 != ""')
  fi
  if kget ipaddresspools.metallb.io --all-namespaces -o 'jsonpath={range .items[*]}{.metadata.namespace}/{.metadata.name}{"\n"}{end}'; then
    METALLB="yes"
    METALLB_POOLS=$(printf '%s\n' "$KGET_OUT" | sed '/^$/d')
  elif [ "$KGET_STATUS" = "forbidden" ]; then
    METALLB="unknown"
  fi
  if kget ciliumloadbalancerippools.cilium.io -o 'jsonpath={range .items[*]}{.metadata.name}{"\n"}{end}'; then
    CILIUM_POOLS=$(printf '%s\n' "$KGET_OUT" | sed '/^$/d')
  fi
}

read_ingress_and_gateways() {
  if kget ingressclasses -o 'jsonpath={range .items[*]}{.metadata.name}{"\t"}{.spec.controller}{"\t"}{.metadata.annotations.ingressclass\.kubernetes\.io/is-default-class}{"\n"}{end}'; then
    INGRESS_CLASSES=$(printf '%s\n' "$KGET_OUT" | sed '/^$/d')
  fi
  if kget gateways.gateway.networking.k8s.io --all-namespaces -o 'jsonpath={range .items[*]}{.metadata.namespace}{"\t"}{.metadata.name}{"\t"}{.spec.gatewayClassName}{"\n"}{end}'; then
    GATEWAY_API="yes"
    GATEWAYS=$(printf '%s\n' "$KGET_OUT" | sed '/^$/d')
    if kget gatewayclasses.gateway.networking.k8s.io -o 'jsonpath={range .items[*]}{.metadata.name}{"\n"}{end}'; then
      GATEWAY_CLASSES=$(printf '%s\n' "$KGET_OUT" | sed '/^$/d')
    fi
  elif [ "$KGET_STATUS" = "missing" ]; then
    GATEWAY_API="no"
  fi
  if kget clusterissuers.cert-manager.io -o 'jsonpath={range .items[*]}{.metadata.name}{"\n"}{end}'; then
    ISSUERS=$(printf '%s\n' "$KGET_OUT" | sed '/^$/d')
  fi
}

read_storage_classes() {
  local name default beta provisioner
  if ! kget storageclasses -o 'jsonpath={range .items[*]}{.metadata.name}{"\t"}{.metadata.annotations.storageclass\.kubernetes\.io/is-default-class}{"\t"}{.metadata.annotations.storageclass\.beta\.kubernetes\.io/is-default-class}{"\t"}{.provisioner}{"\n"}{end}'; then
    STORAGE_READ="$KGET_STATUS"
    return
  fi
  STORAGE_READ="yes"
  while IFS='|' read -r name default beta provisioner; do
    [ -z "$name" ] && continue
    STORAGE_CLASSES="${STORAGE_CLASSES}${name}"$'\t'"${provisioner}"$'\n'
    if [ "$default" = "true" ] || [ "$beta" = "true" ]; then
      DEFAULT_STORAGE_CLASS="$name"
    fi
  done <<<"$(fields "$KGET_OUT")"
  STORAGE_CLASSES=$(printf '%s' "$STORAGE_CLASSES" | sed '/^$/d')
}

read_pod_security() {
  if kget namespace "$NAMESPACE" -o 'jsonpath={.metadata.labels.pod-security\.kubernetes\.io/enforce}'; then
    NAMESPACE_EXISTS="yes"
    PSA_LEVEL=$(trim "$KGET_OUT")
  elif [ "$KGET_STATUS" = "missing" ]; then
    NAMESPACE_EXISTS="no"
  fi
  if [ -n "$(kc api-resources --api-group=security.openshift.io -o name 2>/dev/null)" ]; then
    OPENSHIFT="yes"
  fi
}

read_operators() {
  if kget customresourcedefinitions scaledobjects.keda.sh -o name; then
    KEDA_PRESENT="yes"
  fi
  if kget customresourcedefinitions clusters.postgresql.cnpg.io -o name; then
    CNPG_PRESENT="yes"
  fi
}

read_cluster() {
  step "Reading your cluster (read-only)"
  if [ "$SKIP_CLUSTER" = "true" ]; then
    CLUSTER="skipped"
    warn "ONEUPTIME_SKIP_CLUSTER is true: the values follow your answers alone."
    return
  fi
  # shellcheck disable=SC2086
  set -- $KUBECTL_COMMAND
  if ! command -v "$1" >/dev/null 2>&1; then
    CLUSTER="no kubectl"
    warn "kubectl is not on PATH, so nothing is checked against your cluster: the values follow your answers alone. Install kubectl and run this again to check them."
    return
  fi
  CONTEXT_NAME="${KUBE_CONTEXT:-$(kc config current-context 2>/dev/null)}"
  [ -n "$CONTEXT_NAME" ] || KUBECTL_LIMIT=""
  if ! kc get --raw /version >/dev/null 2>"$TMP_DIR/version.err"; then
    CLUSTER="unreachable"
    warn "kubectl cannot reach your cluster ($(head -n 1 "$TMP_DIR/version.err")), so nothing is checked against it: the values follow your answers alone."
    return
  fi
  CLUSTER="read"
  done_line "kubectl context ${CONTEXT_NAME:-(none)}, namespace $NAMESPACE, release $RELEASE."
  read_nodes
  read_load_balancers
  read_ingress_and_gateways
  read_storage_classes
  read_pod_security
  read_operators
}

# Whether a LoadBalancer Service gets an address here: yes, maybe or no, and
# LB_WHY says what says so.
LB_SUPPORT="unknown"
LB_WHY=""
judge_load_balancers() {
  local first
  first=$(printf '%s\n' "$LB_SERVICES" | sed -n '1p')
  if [ -n "$first" ]; then
    LB_SUPPORT="yes"
    LB_WHY="LoadBalancer Services get an address here: $(printf '%s' "$first" | cut -f 1) has $(printf '%s' "$first" | cut -f 2)."
  elif [ -n "$METALLB_POOLS" ]; then
    LB_SUPPORT="yes"
    LB_WHY="MetalLB gives LoadBalancer Services an address here, from $(printf '%s' "$METALLB_POOLS" | tr '\n' ' ' | sed 's/ $//')."
  elif [ -n "$CILIUM_POOLS" ]; then
    LB_SUPPORT="yes"
    LB_WHY="Cilium gives LoadBalancer Services an address here, from its pool $(printf '%s' "$CILIUM_POOLS" | tr '\n' ' ' | sed 's/ $//')."
  elif [ "$METALLB" = "yes" ]; then
    LB_SUPPORT="metallb-without-pool"
    LB_WHY="MetalLB runs here, with no address pool yet: the chart can make one, from addresses on your network that nothing else uses."
  else
    case "$PLATFORM" in
      aws | gce | azure | digitalocean | linode | hetzner | oracle | ibm | scaleway | vultr | civo | exoscale | docker-desktop)
        LB_SUPPORT="yes"
        LB_WHY="$(platform_label "$PLATFORM") gives LoadBalancer Services an address."
        ;;
      k3s)
        LB_SUPPORT="maybe"
        LB_WHY="k3s gives LoadBalancer Services an address with its ServiceLB, unless it was started without it."
        ;;
      kind)
        LB_SUPPORT="no"
        LB_WHY="On kind, a LoadBalancer Service gets an address only while cloud-provider-kind runs."
        ;;
      minikube)
        LB_SUPPORT="no"
        LB_WHY="On minikube, a LoadBalancer Service gets an address only while minikube tunnel runs."
        ;;
      *)
        if [ "$NODES_READ" = "yes" ]; then
          LB_SUPPORT="no"
          LB_WHY="Nothing here seems to give a LoadBalancer Service an address: no cloud's load balancers, MetalLB or Cilium, and no LoadBalancer Service with one. The gateway's Service would wait for an address (<pending>)."
        fi
        ;;
    esac
  fi
}

# ---------------------------------------------------------------------------
# The chart: its own numbers for the size, and the check of the values
# ---------------------------------------------------------------------------

CHART_DIR=""
HELM_OK="no"

resolve_chart() {
  local here
  # shellcheck disable=SC2086
  set -- $HELM_COMMAND
  if command -v "$1" >/dev/null 2>&1; then
    HELM_OK="yes"
  fi
  case "${ONEUPTIME_CHART:-}" in
    none)
      return
      ;;
    "")
      here=$(dirname "${BASH_SOURCE[0]:-}" 2>/dev/null)
      if [ -n "${BASH_SOURCE[0]:-}" ] && [ -f "$here/oneuptime/Chart.yaml" ]; then
        CHART_DIR="$here/oneuptime"
      elif [ "$HELM_OK" = "yes" ] &&
        $HELM_COMMAND pull oneuptime --repo "$CHART_REPOSITORY" --untar --untardir "$TMP_DIR/chart" </dev/null >/dev/null 2>&1 &&
        [ -f "$TMP_DIR/chart/oneuptime/Chart.yaml" ]; then
        CHART_DIR="$TMP_DIR/chart/oneuptime"
      fi
      ;;
    *)
      if [ -f "${ONEUPTIME_CHART}/Chart.yaml" ]; then
        CHART_DIR="$ONEUPTIME_CHART"
      else
        fail "ONEUPTIME_CHART=$ONEUPTIME_CHART holds no chart (no Chart.yaml there)."
      fi
      ;;
  esac
}

# What scale: auto needs of the nodes for each profile above small, as the
# chart says (oneuptime.scale.autoThresholds, in _scale-profiles.tpl of the
# chart's partials, the library subchart charts/oneuptime-partials; in its
# own templates/ in a chart from before that library, #13471): lines of
# "profile millicores bytes".
AUTO_THRESHOLDS=""
read_auto_thresholds() {
  local file="$CHART_DIR/charts/oneuptime-partials/templates/_scale-profiles.tpl"
  local profile cpu memory
  [ -n "$CHART_DIR" ] || return
  [ -f "$file" ] || file="$CHART_DIR/templates/_scale-profiles.tpl"
  [ -f "$file" ] || return
  while read -r profile cpu memory; do
    [ -z "$profile" ] && continue
    AUTO_THRESHOLDS="${AUTO_THRESHOLDS}${profile} $(millicores "$cpu") $(bytes "$memory")
"
  done <<<"$(awk '
    /define "oneuptime\.scale\.autoThresholds"/ { inside = 1; next }
    inside && /\{\{-? *end/ { inside = 0 }
    !inside { next }
    /^[a-z]+:[[:space:]]*$/ { if (profile != "") print profile, cpu, memory; profile = $1; sub(/:$/, "", profile); cpu = ""; memory = ""; next }
    /^[[:space:]]+cpu:/ { cpu = $2; gsub(/"/, "", cpu) }
    /^[[:space:]]+memory:/ { memory = $2; gsub(/"/, "", memory) }
    END { if (profile != "") print profile, cpu, memory }
  ' "$file")"
}

# The profile scale: auto chooses from the nodes read: the largest whose
# threshold they meet, or small.
auto_choice() {
  local chosen="small" profile cpu memory
  while read -r profile cpu memory; do
    [ -z "$profile" ] && continue
    if [ "$NODE_CPU" -ge "$cpu" ] && [ "$NODE_MEMORY" -ge "$memory" ]; then
      chosen="$profile"
    fi
  done <<<"$AUTO_THRESHOLDS"
  printf '%s' "$chosen"
}

# What a profile's services request at their fewest pods, from the chart's
# sizing report: "pods|millicores|bytes", or "" without helm and a chart.
profile_least() {
  local line
  [ "$HELM_OK" = "yes" ] && [ -n "$CHART_DIR" ] || return
  line=$($HELM_COMMAND template "$RELEASE" "$CHART_DIR" --namespace "$NAMESPACE" \
    --set host=oneuptime.example.com --set "scale=$1" --set sizing.report=true \
    -s templates/sizing-report.yaml </dev/null 2>/dev/null | grep 'request, at their least' | head -n 1)
  [ -n "$line" ] || return
  printf '%s' "$line" | awk '{
    for (i = 1; i <= NF; i++) {
      if ($(i + 1) ~ /^pods,?$/) pods = $i
      if ($(i + 1) ~ /^CPU,?$/) cpu = $i
      if ($(i + 1) == "GiB") memory = $i
    }
    printf "%d|%.0f|%.0f", pods, cpu * 1000, memory * 1073741824
  }'
}

# ---------------------------------------------------------------------------
# The answers
# ---------------------------------------------------------------------------

HOST=""
HOST_NAME=""
EXPOSURE=""
INGRESS_CLASS=""
INGRESS_CONTROLLER=""
GATEWAY_NAME=""
GATEWAY_NAMESPACE=""
GATEWAY_CLASS=""
PROXIES_IN_FRONT=0
METALLB_ADDRESSES=""
GATEWAY_LOCAL="no"
AWS_NLB="no"
TLS=""
LE_EMAIL=""
CLUSTER_ISSUER=""
TLS_SECRET=""
SCALE=""
SCALE_NOTE=""
STORAGE_CLASS=""
STORAGE_CHECK_OFF="no"
STORAGE_NOTE=""
PG_EXTERNAL="no"
PG_HOST=""
PG_PORT=""
PG_USER=""
PG_DATABASE=""
CH_EXTERNAL="no"
CH_HOST=""
CH_PORT=""
CH_USER=""
CH_DATABASE=""
CH_HTTPS="no"
VK_EXTERNAL="no"
VK_HOST=""
VK_PORT=""
VK_PASSWORD="no"
GITOPS="no"
PRESET=""
PRESET_NOTE=""

ask_host() {
  local tries=0 answer
  step "The address people open OneUptime at"
  if [ -n "${ONEUPTIME_HOST:-}" ]; then
    HOST=$(cleaned_host "$ONEUPTIME_HOST")
  elif [ "$ASKING" = "true" ]; then
    note "A domain name (oneuptime.example.com), or an IP address, an IPv6 one in brackets ([2001:db8::1]); with :port when people open it on a port other than 80 or 443."
    while [ -z "$HOST" ] && [ "$tries" -lt 3 ]; do
      answer=$(cleaned_host "$(ask "Address")")
      HOST="$answer"
      tries=$((tries + 1))
    done
  fi
  if [ -z "$HOST" ]; then
    fail "No address to write: set ONEUPTIME_HOST to the domain name or IP address people will open OneUptime at, such as ONEUPTIME_HOST=oneuptime.example.com."
  fi
  if ! printf '%s' "$HOST" | grep -Eq '^[][A-Za-z0-9.:_-]+$'; then
    fail "\"$HOST\" is not an address people can open: write a domain name or an IP address, such as oneuptime.example.com."
  fi
  case "$HOST" in
    \[*) ;;
    *:*:*) fail "\"$HOST\" is an IPv6 address without brackets, which no browser can open: write it in brackets, such as [$HOST], with any port after them." ;;
  esac
  HOST_NAME=$(host_name_of "$HOST")
  done_line "host: $HOST"
}

# What the address resolves to, and whether that is an address of a
# LoadBalancer Service here.
check_dns() {
  local addresses address match line
  if is_ip_or_local "$HOST_NAME"; then
    return
  fi
  addresses=$(resolve_name "$HOST_NAME")
  if [ -z "$addresses" ]; then
    warn "$HOST_NAME does not resolve yet. Point it at the address people will come in through: $(where_to_point)."
    return
  fi
  match=""
  for address in $(printf '%s' "$addresses" | tr '\n' ' '); do
    line=$(printf '%s\n' "$LB_SERVICES" | awk -F '\t' -v a="$address" '$2 == a { print $1; exit }')
    if [ -n "$line" ]; then
      match="$line"
    fi
  done
  if [ -n "$match" ]; then
    done_line "$HOST_NAME resolves to $(printf '%s' "$addresses" | tr '\n' ' ' | sed 's/ $//'), the address of $match."
  else
    done_line "$HOST_NAME resolves to $(printf '%s' "$addresses" | tr '\n' ' ' | sed 's/ $//'). Make sure that is $(where_to_point)."
  fi
}

where_to_point() {
  case "$EXPOSURE" in
    ingress) printf "your ingress controller's address" ;;
    gateway) printf "your Gateway's address" ;;
    nodePort) printf 'a node of this cluster, or what forwards to its node port' ;;
    *) printf "the address of the gateway's Service, which helm install prints (kubectl get service %s-nginx --namespace %s)" "$RELEASE" "$NAMESPACE" ;;
  esac
}

resolve_name() {
  if command -v getent >/dev/null 2>&1; then
    getent ahosts "$1" 2>/dev/null | awk '{ print $1 }' | sort -u
  elif command -v dscacheutil >/dev/null 2>&1; then
    dscacheutil -q host -a name "$1" 2>/dev/null | awk '/^ip(v6)?_address:/ { print $2 }' | sort -u
  elif command -v dig >/dev/null 2>&1; then
    dig +short "$1" A "$1" AAAA 2>/dev/null | grep -E '^[0-9A-Fa-f:.]+$' | sort -u
  elif command -v host >/dev/null 2>&1; then
    host "$1" 2>/dev/null | awk '/has (IPv6 )?address/ { print $NF }' | sort -u
  fi
}

# Lines "name<TAB>controller<TAB>default" as numbered choices.
ingress_class_choices() {
  local name controller default
  while IFS='|' read -r name controller default; do
    [ -z "$name" ] && continue
    printf '%s|%s%s\n' "$name" "$controller" "$([ "$default" = "true" ] && printf ', the default')"
  done <<<"$(fields "$INGRESS_CLASSES")"
}

ask_exposure() {
  local default="" class_default="" class_shown choices option gateway_default
  step "How people reach OneUptime"
  judge_load_balancers
  if [ "$CLUSTER" = "read" ]; then
    [ -n "$LB_WHY" ] && note "$LB_WHY"
    if [ -n "$INGRESS_CLASSES" ]; then
      note "Ingress classes: $(printf '%s\n' "$INGRESS_CLASSES" | awk -F '\t' '{ printf "%s%s (%s%s)", (NR > 1 ? ", " : ""), $1, $2, ($3 == "true" ? ", the default" : "") }')."
    else
      note "No ingress class: an ingress controller (ingress-nginx, Traefik) would make one."
    fi
    case "$GATEWAY_API" in
      yes)
        if [ -n "$GATEWAYS" ]; then
          note "Gateways: $(printf '%s\n' "$GATEWAYS" | awk -F '\t' '{ printf "%s%s/%s (class %s)", (NR > 1 ? ", " : ""), $1, $2, $3 }')."
        else
          note "Gateway API is installed, with no Gateway yet$([ -n "$GATEWAY_CLASSES" ] && printf '; its Gateway classes: %s' "$(printf '%s' "$GATEWAY_CLASSES" | tr '\n' ' ' | sed 's/ $//; s/ /, /g')")."
        fi
        ;;
      no) note "Gateway API is not installed." ;;
    esac
  fi
  if [ "$LB_SUPPORT" = "yes" ]; then
    default="loadBalancer"
    case "$PLATFORM" in
      digitalocean | linode | hetzner)
        if [ -n "$INGRESS_CLASSES" ]; then
          default="ingress"
          note "$(platform_label "$PLATFORM")'s load balancers show the gateway their own address, not each visitor's, so your ingress controller comes first: it can read each visitor's address from them (the PROXY protocol)."
        fi
        ;;
    esac
  elif [ "$LB_SUPPORT" = "metallb-without-pool" ] && { [ "$ASKING" = "true" ] || [ -n "${ONEUPTIME_METALLB_ADDRESSES:-}" ]; }; then
    # The chart makes the pool, from addresses asked for below.
    default="loadBalancer"
  elif [ -n "$INGRESS_CLASSES" ]; then
    default="ingress"
  elif [ -n "$GATEWAYS" ]; then
    default="gateway"
  elif [ "$CLUSTER" = "read" ]; then
    default="nodePort"
  else
    default="loadBalancer"
  fi
  if [ -n "${ONEUPTIME_EXPOSURE:-}" ]; then
    EXPOSURE=$(from_environment ONEUPTIME_EXPOSURE "$ONEUPTIME_EXPOSURE" exposure "loadBalancer, ingress, gateway and nodePort") || exit 1
  else
    EXPOSURE=$(choose "How will people reach OneUptime?" "$default" \
      "loadBalancer|this chart's own load balancer: a LoadBalancer Service" \
      "ingress|your ingress controller" \
      "gateway|your Gateway (Gateway API)" \
      "nodePort|a port on every node (NodePort)")
  fi
  done_line "exposure: $EXPOSURE"

  case "$EXPOSURE" in
    ingress)
      if [ -n "${ONEUPTIME_INGRESS_CLASS:-}" ]; then
        INGRESS_CLASS="$ONEUPTIME_INGRESS_CLASS"
      elif [ -n "$INGRESS_CLASSES" ]; then
        class_default=$(printf '%s\n' "$INGRESS_CLASSES" | awk -F '\t' '$3 == "true" { print $1; exit }')
        [ -z "$class_default" ] && class_default=$(printf '%s\n' "$INGRESS_CLASSES" | awk -F '\t' 'NR == 1 { print $1 }')
        choices=$(ingress_class_choices)
        # shellcheck disable=SC2046
        INGRESS_CLASS=$(IFS=$'\n'; choose "Which ingress class?" "$class_default" $choices)
      else
        if [ "$CLUSTER" = "read" ]; then
          warn "No ingress class here yet: install your ingress controller before OneUptime, or the Ingress waits for one."
        fi
        [ "$PLATFORM" = "gce" ] && class_default="gce"
        INGRESS_CLASS=$(ask "Your controller's ingress class (empty: the cluster's default)" "$class_default")
      fi
      INGRESS_CONTROLLER=$(printf '%s\n' "$INGRESS_CLASSES" | awk -F '\t' -v c="$INGRESS_CLASS" '$1 == c { print $2; exit }')
      class_shown="$INGRESS_CLASS"
      [ -z "$class_shown" ] && class_shown="the cluster's default class"
      done_line "ingress class: $class_shown"
      if [ -n "$INGRESS_CLASSES" ] && [ -n "$INGRESS_CLASS" ] && [ -z "$INGRESS_CONTROLLER" ] && [ "$CLUSTER" = "read" ]; then
        warn "No ingress class here is named $INGRESS_CLASS: the Ingress waits until one is."
      fi
      case " $KNOWN_INGRESS_CLASSES " in
        *" $INGRESS_CLASS "*) ;;
        *)
          note "The chart does not know $class_shown, so it counts the one X-Forwarded-For entry most controllers add, the visitor's address. If yours adds more, set trustedProxyHops (docs/configuration.md, \"Use your own ingress controller\")."
          case "$INGRESS_CONTROLLER" in
            k8s.io/ingress-nginx | nginx.org/ingress-controller)
              note "It is an NGINX controller: name its class nginx, or add its body-size and timeout annotations to ingress.annotations yourself, which the chart adds for class nginx alone."
              ;;
          esac
          ;;
      esac
      ;;
    gateway)
      if [ "$GATEWAY_API" = "no" ]; then
        warn "Gateway API is not installed here: the chart's routes need its CRDs, which your Gateway's implementation installs."
      fi
      if [ -n "${ONEUPTIME_GATEWAY:-}" ]; then
        option="$ONEUPTIME_GATEWAY"
      elif [ -n "$GATEWAYS" ]; then
        gateway_default=$(printf '%s\n' "$GATEWAYS" | awk -F '\t' 'NR == 1 { print $1 "/" $2 }')
        choices=$(printf '%s\n' "$GATEWAYS" | awk -F '\t' '{ print $1 "/" $2 "|class " $3 }')
        # shellcheck disable=SC2046
        option=$(IFS=$'\n'; choose "Which Gateway?" "$gateway_default" $choices)
      else
        if [ "$GATEWAY_API" = "yes" ]; then
          warn "No Gateway here yet: make one$([ -n "$GATEWAY_CLASSES" ] && printf ' of class %s' "$(printf '%s\n' "$GATEWAY_CLASSES" | head -n 1)") before OneUptime, or its routes wait for it."
        fi
        option=$(ask "Your Gateway, as namespace/name")
      fi
      if [ -z "$option" ]; then
        fail "No Gateway to attach OneUptime's routes to: set ONEUPTIME_GATEWAY to it, as namespace/name."
      fi
      case "$option" in
        */*)
          GATEWAY_NAMESPACE="${option%%/*}"
          GATEWAY_NAME="${option#*/}"
          ;;
        *)
          GATEWAY_NAMESPACE="$NAMESPACE"
          GATEWAY_NAME="$option"
          ;;
      esac
      GATEWAY_CLASS=$(printf '%s\n' "$GATEWAYS" | awk -F '\t' -v n="$GATEWAY_NAMESPACE" -v g="$GATEWAY_NAME" '$1 == n && $2 == g { print $3; exit }')
      done_line "Gateway: $GATEWAY_NAMESPACE/$GATEWAY_NAME"
      if [ "$GATEWAY_NAMESPACE" != "$NAMESPACE" ]; then
        note "Its listener has to take routes from namespace $NAMESPACE: allowedRoutes.namespaces.from All, or a selector for it."
      fi
      ;;
    loadBalancer)
      if [ "$LB_SUPPORT" = "no" ]; then
        warn "The gateway's Service would wait for an address: install MetalLB (https://metallb.io), or choose ingress or nodePort."
      fi
      if [ "$LB_SUPPORT" = "metallb-without-pool" ]; then
        METALLB_ADDRESSES="${ONEUPTIME_METALLB_ADDRESSES:-}"
        if [ -z "$METALLB_ADDRESSES" ]; then
          METALLB_ADDRESSES=$(ask "Addresses for MetalLB's pool, which nothing else on your network uses (192.0.2.10-192.0.2.20, or 192.0.2.10/32; empty: none)")
        fi
        if [ -n "$METALLB_ADDRESSES" ]; then
          done_line "MetalLB pool: $METALLB_ADDRESSES"
        else
          warn "No MetalLB pool: the gateway's Service waits for an address until one exists."
        fi
      fi
      # Whether the load balancer passes each visitor's address through to
      # the gateway, which externalTrafficPolicy Local then keeps
      # (docs/configuration.md, "Visitor addresses").
      if [ -n "$METALLB_ADDRESSES" ] || [ -n "$METALLB_POOLS" ] || [ -n "$CILIUM_POOLS" ]; then
        GATEWAY_LOCAL="yes"
      else
        case "$PLATFORM" in
          gce | azure) GATEWAY_LOCAL="yes" ;;
          aws)
            GATEWAY_LOCAL="yes"
            AWS_NLB="yes"
            ;;
          digitalocean | linode | hetzner)
            warn "$(platform_label "$PLATFORM")'s load balancers show the gateway their own address, not each visitor's: OneUptime would see everyone who comes in as one visitor. To see each one, put an ingress controller in front that reads the PROXY protocol, and choose ingress."
            ;;
        esac
      fi
      ;;
    nodePort)
      note "Kubernetes chooses the gateway's node port as it installs (kubectl get service $RELEASE-nginx --namespace $NAMESPACE shows it). Unless something in front forwards port 80 or 443 to it, put it in host after the install, as $HOST_NAME:<port>, and run helm upgrade."
      ;;
  esac
}

ask_tls() {
  local default choices issuer_default
  step "HTTPS"
  case "$EXPOSURE" in
    ingress | gateway)
      default="external"
      ;;
    *)
      if is_ip_or_local "$HOST_NAME" || [ "$EXPOSURE" = "nodePort" ]; then
        default="none"
      else
        default="letsEncrypt"
      fi
      ;;
  esac
  if [ -n "${ONEUPTIME_TLS:-}" ]; then
    TLS=$(from_environment ONEUPTIME_TLS "$ONEUPTIME_TLS" tls "letsEncrypt, external and none") || exit 1
  else
    case "$EXPOSURE" in
      ingress)
        TLS=$(choose "Where does HTTPS end?" "$default" \
          "external|at your ingress controller" \
          "none|nowhere: plain HTTP")
        ;;
      gateway)
        TLS=$(choose "Where does HTTPS end?" "$default" \
          "external|at your Gateway" \
          "none|nowhere: plain HTTP")
        ;;
      *)
        TLS=$(choose "Where does HTTPS end?" "$default" \
          "letsEncrypt|at OneUptime's gateway, with a certificate from Let's Encrypt" \
          "external|in front of OneUptime: your load balancer, proxy or CDN" \
          "none|nowhere: plain HTTP")
        ;;
    esac
  fi
  if [ "$TLS" = "letsEncrypt" ]; then
    case "$EXPOSURE" in
      ingress | gateway)
        fail "tls letsEncrypt has the chart's gateway get the certificate, which nobody reaches behind your $([ "$EXPOSURE" = "ingress" ] && printf 'ingress controller' || printf 'Gateway'): choose external, and give it a certificate for $HOST_NAME there."
        ;;
    esac
    if is_ip_or_local "$HOST_NAME"; then
      fail "Let's Encrypt gives certificates to domain names, and the address is $HOST_NAME: use a domain name pointed at OneUptime, or choose none (or external) for HTTPS."
    fi
  fi
  done_line "tls: $TLS"

  case "$TLS" in
    letsEncrypt)
      LE_EMAIL="${ONEUPTIME_LETS_ENCRYPT_EMAIL:-}"
      if [ -z "$LE_EMAIL" ]; then
        LE_EMAIL=$(ask "Email for Let's Encrypt's notices about the certificate (empty: none)")
      fi
      note "Let's Encrypt checks $HOST_NAME on port 80 of the gateway's address, so point $HOST_NAME there before the certificate can be issued."
      ;;
    external)
      if [ "$EXPOSURE" = "ingress" ]; then
        TLS_SECRET="$RELEASE-tls"
        if [ -n "${ONEUPTIME_CLUSTER_ISSUER:-}" ]; then
          CLUSTER_ISSUER="$ONEUPTIME_CLUSTER_ISSUER"
        elif [ -n "$ISSUERS" ]; then
          issuer_default=$(printf '%s\n' "$ISSUERS" | grep -i 'prod' | head -n 1)
          [ -z "$issuer_default" ] && issuer_default=$(printf '%s\n' "$ISSUERS" | head -n 1)
          choices=$(printf '%s\n' "$ISSUERS" | awk '{ print $1 "|cert-manager ClusterIssuer" }')
          # shellcheck disable=SC2046
          CLUSTER_ISSUER=$(IFS=$'\n'; choose "Which of cert-manager's ClusterIssuers gets the certificate for $HOST_NAME?" "$issuer_default" $choices "none|none: you make the Secret $TLS_SECRET yourself")
          [ "$CLUSTER_ISSUER" = "none" ] && CLUSTER_ISSUER=""
        fi
        if [ -n "$CLUSTER_ISSUER" ]; then
          done_line "cert-manager's ClusterIssuer $CLUSTER_ISSUER puts the certificate in the Secret $TLS_SECRET."
        else
          note "Your ingress controller serves the certificate in the Secret $TLS_SECRET: make it before people open OneUptime (kubectl create secret tls $TLS_SECRET --cert=<file> --key=<file> --namespace $NAMESPACE), or have cert-manager make it."
        fi
      elif [ "$EXPOSURE" = "gateway" ]; then
        note "Your Gateway's HTTPS listener needs a certificate for $HOST_NAME."
      fi
      ;;
  esac
}

ask_proxies() {
  local prompt default=0 answer
  case "$EXPOSURE" in
    ingress) prompt="CDNs or proxies in front of your ingress controller that add to X-Forwarded-For (Cloudflare, CloudFront)" ;;
    gateway) prompt="CDNs or proxies in front of your Gateway that add to X-Forwarded-For (Cloudflare, CloudFront)" ;;
    *)
      prompt="Proxies, CDNs or HTTP load balancers in front of OneUptime's gateway that add to X-Forwarded-For (Cloudflare, an ALB)"
      [ "$TLS" = "external" ] && default=1
      ;;
  esac
  if [ "$EXPOSURE" = "gateway" ]; then
    case "$GATEWAY_CLASS" in
      gke-l7-*)
        # GKE's Gateways add their load balancer's address too.
        default=1
        ;;
    esac
  fi
  if [ -n "${ONEUPTIME_PROXIES_IN_FRONT:-}" ]; then
    answer="$ONEUPTIME_PROXIES_IN_FRONT"
  else
    answer=$(ask "$prompt" "$default")
  fi
  if ! is_number "$answer"; then
    fail "\"$answer\" is not a number of proxies: give 0, 1 or more."
  fi
  PROXIES_IN_FRONT="$answer"
  if [ "$PROXIES_IN_FRONT" -gt 0 ]; then
    done_line "$PROXIES_IN_FRONT in front, adding to X-Forwarded-For"
  fi
}

# Each size, in docs/sizing.md's words.
scale_words() {
  case "$1" in
    small) printf 'one team, a few nodes' ;;
    medium) printf 'production: highly available stateless tiers, with autoscaling' ;;
    large) printf 'high-volume telemetry' ;;
    petabyte) printf 'very large fleets' ;;
    auto) printf 'the chart chooses small or medium from the nodes as it installs, and keeps that choice' ;;
  esac
}

ask_scale() {
  local default="auto" choice="" least profile pods cpu memory renders_alone="no"
  step "The size"
  if [ -n "$CHART_DIR" ]; then
    read_auto_thresholds
  fi
  # helm template cannot see the nodes: there auto runs small.
  if [ "$GITOPS" = "argocd" ] || [ "$GITOPS" = "other" ]; then
    renders_alone="yes"
  fi
  if [ "$NODES_READ" = "forbidden" ]; then
    default="small"
    note "You may not list the nodes, which scale: auto does as it installs: helm install would fail with \"nodes is forbidden\". Name the size instead (docs/sizing.md)."
  elif [ "$USABLE_NODES" -gt 0 ] && [ -n "$AUTO_THRESHOLDS" ]; then
    choice=$(auto_choice)
    note "scale: auto would choose $choice here, from $USABLE_NODES node(s) with $(cpu_and_memory "$NODE_CPU" "$NODE_MEMORY") to allocate (the chart's rule: docs/sizing.md, \"Let the chart choose\")."
    if [ "$renders_alone" = "yes" ]; then
      default="$choice"
      note "Rendered with helm template, auto cannot see the nodes and runs small: this offers $choice instead."
    fi
  elif [ "$renders_alone" = "yes" ]; then
    default="small"
  fi
  if [ -n "${ONEUPTIME_SCALE:-}" ]; then
    SCALE=$(from_environment ONEUPTIME_SCALE "$ONEUPTIME_SCALE" scale "small, medium, large, petabyte and auto") || exit 1
  else
    SCALE=$(choose "Which size?" "$default" \
      "small|$(scale_words small)" \
      "medium|$(scale_words medium)" \
      "large|$(scale_words large)" \
      "petabyte|$(scale_words petabyte)" \
      "auto|the chart chooses small or medium from your nodes as it installs")
  fi
  done_line "scale: $SCALE"
  profile="$SCALE"
  if [ "$SCALE" = "auto" ]; then
    profile="$choice"
    if [ "$NODES_READ" = "forbidden" ]; then
      warn "scale: auto lists the nodes as it installs, which you may not do: helm install would fail with \"nodes is forbidden\". Name the size: small, medium, large or petabyte."
    elif [ "$renders_alone" = "yes" ]; then
      profile="small"
      warn "helm template cannot see the nodes, so scale: auto runs small$([ -n "$choice" ] && [ "$choice" != "small" ] && printf ', not the %s it would choose here' "$choice"). Name the size to run another."
    fi
  fi
  SCALE_NOTE=""
  if [ -n "$profile" ]; then
    least=$(profile_least "$profile")
    if [ -n "$least" ]; then
      pods="${least%%|*}"
      cpu=$(printf '%s' "$least" | cut -d '|' -f 2)
      memory="${least##*|}"
      SCALE_NOTE="At their fewest, $profile's services request $pods pods, $(cpu_and_memory "$cpu" "$memory"), besides the databases (the chart's sizing report)."
      note "$SCALE_NOTE"
      if [ "$USABLE_NODES" -gt 0 ] && { [ "$NODE_CPU" -lt "$cpu" ] || [ "$NODE_MEMORY" -lt "$memory" ]; }; then
        warn "Your nodes have $(cpu_and_memory "$NODE_CPU" "$NODE_MEMORY") to allocate, less than that: some of $profile's pods would wait for room. Choose a smaller size, or add nodes."
      fi
    fi
  fi
}

ask_storage() {
  local choices
  if [ "$PG_EXTERNAL" = "yes" ] && [ "$CH_EXTERNAL" = "yes" ] && [ "$VK_EXTERNAL" = "yes" ]; then
    return
  fi
  if [ -n "${ONEUPTIME_STORAGE_CLASS:-}" ]; then
    STORAGE_CLASS="$ONEUPTIME_STORAGE_CLASS"
  fi
  step "Storage for the databases"
  case "$STORAGE_READ" in
    yes) ;;
    forbidden)
      STORAGE_CHECK_OFF="yes"
      warn "You may not list the cluster's StorageClasses, so the chart's check of them at install (global.storageClassCheck) is turned off, as it would fail."
      if [ -z "$STORAGE_CLASS" ]; then
        STORAGE_CLASS=$(ask "StorageClass for the databases' volumes (empty: the cluster's default)")
      fi
      [ -n "$STORAGE_CLASS" ] && done_line "global.storageClass: $STORAGE_CLASS"
      return
      ;;
    *)
      if [ -n "$STORAGE_CLASS" ]; then
        done_line "global.storageClass: $STORAGE_CLASS"
      else
        note "Not checked: the databases' volumes use the cluster's default StorageClass."
      fi
      return
      ;;
  esac
  if [ -z "$STORAGE_CLASSES" ]; then
    warn "This cluster has no StorageClass, so the databases' volumes would never be made: install a storage provisioner (your cloud's CSI driver, or Rancher's local-path-provisioner), or use databases of your own."
  elif [ -n "$DEFAULT_STORAGE_CLASS" ]; then
    done_line "The databases' volumes use the default StorageClass, $DEFAULT_STORAGE_CLASS."
  else
    warn "This cluster has no default StorageClass, so the databases' volumes would wait for one. These are the classes it has: $(printf '%s\n' "$STORAGE_CLASSES" | awk -F '\t' '{ printf "%s%s (%s)", (NR > 1 ? ", " : ""), $1, $2 }')."
    if [ -z "$STORAGE_CLASS" ]; then
      choices=$(printf '%s\n' "$STORAGE_CLASSES" | awk -F '\t' '{ print $1 "|" $2 }')
      if [ "$ASKING" = "true" ]; then
        # shellcheck disable=SC2046
        STORAGE_CLASS=$(IFS=$'\n'; choose "Which StorageClass for the databases' volumes?" "$(printf '%s\n' "$STORAGE_CLASSES" | awk -F '\t' 'NR == 1 { print $1 }')" $choices)
      else
        note "Set ONEUPTIME_STORAGE_CLASS to one of them and run this again, or name it in global.storageClass."
      fi
    fi
    STORAGE_NOTE="The cluster has no default StorageClass, so the databases' volumes use this one."
  fi
  if [ -n "$STORAGE_CLASS" ] && [ "$STORAGE_CLASS" != "$DEFAULT_STORAGE_CLASS" ]; then
    if [ -n "$STORAGE_CLASSES" ] && ! printf '%s\n' "$STORAGE_CLASSES" | awk -F '\t' -v c="$STORAGE_CLASS" '$1 == c { found = 1 } END { exit !found }'; then
      warn "No StorageClass here is named $STORAGE_CLASS: the databases' volumes would wait for one."
    fi
    done_line "global.storageClass: $STORAGE_CLASS"
  fi
}

# host[:port] ($1) into PART_HOST and PART_PORT, PART_PORT defaulting to $2.
PART_HOST=""
PART_PORT=""
split_host_port() {
  PART_HOST="$1"
  PART_PORT="$2"
  case "$1" in
    \[*\]:*)
      PART_HOST="${1%]:*}]"
      PART_PORT="${1##*]:}"
      ;;
    \[*) ;;
    *:*:*) ;;
    *:*)
      PART_HOST="${1%%:*}"
      PART_PORT="${1#*:}"
      ;;
  esac
  if ! is_number "$PART_PORT"; then
    fail "\"$1\" names no port OneUptime can connect to: write host:port, such as db.example.com:$2."
  fi
}

# external_answer NAME ENV_VALUE: "no", or the host[:port] of a database of
# your own.
external_answer() {
  local answer
  if [ -n "$2" ]; then
    case "$(lower "$2")" in
      no | none | false) printf 'no' ;;
      *) printf '%s' "$2" ;;
    esac
    return
  fi
  if [ "$(yes_no "A $1 of your own, in place of the one the chart runs?" no)" = "no" ]; then
    printf 'no'
    return
  fi
  answer=$(ask "Its address, as host or host:port")
  printf '%s' "${answer:-no}"
}

ask_databases() {
  local answer
  step "Databases"
  note "The chart runs PostgreSQL, ClickHouse and Valkey in the cluster. Use one of your own instead, such as a managed one: say yes for it."

  answer=$(external_answer "PostgreSQL" "${ONEUPTIME_EXTERNAL_POSTGRES:-}")
  if [ "$answer" != "no" ]; then
    PG_EXTERNAL="yes"
    split_host_port "$answer" 5432
    PG_HOST="$PART_HOST"
    PG_PORT="$PART_PORT"
    PG_USER="${ONEUPTIME_EXTERNAL_POSTGRES_USER:-$(ask "Its user" oneuptime)}"
    PG_DATABASE="${ONEUPTIME_EXTERNAL_POSTGRES_DATABASE:-$(ask "Its database" oneuptimedb)}"
    done_line "PostgreSQL of your own: $PG_USER@$PG_HOST:$PG_PORT/$PG_DATABASE"
  fi

  answer=$(external_answer "ClickHouse" "${ONEUPTIME_EXTERNAL_CLICKHOUSE:-}")
  if [ "$answer" != "no" ]; then
    CH_EXTERNAL="yes"
    if [ -n "${ONEUPTIME_EXTERNAL_CLICKHOUSE_HTTPS:-}" ]; then
      CH_HTTPS=$(yes_or_no "$ONEUPTIME_EXTERNAL_CLICKHOUSE_HTTPS")
    else
      CH_HTTPS=$(yes_no "Does OneUptime reach it over HTTPS?" no)
    fi
    split_host_port "$answer" "$([ "$CH_HTTPS" = "yes" ] && printf 8443 || printf 8123)"
    CH_HOST="$PART_HOST"
    CH_PORT="$PART_PORT"
    CH_USER="${ONEUPTIME_EXTERNAL_CLICKHOUSE_USER:-$(ask "Its user" oneuptime)}"
    CH_DATABASE="${ONEUPTIME_EXTERNAL_CLICKHOUSE_DATABASE:-$(ask "Its database" oneuptime)}"
    done_line "ClickHouse of your own: $CH_USER@$CH_HOST:$CH_PORT/$CH_DATABASE$([ "$CH_HTTPS" = "yes" ] && printf ', over HTTPS')"
    note "OneUptime's tables are replicated: your ClickHouse needs a cluster named oneuptime (externalClickhouse.clusterName), with Keeper (docs/databases.md)."
  fi

  answer=$(external_answer "Valkey or Redis" "${ONEUPTIME_EXTERNAL_VALKEY:-}")
  if [ "$answer" != "no" ]; then
    VK_EXTERNAL="yes"
    split_host_port "$answer" 6379
    VK_HOST="$PART_HOST"
    VK_PORT="$PART_PORT"
    if [ -n "${ONEUPTIME_EXTERNAL_VALKEY_PASSWORD:-}" ]; then
      VK_PASSWORD=$(yes_or_no "$ONEUPTIME_EXTERNAL_VALKEY_PASSWORD")
    else
      VK_PASSWORD=$(yes_no "Does it ask for a password?" yes)
    fi
    done_line "Valkey of your own: $VK_HOST:$VK_PORT"
  fi
}

ask_gitops() {
  step "GitOps"
  if [ -n "${ONEUPTIME_GITOPS:-}" ]; then
    GITOPS=$(from_environment ONEUPTIME_GITOPS "$ONEUPTIME_GITOPS" gitops "no, argocd, flux and other") || exit 1
  else
    GITOPS=$(choose "Does a GitOps tool install the chart?" no \
      "no|no: helm install and helm upgrade" \
      "argocd|Argo CD" \
      "flux|Flux, which installs through Helm" \
      "other|another tool that renders it with helm template")
  fi
  case "$GITOPS" in
    no) done_line "helm install and helm upgrade install it." ;;
    argocd) done_line "gitops: argocd - a hook Job makes the keys and database passwords in the cluster, and keeps them." ;;
    flux) done_line "Flux installs it through Helm, which keeps the keys the chart makes." ;;
    other) done_line "The keys and passwords go in Secrets you make before the first install: oneuptime-secrets.sh holds the commands." ;;
  esac
}

decide_platform() {
  local found=""
  step "Pod Security and operators"
  if [ "$CLUSTER" != "read" ]; then
    note "Not checked."
    return
  fi
  if [ "$OPENSHIFT" = "yes" ]; then
    PRESET="openshift"
    PRESET_NOTE="This is OpenShift, whose restricted-v2 SCC runs each pod as a user and a group it picks, and refuses the group the probe's pod names."
  elif [ "$AUTOPILOT" = "yes" ]; then
    PRESET="gke-autopilot"
    PRESET_NOTE="This is GKE Autopilot, which refuses pods that run as root or add capabilities."
  elif [ "$PSA_LEVEL" = "restricted" ]; then
    PRESET="restricted"
    PRESET_NOTE="Namespace $NAMESPACE enforces Pod Security restricted, which refuses every pod that starts as root or changes users."
  fi
  if [ -n "$PRESET" ]; then
    done_line "platform.preset: $PRESET. $PRESET_NOTE"
    found="yes"
  elif [ "$NAMESPACE_EXISTS" = "no" ]; then
    note "Namespace $NAMESPACE does not exist yet: helm install --create-namespace makes it, with no Pod Security label."
  fi
  if [ "$KEDA_PRESENT" = "yes" ]; then
    done_line "KEDA already runs here: keda.install is false, so turning keda.enabled on uses it rather than install a second one."
    found="yes"
  fi
  if [ "$CNPG_PRESENT" = "yes" ]; then
    warn "CloudNativePG already runs here: leave highAvailability and postgresOperator.cnpg off, as these values do, since they install a second CloudNativePG operator beside it."
    found="yes"
  fi
  if [ -z "$found" ]; then
    case "$NAMESPACE_EXISTS" in
      yes) done_line "Nothing to set: namespace $NAMESPACE enforces ${PSA_LEVEL:-no Pod Security level}, and neither KEDA nor CloudNativePG runs here." ;;
      unknown) warn "Could not read namespace $NAMESPACE's Pod Security level: if it enforces restricted, set platform.preset: restricted." ;;
    esac
  fi
}

# ---------------------------------------------------------------------------
# The values file, and the Secrets it names
# ---------------------------------------------------------------------------

KEYS_SECRET=""
SECRETS_FILE=""

needs_secrets_file() {
  [ "$GITOPS" = "other" ] || [ "$PG_EXTERNAL" = "yes" ] || [ "$CH_EXTERNAL" = "yes" ] ||
    { [ "$VK_EXTERNAL" = "yes" ] && [ "$VK_PASSWORD" = "yes" ]; }
}

# existingSecret NAME KEY at INDENT spaces.
existing_secret() {
  local pad
  pad=$(printf '%*s' "$3" '')
  printf '%sexistingSecret:\n%s  name: %s\n%s  passwordKey: %s\n' "$pad" "$pad" "$(yaml_string "$1")" "$pad" "$(yaml_string "$2")"
}

write_values() {
  local out="$1"
  local front hops hops_words
  KEYS_SECRET="$RELEASE-keys"
  {
    if [ "$CLUSTER" = "read" ]; then
      comment "OneUptime's Helm values, written by configure.sh on $(date '+%Y-%m-%d') for the cluster of kubectl context ${CONTEXT_NAME:-(none)}, namespace $NAMESPACE, release $RELEASE."
    else
      comment "OneUptime's Helm values, written by configure.sh on $(date '+%Y-%m-%d') without reading a cluster, for namespace $NAMESPACE, release $RELEASE."
    fi
    printf '# Every value: %s/configuration.md\n' "$DOCS"
    printf '#\n# Install OneUptime, or apply a change, with:\n'
    if needs_secrets_file; then
      printf '#   bash %s   (once, before the first install)\n' "$(basename "$SECRETS_FILE")"
    fi
    printf '#   helm repo add oneuptime %s\n' "$CHART_REPOSITORY"
    printf '#   helm upgrade --install %s oneuptime/oneuptime \\\n#     --namespace %s --create-namespace -f %s\n' "$RELEASE" "$NAMESPACE" "$(basename "$VALUES_FILE")"

    printf '\n# The address people open OneUptime at.\nhost: %s\n' "$(yaml_string "$HOST")"

    printf '\n'
    case "$EXPOSURE" in
      loadBalancer)
        printf '# How people reach OneUptime: the gateway'"'"'s own LoadBalancer Service,\n# %s-nginx.\n' "$RELEASE"
        ;;
      ingress)
        printf '# How people reach OneUptime: your ingress controller. The chart renders an\n# Ingress to its gateway, keeps the gateway'"'"'s Service internal (ClusterIP),\n# and reads each visitor'"'"'s address as your controller writes it\n# (trustedProxyHops), unless you set those yourself.\n'
        ;;
      gateway)
        printf '# How people reach OneUptime: your Gateway. The chart renders Gateway API\n# routes to its gateway, keeps the gateway'"'"'s Service internal (ClusterIP),\n# and reads each visitor'"'"'s address as your Gateway writes it\n# (trustedProxyHops), unless you set those yourself.\n'
        ;;
      nodePort)
        printf '# How people reach OneUptime: a port on every node, the gateway'"'"'s NodePort\n# Service, %s-nginx (kubectl get service %s-nginx --namespace %s\n# shows the port).\n' "$RELEASE" "$RELEASE" "$NAMESPACE"
        ;;
    esac
    printf 'exposure: %s\n' "$EXPOSURE"

    printf '\n'
    case "$TLS" in
      letsEncrypt)
        comment "Where HTTPS ends: at the gateway, with a certificate for $HOST_NAME from Let's Encrypt, which checks the name on port 80 of the gateway's address. OneUptime builds https:// links."
        ;;
      external)
        comment "Where HTTPS ends: in front of OneUptime, at your $(front_of_gateway). OneUptime builds https:// links, and its gateway gets no certificate of its own."
        ;;
      none)
        printf '# Where HTTPS ends: nowhere. People open OneUptime over plain HTTP.\n'
        ;;
    esac
    printf 'tls: %s\n' "$TLS"

    if [ "$TLS" = "letsEncrypt" ] && [ -n "$LE_EMAIL" ]; then
      printf '\nletsEncrypt:\n  # Where Let'"'"'s Encrypt sends notices about the certificates.\n  email: %s\n' "$(yaml_string "$LE_EMAIL")"
    fi

    if [ "$EXPOSURE" = "ingress" ]; then
      printf '\ningress:\n'
      if [ -n "$INGRESS_CLASS" ]; then
        printf '  # Your controller'"'"'s IngressClass%s.\n  className: %s\n' \
          "$([ -n "$INGRESS_CONTROLLER" ] && printf ' (%s)' "$INGRESS_CONTROLLER")" "$(yaml_string "$INGRESS_CLASS")"
      else
        printf '  # No className: the cluster'"'"'s default ingress class serves the Ingress.\n'
      fi
      if [ "$PROXIES_IN_FRONT" -gt 0 ]; then
        printf '  # CDNs or proxies in front of your controller that add to X-Forwarded-For.\n  extraProxyHops: %s\n' "$PROXIES_IN_FRONT"
      fi
      if [ "$TLS" = "external" ]; then
        if [ -n "$CLUSTER_ISSUER" ]; then
          printf '  # cert-manager'"'"'s ClusterIssuer %s gets the certificate, into %s.\n  annotations:\n    cert-manager.io/cluster-issuer: %s\n' "$CLUSTER_ISSUER" "$TLS_SECRET" "$(yaml_string "$CLUSTER_ISSUER")"
        else
          printf '  # Your controller serves the certificate in this Secret, which you make:\n  #   kubectl create secret tls %s --cert=<file> --key=<file> --namespace %s\n' "$TLS_SECRET" "$NAMESPACE"
        fi
        printf '  tls:\n    - secretName: %s\n' "$(yaml_string "$TLS_SECRET")"
        if ! is_ip_or_local "$HOST_NAME"; then
          printf '      hosts:\n        - %s\n' "$(yaml_string "$HOST_NAME")"
        fi
      fi
    fi

    if [ "$EXPOSURE" = "gateway" ]; then
      printf '\ngatewayApi:\n  # The Gateway OneUptime'"'"'s routes attach to.\n  parentRefs:\n    - name: %s\n' "$(yaml_string "$GATEWAY_NAME")"
      if [ "$GATEWAY_NAMESPACE" != "$NAMESPACE" ]; then
        printf '      namespace: %s\n' "$(yaml_string "$GATEWAY_NAMESPACE")"
      fi
      if [ "$PROXIES_IN_FRONT" -gt 0 ]; then
        hops_words=""
        case "$GATEWAY_CLASS" in
          gke-l7-*) hops_words=", and 1 for GKE's load balancer" ;;
        esac
        printf '  # Proxies in front of your Gateway that add to X-Forwarded-For%s.\n  extraProxyHops: %s\n' \
          "$hops_words" "$PROXIES_IN_FRONT"
      fi
    fi

    if [ "$EXPOSURE" = "loadBalancer" ] && { [ "$GATEWAY_LOCAL" = "yes" ] || [ "$AWS_NLB" = "yes" ]; }; then
      printf '\nnginx:\n  service:\n'
      if [ "$AWS_NLB" = "yes" ]; then
        printf '    # A Network Load Balancer, which passes each visitor'"'"'s address through\n    # (a Classic Load Balancer, the default, shows its own).\n    annotations:\n      service.beta.kubernetes.io/aws-load-balancer-type: "nlb"\n'
      fi
      printf '    # Each visitor keeps their own address on the way to the gateway, which is\n    # the address OneUptime counts them by (docs/configuration.md, "Visitor\n    # addresses").\n    externalTrafficPolicy: Local\n'
    fi

    if [ -n "$METALLB_ADDRESSES" ] && [ "$EXPOSURE" = "loadBalancer" ]; then
      printf '\n# A MetalLB address pool for the gateway'"'"'s Service, announced on your network.\nmetalLb:\n  ipAddressPool:\n    enabled: true\n    addresses:\n'
      for front in $(printf '%s' "$METALLB_ADDRESSES" | tr ',' ' '); do
        printf '      - %s\n' "$(yaml_string "$front")"
      done
    fi

    if { [ "$EXPOSURE" = "loadBalancer" ] || [ "$EXPOSURE" = "nodePort" ]; } && [ "$PROXIES_IN_FRONT" -gt 0 ]; then
      hops=$((PROXIES_IN_FRONT + 1))
      printf '\n# The gateway, and the %s proxies in front of it that add to X-Forwarded-For:\n# how far into it OneUptime reads each visitor'"'"'s address.\ntrustedProxyHops: %s\n' "$PROXIES_IN_FRONT" "$hops"
    fi

    printf '\n'
    comment "The size: $(scale_words "$SCALE"). ${SCALE_NOTE:+$SCALE_NOTE }What each size runs: docs/sizing.md."
    printf 'scale: %s\n' "$SCALE"

    if [ -n "$STORAGE_CLASS" ] || [ "$STORAGE_CHECK_OFF" = "yes" ]; then
      printf '\nglobal:\n'
      if [ -n "$STORAGE_CLASS" ]; then
        [ -z "$STORAGE_NOTE" ] && STORAGE_NOTE="The StorageClass of the databases' volumes."
        comment "$STORAGE_NOTE" | sed 's/^/  /'
        printf '  storageClass: %s\n' "$(yaml_string "$STORAGE_CLASS")"
      fi
      if [ "$STORAGE_CHECK_OFF" = "yes" ]; then
        printf '  # You may not list StorageClasses, which the check at install does.\n  storageClassCheck: false\n'
      fi
    fi

    # The built-in databases: off for one of your own; with their passwords
    # in the keys Secret for a tool that renders with helm template.
    if [ "$PG_EXTERNAL" = "yes" ]; then
      printf '\n'
      comment "PostgreSQL of your own, in place of the one the chart runs. Its password is in the Secret $RELEASE-external-postgres-password, which $(basename "$SECRETS_FILE") makes."
      printf 'postgresql:\n  enabled: false\nexternalPostgres:\n  host: %s\n  port: %s\n  username: %s\n  database: %s\n' \
        "$(yaml_string "$PG_HOST")" "$PG_PORT" "$(yaml_string "$PG_USER")" "$(yaml_string "$PG_DATABASE")"
      existing_secret "$RELEASE-external-postgres-password" password 2
    elif [ "$GITOPS" = "other" ]; then
      printf '\npostgresql:\n  auth:\n'
      existing_secret "$KEYS_SECRET" postgres-password 4
    fi

    if [ "$CH_EXTERNAL" = "yes" ]; then
      printf '\n'
      comment "ClickHouse of your own, in place of the one the chart runs. Its password is in the Secret $RELEASE-external-clickhouse-password, which $(basename "$SECRETS_FILE") makes. OneUptime's tables are replicated: it needs a cluster named oneuptime (clusterName), with Keeper (docs/databases.md)."
      printf 'clickhouse:\n  enabled: false\nexternalClickhouse:\n  host: %s\n  port: %s\n  isHostHttps: %s\n  username: %s\n  database: %s\n' \
        "$(yaml_string "$CH_HOST")" "$CH_PORT" "$([ "$CH_HTTPS" = "yes" ] && printf true || printf false)" "$(yaml_string "$CH_USER")" "$(yaml_string "$CH_DATABASE")"
      existing_secret "$RELEASE-external-clickhouse-password" password 2
    elif [ "$GITOPS" = "other" ]; then
      printf '\nclickhouse:\n  auth:\n'
      existing_secret "$KEYS_SECRET" clickhouse-password 4
    fi

    if [ "$VK_EXTERNAL" = "yes" ]; then
      printf '\n# Valkey (or Redis) of your own, in place of the one the chart runs.\nvalkey:\n  enabled: false\nexternalValkey:\n  host: %s\n  port: %s\n' "$(yaml_string "$VK_HOST")" "$VK_PORT"
      if [ "$VK_PASSWORD" = "yes" ]; then
        printf '  # Its password is in this Secret, which %s makes.\n' "$(basename "$SECRETS_FILE")"
        existing_secret "$RELEASE-external-valkey-password" password 2
      fi
    elif [ "$GITOPS" = "other" ]; then
      printf '\nvalkey:\n  auth:\n'
      existing_secret "$KEYS_SECRET" valkey-password 4
    fi

    case "$GITOPS" in
      argocd)
        printf '\n# Argo CD installs the chart: a hook Job makes the keys and the database\n# passwords in the cluster, and keeps them (docs/configuration.md, "Argo CD and\n# helm template").\ngitops: argocd\n'
        ;;
      other)
        printf '\n'
        comment "A tool that renders the chart with helm template installs it, which would make new keys and database passwords on every render: they are in the Secret $KEYS_SECRET instead, which $(basename "$SECRETS_FILE") makes once, before the first install."
        printf 'externalSecrets:\n'
        printf '  oneuptimeSecret:\n'
        existing_secret "$KEYS_SECRET" oneuptime-secret 4
        printf '  encryptionSecret:\n'
        existing_secret "$KEYS_SECRET" encryption-secret 4
        printf '  registerProbeKey:\n'
        existing_secret "$KEYS_SECRET" register-probe-key 4
        printf '  setupToken:\n'
        existing_secret "$KEYS_SECRET" setup-token 4
        printf 'probes:\n  one:\n'
        existing_secret "$KEYS_SECRET" probe-one 4
        printf 'globalRunner:\n'
        existing_secret "$KEYS_SECRET" global-runner-key 2
        ;;
    esac

    if [ -n "$PRESET" ]; then
      printf '\n'
      comment "$PRESET_NOTE"
      printf 'platform:\n  preset: %s\n' "$PRESET"
    fi

    if [ "$KEDA_PRESENT" = "yes" ]; then
      printf '\n# KEDA already runs in this cluster: with keda.enabled, the chart uses it\n# rather than install a second one.\nkeda:\n  install: false\n'
    fi
  } >"$out"
}

write_secrets_file() {
  local out="$1"
  local context_flag=""
  [ -n "$KUBE_CONTEXT" ] && context_flag=" --context $(printf '%q' "$KUBE_CONTEXT")"
  {
    printf '#!/usr/bin/env bash\n'
    printf '#\n# Makes the Secrets %s names, in namespace %s, before the\n' "$(basename "$VALUES_FILE")" "$NAMESPACE"
    printf '# first install of OneUptime. configure.sh wrote it; run it once:\n#\n#   bash %s\n#\n' "$(basename "$SECRETS_FILE")"
    printf '# It asks for each password of a database of your own, and makes each key\n'
    printf '# at random as it runs: none is written to a file. A Secret that exists\n'
    printf '# already is left as it is.\n\n'
    printf 'set -euo pipefail\n\n'
    printf 'NAMESPACE=%s\n' "$(printf '%q' "$NAMESPACE")"
    printf 'kc() {\n  kubectl%s "$@"\n}\n\n' "$context_flag"
    printf '# A long random key.\nkey() {\n  head -c 1000 /dev/urandom | LC_ALL=C tr -dc '"'"'A-Za-z0-9'"'"' | head -c 40\n}\n\n'
    printf '# Whether the Secret $1 exists.\nexists() {\n  kc get secret "$1" --namespace "$NAMESPACE" >/dev/null 2>&1\n}\n\n'
    printf '# A password, asked without showing it.\npassword() {\n  local value\n  IFS= read -r -s -p "$1: " value </dev/tty\n  echo >&2\n  printf "%%s" "$value"\n}\n\n'
    printf 'kc create namespace "$NAMESPACE" --dry-run=client -o yaml | kc apply -f -\n'

    if [ "$GITOPS" = "other" ]; then
      printf '\n# The keys the chart would otherwise make on each render. Keep a copy of\n'
      printf '# encryption-secret somewhere safe: OneUptime cannot read what it encrypted\n'
      printf '# without it.\n'
      printf 'if ! exists %s; then\n' "$KEYS_SECRET"
      printf '  kc create secret generic %s --namespace "$NAMESPACE" \\\n' "$KEYS_SECRET"
      printf '    --from-literal=oneuptime-secret="$(key)" \\\n'
      printf '    --from-literal=encryption-secret="$(key)" \\\n'
      printf '    --from-literal=register-probe-key="$(key)" \\\n'
      printf '    --from-literal=setup-token="$(key)" \\\n'
      printf '    --from-literal=probe-one="$(key)" \\\n'
      printf '    --from-literal=global-runner-key="$(key)" \\\n'
      printf '    --from-literal=postgres-password="$(key)" \\\n'
      printf '    --from-literal=clickhouse-password="$(key)" \\\n'
      printf '    --from-literal=valkey-password="$(key)"\n'
      printf 'fi\n'
    fi
    if [ "$PG_EXTERNAL" = "yes" ]; then
      printf '\nif ! exists %s-external-postgres-password; then\n' "$RELEASE"
      printf '  kc create secret generic %s-external-postgres-password --namespace "$NAMESPACE" \\\n' "$RELEASE"
      printf '    --from-literal=password="$(password %s)"\nfi\n' "$(printf '%q' "Password of $PG_USER on PostgreSQL at $PG_HOST")"
    fi
    if [ "$CH_EXTERNAL" = "yes" ]; then
      printf '\nif ! exists %s-external-clickhouse-password; then\n' "$RELEASE"
      printf '  kc create secret generic %s-external-clickhouse-password --namespace "$NAMESPACE" \\\n' "$RELEASE"
      printf '    --from-literal=password="$(password %s)"\nfi\n' "$(printf '%q' "Password of $CH_USER on ClickHouse at $CH_HOST")"
    fi
    if [ "$VK_EXTERNAL" = "yes" ] && [ "$VK_PASSWORD" = "yes" ]; then
      printf '\nif ! exists %s-external-valkey-password; then\n' "$RELEASE"
      printf '  kc create secret generic %s-external-valkey-password --namespace "$NAMESPACE" \\\n' "$RELEASE"
      printf '    --from-literal=password="$(password %s)"\nfi\n' "$(printf '%q' "Password of Valkey at $VK_HOST")"
    fi
  } >"$out"
  chmod 700 "$out" 2>/dev/null || true
}

# Keeps a file already at $1 as $1.<time>.bak.
keep_existing() {
  local backup
  if [ -e "$1" ]; then
    backup="$1.$(date '+%Y%m%d%H%M%S').bak"
    mv "$1" "$backup" || fail "Could not move $1 out of the way, to $backup."
    warn "$1 was there already: it is now $backup."
  fi
}

# Whether the chart takes the values: helm template, which reads no cluster.
VALIDATED="no"
validate_values() {
  step "Checking the values against the chart"
  if [ -z "$CHART_DIR" ] || [ "$HELM_OK" != "yes" ]; then
    if [ "$HELM_OK" != "yes" ]; then
      warn "helm is not on PATH, so the values are not checked against the chart: helm install checks them."
    else
      warn "The chart could not be read (ONEUPTIME_CHART, or $CHART_REPOSITORY), so the values are not checked against it: helm install checks them."
    fi
    return 0
  fi
  if $HELM_COMMAND template "$RELEASE" "$CHART_DIR" --namespace "$NAMESPACE" -f "$VALUES_FILE" </dev/null >/dev/null 2>"$TMP_DIR/template.err"; then
    VALIDATED="yes"
    done_line "The chart ($(awk '/^version:/ { print $2; exit }' "$CHART_DIR/Chart.yaml")) takes them."
    return 0
  fi
  say "${RED}✗${NC} The chart refuses these values:" >&2
  sed -e 's/^Error: //' -e 's/^/  /' "$TMP_DIR/template.err" >&2
  return 1
}

next_steps() {
  step "Next"
  if needs_secrets_file; then
    say "1. Make the Secrets the values name, once:"
    say ""
    say "     bash $SECRETS_FILE"
    say ""
  fi
  if [ "$GITOPS" = "no" ] || [ "$GITOPS" = "flux" ]; then
    say "$(needs_secrets_file && printf '2. ')Install OneUptime$([ "$GITOPS" = "flux" ] && printf ' (or give Flux a HelmRelease of the chart oneuptime from %s with these values)' "$CHART_REPOSITORY"):"
    say ""
    say "     helm repo add oneuptime $CHART_REPOSITORY"
    say "     helm upgrade --install $RELEASE oneuptime/oneuptime --namespace $NAMESPACE --create-namespace -f $VALUES_FILE"
  else
    say "$(needs_secrets_file && printf '2. ')Commit $VALUES_FILE to your repository, and point your $([ "$GITOPS" = "argocd" ] && printf 'Argo CD Application' || printf 'tool') at the chart oneuptime from $CHART_REPOSITORY, release $RELEASE in namespace $NAMESPACE, with these values."
  fi
  say ""
  if [ "$GITOPS" = "no" ]; then
    say "helm install then says how to open OneUptime and create its admin account."
  else
    # The chart's notes say this after helm install, which a GitOps tool
    # does not show.
    local open_at="https://$HOST" token_secret="$RELEASE-secrets" context=""
    [ "$TLS" = "none" ] && open_at="http://$HOST"
    [ "$GITOPS" = "other" ] && token_secret="$KEYS_SECRET"
    [ -n "$KUBE_CONTEXT" ] && context="--context $KUBE_CONTEXT "
    say "Once it is installed, create OneUptime's admin account with the sign-up link that holds the server's setup token, which this prints:"
    say ""
    say "     echo \"$open_at/accounts/register?setup=\$(kubectl ${context}get secret $token_secret --namespace $NAMESPACE -o jsonpath='{.data.setup-token}' | base64 -d)\""
    say ""
  fi
  say "Once it runs, diagnose.sh (https://helm-chart.oneuptime.com/diagnose.sh) checks it."
}

main() {
  say "${BOLD}OneUptime on Kubernetes: the Helm values for your cluster${NC}"
  read_cluster
  resolve_chart
  ask_host
  ask_exposure
  check_dns_safe
  ask_tls
  ask_proxies
  ask_gitops
  ask_scale
  ask_databases
  ask_storage
  decide_platform

  SECRETS_FILE="$(dirname "$VALUES_FILE")/oneuptime-secrets.sh"
  step "Writing the values"
  write_values "$TMP_DIR/values.yaml"
  keep_existing "$VALUES_FILE"
  cat "$TMP_DIR/values.yaml" >"$VALUES_FILE" || fail "Could not write $VALUES_FILE."
  done_line "Wrote $VALUES_FILE."
  if needs_secrets_file; then
    write_secrets_file "$TMP_DIR/secrets.sh"
    keep_existing "$SECRETS_FILE"
    cat "$TMP_DIR/secrets.sh" >"$SECRETS_FILE" || fail "Could not write $SECRETS_FILE."
    chmod 700 "$SECRETS_FILE" 2>/dev/null || true
    done_line "Wrote $SECRETS_FILE: the kubectl commands that make the Secrets the values name."
  fi
  if ! validate_values; then
    exit 1
  fi
  next_steps
}

check_dns_safe() {
  if [ "$CLUSTER" = "skipped" ]; then
    return
  fi
  check_dns
}

main
