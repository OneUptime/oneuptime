# PromQL でメトリクスをクエリする

PromQL は Prometheus のクエリ言語で、メトリクスをチャートにする人の多くがすでに知っている言語です。OneUptime は PromQL でプロジェクトのメトリクスを読み取ります。使える場所は、メトリクスの **PromQL** タブと、Grafana をはじめ Prometheus データソースに対応したツールなら何でも接続できる、Prometheus 互換の API です。

:::cards
- [クエリを書く](#クエリを書く): メトリクスのページで PromQL を実行し、結果をグラフかテーブルで見ます。
- [メトリクスの命名規則](#メトリクスの命名規則): OpenTelemetry の名前と属性が PromQL でどう読まれるか。
- [Grafana を接続する](#grafana-を接続する): OneUptime を Prometheus データソースとして追加します。
- [制限](#制限): クエリが読み取れる量と、かけられる時間。
:::

## 仕組み

PromQL タブと Grafana は同じ API に問い合わせます。OneUptime は、呼び出し元がプロジェクトのメトリクスを読み取れることを確認し、呼び出し元が読み取れるサービスだけを読み取り、Prometheus と同じ方法でクエリを評価します。

```mermaid title="PromQL クエリからメトリクスへ、そして戻るまで"
flowchart TB
    T["PromQL タブ、<br/>Grafana または curl"] --> A["/api/prometheus:<br/>呼び出し元を確認"]
    A --> E["Prometheus と同じ<br/>方法でクエリを評価"]
    E --> M["呼び出し元が読める<br/>サービスに限って<br/>プロジェクトの<br/>メトリクスを読み取る"]
    M --> R["Prometheus の<br/>形式で応答"]
```

## 始める前に

- **届いているメトリクス。** [OpenTelemetry](/docs/telemetry/open-telemetry) で送るか、[ホスト用 OpenTelemetry Collector](/docs/telemetry/host-otel-collector) などのエージェントから送ります。
- **メトリクスを読み取れるロール。** プロジェクト所有者、プロジェクト管理者、プロジェクトメンバー、閲覧者、テレメトリ管理者、テレメトリメンバー、テレメトリ閲覧者のいずれか、または Read Metrics 権限を持つカスタムロール。一部のサービスに限定されたロールは、それらのサービスのメトリクスだけを読み取ります。
- **Grafana やスクリプトから使う場合は、プロジェクトの API キー。** 上記のロールのいずれか、または Read Metrics 権限を持つキーが必要です。[API キーを作成する](/docs/api-reference/api-reference#api-キーを作成する) を参照してください。OneUptime Cloud では、API キーには **Growth** プランが必要です。

## クエリを書く

:::steps
### PromQL を開く

**メトリクス** を開き、**PromQL** タブをクリックします。

### クエリを入力する

エディターに入力するか、**例** から 1 つ選ぶか、プロジェクトのメトリクスを PromQL での名前で一覧表示する **メトリクス名を追加** から始めます。

### 実行する

**クエリを実行** をクリックするか、Ctrl+Enter (Mac では ⌘+Enter) を押します。**グラフ** は時間範囲全体にわたってクエリを描画し、**テーブル** は時間範囲の終わりの時点での各系列の値を表示します。
:::

手始めに使えるクエリをいくつか紹介します。

```text title="PromQL"
# Requests per second, by service
sum by (job) (rate(http_requests_total[5m]))

# The 95th percentile of a latency histogram
histogram_quantile(0.95, sum by (le) (rate(http_server_request_duration_seconds_bucket[5m])))

# The five hosts using the most memory
topk(5, system_memory_usage)
```

実行できないクエリについては、何が問題でどこにあるのかをエディターが示します。たとえば `rate(http_requests_total)` では、この関数には `[5m]` のような範囲が必要だと表示されます。

## クエリが何も見つけないとき

Prometheus は、メトリクス名の打ち間違いにも、静かな時間帯にも、同じように空の結果を返します。OneUptime は、そのどちらなのかを伝えます。理由は、**PromQL** タブ、[ダッシュボードウィジェット](/docs/dashboards/data-sources) の設定、[メトリクス モニター](/docs/monitor/metrics-monitor) ではクエリの下に、ウィジェットそのものではデータがないことを伝える行の下に表示されます。

| 表示される内容 | 対処方法 |
| --- | --- |
| `http_requsts_total` というメトリクスはありません。`http_requests_total` のことでしょうか？ | 候補の名前をクリックすると、クエリに書いた名前がその名前に置き換わります。候補がない場合は、そのメトリクスが送信されているかを確認してください。 |
| `http_requests_total` にラベル `staus_code` はありません。このメトリクスには `status_code`, `method` があります。 | メトリクスにあるラベルを使ってください。書いたラベルに近いものから順に並びます。 |
| `http_requests_total` にはこの時間範囲にデータがありますが、`method="PUT"` に一致するものはありません。 | 値を確認してください。メトリクスにこのラベルはありますが、この値になることはありません。 |
| `http_requests_total` は存在しますが、この時間範囲にはデータがありません。 | もっと長い時間範囲で見るか、何がそのメトリクスを送信しているかを確認してください。 |
| `rate()` には範囲内に少なくとも 2 つのデータポイントが必要ですが、`[1m]` にある `http_requests_total` のデータポイントはそれより少なくなっています。`[5m]` を試してください。 | 長いほうの範囲を使ってください。OpenTelemetry は、特に指定がなければメトリクスを毎分 1 回送信するため、`[1m]` に入る点は 1 つだけのことがよくあります。 |
| `histogram_quantile()` にはラベル `le` が必要ですが、このクエリでは省かれています。 | バケットを集計するときは、このラベルを残してください: `sum by (le) (...)`。 |
| このクエリのメトリクスとラベルは存在しますが、この時間範囲には結果がありません。 | 名前は合っています。クエリの残りの部分を確認してください。`> 0.5` のような比較に当てはまる系列がないのかもしれません。 |

- **伝えるのは、あなたが読み取れるものだけです。** 読み取れないサービスのメトリクスは、あなたにとっては存在しないものになります。
- **[公開ダッシュボード](/docs/dashboards/sharing) が伝えるのは、データがないことだけです。** プロジェクトにどのメトリクスやラベルがあるかは、訪問者には伝えません。
- **Grafana には理由が表示されません。** API は、空の結果に Prometheus と同じように応答します。理由を読むには、**PromQL** タブでクエリを実行してください。

## メトリクスの命名規則

OneUptime はメトリクスを OpenTelemetry の方式で保存します。PromQL は、Prometheus 自身の OpenTelemetry サポートが付けるのと同じ名前でメトリクスを読み取るため、Prometheus 向けに書いたクエリがここでもそのまま動きます。

| OneUptime での表記 | PromQL での表記 |
| --- | --- |
| `1` 単位のゲージ `system.cpu.utilization` | `system_cpu_utilization_ratio`、または `system_cpu_utilization` |
| `By` 単位のゲージ `system.memory.usage` | `system_memory_usage_bytes`、または `system_memory_usage` |
| カウンター `http.requests` | `http_requests_total`、または `http_requests` |
| `s` 単位のヒストグラム `http.server.request.duration` | `http_server_request_duration_seconds_bucket`（`le` 付き）、`_count`、`_sum`、または `_seconds` のない同じ名前 |
| サマリー `rpc.latency` | `rpc_latency` (`quantile` 付き)、`_count`、`_sum` |
| 属性 `http.route` | ラベル `http_route` |
| リソース属性 `service.name` | ラベル `resource_service_name` と `job` |
| リソース属性 `service.instance.id` | ラベル `resource_service_instance_id` と `instance` |

- **メトリクス名とラベル名のドットとダッシュは、アンダースコアになります。** 保存されているとおりの名前でメトリクスやラベルを指定するには、Prometheus 3 と同じく引用符で囲みます。たとえば `{"http.requests", "http.route"="/checkout"}` です。
- **単位は名前の一部です**。Prometheus 3 と OpenTelemetry Collector が書くとおり、`s` は `_seconds`、`By` は `_bytes`、`By/s` は `_bytes_per_second`、`%` は `_percent` を付けます。`1` 単位のゲージは `_ratio`、カウンターは `_total` で終わり、`{request}` のように波かっこで囲んだ単位は何も付けません。単位のない名前でもメトリクスは見つかり、**メトリクス名を追加** は各メトリクスを単位付きで一覧にします。
- **デルタカウンターは、クエリの時間範囲の開始時点から合算されます。** そのため `rate()` と `increase()` は、デルタカウンターもほかのカウンターと同じように読み取れます。
- **指数ヒストグラム** には `_count` と `_sum` がありますが、バケットはありません。
- **系列は、stale としてマークされたところで終わります**。Prometheus と同じ動作です。コレクターの Prometheus レシーバーが、スクレイプの失敗や系列の消失によって staleness マーカーを送ると、セレクターはその時点から次のサンプルまで、その系列について何も見つけません。最後の値が、セレクターがさかのぼる 5 分間その系列の値として使われることはありません。範囲、`rate()`、`_over_time` 関数は、サンプルだけを読み取ります。

## Grafana を接続する

:::steps
### API キーを作成する

OneUptime で **プロジェクト設定 → 詳細 → API キー** を開き、**API キーを作成** をクリックします。キーには、テレメトリを読み取れるロールか、Read Metrics 権限を与えます。

### Prometheus データソースを追加する

Grafana で **Connections → Data sources → Add data source** を開き、**Prometheus** を選びます。

### サーバーの URL を入力する

**Prometheus server URL** に、OneUptime のアドレスの後ろに `/api/prometheus` を付けたものを設定します。OneUptime Cloud では `https://oneuptime.com/api/prometheus` です。**PromQL** タブには、自分のサーバーのアドレスがコピーボタン付きで表示されます。

### API キーを送る

**HTTP headers** でヘッダー `Authorization` を追加し、値には `Bearer`、スペース 1 つ、API キーを続けて入力します。Basic 認証も使えます。ユーザー名は何でもよく、パスワードに API キーを指定します。

### スクレイプ間隔を設定する

**Interval behavior** の **Scrape interval** に、メトリクスが送信される間隔を設定します。OpenTelemetry の SDK なら、特に指定していないかぎり `60s` です。Grafana は 15 秒と見なすため、そこでは `$__rate_interval` が 1 分になり、毎分 1 回送信されるメトリクスでは `rate()` が見つける点が足りません。

### 保存してテストする

**Save & test** をクリックします。Grafana がクエリを実行し、データソースが動作していることを知らせます。
:::

ほかの Prometheus クライアントも同じように使えます。curl の場合は次のとおりです。

```bash title="OneUptime の Prometheus API にクエリする"
curl -H "Authorization: Bearer $ONEUPTIME_API_KEY" \
  "https://oneuptime.com/api/prometheus/api/v1/query?query=up"
```

## API

API は `/api/prometheus` の下で、Prometheus HTTP API のルートに `GET` または `POST` で応答します。

| ルート | 応答する内容 |
| --- | --- |
| `/api/v1/query` | ある 1 時点でのクエリ (`time`、既定は現在)。 |
| `/api/v1/query_range` | `start` から `end` まで、`step` ごとのクエリ。 |
| `/api/v1/series` | `match[]` が選択する系列。 |
| `/api/v1/labels` | `match[]` が選択する系列、またはすべてのメトリクスのラベル名。 |
| `/api/v1/label/<name>/values` | 1 つのラベルの値。`__name__` ではメトリクス名を一覧表示します。 |
| `/api/v1/metadata` | 各メトリクスの種類、ヘルプ、単位。 |

時刻は Unix 秒または RFC 3339、期間は秒数または `15s` のような期間で指定し、応答は Prometheus の形式です。`/api/v1/status/buildinfo` は Prometheus 3 サーバーとして応答します。ルールとアラートは空です。OneUptime は [モニター](/docs/monitor/metrics-monitor) でアラートを出すためです。

応答は数秒間保持されます。時刻が現在のクエリ、または範囲が現在で終わるクエリは、最大で 15 秒に 1 回だけ評価され、同じクエリを送り同じサービスを読み取れる全員で共有されます。1 時間を超える範囲は最大で 30 秒に 1 回、1 日を超える範囲は 45 秒に 1 回、1 週間以上の範囲は 60 秒に 1 回評価されます。そのため、ダッシュボードを見ている人たちは 1 つの応答を共有し、最新のポイントはその秒数だけ古いことがあります。それより前の時刻や範囲のクエリは、問い合わせたとおりの時刻で応答します。保持された応答で答えたクエリは、1 分あたり 12,000 件のリクエストには数えられますが、1,200 件の上限には数えられません。

## 対応している PromQL の機能

- **セレクター**: すべてのマッチャー (`=`、`!=`、`=~`、`!~`)、範囲、`offset`、`@` (`start()` と `end()` を含む)、サブクエリ。
- **演算子**: 算術演算、比較 (`bool` を含む)、`and`、`or`、`unless`、および `on`、`ignoring`、`group_left`、`group_right` によるベクトルマッチング。
- **集約**: `sum`、`avg`、`min`、`max`、`count`、`group`、`stddev`、`stdvar`、`topk`、`bottomk`、`quantile`、`count_values`。`by` または `without` と組み合わせて使えます。
- **関数**: `rate`、`irate`、`increase`、`delta`、`idelta`、`deriv`、`predict_linear`、`histogram_quantile`、すべての `*_over_time` 関数、`changes`、`resets`、`absent`、`label_replace`、`label_join`、`sort`、`clamp`、`round`、数学関数、日付関数など。

`histogram_count()` など、Prometheus のネイティブヒストグラム用の関数は使えません。OneUptime はヒストグラムをバケット付きで保存しており、それを `histogram_quantile()` と、`_count` および `_sum` の系列が読み取ります。

## 制限

すべてのクエリには上限があるため、パネルの多いダッシュボードでも OneUptime に過負荷をかけることはありません。

| 制限 | 値 |
| --- | --- |
| 範囲クエリの 1 つの系列に含まれる点 | 11,000 |
| 1 つのクエリが読み取って保持できるサンプル | 5,000,000 |
| 1 つのセレクターが読み取れるメトリクスのデータポイント | 1,000,000 |
| 1 つの一覧に含められるメトリクス、ラベル、値 | 10,000 |
| ラベルや値の一覧の元になるメトリクスのデータポイント（新しい順） | 10,000,000 または 2 GB |
| 読み取りにかけられる時間 | 30 秒 |
| 評価にかけられる時間 | 30 秒 |
| セレクターが系列の最新のサンプルを探してさかのぼる時間 | 5 分 |
| クエリで省略したときのサブクエリのステップ | 1 分 |
| 1 つのプロジェクトが 1 分間に送れるリクエスト | 12,000 |
| 1 分間のリクエストのうち、保持された応答で答えないもの | 1,200 |

## トラブルシューティング

:::details Grafana でデータソースが動作しないと表示される
URL が `/api/prometheus` で終わっていること、`Authorization` ヘッダーに `Bearer`、スペース、API キーが入っていることを確認してください。メトリクスを読み取れるロールを持たないキーは拒否されます。**プロジェクト設定 → 詳細 → API キー** でキーにロールを与えてください。
:::

:::details エクスプローラーにあるメトリクスで何も見つからない
PromQL での名前は、保存されている名前のドットの部分がアンダースコアになります。また、ヒストグラムは `_bucket`、`_count`、`_sum` を通して読み取ります。PromQL タブの **メトリクス名を追加** には、すべての名前が PromQL での表記で一覧表示されます。
:::

:::details "The query reads more than 1,000,000 metric points"
クエリが、1 回の読み取りで保持できる量を超えるデータを求めています。ラベルのマッチャーを追加するか、時間範囲を短くするか、より大きなステップを使ってください。
:::

:::details "This project sent more queries this minute than OneUptime answers."
このプロジェクトのダッシュボード、Grafana、スクリプトが、この 1 分間に、保持された応答で答えられないリクエストを合わせて 1,200 件を超えて送ったか、全体で 12,000 件を超えて送りました。パネルは次の 1 分で再び読み込まれます。上限を超えないよう、ダッシュボードの更新間隔を長くしてください。
:::

## 次のステップ

:::cards
- [メトリクスエクスプローラー](/docs/telemetry/metrics-explorer): クエリを書かずにメトリクスをチャートにします。
- [メトリクス モニター](/docs/monitor/metrics-monitor): メトリクスや PromQL の式でアラートを出し、系列ごとにインシデントを開きます。
- [外部データソース](/docs/dashboards/data-sources): このプロジェクトのメトリクスや外部の Prometheus に対する PromQL を、ダッシュボードでチャートにします。
- [LogQL](/docs/telemetry/logql): LogQL でログを検索します。Grafana の Loki データソースからも使えます。
:::
