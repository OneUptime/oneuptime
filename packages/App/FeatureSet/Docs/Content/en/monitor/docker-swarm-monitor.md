# Docker Swarm Monitor

A Docker Swarm monitor watches the containers behind a Swarm cluster's service tasks and tells you when a task restarts, runs hot, or runs out of memory. It reads the container metrics the OneUptime Docker Swarm Agent sends, so nothing is probed from outside: install the agent, then create the monitor from a template or your own query.

From version 0.161.3 of its files, the agent also sends the swarm's own state every minute, so a monitor can watch the nodes and services themselves: a node that is not ready, or a service that runs fewer replicas than it wants.

:::cards
- [Create the monitor](#create-a-docker-swarm-monitor): Six steps in the dashboard.
- [Templates](#pre-built-alert-templates): Seven ready-made alerts, one incident per node, service or task.
- [Metrics](#collected-metrics): The container metrics you can alert on.
- [Filters](#monitor-settings): Narrow a monitor to a service, a task or an image.
:::

## How it works

The OneUptime Docker Swarm Agent runs on a manager node. Its collector reads container stats from that node's Docker daemon every 30 seconds, stamps every batch with the cluster's name, `docker.swarm.cluster.name`, and each task's metrics with its service and node. A small inventory poller beside it reads the cluster's nodes, services and tasks from the Swarm API every 5 minutes. The first data registers the cluster in OneUptime.

Every minute, the poller also reads from the manager whether each node is ready and how many replicas each service wants and runs, and sends them as metrics. That is how **Node Not Ready** and **Service Replicas Mismatch** hear of a node or a service in trouble within a minute or two, not five.

The collector only sees containers on the node it runs on. For metrics from every node, run the collector on each node with the same `DOCKER_SWARM_CLUSTER_NAME`.

A Docker Swarm monitor is tied to one cluster. Every minute it runs its query over that cluster's container metrics and compares the result with its criteria.

```mermaid title="From a Swarm cluster to an incident"
flowchart TB
    subgraph cluster["Your Swarm cluster"]
        direction LR
        manager["Agent on a manager"]
        others["Collectors on<br/>other nodes"]
    end
    manager -->|"metrics and<br/>inventory"| oneuptime["OneUptime"]
    others -->|"metrics"| oneuptime
    oneuptime -->|"first data"| registered["Cluster registered"]
    oneuptime --> monitor["Docker Swarm monitor"]
    monitor -->|"every minute"| criteria{"Criteria met?"}
    criteria -->|"yes"| incident["Incident or alert"]
    criteria -->|"no"| online["Monitor online"]
```

## Before you begin

- **Install the Docker Swarm Agent** on a manager node. The [Docker Swarm Agent guide](/docs/telemetry/docker-swarm) covers installing and upgrading it, and running the collector on the other nodes.
- **Check the cluster is registered.** It appears under **Products → Infrastructure → Docker Swarm → All Clusters**, named after the agent's `DOCKER_SWARM_CLUSTER_NAME`, once its first data arrives.

## Create a Docker Swarm monitor

:::steps
### Start a new monitor

Go to **Monitors** and click **Create Monitor**.

### Pick Docker Swarm

Under **Monitor Type**, click **More monitor types** and pick **Docker Swarm** under **Infrastructure**, or type `swarm` in the search box. Enter a **Name** — it is used in incident and alert titles — and click **Next**.

### Choose the cluster

Under **Docker Swarm Monitor Configuration**, pick the cluster from **Docker Swarm Cluster**. Every cluster that has sent data is in the list. Once picked, a line under the field says whether data is arriving. **Add Docker Swarm Cluster** opens setup steps with your keys filled in, which wait for the first data.

### Choose what to watch

A new monitor starts on **Cluster Stopped Reporting**, under **What to alert on**. To watch something else:

- **Change** — pick another [template](#pre-built-alert-templates). It sets the metric, aggregation, time range and thresholds, and replaces the criteria below with its own. You can still change the **Time Range**.
- **Custom Metric** (under **More fields**) — pick one metric from **Docker Swarm Metric**, then set **Aggregation** and **Time Range**. The [filters](#monitor-settings) narrow it to some tasks.
- **Advanced** (under **More fields**) — build queries and formulas yourself under **Select Metrics**. Use **Group by** `resource.container.name` to judge each task on its own.

### Check the criteria

Open each criteria under **Criteria** and check its **Metric**, **Aggregation**, **Condition** and **Threshold**. A template fills these in. With **Custom Metric** or **Advanced**, the monitor starts with the [default criteria](#default-criteria), which only notice the metric sending no data, so set your own threshold.

### Create the monitor

Click **Create Monitor**. OneUptime opens the monitor's page and evaluates it every minute. Incidents and alerts it raises are also listed on the cluster's **Incidents** and **Alerts** pages.
:::

> [!TIP]
> To set up several templates at once, open the cluster from **Products → Infrastructure → Docker Swarm** and go to **Recommendations**. Pick the templates you want, choose who is paged, and OneUptime creates one monitor per template.

## Monitor settings

| Field | Tab | What it does |
| --- | --- | --- |
| **Docker Swarm Cluster** | All | Required. Scopes every query to `resource.docker.swarm.cluster.name`. A task's metrics carry `container.runtime=docker` as a Docker host's do, and the agent never stamps `host.name`, so the monitor filters on neither. |
| **Service Name** | Custom Metric, Advanced | Optional. Exact match on `resource.docker.swarm.service.name`, the service as `docker service ls` names it, for example `web` (`<stack>_web` in a stack). |
| **Node Name** | Custom Metric, Advanced | Optional. Exact match on `resource.docker.swarm.node.name`, the node's hostname as `docker node ls` shows it, for example `swarm-node-1`. The agent on that node stamps it from `DOCKER_SWARM_NODE_NAME`. |
| **Container Name** | Custom Metric, Advanced | Optional. Exact match on `resource.container.name`. A task's container is named `<service>.<slot>.<taskid>`, for example `web.1.abc123`. |
| **Container Image** | Custom Metric, Advanced | Optional. Matches `resource.container.image.name` with or without the digest Swarm pins to the image: `nginx:latest` also matches `nginx:latest@sha256:…`, a digest you type is left out, and a name without a tag means `:latest`. |
| **Docker Swarm Metric** | Custom Metric | One metric from the [catalog](#collected-metrics). |
| **Aggregation** | Custom Metric | How samples are combined: **Average**, **Maximum**, **Minimum**, **Sum** or **Count**. Starts at the metric's usual aggregation. |
| **Time Range** | All | The rolling window the query reads, from **Past 1 Minute** to **Past 365 Days**. A new monitor starts at **Past 1 Minute**; templates set their own. |
| **Select Metrics** | Advanced | The query builder: **Metric**, **Aggregate by**, **Filter by attributes**, **Group by**, plus **Add Metric** and **Add Formula** to combine queries. |

> [!NOTE]
> **Service Name** and **Node Name** need the agent's files from version 0.161.2 on: older ones send neither the service nor the node. [Upgrade the agent](/docs/telemetry/docker-swarm#upgrading-the-agent) on every node it runs on.

## Pre-built Alert Templates

The **What to alert on** list offers seven templates. Each builds a complete monitor: a query, a criteria that fires and one that recovers. **Node Not Ready** groups its query by the node, `resource.docker.swarm.node.name`, **Service Replicas Mismatch** by the service, `resource.docker.swarm.service.name`, and the task templates by `resource.container.name`, so every node, service or task is judged on its own and gets its own incident and alert, whose root cause lists the affected ones and their values. Thresholds are starting points you can edit.

The task templates also read only Swarm's tasks: a container started any other way on a node, the agent's own among them, is left out. A **Custom Metric** or **Advanced** query reads every container the agent reports; the **Service Name** filter narrows it to one service's tasks.

Unless the table says otherwise, a criteria fires only when the condition holds for every minute of its window, and recovers 10% past the threshold so a value hovering at the line does not flap.

| Template | Severity | Watches | Fires when | Recovers when |
| --- | --- | --- | --- | --- |
| Cluster Stopped Reporting | Critical | `container.memory.percent`, Count over every container in the cluster, past 10 minutes | No data for the whole window | Data arrives again |
| Node Not Ready | Critical | `docker.swarm.node.ready`, Min per `resource.docker.swarm.node.name`, past 5 minutes | Below 1 | At 1 |
| Service Replicas Mismatch | Warning | `docker.swarm.service.replicas.desired` − `docker.swarm.service.replicas.running` (both Avg) per `resource.docker.swarm.service.name`, past 15 minutes | Above 0 | At or below 0 |
| Task Down (Low Uptime) | Critical | `container.uptime`, Min per task, past 1 minute | Any value is below 60 seconds | Every value is at or above 66 seconds |
| High Task CPU Usage | Warning | `container.cpu.utilization`, Avg per task, past 5 minutes | Above 80 (% of one core) | At or below 72 |
| High Task Memory Usage | Warning | `container.memory.percent`, Avg per task, past 5 minutes | Above 85% | At or below 76.5% |
| High Task Process Count | Warning | `container.pids.count`, Max per task, past 5 minutes | Above 2000 | At or below 1800 |

**Severity** is the label the picker shows. The incident and alert a template creates start on your project's most severe incident and alert severity; change them in the criteria.

> [!NOTE]
> **Cluster Stopped Reporting** fires when nothing arrives from the cluster for ten minutes: the nodes running the agent are down, or the agent stopped, lost its route to OneUptime or had its token revoked. It resolves when data comes back. When data stops, the other templates have nothing to compare and keep their last status, so this is the one that tells you. A node with no tasks still reports, because the agent runs as a container and reports its own.

> [!NOTE]
> **Task Down (Low Uptime)** fires on a single young sample because a restart is an event, not a level. Swarm gives a replacement task a new container, and so a new series, which is why the template looks for an uptime under a minute rather than a 0. A deploy or a scale-up trips it too, and it clears once the new tasks pass a minute of uptime. A task that dies and is not replaced sends nothing, so it is not caught.

> [!NOTE]
> **Node Not Ready** and **Service Replicas Mismatch** read the series the agent's inventory poller sends from a manager, from version 0.161.3 of its files on. An older agent sends neither, so both templates have nothing to read and never fire: [upgrade the agent](/docs/telemetry/docker-swarm#upgrading-the-agent); a sign beside its version on the cluster's Overview says when it is behind. Service Replicas Mismatch waits fifteen minutes, so a rolling update, which replaces a service's tasks a few at a time, does not page. A job service runs its tasks to completion, has no replicas to fall short of, and is left out.

## Collected Metrics

The agent's collector uses the OpenTelemetry `docker_stats` receiver, so the metrics are the standard container metrics, one series per task container. There are no `docker_swarm_*` metrics: nodes, services and tasks are tracked as inventory, on the cluster's **Services**, **Tasks**, **Nodes** and related pages.

Beside them, from version 0.161.3 of its files, the agent's inventory poller sends the swarm's own state every minute: the three metrics under [Swarm](#swarm).

### CPU

| Metric | Unit | Description |
| --- | --- | --- |
| `container.cpu.utilization` | % | CPU a task's container used over each 30-second interval, where 100% is one full CPU core. |

### Memory

| Metric | Unit | Description |
| --- | --- | --- |
| `container.memory.usage.total` | bytes | Memory used by a task's container. |
| `container.memory.percent` | % | Memory used as a percentage of the container's limit, or of the node's total memory when the service sets no limit. |

### Network

| Metric | Unit | Description |
| --- | --- | --- |
| `container.network.io.usage.rx_bytes` | bytes | Bytes received by a task's container. A lifetime counter. |
| `container.network.io.usage.tx_bytes` | bytes | Bytes sent by a task's container. A lifetime counter. |

### Container

| Metric | Unit | Description |
| --- | --- | --- |
| `container.pids.count` | count | Tasks inside a task's container: the cgroup pids controller counts threads as well as processes. A sudden rise can mean a fork bomb or a thread leak. |
| `container.uptime` | seconds | How long a task's container has been running. A rescheduled or restarted task starts a new container at 0. |

Each series carries the container's identity as resource attributes: `resource.container.name` (`<service>.<slot>.<taskid>`), `resource.container.image.name`, `resource.docker.swarm.service.name`, `resource.docker.swarm.node.id`, `resource.docker.swarm.node.name` (when the agent knows the node's name) and `resource.docker.swarm.cluster.name`.

### Swarm

| Metric | Unit | Description |
| --- | --- | --- |
| `docker.swarm.node.ready` | — | Whether a node is ready, as the managers see it: 1 while it is, 0 while it is down, disconnected or unknown. One series per node. |
| `docker.swarm.service.replicas.desired` | count | The tasks a replicated or global service wants running: its replicas, or for a global service the nodes it should run on. One series per service. |
| `docker.swarm.service.replicas.running` | count | The tasks of the service that are running. Below the desired count, the service runs short. |

A node's series carries `resource.docker.swarm.node.name`, `resource.docker.swarm.node.id` and `resource.docker.swarm.node.role`; a service's carries `resource.docker.swarm.service.name`, `resource.docker.swarm.service.mode` and, in a stack, `resource.docker.swarm.stack.namespace`. Both carry `resource.docker.swarm.cluster.name`.

## Criteria

A criteria compares one of the monitor's queries or formulas with a threshold. A Docker Swarm monitor's criteria have no **Filter Type**: every rule checks the metric value, with these fields.

| Field | What it does |
| --- | --- |
| **Metric** | The query or formula to check, by its variable name. |
| **Aggregation** | How the values in the window become one answer: **Average**, **Sum**, **Maximum Value**, **Minimum Value**, **All Values** (every value must match, over the whole window) or **Any Value** (one is enough). |
| **Condition** | **Greater Than**, **Less Than**, **Greater Than Or Equal To**, **Less Than Or Equal To**, **Equal To** or **Not Equal To** — or an anomaly condition: **Anomalously High**, **Anomalously Low** or **Anomalous**. **Has No Data** matches when the query sent nothing in the window, **Has Data** when it sent anything. **Forecast To Rise Above** and **Forecast To Fall Below** match when the metric's trend over the window will be past the threshold by the end of **Within**. |
| **Threshold** | The value to compare with. A unit list sits beside it when the metric has a unit. Not shown for anomaly conditions. |
| **Sensitivity** | Anomaly conditions only. **Low** (4σ), **Medium** (3σ, the default) or **High** (2σ). |
| **Baseline Window** | Anomaly conditions only. 14 days (the default), 28, 60 or 90 days of history. |
| **If No Data** | Under **More fields**. What happens when the window has no samples: **Ignore** (the default), **Treat As Zero** or **Trigger**. |

Anomaly conditions compare each value with the same hour of the week in the baseline. They stay in a "Learning" state, and raise nothing, until the baseline window holds enough history. This monitor filters its queries by attributes, so each query, and each series of a grouped one, is compared with its own history, as far back as your metrics are kept. If that is under two weeks, a Sum, a Count or a query on a histogram stays in that state for good, and anything else is compared with every series of the metric. A percentile of a histogram always stays in that state.

Each criteria also says what to do when it matches: change the monitor status, create an alert, or declare an incident. Criteria are checked from top to bottom, and the first one that matches decides.

### Default criteria

A monitor you do not build from a template starts with two criteria:

| Order | Criteria | Matches when | Then |
| --- | --- | --- | --- |
| 1 | Check if _monitor name_ is offline | The first query has no data for the whole window | Marks the monitor **Offline** and declares the incident "_monitor name_ is offline", which resolves itself when the monitor recovers. |
| 2 | Check if _monitor name_ is online | The first query has data | Marks the monitor **Operational**. |

> [!IMPORTANT]
> A value of `0` is data, so a metric that is often zero, such as restarts or errors, does not make the monitor offline. To alert on a value, start from a template or add a criteria with a threshold. When no data arrives at all and no criteria matches, the monitor keeps its status and open incidents stay open: silence is not recovery. The same holds for one resource that goes silent while others report, until it reports again, is archived or has been silent for 24 hours. Time OneUptime itself was not receiving is never no data: a check whose window holds it waits instead, as [When OneUptime Is Not Receiving Data](/docs/monitor/when-oneuptime-is-not-receiving) explains.

## Troubleshooting

:::details The cluster is not in the Docker Swarm Cluster list
Clusters register themselves from the agent's data. Check that the agent is running on a manager node, that `DOCKER_SWARM_CLUSTER_NAME` is set, and that the cluster is listed under **Products → Infrastructure → Docker Swarm → All Clusters**. The [Docker Swarm Agent guide](/docs/telemetry/docker-swarm) has the checks to run on the node.
:::

:::details Only some tasks have metrics
The collector reads the Docker daemon of the node it runs on, so it only sees the tasks on that node. Run the collector on every node with the same `DOCKER_SWARM_CLUSTER_NAME`.
:::

:::details A monitor filtered by service or node finds no data
**Service Name** and **Node Name** match `resource.docker.swarm.service.name` and `resource.docker.swarm.node.name`, which the agent sends from version 0.161.2 of its files on: [upgrade it](/docs/telemetry/docker-swarm#upgrading-the-agent). The node's name comes from `DOCKER_SWARM_NODE_NAME` in each node's `.env`, which the install script writes; on a node set up another way, add it there.
:::

:::details Every task shows as one series
Group by the resource attribute, `resource.container.name`, as the templates do. The bare `container.name` matches nothing, so every task collapses into one series with an empty name.
:::

:::details Node Not Ready or Service Replicas Mismatch never fires
Both read the series the agent's inventory poller sends from version 0.161.3 of its files on, and only from a manager: [upgrade the agent](/docs/telemetry/docker-swarm#upgrading-the-agent), and check that the inventory poller runs on a manager (`docker node ls` must succeed there). The cluster's **Metrics** page shows whether `docker.swarm.node.ready` arrives.
:::

## Next steps

:::cards
- [Docker Swarm Agent](/docs/telemetry/docker-swarm): Install and upgrade the agent this monitor reads.
- [Docker Monitor](/docs/monitor/docker-monitor): Watch the containers of a single Docker host.
- [Incidents](/docs/incidents/index): What happens after a criteria declares an incident.
- [On-Call Schedules](/docs/on-call/schedules): Decide who is paged when a task breaks.
:::
