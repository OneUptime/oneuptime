# Overvåg OneUptime

OneUptime registrerer, hvordan det går, mens den kører: de anmodninger, den besvarer, de job, den sætter i kø og kører, dens databaser, dens event loop, den telemetri, den tager imod, og de notifikationer, den sender, med traces og logs af det samme arbejde. Send dem til et OneUptime-projekt, en OpenTelemetry Collector, Datadog eller Prometheus og Grafana, så ser du en langsom kø eller et job, der fejler, før de mennesker, der er afhængige af OneUptime, gør det.

:::cards
- [Send den til denne OneUptime](#send-den-til-denne-oneuptime): Én kontakt i Admin-dashboardet, med et projekt, et dashboard og advarsler.
- [Slå den til](#slå-den-til): Eksportørens indstillinger og hver Docker Compose-tjenestes kontakt.
- [Hvor den skal sendes hen](#hvor-den-skal-sendes-hen): Et OneUptime-projekt, en collector, Datadog, Prometheus.
- [Advarsler at starte med](#advarsler-at-starte-med): Syv advarsler, hver med sin forespørgsel.
- [Metrikkerne](#metrikkerne): Hver metrik med dens enhed og attributter.
:::

## Sådan virker det

```mermaid title="To veje ud"
flowchart TB
    oneuptime["OneUptimes tjenester:<br/>app, worker, sonder, runner"]
    otlp["OTLP over HTTP:<br/>traces, metrikker, logs"]
    scrape["/metrics på en port<br/>i hver tjeneste"]
    backend["Et OneUptime-projekt,<br/>en collector, Datadog,<br/>Prometheus"]
    prometheus["Prometheus,<br/>derefter Grafana"]
    oneuptime -->|"sender"| otlp
    otlp --> backend
    oneuptime -->|"udstiller"| scrape
    prometheus -->|"scraper"| scrape
```

OneUptime sender sine traces, metrikker og logs over OTLP til det endpoint, du angiver, og kan også udstille de samme metrikker i Prometheus' format, så en Prometheus kan scrape dem. Brug den ene måde, eller begge: de læser de samme metrikker.

## Før du starter

- **Send den til en anden OneUptime, hvor du kan.** OneUptime Cloud, eller en anden installation, bliver ved med at give dig besked, mens denne er langsom eller nede. En installation, der overvåger sig selv, som [Send den til denne OneUptime](#send-den-til-denne-oneuptime) sætter op, holder op med at give nogen besked, når den stopper, og mens den er overbelastet, lægger dens egen telemetri sig oven i belastningen.
- **Hold logniveauet på INFO, når den sender til sig selv.** På DEBUG logger OneUptime, mens den tager imod telemetri, så de logs, den sender til sig selv, giver flere logs, og de giver flere igen. Admin-dashboardets kontakt holder de logs, den sender, på INFO og derover. Med dit eget endpoint, der er denne OneUptime, skal du lade `LOG_LEVEL` i `config.env`, eller `logLevel` i Helm-chartet, stå på `INFO` eller derover.
- **Overvåg den også udefra.** Dens egen telemetri stopper, når den selv gør. Lad den sende et heartbeat til OneUptime Cloud, med `SELF_HEARTBEAT_URL` i Docker Compose eller `selfMonitoring.heartbeatUrl` i Helm-chartet, så hører du det, når den stopper. Vejledningerne [Docker Compose](/docs/installation/docker-compose) og [Kubernetes og Helm](/docs/installation/kubernetes) fortæller hvordan i afsnittet om at overvåge OneUptime udefra.

## Send den til denne OneUptime

På en selvhostet OneUptime sender én kontakt dens telemetri til et projekt for sig, uden ændringer i `config.env` eller Helm-værdierne og uden genstart. En masteradministrator åbner **Admin-dashboard → Indstillinger → Server → Overvåg denne OneUptime**, som linjen **Overvåg OneUptime** nederst i **OneUptime-tilstand** også åbner, og slår **Send OneUptimes egen telemetri** til. Den opretter disse, eller finder dem, den oprettede før, igen:

- Et projekt, **OneUptime (this instance)**, som ejes af den masteradministrator, der slog den til.
- En Server-[indtagelsesnøgle](/docs/telemetry/ingestion-keys) i det, som OneUptimes tjenester sender med.
- Et dashboard, **OneUptime**: anmodninger og 5xx-svar pr. rute, de job, der venter i hver kø, databasens forbindelser, hvad indtagelsen tog imod og afviste, hver tjenestes event loop og hukommelse, og de notifikationer, der blev sendt og fejlede.
- En [metrik-monitor](/docs/monitor/metrics-monitor) for hver af [advarslerne nedenfor](#advarsler-at-starte-med) undtagen `OneUptimeMetricsDown`, som læser en serie, kun Prometheus registrerer. Hver åbner en advarsel.

Inden for et minut begynder hver OneUptime-serverproces at sende sine metrikker, traces og logs dertil, som tjenesten `api`, og hver global sonde gør det samme ved sin næste indtjekning, som `probe`. Siden viser hver tjeneste, efterhånden som den kommer, med hvornår der sidst blev hørt fra den. Et projekts sonder, Runneren og ingressen sender intet dertil.

Mens den er slået til:

- **Tjenesternes egne kontakter viger.** En `DISABLE_TELEMETRY_FOR_APP` eller `DISABLE_TELEMETRY_FOR_PROBE` på `true`, eller en `disableTelemetryCollection` på `true` i Helm-chartet, holder ikke længere telemetrien fra serveren og de globale sonder slået fra.
- **Dit eget endpoint går forud.** En tjeneste, hvis miljø nævner et, med `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` eller `openTelemetryExporter.endpoint`, sender dertil som før og ikke til dette projekt. Siden siger det.
- **Den forstærker ikke sig selv.** De logs, den sender, stopper ved INFO, uanset hvad `LOG_LEVEL` siger. De anmodninger, der bringer dens egen telemetri ind, bliver hverken sporet eller logget på DEBUG, og alt, hvad den sender, har ressourceattributten `oneuptime.self` sat til `true`.

Slå kontakten fra, så holder hver tjeneste op med at sende inden for et minut. Projektet, dets dashboard, dets monitorer og deres data bliver, og når du slår den til igen, sendes der til det samme projekt. Et dashboard eller en monitor, du har slettet, oprettes ikke igen. Et projekt, der er blevet slettet, oprettes igen med det hele, og en nøgle, der er blevet slettet, slået fra eller er udløbet, erstattes.

Projektet ligger på den OneUptime, det overvåger, så det bliver stille, når OneUptime stopper. Hold også et heartbeat kørende til en anden OneUptime, som [Før du starter](#før-du-starter) siger: siden viser, om det heartbeat bliver besvaret. OneUptime Cloud har ingen sådan kontakt, da dens eget team overvåger den.

## Slå den til

Peg OneUptime mod et endpoint, der tager imod OTLP over HTTP:

:::tabs
@tab Kubernetes
```yaml
openTelemetryExporter:
  endpoint: https://oneuptime.example.com/otlp
  headers: x-oneuptime-token=YOUR_INGESTION_KEY
```
Hver pod, der kører OneUptimes kode, sender den: `app`, `worker`, sonderne, `nginx`, den globale Runner og resten. En workload, hvis `disableTelemetryCollection` er `true`, sender intet; hver er `false` som standard.
@tab Docker Compose
```bash
OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT=https://oneuptime.example.com/otlp
OPENTELEMETRY_EXPORTER_OTLP_HEADERS=x-oneuptime-token=YOUR_INGESTION_KEY
DISABLE_TELEMETRY_FOR_APP=false
DISABLE_TELEMETRY_FOR_PROBE=false
DISABLE_TELEMETRY_FOR_RUNNER=false
DISABLE_TELEMETRY_FOR_INGRESS=false
```
Sæt dem i `config.env`, og kør derefter `npm start`. Hver tjeneste har sin egen kontakt, og hver er `true` i `config.example.env`, så en tjeneste sender intet, før dens kontakt er `false`.
:::

| Kontakt | De Docker Compose-tjenester, den dækker |
| --- | --- |
| `DISABLE_TELEMETRY_FOR_APP` | `app` og de `worker`, `critical-worker` og `telemetry-writer`, som `docker-compose.scale.yml` tilføjer |
| `DISABLE_TELEMETRY_FOR_PROBE` | `probe-1` og `probe-2` |
| `DISABLE_TELEMETRY_FOR_RUNNER` | `global-runner`, som kører runbooks og koderettelser |
| `DISABLE_TELEMETRY_FOR_INGRESS` | `ingress`, den nginx, der står foran OneUptime |

OneUptime tilføjer selv `/v1/traces`, `/v1/metrics` og `/v1/logs` til endpointet. Den sender intet uden en header: skriv hver som `name=value`, og adskil flere med `;`. For en collector, der ikke beder om nogen header, f.eks. en OpenTelemetry Collector, Datadog Agent eller Prometheus, skal du sætte headerne til `none`. Ved opstart logger OneUptime en advarsel, når den intet sender, og siger hvorfor.

### Indstillingerne

| Docker Compose (`config.env`) | Helm-chart | Hvad den gør |
| --- | --- | --- |
| `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | `openTelemetryExporter.endpoint` | Hvor traces, metrikker og logs skal sendes hen, over OTLP og HTTP |
| `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` | `openTelemetryExporter.headers` | De headere, de skal sendes med, eller `none` |
| — | `openTelemetryExporter.existingSecret.name` | Et Secret, du ejer, der indeholder headerne, så ingen pod-spec gør det |
| `OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY` | `openTelemetryExporter.metricsTemporality` | `delta` til et OneUptime-projekt; tom, løbende totaler, til Prometheus og de fleste andre backends |
| `OPENTELEMETRY_TRACES_SAMPLE_RATIO` | `openTelemetryExporter.tracesSampleRatio` | Den andel af anmodninger, job og planlagte kørsler, hvis traces sendes, fra `0` til `1` |
| `OPENTELEMETRY_PROMETHEUS_PORT` | `metrics.prometheus.port` | Prometheus-endpointets port: se [Prometheus og Grafana](#prometheus-og-grafana) |

## Hvor den skal sendes hen

### Et OneUptime-projekt

Send den til et projekt på OneUptime Cloud, med `https://oneuptime.com/otlp` som endpoint, eller på en anden installation, du selv har. Opret en Server-[indtagelsesnøgle](/docs/telemetry/ingestion-keys) i det projekt, og send den som `x-oneuptime-token=YOUR_INGESTION_KEY`. For et projekt på denne OneUptime opretter Admin-dashboardets kontakt projektet og dets nøgle for dig: se [Send den til denne OneUptime](#send-den-til-denne-oneuptime).

Sæt metrikkernes temporalitet til `delta`: projektets diagrammer lægger punkterne i hvert trin sammen, så de læser kun antal og percentiler for et tidsrum præcist ud fra deltaer. Tjenesterne vises under **Telemetri**, hver under sit eget navn. Vis en hvilken som helst metrik i et diagram i [Metrikudforskeren](/docs/telemetry/metrics-explorer), eller forespørg den med [PromQL](/docs/telemetry/promql), hvor navnene i [advarslerne nedenfor](#advarsler-at-starte-med) virker, som de er. For at få besked skal du oprette en [metrik-monitor](/docs/monitor/metrics-monitor), der overvåger et PromQL-udtryk.

### En OpenTelemetry Collector

En collector tager imod OTLP over HTTP på port 4318 og sender det videre til enhver backend, dens exportere når:

```yaml title="otel-collector.yaml"
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
```

Sæt OneUptimes endpoint til collectoren, f.eks. `http://otel-collector:4318`, og dens headere til `none`.

### Datadog

Datadog Agent tager imod OTLP, når dens receiver er slået til. Start agenten med `DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318`, og med `DD_LOGS_ENABLED=true` og `DD_OTLP_CONFIG_LOGS_ENABLED=true` for logs. Sæt derefter OneUptimes endpoint til agenten, f.eks. `http://datadog-agent:4318`, og dens headere til `none`.

### Prometheus og Grafana

Prometheus læser OneUptimes metrikker på en af to måder:

- **Den scraper dem.** Hver OneUptime-tjeneste udstiller sine metrikker i Prometheus' format på `/metrics`, på den port, `OPENTELEMETRY_PROMETHEUS_PORT` nævner (`metrics.prometheus` i Helm-chartet). Chartet kan tilføje en ServiceMonitor, advarslerne nedenfor og et Grafana-dashboard. Det kræver intet OTLP-endpoint.
- **OneUptime sender dem.** Start Prometheus 3 med `--web.enable-otlp-receiver`, og sæt OneUptimes endpoint til `http://prometheus:9090/api/v1/otlp`, dens headere til `none` og metrikkernes temporalitet til tom. Prometheus tilføjer så hver metriks enhed til dens navn, `http_server_request_duration_milliseconds_bucket` for `http.server.request.duration`, og en måler i `1` ender på `_ratio`. Dens `job`-label er tjenestens navn. Advarslerne og dashboardet nedenfor læser de scrapede navne: tilføj enheden til hvert navn for at læse dem på denne måde.

De scrapede navne er metrikkernes navne med `_` for hvert `.`. En tæller ender på `_total`, et histogram er `_bucket`, `_sum` og `_count`, og enheden er ikke med i navnet: `worker.job.count` er `worker_job_count_total`, og `http.server.request.duration` er `http_server_request_duration_bucket`. Hver metriks attributter er dens labels, også med `_` for `.`. `target_info` indeholder tjenestens egne attributter, f.eks. `service_name`. Tællere og histogrammer er løbende totaler, uanset hvad metrikkernes temporalitet siger. Hver metrik beholder højst 5.000 serier i hver tjeneste, ligesom OTLP-eksporten gør.

Porten er aldrig offentlig. Helm-chartet udstiller den gennem en ClusterIP-Service for hver workload, `<release>-<workload>-metrics`, som ingen ingress, Gateway-rute eller LoadBalancer udstiller. Docker Compose publicerer ingen port til den.

#### På Kubernetes

Med kube-prometheus-stack, hvis Prometheus og Grafana finder det, der er mærket med dens releases navn:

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

- `serviceMonitor` tilføjer en ServiceMonitor, `<release>-metrics`, der scraper pods for `app`, `worker`, `critical-worker`, `telemetry-writer`, `ingest` og sonderne, hver workload, der er slået til og sender telemetri. Den slår også metrikporten til.
- `prometheusRule` tilføjer [advarslerne nedenfor](#advarsler-at-starte-med) som en PrometheusRule, `<release>-metrics`.
- `grafanaDashboard` tilføjer et ConfigMap, `<release>-grafana-dashboard`, mærket `grafana_dashboard: "1"`, som Grafanas sidecar indlæser. `metrics.grafanaDashboard.namespace` lægger det i Grafanas namespace i stedet for releasens.

Hver er slået fra som standard. ServiceMonitor og PrometheusRule oprettes kun, hvor klyngen har Prometheus Operators CRD'er; andre steder lykkes `helm install` stadig, og dens noter siger, hvad der blev udeladt. Med din egen scrape-konfiguration i stedet skal du kun sætte `metrics.prometheus.enabled: true` og scrape porten `metrics` på Services `<release>-<workload>-metrics`.

#### På Docker Compose

Vælg porten, og slå derefter appens telemetri til, i `config.env`:

```bash
OPENTELEMETRY_PROMETHEUS_PORT=9464
DISABLE_TELEMETRY_FOR_APP=false
```

Kør `npm start`. Porten er ikke publiceret: kør Prometheus på OneUptimes Docker-netværk, og scrape tjenesten ved dens navn. `worker`, `critical-worker` og `telemetry-writer` fra `docker-compose.scale.yml` udstiller deres på den samme port.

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

Sonderne deler serverens eget netværk, så hver leverer sine metrikker på `127.0.0.1` alene, på en port for sig: sæt `GLOBAL_PROBE_1_PROMETHEUS_PORT` og, for en sonde mere, `GLOBAL_PROBE_2_PROMETHEUS_PORT`, og sæt `DISABLE_TELEMETRY_FOR_PROBE=false` for at slå deres telemetri til. En Prometheus på samme server scraper `127.0.0.1` på de porte.

#### Grafana-dashboardet

Chartets dashboard, `HelmChart/Public/oneuptime/files/grafana-dashboard.json` i OneUptimes repository, kan importeres i enhver Grafana: åbn **Dashboards**, klik på **New** og derefter **Import**, og indsæt det. Det beder om den Prometheus-datakilde, der scraper OneUptime, og har en række for anmodninger, job og køer, processer, databasen, telemetriindtagelse og notifikationer. Dets paneler tager udgangspunkt i disse forespørgsler:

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

## Advarsler at starte med

Syv advarsler, som de fleste installationer vil have, med de tærskler, Helm-chartets PrometheusRule bruger. Hver forespørgsel læser de scrapede navne. Chartet sætter `namespace="oneuptime", job=~"oneuptime-.+-metrics"` i hver selector, for en release ved navn `oneuptime` i namespacet `oneuptime`, så de kun læser den releases pods. Med din egen Prometheus skal du i stedet sætte selectoren for dine OneUptime-scrape-job, f.eks. `job=~"oneuptime-.+"`.

I et OneUptime-projekt skal du oprette en [metrik-monitor](/docs/monitor/metrics-monitor), der overvåger udtrykket, uden selectoren og med dens sammenligning flyttet til **Hvornår der advares**.

### OneUptimeCriticalJobFailing

Et job i køen `WorkerCritical` fejlede eller fik timeout 3 gange eller mere på 15 minutter. Den kø kører vagttilkald, eskaleringer og tjek af heartbeats, onlinestatus og SLA'er, så tilkald og hændelser går måske ikke ud. Den udløses efter 5 minutter, som kritisk.

```text title="PromQL"
sum by (namespace, messaging_operation_name) (
  increase(worker_job_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", messaging_destination_name="WorkerCritical", outcome=~"failure|timeout"}[15m])
) >= 3
```

Jobbets fejl står i workerens logs under jobbets navn, eller i de kritiske workers' logs, hvor de tager køen.

### OneUptimeCronFailing

Et planlagt job fejlede 3 gange eller mere på 15 minutter. I en sonde henter disse job de monitorer, den tjekker, og melder, at den er i live. Den udløses efter 5 minutter.

```text title="PromQL"
sum by (namespace, job, cron_job) (
  increase(oneuptime_cron_run_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", outcome="error"}[15m])
) >= 3
```

Jobbets fejl står i logs for den tjeneste, der kører det.

### OneUptimeQueueBacklogGrowing

Mere end 1.000 job venter i en kø, og flere end for 30 minutter siden: workerne tager dem langsommere, end de kommer. Den udløses efter 15 minutter.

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

Tilføj workers, eller find det langsomme job i workerens traces: `worker.job.duration` og `worker.job.wait.duration` viser, hvilken kø det ligger i.

### OneUptimeEventLoopLagHigh

En proces' event loop var mere end 500 ms forsinket (p99) i 10 minutter: hver anmodning, hvert job og hver timer i den proces venter lige så længe. En CPU-grænse, der drosler poden, eller én lang opgave, der aldrig giver slip, gør dette.

```text title="PromQL"
max by (namespace, job, pod) (
  process_runtime_nodejs_eventloop_lag{namespace="oneuptime", job=~"oneuptime-.+-metrics", quantile="p99"}
) > 500
```

Hver måling af forsinkelsen dækker tiden siden den forrige. Med både OTLP-eksporten og Prometheus-endpointet slået til skiftes de, så hver ser en del af tiden, og en kort spids viser sig måske kun i den ene af dem.

### OneUptimeDatabaseConnectionsWaiting

Forespørgsler i en proces ventede på en PostgreSQL-forbindelse i 10 minutter: dens pool er fuld.

```text title="PromQL"
max by (namespace, job, pod, db_pool_role) (
  db_client_connection_count{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="pending"}
) > 0
```

Se efter langsomme forespørgsler i `db.client.operation.duration` og i traces, eller giv poolen flere forbindelser, inden for hvad PostgreSQL tillader.

### OneUptimeServerErrors

Mere end 5 % af de anmodninger, en tjeneste besvarede på 5 minutter, var 5xx-fejl, mens den besvarede mere end én anmodning hvert 10. sekund, i 10 minutter.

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

Fejlenes årsager står i tjenestens logs og traces. `http.route` fortæller, hvilken rute der svarer med dem.

### OneUptimeMetricsDown

Prometheus kunne ikke scrape en OneUptime-pod i 5 minutter: den er nede, genstarter eller udstiller ikke sine metrikker, og de andre advarsler kan ikke se den imens.

```text title="PromQL"
up{namespace="oneuptime", job=~"oneuptime-.+-metrics"} == 0
```

Den læser `up`, som Prometheus registrerer for hver scrape, så et OneUptime-projekt har ingen sådan serie. Der skal du lade en monitor advare, når metrikkerne holder op med at komme, og overvåge OneUptime udefra med et heartbeat.

## Metrikkerne

Hver metrik, OneUptime registrerer om sig selv, efter hvad den måler. Navnene er OpenTelemetrys; scrapet er et `.` et `_`, som i [Prometheus og Grafana](#prometheus-og-grafana). En tæller vokser kun: læs dens rate. Et histogram tæller værdier i buckets: læs dets percentiler. En måler, og en op-ned-tæller, er en værdi, som den er nu; i Prometheus' format er en op-ned-tæller en måler.

Hver attribut har en af nogle få værdier, f.eks. en køs navn eller en rutes mønster, aldrig en person eller en post. Undtagelserne er `oneuptime.telemetry.ingest.dropped.count`, som nævner projektet og drop-filteret, og notifikationsmetrikkerne, som nævner en brugerdefineret kanal. Hver metrik har også tjenestens egne attributter: `service.name` og på Kubernetes dens pod, namespace og node.

En metrik dukker op, så snart OneUptime registrerer den første gang: en sondes kun i sonderne, og et jobs, så snart et job kører.

This release records the tables of HTTP requests; background jobs and queues; scheduled jobs; Valkey, caches and locks; health checks, logs and faults; telemetry ingestion; probes; notifications and on-call; live updates; workflows, runbooks, the runner and AI; and sign-ins, limits, billing and integrations, but for what the note above each leaves out. It does not record the other tables yet, so their metrics, and the panels and alerts that read them, stay empty: databases. The Node.js processes table is the Node.js server's: a Rust server has no event loop or JavaScript heap to measure, so `OneUptimeEventLoopLagHigh` never fires.

### HTTP-anmodninger

Hver anmodning, en OneUptime-server besvarer, og hver anmodning, den sender til en anden server. `http.route` er rutens mønster, f.eks. `/api/monitor/:id`, eller `unmatched` for en anmodning, ingen rute tog: aldrig selve adressen. This release records the requests a server answers, and not yet those it makes to other servers: `http.client.request.count` and `http.client.request.duration`.

| Metrik | Type | Enhed | Attributter | Hvad den måler |
| --- | --- | --- | --- | --- |
| `http.server.request.count` | Tæller | `1` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Besvarede anmodninger |
| `http.server.request.duration` | Histogram | `ms` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Hvor lang tid det tog at besvare hver anmodning |
| `http.server.active_requests` | Op-ned-tæller | `1` | `http.request.method` | Anmodninger, der besvares nu |
| `http.server.request.body.size` | Histogram | `By` | `http.request.method`, `http.route` | Størrelsen af hver anmodnings body |
| `http.server.response.body.size` | Histogram | `By` | `http.request.method`, `http.route`, `status_class` | Størrelsen af hvert svars body |
| `http.client.request.count` | Tæller | `1` | `http.request.method`, `http.response.status_code`, `http.response.status_class`, `http.client.target`, `http.client.library` | Anmodninger, OneUptime sendte til andre servere: `http.client.target` er `internal` for dens egne tjenester, `external` for resten |
| `http.client.request.duration` | Histogram | `ms` | `http.request.method`, `http.response.status_class`, `http.client.target`, `http.client.library` | Hvor lang tid hver af de anmodninger tog |

### Baggrundsjob og køer

De job, OneUptime sætter i kø i PostgreSQL og kører i baggrunden: telemetriindtagelse, notifikationer, vagttilkald, monitorers resultater og resten. `messaging.destination.name` er køen, og `messaging.operation.name` jobbet.

| Metrik | Type | Enhed | Attributter | Hvad den måler |
| --- | --- | --- | --- | --- |
| `worker.job.count` | Tæller | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Kørte job, efter `outcome`: `success`, `failure`, `timeout`, eller `delayed` for et job, der er lagt tilbage i sin kø for at køre senere |
| `worker.job.duration` | Histogram | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Hvor længe hvert job kørte |
| `worker.job.active` | Op-ned-tæller | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Job, der kører nu |
| `worker.job.wait.duration` | Histogram | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Hvor længe hvert job ventede i sin kø, før en worker startede det |
| `worker.job.retry.count` | Tæller | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Job, der blev startet igen efter et mislykket forsøg |
| `worker.job.stalled.count` | Tæller | `1` | `messaging.system`, `messaging.destination.name` | Job, hvis worker holdt op med at forny deres lås, før de var færdige |
| `worker.error.count` | Tæller | `1` | `messaging.system`, `messaging.destination.name` | Fejl i selve en køs worker, f.eks. en tabt forbindelse til PostgreSQL |
| `queue.enqueue.count` | Tæller | `1` | `messaging.system`, `messaging.destination.name`, `outcome` | Job, der blev lagt i en kø, efter `outcome`: `enqueued`, `deduplicated`, eller `error` for et, der ikke kunne lægges i kø, f.eks. et, der blev afvist, mens køens Valkey er væk |
| `queue.size` | Måler | `1` | `messaging.system`, `messaging.destination.name`, `state` | Job i hver kø nu, efter `state`: `waiting`, `active`, `delayed`, `failed` og resten |

### Planlagte job

De job, OneUptime kører efter en tidsplan, f.eks. sondernes hentning af deres monitorer eller oprydningen i gamle data. `cron.job` er jobbets navn.

| Metrik | Type | Enhed | Attributter | Hvad den måler |
| --- | --- | --- | --- | --- |
| `oneuptime.cron.run.count` | Tæller | `1` | `cron.job`, `cron.runner`, `outcome` | Kørsler, efter `outcome`: `success`, `error` eller `skipped` |
| `oneuptime.cron.run.duration` | Histogram | `ms` | `cron.job`, `cron.runner`, `outcome` | Hvor lang tid hver kørsel tog |
| `oneuptime.cron.skipped.count` | Tæller | `1` | `cron.job`, `reason` | Oversprungne kørsler, f.eks. når den forrige kørsel stadig holdt jobbets lås |

### Databaser

OneUptimes egen PostgreSQL, ClickHouse og Valkey. `db.system.name` nævner databasen, og `db.pool.role` PostgreSQL-poolen: `primary` eller `replica`.

| Metrik | Type | Enhed | Attributter | Hvad den måler |
| --- | --- | --- | --- | --- |
| `db.client.operation.count` | Tæller | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Kørte forespørgsler og kommandoer |
| `db.client.operation.duration` | Histogram | `ms` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Hvor lang tid hver tog |
| `db.client.error.count` | Tæller | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `error.type` | Forespørgsler og pool-operationer, der fejlede, efter `error.type` |
| `db.client.slow_query.count` | Tæller | `1` | `db.system.name`, `cause` | Forespørgsler, der var langsommere end tærsklen for langsomme forespørgsler, efter `cause`: `database` eller processens egen `event_loop` |
| `db.client.lock_contention.count` | Tæller | `1` | `db.system.name`, `db.response.status_code` | PostgreSQL-låsetimeouts (55P03) og deadlocks (40P01) |
| `db.client.timeout.count` | Tæller | `1` | `db.system.name`, `reason` | Forespørgsler, og ventetider på en forbindelse, der fik timeout |
| `db.client.connection.count` | Måler | `1` | `db.system.name`, `db.pool.role`, `state` | Hver pools PostgreSQL-forbindelser, efter `state`: `used`, `idle`, eller `pending` for en forespørgsel, der venter på en |
| `oneuptime.db.read_replica.read.count` | Tæller | `1` | `db.system.name`, `outcome` | Læsninger, som læsekopien betjente, eller som blev på den primære, efter `outcome` |
| `oneuptime.db.queue_job_connections.running` | Måler | `1` | — | PostgreSQL-forbindelser, som baggrundsjob holder nu, inden for deres andel af poolen |
| `oneuptime.db.queue_job_connections.waiting` | Måler | `1` | — | Baggrundsjob, der nu venter på en PostgreSQL-forbindelse fra deres andel |

### Valkey, cacher og låse

This release records the reconnections to Valkey and whether it is connected, the lookups of the cache every server shares, and the locks and permits, and not yet the in-memory caches' lookups and `oneuptime.cache.eviction.count`. `oneuptime.cache.rule_set.generation.count` stays empty: a Rust server keeps no project's rules between the incidents and alerts it creates, reading them each time, so no generation of them starts.

| Metrik | Type | Enhed | Attributter | Hvad den måler |
| --- | --- | --- | --- | --- |
| `oneuptime.redis.reconnect.count` | Tæller | `1` | `redis.client` | Genforbindelser til Valkey, efter `redis.client`: `primary`, `bullmq` for køerne, `bullmq-fail-fast` for job, der tilføjes uden for et køjob, og som afvises, mens kø-Valkey er væk, eller `job-data` for de data, køjob læser fra en separat kø-Valkey |
| `oneuptime.redis.connected` | Måler | `1` | `redis.client` | `1`, mens klienten er forbundet til Valkey, `0`, mens den ikke er |
| `oneuptime.cache.request.count` | Tæller | `1` | `cache.tier`, `outcome` | Opslag i cachen, efter `cache.tier` og `outcome`: `hit`, `miss` eller `error` |
| `oneuptime.cache.eviction.count` | Tæller | `1` | `cache.tier`, `reason` | Poster, som en cache i hukommelsen smed ud eller afviste, efter `reason` |
| `oneuptime.cache.rule_set.generation.count` | Tæller | `1` | `scope`, `cause` | Gange, projekternes gemte regler ændrede sig, så hver proces læste dem igen |
| `oneuptime.semaphore.acquire.count` | Tæller | `1` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Forsøg på at tage en lås eller en tilladelse, der deles gennem Valkey, efter `outcome` |
| `oneuptime.semaphore.acquire.duration` | Histogram | `ms` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Hvor lang tid hvert forsøg tog |
| `oneuptime.semaphore.lock_lost.count` | Tæller | `1` | `semaphore.kind`, `semaphore.namespace` | Låse og tilladelser, der gik tabt, før de blev frigivet |

### Node.js-processer

Hver OneUptime-proces registrerer disse. I Prometheus-formatet har `process.runtime.nodejs.eventloop.lag` en `quantile`-label i stedet for en egen attribut: `mean`, `p99` eller `max`.

| Metrik | Type | Enhed | Attributter | Hvad den måler |
| --- | --- | --- | --- | --- |
| `process.runtime.nodejs.eventloop.lag` | Måler | `ms` | `quantile` | Hvor sent event loopet kørte det, der skulle køres, siden den seneste måling: det første tal at læse, når OneUptime er langsom |
| `process.runtime.nodejs.eventloop.utilization` | Måler | `1` | — | Den andel af tiden, event loopet var optaget siden den seneste måling, fra 0 til 1 |
| `process.runtime.nodejs.cpu.utilization` | Måler | `1` | — | Den andel af én CPU-kerne, processen brugte siden den seneste måling; over 1 på flere kerner |
| `process.runtime.nodejs.memory.heap.used` | Måler | `By` | — | JavaScript-heap i brug |
| `process.runtime.nodejs.memory.heap.total` | Måler | `By` | — | Allokeret JavaScript-heap |
| `process.runtime.nodejs.memory.heap.limit` | Måler | `By` | — | Den største heap, processen må bruge |
| `process.runtime.nodejs.memory.heap.utilization` | Måler | `1` | — | Heap i brug, som en andel af den grænse, fra 0 til 1 |
| `process.runtime.nodejs.memory.rss` | Måler | `By` | — | Al den hukommelse, processen holder |
| `process.runtime.nodejs.memory.external` | Måler | `By` | — | Hukommelse til objekter uden for heapen, som JavaScript-objekter holder |
| `process.runtime.nodejs.memory.array_buffers` | Måler | `By` | — | Hukommelse til buffere, Node.js' egne medregnet |
| `process.runtime.nodejs.gc.duration` | Histogram | `ms` | `gc.type` | Hvor længe hver garbage collection satte processen på pause, efter `gc.type` |
| `process.runtime.nodejs.active_resources` | Måler | `1` | — | Handles og anmodninger, der holder processen kørende: sockets, timere, filer |
| `process.runtime.nodejs.uptime` | Måler | `s` | — | Hvor længe processen har kørt |

### Sundhedstjek, logs og fejl

This release records the answers to the status checks and the lines OneUptime logs, and not yet the errors it met: `oneuptime.fault.count`. It sends no log lines over OTLP yet, so it records none of `otel.sdk.processor.log.processed`, `otel.sdk.processor.log.queue.size` and `otel.sdk.processor.log.queue.capacity`.

| Metrik | Type | Enhed | Attributter | Hvad den måler |
| --- | --- | --- | --- | --- |
| `status.check.success` | Tæller | `1` | — | Svar på `/status` |
| `status.ready.success` | Tæller | `1` | — | Svar på `/status/ready`, der sagde klar |
| `status.ready.failed` | Tæller | `1` | — | Svar på `/status/ready`, der sagde ikke klar |
| `status.live.success` | Tæller | `1` | — | Svar på `/status/live`, der sagde i live |
| `status.live.failed` | Tæller | `1` | — | Svar på `/status/live`, der sagde ikke i live |
| `status.dependency.check.count` | Tæller | `1` | `dependency`, `outcome` | Svar på `/status/database`, `/status/analytics-database` og `/status/global-cache`, efter `dependency` og `outcome` |
| `oneuptime.log.count` | Tæller | `1` | `severity` | Linjer, OneUptime loggede, efter `severity` |
| `oneuptime.fault.count` | Tæller | `1` | `error.class`, `error.type` | Fejl, OneUptime stødte på, efter `error.class` og `error.type`, også dem, der holdes uden for dens Problemer-liste |
| `otel.sdk.processor.log.processed` | Tæller | `1` | `error.type` | Loglinjer, der blev sendt over OTLP; `error.type` siger `queue_full` eller `export_failed` for dem, der gik tabt |
| `otel.sdk.processor.log.queue.size` | Måler | `1` | — | Loglinjer, der venter på at blive sendt |
| `otel.sdk.processor.log.queue.capacity` | Måler | `1` | — | Det største antal linjer, den kø rummer, før den smider nye væk |

### Telemetriindtagelse

De logs, metrikker, traces og resten, som OneUptime tager imod for sine projekter. `telemetry.signal` er typen, f.eks. `logs` eller `traces`, og `telemetry.surface`, hvordan det kom: OTLP, et kompatibelt endpoint, en upload. This release records the requests each route and protocol takes in, the MQTT clients connected, the records kept and dropped, the rows written to ClickHouse, the batches the write-ahead log hands on and what it holds, and the telemetry writer's work; decoded sizes are those of OTLP's own payloads, over HTTP and gRPC. Of the requests and batches refused, it counts those refused for their key, a budget or the telemetry queue, those over OTLP's size, the publishes MQTT drops, those answered while ingestion is switched off and the batches ClickHouse refuses once they were taken in. The rows waiting to be written are those still in memory: once in the write-ahead log on disk, they are counted in the bytes waiting until ClickHouse has them. A Rust server decodes each payload while it answers its request and keeps none waiting in a queue, so it records none of `oneuptime.telemetry.body_store.operation.count`, `oneuptime.telemetry.body_store.operation.duration`, `oneuptime.telemetry.body_store.bytes`, `oneuptime.telemetry.decode_budget.wait.duration`, `oneuptime.telemetry.decode_budget.inflight_bytes` and `oneuptime.telemetry.decode_budget.waiting`. It refuses a write when its buffer is full rather than holding it, so it records no `oneuptime.telemetry.fanin.capacity_waiters`, and it keeps no address or user a scrub rule hid for Security Events, so it records neither `oneuptime.security.address_vault.write.count` nor `oneuptime.security.user_vault.write.count`.

| Metrik | Type | Enhed | Attributter | Hvad den måler |
| --- | --- | --- | --- | --- |
| `telemetry.ingest.request.count` | Tæller | `1` | `telemetry.signal`, `telemetry.surface`, `outcome`, `drop.reason` | Indtagelsesanmodninger, efter `outcome`: `accepted`, `rejected` eller `error` |
| `telemetry.ingest.request.duration` | Histogram | `ms` | `telemetry.signal`, `telemetry.surface`, `outcome` | Hvor lang tid det tog at besvare hver anmodning |
| `telemetry.ingest.request.payload.size` | Histogram | `By` | `telemetry.signal`, `telemetry.surface` | Størrelsen af hver anmodnings body, som den kom, før den bliver dekomprimeret |
| `telemetry.ingest.bytes` | Tæller | `By` | `telemetry.signal`, `telemetry.surface` | Modtagne bytes, før de bliver dekomprimeret |
| `telemetry.ingest.decoded.bytes` | Tæller | `By` | `telemetry.signal` | Læste bytes, når de er dekomprimeret og afkodet |
| `telemetry.ingest.decoded.size` | Histogram | `By` | `telemetry.signal` | Størrelsen af hver payload, når den er dekomprimeret og afkodet |
| `telemetry.ingest.records` | Tæller | `1` | `telemetry.signal` | Modtagne poster: loglinjer, spans, metrikpunkter og resten |
| `telemetry.ingest.persisted.rows` | Tæller | `1` | `db.collection.name` | Rækker skrevet til ClickHouse, efter `db.collection.name`, tabellen |
| `telemetry.ingest.persisted.bytes` | Tæller | `By` | `db.collection.name` | Bytes skrevet til ClickHouse |
| `telemetry.ingest.rejected.count` | Tæller | `1` | `telemetry.signal`, `telemetry.surface`, `reason` | Anmodninger og batches, der blev afvist, kasseret ved overbelastning eller droppet, før de blev gemt, efter `reason` |
| `oneuptime.telemetry.ingest.dropped.count` | Tæller | `1` | `telemetry.signal`, `oneuptime.drop_filter.action`, `oneuptime.project.id`, `oneuptime.drop_filter.id` | Poster, som et projekts drop-filtre kasserede, efter projekt og filter: én serie for hvert filter, der dropper |
| `oneuptime.telemetry.mqtt.active_connections` | Op-ned-tæller | `1` | — | MQTT-klienter, der er forbundet nu |
| `oneuptime.telemetry.fanin.flush.count` | Tæller | `1` | `db.collection.name`, `outcome` | Batches skrevet til ClickHouse eller givet videre til den telemetry writer, efter `outcome` |
| `oneuptime.telemetry.fanin.flush.duration` | Histogram | `ms` | `db.collection.name`, `outcome` | Hvor lang tid det tog at skrive hver batch |
| `oneuptime.telemetry.fanin.batch.rows` | Histogram | `1` | `db.collection.name` | Rækker i hver batch |
| `oneuptime.telemetry.fanin.batch.bytes` | Histogram | `By` | `db.collection.name` | Størrelsen af hver batch |
| `oneuptime.telemetry.fanin.retry.count` | Tæller | `1` | `db.collection.name`, `oneuptime.fanin.held` | Batches, der blev skrevet igen efter en fejl, der går over |
| `oneuptime.telemetry.fanin.too_many_partitions.rows` | Tæller | `1` | `db.collection.name` | Rækker, ClickHouse afviste, fordi de faldt i for mange partitioner, og som blev skrevet igen én ad gangen |
| `oneuptime.telemetry.fanin.buffered_rows` | Måler | `1` | `db.collection.name` | Rækker, der venter nu på at blive skrevet |
| `oneuptime.telemetry.fanin.pending_bytes` | Måler | `By` | — | Bytes, der venter nu eller er ved at blive skrevet |
| `oneuptime.telemetry.fanin.active_inserts` | Måler | `1` | — | Batches, der skrives nu |
| `oneuptime.telemetry.fanin.capacity_waiters` | Måler | `1` | — | Skrivninger, der venter nu på plads i bufferen |
| `oneuptime.telemetry.writer.request.count` | Tæller | `1` | `db.collection.name`, `outcome` | Batches, den telemetry writer tog imod, efter `outcome` |
| `oneuptime.telemetry.writer.request.duration` | Histogram | `ms` | `db.collection.name`, `outcome` | Hvor lang tid den tog med hver |
| `oneuptime.telemetry.writer.shed.count` | Tæller | `1` | — | Batches, den telemetry writer afviste med 429, fordi den var fuld |
| `oneuptime.telemetry.writer.forward.bytes` | Tæller | `By` | `db.collection.name`, `encoding` | Bytes, de andre pods sendte til den telemetry writer, efter `encoding`: `raw` eller `gzip` |
| `oneuptime.telemetry.writer.forward.splits.count` | Tæller | `1` | `db.collection.name` | Batches, der var for store til den telemetry writer, delt i to |
| `oneuptime.telemetry.writer.inflight` | Måler | `1` | — | Batches, den telemetry writer skriver nu |
| `oneuptime.telemetry.writer.inflight_bytes` | Måler | `By` | — | Bytes, den skriver nu |
| `oneuptime.telemetry.body_store.operation.count` | Tæller | `1` | `operation`, `outcome` | Payloads, der gemmes, læses og slettes, mens de venter i en kø, efter `operation` og `outcome` |
| `oneuptime.telemetry.body_store.operation.duration` | Histogram | `ms` | `operation` | Hvor lang tid hver tog |
| `oneuptime.telemetry.body_store.bytes` | Tæller | `By` | `operation` | Gemte og læste bytes, efter `operation` |
| `oneuptime.telemetry.decode_budget.wait.duration` | Histogram | `ms` | — | Hvor længe et job ventede på hukommelse til at afkode sin payload |
| `oneuptime.telemetry.decode_budget.inflight_bytes` | Måler | `By` | — | Hukommelse, som payloads, der afkodes, holder nu |
| `oneuptime.telemetry.decode_budget.waiting` | Måler | `1` | — | Job, der venter nu på den hukommelse |
| `oneuptime.security.address_vault.write.count` | Tæller | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.address_vault.outcome` | Adresser, en scrub-regel skjulte, som blev gemt til Sikkerhedshændelser, efter udfald |
| `oneuptime.security.user_vault.write.count` | Tæller | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.user_vault.outcome` | Brugere, en scrub-regel skjulte, som blev gemt til Sikkerhedshændelser, efter udfald |

### Sonder

Sonderne registrerer disse, bortset fra metrikkerne `probe.scheduling.*`, `probe.dispatch.lag` og `probe.monitor_test.wait`, som de `app`-servere, der giver sonderne deres arbejde, registrerer.

| Metrik | Type | Enhed | Attributter | Hvad den måler |
| --- | --- | --- | --- | --- |
| `probe.monitor.check.count` | Tæller | `1` | `monitor.type`, `outcome` | Kørte monitortjek, efter `monitor.type` og `outcome` |
| `probe.monitor.check.duration` | Histogram | `ms` | `monitor.type`, `outcome` | Hvor lang tid hvert tjek tog |
| `probe.monitor.check.overlap.count` | Tæller | `1` | `monitor.type`, `outcome` | Monitorer, der blev givet ud igen, mens et tjek af dem stadig kørte, efter `outcome`: `deferred` eller `superseded` |
| `probe.network_device.poll.count` | Tæller | `1` | `poll_mode`, `outcome` | Polls af netværksenheder, efter `poll_mode` (`ping` eller `snmp`) og `outcome` |
| `probe.network_device.poll.duration` | Histogram | `ms` | `poll_mode`, `outcome` | Hvor lang tid hver poll tog |
| `probe.network_device.poll.slots.in_use` | Måler | `1` | — | Polls af netværksenheder, der kører nu |
| `probe.network_device.poll.slots.capacity` | Måler | `1` | — | Det største antal, der må køre på én gang (`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`) |
| `probe.network_device.poll.slots.waiting` | Måler | `1` | — | Polls, der venter nu på en plads |
| `probe.certificate_revocation.cache.lookup.count` | Tæller | `1` | `cache`, `result` | Opslag i cacherne for certifikattilbagekaldelse, efter `cache` (`ocsp` eller `crl`) og `result` |
| `probe.certificate_revocation.crl_cache.size` | Måler | `1` | — | Lister over tilbagekaldte certifikater, der gemmes nu |
| `probe.certificate_revocation.crl_cache.bytes` | Måler | `By` | — | Den hukommelse, de fylder, holdt under `PROBE_CRL_CACHE_MAX_MB` |
| `probe.ingest.batch.count` | Tæller | `1` | `outcome` | Batches af tjekresultater sendt til OneUptime, efter `outcome` |
| `probe.ingest.batch.duration` | Histogram | `ms` | `outcome` | Hvor lang tid det tog at sende hver batch |
| `probe.ingest.batch.size` | Histogram | `1` | `outcome` | Tjekresultater i hver batch |
| `probe.ingest.batch.bytes` | Tæller | `By` | `outcome` | Sendte bytes |
| `probe.ingest.dropped.count` | Tæller | `1` | `reason` | Tjekresultater, der blev afvist eller aldrig leveret, efter `reason` |
| `probe.ingest.queue.size` | Måler | `1` | — | Tjekresultater, der venter nu på at blive sendt |
| `probe.ingest.queue.bytes` | Måler | `By` | — | Bytes, der venter nu |
| `probe.network_device.ingest.batch.count` | Tæller | `1` | `outcome` | Batches af pollresultater sendt til OneUptime, efter `outcome` |
| `probe.network_device.ingest.batch.duration` | Histogram | `ms` | `outcome` | Hvor lang tid det tog at sende hver batch |
| `probe.network_device.ingest.batch.size` | Histogram | `1` | `outcome` | Pollresultater i hver batch |
| `probe.network_device.ingest.batch.bytes` | Tæller | `By` | `outcome` | Sendte bytes |
| `probe.network_device.ingest.dropped.count` | Tæller | `1` | `reason` | Pollresultater, der blev afvist eller aldrig leveret, efter `reason` |
| `probe.network_device.ingest.queue.size` | Måler | `1` | — | Pollresultater, der venter nu på at blive sendt |
| `probe.network_device.ingest.queue.bytes` | Måler | `By` | — | Bytes, der venter nu |
| `probe.synthetic.slots.running` | Måler | `1` | — | Tjek af syntetiske monitorer, der kører nu |
| `probe.synthetic.slots.waiting` | Måler | `1` | — | Tjek af syntetiske monitorer, der venter nu på en plads |
| `probe.synthetic.rejected.count` | Tæller | `1` | `reason` | Tjek af syntetiske monitorer, der blev afvist, fordi køen var fuld |
| `probe.traceroute.skipped.count` | Tæller | `1` | — | Traceroutes efter et mislykket tjek, der blev sprunget over, fordi for mange allerede kørte |
| `probe.scheduling.waiting` | Måler | `1` | `lane` | Anmodninger om arbejde fra sonder, der venter nu på en plads på denne `app`-server, efter `lane`: `work` eller `monitor-tests` |
| `probe.scheduling.running` | Måler | `1` | `lane` | Anmodninger om arbejde fra sonder, der kører nu på denne `app`-server |
| `probe.scheduling.slot_wait` | Histogram | `ms` | `lane` | Hvor længe hver anmodning fra en sonde ventede på en plads |
| `probe.scheduling.refused.count` | Tæller | `1` | `lane`, `reason` | Anmodninger fra sonder, der blev besvaret med optaget, efter `reason`: `queue-full` eller `waited-too-long` |
| `probe.scheduling.reconnect.count` | Tæller | `1` | `lane` | Svar, der bad en sonde om at forbinde igen, fordi anmodninger ventede på en plads på denne `app`-server, så dens næste anmodninger kan nå en med plads, efter `lane` |
| `probe.dispatch.lag` | Histogram | `ms` | — | Hvor sent hver monitor blev givet til sin sonde, efter det tidspunkt, den skulle: et helt interval eller mere er et tjek, der blev sprunget over |
| `probe.monitor_test.wait` | Histogram | `ms` | — | Hvor længe hver kørsel af Test monitor ventede på en sonde |

### Notifikationer og vagt

Hvad hver `notification.*`-metrik tæller, og værdierne af dens attributter, står på [Metrikker for notifikationslevering](/docs/self-hosted/notification-delivery-metrics).

This release records the incidents, alerts and episodes that call for notifications, the notifications handed to providers and how the providers said they ended, the on-call policies that could not start and the maintenance events that could not move on time, the on-call shift reminders and calendar feeds, and not yet how long after their trigger or the time they were due they went out: `notification.time_to_send` and `notification.send.lag`. `oneuptime.create_chain.unfinished_at_shutdown.count` stays empty: before a Rust server answers a create, it has run the record's rules, written its on-call policies' runs and queued the job that opens its channels, which runs even if that server stops, so nothing a create sets off is lost when a server stops. A post into a Slack, Microsoft Teams, Mattermost or Matrix channel is counted but not timed, and an on-call page sent to a custom channel does not say which channel it went to.

| Metrik | Type | Enhed | Attributter | Hvad den måler |
| --- | --- | --- | --- | --- |
| `notification.trigger.count` | Tæller | `1` | `notification.trigger.type`, `notification.trigger.source`, `monitor.type` | Oprettede hændelser, advarsler og episoder, der giver folk besked |
| `notification.send.count` | Tæller | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Notifikationer givet til en udbyder, efter `outcome`: `success`, `failure` eller `not_sent` |
| `notification.send.duration` | Histogram | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Hvor lang tid udbyderen tog om at tage imod hver |
| `notification.time_to_send` | Histogram | `ms` | `notification.channel`, `notification.page.start`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Hvor længe efter sin udløser et vagttilkald nåede sin udbyder |
| `notification.send.lag` | Histogram | `ms` | `notification.channel`, `notification.schedule`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Hvor længe efter forfaldstidspunktet en senere sendt notifikation nåede sin udbyder |
| `notification.delivery.count` | Tæller | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Hvordan de notifikationer, udbyderne tog imod, endte, sådan som de melder det |
| `notification.delivery.duration` | Histogram | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Hvor længe efter at dens udbyder tog imod den, hver af dem endte |
| `oneuptime.on_call.policy_start.failure.count` | Tæller | `1` | `on_call.page.role`, `notification.trigger.type` | Vagtpolitikker, som en ny hændelse, advarsel eller episode skulle tilkalde, og som ikke kunne starte, så ingen blev tilkaldt |
| `oneuptime.create_chain.unfinished_at_shutdown.count` | Tæller | `1` | `notification.trigger.type` | Hændelser, advarsler og episoder, hvis regler, tilkald og kanaler stadig kørte, da en server stoppede |
| `oneuptime.scheduled_maintenance.state_change.failure.count` | Tæller | `1` | `scheduled_maintenance.state_change` | Vedligeholdelseshændelser, der ikke kunne starte eller slutte til tiden; hver prøves igen |
| `oncall_shift_reminders` | Tæller | `1` | `oneuptime.oncall_shift_reminder.outcome` | Påmindelser om vagter og meddelelser om ændringer, efter udfald |
| `oncall_calendar_render_duration_ms` | Histogram | `ms` | `oneuptime.oncall_calendar.feed_kind` | Hvor lang tid det tog at bygge et vagtkalenderfeed |
| `oncall_calendar_render_events` | Histogram | `1` | `oneuptime.oncall_calendar.feed_kind` | Begivenheder i hvert bygget kalenderfeed |

### Liveopdateringer

De sider, folk har åbne, følger de poster, de viser, gennem liveopdateringer.

This release records the pages connected and what they follow, the requests to follow records, the connections by transport, the changes queued, told and dropped, and how long a write waited to learn who could read its records before it. `oneuptime.realtime.cluster.rpc.duration` and `oneuptime.realtime.cluster.rpc.timeout.count` stay empty: a Rust server does not look for the pages listening on the other servers. It sends each change to them all, and each tells its own pages; before a write that may take a record away from someone, it asks them all who among their own pages could read it.

| Metrik | Type | Enhed | Attributter | Hvad den måler |
| --- | --- | --- | --- | --- |
| `oneuptime.realtime.connections.active` | Måler | `1` | — | Browsere, der er forbundet nu |
| `oneuptime.realtime.rooms.active` | Måler | `1` | — | Typer af poster, de følger nu |
| `oneuptime.realtime.pending_events` | Måler | `1` | — | Ændringer, der venter nu på at blive sendt |
| `oneuptime.realtime.join.count` | Tæller | `1` | `oneuptime.realtime.outcome` | Anmodninger om at følge poster, efter udfald |
| `oneuptime.realtime.connection.count` | Tæller | `1` | `oneuptime.realtime.transport` | Forbindelser til liveopdateringer, efter den transport, de åbnede på (`websocket`, `polling`), og long-polling-forbindelser, der skiftede til WebSocket (`upgraded`) |
| `oneuptime.realtime.event.count` | Tæller | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Ændringer, der blev sat i kø, sendt eller droppet, efter tabel, type ændring og udfald |
| `oneuptime.realtime.cluster.rpc.duration` | Histogram | `ms` | `oneuptime.realtime.outcome` | Hvor lang tid serverne tog om at få at vide fra hinanden, hvem der følger en ændring |
| `oneuptime.realtime.cluster.rpc.timeout.count` | Tæller | `1` | — | Af dem, dem der fik timeout |
| `oneuptime.realtime.before_write.decision.duration` | Histogram | `ms` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Hvor længe en ændring ventede på at få at vide, hvem der må læse de poster, den berører |
| `oneuptime.realtime.before_write.decision.skipped.count` | Tæller | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type` | Ændringer, hvor ingens læseadgang skulle tjekkes |

### Arbejdsgange, runbooks, Runneren og AI

This release records the workflow runs and components, the runbook runs and steps, the calls to AI models and the tools OneUptime AI and its MCP server ran, and not yet the jobs a runner ran, which a runner records itself: `oneuptime.runner.job.count`, `oneuptime.runner.job.duration` and `oneuptime.runner.job.active`.

| Metrik | Type | Enhed | Attributter | Hvad den måler |
| --- | --- | --- | --- | --- |
| `oneuptime.workflow.run.count` | Tæller | `1` | `outcome`, `mode` | Kørsler af arbejdsgange, efter `outcome` og `mode` |
| `oneuptime.workflow.run.duration` | Histogram | `ms` | `outcome`, `mode` | Hvor lang tid hver kørsel tog |
| `oneuptime.workflow.component.count` | Tæller | `1` | `workflow.component.id`, `outcome` | Kørte arbejdsgangskomponenter, efter `workflow.component.id` og `outcome` |
| `oneuptime.workflow.component.duration` | Histogram | `ms` | `workflow.component.id`, `outcome` | Hvor lang tid hver tog |
| `oneuptime.runbook.execution.count` | Tæller | `1` | `outcome` | Runbook-kørsler, efter `outcome` |
| `oneuptime.runbook.execution.duration` | Histogram | `ms` | `outcome` | Hvor lang tid hver tog |
| `oneuptime.runbook.step.count` | Tæller | `1` | `runbook.step.type`, `outcome` | Kørte runbook-trin, efter `runbook.step.type` og `outcome` |
| `oneuptime.runbook.step.duration` | Histogram | `ms` | `runbook.step.type`, `outcome` | Hvor lang tid hvert trin tog |
| `oneuptime.runner.job.count` | Tæller | `1` | `job.kind`, `job.subtype`, `outcome` | Job, som en Runner kørte, efter `job.kind` (`runbook` eller `code_fix`) og `outcome` |
| `oneuptime.runner.job.duration` | Histogram | `ms` | `job.kind`, `job.subtype`, `outcome` | Hvor lang tid hvert job tog |
| `oneuptime.runner.job.active` | Op-ned-tæller | `1` | `job.kind` | Job, der kører nu på en Runner |
| `gen_ai.client.operation.count` | Tæller | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Kald til en AI-model, efter udbyder, model og `outcome` |
| `gen_ai.client.operation.duration` | Histogram | `ms` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Hvor lang tid hvert kald tog |
| `gen_ai.client.token.usage` | Tæller | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.token.type` | Brugte tokens, efter udbyder, model og `gen_ai.token.type` |
| `oneuptime.ai.tool.call.count` | Tæller | `1` | `ai.tool.name`, `outcome` | Værktøjer, OneUptime AI kørte, efter `ai.tool.name` og `outcome` |
| `oneuptime.ai.tool.call.duration` | Histogram | `ms` | `ai.tool.name`, `outcome` | Hvor lang tid hver tog |
| `oneuptime.mcp.tool.call.count` | Tæller | `1` | `mcp.tool.name`, `outcome` | Værktøjskald, OneUptimes MCP-server besvarede, efter `mcp.tool.name` og `outcome` |
| `oneuptime.mcp.tool.call.duration` | Histogram | `ms` | `mcp.tool.name`, `outcome` | Hvor lang tid hver tog |

### Logins, grænser, fakturering og integrationer

This release records the sign-in attempts, the requests the rate limits refused and the integrations a minute's run left due for a read, and not yet `oneuptime.license.sync.count`, `oneuptime.billing.webhook.count`, `oneuptime.billing.metered_report.count`, `oneuptime.billing.metered_report.pass.count`, `oneuptime.billing.metered_report.pass.duration`, `oneuptime.billing.metered_report.pass.projects_left` and `oneuptime.marketplace.usage_report.count`.

| Metrik | Type | Enhed | Attributter | Hvad den måler |
| --- | --- | --- | --- | --- |
| `oneuptime.auth.attempt.count` | Tæller | `1` | `auth.method`, `outcome` | Loginforsøg, efter `auth.method` og `outcome` |
| `oneuptime.rate_limit.rejected.count` | Tæller | `1` | `rate_limit.scope`, `rate_limit.granularity` | Anmodninger afvist af en hastighedsgrænse, efter `rate_limit.scope` |
| `oneuptime.rate_limit.unavailable.count` | Tæller | `1` | — | Tjek af hastighedsgrænser, der ikke kunne køre, fordi Valkey ikke svarede |
| `oneuptime.connection_read.due_unclaimed` | Histogram | `1` | `connection.kind`, `reason` | Integrationer, der skulle have en planlagt læsning, som et minuts kørsel overlod til den næste, efter `connection.kind` og `reason` |
| `oneuptime.license.sync.count` | Tæller | `1` | `outcome` | Tjek af Enterprise-licensen, efter `outcome` |
| `oneuptime.billing.webhook.count` | Tæller | `1` | `billing.event.type`, `outcome` | Håndterede begivenheder fra faktureringsudbyderen, efter `billing.event.type` og `outcome` |
| `oneuptime.billing.metered_report.count` | Tæller | `1` | `billing.product`, `outcome` | Forbrugsrapporter sendt til fakturering, efter `billing.product` og `outcome` |
| `oneuptime.billing.metered_report.pass.count` | Tæller | `1` | `event` | Gennemløb af den daglige forbrugsrapport over alle projekter, efter `event`: `started` eller `finished` |
| `oneuptime.billing.metered_report.pass.duration` | Histogram | `s` | — | Hvor lang tid et gennemløb tog |
| `oneuptime.billing.metered_report.pass.projects_left` | Måler | `1` | — | Projekter, som det igangværende gennemløb endnu mangler at rapportere |
| `oneuptime.marketplace.usage_report.count` | Tæller | `1` | `marketplace.provider`, `outcome` | Forbrugsrapporter sendt til en cloud-markedsplads, efter `marketplace.provider` og `outcome` |

## Fejlfinding

:::details Intet kommer frem
Tjek, at endpointet og headerne, eller `none`, begge er sat, og på Docker Compose, at hver tjenestes kontakt `DISABLE_TELEMETRY_FOR_*` er `false`. Genstart derefter OneUptime. Når den starter, logger den en advarsel, når den ikke kan læse en header, eller når den intet sender, og siger hvorfor.
:::

:::details Overvåg denne OneUptime er slået til, og intet kommer frem
Dens side i Admin-dashboardet siger hvorfor, når den kan se det: miljøet nævner sit eget endpoint, som tjenesterne sender til i stedet; `DISABLE_TELEMETRY_INGESTION` er `true`, så denne server tager ikke imod telemetri; eller projektets indtagelsesnøgle er blevet slettet, slået fra eller er udløbet, og når du slår kontakten fra og til igen, oprettes en ny. En global sonde begynder at sende ved sin næste indtjekning hos OneUptime, inden for et minut.
:::

:::details Metrikporten svarer ikke
OneUptime logger én linje, der siger hvorfor, når den starter: indstillingen er ikke en port, en anden proces holder porten, eller tjenestens egen telemetri er slået fra. På Docker Compose er porten ikke publiceret: scrape den fra OneUptimes Docker-netværk, og en sondes på `127.0.0.1` på dens server.
:::

:::details Der blev ikke oprettet nogen ServiceMonitor eller PrometheusRule
Klyngen har ingen CRD'er fra Prometheus Operator, og de noter, `helm install` skrev ud, siger det. Installér Prometheus Operator, som kube-prometheus-stack installerer, og kør derefter `helm upgrade` igen.
:::

:::details Prometheus scraper ikke ServiceMonitoren
Din Prometheus vælger ServiceMonitors og regler efter deres labels. Sæt dens label i `metrics.serviceMonitor.labels` og `metrics.prometheusRule.labels`, f.eks. `release: kube-prometheus-stack`.
:::

:::details Et antal vokser kun i et OneUptime-projekt
Metrikkerne kommer som løbende totaler. Sæt metrikkernes temporalitet til `delta`, som i [Et OneUptime-projekt](#et-oneuptime-projekt).
:::

## Næste trin

:::cards
- [Metrikker for notifikationslevering](/docs/self-hosted/notification-delivery-metrics): Hvad notifikationsmetrikkerne tæller, og SLO'er, du kan sætte på dem.
- [PromQL](/docs/telemetry/promql): Vis og forespørg enhver af disse metrikker i et projekt.
- [Metrik-monitor](/docs/monitor/metrics-monitor): Advar på enhver af dem.
- [Arkitektur](/docs/self-hosted/architecture): De tjenester, de kommer fra.
:::
