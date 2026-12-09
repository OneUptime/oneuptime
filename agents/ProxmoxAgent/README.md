# OneUptime Proxmox Agent

Monitor Proxmox VE clusters — nodes, QEMU VMs, LXC containers, storage, and HA state — with OneUptime using a pre-configured OpenTelemetry Collector.

The agent is config-only: a stock `otel/opentelemetry-collector-contrib` container with a tuned config that scrapes [prometheus-pve-exporter](https://github.com/prometheus-pve/prometheus-pve-exporter), stamps the data with your cluster identity, and ships it to OneUptime over OTLP. The compose file optionally runs the exporter for you, so a full install is one `.env` file and one `docker compose up`. It also runs the [OneUptime AI agent](#oneuptime-ai-agent), which lets OneUptime AI read the cluster through the Proxmox VE API while it investigates an incident — read-only unless you allow fixes.

## Prerequisites

- Docker Engine 20.10+ with the Docker Compose v2 plugin, on any machine that can reach your Proxmox VE API (port 8006)
- A Proxmox VE API token with the **PVEAuditor** role (read-only) — create one under *Datacenter → Permissions → API Tokens*
- A **OneUptime ingestion key** — create one from *Project Settings → Telemetry & APM → Ingestion Keys*

### Creating the Proxmox API token

**Fastest path — run this on any PVE node** (shell as root):

```bash
pveum user add monitoring@pam
pveum acl modify / --roles PVEAuditor --users monitoring@pam
pveum user token add monitoring@pam oneuptime --privsep 1
pveum acl modify / --roles PVEAuditor --tokens 'monitoring@pam!oneuptime'
```

(The first command only fails, harmlessly, if `monitoring@pam` already exists — API tokens carry their own secret, so the user needs no password or system account.)

The role goes on the user as well as the token because a privilege-separated token only gets the permissions its user also has. The ACL must sit at the root path `/` because **PVEAuditor** needs read access to every node, guest, and storage object the exporter walks — granting it on a narrower path hides the rest of the cluster and produces `401`/`403 Permission check failed (/, Sys.Audit)` errors. `pveum user token add` prints the token secret once; in your `.env` that becomes `PVE_API_TOKEN_ID=monitoring@pam!oneuptime` and `PVE_API_TOKEN_SECRET=<the printed secret>`.

**Or via the Proxmox web UI:**

1. In the Proxmox web UI go to *Datacenter → Permissions → API Tokens* and click **Add**.
2. Pick (or create) a user, give the token an ID like `oneuptime`, and leave **Privilege Separation** checked.
3. Copy the token id (`user@realm!tokenname`) and the secret — the secret is shown only once.
4. Under *Datacenter → Permissions* add the **PVEAuditor** role on path `/` twice: once as an **API Token Permission** for the token, once as a **User Permission** for its user. A privilege-separated token only gets the permissions its user also has, so both need the role.

### Where to run the agent

The agent queries the PVE API over the network, so it does not have to live on a cluster node — and ideally it should not: run it on a machine that survives a node failure (a small monitoring VM on separate hardware, a management host, or a VM that Proxmox HA restarts on another node). It reads the cluster from `PVE_HOST` and, when that node goes down, from the next node in `PVE_NODES`, so it needs no VIP (see [When a node goes down](#when-a-node-goes-down)). `PVE_NODES` lists each node at its own address, never a VIP (see [Every node, not just one](#every-node-not-just-one)). (The one exception is the optional journald logs pipeline, which must run on a PVE node — see [Shipping Proxmox service logs](#shipping-proxmox-service-logs-optional).)

## Quick Start — Install Script

```bash
curl -fsSL https://oneuptime.com/install/proxmox-agent -o install.sh
bash install.sh
```

Every OneUptime serves this script and the agent's files for its own release, at `<your OneUptime URL>/install/proxmox-agent`: on a self-hosted OneUptime, use its URL in place of `https://oneuptime.com` in the commands here. The first line saves the script as `install.sh`, so you can read it before you run it.

The script prompts for your OneUptime URL, telemetry ingestion key, cluster name, and Proxmox API details — including every node's address, which it offers from the cluster's own node list when it has the API token — installs to `/opt/oneuptime-proxmox-agent`, writes a `0600` `.env` file, and starts the agent with Docker Compose. Values are quoted for Docker Compose as they are written, and re-running the script reuses everything in an existing `.env` instead of prompting again, which is how you [upgrade](#upgrading).

## Quick Start — Docker Compose

Download `docker-compose.yml` and `otel-collector-config.yaml` from your OneUptime into a folder:

```bash
curl -fsSLO https://oneuptime.com/install/proxmox-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/proxmox-agent/otel-collector-config.yaml
```

Then create a `.env` file next to them:

```bash
ONEUPTIME_URL=https://oneuptime.com
ONEUPTIME_INGESTION_KEY=your-telemetry-ingestion-key
PROXMOX_CLUSTER_NAME=my-proxmox-cluster
PVE_HOST=192.168.1.10
PVE_NODES=[192.168.1.10,192.168.1.11,192.168.1.12]
PVE_API_TOKEN_ID=oneuptime@pve!exporter
PVE_API_TOKEN_SECRET=your-token-secret
COMPOSE_PROFILES=pve-exporter
```

Then start the agent (the `pve-exporter` profile also starts the bundled exporter):

```bash
docker compose up -d
```

The cluster will appear automatically in the **Proxmox** section of OneUptime.

### Already running pve-exporter?

Skip the bundled exporter: drop `COMPOSE_PROFILES`, `PVE_API_TOKEN_ID`, and `PVE_API_TOKEN_SECRET` from the `.env` file and point the agent at your exporter instead:

```bash
PVE_EXPORTER_URL=your-exporter-host:9221
```

## Environment Variables

| Variable | Required | Description |
|----------|----------|-------------|
| `ONEUPTIME_URL` | Yes | Your OneUptime instance URL |
| `ONEUPTIME_INGESTION_KEY` | Yes | Ingestion key (*Project Settings → Telemetry & APM → Ingestion Keys*) (legacy alias `ONEUPTIME_TELEMETRY_INGESTION_KEY` is also accepted) |
| `PROXMOX_CLUSTER_NAME` | Yes | Cluster identifier shown in OneUptime. Stamped on every metric as the `proxmox.cluster.name` resource attribute. Keep it stable — changing it registers a new cluster (default: `proxmox-cluster`) |
| `PVE_HOST` | Yes | The node whose Proxmox VE API the exporter reads the cluster from and the AI agent queries, e.g. `192.168.1.10`. While its API does not answer, both use the next node in `PVE_NODES` that does (see [When a node goes down](#when-a-node-goes-down)) |
| `PVE_NODES` | On a cluster | Every node's own API address, comma-separated in square brackets, e.g. `[192.168.1.10,192.168.1.11,192.168.1.12]`: the exporter reads start-on-boot, replication and the subscription from each node in turn, and the agent reads the cluster from the next of them when `PVE_HOST` goes down. Defaults to `PVE_HOST` alone, which is enough for a single node (see [Every node, not just one](#every-node-not-just-one)) |
| `PVE_PORT` | No | Proxmox VE API port the AI agent uses when `PVE_HOST` names none (default: `8006`) |
| `PVE_EXPORTER_URL` | No | Address (`host:port`, no scheme) of prometheus-pve-exporter. Defaults to the bundled exporter (`pve-exporter:9221`) |
| `PVE_API_TOKEN_ID` | Bundled exporter and AI agent | Full Proxmox API token id, e.g. `oneuptime@pve!exporter` (PVEAuditor, read-only) |
| `PVE_API_TOKEN_SECRET` | Bundled exporter and AI agent | Proxmox API token secret |
| `PVE_VERIFY_SSL` | No | Verify the Proxmox API TLS certificate (default: `false` — PVE ships self-signed certificates) |
| `PVE_CA_FILE` | No | AI agent: a CA certificate (the cluster's `/etc/pve/pve-root-ca.pem`, mounted into the container) to verify the API's certificate against; setting it turns verification on |
| `ONEUPTIME_AI_ALLOW_WRITES` | No | `true` lets the AI agent apply fixes; anything else keeps it read-only (default: `false`) |
| `ONEUPTIME_AI_PVE_API_TOKEN_ID` / `ONEUPTIME_AI_PVE_API_TOKEN_SECRET` | For fixes | A token of the AI agent's own, used instead of `PVE_API_TOKEN_ID` when set — see [The API token](#the-api-token-is-the-hard-limit) |
| `ONEUPTIME_AI_WRITE_TARGETS` | No | Comma-separated globs of the guests (VMIDs, e.g. `101,2*`) and node services (`pve1/pveproxy`, `*/pveproxy`) fixes may touch (default: all) |
| `ONEUPTIME_AI_PROTECTED_TARGETS` | No | Comma-separated globs of guests and node services OneUptime AI must never change — at least the VMID of the VM the agent runs in, if it runs on this cluster |
| `COMPOSE_PROFILES` | No | Set to `pve-exporter` to start the bundled exporter container |
| `PROXMOX_AGENT_CONTAINER_NAME` | No | The collector's container name (default: `oneuptime-proxmox-agent`). A second cluster's agent on the same machine needs names of its own ([Monitoring several clusters](#monitoring-several-clusters)): `install.sh` names a new agent's containers after its directory unless you set them, and keeps them on every re-run |
| `PROXMOX_PVE_API_FAILOVER_CONTAINER_NAME` | No | The API failover sidecar's container name (default: `oneuptime-pve-api-failover`; beside the collector's for a second agent, e.g. `oneuptime-pve-api-failover-cluster2`) |
| `PROXMOX_PVE_EXPORTER_CONTAINER_NAME` | No | The bundled exporter's container name (default: `oneuptime-pve-exporter`; beside the collector's for a second agent, e.g. `oneuptime-pve-exporter-cluster2`) |
| `PROXMOX_AI_AGENT_CONTAINER_NAME` | No | The AI agent's container name (default: `oneuptime-proxmox-ai-agent`; beside the collector's for a second agent, e.g. `oneuptime-proxmox-ai-agent-cluster2`) |

## OneUptime AI agent

The compose file also runs `oneuptime-proxmox-ai-agent` (the [`oneuptime/resource-ai-agent`](../ResourceAIAgent/README.md) image). It lets OneUptime AI look at this cluster while it investigates an incident or alert on it and, only if you allow it, apply a fix. It registers as the cluster named `PROXMOX_CLUSTER_NAME` — the name the collector stamps on your metrics — and shows up on the cluster's **AI → AI agent** page in OneUptime, where you also choose whether fixes need a person's approval.

There is no `pvesh` binary in it. OneUptime AI writes commands in `pvesh` grammar (`pvesh get /cluster/status`, `pvesh create /nodes/pve1/qemu/101/status/start`); the agent checks each one against the same command policy OneUptime already applied, turns it into exactly one call to the Proxmox VE API (`https://PVE_HOST:8006/api2/json/...`) with its own API token, and sends the answer back with secrets (cloud-init passwords, storage keys) redacted. OneUptime never sends it a credential, and it never uses the proxy it reaches OneUptime through to reach Proxmox.

**What it reads** — always read-only: cluster status, resources, HA state, tasks and the cluster log; each node's status, services, storage, disks, network and replication; each guest's status, config (secrets redacted), pending changes, snapshots and usage; QEMU guest-agent information. It never reads anything under `/access` (users, tokens, ACLs), never opens a console, the QEMU monitor or guest-agent exec and file calls, and never runs `pvesh set` or `pvesh delete`.

**What it may fix** — only with `ONEUPTIME_AI_ALLOW_WRITES=true` and AI remediation turned on for the cluster in OneUptime:

| Fix | How it runs |
|-----|-------------|
| Start, resume or reboot one guest | Safe: may run on its own in *Automatic* mode |
| Shut down, stop or suspend one guest; reset one VM; start, restart or reload one of `pveproxy`, `pvedaemon`, `pvestatd`, `pve-ha-lrm`, `pve-ha-crm`, `spiceproxy`, `pvescheduler`, `pve-firewall`, `chrony`, `cron`, `postfix` | Risky: needs approval unless you allowlisted it or bypass approvals |
| Migrate a guest; start, restart or reload `corosync` or `pve-cluster` | Always a person's decision |

A fix names its node and guest (`/nodes/pve1/qemu/101/...`, never `localhost`). The agent follows the task a fix starts until it stops, so a guest that fails to start is reported as a failure, with the task's log. Allowlist entries on the AI agent page spell each command out in full, e.g. `pvesh create /nodes/pve1/qemu/101/status/reboot`: `*` stands for one whole word only, so write one entry per guest.

**Who or what stopped a guest** — the exporter says a guest is stopped, never why. Every 5 minutes the AI agent also reads the task log of each stopped guest (`GET /nodes/{node}/tasks?vmid=...`, at most 100 guests a round, four at a time) and sends its last start, stop, shutdown, hibernation or restore to OneUptime as the `pve_guest_last_power_task` metric. A guest that should be running then says so on the cluster's Overview: "Stopped by alice@pve 2 hours ago", "Stopped through HA by bob@pve" for a stop HA ran on someone's request, "Last start failed" with Proxmox's own error, or that no Proxmox task stopped it — it was shut down from inside, or it crashed. It reads with the collector's PVEAuditor token when one is set, since `Sys.Audit` sees every user's tasks (a token of the AI agent's own sees only its own tasks without it), and it never writes. To read more or less often, add `ONEUPTIME_PROXMOX_GUEST_TASKS_INTERVAL_SECONDS` (in seconds, 60 at least; `0` turns it off) to the `oneuptime-proxmox-ai-agent` service's `environment:` in `docker-compose.yml`.

### The API token is the hard limit

Whatever the policy allows, Proxmox VE lets the agent do only what its token may.

- **Investigations** use the collector's token, `PVE_API_TOKEN_ID` / `PVE_API_TOKEN_SECRET` — the PVEAuditor token from [Creating the Proxmox API token](#creating-the-proxmox-api-token). If you run your own exporter and have no token in `.env`, create one and add both variables. PVEAuditor reads everything the agent reads except node logs (`/nodes/{node}/syslog` and `/journal` need `Sys.Syslog`) and the QEMU guest agent (`VM.GuestAgent.Audit` on Proxmox VE 9, `VM.Monitor` on 8); grant those only if you want OneUptime AI to read them. If Proxmox answers reads with `403`, grant the role to the token's user too: a token with privilege separation only gets permissions its user also has.
- **Fixes** need a token of the AI agent's own, so the collector's token stays read-only. On any node, as root:

  ```bash
  pveum user add oneuptime-ai@pve --comment "OneUptime AI agent"
  # Read the whole cluster, like the collector's token:
  pveum acl modify / --roles PVEAuditor --users oneuptime-ai@pve
  # Start, reboot, shut down and stop guests (VM.PowerMgmt):
  pveum acl modify /vms --roles PVEVMUser --users oneuptime-ai@pve
  # A token that carries exactly this user's permissions:
  pveum user token add oneuptime-ai@pve fixes --privsep 0
  ```

  Then add to `.env` and run `docker compose up -d`:

  ```bash
  ONEUPTIME_AI_ALLOW_WRITES=true
  ONEUPTIME_AI_PVE_API_TOKEN_ID=oneuptime-ai@pve!fixes
  ONEUPTIME_AI_PVE_API_TOKEN_SECRET=<the secret pveum printed>
  # Optional: what fixes may touch, and what they never may (VMIDs, <node>/<service>).
  ONEUPTIME_AI_WRITE_TARGETS=
  ONEUPTIME_AI_PROTECTED_TARGETS=105
  ```

  To grant less: give `PVEVMUser` on `/pool/<pool>` or `/vms/<vmid>` instead of `/vms`, so Proxmox only lets it touch those guests. `PVEVMUser` also allows consoles, backups and CD-ROM and cloud-init changes, which the agent never makes; a role with exactly what fixes need works too (`pveum role add OneUptimeAIPower --privs "VM.PowerMgmt VM.Audit"`, granted instead of `PVEVMUser`). Restarting node services needs `Sys.Modify` on `/nodes/<node>` and migrating a guest `VM.Migrate` (the `PVEVMAdmin` role): grant them only if you want those fixes. Without a privilege, Proxmox refuses the call and the agent reports which privilege it needed.

If the agent runs in a VM or container on this cluster, put its VMID in `ONEUPTIME_AI_PROTECTED_TARGETS`.

### TLS

Like the exporter, the AI agent does not verify the API's certificate by default, because Proxmox VE ships a self-signed one — so anything that can intercept the traffic between the agent and `PVE_HOST` could read the token. To verify it, copy `/etc/pve/pve-root-ca.pem` from any node next to `docker-compose.yml`, uncomment the `volumes` of the `oneuptime-proxmox-ai-agent` service, and set `PVE_CA_FILE=/etc/oneuptime/pve-root-ca.pem` in `.env`. If the API has a publicly trusted certificate, set `PVE_VERIFY_SSL=true` instead.

## Collected Metrics

The agent scrapes the exporter's `/pve` endpoint every 30 seconds: the cluster collectors once, at `PVE_HOST` (or the node it reads the cluster from while `PVE_HOST` is down — see [When a node goes down](#when-a-node-goes-down)), and the node collectors once per node in `PVE_NODES`. Every series carries an `id` label that identifies the resource — `node/<name>`, `qemu/<vmid>`, `lxc/<vmid>`, or `storage/<node>/<storage>`:

- **Availability**: `pve_up`, `pve_uptime_seconds`
- **Node**: `pve_node_info`, `pve_cpu_usage_ratio`, `pve_cpu_usage_limit`, `pve_memory_usage_bytes`, `pve_memory_size_bytes`
- **Guest (VM / LXC)**: `pve_guest_info`, plus CPU / memory / network series on `qemu/*` and `lxc/*` ids (`pve_network_receive_bytes`, `pve_network_transmit_bytes`)
- **Storage**: `pve_disk_usage_bytes`, `pve_disk_size_bytes`
- **HA**: `pve_ha_state`
- **Backup coverage**: `pve_not_backed_up_total` (count of guests not covered by any backup job), `pve_not_backed_up_info` (one series per uncovered guest, labeled with its `id`). These come from the exporter's `backup-info` collector, which is enabled by default and runs under the cluster scope (`cluster=1`, already set in the shipped config) — no extra flags needed. Note the honest boundary: "covered by a backup job" means the guest is selected by at least one job, not that recent backups succeeded.
- **Start-on-boot**: `pve_onboot_status` per guest, which the **Guest Down** template reads.
- **Replication**: `pve_replication_*` per storage replication job (their `id` label is the job id, e.g. `100-0`), which **Replication Failing** reads.
- **Subscription**: `pve_subscription_*` per node.

Everything above the last three comes from the exporter's cluster collectors, which any node answers for the whole cluster. The last three come from its node collectors.

### Every node, not just one

pve-exporter's node collectors (start-on-boot, replication, the subscription) read only the node the exporter queries — the one whose API answers at the `target` address. So the shipped config scrapes the cluster collectors once at `PVE_HOST` (`cluster=1&node=0`) and the node collectors once per node at its own address (`cluster=0&node=1`), from the list in `PVE_NODES`. A node missing from the list goes unseen: **Guest Down** never fires for its guests (it needs their start-on-boot flag) and **Replication Failing** never sees its jobs. List each node at its own address, not a VIP: behind a VIP the exporter would read a different node from one scrape to the next.

On a re-run, `install.sh` keeps the list in `.env`; an `.env` written before `PVE_NODES` keeps reading `PVE_HOST` alone and the script says how to add the others. `troubleshoot.sh` checks every listed node and warns when the cluster has more nodes than the list.

### Derived identity attributes — `pve.scope` / `pve.type` / `pve.id`

OneUptime monitor criteria and attribute filters match on equality, not prefix, so the shipped config includes a `transform/pve-identity` processor that splits the `id` label into three extra datapoint attributes. The built-in Proxmox alert templates filter on them — do not remove the processor:

| Attribute | Values | Example for `qemu/100` |
|-----------|--------|------------------------|
| `pve.scope` | `node`, `guest`, `storage`, `cluster` (`qemu` and `lxc` both map to `guest`) | `guest` |
| `pve.type` | `node`, `qemu`, `lxc`, `storage` (unset on `cluster/*` series) | `qemu` |
| `pve.id` | Everything after the first `/` of `id` (`pve1`, `100`, `pve1/local`) | `100` |

The original `id` label is kept untouched — group-by pages and breakdowns still use it.

## When a node goes down

The agent reads the whole cluster through one node's API: `PVE_HOST`'s while it answers. Proxmox VE has no virtual IP of its own to put in front of the nodes, so the agent fails over by itself:

- **The collector.** Every 15 seconds the `oneuptime-pve-api-failover` container (a small `curl` loop in `docker-compose.yml`) asks `PVE_HOST`'s API, then each node of `PVE_NODES` in turn, and writes the first that answers to a file the collector's cluster scrape takes its target from (`file_sd_configs` in `otel-collector-config.yaml`). When `PVE_HOST` answers again, the cluster is read from it again. The scrape's identity does not change, so nothing about the series does.
- **Quorum.** With the API token in `.env` it asks `/cluster/status` and passes over a node that answers but is cut off from the quorate part of the cluster — that node's view would report every other node down. Without a token (your own exporter) it can only ask `/version` whether a node answers. When no node is quorate it reads the cluster from the first node that answers at all, and when none answers it keeps its last choice.
- **The AI agent.** It gets `PVE_NODES` too: when `PVE_HOST`'s API cannot be reached (refused, unresolvable, or no TLS handshake within 5 seconds) a call goes to the next node, and the node that answered is tried first from then on. A call that may have reached a node — a timeout or a dropped connection after it was sent — is never repeated on another, so a fix never runs twice.

So when a node fails, **Node Offline** fires for that node and the rest of the cluster keeps reporting. `docker logs oneuptime-pve-api-failover` says which node the cluster is read from, and why; `troubleshoot.sh` says it too.

What it cannot cover is the machine the agent runs on: if that goes down, the whole cluster goes quiet and **Cluster Stopped Reporting** fires. So run the agent off the cluster, or in a VM that Proxmox HA restarts on another node (`ha-manager add vm:<vmid>`, on shared storage, with its VMID in `ONEUPTIME_AI_PROTECTED_TARGETS`). Run one agent per cluster: each agent reads the whole cluster, so a second one reports every resource twice (and only one AI agent can register for a cluster).

## Shipping Proxmox service logs (optional)

By default the agent ships **metrics only** — the Logs tab of the Proxmox dashboard stays empty until you enable a log receiver. The PVE control plane logs to the systemd journal under eight units: `pveproxy`, `pvedaemon`, `pve-firewall`, `pve-ha-crm`, `pve-ha-lrm`, `pvescheduler`, `pvestatd`, and `qmeventd`. The shipped config contains a commented-out `journald` receiver targeting exactly those units, wired to a commented `logs` pipeline that stamps `proxmox.cluster.name` so the logs land on your cluster.

To enable it:

1. **Run the agent on a PVE node.** The journal is per-host — a remote agent cannot read it. This is the one setup that conflicts with the [placement advice](#where-to-run-the-agent) above; if you want to keep the metrics agent off-cluster, run a second, log-only collector on the node instead (copy the config, delete the `prometheus` receiver and `metrics` pipeline).
2. **Uncomment the `journald` receiver and the `logs` pipeline** in `otel-collector-config.yaml`.
3. **Uncomment the journal volumes** in `docker-compose.yml` so the container can read the host journal:

   ```yaml
   - /var/log/journal:/var/log/journal:ro
   - /etc/machine-id:/etc/machine-id:ro
   ```

4. **Swap the collector image.** The stock `otel/opentelemetry-collector-contrib` image is built `FROM scratch`: it contains no `journalctl` binary (which the journald receiver shells out to) and runs as a non-root user that cannot read the journal. Build a thin wrapper and point `image:` in `docker-compose.yml` at it:

   ```dockerfile
   FROM otel/opentelemetry-collector-contrib:0.166.0 AS otelcol
   FROM debian:stable-slim
   RUN apt-get update \
       && apt-get install -y --no-install-recommends systemd \
       && rm -rf /var/lib/apt/lists/*
   COPY --from=otelcol /otelcol-contrib /otelcol-contrib
   ENTRYPOINT ["/otelcol-contrib"]
   CMD ["--config", "/etc/otelcol-contrib/config.yaml"]
   ```

   (The `systemd` package is installed only for the `journalctl` binary; this image runs as root, which is what grants journal read access. Alternatively, skip Docker for the logs path entirely and run the `otelcol-contrib` release `.deb` directly on the node — `journalctl` is already there.)

Logs are per node: the journald receiver ships the journal of the node the agent runs on. For service logs from every node, run the log-only collector from step 1 on each node.

### Fallback without a custom image — filelog on /var/log/syslog

If you would rather keep the stock image, tail syslog instead: install rsyslog on the node (`apt install rsyslog` — Debian 12 / PVE 8 and later no longer ship it by default), mount `/var/log` into the container (`- /var/log:/var/log:ro` — mount the directory, not the file, so rotation does not pin a stale inode), and use a `filelog` receiver in place of the journald one:

```yaml
receivers:
  filelog:
    include:
      - /var/log/syslog
    start_at: end
```

You lose per-unit filtering (syslog carries everything, not just the eight PVE services) and the stock image's non-root user must be able to read the file, but no image swap is needed. Wire it into the same commented `logs` pipeline (`receivers: [filelog]`).

## Zero-install Alternative — Proxmox VE 9+ Native OpenTelemetry Push

Proxmox VE 9.0 and later can push metrics directly to OneUptime via the built-in OpenTelemetry metric server (*Datacenter → Metric Server → Add → OpenTelemetry*) — no agent or exporter required:

- **Server**: your OneUptime host (e.g. `oneuptime.com`)
- **Port**: `443`, **Protocol**: `https`
- **Path**: `/otlp/v1/metrics`
- **Headers**: `{"x-oneuptime-token": "your-telemetry-ingestion-key"}`

Nothing else to configure. OneUptime recognizes the native push and translates it into the same `pve_*` series this agent sends: the cluster registers itself under your Proxmox cluster name (a standalone node under its node name), and the Nodes / Guests / Storage pages, the overview charts, the metric catalog and the CPU / memory / storage alert templates work unchanged. The original `proxmox_*` series stay available in Metrics Explorer. A `proxmox.cluster.name` resource attribute you set earlier keeps being used.

Each node pushes only its own status, so a node that goes down cannot report itself down — the nodes still alive report it for it. It shows Offline about 2 minutes after its last report, **Node Offline** fires after about 5 minutes and **Cluster Quorum at Risk** counts it as offline (it fires about 7–9 minutes after the node went quiet, once its whole 5-minute window has reports); its next report brings it back. This means "stopped reporting": a hung `pvestatd`, a stopped `pmxcfs` or a cut network to OneUptime look the same. A standalone host or a whole cluster going silent has nobody left to report it, so the cluster turns Disconnected instead, as when this agent stops. A node silent for more than 7 days is no longer reported. For a node you took out of the cluster, use **Remove Node** on its page — otherwise it stays Offline for up to 7 days. The reports carry `oneuptime.proxmox.inferred=not-reporting` in Metrics Explorer.

What only the agent can do: HA state, start-on-boot (used by **Guest Down**), backup coverage and replication are not pushed at all. Use one or the other for a cluster: running both reports every resource twice.

See the [Proxmox telemetry docs](https://oneuptime.com/docs/telemetry/proxmox) for the full walkthrough.

## Auto-tag with Project Labels

Any resource attribute prefixed with `oneuptime.label.` is promoted to a project Label and attached to the cluster. Pattern: `oneuptime.label.<dimension>=<value>` becomes a label named `<dimension>:<value>`.

Add the attributes to the `resource` processor in `otel-collector-config.yaml` (next to `proxmox.cluster.name`):

```yaml
processors:
  resource:
    attributes:
      # ...existing attributes...
      - key: oneuptime.label.team
        value: platform
        action: upsert
      - key: oneuptime.label.env
        value: production
        action: upsert
```

The cluster shows up tagged `team:platform` and `env:production`. Labels are matched case-insensitively, so an existing manually-created `Production` label is reused rather than duplicated; labels added manually in the OneUptime UI are never removed by the agent.

## Monitoring several clusters

One agent reads one cluster. To monitor several from the same machine, install each into its own directory, with its own `.env` and container names of its own — two containers cannot share a name:

```bash
INSTALL_DIR=/opt/oneuptime-proxmox-agent-cluster2 bash install.sh
```

`install.sh` names the agent's containers after the directory (`oneuptime-proxmox-agent-cluster2`, `oneuptime-pve-api-failover-cluster2`, `oneuptime-pve-exporter-cluster2` and `oneuptime-proxmox-ai-agent-cluster2`); set `PROXMOX_AGENT_CONTAINER_NAME` and the other `*_CONTAINER_NAME` variables when you run it to choose them yourself. It keeps them in that agent's `.env`, so a re-run (the upgrade) keeps them, and an agent whose `container_name` you once edited in `docker-compose.yml` keeps that name. Give each directory a name of its own: Compose names a project after its directory alone, so `install.sh` refuses a directory named like one that already runs an agent elsewhere, before it changes anything. With Docker Compose, set the names in each agent's `.env` instead.

The systemd unit assumes `/opt/oneuptime-proxmox-agent`: copy it under another name for another directory and change its `WorkingDirectory`. Pass the directory to the doctor script with `-d`.

## Run as a systemd Service

To survive reboots without relying on Docker's restart policy alone, install the provided unit:

```bash
sudo curl -fsSL https://oneuptime.com/install/proxmox-agent/systemd/oneuptime-proxmox-agent.service -o /etc/systemd/system/oneuptime-proxmox-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-proxmox-agent
```

The unit assumes the agent lives in `/opt/oneuptime-proxmox-agent` (the install script default).

## Upgrading

The collector image is pinned in `docker-compose.yml`, and `otel-collector-config.yaml` reports that pin to OneUptime as the agent's version (`oneuptime.agent.version`). When a newer OneUptime release pins a newer collector, a warning sign appears beside the **Agent Version** on the cluster's page; select it to see these commands. Pulling alone does not move the agent forward.

Re-run `install.sh`: it reuses every value in your existing `.env` (nothing is prompted for again; an exported variable still overrides it), refreshes `docker-compose.yml` and `otel-collector-config.yaml`, pulls the images and recreates the agent so the collector reads its new config. A file you edited since `install.sh` installed it is kept next to the new one as `<file>.bak.<timestamp>`, and the script names it at the end.

```bash
curl -fsSL https://oneuptime.com/install/proxmox-agent -o install.sh
bash install.sh
```

Installed it with Docker Compose instead? Download both files again, then pull and recreate the agent (re-apply any change you made to the two files):

```bash
curl -fsSLO https://oneuptime.com/install/proxmox-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/proxmox-agent/otel-collector-config.yaml
docker compose pull
docker compose up -d --force-recreate
```

An agent installed before the collector was pinned reports no version until it is upgraded this way.

## Uninstalling

```bash
cd /opt/oneuptime-proxmox-agent
docker compose down
```

## Troubleshooting

### Run the doctor script first

`troubleshoot.sh` checks the whole chain — container runtime, exporter scrape, cluster-name stamping, token shape, collector self-metrics, and a **definitive server-side token validation**. The last one matters most: OneUptime's OTLP endpoints refuse a bad ingestion key with `401` (`422` for a disabled key or a browser key), and the collector drops each refused batch with a single `Exporting failed` log line that is easy to miss. The script asks `GET <url>/otlp/v1/validate` from inside the agent's network namespace for a direct 200/401 verdict:

```bash
curl -fsSL https://oneuptime.com/install/proxmox-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh                 # add -d <dir> if you installed outside /opt/oneuptime-proxmox-agent
```

### No cluster appears in OneUptime

1. Check the collector logs: `docker logs oneuptime-proxmox-agent` — look for export errors (`401` means a bad ingestion key, connection refused means a wrong `ONEUPTIME_URL`).
2. Verify the scrape works (the collector image is distroless, so test from alongside it): `docker run --rm --network container:oneuptime-pve-exporter curlimages/curl -s "http://localhost:9221/pve?target=<PVE_HOST>&cluster=1&node=0" | head` — you should see `pve_*` metric lines.
3. Make sure `PROXMOX_CLUSTER_NAME` is set — discovery keys on the `proxmox.cluster.name` resource attribute.

### The exporter returns 401 / 595 errors

The API token is wrong or lacks permissions. Re-check the token id format (`user@realm!tokenname`), the secret, and that the **PVEAuditor** role is granted on path `/` to the token and to its user.

### The cluster shows "Can't read API"

The agent is running, but it has not read the cluster from the Proxmox VE API for 15 minutes or more: the node it reads is down and no other node in `PVE_NODES` answers, the API token was revoked or lost the **PVEAuditor** role, or the agent's machine cannot reach port `8006` on any node. The cluster's pages keep what it last read. `troubleshoot.sh` checks each of these, and `docker logs oneuptime-pve-api-failover` says which node the agent reads and why it passed over the others.

### Only node metrics, no guest metrics

Guest series (`qemu/*`, `lxc/*` ids) come from the cluster collector. The shipped config enables it (`cluster=1` scrape parameter) — if you customized the config, restore the `cluster: ["1"]` param.

### Guest Down or Replication Failing stays quiet for some guests

Their start-on-boot flags and replication jobs come from the node they run on, and the agent reads only the nodes in `PVE_NODES`. List every node's own address there (`PVE_NODES=[192.168.1.10,192.168.1.11,192.168.1.12]`) and run `docker compose up -d`. If the collector refuses to start after an edit, `PVE_NODES` lost its square brackets.

### The AI agent

```bash
docker logs --tail 100 oneuptime-proxmox-ai-agent
docker exec oneuptime-proxmox-ai-agent wget -qO- http://127.0.0.1:3877/status
```

The status shows whether the agent registered with OneUptime and — in its posture — whether it reaches the Proxmox VE API (`reachable`, `reachError`), the Proxmox VE version, how many nodes are online, whether the cluster is quorate, and which token it uses (never the secret). The same reasons appear on the cluster's **AI → AI agent** page.

| What you see | What to do |
|--------------|------------|
| `PVE_HOST is not set` | Set `PVE_HOST` in `.env` to any node's address, then `docker compose up -d`. |
| `No Proxmox VE API token is set` | Set `PVE_API_TOKEN_ID` and `PVE_API_TOKEN_SECRET` (see [The API token](#the-api-token-is-the-hard-limit)). |
| `Could not connect to the Proxmox VE API ... PVE_HOST is "localhost"` | Inside the agent's container `localhost` is the container itself: set `PVE_HOST` to a node's address. |
| `The TLS handshake with the Proxmox VE API ... failed` | Set `PVE_CA_FILE` to the cluster's CA (see [TLS](#tls)), or `PVE_VERIFY_SSL=false`. |
| `HTTP 401 ... did not accept the token` | Check the token id (`user@realm!tokenname`) and secret, and that the token still exists and has not expired. |
| `HTTP 403 ... typically needs <privilege>` | Grant the token that privilege (see [The API token](#the-api-token-is-the-hard-limit)). |
| `this agent is read-only (ONEUPTIME_AI_ALLOW_WRITES ...)` | Set `ONEUPTIME_AI_ALLOW_WRITES=true` in `.env`, then `docker compose up -d`. |

### Common Commands

```bash
# Check agent status
docker compose ps

# View collector logs
docker logs -f oneuptime-proxmox-agent

# View exporter logs (bundled exporter)
docker logs -f oneuptime-pve-exporter

# Which node the cluster is read from, and why
docker logs -f oneuptime-pve-api-failover

# View AI agent logs
docker logs -f oneuptime-proxmox-ai-agent

# Test the exporter scrape by hand (the bundled exporter does not
# publish its port on the host, so run curl inside its network namespace)
docker run --rm --network container:oneuptime-pve-exporter curlimages/curl -s "http://localhost:9221/pve?target=<PVE_HOST>&cluster=1&node=0" | head
# ... and one node's start-on-boot and replication data
docker run --rm --network container:oneuptime-pve-exporter curlimages/curl -s "http://localhost:9221/pve?target=<NODE>&cluster=0&node=1" | head
```

## Remote Configuration (OpAMP) Roadmap

Today, **Hosts** in OneUptime already receive centralized collector configuration over [OpAMP](https://oneuptime.com/docs/telemetry/hosts). The Proxmox Agent currently reads its local `otel-collector-config.yaml` and `.env` (using `ONEUPTIME_INGESTION_KEY`, with `ONEUPTIME_TELEMETRY_INGESTION_KEY` accepted as a legacy alias). Planned OpAMP support will let OneUptime push non-secret collector configuration updates remotely while keeping Proxmox API credentials local to the agent host and preserving full backwards compatibility with Docker Compose installs.
