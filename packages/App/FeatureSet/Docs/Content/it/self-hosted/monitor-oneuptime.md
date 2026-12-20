# Monitorare OneUptime

OneUptime registra come sta andando mentre è in esecuzione: le richieste a cui risponde, i job che mette in coda ed esegue, i suoi database, il suo event loop, la telemetria che acquisisce e le notifiche che invia, con tracce e log dello stesso lavoro. Inviali a un progetto OneUptime, a un OpenTelemetry Collector, a Datadog, oppure a Prometheus e Grafana, e vedrai una coda lenta o un job che fallisce prima delle persone che contano su OneUptime.

:::cards
- [Inviarla a questo OneUptime](#inviarla-a-questo-oneuptime): Un interruttore nell'Admin Dashboard, con un progetto, una dashboard e degli avvisi.
- [Attivarla](#attivarla): Le impostazioni dell'esportatore e l'interruttore di ogni servizio Docker Compose.
- [Dove inviarla](#dove-inviarla): Un progetto OneUptime, un collector, Datadog, Prometheus.
- [Avvisi da cui partire](#avvisi-da-cui-partire): Sette avvisi, ciascuno con la sua query.
- [Le metriche](#le-metriche): Ogni metrica, con la sua unità e i suoi attributi.
:::

## Come funziona

```mermaid title="Due vie d'uscita"
flowchart TB
    oneuptime["I servizi di OneUptime:<br/>app, worker, sonde, runner"]
    otlp["OTLP su HTTP:<br/>tracce, metriche, log"]
    scrape["/metrics su una porta<br/>di ogni servizio"]
    backend["Un progetto OneUptime,<br/>un collector, Datadog,<br/>Prometheus"]
    prometheus["Prometheus,<br/>poi Grafana"]
    oneuptime -->|"invia"| otlp
    otlp --> backend
    oneuptime -->|"espone"| scrape
    prometheus -->|"fa lo scrape"| scrape
```

OneUptime invia le sue tracce, metriche e log su OTLP all'endpoint che imposti, e può anche esporre le stesse metriche nel formato di Prometheus, perché un Prometheus ne faccia lo scrape. Usa l'una o l'altra via, o entrambe: leggono le stesse metriche.

## Prima di iniziare

- **Inviala a un altro OneUptime, dove puoi.** OneUptime Cloud, o una seconda installazione, continua ad avvisarti mentre questa è lenta o inattiva. Un'installazione che sorveglia se stessa, come quella che configura [Inviarla a questo OneUptime](#inviarla-a-questo-oneuptime), smette di avvisare chiunque quando si ferma, e mentre è sovraccarica la sua stessa telemetria si aggiunge al carico.
- **Tieni il livello di log a INFO quando invia a se stesso.** A DEBUG, OneUptime scrive nel log mentre acquisisce la telemetria, quindi i log che invia a se stesso producono altri log, e questi altri ancora. L'interruttore dell'Admin Dashboard tiene i log che invia a INFO e oltre. Con un tuo endpoint che è questo OneUptime, lascia `LOG_LEVEL` in `config.env`, o `logLevel` nel chart Helm, a `INFO` o oltre.
- **Sorveglialo anche dall'esterno.** La sua telemetria si ferma quando si ferma lui. Fagli inviare un heartbeat a OneUptime Cloud, con `SELF_HEARTBEAT_URL` in Docker Compose o `selfMonitoring.heartbeatUrl` nel chart Helm, e saprai quando si ferma. Le guide [Docker Compose](/docs/installation/docker-compose) e [Kubernetes e Helm](/docs/installation/kubernetes) spiegano come, in Sorvegliare OneUptime dall'esterno.

## Inviarla a questo OneUptime

Su un OneUptime self-hosted, un solo interruttore invia la sua telemetria a un progetto tutto suo, senza modifiche a `config.env` o ai valori Helm, e senza riavvio. Un amministratore master apre **Pannello amministratore → Impostazioni → Server → Monitora questo OneUptime**, che si apre anche dalla riga **Monitora OneUptime** in fondo a **Integrità di OneUptime**, e attiva **Invia la telemetria di OneUptime**. L'interruttore crea questi elementi, o ritrova quelli che aveva creato prima:

- Un progetto, **OneUptime (this instance)**, di proprietà dell'amministratore master che lo ha attivato.
- Una [chiave di acquisizione](/docs/telemetry/ingestion-keys) di tipo Server al suo interno, con cui inviano i servizi di OneUptime.
- Una dashboard, **OneUptime**: richieste e risposte 5xx per route, i job in attesa in ogni coda, le connessioni del database, ciò che l'acquisizione ha accettato e rifiutato, l'event loop e la memoria di ogni servizio, e le notifiche inviate e non riuscite.
- Un [monitor metriche](/docs/monitor/metrics-monitor) per ciascuno degli [avvisi più sotto](#avvisi-da-cui-partire) tranne `OneUptimeMetricsDown`, che legge una serie registrata solo da Prometheus. Ciascuno apre un avviso.

Entro un minuto, ogni processo del server OneUptime inizia a inviarvi le sue metriche, tracce e log, come servizio `api`, e così fa anche ogni sonda globale alla sua prossima comunicazione con OneUptime, come `probe`. La pagina elenca ogni servizio man mano che arriva, con l'ultima volta in cui si è fatto sentire. Le sonde di un progetto, il Runner e l'ingress non vi inviano nulla.

Finché è attivo:

- **Gli interruttori dei singoli servizi cedono il passo.** Un `DISABLE_TELEMETRY_FOR_APP` o un `DISABLE_TELEMETRY_FOR_PROBE` a `true`, o un `disableTelemetryCollection` a `true` nel chart Helm, non tiene più spenta la telemetria del server e delle sonde globali.
- **Un tuo endpoint ha la precedenza.** Un servizio il cui ambiente ne indica uno, con `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` o `openTelemetryExporter.endpoint`, invia lì come prima, e non a questo progetto. La pagina lo segnala.
- **Non si alimenta da solo.** I log che invia si fermano a INFO, qualunque cosa dica `LOG_LEVEL`. Le richieste che portano dentro la sua stessa telemetria non vengono né tracciate né registrate nel log a DEBUG, e tutto ciò che invia porta l'attributo di risorsa `oneuptime.self`, impostato a `true`.

Disattiva l'interruttore, e ogni servizio smette di inviare entro un minuto. Il progetto, la sua dashboard, i suoi monitor e i loro dati restano, e riattivandolo si invia di nuovo allo stesso progetto. Una dashboard o un monitor che hai eliminato non viene ricreato. Un progetto eliminato viene ricreato, con tutto il suo contenuto, e una chiave eliminata, disattivata o scaduta viene sostituita.

Il progetto sta sullo stesso OneUptime che sorveglia, quindi tace quando OneUptime si ferma. Mantieni anche un heartbeat verso un altro OneUptime, come dice [Prima di iniziare](#prima-di-iniziare): la pagina mostra se quell'heartbeat riceve risposta. OneUptime Cloud non ha questo interruttore, perché lo sorveglia il suo team.

## Attivarla

Punta OneUptime a un endpoint che accetta OTLP su HTTP:

:::tabs
@tab Kubernetes
```yaml
openTelemetryExporter:
  endpoint: https://oneuptime.example.com/otlp
  headers: x-oneuptime-token=YOUR_INGESTION_KEY
```
La inviano tutti i pod che eseguono il codice di OneUptime: `app`, `worker`, le sonde, `nginx`, il Runner globale e gli altri. Un workload il cui `disableTelemetryCollection` è `true` non invia nulla; ciascuno è `false` per impostazione predefinita.
@tab Docker Compose
```bash
OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT=https://oneuptime.example.com/otlp
OPENTELEMETRY_EXPORTER_OTLP_HEADERS=x-oneuptime-token=YOUR_INGESTION_KEY
DISABLE_TELEMETRY_FOR_APP=false
DISABLE_TELEMETRY_FOR_PROBE=false
DISABLE_TELEMETRY_FOR_RUNNER=false
DISABLE_TELEMETRY_FOR_INGRESS=false
```
Impostale in `config.env`, poi esegui `npm start`. Ogni servizio ha un suo interruttore, e ciascuno è `true` in `config.example.env`, quindi un servizio non invia nulla finché il suo interruttore non è `false`.
:::

| Interruttore | I servizi Docker Compose che copre |
| --- | --- |
| `DISABLE_TELEMETRY_FOR_APP` | `app`, e i `worker`, `critical-worker` e `telemetry-writer` che aggiunge `docker-compose.scale.yml` |
| `DISABLE_TELEMETRY_FOR_PROBE` | `probe-1` e `probe-2` |
| `DISABLE_TELEMETRY_FOR_RUNNER` | `global-runner`, che esegue i runbook e le correzioni di codice |
| `DISABLE_TELEMETRY_FOR_INGRESS` | `ingress`, l'nginx davanti a OneUptime |

OneUptime aggiunge da sé `/v1/traces`, `/v1/metrics` e `/v1/logs` all'endpoint. Senza un'intestazione non invia nulla: scrivi ciascuna come `name=value` e separane più d'una con `;`. Per un collector che non chiede intestazioni, come un OpenTelemetry Collector, il Datadog Agent o Prometheus, imposta le intestazioni a `none`. All'avvio, OneUptime registra un avvertimento nel log quando non invia nulla, e dice perché.

### Le impostazioni

| Docker Compose (`config.env`) | Chart Helm | Che cosa fa |
| --- | --- | --- |
| `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | `openTelemetryExporter.endpoint` | Dove inviare tracce, metriche e log, su OTLP e HTTP |
| `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` | `openTelemetryExporter.headers` | Le intestazioni con cui inviarli, oppure `none` |
| — | `openTelemetryExporter.existingSecret.name` | Un tuo Secret che contiene le intestazioni, così che nessuna specifica di pod le contenga |
| `OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY` | `openTelemetryExporter.metricsTemporality` | `delta` per un progetto OneUptime; vuoto, cioè totali progressivi, per Prometheus e la maggior parte degli altri backend |
| `OPENTELEMETRY_TRACES_SAMPLE_RATIO` | `openTelemetryExporter.tracesSampleRatio` | La quota di richieste, job ed esecuzioni pianificate di cui vengono inviate le tracce, da `0` a `1` |
| `OPENTELEMETRY_PROMETHEUS_PORT` | `metrics.prometheus.port` | La porta dell'endpoint Prometheus: vedi [Prometheus e Grafana](#prometheus-e-grafana) |

## Dove inviarla

### Un progetto OneUptime

Inviala a un progetto su OneUptime Cloud, con `https://oneuptime.com/otlp` come endpoint, o su una tua seconda installazione. Crea in quel progetto una [chiave di acquisizione](/docs/telemetry/ingestion-keys) di tipo Server e inviala come `x-oneuptime-token=YOUR_INGESTION_KEY`. Per un progetto su questo OneUptime, l'interruttore dell'Admin Dashboard crea per te il progetto e la sua chiave: vedi [Inviarla a questo OneUptime](#inviarla-a-questo-oneuptime).

Imposta la temporalità delle metriche a `delta`: i grafici del progetto sommano i punti di ogni passo, quindi leggono con esattezza i conteggi e i percentili di un intervallo di tempo solo dai delta. I servizi compaiono in **Telemetria**, ciascuno con il proprio nome. Visualizza in un grafico qualsiasi metrica nell'[Esploratore metriche](/docs/telemetry/metrics-explorer), o interrogala con [PromQL](/docs/telemetry/promql), dove i nomi degli [avvisi più sotto](#avvisi-da-cui-partire) funzionano così come sono. Per essere avvisato, crea un [monitor metriche](/docs/monitor/metrics-monitor) che sorvegli un'espressione PromQL.

### Un OpenTelemetry Collector

Un collector accetta OTLP su HTTP sulla porta 4318 e lo inoltra a qualsiasi backend raggiungano i suoi esportatori:

```yaml title="otel-collector.yaml"
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
```

Imposta l'endpoint di OneUptime sul collector, ad esempio `http://otel-collector:4318`, e le sue intestazioni a `none`.

### Datadog

Il Datadog Agent accetta OTLP una volta attivato il suo receiver. Avvia l'Agent con `DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318`, e con `DD_LOGS_ENABLED=true` e `DD_OTLP_CONFIG_LOGS_ENABLED=true` per i log. Poi imposta l'endpoint di OneUptime sull'Agent, ad esempio `http://datadog-agent:4318`, e le sue intestazioni a `none`.

### Prometheus e Grafana

Prometheus legge le metriche di OneUptime in uno di due modi:

- **Ne fa lo scrape.** Ogni servizio OneUptime espone le sue metriche nel formato di Prometheus su `/metrics`, sulla porta indicata da `OPENTELEMETRY_PROMETHEUS_PORT` (`metrics.prometheus` nel chart Helm). Il chart può aggiungere un ServiceMonitor, gli avvisi più sotto e una dashboard Grafana. Non serve alcun endpoint OTLP.
- **Gliele invia OneUptime.** Avvia Prometheus 3 con `--web.enable-otlp-receiver` e imposta l'endpoint di OneUptime a `http://prometheus:9090/api/v1/otlp`, le sue intestazioni a `none` e la temporalità delle metriche vuota. Prometheus aggiunge allora l'unità di ogni metrica al suo nome, `http_server_request_duration_milliseconds_bucket` per `http.server.request.duration`, e un gauge in `1` termina in `_ratio`. La sua etichetta `job` è il nome del servizio. Gli avvisi e la dashboard più sotto leggono i nomi dello scrape: aggiungi l'unità a ogni nome per leggerli in questo modo.

I nomi dello scrape sono i nomi delle metriche con `_` al posto di ogni `.`. Un contatore termina in `_total`, un istogramma è `_bucket`, `_sum` e `_count`, e l'unità non compare nel nome: `worker.job.count` è `worker_job_count_total`, e `http.server.request.duration` è `http_server_request_duration_bucket`. Gli attributi di ogni metrica sono le sue etichette, anch'esse con `_` al posto di `.`. `target_info` contiene gli attributi propri del servizio, come `service_name`. Contatori e istogrammi sono totali progressivi, qualunque cosa dica la temporalità delle metriche. Ogni metrica mantiene al massimo 5.000 serie in ogni servizio, come fa l'esportazione OTLP.

La porta non è mai pubblica. Il chart Helm la espone tramite un Service ClusterIP proprio di ogni workload, `<release>-<workload>-metrics`, che nessun ingress, route del Gateway o LoadBalancer espone. Docker Compose non pubblica alcuna porta per essa.

#### Su Kubernetes

Con kube-prometheus-stack, il cui Prometheus e il cui Grafana trovano ciò che porta come etichetta il nome della sua release:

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

- `serviceMonitor` aggiunge un ServiceMonitor, `<release>-metrics`, che fa lo scrape dei pod `app`, `worker`, `critical-worker`, `telemetry-writer`, `ingest` e delle sonde, ogni workload attivo che invia telemetria. Attiva anche la porta delle metriche.
- `prometheusRule` aggiunge gli [avvisi più sotto](#avvisi-da-cui-partire) come PrometheusRule, `<release>-metrics`.
- `grafanaDashboard` aggiunge una ConfigMap, `<release>-grafana-dashboard`, con l'etichetta `grafana_dashboard: "1"`, che il sidecar di Grafana carica. `metrics.grafanaDashboard.namespace` la mette nel namespace di Grafana invece che in quello della release.

Ciascuno è disattivato per impostazione predefinita. Il ServiceMonitor e la PrometheusRule vengono creati solo dove il cluster ha i CRD del Prometheus Operator; altrove, `helm install` riesce comunque, e le sue note dicono che cosa è stato tralasciato. Con una tua configurazione di scrape, invece, imposta solo `metrics.prometheus.enabled: true` e fai lo scrape della porta `metrics` dei Service `<release>-<workload>-metrics`.

#### Su Docker Compose

Scegli la porta, poi attiva la telemetria dell'app, in `config.env`:

```bash
OPENTELEMETRY_PROMETHEUS_PORT=9464
DISABLE_TELEMETRY_FOR_APP=false
```

Esegui `npm start`. La porta non è pubblicata: esegui Prometheus sulla rete Docker di OneUptime e fai lo scrape del servizio tramite il suo nome. I `worker`, `critical-worker` e `telemetry-writer` di `docker-compose.scale.yml` espongono le loro sulla stessa porta.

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

Le sonde condividono la rete del server stesso, quindi ciascuna serve le sue metriche solo su `127.0.0.1`, su una porta propria: imposta `GLOBAL_PROBE_1_PROMETHEUS_PORT`, e `GLOBAL_PROBE_2_PROMETHEUS_PORT` per una seconda sonda, e imposta `DISABLE_TELEMETRY_FOR_PROBE=false` per attivare la loro telemetria. Un Prometheus sullo stesso server fa lo scrape di `127.0.0.1` su quelle porte.

#### La dashboard di Grafana

La dashboard del chart, `HelmChart/Public/oneuptime/files/grafana-dashboard.json` nel repository di OneUptime, si importa in qualsiasi Grafana: apri **Dashboard**, fai clic su **Nuovo** e poi su **Importa**, e incollala. Chiede la sorgente dati Prometheus che fa lo scrape di OneUptime, e ha una riga per richieste, job e code, processi, database, acquisizione della telemetria e notifiche. I suoi pannelli partono da queste query:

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

## Avvisi da cui partire

Sette avvisi che servono alla maggior parte delle installazioni, con le soglie usate dalla PrometheusRule del chart Helm. Ogni query legge i nomi dello scrape. Il chart mette `namespace="oneuptime", job=~"oneuptime-.+-metrics"` in ogni selettore, per una release chiamata `oneuptime` nel namespace `oneuptime`, così che leggano solo i pod di quella release. Con un tuo Prometheus, metti al suo posto il selettore dei tuoi job di scrape di OneUptime, ad esempio `job=~"oneuptime-.+"`.

In un progetto OneUptime, crea un [monitor metriche](/docs/monitor/metrics-monitor) che sorvegli l'espressione, senza il selettore, e con il suo confronto spostato in **Quando avvisare**.

### OneUptimeCriticalJobFailing

Un job della coda `WorkerCritical` è fallito o è andato in timeout 3 volte o più in 15 minuti. Quella coda esegue gli avvisi di reperibilità, le escalation e i controlli di heartbeat, di stato online e degli SLA, quindi avvisi di reperibilità e incidenti potrebbero non partire. Scatta dopo 5 minuti, come critico.

```text title="PromQL"
sum by (namespace, messaging_operation_name) (
  increase(worker_job_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", messaging_destination_name="WorkerCritical", outcome=~"failure|timeout"}[15m])
) >= 3
```

Gli errori del job sono nei log del worker, sotto il nome del job, o nei log dei worker critici dove gestiscono quella coda.

### OneUptimeCronFailing

Un job pianificato è fallito 3 volte o più in 15 minuti. In una sonda, questi job recuperano i monitor che controlla e segnalano che è attiva. Scatta dopo 5 minuti.

```text title="PromQL"
sum by (namespace, job, cron_job) (
  increase(oneuptime_cron_run_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", outcome="error"}[15m])
) >= 3
```

Gli errori del job sono nei log del servizio che lo esegue.

### OneUptimeQueueBacklogGrowing

Più di 1.000 job attendono in una coda, e più di quanti ne attendessero 30 minuti fa: i worker li prendono più lentamente di quanto arrivino. Scatta dopo 15 minuti.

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

Aggiungi worker, o trova il job lento nelle tracce del worker: `worker.job.duration` e `worker.job.wait.duration` mostrano in quale coda si trova.

### OneUptimeEventLoopLagHigh

L'event loop di un processo è stato in ritardo di oltre 500 ms (p99) per 10 minuti: ogni richiesta, job e timer di quel processo attende altrettanto. Lo causano un limite di CPU che rallenta il pod, o un'unica attività lunga che non cede mai il controllo.

```text title="PromQL"
max by (namespace, job, pod) (
  process_runtime_nodejs_eventloop_lag{namespace="oneuptime", job=~"oneuptime-.+-metrics", quantile="p99"}
) > 500
```

Ogni lettura del ritardo copre il tempo trascorso dalla precedente. Con attivi sia l'esportazione OTLP sia l'endpoint Prometheus, si danno il turno, quindi ciascuno vede una parte del tempo, e un picco breve può comparire in uno solo dei due.

### OneUptimeDatabaseConnectionsWaiting

Le query di un processo hanno atteso una connessione PostgreSQL per 10 minuti: il suo pool è pieno.

```text title="PromQL"
max by (namespace, job, pod, db_pool_role) (
  db_client_connection_count{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="pending"}
) > 0
```

Cerca le query lente in `db.client.operation.duration` e nelle tracce, oppure dai al pool più connessioni, entro i limiti di PostgreSQL.

### OneUptimeServerErrors

Più del 5% delle richieste a cui un servizio ha risposto in 5 minuti erano errori 5xx, mentre rispondeva a più di una richiesta ogni 10 secondi, per 10 minuti.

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

Le cause degli errori sono nei log e nelle tracce del servizio. `http.route` dice quale route li restituisce.

### OneUptimeMetricsDown

Prometheus non è riuscito a fare lo scrape di un pod di OneUptime per 5 minuti: è inattivo, si sta riavviando o non espone le sue metriche, e intanto gli altri avvisi non possono vederlo.

```text title="PromQL"
up{namespace="oneuptime", job=~"oneuptime-.+-metrics"} == 0
```

Legge `up`, che Prometheus registra a ogni scrape, quindi un progetto OneUptime non ha questa serie. Lì, fai avvisare un monitor quando le metriche smettono di arrivare, e sorveglia OneUptime dall'esterno con un heartbeat.

## Le metriche

Ogni metrica che OneUptime registra su se stesso, per ciò che misura. I nomi sono quelli di OpenTelemetry; nello scrape, un `.` diventa `_`, come in [Prometheus e Grafana](#prometheus-e-grafana). Un contatore cresce soltanto: leggine il tasso. Un istogramma conta i valori in bucket: leggine i percentili. Un gauge, come un contatore up-down, è un valore com'è ora; nel formato di Prometheus, un contatore up-down è un gauge.

Ogni attributo assume uno di pochi valori, come il nome di una coda o lo schema di una route, mai una persona o un record. Le eccezioni sono `oneuptime.telemetry.ingest.dropped.count`, che indica il progetto e il filtro di scarto, e le metriche delle notifiche, che indicano un canale personalizzato. Ogni metrica porta anche gli attributi propri del servizio: `service.name` e, su Kubernetes, il suo pod, namespace e nodo.

Una metrica compare quando OneUptime la registra per la prima volta: quella di una sonda solo nelle sonde, e quella di un job quando un job viene eseguito.

This release records the tables of HTTP requests; background jobs and queues; scheduled jobs; Valkey, caches and locks; health checks, logs and faults; telemetry ingestion; probes; notifications and on-call; live updates; workflows, runbooks, the runner and AI; and sign-ins, limits, billing and integrations, but for what the note above each leaves out. It does not record the other tables yet, so their metrics, and the panels and alerts that read them, stay empty: databases. The Node.js processes table is the Node.js server's: a Rust server has no event loop or JavaScript heap to measure, so `OneUptimeEventLoopLagHigh` never fires.

### Richieste HTTP

Ogni richiesta a cui risponde un server OneUptime, e ogni richiesta che fa a un altro server. `http.route` è lo schema della route, come `/api/monitor/:id`, oppure `unmatched` per una richiesta che nessuna route ha preso: mai l'indirizzo stesso. This release records the requests a server answers, and not yet those it makes to other servers: `http.client.request.count` and `http.client.request.duration`.

| Metrica | Tipo | Unità | Attributi | Che cosa misura |
| --- | --- | --- | --- | --- |
| `http.server.request.count` | Contatore | `1` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Richieste a cui ha risposto |
| `http.server.request.duration` | Istogramma | `ms` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Quanto ha impiegato a rispondere a ogni richiesta |
| `http.server.active_requests` | Contatore up-down | `1` | `http.request.method` | Richieste a cui sta rispondendo ora |
| `http.server.request.body.size` | Istogramma | `By` | `http.request.method`, `http.route` | La dimensione del corpo di ogni richiesta |
| `http.server.response.body.size` | Istogramma | `By` | `http.request.method`, `http.route`, `status_class` | La dimensione del corpo di ogni risposta |
| `http.client.request.count` | Contatore | `1` | `http.request.method`, `http.response.status_code`, `http.response.status_class`, `http.client.target`, `http.client.library` | Richieste che OneUptime ha fatto ad altri server: `http.client.target` è `internal` per i suoi servizi, `external` per gli altri |
| `http.client.request.duration` | Istogramma | `ms` | `http.request.method`, `http.response.status_class`, `http.client.target`, `http.client.library` | Quanto è durata ciascuna di quelle richieste |

### Job in background e code

I job che OneUptime mette in coda in PostgreSQL ed esegue in background: acquisizione della telemetria, notifiche, avvisi di reperibilità, risultati dei monitor e il resto. `messaging.destination.name` è la coda, e `messaging.operation.name` il job.

| Metrica | Tipo | Unità | Attributi | Che cosa misura |
| --- | --- | --- | --- | --- |
| `worker.job.count` | Contatore | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Job eseguiti, per `outcome`: `success`, `failure`, `timeout`, oppure `delayed` per un job rimesso nella sua coda per essere eseguito più tardi |
| `worker.job.duration` | Istogramma | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Quanto è durato ogni job |
| `worker.job.active` | Contatore up-down | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Job in esecuzione ora |
| `worker.job.wait.duration` | Istogramma | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Quanto ha atteso ogni job nella sua coda prima che un worker lo avviasse |
| `worker.job.retry.count` | Contatore | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Job riavviati dopo un tentativo non riuscito |
| `worker.job.stalled.count` | Contatore | `1` | `messaging.system`, `messaging.destination.name` | Job il cui worker ha smesso di rinnovarne il lock prima che finissero |
| `worker.error.count` | Contatore | `1` | `messaging.system`, `messaging.destination.name` | Errori del worker stesso di una coda, come una connessione a PostgreSQL persa |
| `queue.enqueue.count` | Contatore | `1` | `messaging.system`, `messaging.destination.name`, `outcome` | Job aggiunti a una coda, per `outcome`: `enqueued`, `deduplicated`, oppure `error` per uno che non è stato possibile aggiungere, come uno rifiutato mentre il Valkey delle code non è raggiungibile |
| `queue.size` | Gauge | `1` | `messaging.system`, `messaging.destination.name`, `state` | Job in ogni coda ora, per `state`: `waiting`, `active`, `delayed`, `failed` e gli altri |

### Job pianificati

I job che OneUptime esegue secondo una pianificazione, come il recupero dei monitor da parte delle sonde o la pulizia dei dati vecchi. `cron.job` è il nome del job.

| Metrica | Tipo | Unità | Attributi | Che cosa misura |
| --- | --- | --- | --- | --- |
| `oneuptime.cron.run.count` | Contatore | `1` | `cron.job`, `cron.runner`, `outcome` | Esecuzioni, per `outcome`: `success`, `error` o `skipped` |
| `oneuptime.cron.run.duration` | Istogramma | `ms` | `cron.job`, `cron.runner`, `outcome` | Quanto è durata ogni esecuzione |
| `oneuptime.cron.skipped.count` | Contatore | `1` | `cron.job`, `reason` | Esecuzioni saltate, ad esempio quando l'esecuzione precedente teneva ancora il lock del job |

### Database

PostgreSQL, ClickHouse e Valkey di OneUptime stesso. `db.system.name` indica il database, e `db.pool.role` il pool PostgreSQL: `primary` o `replica`.

| Metrica | Tipo | Unità | Attributi | Che cosa misura |
| --- | --- | --- | --- | --- |
| `db.client.operation.count` | Contatore | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Query e comandi eseguiti |
| `db.client.operation.duration` | Istogramma | `ms` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Quanto è durato ciascuno |
| `db.client.error.count` | Contatore | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `error.type` | Query e operazioni del pool non riuscite, per `error.type` |
| `db.client.slow_query.count` | Contatore | `1` | `db.system.name`, `cause` | Query più lente della soglia delle query lente, per `cause`: il `database`, oppure l'`event_loop` del processo stesso |
| `db.client.lock_contention.count` | Contatore | `1` | `db.system.name`, `db.response.status_code` | Timeout dei lock (55P03) e deadlock (40P01) di PostgreSQL |
| `db.client.timeout.count` | Contatore | `1` | `db.system.name`, `reason` | Query, e attese di una connessione, andate in timeout |
| `db.client.connection.count` | Gauge | `1` | `db.system.name`, `db.pool.role`, `state` | Connessioni PostgreSQL di ogni pool, per `state`: `used`, `idle`, oppure `pending` per una query che ne attende una |
| `oneuptime.db.read_replica.read.count` | Contatore | `1` | `db.system.name`, `outcome` | Letture servite dalla replica di lettura, o rimaste sul primario, per `outcome` |
| `oneuptime.db.queue_job_connections.running` | Gauge | `1` | — | Connessioni PostgreSQL che i job in background tengono ora, entro la loro quota del pool |
| `oneuptime.db.queue_job_connections.waiting` | Gauge | `1` | — | Job in background in attesa ora di una connessione PostgreSQL della loro quota |

### Valkey, cache e lock

This release records the reconnections to Valkey and whether it is connected, the lookups of the cache every server shares, and the locks and permits, and not yet the in-memory caches' lookups and `oneuptime.cache.eviction.count`. `oneuptime.cache.rule_set.generation.count` stays empty: a Rust server keeps no project's rules between the incidents and alerts it creates, reading them each time, so no generation of them starts.

| Metrica | Tipo | Unità | Attributi | Che cosa misura |
| --- | --- | --- | --- | --- |
| `oneuptime.redis.reconnect.count` | Contatore | `1` | `redis.client` | Riconnessioni a Valkey, per `redis.client`: `primary`, `bullmq` per le code, `bullmq-fail-fast` per i job aggiunti al di fuori di un job di una coda, che vengono rifiutati mentre il Valkey delle code non è disponibile, oppure `job-data` per i dati che i job in coda leggono da un Valkey delle code separato |
| `oneuptime.redis.connected` | Gauge | `1` | `redis.client` | `1` mentre il client è connesso a Valkey, `0` mentre non lo è |
| `oneuptime.cache.request.count` | Contatore | `1` | `cache.tier`, `outcome` | Ricerche nella cache, per `cache.tier` e `outcome`: `hit`, `miss` o `error` |
| `oneuptime.cache.eviction.count` | Contatore | `1` | `cache.tier`, `reason` | Voci che una cache in memoria ha scartato o rifiutato, per `reason` |
| `oneuptime.cache.rule_set.generation.count` | Contatore | `1` | `scope`, `cause` | Volte in cui sono cambiate le regole conservate dei progetti, così che ogni processo le ha rilette |
| `oneuptime.semaphore.acquire.count` | Contatore | `1` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Tentativi di prendere un lock o un permesso condiviso tramite Valkey, per `outcome` |
| `oneuptime.semaphore.acquire.duration` | Istogramma | `ms` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Quanto è durato ogni tentativo |
| `oneuptime.semaphore.lock_lost.count` | Contatore | `1` | `semaphore.kind`, `semaphore.namespace` | Lock e permessi persi prima di essere rilasciati |

### Processi Node.js

Le registra ogni processo di OneUptime. Nel formato di Prometheus, `process.runtime.nodejs.eventloop.lag` ha un'etichetta `quantile` al posto di un suo attributo: `mean`, `p99` o `max`.

| Metrica | Tipo | Unità | Attributi | Che cosa misura |
| --- | --- | --- | --- | --- |
| `process.runtime.nodejs.eventloop.lag` | Gauge | `ms` | `quantile` | Con quanto ritardo l'event loop ha eseguito ciò che era previsto, dall'ultima lettura: il primo numero da leggere quando OneUptime è lento |
| `process.runtime.nodejs.eventloop.utilization` | Gauge | `1` | — | La quota di tempo in cui l'event loop è stato occupato dall'ultima lettura, da 0 a 1 |
| `process.runtime.nodejs.cpu.utilization` | Gauge | `1` | — | La quota di un core di CPU che il processo ha usato dall'ultima lettura; oltre 1 su più core |
| `process.runtime.nodejs.memory.heap.used` | Gauge | `By` | — | Heap JavaScript in uso |
| `process.runtime.nodejs.memory.heap.total` | Gauge | `By` | — | Heap JavaScript allocato |
| `process.runtime.nodejs.memory.heap.limit` | Gauge | `By` | — | L'heap massimo che il processo può usare |
| `process.runtime.nodejs.memory.heap.utilization` | Gauge | `1` | — | Heap in uso, come quota di quel limite, da 0 a 1 |
| `process.runtime.nodejs.memory.rss` | Gauge | `By` | — | Tutta la memoria che il processo occupa |
| `process.runtime.nodejs.memory.external` | Gauge | `By` | — | Memoria di oggetti fuori dall'heap trattenuti da oggetti JavaScript |
| `process.runtime.nodejs.memory.array_buffers` | Gauge | `By` | — | Memoria dei buffer, inclusi quelli di Node.js stesso |
| `process.runtime.nodejs.gc.duration` | Istogramma | `ms` | `gc.type` | Per quanto ogni garbage collection ha messo in pausa il processo, per `gc.type` |
| `process.runtime.nodejs.active_resources` | Gauge | `1` | — | Handle e richieste che tengono in esecuzione il processo: socket, timer, file |
| `process.runtime.nodejs.uptime` | Gauge | `s` | — | Da quanto tempo è in esecuzione il processo |

### Controlli di stato, log ed errori

This release records the answers to the status checks and the lines OneUptime logs, and not yet the errors it met: `oneuptime.fault.count`. It sends no log lines over OTLP yet, so it records none of `otel.sdk.processor.log.processed`, `otel.sdk.processor.log.queue.size` and `otel.sdk.processor.log.queue.capacity`.

| Metrica | Tipo | Unità | Attributi | Che cosa misura |
| --- | --- | --- | --- | --- |
| `status.check.success` | Contatore | `1` | — | Risposte a `/status` |
| `status.ready.success` | Contatore | `1` | — | Risposte a `/status/ready` che dicevano pronto |
| `status.ready.failed` | Contatore | `1` | — | Risposte a `/status/ready` che dicevano non pronto |
| `status.live.success` | Contatore | `1` | — | Risposte a `/status/live` che dicevano attivo |
| `status.live.failed` | Contatore | `1` | — | Risposte a `/status/live` che dicevano non attivo |
| `status.dependency.check.count` | Contatore | `1` | `dependency`, `outcome` | Risposte a `/status/database`, `/status/analytics-database` e `/status/global-cache`, per `dependency` e `outcome` |
| `oneuptime.log.count` | Contatore | `1` | `severity` | Righe che OneUptime ha scritto nel log, per `severity` |
| `oneuptime.fault.count` | Contatore | `1` | `error.class`, `error.type` | Errori che OneUptime ha incontrato, per `error.class` e `error.type`, compresi quelli tenuti fuori dal suo elenco Problemi |
| `otel.sdk.processor.log.processed` | Contatore | `1` | `error.type` | Righe di log inviate su OTLP; `error.type` dice `queue_full` o `export_failed` per quelle perse |
| `otel.sdk.processor.log.queue.size` | Gauge | `1` | — | Righe di log in attesa di essere inviate |
| `otel.sdk.processor.log.queue.capacity` | Gauge | `1` | — | Il numero massimo di righe che quella coda contiene prima di scartare le nuove |

### Acquisizione della telemetria

I log, le metriche, le tracce e il resto che OneUptime acquisisce per i suoi progetti. `telemetry.signal` è il tipo, come `logs` o `traces`, e `telemetry.surface` il modo in cui è arrivato: OTLP, un endpoint compatibile, un caricamento. This release records the requests each route and protocol takes in, the MQTT clients connected, the records kept and dropped, the rows written to ClickHouse, the batches the write-ahead log hands on and what it holds, and the telemetry writer's work; decoded sizes are those of OTLP's own payloads, over HTTP and gRPC. Of the requests and batches refused, it counts those refused for their key, a budget or the telemetry queue, those over OTLP's size, the publishes MQTT drops, those answered while ingestion is switched off and the batches ClickHouse refuses once they were taken in. The rows waiting to be written are those still in memory: once in the write-ahead log on disk, they are counted in the bytes waiting until ClickHouse has them. A Rust server decodes each payload while it answers its request and keeps none waiting in a queue, so it records none of `oneuptime.telemetry.body_store.operation.count`, `oneuptime.telemetry.body_store.operation.duration`, `oneuptime.telemetry.body_store.bytes`, `oneuptime.telemetry.decode_budget.wait.duration`, `oneuptime.telemetry.decode_budget.inflight_bytes` and `oneuptime.telemetry.decode_budget.waiting`. It refuses a write when its buffer is full rather than holding it, so it records no `oneuptime.telemetry.fanin.capacity_waiters`, and it keeps no address or user a scrub rule hid for Security Events, so it records neither `oneuptime.security.address_vault.write.count` nor `oneuptime.security.user_vault.write.count`.

| Metrica | Tipo | Unità | Attributi | Che cosa misura |
| --- | --- | --- | --- | --- |
| `telemetry.ingest.request.count` | Contatore | `1` | `telemetry.signal`, `telemetry.surface`, `outcome`, `drop.reason` | Richieste di acquisizione, per `outcome`: `accepted`, `rejected` o `error` |
| `telemetry.ingest.request.duration` | Istogramma | `ms` | `telemetry.signal`, `telemetry.surface`, `outcome` | Quanto ha impiegato a rispondere a ogni richiesta |
| `telemetry.ingest.request.payload.size` | Istogramma | `By` | `telemetry.signal`, `telemetry.surface` | La dimensione del corpo di ogni richiesta così come è arrivato, prima della decompressione |
| `telemetry.ingest.bytes` | Contatore | `By` | `telemetry.signal`, `telemetry.surface` | Byte ricevuti, prima della decompressione |
| `telemetry.ingest.decoded.bytes` | Contatore | `By` | `telemetry.signal` | Byte letti, una volta decompressi e decodificati |
| `telemetry.ingest.decoded.size` | Istogramma | `By` | `telemetry.signal` | La dimensione di ogni payload, una volta decompresso e decodificato |
| `telemetry.ingest.records` | Contatore | `1` | `telemetry.signal` | Record acquisiti: righe di log, span, punti di metrica e il resto |
| `telemetry.ingest.persisted.rows` | Contatore | `1` | `db.collection.name` | Righe scritte in ClickHouse, per `db.collection.name`, la tabella |
| `telemetry.ingest.persisted.bytes` | Contatore | `By` | `db.collection.name` | Byte scritti in ClickHouse |
| `telemetry.ingest.rejected.count` | Contatore | `1` | `telemetry.signal`, `telemetry.surface`, `reason` | Richieste e batch rifiutati, respinti per sovraccarico o scartati prima di essere archiviati, per `reason` |
| `oneuptime.telemetry.ingest.dropped.count` | Contatore | `1` | `telemetry.signal`, `oneuptime.drop_filter.action`, `oneuptime.project.id`, `oneuptime.drop_filter.id` | Record scartati dai filtri di scarto di un progetto, per progetto e filtro: una serie per ogni filtro che scarta |
| `oneuptime.telemetry.mqtt.active_connections` | Contatore up-down | `1` | — | Client MQTT connessi ora |
| `oneuptime.telemetry.fanin.flush.count` | Contatore | `1` | `db.collection.name`, `outcome` | Batch scritti in ClickHouse, o passati al telemetry writer, per `outcome` |
| `oneuptime.telemetry.fanin.flush.duration` | Istogramma | `ms` | `db.collection.name`, `outcome` | Quanto ha richiesto la scrittura di ogni batch |
| `oneuptime.telemetry.fanin.batch.rows` | Istogramma | `1` | `db.collection.name` | Righe in ogni batch |
| `oneuptime.telemetry.fanin.batch.bytes` | Istogramma | `By` | `db.collection.name` | La dimensione di ogni batch |
| `oneuptime.telemetry.fanin.retry.count` | Contatore | `1` | `db.collection.name`, `oneuptime.fanin.held` | Batch scritti di nuovo dopo un errore temporaneo |
| `oneuptime.telemetry.fanin.too_many_partitions.rows` | Contatore | `1` | `db.collection.name` | Righe che ClickHouse ha rifiutato perché cadevano in troppe partizioni, scritte di nuovo una per una |
| `oneuptime.telemetry.fanin.buffered_rows` | Gauge | `1` | `db.collection.name` | Righe in attesa ora di essere scritte |
| `oneuptime.telemetry.fanin.pending_bytes` | Gauge | `By` | — | Byte in attesa ora, o in scrittura |
| `oneuptime.telemetry.fanin.active_inserts` | Gauge | `1` | — | Batch in scrittura ora |
| `oneuptime.telemetry.fanin.capacity_waiters` | Gauge | `1` | — | Scritture in attesa ora di spazio nel buffer |
| `oneuptime.telemetry.writer.request.count` | Contatore | `1` | `db.collection.name`, `outcome` | Batch presi in carico dal telemetry writer, per `outcome` |
| `oneuptime.telemetry.writer.request.duration` | Istogramma | `ms` | `db.collection.name`, `outcome` | Quanto ha impiegato con ciascuno |
| `oneuptime.telemetry.writer.shed.count` | Contatore | `1` | — | Batch che il telemetry writer ha respinto con 429, perché pieno |
| `oneuptime.telemetry.writer.forward.bytes` | Contatore | `By` | `db.collection.name`, `encoding` | Byte che gli altri pod hanno inviato al telemetry writer, per `encoding`: `raw` o `gzip` |
| `oneuptime.telemetry.writer.forward.splits.count` | Contatore | `1` | `db.collection.name` | Batch troppo grandi per il telemetry writer, divisi in due |
| `oneuptime.telemetry.writer.inflight` | Gauge | `1` | — | Batch che il telemetry writer sta scrivendo ora |
| `oneuptime.telemetry.writer.inflight_bytes` | Gauge | `By` | — | Byte che sta scrivendo ora |
| `oneuptime.telemetry.body_store.operation.count` | Contatore | `1` | `operation`, `outcome` | Payload archiviati, letti ed eliminati mentre attendono in una coda, per `operation` e `outcome` |
| `oneuptime.telemetry.body_store.operation.duration` | Istogramma | `ms` | `operation` | Quanto è durato ciascuno |
| `oneuptime.telemetry.body_store.bytes` | Contatore | `By` | `operation` | Byte archiviati e letti, per `operation` |
| `oneuptime.telemetry.decode_budget.wait.duration` | Istogramma | `ms` | — | Quanto un job ha atteso la memoria per decodificare il suo payload |
| `oneuptime.telemetry.decode_budget.inflight_bytes` | Gauge | `By` | — | Memoria occupata ora dai payload in decodifica |
| `oneuptime.telemetry.decode_budget.waiting` | Gauge | `1` | — | Job in attesa ora di quella memoria |
| `oneuptime.security.address_vault.write.count` | Contatore | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.address_vault.outcome` | Indirizzi nascosti da una regola di mascheramento e conservati per gli Eventi di sicurezza, per esito |
| `oneuptime.security.user_vault.write.count` | Contatore | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.user_vault.outcome` | Utenti nascosti da una regola di mascheramento e conservati per gli Eventi di sicurezza, per esito |

### Sonde

Le registrano le sonde, tranne le metriche `probe.scheduling.*`, `probe.dispatch.lag` e `probe.monitor_test.wait`, registrate dai server `app` che assegnano il lavoro alle sonde.

| Metrica | Tipo | Unità | Attributi | Che cosa misura |
| --- | --- | --- | --- | --- |
| `probe.monitor.check.count` | Contatore | `1` | `monitor.type`, `outcome` | Controlli dei monitor eseguiti, per `monitor.type` e `outcome` |
| `probe.monitor.check.duration` | Istogramma | `ms` | `monitor.type`, `outcome` | Quanto è durato ogni controllo |
| `probe.monitor.check.overlap.count` | Contatore | `1` | `monitor.type`, `outcome` | Monitor assegnati di nuovo mentre un loro controllo era ancora in corso, per `outcome`: `deferred` o `superseded` |
| `probe.network_device.poll.count` | Contatore | `1` | `poll_mode`, `outcome` | Interrogazioni dei dispositivi di rete, per `poll_mode` (`ping` o `snmp`) e `outcome` |
| `probe.network_device.poll.duration` | Istogramma | `ms` | `poll_mode`, `outcome` | Quanto è durata ogni interrogazione |
| `probe.network_device.poll.slots.in_use` | Gauge | `1` | — | Interrogazioni dei dispositivi di rete in corso ora |
| `probe.network_device.poll.slots.capacity` | Gauge | `1` | — | Il numero massimo che può essere in corso contemporaneamente (`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`) |
| `probe.network_device.poll.slots.waiting` | Gauge | `1` | — | Interrogazioni in attesa ora di uno slot |
| `probe.certificate_revocation.cache.lookup.count` | Contatore | `1` | `cache`, `result` | Ricerche nelle cache di revoca dei certificati, per `cache` (`ocsp` o `crl`) e `result` |
| `probe.certificate_revocation.crl_cache.size` | Gauge | `1` | — | Elenchi di revoca dei certificati conservati ora |
| `probe.certificate_revocation.crl_cache.bytes` | Gauge | `By` | — | La memoria che occupano, limitata a `PROBE_CRL_CACHE_MAX_MB` |
| `probe.ingest.batch.count` | Contatore | `1` | `outcome` | Batch di risultati dei controlli inviati a OneUptime, per `outcome` |
| `probe.ingest.batch.duration` | Istogramma | `ms` | `outcome` | Quanto ha richiesto l'invio di ogni batch |
| `probe.ingest.batch.size` | Istogramma | `1` | `outcome` | Risultati dei controlli in ogni batch |
| `probe.ingest.batch.bytes` | Contatore | `By` | `outcome` | Byte inviati |
| `probe.ingest.dropped.count` | Contatore | `1` | `reason` | Risultati dei controlli rifiutati o mai consegnati, per `reason` |
| `probe.ingest.queue.size` | Gauge | `1` | — | Risultati dei controlli in attesa ora di essere inviati |
| `probe.ingest.queue.bytes` | Gauge | `By` | — | Byte in attesa ora |
| `probe.network_device.ingest.batch.count` | Contatore | `1` | `outcome` | Batch di risultati delle interrogazioni inviati a OneUptime, per `outcome` |
| `probe.network_device.ingest.batch.duration` | Istogramma | `ms` | `outcome` | Quanto ha richiesto l'invio di ogni batch |
| `probe.network_device.ingest.batch.size` | Istogramma | `1` | `outcome` | Risultati delle interrogazioni in ogni batch |
| `probe.network_device.ingest.batch.bytes` | Contatore | `By` | `outcome` | Byte inviati |
| `probe.network_device.ingest.dropped.count` | Contatore | `1` | `reason` | Risultati delle interrogazioni rifiutati o mai consegnati, per `reason` |
| `probe.network_device.ingest.queue.size` | Gauge | `1` | — | Risultati delle interrogazioni in attesa ora di essere inviati |
| `probe.network_device.ingest.queue.bytes` | Gauge | `By` | — | Byte in attesa ora |
| `probe.synthetic.slots.running` | Gauge | `1` | — | Controlli dei monitor sintetici in corso ora |
| `probe.synthetic.slots.waiting` | Gauge | `1` | — | Controlli dei monitor sintetici in attesa ora di uno slot |
| `probe.synthetic.rejected.count` | Contatore | `1` | `reason` | Controlli dei monitor sintetici respinti perché la coda era piena |
| `probe.traceroute.skipped.count` | Contatore | `1` | — | Traceroute dopo un controllo non riuscito saltati, perché già troppi in corso |
| `probe.scheduling.waiting` | Gauge | `1` | `lane` | Richieste di lavoro delle sonde in attesa ora di uno slot su questo server `app`, per `lane`: `work` o `monitor-tests` |
| `probe.scheduling.running` | Gauge | `1` | `lane` | Richieste di lavoro delle sonde in corso ora su questo server `app` |
| `probe.scheduling.slot_wait` | Istogramma | `ms` | `lane` | Quanto ha atteso uno slot ogni richiesta di una sonda |
| `probe.scheduling.refused.count` | Contatore | `1` | `lane`, `reason` | Richieste delle sonde a cui è stato risposto occupato, per `reason`: `queue-full` o `waited-too-long` |
| `probe.scheduling.reconnect.count` | Contatore | `1` | `lane` | Risposte che hanno chiesto a una sonda di riconnettersi perché delle richieste attendevano uno slot su questo server `app`, così che le sue richieste successive possano raggiungerne uno con spazio, per `lane` |
| `probe.dispatch.lag` | Istogramma | `ms` | — | Con quanto ritardo ogni monitor è stato assegnato alla sua sonda, oltre l'orario previsto: un intervallo intero o più è un controllo saltato |
| `probe.monitor_test.wait` | Istogramma | `ms` | — | Quanto ha atteso una sonda ogni esecuzione di Testa il monitor |

### Notifiche e reperibilità

[Metriche di consegna delle notifiche](/docs/self-hosted/notification-delivery-metrics) spiega che cosa conta ogni metrica `notification.*` e quali valori assumono i suoi attributi.

This release records the incidents, alerts and episodes that call for notifications, the notifications handed to providers and how the providers said they ended, the on-call policies that could not start and the maintenance events that could not move on time, the on-call shift reminders and calendar feeds, and not yet how long after their trigger or the time they were due they went out: `notification.time_to_send` and `notification.send.lag`. `oneuptime.create_chain.unfinished_at_shutdown.count` stays empty: before a Rust server answers a create, it has run the record's rules, written its on-call policies' runs and queued the job that opens its channels, which runs even if that server stops, so nothing a create sets off is lost when a server stops. A post into a Slack, Microsoft Teams, Mattermost or Matrix channel is counted but not timed, and an on-call page sent to a custom channel does not say which channel it went to.

| Metrica | Tipo | Unità | Attributi | Che cosa misura |
| --- | --- | --- | --- | --- |
| `notification.trigger.count` | Contatore | `1` | `notification.trigger.type`, `notification.trigger.source`, `monitor.type` | Incidenti, avvisi ed episodi creati che notificano le persone |
| `notification.send.count` | Contatore | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Notifiche consegnate a un provider, per `outcome`: `success`, `failure` o `not_sent` |
| `notification.send.duration` | Istogramma | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Quanto ci ha messo il provider ad accettare ciascuna |
| `notification.time_to_send` | Istogramma | `ms` | `notification.channel`, `notification.page.start`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Quanto dopo la sua attivazione un avviso di reperibilità ha raggiunto il suo provider |
| `notification.send.lag` | Istogramma | `ms` | `notification.channel`, `notification.schedule`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Quanto dopo la sua scadenza una notifica inviata più tardi ha raggiunto il suo provider |
| `notification.delivery.count` | Contatore | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Come sono finite le notifiche accettate dai provider, secondo quanto riportano |
| `notification.delivery.duration` | Istogramma | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Quanto dopo l'accettazione da parte del suo provider è finita ciascuna |
| `oneuptime.on_call.policy_start.failure.count` | Contatore | `1` | `on_call.page.role`, `notification.trigger.type` | Policy di reperibilità che un nuovo incidente, avviso o episodio doveva attivare e che non sono potute partire, quindi nessuno è stato avvisato |
| `oneuptime.create_chain.unfinished_at_shutdown.count` | Contatore | `1` | `notification.trigger.type` | Incidenti, avvisi ed episodi le cui regole, avvisi di reperibilità e canali erano ancora in corso quando un server si è fermato |
| `oneuptime.scheduled_maintenance.state_change.failure.count` | Contatore | `1` | `scheduled_maintenance.state_change` | Eventi di manutenzione che non sono potuti iniziare o terminare in orario; ciascuno viene ritentato |
| `oncall_shift_reminders` | Contatore | `1` | `oneuptime.oncall_shift_reminder.outcome` | Promemoria dei turni di reperibilità e avvisi di modifica, per esito |
| `oncall_calendar_render_duration_ms` | Istogramma | `ms` | `oneuptime.oncall_calendar.feed_kind` | Quanto ha richiesto la creazione di un feed del calendario di reperibilità |
| `oncall_calendar_render_events` | Istogramma | `1` | `oneuptime.oncall_calendar.feed_kind` | Eventi in ogni feed del calendario creato |

### Aggiornamenti in tempo reale

Le pagine che le persone tengono aperte seguono i record che mostrano tramite aggiornamenti in tempo reale.

This release records the pages connected and what they follow, the requests to follow records, the connections by transport, the changes queued, told and dropped, and how long a write waited to learn who could read its records before it. `oneuptime.realtime.cluster.rpc.duration` and `oneuptime.realtime.cluster.rpc.timeout.count` stay empty: a Rust server does not look for the pages listening on the other servers. It sends each change to them all, and each tells its own pages; before a write that may take a record away from someone, it asks them all who among their own pages could read it.

| Metrica | Tipo | Unità | Attributi | Che cosa misura |
| --- | --- | --- | --- | --- |
| `oneuptime.realtime.connections.active` | Gauge | `1` | — | Browser connessi ora |
| `oneuptime.realtime.rooms.active` | Gauge | `1` | — | Tipi di record che seguono ora |
| `oneuptime.realtime.pending_events` | Gauge | `1` | — | Modifiche in attesa ora di essere inviate |
| `oneuptime.realtime.join.count` | Contatore | `1` | `oneuptime.realtime.outcome` | Richieste di seguire dei record, per esito |
| `oneuptime.realtime.connection.count` | Contatore | `1` | `oneuptime.realtime.transport` | Connessioni degli aggiornamenti in tempo reale, per il trasporto con cui si sono aperte (`websocket`, `polling`), e quelle in long polling passate a WebSocket (`upgraded`) |
| `oneuptime.realtime.event.count` | Contatore | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Modifiche messe in coda, inviate o scartate, per tabella, tipo di modifica ed esito |
| `oneuptime.realtime.cluster.rpc.duration` | Istogramma | `ms` | `oneuptime.realtime.outcome` | Quanto hanno impiegato i server a sapere gli uni dagli altri chi segue una modifica |
| `oneuptime.realtime.cluster.rpc.timeout.count` | Contatore | `1` | — | Di queste, quelle andate in timeout |
| `oneuptime.realtime.before_write.decision.duration` | Istogramma | `ms` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Quanto ha atteso una modifica per sapere chi può leggere i record che tocca |
| `oneuptime.realtime.before_write.decision.skipped.count` | Contatore | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type` | Modifiche per cui non è stato necessario verificare la lettura di nessuno |

### Flussi di lavoro, runbook, il Runner e l'IA

This release records the workflow runs and components, the runbook runs and steps, the calls to AI models and the tools OneUptime AI and its MCP server ran, and not yet the jobs a runner ran, which a runner records itself: `oneuptime.runner.job.count`, `oneuptime.runner.job.duration` and `oneuptime.runner.job.active`.

| Metrica | Tipo | Unità | Attributi | Che cosa misura |
| --- | --- | --- | --- | --- |
| `oneuptime.workflow.run.count` | Contatore | `1` | `outcome`, `mode` | Esecuzioni dei flussi di lavoro, per `outcome` e `mode` |
| `oneuptime.workflow.run.duration` | Istogramma | `ms` | `outcome`, `mode` | Quanto è durata ogni esecuzione |
| `oneuptime.workflow.component.count` | Contatore | `1` | `workflow.component.id`, `outcome` | Componenti dei flussi di lavoro eseguiti, per `workflow.component.id` e `outcome` |
| `oneuptime.workflow.component.duration` | Istogramma | `ms` | `workflow.component.id`, `outcome` | Quanto è durato ciascuno |
| `oneuptime.runbook.execution.count` | Contatore | `1` | `outcome` | Esecuzioni dei runbook, per `outcome` |
| `oneuptime.runbook.execution.duration` | Istogramma | `ms` | `outcome` | Quanto è durato ciascuno |
| `oneuptime.runbook.step.count` | Contatore | `1` | `runbook.step.type`, `outcome` | Passaggi dei runbook eseguiti, per `runbook.step.type` e `outcome` |
| `oneuptime.runbook.step.duration` | Istogramma | `ms` | `runbook.step.type`, `outcome` | Quanto è durato ogni passaggio |
| `oneuptime.runner.job.count` | Contatore | `1` | `job.kind`, `job.subtype`, `outcome` | Job eseguiti da un Runner, per `job.kind` (`runbook` o `code_fix`) e `outcome` |
| `oneuptime.runner.job.duration` | Istogramma | `ms` | `job.kind`, `job.subtype`, `outcome` | Quanto è durato ogni job |
| `oneuptime.runner.job.active` | Contatore up-down | `1` | `job.kind` | Job in esecuzione ora su un Runner |
| `gen_ai.client.operation.count` | Contatore | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Chiamate a un modello di IA, per provider, modello e `outcome` |
| `gen_ai.client.operation.duration` | Istogramma | `ms` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Quanto è durata ogni chiamata |
| `gen_ai.client.token.usage` | Contatore | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.token.type` | Token usati, per provider, modello e `gen_ai.token.type` |
| `oneuptime.ai.tool.call.count` | Contatore | `1` | `ai.tool.name`, `outcome` | Strumenti eseguiti da OneUptime AI, per `ai.tool.name` e `outcome` |
| `oneuptime.ai.tool.call.duration` | Istogramma | `ms` | `ai.tool.name`, `outcome` | Quanto è durato ciascuno |
| `oneuptime.mcp.tool.call.count` | Contatore | `1` | `mcp.tool.name`, `outcome` | Chiamate di strumenti a cui ha risposto il server MCP di OneUptime, per `mcp.tool.name` e `outcome` |
| `oneuptime.mcp.tool.call.duration` | Istogramma | `ms` | `mcp.tool.name`, `outcome` | Quanto è durato ciascuno |

### Accessi, limiti, fatturazione e integrazioni

This release records the sign-in attempts, the requests the rate limits refused and the integrations a minute's run left due for a read, and not yet `oneuptime.license.sync.count`, `oneuptime.billing.webhook.count`, `oneuptime.billing.metered_report.count`, `oneuptime.billing.metered_report.pass.count`, `oneuptime.billing.metered_report.pass.duration`, `oneuptime.billing.metered_report.pass.projects_left` and `oneuptime.marketplace.usage_report.count`.

| Metrica | Tipo | Unità | Attributi | Che cosa misura |
| --- | --- | --- | --- | --- |
| `oneuptime.auth.attempt.count` | Contatore | `1` | `auth.method`, `outcome` | Tentativi di accesso, per `auth.method` e `outcome` |
| `oneuptime.rate_limit.rejected.count` | Contatore | `1` | `rate_limit.scope`, `rate_limit.granularity` | Richieste rifiutate da un limite di frequenza, per `rate_limit.scope` |
| `oneuptime.rate_limit.unavailable.count` | Contatore | `1` | — | Controlli del limite di frequenza che non è stato possibile eseguire, perché Valkey non rispondeva |
| `oneuptime.connection_read.due_unclaimed` | Istogramma | `1` | `connection.kind`, `reason` | Integrazioni previste per una lettura pianificata che l'esecuzione di un minuto ha lasciato alla successiva, per `connection.kind` e `reason` |
| `oneuptime.license.sync.count` | Contatore | `1` | `outcome` | Verifiche della licenza Enterprise, per `outcome` |
| `oneuptime.billing.webhook.count` | Contatore | `1` | `billing.event.type`, `outcome` | Eventi del provider di fatturazione gestiti, per `billing.event.type` e `outcome` |
| `oneuptime.billing.metered_report.count` | Contatore | `1` | `billing.product`, `outcome` | Report di utilizzo inviati alla fatturazione, per `billing.product` e `outcome` |
| `oneuptime.billing.metered_report.pass.count` | Contatore | `1` | `event` | Giri del report giornaliero di utilizzo su tutti i progetti, per `event`: `started` o `finished` |
| `oneuptime.billing.metered_report.pass.duration` | Istogramma | `s` | — | Quanto è durato un giro |
| `oneuptime.billing.metered_report.pass.projects_left` | Gauge | `1` | — | Progetti che il giro in corso deve ancora riportare |
| `oneuptime.marketplace.usage_report.count` | Contatore | `1` | `marketplace.provider`, `outcome` | Report di utilizzo inviati a un marketplace cloud, per `marketplace.provider` e `outcome` |

## Risoluzione dei problemi

:::details Non arriva nulla
Verifica che siano impostati sia l'endpoint sia le intestazioni, o `none`, e su Docker Compose che l'interruttore `DISABLE_TELEMETRY_FOR_*` di ogni servizio sia `false`. Poi riavvia OneUptime. All'avvio, registra un avvertimento nel log quando non riesce a leggere un'intestazione, o quando non invia nulla, e dice perché.
:::

:::details Monitora questo OneUptime è attivo, e non arriva nulla
La sua pagina nell'Admin Dashboard dice perché, quando può saperlo: l'ambiente indica un suo endpoint, a cui i servizi inviano invece; `DISABLE_TELEMETRY_INGESTION` è `true`, quindi questo server non acquisisce telemetria; oppure la chiave di acquisizione del progetto è stata eliminata, disattivata o è scaduta, e disattivando e riattivando l'interruttore se ne crea una nuova. Una sonda globale inizia a inviare alla sua prossima comunicazione con OneUptime, entro un minuto.
:::

:::details La porta delle metriche non risponde
All'avvio, OneUptime scrive nel log una riga che dice perché: l'impostazione non è una porta, un altro processo occupa la porta, oppure la telemetria del servizio stesso è disattivata. Su Docker Compose la porta non è pubblicata: fanne lo scrape dalla rete Docker di OneUptime, e quella di una sonda su `127.0.0.1` del suo server.
:::

:::details Non è stato creato alcun ServiceMonitor o PrometheusRule
Il cluster non ha i CRD del Prometheus Operator, e le note stampate da `helm install` lo dicono. Installa il Prometheus Operator, che kube-prometheus-stack installa, poi esegui di nuovo `helm upgrade`.
:::

:::details Prometheus non fa lo scrape del ServiceMonitor
Il tuo Prometheus sceglie ServiceMonitor e regole in base alle loro etichette. Metti la sua etichetta in `metrics.serviceMonitor.labels` e `metrics.prometheusRule.labels`, ad esempio `release: kube-prometheus-stack`.
:::

:::details Un conteggio cresce sempre in un progetto OneUptime
Le metriche arrivano come totali progressivi. Imposta la temporalità delle metriche a `delta`, come in [Un progetto OneUptime](#un-progetto-oneuptime).
:::

## Passaggi successivi

:::cards
- [Metriche di consegna delle notifiche](/docs/self-hosted/notification-delivery-metrics): Che cosa contano le metriche delle notifiche, e gli SLO da fissare su di esse.
- [PromQL](/docs/telemetry/promql): Visualizza in grafici e interroga una qualsiasi di queste metriche in un progetto.
- [Monitor metriche](/docs/monitor/metrics-monitor): Ricevi avvisi su una qualsiasi di esse.
- [Architettura](/docs/self-hosted/architecture): I servizi da cui provengono.
:::
