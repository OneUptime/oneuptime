# Monitorizar OneUptime

OneUptime registra cómo le va mientras funciona: las solicitudes que responde, los trabajos que encola y ejecuta, sus bases de datos, su bucle de eventos, la telemetría que recibe y las notificaciones que envía, con trazas y registros del mismo trabajo. Envía esos datos a un proyecto de OneUptime, a un OpenTelemetry Collector, a Datadog o a Prometheus y Grafana, y verás una cola lenta o un trabajo que falla antes que las personas que dependen de OneUptime.

:::cards
- [Enviar la telemetría a este OneUptime](#enviar-la-telemetría-a-este-oneuptime): Un interruptor en el Admin Dashboard, con un proyecto, un panel y alertas.
- [Activar el envío](#activar-el-envío): Los ajustes del exportador y el interruptor de cada servicio de Docker Compose.
- [Adónde enviar la telemetría](#adónde-enviar-la-telemetría): Un proyecto de OneUptime, un colector, Datadog, Prometheus.
- [Alertas para empezar](#alertas-para-empezar): Siete alertas, cada una con su consulta.
- [Las métricas](#las-métricas): Todas las métricas, con su unidad y sus atributos.
:::

## Cómo funciona

```mermaid title="Dos vías de salida"
flowchart TB
    oneuptime["Servicios de OneUptime:<br/>app, worker, sondas, runner"]
    otlp["OTLP sobre HTTP:<br/>trazas, métricas, registros"]
    scrape["/metrics en un puerto<br/>de cada servicio"]
    backend["Un proyecto de OneUptime,<br/>un colector, Datadog,<br/>Prometheus"]
    prometheus["Prometheus,<br/>y después Grafana"]
    oneuptime -->|"envía"| otlp
    otlp --> backend
    oneuptime -->|"sirve"| scrape
    prometheus -->|"recoge"| scrape
```

OneUptime envía sus trazas, métricas y registros por OTLP al endpoint que configures, y también puede servir las mismas métricas en el formato de Prometheus para que un Prometheus las recoja. Usa una vía, la otra o las dos: leen las mismas métricas.

## Antes de empezar

- **Envía la telemetría a otro OneUptime siempre que puedas.** OneUptime Cloud, o una segunda instalación, te sigue avisando mientras esta va lenta o está caída. Una instalación que se vigila a sí misma, como la que prepara [Enviar la telemetría a este OneUptime](#enviar-la-telemetría-a-este-oneuptime), no avisa a nadie cuando se detiene, y mientras está sobrecargada, su propia telemetría aumenta la carga.
- **Deja el nivel de registro en INFO cuando se envía a sí mismo.** En DEBUG, OneUptime escribe registros mientras recibe telemetría, así que los registros que se envía a sí mismo generan más registros, y estos, más aún. El interruptor del Admin Dashboard mantiene en INFO o superior los registros que envía. Con un endpoint propio que sea este mismo OneUptime, deja `LOG_LEVEL` en `config.env`, o `logLevel` en el chart de Helm, en `INFO` o superior.
- **Vigílalo también desde fuera.** Su propia telemetría se detiene cuando él se detiene. Haz que envíe un latido a OneUptime Cloud, con `SELF_HEARTBEAT_URL` en Docker Compose o `selfMonitoring.heartbeatUrl` en el chart de Helm, y te enterarás cuando se detenga. Las guías de [Docker Compose](/docs/installation/docker-compose) y de [Kubernetes y Helm](/docs/installation/kubernetes) explican cómo, en su apartado sobre vigilar OneUptime desde fuera.

## Enviar la telemetría a este OneUptime

En un OneUptime autoalojado, un solo interruptor envía su telemetría a un proyecto propio, sin cambiar `config.env` ni los valores de Helm, y sin reiniciar. Un administrador maestro abre **Admin Dashboard → Ajustes → Servidor → Monitorizar este OneUptime**, que también abre la línea **Monitorizar OneUptime** al pie de **Estado de OneUptime**, y activa **Enviar la telemetría propia de OneUptime**. Crea lo siguiente, o vuelve a encontrar lo que creó antes:

- Un proyecto, **OneUptime (this instance)**, propiedad del administrador maestro que lo activó.
- En él, una [clave de ingesta](/docs/telemetry/ingestion-keys) de tipo Servidor, con la que envían los servicios de OneUptime.
- Un panel, **OneUptime**: las solicitudes y las respuestas 5xx por ruta, los trabajos que esperan en cada cola, las conexiones de la base de datos, lo que la ingesta aceptó y rechazó, el bucle de eventos y la memoria de cada servicio, y las notificaciones enviadas y fallidas.
- Un [monitor de métricas](/docs/monitor/metrics-monitor) para cada una de las [alertas de más abajo](#alertas-para-empezar), salvo `OneUptimeMetricsDown`, que lee una serie que solo registra Prometheus. Cada uno abre una alerta.

En menos de un minuto, cada proceso del servidor de OneUptime empieza a enviar allí sus métricas, trazas y registros, como el servicio `api`, y cada sonda global también lo hace en su siguiente contacto con OneUptime, como `probe`. La página lista cada servicio a medida que llega, con la última vez que se supo de él. Las sondas de un proyecto, el runner y el ingress no envían nada allí.

Mientras está activado:

- **Los interruptores propios de los servicios ceden.** Un `DISABLE_TELEMETRY_FOR_APP` o un `DISABLE_TELEMETRY_FOR_PROBE` en `true`, o un `disableTelemetryCollection` en `true` en el chart de Helm, ya no mantiene desactivada la telemetría del servidor ni la de las sondas globales.
- **Un endpoint propio tiene prioridad.** Un servicio cuyo entorno indica uno, con `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` o `openTelemetryExporter.endpoint`, sigue enviando allí como antes, y no a este proyecto. La página lo indica.
- **No se alimenta de sí mismo.** Los registros que envía se quedan en INFO, diga lo que diga `LOG_LEVEL`. Las solicitudes que traen su propia telemetría no se trazan ni se registran en DEBUG, y todo lo que envía lleva el atributo de recurso `oneuptime.self`, con el valor `true`.

Desactiva el interruptor y todos los servicios dejan de enviar en menos de un minuto. El proyecto, su panel, sus monitores y sus datos se conservan, y al volver a activarlo se envía al mismo proyecto. Un panel o un monitor que hayas eliminado no se vuelve a crear. Un proyecto eliminado se vuelve a crear, con todo lo suyo, y una clave eliminada, desactivada o caducada se sustituye.

El proyecto está en el mismo OneUptime que vigila, así que se queda en silencio cuando OneUptime se detiene. Mantén también un latido hacia otro OneUptime, como dice [Antes de empezar](#antes-de-empezar): la página muestra si ese latido recibe respuesta. OneUptime Cloud no tiene este interruptor, porque lo vigila su propio equipo.

## Activar el envío

Apunta OneUptime a un endpoint que acepte OTLP sobre HTTP:

:::tabs
@tab Kubernetes
```yaml
openTelemetryExporter:
  endpoint: https://oneuptime.example.com/otlp
  headers: x-oneuptime-token=YOUR_INGESTION_KEY
```
Todos los pods que ejecutan el código de OneUptime envían su telemetría: `app`, `worker`, las sondas, `nginx`, el runner global y el resto. Una carga de trabajo cuyo `disableTelemetryCollection` es `true` no envía nada; todas están en `false` de forma predeterminada.
@tab Docker Compose
```bash
OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT=https://oneuptime.example.com/otlp
OPENTELEMETRY_EXPORTER_OTLP_HEADERS=x-oneuptime-token=YOUR_INGESTION_KEY
DISABLE_TELEMETRY_FOR_APP=false
DISABLE_TELEMETRY_FOR_PROBE=false
DISABLE_TELEMETRY_FOR_RUNNER=false
DISABLE_TELEMETRY_FOR_INGRESS=false
```
Defínelas en `config.env` y después ejecuta `npm start`. Cada servicio tiene su propio interruptor, y todos están en `true` en `config.example.env`, así que un servicio no envía nada hasta que su interruptor está en `false`.
:::

| Interruptor | Los servicios de Docker Compose que cubre |
| --- | --- |
| `DISABLE_TELEMETRY_FOR_APP` | `app`, y los `worker`, `critical-worker` y `telemetry-writer` que añade `docker-compose.scale.yml` |
| `DISABLE_TELEMETRY_FOR_PROBE` | `probe-1` y `probe-2` |
| `DISABLE_TELEMETRY_FOR_RUNNER` | `global-runner`, que ejecuta runbooks y correcciones de código |
| `DISABLE_TELEMETRY_FOR_INGRESS` | `ingress`, el nginx que está delante de OneUptime |

OneUptime añade por sí mismo `/v1/traces`, `/v1/metrics` y `/v1/logs` al endpoint. Sin una cabecera no envía nada: escribe cada una como `name=value` y separa varias con `;`. Para un colector que no pide ninguna cabecera, como un OpenTelemetry Collector, el Datadog Agent o Prometheus, define las cabeceras como `none`. Al arrancar, OneUptime registra una advertencia cuando no envía nada, y dice por qué.

### Los ajustes

| Docker Compose (`config.env`) | Chart de Helm | Qué hace |
| --- | --- | --- |
| `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | `openTelemetryExporter.endpoint` | Adónde enviar las trazas, las métricas y los registros, por OTLP y HTTP |
| `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` | `openTelemetryExporter.headers` | Las cabeceras con las que enviarlos, o `none` |
| — | `openTelemetryExporter.existingSecret.name` | Un Secret tuyo que guarda las cabeceras, para que no las contenga ninguna especificación de pod |
| `OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY` | `openTelemetryExporter.metricsTemporality` | `delta` para un proyecto de OneUptime; vacío, totales acumulados, para Prometheus y la mayoría de los demás backends |
| `OPENTELEMETRY_TRACES_SAMPLE_RATIO` | `openTelemetryExporter.tracesSampleRatio` | La proporción de solicitudes, trabajos y ejecuciones programadas cuyas trazas se envían, de `0` a `1` |
| `OPENTELEMETRY_PROMETHEUS_PORT` | `metrics.prometheus.port` | El puerto del endpoint de Prometheus: consulta [Prometheus y Grafana](#prometheus-y-grafana) |

## Adónde enviar la telemetría

### Un proyecto de OneUptime

Envíala a un proyecto de OneUptime Cloud, con `https://oneuptime.com/otlp` como endpoint, o de una segunda instalación propia. Crea una [clave de ingesta](/docs/telemetry/ingestion-keys) de tipo Servidor en ese proyecto y envíala como `x-oneuptime-token=YOUR_INGESTION_KEY`. Para un proyecto de este mismo OneUptime, el interruptor del Admin Dashboard crea por ti el proyecto y su clave: consulta [Enviar la telemetría a este OneUptime](#enviar-la-telemetría-a-este-oneuptime).

Define la temporalidad de las métricas como `delta`: los gráficos del proyecto suman los puntos de cada intervalo, así que solo leen con exactitud los recuentos y los percentiles de un rango de tiempo a partir de deltas. Los servicios aparecen en **Telemetría**, cada uno con su propio nombre. Representa cualquier métrica en el [Explorador de métricas](/docs/telemetry/metrics-explorer), o consúltala con [PromQL](/docs/telemetry/promql), donde los nombres de las [alertas de más abajo](#alertas-para-empezar) funcionan tal cual. Para recibir avisos, crea un [monitor de métricas](/docs/monitor/metrics-monitor) que vigile una expresión de PromQL.

### Un OpenTelemetry Collector

Un colector acepta OTLP sobre HTTP en el puerto 4318 y lo reenvía a cualquier backend al que lleguen sus exportadores:

```yaml title="otel-collector.yaml"
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
```

Apunta el endpoint de OneUptime al colector, por ejemplo `http://otel-collector:4318`, y define sus cabeceras como `none`.

### Datadog

El Datadog Agent acepta OTLP cuando su receptor está activado. Inicia el Agent con `DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318`, y con `DD_LOGS_ENABLED=true` y `DD_OTLP_CONFIG_LOGS_ENABLED=true` para los registros. Después apunta el endpoint de OneUptime al Agent, por ejemplo `http://datadog-agent:4318`, y define sus cabeceras como `none`.

### Prometheus y Grafana

Prometheus lee las métricas de OneUptime de una de estas dos formas:

- **Prometheus las recoge (scrape).** Cada servicio de OneUptime sirve sus métricas en el formato de Prometheus en `/metrics`, en el puerto que indica `OPENTELEMETRY_PROMETHEUS_PORT` (`metrics.prometheus` en el chart de Helm). El chart puede añadir un ServiceMonitor, las alertas de más abajo y un panel de Grafana. Esto no necesita ningún endpoint OTLP.
- **OneUptime se las envía.** Inicia Prometheus 3 con `--web.enable-otlp-receiver` y define el endpoint de OneUptime como `http://prometheus:9090/api/v1/otlp`, sus cabeceras como `none` y la temporalidad de las métricas vacía. Prometheus añade entonces la unidad de cada métrica a su nombre, `http_server_request_duration_milliseconds_bucket` para `http.server.request.duration`, y un indicador en `1` termina en `_ratio`. Su etiqueta `job` es el nombre del servicio. Las alertas y el panel de más abajo leen los nombres recogidos por scrape: añade la unidad a cada nombre para leerlos de esta forma.

Los nombres recogidos por scrape son los nombres de las métricas con `_` en lugar de cada `.`. Un contador termina en `_total`, un histograma es `_bucket`, `_sum` y `_count`, y la unidad no está en el nombre: `worker.job.count` es `worker_job_count_total`, y `http.server.request.duration` es `http_server_request_duration_bucket`. Los atributos de cada métrica son sus etiquetas, también con `_` en lugar de `.`. `target_info` contiene los atributos propios del servicio, como `service_name`. Los contadores y los histogramas son totales acumulados, diga lo que diga la temporalidad de las métricas. Cada métrica conserva como máximo 5000 series en cada servicio, igual que la exportación OTLP.

El puerto nunca es público. El chart de Helm lo sirve a través de un Service ClusterIP propio de cada carga de trabajo, `<release>-<workload>-metrics`, que ningún ingress, ruta de Gateway ni LoadBalancer expone. Docker Compose no publica ningún puerto para él.

#### En Kubernetes

Con kube-prometheus-stack, cuyos Prometheus y Grafana encuentran lo que lleva como etiqueta el nombre de su release:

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

- `serviceMonitor` añade un ServiceMonitor, `<release>-metrics`, que recoge por scrape los pods `app`, `worker`, `critical-worker`, `telemetry-writer`, `ingest` y los de las sondas, cada carga de trabajo que está activada y envía telemetría. También activa el puerto de métricas.
- `prometheusRule` añade las [alertas de más abajo](#alertas-para-empezar) como un PrometheusRule, `<release>-metrics`.
- `grafanaDashboard` añade un ConfigMap, `<release>-grafana-dashboard`, con la etiqueta `grafana_dashboard: "1"`, que carga el sidecar de Grafana. `metrics.grafanaDashboard.namespace` lo coloca en el namespace de Grafana en lugar del de la release.

Todos están desactivados de forma predeterminada. El ServiceMonitor y el PrometheusRule solo se crean donde el clúster tiene los CRD del Prometheus Operator; en otros casos, `helm install` se completa igualmente, y sus notas dicen qué se dejó fuera. Si usas en su lugar tu propia configuración de scrape, define solo `metrics.prometheus.enabled: true` y recoge por scrape el puerto `metrics` de los Services `<release>-<workload>-metrics`.

#### En Docker Compose

Elige el puerto y después activa la telemetría de la app, en `config.env`:

```bash
OPENTELEMETRY_PROMETHEUS_PORT=9464
DISABLE_TELEMETRY_FOR_APP=false
```

Ejecuta `npm start`. El puerto no se publica: ejecuta Prometheus en la red de Docker de OneUptime y recoge por scrape el servicio por su nombre. Los `worker`, `critical-worker` y `telemetry-writer` de `docker-compose.scale.yml` sirven las suyas en el mismo puerto.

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

Las sondas comparten la propia red del servidor, así que cada una sirve sus métricas solo en `127.0.0.1`, en un puerto propio: define `GLOBAL_PROBE_1_PROMETHEUS_PORT`, y `GLOBAL_PROBE_2_PROMETHEUS_PORT` para una segunda sonda, y define `DISABLE_TELEMETRY_FOR_PROBE=false` para activar su telemetría. Un Prometheus en el mismo servidor recoge por scrape `127.0.0.1` en esos puertos.

#### El panel de Grafana

El panel del chart, `HelmChart/Public/oneuptime/files/grafana-dashboard.json` en el repositorio de OneUptime, se importa en cualquier Grafana: abre **Dashboards**, haz clic en **New** y luego en **Import**, y pégalo. Pide la fuente de datos de Prometheus que recoge por scrape las métricas de OneUptime, y tiene una fila para las solicitudes, los trabajos y las colas, los procesos, la base de datos, la ingesta de telemetría y las notificaciones. Sus paneles parten de estas consultas:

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

## Alertas para empezar

Siete alertas que quieren la mayoría de las instalaciones, con los umbrales que usa el PrometheusRule del chart de Helm. Cada consulta lee los nombres recogidos por scrape. El chart pone `namespace="oneuptime", job=~"oneuptime-.+-metrics"` en cada selector, para una release llamada `oneuptime` en el namespace `oneuptime`, de modo que solo lean los pods de esa release. Con un Prometheus propio, pon en su lugar el selector de tus trabajos de scrape de OneUptime, por ejemplo `job=~"oneuptime-.+"`.

En un proyecto de OneUptime, crea un [monitor de métricas](/docs/monitor/metrics-monitor) que vigile la expresión, sin el selector y con su comparación trasladada a **Cuándo alertar**.

### OneUptimeCriticalJobFailing

Un trabajo de la cola `WorkerCritical` falló o agotó su tiempo de espera 3 veces o más en 15 minutos. Esa cola ejecuta los avisos de guardia, los escalados y las comprobaciones de latidos, de estado en línea y de SLA, así que puede que no salgan avisos ni incidentes. Se dispara tras 5 minutos, como crítica.

```text title="PromQL"
sum by (namespace, messaging_operation_name) (
  increase(worker_job_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", messaging_destination_name="WorkerCritical", outcome=~"failure|timeout"}[15m])
) >= 3
```

Los errores del trabajo están en los registros del worker, con el nombre del trabajo, o en los registros de los workers críticos, donde estos atienden la cola.

### OneUptimeCronFailing

Un trabajo programado falló 3 veces o más en 15 minutos. En una sonda, estos trabajos obtienen los monitores que comprueba e informan de que sigue activa. Se dispara tras 5 minutos.

```text title="PromQL"
sum by (namespace, job, cron_job) (
  increase(oneuptime_cron_run_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", outcome="error"}[15m])
) >= 3
```

Los errores del trabajo están en los registros del servicio que lo ejecuta.

### OneUptimeQueueBacklogGrowing

Más de 1000 trabajos esperan en una cola, y son más que hace 30 minutos: los workers los atienden más despacio de lo que llegan. Se dispara tras 15 minutos.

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

Añade workers, o busca el trabajo lento en las trazas del worker: `worker.job.duration` y `worker.job.wait.duration` muestran en qué cola está.

### OneUptimeEventLoopLagHigh

El bucle de eventos de un proceso acumuló más de 500 ms de retraso (p99) durante 10 minutos: cada solicitud, trabajo y temporizador de ese proceso espera lo mismo. Lo provoca un límite de CPU que frena el pod, o una tarea larga que nunca cede el control.

```text title="PromQL"
max by (namespace, job, pod) (
  process_runtime_nodejs_eventloop_lag{namespace="oneuptime", job=~"oneuptime-.+-metrics", quantile="p99"}
) > 500
```

Cada lectura del retraso cubre el tiempo transcurrido desde la anterior. Con la exportación OTLP y el endpoint de Prometheus activados a la vez, se turnan, así que cada uno ve una parte del tiempo, y un pico corto puede aparecer solo en uno de ellos.

### OneUptimeDatabaseConnectionsWaiting

Las consultas de un proceso esperaron una conexión de PostgreSQL durante 10 minutos: su pool está lleno.

```text title="PromQL"
max by (namespace, job, pod, db_pool_role) (
  db_client_connection_count{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="pending"}
) > 0
```

Busca consultas lentas en `db.client.operation.duration` y en las trazas, o da más conexiones al pool, dentro de lo que permita PostgreSQL.

### OneUptimeServerErrors

Más del 5 % de las solicitudes que un servicio respondió en 5 minutos fueron errores 5xx, mientras respondía más de una solicitud cada 10 segundos, durante 10 minutos.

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

Las causas de los errores están en los registros y las trazas del servicio. `http.route` indica qué ruta los devuelve.

### OneUptimeMetricsDown

Prometheus no pudo recoger por scrape un pod de OneUptime durante 5 minutos: está caído, reiniciándose o no sirve sus métricas, y mientras tanto las demás alertas no pueden verlo.

```text title="PromQL"
up{namespace="oneuptime", job=~"oneuptime-.+-metrics"} == 0
```

Lee `up`, que Prometheus registra en cada scrape, así que un proyecto de OneUptime no tiene esa serie. Allí, haz que un monitor alerte cuando las métricas dejen de llegar, y vigila OneUptime desde fuera con un latido.

## Las métricas

Todas las métricas que OneUptime registra sobre sí mismo, según lo que miden. Los nombres son los de OpenTelemetry; recogidos por scrape, un `.` es un `_`, como en [Prometheus y Grafana](#prometheus-y-grafana). Un contador solo crece: lee su tasa. Un histograma cuenta valores en buckets: lee sus percentiles. Un indicador, y un contador que sube y baja, es un valor tal como está ahora; en el formato de Prometheus, un contador que sube y baja es un indicador.

Cada atributo toma uno de unos pocos valores, como el nombre de una cola o el patrón de una ruta, nunca una persona ni un registro. Las excepciones son `oneuptime.telemetry.ingest.dropped.count`, que nombra el proyecto y el filtro de descarte, y las métricas de notificaciones, que nombran un canal personalizado. Todas las métricas llevan además los atributos propios del servicio: `service.name` y, en Kubernetes, su pod, su namespace y su nodo.

Una métrica aparece en cuanto OneUptime la registra por primera vez: la de una sonda, solo en las sondas, y la de un trabajo, cuando se ejecuta un trabajo.

This release records the tables of HTTP requests; background jobs and queues; scheduled jobs; Valkey, caches and locks; health checks, logs and faults; telemetry ingestion; probes; notifications and on-call; live updates; workflows, runbooks, the runner and AI; and sign-ins, limits, billing and integrations, but for what the note above each leaves out. It does not record the other tables yet, so their metrics, and the panels and alerts that read them, stay empty: databases. The Node.js processes table is the Node.js server's: a Rust server has no event loop or JavaScript heap to measure, so `OneUptimeEventLoopLagHigh` never fires.

### Solicitudes HTTP

Cada solicitud que responde un servidor de OneUptime, y cada solicitud que hace a otro servidor. `http.route` es el patrón de la ruta, como `/api/monitor/:id`, o `unmatched` para una solicitud que ninguna ruta atendió: nunca la dirección en sí. This release records the requests a server answers, and not yet those it makes to other servers: `http.client.request.count` and `http.client.request.duration`.

| Métrica | Tipo | Unidad | Atributos | Qué mide |
| --- | --- | --- | --- | --- |
| `http.server.request.count` | Contador | `1` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Solicitudes respondidas |
| `http.server.request.duration` | Histograma | `ms` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Cuánto se tardó en responder cada solicitud |
| `http.server.active_requests` | Contador que sube y baja | `1` | `http.request.method` | Solicitudes que se están respondiendo ahora |
| `http.server.request.body.size` | Histograma | `By` | `http.request.method`, `http.route` | El tamaño del cuerpo de cada solicitud |
| `http.server.response.body.size` | Histograma | `By` | `http.request.method`, `http.route`, `status_class` | El tamaño del cuerpo de cada respuesta |
| `http.client.request.count` | Contador | `1` | `http.request.method`, `http.response.status_code`, `http.response.status_class`, `http.client.target`, `http.client.library` | Solicitudes que OneUptime hizo a otros servidores: `http.client.target` es `internal` para sus propios servicios y `external` para el resto |
| `http.client.request.duration` | Histograma | `ms` | `http.request.method`, `http.response.status_class`, `http.client.target`, `http.client.library` | Cuánto tardó cada una de esas solicitudes |

### Trabajos en segundo plano y colas

Los trabajos que OneUptime encola en PostgreSQL y ejecuta en segundo plano: la ingesta de telemetría, las notificaciones, los avisos de guardia, los resultados de los monitores y el resto. `messaging.destination.name` es la cola, y `messaging.operation.name`, el trabajo.

| Métrica | Tipo | Unidad | Atributos | Qué mide |
| --- | --- | --- | --- | --- |
| `worker.job.count` | Contador | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Trabajos ejecutados, por `outcome`: `success`, `failure`, `timeout`, o `delayed` para un trabajo devuelto a su cola para ejecutarse más tarde |
| `worker.job.duration` | Histograma | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Cuánto duró cada trabajo |
| `worker.job.active` | Contador que sube y baja | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Trabajos en ejecución ahora |
| `worker.job.wait.duration` | Histograma | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Cuánto esperó cada trabajo en su cola antes de que un worker lo empezara |
| `worker.job.retry.count` | Contador | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Trabajos que se volvieron a empezar tras un intento fallido |
| `worker.job.stalled.count` | Contador | `1` | `messaging.system`, `messaging.destination.name` | Trabajos cuyo worker dejó de renovar su bloqueo antes de que terminaran |
| `worker.error.count` | Contador | `1` | `messaging.system`, `messaging.destination.name` | Errores del propio worker de una cola, como una conexión perdida con PostgreSQL |
| `queue.enqueue.count` | Contador | `1` | `messaging.system`, `messaging.destination.name`, `outcome` | Trabajos añadidos a una cola, por `outcome`: `enqueued`, `deduplicated`, o `error` para uno que no se pudo añadir, como uno rechazado mientras el Valkey de las colas no está disponible |
| `queue.size` | Indicador | `1` | `messaging.system`, `messaging.destination.name`, `state` | Trabajos en cada cola ahora, por `state`: `waiting`, `active`, `delayed`, `failed` y el resto |

### Trabajos programados

Los trabajos que OneUptime ejecuta según una programación, como la obtención de sus monitores por parte de las sondas o la limpieza de datos antiguos. `cron.job` es el nombre del trabajo.

| Métrica | Tipo | Unidad | Atributos | Qué mide |
| --- | --- | --- | --- | --- |
| `oneuptime.cron.run.count` | Contador | `1` | `cron.job`, `cron.runner`, `outcome` | Ejecuciones, por `outcome`: `success`, `error` o `skipped` |
| `oneuptime.cron.run.duration` | Histograma | `ms` | `cron.job`, `cron.runner`, `outcome` | Cuánto tardó cada ejecución |
| `oneuptime.cron.skipped.count` | Contador | `1` | `cron.job`, `reason` | Ejecuciones omitidas, como cuando la ejecución anterior aún tenía el bloqueo del trabajo |

### Bases de datos

Los PostgreSQL, ClickHouse y Valkey propios de OneUptime. `db.system.name` nombra la base de datos, y `db.pool.role`, el pool de PostgreSQL: `primary` o `replica`.

| Métrica | Tipo | Unidad | Atributos | Qué mide |
| --- | --- | --- | --- | --- |
| `db.client.operation.count` | Contador | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Consultas y comandos ejecutados |
| `db.client.operation.duration` | Histograma | `ms` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Cuánto tardó cada uno |
| `db.client.error.count` | Contador | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `error.type` | Consultas y operaciones del pool que fallaron, por `error.type` |
| `db.client.slow_query.count` | Contador | `1` | `db.system.name`, `cause` | Consultas más lentas que el umbral de consulta lenta, por `cause`: `database`, la base de datos, o `event_loop`, el propio bucle de eventos del proceso |
| `db.client.lock_contention.count` | Contador | `1` | `db.system.name`, `db.response.status_code` | Tiempos de espera de bloqueo (55P03) e interbloqueos (40P01) de PostgreSQL |
| `db.client.timeout.count` | Contador | `1` | `db.system.name`, `reason` | Consultas, y esperas de una conexión, que agotaron su tiempo de espera |
| `db.client.connection.count` | Indicador | `1` | `db.system.name`, `db.pool.role`, `state` | Conexiones de PostgreSQL de cada pool, por `state`: `used`, `idle`, o `pending` para una consulta que espera una |
| `oneuptime.db.read_replica.read.count` | Contador | `1` | `db.system.name`, `outcome` | Lecturas que sirvió la réplica de lectura, o que se quedaron en la primaria, por `outcome` |
| `oneuptime.db.queue_job_connections.running` | Indicador | `1` | — | Conexiones de PostgreSQL que ocupan ahora los trabajos en segundo plano, dentro de su parte del pool |
| `oneuptime.db.queue_job_connections.waiting` | Indicador | `1` | — | Trabajos en segundo plano que esperan ahora una conexión de PostgreSQL de su parte |

### Valkey, cachés y bloqueos

This release records the reconnections to Valkey and whether it is connected, the lookups of the cache every server shares, and the locks and permits, and not yet the in-memory caches' lookups and `oneuptime.cache.eviction.count`. `oneuptime.cache.rule_set.generation.count` stays empty: a Rust server keeps no project's rules between the incidents and alerts it creates, reading them each time, so no generation of them starts.

| Métrica | Tipo | Unidad | Atributos | Qué mide |
| --- | --- | --- | --- | --- |
| `oneuptime.redis.reconnect.count` | Contador | `1` | `redis.client` | Reconexiones a Valkey, por `redis.client`: `primary`, `bullmq` para las colas, `bullmq-fail-fast` para los trabajos añadidos fuera de un trabajo de cola, que se rechazan mientras el Valkey de colas no está, o `job-data` para los datos que leen los trabajos en cola desde un Valkey de colas aparte |
| `oneuptime.redis.connected` | Indicador | `1` | `redis.client` | `1` mientras el cliente está conectado a Valkey, `0` mientras no lo está |
| `oneuptime.cache.request.count` | Contador | `1` | `cache.tier`, `outcome` | Búsquedas en caché, por `cache.tier` y `outcome`: `hit`, `miss` o `error` |
| `oneuptime.cache.eviction.count` | Contador | `1` | `cache.tier`, `reason` | Entradas que una caché en memoria descartó o rechazó, por `reason` |
| `oneuptime.cache.rule_set.generation.count` | Contador | `1` | `scope`, `cause` | Veces que cambiaron las reglas guardadas de los proyectos, de modo que todos los procesos volvieron a leerlas |
| `oneuptime.semaphore.acquire.count` | Contador | `1` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Intentos de obtener un bloqueo o un permiso compartido a través de Valkey, por `outcome` |
| `oneuptime.semaphore.acquire.duration` | Histograma | `ms` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Cuánto tardó cada intento |
| `oneuptime.semaphore.lock_lost.count` | Contador | `1` | `semaphore.kind`, `semaphore.namespace` | Bloqueos y permisos perdidos antes de liberarse |

### Procesos de Node.js

Todos los procesos de OneUptime registran estas métricas. En el formato de Prometheus, `process.runtime.nodejs.eventloop.lag` tiene una etiqueta `quantile` en lugar de un atributo propio: `mean`, `p99` o `max`.

| Métrica | Tipo | Unidad | Atributos | Qué mide |
| --- | --- | --- | --- | --- |
| `process.runtime.nodejs.eventloop.lag` | Indicador | `ms` | `quantile` | Con cuánto retraso ejecutó el bucle de eventos lo que tocaba, desde la última lectura: el primer número que mirar cuando OneUptime va lento |
| `process.runtime.nodejs.eventloop.utilization` | Indicador | `1` | — | La proporción del tiempo que el bucle de eventos estuvo ocupado desde la última lectura, de 0 a 1 |
| `process.runtime.nodejs.cpu.utilization` | Indicador | `1` | — | La proporción de un núcleo de CPU que usó el proceso desde la última lectura; más de 1 con varios núcleos |
| `process.runtime.nodejs.memory.heap.used` | Indicador | `By` | — | Heap de JavaScript en uso |
| `process.runtime.nodejs.memory.heap.total` | Indicador | `By` | — | Heap de JavaScript asignado |
| `process.runtime.nodejs.memory.heap.limit` | Indicador | `By` | — | El máximo de heap que puede usar el proceso |
| `process.runtime.nodejs.memory.heap.utilization` | Indicador | `1` | — | Heap en uso, como proporción de ese límite, de 0 a 1 |
| `process.runtime.nodejs.memory.rss` | Indicador | `By` | — | Toda la memoria que ocupa el proceso |
| `process.runtime.nodejs.memory.external` | Indicador | `By` | — | Memoria de objetos fuera del heap que retienen los objetos de JavaScript |
| `process.runtime.nodejs.memory.array_buffers` | Indicador | `By` | — | Memoria de los búferes, incluidos los del propio Node.js |
| `process.runtime.nodejs.gc.duration` | Histograma | `ms` | `gc.type` | Cuánto pausó el proceso cada recolección de basura, por `gc.type` |
| `process.runtime.nodejs.active_resources` | Indicador | `1` | — | Handles y solicitudes que mantienen el proceso en marcha: sockets, temporizadores, archivos |
| `process.runtime.nodejs.uptime` | Indicador | `s` | — | Cuánto tiempo lleva en marcha el proceso |

### Comprobaciones de estado, registros y fallos

This release records the answers to the status checks and the lines OneUptime logs, and not yet the errors it met: `oneuptime.fault.count`. It sends no log lines over OTLP yet, so it records none of `otel.sdk.processor.log.processed`, `otel.sdk.processor.log.queue.size` and `otel.sdk.processor.log.queue.capacity`.

| Métrica | Tipo | Unidad | Atributos | Qué mide |
| --- | --- | --- | --- | --- |
| `status.check.success` | Contador | `1` | — | Respuestas a `/status` |
| `status.ready.success` | Contador | `1` | — | Respuestas a `/status/ready` que indicaron que está listo |
| `status.ready.failed` | Contador | `1` | — | Respuestas a `/status/ready` que indicaron que no está listo |
| `status.live.success` | Contador | `1` | — | Respuestas a `/status/live` que indicaron que está activo |
| `status.live.failed` | Contador | `1` | — | Respuestas a `/status/live` que indicaron que no está activo |
| `status.dependency.check.count` | Contador | `1` | `dependency`, `outcome` | Respuestas a `/status/database`, `/status/analytics-database` y `/status/global-cache`, por `dependency` y `outcome` |
| `oneuptime.log.count` | Contador | `1` | `severity` | Líneas que OneUptime registró, por `severity` |
| `oneuptime.fault.count` | Contador | `1` | `error.class`, `error.type` | Errores que encontró OneUptime, por `error.class` y `error.type`, incluidos los que quedan fuera de su lista de Problemas |
| `otel.sdk.processor.log.processed` | Contador | `1` | `error.type` | Líneas de registro enviadas por OTLP; `error.type` indica `queue_full` o `export_failed` para las que se perdieron |
| `otel.sdk.processor.log.queue.size` | Indicador | `1` | — | Líneas de registro que esperan para enviarse |
| `otel.sdk.processor.log.queue.capacity` | Indicador | `1` | — | El máximo de líneas que admite esa cola antes de descartar las nuevas |

### Ingesta de telemetría

Los registros, las métricas, las trazas y el resto que OneUptime recibe para sus proyectos. `telemetry.signal` es el tipo, como `logs` o `traces`, y `telemetry.surface`, cómo llegó: OTLP, un endpoint compatible, una subida. This release records the requests each route and protocol takes in, the MQTT clients connected, the records kept and dropped, the rows written to ClickHouse, the batches the write-ahead log hands on and what it holds, and the telemetry writer's work; decoded sizes are those of OTLP's own payloads, over HTTP and gRPC. Of the requests and batches refused, it counts those refused for their key, a budget or the telemetry queue, those over OTLP's size, the publishes MQTT drops, those answered while ingestion is switched off and the batches ClickHouse refuses once they were taken in. The rows waiting to be written are those still in memory: once in the write-ahead log on disk, they are counted in the bytes waiting until ClickHouse has them. A Rust server decodes each payload while it answers its request and keeps none waiting in a queue, so it records none of `oneuptime.telemetry.body_store.operation.count`, `oneuptime.telemetry.body_store.operation.duration`, `oneuptime.telemetry.body_store.bytes`, `oneuptime.telemetry.decode_budget.wait.duration`, `oneuptime.telemetry.decode_budget.inflight_bytes` and `oneuptime.telemetry.decode_budget.waiting`. It refuses a write when its buffer is full rather than holding it, so it records no `oneuptime.telemetry.fanin.capacity_waiters`, and it keeps no address or user a scrub rule hid for Security Events, so it records neither `oneuptime.security.address_vault.write.count` nor `oneuptime.security.user_vault.write.count`.

| Métrica | Tipo | Unidad | Atributos | Qué mide |
| --- | --- | --- | --- | --- |
| `telemetry.ingest.request.count` | Contador | `1` | `telemetry.signal`, `telemetry.surface`, `outcome`, `drop.reason` | Solicitudes de ingesta, por `outcome`: `accepted`, `rejected` o `error` |
| `telemetry.ingest.request.duration` | Histograma | `ms` | `telemetry.signal`, `telemetry.surface`, `outcome` | Cuánto se tardó en responder cada solicitud |
| `telemetry.ingest.request.payload.size` | Histograma | `By` | `telemetry.signal`, `telemetry.surface` | El tamaño del cuerpo de cada solicitud tal como llegó, antes de descomprimirlo |
| `telemetry.ingest.bytes` | Contador | `By` | `telemetry.signal`, `telemetry.surface` | Bytes recibidos, antes de descomprimirlos |
| `telemetry.ingest.decoded.bytes` | Contador | `By` | `telemetry.signal` | Bytes leídos, una vez descomprimidos y decodificados |
| `telemetry.ingest.decoded.size` | Histograma | `By` | `telemetry.signal` | El tamaño de cada carga útil, una vez descomprimida y decodificada |
| `telemetry.ingest.records` | Contador | `1` | `telemetry.signal` | Registros recibidos: líneas de registro, spans, puntos de métricas y el resto |
| `telemetry.ingest.persisted.rows` | Contador | `1` | `db.collection.name` | Filas escritas en ClickHouse, por `db.collection.name`, la tabla |
| `telemetry.ingest.persisted.bytes` | Contador | `By` | `db.collection.name` | Bytes escritos en ClickHouse |
| `telemetry.ingest.rejected.count` | Contador | `1` | `telemetry.signal`, `telemetry.surface`, `reason` | Solicitudes y lotes rechazados, descartados por sobrecarga o perdidos antes de almacenarse, por `reason` |
| `oneuptime.telemetry.ingest.dropped.count` | Contador | `1` | `telemetry.signal`, `oneuptime.drop_filter.action`, `oneuptime.project.id`, `oneuptime.drop_filter.id` | Registros que descartaron los filtros de descarte de un proyecto, por proyecto y filtro: una serie por cada filtro que descarta |
| `oneuptime.telemetry.mqtt.active_connections` | Contador que sube y baja | `1` | — | Clientes MQTT conectados ahora |
| `oneuptime.telemetry.fanin.flush.count` | Contador | `1` | `db.collection.name`, `outcome` | Lotes escritos en ClickHouse, o entregados al telemetry writer, por `outcome` |
| `oneuptime.telemetry.fanin.flush.duration` | Histograma | `ms` | `db.collection.name`, `outcome` | Cuánto se tardó en escribir cada lote |
| `oneuptime.telemetry.fanin.batch.rows` | Histograma | `1` | `db.collection.name` | Filas de cada lote |
| `oneuptime.telemetry.fanin.batch.bytes` | Histograma | `By` | `db.collection.name` | El tamaño de cada lote |
| `oneuptime.telemetry.fanin.retry.count` | Contador | `1` | `db.collection.name`, `oneuptime.fanin.held` | Lotes que se volvieron a escribir tras un fallo pasajero |
| `oneuptime.telemetry.fanin.too_many_partitions.rows` | Contador | `1` | `db.collection.name` | Filas que ClickHouse rechazó por caer en demasiadas particiones, que se vuelven a escribir una a una |
| `oneuptime.telemetry.fanin.buffered_rows` | Indicador | `1` | `db.collection.name` | Filas que esperan ahora para escribirse |
| `oneuptime.telemetry.fanin.pending_bytes` | Indicador | `By` | — | Bytes que esperan ahora, o que se están escribiendo |
| `oneuptime.telemetry.fanin.active_inserts` | Indicador | `1` | — | Lotes que se están escribiendo ahora |
| `oneuptime.telemetry.fanin.capacity_waiters` | Indicador | `1` | — | Escrituras que esperan ahora espacio en el búfer |
| `oneuptime.telemetry.writer.request.count` | Contador | `1` | `db.collection.name`, `outcome` | Lotes que aceptó el telemetry writer, por `outcome` |
| `oneuptime.telemetry.writer.request.duration` | Histograma | `ms` | `db.collection.name`, `outcome` | Cuánto tardó con cada uno |
| `oneuptime.telemetry.writer.shed.count` | Contador | `1` | — | Lotes que el telemetry writer rechazó con un 429, por estar lleno |
| `oneuptime.telemetry.writer.forward.bytes` | Contador | `By` | `db.collection.name`, `encoding` | Bytes que los demás pods enviaron al telemetry writer, por `encoding`: `raw` o `gzip` |
| `oneuptime.telemetry.writer.forward.splits.count` | Contador | `1` | `db.collection.name` | Lotes demasiado grandes para el telemetry writer, divididos en dos |
| `oneuptime.telemetry.writer.inflight` | Indicador | `1` | — | Lotes que el telemetry writer está escribiendo ahora |
| `oneuptime.telemetry.writer.inflight_bytes` | Indicador | `By` | — | Bytes que está escribiendo ahora |
| `oneuptime.telemetry.body_store.operation.count` | Contador | `1` | `operation`, `outcome` | Cargas útiles almacenadas, leídas y eliminadas mientras esperan en una cola, por `operation` y `outcome` |
| `oneuptime.telemetry.body_store.operation.duration` | Histograma | `ms` | `operation` | Cuánto tardó cada una |
| `oneuptime.telemetry.body_store.bytes` | Contador | `By` | `operation` | Bytes almacenados y leídos, por `operation` |
| `oneuptime.telemetry.decode_budget.wait.duration` | Histograma | `ms` | — | Cuánto esperó un trabajo a tener memoria para decodificar su carga útil |
| `oneuptime.telemetry.decode_budget.inflight_bytes` | Indicador | `By` | — | Memoria que ocupan ahora las cargas útiles que se están decodificando |
| `oneuptime.telemetry.decode_budget.waiting` | Indicador | `1` | — | Trabajos que esperan ahora esa memoria |
| `oneuptime.security.address_vault.write.count` | Contador | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.address_vault.outcome` | Direcciones que ocultó una regla de depuración y que se guardaron para Eventos de seguridad, por resultado |
| `oneuptime.security.user_vault.write.count` | Contador | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.user_vault.outcome` | Usuarios que ocultó una regla de depuración y que se guardaron para Eventos de seguridad, por resultado |

### Sondas

Las sondas registran estas métricas, salvo `probe.scheduling.*`, `probe.dispatch.lag` y `probe.monitor_test.wait`, que registran los servidores `app` que reparten el trabajo a las sondas.

| Métrica | Tipo | Unidad | Atributos | Qué mide |
| --- | --- | --- | --- | --- |
| `probe.monitor.check.count` | Contador | `1` | `monitor.type`, `outcome` | Comprobaciones de monitores ejecutadas, por `monitor.type` y `outcome` |
| `probe.monitor.check.duration` | Histograma | `ms` | `monitor.type`, `outcome` | Cuánto tardó cada comprobación |
| `probe.monitor.check.overlap.count` | Contador | `1` | `monitor.type`, `outcome` | Monitores entregados de nuevo mientras aún se ejecutaba una comprobación suya, por `outcome`: `deferred` o `superseded` |
| `probe.network_device.poll.count` | Contador | `1` | `poll_mode`, `outcome` | Sondeos de dispositivos de red, por `poll_mode` (`ping` o `snmp`) y `outcome` |
| `probe.network_device.poll.duration` | Histograma | `ms` | `poll_mode`, `outcome` | Cuánto tardó cada sondeo |
| `probe.network_device.poll.slots.in_use` | Indicador | `1` | — | Sondeos de dispositivos de red en ejecución ahora |
| `probe.network_device.poll.slots.capacity` | Indicador | `1` | — | El máximo que puede ejecutarse a la vez (`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`) |
| `probe.network_device.poll.slots.waiting` | Indicador | `1` | — | Sondeos que esperan ahora un hueco |
| `probe.certificate_revocation.cache.lookup.count` | Contador | `1` | `cache`, `result` | Búsquedas en las cachés de revocación de certificados, por `cache` (`ocsp` o `crl`) y `result` |
| `probe.certificate_revocation.crl_cache.size` | Indicador | `1` | — | Listas de revocación de certificados guardadas ahora |
| `probe.certificate_revocation.crl_cache.bytes` | Indicador | `By` | — | La memoria que ocupan, limitada a `PROBE_CRL_CACHE_MAX_MB` |
| `probe.ingest.batch.count` | Contador | `1` | `outcome` | Lotes de resultados de comprobaciones enviados a OneUptime, por `outcome` |
| `probe.ingest.batch.duration` | Histograma | `ms` | `outcome` | Cuánto se tardó en enviar cada lote |
| `probe.ingest.batch.size` | Histograma | `1` | `outcome` | Resultados de comprobaciones en cada lote |
| `probe.ingest.batch.bytes` | Contador | `By` | `outcome` | Bytes enviados |
| `probe.ingest.dropped.count` | Contador | `1` | `reason` | Resultados de comprobaciones rechazados o nunca entregados, por `reason` |
| `probe.ingest.queue.size` | Indicador | `1` | — | Resultados de comprobaciones que esperan ahora para enviarse |
| `probe.ingest.queue.bytes` | Indicador | `By` | — | Bytes que esperan ahora |
| `probe.network_device.ingest.batch.count` | Contador | `1` | `outcome` | Lotes de resultados de sondeos enviados a OneUptime, por `outcome` |
| `probe.network_device.ingest.batch.duration` | Histograma | `ms` | `outcome` | Cuánto se tardó en enviar cada lote |
| `probe.network_device.ingest.batch.size` | Histograma | `1` | `outcome` | Resultados de sondeos en cada lote |
| `probe.network_device.ingest.batch.bytes` | Contador | `By` | `outcome` | Bytes enviados |
| `probe.network_device.ingest.dropped.count` | Contador | `1` | `reason` | Resultados de sondeos rechazados o nunca entregados, por `reason` |
| `probe.network_device.ingest.queue.size` | Indicador | `1` | — | Resultados de sondeos que esperan ahora para enviarse |
| `probe.network_device.ingest.queue.bytes` | Indicador | `By` | — | Bytes que esperan ahora |
| `probe.synthetic.slots.running` | Indicador | `1` | — | Comprobaciones de monitores sintéticos en ejecución ahora |
| `probe.synthetic.slots.waiting` | Indicador | `1` | — | Comprobaciones de monitores sintéticos que esperan ahora un hueco |
| `probe.synthetic.rejected.count` | Contador | `1` | `reason` | Comprobaciones de monitores sintéticos rechazadas por estar llena la cola |
| `probe.traceroute.skipped.count` | Contador | `1` | — | Traceroutes tras una comprobación fallida que se omitieron porque ya había demasiados en ejecución |
| `probe.scheduling.waiting` | Indicador | `1` | `lane` | Solicitudes de trabajo de las sondas que esperan ahora un hueco en este servidor `app`, por `lane`: `work` o `monitor-tests` |
| `probe.scheduling.running` | Indicador | `1` | `lane` | Solicitudes de trabajo de las sondas en ejecución ahora en este servidor `app` |
| `probe.scheduling.slot_wait` | Histograma | `ms` | `lane` | Cuánto esperó cada solicitud de una sonda a tener un hueco |
| `probe.scheduling.refused.count` | Contador | `1` | `lane`, `reason` | Solicitudes de sondas respondidas como ocupado, por `reason`: `queue-full` o `waited-too-long` |
| `probe.scheduling.reconnect.count` | Contador | `1` | `lane` | Respuestas que pidieron a una sonda que se reconectara porque había solicitudes esperando un hueco en este servidor `app`, para que sus siguientes solicitudes lleguen a uno con espacio, por `lane` |
| `probe.dispatch.lag` | Histograma | `ms` | — | Con cuánto retraso se entregó cada monitor a su sonda respecto a cuándo tocaba: un intervalo entero o más es una comprobación omitida |
| `probe.monitor_test.wait` | Histograma | `ms` | — | Cuánto esperó a una sonda cada ejecución de «Probar monitor» |

### Notificaciones y guardias

Qué cuenta cada métrica `notification.*`, y los valores de sus atributos, se explican en [Métricas de entrega de notificaciones](/docs/self-hosted/notification-delivery-metrics).

This release records the incidents, alerts and episodes that call for notifications, the notifications handed to providers and how the providers said they ended, the on-call policies that could not start and the maintenance events that could not move on time, the on-call shift reminders and calendar feeds, and not yet how long after their trigger or the time they were due they went out: `notification.time_to_send` and `notification.send.lag`. `oneuptime.create_chain.unfinished_at_shutdown.count` stays empty: before a Rust server answers a create, it has run the record's rules, written its on-call policies' runs and queued the job that opens its channels, which runs even if that server stops, so nothing a create sets off is lost when a server stops. A post into a Slack, Microsoft Teams, Mattermost or Matrix channel is counted but not timed, and an on-call page sent to a custom channel does not say which channel it went to.

| Métrica | Tipo | Unidad | Atributos | Qué mide |
| --- | --- | --- | --- | --- |
| `notification.trigger.count` | Contador | `1` | `notification.trigger.type`, `notification.trigger.source`, `monitor.type` | Incidentes, alertas y episodios creados que notifican a personas |
| `notification.send.count` | Contador | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Notificaciones entregadas a un proveedor, por `outcome`: `success`, `failure` o `not_sent` |
| `notification.send.duration` | Histograma | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Cuánto tardó el proveedor en aceptar cada una |
| `notification.time_to_send` | Histograma | `ms` | `notification.channel`, `notification.page.start`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Cuánto después de su disparador llegó un aviso de guardia a su proveedor |
| `notification.send.lag` | Histograma | `ms` | `notification.channel`, `notification.schedule`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Cuánto después de su vencimiento llegó a su proveedor una notificación enviada más tarde |
| `notification.delivery.count` | Contador | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Cómo terminaron las notificaciones que aceptaron los proveedores, según lo que ellos informan |
| `notification.delivery.duration` | Histograma | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Cuánto después de que su proveedor la aceptara terminó cada una |
| `oneuptime.on_call.policy_start.failure.count` | Contador | `1` | `on_call.page.role`, `notification.trigger.type` | Políticas de guardia que un nuevo incidente, alerta o episodio debía activar y que no pudieron empezar, así que no se avisó a nadie |
| `oneuptime.create_chain.unfinished_at_shutdown.count` | Contador | `1` | `notification.trigger.type` | Incidentes, alertas y episodios cuyas reglas, avisos y canales aún se estaban ejecutando cuando se detuvo un servidor |
| `oneuptime.scheduled_maintenance.state_change.failure.count` | Contador | `1` | `scheduled_maintenance.state_change` | Eventos de mantenimiento que no pudieron empezar o terminar a tiempo; cada uno se vuelve a intentar |
| `oncall_shift_reminders` | Contador | `1` | `oneuptime.oncall_shift_reminder.outcome` | Recordatorios de turnos de guardia y avisos de cambios, por resultado |
| `oncall_calendar_render_duration_ms` | Histograma | `ms` | `oneuptime.oncall_calendar.feed_kind` | Cuánto se tardó en generar un feed de calendario de guardia |
| `oncall_calendar_render_events` | Histograma | `1` | `oneuptime.oncall_calendar.feed_kind` | Eventos de cada feed de calendario generado |

### Actualizaciones en directo

Las páginas que las personas tienen abiertas siguen, mediante actualizaciones en directo, los registros que muestran.

This release records the pages connected and what they follow, the requests to follow records, the connections by transport, the changes queued, told and dropped, and how long a write waited to learn who could read its records before it. `oneuptime.realtime.cluster.rpc.duration` and `oneuptime.realtime.cluster.rpc.timeout.count` stay empty: a Rust server does not look for the pages listening on the other servers. It sends each change to them all, and each tells its own pages; before a write that may take a record away from someone, it asks them all who among their own pages could read it.

| Métrica | Tipo | Unidad | Atributos | Qué mide |
| --- | --- | --- | --- | --- |
| `oneuptime.realtime.connections.active` | Indicador | `1` | — | Navegadores conectados ahora |
| `oneuptime.realtime.rooms.active` | Indicador | `1` | — | Tipos de registros que siguen ahora |
| `oneuptime.realtime.pending_events` | Indicador | `1` | — | Cambios que esperan ahora para enviarse |
| `oneuptime.realtime.join.count` | Contador | `1` | `oneuptime.realtime.outcome` | Solicitudes para seguir registros, por resultado |
| `oneuptime.realtime.connection.count` | Contador | `1` | `oneuptime.realtime.transport` | Conexiones de actualizaciones en directo, por el transporte con el que se abrieron (`websocket`, `polling`), y las de long-polling que pasaron a WebSocket (`upgraded`) |
| `oneuptime.realtime.event.count` | Contador | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Cambios encolados, enviados o descartados, por tabla, tipo de cambio y resultado |
| `oneuptime.realtime.cluster.rpc.duration` | Histograma | `ms` | `oneuptime.realtime.outcome` | Cuánto tardaron los servidores en saber unos de otros quién sigue un cambio |
| `oneuptime.realtime.cluster.rpc.timeout.count` | Contador | `1` | — | De esas consultas, las que agotaron su tiempo de espera |
| `oneuptime.realtime.before_write.decision.duration` | Histograma | `ms` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Cuánto esperó un cambio para saber quién puede leer los registros que toca |
| `oneuptime.realtime.before_write.decision.skipped.count` | Contador | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type` | Cambios para los que no hizo falta comprobar la lectura de nadie |

### Flujos de trabajo, runbooks, el runner y la IA

This release records the workflow runs and components, the runbook runs and steps, the calls to AI models and the tools OneUptime AI and its MCP server ran, and not yet the jobs a runner ran, which a runner records itself: `oneuptime.runner.job.count`, `oneuptime.runner.job.duration` and `oneuptime.runner.job.active`.

| Métrica | Tipo | Unidad | Atributos | Qué mide |
| --- | --- | --- | --- | --- |
| `oneuptime.workflow.run.count` | Contador | `1` | `outcome`, `mode` | Ejecuciones de flujos de trabajo, por `outcome` y `mode` |
| `oneuptime.workflow.run.duration` | Histograma | `ms` | `outcome`, `mode` | Cuánto tardó cada ejecución |
| `oneuptime.workflow.component.count` | Contador | `1` | `workflow.component.id`, `outcome` | Componentes de flujos de trabajo ejecutados, por `workflow.component.id` y `outcome` |
| `oneuptime.workflow.component.duration` | Histograma | `ms` | `workflow.component.id`, `outcome` | Cuánto tardó cada uno |
| `oneuptime.runbook.execution.count` | Contador | `1` | `outcome` | Ejecuciones de runbooks, por `outcome` |
| `oneuptime.runbook.execution.duration` | Histograma | `ms` | `outcome` | Cuánto tardó cada una |
| `oneuptime.runbook.step.count` | Contador | `1` | `runbook.step.type`, `outcome` | Pasos de runbooks ejecutados, por `runbook.step.type` y `outcome` |
| `oneuptime.runbook.step.duration` | Histograma | `ms` | `runbook.step.type`, `outcome` | Cuánto tardó cada paso |
| `oneuptime.runner.job.count` | Contador | `1` | `job.kind`, `job.subtype`, `outcome` | Trabajos que ejecutó un runner, por `job.kind` (`runbook` o `code_fix`) y `outcome` |
| `oneuptime.runner.job.duration` | Histograma | `ms` | `job.kind`, `job.subtype`, `outcome` | Cuánto tardó cada trabajo |
| `oneuptime.runner.job.active` | Contador que sube y baja | `1` | `job.kind` | Trabajos en ejecución ahora en un runner |
| `gen_ai.client.operation.count` | Contador | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Llamadas a un modelo de IA, por proveedor, modelo y `outcome` |
| `gen_ai.client.operation.duration` | Histograma | `ms` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Cuánto tardó cada llamada |
| `gen_ai.client.token.usage` | Contador | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.token.type` | Tokens usados, por proveedor, modelo y `gen_ai.token.type` |
| `oneuptime.ai.tool.call.count` | Contador | `1` | `ai.tool.name`, `outcome` | Herramientas que ejecutó OneUptime AI, por `ai.tool.name` y `outcome` |
| `oneuptime.ai.tool.call.duration` | Histograma | `ms` | `ai.tool.name`, `outcome` | Cuánto tardó cada una |
| `oneuptime.mcp.tool.call.count` | Contador | `1` | `mcp.tool.name`, `outcome` | Llamadas a herramientas que respondió el servidor MCP de OneUptime, por `mcp.tool.name` y `outcome` |
| `oneuptime.mcp.tool.call.duration` | Histograma | `ms` | `mcp.tool.name`, `outcome` | Cuánto tardó cada una |

### Inicios de sesión, límites, facturación e integraciones

This release records the sign-in attempts, the requests the rate limits refused and the integrations a minute's run left due for a read, and not yet `oneuptime.license.sync.count`, `oneuptime.billing.webhook.count`, `oneuptime.billing.metered_report.count`, `oneuptime.billing.metered_report.pass.count`, `oneuptime.billing.metered_report.pass.duration`, `oneuptime.billing.metered_report.pass.projects_left` and `oneuptime.marketplace.usage_report.count`.

| Métrica | Tipo | Unidad | Atributos | Qué mide |
| --- | --- | --- | --- | --- |
| `oneuptime.auth.attempt.count` | Contador | `1` | `auth.method`, `outcome` | Intentos de inicio de sesión, por `auth.method` y `outcome` |
| `oneuptime.rate_limit.rejected.count` | Contador | `1` | `rate_limit.scope`, `rate_limit.granularity` | Solicitudes rechazadas por un límite de frecuencia, por `rate_limit.scope` |
| `oneuptime.rate_limit.unavailable.count` | Contador | `1` | — | Comprobaciones del límite de frecuencia que no se pudieron ejecutar porque Valkey no respondía |
| `oneuptime.connection_read.due_unclaimed` | Histograma | `1` | `connection.kind`, `reason` | Integraciones con una lectura programada pendiente que la ejecución de un minuto dejó para la siguiente, por `connection.kind` y `reason` |
| `oneuptime.license.sync.count` | Contador | `1` | `outcome` | Comprobaciones de la licencia Enterprise, por `outcome` |
| `oneuptime.billing.webhook.count` | Contador | `1` | `billing.event.type`, `outcome` | Eventos del proveedor de facturación gestionados, por `billing.event.type` y `outcome` |
| `oneuptime.billing.metered_report.count` | Contador | `1` | `billing.product`, `outcome` | Informes de uso enviados a facturación, por `billing.product` y `outcome` |
| `oneuptime.billing.metered_report.pass.count` | Contador | `1` | `event` | Pasadas del informe de uso diario por todos los proyectos, por `event`: `started` o `finished` |
| `oneuptime.billing.metered_report.pass.duration` | Histograma | `s` | — | Cuánto tardó una pasada |
| `oneuptime.billing.metered_report.pass.projects_left` | Indicador | `1` | — | Proyectos de los que aún tiene que informar la pasada en curso |
| `oneuptime.marketplace.usage_report.count` | Contador | `1` | `marketplace.provider`, `outcome` | Informes de uso enviados a un marketplace en la nube, por `marketplace.provider` y `outcome` |

## Solución de problemas

:::details No llega nada
Comprueba que están definidos tanto el endpoint como las cabeceras, o `none`, y, en Docker Compose, que el interruptor `DISABLE_TELEMETRY_FOR_*` de cada servicio está en `false`. Después reinicia OneUptime. Al arrancar, registra una advertencia cuando no puede leer una cabecera, o cuando no envía nada, y dice por qué.
:::

:::details «Monitorizar este OneUptime» está activado y no llega nada
Su página del Admin Dashboard dice por qué cuando puede saberlo: el entorno indica un endpoint propio, al que envían los servicios en su lugar; `DISABLE_TELEMETRY_INGESTION` es `true`, así que este servidor no recibe telemetría; o la clave de ingesta del proyecto se eliminó, se desactivó o caducó, y al desactivar y volver a activar el interruptor se crea una nueva. Una sonda global empieza a enviar en su siguiente contacto con OneUptime, en menos de un minuto.
:::

:::details El puerto de métricas no responde
Al arrancar, OneUptime registra una línea que dice por qué: el ajuste no es un puerto, otro proceso ocupa el puerto o la telemetría propia del servicio está desactivada. En Docker Compose el puerto no se publica: recógelo por scrape desde la red de Docker de OneUptime, y el de una sonda, en `127.0.0.1` de su servidor.
:::

:::details No se creó ningún ServiceMonitor ni PrometheusRule
El clúster no tiene los CRD del Prometheus Operator, y las notas que mostró `helm install` lo dicen. Instala el Prometheus Operator, que instala kube-prometheus-stack, y después vuelve a ejecutar `helm upgrade`.
:::

:::details Prometheus no recoge por scrape el ServiceMonitor
Tu Prometheus elige los ServiceMonitors y las reglas por sus etiquetas. Pon su etiqueta en `metrics.serviceMonitor.labels` y `metrics.prometheusRule.labels`, por ejemplo `release: kube-prometheus-stack`.
:::

:::details Un recuento solo crece en un proyecto de OneUptime
Las métricas llegan como totales acumulados. Define la temporalidad de las métricas como `delta`, como en [Un proyecto de OneUptime](#un-proyecto-de-oneuptime).
:::

## Próximos pasos

:::cards
- [Métricas de entrega de notificaciones](/docs/self-hosted/notification-delivery-metrics): Qué cuentan las métricas de notificaciones, y los SLO que fijar sobre ellas.
- [PromQL](/docs/telemetry/promql): Representa y consulta cualquiera de estas métricas en un proyecto.
- [Monitor de métricas](/docs/monitor/metrics-monitor): Alerta sobre cualquiera de ellas.
- [Arquitectura](/docs/self-hosted/architecture): Los servicios de los que proceden.
:::
