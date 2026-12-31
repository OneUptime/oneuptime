#!/usr/bin/env bash
#
# OneUptime Self-Hosted Performance Diagnostic
#
# Read-only script that inspects an OneUptime deployment on Kubernetes,
# flags performance issues, and prints a ranked summary of action steps.
#
# It lists the image each of OneUptime's pods runs, and warns when the pods
# of one of OneUptime's images do not all run one build of it. With helm
# installed, it prints the chart the release runs.
#
# It also prints what OneUptime says is wrong with itself - the same checks
# as `npm run doctor` on Docker Compose and the "What needs attention" card
# of Admin > OneUptime Health - asked from inside the app pod, and checks
# the address people open (host in your Helm values): that it resolves,
# reaches this OneUptime and presents a valid certificate, from inside the
# cluster and from this computer (with curl).
#
# Usage:
#   ./diagnose.sh                                # auto-detect namespace
#   ./diagnose.sh -n my-namespace                # specify namespace
#   ./diagnose.sh -n my-namespace -r my-release  # specify helm release name
#   ./diagnose.sh --context staging              # a kubectl context, not the current one
#   ./diagnose.sh --logs                         # and the errors each pod logged in the last hour
#   ./diagnose.sh --logs --since 6h              # in the last 6 hours (90m, 2d)
#   ./diagnose.sh --logs --component nginx       # of one component's pods
#   ./diagnose.sh --no-color                     # disable color output
#   ./diagnose.sh --output report.txt            # custom report file
#   ./diagnose.sh --exit-zero                    # exit 0 whatever it finds
#   ./diagnose.sh --bundle                       # also write a support bundle to attach
#   ./diagnose.sh --include-queries              # show the SQL of the queries running
#   ./diagnose.sh --json                         # the run as one JSON document
#   ./diagnose.sh --quiet                        # nothing when all is well
#   ./diagnose.sh --scheduled --json             # as the chart's doctor CronJob runs it
#
# --json prints only the run as one JSON document, each finding with its
# stable id, OneUptime's own with the id OneUptime gives them: the shape of
# npm run doctor -- --json, Scripts/Install/DoctorReport.schema.json in the
# repository. --quiet prints nothing when every check ran and none found
# anything critical or worth a warning, else only those. With either, the
# report file is written only when --output names one.
#
# --scheduled runs only the checks the chart's doctor CronJob makes
# (#12820), which posts its --json to OneUptime Health: those its Role lets
# it make, reading the namespace's pods, events, Jobs, Deployments,
# ReplicaSets, PersistentVolumeClaims and HorizontalPodAutoscalers, with no
# exec, no pod log and no Secret. What needs those is left out, not counted
# as a check that could not run, and no finding quotes what a container
# wrote. It does not run with --bundle, whose archive holds a whole run.
#
# With --logs it also shows the errors each of OneUptime's pods logged, as
# npm run doctor -- --logs does on Docker Compose: every replica, its init
# containers, and the run a restart replaced, whose log says why it
# stopped. Each line comes with its pod and its time, the last 10 of each
# component (a pod's app label: app, nginx, clickhouse, migrate...).
# --since and --component read the logs too.
#
# With --bundle it also writes oneuptime-support-<host>-<UTC time>.tar.gz
# here: one archive to attach to a support request, with this report, the
# last 1,000 lines of each pod's logs (and of its run before a restart),
# kubectl describe of each pod that is not ready, the events, the Helm
# values and the app's environment with each secret replaced by
# [redacted], the versions, and OneUptime's own support bundle when the
# app answers. It sends nothing anywhere: read it, then attach it. It does
# not run with --json or --quiet, which print no report for it to hold.
#
# The SQL of the queries running in PostgreSQL and ClickHouse can hold
# your users' data, so the report names each query's kind alone (SELECT,
# INSERT) unless --include-queries is given.
#
# Exit codes, the same as oneuptime doctor --kubernetes's:
#   0  every check ran, and none found anything CRITICAL
#   1  something needs fixing: at least one CRITICAL finding
#   2  it could not run its checks, or some of them (the summary lists
#      those under COULD NOT CHECK): no kubectl, no cluster, a permission
#      Kubernetes did not give, or a check of OneUptime's own that could
#      not run
# npm run doctor on Docker Compose exits 0 and 1 the same way, and 2 only
# when it could not finish: OneUptime's checks that could not run are
# notes there.
# With --exit-zero it exits 0 in each case. An option it does not know
# still exits 2.
#
# Requirements: kubectl with access to the cluster, and bash 3.2 or later:
# the /bin/bash macOS ships runs it. jq, curl and helm are optional: with
# helm it prints the chart the release runs, and --bundle reads the Helm
# values. --bundle needs tar and gzip.
# In OneUptime's namespace Kubernetes has to let you get and list pods,
# pods/log, events, persistentvolumeclaims, horizontalpodautoscalers, pod
# metrics, Jobs, Deployments and ReplicaSets, create pods/exec, and get the
# Secrets that hold the databases' passwords. It names each check it skips
# for want of one, and why. The chart's docs/troubleshooting.md has a Role
# that gives just that.
# The script only runs read queries; it does not modify cluster state.

# nounset catches typos. Before bash 4.4 it also refuses "${list[@]}" of an
# empty array, so every array here is expanded as ${list[@]+"${list[@]}"}
# (Tests/Ops/DiagnoseOldBash.test.js holds the script to that, and runs it
# under bash 3.2 and 4.2).
set -u
set -o pipefail

# ---------------------------------------------------------------------------
# Config / flags
# ---------------------------------------------------------------------------

# The OneUptime release this copy of diagnose.sh came from (#13126): stamped
# when /install/diagnose serves it and when release.yml publishes it to
# helm-chart.oneuptime.com. Empty in a copy taken straight from the
# repository, which reports "unreleased".
SCRIPT_RELEASE=""

NAMESPACE=""
RELEASE=""
KUBE_CONTEXT=""
USE_COLOR=1
REPORT_FILE=""
LOG_LOOKBACK_LINES=500
# --logs (#12811): the errors each pod logged since how long ago, as
# kubectl logs --since takes it (logs_since_of), and of which component's
# pods, every component's when empty.
SHOW_LOGS=0
LOGS_SINCE=1h
LOGS_COMPONENT=""
EXIT_ZERO=0
BUNDLE=0
INCLUDE_QUERIES=0
# text, or json and quiet (--json, --quiet): what standard output gets (#12821).
REPORT_MODE=text
# --scheduled (#12820): the checks of the chart's doctor CronJob alone.
SCHEDULED=0

# The comment block at the top of this file, without its "# ".
usage() {
  awk 'NR == 1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "$0"
  exit 0
}

# An option's value, or a usage error when it has none.
option_value() {
  if [ $# -lt 2 ] || [ -z "$2" ]; then
    echo "$1 needs a value. Run $0 --help for the options." >&2
    exit 2
  fi
}

# --since as kubectl logs --since takes it, or empty when it names no time:
# a duration (90m, 6h, 1h30m, 1.5h, 45s), or days (2d), which kubectl takes
# as hours (48h).
logs_since_of() {
  local given="$1" count
  if printf '%s' "$given" | grep -Eq '^[0-9]+[dhms]$'; then
    count=$(printf '%s' "$given" | sed 's/^0*//; s/.$//')
    [ -n "$count" ] || return 0
    case "$given" in
      *d) printf '%sh' "$((count * 24))" ;;
      *)  printf '%s%s' "$count" "${given#"${given%?}"}" ;;
    esac
  elif printf '%s' "$given" | grep -Eq '^([0-9]+(\.[0-9]+)?[hms])+$' && printf '%s' "$given" | grep -q '[1-9]'; then
    printf '%s' "$given"
  fi
}

# A --since in words: "in the last hour", "in the last 6 hours", "in the
# last 2 days", "in the last 1h30m".
logs_window_words() {
  local since="$1" count unit
  if ! printf '%s' "$since" | grep -Eq '^[0-9]+[hms]$'; then
    printf 'in the last %s' "$since"
    return 0
  fi
  count=${since%?}
  case "$since" in
    *h) unit=hour ;;
    *m) unit=minute ;;
    *)  unit=second ;;
  esac
  if [ "$unit" = hour ] && [ "$count" -ge 48 ] && [ $((count % 24)) -eq 0 ]; then
    count=$((count / 24))
    unit=day
  fi
  if [ "$count" = 1 ]; then
    printf 'in the last %s' "$unit"
  else
    printf 'in the last %s %ss' "$count" "$unit"
  fi
}

while [ $# -gt 0 ]; do
  case "$1" in
    -n|--namespace) option_value "$@"; NAMESPACE="$2"; shift 2 ;;
    -r|--release)   option_value "$@"; RELEASE="$2"; shift 2 ;;
    --context)      option_value "$@"; KUBE_CONTEXT="$2"; shift 2 ;;
    --logs)         SHOW_LOGS=1; shift ;;
    --since)        option_value "$@"; LOGS_SINCE="$2"; SHOW_LOGS=1; shift 2 ;;
    --component)    option_value "$@"; LOGS_COMPONENT="$2"; SHOW_LOGS=1; shift 2 ;;
    --output)       option_value "$@"; REPORT_FILE="$2"; shift 2 ;;
    --no-color)     USE_COLOR=0; shift ;;
    --exit-zero)    EXIT_ZERO=1; shift ;;
    --bundle)       BUNDLE=1; shift ;;
    --include-queries) INCLUDE_QUERIES=1; shift ;;
    --json)         REPORT_MODE=json; shift ;;
    --quiet)        [ "$REPORT_MODE" = "json" ] || REPORT_MODE=quiet; shift ;;
    --scheduled)    SCHEDULED=1; shift ;;
    -h|--help)      usage ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done

if [ -z "$(logs_since_of "$LOGS_SINCE")" ]; then
  echo "--since $LOGS_SINCE is not a time to read the logs from. Give how far back to read, such as --since 30m, --since 6h or --since 2d." >&2
  exit 2
fi
LOGS_SINCE=$(logs_since_of "$LOGS_SINCE")

# --bundle puts the report it prints in its archive, as report.txt, and
# --json and --quiet print no report: refused, as npm run doctor refuses
# them, rather than an archive without it (#12797).
if [ "$BUNDLE" = "1" ] && [ "$REPORT_MODE" != "text" ]; then
  echo "--bundle puts the report it prints in the archive it writes, so it does not run with --$REPORT_MODE. Run $0 --bundle on its own, and attach the archive it writes." >&2
  exit 2
fi

# Whom what this says of access is about: the person who runs it, or the
# chart's doctor, whose findings OneUptime Health lists.
WHO="you"
WHOSE="your"
if [ "$SCHEDULED" = "1" ]; then
  WHO="the doctor"
  WHOSE="the doctor's"
fi

# --scheduled makes the chart's doctor CronJob's checks alone (#12820), and
# --bundle's archive holds what a whole run says: refused together.
if [ "$BUNDLE" = "1" ] && [ "$SCHEDULED" = "1" ]; then
  echo "--scheduled makes only the checks of the chart's doctor CronJob, so it does not run with --bundle. Run $0 --bundle on its own, and attach the archive it writes." >&2
  exit 2
fi

if [ ! -t 1 ] || [ "$REPORT_MODE" != "text" ]; then
  USE_COLOR=0
fi

if [ "$USE_COLOR" = "1" ]; then
  C_RED=$'\033[31m';    C_YEL=$'\033[33m'; C_GRN=$'\033[32m'
  C_BLU=$'\033[34m';    C_DIM=$'\033[2m';  C_BOLD=$'\033[1m'
  C_RST=$'\033[0m'
else
  C_RED=""; C_YEL=""; C_GRN=""; C_BLU=""; C_DIM=""; C_BOLD=""; C_RST=""
fi

TS=$(date -u +"%Y-%m-%dT%H:%M:%SZ")
TS_FILE=$(date -u +"%Y%m%d-%H%M%S")
if [ -z "$REPORT_FILE" ]; then
  REPORT_FILE="oneuptime-diagnostic-${TS_FILE}.txt"
  # --json and --quiet write no report file unless --output names one (#12821).
  [ "$REPORT_MODE" = "text" ] || REPORT_FILE=/dev/null
fi

# Findings storage. Each entry: "SEVERITY|COMPONENT|MESSAGE|ACTION"
# Bash 3.2 compatible (no associative arrays).
FINDINGS=()
# At the same place as each, its stable id and whose it is: host, or server
# for one OneUptime made of itself, with OneUptime's id (#12821).
FINDING_IDS=()
FINDING_SOURCES=()

add_finding() {
  # $1=severity (CRIT|WARN|SKIP|INFO|OK)  $2=id  $3=component  $4=message
  # $5=action  [$6=source, host unless server]
  # SKIP is a check that could not run: the run then exits 2, not 0. The id
  # is kebab-case and stays the same from run to run, whatever the words
  # say: --json names the finding by it.
  FINDINGS+=("$1|$3|$4|$5")
  FINDING_IDS+=("$2")
  FINDING_SOURCES+=("${6:-host}")
}

# Ends a run that could check nothing, and says why: $1=id  $2=component
# $3=message  $4=action  [$5=action for the chart's doctor, when it is not
# about what its pod may reach and read].
#
# The chart's doctor (--scheduled) says it as something to fix, by one id
# whatever the reason, and its Job fails by that id (#22198). As a check that
# could not run, OneUptime Health only named it, above "Nothing to fix or to
# look at", and nobody saw that the doctor saw nothing.
stop_unchecked() {
  local action="${5:-}"
  if [ "$SCHEDULED" = 1 ]; then
    [ -n "$action" ] || action="The doctor's pod needs a way to the Kubernetes API server, which a NetworkPolicy or a service mesh may block, and the token of the ServiceAccount ${RELEASE}-doctor with its Role and RoleBinding, which helm upgrade puts back."
    add_finding "CRIT" "nothing-checked" "" "$3" "$action"
  else
    add_finding "SKIP" "$1" "$2" "$3" "$4"
  fi
  finish 2
}

# ---------------------------------------------------------------------------
# Output helpers
# ---------------------------------------------------------------------------

section()   { echo; echo "${C_BOLD}${C_BLU}== $* ==${C_RST}"; }
step()      { printf "%s\n" "$*"; }
ok()        { printf "  ${C_GRN}OK${C_RST}    %s\n" "$*"; }
warn()      { printf "  ${C_YEL}WARN${C_RST}  %s\n" "$*"; }
crit()      { printf "  ${C_RED}CRIT${C_RST}  %s\n" "$*"; }
skipped()   { printf "  ${C_YEL}SKIP${C_RST}  %s\n" "$*"; }
info()      { printf "  ${C_DIM}info${C_RST}  %s\n" "$*"; }
note()      { printf "  ${C_DIM}%s${C_RST}\n" "$*"; }

# Where the report is, said last: not with --json or --quiet, whose output
# is theirs alone (#12821).
report_saved() {
  [ "$REPORT_MODE" = "text" ] || return 0
  echo
  echo "Report saved to: $REPORT_FILE"
}

# Capture all output to report file too. Use tee via process substitution.
# With --json or --quiet, to the report file alone: standard output, kept
# as file descriptor 3, gets what finish prints of the run.
exec 3>&1
if [ "$REPORT_MODE" = "text" ]; then
  exec > >(tee "$REPORT_FILE") 2>&1
else
  exec > "$REPORT_FILE" 2>&1
fi

trap 'report_saved' EXIT

# ---------------------------------------------------------------------------
# kubectl helpers
# ---------------------------------------------------------------------------

# For the chart's doctor: its own image, the Runner's, has kubectl.
DOCTOR_IMAGE_ACTION="The doctor runs on the Runner's image, which has kubectl. Add kubectl to the image your values put in its place (image.overrides.runner), or take that out of them."

require_kubectl() {
  if ! command -v kubectl >/dev/null 2>&1; then
    echo "ERROR: kubectl not found on PATH" >&2
    stop_unchecked "kubectl-missing" "kubectl" "kubectl is not on PATH, so nothing could be checked" \
      "Install kubectl, with access to the cluster OneUptime runs in, then run this again." \
      "$DOCTOR_IMAGE_ACTION"
  fi
  if ! kube version --client=true --output=json >/dev/null 2>&1 && \
     ! kube version --client >/dev/null 2>&1; then
    echo "ERROR: kubectl is not working" >&2
    stop_unchecked "kubectl-not-working" "kubectl" "kubectl does not run (kubectl version --client failed), so nothing could be checked" \
      "Run kubectl version --client and fix what it says, then run this again." \
      "$DOCTOR_IMAGE_ACTION"
  fi
}

# Every kubectl call: with --context when one was given, and with nothing on
# stdin, so a kubeconfig without credentials fails rather than waiting for a
# user name nobody types.
kube() {
  if [ -n "$KUBE_CONTEXT" ]; then
    kubectl --context "$KUBE_CONTEXT" "$@" </dev/null
  else
    kubectl "$@" </dev/null
  fi
}

kc() { kube -n "$NAMESPACE" "$@"; }

# What kubectl said on stderr the last time a check kept it, so a check that
# could not run can say why. start_kube_errors points it at a file of the
# run's own; until then, and when the tests source this script, it is
# /dev/null and the checks give no reason.
KUBE_ERR_FILE=/dev/null
WORK_DIR=""

start_kube_errors() {
  WORK_DIR=$(mktemp -d "${TMPDIR:-/tmp}/oneuptime-diagnose.XXXXXX" 2>/dev/null) || WORK_DIR=""
  if [ -n "$WORK_DIR" ]; then
    KUBE_ERR_FILE="$WORK_DIR/kubectl-error"
    trap 'rm -rf "$WORK_DIR"; report_saved' EXIT
  fi
}

# The line of kubectl's last error that says why: its own error rather than
# the client-go log lines, "Defaulted container" notices and warnings before
# it, or else the last thing the command in the pod said.
kube_error() {
  local said
  said=$(grep -E '^(Error from server|error: |Unable to connect to the server|The connection to the server)' "$KUBE_ERR_FILE" 2>/dev/null | tail -n 1)
  if [ -z "$said" ]; then
    said=$(grep -vE '^[IWEF][0-9]{4} |^Defaulted container|^Warning: |^command terminated with exit code|^[[:space:]]*$' "$KUBE_ERR_FILE" 2>/dev/null | tail -n 1)
  fi
  printf '%s' "$said" | cut -c1-300
}

# Run a command inside a pod; kubectl's stderr is kept for kube_error. Two
# calls rather than an optional "-c <container>" array: before bash 4.4 an
# empty array under set -u stops the script (#12805).
kc_exec() {
  local pod="$1"; shift
  if [ -n "${EXEC_CONTAINER:-}" ]; then
    kube -n "$NAMESPACE" exec "$pod" -c "$EXEC_CONTAINER" -- "$@" 2>"$KUBE_ERR_FILE"
  else
    kube -n "$NAMESPACE" exec "$pod" -- "$@" 2>"$KUBE_ERR_FILE"
  fi
}

# Run a command inside a pod, delivering a single secret line on stdin so
# passwords never appear in kubectl argv, /proc/<pid>/cmdline, or Kubernetes
# API server pods/exec audit logs.
kc_exec_stdin() {
  local stdin_data="$1"; shift
  local pod="$1"; shift
  if [ -n "${EXEC_CONTAINER:-}" ]; then
    printf '%s\n' "$stdin_data" | kube -n "$NAMESPACE" exec -i "$pod" -c "$EXEC_CONTAINER" -- "$@" 2>"$KUBE_ERR_FILE"
  else
    printf '%s\n' "$stdin_data" | kube -n "$NAMESPACE" exec -i "$pod" -- "$@" 2>"$KUBE_ERR_FILE"
  fi
}

# What Kubernetes lets this kubeconfig do in the namespace, as check_access
# asked it: yes, no, or unknown when it would not say (and the check tries).
# A check that meets a refusal it was not warned of sets its own to no.
# Until check_access runs, and when the tests source this script,
# everything is tried.
ACCESS_EXEC=yes
ACCESS_LOGS=yes
ACCESS_EVENTS=yes
ACCESS_PVCS=yes

# What each needs, for the checks that skip without it.
EXEC_CHECKS="OneUptime's own checks, the address people open, PostgreSQL, ClickHouse, Valkey, and how full their volumes are"
LOGS_CHECKS="each OneUptime component's log, nginx's access log, and the log of a container that stopped"
EVENTS_CHECKS="the namespace's recent warning events"
PVCS_CHECKS="the PersistentVolumeClaims, and how full they are"
# How full they are the chart's doctor never reads: OneUptime does, by itself.
if [ "$SCHEDULED" = 1 ]; then
  PVCS_CHECKS="whether every PersistentVolumeClaim is bound"
fi

# Whether Kubernetes lets this kubeconfig do something in the namespace:
# yes, no or unknown, from kubectl auth can-i <verb> <resource> [flags].
can_i() {
  local answer
  answer=$(kube auth can-i "$@" -n "$NAMESPACE" 2>/dev/null)
  case "$answer" in
    yes*) echo yes ;;
    no*)  echo no ;;
    *)    echo unknown ;;
  esac
}

# Whether kubectl's last error, as kube_error reads it, is Kubernetes saying
# no: RBAC, or an admission policy that turns exec away.
kube_refused() {
  case "$(kube_error)" in
    *"(Forbidden)"*) return 0 ;;
  esac
  return 1
}

# The kubectl command a person types against this cluster, for the commands
# this suggests.
kubectl_words() {
  if [ -n "$KUBE_CONTEXT" ]; then
    printf 'kubectl --context %s' "$KUBE_CONTEXT"
  else
    printf 'kubectl'
  fi
}

# Kubernetes does not let this kubeconfig do something the checks need:
# said once, in the summary, as checks that could not run, and which.
# $1 = what it may not do ("exec into pods"), $2 = what to ask kubectl auth
# can-i, $3 = the checks it leaves out, $4 = kubectl's refusal, when a
# check met one rather than asking first.
refused_access() {
  local what="$1" asked="$2" checks="$3" why="${4:-}" id action
  # The doctor CronJob's Role gives neither, by design (--scheduled, #12820).
  if [ "$SCHEDULED" = 1 ]; then
    case "$asked" in
      *exec*|*log*) return 0 ;;
    esac
  fi
  # Its id names what Kubernetes refused (#12821).
  case "$asked" in
    *exec*) id="access-exec-refused" ;;
    *log*) id="access-logs-refused" ;;
    *events*) id="access-events-refused" ;;
    *persistentvolumeclaims*) id="access-volumes-refused" ;;
    *horizontalpodautoscalers*) id="access-autoscalers-refused" ;;
    *jobs*) id="access-jobs-refused" ;;
    *deployments*) id="access-deployments-refused" ;;
    *replicasets*) id="access-replicasets-refused" ;;
    *) id="access-refused" ;;
  esac
  action="Ask your cluster's admin to let you $what in $NAMESPACE (the Role in the chart's docs/troubleshooting.md gives all this script needs), then run it again. To see what you may do: $(kubectl_words) auth can-i $asked -n $NAMESPACE"
  # The chart gives its doctor all it asks for: it only has to be put back (#22232).
  if [ "$SCHEDULED" = 1 ]; then
    action="Run helm upgrade: it puts back the Role and the RoleBinding the chart gives the doctor's ServiceAccount, ${RELEASE}-doctor. To see what it may do: $(kubectl_words) auth can-i $asked -n $NAMESPACE --as=system:serviceaccount:${NAMESPACE}:${RELEASE}-doctor"
  fi
  skipped "Kubernetes does not let $WHO $what in $NAMESPACE${why:+ ($why)}, so these are not checked: $checks"
  add_finding "SKIP" "$id" "access" \
    "Kubernetes does not let $WHO $what in namespace $NAMESPACE${why:+ ($why)}, so these were not checked: $checks" \
    "$action"
}

# What a check prints when Kubernetes did not let it run.
not_allowed() {
  skipped "Not checked: Kubernetes does not let $WHO $1 in $NAMESPACE."
}

# A check's kubectl call failed, and not because Kubernetes refused it: said,
# with kubectl's error, as a check that could not run. $1 = its id,
# $2 = component, $3 = what it could not do.
could_not() {
  local why again="Run this again."
  # The chart's doctor runs again by itself.
  if [ "$SCHEDULED" = 1 ]; then
    again="The doctor checks again at its next run."
  fi
  why=$(kube_error)
  why="${why:-kubectl gave no reason}"
  skipped "Could not $3: $why"
  add_finding "SKIP" "$1" "$2" "Could not $3 ($why)" \
    "$again If it fails the same way, kubectl's error says what stopped it."
}

# A check that read an object with its error captured ($4, kubectl's first
# line) could not read it, and not because it is not there: said as a check
# that could not run, as could_not does. $1 = its id, $2 = component, $3 =
# what it could not read and what is left unchecked.
could_not_read() {
  local why="${4:-kubectl gave no reason}"
  skipped "Could not read $3: $why"
  add_finding "SKIP" "$1" "$2" "Could not read $3 ($why)" \
    "Run this again. If kubectl's error says Kubernetes refused it, the Role in the chart's docs/troubleshooting.md gives all this script needs."
}

# The first pod of a label selector whose Ready condition is True, else the
# first Running one, or empty. A pod in CrashLoopBackOff stays Running: the
# checks that run in a pod run in a healthy replica when there is one. A pod
# being deleted is not one, Running or not (#13099).
first_ready_pod() {
  local selector="$1" pods
  pods=$(kc get pod -l "$selector" \
    -o jsonpath='{range .items[?(@.status.phase=="Running")]}{.metadata.name}|{.metadata.deletionTimestamp}|{range .status.conditions[?(@.type=="Ready")]}{.status}{end}{"\n"}{end}' \
    2>/dev/null | awk -F'|' '$1 != "" && $2 == "" { print $1 "|" $3 }')
  {
    printf '%s\n' "$pods" | grep '|True$'
    printf '%s\n' "$pods"
  } | grep -v '^$' | head -n 1 | cut -d '|' -f 1
}

# Get a secret value (b64 decoded) safely. Fails, with kubectl's error kept
# for kube_error, when the Secret could not be read; a Secret without the
# key reads as empty.
secret_value() {
  local name="$1" key="$2"
  local encoded
  encoded=$(kc get secret "$name" -o jsonpath="{.data.$key}" 2>"$KUBE_ERR_FILE") || return 1
  [ -n "$encoded" ] || return 0
  b64decode "$encoded"
}

# Whether the Secret secret_value last failed on was not there, rather than
# refused or out of reach.
secret_not_found() {
  kube_error | grep -q 'NotFound'
}

# Every macOS base64 decodes with --decode, as GNU's does; only macOS 13 and
# later take -d. BusyBox's takes -d and no long option.
b64decode() {
  printf '%s' "$1" | base64 --decode 2>/dev/null || printf '%s' "$1" | base64 -d 2>/dev/null
}

# ---------------------------------------------------------------------------
# Discovery
# ---------------------------------------------------------------------------

# Whether the cluster answers at all, before anything is asked of it: a VPN
# that is down, an expired token or a context kubectl does not have would
# otherwise read as no OneUptime there. $1 = the context, as printed.
#
# Within ten seconds, when kubectl has a context. Without one it is in a pod,
# as the chart's doctor is (#22198), and reads the pod's service account - but
# not when a flag such as --request-timeout changes its configuration: it then
# asks localhost, and nothing is ever checked.
require_cluster() {
  local ctx="$1" said limit="--request-timeout=10s" cluster="cluster of context $1"
  if [ "$ctx" = "unknown" ]; then
    limit=""
    cluster="cluster"
  fi
  if kube get --raw /version ${limit:+"$limit"} >/dev/null 2>"$KUBE_ERR_FILE"; then
    return 0
  fi
  said=$(kube_error)
  said="${said:-kubectl gave no reason}"
  case "$said" in
    *"context \""*"\" does not exist"*)
      echo "ERROR: kubectl has no context named ${KUBE_CONTEXT}: $said" >&2
      echo "kubectl config get-contexts lists the ones it has." >&2
      stop_unchecked "kube-context-missing" "cluster" "kubectl has no context named ${KUBE_CONTEXT} ($said), so nothing could be checked" \
        "kubectl config get-contexts lists the ones it has: pass one with --context."
      ;;
    *Unauthorized*|*"must be logged in"*|*"getting credentials"*|"error: EOF")
      echo "ERROR: the $cluster did not accept your credentials: $said" >&2
      echo "Sign in to it again, or renew the token your kubeconfig holds, and run this again." >&2
      stop_unchecked "cluster-credentials-refused" "cluster" "The $cluster did not accept $WHOSE credentials ($said), so nothing could be checked" \
        "Sign in to it again, or renew the token your kubeconfig holds, and run this again."
      ;;
    *)
      echo "ERROR: the $cluster cannot be reached: $said" >&2
      echo "Check that its address is right and reachable from here (a VPN, a bastion), and run this again." >&2
      stop_unchecked "cluster-unreachable" "cluster" "The $cluster cannot be reached ($said), so nothing could be checked" \
        "Check that its address is right and reachable from here (a VPN, a bastion), and run this again."
      ;;
  esac
}

# The namespace OneUptime runs in, when -n named none: the one whose pods
# carry OneUptime's label. With none, or more than one (staging beside
# production), it stops and asks for -n rather than pick. When Kubernetes
# does not let this kubeconfig list pods in every namespace, it looks in
# the namespace of the context.
find_namespace() {
  local found why="" own="" count
  if found=$(kube get pods -A -l appname=oneuptime \
      -o jsonpath='{range .items[*]}{.metadata.namespace}{"\n"}{end}' 2>"$KUBE_ERR_FILE"); then
    found=$(printf '%s\n' "$found" | grep -v '^$' | sort -u)
  else
    why=$(kube_error)
    own=$(kube config view --minify -o jsonpath='{..namespace}' 2>/dev/null)
    own="${own:-default}"
    # Read whole, not piped to grep -q: kubectl writes a line at a time, and
    # one written after grep has quit fails the pipe under pipefail.
    found=$(kube -n "$own" get pods -l appname=oneuptime -o name 2>/dev/null)
    if [ -n "$found" ]; then
      found="$own"
      NAMESPACE_NOTE="the context's: Kubernetes does not let you list pods in every namespace"
    fi
  fi
  count=$(printf '%s\n' "$found" | grep -c .)
  if [ "$count" -gt 1 ]; then
    echo "ERROR: OneUptime runs in more than one namespace:" >&2
    printf '%s\n' "$found" | sed 's/^/  /' >&2
    echo "Pass the one to check: ./diagnose.sh --namespace <name>" >&2
    stop_unchecked "namespace-ambiguous" "cluster" \
      "OneUptime runs in more than one namespace ($(printf '%s\n' "$found" | tr '\n' ' ' | sed 's/ *$//; s/ /, /g')), so nothing was checked" \
      "Pass the one to check: ./diagnose.sh --namespace <name>"
  fi
  NAMESPACE="$found"
  if [ -z "$NAMESPACE" ]; then
    echo "ERROR: could not auto-detect OneUptime namespace." >&2
    if [ -n "$why" ]; then
      echo "Kubernetes did not let you list pods in every namespace ($why), and the context's namespace, $own, runs none of OneUptime's." >&2
    fi
    echo "Pass --namespace <name>." >&2
    stop_unchecked "namespace-not-found" "cluster" \
      "Could not find the namespace OneUptime runs in${why:+: Kubernetes did not let you list pods in every namespace ($why), and the context's namespace, $own, runs none of OneUptime's}, so nothing was checked" \
      "Pass --namespace <name>."
  fi
}

# Why the namespace is the one it is, when that is not plain.
NAMESPACE_NOTE=""

# What Kubernetes lets this kubeconfig do in the namespace, asked before any
# check (kubectl auth can-i), so a check it may not run is skipped and named
# rather than failing in silence. Nothing can be checked without listing
# pods, so it stops there.
check_access() {
  if [ "$(can_i list pods)" = "no" ]; then
    echo "ERROR: Kubernetes does not let you list pods in namespace $NAMESPACE, so nothing here can be checked." >&2
    echo "Ask your cluster's admin for the Role in the chart's docs/troubleshooting.md, which gives all this script needs. To see what you may do: $(kubectl_words) auth can-i --list -n $NAMESPACE" >&2
    stop_unchecked "access-pods-refused" "access" \
      "Kubernetes does not let $WHO list pods in namespace $NAMESPACE, so nothing could be checked" \
      "Ask your cluster's admin for the Role in the chart's docs/troubleshooting.md, which gives all this script needs. To see what you may do: $(kubectl_words) auth can-i --list -n $NAMESPACE"
  fi
  ACCESS_EXEC=$(can_i create pods --subresource=exec)
  ACCESS_LOGS=$(can_i get pods --subresource=log)
  ACCESS_EVENTS=$(can_i list events)
  ACCESS_PVCS=$(can_i list persistentvolumeclaims)
  # --scheduled (#12820): the checks that exec into a pod or read its log do
  # not run, whatever the Role gives.
  if [ "$SCHEDULED" = 1 ]; then
    ACCESS_EXEC=no
    ACCESS_LOGS=no
  fi

  [ "$ACCESS_EXEC" = "no" ] && refused_access "exec into pods" "create pods --subresource=exec" "$EXEC_CHECKS"
  [ "$ACCESS_LOGS" = "no" ] && refused_access "read pod logs" "get pods --subresource=log" "$LOGS_CHECKS"
  [ "$ACCESS_EVENTS" = "no" ] && refused_access "list events" "list events" "$EVENTS_CHECKS"
  [ "$ACCESS_PVCS" = "no" ] && refused_access "list PersistentVolumeClaims" "list persistentvolumeclaims" "$PVCS_CHECKS"
  # Secrets are not asked about here: a Role may name the few it gives
  # (resourceNames), which kubectl auth can-i get secrets answers no to.
  # The PostgreSQL, ClickHouse and Valkey checks each say whether they could
  # read their password, and what kubectl said when they could not.
  return 0
}

# The kubectl context checked, as discover reads it, for --json (#12821).
KUBE_CONTEXT_NAME="$KUBE_CONTEXT"

# A field of the JSON helm prints, as "name":"value": the value, or empty.
# $1 = the field, $2 = the JSON.
json_field() {
  printf '%s\n' "$2" | sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p" | head -n 1
}

# The chart the release runs, as helm lists it (#12822): "oneuptime-18.4.0
# (OneUptime 18.4.0), revision 3, deployed", or why it is not known. helm
# reads a release from its Secrets, which the Role in the chart's
# docs/troubleshooting.md does not give: nothing else here depends on it.
chart_of_release() {
  if ! command -v helm >/dev/null 2>&1; then
    printf 'not known (helm is not on PATH)'
    return 0
  fi
  local listed="" failed="" why chart app_version revision status
  if [ -n "$KUBE_CONTEXT" ]; then
    listed=$(helm list --kube-context "$KUBE_CONTEXT" -n "$NAMESPACE" --filter "^${RELEASE}\$" -o json </dev/null 2>"$KUBE_ERR_FILE") || failed=yes
  else
    listed=$(helm list -n "$NAMESPACE" --filter "^${RELEASE}\$" -o json </dev/null 2>"$KUBE_ERR_FILE") || failed=yes
  fi
  if [ -n "$failed" ]; then
    why=$(kube_error)
    printf 'not known (helm list: %s)' "${why:-helm gave no reason}"
    return 0
  fi
  chart=$(json_field chart "$listed")
  if [ -z "$chart" ]; then
    printf 'not known (helm lists no release %s in namespace %s)' "$RELEASE" "$NAMESPACE"
    return 0
  fi
  app_version=$(json_field app_version "$listed")
  revision=$(json_field revision "$listed")
  status=$(json_field status "$listed")
  printf '%s%s%s%s' "$chart" "${app_version:+ (OneUptime $app_version)}" \
    "${revision:+, revision $revision}" "${status:+, $status}"
}

discover() {
  section "Discovery"
  require_kubectl

  local ctx
  if [ -n "$KUBE_CONTEXT" ]; then
    ctx="$KUBE_CONTEXT"
  else
    ctx=$(kube config current-context 2>/dev/null || echo "unknown")
  fi
  KUBE_CONTEXT_NAME="$ctx"
  step "kube context : $ctx"
  step "started at   : $TS"
  step "bash         : ${BASH_VERSION}"
  step "diagnose.sh  : ${SCRIPT_RELEASE:-unreleased}"
  require_cluster "$ctx"

  if [ -z "$NAMESPACE" ]; then
    find_namespace
  fi
  step "namespace    : $NAMESPACE${NAMESPACE_NOTE:+ ($NAMESPACE_NOTE)}"

  if [ -z "$RELEASE" ]; then
    # Release name is the prefix of "<release>-app" pod's `app` label.
    local app_label
    app_label=$(kc get pod -l "appname=oneuptime" \
      -o jsonpath='{range .items[*]}{.metadata.labels.app}{"\n"}{end}' 2>/dev/null \
      | grep -E -- '-app$' | head -n1)
    if [ -n "$app_label" ]; then
      RELEASE="${app_label%-app}"
    fi
    if [ -z "$RELEASE" ]; then
      # Fall back to common name.
      RELEASE="oneuptime"
    fi
  fi
  step "release      : $RELEASE"
  step "chart        : $(chart_of_release)"
  step "report file  : $REPORT_FILE"
  check_access
}

# ---------------------------------------------------------------------------
# 1. Pod health
# ---------------------------------------------------------------------------

# OneUptime's pods (#12813): those labelled appname=oneuptime, and those of
# the release that carry no such label - the ClickHouse and Keeper pods of a
# release installed before they had it (app.kubernetes.io/instance), and the
# pods CloudNativePG and the Altinity operator make for it (cnpg.io/cluster,
# clickhouse.altinity.com/chi). The namespace's pods are read once, for the
# pod listing and kubectl top.
ONEUPTIME_PODS_JSONPATH='{range .items[*]}R|{.metadata.name}|{.status.phase}|{.spec.nodeName}|{range .status.conditions[?(@.type=="Ready")]}{.status}{end}|{.metadata.labels.appname}|{.metadata.labels.app}|{.metadata.labels.app\.kubernetes\.io/instance}|{.metadata.labels.app\.kubernetes\.io/name}|{.metadata.labels.cnpg\.io/cluster}|{.metadata.labels.clickhouse\.altinity\.com/chi}|{.status.reason}{"\n"}{range .status.initContainerStatuses[*]}I|{.name}|{.restartCount}|{.state.waiting.reason}{"\n"}{end}{range .status.containerStatuses[*]}C|{.name}|{.restartCount}|{.state.waiting.reason}{"\n"}{end}{end}'

# Of the namespace's pods, OneUptime's, a line each,
#   P|name|phase|node|ready|component|reason
# then one per init container (I) and container (C), in the pod's order:
#   I|name|restarts|waiting reason
# A component is a pod's app label without "<release>-" (app, probe-one,
# clickhouse), else what its operator or app.kubernetes.io/name names it.
ONEUPTIME_POD_LINES=""
# The names of the namespace's other pods, a line each.
OTHER_POD_NAMES=""
# Whether they were read: no, yes, or failed (kube_error says why).
ONEUPTIME_PODS_READ=no

read_oneuptime_pods() {
  local listed
  if ! listed=$(kc get pods -o jsonpath="$ONEUPTIME_PODS_JSONPATH" 2>"$KUBE_ERR_FILE"); then
    ONEUPTIME_PODS_READ=failed
    return 1
  fi
  ONEUPTIME_POD_LINES=$(printf '%s\n' "$listed" | awk -F'|' -v release="$RELEASE" '
    $1 == "R" {
      ours = ($6 == "oneuptime" || $8 == release || $10 == release "-postgresql-cnpg" || $11 == release "-clickhouse-altinity")
      if (!ours) next
      if (index($7, release "-") == 1) component = substr($7, length(release) + 2)
      else if ($10 == release "-postgresql-cnpg") component = "postgresql"
      else if ($11 == release "-clickhouse-altinity") component = "clickhouse"
      else if ($9 != "") component = $9
      else if ($7 != "") component = $7
      else component = $2
      print "P|" $2 "|" $3 "|" $4 "|" $5 "|" component "|" $12
      next
    }
    ours && ($1 == "I" || $1 == "C") { print }')
  OTHER_POD_NAMES=$(printf '%s\n' "$listed" | awk -F'|' -v release="$RELEASE" '
    $1 == "R" && !($6 == "oneuptime" || $8 == release || $10 == release "-postgresql-cnpg" || $11 == release "-clickhouse-altinity") { print $2 }')
  ONEUPTIME_PODS_READ=yes
}

# Whether OneUptime's pods could be read: read the first time it is asked.
oneuptime_pods_listed() {
  if [ "$ONEUPTIME_PODS_READ" = no ]; then
    read_oneuptime_pods
  fi
  [ "$ONEUPTIME_PODS_READ" = yes ]
}

# OneUptime's pods, a name a line.
oneuptime_pod_names() {
  printf '%s\n' "$ONEUPTIME_POD_LINES" | awk -F'|' '$1 == "P" { print $2 }'
}

# The components of OneUptime's pods, a name a line, each once (#12811):
# from their app labels, so each probe, nginx and the datastores are among
# them. Given a name, those it names: itself, or the components it starts
# ("probe" names probe-one and probe-two).
oneuptime_components() {
  printf '%s\n' "$ONEUPTIME_POD_LINES" | awk -F'|' -v only="${1:-}" '
    $1 == "P" && !seen[$6]++ && (only == "" || $6 == only || index($6, only "-") == 1) { print $6 }'
}

# The first pod of a component whose Ready condition is True, else the
# first Running one, or empty: the pod first_ready_pod picks, of OneUptime's
# pods as they were read.
component_ready_pod() {
  printf '%s\n' "$ONEUPTIME_POD_LINES" | awk -F'|' -v component="$1" '
    $1 == "P" && $6 == component && $3 == "Running" {
      if ($5 == "True") { print $2; ready = 1; exit }
      if (running == "") running = $2
    }
    END { if (!ready && running != "") print running }'
}

# What kubectl printed of the namespace's pods (a table, kubectl top) without
# the rows of pods that are not OneUptime's: its header and its own words
# stay. A row starts with its pod's name.
without_other_pods() {
  awk -v others="$(printf '%s\n' "$OTHER_POD_NAMES" | tr '\n' ' ')" '
    BEGIN { n = split(others, list, " "); for (i = 1; i <= n; i++) other[list[i]] = 1 }
    !($1 in other)'
}

check_pod_health() {
  section "Pod health"
  if ! oneuptime_pods_listed; then
    local why
    why=$(kube_error)
    why="${why:-kubectl gave no reason}"
    skipped "Could not list the pods: $why"
    # The pods are what the chart's doctor is there to see (#22198).
    if [ "$SCHEDULED" = 1 ]; then
      stop_unchecked "pods-unchecked" "cluster" \
        "OneUptime's pods in namespace $NAMESPACE could not be listed ($why), so nothing was checked" ""
    fi
    add_finding "SKIP" "pods-unchecked" "cluster" \
      "Could not list OneUptime's pods in namespace $NAMESPACE ($why), so their health was not checked" \
      "Run '$(kubectl_words) -n $NAMESPACE get pods' and fix what it says, then run this again."
    return
  fi
  if [ -z "$ONEUPTIME_POD_LINES" ]; then
    crit "No OneUptime pods found in namespace $NAMESPACE."
    add_finding "CRIT" "pods-missing" "cluster" \
      "No pods found with label appname=oneuptime or app.kubernetes.io/instance=$RELEASE in namespace $NAMESPACE" \
      "Verify the helm release is installed: helm -n $NAMESPACE list"
    return
  fi
  local all_pods
  if all_pods=$(kc get pods -o wide 2>/dev/null); then
    printf '%s\n' "$all_pods" | without_other_pods | sed 's/^/    /'
  else
    oneuptime_pod_names | sed 's/^/    /'
  fi
  read_events

  # Pending pods no node was found for. (One with a node waits for its init
  # containers, its image or its volumes: check_pod_signals says which.)
  local pending
  pending=$(printf '%s\n' "$ONEUPTIME_POD_LINES" \
    | awk -F'|' '$1 == "P" && $3 == "Pending" && $4 == "" { printf "%s ", $2 }')
  if [ -n "$pending" ]; then
    local scheduler
    scheduler=$(latest_event Pod "${pending%% *}" FailedScheduling)
    crit "Pods stuck Pending: $pending"
    add_finding "CRIT" "pods-pending" "scheduler" \
      "Pods are Pending and not scheduled: $pending${scheduler:+(the scheduler says: $scheduler)}" \
      "Run 'kubectl -n $NAMESPACE describe pod <name>' for each; common causes are insufficient CPU/memory in the cluster or PVCs that cannot bind. Add nodes or relax resource requests in values.yaml."
  fi

  # Containers and init containers that cannot start, restarts and
  # OOMKilled, pods Running but not Ready, evictions and volumes that would
  # not mount, in every pod of the namespace; then the nodes they run on.
  check_pod_signals
  check_node_conditions

  # Recent events that look bad.
  if [ "$ACCESS_EVENTS" = "no" ]; then
    not_allowed "list events"
    return
  fi
  local events
  events=$(kc get events --sort-by=.lastTimestamp 2>/dev/null \
    | grep -E "Warning|Error|Failed|Evicted|FailedScheduling|OOM" \
    | tail -n 15 || true)
  if [ -n "$events" ]; then
    info "Recent warning/error events:"
    echo "$events" | sed 's/^/      /'
  fi
}

# What OneUptime logs, whatever LOG_LEVEL is but OFF, when ENCRYPTION_SECRET
# is not the key its database was encrypted with (#12874,
# Common/Server/Utils/EncryptionKeyCheck.ts). The app, every worker and the
# migrate Job then stop at start rather than write anything with the wrong
# key, so OneUptime's own checks cannot say it: the pods' logs do.
ENCRYPTION_SECRET_MISMATCH_LINE="ENCRYPTION_SECRET is not the key this database was encrypted with"

# The pods that are not running well - not ready, restarted, or failed (a
# Job's) - whose log, or whose log before their last restart, says so.
check_encryption_secret_logs() {
  # Without leave to read logs, check_access has said what is not checked.
  if [ "$ACCESS_LOGS" = "no" ]; then
    return
  fi

  local pods
  pods=$(kc get pods -l appname=oneuptime \
    -o jsonpath='{range .items[*]}{.metadata.name}{" "}{.status.phase}{" "}{.status.containerStatuses[0].ready}{" "}{.status.containerStatuses[0].restartCount}{"\n"}{end}' \
    2>/dev/null || true)

  local stopped=""
  local pod phase ready restarts logs
  while IFS=' ' read -r pod phase ready restarts; do
    [ -z "$pod" ] && continue
    if [ "$phase" = "Running" ] && [ "$ready" = "true" ] && [ "${restarts:-0}" = "0" ]; then
      continue
    fi
    # Read whole, then matched without a pipe: a pod that never restarted
    # has no --previous log, and pipefail would fail a grep that matched.
    logs=$({ kc logs "$pod" --all-containers=true --tail=200; kc logs "$pod" --all-containers=true --previous --tail=200; } 2>/dev/null || true)
    if [[ "$logs" == *"$ENCRYPTION_SECRET_MISMATCH_LINE"* ]]; then
      stopped="${stopped:+$stopped, }$pod"
    fi
  done <<< "$pods"

  if [ -z "$stopped" ]; then
    return
  fi

  # A pod reads the key from a file when ENCRYPTION_SECRET_FILE is set
  # (#12881), and the file wins over the chart's Secret: helm upgrade then
  # changes nothing, and the file is read only as a pod starts (#13102). The
  # app Deployment's environment says, as the top-level extraEnv the chart's
  # docs set it in reaches every pod that reads the key. The last entry is
  # the one Kubernetes takes; a blank path is one OneUptime ignores.
  local key_source="" key_file_known="yes" entries last key_path from
  if entries=$(kc get deployment "${RELEASE}-app" \
    -o jsonpath='{range .spec.template.spec.containers[0].env[?(@.name=="ENCRYPTION_SECRET_FILE")]}{.value}|{.valueFrom}{"\n"}{end}' \
    2>/dev/null); then
    last=$(printf '%s\n' "$entries" | grep -v '^$' | tail -n 1)
    key_path=$(printf '%s\n' "${last%%|*}" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')
    from="${last#*|}"
    if [ -n "$key_path" ]; then
      key_source="read from ${key_path} (ENCRYPTION_SECRET_FILE)"
    elif [ -n "$from" ]; then
      key_source="read from the file ENCRYPTION_SECRET_FILE names"
    fi
  else
    key_file_known="no"
  fi

  local restart="kubectl -n $NAMESPACE rollout restart deployment"
  local guide="https://oneuptime.com/docs/self-hosted/secrets#when-encryption_secret-does-not-match-the-database"
  crit "ENCRYPTION_SECRET${key_source:+, $key_source,} is not the key this database was encrypted with: $stopped"
  if [ -n "$key_source" ]; then
    add_finding "CRIT" "encryption-secret-mismatch" "encryption-secret" \
      "ENCRYPTION_SECRET, ${key_source}, is not the key this database was encrypted with, so these pods stopped at start: $stopped. Stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match." \
      "Put the value ENCRYPTION_SECRET had when the data was written back in that file's source, such as your secret store: the file wins over the chart's encryptionSecret, and helm upgrade does not change it. Then restart OneUptime's pods, which read the file only as they start: ${restart}. ${guide}"
    return
  fi

  local file_too=""
  if [ "$key_file_known" = "no" ]; then
    file_too=" If extraEnv sets ENCRYPTION_SECRET_FILE, the pods read the key from that file instead: put the value back in the file's source, then restart them: ${restart}."
  fi
  add_finding "CRIT" "encryption-secret-mismatch" "encryption-secret" \
    "ENCRYPTION_SECRET is not the key this database was encrypted with, so these pods stopped at start: $stopped. Stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match." \
    "Set ENCRYPTION_SECRET back to the value it had when the data was written: the chart's encryptionSecret, the encryption-secret key of the ${RELEASE}-secrets Secret, or your secret store (externalSecrets.encryptionSecret). Then run helm upgrade.${file_too} ${guide}"
}

# Seconds since 1970 of a time as the API server writes it, in UTC
# ("2026-12-04T10:00:00Z", or with fractions of a second), in bash
# arithmetic alone: date reads such a time differently on GNU, macOS and
# BusyBox. Prints nothing for anything else.
iso_epoch() {
  local t="${1%%.*}"
  t="${t%Z}"
  case "$t" in
    [0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]) ;;
    *) return 0 ;;
  esac
  local y m d era yoe doy
  y=$((10#${t:0:4})); m=$((10#${t:5:2})); d=$((10#${t:8:2}))
  # Days from 1970-01-01 (Howard Hinnant's days_from_civil).
  if [ "$m" -le 2 ]; then
    y=$((y - 1))
  fi
  era=$((y / 400))
  yoe=$((y - era * 400))
  doy=$(( (153 * (m > 2 ? m - 3 : m + 9) + 2) / 5 + d - 1 ))
  echo $(( (era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468) * 86400 \
    + 10#${t:11:2} * 3600 + 10#${t:14:2} * 60 + 10#${t:17:2} ))
}

# How long a number of seconds is, for a person: "12 minutes", "3 hours".
span_words() {
  local s="$1"
  if [ "$s" -lt 120 ]; then
    echo "$s seconds"
  elif [ "$s" -lt 7200 ]; then
    echo "$((s / 60)) minutes"
  elif [ "$s" -lt 172800 ]; then
    echo "$((s / 3600)) hours"
  else
    echo "$((s / 86400)) days"
  fi
}

# The namespace's events, a line each and the latest first:
# E|kind|name|reason|time|message. read_events reads them once, for the
# checks that quote one; empty when Kubernetes does not let this kubeconfig
# list events.
POD_EVENTS=""

# The lines of read_events from kubectl's, with one time each: the events
# the scheduler writes have an eventTime and no lastTimestamp. A function of
# its own, as a case statement inside $(...) is not: bash 3.2 ends a $(...)
# at the ) of a case pattern.
event_lines() {
  local tag kind name reason last at message
  while IFS='|' read -r tag kind name reason last at message; do
    [ "$tag" = "E" ] || continue
    case "$last" in
      ""|null|"<nil>") last="$at" ;;
    esac
    last="${last%%.*}"
    printf 'E|%s|%s|%s|%sZ|%s\n' "$kind" "$name" "$reason" "${last%Z}" "$message"
  done
}

read_events() {
  local raw
  POD_EVENTS=""
  [ "$ACCESS_EVENTS" = "no" ] && return 0
  raw=$(kc get events \
    -o jsonpath='{range .items[*]}E|{.involvedObject.kind}|{.involvedObject.name}|{.reason}|{.lastTimestamp}|{.eventTime}|{.message}{"\n"}{end}' \
    2>/dev/null) || return 0
  POD_EVENTS=$(printf '%s\n' "$raw" | event_lines | sort -t '|' -k 5,5r)
}

# The message of the latest event about the $1 (a kind) named $2, with the
# reason $3 when given, and whose message holds $4 when given. Empty when
# there is none.
latest_event() {
  local prefix="E|$1|$2|" found
  if [ -n "${3:-}" ]; then
    prefix="$prefix$3|"
  fi
  found=$(printf '%s\n' "$POD_EVENTS" | grep -F -- "$prefix")
  if [ -n "${4:-}" ]; then
    found=$(printf '%s\n' "$found" | grep -F -- "$4")
  fi
  printf '%s\n' "$found" | head -n 1 | cut -d '|' -f 6- | cut -c 1-300
}

# Every pod in the namespace, a line each (P), then one per init container
# (I) and container (C), then its Ready condition (R). The namespace whole:
# the ClickHouse pods of a release installed before #12813 carry no appname
# label.
POD_SIGNALS_JSONPATH='{range .items[*]}P|{.metadata.name}|{.status.phase}|{.status.reason}|{.spec.nodeName}|{.metadata.deletionTimestamp}|{.status.message}{"\n"}{range .status.initContainerStatuses[*]}I|{.name}|{.restartCount}|{.state.waiting.reason}|{.state.terminated.reason}|{.lastState.terminated.reason}|{.lastState.terminated.finishedAt}|{.lastState.terminated.exitCode}|{.state.waiting.message}{"\n"}{end}{range .status.containerStatuses[*]}C|{.name}|{.restartCount}|{.state.waiting.reason}|{.state.terminated.reason}|{.lastState.terminated.reason}|{.lastState.terminated.finishedAt}|{.lastState.terminated.exitCode}|{.state.waiting.message}{"\n"}{end}{range .status.conditions[?(@.type=="Ready")]}R|{.status}|{.lastTransitionTime}{"\n"}{end}{end}'

# The nodes the namespace's pods run on, space-separated, as
# check_pod_signals found them.
POD_NODES=""

# A line of a log that reports an error, as npm run doctor finds one: one of
# these words, whole.
ERROR_WORDS='(^|[^[:alnum:]_])(error|fatal|exception|panic|failed|unhandled)([^[:alnum:]_]|$)'

# How many lines of a stopped container's log are shown under its finding.
CRASH_LOG_LINES=20

# Why a container stopped, printed under its finding as npm run doctor
# prints a restarting service's last lines: how its last run ended, the
# message it left, and the last lines of that run's log, its error lines
# first. The first error line, of the log or else of the message, is put in
# CRASH_LINE for the finding to quote. $1 = pod, $2 = container, $3 = I for
# an init container, $4 = the seconds since its last run ended, $5 = how
# it ended ("exit code 1").
CRASH_LINE=""

crash_cause() {
  local pod="$1" container="$2" statuses="containerStatuses" ended="" left log="" errors=""
  CRASH_LINE=""
  # --scheduled (#12820): what a container wrote stays out of the report.
  [ "$SCHEDULED" = 1 ] && return 0
  if [ "$3" = "I" ]; then
    statuses="initContainerStatuses"
  fi
  if [ -n "$4" ]; then
    ended=" $(span_words "$4") ago"
  fi
  if [ -n "$ended" ] || [ -n "$5" ]; then
    step "        Its last run ended$ended${5:+ with $5}."
  fi
  # What it wrote to its termination message file (or, with
  # FallbackToLogsOnError, its log's end): kept in the pod's status, it reads
  # without pods/log.
  left=$(kc get pod "$pod" \
    -o jsonpath="{.status.${statuses}[?(@.name==\"${container}\")].lastState.terminated.message}" \
    2>/dev/null | grep -v '^[[:space:]]*$' | tail -n 5 | cut -c 1-300)
  if [ -n "$left" ]; then
    step "        The message it left:"
    printf '%s\n' "$left" | sed 's/^/          /'
  fi
  if [ "$ACCESS_LOGS" = "no" ]; then
    step "        Its log was not read: Kubernetes does not let $WHO read pod logs in $NAMESPACE."
  elif ! log=$(kc logs "$pod" -c "$container" --previous --tail=200 2>"$KUBE_ERR_FILE"); then
    log=""
    if kube_refused; then
      ACCESS_LOGS=no
      refused_access "read pod logs" "get pods --subresource=log" "$LOGS_CHECKS" "$(kube_error)"
    else
      step "        Its log could not be read: $(kube_error)"
    fi
  fi
  log=$(printf '%s\n' "$log" | grep -v '^[[:space:]]*$')
  if [ -n "$log" ]; then
    # Its error lines, without the stack frames under them.
    errors=$(printf '%s\n' "$log" | grep -iE "$ERROR_WORDS" | grep -vE '^[[:space:]]+at ')
    step "        Its last lines, errors first (kubectl -n $NAMESPACE logs $pod -c $container --previous):"
    {
      printf '%s\n' "$errors" | head -n 5
      printf '%s\n' "$log" | tail -n "$CRASH_LOG_LINES"
    } | grep -v '^$' | awk '!seen[$0]++' | head -n "$CRASH_LOG_LINES" | cut -c 1-300 | sed 's/^/          /'
  fi
  if [ -z "$errors" ]; then
    errors=$(printf '%s\n' "$left" | grep -iE "$ERROR_WORDS")
  fi
  # A finding is one line, its fields split by |.
  CRASH_LINE=$(printf '%s\n' "$errors" | grep -v '^$' | head -n 1 | sed 's/^[[:space:]]*//' | tr '|' '/' | cut -c 1-300)
}

# What stops OneUptime's pods, container by container: a container or init
# container that cannot start (CrashLoopBackOff, an image it cannot pull, a
# Secret it cannot find), restarts, OOMKilled in the last day whatever the
# restart count, a pod Running but not Ready for over five minutes (with its
# readiness probe's last failure), evicted pods, and volumes that would not
# mount in the last hour.
check_pod_signals() {
  local signals now
  if ! signals=$(kc get pods -o jsonpath="$POD_SIGNALS_JSONPATH" 2>"$KUBE_ERR_FILE"); then
    could_not "pod-containers-unchecked" "pods" "read the pods' containers"
    return
  fi
  now=$(date -u +%s)
  POD_NODES=""

  local line tag pod="" phase reason node deleting message flagged=0 waiting_pods=" "
  local kind name restarts waiting terminated last_reason last_finished last_exit waiting_message
  local at since killed ready since_ready probe evicted="" n_evicted=0
  local how ended crashing recent times last_run
  while IFS= read -r line; do
    tag="${line%%|*}"
    case "$tag" in
      P)
        IFS='|' read -r tag pod phase reason node deleting message <<< "$line"
        flagged=0
        if [ "$phase" = "Failed" ] && [ "$reason" = "Evicted" ]; then
          n_evicted=$((n_evicted + 1))
          if [ "$n_evicted" -le 3 ]; then
            evicted="${evicted}${evicted:+; }$pod (${message:-evicted})"
          fi
        fi
        # Finished, failed or going away: nothing of it to fix.
        if [ "$phase" = "Succeeded" ] || [ "$phase" = "Failed" ] || [ -n "$deleting" ]; then
          pod=""
          continue
        fi
        if [ "$phase" = "Pending" ]; then
          waiting_pods="$waiting_pods$pod "
        fi
        if [ -n "$node" ]; then
          case " $POD_NODES " in
            *" $node "*) ;;
            *) POD_NODES="${POD_NODES:+$POD_NODES }$node" ;;
          esac
        fi
        ;;
      I|C)
        [ -n "$pod" ] || continue
        IFS='|' read -r tag name restarts waiting terminated last_reason last_finished last_exit waiting_message <<< "$line"
        kind="Container"
        if [ "$tag" = "I" ]; then
          kind="Init container"
          # An init container that failed holds the pod before it starts.
          case "$terminated" in
            ""|Completed) ;;
            *) [ -z "$waiting" ] && waiting="$terminated" ;;
          esac
        fi
        # How its last run ended ("exit code 137 (OOMKilled)"), and how many
        # seconds ago.
        how=""
        if [ -n "$last_exit" ]; then
          how="exit code $last_exit"
        fi
        case "$last_reason" in
          ""|Error) ;;
          *)
            if [ -n "$how" ]; then
              how="$how ($last_reason)"
            else
              how="$last_reason"
            fi
            ;;
        esac
        ended=""
        at=$(iso_epoch "$last_finished")
        if [ -n "$at" ]; then
          # A clock behind the API server's would make it negative.
          ended=$((now > at ? now - at : 0))
        fi
        times="${restarts:-0} times"
        if [ "${restarts:-0}" = 1 ]; then
          times="once"
        fi
        crashing=0
        case "$waiting" in
          CrashLoopBackOff|RunContainerError|Error|OOMKilled|ContainerCannotRun|StartError)
            flagged=1
            crashing=1
            # One killed for its memory gets the OOMKilled finding below.
            if [ "$last_reason" != "OOMKilled" ]; then
              crit "$pod: $kind $name is in $waiting"
              crash_cause "$pod" "$name" "$tag" "$ended" "$how"
              if [ "$tag" = "I" ]; then
                add_finding "CRIT" "init-container-crashing" "$pod" \
                  "$kind $name is in $waiting, so the pod never starts${how:+: its last run ended with $how}${CRASH_LINE:+. Its log says: $CRASH_LINE}" \
                  "Read why it stopped: kubectl -n $NAMESPACE logs $pod -c $name --previous. OneUptime's init containers wait for PostgreSQL, ClickHouse or Valkey: one that keeps failing has not reached them."
              else
                add_finding "CRIT" "container-crashing" "$pod" \
                  "$kind $name is in $waiting${how:+: its last run ended with $how}${CRASH_LINE:+. Its log says: $CRASH_LINE}" \
                  "Read why it stopped: kubectl -n $NAMESPACE logs $pod -c $name --previous, and kubectl -n $NAMESPACE describe pod $pod. It is usually a setting or Secret it needs, a migration that failed, or a database it cannot reach."
              fi
              continue
            fi
            ;;
          ErrImagePull|ImagePullBackOff|ErrImageNeverPull|InvalidImageName)
            flagged=1
            crit "$pod: $kind $name cannot pull its image ($waiting)"
            add_finding "CRIT" "image-pull-failing" "$pod" \
              "$kind $name cannot pull its image ($waiting)${waiting_message:+: $waiting_message}" \
              "Check the image it names: image.tag and image.registry in values.yaml (global.imageRegistry when you mirror images, as an air-gapped install does), and that its node may pull from that registry (imagePullSecrets for a private one). kubectl -n $NAMESPACE describe pod $pod shows the pull error."
            continue
            ;;
          CreateContainerConfigError|CreateContainerError|PreCreateHookError|PreStartHookError|PostStartHookError)
            flagged=1
            crit "$pod: $kind $name could not be created ($waiting)"
            add_finding "CRIT" "container-not-created" "$pod" \
              "$kind $name could not be created ($waiting)${waiting_message:+: $waiting_message}" \
              "The message names what it lacks, often a Secret or ConfigMap key: kubectl -n $NAMESPACE describe pod $pod shows it."
            continue
            ;;
        esac
        # OOMKilled in the last day, whatever the restart count, or earlier
        # with 5 restarts or more.
        since=""
        if [ "$last_reason" = "OOMKilled" ]; then
          at=$(iso_epoch "$last_finished")
          if [ -n "$at" ]; then
            since=$((now - at))
          fi
          if { [ -n "$since" ] && [ "$since" -le 86400 ]; } || [ "${restarts:-0}" -ge 5 ] || [ "$crashing" = 1 ]; then
            killed=""
            if [ -n "$since" ]; then
              killed=", killed $(span_words "$since") ago"
            fi
            crit "$pod: OOMKilled ($kind $name${killed}, restarted $times)"
            add_finding "CRIT" "container-oom-killed" "$pod" \
              "OOMKilled — container memory limit too low ($kind $name${killed}, restarted ${restarts:-0}x)" \
              "Raise the container's memory limit in values.yaml for this component and run 'helm upgrade'. For clickhouse/postgresql/valkey, also raise the JVM/buffer-cache settings if applicable."
            continue
          fi
        fi
        # Restarted often, or in the last hour: then why it stopped, too.
        recent=""
        if [ "${restarts:-0}" -ge 1 ] && [ -n "$ended" ] && [ "$ended" -le 3600 ]; then
          recent=$(span_words "$ended")
        fi
        if [ "${restarts:-0}" -ge 5 ] || [ -n "$recent" ]; then
          last_run=""
          if [ -n "$recent" ]; then
            last_run="; it last stopped $recent ago${how:+ with $how}"
          fi
          warn "$pod: $kind $name restarted $times (last: ${last_reason:-unknown})"
          CRASH_LINE=""
          if [ -n "$recent" ]; then
            crash_cause "$pod" "$name" "$tag" "$ended" "$how"
          fi
          add_finding "WARN" "container-restarting" "$pod" \
            "$kind $name restarted $times (last reason: ${last_reason:-unknown})$last_run${CRASH_LINE:+. Its log says: $CRASH_LINE}" \
            "Check 'kubectl -n $NAMESPACE logs $pod -c $name --previous' and 'kubectl -n $NAMESPACE describe pod $pod' for the termination cause."
        fi
        ;;
      R)
        [ -n "$pod" ] && [ "$phase" = "Running" ] && [ "$flagged" = 0 ] || continue
        IFS='|' read -r tag ready since_ready <<< "$line"
        [ "$ready" = "False" ] || continue
        at=$(iso_epoch "$since_ready")
        [ -n "$at" ] && [ $((now - at)) -gt 300 ] || continue
        since=$(span_words $((now - at)))
        probe=$(latest_event Pod "$pod" Unhealthy "Readiness probe")
        if [ -z "$probe" ]; then
          if [ "$ACCESS_EVENTS" = "no" ]; then
            probe="its readiness probe's failures are in its events, which Kubernetes does not let $WHO list"
          else
            probe="no event says why: kubectl -n $NAMESPACE describe pod $pod shows its readiness probe"
          fi
        fi
        crit "$pod is Running but not Ready for $since: $probe"
        add_finding "CRIT" "pod-not-ready" "$pod" \
          "Running but not Ready for $since: $probe" \
          "It gets no traffic until its readiness probe passes. Its log says why: kubectl -n $NAMESPACE logs $pod. OneUptime's pods are not ready until PostgreSQL answers them as they start, and later while PostgreSQL cannot be reached. They do not wait for ClickHouse or Valkey: when one of those does not answer, the log and OneUptime Health name it."
        ;;
    esac
  done <<< "$signals"

  if [ "$n_evicted" -gt 0 ]; then
    local were="pods were" nodes="their nodes"
    if [ "$n_evicted" -eq 1 ]; then
      were="pod was"
      nodes="its node"
    elif [ "$n_evicted" -gt 3 ]; then
      evicted="$evicted; and $((n_evicted - 3)) more"
    fi
    warn "$n_evicted $were evicted"
    add_finding "WARN" "pods-evicted" "pods" \
      "$n_evicted $were evicted from $nodes: $evicted" \
      "Kubernetes evicts pods when a node runs short of memory or disk: give OneUptime's components memory requests near what they use (resources.requests in values.yaml), or add nodes. Evicted pods stay listed until deleted: kubectl -n $NAMESPACE delete pod --field-selector=status.phase=Failed"
  fi

  # Volumes that would not mount or attach in the last hour: critical while
  # the pod still waits for them.
  local seen="|" event_reason event_time event_message severity
  while IFS='|' read -r tag kind name event_reason event_time event_message; do
    [ "$tag" = "E" ] && [ "$kind" = "Pod" ] || continue
    case "$event_reason" in
      FailedMount|FailedAttachVolume) ;;
      *) continue ;;
    esac
    case "$seen" in
      *"|$name/$event_reason|"*) continue ;;
    esac
    seen="$seen$name/$event_reason|"
    at=$(iso_epoch "$event_time")
    [ -n "$at" ] && [ $((now - at)) -le 3600 ] || continue
    severity="WARN"
    case "$waiting_pods" in
      *" $name "*) severity="CRIT" ;;
    esac
    warn "$name: $event_reason: $event_message"
    add_finding "$severity" "volume-mount-failing" "$name" \
      "$event_reason $(span_words $((now - at))) ago: $(printf '%s' "$event_message" | cut -c 1-300)" \
      "kubectl -n $NAMESPACE describe pod $name names the volume, and kubectl -n $NAMESPACE describe pvc its claim. A volume still attached to a node that went away, or a storage driver in trouble, are the usual causes."
  done <<< "$POD_EVENTS"
}

# The conditions of the nodes OneUptime's pods run on: NotReady is critical,
# memory, disk or process ID pressure a warning. Nodes are the cluster's, so
# a kubeconfig of one namespace usually may not read them; that is said, not
# counted as a check that could not run.
check_node_conditions() {
  [ -n "$POD_NODES" ] || return 0
  local conditions
  if ! conditions=$(kube get nodes \
      -o jsonpath='{range .items[*]}{.metadata.name}{range .status.conditions[*]}|{.type}={.status}{end}{"\n"}{end}' \
      2>"$KUBE_ERR_FILE"); then
    info "The nodes' conditions were not read: $(kube_error)"
    return 0
  fi
  local line node all ready condition
  while IFS= read -r line; do
    node="${line%%|*}"
    case " $POD_NODES " in
      *" $node "*) ;;
      *) continue ;;
    esac
    all="|${line#*|}|"
    case "$all" in
      *"|Ready=True|"*) ;;
      *)
        ready=$(printf '%s' "$all" | sed -n 's/.*|Ready=\([^|]*\)|.*/\1/p')
        crit "Node $node is NotReady (Ready=${ready:-missing})"
        add_finding "CRIT" "node-not-ready" "node/$node" \
          "Node $node, which runs OneUptime's pods, is NotReady (Ready=${ready:-missing})" \
          "kubectl describe node $node says why: its kubelet stopped, its network, or its own memory or disk. Its pods are moved after about five minutes; until then they cannot be reached."
        ;;
    esac
    for condition in MemoryPressure DiskPressure PIDPressure; do
      case "$all" in
        *"|$condition=True|"*) ;;
        *) continue ;;
      esac
      warn "Node $node has $condition"
      case "$condition" in
        MemoryPressure)
          add_finding "WARN" "node-memory-pressure" "node/$node" \
            "Node $node, which runs OneUptime's pods, has MemoryPressure: it evicts pods to free memory" \
            "Give OneUptime's components memory requests near what they use (resources.requests in values.yaml), move the databases to nodes of their own, or add nodes."
          ;;
        DiskPressure)
          add_finding "WARN" "node-disk-pressure" "node/$node" \
            "Node $node, which runs OneUptime's pods, has DiskPressure: it evicts pods and removes images to free its disk" \
            "Free space on the node's own disk (images, container logs, emptyDir volumes: kubectl describe node $node), or give it a larger one. Volumes of PersistentVolumeClaims are not on it."
          ;;
        PIDPressure)
          add_finding "WARN" "node-pid-pressure" "node/$node" \
            "Node $node, which runs OneUptime's pods, has PIDPressure: it is short of process IDs" \
            "kubectl describe node $node; find the pod that starts processes without end, or raise the node's pid limit."
          ;;
      esac
    done
  done <<< "$conditions"
}

# ---------------------------------------------------------------------------
# 1b. Upgrade rollout
#
# With the chart's default migrate.hook: false, helm upgrade returns at once:
# the migrate Job applies the release's migrations in the background, and
# each new pod waits for them, unready, while the old pods keep serving
# (SchemaMigrationWait). When a migration fails, or runs on, the cluster
# keeps running the old release and nothing above says so (#12807): the
# Job's pods have stopped (Error, not waiting), and the new pods are Running
# and not Ready. These read the newest migrate Job, and each of OneUptime's
# Deployments whose rollout has stalled, with the images of its old and new
# ReplicaSets and what a new pod says it waits for.
# ---------------------------------------------------------------------------

# How many lines of the migrate Job's log are shown under its finding.
MIGRATE_LOG_LINES=30
# A migrate Job running longer than this many seconds is a warning.
MIGRATE_SLOW_AFTER=900
# New pods not Ready for longer than this many seconds stall their rollout.
ROLLOUT_STALLED_AFTER=300
# OneUptime's Deployments rolling out, as check_deployment_rollouts found
# them, one name a line: their old and new pods run different images until
# the rollout ends, which this section says, so the images check leaves
# their pods to it. Empty when none is, or they could not be read.
ROLLING_OUT_DEPLOYMENTS=""

# The newest migrate Job, as check_migrate_job found it: its name, and
# Failed, Running or Complete. Empty when there is none, or it could not be
# read.
MIGRATE_JOB_NAME=""
MIGRATE_JOB_STATE=""

# From the log migrate_job_log read: the line that says why the Job failed,
# and its last line.
MIGRATE_JOB_LINE=""
MIGRATE_JOB_LAST=""

# From the same log: "yes" when the Job refused the upgrade as it skips a
# major version (#12864), and the major versions its refusal says to take
# in turn ("v16 -> v17 -> v18"), when it says them. Run again, the same
# upgrade is refused again.
MIGRATE_JOB_REFUSED=""
MIGRATE_JOB_MAJOR_STEPS=""

# How the migrate Job's refusal of such an upgrade starts
# (packages/Common/Server/Utils/Database/MigratedVersion.ts).
MAJOR_SKIP_REFUSAL_WORDS='Refusing to skip multiple major versions'

# What OneUptime's pods log while they wait for the migrations of their
# release (SchemaMigrationWait, ClickhouseSchemaSyncWait), and when they give
# up waiting.
SCHEMA_WAIT_WORDS='Waiting for the database schema to be created|Waiting for [0-9]+ schema migration|Still waiting, after [0-9]+ s, for|Gave up after [0-9]+ s waiting for|Waiting for the migrate Job to sync'

# A log line as a finding quotes it: without its level or the spaces around
# it, 300 characters at most, and with | made /, which splits a finding's
# fields.
log_message() {
  sed -E -e 's/^(TRACE|DEBUG|INFO|WARN|ERROR|FATAL) //' -e 's/^[[:space:]]+//' | tr '|' '/' | cut -c 1-300 | sed -E 's/[[:space:]]+$//'
}

# The chart version that goes with an image of OneUptime: its tag, as a
# release publishes both (oneuptime/app:18.5.0, or enterprise-18.5.0), or
# "<chart version>" for a tag that names none, such as release.
chart_version_of() {
  local tag="${1##*/}"
  tag="${tag%%@*}"
  case "$tag" in
    *:*) tag="${tag##*:}" ;;
    *) tag="" ;;
  esac
  tag="${tag#enterprise-}"
  tag="${tag#v}"
  if printf '%s\n' "$tag" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$'; then
    printf '%s' "$tag"
  else
    printf '%s' "<chart version>"
  fi
}

# The commands that run the migrate Job again, as OneUptime Health gives
# them (#12889): restarting a pod runs no migration. $1 = an image of the
# release whose migrations they are, $2 = the Job to delete first, or every
# migrate Job of the release when empty.
migrate_rerun_words() {
  local jobs="job ${2:-}"
  if [ -z "${2:-}" ]; then
    jobs="job -l app=${RELEASE}-migrate"
  fi
  printf '%s' "$(kubectl_words) -n $NAMESPACE delete $jobs, then helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $(chart_version_of "${1:-}") --reset-then-reuse-values${KUBE_CONTEXT:+ --kube-context $KUBE_CONTEXT}. Under Argo CD, delete the Job and sync."
}

# What to do about an upgrade the migrate Job refused as it skips a major
# version (#12864), as OneUptime Health says it (#13116): the same upgrade
# is refused again, so the major versions are taken in turn, each with the
# latest chart of its own. $1 = the major versions the Job's log names, or
# empty.
major_steps_words() {
  printf '%s' "Upgrade one major version at a time${1:+ ($1)}, with the latest chart of each in turn: helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version <chart version> --reset-then-reuse-values${KUBE_CONTEXT:+ --kube-context $KUBE_CONTEXT}, and let its migrate Job finish before the next. Under Argo CD, set the chart version and sync, one major version at a time. To skip one anyway, with a backup you have checked, set migrate.allowMajorSkip: true for that upgrade."
}

check_rollout() {
  section "Upgrade rollout"
  check_migrate_job
  check_deployment_rollouts
}

# The last lines of the log of the newest pod of migrate Job $1 - of its
# pods in phase $2, when given - printed under its finding. The line that
# says why it failed, the last of its error lines that is more than a
# heading ("Migrate failed:"), goes in MIGRATE_JOB_LINE, and its last line
# in MIGRATE_JOB_LAST. A refusal to skip a major version sets
# MIGRATE_JOB_REFUSED and MIGRATE_JOB_MAJOR_STEPS.
migrate_job_log() {
  local job="$1" phase="${2:-}" pods pod log refusal
  MIGRATE_JOB_LINE=""
  MIGRATE_JOB_LAST=""
  MIGRATE_JOB_REFUSED=""
  MIGRATE_JOB_MAJOR_STEPS=""
  pods=$(kc get pods -l "job-name=$job" \
    -o jsonpath='{range .items[*]}{.metadata.creationTimestamp}|{.metadata.name}|{.status.phase}{"\n"}{end}' \
    2>/dev/null)
  if [ -n "$phase" ]; then
    pods=$(printf '%s\n' "$pods" | grep -F -- "|$phase")
  fi
  pod=$(printf '%s\n' "$pods" | grep -v '^$' | sort -r | head -n 1 | cut -d '|' -f 2)
  if [ -z "$pod" ]; then
    step "        Its pods are gone, and their log with them. OneUptime Health > Migrations keeps the error of a migration that failed."
    return 0
  fi
  if [ "$ACCESS_LOGS" = "no" ]; then
    step "        Its log was not read: Kubernetes does not let $WHO read pod logs in $NAMESPACE."
    return 0
  fi
  if ! log=$(kc logs "$pod" --tail="$MIGRATE_LOG_LINES" 2>"$KUBE_ERR_FILE"); then
    if kube_refused; then
      ACCESS_LOGS=no
      refused_access "read pod logs" "get pods --subresource=log" "$LOGS_CHECKS" "$(kube_error)"
    else
      step "        Its log could not be read: $(kube_error)"
    fi
    return 0
  fi
  log=$(printf '%s\n' "$log" | grep -v '^[[:space:]]*$')
  [ -n "$log" ] || return 0
  step "        The last lines of its log ($(kubectl_words) -n $NAMESPACE logs $pod):"
  printf '%s\n' "$log" | cut -c 1-300 | sed 's/^/          /'
  # Its error lines, without the stack frames under them or a heading.
  MIGRATE_JOB_LINE=$(printf '%s\n' "$log" | strip_log_prefix | grep -iE "$ERROR_WORDS" \
    | grep -vE '^[[:space:]]+at |:[[:space:]]*$' | tail -n 1 | log_message)
  MIGRATE_JOB_LAST=$(printf '%s\n' "$log" | strip_log_prefix | tail -n 1 | log_message)
  refusal=$(printf '%s\n' "$log" | grep -F -- "$MAJOR_SKIP_REFUSAL_WORDS" | tail -n 1)
  if [ -n "$refusal" ]; then
    MIGRATE_JOB_REFUSED="yes"
    MIGRATE_JOB_MAJOR_STEPS=$(printf '%s\n' "$refusal" | sed -n -E 's/.*one major version at a time \((v[0-9]+( -> v[0-9]+)+)\).*/\1/p' | head -n 1)
  fi
}

# The newest migrate Job (app=<release>-migrate), which applies the
# migrations of the release it came with: failed is critical, with the last
# lines of its newest pod's log and what to do; running for over 15
# minutes, or again after a pod of it failed, a warning.
check_migrate_job() {
  local jobs newest
  MIGRATE_JOB_NAME=""
  MIGRATE_JOB_STATE=""
  MIGRATE_JOB_REFUSED=""
  MIGRATE_JOB_MAJOR_STEPS=""
  if ! jobs=$(kc get jobs -l "app=${RELEASE}-migrate" \
      -o jsonpath='{range .items[*]}{.metadata.creationTimestamp}|{.metadata.name}|{.status.startTime}|{.status.completionTime}|{.status.failed}|{.metadata.annotations.helm\.sh/hook}|{.spec.template.spec.containers[0].image}|{range .status.conditions[?(@.status=="True")]}{.type}={.reason};{end}{"\n"}{end}' \
      2>"$KUBE_ERR_FILE"); then
    if kube_refused; then
      refused_access "list Jobs" "list jobs.batch" "whether the migrate Job of an upgrade failed or runs on" "$(kube_error)"
    else
      could_not "migrate-jobs-unchecked" "migrate" "list the migrate Jobs"
    fi
    return
  fi
  # The API server's times sort as text.
  newest=$(printf '%s\n' "$jobs" | grep -v '^$' | sort -r | head -n 1)
  if [ -z "$newest" ]; then
    info "No migrate Job: Kubernetes deletes it a day after it finishes (migrate.ttlSecondsAfterFinished)."
    return
  fi

  local created job started completed failed hook image conditions now at ran="" reason="" tries retried
  IFS='|' read -r created job started completed failed hook image conditions <<< "$newest"
  MIGRATE_JOB_NAME="$job"
  now=$(date -u +%s)
  at=$(iso_epoch "$started")
  if [ -n "$at" ]; then
    ran=$((now > at ? now - at : 0))
  fi
  failed="${failed:-0}"
  tries="$failed times"
  if [ "$failed" = 1 ]; then
    tries="once"
  fi
  retried=""
  if [ "$failed" -gt 0 ]; then
    retried=", and its pods failed $tries"
  fi

  # FailureTarget comes before Failed, while the Job's last pods stop.
  case ";$conditions" in
    *";Failed="*|*";FailureTarget="*)
      MIGRATE_JOB_STATE="Failed"
      reason=$(printf '%s\n' ";$conditions" | sed -n -e 's/.*;Failed=\([^;]*\);.*/\1/p' -e 's/.*;FailureTarget=\([^;]*\);.*/\1/p' | head -n 1)
      crit "The migrate Job $job failed${reason:+ ($reason)}: the upgrade stopped at its migrations"
      migrate_job_log "$job"
      # A refusal to skip a major version is kept as well (#13116); an
      # error the Job could not write to PostgreSQL is in its log alone.
      local fix="Fix what the error names: its log, above, says it, and OneUptime Health > Migrations keeps it once Kubernetes deletes the Job, unless the Job could not reach PostgreSQL."
      if [ "$reason" = "DeadlineExceeded" ]; then
        fix="It ran longer than migrate.activeDeadlineSeconds lets it: raise that, or take it out of your values."
      fi
      # A Helm hook (migrate.hook: true) fails helm upgrade before the new
      # release's pods roll out; otherwise they wait for it.
      local stopped="so the upgrade stopped: the new release's pods wait for its migrations while the old ones keep serving"
      if [ -n "$hook" ]; then
        stopped="so helm stopped the upgrade at its migrations (a $hook hook, migrate.hook: true), before the new release's pods rolled out"
      fi
      # Refused as it skips a major version (#12864): run again, the same
      # upgrade is refused again, so its fix takes the major versions in turn.
      local action
      action="$fix Then run the migrate Job again (restarting pods does not): $(migrate_rerun_words "$image" "$job")"
      if [ -n "$MIGRATE_JOB_REFUSED" ]; then
        action="It refused the upgrade before it migrated anything, as it skips a major version, and refuses it again each time it runs. $(major_steps_words "$MIGRATE_JOB_MAJOR_STEPS")"
      fi
      add_finding "CRIT" "migrate-job-failed" "job/$job" \
        "The migrate Job $job failed${reason:+ ($reason)}, $stopped${MIGRATE_JOB_LINE:+. Its log says: $MIGRATE_JOB_LINE}" \
        "$action"
      ;;
    *";Complete="*)
      MIGRATE_JOB_STATE="Complete"
      at=$(iso_epoch "$completed")
      if [ -n "$at" ]; then
        ok "The migrate Job $job applied its release's migrations $(span_words $((now > at ? now - at : 0))) ago"
      else
        ok "The migrate Job $job applied its release's migrations"
      fi
      ;;
    *)
      MIGRATE_JOB_STATE="Running"
      if [ -n "$ran" ] && [ "$ran" -gt "$MIGRATE_SLOW_AFTER" ]; then
        warn "The migrate Job $job has run for $(span_words "$ran")"
        migrate_job_log "$job"
        add_finding "WARN" "migrate-job-slow" "job/$job" \
          "The migrate Job $job has run for $(span_words "$ran")$retried: until it is done, the new release's pods wait for its migrations while the old ones keep serving${MIGRATE_JOB_LAST:+. The last line of its log: $MIGRATE_JOB_LAST}" \
          "Follow it: $(kubectl_words) -n $NAMESPACE logs -f job/$job. A data migration of a large table can take this long; a log that has not moved for a while points at a lock or at a database that does not answer (see the PostgreSQL and ClickHouse checks below)."
      elif [ "$failed" -gt 0 ]; then
        warn "A pod of the migrate Job $job failed ($tries), and the Job tries again"
        migrate_job_log "$job" "Failed"
        local action
        action="Each try runs the migrations that are left, up to migrate.backoffLimit tries. An error that comes back the same way each time will not go away by itself: fix what it names, then run the migrate Job again: $(migrate_rerun_words "$image" "$job")"
        if [ -n "$MIGRATE_JOB_REFUSED" ]; then
          action="It refuses the upgrade before it migrates anything, as it skips a major version, and each of its tries, up to migrate.backoffLimit, refuses it again. $(major_steps_words "$MIGRATE_JOB_MAJOR_STEPS")"
        fi
        add_finding "WARN" "migrate-job-retrying" "job/$job" \
          "The migrate Job $job is trying its migrations again: its pods failed $tries${MIGRATE_JOB_LINE:+. Its log says: $MIGRATE_JOB_LINE}" \
          "$action"
      else
        if [ -n "$ran" ]; then
          info "The migrate Job $job has run for $(span_words "$ran"): the new release's pods wait for its migrations."
        else
          info "The migrate Job $job is running: the new release's pods wait for its migrations."
        fi
      fi
      ;;
  esac
}

# What new pod $1 last said it waits for, from its log or, when it has
# restarted since, from its previous one. Empty when it said nothing of
# the sort.
rollout_wait_line() {
  local pod="$1" said
  said=$(kc logs "$pod" --tail=200 2>/dev/null | strip_log_prefix | grep -E "$SCHEMA_WAIT_WORDS" | tail -n 1)
  if [ -z "$said" ]; then
    said=$(kc logs "$pod" --previous --tail=200 2>/dev/null | strip_log_prefix | grep -E "$SCHEMA_WAIT_WORDS" | tail -n 1)
  fi
  [ -n "$said" ] || return 0
  printf '%s\n' "$said" | log_message
}

# OneUptime's Deployments whose rollout has stalled: pods of a new
# ReplicaSet not Ready for over five minutes, or past the Deployment's
# progress deadline, while it still has pods of an older one. Critical, or
# a warning while the migrate Job they wait for runs. Each names the images
# of its new and old ReplicaSets and, from a new pod's log, what it waits
# for.
check_deployment_rollouts() {
  local deployments
  if ! deployments=$(kc get deployments -l appname=oneuptime \
      -o jsonpath='{range .items[*]}{.metadata.name}|{.spec.replicas}|{.status.replicas}|{.status.updatedReplicas}|{.status.availableReplicas}|{.metadata.annotations.deployment\.kubernetes\.io/revision}|{range .status.conditions[?(@.type=="Progressing")]}{.reason}{end}{"\n"}{end}' \
      2>"$KUBE_ERR_FILE"); then
    if kube_refused; then
      refused_access "list Deployments" "list deployments.apps" "whether an upgrade's rollout has stalled" "$(kube_error)"
    else
      could_not "deployments-unchecked" "rollout" "list the Deployments"
    fi
    return
  fi
  if [ -z "$deployments" ]; then
    info "No Deployment of OneUptime (appname=oneuptime) was found."
    return
  fi

  # Those that roll out: fewer pods updated than they want, or pods of an
  # older ReplicaSet left.
  local name want have updated available revision progressing rolling=""
  while IFS='|' read -r name want have updated available revision progressing; do
    [ -n "$name" ] || continue
    want="${want:-0}"; have="${have:-0}"; updated="${updated:-0}"
    [ "$want" -gt 0 ] || continue
    if [ "$updated" -lt "$want" ] || [ "$have" -gt "$updated" ]; then
      rolling="${rolling}${name}|${want}|${updated}|${available:-0}|${revision}|${progressing}
"
      ROLLING_OUT_DEPLOYMENTS="${ROLLING_OUT_DEPLOYMENTS}${name}
"
    fi
  done <<< "$deployments"
  if [ -z "$rolling" ]; then
    ok "OneUptime's Deployments have rolled out: no pod of an older ReplicaSet is left"
    return
  fi

  local sets pods
  if ! sets=$(kc get replicasets -l appname=oneuptime \
      -o jsonpath='{range .items[*]}{range .metadata.ownerReferences[?(@.kind=="Deployment")]}{.name}{end}|{.metadata.name}|{.metadata.annotations.deployment\.kubernetes\.io/revision}|{.status.replicas}|{.status.readyReplicas}|{.spec.template.spec.containers[0].image}{"\n"}{end}' \
      2>"$KUBE_ERR_FILE"); then
    if kube_refused; then
      refused_access "list ReplicaSets" "list replicasets.apps" "whether an upgrade's rollout has stalled" "$(kube_error)"
    else
      could_not "replicasets-unchecked" "rollout" "list the ReplicaSets"
    fi
    return
  fi
  pods=$(kc get pods -l appname=oneuptime \
    -o jsonpath='{range .items[*]}{range .metadata.ownerReferences[?(@.kind=="ReplicaSet")]}{.name}{end}|{.metadata.name}|{.metadata.creationTimestamp}|{.metadata.deletionTimestamp}|{range .status.conditions[?(@.type=="Ready")]}{.status}={.lastTransitionTime}{end}{"\n"}{end}' \
    2>/dev/null)

  local now owner set set_revision set_replicas set_ready set_image
  local new_set new_image new_ready old_sets old_images old_ready
  local pod created deleting ready_at at since stalled_for stalled_pod
  local what old older wait_line severity action
  now=$(date -u +%s)
  while IFS='|' read -r name want updated available revision progressing; do
    [ -n "$name" ] || continue
    # Its ReplicaSets: the new one has the Deployment's revision; the older
    # ones with pods left are those it rolls out from.
    new_set=""; new_image=""; new_ready=0; old_sets=""; old_images=""; old_ready=0
    while IFS='|' read -r owner set set_revision set_replicas set_ready set_image; do
      [ "$owner" = "$name" ] || continue
      if [ -n "$revision" ] && [ "$set_revision" = "$revision" ]; then
        new_set="$set"
        new_image="$set_image"
        new_ready="${set_ready:-0}"
      elif [ "${set_replicas:-0}" -gt 0 ]; then
        old_sets="${old_sets:+$old_sets, }$set"
        case ", $old_images, " in
          *", $set_image, "*) ;;
          *) old_images="${old_images:+$old_images, }$set_image" ;;
        esac
        old_ready=$((old_ready + ${set_ready:-0}))
      fi
    done <<< "$sets"

    # How long its new pods have not been Ready: the longest of them, from
    # their Ready condition, or when they were made, for one that has none.
    stalled_for=0; stalled_pod=""
    if [ -n "$new_set" ]; then
      while IFS='|' read -r owner pod created deleting ready_at; do
        [ "$owner" = "$new_set" ] && [ -z "$deleting" ] || continue
        case "$ready_at" in
          True=*) continue ;;
          False=*) at=$(iso_epoch "${ready_at#False=}") ;;
          *) at=$(iso_epoch "$created") ;;
        esac
        [ -n "$at" ] || continue
        since=$((now > at ? now - at : 0))
        if [ "$since" -gt "$stalled_for" ]; then
          stalled_for="$since"
          stalled_pod="$pod"
        fi
      done <<< "$pods"
    fi

    if [ "$stalled_for" -le "$ROLLOUT_STALLED_AFTER" ] && [ "$progressing" != "ProgressDeadlineExceeded" ]; then
      info "$name is rolling out${new_image:+ to $new_image}: $updated of $want pods updated, $available available."
      continue
    fi

    what="The rollout of $name${new_image:+ to $new_image} has stalled"
    if [ -n "$stalled_pod" ]; then
      what="$what: the pods of its new ReplicaSet $new_set have not been Ready for $(span_words "$stalled_for")"
    else
      what="$what past its progress deadline: $updated of $want pods updated, $new_ready of them ready"
    fi
    old=""
    if [ -n "$old_sets" ]; then
      older="the older ReplicaSet $old_sets ($old_images)"
      case "$old_sets" in
        *", "*) older="the older ReplicaSets $old_sets ($old_images)" ;;
      esac
      if [ "$old_ready" -eq 1 ]; then
        old=", while 1 pod of $older keeps serving"
      elif [ "$old_ready" -gt 1 ]; then
        old=", while $old_ready pods of $older keep serving"
      else
        old=", and no pod of $older is ready either"
      fi
    fi
    wait_line=""
    if [ -n "$stalled_pod" ] && [ "$ACCESS_LOGS" != "no" ]; then
      wait_line=$(rollout_wait_line "$stalled_pod")
    fi

    severity="CRIT"
    if [ -n "$MIGRATE_JOB_REFUSED" ]; then
      # Whether it failed or tries again, it refuses the same upgrade (#12864).
      action="The migrate Job $MIGRATE_JOB_NAME refused this upgrade, as it skips a major version, so the migrations these pods wait for never run: take the major versions in turn, as its finding says."
    elif [ "$MIGRATE_JOB_STATE" = "Running" ]; then
      severity="WARN"
      action="The new pods start once the migrate Job $MIGRATE_JOB_NAME has applied the migrations they wait for, and the old ones serve until then. Follow it: $(kubectl_words) -n $NAMESPACE logs -f job/$MIGRATE_JOB_NAME"
    elif [ "$MIGRATE_JOB_STATE" = "Failed" ]; then
      action="The migrate Job $MIGRATE_JOB_NAME failed (its finding says why): fix what its error names, then run it again as that finding says. The new pods start once the migrations they wait for are applied."
    elif [ -n "$wait_line" ]; then
      action="The new pods wait for migrations, and no migrate Job is running to apply them. See OneUptime Health > Migrations for a migration that failed, then run the migrate Job again (restarting pods does not): $(migrate_rerun_words "$new_image") If it says the migrate Job refused the upgrade as it skips a major version, take the major versions in turn instead: the same upgrade is refused again."
    else
      if [ -n "$stalled_pod" ]; then
        action="Read why the new pods are not ready: $(kubectl_words) -n $NAMESPACE describe pod $stalled_pod, and its log."
      elif [ -n "$new_set" ]; then
        action="Read why the new pods are not ready: $(kubectl_words) -n $NAMESPACE describe replicaset $new_set shows the events of its pods, or why it could not make them."
      else
        action="Read why the new pods are not ready: $(kubectl_words) -n $NAMESPACE describe deployment $name shows its ReplicaSets and their events."
      fi
      if [ "$old_ready" -gt 0 ]; then
        action="$action The old pods serve until they are."
      fi
    fi
    if [ "$severity" = "WARN" ]; then
      warn "$what$old"
    else
      crit "$what$old"
    fi
    [ -n "$wait_line" ] && step "        $stalled_pod says: $wait_line"
    add_finding "$severity" "rollout-stalled" "deployment/$name" \
      "$what$old${wait_line:+. A new pod says: $wait_line}" \
      "$action"
  done <<< "$rolling"
}

# ---------------------------------------------------------------------------
# 1c. Images
# ---------------------------------------------------------------------------

# Each pod, then each of its containers with the image it was given and the
# one it runs, by digest: "P|<pod>|<phase>|<deletionTimestamp>|<the
# ReplicaSet it belongs to>|<the Job it belongs to>", then
# "C|<container>|<image>|<imageID>".
POD_IMAGES_JSONPATH='{range .items[*]}P|{.metadata.name}|{.status.phase}|{.metadata.deletionTimestamp}|{range .metadata.ownerReferences[?(@.kind=="ReplicaSet")]}{.name}{end}|{range .metadata.ownerReferences[?(@.kind=="Job")]}{.name}{end}{"\n"}{range .status.containerStatuses[*]}C|{.name}|{.image}|{.imageID}{"\n"}{end}{end}'

# How many pods a finding names for one image, before "and N more".
IMAGE_PODS_NAMED=5

# The image each of OneUptime's running pods runs, by digest, and a warning
# when the pods of one of OneUptime's images (app, probe, runner, nginx) do
# not all run one build of it (#12822). A rollout that did not finish leaves
# old pods beside new ones, and a moving tag (image.tag: release, with
# pullPolicy: Always) is pulled again whenever a pod restarts: either way
# pods run different releases side by side, and old code meets a database
# the new one migrated. The datastores' images are others'.
check_images() {
  section "Images"
  local listed
  if ! listed=$(kc get pods -l appname=oneuptime -o jsonpath="$POD_IMAGES_JSONPATH" 2>"$KUBE_ERR_FILE"); then
    could_not "images-unchecked" "images" "read the images OneUptime's pods run"
    return
  fi

  local line tag pod="" phase deleting owner job deployment name image image_id repo digest rows=""
  local rolling_out=""
  while IFS= read -r line; do
    tag="${line%%|*}"
    case "$tag" in
      P)
        IFS='|' read -r tag pod phase deleting owner job <<< "$line"
        # A pod going away, or not started yet, has nothing to compare; nor
        # has a Job's, the migrate Job's say, which runs the release being
        # upgraded to before the Deployments move to it.
        if [ "$phase" != "Running" ] || [ -n "$deleting" ] || [ -n "$job" ]; then
          pod=""
        fi
        # A pod of a Deployment rolling out: the rollout above names its old
        # and new images, and says whether it has stalled.
        if [ -n "$pod" ] && [ -n "$owner" ] && [ -n "$ROLLING_OUT_DEPLOYMENTS" ]; then
          deployment="${owner%-*}"
          if printf '%s' "$ROLLING_OUT_DEPLOYMENTS" | grep -Fxq -- "$deployment"; then
            case ", $rolling_out, " in
              *", $deployment, "*) ;;
              *) rolling_out="${rolling_out:+$rolling_out, }$deployment" ;;
            esac
            pod=""
          fi
        fi
        ;;
      C)
        [ -n "$pod" ] || continue
        IFS='|' read -r tag name image image_id <<< "$line"
        [ -n "$image_id" ] || continue
        # Its repository: the image without its digest, then its tag.
        repo="${image%%@*}"
        case "${repo##*/}" in
          *:*) repo="${repo%:*}" ;;
        esac
        case "$repo" in
          oneuptime/*|*/oneuptime/*) ;;
          *) continue ;;
        esac
        digest="${image_id##*@}"
        digest="${digest#docker://}"
        rows="${rows}${repo}|${digest}|${pod}|${image}
"
        ;;
    esac
  done <<EOF
$listed
EOF

  if [ -n "$rolling_out" ]; then
    info "The pods of $rolling_out, which roll out, are left to Upgrade rollout above: its old and new pods run different images until it ends."
  fi
  if [ -z "$rows" ]; then
    [ -n "$rolling_out" ] || info "No running pod of OneUptime's said which image it runs."
    return
  fi

  # For each repository, an "I|" line for each image it runs with how many
  # pods run it, then a "W|" line when they are more than one, naming the
  # pods of each.
  local grouped
  grouped=$(printf '%s' "$rows" | awk -F'|' -v named="$IMAGE_PODS_NAMED" '
    BEGIN {
      named = named + 0
    }
    NF >= 4 {
      key = $1 SUBSEP $2
      if (!(key in count)) {
        keys[++n] = key
        if (!($1 in builds)) {
          repos[++r] = $1
        }
        builds[$1]++
        image[key] = $4
        pods[key] = ""
      }
      count[key]++
      if (count[key] <= named) {
        pods[key] = pods[key] (pods[key] == "" ? "" : ", ") $3
      }
    }
    END {
      for (i = 1; i <= r; i++) {
        said = ""
        for (j = 1; j <= n; j++) {
          split(keys[j], part, SUBSEP)
          if (part[1] != repos[i]) {
            continue
          }
          short = part[2]
          sub(/^sha256:/, "", short)
          short = "sha256:" substr(short, 1, 12)
          print "I|" image[keys[j]] " " short ": " count[keys[j]] (count[keys[j]] == 1 ? " pod" : " pods")
          more = count[keys[j]] > named ? " and " (count[keys[j]] - named) " more" : ""
          said = said (said == "" ? "" : "; ") short " on " pods[keys[j]] more
        }
        if (builds[repos[i]] > 1) {
          print "W|" repos[i] "|" said
        }
      }
    }')

  local kind repo_name said
  while IFS= read -r line; do
    case "$line" in
      I\|*)
        info "${line#I|}"
        ;;
      W\|*)
        IFS='|' read -r kind repo_name said <<< "$line"
        warn "The pods of $repo_name do not all run one image of it: $said"
        add_finding "WARN" "images-differ" "images" \
          "The pods of $repo_name do not all run one image of it, so they may run different releases of OneUptime: $said" \
          "Find why not every pod was replaced: $(kubectl_words) -n $NAMESPACE rollout status deployment/<name> for the Deployments of the pods named, and $(kubectl_words) -n $NAMESPACE describe pod <name> for one that does not start. A moving tag (image.tag: release, with pullPolicy: Always) is pulled again whenever a pod restarts: pin image.tag to a release in your Helm values, as the packaged chart does, and run helm upgrade."
        ;;
    esac
  done <<EOF
$grouped
EOF
}

# ---------------------------------------------------------------------------
# 2. Resource usage (CPU/memory)
# ---------------------------------------------------------------------------

check_resources() {
  section "Resource usage"

  # OneUptime's pods of the namespace's (#12813): -l appname=oneuptime
  # alone leaves out the ClickHouse pods of a release installed before they
  # carried that label. When the pods could not be read, that label's.
  local top_out
  if oneuptime_pods_listed; then
    top_out=$(kc top pods --no-headers 2>&1 | without_other_pods)
  else
    top_out=$(kc top pods -l appname=oneuptime --no-headers 2>&1)
  fi
  case "$top_out" in
    *"(Forbidden)"*)
      local why
      why=$(printf '%s\n' "$top_out" | grep '(Forbidden)' | tail -n 1 | cut -c1-300)
      skipped "Could not read the pods' CPU and memory: $why"
      add_finding "SKIP" "pod-metrics-unchecked" "metrics" \
        "Could not read the pods' CPU and memory ($why), so their use against their limits was not checked" \
        "Ask your cluster's admin to let you get and list pods.metrics.k8s.io in $NAMESPACE (the Role in the chart's docs/troubleshooting.md gives all this script needs). To see what you may do: $(kubectl_words) auth can-i list pods.metrics.k8s.io -n $NAMESPACE"
      return
      ;;
  esac
  if echo "$top_out" | grep -qiE "metrics.*not available|metrics-server|error"; then
    warn "kubectl top is unavailable (metrics-server not installed?)"
    add_finding "WARN" "metrics-server-missing" "cluster" \
      "metrics-server not available — cannot measure pod CPU/memory" \
      "Install metrics-server: kubectl apply -f https://github.com/kubernetes-sigs/metrics-server/releases/latest/download/components.yaml"
    return
  fi
  echo "$top_out" | sed 's/^/    /'

  # Compare usage vs limits for each pod (first container only).
  while IFS= read -r line; do
    [ -z "$line" ] && continue
    local pod cpu mem
    pod=$(echo "$line" | awk '{print $1}')
    cpu=$(echo "$line" | awk '{print $2}')
    mem=$(echo "$line" | awk '{print $3}')

    local cpu_m mem_mi
    cpu_m=$(parse_cpu "$cpu")
    mem_mi=$(parse_mem "$mem")

    local cpu_limit_raw mem_limit_raw cpu_limit mem_limit
    cpu_limit_raw=$(kc get pod "$pod" -o jsonpath='{.spec.containers[0].resources.limits.cpu}' 2>/dev/null)
    mem_limit_raw=$(kc get pod "$pod" -o jsonpath='{.spec.containers[0].resources.limits.memory}' 2>/dev/null)
    cpu_limit=$([ -n "$cpu_limit_raw" ] && parse_cpu "$cpu_limit_raw" || echo "")
    mem_limit=$([ -n "$mem_limit_raw" ] && parse_mem "$mem_limit_raw" || echo "")

    if [ -n "$cpu_limit" ] && [ "$cpu_limit" -gt 0 ] 2>/dev/null; then
      local cpu_pct=$(( cpu_m * 100 / cpu_limit ))
      if [ "$cpu_pct" -ge 90 ]; then
        warn "$pod CPU at ${cpu_pct}% of limit"
        add_finding "WARN" "pod-cpu-near-limit" "$pod" \
          "CPU usage at ${cpu_pct}% of configured limit — likely throttling" \
          "Raise the CPU limit for this component in values.yaml, or scale horizontally by increasing replicaCount / enabling HPA."
      fi
    fi
    if [ -n "$mem_limit" ] && [ "$mem_limit" -gt 0 ] 2>/dev/null; then
      local mem_pct=$(( mem_mi * 100 / mem_limit ))
      if [ "$mem_pct" -ge 90 ]; then
        crit "$pod memory at ${mem_pct}% of limit — OOM risk"
        add_finding "CRIT" "pod-memory-near-limit" "$pod" \
          "Memory at ${mem_pct}% of configured limit — imminent OOMKill risk" \
          "Raise the memory limit for this component in values.yaml and run 'helm upgrade'."
      elif [ "$mem_pct" -ge 75 ]; then
        warn "$pod memory at ${mem_pct}% of limit"
        add_finding "WARN" "pod-memory-high" "$pod" \
          "Memory at ${mem_pct}% of configured limit" \
          "Consider raising the memory limit before it becomes critical."
      fi
    fi
  done <<< "$top_out"

  # Node pressure.
  local nodes
  nodes=$(kube top nodes --no-headers 2>/dev/null || true)
  if [ -n "$nodes" ]; then
    info "Node resource usage:"
    echo "$nodes" | sed 's/^/      /'
    while IFS= read -r nline; do
      [ -z "$nline" ] && continue
      local cpu_pct mem_pct
      cpu_pct=$(echo "$nline" | awk '{print $3}' | tr -d '%')
      mem_pct=$(echo "$nline" | awk '{print $5}' | tr -d '%')
      local name
      name=$(echo "$nline" | awk '{print $1}')
      if [ -n "$cpu_pct" ] && [ "$cpu_pct" -ge 85 ] 2>/dev/null; then
        add_finding "WARN" "node-cpu-high" "node/$name" \
          "Node CPU at ${cpu_pct}%" \
          "Add nodes to the cluster or reduce request counts on heavy workloads (e.g., scale down probe replicas)."
      fi
      if [ -n "$mem_pct" ] && [ "$mem_pct" -ge 85 ] 2>/dev/null; then
        add_finding "WARN" "node-memory-high" "node/$name" \
          "Node memory at ${mem_pct}%" \
          "Add nodes or move heavy workloads (clickhouse, postgresql) to a dedicated node pool."
      fi
    done <<< "$nodes"
  fi
}

# Convert CPU string (e.g. "250m", "1") to millicores.
parse_cpu() {
  local s="$1"
  case "$s" in
    *m) echo "${s%m}" ;;
    *)  echo $(( ${s%.*} * 1000 )) ;;
  esac
}

# Convert memory string (e.g. "128Mi", "1Gi") to Mi.
parse_mem() {
  local s="$1"
  case "$s" in
    *Gi) echo $(( ${s%Gi} * 1024 )) ;;
    *Mi) echo "${s%Mi}" ;;
    *G)  echo $(( ${s%G} * 1024 )) ;;
    *M)  echo "${s%M}" ;;
    *Ki) echo $(( ${s%Ki} / 1024 )) ;;
    *)   echo "0" ;;
  esac
}

# ---------------------------------------------------------------------------
# 3. PostgreSQL
# ---------------------------------------------------------------------------

# What the report shows of a query running in PostgreSQL or ClickHouse.
# Its text is your users' data - what they searched for, the values they
# wrote - so, unless --include-queries is given, its kind alone: its first
# word, SELECT or INSERT (#12797).
if [ "$INCLUDE_QUERIES" = "1" ]; then
  PG_QUERY_TEXT="left(query, 200)"
  CH_QUERY_TEXT="left(query, 160)"
  QUERY_WORDS="query"
else
  PG_QUERY_TEXT="upper(substring(query from '[A-Za-z]+'))"
  CH_QUERY_TEXT="upper(extract(query, '[A-Za-z]+'))"
  QUERY_WORDS="kind of query; --include-queries shows its text"
fi

check_postgres() {
  section "PostgreSQL"
  local pod secret="${RELEASE}-postgresql" secret_key="postgres-password"
  pod=$(first_ready_pod "app=${RELEASE}-postgresql")
  if [ -z "$pod" ]; then
    # CloudNativePG (postgresOperator.cnpg): its primary, which carries no
    # app= label, and the superuser Secret the chart makes for the cluster.
    pod=$(first_ready_pod "cnpg.io/cluster=${RELEASE}-postgresql-cnpg,cnpg.io/instanceRole=primary")
    if [ -z "$pod" ]; then
      pod=$(first_ready_pod "cnpg.io/cluster=${RELEASE}-postgresql-cnpg,role=primary")
    fi
    secret="${RELEASE}-postgresql-cnpg-superuser"
    secret_key="password"
  fi
  if [ -z "$pod" ]; then
    info "No in-cluster PostgreSQL found (external Postgres?). Skipping."
    add_finding "INFO" "postgres-external" "postgresql" \
      "No in-cluster PostgreSQL detected" \
      "If using externalPostgres, check the managed DB's monitoring console for slow queries, CPU, and connection saturation."
    return
  fi
  step "pod: $pod"
  if [ "$ACCESS_EXEC" = "no" ]; then
    not_allowed "exec into pods"
    return
  fi

  local pw db user why=""
  if ! pw=$(secret_value "$secret" "$secret_key"); then
    why=$(kube_error)
    pw=""
  fi
  db="oneuptimedb"
  user="postgres"
  if [ -z "$pw" ]; then
    skipped "Could not read postgres password from secret ${secret}${why:+: $why}"
    add_finding "SKIP" "postgres-unchecked" "postgresql" \
      "Could not read postgres password from Secret ${secret}${why:+ ($why)}, so its connections, queries, size and cache were not checked" \
      "Verify secret '${secret}' exists, holds ${secret_key}, and your kubeconfig can read it (kubectl auth can-i get secrets -n $NAMESPACE)."
    return
  fi

  # Pass PGPASSWORD via stdin and SQL via positional parameters so special
  # characters in the password cannot inject shell commands and the password
  # never appears in kubectl argv or Kubernetes pods/exec audit logs.
  pg_query() {
    kc_exec_stdin "$pw" "$pod" sh -c 'IFS= read -r PGPASSWORD; export PGPASSWORD; exec psql -U "$1" -d "$2" -tA -c "$3"' _ "$user" "$db" "$1"
  }

  # Connection count vs max.
  local conn_used conn_max
  conn_used=$(pg_query "SELECT count(*) FROM pg_stat_activity;" | tr -d ' \r')
  conn_max=$(pg_query "SHOW max_connections;" | tr -d ' \r')
  if [ -n "$conn_used" ] && [ -n "$conn_max" ]; then
    local pct=$(( conn_used * 100 / conn_max ))
    step "connections: ${conn_used}/${conn_max} (${pct}%)"
    if [ "$pct" -ge 90 ]; then
      crit "Postgres connection pool near exhaustion: ${conn_used}/${conn_max}"
      add_finding "CRIT" "postgres-connections" "postgresql" \
        "Connection pool at ${pct}% (${conn_used}/${conn_max})" \
        "Raise max_connections in values.yaml — edit the postgresql.primary.configuration block (StatefulSet) or postgresOperator.cnpg.parameters.max_connections (CloudNativePG operator). Or check app/worker for connection leaks. Also confirm pgbouncer is in front if you have many app replicas."
    elif [ "$pct" -ge 70 ]; then
      warn "Postgres connections at ${pct}%"
      add_finding "WARN" "postgres-connections" "postgresql" \
        "Connection pool at ${pct}% (${conn_used}/${conn_max})" \
        "Monitor; if it climbs further, bump max_connections or add pgbouncer."
    fi
  fi

  # Long-running queries.
  local long_queries
  long_queries=$(pg_query "SELECT pid, EXTRACT(EPOCH FROM (now()-query_start))::int AS secs, state, $PG_QUERY_TEXT FROM pg_stat_activity WHERE state != 'idle' AND query_start IS NOT NULL ORDER BY secs DESC LIMIT 5;")
  if [ -n "$long_queries" ]; then
    info "Top in-flight queries (pid | seconds | state | $QUERY_WORDS):"
    echo "$long_queries" | sed 's/^/      /'
    local worst
    worst=$(echo "$long_queries" | head -n1 | awk -F'|' '{print $2}' | tr -d ' ')
    if [ -n "$worst" ] && [ "$worst" -ge 60 ] 2>/dev/null; then
      warn "Longest active query has been running ${worst}s"
      add_finding "WARN" "postgres-long-running-query" "postgresql" \
        "A query has been running for ${worst}s" \
        "Inspect with: kubectl -n $NAMESPACE exec $pod -- psql -U $user -d $db -c \"SELECT * FROM pg_stat_activity WHERE state != 'idle' ORDER BY query_start;\". Add an index, kill the query, or tune the offending app code path."
    fi
  fi

  # Dead tuples (autovacuum keeping up?).
  local bloat
  bloat=$(pg_query "SELECT relname, n_live_tup, n_dead_tup, last_autovacuum FROM pg_stat_user_tables WHERE n_dead_tup > 50000 ORDER BY n_dead_tup DESC LIMIT 5;")
  if [ -n "$bloat" ]; then
    warn "Tables with high dead-tuple counts (autovacuum may be falling behind):"
    echo "$bloat" | sed 's/^/      /'
    add_finding "WARN" "postgres-dead-tuples" "postgresql" \
      "Tables have >50k dead tuples — autovacuum may not be keeping up" \
      "Run 'VACUUM (VERBOSE, ANALYZE) <table>' on the worst offenders. Long-term: tune autovacuum (autovacuum_vacuum_scale_factor=0.05, autovacuum_naptime=15s) in values.yaml."
  fi

  # Database size.
  local dbsize
  dbsize=$(pg_query "SELECT pg_size_pretty(pg_database_size('$db'));" | tr -d ' \r')
  step "database size: $dbsize"

  # Cache hit ratio.
  local cache_hit
  cache_hit=$(pg_query "SELECT round(100.0 * sum(blks_hit) / nullif(sum(blks_hit) + sum(blks_read), 0), 2) FROM pg_stat_database;" | tr -d ' \r')
  if [ -n "$cache_hit" ]; then
    step "cache hit ratio: ${cache_hit}%"
    # Compare as integer percentage.
    local hit_int=${cache_hit%.*}
    if [ -n "$hit_int" ] && [ "$hit_int" -lt 95 ] 2>/dev/null; then
      warn "Postgres cache hit ratio ${cache_hit}% is low (target >99%)"
      add_finding "WARN" "postgres-cache-hit-low" "postgresql" \
        "Cache hit ratio ${cache_hit}% — shared_buffers likely too small for working set" \
        "Raise shared_buffers (rule of thumb: 25% of pod memory) in values.yaml — edit the postgresql.primary.configuration block (StatefulSet) or postgresOperator.cnpg.parameters.shared_buffers (CloudNativePG operator). Also bump effective_cache_size to ~50%."
    fi
  fi
}

# ---------------------------------------------------------------------------
# 4. Clickhouse
# ---------------------------------------------------------------------------

check_clickhouse() {
  section "Clickhouse"
  local pod
  pod=$(first_ready_pod "app=${RELEASE}-clickhouse")
  if [ -z "$pod" ]; then
    # Also try app.kubernetes.io/name=clickhouse.
    pod=$(first_ready_pod "app.kubernetes.io/name=clickhouse")
  fi
  if [ -z "$pod" ]; then
    info "No in-cluster Clickhouse found (external Clickhouse?). Skipping."
    add_finding "INFO" "clickhouse-external" "clickhouse" \
      "No in-cluster Clickhouse detected" \
      "If using externalClickhouse, check its query_log and disk usage directly."
    return
  fi
  step "pod: $pod"
  if [ "$ACCESS_EXEC" = "no" ]; then
    not_allowed "exec into pods"
    return
  fi

  local pw user db
  if ! pw=$(secret_value "${RELEASE}-clickhouse" "admin-password"); then
    pw=""
    # Not there is a ClickHouse the chart made no Secret for: asked with no
    # password, as before. Refused or out of reach, its queries cannot run
    # (Storage / PVCs still checks its disk).
    if ! secret_not_found; then
      local why
      why=$(kube_error)
      skipped "Could not read ClickHouse's password from secret ${RELEASE}-clickhouse${why:+: $why}"
      add_finding "SKIP" "clickhouse-unchecked" "clickhouse" \
        "Could not read ClickHouse's password from Secret ${RELEASE}-clickhouse${why:+ ($why)}, so its queries, tables, slow queries and merges were not checked" \
        "Run this with a kubeconfig that can read Secrets in $NAMESPACE (kubectl auth can-i get secrets -n $NAMESPACE)."
      return
    fi
  fi
  user="oneuptime"
  db="default"
  # Pass CLICKHOUSE_PASSWORD via stdin -> env instead of --password on argv so
  # the credential stays out of kubectl argv, pod /proc/cmdline, and K8s audit logs.
  ch_query() {
    if [ -n "$pw" ]; then
      kc_exec_stdin "$pw" "$pod" sh -c 'IFS= read -r CLICKHOUSE_PASSWORD; export CLICKHOUSE_PASSWORD; exec clickhouse-client --user "$1" --database "$2" --query "$3"' _ "$user" "$db" "$1"
    else
      kc_exec "$pod" clickhouse-client --user "$user" --database "$db" --query "$1"
    fi
  }

  # In-flight queries.
  local procs
  procs=$(ch_query "SELECT round(elapsed,1) AS secs, formatReadableSize(memory_usage) AS mem, $CH_QUERY_TEXT FROM system.processes ORDER BY elapsed DESC LIMIT 5 FORMAT TabSeparated")
  if [ -n "$procs" ]; then
    info "Top in-flight Clickhouse queries (secs | memory | $QUERY_WORDS):"
    echo "$procs" | sed 's/^/      /'
    local worst
    worst=$(echo "$procs" | head -n1 | awk '{print $1}')
    # ${worst%.*} strips decimals.
    if [ -n "$worst" ] && [ "${worst%.*}" -ge 30 ] 2>/dev/null; then
      warn "Clickhouse has a query running for ${worst}s"
      add_finding "WARN" "clickhouse-long-running-query" "clickhouse" \
        "A Clickhouse query has been running ${worst}s" \
        "Check system.query_log for the pattern. Common fixes: add a PRIMARY KEY column to the WHERE clause, lower the dashboard time range, or shorten retention so tables stay smaller."
    fi
  fi

  # Disk usage.
  local df_out
  df_out=$(kc_exec "$pod" df -h /var/lib/clickhouse 2>/dev/null | tail -n1)
  if [ -n "$df_out" ]; then
    local used_pct=$(echo "$df_out" | awk '{print $5}' | tr -d '%')
    step "disk: $df_out"
    if [ -n "$used_pct" ] && [ "$used_pct" -ge 85 ] 2>/dev/null; then
      crit "Clickhouse disk at ${used_pct}% full"
      add_finding "CRIT" "clickhouse-disk" "clickhouse" \
        "Clickhouse data disk at ${used_pct}% full" \
        "Resize the PVC (clickhouse.persistence.size in values.yaml), or shorten retention. Telemetry retention per project is set in the OneUptime UI under Project Settings → Telemetry."
    elif [ -n "$used_pct" ] && [ "$used_pct" -ge 70 ] 2>/dev/null; then
      warn "Clickhouse disk at ${used_pct}%"
      add_finding "WARN" "clickhouse-disk" "clickhouse" \
        "Clickhouse data disk at ${used_pct}% full" \
        "Plan to expand the PVC or reduce retention soon."
    fi
  fi

  # Top tables by size.
  local tables
  tables=$(ch_query "SELECT table, formatReadableSize(sum(bytes_on_disk)) AS size, sum(rows) AS rows FROM system.parts WHERE active GROUP BY table ORDER BY sum(bytes_on_disk) DESC LIMIT 10 FORMAT PrettyCompactNoEscapes")
  if [ -n "$tables" ]; then
    info "Top Clickhouse tables by size:"
    echo "$tables" | sed 's/^/      /'
  fi

  # Slow queries from query_log.
  local slow
  slow=$(ch_query "SELECT round(query_duration_ms/1000,1) AS secs, formatReadableSize(memory_usage) AS mem, read_rows, $CH_QUERY_TEXT FROM system.query_log WHERE event_time > now()-3600 AND type='QueryFinish' AND query_duration_ms > 5000 ORDER BY query_duration_ms DESC LIMIT 5 FORMAT TabSeparated")
  if [ -n "$slow" ]; then
    warn "Slow Clickhouse queries in the last hour (>5s; secs | memory | rows read | $QUERY_WORDS):"
    echo "$slow" | sed 's/^/      /'
    add_finding "WARN" "clickhouse-slow-queries" "clickhouse" \
      "Slow Clickhouse queries (>5s) observed in the last hour" \
      "Open Clickhouse system.query_log for full context. Often caused by dashboards with wide time ranges or missing index columns. Consider lowering default dashboard ranges and tuning Clickhouse merge_tree settings."
  fi

  # Merge backlog.
  local merges
  merges=$(ch_query "SELECT count() FROM system.merges" | tr -d ' \r')
  if [ -n "$merges" ] && [ "$merges" -ge 10 ] 2>/dev/null; then
    warn "Clickhouse merge backlog: $merges in-flight merges"
    add_finding "WARN" "clickhouse-merges-backlog" "clickhouse" \
      "Clickhouse has $merges merges in flight — ingest may be outrunning compaction" \
      "Check insert volume; consider batching inserts (larger batches via OTel Collector) or raising background_pool_size."
  fi
}

# ---------------------------------------------------------------------------
# 5. Valkey (cache and locks)
# ---------------------------------------------------------------------------

# Literal environment variables of a pod's first container, read from its
# Pod spec so this works on distroless images (no printenv) and without
# exec permission. Cached for the last pod asked. Falls back to printenv
# only when reading the Pod spec fails and exec is allowed.
POD_ENV_CACHE_POD=""
POD_ENV_CACHE_OK=0
POD_ENV_CACHE_LINES=""

load_pod_env() {
  local pod="$1" lines=""
  if [ -z "$pod" ] || [ "$POD_ENV_CACHE_POD" = "$pod" ]; then
    return
  fi
  POD_ENV_CACHE_POD="$pod"
  POD_ENV_CACHE_OK=0
  POD_ENV_CACHE_LINES=""
  if lines=$(kc get pod "$pod" \
    -o jsonpath='{range .spec.containers[0].env[*]}{.name}={.value}{"\n"}{end}' \
    2>/dev/null); then
    POD_ENV_CACHE_OK=1
    POD_ENV_CACHE_LINES="$lines"
  fi
}

pod_env_value() {
  local pod="$1" name="$2"
  if [ -z "$pod" ] || [ -z "$name" ]; then
    return
  fi
  if [ "$POD_ENV_CACHE_POD" != "$pod" ]; then
    load_pod_env "$pod"
  fi
  if [ "$POD_ENV_CACHE_OK" -eq 1 ]; then
    if [ -n "$POD_ENV_CACHE_LINES" ]; then
      printf '%s\n' "$POD_ENV_CACHE_LINES" | awk -F= -v k="$name" '
        $1 == k { v = substr($0, index($0, "=") + 1) }
        END { gsub(/\r/, "", v); print v }
      '
    fi
    return
  fi
  if [ "$ACCESS_EXEC" != "no" ]; then
    kc_exec "$pod" printenv "$name" 2>/dev/null | tr -d '\r'
  fi
}

check_valkey() {
  section "Valkey (cache and locks)"
  local pod

  # OneUptime keeps its background jobs in PostgreSQL. The Node.js releases
  # before 19.0.0 keep them in Valkey (BullMQ), maybe in one of their own
  # (VALKEY_QUEUE_HOST / VALKEY_QUEUE_SENTINELS or legacy REDIS_QUEUE_*), which
  # their app or worker pod names. What such a release left in Valkey is
  # nobody's work once a later one runs, so the queues are looked for only
  # where the app pod runs Node.js.
  # Empty, not unset: with no app or worker pod running they are never
  # assigned, and set -u stops the script at the first one read.
  local queue_env_pod="" queue_valkey_host="" queue_valkey_port="" queue_valkey_sentinels=""
  queue_env_pod=$(first_ready_pod "app=${RELEASE}-app")
  if [ -z "$queue_env_pod" ]; then
    queue_env_pod=$(first_ready_pod "app=${RELEASE}-worker")
  fi
  if [ "$APP_POD_RUNTIME" = "node" ] && [ -n "$queue_env_pod" ]; then
    load_pod_env "$queue_env_pod"
    queue_valkey_host=$(pod_env_value "$queue_env_pod" VALKEY_QUEUE_HOST)
    [ -z "$queue_valkey_host" ] && queue_valkey_host=$(pod_env_value "$queue_env_pod" REDIS_QUEUE_HOST)
    queue_valkey_port=$(pod_env_value "$queue_env_pod" VALKEY_QUEUE_PORT)
    [ -z "$queue_valkey_port" ] && queue_valkey_port=$(pod_env_value "$queue_env_pod" REDIS_QUEUE_PORT)
    queue_valkey_sentinels=$(pod_env_value "$queue_env_pod" VALKEY_QUEUE_SENTINELS)
    [ -z "$queue_valkey_sentinels" ] && queue_valkey_sentinels=$(pod_env_value "$queue_env_pod" REDIS_QUEUE_SENTINELS)
  fi
  local has_split_queue_valkey=false
  if [ -n "$queue_valkey_sentinels" ]; then
    has_split_queue_valkey=true
    info "Split Queue Valkey configured via Sentinel (VALKEY_QUEUE_SENTINELS=$queue_valkey_sentinels) — BullMQ queues run separately from the primary cache."
  elif [ -n "$queue_valkey_host" ]; then
    has_split_queue_valkey=true
    info "Split Queue Valkey configured (VALKEY_QUEUE_HOST=${queue_valkey_host}${queue_valkey_port:+:$queue_valkey_port}) — BullMQ queues run separately from the primary cache."
  fi

  # Everything here is name-probed rather than assumed, because this script is
  # routinely run against a release older than itself. The workload was called
  # <release>-redis, holding a <release>-redis secret keyed redis-password and
  # running the redis image, until 13.0.0.
  pod=$(first_ready_pod "app=${RELEASE}-valkey")
  if [ -z "$pod" ]; then
    pod=$(first_ready_pod "app=${RELEASE}-redis")
  fi
  if [ -z "$pod" ]; then
    info "No in-cluster cache found (external Valkey/Redis?). Skipping."
    add_finding "INFO" "valkey-external" "valkey" \
      "No in-cluster cache detected" \
      "If using externalValkey (or the deprecated externalRedis), check its INFO memory and stats from the managed console."
    return
  fi
  step "pod: $pod"
  if [ "$ACCESS_EXEC" = "no" ]; then
    not_allowed "exec into pods"
    return
  fi

  # The valkey image ships a redis-cli symlink, but not the reverse.
  local cli="valkey-cli"
  if ! kc_exec "$pod" "$cli" --version >/dev/null 2>&1; then
    cli="redis-cli"
  fi

  local pw why=""
  if ! pw=$(secret_value "${RELEASE}-valkey" "valkey-password"); then
    pw=""
    secret_not_found || why=$(kube_error)
  fi
  if [ -z "$pw" ]; then
    pw=$(secret_value "${RELEASE}-redis" "redis-password")
  fi
  # Neither Secret is a cache with no password, asked as before; a refused
  # one is a password this could not get.
  if [ -z "$pw" ] && [ -n "$why" ]; then
    skipped "Could not read the cache's password from secret ${RELEASE}-valkey: $why"
    add_finding "SKIP" "valkey-unchecked" "valkey" \
      "Could not read the cache's password from Secret ${RELEASE}-valkey ($why), so its memory, evictions and queues were not checked" \
      "Run this with a kubeconfig that can read Secrets in $NAMESPACE (kubectl auth can-i get secrets -n $NAMESPACE)."
    return
  fi
  # Pass REDISCLI_AUTH via stdin -> env instead of `-a "$pw"` on argv so the
  # password stays out of kubectl argv, pod /proc/cmdline, and K8s audit logs.
  valkey_exec() {
    local vpod="$1" vpw="$2"; shift 2
    if [ -n "$vpw" ]; then
      kc_exec_stdin "$vpw" "$vpod" sh -c 'IFS= read -r REDISCLI_AUTH; export REDISCLI_AUTH; exec "$@"' _ "$cli" "$@"
    else
      kc_exec "$vpod" "$cli" "$@"
    fi
  }

  local info_mem info_stats
  info_mem=$(valkey_exec "$pod" "$pw" INFO memory 2>/dev/null)
  info_stats=$(valkey_exec "$pod" "$pw" INFO stats 2>/dev/null)

  if [ -z "$info_mem" ]; then
    warn "Could not query the cache (auth failed or pod not ready)"
    return
  fi

  local used_human used_bytes max_bytes evicted
  used_human=$(echo "$info_mem" | grep -E "^used_memory_human:" | tr -d '\r' | cut -d: -f2)
  used_bytes=$(echo "$info_mem" | grep -E "^used_memory:" | tr -d '\r' | cut -d: -f2)
  max_bytes=$(echo "$info_mem" | grep -E "^maxmemory:" | tr -d '\r' | cut -d: -f2)
  evicted=$(echo "$info_stats" | grep -E "^evicted_keys:" | tr -d '\r' | cut -d: -f2)

  step "memory used: $used_human  evicted_keys: ${evicted:-0}"

  if [ -n "$max_bytes" ] && [ "$max_bytes" -gt 0 ] 2>/dev/null; then
    local pct=$(( used_bytes * 100 / max_bytes ))
    step "memory pct : ${pct}% of maxmemory"
    # OneUptime Health's one rule (HealthThresholds, #12768): worth a look
    # from 70%, something to fix from 85%, where OneUptime refuses
    # telemetry. When OneUptime answered its own checks above, its
    # valkey-memory finding says so, of every Valkey it uses.
    if [ "$SERVER_FINDINGS_ANSWERED" != "true" ]; then
      if [ "$pct" -ge 85 ]; then
        crit "Valkey memory at ${pct}% of maxmemory"
        add_finding "CRIT" "valkey-memory" "valkey" \
          "Valkey memory at ${pct}% of maxmemory: from 85%, OneUptime refuses telemetry" \
          "Raise valkey.master.resources.limits.memory and maxmemory in values.yaml."
      elif [ "$pct" -ge 70 ]; then
        warn "Valkey memory at ${pct}% of maxmemory"
        add_finding "WARN" "valkey-memory" "valkey" \
          "Valkey memory at ${pct}% of maxmemory" \
          "Raise valkey.master.resources.limits.memory and maxmemory in values.yaml."
      fi
    fi
  fi
  if [ -n "$evicted" ] && [ "$evicted" -gt 0 ] 2>/dev/null; then
    # evicted_keys counts from Valkey's start (#12769). This keeps no
    # earlier reading, so it goes by how long Valkey has run: a count on
    # one up for less than an hour is recent. On one up for longer it
    # cannot tell when; OneUptime's own valkey-evictions finding, above
    # when it answered, says how many in the last 30 minutes.
    local valkey_uptime since=""
    valkey_uptime=$(valkey_exec "$pod" "$pw" INFO server 2>/dev/null | grep -E "^uptime_in_seconds:" | tr -d '\r' | cut -d: -f2)
    if [ -n "$valkey_uptime" ] && [ "$valkey_uptime" -ge 3600 ] 2>/dev/null; then
      if [ "$SERVER_FINDINGS_ANSWERED" = "true" ]; then
        info "Valkey has evicted ${evicted} keys since it started $(span_words "$valkey_uptime") ago; OneUptime's own checks above say whether any in the last 30 minutes."
      else
        warn "Valkey has evicted ${evicted} keys since it started $(span_words "$valkey_uptime") ago"
        add_finding "WARN" "valkey-evictions" "valkey" \
          "Valkey has evicted ${evicted} keys since it started $(span_words "$valkey_uptime") ago, and this cannot tell when" \
          "Read evicted_keys again in a few minutes ($cli INFO stats in $pod): if it grew, raise Valkey memory (values.yaml: valkey.master.resources.limits.memory) and set maxmemory-policy to 'noeviction'."
      fi
    else
      if [ -n "$valkey_uptime" ] && [ "$valkey_uptime" -ge 0 ] 2>/dev/null; then
        since=" since it started $(span_words "$valkey_uptime") ago"
      fi
      crit "Valkey has evicted ${evicted} keys${since} — locks, counts or cached data are being lost"
      add_finding "CRIT" "valkey-evictions" "valkey" \
        "Valkey has evicted ${evicted} keys${since}" \
        "Increase Valkey memory immediately (values.yaml: valkey.master.resources.limits.memory), and set maxmemory-policy to 'noeviction': OneUptime keeps its locks and counts in Valkey, and an evicted one is lost."
    fi
  fi

  if [ "$APP_POD_RUNTIME" != "node" ]; then
    return
  fi

  # Queue backlog (BullMQ uses bull:* keys). When split Queue Valkey is enabled,
  # BullMQ keys live on the dedicated queue instance rather than the primary cache.
  if [ "$has_split_queue_valkey" = "true" ]; then
    local qpod
    qpod=$(first_ready_pod "app=${RELEASE}-valkey-queue")
    if [ -n "$qpod" ]; then
      step "queue valkey pod: $qpod"
      local qpw
      qpw=$(secret_value "${RELEASE}-valkey-queue" "valkey-password")
      local q_keys
      q_keys=$(valkey_exec "$qpod" "$qpw" --scan --pattern "bull:*:wait" 2>/dev/null | head -n 10)
      if [ -n "$q_keys" ]; then
        info "BullMQ wait queues on dedicated Queue Valkey ($qpod):"
        while IFS= read -r k; do
          [ -z "$k" ] && continue
          local depth
          depth=$(valkey_exec "$qpod" "$qpw" LLEN "$k" 2>/dev/null | tr -d ' \r')
          echo "      $k -> $depth"
          report_queue_depth "$k" "$depth" "$queue_env_pod"
        done <<< "$q_keys"
        report_queue_depths_judged
      fi
    else
      info "Skipping primary-cache bull:* scan because BullMQ uses the dedicated external Queue Valkey (${queue_valkey_sentinels:-$queue_valkey_host}); check its memory and queue depths there."
    fi
    return
  fi

  local queue_keys
  queue_keys=$(valkey_exec "$pod" "$pw" --scan --pattern "bull:*:wait" 2>/dev/null | head -n 10)
  if [ -n "$queue_keys" ]; then
    info "BullMQ wait queues found (showing depth):"
    while IFS= read -r k; do
      [ -z "$k" ] && continue
      local depth
      depth=$(valkey_exec "$pod" "$pw" LLEN "$k" 2>/dev/null | tr -d ' \r')
      echo "      $k -> $depth"
      report_queue_depth "$k" "$depth" "$queue_env_pod"
    done <<< "$queue_keys"
    report_queue_depths_judged
  fi
}

# Who runs the background jobs, as OneUptime reads it of itself
# (QueueWait's readQueueJobsRunBy, #12931): "workers" while the worker tier
# does (worker.enabled: its pods are APP_ROLE=worker and take no ingress
# traffic, and the app pods set DISABLE_QUEUE_WORKERS), "app" while the app
# pods do, and nothing when no pod could be asked.
queue_jobs_run_by() {
  local pod="$1" role="" ingress="" disable=""
  if [ -z "$pod" ]; then
    return
  fi
  load_pod_env "$pod"
  role=$(pod_env_value "$pod" APP_ROLE | tr -d ' \r' | tr '[:upper:]' '[:lower:]')
  ingress=$(pod_env_value "$pod" RECEIVES_INGRESS_TRAFFIC | tr -d ' \r')
  disable=$(pod_env_value "$pod" DISABLE_QUEUE_WORKERS | tr -d ' \r')
  if [ "$role" = "worker" ] || [ "$ingress" = "false" ] || [ "$disable" = "true" ]; then
    echo "workers"
  else
    echo "app"
  fi
}

# Whether the critical worker pods take this queue's jobs (#12914): it is
# one of the critical queues, and the pod's WORKER_QUEUES leaves it to them
# ("-critical", or a "-" before the queue's name), as the chart sets it on
# the app and worker pods while criticalWorker runs (QueueWait's
# getQueueJobsRunByOf).
critical_workers_take() {
  local pod="$1" queue="$2" setting="" name=""
  if [ -z "$pod" ]; then
    return 1
  fi
  case "$queue" in
    WorkerCritical|MonitorIngest|TelemetryMonitorEvaluation|RecordCreatedFollowUp) ;;
    *) return 1 ;;
  esac
  load_pod_env "$pod"
  name=$(printf '%s' "$queue" | tr '[:upper:]' '[:lower:]')
  setting=$(pod_env_value "$pod" WORKER_QUEUES | tr -d ' \r' | tr '[:upper:]' '[:lower:]')
  case ",$setting," in
    *,-critical,*|*,-"$name",*) return 0 ;;
  esac
  return 1
}

# A queue with 1000 jobs or more waiting. OneUptime's own checks, above,
# judge every queue by how long its oldest job has waited, with the fix for
# this install (QueueBacklog, #12931): when they answered, the depth is
# only listed, so both name the same queues in the same words. When they
# could not be asked, the count is all there is, with their fix: never
# worker.replicaCount while the app pods run the jobs, and the critical
# workers' values for a queue left to them (#12914).
report_queue_depth() {
  local key="$1" depth="$2" pod="${3:-}" fix=""
  if [ "$SERVER_FINDINGS_ANSWERED" = "true" ]; then
    return
  fi
  if [ -n "$depth" ] && [ "$depth" -ge 1000 ] 2>/dev/null; then
    local queue="${key#bull:}"
    queue="${queue%:wait}"
    if critical_workers_take "$pod" "$queue"; then
      add_finding "WARN" "queue-backlog" "worker" "Queue $key has $depth jobs waiting" "Let more critical workers run: raise criticalWorker.keda.maxReplicas with KEDA, or criticalWorker.replicaCount."
      return
    fi
    case "$(queue_jobs_run_by "$pod")" in
      workers)
        fix="Let more workers run: raise worker.keda.maxReplicas with KEDA, or worker.replicaCount."
        ;;
      app)
        fix="The app pods run the background jobs while worker.enabled is false: raise app.replicaCount (app.keda.maxReplicas with KEDA), or turn the worker tier on."
        ;;
      *)
        fix="Let more workers run: raise worker.keda.maxReplicas with KEDA, or worker.replicaCount. While worker.enabled is false, the app pods run the jobs: raise app.replicaCount, or turn the worker tier on."
        ;;
    esac
    add_finding "WARN" "queue-backlog" "worker" "Queue $key has $depth jobs waiting" "$fix"
  fi
}

report_queue_depths_judged() {
  if [ "$SERVER_FINDINGS_ANSWERED" = "true" ]; then
    info "OneUptime's own checks above name each queue the workers are behind on, by how long its oldest job has waited."
  fi
}

# ---------------------------------------------------------------------------
# 6. Storage / PVCs
# ---------------------------------------------------------------------------

# How full a datastore's volume is, from the kubelet of its pod's node, for
# a pod df cannot be run in. It sets KUBELET_VOLUME to a line laid out as
# df's is (claim, size, used, available, use%), or says why it could not:
# asking a kubelet needs nodes/proxy, which a cluster's admins have, and jq
# to read its answer. Nothing when no pod has the selector's labels (that
# database is not in the cluster).
KUBELET_VOLUME=""

volume_from_kubelet() {
  local comp="$1" selector="$2"
  local found pod node summary volumes
  KUBELET_VOLUME=""
  found=$(kc get pod -l "$selector" \
    -o jsonpath='{range .items[*]}{.metadata.name}|{.spec.nodeName}{"\n"}{end}' 2>/dev/null | head -n 1)
  [ -n "$found" ] || return 0
  pod="${found%%|*}"
  node="${found#*|}"
  if [ -z "$node" ]; then
    skipped "How full the $comp volume is was not checked: its pod $pod is not on a node."
    return 0
  fi
  if ! command -v jq >/dev/null 2>&1; then
    skipped "How full the $comp volume is was not checked: df could not run in its pod $pod, and reading it from the kubelet of $node needs jq."
    return 0
  fi
  if ! summary=$(kube get --raw "/api/v1/nodes/$node/proxy/stats/summary" 2>"$KUBE_ERR_FILE"); then
    skipped "How full the $comp volume is was not checked: df could not run in its pod $pod, and the kubelet of $node could not be asked: $(kube_error)"
    return 0
  fi
  # The fullest of the pod's claims.
  volumes=$(printf '%s' "$summary" | jq -r --arg ns "$NAMESPACE" --arg pod "$pod" '
    [.pods[]? | select(.podRef.namespace == $ns and .podRef.name == $pod)
      | .volume[]? | select(.pvcRef != null and (.capacityBytes // 0) > 0)
      | {claim: .pvcRef.name, size: .capacityBytes, used: (.usedBytes // 0),
         free: (.availableBytes // 0)}]
    | sort_by(.used * 100 / .size) | last // empty
    | [.claim, (.size / 1073741824 * 10 | floor / 10 | tostring) + "G",
       (.used / 1073741824 * 10 | floor / 10 | tostring) + "G",
       (.free / 1073741824 * 10 | floor / 10 | tostring) + "G",
       ((.used * 100 / .size | floor | tostring) + "%")] | join(" ")' 2>/dev/null)
  if [ -z "$volumes" ]; then
    skipped "How full the $comp volume is was not checked: df could not run in its pod $pod, and the kubelet of $node has no figures for its volume."
    return 0
  fi
  KUBELET_VOLUME="$volumes (from the kubelet of $node: df could not run in $pod)"
}

# A claim that names no StorageClass takes the cluster's default one, and
# with no class the default it never binds (#12866). claim_waits_for_default
# says whether the claim $1 is one of those, and the cluster's classes, read
# once, give CLASS_WAIT_WHY and CLASS_WAIT_FIX for its finding. A claim of
# the empty class ("", which a storageClass of "-" asks for) binds only to a
# volume made for it, so it is not one. StorageClasses are the cluster's, so
# a kubeconfig of one namespace usually may not list them: that is said, not
# counted as a check that could not run, and the claim gets the finding of
# any claim that is Pending.
CLASS_WAIT_READ=""
CLASS_WAIT_WHY=""
CLASS_WAIT_FIX=""

read_default_class() {
  [ -z "$CLASS_WAIT_READ" ] || return 0
  CLASS_WAIT_READ=yes
  local classes
  if ! classes=$(kube get storageclass \
      -o jsonpath='{range .items[*]}{.metadata.name}|{.metadata.annotations.storageclass\.kubernetes\.io/is-default-class}|{.metadata.annotations.storageclass\.beta\.kubernetes\.io/is-default-class}{"\n"}{end}' \
      2>"$KUBE_ERR_FILE"); then
    info "The cluster's StorageClasses were not read: $(kube_error)"
    return 0
  fi
  local name ga beta names="" count=0
  while IFS='|' read -r name ga beta; do
    [ -n "$name" ] || continue
    if [ "$ga" = "true" ] || [ "$beta" = "true" ]; then
      return 0
    fi
    names="${names:+$names, }$name"
    count=$((count + 1))
  done <<< "$classes"
  if [ "$count" -eq 0 ]; then
    CLASS_WAIT_WHY="and the cluster has none, so nothing makes a volume for it"
    CLASS_WAIT_FIX="Install a storage provisioner that makes a default StorageClass (your platform's CSI driver; on a single node, local-path-provisioner): Kubernetes gives that class to the claims that wait, and they bind. Or make a PersistentVolume with no class for each claim yourself."
    return 0
  fi
  local pick="<name>"
  if [ "$count" -eq 1 ]; then
    pick="$names"
  fi
  CLASS_WAIT_WHY="so it waits for the cluster's default one, and none of the cluster's classes ($names) is the default"
  CLASS_WAIT_FIX="Make one the default, and Kubernetes gives it to the claims that wait: $(kubectl_words) patch storageclass $pick -p '{\"metadata\":{\"annotations\":{\"storageclass.kubernetes.io/is-default-class\":\"true\"}}}'. Or set global.storageClass: $pick in values.yaml and install again: a claim keeps the class it was made with, so after helm uninstall delete the claims that are Pending."
}

claim_waits_for_default() {
  case "$(kc get pvc "$1" -o jsonpath='{.spec}' 2>/dev/null)" in
    *'"storageClassName":'*) return 1 ;;
  esac
  read_default_class
  [ -n "$CLASS_WAIT_WHY" ]
}

check_storage() {
  section "Storage / PVCs"
  local pvcs
  if [ "$ACCESS_PVCS" = "no" ]; then
    not_allowed "list PersistentVolumeClaims"
    return
  fi
  if ! pvcs=$(kc get pvc 2>"$KUBE_ERR_FILE"); then
    if kube_refused; then
      refused_access "list PersistentVolumeClaims" "list persistentvolumeclaims" "$PVCS_CHECKS" "$(kube_error)"
    else
      could_not "volumes-unchecked" "storage" "list the PersistentVolumeClaims"
    fi
    return
  fi
  if [ -z "$pvcs" ]; then
    info "No PVCs in namespace."
    return
  fi
  echo "$pvcs" | sed 's/^/    /'

  # A claim that never bound: the pod that mounts it cannot start.
  local claims claim claim_phase claim_class claim_event
  claims=$(kc get pvc -o jsonpath='{range .items[*]}{.metadata.name}|{.status.phase}|{.spec.storageClassName}{"\n"}{end}' 2>/dev/null)
  while IFS='|' read -r claim claim_phase claim_class; do
    [ "$claim_phase" = "Pending" ] || continue
    claim_event=$(latest_event PersistentVolumeClaim "$claim")
    if [ -z "$claim_class" ] && claim_waits_for_default "$claim"; then
      crit "PVC $claim is Pending: it names no StorageClass, $CLASS_WAIT_WHY"
      add_finding "CRIT" "volume-claim-no-default-class" "storage" \
        "PersistentVolumeClaim $claim is Pending, and so is the pod that mounts it: it names no StorageClass, $CLASS_WAIT_WHY" \
        "$CLASS_WAIT_FIX"
      continue
    fi
    crit "PVC $claim is Pending${claim_event:+: $claim_event}"
    add_finding "CRIT" "volume-claim-pending" "storage" \
      "PersistentVolumeClaim $claim is Pending${claim_event:+: $claim_event}" \
      "kubectl -n $NAMESPACE describe pvc $claim says why: often no default StorageClass (set global.storageClass in values.yaml), a provisioner that failed, or no volume in the zone of the pod's node. The pod that mounts it cannot start until it binds."
  done <<< "$claims"

  # PVC fullness — only meaningful for pods we can exec into. Each entry:
  # component|label selector|data path|the setting that sizes the volume.
  # The chart mounts Postgres' data at /var/lib/postgresql/data (this looked
  # at Bitnami's old /bitnami/postgresql, found nothing, and skipped it), and
  # its ClickHouse pods carry app.kubernetes.io labels (app= only since #12813).
  local mounts=(
    "postgresql|app=${RELEASE}-postgresql|/var/lib/postgresql/data|postgresql.primary.persistence.size"
    "postgresql|cnpg.io/cluster=${RELEASE}-postgresql-cnpg,cnpg.io/instanceRole=primary|/var/lib/postgresql/data|postgresOperator.cnpg.persistence.size"
    "clickhouse|app.kubernetes.io/name=clickhouse,app.kubernetes.io/instance=${RELEASE}|/var/lib/clickhouse|clickhouse.persistence.size"
    "clickhouse|clickhouse.altinity.com/chi=${RELEASE}-clickhouse-altinity|/var/lib/clickhouse|clickhouseOperator.altinity.persistence.size"
    "valkey|app=${RELEASE}-valkey|/data|valkey.master.persistence.size"
    "redis|app=${RELEASE}-redis|/data|redis.master.persistence.size"
  )

  if [ "$ACCESS_EXEC" = "no" ]; then
    skipped "How full the volumes are is not checked: Kubernetes does not let $WHO exec into pods in $NAMESPACE."
    return
  fi
  local entry
  for entry in ${mounts[@]+"${mounts[@]}"}; do
    local comp selector path size_key
    IFS='|' read -r comp selector path size_key <<<"$entry"
    local pod
    pod=$(first_ready_pod "$selector")
    local df_line=""
    if [ -n "$pod" ]; then
      df_line=$(kc_exec "$pod" df -h "$path" 2>/dev/null | tail -n1)
    fi
    # Not running, or df would not run in it (a database whose volume
    # filled up crashes): the kubelet of its node keeps the volume's figures.
    if [ -z "$df_line" ]; then
      volume_from_kubelet "$comp" "$selector"
      df_line="$KUBELET_VOLUME"
    fi
    [ -z "$df_line" ] && continue
    local pct
    pct=$(echo "$df_line" | awk '{print $5}' | tr -d '%')
    step "$comp ($path): $df_line"
    if [ -n "$pct" ] && [ "$pct" -ge 90 ] 2>/dev/null; then
      crit "$comp PVC at ${pct}% full"
      add_finding "CRIT" "disk-low" "$comp" \
        "$comp data volume at ${pct}% full" \
        "Raise ${size_key} in values.yaml and run 'helm upgrade': the volume grows in place when its storage class allows expansion (kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion)."
    elif [ -n "$pct" ] && [ "$pct" -ge 75 ] 2>/dev/null; then
      warn "$comp PVC at ${pct}%"
      add_finding "WARN" "disk-low" "$comp" \
        "$comp data volume at ${pct}% full" \
        "Plan to grow it before it fills up: raise ${size_key} and run 'helm upgrade'."
    fi
  done
}

# ---------------------------------------------------------------------------
# 7. Logs scan (a ready pod of each component)
# ---------------------------------------------------------------------------

# As it starts, a pod waits for PostgreSQL, and goes on without Valkey and
# ClickHouse while they are away (#17777). Its log says each round which one it
# waits for, why, and what to check (#12920):
#   Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: ...). Trying again in 20 s.
# The cause ends at the first ". "; what to check starts with "Check".
# Adds a finding for the last such line of the log it is given.
datastore_wait_finding() {
  local comp="$1" log="$2" line datastore address cause check meanwhile
  line=$(printf '%s\n' "$log" \
    | grep -oE "Waiting for (PostgreSQL|Valkey|ClickHouse) at [^ ]+: .* Trying again in [0-9]+ s\." \
    | tail -n 1 || true)
  [ -z "$line" ] && return 0

  datastore=$(printf '%s' "$line" | sed -E 's/^Waiting for ([A-Za-z]+) at .*/\1/')
  address=$(printf '%s' "$line" | sed -E 's/^Waiting for [A-Za-z]+ at ([^ ]+): .*/\1/')
  cause=$(printf '%s' "$line" | sed -E 's/^Waiting for [A-Za-z]+ at [^ ]+: //; s/\. .*$//')
  check=$(printf '%s' "$line" | sed -nE 's/.*\. (Check .*\.) Trying again in [0-9]+ s\.$/\1/p')

  meanwhile="The pod goes on without it until it connects: checks, incidents and paging go on."
  if [ "$datastore" = "PostgreSQL" ]; then
    meanwhile="The pod is live and not ready until it connects."
  fi

  add_finding "CRIT" "service-waiting-for-datastore" "$comp" \
    "$comp is waiting for $datastore at $address: $cause" \
    "${check:-Check that $datastore is running, and read its log.} $meanwhile"
}

# A OneUptime log line without what makes each one unique (#12829): the time
# and request reference LOG_FORMAT=text puts before the message, or, from a
# LOG_FORMAT=json line, all but its level and message (whose keys, such as
# error.class, are no words of the line). The same error repeated is then one
# pattern. Any other line is printed as it is.
strip_log_prefix() {
  sed -E \
    -e 's/^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]+)?Z (TRACE|DEBUG|INFO|WARN|ERROR|FATAL)( \[ref [0-9a-f]{8}\])? /\2 /' \
    -e 's/^\{"time":"[^"]*","level":"([A-Z]+)",("service":"[^"]*",)?"message":"(([^"\\]|\\.)*)".*$/\1 \3/'
}

check_logs() {
  section "Application logs (last ${LOG_LOOKBACK_LINES} lines)"
  if [ "$ACCESS_LOGS" = "no" ]; then
    not_allowed "read pod logs"
    return
  fi
  # Each component of OneUptime's pods, from their app labels (#12811):
  # nginx, ingest, the telemetry writer, the critical workers (#12914), each
  # probe and the datastores too, where a list written here missed some and
  # named one long gone.
  if ! oneuptime_pods_listed; then
    skipped "Not checked: OneUptime's pods could not be listed."
    return
  fi
  local components comp
  components=$(oneuptime_components)
  for comp in $components; do
    local pod
    pod=$(component_ready_pod "$comp")
    [ -z "$pod" ] && continue

    # A log that could not be read is not a log without errors.
    local log errs
    if ! log=$(kc logs "$pod" --tail="$LOG_LOOKBACK_LINES" 2>"$KUBE_ERR_FILE"); then
      if kube_refused; then
        ACCESS_LOGS=no
        refused_access "read pod logs" "get pods --subresource=log" "$LOGS_CHECKS" "$(kube_error)"
        return
      fi
      could_not "logs-unchecked" "$comp" "read the $comp log ($pod)"
      continue
    fi
    datastore_wait_finding "$comp" "$log"

    errs=$(printf '%s\n' "$log" \
      | strip_log_prefix \
      | grep -iE "error|timeout|econnrefused|slow query|stalled|out of memory" \
      | grep -viE "no error|errorhandler|errorboundary" \
      | sort | uniq -c | sort -rn | head -n 5 || true)

    if [ -z "$errs" ]; then
      ok "$comp ($pod): no notable errors in last ${LOG_LOOKBACK_LINES} lines"
    else
      warn "$comp ($pod): repeated error patterns:"
      echo "$errs" | sed 's/^/      /'
      # Heuristic findings.
      if echo "$errs" | grep -qi "ECONNREFUSED"; then
        add_finding "WARN" "log-connection-refused" "$comp" \
          "Connection refused errors in $comp logs" \
          "Identify the unreachable service from the logs. Common targets: postgres, clickhouse, valkey — check those pods are Running."
      fi
      if echo "$errs" | grep -qi "timeout"; then
        add_finding "WARN" "log-timeouts" "$comp" \
          "Timeout errors in $comp logs" \
          "Check whether the slow dependency is the database (see Postgres/Clickhouse sections) or an external HTTP target."
      fi
      if echo "$errs" | grep -qi "slow query"; then
        add_finding "WARN" "log-slow-queries" "$comp" \
          "Slow query warnings in $comp logs" \
          "Cross-reference timestamps with the Postgres pg_stat_activity or Clickhouse query_log output above to identify the offending query."
      fi
      if echo "$errs" | grep -qiE "out of memory|JavaScript heap"; then
        add_finding "CRIT" "log-out-of-memory" "$comp" \
          "Out-of-memory errors in $comp logs" \
          "Raise the memory limit for $comp in values.yaml (resources.limits.memory), and run helm upgrade: it caps what the pod uses."
      fi
    fi
  done
}

# ---------------------------------------------------------------------------
# 7b. --logs: the errors every OneUptime pod logged (#12811)
# ---------------------------------------------------------------------------

# How many of each component's errors --logs shows: its last ones.
LOGS_ERRORS_SHOWN=10

# The errors of a container's log, as kubectl logs --timestamps prints it: a
# line "N|<how many>", then the last LOGS_ERRORS_SHOWN of them, a line each,
# "<time>|<who>|<line>": the time kubelet gave it to the nanosecond, to sort
# by; $1, who logged it; and the line, after that time unless it starts with
# a time of its own (OneUptime's, nginx's, PostgreSQL's, ClickHouse's), as
# npm run doctor -- --logs shows a line. A line is an error when it says so
# in the words crash_cause looks for (ERROR_WORDS), and is no stack frame. A
# LOG_FORMAT=json line reads as its level, reference and message (#12829),
# whose keys are no words of the line.
log_errors_of() {
  sed -E \
    -e 's/^([^ ]+ )\{"time":"[^"]*","level":"([A-Z]+)",("service":"[^"]*",)?"message":"(([^"\\]|\\.)*)","reference":"([^"]*)".*$/\1\2 [ref \6] \4/' \
    -e 's/^([^ ]+ )\{"time":"[^"]*","level":"([A-Z]+)",("service":"[^"]*",)?"message":"(([^"\\]|\\.)*)".*$/\1\2 \4/' \
  | awk -v who="$1" -v most="$LOGS_ERRORS_SHOWN" '
    BEGIN { most = most + 0 }
    {
      time = $1
      text = substr($0, length(time) + 2)
      if (text ~ /^[ \t]+at /) next
      if ((" " tolower(text) " ") !~ /[^a-z0-9_](error|fatal|exception|panic|failed|unhandled)[^a-z0-9_]/) next
      # kubelet leaves out the trailing zeros of a fraction of a second.
      fraction = ""
      if (substr(time, 20, 1) == ".") { fraction = substr(time, 21); sub(/[^0-9].*$/, "", fraction) }
      key = substr(time, 1, 19) "." substr(fraction "000000000", 1, 9)
      if (text !~ /^[0-9][0-9][0-9][0-9][^0-9][0-9][0-9][^0-9][0-9][0-9][T ][0-9][0-9]:[0-9][0-9]:[0-9][0-9]/) {
        if (substr(time, 11, 1) == "T") text = substr(time, 1, 10) " " substr(time, 12, 8) " UTC  " text
        else text = time "  " text
      }
      count++
      kept[count % most] = key "|" who "|" substr(text, 1, 300)
    }
    END {
      print "N|" count + 0
      for (i = (count > most ? count - most + 1 : 1); i <= count; i++) print kept[i % most]
    }'
}

# What read_log_errors found of a component's containers: their errors, as
# log_errors_of gives them without the count, and how many there were.
LOG_ERRORS=""
LOG_ERRORS_COUNT=0

# Reads the errors of a container's log for --logs into LOG_ERRORS.
# $1 = who logged it, as shown; $2 = pod; $3 = container; $4 = previous for
# the run a restart replaced. Fails when Kubernetes refused it, said once.
read_log_errors() {
  local who="$1" pod="$2" container="$3" previous="${4:-}" errors count why failed=0
  # Read as it comes, never held whole: a busy nginx logs hundreds of
  # megabytes in a day. Under pipefail the pipe fails when kubectl does.
  if [ "$previous" = previous ]; then
    errors=$(kc logs "$pod" -c "$container" --previous --timestamps --since="$LOGS_SINCE" 2>"$KUBE_ERR_FILE" | log_errors_of "$who") || failed=$?
  else
    errors=$(kc logs "$pod" -c "$container" --timestamps --since="$LOGS_SINCE" 2>"$KUBE_ERR_FILE" | log_errors_of "$who") || failed=$?
  fi
  if [ "$failed" -ne 0 ]; then
    if kube_refused; then
      ACCESS_LOGS=no
      refused_access "read pod logs" "get pods --subresource=log" "$LOGS_CHECKS" "$(kube_error)"
      return 1
    fi
    why=$(kube_error)
    # The kubelet keeps one run before the last, while the pod lives.
    if [ "$previous" = previous ] && printf '%s' "$why" | grep -q 'not found'; then
      return 0
    fi
    info "Could not read the log of $who: ${why:-kubectl gave no reason}"
    return 0
  fi
  count=$(printf '%s\n' "$errors" | sed -n '1s/^N|//p')
  LOG_ERRORS_COUNT=$((LOG_ERRORS_COUNT + ${count:-0}))
  LOG_ERRORS=$(printf '%s\n%s' "$LOG_ERRORS" "$(printf '%s\n' "$errors" | sed '1d')")
}

# --logs: the errors each of OneUptime's pods logged in the window, of every
# container (init containers too) and of the run a restart replaced, whose
# log says why it stopped. The last LOGS_ERRORS_SHOWN of each component,
# each line with its pod and its time, as npm run doctor -- --logs shows
# each service's on Docker Compose.
check_recent_errors() {
  [ "$SHOW_LOGS" = 1 ] || return 0
  local window
  window=$(logs_window_words "$LOGS_SINCE")
  section "Errors logged ${window}${LOGS_COMPONENT:+ by $LOGS_COMPONENT}"
  if [ "$ACCESS_LOGS" = "no" ]; then
    not_allowed "read pod logs"
    return
  fi
  if ! oneuptime_pods_listed; then
    skipped "Not read: OneUptime's pods could not be listed."
    return
  fi
  local components
  components=$(oneuptime_components "$LOGS_COMPONENT")
  if [ -z "$components" ]; then
    local known
    known=$(oneuptime_components | tr '\n' ' ' | sed 's/ $//; s/ /, /g')
    skipped "No OneUptime pod is of component $LOGS_COMPONENT. Its components: ${known:-none}."
    add_finding "SKIP" "logs-component-unknown" "logs" \
      "No OneUptime pod is of component $LOGS_COMPONENT, so no log was read" \
      "Run it again with --component and one of: ${known:-none}."
    return
  fi
  local comp containers pod container restarts waiting who pods_read
  for comp in $components; do
    LOG_ERRORS=""
    LOG_ERRORS_COUNT=0
    # Each container of the component's pods: pod|container|restarts|waiting
    # reason|who, who being the pod for its first container, the pod and
    # the container for an init container or another.
    containers=$(printf '%s\n' "$ONEUPTIME_POD_LINES" | awk -F'|' -v component="$comp" '
      $1 == "P" { ours = ($6 == component); pod = $2; first = 1; next }
      !ours { next }
      $1 == "C" && first { print pod "|" $2 "|" $3 "|" $4 "|" pod; first = 0; next }
      $1 == "I" || $1 == "C" { print pod "|" $2 "|" $3 "|" $4 "|" pod "/" $2 }')
    pods_read=$(printf '%s\n' "$containers" | cut -d '|' -f 1 | grep -v '^$' | sort -u | wc -l | tr -d ' ')
    while IFS='|' read -r pod container restarts waiting who; do
      [ -n "$container" ] || continue
      # One that waits to start and never ran has no log yet. One that
      # waits to start again (CrashLoopBackOff) shows its last run's.
      if [ -z "$waiting" ] || [ "${restarts:-0}" != 0 ]; then
        read_log_errors "$who" "$pod" "$container" || return
      fi
      # The run a restart replaced, while the container runs again.
      if [ -z "$waiting" ] && [ "${restarts:-0}" != 0 ]; then
        read_log_errors "$who (previous)" "$pod" "$container" previous || return
      fi
    done <<EOF
$containers
EOF
    local pods_word="pods"
    [ "$pods_read" = 1 ] && pods_word="pod"
    if [ "$LOG_ERRORS_COUNT" -eq 0 ]; then
      ok "$comp ($pods_read $pods_word): no errors"
      continue
    fi
    if [ "$LOG_ERRORS_COUNT" -gt "$LOGS_ERRORS_SHOWN" ]; then
      warn "$comp ($pods_read $pods_word): $LOG_ERRORS_COUNT errors, the last $LOGS_ERRORS_SHOWN:"
    elif [ "$LOG_ERRORS_COUNT" -eq 1 ]; then
      warn "$comp ($pods_read $pods_word): 1 error:"
    else
      warn "$comp ($pods_read $pods_word): $LOG_ERRORS_COUNT errors:"
    fi
    printf '%s\n' "$LOG_ERRORS" | grep -v '^$' | LC_ALL=C sort -t '|' -k 1,1 | tail -n "$LOGS_ERRORS_SHOWN" \
      | awk -F'|' '{ print "      " $2 "  " substr($0, length($1) + length($2) + 3) }'
  done
  note "To read the logs whole: $(kubectl_words) logs -n $NAMESPACE -l appname=oneuptime --all-containers --prefix --timestamps --since=$LOGS_SINCE --tail=-1"
}

# ---------------------------------------------------------------------------
# 8. Autoscaling
# ---------------------------------------------------------------------------

check_autoscaling() {
  section "Autoscaling (HPA / KEDA)"
  local hpa
  if ! hpa=$(kc get hpa 2>"$KUBE_ERR_FILE"); then
    if kube_refused; then
      refused_access "list HorizontalPodAutoscalers" "list horizontalpodautoscalers.autoscaling" "the HorizontalPodAutoscalers" "$(kube_error)"
    else
      could_not "autoscaling-unchecked" "autoscaling" "list the HorizontalPodAutoscalers"
    fi
    hpa=""
  fi
  if [ -n "$hpa" ]; then
    echo "$hpa" | sed 's/^/    /'
    # Look for HPAs at maxReplicas.
    local maxed
    maxed=$(kc get hpa -o jsonpath='{range .items[*]}{.metadata.name}={.status.currentReplicas}/{.spec.maxReplicas}{"\n"}{end}' 2>/dev/null \
      | awk -F'=' '{split($2, a, "/"); if (a[1] == a[2] && a[1] > 0) print $0}')
    if [ -n "$maxed" ]; then
      warn "HPAs at max replicas (cannot scale further):"
      echo "$maxed" | sed 's/^/      /'
      add_finding "WARN" "autoscaling-at-max" "autoscaling" \
        "One or more HPAs are pinned at maxReplicas — cannot scale further" \
        "Raise maxReplicas in values.yaml for the affected component, or investigate why load is sustained at the cap."
    fi
  fi

  local scaledobjects
  scaledobjects=$(kc get scaledobjects 2>/dev/null)
  if [ -n "$scaledobjects" ]; then
    info "KEDA ScaledObjects:"
    echo "$scaledobjects" | sed 's/^/    /'
  fi
}

# ---------------------------------------------------------------------------
# 8b. The gateway Service's external address
#
# A LoadBalancer Service shows EXTERNAL-IP <pending> until something gives it
# an address: a cloud's load balancer, or on bare metal MetalLB, from the pool
# the Service asks for in its address-pool annotation (metalLb.ipAddressPool,
# #12871). Until then nobody reaches OneUptime through it, unless it has
# externalIPs (nginx.service.externalIPs), which count as its addresses.
# ---------------------------------------------------------------------------

check_gateway_address() {
  section "The gateway Service's address"
  local service rc
  service=$(kc get service "${RELEASE}-nginx" \
    -o jsonpath='{.spec.type}|{.status.loadBalancer.ingress[*].ip} {.status.loadBalancer.ingress[*].hostname} {.spec.externalIPs[*]}|{.metadata.annotations.metallb\.io/address-pool} {.metadata.annotations.metallb\.universe\.tf/address-pool}' \
    2>&1)
  rc=$?
  if [ "$rc" -ne 0 ]; then
    case "$service" in
      *NotFound*|*"not found"*)
        info "No Service ${RELEASE}-nginx: the chart's gateway is off (nginx.enabled), so it has no address to check."
        ;;
      *)
        could_not_read "gateway-service-unchecked" "nginx" "the Service ${RELEASE}-nginx, so this does not check its address" "$(printf '%s\n' "$service" | head -n1)"
        ;;
    esac
    return
  fi

  local type addresses pools pool
  IFS='|' read -r type addresses pools <<EOF
$service
EOF
  addresses=$(printf '%s' "$addresses" | awk '{$1=$1; print}')
  pool=$(printf '%s' "$pools" | awk '{print $1}')

  if [ "$type" != "LoadBalancer" ]; then
    info "The Service ${RELEASE}-nginx is ${type:-of no type}, so it has no external address of its own to check."
    return
  fi
  if [ -n "$addresses" ]; then
    if [ -n "$pool" ]; then
      ok "The Service ${RELEASE}-nginx has the external address ${addresses}, from the MetalLB pool ${pool}"
    else
      ok "The Service ${RELEASE}-nginx has the external address ${addresses}"
    fi
    return
  fi

  local describe="kubectl describe service ${RELEASE}-nginx --namespace ${NAMESPACE}"
  if [ -n "$pool" ]; then
    warn "The Service ${RELEASE}-nginx has no external address yet (EXTERNAL-IP <pending>): MetalLB has given it none from the pool ${pool}"
    add_finding "WARN" "gateway-address-pending" "nginx" \
      "The Service ${RELEASE}-nginx has no external address yet (EXTERNAL-IP <pending>), so nobody reaches OneUptime through it: MetalLB has given it none from the pool ${pool}." \
      "${describe} shows MetalLB's reason. Check that MetalLB runs, and that the pool ${pool} exists and has an address no other Service holds (kubectl get ipaddresspools --all-namespaces). The chart creates that pool from metalLb.ipAddressPool.addresses: see \"MetalLB\" in the chart's docs/configuration.md."
    return
  fi
  warn "The Service ${RELEASE}-nginx has no external address yet (EXTERNAL-IP <pending>)"
  add_finding "WARN" "gateway-address-pending" "nginx" \
    "The Service ${RELEASE}-nginx has no external address yet (EXTERNAL-IP <pending>), so nobody reaches OneUptime through it." \
    "${describe} shows why. In a cloud, the cloud's load balancer gives it one. On bare metal, or a cluster without a load balancer, nothing does: install MetalLB and set metalLb.ipAddressPool (see \"MetalLB\" in the chart's docs/configuration.md), or set nginx.service.type to NodePort. Then run helm upgrade."
}

# ---------------------------------------------------------------------------
# 9a. How visitors reach OneUptime
#
# With the release's Ingress (ingress.enabled, #12855), OneUptime reads each
# visitor's address trustedProxyHops entries in from the end of
# X-Forwarded-For, one for each proxy in front of the app that adds to it:
# the gateway, and the ingress controller in front of it (two for Google's
# load balancers). With fewer, everyone who comes through the controller is
# one visitor to OneUptime: one person's failed sign-ins lock out the others,
# and IP allowlists match nobody. While the gateway's own Service also takes
# visitors from outside the cluster, it is a second way in around the
# controller, and past one entry a visitor who comes in there writes the one
# OneUptime reads. ingress-nginx refuses a request body over 1 MB unless the
# Ingress says otherwise. Tests/Ops/DiagnoseRouting.test.js runs it with a
# fake kubectl.
# ---------------------------------------------------------------------------

# How many entries an ingress controller of class $1 adds to X-Forwarded-For,
# or nothing for a class this script does not know (as the chart's
# oneuptime.ingress.appendedEntries).
ingress_class_entries() {
  case "$1" in
    nginx|traefik|alb) echo 1 ;;
    gce|gce-internal) echo 2 ;;
  esac
}

# A body size as nginx reads it (512k, 50m, 1g, 1048576) in bytes, 0 for no
# limit; nothing for what it cannot read.
size_in_bytes() {
  printf '%s\n' "$1" | awk '{
    v = tolower($0)
    if (v ~ /^[0-9]+$/) { printf "%d\n", v }
    else if (v ~ /^[0-9]+k$/) { printf "%d\n", v * 1024 }
    else if (v ~ /^[0-9]+m$/) { printf "%d\n", v * 1048576 }
    else if (v ~ /^[0-9]+g$/) { printf "%d\n", v * 1073741824 }
  }'
}

# Judges TRUSTED_PROXY_HOPS for visitors who come in through a proxy of yours
# (an ingress controller, or a Gateway) that forwards to the Service $1 and
# adds $2 entries to X-Forwarded-For (empty: not known, so at least 1). The
# rest are words for what it says: $3 the object people come in through ("the
# Ingress"), $4 the proxy as the reader knows it ("your ingress controller"),
# $5 the proxy again ("the controller"), $6 the proxy with what kind it is,
# $7 where the chart takes the count from ("from ingress.className"), and $8
# the findings' area. Behind the gateway, it also says whether the gateway's
# own Service is a second way in around the proxy.
judge_visitor_hops() {
  local backend="$1" entries="$2" front="$3" yours="$4" the_proxy="$5" \
    described="$6" sets_from="$7" area="$8"

  # Each read keeps kubectl's error (#13100): what does not exist is said,
  # and what could not be read is a check that could not run.
  local why

  # The gateway's own Service, when the proxy forwards to it.
  local through_gateway="" exposed="" gateway_type="" gateway_ips=""
  if [ "$backend" = "${RELEASE}-nginx" ]; then
    through_gateway=1
    local gateway
    if ! gateway=$(kc get service "${RELEASE}-nginx" -o jsonpath='{.spec.type}|{.spec.externalIPs}' 2>"$KUBE_ERR_FILE"); then
      why=$(kube_error)
      case "$why" in
        *NotFound*|*"not found"*)
          info "No Service ${RELEASE}-nginx, which ${front} forwards to, so this does not check TRUSTED_PROXY_HOPS"
          ;;
        *)
          could_not_read "trusted-proxy-hops-unchecked" "$area" "the Service ${RELEASE}-nginx ${front} forwards to, so TRUSTED_PROXY_HOPS was not checked" "$why"
          ;;
      esac
      return
    fi
    gateway_type="${gateway%%|*}"
    gateway_ips="${gateway#*|}"
    case "$gateway_type" in
      LoadBalancer|NodePort) exposed=1 ;;
    esac
    if [ -n "$gateway_ips" ] && [ "$gateway_ips" != "$gateway" ]; then
      exposed=1
    fi
  fi

  # TRUSTED_PROXY_HOPS as the app runs with it, a line an entry, VALUE|VALUE
  # FROM: the last entry, which Kubernetes takes when it is set twice.
  # Unset, blank or no whole number, OneUptime uses 1 (EnvironmentConfig's
  # TrustedProxyHops). Empty when it is not known: then no value is stated.
  local hops="" entries_read last value from
  if ! entries_read=$(kc get deployment "${RELEASE}-app" \
    -o jsonpath='{range .spec.template.spec.containers[0].env[?(@.name=="TRUSTED_PROXY_HOPS")]}{.value}|{.valueFrom}{"\n"}{end}' \
    2>"$KUBE_ERR_FILE"); then
    why=$(kube_error)
    case "$why" in
      *NotFound*|*"not found"*)
        info "No Deployment ${RELEASE}-app, so TRUSTED_PROXY_HOPS is not known"
        ;;
      *)
        could_not_read "trusted-proxy-hops-unchecked" "$area" "TRUSTED_PROXY_HOPS from the Deployment ${RELEASE}-app, so it was not checked" "$why"
        ;;
    esac
  else
    last=$(printf '%s\n' "$entries_read" | grep -v '^$' | tail -n 1)
    value="${last%%|*}"
    from="${last#*|}"
    if [ -z "$value" ] && [ -n "$from" ]; then
      info "TRUSTED_PROXY_HOPS comes from a Secret or ConfigMap (valueFrom), which this does not read, so it is not known"
    elif [ -z "$value" ]; then
      hops=1
      info "The Deployment ${RELEASE}-app sets no TRUSTED_PROXY_HOPS, so OneUptime uses its default, 1"
    else
      hops=$(printf '%s\n' "$value" | awk '/^[[:space:]]*[0-9]+(\.0*)?[[:space:]]*$/ { printf "%d\n", $0 + 0 }')
      if [ -z "$hops" ]; then
        hops=1
        info "TRUSTED_PROXY_HOPS is \"${value}\", not a whole number, so OneUptime uses its default, 1"
      fi
    fi
  fi

  local close_it="Point DNS records, the CNAME records of status pages and dashboards on custom domains, probes and OpenTelemetry exporters at ${yours}. Then run helm upgrade with nginx.service.type=ClusterIP and without nginx.service.externalIPs: the chart then sets trustedProxyHops ${sets_from}."
  if [ -n "$exposed" ]; then
    if [ -z "$hops" ]; then
      # Past 1 hop it would be critical, at 1 a warning: said without either.
      warn "${RELEASE}-nginx (${gateway_type}) takes visitors around ${front}"
      add_finding "WARN" "gateway-exposed-around-proxy" "$area" \
        "The gateway's own Service, ${RELEASE}-nginx (${gateway_type}), takes visitors from outside the cluster around ${yours}. With TRUSTED_PROXY_HOPS above 1, whoever connects to it directly chooses the address OneUptime sees; at 1, OneUptime sees everyone who comes through ${the_proxy} at one address." \
        "$close_it"
    elif [ "$hops" -ge 2 ]; then
      crit "${RELEASE}-nginx (${gateway_type}) takes visitors around ${front}, and TRUSTED_PROXY_HOPS is ${hops}"
      add_finding "CRIT" "trusted-proxy-hops-spoofable" "$area" \
        "The gateway's own Service, ${RELEASE}-nginx (${gateway_type}), takes visitors from outside the cluster around ${yours}, and with TRUSTED_PROXY_HOPS at ${hops} whoever connects to it directly chooses the address OneUptime sees: IP allowlists and sign-in limits stop meaning anything." \
        "$close_it"
    else
      warn "${RELEASE}-nginx (${gateway_type}) takes visitors around ${front}"
      add_finding "WARN" "gateway-exposed-around-proxy" "$area" \
        "The gateway's own Service, ${RELEASE}-nginx (${gateway_type}), takes visitors from outside the cluster around ${yours}, so TRUSTED_PROXY_HOPS stays at ${hops} and OneUptime sees everyone who comes through ${the_proxy} at one address." \
        "$close_it"
    fi
  else
    local needed at_least=""
    if [ -z "$entries" ]; then
      entries=1
      at_least="at least "
    fi
    needed=$((entries + ${through_gateway:-0}))
    if [ -z "$hops" ]; then
      # Said above: not known, or could not be read.
      :
    elif [ "$hops" -lt "$needed" ]; then
      warn "TRUSTED_PROXY_HOPS is ${hops}, below the ${at_least}${needed} ${front} needs"
      add_finding "WARN" "trusted-proxy-hops-too-low" "$area" \
        "TRUSTED_PROXY_HOPS is ${hops}, below the ${at_least}${needed} that visitors who come through ${described} need, so OneUptime sees them all at one address: one visitor's failed sign-ins lock out the others, and IP allowlists match nobody." \
        "Remove trustedProxyHops from your Helm values so the chart sets it ${sets_from}, or set it to ${needed} (1 more for each proxy or CDN in front of ${the_proxy}), and make the gateway's Service internal (nginx.service.type ClusterIP). Then run helm upgrade."
    else
      ok "TRUSTED_PROXY_HOPS is ${hops} behind ${front}${gateway_type:+, and ${RELEASE}-nginx is internal (${gateway_type})}"
    fi
  fi
}

check_routing() {
  section "How visitors reach OneUptime"
  local ingress status
  ingress=$(kc get ingress "${RELEASE}-ingress" \
    -o jsonpath='{.spec.ingressClassName}|{.metadata.annotations.kubernetes\.io/ingress\.class}|{.spec.rules[0].http.paths[0].backend.service.name}|{.metadata.annotations.nginx\.ingress\.kubernetes\.io/proxy-body-size}|{.metadata.annotations.nginx\.org/client-max-body-size}' \
    2>&1)
  status=$?
  if [ "$status" -ne 0 ]; then
    case "$ingress" in
      *NotFound*|*"not found"*)
        info "No Ingress ${RELEASE}-ingress: visitors come in through the gateway's Service, ${RELEASE}-nginx."
        ;;
      *)
        could_not_read "ingress-unchecked" "ingress" "the Ingress ${RELEASE}-ingress, so this does not check it" "$(printf '%s\n' "$ingress" | head -n1)"
        ;;
    esac
    return
  fi

  local class annotated_class backend body_size f5_body_size
  IFS='|' read -r class annotated_class backend body_size f5_body_size <<EOF
$ingress
EOF
  class="${class:-$annotated_class}"
  # No apostrophe inside ${...:-...}: bash would read it as an open quote.
  local class_words="ingress class ${class}"
  if [ -z "$class" ]; then
    class_words="the cluster's default ingress class"
  fi
  step "Ingress ${RELEASE}-ingress: ${class_words}, to the Service ${backend:-(none)}"

  judge_visitor_hops "$backend" "$(ingress_class_entries "$class")" \
    "the Ingress" "your ingress controller" "the controller" \
    "your ingress controller (${class_words})" "from ingress.className" "ingress"

  # ingress-nginx refuses bodies over 1m unless the Ingress says (the chart
  # says 50m for className nginx); F5's controller reads its own annotation.
  if [ "$class" = "nginx" ]; then
    local limit="${body_size:-$f5_body_size}"
    local bytes
    bytes=$(size_in_bytes "${limit:-1m}")
    if [ -z "$bytes" ]; then
      info "Could not read the Ingress's body size limit, ${limit}"
    elif [ "$bytes" -ne 0 ] && [ "$bytes" -lt 52428800 ]; then
      local which_limit="its default, with no proxy-body-size annotation"
      if [ -n "$limit" ]; then
        which_limit="its proxy-body-size annotation"
      fi
      warn "The Ingress lets ingress-nginx refuse request bodies over ${limit:-1m}"
      add_finding "WARN" "ingress-body-size-limit" "ingress" \
        "The Ingress lets ingress-nginx refuse request bodies over ${limit:-1m} (${which_limit}): OpenTelemetry batches, profiles and attachments over it fail with HTTP 413 before they reach OneUptime." \
        "Set nginx.ingress.kubernetes.io/proxy-body-size to 50m in ingress.annotations, or remove it from your Helm values so the chart sets it for className nginx. Then run helm upgrade."
    elif [ "$bytes" -eq 0 ]; then
      ok "The Ingress lets ingress-nginx pass request bodies of any size"
    else
      ok "The Ingress lets ingress-nginx pass request bodies of up to ${limit}"
    fi
  fi
}

# ---------------------------------------------------------------------------
# 9b. Gateway API routes
#
# With gatewayApi.enabled (#12867) people come in through a Gateway of yours,
# by the release's routes: the HTTPRoute <release>-http, and when they are on
# <release>-custom-domains and the GRPCRoute <release>-otlp-grpc. A route takes
# visitors only once the controller of each Gateway it attaches to has
# accepted it (Accepted) and found the Service it forwards to (ResolvedRefs),
# which the route's status says, Gateway by Gateway. Behind the Gateway, the
# hop count and the gateway's own Service are judged as behind an Ingress.
# Tests/Ops/DiagnoseGatewayRoutes.test.js runs it with a fake kubectl.
# ---------------------------------------------------------------------------

# What the reasons Gateway API gives for a route it refuses mean.
route_reason_words() {
  case "$1" in
    NotAllowedByListeners) echo "no listener of the Gateway takes routes from namespace ${NAMESPACE}: a listener's allowedRoutes must let it attach (from: All, or a selector that matches it)" ;;
    NoMatchingListenerHostname) echo "no listener of the Gateway takes the route's names: give the Gateway a listener for them, or set gatewayApi.hostnames to names a listener takes" ;;
    NoMatchingParent) echo "the Gateway has no listener with the sectionName or port the route names in its parentRefs" ;;
    UnsupportedValue) echo "the Gateway does not support something the route sets, such as gatewayApi.timeouts" ;;
    BackendNotFound) echo "the Service the route forwards to does not exist" ;;
    RefNotPermitted) echo "the route forwards to a Service in another namespace, which a ReferenceGrant there has to allow" ;;
    InvalidKind) echo "the route forwards to something the Gateway cannot forward to" ;;
    UnsupportedProtocol) echo "the Gateway cannot speak the protocol of the port the route forwards to" ;;
    Pending) echo "the Gateway's controller has not settled the route yet" ;;
    *) echo "the Gateway's controller explains it in the route's status" ;;
  esac
}

# Reports how each Gateway the route $2 (kind $1: httproute or grpcroute)
# attaches to has taken it. A route that is not there is said so, unless $3
# is "optional": the chart renders that one only when its value is on.
check_route_status() {
  local kind="$1" name="$2" optional="${3:-}"
  local label="HTTPRoute"
  if [ "$kind" = "grpcroute" ]; then
    label="GRPCRoute"
  fi
  local describe="kubectl describe ${kind} ${name} --namespace ${NAMESPACE}"

  local parents rc
  parents=$(kc get "$kind" "$name" \
    -o jsonpath='{range .status.parents[*]}{.parentRef.name}|{.conditions[?(@.type=="Accepted")].status}|{.conditions[?(@.type=="Accepted")].reason}|{.conditions[?(@.type=="ResolvedRefs")].status}|{.conditions[?(@.type=="ResolvedRefs")].reason}{"\n"}{end}' \
    2>&1)
  rc=$?
  if [ "$rc" -ne 0 ]; then
    case "$parents" in
      *NotFound*|*"not found"*|*"doesn't have a resource type"*)
        if [ "$optional" != "optional" ]; then
          info "No ${label} ${name}"
        fi
        ;;
      *)
        could_not_read "gateway-route-unchecked" "gateway-api" "the ${label} ${name}, so this does not check it" "$(printf '%s\n' "$parents" | head -n1)"
        ;;
    esac
    return
  fi

  if [ -z "$parents" ]; then
    warn "No Gateway has taken the ${label} ${name}"
    add_finding "WARN" "gateway-route-unattached" "gateway-api" \
      "No Gateway has taken the ${label} ${name}: its status names none, so no controller routes anyone by it. gatewayApi.parentRefs may name a Gateway that does not exist, or one whose controller is not running." \
      "Check that kubectl get gateways --all-namespaces lists the Gateway gatewayApi.parentRefs names, and that it is PROGRAMMED. ${describe} shows the route as the cluster has it."
    return
  fi

  local gateway accepted accepted_reason resolved resolved_reason
  while IFS='|' read -r gateway accepted accepted_reason resolved resolved_reason; do
    [ -n "${gateway}${accepted}${resolved}" ] || continue
    if [ "$accepted" = "False" ]; then
      crit "The Gateway ${gateway} refuses the ${label} ${name}: ${accepted_reason:-no reason given}"
      add_finding "CRIT" "gateway-route-refused" "gateway-api" \
        "The Gateway ${gateway} refuses the ${label} ${name} (Accepted False, ${accepted_reason:-no reason given}), so nobody reaches OneUptime that way: $(route_reason_words "$accepted_reason")." \
        "${describe} gives the Gateway's own words. Then set gatewayApi.parentRefs and gatewayApi.hostnames to a listener and names the Gateway takes, or change the Gateway, and run helm upgrade."
    elif [ "$resolved" = "False" ]; then
      crit "The Gateway ${gateway} cannot reach the Service the ${label} ${name} forwards to: ${resolved_reason:-no reason given}"
      add_finding "CRIT" "gateway-route-backend-unresolved" "gateway-api" \
        "The Gateway ${gateway} accepts the ${label} ${name} but cannot reach the Service it forwards to (ResolvedRefs False, ${resolved_reason:-no reason given}), so it answers every request with an error: $(route_reason_words "$resolved_reason")." \
        "${describe} gives the Gateway's own words; kubectl get services --namespace ${NAMESPACE} lists the Services the chart made."
    elif [ "$accepted" = "True" ]; then
      ok "The Gateway ${gateway} takes the ${label} ${name}"
    else
      warn "The Gateway ${gateway} has not accepted the ${label} ${name} yet (${accepted:-no Accepted condition}${accepted_reason:+, ${accepted_reason}})"
      add_finding "WARN" "gateway-route-pending" "gateway-api" \
        "The Gateway ${gateway} has not accepted the ${label} ${name} yet (${accepted:-no Accepted condition}${accepted_reason:+, ${accepted_reason}}), so nobody may reach OneUptime that way." \
        "Run diagnose again in a minute. If it stays, ${describe} gives the Gateway's own words."
    fi
  done <<EOF
$parents
EOF
}

check_gateway_routes() {
  section "Gateway API routes"
  local backend rc
  backend=$(kc get httproute "${RELEASE}-http" -o jsonpath='{.spec.rules[0].backendRefs[0].name}' 2>&1)
  rc=$?
  if [ "$rc" -ne 0 ]; then
    case "$backend" in
      *"doesn't have a resource type"*)
        info "This cluster serves no Gateway API routes (no HTTPRoute resource type), so OneUptime has none."
        ;;
      *NotFound*|*"not found"*)
        info "No HTTPRoute ${RELEASE}-http: people do not come in through Gateway API routes (gatewayApi.enabled)."
        ;;
      *)
        could_not_read "gateway-routes-unchecked" "gateway-api" "the HTTPRoute ${RELEASE}-http, so this does not check the routes" "$(printf '%s\n' "$backend" | head -n1)"
        ;;
    esac
    return
  fi
  step "HTTPRoute ${RELEASE}-http: to the Service ${backend:-(none)}"

  check_route_status httproute "${RELEASE}-http"
  check_route_status httproute "${RELEASE}-custom-domains" optional
  check_route_status grpcroute "${RELEASE}-otlp-grpc" optional

  # A Gateway adds the visitor's address to X-Forwarded-For, as an ingress
  # controller does (GKE's adds its load balancer's too).
  judge_visitor_hops "$backend" 1 \
    "the Gateway" "your Gateway" "the Gateway" \
    "your Gateway" "for a Gateway, with gatewayApi.extraProxyHops" "gateway-api"
}

# ---------------------------------------------------------------------------
# 9. Ingress / Nginx
# ---------------------------------------------------------------------------

check_ingress() {
  section "Ingress / Nginx"
  local pod
  pod=$(first_ready_pod "app=${RELEASE}-nginx")
  if [ -z "$pod" ]; then
    # An Ingress, a Gateway or a load balancer of yours fronts the release:
    # what it lets through was checked from the app pod (#12976).
    if [ "$ADDRESS_CHECK_RAN" = "true" ]; then
      info "No nginx pod found: an ingress controller or load balancer of your cluster fronts the release. WebSockets, request bodies of 50 MB and OTLP over gRPC through it were checked under \"The address people open\" above."
    else
      info "No nginx pod found — may be using cluster ingress controller. Skipping."
    fi
    return
  fi
  step "pod: $pod"
  if [ "$ACCESS_LOGS" = "no" ]; then
    not_allowed "read pod logs"
    return
  fi

  local log errs
  if ! log=$(kc logs "$pod" --tail=2000 2>"$KUBE_ERR_FILE"); then
    if kube_refused; then
      ACCESS_LOGS=no
      refused_access "read pod logs" "get pods --subresource=log" "$LOGS_CHECKS" "$(kube_error)"
    else
      could_not "nginx-log-unchecked" "nginx" "read nginx's access log ($pod)"
    fi
    return
  fi
  errs=$(printf '%s\n' "$log" \
    | grep -E "\" 5[0-9]{2} | \" 499 " \
    | awk '{print $9}' | sort | uniq -c | sort -rn | head -n 5)
  if [ -n "$errs" ]; then
    warn "5xx/499 responses (count | status):"
    echo "$errs" | sed 's/^/      /'
    local total_5xx
    total_5xx=$(echo "$errs" | awk '{s+=$1} END{print s+0}')
    if [ "$total_5xx" -ge 50 ]; then
      add_finding "WARN" "nginx-errors" "nginx" \
        "$total_5xx 5xx/499 responses in last 2000 log lines" \
        "Trace 5xx to the upstream service (app/probe/api). 499 = client disconnected before response, usually means app is too slow — check app pod CPU and DB queries."
    fi
  else
    ok "No notable 5xx/499 spikes in nginx access log"
  fi
}

# ---------------------------------------------------------------------------
# 9c. OTLP over gRPC port (#13104)
#
# The gateway takes OTLP over gRPC without TLS on the otlp-grpc port of its
# Service (<release>-nginx, nginx.ports.otlpGrpc, 4317 by default; #12977).
# As `npm run doctor` does on Docker Compose (Scripts/Install/OtlpGrpcCheck.js),
# this asks it from inside the app pod as an exporter with TLS off does:
# HTTP/2 with prior knowledge, a POST of one empty message to
# /opentelemetry.proto.collector.trace.v1.TraceService/Export, with no
# ingestion key. Any grpc-status in the answer counts as answered. When
# nginx.proxyProtocol.enabled is on (NGINX_PROXY_PROTOCOL=true), the
# in-cluster connection opens with PROXY UNKNOWN. When the Service also has
# an external address and node is installed here, a second request from this
# computer checks whether exporters outside the cluster get through. Nothing
# is reported when the port is closed on purpose (nginx.ports.otlpGrpc: null
# or nginx.enabled: false).
# ---------------------------------------------------------------------------

# Run with node inside the app pod (mode "cluster") and, when the Service
# has an external address and node is on PATH, on this computer (mode
# "from-here"). Holds Scripts/Install/OtlpGrpcCheck.js between its BEGIN and
# END lines, as Scripts/Install/DiagnoseServerScript.js writes it. Edit that
# file, then run DiagnoseServerScript.js --write.
OTLP_GRPC_CHECK_SCRIPT='
const clean = (text) => String(text || "").replace(/[|\r\n]+/g, " ").replace(/\s+/g, " ").trim();
/* BEGIN otlpGrpcCheck: Scripts/Install/OtlpGrpcCheck.js, written by Scripts/Install/DiagnoseServerScript.js. Edit it, then run it with --write. */
const otlpGrpcModule = (() => {
const module = { exports: {} };
((require, module, exports) => {
"use strict";
const http2 = require("http2");
const net = require("net");
const SETTING = "ONEUPTIME_OTLP_GRPC_PORT";
const CONFIG_FILE = "config.env";
const TRACE_EXPORT_PATH = "/opentelemetry.proto.collector.trace.v1.TraceService/Export";
const ASK_TIMEOUT_MS = 5000;
const PORT_NUMBER = /^\d{1,5}$/;
const EMPTY_MESSAGE = Buffer.from([0, 0, 0, 0, 0]);
const PROXY_PROTOCOL_HEADER = "PROXY UNKNOWN\r\n";
const GRPC_STATUS_NAMES = {
    0: "OK",
    3: "INVALID_ARGUMENT",
    7: "PERMISSION_DENIED",
    8: "RESOURCE_EXHAUSTED",
    12: "UNIMPLEMENTED",
    13: "INTERNAL",
    14: "UNAVAILABLE",
    16: "UNAUTHENTICATED",
};
const DOCS_URL = "https://oneuptime.com/docs/installation/docker-compose#send-otlp-over-grpc";
const KUBERNETES_DOCS_SECTION = "Send OTLP over gRPC";
const KUBERNETES_DOCS_REF = `See "${KUBERNETES_DOCS_SECTION}" in the chart\x27s docs/configuration.md.`;
const KUBERNETES_PORT_NAME = "otlp-grpc";
const EXTERNAL_HOST_PATTERN = /^([0-9A-Fa-f:]+|[A-Za-z0-9.-]+)$/;
const isOff = (value) => {
    return ["off", "false", "no", "0"].includes(String(value || "")
        .replace(/\s/g, "")
        .toLowerCase());
};
const kubernetesOtlpGrpcServiceOf = (service) => {
    if (!service || typeof service !== "object" || !service.spec) {
        return null;
    }
    const ports = Array.isArray(service.spec.ports) ? service.spec.ports : [];
    const entry = ports.find((item) => {
        return item && item.name === KUBERNETES_PORT_NAME;
    });
    if (!entry) {
        return null;
    }
    const portText = String(entry.port === undefined ? "" : entry.port).trim();
    if (!PORT_NUMBER.test(portText) ||
        Number(portText) === 0 ||
        Number(portText) > 65535) {
        return null;
    }
    const ingress = service.status &&
        service.status.loadBalancer &&
        Array.isArray(service.status.loadBalancer.ingress)
        ? service.status.loadBalancer.ingress
        : [];
    const externalIps = Array.isArray(service.spec.externalIPs)
        ? service.spec.externalIPs
        : [];
    const candidates = [];
    for (const item of ingress) {
        if (item && typeof item.ip === "string" && item.ip.trim()) {
            candidates.push(item.ip.trim());
        }
        if (item && typeof item.hostname === "string" && item.hostname.trim()) {
            candidates.push(item.hostname.trim());
        }
    }
    for (const ip of externalIps) {
        if (typeof ip === "string" && ip.trim()) {
            candidates.push(ip.trim());
        }
    }
    const externalAddress = candidates.find((value) => {
        return EXTERNAL_HOST_PATTERN.test(value);
    }) || null;
    return {
        port: Number(portText),
        externalAddress: externalAddress,
    };
};
const kubernetesOtlpGrpcEnvOf = (workload) => {
    const containers = workload &&
        workload.spec &&
        workload.spec.template &&
        workload.spec.template.spec &&
        Array.isArray(workload.spec.template.spec.containers)
        ? workload.spec.template.spec.containers
        : workload && workload.spec && Array.isArray(workload.spec.containers)
            ? workload.spec.containers
            : [];
    const values = {};
    for (const container of containers) {
        for (const variable of (container && container.env) || []) {
            if (variable && typeof variable.value === "string") {
                values[variable.name] = variable.value;
            }
        }
    }
    return {
        proxyProtocol: String(values.NGINX_PROXY_PROTOCOL || "").trim() === "true",
        http2Off: isOff(values.NGINX_HTTP2),
    };
};
const otlpGrpcTargetOf = (settings) => {
    const value = String(settings.get(SETTING) || "").trim();
    if (!value) {
        return null;
    }
    const lastColon = value.lastIndexOf(":");
    const port = lastColon === -1 ? value : value.slice(lastColon + 1);
    let address = lastColon === -1
        ? ""
        : value.slice(0, lastColon).replace(/^\[/, "").replace(/\]$/, "");
    if (!PORT_NUMBER.test(port) || Number(port) === 0 || Number(port) > 65535) {
        return null;
    }
    if (!address || address === "0.0.0.0" || address === "::") {
        address = "127.0.0.1";
    }
    return { address: address, port: Number(port), value: value };
};
const urlHostOf = (address) => {
    return address.indexOf(":") === -1 ? address : `[${address}]`;
};
const describeTarget = (target) => {
    return `${urlHostOf(target.address)}:${target.port}`;
};
const proxyProtocolConnection = (target) => {
    return () => {
        const socket = net.connect({ host: target.address, port: target.port });
        socket.write(PROXY_PROTOCOL_HEADER);
        return socket;
    };
};
const askOtlpGrpc = (target, options) => {
    const timeoutMs = (options && options.timeoutMs) || ASK_TIMEOUT_MS;
    const connect = (options && options.connect) || http2.connect;
    const connectOptions = Object.assign({}, (options && options.connectOptions) || {}, options && options.proxyProtocol
        ? { createConnection: proxyProtocolConnection(target) }
        : {});
    return new Promise((resolve) => {
        let settled = false;
        let session = null;
        let timer = null;
        const finish = (answer) => {
            if (settled) {
                return;
            }
            settled = true;
            clearTimeout(timer);
            if (session) {
                session.destroy();
            }
            resolve(answer);
        };
        timer = setTimeout(() => {
            finish({ error: "ETIMEDOUT" });
        }, timeoutMs);
        try {
            session = connect(`http://${urlHostOf(target.address)}:${target.port}`, connectOptions);
        }
        catch (error) {
            finish({ error: (error && error.code) || "ERR_HTTP2_CONNECT" });
            return;
        }
        session.on("error", (error) => {
            finish({ error: (error && error.code) || "ERR_HTTP2_SESSION" });
        });
        let httpStatus = null;
        let grpcStatus = null;
        let stream;
        try {
            stream = session.request({
                ":method": "POST",
                ":path": TRACE_EXPORT_PATH,
                "content-type": "application/grpc",
                te: "trailers",
            });
        }
        catch (error) {
            finish({ error: (error && error.code) || "ERR_HTTP2_STREAM" });
            return;
        }
        stream.on("response", (headers) => {
            httpStatus = Number(headers[":status"]) || null;
            if (headers["grpc-status"] !== undefined) {
                grpcStatus = String(headers["grpc-status"]);
            }
        });
        stream.on("trailers", (trailers) => {
            if (trailers["grpc-status"] !== undefined) {
                grpcStatus = String(trailers["grpc-status"]);
            }
        });
        stream.on("data", () => { });
        stream.on("end", () => {
            finish({ httpStatus: httpStatus, grpcStatus: grpcStatus });
        });
        stream.on("error", (error) => {
            const cause = error && error.cause;
            finish({
                error: (cause && cause.code) || (error && error.code) || "ERR_HTTP2_STREAM",
            });
        });
        stream.end(EMPTY_MESSAGE);
    });
};
const grpcStatusOf = (code) => {
    const name = GRPC_STATUS_NAMES[Number(code)];
    return name ? `${code} ${name}` : String(code);
};
const otlpGrpcFindings = (settings, answer) => {
    const target = otlpGrpcTargetOf(settings);
    if (!target) {
        return [];
    }
    const where = describeTarget(target);
    const http2Off = isOff(settings.get("NGINX_HTTP2"));
    if (answer && answer.grpcStatus !== null && answer.grpcStatus !== undefined) {
        return [
            {
                id: "otlp-grpc-answers",
                level: "ok",
                message: `OneUptime takes OTLP over gRPC without TLS at ${where} (${SETTING}): its telemetry ingest answered a call there with grpc-status ${grpcStatusOf(answer.grpcStatus)}.`,
                fix: null,
                details: [],
            },
        ];
    }
    if (http2Off) {
        return [
            {
                id: "otlp-grpc-http2-off",
                level: "warn",
                message: `${SETTING} publishes OTLP over gRPC at ${where}, but NGINX_HTTP2=off in ${CONFIG_FILE} turns HTTP/2 off there, and gRPC runs over HTTP/2 only: exporters that send OTLP over gRPC get nothing through.`,
                fix: `Remove NGINX_HTTP2=off from ${CONFIG_FILE} once you have upgraded past the nginx issue it was set for, then run npm start. Or leave ${SETTING} empty to close the port. See ${DOCS_URL}`,
                details: [],
            },
        ];
    }
    if (answer && answer.httpStatus) {
        const ingestDown = [502, 503, 504].includes(answer.httpStatus);
        return [
            {
                id: ingestDown ? "otlp-grpc-ingest-down" : "otlp-grpc-port-taken",
                level: "warn",
                message: ingestDown
                    ? `The ingress answers OTLP over gRPC at ${where} (${SETTING}), but the telemetry ingest behind it does not (HTTP ${answer.httpStatus}): telemetry sent over gRPC is lost.`
                    : `Something answers at ${where} (${SETTING}) with HTTP ${answer.httpStatus} and no grpc-status, so it is not OneUptime\x27s OTLP over gRPC port: exporters that send there get nothing through.`,
                fix: ingestDown
                    ? "Check that the app is running (docker compose ps app), and read its log for the reason: docker compose logs app."
                    : `Check what listens on port ${target.port} of this server, then run npm start. See ${DOCS_URL}`,
                details: [],
            },
        ];
    }
    const error = (answer && answer.error) || "no answer";
    return [
        {
            id: "otlp-grpc-unreachable",
            level: "warn",
            message: `Nothing answers OTLP over gRPC at ${where}, which ${SETTING} publishes (${error}): exporters that send OTLP over gRPC get nothing through.`,
            fix: `Run npm start, which publishes the port, then check that the ingress is running: docker compose ps ingress. To close the port instead, leave ${SETTING} empty in ${CONFIG_FILE}. See ${DOCS_URL}`,
            details: [],
        },
    ];
};
const kubernetesOtlpGrpcFindings = (given, answer) => {
    const port = given && Number(given.port);
    if (!given || !Number.isInteger(port) || port < 1 || port > 65535) {
        return [];
    }
    const release = given.release || "oneuptime";
    const namespace = given.namespace || "oneuptime";
    const service = given.service || `${release}-nginx`;
    const address = given.address || service;
    const kubectl = given.kubectl || "kubectl";
    const http2Off = Boolean(given.http2Off);
    const proxyProtocol = Boolean(given.proxyProtocol);
    const where = describeTarget({ address: address, port: port });
    const nginxPods = `${kubectl} -n ${namespace} get pods -l app=${release}-nginx`;
    const nginxLogs = `${kubectl} -n ${namespace} logs deploy/${release}-nginx --tail=200`;
    const appLogs = `${kubectl} -n ${namespace} logs deploy/${release}-app --tail=200`;
    const closePort = `To close the port instead, set nginx.ports.otlpGrpc: null in your Helm values and run helm upgrade. ${KUBERNETES_DOCS_REF}`;
    if (answer && answer.grpcStatus !== null && answer.grpcStatus !== undefined) {
        return [
            {
                id: "otlp-grpc-answers",
                component: "nginx",
                level: "ok",
                message: `OneUptime takes OTLP over gRPC without TLS at ${where} (nginx.ports.otlpGrpc): its telemetry ingest answered a call there with grpc-status ${grpcStatusOf(answer.grpcStatus)}.`,
                fix: null,
                details: [],
            },
        ];
    }
    if (http2Off) {
        return [
            {
                id: "otlp-grpc-http2-off",
                component: "nginx",
                level: "warn",
                message: `The Service ${service} publishes OTLP over gRPC at ${where} (nginx.ports.otlpGrpc), but nginx.http2: false (NGINX_HTTP2=off) turns HTTP/2 off there, and gRPC runs over HTTP/2 only: exporters that send OTLP over gRPC get nothing through.`,
                fix: `Remove nginx.http2: false from your Helm values once you have upgraded past the nginx issue it was set for, then run helm upgrade. ${closePort}`,
                details: [],
            },
        ];
    }
    if (answer && answer.httpStatus) {
        const ingestDown = [502, 503, 504].includes(answer.httpStatus);
        if (ingestDown) {
            return [
                {
                    id: "otlp-grpc-ingest-down",
                    component: "nginx",
                    level: "warn",
                    message: `The gateway answers OTLP over gRPC at ${where} (nginx.ports.otlpGrpc), but the telemetry ingest behind it does not (HTTP ${answer.httpStatus}): telemetry sent over gRPC is lost.`,
                    fix: `Check that the app or ingest pods are running (${kubectl} -n ${namespace} get pods -l appname=oneuptime), and read their logs for the reason: ${appLogs}.`,
                    details: [],
                },
            ];
        }
        return [
            {
                id: "otlp-grpc-port-taken",
                component: "nginx",
                level: "warn",
                message: `Something answers at ${where} (nginx.ports.otlpGrpc) with HTTP ${answer.httpStatus} and no grpc-status, so it is not OneUptime\x27s OTLP over gRPC port: exporters that send there get nothing through.`,
                fix: `Check the gateway pods and image (${nginxPods}; ${nginxLogs}), as an older gateway image does not serve OTLP over gRPC on port 4317. ${closePort}`,
                details: [],
            },
        ];
    }
    const error = (answer && answer.error) || "no answer";
    const proxyNote = proxyProtocol
        ? ` The gateway expects the PROXY protocol (nginx.proxyProtocol.enabled); if nginx was not reloaded after turning it on or off, restart deploy/${release}-nginx.`
        : "";
    return [
        {
            id: "otlp-grpc-unreachable",
            component: "nginx",
            level: "warn",
            message: `Nothing answers OTLP over gRPC at ${where}, which the Service ${service} publishes as nginx.ports.otlpGrpc (${error}): exporters that send OTLP over gRPC get nothing through.`,
            fix: `Check that the gateway pods are running and on the chart\x27s image (${nginxPods}; ${nginxLogs}), and that no NetworkPolicy blocks the app pod from reaching ${service} on port ${port}.${proxyNote} ${closePort}`,
            details: [],
        },
    ];
};
const kubernetesOtlpGrpcFromHereFindings = (given, answer) => {
    const port = given && Number(given.port);
    const address = String((given && given.address) || "").trim();
    if (!given ||
        !address ||
        !Number.isInteger(port) ||
        port < 1 ||
        port > 65535) {
        return [];
    }
    const release = given.release || "oneuptime";
    const namespace = given.namespace || "oneuptime";
    const service = given.service || `${release}-nginx`;
    const kubectl = given.kubectl || "kubectl";
    const proxyProtocol = Boolean(given.proxyProtocol);
    const where = describeTarget({ address: address, port: port });
    if (answer && answer.grpcStatus !== null && answer.grpcStatus !== undefined) {
        return [
            {
                id: "otlp-grpc-answers-from-here",
                component: "nginx",
                level: "ok",
                message: `From this computer, OTLP over gRPC without TLS answers at ${where} (${service}): grpc-status ${grpcStatusOf(answer.grpcStatus)}.`,
                fix: null,
                details: [],
            },
        ];
    }
    if (answer && answer.httpStatus) {
        const ingestDown = [502, 503, 504].includes(answer.httpStatus);
        if (ingestDown) {
            return [
                {
                    id: "otlp-grpc-ingest-down-from-here",
                    component: "nginx",
                    level: "warn",
                    message: `From this computer, ${where} (${service}) answers OTLP over gRPC, but the telemetry ingest behind it does not (HTTP ${answer.httpStatus}): exporters outside the cluster get nothing through.`,
                    fix: `Check that the app or ingest pods are running (${kubectl} -n ${namespace} get pods -l appname=oneuptime), and read their logs for the reason: ${kubectl} -n ${namespace} logs deploy/${release}-app --tail=200.`,
                    details: [],
                },
            ];
        }
        return [
            {
                id: "otlp-grpc-port-taken-from-here",
                component: "nginx",
                level: "warn",
                message: `From this computer, something answers at ${where} (${service}) with HTTP ${answer.httpStatus} and no grpc-status, so it is not OneUptime\x27s OTLP over gRPC port: exporters outside the cluster get nothing through.`,
                fix: `Check that the load balancer for ${service} passes TCP or HTTP/2 (h2c) on port ${port} straight through to the gateway without downgrading it to HTTP/1.1. ${KUBERNETES_DOCS_REF}`,
                details: [],
            },
        ];
    }
    const error = (answer && answer.error) || "no answer";
    const proxyNote = proxyProtocol
        ? ` With nginx.proxyProtocol.enabled, also check that the load balancer sends the PROXY protocol on port ${port}, or the gateway drops the connection.`
        : "";
    return [
        {
            id: "otlp-grpc-unreachable-from-here",
            component: "nginx",
            level: "warn",
            message: `From this computer, nothing answers OTLP over gRPC at ${where} (${service}, ${error}): exporters outside the cluster get nothing through.`,
            fix: `Check that the load balancer and firewall for ${service} accept connections on port ${port} from outside the cluster.${proxyNote} If exporters only send from inside the cluster or through an Ingress or Gateway, set nginx.ports.otlpGrpc: null or nginx.service.type: ClusterIP in your Helm values and run helm upgrade.`,
            details: [],
        },
    ];
};
module.exports = {
    ASK_TIMEOUT_MS,
    DOCS_URL,
    KUBERNETES_DOCS_REF,
    KUBERNETES_PORT_NAME,
    PROXY_PROTOCOL_HEADER,
    SETTING,
    TRACE_EXPORT_PATH,
    askOtlpGrpc,
    describeTarget,
    grpcStatusOf,
    isOff,
    kubernetesOtlpGrpcEnvOf,
    kubernetesOtlpGrpcFindings,
    kubernetesOtlpGrpcFromHereFindings,
    kubernetesOtlpGrpcServiceOf,
    otlpGrpcFindings,
    otlpGrpcTargetOf,
};
})(require, module, module.exports);
return module.exports;
})();
/* END otlpGrpcCheck */
const mode = process.argv[1] || "cluster";
const address = String(process.argv[2] || "").trim();
const port = Number(process.argv[3]);
const release = process.argv[4] || "oneuptime";
const namespace = process.argv[5] || "oneuptime";
const kubectl = process.argv[6] || "kubectl";
const proxyProtocol = process.argv[7] === "true";
const http2Off = process.argv[8] === "true";
const given = {
  service: release + "-nginx",
  address: address,
  port: port,
  release: release,
  namespace: namespace,
  kubectl: kubectl,
  proxyProtocol: proxyProtocol,
  http2Off: http2Off,
};
otlpGrpcModule
  .askOtlpGrpc(
    { address: address, port: port },
    { proxyProtocol: mode === "cluster" && proxyProtocol },
  )
  .then((answer) => {
    const findings =
      mode === "from-here"
        ? otlpGrpcModule.kubernetesOtlpGrpcFromHereFindings(given, answer)
        : otlpGrpcModule.kubernetesOtlpGrpcFindings(given, answer);
    for (const entry of findings) {
      console.log(
        [
          entry.level,
          clean(entry.id),
          clean(entry.component || "nginx"),
          clean(entry.message),
          clean(entry.fix || ""),
        ].join("|"),
      );
    }
  })
  .then(() => process.exit(0))
  .catch((error) => {
    console.log(
      [
        "warn",
        mode === "from-here" ? "otlp-grpc-unreachable-from-here" : "otlp-grpc-unreachable",
        "nginx",
        clean("Could not check OTLP over gRPC at " + address + ":" + port + " (" + ((error && error.message) || error) + ")."),
        "Run this script again.",
      ].join("|"),
    );
    process.exit(0);
  });
'

# Seconds an OTLP over gRPC check may take in all: askOtlpGrpc gives up at 5,
# so this stops only a kubectl exec or local run that hangs.
OTLP_GRPC_TIMEOUT=15

# Turns OTLP_GRPC_CHECK_SCRIPT's LEVEL|ID|COMPONENT|MESSAGE|FIX lines into
# output and findings, keeping OtlpGrpcCheck.js's stable ids.
report_otlp_grpc() {
  local output="$1"
  local line level id comp msg fix
  while IFS= read -r line; do
    case "$line" in
      ok\|*|warn\|*|fix\|*)
        level="${line%%|*}"; line="${line#*|}"
        id="${line%%|*}"; line="${line#*|}"
        comp="${line%%|*}"; line="${line#*|}"
        msg="${line%%|*}"
        fix="${line#*|}"
        case "$level" in
          ok)
            ok "$msg"
            ;;
          warn)
            warn "$msg"
            add_finding "WARN" "$id" "${comp:-nginx}" "$msg" "$fix"
            ;;
          fix)
            crit "$msg"
            add_finding "CRIT" "$id" "${comp:-nginx}" "$msg" "$fix"
            ;;
        esac
        ;;
    esac
  done <<EOF
$output
EOF
}

check_otlp_grpc() {
  section "OTLP over gRPC"
  local service rc
  service=$(kc get service "${RELEASE}-nginx" \
    -o jsonpath='{.spec.ports[?(@.name=="otlp-grpc")].port}|{.status.loadBalancer.ingress[*].ip} {.status.loadBalancer.ingress[*].hostname} {.spec.externalIPs[*]}' \
    2>&1)
  rc=$?
  if [ "$rc" -ne 0 ]; then
    case "$service" in
      *NotFound*|*"not found"*)
        info "No Service ${RELEASE}-nginx: the chart's gateway is off (nginx.enabled), so it has no OTLP over gRPC port to check."
        ;;
      *)
        could_not_read "otlp-grpc-unchecked" "nginx" "the Service ${RELEASE}-nginx, so its OTLP over gRPC port was not checked" "$(printf '%s\n' "$service" | head -n1)"
        ;;
    esac
    return
  fi

  local otlp_port ext_addresses ext_address
  IFS='|' read -r otlp_port ext_addresses <<EOF
$service
EOF
  otlp_port=$(printf '%s' "$otlp_port" | awk '{print $1}')
  ext_address=$(printf '%s' "$ext_addresses" | awk '{print $1}')

  if [ -z "$otlp_port" ]; then
    info "The Service ${RELEASE}-nginx has no otlp-grpc port (nginx.ports.otlpGrpc is closed), so nothing to check."
    return
  fi
  if ! printf '%s' "$otlp_port" | grep -Eq '^[0-9]{1,5}$' || [ "$otlp_port" -lt 1 ] || [ "$otlp_port" -gt 65535 ]; then
    info "The Service ${RELEASE}-nginx otlp-grpc port (${otlp_port}) is not a valid port number, so it was not checked."
    return
  fi
  if [ -n "$ext_address" ]; then
    if ! printf '%s' "$ext_address" | grep -Eq '^([0-9A-Fa-f:]+|[A-Za-z0-9.-]+)$'; then
      ext_address=""
    fi
  fi

  # Read NGINX_PROXY_PROTOCOL and NGINX_HTTP2 from the gateway Deployment;
  # Kubernetes keeps the last entry when an env var appears twice (extraEnv).
  local proxy_protocol="false" http2_off="false" nginx_env=""
  if nginx_env=$(kc get deployment "${RELEASE}-nginx" \
    -o jsonpath='{range .spec.template.spec.containers[0].env[*]}{.name}={.value}{"\n"}{end}' \
    2>/dev/null); then
    local pp_val h2_val
    pp_val=$(printf '%s\n' "$nginx_env" | awk -F= '$1 == "NGINX_PROXY_PROTOCOL" { v = substr($0, index($0, "=") + 1) } END { gsub(/^[ \t\r\n]+|[ \t\r\n]+$/, "", v); print v }')
    h2_val=$(printf '%s\n' "$nginx_env" | awk -F= '$1 == "NGINX_HTTP2" { v = substr($0, index($0, "=") + 1) } END { gsub(/[ \t\r\n]/, "", v); print tolower(v) }')
    if [ "$pp_val" = "true" ]; then
      proxy_protocol="true"
    fi
    case "$h2_val" in
      off|false|no|0) http2_off="true" ;;
    esac
  fi

  local kubectl_cmd http2_off_reported=0
  kubectl_cmd=$(kubectl_words)

  # 1. From inside the app pod, against <release>-nginx:<otlp-grpc port>.
  local pod
  pod=$(first_ready_pod "app=${RELEASE}-app")
  if [ -z "$pod" ]; then
    info "No running app pod, so ${RELEASE}-nginx:${otlp_port} was not checked from inside the cluster."
  elif [ "$ACCESS_EXEC" = "no" ]; then
    not_allowed "exec into pods"
  elif [ -n "$APP_EXEC_ERROR" ]; then
    local runner
    runner=$(app_exec_runner)
    skipped "Could not run $runner in $pod, so ${RELEASE}-nginx:${otlp_port} was not checked from inside the cluster either."
  else
    local output="" status=0
    if [ "$APP_POD_RUNTIME" != "node" ]; then
      output=$(run_within "$OTLP_GRPC_TIMEOUT" kc_exec "$pod" oneuptime in-container otlp-grpc \
        "cluster" "${RELEASE}-nginx" "$otlp_port" "$RELEASE" "$NAMESPACE" "$kubectl_cmd" "$proxy_protocol" "$http2_off") || status=$?
      if [ -n "$output" ]; then
        APP_POD_RUNTIME="rust"
      elif [ "$status" -ne 124 ] && app_exec_missing_binary "oneuptime"; then
        APP_POD_RUNTIME="node"
      fi
    fi
    if [ "$APP_POD_RUNTIME" = "node" ]; then
      status=0
      output=$(run_within "$OTLP_GRPC_TIMEOUT" kc_exec "$pod" node -e "$OTLP_GRPC_CHECK_SCRIPT" \
        "cluster" "${RELEASE}-nginx" "$otlp_port" "$RELEASE" "$NAMESPACE" "$kubectl_cmd" "$proxy_protocol" "$http2_off") || status=$?
    fi
    if [ "$status" -eq 124 ]; then
      local proxy_note=""
      if [ "$proxy_protocol" = "true" ]; then
        proxy_note=" The gateway expects the PROXY protocol (nginx.proxyProtocol.enabled); if nginx was not reloaded after turning it on or off, restart deploy/${RELEASE}-nginx."
      fi
      output="warn|otlp-grpc-unreachable|nginx|Nothing answers OTLP over gRPC at ${RELEASE}-nginx:${otlp_port}, which the Service ${RELEASE}-nginx publishes as nginx.ports.otlpGrpc (ETIMEDOUT): exporters that send OTLP over gRPC get nothing through.|Check that the gateway pods are running and on the chart's image (${kubectl_cmd} -n ${NAMESPACE} get pods -l app=${RELEASE}-nginx; ${kubectl_cmd} -n ${NAMESPACE} logs deploy/${RELEASE}-nginx --tail=200), and that no NetworkPolicy blocks the app pod from reaching ${RELEASE}-nginx on port ${otlp_port}.${proxy_note} To close the port instead, set nginx.ports.otlpGrpc: null in your Helm values and run helm upgrade. See \"Send OTLP over gRPC\" in the chart's docs/configuration.md."
    fi
    if [ -z "$output" ]; then
      local why runner
      runner=$(app_exec_runner)
      why=$(exec_failure_words)
      if kube_refused; then
        ACCESS_EXEC=no
        refused_access "exec into pods" "create pods --subresource=exec" "$EXEC_CHECKS" "$why"
      else
        explain_app_exec_failure "$pod" "$why"
        skipped "Could not run $runner in $pod, so ${RELEASE}-nginx:${otlp_port} was not checked: $why"
        add_finding "SKIP" "otlp-grpc-unchecked" "nginx" \
          "Could not run $runner in the app pod $pod$APP_EXEC_CAUSE, so the gateway's OTLP over gRPC port (${RELEASE}-nginx:${otlp_port}) was not checked" \
          "$APP_EXEC_FIX"
      fi
    else
      case "$output" in
        *"|otlp-grpc-http2-off|"*) http2_off_reported=1 ;;
      esac
      report_otlp_grpc "$output"
    fi
  fi

  # 2. From this computer, when the Service has an external address.
  if [ -n "$ext_address" ] && [ "$http2_off_reported" -eq 0 ]; then
    local ext_where="${ext_address}:${otlp_port}"
    case "$ext_address" in
      *:*) ext_where="[${ext_address}]:${otlp_port}" ;;
    esac
    if ! command -v node >/dev/null 2>&1; then
      info "node is not installed on this computer, so OTLP over gRPC at ${ext_where} was not checked from here."
    else
      local ext_output ext_status=0
      ext_output=$(run_within "$OTLP_GRPC_TIMEOUT" node -e "$OTLP_GRPC_CHECK_SCRIPT" \
        "from-here" "$ext_address" "$otlp_port" "$RELEASE" "$NAMESPACE" "$kubectl_cmd" "$proxy_protocol" "$http2_off") || ext_status=$?
      if [ "$ext_status" -eq 124 ]; then
        local ext_proxy_note=""
        if [ "$proxy_protocol" = "true" ]; then
          ext_proxy_note=" With nginx.proxyProtocol.enabled, also check that the load balancer sends the PROXY protocol on port ${otlp_port}, or the gateway drops the connection."
        fi
        ext_output="warn|otlp-grpc-unreachable-from-here|nginx|From this computer, nothing answers OTLP over gRPC at ${ext_where} (${RELEASE}-nginx, ETIMEDOUT): exporters outside the cluster get nothing through.|Check that the load balancer and firewall for ${RELEASE}-nginx accept connections on port ${otlp_port} from outside the cluster.${ext_proxy_note} If exporters only send from inside the cluster or through an Ingress or Gateway, set nginx.ports.otlpGrpc: null or nginx.service.type: ClusterIP in your Helm values and run helm upgrade."
      fi
      if [ -n "$ext_output" ]; then
        report_otlp_grpc "$ext_output"
      else
        info "Could not check OTLP over gRPC at ${ext_where} from this computer."
      fi
    fi
  fi
}

# ---------------------------------------------------------------------------
# 10. What OneUptime says is wrong with itself
#
# The same checks as `npm run doctor` on Docker Compose and the "What needs
# attention" card of Admin > OneUptime Health (Common/Types/InstallationHealth):
# PostgreSQL, ClickHouse and Valkey answer, the migrations, ClickHouse's disks,
# the queues, the version, and the server setup checklist (email, HTTPS,
# sign-ups, SMS and calls, probes, backups, update checks). Asked from inside
# the app pod, with the cluster key the pod already holds, so the key never
# leaves the pod: only the findings do. It is a POST to
# /api/admin/health/doctor, the key in the clusterkey header, URI-encoded as
# every request that presents the cluster key (ClusterKeyAuthorization's
# getClusterKey), so a key with + / = @ & % or a letter beyond ASCII is
# accepted too; the POST changes nothing. A redirect is not followed, so the
# key goes to no other address.
#
# A key the app refuses from every caller - unset, blank, or a value the
# repository ships (EnvironmentConfig.isShippedSecretValue) - is not
# presented at all: the app would only answer HTTP 401, and its log says
# nothing about why (#7588). The script says so in its own words instead,
# since nothing outside it may name the key.
# ---------------------------------------------------------------------------

# Run with node inside the app pod, with whether the chart's findings were
# said already, the namespace and the release. What the app answers is said
# as every doctor says it (#12819): the script holds their one renderer of
# it, Scripts/Install/ServerFindings.js and the modules it needs, between
# its BEGIN and END lines, as Scripts/Install/DiagnoseServerScript.js writes
# them. Edit those, then run that with --write:
# Tests/Ops/DiagnoseServerScript.test.js fails while the copy differs.
#
# Prints one line a finding OneUptime answered, LEVEL|TITLE|WHAT IS
# WRONG|FIX|ID, ID OneUptime's own (#12821), FIX with where to make it (its
# page of the Admin Dashboard, or its guide), then its guide when FIX does
# not end with it (#12794), each followed by its DETAIL|<line> lines (a
# newer release's breaking changes, #12885); HOST|LEVEL|ID|COMPONENT|WHAT
# IS WRONG|FIX for each of the doctor's own findings on the answer: an app
# that does not answer, or not within 20 seconds (#12760) - it answers
# within about 10, every read it makes under a deadline, so one that takes
# longer is stuck - one too old to answer, one that refuses the key or
# whose answer cannot be read, and a key's file the pod could not read
# (ONEUPTIME_SECRET_FILE, which the script reads the key from when it is
# set, as the app does, #13114); SKIP|WHY|FIX when the pod's key is one the
# app refuses, so nothing is asked. Then UNCHECKED_CHECK|CHECK|TITLE|WHY
# for each check that could not run and is no finding of its own, for
# --json, UNCHECKED|CHECKS|WHY|FIX for each reason, and
# UNCHECKED_COUNT|<could not run>|<ran> (#12759); the products line of
# SERVER_PRODUCTS, as a finding, and a PRODUCT_NOTE|<note> for the products
# switched off (#7481); CHECKED|<checks>, VERSION|<version> and
# PROOF|<a proof only this installation answers, for the address check
# after it>.
SERVER_FINDINGS_SCRIPT='
const port = process.env.PORT || "3002";
const clean = (text) => String(text || "").replace(/[|\s]+/g, " ").trim();
/*
 * "1" when this script has said what the chart found in your values itself,
 * from the ConfigMap they are rendered into (check_chart_findings, #12860):
 * the copy the app reads from the same ConfigMap is then left out.
 */
const chartFindingsSaid = process.argv[1] === "1";
/* BEGIN doctorRenderer: Scripts/Install/ServerFindings.js and the modules it needs, written by Scripts/Install/DiagnoseServerScript.js. Edit those, then run it with --write. */
const doctorModules = (() => {
const modules = {};
const doctorRequire = (name) => modules[name];
modules["./DoctorFinding"] = (() => {
const module = { exports: {} };
((require, module, exports) => {
const FINDING_LEVELS = ["fix", "warn", "note", "ok"];
const FINDING_ID_PATTERN = /^[a-z0-9]+(-[a-z0-9]+)*$/;
const finding = function () {
    const given = Array.prototype.slice.call(arguments);
    const identity = FINDING_LEVELS.indexOf(given[0]) === -1 ? given.shift() : null;
    const made = {
        level: given[0],
        message: given[1],
        fix: given[2] || null,
        details: given[3] || [],
    };
    const id = identity && typeof identity === "object" ? identity.id : identity;
    if (typeof id === "string" && id) {
        made.id = id;
    }
    if (identity && typeof identity === "object" && identity.component) {
        made.component = String(identity.component);
    }
    return made;
};
module.exports = {
    FINDING_LEVELS,
    FINDING_ID_PATTERN,
    finding,
};
})(doctorRequire, module, module.exports);
return module.exports;
})();
modules["./StartOutput"] = (() => {
const module = { exports: {} };
((require, module, exports) => {
const MARKS = {
    ok: "✓",
    warn: "!",
    stop: "✗",
};
const HEADING = "Checking this server before OneUptime starts:";
const line = (level, text) => {
    return `  ${MARKS[level] || MARKS.warn} ${text}`;
};
const ok = (text) => {
    return line("ok", text);
};
const warn = (text) => {
    return line("warn", text);
};
const stop = (text) => {
    return line("stop", text);
};
const listed = (items) => {
    if (items.length <= 1) {
        return items.join("");
    }
    return `${items.slice(0, -1).join(", ")} and ${items[items.length - 1]}`;
};
const GIGABYTE = 1000 * 1000 * 1000;
const gigabytes = (bytes) => {
    const value = bytes / GIGABYTE;
    return `${value >= 10 ? Math.round(value) : Math.round(value * 10) / 10} GB`;
};
module.exports = {
    MARKS,
    HEADING,
    line,
    ok,
    warn,
    stop,
    listed,
    gigabytes,
};
})(doctorRequire, module, module.exports);
return module.exports;
})();
modules["./UncheckedChecks"] = (() => {
const module = { exports: {} };
((require, module, exports) => {
const UNCHECKED_FINDING_PREFIX = "unchecked-";
const uncheckedNotesOf = (answer) => {
    if (!answer || !Array.isArray(answer.unchecked)) {
        return [];
    }
    const findingIds = (Array.isArray(answer.findings) ? answer.findings : [])
        .filter((entry) => {
        return entry && typeof entry.id === "string";
    })
        .map((entry) => {
        return entry.id;
    });
    const checkedCount = Array.isArray(answer.checked)
        ? answer.checked.length
        : 0;
    const groups = [];
    for (const entry of answer.unchecked) {
        if (!entry ||
            typeof entry.sentence !== "string" ||
            !entry.sentence ||
            findingIds.indexOf(`${UNCHECKED_FINDING_PREFIX}${entry.check}`) !== -1) {
            continue;
        }
        const title = typeof entry.title === "string" && entry.title
            ? entry.title
            : String(entry.check || "");
        const group = groups.find((other) => {
            return other.sentence === entry.sentence;
        });
        if (group) {
            group.titles.push(title);
        }
        else {
            groups.push({ sentence: entry.sentence, titles: [title] });
        }
    }
    return groups.map((group) => {
        return {
            message: `${group.titles.join(", ")}: ${group.sentence}`,
            count: group.titles.length,
            checkedCount: checkedCount,
            title: group.titles.join(", "),
            sentence: group.sentence,
        };
    });
};
const uncheckedChecksOf = (answer) => {
    if (!answer || !Array.isArray(answer.unchecked)) {
        return [];
    }
    const findingIds = (Array.isArray(answer.findings) ? answer.findings : [])
        .filter((entry) => {
        return entry && typeof entry.id === "string";
    })
        .map((entry) => {
        return entry.id;
    });
    return answer.unchecked
        .filter((entry) => {
        return (entry &&
            typeof entry.sentence === "string" &&
            entry.sentence &&
            findingIds.indexOf(`${UNCHECKED_FINDING_PREFIX}${entry.check}`) === -1);
    })
        .map((entry) => {
        return {
            check: String(entry.check || ""),
            title: typeof entry.title === "string" && entry.title
                ? entry.title
                : String(entry.check || ""),
            sentence: entry.sentence,
        };
    });
};
const uncheckedCountOf = (findings) => {
    return findings.reduce((count, entry) => {
        return (count + (entry && entry.uncheckedCount > 0 ? entry.uncheckedCount : 0));
    }, 0);
};
const uncheckedSummaryOf = (findings) => {
    const count = uncheckedCountOf(findings);
    if (count === 0) {
        return null;
    }
    const note = findings.find((entry) => {
        return entry && entry.uncheckedCount > 0;
    });
    const checked = note && note.serverCheckedCount > 0 ? note.serverCheckedCount : 0;
    return `Nothing wrong found in ${checked} of the server\x27s ${checked + count} checks; ${count} could not run.`;
};
module.exports = {
    UNCHECKED_FINDING_PREFIX,
    uncheckedNotesOf,
    uncheckedChecksOf,
    uncheckedCountOf,
    uncheckedSummaryOf,
};
})(doctorRequire, module, module.exports);
return module.exports;
})();
modules["./ServerFindings"] = (() => {
const module = { exports: {} };
((require, module, exports) => {
const { finding } = require("./DoctorFinding");
const { listed } = require("./StartOutput");
const { uncheckedNotesOf } = require("./UncheckedChecks");
const GUIDES_ORIGIN = "https://oneuptime.com";
const PRODUCTS_GUIDE = `${GUIDES_ORIGIN}/docs/installation/docker-compose#run-only-what-you-need`;
const PRODUCTS_ADMIN_PATH = "/admin/settings/products";
const PRODUCTS_NAMED = 6;
const composeWordsOf = (given) => {
    const configFile = (given && given.configFile) || "config.env";
    const keyFile = String((given && given.keyFile) || "").trim();
    const restartApp = "restart the app, which reads the file only as it starts: sh Scripts/Install/WithConfig.sh docker compose restart app";
    return {
        answerSeconds: (given && given.answerSeconds) || 10,
        notAnsweringFix: "Read the app\x27s log with npm run logs -- app, then run npm run doctor again.",
        tooOldFix: "Update OneUptime with npm run update, then run npm run doctor again.",
        keyRefused: keyFile
            ? `OneUptime did not accept ONEUPTIME_SECRET from ${configFile}, so the doctor cannot ask it how it is: OneUptime reads its key from ${keyFile}, the file ONEUPTIME_SECRET_FILE in ${configFile} names, which holds another.`
            : `OneUptime did not accept ONEUPTIME_SECRET from ${configFile}, so it runs with another one and the doctor cannot ask it how it is.`,
        keyRefusedFix: keyFile
            ? `Set ONEUPTIME_SECRET in ${configFile} to the key in that file, as npm run doctor and the ingress present it. Then run npm start, and ${restartApp}.`
            : `Run npm start, so OneUptime runs with the settings in ${configFile}.`,
        keyPlaceholder: "OneUptime runs with an ONEUPTIME_SECRET that is empty or still a value OneUptime ships, which it refuses from every caller, so the doctor cannot ask it how it is.",
        keyPlaceholderFix: `Set ONEUPTIME_SECRET in ${configFile} to a long random value (openssl rand -hex 32) and run npm start, so OneUptime runs with it.`,
        keyFileRefusedFix: "Restart the app, so that it reads the file again: sh Scripts/Install/WithConfig.sh docker compose restart app. Then run npm run doctor again.",
        keyFileFix: `Put a long random value in that file (openssl rand -hex 32), readable by the user OneUptime runs as (UID 1000), and the same in ONEUPTIME_SECRET in ${configFile}, as npm run doctor presents it. Then run npm start, and ${restartApp}.`,
        unreadableFix: "Read the app\x27s log with npm run logs -- app.",
        uncheckedFix: null,
        productsSetBy: `set by SERVER_PRODUCTS in ${configFile}`,
        productsUnknown: `SERVER_PRODUCTS in ${configFile}`,
        productsUnknownFix: `Use everything, monitoring-and-status-pages, incident-response, or product keys such as monitors,incidents,status-pages, then run npm start. See ${PRODUCTS_GUIDE}`,
        ingestionUnneededFix: `set DISABLE_TELEMETRY_INGESTION=true in ${configFile}, then run npm start.`,
    };
};
const quickstartWordsOf = (given) => {
    const compose = "docker compose -f compose.quickstart.yml";
    const doctor = `${compose} run --rm doctor`;
    const appLog = `${compose} logs app --tail=200`;
    const withTheKey = `${compose} up -d --force-recreate app ingress`;
    return {
        answerSeconds: (given && given.answerSeconds) || 20,
        notAnsweringFix: `Read the app\x27s log: ${appLog}, then run ${doctor} again.`,
        tooOldFix: `Back up, then update: download compose.quickstart.yml and compose.quickstart.seccomp.json again, then run ${compose} pull and ${compose} up -d.`,
        keyRefused: "OneUptime did not accept the cluster key in the server-secrets volume, so it runs with another one and the doctor cannot ask it how it is.",
        keyRefusedFix: `Run ${withTheKey}, so OneUptime runs with the key in the volume, or with ONEUPTIME_SECRET from .env.`,
        keyPlaceholder: "OneUptime runs with an ONEUPTIME_SECRET that is empty or still a value OneUptime ships, which it refuses from every caller, so the doctor cannot ask it how it is.",
        keyPlaceholderFix: `Set ONEUPTIME_SECRET in .env to a long random value (openssl rand -hex 32) and run ${withTheKey}, so OneUptime runs with it.`,
        keyFileRefusedFix: `Run ${withTheKey}, so OneUptime reads the file again.`,
        keyFileFix: `Put a long random value in that file (openssl rand -hex 32), readable by the user OneUptime runs as, then run ${withTheKey}.`,
        unreadableFix: `Read the app\x27s log: ${appLog}`,
        uncheckedFix: null,
        productsSetBy: "set by SERVER_PRODUCTS in .env",
        productsUnknown: "SERVER_PRODUCTS in .env",
        productsUnknownFix: `Use everything, monitoring-and-status-pages, incident-response, or product keys such as monitors,incidents,status-pages, then run ${compose} up -d. See ${PRODUCTS_GUIDE}`,
        ingestionUnneededFix: `set DISABLE_TELEMETRY_INGESTION=true in .env, then run ${compose} up -d.`,
    };
};
const kubernetesWordsOf = (given) => {
    const namespace = (given && given.namespace) || "oneuptime";
    const release = (given && given.release) || "oneuptime";
    const kubectl = (given && given.kubectl) || "kubectl";
    const doctor = (given && given.doctor) || "oneuptime doctor --kubernetes";
    const appLog = `${kubectl} -n ${namespace} logs deploy/${release}-app --tail=200`;
    return {
        answerSeconds: (given && given.answerSeconds) || 20,
        notAnsweringFix: `Read the app pod\x27s log: ${appLog}. Then run ${doctor} again.`,
        tooOldFix: `Upgrade OneUptime to the latest chart with helm upgrade, then run ${doctor} again.`,
        keyRefused: "OneUptime did not accept the ONEUPTIME_SECRET its own app pod runs with, so the doctor cannot ask it how it is: its pods run with different keys.",
        keyRefusedFix: `Restart the app so every pod runs with the same key: ${kubectl} -n ${namespace} rollout restart deploy/${release}-app. Then run ${doctor} again.`,
        keyPlaceholder: "Could not ask OneUptime how it is: oneuptimeSecret (ONEUPTIME_SECRET in the app pod) is empty or still a value OneUptime ships, and OneUptime refuses that value from every caller.",
        keyPlaceholderFix: `Set oneuptimeSecret in your Helm values to a long random value, such as the output of openssl rand -hex 32, or put one in the Secret that externalSecrets.oneuptimeSecret names. Then run helm upgrade, and ${doctor} again.`,
        keyFileRefusedFix: `Restart OneUptime\x27s pods, so that each reads the file again: ${kubectl} -n ${namespace} rollout restart deployment. Then run ${doctor} again.`,
        keyFileFix: `Put a long random value, such as the output of openssl rand -hex 32, in the secret store that file comes from, and make it readable by the user OneUptime runs as. Then restart OneUptime\x27s pods, which read the file only as they start: ${kubectl} -n ${namespace} rollout restart deployment.`,
        unreadableFix: `Read the app pod\x27s log: ${appLog}.`,
        uncheckedFix: `See Admin > OneUptime Health, and read the app pod\x27s log: ${appLog}`,
        productsSetBy: "set by products.onThisServer in your Helm values (SERVER_PRODUCTS)",
        productsUnknown: "SERVER_PRODUCTS (products.onThisServer in your Helm values)",
        productsUnknownFix: `Use everything, monitoring-and-status-pages, incident-response, or product keys such as monitors,incidents,status-pages, then run helm upgrade. See ${PRODUCTS_GUIDE}`,
        ingestionUnneededFix: "set telemetry.disableIngestion: true in your Helm values, then run helm upgrade.",
    };
};
const answerOf = (response) => {
    if (!response) {
        return "no answer";
    }
    if (response.error) {
        const words = {
            ECONNREFUSED: "connection refused",
            ENOTFOUND: "the name does not resolve",
            EAI_AGAIN: "the name does not resolve",
            ETIMEDOUT: "no answer in time",
            ECONNRESET: "the connection was closed",
            EHOSTUNREACH: "the host cannot be reached",
        };
        return words[response.error] || response.error;
    }
    return `HTTP ${response.status}`;
};
const answeredPathOf = (value) => {
    const text = typeof value === "string" ? value.trim() : "";
    return text.indexOf("/") === 0 ? text : null;
};
const serverLinkOf = (entry, publicUrl) => {
    const adminPath = answeredPathOf(entry && entry.adminPath);
    if (adminPath) {
        return `${publicUrl || ""}${adminPath}`;
    }
    const guidePath = answeredPathOf(entry && entry.guidePath);
    return guidePath ? `${GUIDES_ORIGIN}${guidePath}` : null;
};
const serverFixOf = (entry, publicUrl) => {
    const where = serverLinkOf(entry, publicUrl);
    if (String(entry.id || "").indexOf("setup-") === 0 && where) {
        return answeredPathOf(entry.adminPath)
            ? `Set it up at ${where}`
            : `See ${where}`;
    }
    if (entry.fixSentence && where) {
        return `${entry.fixSentence} ${where}`;
    }
    return entry.fixSentence || where;
};
const serverGuideOf = (entry, fix) => {
    const guidePath = answeredPathOf(entry.guidePath);
    const guide = guidePath ? `${GUIDES_ORIGIN}${guidePath}` : null;
    return guide && String(fix || "").indexOf(guide) === -1 ? guide : null;
};
const serverFindings = (response, publicUrl, words) => {
    const said = words || composeWordsOf();
    const keyFile = response && typeof response.keyFile === "string"
        ? response.keyFile.trim()
        : "";
    if (!response || response.error) {
        return [
            finding("server-not-answering", "fix", response && response.error === "ETIMEDOUT"
                ? `OneUptime did not answer its own health check within ${said.answerSeconds} seconds, so the doctor could not tell how its databases, migrations, queues and setup are. A datastore may be hanging.`
                : `OneUptime did not answer its own health check (${answerOf(response)}), so the doctor could not tell how its databases, migrations, queues and setup are.`, said.notAnsweringFix),
        ];
    }
    if (response.status === 404) {
        return [
            finding("server-too-old", "warn", "This version of OneUptime cannot tell the doctor how its databases, migrations, queues and setup are.", said.tooOldFix),
        ];
    }
    if (response.status === 400 || response.status === 401) {
        return [
            keyFile
                ? finding("server-key-refused", "warn", `OneUptime did not accept ONEUPTIME_SECRET, read from ${keyFile} (ONEUPTIME_SECRET_FILE) where it runs, so the doctor cannot ask it how it is: OneUptime reads that file only as it starts, and it held another key then.`, said.keyFileRefusedFix)
                : finding("server-key-refused", "warn", said.keyRefused, said.keyRefusedFix),
        ];
    }
    if (response.skipped && keyFile && response.keyFileError) {
        return [
            finding("server-key-file-unreadable", "warn", `Could not ask OneUptime how it is: ONEUPTIME_SECRET_FILE names ${keyFile}, which could not be read where OneUptime runs (${response.keyFileError}).`, said.keyFileFix),
        ];
    }
    if (response.skipped) {
        return [
            keyFile
                ? finding("server-key-placeholder", "warn", `Could not ask OneUptime how it is: ONEUPTIME_SECRET, read from ${keyFile} (ONEUPTIME_SECRET_FILE), is empty or still a value OneUptime ships, and OneUptime refuses that value from every caller.`, said.keyFileFix)
                : finding("server-key-placeholder", "warn", said.keyPlaceholder, said.keyPlaceholderFix),
        ];
    }
    if (response.status !== 200 || !response.json) {
        return [
            finding("server-answer-unreadable", "warn", `OneUptime could not say how its databases, migrations, queues and setup are (${answerOf(response)}).`, said.unreadableFix),
        ];
    }
    const answer = response.json;
    const findings = [];
    const notes = [];
    for (const entry of Array.isArray(answer.findings) ? answer.findings : []) {
        if (!entry ||
            !entry.sentence ||
            (entry.level !== "fix" &&
                entry.level !== "warn" &&
                entry.level !== "info")) {
            continue;
        }
        const fix = entry.level === "info" ? null : serverFixOf(entry, publicUrl);
        const guide = serverGuideOf(entry, fix);
        const details = (Array.isArray(entry.details) ? entry.details : [])
            .filter((line) => {
            return typeof line === "string" && line.trim();
        })
            .map((line) => {
            return `- ${line.trim()}`;
        });
        (entry.level === "info" ? notes : findings).push(Object.assign(finding({ id: entry.id, component: entry.title }, entry.level === "info" ? "note" : entry.level, `${entry.title ? `${entry.title}: ` : ""}${entry.sentence}`, fix, details), { source: "server", sentence: entry.sentence }, guide ? { guide: guide } : {}));
    }
    for (const note of uncheckedNotesOf(answer)) {
        findings.push(Object.assign(finding("server-checks-not-run", "note", note.message, said.uncheckedFix), {
            uncheckedCount: note.count,
            serverCheckedCount: note.checkedCount,
        }));
    }
    if (findings.length === 0) {
        const isQueueWorkersChecked = Array.isArray(answer.checked) &&
            answer.checked.indexOf("queue-workers") !== -1;
        const datastores = answer.valkey && answer.valkey.configured === false
            ? "PostgreSQL and ClickHouse"
            : "PostgreSQL, ClickHouse and Valkey";
        findings.push(finding("server-healthy", "ok", `${datastores} answer, migrations are complete${isQueueWorkersChecked ? ", the queues are moving" : ""} and the server is set up.`));
        if (!isQueueWorkersChecked) {
            findings.push(finding("queue-workers-unchecked", "note", "Whether a server takes jobs from the background queues could not be read: Valkey may not list its connections (CLIENT LIST), or OneUptime is older than this check."));
        }
    }
    const version = answer.version || {};
    if (version.current && !version.isUpdateAvailable) {
        findings.push(finding("version-current", "ok", version.latest
            ? `OneUptime ${version.current}, the latest release.`
            : `OneUptime ${version.current}.`));
    }
    return findings.concat(notes);
};
const productList = (products) => {
    const titles = products.map((entry) => {
        return String(entry.title || entry.product || "");
    });
    if (titles.length > PRODUCTS_NAMED) {
        return `${titles.slice(0, PRODUCTS_NAMED).join(", ")} and ${titles.length - PRODUCTS_NAMED} more`;
    }
    return listed(titles);
};
const productsFindings = (products, publicUrl, words) => {
    if (!products || typeof products !== "object") {
        return [];
    }
    const said = words || composeWordsOf();
    const findings = [];
    const switchedOff = Array.isArray(products.switchedOff)
        ? products.switchedOff
        : [];
    const offByIngestion = Array.isArray(products.offByIngestion)
        ? products.offByIngestion
        : [];
    const unknownNames = Array.isArray(products.unknownNames)
        ? products.unknownNames.filter((name) => {
            return typeof name === "string" && name;
        })
        : [];
    const isSaved = products.source === "saved";
    if (switchedOff.length === 0) {
        findings.push(finding("products-all-on", "ok", "Products: every product is switched on."));
    }
    else {
        const count = `${products.onCount} of ${products.switchableCount} on`;
        const where = isSaved
            ? `set in the Admin Dashboard${publicUrl ? ` at ${publicUrl}${PRODUCTS_ADMIN_PATH}` : ""}`
            : said.productsSetBy;
        findings.push(finding("products-switched-off", "note", products.presetTitle
            ? `Products: ${products.presetTitle} (${count}), ${where}.`
            : `Products: ${count}, ${where}. Switched off: ${productList(switchedOff)}.`));
    }
    if (!isSaved && unknownNames.length > 0) {
        findings.push(finding("products-unknown-names", "warn", `${said.productsUnknown} names what OneUptime does not know, so it left ${unknownNames.length === 1 ? "it" : "them"} out: ${unknownNames.join(", ")}.`, said.productsUnknownFix));
    }
    if (products.isTelemetryIngestionStopped && offByIngestion.length > 0) {
        findings.push(finding("telemetry-ingestion-stopped", "note", `Telemetry ingestion is stopped (DISABLE_TELEMETRY_INGESTION=true), so ${productList(offByIngestion)} ${offByIngestion.length === 1 ? "is" : "are"} off for every project.`));
    }
    if (products.shouldSuggestStoppingIngestion) {
        findings.push(finding("telemetry-ingestion-unneeded", "note", `Every telemetry product is switched off, but telemetry ingestion still runs. You can also stop it to save memory: ${said.ingestionUnneededFix}`));
    }
    return findings;
};
module.exports = {
    GUIDES_ORIGIN,
    PRODUCTS_GUIDE,
    PRODUCTS_ADMIN_PATH,
    PRODUCTS_NAMED,
    composeWordsOf,
    quickstartWordsOf,
    kubernetesWordsOf,
    answerOf,
    serverLinkOf,
    serverFixOf,
    serverGuideOf,
    serverFindings,
    productList,
    productsFindings,
};
})(doctorRequire, module, module.exports);
return module.exports;
})();
return modules;
})();
/* END doctorRenderer */
/*
 * The key, as the app reads it (#12881, #13114): from the file
 * ONEUPTIME_SECRET_FILE names when it is set, without the spaces and line
 * breaks around it, else ONEUPTIME_SECRET. readKey keeps why it could not.
 */
const keyFile = String(process.env.ONEUPTIME_SECRET_FILE || "").trim();
let keyFileError = "";
const readKey = (file) => {
  try {
    return require("fs").readFileSync(file, "utf8").trim();
  } catch (error) {
    keyFileError = String((error && (error.code || error.message)) || error);
    return "";
  }
};
/*
 * Prints what the app answered, as every doctor says it
 * (ServerFindings.serverFindings): response is { status, json }, { error }
 * (an error code) or { skipped: true }, with the file the key was read from
 * and why it could not be, when there is one. The kubectl commands of its
 * fixes name the namespace and release diagnose.sh checks.
 */
const printAnswer = (answered) => {
  const response = keyFile ? Object.assign({ keyFile: keyFile }, keyFileError ? { keyFileError: keyFileError } : {}, answered) : answered;
  const renderer = doctorModules["./ServerFindings"];
  const unchecked = doctorModules["./UncheckedChecks"];
  const words = renderer.kubernetesWordsOf({
    namespace: process.argv[2],
    release: process.argv[3],
    doctor: "this script",
  });
  // Where people open OneUptime, for the Admin Dashboard: the HOST the pod runs with, unless it is the pod itself.
  const host = clean(process.env.HOST);
  const publicUrl =
    host && !/^(localhost|127\.0\.0\.1|\[::1\])(:[0-9]+)?$/.test(host)
      ? (clean(process.env.HTTP_PROTOCOL) === "https" ? "https" : "http") + "://" + host
      : "";
  const findings = renderer.serverFindings(response, publicUrl, words).filter((entry) => {
    return !(chartFindingsSaid && String(entry.id || "").indexOf("chart-configuration-") === 0);
  });
  // Its passing line and its notes on the checks that could not run are said below, as diagnose.sh lists them.
  for (const entry of findings) {
    if (entry.source === "server") {
      // Its id, which --json names it by (#12821), then its guide when its fix does not end with it (#12794).
      console.log([entry.level === "note" ? "info" : entry.level, clean(entry.component), clean(entry.sentence), clean(entry.fix), clean(entry.id)].concat(entry.guide ? [clean(entry.guide)] : []).join("|"));
      // The lines under it, as written: the breaking changes of a newer release (#12885).
      for (const detail of entry.details) {
        console.log("DETAIL|" + clean(String(detail).replace(/^- /, "")));
      }
    } else if (entry.id === "server-key-placeholder") {
      console.log("SKIP|" + clean(entry.message) + "|" + clean(entry.fix));
    } else if (entry.level === "fix" || entry.level === "warn") {
      console.log(["HOST", entry.level, entry.id, clean(entry.component), clean(entry.message), clean(entry.fix)].join("|"));
    }
  }
  const answer = response.status === 200 && response.json && typeof response.json === "object" ? response.json : null;
  if (!answer) {
    return;
  }
  for (const entry of unchecked.uncheckedChecksOf(answer)) {
    console.log("UNCHECKED_CHECK|" + clean(entry.check) + "|" + clean(entry.title) + "|" + clean(entry.sentence));
  }
  // The notes the renderer makes of them, a line for each reason, its checks and why apart.
  for (const note of unchecked.uncheckedNotesOf(answer)) {
    console.log("UNCHECKED|" + clean(note.title) + "|" + clean(note.sentence) + "|" + clean(words.uncheckedFix));
  }
  if (Array.isArray(answer.unchecked)) {
    console.log("UNCHECKED_COUNT|" + unchecked.uncheckedCountOf(findings) + "|" + (Array.isArray(answer.checked) ? answer.checked.length : 0));
  }
  for (const entry of renderer.productsFindings(answer.products, publicUrl, words)) {
    if (entry.level === "fix" || entry.level === "warn") {
      console.log([entry.level, "Products", clean(entry.message), clean(entry.fix), entry.id].join("|"));
    } else if (entry.level === "note") {
      console.log("PRODUCT_NOTE|" + clean(entry.message));
    }
  }
  if (Array.isArray(answer.checked)) {
    console.log("CHECKED|" + answer.checked.map(clean).join(","));
  }
  console.log("VERSION|" + clean(answer.version && answer.version.current));
  if (/^[0-9a-f]{32}\.[0-9a-f]{64}$/.test(String(answer.addressProof || ""))) {
    console.log("PROOF|" + answer.addressProof);
  }
};
/*
 * The rule of EnvironmentConfig.isShippedSecretValue, which this pod cannot
 * import: unset or blank, "secret", or a "please-change-this" placeholder.
 * The app refuses such a key from every caller. Common runs both over the
 * same values, so they never drift apart.
 */
const isShippedSecretValue = (value) => {
  const trimmed = String(value || "").trim();
  return trimmed === "" || trimmed === "secret" || trimmed.indexOf("please-change-this") !== -1;
};
const secret = keyFile ? readKey(keyFile) : process.env.ONEUPTIME_SECRET || "";
if (!isShippedSecretValue(secret)) {
  /*
   * The app answers within about 10 seconds, each read it makes under a
   * deadline (#12760): one that takes 20 is stuck. A timer, not a signal on
   * the request: ClusterKeyGuard holds the request that presents the key to
   * its headers, method and redirect. Unref, so an answer ends the script.
   */
  setTimeout(() => {
    printAnswer({ error: "ETIMEDOUT" });
    process.exit(0);
  }, 20000).unref();
  fetch("http://127.0.0.1:" + port + "/api/admin/health/doctor", {
    method: "POST",
    redirect: "manual",
    headers: { clusterkey: encodeURIComponent(secret) },
  })
    .then(async (response) => {
      // Its findings when it answers them; a redirect is not followed, and is said as what came back.
      const json = response.status === 200 ? await response.json().catch(() => null) : null;
      printAnswer({ status: response.status, json: json });
    })
    .catch((error) => {
      // The error code, as every doctor words it ("connection refused"), else what its cause says ("fetch failed" says nothing).
      const cause = error && error.cause;
      printAnswer({ error: clean((cause && cause.code) || (error && error.code) || (cause && cause.message) || (error && error.message)) || "no answer" });
    });
} else {
  printAnswer({ skipped: true });
}
'

# Set from the script's PROOF line, for check_external_address.
SERVER_ADDRESS_PROOF=""

# Whether OneUptime answered its own checks (its VERSION line), for
# check_valkey: those judge every queue, so the shell's count of them
# then adds no finding of its own (#12931).
SERVER_FINDINGS_ANSWERED=false

# The version OneUptime said it runs, and each of its checks that could not
# run, as CHECK|TITLE|WHY: for --json (#12821).
SERVER_VERSION=""
SERVER_UNCHECKED=()

# Compares two OneUptime release strings ($1 = script, $2 = server) by semver
# precedence, ignoring a leading v and build metadata (+...). Prints:
#   same          they name the same release
#   newer         $1 is newer than $2
#   older         $1 is older than $2
#   uncomparable  either is empty or not a major.minor.patch release
compare_releases() {
  LC_ALL=C awk -v a="$1" -v b="$2" '
    function parse(v, out,    plus, dash, core, n, p) {
      sub(/^[vV]/, "", v)
      plus = index(v, "+")
      if (plus > 0) v = substr(v, 1, plus - 1)
      dash = index(v, "-")
      if (dash > 0) {
        out["pre"] = substr(v, dash + 1)
        core = substr(v, 1, dash - 1)
      } else {
        out["pre"] = ""
        core = v
      }
      if (core !~ /^[0-9]+\.[0-9]+\.[0-9]+$/) return 0
      if (out["pre"] != "" && out["pre"] !~ /^[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*$/) return 0
      n = split(core, p, ".")
      if (n != 3) return 0
      out["major"] = p[1] + 0
      out["minor"] = p[2] + 0
      out["patch"] = p[3] + 0
      return 1
    }
    function cmp_pre(pa, pb,    na, nb, a_parts, b_parts, i, limit, x, y, xn, yn) {
      if (pa == pb) return 0
      if (pa == "") return 1
      if (pb == "") return -1
      na = split(pa, a_parts, ".")
      nb = split(pb, b_parts, ".")
      limit = na < nb ? na : nb
      for (i = 1; i <= limit; i++) {
        x = a_parts[i]
        y = b_parts[i]
        if (x == y) continue
        xn = (x ~ /^[0-9]+$/)
        yn = (y ~ /^[0-9]+$/)
        if (xn && yn) return (x + 0) < (y + 0) ? -1 : 1
        if (xn && !yn) return -1
        if (!xn && yn) return 1
        return x < y ? -1 : 1
      }
      if (na == nb) return 0
      return na < nb ? -1 : 1
    }
    BEGIN {
      split("", pa)
      split("", pb)
      if (!parse(a, pa) || !parse(b, pb)) {
        print "uncomparable"
        exit
      }
      if (pa["major"] != pb["major"]) {
        if (pa["major"] > pb["major"]) print "newer"
        else print "older"
        exit
      }
      if (pa["minor"] != pb["minor"]) {
        if (pa["minor"] > pb["minor"]) print "newer"
        else print "older"
        exit
      }
      if (pa["patch"] != pb["patch"]) {
        if (pa["patch"] > pb["patch"]) print "newer"
        else print "older"
        exit
      }
      c = cmp_pre(pa["pre"], pb["pre"])
      if (c > 0) print "newer"
      else if (c < 0) print "older"
      else print "same"
    }'
}

# Notes when a stamped copy of diagnose.sh comes from another OneUptime
# release than the server it checked (#13126). Unstamped copies from the
# repository (SCRIPT_RELEASE empty) and uncomparable versions say nothing.
check_script_release_mismatch() {
  [ -n "$SCRIPT_RELEASE" ] || return 0
  [ -n "$SERVER_VERSION" ] || return 0
  local relation msg
  relation=$(compare_releases "$SCRIPT_RELEASE" "$SERVER_VERSION")
  case "$relation" in
    newer)
      msg="This copy of diagnose.sh is from OneUptime ${SCRIPT_RELEASE}, which is newer than the OneUptime it checked (${SERVER_VERSION}), so it may look for checks, settings and finding ids that release does not have."
      ;;
    older)
      msg="This copy of diagnose.sh is from OneUptime ${SCRIPT_RELEASE}, which is older than the OneUptime it checked (${SERVER_VERSION}), so it may miss checks and fixes that release added."
      ;;
    *)
      return 0
      ;;
  esac
  info "$msg"
  add_finding "INFO" "diagnose-script-release-mismatch" "diagnose.sh" \
    "$msg" \
    "Download this OneUptime's own copy from its /install/diagnose (or note both releases when sharing this report)."
}

# Turns the script's lines into findings: fix is CRIT, warn is WARN, and a
# check that could not run SKIP, listed under COULD NOT CHECK, so the run
# exits 2 unless something is critical (#12759, #13101). Info (#12885) is
# worth knowing and nothing to fix: said after the rest, never a problem,
# and an INFO finding with its id, a note in --json (#12821). The doctor's
# own findings on the answer (HOST lines) are said as the script made them
# (#12819).
report_server_findings() {
  local output="$1"
  local line level title sentence fix id source guide found=0 checked="" last_level="" entry
  local unchecked=0 ran=0 unchecked_lines=""
  local infos=()

  while IFS= read -r line; do
    case "$line" in
      fix\|*|warn\|*|info\|*)
        level="${line%%|*}"; line="${line#*|}"
        title="${line%%|*}"; line="${line#*|}"
        sentence="${line%%|*}"; line="${line#*|}"
        fix="${line%%|*}"
        id=""
        # The guide that explains it, after its id (#12794).
        guide=""
        case "$line" in
          *\|*)
            line="${line#*|}"
            id="${line%%|*}"
            case "$line" in
              *\|*) guide="${line#*|}" ;;
            esac
            ;;
        esac
        # OneUptime's own finding, with its id; the line on products is the
        # script's, as npm run doctor's is (#12821).
        source=server
        case "$id" in
          products-*) source=host ;;
        esac
        last_level="$level"
        if [ "$level" = "info" ]; then
          infos+=("INFO|$title: $sentence")
          add_finding "INFO" "$id" "$title" "$sentence" "${fix:-See Admin > OneUptime Health.}${guide:+ Guide: $guide}" "$source"
          continue
        fi
        found=$((found+1))
        if [ "$level" = "fix" ]; then
          crit "$title: $sentence"
          add_finding "CRIT" "$id" "$title" "$sentence" "${fix:-See Admin > OneUptime Health.}${guide:+ Guide: $guide}" "$source"
        else
          warn "$title: $sentence"
          add_finding "WARN" "$id" "$title" "$sentence" "${fix:-See Admin > OneUptime Health.}${guide:+ Guide: $guide}" "$source"
        fi
        ;;
      DETAIL\|*)
        # Under the finding before it, as written.
        if [ "$last_level" = "info" ]; then
          infos+=("DETAIL|${line#DETAIL|}")
        elif [ -n "$last_level" ]; then
          note "        - ${line#DETAIL|}"
        fi
        ;;
      VERSION\|*)
        SERVER_FINDINGS_ANSWERED=true
        SERVER_VERSION="${line#VERSION|}"
        [ -n "${line#VERSION|}" ] && info "OneUptime ${line#VERSION|} (diagnose.sh: ${SCRIPT_RELEASE:-unreleased})"
        ;;
      UNCHECKED_CHECK\|*)
        SERVER_UNCHECKED+=("${line#UNCHECKED_CHECK|}")
        ;;
      PRODUCT_NOTE\|*)
        [ -n "${line#PRODUCT_NOTE|}" ] && info "${line#PRODUCT_NOTE|}"
        ;;
      CHECKED\|*)
        checked=",${line#CHECKED|},"
        ;;
      UNCHECKED\|*)
        unchecked_lines="${unchecked_lines}${line#UNCHECKED|}
"
        ;;
      HOST\|*)
        # HOST|LEVEL|ID|COMPONENT|WHAT IS WRONG|FIX: the app did not answer,
        # is too old to, refused the key, or answered what cannot be read.
        line="${line#HOST|}"
        level="${line%%|*}"; line="${line#*|}"
        id="${line%%|*}"; line="${line#*|}"
        title="${line%%|*}"; line="${line#*|}"
        sentence="${line%%|*}"
        fix="${line#*|}"
        last_level=""
        case "$level" in
          fix)
            found=$((found+1))
            crit "$sentence"
            add_finding "CRIT" "$id" "${title:-app}" "$sentence" "$fix"
            ;;
          warn)
            found=$((found+1))
            warn "$sentence"
            add_finding "WARN" "$id" "${title:-app}" "$sentence" "$fix"
            ;;
        esac
        ;;
      UNCHECKED_COUNT\|*)
        line="${line#UNCHECKED_COUNT|}"
        unchecked="${line%%|*}"
        ran="${line#*|}"
        ;;
      PROOF\|*)
        SERVER_ADDRESS_PROOF="${line#PROOF|}"
        ;;
      SKIP\|*)
        line="${line#SKIP|}"
        sentence="${line%%|*}"
        fix="${line#*|}"
        warn "$sentence"
        add_finding "WARN" "server-key-placeholder" "app" "$sentence" "$fix"
        return
        ;;
    esac
  done <<EOF
$output
EOF

  # The checks that could not run and are no finding of their own, a line
  # for each reason: never read as a pass (#12759), and checks that did not
  # run, as this script's own that could not (#13101). --json lists them a
  # check at a time, from SERVER_UNCHECKED. CHECKS|WHY|FIX.
  while IFS= read -r line; do
    [ -n "$line" ] || continue
    title="${line%%|*}"
    sentence="${line#*|}"
    fix="See Admin > OneUptime Health, and read the app pod's log: kubectl -n $NAMESPACE logs deploy/${RELEASE}-app --tail=200"
    case "$sentence" in
      *\|*)
        fix="${sentence#*|}"
        sentence="${sentence%%|*}"
        ;;
    esac
    skipped "$title: $sentence"
    add_finding "SKIP" "server-checks-not-run" "$title" "$sentence" "$fix"
  done <<EOF
$unchecked_lines
EOF

  case "$unchecked" in
    ''|*[!0-9]*) unchecked=0 ;;
  esac
  case "$ran" in
    ''|*[!0-9]*) ran=0 ;;
  esac

  if [ "$found" -eq 0 ] && [ "$unchecked" -gt 0 ]; then
    info "Nothing wrong found in $ran of the server's $((ran + unchecked)) checks; $unchecked could not run."
  elif [ "$found" -eq 0 ]; then
    # The queues are moving only when the app read that a server works each
    # of them and their scheduled jobs are on time: it lists queue-workers.
    case "$checked" in
      *,queue-workers,*)
        ok "PostgreSQL, ClickHouse and Valkey answer, migrations are complete, the queues are moving and the server is set up"
        ;;
      *)
        ok "PostgreSQL, ClickHouse and Valkey answer, migrations are complete and the server is set up"
        info "Whether a server takes jobs from the background queues could not be read: Valkey may not list its connections (CLIENT LIST), or OneUptime is older than this check."
        ;;
    esac
  fi

  for entry in ${infos[@]+"${infos[@]}"}; do
    case "$entry" in
      INFO\|*) info "${entry#INFO|}" ;;
      DETAIL\|*) note "        - ${entry#DETAIL|}" ;;
    esac
  done

  check_script_release_mismatch
}

# Seconds the app pod's own checks may take in all (#12760): the script
# above gives up on the app at 20, so this stops only a kubectl exec that
# hangs.
SERVER_FINDINGS_TIMEOUT=30

# Runs a command and stops it after <seconds>, answering 124 then, as
# timeout(1) does, which macOS does not have. The command runs in a process
# group of its own, so what it started stops with it. Its stderr is not
# shown. A sleep that cannot run stops nothing: the command then has no
# deadline, rather than none of its time.
run_within() {
  local seconds="$1"; shift
  (
    set -m
    started=$SECONDS
    "$@" </dev/null &
    job=$!
    ( sleep "$seconds" && kill -TERM -- "-$job" ) </dev/null >/dev/null 2>&1 &
    watcher=$!
    wait "$job"
    status=$?
    kill -TERM -- "-$watcher" 2>/dev/null
    if [ "$status" -gt 128 ] && [ $((SECONDS - started)) -ge "$seconds" ]; then
      exit 124
    fi
    exit "$status"
  ) 2>/dev/null
}

# Why node could not run in the app pod $1, which Kubernetes did not refuse
# (that is access-exec-refused), from kubectl's words ($2) and the pod as
# check_pod_health read it (#13099). Sets APP_EXEC_CAUSE, the words after
# the pod's name in a finding, and APP_EXEC_FIX:
#   - the app container is not running (kubectl says so, or it waits in
#     CrashLoopBackOff), or the pod is not Ready: its log says why;
#   - kubectl could not reach the pod's node: the node is the problem;
#   - anything else: kubectl's words, and to run this again.
# Never the exec permission: the doctor is run when the app is down, and a
# permission it has would not help.
APP_EXEC_CAUSE=""
APP_EXEC_FIX=""
explain_app_exec_failure() {
  local pod="$1" why="$2" state node ready waiting
  state=$(printf '%s\n' "$ONEUPTIME_POD_LINES" | awk -F'|' -v pod="$pod" -v container="${RELEASE}-app" '
    $1 == "P" { here = ($2 == pod); if (here) { node = $4; ready = $5 }; next }
    here && $1 == "C" && $2 == container { waiting = $4 }
    END { print node "|" ready "|" waiting }')
  node="${state%%|*}"; state="${state#*|}"
  ready="${state%%|*}"
  waiting="${state#*|}"
  case "$why" in
    *"error dialing backend"*|*"no preferred addresses"*|*":10250"*)
      APP_EXEC_CAUSE=": the API server could not reach the Kubernetes node it runs on${node:+, $node} ($why)"
      APP_EXEC_FIX="Check that node: kubectl get node${node:+ $node}, then kubectl describe node${node:+ $node}. The API server reaches a pod's containers through its node's kubelet (port 10250), for kubectl exec and logs alike: a node that is down or NotReady, or a firewall in between, stops both. Then run this again."
      return
      ;;
    *"container not found"*|*"is not running"*|*"stopped container"*)
      APP_EXEC_CAUSE=", whose app container is not running ($why)"
      ;;
    *)
      if [ -n "$waiting" ]; then
        APP_EXEC_CAUSE=", whose app container is in $waiting ($why)"
      elif [ -n "$ready" ] && [ "$ready" != "True" ]; then
        APP_EXEC_CAUSE=", which is not Ready ($why)"
      else
        APP_EXEC_CAUSE=" ($why)"
        APP_EXEC_FIX="Run this again. If it fails the same way, kubectl's error says what stopped it."
        return
      fi
      ;;
  esac
  APP_EXEC_FIX="Read why the app container is not running or not ready: kubectl -n $NAMESPACE describe pod $pod, and its log, kubectl -n $NAMESPACE logs $pod -c ${RELEASE}-app --previous (the run before its last restart). A crash-looping pod's own finding quotes the error it ended with. Then run this again."
}

# Which runtime the app pod answered with: "rust" (oneuptime in-container)
# or "node" (legacy node -e on pre-Rust images), remembered across checks
# in the same run so an older Node.js app pod only falls back once (#14270).
APP_POD_RUNTIME=""

app_exec_runner() {
  if [ "$APP_POD_RUNTIME" = "node" ]; then
    printf '%s' "node"
  else
    printf '%s' "oneuptime"
  fi
}

# Whether the last kc_exec failed because the container does not ship $1
# (for example, an older Node.js app image has no `oneuptime` binary).
# Never matches "container not found" or Forbidden.
app_exec_missing_binary() {
  local binary="$1" err=""
  if kube_refused; then
    return 1
  fi
  err=$(cat "$KUBE_ERR_FILE" 2>/dev/null || true)
  case "$err" in
    *"executable file not found"*) return 0 ;;
    *"exec: \"${binary}\":"*|*"exec: '${binary}':"*) return 0 ;;
    *"${binary}: not found"*|*"${binary}: No such file or directory"*|*"${binary}: no such file or directory"*) return 0 ;;
  esac
  return 1
}

# What kubectl said when the app pod check ran and printed nothing (kube_error),
# else how the command ended: a process killed for its memory ends with 137.
exec_failure_words() {
  local why ended runner
  runner=$(app_exec_runner)
  why=$(kube_error)
  if [ -z "$why" ]; then
    ended=$(grep -oE 'command terminated with exit code [0-9]+' "$KUBE_ERR_FILE" 2>/dev/null | tail -n 1)
    if [ -n "$ended" ]; then
      why="${runner} printed nothing: ${ended}"
    fi
  fi
  printf '%s' "${why:-kubectl exec gave no output}"
}

# What OneUptime Health says needs attention, asked from inside the app pod. A
# check the server can make itself goes there, not into this script:
# oneuptime doctor --kubernetes prints what OneUptime Health finds too (#13105).
check_server_findings() {
  section "OneUptime's own checks"
  local pod
  pod=$(first_ready_pod "app=${RELEASE}-app")
  if [ -z "$pod" ]; then
    crit "No running app pod, so OneUptime cannot say how it is."
    add_finding "CRIT" "app-pod-missing" "app" "No app pod is running" \
      "kubectl -n $NAMESPACE describe pod -l app=${RELEASE}-app, and read its events and logs."
    return
  fi
  step "pod: $pod"
  if [ "$ACCESS_EXEC" = "no" ]; then
    not_allowed "exec into pods"
    return
  fi

  local output="" status=0
  if [ "$APP_POD_RUNTIME" != "node" ]; then
    output=$(run_within "$SERVER_FINDINGS_TIMEOUT" kc_exec "$pod" oneuptime in-container server-findings "$CHART_FINDINGS_SAID" "$NAMESPACE" "$RELEASE") || status=$?
    if [ -n "$output" ]; then
      APP_POD_RUNTIME="rust"
    elif [ "$status" -ne 124 ] && app_exec_missing_binary "oneuptime"; then
      APP_POD_RUNTIME="node"
    fi
  fi
  if [ "$APP_POD_RUNTIME" = "node" ]; then
    status=0
    output=$(run_within "$SERVER_FINDINGS_TIMEOUT" kc_exec "$pod" node -e "$SERVER_FINDINGS_SCRIPT" "$CHART_FINDINGS_SAID" "$NAMESPACE" "$RELEASE") || status=$?
  fi
  if [ "$status" -eq 124 ]; then
    # Stopped: said as the app not answering, never as no runtime to run - in
    # the words ServerFindings.js says it with when the script ends itself
    # (#12819), which a script stopped cannot.
    output="${output:+$output
}HOST|fix|server-not-answering|app|OneUptime did not answer its own health check within $SERVER_FINDINGS_TIMEOUT seconds, so the doctor could not tell how its databases, migrations, queues and setup are. A datastore may be hanging.|Read the app pod's log: kubectl -n $NAMESPACE logs deploy/${RELEASE}-app --tail=200. Then run this script again."
  fi
  if [ -z "$output" ]; then
    local runner
    runner=$(app_exec_runner)
    APP_EXEC_ERROR=$(exec_failure_words)
    # Refused (RBAC, or a policy that turns exec away): every check that
    # runs something in a pod would be, so they are named once and skipped.
    if kube_refused; then
      ACCESS_EXEC=no
      refused_access "exec into pods" "create pods --subresource=exec" "$EXEC_CHECKS" "$APP_EXEC_ERROR"
      return
    fi
    explain_app_exec_failure "$pod" "$APP_EXEC_ERROR"
    skipped "Could not run $runner in $pod, so OneUptime's own checks did not run: $APP_EXEC_ERROR"
    add_finding "SKIP" "server-unchecked" "app" \
      "Could not run $runner in the app pod $pod$APP_EXEC_CAUSE, so OneUptime could not say how its databases, migrations, queues and setup are" \
      "$APP_EXEC_FIX"
    return
  fi

  report_server_findings "$output"
}

# Why check_server_findings could not run node in the app pod, so the
# address check, which runs node there too, does not say so twice.
APP_EXEC_ERROR=""

# ---------------------------------------------------------------------------
# 10b. What the chart found wrong with your values (#12860)
#
# The warnings helm install and helm upgrade print once, at the end of their
# output (NOTES.txt): they scroll away in a CI log, and Argo CD, which renders
# the chart with helm template, never shows them. The chart also renders them
# into the ConfigMap <release>-chart-findings, findings.txt one line a
# finding: SEVERITY|ID|WHAT IS WRONG|FIX. Read with kubectl alone, before
# OneUptime's own checks, so they are said when no app pod runs too; the app
# reads the same ConfigMap, and its copy is then left out.
# ---------------------------------------------------------------------------

# 1 once the chart's findings were read here, for check_server_findings.
CHART_FINDINGS_SAID=0

# Turns findings.txt's lines into findings: fix is CRIT, warn is WARN.
report_chart_findings() {
  local output="$1"
  local line level chart_id id sentence fix found=0

  while IFS= read -r line; do
    case "$line" in
      fix\|*|warn\|*)
        level="${line%%|*}"; line="${line#*|}"
        chart_id="${line%%|*}"
        # Its id, as OneUptime's own checks name the same finding (#12821).
        id="chart-configuration${chart_id:+-$chart_id}"
        line="${line#*|}"
        sentence="${line%%|*}"
        fix="${line#*|}"
        found=$((found+1))
        if [ "$level" = "fix" ]; then
          crit "$sentence"
          add_finding "CRIT" "$id" "Helm chart" "$sentence" "${fix:-Change it in your Helm values and run helm upgrade.}"
        else
          warn "$sentence"
          add_finding "WARN" "$id" "Helm chart" "$sentence" "${fix:-Change it in your Helm values and run helm upgrade.}"
        fi
        ;;
    esac
  done <<EOF
$output
EOF

  if [ "$found" -eq 0 ]; then
    ok "The chart found nothing wrong with your values when it last rendered them"
  fi
}

check_chart_findings() {
  section "What the chart found in your values"
  local output
  if ! output=$(kc get configmap "${RELEASE}-chart-findings" -o 'jsonpath={.data.findings\.txt}' 2>/dev/null); then
    info "No ${RELEASE}-chart-findings ConfigMap could be read: the chart is from before it (the next helm upgrade adds it), or you may not read ConfigMaps in ${NAMESPACE}."
    return
  fi
  CHART_FINDINGS_SAID=1

  report_chart_findings "$output"
}

# ---------------------------------------------------------------------------
# 10c. Settings whose default changed (#12836)
#
# The chart's values.yaml set telemetryWaitForAsyncInsert to false from
# 11.6.0, and 18.1.0 changed it to true. A values file copied from an older
# chart keeps false through every upgrade, as if someone had chosen it:
# OneUptime then acknowledges telemetry, audit log entries and metrics before
# ClickHouse has stored them, and a write ClickHouse refuses, or holds when it
# stops, is lost. OneUptime's own checks say so (Telemetry writes, the
# finding telemetry-fire-and-forget) when they run; read here from the
# environment the chart gives OneUptime's pods, it is said when they cannot
# too, as npm run doctor says it of config.env
# (Scripts/Install/ChangedDefaults.js).
# ---------------------------------------------------------------------------

check_changed_defaults() {
  section "Settings whose default changed"
  local listed why
  if ! listed=$(kc get pods -l appname=oneuptime \
    -o jsonpath='{range .items[*]}{.metadata.name}{range .spec.containers[*]}{"|"}{.env[?(@.name=="TELEMETRY_WAIT_FOR_ASYNC_INSERT")].value}{end}{"\n"}{end}' \
    2>"$KUBE_ERR_FILE"); then
    why=$(kube_error)
    why="${why:-kubectl gave no reason}"
    skipped "Could not read OneUptime's pods ($why), so their settings were not checked."
    add_finding "SKIP" "telemetry-writes-unchecked" "Telemetry writes" \
      "Could not read OneUptime's pods ($why), so whether they acknowledge telemetry before ClickHouse has stored it was not checked" \
      "Run '$(kubectl_words) -n $NAMESPACE get pods -l appname=oneuptime' and fix what it says, then run this again."
    return
  fi
  # A line a pod: its name, then each container's value, the last of two
  # being the one it runs with (extraEnv). Off as OneUptime reads it
  # (AnalyticsDatabaseService): false or 0, in any case.
  local off value
  off=$(printf '%s\n' "$listed" | awk -F'|' '
    {
      for (i = 2; i <= NF; i++) {
        n = split($i, values, " ")
        if (n > 0 && (tolower(values[n]) == "false" || values[n] == "0")) { count++; if (value == "") value = values[n]; break }
      }
    }
    END { if (count) print count "|" value }')
  if [ -z "$off" ]; then
    ok "telemetryWaitForAsyncInsert: OneUptime acknowledges telemetry once ClickHouse has stored it"
    return
  fi
  value="${off#*|}"
  off="${off%%|*}"
  local pods_word="pods run"
  [ "$off" = 1 ] && pods_word="pod runs"
  local said=0 f
  for f in ${FINDINGS[@]+"${FINDINGS[@]}"}; do
    case "$f" in
      "WARN|Telemetry writes|"*|"CRIT|Telemetry writes|"*) said=1 ;;
    esac
  done
  if [ "$said" = 1 ]; then
    info "telemetryWaitForAsyncInsert is false, the chart's default before 18.1.0: $off of OneUptime's $pods_word with TELEMETRY_WAIT_FOR_ASYNC_INSERT=$value, as OneUptime's own checks said above (Telemetry writes)."
    return
  fi
  warn "telemetryWaitForAsyncInsert is false, the chart's default before 18.1.0: $off of OneUptime's $pods_word with TELEMETRY_WAIT_FOR_ASYNC_INSERT=$value, so OneUptime acknowledges telemetry before ClickHouse has stored it."
  add_finding "WARN" "telemetry-fire-and-forget" "Telemetry writes" \
    "telemetryWaitForAsyncInsert is false, the chart's default before 18.1.0 ($off of OneUptime's $pods_word with TELEMETRY_WAIT_FOR_ASYNC_INSERT=$value), so OneUptime acknowledges telemetry, audit log entries and metrics before ClickHouse has stored them: a write ClickHouse refuses, or holds when it stops, is lost" \
    "Set telemetryWaitForAsyncInsert to true in your Helm values, or remove it (true is the default since 18.1.0), and run helm upgrade, so each write is acknowledged once ClickHouse has stored it. https://oneuptime.com/docs/installation/upgrading#settings-whose-default-changed"
}

# ---------------------------------------------------------------------------
# 11. The address people open, and its certificate (#7051)
#
# What `npm run doctor` checks from a Docker Compose host, from both sides of
# whatever stands in front of OneUptime here - a cloud load balancer, an
# ingress controller with cert-manager, or OneUptime's own gateway with
# ssl.provision:
#
#   - from inside the cluster, with node in the app pod: whether `host` (the
#     HOST the pod runs with) resolves, the certificate it presents (who
#     issued it, which names it covers, until when, whether it is trusted),
#     and whether a request to it reaches this OneUptime - the address proof
#     OneUptime's own checks answered, which only this installation accepts,
#     so another server or a default backend there is told apart. The answer
#     says how that request arrived, so an ingress that changes the host
#     name or drops X-Forwarded-Proto is named too;
#   - from this computer, with curl when it is installed: whether a browser
#     here would reach it and accept its certificate;
#   - what the ingress, load balancer or CDN in front lets through (#12976):
#     once the address reaches this OneUptime, OneUptime itself opens it as a
#     visitor does - a WebSocket for live updates, bodies of 5 and 50 MB,
#     OTLP over gRPC - and says what did not get through, with the fix of
#     the proxy it found, in the words npm run doctor and Admin > Health >
#     Network & domains say (ADDRESS_CHECK_SCRIPT below).
#
# Every request from this computer, and every one the app pod's script
# makes to the address, is a GET that carries no key and changes nothing,
# and gives up quickly (EXTERNAL_* below): an address that does not answer
# says so in seconds. Only ADDRESS_CHECK_SCRIPT presents a key, to the app
# in its own pod, as SERVER_FINDINGS_SCRIPT does.
# ---------------------------------------------------------------------------

# Seconds a request from this computer may take to connect, and in all.
EXTERNAL_CONNECT_TIMEOUT=5
EXTERNAL_MAX_TIME=10

# Run with node inside the app pod, with the address proof as its argument
# (empty without one). Prints HOST|<host>|<http or https> first when there
# is an address to check, then one line a finding:
# LEVEL|TITLE|WHAT IT SAW|FIX|ID, LEVEL fix, warn, ok or info (ID: #12821).
EXTERNAL_ADDRESS_SCRIPT='
const dns = require("dns");
const http = require("http");
const https = require("https");
const net = require("net");
const tls = require("tls");
const clean = (text) => String(text || "").replace(/[|\s]+/g, " ").trim();
const say = (level, title, sentence, fix, id) => {
  console.log([level, title, clean(sentence), clean(fix), id].join("|"));
};
/* kubectl exec waits for this script: it never takes longer than this. */
setTimeout(() => {
  say("warn", "Address", "Checking the address took longer than 30 seconds and was stopped.", "Run this script again. If it stops again, the address does not answer from inside the cluster.", "address-check-timed-out");
  process.exit(0);
}, 30000).unref();
const WORDS = {
  ENOTFOUND: "the name does not resolve",
  EAI_AGAIN: "the name does not resolve",
  ECONNREFUSED: "connection refused",
  ETIMEDOUT: "no answer in time",
  ECONNRESET: "the connection was closed",
  EHOSTUNREACH: "the host cannot be reached",
  ENETUNREACH: "the network cannot be reached",
  DEPTH_ZERO_SELF_SIGNED_CERT: "it is self-signed",
  SELF_SIGNED_CERT_IN_CHAIN: "it is signed by a certificate authority of its own",
  UNABLE_TO_VERIFY_LEAF_SIGNATURE: "its issuer is not one browsers know, or the chain is incomplete",
  UNABLE_TO_GET_ISSUER_CERT_LOCALLY: "its issuer is not one browsers know, or the chain is incomplete",
};
const wordsOf = (code) => WORDS[code] || clean(code) || "no answer";
const listOf = (names) => names.length <= 3 ? names.join(", ") : names.slice(0, 3).join(", ") + " and " + (names.length - 3) + " more";
const DAY = 24 * 60 * 60 * 1000;
const WARN_DAYS = 14;
const host = String(process.env.HOST || "").trim();
const protocol = String(process.env.HTTP_PROTOCOL || "").trim().toLowerCase() === "https" ? "https" : "http";
const proof = /^[0-9a-f]{32}\.[0-9a-f]{64}$/.test(process.argv[1] || "") ? process.argv[1] : "";
const shape = /^(?:\[([0-9A-Fa-f:.]+)\]|([A-Za-z0-9.-]+))(?::([0-9]{1,5}))?$/.exec(host);
const hostname = shape ? (shape[1] || shape[2]).toLowerCase() : "";
const isIp = Boolean(shape) && net.isIP(hostname) !== 0;
const isLoopback = ["localhost", "ingress", "0.0.0.0", "::", "::1"].indexOf(hostname) !== -1 || /^127\./.test(hostname) || /\.localhost$/.test(hostname);
const port = shape && shape[3] ? Number(shape[3]) : protocol === "https" ? 443 : 80;
const base = protocol + "://" + host;
const lookup = (name) => new Promise((resolve) => {
  const timer = setTimeout(() => resolve({ error: "ETIMEDOUT" }), 5000);
  dns.lookup(name, { all: true }, (error, addresses) => {
    clearTimeout(timer);
    resolve(error ? { error: error.code || "ENOTFOUND" } : { addresses: (addresses || []).map((entry) => entry.address) });
  });
});
const certificateOf = () => new Promise((resolve) => {
  let settled = false;
  const finish = (answer) => {
    if (!settled) {
      settled = true;
      resolve(answer);
    }
  };
  const socket = tls.connect({ host: hostname, port: port, servername: isIp ? undefined : hostname, rejectUnauthorized: false, timeout: 5000 }, () => {
    const certificate = socket.getPeerCertificate() || {};
    finish({ authorized: socket.authorized === true, reason: socket.authorizationError ? String(socket.authorizationError.code || socket.authorizationError) : "", certificate: certificate, isForAnotherName: Boolean(tls.checkServerIdentity(hostname, certificate)) });
    socket.end();
  });
  socket.on("timeout", () => {
    socket.destroy();
    finish({ error: "ETIMEDOUT" });
  });
  socket.on("error", (error) => finish({ error: (error && error.code) || "ERROR" }));
});
const get = (url) => new Promise((resolve) => {
  let settled = false;
  const finish = (answer) => {
    if (!settled) {
      settled = true;
      resolve(answer);
    }
  };
  let request;
  try {
    request = (url.indexOf("https:") === 0 ? https : http).get(url, { rejectUnauthorized: false, timeout: 10000 }, (response) => {
      let body = "";
      response.setEncoding("utf8");
      response.on("data", (chunk) => {
        if (body.length < 65536) {
          body += chunk;
        }
      });
      response.on("end", () => {
        let json = null;
        try {
          json = JSON.parse(body);
        } catch (error) {
          json = null;
        }
        finish({ status: response.statusCode, json: json });
      });
    });
  } catch (error) {
    finish({ error: (error && error.code) || "EINVAL" });
    return;
  }
  request.on("timeout", () => {
    request.destroy();
    finish({ error: "ETIMEDOUT" });
  });
  request.on("error", (error) => finish({ error: (error && error.code) || "ERROR" }));
});
const checkCertificate = async () => {
  const presented = await certificateOf();
  const certificateFix = "With cert-manager, kubectl describe certificate -A shows why it was not issued or renewed. With ssl.provision, the worker and app pod logs say why: look for CoreSSL.";
  if (presented.error) {
    say("warn", "HTTPS", "From inside the cluster, " + hostname + " does not answer over HTTPS on port " + port + " (" + wordsOf(presented.error) + ").", "If people can open " + base + " from elsewhere, nothing is wrong: some clusters cannot reach their own load balancer. If they cannot, check that the load balancer or ingress for " + hostname + " listens on port " + port + ".", "https-not-answering");
    return;
  }
  const certificate = presented.certificate;
  const issuer = (certificate.issuer && (certificate.issuer.O || certificate.issuer.CN)) || "an unknown issuer";
  const names = String(certificate.subjectaltname || "").split(",").map((name) => name.trim().replace(/^(DNS|IP Address):/, "")).filter(Boolean);
  const validTo = new Date(certificate.valid_to);
  const isDated = !Number.isNaN(validTo.getTime());
  const until = isDated ? validTo.toISOString().slice(0, 10) : "an unknown date";
  const daysLeft = isDated ? Math.floor((validTo.getTime() - Date.now()) / DAY) : null;
  // A certificate that lives less than 90 days, as an ACME server of your own may issue for a day (#12984), expires soon in the same share of its life.
  const lifetime = validTo.getTime() - new Date(certificate.valid_from).getTime();
  const warnMs = WARN_DAYS * DAY * (lifetime > 0 && lifetime < 89 * DAY ? lifetime / (90 * DAY) : 1);
  const isExpiringSoon = isDated && validTo.getTime() - Date.now() < warnMs;
  if (daysLeft !== null && daysLeft < 0) {
    say("fix", "HTTPS", "The certificate " + hostname + " presents expired on " + until + ", so browsers refuse it.", certificateFix, "certificate-expired");
  } else if (presented.isForAnotherName) {
    say("fix", "HTTPS", "The certificate " + hostname + " presents is not for it: it is for " + (names.length > 0 ? listOf(names) : "no host name") + ", from " + issuer + ", so browsers refuse it.", "Have a certificate issued for " + hostname + ": name it in the tls hosts of your Ingress, or set ssl.provision for host in your Helm values. " + certificateFix, "certificate-wrong-name");
  } else if (!presented.authorized) {
    say("fix", "HTTPS", "Browsers do not trust the certificate " + hostname + " presents: " + wordsOf(presented.reason) + " (from " + issuer + ").", "If it comes from a certificate authority of your own, nothing is wrong for computers that trust it. Otherwise: " + certificateFix, "certificate-untrusted");
  } else if (isExpiringSoon) {
    say("warn", "HTTPS", "The certificate for " + hostname + " expires on " + until + ", in " + (daysLeft >= 1 ? daysLeft + " days" : Math.floor((validTo.getTime() - Date.now()) / 3600000) + " hours") + ", and has not been renewed yet.", certificateFix, "certificate-expiring");
  } else {
    say("ok", "HTTPS", "The certificate for " + hostname + ", from " + issuer + ", covers " + listOf(names) + " and is valid until " + until + ".", "", "certificate-valid");
  }
};
const checkReach = async () => {
  if (!proof) {
    say("info", "Address", "Whether " + base + " reaches this OneUptime was not checked: OneUptime did not answer its own checks above.", "", "address-reach-unchecked");
    return;
  }
  const reached = await get(base + "/status-page-api/custom-domain-readiness/" + proof);
  if (reached.error) {
    say("warn", "Address", "From inside the cluster, " + base + " could not be opened (" + wordsOf(reached.error) + ").", "If people can open it from elsewhere, nothing is wrong: some clusters cannot reach their own load balancer. If they cannot, point " + hostname + " at the external address of the load balancer or ingress people reach OneUptime through.", "address-unreachable-from-cluster");
    return;
  }
  if (reached.status !== 200) {
    say("fix", "Address", base + " answers (HTTP " + reached.status + "), but not as this OneUptime, so people who open it do not reach this installation.", "Point " + hostname + " at the external address of the load balancer or ingress people reach this OneUptime through, and check that it passes every request for " + hostname + " on to OneUptime.", "address-not-this-oneuptime");
    return;
  }
  say("ok", "Address", "From inside the cluster, " + base + " reaches this OneUptime.", "", "address-reaches");
  const seen = reached.json && typeof reached.json.request === "object" ? reached.json.request : null;
  if (!seen) {
    return;
  }
  const reachedAs = String(seen.host || "").toLowerCase().replace(/^\[|\]$/g, "").replace(/\.$/, "");
  if (reachedAs !== hostname.replace(/\.$/, "")) {
    const as = reachedAs ? "as " + reachedAs : "with no host name it could read";
    const hostFix = "Have it pass on the Host header the browser sent: ingress-nginx, Traefik and cloud load balancers do unless told otherwise. Look for an upstream-vhost annotation or a Host rewrite on the route to OneUptime.";
    if (reachedAs === "localhost" || reachedAs === "ingress") {
      say("warn", "Address", "The ingress or load balancer in front of OneUptime changes the host name: a request to " + base + " reached OneUptime " + as + ". The dashboard still opens, but status pages and dashboards on their own domains cannot be served through it.", hostFix, "proxy-rewrites-host");
    } else {
      say("fix", "Address", "The ingress or load balancer in front of OneUptime changes the host name: a request to " + base + " reached OneUptime " + as + ", so people who open " + base + " are told OneUptime is not set up for that address, and signing in fails.", hostFix, "proxy-rewrites-host");
    }
  }
  if (protocol === "https" && seen.isHttps === false) {
    say("warn", "Address", "The ingress or load balancer that ends TLS in front of OneUptime drops X-Forwarded-Proto: OneUptime took an HTTPS request to " + base + " for plain HTTP. Links it writes for status pages start with http://, the sign-in cookies of status pages and dashboards on custom domains are not kept on HTTPS, and Twilio calls to incoming call policies are refused.", "Have it send X-Forwarded-Proto: https. ingress-nginx sends it when it ends TLS itself; behind a load balancer that ends TLS before it, set use-forwarded-headers to true in the ingress-nginx ConfigMap.", "proxy-drops-forwarded-proto");
  }
};
const main = async () => {
  if (!shape) {
    say("warn", "Address", "host in your Helm values (" + (clean(host) || "empty") + ") is not a host name, so the address people open was not checked.", "Set host to the domain people open OneUptime at, such as oneuptime.example.com, then run helm upgrade.", "host-invalid");
    return;
  }
  if (isLoopback) {
    say("warn", "Address", "host in your Helm values is " + hostname + ": the links OneUptime sends lead nowhere, and people who open it at any other address are told it is not set up for that address.", "Set host to the domain people open OneUptime at, such as oneuptime.example.com, then run helm upgrade.", "host-loopback");
    return;
  }
  console.log("HOST|" + host + "|" + protocol);
  if (!isIp) {
    const resolved = await lookup(hostname);
    if (resolved.error) {
      say("warn", "Address", "From inside the cluster, " + hostname + " does not resolve (" + wordsOf(resolved.error) + "), so it was not opened from here.", "If it resolves elsewhere, nothing is wrong. If not, create a DNS record for " + hostname + " that points at the external address of the load balancer or ingress people reach OneUptime through.", "host-does-not-resolve");
      return;
    }
    say("ok", "Address", hostname + " resolves to " + listOf(resolved.addresses) + " inside the cluster.", "", "host-resolves");
  }
  if (protocol === "https") {
    await checkCertificate();
  }
  await checkReach();
};
main()
  .catch((error) => {
    say("warn", "Address", "The address could not be checked (" + clean(error && error.message) + ").", "Run this script again.", "address-check-failed");
  })
  .then(() => process.exit(0));
'

# Set from the script's HOST line.
EXTERNAL_HOST=""
EXTERNAL_PROTOCOL=""

# Turns the script's lines into findings: fix is CRIT, warn is WARN. $2:
# the ids the address check said already (address_check_ids), each said
# once, in OneUptime's words (#12976).
report_external_address() {
  local output="$1" said_ids=" ${2:-} "
  local line level title sentence fix id

  while IFS= read -r line; do
    case "$line" in
      HOST\|*)
        line="${line#HOST|}"
        EXTERNAL_HOST="${line%%|*}"
        EXTERNAL_PROTOCOL="${line#*|}"
        ;;
      fix\|*|warn\|*|ok\|*|info\|*)
        level="${line%%|*}"; line="${line#*|}"
        title="${line%%|*}"; line="${line#*|}"
        sentence="${line%%|*}"; line="${line#*|}"
        fix="${line%%|*}"
        id=""
        case "$line" in
          *\|*) id="${line#*|}" ;;
        esac
        if [ -n "$id" ]; then
          case "$said_ids" in
            *" $id "*) continue ;;
          esac
        fi
        case "$level" in
          fix)  crit "$sentence"; add_finding "CRIT" "$id" "$title" "$sentence" "$fix" ;;
          warn) warn "$sentence"; add_finding "WARN" "$id" "$title" "$sentence" "$fix" ;;
          ok)   ok "$sentence" ;;
          *)    info "$sentence" ;;
        esac
        ;;
    esac
  done <<EOF
$output
EOF
}

# What the proxy in front lets through (#12976), run with node inside the
# app pod once the address reaches this OneUptime: it asks the app, with the
# key the pod already holds, to open HOST as a visitor does - a WebSocket for
# live updates, bodies of 5 and 50 MB, OTLP over gRPC
# (Common/Server/Utils/Network/AddressCheck) - and prints what did not get
# through as the app words it, with the fix of the proxy its answers named:
# LEVEL|TITLE|WHAT IS WRONG|FIX|ID|GUIDE, as SERVER_FINDINGS_SCRIPT prints
# OneUptime's own findings. Then PASSED|<what got through>, UNREACHED|<why
# the app could not open the address itself>, or ERROR|<why it did not
# finish>. A POST to /api/admin/health/address-check, the key in the
# clusterkey header, URI-encoded, following no redirect, and only when the
# key is not one the app refuses from every caller, as SERVER_FINDINGS_SCRIPT
# asks. The app gives each step 5 seconds and the bodies 15, so it answers
# within half a minute: one that takes 45 is stuck.
ADDRESS_CHECK_SCRIPT='
const port = process.env.PORT || "3002";
const clean = (text) => String(text || "").replace(/[|\s]+/g, " ").trim();
const host = String(process.env.HOST || "").trim();
const protocol = String(process.env.HTTP_PROTOCOL || "").trim().toLowerCase() === "https" ? "https" : "http";
const base = protocol + "://" + host;
const WORDS = {
  ECONNREFUSED: "connection refused",
  ENOTFOUND: "the name does not resolve",
  EAI_AGAIN: "the name does not resolve",
  ETIMEDOUT: "no answer in time",
  ECONNRESET: "the connection was closed",
  EHOSTUNREACH: "the host cannot be reached",
  ENETUNREACH: "the network cannot be reached",
};
const wordsOf = (code) => WORDS[code] || clean(code) || "no answer";
const unanswered = (why) => {
  console.log("ERROR|What the proxy in front of OneUptime lets through to " + clean(base) + " was not checked: OneUptime did not finish the check (" + clean(why) + ").");
};
const megabytesOf = (bytes) => Number((Math.max(0, Number(bytes) || 0) / (1000 * 1000)).toFixed(1)) + " MB";
const listed = (items) => (items.length <= 1 ? items.join("") : items.slice(0, -1).join(", ") + " and " + items[items.length - 1]);
/*
 * The rule of EnvironmentConfig.isShippedSecretValue, which this pod cannot
 * import, as SERVER_FINDINGS_SCRIPT keeps it. Common runs both over the
 * same values, so they never drift apart.
 */
const isShippedSecretValue = (value) => {
  const trimmed = String(value || "").trim();
  return trimmed === "" || trimmed === "secret" || trimmed.indexOf("please-change-this") !== -1;
};
/*
 * The key, as the app reads it and SERVER_FINDINGS_SCRIPT asks with it: from
 * the file ONEUPTIME_SECRET_FILE names when it is set (#13114), else
 * ONEUPTIME_SECRET. A file it cannot read, as a key the app refuses, is said
 * by those checks: this one is then not asked.
 */
const keyFile = String(process.env.ONEUPTIME_SECRET_FILE || "").trim();
const readKey = (file) => {
  try {
    return require("fs").readFileSync(file, "utf8").trim();
  } catch (error) {
    return "";
  }
};
const secret = keyFile ? readKey(keyFile) : process.env.ONEUPTIME_SECRET || "";
if (!isShippedSecretValue(secret)) {
  /*
   * A timer, not a signal on the request: ClusterKeyGuard holds the request
   * that presents the key to its headers, method and redirect. Unref, so an
   * answer ends the script.
   */
  setTimeout(() => {
    unanswered("no answer within 45 seconds");
    process.exit(0);
  }, 45000).unref();
  fetch("http://127.0.0.1:" + port + "/api/admin/health/address-check", {
    method: "POST",
    redirect: "manual",
    headers: { clusterkey: encodeURIComponent(secret) },
  })
    .then(async (response) => {
      /* No check on a release from before it (404), nor with a key the app does not take, which its own checks said. */
      if (response.status === 404 || response.status === 400 || response.status === 401) {
        return;
      }
      if (response.status !== 200) {
        unanswered("HTTP " + response.status);
        return;
      }
      const answer = await response.json();
      for (const finding of Array.isArray(answer.findings) ? answer.findings : []) {
        if (!finding || (finding.level !== "fix" && finding.level !== "warn" && finding.level !== "info")) {
          continue;
        }
        const guide = typeof finding.guidePath === "string" && finding.guidePath.indexOf("/") === 0 ? clean("https://oneuptime.com" + finding.guidePath) : "";
        console.log([finding.level, clean(finding.title), clean(finding.sentence), clean(finding.fixSentence), clean(finding.id)].concat(guide ? [guide] : []).join("|"));
      }
      const result = answer.result && typeof answer.result === "object" ? answer.result : null;
      const steps = result && Array.isArray(result.steps) ? result.steps : [];
      const stepOf = (name) => steps.find((step) => step && step.step === name) || null;
      const address = clean((result && result.address) || base);
      const dns = stepOf("dns");
      const reach = stepOf("reach");
      let unreached = "";
      if (dns && dns.outcome !== "ok") {
        unreached = dns.outcome === "failed" ? "the name does not resolve there" : wordsOf(dns.error || "ETIMEDOUT");
      } else if (reach && reach.outcome !== "ok") {
        unreached = reach.status ? "HTTP " + reach.status + ", not this OneUptime" : wordsOf(reach.error);
      }
      if (unreached) {
        console.log("UNREACHED|What the proxy in front of OneUptime lets through was not checked: from inside the cluster, " + address + " could not be opened (" + clean(unreached) + ").");
      }
      const passed = [];
      const websocket = stepOf("websocket");
      const size = stepOf("request-size");
      const grpc = stepOf("grpc");
      if (websocket && websocket.outcome === "ok") {
        passed.push("WebSocket connections are passed on");
      }
      if (size && size.outcome === "ok") {
        passed.push("requests of " + megabytesOf(size.bytes) + " get through");
      }
      if (grpc && grpc.outcome === "ok") {
        passed.push("OTLP over gRPC is answered");
      }
      if (passed.length > 0) {
        console.log("PASSED|Through " + address + ", " + listed(passed) + ".");
      }
    })
    .catch((error) => {
      unanswered(error && error.cause && error.cause.code ? wordsOf(error.cause.code) : error && error.message);
    });
}
'

# Seconds the address check may take in all: the script gives up on the app
# at 45, so this stops only a kubectl exec that hangs.
ADDRESS_CHECK_TIMEOUT=60

# Whether the address check ran, for check_ingress (#12976).
ADDRESS_CHECK_RAN=false

# The ids of the findings in the address check's lines, one space apart:
# report_external_address says each of them once, in OneUptime's words.
address_check_ids() {
  local line ids=""
  while IFS= read -r line; do
    case "$line" in
      fix\|*|warn\|*|info\|*)
        line="${line#*|}"; line="${line#*|}"; line="${line#*|}"; line="${line#*|}"
        ids="$ids ${line%%|*}"
        ;;
    esac
  done <<EOF
$1
EOF
  printf '%s\n' "${ids# }"
}

# Turns the address check's lines into findings, OneUptime's own, as
# report_server_findings does: fix is CRIT, warn is WARN, info is INFO.
report_address_check() {
  local output="$1"
  local line level title sentence fix id guide

  while IFS= read -r line; do
    case "$line" in
      fix\|*|warn\|*|info\|*)
        level="${line%%|*}"; line="${line#*|}"
        title="${line%%|*}"; line="${line#*|}"
        sentence="${line%%|*}"; line="${line#*|}"
        fix="${line%%|*}"
        id=""
        guide=""
        case "$line" in
          *\|*)
            line="${line#*|}"
            id="${line%%|*}"
            case "$line" in
              *\|*) guide="${line#*|}" ;;
            esac
            ;;
        esac
        case "$level" in
          fix)
            crit "$title: $sentence"
            add_finding "CRIT" "$id" "$title" "$sentence" "${fix:-See Admin > OneUptime Health.}${guide:+ Guide: $guide}" "server"
            ;;
          warn)
            warn "$title: $sentence"
            add_finding "WARN" "$id" "$title" "$sentence" "${fix:-See Admin > OneUptime Health.}${guide:+ Guide: $guide}" "server"
            ;;
          *)
            info "$title: $sentence"
            add_finding "INFO" "$id" "$title" "$sentence" "${fix:-See Admin > OneUptime Health.}${guide:+ Guide: $guide}" "server"
            ;;
        esac
        ;;
      PASSED\|*)
        ok "${line#PASSED|}"
        ;;
      UNREACHED\|*)
        info "${line#UNREACHED|}"
        add_finding "INFO" "address-check-unreachable" "Proxy" "${line#UNREACHED|}" \
          "If people can open it from elsewhere, nothing is wrong: some clusters cannot reach their own load balancer. Admin > Health > Network & domains checks it again."
        ;;
      ERROR\|*)
        info "${line#ERROR|}"
        add_finding "INFO" "address-check-unanswered" "Proxy" "${line#ERROR|}" \
          "Run this script again. If it happens again, read the app pod's log: kubectl -n $NAMESPACE logs deploy/${RELEASE}-app --tail=200"
        ;;
    esac
  done <<EOF
$output
EOF
}

# Whether HOST reaches this OneUptime from the computer this script runs on,
# as a browser here sees it: curl, with this computer's DNS and the
# certificate authorities it trusts.
check_address_from_here() {
  local host="$1" protocol="$2" proof="$3"
  local base="${protocol}://${host}"
  local url="${base}/"

  if ! command -v curl >/dev/null 2>&1; then
    info "curl is not installed on this computer, so ${base} was not opened from here."
    return
  fi

  if [ -n "$proof" ]; then
    url="${base}/status-page-api/custom-domain-readiness/${proof}"
  fi

  local out status code message
  out=$(curl -sS -o /dev/null --connect-timeout "$EXTERNAL_CONNECT_TIMEOUT" \
    --max-time "$EXTERNAL_MAX_TIME" -w 'HTTP_CODE=%{http_code}' "$url" 2>&1)
  status=$?
  code=$(printf '%s' "$out" | sed -n 's/.*HTTP_CODE=\([0-9][0-9]*\).*/\1/p' | tail -n1)
  message=$(printf '%s\n' "$out" | sed -n 's/^curl: ([0-9]*) //p' | head -n1 | cut -c1-200)

  local dns_fix="If people elsewhere can open it, this computer's DNS differs. If not, create a DNS record for the host that points at the external address of the load balancer or ingress people reach OneUptime through."
  local reach_fix="Check that the load balancer or ingress for ${host} accepts connections on its port from the internet, and that nothing between blocks it."

  case "$status" in
    0)
      if [ -z "$proof" ] && [ "$protocol" = "https" ]; then
        ok "From this computer, ${base} answers (HTTP ${code}), with a certificate this computer trusts."
      elif [ -z "$proof" ]; then
        ok "From this computer, ${base} answers (HTTP ${code})."
      elif [ "$code" = "200" ]; then
        ok "From this computer, ${base} reaches this OneUptime."
      else
        crit "From this computer, ${base} answers (HTTP ${code}), but not as this OneUptime."
        add_finding "CRIT" "address-not-this-oneuptime-from-here" "Address" \
          "From this computer, ${base} answers (HTTP ${code}), but not as this OneUptime, so people who open it do not reach this installation." \
          "Point ${host} at the external address of the load balancer or ingress people reach this OneUptime through, and check that it passes every request for ${host} on to OneUptime."
      fi
      ;;
    6)
      warn "From this computer, ${host} does not resolve."
      add_finding "WARN" "host-does-not-resolve-from-here" "Address" "From this computer, ${host} does not resolve." "$dns_fix"
      ;;
    7)
      warn "From this computer, nothing answers at ${base} (${message:-connection refused})."
      add_finding "WARN" "address-refused-from-here" "Address" "From this computer, nothing answers at ${base} (${message:-connection refused})." "$reach_fix"
      ;;
    28)
      warn "From this computer, ${base} did not answer within ${EXTERNAL_MAX_TIME} seconds."
      add_finding "WARN" "address-timed-out-from-here" "Address" "From this computer, ${base} did not answer within ${EXTERNAL_MAX_TIME} seconds." "$reach_fix"
      ;;
    35|51|53|54|58|59|60|77|80|82|83|90|91)
      crit "From this computer, the certificate of ${base} is refused: ${message:-curl could not set up HTTPS}"
      add_finding "CRIT" "certificate-refused-from-here" "HTTPS" \
        "From this computer, the certificate of ${base} is refused (${message:-curl could not set up HTTPS}), so browsers here warn about it." \
        "With cert-manager, kubectl describe certificate -A shows why it was not issued or renewed. With ssl.provision, the worker and app pod logs say why: look for CoreSSL."
      ;;
    *)
      warn "From this computer, ${base} could not be opened (${message:-curl exit ${status}})."
      add_finding "WARN" "address-unreachable-from-here" "Address" "From this computer, ${base} could not be opened (${message:-curl exit ${status}})." "$reach_fix"
      ;;
  esac
}

check_external_address() {
  section "The address people open"
  local pod
  pod=$(first_ready_pod "app=${RELEASE}-app")
  if [ -z "$pod" ]; then
    info "No running app pod, so the address people open was not checked."
    return
  fi
  if [ "$ACCESS_EXEC" = "no" ]; then
    not_allowed "exec into pods"
    return
  fi

  local output=""
  if [ "$APP_POD_RUNTIME" != "node" ]; then
    output=$(kc_exec "$pod" oneuptime in-container external-address "$SERVER_ADDRESS_PROOF") || true
    if [ -n "$output" ]; then
      APP_POD_RUNTIME="rust"
    elif app_exec_missing_binary "oneuptime"; then
      APP_POD_RUNTIME="node"
    fi
  fi
  if [ "$APP_POD_RUNTIME" = "node" ]; then
    output=$(kc_exec "$pod" node -e "$EXTERNAL_ADDRESS_SCRIPT" "$SERVER_ADDRESS_PROOF") || true
  fi
  if [ -z "$output" ]; then
    local runner
    runner=$(app_exec_runner)
    if [ -n "$APP_EXEC_ERROR" ]; then
      skipped "Could not run $runner in $pod, so the address was not checked either."
      return
    fi
    local why
    why=$(exec_failure_words)
    # Refused here alone: named once, as for OneUptime's own checks.
    if kube_refused; then
      ACCESS_EXEC=no
      refused_access "exec into pods" "create pods --subresource=exec" "$EXEC_CHECKS" "$why"
      return
    fi
    explain_app_exec_failure "$pod" "$why"
    skipped "Could not run $runner in $pod, so the address was not checked: $why"
    add_finding "SKIP" "address-unchecked" "Address" \
      "Could not run $runner in the app pod $pod$APP_EXEC_CAUSE, so the address people open was not checked" \
      "$APP_EXEC_FIX"
    return
  fi

  # What the proxy in front lets through (#12976): asked of OneUptime once
  # it answered its own checks and the address reached it from the pod.
  local checked="" status=0
  if [ "$SERVER_FINDINGS_ANSWERED" = "true" ] \
    && printf '%s\n' "$output" | grep -q '|address-reaches$'; then
    ADDRESS_CHECK_RAN=true
    if [ "$APP_POD_RUNTIME" = "node" ]; then
      checked=$(run_within "$ADDRESS_CHECK_TIMEOUT" kc_exec "$pod" node -e "$ADDRESS_CHECK_SCRIPT") || status=$?
    else
      checked=$(run_within "$ADDRESS_CHECK_TIMEOUT" kc_exec "$pod" oneuptime in-container address-check) || status=$?
      if [ -z "$checked" ] && [ "$status" -ne 124 ] && app_exec_missing_binary "oneuptime"; then
        APP_POD_RUNTIME="node"
        status=0
        checked=$(run_within "$ADDRESS_CHECK_TIMEOUT" kc_exec "$pod" node -e "$ADDRESS_CHECK_SCRIPT") || status=$?
      fi
    fi
    if [ "$status" -eq 124 ]; then
      checked="${checked:+$checked
}ERROR|What the proxy in front of OneUptime lets through was not checked: the app pod did not answer within $ADDRESS_CHECK_TIMEOUT seconds."
    fi
  fi

  EXTERNAL_HOST=""
  EXTERNAL_PROTOCOL=""
  report_external_address "$output" "$(address_check_ids "$checked")"
  report_address_check "$checked"

  # Only a host name, or an address in brackets, with a port: nothing else reaches curl.
  case "$EXTERNAL_PROTOCOL" in
    http|https) ;;
    *) return ;;
  esac
  if printf '%s' "$EXTERNAL_HOST" | grep -Eq '^(\[[0-9A-Fa-f:.]+\]|[A-Za-z0-9.-]+)(:[0-9]{1,5})?$'; then
    check_address_from_here "$EXTERNAL_HOST" "$EXTERNAL_PROTOCOL" "$SERVER_ADDRESS_PROOF"
  fi
}

# ---------------------------------------------------------------------------
# 11b. Your own certificate for host (#12971)
#
# With ssl.certificate.existingSecret, the gateway serves host over HTTPS
# with the certificate and private key in that Secret, which it mounts at
# /etc/oneuptime/host-certificate and names by SSL_CERTIFICATE_FILE and
# SSL_CERTIFICATE_KEY_FILE. The chart's notes say when the Secret is not
# there, or holds no certificate or key; whether the key is the
# certificate's, and whether the certificate covers host and is valid now,
# no template can read. The gateway checks that every minute (its
# certificate sidecar, oneuptime-ingress), and serves a pair only when it
# passes: otherwise host keeps the certificate it had, or the gateway's
# temporary one, which browsers refuse. This runs the same check in a
# gateway pod, oneuptime-ingress host-certificate --check (node
# HostCertificate.js --check in a gateway image from before the sidecar was
# written in Rust), which prints a line for each finding:
# LEVEL|ID|WHAT IT FOUND|FIX, LEVEL stop, warn or ok. Nothing it prints holds
# what either file holds. Without the setting, nothing is checked or said.
# Tests/Ops/DiagnoseOwnCertificate.test.js runs it with a fake kubectl.
# ---------------------------------------------------------------------------

# Seconds the gateway pod's check may take: it reads two files.
OWN_CERTIFICATE_TIMEOUT=20

# The gateway pod's check, in the gateway's own image: its certificate
# sidecar's, or the Node.js one a gateway image from before the sidecar was
# written in Rust has.
OWN_CERTIFICATE_CHECK='if command -v oneuptime-ingress >/dev/null 2>&1; then exec oneuptime-ingress host-certificate --check; fi; exec node /usr/src/app/HostCertificate.js --check'

# What to do when the gateway's check gives no fix of its own.
OWN_CERTIFICATE_FIX="Put a certificate for host, followed by its chain, and its private key in the Secret ssl.certificate.existingSecret names: the gateway serves them within a minute or two."

# Turns the lines of the gateway pod's check into findings: stop is
# CRIT, warn is WARN, ok is OK. An id that is not kebab-case is read as
# own-certificate, so --json never carries another.
report_own_certificate() {
  local output="$1"
  local line level id sentence fix found=0

  while IFS= read -r line; do
    level="${line%%|*}"; line="${line#*|}"
    id="${line%%|*}"; line="${line#*|}"
    sentence="${line%%|*}"
    fix="${line#*|}"
    case "$id" in
      ""|-*|*-|*--*|*[!a-z0-9-]*) id="own-certificate" ;;
    esac
    case "$level" in
      stop)
        found=$((found+1))
        crit "$sentence"
        add_finding "CRIT" "$id" "nginx" "$sentence" "${fix:-$OWN_CERTIFICATE_FIX}"
        ;;
      warn)
        found=$((found+1))
        warn "$sentence"
        add_finding "WARN" "$id" "nginx" "$sentence" "${fix:-$OWN_CERTIFICATE_FIX}"
        ;;
      ok)
        found=$((found+1))
        ok "$sentence"
        ;;
      none)
        found=$((found+1))
        info "$sentence"
        ;;
    esac
  done <<EOF
$output
EOF

  if [ "$found" -eq 0 ]; then
    skipped "The gateway's check of your own certificate for host said nothing this script reads."
    add_finding "SKIP" "own-certificate-unchecked" "nginx" \
      "The gateway's check of your own certificate for host (ssl.certificate.existingSecret) said nothing this script reads, so it was not checked" \
      "Read the gateway's log (kubectl -n $NAMESPACE logs -l app=${RELEASE}-nginx): it says why it cannot serve your certificate, when it cannot. Run the gateway image of the chart's own version (image.tag)."
  fi
}

check_own_certificate() {
  local file
  # The chart sets it in the gateway only with ssl.certificate.existingSecret.
  file=$(kc get deployment "${RELEASE}-nginx" \
    -o jsonpath='{.spec.template.spec.containers[0].env[?(@.name=="SSL_CERTIFICATE_FILE")].value}' \
    2>/dev/null)
  [ -n "$file" ] || return 0

  section "Your own certificate for host"
  local pod
  pod=$(first_ready_pod "app=${RELEASE}-nginx")
  if [ -z "$pod" ]; then
    skipped "No running gateway pod, so your own certificate for host was not checked."
    add_finding "SKIP" "own-certificate-unchecked" "nginx" \
      "No gateway pod (${RELEASE}-nginx) is running, so whether it can serve your own certificate for host (ssl.certificate.existingSecret) was not checked" \
      "kubectl -n $NAMESPACE describe pod -l app=${RELEASE}-nginx, and read its events and logs."
    return
  fi
  step "pod: $pod"
  if [ "$ACCESS_EXEC" = "no" ]; then
    not_allowed "exec into pods"
    return
  fi

  local output status=0 why
  output=$(run_within "$OWN_CERTIFICATE_TIMEOUT" kc_exec "$pod" sh -c "$OWN_CERTIFICATE_CHECK") || status=$?
  if [ -z "$output" ]; then
    if [ "$status" -eq 124 ]; then
      why="the gateway pod did not answer within $OWN_CERTIFICATE_TIMEOUT seconds"
    elif grep -q "Cannot find module" "$KUBE_ERR_FILE" 2>/dev/null; then
      why="its image has no check of your own certificate: it is older than the chart"
    else
      why=$(kube_error)
      why="${why:-kubectl exec gave no output}"
      # Refused (RBAC, or a policy that turns exec away): said once, as
      # check_server_findings says it.
      if kube_refused; then
        ACCESS_EXEC=no
        refused_access "exec into pods" "create pods --subresource=exec" "$EXEC_CHECKS" "$why"
        return
      fi
    fi
    skipped "Could not check your own certificate for host in $pod: $why"
    add_finding "SKIP" "own-certificate-unchecked" "nginx" \
      "Could not run oneuptime-ingress host-certificate --check in the gateway pod $pod ($why), so whether it can serve your own certificate for host (ssl.certificate.existingSecret) was not checked" \
      "Read the gateway's log (kubectl -n $NAMESPACE logs $pod): it says why it cannot serve your certificate, when it cannot. A gateway image older than the chart serves no certificate of yours at all: run the image of the chart's own version (image.tag)."
    return
  fi

  report_own_certificate "$output"
}

# ---------------------------------------------------------------------------
# Support bundle (--bundle, #12797)
#
# One archive to attach to a support request, in the layout
# `npm run doctor -- --bundle` writes on Docker Compose
# (Scripts/Install/SupportBundle.js):
#
#   report.txt     this report
#   doctor.json    OneUptime's own checks, when the app answers
#   bundle.json    OneUptime's support bundle, when the app answers
#   containers/    the release's pods, deployments, statefulsets, jobs,
#                  volumes and autoscalers, the events, kubectl describe of
#                  each pod that is not ready or that restarted, and the
#                  last 1,000 lines of each container's log, and of its run
#                  before the last restart
#   config/        the Helm values (helm get values) and the app's
#                  environment, each secret replaced by [redacted]
#   versions.txt   kubectl's, Kubernetes', Helm's, the chart's and the
#                  images'
#
# What is secret is packages/Common/Utils/SecretPatterns.json's,
# which the app and the doctor read too. This script is downloaded on its
# own, so it keeps a copy, which Tests/Ops/DiagnoseSupportBundle.test.js
# holds to that file. Every text file goes through scrub_text: each value
# the release's Secrets, the Helm values' secret settings and the app's
# environment hold, then the patterns of secretsInText, then each setting
# whose name says it is secret (NAME=value, NAME: value), as npm run
# doctor -- --bundle's scrubber does: the two give the same text for each
# line of Tests/Ops/Fixtures/SecretPatternsCorpus.json. The JSON the
# app answers was scrubbed by the app with the same patterns, so it goes
# through the values alone, and stays JSON. Nothing is uploaded: the
# archive is written here, for the user to read and attach.
# ---------------------------------------------------------------------------

# The last lines of each container's log it keeps.
BUNDLE_LOG_LINES=1000
# The most pods whose logs and descriptions it keeps.
BUNDLE_MAX_PODS=200
# A secret's value shorter than this is not looked for in the text, which it
# would only make unreadable: SupportBundle.js's SHORTEST_HIDDEN_VALUE.
BUNDLE_SHORTEST_VALUE=6

# SecretPatterns.json's secretSettingNames: its pattern, matched on a name
# in upper case, and the names it matches whose values are no secret.
SECRET_SETTING_NAMES='PASSWORD|PASSPHRASE|SECRET|TOKEN|PRIVATE|CREDENTIAL|APIKEY|_KEY|HEADERS|CERT|_CA$|_SSL|AUTH|WEBHOOK|HEARTBEAT_URL|CONNECTION_STRING'
SECRET_SETTING_EXCEPTIONS='ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW DISABLE_MCP_OAUTH DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS'

# SecretPatterns.json's secretsInText, each rule's posix form in five lines:
# its name, the pattern it finds (in the text in lower case), the start of
# what it finds that it keeps as it was, the separator after that, written
# " = " when it holds an equals sign and " " when not, and what takes the
# place of the rest.
secret_text_rules() {
  cat <<'RULES'
userPassword
((^|[^a-z0-9_])(identified( +with +[a-z0-9_]+)?|[a-z0-9_]+_(password|hash)) +by)( *)('([^']|'')*'|'[^ ,)]*)
((^|[^a-z0-9_])(identified( +with +[a-z0-9_]+)?|[a-z0-9_]+_(password|hash)) +by)
( *)
'***REDACTED***'
userPasswordInList
(, *by)( *)('([^']|'')*'|'[^ ,)]*)
(, *by)
( *)
'***REDACTED***'
s3SecretKey
((^|[^a-z0-9_])((s3|s3queue|gcs|cosn|oss|icebergs3|iceberg|deltalake|hudi) *[(] *'([^']|'')*' *, *'([^']|'')*' *,|(s3cluster|icebergs3cluster|deltalakecluster|hudicluster) *[(] *('([^']|'')*'|[^ ,()']+) *, *'([^']|'')*' *, *'([^']|'')*' *,))( *)('([^']|'')*'|'[^ ,)]*)
((^|[^a-z0-9_])((s3|s3queue|gcs|cosn|oss|icebergs3|iceberg|deltalake|hudi) *[(] *'([^']|'')*' *, *'([^']|'')*' *,|(s3cluster|icebergs3cluster|deltalakecluster|hudicluster) *[(] *('([^']|'')*'|[^ ,()']+) *, *'([^']|'')*' *, *'([^']|'')*' *,))
( *)
'***REDACTED***'
s3SessionToken
((^|[^a-z0-9_])((s3|s3queue|gcs|cosn|oss|icebergs3|iceberg|deltalake|hudi) *[(] *'([^']|'')*' *, *'([^']|'')*' *, *'([^']|'')*' *,|(s3cluster|icebergs3cluster|deltalakecluster|hudicluster) *[(] *('([^']|'')*'|[^ ,()']+) *, *'([^']|'')*' *, *'([^']|'')*' *, *'([^']|'')*' *,))( *)('[a-z0-9]*([^a-z0-9']|'')([^']|'')*'|'([^']|'')*$)
((^|[^a-z0-9_])((s3|s3queue|gcs|cosn|oss|icebergs3|iceberg|deltalake|hudi) *[(] *'([^']|'')*' *, *'([^']|'')*' *, *'([^']|'')*' *,|(s3cluster|icebergs3cluster|deltalakecluster|hudicluster) *[(] *('([^']|'')*'|[^ ,()']+) *, *'([^']|'')*' *, *'([^']|'')*' *, *'([^']|'')*' *,))
( *)
'***REDACTED***'
azureAccountKey
((^|[^a-z0-9_])((azureblobstorage|azurequeue|icebergazure|deltalakeazure) *[(] *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *,|(azureblobstoragecluster|icebergazurecluster|deltalakeazurecluster) *[(] *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *,))( *)('[a-z0-9]*([^a-z0-9']|'')([^']|'')*'|'([^']|'')*$)
((^|[^a-z0-9_])((azureblobstorage|azurequeue|icebergazure|deltalakeazure) *[(] *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *,|(azureblobstoragecluster|icebergazurecluster|deltalakeazurecluster) *[(] *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *,))
( *)
'***REDACTED***'
tableFunctionPassword
((^|[^a-z0-9_])(database +(if +not +exists +)?('([^']|'')*'|`[^`]*`|[^ ,()'`]+)( +on +cluster +('([^']|'')*'|`[^`]*`|[^ ,()'`]+))? +engine *= *(mysql|materializedmysql|postgresql|materializedpostgresql) *[(] *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *,|engine *= *redis *[(] *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *,|externaldistributed *[(] *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *,|(mysql|postgresql|materializedpostgresql|mongodb|redis) *[(] *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *,))( *)('([^']|'')*'|'[^ ,)]*)
((^|[^a-z0-9_])(database +(if +not +exists +)?('([^']|'')*'|`[^`]*`|[^ ,()'`]+)( +on +cluster +('([^']|'')*'|`[^`]*`|[^ ,()'`]+))? +engine *= *(mysql|materializedmysql|postgresql|materializedpostgresql) *[(] *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *,|engine *= *redis *[(] *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *,|externaldistributed *[(] *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *,|(mysql|postgresql|materializedpostgresql|mongodb|redis) *[(] *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *,))
( *)
'***REDACTED***'
databaseEnginePassword
((^|[^a-z0-9_])(mysql|materializedmysql|postgresql|materializedpostgresql) *[(] *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *,)( *)'([^']|'')*' *[)]
((^|[^a-z0-9_])(mysql|materializedmysql|postgresql|materializedpostgresql) *[(] *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *,)
( *)
'***REDACTED***'
remotePassword
((^|[^a-z0-9_])remote(secure)? *[(] *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^'.]|'')*[.]([^']|'')*'|[^ ,()'.]*[.][^ ,()']*|[^ ,()']+ *[(][^()]*[)]|('([^'.]|'')*'|`[^`.]*`|[^ ,()'`.]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+)) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *,)( *)('([^']|'')*'|'[^ ,)]*)
((^|[^a-z0-9_])remote(secure)? *[(] *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *, *('([^'.]|'')*[.]([^']|'')*'|[^ ,()'.]*[.][^ ,()']*|[^ ,()']+ *[(][^()]*[)]|('([^'.]|'')*'|`[^`.]*`|[^ ,()'`.]+) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+)) *, *('([^']|'')*'|`[^`]*`|[^ ,()'`]+) *,)
( *)
'***REDACTED***'
credentialSetting
(^|[^a-z0-9_])(password|secret_access_key|aws_secret_access_key|secret_key|access_key_id|aws_access_key_id|private_key|account_key|auth_token|api_key|apikey|secret|token|credential)(( *= *| +)((password|secret_access_key|aws_secret_access_key|secret_key|access_key_id|aws_access_key_id|private_key|account_key|auth_token|api_key|apikey|secret|token|credential)( *= *| +))*)('([^']|'')*'|"[^"]*"|`[^`]*`|[^ ,)]+)
(^|[^a-z0-9_])(password|secret_access_key|aws_secret_access_key|secret_key|access_key_id|aws_access_key_id|private_key|account_key|auth_token|api_key|apikey|secret|token|credential)
(( *= *| +)((password|secret_access_key|aws_secret_access_key|secret_key|access_key_id|aws_access_key_id|private_key|account_key|auth_token|api_key|apikey|secret|token|credential)( *= *| +))*)
'***REDACTED***'
credentialNameSetting
[a-z0-9_](password|secret_access_key|aws_secret_access_key|secret_key|access_key_id|aws_access_key_id|private_key|account_key|auth_token|api_key|apikey|secret|token|credential)( *= *((password|secret_access_key|aws_secret_access_key|secret_key|access_key_id|aws_access_key_id|private_key|account_key|auth_token|api_key|apikey|secret|token|credential)( *= *| +))*)('([^']|'')*'|"[^"]*"|`[^`]*`|[^ ,)]+)
[a-z0-9_](password|secret_access_key|aws_secret_access_key|secret_key|access_key_id|aws_access_key_id|private_key|account_key|auth_token|api_key|apikey|secret|token|credential)
( *= *((password|secret_access_key|aws_secret_access_key|secret_key|access_key_id|aws_access_key_id|private_key|account_key|auth_token|api_key|apikey|secret|token|credential)( *= *| +))*)
'***REDACTED***'
credentialNameValue
[a-z0-9_](password|secret_access_key|aws_secret_access_key|secret_key|access_key_id|aws_access_key_id|private_key|account_key|auth_token|api_key|apikey|secret|token|credential)( +((password|secret_access_key|aws_secret_access_key|secret_key|access_key_id|aws_access_key_id|private_key|account_key|auth_token|api_key|apikey|secret|token|credential)( *= *| +))*)('([^']|'')*'|"[^"]*"|`[^`]*`|[^b= ,)][^ ,)]*|b[^y ,)][^ ,)]*|by[^ ,)]+)
[a-z0-9_](password|secret_access_key|aws_secret_access_key|secret_key|access_key_id|aws_access_key_id|private_key|account_key|auth_token|api_key|apikey|secret|token|credential)
( +((password|secret_access_key|aws_secret_access_key|secret_key|access_key_id|aws_access_key_id|private_key|account_key|auth_token|api_key|apikey|secret|token|credential)( *= *| +))*)
'***REDACTED***'
awsAccessKey
(^|[^a-z0-9_]|%[0-9a-f][0-9a-f])akia[0-9a-z][0-9a-z][0-9a-z][0-9a-z][0-9a-z][0-9a-z][0-9a-z][0-9a-z][0-9a-z][0-9a-z][0-9a-z][0-9a-z][0-9a-z][0-9a-z][0-9a-z][0-9a-z][a-z0-9_]*
(^|[^a-z0-9_]|%[0-9a-f][0-9a-f])

***REDACTED***
azureConnectionStringKey
(accountkey|sharedaccesssignature|sharedaccesskey) *= *[^ ;'",)]+
(accountkey|sharedaccesssignature|sharedaccesskey) *= *

***REDACTED***
connectionString
[a-z][a-z0-9+.-]*://[^:@ /]*:[^ /]+@
[a-z][a-z0-9+.-]*://[^:@ /]*:

***REDACTED***@
authHeader
(authorization|proxy-authorization|x-api-key|x-auth-token|x-functions-key|api[-_]?key|access[-_]?token) *[:=] *((bearer|basic|token|apikey|api-key|geniekey|negotiate|ntlm|sharedkey|splunk|ssws) +)?[^ ,;"']+
(authorization|proxy-authorization|x-api-key|x-auth-token|x-functions-key|api[-_]?key|access[-_]?token) *[:=] *((bearer|basic|token|apikey|api-key|geniekey|negotiate|ntlm|sharedkey|splunk|ssws) +)?

***REDACTED***
bearerToken
bearer +[a-z0-9._~+/=-]+
bearer
 +
***REDACTED***
jwt
(^|[^a-z0-9_]|%[0-9a-f][0-9a-f])eyj[a-z0-9_-]+[.][a-z0-9_-]+[.][a-z0-9_-]+
(^|[^a-z0-9_]|%[0-9a-f][0-9a-f])

***REDACTED-JWT***
RULES
}

# Run with node inside the app pod. Asks OneUptime for its support bundle,
# a POST to /api/admin/health/support-bundle with the key the pod holds, as
# SERVER_FINDINGS_SCRIPT asks for its checks, and prints BUNDLE, then the
# bundle, then DOCTOR, then OneUptime's own checks from it, each as JSON on
# lines of its own; SKIP|WHY when the pod's key is one the app refuses, or
# in a file it cannot read (ONEUPTIME_SECRET_FILE, #13114), so nothing is
# asked; ERROR|WHY when the app does not answer. The key never leaves the
# pod.
SUPPORT_BUNDLE_SCRIPT='
const port = process.env.PORT || "3002";
// EnvironmentConfig.isShippedSecretValue, as SERVER_FINDINGS_SCRIPT copies it.
const isShippedSecretValue = (value) => { const text = String(value || "").trim(); return text === "" || text === "secret" || text.indexOf("please-change-this") !== -1; };
const said = (text) => String(text || "").replace(/[|\s]+/g, " ").trim();
// The key, as the app reads it: from the file ONEUPTIME_SECRET_FILE names when it is set (#13114), else ONEUPTIME_SECRET.
const keyFile = String(process.env.ONEUPTIME_SECRET_FILE || "").trim();
let keyFileError = "";
const readKey = (file) => { try { return require("fs").readFileSync(file, "utf8").trim(); } catch (error) { keyFileError = String((error && (error.code || error.message)) || error); return ""; } };
const key = keyFile ? readKey(keyFile) : process.env.ONEUPTIME_SECRET || "";
// The bundle reads every datastore: two minutes at most, as npm run doctor waits.
setTimeout(() => {
  console.log("ERROR|the app did not answer within 2 minutes");
  process.exit(0);
}, 120000).unref();
if (!isShippedSecretValue(key)) {
  fetch("http://127.0.0.1:" + port + "/api/admin/health/support-bundle", {
    method: "POST",
    redirect: "manual",
    headers: { clusterkey: encodeURIComponent(key) },
  })
    .then(async (response) => {
      if (response.status !== 200) {
        console.log("ERROR|the app answered HTTP " + response.status + (response.status === 404 ? ", as a OneUptime older than this way of asking does" : ""));
        return;
      }
      const bundle = await response.json();
      console.log("BUNDLE");
      console.log(JSON.stringify(bundle, null, 2));
      if (bundle && bundle.doctor) {
        console.log("DOCTOR");
        console.log(JSON.stringify(bundle.doctor, null, 2));
      }
    })
    .catch((error) => {
      console.log("ERROR|" + said(error && error.message));
    });
} else if (keyFileError) {
  console.log("SKIP|the app pod could not read the key file " + said(keyFile) + " (ONEUPTIME_SECRET_FILE: " + said(keyFileError) + "), so it was not asked");
} else if (keyFile) {
  console.log("SKIP|the key in " + said(keyFile) + ", which ONEUPTIME_SECRET_FILE names in the app pod, is one OneUptime refuses from every caller, so it was not asked");
} else {
  console.log("SKIP|the app pod runs with a key OneUptime refuses from every caller, so it was not asked");
}
'

# Seconds the app pod may take to give its bundle, as SERVER_FINDINGS_TIMEOUT
# for its checks (#12760): the script above gives up on the app at 120, so
# this stops only a kubectl exec that hangs.
SUPPORT_BUNDLE_TIMEOUT=130

# The values to hide in every file, one a line: those of the release's
# Secrets it can read - every key of <release>-secrets, and of the others
# the keys whose names say they are secret - and those of the secret
# settings of the Helm values and of the app's environment. Each line of a
# value of several. BUNDLE_UNREAD_SECRETS names the Secrets it could not
# read, and BUNDLE_NOTES what the archive does not hold, a line each.
BUNDLE_SECRET_VALUES=""
BUNDLE_UNREAD_SECRETS=""
BUNDLE_NOTES=""

# Says the archive does not hold $1, and why.
bundle_note() {
  BUNDLE_NOTES="${BUNDLE_NOTES}  Not in it: $1.
"
}

# Every helm call: with --kube-context when a context was given, and with
# nothing on stdin, as kube() calls kubectl.
helm_cmd() {
  if [ -n "$KUBE_CONTEXT" ]; then
    helm --kube-context "$KUBE_CONTEXT" "$@" </dev/null
  else
    helm "$@" </dev/null
  fi
}

bundle_secret_values() {
  local name="" data="" pairs="" key="" encoded=""
  for name in "${RELEASE}-secrets" "${RELEASE}-postgresql" "${RELEASE}-postgresql-cnpg-superuser" \
    "${RELEASE}-clickhouse" "${RELEASE}-valkey" "${RELEASE}-valkey-queue" "${RELEASE}-redis" \
    "${RELEASE}-external-postgres" "${RELEASE}-external-valkey" "${RELEASE}-external-valkey-queue" \
    "${RELEASE}-external-clickhouse" "${RELEASE}-integrations"; do
    if ! data=$(kc get secret "$name" -o jsonpath='{.data}' 2>"$KUBE_ERR_FILE"); then
      secret_not_found || BUNDLE_UNREAD_SECRETS="${BUNDLE_UNREAD_SECRETS:+$BUNDLE_UNREAD_SECRETS, }$name"
      continue
    fi
    # {"key":"base64",...}: neither holds a comma or a quote.
    pairs=$(printf '%s\n' "$data" | tr ',' '\n' | sed -n 's/^[{]*"\([^"]*\)":"\([A-Za-z0-9+/=]*\)"[}]*$/\1 \2/p')
    while read -r key encoded; do
      [ -n "$key" ] && [ -n "$encoded" ] || continue
      if [ "$name" != "${RELEASE}-secrets" ] && ! printf '_%s\n' "${key//[.-]/_}" | grep -Eiq "$SECRET_SETTING_NAMES"; then
        continue
      fi
      BUNDLE_SECRET_VALUES="${BUNDLE_SECRET_VALUES}$(b64decode "$encoded")
"
    done <<EOF
$pairs
EOF
  done
}

# Text with every secret taken out, as the comment at the top of this part
# says. With "values", the values alone: for JSON, which stays JSON. Matched
# in lower case, as the patterns are written, with tabs and carriage returns
# read as spaces; what is kept is the text as it was.
scrub_text() {
  SCRUB_RULES="$(secret_text_rules)" SCRUB_NAMES="$SECRET_SETTING_NAMES" \
    SCRUB_EXCEPTIONS=" $SECRET_SETTING_EXCEPTIONS " SCRUB_VALUES="$BUNDLE_SECRET_VALUES" \
    SCRUB_SHORTEST="$BUNDLE_SHORTEST_VALUE" SCRUB_ONLY="${1:-}" \
    LC_ALL=C awk '
    function plain(text) {
      gsub(/[\t\r]/, " ", text)
      return text
    }
    function json_escaped(text,   out, i, c) {
      out = ""
      for (i = 1; i <= length(text); i++) {
        c = substr(text, i, 1)
        if (c == "\\" || c == "\"") {
          out = out "\\"
        }
        out = out c
      }
      return out
    }
    function add_value(text,   i) {
      for (i = 1; i <= values; i++) {
        if (value[i] == text) {
          return
        }
      }
      values++
      value[values] = text
    }
    function hide(text, hidden,   at, out) {
      out = ""
      while ((at = index(text, hidden)) > 0) {
        out = out substr(text, 1, at - 1) "[redacted]"
        text = substr(text, at + length(hidden))
      }
      return out text
    }
    # NAME=value and NAME: value, where the name says the value is secret;
    # not kubectl describe saying where it comes from (<set to the key ...>).
    # The value is a word, or what quotes hold, whichever is the longer.
    function settings(text,   out, rest, start, len, name) {
      out = ""
      rest = plain(text)
      while (match(rest, SETTING)) {
        start = RSTART
        len = RLENGTH
        match(substr(rest, start, len), /^[A-Z][A-Z0-9_]*/)
        name = substr(rest, start, RLENGTH)
        if (name ~ ENVIRON["SCRUB_NAMES"] && index(ENVIRON["SCRUB_EXCEPTIONS"], " " name " ") == 0 && substr(rest, start) !~ /^[A-Z][A-Z0-9_]* *[:=] *<set to the key /) {
          match(substr(rest, start, len), /^[A-Z][A-Z0-9_]* *[:=] */)
          out = out substr(text, 1, start - 1 + RLENGTH) "[redacted]"
        } else {
          out = out substr(text, 1, start + len - 1)
        }
        text = substr(text, start + len)
        rest = substr(rest, start + len)
      }
      return out text
    }
    # Normalizes ClickHouse backslash escapes (backslash-backslash and backslash-quote) in the
    # lowercased matching copy to equal-length placeholders so POSIX ERE rules stay aligned.
    function mask_sql_escapes(text,   out, i, n, c, next_c) {
      out = ""
      n = length(text)
      i = 1
      while (i <= n) {
        c = substr(text, i, 1)
        if (c == "\\" && i < n) {
          next_c = substr(text, i + 1, 1)
          if (next_c == "\\" || next_c == "\047") {
            out = out "~~"
            i += 2
            continue
          }
        }
        out = out c
        i++
      }
      return out
    }
    function mask(text, re, keep, separator, with,   lower, out, start, len, kept, between, at, quote, k) {
      out = ""
      lower = mask_sql_escapes(tolower(plain(text)))
      while (lower != "" && match(lower, re)) {
        start = RSTART
        len = RLENGTH
        if (len < 1) {
          break
        }
        kept = 0
        if (keep != "" && match(substr(lower, start, len), "^(" keep ")")) {
          kept = RLENGTH
        }
        between = ""
        # The separator ends before the last character of the value: a
        # value that reads as a separator too (token secret=) is the
        # value, as JavaScript reads the rule (#13399).
        if (separator != "" && match(substr(lower, start + kept, len - kept - 1), "^(" separator ")")) {
          between = index(substr(lower, start + kept, RLENGTH), "=") > 0 ? " = " : " "
          # A value in quotes ends where they close (a doubled single quote
          # within it), as JavaScript reads the rule.
          at = start + kept + RLENGTH
          quote = substr(lower, at, 1)
          if (quote == "\047" || quote == "\"" || quote == "`") {
            for (k = at + 1; k < start + len; k++) {
              if (substr(lower, k, 1) == quote) {
                if (quote == "\047" && substr(lower, k + 1, 1) == quote) {
                  k++
                  continue
                }
                len = k - start + 1
                break
              }
            }
          }
        }
        out = out substr(text, 1, start - 1 + kept) between with
        text = substr(text, start + len)
        lower = substr(lower, start + len)
      }
      return out text
    }
    BEGIN {
      SETTING = "[A-Z][A-Z0-9_]* *[:=] *(\047[^\047]*\047|\"[^\"]*\"|[^ ]+)"
      lines = split(ENVIRON["SCRUB_RULES"], rule, "\n")
      rules = 0
      for (i = 1; i + 4 <= lines; i += 5) {
        rules++
        re[rules] = rule[i + 1]
        keeps[rules] = rule[i + 2]
        separators[rules] = rule[i + 3]
        masks[rules] = rule[i + 4]
      }
      count = split(ENVIRON["SCRUB_VALUES"], given, "\n")
      values = 0
      for (i = 1; i <= count; i++) {
        text = given[i]
        sub(/^[ \t\r]+/, "", text)
        sub(/[ \t\r]+$/, "", text)
        if (length(text) < ENVIRON["SCRUB_SHORTEST"] + 0 || tolower(text) == "true" || tolower(text) == "false") {
          continue
        }
        add_value(text)
        add_value(json_escaped(text))
      }
      # Longest first, so none is left half hidden.
      for (i = 2; i <= values; i++) {
        held = value[i]
        for (j = i - 1; j >= 1 && length(value[j]) < length(held); j--) {
          value[j + 1] = value[j]
        }
        value[j + 1] = held
      }
    }
    {
      line = $0
      for (i = 1; i <= values; i++) {
        line = hide(line, value[i])
      }
      if (ENVIRON["SCRUB_ONLY"] != "values") {
        for (i = 1; i <= rules; i++) {
          line = mask(line, re[i], keeps[i], separators[i], masks[i])
        }
        line = settings(line)
      }
      print line
    }'
}

# `helm get values -o yaml` (on standard input) with the value of each
# secret setting, and of everything under one, replaced by [redacted]. A
# key is a setting as its name says in upper case (oneuptimeSecret is
# ONEUPTIME_SECRET), after an underscore, so a key named key or password is
# one too; in a list of name and value pairs (extraEnv), the value of a
# name that is. With "values", it prints instead the values of the secret
# settings themselves, one a line, to hide wherever they appear (not what
# is only under one, such as a user name beside a password). What is empty,
# true or false shows as it is: it says whether it is set.
redact_values_yaml() {
  NAMES="$SECRET_SETTING_NAMES" EXCEPTIONS=" $SECRET_SETTING_EXCEPTIONS " MODE="${1:-}" \
    LC_ALL=C awk '
    function snake(name,   out, i, c, previous) {
      out = ""
      previous = ""
      for (i = 1; i <= length(name); i++) {
        c = substr(name, i, 1)
        if (c ~ /[A-Z]/ && previous ~ /[a-z0-9]/) {
          out = out "_"
        }
        if (c == "-" || c == ".") {
          c = "_"
        }
        out = out c
        previous = c
      }
      return toupper(out)
    }
    function is_secret(name,   upper) {
      upper = snake(name)
      if (index(ENVIRON["EXCEPTIONS"], " " upper " ") > 0) {
        return 0
      }
      return ("_" upper) ~ ENVIRON["NAMES"]
    }
    function unquoted(text) {
      if (length(text) >= 2 && (substr(text, 1, 1) == "\"" || substr(text, 1, 1) == "\047") && substr(text, length(text), 1) == substr(text, 1, 1)) {
        return substr(text, 2, length(text) - 2)
      }
      return text
    }
    function as_is(text) {
      text = tolower(unquoted(text))
      return text == "" || text == "true" || text == "false" || text == "null" || text == "~" || text == "{}" || text == "[]"
    }
    function is_block(text) {
      return text ~ /^[|>][-+0-9]*$/
    }
    # Sets KEY and VALUE from "key: value" or "key:", and says whether it is one.
    function split_key(text,   at, quote, ends) {
      quote = substr(text, 1, 1)
      if (quote == "\"" || quote == "\047") {
        ends = index(substr(text, 2), quote)
        if (ends == 0) {
          return 0
        }
        KEY = substr(text, 2, ends - 1)
        text = substr(text, ends + 2)
        if (text !~ /^ *:( |$)/) {
          return 0
        }
        sub(/^ *:/, "", text)
      } else {
        at = index(text " ", ": ")
        if (at == 0) {
          return 0
        }
        KEY = substr(text, 1, at - 1)
        text = substr(text, at + 1)
      }
      sub(/^ +/, "", text)
      sub(/ +$/, "", text)
      VALUE = text
      return 1
    }
    function value_to_hide(text) {
      if (length(text) >= 6 && tolower(text) != "true" && tolower(text) != "false") {
        print text
      }
    }
    BEGIN {
      depth = 0
      item = -1
      item_secret = 0
    }
    {
      line = $0
      sub(/\r$/, "", line)
      match(line, /^ */)
      indent = RLENGTH
      rest = substr(line, indent + 1)
      if (rest == "" || substr(rest, 1, 1) == "#") {
        if (ENVIRON["MODE"] != "values") {
          print line
        }
        next
      }
      lead = substr(line, 1, indent)
      dash = 0
      if (rest == "-" || substr(rest, 1, 2) == "- ") {
        dash = 1
        rest = substr(rest, 2)
        match(rest, /^ */)
        lead = lead "-" substr(rest, 1, RLENGTH)
        indent = length(lead)
        rest = substr(rest, RLENGTH + 1)
      }
      # Out of the keys this line is not under.
      while (depth > 0 && at_indent[depth] >= indent) {
        depth--
      }
      if (dash) {
        item = indent
        item_secret = 0
      } else if (indent < item) {
        item = -1
        item_secret = 0
      }
      under = depth > 0 && hidden[depth]
      if (rest != "" && split_key(rest)) {
        own = is_secret(KEY) || (indent == item && item_secret && KEY == "value")
        if (indent == item && KEY == "name" && is_secret(unquoted(VALUE))) {
          item_secret = 1
        }
        depth++
        at_indent[depth] = indent
        hidden[depth] = under || own
        mine[depth] = own
        if (ENVIRON["MODE"] == "values") {
          if (own && !is_block(VALUE)) {
            value_to_hide(unquoted(VALUE))
          }
        } else if ((under || own) && !as_is(VALUE)) {
          print lead KEY ": [redacted]"
        } else {
          print line
        }
        next
      }
      # A line of what a key above holds: a block, a list or a folded value.
      if (ENVIRON["MODE"] == "values") {
        if (depth > 0 && mine[depth]) {
          value_to_hide(unquoted(rest))
        }
      } else if (depth > 0 && hidden[depth] && !as_is(rest)) {
        print lead "[redacted]"
      } else {
        print line
      }
    }'
}

# The app Deployment's environment, an entry a line: its name, where it
# comes from (a Secret's key, a ConfigMap's, a field of the pod), and its
# value last, so that a value of several lines runs on below it.
APP_ENV_JSONPATH='{range .spec.template.spec.containers[*]}{range .env[*]}{.name}{"\t"}{.valueFrom.secretKeyRef.name}{"\t"}{.valueFrom.secretKeyRef.key}{"\t"}{.valueFrom.configMapKeyRef.name}{"\t"}{.valueFrom.configMapKeyRef.key}{"\t"}{.valueFrom.fieldRef.fieldPath}{"\t"}{.value}{"\n"}{end}{end}'

# What APP_ENV_JSONPATH reads (on standard input), as kubectl describe
# shows an environment: "NAME:  value", each secret setting's value
# replaced by [redacted], and where an entry taken from a Secret, a
# ConfigMap or the pod comes from. With "values", it prints instead the
# values of the secret settings, a line each, to hide wherever they appear.
redact_app_environment() {
  NAMES="$SECRET_SETTING_NAMES" EXCEPTIONS=" $SECRET_SETTING_EXCEPTIONS " MODE="${1:-}" \
    LC_ALL=C awk '
    function is_secret(name,   upper) {
      upper = toupper(name)
      gsub(/[.-]/, "_", upper)
      return index(ENVIRON["EXCEPTIONS"], " " upper " ") == 0 && ("_" upper) ~ ENVIRON["NAMES"]
    }
    BEGIN {
      FS = "\t"
      secret = 0
    }
    NF >= 7 && $1 ~ /^[A-Za-z_][A-Za-z0-9_.-]*$/ {
      value = $7
      for (i = 8; i <= NF; i++) {
        value = value "\t" $i
      }
      lower = tolower(value)
      secret = 0
      if ($2 != "") {
        line = $1 ":  <set to the key \047" $3 "\047 in secret/" $2 ">"
      } else if ($4 != "") {
        line = $1 ":  <set to the key \047" $5 "\047 of configmap/" $4 ">"
      } else if ($6 != "") {
        line = $1 ":  (v1:" $6 ")"
      } else if (is_secret($1) && lower != "" && lower != "true" && lower != "false") {
        secret = 1
        line = $1 ":  [redacted]"
      } else {
        line = $1 ":  " value
      }
      if (ENVIRON["MODE"] != "values") {
        print line
      } else if (secret) {
        print value
      }
      next
    }
    {
      # A line of the value above, of several lines.
      if (ENVIRON["MODE"] != "values") {
        if (!secret) {
          print $0
        }
      } else if (secret) {
        print $0
      }
    }'
}

# A file of the archive: the kubectl command, then what it printed or why
# it failed, scrubbed. $1 = the file, then kubectl's arguments.
bundle_command() {
  local file="$1" status=0
  shift
  {
    printf '$ kubectl %s\n' "$*"
    kc "$@" 2>"$KUBE_ERR_FILE" || status=$?
    if [ "$status" -ne 0 ]; then
      printf '(failed: %s)\n' "$(kube_error)"
    fi
  } | scrub_text >> "$file"
  return 0
}

# The release's own lines of a kubectl table: its heading, and each line
# that names an object of the release.
release_lines() {
  awk -v prefix="${RELEASE}-" 'NR == 1 || index($0, prefix) > 0'
}

# The pods of the release, each "name|ready|container:restarts ...", init
# containers first, at most BUNDLE_MAX_PODS.
bundle_pods() {
  kc get pods -o jsonpath='{range .items[*]}{.metadata.name}{"|"}{range .status.conditions[?(@.type=="Ready")]}{.status}{end}{"|"}{range .status.initContainerStatuses[*]}{.name}{":"}{.restartCount}{" "}{end}{range .status.containerStatuses[*]}{.name}{":"}{.restartCount}{" "}{end}{"\n"}{end}' 2>/dev/null \
    | awk -F'|' -v prefix="${RELEASE}-" 'index($1, prefix) > 0' \
    | head -n "$BUNDLE_MAX_PODS"
}

# containers/: the release's objects, the events, describe of each pod that
# is not ready or that restarted, and each container's log, with its run
# before the last restart's.
bundle_containers() {
  local dir="$1" resource="" pod="" ready="" containers="" entry="" container="" restarted=""
  for resource in pods deployments statefulsets jobs persistentvolumeclaims horizontalpodautoscalers; do
    {
      printf '$ kubectl get %s -o wide\n' "$resource"
      if kc get "$resource" -o wide > "$dir/.table" 2>"$KUBE_ERR_FILE"; then
        if [ -s "$dir/.table" ]; then
          release_lines < "$dir/.table"
        else
          echo "(none)"
        fi
      else
        printf '(failed: %s)\n' "$(kube_error)"
      fi
      echo
    } | scrub_text >> "$dir/containers/get.txt"
  done
  rm -f "$dir/.table"
  if [ "$ACCESS_EVENTS" = "no" ]; then
    bundle_note "containers/events.txt, as Kubernetes does not let you list events in $NAMESPACE"
  else
    bundle_command "$dir/containers/events.txt" get events --sort-by=.lastTimestamp
  fi
  if [ "$ACCESS_LOGS" = "no" ]; then
    bundle_note "the containers' logs, as Kubernetes does not let you read pods' logs in $NAMESPACE"
  fi
  while IFS='|' read -r pod ready containers; do
    [ -n "$pod" ] || continue
    restarted=no
    for entry in $containers; do
      [ "${entry##*:}" = "0" ] || restarted=yes
    done
    if [ "$ready" != "True" ] || [ "$restarted" = "yes" ]; then
      bundle_command "$dir/containers/$pod.describe.txt" describe pod "$pod"
    fi
    [ "$ACCESS_LOGS" = "no" ] && continue
    for entry in $containers; do
      container="${entry%:*}"
      bundle_command "$dir/containers/$pod.$container.log" \
        logs "$pod" -c "$container" --tail="$BUNDLE_LOG_LINES" --timestamps
      if [ "${entry##*:}" != "0" ]; then
        bundle_command "$dir/containers/$pod.$container.previous.log" \
          logs "$pod" -c "$container" --previous --tail="$BUNDLE_LOG_LINES" --timestamps
      fi
    done
  done <<EOF
$(bundle_pods)
EOF
}

# config/: the Helm values and the app's environment, read before anything
# is written, so that each secret value they hold is hidden in every file;
# why one could not be read, when it could not.
BUNDLE_VALUES_WHY=""
BUNDLE_ENVIRONMENT_WHY=""

bundle_read_config() {
  local dir="$1"
  BUNDLE_VALUES_WHY=""
  BUNDLE_ENVIRONMENT_WHY=""
  if ! command -v helm >/dev/null 2>&1; then
    BUNDLE_VALUES_WHY="helm is not installed on this computer"
  elif helm_cmd get values "$RELEASE" -n "$NAMESPACE" -o yaml > "$dir/.values" 2>"$KUBE_ERR_FILE"; then
    BUNDLE_SECRET_VALUES="${BUNDLE_SECRET_VALUES}$(redact_values_yaml values < "$dir/.values")
"
  else
    BUNDLE_VALUES_WHY="helm get values failed: $(kube_error)"
  fi
  if kc get deployment "${RELEASE}-app" -o jsonpath="$APP_ENV_JSONPATH" > "$dir/.environment" 2>"$KUBE_ERR_FILE"; then
    BUNDLE_SECRET_VALUES="${BUNDLE_SECRET_VALUES}$(redact_app_environment values < "$dir/.environment")
"
  else
    BUNDLE_ENVIRONMENT_WHY="kubectl get deployment ${RELEASE}-app failed: $(kube_error)"
  fi
}

bundle_write_config() {
  local dir="$1"
  if [ -z "$BUNDLE_VALUES_WHY" ]; then
    {
      # Worded so that scrub_text's patterns find nothing here, as they would in "secret value".
      echo "# helm get values $RELEASE -n $NAMESPACE: [redacted] stands for each value that is secret"
      redact_values_yaml < "$dir/.values"
    } | scrub_text > "$dir/config/values.yaml"
  else
    bundle_note "config/values.yaml, the Helm values, as $(printf '%s' "$BUNDLE_VALUES_WHY" | scrub_text)"
  fi
  if [ -z "$BUNDLE_ENVIRONMENT_WHY" ]; then
    {
      echo "# The environment the ${RELEASE}-app Deployment gives its containers, as kubectl describe shows it: [redacted] stands for each value that is secret"
      redact_app_environment < "$dir/.environment"
    } | scrub_text > "$dir/config/app-environment.txt"
  else
    bundle_note "config/app-environment.txt, the app's environment, as $(printf '%s' "$BUNDLE_ENVIRONMENT_WHY" | scrub_text)"
  fi
  rm -f "$dir/.values" "$dir/.environment"
}

# bundle.json and doctor.json: OneUptime's support bundle and its own
# checks, asked from inside the app pod (SUPPORT_BUNDLE_SCRIPT).
bundle_from_app() {
  local dir="$1" pod="" first="" why="" status=0
  pod=$(first_ready_pod "app=${RELEASE}-app")
  if [ -z "$pod" ]; then
    bundle_note "doctor.json and bundle.json, as no app pod is running to ask"
    return
  fi
  if [ "$ACCESS_EXEC" = "no" ]; then
    bundle_note "doctor.json and bundle.json, as Kubernetes does not let you exec into pods in $NAMESPACE"
    return
  fi
  if [ "$APP_POD_RUNTIME" != "node" ]; then
    run_within "$SUPPORT_BUNDLE_TIMEOUT" kc_exec "$pod" oneuptime in-container diagnose-bundle > "$dir/.answer" || status=$?
    if [ -s "$dir/.answer" ]; then
      APP_POD_RUNTIME="rust"
    elif [ "$status" -ne 124 ] && app_exec_missing_binary "oneuptime"; then
      APP_POD_RUNTIME="node"
    fi
  fi
  if [ "$APP_POD_RUNTIME" = "node" ]; then
    status=0
    run_within "$SUPPORT_BUNDLE_TIMEOUT" kc_exec "$pod" node -e "$SUPPORT_BUNDLE_SCRIPT" > "$dir/.answer" || status=$?
  fi
  if [ "$status" -eq 124 ]; then
    # Stopped: what it printed is cut short, and it is said as the app pod not answering, never as no runtime to run.
    rm -f "$dir/.answer"
    bundle_note "doctor.json and bundle.json, as the app pod did not answer within $SUPPORT_BUNDLE_TIMEOUT seconds"
    return
  fi
  first=$(head -n 1 "$dir/.answer")
  if [ "$first" = "BUNDLE" ]; then
    awk '$0 == "DOCTOR" { exit } NR > 1 { print }' "$dir/.answer" | scrub_text values > "$dir/bundle.json"
    awk 'found { print } $0 == "DOCTOR" { found = 1 }' "$dir/.answer" | scrub_text values > "$dir/doctor.json"
    if [ ! -s "$dir/doctor.json" ]; then
      rm -f "$dir/doctor.json"
      bundle_note "doctor.json, as OneUptime's bundle held none of its checks"
    fi
  elif [ "${first%%|*}" = "ERROR" ] || [ "${first%%|*}" = "SKIP" ]; then
    bundle_note "doctor.json and bundle.json, as ${first#*|}"
  else
    local runner
    runner=$(app_exec_runner)
    why=$(kube_error)
    bundle_note "doctor.json and bundle.json, as $runner could not run in $pod (${why:-kubectl exec gave no output})"
  fi
  rm -f "$dir/.answer"
}

# versions.txt: kubectl's and Kubernetes', Helm's and the chart's, and the
# image of each container of the release.
bundle_versions() {
  local file="$1"
  {
    echo "diagnose.sh (${SCRIPT_RELEASE:-unreleased}), run with bash ${BASH_VERSION}, started at $TS"
    echo
    echo '$ kubectl version'
    kube version 2>&1
    echo
    if command -v helm >/dev/null 2>&1; then
      echo '$ helm version --short'
      helm_cmd version --short 2>&1
      echo
      echo "\$ helm list -n $NAMESPACE --filter ^${RELEASE}\$"
      helm_cmd list -n "$NAMESPACE" --filter "^${RELEASE}\$" 2>&1
    else
      echo "helm is not installed on this computer: the images below say which OneUptime runs."
    fi
    echo
    echo "Each pod's containers: name=image (image ID)"
    kc get pods -o jsonpath='{range .items[*]}{.metadata.name}{":"}{range .status.initContainerStatuses[*]}{" "}{.name}{"="}{.image}{" ("}{.imageID}{")"}{end}{range .status.containerStatuses[*]}{" "}{.name}{"="}{.image}{" ("}{.imageID}{")"}{end}{"\n"}{end}' 2>&1 \
      | awk -v prefix="${RELEASE}-" 'index($0, prefix) > 0'
  } | scrub_text > "$file"
}

# What the archive holds, as npm run doctor -- --bundle lists its own.
bundle_listing() {
  local dir="$1"
  printf '  %-18s %s\n' "report.txt" "what this script said above"
  if [ -s "$dir/doctor.json" ]; then
    printf '  %-18s %s\n' "doctor.json" "OneUptime's own checks"
  fi
  if [ -s "$dir/bundle.json" ]; then
    printf '  %-18s %s\n' "bundle.json" "OneUptime's support bundle, as Admin > OneUptime Health > Support downloads it"
  fi
  printf '  %-18s %s\n' "containers/" "kubectl get of the release's pods, deployments, statefulsets, jobs, volumes and autoscalers, the events, describe of each pod not ready or restarted, and the last ${BUNDLE_LOG_LINES} lines of each container's log, and of its run before the last restart"
  if [ -s "$dir/config/values.yaml" ] || [ -s "$dir/config/app-environment.txt" ]; then
    printf '  %-18s %s\n' "config/" "the Helm values and the app's environment, each secret's value replaced by [redacted]"
  fi
  printf '  %-18s %s\n' "versions.txt" "the versions of kubectl, Kubernetes, Helm, the chart and each container's image"
}

# The archive's name, oneuptime-support-<host>-<UTC time>, as SupportBundle.js
# names npm run doctor's: the host people open, or the release's name when
# the app did not say which that is.
bundle_name() {
  local host=""
  host=$(printf '%s' "${EXTERNAL_HOST:-$RELEASE}" \
    | tr 'ABCDEFGHIJKLMNOPQRSTUVWXYZ' 'abcdefghijklmnopqrstuvwxyz' \
    | sed -e 's/:[0-9]*$//' -e 's/[^a-z0-9.-][^a-z0-9.-]*/-/g' -e 's/^[.-]*//' -e 's/[.-]*$//' \
    | cut -c1-63)
  printf 'oneuptime-support-%s-%s' "${host:-oneuptime}" "$(printf '%s' "$TS" | tr -d ':-')"
}

# A size as people read it, as SupportBundle.js's sizeOf says one.
size_words() {
  awk -v bytes="$1" 'BEGIN {
    if (bytes < 1024) { printf "%d bytes", bytes }
    else if (bytes < 1048576) { printf "%d KB", int(bytes / 1024 + 0.5) }
    else { printf "%.1f MB", bytes / 1048576 }
  }'
}

# The archive could not be written: said, and the run exits 2, as npm run
# doctor -- --bundle does.
bundle_failed() {
  skipped "The support bundle could not be written: $1"
  add_finding "SKIP" "support-bundle-not-written" "bundle" "The support bundle could not be written: $1" \
    "Run this again with --bundle from a folder you can write to, with tar and gzip on the PATH."
}

write_bundle() {
  section "Support bundle"
  local name="" dir="" archive="" bytes="" tries=0 esc="" about=""
  if [ -z "$WORK_DIR" ]; then
    bundle_failed "mktemp -d made no folder to gather it in"
    return
  fi
  if ! command -v tar >/dev/null 2>&1 || ! command -v gzip >/dev/null 2>&1; then
    bundle_failed "this computer has no tar or no gzip"
    return
  fi
  # Each file the user's alone, as the archive is: the logs can name their
  # users and what they monitor.
  umask 077
  name=$(bundle_name)
  dir="$WORK_DIR/$name"
  if ! mkdir -p "$dir/containers" "$dir/config"; then
    bundle_failed "could not make $dir"
    return
  fi
  step "Gathering the pods' logs and descriptions, the events, the Helm values and OneUptime's own bundle: this can take a minute."

  # Every secret value first, then the files, each scrubbed as it is written.
  bundle_secret_values
  bundle_read_config "$dir"
  bundle_write_config "$dir"
  bundle_from_app "$dir"
  bundle_containers "$dir"
  bundle_versions "$dir/versions.txt"

  # report.txt: the report as tee wrote it, which reaches the file a moment
  # after it is printed, so up to this line; then what the archive holds.
  step "Writing $name.tar.gz"
  while [ "$tries" -lt 5 ] && ! grep -qF "Writing $name.tar.gz" "$REPORT_FILE" 2>/dev/null; do
    sleep 1
    tries=$((tries+1))
  done
  if [ -n "$BUNDLE_UNREAD_SECRETS" ]; then
    BUNDLE_NOTES="${BUNDLE_NOTES}  Kubernetes did not let it read the Secrets $BUNDLE_UNREAD_SECRETS (those of them this release has), so their values are hidden where a setting names them or a pattern finds them, not wherever they appear.
"
  fi
  esc=$(printf '\033')
  about="$(bundle_listing "$dir")
${BUNDLE_NOTES}"
  {
    sed "s/${esc}\[[0-9;]*m//g" "$REPORT_FILE" 2>/dev/null
    echo
    echo "This is $name.tar.gz, written by diagnose.sh --bundle at $TS. It holds:"
    printf '%s' "$about"
  } | scrub_text > "$dir/report.txt"

  archive="$name.tar.gz"
  if ! tar -cf - -C "$WORK_DIR" "$name" | gzip -c > "$archive"; then
    rm -f "$archive"
    bundle_failed "tar and gzip could not write $archive here"
    return
  fi
  bytes=$(wc -c < "$archive" | tr -d ' ')
  echo
  step "Support bundle: $archive ($(size_words "$bytes")). It holds:"
  printf '%s' "$about"
  step "Each secret is replaced by [redacted], but the logs can name your users and what they monitor: read it before you share it. Nothing was sent anywhere: attach it to your support request yourself."
}

# ---------------------------------------------------------------------------
# Summary
# ---------------------------------------------------------------------------

print_summary() {
  echo
  echo "${C_BOLD}========================================================================${C_RST}"
  echo "${C_BOLD}  SUMMARY${C_RST}"
  echo "${C_BOLD}========================================================================${C_RST}"

  local n_crit=0 n_warn=0 n_skip=0 n_info=0 n_all=0
  local idx
  for idx in ${FINDINGS[@]+"${FINDINGS[@]}"}; do
    n_all=$((n_all+1))
    case "$idx" in
      CRIT\|*) n_crit=$((n_crit+1)) ;;
      WARN\|*) n_warn=$((n_warn+1)) ;;
      SKIP\|*) n_skip=$((n_skip+1)) ;;
      INFO\|*) n_info=$((n_info+1)) ;;
    esac
  done

  printf "  ${C_RED}critical${C_RST} : %d\n" "$n_crit"
  printf "  ${C_YEL}warning${C_RST}  : %d\n" "$n_warn"
  printf "  ${C_YEL}skipped${C_RST}  : %d\n" "$n_skip"
  printf "  ${C_DIM}info${C_RST}     : %d\n" "$n_info"

  if [ "$n_all" -eq 0 ]; then
    echo
    echo "${C_GRN}No issues detected by automated checks.${C_RST}"
    echo
    echo "If the customer is still seeing performance problems, gather:"
    echo "  - the specific page/API that's slow + timestamp"
    echo "  - browser DevTools Network tab waterfall"
    echo "  - this report file ($REPORT_FILE)"
    return
  fi

  local sev_order="CRIT WARN SKIP INFO"
  local sev_label
  for sev in $sev_order; do
    case "$sev" in
      CRIT) sev_label="${C_RED}CRITICAL${C_RST}" ;;
      WARN) sev_label="${C_YEL}WARNING${C_RST}"  ;;
      SKIP) sev_label="${C_YEL}COULD NOT CHECK${C_RST}" ;;
      INFO) sev_label="${C_DIM}INFO${C_RST}"     ;;
    esac
    local n=0
    for f in ${FINDINGS[@]+"${FINDINGS[@]}"}; do
      [ "${f%%|*}" = "$sev" ] && n=$((n+1))
    done
    [ "$n" -eq 0 ] && continue
    echo
    echo "${C_BOLD}-- ${sev_label} (${n}) --${C_RST}"
    local i=1
    for f in ${FINDINGS[@]+"${FINDINGS[@]}"}; do
      [ "${f%%|*}" = "$sev" ] || continue
      # Split: SEV|COMP|MSG|ACTION
      local rest="${f#*|}"
      local comp="${rest%%|*}"
      rest="${rest#*|}"
      local msg="${rest%%|*}"
      local action="${rest#*|}"
      printf "\n  ${C_BOLD}%d. [%s]${C_RST} %s\n" "$i" "$comp" "$msg"
      printf "     ${C_DIM}action:${C_RST} %s\n" "$action"
      i=$((i+1))
    done
  done

  echo
  echo "${C_BOLD}========================================================================${C_RST}"
  echo "${C_BOLD}  NEXT STEPS${C_RST}"
  echo "${C_BOLD}========================================================================${C_RST}"
  echo
  echo "1. Address ${C_RED}CRITICAL${C_RST} findings first — they cause data loss or outages."
  echo "2. Most changes are made in your helm values.yaml, then:"
  echo "     helm upgrade ${RELEASE} oneuptime/oneuptime -n ${NAMESPACE} -f values.yaml${KUBE_CONTEXT:+ --kube-context $KUBE_CONTEXT}"
  echo "3. After each change, re-run this script to confirm the issue is gone:"
  echo "     ./diagnose.sh${KUBE_CONTEXT:+ --context $KUBE_CONTEXT} -n ${NAMESPACE} -r ${RELEASE}"
  echo "4. If issues persist, attach ${REPORT_FILE}"
  echo "   to a support ticket at https://oneuptime.com/support"
  if [ "$BUNDLE" != "1" ]; then
    echo "   Or run this again with --bundle, and attach the one archive it writes: the"
    echo "   pods' logs, events, Helm values and versions, each secret redacted."
  fi
  if [ "$n_skip" -gt 0 ]; then
    echo "5. The checks under ${C_YEL}COULD NOT CHECK${C_RST} did not run, so this report cannot say"
    echo "   whether those parts are healthy. Each says what stopped it."
  fi
  if [ -n "$KUBE_CONTEXT" ]; then
    echo
    echo "This checked the cluster of context ${KUBE_CONTEXT}. The kubectl commands in the"
    echo "findings use your current context: add --context ${KUBE_CONTEXT} to them."
  fi
}

# The exit codes the header promises: 1 when a finding is critical, else 2
# when a check could not run - one of this script's, or one of OneUptime's
# own (#13101) - else 0.
exit_code() {
  local f code=0
  for f in ${FINDINGS[@]+"${FINDINGS[@]}"}; do
    case "$f" in
      CRIT\|*) code=1 ;;
      SKIP\|*) [ "$code" -eq 0 ] && code=2 ;;
    esac
  done
  echo "$code"
}

# ---------------------------------------------------------------------------
# --json and --quiet (#12821)
#
# --json prints the run as one JSON document, of the shape npm run doctor
# -- --json prints too (Scripts/Install/DoctorReport.schema.json; its
# DoctorReport.js says why): each finding with its stable id, OneUptime's
# own with the id OneUptime gives them. CRITICAL is "fix", WARNING "warn"
# and INFO "note"; what the summary lists under COULD NOT CHECK, and each
# of OneUptime's own checks that could not run, are "skipped". --quiet
# prints nothing when every check ran and none found anything critical or
# worth a warning, else only those, as the summary lists them.
# ---------------------------------------------------------------------------

# The summary's counts in one line.
findings_summary() {
  local f n_crit=0 n_warn=0 n_skip=0 n_info=0 warnings="warnings"
  for f in ${FINDINGS[@]+"${FINDINGS[@]}"}; do
    case "$f" in
      CRIT\|*) n_crit=$((n_crit+1)) ;;
      WARN\|*) n_warn=$((n_warn+1)) ;;
      SKIP\|*) n_skip=$((n_skip+1)) ;;
      INFO\|*) n_info=$((n_info+1)) ;;
    esac
  done
  if [ $((n_crit + n_warn + n_skip + n_info)) -eq 0 ]; then
    echo "No issues detected by automated checks."
    return
  fi
  [ "$n_warn" -eq 1 ] && warnings="warning"
  echo "$n_crit critical, $n_warn $warnings, $n_skip could not check, $n_info info."
}

# A text on one line, with no tab or other control character, for
# JSON_REPORT_SCRIPT: in JSON_TEXT, as a function's output would cost a
# subshell for each field.
JSON_TEXT=""
json_clean() {
  local text="$1"
  JSON_TEXT="${text//[[:cntrl:]]/ }"
}

# Run with awk: reads the run a line at a time, its fields between tabs -
# "top" and a name and its value, "finding" and its id, level, source,
# component, title and fix, "skipped" and its id, source, component, title
# and fix - and writes the JSON document. A character at a time, so no
# awk's own reading of backslashes in gsub comes into it.
JSON_REPORT_SCRIPT='
function quoted(text,    out, i, c) {
  out = ""
  for (i = 1; i <= length(text); i++) {
    c = substr(text, i, 1)
    if (c == "\\" || c == "\"") {
      out = out "\\"
    }
    out = out c
  }
  return "\"" out "\""
}
function orNull(text) {
  return text == "" ? "null" : quoted(text)
}
function idOf(text) {
  text = tolower(text)
  gsub(/[^a-z0-9]+/, "-", text)
  gsub(/^-+/, "", text)
  gsub(/-+$/, "", text)
  return quoted(text == "" ? "unidentified" : text)
}
function list(name, entries, count,    i, sep) {
  if (count == 0) {
    print "  \"" name "\": [],"
    return
  }
  print "  \"" name "\": ["
  for (i = 1; i <= count; i++) {
    sep = (i < count) ? "," : ""
    print entries[i] sep
  }
  print "  ],"
}
BEGIN {
  FS = "\t"
  findings = 0
  skips = 0
}
$1 == "top" {
  top[$2] = $3
  next
}
$1 == "finding" {
  findings++
  found[findings] = "    {\n      \"id\": " idOf($2) ",\n      \"level\": " quoted($3) ",\n      \"source\": " quoted($4) ",\n      \"component\": " orNull($5) ",\n      \"title\": " quoted($6) ",\n      \"fix\": " orNull($7) ",\n      \"details\": []\n    }"
  next
}
$1 == "skipped" {
  skips++
  skipped[skips] = "    {\n      \"id\": " idOf($2) ",\n      \"source\": " quoted($3) ",\n      \"component\": " orNull($4) ",\n      \"title\": " quoted($5) ",\n      \"fix\": " orNull($6) "\n    }"
  next
}
END {
  print "{"
  print "  \"schemaVersion\": 1,"
  print "  \"tool\": \"diagnose-sh\","
  print "  \"toolVersion\": " orNull(top["toolVersion"]) ","
  print "  \"version\": " orNull(top["version"]) ","
  print "  \"checkedAt\": " quoted(top["checkedAt"]) ","
  print "  \"target\": {"
  print "    \"kind\": \"kubernetes\","
  print "    \"context\": " orNull(top["context"]) ","
  print "    \"namespace\": " orNull(top["namespace"]) ","
  print "    \"release\": " orNull(top["release"]) ","
  print "    \"folder\": null,"
  print "    \"host\": " orNull(top["host"])
  print "  },"
  list("findings", found, findings)
  list("skipped", skipped, skips)
  print "  \"summary\": " quoted(top["summary"]) ","
  print "  \"exitCode\": " (top["exitCode"] + 0)
  print "}"
}
'

# What --json prints: the run, ending with `code`.
print_json_report() {
  local code="$1" f rest comp msg action level id source entry index=0
  {
    json_clean "${SCRIPT_RELEASE:-unreleased}"; printf 'top\ttoolVersion\t%s\n' "$JSON_TEXT"
    json_clean "$SERVER_VERSION"; printf 'top\tversion\t%s\n' "$JSON_TEXT"
    printf 'top\tcheckedAt\t%s\n' "$TS"
    json_clean "$KUBE_CONTEXT_NAME"; printf 'top\tcontext\t%s\n' "$JSON_TEXT"
    json_clean "$NAMESPACE"; printf 'top\tnamespace\t%s\n' "$JSON_TEXT"
    json_clean "$RELEASE"; printf 'top\trelease\t%s\n' "$JSON_TEXT"
    json_clean "$EXTERNAL_HOST"; printf 'top\thost\t%s\n' "$JSON_TEXT"
    json_clean "$(findings_summary)"; printf 'top\tsummary\t%s\n' "$JSON_TEXT"
    printf 'top\texitCode\t%s\n' "$code"
    for f in ${FINDINGS[@]+"${FINDINGS[@]}"}; do
      id="${FINDING_IDS[$index]:-}"
      source="${FINDING_SOURCES[$index]:-host}"
      index=$((index+1))
      case "$f" in
        CRIT\|*) level=fix ;;
        WARN\|*) level=warn ;;
        INFO\|*) level=note ;;
        SKIP\|*) level=skipped ;;
        *) continue ;;
      esac
      # Listed under skipped a check at a time, from SERVER_UNCHECKED.
      [ "$id" = "server-checks-not-run" ] && continue
      rest="${f#*|}"; comp="${rest%%|*}"; rest="${rest#*|}"
      msg="${rest%%|*}"; action="${rest#*|}"
      json_clean "$id"; id="$JSON_TEXT"
      json_clean "$comp"; comp="$JSON_TEXT"
      json_clean "$msg"; msg="$JSON_TEXT"
      json_clean "$action"; action="$JSON_TEXT"
      if [ "$level" = "skipped" ]; then
        printf 'skipped\t%s\t%s\t%s\t%s\t%s\n' "$id" "$source" "$comp" "$msg" "$action"
      else
        printf 'finding\t%s\t%s\t%s\t%s\t%s\t%s\n' "$id" "$level" "$source" "$comp" "$msg" "$action"
      fi
    done
    for entry in ${SERVER_UNCHECKED[@]+"${SERVER_UNCHECKED[@]}"}; do
      json_clean "${entry%%|*}"; id="$JSON_TEXT"
      entry="${entry#*|}"
      json_clean "${entry%%|*}"; comp="$JSON_TEXT"
      json_clean "${entry#*|}"; msg="$JSON_TEXT"
      printf 'skipped\t%s\tserver\t%s\t%s\t\n' "$id" "$comp" "$msg"
    done
  } | LC_ALL=C awk "$JSON_REPORT_SCRIPT"
}

# What --quiet prints: the findings that need attention, worst first, as
# the summary lists them - critical, worth a warning, or a check that could
# not run, this script's or OneUptime's own; nothing when there are none.
print_attention() {
  local sev f rest comp msg action said=0
  for sev in CRIT WARN SKIP; do
    for f in ${FINDINGS[@]+"${FINDINGS[@]}"}; do
      [ "${f%%|*}" = "$sev" ] || continue
      if [ "$said" -eq 0 ]; then
        echo "What needs attention in OneUptime${NAMESPACE:+ in namespace $NAMESPACE}:"
        said=1
      fi
      rest="${f#*|}"; comp="${rest%%|*}"; rest="${rest#*|}"
      msg="${rest%%|*}"; action="${rest#*|}"
      printf '  %-4s  [%s] %s\n' "$sev" "$comp" "$msg"
      if [ -n "$action" ]; then
        printf '        action: %s\n' "$action"
      fi
    done
  done
  if [ "$said" -eq 1 ]; then
    echo
    findings_summary
  fi
}

# Ends the run with this code, or 0 with --exit-zero: with --json, the run
# as one JSON document first, and with --quiet what needs attention, on
# standard output (file descriptor 3).
finish() {
  local code="$1"
  if [ "$EXIT_ZERO" = "1" ]; then
    code=0
  fi
  case "$REPORT_MODE" in
    json) print_json_report "$code" >&3 ;;
    quiet) print_attention >&3 ;;
  esac
  exit "$code"
}

# ---------------------------------------------------------------------------
# --scheduled (#12820)
#
# The chart's doctor CronJob (templates/doctor-cron-job.yaml) runs this every
# few minutes and posts its --json to OneUptime Health, which lists what it
# found under "Seen from the cluster" and tells master admins of a new
# finding to fix. These are the checks its Role lets it make: OneUptime's own
# checks, which OneUptime makes itself, and those that exec into a pod or
# read a log are left out.
# ---------------------------------------------------------------------------

run_scheduled_checks() {
  discover
  check_pod_health
  check_rollout
  check_images
  check_storage
  check_autoscaling
  print_summary
  finish "$(exit_code)"
}

# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

# Sourced by its tests (Tests/Ops/DiagnoseServerFindings.test.js): the functions only.
if [ "${DIAGNOSE_SOURCE_ONLY:-}" = "1" ]; then
  return 0 2>/dev/null || exit 0
fi

start_kube_errors

# The chart's doctor CronJob's run (--scheduled, #12820): its checks alone.
if [ "$SCHEDULED" = 1 ]; then
  run_scheduled_checks
fi

discover
check_pod_health
check_encryption_secret_logs
check_rollout
check_chart_findings
check_server_findings
check_external_address
check_own_certificate
check_images
check_changed_defaults
check_resources
check_postgres
check_clickhouse
check_valkey
check_storage
check_logs
check_recent_errors
check_autoscaling
check_gateway_address
check_routing
check_gateway_routes
check_ingress
check_otlp_grpc
print_summary
if [ "$BUNDLE" = "1" ]; then
  write_bundle
fi
finish "$(exit_code)"
