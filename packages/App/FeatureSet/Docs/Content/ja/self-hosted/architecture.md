# アーキテクチャ

セルフホストの OneUptime は、いくつかのコンテナで構成されます。すべてのリクエストが入ってくる ingress が 1 つ、処理を担うアプリのイメージが 1 つ、モニターのチェックを実行するプローブ、そしてデータストアです。このページでは、それらがどう組み合わさるか、それぞれが何をするか、どの接続がネットワークの境界を越えるかを説明します。

```mermaid title="セルフホストの OneUptime"
flowchart TB
    People["利用者とブラウザ"]
    Senders["テレメトリーの<br/>送信元:<br/>OpenTelemetry、<br/>Fluent Bit、<br/>syslog、<br/>エージェント"]
    Targets["監視対象:<br/>内部と公開"]
    subgraph Install["あなたのネットワーク"]
        direction TB
        Ingress["Ingress<br/>(Nginx、TLS)"]
        App["アプリ<br/>ダッシュボード、<br/>ステータスページ、<br/>API、取り込み、<br/>バックグラウンドジョブ"]
        Runner["グローバル Runner"]
        Probe["プローブ"]
        subgraph Data["データストア"]
            direction LR
            Postgres[("PostgreSQL<br/>設定、状態、<br/>キュー")]
            ClickHouse[("ClickHouse<br/>ログ、<br/>メトリクス、<br/>トレース")]
            Valkey[("Valkey<br/>(任意)<br/>キャッシュ、<br/>カウンター、<br/>ロック")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"ジョブの取得、<br/>結果の送信"| App
    Probe -->|"作業の取得、<br/>結果の送信"| App
    Probe -->|"HTTP、<br/>TCP、ping、<br/>DNS、SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## この図が示すこと

- 利用者は **ingress** を通じて OneUptime にアクセスします。ingress は TLS を終端し、各リクエストをアプリに振り分けます。対象は Dashboard、ステータスページ、API、そしてテレメトリーの送信先となるすべての取り込みエンドポイントです。
- **アプリ** は、状態とバックグラウンドジョブのキューを PostgreSQL に、テレメトリーを ClickHouse に保持します。キャッシュ、カウンター、ロックは、Valkey (Redis 7.2 の BSD ライセンスのフォーク) が動いている場合はそこにあり、Valkey はライブ更新も伝えます。Helm チャートは Valkey を実行します。Docker Compose では有効にした場合だけで、それ以外はアプリが自分で保持します。
- **プローブ** はクラスター内 (推奨) やネットワーク内の別の場所で実行できます。プローブで監視できるのは次のものです。
  - ファイアウォールの内側にある内部/プライベートのサービス。
  - インターネット上の外部/公開リソース。
- プローブの結果はアプリに送られ、PostgreSQL のキューに入り、バックグラウンドジョブによってデータストアに書き込まれます。ネットワーク内の別の場所にあるプローブは、ingress を経由して OneUptime の URL でアプリに到達します。
- テレメトリー (メトリクス、トレース、ログなど) は同じアプリが取り込み、ClickHouse に保存します。

> [!NOTE]
> 同梱のものではなく外部の PostgreSQL、Valkey (または Redis)、ClickHouse を使う場合、アプリは代わりに外部のエンドポイントに接続します。論理的な流れは変わりません。

## コンポーネント

| コンポーネント | Docker Compose のサービス | Helm チャート | 役割 |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | TLS を終端し、ホスト名とステータスページのドメインを提供し、すべてのリクエストをアプリに振り分けます。 |
| アプリ | `app` | `app` | Dashboard、ステータスページ、API と取り込みのエンドポイント、そして分離しない限りバックグラウンドジョブも担います。 |
| Worker | `app` の一部 | `worker` (既定ではオフ) | バックグラウンドジョブを専用の Pod で実行し、重いキュー処理が API リクエストと競合しないようにします。 |
| Critical worker | `app` の一部 | `criticalWorker` (medium の scale プロファイル以上でオン) | オンコールの呼び出しとエスカレーション、プローブの結果、テレメトリーモニターの評価、新しいインシデントのフォローアップを専用の Pod で処理し、大量のテレメトリーがあってもこれらが遅れないようにします。 |
| Telemetry writer | `app` の一部 | `telemetryWriter` (既定ではオフ) | ClickHouse へのすべての挿入を行う固定サイズの層で、ワーカーがどれだけスケールしても挿入数を一定の範囲に保ちます。 |
| プローブ | `probe-1` | `probes` | モニターのチェックを実行し、結果を送り返します。同梱のプローブはすべて、全プロジェクトが使えるグローバルプローブです。 |
| Browser runner | `browser-runner` | `browserRunner` of each of `probes` | The browsers a probe runs its synthetic monitors in, beside the probe. Only that probe reaches it. |
| グローバル Runner | `global-runner` | `globalRunner` | [グローバル Runner](/docs/runbooks/agents#グローバル-runner) です。自社の Runner を選ばないすべてのプロジェクトの JavaScript のステップを、それぞれインターネットにしかアクセスできないサンドボックスで実行し、Runner を選ばないすべてのコードリポジトリで OneUptime AI のコード修正を実行します。専用のキーを持ち、サーバーのそれ以外のものは何も持ちません。Bash、SSH、kubectl のステップは、実行すべき場所にインストールした [Runner](/docs/runbooks/agents) で実行されます。 |
| PostgreSQL | `postgres` | `postgresql`、または `postgresOperator.cnpg` | プロジェクト、モニター、インシデント、ユーザー、その他すべての設定と状態。バックグラウンドジョブのキュー。 |
| ClickHouse | `clickhouse` | `clickhouse`、または `clickhouseOperator.altinity` | ログ、メトリクス、トレース、例外、プロファイル、モニターのログ。 |
| Valkey | `valkey` | `valkey` (既定ではオフ) | キャッシュ、カウンター、ロック、保留中のプッシュの受領確認のような短期間の状態。Valkey が動いている場合です。アプリのレプリカを 2 つ以上にするには必要です。 |
| ClamAV | `clamav` | `clamav` (既定ではオフ) | 送信されたファイルを保存する前にマルウェアがないかスキャンします。有効にしたときだけ動きます。Docker Compose では `COMPOSE_PROFILES=clamav`、Helm では `clamav.enabled` です。 |
| SIP Voice Gateway | `sip-voice-gateway` | `sipVoiceGateway` (既定ではオフ) | OneUptime の電話を自社の SIP 電話システム経由でかけ、音声はサーバー上で生成します。電話事業者に接続できないインストール向けです（[エアギャップ環境のSMSと通話](/docs/self-hosted/air-gapped-sms-and-calls) を参照）。有効にしたときだけ動きます。Docker Compose では `COMPOSE_PROFILES=sip-voice-gateway`、Helm では `sipVoiceGateway.enabled` です。 |

アプリの役割はすべて同じイメージです。Docker Compose はそれらを 1 つの `app` コンテナで実行し、Helm チャートでは worker と telemetry writer をそれぞれ独立したデプロイメントとして実行できます。各層のサイズの決め方は [サイジングとキャパシティプランニング](/docs/installation/sizing) を参照してください。

## バックグラウンドジョブ

OneUptime が自ら行うことのほとんどは、PostgreSQL のキューを通じてバックグラウンドジョブとして実行されます。オンコールの呼び出しとエスカレーション、ハートビートのチェック、購読者への通知、プローブの結果、ワークフロー、Runbook、そして OneUptime が自身についてマスター管理者に送るアラートです。

`DISABLE_QUEUE_WORKERS=true` で実行しない限り、サーバーはキューを処理します:

- **Docker Compose:** `app` コンテナがキューを処理します。`docker-compose.scale.yml` の `worker` プロファイルを使う場合は、`DISABLE_QUEUE_WORKERS=true` を設定すると、代わりに `worker` コンテナが処理します。
- **Kubernetes:** `app` Pod がキューを処理します。`worker.enabled` では、チャートが `app` Pod に `DISABLE_QUEUE_WORKERS=true` を設定し、代わりに `<release>-worker` Pod が処理します。

`WORKER_QUEUES` は、サーバーがジョブを受け取るキューを指定します。これにより、人を呼び出すジョブを大量のテレメトリーとは別に実行できます。medium の scale プロファイル以上では、チャートが `<release>-critical-worker` Pod を動かします。この Pod はオンコールの呼び出しとエスカレーション、プローブの結果、テレメトリーモニターの評価、新しいインシデントのフォローアップだけを受け持ち (`WORKER_QUEUES=critical`)、`app` と `worker` の Pod はそれらのキューをこの Pod に任せます (`WORKER_QUEUES=-critical`)。こうすると、大量のテレメトリーがあっても呼び出しは遅れません。Docker Compose では、`docker-compose.scale.yml` の `critical-worker` プロファイルが同じことをします。

エンタープライズ版では、 **Admin Dashboard > OneUptime のヘルス > バックグラウンドキュー** に、各キューのジョブを受け取っているワーカーの数と、それぞれが実行しているリリースが表示されます。

### どのサーバーもキューを処理しないとき

どのサーバーもキューからジョブを受け取らないと、そのジョブは待ち続けて一つも実行されませんが、キューは落ち着いて見えます。スケジュールされたジョブごとに、そこで待つのは次の実行一つだけなので、待機中として数えられるものがほとんどないからです。 **OneUptime のヘルス** の上部、`npm run doctor`、`HelmChart/Public/diagnose.sh` はそのようなキューを示し、オンコールの呼び出しや通知がその中にある場合は直すべきものとして示します。また、ワーカーが接続しているのにキューのスケジュールされたジョブが五分以上遅れているときや、マスター管理者にアラートと容量のメールを送る OneUptime 自身のチェックが 15 分間実行されていないときも、そう示します。

サーバーにもう一度キューを処理させるには:

- **Docker Compose:** `config.env` で `DISABLE_QUEUE_WORKERS=false` を設定し、`app` コンテナに処理させます。または `worker` コンテナを残します。`npm start` と `npm run update` がそれらを残すよう、`config.env` に `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` と `COMPOSE_PROFILES=worker` を書きます。それから `npm start` を実行します。`worker` コンテナが動いている場合は、`npm run logs -- worker` でそのログを読みます。
- **Kubernetes:** ワーカーの Pod がジョブを受け取らない理由を確認します:

  ```bash
  kubectl get pods -l app=<release>-worker
  kubectl logs deploy/<release>-worker
  ```

  再起動を繰り返す Pod は、メモリーが足りないことがよくあります。`worker.resources` を上げてから、`helm upgrade` を実行します。

そのキューが `WORKER_QUEUES=-critical` によってクリティカルワーカーに任されたもの (`WorkerCritical`、`MonitorIngest`、`TelemetryMonitorEvaluation`、`RecordCreatedFollowUp`) である場合、直し方は代わりにクリティカルワーカーを示します。Docker Compose では、`COMPOSE_PROFILES` に `critical-worker` が含まれていることを確認して `npm start` を実行し、`npm run logs -- critical-worker` でそのログを読みます。それらのキューのジョブが失敗する理由がそこに書かれています。Kubernetes では、同じ方法で `<release>-critical-worker` Pod がジョブを受け取らない理由を確認し、そのログでそれらのキューのジョブが失敗する理由を確認します。再起動を繰り返す Pod には `criticalWorker.resources` を上げます。クリティカルワーカーの処理が遅れているときは、OneUptime のヘルスが、Docker Compose では `CRITICAL_WORKER_REPLICAS` を、Kubernetes では `criticalWorker.keda.maxReplicas` または `criticalWorker.replicaCount` を示します。

OneUptime はワーカーを PostgreSQL で数えます。各ワーカーは、キューのジョブを受け取っていることを 30 秒ごとにそこに記録します。それを読めないとき、OneUptime はキューを正常と言う代わりにそう伝えます。 **OneUptime のヘルス** の上部、`npm run doctor`、`HelmChart/Public/diagnose.sh` は **キューワーカー** を実行できなかったチェックとして示し、バックグラウンドキューのページはそのワーカーを不明と表示します。

### スケジュールされたジョブが止まった、または失敗し続けるとき

OneUptime は、これらのキューでおよそ 240 のスケジュールされたジョブを実行します。オンコールのエスカレーション、ハートビートのチェック、保持期間の処理、証明書の更新、そしてエンタープライズ版ではバックアップです。各実行は、OneUptime 自身のテレメトリーをどこかに送っているかどうかに関係なく、いつ始まり、どれだけかかり、どう終わったかを PostgreSQL に記録します。 **Admin Dashboard > OneUptime のヘルス > スケジュール済みジョブ** には、どのエディションでも、すべてのジョブが、そのスケジュール、最後の実行、その終わり方、連続して失敗した実行の数とともに一覧表示されます。

**OneUptime のヘルス** の上部、`npm run doctor`、`HelmChart/Public/diagnose.sh` は次のものを示します:

- 間隔三回分のあいだ開始されていないジョブ。次の実行がキューに入っていない可能性があります。どのサーバーも処理していないキューのジョブは、上記のそのキューの検出事項に任されます。
- 直近三回の実行が失敗したか時間切れになったジョブと、その最後のエラー。失敗した実行はもう一度実行されません。ジョブの次のスケジュールされた実行が再試行になります。
- 前の実行がまだ続いていたために直近三回の実行がスキップされたジョブ。実行にジョブのスケジュールが許すより長くかかっているため、ジョブはスケジュールより少ない頻度でしか実行されていません。

開始されていない、または失敗し続けるジョブは、オンコール、エスカレーション、ハートビートのジョブなら直すべきもの、それ以外なら確認する価値のあるものです。スキップされたジョブは確認する価値のあるものです。所有者への通知のジョブのように、仕事があるときだけディスパッチャーが実行するジョブが、実行されていないと示されることはありません。示されるのはそのディスパッチャーです。新しいインストールでは、実行が記録されていないジョブは間隔三回分が過ぎるまで示されません。

止まったジョブは、次の実行がキューに入れば再び実行されます。キューを処理する各サーバーは、起動時にすべてのジョブの次の実行をキューに入れ、なくなった実行は予定の時刻から数秒以内に入れ直します。キューに入れられなかった各実行は、`Could not queue the run of` を含むエラーとしてログに記録されます。ジョブが失敗する理由を知るには、それらのサーバーのログでジョブの名前を探します:

- **Docker Compose:** `npm run logs -- app`。`worker` コンテナがキューを処理している場合は `npm run logs -- worker`。
- **Kubernetes:** `kubectl logs deploy/<release>-app`。`worker.enabled` が設定されている場合は `kubectl logs deploy/<release>-worker`。

### バックグラウンドジョブが失敗し続けるとき

最後の試行の後で最終的に失敗した各バックグラウンドジョブは、データ、最後のエラー、最後に記録したログの行とともに、キューごとに PostgreSQL に保持されます。エラーとログの行からは秘密情報が取り除かれます。キューが保持するのは最新の失敗したジョブ 100 件で、`MonitorIngest` と `TelemetryMonitorEvaluation` は最新の 50 件、監査ログは下で説明するようにそれより多く保持します。制限時間で止まり、猶予時間内に戻った実行は失敗ではありません。

**Admin Dashboard > OneUptime のヘルス > バックグラウンドキュー** には、どのエディションでも、直近一時間に失敗したバックグラウンドジョブが一覧表示されます。それぞれが直近 15 分間とその一時間に失敗した回数、最初と最後に失敗した時刻、最後に失敗した理由です。数えられるのは、キューが保持している失敗したジョブだけです。一つのキューのジョブが直近 15 分間に 10 件以上失敗すると、 **OneUptime のヘルス** の上部、`npm run doctor`、`HelmChart/Public/diagnose.sh` は、そのキュー、最後に失敗したジョブとそのエラーを、確認する価値のあるものとして示します。エンタープライズ版では、 **Admin Dashboard > OneUptime のヘルス > バックグラウンドキュー** にそのキューが失敗中として表示され、直近一時間の失敗がそれより少ないキューはその件数とともに表示されます。キューが保持している失敗したジョブは、どれだけ古くても、もうキューを赤くしません。

ジョブが失敗する理由を知るには、一覧に表示されるエラーを読み、次に上記のコマンドで、キューを処理するサーバーのログを読みます。各失敗は、ジョブの名前とともに `Queue job failed` として記録されます。エラーが示すもの (多くはメールサーバー、Webhook、または OneUptime を拒否しているほかのサービス) を直します。ジョブが失敗しなくなると、一時間が過ぎるにつれて件数は減っていきます。

直したら、失敗したジョブをもう一度実行します。一覧の各ジョブには、その失敗したジョブをそれぞれもう一度実行する **再試行** と、確認した後にそれらをデータとともに削除する **破棄** があります。どちらも、キューが保持しているそのジョブの失敗したジョブすべてに、どれだけ古くても作用します。エンタープライズ版では、 **バックグラウンドキュー** でキューの横にある **失敗を表示** が、そのキューの失敗したジョブを **すべて再試行** と **すべて破棄** とともに表示します。これらを使えるのはマスター管理者だけで、 **Admin Dashboard > OneUptime のヘルス > ヘルスログ** に、使うたびに誰が、どのキューとジョブで、何件のジョブに使ったかが記録されます。このためにキューのダッシュボード (`ENABLE_QUEUE_DASHBOARD`) はもう必要ありません。

### 監査ログのエントリを保存できなかったとき

ワーカーは各監査ログのエントリを ClickHouse に保存します。ClickHouse が挿入を拒否すると、そのエントリを持つジョブは約一日のあいだ再試行されます。それでも失敗したジョブは、監査ログの失敗したジョブとして、どれだけ古くても最新の 10,000 件まで保持されます。再起動、デプロイ、新しいワーカーによって削除されることはもうありません。そのエントリはほかのどこにも保存されていません。

監査ログがそのようなジョブを保持している間は、 **OneUptime のヘルス** の上部と `npm run doctor` が、少なくとも何件のエントリがあるかとともにそう伝えます。各ジョブは一件以上のエントリを持っています。ClickHouse が再び挿入を受け付けるようになったら (たとえばディスクに空きができたら)、 **OneUptime のヘルス** の最初のページで、その検出事項の下にある **再試行** を選びます。各ジョブがもう一度実行され、ワーカーが保存するとエントリが監査ログに表示されます。時刻は保存された時刻になります。エンタープライズ版では、 **バックグラウンドキュー** の `AuditLogWrite` キューの失敗にある **すべて再試行** でも同じことができます。 **破棄** はエントリを完全に削除します。どちらもマスター管理者だけが行え、 **Admin Dashboard > OneUptime のヘルス > ヘルスログ** に使うたびに記録されます。

### プロセスが再起動を繰り返すとき

OneUptime のすべてのサーバープロセス (アプリと、分けて実行している場合はワーカー、取り込み、テレメトリーライター) は、10 秒ごとに Valkey へ報告します。バージョン、メモリー、イベントループがブロックされていた時間です。 **Admin Dashboard > OneUptime のヘルス > プロセス** には、どのエディションでも、それらが直近 24 時間の各実行の終わり方とともに一覧表示されます。停止した、正常にシャットダウンせずに終了した、クラッシュした、またはエラーの最初の行とともに起動に失敗した、のいずれかです。起動の失敗は一日のあいだ一覧に残るため、直した後でも理由を読めます。

**OneUptime のヘルス** の上部、`npm run doctor`、`HelmChart/Public/diagnose.sh` は次の場合に伝えます:

- コンテナまたは Pod が、正常にシャットダウンせずに終了した、クラッシュした、または起動に失敗した実行の後、一時間に 3 回以上再起動した。10 回からは直すべきものです。ローリングアップグレード、スケールアウト、`docker compose restart` は数えません。これらは各プロセスを正常に停止するか、新しい Pod を起動するためです。
- プロセスが、直近三回の報告のそれぞれでコンテナのメモリ上限の 90% より多くを使っていた。Node.js で動く以前のリリースのプロセスでは、ヒープの 90% より多くを使っていた。
- プロセスのイベントループが、直近三回の報告のそれぞれで一秒以上ブロックされていた。
- ある役割のプロセスがしばらく報告しておらず、最後のプロセスが正常に停止しなかった。

正常にシャットダウンせずに終了した実行は、強制終了されたものです。最も多いのはメモリー不足で、ヘルスチェックの失敗やノードの喪失のこともあります。最後にメモリーの 90% 以上を使っていた場合、OneUptime はおそらくメモリーが足りなくなったと伝えます。プロセスにより多くのメモリーを与えるには:

- **Docker Compose:** OneUptime のコンテナにはメモリ上限がないため、サーバーのメモリを増やします。小さなサーバーでは、代わりに低 RAM プロファイルをオンにします: `config.env` で `ONEUPTIME_COMPOSE_OVERLAY=low-ram` と `SERVER_PRODUCTS=monitoring-and-status-pages` を設定してから、`npm start` を実行します。このプロファイルでは各コンテナにメモリ上限があります: アプリの上限を引き上げるには、`docker-compose.override.yml` の `app` の下に `mem_limit` を設定してから、`npm start` を実行します。コンテナが停止する前に記録したものは `docker compose logs app` で読めます。
- **Kubernetes:** values の `app.resources.limits.memory` (それらの Pod では `worker`、`telemetryWriter`、`ingest` の下の同じ値) を上げてから、`helm upgrade` を実行します。Pod が最後の再起動の前に記録したものは `kubectl logs --previous <pod>` で読めます。

Valkey が停止していると、ページはプロセスを一覧表示できず、OneUptime のヘルスはそれを実行できなかったチェックとして一覧表示します。

### OneUptime の各部分が異なるリリースや設定で動いているとき

アップグレードの後、それに追従しなかった OneUptime の部分は古いリリースを実行し続けます。イメージをプルできない新しい Pod (古い Pod が配信を続けます)、古いタグに固定されたワーカー、再作成されなかったコンテナ、自分で起動したグローバルプローブや Runner などです。 **Admin Dashboard > OneUptime のヘルス > バージョン** には、どのエディションでも、このサーバーのリリース、ビルド、エディション、すべてのサーバープロセス、すべてのグローバルプローブとそのレプリカ、すべてのグローバル Runner、そして PostgreSQL、ClickHouse、Valkey がそれぞれ報告するバージョンが一覧表示されます。サーバーと異なるリリースの部分には印が付き、更新方法が示されます。

**Admin Dashboard > OneUptime のヘルス > グローバルプローブ** には、どのエディションでも、グローバルプローブとグローバル Runner がまとめて一覧表示されます: それぞれが接続しているかどうか、サーバーと比べたリリース、最後に確認された日時です。グローバルプローブの行には、遅れているかどうか、報告しているレプリカの数、そのうち問題のあるものの数、どれだけ忙しいか、破棄した結果の数、それらを動かすオートスケーラーも示されます。プローブや Runner を名指しする OneUptime のヘルスの検出事項はその行にあり、それぞれから直し方のある概要が開きます。Runbook とコードの両方がオフの間は、Runner で動く作業がないため、Runner は一覧に表示されません。

**Admin Dashboard > OneUptime のヘルス > グローバルプローブ** には、どのエディションでも、 **プローブのレプリカ** の下に、過去 5 分以内に報告した接続中の各プローブの各レプリカが、報告した内容とともに一覧表示されます: リリース、最後に報告した日時、何が問題か、いつから動いているか、同時に実行しているチェック、シンセティックのブラウザーのチェック、ネットワークデバイスのポーリングの数とその上限、送信を待っている結果と起動以降に破棄した結果、最長の停滞、メモリ、Ping とブラウザーの実行ができるかどうかです。OneUptime のヘルスの検出事項が対象とする数値は、結果やチェックが失われた場合は赤で、それ以外は黄色で示されます。OneUptime のヘルスは、接続中のすべてのグローバルプローブのレプリカを先に読み取り、次に最後に報告したカスタムプローブのレプリカを、合わせて最大 200 個のプローブまで読み取ります。そのため、多くのカスタムプローブが接続していても、グローバルプローブの検出事項が漏れることはありません。

各サーバープロセスは、自身の設定として読み取ったものも報告します。 **OneUptime のヘルス** の上部、`npm run doctor`、`HelmChart/Public/diagnose.sh` は次の場合に伝えます:

- サーバープロセスが 10 分を超えて異なるバージョンで並行して動いている。各バージョンの役割とホストを示します。ローリングアップグレードは数分以内に Pod を置き換えるため、報告されません。
- すべてのプロセスが共有すべき設定が、10 分を超えてプロセス間で異なっている。`ENCRYPTION_SECRET`、`ONEUPTIME_SECRET`、`DATABASE_NAME`、`CLICKHOUSE_DATABASE`、`HOST`、`HTTP_PROTOCOL`、そしてアプリ、取り込み、ワーカーのプロセス間の `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` です。検出事項は設定とそれぞれの側のプロセスを示し、値は示しません。各プロセスは鍵付きのフィンガープリントを比較し、値やその単純なハッシュは比較しません。フィンガープリントがサーバーの外に出ることはありません。
- `NODE_TLS_REJECT_UNAUTHORIZED=0`、または出荷時の `ENCRYPTION_SECRET` が、一部のプロセスで設定され、ほかのプロセスでは設定されていない。どのプロセスが応答しても、それらのプロセスを示します。
- いずれかのプロセスで設定の値が無効である。代わりに既定値を使っている役割を、`DATABASE_MAX_OPEN_CONNECTIONS (worker)` のように示します。
- サーバーのリリースが 10 分間動いた後で、接続しているグローバルプローブがサーバーのリリースとマイナーバージョン一つ以上離れたリリースを実行している、またはそのレプリカが 10 分間異なるリリースで並行して動いている。サーバーのプレリリース版とテストビルドは比較しません。

すべての部分を一つのリリースと同じ設定にそろえるには:

- **Docker Compose:** 各設定を `config.env` で一度だけ設定し、一つのサービスに対してそれを設定している `docker-compose.override.yml` があればそこから取り除いて、`npm start` を実行します。`config.env` が指定するリリース (`APP_TAG`) で、すべてのコンテナが再作成されます。`npm run update` は、Docker Compose が実行しているプローブと Runner も更新します。
- **Kubernetes:** 各設定を、一つのコンポーネントの `extraEnv` ではなく、values ですべてのコンポーネントに対して一度だけ設定し、`helm upgrade` を実行します。新しい Pod が古い Pod を置き換えないときは、`kubectl rollout status deployment/<name>` と `kubectl describe pod <pod>` で理由がわかります。変更した Secret の古い値を持ち続けている Pod は、再起動すると新しい値を読み込みます: `kubectl rollout restart deployment/<name>`。
- **自分で起動したプローブまたは Runner:** サーバーのリリースの `oneuptime/probe:<release>` または `oneuptime/runner:<release>` をプルし、起動し直します。

## ネットワークの外への接続

設定を変えない限り、次の 5 つの接続が行われます。

- アプリは 1 日に 1 回、新しいリリースが出ているかを GitHub の API (`api.github.com`) に問い合わせます。また、OneUptime が公開したセキュリティアドバイザリも読み取り、実行中のバージョンに影響するものがあればマスター管理者に知らせます ([アップデートとセキュリティの確認](/docs/self-hosted/update-checks))。これを止めるには、Helm チャートでは `updateCheck.disabled: true` を、Docker Compose では `config.env` に `DISABLE_UPDATE_CHECK=true` を設定します。
- アプリは 1 日に 1 回、インストールのアドレスと実行中のバージョンを `oneuptime.com` に伝えます。セキュリティ上の問題があるリリースをまだ実行しているインストールを、OneUptime が把握するためです。ユーザー、プロジェクト、監視データについては何も送信されません。これを止めるには、Helm チャートでは `instanceCheckIn.disabled: true` を、Docker Compose では `config.env` に `DISABLE_INSTANCE_CHECK_IN=true` を設定します。
- 「セキュリティパッチと新リリースについて通知する」にチェックを入れたまま (最初はチェックが入っています) サインアップすると、その人の名前とメールアドレス、入力した会社名と電話番号、そしてインストールのアドレスとバージョンが `oneuptime.com` に送られます。インターネットに接続できないネットワークでは、チェックを外してください。上記の毎日の通信をオフにすると、フォームにこの項目は表示されなくなり、何も送信されません。
- Kubernetes では、プローブはクラスター自身の DNS の次に、公開リゾルバーの `8.8.8.8` と `1.1.1.1` を使います。すべての名前解決を自分の DNS にとどめるには、`dnsConfig.nameservers` を `[]` に設定します。
- 各プローブは、まだインターネットに接続できるかを google.com、facebook.com、microsoft.com、youtube.com、apple.com に問い合わせます。問い合わせるのは、起動時、十分ごと、そして公開アドレスのチェックが失敗した後です ([プローブがインターネットに接続できなくなったとき](/docs/probe/custom-probe#プローブがインターネットに接続できなくなったとき))。これを止めるには、Helm チャートでは `probes.<name>.internetAccessCheckEnabled: false` を、Docker Compose では `config.env` に `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` を設定します。

それ以外は、有効にしたときにだけ外部に接続します。それぞれに許可すべき正確なアドレスを示したページがあります。

| 外向きの接続 | 用途 | 詳細 |
| --- | --- | --- |
| メール (SMTP、または SendGrid の API) | 通知と招待 | [SMTP](/docs/emails/smtp) |
| Twilio | SMS と電話 | [Twilio 連携](/docs/self-hosted/twilio-integration) |
| OneUptime のプッシュリレー、または Expo | モバイルのプッシュ通知 | [プッシュ通知](/docs/self-hosted/push-notifications) |
| Slack と Microsoft Teams | ワークスペースへの通知と操作 | [Slack 連携](/docs/self-hosted/slack-integration) |
| OpenAI、Anthropic、Microsoft Foundry、自分で動かすモデルなどの LLM プロバイダー | OneUptime AI | [LLM プロバイダー](/docs/ai/llm-provider) |
| `oneuptime.com` | Enterprise ライセンスのオンラインでの有効化 | [エンタープライズ版](/docs/self-hosted/enterprise) |
| Let's Encrypt | OneUptime が自ら発行を依頼する証明書: `PROVISION_SSL=true` (Helm チャートでは `ssl.provision`) のときのインストールのアドレス用と、ステータスページ独自のドメイン用 | [ステータスページの証明書](/docs/status-pages/branding-and-domains#ssl-証明書) |
| 証明書の発行者 (証明書に記されたアドレス) | モニターがチェックする `https` アドレスの証明書を失効させたかどうかを問い合わせる | [SSL 証明書モニター](/docs/monitor/ssl-certificate-monitor) |
| ClamAV のシグネチャ更新 (`database.clamav.net` から) | 送られてくるファイルのマルウェアスキャン。OneUptime に同梱の ClamAV を有効にしたとき | [マルウェアスキャン](/docs/forms/sharing-and-security#マルウェアスキャン) |
| 設定したハートビート URL (OneUptime Cloud の受信リクエストモニターのものなど) | OneUptime、そのデータベース、ワーカーが停止したときに、OneUptime の外の誰かに知らせる | [OneUptime を外から見守る](/docs/installation/docker-compose#oneuptime-を外から見守る) |

逆向きの接続、つまり SendGrid による受信メールの配信や、Slack と Microsoft Teams からのコールバックには、ingress にインターネットから到達できる必要があります。アプリとプローブがどのプライベートアドレスに到達してよいかは、あなたが決めます。[プライベートネットワークへのアクセス](/docs/self-hosted/private-network-access) を参照してください。

OneUptime のロゴは OneUptime が送るすべてのメールの中に含まれているため、インターネットに接続できないネットワークでも表示され、メールを開いても他のホストに何かを要求することはありません。自分でアップロードしたロゴもメールの中に含まれます。独自のロゴは PNG、JPEG、GIF の場合に含まれ、ステータスページのロゴは PNG、JPEG、GIF、WebP、SVG の場合に、OneUptime がメールのヘッダーに合ったサイズの画像にして含めます。それ以外にアップロードした画像は OneUptime の URL から表示されるため、それらのメールを読む人がその URL に到達できる必要があります。文字を図形ではなくテキストとして含むステータスページの SVG ロゴも同様です。

## 次のステップ

:::cards
- [Docker Compose](/docs/installation/docker-compose): すべてのコンポーネントを 1 台のマシンにインストールします。
- [サイジングとキャパシティプランニング](/docs/installation/sizing): 各層に必要な CPU、メモリー、ディスクの量。
- [カスタムプローブ](/docs/probe/custom-probe): 別のネットワークの中でプローブを実行します。
- [エンタープライズ版](/docs/self-hosted/enterprise): Enterprise イメージで追加されるものと、ライセンスの仕組み。
:::
