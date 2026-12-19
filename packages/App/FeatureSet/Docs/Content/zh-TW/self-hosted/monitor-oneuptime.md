# 監測 OneUptime

OneUptime 在執行時會記錄自己的運作狀況：它回應的請求、它排入佇列並執行的工作、它的資料庫、它的事件迴圈、它擷取的遙測資料和它傳送的通知，並附上同一批工作的追蹤和日誌。把它們傳送到 OneUptime 專案、OpenTelemetry Collector、Datadog，或 Prometheus 和 Grafana，你就能在依賴 OneUptime 的人察覺之前，看到變慢的佇列或失敗的工作。

:::cards
- [傳送到這個 OneUptime](#傳送到這個-oneuptime): Admin Dashboard 中的一個開關，附帶專案、儀表板和警示。
- [開啟它](#開啟它): 匯出器的設定，以及每個 Docker Compose 服務的開關。
- [傳送到哪裡](#傳送到哪裡): OneUptime 專案、收集器、Datadog、Prometheus。
- [起步用的警示](#起步用的警示): 七個警示，每個都附有查詢。
- [指標](#指標): 每個指標，以及它的單位和屬性。
:::

## 運作方式

```mermaid title="兩種輸出方式"
flowchart TB
    oneuptime["OneUptime 的服務：<br/>app、worker、探測器、Runner"]
    otlp["透過 HTTP 的 OTLP：<br/>追蹤、指標、日誌"]
    scrape["每個服務某個連接埠上的<br/>/metrics"]
    backend["OneUptime 專案、<br/>收集器、Datadog、<br/>Prometheus"]
    prometheus["Prometheus，<br/>然後是 Grafana"]
    oneuptime -->|"傳送"| otlp
    otlp --> backend
    oneuptime -->|"提供"| scrape
    prometheus -->|"抓取"| scrape
```

OneUptime 透過 OTLP 把它的追蹤、指標和日誌傳送到你設定的端點，也可以用 Prometheus 的格式提供相同的指標，供 Prometheus 抓取。兩者擇一或同時使用皆可：它們讀取的是相同的指標。

## 開始之前

- **盡可能傳送到另一個 OneUptime。** OneUptime Cloud 或第二個安裝，在這個安裝變慢或停機時仍會持續通知你。像 [傳送到這個 OneUptime](#傳送到這個-oneuptime) 那樣監看自己的安裝，在它停止時就不會再通知任何人，而且在它過載時，它自己的遙測資料還會加重負載。
- **傳送給自己時，請讓日誌層級保持在 INFO。** 在 DEBUG 層級下，OneUptime 擷取遙測資料時會記錄日誌，因此它傳給自己的日誌會產生更多日誌，而那些日誌又會再產生更多。Admin Dashboard 的開關會讓它傳送的日誌保持在 INFO 及以上。若你自己的端點就是這個 OneUptime，請讓 `config.env` 中的 `LOG_LEVEL` 或 Helm chart 中的 `logLevel` 保持在 `INFO` 或以上。
- **也從外部監看它。** 它自己的遙測資料會在它停止時一起停止。讓它把心跳傳送到 OneUptime Cloud（在 Docker Compose 中使用 `SELF_HEARTBEAT_URL`，在 Helm chart 中使用 `selfMonitoring.heartbeatUrl`），你就能在它停止時得知。[Docker Compose](/docs/installation/docker-compose) 和 [Kubernetes 和 Helm](/docs/installation/kubernetes) 指南在「從外部監看 OneUptime」一節中說明了做法。

## 傳送到這個 OneUptime

在自行託管的 OneUptime 上，只要一個開關，就能把它的遙測資料傳送到它自己的專案，不需要變更 `config.env` 或 Helm values，也不需要重新啟動。主要管理員開啟 **Admin Dashboard → 設定 → 伺服器 → 監測此 OneUptime**（**OneUptime 健康狀態** 底部的 **監測 OneUptime** 一行也會開啟此頁），然後開啟 **傳送 OneUptime 自身的遙測資料**。它會建立以下項目，或找回它之前建立的項目：

- 一個專案 **OneUptime (this instance)**，由開啟此功能的主要管理員擁有。
- 其中的一把伺服器 [擷取金鑰](/docs/telemetry/ingestion-keys)，OneUptime 的服務會用它來傳送資料。
- 一個儀表板 **OneUptime**：依路由區分的請求和 5xx 回應、每個佇列中等待的工作、資料庫的連線、擷取所接受和拒絕的內容、每個服務的事件迴圈和記憶體，以及已傳送和失敗的通知。
- 為 [下方的警示](#起步用的警示) 中的每一個各建立一個 [指標監測器](/docs/monitor/metrics-monitor)，但 `OneUptimeMetricsDown` 除外，因為它讀取的序列只有 Prometheus 會記錄。每個監測器都會開啟一個警示。

一分鐘內，每個 OneUptime 伺服器處理程序都會開始以服務 `api` 的名義把它的指標、追蹤和日誌傳送到那裡，而每個全域探測器也會在下一次報到時以 `probe` 的名義這麼做。頁面會在每個服務抵達時列出它，以及最後一次收到它資料的時間。專案的探測器、Runner 和 ingress 不會傳送任何東西到那裡。

開啟期間：

- **服務自己的開關會讓步。** `DISABLE_TELEMETRY_FOR_APP` 或 `DISABLE_TELEMETRY_FOR_PROBE` 為 `true`，或 Helm chart 中的 `disableTelemetryCollection` 為 `true`，都不再能讓伺服器和全域探測器的遙測資料保持關閉。
- **你自己的端點優先。** 環境中以 `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` 或 `openTelemetryExporter.endpoint` 指定端點的服務，會像以前一樣傳送到那裡，而不是傳送到這個專案。頁面會說明這一點。
- **它不會自我餵食。** 無論 `LOG_LEVEL` 怎麼設定，它傳送的日誌都只到 INFO 為止。帶入它自身遙測資料的請求既不會被追蹤，也不會以 DEBUG 層級記錄，而它傳送的所有內容都帶有資源屬性 `oneuptime.self`，值為 `true`。

關閉開關後，每個服務都會在一分鐘內停止傳送。專案、它的儀表板、它的監測器和它們的資料都會保留，再次開啟時會傳送到同一個專案。你刪除的儀表板或監測器不會重新建立。已刪除的專案會連同其所有內容重新建立，而已刪除、已關閉或已過期的金鑰會被取代。

專案位於它所監看的 OneUptime 上，因此 OneUptime 停止時，它也會跟著沉默。請像 [開始之前](#開始之前) 所說的那樣，同時持續把心跳傳送到另一個 OneUptime：頁面會顯示該心跳是否得到回應。OneUptime Cloud 沒有這樣的開關，因為有它自己的團隊在監看它。

## 開啟它

讓 OneUptime 指向一個接受透過 HTTP 傳送之 OTLP 的端點：

:::tabs
@tab Kubernetes
```yaml
openTelemetryExporter:
  endpoint: https://oneuptime.example.com/otlp
  headers: x-oneuptime-token=YOUR_INGESTION_KEY
```
每個執行 OneUptime 程式碼的 Pod 都會傳送：`app`、`worker`、探測器、`nginx`、全域 Runner 等。`disableTelemetryCollection` 為 `true` 的工作負載不會傳送任何東西；每個工作負載預設都是 `false`。
@tab Docker Compose
```bash
OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT=https://oneuptime.example.com/otlp
OPENTELEMETRY_EXPORTER_OTLP_HEADERS=x-oneuptime-token=YOUR_INGESTION_KEY
DISABLE_TELEMETRY_FOR_APP=false
DISABLE_TELEMETRY_FOR_PROBE=false
DISABLE_TELEMETRY_FOR_RUNNER=false
DISABLE_TELEMETRY_FOR_INGRESS=false
```
在 `config.env` 中設定它們，然後執行 `npm start`。每個服務都有自己的開關，而在 `config.example.env` 中每個開關都是 `true`，因此在服務的開關設為 `false` 之前，它不會傳送任何東西。
:::

| 開關 | 它涵蓋的 Docker Compose 服務 |
| --- | --- |
| `DISABLE_TELEMETRY_FOR_APP` | `app`，以及 `docker-compose.scale.yml` 加入的 `worker`、`critical-worker` 和 `telemetry-writer` |
| `DISABLE_TELEMETRY_FOR_PROBE` | `probe-1` 和 `probe-2` |
| `DISABLE_TELEMETRY_FOR_RUNNER` | `global-runner`，它執行運行手冊和程式碼修正 |
| `DISABLE_TELEMETRY_FOR_INGRESS` | `ingress`，位於 OneUptime 前方的 nginx |

OneUptime 會自行在端點後面加上 `/v1/traces`、`/v1/metrics` 和 `/v1/logs`。沒有標頭時，它不會傳送任何東西：把每個標頭寫成 `name=value`，多個標頭之間以 `;` 分隔。對於不需要標頭的收集器（例如 OpenTelemetry Collector、Datadog Agent 或 Prometheus），請把標頭設為 `none`。啟動時，如果 OneUptime 不會傳送任何東西，它會記錄一則警告並說明原因。

### 設定

| Docker Compose（`config.env`） | Helm chart | 作用 |
| --- | --- | --- |
| `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | `openTelemetryExporter.endpoint` | 透過 OTLP 和 HTTP 傳送追蹤、指標和日誌的目的地 |
| `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` | `openTelemetryExporter.headers` | 傳送時附帶的標頭，或 `none` |
| — | `openTelemetryExporter.existingSecret.name` | 保存標頭的你自己的 Secret，讓任何 Pod 規格都不需要保存它們 |
| `OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY` | `openTelemetryExporter.metricsTemporality` | OneUptime 專案使用 `delta`；Prometheus 和大多數其他後端則留空，也就是累計總數 |
| `OPENTELEMETRY_TRACES_SAMPLE_RATIO` | `openTelemetryExporter.tracesSampleRatio` | 會傳送追蹤的請求、工作和排程執行所占的比例，從 `0` 到 `1` |
| `OPENTELEMETRY_PROMETHEUS_PORT` | `metrics.prometheus.port` | Prometheus 端點的連接埠：請參閱 [Prometheus 和 Grafana](#prometheus-和-grafana) |

## 傳送到哪裡

### OneUptime 專案

把它傳送到 OneUptime Cloud 上的專案（以 `https://oneuptime.com/otlp` 作為端點），或你自己的第二個安裝上的專案。在該專案中建立一把伺服器 [擷取金鑰](/docs/telemetry/ingestion-keys)，並以 `x-oneuptime-token=YOUR_INGESTION_KEY` 傳送它。對於這個 OneUptime 上的專案，Admin Dashboard 的開關會為你建立專案和金鑰：請參閱 [傳送到這個 OneUptime](#傳送到這個-oneuptime)。

把指標時間性設為 `delta`：專案的圖表會把每個步長的資料點相加，因此只有從差量中，它們才能準確讀出一個時間範圍的計數和百分位數。服務會出現在 **遙測** 下，各自以自己的名稱列出。在 [指標瀏覽器](/docs/telemetry/metrics-explorer) 中把任何指標繪製成圖表，或用 [PromQL](/docs/telemetry/promql) 查詢它，[下方警示](#起步用的警示) 中的名稱都能照原樣使用。若要收到通知，請建立監看 PromQL 運算式的 [指標監測器](/docs/monitor/metrics-monitor)。

### OpenTelemetry Collector

收集器在連接埠 4318 上接受透過 HTTP 傳送的 OTLP，並把它轉送到其匯出器能到達的任何後端：

```yaml title="otel-collector.yaml"
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
```

把 OneUptime 的端點設為收集器（例如 `http://otel-collector:4318`），並把它的標頭設為 `none`。

### Datadog

Datadog Agent 在開啟其接收器後就會接受 OTLP。以 `DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318` 啟動 Agent，並為日誌加上 `DD_LOGS_ENABLED=true` 和 `DD_OTLP_CONFIG_LOGS_ENABLED=true`。然後把 OneUptime 的端點設為 Agent（例如 `http://datadog-agent:4318`），並把它的標頭設為 `none`。

### Prometheus 和 Grafana

Prometheus 以下列兩種方式之一讀取 OneUptime 的指標：

- **由它抓取。** 每個 OneUptime 服務都會在 `OPENTELEMETRY_PROMETHEUS_PORT` 指定的連接埠（Helm chart 中為 `metrics.prometheus`）上，於 `/metrics` 以 Prometheus 的格式提供它的指標。chart 可以加入 ServiceMonitor、下方的警示和 Grafana 儀表板。這不需要 OTLP 端點。
- **由 OneUptime 傳送。** 以 `--web.enable-otlp-receiver` 啟動 Prometheus 3，並把 OneUptime 的端點設為 `http://prometheus:9090/api/v1/otlp`、標頭設為 `none`，指標時間性留空。Prometheus 接著會把每個指標的單位加到它的名稱中，`http.server.request.duration` 會變成 `http_server_request_duration_milliseconds_bucket`，而單位為 `1` 的 Gauge 會以 `_ratio` 結尾。它的 `job` 標籤是服務的名稱。下方的警示和儀表板讀取的是抓取的名稱：若要以這種方式讀取它們，請在每個名稱中加上單位。

抓取的名稱就是指標的名稱，只是把每個 `.` 換成 `_`。計數器以 `_total` 結尾，直方圖為 `_bucket`、`_sum` 和 `_count`，而單位不在名稱中：`worker.job.count` 是 `worker_job_count_total`，`http.server.request.duration` 是 `http_server_request_duration_bucket`。每個指標的屬性就是它的標籤，同樣把 `.` 換成 `_`。`target_info` 保存服務自己的屬性，例如 `service_name`。無論指標時間性怎麼設定，計數器和直方圖都是累計總數。與 OTLP 匯出一樣，每個指標在每個服務中最多保留 5,000 個序列。

這個連接埠絕不會公開。Helm chart 透過每個工作負載各自的 ClusterIP Service `<release>-<workload>-metrics` 提供它，任何 ingress、Gateway 路由或 LoadBalancer 都不會提供它。Docker Compose 不會為它發布任何連接埠。

#### 在 Kubernetes 上

使用 kube-prometheus-stack 時，其 Prometheus 和 Grafana 會找到以其發行名稱標記的項目：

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

- `serviceMonitor` 會加入一個 ServiceMonitor `<release>-metrics`，它會抓取 `app`、`worker`、`critical-worker`、`telemetry-writer`、`ingest` 和探測器的 Pod，也就是每個已開啟且會傳送遙測資料的工作負載。它也會開啟指標連接埠。
- `prometheusRule` 會把 [下方的警示](#起步用的警示) 加入為 PrometheusRule `<release>-metrics`。
- `grafanaDashboard` 會加入一個 ConfigMap `<release>-grafana-dashboard`，標記為 `grafana_dashboard: "1"`，由 Grafana 的 sidecar 載入。`metrics.grafanaDashboard.namespace` 會把它放在 Grafana 的命名空間，而不是發行的命名空間。

每一項預設都是關閉的。只有在叢集具有 Prometheus Operator 的 CRD 時，才會建立 ServiceMonitor 和 PrometheusRule；在其他地方，`helm install` 仍會成功，而它的說明會指出略過了什麼。若改用你自己的抓取設定，請只設定 `metrics.prometheus.enabled: true`，並抓取 `<release>-<workload>-metrics` Service 的 `metrics` 連接埠。

#### 在 Docker Compose 上

在 `config.env` 中選擇連接埠，然後開啟 app 的遙測：

```bash
OPENTELEMETRY_PROMETHEUS_PORT=9464
DISABLE_TELEMETRY_FOR_APP=false
```

執行 `npm start`。這個連接埠不會發布：請在 OneUptime 的 Docker 網路上執行 Prometheus，並以服務名稱抓取服務。`docker-compose.scale.yml` 的 `worker`、`critical-worker` 和 `telemetry-writer` 會在同一個連接埠上提供它們的指標。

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

探測器共用伺服器本身的網路，因此每個探測器只在 `127.0.0.1` 上、以自己的連接埠提供其指標：請設定 `GLOBAL_PROBE_1_PROMETHEUS_PORT`（第二個探測器則設定 `GLOBAL_PROBE_2_PROMETHEUS_PORT`），並設定 `DISABLE_TELEMETRY_FOR_PROBE=false` 開啟它們的遙測。同一台伺服器上的 Prometheus 會在這些連接埠上抓取 `127.0.0.1`。

#### Grafana 儀表板

chart 的儀表板（OneUptime 儲存庫中的 `HelmChart/Public/oneuptime/files/grafana-dashboard.json`）可以匯入任何 Grafana：開啟 **Dashboards**，按一下 **New**，再按一下 **Import**，然後貼上它。它會要求選擇抓取 OneUptime 的 Prometheus 資料來源，並為請求、工作與佇列、處理程序、資料庫、遙測擷取和通知各提供一列。它的面板從以下查詢開始：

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

## 起步用的警示

大多數安裝都需要的七個警示，以及 Helm chart 的 PrometheusRule 所用的閾值。每個查詢讀取的都是抓取的名稱。chart 會在每個選擇器中放入 `namespace="oneuptime", job=~"oneuptime-.+-metrics"`，對應命名空間 `oneuptime` 中名為 `oneuptime` 的發行，讓它們只讀取該發行的 Pod。使用你自己的 Prometheus 時，請改為放入你的 OneUptime 抓取工作的選擇器，例如 `job=~"oneuptime-.+"`。

在 OneUptime 專案中，建立監看該運算式的 [指標監測器](/docs/monitor/metrics-monitor)，省略選擇器，並把它的比較移到 **何時發出警示**。

### OneUptimeCriticalJobFailing

`WorkerCritical` 佇列的某個工作在 15 分鐘內失敗或逾時 3 次以上。該佇列負責待命呼叫、上報，以及心跳、線上狀態和 SLA 檢查，因此呼叫和事件可能不會發出。它在持續 5 分鐘後觸發，等級為 critical。

```text title="PromQL"
sum by (namespace, messaging_operation_name) (
  increase(worker_job_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", messaging_destination_name="WorkerCritical", outcome=~"failure|timeout"}[15m])
) >= 3
```

該工作的錯誤位於 worker 的日誌中，在工作的名稱下；如果由 critical worker 接手該佇列，則位於它們的日誌中。

### OneUptimeCronFailing

某個排程工作在 15 分鐘內失敗 3 次以上。在探測器中，這些工作負責取得它要檢查的監測器，並回報它仍在運作。它在持續 5 分鐘後觸發。

```text title="PromQL"
sum by (namespace, job, cron_job) (
  increase(oneuptime_cron_run_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", outcome="error"}[15m])
) >= 3
```

該工作的錯誤位於執行它的服務的日誌中。

### OneUptimeQueueBacklogGrowing

某個佇列中有超過 1,000 個工作在等待，而且比 30 分鐘前更多：worker 接手它們的速度比它們進來的速度慢。它在持續 15 分鐘後觸發。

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

增加 worker，或在 worker 的追蹤中找出緩慢的工作：`worker.job.duration` 和 `worker.job.wait.duration` 會顯示它在哪個佇列中。

### OneUptimeEventLoopLagHigh

某個處理程序的事件迴圈在 10 分鐘內延遲超過 500 ms（p99）：該處理程序中的每個請求、工作和計時器都會等待同樣久。會限制 Pod 的 CPU 上限，或一個從不讓出的長時間工作，都會造成這種情況。

```text title="PromQL"
max by (namespace, job, pod) (
  process_runtime_nodejs_eventloop_lag{namespace="oneuptime", job=~"oneuptime-.+-metrics", quantile="p99"}
) > 500
```

每次讀取的延遲涵蓋自上一次讀取以來的時間。同時開啟 OTLP 匯出和 Prometheus 端點時，它們會輪流讀取，因此每一方只看到部分時間，短暫的尖峰可能只會出現在其中一方。

### OneUptimeDatabaseConnectionsWaiting

某個處理程序中的查詢等待 PostgreSQL 連線長達 10 分鐘：它的連線集區已滿。

```text title="PromQL"
max by (namespace, job, pod, db_pool_role) (
  db_client_connection_count{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="pending"}
) > 0
```

在 `db.client.operation.duration` 和追蹤中尋找緩慢的查詢，或在 PostgreSQL 允許的範圍內給連線集區更多連線。

### OneUptimeServerErrors

在 10 分鐘內，某個服務在 5 分鐘內回應的請求中有超過 5% 是 5xx 錯誤，而且它每 10 秒回應超過一個請求。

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

錯誤的原因位於服務的日誌和追蹤中。`http.route` 會指出是哪個路由回應了它們。

### OneUptimeMetricsDown

Prometheus 有 5 分鐘無法抓取某個 OneUptime Pod：它已停機、正在重新啟動，或沒有提供它的指標，而在此期間其他警示也看不到它。

```text title="PromQL"
up{namespace="oneuptime", job=~"oneuptime-.+-metrics"} == 0
```

它讀取的是 `up`，這是 Prometheus 為每次抓取記錄的，因此 OneUptime 專案沒有這樣的序列。在那裡，請讓監測器在指標停止送達時發出警示，並用心跳從外部監看 OneUptime。

## 指標

OneUptime 記錄的每個關於自身的指標，依其衡量的內容分組。名稱採用 OpenTelemetry 的名稱；抓取時，`.` 會變成 `_`，如 [Prometheus 和 Grafana](#prometheus-和-grafana) 所述。計數器只會增加：請讀取它的速率。直方圖把值計入分桶：請讀取它的百分位數。Gauge 和上下計數器是目前的值；在 Prometheus 的格式中，上下計數器是 Gauge。

每個屬性只保存少數幾種值之一，例如佇列的名稱或路由的模式，絕不會是人員或記錄。例外的是 `oneuptime.telemetry.ingest.dropped.count`（它會指出專案和捨棄過濾器）以及通知指標（它們會指出自訂管道）。每個指標也都帶有服務自己的屬性：`service.name`，在 Kubernetes 上還有它的 Pod、命名空間和節點。

指標在 OneUptime 第一次記錄它時才會出現：探測器的指標只出現在探測器中，工作的指標則在有工作執行後才出現。

This release records the tables of HTTP requests; background jobs and queues; scheduled jobs; Valkey, caches and locks; health checks, logs and faults; telemetry ingestion; probes; notifications and on-call; live updates; workflows, runbooks, the runner and AI; and sign-ins, limits, billing and integrations, but for what the note above each leaves out. It does not record the other tables yet, so their metrics, and the panels and alerts that read them, stay empty: databases. The Node.js processes table is the Node.js server's: a Rust server has no event loop or JavaScript heap to measure, so `OneUptimeEventLoopLagHigh` never fires.

### HTTP 請求

OneUptime 伺服器回應的每個請求，以及它向其他伺服器發出的每個請求。`http.route` 是路由的模式，例如 `/api/monitor/:id`；沒有任何路由接手的請求則為 `unmatched`：絕不會是位址本身。 This release records the requests a server answers, and not yet those it makes to other servers: `http.client.request.count` and `http.client.request.duration`.

| 指標 | 類型 | 單位 | 屬性 | 衡量的內容 |
| --- | --- | --- | --- | --- |
| `http.server.request.count` | 計數器 | `1` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | 已回應的請求 |
| `http.server.request.duration` | 直方圖 | `ms` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | 回應每個請求所花的時間 |
| `http.server.active_requests` | 上下計數器 | `1` | `http.request.method` | 目前正在回應的請求 |
| `http.server.request.body.size` | 直方圖 | `By` | `http.request.method`, `http.route` | 每個請求本文的大小 |
| `http.server.response.body.size` | 直方圖 | `By` | `http.request.method`, `http.route`, `status_class` | 每個回應本文的大小 |
| `http.client.request.count` | 計數器 | `1` | `http.request.method`, `http.response.status_code`, `http.response.status_class`, `http.client.target`, `http.client.library` | OneUptime 向其他伺服器發出的請求：`http.client.target` 對它自己的服務為 `internal`，對其他伺服器為 `external` |
| `http.client.request.duration` | 直方圖 | `ms` | `http.request.method`, `http.response.status_class`, `http.client.target`, `http.client.library` | 每個這類請求所花的時間 |

### 背景工作與佇列

OneUptime 在 PostgreSQL 中排入佇列並在背景執行的工作：遙測擷取、通知、待命呼叫、監測器的結果等。`messaging.destination.name` 是佇列，`messaging.operation.name` 是工作。

| 指標 | 類型 | 單位 | 屬性 | 衡量的內容 |
| --- | --- | --- | --- | --- |
| `worker.job.count` | 計數器 | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | 已執行的工作，依 `outcome` 區分：`success`、`failure`、`timeout`，或放回佇列稍後再執行的工作為 `delayed` |
| `worker.job.duration` | 直方圖 | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | 每個工作執行了多久 |
| `worker.job.active` | 上下計數器 | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | 目前正在執行的工作 |
| `worker.job.wait.duration` | 直方圖 | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | 每個工作在 worker 開始執行它之前，在佇列中等待了多久 |
| `worker.job.retry.count` | 計數器 | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | 嘗試失敗後重新開始的工作 |
| `worker.job.stalled.count` | 計數器 | `1` | `messaging.system`, `messaging.destination.name` | worker 在完成之前就停止續約其鎖定的工作 |
| `worker.error.count` | 計數器 | `1` | `messaging.system`, `messaging.destination.name` | 佇列的 worker 本身的錯誤，例如與 PostgreSQL 的連線中斷 |
| `queue.enqueue.count` | 計數器 | `1` | `messaging.system`, `messaging.destination.name`, `outcome` | 加入佇列的工作，依 `outcome` 區分：`enqueued`、`deduplicated`，或無法加入的工作為 `error`，例如佇列 Valkey 不在時被拒絕的工作 |
| `queue.size` | Gauge | `1` | `messaging.system`, `messaging.destination.name`, `state` | 目前每個佇列中的工作，依 `state` 區分：`waiting`、`active`、`delayed`、`failed` 等 |

### 排程工作

OneUptime 依排程執行的工作，例如探測器取得其監測器，或清理舊資料。`cron.job` 是工作的名稱。

| 指標 | 類型 | 單位 | 屬性 | 衡量的內容 |
| --- | --- | --- | --- | --- |
| `oneuptime.cron.run.count` | 計數器 | `1` | `cron.job`, `cron.runner`, `outcome` | 執行次數，依 `outcome` 區分：`success`、`error` 或 `skipped` |
| `oneuptime.cron.run.duration` | 直方圖 | `ms` | `cron.job`, `cron.runner`, `outcome` | 每次執行所花的時間 |
| `oneuptime.cron.skipped.count` | 計數器 | `1` | `cron.job`, `reason` | 略過的執行，例如上一次執行仍持有工作的鎖定時 |

### 資料庫

OneUptime 自己的 PostgreSQL、ClickHouse 和 Valkey。`db.system.name` 指出資料庫，`db.pool.role` 指出 PostgreSQL 連線集區：`primary` 或 `replica`。

| 指標 | 類型 | 單位 | 屬性 | 衡量的內容 |
| --- | --- | --- | --- | --- |
| `db.client.operation.count` | 計數器 | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | 已執行的查詢和命令 |
| `db.client.operation.duration` | 直方圖 | `ms` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | 每一個所花的時間 |
| `db.client.error.count` | 計數器 | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `error.type` | 失敗的查詢和連線集區操作，依 `error.type` 區分 |
| `db.client.slow_query.count` | 計數器 | `1` | `db.system.name`, `cause` | 比慢查詢閾值更慢的查詢，依 `cause` 區分：`database`，或處理程序自己的 `event_loop` |
| `db.client.lock_contention.count` | 計數器 | `1` | `db.system.name`, `db.response.status_code` | PostgreSQL 鎖定逾時（55P03）和死結（40P01） |
| `db.client.timeout.count` | 計數器 | `1` | `db.system.name`, `reason` | 逾時的查詢和連線等待 |
| `db.client.connection.count` | Gauge | `1` | `db.system.name`, `db.pool.role`, `state` | 每個連線集區的 PostgreSQL 連線，依 `state` 區分：`used`、`idle`，或等待連線的查詢為 `pending` |
| `oneuptime.db.read_replica.read.count` | 計數器 | `1` | `db.system.name`, `outcome` | 由唯讀複本提供或留在主要伺服器上的讀取，依 `outcome` 區分 |
| `oneuptime.db.queue_job_connections.running` | Gauge | `1` | — | 背景工作目前在其連線集區配額內持有的 PostgreSQL 連線 |
| `oneuptime.db.queue_job_connections.waiting` | Gauge | `1` | — | 目前正在等待其配額內 PostgreSQL 連線的背景工作 |

### Valkey、快取與鎖定

This release records the reconnections to Valkey and whether it is connected, the lookups of the cache every server shares, and the locks and permits, and not yet the in-memory caches' lookups and `oneuptime.cache.eviction.count`. `oneuptime.cache.rule_set.generation.count` stays empty: a Rust server keeps no project's rules between the incidents and alerts it creates, reading them each time, so no generation of them starts.

| 指標 | 類型 | 單位 | 屬性 | 衡量的內容 |
| --- | --- | --- | --- | --- |
| `oneuptime.redis.reconnect.count` | 計數器 | `1` | `redis.client` | 與 Valkey 的重新連線，依 `redis.client` 區分：`primary`、佇列使用的 `bullmq`、在佇列工作之外新增的工作所使用的 `bullmq-fail-fast`（佇列 Valkey 無法使用時，這些工作會被拒絕），或佇列中的工作從另一個佇列 Valkey 讀取資料時使用的 `job-data` |
| `oneuptime.redis.connected` | Gauge | `1` | `redis.client` | 用戶端連線到 Valkey 時為 `1`，未連線時為 `0` |
| `oneuptime.cache.request.count` | 計數器 | `1` | `cache.tier`, `outcome` | 快取查詢，依 `cache.tier` 和 `outcome` 區分：`hit`、`miss` 或 `error` |
| `oneuptime.cache.eviction.count` | 計數器 | `1` | `cache.tier`, `reason` | 記憶體內快取捨棄或拒絕的項目，依 `reason` 區分 |
| `oneuptime.cache.rule_set.generation.count` | 計數器 | `1` | `scope`, `cause` | 專案保存的規則變更、使每個處理程序都重新讀取它們的次數 |
| `oneuptime.semaphore.acquire.count` | 計數器 | `1` | `semaphore.kind`, `semaphore.namespace`, `outcome` | 嘗試取得透過 Valkey 共用的鎖定或許可，依 `outcome` 區分 |
| `oneuptime.semaphore.acquire.duration` | 直方圖 | `ms` | `semaphore.kind`, `semaphore.namespace`, `outcome` | 每次嘗試所花的時間 |
| `oneuptime.semaphore.lock_lost.count` | 計數器 | `1` | `semaphore.kind`, `semaphore.namespace` | 在釋放之前就失去的鎖定和許可 |

### Node.js 處理程序

每個 OneUptime 處理程序都會記錄這些。在 Prometheus 格式中，`process.runtime.nodejs.eventloop.lag` 有一個 `quantile` 標籤，而不是它自己的屬性：`mean`、`p99` 或 `max`。

| 指標 | 類型 | 單位 | 屬性 | 衡量的內容 |
| --- | --- | --- | --- | --- |
| `process.runtime.nodejs.eventloop.lag` | Gauge | `ms` | `quantile` | 自上次讀取以來，事件迴圈執行到期工作的延遲：OneUptime 變慢時第一個要看的數字 |
| `process.runtime.nodejs.eventloop.utilization` | Gauge | `1` | — | 自上次讀取以來事件迴圈忙碌的時間比例，從 0 到 1 |
| `process.runtime.nodejs.cpu.utilization` | Gauge | `1` | — | 自上次讀取以來處理程序使用的單一 CPU 核心比例；在多個核心上會超過 1 |
| `process.runtime.nodejs.memory.heap.used` | Gauge | `By` | — | 使用中的 JavaScript 堆積 |
| `process.runtime.nodejs.memory.heap.total` | Gauge | `By` | — | 已配置的 JavaScript 堆積 |
| `process.runtime.nodejs.memory.heap.limit` | Gauge | `By` | — | 處理程序最多可使用的堆積 |
| `process.runtime.nodejs.memory.heap.utilization` | Gauge | `1` | — | 使用中的堆積占該上限的比例，從 0 到 1 |
| `process.runtime.nodejs.memory.rss` | Gauge | `By` | — | 處理程序持有的所有記憶體 |
| `process.runtime.nodejs.memory.external` | Gauge | `By` | — | JavaScript 物件所持有、位於堆積之外的物件記憶體 |
| `process.runtime.nodejs.memory.array_buffers` | Gauge | `By` | — | 緩衝區的記憶體，包括 Node.js 自己的緩衝區 |
| `process.runtime.nodejs.gc.duration` | 直方圖 | `ms` | `gc.type` | 每次垃圾回收讓處理程序暫停了多久，依 `gc.type` 區分 |
| `process.runtime.nodejs.active_resources` | Gauge | `1` | — | 讓處理程序持續執行的控制代碼和請求：通訊端、計時器、檔案 |
| `process.runtime.nodejs.uptime` | Gauge | `s` | — | 處理程序已執行多久 |

### 健康檢查、日誌與錯誤

This release records the answers to the status checks and the lines OneUptime logs, and not yet the errors it met: `oneuptime.fault.count`. It sends no log lines over OTLP yet, so it records none of `otel.sdk.processor.log.processed`, `otel.sdk.processor.log.queue.size` and `otel.sdk.processor.log.queue.capacity`.

| 指標 | 類型 | 單位 | 屬性 | 衡量的內容 |
| --- | --- | --- | --- | --- |
| `status.check.success` | 計數器 | `1` | — | 對 `/status` 的回應 |
| `status.ready.success` | 計數器 | `1` | — | 對 `/status/ready` 表示已就緒的回應 |
| `status.ready.failed` | 計數器 | `1` | — | 對 `/status/ready` 表示尚未就緒的回應 |
| `status.live.success` | 計數器 | `1` | — | 對 `/status/live` 表示存活的回應 |
| `status.live.failed` | 計數器 | `1` | — | 對 `/status/live` 表示未存活的回應 |
| `status.dependency.check.count` | 計數器 | `1` | `dependency`, `outcome` | 對 `/status/database`、`/status/analytics-database` 和 `/status/global-cache` 的回應，依 `dependency` 和 `outcome` 區分 |
| `oneuptime.log.count` | 計數器 | `1` | `severity` | OneUptime 記錄的日誌行，依 `severity` 區分 |
| `oneuptime.fault.count` | 計數器 | `1` | `error.class`, `error.type` | OneUptime 遇到的錯誤，依 `error.class` 和 `error.type` 區分，包括沒有列入其「問題」清單的錯誤 |
| `otel.sdk.processor.log.processed` | 計數器 | `1` | `error.type` | 透過 OTLP 傳送的日誌行；對於遺失的日誌行，`error.type` 為 `queue_full` 或 `export_failed` |
| `otel.sdk.processor.log.queue.size` | Gauge | `1` | — | 等待傳送的日誌行 |
| `otel.sdk.processor.log.queue.capacity` | Gauge | `1` | — | 該佇列在開始捨棄新日誌行之前最多可保存的行數 |

### 遙測擷取

OneUptime 為其專案擷取的日誌、指標、追蹤等。`telemetry.signal` 是種類，例如 `logs` 或 `traces`，`telemetry.surface` 則是它的來源方式：OTLP、相容端點、上傳。 This release records the requests each route and protocol takes in, the MQTT clients connected, the records kept and dropped, the rows written to ClickHouse, the batches the write-ahead log hands on and what it holds, and the telemetry writer's work; decoded sizes are those of OTLP's own payloads, over HTTP and gRPC. Of the requests and batches refused, it counts those refused for their key, a budget or the telemetry queue, those over OTLP's size, the publishes MQTT drops, those answered while ingestion is switched off and the batches ClickHouse refuses once they were taken in. The rows waiting to be written are those still in memory: once in the write-ahead log on disk, they are counted in the bytes waiting until ClickHouse has them. A Rust server decodes each payload while it answers its request and keeps none waiting in a queue, so it records none of `oneuptime.telemetry.body_store.operation.count`, `oneuptime.telemetry.body_store.operation.duration`, `oneuptime.telemetry.body_store.bytes`, `oneuptime.telemetry.decode_budget.wait.duration`, `oneuptime.telemetry.decode_budget.inflight_bytes` and `oneuptime.telemetry.decode_budget.waiting`. It refuses a write when its buffer is full rather than holding it, so it records no `oneuptime.telemetry.fanin.capacity_waiters`, and it keeps no address or user a scrub rule hid for Security Events, so it records neither `oneuptime.security.address_vault.write.count` nor `oneuptime.security.user_vault.write.count`.

| 指標 | 類型 | 單位 | 屬性 | 衡量的內容 |
| --- | --- | --- | --- | --- |
| `telemetry.ingest.request.count` | 計數器 | `1` | `telemetry.signal`, `telemetry.surface`, `outcome`, `drop.reason` | 擷取請求，依 `outcome` 區分：`accepted`、`rejected` 或 `error` |
| `telemetry.ingest.request.duration` | 直方圖 | `ms` | `telemetry.signal`, `telemetry.surface`, `outcome` | 回應每個請求所花的時間 |
| `telemetry.ingest.request.payload.size` | 直方圖 | `By` | `telemetry.signal`, `telemetry.surface` | 每個請求本文送達時的大小，在解壓縮之前 |
| `telemetry.ingest.bytes` | 計數器 | `By` | `telemetry.signal`, `telemetry.surface` | 收到的位元組，在解壓縮之前 |
| `telemetry.ingest.decoded.bytes` | 計數器 | `By` | `telemetry.signal` | 解壓縮並解碼後讀取的位元組 |
| `telemetry.ingest.decoded.size` | 直方圖 | `By` | `telemetry.signal` | 每個承載在解壓縮並解碼後的大小 |
| `telemetry.ingest.records` | 計數器 | `1` | `telemetry.signal` | 擷取的記錄：日誌行、span、指標資料點等 |
| `telemetry.ingest.persisted.rows` | 計數器 | `1` | `db.collection.name` | 寫入 ClickHouse 的資料列，依資料表 `db.collection.name` 區分 |
| `telemetry.ingest.persisted.bytes` | 計數器 | `By` | `db.collection.name` | 寫入 ClickHouse 的位元組 |
| `telemetry.ingest.rejected.count` | 計數器 | `1` | `telemetry.signal`, `telemetry.surface`, `reason` | 在儲存之前被拒絕、卸載或捨棄的請求和批次，依 `reason` 區分 |
| `oneuptime.telemetry.ingest.dropped.count` | 計數器 | `1` | `telemetry.signal`, `oneuptime.drop_filter.action`, `oneuptime.project.id`, `oneuptime.drop_filter.id` | 專案的捨棄過濾器丟棄的記錄，依專案和過濾器區分：每個會捨棄記錄的過濾器各一個序列 |
| `oneuptime.telemetry.mqtt.active_connections` | 上下計數器 | `1` | — | 目前連線中的 MQTT 用戶端 |
| `oneuptime.telemetry.fanin.flush.count` | 計數器 | `1` | `db.collection.name`, `outcome` | 寫入 ClickHouse 或交給 telemetry writer 的批次，依 `outcome` 區分 |
| `oneuptime.telemetry.fanin.flush.duration` | 直方圖 | `ms` | `db.collection.name`, `outcome` | 每個批次寫入所花的時間 |
| `oneuptime.telemetry.fanin.batch.rows` | 直方圖 | `1` | `db.collection.name` | 每個批次中的資料列 |
| `oneuptime.telemetry.fanin.batch.bytes` | 直方圖 | `By` | `db.collection.name` | 每個批次的大小 |
| `oneuptime.telemetry.fanin.retry.count` | 計數器 | `1` | `db.collection.name`, `oneuptime.fanin.held` | 在暫時性失敗後重新寫入的批次 |
| `oneuptime.telemetry.fanin.too_many_partitions.rows` | 計數器 | `1` | `db.collection.name` | ClickHouse 因落在太多分割區而拒絕、再逐筆重新寫入的資料列 |
| `oneuptime.telemetry.fanin.buffered_rows` | Gauge | `1` | `db.collection.name` | 目前等待寫入的資料列 |
| `oneuptime.telemetry.fanin.pending_bytes` | Gauge | `By` | — | 目前等待中或正在寫入的位元組 |
| `oneuptime.telemetry.fanin.active_inserts` | Gauge | `1` | — | 目前正在寫入的批次 |
| `oneuptime.telemetry.fanin.capacity_waiters` | Gauge | `1` | — | 目前正在等待緩衝區空間的寫入 |
| `oneuptime.telemetry.writer.request.count` | 計數器 | `1` | `db.collection.name`, `outcome` | telemetry writer 接收的批次，依 `outcome` 區分 |
| `oneuptime.telemetry.writer.request.duration` | 直方圖 | `ms` | `db.collection.name`, `outcome` | 它處理每個批次所花的時間 |
| `oneuptime.telemetry.writer.shed.count` | 計數器 | `1` | — | telemetry writer 因已滿而以 429 拒絕的批次 |
| `oneuptime.telemetry.writer.forward.bytes` | 計數器 | `By` | `db.collection.name`, `encoding` | 其他 Pod 傳送給 telemetry writer 的位元組，依 `encoding` 區分：`raw` 或 `gzip` |
| `oneuptime.telemetry.writer.forward.splits.count` | 計數器 | `1` | `db.collection.name` | 對 telemetry writer 而言太大、因而一分為二的批次 |
| `oneuptime.telemetry.writer.inflight` | Gauge | `1` | — | telemetry writer 目前正在寫入的批次 |
| `oneuptime.telemetry.writer.inflight_bytes` | Gauge | `By` | — | 它目前正在寫入的位元組 |
| `oneuptime.telemetry.body_store.operation.count` | 計數器 | `1` | `operation`, `outcome` | 承載在佇列中等待期間被儲存、讀取和刪除的次數，依 `operation` 和 `outcome` 區分 |
| `oneuptime.telemetry.body_store.operation.duration` | 直方圖 | `ms` | `operation` | 每一次所花的時間 |
| `oneuptime.telemetry.body_store.bytes` | 計數器 | `By` | `operation` | 儲存和讀取的位元組，依 `operation` 區分 |
| `oneuptime.telemetry.decode_budget.wait.duration` | 直方圖 | `ms` | — | 工作等待記憶體以解碼其承載所花的時間 |
| `oneuptime.telemetry.decode_budget.inflight_bytes` | Gauge | `By` | — | 正在解碼的承載目前持有的記憶體 |
| `oneuptime.telemetry.decode_budget.waiting` | Gauge | `1` | — | 目前正在等待該記憶體的工作 |
| `oneuptime.security.address_vault.write.count` | 計數器 | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.address_vault.outcome` | 被清理規則隱藏、但為安全事件保留的位址，依結果區分 |
| `oneuptime.security.user_vault.write.count` | 計數器 | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.user_vault.outcome` | 被清理規則隱藏、但為安全事件保留的使用者，依結果區分 |

### 探測器

這些由探測器記錄，但 `probe.scheduling.*`、`probe.dispatch.lag` 和 `probe.monitor_test.wait` 指標除外，它們由把工作交給探測器的 `app` 伺服器記錄。

| 指標 | 類型 | 單位 | 屬性 | 衡量的內容 |
| --- | --- | --- | --- | --- |
| `probe.monitor.check.count` | 計數器 | `1` | `monitor.type`, `outcome` | 執行的監測器檢查，依 `monitor.type` 和 `outcome` 區分 |
| `probe.monitor.check.duration` | 直方圖 | `ms` | `monitor.type`, `outcome` | 每次檢查所花的時間 |
| `probe.monitor.check.overlap.count` | 計數器 | `1` | `monitor.type`, `outcome` | 在其檢查仍在執行時又被分派出去的監測器，依 `outcome` 區分：`deferred` 或 `superseded` |
| `probe.network_device.poll.count` | 計數器 | `1` | `poll_mode`, `outcome` | 網路裝置輪詢，依 `poll_mode`（`ping` 或 `snmp`）和 `outcome` 區分 |
| `probe.network_device.poll.duration` | 直方圖 | `ms` | `poll_mode`, `outcome` | 每次輪詢所花的時間 |
| `probe.network_device.poll.slots.in_use` | Gauge | `1` | — | 目前正在執行的網路裝置輪詢 |
| `probe.network_device.poll.slots.capacity` | Gauge | `1` | — | 最多可同時執行的數量（`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`） |
| `probe.network_device.poll.slots.waiting` | Gauge | `1` | — | 目前正在等待名額的輪詢 |
| `probe.certificate_revocation.cache.lookup.count` | 計數器 | `1` | `cache`, `result` | 憑證撤銷快取的查詢，依 `cache`（`ocsp` 或 `crl`）和 `result` 區分 |
| `probe.certificate_revocation.crl_cache.size` | Gauge | `1` | — | 目前保存的憑證撤銷清單 |
| `probe.certificate_revocation.crl_cache.bytes` | Gauge | `By` | — | 它們占用的記憶體，上限為 `PROBE_CRL_CACHE_MAX_MB` |
| `probe.ingest.batch.count` | 計數器 | `1` | `outcome` | 傳送到 OneUptime 的檢查結果批次，依 `outcome` 區分 |
| `probe.ingest.batch.duration` | 直方圖 | `ms` | `outcome` | 每個批次傳送所花的時間 |
| `probe.ingest.batch.size` | 直方圖 | `1` | `outcome` | 每個批次中的檢查結果 |
| `probe.ingest.batch.bytes` | 計數器 | `By` | `outcome` | 傳送的位元組 |
| `probe.ingest.dropped.count` | 計數器 | `1` | `reason` | 被拒絕或從未送達的檢查結果，依 `reason` 區分 |
| `probe.ingest.queue.size` | Gauge | `1` | — | 目前等待傳送的檢查結果 |
| `probe.ingest.queue.bytes` | Gauge | `By` | — | 目前等待中的位元組 |
| `probe.network_device.ingest.batch.count` | 計數器 | `1` | `outcome` | 傳送到 OneUptime 的輪詢結果批次，依 `outcome` 區分 |
| `probe.network_device.ingest.batch.duration` | 直方圖 | `ms` | `outcome` | 每個批次傳送所花的時間 |
| `probe.network_device.ingest.batch.size` | 直方圖 | `1` | `outcome` | 每個批次中的輪詢結果 |
| `probe.network_device.ingest.batch.bytes` | 計數器 | `By` | `outcome` | 傳送的位元組 |
| `probe.network_device.ingest.dropped.count` | 計數器 | `1` | `reason` | 被拒絕或從未送達的輪詢結果，依 `reason` 區分 |
| `probe.network_device.ingest.queue.size` | Gauge | `1` | — | 目前等待傳送的輪詢結果 |
| `probe.network_device.ingest.queue.bytes` | Gauge | `By` | — | 目前等待中的位元組 |
| `probe.synthetic.slots.running` | Gauge | `1` | — | 目前正在執行的合成監測器檢查 |
| `probe.synthetic.slots.waiting` | Gauge | `1` | — | 目前正在等待名額的合成監測器檢查 |
| `probe.synthetic.rejected.count` | 計數器 | `1` | `reason` | 因佇列已滿而被拒絕的合成監測器檢查 |
| `probe.traceroute.skipped.count` | 計數器 | `1` | — | 檢查失敗後因已有太多正在執行而略過的路由追蹤 |
| `probe.scheduling.waiting` | Gauge | `1` | `lane` | 目前在這台 `app` 伺服器上等待名額的探測器工作請求，依 `lane` 區分：`work` 或 `monitor-tests` |
| `probe.scheduling.running` | Gauge | `1` | `lane` | 目前在這台 `app` 伺服器上執行中的探測器工作請求 |
| `probe.scheduling.slot_wait` | 直方圖 | `ms` | `lane` | 每個探測器請求等待名額的時間 |
| `probe.scheduling.refused.count` | 計數器 | `1` | `lane`, `reason` | 以忙碌回應的探測器請求，依 `reason` 區分：`queue-full` 或 `waited-too-long` |
| `probe.scheduling.reconnect.count` | 計數器 | `1` | `lane` | 因為請求正在等待此 `app` 伺服器上的空位，而要求探測器重新連線的回應，讓它接下來的請求能到達有空位的伺服器，依 `lane` 區分 |
| `probe.dispatch.lag` | 直方圖 | `ms` | — | 每個監測器在到期後多久才交給其探測器：延遲一整個間隔以上就是略過了一次檢查 |
| `probe.monitor_test.wait` | 直方圖 | `ms` | — | 每次「測試監測器」執行等待探測器的時間 |

### 通知與待命

每個 `notification.*` 指標計算的內容，以及其屬性的值，請參閱 [通知傳遞指標](/docs/self-hosted/notification-delivery-metrics)。

This release records the incidents, alerts and episodes that call for notifications, the notifications handed to providers and how the providers said they ended, the on-call policies that could not start and the maintenance events that could not move on time, the on-call shift reminders and calendar feeds, and not yet how long after their trigger or the time they were due they went out: `notification.time_to_send` and `notification.send.lag`. `oneuptime.create_chain.unfinished_at_shutdown.count` stays empty: before a Rust server answers a create, it has run the record's rules, written its on-call policies' runs and queued the job that opens its channels, which runs even if that server stops, so nothing a create sets off is lost when a server stops. A post into a Slack, Microsoft Teams, Mattermost or Matrix channel is counted but not timed, and an on-call page sent to a custom channel does not say which channel it went to.

| 指標 | 類型 | 單位 | 屬性 | 衡量的內容 |
| --- | --- | --- | --- | --- |
| `notification.trigger.count` | 計數器 | `1` | `notification.trigger.type`, `notification.trigger.source`, `monitor.type` | 建立後會通知人員的事件、警示和片段 |
| `notification.send.count` | 計數器 | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | 交給提供者的通知，依 `outcome` 區分：`success`、`failure` 或 `not_sent` |
| `notification.send.duration` | 直方圖 | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | 提供者接收每則通知所花的時間 |
| `notification.time_to_send` | 直方圖 | `ms` | `notification.channel`, `notification.page.start`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | 待命呼叫在觸發後多久送達其提供者 |
| `notification.send.lag` | 直方圖 | `ms` | `notification.channel`, `notification.schedule`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | 稍後傳送的通知在到期後多久送達其提供者 |
| `notification.delivery.count` | 計數器 | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | 提供者接受的通知最終結果如何，依提供者的回報 |
| `notification.delivery.duration` | 直方圖 | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | 每則通知在提供者接受後多久結束 |
| `oneuptime.on_call.policy_start.failure.count` | 計數器 | `1` | `on_call.page.role`, `notification.trigger.type` | 新的事件、警示或片段要呼叫、卻無法啟動的待命策略，因此沒有任何人被呼叫 |
| `oneuptime.create_chain.unfinished_at_shutdown.count` | 計數器 | `1` | `notification.trigger.type` | 伺服器停止時，其規則、呼叫和管道仍在執行中的事件、警示和片段 |
| `oneuptime.scheduled_maintenance.state_change.failure.count` | 計數器 | `1` | `scheduled_maintenance.state_change` | 無法準時開始或結束的維護事件；每一個都會再試一次 |
| `oncall_shift_reminders` | 計數器 | `1` | `oneuptime.oncall_shift_reminder.outcome` | 待命輪班提醒和變更通知，依結果區分 |
| `oncall_calendar_render_duration_ms` | 直方圖 | `ms` | `oneuptime.oncall_calendar.feed_kind` | 建立待命行事曆訂閱所花的時間 |
| `oncall_calendar_render_events` | 直方圖 | `1` | `oneuptime.oncall_calendar.feed_kind` | 每個建立的行事曆訂閱中的事件 |

### 即時更新

人們開啟的頁面會透過即時更新追蹤它們顯示的記錄。

This release records the pages connected and what they follow, the requests to follow records, the connections by transport, the changes queued, told and dropped, and how long a write waited to learn who could read its records before it. `oneuptime.realtime.cluster.rpc.duration` and `oneuptime.realtime.cluster.rpc.timeout.count` stay empty: a Rust server does not look for the pages listening on the other servers. It sends each change to them all, and each tells its own pages; before a write that may take a record away from someone, it asks them all who among their own pages could read it.

| 指標 | 類型 | 單位 | 屬性 | 衡量的內容 |
| --- | --- | --- | --- | --- |
| `oneuptime.realtime.connections.active` | Gauge | `1` | — | 目前連線中的瀏覽器 |
| `oneuptime.realtime.rooms.active` | Gauge | `1` | — | 它們目前追蹤的記錄種類 |
| `oneuptime.realtime.pending_events` | Gauge | `1` | — | 目前等待傳送的變更 |
| `oneuptime.realtime.join.count` | 計數器 | `1` | `oneuptime.realtime.outcome` | 追蹤記錄的請求，依結果區分 |
| `oneuptime.realtime.connection.count` | 計數器 | `1` | `oneuptime.realtime.transport` | 即時更新連線，依開啟時使用的傳輸方式區分（`websocket`、`polling`），以及從長輪詢改用 WebSocket 的連線（`upgraded`） |
| `oneuptime.realtime.event.count` | 計數器 | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | 已排入佇列、已傳送或已捨棄的變更，依資料表、變更種類和結果區分 |
| `oneuptime.realtime.cluster.rpc.duration` | 直方圖 | `ms` | `oneuptime.realtime.outcome` | 伺服器之間互相得知誰在追蹤某項變更所花的時間 |
| `oneuptime.realtime.cluster.rpc.timeout.count` | 計數器 | `1` | — | 其中逾時的次數 |
| `oneuptime.realtime.before_write.decision.duration` | 直方圖 | `ms` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | 變更等待得知誰可以讀取它所觸及之記錄的時間 |
| `oneuptime.realtime.before_write.decision.skipped.count` | 計數器 | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type` | 不需要檢查任何人讀取權限的變更 |

### 工作流程、運行手冊、Runner 與 AI

This release records the workflow runs and components, the runbook runs and steps, the calls to AI models and the tools OneUptime AI and its MCP server ran, and not yet the jobs a runner ran, which a runner records itself: `oneuptime.runner.job.count`, `oneuptime.runner.job.duration` and `oneuptime.runner.job.active`.

| 指標 | 類型 | 單位 | 屬性 | 衡量的內容 |
| --- | --- | --- | --- | --- |
| `oneuptime.workflow.run.count` | 計數器 | `1` | `outcome`, `mode` | 工作流程執行次數，依 `outcome` 和 `mode` 區分 |
| `oneuptime.workflow.run.duration` | 直方圖 | `ms` | `outcome`, `mode` | 每次執行所花的時間 |
| `oneuptime.workflow.component.count` | 計數器 | `1` | `workflow.component.id`, `outcome` | 執行的工作流程元件，依 `workflow.component.id` 和 `outcome` 區分 |
| `oneuptime.workflow.component.duration` | 直方圖 | `ms` | `workflow.component.id`, `outcome` | 每一個所花的時間 |
| `oneuptime.runbook.execution.count` | 計數器 | `1` | `outcome` | 運行手冊執行次數，依 `outcome` 區分 |
| `oneuptime.runbook.execution.duration` | 直方圖 | `ms` | `outcome` | 每一次所花的時間 |
| `oneuptime.runbook.step.count` | 計數器 | `1` | `runbook.step.type`, `outcome` | 執行的運行手冊步驟，依 `runbook.step.type` 和 `outcome` 區分 |
| `oneuptime.runbook.step.duration` | 直方圖 | `ms` | `runbook.step.type`, `outcome` | 每個步驟所花的時間 |
| `oneuptime.runner.job.count` | 計數器 | `1` | `job.kind`, `job.subtype`, `outcome` | Runner 執行的工作，依 `job.kind`（`runbook` 或 `code_fix`）和 `outcome` 區分 |
| `oneuptime.runner.job.duration` | 直方圖 | `ms` | `job.kind`, `job.subtype`, `outcome` | 每個工作所花的時間 |
| `oneuptime.runner.job.active` | 上下計數器 | `1` | `job.kind` | 目前在 Runner 上執行的工作 |
| `gen_ai.client.operation.count` | 計數器 | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | 對 AI 模型的呼叫，依提供者、模型和 `outcome` 區分 |
| `gen_ai.client.operation.duration` | 直方圖 | `ms` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | 每次呼叫所花的時間 |
| `gen_ai.client.token.usage` | 計數器 | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.token.type` | 使用的 token，依提供者、模型和 `gen_ai.token.type` 區分 |
| `oneuptime.ai.tool.call.count` | 計數器 | `1` | `ai.tool.name`, `outcome` | OneUptime AI 執行的工具，依 `ai.tool.name` 和 `outcome` 區分 |
| `oneuptime.ai.tool.call.duration` | 直方圖 | `ms` | `ai.tool.name`, `outcome` | 每一次所花的時間 |
| `oneuptime.mcp.tool.call.count` | 計數器 | `1` | `mcp.tool.name`, `outcome` | OneUptime 的 MCP 伺服器回應的工具呼叫，依 `mcp.tool.name` 和 `outcome` 區分 |
| `oneuptime.mcp.tool.call.duration` | 直方圖 | `ms` | `mcp.tool.name`, `outcome` | 每一次所花的時間 |

### 登入、限制、計費與整合

This release records the sign-in attempts, the requests the rate limits refused and the integrations a minute's run left due for a read, and not yet `oneuptime.license.sync.count`, `oneuptime.billing.webhook.count`, `oneuptime.billing.metered_report.count`, `oneuptime.billing.metered_report.pass.count`, `oneuptime.billing.metered_report.pass.duration`, `oneuptime.billing.metered_report.pass.projects_left` and `oneuptime.marketplace.usage_report.count`.

| 指標 | 類型 | 單位 | 屬性 | 衡量的內容 |
| --- | --- | --- | --- | --- |
| `oneuptime.auth.attempt.count` | 計數器 | `1` | `auth.method`, `outcome` | 登入嘗試，依 `auth.method` 和 `outcome` 區分 |
| `oneuptime.rate_limit.rejected.count` | 計數器 | `1` | `rate_limit.scope`, `rate_limit.granularity` | 被速率限制拒絕的請求，依 `rate_limit.scope` 區分 |
| `oneuptime.rate_limit.unavailable.count` | 計數器 | `1` | — | 因 Valkey 沒有回應而無法執行的速率限制檢查 |
| `oneuptime.connection_read.due_unclaimed` | 直方圖 | `1` | `connection.kind`, `reason` | 到期應進行排程讀取、但一分鐘的執行留給下一次處理的整合，依 `connection.kind` 和 `reason` 區分 |
| `oneuptime.license.sync.count` | 計數器 | `1` | `outcome` | Enterprise 授權檢查，依 `outcome` 區分 |
| `oneuptime.billing.webhook.count` | 計數器 | `1` | `billing.event.type`, `outcome` | 已處理的計費提供者事件，依 `billing.event.type` 和 `outcome` 區分 |
| `oneuptime.billing.metered_report.count` | 計數器 | `1` | `billing.product`, `outcome` | 傳送到計費的用量報告，依 `billing.product` 和 `outcome` 區分 |
| `oneuptime.billing.metered_report.pass.count` | 計數器 | `1` | `event` | 每日用量報告對所有專案的處理輪次，依 `event` 區分：`started` 或 `finished` |
| `oneuptime.billing.metered_report.pass.duration` | 直方圖 | `s` | — | 一輪處理所花的時間 |
| `oneuptime.billing.metered_report.pass.projects_left` | Gauge | `1` | — | 進行中的這一輪還要回報的專案 |
| `oneuptime.marketplace.usage_report.count` | 計數器 | `1` | `marketplace.provider`, `outcome` | 傳送到雲端市集的用量報告，依 `marketplace.provider` 和 `outcome` 區分 |

## 疑難排解

:::details 沒有任何資料送達
確認端點和標頭（或 `none`）都已設定，並在 Docker Compose 上確認每個服務的 `DISABLE_TELEMETRY_FOR_*` 開關都是 `false`。然後重新啟動 OneUptime。啟動時，如果它無法讀取某個標頭，或不會傳送任何東西，它會記錄一則警告並說明原因。
:::

:::details 監測此 OneUptime 已開啟，卻沒有任何資料送達
當它能判斷時，它在 Admin Dashboard 中的頁面會說明原因：環境指定了它自己的端點，服務會改為傳送到那裡；`DISABLE_TELEMETRY_INGESTION` 為 `true`，因此這台伺服器不擷取任何遙測資料；或專案的擷取金鑰已被刪除、關閉或已過期，而關閉再開啟開關就會建立一把新的金鑰。全域探測器會在下一次向 OneUptime 報到時（一分鐘內）開始傳送。
:::

:::details 指標連接埠沒有回應
OneUptime 啟動時會記錄一行說明原因：設定值不是連接埠、另一個處理程序占用了該連接埠，或服務自己的遙測已關閉。在 Docker Compose 上，連接埠不會發布：請從 OneUptime 的 Docker 網路抓取它，而探測器的連接埠則在其伺服器的 `127.0.0.1` 上。
:::

:::details 沒有建立 ServiceMonitor 或 PrometheusRule
叢集沒有 Prometheus Operator 的 CRD，而 `helm install` 印出的說明會指出這一點。請安裝 Prometheus Operator（kube-prometheus-stack 會安裝它），然後再次執行 `helm upgrade`。
:::

:::details Prometheus 沒有抓取 ServiceMonitor
你的 Prometheus 依標籤挑選 ServiceMonitor 和規則。請把它的標籤放進 `metrics.serviceMonitor.labels` 和 `metrics.prometheusRule.labels`，例如 `release: kube-prometheus-stack`。
:::

:::details 在 OneUptime 專案中，計數只會不斷增加
指標以累計總數的形式送達。請把指標時間性設為 `delta`，如 [OneUptime 專案](#oneuptime-專案) 所述。
:::

## 後續步驟

:::cards
- [通知傳遞指標](/docs/self-hosted/notification-delivery-metrics): 通知指標計算的內容，以及可以為它們設定的 SLO。
- [PromQL](/docs/telemetry/promql): 在專案中把這些指標繪製成圖表並查詢。
- [指標監控](/docs/monitor/metrics-monitor): 針對其中任何一個發出警示。
- [架構](/docs/self-hosted/architecture): 它們來自哪些服務。
:::
