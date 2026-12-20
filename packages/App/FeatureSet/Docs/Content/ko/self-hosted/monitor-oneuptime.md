# OneUptime 모니터링

OneUptime은 실행되는 동안 자신의 상태를 기록합니다. 응답하는 요청, 큐에 넣고 실행하는 작업, 데이터베이스, 이벤트 루프, 받아들이는 텔레메트리, 보내는 알림, 그리고 같은 일의 트레이스와 로그입니다. 이것들을 OneUptime 프로젝트, OpenTelemetry Collector, Datadog, 또는 Prometheus와 Grafana로 보내면 OneUptime에 의지하는 사람들보다 먼저 느려진 큐나 실패하는 작업을 볼 수 있습니다.

:::cards
- [이 OneUptime으로 보내기](#이-oneuptime으로-보내기): Admin Dashboard의 스위치 하나로 프로젝트, 대시보드, 경고까지.
- [켜기](#켜기): 내보내기 설정과 Docker Compose 서비스별 스위치.
- [보낼 곳](#보낼-곳): OneUptime 프로젝트, 수집기, Datadog, Prometheus.
- [시작용 경고](#시작용-경고): 각각 쿼리가 딸린 일곱 가지 경고.
- [메트릭](#메트릭): 모든 메트릭과 그 단위, 속성.
:::

## 작동 방식

```mermaid title="나가는 두 가지 길"
flowchart TB
    oneuptime["OneUptime의 서비스:<br/>app, worker, 프로브, Runner"]
    otlp["HTTP를 통한 OTLP:<br/>트레이스, 메트릭, 로그"]
    scrape["각 서비스 포트의<br/>/metrics"]
    backend["OneUptime 프로젝트,<br/>수집기, Datadog,<br/>Prometheus"]
    prometheus["Prometheus,<br/>그다음 Grafana"]
    oneuptime -->|"보냄"| otlp
    otlp --> backend
    oneuptime -->|"제공"| scrape
    prometheus -->|"스크레이프"| scrape
```

OneUptime은 트레이스, 메트릭, 로그를 OTLP로 설정한 엔드포인트에 보내며, 같은 메트릭을 Prometheus 형식으로 제공해 Prometheus가 스크레이프하게 할 수도 있습니다. 둘 중 하나만 쓰든 둘 다 쓰든 같은 메트릭을 읽습니다.

## 시작하기 전에

- **가능하면 다른 OneUptime으로 보내세요.** OneUptime Cloud나 두 번째 설치는 이 설치가 느리거나 멈춰 있는 동안에도 계속 알려 줍니다. [이 OneUptime으로 보내기](#이-oneuptime으로-보내기)가 설정하는 것처럼 자기 자신을 지켜보는 설치는 멈추면 아무에게도 알리지 못하고, 과부하 상태일 때는 자체 텔레메트리가 부하를 더합니다.
- **자기 자신에게 보낼 때는 로그 수준을 INFO로 두세요.** DEBUG에서는 OneUptime이 텔레메트리를 받아들이면서 로그를 남기므로, 자신에게 보낸 로그가 더 많은 로그를 만들고 그 로그가 또 더 많은 로그를 만듭니다. Admin Dashboard의 스위치는 보내는 로그를 INFO 이상으로 유지합니다. 직접 지정한 엔드포인트가 이 OneUptime이라면 `config.env`의 `LOG_LEVEL`이나 Helm 차트의 `logLevel`을 `INFO` 이상으로 두세요.
- **바깥에서도 지켜보세요.** OneUptime이 멈추면 자체 텔레메트리도 멈춥니다. Docker Compose에서는 `SELF_HEARTBEAT_URL`로, Helm 차트에서는 `selfMonitoring.heartbeatUrl`로 OneUptime Cloud에 하트비트를 보내게 하면 멈췄을 때 알 수 있습니다. 방법은 [Docker Compose](/docs/installation/docker-compose)와 [Kubernetes 및 Helm](/docs/installation/kubernetes) 가이드의 OneUptime 바깥에서 지켜보기 섹션에 나와 있습니다.

## 이 OneUptime으로 보내기

자체 호스팅 OneUptime에서는 스위치 하나로 텔레메트리를 자체 프로젝트로 보냅니다. `config.env`나 Helm 값을 바꿀 필요도, 다시 시작할 필요도 없습니다. 마스터 관리자가 **Admin Dashboard → 설정 → 서버 → 이 OneUptime 모니터링**을 열고(**OneUptime 상태** 하단의 **OneUptime 모니터링** 줄에서도 열립니다) **OneUptime 자체 텔레메트리 보내기**를 켭니다. 그러면 다음을 만들거나, 전에 만든 것을 다시 찾습니다:

- 프로젝트 **OneUptime (this instance)**: 스위치를 켠 마스터 관리자가 소유합니다.
- 그 프로젝트의 서버 [수집 키](/docs/telemetry/ingestion-keys): OneUptime의 서비스가 이 키로 보냅니다.
- 대시보드 **OneUptime**: 경로별 요청과 5xx 응답, 큐마다 기다리는 작업, 데이터베이스 연결, 수집이 받아들이고 거부한 것, 서비스별 이벤트 루프와 메모리, 보낸 알림과 실패한 알림.
- [메트릭 모니터](/docs/monitor/metrics-monitor): [아래 경고](#시작용-경고)마다 하나씩 만들되, Prometheus만 기록하는 시리즈를 읽는 `OneUptimeMetricsDown`은 빠집니다. 각 모니터는 경고를 엽니다.

1분 안에 모든 OneUptime 서버 프로세스가 `api` 서비스로서 메트릭, 트레이스, 로그를 그곳으로 보내기 시작하고, 각 글로벌 프로브도 다음 체크인 때 `probe`로서 보내기 시작합니다. 페이지는 서비스가 도착하는 대로 마지막으로 소식이 온 시각과 함께 나열합니다. 프로젝트의 프로브, Runner, 인그레스는 그곳으로 아무것도 보내지 않습니다.

켜져 있는 동안에는:

- **서비스 자체의 스위치는 물러납니다.** `DISABLE_TELEMETRY_FOR_APP`이나 `DISABLE_TELEMETRY_FOR_PROBE`가 `true`이거나 Helm 차트의 `disableTelemetryCollection`이 `true`여도, 더 이상 서버와 글로벌 프로브의 텔레메트리를 끄지 못합니다.
- **직접 지정한 엔드포인트가 우선합니다.** 환경에서 `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT`나 `openTelemetryExporter.endpoint`로 엔드포인트를 지정한 서비스는 전처럼 그곳으로 보내고, 이 프로젝트로는 보내지 않습니다. 페이지에도 그렇게 나옵니다.
- **자기 텔레메트리로 불어나지 않습니다.** `LOG_LEVEL`이 무엇이든 보내는 로그는 INFO에서 멈춥니다. 자체 텔레메트리를 들여오는 요청은 트레이스되지 않고 DEBUG 로그도 남기지 않으며, 보내는 모든 것에는 `true`로 설정된 리소스 속성 `oneuptime.self`가 붙습니다.

스위치를 끄면 모든 서비스가 1분 안에 보내기를 멈춥니다. 프로젝트와 대시보드, 모니터, 그 데이터는 남으며, 다시 켜면 같은 프로젝트로 보냅니다. 지운 대시보드나 모니터는 다시 만들어지지 않습니다. 지워진 프로젝트는 그 안의 모든 것과 함께 다시 만들어지고, 지워졌거나 꺼졌거나 만료된 키는 새 키로 바뀝니다.

프로젝트는 자신이 지켜보는 OneUptime 위에 있으므로, OneUptime이 멈추면 조용해집니다. [시작하기 전에](#시작하기-전에)에 나온 대로 다른 OneUptime으로도 하트비트를 계속 보내세요. 그 하트비트가 응답을 받는지는 페이지에 나옵니다. OneUptime Cloud는 자체 팀이 지켜보므로 이런 스위치가 없습니다.

## 켜기

HTTP를 통한 OTLP를 받는 엔드포인트를 OneUptime에 지정하세요:

:::tabs
@tab Kubernetes
```yaml
openTelemetryExporter:
  endpoint: https://oneuptime.example.com/otlp
  headers: x-oneuptime-token=YOUR_INGESTION_KEY
```
OneUptime의 코드를 실행하는 모든 파드가 보냅니다. `app`, `worker`, 프로브, `nginx`, 글로벌 Runner 등입니다. `disableTelemetryCollection`이 `true`인 워크로드는 아무것도 보내지 않으며, 기본값은 모두 `false`입니다.
@tab Docker Compose
```bash
OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT=https://oneuptime.example.com/otlp
OPENTELEMETRY_EXPORTER_OTLP_HEADERS=x-oneuptime-token=YOUR_INGESTION_KEY
DISABLE_TELEMETRY_FOR_APP=false
DISABLE_TELEMETRY_FOR_PROBE=false
DISABLE_TELEMETRY_FOR_RUNNER=false
DISABLE_TELEMETRY_FOR_INGRESS=false
```
`config.env`에 설정한 다음 `npm start`를 실행하세요. 서비스마다 자체 스위치가 있고 `config.example.env`에서는 모두 `true`이므로, 스위치가 `false`가 될 때까지 서비스는 아무것도 보내지 않습니다.
:::

| 스위치 | 적용되는 Docker Compose 서비스 |
| --- | --- |
| `DISABLE_TELEMETRY_FOR_APP` | `app`, 그리고 `docker-compose.scale.yml`이 더하는 `worker`, `critical-worker`, `telemetry-writer` |
| `DISABLE_TELEMETRY_FOR_PROBE` | `probe-1`과 `probe-2` |
| `DISABLE_TELEMETRY_FOR_RUNNER` | 런북과 코드 수정을 실행하는 `global-runner` |
| `DISABLE_TELEMETRY_FOR_INGRESS` | OneUptime 앞단의 nginx인 `ingress` |

OneUptime은 엔드포인트에 `/v1/traces`, `/v1/metrics`, `/v1/logs`를 직접 붙입니다. 헤더가 없으면 아무것도 보내지 않습니다. 각 헤더는 `name=value`로 쓰고, 여러 개는 `;`로 구분하세요. OpenTelemetry Collector, Datadog Agent, Prometheus처럼 헤더를 요구하지 않는 수집기라면 헤더를 `none`으로 설정하세요. OneUptime은 시작할 때 아무것도 보내지 않으면 경고를 로그에 남기고 이유를 알려 줍니다.

### 설정

| Docker Compose (`config.env`) | Helm 차트 | 하는 일 |
| --- | --- | --- |
| `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | `openTelemetryExporter.endpoint` | OTLP와 HTTP로 트레이스, 메트릭, 로그를 보낼 곳 |
| `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` | `openTelemetryExporter.headers` | 함께 보낼 헤더, 또는 `none` |
| — | `openTelemetryExporter.existingSecret.name` | 헤더를 담은 직접 만든 Secret. 그러면 어떤 파드 사양에도 헤더가 들어가지 않습니다 |
| `OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY` | `openTelemetryExporter.metricsTemporality` | OneUptime 프로젝트에는 `delta`. Prometheus와 대부분의 다른 백엔드에는 비워 두어 누적 합계로 |
| `OPENTELEMETRY_TRACES_SAMPLE_RATIO` | `openTelemetryExporter.tracesSampleRatio` | 트레이스를 보낼 요청, 작업, 예약 실행의 비율. `0`부터 `1`까지 |
| `OPENTELEMETRY_PROMETHEUS_PORT` | `metrics.prometheus.port` | Prometheus 엔드포인트의 포트. [Prometheus와 Grafana](#prometheus와-grafana)를 참고하세요 |

## 보낼 곳

### OneUptime 프로젝트

`https://oneuptime.com/otlp`를 엔드포인트로 하는 OneUptime Cloud의 프로젝트나, 직접 운영하는 두 번째 설치의 프로젝트로 보내세요. 그 프로젝트에 서버 [수집 키](/docs/telemetry/ingestion-keys)를 만들고 `x-oneuptime-token=YOUR_INGESTION_KEY`로 보내세요. 이 OneUptime의 프로젝트라면 Admin Dashboard의 스위치가 프로젝트와 키를 만들어 줍니다. [이 OneUptime으로 보내기](#이-oneuptime으로-보내기)를 참고하세요.

메트릭 시간성(temporality)을 `delta`로 설정하세요. 프로젝트의 차트는 각 구간의 포인트를 더하므로, 시간 범위의 개수와 백분위수를 정확히 읽으려면 델타가 필요합니다. 서비스는 **텔레메트리** 아래에 각자의 이름으로 나타납니다. 어떤 메트릭이든 [메트릭 탐색기](/docs/telemetry/metrics-explorer)에서 차트로 그리거나 [PromQL](/docs/telemetry/promql)로 쿼리하세요. PromQL에서는 [아래 경고](#시작용-경고)의 이름이 그대로 통합니다. 통보를 받으려면 PromQL 식을 지켜보는 [메트릭 모니터](/docs/monitor/metrics-monitor)를 만드세요.

### OpenTelemetry Collector

수집기는 포트 4318에서 HTTP를 통한 OTLP를 받아, 익스포터가 닿는 어떤 백엔드로든 전달합니다:

```yaml title="otel-collector.yaml"
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
```

OneUptime의 엔드포인트는 `http://otel-collector:4318` 같은 수집기 주소로, 헤더는 `none`으로 설정하세요.

### Datadog

Datadog Agent는 리시버를 켜면 OTLP를 받습니다. `DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318`을 지정하고, 로그도 받으려면 `DD_LOGS_ENABLED=true`와 `DD_OTLP_CONFIG_LOGS_ENABLED=true`도 지정해 Agent를 시작하세요. 그런 다음 OneUptime의 엔드포인트는 `http://datadog-agent:4318` 같은 Agent 주소로, 헤더는 `none`으로 설정하세요.

### Prometheus와 Grafana

Prometheus는 두 가지 방법 중 하나로 OneUptime의 메트릭을 읽습니다:

- **Prometheus가 스크레이프합니다.** 각 OneUptime 서비스는 `OPENTELEMETRY_PROMETHEUS_PORT`(Helm 차트에서는 `metrics.prometheus`)가 지정한 포트의 `/metrics`에서 Prometheus 형식으로 메트릭을 제공합니다. 차트는 ServiceMonitor, 아래 경고, Grafana 대시보드를 더할 수 있습니다. 이 방법에는 OTLP 엔드포인트가 필요 없습니다.
- **OneUptime이 보냅니다.** `--web.enable-otlp-receiver`로 Prometheus 3을 시작하고, OneUptime의 엔드포인트는 `http://prometheus:9090/api/v1/otlp`로, 헤더는 `none`으로 설정하고, 메트릭 시간성은 비워 두세요. 그러면 Prometheus가 각 메트릭의 이름에 단위를 붙이므로 `http.server.request.duration`은 `http_server_request_duration_milliseconds_bucket`이 되고, 단위가 `1`인 게이지는 `_ratio`로 끝납니다. `job` 레이블은 서비스의 이름입니다. 아래 경고와 대시보드는 스크레이프된 이름을 읽으므로, 이 방법으로 읽으려면 각 이름에 단위를 붙이세요.

스크레이프된 이름은 메트릭 이름의 모든 `.`을 `_`로 바꾼 것입니다. 카운터는 `_total`로 끝나고, 히스토그램은 `_bucket`, `_sum`, `_count`이며, 단위는 이름에 들어가지 않습니다. `worker.job.count`는 `worker_job_count_total`이 되고, `http.server.request.duration`은 `http_server_request_duration_bucket`이 됩니다. 각 메트릭의 속성은 레이블이 되며, 여기서도 `.`은 `_`가 됩니다. `target_info`에는 `service_name` 같은 서비스 자체의 속성이 들어 있습니다. 메트릭 시간성이 무엇이든 카운터와 히스토그램은 누적 합계입니다. 각 메트릭은 OTLP 내보내기와 마찬가지로 서비스마다 최대 5,000개의 시리즈를 유지합니다.

이 포트는 결코 공개되지 않습니다. Helm 차트는 워크로드마다 따로 둔 ClusterIP Service인 `<release>-<workload>-metrics`로 이 포트를 제공하며, 어떤 인그레스, Gateway 라우트, LoadBalancer도 이를 노출하지 않습니다. Docker Compose는 이 포트를 게시하지 않습니다.

#### Kubernetes에서

kube-prometheus-stack에서는 Prometheus와 Grafana가 그 릴리스 이름으로 레이블이 붙은 것을 찾습니다:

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

- `serviceMonitor`는 ServiceMonitor `<release>-metrics`를 더합니다. 켜져 있고 텔레메트리를 보내는 각 워크로드, 곧 `app`, `worker`, `critical-worker`, `telemetry-writer`, `ingest`, 프로브 파드를 스크레이프합니다. 메트릭 포트도 켭니다.
- `prometheusRule`은 [아래 경고](#시작용-경고)를 PrometheusRule `<release>-metrics`로 더합니다.
- `grafanaDashboard`는 Grafana의 사이드카가 불러오는 ConfigMap `<release>-grafana-dashboard`를 `grafana_dashboard: "1"` 레이블과 함께 더합니다. `metrics.grafanaDashboard.namespace`를 지정하면 릴리스의 네임스페이스 대신 Grafana의 네임스페이스에 둡니다.

각각 기본값은 꺼짐입니다. ServiceMonitor와 PrometheusRule은 클러스터에 Prometheus Operator의 CRD가 있을 때만 만들어집니다. 그렇지 않은 곳에서도 `helm install`은 성공하며, 그 노트에 무엇이 빠졌는지 나옵니다. 대신 직접 만든 스크레이프 구성을 쓰려면 `metrics.prometheus.enabled: true`만 설정하고, `<release>-<workload>-metrics` Service의 `metrics` 포트를 스크레이프하세요.

#### Docker Compose에서

`config.env`에서 포트를 정한 다음 앱의 텔레메트리를 켜세요:

```bash
OPENTELEMETRY_PROMETHEUS_PORT=9464
DISABLE_TELEMETRY_FOR_APP=false
```

`npm start`를 실행하세요. 포트는 게시되지 않으므로 Prometheus를 OneUptime의 Docker 네트워크에서 실행하고 서비스 이름으로 스크레이프하세요. `docker-compose.scale.yml`의 `worker`, `critical-worker`, `telemetry-writer`도 같은 포트에서 메트릭을 제공합니다.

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

프로브는 서버 자체의 네트워크를 함께 쓰므로, 각 프로브는 자체 포트로 `127.0.0.1`에서만 메트릭을 제공합니다. `GLOBAL_PROBE_1_PROMETHEUS_PORT`를, 두 번째 프로브가 있으면 `GLOBAL_PROBE_2_PROMETHEUS_PORT`도 설정하고, `DISABLE_TELEMETRY_FOR_PROBE=false`로 켜세요. 같은 서버의 Prometheus가 그 포트들로 `127.0.0.1`을 스크레이프합니다.

#### Grafana 대시보드

OneUptime 저장소의 `HelmChart/Public/oneuptime/files/grafana-dashboard.json`에 있는 차트의 대시보드는 어떤 Grafana로든 가져올 수 있습니다. **Dashboards**를 열고 **New**, **Import**를 차례로 클릭한 뒤 붙여 넣으세요. OneUptime을 스크레이프하는 Prometheus 데이터 소스를 묻고, 요청, 작업과 큐, 프로세스, 데이터베이스, 텔레메트리 수집, 알림마다 행이 하나씩 있습니다. 패널은 다음 쿼리에서 시작합니다:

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

## 시작용 경고

대부분의 설치에 필요한 일곱 가지 경고이며, 임계값은 Helm 차트의 PrometheusRule이 쓰는 값입니다. 각 쿼리는 스크레이프된 이름을 읽습니다. 차트는 각 선택기에 `namespace="oneuptime", job=~"oneuptime-.+-metrics"`를 넣는데, 이것은 네임스페이스 `oneuptime`에 있는 `oneuptime`이라는 릴리스의 경우로, 그 릴리스의 파드만 읽게 합니다. 직접 운영하는 Prometheus라면 그 자리에 `job=~"oneuptime-.+"`처럼 OneUptime 스크레이프 작업의 선택기를 넣으세요.

OneUptime 프로젝트에서는 선택기를 뺀 식을 지켜보는 [메트릭 모니터](/docs/monitor/metrics-monitor)를 만들고, 비교 부분은 **알릴 조건**으로 옮기세요.

### OneUptimeCriticalJobFailing

`WorkerCritical` 큐의 작업이 15분 동안 3번 이상 실패하거나 시간 초과되었습니다. 이 큐는 온콜 호출, 에스컬레이션, 그리고 하트비트, 온라인 상태, SLA 검사를 실행하므로 호출과 인시던트가 나가지 않을 수 있습니다. 5분이 지나면 심각도 critical로 발생합니다.

```text title="PromQL"
sum by (namespace, messaging_operation_name) (
  increase(worker_job_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", messaging_destination_name="WorkerCritical", outcome=~"failure|timeout"}[15m])
) >= 3
```

작업의 오류는 worker의 로그에 작업 이름으로 남거나, critical worker가 그 큐를 맡는 곳에서는 critical worker의 로그에 남습니다.

### OneUptimeCronFailing

예약 작업이 15분 동안 3번 이상 실패했습니다. 프로브에서는 이런 작업이 검사할 모니터를 가져오고 프로브가 살아 있다고 보고합니다. 5분이 지나면 발생합니다.

```text title="PromQL"
sum by (namespace, job, cron_job) (
  increase(oneuptime_cron_run_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", outcome="error"}[15m])
) >= 3
```

작업의 오류는 그 작업을 실행하는 서비스의 로그에 있습니다.

### OneUptimeQueueBacklogGrowing

큐에서 1,000개가 넘는 작업이 기다리고 있고, 30분 전보다도 많습니다. 워커가 작업이 들어오는 속도보다 느리게 가져가고 있습니다. 15분이 지나면 발생합니다.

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

워커를 늘리거나, worker의 트레이스에서 느린 작업을 찾으세요. `worker.job.duration`과 `worker.job.wait.duration`에서 그 작업이 어느 큐에 있는지 알 수 있습니다.

### OneUptimeEventLoopLagHigh

프로세스의 이벤트 루프가 10분 동안 500 ms 넘게 늦었습니다(p99). 그 프로세스의 모든 요청, 작업, 타이머가 그만큼 기다립니다. 파드를 스로틀링하는 CPU 제한이나, 실행을 양보하지 않는 긴 작업 하나가 원인입니다.

```text title="PromQL"
max by (namespace, job, pod) (
  process_runtime_nodejs_eventloop_lag{namespace="oneuptime", job=~"oneuptime-.+-metrics", quantile="p99"}
) > 500
```

지연의 각 측정값은 직전 측정 이후의 시간을 다룹니다. OTLP 내보내기와 Prometheus 엔드포인트를 둘 다 켜면 번갈아 측정하므로 각각 시간의 일부만 보며, 짧은 급증은 둘 중 하나에만 나타날 수 있습니다.

### OneUptimeDatabaseConnectionsWaiting

프로세스의 쿼리가 10분 동안 PostgreSQL 연결을 기다렸습니다. 연결 풀이 가득 찼습니다.

```text title="PromQL"
max by (namespace, job, pod, db_pool_role) (
  db_client_connection_count{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="pending"}
) > 0
```

`db.client.operation.duration`과 트레이스에서 느린 쿼리를 찾거나, PostgreSQL이 허용하는 범위 안에서 풀에 연결을 더 주세요.

### OneUptimeServerErrors

서비스가 10초에 한 건이 넘는 요청에 응답하는 동안, 5분 동안 응답한 요청 가운데 5%를 넘게 5xx 오류가 차지한 상태가 10분 동안 이어졌습니다.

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

오류의 원인은 서비스의 로그와 트레이스에 있습니다. `http.route`로 어느 경로가 오류로 응답하는지 알 수 있습니다.

### OneUptimeMetricsDown

Prometheus가 5분 동안 OneUptime 파드를 스크레이프하지 못했습니다. 파드가 내려갔거나, 다시 시작 중이거나, 메트릭을 제공하지 않고 있으며, 그동안 다른 경고도 그 파드를 볼 수 없습니다.

```text title="PromQL"
up{namespace="oneuptime", job=~"oneuptime-.+-metrics"} == 0
```

이 경고는 Prometheus가 스크레이프마다 기록하는 `up`을 읽으므로, OneUptime 프로젝트에는 이런 시리즈가 없습니다. 프로젝트에서는 메트릭이 더 이상 도착하지 않을 때 경고하는 모니터를 두고, 하트비트로 바깥에서 OneUptime을 지켜보세요.

## 메트릭

OneUptime이 자신에 대해 기록하는 모든 메트릭을 측정 대상별로 정리했습니다. 이름은 OpenTelemetry의 이름이며, 스크레이프하면 [Prometheus와 Grafana](#prometheus와-grafana)에서처럼 `.`이 `_`가 됩니다. 카운터는 늘어나기만 하므로 증가율을 읽으세요. 히스토그램은 값을 버킷으로 세므로 백분위수를 읽으세요. 게이지와 업다운 카운터는 지금 시점의 값입니다. Prometheus 형식에서 업다운 카운터는 게이지입니다.

각 속성은 큐 이름이나 경로 패턴처럼 몇 가지 값 중 하나만 가지며, 사람이나 레코드를 담는 일은 없습니다. 예외는 프로젝트와 드롭 필터를 담는 `oneuptime.telemetry.ingest.dropped.count`, 그리고 사용자 지정 채널을 담는 알림 메트릭입니다. 모든 메트릭에는 서비스 자체의 속성도 붙습니다. `service.name`, 그리고 Kubernetes에서는 파드, 네임스페이스, 노드입니다.

메트릭은 OneUptime이 처음 기록할 때 나타납니다. 프로브의 메트릭은 프로브에만 나타나고, 작업의 메트릭은 작업이 실행된 뒤에 나타납니다.

This release records the tables of HTTP requests; background jobs and queues; scheduled jobs; Valkey, caches and locks; health checks, logs and faults; telemetry ingestion; probes; notifications and on-call; live updates; workflows, runbooks, the runner and AI; and sign-ins, limits, billing and integrations, but for what the note above each leaves out. It does not record the other tables yet, so their metrics, and the panels and alerts that read them, stay empty: databases. The Node.js processes table is the Node.js server's: a Rust server has no event loop or JavaScript heap to measure, so `OneUptimeEventLoopLagHigh` never fires.

### HTTP 요청

OneUptime 서버가 응답하는 모든 요청과, 다른 서버로 보내는 모든 요청입니다. `http.route`는 `/api/monitor/:id` 같은 경로 패턴이거나, 어떤 경로에도 맞지 않은 요청이면 `unmatched`이며, 주소 자체는 결코 담지 않습니다. This release records the requests a server answers, and not yet those it makes to other servers: `http.client.request.count` and `http.client.request.duration`.

| 메트릭 | 유형 | 단위 | 속성 | 측정하는 것 |
| --- | --- | --- | --- | --- |
| `http.server.request.count` | 카운터 | `1` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | 응답한 요청 |
| `http.server.request.duration` | 히스토그램 | `ms` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | 각 요청에 응답하기까지 걸린 시간 |
| `http.server.active_requests` | 업다운 카운터 | `1` | `http.request.method` | 지금 응답 중인 요청 |
| `http.server.request.body.size` | 히스토그램 | `By` | `http.request.method`, `http.route` | 각 요청 본문의 크기 |
| `http.server.response.body.size` | 히스토그램 | `By` | `http.request.method`, `http.route`, `status_class` | 각 응답 본문의 크기 |
| `http.client.request.count` | 카운터 | `1` | `http.request.method`, `http.response.status_code`, `http.response.status_class`, `http.client.target`, `http.client.library` | OneUptime이 다른 서버로 보낸 요청. `http.client.target`은 자체 서비스면 `internal`, 나머지는 `external` |
| `http.client.request.duration` | 히스토그램 | `ms` | `http.request.method`, `http.response.status_class`, `http.client.target`, `http.client.library` | 그 요청 각각에 걸린 시간 |

### 백그라운드 작업과 큐

OneUptime이 PostgreSQL의 큐에 넣고 백그라운드에서 실행하는 작업입니다. 텔레메트리 수집, 알림, 온콜 호출, 모니터 결과 등입니다. `messaging.destination.name`은 큐이고, `messaging.operation.name`은 작업입니다.

| 메트릭 | 유형 | 단위 | 속성 | 측정하는 것 |
| --- | --- | --- | --- | --- |
| `worker.job.count` | 카운터 | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | 실행된 작업, `outcome`별: `success`, `failure`, `timeout`, 또는 나중에 실행하려고 큐에 되돌린 작업이면 `delayed` |
| `worker.job.duration` | 히스토그램 | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | 각 작업이 실행된 시간 |
| `worker.job.active` | 업다운 카운터 | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | 지금 실행 중인 작업 |
| `worker.job.wait.duration` | 히스토그램 | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | 워커가 시작하기 전까지 각 작업이 큐에서 기다린 시간 |
| `worker.job.retry.count` | 카운터 | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | 시도가 실패한 뒤 다시 시작된 작업 |
| `worker.job.stalled.count` | 카운터 | `1` | `messaging.system`, `messaging.destination.name` | 끝나기 전에 워커가 잠금 갱신을 멈춘 작업 |
| `worker.error.count` | 카운터 | `1` | `messaging.system`, `messaging.destination.name` | PostgreSQL 연결이 끊기는 것처럼 큐의 워커 자체에서 난 오류 |
| `queue.enqueue.count` | 카운터 | `1` | `messaging.system`, `messaging.destination.name`, `outcome` | 큐에 추가된 작업, `outcome`별: `enqueued`, `deduplicated`, 또는 큐 Valkey가 응답하지 않는 동안 거부된 경우처럼 추가할 수 없었던 작업이면 `error` |
| `queue.size` | 게이지 | `1` | `messaging.system`, `messaging.destination.name`, `state` | 지금 각 큐에 있는 작업, `state`별: `waiting`, `active`, `delayed`, `failed` 등 |

### 예약 작업

프로브가 모니터를 가져오는 일이나 오래된 데이터 정리처럼 OneUptime이 일정에 따라 실행하는 작업입니다. `cron.job`은 작업의 이름입니다.

| 메트릭 | 유형 | 단위 | 속성 | 측정하는 것 |
| --- | --- | --- | --- | --- |
| `oneuptime.cron.run.count` | 카운터 | `1` | `cron.job`, `cron.runner`, `outcome` | 실행, `outcome`별: `success`, `error` 또는 `skipped` |
| `oneuptime.cron.run.duration` | 히스토그램 | `ms` | `cron.job`, `cron.runner`, `outcome` | 각 실행에 걸린 시간 |
| `oneuptime.cron.skipped.count` | 카운터 | `1` | `cron.job`, `reason` | 이전 실행이 아직 작업의 잠금을 쥐고 있을 때처럼 건너뛴 실행 |

### 데이터베이스

OneUptime 자체의 PostgreSQL, ClickHouse, Valkey입니다. `db.system.name`은 데이터베이스를, `db.pool.role`은 PostgreSQL 풀(`primary` 또는 `replica`)을 나타냅니다.

| 메트릭 | 유형 | 단위 | 속성 | 측정하는 것 |
| --- | --- | --- | --- | --- |
| `db.client.operation.count` | 카운터 | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | 실행된 쿼리와 명령 |
| `db.client.operation.duration` | 히스토그램 | `ms` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | 각각에 걸린 시간 |
| `db.client.error.count` | 카운터 | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `error.type` | 실패한 쿼리와 풀 작업, `error.type`별 |
| `db.client.slow_query.count` | 카운터 | `1` | `db.system.name`, `cause` | 느린 쿼리 임계값보다 느린 쿼리, `cause`별: `database`, 또는 프로세스 자체의 `event_loop` |
| `db.client.lock_contention.count` | 카운터 | `1` | `db.system.name`, `db.response.status_code` | PostgreSQL 잠금 시간 초과(55P03)와 교착 상태(40P01) |
| `db.client.timeout.count` | 카운터 | `1` | `db.system.name`, `reason` | 시간 초과된 쿼리와 연결 대기 |
| `db.client.connection.count` | 게이지 | `1` | `db.system.name`, `db.pool.role`, `state` | 풀별 PostgreSQL 연결, `state`별: `used`, `idle`, 또는 연결을 기다리는 쿼리면 `pending` |
| `oneuptime.db.read_replica.read.count` | 카운터 | `1` | `db.system.name`, `outcome` | 읽기 복제본이 처리했거나 기본 서버에 남은 읽기, `outcome`별 |
| `oneuptime.db.queue_job_connections.running` | 게이지 | `1` | — | 백그라운드 작업이 풀의 자기 몫 안에서 지금 쥐고 있는 PostgreSQL 연결 |
| `oneuptime.db.queue_job_connections.waiting` | 게이지 | `1` | — | 자기 몫의 PostgreSQL 연결을 지금 기다리는 백그라운드 작업 |

### Valkey, 캐시, 잠금

This release records the reconnections to Valkey and whether it is connected, the lookups of the cache every server shares, and the locks and permits, and not yet the in-memory caches' lookups and `oneuptime.cache.eviction.count`. `oneuptime.cache.rule_set.generation.count` stays empty: a Rust server keeps no project's rules between the incidents and alerts it creates, reading them each time, so no generation of them starts.

| 메트릭 | 유형 | 단위 | 속성 | 측정하는 것 |
| --- | --- | --- | --- | --- |
| `oneuptime.redis.reconnect.count` | 카운터 | `1` | `redis.client` | Valkey 재연결, `redis.client`별: `primary`, 큐의 연결이면 `bullmq`, 큐 작업 밖에서 추가되는 작업(큐 Valkey가 응답하지 않는 동안 거부됨)이면 `bullmq-fail-fast`, 큐에 넣은 작업이 별도의 큐 Valkey에서 읽는 데이터면 `job-data` |
| `oneuptime.redis.connected` | 게이지 | `1` | `redis.client` | 클라이언트가 Valkey에 연결되어 있는 동안 `1`, 아닌 동안 `0` |
| `oneuptime.cache.request.count` | 카운터 | `1` | `cache.tier`, `outcome` | 캐시 조회, `cache.tier`와 `outcome`별: `hit`, `miss` 또는 `error` |
| `oneuptime.cache.eviction.count` | 카운터 | `1` | `cache.tier`, `reason` | 메모리 내 캐시가 버리거나 거부한 항목, `reason`별 |
| `oneuptime.cache.rule_set.generation.count` | 카운터 | `1` | `scope`, `cause` | 프로젝트에 보관된 규칙이 바뀌어 모든 프로세스가 다시 읽은 횟수 |
| `oneuptime.semaphore.acquire.count` | 카운터 | `1` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Valkey로 공유되는 잠금이나 허가를 얻으려는 시도, `outcome`별 |
| `oneuptime.semaphore.acquire.duration` | 히스토그램 | `ms` | `semaphore.kind`, `semaphore.namespace`, `outcome` | 각 시도에 걸린 시간 |
| `oneuptime.semaphore.lock_lost.count` | 카운터 | `1` | `semaphore.kind`, `semaphore.namespace` | 해제되기 전에 잃은 잠금과 허가 |

### Node.js 프로세스

모든 OneUptime 프로세스가 이것들을 기록합니다. Prometheus 형식에서 `process.runtime.nodejs.eventloop.lag`는 자체 속성 대신 `quantile` 레이블을 가지며, 값은 `mean`, `p99` 또는 `max`입니다.

| 메트릭 | 유형 | 단위 | 속성 | 측정하는 것 |
| --- | --- | --- | --- | --- |
| `process.runtime.nodejs.eventloop.lag` | 게이지 | `ms` | `quantile` | 마지막 측정 이후 이벤트 루프가 예정된 일을 얼마나 늦게 실행했는지. OneUptime이 느릴 때 가장 먼저 볼 숫자 |
| `process.runtime.nodejs.eventloop.utilization` | 게이지 | `1` | — | 마지막 측정 이후 이벤트 루프가 바빴던 시간의 비율, 0부터 1까지 |
| `process.runtime.nodejs.cpu.utilization` | 게이지 | `1` | — | 마지막 측정 이후 프로세스가 쓴 CPU 코어 하나 대비 비율. 여러 코어를 쓰면 1을 넘음 |
| `process.runtime.nodejs.memory.heap.used` | 게이지 | `By` | — | 사용 중인 JavaScript 힙 |
| `process.runtime.nodejs.memory.heap.total` | 게이지 | `By` | — | 할당된 JavaScript 힙 |
| `process.runtime.nodejs.memory.heap.limit` | 게이지 | `By` | — | 프로세스가 쓸 수 있는 최대 힙 |
| `process.runtime.nodejs.memory.heap.utilization` | 게이지 | `1` | — | 그 한도 대비 사용 중인 힙의 비율, 0부터 1까지 |
| `process.runtime.nodejs.memory.rss` | 게이지 | `By` | — | 프로세스가 차지한 전체 메모리 |
| `process.runtime.nodejs.memory.external` | 게이지 | `By` | — | JavaScript 개체가 쥐고 있는, 힙 밖 개체의 메모리 |
| `process.runtime.nodejs.memory.array_buffers` | 게이지 | `By` | — | Node.js 자체의 것을 포함한 버퍼의 메모리 |
| `process.runtime.nodejs.gc.duration` | 히스토그램 | `ms` | `gc.type` | 가비지 컬렉션마다 프로세스가 멈춘 시간, `gc.type`별 |
| `process.runtime.nodejs.active_resources` | 게이지 | `1` | — | 프로세스를 계속 실행되게 하는 핸들과 요청: 소켓, 타이머, 파일 |
| `process.runtime.nodejs.uptime` | 게이지 | `s` | — | 프로세스가 실행된 시간 |

### 상태 검사, 로그, 오류

This release records the answers to the status checks and the lines OneUptime logs, and not yet the errors it met: `oneuptime.fault.count`. It sends no log lines over OTLP yet, so it records none of `otel.sdk.processor.log.processed`, `otel.sdk.processor.log.queue.size` and `otel.sdk.processor.log.queue.capacity`.

| 메트릭 | 유형 | 단위 | 속성 | 측정하는 것 |
| --- | --- | --- | --- | --- |
| `status.check.success` | 카운터 | `1` | — | `/status`에 대한 응답 |
| `status.ready.success` | 카운터 | `1` | — | 준비됨이라고 한 `/status/ready` 응답 |
| `status.ready.failed` | 카운터 | `1` | — | 준비되지 않음이라고 한 `/status/ready` 응답 |
| `status.live.success` | 카운터 | `1` | — | 살아 있음이라고 한 `/status/live` 응답 |
| `status.live.failed` | 카운터 | `1` | — | 살아 있지 않음이라고 한 `/status/live` 응답 |
| `status.dependency.check.count` | 카운터 | `1` | `dependency`, `outcome` | `/status/database`, `/status/analytics-database`, `/status/global-cache`에 대한 응답, `dependency`와 `outcome`별 |
| `oneuptime.log.count` | 카운터 | `1` | `severity` | OneUptime이 남긴 로그 줄, `severity`별 |
| `oneuptime.fault.count` | 카운터 | `1` | `error.class`, `error.type` | OneUptime이 만난 오류, `error.class`와 `error.type`별. 이슈 목록에서 빠진 것도 포함 |
| `otel.sdk.processor.log.processed` | 카운터 | `1` | `error.type` | OTLP로 보낸 로그 줄. 잃은 줄은 `error.type`이 `queue_full` 또는 `export_failed` |
| `otel.sdk.processor.log.queue.size` | 게이지 | `1` | — | 보내기를 기다리는 로그 줄 |
| `otel.sdk.processor.log.queue.capacity` | 게이지 | `1` | — | 그 큐가 새 줄을 버리기 전까지 담을 수 있는 최대 줄 수 |

### 텔레메트리 수집

OneUptime이 프로젝트를 위해 받아들이는 로그, 메트릭, 트레이스 등입니다. `telemetry.signal`은 `logs`나 `traces` 같은 종류이고, `telemetry.surface`는 들어온 경로입니다. OTLP, 호환 엔드포인트, 업로드 같은 것입니다. This release records the requests each route and protocol takes in, the MQTT clients connected, the records kept and dropped, the rows written to ClickHouse, the batches the write-ahead log hands on and what it holds, and the telemetry writer's work; decoded sizes are those of OTLP's own payloads, over HTTP and gRPC. Of the requests and batches refused, it counts those refused for their key, a budget or the telemetry queue, those over OTLP's size, the publishes MQTT drops, those answered while ingestion is switched off and the batches ClickHouse refuses once they were taken in. The rows waiting to be written are those still in memory: once in the write-ahead log on disk, they are counted in the bytes waiting until ClickHouse has them. A Rust server decodes each payload while it answers its request and keeps none waiting in a queue, so it records none of `oneuptime.telemetry.body_store.operation.count`, `oneuptime.telemetry.body_store.operation.duration`, `oneuptime.telemetry.body_store.bytes`, `oneuptime.telemetry.decode_budget.wait.duration`, `oneuptime.telemetry.decode_budget.inflight_bytes` and `oneuptime.telemetry.decode_budget.waiting`. It refuses a write when its buffer is full rather than holding it, so it records no `oneuptime.telemetry.fanin.capacity_waiters`, and it keeps no address or user a scrub rule hid for Security Events, so it records neither `oneuptime.security.address_vault.write.count` nor `oneuptime.security.user_vault.write.count`.

| 메트릭 | 유형 | 단위 | 속성 | 측정하는 것 |
| --- | --- | --- | --- | --- |
| `telemetry.ingest.request.count` | 카운터 | `1` | `telemetry.signal`, `telemetry.surface`, `outcome`, `drop.reason` | 수집 요청, `outcome`별: `accepted`, `rejected` 또는 `error` |
| `telemetry.ingest.request.duration` | 히스토그램 | `ms` | `telemetry.signal`, `telemetry.surface`, `outcome` | 각 요청에 응답하기까지 걸린 시간 |
| `telemetry.ingest.request.payload.size` | 히스토그램 | `By` | `telemetry.signal`, `telemetry.surface` | 압축을 풀기 전, 들어온 그대로의 각 요청 본문 크기 |
| `telemetry.ingest.bytes` | 카운터 | `By` | `telemetry.signal`, `telemetry.surface` | 압축을 풀기 전에 받은 바이트 |
| `telemetry.ingest.decoded.bytes` | 카운터 | `By` | `telemetry.signal` | 압축을 풀고 디코딩한 뒤 읽은 바이트 |
| `telemetry.ingest.decoded.size` | 히스토그램 | `By` | `telemetry.signal` | 압축을 풀고 디코딩한 뒤 각 페이로드의 크기 |
| `telemetry.ingest.records` | 카운터 | `1` | `telemetry.signal` | 받아들인 레코드: 로그 줄, 스팬, 메트릭 포인트 등 |
| `telemetry.ingest.persisted.rows` | 카운터 | `1` | `db.collection.name` | ClickHouse에 쓴 행, 테이블인 `db.collection.name`별 |
| `telemetry.ingest.persisted.bytes` | 카운터 | `By` | `db.collection.name` | ClickHouse에 쓴 바이트 |
| `telemetry.ingest.rejected.count` | 카운터 | `1` | `telemetry.signal`, `telemetry.surface`, `reason` | 저장되기 전에 거부되었거나, 부하 때문에 떨궈졌거나, 버려진 요청과 배치, `reason`별 |
| `oneuptime.telemetry.ingest.dropped.count` | 카운터 | `1` | `telemetry.signal`, `oneuptime.drop_filter.action`, `oneuptime.project.id`, `oneuptime.drop_filter.id` | 프로젝트의 드롭 필터가 버린 레코드, 프로젝트와 필터별. 버리는 필터마다 시리즈 하나 |
| `oneuptime.telemetry.mqtt.active_connections` | 업다운 카운터 | `1` | — | 지금 연결된 MQTT 클라이언트 |
| `oneuptime.telemetry.fanin.flush.count` | 카운터 | `1` | `db.collection.name`, `outcome` | ClickHouse에 쓰거나 telemetry writer에 넘긴 배치, `outcome`별 |
| `oneuptime.telemetry.fanin.flush.duration` | 히스토그램 | `ms` | `db.collection.name`, `outcome` | 각 배치를 쓰는 데 걸린 시간 |
| `oneuptime.telemetry.fanin.batch.rows` | 히스토그램 | `1` | `db.collection.name` | 각 배치의 행 수 |
| `oneuptime.telemetry.fanin.batch.bytes` | 히스토그램 | `By` | `db.collection.name` | 각 배치의 크기 |
| `oneuptime.telemetry.fanin.retry.count` | 카운터 | `1` | `db.collection.name`, `oneuptime.fanin.held` | 일시적인 실패 뒤 다시 쓴 배치 |
| `oneuptime.telemetry.fanin.too_many_partitions.rows` | 카운터 | `1` | `db.collection.name` | 너무 많은 파티션에 걸친다는 이유로 ClickHouse가 거부해 하나씩 다시 쓴 행 |
| `oneuptime.telemetry.fanin.buffered_rows` | 게이지 | `1` | `db.collection.name` | 지금 쓰기를 기다리는 행 |
| `oneuptime.telemetry.fanin.pending_bytes` | 게이지 | `By` | — | 지금 기다리거나 쓰이는 중인 바이트 |
| `oneuptime.telemetry.fanin.active_inserts` | 게이지 | `1` | — | 지금 쓰이는 중인 배치 |
| `oneuptime.telemetry.fanin.capacity_waiters` | 게이지 | `1` | — | 지금 버퍼에 자리가 나기를 기다리는 쓰기 |
| `oneuptime.telemetry.writer.request.count` | 카운터 | `1` | `db.collection.name`, `outcome` | telemetry writer가 받은 배치, `outcome`별 |
| `oneuptime.telemetry.writer.request.duration` | 히스토그램 | `ms` | `db.collection.name`, `outcome` | 각 배치에 걸린 시간 |
| `oneuptime.telemetry.writer.shed.count` | 카운터 | `1` | — | 가득 차서 telemetry writer가 429로 돌려보낸 배치 |
| `oneuptime.telemetry.writer.forward.bytes` | 카운터 | `By` | `db.collection.name`, `encoding` | 다른 파드가 telemetry writer로 보낸 바이트, `encoding`별: `raw` 또는 `gzip` |
| `oneuptime.telemetry.writer.forward.splits.count` | 카운터 | `1` | `db.collection.name` | telemetry writer에 너무 커서 둘로 나눈 배치 |
| `oneuptime.telemetry.writer.inflight` | 게이지 | `1` | — | telemetry writer가 지금 쓰고 있는 배치 |
| `oneuptime.telemetry.writer.inflight_bytes` | 게이지 | `By` | — | 지금 쓰고 있는 바이트 |
| `oneuptime.telemetry.body_store.operation.count` | 카운터 | `1` | `operation`, `outcome` | 큐에서 기다리는 동안 저장, 읽기, 삭제된 페이로드, `operation`과 `outcome`별 |
| `oneuptime.telemetry.body_store.operation.duration` | 히스토그램 | `ms` | `operation` | 각각에 걸린 시간 |
| `oneuptime.telemetry.body_store.bytes` | 카운터 | `By` | `operation` | 저장하고 읽은 바이트, `operation`별 |
| `oneuptime.telemetry.decode_budget.wait.duration` | 히스토그램 | `ms` | — | 작업이 페이로드를 디코딩할 메모리를 기다린 시간 |
| `oneuptime.telemetry.decode_budget.inflight_bytes` | 게이지 | `By` | — | 디코딩 중인 페이로드가 지금 차지한 메모리 |
| `oneuptime.telemetry.decode_budget.waiting` | 게이지 | `1` | — | 지금 그 메모리를 기다리는 작업 |
| `oneuptime.security.address_vault.write.count` | 카운터 | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.address_vault.outcome` | 스크럽 규칙이 숨겼지만 보안 이벤트를 위해 보관된 주소, 결과별 |
| `oneuptime.security.user_vault.write.count` | 카운터 | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.user_vault.outcome` | 스크럽 규칙이 숨겼지만 보안 이벤트를 위해 보관된 사용자, 결과별 |

### 프로브

이 메트릭은 프로브가 기록합니다. 단, `probe.scheduling.*`, `probe.dispatch.lag`, `probe.monitor_test.wait` 메트릭은 프로브에 일을 나눠 주는 `app` 서버가 기록합니다.

| 메트릭 | 유형 | 단위 | 속성 | 측정하는 것 |
| --- | --- | --- | --- | --- |
| `probe.monitor.check.count` | 카운터 | `1` | `monitor.type`, `outcome` | 실행된 모니터 검사, `monitor.type`과 `outcome`별 |
| `probe.monitor.check.duration` | 히스토그램 | `ms` | `monitor.type`, `outcome` | 각 검사에 걸린 시간 |
| `probe.monitor.check.overlap.count` | 카운터 | `1` | `monitor.type`, `outcome` | 검사가 아직 실행 중인데 다시 배정된 모니터, `outcome`별: `deferred` 또는 `superseded` |
| `probe.network_device.poll.count` | 카운터 | `1` | `poll_mode`, `outcome` | 네트워크 디바이스 폴링, `poll_mode`(`ping` 또는 `snmp`)와 `outcome`별 |
| `probe.network_device.poll.duration` | 히스토그램 | `ms` | `poll_mode`, `outcome` | 각 폴링에 걸린 시간 |
| `probe.network_device.poll.slots.in_use` | 게이지 | `1` | — | 지금 실행 중인 네트워크 디바이스 폴링 |
| `probe.network_device.poll.slots.capacity` | 게이지 | `1` | — | 한 번에 실행할 수 있는 최대 수(`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`) |
| `probe.network_device.poll.slots.waiting` | 게이지 | `1` | — | 지금 슬롯을 기다리는 폴링 |
| `probe.certificate_revocation.cache.lookup.count` | 카운터 | `1` | `cache`, `result` | 인증서 폐기 캐시 조회, `cache`(`ocsp` 또는 `crl`)와 `result`별 |
| `probe.certificate_revocation.crl_cache.size` | 게이지 | `1` | — | 지금 보관 중인 인증서 폐기 목록 |
| `probe.certificate_revocation.crl_cache.bytes` | 게이지 | `By` | — | 그 목록이 차지하는 메모리. `PROBE_CRL_CACHE_MAX_MB`로 제한됨 |
| `probe.ingest.batch.count` | 카운터 | `1` | `outcome` | OneUptime으로 보낸 검사 결과 배치, `outcome`별 |
| `probe.ingest.batch.duration` | 히스토그램 | `ms` | `outcome` | 각 배치를 보내는 데 걸린 시간 |
| `probe.ingest.batch.size` | 히스토그램 | `1` | `outcome` | 각 배치의 검사 결과 수 |
| `probe.ingest.batch.bytes` | 카운터 | `By` | `outcome` | 보낸 바이트 |
| `probe.ingest.dropped.count` | 카운터 | `1` | `reason` | 거부되었거나 끝내 전달되지 않은 검사 결과, `reason`별 |
| `probe.ingest.queue.size` | 게이지 | `1` | — | 지금 보내기를 기다리는 검사 결과 |
| `probe.ingest.queue.bytes` | 게이지 | `By` | — | 지금 기다리는 바이트 |
| `probe.network_device.ingest.batch.count` | 카운터 | `1` | `outcome` | OneUptime으로 보낸 폴링 결과 배치, `outcome`별 |
| `probe.network_device.ingest.batch.duration` | 히스토그램 | `ms` | `outcome` | 각 배치를 보내는 데 걸린 시간 |
| `probe.network_device.ingest.batch.size` | 히스토그램 | `1` | `outcome` | 각 배치의 폴링 결과 수 |
| `probe.network_device.ingest.batch.bytes` | 카운터 | `By` | `outcome` | 보낸 바이트 |
| `probe.network_device.ingest.dropped.count` | 카운터 | `1` | `reason` | 거부되었거나 끝내 전달되지 않은 폴링 결과, `reason`별 |
| `probe.network_device.ingest.queue.size` | 게이지 | `1` | — | 지금 보내기를 기다리는 폴링 결과 |
| `probe.network_device.ingest.queue.bytes` | 게이지 | `By` | — | 지금 기다리는 바이트 |
| `probe.synthetic.slots.running` | 게이지 | `1` | — | 지금 실행 중인 합성 모니터 검사 |
| `probe.synthetic.slots.waiting` | 게이지 | `1` | — | 지금 슬롯을 기다리는 합성 모니터 검사 |
| `probe.synthetic.rejected.count` | 카운터 | `1` | `reason` | 큐가 가득 차서 돌려보낸 합성 모니터 검사 |
| `probe.traceroute.skipped.count` | 카운터 | `1` | — | 이미 너무 많이 실행 중이라, 실패한 검사 뒤에 건너뛴 traceroute |
| `probe.scheduling.waiting` | 게이지 | `1` | `lane` | 이 `app` 서버에서 지금 슬롯을 기다리는 프로브의 작업 요청, `lane`별: `work` 또는 `monitor-tests` |
| `probe.scheduling.running` | 게이지 | `1` | `lane` | 이 `app` 서버에서 지금 실행 중인 프로브의 작업 요청 |
| `probe.scheduling.slot_wait` | 히스토그램 | `ms` | `lane` | 각 프로브 요청이 슬롯을 기다린 시간 |
| `probe.scheduling.refused.count` | 카운터 | `1` | `lane`, `reason` | 바쁘다는 응답을 받은 프로브 요청, `reason`별: `queue-full` 또는 `waited-too-long` |
| `probe.scheduling.reconnect.count` | 카운터 | `1` | `lane` | 슬롯을 기다리던 프로브 요청에 다시 연결하라고 보낸 응답 |
| `probe.dispatch.lag` | 히스토그램 | `ms` | — | 각 모니터가 예정 시각보다 얼마나 늦게 프로브에 넘겨졌는지. 한 간격 이상 늦으면 검사 하나를 건너뛴 것 |
| `probe.monitor_test.wait` | 히스토그램 | `ms` | — | 각 모니터 테스트 실행이 프로브를 기다린 시간 |

### 알림과 온콜

각 `notification.*` 메트릭이 무엇을 세는지와 속성의 값은 [알림 전달 메트릭](/docs/self-hosted/notification-delivery-metrics)에 나와 있습니다.

This release records the incidents, alerts and episodes that call for notifications, the notifications handed to providers and how the providers said they ended, the on-call policies that could not start and the maintenance events that could not move on time, the on-call shift reminders and calendar feeds, and not yet how long after their trigger or the time they were due they went out: `notification.time_to_send` and `notification.send.lag`. `oneuptime.create_chain.unfinished_at_shutdown.count` stays empty: before a Rust server answers a create, it has run the record's rules, written its on-call policies' runs and queued the job that opens its channels, which runs even if that server stops, so nothing a create sets off is lost when a server stops. A post into a Slack, Microsoft Teams, Mattermost or Matrix channel is counted but not timed, and an on-call page sent to a custom channel does not say which channel it went to.

| 메트릭 | 유형 | 단위 | 속성 | 측정하는 것 |
| --- | --- | --- | --- | --- |
| `notification.trigger.count` | 카운터 | `1` | `notification.trigger.type`, `notification.trigger.source`, `monitor.type` | 사람들에게 알림을 보내는, 생성된 인시던트, 경고, 에피소드 |
| `notification.send.count` | 카운터 | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | 공급자에 넘겨진 알림, `outcome`별: `success`, `failure` 또는 `not_sent` |
| `notification.send.duration` | 히스토그램 | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | 공급자가 각 알림을 받기까지 걸린 시간 |
| `notification.time_to_send` | 히스토그램 | `ms` | `notification.channel`, `notification.page.start`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | 트리거 후 온콜 호출이 공급자에 도달하기까지 걸린 시간 |
| `notification.send.lag` | 히스토그램 | `ms` | `notification.channel`, `notification.schedule`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | 나중에 보내는 알림이 예정 시각 후 공급자에 도달하기까지 걸린 시간 |
| `notification.delivery.count` | 카운터 | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | 공급자가 수락한 알림이 어떻게 끝났는지, 공급자가 보고한 대로 |
| `notification.delivery.duration` | 히스토그램 | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | 공급자가 수락한 후 각 알림이 끝나기까지 걸린 시간 |
| `oneuptime.on_call.policy_start.failure.count` | 카운터 | `1` | `on_call.page.role`, `notification.trigger.type` | 새 인시던트, 경고, 에피소드가 호출해야 했지만 시작하지 못해 아무도 호출되지 않은 온콜 정책 |
| `oneuptime.create_chain.unfinished_at_shutdown.count` | 카운터 | `1` | `notification.trigger.type` | 서버가 멈출 때 규칙, 호출, 채널이 아직 실행 중이던 인시던트, 경고, 에피소드 |
| `oneuptime.scheduled_maintenance.state_change.failure.count` | 카운터 | `1` | `scheduled_maintenance.state_change` | 제시간에 시작하거나 끝나지 못한 유지 관리 이벤트. 각각 다시 시도됨 |
| `oncall_shift_reminders` | 카운터 | `1` | `oneuptime.oncall_shift_reminder.outcome` | 온콜 교대 알림과 변경 안내, 결과별 |
| `oncall_calendar_render_duration_ms` | 히스토그램 | `ms` | `oneuptime.oncall_calendar.feed_kind` | 온콜 캘린더 피드를 만드는 데 걸린 시간 |
| `oncall_calendar_render_events` | 히스토그램 | `1` | `oneuptime.oncall_calendar.feed_kind` | 만들어진 각 캘린더 피드의 이벤트 수 |

### 실시간 업데이트

사람들이 열어 둔 페이지는 실시간 업데이트로 표시 중인 레코드를 따라갑니다.

This release records the pages connected and what they follow, the requests to follow records, the connections by transport, the changes queued, told and dropped, and how long a write waited to learn who could read its records before it. `oneuptime.realtime.cluster.rpc.duration` and `oneuptime.realtime.cluster.rpc.timeout.count` stay empty: a Rust server does not look for the pages listening on the other servers. It sends each change to them all, and each tells its own pages; before a write that may take a record away from someone, it asks them all who among their own pages could read it.

| 메트릭 | 유형 | 단위 | 속성 | 측정하는 것 |
| --- | --- | --- | --- | --- |
| `oneuptime.realtime.connections.active` | 게이지 | `1` | — | 지금 연결된 브라우저 |
| `oneuptime.realtime.rooms.active` | 게이지 | `1` | — | 브라우저가 지금 따라가는 레코드의 종류 |
| `oneuptime.realtime.pending_events` | 게이지 | `1` | — | 지금 보내기를 기다리는 변경 |
| `oneuptime.realtime.join.count` | 카운터 | `1` | `oneuptime.realtime.outcome` | 레코드를 따라가려는 요청, 결과별 |
| `oneuptime.realtime.connection.count` | 카운터 | `1` | `oneuptime.realtime.transport` | 실시간 업데이트 연결, 연결을 연 전송 방식(`websocket`, `polling`)별, 그리고 WebSocket으로 옮겨 간 롱 폴링 연결(`upgraded`) |
| `oneuptime.realtime.event.count` | 카운터 | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | 큐에 들어가거나, 보내지거나, 버려진 변경, 테이블, 변경 종류, 결과별 |
| `oneuptime.realtime.cluster.rpc.duration` | 히스토그램 | `ms` | `oneuptime.realtime.outcome` | 누가 변경을 따라가는지 서버끼리 알아내는 데 걸린 시간 |
| `oneuptime.realtime.cluster.rpc.timeout.count` | 카운터 | `1` | — | 그중 시간 초과된 것 |
| `oneuptime.realtime.before_write.decision.duration` | 히스토그램 | `ms` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | 변경이 건드리는 레코드를 누가 읽을 수 있는지 알아내기까지 변경이 기다린 시간 |
| `oneuptime.realtime.before_write.decision.skipped.count` | 카운터 | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type` | 누구의 읽기 권한도 확인할 필요가 없었던 변경 |

### 워크플로, 런북, Runner, AI

This release records the workflow runs and components, the runbook runs and steps, the calls to AI models and the tools OneUptime AI and its MCP server ran, and not yet the jobs a runner ran, which a runner records itself: `oneuptime.runner.job.count`, `oneuptime.runner.job.duration` and `oneuptime.runner.job.active`.

| 메트릭 | 유형 | 단위 | 속성 | 측정하는 것 |
| --- | --- | --- | --- | --- |
| `oneuptime.workflow.run.count` | 카운터 | `1` | `outcome`, `mode` | 워크플로 실행, `outcome`과 `mode`별 |
| `oneuptime.workflow.run.duration` | 히스토그램 | `ms` | `outcome`, `mode` | 각 실행에 걸린 시간 |
| `oneuptime.workflow.component.count` | 카운터 | `1` | `workflow.component.id`, `outcome` | 실행된 워크플로 컴포넌트, `workflow.component.id`와 `outcome`별 |
| `oneuptime.workflow.component.duration` | 히스토그램 | `ms` | `workflow.component.id`, `outcome` | 각각에 걸린 시간 |
| `oneuptime.runbook.execution.count` | 카운터 | `1` | `outcome` | 런북 실행, `outcome`별 |
| `oneuptime.runbook.execution.duration` | 히스토그램 | `ms` | `outcome` | 각각에 걸린 시간 |
| `oneuptime.runbook.step.count` | 카운터 | `1` | `runbook.step.type`, `outcome` | 실행된 런북 단계, `runbook.step.type`과 `outcome`별 |
| `oneuptime.runbook.step.duration` | 히스토그램 | `ms` | `runbook.step.type`, `outcome` | 각 단계에 걸린 시간 |
| `oneuptime.runner.job.count` | 카운터 | `1` | `job.kind`, `job.subtype`, `outcome` | Runner가 실행한 작업, `job.kind`(`runbook` 또는 `code_fix`)와 `outcome`별 |
| `oneuptime.runner.job.duration` | 히스토그램 | `ms` | `job.kind`, `job.subtype`, `outcome` | 각 작업에 걸린 시간 |
| `oneuptime.runner.job.active` | 업다운 카운터 | `1` | `job.kind` | 지금 Runner에서 실행 중인 작업 |
| `gen_ai.client.operation.count` | 카운터 | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | AI 모델 호출, 공급자, 모델, `outcome`별 |
| `gen_ai.client.operation.duration` | 히스토그램 | `ms` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | 각 호출에 걸린 시간 |
| `gen_ai.client.token.usage` | 카운터 | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.token.type` | 사용한 토큰, 공급자, 모델, `gen_ai.token.type`별 |
| `oneuptime.ai.tool.call.count` | 카운터 | `1` | `ai.tool.name`, `outcome` | OneUptime AI가 실행한 도구, `ai.tool.name`과 `outcome`별 |
| `oneuptime.ai.tool.call.duration` | 히스토그램 | `ms` | `ai.tool.name`, `outcome` | 각각에 걸린 시간 |
| `oneuptime.mcp.tool.call.count` | 카운터 | `1` | `mcp.tool.name`, `outcome` | OneUptime의 MCP 서버가 응답한 도구 호출, `mcp.tool.name`과 `outcome`별 |
| `oneuptime.mcp.tool.call.duration` | 히스토그램 | `ms` | `mcp.tool.name`, `outcome` | 각각에 걸린 시간 |

### 로그인, 한도, 결제, 연동

This release records the sign-in attempts, the requests the rate limits refused and the integrations a minute's run left due for a read, and not yet `oneuptime.license.sync.count`, `oneuptime.billing.webhook.count`, `oneuptime.billing.metered_report.count`, `oneuptime.billing.metered_report.pass.count`, `oneuptime.billing.metered_report.pass.duration`, `oneuptime.billing.metered_report.pass.projects_left` and `oneuptime.marketplace.usage_report.count`.

| 메트릭 | 유형 | 단위 | 속성 | 측정하는 것 |
| --- | --- | --- | --- | --- |
| `oneuptime.auth.attempt.count` | 카운터 | `1` | `auth.method`, `outcome` | 로그인 시도, `auth.method`와 `outcome`별 |
| `oneuptime.rate_limit.rejected.count` | 카운터 | `1` | `rate_limit.scope`, `rate_limit.granularity` | 속도 제한으로 거부된 요청, `rate_limit.scope`별 |
| `oneuptime.rate_limit.unavailable.count` | 카운터 | `1` | — | Valkey가 응답하지 않아 실행할 수 없었던 속도 제한 검사 |
| `oneuptime.connection_read.due_unclaimed` | 히스토그램 | `1` | `connection.kind`, `reason` | 예약된 읽기 시점이 되었지만 그 1분의 실행이 다음 실행으로 넘긴 연동, `connection.kind`와 `reason`별 |
| `oneuptime.license.sync.count` | 카운터 | `1` | `outcome` | 엔터프라이즈 라이선스 확인, `outcome`별 |
| `oneuptime.billing.webhook.count` | 카운터 | `1` | `billing.event.type`, `outcome` | 처리한 결제 공급자 이벤트, `billing.event.type`과 `outcome`별 |
| `oneuptime.billing.metered_report.count` | 카운터 | `1` | `billing.product`, `outcome` | 결제로 보낸 사용량 보고, `billing.product`와 `outcome`별 |
| `oneuptime.billing.metered_report.pass.count` | 카운터 | `1` | `event` | 모든 프로젝트에 대한 일일 사용량 보고 회차, `event`별: `started` 또는 `finished` |
| `oneuptime.billing.metered_report.pass.duration` | 히스토그램 | `s` | — | 한 회차에 걸린 시간 |
| `oneuptime.billing.metered_report.pass.projects_left` | 게이지 | `1` | — | 진행 중인 회차가 아직 보고해야 할 프로젝트 |
| `oneuptime.marketplace.usage_report.count` | 카운터 | `1` | `marketplace.provider`, `outcome` | 클라우드 마켓플레이스로 보낸 사용량 보고, `marketplace.provider`와 `outcome`별 |

## 문제 해결

:::details 아무것도 도착하지 않음
엔드포인트와 헤더(또는 `none`)가 둘 다 설정되어 있는지, Docker Compose에서는 각 서비스의 `DISABLE_TELEMETRY_FOR_*` 스위치가 `false`인지 확인하세요. 그런 다음 OneUptime을 다시 시작하세요. OneUptime은 시작할 때 헤더를 읽을 수 없거나 아무것도 보내지 않으면 경고를 로그에 남기고 이유를 알려 줍니다.
:::

:::details 이 OneUptime 모니터링이 켜져 있는데 아무것도 도착하지 않음
Admin Dashboard의 해당 페이지가 알 수 있는 경우 이유를 알려 줍니다. 환경이 자체 엔드포인트를 지정해 서비스가 대신 그곳으로 보내거나, `DISABLE_TELEMETRY_INGESTION`이 `true`여서 이 서버가 텔레메트리를 받아들이지 않거나, 프로젝트의 수집 키가 지워졌거나 꺼졌거나 만료된 경우입니다. 마지막 경우에는 스위치를 껐다 다시 켜면 새 키가 만들어집니다. 글로벌 프로브는 OneUptime과의 다음 체크인 때, 1분 안에 보내기 시작합니다.
:::

:::details 메트릭 포트가 응답하지 않음
OneUptime은 시작할 때 이유를 한 줄로 로그에 남깁니다. 설정이 포트가 아니거나, 다른 프로세스가 그 포트를 쓰고 있거나, 서비스 자체의 텔레메트리가 꺼져 있는 경우입니다. Docker Compose에서는 포트가 게시되지 않으므로 OneUptime의 Docker 네트워크에서 스크레이프하고, 프로브의 포트는 그 서버의 `127.0.0.1`에서 스크레이프하세요.
:::

:::details ServiceMonitor나 PrometheusRule이 만들어지지 않음
클러스터에 Prometheus Operator CRD가 없으며, `helm install`이 출력한 노트에도 그렇게 나옵니다. kube-prometheus-stack이 설치하는 Prometheus Operator를 설치한 다음 `helm upgrade`를 다시 실행하세요.
:::

:::details Prometheus가 ServiceMonitor를 스크레이프하지 않음
Prometheus는 레이블로 ServiceMonitor와 규칙을 고릅니다. `release: kube-prometheus-stack`처럼 그 레이블을 `metrics.serviceMonitor.labels`와 `metrics.prometheusRule.labels`에 넣으세요.
:::

:::details OneUptime 프로젝트에서 개수가 늘어나기만 함
메트릭이 누적 합계로 도착하고 있습니다. [OneUptime 프로젝트](#oneuptime-프로젝트)에서처럼 메트릭 시간성을 `delta`로 설정하세요.
:::

## 다음 단계

:::cards
- [알림 전달 메트릭](/docs/self-hosted/notification-delivery-metrics): 알림 메트릭이 세는 것과, 그 위에 설정할 SLO.
- [PromQL](/docs/telemetry/promql): 이 메트릭 중 무엇이든 프로젝트에서 차트로 그리고 쿼리합니다.
- [메트릭 모니터](/docs/monitor/metrics-monitor): 이 중 무엇에든 경고를 겁니다.
- [아키텍처](/docs/self-hosted/architecture): 메트릭이 나오는 서비스.
:::
