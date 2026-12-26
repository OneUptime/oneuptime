# Traces Monitor

A Traces monitor counts the spans your services send to OneUptime that match your filters — span name, status, service, attributes — over a time window, and changes the monitor's status, creates an alert or declares an incident when the count meets your criteria. Use it to alert on failing requests to an endpoint, a spike of error spans, or a service that has stopped sending traces.

:::cards
- [Create the monitor](#create-a-traces-monitor): Pick the spans to count and when to alert.
- [Span status codes](#span-status-codes): What OK, ERROR and UNSET mean, and which to filter on.
- [How it is evaluated](#how-it-is-evaluated): The time window, the count and the one-minute cycle.
- [Criteria](#criteria): Thresholds, anomaly detection and the defaults.
:::

## How it works

```mermaid title="Every minute, a Traces monitor counts and checks"
flowchart TB
    App["Your services"] -->|OpenTelemetry| Store[("Spans in OneUptime")]
    Store --> Count["Count matching spans<br/>in the time window"]
    Count --> Check{"Criteria met?"}
    Check -->|"First match"| Act["Change status,<br/>alert or incident"]
    Check -->|None| Default["Default status"]
```

Every minute, OneUptime counts the spans that match the monitor's filters and started within its time window. It checks that count against the monitor's criteria from top to bottom, and the first criteria that matches decides what happens. When none matches, the monitor goes back to its default status.

## Before you begin

- Your services send traces to OneUptime over OpenTelemetry. See [OpenTelemetry](/docs/telemetry/open-telemetry).
- Look up the exact span name you want to watch in the trace explorer: span names are set by your instrumentation, for example `POST /api/checkout` or `GET`.

## Create a traces monitor

:::steps
### Start a new monitor

Go to **Monitors** and click **Create Monitor**. Or, in the trace explorer, filter the spans you want to hear about and click **Create monitor** (the bell) in its toolbar: the new monitor starts out watching the explorer's services, statuses, span name and attributes. A service's **Traces** tab has the same button, and its monitor watches that service.

### Choose Traces

Under **Monitor Type**, click **More monitor types** and pick **Traces** under **Telemetry**, or type `traces` in the search box. Enter a **Name**, then click **Next**.

### Pick what the monitor tells you about

Under **What should this monitor tell you about?**, pick **Too many failed requests** or **Requests stop**. Each fills in the spans to watch and the rule, which you can change below. Pick **Something else** to set them up yourself.

### Choose the spans to count

In **Spans to watch**, set **Span Status** and **Span name contains**. A filter you leave empty matches every span. **Matching spans**, under the filters, shows the spans they match right now.

### Narrow them down (optional)

Open **More fields** to filter by telemetry service, infrastructure entity or attribute, to count only the spans that took at least a given time, or to raise one alert per value of an attribute with **Group by Attributes**.

### Say when to alert

In **When to alert**, pick a **Condition**, the **Number of spans** and a **Time window**. The sentence under them says the rule back in plain words. The chart under it counts the matching spans in each window over the last hours, draws the rule's number as a line, and says how often the rule would have alerted. Its button offers a number the rule would not have passed in that time.

### Choose what happens

In **What happens**, pick **Create an alert**, **Declare an incident** or **Both**, and give it a title and a severity. While the rule matches, the monitor shows the status under **More fields**; when it stops matching, the monitor goes back to its default status and the alert or incident resolves itself.

### Create the monitor

Click **Create Monitor**. The monitor opens on its **Overview** page, and its first evaluation runs within a minute.
:::

> [!TIP]
> To be told when an AI feature answers badly — failed, refused, cut off, empty, flagged or slow answers — pick **AI / LLM** under **Telemetry** instead. It reads the AI calls in your traces for you, with no span filters to write. See [AI / LLM Observability](/docs/telemetry/ai-llm-observability#get-told-when-the-ai-answers-badly).

## What it queries

| Field | What it matches | Default |
| --- | --- | --- |
| **Span Status** | Spans with any of the chosen statuses: **Unset**, **Ok** or **Error**. | Empty: every status |
| **Span name contains** | Spans whose name contains this text, ignoring case. | Empty: every span |
| **Time window** (in **When to alert**) | Spans that started in the last 5 seconds up to the last 24 hours. | **Last 5 minutes** |
| **Filter by Service** (under **More fields**) | Spans from any of the chosen services. | Empty: every service |
| **Filter by Infrastructure Entity** (under **More fields**) | Spans from any of the chosen hosts, pods, containers and other entities. | Empty: every entity |
| **Filter by Attributes** (under **More fields**) | Spans whose attributes meet every condition. Each condition has its own operator, such as equals or contains. | Empty: no condition |
| **Takes at least (ms)** (under **More fields**) | Spans that took this long or longer, in milliseconds, such as 5000 for a five-second cold start. | Empty: any duration |
| **Group by Attributes** (under **More fields**) | Not a filter: one count, and one alert or incident, per combination of these attributes' values. See [One alert per group](#one-alert-per-group). | Empty: every matching span counts together |

All the filters you set must match for a span to be counted. The spans behind an alert or an incident the monitor opens are listed with the same filters, **Takes at least (ms)** included as a **Duration** filter, so they are the spans it counted.

### Span Status Codes

- **OK** — The operation was explicitly marked successful, by application code or a trace pipeline
- **ERROR** — The operation encountered an error
- **UNSET** — No error status was set. This is the OpenTelemetry default status

UNSET does not mean data is missing. OpenTelemetry instrumentation sets ERROR when an operation fails and leaves successful spans UNSET, so on a healthy service most spans are UNSET. OneUptime shows them in green as "Unset (no error)". Recording an exception does not change a span's status, so an UNSET span can still have exceptions; they are listed with the span. To alert on failures, filter on ERROR. To count every span that did not fail, select both OK and UNSET.

If you want successful requests to show as OK, add a trace pipeline under **Traces > Settings > Pipelines** with the filter condition **Status = Unset** and a **Status Remapper** that maps `http.response.status_code` values such as `200` to Ok.

## How it is evaluated

- **Every minute.** A Traces monitor is not checked by probes, so it has no interval to set and no **Probes & Interval** page.
- **One number per evaluation.** The monitor counts the spans that match every filter and started within the **Time window** before the evaluation. With **Last 5 minutes**, each evaluation looks back five minutes, so the windows of consecutive evaluations overlap. A span counts by when it started, but arrives once it has ended: choose a window longer than the slowest requests you want to catch.
- **No spans is a count of 0.** A service that stops sending traces produces 0, which is what **Requests stop** looks for.
- **OneUptime's own downtime is not silence.** While the time window holds time OneUptime itself was not receiving data — it was restarting, being upgraded or catching up — the check waits: the status does not change, and no incident or alert is opened or resolved. See [When OneUptime Is Not Receiving Data](/docs/monitor/when-oneuptime-is-not-receiving).
- **Criteria from top to bottom.** The first criteria that matches decides, so put the most severe one first.

Each status change, with the reason for it, is recorded on the monitor's **Status Timeline**.

## One alert per group

With **Group by Attributes** set, the monitor counts the matching spans per combination of the attributes' values, and each group raises its own alert or incident and resolves it on its own. A mobile app's **Device Stopped Reporting** recommendation groups by `resource.app.installation.id`, one group per install of the app.

A device that stops sending spans leaves no span in the window to make a group of. So a grouped monitor whose rule can match no span, such as **Fewer than** `1`, also counts each group that sent spans in the week before the window and none in it, as 0. A group quiet for longer than that week drops out, and its alert resolves.

When none of the groups sends a span, the whole app went quiet, not one device: no group alerts, and the open alerts stay open until spans arrive. An ungrouped monitor, such as **App Stopped Reporting**, alerts on that. Every group is judged on every check, up to 10,000 that sent spans and 10,000 that went quiet. When there are more, nothing opens or resolves for the rest on that check, and the monitor's log says how many they are: narrow the monitor's filters, or group by attributes with fewer values.

## Criteria

A Traces monitor's criteria have one **Filter Type**: **Span Count**, the number of spans that matched in the window. **When to alert** sets up one criteria, its **Condition** reading **More than**, **At least**, **Fewer than**, **At most**, **Exactly**, **Unusually high**, **Unusually low** or **Unusually high or low**. For several criteria, or one with more than one filter, click **Edit as custom criteria** under **More fields** in **What happens**: each criteria there has a **Filter Condition** and, for a threshold condition, a **Value**.

| Filter Condition | Matches when the span count is… |
| --- | --- |
| **Greater Than** | above the value |
| **Greater Than Or Equal To** | the value or above |
| **Less Than** | below the value |
| **Less Than Or Equal To** | the value or below |
| **Equal To** | exactly the value |
| **Anomalously High** | above the range expected for this hour of the week |
| **Anomalously Low** | below that range |
| **Anomalous** | outside that range, either way |

The anomaly conditions take no **Value**. Pick a **Sensitivity** — Low, Medium (the default) or High — and, in the custom criteria, a **Baseline Window** of 14 (the default), 28, 60 or 90 days. OneUptime turns the count into a per-minute rate and compares it with windows of the same length around the same time in earlier weeks, as far back as the **Baseline Window** goes; what is happening now is never part of that comparison. The baseline counts with all of the monitor's filters, its span name and attribute filters included. A monitor with one of these needs the stored spans of more than two weeks: where spans are kept for less, the criteria goes on learning and never fires. Minutes with no spans count too, so a service that is often quiet does not read as unusually low for being quiet. A window reads as unusually high only against the windows that held spans, and only with at least 20, 10 or 5 spans in it at Low, Medium or High sensitivity, so neither a job's usual burst nor a quiet service's first few spans fire. Until the monitor's services have two weeks of history, the criteria is still learning and does not fire.

A Traces monitor made in Create Monitor starts on the rule of what you picked under **What should this monitor tell you about?**:

| Pick | Rule | What happens |
| --- | --- | --- |
| **Too many failed requests** | **Span Status** **Error**, **More than** `10` in **Last 5 minutes** | Creates an alert, which resolves itself |
| **Requests stop** | **Exactly** `0` in **Last 10 minutes** | Declares an incident, which resolves itself |

A Traces monitor created through the API or Terraform has only the criteria you give it. Without any, it is never judged and stays in the status it started in. These two are a start:

| Criteria | Filter | Effect |
| --- | --- | --- |
| Check if … is offline | **Span Count** **Equal To** `0` | Marks the monitor offline and declares an incident, resolved automatically |
| Check if … is online | **Span Count** **Greater Than** `0` | Marks the monitor online |

## Worked example: failed checkout requests

In five minutes, the checkout service records 1,200 spans named `POST /api/checkout`: 1,150 UNSET, 20 OK and 30 ERROR. The same monitor counts very different numbers depending on **Span Status**:

| Span Status | Span Count | What it measures |
| --- | --- | --- |
| **Error** | 30 | Requests that failed |
| **Ok** | 20 | Only the requests your code marked successful |
| **Unset** and **Ok** | 1,170 | Every request that did not fail |
| Empty | 1,200 | Every request |

To be paged when more than 10 checkout requests fail in five minutes:

- **Span name contains**: `POST /api/checkout`
- **Time window**: **Last 5 minutes**
- **Span Status**: **Error**
- **When to alert**: **More than** `10`
- **What happens**: **Declare an incident**

With 30 failed requests, the rule matches and the incident is declared. Once five minutes pass with 10 or fewer failures, the rule stops matching, the monitor is back online and the incident resolves itself.

## Troubleshooting

:::details The monitor counts no spans for my endpoint
**Span name contains** is matched against the span's name, and instrumentation often names server spans after the route (`POST /api/checkout`) or only the method (`GET`). Find the exact name in the trace explorer. Then open the monitor's **Criteria** page (under **Configuration**) and click **Edit Criteria**: **Matching spans** shows what the filters match right now.
:::

:::details Successful requests are not counted when I filter on Ok
Most instrumentation leaves successful spans UNSET, not OK — see [Span Status Codes](#span-status-codes). Select both **Unset** and **Ok**, or add the trace pipeline described there.
:::

:::details A span has an exception but is not counted as an error
Recording an exception does not change a span's status. Filter on **Error**, or use an [Exceptions monitor](/docs/monitor/exceptions-monitor) to alert on the exceptions themselves.
:::

:::details An anomaly criteria never fires
It is still learning: the monitor's services do not have two weeks of history yet within the **Baseline Window**, or the monitor filters by span name or attribute and its spans are not kept for more than two weeks. On a monitor with **Group by Attributes**, anomaly conditions never match; use a threshold there.
:::

## Next steps

:::cards
- [Exceptions Monitor](/docs/monitor/exceptions-monitor): Alert on the exceptions your services record.
- [Logs Monitor](/docs/monitor/logs-monitor): Alert on log volume and content.
- [Search Syntax](/docs/telemetry/search-syntax): Find span names and statuses in the trace explorer.
- [Incident & Alert Templating](/docs/monitor/incident-alert-templating): Write useful alert titles and descriptions.
:::
