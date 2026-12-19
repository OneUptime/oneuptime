# OneUptime überwachen

OneUptime zeichnet im laufenden Betrieb auf, wie es ihm geht: die Anfragen, die es beantwortet, die Jobs, die es in Warteschlangen stellt und ausführt, seine Datenbanken, seine Event-Loop, die Telemetrie, die es annimmt, und die Benachrichtigungen, die es sendet, dazu Traces und Logs derselben Arbeit. Senden Sie sie an ein OneUptime-Projekt, einen OpenTelemetry Collector, Datadog oder Prometheus und Grafana, und Sie sehen eine langsame Warteschlange oder einen fehlschlagenden Job, bevor die Personen es merken, die sich auf OneUptime verlassen.

:::cards
- [An dieses OneUptime senden](#an-dieses-oneuptime-senden): Ein Schalter im Admin Dashboard, mit einem Projekt, einem Dashboard und Warnungen.
- [Einschalten](#einschalten): Die Einstellungen des Exporters und der Schalter jedes Docker-Compose-Dienstes.
- [Wohin senden](#wohin-senden): Ein OneUptime-Projekt, ein Collector, Datadog, Prometheus.
- [Warnungen für den Einstieg](#warnungen-für-den-einstieg): Sieben Warnungen, jede mit ihrer Abfrage.
- [Die Metriken](#die-metriken): Jede Metrik, mit ihrer Einheit und ihren Attributen.
:::

## So funktioniert es

```mermaid title="Zwei Wege nach außen"
flowchart TB
    oneuptime["Die Dienste von OneUptime:<br/>App, Worker, Sonden, Runner"]
    otlp["OTLP über HTTP:<br/>Traces, Metriken, Logs"]
    scrape["/metrics auf einem Port<br/>jedes Dienstes"]
    backend["Ein OneUptime-Projekt,<br/>ein Collector, Datadog,<br/>Prometheus"]
    prometheus["Prometheus,<br/>dann Grafana"]
    oneuptime -->|"sendet"| otlp
    otlp --> backend
    oneuptime -->|"stellt bereit"| scrape
    prometheus -->|"ruft ab"| scrape
```

OneUptime sendet seine Traces, Metriken und Logs über OTLP an den Endpunkt, den Sie festlegen, und kann dieselben Metriken auch im Format von Prometheus bereitstellen, damit ein Prometheus sie abruft. Nutzen Sie einen der beiden Wege oder beide: Sie lesen dieselben Metriken.

## Bevor Sie beginnen

- **Senden Sie sie, wo möglich, an ein anderes OneUptime.** OneUptime Cloud oder eine zweite Installation informiert Sie weiter, während diese hier langsam oder ausgefallen ist. Eine Installation, die sich selbst überwacht, wie es [An dieses OneUptime senden](#an-dieses-oneuptime-senden) einrichtet, informiert niemanden mehr, sobald sie stoppt, und solange sie überlastet ist, erhöht ihre eigene Telemetrie die Last.
- **Lassen Sie die Protokollstufe auf INFO, wenn es an sich selbst sendet.** Bei DEBUG protokolliert OneUptime, während es Telemetrie annimmt, sodass die Logs, die es an sich selbst sendet, weitere Logs erzeugen und diese wiederum weitere. Der Schalter im Admin Dashboard hält die Logs, die es sendet, bei INFO und darüber. Ist Ihr eigener Endpunkt dieses OneUptime, lassen Sie `LOG_LEVEL` in `config.env` bzw. `logLevel` im Helm-Chart auf `INFO` oder höher.
- **Überwachen Sie es zusätzlich von außen.** Seine eigene Telemetrie stoppt, wenn es selbst stoppt. Lassen Sie es einen Heartbeat an OneUptime Cloud senden, mit `SELF_HEARTBEAT_URL` in Docker Compose oder `selfMonitoring.heartbeatUrl` im Helm-Chart, dann erfahren Sie, wenn es stoppt. Die Anleitungen [Docker Compose](/docs/installation/docker-compose) und [Kubernetes und Helm](/docs/installation/kubernetes) beschreiben das unter „OneUptime von außen überwachen“.

## An dieses OneUptime senden

Auf einem selbst gehosteten OneUptime sendet ein einziger Schalter seine Telemetrie an ein eigenes Projekt, ohne Änderung an `config.env` oder den Helm-Werten und ohne Neustart. Ein Master-Admin öffnet **Admin Dashboard → Einstellungen → Server → Dieses OneUptime überwachen**, das auch die Zeile **OneUptime überwachen** am Fuß von **OneUptime-Zustand** öffnet, und schaltet **Eigene Telemetrie von OneUptime senden** ein. Der Schalter legt Folgendes an oder findet wieder, was er zuvor angelegt hat:

- Ein Projekt, **OneUptime (this instance)**, dessen Eigentümer der Master-Admin ist, der den Schalter eingeschaltet hat.
- Darin ein [Ingestion-Schlüssel](/docs/telemetry/ingestion-keys) vom Typ Server, mit dem die Dienste von OneUptime senden.
- Ein Dashboard, **OneUptime**: Anfragen und 5xx-Antworten nach Route, die in jeder Warteschlange wartenden Jobs, die Verbindungen der Datenbank, welche Telemetrie angenommen und welche abgewiesen wurde, die Event-Loop und der Arbeitsspeicher jedes Dienstes sowie die gesendeten und fehlgeschlagenen Benachrichtigungen.
- Eine [Metriken-Überwachung](/docs/monitor/metrics-monitor) für jede der [Warnungen unten](#warnungen-für-den-einstieg) außer `OneUptimeMetricsDown`, die eine Reihe liest, die nur Prometheus aufzeichnet. Jede öffnet eine Warnung.

Innerhalb einer Minute beginnt jeder Serverprozess von OneUptime, seine Metriken, Traces und Logs dorthin zu senden, als Dienst `api`, und jede globale Sonde tut es ebenfalls bei ihrer nächsten Rückmeldung, als `probe`. Die Seite führt jeden Dienst auf, sobald er eintrifft, mit dem Zeitpunkt, zu dem er sich zuletzt gemeldet hat. Die Sonden eines Projekts, der Runner und der Ingress senden nichts dorthin.

Solange er eingeschaltet ist:

- **Die eigenen Schalter der Dienste treten zurück.** Ein `DISABLE_TELEMETRY_FOR_APP` oder `DISABLE_TELEMETRY_FOR_PROBE` mit `true` oder ein `disableTelemetryCollection` mit `true` im Helm-Chart hält die Telemetrie des Servers und der globalen Sonden nicht mehr ausgeschaltet.
- **Ein eigener Endpunkt hat Vorrang.** Ein Dienst, dessen Umgebung einen nennt, mit `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` oder `openTelemetryExporter.endpoint`, sendet wie bisher dorthin und nicht an dieses Projekt. Die Seite sagt das.
- **Es schaukelt sich nicht selbst auf.** Es sendet nur Logs ab INFO, was auch immer `LOG_LEVEL` sagt. Die Anfragen, die seine eigene Telemetrie hereinbringen, werden weder als Traces erfasst noch bei DEBUG protokolliert, und alles, was es sendet, trägt das Ressourcenattribut `oneuptime.self` mit dem Wert `true`.

Schalten Sie den Schalter aus, und jeder Dienst hört innerhalb einer Minute auf zu senden. Das Projekt, sein Dashboard, seine Monitore und deren Daten bleiben erhalten, und wenn Sie ihn wieder einschalten, wird an dasselbe Projekt gesendet. Ein Dashboard oder Monitor, den Sie gelöscht haben, wird nicht erneut angelegt. Ein gelöschtes Projekt wird mit allem darin neu angelegt, und ein Schlüssel, der gelöscht oder ausgeschaltet wurde oder abgelaufen ist, wird ersetzt.

Das Projekt liegt auf dem OneUptime, das es überwacht, daher verstummt es, wenn OneUptime stoppt. Lassen Sie zusätzlich einen Heartbeat an ein anderes OneUptime laufen, wie [Bevor Sie beginnen](#bevor-sie-beginnen) sagt: Die Seite zeigt, ob dieser Heartbeat beantwortet wird. OneUptime Cloud hat keinen solchen Schalter, da sein eigenes Team es überwacht.

## Einschalten

Richten Sie OneUptime auf einen Endpunkt aus, der OTLP über HTTP annimmt:

:::tabs
@tab Kubernetes
```yaml
openTelemetryExporter:
  endpoint: https://oneuptime.example.com/otlp
  headers: x-oneuptime-token=YOUR_INGESTION_KEY
```
Jeder Pod, der den Code von OneUptime ausführt, sendet sie: `app`, `worker`, die Sonden, `nginx`, der globale Runner und die übrigen. Ein Workload, dessen `disableTelemetryCollection` auf `true` steht, sendet nichts; standardmäßig steht es bei jedem auf `false`.
@tab Docker Compose
```bash
OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT=https://oneuptime.example.com/otlp
OPENTELEMETRY_EXPORTER_OTLP_HEADERS=x-oneuptime-token=YOUR_INGESTION_KEY
DISABLE_TELEMETRY_FOR_APP=false
DISABLE_TELEMETRY_FOR_PROBE=false
DISABLE_TELEMETRY_FOR_RUNNER=false
DISABLE_TELEMETRY_FOR_INGRESS=false
```
Setzen Sie sie in `config.env` und führen Sie dann `npm start` aus. Jeder Dienst hat einen eigenen Schalter, und jeder steht in `config.example.env` auf `true`, sodass ein Dienst nichts sendet, bis sein Schalter auf `false` steht.
:::

| Schalter | Die Docker-Compose-Dienste, die er abdeckt |
| --- | --- |
| `DISABLE_TELEMETRY_FOR_APP` | `app` sowie `worker`, `critical-worker` und `telemetry-writer`, die `docker-compose.scale.yml` hinzufügt |
| `DISABLE_TELEMETRY_FOR_PROBE` | `probe-1` und `probe-2` |
| `DISABLE_TELEMETRY_FOR_RUNNER` | `global-runner`, der Runbooks und Codekorrekturen ausführt |
| `DISABLE_TELEMETRY_FOR_INGRESS` | `ingress`, der nginx vor OneUptime |

OneUptime hängt `/v1/traces`, `/v1/metrics` und `/v1/logs` selbst an den Endpunkt an. Ohne Header sendet es nichts: Schreiben Sie jeden als `name=value` und trennen Sie mehrere mit `;`. Für einen Collector, der keinen Header verlangt, etwa einen OpenTelemetry Collector, den Datadog Agent oder Prometheus, setzen Sie die Header auf `none`. Beim Start protokolliert OneUptime eine Warnung, wenn es nichts sendet, und nennt den Grund.

### Die Einstellungen

| Docker Compose (`config.env`) | Helm-Chart | Was sie bewirkt |
| --- | --- | --- |
| `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | `openTelemetryExporter.endpoint` | Wohin Traces, Metriken und Logs gesendet werden, über OTLP und HTTP |
| `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` | `openTelemetryExporter.headers` | Die Header, mit denen sie gesendet werden, oder `none` |
| — | `openTelemetryExporter.existingSecret.name` | Ein eigenes Secret, das die Header enthält, sodass keine Pod-Spezifikation sie enthält |
| `OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY` | `openTelemetryExporter.metricsTemporality` | `delta` für ein OneUptime-Projekt; leer, also laufende Summen, für Prometheus und die meisten anderen Backends |
| `OPENTELEMETRY_TRACES_SAMPLE_RATIO` | `openTelemetryExporter.tracesSampleRatio` | Der Anteil der Anfragen, Jobs und geplanten Läufe, deren Traces gesendet werden, von `0` bis `1` |
| `OPENTELEMETRY_PROMETHEUS_PORT` | `metrics.prometheus.port` | Der Port des Prometheus-Endpunkts: siehe [Prometheus und Grafana](#prometheus-und-grafana) |

## Wohin senden

### Ein OneUptime-Projekt

Senden Sie sie an ein Projekt in OneUptime Cloud, mit `https://oneuptime.com/otlp` als Endpunkt, oder an eines auf einer zweiten eigenen Installation. Erstellen Sie in diesem Projekt einen [Ingestion-Schlüssel](/docs/telemetry/ingestion-keys) vom Typ Server und senden Sie ihn als `x-oneuptime-token=YOUR_INGESTION_KEY`. Für ein Projekt auf diesem OneUptime legt der Schalter im Admin Dashboard das Projekt und seinen Schlüssel für Sie an: siehe [An dieses OneUptime senden](#an-dieses-oneuptime-senden).

Setzen Sie die Temporalität der Metriken auf `delta`: Die Diagramme des Projekts addieren die Punkte jedes Schritts, daher lesen sie die Anzahlen und Perzentile eines Zeitraums nur aus Deltas genau. Die Dienste erscheinen unter **Telemetrie**, jeder unter seinem eigenen Namen. Stellen Sie jede Metrik im [Metrik-Explorer](/docs/telemetry/metrics-explorer) dar, oder fragen Sie sie mit [PromQL](/docs/telemetry/promql) ab, wo die Namen der [Warnungen unten](#warnungen-für-den-einstieg) unverändert funktionieren. Um benachrichtigt zu werden, erstellen Sie eine [Metriken-Überwachung](/docs/monitor/metrics-monitor), die einen PromQL-Ausdruck beobachtet.

### Ein OpenTelemetry Collector

Ein Collector nimmt OTLP über HTTP auf Port 4318 an und leitet es an jedes Backend weiter, das seine Exporter erreichen:

```yaml title="otel-collector.yaml"
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
```

Setzen Sie den Endpunkt von OneUptime auf den Collector, etwa `http://otel-collector:4318`, und seine Header auf `none`.

### Datadog

Der Datadog Agent nimmt OTLP an, sobald sein Receiver eingeschaltet ist. Starten Sie den Agent mit `DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318` und für die Logs mit `DD_LOGS_ENABLED=true` und `DD_OTLP_CONFIG_LOGS_ENABLED=true`. Setzen Sie dann den Endpunkt von OneUptime auf den Agent, etwa `http://datadog-agent:4318`, und seine Header auf `none`.

### Prometheus und Grafana

Prometheus liest die Metriken von OneUptime auf eine von zwei Arten:

- **Es ruft sie ab.** Jeder Dienst von OneUptime stellt seine Metriken im Format von Prometheus unter `/metrics` bereit, auf dem Port, den `OPENTELEMETRY_PROMETHEUS_PORT` nennt (`metrics.prometheus` im Helm-Chart). Das Chart kann einen ServiceMonitor, die Warnungen unten und ein Grafana-Dashboard hinzufügen. Dafür ist kein OTLP-Endpunkt nötig.
- **OneUptime sendet sie.** Starten Sie Prometheus 3 mit `--web.enable-otlp-receiver`, setzen Sie den Endpunkt von OneUptime auf `http://prometheus:9090/api/v1/otlp` und seine Header auf `none`, und lassen Sie die Temporalität der Metriken leer. Prometheus hängt dann die Einheit jeder Metrik an ihren Namen an, `http_server_request_duration_milliseconds_bucket` für `http.server.request.duration`, und ein Gauge in `1` endet auf `_ratio`. Sein Label `job` ist der Name des Dienstes. Die Warnungen und das Dashboard unten lesen die abgerufenen Namen: Hängen Sie an jeden Namen die Einheit an, um sie auf diesem Weg zu lesen.

Die abgerufenen Namen sind die Namen der Metriken mit `_` für jeden `.`. Ein Zähler endet auf `_total`, ein Histogramm besteht aus `_bucket`, `_sum` und `_count`, und die Einheit steht nicht im Namen: `worker.job.count` ist `worker_job_count_total`, und `http.server.request.duration` ist `http_server_request_duration_bucket`. Die Attribute jeder Metrik sind ihre Labels, ebenfalls mit `_` für `.`. `target_info` enthält die eigenen Attribute des Dienstes, etwa `service_name`. Zähler und Histogramme sind laufende Summen, was auch immer die Temporalität der Metriken sagt. Jede Metrik behält in jedem Dienst höchstens 5.000 Serien, wie es auch der OTLP-Export tut.

Der Port ist nie öffentlich. Das Helm-Chart stellt ihn über einen eigenen ClusterIP-Service jedes Workloads bereit, `<release>-<workload>-metrics`, den kein Ingress, keine Gateway-Route und kein LoadBalancer bereitstellt. Docker Compose veröffentlicht keinen Port dafür.

#### Auf Kubernetes

Mit kube-prometheus-stack, dessen Prometheus und Grafana finden, was mit dem Namen seines Releases gelabelt ist:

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

- `serviceMonitor` fügt einen ServiceMonitor hinzu, `<release>-metrics`, der die Pods von `app`, `worker`, `critical-worker`, `telemetry-writer`, `ingest` und den Sonden abruft, jeden Workload, der eingeschaltet ist und Telemetrie sendet. Er schaltet auch den Metrik-Port ein.
- `prometheusRule` fügt die [Warnungen unten](#warnungen-für-den-einstieg) als PrometheusRule hinzu, `<release>-metrics`.
- `grafanaDashboard` fügt eine ConfigMap hinzu, `<release>-grafana-dashboard`, mit dem Label `grafana_dashboard: "1"`, die der Sidecar von Grafana lädt. `metrics.grafanaDashboard.namespace` legt sie in den Namespace von Grafana statt in den des Releases.

Jede dieser Einstellungen ist standardmäßig ausgeschaltet. Der ServiceMonitor und die PrometheusRule werden nur angelegt, wo der Cluster die CRDs des Prometheus Operator hat; anderswo gelingt `helm install` trotzdem, und seine Hinweise sagen, was ausgelassen wurde. Mit einer eigenen Scrape-Konfiguration setzen Sie stattdessen nur `metrics.prometheus.enabled: true` und rufen den Port `metrics` der Services `<release>-<workload>-metrics` ab.

#### Mit Docker Compose

Wählen Sie in `config.env` den Port und schalten Sie dann die Telemetrie der App ein:

```bash
OPENTELEMETRY_PROMETHEUS_PORT=9464
DISABLE_TELEMETRY_FOR_APP=false
```

Führen Sie `npm start` aus. Der Port wird nicht veröffentlicht: Betreiben Sie Prometheus im Docker-Netzwerk von OneUptime und rufen Sie den Dienst über seinen Namen ab. `worker`, `critical-worker` und `telemetry-writer` aus `docker-compose.scale.yml` stellen ihre Metriken auf demselben Port bereit.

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

Die Sonden teilen das eigene Netzwerk des Servers, daher stellt jede ihre Metriken nur auf `127.0.0.1` bereit, auf einem eigenen Port: Setzen Sie `GLOBAL_PROBE_1_PROMETHEUS_PORT`, und `GLOBAL_PROBE_2_PROMETHEUS_PORT` für eine zweite Sonde, und setzen Sie `DISABLE_TELEMETRY_FOR_PROBE=false`, um ihre Telemetrie einzuschalten. Ein Prometheus auf demselben Server scrapt `127.0.0.1` auf diesen Ports.

#### Das Grafana-Dashboard

Das Dashboard des Charts, `HelmChart/Public/oneuptime/files/grafana-dashboard.json` im OneUptime-Repository, lässt sich in jedes Grafana importieren: Öffnen Sie **Dashboards**, klicken Sie auf **New** und dann auf **Import**, und fügen Sie es ein. Es fragt nach der Prometheus-Datenquelle, die OneUptime abruft, und hat je eine Zeile für Anfragen, Jobs und Warteschlangen, Prozesse, die Datenbank, die Telemetrie-Aufnahme und Benachrichtigungen. Seine Panels gehen von diesen Abfragen aus:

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

## Warnungen für den Einstieg

Sieben Warnungen, die die meisten Installationen brauchen, mit den Schwellenwerten, die die PrometheusRule des Helm-Charts verwendet. Jede Abfrage liest die abgerufenen Namen. Das Chart setzt `namespace="oneuptime", job=~"oneuptime-.+-metrics"` in jeden Selektor, für ein Release namens `oneuptime` im Namespace `oneuptime`, damit sie nur die Pods dieses Releases lesen. Mit einem eigenen Prometheus setzen Sie stattdessen den Selektor Ihrer OneUptime-Scrape-Jobs ein, etwa `job=~"oneuptime-.+"`.

Erstellen Sie in einem OneUptime-Projekt eine [Metriken-Überwachung](/docs/monitor/metrics-monitor), die den Ausdruck ohne den Selektor beobachtet, und verschieben Sie seinen Vergleich nach **Wann alarmieren**.

### OneUptimeCriticalJobFailing

Ein Job der Warteschlange `WorkerCritical` ist in 15 Minuten 3-mal oder öfter fehlgeschlagen oder in eine Zeitüberschreitung gelaufen. Diese Warteschlange führt die Bereitschaftsalarmierung, Eskalationen sowie die Heartbeat-, Online-Status- und SLA-Prüfungen aus, daher werden Alarmierungen und Vorfälle womöglich nicht verschickt. Die Warnung wird nach 5 Minuten ausgelöst, mit dem Schweregrad critical.

```text title="PromQL"
sum by (namespace, messaging_operation_name) (
  increase(worker_job_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", messaging_destination_name="WorkerCritical", outcome=~"failure|timeout"}[15m])
) >= 3
```

Die Fehler des Jobs stehen in den Logs des Workers, unter dem Namen des Jobs, oder in den Logs der kritischen Worker, wo diese die Warteschlange übernehmen.

### OneUptimeCronFailing

Ein geplanter Job ist in 15 Minuten 3-mal oder öfter fehlgeschlagen. In einer Sonde holen diese Jobs die Monitore ab, die sie prüft, und melden, dass sie lebt. Die Warnung wird nach 5 Minuten ausgelöst.

```text title="PromQL"
sum by (namespace, job, cron_job) (
  increase(oneuptime_cron_run_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", outcome="error"}[15m])
) >= 3
```

Die Fehler des Jobs stehen in den Logs des Dienstes, der ihn ausführt.

### OneUptimeQueueBacklogGrowing

Mehr als 1.000 Jobs warten in einer Warteschlange, und mehr als vor 30 Minuten: Die Worker nehmen sie langsamer an, als sie kommen. Die Warnung wird nach 15 Minuten ausgelöst.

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

Fügen Sie Worker hinzu, oder finden Sie den langsamen Job in den Traces des Workers: `worker.job.duration` und `worker.job.wait.duration` zeigen, in welcher Warteschlange er steht.

### OneUptimeEventLoopLagHigh

Die Event-Loop eines Prozesses war 10 Minuten lang mehr als 500 ms verspätet (p99): Jede Anfrage, jeder Job und jeder Timer in diesem Prozess wartet ebenso lange. Ein CPU-Limit, das den Pod drosselt, oder eine lange Aufgabe, die die Kontrolle nie abgibt, verursacht das.

```text title="PromQL"
max by (namespace, job, pod) (
  process_runtime_nodejs_eventloop_lag{namespace="oneuptime", job=~"oneuptime-.+-metrics", quantile="p99"}
) > 500
```

Jede Messung der Verzögerung deckt die Zeit seit der vorherigen ab. Sind sowohl der OTLP-Export als auch der Prometheus-Endpunkt eingeschaltet, wechseln sie sich ab, sodass jeder einen Teil der Zeit sieht und eine kurze Spitze womöglich nur in einem von beiden erscheint.

### OneUptimeDatabaseConnectionsWaiting

Abfragen in einem Prozess haben 10 Minuten lang auf eine PostgreSQL-Verbindung gewartet: Sein Pool ist voll.

```text title="PromQL"
max by (namespace, job, pod, db_pool_role) (
  db_client_connection_count{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="pending"}
) > 0
```

Suchen Sie in `db.client.operation.duration` und den Traces nach langsamen Abfragen, oder geben Sie dem Pool mehr Verbindungen, im Rahmen dessen, was PostgreSQL erlaubt.

### OneUptimeServerErrors

Mehr als 5 % der Anfragen, die ein Dienst in 5 Minuten beantwortet hat, waren 5xx-Fehler, während er mehr als eine Anfrage alle 10 Sekunden beantwortete, und das 10 Minuten lang.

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

Die Ursachen der Fehler stehen in den Logs und Traces des Dienstes. `http.route` zeigt, welche Route sie beantwortet.

### OneUptimeMetricsDown

Prometheus konnte einen OneUptime-Pod 5 Minuten lang nicht abrufen: Er ist ausgefallen, startet neu oder stellt seine Metriken nicht bereit, und die anderen Warnungen können ihn währenddessen nicht sehen.

```text title="PromQL"
up{namespace="oneuptime", job=~"oneuptime-.+-metrics"} == 0
```

Die Warnung liest `up`, das Prometheus bei jedem Abruf aufzeichnet, daher hat ein OneUptime-Projekt keine solche Serie. Lassen Sie dort einen Monitor eine Warnung auslösen, wenn die Metriken nicht mehr ankommen, und überwachen Sie OneUptime mit einem Heartbeat von außen.

## Die Metriken

Jede Metrik, die OneUptime über sich selbst aufzeichnet, nach dem, was sie misst. Die Namen sind die von OpenTelemetry; beim Abruf wird ein `.` zu einem `_`, wie unter [Prometheus und Grafana](#prometheus-und-grafana). Ein Zähler wächst nur: Lesen Sie seine Rate. Ein Histogramm zählt Werte in Buckets: Lesen Sie seine Perzentile. Ein Gauge und ein Up-Down-Zähler sind ein Wert, wie er gerade ist; im Format von Prometheus ist ein Up-Down-Zähler ein Gauge.

Jedes Attribut enthält einen von wenigen Werten, etwa den Namen einer Warteschlange oder das Muster einer Route, nie eine Person oder einen Datensatz. Die Ausnahmen sind `oneuptime.telemetry.ingest.dropped.count`, die das Projekt und den Drop-Filter nennt, und die Benachrichtigungsmetriken, die einen benutzerdefinierten Kanal nennen. Jede Metrik trägt außerdem die eigenen Attribute des Dienstes: `service.name` und auf Kubernetes seinen Pod, Namespace und Knoten.

Eine Metrik erscheint, sobald OneUptime sie zum ersten Mal aufzeichnet: die einer Sonde nur in den Sonden und die eines Jobs, sobald ein Job läuft.

This release records the tables of HTTP requests; background jobs and queues; scheduled jobs; Valkey, caches and locks; health checks, logs and faults; telemetry ingestion; probes; notifications and on-call; live updates; workflows, runbooks, the runner and AI; and sign-ins, limits, billing and integrations, but for what the note above each leaves out. It does not record the other tables yet, so their metrics, and the panels and alerts that read them, stay empty: databases. The Node.js processes table is the Node.js server's: a Rust server has no event loop or JavaScript heap to measure, so `OneUptimeEventLoopLagHigh` never fires.

### HTTP-Anfragen

Jede Anfrage, die ein OneUptime-Server beantwortet, und jede Anfrage, die er an einen anderen Server stellt. `http.route` ist das Muster der Route, etwa `/api/monitor/:id`, oder `unmatched` für eine Anfrage, die keine Route angenommen hat: nie die Adresse selbst. This release records the requests a server answers, and not yet those it makes to other servers: `http.client.request.count` and `http.client.request.duration`.

| Metrik | Typ | Einheit | Attribute | Was sie misst |
| --- | --- | --- | --- | --- |
| `http.server.request.count` | Zähler | `1` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Beantwortete Anfragen |
| `http.server.request.duration` | Histogramm | `ms` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Wie lange die Beantwortung jeder Anfrage dauerte |
| `http.server.active_requests` | Up-Down-Zähler | `1` | `http.request.method` | Anfragen, die gerade beantwortet werden |
| `http.server.request.body.size` | Histogramm | `By` | `http.request.method`, `http.route` | Die Größe des Bodys jeder Anfrage |
| `http.server.response.body.size` | Histogramm | `By` | `http.request.method`, `http.route`, `status_class` | Die Größe des Bodys jeder Antwort |
| `http.client.request.count` | Zähler | `1` | `http.request.method`, `http.response.status_code`, `http.response.status_class`, `http.client.target`, `http.client.library` | Anfragen, die OneUptime an andere Server gestellt hat: `http.client.target` ist `internal` für seine eigenen Dienste, `external` für die übrigen |
| `http.client.request.duration` | Histogramm | `ms` | `http.request.method`, `http.response.status_class`, `http.client.target`, `http.client.library` | Wie lange jede dieser Anfragen dauerte |

### Hintergrundjobs und Warteschlangen

Die Jobs, die OneUptime in PostgreSQL in Warteschlangen stellt und im Hintergrund ausführt: Telemetrie-Aufnahme, Benachrichtigungen, Bereitschaftsalarmierung, die Ergebnisse von Monitoren und die übrigen. `messaging.destination.name` ist die Warteschlange und `messaging.operation.name` der Job.

| Metrik | Typ | Einheit | Attribute | Was sie misst |
| --- | --- | --- | --- | --- |
| `worker.job.count` | Zähler | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Ausgeführte Jobs, nach `outcome`: `success`, `failure`, `timeout` oder `delayed` für einen Job, der zurück in seine Warteschlange gestellt wurde, um später zu laufen |
| `worker.job.duration` | Histogramm | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Wie lange jeder Job lief |
| `worker.job.active` | Up-Down-Zähler | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Jobs, die gerade laufen |
| `worker.job.wait.duration` | Histogramm | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Wie lange jeder Job in seiner Warteschlange wartete, bevor ein Worker ihn startete |
| `worker.job.retry.count` | Zähler | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Jobs, die nach einem fehlgeschlagenen Versuch erneut gestartet wurden |
| `worker.job.stalled.count` | Zähler | `1` | `messaging.system`, `messaging.destination.name` | Jobs, deren Worker ihre Sperre nicht mehr erneuerte, bevor sie fertig waren |
| `worker.error.count` | Zähler | `1` | `messaging.system`, `messaging.destination.name` | Fehler des Workers einer Warteschlange selbst, etwa eine verlorene Verbindung zu PostgreSQL |
| `queue.enqueue.count` | Zähler | `1` | `messaging.system`, `messaging.destination.name`, `outcome` | Jobs, die einer Warteschlange hinzugefügt wurden, nach `outcome`: `enqueued`, `deduplicated` oder `error` für einen, der nicht hinzugefügt werden konnte, etwa einen, der abgewiesen wurde, während das Warteschlangen-Valkey fehlt |
| `queue.size` | Gauge | `1` | `messaging.system`, `messaging.destination.name`, `state` | Jobs, die gerade in jeder Warteschlange sind, nach `state`: `waiting`, `active`, `delayed`, `failed` und die übrigen |

### Geplante Jobs

Die Jobs, die OneUptime nach einem Zeitplan ausführt, etwa das Abholen der Monitore durch die Sonden oder das Aufräumen alter Daten. `cron.job` ist der Name des Jobs.

| Metrik | Typ | Einheit | Attribute | Was sie misst |
| --- | --- | --- | --- | --- |
| `oneuptime.cron.run.count` | Zähler | `1` | `cron.job`, `cron.runner`, `outcome` | Läufe, nach `outcome`: `success`, `error` oder `skipped` |
| `oneuptime.cron.run.duration` | Histogramm | `ms` | `cron.job`, `cron.runner`, `outcome` | Wie lange jeder Lauf dauerte |
| `oneuptime.cron.skipped.count` | Zähler | `1` | `cron.job`, `reason` | Übersprungene Läufe, etwa wenn der vorherige Lauf die Sperre des Jobs noch hielt |

### Datenbanken

Das eigene PostgreSQL, ClickHouse und Valkey von OneUptime. `db.system.name` nennt die Datenbank und `db.pool.role` den PostgreSQL-Pool: `primary` oder `replica`.

| Metrik | Typ | Einheit | Attribute | Was sie misst |
| --- | --- | --- | --- | --- |
| `db.client.operation.count` | Zähler | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Ausgeführte Abfragen und Befehle |
| `db.client.operation.duration` | Histogramm | `ms` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Wie lange jeder Vorgang dauerte |
| `db.client.error.count` | Zähler | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `error.type` | Fehlgeschlagene Abfragen und Pool-Vorgänge, nach `error.type` |
| `db.client.slow_query.count` | Zähler | `1` | `db.system.name`, `cause` | Abfragen, die langsamer als der Schwellenwert für langsame Abfragen waren, nach `cause`: die `database` oder die eigene `event_loop` des Prozesses |
| `db.client.lock_contention.count` | Zähler | `1` | `db.system.name`, `db.response.status_code` | Sperr-Zeitüberschreitungen (55P03) und Deadlocks (40P01) von PostgreSQL |
| `db.client.timeout.count` | Zähler | `1` | `db.system.name`, `reason` | Abfragen und Wartevorgänge auf eine Verbindung, die in eine Zeitüberschreitung liefen |
| `db.client.connection.count` | Gauge | `1` | `db.system.name`, `db.pool.role`, `state` | PostgreSQL-Verbindungen jedes Pools, nach `state`: `used`, `idle` oder `pending` für eine Abfrage, die auf eine wartet |
| `oneuptime.db.read_replica.read.count` | Zähler | `1` | `db.system.name`, `outcome` | Lesezugriffe, die das Lesereplikat bediente oder die auf dem Primärserver blieben, nach `outcome` |
| `oneuptime.db.queue_job_connections.running` | Gauge | `1` | — | PostgreSQL-Verbindungen, die Hintergrundjobs gerade halten, innerhalb ihres Anteils am Pool |
| `oneuptime.db.queue_job_connections.waiting` | Gauge | `1` | — | Hintergrundjobs, die gerade auf eine PostgreSQL-Verbindung ihres Anteils warten |

### Valkey, Caches und Sperren

This release records the reconnections to Valkey and whether it is connected, the lookups of the cache every server shares, and the locks and permits, and not yet the in-memory caches' lookups and `oneuptime.cache.eviction.count`. `oneuptime.cache.rule_set.generation.count` stays empty: a Rust server keeps no project's rules between the incidents and alerts it creates, reading them each time, so no generation of them starts.

| Metrik | Typ | Einheit | Attribute | Was sie misst |
| --- | --- | --- | --- | --- |
| `oneuptime.redis.reconnect.count` | Zähler | `1` | `redis.client` | Neuverbindungen zu Valkey, nach `redis.client`: `primary`, `bullmq` für die Warteschlangen, `bullmq-fail-fast` für Jobs, die außerhalb eines Warteschlangen-Jobs hinzugefügt werden und abgelehnt werden, solange das Valkey der Warteschlangen fehlt, oder `job-data` für die Daten, die Jobs in der Warteschlange aus einem separaten Valkey der Warteschlangen lesen |
| `oneuptime.redis.connected` | Gauge | `1` | `redis.client` | `1`, solange der Client mit Valkey verbunden ist, `0`, solange er es nicht ist |
| `oneuptime.cache.request.count` | Zähler | `1` | `cache.tier`, `outcome` | Cache-Abfragen, nach `cache.tier` und `outcome`: `hit`, `miss` oder `error` |
| `oneuptime.cache.eviction.count` | Zähler | `1` | `cache.tier`, `reason` | Einträge, die ein In-Memory-Cache verworfen oder abgelehnt hat, nach `reason` |
| `oneuptime.cache.rule_set.generation.count` | Zähler | `1` | `scope`, `cause` | Wie oft sich die gespeicherten Regeln der Projekte geändert haben, sodass jeder Prozess sie neu gelesen hat |
| `oneuptime.semaphore.acquire.count` | Zähler | `1` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Versuche, eine über Valkey geteilte Sperre oder Erlaubnis zu erhalten, nach `outcome` |
| `oneuptime.semaphore.acquire.duration` | Histogramm | `ms` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Wie lange jeder Versuch dauerte |
| `oneuptime.semaphore.lock_lost.count` | Zähler | `1` | `semaphore.kind`, `semaphore.namespace` | Sperren und Erlaubnisse, die verloren gingen, bevor sie freigegeben wurden |

### Node.js-Prozesse

Jeder Prozess von OneUptime zeichnet diese auf. Im Format von Prometheus hat `process.runtime.nodejs.eventloop.lag` statt eines eigenen Attributs ein Label `quantile`: `mean`, `p99` oder `max`.

| Metrik | Typ | Einheit | Attribute | Was sie misst |
| --- | --- | --- | --- | --- |
| `process.runtime.nodejs.eventloop.lag` | Gauge | `ms` | `quantile` | Wie verspätet die Event-Loop seit der letzten Messung ausführte, was fällig war: die erste Zahl, die Sie lesen sollten, wenn OneUptime langsam ist |
| `process.runtime.nodejs.eventloop.utilization` | Gauge | `1` | — | Der Anteil der Zeit seit der letzten Messung, in dem die Event-Loop beschäftigt war, von 0 bis 1 |
| `process.runtime.nodejs.cpu.utilization` | Gauge | `1` | — | Der Anteil eines CPU-Kerns, den der Prozess seit der letzten Messung genutzt hat; über 1 auf mehreren Kernen |
| `process.runtime.nodejs.memory.heap.used` | Gauge | `By` | — | Genutzter JavaScript-Heap |
| `process.runtime.nodejs.memory.heap.total` | Gauge | `By` | — | Zugewiesener JavaScript-Heap |
| `process.runtime.nodejs.memory.heap.limit` | Gauge | `By` | — | Der größte Heap, den der Prozess nutzen darf |
| `process.runtime.nodejs.memory.heap.utilization` | Gauge | `1` | — | Genutzter Heap als Anteil an diesem Limit, von 0 bis 1 |
| `process.runtime.nodejs.memory.rss` | Gauge | `By` | — | Der gesamte Arbeitsspeicher, den der Prozess belegt |
| `process.runtime.nodejs.memory.external` | Gauge | `By` | — | Speicher von Objekten außerhalb des Heaps, die JavaScript-Objekte halten |
| `process.runtime.nodejs.memory.array_buffers` | Gauge | `By` | — | Speicher von Puffern, einschließlich der eigenen von Node.js |
| `process.runtime.nodejs.gc.duration` | Histogramm | `ms` | `gc.type` | Wie lange jede Garbage Collection den Prozess pausierte, nach `gc.type` |
| `process.runtime.nodejs.active_resources` | Gauge | `1` | — | Handles und Anfragen, die den Prozess am Laufen halten: Sockets, Timer, Dateien |
| `process.runtime.nodejs.uptime` | Gauge | `s` | — | Wie lange der Prozess schon läuft |

### Zustandsprüfungen, Logs und Fehler

This release records the answers to the status checks and the lines OneUptime logs, and not yet the errors it met: `oneuptime.fault.count`. It sends no log lines over OTLP yet, so it records none of `otel.sdk.processor.log.processed`, `otel.sdk.processor.log.queue.size` and `otel.sdk.processor.log.queue.capacity`.

| Metrik | Typ | Einheit | Attribute | Was sie misst |
| --- | --- | --- | --- | --- |
| `status.check.success` | Zähler | `1` | — | Antworten auf `/status` |
| `status.ready.success` | Zähler | `1` | — | Antworten auf `/status/ready`, die Bereitschaft meldeten |
| `status.ready.failed` | Zähler | `1` | — | Antworten auf `/status/ready`, die fehlende Bereitschaft meldeten |
| `status.live.success` | Zähler | `1` | — | Antworten auf `/status/live`, die meldeten, dass der Prozess lebt |
| `status.live.failed` | Zähler | `1` | — | Antworten auf `/status/live`, die meldeten, dass der Prozess nicht lebt |
| `status.dependency.check.count` | Zähler | `1` | `dependency`, `outcome` | Antworten auf `/status/database`, `/status/analytics-database` und `/status/global-cache`, nach `dependency` und `outcome` |
| `oneuptime.log.count` | Zähler | `1` | `severity` | Zeilen, die OneUptime protokolliert hat, nach `severity` |
| `oneuptime.fault.count` | Zähler | `1` | `error.class`, `error.type` | Fehler, auf die OneUptime gestoßen ist, nach `error.class` und `error.type`, auch die, die aus seiner Problemliste herausgehalten werden |
| `otel.sdk.processor.log.processed` | Zähler | `1` | `error.type` | Über OTLP gesendete Logzeilen; `error.type` sagt `queue_full` oder `export_failed` für die verlorenen |
| `otel.sdk.processor.log.queue.size` | Gauge | `1` | — | Logzeilen, die darauf warten, gesendet zu werden |
| `otel.sdk.processor.log.queue.capacity` | Gauge | `1` | — | Wie viele Zeilen diese Warteschlange höchstens aufnimmt, bevor sie neue verwirft |

### Telemetrie-Aufnahme

Die Logs, Metriken, Traces und das Übrige, das OneUptime für seine Projekte annimmt. `telemetry.signal` ist die Art, etwa `logs` oder `traces`, und `telemetry.surface` der Weg, auf dem sie kam: OTLP, ein kompatibler Endpunkt, ein Upload. This release records the requests each route and protocol takes in, the MQTT clients connected, the records kept and dropped, the rows written to ClickHouse, the batches the write-ahead log hands on and what it holds, and the telemetry writer's work; decoded sizes are those of OTLP's own payloads, over HTTP and gRPC. Of the requests and batches refused, it counts those refused for their key, a budget or the telemetry queue, those over OTLP's size, the publishes MQTT drops, those answered while ingestion is switched off and the batches ClickHouse refuses once they were taken in. The rows waiting to be written are those still in memory: once in the write-ahead log on disk, they are counted in the bytes waiting until ClickHouse has them. A Rust server decodes each payload while it answers its request and keeps none waiting in a queue, so it records none of `oneuptime.telemetry.body_store.operation.count`, `oneuptime.telemetry.body_store.operation.duration`, `oneuptime.telemetry.body_store.bytes`, `oneuptime.telemetry.decode_budget.wait.duration`, `oneuptime.telemetry.decode_budget.inflight_bytes` and `oneuptime.telemetry.decode_budget.waiting`. It refuses a write when its buffer is full rather than holding it, so it records no `oneuptime.telemetry.fanin.capacity_waiters`, and it keeps no address or user a scrub rule hid for Security Events, so it records neither `oneuptime.security.address_vault.write.count` nor `oneuptime.security.user_vault.write.count`.

| Metrik | Typ | Einheit | Attribute | Was sie misst |
| --- | --- | --- | --- | --- |
| `telemetry.ingest.request.count` | Zähler | `1` | `telemetry.signal`, `telemetry.surface`, `outcome`, `drop.reason` | Aufnahme-Anfragen, nach `outcome`: `accepted`, `rejected` oder `error` |
| `telemetry.ingest.request.duration` | Histogramm | `ms` | `telemetry.signal`, `telemetry.surface`, `outcome` | Wie lange die Beantwortung jeder Anfrage dauerte |
| `telemetry.ingest.request.payload.size` | Histogramm | `By` | `telemetry.signal`, `telemetry.surface` | Die Größe des Bodys jeder Anfrage, wie er ankam, bevor er dekomprimiert wird |
| `telemetry.ingest.bytes` | Zähler | `By` | `telemetry.signal`, `telemetry.surface` | Empfangene Bytes, bevor sie dekomprimiert werden |
| `telemetry.ingest.decoded.bytes` | Zähler | `By` | `telemetry.signal` | Gelesene Bytes, nach dem Dekomprimieren und Dekodieren |
| `telemetry.ingest.decoded.size` | Histogramm | `By` | `telemetry.signal` | Die Größe jeder Nutzlast nach dem Dekomprimieren und Dekodieren |
| `telemetry.ingest.records` | Zähler | `1` | `telemetry.signal` | Angenommene Datensätze: Logzeilen, Spans, Metrikpunkte und die übrigen |
| `telemetry.ingest.persisted.rows` | Zähler | `1` | `db.collection.name` | In ClickHouse geschriebene Zeilen, nach `db.collection.name`, der Tabelle |
| `telemetry.ingest.persisted.bytes` | Zähler | `By` | `db.collection.name` | In ClickHouse geschriebene Bytes |
| `telemetry.ingest.rejected.count` | Zähler | `1` | `telemetry.signal`, `telemetry.surface`, `reason` | Anfragen und Stapel, die abgelehnt, abgewiesen oder verworfen wurden, bevor sie gespeichert wurden, nach `reason` |
| `oneuptime.telemetry.ingest.dropped.count` | Zähler | `1` | `telemetry.signal`, `oneuptime.drop_filter.action`, `oneuptime.project.id`, `oneuptime.drop_filter.id` | Datensätze, die die Drop-Filter eines Projekts verworfen haben, nach Projekt und Filter: eine Serie für jeden Filter, der verwirft |
| `oneuptime.telemetry.mqtt.active_connections` | Up-Down-Zähler | `1` | — | Gerade verbundene MQTT-Clients |
| `oneuptime.telemetry.fanin.flush.count` | Zähler | `1` | `db.collection.name`, `outcome` | In ClickHouse geschriebene oder an den Telemetrie-Writer übergebene Stapel, nach `outcome` |
| `oneuptime.telemetry.fanin.flush.duration` | Histogramm | `ms` | `db.collection.name`, `outcome` | Wie lange das Schreiben jedes Stapels dauerte |
| `oneuptime.telemetry.fanin.batch.rows` | Histogramm | `1` | `db.collection.name` | Zeilen in jedem Stapel |
| `oneuptime.telemetry.fanin.batch.bytes` | Histogramm | `By` | `db.collection.name` | Die Größe jedes Stapels |
| `oneuptime.telemetry.fanin.retry.count` | Zähler | `1` | `db.collection.name`, `oneuptime.fanin.held` | Stapel, die nach einem vorübergehenden Fehler erneut geschrieben wurden |
| `oneuptime.telemetry.fanin.too_many_partitions.rows` | Zähler | `1` | `db.collection.name` | Zeilen, die ClickHouse abgelehnt hat, weil sie in zu viele Partitionen fielen, und die einzeln erneut geschrieben wurden |
| `oneuptime.telemetry.fanin.buffered_rows` | Gauge | `1` | `db.collection.name` | Zeilen, die gerade darauf warten, geschrieben zu werden |
| `oneuptime.telemetry.fanin.pending_bytes` | Gauge | `By` | — | Bytes, die gerade warten oder geschrieben werden |
| `oneuptime.telemetry.fanin.active_inserts` | Gauge | `1` | — | Stapel, die gerade geschrieben werden |
| `oneuptime.telemetry.fanin.capacity_waiters` | Gauge | `1` | — | Schreibvorgänge, die gerade auf Platz im Puffer warten |
| `oneuptime.telemetry.writer.request.count` | Zähler | `1` | `db.collection.name`, `outcome` | Stapel, die der Telemetrie-Writer angenommen hat, nach `outcome` |
| `oneuptime.telemetry.writer.request.duration` | Histogramm | `ms` | `db.collection.name`, `outcome` | Wie lange er für jeden brauchte |
| `oneuptime.telemetry.writer.shed.count` | Zähler | `1` | — | Stapel, die der Telemetrie-Writer mit 429 abgewiesen hat, weil er voll war |
| `oneuptime.telemetry.writer.forward.bytes` | Zähler | `By` | `db.collection.name`, `encoding` | Bytes, die die anderen Pods an den Telemetrie-Writer gesendet haben, nach `encoding`: `raw` oder `gzip` |
| `oneuptime.telemetry.writer.forward.splits.count` | Zähler | `1` | `db.collection.name` | Stapel, die für den Telemetrie-Writer zu groß waren und in zwei Teile aufgeteilt wurden |
| `oneuptime.telemetry.writer.inflight` | Gauge | `1` | — | Stapel, die der Telemetrie-Writer gerade schreibt |
| `oneuptime.telemetry.writer.inflight_bytes` | Gauge | `By` | — | Bytes, die er gerade schreibt |
| `oneuptime.telemetry.body_store.operation.count` | Zähler | `1` | `operation`, `outcome` | Nutzlasten, die gespeichert, gelesen und gelöscht wurden, während sie in einer Warteschlange warten, nach `operation` und `outcome` |
| `oneuptime.telemetry.body_store.operation.duration` | Histogramm | `ms` | `operation` | Wie lange jeder Vorgang dauerte |
| `oneuptime.telemetry.body_store.bytes` | Zähler | `By` | `operation` | Gespeicherte und gelesene Bytes, nach `operation` |
| `oneuptime.telemetry.decode_budget.wait.duration` | Histogramm | `ms` | — | Wie lange ein Job auf Speicher wartete, um seine Nutzlast zu dekodieren |
| `oneuptime.telemetry.decode_budget.inflight_bytes` | Gauge | `By` | — | Speicher, den Nutzlasten gerade beim Dekodieren belegen |
| `oneuptime.telemetry.decode_budget.waiting` | Gauge | `1` | — | Jobs, die gerade auf diesen Speicher warten |
| `oneuptime.security.address_vault.write.count` | Zähler | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.address_vault.outcome` | Adressen, die eine Scrub-Regel verborgen hat und die für Sicherheitsereignisse aufbewahrt wurden, nach Ergebnis |
| `oneuptime.security.user_vault.write.count` | Zähler | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.user_vault.outcome` | Benutzer, die eine Scrub-Regel verborgen hat und die für Sicherheitsereignisse aufbewahrt wurden, nach Ergebnis |

### Sonden

Die Sonden zeichnen diese auf, außer den Metriken `probe.scheduling.*`, `probe.dispatch.lag` und `probe.monitor_test.wait`, die die `app`-Server aufzeichnen, die den Sonden ihre Arbeit zuteilen.

| Metrik | Typ | Einheit | Attribute | Was sie misst |
| --- | --- | --- | --- | --- |
| `probe.monitor.check.count` | Zähler | `1` | `monitor.type`, `outcome` | Ausgeführte Monitorprüfungen, nach `monitor.type` und `outcome` |
| `probe.monitor.check.duration` | Histogramm | `ms` | `monitor.type`, `outcome` | Wie lange jede Prüfung dauerte |
| `probe.monitor.check.overlap.count` | Zähler | `1` | `monitor.type`, `outcome` | Monitore, die erneut ausgegeben wurden, während eine Prüfung von ihnen noch lief, nach `outcome`: `deferred` oder `superseded` |
| `probe.network_device.poll.count` | Zähler | `1` | `poll_mode`, `outcome` | Abfragen von Netzwerkgeräten, nach `poll_mode` (`ping` oder `snmp`) und `outcome` |
| `probe.network_device.poll.duration` | Histogramm | `ms` | `poll_mode`, `outcome` | Wie lange jede Abfrage dauerte |
| `probe.network_device.poll.slots.in_use` | Gauge | `1` | — | Gerade laufende Abfragen von Netzwerkgeräten |
| `probe.network_device.poll.slots.capacity` | Gauge | `1` | — | Wie viele höchstens gleichzeitig laufen dürfen (`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`) |
| `probe.network_device.poll.slots.waiting` | Gauge | `1` | — | Abfragen, die gerade auf einen Slot warten |
| `probe.certificate_revocation.cache.lookup.count` | Zähler | `1` | `cache`, `result` | Abfragen der Caches für Zertifikatssperrungen, nach `cache` (`ocsp` oder `crl`) und `result` |
| `probe.certificate_revocation.crl_cache.size` | Gauge | `1` | — | Gerade gespeicherte Zertifikatssperrlisten |
| `probe.certificate_revocation.crl_cache.bytes` | Gauge | `By` | — | Der Speicher, den sie belegen, begrenzt durch `PROBE_CRL_CACHE_MAX_MB` |
| `probe.ingest.batch.count` | Zähler | `1` | `outcome` | An OneUptime gesendete Stapel von Prüfergebnissen, nach `outcome` |
| `probe.ingest.batch.duration` | Histogramm | `ms` | `outcome` | Wie lange das Senden jedes Stapels dauerte |
| `probe.ingest.batch.size` | Histogramm | `1` | `outcome` | Prüfergebnisse in jedem Stapel |
| `probe.ingest.batch.bytes` | Zähler | `By` | `outcome` | Gesendete Bytes |
| `probe.ingest.dropped.count` | Zähler | `1` | `reason` | Abgelehnte oder nie zugestellte Prüfergebnisse, nach `reason` |
| `probe.ingest.queue.size` | Gauge | `1` | — | Prüfergebnisse, die gerade darauf warten, gesendet zu werden |
| `probe.ingest.queue.bytes` | Gauge | `By` | — | Gerade wartende Bytes |
| `probe.network_device.ingest.batch.count` | Zähler | `1` | `outcome` | An OneUptime gesendete Stapel von Abfrageergebnissen, nach `outcome` |
| `probe.network_device.ingest.batch.duration` | Histogramm | `ms` | `outcome` | Wie lange das Senden jedes Stapels dauerte |
| `probe.network_device.ingest.batch.size` | Histogramm | `1` | `outcome` | Abfrageergebnisse in jedem Stapel |
| `probe.network_device.ingest.batch.bytes` | Zähler | `By` | `outcome` | Gesendete Bytes |
| `probe.network_device.ingest.dropped.count` | Zähler | `1` | `reason` | Abgelehnte oder nie zugestellte Abfrageergebnisse, nach `reason` |
| `probe.network_device.ingest.queue.size` | Gauge | `1` | — | Abfrageergebnisse, die gerade darauf warten, gesendet zu werden |
| `probe.network_device.ingest.queue.bytes` | Gauge | `By` | — | Gerade wartende Bytes |
| `probe.synthetic.slots.running` | Gauge | `1` | — | Gerade laufende Prüfungen synthetischer Monitore |
| `probe.synthetic.slots.waiting` | Gauge | `1` | — | Prüfungen synthetischer Monitore, die gerade auf einen Slot warten |
| `probe.synthetic.rejected.count` | Zähler | `1` | `reason` | Abgewiesene Prüfungen synthetischer Monitore, weil die Warteschlange voll war |
| `probe.traceroute.skipped.count` | Zähler | `1` | — | Übersprungene Traceroutes nach einer fehlgeschlagenen Prüfung, weil bereits zu viele liefen |
| `probe.scheduling.waiting` | Gauge | `1` | `lane` | Arbeitsanfragen von Sonden, die gerade auf einen Slot auf diesem `app`-Server warten, nach `lane`: `work` oder `monitor-tests` |
| `probe.scheduling.running` | Gauge | `1` | `lane` | Arbeitsanfragen von Sonden, die gerade auf diesem `app`-Server laufen |
| `probe.scheduling.slot_wait` | Histogramm | `ms` | `lane` | Wie lange jede Anfrage einer Sonde auf einen Slot wartete |
| `probe.scheduling.refused.count` | Zähler | `1` | `lane`, `reason` | Anfragen von Sonden, die mit „ausgelastet“ beantwortet wurden, nach `reason`: `queue-full` oder `waited-too-long` |
| `probe.scheduling.reconnect.count` | Zähler | `1` | `lane` | Antworten, die eine Sonde aufforderten, sich neu zu verbinden, weil Anfragen auf einen Slot auf diesem `app`-Server warteten, damit ihre nächsten Anfragen einen mit freiem Platz erreichen, nach `lane` |
| `probe.dispatch.lag` | Histogramm | `ms` | — | Wie verspätet jeder Monitor seiner Sonde übergeben wurde, gemessen an seiner Fälligkeit: ein ganzes Intervall oder mehr ist eine übersprungene Prüfung |
| `probe.monitor_test.wait` | Histogramm | `ms` | — | Wie lange jeder Lauf von „Monitor testen“ auf eine Sonde wartete |

### Benachrichtigungen und Bereitschaft

Was jede Metrik `notification.*` zählt und welche Werte ihre Attribute haben, steht unter [Metriken zur Benachrichtigungszustellung](/docs/self-hosted/notification-delivery-metrics).

This release records the incidents, alerts and episodes that call for notifications, the notifications handed to providers and how the providers said they ended, the on-call policies that could not start and the maintenance events that could not move on time, the on-call shift reminders and calendar feeds, and not yet how long after their trigger or the time they were due they went out: `notification.time_to_send` and `notification.send.lag`. `oneuptime.create_chain.unfinished_at_shutdown.count` stays empty: before a Rust server answers a create, it has run the record's rules, written its on-call policies' runs and queued the job that opens its channels, which runs even if that server stops, so nothing a create sets off is lost when a server stops. A post into a Slack, Microsoft Teams, Mattermost or Matrix channel is counted but not timed, and an on-call page sent to a custom channel does not say which channel it went to.

| Metrik | Typ | Einheit | Attribute | Was sie misst |
| --- | --- | --- | --- | --- |
| `notification.trigger.count` | Zähler | `1` | `notification.trigger.type`, `notification.trigger.source`, `monitor.type` | Erstellte Vorfälle, Warnungen und Episoden, die Personen benachrichtigen |
| `notification.send.count` | Zähler | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | An einen Anbieter übergebene Benachrichtigungen, nach `outcome`: `success`, `failure` oder `not_sent` |
| `notification.send.duration` | Histogramm | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Wie lange der Anbieter brauchte, um jede anzunehmen |
| `notification.time_to_send` | Histogramm | `ms` | `notification.channel`, `notification.page.start`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Wie lange nach ihrem Auslöser eine Bereitschaftsalarmierung ihren Anbieter erreichte |
| `notification.send.lag` | Histogramm | `ms` | `notification.channel`, `notification.schedule`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Wie lange nach ihrer Fälligkeit eine später gesendete Benachrichtigung ihren Anbieter erreichte |
| `notification.delivery.count` | Zähler | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Wie die von den Anbietern angenommenen Benachrichtigungen endeten, so wie diese es melden |
| `notification.delivery.duration` | Histogramm | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Wie lange nach der Annahme durch ihren Anbieter jede endete |
| `oneuptime.on_call.policy_start.failure.count` | Zähler | `1` | `on_call.page.role`, `notification.trigger.type` | Bereitschaftsrichtlinien, die ein neuer Vorfall, eine neue Warnung oder eine neue Episode auslösen sollte und die nicht starten konnten, sodass niemand alarmiert wurde |
| `oneuptime.create_chain.unfinished_at_shutdown.count` | Zähler | `1` | `notification.trigger.type` | Vorfälle, Warnungen und Episoden, deren Regeln, Alarmierungen und Kanäle noch liefen, als ein Server anhielt |
| `oneuptime.scheduled_maintenance.state_change.failure.count` | Zähler | `1` | `scheduled_maintenance.state_change` | Wartungsereignisse, die nicht rechtzeitig beginnen oder enden konnten; jedes wird erneut versucht |
| `oncall_shift_reminders` | Zähler | `1` | `oneuptime.oncall_shift_reminder.outcome` | Erinnerungen an Bereitschaftsschichten und Änderungshinweise, nach Ergebnis |
| `oncall_calendar_render_duration_ms` | Histogramm | `ms` | `oneuptime.oncall_calendar.feed_kind` | Wie lange das Erstellen eines Bereitschaftskalender-Feeds dauerte |
| `oncall_calendar_render_events` | Histogramm | `1` | `oneuptime.oncall_calendar.feed_kind` | Ereignisse in jedem erstellten Kalender-Feed |

### Live-Updates

Die Seiten, die Personen geöffnet haben, verfolgen die Datensätze, die sie zeigen, über Live-Updates.

This release records the pages connected and what they follow, the requests to follow records, the connections by transport, the changes queued, told and dropped, and how long a write waited to learn who could read its records before it. `oneuptime.realtime.cluster.rpc.duration` and `oneuptime.realtime.cluster.rpc.timeout.count` stay empty: a Rust server does not look for the pages listening on the other servers. It sends each change to them all, and each tells its own pages; before a write that may take a record away from someone, it asks them all who among their own pages could read it.

| Metrik | Typ | Einheit | Attribute | Was sie misst |
| --- | --- | --- | --- | --- |
| `oneuptime.realtime.connections.active` | Gauge | `1` | — | Gerade verbundene Browser |
| `oneuptime.realtime.rooms.active` | Gauge | `1` | — | Arten von Datensätzen, denen sie gerade folgen |
| `oneuptime.realtime.pending_events` | Gauge | `1` | — | Änderungen, die gerade darauf warten, gesendet zu werden |
| `oneuptime.realtime.join.count` | Zähler | `1` | `oneuptime.realtime.outcome` | Anfragen, Datensätzen zu folgen, nach Ergebnis |
| `oneuptime.realtime.connection.count` | Zähler | `1` | `oneuptime.realtime.transport` | Verbindungen für Live-Updates, nach dem Transport, mit dem sie geöffnet wurden (`websocket`, `polling`), und Long-Polling-Verbindungen, die zu WebSocket gewechselt sind (`upgraded`) |
| `oneuptime.realtime.event.count` | Zähler | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | In die Warteschlange gestellte, gesendete oder verworfene Änderungen, nach Tabelle, Art der Änderung und Ergebnis |
| `oneuptime.realtime.cluster.rpc.duration` | Histogramm | `ms` | `oneuptime.realtime.outcome` | Wie lange Server brauchten, um voneinander zu erfahren, wer einer Änderung folgt |
| `oneuptime.realtime.cluster.rpc.timeout.count` | Zähler | `1` | — | Davon die, die in eine Zeitüberschreitung liefen |
| `oneuptime.realtime.before_write.decision.duration` | Histogramm | `ms` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Wie lange eine Änderung wartete, um zu erfahren, wer die Datensätze lesen darf, die sie betrifft |
| `oneuptime.realtime.before_write.decision.skipped.count` | Zähler | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type` | Änderungen, bei denen niemandes Leserecht geprüft werden musste |

### Workflows, Runbooks, der Runner und KI

This release records the workflow runs and components, the runbook runs and steps, the calls to AI models and the tools OneUptime AI and its MCP server ran, and not yet the jobs a runner ran, which a runner records itself: `oneuptime.runner.job.count`, `oneuptime.runner.job.duration` and `oneuptime.runner.job.active`.

| Metrik | Typ | Einheit | Attribute | Was sie misst |
| --- | --- | --- | --- | --- |
| `oneuptime.workflow.run.count` | Zähler | `1` | `outcome`, `mode` | Workflow-Ausführungen, nach `outcome` und `mode` |
| `oneuptime.workflow.run.duration` | Histogramm | `ms` | `outcome`, `mode` | Wie lange jede Ausführung dauerte |
| `oneuptime.workflow.component.count` | Zähler | `1` | `workflow.component.id`, `outcome` | Ausgeführte Workflow-Komponenten, nach `workflow.component.id` und `outcome` |
| `oneuptime.workflow.component.duration` | Histogramm | `ms` | `workflow.component.id`, `outcome` | Wie lange jede dauerte |
| `oneuptime.runbook.execution.count` | Zähler | `1` | `outcome` | Runbook-Ausführungen, nach `outcome` |
| `oneuptime.runbook.execution.duration` | Histogramm | `ms` | `outcome` | Wie lange jede dauerte |
| `oneuptime.runbook.step.count` | Zähler | `1` | `runbook.step.type`, `outcome` | Ausgeführte Runbook-Schritte, nach `runbook.step.type` und `outcome` |
| `oneuptime.runbook.step.duration` | Histogramm | `ms` | `runbook.step.type`, `outcome` | Wie lange jeder Schritt dauerte |
| `oneuptime.runner.job.count` | Zähler | `1` | `job.kind`, `job.subtype`, `outcome` | Jobs, die ein Runner ausgeführt hat, nach `job.kind` (`runbook` oder `code_fix`) und `outcome` |
| `oneuptime.runner.job.duration` | Histogramm | `ms` | `job.kind`, `job.subtype`, `outcome` | Wie lange jeder Job dauerte |
| `oneuptime.runner.job.active` | Up-Down-Zähler | `1` | `job.kind` | Jobs, die gerade auf einem Runner laufen |
| `gen_ai.client.operation.count` | Zähler | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Aufrufe eines KI-Modells, nach Anbieter, Modell und `outcome` |
| `gen_ai.client.operation.duration` | Histogramm | `ms` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Wie lange jeder Aufruf dauerte |
| `gen_ai.client.token.usage` | Zähler | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.token.type` | Verbrauchte Tokens, nach Anbieter, Modell und `gen_ai.token.type` |
| `oneuptime.ai.tool.call.count` | Zähler | `1` | `ai.tool.name`, `outcome` | Tools, die OneUptime AI ausgeführt hat, nach `ai.tool.name` und `outcome` |
| `oneuptime.ai.tool.call.duration` | Histogramm | `ms` | `ai.tool.name`, `outcome` | Wie lange jedes dauerte |
| `oneuptime.mcp.tool.call.count` | Zähler | `1` | `mcp.tool.name`, `outcome` | Tool-Aufrufe, die der MCP-Server von OneUptime beantwortet hat, nach `mcp.tool.name` und `outcome` |
| `oneuptime.mcp.tool.call.duration` | Histogramm | `ms` | `mcp.tool.name`, `outcome` | Wie lange jeder dauerte |

### Anmeldungen, Limits, Abrechnung und Integrationen

This release records the sign-in attempts, the requests the rate limits refused and the integrations a minute's run left due for a read, and not yet `oneuptime.license.sync.count`, `oneuptime.billing.webhook.count`, `oneuptime.billing.metered_report.count`, `oneuptime.billing.metered_report.pass.count`, `oneuptime.billing.metered_report.pass.duration`, `oneuptime.billing.metered_report.pass.projects_left` and `oneuptime.marketplace.usage_report.count`.

| Metrik | Typ | Einheit | Attribute | Was sie misst |
| --- | --- | --- | --- | --- |
| `oneuptime.auth.attempt.count` | Zähler | `1` | `auth.method`, `outcome` | Anmeldeversuche, nach `auth.method` und `outcome` |
| `oneuptime.rate_limit.rejected.count` | Zähler | `1` | `rate_limit.scope`, `rate_limit.granularity` | Durch ein Ratenlimit abgelehnte Anfragen, nach `rate_limit.scope` |
| `oneuptime.rate_limit.unavailable.count` | Zähler | `1` | — | Prüfungen des Ratenlimits, die nicht laufen konnten, weil Valkey nicht antwortete |
| `oneuptime.connection_read.due_unclaimed` | Histogramm | `1` | `connection.kind`, `reason` | Integrationen, deren geplantes Lesen fällig war und die der Lauf einer Minute dem nächsten überließ, nach `connection.kind` und `reason` |
| `oneuptime.license.sync.count` | Zähler | `1` | `outcome` | Prüfungen der Enterprise-Lizenz, nach `outcome` |
| `oneuptime.billing.webhook.count` | Zähler | `1` | `billing.event.type`, `outcome` | Verarbeitete Ereignisse des Abrechnungsanbieters, nach `billing.event.type` und `outcome` |
| `oneuptime.billing.metered_report.count` | Zähler | `1` | `billing.product`, `outcome` | An die Abrechnung gesendete Nutzungsberichte, nach `billing.product` und `outcome` |
| `oneuptime.billing.metered_report.pass.count` | Zähler | `1` | `event` | Durchläufe des täglichen Nutzungsberichts über alle Projekte, nach `event`: `started` oder `finished` |
| `oneuptime.billing.metered_report.pass.duration` | Histogramm | `s` | — | Wie lange ein Durchlauf dauerte |
| `oneuptime.billing.metered_report.pass.projects_left` | Gauge | `1` | — | Projekte, die der laufende Durchlauf noch melden muss |
| `oneuptime.marketplace.usage_report.count` | Zähler | `1` | `marketplace.provider`, `outcome` | An einen Cloud-Marktplatz gesendete Nutzungsberichte, nach `marketplace.provider` und `outcome` |

## Fehlerbehebung

:::details Es kommt nichts an
Prüfen Sie, ob sowohl der Endpunkt als auch die Header (oder `none`) gesetzt sind und mit Docker Compose der Schalter `DISABLE_TELEMETRY_FOR_*` jedes Dienstes auf `false` steht. Starten Sie OneUptime dann neu. Beim Start protokolliert es eine Warnung, wenn es einen Header nicht lesen kann oder wenn es nichts sendet, und nennt den Grund.
:::

:::details „Dieses OneUptime überwachen“ ist eingeschaltet, und nichts kommt an
Seine Seite im Admin Dashboard nennt den Grund, wenn sie ihn erkennen kann: Die Umgebung nennt einen eigenen Endpunkt, an den die Dienste stattdessen senden; `DISABLE_TELEMETRY_INGESTION` ist `true`, sodass dieser Server keine Telemetrie annimmt; oder der Ingestion-Schlüssel des Projekts wurde gelöscht oder ausgeschaltet oder ist abgelaufen, und wenn Sie den Schalter aus- und wieder einschalten, wird ein neuer angelegt. Eine globale Sonde beginnt bei ihrer nächsten Rückmeldung bei OneUptime zu senden, innerhalb einer Minute.
:::

:::details Der Metrik-Port antwortet nicht
OneUptime protokolliert beim Start eine Zeile, die den Grund nennt: Die Einstellung ist kein Port, ein anderer Prozess belegt den Port, oder die eigene Telemetrie des Dienstes ist ausgeschaltet. Mit Docker Compose wird der Port nicht veröffentlicht: Rufen Sie ihn aus dem Docker-Netzwerk von OneUptime ab, und den einer Sonde auf `127.0.0.1` ihres Servers.
:::

:::details Es wurde kein ServiceMonitor und keine PrometheusRule angelegt
Der Cluster hat keine CRDs des Prometheus Operator, und die Hinweise, die `helm install` ausgegeben hat, sagen das. Installieren Sie den Prometheus Operator, den kube-prometheus-stack installiert, und führen Sie dann erneut `helm upgrade` aus.
:::

:::details Prometheus ruft den ServiceMonitor nicht ab
Ihr Prometheus wählt ServiceMonitors und Regeln anhand ihrer Labels aus. Tragen Sie sein Label in `metrics.serviceMonitor.labels` und `metrics.prometheusRule.labels` ein, etwa `release: kube-prometheus-stack`.
:::

:::details Eine Anzahl wächst in einem OneUptime-Projekt immer nur weiter
Die Metriken kommen als laufende Summen an. Setzen Sie die Temporalität der Metriken auf `delta`, wie unter [Ein OneUptime-Projekt](#ein-oneuptime-projekt).
:::

## Nächste Schritte

:::cards
- [Metriken zur Benachrichtigungszustellung](/docs/self-hosted/notification-delivery-metrics): Was die Benachrichtigungsmetriken zählen, und SLOs, die Sie darauf setzen können.
- [PromQL](/docs/telemetry/promql): Jede dieser Metriken in einem Projekt darstellen und abfragen.
- [Metriken-Überwachung](/docs/monitor/metrics-monitor): Bei jeder von ihnen eine Warnung auslösen.
- [Architektur](/docs/self-hosted/architecture): Die Dienste, aus denen sie stammen.
:::
