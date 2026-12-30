#!/usr/bin/env bash
#
# Run the real OpenTelemetry Collector over every collector config this repo
# ships and make it build the pipeline for real.
#
# `otelcol validate` is not a YAML check. It resolves every component id,
# constructs each receiver/processor/exporter, and — the reason this exists —
# builds the stanza operator graph inside the filelog receiver, which compiles
# the RE2 regexes and the expr-lang expressions. That is the whole class of
# error the jest suite in this directory cannot see: it parses the YAML with
# js-yaml and reasons about it, so a malformed regex, a bad `output`/`default`
# operator id, or an expr string one backslash short reads as a perfectly good
# string to it and as a collector that refuses to start to everyone else.
#
# The Kubernetes agent's config lives inside a Helm template, so it is rendered
# with `helm template` and lifted out of the ConfigMap first.
#
# Needs docker (to run the pinned collector image), helm and openssl. All three
# are present on GitHub-hosted ubuntu runners.
#
# Usage: bash Tests/Ops/validate-collector-configs.sh

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

# The version the agent images are built FROM. Keep this in step with the
# Dockerfiles; validating against a different collector proves less than it
# looks, because operator and receiver schemas move between releases.
COLLECTOR_IMAGE="otel/opentelemetry-collector-contrib:0.167.0"

# The same image at the tag the Kubernetes agent chart pinned before this one
# (its image.tag), which `helm upgrade --reuse-values` keeps: see the
# Kubernetes agent section below. Not a pin of its own, so it is written from
# COLLECTOR_IMAGE (ContainerImageHardening.test.js holds every pin to one
# version).
REUSE_VALUES_COLLECTOR_IMAGE="${COLLECTOR_IMAGE%:*}:0.96.0"

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT

# The collector image runs as a non-root user, so it cannot read into the 0700
# directory mktemp hands back. Nothing secret goes in here — the configs are all
# in the repo — so open it up rather than running the container as root.
chmod 0755 "${WORK_DIR}"

# `validate` does more than parse: components read the paths they were
# configured with while the pipeline is being built. The node collector's
# hostmetrics receiver checks its root_path, and kubeletstats, k8sattributes and
# the cadvisor prometheus receiver all read the service-account credentials they
# authenticate with. Those are real paths on a Kubernetes node and none of them
# exists in this container, so they are stubbed — which is what lets the
# DaemonSet config be validated AS SHIPPED, rather than with the receivers that
# are inconvenient to validate switched off.
#
# The CA has to be a certificate the Go x509 parser accepts, not a placeholder
# string: kubeletstats reads it through certutil, and a file it cannot parse
# fails the same way a missing one does. Nothing is signed or verified with it —
# `validate` never starts the pipeline, so nothing connects.
mkdir -p "${WORK_DIR}/hostfs" "${WORK_DIR}/serviceaccount" "${WORK_DIR}/etcd-client-cert"
echo "validate-only" >"${WORK_DIR}/serviceaccount/token"
openssl req -x509 -newkey rsa:2048 -nodes -days 1 \
  -subj "/CN=otelcol-validate" \
  -keyout "${WORK_DIR}/serviceaccount/ca.key" \
  -out "${WORK_DIR}/serviceaccount/ca.crt" 2>/dev/null
# The scrape jobs of the OpenShift control plane name two more of these paths:
# OpenShift's service CA, and the client certificate
# controlPlane.etcd.clientCertSecret mounts. The prometheus receiver checks the
# files a job names when it loads the job, so they are stubbed too.
cp "${WORK_DIR}/serviceaccount/ca.crt" "${WORK_DIR}/serviceaccount/service-ca.crt"
cp "${WORK_DIR}/serviceaccount/ca.crt" "${WORK_DIR}/etcd-client-cert/ca.crt"
cp "${WORK_DIR}/serviceaccount/ca.crt" "${WORK_DIR}/etcd-client-cert/tls.crt"
cp "${WORK_DIR}/serviceaccount/ca.key" "${WORK_DIR}/etcd-client-cert/tls.key"
chmod 0755 "${WORK_DIR}/hostfs" "${WORK_DIR}/serviceaccount" "${WORK_DIR}/etcd-client-cert"
chmod 0644 "${WORK_DIR}/serviceaccount/token" "${WORK_DIR}/serviceaccount/ca.crt" \
  "${WORK_DIR}/serviceaccount/service-ca.crt" "${WORK_DIR}"/etcd-client-cert/*

SERVICE_ACCOUNT_DIR=/var/run/secrets/kubernetes.io/serviceaccount
STUB_MOUNTS=(
  -v "${WORK_DIR}/hostfs":/host:ro
  -v "${WORK_DIR}/serviceaccount/token":"${SERVICE_ACCOUNT_DIR}/token":ro
  -v "${WORK_DIR}/serviceaccount/ca.crt":"${SERVICE_ACCOUNT_DIR}/ca.crt":ro
  -v "${WORK_DIR}/serviceaccount/service-ca.crt":"${SERVICE_ACCOUNT_DIR}/service-ca.crt":ro
  -v "${WORK_DIR}/etcd-client-cert":/etc/oneuptime/etcd-client-cert:ro
)

# The configs reference these through ${env:...}. The values are never used —
# nothing connects during `validate` — but they have to resolve.
ENV_ARGS=(
  -e "ONEUPTIME_URL=https://oneuptime.example.com"
  # A host collector's key (HostCollector.ts HOST_COLLECTOR_INGESTION_KEY_ENV).
  -e "ONEUPTIME_INGESTION_KEY=validate-only"
  -e "ONEUPTIME_SERVICE_TOKEN=validate-only"
  -e "ONEUPTIME_API_KEY=validate-only"
  -e "DOCKER_HOST_NAME=validate-only"
  -e "DOCKER_SWARM_CLUSTER_NAME=validate-only"
  -e "PODMAN_HOST_NAME=validate-only"
  # The docker_stats receiver's api_version: empty, the value the images and
  # compose files ship, which the receiver takes as "negotiate with the
  # daemon" (see ContainerAgentDockerApiVersion.test.js).
  -e "DOCKER_API_VERSION="
  # The Swarm node's name, which transform/swarm-node-name puts in an OTTL
  # string: validate the statements with a name in them.
  -e "DOCKER_SWARM_NODE_NAME=validate-only"
  -e "APP_VERSION=validate-only"
  -e "HOSTNAME=validate-only"
  -e "NODE_IP=127.0.0.1"
  -e "NODE_NAME=validate-only"
  # The node collector's kubeletstats and k8sattributes both construct a
  # Kubernetes client while the pipeline is being built, and client-go's
  # in-cluster config refuses to load without these two. Nothing connects —
  # `validate` never starts the pipeline — so any address will do. (The
  # service-account CA is optional to client-go, which only logs when it is
  # missing, so the token stub below is all the filesystem it needs.)
  -e "KUBERNETES_SERVICE_HOST=127.0.0.1"
  -e "KUBERNETES_SERVICE_PORT=6443"
  # The VMware agent (a native vcenter receiver, no exporter sidecar). The
  # receiver's config validation parses the endpoint as a URL and the TLS
  # flag as a boolean — an unset variable resolves to an empty string, which
  # fails both — so give them the shapes the compose file ships.
  -e "ONEUPTIME_TELEMETRY_INGESTION_KEY=validate-only"
  -e "VMWARE_VCENTER_NAME=validate-only"
  -e "VCENTER_ENDPOINT=https://vcenter.example.com"
  -e "VCENTER_USERNAME=validate-only"
  -e "VCENTER_PASSWORD=validate-only"
  -e "VCENTER_INSECURE_SKIP_VERIFY=true"
  -e "VCENTER_COLLECTION_INTERVAL=2m"
  # The Proxmox and Ceph agents (prometheus receivers scraping an exporter
  # and the mgr prometheus module). A scrape target has to parse as
  # host:port, and the Proxmox nodes and the Ceph targets are YAML lists,
  # so give them the shapes their compose files and install scripts write.
  -e "PROXMOX_CLUSTER_NAME=validate-only"
  -e "PVE_HOST=pve.example.com"
  -e "PVE_NODES=[pve1.example.com,pve2.example.com]"
  -e "PVE_EXPORTER_URL=pve-exporter:9221"
  -e "CEPH_CLUSTER_NAME=validate-only"
  -e "CEPH_MGR_ENDPOINTS=[ceph-mon-1:9283,ceph-mon-2:9283]"
  # The OpenStack agent: its prometheus receiver asks one exporter for each
  # clouds.yaml entry, so the clouds are a list and the exporter a host:port.
  -e "OPENSTACK_CLOUD_NAME=validate-only"
  -e "OPENSTACK_EXPORTER_CLOUDS=[RegionOne,RegionTwo]"
  -e "OPENSTACK_EXPORTER_ADDRESS=openstack-exporter:9180"
  # What it reads of what the cloud stands on, one list per thing. Each is empty until
  # someone names its targets, so these say the shape a target can take, with its own
  # region and without one.
  -e "OPENSTACK_RABBITMQ_TARGETS=[10.0.0.11:15692,RegionTwo@10.1.0.11:15692]"
  -e "OPENSTACK_MARIADB_TARGETS=[10.0.0.11:9104]"
  -e "OPENSTACK_MEMCACHED_TARGETS=[10.0.0.11:9150]"
  -e "OPENSTACK_HAPROXY_TARGETS=[10.0.0.11:9101]"
  -e "OPENSTACK_NETWORK_EXPORTER_TARGETS=[10.0.0.11:1981]"
  -e "OPENSTACK_LIBVIRT_HEALTH_TARGETS=[10.0.0.21:9177]"
  -e "OPENSTACK_CONTROL_PLANE_REGION=RegionOne"
  -e "OPENSTACK_AGENT_SERVICES=compute|placement"
  -e "OPENSTACK_AGENT_MEMORY_LIMIT_MIB=4096"
  -e "OPENSTACK_DATABASE_EXPORTER_TARGETS=[10.0.0.253:9180]"
  -e "OPENSTACK_DATABASE_EXPORTER_HOST_SUFFIX=.example.org"
  -e "OPENSTACK_QUOTA_CLOUDS=[RegionOne]"
  -e "OPENSTACK_QUOTA_EXPORTER_ADDRESS=openstack-quota-exporter:9180"
  -e "OPENSTACK_WORKER_STATE_CLOUDS=[RegionOne]"
  -e "OPENSTACK_WORKER_STATE_EXPORTER_ADDRESS=openstack-worker-state-exporter:9180"
  -e "OPENSTACK_SINGLE_CLOUD_EXPORTER_TARGETS=[10.0.0.254:9198]"
  # Its traces profile, which runs on each machine whose services are traced.
  -e "OPENSTACK_REGION_NAME=RegionOne"
  -e "OPENSTACK_NODE_NAME=validate-only"
  -e "OPENSTACK_TRACES_LISTEN_ADDRESS=127.0.0.1:4318"
  # Its logs profile, also per machine. file_storage needs its folder to exist, so the
  # journal's is one the stubs already mount, and the files' is mounted where it validates.
  -e "OPENSTACK_LOGS_UNITS=[devstack@*,nova-*]"
  -e "OPENSTACK_LOGS_STATE_DIRECTORY=/host"
  -e "OPENSTACK_LOGS_TIMEZONE=UTC"
  # The Storage Array Agent (a prometheus receiver scraping a FlashArray's
  # native endpoint, or Pure's exporter sidecars). The prometheus receiver
  # parses the scrape target and the TLS flag (an unquoted boolean), and the
  # resource processor refuses to start on an empty array name — so give them
  # the shapes install.sh writes.
  -e "STORAGE_ARRAY_NAME=validate-only"
  -e "STORAGE_SYSTEM=purestorage.flasharray"
  -e "PURE_FA_ENDPOINT=flasharray.example.com"
  -e "PURE_FA_API_TOKEN=validate-only"
  -e "PURE_FB_ENDPOINT=flashblade.example.com"
  -e "PURE_FB_API_TOKEN=validate-only"
  -e "STORAGE_ARRAY_INSECURE_SKIP_VERIFY=true"
  # A PowerStore's address names the cluster in every path its config scrapes.
  -e "POWERSTORE_ENDPOINT=powerstore.example.com"
  # Dell PowerScale (the snmp receiver, one per node): the endpoint parses as
  # udp://host:161, and the pipeline runs the receivers install.sh lists -
  # here the cluster's, the quotas' and three nodes'.
  -e "POWERSCALE_ENDPOINT=10.20.0.11"
  -e "POWERSCALE_SNMP_COMMUNITY=validate-only"
  -e "POWERSCALE_NODE_1=10.20.0.11"
  -e "POWERSCALE_NODE_2=10.20.0.12"
  -e "POWERSCALE_NODE_3=[fd00::13]"
  -e "POWERSCALE_SNMP_RECEIVERS=[snmp/cluster, snmp/quotas, snmp/node-1, snmp/node-2, snmp/node-3]"
  # The XCP-ng Agent (a prometheus receiver scraping Xen Orchestra's
  # OpenMetrics plugin). The scheme has to be http or https and the target
  # parse as host:port - so give them the shapes install.sh writes. Its
  # xo-ca.pem is mounted where the config reads it (XCP_NG_AGENT_MOUNTS
  # below).
  -e "XO_SCHEME=https"
  -e "XO_ADDRESS=xo.example.com:443"
  -e "XO_OPENMETRICS_SECRET=validate-only"
  -e "XO_NAME=validate-only"
  -e "XO_TLS_SERVER_NAME="
  # The Database Agent (one config per engine under agents/DatabaseAgent/
  # configs). The postgresql receiver splits the endpoint as host:port and
  # refuses an empty username or password, the TLS flags and the two event
  # toggles are unquoted booleans, and the interval is a duration — so give
  # them the shapes install.sh writes. Query events are ON here because that
  # is the stricter path (the mongodb receiver validates its top-query
  # settings only when the event is enabled).
  -e "DATABASE_SYSTEM=validate-only"
  -e "DATABASE_ENDPOINT=db.example.com:5432"
  # The SQL Server receiver takes host and port apart (the port is an
  # integer field), and the Oracle receiver needs a service name.
  -e "DATABASE_ENDPOINT_HOST=db.example.com"
  -e "DATABASE_ENDPOINT_PORT=5432"
  -e "DATABASE_ORACLE_SERVICE=FREEPDB1"
  -e "DATABASE_SERVER_ADDRESS=db.example.com"
  -e "DATABASE_SERVER_PORT=5432"
  -e "DATABASE_USERNAME=validate-only"
  -e "DATABASE_PASSWORD=validate-only"
  -e "DATABASE_TLS_INSECURE=true"
  -e "DATABASE_TLS_INSECURE_SKIP_VERIFY=false"
  # libpq's sslmode for the PostgreSQL config's SQL checks, as install.sh
  # works it out from the two switches above.
  -e "DATABASE_TLS_SSLMODE=disable"
  # And as the MySQL driver's tls, for the MySQL config's readings of Galera.
  -e "DATABASE_TLS_MYSQL=false"
  -e "DATABASE_COLLECTION_INTERVAL=30s"
  -e "DATABASE_QUERY_EVENTS=true"
  # The optional link to an existing database is EMPTY in a default install,
  # and an empty value is exactly what the resource processor refuses to
  # start with ("Either field value ... must be specified"). Validate that
  # case: the configs set it from a transform processor instead.
  -e "DATABASE_SERVER_ID="
)

failures=0

# The collector `validate` runs; one section below sets another for a while.
VALIDATE_IMAGE="${COLLECTOR_IMAGE}"

# The line the collector logs, as it builds each component, for a component
# named by a type it keeps only as a deprecated alias (collector 0.165.0:
# `"kubeletstats" alias is deprecated; use "kubelet_stats" instead`). A later
# release drops the alias and refuses the config, so the Kubernetes agent's
# configs name every component by its new type on the collector the chart pins
# (kubernetes-agent.componentType, #9930).
DEPRECATED_ALIAS_LOG='alias is deprecated'

# Collector 0.167.0 deprecates the `batch` processor in favour of exporter-level
# batching (`sending_queue.batch`, #18802). Starting the collector catches any
# regression that reintroduces `processors.batch`.
DEPRECATED_BATCH_PROCESSOR_LOG='The batch processor is deprecated.'

# Collector 0.167.0 deprecates docker_stats' `container_labels_to_metric_labels`
# in favour of `container_labels_to_resource_attributes` (#13272). The warning
# is logged when the receiver is constructed (before Start fails on the absent
# Docker/Podman socket), so starting the collector catches any regression.
DEPRECATED_DOCKER_STATS_LABELS_LOG='container_labels_to_metric_labels'

check_no_docker_stats_deprecation() {
  local label="$1"
  local config="$2"
  shift 2
  local container="validate-docker-stats-$$-${RANDOM}"

  echo "==> ${label}: docker_stats emits no container_labels_to_metric_labels deprecation"
  chmod 0644 "${config}"
  docker run -d --name "${container}" \
    "${ENV_ARGS[@]}" \
    "$@" \
    "${STUB_MOUNTS[@]}" \
    -v "$(dirname "${config}")":/validate:ro \
    "${VALIDATE_IMAGE}" \
    --config "/validate/$(basename "${config}")" >/dev/null

  local logs=""
  for _ in $(seq 1 60); do
    logs="$(docker logs "${container}" 2>&1 || true)"
    case "${logs}" in
      *'Everything is ready'* | *'cannot start pipelines'* | *'collector server run finished with error'*) break ;;
    esac
    if [ "$(docker inspect -f '{{.State.Running}}' "${container}" 2>/dev/null)" != "true" ]; then
      logs="$(docker logs "${container}" 2>&1 || true)"
      break
    fi
    sleep 0.5
  done
  docker rm -f "${container}" >/dev/null 2>&1 || true

  if ! grep -qE 'Everything is ready|cannot start pipelines' <<<"${logs}"; then
    echo "    FAILED: ${label}: the collector built no component"
    printf '%s\n' "${logs}" | tail -10
    failures=$((failures + 1))
  elif printf '%s\n' "${logs}" | grep -F "${DEPRECATED_DOCKER_STATS_LABELS_LOG}"; then
    echo "    FAILED: ${label}: docker_stats logged deprecated container_labels_to_metric_labels warning"
    failures=$((failures + 1))
  else
    echo "    ok"
  fi
}

# check_no_deprecated_alias <label> <config> [-e NAME=value ...]
#
# `validate` builds every component but logs nothing it warns about, so the
# collector is started on the config instead, and its log is read once it has
# built the components: until it says it is ready, or it gives up starting a
# receiver that needs the cluster's API server (k8s_objects), which nothing
# here answers. Both come after every component was built, and with it every
# alias warning.
check_no_deprecated_alias() {
  local label="$1"
  local config="$2"
  shift 2
  local container="validate-alias-$$-${RANDOM}"

  echo "==> ${label}: no component named by a deprecated alias"
  chmod 0644 "${config}"
  docker run -d --name "${container}" \
    "${ENV_ARGS[@]}" \
    "$@" \
    "${STUB_MOUNTS[@]}" \
    -v "$(dirname "${config}")":/validate:ro \
    "${VALIDATE_IMAGE}" \
    --config "/validate/$(basename "${config}")" >/dev/null

  local logs=""
  for _ in $(seq 1 60); do
    logs="$(docker logs "${container}" 2>&1 || true)"
    case "${logs}" in
      *'Everything is ready'* | *'cannot start pipelines'* | *'collector server run finished with error'*) break ;;
    esac
    if [ "$(docker inspect -f '{{.State.Running}}' "${container}" 2>/dev/null)" != "true" ]; then
      logs="$(docker logs "${container}" 2>&1 || true)"
      break
    fi
    sleep 0.5
  done
  docker rm -f "${container}" >/dev/null 2>&1 || true

  if ! grep -qE 'Everything is ready|cannot start pipelines' <<<"${logs}"; then
    echo "    FAILED: ${label}: the collector built no component"
    printf '%s\n' "${logs}" | tail -10
    failures=$((failures + 1))
  elif printf '%s\n' "${logs}" | grep -F "${DEPRECATED_ALIAS_LOG}"; then
    echo "    FAILED: ${label}: names a component by a deprecated alias"
    failures=$((failures + 1))
  elif printf '%s\n' "${logs}" | grep -F "${DEPRECATED_BATCH_PROCESSOR_LOG}"; then
    echo "    FAILED: ${label}: logged deprecated batch processor warning"
    failures=$((failures + 1))
  else
    echo "    ok"
  fi
}

validate() {
  local label="$1"
  local config="$2"
  shift 2
  # Anything after the config: extra `-e NAME=value` overrides for this run.

  echo "==> ${label}"
  chmod 0644 "${config}"

  if docker run --rm \
    "${ENV_ARGS[@]}" \
    "$@" \
    "${STUB_MOUNTS[@]}" \
    -v "$(dirname "${config}")":/validate:ro \
    "${VALIDATE_IMAGE}" \
    validate --config "/validate/$(basename "${config}")"; then
    echo "    ok"
  else
    echo "    FAILED: ${label}"
    failures=$((failures + 1))
  fi
}

for agent in DockerAgent PodmanAgent DockerSwarmAgent VMwareAgent ProxmoxAgent CephAgent OpenStackAgent; do
  # Copied into the work dir so every config is mounted from one place and the
  # bind mount cannot pick up anything else from the agent directory.
  cp "${REPO_ROOT}/agents/${agent}/otel-collector-config.yaml" "${WORK_DIR}/${agent}.yaml"
  validate "${agent}" "${WORK_DIR}/${agent}.yaml"
done

for agent in DockerAgent PodmanAgent DockerSwarmAgent; do
  check_no_docker_stats_deprecation "${agent}" "${WORK_DIR}/${agent}.yaml"
done

# The agent's config as each deployment tool's guide leaves it. A list that reads as nothing
# and a list of quoted addresses are each a different target list to the receiver, and a job
# with no targets at all has to build too.
validate "OpenStackAgent / Kolla-Ansible's exporter, as its guide leaves it" "${WORK_DIR}/OpenStackAgent.yaml" \
  -e "OPENSTACK_EXPORTER_CLOUDS=[]" \
  -e "OPENSTACK_SINGLE_CLOUD_EXPORTER_TARGETS=[10.0.0.254:9198]"
validate "OpenStackAgent / nothing under the cloud named" "${WORK_DIR}/OpenStackAgent.yaml" \
  -e "OPENSTACK_RABBITMQ_TARGETS=[]" \
  -e "OPENSTACK_MARIADB_TARGETS=[]" \
  -e "OPENSTACK_MEMCACHED_TARGETS=[]" \
  -e "OPENSTACK_HAPROXY_TARGETS=[]" \
  -e "OPENSTACK_NETWORK_EXPORTER_TARGETS=[]" \
  -e "OPENSTACK_LIBVIRT_HEALTH_TARGETS=[]" \
  -e "OPENSTACK_SINGLE_CLOUD_EXPORTER_TARGETS=[]"
validate "OpenStackAgent / IPv6 targets, as control-plane-targets.py writes them" "${WORK_DIR}/OpenStackAgent.yaml" \
  -e 'OPENSTACK_RABBITMQ_TARGETS=["[fd00::11]:15692","RegionTwo@[fd00::12]:15692"]'

# The OpenStack agent's optional traces profile, a config of its own.
cp "${REPO_ROOT}/agents/OpenStackAgent/otel-collector-traces.yaml" "${WORK_DIR}/OpenStackAgent-traces.yaml"
validate "OpenStackAgent / traces" "${WORK_DIR}/OpenStackAgent-traces.yaml"

# Its optional logs profile, one config per way a deployment logs.
cp "${REPO_ROOT}/agents/OpenStackAgent/otel-collector-logs-files.yaml" "${WORK_DIR}/OpenStackAgent-logs-files.yaml"
validate "OpenStackAgent / logs from files" "${WORK_DIR}/OpenStackAgent-logs-files.yaml" \
  -v "${WORK_DIR}/hostfs":/var/lib/otelcol/file_storage:ro
cp "${REPO_ROOT}/agents/OpenStackAgent/otel-collector-logs-journald.yaml" "${WORK_DIR}/OpenStackAgent-logs-journald.yaml"
validate "OpenStackAgent / logs from the journal" "${WORK_DIR}/OpenStackAgent-logs-journald.yaml"

# OneUptime's default config for a Linux host, the very file the server sends
# to a host with the journal and systemd: its journald operators file each
# line under its systemd unit (#9748).
cp "${REPO_ROOT}/rust/crates/ou-ingest/src/host_collector/defaults/linux-journald-systemd.yaml" \
  "${WORK_DIR}/HostCollector-linux.yaml"
validate "Host collector / OneUptime's default for Linux" "${WORK_DIR}/HostCollector-linux.yaml"
# And on the release the host installers put on a host, which a host runs
# the config on (HOST_COLLECTOR_PINNED_VERSION), read from where it is pinned.
HOST_COLLECTOR_VERSION="$(sed -n 's/^export const HOST_COLLECTOR_PINNED_VERSION: string = "\(.*\)";$/\1/p' \
  "${REPO_ROOT}/packages/Common/Types/HostCollector/HostCollector.ts")"
if [ -n "${HOST_COLLECTOR_VERSION}" ]; then
  VALIDATE_IMAGE="${COLLECTOR_IMAGE%:*}:${HOST_COLLECTOR_VERSION}"
  validate "Host collector / OneUptime's default for Linux, on ${VALIDATE_IMAGE}" "${WORK_DIR}/HostCollector-linux.yaml"
  VALIDATE_IMAGE="${COLLECTOR_IMAGE}"
else
  echo "    FAILED: HOST_COLLECTOR_PINNED_VERSION not found in HostCollector.ts"
  failures=$((failures + 1))
fi

# The Storage Array Agent ships one config per way of reading an array:
# docker-compose.yml mounts the one STORAGE_ARRAY_COLLECTOR_CONFIG names (the
# FlashArray's native endpoint, Pure's FlashArray / FlashBlade exporter, or
# NetApp Harvest for an ONTAP cluster). Every one of them is validated.
STORAGE_ARRAY_AGENT_CONFIGS=(
  otel-collector-config.yaml
  otel-collector-config.flasharray-exporter.yaml
  otel-collector-config.flashblade.yaml
  otel-collector-config.netapp-ontap.yaml
  otel-collector-config.powerscale.yaml
)

for config in "${STORAGE_ARRAY_AGENT_CONFIGS[@]}"; do
  cp "${REPO_ROOT}/agents/StorageArrayAgent/${config}" "${WORK_DIR}/StorageArrayAgent-${config}"
  validate "StorageArrayAgent / ${config}" "${WORK_DIR}/StorageArrayAgent-${config}"
done

# The configs above that ship the syslog option commented out, for the
# syslog the array forwards (uncommented and validated once more further
# down): every one but PowerScale's, which polls the cluster's nodes over
# SNMP and offers no syslog (#11003). PowerStore's syslog has a collector of
# its own, below. Tests/Ops/StorageArrayAgentConfigs.test.js holds this list
# to the configs that carry the option, so a config that gains or drops it
# is named here.
STORAGE_ARRAY_AGENT_SYSLOG_CONFIGS=(
  otel-collector-config.yaml
  otel-collector-config.flasharray-exporter.yaml
  otel-collector-config.flashblade.yaml
  otel-collector-config.netapp-ontap.yaml
)

# Dell PowerStore (#11002): its collector config, which scrapes Dell's
# exporter, and the config of its syslog collector (the powerstore-syslog
# service), which publishes the syslog port itself - so neither carries the
# commented-out syslog option the loop further down uncomments. The syslog
# config's TLS receiver ships commented out instead: uncommented as the
# config says, with a certificate made here where the compose file mounts
# one, it must start too.
for config in otel-collector-config.powerstore.yaml powerstore-syslog.yaml; do
  cp "${REPO_ROOT}/agents/StorageArrayAgent/${config}" "${WORK_DIR}/StorageArrayAgent-${config}"
  validate "StorageArrayAgent / ${config}" "${WORK_DIR}/StorageArrayAgent-${config}" \
    -e "STORAGE_SYSTEM=dell.powerstore"
done
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj "/CN=validate-only" \
  -keyout "${WORK_DIR}/powerstore-syslog-tls.key" \
  -out "${WORK_DIR}/powerstore-syslog-tls.crt" >/dev/null 2>&1
chmod 0644 "${WORK_DIR}/powerstore-syslog-tls.key" "${WORK_DIR}/powerstore-syslog-tls.crt"
# js-yaml is a devDependency of Tests/Ops, so this runs there, as the
# extraction below does: from the repository's root it is not installed.
(cd "${REPO_ROOT}/Tests/Ops" && node -e '
const fs = require("fs");
const yaml = require("js-yaml");

const [source, out] = process.argv.slice(1);
const lines = [];
let inBlock = false;
for (const line of fs.readFileSync(source, "utf8").split("\n")) {
  if (line === "  # syslog/tls:") {
    inBlock = true;
    lines.push("  syslog/tls:");
    continue;
  }
  if (inBlock && line.startsWith("  #   ")) {
    lines.push("  " + line.slice(4));
    continue;
  }
  inBlock = false;
  lines.push(line);
}
const config = yaml.load(lines.join("\n"));
const tls = config.receivers["syslog/tls"];
if (!tls || !tls.tcp || !tls.tcp.tls || tls.tcp.listen_address !== "0.0.0.0:6514") {
  throw new Error(`${source}: uncommenting found no syslog/tls receiver`);
}
config.service.pipelines.logs.receivers.push("syslog/tls");
fs.writeFileSync(out, yaml.dump(config));
' "${REPO_ROOT}/agents/StorageArrayAgent/powerstore-syslog.yaml" \
  "${WORK_DIR}/StorageArrayAgent-powerstore-syslog-tls.yaml")
validate "StorageArrayAgent / powerstore-syslog.yaml, with its TLS receiver uncommented" \
  "${WORK_DIR}/StorageArrayAgent-powerstore-syslog-tls.yaml" \
  -e "STORAGE_SYSTEM=dell.powerstore" \
  -v "${WORK_DIR}/powerstore-syslog-tls.crt":/etc/otelcol-contrib/powerstore-syslog-tls.crt:ro \
  -v "${WORK_DIR}/powerstore-syslog-tls.key":/etc/otelcol-contrib/powerstore-syslog-tls.key:ro

# STORAGE_ARRAY_NAME is stamped as storage.array.name by the resource
# processor, which refuses to start on an empty value — so an agent whose
# .env lost it fails loudly at startup instead of shipping data no array
# can claim.
if docker run --rm "${ENV_ARGS[@]}" -e "STORAGE_ARRAY_NAME=" "${STUB_MOUNTS[@]}" \
  -v "${WORK_DIR}":/validate:ro "${COLLECTOR_IMAGE}" \
  validate --config /validate/StorageArrayAgent-otel-collector-config.yaml >/dev/null 2>&1; then
  echo "    FAILED: StorageArrayAgent started with an empty STORAGE_ARRAY_NAME"
  failures=$((failures + 1))
else
  echo "==> StorageArrayAgent refuses an empty STORAGE_ARRAY_NAME: ok"
fi

# The XCP-ng Agent: one config, and the certificates it trusts for Xen
# Orchestra mounted where it reads them, as install.sh and docker-compose.yml
# leave them (`validate` does not read the file, the collector started below
# to look for aliases does; any certificate the Go x509 parser accepts will
# do, nothing connects).
XCP_NG_AGENT_MOUNTS=(-v "${WORK_DIR}/serviceaccount/ca.crt":/etc/oneuptime/xo-ca.pem:ro)
cp "${REPO_ROOT}/agents/XcpNgAgent/otel-collector-config.yaml" "${WORK_DIR}/XcpNgAgent.yaml"
validate "XcpNgAgent" "${WORK_DIR}/XcpNgAgent.yaml" "${XCP_NG_AGENT_MOUNTS[@]}"
# A lab's http://, an IPv6 Xen Orchestra, and a certificate checked against
# another name than the address (XO_TLS_SERVER_NAME): the shapes install.sh
# writes for each.
validate "XcpNgAgent / http:// in a lab" "${WORK_DIR}/XcpNgAgent.yaml" "${XCP_NG_AGENT_MOUNTS[@]}" \
  -e "XO_SCHEME=http" -e "XO_ADDRESS=xo.example.com:80"
validate "XcpNgAgent / an IPv6 address" "${WORK_DIR}/XcpNgAgent.yaml" "${XCP_NG_AGENT_MOUNTS[@]}" \
  -e "XO_ADDRESS=[fd00::5]:443"
validate "XcpNgAgent / XO_TLS_SERVER_NAME" "${WORK_DIR}/XcpNgAgent.yaml" "${XCP_NG_AGENT_MOUNTS[@]}" \
  -e "XO_ADDRESS=10.0.0.5:8443" -e "XO_TLS_SERVER_NAME=xo.example.com"
# It names its exporter otlp_http, not the otlphttp alias collector 0.165.0
# warns about on every start (and a later release refuses).
check_no_deprecated_alias "XcpNgAgent" "${WORK_DIR}/XcpNgAgent.yaml" "${XCP_NG_AGENT_MOUNTS[@]}"
# Values a person types, which the collector would read as YAML were they a
# ${env:...} on their own (XcpNgAgentConfigs.test.js): the config must load
# with each of them.
validate "XcpNgAgent / a secret and a name YAML reads as a list and a map" \
  "${WORK_DIR}/XcpNgAgent.yaml" "${XCP_NG_AGENT_MOUNTS[@]}" \
  -e "XO_OPENMETRICS_SECRET=[x] a: b {c}" -e "XO_NAME=XO: lab [2026]"

# The Database Agent ships one config per receiver; install.sh downloads the
# chosen one as otel-collector-config.yaml. Every one of them is validated.
DATABASE_AGENT_ENGINES=(postgresql mysql redis mongodb sqlserver oracledb elasticsearch memcached)

# The per-config shape of DATABASE_ENDPOINT: a URL for the elasticsearch
# receiver (its scheme picks TLS), host:port everywhere else.
database_agent_env() {
  case "$1" in
    elasticsearch) printf '%s\n' -e "DATABASE_ENDPOINT=https://db.example.com:9200" ;;
  esac
}

for engine in "${DATABASE_AGENT_ENGINES[@]}"; do
  cp "${REPO_ROOT}/agents/DatabaseAgent/configs/${engine}.yaml" "${WORK_DIR}/DatabaseAgent-${engine}.yaml"
  mapfile -t engine_env < <(database_agent_env "${engine}")
  validate "DatabaseAgent / ${engine}" "${WORK_DIR}/DatabaseAgent-${engine}.yaml" ${engine_env[@]+"${engine_env[@]}"}
done

# DATABASE_SYSTEM is stamped as db.system.name by the resource processor,
# which refuses to start on an empty value — so an agent whose .env lost it
# fails loudly at startup instead of reporting under no engine.
if docker run --rm "${ENV_ARGS[@]}" -e "DATABASE_SYSTEM=" "${STUB_MOUNTS[@]}" \
  -v "${WORK_DIR}":/validate:ro "${COLLECTOR_IMAGE}" \
  validate --config /validate/DatabaseAgent-postgresql.yaml >/dev/null 2>&1; then
  echo "    FAILED: DatabaseAgent / postgresql started with an empty DATABASE_SYSTEM"
  failures=$((failures + 1))
else
  echo "==> DatabaseAgent refuses an empty DATABASE_SYSTEM: ok"
fi

# The Kubernetes agent, both of its collector ConfigMaps, rendered from the
# chart the way a user installs it. `--set logs.mode=daemonset` is what turns on
# the filelog receiver that carries the severity chain; without it the operator
# graph is not in the rendered output at all and this would validate nothing.
# The cAdvisor scrape and hostmetrics are off by default (#12452) and turned on
# here, so the receivers a user turns on, and an older release keeps, are
# validated too.
echo "==> rendering kubernetes-agent chart"
helm template validate "${REPO_ROOT}/HelmChart/Public/kubernetes-agent" \
  --set clusterName=validate-only \
  --set oneuptime.url=https://oneuptime.example.com \
  --set oneuptime.apiKey=validate-only \
  --set logs.enabled=true \
  --set logs.mode=daemonset \
  --set cadvisor.enabled=true \
  --set hostMetrics.enabled=true \
  >"${WORK_DIR}/kubernetes-agent.rendered.yaml"

# js-yaml is a devDependency of this package, so the extraction runs with
# Tests/Ops as its working directory.
cd "${REPO_ROOT}/Tests/Ops"

node -e '
const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const [rendered, outDir] = process.argv.slice(1);
const docs = yaml.loadAll(fs.readFileSync(rendered, "utf8"));
let found = 0;

for (const doc of docs) {
  if (!doc || doc.kind !== "ConfigMap" || !doc.data) {
    continue;
  }

  for (const [key, value] of Object.entries(doc.data)) {
    // A collector config has a service with pipelines. The OBI config of the
    // eBPF DaemonSet (obi-config.yaml) is YAML too, and with log correlation
    // on it carries `- service:` selectors. It is not a collector config, and
    // `otelcol validate` would reject it. (No apostrophes in this script: it
    // is inside a single-quoted shell string.)
    if (
      !key.endsWith(".yaml") ||
      !String(value).includes("service:") ||
      !String(value).includes("pipelines:")
    ) {
      continue;
    }

    // Parsing before writing it out means a ConfigMap whose collector config is
    // not even YAML fails here, naming the ConfigMap, rather than inside the
    // collector.
    yaml.load(value);
    const name = `k8s-${doc.metadata.name}.yaml`;
    fs.writeFileSync(path.join(outDir, name), value);
    console.log(name);
    found++;
  }
}

if (found === 0) {
  throw new Error(`${rendered}: no collector ConfigMap found to validate`);
}
' "${WORK_DIR}/kubernetes-agent.rendered.yaml" "${WORK_DIR}" >"${WORK_DIR}/k8s-configs.txt"

# The cluster collector's metrics/restarts-increase pipeline (the restarts
# CrashLoopBackOff Detection sums) is in what is validated, its gauge made a
# sum in metric context: that is where the collector the chart pins has
# convert_gauge_to_sum. And so is the forward connector it hands the
# increases to the metrics pipeline through, for their workload names.
node -e '
const fs = require("fs");
const yaml = require("js-yaml");

const [config] = process.argv.slice(1);
const collector = yaml.load(fs.readFileSync(config, "utf8"));
const contexts = (collector.processors["transform/restarts-increase"] || { metric_statements: [] })
  .metric_statements.filter((group) => {
    return group.statements.some((statement) => {
      return statement.startsWith("convert_gauge_to_sum(");
    });
  })
  .map((group) => {
    return group.context;
  });
const pipeline = collector.service.pipelines["metrics/restarts-increase"];
if (!pipeline || contexts.join(",") !== "metric") {
  throw new Error(`${config}: no metrics/restarts-increase pipeline converting its gauge in metric context`);
}
if (
  !collector.connectors ||
  !("forward/restarts-increase" in collector.connectors) ||
  pipeline.exporters.join(",") !== "forward/restarts-increase" ||
  !collector.service.pipelines.metrics.receivers.includes("forward/restarts-increase")
) {
  throw new Error(`${config}: metrics/restarts-increase does not hand its increases to the metrics pipeline through forward/restarts-increase`);
}
' "${WORK_DIR}/k8s-validate-kubernetes-agent-deployment.yaml"

# And the metrics pipeline's transform/job-failures-increase (the Job
# failures Job Failures sums): a copy of k8s.job.failed_pods, its gauge made a
# sum in metric context, then cumulative_to_delta/job-failures-increase, both
# run by the metrics pipeline - so validating this config validates them.
node -e '
const fs = require("fs");
const yaml = require("js-yaml");

const [config] = process.argv.slice(1);
const collector = yaml.load(fs.readFileSync(config, "utf8"));
const transform = collector.processors["transform/job-failures-increase"] || { metric_statements: [] };
const contexts = transform.metric_statements.map((group) => {
  return `${group.context}:${group.statements.map((statement) => {
    return statement.substring(0, statement.indexOf("("));
  }).join("+")}`;
});
const processors = collector.service.pipelines.metrics.processors;
const at = processors.indexOf("transform/job-failures-increase");
if (
  contexts.join(",") !== "metric:copy_metric,metric:convert_gauge_to_sum" ||
  at < 0 ||
  processors[at + 1] !== "cumulative_to_delta/job-failures-increase"
) {
  throw new Error(`${config}: the metrics pipeline does not copy k8s.job.failed_pods and convert the copy in metric context (${contexts.join(", ")}; ${processors.join(", ")})`);
}
' "${WORK_DIR}/k8s-validate-kubernetes-agent-deployment.yaml"

while read -r name; do
  validate "kubernetes-agent / ${name}" "${WORK_DIR}/${name}"
  check_no_deprecated_alias "kubernetes-agent / ${name}" "${WORK_DIR}/${name}"
done <"${WORK_DIR}/k8s-configs.txt"

# The span filter ebpf.dropUnlinkedClientCalls adds to the traces pipeline is
# opt-in, so the render above does not have it. Validate the collector
# Deployment config with it on as well: its OTTL is then checked against this
# collector too, not only the one the chart ships
# (agent-trace-filter-behaviour.sh runs it there).
echo "==> rendering kubernetes-agent chart with ebpf.enabled=true, ebpf.dropUnlinkedClientCalls=true"
helm template validate "${REPO_ROOT}/HelmChart/Public/kubernetes-agent" \
  --set clusterName=validate-only \
  --set oneuptime.url=https://oneuptime.example.com \
  --set oneuptime.apiKey=validate-only \
  --set ebpf.enabled=true \
  --set ebpf.dropUnlinkedClientCalls=true \
  >"${WORK_DIR}/kubernetes-agent-client-calls.rendered.yaml"
node -e '
const fs = require("fs");
const yaml = require("js-yaml");

const [rendered, out] = process.argv.slice(1);
const configMap = yaml.loadAll(fs.readFileSync(rendered, "utf8")).find((doc) => {
  return doc && doc.kind === "ConfigMap" && doc.metadata.name === "validate-kubernetes-agent-deployment";
});
const config = configMap.data["otel-collector-config.yaml"];
if (!yaml.load(config).service.pipelines.traces.processors.includes("filter/ebpf-unlinked-client")) {
  throw new Error(`${rendered}: filter/ebpf-unlinked-client is not in the traces pipeline`);
}
fs.writeFileSync(out, config);
' "${WORK_DIR}/kubernetes-agent-client-calls.rendered.yaml" \
  "${WORK_DIR}/k8s-deployment-client-calls.yaml"
validate "kubernetes-agent / collector Deployment, ebpf.dropUnlinkedClientCalls=true" \
  "${WORK_DIR}/k8s-deployment-client-calls.yaml"

# OpenStack's services on a cluster that runs them, whose logs are read apart from the rest
# once a cloud is named: a router, a recombine with a long expr-lang condition and an add,
# none of which the renders above have. So the DaemonSet's operator graph is built with them.
echo "==> rendering kubernetes-agent chart with logs.openStack.cloudName"
helm template validate "${REPO_ROOT}/HelmChart/Public/kubernetes-agent" \
  --set clusterName=validate-only \
  --set oneuptime.url=https://oneuptime.example.com \
  --set oneuptime.apiKey=validate-only \
  --set logs.enabled=true \
  --set logs.mode=daemonset \
  --set logs.openStack.cloudName=validate-only \
  >"${WORK_DIR}/kubernetes-agent-openstack-logs.rendered.yaml"
node -e '
const fs = require("fs");
const yaml = require("js-yaml");

const [rendered, out] = process.argv.slice(1);
const configMap = yaml.loadAll(fs.readFileSync(rendered, "utf8")).find((doc) => {
  return doc && doc.kind === "ConfigMap" && doc.metadata.name === "validate-kubernetes-agent-daemonset";
});
const config = configMap.data["otel-collector-config.yaml"];
const operators = yaml.load(config).receivers.file_log.operators.map((operator) => {
  return operator.id;
});
for (const id of ["openstack-route", "openstack-recombine", "openstack-cloud-name"]) {
  if (!operators.includes(id)) {
    throw new Error(`${rendered}: the file_log receiver has no ${id}`);
  }
}
fs.writeFileSync(out, config);
' "${WORK_DIR}/kubernetes-agent-openstack-logs.rendered.yaml" \
  "${WORK_DIR}/k8s-daemonset-openstack-logs.yaml"
validate "kubernetes-agent / node collector DaemonSet, logs.openStack.cloudName" \
  "${WORK_DIR}/k8s-daemonset-openstack-logs.yaml"

# logs.extraOperators (issue #11225): collector operators of the user's own,
# which the chart renders into the DaemonSet's pod log receiver, after a line
# is put back together and its pod and stream are read and before the agent's
# severity chain, and checks at install time
# (templates/extra-log-operators-check.yaml). Held here, where the collector
# runs:
#
#   1. the chart's verdict on each of a table of operators, beside this
#      collector's own (Utils/extra-log-operators-agreement.js);
#   2. the agent's config with operators of every type the chart takes in it,
#      so each is built beside the agent's own (and on the collector
#      --reuse-values keeps, below, with the types that one has);
#   3. why the chart keeps the agent's ids, and move, the name the collector
#      gives the first of the agent's moves: in that config, one of the
#      user's operators named so is the duplicate the collector refuses;
#   4. what values.schema.json refuses, with the message of the Helm this
#      runs: before 3.18 Helm words it one way, from 3.18 another. The
#      extra-log-operators suite holds the message of the Helm helm-unittest
#      is built on, whole.
echo "==> logs.extraOperators: the chart's verdicts beside ${COLLECTOR_IMAGE}'s"
if node "${REPO_ROOT}/Tests/Ops/Utils/extra-log-operators-agreement.js" \
  "${REPO_ROOT}/HelmChart/Public/kubernetes-agent" \
  "${WORK_DIR}/extra-log-operators-agreement" \
  "${COLLECTOR_IMAGE}"; then
  echo "    ok"
else
  echo "    FAILED: logs.extraOperators: the chart's verdicts beside the collector's"
  failures=$((failures + 1))
fi

# extra_operators <set>...: the operator sets of Utils/ExtraLogOperatorExamples.js
# named, one after the other, as JSON.
extra_operators() {
  node -e '
const examples = require(process.argv[1]);
process.stdout.write(JSON.stringify(process.argv.slice(2).flatMap((name) => {
  return examples[name];
})));
' "${REPO_ROOT}/Tests/Ops/Utils/ExtraLogOperatorExamples.js" "$@"
}

# render_extra_operators <name> <operators JSON> [helm flags...]: the chart
# rendered with those operators, and the DaemonSet's collector config lifted
# to ${WORK_DIR}/<name>.yaml, once the operators are found as given, in their
# order, between the agent's last move and its severity router.
render_extra_operators() {
  local name="$1"
  local operators="$2"
  shift 2
  helm template validate "${REPO_ROOT}/HelmChart/Public/kubernetes-agent" \
    --set clusterName=validate-only \
    --set oneuptime.url=https://oneuptime.example.com \
    --set oneuptime.apiKey=validate-only \
    --set logs.enabled=true \
    --set logs.mode=daemonset \
    --set-json "logs.extraOperators=${operators}" \
    "$@" \
    >"${WORK_DIR}/${name}.rendered.yaml"
  node -e '
const fs = require("fs");
const yaml = require("js-yaml");

const [rendered, out, given] = process.argv.slice(1);
// Key order aside: the chart writes an operator with its keys sorted.
const canonical = (value) => {
  if (Array.isArray(value)) {
    return value.map(canonical);
  }
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.keys(value).sort().map((key) => {
      return [key, canonical(value[key])];
    }));
  }
  return value;
};
const wanted = JSON.parse(given);
const configMap = yaml.loadAll(fs.readFileSync(rendered, "utf8")).find((doc) => {
  return doc && doc.kind === "ConfigMap" && doc.metadata.name === "validate-kubernetes-agent-daemonset";
});
const config = configMap.data["otel-collector-config.yaml"];
const receivers = yaml.load(config).receivers;
const operators = (receivers.file_log || receivers.filelog).operators;
const router = operators.findIndex((operator) => {
  return operator.id === "severity-router";
});
const theirs = operators.slice(router - wanted.length, router);
const before = operators[router - wanted.length - 1];
if (JSON.stringify(canonical(theirs)) !== JSON.stringify(canonical(wanted))) {
  throw new Error(`${rendered}: the operators before severity-router are not the ones given:\n${JSON.stringify(theirs)}`);
}
if (!before || before.type !== "move" || before.to !== "resource[\"k8s.pod.uid\"]") {
  throw new Error(`${rendered}: the operators given do not come right after the agent moves the pod uid: ${JSON.stringify(before)}`);
}
fs.writeFileSync(out, config);
' "${WORK_DIR}/${name}.rendered.yaml" "${WORK_DIR}/${name}.yaml" "${operators}"
}

echo "==> rendering kubernetes-agent chart with logs.extraOperators of every type it takes"
render_extra_operators k8s-daemonset-extra-operators \
  "$(extra_operators ONE_OF_EACH DOCUMENTED_EXAMPLE)"
validate "kubernetes-agent / node collector DaemonSet, logs.extraOperators of every type the chart takes" \
  "${WORK_DIR}/k8s-daemonset-extra-operators.yaml"

# validate_refused <label> <config> <what the collector says>: the collector
# must refuse the config, saying so. An empty text to say fails (#11526): grep
# finds the empty string in any output, so the refusal was taken whatever it
# said.
validate_refused() {
  local label="$1"
  local config="$2"
  local says="$3"
  local output

  echo "==> ${label}"
  if [ -z "${says}" ]; then
    echo "    FAILED: ${label}: the text the collector must say is empty, which any text holds"
    failures=$((failures + 1))
    return
  fi
  chmod 0644 "${config}"
  if output="$(docker run --rm \
    "${ENV_ARGS[@]}" \
    "${STUB_MOUNTS[@]}" \
    -v "$(dirname "${config}")":/validate:ro \
    "${VALIDATE_IMAGE}" \
    validate --config "/validate/$(basename "${config}")" 2>&1)"; then
    echo "    FAILED: ${label}: the collector took it"
    failures=$((failures + 1))
  elif ! grep -qF -- "${says}" <<<"${output}"; then
    echo "    FAILED: ${label}: the collector refused it, but did not say: ${says}"
    printf '%s\n' "${output}" | tail -n 3 | sed 's/^/      /'
    failures=$((failures + 1))
  else
    echo "    ok, refused: ${says}"
  fi
}

# The documented example's first operator, renamed in the rendered config to
# what the chart refuses as an id: one of the agent's own, or move. Renamed
# move1, which the chart takes, the collector steps around it.
for id in move-stream severity-router severity-parser parse-klog-severity move; do
  sed "s/- id: inhouse-level\$/- id: ${id}/" \
    "${WORK_DIR}/k8s-daemonset-extra-operators.yaml" \
    >"${WORK_DIR}/k8s-daemonset-extra-operators-as-${id}.yaml"
  if ! grep -q -- "- id: ${id}\$" "${WORK_DIR}/k8s-daemonset-extra-operators-as-${id}.yaml"; then
    echo "    FAILED: no operator of the user's renamed ${id}"
    failures=$((failures + 1))
  fi
  validate_refused "kubernetes-agent / a user's operator named ${id}, as the chart refuses" \
    "${WORK_DIR}/k8s-daemonset-extra-operators-as-${id}.yaml" \
    "operator with id '${id}' already exists in pipeline"
done
sed "s/- id: inhouse-level\$/- id: move1/" \
  "${WORK_DIR}/k8s-daemonset-extra-operators.yaml" \
  >"${WORK_DIR}/k8s-daemonset-extra-operators-as-move1.yaml"
validate "kubernetes-agent / a user's operator named move1, as the chart takes" \
  "${WORK_DIR}/k8s-daemonset-extra-operators-as-move1.yaml"

# schema_refuses <label> <operators JSON> <pattern>: Helm refuses the value by
# values.schema.json, with a message that matches the pattern, which says
# where (Helm 3.18 on writes /logs/extraOperators/0/type, before it
# logs.extraOperators.0.type). An empty pattern fails, as validate_refused's
# empty text does.
schema_refuses() {
  local label="$1"
  local operators="$2"
  local pattern="$3"
  local output

  echo "==> logs.extraOperators: the schema refuses ${label}"
  if [ -z "${pattern}" ]; then
    echo "    FAILED: the pattern the schema's message must match is empty, which any message matches"
    failures=$((failures + 1))
    return
  fi
  if output="$(helm template validate "${REPO_ROOT}/HelmChart/Public/kubernetes-agent" \
    --set clusterName=validate-only \
    --set oneuptime.url=https://oneuptime.example.com \
    --set oneuptime.apiKey=validate-only \
    --set-json "logs.extraOperators=${operators}" 2>&1 >/dev/null)"; then
    echo "    FAILED: Helm took it"
    failures=$((failures + 1))
  elif ! grep -q "don't meet the specifications of the schema" <<<"${output}"; then
    echo "    FAILED: refused, but not by the schema:"
    printf '%s\n' "${output}" | sed 's/^/      /'
    failures=$((failures + 1))
  elif ! grep -Eq -- "${pattern}" <<<"${output}"; then
    echo "    FAILED: the schema's message does not match ${pattern}:"
    printf '%s\n' "${output}" | sed 's/^/      /'
    failures=$((failures + 1))
  else
    echo "    ok"
  fi
}
schema_refuses "a value that is not a list" '"inhouse"' "logs[./]extraOperators('|:).*array"
schema_refuses "an item that is not a map" '["regex_parser"]' "logs[./]extraOperators[./]0('|:).*object"
schema_refuses "an operator with no type" '[{"id":"inhouse"}]' "logs[./]extraOperators[./]0('|:).*type"
schema_refuses "a type the collector has no operator for" '[{"type":"regex_parse"}]' "logs[./]extraOperators[./]0[./]type('|:).*one of"
schema_refuses "an input operator" '[{"type":"file_input"}]' "logs[./]extraOperators[./]0[./]type('|:).*one of"
schema_refuses "an output operator" '[{"type":"stdout"}]' "logs[./]extraOperators[./]0[./]type('|:).*one of"
schema_refuses "an id that is not a string" '[{"type":"noop","id":7}]' "logs[./]extraOperators[./]0[./]id('|:).*string"
schema_refuses "an empty id" '[{"type":"noop","id":""}]' "logs[./]extraOperators[./]0[./]id('|:)"

# The OpenShift presets run the collector's openshift resource detector right
# after the resource processor in both collectors' pipelines
# (kubernetes-agent.openshiftDetector), which the renders above leave out. A
# key the detector does not know would stop the agent on every OpenShift
# cluster, so both configs are validated with it too. The detector reads the
# API address from KUBERNETES_SERVICE_HOST/PORT and the service account's
# token and CA, which ENV_ARGS and STUB_MOUNTS give it.
#
# Takes a short name for its files, the render's label, and its --set flags.
validate_openshift_render() {
  local name="$1"
  local label="$2"
  shift 2

  echo "==> rendering kubernetes-agent chart with ${label}"
  helm template validate "${REPO_ROOT}/HelmChart/Public/kubernetes-agent" \
    --set clusterName=validate-only \
    --set oneuptime.url=https://oneuptime.example.com \
    --set oneuptime.apiKey=validate-only \
    "$@" \
    >"${WORK_DIR}/kubernetes-agent-${name}.rendered.yaml"
  node -e '
const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const [rendered, outDir, renderName] = process.argv.slice(1);
const docs = yaml.loadAll(fs.readFileSync(rendered, "utf8"));
for (const component of ["deployment", "daemonset"]) {
  const configMap = docs.find((doc) => {
    return doc && doc.kind === "ConfigMap" && doc.metadata.name === `validate-kubernetes-agent-${component}`;
  });
  const config = configMap.data["otel-collector-config.yaml"];
  const collector = yaml.load(config);
  if (!collector.processors["resource_detection/openshift"]) {
    throw new Error(`${rendered}: the ${component} config defines no resource_detection/openshift`);
  }
  for (const [name, pipeline] of Object.entries(collector.service.pipelines)) {
    const at = pipeline.processors.indexOf("resource");
    if (at >= 0 && pipeline.processors[at + 1] !== "resource_detection/openshift") {
      throw new Error(`${rendered}: the ${component} pipeline ${name} does not run resource_detection/openshift after resource`);
    }
  }
  fs.writeFileSync(path.join(outDir, `k8s-${component}-${renderName}.yaml`), config);
}
' "${WORK_DIR}/kubernetes-agent-${name}.rendered.yaml" "${WORK_DIR}" "${name}"
  validate "kubernetes-agent / collector Deployment, ${label}" \
    "${WORK_DIR}/k8s-deployment-${name}.yaml"
  validate "kubernetes-agent / node collector DaemonSet, ${label}" \
    "${WORK_DIR}/k8s-daemonset-${name}.yaml"
  # The openshift detector is the one renamed component only these renders have.
  check_no_deprecated_alias "kubernetes-agent / collector Deployment, ${label}" \
    "${WORK_DIR}/k8s-deployment-${name}.yaml"
  check_no_deprecated_alias "kubernetes-agent / node collector DaemonSet, ${label}" \
    "${WORK_DIR}/k8s-daemonset-${name}.yaml"
}

validate_openshift_render openshift "preset=openshift" \
  --set preset=openshift

# openshift-restricted leaves the node collector the kubelet's metrics and no
# logs pipeline, and adds the log tailer, a shape no render above has.
validate_openshift_render openshift-restricted "preset=openshift-restricted" \
  --set preset=openshift-restricted

# With controlPlane.enabled, the OpenShift presets scrape the scheduler, the
# controller manager and etcd through service discovery, in jobs no other render
# has. This one has every key those jobs can write: etcd's client certificate,
# and the service CA and server name of a job that checks certificates.
validate_openshift_render openshift-control-plane "preset=openshift, controlPlane.enabled=true" \
  --set preset=openshift \
  --set controlPlane.enabled=true \
  --set controlPlane.etcd.clientCertSecret=etcd-client-cert \
  --set controlPlane.scheduler.insecureSkipVerify=false \
  --set controlPlane.controllerManager.insecureSkipVerify=false
node -e '
const fs = require("fs");
const yaml = require("js-yaml");

const [config] = process.argv.slice(1);
const collector = yaml.load(fs.readFileSync(config, "utf8"));
const jobs = collector.receivers.prometheus.config.scrape_configs;
for (const [job, namespace] of [
  ["etcd", "openshift-etcd"],
  ["kube-scheduler", "openshift-kube-scheduler"],
  ["kube-controller-manager", "openshift-kube-controller-manager"],
]) {
  const found = jobs.find((candidate) => {
    return candidate.job_name === job;
  });
  const sd = found && (found.kubernetes_sd_configs || [])[0];
  if (!sd || sd.role !== "endpointslice" || sd.namespaces.names.join(",") !== namespace) {
    throw new Error(`${config}: no ${job} job finds its targets in the EndpointSlices of ${namespace}`);
  }
}
' "${WORK_DIR}/k8s-deployment-openshift-control-plane.yaml"

# The collector a `helm upgrade --reuse-values` keeps. That upgrade renders the
# new chart with the previous release's values, image.tag included, so a
# release from before 0.161.0 runs this chart's configs on 0.96.0 (NOTES.txt
# warns about it, templates/_stale-defaults.tpl). A key 0.96.0 does not know
# would stop its agent, so both configs are validated there too, rendered for
# that tag (the chart writes the few newer keys, and the renamed components'
# new types, only for a collector that has them: kubernetes-agent.collectorAtLeast
# and kubernetes-agent.componentType). 0.96.0's k8sobjects receiver asks
# the API server for its resources while `validate` builds it, which nothing
# here can answer, so the Deployment config goes without that receiver (and
# the events pipeline it alone feeds); the chart writes it the same for every
# collector.
# Such a release also keeps the older chart's cAdvisor scrape and hostmetrics,
# which this chart turns off by default (#12452).
echo "==> rendering kubernetes-agent chart for ${REUSE_VALUES_COLLECTOR_IMAGE}"
helm template validate "${REPO_ROOT}/HelmChart/Public/kubernetes-agent" \
  --set clusterName=validate-only \
  --set oneuptime.url=https://oneuptime.example.com \
  --set oneuptime.apiKey=validate-only \
  --set logs.enabled=true \
  --set logs.mode=daemonset \
  --set cadvisor.enabled=true \
  --set hostMetrics.enabled=true \
  --set image.tag="${REUSE_VALUES_COLLECTOR_IMAGE##*:}" \
  >"${WORK_DIR}/kubernetes-agent-reuse-values.rendered.yaml"
node -e '
const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const [rendered, outDir] = process.argv.slice(1);
const docs = yaml.loadAll(fs.readFileSync(rendered, "utf8"));
for (const role of ["deployment", "daemonset"]) {
  const configMap = docs.find((doc) => {
    return doc && doc.kind === "ConfigMap" && doc.metadata.name === `validate-kubernetes-agent-${role}`;
  });
  if (!configMap) {
    throw new Error(`${rendered}: no ${role} collector ConfigMap`);
  }
  const config = yaml.load(configMap.data["otel-collector-config.yaml"]);
  if (role === "deployment") {
    // Before 0.108.0 convert_gauge_to_sum is a datapoint function, so the
    // restarts pipeline converts its gauge there on this collector.
    const transform = config.processors["transform/restarts-increase"];
    if (
      !config.service.pipelines["metrics/restarts-increase"] ||
      !transform ||
      !transform.metric_statements.some((group) => {
        return group.context === "datapoint";
      })
    ) {
      throw new Error(`${rendered}: no metrics/restarts-increase pipeline converting its gauge in datapoint context`);
    }
    // And hands the increases to the metrics pipeline through the forward
    // connector, which this collector has too.
    if (
      !config.connectors ||
      !("forward/restarts-increase" in config.connectors) ||
      config.service.pipelines["metrics/restarts-increase"].exporters.join(",") !== "forward/restarts-increase" ||
      !config.service.pipelines.metrics.receivers.includes("forward/restarts-increase")
    ) {
      throw new Error(`${rendered}: metrics/restarts-increase does not hand its increases to the metrics pipeline through forward/restarts-increase`);
    }
    // And the Job failures copy, its gauge made a sum there too.
    const jobFailures = config.processors["transform/job-failures-increase"];
    if (
      !jobFailures ||
      !config.service.pipelines.metrics.processors.includes("transform/job-failures-increase") ||
      jobFailures.metric_statements.map((group) => {
        return group.context;
      }).join(",") !== "metric,datapoint"
    ) {
      throw new Error(`${rendered}: the metrics pipeline does not copy k8s.job.failed_pods and convert the copy in datapoint context`);
    }
    if (!config.receivers.k8sobjects) {
      throw new Error(`${rendered}: the Deployment config has no k8sobjects receiver to set aside`);
    }
    delete config.receivers.k8sobjects;
    for (const [name, pipeline] of Object.entries(config.service.pipelines)) {
      pipeline.receivers = pipeline.receivers.filter((receiver) => {
        return receiver !== "k8sobjects";
      });
      if (pipeline.receivers.length === 0) {
        delete config.service.pipelines[name];
      }
    }
  }
  fs.writeFileSync(path.join(outDir, `k8s-reuse-values-${role}.yaml`), yaml.dump(config));
}
' "${WORK_DIR}/kubernetes-agent-reuse-values.rendered.yaml" "${WORK_DIR}"
VALIDATE_IMAGE="${REUSE_VALUES_COLLECTOR_IMAGE}"
validate "kubernetes-agent / collector DaemonSet on ${REUSE_VALUES_COLLECTOR_IMAGE}" \
  "${WORK_DIR}/k8s-reuse-values-daemonset.yaml"
# And with logs.extraOperators of every type this collector has, which the
# chart takes for that image.tag (it refuses the newer ones there).
render_extra_operators k8s-reuse-values-daemonset-extra-operators \
  "$(extra_operators ONE_OF_EACH_ON_0_96_0 DOCUMENTED_EXAMPLE)" \
  --set image.tag="${REUSE_VALUES_COLLECTOR_IMAGE##*:}"
validate "kubernetes-agent / collector DaemonSet on ${REUSE_VALUES_COLLECTOR_IMAGE}, logs.extraOperators of every type it has" \
  "${WORK_DIR}/k8s-reuse-values-daemonset-extra-operators.yaml"
validate "kubernetes-agent / collector Deployment on ${REUSE_VALUES_COLLECTOR_IMAGE}, without k8sobjects" \
  "${WORK_DIR}/k8s-reuse-values-deployment.yaml"
VALIDATE_IMAGE="${COLLECTOR_IMAGE}"

# The VMware config lists the receiver's optional metrics in a comment and
# tells users to enable any of them "the same way", and OneUptime's VMware
# metric catalog asks for three of them (vcenter.host.memory.active /
# .ballooned / .granted). A metric the pinned collector does not know is a
# config that refuses to start ("'metrics' has invalid keys"), which is what
# those three were on 0.154.0. So validate the config once more with every
# listed metric switched on.
node -e '
const fs = require("fs");
const yaml = require("js-yaml");

const [source, out] = process.argv.slice(1);
const text = fs.readFileSync(source, "utf8");
const listed = [...text.matchAll(/^\s*#\s+(vcenter\.[a-z0-9_.]+)\s/gm)].map(
  (match) => match[1],
);
if (listed.length === 0) {
  throw new Error(`${source}: found no optional vcenter metrics to enable`);
}
const config = yaml.load(text);
for (const metric of listed) {
  config.receivers.vcenter.metrics[metric] = { enabled: true };
}
fs.writeFileSync(out, yaml.dump(config));
console.log(listed.join(" "));
' "${REPO_ROOT}/agents/VMwareAgent/otel-collector-config.yaml" \
  "${WORK_DIR}/VMwareAgent-all-metrics.yaml"
validate "VMwareAgent, every optional metric its config lists enabled" \
  "${WORK_DIR}/VMwareAgent-all-metrics.yaml"

# Each Storage Array Agent config of STORAGE_ARRAY_AGENT_SYSLOG_CONFIGS ships
# the syslog option commented out — a `syslog/tcp` / `syslog/udp` receiver
# pair and a `logs` pipeline — and tells users to uncomment it. Do exactly that (drop the `# ` each of those lines
# carries) and validate every config once more, so the option a user turns
# on is a config that starts. The YAML is checked to really carry both
# receivers and the pipeline, so an uncomment that matched nothing fails
# here instead of validating the config as shipped a second time.
for config in "${STORAGE_ARRAY_AGENT_SYSLOG_CONFIGS[@]}"; do
  node -e '
const fs = require("fs");
const yaml = require("js-yaml");

const [source, out] = process.argv.slice(1);
const lines = [];
let prefix = null;
for (const line of fs.readFileSync(source, "utf8").split("\n")) {
  const header = line.match(/^( *)# (syslog\/(?:tcp|udp)|logs):$/);
  if (header) {
    prefix = header[1];
    lines.push(prefix + line.slice(prefix.length + 2));
    continue;
  }
  if (prefix !== null && line.startsWith(prefix + "#   ")) {
    lines.push(prefix + line.slice(prefix.length + 2));
    continue;
  }
  prefix = null;
  lines.push(line);
}
const text = lines.join("\n");
const config = yaml.load(text);
const logs = config.service.pipelines.logs;
if (
  !config.receivers["syslog/tcp"] ||
  !config.receivers["syslog/udp"] ||
  !logs ||
  logs.receivers.join(",") !== "syslog/tcp,syslog/udp"
) {
  throw new Error(`${source}: uncommenting found no syslog receivers / logs pipeline`);
}
fs.writeFileSync(out, text);
' "${REPO_ROOT}/agents/StorageArrayAgent/${config}" \
    "${WORK_DIR}/StorageArrayAgent-syslog-${config}"
  validate "StorageArrayAgent / ${config}, with the syslog receivers uncommented" \
    "${WORK_DIR}/StorageArrayAgent-syslog-${config}"
done

# Each Database Agent config lists its receiver's other optional metrics in a
# comment and tells users to enable any of them "the same way". A metric the
# pinned collector does not know is a config that refuses to start, so
# validate every config once more with every listed metric switched on.
# Memcached's receiver has no optional metric, so its config lists none.
DATABASE_AGENT_ENGINES_WITHOUT_OPTIONAL_METRICS=" memcached "
for engine in "${DATABASE_AGENT_ENGINES[@]}"; do
  case "${DATABASE_AGENT_ENGINES_WITHOUT_OPTIONAL_METRICS}" in
    *" ${engine} "*) continue ;;
  esac
  node -e '
const fs = require("fs");
const yaml = require("js-yaml");

const [source, out, engine] = process.argv.slice(1);
const text = fs.readFileSync(source, "utf8");
const pattern = new RegExp(`^\\s*#\\s+(${engine}\\.[a-z0-9_.]+)\\s`, "gm");
const listed = [...text.matchAll(pattern)].map((match) => match[1]);
if (listed.length === 0) {
  throw new Error(`${source}: found no optional ${engine} metrics to enable`);
}
const config = yaml.load(text);
config.receivers[engine].metrics = config.receivers[engine].metrics || {};
for (const metric of listed) {
  config.receivers[engine].metrics[metric] = { enabled: true };
}
fs.writeFileSync(out, yaml.dump(config));
console.log(listed.join(" "));
' "${REPO_ROOT}/agents/DatabaseAgent/configs/${engine}.yaml" \
    "${WORK_DIR}/DatabaseAgent-${engine}-all-metrics.yaml" "${engine}"
  mapfile -t engine_env < <(database_agent_env "${engine}")
  validate "DatabaseAgent / ${engine}, every optional metric its config lists enabled" \
    "${WORK_DIR}/DatabaseAgent-${engine}-all-metrics.yaml" ${engine_env[@]+"${engine_env[@]}"}
done

if [ "${failures}" -ne 0 ]; then
  echo
  echo "${failures} collector config(s) failed validation"
  exit 1
fi

echo
echo "all collector configs validated against ${COLLECTOR_IMAGE}, and the Kubernetes agent's against ${REUSE_VALUES_COLLECTOR_IMAGE} too"
