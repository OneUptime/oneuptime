# OneUptime の監視

OneUptime は、動作しながら自身の状態を記録します。応答するリクエスト、キューに入れて実行するジョブ、データベース、イベントループ、取り込むテレメトリ、送信する通知と、同じ処理のトレースとログです。これらを OneUptime のプロジェクト、OpenTelemetry Collector、Datadog、または Prometheus と Grafana に送れば、OneUptime を頼りにしている人たちより先に、遅いキューや失敗しているジョブに気づけます。

:::cards
- [この OneUptime に送る](#この-oneuptime-に送る): Admin Dashboard のスイッチ一つで、プロジェクト、ダッシュボード、アラートが用意されます。
- [オンにする](#オンにする): エクスポーターの設定と、Docker Compose の各サービスのスイッチ。
- [送信先](#送信先): OneUptime のプロジェクト、コレクター、Datadog、Prometheus。
- [最初に設定するアラート](#最初に設定するアラート): 七つのアラートと、それぞれのクエリ。
- [メトリクス](#メトリクス): すべてのメトリクスと、その単位と属性。
:::

## 仕組み

```mermaid title="二つの送り方"
flowchart TB
    oneuptime["OneUptime のサービス:<br/>app、worker、プローブ、Runner"]
    otlp["OTLP over HTTP:<br/>トレース、メトリクス、ログ"]
    scrape["各サービスのポートの<br/>/metrics"]
    backend["OneUptime のプロジェクト、<br/>コレクター、Datadog、<br/>Prometheus"]
    prometheus["Prometheus、<br/>次に Grafana"]
    oneuptime -->|"送信"| otlp
    otlp --> backend
    oneuptime -->|"提供"| scrape
    prometheus -->|"スクレイプ"| scrape
```

OneUptime は、トレース、メトリクス、ログを OTLP で設定したエンドポイントに送り、同じメトリクスを、Prometheus がスクレイプできるように Prometheus の形式で提供することもできます。どちらか一方でも、両方でも使えます。どちらも同じメトリクスを読み取ります。

## 始める前に

- **できれば別の OneUptime に送る。** OneUptime Cloud や二つ目のインストールなら、このインストールが遅いときや停止しているときも知らせ続けます。 [この OneUptime に送る](#この-oneuptime-に送る) で設定するように自分自身を監視するインストールは、停止すると誰にも知らせなくなり、過負荷のときは自身のテレメトリが負荷を増やします。
- **自分自身に送るときは、ログレベルを INFO のままにする。** DEBUG では OneUptime はテレメトリを取り込むたびにログを書くため、自分自身に送るログがさらにログを生み、それがまたログを生みます。Admin Dashboard のスイッチは、送るログを INFO 以上に保ちます。この OneUptime を指す自前のエンドポイントを使う場合は、`config.env` の `LOG_LEVEL`、または Helm チャートの `logLevel` を `INFO` 以上のままにしてください。
- **外からも見守る。** 自身のテレメトリは、OneUptime が止まると一緒に止まります。Docker Compose では `SELF_HEARTBEAT_URL`、Helm チャートでは `selfMonitoring.heartbeatUrl` で OneUptime Cloud にハートビートを送らせれば、止まったときに知ることができます。方法は、 [Docker Compose](/docs/installation/docker-compose) と [Kubernetes と Helm](/docs/installation/kubernetes) のガイドの「OneUptime を外から見守る」で説明しています。

## この OneUptime に送る

セルフホストの OneUptime では、スイッチ一つで、`config.env` や Helm の values を変更することも再起動することもなく、テレメトリを専用のプロジェクトに送れます。マスター管理者が **Admin Dashboard → 設定 → サーバー → この OneUptime を監視** を開き (これは **OneUptime のヘルス** の下部にある **OneUptime を監視** の行からも開けます)、 **OneUptime 自身のテレメトリを送信** をオンにします。すると次のものが作られます。以前に作ったものがあれば、それが再び使われます:

- プロジェクト **OneUptime (this instance)**。オンにしたマスター管理者が所有します。
- その中のサーバー用の [取り込みキー](/docs/telemetry/ingestion-keys)。OneUptime のサービスはこれを使って送信します。
- ダッシュボード **OneUptime**: ルートごとのリクエストと 5xx の応答、各キューで待っているジョブ、データベースの接続、取り込みにかかった時間と拒否した量、各サービスのイベントループとメモリ、送信した通知と失敗した通知。
- [以下のアラート](#最初に設定するアラート) それぞれの [メトリクス モニター](/docs/monitor/metrics-monitor)。ただし、Prometheus だけが記録する系列を読む `OneUptimeMetricsDown` は除きます。どれもアラートを作成します。

一分以内に、OneUptime のすべてのサーバープロセスがメトリクス、トレース、ログをサービス `api` としてそこに送り始め、各グローバルプローブも次のチェックインで `probe` として送り始めます。ページには、届いたサービスが、最後に受信した日時とともに一覧表示されます。プロジェクトのプローブ、Runner、ingress はそこに何も送りません。

オンの間は:

- **サービス自身のスイッチは効かなくなる。** `DISABLE_TELEMETRY_FOR_APP` や `DISABLE_TELEMETRY_FOR_PROBE` が `true`、または Helm チャートの `disableTelemetryCollection` が `true` でも、サーバーとグローバルプローブのテレメトリは止まらなくなります。
- **自前のエンドポイントが優先される。** 環境で `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` や `openTelemetryExporter.endpoint` によってエンドポイントを指定しているサービスは、これまでどおりそこに送り、このプロジェクトには送りません。ページにそう表示されます。
- **自分自身で増幅しない。** 送るログは、`LOG_LEVEL` の値にかかわらず INFO で止まります。自身のテレメトリを取り込むリクエストは、トレースもされず、DEBUG でログに書かれることもありません。送るものにはすべて、`true` に設定したリソース属性 `oneuptime.self` が付きます。

スイッチをオフにすると、一分以内にすべてのサービスが送信を止めます。プロジェクト、そのダッシュボード、モニター、そのデータは残り、もう一度オンにすると同じプロジェクトに送ります。削除したダッシュボードやモニターは作り直されません。削除されたプロジェクトはすべての中身とともに作り直され、削除された、無効にされた、または期限切れになったキーは置き換えられます。

プロジェクトは監視対象の OneUptime 上にあるため、OneUptime が止まると静かになります。 [始める前に](#始める前に) にあるように、別の OneUptime へのハートビートも続けてください。ページには、そのハートビートに応答があるかどうかが表示されます。OneUptime Cloud にはこのスイッチはありません。専属のチームが監視しているからです。

## オンにする

OneUptime を、OTLP over HTTP を受け付けるエンドポイントに向けます:

:::tabs
@tab Kubernetes
```yaml
openTelemetryExporter:
  endpoint: https://oneuptime.example.com/otlp
  headers: x-oneuptime-token=YOUR_INGESTION_KEY
```
OneUptime のコードを実行するすべての Pod がこれを送ります。`app`、`worker`、プローブ、`nginx`、グローバル Runner などです。`disableTelemetryCollection` が `true` のワークロードは何も送りません。既定ではどれも `false` です。
@tab Docker Compose
```bash
OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT=https://oneuptime.example.com/otlp
OPENTELEMETRY_EXPORTER_OTLP_HEADERS=x-oneuptime-token=YOUR_INGESTION_KEY
DISABLE_TELEMETRY_FOR_APP=false
DISABLE_TELEMETRY_FOR_PROBE=false
DISABLE_TELEMETRY_FOR_RUNNER=false
DISABLE_TELEMETRY_FOR_INGRESS=false
```
`config.env` で設定してから、`npm start` を実行します。各サービスには専用のスイッチがあり、`config.example.env` ではどれも `true` なので、スイッチを `false` にするまでサービスは何も送りません。
:::

| スイッチ | 対象の Docker Compose サービス |
| --- | --- |
| `DISABLE_TELEMETRY_FOR_APP` | `app` と、`docker-compose.scale.yml` が追加する `worker`、`critical-worker`、`telemetry-writer` |
| `DISABLE_TELEMETRY_FOR_PROBE` | `probe-1` と `probe-2` |
| `DISABLE_TELEMETRY_FOR_RUNNER` | Runbook とコードの修正を実行する `global-runner` |
| `DISABLE_TELEMETRY_FOR_INGRESS` | OneUptime の前段にある nginx、`ingress` |

OneUptime は、エンドポイントに `/v1/traces`、`/v1/metrics`、`/v1/logs` を自分で付け加えます。ヘッダーがないと何も送りません。各ヘッダーを `name=value` の形で書き、複数ある場合は `;` で区切ります。OpenTelemetry Collector、Datadog Agent、Prometheus など、ヘッダーを求めないコレクターの場合は、ヘッダーを `none` に設定します。起動時、何も送らない場合は OneUptime が警告をログに書き、その理由を伝えます。

### 設定

| Docker Compose (`config.env`) | Helm チャート | 内容 |
| --- | --- | --- |
| `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` | `openTelemetryExporter.endpoint` | OTLP over HTTP でトレース、メトリクス、ログを送る先 |
| `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` | `openTelemetryExporter.headers` | 送るときに付けるヘッダー、または `none` |
| — | `openTelemetryExporter.existingSecret.name` | ヘッダーを保持する自前の Secret。Pod の spec にヘッダーを書かずに済みます |
| `OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY` | `openTelemetryExporter.metricsTemporality` | OneUptime のプロジェクトには `delta`。Prometheus とほとんどのバックエンドには空 (累計値) |
| `OPENTELEMETRY_TRACES_SAMPLE_RATIO` | `openTelemetryExporter.tracesSampleRatio` | トレースを送るリクエスト、ジョブ、スケジュール実行の割合。`0` から `1` まで |
| `OPENTELEMETRY_PROMETHEUS_PORT` | `metrics.prometheus.port` | Prometheus エンドポイントのポート。 [Prometheus と Grafana](#prometheus-と-grafana) を参照 |

## 送信先

### OneUptime のプロジェクト

`https://oneuptime.com/otlp` をエンドポイントとして OneUptime Cloud 上のプロジェクトに、または自前の二つ目のインストール上のプロジェクトに送ります。そのプロジェクトでサーバー用の [取り込みキー](/docs/telemetry/ingestion-keys) を作成し、`x-oneuptime-token=YOUR_INGESTION_KEY` として送ります。この OneUptime 上のプロジェクトの場合は、Admin Dashboard のスイッチがプロジェクトとキーを作ります。 [この OneUptime に送る](#この-oneuptime-に送る) を参照してください。

メトリクスのテンポラリティは `delta` に設定します。プロジェクトのグラフは各ステップの点を合計するため、ある期間の件数とパーセンタイルを正確に読めるのは差分からだけです。サービスは **テレメトリ** に、それぞれの名前で表示されます。 [メトリクスエクスプローラー](/docs/telemetry/metrics-explorer) で任意のメトリクスをグラフにするか、 [PromQL](/docs/telemetry/promql) でクエリします。PromQL では、 [以下のアラート](#最初に設定するアラート) の名前がそのまま使えます。知らせを受けるには、PromQL の式を監視する [メトリクス モニター](/docs/monitor/metrics-monitor) を作成します。

### OpenTelemetry Collector

コレクターはポート 4318 で OTLP over HTTP を受け付け、エクスポーターが届く任意のバックエンドに転送します:

```yaml title="otel-collector.yaml"
receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
```

OneUptime のエンドポイントをコレクター (`http://otel-collector:4318` など) に、ヘッダーを `none` に設定します。

### Datadog

Datadog Agent は、レシーバーをオンにすると OTLP を受け付けます。Agent を `DD_OTLP_CONFIG_RECEIVER_PROTOCOLS_HTTP_ENDPOINT=0.0.0.0:4318` で起動し、ログのために `DD_LOGS_ENABLED=true` と `DD_OTLP_CONFIG_LOGS_ENABLED=true` も付けます。次に、OneUptime のエンドポイントを Agent (`http://datadog-agent:4318` など) に、ヘッダーを `none` に設定します。

### Prometheus と Grafana

Prometheus は、次の二つの方法のどちらかで OneUptime のメトリクスを読み取ります:

- **スクレイプする。** OneUptime の各サービスは、`OPENTELEMETRY_PROMETHEUS_PORT` (Helm チャートでは `metrics.prometheus`) が指定するポートの `/metrics` で、Prometheus の形式でメトリクスを提供します。チャートは ServiceMonitor、以下のアラート、Grafana のダッシュボードを追加できます。OTLP のエンドポイントは必要ありません。
- **OneUptime が送る。** Prometheus 3 を `--web.enable-otlp-receiver` 付きで起動し、OneUptime のエンドポイントを `http://prometheus:9090/api/v1/otlp`、ヘッダーを `none` にして、メトリクスのテンポラリティを空にします。すると Prometheus は各メトリクスの単位を名前に付け加え、`http.server.request.duration` は `http_server_request_duration_milliseconds_bucket` になり、単位が `1` のゲージは `_ratio` で終わります。`job` ラベルはサービスの名前です。以下のアラートとダッシュボードはスクレイプした名前を読むため、この方法で読むには各名前に単位を付け加えてください。

スクレイプした名前は、メトリクスの名前のすべての `.` を `_` にしたものです。カウンターは `_total` で終わり、ヒストグラムは `_bucket`、`_sum`、`_count` になり、単位は名前に含まれません。`worker.job.count` は `worker_job_count_total`、`http.server.request.duration` は `http_server_request_duration_bucket` です。各メトリクスの属性はラベルになり、こちらも `.` が `_` になります。`target_info` は、`service_name` などのサービス自身の属性を保持します。カウンターとヒストグラムは、メトリクスのテンポラリティにかかわらず累計値です。OTLP のエクスポートと同じく、各メトリクスはサービスごとに最大 5,000 の系列を保持します。

このポートが公開されることはありません。Helm チャートは、ワークロードごとの ClusterIP Service `<release>-<workload>-metrics` を通じて提供し、ingress、Gateway のルート、LoadBalancer はこれを提供しません。Docker Compose はこのポートを公開しません。

#### Kubernetes の場合

kube-prometheus-stack を使う場合。その Prometheus と Grafana は、リリース名のラベルが付いたものを見つけます:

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

- `serviceMonitor` は ServiceMonitor `<release>-metrics` を追加します。これは `app`、`worker`、`critical-worker`、`telemetry-writer`、`ingest` とプローブの Pod のうち、オンになっていてテレメトリを送る各ワークロードをスクレイプします。メトリクスのポートもオンにします。
- `prometheusRule` は、 [以下のアラート](#最初に設定するアラート) を PrometheusRule `<release>-metrics` として追加します。
- `grafanaDashboard` は、Grafana のサイドカーが読み込む、`grafana_dashboard: "1"` ラベル付きの ConfigMap `<release>-grafana-dashboard` を追加します。`metrics.grafanaDashboard.namespace` を指定すると、リリースの namespace ではなく Grafana の namespace に置きます。

どれも既定ではオフです。ServiceMonitor と PrometheusRule は、クラスターに Prometheus Operator の CRD がある場合にだけ作られます。それ以外では `helm install` は成功し、そのノートに省いたものが書かれます。代わりに自前のスクレイプ設定を使う場合は、`metrics.prometheus.enabled: true` だけを設定し、`<release>-<workload>-metrics` Service の `metrics` ポートをスクレイプします。

#### Docker Compose の場合

`config.env` でポートを選び、アプリのテレメトリをオンにします:

```bash
OPENTELEMETRY_PROMETHEUS_PORT=9464
DISABLE_TELEMETRY_FOR_APP=false
```

`npm start` を実行します。ポートは公開されないため、OneUptime の Docker ネットワーク上で Prometheus を動かし、サービスをその名前でスクレイプします。`docker-compose.scale.yml` の `worker`、`critical-worker`、`telemetry-writer` も、同じポートでメトリクスを提供します。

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

プローブはサーバー自身のネットワークを共有するため、それぞれ `127.0.0.1` だけで、専用のポートでメトリクスを提供します。`GLOBAL_PROBE_1_PROMETHEUS_PORT` と、二つ目のプローブには `GLOBAL_PROBE_2_PROMETHEUS_PORT` を設定し、`DISABLE_TELEMETRY_FOR_PROBE=false` でオンにします。同じサーバー上の Prometheus が、それらのポートで `127.0.0.1` をスクレイプします。

#### Grafana のダッシュボード

チャートのダッシュボード (OneUptime リポジトリの `HelmChart/Public/oneuptime/files/grafana-dashboard.json`) は、どの Grafana にもインポートできます。 **Dashboards** を開き、 **New**、 **Import** の順にクリックして、貼り付けます。OneUptime をスクレイプする Prometheus のデータソースを尋ねられます。リクエスト、ジョブとキュー、プロセス、データベース、テレメトリの取り込み、通知の行があります。パネルは次のクエリから始まります:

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

## 最初に設定するアラート

ほとんどのインストールで必要になる七つのアラートと、Helm チャートの PrometheusRule が使うしきい値です。どのクエリもスクレイプした名前を読みます。チャートは、`oneuptime` という namespace の `oneuptime` という名前のリリースの場合、各セレクターに `namespace="oneuptime", job=~"oneuptime-.+-metrics"` を入れ、そのリリースの Pod だけを読むようにします。自前の Prometheus では、OneUptime のスクレイプジョブのセレクター (`job=~"oneuptime-.+"` など) に置き換えてください。

OneUptime のプロジェクトでは、セレクターを省いた式を監視し、比較を **アラートする条件** に移した [メトリクス モニター](/docs/monitor/metrics-monitor) を作成します。

### OneUptimeCriticalJobFailing

`WorkerCritical` キューのジョブが、15 分間に 3 回以上失敗またはタイムアウトしました。このキューはオンコールの呼び出し、エスカレーション、ハートビート、オンライン状態、SLA のチェックを実行するため、呼び出しやインシデントが送られないおそれがあります。5 分後に、重大度 critical で発火します。

```text title="PromQL"
sum by (namespace, messaging_operation_name) (
  increase(worker_job_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", messaging_destination_name="WorkerCritical", outcome=~"failure|timeout"}[15m])
) >= 3
```

ジョブのエラーは、worker のログにジョブの名前で記録されます。クリティカルワーカーがこのキューを処理している場合は、そのログにあります。

### OneUptimeCronFailing

スケジュールされたジョブが、15 分間に 3 回以上失敗しました。プローブでは、これらのジョブがチェックするモニターを取得し、プローブが動いていることを報告します。5 分後に発火します。

```text title="PromQL"
sum by (namespace, job, cron_job) (
  increase(oneuptime_cron_run_count_total{namespace="oneuptime", job=~"oneuptime-.+-metrics", outcome="error"}[15m])
) >= 3
```

ジョブのエラーは、それを実行するサービスのログにあります。

### OneUptimeQueueBacklogGrowing

キューで 1,000 件を超えるジョブが、30 分以上前から待っています。ワーカーがジョブを処理する速さが、ジョブが来る速さに追いついていません。15 分後に発火します。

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

ワーカーを増やすか、worker のトレースで遅いジョブを探します。`worker.job.duration` と `worker.job.wait.duration` で、それがどのキューにあるかがわかります。

### OneUptimeEventLoopLagHigh

プロセスのイベントループが 10 分間、500 ms を超えて遅れました (p99)。そのプロセスのすべてのリクエスト、ジョブ、タイマーが同じだけ待たされます。Pod をスロットリングする CPU の制限や、制御を返さない一つの長いタスクが原因になります。

```text title="PromQL"
max by (namespace, job, pod) (
  process_runtime_nodejs_eventloop_lag{namespace="oneuptime", job=~"oneuptime-.+-metrics", quantile="p99"}
) > 500
```

遅延の各測定値は、前回の測定からの時間を対象とします。OTLP のエクスポートと Prometheus エンドポイントの両方がオンの場合は交互に測定するため、それぞれが時間の一部しか見ず、短いスパイクはどちらか一方にしか現れないことがあります。

### OneUptimeDatabaseConnectionsWaiting

プロセスのクエリが 10 分間、PostgreSQL の接続を待ちました。プールがいっぱいです。

```text title="PromQL"
max by (namespace, job, pod, db_pool_role) (
  db_client_connection_count{namespace="oneuptime", job=~"oneuptime-.+-metrics", state="pending"}
) > 0
```

`db.client.operation.duration` とトレースで遅いクエリを探すか、PostgreSQL が許す範囲でプールの接続を増やします。

### OneUptimeServerErrors

サービスが 10 秒に一件を超えるリクエストに応答している間に、5 分間に応答したリクエストの 5% 超が 5xx エラーである状態が 10 分間続きました。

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

エラーの原因は、サービスのログとトレースにあります。`http.route` で、どのルートがエラーを返しているかがわかります。

### OneUptimeMetricsDown

Prometheus が 5 分間、OneUptime の Pod をスクレイプできませんでした。Pod が停止している、再起動している、またはメトリクスを提供していないため、その間はほかのアラートもその Pod を見ることができません。

```text title="PromQL"
up{namespace="oneuptime", job=~"oneuptime-.+-metrics"} == 0
```

これは Prometheus が各スクレイプで記録する `up` を読むため、OneUptime のプロジェクトにはこの系列はありません。プロジェクトでは、メトリクスが届かなくなったときにアラートを出すモニターを作り、ハートビートで OneUptime を外から見守ってください。

## メトリクス

OneUptime が自身について記録するすべてのメトリクスを、測るものごとに示します。名前は OpenTelemetry のものです。スクレイプすると、 [Prometheus と Grafana](#prometheus-と-grafana) のように `.` が `_` になります。カウンターは増えるだけなので、レートを読みます。ヒストグラムは値をバケットに数えるので、パーセンタイルを読みます。ゲージとアップダウンカウンターは現在の値です。Prometheus の形式では、アップダウンカウンターはゲージになります。

各属性が持つ値は、キューの名前やルートのパターンなど、少数の値のどれかで、人やレコードを指すことはありません。例外は、プロジェクトと破棄フィルターを示す `oneuptime.telemetry.ingest.dropped.count` と、カスタムチャネルを示す通知のメトリクスです。どのメトリクスにも、サービス自身の属性 (`service.name`、Kubernetes では Pod、namespace、ノード) も付きます。

メトリクスは、OneUptime が最初に記録したときに現れます。プローブのメトリクスはプローブにだけ現れ、ジョブのメトリクスはジョブが実行されたときに現れます。

This release records the tables of HTTP requests; background jobs and queues; scheduled jobs; Valkey, caches and locks; health checks, logs and faults; telemetry ingestion; probes; notifications and on-call; live updates; workflows, runbooks, the runner and AI; and sign-ins, limits, billing and integrations, but for what the note above each leaves out. It does not record the other tables yet, so their metrics, and the panels and alerts that read them, stay empty: databases. The Node.js processes table is the Node.js server's: a Rust server has no event loop or JavaScript heap to measure, so `OneUptimeEventLoopLagHigh` never fires.

### HTTP リクエスト

OneUptime のサーバーが応答するすべてのリクエストと、ほかのサーバーに送るすべてのリクエスト。`http.route` はルートのパターン (`/api/monitor/:id` など) で、どのルートにも一致しなかったリクエストでは `unmatched` です。アドレスそのものになることはありません。 This release records the requests a server answers, and not yet those it makes to other servers: `http.client.request.count` and `http.client.request.duration`.

| メトリクス | 種類 | 単位 | 属性 | 測るもの |
| --- | --- | --- | --- | --- |
| `http.server.request.count` | カウンター | `1` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | 応答したリクエスト |
| `http.server.request.duration` | ヒストグラム | `ms` | `http.request.method`, `http.route`, `http.response.status_code`, `status_class` | 各リクエストへの応答にかかった時間 |
| `http.server.active_requests` | アップダウンカウンター | `1` | `http.request.method` | 現在応答中のリクエスト |
| `http.server.request.body.size` | ヒストグラム | `By` | `http.request.method`, `http.route` | 各リクエストのボディのサイズ |
| `http.server.response.body.size` | ヒストグラム | `By` | `http.request.method`, `http.route`, `status_class` | 各応答のボディのサイズ |
| `http.client.request.count` | カウンター | `1` | `http.request.method`, `http.response.status_code`, `http.response.status_class`, `http.client.target`, `http.client.library` | OneUptime がほかのサーバーに送ったリクエスト。`http.client.target` は、自身のサービス宛てなら `internal`、それ以外なら `external` |
| `http.client.request.duration` | ヒストグラム | `ms` | `http.request.method`, `http.response.status_class`, `http.client.target`, `http.client.library` | それらの各リクエストにかかった時間 |

### バックグラウンドジョブとキュー

OneUptime が PostgreSQL のキューに入れ、バックグラウンドで実行するジョブ。テレメトリの取り込み、通知、オンコールの呼び出し、モニターの結果などです。`messaging.destination.name` はキュー、`messaging.operation.name` はジョブです。

| メトリクス | 種類 | 単位 | 属性 | 測るもの |
| --- | --- | --- | --- | --- |
| `worker.job.count` | カウンター | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | 実行したジョブ。`outcome` は `success`、`failure`、`timeout`、または後で実行するためにキューに戻されたジョブの `delayed` |
| `worker.job.duration` | ヒストグラム | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name`, `outcome` | 各ジョブの実行時間 |
| `worker.job.active` | アップダウンカウンター | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | 現在実行中のジョブ |
| `worker.job.wait.duration` | ヒストグラム | `ms` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | 各ジョブがワーカーに開始されるまでキューで待った時間 |
| `worker.job.retry.count` | カウンター | `1` | `messaging.system`, `messaging.destination.name`, `messaging.operation.name` | 失敗した試行の後に再び開始されたジョブ |
| `worker.job.stalled.count` | カウンター | `1` | `messaging.system`, `messaging.destination.name` | 終わる前にワーカーがロックの更新をやめたジョブ |
| `worker.error.count` | カウンター | `1` | `messaging.system`, `messaging.destination.name` | PostgreSQL への接続が切れたなど、キューのワーカー自体のエラー |
| `queue.enqueue.count` | カウンター | `1` | `messaging.system`, `messaging.destination.name`, `outcome` | キューに追加されたジョブ。`outcome` は `enqueued`、`deduplicated`、または追加できなかったジョブ (キュー用 Valkey がない間に拒否されたものなど) の `error` |
| `queue.size` | ゲージ | `1` | `messaging.system`, `messaging.destination.name`, `state` | 現在各キューにあるジョブ。`state` は `waiting`、`active`、`delayed`、`failed` など |

### スケジュール済みジョブ

OneUptime がスケジュールに従って実行するジョブ。プローブによるモニターの取得や、古いデータのクリーンアップなどです。`cron.job` はジョブの名前です。

| メトリクス | 種類 | 単位 | 属性 | 測るもの |
| --- | --- | --- | --- | --- |
| `oneuptime.cron.run.count` | カウンター | `1` | `cron.job`, `cron.runner`, `outcome` | 実行。`outcome` は `success`、`error`、`skipped` |
| `oneuptime.cron.run.duration` | ヒストグラム | `ms` | `cron.job`, `cron.runner`, `outcome` | 各実行にかかった時間 |
| `oneuptime.cron.skipped.count` | カウンター | `1` | `cron.job`, `reason` | 前回の実行がまだジョブのロックを持っていたときなど、省かれた実行 |

### データベース

OneUptime 自身の PostgreSQL、ClickHouse、Valkey。`db.system.name` はデータベースを、`db.pool.role` は PostgreSQL のプール (`primary` または `replica`) を示します。

| メトリクス | 種類 | 単位 | 属性 | 測るもの |
| --- | --- | --- | --- | --- |
| `db.client.operation.count` | カウンター | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | 実行したクエリとコマンド |
| `db.client.operation.duration` | ヒストグラム | `ms` | `db.system.name`, `db.operation.name`, `db.pool.role`, `outcome` | それぞれにかかった時間 |
| `db.client.error.count` | カウンター | `1` | `db.system.name`, `db.operation.name`, `db.pool.role`, `error.type` | 失敗したクエリとプールの操作。`error.type` ごと |
| `db.client.slow_query.count` | カウンター | `1` | `db.system.name`, `cause` | 遅いクエリのしきい値より遅かったクエリ。`cause` は `database`、またはプロセス自身の `event_loop` |
| `db.client.lock_contention.count` | カウンター | `1` | `db.system.name`, `db.response.status_code` | PostgreSQL のロックのタイムアウト (55P03) とデッドロック (40P01) |
| `db.client.timeout.count` | カウンター | `1` | `db.system.name`, `reason` | タイムアウトしたクエリと、接続の待機 |
| `db.client.connection.count` | ゲージ | `1` | `db.system.name`, `db.pool.role`, `state` | 各プールの PostgreSQL の接続。`state` は `used`、`idle`、または接続を待っているクエリの `pending` |
| `oneuptime.db.read_replica.read.count` | カウンター | `1` | `db.system.name`, `outcome` | リードレプリカが処理した読み取り、またはプライマリにとどまった読み取り。`outcome` ごと |
| `oneuptime.db.queue_job_connections.running` | ゲージ | `1` | — | バックグラウンドジョブが、プールのうち自分たちの割り当て分の中で現在保持している PostgreSQL の接続 |
| `oneuptime.db.queue_job_connections.waiting` | ゲージ | `1` | — | 自分たちの割り当て分の PostgreSQL の接続を現在待っているバックグラウンドジョブ |

### Valkey、キャッシュ、ロック

This release records the reconnections to Valkey and whether it is connected, the lookups of the cache every server shares, and the locks and permits, and not yet the in-memory caches' lookups and `oneuptime.cache.eviction.count`. `oneuptime.cache.rule_set.generation.count` stays empty: a Rust server keeps no project's rules between the incidents and alerts it creates, reading them each time, so no generation of them starts.

| メトリクス | 種類 | 単位 | 属性 | 測るもの |
| --- | --- | --- | --- | --- |
| `oneuptime.redis.reconnect.count` | カウンター | `1` | `redis.client` | Valkey への再接続。`redis.client` は `primary`、キューの `bullmq`、キューのジョブの外で追加されるジョブ (キュー用 Valkey がない間は拒否されます) の `bullmq-fail-fast`、または別のキュー用 Valkey からキューのジョブが読むデータの `job-data` |
| `oneuptime.redis.connected` | ゲージ | `1` | `redis.client` | クライアントが Valkey に接続している間は `1`、接続していない間は `0` |
| `oneuptime.cache.request.count` | カウンター | `1` | `cache.tier`, `outcome` | キャッシュの参照。`cache.tier` と `outcome` (`hit`、`miss`、`error`) ごと |
| `oneuptime.cache.eviction.count` | カウンター | `1` | `cache.tier`, `reason` | メモリ内のキャッシュが削除した、または拒否したエントリ。`reason` ごと |
| `oneuptime.cache.rule_set.generation.count` | カウンター | `1` | `scope`, `cause` | プロジェクトが保持するルールが変わり、すべてのプロセスがそれを読み直した回数 |
| `oneuptime.semaphore.acquire.count` | カウンター | `1` | `semaphore.kind`, `semaphore.namespace`, `outcome` | Valkey を通じて共有するロックや許可を取得しようとした試行。`outcome` ごと |
| `oneuptime.semaphore.acquire.duration` | ヒストグラム | `ms` | `semaphore.kind`, `semaphore.namespace`, `outcome` | 各試行にかかった時間 |
| `oneuptime.semaphore.lock_lost.count` | カウンター | `1` | `semaphore.kind`, `semaphore.namespace` | 解放される前に失われたロックと許可 |

### Node.js のプロセス

OneUptime のすべてのプロセスがこれらを記録します。Prometheus の形式では、`process.runtime.nodejs.eventloop.lag` は専用の属性の代わりに `quantile` ラベルを持ちます。値は `mean`、`p99`、`max` です。

| メトリクス | 種類 | 単位 | 属性 | 測るもの |
| --- | --- | --- | --- | --- |
| `process.runtime.nodejs.eventloop.lag` | ゲージ | `ms` | `quantile` | 前回の測定以降、イベントループが予定の処理をどれだけ遅れて実行したか。OneUptime が遅いときに最初に読む数値 |
| `process.runtime.nodejs.eventloop.utilization` | ゲージ | `1` | — | 前回の測定以降、イベントループが処理中だった時間の割合。0 から 1 まで |
| `process.runtime.nodejs.cpu.utilization` | ゲージ | `1` | — | 前回の測定以降にプロセスが使った CPU コア一つ分に対する割合。複数のコアでは 1 を超えます |
| `process.runtime.nodejs.memory.heap.used` | ゲージ | `By` | — | 使用中の JavaScript ヒープ |
| `process.runtime.nodejs.memory.heap.total` | ゲージ | `By` | — | 割り当て済みの JavaScript ヒープ |
| `process.runtime.nodejs.memory.heap.limit` | ゲージ | `By` | — | プロセスが使えるヒープの上限 |
| `process.runtime.nodejs.memory.heap.utilization` | ゲージ | `1` | — | 使用中のヒープの、その上限に対する割合。0 から 1 まで |
| `process.runtime.nodejs.memory.rss` | ゲージ | `By` | — | プロセスが保持するすべてのメモリ |
| `process.runtime.nodejs.memory.external` | ゲージ | `By` | — | JavaScript のオブジェクトが保持する、ヒープの外にあるオブジェクトのメモリ |
| `process.runtime.nodejs.memory.array_buffers` | ゲージ | `By` | — | Node.js 自身のものを含む、バッファーのメモリ |
| `process.runtime.nodejs.gc.duration` | ヒストグラム | `ms` | `gc.type` | 各ガベージコレクションがプロセスを止めた時間。`gc.type` ごと |
| `process.runtime.nodejs.active_resources` | ゲージ | `1` | — | プロセスを動かし続けているハンドルとリクエスト (ソケット、タイマー、ファイル) |
| `process.runtime.nodejs.uptime` | ゲージ | `s` | — | プロセスが動いている時間 |

### ヘルスチェック、ログ、障害

This release records the answers to the status checks and the lines OneUptime logs, and not yet the errors it met: `oneuptime.fault.count`. It sends no log lines over OTLP yet, so it records none of `otel.sdk.processor.log.processed`, `otel.sdk.processor.log.queue.size` and `otel.sdk.processor.log.queue.capacity`.

| メトリクス | 種類 | 単位 | 属性 | 測るもの |
| --- | --- | --- | --- | --- |
| `status.check.success` | カウンター | `1` | — | `/status` への応答 |
| `status.ready.success` | カウンター | `1` | — | 準備完了と答えた `/status/ready` への応答 |
| `status.ready.failed` | カウンター | `1` | — | 準備ができていないと答えた `/status/ready` への応答 |
| `status.live.success` | カウンター | `1` | — | 動作中と答えた `/status/live` への応答 |
| `status.live.failed` | カウンター | `1` | — | 動作していないと答えた `/status/live` への応答 |
| `status.dependency.check.count` | カウンター | `1` | `dependency`, `outcome` | `/status/database`、`/status/analytics-database`、`/status/global-cache` への応答。`dependency` と `outcome` ごと |
| `oneuptime.log.count` | カウンター | `1` | `severity` | OneUptime がログに書いた行。`severity` ごと |
| `oneuptime.fault.count` | カウンター | `1` | `error.class`, `error.type` | OneUptime が遭遇したエラー。`error.class` と `error.type` ごとで、「問題」の一覧に載せないものも含みます |
| `otel.sdk.processor.log.processed` | カウンター | `1` | `error.type` | OTLP で送ったログの行。失われたものは、`error.type` が `queue_full` または `export_failed` |
| `otel.sdk.processor.log.queue.size` | ゲージ | `1` | — | 送信を待っているログの行 |
| `otel.sdk.processor.log.queue.capacity` | ゲージ | `1` | — | 新しい行を捨て始めるまでにそのキューが保持できる行数 |

### テレメトリの取り込み

OneUptime がプロジェクトのために取り込むログ、メトリクス、トレースなど。`telemetry.signal` は種類 (`logs` や `traces` など)、`telemetry.surface` は届いた経路 (OTLP、互換エンドポイント、アップロード) です。 This release records the requests each route and protocol takes in, the MQTT clients connected, the records kept and dropped, the rows written to ClickHouse, the batches the write-ahead log hands on and what it holds, and the telemetry writer's work; decoded sizes are those of OTLP's own payloads, over HTTP and gRPC. Of the requests and batches refused, it counts those refused for their key, a budget or the telemetry queue, those over OTLP's size, the publishes MQTT drops, those answered while ingestion is switched off and the batches ClickHouse refuses once they were taken in. The rows waiting to be written are those still in memory: once in the write-ahead log on disk, they are counted in the bytes waiting until ClickHouse has them. A Rust server decodes each payload while it answers its request and keeps none waiting in a queue, so it records none of `oneuptime.telemetry.body_store.operation.count`, `oneuptime.telemetry.body_store.operation.duration`, `oneuptime.telemetry.body_store.bytes`, `oneuptime.telemetry.decode_budget.wait.duration`, `oneuptime.telemetry.decode_budget.inflight_bytes` and `oneuptime.telemetry.decode_budget.waiting`. It refuses a write when its buffer is full rather than holding it, so it records no `oneuptime.telemetry.fanin.capacity_waiters`, and it keeps no address or user a scrub rule hid for Security Events, so it records neither `oneuptime.security.address_vault.write.count` nor `oneuptime.security.user_vault.write.count`.

| メトリクス | 種類 | 単位 | 属性 | 測るもの |
| --- | --- | --- | --- | --- |
| `telemetry.ingest.request.count` | カウンター | `1` | `telemetry.signal`, `telemetry.surface`, `outcome`, `drop.reason` | 取り込みのリクエスト。`outcome` は `accepted`、`rejected`、`error` |
| `telemetry.ingest.request.duration` | ヒストグラム | `ms` | `telemetry.signal`, `telemetry.surface`, `outcome` | 各リクエストへの応答にかかった時間 |
| `telemetry.ingest.request.payload.size` | ヒストグラム | `By` | `telemetry.signal`, `telemetry.surface` | 展開する前の、届いたままの各リクエストのボディのサイズ |
| `telemetry.ingest.bytes` | カウンター | `By` | `telemetry.signal`, `telemetry.surface` | 展開する前の、受信したバイト数 |
| `telemetry.ingest.decoded.bytes` | カウンター | `By` | `telemetry.signal` | 展開してデコードした後の、読み取ったバイト数 |
| `telemetry.ingest.decoded.size` | ヒストグラム | `By` | `telemetry.signal` | 展開してデコードした後の、各ペイロードのサイズ |
| `telemetry.ingest.records` | カウンター | `1` | `telemetry.signal` | 取り込んだレコード (ログの行、スパン、メトリクスのポイントなど) |
| `telemetry.ingest.persisted.rows` | カウンター | `1` | `db.collection.name` | ClickHouse に書き込んだ行。テーブルである `db.collection.name` ごと |
| `telemetry.ingest.persisted.bytes` | カウンター | `By` | `db.collection.name` | ClickHouse に書き込んだバイト数 |
| `telemetry.ingest.rejected.count` | カウンター | `1` | `telemetry.signal`, `telemetry.surface`, `reason` | 保存される前に拒否、切り捨て、または破棄されたリクエストとバッチ。`reason` ごと |
| `oneuptime.telemetry.ingest.dropped.count` | カウンター | `1` | `telemetry.signal`, `oneuptime.drop_filter.action`, `oneuptime.project.id`, `oneuptime.drop_filter.id` | プロジェクトの破棄フィルターが捨てたレコード。プロジェクトとフィルターごとで、破棄する各フィルターに系列が一つずつあります |
| `oneuptime.telemetry.mqtt.active_connections` | アップダウンカウンター | `1` | — | 現在接続している MQTT クライアント |
| `oneuptime.telemetry.fanin.flush.count` | カウンター | `1` | `db.collection.name`, `outcome` | ClickHouse に書き込んだ、またはテレメトリライターに渡したバッチ。`outcome` ごと |
| `oneuptime.telemetry.fanin.flush.duration` | ヒストグラム | `ms` | `db.collection.name`, `outcome` | 各バッチの書き込みにかかった時間 |
| `oneuptime.telemetry.fanin.batch.rows` | ヒストグラム | `1` | `db.collection.name` | 各バッチの行数 |
| `oneuptime.telemetry.fanin.batch.bytes` | ヒストグラム | `By` | `db.collection.name` | 各バッチのサイズ |
| `oneuptime.telemetry.fanin.retry.count` | カウンター | `1` | `db.collection.name`, `oneuptime.fanin.held` | 一時的な失敗の後に書き込み直したバッチ |
| `oneuptime.telemetry.fanin.too_many_partitions.rows` | カウンター | `1` | `db.collection.name` | 多すぎるパーティションにまたがるとして ClickHouse が拒否し、一行ずつ書き込み直した行 |
| `oneuptime.telemetry.fanin.buffered_rows` | ゲージ | `1` | `db.collection.name` | 現在書き込みを待っている行 |
| `oneuptime.telemetry.fanin.pending_bytes` | ゲージ | `By` | — | 現在待っている、または書き込み中のバイト数 |
| `oneuptime.telemetry.fanin.active_inserts` | ゲージ | `1` | — | 現在書き込み中のバッチ |
| `oneuptime.telemetry.fanin.capacity_waiters` | ゲージ | `1` | — | 現在バッファーの空きを待っている書き込み |
| `oneuptime.telemetry.writer.request.count` | カウンター | `1` | `db.collection.name`, `outcome` | テレメトリライターが受け取ったバッチ。`outcome` ごと |
| `oneuptime.telemetry.writer.request.duration` | ヒストグラム | `ms` | `db.collection.name`, `outcome` | それぞれの処理にかかった時間 |
| `oneuptime.telemetry.writer.shed.count` | カウンター | `1` | — | いっぱいのため、テレメトリライターが 429 で断ったバッチ |
| `oneuptime.telemetry.writer.forward.bytes` | カウンター | `By` | `db.collection.name`, `encoding` | ほかの Pod がテレメトリライターに送ったバイト数。`encoding` は `raw` または `gzip` |
| `oneuptime.telemetry.writer.forward.splits.count` | カウンター | `1` | `db.collection.name` | テレメトリライターには大きすぎたため、二つに分けたバッチ |
| `oneuptime.telemetry.writer.inflight` | ゲージ | `1` | — | テレメトリライターが現在書き込み中のバッチ |
| `oneuptime.telemetry.writer.inflight_bytes` | ゲージ | `By` | — | 現在書き込み中のバイト数 |
| `oneuptime.telemetry.body_store.operation.count` | カウンター | `1` | `operation`, `outcome` | キューで待つ間に保存、読み取り、削除したペイロード。`operation` と `outcome` ごと |
| `oneuptime.telemetry.body_store.operation.duration` | ヒストグラム | `ms` | `operation` | それぞれにかかった時間 |
| `oneuptime.telemetry.body_store.bytes` | カウンター | `By` | `operation` | 保存したバイト数と読み取ったバイト数。`operation` ごと |
| `oneuptime.telemetry.decode_budget.wait.duration` | ヒストグラム | `ms` | — | ジョブがペイロードをデコードするためのメモリを待った時間 |
| `oneuptime.telemetry.decode_budget.inflight_bytes` | ゲージ | `By` | — | デコード中のペイロードが現在保持しているメモリ |
| `oneuptime.telemetry.decode_budget.waiting` | ゲージ | `1` | — | 現在そのメモリを待っているジョブ |
| `oneuptime.security.address_vault.write.count` | カウンター | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.address_vault.outcome` | スクラブルールが隠したアドレスのうち、セキュリティイベントのために保持したもの。結果ごと |
| `oneuptime.security.user_vault.write.count` | カウンター | `1` | `oneuptime.telemetry.signal`, `oneuptime.security.user_vault.outcome` | スクラブルールが隠したユーザーのうち、セキュリティイベントのために保持したもの。結果ごと |

### プローブ

プローブがこれらを記録します。ただし、`probe.scheduling.*`、`probe.dispatch.lag`、`probe.monitor_test.wait` は、プローブに作業を渡す `app` サーバーが記録します。

| メトリクス | 種類 | 単位 | 属性 | 測るもの |
| --- | --- | --- | --- | --- |
| `probe.monitor.check.count` | カウンター | `1` | `monitor.type`, `outcome` | 実行したモニターのチェック。`monitor.type` と `outcome` ごと |
| `probe.monitor.check.duration` | ヒストグラム | `ms` | `monitor.type`, `outcome` | 各チェックにかかった時間 |
| `probe.monitor.check.overlap.count` | カウンター | `1` | `monitor.type`, `outcome` | チェックがまだ実行中なのに再び割り当てられたモニター。`outcome` は `deferred` または `superseded` |
| `probe.network_device.poll.count` | カウンター | `1` | `poll_mode`, `outcome` | ネットワークデバイスのポーリング。`poll_mode` (`ping` または `snmp`) と `outcome` ごと |
| `probe.network_device.poll.duration` | ヒストグラム | `ms` | `poll_mode`, `outcome` | 各ポーリングにかかった時間 |
| `probe.network_device.poll.slots.in_use` | ゲージ | `1` | — | 現在実行中のネットワークデバイスのポーリング |
| `probe.network_device.poll.slots.capacity` | ゲージ | `1` | — | 同時に実行できる上限 (`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`) |
| `probe.network_device.poll.slots.waiting` | ゲージ | `1` | — | 現在スロットを待っているポーリング |
| `probe.certificate_revocation.cache.lookup.count` | カウンター | `1` | `cache`, `result` | 証明書失効のキャッシュの参照。`cache` (`ocsp` または `crl`) と `result` ごと |
| `probe.certificate_revocation.crl_cache.size` | ゲージ | `1` | — | 現在保持している証明書失効リスト |
| `probe.certificate_revocation.crl_cache.bytes` | ゲージ | `By` | — | それらが使うメモリ。`PROBE_CRL_CACHE_MAX_MB` までに抑えられます |
| `probe.ingest.batch.count` | カウンター | `1` | `outcome` | OneUptime に送ったチェック結果のバッチ。`outcome` ごと |
| `probe.ingest.batch.duration` | ヒストグラム | `ms` | `outcome` | 各バッチの送信にかかった時間 |
| `probe.ingest.batch.size` | ヒストグラム | `1` | `outcome` | 各バッチのチェック結果の数 |
| `probe.ingest.batch.bytes` | カウンター | `By` | `outcome` | 送信したバイト数 |
| `probe.ingest.dropped.count` | カウンター | `1` | `reason` | 拒否された、または届かなかったチェック結果。`reason` ごと |
| `probe.ingest.queue.size` | ゲージ | `1` | — | 現在送信を待っているチェック結果 |
| `probe.ingest.queue.bytes` | ゲージ | `By` | — | 現在待っているバイト数 |
| `probe.network_device.ingest.batch.count` | カウンター | `1` | `outcome` | OneUptime に送ったポーリング結果のバッチ。`outcome` ごと |
| `probe.network_device.ingest.batch.duration` | ヒストグラム | `ms` | `outcome` | 各バッチの送信にかかった時間 |
| `probe.network_device.ingest.batch.size` | ヒストグラム | `1` | `outcome` | 各バッチのポーリング結果の数 |
| `probe.network_device.ingest.batch.bytes` | カウンター | `By` | `outcome` | 送信したバイト数 |
| `probe.network_device.ingest.dropped.count` | カウンター | `1` | `reason` | 拒否された、または届かなかったポーリング結果。`reason` ごと |
| `probe.network_device.ingest.queue.size` | ゲージ | `1` | — | 現在送信を待っているポーリング結果 |
| `probe.network_device.ingest.queue.bytes` | ゲージ | `By` | — | 現在待っているバイト数 |
| `probe.synthetic.slots.running` | ゲージ | `1` | — | 現在実行中のシンセティックモニターのチェック |
| `probe.synthetic.slots.waiting` | ゲージ | `1` | — | 現在スロットを待っているシンセティックモニターのチェック |
| `probe.synthetic.rejected.count` | カウンター | `1` | `reason` | キューがいっぱいのため断られたシンセティックモニターのチェック |
| `probe.traceroute.skipped.count` | カウンター | `1` | — | すでに多く実行中のため省かれた、失敗したチェックの後のトレースルート |
| `probe.scheduling.waiting` | ゲージ | `1` | `lane` | この `app` サーバーで現在スロットを待っている、プローブからの作業の要求。`lane` は `work` または `monitor-tests` |
| `probe.scheduling.running` | ゲージ | `1` | `lane` | この `app` サーバーで現在実行中の、プローブからの作業の要求 |
| `probe.scheduling.slot_wait` | ヒストグラム | `ms` | `lane` | プローブからの各要求がスロットを待った時間 |
| `probe.scheduling.refused.count` | カウンター | `1` | `lane`, `reason` | ビジーと応答したプローブからの要求。`reason` は `queue-full` または `waited-too-long` |
| `probe.scheduling.reconnect.count` | カウンター | `1` | `lane` | スロットを待っている要求に対し、プローブに再接続を求めた応答 |
| `probe.dispatch.lag` | ヒストグラム | `ms` | — | 各モニターが、予定の時刻からどれだけ遅れてプローブに渡されたか。間隔一回分以上の遅れは、チェックが一回飛ばされたことを意味します |
| `probe.monitor_test.wait` | ヒストグラム | `ms` | — | 「モニターをテスト」の各実行がプローブを待った時間 |

### 通知とオンコール

各 `notification.*` メトリクスが数えるものと、その属性の値は、 [通知配信メトリクス](/docs/self-hosted/notification-delivery-metrics) にあります。

This release records the incidents, alerts and episodes that call for notifications, the notifications handed to providers and how the providers said they ended, the on-call policies that could not start and the maintenance events that could not move on time, the on-call shift reminders and calendar feeds, and not yet how long after their trigger or the time they were due they went out: `notification.time_to_send` and `notification.send.lag`. `oneuptime.create_chain.unfinished_at_shutdown.count` stays empty: before a Rust server answers a create, it has run the record's rules, written its on-call policies' runs and queued the job that opens its channels, which runs even if that server stops, so nothing a create sets off is lost when a server stops. A post into a Slack, Microsoft Teams, Mattermost or Matrix channel is counted but not timed, and an on-call page sent to a custom channel does not say which channel it went to.

| メトリクス | 種類 | 単位 | 属性 | 測るもの |
| --- | --- | --- | --- | --- |
| `notification.trigger.count` | カウンター | `1` | `notification.trigger.type`, `notification.trigger.source`, `monitor.type` | 作成され、人に通知するインシデント、アラート、エピソード |
| `notification.send.count` | カウンター | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | プロバイダーに渡した通知。`outcome` は `success`、`failure`、`not_sent` |
| `notification.send.duration` | ヒストグラム | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome`, `notification.destination`, `notification.custom_channel.id`, `notification.custom_channel.name` | プロバイダーがそれぞれを受け取るまでにかかった時間 |
| `notification.time_to_send` | ヒストグラム | `ms` | `notification.channel`, `notification.page.start`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | オンコールの呼び出しが、そのきっかけからどれだけ後にプロバイダーに届いたか |
| `notification.send.lag` | ヒストグラム | `ms` | `notification.channel`, `notification.schedule`, `notification.trigger.type`, `notification.custom_channel.id`, `notification.custom_channel.name` | 後から送る通知が、予定の時刻からどれだけ後にプロバイダーに届いたか |
| `notification.delivery.count` | カウンター | `1` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | プロバイダーが受け付けた通知の、プロバイダーが報告する最終結果 |
| `notification.delivery.duration` | ヒストグラム | `ms` | `notification.channel`, `notification.provider`, `notification.provider.config`, `notification.on_call_page`, `outcome` | プロバイダーが受け付けてから、それぞれが終わるまでの時間 |
| `oneuptime.on_call.policy_start.failure.count` | カウンター | `1` | `on_call.page.role`, `notification.trigger.type` | 新しいインシデント、アラート、エピソードが呼び出すはずだったのに開始できず、誰も呼び出されなかったオンコールポリシー |
| `oneuptime.create_chain.unfinished_at_shutdown.count` | カウンター | `1` | `notification.trigger.type` | サーバーが停止したとき、ルール、呼び出し、チャネルがまだ実行中だったインシデント、アラート、エピソード |
| `oneuptime.scheduled_maintenance.state_change.failure.count` | カウンター | `1` | `scheduled_maintenance.state_change` | 予定どおりに開始または終了できなかったメンテナンスイベント。それぞれ再試行されます |
| `oncall_shift_reminders` | カウンター | `1` | `oneuptime.oncall_shift_reminder.outcome` | オンコールのシフトのリマインダーと変更の通知。結果ごと |
| `oncall_calendar_render_duration_ms` | ヒストグラム | `ms` | `oneuptime.oncall_calendar.feed_kind` | オンコールのカレンダーフィードの作成にかかった時間 |
| `oncall_calendar_render_events` | ヒストグラム | `1` | `oneuptime.oncall_calendar.feed_kind` | 作成した各カレンダーフィードのイベント数 |

### ライブ更新

開いているページは、表示しているレコードをライブ更新で追いかけます。

This release records the pages connected and what they follow, the requests to follow records, the connections by transport, the changes queued, told and dropped, and how long a write waited to learn who could read its records before it. `oneuptime.realtime.cluster.rpc.duration` and `oneuptime.realtime.cluster.rpc.timeout.count` stay empty: a Rust server does not look for the pages listening on the other servers. It sends each change to them all, and each tells its own pages; before a write that may take a record away from someone, it asks them all who among their own pages could read it.

| メトリクス | 種類 | 単位 | 属性 | 測るもの |
| --- | --- | --- | --- | --- |
| `oneuptime.realtime.connections.active` | ゲージ | `1` | — | 現在接続しているブラウザー |
| `oneuptime.realtime.rooms.active` | ゲージ | `1` | — | 現在追いかけているレコードの種類 |
| `oneuptime.realtime.pending_events` | ゲージ | `1` | — | 現在送信を待っている変更 |
| `oneuptime.realtime.join.count` | カウンター | `1` | `oneuptime.realtime.outcome` | レコードを追いかける要求。結果ごと |
| `oneuptime.realtime.connection.count` | カウンター | `1` | `oneuptime.realtime.transport` | ライブ更新の接続。開いたトランスポート (`websocket`、`polling`) ごと、およびロングポーリングから WebSocket に移ったもの (`upgraded`) |
| `oneuptime.realtime.event.count` | カウンター | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | キューに入れた、送信した、または破棄した変更。テーブル、変更の種類、結果ごと |
| `oneuptime.realtime.cluster.rpc.duration` | ヒストグラム | `ms` | `oneuptime.realtime.outcome` | 変更を誰が追いかけているかを、サーバー同士で確かめ合うのにかかった時間 |
| `oneuptime.realtime.cluster.rpc.timeout.count` | カウンター | `1` | — | そのうち、タイムアウトしたもの |
| `oneuptime.realtime.before_write.decision.duration` | ヒストグラム | `ms` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type`, `oneuptime.realtime.outcome` | 変更が、それが触れるレコードを誰が読めるかを知るまでに待った時間 |
| `oneuptime.realtime.before_write.decision.skipped.count` | カウンター | `1` | `oneuptime.realtime.table`, `oneuptime.realtime.event_type` | 誰の読み取りも確認する必要がなかった変更 |

### ワークフロー、Runbook、Runner、AI

This release records the workflow runs and components, the runbook runs and steps, the calls to AI models and the tools OneUptime AI and its MCP server ran, and not yet the jobs a runner ran, which a runner records itself: `oneuptime.runner.job.count`, `oneuptime.runner.job.duration` and `oneuptime.runner.job.active`.

| メトリクス | 種類 | 単位 | 属性 | 測るもの |
| --- | --- | --- | --- | --- |
| `oneuptime.workflow.run.count` | カウンター | `1` | `outcome`, `mode` | ワークフローの実行。`outcome` と `mode` ごと |
| `oneuptime.workflow.run.duration` | ヒストグラム | `ms` | `outcome`, `mode` | 各実行にかかった時間 |
| `oneuptime.workflow.component.count` | カウンター | `1` | `workflow.component.id`, `outcome` | 実行したワークフローのコンポーネント。`workflow.component.id` と `outcome` ごと |
| `oneuptime.workflow.component.duration` | ヒストグラム | `ms` | `workflow.component.id`, `outcome` | それぞれにかかった時間 |
| `oneuptime.runbook.execution.count` | カウンター | `1` | `outcome` | Runbook の実行。`outcome` ごと |
| `oneuptime.runbook.execution.duration` | ヒストグラム | `ms` | `outcome` | それぞれにかかった時間 |
| `oneuptime.runbook.step.count` | カウンター | `1` | `runbook.step.type`, `outcome` | 実行した Runbook のステップ。`runbook.step.type` と `outcome` ごと |
| `oneuptime.runbook.step.duration` | ヒストグラム | `ms` | `runbook.step.type`, `outcome` | 各ステップにかかった時間 |
| `oneuptime.runner.job.count` | カウンター | `1` | `job.kind`, `job.subtype`, `outcome` | Runner が実行したジョブ。`job.kind` (`runbook` または `code_fix`) と `outcome` ごと |
| `oneuptime.runner.job.duration` | ヒストグラム | `ms` | `job.kind`, `job.subtype`, `outcome` | 各ジョブにかかった時間 |
| `oneuptime.runner.job.active` | アップダウンカウンター | `1` | `job.kind` | Runner で現在実行中のジョブ |
| `gen_ai.client.operation.count` | カウンター | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | AI モデルの呼び出し。プロバイダー、モデル、`outcome` ごと |
| `gen_ai.client.operation.duration` | ヒストグラム | `ms` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.operation.name`, `outcome` | 各呼び出しにかかった時間 |
| `gen_ai.client.token.usage` | カウンター | `1` | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.token.type` | 使用したトークン。プロバイダー、モデル、`gen_ai.token.type` ごと |
| `oneuptime.ai.tool.call.count` | カウンター | `1` | `ai.tool.name`, `outcome` | OneUptime AI が実行したツール。`ai.tool.name` と `outcome` ごと |
| `oneuptime.ai.tool.call.duration` | ヒストグラム | `ms` | `ai.tool.name`, `outcome` | それぞれにかかった時間 |
| `oneuptime.mcp.tool.call.count` | カウンター | `1` | `mcp.tool.name`, `outcome` | OneUptime の MCP サーバーが応答したツールの呼び出し。`mcp.tool.name` と `outcome` ごと |
| `oneuptime.mcp.tool.call.duration` | ヒストグラム | `ms` | `mcp.tool.name`, `outcome` | それぞれにかかった時間 |

### サインイン、制限、請求、連携

This release records the sign-in attempts, the requests the rate limits refused and the integrations a minute's run left due for a read, and not yet `oneuptime.license.sync.count`, `oneuptime.billing.webhook.count`, `oneuptime.billing.metered_report.count`, `oneuptime.billing.metered_report.pass.count`, `oneuptime.billing.metered_report.pass.duration`, `oneuptime.billing.metered_report.pass.projects_left` and `oneuptime.marketplace.usage_report.count`.

| メトリクス | 種類 | 単位 | 属性 | 測るもの |
| --- | --- | --- | --- | --- |
| `oneuptime.auth.attempt.count` | カウンター | `1` | `auth.method`, `outcome` | サインインの試行。`auth.method` と `outcome` ごと |
| `oneuptime.rate_limit.rejected.count` | カウンター | `1` | `rate_limit.scope`, `rate_limit.granularity` | レート制限で拒否されたリクエスト。`rate_limit.scope` ごと |
| `oneuptime.rate_limit.unavailable.count` | カウンター | `1` | — | Valkey が応答しないため実行できなかったレート制限のチェック |
| `oneuptime.connection_read.due_unclaimed` | ヒストグラム | `1` | `connection.kind`, `reason` | スケジュールされた読み取りの時刻になったのに、その分の実行が次に回した連携。`connection.kind` と `reason` ごと |
| `oneuptime.license.sync.count` | カウンター | `1` | `outcome` | Enterprise のライセンスの確認。`outcome` ごと |
| `oneuptime.billing.webhook.count` | カウンター | `1` | `billing.event.type`, `outcome` | 処理した請求プロバイダーのイベント。`billing.event.type` と `outcome` ごと |
| `oneuptime.billing.metered_report.count` | カウンター | `1` | `billing.product`, `outcome` | 請求に送った使用量のレポート。`billing.product` と `outcome` ごと |
| `oneuptime.billing.metered_report.pass.count` | カウンター | `1` | `event` | すべてのプロジェクトを回る毎日の使用量レポートの処理。`event` は `started` または `finished` |
| `oneuptime.billing.metered_report.pass.duration` | ヒストグラム | `s` | — | 一回の処理にかかった時間 |
| `oneuptime.billing.metered_report.pass.projects_left` | ゲージ | `1` | — | 進行中の処理がまだレポートしていないプロジェクト |
| `oneuptime.marketplace.usage_report.count` | カウンター | `1` | `marketplace.provider`, `outcome` | クラウドのマーケットプレイスに送った使用量のレポート。`marketplace.provider` と `outcome` ごと |

## トラブルシューティング

:::details 何も届かない
エンドポイントとヘッダー (または `none`) の両方が設定されていること、Docker Compose では各サービスの `DISABLE_TELEMETRY_FOR_*` スイッチが `false` であることを確認します。次に、OneUptime を再起動します。起動時、ヘッダーを読み取れない場合や何も送らない場合は、警告をログに書き、その理由を伝えます。
:::

:::details 「この OneUptime を監視」がオンなのに、何も届かない
Admin Dashboard のそのページは、わかる場合は理由を表示します。環境が専用のエンドポイントを指定していて、サービスが代わりにそこへ送っている。`DISABLE_TELEMETRY_INGESTION` が `true` で、このサーバーがテレメトリを取り込まない。またはプロジェクトの取り込みキーが削除された、無効にされた、または期限切れになっていて、スイッチをオフにしてからもう一度オンにすると新しいキーが作られる。グローバルプローブは、OneUptime への次のチェックイン (一分以内) で送信を始めます。
:::

:::details メトリクスのポートが応答しない
OneUptime は起動時に、理由を一行でログに書きます。設定がポートではない、別のプロセスがポートを使っている、またはサービス自身のテレメトリがオフになっている、のいずれかです。Docker Compose ではポートは公開されないため、OneUptime の Docker ネットワークからスクレイプし、プローブのものはそのサーバーの `127.0.0.1` でスクレイプします。
:::

:::details ServiceMonitor や PrometheusRule が作られなかった
クラスターに Prometheus Operator の CRD がなく、`helm install` が表示したノートにそう書かれています。kube-prometheus-stack がインストールする Prometheus Operator をインストールしてから、もう一度 `helm upgrade` を実行します。
:::

:::details Prometheus が ServiceMonitor をスクレイプしない
Prometheus は、ServiceMonitor とルールをラベルで選びます。そのラベル (`release: kube-prometheus-stack` など) を `metrics.serviceMonitor.labels` と `metrics.prometheusRule.labels` に入れます。
:::

:::details OneUptime のプロジェクトで件数が増え続けるだけ
メトリクスが累計値で届いています。 [OneUptime のプロジェクト](#oneuptime-のプロジェクト) のように、メトリクスのテンポラリティを `delta` に設定します。
:::

## 次のステップ

:::cards
- [通知配信メトリクス](/docs/self-hosted/notification-delivery-metrics): 通知のメトリクスが数えるものと、それに設定する SLO。
- [PromQL](/docs/telemetry/promql): プロジェクトで、これらのメトリクスをグラフにしてクエリします。
- [メトリクス モニター](/docs/monitor/metrics-monitor): これらのどれにでもアラートを設定します。
- [アーキテクチャ](/docs/self-hosted/architecture): これらのメトリクスを送るサービス。
:::
