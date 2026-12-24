# Metrics Explorer

Metrics are the numbers your services and infrastructure report over time: request counts, latencies, CPU, queue depth. The Metrics explorer lists every metric your project receives, charts any of them, combines them with formulas, and turns a chart into a monitor or a dashboard widget.

:::cards
- [Find a metric](#find-a-metric): Search the list of metric names.
- [Chart a metric](#chart-a-metric): Aggregate, filter and group a query.
- [Combine queries with a formula](#combine-queries-with-a-formula): Error rates and other ratios.
- [Use what you charted](#use-what-you-charted): A monitor, a dashboard widget or a link.
- [Improve metrics and add missing ones with AI](#improve-metrics-and-add-missing-ones-with-ai): Pull requests that fix your metrics, and add the ones a service lacks.
:::

## How the explorer works

The explorer has two levels. The **Viewer** tab lists the metrics your project receives. Click one, and the metric explorer opens with a query for it: a metric, how to aggregate it, and how to filter and group it. Each query is a variable, `a`, `b` and so on, that a formula can use.

```mermaid title="From metric queries to a chart, a monitor or a dashboard"
flowchart TB
    a["Query a: requests,<br/>aggregated by Sum"] --> f["Formula:<br/>$b / $a * 100"]
    b["Query b: errors,<br/>aggregated by Sum"] --> f
    f --> chart["Chart: error rate<br/>in percent"]
    chart --> monitor["A metrics monitor"]
    chart --> dash["A dashboard widget"]
```

The explorer has six tabs:

| Tab | What it is for |
| --- | --- |
| **Viewer** | The list of metrics, each with a small chart and its latest value. It opens on the past hour. |
| **Insights** | Which services report metrics, and how many. |
| **AI** | The problems OneUptime finds in your metrics (too many values, histogram buckets that do not fit, missing metrics), and what OneUptime AI did about them. See [Improve metrics and add missing ones with AI](#improve-metrics-and-add-missing-ones-with-ai). |
| **PromQL** | Query your metrics with PromQL, the query language of Prometheus, and connect Grafana to them. See [Query Metrics with PromQL](/docs/telemetry/promql). |
| **Setup Guide** | How to send metrics with OpenTelemetry, using one of your ingestion keys. |
| **Settings** | **Pipeline Rules** and **Recording Rules**: what happens to metrics as they arrive. |

## Before you begin

- **Metrics arriving.** Send them with [OpenTelemetry](/docs/telemetry/open-telemetry), or from an agent such as the [Host OpenTelemetry Collector](/docs/telemetry/host-otel-collector) or the [Kubernetes Agent](/docs/telemetry/kubernetes-agent). Until the first data arrives, this page offers **Guided setup**, which takes you from your first logs, metrics and traces to alerts on them, beside **Send your first metrics**, the setup guide alone.
- **A role that reads telemetry.** Project Owner, Project Admin, Project Member, Viewer, Telemetry Admin, Telemetry Member or Telemetry Viewer, or a custom role with the Read Metrics permission. See [Telemetry](/docs/permissions/index#telemetry) for which metrics it reads.

## Find a metric

Go to **Products → Observability → Metrics**. The **Viewer** lists every metric your project has received, by name, each with a small chart of the time range and its latest value.

- Search names with bare words or `name:`, for example `name:http.server` finds `http.server.request.duration`. See [Search Syntax](/docs/telemetry/search-syntax#metrics).
- Filter by **Service** in the sidebar to see only the metrics one service reports. Click the minus beside a service to hide the metrics it reports instead.
- Click a metric to chart it in the metric explorer.

## Chart a metric

:::steps
### Open the metric

Click the metric in the **Viewer**. The explorer opens with one query, `a`, for the list's time range and filters.

### Choose how to aggregate it

Under **Aggregate by**, pick how the values in each point of the chart are combined: Avg, which is the default, Sum, Min, Max, Count, or a percentile, P50, P75, P90, P95 or P99. A percentile of a histogram metric, such as a request duration, is worked out from its buckets.

### Filter and group it

Open **Filters & grouping**. **Filter by attributes** keeps the data points whose attributes match, such as one `http.route`, and **Group by** draws one line per value of the attributes you pick, such as one line per host.

### Adjust the chart

Open **Display Settings** to pick the **Chart type** (Line, Area or Bar), set a **Warning Threshold** and a **Critical Threshold** to draw on the chart, or turn on **Convert to per-second rate**.
:::

> [!TIP]
> A counter that only ever goes up, such as `system.disk.io`, reads best as a rate. Turn on **Convert to per-second rate** to plot how fast it changes instead of its running total; the explorer suggests it when it sees such a counter.

A histogram, such as a request duration, is read by what was measured in each step of the chart, also when your service sends running totals, as OpenTelemetry SDKs and Prometheus do unless told otherwise. The average, the count and the percentiles of a step are those of its own requests, and a step without a request has no average and no percentile. **Count** with **Convert to per-second rate** draws requests per second. A running total does not hold the lowest and the highest value of a step, so **Min** and **Max** read them from the buckets that filled in it, as precisely as the buckets are.

Each query draws its own chart. To draw a query on the same chart as the one before it, turn on **Overlay with previous query** in its **Display Settings**.

An overlaid chart reads its left value axis in its first query's unit, and converts a query in another unit of the same kind into it, such as megabytes on a chart in gigabytes. A query in a unit of another kind, such as bytes on a chart in percent, is drawn against a second value axis on the chart's right, in its own unit, and the legend under the chart says which axis each series is drawn against. Only a third kind of unit fits neither axis: it is drawn to a scale of its own, with no axis, and the chart and the switch both say so. Read its values in the legend and the tooltip.

## Combine queries with a formula

:::steps
### Add the queries

Click **Add Metric** for each metric you need. The new queries are `b`, `c` and so on.

### Add a formula

Click **Add Formula** and write the **Formula** with the queries' variables, the operators `+`, `-`, `*`, `/`, `%` and `^`, and parentheses. For an error rate in percent, write `$b / $a * 100`.
:::

A variable can be written with or without its `$`, in any case. A formula that names a query you have not defined says so instead of drawing.

A query that counts what happened, the sum or the count of a counter or a histogram, has no data point in a step where nothing happened, so a formula reads it as 0 there: `$b / $a * 100` draws 0 in a step with no failure. A gauge, an average or a percentile with no data point is unknown, and the formula leaves that step out. It also leaves out a step none of its queries has a data point in, and one that ended less than a minute ago, whose last data points may still be arriving.

A series a collector marked stale, because its scrape failed or the series is gone, has no data point from that moment until its next value. A chart shows a gap there, never a 0, and an average, a minimum or a count of the step reads only the real values.

## Explore around a chart

The buttons above the charts work on the time range you are looking at:

| Button | What it does |
| --- | --- |
| **Logs** | Opens the [Logs Explorer](/docs/telemetry/logs-explorer) for this time range and your filters. |
| **Traces** | Opens the [Traces Explorer](/docs/telemetry/traces-explorer) for this time range and your filters. |
| **Investigate** | Opens a side panel with the logs, traces and exceptions of this time range. |
| **Events** | Marks the incidents and alerts of this time range on the charts. |
| **Compare** | Draws the previous period on each chart as a dashed line, so you can see what changed. |

Drag across a chart to zoom into a moment, and double-click to zoom back out: see [Zooming Into a Time Range](/docs/telemetry/charts-and-time-ranges).

## Use what you charted

- **Actions → Create monitor from this view** opens a new metrics monitor with these queries and formulas filled in. See [Metrics Monitor](/docs/monitor/metrics-monitor).
- **Actions → Add to dashboard** adds the chart to a dashboard you pick. You need permission to edit that dashboard.
- **Copy Link** copies a link to exactly this view: queries, formulas and time range.
- **Saved Views** keeps the view under a name for everyone in the project. The **Viewer** has saved views of its own, for its search and filters. Saved views work as they do in the [Logs Explorer](/docs/telemetry/logs-explorer#save-a-view).

## Metrics Insights

The **Insights** tab counts the metrics in a time range: **Active metrics**, **Reporting services** and the average per service. It groups the metrics into categories, and lists the services that report them. When a time range holds too much to count at once, the tab describes its newest part, and says since when.

## Improve metrics and add missing ones with AI

Every hour OneUptime looks through the metrics your services sent in the last hour for ones that record too many values, histograms whose buckets do not fit, and busy services that send no metrics for their requests. It files what it finds as AI insights, with the evidence. OneUptime AI then looks into each one, and opens a pull request to fix it when fixing is on. Nothing is ever merged: your team reviews each pull request.

Each hour OneUptime reads closely up to 10 of the metrics your services sent at least 1,000 data points for, and files four kinds of finding:

| Finding | When OneUptime files it | The pull request |
| --- | --- | --- |
| **High Cardinality** | An attribute the code sets on one of those metrics took 1,000 or more values in the hour, such as user IDs or full URLs, so every value is a series of its own. Or 50 or more of a service's metric names are one name with a different ID in it. | Stops recording the value on the metric, or takes the IDs out of its names. |
| **Wrong Histogram Buckets** | One of those metrics is a histogram that recorded 1,000 or more values, and 90% or more of them fell in its smallest bucket or above its largest one, or it has no buckets, so its percentiles cannot be told apart. | Gives the histogram buckets that fit its values, or fixes its unit. |
| **Missing Metrics** | A service sent 1,000 or more spans in the hour and has never sent a metric. | Adds the request count, errors and duration of its busiest operations as metrics. |
| **Missing Request Metrics** | A service sent 1,000 or more spans in the hour, and metrics, but has never sent a request metric for the HTTP requests, RPC calls or messages it handles, such as `http.server.request.duration`. | Adds those request metrics, with the OpenTelemetry instrumentation of its framework. |

When more metrics have that many data points, the next hours go on with the ones read longest ago, and a metric that was not read yet comes first. Metrics whose names differ only in an ID are read as one. **Missing Metrics** and **Missing Request Metrics** are each filed for up to three services an hour, and the next hours go on with the others.

A finding never stores an attribute's values: only the attribute's name, how many values it took and what they look like.

### Turn it on

**Metrics → AI → Settings** holds two switches: **Find metric problems and missing metrics**, on by default for every project (read-only; changes no code), and **Improve metrics and add missing ones with pull requests**, off until you turn it on. With **Enable AI** off, problems in your metrics are still found, but OneUptime AI does nothing with them. To open pull requests, OneUptime AI needs a repository connected in [Code](/docs/ai/ai-agent): the page says what is missing first. Each repository's code is changed on the Runner the repository picks in Code.

OneUptime AI opens at most 5 pull requests on its own each day (UTC), for all the telemetry it fixes together, one for each finding, and never more than a repository's limit on open AI pull requests.

### AI rules

With no rule, OneUptime AI looks into every problem it finds in your metrics right away, and opens a pull request for each one it can fix while fixing is on. The **AI rules** under **More settings** narrow that, in three steps:

| Step | What it decides |
| --- | --- |
| **Match** | Which services: the ones picked, the ones with certain labels, or the ones whose names match a pattern. |
| **Investigate** | **Right away**, or **Only if still found after a wait**: a problem that goes away during the wait is not looked into. |
| **Fix** | **Don't fix**, **Ask before fixing** or **Fix without asking**. Asking first leaves the pull request to a person: the finding offers **Fix with AI**. |

Under **More fields** a rule picks the code repositories, the MCP servers and the LLM provider OneUptime AI may use for it. With none picked, it may use any of them, and the project's default LLM provider. Its **AI context** holds [notes about what it matches](/docs/ai/ai-context#an-ai-rules-own-notes), which OneUptime AI reads after the project's.

### See what it did

- **Metrics → AI → Insights** lists what OneUptime found, each finding with its evidence and **Open in Metrics**, which opens its metric for its service, from the hour it was found in. A service with no metrics, or none for its requests, offers **Open in Traces** instead: the spans its metrics would measure.
- **Metrics → AI → Activity** lists every investigation and pull request, newest first, with how each one stands and what each investigation found. A pull request says how its task in Code stands now: a fix asked again with Try again after it failed no longer reads as failed, and names the pull request it opened.
- In Code, the task says OneUptime started it, with a link to its finding, and the pull request says why it was opened.

### Record request metrics without changing code

A **Missing Metrics** or **Missing Request Metrics** finding offers **Without changing code** beside **Fix with AI**: the OpenTelemetry Collector your traces go through records the request metrics from them. **Show the collector step** gives the lines to add, `spanmetrics` as an exporter of the traces pipeline and as a receiver of the metrics pipeline:

```yaml title="otel-collector-config.yaml"
connectors:
  spanmetrics:
    histogram:
      unit: s
    aggregation_temporality: AGGREGATION_TEMPORALITY_DELTA

service:
  pipelines:
    traces:
      receivers: [otlp]
      processors: [batch]
      exporters: [otlphttp, spanmetrics]
    metrics:
      receivers: [otlp, spanmetrics]
      processors: [batch]
      exporters: [otlphttp]
```

Restart the collector. Each service whose traces pass through it then sends `traces.span.metrics.calls` and `traces.span.metrics.duration` (in seconds) for each operation, span kind and status, and OneUptime no longer finds the problem, so resolve the finding. The connector counts every span the collector receives, even ones a sampler drops later. A service that sends straight to OneUptime needs a collector in front of it first: see [Send through an OpenTelemetry Collector](/docs/telemetry/open-telemetry#send-through-an-opentelemetry-collector).

## What happens to metrics as they arrive

**Metrics → Settings → Pipeline Rules** changes metrics as they arrive, before they are stored. Rules run in the order of the list, which you change by dragging; a rule for one service runs before the rules for every service.

| Rule type | What it does |
| --- | --- |
| Filter (allowlist) | Keeps only the data points that match, and drops the rest. |
| Drop | Drops the data points that match. |
| Rename Metric | Renames the metric. |
| Rename Attribute | Renames an attribute's key on matching data points. |
| Add Attribute | Adds an attribute to matching data points. |
| Remove Attribute | Removes an attribute, such as one with too many values to be useful. |
| Redact Attribute | Replaces an attribute's value with a placeholder. |
| Sample | Keeps a percentage of matching data points. |

A rule acts on every data point, or only on those its filters match. A filter compares the metric's name or one attribute with a value or a regular expression, or asks with **Matches Pattern Type** whether it holds an email address, a credit card number, a Social Security number, a phone number, an IP address, a postal code or a coordinate, found as a log or trace scrub rule of that **Pattern Type** finds one, under the attribute's key: a national phone number alone under `user.phone` is one, and so is a US ZIP code alone under `address.zip`. An attribute that holds a list or a map is read as the JSON text it is stored as, by **Matches Pattern Type** and by a regular expression, so a phone number sent as a number in `[{"system": "phone", "value": 2012345678}]` is one. The **Redact Attribute** rule [Data Security](/docs/data-security/telemetry) makes for an IP address, an email address, a card number, a phone number, a Social Security number, a postal code or a precise location in an attribute uses it. A Drop, Remove Attribute or Redact Attribute rule, which hides data, also matches its regular expression in a value read as Data Security reads it: with its percent-escapes read, as a form writes a URL's query string, with a plus sign for each space, with every script's digits read as ASCII digits, with a number's fullwidth signs and separators and the other dashes between its digits read as ASCII ones, and with fullwidth letters read as ASCII ones. The other rules match the value as it is written.

**Metrics → Settings → Recording Rules** works out new metrics from other metrics, every minute. See [Log Recording Rules](/docs/telemetry/log-recording-rules) for how recording rules work. A rule reads a histogram, an exponential histogram or a summary by its measurements, as a chart of the same metric does: **Count** is how many there were, **Average** is their sum divided by their count, and **Minimum** and **Maximum** are the smallest and the largest of them, as far as the data points say them. A rule created through the API can also record a percentile, `P50`, `P75`, `P90`, `P95` or `P99`, which is worked out from the buckets, or from the quantiles of a summary.

## Troubleshooting

:::details A counter's chart only ever goes up
It is a cumulative counter. Turn on **Convert to per-second rate** in the query's **Display Settings**.
:::

:::details The list says no metrics were found
Clear your search and filter chips first. If the list is still empty, no metrics have reached OneUptime yet: compare your setup with the **Setup Guide**.
:::

:::details A service's metrics are missing
Filter the **Viewer** by that **Service** and widen the time range. If they are still missing, your role's scope may leave that service out: see [Telemetry](/docs/permissions/index#telemetry).
:::

## Next steps

:::cards
- [Metrics Monitor](/docs/monitor/metrics-monitor): Get alerted when a metric crosses a threshold.
- [Authoring a Dashboard](/docs/dashboards/authoring): Put your charts side by side.
- [Search Syntax](/docs/telemetry/search-syntax): Every filter the search box understands.
:::
