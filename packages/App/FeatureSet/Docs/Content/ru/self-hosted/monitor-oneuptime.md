# Мониторинг OneUptime

Во время работы OneUptime записывает, как у него идут дела: запросы, на которые он отвечает, задания, которые он ставит в очередь и выполняет, его базы данных, его цикл событий, телеметрию, которую он принимает, и уведомления, которые он отправляет, — вместе с трассировками и журналами той же работы. Отправляйте их в проект OneUptime, в OpenTelemetry Collector, в Datadog или в Prometheus и Grafana, и вы увидите медленную очередь или задание, которое завершается ошибкой, раньше, чем это заметят люди, которые полагаются на OneUptime.

:::cards
- [Отправка в этот OneUptime](#отправка-в-этот-oneuptime): Один переключатель в Admin Dashboard — с проектом, панелью и оповещениями.
- [Включение](#включение): Настройки экспортёра и переключатель каждого сервиса Docker Compose.
- [Куда отправлять](#куда-отправлять): Проект OneUptime, коллектор, Datadog, Prometheus.
- [Оповещения для начала](#оповещения-для-начала): Семь оповещений, у каждого свой запрос.
- [Метрики](#метрики): Каждая метрика с её единицей измерения и атрибутами.
:::

## Как это работает

```mermaid title="Два пути наружу"
flowchart TB
    oneuptime["Сервисы OneUptime:<br/>app, worker, зонды, Runner"]
    otlp["OTLP по HTTP:<br/>трассировки, метрики, журналы"]
    scrape["/metrics на порту<br/>каждого сервиса"]
    backend["Проект OneUptime,<br/>коллектор, Datadog,<br/>Prometheus"]
    prometheus["Prometheus,<br/>затем Grafana"]
    oneuptime -->|"отправляет"| otlp
    otlp --> backend
    oneuptime -->|"отдаёт"| scrape
    prometheus -->|"собирает"| scrape
```

OneUptime отправляет свои трассировки, метрики и журналы по OTLP на заданную вами конечную точку, а также может отдавать те же метрики в формате Prometheus, чтобы их собирал Prometheus. Используйте любой из способов или оба: они читают одни и те же метрики.

## Перед началом

- **По возможности отправляйте данные в другой OneUptime.** OneUptime Cloud или вторая установка продолжают сообщать вам о происходящем, пока эта работает медленно или не работает совсем. Установка, которая следит сама за собой, как это настраивается в разделе [Отправка в этот OneUptime](#отправка-в-этот-oneuptime), перестаёт кому-либо сообщать, когда останавливается, а пока она перегружена, её собственная телеметрия добавляет ей нагрузки.
- **Оставляйте уровень журналирования INFO, когда OneUptime отправляет данные сам себе.** На уровне DEBUG OneUptime пишет в журнал при приёме телеметрии, поэтому журналы, которые он отправляет сам себе, порождают новые журналы, а те — ещё новые. Переключатель в Admin Dashboard ограничивает отправляемые журналы уровнем INFO и выше. Если ваша собственная конечная точка — это этот же OneUptime, оставьте `LOG_LEVEL` в `config.env` или `logLevel` в Helm-чарте на уровне `INFO` или выше.
- **Следите за ним и снаружи.** Его собственная телеметрия останавливается вместе с ним. Настройте отправку сигнала доступности в OneUptime Cloud — через `SELF_HEARTBEAT_URL` в Docker Compose или `selfMonitoring.heartbeatUrl` в Helm-чарте, — и вы узнаете, когда он остановится. Как это сделать, описано в руководствах [Docker Compose](/docs/installation/docker-compose) и [Kubernetes и Helm](/docs/installation/kubernetes), в разделе «Следите за OneUptime снаружи».

## Отправка в этот OneUptime

В самостоятельно размещённом OneUptime один переключатель отправляет его телеметрию в отдельный проект — без изменений в `config.env` или значениях Helm и без перезапуска. Главный администратор открывает **Admin Dashboard → Настройки → Сервер → Мониторинг этого OneUptime** (туда же ведёт строка **Мониторинг OneUptime** внизу страницы **Состояние OneUptime**) и включает **Отправлять собственную телеметрию OneUptime**. Переключатель создаёт следующее или снова находит то, что создал раньше:

- Проект **OneUptime (this instance)**, владельцем которого становится главный администратор, включивший переключатель.
- Серверный [ключ приёма](/docs/telemetry/ingestion-keys) в этом проекте, с которым отправляют данные сервисы OneUptime.
- Панель **OneUptime**: запросы и ответы 5xx по маршрутам, задания, ожидающие в каждой очереди, подключения к базе данных, что приём принял и отклонил, цикл событий и память каждого сервиса, а также отправленные уведомления и уведомления, отправить которые не удалось.
- [Монитор метрик](/docs/monitor/metrics-monitor) для каждого из [оповещений ниже](#оповещения-для-начала), кроме `OneUptimeMetricsDown`, который читает ряд, записываемый только Prometheus. Каждый из них открывает оповещение.

В течение минуты каждый серверный процесс OneUptime начинает отправлять туда свои метрики, трассировки и журналы как сервис `api`, а каждый глобальный зонд — при следующем выходе на связь, как `probe`. Страница показывает каждый сервис по мере его появления и время, когда от него последний раз были получены данные. Зонды проекта, Runner и ingress туда ничего не отправляют.

Пока переключатель включён:

- **Собственные переключатели сервисов уступают ему.** `DISABLE_TELEMETRY_FOR_APP` или `DISABLE_TELEMETRY_FOR_PROBE` со значением `true` либо `disableTelemetryCollection` со значением `true` в Helm-чарте больше не отключают телеметрию сервера и глобальных зондов.
- **Ваша собственная конечная точка важнее.** Сервис, в окружении которого она задана через `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` или `openTelemetryExporter.endpoint`, по-прежнему отправляет данные туда, а не в этот проект. Страница об этом сообщает.
- **Петли не возникает.** Отправляемые журналы ограничены уровнем INFO, что бы ни было задано в `LOG_LEVEL`. Запросы, которые доставляют его собственную телеметрию, не трассируются и не журналируются на уровне DEBUG, а всё, что он отправляет, несёт атрибут ресурса `oneuptime.self` со значением `true`.

Выключите переключатель, и в течение минуты все сервисы прекратят отправку. Проект, его панель, его мониторы и их данные остаются, а после повторного включения данные отправляются в тот же проект. Удалённые вами панель или монитор заново не создаются. Удалённый проект создаётся заново со всем содержимым, а удалённый, выключенный или истёкший ключ заменяется новым.

Проект находится в том же OneUptime, за которым следит, поэтому замолкает, когда OneUptime останавливается. Отправляйте также сигнал доступности в другой OneUptime, как сказано в разделе [Перед началом](#перед-началом): страница показывает, отвечают ли на этот сигнал. В OneUptime Cloud такого переключателя нет — за ним следит его собственная команда.

## Включение

Укажите OneUptime конечную точку, которая принимает OTLP по HTTP:

:::tabs
@tab Kubernetes
```yaml
openTelemetryExporter:
  endpoint: https://oneuptime.example.com/otlp
  headers: x-oneuptime-token=YOUR_INGESTION_KEY
```
Телеметрию отправляет каждый под, в котором работает код OneUptime: `app`, `worker`, зонды, `nginx`, глобальный Runner и остальные. Рабочая нагрузка, у которой `disableTelemetryCollection` равно `true`, ничего не отправляет; по умолчанию у каждой стоит `false`.
@tab Docker Compose
```bash
OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT=https://oneuptime.example.com/otlp
OPENTELEMETRY_EXPORTER_OTLP_HEADERS=x-oneuptime-token=YOUR_INGESTION_KEY
DISABLE_TELEMETRY_FOR_APP=false
DISABLE_TELEMETRY_FOR_PROBE=false
DISABLE_TELEMETRY_FOR_RUNNER=false
DISABLE_TELEMETRY_FOR_INGRESS=false
```
Задайте их в `config.env`, затем выполните `npm start`. У каждого сервиса свой переключатель, и в `config.example.env` каждый равен `true`, поэтому сервис ничего не отправляет, пока его переключатель не станет `false`.
:::

| Переключатель | Сервисы Docker Compose, на которые он действует |
| --- | --- |
| `DISABLE_TELEMETRY_FOR_APP` | `app`, а также `worker`, `critical-worker` и `telemetry-writer`, которые добавляет `docker-compose.scale.yml` |
| `DISABLE_TELEMETRY_FOR_PROBE` | `probe-1` и `probe-2` |
| `DISABLE_TELEMETRY_FOR_RUNNER` | `global-runner`, который выполняет сборники инструкций и исправления кода |
| `DISABLE_TELEMETRY_FOR_INGRESS` | `ingress` — nginx перед OneUptime |

OneUptime сам добавляет к конечной точке `/v1/traces`, `/v1/metrics` и `/v1/logs`. Без заголовка он ничего не отправляет: записывайте каждый заголовок как `name=value`, а несколько разделяйте `;`. Для коллектора, которому заголовки не нужны, например OpenTelemetry Collector, Datadog Agent или Prometheus, задайте для заголовков значение `none`. Если OneUptime ничего не отправляет, при запуске он пишет в журнал предупреждение и причину.

### Настройки

| Docker Compose (`config.env`) | Helm-чарт | Что делает |
| --- | --- | --- |
| `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | `openTelemetryExporter.endpoint` | Куда отправлять трассировки, метрики и журналы по OTLP и HTTP |
| `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` | `openTelemetryExporter.headers` | Заголовки, с которыми их отправлять, или `none` |
| — | `openTelemetryExporter.existingSecret.name` | Ваш Secret с заголовками, чтобы их не было ни в одной спецификации пода |
| `OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY` | `openTelemetryExporter.metricsTemporality` | `delta` для проекта OneUptime; пусто (накопительные итоги) для Prometheus и большинства других бэкендов |
| `OPENTELEMETRY_TRACES_SAMPLE_RATIO` | `openTelemetryExporter.tracesSampleRatio` | Доля запросов, заданий и запусков по расписанию, трассировки которых отправляются, от `0` до `1` |
| `OPENTELEMETRY_PROMETHEUS_PORT` | `metrics.prometheus.port` | Порт конечной точки Prometheus: см. [Prometheus и Grafana](#prometheus-и-grafana) |

## Куда отправлять

### Проект OneUptime

Отправляйте телеметрию в проект в OneUptime Cloud, указав конечную точку `https://oneuptime.com/otlp`, или в проект на второй собственной установке. Создайте в этом проекте серверный [ключ приёма](/docs/telemetry/ingestion-keys) и передавайте его как `x-oneuptime-token=YOUR_INGESTION_KEY`. Для проекта в этом же OneUptime переключатель в Admin Dashboard сам создаёт проект и его ключ: см. [Отправка в этот OneUptime](#отправка-в-этот-oneuptime).

Задайте темпоральность метрик `delta`: графики проекта складывают точки каждого шага, поэтому точно считают количества и перцентили за интервал времени только по дельтам. Сервисы появляются в разделе **Телеметрия**, каждый под своим именем. Стройте график любой метрики в [обозревателе метрик](/docs/telemetry/metrics-explorer) или запрашивайте её на [PromQL](/docs/telemetry/promql), где имена из [оповещений ниже](#оповещения-для-начала) работают как есть. Чтобы получать уведомления, создайте [монитор метрик](/docs/monitor/metrics-monitor), который следит за выражением PromQL.

### Коллектор OpenTelemetry

Коллектор принимает OTLP по HTTP на порту 4318 и пересылает данные в любой бэкенд, до которого дотягиваются его экспортёры:

```yaml title="otel-collector.yaml"
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
```

Укажите в качестве конечной точки OneUptime коллектор, например `http://otel-collector:4318`, а для заголовков — `none`.

### Datadog

Datadog Agent принимает OTLP, когда включён его приёмник. Запустите Agent с `DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318`, а для журналов — ещё с `DD_LOGS_ENABLED=true` и `DD_OTLP_CONFIG_LOGS_ENABLED=true`. Затем укажите в качестве конечной точки OneUptime Agent, например `http://datadog-agent:4318`, а для заголовков — `none`.

### Prometheus и Grafana

Prometheus читает метрики OneUptime одним из двух способов:

- **Он сам их собирает.** Каждый сервис OneUptime отдаёт свои метрики в формате Prometheus по пути `/metrics` на порту, указанном в `OPENTELEMETRY_PROMETHEUS_PORT` (`metrics.prometheus` в Helm-чарте). Чарт может добавить ServiceMonitor, оповещения ниже и панель Grafana. Конечная точка OTLP для этого не нужна.
- **OneUptime сам их отправляет.** Запустите Prometheus 3 с `--web.enable-otlp-receiver` и задайте конечную точку OneUptime `http://prometheus:9090/api/v1/otlp`, заголовки `none` и пустую темпоральность метрик. Тогда Prometheus добавляет к имени каждой метрики её единицу измерения — `http_server_request_duration_milliseconds_bucket` для `http.server.request.duration`, — а имя gauge-метрики с единицей `1` заканчивается на `_ratio`. Метка `job` — это имя сервиса. Оповещения и панель ниже читают имена, под которыми метрики собираются: чтобы читать метрики, полученные этим способом, добавьте к каждому имени единицу измерения.

Имена при сборе — это имена метрик, в которых каждая `.` заменена на `_`. Счётчик заканчивается на `_total`, гистограмма — это `_bucket`, `_sum` и `_count`, а единицы измерения в имени нет: `worker.job.count` становится `worker_job_count_total`, а `http.server.request.duration` — `http_server_request_duration_bucket`. Атрибуты каждой метрики становятся её метками, тоже с `_` вместо `.`. `target_info` содержит собственные атрибуты сервиса, например `service_name`. Счётчики и гистограммы — накопительные итоги, какой бы ни была темпоральность метрик. Каждая метрика хранит не более 5 000 рядов в каждом сервисе, как и при экспорте по OTLP.

Этот порт никогда не бывает публичным. Helm-чарт отдаёт его через отдельный ClusterIP Service каждой рабочей нагрузки, `<release>-<workload>-metrics`, который не обслуживает ни один ingress, маршрут Gateway или LoadBalancer. Docker Compose не публикует для него порт.

#### В Kubernetes

С kube-prometheus-stack, чьи Prometheus и Grafana находят то, что помечено именем его релиза:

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

- `serviceMonitor` добавляет ServiceMonitor `<release>-metrics`, который собирает метрики с подов `app`, `worker`, `critical-worker`, `telemetry-writer`, `ingest` и зондов — с каждой рабочей нагрузки, которая включена и отправляет телеметрию. Он также включает порт метрик.
- `prometheusRule` добавляет [оповещения ниже](#оповещения-для-начала) как PrometheusRule `<release>-metrics`.
- `grafanaDashboard` добавляет ConfigMap `<release>-grafana-dashboard` с меткой `grafana_dashboard: "1"`, который загружает sidecar Grafana. `metrics.grafanaDashboard.namespace` помещает его в пространство имён Grafana вместо пространства имён релиза.

По умолчанию всё это выключено. ServiceMonitor и PrometheusRule создаются, только если в кластере есть CRD Prometheus Operator; в остальных случаях `helm install` всё равно проходит успешно, а его заметки сообщают, что было пропущено. Если вместо этого у вас своя конфигурация сбора, задайте только `metrics.prometheus.enabled: true` и собирайте метрики с порта `metrics` сервисов `<release>-<workload>-metrics`.

#### В Docker Compose

Выберите порт, затем включите телеметрию app в `config.env`:

```bash
OPENTELEMETRY_PROMETHEUS_PORT=9464
DISABLE_TELEMETRY_FOR_APP=false
```

Выполните `npm start`. Порт не публикуется: запустите Prometheus в Docker-сети OneUptime и собирайте метрики с сервиса по его имени. `worker`, `critical-worker` и `telemetry-writer` из `docker-compose.scale.yml` отдают свои метрики на том же порту.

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

Зонды работают в собственной сети сервера, поэтому каждый отдаёт свои метрики только на `127.0.0.1`, на своём порту: задайте `GLOBAL_PROBE_1_PROMETHEUS_PORT`, а для второго зонда — `GLOBAL_PROBE_2_PROMETHEUS_PORT`, и задайте `DISABLE_TELEMETRY_FOR_PROBE=false`, чтобы включить их телеметрию. Prometheus на том же сервере собирает метрики с `127.0.0.1` на этих портах.

#### Панель Grafana

Панель чарта, `HelmChart/Public/oneuptime/files/grafana-dashboard.json` в репозитории OneUptime, импортируется в любую Grafana: откройте **Dashboards**, нажмите **New**, затем **Import** и вставьте её. Она запрашивает источник данных Prometheus, который собирает метрики OneUptime, и содержит по строке для запросов, заданий и очередей, процессов, базы данных, приёма телеметрии и уведомлений. Её панели строятся на этих запросах:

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

## Оповещения для начала

Семь оповещений, которые нужны большинству установок, с порогами, которые использует PrometheusRule Helm-чарта. Каждый запрос читает имена, под которыми метрики собираются. Чарт подставляет в каждый селектор `namespace="oneuptime", job=~"oneuptime-.+-metrics"` — для релиза с именем `oneuptime` в пространстве имён `oneuptime`, — чтобы запросы читали только поды этого релиза. Со своим Prometheus подставьте вместо него селектор ваших заданий сбора для OneUptime, например `job=~"oneuptime-.+"`.

В проекте OneUptime создайте [монитор метрик](/docs/monitor/metrics-monitor), который следит за этим выражением без селектора, а сравнение из выражения перенесите в **Когда оповещать**.

### OneUptimeCriticalJobFailing

Задание очереди `WorkerCritical` 3 раза или больше за 15 минут завершилось ошибкой или по тайм-ауту. Эта очередь выполняет вызовы дежурных, эскалации, а также проверки сигналов доступности, онлайн-статуса и SLA, поэтому вызовы и уведомления об инцидентах могут не отправиться. Срабатывает через 5 минут, с уровнем серьёзности critical.

```text title="PromQL"
sum by (namespace, messaging_operation_name) (
  increase(worker_job_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", messaging_destination_name="WorkerCritical", outcome=~"failure|timeout"}[15m])
) >= 3
```

Ошибки задания находятся в журналах воркера под именем задания или, если эту очередь обрабатывают критические воркеры, в их журналах.

### OneUptimeCronFailing

Запланированное задание завершилось ошибкой 3 раза или больше за 15 минут. В зонде такие задания получают мониторы, которые он проверяет, и сообщают, что он жив. Срабатывает через 5 минут.

```text title="PromQL"
sum by (namespace, job, cron_job) (
  increase(oneuptime_cron_run_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", outcome="error"}[15m])
) >= 3
```

Ошибки задания находятся в журналах сервиса, который его выполняет.

### OneUptimeQueueBacklogGrowing

В очереди ждут больше 1 000 заданий, и их больше, чем 30 минут назад: воркеры берут задания медленнее, чем те поступают. Срабатывает через 15 минут.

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

Добавьте воркеров или найдите медленное задание в трассировках воркера: `worker.job.duration` и `worker.job.wait.duration` показывают, в какой оно очереди.

### OneUptimeEventLoopLagHigh

Цикл событий процесса в течение 10 минут запаздывал больше чем на 500 мс (p99): каждый запрос, задание и таймер в этом процессе ждёт столько же. Так бывает из-за лимита CPU, который троттлит под, или из-за одной долгой задачи, которая никогда не уступает управление.

```text title="PromQL"
max by (namespace, job, pod) (
  process_runtime_nodejs_eventloop_lag{namespace="oneuptime", job=~"oneuptime-.+-metrics", quantile="p99"}
) > 500
```

Каждое измерение задержки охватывает время с предыдущего измерения. Если включены и экспорт OTLP, и конечная точка Prometheus, они снимают измерения по очереди, поэтому каждый видит только часть времени, и короткий всплеск может проявиться только в одном из них.

### OneUptimeDatabaseConnectionsWaiting

Запросы в процессе 10 минут ждали подключения к PostgreSQL: его пул заполнен.

```text title="PromQL"
max by (namespace, job, pod, db_pool_role) (
  db_client_connection_count{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="pending"}
) > 0
```

Ищите медленные запросы в `db.client.operation.duration` и в трассировках или дайте пулу больше подключений в пределах того, что допускает PostgreSQL.

### OneUptimeServerErrors

В течение 10 минут больше 5 % запросов, на которые сервис ответил за 5 минут, завершились ошибками 5xx, при том что он отвечал больше чем на один запрос каждые 10 секунд.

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

Причины ошибок — в журналах и трассировках сервиса. `http.route` показывает, какой маршрут их возвращает.

### OneUptimeMetricsDown

Prometheus 5 минут не мог собрать метрики с пода OneUptime: под не работает, перезапускается или не отдаёт свои метрики, а остальные оповещения тем временем его не видят.

```text title="PromQL"
up{namespace="oneuptime", job=~"oneuptime-.+-metrics"} == 0
```

Оно читает `up`, который Prometheus записывает при каждом сборе, поэтому в проекте OneUptime такого ряда нет. Там пусть монитор оповещает, когда метрики перестают поступать, а за OneUptime следите снаружи с помощью сигнала доступности.

## Метрики

Все метрики, которые OneUptime записывает о себе, по тому, что они измеряют. Имена — из OpenTelemetry; при сборе `.` становится `_`, как описано в разделе [Prometheus и Grafana](#prometheus-и-grafana). Счётчик только растёт: читайте его скорость. Гистограмма раскладывает значения по корзинам: читайте её перцентили. Gauge и up-down counter — это значение в текущий момент; в формате Prometheus up-down counter становится gauge.

Каждый атрибут принимает одно из немногих значений, например имя очереди или шаблон маршрута, и никогда не указывает на человека или запись. Исключения — `oneuptime.telemetry.ingest.dropped.count`, который называет проект и фильтр отбрасывания, и метрики уведомлений, которые называют пользовательский канал. Кроме того, каждая метрика несёт собственные атрибуты сервиса: `service.name`, а в Kubernetes — его под, пространство имён и узел.

Метрика появляется, когда OneUptime записывает её впервые: метрики зонда — только в зондах, а метрики задания — после того, как задание выполнится.

This release records the tables of HTTP requests; background jobs and queues; scheduled jobs; Valkey, caches and locks; health checks, logs and faults; telemetry ingestion; probes; notifications and on-call; live updates; workflows, runbooks, the runner and AI; and sign-ins, limits, billing and integrations, but for what the note above each leaves out. It does not record the other tables yet, so their metrics, and the panels and alerts that read them, stay empty: databases. The Node.js processes table is the Node.js server's: a Rust server has no event loop or JavaScript heap to measure, so `OneUptimeEventLoopLagHigh` never fires.

### HTTP-запросы

Каждый запрос, на который отвечает сервер OneUptime, и каждый запрос, который он делает к другому серверу. `http.route` — это шаблон маршрута, например `/api/monitor/:id`, или `unmatched` для запроса, который не подошёл ни одному маршруту, но никогда не сам адрес. This release records the requests a server answers, and not yet those it makes to other servers: `http.client.request.count` and `http.client.request.duration`.

| Метрика | Тип | Единица | Атрибуты | Что измеряет |
| --- | --- | --- | --- | --- |
| `http.server.request.count` | Счётчик | `1` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Запросы, на которые дан ответ |
| `http.server.request.duration` | Гистограмма | `ms` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Сколько времени занял ответ на каждый запрос |
| `http.server.active_requests` | Up-down counter | `1` | `http.request.method` | Запросы, на которые отвечают сейчас |
| `http.server.request.body.size` | Гистограмма | `By` | `http.request.method`, `http.route` | Размер тела каждого запроса |
| `http.server.response.body.size` | Гистограмма | `By` | `http.request.method`, `http.route`, `status_class` | Размер тела каждого ответа |
| `http.client.request.count` | Счётчик | `1` | `http.request.method`, `http.response.status_code`, `http.response.status_class`, `http.client.target`, `http.client.library` | Запросы OneUptime к другим серверам: `http.client.target` равно `internal` для его собственных сервисов и `external` для остальных |
| `http.client.request.duration` | Гистограмма | `ms` | `http.request.method`, `http.response.status_class`, `http.client.target`, `http.client.library` | Сколько времени занял каждый из этих запросов |

### Фоновые задания и очереди

Задания, которые OneUptime ставит в очереди в PostgreSQL и выполняет в фоне: приём телеметрии, уведомления, вызовы дежурных, результаты мониторов и прочее. `messaging.destination.name` — это очередь, а `messaging.operation.name` — задание.

| Метрика | Тип | Единица | Атрибуты | Что измеряет |
| --- | --- | --- | --- | --- |
| `worker.job.count` | Счётчик | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Выполненные задания по `outcome`: `success`, `failure`, `timeout` или `delayed` для задания, возвращённого в очередь, чтобы выполниться позже |
| `worker.job.duration` | Гистограмма | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Сколько выполнялось каждое задание |
| `worker.job.active` | Up-down counter | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Задания, которые выполняются сейчас |
| `worker.job.wait.duration` | Гистограмма | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Сколько каждое задание ждало в очереди, прежде чем воркер его запустил |
| `worker.job.retry.count` | Счётчик | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Задания, запущенные снова после неудачной попытки |
| `worker.job.stalled.count` | Счётчик | `1` | `messaging.system`, `messaging.destination.name` | Задания, чей воркер перестал продлевать их блокировку до их завершения |
| `worker.error.count` | Счётчик | `1` | `messaging.system`, `messaging.destination.name` | Ошибки самого воркера очереди, например потеря подключения к PostgreSQL |
| `queue.enqueue.count` | Счётчик | `1` | `messaging.system`, `messaging.destination.name`, `outcome` | Задания, добавленные в очередь, по `outcome`: `enqueued`, `deduplicated` или `error` для задания, которое не удалось добавить, например отклонённого, пока Valkey очередей недоступен |
| `queue.size` | Gauge | `1` | `messaging.system`, `messaging.destination.name`, `state` | Задания в каждой очереди сейчас, по `state`: `waiting`, `active`, `delayed`, `failed` и другие |

### Запланированные задания

Задания, которые OneUptime выполняет по расписанию, например получение зондами своих мониторов или очистка старых данных. `cron.job` — имя задания.

| Метрика | Тип | Единица | Атрибуты | Что измеряет |
| --- | --- | --- | --- | --- |
| `oneuptime.cron.run.count` | Счётчик | `1` | `cron.job`, `cron.runner`, `outcome` | Запуски по `outcome`: `success`, `error` или `skipped` |
| `oneuptime.cron.run.duration` | Гистограмма | `ms` | `cron.job`, `cron.runner`, `outcome` | Сколько длился каждый запуск |
| `oneuptime.cron.skipped.count` | Счётчик | `1` | `cron.job`, `reason` | Пропущенные запуски, например когда предыдущий запуск ещё удерживал блокировку задания |

### Базы данных

Собственные PostgreSQL, ClickHouse и Valkey OneUptime. `db.system.name` называет базу данных, а `db.pool.role` — пул PostgreSQL: `primary` или `replica`.

| Метрика | Тип | Единица | Атрибуты | Что измеряет |
| --- | --- | --- | --- | --- |
| `db.client.operation.count` | Счётчик | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Выполненные запросы и команды |
| `db.client.operation.duration` | Гистограмма | `ms` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Сколько длился каждый из них |
| `db.client.error.count` | Счётчик | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `error.type` | Запросы и операции пула, завершившиеся ошибкой, по `error.type` |
| `db.client.slow_query.count` | Счётчик | `1` | `db.system.name`, `cause` | Запросы медленнее порога медленных запросов, по `cause`: `database` или собственный `event_loop` процесса |
| `db.client.lock_contention.count` | Счётчик | `1` | `db.system.name`, `db.response.status_code` | Тайм-ауты блокировок PostgreSQL (55P03) и взаимоблокировки (40P01) |
| `db.client.timeout.count` | Счётчик | `1` | `db.system.name`, `reason` | Запросы и ожидания подключения, завершившиеся по тайм-ауту |
| `db.client.connection.count` | Gauge | `1` | `db.system.name`, `db.pool.role`, `state` | Подключения PostgreSQL каждого пула по `state`: `used`, `idle` или `pending` для запроса, который ждёт подключения |
| `oneuptime.db.read_replica.read.count` | Счётчик | `1` | `db.system.name`, `outcome` | Чтения, которые обслужила реплика для чтения или которые остались на основном сервере, по `outcome` |
| `oneuptime.db.queue_job_connections.running` | Gauge | `1` | — | Подключения PostgreSQL, которые фоновые задания удерживают сейчас в пределах своей доли пула |
| `oneuptime.db.queue_job_connections.waiting` | Gauge | `1` | — | Фоновые задания, которые сейчас ждут подключения PostgreSQL из своей доли |

### Valkey, кэши и блокировки

This release records the reconnections to Valkey and whether it is connected, the lookups of the cache every server shares, and the locks and permits, and not yet the in-memory caches' lookups and `oneuptime.cache.eviction.count`. `oneuptime.cache.rule_set.generation.count` stays empty: a Rust server keeps no project's rules between the incidents and alerts it creates, reading them each time, so no generation of them starts.

| Метрика | Тип | Единица | Атрибуты | Что измеряет |
| --- | --- | --- | --- | --- |
| `oneuptime.redis.reconnect.count` | Счётчик | `1` | `redis.client` | Повторные подключения к Valkey по `redis.client`: `primary`, `bullmq` для очередей, `bullmq-fail-fast` для заданий, добавляемых вне задания очереди, которые отклоняются, пока Valkey очередей недоступен, или `job-data` для данных, которые задания в очереди читают из отдельного Valkey очередей |
| `oneuptime.redis.connected` | Gauge | `1` | `redis.client` | `1`, пока клиент подключён к Valkey, и `0`, пока не подключён |
| `oneuptime.cache.request.count` | Счётчик | `1` | `cache.tier`, `outcome` | Обращения к кэшу по `cache.tier` и `outcome`: `hit`, `miss` или `error` |
| `oneuptime.cache.eviction.count` | Счётчик | `1` | `cache.tier`, `reason` | Записи, которые кэш в памяти вытеснил или не принял, по `reason` |
| `oneuptime.cache.rule_set.generation.count` | Счётчик | `1` | `scope`, `cause` | Сколько раз менялись сохранённые правила проектов, из-за чего каждый процесс читал их заново |
| `oneuptime.semaphore.acquire.count` | Счётчик | `1` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Попытки взять блокировку или разрешение, общие через Valkey, по `outcome` |
| `oneuptime.semaphore.acquire.duration` | Гистограмма | `ms` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Сколько длилась каждая попытка |
| `oneuptime.semaphore.lock_lost.count` | Счётчик | `1` | `semaphore.kind`, `semaphore.namespace` | Блокировки и разрешения, потерянные до того, как их освободили |

### Процессы Node.js

Их записывает каждый процесс OneUptime. В формате Prometheus у `process.runtime.nodejs.eventloop.lag` вместо собственного атрибута есть метка `quantile`: `mean`, `p99` или `max`.

| Метрика | Тип | Единица | Атрибуты | Что измеряет |
| --- | --- | --- | --- | --- |
| `process.runtime.nodejs.eventloop.lag` | Gauge | `ms` | `quantile` | Насколько поздно цикл событий выполнял то, что подошло по сроку, с прошлого измерения: первое число, на которое стоит смотреть, когда OneUptime работает медленно |
| `process.runtime.nodejs.eventloop.utilization` | Gauge | `1` | — | Доля времени, когда цикл событий был занят, с прошлого измерения, от 0 до 1 |
| `process.runtime.nodejs.cpu.utilization` | Gauge | `1` | — | Доля одного ядра CPU, которую процесс использовал с прошлого измерения; больше 1 на нескольких ядрах |
| `process.runtime.nodejs.memory.heap.used` | Gauge | `By` | — | Используемая куча JavaScript |
| `process.runtime.nodejs.memory.heap.total` | Gauge | `By` | — | Выделенная куча JavaScript |
| `process.runtime.nodejs.memory.heap.limit` | Gauge | `By` | — | Наибольший объём кучи, который может использовать процесс |
| `process.runtime.nodejs.memory.heap.utilization` | Gauge | `1` | — | Используемая куча как доля этого лимита, от 0 до 1 |
| `process.runtime.nodejs.memory.rss` | Gauge | `By` | — | Вся память, которую занимает процесс |
| `process.runtime.nodejs.memory.external` | Gauge | `By` | — | Память объектов вне кучи, которые удерживают объекты JavaScript |
| `process.runtime.nodejs.memory.array_buffers` | Gauge | `By` | — | Память буферов, включая собственные буферы Node.js |
| `process.runtime.nodejs.gc.duration` | Гистограмма | `ms` | `gc.type` | На сколько каждая сборка мусора приостанавливала процесс, по `gc.type` |
| `process.runtime.nodejs.active_resources` | Gauge | `1` | — | Дескрипторы и запросы, которые не дают процессу завершиться: сокеты, таймеры, файлы |
| `process.runtime.nodejs.uptime` | Gauge | `s` | — | Сколько уже работает процесс |

### Проверки работоспособности, журналы и сбои

This release records the answers to the status checks and the lines OneUptime logs, and not yet the errors it met: `oneuptime.fault.count`. It sends no log lines over OTLP yet, so it records none of `otel.sdk.processor.log.processed`, `otel.sdk.processor.log.queue.size` and `otel.sdk.processor.log.queue.capacity`.

| Метрика | Тип | Единица | Атрибуты | Что измеряет |
| --- | --- | --- | --- | --- |
| `status.check.success` | Счётчик | `1` | — | Ответы на `/status` |
| `status.ready.success` | Счётчик | `1` | — | Ответы на `/status/ready`, сообщившие о готовности |
| `status.ready.failed` | Счётчик | `1` | — | Ответы на `/status/ready`, сообщившие о неготовности |
| `status.live.success` | Счётчик | `1` | — | Ответы на `/status/live`, сообщившие, что процесс жив |
| `status.live.failed` | Счётчик | `1` | — | Ответы на `/status/live`, сообщившие, что процесс не жив |
| `status.dependency.check.count` | Счётчик | `1` | `dependency`, `outcome` | Ответы на `/status/database`, `/status/analytics-database` и `/status/global-cache` по `dependency` и `outcome` |
| `oneuptime.log.count` | Счётчик | `1` | `severity` | Строки, которые OneUptime записал в журнал, по `severity` |
| `oneuptime.fault.count` | Счётчик | `1` | `error.class`, `error.type` | Ошибки, с которыми столкнулся OneUptime, по `error.class` и `error.type`, включая те, которые не попадают в его список «Проблемы» |
| `otel.sdk.processor.log.processed` | Счётчик | `1` | `error.type` | Строки журнала, отправленные по OTLP; для потерянных `error.type` равно `queue_full` или `export_failed` |
| `otel.sdk.processor.log.queue.size` | Gauge | `1` | — | Строки журнала, ожидающие отправки |
| `otel.sdk.processor.log.queue.capacity` | Gauge | `1` | — | Наибольшее число строк, которое вмещает эта очередь, прежде чем отбрасывать новые |

### Приём телеметрии

Журналы, метрики, трассировки и прочее, что OneUptime принимает для своих проектов. `telemetry.signal` — это вид данных, например `logs` или `traces`, а `telemetry.surface` — то, как они пришли: по OTLP, через совместимую конечную точку или загрузкой. This release records the requests each route and protocol takes in, the MQTT clients connected, the records kept and dropped, the rows written to ClickHouse, the batches the write-ahead log hands on and what it holds, and the telemetry writer's work; decoded sizes are those of OTLP's own payloads, over HTTP and gRPC. Of the requests and batches refused, it counts those refused for their key, a budget or the telemetry queue, those over OTLP's size, the publishes MQTT drops, those answered while ingestion is switched off and the batches ClickHouse refuses once they were taken in. The rows waiting to be written are those still in memory: once in the write-ahead log on disk, they are counted in the bytes waiting until ClickHouse has them. A Rust server decodes each payload while it answers its request and keeps none waiting in a queue, so it records none of `oneuptime.telemetry.body_store.operation.count`, `oneuptime.telemetry.body_store.operation.duration`, `oneuptime.telemetry.body_store.bytes`, `oneuptime.telemetry.decode_budget.wait.duration`, `oneuptime.telemetry.decode_budget.inflight_bytes` and `oneuptime.telemetry.decode_budget.waiting`. It refuses a write when its buffer is full rather than holding it, so it records no `oneuptime.telemetry.fanin.capacity_waiters`, and it keeps no address or user a scrub rule hid for Security Events, so it records neither `oneuptime.security.address_vault.write.count` nor `oneuptime.security.user_vault.write.count`.

| Метрика | Тип | Единица | Атрибуты | Что измеряет |
| --- | --- | --- | --- | --- |
| `telemetry.ingest.request.count` | Счётчик | `1` | `telemetry.signal`, `telemetry.surface`, `outcome`, `drop.reason` | Запросы на приём по `outcome`: `accepted`, `rejected` или `error` |
| `telemetry.ingest.request.duration` | Гистограмма | `ms` | `telemetry.signal`, `telemetry.surface`, `outcome` | Сколько времени занял ответ на каждый запрос |
| `telemetry.ingest.request.payload.size` | Гистограмма | `By` | `telemetry.signal`, `telemetry.surface` | Размер тела каждого запроса в том виде, в каком оно пришло, до распаковки |
| `telemetry.ingest.bytes` | Счётчик | `By` | `telemetry.signal`, `telemetry.surface` | Полученные байты до распаковки |
| `telemetry.ingest.decoded.bytes` | Счётчик | `By` | `telemetry.signal` | Прочитанные байты после распаковки и декодирования |
| `telemetry.ingest.decoded.size` | Гистограмма | `By` | `telemetry.signal` | Размер каждой полезной нагрузки после распаковки и декодирования |
| `telemetry.ingest.records` | Счётчик | `1` | `telemetry.signal` | Принятые записи: строки журналов, спаны, точки метрик и прочее |
| `telemetry.ingest.persisted.rows` | Счётчик | `1` | `db.collection.name` | Строки, записанные в ClickHouse, по `db.collection.name` — таблице |
| `telemetry.ingest.persisted.bytes` | Счётчик | `By` | `db.collection.name` | Байты, записанные в ClickHouse |
| `telemetry.ingest.rejected.count` | Счётчик | `1` | `telemetry.signal`, `telemetry.surface`, `reason` | Запросы и пакеты, отклонённые, сброшенные при перегрузке или отброшенные до сохранения, по `reason` |
| `oneuptime.telemetry.ingest.dropped.count` | Счётчик | `1` | `telemetry.signal`, `oneuptime.drop_filter.action`, `oneuptime.project.id`, `oneuptime.drop_filter.id` | Записи, отброшенные фильтрами отбрасывания проекта, по проекту и фильтру: по одному ряду на каждый фильтр, который что-то отбрасывает |
| `oneuptime.telemetry.mqtt.active_connections` | Up-down counter | `1` | — | Клиенты MQTT, подключённые сейчас |
| `oneuptime.telemetry.fanin.flush.count` | Счётчик | `1` | `db.collection.name`, `outcome` | Пакеты, записанные в ClickHouse или переданные обработчику записи телеметрии, по `outcome` |
| `oneuptime.telemetry.fanin.flush.duration` | Гистограмма | `ms` | `db.collection.name`, `outcome` | Сколько длилась запись каждого пакета |
| `oneuptime.telemetry.fanin.batch.rows` | Гистограмма | `1` | `db.collection.name` | Строки в каждом пакете |
| `oneuptime.telemetry.fanin.batch.bytes` | Гистограмма | `By` | `db.collection.name` | Размер каждого пакета |
| `oneuptime.telemetry.fanin.retry.count` | Счётчик | `1` | `db.collection.name`, `oneuptime.fanin.held` | Пакеты, записанные повторно после временного сбоя |
| `oneuptime.telemetry.fanin.too_many_partitions.rows` | Счётчик | `1` | `db.collection.name` | Строки, которые ClickHouse отклонил из-за попадания в слишком много партиций и которые записаны повторно по одной |
| `oneuptime.telemetry.fanin.buffered_rows` | Gauge | `1` | `db.collection.name` | Строки, которые сейчас ждут записи |
| `oneuptime.telemetry.fanin.pending_bytes` | Gauge | `By` | — | Байты, которые сейчас ждут записи или записываются |
| `oneuptime.telemetry.fanin.active_inserts` | Gauge | `1` | — | Пакеты, которые записываются сейчас |
| `oneuptime.telemetry.fanin.capacity_waiters` | Gauge | `1` | — | Записи, которые сейчас ждут места в буфере |
| `oneuptime.telemetry.writer.request.count` | Счётчик | `1` | `db.collection.name`, `outcome` | Пакеты, принятые обработчиком записи телеметрии, по `outcome` |
| `oneuptime.telemetry.writer.request.duration` | Гистограмма | `ms` | `db.collection.name`, `outcome` | Сколько времени он потратил на каждый |
| `oneuptime.telemetry.writer.shed.count` | Счётчик | `1` | — | Пакеты, которые переполненный обработчик записи телеметрии отклонил с кодом 429 |
| `oneuptime.telemetry.writer.forward.bytes` | Счётчик | `By` | `db.collection.name`, `encoding` | Байты, которые другие поды отправили обработчику записи телеметрии, по `encoding`: `raw` или `gzip` |
| `oneuptime.telemetry.writer.forward.splits.count` | Счётчик | `1` | `db.collection.name` | Пакеты, слишком большие для обработчика записи телеметрии и поэтому разделённые надвое |
| `oneuptime.telemetry.writer.inflight` | Gauge | `1` | — | Пакеты, которые обработчик записи телеметрии записывает сейчас |
| `oneuptime.telemetry.writer.inflight_bytes` | Gauge | `By` | — | Байты, которые он записывает сейчас |
| `oneuptime.telemetry.body_store.operation.count` | Счётчик | `1` | `operation`, `outcome` | Полезные нагрузки, сохранённые, прочитанные и удалённые, пока они ждут в очереди, по `operation` и `outcome` |
| `oneuptime.telemetry.body_store.operation.duration` | Гистограмма | `ms` | `operation` | Сколько длилась каждая операция |
| `oneuptime.telemetry.body_store.bytes` | Счётчик | `By` | `operation` | Сохранённые и прочитанные байты по `operation` |
| `oneuptime.telemetry.decode_budget.wait.duration` | Гистограмма | `ms` | — | Сколько задание ждало памяти, чтобы декодировать свою полезную нагрузку |
| `oneuptime.telemetry.decode_budget.inflight_bytes` | Gauge | `By` | — | Память, которую сейчас занимают декодируемые полезные нагрузки |
| `oneuptime.telemetry.decode_budget.waiting` | Gauge | `1` | — | Задания, которые сейчас ждут этой памяти |
| `oneuptime.security.address_vault.write.count` | Счётчик | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.address_vault.outcome` | Адреса, скрытые правилом очистки и сохранённые для событий безопасности, по результату |
| `oneuptime.security.user_vault.write.count` | Счётчик | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.user_vault.outcome` | Пользователи, скрытые правилом очистки и сохранённые для событий безопасности, по результату |

### Зонды

Эти метрики записывают зонды, кроме `probe.scheduling.*`, `probe.dispatch.lag` и `probe.monitor_test.wait`, которые записывают серверы `app`, раздающие зондам работу.

| Метрика | Тип | Единица | Атрибуты | Что измеряет |
| --- | --- | --- | --- | --- |
| `probe.monitor.check.count` | Счётчик | `1` | `monitor.type`, `outcome` | Выполненные проверки мониторов по `monitor.type` и `outcome` |
| `probe.monitor.check.duration` | Гистограмма | `ms` | `monitor.type`, `outcome` | Сколько длилась каждая проверка |
| `probe.monitor.check.overlap.count` | Счётчик | `1` | `monitor.type`, `outcome` | Мониторы, выданные снова, пока их проверка ещё выполнялась, по `outcome`: `deferred` или `superseded` |
| `probe.network_device.poll.count` | Счётчик | `1` | `poll_mode`, `outcome` | Опросы сетевых устройств по `poll_mode` (`ping` или `snmp`) и `outcome` |
| `probe.network_device.poll.duration` | Гистограмма | `ms` | `poll_mode`, `outcome` | Сколько длился каждый опрос |
| `probe.network_device.poll.slots.in_use` | Gauge | `1` | — | Опросы сетевых устройств, которые выполняются сейчас |
| `probe.network_device.poll.slots.capacity` | Gauge | `1` | — | Наибольшее число опросов, которые могут выполняться одновременно (`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`) |
| `probe.network_device.poll.slots.waiting` | Gauge | `1` | — | Опросы, которые сейчас ждут свободного слота |
| `probe.certificate_revocation.cache.lookup.count` | Счётчик | `1` | `cache`, `result` | Обращения к кэшам отзыва сертификатов по `cache` (`ocsp` или `crl`) и `result` |
| `probe.certificate_revocation.crl_cache.size` | Gauge | `1` | — | Списки отзыва сертификатов, которые хранятся сейчас |
| `probe.certificate_revocation.crl_cache.bytes` | Gauge | `By` | — | Память, которую они занимают, в пределах `PROBE_CRL_CACHE_MAX_MB` |
| `probe.ingest.batch.count` | Счётчик | `1` | `outcome` | Пакеты результатов проверок, отправленные в OneUptime, по `outcome` |
| `probe.ingest.batch.duration` | Гистограмма | `ms` | `outcome` | Сколько длилась отправка каждого пакета |
| `probe.ingest.batch.size` | Гистограмма | `1` | `outcome` | Результаты проверок в каждом пакете |
| `probe.ingest.batch.bytes` | Счётчик | `By` | `outcome` | Отправленные байты |
| `probe.ingest.dropped.count` | Счётчик | `1` | `reason` | Результаты проверок, которые были отклонены или так и не доставлены, по `reason` |
| `probe.ingest.queue.size` | Gauge | `1` | — | Результаты проверок, которые сейчас ждут отправки |
| `probe.ingest.queue.bytes` | Gauge | `By` | — | Байты, которые сейчас ждут отправки |
| `probe.network_device.ingest.batch.count` | Счётчик | `1` | `outcome` | Пакеты результатов опросов, отправленные в OneUptime, по `outcome` |
| `probe.network_device.ingest.batch.duration` | Гистограмма | `ms` | `outcome` | Сколько длилась отправка каждого пакета |
| `probe.network_device.ingest.batch.size` | Гистограмма | `1` | `outcome` | Результаты опросов в каждом пакете |
| `probe.network_device.ingest.batch.bytes` | Счётчик | `By` | `outcome` | Отправленные байты |
| `probe.network_device.ingest.dropped.count` | Счётчик | `1` | `reason` | Результаты опросов, которые были отклонены или так и не доставлены, по `reason` |
| `probe.network_device.ingest.queue.size` | Gauge | `1` | — | Результаты опросов, которые сейчас ждут отправки |
| `probe.network_device.ingest.queue.bytes` | Gauge | `By` | — | Байты, которые сейчас ждут отправки |
| `probe.synthetic.slots.running` | Gauge | `1` | — | Проверки синтетических мониторов, которые выполняются сейчас |
| `probe.synthetic.slots.waiting` | Gauge | `1` | — | Проверки синтетических мониторов, которые сейчас ждут свободного слота |
| `probe.synthetic.rejected.count` | Счётчик | `1` | `reason` | Проверки синтетических мониторов, отклонённые из-за заполненной очереди |
| `probe.traceroute.skipped.count` | Счётчик | `1` | — | Трассировки маршрута после неудачной проверки, пропущенные, потому что их уже выполняется слишком много |
| `probe.scheduling.waiting` | Gauge | `1` | `lane` | Запросы зондов на работу, которые сейчас ждут слота на этом сервере `app`, по `lane`: `work` или `monitor-tests` |
| `probe.scheduling.running` | Gauge | `1` | `lane` | Запросы зондов на работу, которые сейчас выполняются на этом сервере `app` |
| `probe.scheduling.slot_wait` | Гистограмма | `ms` | `lane` | Сколько каждый запрос зонда ждал слота |
| `probe.scheduling.refused.count` | Счётчик | `1` | `lane`, `reason` | Запросы зондов, получившие ответ «занято», по `reason`: `queue-full` или `waited-too-long` |
| `probe.scheduling.reconnect.count` | Счётчик | `1` | `lane` | Ответы, в которых зонду предлагалось переподключиться, потому что запросы ждали слота на этом сервере `app`, чтобы его следующие запросы могли попасть на сервер, где есть место, по `lane` |
| `probe.dispatch.lag` | Гистограмма | `ms` | — | Насколько позже срока каждый монитор был передан своему зонду: опоздание на целый интервал или больше означает пропущенную проверку |
| `probe.monitor_test.wait` | Гистограмма | `ms` | — | Сколько каждый запуск «Протестировать монитор» ждал зонда |

### Уведомления и дежурства

Что считает каждая метрика `notification.*` и какие значения принимают её атрибуты, описано на странице [Метрики доставки уведомлений](/docs/self-hosted/notification-delivery-metrics).

This release records the incidents, alerts and episodes that call for notifications, the notifications handed to providers and how the providers said they ended, the on-call policies that could not start and the maintenance events that could not move on time, the on-call shift reminders and calendar feeds, and not yet how long after their trigger or the time they were due they went out: `notification.time_to_send` and `notification.send.lag`. `oneuptime.create_chain.unfinished_at_shutdown.count` stays empty: before a Rust server answers a create, it has run the record's rules, written its on-call policies' runs and queued the job that opens its channels, which runs even if that server stops, so nothing a create sets off is lost when a server stops. A post into a Slack, Microsoft Teams, Mattermost or Matrix channel is counted but not timed, and an on-call page sent to a custom channel does not say which channel it went to.

| Метрика | Тип | Единица | Атрибуты | Что измеряет |
| --- | --- | --- | --- | --- |
| `notification.trigger.count` | Счётчик | `1` | `notification.trigger.type`, `notification.trigger.source`, `monitor.type` | Созданные инциденты, оповещения и эпизоды, которые уведомляют людей |
| `notification.send.count` | Счётчик | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Уведомления, переданные провайдеру, по `outcome`: `success`, `failure` или `not_sent` |
| `notification.send.duration` | Гистограмма | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Сколько времени провайдер принимал каждое из них |
| `notification.time_to_send` | Гистограмма | `ms` | `notification.channel`, `notification.page.start`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Через сколько после своего триггера вызов дошёл до своего провайдера |
| `notification.send.lag` | Гистограмма | `ms` | `notification.channel`, `notification.schedule`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Через сколько после срока уведомление, отправленное позже, дошло до своего провайдера |
| `notification.delivery.count` | Счётчик | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Чем закончились уведомления, принятые провайдерами, по их собственным отчётам |
| `notification.delivery.duration` | Гистограмма | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Через сколько после того, как провайдер принял уведомление, оно завершилось |
| `oneuptime.on_call.policy_start.failure.count` | Счётчик | `1` | `on_call.page.role`, `notification.trigger.type` | Политики дежурств, которые новый инцидент, оповещение или эпизод должен был запустить для вызова, но которые не смогли запуститься, так что никого не вызвали |
| `oneuptime.create_chain.unfinished_at_shutdown.count` | Счётчик | `1` | `notification.trigger.type` | Инциденты, оповещения и эпизоды, чьи правила, вызовы и каналы ещё выполнялись, когда сервер остановился |
| `oneuptime.scheduled_maintenance.state_change.failure.count` | Счётчик | `1` | `scheduled_maintenance.state_change` | События обслуживания, которые не смогли вовремя начаться или закончиться; для каждого делается повторная попытка |
| `oncall_shift_reminders` | Счётчик | `1` | `oneuptime.oncall_shift_reminder.outcome` | Напоминания о сменах дежурств и уведомления об изменениях по результату |
| `oncall_calendar_render_duration_ms` | Гистограмма | `ms` | `oneuptime.oncall_calendar.feed_kind` | Сколько времени заняло построение календарной ленты дежурств |
| `oncall_calendar_render_events` | Гистограмма | `1` | `oneuptime.oncall_calendar.feed_kind` | События в каждой построенной календарной ленте |

### Обновления в реальном времени

Открытые у людей страницы следят за записями, которые на них показаны, с помощью обновлений в реальном времени.

This release records the pages connected and what they follow, the requests to follow records, the connections by transport, the changes queued, told and dropped, and how long a write waited to learn who could read its records before it. `oneuptime.realtime.cluster.rpc.duration` and `oneuptime.realtime.cluster.rpc.timeout.count` stay empty: a Rust server does not look for the pages listening on the other servers. It sends each change to them all, and each tells its own pages; before a write that may take a record away from someone, it asks them all who among their own pages could read it.

| Метрика | Тип | Единица | Атрибуты | Что измеряет |
| --- | --- | --- | --- | --- |
| `oneuptime.realtime.connections.active` | Gauge | `1` | — | Браузеры, подключённые сейчас |
| `oneuptime.realtime.rooms.active` | Gauge | `1` | — | Виды записей, за которыми они сейчас следят |
| `oneuptime.realtime.pending_events` | Gauge | `1` | — | Изменения, которые сейчас ждут отправки |
| `oneuptime.realtime.join.count` | Счётчик | `1` | `oneuptime.realtime.outcome` | Запросы на отслеживание записей по результату |
| `oneuptime.realtime.connection.count` | Счётчик | `1` | `oneuptime.realtime.transport` | Подключения обновлений в реальном времени по транспорту, на котором они открылись (`websocket`, `polling`), и подключения long-polling, перешедшие на WebSocket (`upgraded`) |
| `oneuptime.realtime.event.count` | Счётчик | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Изменения, поставленные в очередь, отправленные или отброшенные, по таблице, виду изменения и результату |
| `oneuptime.realtime.cluster.rpc.duration` | Гистограмма | `ms` | `oneuptime.realtime.outcome` | Сколько времени серверам понадобилось, чтобы узнать друг у друга, кто следит за изменением |
| `oneuptime.realtime.cluster.rpc.timeout.count` | Счётчик | `1` | — | Из них — завершившиеся по тайм-ауту |
| `oneuptime.realtime.before_write.decision.duration` | Гистограмма | `ms` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Сколько изменение ждало, чтобы узнать, кто может читать затронутые им записи |
| `oneuptime.realtime.before_write.decision.skipped.count` | Счётчик | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type` | Изменения, для которых не нужно было проверять, кто может читать затронутые записи |

### Рабочие процессы, сборники инструкций, Runner и ИИ

This release records the workflow runs and components, the runbook runs and steps, the calls to AI models and the tools OneUptime AI and its MCP server ran, and not yet the jobs a runner ran, which a runner records itself: `oneuptime.runner.job.count`, `oneuptime.runner.job.duration` and `oneuptime.runner.job.active`.

| Метрика | Тип | Единица | Атрибуты | Что измеряет |
| --- | --- | --- | --- | --- |
| `oneuptime.workflow.run.count` | Счётчик | `1` | `outcome`, `mode` | Запуски рабочих процессов по `outcome` и `mode` |
| `oneuptime.workflow.run.duration` | Гистограмма | `ms` | `outcome`, `mode` | Сколько длился каждый запуск |
| `oneuptime.workflow.component.count` | Счётчик | `1` | `workflow.component.id`, `outcome` | Выполненные компоненты рабочих процессов по `workflow.component.id` и `outcome` |
| `oneuptime.workflow.component.duration` | Гистограмма | `ms` | `workflow.component.id`, `outcome` | Сколько длился каждый из них |
| `oneuptime.runbook.execution.count` | Счётчик | `1` | `outcome` | Запуски сборников инструкций по `outcome` |
| `oneuptime.runbook.execution.duration` | Гистограмма | `ms` | `outcome` | Сколько длился каждый из них |
| `oneuptime.runbook.step.count` | Счётчик | `1` | `runbook.step.type`, `outcome` | Выполненные шаги сборников инструкций по `runbook.step.type` и `outcome` |
| `oneuptime.runbook.step.duration` | Гистограмма | `ms` | `runbook.step.type`, `outcome` | Сколько длился каждый шаг |
| `oneuptime.runner.job.count` | Счётчик | `1` | `job.kind`, `job.subtype`, `outcome` | Задания, выполненные Runner-ом, по `job.kind` (`runbook` или `code_fix`) и `outcome` |
| `oneuptime.runner.job.duration` | Гистограмма | `ms` | `job.kind`, `job.subtype`, `outcome` | Сколько длилось каждое задание |
| `oneuptime.runner.job.active` | Up-down counter | `1` | `job.kind` | Задания, которые сейчас выполняются на Runner-е |
| `gen_ai.client.operation.count` | Счётчик | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Вызовы модели ИИ по провайдеру, модели и `outcome` |
| `gen_ai.client.operation.duration` | Гистограмма | `ms` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Сколько длился каждый вызов |
| `gen_ai.client.token.usage` | Счётчик | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.token.type` | Использованные токены по провайдеру, модели и `gen_ai.token.type` |
| `oneuptime.ai.tool.call.count` | Счётчик | `1` | `ai.tool.name`, `outcome` | Инструменты, которые запускал OneUptime AI, по `ai.tool.name` и `outcome` |
| `oneuptime.ai.tool.call.duration` | Гистограмма | `ms` | `ai.tool.name`, `outcome` | Сколько длился каждый запуск |
| `oneuptime.mcp.tool.call.count` | Счётчик | `1` | `mcp.tool.name`, `outcome` | Вызовы инструментов, на которые ответил MCP-сервер OneUptime, по `mcp.tool.name` и `outcome` |
| `oneuptime.mcp.tool.call.duration` | Гистограмма | `ms` | `mcp.tool.name`, `outcome` | Сколько длился каждый вызов |

### Входы, лимиты, биллинг и интеграции

This release records the sign-in attempts, the requests the rate limits refused and the integrations a minute's run left due for a read, and not yet `oneuptime.license.sync.count`, `oneuptime.billing.webhook.count`, `oneuptime.billing.metered_report.count`, `oneuptime.billing.metered_report.pass.count`, `oneuptime.billing.metered_report.pass.duration`, `oneuptime.billing.metered_report.pass.projects_left` and `oneuptime.marketplace.usage_report.count`.

| Метрика | Тип | Единица | Атрибуты | Что измеряет |
| --- | --- | --- | --- | --- |
| `oneuptime.auth.attempt.count` | Счётчик | `1` | `auth.method`, `outcome` | Попытки входа по `auth.method` и `outcome` |
| `oneuptime.rate_limit.rejected.count` | Счётчик | `1` | `rate_limit.scope`, `rate_limit.granularity` | Запросы, отклонённые ограничением частоты, по `rate_limit.scope` |
| `oneuptime.rate_limit.unavailable.count` | Счётчик | `1` | — | Проверки ограничения частоты, которые не удалось выполнить, потому что Valkey не отвечал |
| `oneuptime.connection_read.due_unclaimed` | Гистограмма | `1` | `connection.kind`, `reason` | Интеграции, для которых подошло время чтения по расписанию, но которые ежеминутный запуск оставил следующему, по `connection.kind` и `reason` |
| `oneuptime.license.sync.count` | Счётчик | `1` | `outcome` | Проверки лицензии Enterprise по `outcome` |
| `oneuptime.billing.webhook.count` | Счётчик | `1` | `billing.event.type`, `outcome` | Обработанные события провайдера биллинга по `billing.event.type` и `outcome` |
| `oneuptime.billing.metered_report.count` | Счётчик | `1` | `billing.product`, `outcome` | Отчёты об использовании, отправленные в биллинг, по `billing.product` и `outcome` |
| `oneuptime.billing.metered_report.pass.count` | Счётчик | `1` | `event` | Проходы ежедневного отчёта об использовании по всем проектам, по `event`: `started` или `finished` |
| `oneuptime.billing.metered_report.pass.duration` | Гистограмма | `s` | — | Сколько длился проход |
| `oneuptime.billing.metered_report.pass.projects_left` | Gauge | `1` | — | Проекты, о которых текущему проходу ещё предстоит отчитаться |
| `oneuptime.marketplace.usage_report.count` | Счётчик | `1` | `marketplace.provider`, `outcome` | Отчёты об использовании, отправленные в облачный маркетплейс, по `marketplace.provider` и `outcome` |

## Устранение неполадок

:::details Ничего не приходит
Убедитесь, что заданы и конечная точка, и заголовки (или `none`), а в Docker Compose — что переключатель `DISABLE_TELEMETRY_FOR_*` каждого сервиса равен `false`. Затем перезапустите OneUptime. При запуске он пишет в журнал предупреждение, если не может прочитать заголовок или ничего не отправляет, и указывает причину.
:::

:::details «Мониторинг этого OneUptime» включён, но ничего не приходит
Его страница в Admin Dashboard называет причину, когда может её определить: в окружении задана собственная конечная точка, и сервисы отправляют данные туда; `DISABLE_TELEMETRY_INGESTION` равно `true`, поэтому этот сервер не принимает телеметрию; или ключ приёма проекта удалён, выключен или истёк, и тогда выключение и повторное включение переключателя создаёт новый ключ. Глобальный зонд начинает отправку при следующем выходе на связь с OneUptime, в течение минуты.
:::

:::details Порт метрик не отвечает
При запуске OneUptime пишет в журнал одну строку с причиной: значение настройки — не порт, порт занят другим процессом или собственная телеметрия сервиса выключена. В Docker Compose порт не публикуется: собирайте метрики из Docker-сети OneUptime, а метрики зонда — на `127.0.0.1` его сервера.
:::

:::details ServiceMonitor или PrometheusRule не создан
В кластере нет CRD Prometheus Operator, и об этом сказано в заметках, которые вывел `helm install`. Установите Prometheus Operator (его устанавливает kube-prometheus-stack), затем снова выполните `helm upgrade`.
:::

:::details Prometheus не собирает метрики по ServiceMonitor
Ваш Prometheus выбирает ServiceMonitor-ы и правила по их меткам. Укажите его метку в `metrics.serviceMonitor.labels` и `metrics.prometheusRule.labels`, например `release: kube-prometheus-stack`.
:::

:::details В проекте OneUptime счётчик только растёт
Метрики приходят как накопительные итоги. Задайте темпоральность метрик `delta`, как описано в разделе [Проект OneUptime](#проект-oneuptime).
:::

## Дальнейшие шаги

:::cards
- [Метрики доставки уведомлений](/docs/self-hosted/notification-delivery-metrics): Что считают метрики уведомлений и какие SLO на них задать.
- [PromQL](/docs/telemetry/promql): Стройте графики и выполняйте запросы по любой из этих метрик в проекте.
- [Мониторинг метрик](/docs/monitor/metrics-monitor): Оповещения по любой из них.
- [Архитектура](/docs/self-hosted/architecture): Сервисы, от которых они приходят.
:::
