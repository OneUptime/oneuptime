# 监控 OneUptime

OneUptime 在运行时会记录自身的运行状况：它应答的请求、它排队和运行的任务、它的数据库、它的事件循环、它接收的遥测数据和它发送的通知，以及同一工作的追踪和日志。把它们发送到一个 OneUptime 项目、OpenTelemetry Collector、Datadog，或者 Prometheus 和 Grafana，你就能在依赖 OneUptime 的人发现之前，看到缓慢的队列或失败的任务。

:::cards
- [发送到此 OneUptime](#发送到此-oneuptime): Admin Dashboard 中的一个开关，附带一个项目、一个仪表板和警报。
- [开启](#开启): 导出器的设置，以及每个 Docker Compose 服务的开关。
- [发送到哪里](#发送到哪里): OneUptime 项目、收集器、Datadog、Prometheus。
- [起步警报](#起步警报): 七条警报，每条都附有查询。
- [指标](#指标): 每个指标，以及它的单位和属性。
:::

## 工作原理

```mermaid title="两种输出方式"
flowchart TB
    oneuptime["OneUptime 的服务：<br/>app、worker、探测器、runner"]
    otlp["基于 HTTP 的 OTLP：<br/>追踪、指标、日志"]
    scrape["每个服务某个端口上的<br/>/metrics"]
    backend["OneUptime 项目、<br/>收集器、Datadog、<br/>Prometheus"]
    prometheus["Prometheus，<br/>然后是 Grafana"]
    oneuptime -->|"发送"| otlp
    otlp --> backend
    oneuptime -->|"提供"| scrape
    prometheus -->|"抓取"| scrape
```

OneUptime 通过 OTLP 把它的追踪、指标和日志发送到你设置的端点，也可以以 Prometheus 的格式提供同样的指标，供 Prometheus 抓取。两者任选其一，或者都用：它们读取的是同样的指标。

## 开始之前

- **尽可能发送到另一个 OneUptime。** 当这个安装变慢或宕机时，OneUptime Cloud 或第二个安装仍会继续通知你。像[发送到此 OneUptime](#发送到此-oneuptime) 所设置的那样监控自身的安装，在它停止时就不会再通知任何人，而且在它过载时，它自己的遥测数据还会加重负载。
- **发送给自身时，把日志级别保持在 INFO。** 在 DEBUG 级别下，OneUptime 接收遥测数据时会记录日志，因此它发送给自己的日志会产生更多日志，而这些日志又会产生更多日志。Admin Dashboard 的开关会让它发送的日志保持在 INFO 及以上。如果你自己设置的端点就是这个 OneUptime，请把 `config.env` 中的 `LOG_LEVEL` 或 Helm chart 中的 `logLevel` 保持在 `INFO` 或以上。
- **同时从外部监控它。** 它停止时，它自己的遥测数据也会停止。让它向 OneUptime Cloud 发送心跳（在 Docker Compose 中使用 `SELF_HEARTBEAT_URL`，在 Helm chart 中使用 `selfMonitoring.heartbeatUrl`），它停止时你就会知道。[Docker Compose](/docs/installation/docker-compose) 指南和 [Kubernetes 和 Helm](/docs/installation/kubernetes) 指南都在“从外部监控 OneUptime”一节中说明了做法。

## 发送到此 OneUptime

在自托管的 OneUptime 上，一个开关就能把它的遥测数据发送到它自己的一个项目中，无需更改 `config.env` 或 Helm values，也无需重启。主管理员打开 **Admin Dashboard → 设置 → 服务器 → 监控此 OneUptime**（**OneUptime 健康状况** 底部的 **监控 OneUptime** 一行也会打开它），然后开启 **发送 OneUptime 自身的遥测数据**。它会创建以下内容，或者重新找到它之前创建的那些：

- 一个项目 **OneUptime (this instance)**，归开启它的主管理员所有。
- 其中的一个服务器[摄取密钥](/docs/telemetry/ingestion-keys)，OneUptime 的服务用它发送数据。
- 一个仪表板 **OneUptime**：按路由统计的请求和 5xx 响应、每个队列中等待的任务、数据库的连接、摄取接收和拒绝的数据、每个服务的事件循环和内存，以及已发送和发送失败的通知。
- 为[下面的警报](#起步警报)中的每一条各创建一个[指标监视器](/docs/monitor/metrics-monitor)，但 `OneUptimeMetricsDown` 除外，因为它读取的是只有 Prometheus 才记录的序列。每个监视器都会开启一条警报。

一分钟之内，每个 OneUptime 服务器进程都会开始以服务 `api` 的名义把它的指标、追踪和日志发送到那里，每个全局探测器也会在下次签到时以 `probe` 的名义开始发送。该页面会在每个服务到达时列出它，并显示最后一次收到它的时间。项目的探测器、runner 和 ingress 不会向那里发送任何内容。

开启期间：

- **服务自己的开关让位。** 值为 `true` 的 `DISABLE_TELEMETRY_FOR_APP` 或 `DISABLE_TELEMETRY_FOR_PROBE`，或 Helm chart 中值为 `true` 的 `disableTelemetryCollection`，都不再关闭服务器和全局探测器的遥测。
- **你自己的端点优先。** 如果某个服务的环境通过 `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` 或 `openTelemetryExporter.endpoint` 指定了端点，它会像以前一样发送到那里，而不是发送到这个项目。该页面会指出这一点。
- **它不会自我循环。** 无论 `LOG_LEVEL` 如何设置，它发送的日志都止于 INFO。带入它自身遥测数据的请求既不会被追踪，也不会在 DEBUG 级别记录日志，它发送的所有内容都带有资源属性 `oneuptime.self`，其值为 `true`。

关闭该开关后，每个服务都会在一分钟内停止发送。项目、它的仪表板、它的监视器及其数据都会保留，再次开启时会发送到同一个项目。你删除的仪表板或监视器不会被重新创建。被删除的项目会连同其全部内容一起重新创建，被删除、停用或已过期的密钥会被替换。

该项目位于它所监控的 OneUptime 上，因此 OneUptime 停止时它也会沉寂。请像[开始之前](#开始之前)所说的那样，同时保持向另一个 OneUptime 发送心跳：该页面会显示这个心跳是否得到应答。OneUptime Cloud 没有这样的开关，因为它由自己的团队监控。

## 开启

把 OneUptime 指向一个接收基于 HTTP 的 OTLP 的端点：

:::tabs
@tab Kubernetes
```yaml
openTelemetryExporter:
  endpoint: https://oneuptime.example.com/otlp
  headers: x-oneuptime-token=YOUR_INGESTION_KEY
```
每个运行 OneUptime 代码的 Pod 都会发送：`app`、`worker`、探测器、`nginx`、全局 runner 等。`disableTelemetryCollection` 为 `true` 的工作负载不发送任何内容；每个工作负载默认都是 `false`。
@tab Docker Compose
```bash
OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT=https://oneuptime.example.com/otlp
OPENTELEMETRY_EXPORTER_OTLP_HEADERS=x-oneuptime-token=YOUR_INGESTION_KEY
DISABLE_TELEMETRY_FOR_APP=false
DISABLE_TELEMETRY_FOR_PROBE=false
DISABLE_TELEMETRY_FOR_RUNNER=false
DISABLE_TELEMETRY_FOR_INGRESS=false
```
在 `config.env` 中设置它们，然后运行 `npm start`。每个服务都有自己的开关，并且每个开关在 `config.example.env` 中都是 `true`，因此在开关设为 `false` 之前，服务不会发送任何内容。
:::

| 开关 | 它涵盖的 Docker Compose 服务 |
| --- | --- |
| `DISABLE_TELEMETRY_FOR_APP` | `app`，以及 `docker-compose.scale.yml` 添加的 `worker`、`critical-worker` 和 `telemetry-writer` |
| `DISABLE_TELEMETRY_FOR_PROBE` | `probe-1` 和 `probe-2` |
| `DISABLE_TELEMETRY_FOR_RUNNER` | `global-runner`，它运行运行手册和代码修复 |
| `DISABLE_TELEMETRY_FOR_INGRESS` | `ingress`，即 OneUptime 前面的 nginx |

OneUptime 会自行在端点后加上 `/v1/traces`、`/v1/metrics` 和 `/v1/logs`。没有标头时它不发送任何内容：把每个标头写成 `name=value`，多个标头之间用 `;` 分隔。对于不要求标头的收集器，例如 OpenTelemetry Collector、Datadog Agent 或 Prometheus，请把标头设为 `none`。启动时，如果 OneUptime 不发送任何内容，它会记录一条警告并说明原因。

### 设置

| Docker Compose（`config.env`） | Helm chart | 作用 |
| --- | --- | --- |
| `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | `openTelemetryExporter.endpoint` | 通过 OTLP 和 HTTP 发送追踪、指标和日志的目标位置 |
| `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` | `openTelemetryExporter.headers` | 发送时附带的标头，或 `none` |
| — | `openTelemetryExporter.existingSecret.name` | 保存这些标头的你自己的 Secret，这样任何 Pod 规约中都不会出现它们 |
| `OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY` | `openTelemetryExporter.metricsTemporality` | 对于 OneUptime 项目为 `delta`；对于 Prometheus 和大多数其他后端则留空，即累计值 |
| `OPENTELEMETRY_TRACES_SAMPLE_RATIO` | `openTelemetryExporter.tracesSampleRatio` | 发送其追踪的请求、任务和计划运行所占的比例，从 `0` 到 `1` |
| `OPENTELEMETRY_PROMETHEUS_PORT` | `metrics.prometheus.port` | Prometheus 端点的端口：请参阅 [Prometheus 和 Grafana](#prometheus-和-grafana) |

## 发送到哪里

### OneUptime 项目

把它发送到 OneUptime Cloud 上的项目（以 `https://oneuptime.com/otlp` 作为端点），或者你自己的第二个安装上的项目。在该项目中创建一个服务器[摄取密钥](/docs/telemetry/ingestion-keys)，并以 `x-oneuptime-token=YOUR_INGESTION_KEY` 的形式发送它。对于此 OneUptime 上的项目，Admin Dashboard 的开关会为你创建项目及其密钥：请参阅[发送到此 OneUptime](#发送到此-oneuptime)。

把指标时间性设为 `delta`：项目的图表会把每个步长内的数据点相加，因此只有使用增量，它们才能准确读出某个时间范围内的计数和百分位数。这些服务会显示在 **遥测** 下，各自使用自己的名称。可以在[指标浏览器](/docs/telemetry/metrics-explorer)中为任意指标绘制图表，或者用 [PromQL](/docs/telemetry/promql) 查询它，[下面的警报](#起步警报)中的名称可以原样使用。要接收通知，请创建一个监视 PromQL 表达式的[指标监视器](/docs/monitor/metrics-monitor)。

### OpenTelemetry Collector

收集器在端口 4318 上接收基于 HTTP 的 OTLP，并把数据转发到其导出器能够到达的任何后端：

```yaml title="otel-collector.yaml"
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
```

把 OneUptime 的端点设为该收集器，例如 `http://otel-collector:4318`，并把标头设为 `none`。

### Datadog

Datadog Agent 在开启其接收器后即可接收 OTLP。使用 `DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318` 启动 Agent，如需日志，再加上 `DD_LOGS_ENABLED=true` 和 `DD_OTLP_CONFIG_LOGS_ENABLED=true`。然后把 OneUptime 的端点设为该 Agent，例如 `http://datadog-agent:4318`，并把标头设为 `none`。

### Prometheus 和 Grafana

Prometheus 可以通过以下两种方式之一读取 OneUptime 的指标：

- **由它抓取。** 每个 OneUptime 服务都在 `OPENTELEMETRY_PROMETHEUS_PORT` 指定的端口（在 Helm chart 中为 `metrics.prometheus`）上的 `/metrics` 处以 Prometheus 的格式提供其指标。chart 可以添加一个 ServiceMonitor、下面的警报和一个 Grafana 仪表板。这不需要 OTLP 端点。
- **由 OneUptime 发送。** 使用 `--web.enable-otlp-receiver` 启动 Prometheus 3，并把 OneUptime 的端点设为 `http://prometheus:9090/api/v1/otlp`，标头设为 `none`，指标时间性留空。Prometheus 随后会把每个指标的单位加到其名称中，`http.server.request.duration` 会变成 `http_server_request_duration_milliseconds_bucket`，单位为 `1` 的仪表以 `_ratio` 结尾。它的 `job` 标签是服务的名称。下面的警报和仪表板读取的是抓取到的名称：要以这种方式读取，请在每个名称中加上单位。

抓取到的名称就是把指标名称中的每个 `.` 换成 `_`。计数器以 `_total` 结尾，直方图是 `_bucket`、`_sum` 和 `_count`，并且名称中不含单位：`worker.job.count` 是 `worker_job_count_total`，`http.server.request.duration` 是 `http_server_request_duration_bucket`。每个指标的属性就是它的标签，同样把 `.` 换成 `_`。`target_info` 保存服务自身的属性，例如 `service_name`。无论指标时间性如何设置，计数器和直方图都是累计值。与 OTLP 导出一样，每个指标在每个服务中最多保留 5,000 个序列。

该端口从不公开。Helm chart 通过每个工作负载自己的 ClusterIP Service `<release>-<workload>-metrics` 提供它，任何 ingress、Gateway 路由或 LoadBalancer 都不会暴露它。Docker Compose 不会为它发布任何端口。

#### 在 Kubernetes 上

使用 kube-prometheus-stack 时，它的 Prometheus 和 Grafana 会找到带有其 release 名称标签的资源：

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

- `serviceMonitor` 会添加一个 ServiceMonitor `<release>-metrics`，它抓取 `app`、`worker`、`critical-worker`、`telemetry-writer`、`ingest` 和探测器的 Pod，即每个已开启并发送遥测数据的工作负载。它还会开启指标端口。
- `prometheusRule` 会把[下面的警报](#起步警报)添加为一个 PrometheusRule `<release>-metrics`。
- `grafanaDashboard` 会添加一个带有 `grafana_dashboard: "1"` 标签的 ConfigMap `<release>-grafana-dashboard`，由 Grafana 的 sidecar 加载。`metrics.grafanaDashboard.namespace` 会把它放到 Grafana 的命名空间中，而不是 release 的命名空间。

它们默认都是关闭的。只有当集群具有 Prometheus Operator 的 CRD 时，才会创建 ServiceMonitor 和 PrometheusRule；在其他集群上，`helm install` 仍会成功，其说明会指出略过了哪些内容。如果改用你自己的抓取配置，只需设置 `metrics.prometheus.enabled: true`，然后抓取 `<release>-<workload>-metrics` Service 的 `metrics` 端口。

#### 在 Docker Compose 上

在 `config.env` 中选择端口，然后开启 app 的遥测：

```bash
OPENTELEMETRY_PROMETHEUS_PORT=9464
DISABLE_TELEMETRY_FOR_APP=false
```

运行 `npm start`。该端口不会被发布：请在 OneUptime 的 Docker 网络上运行 Prometheus，并按名称抓取该服务。`docker-compose.scale.yml` 中的 `worker`、`critical-worker` 和 `telemetry-writer` 在同一端口上提供它们的指标。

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

探测器共享服务器自身的网络，因此每个探测器只在 `127.0.0.1` 上、在自己的端口上提供其指标：设置 `GLOBAL_PROBE_1_PROMETHEUS_PORT`，如有第二个探测器再设置 `GLOBAL_PROBE_2_PROMETHEUS_PORT`，并设置 `DISABLE_TELEMETRY_FOR_PROBE=false` 以开启它们的遥测。同一服务器上的 Prometheus 在这些端口上抓取 `127.0.0.1`。

#### Grafana 仪表板

chart 的仪表板，即 OneUptime 存储库中的 `HelmChart/Public/oneuptime/files/grafana-dashboard.json`，可以导入任何 Grafana：打开 **Dashboards**，点击 **New**，然后点击 **Import**，再粘贴它。它会要求选择抓取 OneUptime 的 Prometheus 数据源，并为请求、任务和队列、进程、数据库、遥测摄取和通知各设一行。它的面板从以下查询开始：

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

## 起步警报

大多数安装都需要的七条警报，使用 Helm chart 的 PrometheusRule 所用的阈值。每个查询读取的都是抓取到的名称。对于命名空间 `oneuptime` 中名为 `oneuptime` 的 release，chart 会在每个选择器中加入 `namespace="oneuptime", job=~"oneuptime-.+-metrics"`，使它们只读取该 release 的 Pod。如果使用你自己的 Prometheus，请换成你的 OneUptime 抓取任务的选择器，例如 `job=~"oneuptime-.+"`。

在 OneUptime 项目中，创建一个监视该表达式的[指标监视器](/docs/monitor/metrics-monitor)，去掉选择器，并把其中的比较移到 **何时发出警报** 中。

### OneUptimeCriticalJobFailing

`WorkerCritical` 队列中的某个任务在 15 分钟内失败或超时 3 次及以上。该队列运行值班呼叫、升级以及心跳、在线状态和 SLA 检查，因此呼叫和事件可能无法发出。它在持续 5 分钟后触发，级别为严重。

```text title="PromQL"
sum by (namespace, messaging_operation_name) (
  increase(worker_job_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", messaging_destination_name="WorkerCritical", outcome=~"failure|timeout"}[15m])
) >= 3
```

该任务的错误位于 worker 的日志中，以任务的名称记录；如果由 critical worker 处理该队列，则位于 critical worker 的日志中。

### OneUptimeCronFailing

某个计划任务在 15 分钟内失败 3 次及以上。在探测器中，这些任务负责获取它要检查的监视器，并报告它仍然存活。它在持续 5 分钟后触发。

```text title="PromQL"
sum by (namespace, job, cron_job) (
  increase(oneuptime_cron_run_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", outcome="error"}[15m])
) >= 3
```

该任务的错误位于运行它的服务的日志中。

### OneUptimeQueueBacklogGrowing

某个队列中有超过 1,000 个任务在等待，而且比 30 分钟前更多：worker 处理它们的速度慢于它们到来的速度。它在持续 15 分钟后触发。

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

增加 worker，或者在 worker 的追踪中找出缓慢的任务：`worker.job.duration` 和 `worker.job.wait.duration` 会显示它位于哪个队列。

### OneUptimeEventLoopLagHigh

某个进程的事件循环在 10 分钟内延迟超过 500 ms（p99）：该进程中的每个请求、任务和定时器都要等待同样长的时间。限制 Pod 的 CPU 上限，或者一个从不让出的长任务，都会导致这种情况。

```text title="PromQL"
max by (namespace, job, pod) (
  process_runtime_nodejs_eventloop_lag{namespace="oneuptime", job=~"oneuptime-.+-metrics", quantile="p99"}
) > 500
```

每次读取的延迟涵盖自上次读取以来的时间。当 OTLP 导出和 Prometheus 端点都开启时，它们轮流读取，因此各自只看到部分时间，一个短暂的峰值可能只出现在其中一个中。

### OneUptimeDatabaseConnectionsWaiting

某个进程中的查询等待 PostgreSQL 连接已达 10 分钟：它的连接池已满。

```text title="PromQL"
max by (namespace, job, pod, db_pool_role) (
  db_client_connection_count{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="pending"}
) > 0
```

在 `db.client.operation.duration` 和追踪中查找慢查询，或者在 PostgreSQL 允许的范围内为连接池提供更多连接。

### OneUptimeServerErrors

某个服务在 5 分钟内应答的请求中有超过 5% 是 5xx 错误，且它每 10 秒应答超过一个请求，这种情况持续了 10 分钟。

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

错误的原因位于该服务的日志和追踪中。`http.route` 会指出是哪个路由返回了这些错误。

### OneUptimeMetricsDown

Prometheus 已有 5 分钟无法抓取某个 OneUptime Pod：它已宕机、正在重启，或者没有提供其指标，在此期间其他警报也看不到它。

```text title="PromQL"
up{namespace="oneuptime", job=~"oneuptime-.+-metrics"} == 0
```

它读取的是 Prometheus 为每次抓取记录的 `up`，因此 OneUptime 项目中没有这个序列。在项目中，请让一个监视器在指标停止到达时发出警报，并用心跳从外部监控 OneUptime。

## 指标

OneUptime 记录的关于自身的每个指标，按测量对象分类。名称采用 OpenTelemetry 的命名；被抓取时，`.` 会变成 `_`，如 [Prometheus 和 Grafana](#prometheus-和-grafana) 中所述。计数器只增不减：请读取它的速率。直方图把值计入各个桶中：请读取它的百分位数。仪表和增减计数器表示当前的值；在 Prometheus 的格式中，增减计数器就是仪表。

每个属性只取少数几个值之一，例如队列的名称或路由的模式，从不包含某个人或某条记录。例外的是 `oneuptime.telemetry.ingest.dropped.count`（它会写出项目和丢弃过滤器），以及通知指标（它们会写出自定义渠道）。每个指标还带有服务自身的属性：`service.name`，在 Kubernetes 上还有它的 Pod、命名空间和节点。

指标在 OneUptime 首次记录它之后才会出现：探测器的指标只出现在探测器中，任务的指标在有任务运行之后才出现。

This release records the tables of HTTP requests; background jobs and queues; scheduled jobs; Valkey, caches and locks; health checks, logs and faults; telemetry ingestion; probes; notifications and on-call; live updates; workflows, runbooks, the runner and AI; and sign-ins, limits, billing and integrations, but for what the note above each leaves out. It does not record the other tables yet, so their metrics, and the panels and alerts that read them, stay empty: databases. The Node.js processes table is the Node.js server's: a Rust server has no event loop or JavaScript heap to measure, so `OneUptimeEventLoopLagHigh` never fires.

### HTTP 请求

OneUptime 服务器应答的每个请求，以及它向其他服务器发出的每个请求。`http.route` 是路由的模式，例如 `/api/monitor/:id`，没有任何路由接收的请求则为 `unmatched`：从不是地址本身。 This release records the requests a server answers, and not yet those it makes to other servers: `http.client.request.count` and `http.client.request.duration`.

| 指标 | 类型 | 单位 | 属性 | 测量内容 |
| --- | --- | --- | --- | --- |
| `http.server.request.count` | 计数器 | `1` | `http.request.method`、`http.route`、`http.response.status_code`、`status_class` | 已应答的请求 |
| `http.server.request.duration` | 直方图 | `ms` | `http.request.method`、`http.route`、`http.response.status_code`、`status_class` | 应答每个请求所用的时间 |
| `http.server.active_requests` | 增减计数器 | `1` | `http.request.method` | 当前正在应答的请求 |
| `http.server.request.body.size` | 直方图 | `By` | `http.request.method`、`http.route` | 每个请求的正文大小 |
| `http.server.response.body.size` | 直方图 | `By` | `http.request.method`、`http.route`、`status_class` | 每个响应的正文大小 |
| `http.client.request.count` | 计数器 | `1` | `http.request.method`、`http.response.status_code`、`http.response.status_class`、`http.client.target`、`http.client.library` | OneUptime 向其他服务器发出的请求：对于它自己的服务，`http.client.target` 为 `internal`，其余为 `external` |
| `http.client.request.duration` | 直方图 | `ms` | `http.request.method`、`http.response.status_class`、`http.client.target`、`http.client.library` | 其中每个请求所用的时间 |

### 后台任务和队列

OneUptime 在 PostgreSQL 中排队并在后台运行的任务：遥测摄取、通知、值班呼叫、监视器的结果等。`messaging.destination.name` 是队列，`messaging.operation.name` 是任务。

| 指标 | 类型 | 单位 | 属性 | 测量内容 |
| --- | --- | --- | --- | --- |
| `worker.job.count` | 计数器 | `1` | `messaging.system`、`messaging.destination.name`、`messaging.operation.name`、`outcome` | 已运行的任务，按 `outcome` 区分：`success`、`failure`、`timeout`，或者对于放回队列稍后运行的任务为 `delayed` |
| `worker.job.duration` | 直方图 | `ms` | `messaging.system`、`messaging.destination.name`、`messaging.operation.name`、`outcome` | 每个任务的运行时间 |
| `worker.job.active` | 增减计数器 | `1` | `messaging.system`、`messaging.destination.name`、`messaging.operation.name` | 当前正在运行的任务 |
| `worker.job.wait.duration` | 直方图 | `ms` | `messaging.system`、`messaging.destination.name`、`messaging.operation.name` | 每个任务在 worker 开始处理之前在队列中等待的时间 |
| `worker.job.retry.count` | 计数器 | `1` | `messaging.system`、`messaging.destination.name`、`messaging.operation.name` | 一次尝试失败后重新开始的任务 |
| `worker.job.stalled.count` | 计数器 | `1` | `messaging.system`、`messaging.destination.name` | 在完成之前其 worker 停止续期锁的任务 |
| `worker.error.count` | 计数器 | `1` | `messaging.system`、`messaging.destination.name` | 队列的 worker 自身的错误，例如与 PostgreSQL 的连接断开 |
| `queue.enqueue.count` | 计数器 | `1` | `messaging.system`、`messaging.destination.name`、`outcome` | 添加到队列的任务，按 `outcome` 区分：`enqueued`、`deduplicated`，或者对于无法添加的任务为 `error`，例如在队列所用的 Valkey 不可用时被拒绝的任务 |
| `queue.size` | 仪表 | `1` | `messaging.system`、`messaging.destination.name`、`state` | 当前每个队列中的任务，按 `state` 区分：`waiting`、`active`、`delayed`、`failed` 等 |

### 计划任务

OneUptime 按计划运行的任务，例如探测器获取其监视器，或清理旧数据。`cron.job` 是任务的名称。

| 指标 | 类型 | 单位 | 属性 | 测量内容 |
| --- | --- | --- | --- | --- |
| `oneuptime.cron.run.count` | 计数器 | `1` | `cron.job`、`cron.runner`、`outcome` | 运行次数，按 `outcome` 区分：`success`、`error` 或 `skipped` |
| `oneuptime.cron.run.duration` | 直方图 | `ms` | `cron.job`、`cron.runner`、`outcome` | 每次运行所用的时间 |
| `oneuptime.cron.skipped.count` | 计数器 | `1` | `cron.job`、`reason` | 被跳过的运行，例如上一次运行仍持有任务的锁时 |

### 数据库

OneUptime 自己的 PostgreSQL、ClickHouse 和 Valkey。`db.system.name` 指明数据库，`db.pool.role` 指明 PostgreSQL 连接池：`primary` 或 `replica`。

| 指标 | 类型 | 单位 | 属性 | 测量内容 |
| --- | --- | --- | --- | --- |
| `db.client.operation.count` | 计数器 | `1` | `db.system.name`、`db.operation.name`、`db.pool.role`、`outcome` | 已运行的查询和命令 |
| `db.client.operation.duration` | 直方图 | `ms` | `db.system.name`、`db.operation.name`、`db.pool.role`、`outcome` | 每个所用的时间 |
| `db.client.error.count` | 计数器 | `1` | `db.system.name`、`db.operation.name`、`db.pool.role`、`error.type` | 失败的查询和连接池操作，按 `error.type` 区分 |
| `db.client.slow_query.count` | 计数器 | `1` | `db.system.name`、`cause` | 慢于慢查询阈值的查询，按 `cause` 区分：`database`，或进程自身的 `event_loop` |
| `db.client.lock_contention.count` | 计数器 | `1` | `db.system.name`、`db.response.status_code` | PostgreSQL 锁超时（55P03）和死锁（40P01） |
| `db.client.timeout.count` | 计数器 | `1` | `db.system.name`、`reason` | 超时的查询和连接等待 |
| `db.client.connection.count` | 仪表 | `1` | `db.system.name`、`db.pool.role`、`state` | 每个连接池的 PostgreSQL 连接，按 `state` 区分：`used`、`idle`，或者对于正在等待连接的查询为 `pending` |
| `oneuptime.db.read_replica.read.count` | 计数器 | `1` | `db.system.name`、`outcome` | 由只读副本处理或留在主库上的读取，按 `outcome` 区分 |
| `oneuptime.db.queue_job_connections.running` | 仪表 | `1` | — | 后台任务当前持有的 PostgreSQL 连接，计入它们在连接池中的份额 |
| `oneuptime.db.queue_job_connections.waiting` | 仪表 | `1` | — | 当前正在等待其份额内 PostgreSQL 连接的后台任务 |

### Valkey、缓存和锁

This release records the reconnections to Valkey and whether it is connected, the lookups of the cache every server shares, and the locks and permits, and not yet the in-memory caches' lookups and `oneuptime.cache.eviction.count`. `oneuptime.cache.rule_set.generation.count` stays empty: a Rust server keeps no project's rules between the incidents and alerts it creates, reading them each time, so no generation of them starts.

| 指标 | 类型 | 单位 | 属性 | 测量内容 |
| --- | --- | --- | --- | --- |
| `oneuptime.redis.reconnect.count` | 计数器 | `1` | `redis.client` | 与 Valkey 的重新连接，按 `redis.client` 区分：`primary`；队列为 `bullmq`；在队列任务之外添加的任务为 `bullmq-fail-fast`，这些任务在队列所用的 Valkey 不可用时会被拒绝；排队的任务从单独的队列 Valkey 读取的数据则为 `job-data` |
| `oneuptime.redis.connected` | 仪表 | `1` | `redis.client` | 客户端连接到 Valkey 时为 `1`，未连接时为 `0` |
| `oneuptime.cache.request.count` | 计数器 | `1` | `cache.tier`、`outcome` | 缓存查找，按 `cache.tier` 和 `outcome` 区分：`hit`、`miss` 或 `error` |
| `oneuptime.cache.eviction.count` | 计数器 | `1` | `cache.tier`、`reason` | 内存缓存丢弃或拒绝的条目，按 `reason` 区分 |
| `oneuptime.cache.rule_set.generation.count` | 计数器 | `1` | `scope`、`cause` | 项目保留的规则发生变化、从而每个进程都重新读取它们的次数 |
| `oneuptime.semaphore.acquire.count` | 计数器 | `1` | `semaphore.kind`、`semaphore.namespace`、`outcome` | 获取通过 Valkey 共享的锁或许可的尝试，按 `outcome` 区分 |
| `oneuptime.semaphore.acquire.duration` | 直方图 | `ms` | `semaphore.kind`、`semaphore.namespace`、`outcome` | 每次尝试所用的时间 |
| `oneuptime.semaphore.lock_lost.count` | 计数器 | `1` | `semaphore.kind`、`semaphore.namespace` | 在释放之前丢失的锁和许可 |

### Node.js 进程

每个 OneUptime 进程都会记录这些指标。在 Prometheus 格式中，`process.runtime.nodejs.eventloop.lag` 带有一个 `quantile` 标签，而不是它自己的属性：`mean`、`p99` 或 `max`。

| 指标 | 类型 | 单位 | 属性 | 测量内容 |
| --- | --- | --- | --- | --- |
| `process.runtime.nodejs.eventloop.lag` | 仪表 | `ms` | `quantile` | 自上次读取以来，事件循环执行到期任务的延迟：OneUptime 变慢时首先要看的数字 |
| `process.runtime.nodejs.eventloop.utilization` | 仪表 | `1` | — | 自上次读取以来事件循环繁忙的时间比例，从 0 到 1 |
| `process.runtime.nodejs.cpu.utilization` | 仪表 | `1` | — | 自上次读取以来进程使用的单个 CPU 核心的比例；使用多个核心时大于 1 |
| `process.runtime.nodejs.memory.heap.used` | 仪表 | `By` | — | 正在使用的 JavaScript 堆 |
| `process.runtime.nodejs.memory.heap.total` | 仪表 | `By` | — | 已分配的 JavaScript 堆 |
| `process.runtime.nodejs.memory.heap.limit` | 仪表 | `By` | — | 进程最多可以使用的堆 |
| `process.runtime.nodejs.memory.heap.utilization` | 仪表 | `1` | — | 正在使用的堆占该上限的比例，从 0 到 1 |
| `process.runtime.nodejs.memory.rss` | 仪表 | `By` | — | 进程持有的全部内存 |
| `process.runtime.nodejs.memory.external` | 仪表 | `By` | — | JavaScript 对象持有的堆外对象的内存 |
| `process.runtime.nodejs.memory.array_buffers` | 仪表 | `By` | — | 缓冲区的内存，包括 Node.js 自己的缓冲区 |
| `process.runtime.nodejs.gc.duration` | 直方图 | `ms` | `gc.type` | 每次垃圾回收让进程暂停的时间，按 `gc.type` 区分 |
| `process.runtime.nodejs.active_resources` | 仪表 | `1` | — | 让进程保持运行的句柄和请求：套接字、定时器、文件 |
| `process.runtime.nodejs.uptime` | 仪表 | `s` | — | 进程已运行的时间 |

### 健康检查、日志和故障

This release records the answers to the status checks and the lines OneUptime logs, and not yet the errors it met: `oneuptime.fault.count`. It sends no log lines over OTLP yet, so it records none of `otel.sdk.processor.log.processed`, `otel.sdk.processor.log.queue.size` and `otel.sdk.processor.log.queue.capacity`.

| 指标 | 类型 | 单位 | 属性 | 测量内容 |
| --- | --- | --- | --- | --- |
| `status.check.success` | 计数器 | `1` | — | 对 `/status` 的应答 |
| `status.ready.success` | 计数器 | `1` | — | 对 `/status/ready` 表示就绪的应答 |
| `status.ready.failed` | 计数器 | `1` | — | 对 `/status/ready` 表示未就绪的应答 |
| `status.live.success` | 计数器 | `1` | — | 对 `/status/live` 表示存活的应答 |
| `status.live.failed` | 计数器 | `1` | — | 对 `/status/live` 表示未存活的应答 |
| `status.dependency.check.count` | 计数器 | `1` | `dependency`、`outcome` | 对 `/status/database`、`/status/analytics-database` 和 `/status/global-cache` 的应答，按 `dependency` 和 `outcome` 区分 |
| `oneuptime.log.count` | 计数器 | `1` | `severity` | OneUptime 记录的日志行，按 `severity` 区分 |
| `oneuptime.fault.count` | 计数器 | `1` | `error.class`、`error.type` | OneUptime 遇到的错误，按 `error.class` 和 `error.type` 区分，包括未列入其问题列表的错误 |
| `otel.sdk.processor.log.processed` | 计数器 | `1` | `error.type` | 通过 OTLP 发送的日志行；对于丢失的日志行，`error.type` 为 `queue_full` 或 `export_failed` |
| `otel.sdk.processor.log.queue.size` | 仪表 | `1` | — | 等待发送的日志行 |
| `otel.sdk.processor.log.queue.capacity` | 仪表 | `1` | — | 该队列在开始丢弃新日志行之前最多容纳的行数 |

### 遥测摄取

OneUptime 为其项目接收的日志、指标、追踪等。`telemetry.signal` 是类型，例如 `logs` 或 `traces`，`telemetry.surface` 是数据的来源方式：OTLP、兼容端点或上传。 This release records the requests each route and protocol takes in, the MQTT clients connected, the records kept and dropped, the rows written to ClickHouse, the batches the write-ahead log hands on and what it holds, and the telemetry writer's work; decoded sizes are those of OTLP's own payloads, over HTTP and gRPC. Of the requests and batches refused, it counts those refused for their key, a budget or the telemetry queue, those over OTLP's size, the publishes MQTT drops, those answered while ingestion is switched off and the batches ClickHouse refuses once they were taken in. The rows waiting to be written are those still in memory: once in the write-ahead log on disk, they are counted in the bytes waiting until ClickHouse has them. A Rust server decodes each payload while it answers its request and keeps none waiting in a queue, so it records none of `oneuptime.telemetry.body_store.operation.count`, `oneuptime.telemetry.body_store.operation.duration`, `oneuptime.telemetry.body_store.bytes`, `oneuptime.telemetry.decode_budget.wait.duration`, `oneuptime.telemetry.decode_budget.inflight_bytes` and `oneuptime.telemetry.decode_budget.waiting`. It refuses a write when its buffer is full rather than holding it, so it records no `oneuptime.telemetry.fanin.capacity_waiters`, and it keeps no address or user a scrub rule hid for Security Events, so it records neither `oneuptime.security.address_vault.write.count` nor `oneuptime.security.user_vault.write.count`.

| 指标 | 类型 | 单位 | 属性 | 测量内容 |
| --- | --- | --- | --- | --- |
| `telemetry.ingest.request.count` | 计数器 | `1` | `telemetry.signal`、`telemetry.surface`、`outcome`、`drop.reason` | 摄取请求，按 `outcome` 区分：`accepted`、`rejected` 或 `error` |
| `telemetry.ingest.request.duration` | 直方图 | `ms` | `telemetry.signal`、`telemetry.surface`、`outcome` | 应答每个请求所用的时间 |
| `telemetry.ingest.request.payload.size` | 直方图 | `By` | `telemetry.signal`、`telemetry.surface` | 每个请求到达时的正文大小，即解压之前的大小 |
| `telemetry.ingest.bytes` | 计数器 | `By` | `telemetry.signal`、`telemetry.surface` | 收到的字节数，解压之前 |
| `telemetry.ingest.decoded.bytes` | 计数器 | `By` | `telemetry.signal` | 解压并解码之后读取的字节数 |
| `telemetry.ingest.decoded.size` | 直方图 | `By` | `telemetry.signal` | 每个负载解压并解码之后的大小 |
| `telemetry.ingest.records` | 计数器 | `1` | `telemetry.signal` | 接收的记录：日志行、span、指标数据点等 |
| `telemetry.ingest.persisted.rows` | 计数器 | `1` | `db.collection.name` | 写入 ClickHouse 的行，按 `db.collection.name`（即表）区分 |
| `telemetry.ingest.persisted.bytes` | 计数器 | `By` | `db.collection.name` | 写入 ClickHouse 的字节数 |
| `telemetry.ingest.rejected.count` | 计数器 | `1` | `telemetry.signal`、`telemetry.surface`、`reason` | 在存储之前被拒绝、削减或丢弃的请求和批次，按 `reason` 区分 |
| `oneuptime.telemetry.ingest.dropped.count` | 计数器 | `1` | `telemetry.signal`、`oneuptime.drop_filter.action`、`oneuptime.project.id`、`oneuptime.drop_filter.id` | 项目的丢弃过滤器舍弃的记录，按项目和过滤器区分：每个执行丢弃的过滤器一个序列 |
| `oneuptime.telemetry.mqtt.active_connections` | 增减计数器 | `1` | — | 当前已连接的 MQTT 客户端 |
| `oneuptime.telemetry.fanin.flush.count` | 计数器 | `1` | `db.collection.name`、`outcome` | 写入 ClickHouse 或交给 telemetry writer 的批次，按 `outcome` 区分 |
| `oneuptime.telemetry.fanin.flush.duration` | 直方图 | `ms` | `db.collection.name`、`outcome` | 写入每个批次所用的时间 |
| `oneuptime.telemetry.fanin.batch.rows` | 直方图 | `1` | `db.collection.name` | 每个批次中的行数 |
| `oneuptime.telemetry.fanin.batch.bytes` | 直方图 | `By` | `db.collection.name` | 每个批次的大小 |
| `oneuptime.telemetry.fanin.retry.count` | 计数器 | `1` | `db.collection.name`、`oneuptime.fanin.held` | 在暂时性失败之后重新写入的批次 |
| `oneuptime.telemetry.fanin.too_many_partitions.rows` | 计数器 | `1` | `db.collection.name` | 因落入过多分区而被 ClickHouse 拒绝、随后逐行重新写入的行 |
| `oneuptime.telemetry.fanin.buffered_rows` | 仪表 | `1` | `db.collection.name` | 当前等待写入的行 |
| `oneuptime.telemetry.fanin.pending_bytes` | 仪表 | `By` | — | 当前等待写入或正在写入的字节数 |
| `oneuptime.telemetry.fanin.active_inserts` | 仪表 | `1` | — | 当前正在写入的批次 |
| `oneuptime.telemetry.fanin.capacity_waiters` | 仪表 | `1` | — | 当前等待缓冲区空间的写入 |
| `oneuptime.telemetry.writer.request.count` | 计数器 | `1` | `db.collection.name`、`outcome` | telemetry writer 接收的批次，按 `outcome` 区分 |
| `oneuptime.telemetry.writer.request.duration` | 直方图 | `ms` | `db.collection.name`、`outcome` | 它处理每个批次所用的时间 |
| `oneuptime.telemetry.writer.shed.count` | 计数器 | `1` | — | telemetry writer 因已满而以 429 拒绝的批次 |
| `oneuptime.telemetry.writer.forward.bytes` | 计数器 | `By` | `db.collection.name`、`encoding` | 其他 Pod 发送给 telemetry writer 的字节数，按 `encoding` 区分：`raw` 或 `gzip` |
| `oneuptime.telemetry.writer.forward.splits.count` | 计数器 | `1` | `db.collection.name` | 对 telemetry writer 来说过大、被一分为二的批次 |
| `oneuptime.telemetry.writer.inflight` | 仪表 | `1` | — | telemetry writer 当前正在写入的批次 |
| `oneuptime.telemetry.writer.inflight_bytes` | 仪表 | `By` | — | 它当前正在写入的字节数 |
| `oneuptime.telemetry.body_store.operation.count` | 计数器 | `1` | `operation`、`outcome` | 在队列中等待期间被存储、读取和删除的负载，按 `operation` 和 `outcome` 区分 |
| `oneuptime.telemetry.body_store.operation.duration` | 直方图 | `ms` | `operation` | 每次所用的时间 |
| `oneuptime.telemetry.body_store.bytes` | 计数器 | `By` | `operation` | 存储和读取的字节数，按 `operation` 区分 |
| `oneuptime.telemetry.decode_budget.wait.duration` | 直方图 | `ms` | — | 任务等待内存以解码其负载的时间 |
| `oneuptime.telemetry.decode_budget.inflight_bytes` | 仪表 | `By` | — | 正在解码的负载当前占用的内存 |
| `oneuptime.telemetry.decode_budget.waiting` | 仪表 | `1` | — | 当前正在等待这部分内存的任务 |
| `oneuptime.security.address_vault.write.count` | 计数器 | `1` | `oneuptime.telemetry.signal`、`oneuptime.security.address_vault.outcome` | 被清理规则隐藏、但为安全事件保留的地址，按结果区分 |
| `oneuptime.security.user_vault.write.count` | 计数器 | `1` | `oneuptime.telemetry.signal`、`oneuptime.security.user_vault.outcome` | 被清理规则隐藏、但为安全事件保留的用户，按结果区分 |

### 探测器

这些指标由探测器记录，但 `probe.scheduling.*`、`probe.dispatch.lag` 和 `probe.monitor_test.wait` 指标除外，它们由给探测器分派工作的 `app` 服务器记录。

| 指标 | 类型 | 单位 | 属性 | 测量内容 |
| --- | --- | --- | --- | --- |
| `probe.monitor.check.count` | 计数器 | `1` | `monitor.type`、`outcome` | 已运行的监视器检查，按 `monitor.type` 和 `outcome` 区分 |
| `probe.monitor.check.duration` | 直方图 | `ms` | `monitor.type`、`outcome` | 每次检查所用的时间 |
| `probe.monitor.check.overlap.count` | 计数器 | `1` | `monitor.type`、`outcome` | 在对其的检查仍在运行时再次分派出去的监视器，按 `outcome` 区分：`deferred` 或 `superseded` |
| `probe.network_device.poll.count` | 计数器 | `1` | `poll_mode`、`outcome` | 网络设备轮询，按 `poll_mode`（`ping` 或 `snmp`）和 `outcome` 区分 |
| `probe.network_device.poll.duration` | 直方图 | `ms` | `poll_mode`、`outcome` | 每次轮询所用的时间 |
| `probe.network_device.poll.slots.in_use` | 仪表 | `1` | — | 当前正在运行的网络设备轮询 |
| `probe.network_device.poll.slots.capacity` | 仪表 | `1` | — | 可同时运行的最大数量（`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`） |
| `probe.network_device.poll.slots.waiting` | 仪表 | `1` | — | 当前正在等待槽位的轮询 |
| `probe.certificate_revocation.cache.lookup.count` | 计数器 | `1` | `cache`、`result` | 证书吊销缓存的查找，按 `cache`（`ocsp` 或 `crl`）和 `result` 区分 |
| `probe.certificate_revocation.crl_cache.size` | 仪表 | `1` | — | 当前保留的证书吊销列表 |
| `probe.certificate_revocation.crl_cache.bytes` | 仪表 | `By` | — | 它们占用的内存，上限为 `PROBE_CRL_CACHE_MAX_MB` |
| `probe.ingest.batch.count` | 计数器 | `1` | `outcome` | 发送到 OneUptime 的检查结果批次，按 `outcome` 区分 |
| `probe.ingest.batch.duration` | 直方图 | `ms` | `outcome` | 发送每个批次所用的时间 |
| `probe.ingest.batch.size` | 直方图 | `1` | `outcome` | 每个批次中的检查结果数 |
| `probe.ingest.batch.bytes` | 计数器 | `By` | `outcome` | 已发送的字节数 |
| `probe.ingest.dropped.count` | 计数器 | `1` | `reason` | 被拒绝或从未送达的检查结果，按 `reason` 区分 |
| `probe.ingest.queue.size` | 仪表 | `1` | — | 当前等待发送的检查结果 |
| `probe.ingest.queue.bytes` | 仪表 | `By` | — | 当前等待发送的字节数 |
| `probe.network_device.ingest.batch.count` | 计数器 | `1` | `outcome` | 发送到 OneUptime 的轮询结果批次，按 `outcome` 区分 |
| `probe.network_device.ingest.batch.duration` | 直方图 | `ms` | `outcome` | 发送每个批次所用的时间 |
| `probe.network_device.ingest.batch.size` | 直方图 | `1` | `outcome` | 每个批次中的轮询结果数 |
| `probe.network_device.ingest.batch.bytes` | 计数器 | `By` | `outcome` | 已发送的字节数 |
| `probe.network_device.ingest.dropped.count` | 计数器 | `1` | `reason` | 被拒绝或从未送达的轮询结果，按 `reason` 区分 |
| `probe.network_device.ingest.queue.size` | 仪表 | `1` | — | 当前等待发送的轮询结果 |
| `probe.network_device.ingest.queue.bytes` | 仪表 | `By` | — | 当前等待发送的字节数 |
| `probe.synthetic.slots.running` | 仪表 | `1` | — | 当前正在运行的合成监视器检查 |
| `probe.synthetic.slots.waiting` | 仪表 | `1` | — | 当前正在等待槽位的合成监视器检查 |
| `probe.synthetic.rejected.count` | 计数器 | `1` | `reason` | 因队列已满而被拒绝的合成监视器检查 |
| `probe.traceroute.skipped.count` | 计数器 | `1` | — | 检查失败后本应运行、但因已有太多在运行而被跳过的路由追踪 |
| `probe.scheduling.waiting` | 仪表 | `1` | `lane` | 当前在此 `app` 服务器上等待槽位的探测器工作请求，按 `lane` 区分：`work` 或 `monitor-tests` |
| `probe.scheduling.running` | 仪表 | `1` | `lane` | 当前在此 `app` 服务器上运行的探测器工作请求 |
| `probe.scheduling.slot_wait` | 直方图 | `ms` | `lane` | 每个探测器请求等待槽位的时间 |
| `probe.scheduling.refused.count` | 计数器 | `1` | `lane`、`reason` | 以“繁忙”应答的探测器请求，按 `reason` 区分：`queue-full` 或 `waited-too-long` |
| `probe.scheduling.reconnect.count` | 计数器 | `1` | `lane` | 因请求正在此 `app` 服务器上等待槽位而要求探测器重新连接的应答，以便它的后续请求能到达有空闲的服务器，按 `lane` 区分 |
| `probe.dispatch.lag` | 直方图 | `ms` | — | 每个监视器在到期之后多晚才分派给其探测器：延迟一整个间隔或更长即意味着跳过了一次检查 |
| `probe.monitor_test.wait` | 直方图 | `ms` | — | 每次“测试监视器”运行等待探测器的时间 |

### 通知和值班

每个 `notification.*` 指标统计的内容及其属性的取值，请参阅[通知投递指标](/docs/self-hosted/notification-delivery-metrics)。

This release records the incidents, alerts and episodes that call for notifications, the notifications handed to providers and how the providers said they ended, the on-call policies that could not start and the maintenance events that could not move on time, the on-call shift reminders and calendar feeds, and not yet how long after their trigger or the time they were due they went out: `notification.time_to_send` and `notification.send.lag`. `oneuptime.create_chain.unfinished_at_shutdown.count` stays empty: before a Rust server answers a create, it has run the record's rules, written its on-call policies' runs and queued the job that opens its channels, which runs even if that server stops, so nothing a create sets off is lost when a server stops. A post into a Slack, Microsoft Teams, Mattermost or Matrix channel is counted but not timed, and an on-call page sent to a custom channel does not say which channel it went to.

| 指标 | 类型 | 单位 | 属性 | 测量内容 |
| --- | --- | --- | --- | --- |
| `notification.trigger.count` | 计数器 | `1` | `notification.trigger.type`、`notification.trigger.source`、`monitor.type` | 已创建且会通知相关人员的事件、警报和片段 |
| `notification.send.count` | 计数器 | `1` | `notification.channel`、`notification.provider`、`notification.provider.config`、`notification.on_call_page`、`outcome`、`notification.destination`、`notification.custom_channel.id`、`notification.custom_channel.name` | 交给提供商的通知，按 `outcome` 区分：`success`、`failure` 或 `not_sent` |
| `notification.send.duration` | 直方图 | `ms` | `notification.channel`、`notification.provider`、`notification.provider.config`、`notification.on_call_page`、`outcome`、`notification.destination`、`notification.custom_channel.id`、`notification.custom_channel.name` | 提供商接收每条通知所用的时间 |
| `notification.time_to_send` | 直方图 | `ms` | `notification.channel`、`notification.page.start`、`notification.trigger.type`、`notification.custom_channel.id`、`notification.custom_channel.name` | 值班呼叫在触发后多久到达其提供商 |
| `notification.send.lag` | 直方图 | `ms` | `notification.channel`、`notification.schedule`、`notification.trigger.type`、`notification.custom_channel.id`、`notification.custom_channel.name` | 稍后发送的通知在到期后多久到达其提供商 |
| `notification.delivery.count` | 计数器 | `1` | `notification.channel`、`notification.provider`、`notification.provider.config`、`notification.on_call_page`、`outcome` | 提供商接受的通知最终结果如何，以提供商的报告为准 |
| `notification.delivery.duration` | 直方图 | `ms` | `notification.channel`、`notification.provider`、`notification.provider.config`、`notification.on_call_page`、`outcome` | 每条通知在提供商接受后多久结束 |
| `oneuptime.on_call.policy_start.failure.count` | 计数器 | `1` | `on_call.page.role`, `notification.trigger.type` | 新的事件、警报或片段本应呼叫、但无法启动的值班策略，因此没有人被呼叫 |
| `oneuptime.create_chain.unfinished_at_shutdown.count` | 计数器 | `1` | `notification.trigger.type` | 服务器停止时其规则、呼叫和渠道仍在运行的事件、警报和片段 |
| `oneuptime.scheduled_maintenance.state_change.failure.count` | 计数器 | `1` | `scheduled_maintenance.state_change` | 无法按时开始或结束的维护事件；每个都会重试 |
| `oncall_shift_reminders` | 计数器 | `1` | `oneuptime.oncall_shift_reminder.outcome` | 值班班次提醒和变更通知，按结果区分 |
| `oncall_calendar_render_duration_ms` | 直方图 | `ms` | `oneuptime.oncall_calendar.feed_kind` | 构建值班日历订阅源所用的时间 |
| `oncall_calendar_render_events` | 直方图 | `1` | `oneuptime.oncall_calendar.feed_kind` | 每个已构建的日历订阅源中的事件数 |

### 实时更新

人们打开的页面会通过实时更新跟踪它们所显示的记录。

This release records the pages connected and what they follow, the requests to follow records, the connections by transport, the changes queued, told and dropped, and how long a write waited to learn who could read its records before it. `oneuptime.realtime.cluster.rpc.duration` and `oneuptime.realtime.cluster.rpc.timeout.count` stay empty: a Rust server does not look for the pages listening on the other servers. It sends each change to them all, and each tells its own pages; before a write that may take a record away from someone, it asks them all who among their own pages could read it.

| 指标 | 类型 | 单位 | 属性 | 测量内容 |
| --- | --- | --- | --- | --- |
| `oneuptime.realtime.connections.active` | 仪表 | `1` | — | 当前已连接的浏览器 |
| `oneuptime.realtime.rooms.active` | 仪表 | `1` | — | 它们当前跟踪的记录种类 |
| `oneuptime.realtime.pending_events` | 仪表 | `1` | — | 当前等待发送的更改 |
| `oneuptime.realtime.join.count` | 计数器 | `1` | `oneuptime.realtime.outcome` | 跟踪记录的请求，按结果区分 |
| `oneuptime.realtime.connection.count` | 计数器 | `1` | `oneuptime.realtime.transport` | 实时更新的连接，按打开时使用的传输方式区分（`websocket`、`polling`），以及转为 WebSocket 的长轮询连接（`upgraded`） |
| `oneuptime.realtime.event.count` | 计数器 | `1` | `oneuptime.realtime.table`、`oneuptime.realtime.event_type`、`oneuptime.realtime.outcome` | 已排队、已发送或已丢弃的更改，按表、更改类型和结果区分 |
| `oneuptime.realtime.cluster.rpc.duration` | 直方图 | `ms` | `oneuptime.realtime.outcome` | 服务器之间相互了解谁在跟踪某项更改所用的时间 |
| `oneuptime.realtime.cluster.rpc.timeout.count` | 计数器 | `1` | — | 其中超时的次数 |
| `oneuptime.realtime.before_write.decision.duration` | 直方图 | `ms` | `oneuptime.realtime.table`、`oneuptime.realtime.event_type`、`oneuptime.realtime.outcome` | 某项更改等待确定谁可以读取它所涉及的记录的时间 |
| `oneuptime.realtime.before_write.decision.skipped.count` | 计数器 | `1` | `oneuptime.realtime.table`、`oneuptime.realtime.event_type` | 无需检查任何人读取权限的更改 |

### 工作流、运行手册、runner 和 AI

This release records the workflow runs and components, the runbook runs and steps, the calls to AI models and the tools OneUptime AI and its MCP server ran, and not yet the jobs a runner ran, which a runner records itself: `oneuptime.runner.job.count`, `oneuptime.runner.job.duration` and `oneuptime.runner.job.active`.

| 指标 | 类型 | 单位 | 属性 | 测量内容 |
| --- | --- | --- | --- | --- |
| `oneuptime.workflow.run.count` | 计数器 | `1` | `outcome`、`mode` | 工作流运行，按 `outcome` 和 `mode` 区分 |
| `oneuptime.workflow.run.duration` | 直方图 | `ms` | `outcome`、`mode` | 每次运行所用的时间 |
| `oneuptime.workflow.component.count` | 计数器 | `1` | `workflow.component.id`、`outcome` | 已运行的工作流组件，按 `workflow.component.id` 和 `outcome` 区分 |
| `oneuptime.workflow.component.duration` | 直方图 | `ms` | `workflow.component.id`、`outcome` | 每个所用的时间 |
| `oneuptime.runbook.execution.count` | 计数器 | `1` | `outcome` | 运行手册运行，按 `outcome` 区分 |
| `oneuptime.runbook.execution.duration` | 直方图 | `ms` | `outcome` | 每次所用的时间 |
| `oneuptime.runbook.step.count` | 计数器 | `1` | `runbook.step.type`、`outcome` | 已运行的运行手册步骤，按 `runbook.step.type` 和 `outcome` 区分 |
| `oneuptime.runbook.step.duration` | 直方图 | `ms` | `runbook.step.type`、`outcome` | 每个步骤所用的时间 |
| `oneuptime.runner.job.count` | 计数器 | `1` | `job.kind`、`job.subtype`、`outcome` | runner 运行的任务，按 `job.kind`（`runbook` 或 `code_fix`）和 `outcome` 区分 |
| `oneuptime.runner.job.duration` | 直方图 | `ms` | `job.kind`、`job.subtype`、`outcome` | 每个任务所用的时间 |
| `oneuptime.runner.job.active` | 增减计数器 | `1` | `job.kind` | 当前在 runner 上运行的任务 |
| `gen_ai.client.operation.count` | 计数器 | `1` | `gen_ai.provider.name`、`gen_ai.request.model`、`gen_ai.operation.name`、`outcome` | 对 AI 模型的调用，按提供商、模型和 `outcome` 区分 |
| `gen_ai.client.operation.duration` | 直方图 | `ms` | `gen_ai.provider.name`、`gen_ai.request.model`、`gen_ai.operation.name`、`outcome` | 每次调用所用的时间 |
| `gen_ai.client.token.usage` | 计数器 | `1` | `gen_ai.provider.name`、`gen_ai.request.model`、`gen_ai.token.type` | 已使用的 token，按提供商、模型和 `gen_ai.token.type` 区分 |
| `oneuptime.ai.tool.call.count` | 计数器 | `1` | `ai.tool.name`、`outcome` | OneUptime AI 运行的工具，按 `ai.tool.name` 和 `outcome` 区分 |
| `oneuptime.ai.tool.call.duration` | 直方图 | `ms` | `ai.tool.name`、`outcome` | 每次所用的时间 |
| `oneuptime.mcp.tool.call.count` | 计数器 | `1` | `mcp.tool.name`、`outcome` | OneUptime 的 MCP 服务器应答的工具调用，按 `mcp.tool.name` 和 `outcome` 区分 |
| `oneuptime.mcp.tool.call.duration` | 直方图 | `ms` | `mcp.tool.name`、`outcome` | 每次所用的时间 |

### 登录、限制、计费和集成

This release records the sign-in attempts, the requests the rate limits refused and the integrations a minute's run left due for a read, and not yet `oneuptime.license.sync.count`, `oneuptime.billing.webhook.count`, `oneuptime.billing.metered_report.count`, `oneuptime.billing.metered_report.pass.count`, `oneuptime.billing.metered_report.pass.duration`, `oneuptime.billing.metered_report.pass.projects_left` and `oneuptime.marketplace.usage_report.count`.

| 指标 | 类型 | 单位 | 属性 | 测量内容 |
| --- | --- | --- | --- | --- |
| `oneuptime.auth.attempt.count` | 计数器 | `1` | `auth.method`、`outcome` | 登录尝试，按 `auth.method` 和 `outcome` 区分 |
| `oneuptime.rate_limit.rejected.count` | 计数器 | `1` | `rate_limit.scope`、`rate_limit.granularity` | 被速率限制拒绝的请求，按 `rate_limit.scope` 区分 |
| `oneuptime.rate_limit.unavailable.count` | 计数器 | `1` | — | 因 Valkey 没有响应而无法运行的速率限制检查 |
| `oneuptime.connection_read.due_unclaimed` | 直方图 | `1` | `connection.kind`、`reason` | 到期需要计划读取、但被当前一分钟的运行留给下一次的集成，按 `connection.kind` 和 `reason` 区分 |
| `oneuptime.license.sync.count` | 计数器 | `1` | `outcome` | 企业版许可证检查，按 `outcome` 区分 |
| `oneuptime.billing.webhook.count` | 计数器 | `1` | `billing.event.type`、`outcome` | 已处理的计费提供商事件，按 `billing.event.type` 和 `outcome` 区分 |
| `oneuptime.billing.metered_report.count` | 计数器 | `1` | `billing.product`、`outcome` | 发送到计费系统的用量报告，按 `billing.product` 和 `outcome` 区分 |
| `oneuptime.billing.metered_report.pass.count` | 计数器 | `1` | `event` | 每日用量报告遍历所有项目的轮次，按 `event` 区分：`started` 或 `finished` |
| `oneuptime.billing.metered_report.pass.duration` | 直方图 | `s` | — | 一个轮次所用的时间 |
| `oneuptime.billing.metered_report.pass.projects_left` | 仪表 | `1` | — | 进行中的轮次仍需报告的项目 |
| `oneuptime.marketplace.usage_report.count` | 计数器 | `1` | `marketplace.provider`、`outcome` | 发送到云市场的用量报告，按 `marketplace.provider` 和 `outcome` 区分 |

## 故障排除

:::details 什么都没有收到
检查端点和标头（或 `none`）是否都已设置；在 Docker Compose 上，还要检查每个服务的 `DISABLE_TELEMETRY_FOR_*` 开关是否为 `false`。然后重启 OneUptime。启动时，如果它无法读取某个标头，或者不发送任何内容，它会记录一条警告并说明原因。
:::

:::details 监控此 OneUptime 已开启，但什么都没有收到
能判断原因时，它在 Admin Dashboard 中的页面会说明：环境指定了自己的端点，服务会改为发送到那里；`DISABLE_TELEMETRY_INGESTION` 为 `true`，因此此服务器不接收任何遥测数据；或者项目的摄取密钥已被删除、停用或已过期，把开关关闭再开启即可创建一个新的。全局探测器会在下次与 OneUptime 签到时开始发送，不超过一分钟。
:::

:::details 指标端口没有响应
OneUptime 在启动时会记录一行日志说明原因：该设置不是端口、另一个进程占用了该端口，或者服务自身的遥测已关闭。在 Docker Compose 上，该端口不会被发布：请从 OneUptime 的 Docker 网络抓取它，探测器的端口则在其服务器的 `127.0.0.1` 上抓取。
:::

:::details 没有创建 ServiceMonitor 或 PrometheusRule
集群没有 Prometheus Operator 的 CRD，`helm install` 输出的说明也会指出这一点。请安装 Prometheus Operator（kube-prometheus-stack 会安装它），然后再次运行 `helm upgrade`。
:::

:::details Prometheus 没有抓取该 ServiceMonitor
你的 Prometheus 按标签选择 ServiceMonitor 和规则。请把它的标签写入 `metrics.serviceMonitor.labels` 和 `metrics.prometheusRule.labels`，例如 `release: kube-prometheus-stack`。
:::

:::details 在 OneUptime 项目中，计数只增不减
这些指标以累计值的形式到达。请像 [OneUptime 项目](#oneuptime-项目) 中那样，把指标时间性设为 `delta`。
:::

## 后续步骤

:::cards
- [通知投递指标](/docs/self-hosted/notification-delivery-metrics): 通知指标统计什么，以及可以基于它们设定的 SLO。
- [PromQL](/docs/telemetry/promql): 在项目中为这些指标中的任意一个绘制图表并查询。
- [指标监控](/docs/monitor/metrics-monitor): 针对其中任意一个发出警报。
- [架构](/docs/self-hosted/architecture): 它们来自哪些服务。
:::
