# OneUptime bewaken

OneUptime legt tijdens het draaien vast hoe het ervoor staat: de verzoeken die het beantwoordt, de taken die het in de wachtrij zet en uitvoert, zijn databases, zijn event loop, de telemetrie die het binnenkrijgt en de meldingen die het verstuurt, met traces en logs van hetzelfde werk. Stuur ze naar een OneUptime-project, een OpenTelemetry Collector, Datadog, of Prometheus en Grafana, en u ziet een trage wachtrij of een mislukkende taak eerder dan de mensen die op OneUptime vertrouwen.

:::cards
- [Naar deze OneUptime sturen](#naar-deze-oneuptime-sturen): Eén schakelaar in het Admin Dashboard, met een project, een dashboard en waarschuwingen.
- [Inschakelen](#inschakelen): De instellingen van de exporter, en de schakelaar van elke Docker Compose-service.
- [Waar u het naartoe stuurt](#waar-u-het-naartoe-stuurt): Een OneUptime-project, een collector, Datadog, Prometheus.
- [Waarschuwingen om mee te beginnen](#waarschuwingen-om-mee-te-beginnen): Zeven waarschuwingen, elk met de query ervan.
- [De metrics](#de-metrics): Elke metric, met de eenheid en de attributen ervan.
:::

## Zo werkt het

```mermaid title="Twee wegen naar buiten"
flowchart TB
    oneuptime["De services van OneUptime:<br/>app, worker, sondes, runner"]
    otlp["OTLP via HTTP:<br/>traces, metrics, logs"]
    scrape["/metrics op een poort<br/>van elke service"]
    backend["Een OneUptime-project,<br/>een collector, Datadog,<br/>Prometheus"]
    prometheus["Prometheus,<br/>daarna Grafana"]
    oneuptime -->|"stuurt"| otlp
    otlp --> backend
    oneuptime -->|"biedt aan"| scrape
    prometheus -->|"scrapet"| scrape
```

OneUptime stuurt zijn traces, metrics en logs via OTLP naar het endpoint dat u instelt, en kan dezelfde metrics ook in het formaat van Prometheus aanbieden, zodat een Prometheus ze kan scrapen. Gebruik een van beide, of allebei: ze lezen dezelfde metrics.

## Voordat u begint

- **Stuur het waar mogelijk naar een andere OneUptime.** OneUptime Cloud, of een tweede installatie, houdt u op de hoogte terwijl deze traag is of plat ligt. Een installatie die zichzelf bewaakt, zoals in [Naar deze OneUptime sturen](#naar-deze-oneuptime-sturen), laat niemand meer iets weten wanneer ze stopt, en terwijl ze overbelast is, draagt haar eigen telemetrie bij aan de belasting.
- **Houd het logniveau op INFO wanneer het naar zichzelf stuurt.** Op DEBUG logt OneUptime terwijl het telemetrie binnenkrijgt, dus de logs die het naar zichzelf stuurt, maken meer logs, en die weer meer. De schakelaar in het Admin Dashboard houdt de logs die het stuurt op INFO en hoger. Met een eigen endpoint dat deze OneUptime is, laat u `LOG_LEVEL` in `config.env`, of `logLevel` in de Helm-chart, op `INFO` of hoger staan.
- **Bewaak het ook van buitenaf.** De eigen telemetrie stopt wanneer OneUptime stopt. Laat het een heartbeat naar OneUptime Cloud sturen, met `SELF_HEARTBEAT_URL` bij Docker Compose of `selfMonitoring.heartbeatUrl` in de Helm-chart, en u hoort het wanneer het stopt. De handleidingen [Docker Compose](/docs/installation/docker-compose) en [Kubernetes en Helm](/docs/installation/kubernetes) leggen uit hoe, onder OneUptime van buitenaf bewaken.

## Naar deze OneUptime sturen

Op een zelf gehoste OneUptime stuurt één schakelaar de eigen telemetrie naar een eigen project, zonder wijziging in `config.env` of de Helm-waarden, en zonder herstart. Een hoofdbeheerder opent **Admin Dashboard → Instellingen → Server → Deze OneUptime bewaken**, dat de regel **OneUptime bewaken** onderaan **OneUptime-gezondheid** ook opent, en zet **Eigen telemetrie van OneUptime versturen** aan. Dat maakt het volgende aan, of vindt terug wat het eerder maakte:

- Een project, **OneUptime (this instance)**, met als eigenaar de hoofdbeheerder die het aanzette.
- Een Server-[ingestiesleutel](/docs/telemetry/ingestion-keys) daarin, waarmee de services van OneUptime versturen.
- Een dashboard, **OneUptime**: verzoeken en 5xx-antwoorden per route, de taken die in elke wachtrij wachten, de verbindingen van de database, wat de ingestie aannam en weigerde, de event loop en het geheugen van elke service, en de verstuurde en mislukte meldingen.
- Een [Metrics-monitor](/docs/monitor/metrics-monitor) voor elk van de [waarschuwingen hieronder](#waarschuwingen-om-mee-te-beginnen) behalve `OneUptimeMetricsDown`, die een reeks leest die alleen Prometheus vastlegt. Elke monitor opent een waarschuwing.

Binnen een minuut begint elk serverproces van OneUptime zijn metrics, traces en logs daarheen te sturen, als de service `api`, en elke globale sonde doet dat ook de volgende keer dat ze zich meldt, als `probe`. De pagina toont elke service zodra die binnenkomt, met wanneer er voor het laatst iets van is gehoord. De sondes van een project, de Runner en de ingress sturen daar niets heen.

Zolang het aan staat:

- **De eigen schakelaars van de services wijken.** Een `DISABLE_TELEMETRY_FOR_APP` of `DISABLE_TELEMETRY_FOR_PROBE` van `true`, of een `disableTelemetryCollection` van `true` in de Helm-chart, houdt de telemetrie van de server en de globale sondes niet langer tegen.
- **Een eigen endpoint gaat voor.** Een service waarvan de omgeving er een noemt, met `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` of `openTelemetryExporter.endpoint`, stuurt daarheen zoals voorheen, en niet naar dit project. De pagina zegt dat.
- **Het voedt zichzelf niet.** De logs die het stuurt, stoppen bij INFO, wat `LOG_LEVEL` ook zegt. De verzoeken die zijn eigen telemetrie binnenbrengen, worden niet getraced en niet op DEBUG gelogd, en alles wat het stuurt, draagt het resource-attribuut `oneuptime.self`, ingesteld op `true`.

Zet de schakelaar uit, en elke service stopt binnen een minuut met versturen. Het project, het dashboard, de monitors en hun gegevens blijven, en wanneer u het weer aanzet, gaat alles naar hetzelfde project. Een dashboard of monitor die u hebt verwijderd, wordt niet opnieuw gemaakt. Een project dat is verwijderd, wordt opnieuw gemaakt, met alles erop en eraan, en een sleutel die is verwijderd, uitgeschakeld of verlopen, wordt vervangen.

Het project staat op de OneUptime die het bewaakt, dus het wordt stil wanneer OneUptime stopt. Houd ook een heartbeat naar een andere OneUptime gaande, zoals [Voordat u begint](#voordat-u-begint) zegt: de pagina toont of die heartbeat wordt beantwoord. OneUptime Cloud heeft zo'n schakelaar niet, omdat het eigen team van OneUptime het bewaakt.

## Inschakelen

Richt OneUptime op een endpoint dat OTLP via HTTP aanneemt:

:::tabs
@tab Kubernetes
```yaml
openTelemetryExporter:
  endpoint: https://oneuptime.example.com/otlp
  headers: x-oneuptime-token=YOUR_INGESTION_KEY
```
Elke pod die de code van OneUptime draait, verstuurt ze: `app`, `worker`, de sondes, `nginx`, de globale Runner en de rest. Een workload waarvan `disableTelemetryCollection` `true` is, verstuurt niets; elk staat standaard op `false`.
@tab Docker Compose
```bash
OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT=https://oneuptime.example.com/otlp
OPENTELEMETRY_EXPORTER_OTLP_HEADERS=x-oneuptime-token=YOUR_INGESTION_KEY
DISABLE_TELEMETRY_FOR_APP=false
DISABLE_TELEMETRY_FOR_PROBE=false
DISABLE_TELEMETRY_FOR_RUNNER=false
DISABLE_TELEMETRY_FOR_INGRESS=false
```
Stel ze in `config.env` in en voer daarna `npm start` uit. Elke service heeft een eigen schakelaar, en elke schakelaar is `true` in `config.example.env`, dus een service verstuurt niets totdat zijn schakelaar `false` is.
:::

| Schakelaar | De Docker Compose-services die hij dekt |
| --- | --- |
| `DISABLE_TELEMETRY_FOR_APP` | `app`, en de `worker`, `critical-worker` en `telemetry-writer` die `docker-compose.scale.yml` toevoegt |
| `DISABLE_TELEMETRY_FOR_PROBE` | `probe-1` en `probe-2` |
| `DISABLE_TELEMETRY_FOR_RUNNER` | `global-runner`, die runbooks en codecorrecties uitvoert |
| `DISABLE_TELEMETRY_FOR_INGRESS` | `ingress`, de nginx voor OneUptime |

OneUptime voegt zelf `/v1/traces`, `/v1/metrics` en `/v1/logs` toe aan het endpoint. Zonder header verstuurt het niets: schrijf elke header als `name=value`, en scheid meerdere met `;`. Stel voor een collector die om geen header vraagt, zoals een OpenTelemetry Collector, de Datadog Agent of Prometheus, de headers in op `none`. Bij het opstarten logt OneUptime een waarschuwing wanneer het niets verstuurt, en zegt het waarom.

### De instellingen

| Docker Compose (`config.env`) | Helm-chart | Wat het doet |
| --- | --- | --- |
| `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | `openTelemetryExporter.endpoint` | Waar traces, metrics en logs naartoe gaan, via OTLP en HTTP |
| `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` | `openTelemetryExporter.headers` | De headers waarmee ze worden verstuurd, of `none` |
| — | `openTelemetryExporter.existingSecret.name` | Een eigen Secret dat de headers bevat, zodat geen enkele podspecificatie dat doet |
| `OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY` | `openTelemetryExporter.metricsTemporality` | `delta` voor een OneUptime-project; leeg, lopende totalen, voor Prometheus en de meeste andere backends |
| `OPENTELEMETRY_TRACES_SAMPLE_RATIO` | `openTelemetryExporter.tracesSampleRatio` | Het aandeel verzoeken, taken en geplande uitvoeringen waarvan de traces worden verstuurd, van `0` tot `1` |
| `OPENTELEMETRY_PROMETHEUS_PORT` | `metrics.prometheus.port` | De poort van het Prometheus-endpoint: zie [Prometheus en Grafana](#prometheus-en-grafana) |

## Waar u het naartoe stuurt

### Een OneUptime-project

Stuur het naar een project op OneUptime Cloud, met `https://oneuptime.com/otlp` als endpoint, of op een tweede installatie van uzelf. Maak in dat project een Server-[ingestiesleutel](/docs/telemetry/ingestion-keys) aan en stuur die mee als `x-oneuptime-token=YOUR_INGESTION_KEY`. Voor een project op deze OneUptime maakt de schakelaar in het Admin Dashboard het project en de sleutel voor u aan: zie [Naar deze OneUptime sturen](#naar-deze-oneuptime-sturen).

Stel de temporaliteit van de metrics in op `delta`: de grafieken van het project tellen de punten van elke stap op, dus ze lezen de aantallen en percentielen van een tijdsbereik alleen exact uit delta's. De services verschijnen onder **Telemetrie**, elk onder een eigen naam. Breng elke metric in beeld in de [Metriekverkenner](/docs/telemetry/metrics-explorer), of bevraag hem met [PromQL](/docs/telemetry/promql), waar de namen in de [waarschuwingen hieronder](#waarschuwingen-om-mee-te-beginnen) werken zoals ze zijn. Wilt u bericht krijgen, maak dan een [Metrics-monitor](/docs/monitor/metrics-monitor) aan die een PromQL-expressie bewaakt.

### Een OpenTelemetry Collector

Een collector neemt OTLP via HTTP aan op poort 4318, en stuurt het door naar elke backend die zijn exporters bereiken:

```yaml title="otel-collector.yaml"
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
```

Stel het endpoint van OneUptime in op de collector, zoals `http://otel-collector:4318`, en de headers op `none`.

### Datadog

De Datadog Agent neemt OTLP aan zodra de receiver ervan aan staat. Start de Agent met `DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318`, en voor de logs met `DD_LOGS_ENABLED=true` en `DD_OTLP_CONFIG_LOGS_ENABLED=true`. Stel daarna het endpoint van OneUptime in op de Agent, zoals `http://datadog-agent:4318`, en de headers op `none`.

### Prometheus en Grafana

Prometheus leest de metrics van OneUptime op een van twee manieren:

- **Prometheus scrapet ze.** Elke service van OneUptime biedt zijn metrics in het formaat van Prometheus aan op `/metrics`, op de poort die `OPENTELEMETRY_PROMETHEUS_PORT` noemt (`metrics.prometheus` in de Helm-chart). De chart kan een ServiceMonitor, de waarschuwingen hieronder en een Grafana-dashboard toevoegen. Hiervoor is geen OTLP-endpoint nodig.
- **OneUptime stuurt ze.** Start Prometheus 3 met `--web.enable-otlp-receiver`, en stel het endpoint van OneUptime in op `http://prometheus:9090/api/v1/otlp`, de headers op `none` en de temporaliteit van de metrics op leeg. Prometheus voegt dan de eenheid van elke metric toe aan de naam ervan, `http_server_request_duration_milliseconds_bucket` voor `http.server.request.duration`, en een gauge in `1` eindigt op `_ratio`. Het label `job` is de naam van de service. De waarschuwingen en het dashboard hieronder lezen de gescrapete namen: voeg de eenheid aan elke naam toe om ze op deze manier te lezen.

De gescrapete namen zijn de namen van de metrics met `_` voor elke `.`. Een teller eindigt op `_total`, een histogram is `_bucket`, `_sum` en `_count`, en de eenheid staat niet in de naam: `worker.job.count` is `worker_job_count_total`, en `http.server.request.duration` is `http_server_request_duration_bucket`. De attributen van elke metric zijn de labels ervan, ook met `_` voor `.`. `target_info` bevat de eigen attributen van de service, zoals `service_name`. Tellers en histogrammen zijn lopende totalen, wat de temporaliteit van de metrics ook zegt. Elke metric houdt in elke service hoogstens 5.000 reeksen bij, net als de OTLP-export.

De poort is nooit openbaar. De Helm-chart biedt hem aan via een eigen ClusterIP-Service per workload, `<release>-<workload>-metrics`, die door geen ingress, Gateway-route of LoadBalancer wordt ontsloten. Docker Compose publiceert er geen poort voor.

#### Bij Kubernetes

Met kube-prometheus-stack, waarvan Prometheus en Grafana vinden wat het label met de naam van de release ervan draagt:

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

- `serviceMonitor` voegt een ServiceMonitor toe, `<release>-metrics`, die de pods `app`, `worker`, `critical-worker`, `telemetry-writer` en `ingest` en die van de sondes scrapet, elke workload die aan staat en telemetrie verstuurt. Hij zet ook de metrics-poort aan.
- `prometheusRule` voegt de [waarschuwingen hieronder](#waarschuwingen-om-mee-te-beginnen) toe als een PrometheusRule, `<release>-metrics`.
- `grafanaDashboard` voegt een ConfigMap toe, `<release>-grafana-dashboard`, met het label `grafana_dashboard: "1"`, die de sidecar van Grafana laadt. `metrics.grafanaDashboard.namespace` zet hem in de namespace van Grafana in plaats van die van de release.

Elk staat standaard uit. De ServiceMonitor en de PrometheusRule worden alleen gemaakt waar het cluster de CRD's van de Prometheus Operator heeft; elders slaagt `helm install` nog steeds, en de notities ervan zeggen wat is weggelaten. Met een eigen scrapeconfiguratie stelt u in plaats daarvan alleen `metrics.prometheus.enabled: true` in, en scrapet u de poort `metrics` van de Services `<release>-<workload>-metrics`.

#### Bij Docker Compose

Kies de poort en zet daarna de telemetrie van de app aan, in `config.env`:

```bash
OPENTELEMETRY_PROMETHEUS_PORT=9464
DISABLE_TELEMETRY_FOR_APP=false
```

Voer `npm start` uit. De poort wordt niet gepubliceerd: draai Prometheus op het Docker-netwerk van OneUptime, en scrape de service op zijn naam. De `worker`, `critical-worker` en `telemetry-writer` van `docker-compose.scale.yml` bieden de hunne aan op dezelfde poort.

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

De sondes delen het eigen netwerk van de server, dus elke sonde biedt haar metrics alleen aan op `127.0.0.1`, op een eigen poort: stel `GLOBAL_PROBE_1_PROMETHEUS_PORT` in, en `GLOBAL_PROBE_2_PROMETHEUS_PORT` voor een tweede sonde, en stel `DISABLE_TELEMETRY_FOR_PROBE=false` in om hun telemetrie aan te zetten. Een Prometheus op dezelfde server scrapet `127.0.0.1` op die poorten.

#### Het Grafana-dashboard

Het dashboard van de chart, `HelmChart/Public/oneuptime/files/grafana-dashboard.json` in de repository van OneUptime, is in elke Grafana te importeren: open **Dashboards**, klik op **New** en daarna op **Import**, en plak het. Het vraagt om de Prometheus-gegevensbron die OneUptime scrapet, en heeft een rij voor verzoeken, taken en wachtrijen, processen, de database, telemetrie-ingestie en meldingen. De panelen ervan beginnen met deze query's:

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

## Waarschuwingen om mee te beginnen

Zeven waarschuwingen die de meeste installaties willen, met de drempels die de PrometheusRule van de Helm-chart gebruikt. Elke query leest de gescrapete namen. De chart zet `namespace="oneuptime", job=~"oneuptime-.+-metrics"` in elke selector, voor een release met de naam `oneuptime` in de namespace `oneuptime`, zodat ze alleen de pods van die release lezen. Met een eigen Prometheus zet u daar de selector van uw OneUptime-scrapejobs neer, zoals `job=~"oneuptime-.+"`.

Maak in een OneUptime-project een [Metrics-monitor](/docs/monitor/metrics-monitor) aan die de expressie bewaakt, zonder de selector, en met de vergelijking verplaatst naar **Wanneer waarschuwen**.

### OneUptimeCriticalJobFailing

Een taak van de wachtrij `WorkerCritical` is in 15 minuten 3 keer of vaker mislukt of over haar tijdslimiet gegaan. Die wachtrij voert de bereikbaarheidsoproepen, de escalaties en de heartbeat-, online-status- en SLA-controles uit, dus oproepen en incidenten gaan mogelijk niet de deur uit. De waarschuwing gaat na 5 minuten af, als kritiek.

```text title="PromQL"
sum by (namespace, messaging_operation_name) (
  increase(worker_job_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", messaging_destination_name="WorkerCritical", outcome=~"failure|timeout"}[15m])
) >= 3
```

De fouten van de taak staan in de logs van de worker, onder de naam van de taak, of in de logs van de kritieke workers waar die de wachtrij oppakken.

### OneUptimeCronFailing

Een geplande taak is in 15 minuten 3 keer of vaker mislukt. In een sonde halen deze taken de monitors op die ze controleert, en melden ze dat ze leeft. De waarschuwing gaat na 5 minuten af.

```text title="PromQL"
sum by (namespace, job, cron_job) (
  increase(oneuptime_cron_run_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", outcome="error"}[15m])
) >= 3
```

De fouten van de taak staan in de logs van de service die haar uitvoert.

### OneUptimeQueueBacklogGrowing

Er wachten meer dan 1.000 taken in een wachtrij, en meer dan er 30 minuten geleden wachtten: de workers pakken ze langzamer op dan ze binnenkomen. De waarschuwing gaat na 15 minuten af.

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

Voeg workers toe, of zoek de trage taak in de traces van de worker: `worker.job.duration` en `worker.job.wait.duration` laten zien in welke wachtrij ze zit.

### OneUptimeEventLoopLagHigh

De event loop van een proces liep 10 minuten lang meer dan 500 ms achter (p99): elk verzoek, elke taak en elke timer in dat proces wacht net zo lang. Een CPU-limiet die de pod afremt, of één lange taak die de event loop nooit vrijgeeft, veroorzaakt dit.

```text title="PromQL"
max by (namespace, job, pod) (
  process_runtime_nodejs_eventloop_lag{namespace="oneuptime", job=~"oneuptime-.+-metrics", quantile="p99"}
) > 500
```

Elke meting van de vertraging dekt de tijd sinds de vorige. Staan zowel de OTLP-export als het Prometheus-endpoint aan, dan meten ze om beurten, zodat elk een deel van de tijd ziet, en een korte piek misschien maar in een van beide te zien is.

### OneUptimeDatabaseConnectionsWaiting

Query's in een proces wachtten 10 minuten lang op een PostgreSQL-verbinding: de pool ervan is vol.

```text title="PromQL"
max by (namespace, job, pod, db_pool_role) (
  db_client_connection_count{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="pending"}
) > 0
```

Zoek naar trage query's in `db.client.operation.duration` en de traces, of geef de pool meer verbindingen, binnen wat PostgreSQL toestaat.

### OneUptimeServerErrors

Meer dan 5% van de verzoeken die een service in 5 minuten beantwoordde, waren 5xx-fouten, terwijl die service meer dan één verzoek per 10 seconden beantwoordde, 10 minuten lang.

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

De oorzaken van de fouten staan in de logs en traces van de service. `http.route` vertelt welke route ze teruggeeft.

### OneUptimeMetricsDown

Prometheus kon een pod van OneUptime 5 minuten lang niet scrapen: die ligt plat, start opnieuw, of biedt zijn metrics niet aan, en de andere waarschuwingen kunnen hem intussen niet zien.

```text title="PromQL"
up{namespace="oneuptime", job=~"oneuptime-.+-metrics"} == 0
```

Deze waarschuwing leest `up`, dat Prometheus voor elke scrape vastlegt, dus een OneUptime-project heeft zo'n reeks niet. Laat daar een monitor waarschuwen wanneer de metrics niet meer binnenkomen, en bewaak OneUptime van buitenaf met een heartbeat.

## De metrics

Elke metric die OneUptime over zichzelf vastlegt, ingedeeld naar wat hij meet. De namen zijn die van OpenTelemetry; gescrapet is een `.` een `_`, zoals in [Prometheus en Grafana](#prometheus-en-grafana). Een teller groeit alleen: lees de rate ervan. Een histogram telt waarden in buckets: lees de percentielen ervan. Een gauge, en een up-down-teller, is een waarde zoals die nu is; in het formaat van Prometheus is een up-down-teller een gauge.

Elk attribuut bevat een van een paar waarden, zoals de naam van een wachtrij of het patroon van een route, nooit een persoon of een record. De uitzonderingen zijn `oneuptime.telemetry.ingest.dropped.count`, dat het project en het drop-filter noemt, en de metrics van meldingen, die een aangepast kanaal noemen. Elke metric draagt ook de eigen attributen van de service: `service.name`, en bij Kubernetes de pod, de namespace en de node ervan.

Een metric verschijnt zodra OneUptime hem voor het eerst vastlegt: die van een sonde alleen in de sondes, en die van een taak zodra er een taak draait.

This release records the tables of HTTP requests; background jobs and queues; scheduled jobs; Valkey, caches and locks; health checks, logs and faults; telemetry ingestion; probes; notifications and on-call; live updates; workflows, runbooks, the runner and AI; and sign-ins, limits, billing and integrations, but for what the note above each leaves out. It does not record the other tables yet, so their metrics, and the panels and alerts that read them, stay empty: databases. The Node.js processes table is the Node.js server's: a Rust server has no event loop or JavaScript heap to measure, so `OneUptimeEventLoopLagHigh` never fires.

### HTTP-verzoeken

Elk verzoek dat een server van OneUptime beantwoordt, en elk verzoek dat hij aan een andere server doet. `http.route` is het patroon van de route, zoals `/api/monitor/:id`, of `unmatched` voor een verzoek dat geen route aannam: nooit het adres zelf. This release records the requests a server answers, and not yet those it makes to other servers: `http.client.request.count` and `http.client.request.duration`.

| Metric | Type | Eenheid | Attributen | Wat het meet |
| --- | --- | --- | --- | --- |
| `http.server.request.count` | Teller | `1` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Beantwoorde verzoeken |
| `http.server.request.duration` | Histogram | `ms` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Hoe lang het beantwoorden van elk verzoek duurde |
| `http.server.active_requests` | Up-down-teller | `1` | `http.request.method` | Verzoeken die nu worden beantwoord |
| `http.server.request.body.size` | Histogram | `By` | `http.request.method`, `http.route` | De grootte van de body van elk verzoek |
| `http.server.response.body.size` | Histogram | `By` | `http.request.method`, `http.route`, `status_class` | De grootte van de body van elk antwoord |
| `http.client.request.count` | Teller | `1` | `http.request.method`, `http.response.status_code`, `http.response.status_class`, `http.client.target`, `http.client.library` | Verzoeken die OneUptime aan andere servers deed: `http.client.target` is `internal` voor de eigen services, `external` voor de rest |
| `http.client.request.duration` | Histogram | `ms` | `http.request.method`, `http.response.status_class`, `http.client.target`, `http.client.library` | Hoe lang elk van die verzoeken duurde |

### Achtergrondtaken en wachtrijen

De taken die OneUptime in PostgreSQL in de wachtrij zet en op de achtergrond uitvoert: telemetrie-ingestie, meldingen, bereikbaarheidsoproepen, de resultaten van monitors en de rest. `messaging.destination.name` is de wachtrij, en `messaging.operation.name` de taak.

| Metric | Type | Eenheid | Attributen | Wat het meet |
| --- | --- | --- | --- | --- |
| `worker.job.count` | Teller | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Uitgevoerde taken, per `outcome`: `success`, `failure`, `timeout`, of `delayed` voor een taak die terug in haar wachtrij is gezet om later te draaien |
| `worker.job.duration` | Histogram | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Hoe lang elke taak draaide |
| `worker.job.active` | Up-down-teller | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Taken die nu draaien |
| `worker.job.wait.duration` | Histogram | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Hoe lang elke taak in haar wachtrij wachtte voordat een worker haar startte |
| `worker.job.retry.count` | Teller | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Taken die opnieuw zijn gestart na een mislukte poging |
| `worker.job.stalled.count` | Teller | `1` | `messaging.system`, `messaging.destination.name` | Taken waarvan de worker de lock niet meer verlengde voordat ze klaar waren |
| `worker.error.count` | Teller | `1` | `messaging.system`, `messaging.destination.name` | Fouten van de worker van een wachtrij zelf, zoals een verloren verbinding met PostgreSQL |
| `queue.enqueue.count` | Teller | `1` | `messaging.system`, `messaging.destination.name`, `outcome` | Taken die aan een wachtrij zijn toegevoegd, per `outcome`: `enqueued`, `deduplicated`, of `error` voor een taak die niet kon worden toegevoegd, zoals een taak die werd geweigerd terwijl de Valkey van de wachtrijen onbereikbaar is |
| `queue.size` | Gauge | `1` | `messaging.system`, `messaging.destination.name`, `state` | Taken die nu in elke wachtrij staan, per `state`: `waiting`, `active`, `delayed`, `failed` en de rest |

### Geplande taken

De taken die OneUptime volgens een schema uitvoert, zoals het ophalen van hun monitors door de sondes, of het opruimen van oude gegevens. `cron.job` is de naam van de taak.

| Metric | Type | Eenheid | Attributen | Wat het meet |
| --- | --- | --- | --- | --- |
| `oneuptime.cron.run.count` | Teller | `1` | `cron.job`, `cron.runner`, `outcome` | Uitvoeringen, per `outcome`: `success`, `error` of `skipped` |
| `oneuptime.cron.run.duration` | Histogram | `ms` | `cron.job`, `cron.runner`, `outcome` | Hoe lang elke uitvoering duurde |
| `oneuptime.cron.skipped.count` | Teller | `1` | `cron.job`, `reason` | Overgeslagen uitvoeringen, zoals wanneer de vorige uitvoering de lock van de taak nog had |

### Databases

De eigen PostgreSQL, ClickHouse en Valkey van OneUptime. `db.system.name` noemt de database, en `db.pool.role` de PostgreSQL-pool: `primary` of `replica`.

| Metric | Type | Eenheid | Attributen | Wat het meet |
| --- | --- | --- | --- | --- |
| `db.client.operation.count` | Teller | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Uitgevoerde query's en opdrachten |
| `db.client.operation.duration` | Histogram | `ms` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Hoe lang elk ervan duurde |
| `db.client.error.count` | Teller | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `error.type` | Query's en bewerkingen van de pool die mislukten, per `error.type` |
| `db.client.slow_query.count` | Teller | `1` | `db.system.name`, `cause` | Query's die trager waren dan de drempel voor trage query's, per `cause`: de `database`, of de eigen `event_loop` van het proces |
| `db.client.lock_contention.count` | Teller | `1` | `db.system.name`, `db.response.status_code` | Lock-time-outs (55P03) en deadlocks (40P01) van PostgreSQL |
| `db.client.timeout.count` | Teller | `1` | `db.system.name`, `reason` | Query's, en wachttijden op een verbinding, die een time-out kregen |
| `db.client.connection.count` | Gauge | `1` | `db.system.name`, `db.pool.role`, `state` | PostgreSQL-verbindingen van elke pool, per `state`: `used`, `idle`, of `pending` voor een query die op een verbinding wacht |
| `oneuptime.db.read_replica.read.count` | Teller | `1` | `db.system.name`, `outcome` | Leesacties die de leesreplica bediende, of die op de primary bleven, per `outcome` |
| `oneuptime.db.queue_job_connections.running` | Gauge | `1` | — | PostgreSQL-verbindingen die achtergrondtaken nu vasthouden, binnen hun deel van de pool |
| `oneuptime.db.queue_job_connections.waiting` | Gauge | `1` | — | Achtergrondtaken die nu wachten op een PostgreSQL-verbinding uit hun deel |

### Valkey, caches en locks

This release records the reconnections to Valkey and whether it is connected, the lookups of the cache every server shares, and the locks and permits, and not yet the in-memory caches' lookups and `oneuptime.cache.eviction.count`. `oneuptime.cache.rule_set.generation.count` stays empty: a Rust server keeps no project's rules between the incidents and alerts it creates, reading them each time, so no generation of them starts.

| Metric | Type | Eenheid | Attributen | Wat het meet |
| --- | --- | --- | --- | --- |
| `oneuptime.redis.reconnect.count` | Teller | `1` | `redis.client` | Herverbindingen met Valkey, per `redis.client`: `primary`, `bullmq` voor die van de wachtrijen, `bullmq-fail-fast` voor taken die buiten een wachtrijtaak worden toegevoegd en die worden geweigerd terwijl de Valkey van de wachtrijen onbereikbaar is, of `job-data` voor de gegevens die taken in de wachtrij lezen uit een aparte Valkey voor de wachtrijen |
| `oneuptime.redis.connected` | Gauge | `1` | `redis.client` | `1` zolang de client met Valkey verbonden is, `0` zolang dat niet zo is |
| `oneuptime.cache.request.count` | Teller | `1` | `cache.tier`, `outcome` | Opzoekingen in de cache, per `cache.tier` en `outcome`: `hit`, `miss` of `error` |
| `oneuptime.cache.eviction.count` | Teller | `1` | `cache.tier`, `reason` | Vermeldingen die een cache in het geheugen liet vallen of weigerde, per `reason` |
| `oneuptime.cache.rule_set.generation.count` | Teller | `1` | `scope`, `cause` | Keren dat de bewaarde regels van de projecten veranderden, zodat elk proces ze opnieuw las |
| `oneuptime.semaphore.acquire.count` | Teller | `1` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Pogingen om een lock of een vergunning te nemen die via Valkey wordt gedeeld, per `outcome` |
| `oneuptime.semaphore.acquire.duration` | Histogram | `ms` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Hoe lang elke poging duurde |
| `oneuptime.semaphore.lock_lost.count` | Teller | `1` | `semaphore.kind`, `semaphore.namespace` | Locks en vergunningen die verloren gingen voordat ze werden vrijgegeven |

### Node.js-processen

Elk proces van OneUptime legt deze vast. In het formaat van Prometheus heeft `process.runtime.nodejs.eventloop.lag` een label `quantile` in plaats van een eigen attribuut: `mean`, `p99` of `max`.

| Metric | Type | Eenheid | Attributen | Wat het meet |
| --- | --- | --- | --- | --- |
| `process.runtime.nodejs.eventloop.lag` | Gauge | `ms` | `quantile` | Hoe laat de event loop uitvoerde wat aan de beurt was, sinds de vorige meting: het eerste getal om te lezen wanneer OneUptime traag is |
| `process.runtime.nodejs.eventloop.utilization` | Gauge | `1` | — | Het deel van de tijd dat de event loop bezig was sinds de vorige meting, van 0 tot 1 |
| `process.runtime.nodejs.cpu.utilization` | Gauge | `1` | — | Het deel van één CPU-kern dat het proces sinds de vorige meting gebruikte; boven 1 op meerdere kernen |
| `process.runtime.nodejs.memory.heap.used` | Gauge | `By` | — | JavaScript-heap in gebruik |
| `process.runtime.nodejs.memory.heap.total` | Gauge | `By` | — | Toegewezen JavaScript-heap |
| `process.runtime.nodejs.memory.heap.limit` | Gauge | `By` | — | Het maximum aan heap dat het proces mag gebruiken |
| `process.runtime.nodejs.memory.heap.utilization` | Gauge | `1` | — | Heap in gebruik, als deel van die limiet, van 0 tot 1 |
| `process.runtime.nodejs.memory.rss` | Gauge | `By` | — | Al het geheugen dat het proces vasthoudt |
| `process.runtime.nodejs.memory.external` | Gauge | `By` | — | Geheugen van objecten buiten de heap die JavaScript-objecten vasthouden |
| `process.runtime.nodejs.memory.array_buffers` | Gauge | `By` | — | Geheugen van buffers, die van Node.js zelf inbegrepen |
| `process.runtime.nodejs.gc.duration` | Histogram | `ms` | `gc.type` | Hoe lang elke garbage collection het proces pauzeerde, per `gc.type` |
| `process.runtime.nodejs.active_resources` | Gauge | `1` | — | Handles en verzoeken die het proces draaiende houden: sockets, timers, bestanden |
| `process.runtime.nodejs.uptime` | Gauge | `s` | — | Hoe lang het proces heeft gedraaid |

### Gezondheidscontroles, logs en fouten

This release records the answers to the status checks and the lines OneUptime logs, and not yet the errors it met: `oneuptime.fault.count`. It sends no log lines over OTLP yet, so it records none of `otel.sdk.processor.log.processed`, `otel.sdk.processor.log.queue.size` and `otel.sdk.processor.log.queue.capacity`.

| Metric | Type | Eenheid | Attributen | Wat het meet |
| --- | --- | --- | --- | --- |
| `status.check.success` | Teller | `1` | — | Antwoorden op `/status` |
| `status.ready.success` | Teller | `1` | — | Antwoorden op `/status/ready` die gereed zeiden |
| `status.ready.failed` | Teller | `1` | — | Antwoorden op `/status/ready` die niet gereed zeiden |
| `status.live.success` | Teller | `1` | — | Antwoorden op `/status/live` die levend zeiden |
| `status.live.failed` | Teller | `1` | — | Antwoorden op `/status/live` die niet levend zeiden |
| `status.dependency.check.count` | Teller | `1` | `dependency`, `outcome` | Antwoorden op `/status/database`, `/status/analytics-database` en `/status/global-cache`, per `dependency` en `outcome` |
| `oneuptime.log.count` | Teller | `1` | `severity` | Regels die OneUptime logde, per `severity` |
| `oneuptime.fault.count` | Teller | `1` | `error.class`, `error.type` | Fouten die OneUptime tegenkwam, per `error.class` en `error.type`, ook de fouten die uit de lijst Problemen worden gehouden |
| `otel.sdk.processor.log.processed` | Teller | `1` | `error.type` | Logregels die via OTLP zijn verstuurd; `error.type` zegt `queue_full` of `export_failed` voor de regels die verloren gingen |
| `otel.sdk.processor.log.queue.size` | Gauge | `1` | — | Logregels die wachten om te worden verstuurd |
| `otel.sdk.processor.log.queue.capacity` | Gauge | `1` | — | Het maximale aantal regels in die wachtrij voordat nieuwe regels worden weggegooid |

### Telemetrie-ingestie

De logs, metrics, traces en de rest die OneUptime voor zijn projecten binnenkrijgt. `telemetry.signal` is de soort, zoals `logs` of `traces`, en `telemetry.surface` de weg waarlangs het binnenkwam: OTLP, een compatibel endpoint, een upload. This release records the requests each route and protocol takes in, the MQTT clients connected, the records kept and dropped, the rows written to ClickHouse, the batches the write-ahead log hands on and what it holds, and the telemetry writer's work; decoded sizes are those of OTLP's own payloads, over HTTP and gRPC. Of the requests and batches refused, it counts those refused for their key, a budget or the telemetry queue, those over OTLP's size, the publishes MQTT drops, those answered while ingestion is switched off and the batches ClickHouse refuses once they were taken in. The rows waiting to be written are those still in memory: once in the write-ahead log on disk, they are counted in the bytes waiting until ClickHouse has them. A Rust server decodes each payload while it answers its request and keeps none waiting in a queue, so it records none of `oneuptime.telemetry.body_store.operation.count`, `oneuptime.telemetry.body_store.operation.duration`, `oneuptime.telemetry.body_store.bytes`, `oneuptime.telemetry.decode_budget.wait.duration`, `oneuptime.telemetry.decode_budget.inflight_bytes` and `oneuptime.telemetry.decode_budget.waiting`. It refuses a write when its buffer is full rather than holding it, so it records no `oneuptime.telemetry.fanin.capacity_waiters`, and it keeps no address or user a scrub rule hid for Security Events, so it records neither `oneuptime.security.address_vault.write.count` nor `oneuptime.security.user_vault.write.count`.

| Metric | Type | Eenheid | Attributen | Wat het meet |
| --- | --- | --- | --- | --- |
| `telemetry.ingest.request.count` | Teller | `1` | `telemetry.signal`, `telemetry.surface`, `outcome`, `drop.reason` | Ingestieverzoeken, per `outcome`: `accepted`, `rejected` of `error` |
| `telemetry.ingest.request.duration` | Histogram | `ms` | `telemetry.signal`, `telemetry.surface`, `outcome` | Hoe lang het beantwoorden van elk verzoek duurde |
| `telemetry.ingest.request.payload.size` | Histogram | `By` | `telemetry.signal`, `telemetry.surface` | De grootte van de body van elk verzoek zoals die binnenkwam, voordat die wordt gedecomprimeerd |
| `telemetry.ingest.bytes` | Teller | `By` | `telemetry.signal`, `telemetry.surface` | Ontvangen bytes, voordat ze worden gedecomprimeerd |
| `telemetry.ingest.decoded.bytes` | Teller | `By` | `telemetry.signal` | Gelezen bytes, eenmaal gedecomprimeerd en gedecodeerd |
| `telemetry.ingest.decoded.size` | Histogram | `By` | `telemetry.signal` | De grootte van elke payload, eenmaal gedecomprimeerd en gedecodeerd |
| `telemetry.ingest.records` | Teller | `1` | `telemetry.signal` | Binnengekomen records: logregels, spans, metriekpunten en de rest |
| `telemetry.ingest.persisted.rows` | Teller | `1` | `db.collection.name` | Rijen die naar ClickHouse zijn geschreven, per `db.collection.name`, de tabel |
| `telemetry.ingest.persisted.bytes` | Teller | `By` | `db.collection.name` | Bytes die naar ClickHouse zijn geschreven |
| `telemetry.ingest.rejected.count` | Teller | `1` | `telemetry.signal`, `telemetry.surface`, `reason` | Verzoeken en batches die werden geweigerd, afgestoten of weggegooid voordat ze werden opgeslagen, per `reason` |
| `oneuptime.telemetry.ingest.dropped.count` | Teller | `1` | `telemetry.signal`, `oneuptime.drop_filter.action`, `oneuptime.project.id`, `oneuptime.drop_filter.id` | Records die de drop-filters van een project weggooiden, per project en filter: één reeks voor elk filter dat iets weggooit |
| `oneuptime.telemetry.mqtt.active_connections` | Up-down-teller | `1` | — | MQTT-clients die nu verbonden zijn |
| `oneuptime.telemetry.fanin.flush.count` | Teller | `1` | `db.collection.name`, `outcome` | Batches die naar ClickHouse zijn geschreven, of aan de telemetry writer overgedragen, per `outcome` |
| `oneuptime.telemetry.fanin.flush.duration` | Histogram | `ms` | `db.collection.name`, `outcome` | Hoe lang het schrijven van elke batch duurde |
| `oneuptime.telemetry.fanin.batch.rows` | Histogram | `1` | `db.collection.name` | Rijen in elke batch |
| `oneuptime.telemetry.fanin.batch.bytes` | Histogram | `By` | `db.collection.name` | De grootte van elke batch |
| `oneuptime.telemetry.fanin.retry.count` | Teller | `1` | `db.collection.name`, `oneuptime.fanin.held` | Batches die opnieuw zijn geschreven na een fout die voorbijgaat |
| `oneuptime.telemetry.fanin.too_many_partitions.rows` | Teller | `1` | `db.collection.name` | Rijen die ClickHouse weigerde omdat ze in te veel partities vielen, één voor één opnieuw geschreven |
| `oneuptime.telemetry.fanin.buffered_rows` | Gauge | `1` | `db.collection.name` | Rijen die nu wachten om te worden geschreven |
| `oneuptime.telemetry.fanin.pending_bytes` | Gauge | `By` | — | Bytes die nu wachten, of worden geschreven |
| `oneuptime.telemetry.fanin.active_inserts` | Gauge | `1` | — | Batches die nu worden geschreven |
| `oneuptime.telemetry.fanin.capacity_waiters` | Gauge | `1` | — | Schrijfacties die nu wachten op ruimte in de buffer |
| `oneuptime.telemetry.writer.request.count` | Teller | `1` | `db.collection.name`, `outcome` | Batches die de telemetry writer aannam, per `outcome` |
| `oneuptime.telemetry.writer.request.duration` | Histogram | `ms` | `db.collection.name`, `outcome` | Hoe lang hij met elke batch bezig was |
| `oneuptime.telemetry.writer.shed.count` | Teller | `1` | — | Batches die de telemetry writer met 429 afwees, omdat hij vol was |
| `oneuptime.telemetry.writer.forward.bytes` | Teller | `By` | `db.collection.name`, `encoding` | Bytes die de andere pods naar de telemetry writer stuurden, per `encoding`: `raw` of `gzip` |
| `oneuptime.telemetry.writer.forward.splits.count` | Teller | `1` | `db.collection.name` | Batches die te groot waren voor de telemetry writer en in tweeën werden gesplitst |
| `oneuptime.telemetry.writer.inflight` | Gauge | `1` | — | Batches die de telemetry writer nu schrijft |
| `oneuptime.telemetry.writer.inflight_bytes` | Gauge | `By` | — | Bytes die hij nu schrijft |
| `oneuptime.telemetry.body_store.operation.count` | Teller | `1` | `operation`, `outcome` | Payloads die worden opgeslagen, gelezen en verwijderd terwijl ze in een wachtrij wachten, per `operation` en `outcome` |
| `oneuptime.telemetry.body_store.operation.duration` | Histogram | `ms` | `operation` | Hoe lang elke bewerking duurde |
| `oneuptime.telemetry.body_store.bytes` | Teller | `By` | `operation` | Opgeslagen en gelezen bytes, per `operation` |
| `oneuptime.telemetry.decode_budget.wait.duration` | Histogram | `ms` | — | Hoe lang een taak op geheugen wachtte om haar payload te decoderen |
| `oneuptime.telemetry.decode_budget.inflight_bytes` | Gauge | `By` | — | Geheugen dat payloads die worden gedecodeerd nu vasthouden |
| `oneuptime.telemetry.decode_budget.waiting` | Gauge | `1` | — | Taken die nu op dat geheugen wachten |
| `oneuptime.security.address_vault.write.count` | Teller | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.address_vault.outcome` | Adressen die een scrub-regel verborg en die voor Beveiligingsgebeurtenissen werden bewaard, per uitkomst |
| `oneuptime.security.user_vault.write.count` | Teller | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.user_vault.outcome` | Gebruikers die een scrub-regel verborg en die voor Beveiligingsgebeurtenissen werden bewaard, per uitkomst |

### Sondes

De sondes leggen deze vast, behalve de metrics `probe.scheduling.*`, `probe.dispatch.lag` en `probe.monitor_test.wait`, die de `app`-servers vastleggen die de sondes hun werk geven.

| Metric | Type | Eenheid | Attributen | Wat het meet |
| --- | --- | --- | --- | --- |
| `probe.monitor.check.count` | Teller | `1` | `monitor.type`, `outcome` | Uitgevoerde monitorcontroles, per `monitor.type` en `outcome` |
| `probe.monitor.check.duration` | Histogram | `ms` | `monitor.type`, `outcome` | Hoe lang elke controle duurde |
| `probe.monitor.check.overlap.count` | Teller | `1` | `monitor.type`, `outcome` | Monitors die opnieuw werden uitgedeeld terwijl een controle ervan nog liep, per `outcome`: `deferred` of `superseded` |
| `probe.network_device.poll.count` | Teller | `1` | `poll_mode`, `outcome` | Polls van netwerkapparaten, per `poll_mode` (`ping` of `snmp`) en `outcome` |
| `probe.network_device.poll.duration` | Histogram | `ms` | `poll_mode`, `outcome` | Hoe lang elke poll duurde |
| `probe.network_device.poll.slots.in_use` | Gauge | `1` | — | Polls van netwerkapparaten die nu draaien |
| `probe.network_device.poll.slots.capacity` | Gauge | `1` | — | Het maximum dat tegelijk mag draaien (`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`) |
| `probe.network_device.poll.slots.waiting` | Gauge | `1` | — | Polls die nu op een slot wachten |
| `probe.certificate_revocation.cache.lookup.count` | Teller | `1` | `cache`, `result` | Opzoekingen in de caches voor ingetrokken certificaten, per `cache` (`ocsp` of `crl`) en `result` |
| `probe.certificate_revocation.crl_cache.size` | Gauge | `1` | — | Lijsten met ingetrokken certificaten die nu worden bewaard |
| `probe.certificate_revocation.crl_cache.bytes` | Gauge | `By` | — | Het geheugen dat ze innemen, begrensd door `PROBE_CRL_CACHE_MAX_MB` |
| `probe.ingest.batch.count` | Teller | `1` | `outcome` | Batches met controleresultaten die naar OneUptime zijn gestuurd, per `outcome` |
| `probe.ingest.batch.duration` | Histogram | `ms` | `outcome` | Hoe lang het versturen van elke batch duurde |
| `probe.ingest.batch.size` | Histogram | `1` | `outcome` | Controleresultaten in elke batch |
| `probe.ingest.batch.bytes` | Teller | `By` | `outcome` | Verstuurde bytes |
| `probe.ingest.dropped.count` | Teller | `1` | `reason` | Controleresultaten die werden geweigerd of nooit aankwamen, per `reason` |
| `probe.ingest.queue.size` | Gauge | `1` | — | Controleresultaten die nu wachten om te worden verstuurd |
| `probe.ingest.queue.bytes` | Gauge | `By` | — | Bytes die nu wachten |
| `probe.network_device.ingest.batch.count` | Teller | `1` | `outcome` | Batches met pollresultaten die naar OneUptime zijn gestuurd, per `outcome` |
| `probe.network_device.ingest.batch.duration` | Histogram | `ms` | `outcome` | Hoe lang het versturen van elke batch duurde |
| `probe.network_device.ingest.batch.size` | Histogram | `1` | `outcome` | Pollresultaten in elke batch |
| `probe.network_device.ingest.batch.bytes` | Teller | `By` | `outcome` | Verstuurde bytes |
| `probe.network_device.ingest.dropped.count` | Teller | `1` | `reason` | Pollresultaten die werden geweigerd of nooit aankwamen, per `reason` |
| `probe.network_device.ingest.queue.size` | Gauge | `1` | — | Pollresultaten die nu wachten om te worden verstuurd |
| `probe.network_device.ingest.queue.bytes` | Gauge | `By` | — | Bytes die nu wachten |
| `probe.synthetic.slots.running` | Gauge | `1` | — | Controles van synthetische monitors die nu draaien |
| `probe.synthetic.slots.waiting` | Gauge | `1` | — | Controles van synthetische monitors die nu op een slot wachten |
| `probe.synthetic.rejected.count` | Teller | `1` | `reason` | Controles van synthetische monitors die werden afgewezen omdat de wachtrij vol was |
| `probe.traceroute.skipped.count` | Teller | `1` | — | Traceroutes na een mislukte controle die werden overgeslagen omdat er al te veel draaiden |
| `probe.scheduling.waiting` | Gauge | `1` | `lane` | Verzoeken om werk van sondes die nu op deze `app`-server op een slot wachten, per `lane`: `work` of `monitor-tests` |
| `probe.scheduling.running` | Gauge | `1` | `lane` | Verzoeken om werk van sondes die nu op deze `app`-server draaien |
| `probe.scheduling.slot_wait` | Histogram | `ms` | `lane` | Hoe lang elk verzoek van een sonde op een slot wachtte |
| `probe.scheduling.refused.count` | Teller | `1` | `lane`, `reason` | Verzoeken van sondes die met bezet werden beantwoord, per `reason`: `queue-full` of `waited-too-long` |
| `probe.scheduling.reconnect.count` | Teller | `1` | `lane` | Antwoorden die een sonde vroegen opnieuw te verbinden omdat er verzoeken op een slot op deze `app`-server wachtten, zodat haar volgende verzoeken er een met ruimte kunnen bereiken, per `lane` |
| `probe.dispatch.lag` | Histogram | `ms` | — | Hoe laat elke monitor aan zijn sonde werd gegeven, na het moment waarop hij aan de beurt was: een heel interval of meer is een overgeslagen controle |
| `probe.monitor_test.wait` | Histogram | `ms` | — | Hoe lang elke uitvoering van Monitor testen op een sonde wachtte |

### Meldingen en bereikbaarheid

Wat elke `notification.*`-metric telt, en de waarden van de attributen ervan, staan op [Metrics voor de bezorging van meldingen](/docs/self-hosted/notification-delivery-metrics).

This release records the incidents, alerts and episodes that call for notifications, the notifications handed to providers and how the providers said they ended, the on-call policies that could not start and the maintenance events that could not move on time, the on-call shift reminders and calendar feeds, and not yet how long after their trigger or the time they were due they went out: `notification.time_to_send` and `notification.send.lag`. `oneuptime.create_chain.unfinished_at_shutdown.count` stays empty: before a Rust server answers a create, it has run the record's rules, written its on-call policies' runs and queued the job that opens its channels, which runs even if that server stops, so nothing a create sets off is lost when a server stops. A post into a Slack, Microsoft Teams, Mattermost or Matrix channel is counted but not timed, and an on-call page sent to a custom channel does not say which channel it went to.

| Metric | Type | Eenheid | Attributen | Wat het meet |
| --- | --- | --- | --- | --- |
| `notification.trigger.count` | Teller | `1` | `notification.trigger.type`, `notification.trigger.source`, `monitor.type` | Aangemaakte incidenten, waarschuwingen en episodes die mensen een melding sturen |
| `notification.send.count` | Teller | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Meldingen die aan een provider zijn overgedragen, per `outcome`: `success`, `failure` of `not_sent` |
| `notification.send.duration` | Histogram | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Hoe lang de provider erover deed om elke melding aan te nemen |
| `notification.time_to_send` | Histogram | `ms` | `notification.channel`, `notification.page.start`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Hoe lang na de aanleiding een bereikbaarheidsoproep zijn provider bereikte |
| `notification.send.lag` | Histogram | `ms` | `notification.channel`, `notification.schedule`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Hoe lang nadat ze aan de beurt was een later verstuurde melding haar provider bereikte |
| `notification.delivery.count` | Teller | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Hoe de meldingen afliepen die providers aannamen, zoals de providers dat melden |
| `notification.delivery.duration` | Histogram | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Hoe lang nadat de provider haar aannam elke melding afliep |
| `oneuptime.on_call.policy_start.failure.count` | Teller | `1` | `on_call.page.role`, `notification.trigger.type` | Bereikbaarheidsbeleid waarmee een nieuw incident, een nieuwe waarschuwing of een nieuwe episode mensen moest oproepen en dat niet kon starten, zodat niemand werd opgeroepen |
| `oneuptime.create_chain.unfinished_at_shutdown.count` | Teller | `1` | `notification.trigger.type` | Incidenten, waarschuwingen en episodes waarvan de regels, oproepen en kanalen nog liepen toen een server stopte |
| `oneuptime.scheduled_maintenance.state_change.failure.count` | Teller | `1` | `scheduled_maintenance.state_change` | Onderhoudsgebeurtenissen die niet op tijd konden beginnen of eindigen; elke wordt opnieuw geprobeerd |
| `oncall_shift_reminders` | Teller | `1` | `oneuptime.oncall_shift_reminder.outcome` | Herinneringen aan bereikbaarheidsdiensten en berichten over wijzigingen, per uitkomst |
| `oncall_calendar_render_duration_ms` | Histogram | `ms` | `oneuptime.oncall_calendar.feed_kind` | Hoe lang het opbouwen van een agendafeed voor de bereikbaarheid duurde |
| `oncall_calendar_render_events` | Histogram | `1` | `oneuptime.oncall_calendar.feed_kind` | Gebeurtenissen in elke opgebouwde agendafeed |

### Live-updates

De pagina's die mensen open hebben, volgen via live-updates de records die ze tonen.

This release records the pages connected and what they follow, the requests to follow records, the connections by transport, the changes queued, told and dropped, and how long a write waited to learn who could read its records before it. `oneuptime.realtime.cluster.rpc.duration` and `oneuptime.realtime.cluster.rpc.timeout.count` stay empty: a Rust server does not look for the pages listening on the other servers. It sends each change to them all, and each tells its own pages; before a write that may take a record away from someone, it asks them all who among their own pages could read it.

| Metric | Type | Eenheid | Attributen | Wat het meet |
| --- | --- | --- | --- | --- |
| `oneuptime.realtime.connections.active` | Gauge | `1` | — | Browsers die nu verbonden zijn |
| `oneuptime.realtime.rooms.active` | Gauge | `1` | — | Soorten records die ze nu volgen |
| `oneuptime.realtime.pending_events` | Gauge | `1` | — | Wijzigingen die nu wachten om te worden verstuurd |
| `oneuptime.realtime.join.count` | Teller | `1` | `oneuptime.realtime.outcome` | Verzoeken om records te volgen, per uitkomst |
| `oneuptime.realtime.connection.count` | Teller | `1` | `oneuptime.realtime.transport` | Verbindingen voor live-updates, per transport waarop ze openden (`websocket`, `polling`), en long-polling-verbindingen die naar WebSocket overstapten (`upgraded`) |
| `oneuptime.realtime.event.count` | Teller | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Wijzigingen die in de wachtrij zijn gezet, verstuurd of weggegooid, per tabel, soort wijziging en uitkomst |
| `oneuptime.realtime.cluster.rpc.duration` | Histogram | `ms` | `oneuptime.realtime.outcome` | Hoe lang servers erover deden om van elkaar te horen wie een wijziging volgt |
| `oneuptime.realtime.cluster.rpc.timeout.count` | Teller | `1` | — | Daarvan de aanvragen die een time-out kregen |
| `oneuptime.realtime.before_write.decision.duration` | Histogram | `ms` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Hoe lang een wijziging wachtte om te weten wie de records mag lezen die ze raakt |
| `oneuptime.realtime.before_write.decision.skipped.count` | Teller | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type` | Wijzigingen waarvoor niemands leesrecht hoefde te worden gecontroleerd |

### Workflows, runbooks, de Runner en AI

This release records the workflow runs and components, the runbook runs and steps, the calls to AI models and the tools OneUptime AI and its MCP server ran, and not yet the jobs a runner ran, which a runner records itself: `oneuptime.runner.job.count`, `oneuptime.runner.job.duration` and `oneuptime.runner.job.active`.

| Metric | Type | Eenheid | Attributen | Wat het meet |
| --- | --- | --- | --- | --- |
| `oneuptime.workflow.run.count` | Teller | `1` | `outcome`, `mode` | Uitvoeringen van workflows, per `outcome` en `mode` |
| `oneuptime.workflow.run.duration` | Histogram | `ms` | `outcome`, `mode` | Hoe lang elke uitvoering duurde |
| `oneuptime.workflow.component.count` | Teller | `1` | `workflow.component.id`, `outcome` | Uitgevoerde workflowonderdelen, per `workflow.component.id` en `outcome` |
| `oneuptime.workflow.component.duration` | Histogram | `ms` | `workflow.component.id`, `outcome` | Hoe lang elk onderdeel duurde |
| `oneuptime.runbook.execution.count` | Teller | `1` | `outcome` | Uitvoeringen van runbooks, per `outcome` |
| `oneuptime.runbook.execution.duration` | Histogram | `ms` | `outcome` | Hoe lang elke uitvoering duurde |
| `oneuptime.runbook.step.count` | Teller | `1` | `runbook.step.type`, `outcome` | Uitgevoerde runbookstappen, per `runbook.step.type` en `outcome` |
| `oneuptime.runbook.step.duration` | Histogram | `ms` | `runbook.step.type`, `outcome` | Hoe lang elke stap duurde |
| `oneuptime.runner.job.count` | Teller | `1` | `job.kind`, `job.subtype`, `outcome` | Taken die een Runner uitvoerde, per `job.kind` (`runbook` of `code_fix`) en `outcome` |
| `oneuptime.runner.job.duration` | Histogram | `ms` | `job.kind`, `job.subtype`, `outcome` | Hoe lang elke taak duurde |
| `oneuptime.runner.job.active` | Up-down-teller | `1` | `job.kind` | Taken die nu op een Runner draaien |
| `gen_ai.client.operation.count` | Teller | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Aanroepen van een AI-model, per provider, model en `outcome` |
| `gen_ai.client.operation.duration` | Histogram | `ms` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Hoe lang elke aanroep duurde |
| `gen_ai.client.token.usage` | Teller | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.token.type` | Gebruikte tokens, per provider, model en `gen_ai.token.type` |
| `oneuptime.ai.tool.call.count` | Teller | `1` | `ai.tool.name`, `outcome` | Tools die OneUptime AI uitvoerde, per `ai.tool.name` en `outcome` |
| `oneuptime.ai.tool.call.duration` | Histogram | `ms` | `ai.tool.name`, `outcome` | Hoe lang elke uitvoering duurde |
| `oneuptime.mcp.tool.call.count` | Teller | `1` | `mcp.tool.name`, `outcome` | Toolaanroepen die de MCP-server van OneUptime beantwoordde, per `mcp.tool.name` en `outcome` |
| `oneuptime.mcp.tool.call.duration` | Histogram | `ms` | `mcp.tool.name`, `outcome` | Hoe lang elke aanroep duurde |

### Aanmeldingen, limieten, facturering en integraties

This release records the sign-in attempts, the requests the rate limits refused and the integrations a minute's run left due for a read, and not yet `oneuptime.license.sync.count`, `oneuptime.billing.webhook.count`, `oneuptime.billing.metered_report.count`, `oneuptime.billing.metered_report.pass.count`, `oneuptime.billing.metered_report.pass.duration`, `oneuptime.billing.metered_report.pass.projects_left` and `oneuptime.marketplace.usage_report.count`.

| Metric | Type | Eenheid | Attributen | Wat het meet |
| --- | --- | --- | --- | --- |
| `oneuptime.auth.attempt.count` | Teller | `1` | `auth.method`, `outcome` | Aanmeldpogingen, per `auth.method` en `outcome` |
| `oneuptime.rate_limit.rejected.count` | Teller | `1` | `rate_limit.scope`, `rate_limit.granularity` | Verzoeken die een snelheidslimiet weigerde, per `rate_limit.scope` |
| `oneuptime.rate_limit.unavailable.count` | Teller | `1` | — | Controles van de snelheidslimiet die niet konden draaien, omdat Valkey niet antwoordde |
| `oneuptime.connection_read.due_unclaimed` | Histogram | `1` | `connection.kind`, `reason` | Integraties die aan de beurt waren voor een geplande uitlezing en die de uitvoering van een minuut voor de volgende liet liggen, per `connection.kind` en `reason` |
| `oneuptime.license.sync.count` | Teller | `1` | `outcome` | Controles van de Enterprise-licentie, per `outcome` |
| `oneuptime.billing.webhook.count` | Teller | `1` | `billing.event.type`, `outcome` | Afgehandelde gebeurtenissen van de factureringsprovider, per `billing.event.type` en `outcome` |
| `oneuptime.billing.metered_report.count` | Teller | `1` | `billing.product`, `outcome` | Gebruiksrapporten die naar de facturering zijn gestuurd, per `billing.product` en `outcome` |
| `oneuptime.billing.metered_report.pass.count` | Teller | `1` | `event` | Rondes van het dagelijkse gebruiksrapport langs elk project, per `event`: `started` of `finished` |
| `oneuptime.billing.metered_report.pass.duration` | Histogram | `s` | — | Hoe lang een ronde duurde |
| `oneuptime.billing.metered_report.pass.projects_left` | Gauge | `1` | — | Projecten die de lopende ronde nog moet rapporteren |
| `oneuptime.marketplace.usage_report.count` | Teller | `1` | `marketplace.provider`, `outcome` | Gebruiksrapporten die naar een cloudmarketplace zijn gestuurd, per `marketplace.provider` en `outcome` |

## Problemen oplossen

:::details Er komt niets aan
Controleer of het endpoint en de headers, of `none`, allebei zijn ingesteld, en bij Docker Compose of de schakelaar `DISABLE_TELEMETRY_FOR_*` van elke service `false` is. Start OneUptime daarna opnieuw. Bij het opstarten logt het een waarschuwing wanneer het een header niet kan lezen, of wanneer het niets verstuurt, en zegt het waarom.
:::

:::details Deze OneUptime bewaken staat aan, en er komt niets aan
De pagina ervan in het Admin Dashboard zegt waarom, wanneer ze dat kan nagaan: de omgeving noemt een eigen endpoint, waar de services in plaats daarvan naartoe sturen; `DISABLE_TELEMETRY_INGESTION` is `true`, dus deze server neemt geen telemetrie aan; of de ingestiesleutel van het project is verwijderd, uitgeschakeld of verlopen, en de schakelaar uit- en weer aanzetten maakt een nieuwe. Een globale sonde begint met versturen de volgende keer dat ze zich bij OneUptime meldt, binnen een minuut.
:::

:::details De metrics-poort antwoordt niet
OneUptime logt bij het opstarten één regel die zegt waarom: de instelling is geen poort, een ander proces houdt de poort bezet, of de eigen telemetrie van de service staat uit. Bij Docker Compose wordt de poort niet gepubliceerd: scrape hem vanaf het Docker-netwerk van OneUptime, en die van een sonde op `127.0.0.1` van haar server.
:::

:::details Er is geen ServiceMonitor of PrometheusRule gemaakt
Het cluster heeft geen CRD's van de Prometheus Operator, en de notities die `helm install` toonde, zeggen dat. Installeer de Prometheus Operator, die kube-prometheus-stack installeert, en voer daarna `helm upgrade` opnieuw uit.
:::

:::details Prometheus scrapet de ServiceMonitor niet
Uw Prometheus kiest ServiceMonitors en regels op hun labels. Zet het label ervan in `metrics.serviceMonitor.labels` en `metrics.prometheusRule.labels`, zoals `release: kube-prometheus-stack`.
:::

:::details Een telling groeit alleen maar in een OneUptime-project
De metrics komen binnen als lopende totalen. Stel de temporaliteit van de metrics in op `delta`, zoals in [Een OneUptime-project](#een-oneuptime-project).
:::

## Volgende stappen

:::cards
- [Metrics voor de bezorging van meldingen](/docs/self-hosted/notification-delivery-metrics): Wat de metrics van meldingen tellen, en SLO's om erop in te stellen.
- [PromQL](/docs/telemetry/promql): Breng elk van deze metrics in een project in beeld en bevraag ze.
- [Metrics-monitor](/docs/monitor/metrics-monitor): Waarschuw op elk ervan.
- [Architectuur](/docs/self-hosted/architecture): De services waar ze vandaan komen.
:::
