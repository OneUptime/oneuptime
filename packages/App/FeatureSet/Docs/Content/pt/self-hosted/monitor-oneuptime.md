# Monitorar o OneUptime

O OneUptime registra como está indo enquanto roda: as requisições que ele responde, as tarefas que ele enfileira e executa, os bancos de dados dele, o event loop dele, a telemetria que ele recebe e as notificações que ele envia, com traces e logs do mesmo trabalho. Envie tudo isso a um projeto do OneUptime, a um OpenTelemetry Collector, ao Datadog, ou ao Prometheus e ao Grafana, e você vê uma fila lenta ou uma tarefa falhando antes das pessoas que dependem do OneUptime.

:::cards
- [Enviar para este OneUptime](#enviar-para-este-oneuptime): Uma opção no Admin Dashboard, com um projeto, um painel e alertas.
- [Ativar o envio](#ativar-o-envio): As configurações do exportador, e a opção de cada serviço do Docker Compose.
- [Para onde enviar](#para-onde-enviar): Um projeto do OneUptime, um collector, o Datadog, o Prometheus.
- [Alertas para começar](#alertas-para-começar): Sete alertas, cada um com a consulta dele.
- [As métricas](#as-métricas): Cada métrica, com a unidade e os atributos dela.
:::

## Como funciona

```mermaid title="Dois caminhos de saída"
flowchart TB
    oneuptime["Os serviços do OneUptime:<br/>app, worker, sondas, runner"]
    otlp["OTLP sobre HTTP:<br/>traces, métricas, logs"]
    scrape["/metrics numa porta<br/>de cada serviço"]
    backend["Um projeto do OneUptime,<br/>um collector, o Datadog,<br/>o Prometheus"]
    prometheus["Prometheus,<br/>depois Grafana"]
    oneuptime -->|"envia"| otlp
    otlp --> backend
    oneuptime -->|"serve"| scrape
    prometheus -->|"coleta"| scrape
```

O OneUptime envia os traces, as métricas e os logs dele por OTLP para o endpoint que você define, e também pode servir as mesmas métricas no formato do Prometheus para um Prometheus coletar. Use um ou outro, ou os dois: eles leem as mesmas métricas.

## Antes de começar

- **Envie para outro OneUptime quando puder.** O OneUptime Cloud, ou uma segunda instalação, continua avisando você enquanto esta está lenta ou fora do ar. Uma instalação que monitora a si mesma, como [Enviar para este OneUptime](#enviar-para-este-oneuptime) configura, para de avisar qualquer pessoa quando para, e, enquanto está sobrecarregada, a própria telemetria dela aumenta a carga.
- **Mantenha o nível de log em INFO quando ele envia para si mesmo.** Em DEBUG, o OneUptime registra logs enquanto recebe telemetria, então os logs que ele envia para si mesmo geram mais logs, e esses, mais ainda. A opção do Admin Dashboard mantém os logs que ele envia em INFO e acima. Com um endpoint próprio que seja este OneUptime, deixe `LOG_LEVEL` no `config.env`, ou `logLevel` no chart do Helm, em `INFO` ou acima.
- **Monitore-o também de fora.** A própria telemetria dele para quando ele para. Faça-o enviar um heartbeat ao OneUptime Cloud, com `SELF_HEARTBEAT_URL` no Docker Compose ou `selfMonitoring.heartbeatUrl` no chart do Helm, e você fica sabendo quando ele para. Os guias [Docker Compose](/docs/installation/docker-compose) e [Kubernetes e Helm](/docs/installation/kubernetes) dizem como, em Monitorar o OneUptime de fora.

## Enviar para este OneUptime

Num OneUptime auto-hospedado, uma opção envia a telemetria dele para um projeto próprio, sem mudar o `config.env` nem os values do Helm, e sem reinício. Um administrador mestre abre **Admin Dashboard → Configurações → Servidor → Monitorar este OneUptime**, que a linha **Monitorar o OneUptime** no rodapé da **Integridade do OneUptime** também abre, e ativa **Enviar a telemetria do próprio OneUptime**. Isso cria estes itens, ou encontra de novo os que criou antes:

- Um projeto, **OneUptime (this instance)**, de propriedade do administrador mestre que ativou a opção.
- Uma [chave de ingestão](/docs/telemetry/ingestion-keys) de servidor nele, com a qual os serviços do OneUptime enviam.
- Um painel, **OneUptime**: requisições e respostas 5xx por rota, as tarefas esperando em cada fila, as conexões do banco de dados, o que a ingestão recebeu e recusou, o event loop e a memória de cada serviço, e as notificações enviadas e com falha.
- Um [monitor de métricas](/docs/monitor/metrics-monitor) para cada um dos [alertas abaixo](#alertas-para-começar), exceto `OneUptimeMetricsDown`, que lê uma série que só o Prometheus registra. Cada um abre um alerta.

Em até um minuto, cada processo de servidor do OneUptime começa a enviar para lá as métricas, os traces e os logs dele, como o serviço `api`, e cada sonda global também, no próximo check-in dela, como `probe`. A página lista cada serviço conforme ele chega, com a última vez que se teve notícia dele. As sondas de um projeto, o runner e o ingress não enviam nada para lá.

Enquanto a opção está ativada:

- **As opções dos próprios serviços cedem.** Um `DISABLE_TELEMETRY_FOR_APP` ou `DISABLE_TELEMETRY_FOR_PROBE` em `true`, ou um `disableTelemetryCollection` em `true` no chart do Helm, deixa de manter desligada a telemetria do servidor e das sondas globais.
- **Um endpoint próprio vem primeiro.** Um serviço cujo ambiente indica um, com `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` ou `openTelemetryExporter.endpoint`, envia para lá como antes, e não para este projeto. A página diz isso.
- **Ela não se realimenta.** Os logs enviados param em INFO, diga o `LOG_LEVEL` o que disser. As requisições que trazem a telemetria do próprio OneUptime não geram traces nem logs em DEBUG, e tudo o que é enviado leva o atributo de recurso `oneuptime.self`, definido como `true`.

Desative a opção, e cada serviço para de enviar em até um minuto. O projeto, o painel dele, os monitores dele e os dados deles ficam, e ativá-la de novo envia para o mesmo projeto. Um painel ou monitor que você excluiu não é criado de novo. Um projeto que foi excluído é criado de novo, com tudo o que tinha, e uma chave que foi excluída, desativada ou expirou é substituída.

O projeto fica no OneUptime que ele monitora, então fica em silêncio quando o OneUptime para. Mantenha também um heartbeat indo para outro OneUptime, como diz [Antes de começar](#antes-de-começar): a página mostra se esse heartbeat é respondido. O OneUptime Cloud não tem essa opção, já que a própria equipe dele o monitora.

## Ativar o envio

Aponte o OneUptime para um endpoint que recebe OTLP sobre HTTP:

:::tabs
@tab Kubernetes
```yaml
openTelemetryExporter:
  endpoint: https://oneuptime.example.com/otlp
  headers: x-oneuptime-token=YOUR_INGESTION_KEY
```
Cada pod que roda o código do OneUptime a envia: `app`, `worker`, as sondas, `nginx`, o runner global e o resto. Um workload cujo `disableTelemetryCollection` é `true` não envia nada; cada um é `false` por padrão.
@tab Docker Compose
```bash
OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT=https://oneuptime.example.com/otlp
OPENTELEMETRY_EXPORTER_OTLP_HEADERS=x-oneuptime-token=YOUR_INGESTION_KEY
DISABLE_TELEMETRY_FOR_APP=false
DISABLE_TELEMETRY_FOR_PROBE=false
DISABLE_TELEMETRY_FOR_RUNNER=false
DISABLE_TELEMETRY_FOR_INGRESS=false
```
Defina-as no `config.env`, depois execute `npm start`. Cada serviço tem uma opção própria, e cada uma é `true` no `config.example.env`, então um serviço não envia nada até que a opção dele seja `false`.
:::

| Opção | Os serviços do Docker Compose que ela abrange |
| --- | --- |
| `DISABLE_TELEMETRY_FOR_APP` | `app`, e o `worker`, o `critical-worker` e o `telemetry-writer` que o `docker-compose.scale.yml` acrescenta |
| `DISABLE_TELEMETRY_FOR_PROBE` | `probe-1` e `probe-2` |
| `DISABLE_TELEMETRY_FOR_RUNNER` | `global-runner`, que roda runbooks e correções de código |
| `DISABLE_TELEMETRY_FOR_INGRESS` | `ingress`, o nginx na frente do OneUptime |

O próprio OneUptime acrescenta `/v1/traces`, `/v1/metrics` e `/v1/logs` ao endpoint. Ele não envia nada sem um cabeçalho: escreva cada um como `name=value`, e separe vários com `;`. Para um collector que não pede cabeçalho, como um OpenTelemetry Collector, o Datadog Agent ou o Prometheus, defina os cabeçalhos como `none`. Na inicialização, o OneUptime registra um aviso quando não envia nada, e diz por quê.

### As configurações

| Docker Compose (`config.env`) | Chart do Helm | O que faz |
| --- | --- | --- |
| `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | `openTelemetryExporter.endpoint` | Para onde enviar traces, métricas e logs, por OTLP e HTTP |
| `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` | `openTelemetryExporter.headers` | Os cabeçalhos com que enviá-los, ou `none` |
| — | `openTelemetryExporter.existingSecret.name` | Um Secret seu que guarda os cabeçalhos, para que nenhuma especificação de pod os guarde |
| `OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY` | `openTelemetryExporter.metricsTemporality` | `delta` para um projeto do OneUptime; vazio, totais acumulados, para o Prometheus e a maioria dos outros backends |
| `OPENTELEMETRY_TRACES_SAMPLE_RATIO` | `openTelemetryExporter.tracesSampleRatio` | A fração de requisições, tarefas e execuções agendadas cujos traces são enviados, de `0` a `1` |
| `OPENTELEMETRY_PROMETHEUS_PORT` | `metrics.prometheus.port` | A porta do endpoint do Prometheus: veja [Prometheus e Grafana](#prometheus-e-grafana) |

## Para onde enviar

### Um projeto do OneUptime

Envie para um projeto no OneUptime Cloud, com `https://oneuptime.com/otlp` como endpoint, ou numa segunda instalação sua. Crie uma [chave de ingestão](/docs/telemetry/ingestion-keys) de servidor nesse projeto, e envie-a como `x-oneuptime-token=YOUR_INGESTION_KEY`. Para um projeto neste OneUptime, a opção do Admin Dashboard cria o projeto e a chave dele para você: veja [Enviar para este OneUptime](#enviar-para-este-oneuptime).

Defina a temporalidade das métricas como `delta`: os gráficos do projeto somam os pontos de cada passo, então só leem com exatidão as contagens e os percentis de um intervalo de tempo a partir de deltas. Os serviços aparecem em **Telemetria**, cada um com o próprio nome. Faça o gráfico de qualquer métrica no [Explorador de métricas](/docs/telemetry/metrics-explorer), ou consulte-a com [PromQL](/docs/telemetry/promql), onde os nomes dos [alertas abaixo](#alertas-para-começar) funcionam como estão. Para ser avisado, crie um [monitor de métricas](/docs/monitor/metrics-monitor) que acompanhe uma expressão PromQL.

### Um OpenTelemetry Collector

Um collector recebe OTLP sobre HTTP na porta 4318, e o repassa a qualquer backend que os exportadores dele alcancem:

```yaml title="otel-collector.yaml"
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
```

Defina o endpoint do OneUptime como o collector, por exemplo `http://otel-collector:4318`, e os cabeçalhos dele como `none`.

### Datadog

O Datadog Agent recebe OTLP quando o receiver dele está ativado. Inicie o Agent com `DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318`, e com `DD_LOGS_ENABLED=true` e `DD_OTLP_CONFIG_LOGS_ENABLED=true` para os logs. Depois defina o endpoint do OneUptime como o Agent, por exemplo `http://datadog-agent:4318`, e os cabeçalhos dele como `none`.

### Prometheus e Grafana

O Prometheus lê as métricas do OneUptime de uma de duas formas:

- **Ele as coleta.** Cada serviço do OneUptime serve as métricas dele no formato do Prometheus em `/metrics`, na porta que `OPENTELEMETRY_PROMETHEUS_PORT` indica (`metrics.prometheus` no chart do Helm). O chart pode acrescentar um ServiceMonitor, os alertas abaixo e um dashboard do Grafana. Isso não precisa de endpoint OTLP.
- **O OneUptime as envia.** Inicie o Prometheus 3 com `--web.enable-otlp-receiver`, e defina o endpoint do OneUptime como `http://prometheus:9090/api/v1/otlp`, os cabeçalhos dele como `none`, e a temporalidade das métricas vazia. O Prometheus então acrescenta a unidade de cada métrica ao nome dela, `http_server_request_duration_milliseconds_bucket` para `http.server.request.duration`, e um gauge em `1` termina em `_ratio`. O rótulo `job` dela é o nome do serviço. Os alertas e o dashboard abaixo leem os nomes coletados: acrescente a unidade a cada nome para lê-los desta forma.

Os nomes coletados são os nomes das métricas com `_` no lugar de cada `.`. Um contador termina em `_total`, um histograma é `_bucket`, `_sum` e `_count`, e a unidade não está no nome: `worker.job.count` é `worker_job_count_total`, e `http.server.request.duration` é `http_server_request_duration_bucket`. Os atributos de cada métrica são os rótulos dela, também com `_` no lugar de `.`. `target_info` guarda os atributos do próprio serviço, como `service_name`. Contadores e histogramas são totais acumulados, diga a temporalidade das métricas o que disser. Cada métrica mantém no máximo 5.000 séries em cada serviço, como faz a exportação OTLP.

A porta nunca é pública. O chart do Helm a serve por meio de um Service ClusterIP próprio de cada workload, `<release>-<workload>-metrics`, que nenhum ingress, rota do Gateway ou LoadBalancer serve. O Docker Compose não publica nenhuma porta para ela.

#### No Kubernetes

Com o kube-prometheus-stack, cujos Prometheus e Grafana encontram o que tem como rótulo o nome da release dele:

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

- `serviceMonitor` acrescenta um ServiceMonitor, `<release>-metrics`, que coleta os pods `app`, `worker`, `critical-worker`, `telemetry-writer`, `ingest` e os das sondas, cada workload que está ativado e envia telemetria. Ele também ativa a porta de métricas.
- `prometheusRule` acrescenta os [alertas abaixo](#alertas-para-começar) como uma PrometheusRule, `<release>-metrics`.
- `grafanaDashboard` acrescenta um ConfigMap, `<release>-grafana-dashboard`, com o rótulo `grafana_dashboard: "1"`, que o sidecar do Grafana carrega. `metrics.grafanaDashboard.namespace` o coloca no namespace do Grafana em vez do namespace da release.

Cada um vem desativado por padrão. O ServiceMonitor e a PrometheusRule só são criados onde o cluster tem os CRDs do Prometheus Operator; nos outros, o `helm install` ainda funciona, e as notas dele dizem o que ficou de fora. Com uma configuração de coleta sua, defina só `metrics.prometheus.enabled: true`, e colete a porta `metrics` dos Services `<release>-<workload>-metrics`.

#### No Docker Compose

Escolha a porta, depois ative a telemetria do app, no `config.env`:

```bash
OPENTELEMETRY_PROMETHEUS_PORT=9464
DISABLE_TELEMETRY_FOR_APP=false
```

Execute `npm start`. A porta não é publicada: rode o Prometheus na rede Docker do OneUptime, e colete o serviço pelo nome dele. O `worker`, o `critical-worker` e o `telemetry-writer` do `docker-compose.scale.yml` servem as métricas deles na mesma porta.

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

As sondas compartilham a própria rede do servidor, então cada uma serve as métricas dela só em `127.0.0.1`, numa porta própria: defina `GLOBAL_PROBE_1_PROMETHEUS_PORT`, e `GLOBAL_PROBE_2_PROMETHEUS_PORT` para uma segunda sonda, e defina `DISABLE_TELEMETRY_FOR_PROBE=false` para ativar a telemetria delas. Um Prometheus no mesmo servidor coleta `127.0.0.1` nessas portas.

#### O dashboard do Grafana

O dashboard do chart, `HelmChart/Public/oneuptime/files/grafana-dashboard.json` no repositório do OneUptime, pode ser importado em qualquer Grafana: abra **Dashboards**, clique em **New** e depois em **Import**, e cole-o. Ele pede a fonte de dados do Prometheus que coleta o OneUptime, e tem uma linha para requisições, tarefas e filas, processos, o banco de dados, a ingestão de telemetria e as notificações. Os painéis dele partem destas consultas:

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

## Alertas para começar

Sete alertas que a maioria das instalações quer, com os limites que a PrometheusRule do chart do Helm usa. Cada consulta lê os nomes coletados. O chart coloca `namespace="oneuptime", job=~"oneuptime-.+-metrics"` em cada seletor, para uma release chamada `oneuptime` no namespace `oneuptime`, para que eles leiam só os pods dessa release. Com um Prometheus seu, coloque no lugar dele o seletor dos seus jobs de coleta do OneUptime, como `job=~"oneuptime-.+"`.

Num projeto do OneUptime, crie um [monitor de métricas](/docs/monitor/metrics-monitor) que acompanhe a expressão, sem o seletor, e com a comparação dela movida para **Quando alertar**.

### OneUptimeCriticalJobFailing

Uma tarefa da fila `WorkerCritical` falhou ou excedeu o tempo limite 3 vezes ou mais em 15 minutos. Essa fila roda os acionamentos de plantão, os escalonamentos e as verificações de heartbeat, de status online e de SLA, então acionamentos e incidentes podem não sair. Ele dispara depois de 5 minutos, como crítico.

```text title="PromQL"
sum by (namespace, messaging_operation_name) (
  increase(worker_job_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", messaging_destination_name="WorkerCritical", outcome=~"failure|timeout"}[15m])
) >= 3
```

Os erros da tarefa estão nos logs do worker, sob o nome da tarefa, ou nos logs dos workers críticos onde eles assumem a fila.

### OneUptimeCronFailing

Uma tarefa agendada falhou 3 vezes ou mais em 15 minutos. Numa sonda, essas tarefas buscam os monitores que ela verifica e informam que ela está viva. Ele dispara depois de 5 minutos.

```text title="PromQL"
sum by (namespace, job, cron_job) (
  increase(oneuptime_cron_run_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", outcome="error"}[15m])
) >= 3
```

Os erros da tarefa estão nos logs do serviço que a roda.

### OneUptimeQueueBacklogGrowing

Mais de 1.000 tarefas esperam numa fila, e são mais do que há 30 minutos: os workers as pegam mais devagar do que elas chegam. Ele dispara depois de 15 minutos.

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

Acrescente workers, ou encontre a tarefa lenta nos traces do worker: `worker.job.duration` e `worker.job.wait.duration` mostram em qual fila ela está.

### OneUptimeEventLoopLagHigh

O event loop de um processo ficou mais de 500 ms atrasado (p99) por 10 minutos: cada requisição, tarefa e timer desse processo espera o mesmo tanto. Um limite de CPU que estrangula o pod, ou uma tarefa longa que nunca cede a vez, causa isso.

```text title="PromQL"
max by (namespace, job, pod) (
  process_runtime_nodejs_eventloop_lag{namespace="oneuptime", job=~"oneuptime-.+-metrics", quantile="p99"}
) > 500
```

Cada leitura do atraso cobre o tempo desde a anterior. Com a exportação OTLP e o endpoint do Prometheus ativados, eles se revezam, então cada um vê parte do tempo, e um pico curto pode aparecer em só um deles.

### OneUptimeDatabaseConnectionsWaiting

Consultas de um processo esperaram por uma conexão do PostgreSQL por 10 minutos: o pool dele está cheio.

```text title="PromQL"
max by (namespace, job, pod, db_pool_role) (
  db_client_connection_count{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="pending"}
) > 0
```

Procure consultas lentas em `db.client.operation.duration` e nos traces, ou dê mais conexões ao pool, dentro do que o PostgreSQL permite.

### OneUptimeServerErrors

Mais de 5% das requisições que um serviço respondeu em 5 minutos foram erros 5xx, enquanto ele respondia mais de uma requisição a cada 10 segundos, por 10 minutos.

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

As causas dos erros estão nos logs e nos traces do serviço. `http.route` diz qual rota os responde.

### OneUptimeMetricsDown

O Prometheus não conseguiu coletar um pod do OneUptime por 5 minutos: ele está fora do ar, reiniciando, ou não está servindo as métricas dele, e os outros alertas não conseguem vê-lo enquanto isso.

```text title="PromQL"
up{namespace="oneuptime", job=~"oneuptime-.+-metrics"} == 0
```

Ele lê `up`, que o Prometheus registra a cada coleta, então um projeto do OneUptime não tem essa série. Lá, faça um monitor alertar quando as métricas pararem de chegar, e monitore o OneUptime de fora com um heartbeat.

## As métricas

Cada métrica que o OneUptime registra sobre si mesmo, pelo que ela mede. Os nomes são os do OpenTelemetry; na coleta, um `.` vira `_`, como em [Prometheus e Grafana](#prometheus-e-grafana). Um contador só cresce: leia a taxa dele. Um histograma conta valores em buckets: leia os percentis dele. Um gauge, e um contador up-down, é um valor como ele está agora; no formato do Prometheus, um contador up-down é um gauge.

Cada atributo guarda um de poucos valores, como o nome de uma fila ou o padrão de uma rota, nunca uma pessoa ou um registro. As exceções são `oneuptime.telemetry.ingest.dropped.count`, que indica o projeto e o filtro de descarte, e as métricas de notificação, que indicam um canal personalizado. Cada métrica também leva os atributos do próprio serviço: `service.name`, e no Kubernetes o pod, o namespace e o nó dele.

Uma métrica aparece quando o OneUptime a registra pela primeira vez: a de uma sonda só nas sondas, e a de uma tarefa quando uma tarefa roda.

This release records the tables of HTTP requests; background jobs and queues; scheduled jobs; Valkey, caches and locks; health checks, logs and faults; telemetry ingestion; probes; notifications and on-call; live updates; workflows, runbooks, the runner and AI; and sign-ins, limits, billing and integrations, but for what the note above each leaves out. It does not record the other tables yet, so their metrics, and the panels and alerts that read them, stay empty: databases. The Node.js processes table is the Node.js server's: a Rust server has no event loop or JavaScript heap to measure, so `OneUptimeEventLoopLagHigh` never fires.

### Requisições HTTP

Cada requisição que um servidor do OneUptime responde, e cada requisição que ele faz a outro servidor. `http.route` é o padrão da rota, como `/api/monitor/:id`, ou `unmatched` para uma requisição que nenhuma rota atendeu: nunca o próprio endereço. This release records the requests a server answers, and not yet those it makes to other servers: `http.client.request.count` and `http.client.request.duration`.

| Métrica | Tipo | Unidade | Atributos | O que mede |
| --- | --- | --- | --- | --- |
| `http.server.request.count` | Contador | `1` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Requisições respondidas |
| `http.server.request.duration` | Histograma | `ms` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | Quanto tempo cada requisição levou para ser respondida |
| `http.server.active_requests` | Contador up-down | `1` | `http.request.method` | Requisições sendo respondidas agora |
| `http.server.request.body.size` | Histograma | `By` | `http.request.method`, `http.route` | O tamanho do corpo de cada requisição |
| `http.server.response.body.size` | Histograma | `By` | `http.request.method`, `http.route`, `status_class` | O tamanho do corpo de cada resposta |
| `http.client.request.count` | Contador | `1` | `http.request.method`, `http.response.status_code`, `http.response.status_class`, `http.client.target`, `http.client.library` | Requisições que o OneUptime fez a outros servidores: `http.client.target` é `internal` para os próprios serviços dele, `external` para o resto |
| `http.client.request.duration` | Histograma | `ms` | `http.request.method`, `http.response.status_class`, `http.client.target`, `http.client.library` | Quanto tempo cada uma dessas requisições levou |

### Tarefas em segundo plano e filas

As tarefas que o OneUptime enfileira no PostgreSQL e roda em segundo plano: ingestão de telemetria, notificações, acionamentos de plantão, resultados de monitores e o resto. `messaging.destination.name` é a fila, e `messaging.operation.name` a tarefa.

| Métrica | Tipo | Unidade | Atributos | O que mede |
| --- | --- | --- | --- | --- |
| `worker.job.count` | Contador | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Tarefas executadas, por `outcome`: `success`, `failure`, `timeout`, ou `delayed` para uma tarefa devolvida à fila para rodar mais tarde |
| `worker.job.duration` | Histograma | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | Quanto tempo cada tarefa rodou |
| `worker.job.active` | Contador up-down | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Tarefas rodando agora |
| `worker.job.wait.duration` | Histograma | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Quanto tempo cada tarefa esperou na fila antes que um worker a iniciasse |
| `worker.job.retry.count` | Contador | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | Tarefas iniciadas de novo depois de uma tentativa que falhou |
| `worker.job.stalled.count` | Contador | `1` | `messaging.system`, `messaging.destination.name` | Tarefas cujo worker parou de renovar o bloqueio delas antes que terminassem |
| `worker.error.count` | Contador | `1` | `messaging.system`, `messaging.destination.name` | Erros do próprio worker de uma fila, como uma conexão perdida com o PostgreSQL |
| `queue.enqueue.count` | Contador | `1` | `messaging.system`, `messaging.destination.name`, `outcome` | Tarefas adicionadas a uma fila, por `outcome`: `enqueued`, `deduplicated`, ou `error` para uma que não pôde ser adicionada, como uma recusada enquanto o Valkey de filas está fora do ar |
| `queue.size` | Gauge | `1` | `messaging.system`, `messaging.destination.name`, `state` | Tarefas em cada fila agora, por `state`: `waiting`, `active`, `delayed`, `failed` e o resto |

### Tarefas agendadas

As tarefas que o OneUptime roda num agendamento, como a busca dos monitores pelas sondas, ou a limpeza de dados antigos. `cron.job` é o nome da tarefa.

| Métrica | Tipo | Unidade | Atributos | O que mede |
| --- | --- | --- | --- | --- |
| `oneuptime.cron.run.count` | Contador | `1` | `cron.job`, `cron.runner`, `outcome` | Execuções, por `outcome`: `success`, `error` ou `skipped` |
| `oneuptime.cron.run.duration` | Histograma | `ms` | `cron.job`, `cron.runner`, `outcome` | Quanto tempo cada execução levou |
| `oneuptime.cron.skipped.count` | Contador | `1` | `cron.job`, `reason` | Execuções puladas, como quando a execução anterior ainda tinha o bloqueio da tarefa |

### Bancos de dados

O próprio PostgreSQL, ClickHouse e Valkey do OneUptime. `db.system.name` indica o banco de dados, e `db.pool.role` o pool do PostgreSQL: `primary` ou `replica`.

| Métrica | Tipo | Unidade | Atributos | O que mede |
| --- | --- | --- | --- | --- |
| `db.client.operation.count` | Contador | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Consultas e comandos executados |
| `db.client.operation.duration` | Histograma | `ms` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | Quanto tempo cada um levou |
| `db.client.error.count` | Contador | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `error.type` | Consultas e operações do pool que falharam, por `error.type` |
| `db.client.slow_query.count` | Contador | `1` | `db.system.name`, `cause` | Consultas mais lentas que o limite de consulta lenta, por `cause`: o `database`, ou o próprio `event_loop` do processo |
| `db.client.lock_contention.count` | Contador | `1` | `db.system.name`, `db.response.status_code` | Tempos limite de bloqueio (55P03) e deadlocks (40P01) do PostgreSQL |
| `db.client.timeout.count` | Contador | `1` | `db.system.name`, `reason` | Consultas, e esperas por uma conexão, que excederam o tempo limite |
| `db.client.connection.count` | Gauge | `1` | `db.system.name`, `db.pool.role`, `state` | Conexões do PostgreSQL de cada pool, por `state`: `used`, `idle`, ou `pending` para uma consulta esperando por uma |
| `oneuptime.db.read_replica.read.count` | Contador | `1` | `db.system.name`, `outcome` | Leituras que a réplica de leitura atendeu, ou que ficaram no primário, por `outcome` |
| `oneuptime.db.queue_job_connections.running` | Gauge | `1` | — | Conexões do PostgreSQL que as tarefas em segundo plano ocupam agora, dentro da parte do pool que cabe a elas |
| `oneuptime.db.queue_job_connections.waiting` | Gauge | `1` | — | Tarefas em segundo plano esperando agora por uma conexão do PostgreSQL da parte que cabe a elas |

### Valkey, caches e bloqueios

This release records the reconnections to Valkey and whether it is connected, the lookups of the cache every server shares, and the locks and permits, and not yet the in-memory caches' lookups and `oneuptime.cache.eviction.count`. `oneuptime.cache.rule_set.generation.count` stays empty: a Rust server keeps no project's rules between the incidents and alerts it creates, reading them each time, so no generation of them starts.

| Métrica | Tipo | Unidade | Atributos | O que mede |
| --- | --- | --- | --- | --- |
| `oneuptime.redis.reconnect.count` | Contador | `1` | `redis.client` | Reconexões ao Valkey, por `redis.client`: `primary`, `bullmq` para as filas, `bullmq-fail-fast` para as tarefas adicionadas fora de uma tarefa de fila, que são recusadas enquanto o Valkey de filas está fora do ar, ou `job-data` para os dados que as tarefas enfileiradas leem de um Valkey de filas separado |
| `oneuptime.redis.connected` | Gauge | `1` | `redis.client` | `1` enquanto o cliente está conectado ao Valkey, `0` enquanto não está |
| `oneuptime.cache.request.count` | Contador | `1` | `cache.tier`, `outcome` | Consultas ao cache, por `cache.tier` e `outcome`: `hit`, `miss` ou `error` |
| `oneuptime.cache.eviction.count` | Contador | `1` | `cache.tier`, `reason` | Entradas que um cache em memória descartou ou recusou, por `reason` |
| `oneuptime.cache.rule_set.generation.count` | Contador | `1` | `scope`, `cause` | Vezes em que as regras guardadas dos projetos mudaram, de modo que cada processo as leu de novo |
| `oneuptime.semaphore.acquire.count` | Contador | `1` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Tentativas de obter um bloqueio ou uma permissão compartilhados pelo Valkey, por `outcome` |
| `oneuptime.semaphore.acquire.duration` | Histograma | `ms` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Quanto tempo cada tentativa levou |
| `oneuptime.semaphore.lock_lost.count` | Contador | `1` | `semaphore.kind`, `semaphore.namespace` | Bloqueios e permissões perdidos antes de serem liberados |

### Processos Node.js

Cada processo do OneUptime registra estas. No formato do Prometheus, `process.runtime.nodejs.eventloop.lag` tem um rótulo `quantile` em vez de um atributo próprio: `mean`, `p99` ou `max`.

| Métrica | Tipo | Unidade | Atributos | O que mede |
| --- | --- | --- | --- | --- |
| `process.runtime.nodejs.eventloop.lag` | Gauge | `ms` | `quantile` | Com quanto atraso o event loop executou o que estava na hora, desde a última leitura: o primeiro número a ler quando o OneUptime está lento |
| `process.runtime.nodejs.eventloop.utilization` | Gauge | `1` | — | A fração do tempo em que o event loop esteve ocupado desde a última leitura, de 0 a 1 |
| `process.runtime.nodejs.cpu.utilization` | Gauge | `1` | — | A fração de um núcleo de CPU que o processo usou desde a última leitura; acima de 1 em vários núcleos |
| `process.runtime.nodejs.memory.heap.used` | Gauge | `By` | — | Heap do JavaScript em uso |
| `process.runtime.nodejs.memory.heap.total` | Gauge | `By` | — | Heap do JavaScript alocado |
| `process.runtime.nodejs.memory.heap.limit` | Gauge | `By` | — | O máximo de heap que o processo pode usar |
| `process.runtime.nodejs.memory.heap.utilization` | Gauge | `1` | — | Heap em uso, como fração desse limite, de 0 a 1 |
| `process.runtime.nodejs.memory.rss` | Gauge | `By` | — | Toda a memória que o processo ocupa |
| `process.runtime.nodejs.memory.external` | Gauge | `By` | — | Memória de objetos fora do heap que objetos JavaScript mantêm |
| `process.runtime.nodejs.memory.array_buffers` | Gauge | `By` | — | Memória de buffers, incluindo os do próprio Node.js |
| `process.runtime.nodejs.gc.duration` | Histograma | `ms` | `gc.type` | Por quanto tempo cada coleta de lixo pausou o processo, por `gc.type` |
| `process.runtime.nodejs.active_resources` | Gauge | `1` | — | Handles e requisições que mantêm o processo rodando: sockets, timers, arquivos |
| `process.runtime.nodejs.uptime` | Gauge | `s` | — | Há quanto tempo o processo está rodando |

### Verificações de saúde, logs e falhas

This release records the answers to the status checks and the lines OneUptime logs, and not yet the errors it met: `oneuptime.fault.count`. It sends no log lines over OTLP yet, so it records none of `otel.sdk.processor.log.processed`, `otel.sdk.processor.log.queue.size` and `otel.sdk.processor.log.queue.capacity`.

| Métrica | Tipo | Unidade | Atributos | O que mede |
| --- | --- | --- | --- | --- |
| `status.check.success` | Contador | `1` | — | Respostas a `/status` |
| `status.ready.success` | Contador | `1` | — | Respostas a `/status/ready` que disseram pronto |
| `status.ready.failed` | Contador | `1` | — | Respostas a `/status/ready` que disseram não pronto |
| `status.live.success` | Contador | `1` | — | Respostas a `/status/live` que disseram vivo |
| `status.live.failed` | Contador | `1` | — | Respostas a `/status/live` que disseram não vivo |
| `status.dependency.check.count` | Contador | `1` | `dependency`, `outcome` | Respostas a `/status/database`, `/status/analytics-database` e `/status/global-cache`, por `dependency` e `outcome` |
| `oneuptime.log.count` | Contador | `1` | `severity` | Linhas que o OneUptime registrou em log, por `severity` |
| `oneuptime.fault.count` | Contador | `1` | `error.class`, `error.type` | Erros que o OneUptime encontrou, por `error.class` e `error.type`, incluindo os mantidos fora da lista de Problemas dele |
| `otel.sdk.processor.log.processed` | Contador | `1` | `error.type` | Linhas de log enviadas por OTLP; `error.type` diz `queue_full` ou `export_failed` para as perdidas |
| `otel.sdk.processor.log.queue.size` | Gauge | `1` | — | Linhas de log esperando para ser enviadas |
| `otel.sdk.processor.log.queue.capacity` | Gauge | `1` | — | O máximo de linhas que essa fila guarda antes de descartar as novas |

### Ingestão de telemetria

Os logs, as métricas, os traces e o resto que o OneUptime recebe para os projetos dele. `telemetry.signal` é o tipo, como `logs` ou `traces`, e `telemetry.surface` como chegou: OTLP, um endpoint compatível, um upload. This release records the requests each route and protocol takes in, the MQTT clients connected, the records kept and dropped, the rows written to ClickHouse, the batches the write-ahead log hands on and what it holds, and the telemetry writer's work; decoded sizes are those of OTLP's own payloads, over HTTP and gRPC. Of the requests and batches refused, it counts those refused for their key, a budget or the telemetry queue, those over OTLP's size, the publishes MQTT drops, those answered while ingestion is switched off and the batches ClickHouse refuses once they were taken in. The rows waiting to be written are those still in memory: once in the write-ahead log on disk, they are counted in the bytes waiting until ClickHouse has them. A Rust server decodes each payload while it answers its request and keeps none waiting in a queue, so it records none of `oneuptime.telemetry.body_store.operation.count`, `oneuptime.telemetry.body_store.operation.duration`, `oneuptime.telemetry.body_store.bytes`, `oneuptime.telemetry.decode_budget.wait.duration`, `oneuptime.telemetry.decode_budget.inflight_bytes` and `oneuptime.telemetry.decode_budget.waiting`. It refuses a write when its buffer is full rather than holding it, so it records no `oneuptime.telemetry.fanin.capacity_waiters`, and it keeps no address or user a scrub rule hid for Security Events, so it records neither `oneuptime.security.address_vault.write.count` nor `oneuptime.security.user_vault.write.count`.

| Métrica | Tipo | Unidade | Atributos | O que mede |
| --- | --- | --- | --- | --- |
| `telemetry.ingest.request.count` | Contador | `1` | `telemetry.signal`, `telemetry.surface`, `outcome`, `drop.reason` | Requisições de ingestão, por `outcome`: `accepted`, `rejected` ou `error` |
| `telemetry.ingest.request.duration` | Histograma | `ms` | `telemetry.signal`, `telemetry.surface`, `outcome` | Quanto tempo cada requisição levou para ser respondida |
| `telemetry.ingest.request.payload.size` | Histograma | `By` | `telemetry.signal`, `telemetry.surface` | O tamanho do corpo de cada requisição como chegou, antes de ser descompactado |
| `telemetry.ingest.bytes` | Contador | `By` | `telemetry.signal`, `telemetry.surface` | Bytes recebidos, antes de serem descompactados |
| `telemetry.ingest.decoded.bytes` | Contador | `By` | `telemetry.signal` | Bytes lidos, depois de descompactados e decodificados |
| `telemetry.ingest.decoded.size` | Histograma | `By` | `telemetry.signal` | O tamanho de cada payload, depois de descompactado e decodificado |
| `telemetry.ingest.records` | Contador | `1` | `telemetry.signal` | Registros recebidos: linhas de log, spans, pontos de métricas e o resto |
| `telemetry.ingest.persisted.rows` | Contador | `1` | `db.collection.name` | Linhas gravadas no ClickHouse, por `db.collection.name`, a tabela |
| `telemetry.ingest.persisted.bytes` | Contador | `By` | `db.collection.name` | Bytes gravados no ClickHouse |
| `telemetry.ingest.rejected.count` | Contador | `1` | `telemetry.signal`, `telemetry.surface`, `reason` | Requisições e lotes recusados, rejeitados por sobrecarga ou descartados antes de serem armazenados, por `reason` |
| `oneuptime.telemetry.ingest.dropped.count` | Contador | `1` | `telemetry.signal`, `oneuptime.drop_filter.action`, `oneuptime.project.id`, `oneuptime.drop_filter.id` | Registros que os filtros de descarte de um projeto descartaram, por projeto e filtro: uma série para cada filtro que descarta |
| `oneuptime.telemetry.mqtt.active_connections` | Contador up-down | `1` | — | Clientes MQTT conectados agora |
| `oneuptime.telemetry.fanin.flush.count` | Contador | `1` | `db.collection.name`, `outcome` | Lotes gravados no ClickHouse, ou entregues ao gravador de telemetria, por `outcome` |
| `oneuptime.telemetry.fanin.flush.duration` | Histograma | `ms` | `db.collection.name`, `outcome` | Quanto tempo cada lote levou para ser gravado |
| `oneuptime.telemetry.fanin.batch.rows` | Histograma | `1` | `db.collection.name` | Linhas em cada lote |
| `oneuptime.telemetry.fanin.batch.bytes` | Histograma | `By` | `db.collection.name` | O tamanho de cada lote |
| `oneuptime.telemetry.fanin.retry.count` | Contador | `1` | `db.collection.name`, `oneuptime.fanin.held` | Lotes gravados de novo depois de uma falha passageira |
| `oneuptime.telemetry.fanin.too_many_partitions.rows` | Contador | `1` | `db.collection.name` | Linhas que o ClickHouse recusou por caírem em partições demais, gravadas de novo uma a uma |
| `oneuptime.telemetry.fanin.buffered_rows` | Gauge | `1` | `db.collection.name` | Linhas esperando agora para ser gravadas |
| `oneuptime.telemetry.fanin.pending_bytes` | Gauge | `By` | — | Bytes esperando agora, ou sendo gravados |
| `oneuptime.telemetry.fanin.active_inserts` | Gauge | `1` | — | Lotes sendo gravados agora |
| `oneuptime.telemetry.fanin.capacity_waiters` | Gauge | `1` | — | Gravações esperando agora por espaço no buffer |
| `oneuptime.telemetry.writer.request.count` | Contador | `1` | `db.collection.name`, `outcome` | Lotes que o gravador de telemetria recebeu, por `outcome` |
| `oneuptime.telemetry.writer.request.duration` | Histograma | `ms` | `db.collection.name`, `outcome` | Quanto tempo ele levou com cada um |
| `oneuptime.telemetry.writer.shed.count` | Contador | `1` | — | Lotes que o gravador de telemetria recusou com 429, por estar cheio |
| `oneuptime.telemetry.writer.forward.bytes` | Contador | `By` | `db.collection.name`, `encoding` | Bytes que os outros pods enviaram ao gravador de telemetria, por `encoding`: `raw` ou `gzip` |
| `oneuptime.telemetry.writer.forward.splits.count` | Contador | `1` | `db.collection.name` | Lotes grandes demais para o gravador de telemetria, divididos em dois |
| `oneuptime.telemetry.writer.inflight` | Gauge | `1` | — | Lotes que o gravador de telemetria está gravando agora |
| `oneuptime.telemetry.writer.inflight_bytes` | Gauge | `By` | — | Bytes que ele está gravando agora |
| `oneuptime.telemetry.body_store.operation.count` | Contador | `1` | `operation`, `outcome` | Payloads armazenados, lidos e excluídos enquanto esperam numa fila, por `operation` e `outcome` |
| `oneuptime.telemetry.body_store.operation.duration` | Histograma | `ms` | `operation` | Quanto tempo cada um levou |
| `oneuptime.telemetry.body_store.bytes` | Contador | `By` | `operation` | Bytes armazenados e lidos, por `operation` |
| `oneuptime.telemetry.decode_budget.wait.duration` | Histograma | `ms` | — | Quanto tempo uma tarefa esperou por memória para decodificar o payload dela |
| `oneuptime.telemetry.decode_budget.inflight_bytes` | Gauge | `By` | — | Memória que os payloads sendo decodificados ocupam agora |
| `oneuptime.telemetry.decode_budget.waiting` | Gauge | `1` | — | Tarefas esperando agora por essa memória |
| `oneuptime.security.address_vault.write.count` | Contador | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.address_vault.outcome` | Endereços que uma regra de mascaramento ocultou e que foram guardados para Eventos de segurança, por resultado |
| `oneuptime.security.user_vault.write.count` | Contador | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.user_vault.outcome` | Usuários que uma regra de mascaramento ocultou e que foram guardados para Eventos de segurança, por resultado |

### Sondas

As sondas registram estas, exceto as métricas `probe.scheduling.*`, `probe.dispatch.lag` e `probe.monitor_test.wait`, que os servidores `app` que entregam o trabalho às sondas registram.

| Métrica | Tipo | Unidade | Atributos | O que mede |
| --- | --- | --- | --- | --- |
| `probe.monitor.check.count` | Contador | `1` | `monitor.type`, `outcome` | Verificações de monitores executadas, por `monitor.type` e `outcome` |
| `probe.monitor.check.duration` | Histograma | `ms` | `monitor.type`, `outcome` | Quanto tempo cada verificação levou |
| `probe.monitor.check.overlap.count` | Contador | `1` | `monitor.type`, `outcome` | Monitores entregues de novo enquanto uma verificação deles ainda rodava, por `outcome`: `deferred` ou `superseded` |
| `probe.network_device.poll.count` | Contador | `1` | `poll_mode`, `outcome` | Consultas a dispositivos de rede, por `poll_mode` (`ping` ou `snmp`) e `outcome` |
| `probe.network_device.poll.duration` | Histograma | `ms` | `poll_mode`, `outcome` | Quanto tempo cada consulta levou |
| `probe.network_device.poll.slots.in_use` | Gauge | `1` | — | Consultas a dispositivos de rede rodando agora |
| `probe.network_device.poll.slots.capacity` | Gauge | `1` | — | O máximo que pode rodar ao mesmo tempo (`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`) |
| `probe.network_device.poll.slots.waiting` | Gauge | `1` | — | Consultas esperando agora por uma vaga |
| `probe.certificate_revocation.cache.lookup.count` | Contador | `1` | `cache`, `result` | Consultas aos caches de revogação de certificados, por `cache` (`ocsp` ou `crl`) e `result` |
| `probe.certificate_revocation.crl_cache.size` | Gauge | `1` | — | Listas de revogação de certificados guardadas agora |
| `probe.certificate_revocation.crl_cache.bytes` | Gauge | `By` | — | A memória que elas ocupam, limitada por `PROBE_CRL_CACHE_MAX_MB` |
| `probe.ingest.batch.count` | Contador | `1` | `outcome` | Lotes de resultados de verificações enviados ao OneUptime, por `outcome` |
| `probe.ingest.batch.duration` | Histograma | `ms` | `outcome` | Quanto tempo cada lote levou para ser enviado |
| `probe.ingest.batch.size` | Histograma | `1` | `outcome` | Resultados de verificações em cada lote |
| `probe.ingest.batch.bytes` | Contador | `By` | `outcome` | Bytes enviados |
| `probe.ingest.dropped.count` | Contador | `1` | `reason` | Resultados de verificações recusados ou nunca entregues, por `reason` |
| `probe.ingest.queue.size` | Gauge | `1` | — | Resultados de verificações esperando agora para ser enviados |
| `probe.ingest.queue.bytes` | Gauge | `By` | — | Bytes esperando agora |
| `probe.network_device.ingest.batch.count` | Contador | `1` | `outcome` | Lotes de resultados de consultas enviados ao OneUptime, por `outcome` |
| `probe.network_device.ingest.batch.duration` | Histograma | `ms` | `outcome` | Quanto tempo cada lote levou para ser enviado |
| `probe.network_device.ingest.batch.size` | Histograma | `1` | `outcome` | Resultados de consultas em cada lote |
| `probe.network_device.ingest.batch.bytes` | Contador | `By` | `outcome` | Bytes enviados |
| `probe.network_device.ingest.dropped.count` | Contador | `1` | `reason` | Resultados de consultas recusados ou nunca entregues, por `reason` |
| `probe.network_device.ingest.queue.size` | Gauge | `1` | — | Resultados de consultas esperando agora para ser enviados |
| `probe.network_device.ingest.queue.bytes` | Gauge | `By` | — | Bytes esperando agora |
| `probe.synthetic.slots.running` | Gauge | `1` | — | Verificações de monitores sintéticos rodando agora |
| `probe.synthetic.slots.waiting` | Gauge | `1` | — | Verificações de monitores sintéticos esperando agora por uma vaga |
| `probe.synthetic.rejected.count` | Contador | `1` | `reason` | Verificações de monitores sintéticos recusadas por a fila estar cheia |
| `probe.traceroute.skipped.count` | Contador | `1` | — | Traceroutes depois de uma verificação que falhou, pulados por já haver muitos rodando |
| `probe.scheduling.waiting` | Gauge | `1` | `lane` | Pedidos de trabalho das sondas esperando agora por uma vaga neste servidor `app`, por `lane`: `work` ou `monitor-tests` |
| `probe.scheduling.running` | Gauge | `1` | `lane` | Pedidos de trabalho das sondas rodando agora neste servidor `app` |
| `probe.scheduling.slot_wait` | Histograma | `ms` | `lane` | Quanto tempo cada pedido de uma sonda esperou por uma vaga |
| `probe.scheduling.refused.count` | Contador | `1` | `lane`, `reason` | Pedidos das sondas respondidos como ocupado, por `reason`: `queue-full` ou `waited-too-long` |
| `probe.scheduling.reconnect.count` | Contador | `1` | `lane` | Respostas que pediram a uma sonda que se reconectasse porque havia pedidos esperando por uma vaga neste servidor `app`, para que os próximos pedidos dela possam chegar a um servidor com espaço, por `lane` |
| `probe.dispatch.lag` | Histograma | `ms` | — | Com quanto atraso cada monitor foi entregue à sonda dele, depois da hora prevista: um intervalo inteiro ou mais é uma verificação pulada |
| `probe.monitor_test.wait` | Histograma | `ms` | — | Quanto tempo cada execução de Testar monitor esperou por uma sonda |

### Notificações e plantão

O que cada métrica `notification.*` conta, e os valores dos atributos dela, estão em [Métricas de entrega de notificações](/docs/self-hosted/notification-delivery-metrics).

This release records the incidents, alerts and episodes that call for notifications, the notifications handed to providers and how the providers said they ended, the on-call policies that could not start and the maintenance events that could not move on time, the on-call shift reminders and calendar feeds, and not yet how long after their trigger or the time they were due they went out: `notification.time_to_send` and `notification.send.lag`. `oneuptime.create_chain.unfinished_at_shutdown.count` stays empty: before a Rust server answers a create, it has run the record's rules, written its on-call policies' runs and queued the job that opens its channels, which runs even if that server stops, so nothing a create sets off is lost when a server stops. A post into a Slack, Microsoft Teams, Mattermost or Matrix channel is counted but not timed, and an on-call page sent to a custom channel does not say which channel it went to.

| Métrica | Tipo | Unidade | Atributos | O que mede |
| --- | --- | --- | --- | --- |
| `notification.trigger.count` | Contador | `1` | `notification.trigger.type`, `notification.trigger.source`, `monitor.type` | Incidentes, alertas e episódios criados que notificam pessoas |
| `notification.send.count` | Contador | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Notificações entregues a um provedor, por `outcome`: `success`, `failure` ou `not_sent` |
| `notification.send.duration` | Histograma | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | Quanto tempo o provedor levou para aceitar cada uma |
| `notification.time_to_send` | Histograma | `ms` | `notification.channel`, `notification.page.start`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Quanto tempo depois do seu gatilho um acionamento de plantão chegou ao seu provedor |
| `notification.send.lag` | Histograma | `ms` | `notification.channel`, `notification.schedule`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | Quanto tempo depois do seu vencimento uma notificação enviada mais tarde chegou ao seu provedor |
| `notification.delivery.count` | Contador | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Como terminaram as notificações que os provedores aceitaram, como eles informam |
| `notification.delivery.duration` | Histograma | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | Quanto tempo depois de o seu provedor aceitá-la cada uma terminou |
| `oneuptime.on_call.policy_start.failure.count` | Contador | `1` | `on_call.page.role`, `notification.trigger.type` | Políticas de plantão que um novo incidente, alerta ou episódio deveria acionar e que não puderam começar, então ninguém foi acionado |
| `oneuptime.create_chain.unfinished_at_shutdown.count` | Contador | `1` | `notification.trigger.type` | Incidentes, alertas e episódios cujas regras, acionamentos e canais ainda rodavam quando um servidor parou |
| `oneuptime.scheduled_maintenance.state_change.failure.count` | Contador | `1` | `scheduled_maintenance.state_change` | Eventos de manutenção que não puderam começar ou terminar no horário; cada um é tentado de novo |
| `oncall_shift_reminders` | Contador | `1` | `oneuptime.oncall_shift_reminder.outcome` | Lembretes de turno de plantão e avisos de mudança, por resultado |
| `oncall_calendar_render_duration_ms` | Histograma | `ms` | `oneuptime.oncall_calendar.feed_kind` | Quanto tempo um feed de calendário de plantão levou para ser montado |
| `oncall_calendar_render_events` | Histograma | `1` | `oneuptime.oncall_calendar.feed_kind` | Eventos em cada feed de calendário montado |

### Atualizações ao vivo

As páginas que as pessoas têm abertas acompanham os registros que mostram por meio de atualizações ao vivo.

This release records the pages connected and what they follow, the requests to follow records, the connections by transport, the changes queued, told and dropped, and how long a write waited to learn who could read its records before it. `oneuptime.realtime.cluster.rpc.duration` and `oneuptime.realtime.cluster.rpc.timeout.count` stay empty: a Rust server does not look for the pages listening on the other servers. It sends each change to them all, and each tells its own pages; before a write that may take a record away from someone, it asks them all who among their own pages could read it.

| Métrica | Tipo | Unidade | Atributos | O que mede |
| --- | --- | --- | --- | --- |
| `oneuptime.realtime.connections.active` | Gauge | `1` | — | Navegadores conectados agora |
| `oneuptime.realtime.rooms.active` | Gauge | `1` | — | Tipos de registros que eles acompanham agora |
| `oneuptime.realtime.pending_events` | Gauge | `1` | — | Mudanças esperando agora para ser enviadas |
| `oneuptime.realtime.join.count` | Contador | `1` | `oneuptime.realtime.outcome` | Pedidos para acompanhar registros, por resultado |
| `oneuptime.realtime.connection.count` | Contador | `1` | `oneuptime.realtime.transport` | Conexões de atualizações ao vivo, pelo transporte em que foram abertas (`websocket`, `polling`), e as de long-polling que passaram para WebSocket (`upgraded`) |
| `oneuptime.realtime.event.count` | Contador | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Mudanças enfileiradas, enviadas ou descartadas, por tabela, tipo de mudança e resultado |
| `oneuptime.realtime.cluster.rpc.duration` | Histograma | `ms` | `oneuptime.realtime.outcome` | Quanto tempo os servidores levaram para saber uns pelos outros quem acompanha uma mudança |
| `oneuptime.realtime.cluster.rpc.timeout.count` | Contador | `1` | — | Dessas, as que excederam o tempo limite |
| `oneuptime.realtime.before_write.decision.duration` | Histograma | `ms` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | Quanto tempo uma mudança esperou para saber quem pode ler os registros que ela toca |
| `oneuptime.realtime.before_write.decision.skipped.count` | Contador | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type` | Mudanças para as quais não foi preciso verificar a leitura de ninguém |

### Fluxos de trabalho, runbooks, o runner e IA

This release records the workflow runs and components, the runbook runs and steps, the calls to AI models and the tools OneUptime AI and its MCP server ran, and not yet the jobs a runner ran, which a runner records itself: `oneuptime.runner.job.count`, `oneuptime.runner.job.duration` and `oneuptime.runner.job.active`.

| Métrica | Tipo | Unidade | Atributos | O que mede |
| --- | --- | --- | --- | --- |
| `oneuptime.workflow.run.count` | Contador | `1` | `outcome`, `mode` | Execuções de fluxos de trabalho, por `outcome` e `mode` |
| `oneuptime.workflow.run.duration` | Histograma | `ms` | `outcome`, `mode` | Quanto tempo cada execução levou |
| `oneuptime.workflow.component.count` | Contador | `1` | `workflow.component.id`, `outcome` | Componentes de fluxos de trabalho executados, por `workflow.component.id` e `outcome` |
| `oneuptime.workflow.component.duration` | Histograma | `ms` | `workflow.component.id`, `outcome` | Quanto tempo cada um levou |
| `oneuptime.runbook.execution.count` | Contador | `1` | `outcome` | Execuções de runbooks, por `outcome` |
| `oneuptime.runbook.execution.duration` | Histograma | `ms` | `outcome` | Quanto tempo cada uma levou |
| `oneuptime.runbook.step.count` | Contador | `1` | `runbook.step.type`, `outcome` | Passos de runbooks executados, por `runbook.step.type` e `outcome` |
| `oneuptime.runbook.step.duration` | Histograma | `ms` | `runbook.step.type`, `outcome` | Quanto tempo cada passo levou |
| `oneuptime.runner.job.count` | Contador | `1` | `job.kind`, `job.subtype`, `outcome` | Tarefas que um runner executou, por `job.kind` (`runbook` ou `code_fix`) e `outcome` |
| `oneuptime.runner.job.duration` | Histograma | `ms` | `job.kind`, `job.subtype`, `outcome` | Quanto tempo cada tarefa levou |
| `oneuptime.runner.job.active` | Contador up-down | `1` | `job.kind` | Tarefas rodando agora num runner |
| `gen_ai.client.operation.count` | Contador | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Chamadas a um modelo de IA, por provedor, modelo e `outcome` |
| `gen_ai.client.operation.duration` | Histograma | `ms` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | Quanto tempo cada chamada levou |
| `gen_ai.client.token.usage` | Contador | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.token.type` | Tokens usados, por provedor, modelo e `gen_ai.token.type` |
| `oneuptime.ai.tool.call.count` | Contador | `1` | `ai.tool.name`, `outcome` | Ferramentas que o OneUptime AI executou, por `ai.tool.name` e `outcome` |
| `oneuptime.ai.tool.call.duration` | Histograma | `ms` | `ai.tool.name`, `outcome` | Quanto tempo cada uma levou |
| `oneuptime.mcp.tool.call.count` | Contador | `1` | `mcp.tool.name`, `outcome` | Chamadas de ferramentas que o servidor MCP do OneUptime respondeu, por `mcp.tool.name` e `outcome` |
| `oneuptime.mcp.tool.call.duration` | Histograma | `ms` | `mcp.tool.name`, `outcome` | Quanto tempo cada uma levou |

### Logins, limites, cobrança e integrações

This release records the sign-in attempts, the requests the rate limits refused and the integrations a minute's run left due for a read, and not yet `oneuptime.license.sync.count`, `oneuptime.billing.webhook.count`, `oneuptime.billing.metered_report.count`, `oneuptime.billing.metered_report.pass.count`, `oneuptime.billing.metered_report.pass.duration`, `oneuptime.billing.metered_report.pass.projects_left` and `oneuptime.marketplace.usage_report.count`.

| Métrica | Tipo | Unidade | Atributos | O que mede |
| --- | --- | --- | --- | --- |
| `oneuptime.auth.attempt.count` | Contador | `1` | `auth.method`, `outcome` | Tentativas de login, por `auth.method` e `outcome` |
| `oneuptime.rate_limit.rejected.count` | Contador | `1` | `rate_limit.scope`, `rate_limit.granularity` | Requisições recusadas por um limite de taxa, por `rate_limit.scope` |
| `oneuptime.rate_limit.unavailable.count` | Contador | `1` | — | Verificações de limite de taxa que não puderam rodar, por o Valkey não responder |
| `oneuptime.connection_read.due_unclaimed` | Histograma | `1` | `connection.kind`, `reason` | Integrações com uma leitura agendada pendente que a execução de um minuto deixou para a seguinte, por `connection.kind` e `reason` |
| `oneuptime.license.sync.count` | Contador | `1` | `outcome` | Verificações da licença Enterprise, por `outcome` |
| `oneuptime.billing.webhook.count` | Contador | `1` | `billing.event.type`, `outcome` | Eventos do provedor de cobrança tratados, por `billing.event.type` e `outcome` |
| `oneuptime.billing.metered_report.count` | Contador | `1` | `billing.product`, `outcome` | Relatórios de uso enviados à cobrança, por `billing.product` e `outcome` |
| `oneuptime.billing.metered_report.pass.count` | Contador | `1` | `event` | Passagens do relatório diário de uso por todos os projetos, por `event`: `started` ou `finished` |
| `oneuptime.billing.metered_report.pass.duration` | Histograma | `s` | — | Quanto tempo uma passagem levou |
| `oneuptime.billing.metered_report.pass.projects_left` | Gauge | `1` | — | Projetos que a passagem em andamento ainda tem a informar |
| `oneuptime.marketplace.usage_report.count` | Contador | `1` | `marketplace.provider`, `outcome` | Relatórios de uso enviados a um marketplace de nuvem, por `marketplace.provider` e `outcome` |

## Solução de problemas

:::details Nada chega
Verifique se o endpoint e os cabeçalhos, ou `none`, estão ambos definidos, e, no Docker Compose, se a opção `DISABLE_TELEMETRY_FOR_*` de cada serviço é `false`. Depois reinicie o OneUptime. Ao iniciar, ele registra um aviso quando não consegue ler um cabeçalho, ou quando não envia nada, e diz por quê.
:::

:::details Monitorar este OneUptime está ativado, e nada chega
A página dela no Admin Dashboard diz por quê quando consegue saber: o ambiente indica um endpoint próprio, para o qual os serviços enviam em vez disso; `DISABLE_TELEMETRY_INGESTION` é `true`, então este servidor não recebe telemetria; ou a chave de ingestão do projeto foi excluída, desativada ou expirou, e desativar e ativar a opção de novo cria uma nova. Uma sonda global começa a enviar no próximo check-in dela com o OneUptime, em até um minuto.
:::

:::details A porta de métricas não responde
O OneUptime registra, ao iniciar, uma linha que diz por quê: a configuração não é uma porta, outro processo ocupa a porta, ou a telemetria do próprio serviço está desativada. No Docker Compose a porta não é publicada: colete-a pela rede Docker do OneUptime, e a de uma sonda em `127.0.0.1` do servidor dela.
:::

:::details Nenhum ServiceMonitor ou PrometheusRule foi criado
O cluster não tem os CRDs do Prometheus Operator, e as notas que o `helm install` imprimiu dizem isso. Instale o Prometheus Operator, que o kube-prometheus-stack instala, depois execute `helm upgrade` de novo.
:::

:::details O Prometheus não coleta o ServiceMonitor
O seu Prometheus escolhe ServiceMonitors e regras pelos rótulos deles. Coloque o rótulo dele em `metrics.serviceMonitor.labels` e `metrics.prometheusRule.labels`, como `release: kube-prometheus-stack`.
:::

:::details Uma contagem só cresce num projeto do OneUptime
As métricas chegam como totais acumulados. Defina a temporalidade das métricas como `delta`, como em [Um projeto do OneUptime](#um-projeto-do-oneuptime).
:::

## Próximos passos

:::cards
- [Métricas de entrega de notificações](/docs/self-hosted/notification-delivery-metrics): O que as métricas de notificação contam, e SLOs para definir sobre elas.
- [PromQL](/docs/telemetry/promql): Faça gráficos e consultas de qualquer uma destas métricas num projeto.
- [Monitor de métricas](/docs/monitor/metrics-monitor): Alerte sobre qualquer uma delas.
- [Arquitetura](/docs/self-hosted/architecture): Os serviços de onde elas vêm.
:::
