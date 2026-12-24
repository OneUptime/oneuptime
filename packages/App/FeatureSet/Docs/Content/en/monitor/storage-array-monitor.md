# Storage Array Monitor

A storage array monitor watches one storage array and tells you when the array raises an alert of its own, runs out of space, slows down, loses hardware or a host path, or falls behind on replication. It works with Pure Storage FlashArray, Pure Storage FlashBlade and NetApp ONTAP (Amazon FSx for NetApp ONTAP included), and reads the metrics the OneUptime Storage Array Agent collects: Pure's `purefa_*` and `purefb_*` series, and the `netapp_*` series NetApp Harvest reads from an ONTAP cluster.

It also works with Dell PowerStore (`dell.powerstore`), from Dell's `powerstore_*` series.

It also works with Dell PowerScale (`dell.powerscale`), from Dell's `powerscale_*` series.

It also works with HPE 3PAR / Primera / Alletra (`hpe.3par`), from OneUptime's `hpewsapi_*` series read over HPE's Web Services API.

It also works with HPE Alletra 6000 / Nimble (`hpe.nimble`), from OneUptime's `hpenimble_*` series read over the Nimble OS REST API.

:::cards
- [Create the monitor](#create-a-storage-array-monitor): Six steps in the dashboard.
- [Templates](#pre-built-alert-templates): Ready-made alerts, one incident per volume, host, appliance or component.
- [How Pure's series work](#how-pures-series-are-shaped): One metric name, many figures. ONTAP's [have a section of their own](#how-ontaps-series-are-shaped).
- [Metrics](#collected-metrics): Every series the monitor can alert on.
:::

## How it works

The OneUptime Storage Array Agent runs on a machine that can reach the array's management interface. It reads the array's metrics with a read-only API token (a PowerScale's over SNMP, with a read-only community or SNMPv3 user), labels them with the array's name, `storage.array.name`, and its platform, `storage.system`, and sends them to OneUptime over OTLP. The first data registers the array.

A Dell PowerMax (`dell.powermax`) needs no agent: a OneUptime probe logs in to Unisphere for PowerMax with a read-only account every 5 minutes and sends every array it manages the same way, named after its Symmetrix ID until you rename it ([Dell PowerMax](/docs/telemetry/storage-arrays#dell-powermax)). HPE 3PAR / Primera / Alletra (`hpe.3par`) over WSAPI with a `browse` user ([HPE 3PAR / Primera / Alletra](/docs/telemetry/storage-arrays#hpe-3par-primera-alletra)) and HPE Alletra 6000 / Nimble (`hpe.nimble`) over the Nimble OS REST API with a `guest` user ([HPE Alletra 6000 / Nimble](/docs/telemetry/storage-arrays#hpe-alletra-6000-nimble)) work the same way.

A storage array monitor is tied to one array. Every minute it runs its query over that array's metrics and compares the result with its criteria.

```mermaid title="From a storage array to an incident"
flowchart TB
    subgraph site["Your network"]
        direction LR
        array["FlashArray or FlashBlade"] --> agent["OneUptime Storage<br/>Array Agent"]
    end
    agent -->|"purefa and purefb<br/>metrics over OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"first data"| registered["Array registered"]
    oneuptime --> monitor["Storage array monitor"]
    monitor -->|"every minute"| criteria{"Criteria met?"}
    criteria -->|"yes"| incident["Incident or alert"]
    criteria -->|"no"| online["Monitor online"]
```

## Before you begin

- **Install the Storage Array Agent** where it can reach the array over HTTPS, with the API token of a user that has the array's **readonly** role. The [Storage Array Agent guide](/docs/telemetry/storage-arrays) covers the user, the token and the install, through `ONEUPTIME_URL`, `ONEUPTIME_INGESTION_KEY`, `STORAGE_ARRAY_NAME`, and the array's address and token (`PURE_FA_ENDPOINT` and `PURE_FA_API_TOKEN`, or `PURE_FB_ENDPOINT` and `PURE_FB_API_TOKEN`), or for ONTAP the cluster's address and a read-only REST user (`NETAPP_ONTAP_ENDPOINT`, `NETAPP_ONTAP_USERNAME` and `NETAPP_ONTAP_PASSWORD`).
- **Check the array is registered.** It appears under **Products → Infrastructure → Storage Arrays → All Storage Arrays**, named after the agent's `STORAGE_ARRAY_NAME`, about a minute after the first scrape.
- **For a Dell PowerMax, HPE 3PAR / Primera / Alletra or HPE Alletra 6000 / Nimble**, connect the server or array under **Products → Infrastructure → Storage Arrays → Connections** instead, as [Dell PowerMax](/docs/telemetry/storage-arrays#dell-powermax), [HPE 3PAR / Primera / Alletra](/docs/telemetry/storage-arrays#hpe-3par-primera-alletra) and [HPE Alletra 6000 / Nimble](/docs/telemetry/storage-arrays#hpe-alletra-6000-nimble) explain.

## Create a storage array monitor

:::steps
### Start a new monitor

Go to **Monitors** and click **Create Monitor**.

### Pick Storage Array

Under **Monitor Type**, click **More monitor types** and pick **Storage Array** under **Infrastructure**, or type `storage` in the search box. Enter a **Name** - it is used in incident and alert titles - and click **Next**.

### Choose the array

Under **Storage Array Monitor Configuration**, pick the array from **Storage Array**. Every array that has sent data is in the list. Its platform decides which metrics and templates the form offers. Once picked, a line under the field says whether data is arriving. **Add Storage Array** opens setup steps with your keys filled in, which wait for the first data.

### Choose what to watch

A new monitor starts on **Array Stopped Reporting**, under **What to alert on**. To watch something else:

- **Change** - pick another [template](#pre-built-alert-templates). It sets the metric, the label filters, the aggregation, the time range and the thresholds, and replaces the criteria below with its own. You can still change the **Time Range**.
- **Custom Metric** (under **More fields**) - pick one metric from **Storage Array Metric**, then set **Aggregation** and **Time Range**. The [filters](#monitor-settings) narrow it to one volume, host, pod, component, file system or bucket.
- **Advanced** (under **More fields**) - build queries and formulas yourself under **Select Metrics**, for example the used capacity as `purefa_array_space_bytes` filtered to `space=capacity` minus the same metric filtered to `space=empty`. Use **Group by** an object's label to judge each object on its own.

### Check the criteria

Open each criteria under **Criteria** and check its **Metric**, **Aggregation**, **Condition** and **Threshold**. A template fills these in. With **Custom Metric** or **Advanced**, the monitor starts with the [default criteria](#default-criteria), which only notice the metric sending no data, so set your own threshold.

### Create the monitor

Click **Create Monitor**. OneUptime opens the monitor's page and evaluates it every minute. Incidents and alerts it raises are also listed on the array's **Incidents** and **Alerts** pages.
:::

> [!TIP]
> To set up several templates at once, open the array from **Products → Infrastructure → Storage Arrays** and go to **Recommendations**. Pick the templates you want, choose who is paged, and OneUptime creates one monitor per template.

## Monitor settings

| Field | Tab | What it does |
| --- | --- | --- |
| **Storage Array** | All | Required. Scopes every query to `resource.storage.array.name`, so two arrays that both have a volume called `vol-01` never mix. |
| **Volume** | Custom Metric, Advanced | One volume: on a FlashArray by the `name` label, such as `vol-db-01` (a volume in a pod or a volume group is named `pod::volume` or `group/volume`); on ONTAP by the `volume` label, which two SVMs can share; on a PowerMax by the `volume` label, its device ID such as `00847`; on HPE 3PAR / Primera / Alletra and HPE Alletra 6000 / Nimble by the `volume` label. |
| **Host** | Custom Metric, Advanced | FlashArray, HPE 3PAR / Primera / Alletra and HPE Alletra 6000 / Nimble. One host or initiator group as the array knows it, by the `host` label, such as `esxi-01`. |
| **Pod** | Custom Metric, Advanced | FlashArray only. One ActiveCluster or ActiveDR pod, by the `name` label, or `local_pod` on replica link series. |
| **Hardware Component** | Custom Metric, Advanced | One hardware component, such as `CH0.BAY1` or `CT0`: the `component_name` label on a FlashArray, `name` on a FlashBlade, on ONTAP the label its series names it by (`node`, `disk`, `shelf` or `port`), and `component` on a PowerMax (a director such as `FA-1D` or a port such as `FA-1D:4`), HPE 3PAR / Primera / Alletra (a node, physical drive or `node:slot:port` port) and HPE Alletra 6000 / Nimble (a controller, physical drive, shelf or port). On a PowerScale, a node by its `node` label, such as `ps-prod-2`. |
| **File System** | Custom Metric, Advanced | FlashBlade and PowerScale. One file system by the `name` label on a FlashBlade; one quota by the `quota` label on a PowerScale, such as `/ifs/data/home`. |
| **Bucket** | Custom Metric, Advanced | FlashBlade only. One object store bucket, by the `name` label. |
| **Storage Array Metric** | Custom Metric | One metric from the [catalog](#collected-metrics). The form adds the label filter that gives it its meaning, and groups it by the object it describes, so each volume, host or component is judged on its own. |
| **Aggregation** | Custom Metric | How samples are combined: **Average**, **Maximum**, **Minimum**, **Sum** or **Count**. Starts at the metric's usual aggregation. |
| **Time Range** | All | The rolling window the query reads, from **Past 1 Minute** to **Past 365 Days**. A new monitor starts at **Past 5 Minutes**; a custom metric of a file system or bucket at **Past 15 Minutes**; templates set their own. |
| **Select Metrics** | Advanced | The query builder: **Metric**, **Aggregate by**, **Filter by attributes**, **Group by**, plus **Add Metric** and **Add Formula** to combine queries. |

The agent reads the array endpoint every 60 seconds, and volumes, hosts and pods every 2 minutes, so a 5-minute window always holds a sample. It reads a FlashBlade's file systems and buckets every 5 minutes, hence 15, and FlashArray directories every 30 minutes: give a directory monitor a 60-minute window. On ONTAP, Harvest reads the cluster's performance every minute and its configuration, state and EMS events every 3 minutes, so a 5-minute window always holds a sample. It polls a PowerScale cluster and each of its nodes every 60 seconds and its quotas every 5 minutes: give a quota monitor a 15-minute window.

It reads a PowerStore every 5 minutes, and its cluster's state every 60 seconds: give a PowerStore monitor a window of 15 minutes.

## How Pure's series are shaped

Pure puts several figures on **one** metric name and tells them apart with a label:

- **`dimension`** on the performance series. `purefa_array_performance_latency_usec` carries the read latency (`usec_per_read_op`), the write latency (`usec_per_write_op`), the mirrored write latency, and the SAN, queue, QoS and service time of each. Always filter on one `dimension`: an average across them mixes a 200 µs read latency with a queue figure.
- **`space`** on the capacity series: `capacity`, `empty`, `snapshots`, `total_provisioned`, `total_physical`, `available_ratio` and more.

Several series carry their state in a **label**, with a value that is always 1:

| Series | State label | One series per |
| --- | --- | --- |
| `purefa_alerts_open` | `severity`, with `summary`, `code` and `component_type` | Open alert |
| `purefa_hw_component_status` | `component_status` | Hardware component |
| `purefa_host_connectivity_info` | `status`, with `details` | Host |
| `purefa_drive_capacity_bytes` | `component_status` (the value is the drive's capacity) | Drive |

A series filtered to a bad state exists only while something is in that state, so no series means healthy. That is why **Max above 0 fires and 0 recovers** is the right shape for them, and how the templates are built: their recover criteria count a missing series as zero. With no series left at all, such a template recovers only if `purefa_info`, `purefb_info` or `powermax_array_info` arrived in the same window, so an array that stopped reporting closes nothing.

A PowerMax's series hold one figure each, named for it: `powermax_array_response_time_usec` tells reads from writes with `operation`. Its state series exist only while something is wrong, the same way: `powermax_alert_open` while Unisphere has an alert open, `powermax_director_offline` while a director is not online, `powermax_port_offline` while a port someone relies on is down, and `powermax_srdf_group_not_healthy` while an SRDF group is suspended or offline.

In monitor filters and group-by keys, the agent's attributes start with `resource.` (`resource.storage.array.name`, `resource.storage.system`), while Pure's own labels do not (`name`, `host`, `component_name`, `dimension`, `space`, `severity`), nor do PowerMax's (`storage_group`, `volume`, `director`, `port_id`, `srdf_group`) or PowerScale's (`node`, `quota`, `drive`, `protocol`).

## How PowerStore's series are shaped

Dell's exporter writes one figure per metric name, so a PowerStore series needs no label filter. Its labels name the object: `appliance_id` an appliance, `name` a part, volume or file system, and `volume_id`, `fc_port_id`, `eth_port_id`, `nas_id` or `volume_group_id` the object of a performance series. Its state series are 1 while healthy and 0 otherwise, so the templates fire below 1. Its own alerts arrive by syslog, and their templates, Logs monitors, are listed after its table below.

## How ONTAP's series are shaped

NetApp Harvest names each series `netapp_<object>_<counter>` and names the object by its labels: a volume by `volume` within its `svm`, an aggregate by `aggr`, a LUN by `lun` within its `volume` and `svm`, a node by `node`, a disk by `disk`, a shelf by `shelf`, a SnapMirror relationship by `destination_location`. Latencies are microseconds per operation, `_ops` operations per second, `_data` bytes per second.

ONTAP's states come three ways:

| Series | State | One series per |
| --- | --- | --- |
| `netapp_*_new_status` | 1 healthy, online, up or running, 0 not | Object, on every poll |
| `netapp_health_*_alerts` | Value 1, with `severity` (`error` or `warning`) and why in its labels | Open problem: a broken disk, a shelf fault, a node that cannot take over its partner, a port down, a system health alert |
| `netapp_ems_events` | Value 1, with `message`, `severity` and the event's parameters | EMS event, for the one poll that collected it; a paired event's clearing is exported once more as 0 |

A state as a number fires when every reading of the window is below 1, and recovers once a reading is 1 again. An open problem fires while its series is there and recovers once it is gone, as long as `netapp_cluster_new_status` still arrives, so a stopped agent closes nothing. An EMS event fires on its one reading and stays open while it is in the template's hour; it recovers when an hour passes without another.

## Pre-built Alert Templates

OneUptime ships 122 templates — 12 for FlashArray, 8 for FlashBlade, 16 for PowerStore, 31 for ONTAP, 13 for PowerMax, 13 for PowerScale, 15 for 3PAR / Primera / Alletra and 14 for Alletra 6000 / Nimble — and the **What to alert on** list offers the ones for the array's platform. Each builds a complete monitor: the metric query, its label filters, a group-by on the object's own label, a criteria that fires and one that recovers. Thresholds are starting points you can edit.

A criteria fires only when the condition holds for **every** value in its window, except an ONTAP EMS template's: Harvest exports an event for one poll, so one reading is enough. A monitor that fired on a capacity, latency, lag or ratio threshold recovers only 10% past it, so a value hovering at the threshold does not flap. The alert, hardware and connectivity templates fire once a state has shown for their whole 5-minute window, and recover about 5 minutes after it clears.

### FlashArray

| Template                       | Category     | Severity | Watches                                                                                         | Fires when                                                                                                                                       |
| ------------------------------ | ------------ | -------- | ----------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------ |
| Array Stopped Reporting        | Availability | Critical | `purefa_info`, Count, past 10 minutes                                                           | No data for the whole window — the Storage Array Agent stopped, lost its route to OneUptime or had its token revoked, or the array stopped answering it; recovers when data arrives again |
| Critical Array Alert           | Array Health | Critical | `purefa_alerts_open` filtered to `severity=critical`, Max per `summary`, past 5 minutes        | > 0 — the array has an open critical alert (a failed component, a capacity emergency, a replication failure). One incident per alert; recovers when the alert closes |
| Warning Array Alert            | Array Health | Warning  | `purefa_alerts_open` filtered to `severity=warning`, Max per `summary`, past 5 minutes         | > 0 — the array has an open warning alert. One incident per alert; recovers when the alert closes                                               |
| Capacity Above 80%             | Capacity     | Warning  | `purefa_array_space_utilization`, Max, past 15 minutes                                          | > 80 — Pure's own first capacity threshold; recovers at ≤ 72                                                                                     |
| Capacity Above 90%             | Capacity     | Critical | `purefa_array_space_utilization`, Max, past 5 minutes                                           | > 90 — the array is close to refusing writes; recovers at ≤ 81                                                                                   |
| High Read Latency              | Performance  | Warning  | `purefa_array_performance_latency_usec` filtered to `dimension=usec_per_read_op`, Avg, past 10 minutes  | > 5000 µs (5 ms) — FlashArray reads normally complete well under 1 ms; recovers at ≤ 4500                                                        |
| High Write Latency             | Performance  | Warning  | `purefa_array_performance_latency_usec` filtered to `dimension=usec_per_write_op`, Avg, past 10 minutes | > 5000 µs (5 ms); recovers at ≤ 4500                                                                                                             |
| Hardware Component Failed      | Hardware     | Critical | `purefa_hw_component_status` filtered to `component_status=critical`, Max per `component_name`, past 5 minutes | > 0 — a controller, power supply, fan, bay or port is critical and redundancy is gone. One incident per component; recovers when it reports ok |
| Hardware Component Degraded    | Hardware     | Warning  | `purefa_hw_component_status` filtered to `component_status=degraded`, Max per `component_name`, past 5 minutes | > 0 — a component is degraded. One incident per component; recovers when it reports ok                                                     |
| Drive Failed                   | Hardware     | Critical | `purefa_drive_capacity_bytes` filtered to `component_status=failed`, Max per `component_name`, past 5 minutes | > 0 — a DirectFlash module or SSD failed and the array rebuilds onto the others. One incident per drive; recovers when it is replaced          |
| Host Lost Redundant Paths      | Hosts        | Warning  | `purefa_host_connectivity_info` filtered to `status=critical`, Max per `host`, past 5 minutes  | > 0 — the host reaches the array through one controller or none; a controller failover would take its storage offline. One incident per host; recovers when its paths are back |
| Replication Lag Above 1 Minute | Replication  | Warning  | `purefa_pod_replica_links_lag_max_msec`, Max per `local_pod`, past 10 minutes                   | > 60000 ms (60 s) — a failover now would lose more recent writes than planned. One incident per pod; recovers at ≤ 54000                         |

### FlashBlade

| Template                     | Category     | Severity | Watches                                                                                                        | Fires when                                                                                                          |
| ---------------------------- | ------------ | -------- | -------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------- |
| Array Stopped Reporting      | Availability | Critical | `purefb_info`, Count, past 10 minutes                                                                          | No data for the whole window — the agent, its exporter or the FlashBlade stopped answering; recovers when data arrives again |
| Critical Array Alert         | Array Health | Critical | `purefb_alerts_open` filtered to `severity=critical`, Max per `summary`, past 5 minutes                       | > 0 — the FlashBlade has an open critical alert. One incident per alert; recovers when the alert closes              |
| Warning Array Alert          | Array Health | Warning  | `purefb_alerts_open` filtered to `severity=warning`, Max per `summary`, past 5 minutes                        | > 0 — the FlashBlade has an open warning alert. One incident per alert; recovers when the alert closes              |
| Capacity Above 80%           | Capacity     | Warning  | `purefb_array_space_utilization` filtered to `type=array`, Max, past 15 minutes                               | > 80; recovers at ≤ 72                                                                                              |
| Capacity Above 90%           | Capacity     | Critical | `purefb_array_space_utilization` filtered to `type=array`, Max, past 5 minutes                                | > 90 — writes fail for every client when it fills; recovers at ≤ 81                                                 |
| Hardware Component Unhealthy | Hardware     | Critical | `purefb_hardware_health`, Min per `name`, past 5 minutes                                                       | < 1 — a blade, fabric module, power supply or fan is not healthy (an unused slot reports 2). One incident per component; recovers at ≥ 1 |
| High Read Latency            | Performance  | Warning  | `purefb_array_performance_latency_usec` filtered to `dimension=usec_per_read_op` and `protocol=all`, Avg, past 10 minutes | > 10000 µs (10 ms) across all protocols; recovers at ≤ 9000                                            |
| File System Near Full        | File Systems | Warning  | `purefb_file_systems_space_bytes` filtered to `space=available_ratio`, Min per `name`, past 15 minutes        | < 0.1 — less than 10% of a file system's provisioned size is left. One incident per file system; recovers at ≥ 0.11 |

### PowerStore

| Template | Category | Severity | Watches | Fires when |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | Availability | Critical | `powerstore_cluster`, Count, past 10 minutes | No data for the whole window — the agent, Dell's exporter or the cluster stopped answering; recovers when data arrives again |
| Capacity Above 80% | Capacity | Warning | `powerstore_cap_physical_used_percent`, Max per `appliance_id`, past 15 minutes | > 80 — an appliance's capacity is filling; recovers at ≤ 72 |
| Capacity Above 90% | Capacity | Critical | `powerstore_cap_physical_used_percent`, Max per `appliance_id`, past 15 minutes | > 90 — an appliance is close to refusing writes; recovers at ≤ 81 |
| High Read Latency | Performance | Warning | `powerstore_perf_avg_read_latency`, Avg per `appliance_id`, past 15 minutes | > 5000 µs (5 ms); recovers at ≤ 4500 |
| High Write Latency | Performance | Warning | `powerstore_perf_avg_write_latency`, Avg per `appliance_id`, past 15 minutes | > 5000 µs (5 ms); recovers at ≤ 4500 |
| Drive Failed | Hardware | Critical | `powerstore_hardware_drive_state`, Min per `name`, past 10 minutes | < 1 — a drive failed or was removed; recovers at ≥ 1 |
| Node Unhealthy | Hardware | Critical | `powerstore_hardware_node_state`, Min per `name`, past 10 minutes | < 1 — a node is not Healthy; recovers at ≥ 1 |
| Power Supply Unhealthy | Hardware | Warning | `powerstore_hardware_power_supply_state`, Min per `name`, past 10 minutes | < 1 — a power supply failed or lost power; recovers at ≥ 1 |
| Fan Unhealthy | Hardware | Warning | `powerstore_hardware_fan_state`, Min per `name`, past 10 minutes | < 1 — a fan failed; recovers at ≥ 1 |
| Battery Unhealthy | Hardware | Warning | `powerstore_hardware_battery_state`, Min per `name`, past 10 minutes | < 1 — a battery backup module faulted; recovers at ≥ 1 |
| Drive Wearing Out | Hardware | Warning | `powerstore_wear_metrics_by_drive`, Min per `name`, past 15 minutes | < 10 — less than 10% of a drive's endurance is left; recovers at ≥ 11 |
| NAS Server Not Started | File Systems | Warning | `powerstore_nas_server_operational_status`, Max per `name`, past 10 minutes | < 1 — a NAS server is stopped or degraded; recovers at ≥ 1 |
| Volume Not Ready | Array Health | Warning | `powerstore_volume_state`, Max per `name`, past 15 minutes | < 1 — a volume is offline; recovers at ≥ 1 |
| File System Near Full | File Systems | Warning | `powerstore_filesystem_logical_used_percent`, Max per `name`, past 15 minutes | > 90 — a file system is almost full; recovers at ≤ 81 |
| Cluster Not Configured | Array Health | Warning | `powerstore_cluster`, Max, past 10 minutes | < 1 — the cluster is not Configured; recovers at ≥ 1 |
| Metro Witness Not Connected | Replication | Warning | `powerstore_metro_witness_status`, Min per `name`, past 10 minutes | > 0 — a Metro witness is not connected; recovers when it is OK again |

### PowerStore alerts, by syslog

A PowerStore's own alerts arrive as logs, so their templates are **Logs** monitors, offered on the array's **Recommendations** page under **Array Alerts**. Each opens one alert per PowerStore alert, grouped by `powerstore.resource.name` and `powerstore.alert.id`, and resolves it when the PowerStore clears that alert:

| Template | Severity | Opens on a line with | Resolves on |
| --- | --- | --- | --- |
| Critical Array Alert | Critical | `powerstore.alert.severity=Critical` | `powerstore.alert.state=Cleared` |
| Major Array Alert | Warning | `powerstore.alert.severity=Major` | `powerstore.alert.state=Cleared` |
| Port Link Down | Warning | `powerstore.event.code=0x00307404` | `powerstore.alert.state=Cleared` |

### ONTAP

| Template | Category | Severity | Watches | Fires when |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | Availability | Critical | `netapp_cluster_new_status`, Count, past 10 minutes | No data for the whole window — the agent or Harvest stopped, or the cluster stopped answering Harvest; recovers when data arrives again |
| Cluster Not Healthy | Array Health | Warning | `netapp_cluster_new_status`, Min, past 10 minutes | < 1 — ONTAP reports the cluster not healthy; recovers at ≥ 1 |
| System Health Alert | Array Health | Warning | `netapp_health_support_alerts`, Max per `name`, past 5 minutes | > 0 — ONTAP's system health monitor raised an alert (a missing path to a shelf, a node connectivity problem). One incident per alert; recovers when ONTAP clears it |
| Emergency EMS Event | Array Health | Critical | `netapp_ems_events` filtered to `severity=emergency`, Max per `message`, past 1 hour, any reading | > 0 — ONTAP logged an emergency event. One incident per event; recovers when an hour passes without another |
| Alert EMS Event | Array Health | Critical | `netapp_ems_events` filtered to `severity=alert`, Max per `message`, past 1 hour, any reading | > 0 — ONTAP logged an alert event (a fan failed); recovers when an hour passes without another |
| Disk Out of Service | Hardware | Warning | `netapp_ems_events` filtered to `message=disk.outOfService`, Max per `disk`, past 1 hour, any reading | > 0 — ONTAP took a disk out of service; recovers when an hour passes without another |
| Node Panic | Hardware | Critical | `netapp_ems_events` filtered to `message=sk.panic`, Max per `node`, past 1 hour, any reading | > 0 — a node panicked and rebooted, and its partner took over its storage; recovers when an hour passes without another |
| Aggregate Above 80% | Capacity | Warning | `netapp_aggr_space_used_percent`, Max per `aggr`, past 15 minutes | > 80; recovers at ≤ 72 |
| Aggregate Above 90% | Capacity | Critical | `netapp_aggr_space_used_percent`, Max per `aggr`, past 5 minutes | > 90 — the volumes on it can no longer grow; recovers at ≤ 81 |
| Volume Above 90% | Capacity | Warning | `netapp_volume_size_used_percent`, Max per `volume` and `svm`, past 15 minutes | > 90; recovers at ≤ 81 |
| Volume Above 98% | Capacity | Critical | `netapp_volume_size_used_percent`, Max per `volume` and `svm`, past 5 minutes | > 98 — clients get out-of-space errors, and a LUN in it can go offline; recovers at ≤ 88.2 |
| High Read Latency | Performance | Warning | `netapp_cluster_read_latency`, Avg, past 15 minutes | > 10000 µs (10 ms); recovers at ≤ 9000 |
| High Write Latency | Performance | Warning | `netapp_cluster_write_latency`, Avg, past 15 minutes | > 10000 µs (10 ms); recovers at ≤ 9000 |
| Volume Latency Above 20 ms | Performance | Warning | `netapp_volume_read_latency`, Avg per `volume` and `svm`, past 15 minutes | > 20000 µs; recovers at ≤ 18000 |
| Node Not Healthy | Hardware | Critical | `netapp_node_new_status`, Min per `node`, past 10 minutes | < 1 — ONTAP reports the node not healthy; recovers at ≥ 1 |
| Takeover Not Possible | Hardware | Critical | `netapp_health_ha_alerts`, Max per `node`, past 5 minutes | > 0 — a node cannot take over its HA partner, so a failure would take that partner's storage offline; recovers when it can again |
| Disk Failed | Hardware | Critical | `netapp_health_disk_alerts` filtered to `container_type=broken`, Max per `disk`, past 5 minutes | > 0 — a disk is broken; recovers when it is replaced |
| Shelf Fault | Hardware | Critical | `netapp_health_shelf_alerts` filtered to `severity=error`, Max per `shelf`, past 5 minutes | > 0 — ONTAP reports an error on a disk shelf (a power supply, a module, a path); recovers when ONTAP clears it |
| Node Fan Failed | Hardware | Warning | `netapp_node_failed_fan`, Max per `node`, past 10 minutes | > 0 failed fans; recovers at ≤ 0 |
| Node Power Supply Failed | Hardware | Critical | `netapp_node_failed_power`, Max per `node`, past 10 minutes | > 0 failed power supplies; recovers at ≤ 0 |
| Shelf Power Supply Failed | Hardware | Critical | `netapp_shelf_psu_status`, Min per `shelf`, past 10 minutes | < 1 — a shelf's power supply is not normal; recovers at ≥ 1 |
| Shelf Fan Failed | Hardware | Warning | `netapp_shelf_fan_status`, Min per `shelf`, past 10 minutes | < 1 — a shelf's fan is not normal; recovers at ≥ 1 |
| Ethernet Port Down | Hardware | Warning | `netapp_health_network_ethernet_port_alerts`, Max per `port` and `node`, past 5 minutes | > 0 — an enabled Ethernet port is down; recovers when its link is up again |
| FC Port Link Failures | Hardware | Warning | `netapp_fcp_link_failure`, Max per `port` and `node`, past 15 minutes | > 0 — a Fibre Channel port's link failed in the window; recovers at ≤ 0 |
| SnapMirror Behind Schedule | Replication | Warning | `netapp_snapmirror_lag_time` over `netapp_snapmirror_schedule_seconds`, Max per `destination_location`, past 15 minutes | > 1.5 — a relationship is more than one and a half schedule intervals behind (an hourly one, 90 minutes); recovers at ≤ 1.35 |
| SnapMirror Relationship Unhealthy | Replication | Critical | `netapp_snapmirror_labels` filtered to `healthy=false`, Max per `destination_location`, past 5 minutes | > 0 — ONTAP reports the relationship unhealthy, with why in its `unhealthy_reason` label; recovers when ONTAP reports it healthy |
| SnapMirror Lag Above 1 Day | Replication | Warning | `netapp_snapmirror_lag_time`, Max per `destination_location`, past 15 minutes | > 86400 s, whatever its schedule; recovers at ≤ 77760 |
| Aggregate Offline | Availability | Critical | `netapp_aggr_new_status`, Min per `aggr`, past 10 minutes | < 1 — an aggregate is not online, so none of its volumes can be reached; recovers at ≥ 1 |
| Volume Offline | Availability | Warning | `netapp_volume_new_status`, Min per `volume` and `svm`, past 10 minutes | < 1 — a volume is not online; recovers at ≥ 1 |
| LUN Offline | Availability | Critical | `netapp_lun_new_status`, Min per `lun`, `volume` and `svm`, past 10 minutes | < 1 — a LUN is not online, and its hosts have lost the disk; recovers at ≥ 1 |
| SVM Stopped | Availability | Warning | `netapp_svm_labels` filtered to `state=stopped` and `type=data`, Max per `svm`, past 10 minutes | > 0 — a data SVM is stopped; recovers when it runs again. The SVMs ONTAP keeps for itself are never watched |

### PowerMax

| Template | Category | Severity | Watches | Fires when |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | Availability | Critical | `powermax_array_info`, Count, past 10 minutes | No data for the whole window — the probe stopped collecting the array: its connection fails (its page under **Connections** says why), the probe is disconnected, or Unisphere no longer manages the array; recovers when data arrives again |
| Critical Unisphere Alert | Array Health | Critical | `powermax_alert_open` filtered to `severity=critical`, Max per `description`, past 10 minutes | > 0 — Unisphere has an open alert of severity Critical or Fatal for the array. One incident per alert; recovers when the alert is acknowledged or cleared in Unisphere |
| Warning Unisphere Alert | Array Health | Warning | `powermax_alert_open` filtered to `severity=warning`, Max per `description`, past 10 minutes | > 0 — Unisphere has an open alert of severity Warning or Minor. One incident per alert; recovers when the alert is acknowledged or cleared |
| Performance Collection Off | Array Health | Warning | `powermax_array_performance_collection`, Min, past 15 minutes | < 1 — Unisphere does not collect the array's 5-minute performance, so no response time, IOPS or throughput is charted or alerted on; recovers at ≥ 1 |
| Storage Resource Pool Above 80% | Capacity | Warning | `powermax_srp_capacity_used_percent`, Max per `srp`, past 15 minutes | > 80 — the pool's storage groups stop taking new writes when it fills. One incident per pool; recovers at ≤ 72 |
| Storage Resource Pool Above 90% | Capacity | Critical | `powermax_srp_capacity_used_percent`, Max per `srp`, past 15 minutes | > 90 — writes to its storage groups fail once it is full. One incident per pool; recovers at ≤ 81 |
| Storage Group Response Time Above 5 ms | Performance | Warning | `powermax_storage_group_response_time_usec`, Avg per `storage_group`, past 15 minutes | > 5000 µs (5 ms) — a PowerMax normally answers in well under a millisecond. One incident per storage group; recovers at ≤ 4500 |
| High Read Response Time | Performance | Warning | `powermax_array_response_time_usec` filtered to `operation=read`, Avg, past 15 minutes | > 3000 µs (3 ms); recovers at ≤ 2700 |
| High Write Response Time | Performance | Warning | `powermax_array_response_time_usec` filtered to `operation=write`, Avg, past 15 minutes | > 3000 µs (3 ms) — synchronous SRDF adds the round trip to the remote array to every write; recovers at ≤ 2700 |
| Director Not Online | Hardware | Critical | `powermax_director_offline`, Max per `component`, past 10 minutes | > 0 — a director is not online, and the array runs on the others. One incident per director; recovers when it is online again |
| Port Down | Hardware | Warning | `powermax_port_offline`, Max per `component`, past 10 minutes | > 0 — a port in a port group, masking view or SRDF group is not up. One incident per port; recovers when it is up again |
| SRDF Group Suspended or Offline | Replication | Critical | `powermax_srdf_group_not_healthy`, Max per `srdf_group`, past 10 minutes | > 0 — the group's link is offline or its pairs are suspended, split or failed over, so the remote copy is not kept current. One incident per group; recovers when it is back in sync |
| SRDF/A Lag Above 2 Minutes | Replication | Warning | `powermax_srdf_group_lag_seconds`, Avg per `srdf_group`, past 15 minutes | > 120 (2 minutes) — a failover now would lose more recent writes than planned. One incident per group; recovers at ≤ 108 |

### PowerScale

| Template | Category | Severity | Watches | Fires when |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | Availability | Critical | `powerscale_cluster_health`, Count, past 10 minutes | No data for the whole window — the Storage Array Agent stopped, lost its route to OneUptime or had its token revoked, or the cluster stopped answering its polls; recovers when data arrives again |
| Cluster Needs Attention | Array Health | Warning | `powerscale_cluster_health`, Max, past 5 minutes | > 0 — OneFS reports the cluster as needing attention, down or invalid, and `isi event groups list` says why; recovers at ≤ 0 |
| Cluster Down | Array Health | Critical | `powerscale_cluster_health`, Max, past 5 minutes | ≥ 2 — OneFS reports the cluster down or invalid; recovers at < 2 |
| Node Offline | Hardware | Critical | `powerscale_cluster_offline_nodes`, Max, past 5 minutes | > 0 — a node of the cluster is offline, and `offline_nodes` lists which; recovers at ≤ 0 |
| Node Needs Attention | Hardware | Warning | `powerscale_node_health`, Max per `node`, past 5 minutes | > 0 — a node reports attention, down or invalid. One incident per node; recovers at ≤ 0 |
| Node Read-Only | Hardware | Warning | `powerscale_node_read_only`, Max per `node`, past 5 minutes | > 0 — a node is in read-only mode, and clients connected to it cannot write. One incident per node; recovers at ≤ 0 |
| Drive Failed | Hardware | Critical | `powerscale_drive_size_bytes` filtered to `status=DEAD`, Count per `drive`, past 5 minutes | > 0 — a drive is dead, and OneFS protects its data again on the others. One incident per drive; recovers when it reports another status |
| Drive Smartfailed | Hardware | Warning | `powerscale_drive_size_bytes` filtered to `status=SMARTFAIL`, Count per `drive`, past 5 minutes | > 0 — OneFS is moving a failing drive's data off it before it is replaced. One incident per drive; recovers when it reports another status |
| Capacity Above 80% | Capacity | Warning | `powerscale_ifs_used_percent`, Max, past 15 minutes | > 80, counting the space kept for virtual hot spares; recovers at ≤ 72 |
| Capacity Above 90% | Capacity | Critical | `powerscale_ifs_used_percent`, Max, past 5 minutes | > 90 — the cluster is close to refusing writes; recovers at ≤ 81 |
| Quota Near Its Limit | Capacity | Warning | `powerscale_quota_used_percent`, Max per `quota`, past 15 minutes | > 90 of its hard limit, or of its soft limit when it has none. One incident per quota; recovers at ≤ 81 |
| Quota Full | Capacity | Critical | `powerscale_quota_used_percent`, Max per `quota`, past 15 minutes | ≥ 100 — writes under the quota's path fail at a hard limit. One incident per quota; recovers at < 90 |
| High Protocol Latency | Performance | Warning | `powerscale_protocol_latency_microseconds`, Max per `protocol`, past 10 minutes | > 20000 µs (20 ms) on the slowest node. One incident per protocol; recovers at ≤ 18000 |

### 3PAR / Primera / Alletra

| Template | Category | Severity | Watches | Fires when |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | Availability | Critical | `hpewsapi_array_info`, Count, past 10 minutes | No data for the whole window — the probe stopped collecting the array: its connection fails (its page under **Connections** says why), the probe is disconnected, or WSAPI stopped answering; recovers when data arrives again |
| Critical HPE Array Alert | Array Health | Critical | `hpewsapi_alert_open` filtered to `severity=critical`, Max per `description`, past 10 minutes | > 0 — the array has an open unacknowledged Fatal, Critical or Major alert. One incident per alert; recovers when the alert is fixed or acknowledged |
| Warning HPE Array Alert | Array Health | Warning | `hpewsapi_alert_open` filtered to `severity=warning`, Max per `description`, past 10 minutes | > 0 — the array has an open unacknowledged Minor or Degraded alert. One incident per alert; recovers when the alert is fixed or acknowledged |
| Controller Node Offline | Hardware | Critical | `hpewsapi_node_offline`, Max per `component`, past 10 minutes | > 0 — a controller node is offline, degraded or failed, removing cache redundancy and host paths on that node. One incident per controller node; recovers when the node is online again |
| Physical Drive Failed or Degraded | Hardware | Critical | `hpewsapi_disk_unhealthy`, Max per `component`, past 10 minutes | > 0 — a physical drive is degraded or failed. One incident per drive; recovers when the drive returns to normal |
| Port Down | Hardware | Warning | `hpewsapi_port_offline`, Max per `component`, past 10 minutes | > 0 — a configured host, disk or Remote Copy port is not ready. Free ports are ignored. One incident per port; recovers when the port is ready again |
| CPG Degraded or Failed | Array Health | Critical | `hpewsapi_cpg_not_normal`, Max per `cpg`, past 10 minutes | > 0 — a Common Provisioning Group is degraded or failed. One incident per CPG; recovers when it reports normal |
| Array Capacity Above 80% | Capacity | Warning | `hpewsapi_array_capacity_used_percent`, Max, past 15 minutes | > 80 — the array is filling up across its drive tiers; recovers at ≤ 72 |
| Array Capacity Above 90% | Capacity | Critical | `hpewsapi_array_capacity_used_percent`, Max, past 15 minutes | > 90 — thin volumes stop accepting writes when free chunklets run out; recovers at ≤ 81 |
| Failed Physical Capacity Detected | Hardware | Critical | `hpewsapi_array_capacity_failed_bytes`, Max, past 10 minutes | > 0 — the array reports unavailable capacity from failed drives or chunklets; recovers at ≤ 0 |
| CPG Growth Limit Above 80% | Capacity | Warning | `hpewsapi_cpg_capacity_used_percent`, Max per `cpg`, past 15 minutes | > 80 — a Common Provisioning Group has used more than 80% of its growth limit. One incident per CPG; recovers at ≤ 72 |
| Remote Copy Group Not Replicating | Replication | Critical | `hpewsapi_rcg_not_healthy`, Max per `rcg`, past 10 minutes | > 0 — a Remote Copy group is stopped, failsafe, logging, not synced or stale. One incident per group; recovers when replication is healthy |
| High Read Latency | Performance | Warning | `hpewsapi_array_latency_usec` filtered to `operation=read`, Avg, past 15 minutes | > 5000 µs (5 ms) — host reads average more than 5 ms across the array; recovers at ≤ 4500 |
| High Write Latency | Performance | Warning | `hpewsapi_array_latency_usec` filtered to `operation=write`, Avg, past 15 minutes | > 5000 µs (5 ms) — host writes average more than 5 ms across the array; recovers at ≤ 4500 |
| High Controller CPU Utilization | Performance | Warning | `hpewsapi_array_cpu_busy_percent`, Avg, past 15 minutes | > 85 — peak controller node CPU utilization stays above 85% busy; recovers at ≤ 76.5 |

### Alletra 6000 / Nimble

| Template | Category | Severity | Watches | Fires when |
| --- | --- | --- | --- | --- |
| Array Stopped Reporting | Availability | Critical | `hpenimble_array_info`, Count, past 10 minutes | No data for the whole window — the probe stopped collecting the array group: its connection fails (its page under **Connections** says why), the probe is disconnected, or port 5392 stopped answering; recovers when data arrives again |
| Critical Nimble Alarm | Array Health | Critical | `hpenimble_alarm_open` filtered to `severity=critical`, Max per `description`, past 10 minutes | > 0 — the array group has an open unacknowledged critical alarm. One incident per alarm; recovers when the alarm is acknowledged or closed |
| Warning Nimble Alarm | Array Health | Warning | `hpenimble_alarm_open` filtered to `severity=warning`, Max per `description`, past 10 minutes | > 0 — the array group has an open unacknowledged warning alarm. One incident per alarm; recovers when the alarm is acknowledged or closed |
| Controller Unhealthy | Hardware | Critical | `hpenimble_controller_unhealthy`, Max per `component`, past 10 minutes | > 0 — a controller reports a degraded or failed state, power supply, fan, thermal or NVDIMM condition. One incident per controller; recovers when healthy again |
| Controller Temperature Above 65 °C | Hardware | Warning | `hpenimble_controller_temperature_celsius`, Max per `component`, past 10 minutes | > 65 — a controller temperature sensor stays above 65 °C; recovers at ≤ 58.5 |
| Physical Drive Failed or Degraded | Hardware | Critical | `hpenimble_disk_unhealthy`, Max per `component`, past 10 minutes | > 0 — a physical SSD or HDD is failed, faulty or degraded. One incident per drive; recovers when replaced or healthy |
| Drive Shelf Unhealthy | Hardware | Critical | `hpenimble_shelf_unhealthy`, Max per `component`, past 10 minutes | > 0 — a head or expansion drive shelf reports a PSU, fan, thermal or enclosure fault. One incident per shelf; recovers when healthy |
| Network or FC Port Down | Hardware | Warning | `hpenimble_port_offline`, Max per `component`, past 10 minutes | > 0 — a configured Ethernet interface or Fibre Channel port has lost link. Unconfigured ports are ignored. One incident per port; recovers when link is up |
| Array Capacity Above 80% | Capacity | Warning | `hpenimble_array_capacity_used_percent`, Max, past 15 minutes | > 80 — usable storage capacity across the group exceeds 80%; recovers at ≤ 72 |
| Array Capacity Above 90% | Capacity | Critical | `hpenimble_array_capacity_used_percent`, Max, past 15 minutes | > 90 — usable storage capacity across the group exceeds 90%; recovers at ≤ 81 |
| Pool Capacity Above 85% | Capacity | Warning | `hpenimble_pool_capacity_used_percent`, Max per `pool`, past 15 minutes | > 85 — a storage pool exceeds 85% usable capacity. One incident per pool; recovers at ≤ 76.5 |
| Replication Partner Unhealthy | Replication | Critical | `hpenimble_partner_unhealthy`, Max per `partner`, past 10 minutes | > 0 — a replication partner is unreachable, paused or reporting a sync error. One incident per partner; recovers when reachable and syncing |
| High Read Latency | Performance | Warning | `hpenimble_array_latency_usec` filtered to `operation=read`, Avg, past 15 minutes | > 10000 µs (10 ms) — array read latency averages more than 10 ms over 15 minutes; recovers at ≤ 9000 |
| High Write Latency | Performance | Warning | `hpenimble_array_latency_usec` filtered to `operation=write`, Avg, past 15 minutes | > 10000 µs (10 ms) — array write latency averages more than 10 ms over 15 minutes; recovers at ≤ 9000 |

**Severity** is the label the picker shows. The incident and alert a template creates start on your project's most severe incident and alert severity; change them in the criteria.

- **Array Stopped Reporting** counts the platform's identity series (`purefa_info` or `purefb_info`, which every endpoint the agent scrapes exports on every scrape, or `powermax_array_info`, which every PowerMax collection writes); a PowerScale's is `powerscale_cluster_health`, which the agent's poll of the cluster sends every minute. When data stops, the other templates have nothing to compare and keep their last status, so this is the one that tells you.
- **Open alerts and hardware states use Max** of a series that exists only while the alert is open or the component is in that state, so the state trips the threshold once it has shown for the whole 5-minute window.
- **Every per-object template groups by the object's own label** (`summary`, `component_name`, `host`, `local_pod`, `name`, and on a PowerMax `description`, `component`, `srp`, `srdf_group` and `storage_group`, and a PowerScale's `node`, `drive`, `quota` and `protocol`), so one incident fires per affected object, and the incident names it.
- **Latency templates use Avg** of the array's own average per operation, and capacity templates **Max** of its own utilization percentage. Latencies are pinned in microseconds and capacity in percent.
- **Hardware Component Unhealthy uses Min** per component: its health is 1 when healthy and drops to 0 when not.

There is no FlashArray template for the latency of each volume, because the right threshold depends on the workload: build it from the catalog with a group-by on `name`. Capacity forecasting needs a growth trend rather than a threshold, and drive wear has no series to alert on.

## Collected Metrics

The agent sends everything the array exports, and a probe everything it reads of a PowerMax, in the same units (Unisphere's milliseconds as microseconds, its MB per second as bytes per second); the series below are the catalog the monitor form offers. Every value is a gauge the array computes itself - latencies are microseconds per operation and throughput is per second - so no rate math is needed. **Filter** is the label filter that gives the series the meaning its row says; the form applies it for you.

### Array Health

| Metric               | Filter | Platform   | Unit    | Description                                                                                                                                                       |
| -------------------- | ------ | ---------- | ------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `purefa_alerts_open` | —      | FlashArray | `count` | One series per alert open on the array (value 1), labeled `severity` (`critical`, `warning`, `info`, `hidden`), `category`, `code`, `component_type` and `summary` |
| `purefb_alerts_open` | —      | FlashBlade | `count` | One series per alert open on the FlashBlade (value 1), labeled `severity` (`info`, `warning`, `critical`), `code`, `component_name`, `component_type`, `summary` and `kburl` (Pure's knowledge base article) |
| `powerstore_cluster` | — | PowerStore | `count` | 1 while the PowerStore cluster is Configured (formed and serving), 0 in any other state: Configuring, Expanding, Removing, Clustering_Failed or Unconfigured. |
| `netapp_cluster_new_status` | — | ONTAP | — | 1 while ONTAP reports the cluster healthy; also what says the agent still reads it |
| `netapp_cluster_subsystem_outstanding_alerts` | — | ONTAP | `count` | Alerts open in each of ONTAP's health subsystems, by `subsystem` |
| `netapp_health_support_alerts` | — | ONTAP | `count` | One series per alert ONTAP's system health monitor has open, while it is open |
| `netapp_ems_events` | — | ONTAP | `count` | One series per EMS event, for the poll that collected it; a paired event's clearing exports it once more as 0 |
| `powermax_alert_open` | — | PowerMax | `count` | One series per alert Unisphere has open for the array (value 1): not acknowledged, not cleared, and Minor or worse. Its severity label is critical (Critical and Fatal) or warning (Warning and Minor); its alert_type, object and description labels say what it is about. Acknowledge the alert in Unisphere and the series goes away |
| `powermax_array_health_score` | — | PowerMax | `score` | Unisphere's health score of the array, from 0 to 100, per health_metric: overall, and each area it scores (capacity, configuration, performance, service level compliance) |
| `powermax_array_performance_collection` | — | PowerMax | `count` | 1 while Unisphere collects 5-minute performance data for the array, 0 while it does not. With it off, OneUptime still lists the array's inventory and alerts, but charts no performance. Turn it on in Unisphere at Settings > Performance > System Registrations |
| `powerscale_cluster_health` | — | PowerScale | — | The health OneFS reports for the cluster: 0 is OK, 1 needs attention, 2 is down and 3 is invalid. Take the maximum to see any change |
| `powerscale_cluster_offline_nodes` | — | PowerScale | `count` | How many of the cluster's nodes are offline; the `offline_nodes` label lists their logical node numbers |
| `hpewsapi_alert_open` | — | 3PAR / Primera / Alletra | `count` | One series per open unacknowledged alert the array reports over WSAPI (value 1), Minor or worse, labeled `severity`, `component`, `message_code` and `description` |
| `hpewsapi_array_performance_collection` | — | 3PAR / Primera / Alletra | `count` | 1 when System Reporter high-resolution performance data was read from the array, 0 when unavailable or returning no samples |
| `hpewsapi_cpg_not_normal` | — | 3PAR / Primera / Alletra | `count` | One series per Common Provisioning Group whose state is degraded or failed (value 1), by its `cpg` label |
| `hpenimble_alarm_open` | — | Alletra 6000 / Nimble | `count` | One series per open unacknowledged alarm reported over the Nimble OS REST API (value 1), warning or critical, labeled `severity`, `category`, `object_name` and `description` |

### Capacity

| Metric                                    | Filter                       | Platform   | Unit    | Description                                                                                                                           |
| ----------------------------------------- | ---------------------------- | ---------- | ------- | ------------------------------------------------------------------------------------------------------------------------------------- |
| `purefa_array_space_utilization`          | —                            | FlashArray | `%`     | Share of the array's usable capacity in use. Pure raises its own capacity alerts at 80%, 90% and 100%                                 |
| `purefa_array_space_bytes`                | `space=capacity`             | FlashArray | `bytes` | Usable capacity of the array                                                                                                          |
| `purefa_array_space_bytes`                | `space=empty`                | FlashArray | `bytes` | Unused capacity — trend it to forecast when the array fills up                                                                        |
| `purefa_array_space_bytes`                | `space=snapshots`            | FlashArray | `bytes` | Physical space held only by snapshots; a fast climb usually means a protection group keeps more snapshots than planned                 |
| `purefa_array_space_data_reduction_ratio` | —                            | FlashArray | `ratio` | Deduplication and compression across the array, e.g. 4.2 for 4.2:1. A sustained drop means new data reduces poorly                    |
| `purefb_array_space_utilization`          | `type=array`                 | FlashBlade | `%`     | Share of the FlashBlade's usable capacity in use                                                                                      |
| `purefb_array_space_bytes`                | `type=array`, `space=empty`  | FlashBlade | `bytes` | Unused capacity of the FlashBlade                                                                                                     |
| `purefb_array_space_data_reduction_ratio` | `type=array`                 | FlashBlade | `ratio` | Data reduction across the FlashBlade                                                                                                  |
| `powerstore_cap_physical_used_percent` | — | PowerStore | `%` | Share of each appliance's physical capacity in use, in percent: its physical used over its physical total, from PowerStore's daily space rollup. PowerStore raises its own capacity alerts from 70%. Group by appliance_id. |
| `powerstore_cap_last_physical_total` | — | PowerStore | `bytes` | Usable physical capacity of each appliance in bytes. |
| `powerstore_cap_last_physical_used` | — | PowerStore | `bytes` | Physical capacity each appliance uses in bytes, after deduplication and compression. Trend it to forecast when an appliance fills up. |
| `powerstore_cap_last_logical_provisioned` | — | PowerStore | `bytes` | Logical capacity provisioned on each appliance in bytes: the size of every volume, file system and vVol it holds, which can be far above its physical capacity. |
| `powerstore_cap_last_logical_used` | — | PowerStore | `bytes` | Data hosts have written to each appliance in bytes, before deduplication and compression. |
| `powerstore_cap_last_data_reduction` | — | PowerStore | `ratio` | Deduplication and compression on each appliance, for example 3.4 for 3.4:1. A sustained drop means newly written data reduces poorly: encrypted or already-compressed data. |
| `powerstore_cap_last_efficiency_ratio` | — | PowerStore | `ratio` | Overall efficiency of each appliance: data reduction together with the savings of snapshots and thin provisioning. |
| `netapp_aggr_space_used_percent` | — | ONTAP | `%` | Share of each aggregate's usable space in use — group by `aggr` |
| `netapp_aggr_space_total` | — | ONTAP | `bytes` | Usable space of each aggregate; the cluster's capacity is their sum |
| `netapp_aggr_space_used` | — | ONTAP | `bytes` | Space each aggregate has in use or reserved |
| `netapp_aggr_space_available` | — | ONTAP | `bytes` | Space left on each aggregate — trend it to forecast when it fills |
| `netapp_aggr_inode_used_percent` | — | ONTAP | `%` | Share of each aggregate's files (inodes) in use |
| `netapp_aggr_new_status` | — | ONTAP | — | 1 while an aggregate is online |
| `netapp_aggr_logical_used_wo_snapshots_flexclones` | — | ONTAP | `bytes` | What each aggregate's data would take without storage efficiency, snapshots and FlexClones aside |
| `netapp_aggr_physical_used_wo_snapshots_flexclones` | — | ONTAP | `bytes` | What each aggregate's data takes on disk after storage efficiency |
| `powermax_array_capacity_used_percent` | — | PowerMax | `%` | Share of the array's usable capacity in use, in percent, across its storage resource pools |
| `powermax_array_capacity_usable_bytes` | — | PowerMax | `bytes` | The array's usable capacity, in bytes, as Unisphere reports it |
| `powermax_array_capacity_used_bytes` | — | PowerMax | `bytes` | The array's usable capacity in use, in bytes |
| `powermax_array_capacity_subscribed_bytes` | — | PowerMax | `bytes` | The capacity of every thin volume on the array, in bytes: what hosts were promised, which can exceed the usable capacity |
| `powermax_array_data_reduction_ratio` | — | PowerMax | `ratio` | How many times larger the data hosts wrote is than the space it takes after compression and deduplication, as Unisphere reports it |
| `powermax_srp_capacity_used_percent` | — | PowerMax | `%` | Share of each storage resource pool's usable capacity in use, in percent, by its srp label. A pool that fills stops taking new writes for every storage group in it |
| `powermax_srp_capacity_used_bytes` | — | PowerMax | `bytes` | Each storage resource pool's usable capacity in use, in bytes, by its srp label |
| `powerscale_ifs_used_percent` | — | PowerScale | `%` | Share of the cluster's capacity no longer available for writes: what is in use, plus the space OneFS keeps back for virtual hot spares |
| `powerscale_ifs_available_bytes` | — | PowerScale | `bytes` | Space still available for writes on `/ifs` |
| `powerscale_ifs_used_bytes` | — | PowerScale | `bytes` | Space in use on `/ifs`, as OneFS counts it |
| `powerscale_ifs_total_bytes` | — | PowerScale | `bytes` | The size of `/ifs` across the cluster |
| `powerscale_quota_used_percent` | — | PowerScale | `%` | Each quota's usage as a share of its hard limit, or of its soft limit when it has no hard one (the `limit` label says which) — group by `quota` |
| `powerscale_quota_usage_bytes` | — | PowerScale | `bytes` | What each quota holds, as OneFS counts it against the quota |
| `hpewsapi_array_capacity_used_percent` | — | 3PAR / Primera / Alletra | `%` | Share of the array's total usable capacity currently allocated, in percent |
| `hpewsapi_array_capacity_total_bytes` | — | 3PAR / Primera / Alletra | `bytes` | Total capacity of the array across all drive tiers, in bytes |
| `hpewsapi_array_capacity_used_bytes` | — | 3PAR / Primera / Alletra | `bytes` | Allocated capacity across volumes, CPGs and system metadata, in bytes |
| `hpewsapi_array_capacity_free_bytes` | — | 3PAR / Primera / Alletra | `bytes` | Unallocated free capacity remaining on the array, in bytes |
| `hpewsapi_array_capacity_failed_bytes` | — | 3PAR / Primera / Alletra | `bytes` | Physical capacity unavailable due to failed drives or chunklets, in bytes |
| `hpewsapi_array_data_reduction_ratio` | — | 3PAR / Primera / Alletra | `ratio` | Combined deduplication and compression ratio reported by the array |
| `hpewsapi_array_compaction_ratio` | — | 3PAR / Primera / Alletra | `ratio` | Thin provisioning and zero-detection compaction ratio reported by the array |
| `hpewsapi_cpg_capacity_used_percent` | — | 3PAR / Primera / Alletra | `%` | Share of each Common Provisioning Group's growth limit (or allocated pool size) currently used, by its `cpg` label |
| `hpewsapi_cpg_capacity_used_bytes` | — | 3PAR / Primera / Alletra | `bytes` | Space used in each Common Provisioning Group across user, snapshot and admin allocations, by its `cpg` label |
| `hpewsapi_cpg_capacity_total_bytes` | — | 3PAR / Primera / Alletra | `bytes` | Total space allocated to each Common Provisioning Group, by its `cpg` label |
| `hpenimble_array_capacity_used_percent` | — | Alletra 6000 / Nimble | `%` | Share of usable capacity currently consumed by compressed volumes and snapshots across the group, in percent |
| `hpenimble_array_capacity_total_bytes` | — | Alletra 6000 / Nimble | `bytes` | Total usable storage capacity of the array group, in bytes |
| `hpenimble_array_capacity_used_bytes` | — | Alletra 6000 / Nimble | `bytes` | Physical capacity consumed by compressed volumes and snapshots across the group, in bytes |
| `hpenimble_array_capacity_free_bytes` | — | Alletra 6000 / Nimble | `bytes` | Remaining usable capacity available for new writes across the group, in bytes |
| `hpenimble_array_snapshot_used_bytes` | — | Alletra 6000 / Nimble | `bytes` | Compressed physical capacity consumed by snapshots across the group, in bytes |
| `hpenimble_array_data_reduction_ratio` | — | Alletra 6000 / Nimble | `ratio` | Combined deduplication and compression data reduction ratio across the group |
| `hpenimble_array_compression_ratio` | — | Alletra 6000 / Nimble | `ratio` | Inline compression ratio across the group |
| `hpenimble_array_dedupe_ratio` | — | Alletra 6000 / Nimble | `ratio` | Inline deduplication ratio across the group |
| `hpenimble_pool_capacity_used_percent` | — | Alletra 6000 / Nimble | `%` | Share of each storage pool's usable capacity currently consumed, by its `pool` label |
| `hpenimble_pool_capacity_total_bytes` | — | Alletra 6000 / Nimble | `bytes` | Total usable capacity of each storage pool, by its `pool` label |
| `hpenimble_pool_capacity_used_bytes` | — | Alletra 6000 / Nimble | `bytes` | Physical capacity consumed in each storage pool, by its `pool` label |

### Performance

| Metric                                     | Filter                                         | Platform   | Unit      | Description                                                                                                  |
| ------------------------------------------ | ---------------------------------------------- | ---------- | --------- | ------------------------------------------------------------------------------------------------------------ |
| `purefa_array_performance_latency_usec`    | `dimension=usec_per_read_op`                   | FlashArray | `µs`      | Average latency of a read as hosts see it; FlashArray reads typically complete well under 1 ms              |
| `purefa_array_performance_latency_usec`    | `dimension=usec_per_write_op`                  | FlashArray | `µs`      | Average latency of a write as hosts see it                                                                   |
| `purefa_array_performance_latency_usec`    | `dimension=usec_per_mirrored_write_op`         | FlashArray | `µs`      | Average latency of a write to an ActiveCluster stretched pod, including the round trip to the peer array    |
| `purefa_array_performance_latency_usec`    | `dimension=san_usec_per_read_op`               | FlashArray | `µs`      | Time a read spends in the SAN; high SAN latency with low service latency points at the fabric or the host   |
| `purefa_array_performance_throughput_iops` | `dimension=reads_per_sec`                      | FlashArray | `ops/s`   | Read operations per second                                                                                   |
| `purefa_array_performance_throughput_iops` | `dimension=writes_per_sec`                     | FlashArray | `ops/s`   | Write operations per second                                                                                  |
| `purefa_array_performance_bandwidth_bytes` | `dimension=read_bytes_per_sec`                 | FlashArray | `bytes/s` | Bytes read per second                                                                                        |
| `purefa_array_performance_bandwidth_bytes` | `dimension=write_bytes_per_sec`                | FlashArray | `bytes/s` | Bytes written per second                                                                                     |
| `purefa_array_performance_queue_depth_ops` | —                                              | FlashArray | `ops`     | Operations queued on the array; a growing queue with rising latency means hosts send more than it can serve |
| `purefa_array_performance_average_bytes`   | `dimension=bytes_per_op`                       | FlashArray | `bytes`   | Average size of an operation — large I/O raises latency without anything being wrong                        |
| `purefb_array_performance_latency_usec`    | `dimension=usec_per_read_op`, `protocol=all`   | FlashBlade | `µs`      | Average read latency across all protocols                                                                    |
| `purefb_array_performance_latency_usec`    | `dimension=usec_per_write_op`, `protocol=all`  | FlashBlade | `µs`      | Average write latency across all protocols                                                                   |
| `purefb_array_performance_throughput_iops` | `dimension=reads_per_sec`, `protocol=all`      | FlashBlade | `ops/s`   | Read operations per second across all protocols                                                              |
| `purefb_array_performance_throughput_iops` | `dimension=writes_per_sec`, `protocol=all`     | FlashBlade | `ops/s`   | Write operations per second across all protocols                                                             |
| `purefb_array_performance_bandwidth_bytes` | `dimension=read_bytes_per_sec`, `protocol=all` | FlashBlade | `bytes/s` | Bytes read per second across all protocols                                                                   |
| `purefb_array_performance_bandwidth_bytes` | `dimension=write_bytes_per_sec`, `protocol=all` | FlashBlade | `bytes/s` | Bytes written per second across all protocols                                                               |
| `powerstore_perf_avg_read_latency` | — | PowerStore | `µs` | Average latency of a read on each appliance, in microseconds, over PowerStore's latest five-minute sample. PowerStore reads typically complete well under 1 ms. |
| `powerstore_perf_avg_write_latency` | — | PowerStore | `µs` | Average latency of a write on each appliance, in microseconds. |
| `powerstore_perf_avg_read_iops` | — | PowerStore | `ops/s` | Read operations per second on each appliance. |
| `powerstore_perf_avg_write_iops` | — | PowerStore | `ops/s` | Write operations per second on each appliance. |
| `powerstore_perf_avg_read_bandwidth` | — | PowerStore | `bytes/s` | Bytes read per second on each appliance. |
| `powerstore_perf_avg_write_bandwidth` | — | PowerStore | `bytes/s` | Bytes written per second on each appliance. |
| `powerstore_perf_avg_io_workload_cpu_utilization` | — | PowerStore | `%` | Share of the CPU cores each appliance dedicates to storage I/O that is busy, in percent. Sustained high values mean the appliance is near the load it can serve. |
| `netapp_cluster_read_latency` | — | ONTAP | `µs` | Average latency of a read across the cluster |
| `netapp_cluster_write_latency` | — | ONTAP | `µs` | Average latency of a write across the cluster |
| `netapp_cluster_read_ops` | — | ONTAP | `ops/s` | Read operations per second across the cluster |
| `netapp_cluster_write_ops` | — | ONTAP | `ops/s` | Write operations per second across the cluster |
| `netapp_cluster_total_ops` | — | ONTAP | `ops/s` | Every operation per second across the cluster, metadata included |
| `netapp_cluster_read_data` | — | ONTAP | `bytes/s` | Bytes read per second across the cluster |
| `netapp_cluster_write_data` | — | ONTAP | `bytes/s` | Bytes written per second across the cluster |
| `netapp_aggr_read_latency` | — | ONTAP | `µs` | Average latency of a read on each aggregate |
| `netapp_aggr_write_latency` | — | ONTAP | `µs` | Average latency of a write on each aggregate |
| `netapp_aggr_read_ops` | — | ONTAP | `ops/s` | Read operations per second on each aggregate |
| `netapp_aggr_write_ops` | — | ONTAP | `ops/s` | Write operations per second on each aggregate |
| `netapp_svm_vol_read_latency` | — | ONTAP | `µs` | Average latency of a read on each SVM's volumes |
| `netapp_svm_vol_write_latency` | — | ONTAP | `µs` | Average latency of a write on each SVM's volumes |
| `netapp_svm_vol_read_ops` | — | ONTAP | `ops/s` | Read operations per second on each SVM's volumes |
| `netapp_svm_vol_write_ops` | — | ONTAP | `ops/s` | Write operations per second on each SVM's volumes |
| `netapp_svm_vol_read_data` | — | ONTAP | `bytes/s` | Bytes read per second from each SVM's volumes |
| `netapp_svm_vol_write_data` | — | ONTAP | `bytes/s` | Bytes written per second to each SVM's volumes |
| `powermax_array_response_time_usec` | `operation=read` | PowerMax | `µs` | Average time a host read takes on the array, in microseconds, over Unisphere's last 5-minute interval (operation read) |
| `powermax_array_response_time_usec` | `operation=write` | PowerMax | `µs` | Average time a host write takes on the array, in microseconds, over Unisphere's last 5-minute interval (operation write) |
| `powermax_array_read_iops` | — | PowerMax | `ops/s` | Host reads per second on the array: Unisphere's host IOs times its share of reads |
| `powermax_array_write_iops` | — | PowerMax | `ops/s` | Host writes per second on the array: Unisphere's host IOs times its share of writes |
| `powermax_array_read_throughput_bytes` | — | PowerMax | `bytes/s` | Bytes per second hosts read from the array |
| `powermax_array_write_throughput_bytes` | — | PowerMax | `bytes/s` | Bytes per second hosts write to the array |
| `powermax_array_cache_hit_percent` | — | PowerMax | `%` | Share of host I/O the array answered from cache, in percent |
| `powermax_array_write_pending_percent` | — | PowerMax | `%` | Share of the array's cache holding writes not yet destaged to its drives, in percent. Near the array's limit, it slows host writes down |
| `powermax_array_frontend_busy_percent` | — | PowerMax | `%` | How busy the directors that serve hosts are, in percent |
| `powermax_array_backend_busy_percent` | — | PowerMax | `%` | How busy the directors that serve the drives are, in percent |
| `powermax_array_srdf_busy_percent` | — | PowerMax | `%` | How busy the directors that replicate to other arrays are, in percent |
| `powermax_srp_response_time_usec` | — | PowerMax | `µs` | Average time an I/O takes in each storage resource pool, in microseconds, by its srp label |
| `powerscale_cluster_ifs_read_bytes_per_second` | — | PowerScale | `bytes/s` | Bytes read out of `/ifs` per second, across the cluster |
| `powerscale_cluster_ifs_write_bytes_per_second` | — | PowerScale | `bytes/s` | Bytes written into `/ifs` per second, across the cluster |
| `powerscale_cluster_network_in_bytes_per_second` | — | PowerScale | `bytes/s` | Bytes per second the cluster's front-end ports receive |
| `powerscale_cluster_network_out_bytes_per_second` | — | PowerScale | `bytes/s` | Bytes per second the cluster's front-end ports send |
| `powerscale_cluster_cpu_busy_percent` | — | PowerScale | `%` | Share of CPU time in use, averaged over the cluster's nodes |
| `powerscale_protocol_latency_microseconds` | — | PowerScale | `µs` | Average time an operation takes per protocol (NFS, SMB, HDFS, ...) on each node; the maximum is the slowest node — group by `protocol` or `node` |
| `powerscale_protocol_latency_max_microseconds` | — | PowerScale | `µs` | The slowest single operation per protocol on each node |
| `powerscale_protocol_operations_per_second` | — | PowerScale | `ops/s` | Operations per second per protocol on each node; the maximum is the busiest node |
| `powerscale_protocol_in_bytes_per_second` | — | PowerScale | `bytes/s` | Bytes per second clients send over each protocol on each node: writes and requests |
| `powerscale_protocol_out_bytes_per_second` | — | PowerScale | `bytes/s` | Bytes per second sent to clients over each protocol on each node: reads and replies |
| `hpewsapi_array_latency_usec` | `operation=read` | 3PAR / Primera / Alletra | `µs` | IOPS-weighted average host read service time across the array, in microseconds, from System Reporter |
| `hpewsapi_array_latency_usec` | `operation=write` | 3PAR / Primera / Alletra | `µs` | IOPS-weighted average host write service time across the array, in microseconds, from System Reporter |
| `hpewsapi_array_read_iops` | — | 3PAR / Primera / Alletra | `ops/s` | Total host read operations per second across the array, from System Reporter |
| `hpewsapi_array_write_iops` | — | 3PAR / Primera / Alletra | `ops/s` | Total host write operations per second across the array, from System Reporter |
| `hpewsapi_array_read_throughput_bytes` | — | 3PAR / Primera / Alletra | `bytes/s` | Bytes per second hosts read from the array, from System Reporter |
| `hpewsapi_array_write_throughput_bytes` | — | 3PAR / Primera / Alletra | `bytes/s` | Bytes per second hosts write to the array, from System Reporter |
| `hpewsapi_array_cpu_busy_percent` | — | 3PAR / Primera / Alletra | `%` | Peak controller node CPU utilization across the array, in percent, from System Reporter |
| `hpenimble_array_latency_usec` | `operation=read` | Alletra 6000 / Nimble | `µs` | IOPS-weighted average read latency across the array over the last 5 minutes, in microseconds |
| `hpenimble_array_latency_usec` | `operation=write` | Alletra 6000 / Nimble | `µs` | IOPS-weighted average write latency across the array over the last 5 minutes, in microseconds |
| `hpenimble_array_read_iops` | — | Alletra 6000 / Nimble | `ops/s` | Total read I/O operations per second across the array over the last 5 minutes |
| `hpenimble_array_write_iops` | — | Alletra 6000 / Nimble | `ops/s` | Total write I/O operations per second across the array over the last 5 minutes |
| `hpenimble_array_read_throughput_bytes` | — | Alletra 6000 / Nimble | `bytes/s` | Total read bandwidth across the array over the last 5 minutes, in bytes per second |
| `hpenimble_array_write_throughput_bytes` | — | Alletra 6000 / Nimble | `bytes/s` | Total write bandwidth across the array over the last 5 minutes, in bytes per second |

### Volumes

| Metric                                      | Filter                           | Platform   | Unit      | Description                                                   |
| ------------------------------------------- | -------------------------------- | ---------- | --------- | ------------------------------------------------------------- |
| `purefa_volume_performance_latency_usec`    | `dimension=usec_per_read_op`     | FlashArray | `µs`      | Average read latency of each volume — group by `name`         |
| `purefa_volume_performance_latency_usec`    | `dimension=usec_per_write_op`    | FlashArray | `µs`      | Average write latency of each volume                          |
| `purefa_volume_performance_throughput_iops` | `dimension=reads_per_sec`        | FlashArray | `ops/s`   | Read operations per second of each volume                     |
| `purefa_volume_performance_throughput_iops` | `dimension=writes_per_sec`       | FlashArray | `ops/s`   | Write operations per second of each volume                    |
| `purefa_volume_performance_bandwidth_bytes` | `dimension=read_bytes_per_sec`   | FlashArray | `bytes/s` | Bytes read per second from each volume                        |
| `purefa_volume_performance_bandwidth_bytes` | `dimension=write_bytes_per_sec`  | FlashArray | `bytes/s` | Bytes written per second to each volume                       |
| `purefa_volume_space_bytes`                 | `space=total_provisioned`        | FlashArray | `bytes`   | Size of each volume as hosts see it                           |
| `purefa_volume_space_bytes`                 | `space=total_physical`           | FlashArray | `bytes`   | Physical space each volume uses after data reduction          |
| `purefa_volume_space_data_reduction_ratio`  | —                                | FlashArray | `ratio`   | Data reduction ratio of each volume                           |
| `powerstore_volume_state` | — | PowerStore | `count` | 1 while a volume is Ready, 0 while it is Initializing, Offline or being destroyed. Group by name to find the volume hosts cannot reach. |
| `powerstore_volume_size` | — | PowerStore | `bytes` | Size of each volume as hosts see it, in bytes. |
| `powerstore_volume_logical_used` | — | PowerStore | `bytes` | Data hosts have written to each volume in bytes, before deduplication and compression. |
| `powerstore_metricvolume_avg_read_latency` | — | PowerStore | `µs` | Average read latency of each volume in microseconds. Group by volume_id, which holds the volume's name, to find the slow volume. |
| `powerstore_metricvolume_avg_write_latency` | — | PowerStore | `µs` | Average write latency of each volume in microseconds. |
| `powerstore_metricvolume_avg_read_iops` | — | PowerStore | `ops/s` | Read operations per second of each volume. |
| `powerstore_metricvolume_avg_write_iops` | — | PowerStore | `ops/s` | Write operations per second of each volume. |
| `powerstore_metricvolume_avg_read_bandwidth` | — | PowerStore | `bytes/s` | Bytes read per second from each volume. |
| `powerstore_metricvolume_avg_write_bandwidth` | — | PowerStore | `bytes/s` | Bytes written per second to each volume. |
| `powerstore_volumegroup_logical_provisioned` | — | PowerStore | `bytes` | Capacity provisioned to each volume group's volumes, in bytes. Group by name. |
| `powerstore_volumegroup_logical_used` | — | PowerStore | `bytes` | Data hosts have written to each volume group's volumes in bytes, before deduplication and compression. |
| `powerstore_metricvg_avg_read_latency` | — | PowerStore | `µs` | Average read latency across each volume group's volumes, in microseconds. Group by volume_group_id, which holds the group's name. |
| `powerstore_metricvg_avg_write_latency` | — | PowerStore | `µs` | Average write latency across each volume group's volumes, in microseconds. |
| `powerstore_metricvg_avg_total_iops` | — | PowerStore | `ops/s` | Read and write operations per second across each volume group's volumes. |
| `netapp_svm_new_status` | — | ONTAP | — | 1 while an SVM is running — group by `svm` |
| `netapp_svm_labels` | `state=stopped`, `type=data` | ONTAP | — | One series per data SVM that is stopped |
| `netapp_volume_size_used_percent` | — | ONTAP | `%` | Share of each volume's space in use, as `volume show` reports it — group by `volume` and `svm` |
| `netapp_volume_size_total` | — | ONTAP | `bytes` | Each volume's usable size, its snapshot reserve aside |
| `netapp_volume_size_used` | — | ONTAP | `bytes` | Space each volume has in use |
| `netapp_volume_size_available` | — | ONTAP | `bytes` | Space left in each volume |
| `netapp_volume_snapshots_size_used` | — | ONTAP | `bytes` | Space each volume's snapshots use |
| `netapp_volume_inode_used_percent` | — | ONTAP | `%` | Share of each volume's files (inodes) in use |
| `netapp_volume_sis_total_saved_percent` | — | ONTAP | `%` | Share of each volume's data that deduplication and compression save |
| `netapp_volume_new_status` | — | ONTAP | — | 1 while a volume is online |
| `netapp_volume_read_latency` | — | ONTAP | `µs` | Average latency of a read on each volume |
| `netapp_volume_write_latency` | — | ONTAP | `µs` | Average latency of a write on each volume |
| `netapp_volume_read_ops` | — | ONTAP | `ops/s` | Read operations per second on each volume |
| `netapp_volume_write_ops` | — | ONTAP | `ops/s` | Write operations per second on each volume |
| `netapp_volume_read_data` | — | ONTAP | `bytes/s` | Bytes read per second from each volume |
| `netapp_volume_write_data` | — | ONTAP | `bytes/s` | Bytes written per second to each volume |
| `netapp_lun_size_used_percent` | — | ONTAP | `%` | Share of each LUN's size its host has written |
| `netapp_lun_size` | — | ONTAP | `bytes` | The size each LUN presents to its hosts |
| `netapp_lun_size_used` | — | ONTAP | `bytes` | Space each LUN uses in its volume |
| `netapp_lun_new_status` | — | ONTAP | — | 1 while a LUN is online |
| `netapp_lun_avg_read_latency` | — | ONTAP | `µs` | Average latency of a read on each LUN |
| `netapp_lun_avg_write_latency` | — | ONTAP | `µs` | Average latency of a write on each LUN |
| `netapp_lun_read_ops` | — | ONTAP | `ops/s` | Read operations per second on each LUN |
| `netapp_lun_write_ops` | — | ONTAP | `ops/s` | Write operations per second on each LUN |
| `netapp_lun_read_data` | — | ONTAP | `bytes/s` | Bytes read per second from each LUN |
| `netapp_lun_write_data` | — | ONTAP | `bytes/s` | Bytes written per second to each LUN |
| `powermax_storage_group_response_time_usec` | — | PowerMax | `µs` | Average time an I/O takes for each storage group, in microseconds, by its storage_group label, over Unisphere's last 5-minute interval |
| `powermax_storage_group_read_response_time_usec` | — | PowerMax | `µs` | Average time a read takes for each storage group, in microseconds, by its storage_group label |
| `powermax_storage_group_write_response_time_usec` | — | PowerMax | `µs` | Average time a write takes for each storage group, in microseconds, by its storage_group label |
| `powermax_storage_group_iops` | — | PowerMax | `ops/s` | Host I/Os per second for each storage group, by its storage_group label |
| `powermax_storage_group_throughput_bytes` | — | PowerMax | `bytes/s` | Bytes per second hosts read and write for each storage group, by its storage_group label |
| `powermax_storage_group_used_bytes` | — | PowerMax | `bytes` | The capacity each storage group's volumes use, in bytes, by its storage_group label |
| `powermax_storage_group_host_io_limit_exceeded_percent` | — | PowerMax | `%` | Share of the interval each storage group spent held back by its host I/O limit, in percent. Only storage groups with a limit set report it |
| `powermax_storage_group_realtime_read_response_time_usec` | — | PowerMax | `µs` | Read response time of the storage groups registered for real-time collection in Unisphere, in microseconds, every 5 seconds. Up to 100 storage groups per array can be registered |
| `powermax_storage_group_realtime_write_response_time_usec` | — | PowerMax | `µs` | Write response time of the storage groups registered for real-time collection in Unisphere, in microseconds, every 5 seconds |
| `powermax_storage_group_realtime_iops` | — | PowerMax | `ops/s` | Host I/Os per second of the storage groups registered for real-time collection, every 5 seconds |
| `powermax_storage_group_realtime_throughput_bytes` | — | PowerMax | `bytes/s` | Bytes per second of the storage groups registered for real-time collection, every 5 seconds |
| `powermax_volume_response_time_usec` | — | PowerMax | `µs` | Average time an I/O takes for each volume, in microseconds, by its volume label. Unisphere reports it only for volumes of storage groups registered for real-time collection |
| `powermax_volume_iops` | — | PowerMax | `ops/s` | Host I/Os per second for each volume, by its volume label, for volumes of storage groups registered for real-time collection |
| `powermax_volume_used_bytes` | — | PowerMax | `bytes` | The capacity each volume uses, in bytes, by its volume label |
| `hpewsapi_volume_read_latency_usec` | — | 3PAR / Primera / Alletra | `µs` | Average read service time for each virtual volume, in microseconds, by its `volume` label |
| `hpewsapi_volume_write_latency_usec` | — | 3PAR / Primera / Alletra | `µs` | Average write service time for each virtual volume, in microseconds, by its `volume` label |
| `hpewsapi_volume_read_iops` | — | 3PAR / Primera / Alletra | `ops/s` | Read I/Os per second for each virtual volume, by its `volume` label |
| `hpewsapi_volume_write_iops` | — | 3PAR / Primera / Alletra | `ops/s` | Write I/Os per second for each virtual volume, by its `volume` label |
| `hpewsapi_volume_read_throughput_bytes` | — | 3PAR / Primera / Alletra | `bytes/s` | Bytes per second read from each virtual volume, by its `volume` label |
| `hpewsapi_volume_write_throughput_bytes` | — | 3PAR / Primera / Alletra | `bytes/s` | Bytes per second written to each virtual volume, by its `volume` label |
| `hpewsapi_volume_used_bytes` | — | 3PAR / Primera / Alletra | `bytes` | Space used by each virtual volume across user, snapshot and admin space, by its `volume` label |
| `hpenimble_volume_capacity_bytes` | — | Alletra 6000 / Nimble | `bytes` | Provisioned size of each volume, by its `volume` label |
| `hpenimble_volume_used_bytes` | — | Alletra 6000 / Nimble | `bytes` | Compressed physical space consumed by each volume and its snapshots, by its `volume` label |
| `hpenimble_volume_snapshot_used_bytes` | — | Alletra 6000 / Nimble | `bytes` | Compressed space consumed by snapshots for each volume, by its `volume` label |
| `hpenimble_volume_data_reduction_ratio` | — | Alletra 6000 / Nimble | `ratio` | Effective data reduction ratio for each volume, by its `volume` label |
| `hpenimble_volume_read_latency_usec` | — | Alletra 6000 / Nimble | `µs` | 5-minute average read latency for each volume, in microseconds, by its `volume` label |
| `hpenimble_volume_write_latency_usec` | — | Alletra 6000 / Nimble | `µs` | 5-minute average write latency for each volume, in microseconds, by its `volume` label |
| `hpenimble_volume_read_iops` | — | Alletra 6000 / Nimble | `ops/s` | 5-minute average read IOPS for each volume, by its `volume` label |
| `hpenimble_volume_write_iops` | — | Alletra 6000 / Nimble | `ops/s` | 5-minute average write IOPS for each volume, by its `volume` label |
| `hpenimble_volume_read_throughput_bytes` | — | Alletra 6000 / Nimble | `bytes/s` | 5-minute average read bandwidth for each volume, in bytes per second, by its `volume` label |
| `hpenimble_volume_write_throughput_bytes` | — | Alletra 6000 / Nimble | `bytes/s` | 5-minute average write bandwidth for each volume, in bytes per second, by its `volume` label |

### Hosts

| Metric                                    | Filter                        | Platform   | Unit    | Description                                                                                                                                    |
| ----------------------------------------- | ----------------------------- | ---------- | ------- | ---------------------------------------------------------------------------------------------------------------------------------------------- |
| `purefa_host_connectivity_info`           | —                             | FlashArray | `count` | One series per host (value 1) labeled with its connectivity `status` (`healthy`, `critical`, `unused`) and `details` (`Redundant`, `Single Controller`, `None`, ...) |
| `purefa_host_performance_latency_usec`    | `dimension=usec_per_read_op`  | FlashArray | `µs`    | Average read latency each host sees — group by `host`                                                                                          |
| `purefa_host_performance_latency_usec`    | `dimension=usec_per_write_op` | FlashArray | `µs`    | Average write latency each host sees                                                                                                           |
| `purefa_host_performance_throughput_iops` | `dimension=reads_per_sec`     | FlashArray | `ops/s` | Read operations per second of each host                                                                                                        |
| `purefa_host_performance_throughput_iops` | `dimension=writes_per_sec`    | FlashArray | `ops/s` | Write operations per second of each host                                                                                                       |
| `hpewsapi_host_active_paths` | — | 3PAR / Primera / Alletra | `count` | Number of active Fibre Channel and iSCSI initiator paths logged in for each host, by its `host` label |
| `hpenimble_host_initiators` | — | Alletra 6000 / Nimble | `count` | Number of Fibre Channel or iSCSI initiators registered in each initiator group, by its `host` label |

### Replication

| Metric                                               | Filter                                 | Platform   | Unit      | Description                                                                                                                                                  |
| ---------------------------------------------------- | -------------------------------------- | ---------- | --------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `purefa_pod_replica_links_lag_max_msec`              | —                                      | FlashArray | `ms`      | Largest replication lag of each pod replica link (ActiveDR / async), labeled `local_pod`, `remote_pod`, `remote`, `direction` and `status` — group by `local_pod` |
| `purefa_pod_replica_links_lag_average_msec`          | —                                      | FlashArray | `ms`      | Average replication lag of each pod replica link                                                                                                             |
| `purefa_pod_performance_replication_bandwidth_bytes` | `direction=total`                      | FlashArray | `bytes/s` | Replication traffic of each pod, labeled `direction` and `dimension`                                                                                         |
| `purefa_pod_performance_latency_usec`                | `dimension=usec_per_mirrored_write_op` | FlashArray | `µs`      | Average mirrored write latency of each ActiveCluster pod                                                                                                     |
| `powerstore_metro_witness_status` | — | PowerStore | `count` | State of each Metro witness: 0 OK, 1 partially connected, 2 disconnected, 3 being deleted, 4 initializing. Above 0, a Metro session may not fail over on its own. |
| `netapp_snapmirror_lag_time` | — | ONTAP | `s` | How far each SnapMirror relationship's destination is behind its source |
| `netapp_snapmirror_schedule_seconds` | — | ONTAP | `s` | How often each relationship's schedule transfers; the agent writes it from the schedule's name |
| `netapp_snapmirror_last_transfer_duration` | — | ONTAP | `s` | How long each relationship's last transfer took |
| `netapp_snapmirror_last_transfer_size` | — | ONTAP | `bytes` | How much each relationship's last transfer sent |
| `netapp_snapmirror_update_failed_count` | — | ONTAP | `count` | How many of each relationship's updates have failed; it only grows |
| `netapp_snapmirror_labels` | `healthy=false` | ONTAP | — | One series per relationship ONTAP reports unhealthy, with why in `unhealthy_reason` |
| `powermax_srdf_group_not_healthy` | — | PowerMax | `count` | One series per SRDF group whose link is offline or whose pairs are suspended, partitioned, split, failed over or invalid (value 1), with its srdf_group, state and remote_symmetrix_id labels. The series is absent while the group replicates |
| `powermax_srdf_group_lag_seconds` | — | PowerMax | `s` | How far each asynchronous SRDF group's remote copy is behind, in seconds, by its srdf_group label. A failover now would lose the writes of that long |
| `powermax_srdf_group_throughput_bytes` | — | PowerMax | `bytes/s` | Bytes per second each SRDF group sends to its remote array, by its srdf_group label |
| `powermax_srdf_group_response_time_usec` | — | PowerMax | `µs` | Average time a replicated write takes to reach the remote array for each SRDF group, in microseconds, by its srdf_group label |
| `hpewsapi_rcg_not_healthy` | — | 3PAR / Primera / Alletra | `count` | One series per Remote Copy group whose state is stopped, failsafe or logging, or whose sync status is not synced or stale (value 1), by its `rcg` label |
| `hpenimble_partner_unhealthy` | — | Alletra 6000 / Nimble | `count` | One series per replication partner that is unreachable, paused or reporting a sync error (value 1), by its `partner` label |

### Hardware

| Metric                                        | Filter                           | Platform   | Unit       | Description                                                                                                                                                                                                  |
| --------------------------------------------- | -------------------------------- | ---------- | ---------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `purefa_hw_component_status`                  | —                                | FlashArray | `count`    | One series per hardware component (value 1) — chassis, controllers, drive and NVRAM bays, power supplies, fans, temperature sensors, Ethernet and Fibre Channel ports — labeled `component_status` (`ok`, `critical`, `degraded`, `device_off`, `identifying`, `not_installed`, `unknown`) |
| `purefa_hw_component_temperature_celsius`     | —                                | FlashArray | `°C`       | Temperature of each sensor — group by `component_name`                                                                                                                                                       |
| `purefa_drive_capacity_bytes`                 | —                                | FlashArray | `bytes`    | Raw capacity of each drive, labeled with its `component_status` (`healthy`, `failed`, `missing`, `recovering`, `unhealthy`, `empty`, ...) and type                                                            |
| `purefa_network_interface_performance_errors` | `dimension=total_errors_per_sec` | FlashArray | `errors/s` | Errors per second on each Ethernet and Fibre Channel interface — sustained errors usually mean a bad cable, optic or switch port                                                                              |
| `purefb_hardware_health`                      | —                                | FlashBlade | —          | Health of each hardware component (blades, fabric modules, power supplies, fans, ...): 1 = healthy, 2 = unused, 0 = unhealthy. Take the minimum per `name`                                                    |
| `powerstore_hardware_node_state` | — | PowerStore | `count` | 1 while a node of an appliance is Healthy, 0 in any other state, which its state label names (Failed, Disconnected, Initializing...). Group by name and appliance_id. |
| `powerstore_hardware_drive_state` | — | PowerStore | `count` | 1 while a drive is Healthy, 0 when it has failed, been removed or is not ready. Group by name to fire one incident per drive. |
| `powerstore_wear_metrics_by_drive` | — | PowerStore | `%` | Share of each drive's write endurance left, in percent. A drive near 0 is close to the end of its life: plan its replacement. |
| `powerstore_hardware_fan_state` | — | PowerStore | `count` | 1 while a node's fan module is Healthy, 0 when it has failed or been removed. |
| `powerstore_hardware_power_supply_state` | — | PowerStore | `count` | 1 while a node's power supply is Healthy, 0 when it has failed, lost input power or been disconnected. |
| `powerstore_hardware_battery_state` | — | PowerStore | `count` | 1 while a node's battery backup module is Healthy, 0 when it has faulted or been disconnected. |
| `powerstore_fc_port_is_link_up` | — | PowerStore | `count` | 1 while a Fibre Channel port's link is up, 0 while it is down, which a port nothing is cabled to always is. Group by fc_port_id, which holds the port's name. |
| `powerstore_eth_port_is_link_up` | — | PowerStore | `count` | 1 while an Ethernet port's link is up, 0 while it is down. Group by eth_port_id, which holds the port's name. |
| `powerstore_metricfcport_avg_read_latency` | — | PowerStore | `µs` | Average latency of a read through each Fibre Channel port, in microseconds. |
| `powerstore_metricfcport_avg_write_latency` | — | PowerStore | `µs` | Average latency of a write through each Fibre Channel port, in microseconds. |
| `powerstore_metricfcport_avg_total_iops` | — | PowerStore | `ops/s` | Read and write operations per second through each Fibre Channel port. |
| `powerstore_metricfcport_avg_total_bandwidth` | — | PowerStore | `bytes/s` | Bytes read and written per second through each Fibre Channel port. |
| `powerstore_metricfcport_avg_invalid_crc_count_ps` | — | PowerStore | `errors/s` | Frames with an invalid CRC received per second on each Fibre Channel port. Sustained errors usually mean a bad cable, optic or switch port. |
| `powerstore_metricfcport_avg_link_failure_count_ps` | — | PowerStore | `errors/s` | Link failures per second on each Fibre Channel port. Any is worth a look at the port's cable, optic and switch. |
| `powerstore_metricethport_avg_bytes_rx_ps` | — | PowerStore | `bytes/s` | Bytes received per second on each Ethernet port. |
| `powerstore_metricethport_avg_bytes_tx_ps` | — | PowerStore | `bytes/s` | Bytes transmitted per second on each Ethernet port. |
| `powerstore_metricethport_avg_pkt_rx_crc_error_ps` | — | PowerStore | `errors/s` | Packets received with a CRC error per second on each Ethernet port. Sustained errors usually mean a bad cable, optic or switch port. |
| `netapp_node_new_status` | — | ONTAP | — | 1 while ONTAP reports a node healthy — group by `node` |
| `netapp_node_avg_processor_busy` | — | ONTAP | `%` | How busy each node's processors are |
| `netapp_node_failed_fan` | — | ONTAP | `count` | Failed fans of each node |
| `netapp_node_failed_power` | — | ONTAP | `count` | Failed power supplies of each node |
| `netapp_node_uptime` | — | ONTAP | `s` | How long each node has been up; a drop is a reboot or a giveback |
| `netapp_disk_new_status` | — | ONTAP | — | 1 while a disk reports no outage — group by `disk` |
| `netapp_health_disk_alerts` | — | ONTAP | `count` | One series per disk ONTAP reports broken or unassigned, while it is |
| `netapp_shelf_new_status` | — | ONTAP | — | 1 while a disk shelf is online |
| `netapp_health_shelf_alerts` | — | ONTAP | `count` | One series per fault ONTAP reports on a disk shelf, while it lasts |
| `netapp_shelf_psu_status` | — | ONTAP | — | 1 while a shelf's power supply is normal |
| `netapp_shelf_fan_status` | — | ONTAP | — | 1 while a shelf's fan is normal |
| `netapp_shelf_temperature_status` | — | ONTAP | — | 1 while a shelf's temperature sensor is within its thresholds |
| `netapp_shelf_temperature_reading` | — | ONTAP | `°C` | What each shelf temperature sensor reads |
| `netapp_environment_sensor_status` | — | ONTAP | — | 1 while a node's environment sensor is within its thresholds |
| `netapp_health_node_alerts` | — | ONTAP | `count` | One series per node ONTAP reports unhealthy, while it is |
| `netapp_health_ha_alerts` | — | ONTAP | `count` | One series per node that cannot take over its HA partner, while it cannot |
| `netapp_net_port_status` | — | ONTAP | — | 1 while an Ethernet port's link is up |
| `netapp_health_network_ethernet_port_alerts` | — | ONTAP | `count` | One series per enabled Ethernet port that is down, while it is |
| `netapp_nic_rx_bytes` | — | ONTAP | `bytes/s` | Bytes each Ethernet port receives per second |
| `netapp_nic_tx_bytes` | — | ONTAP | `bytes/s` | Bytes each Ethernet port sends per second |
| `netapp_nic_util_percent` | — | ONTAP | `%` | How much of each Ethernet port's speed is in use |
| `netapp_nic_rx_total_errors` | — | ONTAP | `count` | Receive errors each Ethernet port counted in the last minute |
| `netapp_fcp_read_data` | — | ONTAP | `bytes/s` | Bytes read per second through each Fibre Channel port |
| `netapp_fcp_write_data` | — | ONTAP | `bytes/s` | Bytes written per second through each Fibre Channel port |
| `netapp_fcp_util_percent` | — | ONTAP | `%` | How much of each Fibre Channel port's speed is in use |
| `netapp_fcp_link_failure` | — | ONTAP | `count` | Link failures each Fibre Channel port counted in the last minute |
| `powermax_director_offline` | — | PowerMax | `count` | One series per director that is not online (value 1), with its director, role and status labels. The series is absent while every director is online |
| `powermax_director_busy_percent` | — | PowerMax | `%` | How busy each director is, in percent, by its component label (such as FA-1D) |
| `powermax_port_offline` | — | PowerMax | `count` | One series per port that serves hosts or SRDF (in a port group, a masking view or an SRDF group) but is not up (value 1), with its component, protocol and status labels. Ports nobody uses are left out: they may be off on purpose |
| `powermax_port_busy_percent` | — | PowerMax | `%` | How busy each port is, in percent, by its component label (such as FA-1D:4) |
| `powermax_port_read_throughput_bytes` | — | PowerMax | `bytes/s` | Bytes per second read through each port, by its component label |
| `powermax_port_rx_power_milliwatts` | — | PowerMax | `mW` | The light power each optical port receives, in milliwatts, by its component label. A falling value is an optic or cable going bad. Needs Unisphere 10.3 or later |
| `powerscale_node_health` | — | PowerScale | — | The health each node reports: 0 is OK, 1 needs attention, 2 is down and 3 is invalid — group by `node` |
| `powerscale_node_read_only` | — | PowerScale | — | 1 while a node is in read-only mode, 0 otherwise — group by `node` |
| `powerscale_node_cpu_busy_percent` | — | PowerScale | `%` | Share of each node's CPU time in use — group by `node` |
| `powerscale_node_ifs_read_bytes_per_second` | — | PowerScale | `bytes/s` | Bytes read out of `/ifs` per second through each node |
| `powerscale_node_ifs_write_bytes_per_second` | — | PowerScale | `bytes/s` | Bytes written into `/ifs` per second through each node |
| `powerscale_drive_size_bytes` | — | PowerScale | `bytes` | One series per drive bay, valued at the drive's size and labeled with its `status` (`HEALTHY`, `SMARTFAIL`, `DEAD`, ...), `model` and `serial` |
| `powerscale_drive_operations_per_second` | — | PowerScale | `ops/s` | Operations per second each drive serves — group by `drive` |
| `powerscale_temperature_celsius` | — | PowerScale | `°C` | Each temperature sensor's reading on each node; the maximum per node is its hottest sensor |
| `powerscale_fan_speed_rpm` | — | PowerScale | `rpm` | Each fan's speed on each node; the minimum finds a fan slowing down |
| `powerscale_interface_status` | — | PowerScale | — | Each node port's state: 1 is up, 2 is down, 7 is down below the port (no link); `admin_status` is 1 for a port meant to be up |
| `hpewsapi_node_offline` | — | 3PAR / Primera / Alletra | `count` | One series per controller node that is offline, degraded or failed (value 1), by its `component` label |
| `hpewsapi_node_cpu_busy_percent` | — | 3PAR / Primera / Alletra | `%` | CPU busy utilization for each controller node, in percent, by its `component` label |
| `hpewsapi_disk_unhealthy` | — | 3PAR / Primera / Alletra | `count` | One series per physical drive whose state is degraded or failed (value 1), by its `component` label |
| `hpewsapi_disk_temperature_celsius` | — | 3PAR / Primera / Alletra | `°C` | Temperature reported for each physical drive, in degrees Celsius, by its `component` label |
| `hpewsapi_port_offline` | — | 3PAR / Primera / Alletra | `count` | One series per configured host, disk or Remote Copy port whose link state is not ready (value 1), by its `component` label (free ports ignored) |
| `hpewsapi_port_busy_percent` | — | 3PAR / Primera / Alletra | `%` | Busy utilization for each controller port, in percent, by its `component` label |
| `hpewsapi_port_iops` | — | 3PAR / Primera / Alletra | `ops/s` | Total I/O operations per second through each controller port, by its `component` label |
| `hpewsapi_port_read_throughput_bytes` | — | 3PAR / Primera / Alletra | `bytes/s` | Bytes per second read through each controller port, by its `component` label |
| `hpewsapi_port_write_throughput_bytes` | — | 3PAR / Primera / Alletra | `bytes/s` | Bytes per second written through each controller port, by its `component` label |
| `hpenimble_controller_unhealthy` | — | Alletra 6000 / Nimble | `count` | One series per controller whose state, power, fan, thermal or NVDIMM battery status is degraded or failed (value 1), by its `component` label |
| `hpenimble_controller_temperature_celsius` | — | Alletra 6000 / Nimble | `°C` | Highest temperature sensor reading on each controller, in degrees Celsius, by its `component` label |
| `hpenimble_disk_unhealthy` | — | Alletra 6000 / Nimble | `count` | One series per physical SSD or HDD whose state or RAID status is failed, faulty or degraded (value 1), by its `component` label |
| `hpenimble_disk_temperature_celsius` | — | Alletra 6000 / Nimble | `°C` | Temperature reported for each physical drive, in degrees Celsius, by its `component` label |
| `hpenimble_shelf_unhealthy` | — | Alletra 6000 / Nimble | `count` | One series per drive shelf whose enclosure, power, fan or temperature status is degraded or failed (value 1), by its `component` label |
| `hpenimble_port_offline` | — | Alletra 6000 / Nimble | `count` | One series per configured Ethernet interface or Fibre Channel port whose link is down (value 1), by its `component` label (unconfigured ports ignored) |

### File Systems

| Metric                                         | Filter                        | Platform   | Unit    | Description                                                                                  |
| ---------------------------------------------- | ----------------------------- | ---------- | ------- | -------------------------------------------------------------------------------------------- |
| `purefb_file_systems_performance_latency_usec` | `dimension=usec_per_read_op`  | FlashBlade | `µs`    | Average read latency of each file system — group by `name`                                   |
| `purefb_file_systems_performance_latency_usec` | `dimension=usec_per_write_op` | FlashBlade | `µs`    | Average write latency of each file system                                                    |
| `purefb_file_systems_space_bytes`              | `space=total_physical`        | FlashBlade | `bytes` | Physical space each file system uses                                                         |
| `purefb_file_systems_space_bytes`              | `space=available_ratio`       | FlashBlade | `ratio` | Share of each file system's provisioned size still available, 0 to 1 — near 0 it is about to fill its quota |
| `powerstore_nas_server_operational_status` | — | PowerStore | `count` | 1 while a NAS server is Started, 0 while it is Stopped, Starting, Stopping, failed over or Degraded (running without its backup node). Group by name. |
| `powerstore_metricnas_avg_read_latency` | — | PowerStore | `µs` | Average latency of a read served by each NAS server, in microseconds. Group by nas_id, which holds the server's name. |
| `powerstore_metricnas_avg_write_latency` | — | PowerStore | `µs` | Average latency of a write served by each NAS server, in microseconds. |
| `powerstore_metricnas_avg_total_iops` | — | PowerStore | `ops/s` | Read and write operations per second served by each NAS server. |
| `powerstore_filesystem_logical_used_percent` | — | PowerStore | `%` | Share of each file system's size in use, in percent: its logical used over its provisioned size. Group by name. |
| `powerstore_filesystem_logical_provisioned` | — | PowerStore | `bytes` | Size of each file system as clients see it, in bytes. |
| `powerstore_filesystem_logical_used` | — | PowerStore | `bytes` | Data clients have written to each file system, in bytes. |
| `powerstore_metricfilesystem_avg_read_latency` | — | PowerStore | `µs` | Average latency of a read from each file system, in microseconds. Group by name. |
| `powerstore_metricfilesystem_avg_write_latency` | — | PowerStore | `µs` | Average latency of a write to each file system, in microseconds. |
| `powerstore_metricfilesystem_avg_read_iops` | — | PowerStore | `ops/s` | Read operations per second of each file system. |
| `powerstore_metricfilesystem_avg_write_iops` | — | PowerStore | `ops/s` | Write operations per second of each file system. |

### Buckets

| Metric                                    | Filter                       | Platform   | Unit    | Description                                           |
| ----------------------------------------- | ---------------------------- | ---------- | ------- | ----------------------------------------------------- |
| `purefb_buckets_performance_latency_usec` | `dimension=usec_per_read_op` | FlashBlade | `µs`    | Average read latency of each bucket — group by `name` |
| `purefb_buckets_space_bytes`              | `space=total_physical`       | FlashBlade | `bytes` | Physical space each bucket uses                       |
| `purefb_buckets_object_count`             | —                            | FlashBlade | `count` | Number of objects in each bucket                      |

## Criteria

A criteria compares one of the monitor's queries or formulas with a threshold. A storage array monitor's criteria have no **Filter Type**: every rule checks the metric value, with these fields.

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

Some criteria to start from:

- **A volume is slow:** `purefa_volume_performance_latency_usec` filtered to `dimension=usec_per_read_op`, Average, grouped by `name`, **Greater Than** `2000`, over the past 10 minutes.
- **The array is filling up:** `purefa_array_space_utilization`, Maximum, **Greater Than** `85`, over the past 15 minutes.
- **A host runs on one controller:** `purefa_host_connectivity_info` filtered to `status=critical`, Maximum, grouped by `host`, **Greater Than** `0`.
- **A FlashBlade file system is almost full:** `purefb_file_systems_space_bytes` filtered to `space=available_ratio`, Minimum, grouped by `name`, **Less Than** `0.05`.

### Default criteria

A monitor you do not build from a template starts with two criteria:

| Order | Criteria | Matches when | Then |
| --- | --- | --- | --- |
| 1 | Check if _monitor name_ is offline | The first query has no data for the whole window | Marks the monitor **Offline** and declares the incident "_monitor name_ is offline", which resolves itself when the monitor recovers. |
| 2 | Check if _monitor name_ is online | The first query has data | Marks the monitor **Operational**. |

> [!IMPORTANT]
> A value of `0` is data, so a metric that is often zero, such as restarts or errors, does not make the monitor offline. To alert on a value, start from a template or add a criteria with a threshold. When no data arrives at all and no criteria matches, the monitor keeps its status and open incidents stay open: silence is not recovery. The same holds for one resource that goes silent while others report, until it reports again, is archived or has been silent for 24 hours. Time OneUptime itself was not receiving is never no data: a check whose window holds it waits instead, as [When OneUptime Is Not Receiving Data](/docs/monitor/when-oneuptime-is-not-receiving) explains.

## Terraform

The [OneUptime Terraform provider](/docs/terraform/monitor-steps) carries a storage array monitor step's configuration in the `storage_array_monitor` attribute: the raw JSON of the `storageArrayMonitor` configuration (`arrayIdentifier`, `storageSystem`, `resourceFilters`, `metricViewConfig`, `rollingTime`), written with `jsonencode()`:

```hcl title="main.tf"
monitor_steps = [{
  storage_array_monitor = jsonencode({
    arrayIdentifier = "my-storage-array"
    storageSystem   = "purestorage.flasharray"
    resourceFilters = {}
    rollingTime     = "Past 15 Minutes"
    metricViewConfig = {
      queryConfigs = [{
        metricAliasData = { metricVariable = "capacity_used_percent", title = "Capacity Used", description = "", legend = "" }
        metricQueryData = {
          filterData = {
            metricName     = "purefa_array_space_utilization"
            attributes     = {}
            aggegationType = "Max"
            aggregateBy    = {}
          }
        }
      }]
      formulaConfigs = []
    }
  })
  criteria = [ /* ... */ ]
}]
```

`arrayIdentifier` is the array's `storage.array.name` - the `STORAGE_ARRAY_NAME` the agent was started with - not its OneUptime ID. `storageSystem` is `purestorage.flasharray`, `purestorage.flashblade`, `dell.powerstore`, `dell.powermax`, `dell.powerscale`, `netapp.ontap`, `hpe.3par` or `hpe.nimble`. It decides which catalog and templates the form shows, and which label a volume or hardware filter reads.

## Troubleshooting

:::details The array is not in the Storage Array list
Arrays register themselves from the agent's data. Check that the agent is running and sending data (see the [Storage Array Agent guide](/docs/telemetry/storage-arrays)), and that `STORAGE_ARRAY_NAME` is set.
:::

:::details An alert or hardware template never fires
That is the healthy case. `purefa_alerts_open`, `purefa_hw_component_status`, `purefa_drive_capacity_bytes` and `purefa_host_connectivity_info` carry their state in a label, and a series filtered to a bad state (`severity=critical`, `component_status=failed`) exists only while something is in that state. To see the series behind a template, run its query without the filter on the **Metrics** page.
:::

:::details A latency monitor reads wrong
Pure puts read, write, mirrored-write, SAN, queue and QoS figures on one metric name, told apart only by the `dimension` label, and a query without a `dimension` filter averages them together. Filter on one dimension, as the templates and the form's catalog do. Per-volume and per-host series keep only `usec_per_read_op`, `usec_per_write_op` and `usec_per_mirrored_write_op`: the agent drops the rest to save series, and only the array-wide `purefa_array_performance_latency_usec` keeps all of them.
:::

:::details An ONTAP template on an EMS event never fires
An EMS template fires only while an event of its kind is in its window: Harvest exports an event once, for the poll that collected it. Check that the agent's Harvest runs the `Ems` collector (it does as shipped), and that the event is one of Harvest's default list: `sk.panic`, `disk.outOfService` and the alert and emergency events are. An ONTAP fault that lasts (a broken disk, a shelf error, a node that cannot take over its partner) is watched by its open-problem template as well, which stays open until ONTAP clears it.
:::

:::details A 1-minute window shows no data
The agent reads volumes, hosts and pods every 2 minutes, a FlashBlade's file systems and buckets every 5, and FlashArray directories every 30, so a 1-minute window may hold no sample. Use 5 minutes or more: 15 for file systems and buckets, 60 for directories.
:::

:::details A PowerMax monitor shows no data
A probe reads a PowerMax every 5 minutes, so use a window of 10 minutes or more. Response times, IOPS and throughput need Unisphere's performance collection, which the **Performance Collection Off** template watches, and a volume's figures need its storage group registered for real time in Unisphere. The connection's page under **Products → Infrastructure → Storage Arrays → Connections** says what its last collection could not read.
:::

:::details Incidents fire once for the whole array instead of once per volume
Group the query by the object's label: `name` for volumes, pods, directories, file systems and buckets, `host` for hosts, and `component_name` for FlashArray hardware; on a PowerMax, `storage_group`, `volume`, `component` or `srdf_group`. Pure's and PowerMax's labels have no prefix, so `resource.name` matches nothing.
:::

## Next steps

:::cards
- [Storage Array Agent](/docs/telemetry/storage-arrays): Install the agent that sends the metrics.
- [Ceph Monitor](/docs/monitor/ceph-monitor): The same kind of monitor for Ceph storage clusters.
- [Metrics Monitor](/docs/monitor/metrics-monitor): Alert on any metric, from any source.
- [Incidents](/docs/incidents/index): What happens after a criteria declares an incident.
:::
