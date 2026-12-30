# ADR-003: Unified Rust Agent (`oneuptime-agent`) vs. Retained OTel-Collector Wrapper Scope

- **Status:** Partially Superseded (`host`, `host-ai`, `resource-ai`, `k8s-logs`, `k8s-cost`, and `k8s-ai` ship in `oneuptime-agent`; Docker, Podman, Docker Swarm, and Proxmox remain OpenTelemetry Collector wrappers under `agents/`)
- **Date:** 2026-12-11 (amended 2026-12-28)
- **Tracking:** `#13708` (Parent: `#13707`, Master Epic: `#13706`), `#21828`

## Implementation Update (What Actually Shipped)

- **`oneuptime-agent` (`rust/bins/oneuptime-agent`, `rust/crates/ou-agent`) ships and is installed for:**
  - `host` (replaces Go `InfrastructureAgent`)
  - `host-ai` (replaces `HostAIAgent`)
  - `resource-ai` (replaces `ResourceAIAgent`)
  - `k8s-logs`, `k8s-cost`, `k8s-ai` (replace the Node.js Kubernetes DaemonSet agents)
- **Retained as OpenTelemetry Collector wrappers under `agents/`:**
  - `DockerAgent`, `PodmanAgent`, `DockerSwarmAgent`, and `ProxmoxAgent` continue to ship as curated OpenTelemetry Collector configs alongside `VMwareAgent`, `CephAgent`, `StorageArrayAgent`, `DatabaseAgent`, and `OpenStackAgent`. No installer, Helm chart, or documentation page starts `--collector=docker|podman|docker-swarm|proxmox` in `oneuptime-agent`.
- **`agents/AndroidAgent`** remains native Kotlin/Android unchanged.

The original decision record follows below.

## Context

OneUptime currently maintains a fragmented fleet under `agents/`:

- 1 Go binary (`InfrastructureAgent`)
- 4 Node.js Kubernetes / AI DaemonSet agents (`KubernetesLogTailer`, `KubernetesCostAgent`, `KubernetesAIAgent`, `ResourceAIAgent`) consuming ~200+ MB RAM each per node
- 10 wrapper agents (`DockerAgent`, `PodmanAgent`, `DockerSwarmAgent`, `ProxmoxAgent`, `HostAIAgent`, `VMwareAgent`, `CephAgent`, `StorageArrayAgent`, `DatabaseAgent`, `OpenStackAgent`) largely packaging OpenTelemetry Collector configs and vendor exporters
- 1 Android SDK (`agents/AndroidAgent`, explicitly unchanged)

Rewriting every niche vendor protocol (VMware vCenter SOAP/vSphere, Ceph RADOS/mgr, NetApp/Pure/Dell StorageArray vendor MIBs/REST, 15+ database internal stat collectors, OpenStack Keystone/Nova/Cinder/Neutron) from scratch would create high maintenance risk with little footprint benefit, whereas unifying host, container, Kubernetes, and AI daemon agents into a single static Rust binary delivers an immediate 80–90% DaemonSet memory reduction.

## Decision

1. **Unify core host, container, Kubernetes, and AI daemons into one static Rust binary (`oneuptime-agent`, ~20 MB, ~15–30 MB RSS)** with modular `--collector=...` feature flags:
   - Replaces Go `InfrastructureAgent` (host CPU/memory/disk/network/process + eBPF metrics).
   - Replaces all 4 Node.js K8s/AI daemons (`KubernetesLogTailer`, `KubernetesCostAgent`, `KubernetesAIAgent`, `ResourceAIAgent`).
   - Implements native lightweight Rust collectors for:
     - `DockerAgent` (Docker Engine socket API)
     - `PodmanAgent` (Podman libpod socket API)
     - `DockerSwarmAgent` (Swarm manager/node API)
     - `ProxmoxAgent` (Proxmox VE REST API)
     - `HostAIAgent` (host diagnostics & tool runner)
2. **Retain upstream OpenTelemetry Collector configurations & vendor exporters** (managed and rendered by OneUptime's Helm/install tooling and verified by render/checksum guards) for the 5 vendor-heavy protocol agents:
   - `VMwareAgent`
   - `CephAgent`
   - `StorageArrayAgent`
   - `DatabaseAgent`
   - `OpenStackAgent`
3. **Keep `agents/AndroidAgent` unchanged** (native Kotlin/Android SDK).

## Consequences

### Positive

- Cuts Kubernetes DaemonSet memory footprint by 80–90% (~15–30 MB vs. ~200+ MB per Node daemon) and consolidates release/signing pipelines into one static multi-arch binary (`amd64`/`arm64`).
- Avoids reimplementing fragile proprietary vendor protocols already battle-tested in upstream OpenTelemetry Collector contrib receivers and vendor exporters.
- Ships independently in Phase 2 against the existing backend before server cutover.

### Trade-Offs

- Two packaging patterns remain for edge collection: `oneuptime-agent` (core host/K8s/container/AI) and curated OTel-Collector configs (heavy enterprise hardware/hypervisor/DB fleets).
- Re-evaluating a retained vendor agent for native Rust porting remains possible per collector if upstream OTel-Collector maintenance or memory cost becomes an issue.

## Rollback & Escape Hatch

- **Per-Collector Rollback:** Each collector in `oneuptime-agent` speaks standard OTLP HTTP/gRPC and OneUptime's existing agent APIs. Customers or Helm charts can roll back any single DaemonSet (for example, `KubernetesLogTailer` or `InfrastructureAgent`) to the legacy image independently without affecting the server or other collectors.
- **OTel-Collector Fallback:** Because the retained 5 vendor agents continue using standard OTel-Collector pipelines emitting OTLP, any custom host/container environment can also fall back to standard OTel-Collector receivers at any time.
