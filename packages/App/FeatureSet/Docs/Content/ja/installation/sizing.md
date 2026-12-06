# サイジングとキャパシティプランニング

[Helm チャート](https://artifacthub.io/packages/helm/oneuptime/oneuptime)を使って Kubernetes 上でセルフホストする OneUptime の CPU、メモリ、ディスクを計画します。3 つのデータストア (**ClickHouse**、**PostgreSQL**、**Valkey**) とアプリケーションを別々にサイジングし、下のいずれかの段階から始めて、実際の数値が得られたら調整してください。

> [!IMPORTANT]
> チャートのデフォルト値は本番向けのサイジングではありません。`scale` プロファイルがなければ、動くサービスは **CPU とメモリを少しだけリクエストし** (合計で約 2 CPU と 4 GiB)、PostgreSQL と ClickHouse にはメモリのリミットがなく、**25 Gi** の小さなボリュームしか割り当てられません。これはどのクラスターにもインストールできるようにするためです。試用を超える用途では、 [開始時の段階](#開始時の段階) がテレメトリに応じて示す `scale` プロファイルとボリュームを設定してください。

代わりに 1 台のサーバーで Docker Compose を使ってインストールしている場合は、サイジングはもっと簡単です。[要件](/docs/installation/docker-compose#要件)を参照してください (推奨はメモリ 16 GB、8 コア、ディスク 400 GB)。

:::cards
- [各データストアを大きくする要因](#各データストアを大きくする要因): 3 つのストアは、それぞれ別のものに応じて大きくなります。
- [開始時の段階](#開始時の段階): テレメトリに合わせた `scale` プロファイルとボリューム。
- [高可用性](#高可用性): 各データストアのレプリカとフェイルオーバー。
- [保持期間](#保持期間とストレージへの影響): ディスクを何倍にもする設定。
:::

## インストールをサイジングする

:::steps
1. 送信するテレメトリの量、つまり 1 日あたりのログ、メトリクス、トレースの GB 数を把握します。できれば小さなインストールで測定してください。
2. 何日間保持するかを決めます。保持期間は ClickHouse のディスクを何倍にもします ([保持期間](#保持期間とストレージへの影響)を参照)。
3. [ストレージの計算式](#ストレージの計算式)で ClickHouse のディスクを計算し、続いてそれぞれのセクションから PostgreSQL と Valkey の分を見積もります。
4. [開始時の段階](#開始時の段階)で自分のテレメトリと保持期間を探し、そこにある `scale` プロファイルとボリュームを Helm の values に設定します。
5. 必要なデータストアで[高可用性](#高可用性)を有効にし、実際の使用状況を見ながら調整します。
:::

## 各データストアを大きくする要因

OneUptime を本番で動かすには 3 つのデータストアが必要です。それぞれ別のものに応じて大きくなるので、個別にサイジングしてください。

```mermaid title="各データストアが大きくなる要因"
flowchart TB
    Tel["ログ、<br/>メトリクス、<br/>トレース"] -->|"取り込みレート<br/>× 保持期間"| CH[("ClickHouse")]
    State["モニター、<br/>インシデント、<br/>ユーザー"] -->|"エンティティ<br/>数と履歴"| PG[("PostgreSQL")]
    Work["キュー、<br/>キャッシュ、<br/>セッション"] -->|"キューの深さ"| VK[("Valkey")]
```

| データストア | 保存するもの | サイズを決めるもの |
| --- | --- | --- |
| **ClickHouse** | すべてのテレメトリ (ログ、メトリクス、トレース、例外、プロファイル) | テレメトリの **取り込みレート × 保持期間** 。ストレージの約 95% を占め、最大のコストになります。 |
| **PostgreSQL** | 設定と状態 (モニター、インシデント、アラート、ユーザー、チーム、プロジェクト、ワークフロー、ステータスページ、ダッシュボード) | テレメトリの量ではなく、 **エンティティ数と履歴** 。ゆっくり大きくなります。 |
| **Valkey** | キャッシュ、作業キュー、セッション | **キューの深さとアクティブなセッション** 。メモリ依存で控えめです。信頼できる唯一のデータ源ではありません。 |

OneUptime の実行にオブジェクトストレージ (S3、MinIO) が必要になることはありません。Helm チャートでは、ClickHouse は古いテレメトリを、コールドティアとして自分の S3、GCS、Azure のバケットに保持できます。 [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering) を参照してください。オブジェクトストレージへのバックアップにもバケットが必要です。CloudNativePG 用の Barman Cloud プラグイン、または ClickHouse 用の [clickhouse-backup](https://github.com/Altinity/clickhouse-backup) です。チャート自身の CloudNativePG バックアップ (`postgresOperator.cnpg.backup`) はボリュームスナップショットを取得し、オブジェクトストレージを必要としません。CloudNativePG は古いスナップショットを削除しないため、自分で整理してください。そうしないと増え続けます。

## ClickHouse: 最大の要因

ストレージのほぼすべてとメモリの大部分は ClickHouse に使われます。ログの 1 行、メトリクスの各ポイント、トレースの各スパン、各例外がすべてそこに保存されるからです。

### ストレージの計算式

```text
ClickHouse disk ≈ (daily raw telemetry GB ÷ compression) × (retention days + 1) × replicas × 1.3 (headroom)
```

毎晩深夜の削除までは、もう一日分がディスクにあります ([保持期間](#保持期間とストレージへの影響)を参照)。圧縮率はシグナルによって異なります。[開始時の段階](#開始時の段階)では、ログとメトリクスを合わせた 3 としています。

| シグナル | 一般的な圧縮率 | 変動の要因 |
| --- | --- | --- |
| ログ | 約 5:1 | ログはよく圧縮されます。 |
| メトリクス | 約 2:1 | ラベルの **カーディナリティ** が高いと、生の量以上の速さでディスクとメモリが膨らみます。ラベルのカーディナリティは低く保ってください。 |
| トレース | 両者の中間 | 送信するスパン属性によります。 |

### 計算例

**10 個のクラスター** からなるフリートで、各クラスターに約 10 ノードと INFO レベルでログを出す 100 個の Pod があるとすると、おおよそ **クラスターあたり 30 日で 50〜150 GB の生ログ** (クラスターあたり 1 日約 1.7〜5 GB) が生成されます。フリート全体では、メトリクスとトレースを加えて圧縮したあとで、おおよそ **1 日あたり 5〜15 GB の圧縮済みテレメトリ** を見込んでください。

| 保持期間 | レプリカ 1 つ | レプリカ 2 つ + 30% の余裕 |
| --- | --- | --- |
| 30 日 | ~150〜450 GB | **~0.4〜1.2 TB** |
| 90 日 | ~0.45〜1.35 TB | **~1.2〜3.5 TB** |

ストレージは **保持期間に比例して** 増えます。90 日の期間は 30 日の約 3 倍のコストになります。

サーバーが動き始めたら、 **Admin Dashboard → OneUptime のヘルス → 容量** に、ClickHouse のディスクの使用率、過去 30 日間の推移、いっぱいになる時期が表示されます。マスター管理者には、80% に達したとき、または 14 日以内にいっぱいになると予測されたときにメールが届き、90% に達したときにもう一度届きます。 [ClickHouse のディスク](/docs/self-hosted/clickhouse-disk) を参照してください。

### メモリとディスクの種類

- **NVMe か SSD を使ってください。** テレメトリは書き込みが多く、集計の読み取りが集中的に発生します。回転ディスク上の ClickHouse では性能が追いつきません。
- **ClickHouse には十分なメモリを割り当ててください。** 集計クエリは大量のメモリを使います。目安として、*ホット*な (最近クエリされた) 圧縮済みデータの 25〜50% のメモリを用意し、本番のフリートでは実用上の下限を 16 GB としてください。
- **メトリクスのカーディナリティを管理してください。** ClickHouse のメモリとディスクの両方に対して、最も効果の大きい要因です。メトリクスを収集する場所で低カーディナリティのラベル規約を徹底し、アクティブな系列の数を監視してください。

## PostgreSQL: 設定と状態

PostgreSQL が保存するのはテレメトリではなく、設定と運用上の状態です。そのため増加はゆっくりで、ClickHouse と比べて小さいままです。大規模なインストールでも、通常は数十 GB 程度に収まります。小規模なインストールならデフォルトの **25 Gi** ボリュームで十分です。大規模な場合は、インシデントとアラートの履歴の余裕を含めて 50〜100 GB を計画してください。

解決済みのインシデントとアラートは、各プロジェクトが保持期間を選ぶまで残ります。すべてのプロジェクトに上限を設けるには、**Admin Dashboard → 設定 → サーバー → データ保持** で **最長保持期間** を設定してください。[サーバー全体の上限](/docs/incidents/settings#サーバー全体の上限) を参照してください。

アプリ、ワーカー、プローブのレプリカが多いと、ストレージより先にデータベース接続が足りなくなることがあります。各 Pod はデフォルトで最大 50 の接続を開き、同梱の PostgreSQL は 500 まで許可します。まさにこのために、チャートにはオプションの接続プーラー **PgBouncer** (`pgbouncer.enabled`) が含まれています。レプリカが多いインストールでは有効にしてください。

## Valkey: キャッシュ、キュー、セッション

キャッシュ層では、Redis 7.2 の BSD ライセンスのフォークである [Valkey](https://valkey.io) を、キャッシュ、作業キュー、セッションストアとして実行します。Redis プロトコルのサーバーであれば代わりに使え、以下のサイジングはどちらにも当てはまります。Valkey は **メモリ依存** で、永続化は **デフォルトで無効** です。信頼できる唯一のデータ源ではなく、再構築できます。キューの深さと同時セッション数でサイジングしてください。ほとんどのインストールでは 2〜8 GB のメモリで足ります。チャートは Valkey に 4 Gi のメモリリミットを与え、そのデータを 75%（3 GiB、`valkey.maxmemory`）までに抑えます。そこに達すると書き込みを拒否します。エビクションポリシーは `noeviction` なので、持続的な負荷でキューが詰まったときはメモリを監視してください。`scale` プロファイルが `medium` 以上の新規インストールでは、キュー専用の 2 つ目の Valkey (`valkey.queue`) も動かします。ボリュームに保存されるため、再起動してもキューの作業は残ります。独自に設定しない限りキャッシュと同じリソースを使い、動かすかどうかは `valkey.queue.enabled` で決まります。

## アプリケーションのコンピュート

データストアのほかに、ステートレスなワークロードもサイジングします。`resources` を自分で設定するまでは、いずれも **小さなリクエストとメモリのリミット** で動きます。アプリと各プローブは 4 Gi、ワーカーとテレメトリライターは 3 Gi、イングレスゲートウェイは 2 Gi で、CPU のリミットはありません。ワークロードの `resources` に設定した内容はこれらすべてを置き換えるので、リクエストとリミットは一緒に設定してください。レプリカは 1 つですが、テレメトリライターだけは 2 つです。

| ワークロード | values のキー | 増える要因 |
| --- | --- | --- |
| App: ダッシュボード、API、取り込み | `app` | ユーザー、API 呼び出し、受信するテレメトリ |
| ワーカー (アプリから分離した場合) | `worker` | テレメトリとバックグラウンドジョブの処理 |
| プローブ | `probes` | アクティブなモニターの数 |
| イングレスゲートウェイ | `nginx` | リクエスト量 |
| テレメトリライター (有効にした場合) | `telemetryWriter` | 負荷では増えません。すべてのテレメトリの挿入を ClickHouse にまとめて送るため、ClickHouse が受け止められる量に合わせてサイジングします |

いずれも Node.js で動き、Node.js はヒープの大きさをコンテナのメモリ上限（`resources.limits.memory`）に合わせます。上限の 75%、最小 256 MB、最大 8096 MB です。上限がない場合、ヒープは 8096 MB まで大きくなれます。上限の残りは、Node.js がヒープの外で使うメモリのためのものです。ヒープを自分で選ぶには、`NODE_OPTIONS` に `--max-old-space-size=` と MB 単位のサイズを、サービスの `extraEnv` で設定します（Docker Compose では、オーバーライドファイルでサービスの `environment` に設定します）。この値は、上限から決まるサイズより優先されます。

チャートには **KEDA** が同梱されており、アプリ、ワーカー、プローブ、グローバル Runner をキューの滞留に応じてスケールできます。`keda.enabled` と、各サービス自身の `keda.enabled` (たとえば `app.keda.enabled`) をあわせて有効にしてください。`scale` プロファイルを使う場合、そのプロファイルが動かすワーカー、クリティカルワーカー、テレメトリライター、取り込み層は `keda.enabled` だけで KEDA に載ります。これらの `keda.enabled` は最初は未設定で、`false` にすると KEDA から外せます。まだ KEDA がないクラスターでも、同じインストールで KEDA も入ります。チャートの [KEDA ガイド](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Docs/Keda.md)を参照してください。KEDA が管理しないサービスは、代わりに CPU またはメモリのオートスケーラー (`autoscaling`) を使えます。

アプリのレプリカにスティッキーセッションを設定する必要はありません。ページはライブ更新を 1 本の WebSocket で開きます。リクエストは 1 回だけで、その後の接続は応答したアプリの Pod にとどまります。WebSocket をブロックするネットワークでは、ブラウザーは HTTP ロングポーリングに切り替えます。ロングポーリングのリクエストはすべて同じアプリの Pod に届く必要があり、イングレスゲートウェイがそれらを 1 つの Pod にとどめます。最初のリクエストへのゲートウェイの応答が、応答したアプリの Pod を示す `oneuptime_realtime_route` Cookie を設定し、ページのその後のリクエストは、その Pod が動いている間はその Pod に届きます。これはゲートウェイからアプリへの接続プールを通じて行われます。`nginx.upstreamKeepalive.enabled: false` にすると、ゲートウェイは各リクエストをどのアプリの Pod にも送り、ロングポーリングはアプリのレプリカが 1 つのときしか機能しません。ゲートウェイの代わりに独自のイングレスコントローラーがアプリへリクエストを送る場合 (`nginx.enabled: false`)、そこで `/realtime` に Cookie アフィニティを設定してください。

## 多数のモニターを動かす

各プローブの各ワーカーは、チェックの時刻が来たモニターをバッチ単位でアプリの Pod に求め、時刻が来た各モニターはそのうちちょうど 1 つのワーカーに渡されます。毎分チェックするモニターはすべて毎分の始まりに一斉に時刻を迎えるため、重要なのは丸 1 分ぶんのモニターをどれだけ速く配れるかです。以下の数値は、39,700 のモニター (毎分チェックする 28,200 と 5 分ごとの 11,500) を、レプリカ 20 のプローブ 1 つで、混雑したデータベースのように各データベース文をアイドル状態のマシンより 50 ms または 100 ms 遅くして測定したものです。

### モニターをより大きなバッチで配る

各プローブの取得上限 (Helm チャートでは `monitorFetchLimit`、それ以外では `PROBE_MONITOR_FETCH_LIMIT`) を 10 から 50 に上げてください。すると各リクエストがほぼ同じコストで 5 倍のモニターを配ります。アプリ Pod 3 つ、データベース文が 50 ms 遅い条件で、毎分の 28,200 のモニターは 19 秒以内に配られ (上限 10 では 44 秒)、5 分ごとに時刻を迎える 39,700 のモニターも 19 秒以内に配られました (上限 10 では 57 秒)。このときプローブのレプリカは最大で「ワーカー数 × 取得上限」のチェックを同時に実行し、ワーカー 3 つなら 150 です。そのためのメモリーを与えるか、レプリカを追加してください。

```yaml
probes:
  one:
    monitoringWorkers: 3
    monitorFetchLimit: 50
```

### スケジューリングの上限はデフォルトのままにする

`PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS` (`app.probeSchedulingMaxConcurrentRequests`) は、各アプリ Pod が同時に処理するプローブのリクエスト数です。データベースプールの 5 分の 1、つまり 50 のうち 10 です。上限は Pod ごとにあるため、追加したアプリ Pod はそれぞれ自分の上限を持ち込みます。39,700 すべてが同時に時刻を迎え、データベース文が 100 ms 遅い条件で、1 つのプローブが受け取ったモニターは、アプリ Pod 1 つで毎秒 313、3 つで 659、6 つで 763 でした。上限を 20 に上げると 7% 増えました。単独のプローブは Pod のすべての枠を使え、競合するプローブ同士は枠を公平に分け合います。Test Monitor の実行には専用の枠が 2 つあるため、モニターがどれだけ混んでいても、テストはプローブの 10 秒ごとのティックのうちにプローブに届きます。上限を上げるのは、データベースに余裕があるのにプローブのリクエストが枠を待ち続けるときだけにし、その際は Pod のデータベースプールも一緒に増やしてください。

### プローブは 1 つか複数か

各モニターは、チェック元として必要なプローブに割り当ててください。時刻が来た各モニターは、同時にいくつのレプリカが求めても、そのプローブのレプリカ 1 つだけに渡されます。そのため、多数のレプリカを持つプローブ 1 つでも、多数のプローブと同じように追いつけます。モニターが遅れているのに枠を待つリクエストがない場合は、プローブが不足しています。レプリカを追加するか、時刻が来たモニターの数に応じて KEDA に各プローブをスケールさせてください。

### プローブが待っているものでオートスケールする

アプリのポートの `/metrics/probe-scheduling` は、直近 1 分間の全アプリ Pod の状況を合算します。CPU とメモリーに加えて、その `queueDepth` に応じて KEDA でアプリ Pod をスケールし、モニターの配布が遅れたらアラートを出してください。

```yaml
keda:
  enabled: true
app:
  keda:
    enabled: true
    probeSchedulingQueueDepthThreshold: 5
```

| フィールド | 示す内容 |
| --- | --- |
| `queueDepth` | いま枠を待っているプローブのリクエスト数 (全アプリ Pod)。数分間 0 を超えるなら、アプリ Pod を追加します。 |
| `slotWaitP95Ms` | リクエストが枠を待った時間 (最も混んでいるアプリ Pod)。 |
| `refusalsPerMinute` | ビジーと応答されたプローブのリクエスト数。 |
| `reconnectsAskedPerMinute` | プローブの接続に再接続を求めた応答の数。次のリクエストが別のアプリ Pod に届くようにするためのもので、アプリ Pod が詰まっている間は毎秒数回です。数分間 0 を超えるなら、アプリ Pod を追加します。 |
| `dispatchLagP95Seconds` | モニターが、間隔によって時刻を迎えた時点からどれだけ遅れて配られたか。待っているリクエストがないのに最短の間隔に近いなら、プローブのレプリカを追加します。 |
| `monitorsLateByAnIntervalPerMinute` | 丸 1 間隔遅れて配られたモニター数。つまり飛ばされたチェックです。 |
| `monitorTestWaitP95Seconds` | Test Monitor の実行がプローブを待った時間。 |

## 開始時の段階

一日に送るテレメトリの量と保持期間を表で探し、その行の `scale` プロファイルとボリュームを Helm の values に設定します。「プロファイルの値」と書かれたボリュームは、プロファイルが新しいインストールに割り当てるものです。それ以外は `clickhouse.persistence.size` と `postgresql.primary.persistence.size` で自分で設定してください。Helm チャートの [サイジングのページ](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/sizing.md) にも同じ表があり、各プロファイルが動かすものもすべて載っています。

| 一日あたりのテレメトリ (圧縮前) | 保持期間 | `scale` | ClickHouse のボリューム | PostgreSQL のボリューム | Pod のリクエスト (最小) | Docker Compose |
| --- | --- | --- | --- | --- | --- | --- |
| 7 GB まで | 15 日 | `small` | 50Gi (プロファイルの値) | 25Gi (プロファイルの値) | 1.9 CPU、3.9 GiB | `docker-compose.yml` |
| 7 GB まで | 30 日 | `small` | 100Gi | 25Gi (プロファイルの値) | 1.9 CPU、3.9 GiB | `docker-compose.yml` |
| 30 GB まで | 15 日 | `medium` | 200Gi (プロファイルの値) | 100Gi (プロファイルの値) | 10.2 CPU、20.8 GiB | `docker-compose.yml` と `docker-compose.scale.yml` |
| 30 GB まで | 30 日 | `medium` | 400Gi | 100Gi (プロファイルの値) | 10.2 CPU、20.8 GiB | `docker-compose.yml` と `docker-compose.scale.yml` |
| 30 GB まで | 90 日 | `medium` | 1200Gi | 100Gi (プロファイルの値) | 10.2 CPU、20.8 GiB | `docker-compose.yml` と `docker-compose.scale.yml` |
| 100 GB まで | 30 日 | `large` | 2 つのシャードそれぞれに 1Ti (プロファイルの値) | 500Gi (プロファイルの値) | 45.3 CPU、147.3 GiB | なし |
| 100 GB まで | 90 日 | `large` | 2 つのシャードそれぞれに 2Ti | 500Gi (プロファイルの値) | 45.3 CPU、147.3 GiB | なし |
| 400 GB まで | 90 日 | `petabyte` | 4 つのシャードそれぞれに 4Ti (プロファイルの値) | 2Ti (プロファイルの値) | 121.0 CPU、380.0 GiB | なし |

ClickHouse のボリュームは、測定したインストールではなく [ストレージの計算式](#ストレージの計算式) から出したものです。 [決める前に測定する](#決める前に測定する) のとおり、自分のディスクを見て調整してください。`large` と `petabyte` の行は、新しいインストールで `highAvailability: true` が必要です。これにより ClickHouse は Altinity オペレーター上で、プロファイルのシャード数と、各シャード二つのレプリカで動きます。これらのボリュームは各レプリカのもので、`clickhouseOperator.altinity.persistence.size` で設定し、PostgreSQL のものは `postgresOperator.cnpg.persistence.size` で設定します。

リクエストは、オートスケーリングで増える前の最少の Pod 数での、OneUptime の Pod と組み込みデータベースのリクエストです。`highAvailability` では、オペレーターがデータベースをより多くの Pod で動かし、それぞれが独自にリクエストします。PostgreSQL のインスタンス三つ、ClickHouse の各シャードのレプリカ二つ、ClickHouse Keeper のノード三つです。Docker Compose はすべてを一台のサーバーで動かすため、`medium` までで、行に記載されたファイルを使います ([Docker Compose](/docs/installation/docker-compose) を参照)。

プロファイルが大きさを決めるのは新しいボリュームだけです。すでにボリュームがあるインストールでは、大きいサイズを設定して `helm upgrade` を実行してください。ストレージクラスが許す場合、チャートは各ボリュームをその場で拡張します。

これらの段階は OneUptime のバックエンドのサイジングです。監視対象の各クラスターにインストールするエージェントについては [Kubernetes エージェント](/docs/telemetry/kubernetes-agent)のページで説明しており、送信するデータ量を減らす方法も紹介しています。

## 高可用性

チャートに組み込まれたデータストアは、どの `scale` プロファイルでも、デフォルトでは **単一インスタンス** で動きます。新しいインストールでは、`highAvailability: true` というひとつの設定で PostgreSQL と ClickHouse を高可用性にできます:

| データストア | 高可用性の構成 |
| --- | --- |
| **PostgreSQL** | `highAvailability: true` で、同梱の [CloudNativePG](https://cloudnative-pg.io) オペレーター (`postgresOperator.cnpg.enabled`) 上で **3 インスタンス** (`postgresOperator.cnpg.instances`) で動きます。プライマリ 1 つとホットスタンバイ 2 つで、自動フェイルオーバーが働きます。 |
| **ClickHouse** | `highAvailability: true` で、同梱の [Altinity](https://github.com/Altinity/clickhouse-operator) オペレーター (`clickhouseOperator.altinity.enabled`) 上で **シャードあたり 2 つ以上のレプリカ** (`clickhouseOperator.altinity.cluster.replicasCount`) で動きます。同梱の ClickHouse Keeper は、クォーラムのために **3 ノード** で動きます。1 ノードのディスクやメモリが限界になったら、シャード (`shardsCount`) を追加してください。 |
| **Valkey** | `highAvailability: true` でキューにはボリューム上の専用の Valkey が割り当てられますが、チャートは Valkey を複製しないため、キャッシュは **単一の Pod** のままです。フェイルオーバーするキャッシュが必要な場合は、Sentinel 付きの自分の Redis または Valkey (`externalValkey.sentinel`)、またはマネージドサービスのプライマリエンドポイント (`externalValkey`) を OneUptime の接続先に指定します。クラスターモードのエンドポイントは使えません。 |

> [!WARNING]
> `highAvailability: true` はデータを移動しません。既存のインストールでは、単一インスタンスのデータベースはそのまま残り、インストール時のメモに、それぞれをオペレーターに移すアップグレードが表示されます。手順はチャートのガイドにあります。[PostgreSQL](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) 用と [ClickHouse](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md) 用があります。自分でどちらかのオペレーターを有効にすると新しい空のデータベースが起動するため、データが移るまでチャートはそれを拒否します。

## 保持期間とストレージへの影響

テレメトリの保持期間は、 **日数で数える ClickHouse の TTL** です。どのエディションにもプロジェクトのデフォルトがあり、 **プロジェクト設定 > テレメトリと APM > データ保持** (**デフォルトの保持期間（日数）**) で設定します。何も設定しない場合は 15 日です。[Enterprise Edition](/docs/self-hosted/enterprise) ではオーバーライドを追加できます。シグナル別 (ログ、トレース、メトリクス、プロファイル)、ログの重大度とトレースのステータス別、サービスやリソース別です。

ログ、メトリクス、トレース、例外、プロファイルは、保持期間が終わったあとの最初の深夜 0 時 (ClickHouse サーバーの時刻) に 1 日分ずつ削除されます。これにより、期限切れになるまでの間、ClickHouse が数時間ごとに各日のデータを書き直さずに済みます。保持期間はそれぞれ別々に終わります。90 日間保持されるエラーのトレースが、同じ日の残りのトレースをディスクに残し続けることはありません。深夜 0 時の直前には、保持期間より最大 1 日多いデータがまだディスクに残っています。ログ、メトリクス、トレース、例外、プロファイルは **保持日数 + 1** でサイジングしてください。

保持期間は ClickHouse のストレージを何倍にもするので、ディスクをサイジングする前に決めてください。古いテレメトリを安価なストレージに置くには、ClickHouse がボリュームを使い切るにつれて、Helm チャートがそれを自分の S3、GCS、Azure のバケットに移せます。 [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering) を参照してください。コンプライアンスのために数年間保持する場合は、保持期間を延ばして ClickHouse のストレージ (またはそのバケット) をそれに合わせるか、任意の外部アーカイブにエクスポートしてください。

## 決める前に測定する

テレメトリの量は、アプリケーションログの詳細さ、namespace の数、スクレイプ間隔、どこかで DEBUG ログが有効になっているかどうかによって大きく変わります。上の段階は出発点として扱い、 **少なくとも 4 週間は自分の環境からデータを収集し**、シグナルごとに実際の 1 日あたりの GB を測定してから、実データに基づいて保持期間とストレージをサイジングしてください。

Once OneUptime runs, **Admin Dashboard → OneUptime Health → Capacity** measures this for you, under **Capacity plan**. It adds up the telemetry each of the last 30 days took, works out what ClickHouse's disk settles at, and holds both, with the capacity checks, to the starting tiers above. It names the `scale` profile that fits, says what it measured and over which days, and prints the change: on Kubernetes, a `helm upgrade` that sets `scale` and, when ClickHouse's volume has no room for half again as much as its data settles at, the volume's size; on Docker Compose, the `config.env` lines to add before `npm start`.

## 次のステップ

:::cards
- [Docker Compose](/docs/installation/docker-compose): 1 台のサーバーにインストールする場合の要件。
- [セルフホストのアーキテクチャ](/docs/self-hosted/architecture): コンポーネントがどのように連携するか。
- [Kubernetes エージェント](/docs/telemetry/kubernetes-agent): クラスターのテレメトリを送信するコレクター。
- [Enterprise Edition](/docs/self-hosted/enterprise): 保持期間のオーバーライドとその他の Enterprise 機能。
:::
