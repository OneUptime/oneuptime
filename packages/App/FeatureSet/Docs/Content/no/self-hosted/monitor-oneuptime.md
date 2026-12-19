# Overvåk OneUptime

OneUptime registrerer hvordan det har det mens det kjører: forespørslene det svarer på, jobbene det legger i kø og kjører, databasene, hendelsesløkken, telemetrien det tar imot og varslingene det sender, med traces og logger fra det samme arbeidet. Send dem til et OneUptime-prosjekt, en OpenTelemetry Collector, Datadog, eller Prometheus og Grafana, så ser du en treg kø eller en jobb som feiler, før de som er avhengige av OneUptime, gjør det.

:::cards
- [Send den til denne OneUptime](#send-den-til-denne-oneuptime): Én bryter i Admin Dashboard, med et prosjekt, et dashbord og varsler.
- [Slå den på](#slå-den-på): Innstillingene til eksportøren, og bryteren til hver Docker Compose-tjeneste.
- [Hvor du sender den](#hvor-du-sender-den): Et OneUptime-prosjekt, en collector, Datadog, Prometheus.
- [Varsler å begynne med](#varsler-å-begynne-med): Sju varsler, hvert med sin spørring.
- [Målingene](#målingene): Hver måling, med enhet og attributter.
:::

## Slik fungerer det

```mermaid title="To veier ut"
flowchart TB
    oneuptime["OneUptimes tjenester:<br/>app, worker, sonder, runner"]
    otlp["OTLP over HTTP:<br/>traces, målinger, logger"]
    scrape["/metrics på en port<br/>i hver tjeneste"]
    backend["Et OneUptime-prosjekt,<br/>en collector, Datadog,<br/>Prometheus"]
    prometheus["Prometheus,<br/>deretter Grafana"]
    oneuptime -->|"sender"| otlp
    otlp --> backend
    oneuptime -->|"eksponerer"| scrape
    prometheus -->|"skraper"| scrape
```

OneUptime sender tracene, målingene og loggene sine over OTLP til endepunktet du angir, og kan også eksponere de samme målingene i Prometheus-formatet, slik at en Prometheus kan skrape dem. Bruk den ene, eller begge: De leser de samme målingene.

## Før du begynner

- **Send den til en annen OneUptime hvis du kan.** OneUptime Cloud, eller en ekstra installasjon, fortsetter å si fra til deg mens denne er treg eller nede. En installasjon som overvåker seg selv, slik [Send den til denne OneUptime](#send-den-til-denne-oneuptime) setter opp, slutter å si fra til noen når den stopper, og mens den er overbelastet, øker dens egen telemetri belastningen.
- **Hold loggnivået på INFO når OneUptime sender til seg selv.** På DEBUG logger OneUptime mens det tar imot telemetri, så loggene det sender til seg selv, lager flere logger, og de igjen enda flere. Bryteren i Admin Dashboard holder loggene det sender, på INFO og over. Med et eget endepunkt som er denne OneUptime, lar du `LOG_LEVEL` i `config.env`, eller `logLevel` i Helm-chartet, stå på `INFO` eller over.
- **Overvåk det også utenfra.** Dets egen telemetri stopper når det stopper. La det sende et heartbeat til OneUptime Cloud, med `SELF_HEARTBEAT_URL` i Docker Compose eller `selfMonitoring.heartbeatUrl` i Helm-chartet, så får du vite når det stopper. Veiledningene for [Docker Compose](/docs/installation/docker-compose) og [Kubernetes og Helm](/docs/installation/kubernetes) forklarer hvordan, under Overvåk OneUptime utenfra.

## Send den til denne OneUptime

På en selvhostet OneUptime sender én bryter telemetrien til et eget prosjekt, uten endringer i `config.env` eller Helm-verdiene, og uten omstart. En hovedadministrator åpner **Admin-dashbord → Innstillinger → Server → Overvåk denne OneUptime**, som linjen **Overvåk OneUptime** nederst på **OneUptime-tilstand** også åpner, og slår på **Send OneUptimes egen telemetri**. Bryteren oppretter disse, eller finner igjen dem den opprettet før:

- Et prosjekt, **OneUptime (this instance)**, som eies av hovedadministratoren som slo den på.
- En Server-[inntaksnøkkel](/docs/telemetry/ingestion-keys) i det, som OneUptimes tjenester sender med.
- Et dashbord, **OneUptime**: forespørsler og 5xx-svar etter rute, jobbene som venter i hver kø, databasens tilkoblinger, hva inntaket tok imot og avviste, hendelsesløkken og minnet til hver tjeneste, og varslingene som ble sendt og som feilet.
- En [målingsmonitor](/docs/monitor/metrics-monitor) for hvert av [varslene nedenfor](#varsler-å-begynne-med) unntatt `OneUptimeMetricsDown`, som leser en serie som bare Prometheus registrerer. Hver av dem åpner et varsel.

I løpet av et minutt begynner hver serverprosess i OneUptime å sende målingene, tracene og loggene sine dit, som tjenesten `api`, og hver global sonde gjør det samme ved sin neste innsjekking, som `probe`. Siden viser hver tjeneste etter hvert som den kommer, med når den sist ga lyd fra seg. Et prosjekts sonder, Runneren og ingressen sender ingenting dit.

Mens bryteren er på:

- **Tjenestenes egne brytere viker.** En `DISABLE_TELEMETRY_FOR_APP` eller `DISABLE_TELEMETRY_FOR_PROBE` satt til `true`, eller en `disableTelemetryCollection` satt til `true` i Helm-chartet, holder ikke lenger telemetrien fra serveren og de globale sondene avslått.
- **Et eget endepunkt går foran.** En tjeneste som har et angitt i miljøet sitt, med `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` eller `openTelemetryExporter.endpoint`, sender dit som før, og ikke til dette prosjektet. Siden sier fra om det.
- **Det biter seg ikke i halen.** Loggene det sender, stopper ved INFO, uansett hva `LOG_LEVEL` sier. Forespørslene som bringer inn dets egen telemetri, blir verken sporet eller logget på DEBUG, og alt det sender, bærer ressursattributtet `oneuptime.self`, satt til `true`.

Slå av bryteren, så slutter hver tjeneste å sende innen et minutt. Prosjektet, dashbordet, monitorene og dataene deres blir værende, og slår du den på igjen, sendes det til det samme prosjektet. Et dashbord eller en monitor du har slettet, opprettes ikke på nytt. Et prosjekt som er slettet, opprettes på nytt med alt som hører til, og en nøkkel som er slettet, slått av eller har utløpt, erstattes.

Prosjektet ligger på den OneUptime det overvåker, så det blir stille når OneUptime stopper. Hold også et heartbeat gående til en annen OneUptime, slik [Før du begynner](#før-du-begynner) sier: Siden viser om det heartbeatet blir besvart. OneUptime Cloud har ingen slik bryter, siden det overvåkes av sitt eget team.

## Slå den på

Pek OneUptime mot et endepunkt som tar imot OTLP over HTTP:

:::tabs
@tab Kubernetes
```yaml
openTelemetryExporter:
  endpoint: https://oneuptime.example.com/otlp
  headers: x-oneuptime-token=YOUR_INGESTION_KEY
```
Hver pod som kjører OneUptimes kode, sender telemetrien:`app`, `worker`, sondene, `nginx`, den globale Runneren og resten. En workload der `disableTelemetryCollection` er `true`, sender ingenting; hver er `false` som standard.
@tab Docker Compose
```bash
OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT=https://oneuptime.example.com/otlp
OPENTELEMETRY_EXPORTER_OTLP_HEADERS=x-oneuptime-token=YOUR_INGESTION_KEY
DISABLE_TELEMETRY_FOR_APP=false
DISABLE_TELEMETRY_FOR_PROBE=false
DISABLE_TELEMETRY_FOR_RUNNER=false
DISABLE_TELEMETRY_FOR_INGRESS=false
```
Angi dem i `config.env`, og kjør deretter `npm start`. Hver tjeneste har sin egen bryter, og hver er `true` i `config.example.env`, så en tjeneste sender ingenting før bryteren dens er `false`.
:::

| Bryter | Docker Compose-tjenestene den dekker |
| --- | --- |
| `DISABLE_TELEMETRY_FOR_APP` | `app`, og `worker`, `critical-worker` og `telemetry-writer` som `docker-compose.scale.yml` legger til |
| `DISABLE_TELEMETRY_FOR_PROBE` | `probe-1` og `probe-2` |
| `DISABLE_TELEMETRY_FOR_RUNNER` | `global-runner`, som kjører runbooks og koderettinger |
| `DISABLE_TELEMETRY_FOR_INGRESS` | `ingress`, nginx-en foran OneUptime |

OneUptime legger selv `/v1/traces`, `/v1/metrics` og `/v1/logs` til endepunktet. Det sender ingenting uten en header: Skriv hver som `name=value`, og skill flere med `;`. For en collector som ikke ber om noen header, for eksempel en OpenTelemetry Collector, Datadog Agent eller Prometheus, setter du headerne til `none`. Ved oppstart logger OneUptime en advarsel når det ikke sender noe, og sier hvorfor.

### Innstillingene

| Docker Compose (`config.env`) | Helm-chart | Hva den gjør |
| --- | --- | --- |
| `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | `openTelemetryExporter.endpoint` | Hvor traces, målinger og logger skal sendes, over OTLP og HTTP |
| `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` | `openTelemetryExporter.headers` | Headerne de skal sendes med, eller `none` |
| — | `openTelemetryExporter.existingSecret.name` | En egen Secret som inneholder headerne, så ingen pod-spesifikasjon gjør det |
| `OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY` | `openTelemetryExporter.metricsTemporality` | `delta` for et OneUptime-prosjekt; tom, løpende summer, for Prometheus og de fleste andre backender |
| `OPENTELEMETRY_TRACES_SAMPLE_RATIO` | `openTelemetryExporter.tracesSampleRatio` | Andelen forespørsler, jobber og planlagte kjøringer som det sendes traces for, fra `0` til `1` |
| `OPENTELEMETRY_PROMETHEUS_PORT` | `metrics.prometheus.port` | Porten til Prometheus-endepunktet: se [Prometheus og Grafana](#prometheus-og-grafana) |

## Hvor du sender den

### Et OneUptime-prosjekt

Send den til et prosjekt på OneUptime Cloud, med `https://oneuptime.com/otlp` som endepunkt, eller på en egen ekstra installasjon. Opprett en Server-[inntaksnøkkel](/docs/telemetry/ingestion-keys) i det prosjektet, og send den som `x-oneuptime-token=YOUR_INGESTION_KEY`. For et prosjekt på denne OneUptime oppretter bryteren i Admin Dashboard prosjektet og nøkkelen for deg: se [Send den til denne OneUptime](#send-den-til-denne-oneuptime).

Sett temporaliteten for målingene til `delta`: Prosjektets diagrammer legger sammen punktene i hvert trinn, så de leser antall og persentiler for et tidsrom nøyaktig bare fra deltaer. Tjenestene vises under **Telemetri**, hver under sitt eget navn. Vis en hvilken som helst måling i et diagram i [Målingsutforsker](/docs/telemetry/metrics-explorer), eller spør etter den med [PromQL](/docs/telemetry/promql), der navnene i [varslene nedenfor](#varsler-å-begynne-med) virker som de er. For å få beskjed oppretter du en [målingsmonitor](/docs/monitor/metrics-monitor) som følger med på et PromQL-uttrykk.

### En OpenTelemetry Collector

En collector tar imot OTLP over HTTP på port 4318, og sender det videre til en hvilken som helst backend som eksportørene dens når:

```yaml title="otel-collector.yaml"
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
```

Sett OneUptimes endepunkt til collectoren, for eksempel `http://otel-collector:4318`, og headerne til `none`.

### Datadog

Datadog Agent tar imot OTLP når receiveren dens er slått på. Start agenten med `DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318`, og med `DD_LOGS_ENABLED=true` og `DD_OTLP_CONFIG_LOGS_ENABLED=true` for loggene. Sett deretter OneUptimes endepunkt til agenten, for eksempel `http://datadog-agent:4318`, og headerne til `none`.

### Prometheus og Grafana

Prometheus leser målingene til OneUptime på én av to måter:

- **Den skraper dem.** Hver OneUptime-tjeneste eksponerer målingene sine i Prometheus-formatet på `/metrics`, på porten som `OPENTELEMETRY_PROMETHEUS_PORT` angir (`metrics.prometheus` i Helm-chartet). Chartet kan legge til en ServiceMonitor, varslene nedenfor og et Grafana-dashbord. Dette krever ikke noe OTLP-endepunkt.
- **OneUptime sender dem.** Start Prometheus 3 med `--web.enable-otlp-receiver`, sett OneUptimes endepunkt til `http://prometheus:9090/api/v1/otlp` og headerne til `none`, og la temporaliteten for målingene stå tom. Prometheus legger da hver målings enhet til i navnet, `http_server_request_duration_milliseconds_bucket` for `http.server.request.duration`, og en måler i `1` slutter på `_ratio`. Etiketten `job` er tjenestens navn. Varslene og dashbordet nedenfor leser de skrapede navnene: Legg til enheten i hvert navn for å lese dem på denne måten.

De skrapede navnene er målingenes navn med `_` for hvert `.`. En teller slutter på `_total`, et histogram er `_bucket`, `_sum` og `_count`, og enheten er ikke med i navnet: `worker.job.count` er `worker_job_count_total`, og `http.server.request.duration` er `http_server_request_duration_bucket`. Attributtene til hver måling er etikettene dens, også med `_` for `.`. `target_info` inneholder tjenestens egne attributter, for eksempel `service_name`. Tellere og histogrammer er løpende summer, uansett hva temporaliteten for målingene sier. Hver måling beholder høyst 5 000 serier i hver tjeneste, slik OTLP-eksporten gjør.

Porten er aldri offentlig. Helm-chartet eksponerer den gjennom en egen ClusterIP-Service for hver workload, `<release>-<workload>-metrics`, som ingen ingress, Gateway-rute eller LoadBalancer eksponerer. Docker Compose publiserer ingen port for den.

#### På Kubernetes

Med kube-prometheus-stack, der Prometheus og Grafana finner det som er merket med navnet på releasen dens:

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

- `serviceMonitor` legger til en ServiceMonitor, `<release>-metrics`, som skraper podene til `app`, `worker`, `critical-worker`, `telemetry-writer`, `ingest` og sondene, hver workload som er slått på og sender telemetri. Den slår også på målingsporten.
- `prometheusRule` legger til [varslene nedenfor](#varsler-å-begynne-med) som en PrometheusRule, `<release>-metrics`.
- `grafanaDashboard` legger til et ConfigMap, `<release>-grafana-dashboard`, merket `grafana_dashboard: "1"`, som sidecaren til Grafana laster inn. `metrics.grafanaDashboard.namespace` legger det i navnerommet til Grafana i stedet for releasens.

Hver er av som standard. ServiceMonitor-en og PrometheusRule-en opprettes bare der klyngen har CRD-ene til Prometheus Operator; andre steder lykkes `helm install` likevel, og notatene dens sier hva som ble utelatt. Med din egen skrapekonfigurasjon i stedet setter du bare `metrics.prometheus.enabled: true`, og skraper porten `metrics` på Servicene `<release>-<workload>-metrics`.

#### På Docker Compose

Velg porten, og slå deretter på telemetrien til appen, i `config.env`:

```bash
OPENTELEMETRY_PROMETHEUS_PORT=9464
DISABLE_TELEMETRY_FOR_APP=false
```

Kjør `npm start`. Porten publiseres ikke: Kjør Prometheus på Docker-nettverket til OneUptime, og skrap tjenesten ved navn. `worker`, `critical-worker` og `telemetry-writer` fra `docker-compose.scale.yml` eksponerer målingene sine på den samme porten.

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

Sondene deler serverens eget nettverk, så hver eksponerer målingene sine bare på `127.0.0.1`, på en egen port: Sett `GLOBAL_PROBE_1_PROMETHEUS_PORT`, og `GLOBAL_PROBE_2_PROMETHEUS_PORT` for en sonde til, og sett `DISABLE_TELEMETRY_FOR_PROBE=false` for å slå på telemetrien deres. En Prometheus på den samme serveren skraper `127.0.0.1` på de portene.

#### Grafana-dashbordet

Dashbordet i chartet, `HelmChart/Public/oneuptime/files/grafana-dashboard.json` i OneUptime-repositoriet, kan importeres i en hvilken som helst Grafana: Åpne **Dashboards**, klikk på **New** og deretter **Import**, og lim det inn. Det ber om Prometheus-datakilden som skraper OneUptime, og har en rad for forespørsler, jobber og køer, prosesser, databasen, telemetriinntak og varslinger. Panelene tar utgangspunkt i disse spørringene:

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

## Varsler å begynne med

Sju varsler de fleste installasjoner vil ha, med tersklene som PrometheusRule-en i Helm-chartet bruker. Hver spørring leser de skrapede navnene. Chartet setter `namespace="oneuptime", job=~"oneuptime-.+-metrics"` i hver selektor, for en release som heter `oneuptime` i navnerommet `oneuptime`, slik at de bare leser podene til den releasen. Med din egen Prometheus setter du selektoren for OneUptime-skrapejobbene dine i stedet, for eksempel `job=~"oneuptime-.+"`.

I et OneUptime-prosjekt oppretter du en [målingsmonitor](/docs/monitor/metrics-monitor) som følger med på uttrykket, med selektoren utelatt og sammenligningen flyttet til **Når det skal varsles**.

### OneUptimeCriticalJobFailing

En jobb i køen `WorkerCritical` feilet eller fikk tidsavbrudd 3 ganger eller mer i løpet av 15 minutter. Den køen kjører vakttilkallinger, eskaleringer og sjekkene av heartbeat, online-status og SLA, så tilkallinger og hendelser går kanskje ikke ut. Varselet utløses etter 5 minutter, som kritisk.

```text title="PromQL"
sum by (namespace, messaging_operation_name) (
  increase(worker_job_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", messaging_destination_name="WorkerCritical", outcome=~"failure|timeout"}[15m])
) >= 3
```

Jobbens feil står i loggene til workeren, under jobbens navn, eller i loggene til de kritiske workerne der de tar køen.

### OneUptimeCronFailing

En planlagt jobb feilet 3 ganger eller mer i løpet av 15 minutter. I en sonde henter disse jobbene monitorene den sjekker, og melder at den lever. Varselet utløses etter 5 minutter.

```text title="PromQL"
sum by (namespace, job, cron_job) (
  increase(oneuptime_cron_run_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", outcome="error"}[15m])
) >= 3
```

Jobbens feil står i loggene til tjenesten som kjører den.

### OneUptimeQueueBacklogGrowing

Mer enn 1 000 jobber venter i en kø, og flere enn for 30 minutter siden: Workerne tar dem saktere enn de kommer. Varselet utløses etter 15 minutter.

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

Legg til workere, eller finn den trege jobben i tracene til workeren: `worker.job.duration` og `worker.job.wait.duration` viser hvilken kø den er i.

### OneUptimeEventLoopLagHigh

Hendelsesløkken i en prosess var mer enn 500 ms forsinket (p99) i 10 minutter: Hver forespørsel, jobb og tidtaker i den prosessen venter like lenge. En CPU-grense som struper poden, eller én lang oppgave som aldri gir fra seg kontrollen, gjør dette.

```text title="PromQL"
max by (namespace, job, pod) (
  process_runtime_nodejs_eventloop_lag{namespace="oneuptime", job=~"oneuptime-.+-metrics", quantile="p99"}
) > 500
```

Hver avlesning av forsinkelsen dekker tiden siden den forrige. Med både OTLP-eksporten og Prometheus-endepunktet slått på bytter de på, så hver ser en del av tiden, og en kort topp kan vises i bare én av dem.

### OneUptimeDatabaseConnectionsWaiting

Spørringer i en prosess ventet på en PostgreSQL-tilkobling i 10 minutter: Poolen dens er full.

```text title="PromQL"
max by (namespace, job, pod, db_pool_role) (
  db_client_connection_count{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="pending"}
) > 0
```

Se etter trege spørringer i `db.client.operation.duration` og tracene, eller gi poolen flere tilkoblinger, innenfor det PostgreSQL tillater.

### OneUptimeServerErrors

Mer enn 5 % av forespørslene en tjeneste svarte på i løpet av 5 minutter, var 5xx-feil, mens den svarte på mer enn én forespørsel hvert 10. sekund, i 10 minutter.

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

Årsakene til feilene står i loggene og tracene til tjenesten. `http.route` forteller hvilken rute som svarer med dem.

### OneUptimeMetricsDown

Prometheus kunne ikke skrape en OneUptime-pod i 5 minutter: Den er nede, starter på nytt eller eksponerer ikke målingene sine, og de andre varslene kan ikke se den i mellomtiden.

```text title="PromQL"
up{namespace="oneuptime", job=~"oneuptime-.+-metrics"} == 0
```

Varselet leser `up`, som Prometheus registrerer for hver skraping, så et OneUptime-prosjekt har ingen slik serie. Der lar du en monitor varsle når målingene slutter å komme, og overvåker OneUptime utenfra med et heartbeat.

## Målingene

Hver måling OneUptime registrerer om seg selv, etter hva den måler. Navnene er OpenTelemetrys; ved skraping blir et `.` til en `_`, som i [Prometheus og Grafana](#prometheus-og-grafana). En teller kan bare vokse: Les raten. Et histogram teller verdier i buckets: Les persentilene. En måler, og en opp-ned-teller, er en verdi slik den er nå; i Prometheus-formatet er en opp-ned-teller en måler.

Hver attributt har én av noen få verdier, for eksempel navnet på en kø eller mønsteret til en rute, aldri en person eller en post. Unntakene er `oneuptime.telemetry.ingest.dropped.count`, som navngir prosjektet og drop-filteret, og varslingsmålingene, som navngir en egendefinert kanal. Hver måling bærer også tjenestens egne attributter: `service.name`, og på Kubernetes poden, navnerommet og noden dens.

En måling dukker opp når OneUptime registrerer den for første gang: en sondemåling bare i sondene, og en jobbmåling når en jobb kjører.

This release records the tables of HTTP requests; background jobs and queues; scheduled jobs; Valkey, caches and locks; health checks, logs and faults; telemetry ingestion; probes; notifications and on-call; live updates; workflows, runbooks, the runner and AI; and sign-ins, limits, billing and integrations, but for what the note above each leaves out. It does not record the other tables yet, so their metrics, and the panels and alerts that read them, stay empty: databases. The Node.js processes table is the Node.js server's: a Rust server has no event loop or JavaScript heap to measure, so `OneUptimeEventLoopLagHigh` never fires.

### HTTP-forespørsler

Hver forespørsel en OneUptime-server svarer på, og hver forespørsel den sender til en annen server. `http.route` er mønsteret til ruten, for eksempel `/api/monitor/:id`, eller `unmatched` for en forespørsel ingen rute tok: aldri selve adressen. This release records the requests a server answers, and not yet those it makes to other servers: `http.client.request.count` and `http.client.request.duration`.

| Måling | Type | Enhet | Attributter | Hva den måler |
| --- | --- | --- | --- | --- |
| `http.server.request.count` | Teller | `1` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Forespørsler som er besvart |
| `http.server.request.duration` | Histogram | `ms` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Hvor lang tid det tok å besvare hver forespørsel |
| `http.server.active_requests` | Opp-ned-teller | `1` | `http.request.method` | Forespørsler som besvares nå |
| `http.server.request.body.size` | Histogram | `By` | `http.request.method`, `http.route` | Størrelsen på hver forespørsels body |
| `http.server.response.body.size` | Histogram | `By` | `http.request.method`, `http.route`, `status_class` | Størrelsen på hvert svars body |
| `http.client.request.count` | Teller | `1` | `http.request.method`, `http.response.status_code`, `http.response.status_class`, `http.client.target`, `http.client.library` | Forespørsler OneUptime sendte til andre servere: `http.client.target` er `internal` for egne tjenester, `external` for resten |
| `http.client.request.duration` | Histogram | `ms` | `http.request.method`, `http.response.status_class`, `http.client.target`, `http.client.library` | Hvor lang tid hver av disse forespørslene tok |

### Bakgrunnsjobber og køer

Jobbene OneUptime legger i kø i PostgreSQL og kjører i bakgrunnen: telemetriinntak, varslinger, vakttilkallinger, resultatene fra monitorene og resten. `messaging.destination.name` er køen, og `messaging.operation.name` jobben.

| Måling | Type | Enhet | Attributter | Hva den måler |
| --- | --- | --- | --- | --- |
| `worker.job.count` | Teller | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Jobber som er kjørt, etter `outcome`: `success`, `failure`, `timeout`, eller `delayed` for en jobb som er lagt tilbake i køen sin for å kjøre senere |
| `worker.job.duration` | Histogram | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Hvor lenge hver jobb kjørte |
| `worker.job.active` | Opp-ned-teller | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Jobber som kjører nå |
| `worker.job.wait.duration` | Histogram | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Hvor lenge hver jobb ventet i køen før en worker startet den |
| `worker.job.retry.count` | Teller | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Jobber som ble startet på nytt etter et mislykket forsøk |
| `worker.job.stalled.count` | Teller | `1` | `messaging.system`, `messaging.destination.name` | Jobber der workeren sluttet å fornye låsen deres før de var ferdige |
| `worker.error.count` | Teller | `1` | `messaging.system`, `messaging.destination.name` | Feil i selve workeren til en kø, for eksempel en mistet tilkobling til PostgreSQL |
| `queue.enqueue.count` | Teller | `1` | `messaging.system`, `messaging.destination.name`, `outcome` | Jobber lagt i en kø, etter `outcome`: `enqueued`, `deduplicated`, eller `error` for en som ikke kunne legges til, for eksempel en som ble avvist mens kø-Valkey er borte |
| `queue.size` | Måler | `1` | `messaging.system`, `messaging.destination.name`, `state` | Jobber i hver kø nå, etter `state`: `waiting`, `active`, `delayed`, `failed` og resten |

### Planlagte jobber

Jobbene OneUptime kjører etter en tidsplan, for eksempel sondenes henting av monitorene sine, eller oppryddingen av gamle data. `cron.job` er navnet på jobben.

| Måling | Type | Enhet | Attributter | Hva den måler |
| --- | --- | --- | --- | --- |
| `oneuptime.cron.run.count` | Teller | `1` | `cron.job`, `cron.runner`, `outcome` | Kjøringer, etter `outcome`: `success`, `error` eller `skipped` |
| `oneuptime.cron.run.duration` | Histogram | `ms` | `cron.job`, `cron.runner`, `outcome` | Hvor lang tid hver kjøring tok |
| `oneuptime.cron.skipped.count` | Teller | `1` | `cron.job`, `reason` | Kjøringer som ble hoppet over, for eksempel når den forrige kjøringen fortsatt holdt jobbens lås |

### Databaser

OneUptimes egne PostgreSQL, ClickHouse og Valkey. `db.system.name` navngir databasen, og `db.pool.role` PostgreSQL-poolen: `primary` eller `replica`.

| Måling | Type | Enhet | Attributter | Hva den måler |
| --- | --- | --- | --- | --- |
| `db.client.operation.count` | Teller | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Spørringer og kommandoer som er kjørt |
| `db.client.operation.duration` | Histogram | `ms` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Hvor lang tid hver tok |
| `db.client.error.count` | Teller | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `error.type` | Spørringer og pool-operasjoner som feilet, etter `error.type` |
| `db.client.slow_query.count` | Teller | `1` | `db.system.name`, `cause` | Spørringer som var tregere enn terskelen for trege spørringer, etter `cause`: `database`, eller prosessens egen `event_loop` |
| `db.client.lock_contention.count` | Teller | `1` | `db.system.name`, `db.response.status_code` | Tidsavbrudd for låser i PostgreSQL (55P03) og vranglåser (40P01) |
| `db.client.timeout.count` | Teller | `1` | `db.system.name`, `reason` | Spørringer, og ventinger på en tilkobling, som fikk tidsavbrudd |
| `db.client.connection.count` | Måler | `1` | `db.system.name`, `db.pool.role`, `state` | PostgreSQL-tilkoblingene i hver pool, etter `state`: `used`, `idle`, eller `pending` for en spørring som venter på en |
| `oneuptime.db.read_replica.read.count` | Teller | `1` | `db.system.name`, `outcome` | Lesinger som lesereplikaen betjente, eller som ble værende på primærdatabasen, etter `outcome` |
| `oneuptime.db.queue_job_connections.running` | Måler | `1` | — | PostgreSQL-tilkoblinger som bakgrunnsjobber holder nå, innenfor sin andel av poolen |
| `oneuptime.db.queue_job_connections.waiting` | Måler | `1` | — | Bakgrunnsjobber som nå venter på en PostgreSQL-tilkobling fra sin andel |

### Valkey, hurtigbuffere og låser

This release records the reconnections to Valkey and whether it is connected, the lookups of the cache every server shares, and the locks and permits, and not yet the in-memory caches' lookups and `oneuptime.cache.eviction.count`. `oneuptime.cache.rule_set.generation.count` stays empty: a Rust server keeps no project's rules between the incidents and alerts it creates, reading them each time, so no generation of them starts.

| Måling | Type | Enhet | Attributter | Hva den måler |
| --- | --- | --- | --- | --- |
| `oneuptime.redis.reconnect.count` | Teller | `1` | `redis.client` | Nye tilkoblinger til Valkey, etter `redis.client`: `primary`, `bullmq` for køene, `bullmq-fail-fast` for jobber som legges til utenfor en køjobb, og som avvises mens kø-Valkey er borte, eller `job-data` for dataene som jobber i kø leser fra en egen kø-Valkey |
| `oneuptime.redis.connected` | Måler | `1` | `redis.client` | `1` mens klienten er koblet til Valkey, `0` mens den ikke er det |
| `oneuptime.cache.request.count` | Teller | `1` | `cache.tier`, `outcome` | Oppslag i hurtigbufferen, etter `cache.tier` og `outcome`: `hit`, `miss` eller `error` |
| `oneuptime.cache.eviction.count` | Teller | `1` | `cache.tier`, `reason` | Oppføringer som en hurtigbuffer i minnet forkastet eller avviste, etter `reason` |
| `oneuptime.cache.rule_set.generation.count` | Teller | `1` | `scope`, `cause` | Endringer i prosjektenes mellomlagrede regler, slik at hver prosess leste dem på nytt |
| `oneuptime.semaphore.acquire.count` | Teller | `1` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Forsøk på å ta en lås eller en tillatelse som deles gjennom Valkey, etter `outcome` |
| `oneuptime.semaphore.acquire.duration` | Histogram | `ms` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Hvor lang tid hvert forsøk tok |
| `oneuptime.semaphore.lock_lost.count` | Teller | `1` | `semaphore.kind`, `semaphore.namespace` | Låser og tillatelser som gikk tapt før de ble frigitt |

### Node.js-prosesser

Hver OneUptime-prosess registrerer disse. I Prometheus-formatet har `process.runtime.nodejs.eventloop.lag` en `quantile`-etikett i stedet for et eget attributt: `mean`, `p99` eller `max`.

| Måling | Type | Enhet | Attributter | Hva den måler |
| --- | --- | --- | --- | --- |
| `process.runtime.nodejs.eventloop.lag` | Måler | `ms` | `quantile` | Hvor sent hendelsesløkken kjørte det som var forfalt, siden forrige avlesning: det første tallet å se på når OneUptime er treg |
| `process.runtime.nodejs.eventloop.utilization` | Måler | `1` | — | Andelen av tiden hendelsesløkken var opptatt siden forrige avlesning, fra 0 til 1 |
| `process.runtime.nodejs.cpu.utilization` | Måler | `1` | — | Andelen av én CPU-kjerne prosessen brukte siden forrige avlesning; over 1 på flere kjerner |
| `process.runtime.nodejs.memory.heap.used` | Måler | `By` | — | JavaScript-heap i bruk |
| `process.runtime.nodejs.memory.heap.total` | Måler | `By` | — | JavaScript-heap som er allokert |
| `process.runtime.nodejs.memory.heap.limit` | Måler | `By` | — | Den største heapen prosessen kan bruke |
| `process.runtime.nodejs.memory.heap.utilization` | Måler | `1` | — | Heap i bruk, som andel av den grensen, fra 0 til 1 |
| `process.runtime.nodejs.memory.rss` | Måler | `By` | — | Alt minnet prosessen holder |
| `process.runtime.nodejs.memory.external` | Måler | `By` | — | Minnet til objekter utenfor heapen som JavaScript-objekter holder |
| `process.runtime.nodejs.memory.array_buffers` | Måler | `By` | — | Minnet til buffere, også Node.js' egne |
| `process.runtime.nodejs.gc.duration` | Histogram | `ms` | `gc.type` | Hvor lenge hver søppelinnsamling satte prosessen på pause, etter `gc.type` |
| `process.runtime.nodejs.active_resources` | Måler | `1` | — | Håndtak og forespørsler som holder prosessen i gang: sockets, tidtakere, filer |
| `process.runtime.nodejs.uptime` | Måler | `s` | — | Hvor lenge prosessen har kjørt |

### Helsesjekker, logger og feil

This release records the answers to the status checks and the lines OneUptime logs, and not yet the errors it met: `oneuptime.fault.count`. It sends no log lines over OTLP yet, so it records none of `otel.sdk.processor.log.processed`, `otel.sdk.processor.log.queue.size` and `otel.sdk.processor.log.queue.capacity`.

| Måling | Type | Enhet | Attributter | Hva den måler |
| --- | --- | --- | --- | --- |
| `status.check.success` | Teller | `1` | — | Svar på `/status` |
| `status.ready.success` | Teller | `1` | — | Svar på `/status/ready` som sa klar |
| `status.ready.failed` | Teller | `1` | — | Svar på `/status/ready` som sa ikke klar |
| `status.live.success` | Teller | `1` | — | Svar på `/status/live` som sa i live |
| `status.live.failed` | Teller | `1` | — | Svar på `/status/live` som sa ikke i live |
| `status.dependency.check.count` | Teller | `1` | `dependency`, `outcome` | Svar på `/status/database`, `/status/analytics-database` og `/status/global-cache`, etter `dependency` og `outcome` |
| `oneuptime.log.count` | Teller | `1` | `severity` | Linjer OneUptime logget, etter `severity` |
| `oneuptime.fault.count` | Teller | `1` | `error.class`, `error.type` | Feil OneUptime møtte, etter `error.class` og `error.type`, også de som holdes utenfor listen Problemer |
| `otel.sdk.processor.log.processed` | Teller | `1` | `error.type` | Logglinjer sendt over OTLP; `error.type` sier `queue_full` eller `export_failed` for dem som gikk tapt |
| `otel.sdk.processor.log.queue.size` | Måler | `1` | — | Logglinjer som venter på å bli sendt |
| `otel.sdk.processor.log.queue.capacity` | Måler | `1` | — | Det meste den køen rommer før den forkaster nye linjer |

### Telemetriinntak

Loggene, målingene, tracene og resten som OneUptime tar inn for prosjektene sine. `telemetry.signal` er typen, som `logs` eller `traces`, og `telemetry.surface` hvordan den kom: OTLP, et kompatibelt endepunkt, en opplasting. This release records the requests each route and protocol takes in, the MQTT clients connected, the records kept and dropped, the rows written to ClickHouse, the batches the write-ahead log hands on and what it holds, and the telemetry writer's work; decoded sizes are those of OTLP's own payloads, over HTTP and gRPC. Of the requests and batches refused, it counts those refused for their key, a budget or the telemetry queue, those over OTLP's size, the publishes MQTT drops, those answered while ingestion is switched off and the batches ClickHouse refuses once they were taken in. The rows waiting to be written are those still in memory: once in the write-ahead log on disk, they are counted in the bytes waiting until ClickHouse has them. A Rust server decodes each payload while it answers its request and keeps none waiting in a queue, so it records none of `oneuptime.telemetry.body_store.operation.count`, `oneuptime.telemetry.body_store.operation.duration`, `oneuptime.telemetry.body_store.bytes`, `oneuptime.telemetry.decode_budget.wait.duration`, `oneuptime.telemetry.decode_budget.inflight_bytes` and `oneuptime.telemetry.decode_budget.waiting`. It refuses a write when its buffer is full rather than holding it, so it records no `oneuptime.telemetry.fanin.capacity_waiters`, and it keeps no address or user a scrub rule hid for Security Events, so it records neither `oneuptime.security.address_vault.write.count` nor `oneuptime.security.user_vault.write.count`.

| Måling | Type | Enhet | Attributter | Hva den måler |
| --- | --- | --- | --- | --- |
| `telemetry.ingest.request.count` | Teller | `1` | `telemetry.signal`, `telemetry.surface`, `outcome`, `drop.reason` | Inntaksforespørsler, etter `outcome`: `accepted`, `rejected` eller `error` |
| `telemetry.ingest.request.duration` | Histogram | `ms` | `telemetry.signal`, `telemetry.surface`, `outcome` | Hvor lang tid hver forespørsel tok å besvare |
| `telemetry.ingest.request.payload.size` | Histogram | `By` | `telemetry.signal`, `telemetry.surface` | Størrelsen på hver forespørsels innhold slik det kom, før det dekomprimeres |
| `telemetry.ingest.bytes` | Teller | `By` | `telemetry.signal`, `telemetry.surface` | Byte mottatt, før de dekomprimeres |
| `telemetry.ingest.decoded.bytes` | Teller | `By` | `telemetry.signal` | Byte lest, etter dekomprimering og dekoding |
| `telemetry.ingest.decoded.size` | Histogram | `By` | `telemetry.signal` | Størrelsen på hver nyttelast, etter dekomprimering og dekoding |
| `telemetry.ingest.records` | Teller | `1` | `telemetry.signal` | Poster tatt inn: logglinjer, spans, målepunkter og resten |
| `telemetry.ingest.persisted.rows` | Teller | `1` | `db.collection.name` | Rader skrevet til ClickHouse, etter `db.collection.name`, tabellen |
| `telemetry.ingest.persisted.bytes` | Teller | `By` | `db.collection.name` | Byte skrevet til ClickHouse |
| `telemetry.ingest.rejected.count` | Teller | `1` | `telemetry.signal`, `telemetry.surface`, `reason` | Forespørsler og batcher som ble nektet, avvist under høy last eller forkastet før de ble lagret, etter `reason` |
| `oneuptime.telemetry.ingest.dropped.count` | Teller | `1` | `telemetry.signal`, `oneuptime.drop_filter.action`, `oneuptime.project.id`, `oneuptime.drop_filter.id` | Poster som et prosjekts drop-filtre forkastet, etter prosjekt og filter: én serie for hvert filter som forkaster |
| `oneuptime.telemetry.mqtt.active_connections` | Opp-ned-teller | `1` | — | MQTT-klienter som er tilkoblet nå |
| `oneuptime.telemetry.fanin.flush.count` | Teller | `1` | `db.collection.name`, `outcome` | Batcher skrevet til ClickHouse, eller overlevert til telemetry writeren, etter `outcome` |
| `oneuptime.telemetry.fanin.flush.duration` | Histogram | `ms` | `db.collection.name`, `outcome` | Hvor lang tid hver batch tok å skrive |
| `oneuptime.telemetry.fanin.batch.rows` | Histogram | `1` | `db.collection.name` | Rader i hver batch |
| `oneuptime.telemetry.fanin.batch.bytes` | Histogram | `By` | `db.collection.name` | Størrelsen på hver batch |
| `oneuptime.telemetry.fanin.retry.count` | Teller | `1` | `db.collection.name`, `oneuptime.fanin.held` | Batcher som ble skrevet på nytt etter en feil som går over |
| `oneuptime.telemetry.fanin.too_many_partitions.rows` | Teller | `1` | `db.collection.name` | Rader ClickHouse avviste fordi de falt i for mange partisjoner, skrevet på nytt én og én |
| `oneuptime.telemetry.fanin.buffered_rows` | Måler | `1` | `db.collection.name` | Rader som venter nå på å bli skrevet |
| `oneuptime.telemetry.fanin.pending_bytes` | Måler | `By` | — | Byte som venter nå, eller som skrives |
| `oneuptime.telemetry.fanin.active_inserts` | Måler | `1` | — | Batcher som skrives nå |
| `oneuptime.telemetry.fanin.capacity_waiters` | Måler | `1` | — | Skrivinger som venter nå på plass i bufferen |
| `oneuptime.telemetry.writer.request.count` | Teller | `1` | `db.collection.name`, `outcome` | Batcher telemetry writeren tok imot, etter `outcome` |
| `oneuptime.telemetry.writer.request.duration` | Histogram | `ms` | `db.collection.name`, `outcome` | Hvor lang tid den brukte på hver |
| `oneuptime.telemetry.writer.shed.count` | Teller | `1` | — | Batcher telemetry writeren avviste med 429 fordi den var full |
| `oneuptime.telemetry.writer.forward.bytes` | Teller | `By` | `db.collection.name`, `encoding` | Byte de andre podene sendte til telemetry writeren, etter `encoding`: `raw` eller `gzip` |
| `oneuptime.telemetry.writer.forward.splits.count` | Teller | `1` | `db.collection.name` | Batcher som var for store for telemetry writeren, delt i to |
| `oneuptime.telemetry.writer.inflight` | Måler | `1` | — | Batcher telemetry writeren skriver nå |
| `oneuptime.telemetry.writer.inflight_bytes` | Måler | `By` | — | Byte den skriver nå |
| `oneuptime.telemetry.body_store.operation.count` | Teller | `1` | `operation`, `outcome` | Nyttelaster lagret, lest og slettet mens de venter i en kø, etter `operation` og `outcome` |
| `oneuptime.telemetry.body_store.operation.duration` | Histogram | `ms` | `operation` | Hvor lang tid hver tok |
| `oneuptime.telemetry.body_store.bytes` | Teller | `By` | `operation` | Byte lagret og lest, etter `operation` |
| `oneuptime.telemetry.decode_budget.wait.duration` | Histogram | `ms` | — | Hvor lenge en jobb ventet på minne til å dekode nyttelasten sin |
| `oneuptime.telemetry.decode_budget.inflight_bytes` | Måler | `By` | — | Minnet som nyttelaster under dekoding holder nå |
| `oneuptime.telemetry.decode_budget.waiting` | Måler | `1` | — | Jobber som venter nå på det minnet |
| `oneuptime.security.address_vault.write.count` | Teller | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.address_vault.outcome` | Adresser en scrub-regel skjulte, som ble tatt vare på for Sikkerhetshendelser, etter utfall |
| `oneuptime.security.user_vault.write.count` | Teller | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.user_vault.outcome` | Brukere en scrub-regel skjulte, som ble tatt vare på for Sikkerhetshendelser, etter utfall |

### Sonder

Sondene registrerer disse, bortsett fra målingene `probe.scheduling.*`, `probe.dispatch.lag` og `probe.monitor_test.wait`, som `app`-serverne som deler ut arbeid til sondene, registrerer.

| Måling | Type | Enhet | Attributter | Hva den måler |
| --- | --- | --- | --- | --- |
| `probe.monitor.check.count` | Teller | `1` | `monitor.type`, `outcome` | Monitorsjekker som er kjørt, etter `monitor.type` og `outcome` |
| `probe.monitor.check.duration` | Histogram | `ms` | `monitor.type`, `outcome` | Hvor lang tid hver sjekk tok |
| `probe.monitor.check.overlap.count` | Teller | `1` | `monitor.type`, `outcome` | Monitorer som ble delt ut igjen mens en sjekk av dem fortsatt kjørte, etter `outcome`: `deferred` eller `superseded` |
| `probe.network_device.poll.count` | Teller | `1` | `poll_mode`, `outcome` | Avspørringer av nettverksenheter, etter `poll_mode` (`ping` eller `snmp`) og `outcome` |
| `probe.network_device.poll.duration` | Histogram | `ms` | `poll_mode`, `outcome` | Hvor lang tid hver avspørring tok |
| `probe.network_device.poll.slots.in_use` | Måler | `1` | — | Avspørringer av nettverksenheter som kjører nå |
| `probe.network_device.poll.slots.capacity` | Måler | `1` | — | Det meste som kan kjøre samtidig (`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`) |
| `probe.network_device.poll.slots.waiting` | Måler | `1` | — | Avspørringer som venter nå på en plass |
| `probe.certificate_revocation.cache.lookup.count` | Teller | `1` | `cache`, `result` | Oppslag i hurtigbufferne for tilbakekalte sertifikater, etter `cache` (`ocsp` eller `crl`) og `result` |
| `probe.certificate_revocation.crl_cache.size` | Måler | `1` | — | Lister over tilbakekalte sertifikater som holdes nå |
| `probe.certificate_revocation.crl_cache.bytes` | Måler | `By` | — | Minnet de tar, holdt innenfor `PROBE_CRL_CACHE_MAX_MB` |
| `probe.ingest.batch.count` | Teller | `1` | `outcome` | Batcher med sjekkresultater sendt til OneUptime, etter `outcome` |
| `probe.ingest.batch.duration` | Histogram | `ms` | `outcome` | Hvor lang tid hver batch tok å sende |
| `probe.ingest.batch.size` | Histogram | `1` | `outcome` | Sjekkresultater i hver batch |
| `probe.ingest.batch.bytes` | Teller | `By` | `outcome` | Byte sendt |
| `probe.ingest.dropped.count` | Teller | `1` | `reason` | Sjekkresultater som ble avvist eller aldri levert, etter `reason` |
| `probe.ingest.queue.size` | Måler | `1` | — | Sjekkresultater som venter nå på å bli sendt |
| `probe.ingest.queue.bytes` | Måler | `By` | — | Byte som venter nå |
| `probe.network_device.ingest.batch.count` | Teller | `1` | `outcome` | Batcher med avspørringsresultater sendt til OneUptime, etter `outcome` |
| `probe.network_device.ingest.batch.duration` | Histogram | `ms` | `outcome` | Hvor lang tid hver batch tok å sende |
| `probe.network_device.ingest.batch.size` | Histogram | `1` | `outcome` | Avspørringsresultater i hver batch |
| `probe.network_device.ingest.batch.bytes` | Teller | `By` | `outcome` | Byte sendt |
| `probe.network_device.ingest.dropped.count` | Teller | `1` | `reason` | Avspørringsresultater som ble avvist eller aldri levert, etter `reason` |
| `probe.network_device.ingest.queue.size` | Måler | `1` | — | Avspørringsresultater som venter nå på å bli sendt |
| `probe.network_device.ingest.queue.bytes` | Måler | `By` | — | Byte som venter nå |
| `probe.synthetic.slots.running` | Måler | `1` | — | Sjekker av syntetiske monitorer som kjører nå |
| `probe.synthetic.slots.waiting` | Måler | `1` | — | Sjekker av syntetiske monitorer som venter nå på en plass |
| `probe.synthetic.rejected.count` | Teller | `1` | `reason` | Sjekker av syntetiske monitorer som ble avvist fordi køen var full |
| `probe.traceroute.skipped.count` | Teller | `1` | — | Traceroutes etter en mislykket sjekk som ble hoppet over fordi for mange allerede kjørte |
| `probe.scheduling.waiting` | Måler | `1` | `lane` | Forespørsler om arbeid fra sonder som venter nå på en plass på denne `app`-serveren, etter `lane`: `work` eller `monitor-tests` |
| `probe.scheduling.running` | Måler | `1` | `lane` | Forespørsler om arbeid fra sonder som kjører nå på denne `app`-serveren |
| `probe.scheduling.slot_wait` | Histogram | `ms` | `lane` | Hvor lenge hver forespørsel fra en sonde ventet på en plass |
| `probe.scheduling.refused.count` | Teller | `1` | `lane`, `reason` | Forespørsler fra sonder som fikk svaret opptatt, etter `reason`: `queue-full` eller `waited-too-long` |
| `probe.scheduling.reconnect.count` | Teller | `1` | `lane` | Svar som ba en sonde koble til på nytt fordi forespørsler ventet på en plass på denne `app`-serveren, slik at de neste forespørslene kan nå en med ledig plass, etter `lane` |
| `probe.dispatch.lag` | Histogram | `ms` | — | Hvor sent hver monitor ble delt ut til sonden sin, etter at den forfalt: et helt intervall eller mer er en sjekk som ble hoppet over |
| `probe.monitor_test.wait` | Histogram | `ms` | — | Hvor lenge hver kjøring av Test monitor ventet på en sonde |

### Varslinger og vakt

Hva hver `notification.*`-måling teller, og verdiene til attributtene, står på [Målinger for varslingslevering](/docs/self-hosted/notification-delivery-metrics).

This release records the incidents, alerts and episodes that call for notifications, the notifications handed to providers and how the providers said they ended, the on-call policies that could not start and the maintenance events that could not move on time, the on-call shift reminders and calendar feeds, and not yet how long after their trigger or the time they were due they went out: `notification.time_to_send` and `notification.send.lag`. `oneuptime.create_chain.unfinished_at_shutdown.count` stays empty: before a Rust server answers a create, it has run the record's rules, written its on-call policies' runs and queued the job that opens its channels, which runs even if that server stops, so nothing a create sets off is lost when a server stops. A post into a Slack, Microsoft Teams, Mattermost or Matrix channel is counted but not timed, and an on-call page sent to a custom channel does not say which channel it went to.

| Måling | Type | Enhet | Attributter | Hva den måler |
| --- | --- | --- | --- | --- |
| `notification.trigger.count` | Teller | `1` | `notification.trigger.type`, `notification.trigger.source`, `monitor.type` | Hendelser, varsler og episoder som ble opprettet og som varsler folk |
| `notification.send.count` | Teller | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Meldinger gitt til en leverandør, etter `outcome`: `success`, `failure` eller `not_sent` |
| `notification.send.duration` | Histogram | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Hvor lang tid leverandøren brukte på å ta imot hver |
| `notification.time_to_send` | Histogram | `ms` | `notification.channel`, `notification.page.start`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Hvor lenge etter utløseren en vakttilkalling nådde leverandøren sin |
| `notification.send.lag` | Histogram | `ms` | `notification.channel`, `notification.schedule`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Hvor lenge etter forfallstidspunktet en senere sendt varsling nådde leverandøren sin |
| `notification.delivery.count` | Teller | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Hvordan meldingene leverandørene tok imot endte, slik de rapporterer det |
| `notification.delivery.duration` | Histogram | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Hvor lenge etter at leverandøren tok imot den hver melding endte |
| `oneuptime.on_call.policy_start.failure.count` | Teller | `1` | `on_call.page.role`, `notification.trigger.type` | Vaktpolicyer som en ny hendelse, et nytt varsel eller en ny episode skulle tilkalle gjennom, men som ikke kunne starte, så ingen ble tilkalt |
| `oneuptime.create_chain.unfinished_at_shutdown.count` | Teller | `1` | `notification.trigger.type` | Hendelser, varsler og episoder der regler, tilkallinger og kanaler fortsatt kjørte da en server stoppet |
| `oneuptime.scheduled_maintenance.state_change.failure.count` | Teller | `1` | `scheduled_maintenance.state_change` | Vedlikeholdshendelser som ikke kunne starte eller slutte i tide; hver av dem prøves på nytt |
| `oncall_shift_reminders` | Teller | `1` | `oneuptime.oncall_shift_reminder.outcome` | Påminnelser om vaktskift og varsler om endringer, etter utfall |
| `oncall_calendar_render_duration_ms` | Histogram | `ms` | `oneuptime.oncall_calendar.feed_kind` | Hvor lang tid en vaktkalenderstrøm tok å bygge |
| `oncall_calendar_render_events` | Histogram | `1` | `oneuptime.oncall_calendar.feed_kind` | Oppføringer i hver kalenderstrøm som ble bygget |

### Direkteoppdateringer

Sidene folk har åpne, følger postene de viser gjennom direkteoppdateringer.

This release records the pages connected and what they follow, the requests to follow records, the connections by transport, the changes queued, told and dropped, and how long a write waited to learn who could read its records before it. `oneuptime.realtime.cluster.rpc.duration` and `oneuptime.realtime.cluster.rpc.timeout.count` stay empty: a Rust server does not look for the pages listening on the other servers. It sends each change to them all, and each tells its own pages; before a write that may take a record away from someone, it asks them all who among their own pages could read it.

| Måling | Type | Enhet | Attributter | Hva den måler |
| --- | --- | --- | --- | --- |
| `oneuptime.realtime.connections.active` | Måler | `1` | — | Nettlesere som er tilkoblet nå |
| `oneuptime.realtime.rooms.active` | Måler | `1` | — | Typer poster de følger nå |
| `oneuptime.realtime.pending_events` | Måler | `1` | — | Endringer som venter nå på å bli sendt |
| `oneuptime.realtime.join.count` | Teller | `1` | `oneuptime.realtime.outcome` | Forespørsler om å følge poster, etter utfall |
| `oneuptime.realtime.connection.count` | Teller | `1` | `oneuptime.realtime.transport` | Tilkoblinger for direkteoppdateringer, etter transporten de åpnet på (`websocket`, `polling`), og long-polling-tilkoblinger som gikk over til WebSocket (`upgraded`) |
| `oneuptime.realtime.event.count` | Teller | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Endringer satt i kø, sendt eller forkastet, etter tabell, type endring og utfall |
| `oneuptime.realtime.cluster.rpc.duration` | Histogram | `ms` | `oneuptime.realtime.outcome` | Hvor lang tid serverne brukte på å finne ut av hverandre hvem som følger en endring |
| `oneuptime.realtime.cluster.rpc.timeout.count` | Teller | `1` | — | Av dem, de som fikk tidsavbrudd |
| `oneuptime.realtime.before_write.decision.duration` | Histogram | `ms` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Hvor lenge en endring ventet på å finne ut hvem som kan lese postene den berører |
| `oneuptime.realtime.before_write.decision.skipped.count` | Teller | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type` | Endringer der ingens lesetilgang måtte sjekkes |

### Arbeidsflyter, runbooks, runneren og AI

This release records the workflow runs and components, the runbook runs and steps, the calls to AI models and the tools OneUptime AI and its MCP server ran, and not yet the jobs a runner ran, which a runner records itself: `oneuptime.runner.job.count`, `oneuptime.runner.job.duration` and `oneuptime.runner.job.active`.

| Måling | Type | Enhet | Attributter | Hva den måler |
| --- | --- | --- | --- | --- |
| `oneuptime.workflow.run.count` | Teller | `1` | `outcome`, `mode` | Kjøringer av arbeidsflyter, etter `outcome` og `mode` |
| `oneuptime.workflow.run.duration` | Histogram | `ms` | `outcome`, `mode` | Hvor lang tid hver kjøring tok |
| `oneuptime.workflow.component.count` | Teller | `1` | `workflow.component.id`, `outcome` | Arbeidsflytkomponenter som er kjørt, etter `workflow.component.id` og `outcome` |
| `oneuptime.workflow.component.duration` | Histogram | `ms` | `workflow.component.id`, `outcome` | Hvor lang tid hver tok |
| `oneuptime.runbook.execution.count` | Teller | `1` | `outcome` | Kjøringer av runbooks, etter `outcome` |
| `oneuptime.runbook.execution.duration` | Histogram | `ms` | `outcome` | Hvor lang tid hver tok |
| `oneuptime.runbook.step.count` | Teller | `1` | `runbook.step.type`, `outcome` | Runbook-trinn som er kjørt, etter `runbook.step.type` og `outcome` |
| `oneuptime.runbook.step.duration` | Histogram | `ms` | `runbook.step.type`, `outcome` | Hvor lang tid hvert trinn tok |
| `oneuptime.runner.job.count` | Teller | `1` | `job.kind`, `job.subtype`, `outcome` | Jobber en runner kjørte, etter `job.kind` (`runbook` eller `code_fix`) og `outcome` |
| `oneuptime.runner.job.duration` | Histogram | `ms` | `job.kind`, `job.subtype`, `outcome` | Hvor lang tid hver jobb tok |
| `oneuptime.runner.job.active` | Opp-ned-teller | `1` | `job.kind` | Jobber som kjører nå på en runner |
| `gen_ai.client.operation.count` | Teller | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Kall til en AI-modell, etter leverandør, modell og `outcome` |
| `gen_ai.client.operation.duration` | Histogram | `ms` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Hvor lang tid hvert kall tok |
| `gen_ai.client.token.usage` | Teller | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.token.type` | Tokens som er brukt, etter leverandør, modell og `gen_ai.token.type` |
| `oneuptime.ai.tool.call.count` | Teller | `1` | `ai.tool.name`, `outcome` | Verktøy OneUptime AI kjørte, etter `ai.tool.name` og `outcome` |
| `oneuptime.ai.tool.call.duration` | Histogram | `ms` | `ai.tool.name`, `outcome` | Hvor lang tid hvert tok |
| `oneuptime.mcp.tool.call.count` | Teller | `1` | `mcp.tool.name`, `outcome` | Verktøykall som OneUptimes MCP-server besvarte, etter `mcp.tool.name` og `outcome` |
| `oneuptime.mcp.tool.call.duration` | Histogram | `ms` | `mcp.tool.name`, `outcome` | Hvor lang tid hvert tok |

### Pålogginger, grenser, fakturering og integrasjoner

This release records the sign-in attempts, the requests the rate limits refused and the integrations a minute's run left due for a read, and not yet `oneuptime.license.sync.count`, `oneuptime.billing.webhook.count`, `oneuptime.billing.metered_report.count`, `oneuptime.billing.metered_report.pass.count`, `oneuptime.billing.metered_report.pass.duration`, `oneuptime.billing.metered_report.pass.projects_left` and `oneuptime.marketplace.usage_report.count`.

| Måling | Type | Enhet | Attributter | Hva den måler |
| --- | --- | --- | --- | --- |
| `oneuptime.auth.attempt.count` | Teller | `1` | `auth.method`, `outcome` | Påloggingsforsøk, etter `auth.method` og `outcome` |
| `oneuptime.rate_limit.rejected.count` | Teller | `1` | `rate_limit.scope`, `rate_limit.granularity` | Forespørsler avvist av en hastighetsgrense, etter `rate_limit.scope` |
| `oneuptime.rate_limit.unavailable.count` | Teller | `1` | — | Sjekker av hastighetsgrenser som ikke kunne kjøre fordi Valkey ikke svarte |
| `oneuptime.connection_read.due_unclaimed` | Histogram | `1` | `connection.kind`, `reason` | Integrasjoner som skulle leses etter tidsplan, men som et minutts kjøring lot ligge til den neste, etter `connection.kind` og `reason` |
| `oneuptime.license.sync.count` | Teller | `1` | `outcome` | Sjekker av Enterprise-lisensen, etter `outcome` |
| `oneuptime.billing.webhook.count` | Teller | `1` | `billing.event.type`, `outcome` | Hendelser fra faktureringsleverandøren som ble håndtert, etter `billing.event.type` og `outcome` |
| `oneuptime.billing.metered_report.count` | Teller | `1` | `billing.product`, `outcome` | Bruksrapporter sendt til fakturering, etter `billing.product` og `outcome` |
| `oneuptime.billing.metered_report.pass.count` | Teller | `1` | `event` | Gjennomganger av den daglige bruksrapporten over alle prosjekter, etter `event`: `started` eller `finished` |
| `oneuptime.billing.metered_report.pass.duration` | Histogram | `s` | — | Hvor lang tid en gjennomgang tok |
| `oneuptime.billing.metered_report.pass.projects_left` | Måler | `1` | — | Prosjekter gjennomgangen som pågår, fortsatt skal rapportere |
| `oneuptime.marketplace.usage_report.count` | Teller | `1` | `marketplace.provider`, `outcome` | Bruksrapporter sendt til en skymarkedsplass, etter `marketplace.provider` og `outcome` |

## Feilsøking

:::details Ingenting kommer frem
Sjekk at både endepunktet og headerne, eller `none`, er satt, og på Docker Compose at bryteren `DISABLE_TELEMETRY_FOR_*` for hver tjeneste er `false`. Start så OneUptime på nytt. Når den starter, logger den en advarsel når den ikke kan lese en header, eller når den ikke sender noe, og sier hvorfor.
:::

:::details Overvåk denne OneUptime er på, og ingenting kommer frem
Siden for den i Admin Dashboard sier hvorfor når den kan se det: Miljøet nevner et eget endepunkt, som tjenestene sender til i stedet; `DISABLE_TELEMETRY_INGESTION` er `true`, så denne serveren tar ikke inn telemetri; eller prosjektets inntaksnøkkel ble slettet, slått av eller har utløpt, og å slå bryteren av og på igjen lager en ny. En global sonde begynner å sende ved neste innsjekking hos OneUptime, innen ett minutt.
:::

:::details Målingsporten svarer ikke
OneUptime logger én linje som sier hvorfor når den starter: Innstillingen er ikke en port, en annen prosess holder porten, eller tjenestens egen telemetri er slått av. På Docker Compose er porten ikke publisert: Skrap den fra OneUptimes Docker-nettverk, og en sondes på `127.0.0.1` på serveren dens.
:::

:::details Ingen ServiceMonitor eller PrometheusRule ble laget
Klyngen har ingen CRD-er for Prometheus Operator, og notatene `helm install` skrev ut, sier det. Installer Prometheus Operator, som kube-prometheus-stack installerer, og kjør så `helm upgrade` på nytt.
:::

:::details Prometheus skraper ikke ServiceMonitor-en
Prometheus-en din velger ServiceMonitor-er og regler etter etikettene deres. Sett etiketten dens i `metrics.serviceMonitor.labels` og `metrics.prometheusRule.labels`, som `release: kube-prometheus-stack`.
:::

:::details Et antall bare vokser i et OneUptime-prosjekt
Målingene kommer som løpende summer. Sett temporaliteten for målingene til `delta`, som i [Et OneUptime-prosjekt](#et-oneuptime-prosjekt).
:::

## Neste steg

:::cards
- [Målinger for varslingslevering](/docs/self-hosted/notification-delivery-metrics): Hva varslingsmålingene teller, og SLO-er du kan sette på dem.
- [PromQL](/docs/telemetry/promql): Lag diagrammer og spørringer av hvilke som helst av disse målingene i et prosjekt.
- [Målingsmonitor](/docs/monitor/metrics-monitor): Varsle på hvilken som helst av dem.
- [Arkitektur](/docs/self-hosted/architecture): Tjenestene de kommer fra.
:::
