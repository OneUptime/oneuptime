# Logs Monitor

A Logs monitor counts the logs your services send to OneUptime that match your filters — text, severity, service, attributes — over a time window, and changes the monitor's status, creates an alert or declares an incident when the count meets your criteria. Use it to catch error spikes, a specific failure message, or a service that has stopped logging.

:::cards
- [Create the monitor](#create-a-logs-monitor): Pick the logs to count and when to alert.
- [How it is evaluated](#how-it-is-evaluated): The time window, the count and the one-minute cycle.
- [Criteria](#criteria): Thresholds, anomaly detection and the defaults.
- [Per-group alerting](#per-group-alerting-group-by): One alert per tunnel, user or interface.
:::

## How it works

```mermaid title="Every minute, a Logs monitor counts and checks"
flowchart TB
    App["Your services"] -->|OpenTelemetry| Store[("Logs in OneUptime")]
    Store --> Count["Count matching logs<br/>in the time window"]
    Count --> Check{"Criteria met?"}
    Check -->|"First match"| Act["Change status,<br/>alert or incident"]
    Check -->|None| Default["Default status"]
```

Every minute, OneUptime counts the logs that match the monitor's filters and were written within its time window. It checks that count against the monitor's criteria from top to bottom, and the first criteria that matches decides what happens. When none matches, the monitor goes back to its default status.

## Before you begin

- Your services send logs to OneUptime over OpenTelemetry (or another log source OneUptime ingests). See [OpenTelemetry](/docs/telemetry/open-telemetry).
- To filter or group on a value inside the log line, such as a tunnel or user name, parse it into an attribute first with a [log pipeline](/docs/telemetry/log-pipelines).

## Create a logs monitor

:::steps
### Start a new monitor

Go to **Monitors** and click **Create Monitor**. Or, in the logs explorer, search for the logs you want to hear about and click **Create monitor** (the bell) in its toolbar: the new monitor starts out watching the explorer's search, severities, services and attributes. A service's **Logs** tab has the same button, and its monitor watches that service.

### Choose Logs

Under **Monitor Type**, click **More monitor types** and pick **Logs** under **Telemetry**, or type `logs` in the search box. Enter a **Name**, then click **Next**.

### Pick what the monitor tells you about

Under **What should this monitor tell you about?**, pick **Too many errors**, **A message appears** or **Logs stop**. Each fills in the logs to watch and the rule, which you can change below. Pick **Something else** to set them up yourself.

### Choose the logs to count

In **Logs to watch**, set **Log Severity** and **Message contains**. A filter you leave empty matches every log. **Matching logs**, under the filters, shows the logs they match right now.

### Narrow them down (optional)

Open **More fields** to filter by telemetry service, infrastructure entity or attribute. To get one alert per tunnel, user or interface instead of one for the whole monitor, add the attribute to **Group by Attributes** — see [Per-group alerting](#per-group-alerting-group-by).

### Say when to alert

In **When to alert**, pick a **Condition**, the **Number of logs** and a **Time window**. The sentence under them says the rule back in plain words. The chart under it counts the matching logs in each window over the last hours, draws the rule's number as a line, and says how often the rule would have alerted. Its button offers a number the rule would not have passed in that time.

### Choose what happens

In **What happens**, pick **Create an alert**, **Declare an incident** or **Both**, and give it a title and a severity. While the rule matches, the monitor shows the status under **More fields**; when it stops matching, the monitor goes back to its default status and the alert or incident resolves itself.

### Create the monitor

Click **Create Monitor**. The monitor opens on its **Overview** page, and its first evaluation runs within a minute.
:::

## What it queries

| Field | What it matches | Default |
| --- | --- | --- |
| **Log Severity** | Logs with any of the chosen severities. | Empty: every severity |
| **Message contains** | Logs whose body contains this text, ignoring case. | Empty: every log |
| **Time window** (in **When to alert**) | Logs from the last 5 seconds up to the last 24 hours. | **Last 5 minutes** |
| **Group by Attributes** | Not a filter: counts each combination of these attributes' values separately. | Empty: one count |
| **Resolved by Attributes** | Not a filter: the log that resolves a group. Shows once **Group by Attributes** has an attribute; see [Resolved by a log](#resolved-by-a-log). | Empty: a group resolves when its logs stop |
| **Filter by Service** (under **More fields**) | Logs from any of the chosen services. | Empty: every service |
| **Filter by Infrastructure Entity** (under **More fields**) | Logs from any of the chosen hosts, pods, containers and other entities. | Empty: every entity |
| **Filter by Attributes** (under **More fields**) | Logs whose attributes meet every condition. Each condition has its own operator, such as equals or contains. | Empty: no condition |

All the filters you set must match for a log to be counted.

### Log severity

Every log is stored with one of seven severities. For OpenTelemetry logs it comes from the log's severity number, so pick the severity, not the text your logger printed:

| Severity | OpenTelemetry severity numbers |
| --- | --- |
| **Trace** | 1–4 |
| **Debug** | 5–8 |
| **Information** | 9–12 |
| **Warning** | 13–16 |
| **Error** | 17–20 |
| **Fatal** | 21–24 |
| **Unspecified** | Anything else |

A log that sets no severity number takes its severity from its severity text, in any case: `TRACE`, `DEBUG`, `INFO`, `WARN`, `ERROR` and `FATAL`, their numbered steps such as `WARN2`, and spellings such as `warning`, `notice`, `critical` and `emerg`. Any other text leaves the severity unspecified.

## How it is evaluated

- **Every minute.** A Logs monitor is not checked by probes, so it has no interval to set and no **Probes & Interval** page.
- **One number per evaluation.** The monitor counts the logs that match every filter and were written within the **Time window** before the evaluation. With **Last 5 minutes**, each evaluation looks back five minutes, so the windows of consecutive evaluations overlap.
- **No logs is a count of 0.** A service that stops logging produces 0, which is what **Logs stop** looks for.
- **OneUptime's own downtime is not silence.** While the time window holds time OneUptime itself was not receiving data — it was restarting, being upgraded or catching up — the check waits: the status does not change, and no incident or alert is opened or resolved. See [When OneUptime Is Not Receiving Data](/docs/monitor/when-oneuptime-is-not-receiving).
- **Criteria from top to bottom.** The first criteria that matches decides, so put the most severe one first. A grouped monitor works differently: it checks every criteria for every group — see [Criteria evaluation differs](#criteria-evaluation-differs).

Each status change, with the reason for it, is recorded on the monitor's **Status Timeline**.

## Criteria

A Logs monitor's criteria have one **Filter Type**: **Log Count**, the number of logs that matched in the window. **When to alert** sets up one criteria, its **Condition** reading **More than**, **At least**, **Fewer than**, **At most**, **Exactly**, **Unusually high**, **Unusually low** or **Unusually high or low**. For several criteria, or one with more than one filter, click **Edit as custom criteria** under **More fields** in **What happens**: each criteria there has a **Filter Condition** and, for a threshold condition, a **Value**.

| Filter Condition | Matches when the log count is… |
| --- | --- |
| **Greater Than** | above the value |
| **Greater Than Or Equal To** | the value or above |
| **Less Than** | below the value |
| **Less Than Or Equal To** | the value or below |
| **Equal To** | exactly the value |
| **Anomalously High** | above the range expected for this hour of the week |
| **Anomalously Low** | below that range |
| **Anomalous** | outside that range, either way |

The anomaly conditions take no **Value**. Pick a **Sensitivity** — Low, Medium (the default) or High — and, in the custom criteria, a **Baseline Window** of 14 (the default), 28, 60 or 90 days. OneUptime turns the count into a per-minute rate and compares it with windows of the same length around the same time in earlier weeks, as far back as the **Baseline Window** goes; what is happening now is never part of that comparison. The baseline counts with all of the monitor's filters, its text and attribute filters included. A monitor with one of these needs the stored logs of more than two weeks: where logs are kept for less, the criteria goes on learning and never fires. Minutes with no logs count too, so a service that is often quiet does not read as unusually low for being quiet. A window reads as unusually high only against the windows that held logs, and only with at least 20, 10 or 5 logs in it at Low, Medium or High sensitivity, so neither a job's usual burst nor a quiet service's first few lines fire. Until the monitor's services have two weeks of history, the criteria is still learning and does not fire.

A Logs monitor made in Create Monitor starts on the rule of what you picked under **What should this monitor tell you about?**:

| Pick | Rule | What happens |
| --- | --- | --- |
| **Too many errors** | **Log Severity** **Error** and **Fatal**, **More than** `10` in **Last 5 minutes** | Creates an alert, which resolves itself |
| **A message appears** | **More than** `0` in **Last 5 minutes** | Creates an alert, which resolves itself |
| **Logs stop** | **Exactly** `0` in **Last 10 minutes** | Declares an incident, which resolves itself |

A Logs monitor created through the API or Terraform has only the criteria you give it. Without any, it is never judged and stays in the status it started in. These two are a start:

| Criteria | Filter | Effect |
| --- | --- | --- |
| Check if … is offline | **Log Count** **Equal To** `0` | Marks the monitor offline and declares an incident, resolved automatically |
| Check if … is online | **Log Count** **Greater Than** `0` | Marks the monitor online |

## Worked example: an error spike

You want an incident when the checkout service logs more than 50 errors in five minutes:

- **Log Severity**: **Error**
- **Time window**: **Last 5 minutes**
- **Filter by Service**: `checkout`
- **When to alert**: **More than** `50`
- **What happens**: **Declare an incident**

Four consecutive evaluations:

| Time | Error logs in the last 5 minutes | Rule matches? | What happens |
| --- | --- | --- | --- |
| 10:00 | 12 | No | The monitor is online. |
| 10:01 | 64 | Yes | The monitor goes offline and an incident is declared. |
| 10:02 | 81 | Yes | Still offline. The incident is already open, so no second one is declared. |
| 10:06 | 9 | No | The monitor is back online, and the incident resolves itself because **Auto Resolve Incident** is on. |

Because the windows overlap, one burst of errors keeps the count high for up to five minutes after it ends. Use a shorter window for a monitor that should recover sooner.

## Per-group alerting (Group By)

**Group by Attributes** splits a Logs monitor's count into one count per distinct combination of attribute values - one per IPsec tunnel, per VPN user, per firewall interface - and evaluates the criteria on each group separately. It is the log counterpart of a metrics monitor's [Group By](/docs/monitor/metrics-monitor#per-series-alerting-group-by).

### One alert per group

Without Group By, a monitor that watches for terminated IPsec tunnels is a single count for the whole monitor and raises **one alert for the whole monitor**. While that alert is open, a second tunnel going down produces nothing new - the monitor is already alerting.

With Group By set to the tunnel name, tunnel `HQ-Branch1` terminating opens its own alert, and tunnel `Branch2` terminating ten minutes later opens a **second, separate alert** alongside it.

```mermaid title="Without and with Group By"
flowchart TB
    subgraph Without["Without Group By"]
        direction TB
        A1["HQ-Branch1 down"] --> M1["One count"]
        B1["Branch2 down"] --> M1
        M1 --> X1["One alert"]
    end
    subgraph With["Group by con_name"]
        direction TB
        A2["HQ-Branch1 down"] --> X2["Alert for HQ-Branch1"]
        B2["Branch2 down"] --> Y2["Alert for Branch2"]
    end
    Without ~~~ With
```

### Independent resolution

Each group's alert or incident resolves on its own. Once a group stops meeting the criteria - `HQ-Branch1` logs no more terminations within the time window - its alert resolves, while `Branch2`'s stays open until `Branch2` stops too. One group recovering never closes another group's alert.

A Logs monitor sees events, not state: a group's alert resolves once that group has logged nothing that meets the criteria for a whole time window, whether or not the tunnel is back - unless the monitor names the log that says it is back, as below.

### Resolved by a log

A device that reports a tunnel down usually reports it back up. **Resolved by Attributes** names that log: with it set, a group's alert or incident stays open until a log with those attributes arrives for the same group, instead of resolving when the group's logs stop.

Take a monitor that counts logs with `event.name` = `vpn.tunnel_down`, grouped by `event.device` and `vpn.tunnel.name`, with **Resolved by Attributes** set to `event.name` = `vpn.tunnel_up`. Tunnel `HQ-Branch1` going down opens its alert. The alert stays open through the night, though the firewall logs nothing more about the tunnel, and resolves when the firewall reports `HQ-Branch1` up. The tunnel dropping again opens a new alert.

- The field shows once **Group by Attributes** has an attribute. It takes up to 10 attributes, and a resolving log carries all of them.
- A resolving log belongs to a group when it has the group's values for the group-by attributes, so both kinds of log must carry those attributes.
- The monitor's telemetry services and time window apply to resolving logs too. Its text and severity filters do not: they describe the problem.
- A group whose newest log is a resolving one is closed. One that logged the problem again after it stays open.
- You can still resolve an alert yourself.

[Network Events](/docs/monitor/network-events) creates these monitors for you, one click per alert.

### Example: one alert per Sophos IPsec tunnel

This assumes the firewall's syslog lines are parsed into attributes with a [Key=Value Parser](/docs/telemetry/log-pipelines#keyvalue-parser), without a target prefix, so the tunnel name is the attribute `con_name`:

```text
log_component="IPSec" con_name="HQ-Branch1" status="Terminated" message="IPSec Connection HQ-Branch1 between 10.171.4.117 and 10.171.4.118 for Child HQ-Branch1 terminated."
```

:::steps
1. Create a **Logs** monitor and pick **A message appears**.
2. Set **Message contains** to `terminated` and the **Time window** to **Last 5 minutes**.
3. Under **More fields**, add the attribute filter `log_component` = `IPSec`.
4. In **Group by Attributes**, add `con_name`.
5. Keep the rule at **More than** `0`, and title the alert or incident `IPsec tunnel {{con_name}} terminated`.
:::

Each tunnel that logs a termination now gets its own alert - `IPsec tunnel HQ-Branch1 terminated`, `IPsec tunnel Branch2 terminated` - and each resolves on its own.

### Group values in titles and descriptions

Every group-by attribute's value is a [template variable](/docs/monitor/incident-alert-templating) in the alert or incident title, description, and remediation notes, the same way a metric series' labels are: grouping by `con_name` gives you `{{con_name}}`. A key with dots reads as a path, so `sophos.con_name` is `{{sophos.con_name}}`. When the title does not already name the group, the group is appended to it (`IPsec tunnel terminated - Con Name: HQ-Branch1`), and `{{seriesResourceSuffix}}` and `{{seriesResourceSummary}}` work as they do on metric monitors.

### How groups are counted

- Up to 10 attributes. Each distinct combination of their values is one group.
- A log that does not carry a group-by attribute is counted under an **empty value** for it, so logs missing the attribute form a group of their own whose alert names no value for it. If every alert arrives without a group value, check the attribute key - a log pipeline with a target prefix stores `con_name` as `sophos.con_name`.
- Group values longer than 256 characters are cut to 256.
- **Every group is evaluated on every check**, up to 10,000 groups. When more match, the check takes the groups with an alert or incident open first, then those with the most logs. Nothing opens or resolves for the rest on that check, and the monitor's log says how many they are. Then narrow the monitor's filters, or group by attributes with fewer values.

### Criteria evaluation differs

- **Every criteria is evaluated**, as on a grouped metrics monitor, so different groups can meet different criteria at once. Every criteria reads the group's log count, so two that one group meets are bands of one check: the group still gets one alert, from the first, so order the criteria most severe first.
- **A group only exists when it logged something in the time window.** **Equal To 0** and **Less Than** criteria therefore only fire for groups that logged at least once; to alert when logs stop arriving altogether, use a monitor without Group By.
- **Anomaly detection** (**Anomalously High**, **Anomalously Low**, **Anomalous**) is not evaluated per group - its baseline covers the whole monitor - so those filters never match on a grouped monitor.
- The monitor's status follows the first criteria any group meets among those that change the status: one that only alerts sets none. A criteria that only brings the monitor back to its default status, opening no alert or incident, waits for the groups that met a criteria setting another status, until each of them meets it or logs nothing in the time window. When no group meets a criteria that changes the status and none is waited for, the monitor returns to its default status.

## Troubleshooting

:::details The monitor is offline, but my service is logging
The count was 0, so the filters match none of the logs the service sends. Open the monitor's **Criteria** page (under **Configuration**) and click **Edit Criteria**: **Matching logs** shows what the filters match right now, and the chart in **When to alert** counts them in each window. The usual causes are a severity picked by the text the logger prints instead of its severity number (see [Log severity](#log-severity)), a service or attribute filter that does not match, and a time window shorter than the gap between the service's logs.
:::

:::details A spike happened, but nothing alerted
The criteria are checked from top to bottom and the first match decides. A broad criteria above the one you expected, such as **Log Count** **Greater Than** `0`, matches first and stops the rest. Put the most severe criteria at the top.
:::

:::details An anomaly criteria never fires
It is still learning: the monitor's services do not have two weeks of history yet, or the monitor filters by text or attribute and its logs are not kept for more than two weeks. On a monitor with **Group by Attributes**, anomaly conditions never match — use a threshold there.
:::

:::details Group alerts arrive without a group value
Logs that do not carry the group-by attribute are counted under an empty value. Check the key's exact name in the log explorer: a log pipeline with a target prefix stores `con_name` as `sophos.con_name`.
:::

## Next steps

:::cards
- [Log Pipelines](/docs/telemetry/log-pipelines): Parse log lines into attributes you can filter and group on.
- [Incident & Alert Templating](/docs/monitor/incident-alert-templating): Put group values and counts in titles and descriptions.
- [Metrics Monitor](/docs/monitor/metrics-monitor): Alert on a metric, per host or per container.
- [Traces Monitor](/docs/monitor/traces-monitor): Alert on failing spans the same way.
:::
