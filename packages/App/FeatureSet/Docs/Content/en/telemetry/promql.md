# Query Metrics with PromQL

PromQL is the query language of Prometheus, and the one most people who chart metrics already know. OneUptime reads your project's metrics with it: on the **PromQL** tab of Metrics, and through a Prometheus-compatible API that Grafana, or any tool with a Prometheus data source, can point at.

:::cards
- [Write a query](#write-a-query): Run PromQL on the Metrics page and see a graph or a table.
- [How metrics are named](#how-metrics-are-named): How OpenTelemetry names and attributes read in PromQL.
- [Connect Grafana](#connect-grafana): Add OneUptime as a Prometheus data source.
- [Limits](#limits): What a query may read, and for how long.
:::

## How it works

The PromQL tab and Grafana ask the same API. OneUptime checks that the caller may read the project's metrics, reads only the services they may read, and evaluates the query the way Prometheus does.

```mermaid title="From a PromQL query to your metrics and back"
flowchart TB
    T["The PromQL tab,<br/>Grafana or curl"] --> A["/api/prometheus:<br/>checks who is asking"]
    A --> E["Evaluates the query<br/>the way Prometheus does"]
    E --> M["Reads the project's<br/>metrics, only the services<br/>the caller may read"]
    M --> R["Answers in the<br/>Prometheus format"]
```

## Before you begin

- **Metrics arriving.** Send them with [OpenTelemetry](/docs/telemetry/open-telemetry), or from an agent such as the [Host OpenTelemetry Collector](/docs/telemetry/host-otel-collector).
- **A role that reads metrics.** Project Owner, Project Admin, Project Member, Viewer, Telemetry Admin, Telemetry Member or Telemetry Viewer, or a custom role with the Read Metrics permission. A role limited to some services reads only their metrics.
- **For Grafana or a script: a project API key** with one of those roles or the Read Metrics permission. See [Create an API key](/docs/api-reference/api-reference#create-an-api-key). On OneUptime Cloud, API keys need the **Growth** plan.

## Write a query

:::steps
### Open PromQL

Open **Metrics** and click the **PromQL** tab.

### Write the query

Type it in the editor, pick an example under **Examples**, or start from **Add a metric name**, which lists your project's metrics as PromQL names them.

### Run it

Click **Run Query**, or press Ctrl+Enter (⌘+Enter on a Mac). **Graph** draws the query over the time range; **Table** shows each series' value at the end of it.
:::

A few queries to start from:

```text title="PromQL"
# Requests per second, by service
sum by (job) (rate(http_requests_total[5m]))

# The 95th percentile of a latency histogram
histogram_quantile(0.95, sum by (le) (rate(http_server_request_duration_seconds_bucket[5m])))

# The five hosts using the most memory
topk(5, system_memory_usage)
```

The editor shows what went wrong with a query that does not run, and where: `rate(http_requests_total)`, for example, says the function needs a range such as `[5m]`.

## When a query finds nothing

Prometheus answers a mistyped metric name and a quiet hour alike: with nothing. OneUptime says which of the two it is. The reason stands under the query on the **PromQL** tab, in the settings of a [dashboard widget](/docs/dashboards/data-sources) and in a [metrics monitor](/docs/monitor/metrics-monitor), and in the widget itself, under the line that says there is no data.

| What it says | What to do |
| --- | --- |
| There is no metric called `http_requsts_total`. Did you mean `http_requests_total`? | Click the name it suggests, and it takes the place of yours in the query. If it suggests none, check that the metric is sent. |
| `http_requests_total` has no label `staus_code`. It has `status_code`, `method`. | Use a label the metric has. Those most like yours come first. |
| `http_requests_total` has data in this time range, but none with `method="PUT"`. | Check the value: the metric has the label, but never with this value. |
| `http_requests_total` exists, but has no data in this time range. | Look at a longer time range, or check what sends the metric. |
| `rate()` needs at least two data points in its range, and `http_requests_total` has fewer in `[1m]`. Try `[5m]`. | Use the longer range. OpenTelemetry sends a metric once a minute unless it is told otherwise, so `[1m]` often holds a single point. |
| `histogram_quantile()` needs the label `le`, and this query leaves it out. | Keep the label when you aggregate the buckets: `sum by (le) (...)`. |
| The metrics and labels in this query exist, but it has no result in this time range. | The names are right. Look at the rest of the query: a comparison such as `> 0.5` may hold for no series. |

- **Only what you may read is told.** A metric of a service you may not read does not exist for you.
- **A [public dashboard](/docs/dashboards/sharing) says only that there is no data.** Its visitors are not told which metrics and labels your project has.
- **Grafana does not show the reason.** The API answers an empty result as Prometheus does. Run the query on the **PromQL** tab to read why.

## How metrics are named

OneUptime stores metrics the OpenTelemetry way. PromQL reads them the way Prometheus' own OpenTelemetry support names them, so a query written for Prometheus works here:

| In OneUptime | In PromQL |
| --- | --- |
| A gauge `system.cpu.utilization`, in `1` | `system_cpu_utilization_ratio`, or `system_cpu_utilization` |
| A gauge `system.memory.usage`, in `By` | `system_memory_usage_bytes`, or `system_memory_usage` |
| A counter `http.requests` | `http_requests_total`, or `http_requests` |
| A histogram `http.server.request.duration`, in `s` | `http_server_request_duration_seconds_bucket` (with `le`), `_count` and `_sum`, or the same without `_seconds` |
| A summary `rpc.latency` | `rpc_latency` (with `quantile`), `_count` and `_sum` |
| An attribute `http.route` | The label `http_route` |
| A resource attribute `service.name` | The label `resource_service_name`, and `job` |
| A resource attribute `service.instance.id` | The label `resource_service_instance_id`, and `instance` |

- **Dots and dashes become underscores** in metric and label names. To name a metric or a label exactly as it is stored, quote it, as Prometheus 3 does: `{"http.requests", "http.route"="/checkout"}`.
- **The unit is part of the name**, as Prometheus 3 and the OpenTelemetry Collector write it: `s` adds `_seconds`, `By` `_bytes`, `By/s` `_bytes_per_second` and `%` `_percent`; a gauge in `1` ends in `_ratio` and a counter in `_total`, and a unit in braces, such as `{request}`, adds nothing. The name without its unit finds the metric too, and **Add a metric name** lists each metric with it.
- **Delta counters are added up** from the start of the query's time range, so `rate()` and `increase()` read them like any other counter.
- **Exponential histograms** have `_count` and `_sum`, but no buckets.
- **A series ends where it is marked stale**, as in Prometheus. When a collector's Prometheus receiver sends a stale marker, because a scrape failed or the series is gone, a selector finds nothing of the series from that moment until its next sample. Its last value does not stand for the five-minute lookback. Ranges, `rate()` and the `_over_time` functions read only the samples.

## Connect Grafana

:::steps
### Create an API key

In OneUptime, open **Project Settings → Advanced → API Keys** and click **Create API Key**. Give the key a role that reads telemetry, or the Read Metrics permission.

### Add a Prometheus data source

In Grafana, open **Connections → Data sources → Add data source** and pick **Prometheus**.

### Enter the server URL

Set **Prometheus server URL** to your OneUptime address followed by `/api/prometheus`. On OneUptime Cloud, that is `https://oneuptime.com/api/prometheus`. The **PromQL** tab shows the address of your own server, with a copy button.

### Send the API key

Under **HTTP headers**, add the header `Authorization` with the value `Bearer` followed by a space and your API key. Basic authentication works too: any user name, with the API key as the password.

### Set the scrape interval

Under **Interval behavior**, set **Scrape interval** to how often your metrics are sent: `60s` for OpenTelemetry's SDKs, unless you told them otherwise. Grafana assumes 15 seconds, so `$__rate_interval` is one minute there, and `rate()` finds too few points of a metric sent once a minute.

### Save and test

Click **Save & test**. Grafana runs a query, and says the data source works.
:::

Any other Prometheus client works the same way. With curl:

```bash title="Query OneUptime's Prometheus API"
curl -H "Authorization: Bearer $ONEUPTIME_API_KEY" \
  "https://oneuptime.com/api/prometheus/api/v1/query?query=up"
```

## The API

The API answers the Prometheus HTTP API's routes, with `GET` or `POST`, under `/api/prometheus`:

| Route | What it answers |
| --- | --- |
| `/api/v1/query` | A query at one time (`time`, by default now). |
| `/api/v1/query_range` | A query at every `step` from `start` to `end`. |
| `/api/v1/series` | The series that `match[]` selects. |
| `/api/v1/labels` | Label names, of the series `match[]` selects or of every metric. |
| `/api/v1/label/<name>/values` | One label's values. `__name__` lists the metric names. |
| `/api/v1/metadata` | Each metric's type, help and unit. |

Times are Unix seconds or RFC 3339, durations are seconds or a duration such as `15s`, and answers are in Prometheus' format. `/api/v1/status/buildinfo` answers as a Prometheus 3 server; rules and alerts are empty, because OneUptime alerts with [monitors](/docs/monitor/metrics-monitor).

Answers are kept for a few seconds. A query whose time, or whose range's end, is now is worked out at most once every 15 seconds and shared by everyone who asks it and may read the same services; a range of more than an hour is worked out at most every 30 seconds, of more than a day every 45, and of a week or more every 60. So the viewers of a dashboard share one answer, and its newest point can be that many seconds old. A query of an earlier time or range answers exactly the time it asks. A query answered from what was kept counts toward the 12,000 requests a minute, not toward the 1,200.

## What PromQL covers

- **Selectors** with every matcher (`=`, `!=`, `=~`, `!~`), ranges, `offset`, `@` (with `start()` and `end()`) and subqueries.
- **Operators**: arithmetic, comparisons (with `bool`), `and`, `or`, `unless`, and vector matching with `on`, `ignoring`, `group_left` and `group_right`.
- **Aggregations**: `sum`, `avg`, `min`, `max`, `count`, `group`, `stddev`, `stdvar`, `topk`, `bottomk`, `quantile` and `count_values`, with `by` or `without`.
- **Functions**: `rate`, `irate`, `increase`, `delta`, `idelta`, `deriv`, `predict_linear`, `histogram_quantile`, every `*_over_time` function, `changes`, `resets`, `absent`, `label_replace`, `label_join`, `sort`, `clamp`, `round`, the math and date functions, and more.

Prometheus' native histogram functions, such as `histogram_count()`, are not available: OneUptime stores histograms with buckets, which `histogram_quantile()` and the `_count` and `_sum` series read.

## Limits

Every query is bounded, so a dashboard of many panels cannot overload OneUptime:

| Limit | Value |
| --- | --- |
| Points in one series of a range query | 11,000 |
| Samples one query may read and hold | 5,000,000 |
| Metric points one selector may read | 1,000,000 |
| Metrics, labels or values one list holds | 10,000 |
| Metric points a list of labels or values is made from, the newest first | 10,000,000, or 2 GB |
| Time a read may take | 30 seconds |
| Time evaluating may take | 30 seconds |
| How far back a selector looks for a series' latest sample | 5 minutes |
| A subquery's step, when the query leaves it out | 1 minute |
| Requests a project may send each minute | 12,000 |
| Requests each minute not answered from what was kept | 1,200 |

## Troubleshooting

:::details Grafana says the data source does not work
Check the URL ends in `/api/prometheus`, and the `Authorization` header holds `Bearer`, a space and the API key. A key with no role that reads metrics is refused: give it one in **Project Settings → Advanced → API Keys**.
:::

:::details A metric from the explorer finds nothing
Its PromQL name has underscores where the stored name has dots, and a histogram is read through `_bucket`, `_count` or `_sum`. **Add a metric name** on the PromQL tab lists every name as PromQL writes it.
:::

:::details "The query reads more than 1,000,000 metric points"
The query asks for more than a read may hold. Add label matchers, shorten the time range, or use a larger step.
:::

:::details "This project sent more queries this minute than OneUptime answers."
The project's dashboards, Grafana and scripts together sent more than 1,200 requests this minute that were not answered from what was kept, or more than 12,000 in all. The panels load again in the next minute; refresh dashboards less often to stay under it.
:::

## Next steps

:::cards
- [Metrics Explorer](/docs/telemetry/metrics-explorer): Chart metrics without writing a query.
- [Metrics Monitor](/docs/monitor/metrics-monitor): Alert on a metric or a PromQL expression, one incident per series.
- [External Data Sources](/docs/dashboards/data-sources): Chart PromQL on your dashboards, over this project's metrics or an outside Prometheus.
- [LogQL](/docs/telemetry/logql): Query logs with LogQL, and from Grafana's Loki data source.
:::
