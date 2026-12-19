# Surveiller OneUptime

OneUptime enregistre comment il se porte pendant qu'il tourne : les requêtes auxquelles il répond, les tâches qu'il met en file d'attente et exécute, ses bases de données, sa boucle d'événements, la télémétrie qu'il ingère et les notifications qu'il envoie, avec les traces et les journaux de ce même travail. Envoyez-les à un projet OneUptime, à un OpenTelemetry Collector, à Datadog, ou à Prometheus et Grafana, et vous verrez une file lente ou une tâche en échec avant les personnes qui comptent sur OneUptime.

:::cards
- [L'envoyer à ce OneUptime](#lenvoyer-à-ce-oneuptime): Un seul interrupteur dans l'Admin Dashboard, avec un projet, un tableau de bord et des alertes.
- [L'activer](#lactiver): Les paramètres de l'exportateur, et l'interrupteur de chaque service Docker Compose.
- [Où l'envoyer](#où-lenvoyer): Un projet OneUptime, un collecteur, Datadog, Prometheus.
- [Des alertes pour commencer](#des-alertes-pour-commencer): Sept alertes, chacune avec sa requête.
- [Les métriques](#les-métriques): Chaque métrique, avec son unité et ses attributs.
:::

## Fonctionnement

```mermaid title="Two ways out"
flowchart TB
    oneuptime["OneUptime's services:<br/>app, worker, probes, runner"]
    otlp["OTLP over HTTP:<br/>traces, metrics, logs"]
    scrape["/metrics on a port<br/>of each service"]
    backend["A OneUptime project,<br/>a collector, Datadog,<br/>Prometheus"]
    prometheus["Prometheus,<br/>then Grafana"]
    oneuptime -->|"sends"| otlp
    otlp --> backend
    oneuptime -->|"serves"| scrape
    prometheus -->|"scrapes"| scrape
```

OneUptime envoie ses traces, ses métriques et ses journaux par OTLP au point de terminaison que vous définissez, et peut aussi servir les mêmes métriques au format de Prometheus, pour qu'un Prometheus les collecte. Utilisez l'un ou l'autre, ou les deux : ils lisent les mêmes métriques.

## Avant de commencer

- **Envoyez-la à un autre OneUptime si vous le pouvez.** Si cette installation est lente ou arrêtée, OneUptime Cloud, ou une deuxième installation, continue de vous prévenir. Une installation qui se surveille elle-même, comme le met en place [L'envoyer à ce OneUptime](#lenvoyer-à-ce-oneuptime), ne prévient plus personne quand elle s'arrête, et quand elle est surchargée, sa propre télémétrie alourdit la charge.
- **Gardez le niveau de journalisation à INFO quand il s'envoie sa télémétrie.** En DEBUG, OneUptime journalise à mesure qu'il ingère de la télémétrie : les journaux qu'il s'envoie produisent donc d'autres journaux, qui en produisent d'autres encore. L'interrupteur de l'Admin Dashboard limite les journaux qu'il envoie au niveau INFO et au-dessus. Avec votre propre point de terminaison qui pointe vers ce OneUptime, laissez `LOG_LEVEL` dans `config.env`, ou `logLevel` dans le chart Helm, à `INFO` ou au-dessus.
- **Surveillez-le aussi de l'extérieur.** Sa propre télémétrie s'arrête quand il s'arrête. Faites-lui envoyer un heartbeat à OneUptime Cloud, avec `SELF_HEARTBEAT_URL` dans Docker Compose ou `selfMonitoring.heartbeatUrl` dans le chart Helm, et vous serez prévenu quand il s'arrête. Les guides [Docker Compose](/docs/installation/docker-compose) et [Kubernetes et Helm](/docs/installation/kubernetes) expliquent comment, à la section « Surveiller OneUptime de l'extérieur ».

## L'envoyer à ce OneUptime

Sur une installation OneUptime auto-hébergée, un seul interrupteur envoie sa télémétrie à un projet qui lui est propre, sans modifier `config.env` ni les valeurs Helm, et sans redémarrage. Un administrateur principal ouvre **Admin Dashboard → Paramètres → Serveur → Surveiller ce OneUptime**, qu'ouvre aussi la ligne **Surveiller OneUptime** au bas de **Santé OneUptime**, et active **Envoyer la télémétrie de OneUptime lui-même**. L'interrupteur crée ces éléments, ou retrouve ceux qu'il a créés auparavant :

- Un projet, **OneUptime (this instance)**, dont le propriétaire est l'administrateur principal qui l'a activé.
- Une [clé d'ingestion](/docs/telemetry/ingestion-keys) Server dans ce projet, avec laquelle les services de OneUptime envoient leur télémétrie.
- Un tableau de bord, **OneUptime** : les requêtes et les réponses 5xx par route, les tâches en attente dans chaque file, les connexions de la base de données, ce que l'ingestion a accepté et refusé, la boucle d'événements et la mémoire de chaque service, et les notifications envoyées et en échec.
- Un [moniteur de métriques](/docs/monitor/metrics-monitor) pour chacune des [alertes ci-dessous](#des-alertes-pour-commencer), sauf `OneUptimeMetricsDown`, qui lit une série que seul Prometheus enregistre. Chacun ouvre une alerte.

En moins d'une minute, chaque processus serveur de OneUptime commence à y envoyer ses métriques, ses traces et ses journaux, sous le nom de service `api`, et chaque sonde globale en fait autant à son prochain signalement, sous le nom `probe`. La page liste chaque service à mesure qu'il arrive, avec la dernière fois qu'il a donné signe de vie. Les sondes d'un projet, l'agent Runbook et l'ingress n'y envoient rien.

Tant qu'il est activé :

- **Les interrupteurs propres aux services s'effacent.** Un `DISABLE_TELEMETRY_FOR_APP` ou un `DISABLE_TELEMETRY_FOR_PROBE` à `true`, ou un `disableTelemetryCollection` à `true` dans le chart Helm, ne coupe plus la télémétrie du serveur et des sondes globales.
- **Votre propre point de terminaison passe en premier.** Un service dont l'environnement en nomme un, avec `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` ou `openTelemetryExporter.endpoint`, y envoie comme avant, et non à ce projet. La page l'indique.
- **Il ne s'auto-alimente pas.** Les journaux qu'il envoie s'arrêtent au niveau INFO, quoi que dise `LOG_LEVEL`. Les requêtes qui apportent sa propre télémétrie ne sont ni tracées ni journalisées en DEBUG, et tout ce qu'il envoie porte l'attribut de ressource `oneuptime.self`, défini à `true`.

Désactivez l'interrupteur, et chaque service cesse d'envoyer en moins d'une minute. Le projet, son tableau de bord, ses moniteurs et leurs données restent, et le réactiver envoie au même projet. Un tableau de bord ou un moniteur que vous avez supprimé n'est pas recréé. Un projet supprimé est recréé, avec tout son contenu, et une clé supprimée, désactivée ou expirée est remplacée.

Le projet se trouve sur l'installation OneUptime qu'il surveille : il se tait donc quand OneUptime s'arrête. Gardez aussi un heartbeat vers un autre OneUptime, comme l'indique [Avant de commencer](#avant-de-commencer) : la page montre si ce heartbeat obtient une réponse. OneUptime Cloud n'a pas cet interrupteur, car sa propre équipe le surveille.

## L'activer

Dirigez OneUptime vers un point de terminaison qui accepte OTLP sur HTTP :

:::tabs
@tab Kubernetes
```yaml
openTelemetryExporter:
  endpoint: https://oneuptime.example.com/otlp
  headers: x-oneuptime-token=YOUR_INGESTION_KEY
```
Chaque pod qui exécute le code de OneUptime envoie sa télémétrie : `app`, `worker`, les sondes, `nginx`, l'agent Runbook global et les autres. Une charge de travail dont le `disableTelemetryCollection` vaut `true` n'envoie rien ; chacun vaut `false` par défaut.
@tab Docker Compose
```bash
OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT=https://oneuptime.example.com/otlp
OPENTELEMETRY_EXPORTER_OTLP_HEADERS=x-oneuptime-token=YOUR_INGESTION_KEY
DISABLE_TELEMETRY_FOR_APP=false
DISABLE_TELEMETRY_FOR_PROBE=false
DISABLE_TELEMETRY_FOR_RUNNER=false
DISABLE_TELEMETRY_FOR_INGRESS=false
```
Définissez-les dans `config.env`, puis lancez `npm start`. Chaque service a son propre interrupteur, et chacun vaut `true` dans `config.example.env` : un service n'envoie donc rien tant que son interrupteur ne vaut pas `false`.
:::

| Interrupteur | Les services Docker Compose qu'il couvre |
| --- | --- |
| `DISABLE_TELEMETRY_FOR_APP` | `app`, ainsi que les `worker`, `critical-worker` et `telemetry-writer` qu'ajoute `docker-compose.scale.yml` |
| `DISABLE_TELEMETRY_FOR_PROBE` | `probe-1` et `probe-2` |
| `DISABLE_TELEMETRY_FOR_RUNNER` | `global-runner`, qui exécute les runbooks et les corrections de code |
| `DISABLE_TELEMETRY_FOR_INGRESS` | `ingress`, le nginx placé devant OneUptime |

OneUptime ajoute lui-même `/v1/traces`, `/v1/metrics` et `/v1/logs` au point de terminaison. Il n'envoie rien sans en-tête : écrivez chacun sous la forme `name=value`, et séparez-en plusieurs par `;`. Pour un collecteur qui ne demande aucun en-tête, comme un OpenTelemetry Collector, l'Agent Datadog ou Prometheus, définissez les en-têtes sur `none`. Au démarrage, OneUptime journalise un avertissement quand il n'envoie rien, et en donne la raison.

### Les paramètres

| Docker Compose (`config.env`) | Chart Helm | Ce qu'il fait |
| --- | --- | --- |
| `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | `openTelemetryExporter.endpoint` | Où envoyer les traces, les métriques et les journaux, par OTLP sur HTTP |
| `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` | `openTelemetryExporter.headers` | Les en-têtes avec lesquels les envoyer, ou `none` |
| — | `openTelemetryExporter.existingSecret.name` | Un Secret à vous qui contient les en-têtes, pour qu'aucune spécification de pod ne les contienne |
| `OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY` | `openTelemetryExporter.metricsTemporality` | `delta` pour un projet OneUptime ; vide, des totaux cumulés, pour Prometheus et la plupart des autres backends |
| `OPENTELEMETRY_TRACES_SAMPLE_RATIO` | `openTelemetryExporter.tracesSampleRatio` | La part des requêtes, des tâches et des exécutions planifiées dont les traces sont envoyées, de `0` à `1` |
| `OPENTELEMETRY_PROMETHEUS_PORT` | `metrics.prometheus.port` | Le port du point de terminaison Prometheus : voir [Prometheus et Grafana](#prometheus-et-grafana) |

## Où l'envoyer

### Un projet OneUptime

Envoyez-la à un projet sur OneUptime Cloud, avec `https://oneuptime.com/otlp` comme point de terminaison, ou sur une deuxième installation à vous. Créez une [clé d'ingestion](/docs/telemetry/ingestion-keys) Server dans ce projet, et envoyez-la sous la forme `x-oneuptime-token=YOUR_INGESTION_KEY`. Pour un projet sur ce OneUptime, l'interrupteur de l'Admin Dashboard crée le projet et sa clé à votre place : voir [L'envoyer à ce OneUptime](#lenvoyer-à-ce-oneuptime).

Réglez la temporalité des métriques sur `delta` : les graphiques du projet additionnent les points de chaque pas, ils ne lisent donc exactement les comptes et les percentiles d'une période qu'à partir de deltas. Les services apparaissent sous **Télémétrie**, chacun sous son propre nom. Tracez n'importe quelle métrique dans l'[Explorateur de métriques](/docs/telemetry/metrics-explorer), ou interrogez-la avec [PromQL](/docs/telemetry/promql), où les noms des [alertes ci-dessous](#des-alertes-pour-commencer) fonctionnent tels quels. Pour être prévenu, créez un [moniteur de métriques](/docs/monitor/metrics-monitor) qui surveille une expression PromQL.

### Un OpenTelemetry Collector

Un collecteur reçoit OTLP sur HTTP au port 4318, et le transmet à tout backend que ses exportateurs peuvent joindre :

```yaml title="otel-collector.yaml"
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
```

Définissez le point de terminaison de OneUptime sur le collecteur, comme `http://otel-collector:4318`, et ses en-têtes sur `none`.

### Datadog

L'Agent Datadog accepte OTLP une fois son récepteur activé. Démarrez l'Agent avec `DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318`, et avec `DD_LOGS_ENABLED=true` et `DD_OTLP_CONFIG_LOGS_ENABLED=true` pour les journaux. Définissez ensuite le point de terminaison de OneUptime sur l'Agent, comme `http://datadog-agent:4318`, et ses en-têtes sur `none`.

### Prometheus et Grafana

Prometheus lit les métriques de OneUptime de l'une de ces deux façons :

- **Il les collecte.** Chaque service de OneUptime sert ses métriques au format de Prometheus sur `/metrics`, au port que nomme `OPENTELEMETRY_PROMETHEUS_PORT` (`metrics.prometheus` dans le chart Helm). Le chart peut ajouter un ServiceMonitor, les alertes ci-dessous et un tableau de bord Grafana. Cela ne demande aucun point de terminaison OTLP.
- **OneUptime les envoie.** Démarrez Prometheus 3 avec `--web.enable-otlp-receiver`, puis définissez le point de terminaison de OneUptime sur `http://prometheus:9090/api/v1/otlp`, ses en-têtes sur `none`, et laissez la temporalité des métriques vide. Prometheus ajoute alors l'unité de chaque métrique à son nom, `http_server_request_duration_milliseconds_bucket` pour `http.server.request.duration`, et une jauge en `1` se termine par `_ratio`. Son étiquette `job` est le nom du service. Les alertes et le tableau de bord ci-dessous lisent les noms collectés : ajoutez l'unité à chaque nom pour les lire de cette façon.

Les noms collectés sont les noms des métriques, avec `_` à la place de chaque `.`. Un compteur se termine par `_total`, un histogramme donne `_bucket`, `_sum` et `_count`, et l'unité ne figure pas dans le nom : `worker.job.count` devient `worker_job_count_total`, et `http.server.request.duration` devient `http_server_request_duration_bucket`. Les attributs de chaque métrique sont ses étiquettes, avec `_` à la place de `.` là aussi. `target_info` contient les attributs propres du service, comme `service_name`. Les compteurs et les histogrammes sont des totaux cumulés, quoi que dise la temporalité des métriques. Chaque métrique garde au plus 5 000 séries dans chaque service, comme le fait l'export OTLP.

Le port n'est jamais public. Le chart Helm le sert par un Service ClusterIP propre à chaque charge de travail, `<release>-<workload>-metrics`, qu'aucun ingress, aucune route Gateway ni aucun LoadBalancer n'expose. Docker Compose ne publie aucun port pour lui.

#### Sur Kubernetes

Avec kube-prometheus-stack, dont le Prometheus et le Grafana trouvent ce qui est étiqueté avec le nom de sa release :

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

- `serviceMonitor` ajoute un ServiceMonitor, `<release>-metrics`, qui collecte les métriques des pods `app`, `worker`, `critical-worker`, `telemetry-writer`, `ingest` et des sondes : chaque charge de travail activée qui envoie de la télémétrie. Il active aussi le port des métriques.
- `prometheusRule` ajoute les [alertes ci-dessous](#des-alertes-pour-commencer) sous forme de PrometheusRule, `<release>-metrics`.
- `grafanaDashboard` ajoute une ConfigMap, `<release>-grafana-dashboard`, avec l'étiquette `grafana_dashboard: "1"`, que charge le sidecar de Grafana. `metrics.grafanaDashboard.namespace` la place dans l'espace de noms de Grafana plutôt que dans celui de la release.

Chacun est désactivé par défaut. Le ServiceMonitor et la PrometheusRule ne sont créés que là où le cluster a les CRD du Prometheus Operator ; ailleurs, `helm install` réussit quand même, et ses notes indiquent ce qui a été laissé de côté. Avec votre propre configuration de collecte à la place, définissez seulement `metrics.prometheus.enabled: true`, et collectez le port `metrics` des Services `<release>-<workload>-metrics`.

#### Sur Docker Compose

Choisissez le port, puis activez la télémétrie de l'application, dans `config.env` :

```bash
OPENTELEMETRY_PROMETHEUS_PORT=9464
DISABLE_TELEMETRY_FOR_APP=false
```

Lancez `npm start`. Le port n'est pas publié : exécutez Prometheus sur le réseau Docker de OneUptime, et collectez les métriques du service par son nom. Les `worker`, `critical-worker` et `telemetry-writer` de `docker-compose.scale.yml` servent les leurs sur le même port.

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

Les sondes partagent le réseau propre du serveur : chacune sert donc ses métriques sur `127.0.0.1` uniquement, sur un port à elle. Définissez `GLOBAL_PROBE_1_PROMETHEUS_PORT`, et `GLOBAL_PROBE_2_PROMETHEUS_PORT` pour une deuxième sonde, et définissez `DISABLE_TELEMETRY_FOR_PROBE=false` pour activer leur télémétrie. Un Prometheus sur le même serveur collecte `127.0.0.1` sur ces ports.

#### Le tableau de bord Grafana

Le tableau de bord du chart, `HelmChart/Public/oneuptime/files/grafana-dashboard.json` dans le dépôt OneUptime, s'importe dans n'importe quel Grafana : ouvrez **Dashboards**, cliquez sur **New** puis sur **Import**, et collez-le. Il demande la source de données Prometheus qui collecte les métriques de OneUptime, et comporte une ligne pour les requêtes, les tâches et les files d'attente, les processus, la base de données, l'ingestion de télémétrie et les notifications. Ses panneaux partent de ces requêtes :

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

## Des alertes pour commencer

Sept alertes que la plupart des installations veulent, avec les seuils qu'utilise la PrometheusRule du chart Helm. Chaque requête lit les noms collectés. Le chart place `namespace="oneuptime", job=~"oneuptime-.+-metrics"` dans chaque sélecteur, pour une release nommée `oneuptime` dans l'espace de noms `oneuptime`, afin qu'elles ne lisent que les pods de cette release. Avec votre propre Prometheus, mettez à la place le sélecteur de vos jobs de collecte OneUptime, comme `job=~"oneuptime-.+"`.

Dans un projet OneUptime, créez un [moniteur de métriques](/docs/monitor/metrics-monitor) qui surveille l'expression, sans le sélecteur, et avec sa comparaison déplacée dans **Quand alerter**.

### OneUptimeCriticalJobFailing

Une tâche de la file `WorkerCritical` a échoué ou dépassé son délai 3 fois ou plus en 15 minutes. Cette file exécute les alertes d'astreinte, les escalades, et les vérifications de heartbeat, de statut en ligne et de SLA : des alertes et des incidents risquent donc de ne pas partir. Elle se déclenche au bout de 5 minutes, avec une sévérité critique.

```text title="PromQL"
sum by (namespace, messaging_operation_name) (
  increase(worker_job_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", messaging_destination_name="WorkerCritical", outcome=~"failure|timeout"}[15m])
) >= 3
```

Les erreurs de la tâche se trouvent dans le journal du worker, sous le nom de la tâche, ou dans celui des workers critiques là où ils prennent cette file.

### OneUptimeCronFailing

Une tâche planifiée a échoué 3 fois ou plus en 15 minutes. Dans une sonde, ces tâches récupèrent les moniteurs qu'elle vérifie et signalent qu'elle est en vie. Elle se déclenche au bout de 5 minutes.

```text title="PromQL"
sum by (namespace, job, cron_job) (
  increase(oneuptime_cron_run_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", outcome="error"}[15m])
) >= 3
```

Les erreurs de la tâche se trouvent dans le journal du service qui l'exécute.

### OneUptimeQueueBacklogGrowing

Plus de 1 000 tâches attendent dans une file, et davantage qu'il y a 30 minutes : les workers les prennent moins vite qu'elles n'arrivent. Elle se déclenche au bout de 15 minutes.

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

Ajoutez des workers, ou trouvez la tâche lente dans les traces du worker : `worker.job.duration` et `worker.job.wait.duration` montrent dans quelle file elle se trouve.

### OneUptimeEventLoopLagHigh

La boucle d'événements d'un processus a eu plus de 500 ms de retard (p99) pendant 10 minutes : chaque requête, tâche et minuterie de ce processus attend d'autant. Une limite de CPU qui bride le pod, ou une longue tâche qui ne rend jamais la main, produit ce retard.

```text title="PromQL"
max by (namespace, job, pod) (
  process_runtime_nodejs_eventloop_lag{namespace="oneuptime", job=~"oneuptime-.+-metrics", quantile="p99"}
) > 500
```

Chaque mesure du retard couvre le temps écoulé depuis la précédente. Avec l'export OTLP et le point de terminaison Prometheus tous deux activés, ils mesurent à tour de rôle : chacun voit donc une partie du temps, et un pic bref peut n'apparaître que dans l'un des deux.

### OneUptimeDatabaseConnectionsWaiting

Des requêtes d'un processus ont attendu une connexion PostgreSQL pendant 10 minutes : son pool est plein.

```text title="PromQL"
max by (namespace, job, pod, db_pool_role) (
  db_client_connection_count{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="pending"}
) > 0
```

Cherchez les requêtes lentes dans `db.client.operation.duration` et les traces, ou donnez plus de connexions au pool, dans la limite de ce que PostgreSQL autorise.

### OneUptimeServerErrors

Plus de 5 % des requêtes auxquelles un service a répondu en 5 minutes étaient des erreurs 5xx, alors qu'il répondait à plus d'une requête toutes les 10 secondes, pendant 10 minutes.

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

Les causes des erreurs se trouvent dans le journal et les traces du service. `http.route` indique quelle route les renvoie.

### OneUptimeMetricsDown

Prometheus n'a pas pu collecter les métriques d'un pod OneUptime pendant 5 minutes : il est arrêté, en train de redémarrer ou ne sert pas ses métriques, et les autres alertes ne peuvent pas le voir pendant ce temps.

```text title="PromQL"
up{namespace="oneuptime", job=~"oneuptime-.+-metrics"} == 0
```

Elle lit `up`, que Prometheus enregistre à chaque collecte : un projet OneUptime n'a donc pas cette série. Dans ce cas, faites alerter un moniteur quand les métriques cessent d'arriver, et surveillez OneUptime de l'extérieur avec un heartbeat.

## Les métriques

Chaque métrique que OneUptime enregistre sur lui-même, classée selon ce qu'elle mesure. Les noms sont ceux d'OpenTelemetry ; collectés, un `.` devient un `_`, comme dans [Prometheus et Grafana](#prometheus-et-grafana). Un compteur ne fait que croître : lisez son taux. Un histogramme compte les valeurs par compartiments : lisez ses percentiles. Une jauge, comme un compteur bidirectionnel, est une valeur telle qu'elle est maintenant ; au format de Prometheus, un compteur bidirectionnel est une jauge.

Chaque attribut prend l'une de quelques valeurs, comme le nom d'une file ou le modèle d'une route, jamais une personne ou un enregistrement. Les exceptions sont `oneuptime.telemetry.ingest.dropped.count`, qui nomme le projet et le filtre de suppression, et les métriques de notification, qui nomment un canal personnalisé. Chaque métrique porte aussi les attributs propres du service : `service.name`, et sur Kubernetes son pod, son espace de noms et son nœud.

Une métrique apparaît dès que OneUptime l'enregistre pour la première fois : celle d'une sonde dans les sondes uniquement, et celle d'une tâche une fois qu'une tâche s'exécute.

This release records the tables of HTTP requests; background jobs and queues; scheduled jobs; Valkey, caches and locks; health checks, logs and faults; telemetry ingestion; probes; notifications and on-call; live updates; workflows, runbooks, the runner and AI; and sign-ins, limits, billing and integrations, but for what the note above each leaves out. It does not record the other tables yet, so their metrics, and the panels and alerts that read them, stay empty: databases. The Node.js processes table is the Node.js server's: a Rust server has no event loop or JavaScript heap to measure, so `OneUptimeEventLoopLagHigh` never fires.

### Requêtes HTTP

Chaque requête à laquelle répond un serveur OneUptime, et chaque requête qu'il fait à un autre serveur. `http.route` est le modèle de la route, comme `/api/monitor/:id`, ou `unmatched` pour une requête qu'aucune route n'a prise : jamais l'adresse elle-même. This release records the requests a server answers, and not yet those it makes to other servers: `http.client.request.count` and `http.client.request.duration`.

| Métrique | Type | Unité | Attributs | Ce qu'elle mesure |
| --- | --- | --- | --- | --- |
| `http.server.request.count` | Compteur | `1` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Requêtes servies |
| `http.server.request.duration` | Histogramme | `ms` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Le temps mis à répondre à chaque requête |
| `http.server.active_requests` | Compteur bidirectionnel | `1` | `http.request.method` | Requêtes en cours de traitement |
| `http.server.request.body.size` | Histogramme | `By` | `http.request.method`, `http.route` | La taille du corps de chaque requête |
| `http.server.response.body.size` | Histogramme | `By` | `http.request.method`, `http.route`, `status_class` | La taille du corps de chaque réponse |
| `http.client.request.count` | Compteur | `1` | `http.request.method`, `http.response.status_code`, `http.response.status_class`, `http.client.target`, `http.client.library` | Requêtes que OneUptime a faites à d'autres serveurs : `http.client.target` vaut `internal` pour ses propres services, `external` pour les autres |
| `http.client.request.duration` | Histogramme | `ms` | `http.request.method`, `http.response.status_class`, `http.client.target`, `http.client.library` | La durée de chacune de ces requêtes |

### Tâches en arrière-plan et files d'attente

Les tâches que OneUptime met en file d'attente dans PostgreSQL et exécute en arrière-plan : ingestion de télémétrie, notifications, alertes d'astreinte, résultats des moniteurs et le reste. `messaging.destination.name` est la file, et `messaging.operation.name` la tâche.

| Métrique | Type | Unité | Attributs | Ce qu'elle mesure |
| --- | --- | --- | --- | --- |
| `worker.job.count` | Compteur | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Tâches exécutées, par `outcome` : `success`, `failure`, `timeout`, ou `delayed` pour une tâche remise dans sa file pour s'exécuter plus tard |
| `worker.job.duration` | Histogramme | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | La durée d'exécution de chaque tâche |
| `worker.job.active` | Compteur bidirectionnel | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Tâches en cours d'exécution |
| `worker.job.wait.duration` | Histogramme | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Le temps que chaque tâche a attendu dans sa file avant qu'un worker la démarre |
| `worker.job.retry.count` | Compteur | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Tâches relancées après une tentative en échec |
| `worker.job.stalled.count` | Compteur | `1` | `messaging.system`, `messaging.destination.name` | Tâches dont le worker a cessé de renouveler le verrou avant qu'elles se terminent |
| `worker.error.count` | Compteur | `1` | `messaging.system`, `messaging.destination.name` | Erreurs du worker d'une file lui-même, comme une connexion perdue à PostgreSQL |
| `queue.enqueue.count` | Compteur | `1` | `messaging.system`, `messaging.destination.name`, `outcome` | Tâches ajoutées à une file, par `outcome` : `enqueued`, `deduplicated`, ou `error` pour une tâche qui n'a pas pu être ajoutée, comme une tâche refusée pendant que le Valkey des files d'attente est indisponible |
| `queue.size` | Jauge | `1` | `messaging.system`, `messaging.destination.name`, `state` | Tâches dans chaque file en ce moment, par `state` : `waiting`, `active`, `delayed`, `failed` et les autres |

### Tâches planifiées

Les tâches que OneUptime exécute selon une planification, comme la récupération par les sondes de leurs moniteurs, ou le nettoyage des anciennes données. `cron.job` est le nom de la tâche.

| Métrique | Type | Unité | Attributs | Ce qu'elle mesure |
| --- | --- | --- | --- | --- |
| `oneuptime.cron.run.count` | Compteur | `1` | `cron.job`, `cron.runner`, `outcome` | Exécutions, par `outcome` : `success`, `error` ou `skipped` |
| `oneuptime.cron.run.duration` | Histogramme | `ms` | `cron.job`, `cron.runner`, `outcome` | La durée de chaque exécution |
| `oneuptime.cron.skipped.count` | Compteur | `1` | `cron.job`, `reason` | Exécutions sautées, par exemple quand l'exécution précédente détenait encore le verrou de la tâche |

### Bases de données

Les propres PostgreSQL, ClickHouse et Valkey de OneUptime. `db.system.name` nomme la base de données, et `db.pool.role` le pool PostgreSQL : `primary` ou `replica`.

| Métrique | Type | Unité | Attributs | Ce qu'elle mesure |
| --- | --- | --- | --- | --- |
| `db.client.operation.count` | Compteur | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Requêtes et commandes exécutées |
| `db.client.operation.duration` | Histogramme | `ms` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | La durée de chacune |
| `db.client.error.count` | Compteur | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `error.type` | Requêtes et opérations du pool qui ont échoué, par `error.type` |
| `db.client.slow_query.count` | Compteur | `1` | `db.system.name`, `cause` | Requêtes plus lentes que le seuil des requêtes lentes, par `cause` : `database` pour la base de données, ou `event_loop` pour la propre boucle d'événements du processus |
| `db.client.lock_contention.count` | Compteur | `1` | `db.system.name`, `db.response.status_code` | Délais d'attente de verrou PostgreSQL dépassés (55P03) et interblocages (40P01) |
| `db.client.timeout.count` | Compteur | `1` | `db.system.name`, `reason` | Requêtes, et attentes d'une connexion, qui ont expiré |
| `db.client.connection.count` | Jauge | `1` | `db.system.name`, `db.pool.role`, `state` | Connexions PostgreSQL de chaque pool, par `state` : `used`, `idle`, ou `pending` pour une requête qui en attend une |
| `oneuptime.db.read_replica.read.count` | Compteur | `1` | `db.system.name`, `outcome` | Lectures servies par le réplica de lecture, ou restées sur le primaire, par `outcome` |
| `oneuptime.db.queue_job_connections.running` | Jauge | `1` | — | Connexions PostgreSQL que détiennent en ce moment les tâches en arrière-plan, dans la limite de leur part du pool |
| `oneuptime.db.queue_job_connections.waiting` | Jauge | `1` | — | Tâches en arrière-plan qui attendent en ce moment une connexion PostgreSQL de leur part du pool |

### Valkey, caches et verrous

This release records the reconnections to Valkey and whether it is connected, the lookups of the cache every server shares, and the locks and permits, and not yet the in-memory caches' lookups and `oneuptime.cache.eviction.count`. `oneuptime.cache.rule_set.generation.count` stays empty: a Rust server keeps no project's rules between the incidents and alerts it creates, reading them each time, so no generation of them starts.

| Métrique | Type | Unité | Attributs | Ce qu'elle mesure |
| --- | --- | --- | --- | --- |
| `oneuptime.redis.reconnect.count` | Compteur | `1` | `redis.client` | Reconnexions à Valkey, par `redis.client` : `primary`, `bullmq` pour les files, `bullmq-fail-fast` pour les tâches ajoutées en dehors d'une tâche de file, qui sont refusées tant que le Valkey des files est absent, ou `job-data` pour les données que lisent les tâches en file depuis un Valkey de files séparé |
| `oneuptime.redis.connected` | Jauge | `1` | `redis.client` | `1` tant que le client est connecté à Valkey, `0` sinon |
| `oneuptime.cache.request.count` | Compteur | `1` | `cache.tier`, `outcome` | Consultations du cache, par `cache.tier` et `outcome` : `hit`, `miss` ou `error` |
| `oneuptime.cache.eviction.count` | Compteur | `1` | `cache.tier`, `reason` | Entrées qu'un cache en mémoire a évincées ou refusées, par `reason` |
| `oneuptime.cache.rule_set.generation.count` | Compteur | `1` | `scope`, `cause` | Changements des règles des projets gardées en cache, après lesquels chaque processus les relit |
| `oneuptime.semaphore.acquire.count` | Compteur | `1` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Tentatives de prendre un verrou ou un jeton partagé via Valkey, par `outcome` |
| `oneuptime.semaphore.acquire.duration` | Histogramme | `ms` | `semaphore.kind`, `semaphore.namespace`, `outcome` | La durée de chaque tentative |
| `oneuptime.semaphore.lock_lost.count` | Compteur | `1` | `semaphore.kind`, `semaphore.namespace` | Verrous et jetons perdus avant d'avoir été libérés |

### Processus Node.js

Chaque processus OneUptime enregistre celles-ci. Au format Prometheus, `process.runtime.nodejs.eventloop.lag` a une étiquette `quantile` au lieu d'un attribut qui lui soit propre : `mean`, `p99` ou `max`.

| Métrique | Type | Unité | Attributs | Ce qu'elle mesure |
| --- | --- | --- | --- | --- |
| `process.runtime.nodejs.eventloop.lag` | Jauge | `ms` | `quantile` | Le retard avec lequel la boucle d'événements a exécuté ce qui était dû, depuis la dernière mesure : le premier chiffre à lire quand OneUptime est lent |
| `process.runtime.nodejs.eventloop.utilization` | Jauge | `1` | — | La part du temps où la boucle d'événements a été occupée depuis la dernière mesure, de 0 à 1 |
| `process.runtime.nodejs.cpu.utilization` | Jauge | `1` | — | La part d'un cœur de CPU que le processus a utilisée depuis la dernière mesure ; au-dessus de 1 sur plusieurs cœurs |
| `process.runtime.nodejs.memory.heap.used` | Jauge | `By` | — | Tas JavaScript utilisé |
| `process.runtime.nodejs.memory.heap.total` | Jauge | `By` | — | Tas JavaScript alloué |
| `process.runtime.nodejs.memory.heap.limit` | Jauge | `By` | — | Le tas maximal que le processus peut utiliser |
| `process.runtime.nodejs.memory.heap.utilization` | Jauge | `1` | — | Tas utilisé, en part de cette limite, de 0 à 1 |
| `process.runtime.nodejs.memory.rss` | Jauge | `By` | — | Toute la mémoire que détient le processus |
| `process.runtime.nodejs.memory.external` | Jauge | `By` | — | Mémoire des objets hors du tas que détiennent des objets JavaScript |
| `process.runtime.nodejs.memory.array_buffers` | Jauge | `By` | — | Mémoire des buffers, y compris ceux de Node.js lui-même |
| `process.runtime.nodejs.gc.duration` | Histogramme | `ms` | `gc.type` | Le temps pendant lequel chaque passage du ramasse-miettes a suspendu le processus, par `gc.type` |
| `process.runtime.nodejs.active_resources` | Jauge | `1` | — | Handles et requêtes qui maintiennent le processus en marche : sockets, minuteurs, fichiers |
| `process.runtime.nodejs.uptime` | Jauge | `s` | — | Depuis combien de temps le processus tourne |

### Contrôles de santé, journaux et défaillances

This release records the answers to the status checks and the lines OneUptime logs, and not yet the errors it met: `oneuptime.fault.count`. It sends no log lines over OTLP yet, so it records none of `otel.sdk.processor.log.processed`, `otel.sdk.processor.log.queue.size` and `otel.sdk.processor.log.queue.capacity`.

| Métrique | Type | Unité | Attributs | Ce qu'elle mesure |
| --- | --- | --- | --- | --- |
| `status.check.success` | Compteur | `1` | — | Réponses à `/status` |
| `status.ready.success` | Compteur | `1` | — | Réponses à `/status/ready` indiquant prêt |
| `status.ready.failed` | Compteur | `1` | — | Réponses à `/status/ready` indiquant non prêt |
| `status.live.success` | Compteur | `1` | — | Réponses à `/status/live` indiquant vivant |
| `status.live.failed` | Compteur | `1` | — | Réponses à `/status/live` indiquant non vivant |
| `status.dependency.check.count` | Compteur | `1` | `dependency`, `outcome` | Réponses à `/status/database`, `/status/analytics-database` et `/status/global-cache`, par `dependency` et `outcome` |
| `oneuptime.log.count` | Compteur | `1` | `severity` | Lignes que OneUptime a journalisées, par `severity` |
| `oneuptime.fault.count` | Compteur | `1` | `error.class`, `error.type` | Erreurs que OneUptime a rencontrées, par `error.class` et `error.type`, y compris celles que sa vue Problèmes écarte |
| `otel.sdk.processor.log.processed` | Compteur | `1` | `error.type` | Lignes de journal envoyées par OTLP ; `error.type` indique `queue_full` ou `export_failed` pour celles qui sont perdues |
| `otel.sdk.processor.log.queue.size` | Jauge | `1` | — | Lignes de journal en attente d'envoi |
| `otel.sdk.processor.log.queue.capacity` | Jauge | `1` | — | Le nombre maximal de lignes que contient cette file avant d'écarter les nouvelles |

### Ingestion de télémétrie

Les journaux, métriques, traces et le reste que OneUptime ingère pour ses projets. `telemetry.signal` en est le type, comme `logs` ou `traces`, et `telemetry.surface` la façon dont ils sont arrivés : OTLP, un point de terminaison compatible, un import. This release records the requests each route and protocol takes in, the MQTT clients connected, the records kept and dropped, the rows written to ClickHouse, the batches the write-ahead log hands on and what it holds, and the telemetry writer's work; decoded sizes are those of OTLP's own payloads, over HTTP and gRPC. Of the requests and batches refused, it counts those refused for their key, a budget or the telemetry queue, those over OTLP's size, the publishes MQTT drops, those answered while ingestion is switched off and the batches ClickHouse refuses once they were taken in. The rows waiting to be written are those still in memory: once in the write-ahead log on disk, they are counted in the bytes waiting until ClickHouse has them. A Rust server decodes each payload while it answers its request and keeps none waiting in a queue, so it records none of `oneuptime.telemetry.body_store.operation.count`, `oneuptime.telemetry.body_store.operation.duration`, `oneuptime.telemetry.body_store.bytes`, `oneuptime.telemetry.decode_budget.wait.duration`, `oneuptime.telemetry.decode_budget.inflight_bytes` and `oneuptime.telemetry.decode_budget.waiting`. It refuses a write when its buffer is full rather than holding it, so it records no `oneuptime.telemetry.fanin.capacity_waiters`, and it keeps no address or user a scrub rule hid for Security Events, so it records neither `oneuptime.security.address_vault.write.count` nor `oneuptime.security.user_vault.write.count`.

| Métrique | Type | Unité | Attributs | Ce qu'elle mesure |
| --- | --- | --- | --- | --- |
| `telemetry.ingest.request.count` | Compteur | `1` | `telemetry.signal`, `telemetry.surface`, `outcome`, `drop.reason` | Requêtes d'ingestion, par `outcome` : `accepted`, `rejected` ou `error` |
| `telemetry.ingest.request.duration` | Histogramme | `ms` | `telemetry.signal`, `telemetry.surface`, `outcome` | Le temps mis à répondre à chaque requête |
| `telemetry.ingest.request.payload.size` | Histogramme | `By` | `telemetry.signal`, `telemetry.surface` | La taille du corps de chaque requête tel qu'il est arrivé, avant décompression |
| `telemetry.ingest.bytes` | Compteur | `By` | `telemetry.signal`, `telemetry.surface` | Octets reçus, avant décompression |
| `telemetry.ingest.decoded.bytes` | Compteur | `By` | `telemetry.signal` | Octets lus, une fois décompressés et décodés |
| `telemetry.ingest.decoded.size` | Histogramme | `By` | `telemetry.signal` | La taille de chaque charge utile, une fois décompressée et décodée |
| `telemetry.ingest.records` | Compteur | `1` | `telemetry.signal` | Enregistrements ingérés : lignes de journal, spans, points de métriques et le reste |
| `telemetry.ingest.persisted.rows` | Compteur | `1` | `db.collection.name` | Lignes écrites dans ClickHouse, par `db.collection.name`, la table |
| `telemetry.ingest.persisted.bytes` | Compteur | `By` | `db.collection.name` | Octets écrits dans ClickHouse |
| `telemetry.ingest.rejected.count` | Compteur | `1` | `telemetry.signal`, `telemetry.surface`, `reason` | Requêtes et lots refusés, délestés ou abandonnés avant d'être stockés, par `reason` |
| `oneuptime.telemetry.ingest.dropped.count` | Compteur | `1` | `telemetry.signal`, `oneuptime.drop_filter.action`, `oneuptime.project.id`, `oneuptime.drop_filter.id` | Enregistrements que les filtres de suppression d'un projet ont écartés, par projet et par filtre : une série pour chaque filtre qui supprime |
| `oneuptime.telemetry.mqtt.active_connections` | Compteur bidirectionnel | `1` | — | Clients MQTT connectés en ce moment |
| `oneuptime.telemetry.fanin.flush.count` | Compteur | `1` | `db.collection.name`, `outcome` | Lots écrits dans ClickHouse, ou remis au telemetry writer, par `outcome` |
| `oneuptime.telemetry.fanin.flush.duration` | Histogramme | `ms` | `db.collection.name`, `outcome` | Le temps mis à écrire chaque lot |
| `oneuptime.telemetry.fanin.batch.rows` | Histogramme | `1` | `db.collection.name` | Lignes dans chaque lot |
| `oneuptime.telemetry.fanin.batch.bytes` | Histogramme | `By` | `db.collection.name` | La taille de chaque lot |
| `oneuptime.telemetry.fanin.retry.count` | Compteur | `1` | `db.collection.name`, `oneuptime.fanin.held` | Lots réécrits après un échec passager |
| `oneuptime.telemetry.fanin.too_many_partitions.rows` | Compteur | `1` | `db.collection.name` | Lignes que ClickHouse a refusées parce qu'elles tombaient dans trop de partitions, réécrites une par une |
| `oneuptime.telemetry.fanin.buffered_rows` | Jauge | `1` | `db.collection.name` | Lignes en attente d'écriture en ce moment |
| `oneuptime.telemetry.fanin.pending_bytes` | Jauge | `By` | — | Octets en attente en ce moment, ou en cours d'écriture |
| `oneuptime.telemetry.fanin.active_inserts` | Jauge | `1` | — | Lots en cours d'écriture |
| `oneuptime.telemetry.fanin.capacity_waiters` | Jauge | `1` | — | Écritures qui attendent en ce moment de la place dans le tampon |
| `oneuptime.telemetry.writer.request.count` | Compteur | `1` | `db.collection.name`, `outcome` | Lots que le telemetry writer a pris, par `outcome` |
| `oneuptime.telemetry.writer.request.duration` | Histogramme | `ms` | `db.collection.name`, `outcome` | Le temps qu'il a mis pour chacun |
| `oneuptime.telemetry.writer.shed.count` | Compteur | `1` | — | Lots que le telemetry writer a refusés avec 429, parce qu'il était plein |
| `oneuptime.telemetry.writer.forward.bytes` | Compteur | `By` | `db.collection.name`, `encoding` | Octets que les autres pods ont envoyés au telemetry writer, par `encoding` : `raw` ou `gzip` |
| `oneuptime.telemetry.writer.forward.splits.count` | Compteur | `1` | `db.collection.name` | Lots trop gros pour le telemetry writer, coupés en deux |
| `oneuptime.telemetry.writer.inflight` | Jauge | `1` | — | Lots que le telemetry writer écrit en ce moment |
| `oneuptime.telemetry.writer.inflight_bytes` | Jauge | `By` | — | Octets qu'il écrit en ce moment |
| `oneuptime.telemetry.body_store.operation.count` | Compteur | `1` | `operation`, `outcome` | Charges utiles stockées, lues et supprimées pendant qu'elles attendent dans une file, par `operation` et `outcome` |
| `oneuptime.telemetry.body_store.operation.duration` | Histogramme | `ms` | `operation` | La durée de chacune |
| `oneuptime.telemetry.body_store.bytes` | Compteur | `By` | `operation` | Octets stockés et lus, par `operation` |
| `oneuptime.telemetry.decode_budget.wait.duration` | Histogramme | `ms` | — | Le temps qu'une tâche a attendu de la mémoire pour décoder sa charge utile |
| `oneuptime.telemetry.decode_budget.inflight_bytes` | Jauge | `By` | — | Mémoire que détiennent en ce moment les charges utiles en cours de décodage |
| `oneuptime.telemetry.decode_budget.waiting` | Jauge | `1` | — | Tâches qui attendent en ce moment cette mémoire |
| `oneuptime.security.address_vault.write.count` | Compteur | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.address_vault.outcome` | Adresses masquées par une règle de masquage et conservées pour les Événements de sécurité, par résultat |
| `oneuptime.security.user_vault.write.count` | Compteur | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.user_vault.outcome` | Utilisateurs masqués par une règle de masquage et conservés pour les Événements de sécurité, par résultat |

### Sondes

Les sondes enregistrent celles-ci, sauf les métriques `probe.scheduling.*`, `probe.dispatch.lag` et `probe.monitor_test.wait`, qu'enregistrent les serveurs `app` qui distribuent leur travail aux sondes.

| Métrique | Type | Unité | Attributs | Ce qu'elle mesure |
| --- | --- | --- | --- | --- |
| `probe.monitor.check.count` | Compteur | `1` | `monitor.type`, `outcome` | Vérifications de moniteurs exécutées, par `monitor.type` et `outcome` |
| `probe.monitor.check.duration` | Histogramme | `ms` | `monitor.type`, `outcome` | La durée de chaque vérification |
| `probe.monitor.check.overlap.count` | Compteur | `1` | `monitor.type`, `outcome` | Moniteurs distribués de nouveau alors qu'une de leurs vérifications était encore en cours, par `outcome` : `deferred` ou `superseded` |
| `probe.network_device.poll.count` | Compteur | `1` | `poll_mode`, `outcome` | Interrogations d'équipements réseau, par `poll_mode` (`ping` ou `snmp`) et `outcome` |
| `probe.network_device.poll.duration` | Histogramme | `ms` | `poll_mode`, `outcome` | La durée de chaque interrogation |
| `probe.network_device.poll.slots.in_use` | Jauge | `1` | — | Interrogations d'équipements réseau en cours |
| `probe.network_device.poll.slots.capacity` | Jauge | `1` | — | Le nombre maximal pouvant s'exécuter à la fois (`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`) |
| `probe.network_device.poll.slots.waiting` | Jauge | `1` | — | Interrogations qui attendent en ce moment un emplacement |
| `probe.certificate_revocation.cache.lookup.count` | Compteur | `1` | `cache`, `result` | Consultations des caches de révocation de certificats, par `cache` (`ocsp` ou `crl`) et `result` |
| `probe.certificate_revocation.crl_cache.size` | Jauge | `1` | — | Listes de révocation de certificats conservées en ce moment |
| `probe.certificate_revocation.crl_cache.bytes` | Jauge | `By` | — | La mémoire qu'elles occupent, plafonnée par `PROBE_CRL_CACHE_MAX_MB` |
| `probe.ingest.batch.count` | Compteur | `1` | `outcome` | Lots de résultats de vérification envoyés à OneUptime, par `outcome` |
| `probe.ingest.batch.duration` | Histogramme | `ms` | `outcome` | Le temps mis à envoyer chaque lot |
| `probe.ingest.batch.size` | Histogramme | `1` | `outcome` | Résultats de vérification dans chaque lot |
| `probe.ingest.batch.bytes` | Compteur | `By` | `outcome` | Octets envoyés |
| `probe.ingest.dropped.count` | Compteur | `1` | `reason` | Résultats de vérification refusés ou jamais remis, par `reason` |
| `probe.ingest.queue.size` | Jauge | `1` | — | Résultats de vérification en attente d'envoi |
| `probe.ingest.queue.bytes` | Jauge | `By` | — | Octets en attente en ce moment |
| `probe.network_device.ingest.batch.count` | Compteur | `1` | `outcome` | Lots de résultats d'interrogation envoyés à OneUptime, par `outcome` |
| `probe.network_device.ingest.batch.duration` | Histogramme | `ms` | `outcome` | Le temps mis à envoyer chaque lot |
| `probe.network_device.ingest.batch.size` | Histogramme | `1` | `outcome` | Résultats d'interrogation dans chaque lot |
| `probe.network_device.ingest.batch.bytes` | Compteur | `By` | `outcome` | Octets envoyés |
| `probe.network_device.ingest.dropped.count` | Compteur | `1` | `reason` | Résultats d'interrogation refusés ou jamais remis, par `reason` |
| `probe.network_device.ingest.queue.size` | Jauge | `1` | — | Résultats d'interrogation en attente d'envoi |
| `probe.network_device.ingest.queue.bytes` | Jauge | `By` | — | Octets en attente en ce moment |
| `probe.synthetic.slots.running` | Jauge | `1` | — | Vérifications de moniteurs synthétiques en cours |
| `probe.synthetic.slots.waiting` | Jauge | `1` | — | Vérifications de moniteurs synthétiques qui attendent en ce moment un emplacement |
| `probe.synthetic.rejected.count` | Compteur | `1` | `reason` | Vérifications de moniteurs synthétiques refusées, la file étant pleine |
| `probe.traceroute.skipped.count` | Compteur | `1` | — | Traceroutes qui suivent une vérification en échec, sautés parce que trop sont déjà en cours |
| `probe.scheduling.waiting` | Jauge | `1` | `lane` | Demandes de travail des sondes qui attendent en ce moment un emplacement sur ce serveur `app`, par `lane` : `work` ou `monitor-tests` |
| `probe.scheduling.running` | Jauge | `1` | `lane` | Demandes de travail des sondes en cours sur ce serveur `app` |
| `probe.scheduling.slot_wait` | Histogramme | `ms` | `lane` | Le temps que chaque demande d'une sonde a attendu un emplacement |
| `probe.scheduling.refused.count` | Compteur | `1` | `lane`, `reason` | Demandes des sondes refusées avec une réponse « occupé », par `reason` : `queue-full` ou `waited-too-long` |
| `probe.scheduling.reconnect.count` | Compteur | `1` | `lane` | Réponses qui ont demandé à une sonde de se reconnecter parce que des demandes attendaient une place sur ce serveur `app`, pour que ses demandes suivantes puissent en joindre un qui a de la place, par `lane` |
| `probe.dispatch.lag` | Histogramme | `ms` | — | Le retard avec lequel chaque moniteur a été remis à sa sonde, après son échéance : un intervalle entier ou plus correspond à une vérification sautée |
| `probe.monitor_test.wait` | Histogramme | `ms` | — | Le temps que chaque exécution de « Tester le moniteur » a attendu une sonde |

### Notifications et astreinte

Ce que compte chaque métrique `notification.*`, et les valeurs de ses attributs, figurent sur [Métriques de distribution des notifications](/docs/self-hosted/notification-delivery-metrics).

This release records the incidents, alerts and episodes that call for notifications, the notifications handed to providers and how the providers said they ended, the on-call policies that could not start and the maintenance events that could not move on time, the on-call shift reminders and calendar feeds, and not yet how long after their trigger or the time they were due they went out: `notification.time_to_send` and `notification.send.lag`. `oneuptime.create_chain.unfinished_at_shutdown.count` stays empty: before a Rust server answers a create, it has run the record's rules, written its on-call policies' runs and queued the job that opens its channels, which runs even if that server stops, so nothing a create sets off is lost when a server stops. A post into a Slack, Microsoft Teams, Mattermost or Matrix channel is counted but not timed, and an on-call page sent to a custom channel does not say which channel it went to.

| Métrique | Type | Unité | Attributs | Ce qu'elle mesure |
| --- | --- | --- | --- | --- |
| `notification.trigger.count` | Compteur | `1` | `notification.trigger.type`, `notification.trigger.source`, `monitor.type` | Incidents, alertes et épisodes créés qui notifient des personnes |
| `notification.send.count` | Compteur | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Notifications remises à un fournisseur, par `outcome` : `success`, `failure` ou `not_sent` |
| `notification.send.duration` | Histogramme | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Le temps que le fournisseur a mis à prendre chacune |
| `notification.time_to_send` | Histogramme | `ms` | `notification.channel`, `notification.page.start`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Combien de temps après son déclencheur une alerte d'astreinte a atteint son fournisseur |
| `notification.send.lag` | Histogramme | `ms` | `notification.channel`, `notification.schedule`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Combien de temps après son échéance une notification envoyée plus tard a atteint son fournisseur |
| `notification.delivery.count` | Compteur | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Comment se sont terminées les notifications que les fournisseurs ont acceptées, selon ce qu'ils en signalent |
| `notification.delivery.duration` | Histogramme | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Combien de temps après son acceptation par le fournisseur chacune s'est terminée |
| `oneuptime.on_call.policy_start.failure.count` | Compteur | `1` | `on_call.page.role`, `notification.trigger.type` | Politiques d'astreinte qu'un nouvel incident, une nouvelle alerte ou un nouvel épisode devait déclencher et qui n'ont pas pu démarrer : personne n'a donc été alerté |
| `oneuptime.create_chain.unfinished_at_shutdown.count` | Compteur | `1` | `notification.trigger.type` | Incidents, alertes et épisodes dont les règles, les alertes d'astreinte et les canaux étaient encore en cours quand un serveur s'est arrêté |
| `oneuptime.scheduled_maintenance.state_change.failure.count` | Compteur | `1` | `scheduled_maintenance.state_change` | Événements de maintenance qui n'ont pas pu commencer ou se terminer à l'heure ; chacun est retenté |
| `oncall_shift_reminders` | Compteur | `1` | `oneuptime.oncall_shift_reminder.outcome` | Rappels de permanence d'astreinte et avis de changement, par résultat |
| `oncall_calendar_render_duration_ms` | Histogramme | `ms` | `oneuptime.oncall_calendar.feed_kind` | Le temps mis à construire un flux de calendrier d'astreinte |
| `oncall_calendar_render_events` | Histogramme | `1` | `oneuptime.oncall_calendar.feed_kind` | Événements dans chaque flux de calendrier construit |

### Mises à jour en direct

Les pages que les gens ont ouvertes suivent les enregistrements qu'elles affichent grâce aux mises à jour en direct.

This release records the pages connected and what they follow, the requests to follow records, the connections by transport, the changes queued, told and dropped, and how long a write waited to learn who could read its records before it. `oneuptime.realtime.cluster.rpc.duration` and `oneuptime.realtime.cluster.rpc.timeout.count` stay empty: a Rust server does not look for the pages listening on the other servers. It sends each change to them all, and each tells its own pages; before a write that may take a record away from someone, it asks them all who among their own pages could read it.

| Métrique | Type | Unité | Attributs | Ce qu'elle mesure |
| --- | --- | --- | --- | --- |
| `oneuptime.realtime.connections.active` | Jauge | `1` | — | Navigateurs connectés en ce moment |
| `oneuptime.realtime.rooms.active` | Jauge | `1` | — | Types d'enregistrements qu'ils suivent en ce moment |
| `oneuptime.realtime.pending_events` | Jauge | `1` | — | Modifications en attente d'envoi |
| `oneuptime.realtime.join.count` | Compteur | `1` | `oneuptime.realtime.outcome` | Demandes de suivi d'enregistrements, par résultat |
| `oneuptime.realtime.connection.count` | Compteur | `1` | `oneuptime.realtime.transport` | Connexions de mises à jour en direct, par le transport sur lequel elles se sont ouvertes (`websocket`, `polling`), et celles en long-polling passées à WebSocket (`upgraded`) |
| `oneuptime.realtime.event.count` | Compteur | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Modifications mises en file, envoyées ou abandonnées, par table, type de modification et résultat |
| `oneuptime.realtime.cluster.rpc.duration` | Histogramme | `ms` | `oneuptime.realtime.outcome` | Le temps que les serveurs ont mis à apprendre les uns des autres qui suit une modification |
| `oneuptime.realtime.cluster.rpc.timeout.count` | Compteur | `1` | — | Parmi ces échanges, ceux qui ont expiré |
| `oneuptime.realtime.before_write.decision.duration` | Histogramme | `ms` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Le temps qu'une modification a attendu pour savoir qui peut lire les enregistrements qu'elle touche |
| `oneuptime.realtime.before_write.decision.skipped.count` | Compteur | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type` | Modifications pour lesquelles aucun droit de lecture n'a eu besoin d'être vérifié |

### Flux de travail, runbooks, l'agent Runbook et l'IA

This release records the workflow runs and components, the runbook runs and steps, the calls to AI models and the tools OneUptime AI and its MCP server ran, and not yet the jobs a runner ran, which a runner records itself: `oneuptime.runner.job.count`, `oneuptime.runner.job.duration` and `oneuptime.runner.job.active`.

| Métrique | Type | Unité | Attributs | Ce qu'elle mesure |
| --- | --- | --- | --- | --- |
| `oneuptime.workflow.run.count` | Compteur | `1` | `outcome`, `mode` | Exécutions de flux de travail, par `outcome` et `mode` |
| `oneuptime.workflow.run.duration` | Histogramme | `ms` | `outcome`, `mode` | La durée de chaque exécution |
| `oneuptime.workflow.component.count` | Compteur | `1` | `workflow.component.id`, `outcome` | Composants de flux de travail exécutés, par `workflow.component.id` et `outcome` |
| `oneuptime.workflow.component.duration` | Histogramme | `ms` | `workflow.component.id`, `outcome` | La durée de chacun |
| `oneuptime.runbook.execution.count` | Compteur | `1` | `outcome` | Exécutions de runbooks, par `outcome` |
| `oneuptime.runbook.execution.duration` | Histogramme | `ms` | `outcome` | La durée de chacune |
| `oneuptime.runbook.step.count` | Compteur | `1` | `runbook.step.type`, `outcome` | Étapes de runbook exécutées, par `runbook.step.type` et `outcome` |
| `oneuptime.runbook.step.duration` | Histogramme | `ms` | `runbook.step.type`, `outcome` | La durée de chaque étape |
| `oneuptime.runner.job.count` | Compteur | `1` | `job.kind`, `job.subtype`, `outcome` | Tâches qu'un agent Runbook a exécutées, par `job.kind` (`runbook` ou `code_fix`) et `outcome` |
| `oneuptime.runner.job.duration` | Histogramme | `ms` | `job.kind`, `job.subtype`, `outcome` | La durée de chaque tâche |
| `oneuptime.runner.job.active` | Compteur bidirectionnel | `1` | `job.kind` | Tâches en cours sur un agent Runbook |
| `gen_ai.client.operation.count` | Compteur | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Appels à un modèle d'IA, par fournisseur, modèle et `outcome` |
| `gen_ai.client.operation.duration` | Histogramme | `ms` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | La durée de chaque appel |
| `gen_ai.client.token.usage` | Compteur | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.token.type` | Jetons utilisés, par fournisseur, modèle et `gen_ai.token.type` |
| `oneuptime.ai.tool.call.count` | Compteur | `1` | `ai.tool.name`, `outcome` | Outils que OneUptime AI a exécutés, par `ai.tool.name` et `outcome` |
| `oneuptime.ai.tool.call.duration` | Histogramme | `ms` | `ai.tool.name`, `outcome` | La durée de chacun |
| `oneuptime.mcp.tool.call.count` | Compteur | `1` | `mcp.tool.name`, `outcome` | Appels d'outils auxquels le serveur MCP de OneUptime a répondu, par `mcp.tool.name` et `outcome` |
| `oneuptime.mcp.tool.call.duration` | Histogramme | `ms` | `mcp.tool.name`, `outcome` | La durée de chacun |

### Connexions, limites, facturation et intégrations

This release records the sign-in attempts, the requests the rate limits refused and the integrations a minute's run left due for a read, and not yet `oneuptime.license.sync.count`, `oneuptime.billing.webhook.count`, `oneuptime.billing.metered_report.count`, `oneuptime.billing.metered_report.pass.count`, `oneuptime.billing.metered_report.pass.duration`, `oneuptime.billing.metered_report.pass.projects_left` and `oneuptime.marketplace.usage_report.count`.

| Métrique | Type | Unité | Attributs | Ce qu'elle mesure |
| --- | --- | --- | --- | --- |
| `oneuptime.auth.attempt.count` | Compteur | `1` | `auth.method`, `outcome` | Tentatives de connexion, par `auth.method` et `outcome` |
| `oneuptime.rate_limit.rejected.count` | Compteur | `1` | `rate_limit.scope`, `rate_limit.granularity` | Requêtes refusées par une limite de débit, par `rate_limit.scope` |
| `oneuptime.rate_limit.unavailable.count` | Compteur | `1` | — | Vérifications de limite de débit qui n'ont pas pu s'exécuter, Valkey ne répondant pas |
| `oneuptime.connection_read.due_unclaimed` | Histogramme | `1` | `connection.kind`, `reason` | Intégrations dont une lecture planifiée était due et que l'exécution de la minute a laissées à la suivante, par `connection.kind` et `reason` |
| `oneuptime.license.sync.count` | Compteur | `1` | `outcome` | Vérifications de licence Enterprise, par `outcome` |
| `oneuptime.billing.webhook.count` | Compteur | `1` | `billing.event.type`, `outcome` | Événements du fournisseur de facturation traités, par `billing.event.type` et `outcome` |
| `oneuptime.billing.metered_report.count` | Compteur | `1` | `billing.product`, `outcome` | Rapports d'utilisation envoyés à la facturation, par `billing.product` et `outcome` |
| `oneuptime.billing.metered_report.pass.count` | Compteur | `1` | `event` | Passages du rapport d'utilisation quotidien sur tous les projets, par `event` : `started` ou `finished` |
| `oneuptime.billing.metered_report.pass.duration` | Histogramme | `s` | — | La durée d'un passage |
| `oneuptime.billing.metered_report.pass.projects_left` | Jauge | `1` | — | Projets qu'il reste au passage en cours à rapporter |
| `oneuptime.marketplace.usage_report.count` | Compteur | `1` | `marketplace.provider`, `outcome` | Rapports d'utilisation envoyés à une place de marché cloud, par `marketplace.provider` et `outcome` |

## Dépannage

:::details Rien n'arrive
Vérifiez que le point de terminaison et les en-têtes, ou `none`, sont tous deux définis, et sur Docker Compose que l'interrupteur `DISABLE_TELEMETRY_FOR_*` de chaque service vaut `false`. Redémarrez ensuite OneUptime. À son démarrage, il journalise un avertissement quand il ne peut pas lire un en-tête, ou quand il n'envoie rien, et en donne la raison.
:::

:::details « Surveiller ce OneUptime » est activé, et rien n'arrive
Sa page dans l'Admin Dashboard en donne la raison quand elle peut la connaître : l'environnement nomme son propre point de terminaison, auquel les services envoient à la place ; `DISABLE_TELEMETRY_INGESTION` vaut `true`, si bien que ce serveur n'ingère aucune télémétrie ; ou la clé d'ingestion du projet a été supprimée, désactivée ou a expiré, et désactiver puis réactiver l'interrupteur en crée une nouvelle. Une sonde globale commence à envoyer à son prochain signalement auprès de OneUptime, dans la minute.
:::

:::details Le port des métriques ne répond pas
OneUptime journalise à son démarrage une ligne qui en donne la raison : le paramètre n'est pas un port, un autre processus occupe le port, ou la télémétrie propre du service est désactivée. Sur Docker Compose, le port n'est pas publié : collectez-le depuis le réseau Docker de OneUptime, et celui d'une sonde sur le `127.0.0.1` de son serveur.
:::

:::details Aucun ServiceMonitor ni aucune PrometheusRule n'a été créé
Le cluster n'a pas les CRD du Prometheus Operator, et les notes qu'a affichées `helm install` l'indiquent. Installez le Prometheus Operator, qu'installe kube-prometheus-stack, puis relancez `helm upgrade`.
:::

:::details Prometheus ne collecte pas le ServiceMonitor
Votre Prometheus choisit les ServiceMonitors et les règles d'après leurs étiquettes. Mettez son étiquette dans `metrics.serviceMonitor.labels` et `metrics.prometheusRule.labels`, comme `release: kube-prometheus-stack`.
:::

:::details Un compte ne fait que croître dans un projet OneUptime
Les métriques arrivent sous forme de totaux cumulés. Réglez la temporalité des métriques sur `delta`, comme dans [Un projet OneUptime](#un-projet-oneuptime).
:::

## Étapes suivantes

:::cards
- [Métriques de distribution des notifications](/docs/self-hosted/notification-delivery-metrics): Ce que comptent les métriques de notification, et les SLO à fixer dessus.
- [PromQL](/docs/telemetry/promql): Tracer et interroger n'importe laquelle de ces métriques dans un projet.
- [Surveillance des métriques](/docs/monitor/metrics-monitor): Alerter sur n'importe laquelle d'entre elles.
- [Architecture](/docs/self-hosted/architecture): Les services dont elles proviennent.
:::
