# Host Monitor

A Host monitor watches one machine — its CPU, memory, disks, load and processes — and tells you when it is saturated or filling up. It reads the `system.*` OpenTelemetry metrics an OpenTelemetry Collector sends from the host, the same data the **Hosts** product shows, so nothing is probed from outside.

:::cards
- [Create the monitor](#create-a-host-monitor): Six steps in the dashboard.
- [Templates](#pre-built-alert-templates): Eleven ready-made alerts for a silent or restarted host, CPU, memory, swap, disk, inodes, load, processes, failed systemd units and stopped Windows services.
- [Metrics](#collected-metrics): The host metrics you can alert on, and their units.
- [Host or Server / VM?](#host-monitor-or-server-vm-monitor): Which of the two machine monitors to use.
- [Several disks](#hosts-with-several-disks): One monitor for every disk, one incident per disk.
:::

## How it works

An OpenTelemetry Collector runs on the host with the `hostmetrics` receiver. Every 30 seconds it reads the host's CPU, memory, disk, network, load and process figures and sends them to OneUptime over OTLP. The first data from a host registers it under **Hosts**.

A Host monitor is tied to one host. Every minute it runs its query over that host's metrics and compares the result with its criteria.

```mermaid title="From a host to an incident"
flowchart TB
    subgraph host["Your host"]
        direction LR
        system["CPU, memory and disks"] --> collector["OpenTelemetry Collector"]
    end
    collector -->|"system metrics over OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"first data"| registered["Host registered"]
    oneuptime --> monitor["Host monitor"]
    monitor -->|"every minute"| criteria{"Criteria met?"}
    criteria -->|"yes"| incident["Incident or alert"]
    criteria -->|"no"| online["Monitor online"]
```

### Host monitor or Server / VM monitor?

OneUptime has two monitors for machines. They can run on the same host.

| | Host monitor | Server / VM monitor |
| --- | --- | --- |
| **Agent** | An OpenTelemetry Collector with the `hostmetrics` receiver | The OneUptime Infrastructure Agent |
| **Data** | `system.*` and `process.*` OpenTelemetry metrics, the same ones the **Hosts** pages chart | A status report the agent pushes to the monitor |
| **Criteria** | Thresholds or anomaly detection on any metric query or formula | Built-in checks such as CPU, memory and disk usage |
| **Setup** | Install the collector; the host registers itself | Create the monitor, then give its secret key to the agent |

Use the Host monitor when the host already sends OpenTelemetry data, or when you want logs and richer metrics from the same collector. See [Server / VM Monitor](/docs/monitor/server-monitor) for the other one.

## Before you begin

- **Run an OpenTelemetry Collector on the host** with the `hostmetrics` receiver. The quickest way is [Hosts](/docs/telemetry/hosts): one command installs the collector, and OneUptime configures it. [Host OpenTelemetry Collector](/docs/telemetry/host-otel-collector) covers Linux, macOS and Windows, and **Products → Infrastructure → Hosts → Documentation** gives a ready-made configuration.
- **Turn on the utilization metrics.** `system.cpu.utilization`, `system.memory.utilization` and `system.filesystem.utilization` are optional in the receiver, and the CPU, memory and filesystem templates need them. The dashboard's configuration turns them on.
- **Check the host is registered.** It appears under **Products → Infrastructure → Hosts → All Hosts**, named after its `host.name`, once its first data arrives.

## Create a Host monitor

:::steps
### Start a new monitor

Go to **Monitors** and click **Create Monitor**.

### Pick Host

Under **Monitor Type**, click **More monitor types** and pick **Host** under **Infrastructure**. Enter a **Name** — it is used in incident and alert titles — and click **Next**.

### Choose the host

Under **Host Monitor Configuration**, pick the machine from **Host**. Every host that has sent data is in the list. Once picked, a line under the field says whether data is arriving. **Add Host** opens setup steps with your keys filled in, which wait for the first data.

### Choose what to watch

A new monitor starts on **Host Stopped Reporting**, under **What to alert on**. To watch something else:

- **Change** — pick another [template](#pre-built-alert-templates). It sets the metric, aggregation, time range and thresholds, and replaces the criteria below with its own. You can still change the **Time Range**.
- **Custom Metric** (under **More fields**) — pick one metric from **Host Metric**, then set **Aggregation** and **Time Range**.
- **Advanced** (under **More fields**) — build queries and formulas yourself under **Select Metrics**, for example a filter on `state` or a group-by on `mountpoint`.

### Check the criteria

Open each criteria under **Criteria** and check its **Metric**, **Aggregation**, **Condition** and **Threshold**. A template fills these in. With **Custom Metric** or **Advanced**, the monitor starts with the [default criteria](#default-criteria), which only notice the metric sending no data, so set your own threshold.

### Create the monitor

Click **Create Monitor**. OneUptime opens the monitor's page and evaluates it every minute. Incidents and alerts it raises are also listed on the host's **Incidents** and **Alerts** pages.
:::

> [!TIP]
> To set up several templates at once, open the host from **Products → Infrastructure → Hosts** and go to **Recommendations**. Pick the templates you want, choose who is paged, and OneUptime creates one monitor per template.

## Monitor settings

| Field | Tab | What it does |
| --- | --- | --- |
| **Host** | All | Required. Scopes every query to the host's `resource.host.name`. |
| **Host Metric** | Custom Metric | One metric from the [catalog](#collected-metrics), grouped as CPU, memory, disk, network, load and processes. |
| **Aggregation** | Custom Metric | How samples are combined: **Average**, **Maximum**, **Minimum**, **Sum** or **Count**. Starts at the metric's usual aggregation. |
| **Time Range** | All | The rolling window the query reads, from **Past 1 Minute** to **Past 365 Days**. A new monitor starts at **Past 1 Minute**; templates set their own. |
| **Select Metrics** | Advanced | The query builder: **Metric**, **Aggregate by**, **Filter by attributes**, **Group by**, plus **Add Metric** and **Add Formula** to combine queries. |

## Pre-built Alert Templates

The **What to alert on** list offers eleven templates. Each builds a complete monitor: a query, a criteria that fires and one that recovers. Thresholds are starting points you can edit.

A criteria fires only when the condition holds for every minute of its window, and recovers 10% past the threshold so a value hovering at the line does not flap.

| Template | Severity | Watches | Fires when | Recovers when |
| --- | --- | --- | --- | --- |
| Host Stopped Reporting | Critical | `system.memory.usage`, Count, past 10 minutes | No data for the whole window | Data arrives again |
| Host Restarted | Warning | `system.uptime`, Min, past 5 minutes | Any value is below 600 (ten minutes) | Every value is at or above 660 |
| High CPU Utilization | Warning | `system.cpu.utilization` for the `user` and `system` states, added and shown as a percentage, past 5 minutes | Above 80% | At or below 72% |
| High Memory Utilization | Warning | `system.memory.utilization` for the `used` state, as a percentage, past 5 minutes | Above 85% | At or below 76.5% |
| High Swap Usage | Warning | `system.paging.usage` for the `used` and `free` states, used over used plus free, as a percentage, past 5 minutes | Above 80% | At or below 72% |
| High Filesystem Usage | Critical | `system.filesystem.utilization`, Max per `mountpoint` and `device`, as a percentage, past 5 minutes | Above 90% | At or below 81% |
| Running Out of Inodes | Critical | `system.filesystem.inodes.usage` for the `used` and `free` states, used over used plus free, per `mountpoint` and `device`, as a percentage, past 5 minutes | Above 90% | At or below 81% |
| High Load Average (1m) | Warning | `system.cpu.load_average.1m`, Avg, past 5 minutes | Above 4 | At or below 3.6 |
| High Process Count | Warning | `system.processes.count`, Max, past 5 minutes | Above 2000 | At or below 1800 |
| Systemd Unit Failed | Warning | `systemd.unit.state` with `systemd.unit.active_state = failed`, Max per `resource.systemd.unit.name`, past 5 minutes | Above 0 | At or below 0 |
| Windows Service Stopped | Warning | `windows.service.status` with `startup_mode = auto_start`, Max per `name`, past 5 minutes | Not 4 (running) | At 4 |

**Severity** is the label the picker shows. The incident and alert a template creates start on your project's most severe incident and alert severity; change them in the criteria.

- **Host Stopped Reporting** fires when nothing arrives from the host for ten minutes: the machine is down or unreachable, or its collector stopped, lost its route to OneUptime or had its token revoked. It resolves when data comes back. When data stops, the other templates have nothing to compare and keep their last status, so this is the one that tells you. For a host that a [probe reads](/docs/telemetry/hosts-agentless) less often than every 5 minutes, it fires once two readings in a row are missing, and a check between two readings changes nothing.
- **Host Restarted** fires on the first report after a boot: the host has been up for less than ten minutes. It reads `system.uptime` from the collector's `system` scraper, which OneUptime's default configs turn on, and resolves on its own about a quarter of an hour after the boot, once every value of its five-minute window reads eleven minutes or more. A host that is down raises **Host Stopped Reporting** instead.
- **CPU** is busy time (`user` plus `system`), the same figure the host's **Overview** charts. Iowait and steal are left out.
- **Memory** excludes buffers and page cache, so a host that is mostly cache does not trip it.
- **Swap** is used swap over used plus free, across every swap device, as `free` and `swapon` print it. A host without swap reports none and never fires.
- **Filesystem** opens one incident per mount. Read-only pseudo-filesystems, such as snap `squashfs` mounts or macOS `devfs`, are always 100% full: OneUptime's collector configs leave them out of the `filesystem` scraper with `exclude_fs_types`, and a config of your own needs the same.
- **Inodes** opens one incident per mount, like **Filesystem**. Once a filesystem runs out of inodes nothing can create a file there, however much space is free. A filesystem with no inode table of its own, such as btrfs, reports none and never fires.
- **Load average** is a raw run-queue length, not divided by the number of cores: 4 is saturation on a 2-core host and routine on a 32-core one, so raise it on large hosts.
- **Process count** compares the largest single process state (`running`, `sleeping`, …), not the host's total, so it will not match a process listing. The processes scraper reports on Linux, macOS and BSD, not on Windows.
- **Systemd Unit Failed** opens one alert per systemd service in the `failed` state, from the collector's `systemd` receiver, which OneUptime's default config reads on Linux hosts with systemd. It resolves when the unit runs again, or once `systemctl reset-failed` clears it.
- **Windows Service Stopped** opens one alert per service with the startup type **Automatic** that has not run for five minutes, from the collector's `windows_service` receiver, which OneUptime's default config reads on Windows hosts. It resolves when the service runs again, or is set to **Manual** or **Disabled**. Services that stop by themselves, such as updaters, are left out: the monitor's filter on `name` lists them, and takes any other that you do not want to hear of.

## Android devices

A host whose OS is Android, such as a kiosk or a POS terminal that runs the [Android agent](/docs/telemetry/android-agent), is offered templates of its own, which read what the agent sends, with Host Stopped Reporting, Host Restarted and High Memory Utilization. It is not offered the templates over what a device never sends, such as swap, inodes, load or systemd units.

| Template | Severity | Watches | Fires when | Recovers when |
| --- | --- | --- | --- | --- |
| Device Unplugged | Warning | `android.battery.plugged`, Max, past 10 minutes | The device runs on its battery for the whole window | It is on power again |
| Low Battery | Warning | `hw.battery.charge`, Min, as a percentage, past 5 minutes | Below 20% | At or above 20% |
| Device Overheating | Warning | `android.thermal.status`, Max, past 5 minutes | 3 (severe) or worse | Below 3 |
| Restart Loop | Critical | `android.boot.recent_count`, Max, past hour | Any value is 3 or more | Every value is below 3 |
| Storage Nearly Full | Critical | `system.filesystem.utilization`, Max per `mountpoint`, as a percentage, past 5 minutes | Above 90% | At or below 90% |
| Security Patch Out of Date | Warning | `android.os.security_patch.age`, the days since the device's security patch level, Min, past hour | More than 90 days old for the whole window | A reading of 90 days or fewer, once the device is updated |
| High CPU Utilization | Warning | `system.cpu.utilization` for the `idle` state, busy as 1 minus idle, as a percentage, past 5 minutes | Above 80% | At or below 80% |

High CPU Utilization is offered once the device reports CPU use, which on Android 8 and later takes the agent being its device owner. An Android device's alert starts with adb commands to run first, such as `adb shell dumpsys battery`, `adb shell getprop sys.boot.reason` or `adb shell getprop ro.build.version.security_patch`, rather than a server's shell commands.

## Collected Metrics

The **Host Metric** list offers these metrics. Each carries `resource.host.name`, which is how the monitor scopes its queries to one host. Picked there, CPU counts the `user` state, memory and filesystem usage the `used` state, and filesystems and processes give one series per mount and status.

> [!IMPORTANT]
> The utilization metrics are a ratio from 0 to 1, not a percentage: use `0.8` for 80% in a threshold on the raw metric. The templates convert to a percentage with a formula, so their thresholds read 80, 85 and 90.

### CPU

| Metric | Unit | Description |
| --- | --- | --- |
| `system.cpu.utilization` | ratio | Share of CPU time spent in each `state` (`user`, `system`, `idle`, …). Filter on `state`: an average across every state never reaches a useful threshold. |
| `process.cpu.utilization` | ratio | CPU utilization of each process on the host. |

### Memory

| Metric | Unit | Description |
| --- | --- | --- |
| `system.memory.utilization` | ratio | Share of physical memory in each `state` (`used`, `free`, `cached`, …). Filter on `state = used` for memory in use. |
| `system.memory.usage` | bytes | Memory usage in bytes. |

### Disk

| Metric | Unit | Description |
| --- | --- | --- |
| `system.filesystem.utilization` | ratio | Share of each filesystem's capacity in use, per `mountpoint` and `device`. |
| `system.filesystem.usage` | bytes | Filesystem usage in bytes. |

### Network

| Metric | Unit | Description |
| --- | --- | --- |
| `system.network.io` | bytes | Bytes received and sent. A lifetime counter. |

### Load

| Metric | Unit | Description |
| --- | --- | --- |
| `system.cpu.load_average.1m` | count | Load average over the last minute. |
| `system.cpu.load_average.5m` | count | Load average over the last 5 minutes. |
| `system.cpu.load_average.15m` | count | Load average over the last 15 minutes. |

### Processes

| Metric | Unit | Description |
| --- | --- | --- |
| `system.processes.count` | count | Processes on the host, one series per process `status`. |

The query builder in **Advanced** lists every metric the host sends, not only these.

## Criteria

A criteria compares one of the monitor's queries or formulas with a threshold. A Host monitor's criteria have no **Filter Type**: every rule checks the metric value, with these fields.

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

## Hosts with several disks

One Host monitor covers every disk the host reports. The High Filesystem Usage and Running Out of Inodes templates group their query by `mountpoint` and `device`, so the monitor checks each disk on its own and opens one incident per disk: a second disk filling up is not hidden behind the first one's open incident.

| Where | What it shows for each disk |
| --- | --- |
| The monitor's **Metrics** | One line per disk, named after its `mountpoint` and `device`. |
| The monitor's **Overview** | **Series** lists each disk the last check read: its latest value, the criteria it meets and its open incident or alert. |
| **Monitoring Logs** | **Observed** counts the series each check read: one per disk. |
| **Incidents** and **Alerts** | One per disk, naming the disk's mount and device. |
| The host's **Filesystems** | Every disk the collector reports, whatever your monitors watch. |

Each criteria is checked for each disk:

- While a disk's incident is open, the criteria that opened it opens no other for that disk. Another disk that meets it opens its own.
- A disk that meets two criteria on the same metric, such as one above 98% and one above 90%, gets one incident, from the first of them in the list. Put the stricter one first. Criteria on different metrics each open their own for the disk.
- A disk's incident resolves when that disk stops meeting the criteria that opened it, whatever the other disks do.
- The monitor has one status. A criteria that changes it to another status, such as **Offline**, sets it as soon as one disk meets it. The criteria that brings the monitor back to its **Default Monitor Status** waits for the disks that met such a criteria, and matches once each of them meets it, whatever the other disks do. So a disk that drops from 96% to 89% keeps the monitor **Offline** until it is at or below 81%, the 10% recovery margin, even though its incident resolves once it is no longer above 90%. **Series** shows that disk as **Keeps the status**. A disk that is no longer reported stops keeping the status.

To watch only some disks, open **Advanced** and add a **Filter by attributes** on `mountpoint` to the query under **Select Metrics**: **is any of** the disks to watch, or **is none of** the disks to leave out. Keep the **Group by**, and write each disk as **Filesystems** shows it, such as `C:` or `/var`. To stop collecting a disk at all, so it also leaves the host's pages, set `include_mount_points` or `exclude_mount_points` on the collector's `filesystem` scraper ([Host metrics](/docs/telemetry/host-otel-collector#host-metrics)).

## Troubleshooting

:::details The host is not in the Host list
Hosts register themselves from the collector's data, which needs a `host.name` and the host's OS type — both come from the collector's `resourcedetection` processor. Check that the collector is running and that the host is listed under **Products → Infrastructure → Hosts → All Hosts**. [Host OpenTelemetry Collector](/docs/telemetry/host-otel-collector) covers the configuration.
:::

:::details A CPU or memory threshold never fires
The utilization metrics are ratios that top out at `1.0`, so a hand-written threshold of `80` is never crossed: use `0.8`, or start from a template, which converts to a percentage. Also filter on `state` — `user` and `system` for CPU, `used` for memory. An average across every state stays near 1 divided by the number of states.
:::

:::details Incidents fire for the wrong host
The monitor scopes every query with `resource.host.name` equal to the host you picked. Hosts that report the same `host.name` collapse into one series, so give each host a unique name.
:::

:::details High Filesystem Usage fires for a mount that is always full
Read-only pseudo-filesystems, such as snap `squashfs` loop mounts under `/snap` or macOS `devfs`, are 100% full by design and never recover. The configs OneUptime runs and hands out leave them out with `exclude_fs_types`; a config of your own, or a Collector Config made before they did, needs the same: copy it from [Host metrics](/docs/telemetry/host-otel-collector#host-metrics). Leave out another always-full mount, such as a mounted `.dmg`, with `exclude_mount_points`.
:::

:::details High Filesystem Usage shows one series on a host with several disks
The query has no **Group by**. Each check then reads the fullest disk only, and one incident speaks for every disk: the monitor's **Metrics** draws one line named after the query, and **Observed** in **Monitoring Logs** counts data points instead of series. On the monitor's **Criteria**, click **Edit Criteria**, open **Advanced** under **More fields**, and set **Group by** on the query under **Select Metrics** to `mountpoint` and `device`. Picking the template again under **What to alert on** sets it too, but replaces your criteria with the template's. At the next check, each disk above the threshold opens its own incident, and the one open for the whole monitor resolves if its criteria auto-resolves incidents.
:::

## Next steps

:::cards
- [Hosts Without an Agent](/docs/telemetry/hosts-agentless): Monitor Linux, Windows, SNMP, or bare-metal BMC hosts from a probe without an agent.
- [Host OpenTelemetry Collector](/docs/telemetry/host-otel-collector): Install and configure the collector this monitor reads.
- [Server / VM Monitor](/docs/monitor/server-monitor): The agent-push monitor for machines.
- [Metrics Monitor](/docs/monitor/metrics-monitor): Alert on any metric, across hosts and services.
- [Incidents](/docs/incidents/index): What happens after a criteria declares an incident.
:::
