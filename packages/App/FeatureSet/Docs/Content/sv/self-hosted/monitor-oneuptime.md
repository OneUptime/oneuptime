# Övervaka OneUptime

OneUptime registrerar under drift hur det mår: de begäranden det besvarar, de jobb det köar och kör, dess databaser, dess händelseloop, den telemetri det tar emot och de aviseringar det skickar, med spår och loggar av samma arbete. Skicka dem till ett OneUptime-projekt, en OpenTelemetry Collector, Datadog, eller Prometheus och Grafana, så ser du en långsam kö eller ett jobb som misslyckas innan de som är beroende av OneUptime gör det.

:::cards
- [Skicka telemetrin till den här OneUptime](#skicka-telemetrin-till-den-här-oneuptime): Ett enda reglage i administratörspanelen, med ett projekt, en instrumentpanel och larm.
- [Slå på telemetrin](#slå-på-telemetrin): Exportörens inställningar, och varje Docker Compose-tjänsts reglage.
- [Vart telemetrin ska skickas](#vart-telemetrin-ska-skickas): Ett OneUptime-projekt, en collector, Datadog, Prometheus.
- [Larm att börja med](#larm-att-börja-med): Sju larm, vart och ett med sin fråga.
- [Mätvärdena](#mätvärdena): Varje mätvärde, med sin enhet och sina attribut.
:::

## Så fungerar det

```mermaid title="Två vägar ut"
flowchart TB
    oneuptime["OneUptimes tjänster:<br/>app, worker, sonder, runner"]
    otlp["OTLP över HTTP:<br/>spår, mätvärden, loggar"]
    scrape["/metrics på en port<br/>i varje tjänst"]
    backend["Ett OneUptime-projekt,<br/>en collector, Datadog,<br/>Prometheus"]
    prometheus["Prometheus,<br/>sedan Grafana"]
    oneuptime -->|"skickar"| otlp
    otlp --> backend
    oneuptime -->|"exponerar"| scrape
    prometheus -->|"skrapar"| scrape
```

OneUptime skickar sina spår, mätvärden och loggar över OTLP till den slutpunkt du anger, och kan också exponera samma mätvärden i Prometheus format så att en Prometheus kan skrapa dem. Använd det ena, det andra eller båda: de läser samma mätvärden.

## Innan du börjar

- **Skicka telemetrin till en annan OneUptime om du kan.** OneUptime Cloud, eller en andra installation, fortsätter att meddela dig medan den här är långsam eller nere. En installation som övervakar sig själv, så som [Skicka telemetrin till den här OneUptime](#skicka-telemetrin-till-den-här-oneuptime) ställer in den, slutar meddela någon när den stannar, och medan den är överbelastad ökar dess egen telemetri på belastningen.
- **Behåll loggnivån på INFO när OneUptime skickar till sig självt.** På DEBUG loggar OneUptime medan det tar emot telemetri, så de loggar det skickar till sig självt ger fler loggar, och de i sin tur ännu fler. Reglaget i administratörspanelen håller de loggar det skickar på INFO och uppåt. Med en egen slutpunkt som är den här OneUptime, låt `LOG_LEVEL` i `config.env`, eller `logLevel` i Helm-chartet, stå på `INFO` eller högre.
- **Övervaka också OneUptime utifrån.** Dess egen telemetri stannar när OneUptime gör det. Låt det skicka en heartbeat till OneUptime Cloud, med `SELF_HEARTBEAT_URL` i Docker Compose eller `selfMonitoring.heartbeatUrl` i Helm-chartet, så får du veta när det stannar. Guiderna för [Docker Compose](/docs/installation/docker-compose) och [Kubernetes och Helm](/docs/installation/kubernetes) beskriver hur, under Övervaka OneUptime utifrån.

## Skicka telemetrin till den här OneUptime

På en självhostad OneUptime skickar ett enda reglage dess telemetri till ett eget projekt, utan någon ändring i `config.env` eller Helm-värdena, och utan omstart. En huvudadministratör öppnar **Admin Dashboard → Inställningar → Server → Övervaka den här OneUptime**, som raden **Övervaka OneUptime** längst ned på **OneUptime-hälsa** också öppnar, och slår på **Skicka OneUptimes egen telemetri**. Reglaget skapar följande, eller hittar dem som det skapade tidigare:

- Ett projekt, **OneUptime (this instance)**, som ägs av den huvudadministratör som slog på reglaget.
- En [intagningsnyckel](/docs/telemetry/ingestion-keys) av typen Server i projektet, som OneUptimes tjänster skickar med.
- En instrumentpanel, **OneUptime**: begäranden och 5xx-svar per route, jobben som väntar i varje kö, databasens anslutningar, vad intagningen tog emot och avvisade, varje tjänsts händelseloop och minne, och aviseringarna som skickades och misslyckades.
- En [metrikmonitor](/docs/monitor/metrics-monitor) för vart och ett av [larmen nedan](#larm-att-börja-med) utom `OneUptimeMetricsDown`, som läser en serie som bara Prometheus registrerar. Var och en öppnar ett larm.

Inom en minut börjar varje serverprocess i OneUptime skicka sina mätvärden, spår och loggar dit, som tjänsten `api`, och varje global sond gör det också vid sin nästa incheckning, som `probe`. Sidan listar varje tjänst när den kommer in, med när den senast hördes av. Ett projekts sonder, Runnern och ingressen skickar ingenting dit.

Medan reglaget är påslaget:

- **Tjänsternas egna reglage får ge vika.** En `DISABLE_TELEMETRY_FOR_APP` eller `DISABLE_TELEMETRY_FOR_PROBE` som är `true`, eller en `disableTelemetryCollection` som är `true` i Helm-chartet, håller inte längre serverns och de globala sondernas telemetri avstängd.
- **En egen slutpunkt går först.** En tjänst vars miljö anger en, med `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` eller `openTelemetryExporter.endpoint`, skickar dit som tidigare, och inte till det här projektet. Sidan säger det.
- **Det matar inte sig självt.** De loggar det skickar går inte under INFO, vad `LOG_LEVEL` än säger. De begäranden som för in dess egen telemetri varken spåras eller loggas på DEBUG, och allt det skickar bär resursattributet `oneuptime.self`, satt till `true`.

Slå av reglaget, så slutar varje tjänst skicka inom en minut. Projektet, dess instrumentpanel, dess monitorer och deras data finns kvar, och när du slår på det igen skickas telemetrin till samma projekt. En instrumentpanel eller monitor som du har tagit bort skapas inte igen. Ett projekt som har tagits bort skapas igen, med allt i det, och en nyckel som har tagits bort, inaktiverats eller har gått ut ersätts.

Projektet finns på den OneUptime som det övervakar, så det tystnar när OneUptime stannar. Låt också en heartbeat gå till en annan OneUptime, som [Innan du börjar](#innan-du-börjar) säger: sidan visar om den heartbeaten besvaras. OneUptime Cloud har inget sådant reglage, eftersom dess eget team övervakar det.

## Slå på telemetrin

Peka OneUptime mot en slutpunkt som tar emot OTLP över HTTP:

:::tabs
@tab Kubernetes
```yaml
openTelemetryExporter:
  endpoint: https://oneuptime.example.com/otlp
  headers: x-oneuptime-token=YOUR_INGESTION_KEY
```
Varje podd som kör OneUptimes kod skickar telemetri: `app`, `worker`, sonderna, `nginx`, den globala Runnern och resten. En arbetsbelastning vars `disableTelemetryCollection` är `true` skickar ingenting; var och en är `false` som standard.
@tab Docker Compose
```bash
OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT=https://oneuptime.example.com/otlp
OPENTELEMETRY_EXPORTER_OTLP_HEADERS=x-oneuptime-token=YOUR_INGESTION_KEY
DISABLE_TELEMETRY_FOR_APP=false
DISABLE_TELEMETRY_FOR_PROBE=false
DISABLE_TELEMETRY_FOR_RUNNER=false
DISABLE_TELEMETRY_FOR_INGRESS=false
```
Ange dem i `config.env` och kör sedan `npm start`. Varje tjänst har ett eget reglage, och vart och ett är `true` i `config.example.env`, så en tjänst skickar ingenting förrän dess reglage är `false`.
:::

| Reglage | De Docker Compose-tjänster det gäller |
| --- | --- |
| `DISABLE_TELEMETRY_FOR_APP` | `app`, samt de `worker`, `critical-worker` och `telemetry-writer` som `docker-compose.scale.yml` lägger till |
| `DISABLE_TELEMETRY_FOR_PROBE` | `probe-1` och `probe-2` |
| `DISABLE_TELEMETRY_FOR_RUNNER` | `global-runner`, som kör runbooks och kodkorrigeringar |
| `DISABLE_TELEMETRY_FOR_INGRESS` | `ingress`, den nginx som står framför OneUptime |

OneUptime lägger själv till `/v1/traces`, `/v1/metrics` och `/v1/logs` till slutpunkten. Det skickar ingenting utan en header: skriv var och en som `name=value`, och skilj flera åt med `;`. För en collector som inte kräver någon header, till exempel en OpenTelemetry Collector, Datadog Agent eller Prometheus, sätt headers till `none`. Vid start loggar OneUptime en varning när det inte skickar något, och säger varför.

### Inställningarna

| Docker Compose (`config.env`) | Helm-chart | Vad den gör |
| --- | --- | --- |
| `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | `openTelemetryExporter.endpoint` | Vart spår, mätvärden och loggar ska skickas, över OTLP och HTTP |
| `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` | `openTelemetryExporter.headers` | De headers som de ska skickas med, eller `none` |
| — | `openTelemetryExporter.existingSecret.name` | En egen Secret som innehåller headers, så att ingen poddspecifikation gör det |
| `OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY` | `openTelemetryExporter.metricsTemporality` | `delta` för ett OneUptime-projekt; tomt, löpande summor, för Prometheus och de flesta andra backends |
| `OPENTELEMETRY_TRACES_SAMPLE_RATIO` | `openTelemetryExporter.tracesSampleRatio` | Andelen begäranden, jobb och schemalagda körningar vars spår skickas, från `0` till `1` |
| `OPENTELEMETRY_PROMETHEUS_PORT` | `metrics.prometheus.port` | Porten för Prometheus-slutpunkten: se [Prometheus och Grafana](#prometheus-och-grafana) |

## Vart telemetrin ska skickas

### Ett OneUptime-projekt

Skicka telemetrin till ett projekt på OneUptime Cloud, med `https://oneuptime.com/otlp` som slutpunkt, eller på en egen andra installation. Skapa en [intagningsnyckel](/docs/telemetry/ingestion-keys) av typen Server i det projektet och skicka den som `x-oneuptime-token=YOUR_INGESTION_KEY`. För ett projekt på den här OneUptime skapar reglaget i administratörspanelen projektet och dess nyckel åt dig: se [Skicka telemetrin till den här OneUptime](#skicka-telemetrin-till-den-här-oneuptime).

Sätt mätvärdenas temporalitet till `delta`: projektets diagram summerar punkterna i varje steg, så de läser antal och percentiler för ett tidsintervall exakt bara ur deltavärden. Tjänsterna visas under **Telemetri**, var och en under sitt eget namn. Rita valfritt mätvärde i [Mätvärdesutforskaren](/docs/telemetry/metrics-explorer), eller fråga efter det med [PromQL](/docs/telemetry/promql), där namnen i [larmen nedan](#larm-att-börja-med) fungerar som de är. Skapa en [metrikmonitor](/docs/monitor/metrics-monitor) som bevakar ett PromQL-uttryck, så får du veta.

### En OpenTelemetry Collector

En collector tar emot OTLP över HTTP på port 4318 och skickar det vidare till vilken backend som helst som dess exportörer når:

```yaml title="otel-collector.yaml"
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
```

Sätt OneUptimes slutpunkt till collectorn, till exempel `http://otel-collector:4318`, och dess headers till `none`.

### Datadog

Datadog Agent tar emot OTLP när dess mottagare är påslagen. Starta agenten med `DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318`, och med `DD_LOGS_ENABLED=true` och `DD_OTLP_CONFIG_LOGS_ENABLED=true` för loggarna. Sätt sedan OneUptimes slutpunkt till agenten, till exempel `http://datadog-agent:4318`, och dess headers till `none`.

### Prometheus och Grafana

Prometheus läser OneUptimes mätvärden på ett av två sätt:

- **Prometheus skrapar dem.** Varje OneUptime-tjänst exponerar sina mätvärden i Prometheus format på `/metrics`, på den port som `OPENTELEMETRY_PROMETHEUS_PORT` anger (`metrics.prometheus` i Helm-chartet). Chartet kan lägga till en ServiceMonitor, larmen nedan och en Grafana-instrumentpanel. Det kräver ingen OTLP-slutpunkt.
- **OneUptime skickar dem.** Starta Prometheus 3 med `--web.enable-otlp-receiver`, sätt OneUptimes slutpunkt till `http://prometheus:9090/api/v1/otlp` och dess headers till `none`, och lämna mätvärdenas temporalitet tom. Prometheus lägger då till varje mätvärdes enhet i dess namn, `http_server_request_duration_milliseconds_bucket` för `http.server.request.duration`, och en gauge i `1` slutar på `_ratio`. Dess etikett `job` är tjänstens namn. Larmen och instrumentpanelen nedan läser de skrapade namnen: lägg till enheten i varje namn för att läsa dem på det här sättet.

De skrapade namnen är mätvärdenas namn med `_` för varje `.`. En räknare slutar på `_total`, ett histogram är `_bucket`, `_sum` och `_count`, och enheten finns inte i namnet: `worker.job.count` är `worker_job_count_total`, och `http.server.request.duration` är `http_server_request_duration_bucket`. Varje mätvärdes attribut är dess etiketter, också med `_` för `.`. `target_info` innehåller tjänstens egna attribut, till exempel `service_name`. Räknare och histogram är löpande summor, vad mätvärdenas temporalitet än säger. Varje mätvärde behåller högst 5 000 serier i varje tjänst, precis som OTLP-exporten gör.

Porten är aldrig publik. Helm-chartet exponerar den genom en egen ClusterIP-Service för varje arbetsbelastning, `<release>-<workload>-metrics`, som ingen ingress, Gateway-route eller LoadBalancer exponerar. Docker Compose publicerar ingen port för den.

#### På Kubernetes

Med kube-prometheus-stack, vars Prometheus och Grafana hittar det som är märkt med namnet på dess release:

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

- `serviceMonitor` lägger till en ServiceMonitor, `<release>-metrics`, som skrapar poddarna för `app`, `worker`, `critical-worker`, `telemetry-writer`, `ingest` och sonderna, varje arbetsbelastning som är påslagen och skickar telemetri. Den slår också på mätvärdesporten.
- `prometheusRule` lägger till [larmen nedan](#larm-att-börja-med) som en PrometheusRule, `<release>-metrics`.
- `grafanaDashboard` lägger till en ConfigMap, `<release>-grafana-dashboard`, märkt `grafana_dashboard: "1"`, som Grafanas sidecar läser in. `metrics.grafanaDashboard.namespace` lägger den i Grafanas namnrymd i stället för releasens.

Var och en är avstängd som standard. ServiceMonitor och PrometheusRule skapas bara där klustret har Prometheus Operators CRD:er; på andra ställen lyckas `helm install` ändå, och dess anteckningar säger vad som utelämnades. Har du en egen skrapkonfiguration i stället anger du bara `metrics.prometheus.enabled: true` och skrapar porten `metrics` på Service-objekten `<release>-<workload>-metrics`.

#### På Docker Compose

Välj porten och slå sedan på appens telemetri, i `config.env`:

```bash
OPENTELEMETRY_PROMETHEUS_PORT=9464
DISABLE_TELEMETRY_FOR_APP=false
```

Kör `npm start`. Porten publiceras inte: kör Prometheus i OneUptimes Docker-nätverk och skrapa tjänsten med dess namn. `worker`, `critical-worker` och `telemetry-writer` i `docker-compose.scale.yml` exponerar sina på samma port.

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

Sonderna delar serverns eget nätverk, så var och en exponerar sina mätvärden bara på `127.0.0.1`, på en egen port: ange `GLOBAL_PROBE_1_PROMETHEUS_PORT`, och `GLOBAL_PROBE_2_PROMETHEUS_PORT` för en andra sond, och ange `DISABLE_TELEMETRY_FOR_PROBE=false` för att slå på deras telemetri. En Prometheus på samma server skrapar `127.0.0.1` på de portarna.

#### Grafana-instrumentpanelen

Chartets instrumentpanel, `HelmChart/Public/oneuptime/files/grafana-dashboard.json` i OneUptimes repository, går att importera i vilken Grafana som helst: öppna **Dashboards**, klicka på **New** och sedan **Import**, och klistra in den. Den frågar efter den Prometheus-datakälla som skrapar OneUptime, och har en rad för begäranden, jobb och köer, processer, databasen, intagning av telemetri och aviseringar. Dess paneler utgår från de här frågorna:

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

## Larm att börja med

Sju larm som de flesta installationer vill ha, med de tröskelvärden som Helm-chartets PrometheusRule använder. Varje fråga läser de skrapade namnen. Chartet lägger `namespace="oneuptime", job=~"oneuptime-.+-metrics"` i varje selektor, för en release med namnet `oneuptime` i namnrymden `oneuptime`, så att de bara läser den releasens poddar. Med en egen Prometheus sätter du selektorn för dina skrapjobb för OneUptime i dess ställe, till exempel `job=~"oneuptime-.+"`.

I ett OneUptime-projekt skapar du en [metrikmonitor](/docs/monitor/metrics-monitor) som bevakar uttrycket, utan selektorn och med jämförelsen flyttad till **När det ska larmas**.

### OneUptimeCriticalJobFailing

Ett jobb i kön `WorkerCritical` misslyckades eller överskred tidsgränsen 3 gånger eller fler på 15 minuter. Den kön kör jourutlarmningar, eskaleringar och kontrollerna av heartbeat, onlinestatus och SLA, så utlarmningar och incidenter kanske inte går ut. Larmet utlöses efter 5 minuter, som kritiskt.

```text title="PromQL"
sum by (namespace, messaging_operation_name) (
  increase(worker_job_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", messaging_destination_name="WorkerCritical", outcome=~"failure|timeout"}[15m])
) >= 3
```

Jobbets fel finns i arbetarens loggar, under jobbets namn, eller i de kritiska arbetarnas loggar där de tar hand om kön.

### OneUptimeCronFailing

Ett schemalagt jobb misslyckades 3 gånger eller fler på 15 minuter. I en sond hämtar de här jobben de monitorer den kontrollerar och rapporterar att den lever. Larmet utlöses efter 5 minuter.

```text title="PromQL"
sum by (namespace, job, cron_job) (
  increase(oneuptime_cron_run_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", outcome="error"}[15m])
) >= 3
```

Jobbets fel finns i loggarna för den tjänst som kör det.

### OneUptimeQueueBacklogGrowing

Fler än 1 000 jobb väntar i en kö, och fler än för 30 minuter sedan: arbetarna tar dem långsammare än de kommer in. Larmet utlöses efter 15 minuter.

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

Lägg till arbetare, eller hitta det långsamma jobbet i arbetarens spår: `worker.job.duration` och `worker.job.wait.duration` visar vilken kö det ligger i.

### OneUptimeEventLoopLagHigh

Händelseloopen i en process låg mer än 500 ms efter (p99) i 10 minuter: varje begäran, jobb och timer i den processen väntar lika länge. En CPU-gräns som stryper podden, eller en enda lång uppgift som aldrig släpper fram något annat, orsakar detta.

```text title="PromQL"
max by (namespace, job, pod) (
  process_runtime_nodejs_eventloop_lag{namespace="oneuptime", job=~"oneuptime-.+-metrics", quantile="p99"}
) > 500
```

Varje avläsning av fördröjningen täcker tiden sedan den föregående. Med både OTLP-exporten och Prometheus-slutpunkten påslagna turas de om, så var och en ser en del av tiden, och en kort topp kan synas i bara en av dem.

### OneUptimeDatabaseConnectionsWaiting

Frågor i en process väntade på en PostgreSQL-anslutning i 10 minuter: dess pool är full.

```text title="PromQL"
max by (namespace, job, pod, db_pool_role) (
  db_client_connection_count{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="pending"}
) > 0
```

Leta efter långsamma frågor i `db.client.operation.duration` och spåren, eller ge poolen fler anslutningar, inom det som PostgreSQL tillåter.

### OneUptimeServerErrors

Mer än 5 % av de begäranden som en tjänst besvarade på 5 minuter var 5xx-fel, medan den besvarade mer än en begäran var 10:e sekund, i 10 minuter.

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

Felens orsaker finns i tjänstens loggar och spår. `http.route` visar vilken route som svarar med dem.

### OneUptimeMetricsDown

Prometheus kunde inte skrapa en OneUptime-podd på 5 minuter: den är nere, startar om eller exponerar inte sina mätvärden, och de andra larmen kan inte se den under tiden.

```text title="PromQL"
up{namespace="oneuptime", job=~"oneuptime-.+-metrics"} == 0
```

Larmet läser `up`, som Prometheus registrerar vid varje skrapning, så ett OneUptime-projekt har ingen sådan serie. Låt där en monitor larma när mätvärdena slutar komma, och övervaka OneUptime utifrån med en heartbeat.

## Mätvärdena

Varje mätvärde som OneUptime registrerar om sig självt, efter vad det mäter. Namnen är OpenTelemetrys; skrapade blir en `.` en `_`, som i [Prometheus och Grafana](#prometheus-och-grafana). En räknare växer bara: läs dess takt. Ett histogram räknar värden i buckets: läs dess percentiler. En gauge, och en upp-/nedräknare, är ett värde som det är just nu; i Prometheus format är en upp-/nedräknare en gauge.

Varje attribut har ett av ett fåtal värden, till exempel en kös namn eller en routes mönster, aldrig en person eller en post. Undantagen är `oneuptime.telemetry.ingest.dropped.count`, som namnger projektet och drop-filtret, och aviseringsmätvärdena, som namnger en anpassad kanal. Varje mätvärde bär också tjänstens egna attribut: `service.name`, och på Kubernetes dess podd, namnrymd och nod.

Ett mätvärde dyker upp när OneUptime registrerar det första gången: en sonds bara i sonderna, och ett jobbs när ett jobb körs.

This release records the tables of HTTP requests; background jobs and queues; scheduled jobs; Valkey, caches and locks; health checks, logs and faults; telemetry ingestion; probes; notifications and on-call; live updates; workflows, runbooks, the runner and AI; and sign-ins, limits, billing and integrations, but for what the note above each leaves out. It does not record the other tables yet, so their metrics, and the panels and alerts that read them, stay empty: databases. The Node.js processes table is the Node.js server's: a Rust server has no event loop or JavaScript heap to measure, so `OneUptimeEventLoopLagHigh` never fires.

### HTTP-begäranden

Varje begäran som en OneUptime-server besvarar, och varje begäran den gör till en annan server. `http.route` är routens mönster, till exempel `/api/monitor/:id`, eller `unmatched` för en begäran som ingen route tog: aldrig själva adressen. This release records the requests a server answers, and not yet those it makes to other servers: `http.client.request.count` and `http.client.request.duration`.

| Mätvärde | Typ | Enhet | Attribut | Vad det mäter |
| --- | --- | --- | --- | --- |
| `http.server.request.count` | Räknare | `1` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Besvarade begäranden |
| `http.server.request.duration` | Histogram | `ms` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Hur lång tid varje begäran tog att besvara |
| `http.server.active_requests` | Upp-/nedräknare | `1` | `http.request.method` | Begäranden som besvaras just nu |
| `http.server.request.body.size` | Histogram | `By` | `http.request.method`, `http.route` | Storleken på varje begärans body |
| `http.server.response.body.size` | Histogram | `By` | `http.request.method`, `http.route`, `status_class` | Storleken på varje svars body |
| `http.client.request.count` | Räknare | `1` | `http.request.method`, `http.response.status_code`, `http.response.status_class`, `http.client.target`, `http.client.library` | Begäranden som OneUptime gjorde till andra servrar: `http.client.target` är `internal` för dess egna tjänster, `external` för resten |
| `http.client.request.duration` | Histogram | `ms` | `http.request.method`, `http.response.status_class`, `http.client.target`, `http.client.library` | Hur lång tid var och en av de begärandena tog |

### Bakgrundsjobb och köer

De jobb som OneUptime köar i PostgreSQL och kör i bakgrunden: intagning av telemetri, aviseringar, jourutlarmningar, monitorernas resultat och resten. `messaging.destination.name` är kön, och `messaging.operation.name` jobbet.

| Mätvärde | Typ | Enhet | Attribut | Vad det mäter |
| --- | --- | --- | --- | --- |
| `worker.job.count` | Räknare | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Körda jobb, efter `outcome`: `success`, `failure`, `timeout`, eller `delayed` för ett jobb som lades tillbaka i sin kö för att köras senare |
| `worker.job.duration` | Histogram | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Hur länge varje jobb körde |
| `worker.job.active` | Upp-/nedräknare | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Jobb som körs just nu |
| `worker.job.wait.duration` | Histogram | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Hur länge varje jobb väntade i sin kö innan en arbetare startade det |
| `worker.job.retry.count` | Räknare | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Jobb som startades igen efter ett misslyckat försök |
| `worker.job.stalled.count` | Räknare | `1` | `messaging.system`, `messaging.destination.name` | Jobb vars arbetare slutade förnya deras lås innan de blev klara |
| `worker.error.count` | Räknare | `1` | `messaging.system`, `messaging.destination.name` | Fel i själva arbetaren för en kö, till exempel en förlorad anslutning till PostgreSQL |
| `queue.enqueue.count` | Räknare | `1` | `messaging.system`, `messaging.destination.name`, `outcome` | Jobb som lades till i en kö, efter `outcome`: `enqueued`, `deduplicated`, eller `error` för ett som inte kunde läggas till, till exempel ett som avvisades medan köernas Valkey inte gick att nå |
| `queue.size` | Gauge | `1` | `messaging.system`, `messaging.destination.name`, `state` | Jobb i varje kö just nu, efter `state`: `waiting`, `active`, `delayed`, `failed` och resten |

### Schemalagda jobb

De jobb som OneUptime kör enligt ett schema, till exempel sondernas hämtning av sina monitorer, eller rensningen av gamla data. `cron.job` är jobbets namn.

| Mätvärde | Typ | Enhet | Attribut | Vad det mäter |
| --- | --- | --- | --- | --- |
| `oneuptime.cron.run.count` | Räknare | `1` | `cron.job`, `cron.runner`, `outcome` | Körningar, efter `outcome`: `success`, `error` eller `skipped` |
| `oneuptime.cron.run.duration` | Histogram | `ms` | `cron.job`, `cron.runner`, `outcome` | Hur lång tid varje körning tog |
| `oneuptime.cron.skipped.count` | Räknare | `1` | `cron.job`, `reason` | Överhoppade körningar, till exempel när den föregående körningen fortfarande höll jobbets lås |

### Databaser

OneUptimes egna PostgreSQL, ClickHouse och Valkey. `db.system.name` namnger databasen, och `db.pool.role` PostgreSQL-poolen: `primary` eller `replica`.

| Mätvärde | Typ | Enhet | Attribut | Vad det mäter |
| --- | --- | --- | --- | --- |
| `db.client.operation.count` | Räknare | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Körda frågor och kommandon |
| `db.client.operation.duration` | Histogram | `ms` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Hur lång tid var och en tog |
| `db.client.error.count` | Räknare | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `error.type` | Frågor och pooloperationer som misslyckades, efter `error.type` |
| `db.client.slow_query.count` | Räknare | `1` | `db.system.name`, `cause` | Frågor som var långsammare än tröskeln för långsamma frågor, efter `cause`: `database`, eller processens egen `event_loop` |
| `db.client.lock_contention.count` | Räknare | `1` | `db.system.name`, `db.response.status_code` | Överskridna tidsgränser för lås (55P03) och dödlägen (40P01) i PostgreSQL |
| `db.client.timeout.count` | Räknare | `1` | `db.system.name`, `reason` | Frågor, och väntan på en anslutning, som överskred tidsgränsen |
| `db.client.connection.count` | Gauge | `1` | `db.system.name`, `db.pool.role`, `state` | PostgreSQL-anslutningar i varje pool, efter `state`: `used`, `idle`, eller `pending` för en fråga som väntar på en |
| `oneuptime.db.read_replica.read.count` | Räknare | `1` | `db.system.name`, `outcome` | Läsningar som läsrepliken betjänade, eller som stannade på primären, efter `outcome` |
| `oneuptime.db.queue_job_connections.running` | Gauge | `1` | — | PostgreSQL-anslutningar som bakgrundsjobb håller just nu, inom sin andel av poolen |
| `oneuptime.db.queue_job_connections.waiting` | Gauge | `1` | — | Bakgrundsjobb som just nu väntar på en PostgreSQL-anslutning ur sin andel |

### Valkey, cacher och lås

This release records the reconnections to Valkey and whether it is connected, the lookups of the cache every server shares, and the locks and permits, and not yet the in-memory caches' lookups and `oneuptime.cache.eviction.count`. `oneuptime.cache.rule_set.generation.count` stays empty: a Rust server keeps no project's rules between the incidents and alerts it creates, reading them each time, so no generation of them starts.

| Mätvärde | Typ | Enhet | Attribut | Vad det mäter |
| --- | --- | --- | --- | --- |
| `oneuptime.redis.reconnect.count` | Räknare | `1` | `redis.client` | Återanslutningar till Valkey, efter `redis.client`: `primary`, `bullmq` för köerna, `bullmq-fail-fast` för jobb som läggs till utanför ett köjobb och som avvisas medan köernas Valkey inte går att nå, eller `job-data` för de data som köade jobb läser från en separat Valkey för köerna |
| `oneuptime.redis.connected` | Gauge | `1` | `redis.client` | `1` medan klienten är ansluten till Valkey, `0` medan den inte är det |
| `oneuptime.cache.request.count` | Räknare | `1` | `cache.tier`, `outcome` | Cacheuppslag, efter `cache.tier` och `outcome`: `hit`, `miss` eller `error` |
| `oneuptime.cache.eviction.count` | Räknare | `1` | `cache.tier`, `reason` | Poster som en cache i minnet släppte eller avvisade, efter `reason` |
| `oneuptime.cache.rule_set.generation.count` | Räknare | `1` | `scope`, `cause` | Gånger som de regler som hålls för projekten ändrades, så att varje process läste in dem igen |
| `oneuptime.semaphore.acquire.count` | Räknare | `1` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Försök att ta ett lås eller ett tillstånd som delas via Valkey, efter `outcome` |
| `oneuptime.semaphore.acquire.duration` | Histogram | `ms` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Hur lång tid varje försök tog |
| `oneuptime.semaphore.lock_lost.count` | Räknare | `1` | `semaphore.kind`, `semaphore.namespace` | Lås och tillstånd som förlorades innan de släpptes |

### Node.js-processer

Varje OneUptime-process registrerar dessa. I Prometheus-formatet har `process.runtime.nodejs.eventloop.lag` en etikett `quantile` i stället för ett eget attribut: `mean`, `p99` eller `max`.

| Mätvärde | Typ | Enhet | Attribut | Vad det mäter |
| --- | --- | --- | --- | --- |
| `process.runtime.nodejs.eventloop.lag` | Gauge | `ms` | `quantile` | Hur sent händelseloopen körde det som stod på tur, sedan senaste avläsningen: det första talet att läsa när OneUptime är långsamt |
| `process.runtime.nodejs.eventloop.utilization` | Gauge | `1` | — | Andelen av tiden som händelseloopen var upptagen sedan senaste avläsningen, från 0 till 1 |
| `process.runtime.nodejs.cpu.utilization` | Gauge | `1` | — | Andelen av en CPU-kärna som processen använde sedan senaste avläsningen; över 1 på flera kärnor |
| `process.runtime.nodejs.memory.heap.used` | Gauge | `By` | — | JavaScript-heap som används |
| `process.runtime.nodejs.memory.heap.total` | Gauge | `By` | — | Allokerad JavaScript-heap |
| `process.runtime.nodejs.memory.heap.limit` | Gauge | `By` | — | Den största heap som processen får använda |
| `process.runtime.nodejs.memory.heap.utilization` | Gauge | `1` | — | Heap som används, som andel av den gränsen, från 0 till 1 |
| `process.runtime.nodejs.memory.rss` | Gauge | `By` | — | Allt minne som processen håller |
| `process.runtime.nodejs.memory.external` | Gauge | `By` | — | Minne för objekt utanför heapen som JavaScript-objekt håller |
| `process.runtime.nodejs.memory.array_buffers` | Gauge | `By` | — | Minne för buffertar, inklusive Node.js egna |
| `process.runtime.nodejs.gc.duration` | Histogram | `ms` | `gc.type` | Hur länge varje skräpsamling pausade processen, efter `gc.type` |
| `process.runtime.nodejs.active_resources` | Gauge | `1` | — | Handtag och begäranden som håller processen igång: socketar, timers, filer |
| `process.runtime.nodejs.uptime` | Gauge | `s` | — | Hur länge processen har körts |

### Hälsokontroller, loggar och fel

This release records the answers to the status checks and the lines OneUptime logs, and not yet the errors it met: `oneuptime.fault.count`. It sends no log lines over OTLP yet, so it records none of `otel.sdk.processor.log.processed`, `otel.sdk.processor.log.queue.size` and `otel.sdk.processor.log.queue.capacity`.

| Mätvärde | Typ | Enhet | Attribut | Vad det mäter |
| --- | --- | --- | --- | --- |
| `status.check.success` | Räknare | `1` | — | Svar på `/status` |
| `status.ready.success` | Räknare | `1` | — | Svar på `/status/ready` som sa redo |
| `status.ready.failed` | Räknare | `1` | — | Svar på `/status/ready` som sa inte redo |
| `status.live.success` | Räknare | `1` | — | Svar på `/status/live` som sa levande |
| `status.live.failed` | Räknare | `1` | — | Svar på `/status/live` som sa inte levande |
| `status.dependency.check.count` | Räknare | `1` | `dependency`, `outcome` | Svar på `/status/database`, `/status/analytics-database` och `/status/global-cache`, efter `dependency` och `outcome` |
| `oneuptime.log.count` | Räknare | `1` | `severity` | Rader som OneUptime loggade, efter `severity` |
| `oneuptime.fault.count` | Räknare | `1` | `error.class`, `error.type` | Fel som OneUptime stötte på, efter `error.class` och `error.type`, även de som hålls utanför dess lista ”Problem” |
| `otel.sdk.processor.log.processed` | Räknare | `1` | `error.type` | Loggrader som skickats över OTLP; `error.type` säger `queue_full` eller `export_failed` för de som gick förlorade |
| `otel.sdk.processor.log.queue.size` | Gauge | `1` | — | Loggrader som väntar på att skickas |
| `otel.sdk.processor.log.queue.capacity` | Gauge | `1` | — | Det största antal rader som den kön rymmer innan den kastar nya |

### Intagning av telemetri

De loggar, mätvärden, spår och resten som OneUptime tar emot för sina projekt. `telemetry.signal` är sorten, till exempel `logs` eller `traces`, och `telemetry.surface` hur den kom in: OTLP, en kompatibel slutpunkt, en uppladdning. This release records the requests each route and protocol takes in, the MQTT clients connected, the records kept and dropped, the rows written to ClickHouse, the batches the write-ahead log hands on and what it holds, and the telemetry writer's work; decoded sizes are those of OTLP's own payloads, over HTTP and gRPC. Of the requests and batches refused, it counts those refused for their key, a budget or the telemetry queue, those over OTLP's size, the publishes MQTT drops, those answered while ingestion is switched off and the batches ClickHouse refuses once they were taken in. The rows waiting to be written are those still in memory: once in the write-ahead log on disk, they are counted in the bytes waiting until ClickHouse has them. A Rust server decodes each payload while it answers its request and keeps none waiting in a queue, so it records none of `oneuptime.telemetry.body_store.operation.count`, `oneuptime.telemetry.body_store.operation.duration`, `oneuptime.telemetry.body_store.bytes`, `oneuptime.telemetry.decode_budget.wait.duration`, `oneuptime.telemetry.decode_budget.inflight_bytes` and `oneuptime.telemetry.decode_budget.waiting`. It refuses a write when its buffer is full rather than holding it, so it records no `oneuptime.telemetry.fanin.capacity_waiters`, and it keeps no address or user a scrub rule hid for Security Events, so it records neither `oneuptime.security.address_vault.write.count` nor `oneuptime.security.user_vault.write.count`.

| Mätvärde | Typ | Enhet | Attribut | Vad det mäter |
| --- | --- | --- | --- | --- |
| `telemetry.ingest.request.count` | Räknare | `1` | `telemetry.signal`, `telemetry.surface`, `outcome`, `drop.reason` | Intagningsbegäranden, efter `outcome`: `accepted`, `rejected` eller `error` |
| `telemetry.ingest.request.duration` | Histogram | `ms` | `telemetry.signal`, `telemetry.surface`, `outcome` | Hur lång tid varje begäran tog att besvara |
| `telemetry.ingest.request.payload.size` | Histogram | `By` | `telemetry.signal`, `telemetry.surface` | Storleken på varje begärans body som den kom, innan den dekomprimeras |
| `telemetry.ingest.bytes` | Räknare | `By` | `telemetry.signal`, `telemetry.surface` | Mottagna byte, innan de dekomprimeras |
| `telemetry.ingest.decoded.bytes` | Räknare | `By` | `telemetry.signal` | Lästa byte, när de har dekomprimerats och avkodats |
| `telemetry.ingest.decoded.size` | Histogram | `By` | `telemetry.signal` | Storleken på varje nyttolast, när den har dekomprimerats och avkodats |
| `telemetry.ingest.records` | Räknare | `1` | `telemetry.signal` | Mottagna poster: loggrader, spans, mätpunkter och resten |
| `telemetry.ingest.persisted.rows` | Räknare | `1` | `db.collection.name` | Rader som skrivits till ClickHouse, efter `db.collection.name`, tabellen |
| `telemetry.ingest.persisted.bytes` | Räknare | `By` | `db.collection.name` | Byte som skrivits till ClickHouse |
| `telemetry.ingest.rejected.count` | Räknare | `1` | `telemetry.signal`, `telemetry.surface`, `reason` | Begäranden och batcher som avvisades, sorterades bort vid hög last eller kastades innan de lagrades, efter `reason` |
| `oneuptime.telemetry.ingest.dropped.count` | Räknare | `1` | `telemetry.signal`, `oneuptime.drop_filter.action`, `oneuptime.project.id`, `oneuptime.drop_filter.id` | Poster som ett projekts drop-filter kasserade, efter projekt och filter: en serie för varje filter som kastar |
| `oneuptime.telemetry.mqtt.active_connections` | Upp-/nedräknare | `1` | — | MQTT-klienter som är anslutna just nu |
| `oneuptime.telemetry.fanin.flush.count` | Räknare | `1` | `db.collection.name`, `outcome` | Batcher som skrivits till ClickHouse, eller lämnats till telemetry writer, efter `outcome` |
| `oneuptime.telemetry.fanin.flush.duration` | Histogram | `ms` | `db.collection.name`, `outcome` | Hur lång tid varje batch tog att skriva |
| `oneuptime.telemetry.fanin.batch.rows` | Histogram | `1` | `db.collection.name` | Rader i varje batch |
| `oneuptime.telemetry.fanin.batch.bytes` | Histogram | `By` | `db.collection.name` | Storleken på varje batch |
| `oneuptime.telemetry.fanin.retry.count` | Räknare | `1` | `db.collection.name`, `oneuptime.fanin.held` | Batcher som skrevs igen efter ett övergående fel |
| `oneuptime.telemetry.fanin.too_many_partitions.rows` | Räknare | `1` | `db.collection.name` | Rader som ClickHouse avvisade för att de hamnade i för många partitioner, och som skrevs igen en och en |
| `oneuptime.telemetry.fanin.buffered_rows` | Gauge | `1` | `db.collection.name` | Rader som just nu väntar på att skrivas |
| `oneuptime.telemetry.fanin.pending_bytes` | Gauge | `By` | — | Byte som väntar just nu, eller som skrivs |
| `oneuptime.telemetry.fanin.active_inserts` | Gauge | `1` | — | Batcher som skrivs just nu |
| `oneuptime.telemetry.fanin.capacity_waiters` | Gauge | `1` | — | Skrivningar som just nu väntar på plats i bufferten |
| `oneuptime.telemetry.writer.request.count` | Räknare | `1` | `db.collection.name`, `outcome` | Batcher som telemetry writer tog emot, efter `outcome` |
| `oneuptime.telemetry.writer.request.duration` | Histogram | `ms` | `db.collection.name`, `outcome` | Hur lång tid den tog på sig för var och en |
| `oneuptime.telemetry.writer.shed.count` | Räknare | `1` | — | Batcher som telemetry writer avvisade med 429 för att den var full |
| `oneuptime.telemetry.writer.forward.bytes` | Räknare | `By` | `db.collection.name`, `encoding` | Byte som de andra poddarna skickade till telemetry writer, efter `encoding`: `raw` eller `gzip` |
| `oneuptime.telemetry.writer.forward.splits.count` | Räknare | `1` | `db.collection.name` | Batcher som var för stora för telemetry writer och delades i två |
| `oneuptime.telemetry.writer.inflight` | Gauge | `1` | — | Batcher som telemetry writer skriver just nu |
| `oneuptime.telemetry.writer.inflight_bytes` | Gauge | `By` | — | Byte som den skriver just nu |
| `oneuptime.telemetry.body_store.operation.count` | Räknare | `1` | `operation`, `outcome` | Nyttolaster som lagras, läses och tas bort medan de väntar i en kö, efter `operation` och `outcome` |
| `oneuptime.telemetry.body_store.operation.duration` | Histogram | `ms` | `operation` | Hur lång tid var och en tog |
| `oneuptime.telemetry.body_store.bytes` | Räknare | `By` | `operation` | Byte som lagrats och lästs, efter `operation` |
| `oneuptime.telemetry.decode_budget.wait.duration` | Histogram | `ms` | — | Hur länge ett jobb väntade på minne för att avkoda sin nyttolast |
| `oneuptime.telemetry.decode_budget.inflight_bytes` | Gauge | `By` | — | Minne som nyttolaster under avkodning håller just nu |
| `oneuptime.telemetry.decode_budget.waiting` | Gauge | `1` | — | Jobb som just nu väntar på det minnet |
| `oneuptime.security.address_vault.write.count` | Räknare | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.address_vault.outcome` | Adresser som en rensningsregel dolde och som sparades för Säkerhetshändelser, efter utfall |
| `oneuptime.security.user_vault.write.count` | Räknare | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.user_vault.outcome` | Användare som en rensningsregel dolde och som sparades för Säkerhetshändelser, efter utfall |

### Sonder

Sonderna registrerar dessa, utom mätvärdena `probe.scheduling.*`, `probe.dispatch.lag` och `probe.monitor_test.wait`, som registreras av de `app`-servrar som delar ut sondernas arbete.

| Mätvärde | Typ | Enhet | Attribut | Vad det mäter |
| --- | --- | --- | --- | --- |
| `probe.monitor.check.count` | Räknare | `1` | `monitor.type`, `outcome` | Körda monitorkontroller, efter `monitor.type` och `outcome` |
| `probe.monitor.check.duration` | Histogram | `ms` | `monitor.type`, `outcome` | Hur lång tid varje kontroll tog |
| `probe.monitor.check.overlap.count` | Räknare | `1` | `monitor.type`, `outcome` | Monitorer som delades ut igen medan en kontroll av dem fortfarande pågick, efter `outcome`: `deferred` eller `superseded` |
| `probe.network_device.poll.count` | Räknare | `1` | `poll_mode`, `outcome` | Pollningar av nätverksenheter, efter `poll_mode` (`ping` eller `snmp`) och `outcome` |
| `probe.network_device.poll.duration` | Histogram | `ms` | `poll_mode`, `outcome` | Hur lång tid varje pollning tog |
| `probe.network_device.poll.slots.in_use` | Gauge | `1` | — | Pollningar av nätverksenheter som pågår just nu |
| `probe.network_device.poll.slots.capacity` | Gauge | `1` | — | Det högsta antal som får köras samtidigt (`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`) |
| `probe.network_device.poll.slots.waiting` | Gauge | `1` | — | Pollningar som just nu väntar på en ledig plats |
| `probe.certificate_revocation.cache.lookup.count` | Räknare | `1` | `cache`, `result` | Uppslag i cacherna för certifikatåterkallelse, efter `cache` (`ocsp` eller `crl`) och `result` |
| `probe.certificate_revocation.crl_cache.size` | Gauge | `1` | — | Listor över återkallade certifikat som hålls just nu |
| `probe.certificate_revocation.crl_cache.bytes` | Gauge | `By` | — | Minnet de tar, begränsat till `PROBE_CRL_CACHE_MAX_MB` |
| `probe.ingest.batch.count` | Räknare | `1` | `outcome` | Batcher med kontrollresultat som skickats till OneUptime, efter `outcome` |
| `probe.ingest.batch.duration` | Histogram | `ms` | `outcome` | Hur lång tid varje batch tog att skicka |
| `probe.ingest.batch.size` | Histogram | `1` | `outcome` | Kontrollresultat i varje batch |
| `probe.ingest.batch.bytes` | Räknare | `By` | `outcome` | Skickade byte |
| `probe.ingest.dropped.count` | Räknare | `1` | `reason` | Kontrollresultat som avvisades eller aldrig levererades, efter `reason` |
| `probe.ingest.queue.size` | Gauge | `1` | — | Kontrollresultat som just nu väntar på att skickas |
| `probe.ingest.queue.bytes` | Gauge | `By` | — | Byte som väntar just nu |
| `probe.network_device.ingest.batch.count` | Räknare | `1` | `outcome` | Batcher med pollningsresultat som skickats till OneUptime, efter `outcome` |
| `probe.network_device.ingest.batch.duration` | Histogram | `ms` | `outcome` | Hur lång tid varje batch tog att skicka |
| `probe.network_device.ingest.batch.size` | Histogram | `1` | `outcome` | Pollningsresultat i varje batch |
| `probe.network_device.ingest.batch.bytes` | Räknare | `By` | `outcome` | Skickade byte |
| `probe.network_device.ingest.dropped.count` | Räknare | `1` | `reason` | Pollningsresultat som avvisades eller aldrig levererades, efter `reason` |
| `probe.network_device.ingest.queue.size` | Gauge | `1` | — | Pollningsresultat som just nu väntar på att skickas |
| `probe.network_device.ingest.queue.bytes` | Gauge | `By` | — | Byte som väntar just nu |
| `probe.synthetic.slots.running` | Gauge | `1` | — | Kontroller av syntetiska monitorer som körs just nu |
| `probe.synthetic.slots.waiting` | Gauge | `1` | — | Kontroller av syntetiska monitorer som just nu väntar på en ledig plats |
| `probe.synthetic.rejected.count` | Räknare | `1` | `reason` | Kontroller av syntetiska monitorer som avvisades för att kön var full |
| `probe.traceroute.skipped.count` | Räknare | `1` | — | Traceroutes efter en misslyckad kontroll som hoppades över för att för många redan pågick |
| `probe.scheduling.waiting` | Gauge | `1` | `lane` | Sondernas begäranden om arbete som just nu väntar på en ledig plats på den här `app`-servern, efter `lane`: `work` eller `monitor-tests` |
| `probe.scheduling.running` | Gauge | `1` | `lane` | Sondernas begäranden om arbete som körs just nu på den här `app`-servern |
| `probe.scheduling.slot_wait` | Histogram | `ms` | `lane` | Hur länge varje sondbegäran väntade på en ledig plats |
| `probe.scheduling.refused.count` | Räknare | `1` | `lane`, `reason` | Sondbegäranden som fick svaret upptagen, efter `reason`: `queue-full` eller `waited-too-long` |
| `probe.scheduling.reconnect.count` | Räknare | `1` | `lane` | Svar som bad en sond att ansluta igen eftersom begäranden väntade på en ledig plats på den här `app`-servern, så att dess nästa begäranden kan nå en server med utrymme, efter `lane` |
| `probe.dispatch.lag` | Histogram | `ms` | — | Hur sent varje monitor lämnades till sin sond, räknat från när den skulle köras: ett helt intervall eller mer är en överhoppad kontroll |
| `probe.monitor_test.wait` | Histogram | `ms` | — | Hur länge varje körning av ”Testa monitor” väntade på en sond |

### Aviseringar och jour

Vad varje mätvärde `notification.*` räknar, och värdena för dess attribut, finns på [Mätvärden för aviseringsleverans](/docs/self-hosted/notification-delivery-metrics).

This release records the incidents, alerts and episodes that call for notifications, the notifications handed to providers and how the providers said they ended, the on-call policies that could not start and the maintenance events that could not move on time, the on-call shift reminders and calendar feeds, and not yet how long after their trigger or the time they were due they went out: `notification.time_to_send` and `notification.send.lag`. `oneuptime.create_chain.unfinished_at_shutdown.count` stays empty: before a Rust server answers a create, it has run the record's rules, written its on-call policies' runs and queued the job that opens its channels, which runs even if that server stops, so nothing a create sets off is lost when a server stops. A post into a Slack, Microsoft Teams, Mattermost or Matrix channel is counted but not timed, and an on-call page sent to a custom channel does not say which channel it went to.

| Mätvärde | Typ | Enhet | Attribut | Vad det mäter |
| --- | --- | --- | --- | --- |
| `notification.trigger.count` | Räknare | `1` | `notification.trigger.type`, `notification.trigger.source`, `monitor.type` | Skapade incidenter, larm och episoder som aviserar personer |
| `notification.send.count` | Räknare | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Aviseringar som lämnats till en leverantör, efter `outcome`: `success`, `failure` eller `not_sent` |
| `notification.send.duration` | Histogram | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Hur lång tid leverantören tog på sig att ta emot var och en |
| `notification.time_to_send` | Histogram | `ms` | `notification.channel`, `notification.page.start`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Hur länge efter sin utlösare en jourutlarmning nådde sin leverantör |
| `notification.send.lag` | Histogram | `ms` | `notification.channel`, `notification.schedule`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Hur länge efter förfallotiden en senare skickad avisering nådde sin leverantör |
| `notification.delivery.count` | Räknare | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Hur de aviseringar som leverantörerna tog emot slutade, så som de rapporterar det |
| `notification.delivery.duration` | Histogram | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Hur länge efter att leverantören tog emot den varje avisering slutade |
| `oneuptime.on_call.policy_start.failure.count` | Räknare | `1` | `on_call.page.role`, `notification.trigger.type` | Jourpolicyer som en ny incident, ett nytt larm eller en ny episod skulle larma ut via men som inte kunde starta, så att ingen larmades ut |
| `oneuptime.create_chain.unfinished_at_shutdown.count` | Räknare | `1` | `notification.trigger.type` | Incidenter, larm och episoder vars regler, utlarmningar och kanaler fortfarande pågick när en server stannade |
| `oneuptime.scheduled_maintenance.state_change.failure.count` | Räknare | `1` | `scheduled_maintenance.state_change` | Underhållshändelser som inte kunde starta eller avslutas i tid; var och en försöks igen |
| `oncall_shift_reminders` | Räknare | `1` | `oneuptime.oncall_shift_reminder.outcome` | Jourpasspåminnelser och meddelanden om ändringar, efter utfall |
| `oncall_calendar_render_duration_ms` | Histogram | `ms` | `oneuptime.oncall_calendar.feed_kind` | Hur lång tid ett jourkalenderflöde tog att bygga |
| `oncall_calendar_render_events` | Histogram | `1` | `oneuptime.oncall_calendar.feed_kind` | Händelser i varje byggt kalenderflöde |

### Liveuppdateringar

De sidor som personer har öppna följer posterna de visar genom liveuppdateringar.

This release records the pages connected and what they follow, the requests to follow records, the connections by transport, the changes queued, told and dropped, and how long a write waited to learn who could read its records before it. `oneuptime.realtime.cluster.rpc.duration` and `oneuptime.realtime.cluster.rpc.timeout.count` stay empty: a Rust server does not look for the pages listening on the other servers. It sends each change to them all, and each tells its own pages; before a write that may take a record away from someone, it asks them all who among their own pages could read it.

| Mätvärde | Typ | Enhet | Attribut | Vad det mäter |
| --- | --- | --- | --- | --- |
| `oneuptime.realtime.connections.active` | Gauge | `1` | — | Webbläsare som är anslutna just nu |
| `oneuptime.realtime.rooms.active` | Gauge | `1` | — | Typer av poster som de följer just nu |
| `oneuptime.realtime.pending_events` | Gauge | `1` | — | Ändringar som just nu väntar på att skickas |
| `oneuptime.realtime.join.count` | Räknare | `1` | `oneuptime.realtime.outcome` | Begäranden om att följa poster, efter utfall |
| `oneuptime.realtime.connection.count` | Räknare | `1` | `oneuptime.realtime.transport` | Anslutningar för liveuppdateringar, efter den transport de öppnades med (`websocket`, `polling`), och long polling-anslutningar som gick över till WebSocket (`upgraded`) |
| `oneuptime.realtime.event.count` | Räknare | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Ändringar som köats, skickats eller kastats, efter tabell, typ av ändring och utfall |
| `oneuptime.realtime.cluster.rpc.duration` | Histogram | `ms` | `oneuptime.realtime.outcome` | Hur lång tid servrarna tog på sig att få veta av varandra vem som följer en ändring |
| `oneuptime.realtime.cluster.rpc.timeout.count` | Räknare | `1` | — | Av dem, de som överskred tidsgränsen |
| `oneuptime.realtime.before_write.decision.duration` | Histogram | `ms` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Hur länge en ändring väntade på att få veta vem som får läsa de poster den rör |
| `oneuptime.realtime.before_write.decision.skipped.count` | Räknare | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type` | Ändringar för vilka ingens läsbehörighet behövde kontrolleras |

### Arbetsflöden, runbooks, Runnern och AI

This release records the workflow runs and components, the runbook runs and steps, the calls to AI models and the tools OneUptime AI and its MCP server ran, and not yet the jobs a runner ran, which a runner records itself: `oneuptime.runner.job.count`, `oneuptime.runner.job.duration` and `oneuptime.runner.job.active`.

| Mätvärde | Typ | Enhet | Attribut | Vad det mäter |
| --- | --- | --- | --- | --- |
| `oneuptime.workflow.run.count` | Räknare | `1` | `outcome`, `mode` | Körningar av arbetsflöden, efter `outcome` och `mode` |
| `oneuptime.workflow.run.duration` | Histogram | `ms` | `outcome`, `mode` | Hur lång tid varje körning tog |
| `oneuptime.workflow.component.count` | Räknare | `1` | `workflow.component.id`, `outcome` | Körda arbetsflödeskomponenter, efter `workflow.component.id` och `outcome` |
| `oneuptime.workflow.component.duration` | Histogram | `ms` | `workflow.component.id`, `outcome` | Hur lång tid var och en tog |
| `oneuptime.runbook.execution.count` | Räknare | `1` | `outcome` | Körningar av runbooks, efter `outcome` |
| `oneuptime.runbook.execution.duration` | Histogram | `ms` | `outcome` | Hur lång tid var och en tog |
| `oneuptime.runbook.step.count` | Räknare | `1` | `runbook.step.type`, `outcome` | Körda runbook-steg, efter `runbook.step.type` och `outcome` |
| `oneuptime.runbook.step.duration` | Histogram | `ms` | `runbook.step.type`, `outcome` | Hur lång tid varje steg tog |
| `oneuptime.runner.job.count` | Räknare | `1` | `job.kind`, `job.subtype`, `outcome` | Jobb som en Runner körde, efter `job.kind` (`runbook` eller `code_fix`) och `outcome` |
| `oneuptime.runner.job.duration` | Histogram | `ms` | `job.kind`, `job.subtype`, `outcome` | Hur lång tid varje jobb tog |
| `oneuptime.runner.job.active` | Upp-/nedräknare | `1` | `job.kind` | Jobb som körs just nu på en Runner |
| `gen_ai.client.operation.count` | Räknare | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Anrop till en AI-modell, efter leverantör, modell och `outcome` |
| `gen_ai.client.operation.duration` | Histogram | `ms` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Hur lång tid varje anrop tog |
| `gen_ai.client.token.usage` | Räknare | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.token.type` | Använda tokens, efter leverantör, modell och `gen_ai.token.type` |
| `oneuptime.ai.tool.call.count` | Räknare | `1` | `ai.tool.name`, `outcome` | Verktyg som OneUptime AI körde, efter `ai.tool.name` och `outcome` |
| `oneuptime.ai.tool.call.duration` | Histogram | `ms` | `ai.tool.name`, `outcome` | Hur lång tid var och en tog |
| `oneuptime.mcp.tool.call.count` | Räknare | `1` | `mcp.tool.name`, `outcome` | Verktygsanrop som OneUptimes MCP-server besvarade, efter `mcp.tool.name` och `outcome` |
| `oneuptime.mcp.tool.call.duration` | Histogram | `ms` | `mcp.tool.name`, `outcome` | Hur lång tid var och en tog |

### Inloggningar, gränser, fakturering och integrationer

This release records the sign-in attempts, the requests the rate limits refused and the integrations a minute's run left due for a read, and not yet `oneuptime.license.sync.count`, `oneuptime.billing.webhook.count`, `oneuptime.billing.metered_report.count`, `oneuptime.billing.metered_report.pass.count`, `oneuptime.billing.metered_report.pass.duration`, `oneuptime.billing.metered_report.pass.projects_left` and `oneuptime.marketplace.usage_report.count`.

| Mätvärde | Typ | Enhet | Attribut | Vad det mäter |
| --- | --- | --- | --- | --- |
| `oneuptime.auth.attempt.count` | Räknare | `1` | `auth.method`, `outcome` | Inloggningsförsök, efter `auth.method` och `outcome` |
| `oneuptime.rate_limit.rejected.count` | Räknare | `1` | `rate_limit.scope`, `rate_limit.granularity` | Begäranden som avvisades av en hastighetsgräns, efter `rate_limit.scope` |
| `oneuptime.rate_limit.unavailable.count` | Räknare | `1` | — | Kontroller av hastighetsgränser som inte kunde köras för att Valkey inte svarade |
| `oneuptime.connection_read.due_unclaimed` | Histogram | `1` | `connection.kind`, `reason` | Integrationer som stod på tur för en schemalagd läsning som en minuts körning lämnade till nästa, efter `connection.kind` och `reason` |
| `oneuptime.license.sync.count` | Räknare | `1` | `outcome` | Kontroller av Enterprise-licensen, efter `outcome` |
| `oneuptime.billing.webhook.count` | Räknare | `1` | `billing.event.type`, `outcome` | Hanterade händelser från faktureringsleverantören, efter `billing.event.type` och `outcome` |
| `oneuptime.billing.metered_report.count` | Räknare | `1` | `billing.product`, `outcome` | Användningsrapporter som skickats till faktureringen, efter `billing.product` och `outcome` |
| `oneuptime.billing.metered_report.pass.count` | Räknare | `1` | `event` | Genomgångar av den dagliga användningsrapporten över alla projekt, efter `event`: `started` eller `finished` |
| `oneuptime.billing.metered_report.pass.duration` | Histogram | `s` | — | Hur lång tid en genomgång tog |
| `oneuptime.billing.metered_report.pass.projects_left` | Gauge | `1` | — | Projekt som den pågående genomgången ännu inte har rapporterat |
| `oneuptime.marketplace.usage_report.count` | Räknare | `1` | `marketplace.provider`, `outcome` | Användningsrapporter som skickats till en molnmarknadsplats, efter `marketplace.provider` och `outcome` |

## Felsökning

:::details Ingenting kommer fram
Kontrollera att både slutpunkten och headers, eller `none`, är angivna, och på Docker Compose att varje tjänsts reglage `DISABLE_TELEMETRY_FOR_*` är `false`. Starta sedan om OneUptime. När det startar loggar det en varning när det inte kan läsa en header, eller när det inte skickar något, och säger varför.
:::

:::details ”Övervaka den här OneUptime” är påslaget, och ingenting kommer fram
Dess sida i administratörspanelen säger varför när den kan avgöra det: miljön anger en egen slutpunkt, som tjänsterna skickar till i stället; `DISABLE_TELEMETRY_INGESTION` är `true`, så den här servern tar inte emot någon telemetri; eller projektets intagningsnyckel har tagits bort, inaktiverats eller har gått ut, och att slå av och på reglaget igen skapar en ny. En global sond börjar skicka vid sin nästa incheckning hos OneUptime, inom en minut.
:::

:::details Mätvärdesporten svarar inte
OneUptime loggar en rad som säger varför när det startar: inställningen är inte en port, en annan process håller porten, eller tjänstens egen telemetri är avstängd. På Docker Compose publiceras inte porten: skrapa den från OneUptimes Docker-nätverk, och en sonds på `127.0.0.1` på dess server.
:::

:::details Ingen ServiceMonitor eller PrometheusRule skapades
Klustret har inga CRD:er för Prometheus Operator, och anteckningarna som `helm install` skrev ut säger det. Installera Prometheus Operator, som kube-prometheus-stack installerar, och kör sedan `helm upgrade` igen.
:::

:::details Prometheus skrapar inte ServiceMonitor
Din Prometheus väljer ServiceMonitors och regler efter deras etiketter. Lägg dess etikett i `metrics.serviceMonitor.labels` och `metrics.prometheusRule.labels`, till exempel `release: kube-prometheus-stack`.
:::

:::details Ett antal växer bara i ett OneUptime-projekt
Mätvärdena kommer som löpande summor. Sätt mätvärdenas temporalitet till `delta`, som i [Ett OneUptime-projekt](#ett-oneuptime-projekt).
:::

## Nästa steg

:::cards
- [Mätvärden för aviseringsleverans](/docs/self-hosted/notification-delivery-metrics): Vad aviseringsmätvärdena räknar, och SLO:er att sätta på dem.
- [PromQL](/docs/telemetry/promql): Rita diagram över och fråga efter vilket som helst av de här mätvärdena i ett projekt.
- [Metrikövervakning](/docs/monitor/metrics-monitor): Larma på vilket som helst av dem.
- [Arkitektur](/docs/self-hosted/architecture): Tjänsterna de kommer från.
:::
