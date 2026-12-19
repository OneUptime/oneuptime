# Monitor OneUptime

OneUptime records how it is doing as it runs: the requests it answers, the jobs it queues and runs, its databases, its event loop, the telemetry it takes in and the notifications it sends, with traces and logs of the same work. Send them to a OneUptime project, an OpenTelemetry Collector, Datadog, or Prometheus and Grafana, and you see a slow queue or a failing job before the people who rely on OneUptime do.

:::cards
- [Send it to this OneUptime](#send-it-to-this-oneuptime): One switch in the Admin Dashboard, with a project, a dashboard and alerts.
- [Turn it on](#turn-it-on): The exporter's settings, and each Docker Compose service's switch.
- [Where to send it](#where-to-send-it): A OneUptime project, a collector, Datadog, Prometheus.
- [Alerts to start from](#alerts-to-start-from): Seven alerts, each with its query.
- [The metrics](#the-metrics): Every metric, with its unit and attributes.
:::

## How it works

```mermaid title="Two ways out"
flowchart TB
    oneuptime["OneUptime's services:<br/>app, worker, probes, runner"]
    otlp["OTLP over HTTP:<br/>traces, metrics, logs"]
    scrape["/metrics on a port<br/>of each service"]
    backend["A OneUptime project,<br/>a collector, Datadog,<br/>Prometheus"]
    prometheus["Prometheus,<br/>then Grafana"]
    oneuptime -->|"sends"| otlp
    otlp --> backend
    oneuptime -->|"serves"| scrape
    prometheus -->|"scrapes"| scrape
```

OneUptime sends its traces, metrics and logs over OTLP to the endpoint you set, and can also serve the same metrics in Prometheus's format for a Prometheus to scrape. Use either, or both: they read the same metrics.

## Before you start

- **Send it to another OneUptime where you can.** OneUptime Cloud, or a second installation, keeps telling you while this one is slow or down. An installation that watches itself, as [Send it to this OneUptime](#send-it-to-this-oneuptime) sets up, stops telling anyone when it stops, and while it is overloaded, its own telemetry adds to the load.
- **Keep the log level at INFO when it sends to itself.** At DEBUG, OneUptime logs as it takes telemetry in, so the logs it sends itself make more logs, and those more again. The Admin Dashboard's switch keeps the logs it sends at INFO and above. With an endpoint of your own that is this OneUptime, leave `LOG_LEVEL` in `config.env`, or `logLevel` in the Helm chart, at `INFO` or above.
- **Watch it from outside as well.** Its own telemetry stops when it does. Have it send a heartbeat to OneUptime Cloud, with `SELF_HEARTBEAT_URL` in Docker Compose or `selfMonitoring.heartbeatUrl` in the Helm chart, and you hear when it stops. The [Docker Compose](/docs/installation/docker-compose) and [Kubernetes and Helm](/docs/installation/kubernetes) guides say how, under Watch OneUptime from outside.

## Send it to this OneUptime

On a self-hosted OneUptime, one switch sends its telemetry to a project of its own, with no change to `config.env` or the Helm values, and no restart. A master admin opens **Admin Dashboard → Settings → Server → Monitor This OneUptime**, which the **Monitor OneUptime** line at the foot of **OneUptime Health** opens too, and turns on **Send OneUptime's Own Telemetry**. It makes these, or finds again the ones it made before:

- A project, **OneUptime (this instance)**, owned by the master admin who turned it on.
- A Server [ingestion key](/docs/telemetry/ingestion-keys) in it, which OneUptime's services send with.
- A dashboard, **OneUptime**: requests and 5xx answers by route, the jobs waiting in each queue, the database's connections, what ingestion took and refused, each service's event loop and memory, and the notifications sent and failed.
- A [Metrics Monitor](/docs/monitor/metrics-monitor) for each of the [alerts below](#alerts-to-start-from) but `OneUptimeMetricsDown`, which reads a series only Prometheus records. Each opens an alert.

Within a minute, every OneUptime server process starts sending its metrics, traces and logs there, as the service `api`, and each global probe does too at its next check-in, as `probe`. The page lists each service as it arrives, with when it was last heard from. The probes of a project, the runner and the ingress send nothing there.

While it is on:

- **The services' own switches give way.** A `DISABLE_TELEMETRY_FOR_APP` or `DISABLE_TELEMETRY_FOR_PROBE` of `true`, or a `disableTelemetryCollection` of `true` in the Helm chart, no longer keeps the telemetry of the server and the global probes off.
- **An endpoint of your own comes first.** A service whose environment names one, with `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` or `openTelemetryExporter.endpoint`, sends there as before, and not to this project. The page says so.
- **It does not feed on itself.** The logs it sends stop at INFO, whatever `LOG_LEVEL` says. The requests that bring its own telemetry in are neither traced nor logged at DEBUG, and all it sends carries the resource attribute `oneuptime.self`, set to `true`.

Turn the switch off, and every service stops sending within a minute. The project, its dashboard, its monitors and their data stay, and turning it on again sends to the same project. A dashboard or monitor you deleted is not made again. A project that was deleted is made again, with all of it, and a key that was deleted, turned off or has expired is replaced.

The project is on the OneUptime it watches, so it goes quiet when OneUptime stops. Keep a heartbeat going to another OneUptime as well, as [Before you start](#before-you-start) says: the page shows whether that heartbeat is answered. OneUptime Cloud has no such switch, as its own team watches it.

## Turn it on

Point OneUptime at an endpoint that takes OTLP over HTTP:

:::tabs
@tab Kubernetes
```yaml
openTelemetryExporter:
  endpoint: https://oneuptime.example.com/otlp
  headers: x-oneuptime-token=YOUR_INGESTION_KEY
```
Every pod that runs OneUptime's code sends it: `app`, `worker`, the probes, `nginx`, the global runner and the rest. A workload whose `disableTelemetryCollection` is `true` sends nothing; each is `false` by default.
@tab Docker Compose
```bash
OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT=https://oneuptime.example.com/otlp
OPENTELEMETRY_EXPORTER_OTLP_HEADERS=x-oneuptime-token=YOUR_INGESTION_KEY
DISABLE_TELEMETRY_FOR_APP=false
DISABLE_TELEMETRY_FOR_PROBE=false
DISABLE_TELEMETRY_FOR_RUNNER=false
DISABLE_TELEMETRY_FOR_INGRESS=false
```
Set them in `config.env`, then run `npm start`. Each service has a switch of its own, and each is `true` in `config.example.env`, so a service sends nothing until its switch is `false`.
:::

| Switch | The Docker Compose services it covers |
| --- | --- |
| `DISABLE_TELEMETRY_FOR_APP` | `app`, and the `worker`, `critical-worker` and `telemetry-writer` that `docker-compose.scale.yml` adds |
| `DISABLE_TELEMETRY_FOR_PROBE` | `probe-1` and `probe-2` |
| `DISABLE_TELEMETRY_FOR_RUNNER` | `global-runner`, which runs runbooks and code fixes |
| `DISABLE_TELEMETRY_FOR_INGRESS` | `ingress`, the nginx in front of OneUptime |

OneUptime adds `/v1/traces`, `/v1/metrics` and `/v1/logs` to the endpoint itself. It sends nothing without a header: write each as `name=value`, and separate several with `;`. For a collector that asks for no header, such as an OpenTelemetry Collector, the Datadog Agent or Prometheus, set the headers to `none`. At startup, OneUptime logs a warning when it sends nothing, and says why.

### The settings

| Docker Compose (`config.env`) | Helm chart | What it does |
| --- | --- | --- |
| `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | `openTelemetryExporter.endpoint` | Where to send traces, metrics and logs, over OTLP and HTTP |
| `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` | `openTelemetryExporter.headers` | The headers to send them with, or `none` |
| — | `openTelemetryExporter.existingSecret.name` | A Secret of yours that holds the headers, so no pod spec does |
| `OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY` | `openTelemetryExporter.metricsTemporality` | `delta` for a OneUptime project; empty, running totals, for Prometheus and most other backends |
| `OPENTELEMETRY_TRACES_SAMPLE_RATIO` | `openTelemetryExporter.tracesSampleRatio` | The share of requests, jobs and scheduled runs whose traces are sent, from `0` to `1` |
| `OPENTELEMETRY_PROMETHEUS_PORT` | `metrics.prometheus.port` | The port of the Prometheus endpoint: see [Prometheus and Grafana](#prometheus-and-grafana) |

## Where to send it

### A OneUptime project

Send it to a project on OneUptime Cloud, with `https://oneuptime.com/otlp` as the endpoint, or on a second installation of your own. Create a Server [ingestion key](/docs/telemetry/ingestion-keys) in that project, and send it as `x-oneuptime-token=YOUR_INGESTION_KEY`. For a project on this OneUptime, the Admin Dashboard's switch makes the project and its key for you: see [Send it to this OneUptime](#send-it-to-this-oneuptime).

Set the metrics temporality to `delta`: the project's charts add up the points of each step, so they read the counts and percentiles of a time range exactly only from deltas. The services appear under **Telemetry**, each under its own name. Chart any metric in the [Metrics Explorer](/docs/telemetry/metrics-explorer), or query it with [PromQL](/docs/telemetry/promql), where the names of the [alerts below](#alerts-to-start-from) work as they are. To be told, create a [Metrics Monitor](/docs/monitor/metrics-monitor) that watches a PromQL expression.

### An OpenTelemetry Collector

A collector takes OTLP over HTTP on port 4318, and sends it on to any backend its exporters reach:

```yaml title="otel-collector.yaml"
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
```

Set OneUptime's endpoint to the collector, such as `http://otel-collector:4318`, and its headers to `none`.

### Datadog

The Datadog Agent takes OTLP once its receiver is on. Start the Agent with `DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318`, and with `DD_LOGS_ENABLED=true` and `DD_OTLP_CONFIG_LOGS_ENABLED=true` for the logs. Then set OneUptime's endpoint to the Agent, such as `http://datadog-agent:4318`, and its headers to `none`.

### Prometheus and Grafana

Prometheus reads OneUptime's metrics in one of two ways:

- **It scrapes them.** Each OneUptime service serves its metrics in Prometheus's format at `/metrics`, on the port `OPENTELEMETRY_PROMETHEUS_PORT` names (`metrics.prometheus` in the Helm chart). The chart can add a ServiceMonitor, the alerts below and a Grafana dashboard. This needs no OTLP endpoint.
- **OneUptime sends them.** Start Prometheus 3 with `--web.enable-otlp-receiver`, and set OneUptime's endpoint to `http://prometheus:9090/api/v1/otlp`, its headers to `none`, and the metrics temporality empty. Prometheus then adds each metric's unit to its name, `http_server_request_duration_milliseconds_bucket` for `http.server.request.duration`, and a gauge in `1` ends in `_ratio`. Its `job` label is the service's name. The alerts and the dashboard below read the scraped names: add the unit to each name to read them this way.

The scraped names are the metrics' names with `_` for every `.`. A counter ends in `_total`, a histogram is `_bucket`, `_sum` and `_count`, and the unit is not in the name: `worker.job.count` is `worker_job_count_total`, and `http.server.request.duration` is `http_server_request_duration_bucket`. Each metric's attributes are its labels, with `_` for `.` as well. `target_info` holds the service's own attributes, such as `service_name`. Counters and histograms are running totals, whatever the metrics temporality says. Each metric keeps at most 5,000 series in each service, as the OTLP export does.

The port is never public. The Helm chart serves it through a ClusterIP Service of each workload's own, `<release>-<workload>-metrics`, which no ingress, Gateway route or LoadBalancer serves. Docker Compose publishes no port for it.

#### On Kubernetes

With kube-prometheus-stack, whose Prometheus and Grafana find what is labelled with its release's name:

```yaml
metrics:
  serviceMonitor:
    enabled: true
    labels:
      release: kube-prometheus-stack
  prometheusRule:
    enabled: true
    labels:
      release: kube-prometheus-stack
  grafanaDashboard:
    enabled: true
```

- `serviceMonitor` adds a ServiceMonitor, `<release>-metrics`, that scrapes the `app`, `worker`, `critical-worker`, `telemetry-writer`, `ingest` and probe pods, each workload that is on and sends telemetry. It turns the metrics port on too.
- `prometheusRule` adds the [alerts below](#alerts-to-start-from) as a PrometheusRule, `<release>-metrics`.
- `grafanaDashboard` adds a ConfigMap, `<release>-grafana-dashboard`, labelled `grafana_dashboard: "1"`, which Grafana's sidecar loads. `metrics.grafanaDashboard.namespace` puts it in Grafana's namespace instead of the release's.

Each is off by default. The ServiceMonitor and the PrometheusRule are made only where the cluster has the Prometheus Operator's CRDs; elsewhere, `helm install` still succeeds, and its notes say what was left out. With your own scrape configuration instead, set only `metrics.prometheus.enabled: true`, and scrape port `metrics` of the `<release>-<workload>-metrics` Services.

#### On Docker Compose

Choose the port, then turn the app's telemetry on, in `config.env`:

```bash
OPENTELEMETRY_PROMETHEUS_PORT=9464
DISABLE_TELEMETRY_FOR_APP=false
```

Run `npm start`. The port is not published: run Prometheus on OneUptime's Docker network, and scrape the service by its name. The `worker`, `critical-worker` and `telemetry-writer` of `docker-compose.scale.yml` serve theirs on the same port.

```yaml title="prometheus.yml"
scrape_configs:
  - job_name: oneuptime-app
    static_configs:
      - targets: ["app:9464"]
  - job_name: oneuptime-worker
    dns_sd_configs:
      - names: ["worker"]
        type: A
        port: 9464
```

The probes share the server's own network, so each serves its metrics on `127.0.0.1` only, on a port of its own: set `GLOBAL_PROBE_1_PROMETHEUS_PORT`, and `GLOBAL_PROBE_2_PROMETHEUS_PORT` for a second probe, and set `DISABLE_TELEMETRY_FOR_PROBE=false` to turn their telemetry on. A Prometheus on the same server scrapes `127.0.0.1` on those ports.

#### The Grafana dashboard

The chart's dashboard, `HelmChart/Public/oneuptime/files/grafana-dashboard.json` in the OneUptime repository, imports into any Grafana: open **Dashboards**, click **New** and then **Import**, and paste it. It asks for the Prometheus data source that scrapes OneUptime, and has a row for requests, jobs and queues, processes, the database, telemetry ingest and notifications. Its panels start from these queries:

```text title="PromQL"
# Requests per second
sum by (job) (rate(http_server_request_count_total[5m]))

# Share of 5xx answers
sum by (job) (rate(http_server_request_count_total{status_class="5xx"}[5m])) / sum by (job) (rate(http_server_request_count_total[5m]))

# Request duration (p95)
histogram_quantile(0.95, sum by (job, le) (rate(http_server_request_duration_bucket[5m])))

# Jobs waiting, by queue
max by (messaging_destination_name) (queue_size{state="waiting"})

# Wait before a job starts (p95), by queue
histogram_quantile(0.95, sum by (messaging_destination_name, le) (rate(worker_job_wait_duration_bucket[5m])))

# Failed scheduled runs
sum by (job, cron_job) (increase(oneuptime_cron_run_count_total{outcome="error"}[5m])) > 0

# Event-loop lag (p99)
max by (pod) (process_runtime_nodejs_eventloop_lag{quantile="p99"})

# Queries waiting for a connection
max by (pod, db_pool_role) (db_client_connection_count{state="pending"})

# Records ingested per second
sum by (telemetry_signal) (rate(telemetry_ingest_records_total[5m]))

# Failed notifications, by channel and provider
sum by (notification_channel, notification_provider) (increase(notification_send_count_total{outcome="failure"}[5m])) > 0
```

## Alerts to start from

Seven alerts most installations want, with the thresholds the Helm chart's PrometheusRule uses. Each query reads the scraped names. The chart puts `namespace="oneuptime", job=~"oneuptime-.+-metrics"` in each selector, for a release named `oneuptime` in the namespace `oneuptime`, so that they read only that release's pods. With a Prometheus of your own, put the selector of your OneUptime scrape jobs in its place, such as `job=~"oneuptime-.+"`.

In a OneUptime project, create a [Metrics Monitor](/docs/monitor/metrics-monitor) that watches the expression, with the selector left out, and its comparison moved to **When to alert**.

### OneUptimeCriticalJobFailing

A job of the `WorkerCritical` queue failed or timed out 3 times or more in 15 minutes. That queue runs on-call paging, escalations, and the heartbeat, online-status and SLA checks, so pages and incidents may not go out. It fires after 5 minutes, as critical.

```text title="PromQL"
sum by (namespace, messaging_operation_name) (
  increase(worker_job_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", messaging_destination_name="WorkerCritical", outcome=~"failure|timeout"}[15m])
) >= 3
```

The job's errors are in the worker's logs, under the job's name, or in the critical workers' logs where they take the queue.

### OneUptimeCronFailing

A scheduled job failed 3 times or more in 15 minutes. In a probe, these jobs fetch the monitors it checks and report that it is alive. It fires after 5 minutes.

```text title="PromQL"
sum by (namespace, job, cron_job) (
  increase(oneuptime_cron_run_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", outcome="error"}[15m])
) >= 3
```

The job's errors are in the logs of the service that runs it.

### OneUptimeQueueBacklogGrowing

More than 1,000 jobs wait in a queue, and more than 30 minutes ago: the workers take them more slowly than they come. It fires after 15 minutes.

```text title="PromQL"
max by (namespace, messaging_destination_name) (
  queue_size{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="waiting"}
) > 1000
and
(
  max by (namespace, messaging_destination_name) (
    queue_size{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="waiting"}
  )
  -
  max by (namespace, messaging_destination_name) (
    queue_size{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="waiting"} offset 30m
  )
) > 0
```

Add workers, or find the slow job in the worker's traces: `worker.job.duration` and `worker.job.wait.duration` show which queue it is in.

### OneUptimeEventLoopLagHigh

The event loop of a process was more than 500 ms late (p99) for 10 minutes: every request, job and timer in that process waits as long. A CPU limit that throttles the pod, or one long task that never yields, does this.

```text title="PromQL"
max by (namespace, job, pod) (
  process_runtime_nodejs_eventloop_lag{namespace="oneuptime", job=~"oneuptime-.+-metrics", quantile="p99"}
) > 500
```

Each reading of the lag covers the time since the one before. With both the OTLP export and the Prometheus endpoint on, they take turns, so each sees part of the time, and a short spike may show in one of them only.

### OneUptimeDatabaseConnectionsWaiting

Queries in a process waited for a PostgreSQL connection for 10 minutes: its pool is full.

```text title="PromQL"
max by (namespace, job, pod, db_pool_role) (
  db_client_connection_count{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="pending"}
) > 0
```

Look for slow queries in `db.client.operation.duration` and the traces, or give the pool more connections, within what PostgreSQL allows.

### OneUptimeServerErrors

More than 5% of the requests a service answered in 5 minutes were 5xx errors, while it answered more than one request every 10 seconds, for 10 minutes.

```text title="PromQL"
(
  sum by (namespace, job) (
    rate(http_server_request_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", status_class="5xx"}[5m])
  )
  /
  sum by (namespace, job) (
    rate(http_server_request_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics"}[5m])
  )
) > 0.05
and
sum by (namespace, job) (
  rate(http_server_request_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics"}[5m])
) > 0.1
```

The errors' causes are in the service's logs and traces. `http.route` tells which route answers them.

### OneUptimeMetricsDown

Prometheus could not scrape a OneUptime pod for 5 minutes: it is down, restarting, or not serving its metrics, and the other alerts cannot see it meanwhile.

```text title="PromQL"
up{namespace="oneuptime", job=~"oneuptime-.+-metrics"} == 0
```

It reads `up`, which Prometheus records for each scrape, so a OneUptime project has no such series. There, have a monitor alert when the metrics stop arriving, and watch OneUptime from outside with a heartbeat.

## The metrics

Every metric OneUptime records about itself, by what it measures. The names are OpenTelemetry's; scraped, a `.` is a `_`, as in [Prometheus and Grafana](#prometheus-and-grafana). A counter only grows: read its rate. A histogram counts values in buckets: read its percentiles. A gauge, and an up-down counter, is a value as it is now; in Prometheus's format, an up-down counter is a gauge.

Each attribute holds one of a few values, such as a queue's name or a route's pattern, never a person or a record. The exceptions are `oneuptime.telemetry.ingest.dropped.count`, which names the project and the drop filter, and the notification metrics, which name a custom channel. Every metric also carries the service's own attributes: `service.name`, and on Kubernetes its pod, namespace and node.

A metric appears once OneUptime first records it: a probe's in the probes only, and a job's once a job runs.

This release records the tables of HTTP requests; background jobs and queues; scheduled jobs; Valkey, caches and locks; health checks, logs and faults; telemetry ingestion; probes; notifications and on-call; live updates; workflows, runbooks, the runner and AI; and sign-ins, limits, billing and integrations, but for what the note above each leaves out. It does not record the other tables yet, so their metrics, and the panels and alerts that read them, stay empty: databases. The Node.js processes table is the Node.js server's: a Rust server has no event loop or JavaScript heap to measure, so `OneUptimeEventLoopLagHigh` never fires.

### HTTP requests

Every request a OneUptime server answers, and every request it makes to another server. `http.route` is the route's pattern, such as `/api/monitor/:id`, or `unmatched` for a request no route took: never the address itself. This release records the requests a server answers, and not yet those it makes to other servers: `http.client.request.count` and `http.client.request.duration`.

| Metric | Type | Unit | Attributes | What it measures |
| --- | --- | --- | --- | --- |
| `http.server.request.count` | Counter | `1` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Requests answered |
| `http.server.request.duration` | Histogram | `ms` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | How long each request took to answer |
| `http.server.active_requests` | Up-down counter | `1` | `http.request.method` | Requests being answered now |
| `http.server.request.body.size` | Histogram | `By` | `http.request.method`, `http.route` | The size of each request's body |
| `http.server.response.body.size` | Histogram | `By` | `http.request.method`, `http.route`, `status_class` | The size of each answer's body |
| `http.client.request.count` | Counter | `1` | `http.request.method`, `http.response.status_code`, `http.response.status_class`, `http.client.target`, `http.client.library` | Requests OneUptime made to other servers: `http.client.target` is `internal` for its own services, `external` for the rest |
| `http.client.request.duration` | Histogram | `ms` | `http.request.method`, `http.response.status_class`, `http.client.target`, `http.client.library` | How long each of those requests took |

### Background jobs and queues

The jobs OneUptime queues in PostgreSQL and runs in the background: telemetry ingestion, notifications, on-call paging, monitors' results and the rest. `messaging.destination.name` is the queue, and `messaging.operation.name` the job.

| Metric | Type | Unit | Attributes | What it measures |
| --- | --- | --- | --- | --- |
| `worker.job.count` | Counter | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Jobs run, by `outcome`: `success`, `failure`, `timeout`, or `delayed` for a job put back in its queue to run later |
| `worker.job.duration` | Histogram | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | How long each job ran |
| `worker.job.active` | Up-down counter | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Jobs running now |
| `worker.job.wait.duration` | Histogram | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | How long each job waited in its queue before a worker started it |
| `worker.job.retry.count` | Counter | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Jobs started again after a failed attempt |
| `worker.job.stalled.count` | Counter | `1` | `messaging.system`, `messaging.destination.name` | Jobs whose worker stopped renewing their lock before they finished |
| `worker.error.count` | Counter | `1` | `messaging.system`, `messaging.destination.name` | Errors of a queue's worker itself, such as a lost connection to PostgreSQL |
| `queue.enqueue.count` | Counter | `1` | `messaging.system`, `messaging.destination.name`, `outcome` | Jobs added to a queue, by `outcome`: `enqueued`, `deduplicated`, or `error` for one that could not be added, such as one refused while the queue Valkey is away |
| `queue.size` | Gauge | `1` | `messaging.system`, `messaging.destination.name`, `state` | Jobs in each queue now, by `state`: `waiting`, `active`, `delayed`, `failed` and the rest |

### Scheduled jobs

The jobs OneUptime runs on a schedule, such as the probes' fetch of their monitors, or the cleanup of old data. `cron.job` is the job's name.

| Metric | Type | Unit | Attributes | What it measures |
| --- | --- | --- | --- | --- |
| `oneuptime.cron.run.count` | Counter | `1` | `cron.job`, `cron.runner`, `outcome` | Runs, by `outcome`: `success`, `error` or `skipped` |
| `oneuptime.cron.run.duration` | Histogram | `ms` | `cron.job`, `cron.runner`, `outcome` | How long each run took |
| `oneuptime.cron.skipped.count` | Counter | `1` | `cron.job`, `reason` | Runs skipped, such as when the previous run still held the job's lock |

### Databases

OneUptime's own PostgreSQL, ClickHouse and Valkey. `db.system.name` names the database, and `db.pool.role` the PostgreSQL pool: `primary` or `replica`.

| Metric | Type | Unit | Attributes | What it measures |
| --- | --- | --- | --- | --- |
| `db.client.operation.count` | Counter | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Queries and commands run |
| `db.client.operation.duration` | Histogram | `ms` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | How long each took |
| `db.client.error.count` | Counter | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `error.type` | Queries and pool operations that failed, by `error.type` |
| `db.client.slow_query.count` | Counter | `1` | `db.system.name`, `cause` | Queries slower than the slow query threshold, by `cause`: the `database`, or the process's own `event_loop` |
| `db.client.lock_contention.count` | Counter | `1` | `db.system.name`, `db.response.status_code` | PostgreSQL lock timeouts (55P03) and deadlocks (40P01) |
| `db.client.timeout.count` | Counter | `1` | `db.system.name`, `reason` | Queries, and waits for a connection, that timed out |
| `db.client.connection.count` | Gauge | `1` | `db.system.name`, `db.pool.role`, `state` | PostgreSQL connections of each pool, by `state`: `used`, `idle`, or `pending` for a query waiting for one |
| `oneuptime.db.read_replica.read.count` | Counter | `1` | `db.system.name`, `outcome` | Reads the read replica served, or that stayed on the primary, by `outcome` |
| `oneuptime.db.queue_job_connections.running` | Gauge | `1` | — | PostgreSQL connections background jobs hold now, under their share of the pool |
| `oneuptime.db.queue_job_connections.waiting` | Gauge | `1` | — | Background jobs waiting now for a PostgreSQL connection of their share |

### Valkey, caches and locks

This release records the reconnections to Valkey and whether it is connected, the lookups of the cache every server shares, and the locks and permits, and not yet the in-memory caches' lookups and `oneuptime.cache.eviction.count`. `oneuptime.cache.rule_set.generation.count` stays empty: a Rust server keeps no project's rules between the incidents and alerts it creates, reading them each time, so no generation of them starts.

| Metric | Type | Unit | Attributes | What it measures |
| --- | --- | --- | --- | --- |
| `oneuptime.redis.reconnect.count` | Counter | `1` | `redis.client` | Reconnections to Valkey, by `redis.client`: `primary`, `bullmq` for the queues, `bullmq-fail-fast` for jobs added outside a queue job, which are refused while the queue Valkey is away, or `job-data` for the data queued jobs read from a separate queue Valkey |
| `oneuptime.redis.connected` | Gauge | `1` | `redis.client` | `1` while the client is connected to Valkey, `0` while it is not |
| `oneuptime.cache.request.count` | Counter | `1` | `cache.tier`, `outcome` | Cache lookups, by `cache.tier` and `outcome`: `hit`, `miss` or `error` |
| `oneuptime.cache.eviction.count` | Counter | `1` | `cache.tier`, `reason` | Entries an in-memory cache dropped or refused, by `reason` |
| `oneuptime.cache.rule_set.generation.count` | Counter | `1` | `scope`, `cause` | Times the projects' kept rules changed, so every process read them again |
| `oneuptime.semaphore.acquire.count` | Counter | `1` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Attempts to take a lock or a permit shared through Valkey, by `outcome` |
| `oneuptime.semaphore.acquire.duration` | Histogram | `ms` | `semaphore.kind`, `semaphore.namespace`, `outcome` | How long each attempt took |
| `oneuptime.semaphore.lock_lost.count` | Counter | `1` | `semaphore.kind`, `semaphore.namespace` | Locks and permits lost before they were released |

### Node.js processes

Every OneUptime process records these. In the Prometheus format, `process.runtime.nodejs.eventloop.lag` has a `quantile` label instead of an attribute of its own: `mean`, `p99` or `max`.

| Metric | Type | Unit | Attributes | What it measures |
| --- | --- | --- | --- | --- |
| `process.runtime.nodejs.eventloop.lag` | Gauge | `ms` | `quantile` | How late the event loop ran what was due, since the last reading: the first number to read when OneUptime is slow |
| `process.runtime.nodejs.eventloop.utilization` | Gauge | `1` | — | The share of the time the event loop was busy since the last reading, from 0 to 1 |
| `process.runtime.nodejs.cpu.utilization` | Gauge | `1` | — | The share of one CPU core the process used since the last reading; above 1 on several cores |
| `process.runtime.nodejs.memory.heap.used` | Gauge | `By` | — | JavaScript heap in use |
| `process.runtime.nodejs.memory.heap.total` | Gauge | `By` | — | JavaScript heap allocated |
| `process.runtime.nodejs.memory.heap.limit` | Gauge | `By` | — | The most heap the process may use |
| `process.runtime.nodejs.memory.heap.utilization` | Gauge | `1` | — | Heap in use, as a share of that limit, from 0 to 1 |
| `process.runtime.nodejs.memory.rss` | Gauge | `By` | — | All the memory the process holds |
| `process.runtime.nodejs.memory.external` | Gauge | `By` | — | Memory of objects outside the heap that JavaScript objects hold |
| `process.runtime.nodejs.memory.array_buffers` | Gauge | `By` | — | Memory of buffers, Node.js's own included |
| `process.runtime.nodejs.gc.duration` | Histogram | `ms` | `gc.type` | How long each garbage collection paused the process, by `gc.type` |
| `process.runtime.nodejs.active_resources` | Gauge | `1` | — | Handles and requests keeping the process running: sockets, timers, files |
| `process.runtime.nodejs.uptime` | Gauge | `s` | — | How long the process has run |

### Health checks, logs and faults

This release records the answers to the status checks and the lines OneUptime logs, and not yet the errors it met: `oneuptime.fault.count`. It sends no log lines over OTLP yet, so it records none of `otel.sdk.processor.log.processed`, `otel.sdk.processor.log.queue.size` and `otel.sdk.processor.log.queue.capacity`.

| Metric | Type | Unit | Attributes | What it measures |
| --- | --- | --- | --- | --- |
| `status.check.success` | Counter | `1` | — | Answers to `/status` |
| `status.ready.success` | Counter | `1` | — | Answers to `/status/ready` that said ready |
| `status.ready.failed` | Counter | `1` | — | Answers to `/status/ready` that said not ready |
| `status.live.success` | Counter | `1` | — | Answers to `/status/live` that said alive |
| `status.live.failed` | Counter | `1` | — | Answers to `/status/live` that said not alive |
| `status.dependency.check.count` | Counter | `1` | `dependency`, `outcome` | Answers to `/status/database`, `/status/analytics-database` and `/status/global-cache`, by `dependency` and `outcome` |
| `oneuptime.log.count` | Counter | `1` | `severity` | Lines OneUptime logged, by `severity` |
| `oneuptime.fault.count` | Counter | `1` | `error.class`, `error.type` | Errors OneUptime met, by `error.class` and `error.type`, including the ones kept out of its Issues list |
| `otel.sdk.processor.log.processed` | Counter | `1` | `error.type` | Log lines sent over OTLP; `error.type` says `queue_full` or `export_failed` for those lost |
| `otel.sdk.processor.log.queue.size` | Gauge | `1` | — | Log lines waiting to be sent |
| `otel.sdk.processor.log.queue.capacity` | Gauge | `1` | — | The most lines that queue holds before it drops new ones |

### Telemetry ingestion

The logs, metrics, traces and the rest that OneUptime takes in for its projects. `telemetry.signal` is the kind, such as `logs` or `traces`, and `telemetry.surface` how it came: OTLP, a compatible endpoint, an upload. This release records the requests each route and protocol takes in, the MQTT clients connected, the records kept and dropped, the rows written to ClickHouse, the batches the write-ahead log hands on and what it holds, and the telemetry writer's work; decoded sizes are those of OTLP's own payloads, over HTTP and gRPC. Of the requests and batches refused, it counts those refused for their key, a budget or the telemetry queue, those over OTLP's size, the publishes MQTT drops, those answered while ingestion is switched off and the batches ClickHouse refuses once they were taken in. The rows waiting to be written are those still in memory: once in the write-ahead log on disk, they are counted in the bytes waiting until ClickHouse has them. A Rust server decodes each payload while it answers its request and keeps none waiting in a queue, so it records none of `oneuptime.telemetry.body_store.operation.count`, `oneuptime.telemetry.body_store.operation.duration`, `oneuptime.telemetry.body_store.bytes`, `oneuptime.telemetry.decode_budget.wait.duration`, `oneuptime.telemetry.decode_budget.inflight_bytes` and `oneuptime.telemetry.decode_budget.waiting`. It refuses a write when its buffer is full rather than holding it, so it records no `oneuptime.telemetry.fanin.capacity_waiters`, and it keeps no address or user a scrub rule hid for Security Events, so it records neither `oneuptime.security.address_vault.write.count` nor `oneuptime.security.user_vault.write.count`.

| Metric | Type | Unit | Attributes | What it measures |
| --- | --- | --- | --- | --- |
| `telemetry.ingest.request.count` | Counter | `1` | `telemetry.signal`, `telemetry.surface`, `outcome`, `drop.reason` | Ingestion requests, by `outcome`: `accepted`, `rejected` or `error` |
| `telemetry.ingest.request.duration` | Histogram | `ms` | `telemetry.signal`, `telemetry.surface`, `outcome` | How long each request took to answer |
| `telemetry.ingest.request.payload.size` | Histogram | `By` | `telemetry.signal`, `telemetry.surface` | The size of each request's body as it came, before it is decompressed |
| `telemetry.ingest.bytes` | Counter | `By` | `telemetry.signal`, `telemetry.surface` | Bytes received, before they are decompressed |
| `telemetry.ingest.decoded.bytes` | Counter | `By` | `telemetry.signal` | Bytes read, once decompressed and decoded |
| `telemetry.ingest.decoded.size` | Histogram | `By` | `telemetry.signal` | The size of each payload, once decompressed and decoded |
| `telemetry.ingest.records` | Counter | `1` | `telemetry.signal` | Records taken in: log lines, spans, metric points and the rest |
| `telemetry.ingest.persisted.rows` | Counter | `1` | `db.collection.name` | Rows written to ClickHouse, by `db.collection.name`, the table |
| `telemetry.ingest.persisted.bytes` | Counter | `By` | `db.collection.name` | Bytes written to ClickHouse |
| `telemetry.ingest.rejected.count` | Counter | `1` | `telemetry.signal`, `telemetry.surface`, `reason` | Requests and batches refused, shed or dropped before they were stored, by `reason` |
| `oneuptime.telemetry.ingest.dropped.count` | Counter | `1` | `telemetry.signal`, `oneuptime.drop_filter.action`, `oneuptime.project.id`, `oneuptime.drop_filter.id` | Records a project's drop filters discarded, by project and filter: one series for each filter that drops |
| `oneuptime.telemetry.mqtt.active_connections` | Up-down counter | `1` | — | MQTT clients connected now |
| `oneuptime.telemetry.fanin.flush.count` | Counter | `1` | `db.collection.name`, `outcome` | Batches written to ClickHouse, or handed to the telemetry writer, by `outcome` |
| `oneuptime.telemetry.fanin.flush.duration` | Histogram | `ms` | `db.collection.name`, `outcome` | How long each batch took to write |
| `oneuptime.telemetry.fanin.batch.rows` | Histogram | `1` | `db.collection.name` | Rows in each batch |
| `oneuptime.telemetry.fanin.batch.bytes` | Histogram | `By` | `db.collection.name` | The size of each batch |
| `oneuptime.telemetry.fanin.retry.count` | Counter | `1` | `db.collection.name`, `oneuptime.fanin.held` | Batches written again after a failure that passes |
| `oneuptime.telemetry.fanin.too_many_partitions.rows` | Counter | `1` | `db.collection.name` | Rows ClickHouse refused for falling in too many partitions, written again one by one |
| `oneuptime.telemetry.fanin.buffered_rows` | Gauge | `1` | `db.collection.name` | Rows waiting now to be written |
| `oneuptime.telemetry.fanin.pending_bytes` | Gauge | `By` | — | Bytes waiting now, or being written |
| `oneuptime.telemetry.fanin.active_inserts` | Gauge | `1` | — | Batches being written now |
| `oneuptime.telemetry.fanin.capacity_waiters` | Gauge | `1` | — | Writes waiting now for room in the buffer |
| `oneuptime.telemetry.writer.request.count` | Counter | `1` | `db.collection.name`, `outcome` | Batches the telemetry writer took, by `outcome` |
| `oneuptime.telemetry.writer.request.duration` | Histogram | `ms` | `db.collection.name`, `outcome` | How long it took with each |
| `oneuptime.telemetry.writer.shed.count` | Counter | `1` | — | Batches the telemetry writer turned away with 429, being full |
| `oneuptime.telemetry.writer.forward.bytes` | Counter | `By` | `db.collection.name`, `encoding` | Bytes the other pods sent to the telemetry writer, by `encoding`: `raw` or `gzip` |
| `oneuptime.telemetry.writer.forward.splits.count` | Counter | `1` | `db.collection.name` | Batches too large for the telemetry writer, split in two |
| `oneuptime.telemetry.writer.inflight` | Gauge | `1` | — | Batches the telemetry writer is writing now |
| `oneuptime.telemetry.writer.inflight_bytes` | Gauge | `By` | — | Bytes it is writing now |
| `oneuptime.telemetry.body_store.operation.count` | Counter | `1` | `operation`, `outcome` | Payloads stored, read and deleted while they wait in a queue, by `operation` and `outcome` |
| `oneuptime.telemetry.body_store.operation.duration` | Histogram | `ms` | `operation` | How long each took |
| `oneuptime.telemetry.body_store.bytes` | Counter | `By` | `operation` | Bytes stored and read, by `operation` |
| `oneuptime.telemetry.decode_budget.wait.duration` | Histogram | `ms` | — | How long a job waited for memory to decode its payload |
| `oneuptime.telemetry.decode_budget.inflight_bytes` | Gauge | `By` | — | Memory payloads being decoded hold now |
| `oneuptime.telemetry.decode_budget.waiting` | Gauge | `1` | — | Jobs waiting now for that memory |
| `oneuptime.security.address_vault.write.count` | Counter | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.address_vault.outcome` | Addresses a scrub rule hid that were kept for Security Events, by outcome |
| `oneuptime.security.user_vault.write.count` | Counter | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.user_vault.outcome` | Users a scrub rule hid that were kept for Security Events, by outcome |

### Probes

The probes record these, but for the `probe.scheduling.*`, `probe.dispatch.lag` and `probe.monitor_test.wait` metrics, which the `app` servers that hand the probes their work record.

| Metric | Type | Unit | Attributes | What it measures |
| --- | --- | --- | --- | --- |
| `probe.monitor.check.count` | Counter | `1` | `monitor.type`, `outcome` | Monitor checks run, by `monitor.type` and `outcome` |
| `probe.monitor.check.duration` | Histogram | `ms` | `monitor.type`, `outcome` | How long each check took |
| `probe.monitor.check.overlap.count` | Counter | `1` | `monitor.type`, `outcome` | Monitors handed out again while a check of them still ran, by `outcome`: `deferred` or `superseded` |
| `probe.network_device.poll.count` | Counter | `1` | `poll_mode`, `outcome` | Network device polls, by `poll_mode` (`ping` or `snmp`) and `outcome` |
| `probe.network_device.poll.duration` | Histogram | `ms` | `poll_mode`, `outcome` | How long each poll took |
| `probe.network_device.poll.slots.in_use` | Gauge | `1` | — | Network device polls running now |
| `probe.network_device.poll.slots.capacity` | Gauge | `1` | — | The most that may run at once (`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`) |
| `probe.network_device.poll.slots.waiting` | Gauge | `1` | — | Polls waiting now for a slot |
| `probe.certificate_revocation.cache.lookup.count` | Counter | `1` | `cache`, `result` | Lookups of the certificate revocation caches, by `cache` (`ocsp` or `crl`) and `result` |
| `probe.certificate_revocation.crl_cache.size` | Gauge | `1` | — | Certificate revocation lists kept now |
| `probe.certificate_revocation.crl_cache.bytes` | Gauge | `By` | — | The memory they take, held to `PROBE_CRL_CACHE_MAX_MB` |
| `probe.ingest.batch.count` | Counter | `1` | `outcome` | Batches of check results sent to OneUptime, by `outcome` |
| `probe.ingest.batch.duration` | Histogram | `ms` | `outcome` | How long each batch took to send |
| `probe.ingest.batch.size` | Histogram | `1` | `outcome` | Check results in each batch |
| `probe.ingest.batch.bytes` | Counter | `By` | `outcome` | Bytes sent |
| `probe.ingest.dropped.count` | Counter | `1` | `reason` | Check results refused or never delivered, by `reason` |
| `probe.ingest.queue.size` | Gauge | `1` | — | Check results waiting now to be sent |
| `probe.ingest.queue.bytes` | Gauge | `By` | — | Bytes waiting now |
| `probe.network_device.ingest.batch.count` | Counter | `1` | `outcome` | Batches of poll results sent to OneUptime, by `outcome` |
| `probe.network_device.ingest.batch.duration` | Histogram | `ms` | `outcome` | How long each batch took to send |
| `probe.network_device.ingest.batch.size` | Histogram | `1` | `outcome` | Poll results in each batch |
| `probe.network_device.ingest.batch.bytes` | Counter | `By` | `outcome` | Bytes sent |
| `probe.network_device.ingest.dropped.count` | Counter | `1` | `reason` | Poll results refused or never delivered, by `reason` |
| `probe.network_device.ingest.queue.size` | Gauge | `1` | — | Poll results waiting now to be sent |
| `probe.network_device.ingest.queue.bytes` | Gauge | `By` | — | Bytes waiting now |
| `probe.synthetic.slots.running` | Gauge | `1` | — | Synthetic monitor checks running now |
| `probe.synthetic.slots.waiting` | Gauge | `1` | — | Synthetic monitor checks waiting now for a slot |
| `probe.synthetic.rejected.count` | Counter | `1` | `reason` | Synthetic monitor checks turned away, the queue being full |
| `probe.traceroute.skipped.count` | Counter | `1` | — | Traceroutes after a failed check skipped, too many running already |
| `probe.scheduling.waiting` | Gauge | `1` | `lane` | Probe requests for work waiting now for a slot on this `app` server, by `lane`: `work` or `monitor-tests` |
| `probe.scheduling.running` | Gauge | `1` | `lane` | Probe requests for work running now on this `app` server |
| `probe.scheduling.slot_wait` | Histogram | `ms` | `lane` | How long each probe request waited for a slot |
| `probe.scheduling.refused.count` | Counter | `1` | `lane`, `reason` | Probe requests answered busy, by `reason`: `queue-full` or `waited-too-long` |
| `probe.scheduling.reconnect.count` | Counter | `1` | `lane` | Answers that asked a probe to reconnect because requests were waiting for a slot on this `app` server, so that its next requests can reach one with room, by `lane` |
| `probe.dispatch.lag` | Histogram | `ms` | — | How late each monitor was handed to its probe, past when it was due: a whole interval or more is a check skipped |
| `probe.monitor_test.wait` | Histogram | `ms` | — | How long each Test Monitor run waited for a probe |

### Notifications and on-call

What each `notification.*` metric counts, and the values of its attributes, are on [Notification Delivery Metrics](/docs/self-hosted/notification-delivery-metrics).

This release records the incidents, alerts and episodes that call for notifications, the notifications handed to providers and how the providers said they ended, the on-call policies that could not start and the maintenance events that could not move on time, the on-call shift reminders and calendar feeds, and not yet how long after their trigger or the time they were due they went out: `notification.time_to_send` and `notification.send.lag`. `oneuptime.create_chain.unfinished_at_shutdown.count` stays empty: before a Rust server answers a create, it has run the record's rules, written its on-call policies' runs and queued the job that opens its channels, which runs even if that server stops, so nothing a create sets off is lost when a server stops. A post into a Slack, Microsoft Teams, Mattermost or Matrix channel is counted but not timed, and an on-call page sent to a custom channel does not say which channel it went to.

| Metric | Type | Unit | Attributes | What it measures |
| --- | --- | --- | --- | --- |
| `notification.trigger.count` | Counter | `1` | `notification.trigger.type`, `notification.trigger.source`, `monitor.type` | Incidents, alerts and episodes created that notify people |
| `notification.send.count` | Counter | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Notifications handed to a provider, by `outcome`: `success`, `failure` or `not_sent` |
| `notification.send.duration` | Histogram | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | How long the provider took to take each |
| `notification.time_to_send` | Histogram | `ms` | `notification.channel`, `notification.page.start`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | How long after its trigger an on-call page reached its provider |
| `notification.send.lag` | Histogram | `ms` | `notification.channel`, `notification.schedule`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | How long after it was due a notification sent later reached its provider |
| `notification.delivery.count` | Counter | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | How the notifications providers accepted ended, as they report it |
| `notification.delivery.duration` | Histogram | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | How long after its provider accepted it each one ended |
| `oneuptime.on_call.policy_start.failure.count` | Counter | `1` | `on_call.page.role`, `notification.trigger.type` | On-call policies a new incident, alert or episode was to page that could not start, so nobody was paged |
| `oneuptime.create_chain.unfinished_at_shutdown.count` | Counter | `1` | `notification.trigger.type` | Incidents, alerts and episodes whose rules, pages and channels were still running when a server stopped |
| `oneuptime.scheduled_maintenance.state_change.failure.count` | Counter | `1` | `scheduled_maintenance.state_change` | Maintenance events that could not start or end on time; each is tried again |
| `oncall_shift_reminders` | Counter | `1` | `oneuptime.oncall_shift_reminder.outcome` | On-call shift reminders and change notices, by outcome |
| `oncall_calendar_render_duration_ms` | Histogram | `ms` | `oneuptime.oncall_calendar.feed_kind` | How long an on-call calendar feed took to build |
| `oncall_calendar_render_events` | Histogram | `1` | `oneuptime.oncall_calendar.feed_kind` | Events in each calendar feed built |

### Live updates

The pages people have open follow the records they show through live updates.

This release records the pages connected and what they follow, the requests to follow records, the connections by transport, the changes queued, told and dropped, and how long a write waited to learn who could read its records before it. `oneuptime.realtime.cluster.rpc.duration` and `oneuptime.realtime.cluster.rpc.timeout.count` stay empty: a Rust server does not look for the pages listening on the other servers. It sends each change to them all, and each tells its own pages; before a write that may take a record away from someone, it asks them all who among their own pages could read it.

| Metric | Type | Unit | Attributes | What it measures |
| --- | --- | --- | --- | --- |
| `oneuptime.realtime.connections.active` | Gauge | `1` | — | Browsers connected now |
| `oneuptime.realtime.rooms.active` | Gauge | `1` | — | Kinds of records they follow now |
| `oneuptime.realtime.pending_events` | Gauge | `1` | — | Changes waiting now to be sent |
| `oneuptime.realtime.join.count` | Counter | `1` | `oneuptime.realtime.outcome` | Requests to follow records, by outcome |
| `oneuptime.realtime.connection.count` | Counter | `1` | `oneuptime.realtime.transport` | Live updates connections, by the transport they opened on (`websocket`, `polling`), and long-polling ones that moved to WebSocket (`upgraded`) |
| `oneuptime.realtime.event.count` | Counter | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Changes queued, sent or dropped, by table, kind of change and outcome |
| `oneuptime.realtime.cluster.rpc.duration` | Histogram | `ms` | `oneuptime.realtime.outcome` | How long servers took to learn from each other who follows a change |
| `oneuptime.realtime.cluster.rpc.timeout.count` | Counter | `1` | — | Of those, the ones that timed out |
| `oneuptime.realtime.before_write.decision.duration` | Histogram | `ms` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | How long a change waited to learn who may read the records it touches |
| `oneuptime.realtime.before_write.decision.skipped.count` | Counter | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type` | Changes for which nobody's reading needed to be checked |

### Workflows, runbooks, the runner and AI

This release records the workflow runs and components, the runbook runs and steps, the calls to AI models and the tools OneUptime AI and its MCP server ran, and not yet the jobs a runner ran, which a runner records itself: `oneuptime.runner.job.count`, `oneuptime.runner.job.duration` and `oneuptime.runner.job.active`.

| Metric | Type | Unit | Attributes | What it measures |
| --- | --- | --- | --- | --- |
| `oneuptime.workflow.run.count` | Counter | `1` | `outcome`, `mode` | Workflow runs, by `outcome` and `mode` |
| `oneuptime.workflow.run.duration` | Histogram | `ms` | `outcome`, `mode` | How long each run took |
| `oneuptime.workflow.component.count` | Counter | `1` | `workflow.component.id`, `outcome` | Workflow components run, by `workflow.component.id` and `outcome` |
| `oneuptime.workflow.component.duration` | Histogram | `ms` | `workflow.component.id`, `outcome` | How long each took |
| `oneuptime.runbook.execution.count` | Counter | `1` | `outcome` | Runbook runs, by `outcome` |
| `oneuptime.runbook.execution.duration` | Histogram | `ms` | `outcome` | How long each took |
| `oneuptime.runbook.step.count` | Counter | `1` | `runbook.step.type`, `outcome` | Runbook steps run, by `runbook.step.type` and `outcome` |
| `oneuptime.runbook.step.duration` | Histogram | `ms` | `runbook.step.type`, `outcome` | How long each step took |
| `oneuptime.runner.job.count` | Counter | `1` | `job.kind`, `job.subtype`, `outcome` | Jobs a runner ran, by `job.kind` (`runbook` or `code_fix`) and `outcome` |
| `oneuptime.runner.job.duration` | Histogram | `ms` | `job.kind`, `job.subtype`, `outcome` | How long each job took |
| `oneuptime.runner.job.active` | Up-down counter | `1` | `job.kind` | Jobs running now on a runner |
| `gen_ai.client.operation.count` | Counter | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Calls to an AI model, by provider, model and `outcome` |
| `gen_ai.client.operation.duration` | Histogram | `ms` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | How long each call took |
| `gen_ai.client.token.usage` | Counter | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.token.type` | Tokens used, by provider, model and `gen_ai.token.type` |
| `oneuptime.ai.tool.call.count` | Counter | `1` | `ai.tool.name`, `outcome` | Tools OneUptime AI ran, by `ai.tool.name` and `outcome` |
| `oneuptime.ai.tool.call.duration` | Histogram | `ms` | `ai.tool.name`, `outcome` | How long each took |
| `oneuptime.mcp.tool.call.count` | Counter | `1` | `mcp.tool.name`, `outcome` | Tool calls OneUptime's MCP server answered, by `mcp.tool.name` and `outcome` |
| `oneuptime.mcp.tool.call.duration` | Histogram | `ms` | `mcp.tool.name`, `outcome` | How long each took |

### Sign-ins, limits, billing and integrations

This release records the sign-in attempts, the requests the rate limits refused and the integrations a minute's run left due for a read, and not yet `oneuptime.license.sync.count`, `oneuptime.billing.webhook.count`, `oneuptime.billing.metered_report.count`, `oneuptime.billing.metered_report.pass.count`, `oneuptime.billing.metered_report.pass.duration`, `oneuptime.billing.metered_report.pass.projects_left` and `oneuptime.marketplace.usage_report.count`.

| Metric | Type | Unit | Attributes | What it measures |
| --- | --- | --- | --- | --- |
| `oneuptime.auth.attempt.count` | Counter | `1` | `auth.method`, `outcome` | Sign-in attempts, by `auth.method` and `outcome` |
| `oneuptime.rate_limit.rejected.count` | Counter | `1` | `rate_limit.scope`, `rate_limit.granularity` | Requests refused by a rate limit, by `rate_limit.scope` |
| `oneuptime.rate_limit.unavailable.count` | Counter | `1` | — | Rate limit checks that could not run, Valkey not answering |
| `oneuptime.connection_read.due_unclaimed` | Histogram | `1` | `connection.kind`, `reason` | Integrations due for a scheduled read that a minute's run left for the next, by `connection.kind` and `reason` |
| `oneuptime.license.sync.count` | Counter | `1` | `outcome` | Enterprise license checks, by `outcome` |
| `oneuptime.billing.webhook.count` | Counter | `1` | `billing.event.type`, `outcome` | Billing provider events handled, by `billing.event.type` and `outcome` |
| `oneuptime.billing.metered_report.count` | Counter | `1` | `billing.product`, `outcome` | Usage reports sent to billing, by `billing.product` and `outcome` |
| `oneuptime.billing.metered_report.pass.count` | Counter | `1` | `event` | Passes of the daily usage report over every project, by `event`: `started` or `finished` |
| `oneuptime.billing.metered_report.pass.duration` | Histogram | `s` | — | How long a pass took |
| `oneuptime.billing.metered_report.pass.projects_left` | Gauge | `1` | — | Projects the pass under way has still to report |
| `oneuptime.marketplace.usage_report.count` | Counter | `1` | `marketplace.provider`, `outcome` | Usage reports sent to a cloud marketplace, by `marketplace.provider` and `outcome` |

## Troubleshooting

:::details Nothing arrives
Check that the endpoint and the headers, or `none`, are both set, and on Docker Compose that each service's `DISABLE_TELEMETRY_FOR_*` switch is `false`. Then restart OneUptime. As it starts, it logs a warning when it cannot read a header, or when it sends nothing, and says why.
:::

:::details Monitor This OneUptime is on, and nothing arrives
Its page in the Admin Dashboard says why when it can tell: the environment names an endpoint of its own, which the services send to instead; `DISABLE_TELEMETRY_INGESTION` is `true`, so this server takes no telemetry in; or the project's ingestion key was deleted, turned off or has expired, and turning the switch off and on again makes a new one. A global probe starts sending at its next check-in with OneUptime, within a minute.
:::

:::details The metrics port does not answer
OneUptime logs one line that says why as it starts: the setting is not a port, another process holds the port, or the service's own telemetry is turned off. On Docker Compose the port is not published: scrape it from OneUptime's Docker network, and a probe's on `127.0.0.1` of its server.
:::

:::details No ServiceMonitor or PrometheusRule was made
The cluster has no Prometheus Operator CRDs, and the notes `helm install` printed say so. Install the Prometheus Operator, which kube-prometheus-stack installs, then run `helm upgrade` again.
:::

:::details Prometheus does not scrape the ServiceMonitor
Your Prometheus picks ServiceMonitors and rules by their labels. Put its label in `metrics.serviceMonitor.labels` and `metrics.prometheusRule.labels`, such as `release: kube-prometheus-stack`.
:::

:::details A count only ever grows in a OneUptime project
The metrics arrive as running totals. Set the metrics temporality to `delta`, as in [A OneUptime project](#a-oneuptime-project).
:::

## Next steps

:::cards
- [Notification Delivery Metrics](/docs/self-hosted/notification-delivery-metrics): What the notification metrics count, and SLOs to set on them.
- [PromQL](/docs/telemetry/promql): Chart and query any of these metrics in a project.
- [Metrics Monitor](/docs/monitor/metrics-monitor): Alert on any of them.
- [Architecture](/docs/self-hosted/architecture): The services they come from.
:::
