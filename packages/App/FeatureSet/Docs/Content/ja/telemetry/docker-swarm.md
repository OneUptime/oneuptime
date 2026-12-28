# Docker Swarm エージェント

OneUptime の Docker Swarm エージェントは Docker Swarm クラスターを監視します。対象はノード、サービス、タスク、スタック、オーバーレイネットワーク、シークレット、コンフィグ、ボリューム、そして各コンテナーのメトリクスとログです。Swarm のマネージャーノード上で Docker Compose で実行すると、クラスターがそれらすべてとともに OneUptime に表示されます。届いたデータに対しては [Docker Swarm モニター](/docs/monitor/docker-swarm-monitor) がアラートを出します。

:::cards
- [エージェントのインストール](#エージェントをインストールする): マネージャーノード上で、インストールスクリプトか Docker Compose を使います。
- [エージェントが収集するもの](#エージェントが収集するもの): インベントリ、クラスターのカウント、コンテナーのメトリクスとログ。
- [AI エージェント](#ai-エージェント): OneUptime AI が調査中に Swarm を読めるようにします。
- [トラブルシューティング](#トラブルシューティング): 診断スクリプトと、よくある問題。
:::

## 仕組み

エージェントは 3 つのコンテナーで、すべて 1 つの `docker-compose.yml` で定義されています:

1. **Collector**: OpenTelemetry Collector です。各コンテナーのメトリクスとして `docker_stats` を読み取り、コンテナーのログファイルを追跡し、インベントリのスナップショットファイルも追跡します。すべてにクラスター名 (`docker.swarm.cluster.name`) を、各タスクのメトリクスにそのサービスとノードを付与し、OTLP で OneUptime に送信します。
2. **インベントリポーラー**: `curl` と `jq` による小さなサイドカーです。5 分ごとに Swarm マネージャーの API (`/nodes`、`/services`、`/tasks`、`/networks`、`/secrets`、`/configs`、`/volumes`) を巡回し、サービスラベル `com.docker.stack.namespace` からスタックを割り出します。オブジェクトごとに JSON を 1 行書き込み、Collector がそれを転送します。 また毎分、各ノードが準備完了かどうかと、各サービスが必要とするレプリカ数と実行中のレプリカ数を読み取り、メトリクスとして書き込みます (エージェントのファイルのバージョン 0.161.3 以降)。
3. **AI エージェント**: `oneuptime-docker-swarm-ai-agent` です。OneUptime AI がこのクラスターのインシデントやアラートを調査する間、求められた `docker` コマンドを実行します。修正を許可しない限り読み取り専用です ([AI エージェント](#ai-エージェント) を参照)。

```mermaid title="マネージャーノード上の 3 つのコンテナー"
flowchart TB
    api["マネージャー上の<br/>Docker Engine API"]
    files["コンテナーの統計と<br/>ログファイル"]
    poller["インベントリポーラー"] -->|"5 分ごと"| api
    poller -->|"共有ボリューム上の<br/>JSON 行"| collector["Collector"]
    files --> collector
    collector -->|"OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"インシデントや<br/>アラートを調査"| ai["Docker Swarm AI エージェント"]
    ai -->|"docker コマンド"| api
```

クラスターは最初のデータとともに、設定したクラスター名で自身を登録します。

## 始める前に

- エージェントを実行する Swarm の **マネージャー** ノード。インベントリポーラーと AI エージェントは、マネージャーしか応答しない API エンドポイントを呼び出します。
- Docker Engine 20.10 以降と Docker Compose v2 プラグイン。
- 取り込みキー。**プロジェクト設定 → テレメトリと APM → 取り込みキー** で作成し、その値をコピーします。
- ノードから OneUptime の URL への送信 HTTPS。

### エージェントを実行する場所

マネージャーノードで実行してください。Collector は自分が動いているノードのコンテナーを報告するため、すべてのノードのコンテナーメトリクスを得るには、各ノードで Collector を実行し、どれも同じ `DOCKER_SWARM_CLUSTER_NAME` にします。インベントリポーラーと AI エージェントは 1 台のマネージャーで動いていれば十分です。`install.sh` はマネージャーでないノードには AI エージェントを入れません (以前そこに入れたものは削除します)。それでもワーカーで起動された AI エージェントは、クラスターに登録されることはありません。ノードがマネージャーになるまで待つため、マネージャーの AI エージェントを押しのけることはできません。Compose ではなく Swarm スタックとしてエージェントをデプロイしますか? その場合は、制約 `node.role == manager` でインベントリポーラーと AI エージェントをマネージャーに置いてください。

## エージェントをインストールする

:::steps
### エージェントをインストールして起動する

各 OneUptime は、自分のリリースのエージェントのインストールスクリプトとファイルを配布します。以下のコマンドは `https://oneuptime.com` からダウンロードするので、セルフホストの OneUptime ではこのアドレスを自分の URL に置き換えてください。インストールスクリプトはまず `install.sh` として保存されるので、実行する前に内容を読めます。

:::tabs
@tab install.sh
インストールスクリプトをダウンロードし、マネージャーノードで実行します:

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent -o install.sh
sh install.sh
```

スクリプトは、OneUptime の URL、取り込みキー、クラスターの名前を尋ねます。`/opt/oneuptime-docker-swarm-agent` にインストールし、ノードのホスト名を `DOCKER_SWARM_NODE_NAME` として含む、所有者だけが読める `.env` ファイルを書き込み、3 つのコンテナーすべてを起動します。AI エージェントを入れない場合は `--no-ai-agent` を付けます。
@tab Docker Compose
お使いの OneUptime から、`docker-compose.yml`、`otel-collector-config.yaml`、`inventory-snapshot.sh` をマネージャーノード上の新しいフォルダーにダウンロードします:

```bash
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/otel-collector-config.yaml
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/inventory-snapshot.sh
chmod +x inventory-snapshot.sh
```

その横に `.env` ファイルを作成します。取り込みキーが入るので、`chmod 600 .env` で非公開にしてください:

```bash title=".env"
ONEUPTIME_URL=https://oneuptime.com
ONEUPTIME_INGESTION_KEY=your-telemetry-ingestion-key
DOCKER_SWARM_CLUSTER_NAME=my-swarm
```

そこにノードの名前を追加します。Collector はこれをノードのコンテナーメトリクスに付与します:

```bash
echo "DOCKER_SWARM_NODE_NAME=$(docker info --format '{{.Name}}')" >> .env
```

エージェントを起動します:

```bash
docker compose up -d
```
:::

### エージェントが実行中であることを確認する

```bash
docker compose ps
docker compose logs --tail 50 oneuptime-docker-swarm-agent oneuptime-docker-swarm-inventory
```

`docker compose ps` には 3 つのコンテナーが表示されます。Collector (`oneuptime-docker-swarm-agent`)、インベントリポーラー (`oneuptime-docker-swarm-inventory`)、AI エージェント (`oneuptime-docker-swarm-ai-agent`) です。

### OneUptime でクラスターを見つける

**製品 → インフラストラクチャ → Docker Swarm → すべてのクラスター** を開きます。数分でクラスターが表示され、最初のインベントリスナップショットの後 5 分以内に、**ノード**、**サービス**、**タスク**、**スタック**、**ネットワーク**、**シークレット**、**設定**、**ボリューム** の各ページが埋まります。クラスターの **トポロジー** ページは、スタック、サービス、タスク、ノードを 1 つのマップに描きます。[トポロジー](/docs/telemetry/topology#リソースごとのマップを開く) を参照してください。
:::

## 環境変数

インストールスクリプトは最初の 4 つを `/opt/oneuptime-docker-swarm-agent/.env` に書き込みます。Docker Compose でのインストールでは、`docker-compose.yml` の横にある `.env` から読み取ります。そこでいずれかを追加または変更してから、そのフォルダーで `docker compose up -d` を実行してください。

| 変数 | 必須 | 説明 |
| --- | --- | --- |
| `ONEUPTIME_URL` | はい | OneUptime の URL。`https://oneuptime.com` やセルフホストのインスタンスなど。インスタンスが HTTP のみの場合は、`http://` とそのポートを使います。 |
| `ONEUPTIME_INGESTION_KEY` | はい | **プロジェクト設定 → テレメトリと APM → 取り込みキー** で作成した取り込みキー。 |
| `DOCKER_SWARM_CLUSTER_NAME` | いいえ | OneUptime でのクラスターの名前で、すべてのノードのデータをまとめるキーです。すべてに `docker.swarm.cluster.name` リソース属性として付与されます。変えないでください。あとで変更すると別のクラスターとして登録されます。既定は `docker-swarm` です。 |
| `DOCKER_SWARM_NODE_NAME` | いいえ | ノードの名前。`docker.swarm.node.name` リソース属性として、そのノードのコンテナーのメトリクスとログに付与され、[Docker Swarm モニター](/docs/monitor/docker-swarm-monitor#モニター設定) はこれで絞り込みます。インストールスクリプトは、`docker node ls` に表示されるとおりのノードのホスト名を設定します。空の場合、ノード名は付与されません。 |
| `DOCKER_INVENTORY_INTERVAL_SECONDS` | いいえ | インベントリポーラーがスナップショットを取る間隔 (秒)。既定は `300` です。 |
| `DOCKER_API_VERSION` | いいえ | Collector とインベントリポーラーが使う Docker Engine API のバージョン。既定は空で、デーモン自身のバージョンを使うため、20.10 以降のすべての Docker Engine で動作します。バージョンを固定する場合にのみ設定します ([トラブルシューティング](#トラブルシューティング) を参照)。AI エージェントは、指定しない限りネゴシエートします。 |
| `ONEUPTIME_LOG_OPERATOR_1`～`ONEUPTIME_LOG_OPERATOR_5` | いいえ | エージェントが読み取らないログ形式のための、独自の Collector の operators。それぞれ JSON で指定します。[独自のログ形式を読み取る](#独自のログ形式を読み取る) を参照してください。 |

AI エージェント自身の設定は [AI エージェント](#ai-エージェント) にあります。

## エージェントが収集するもの

| シグナル | ソース | 表示される場所 |
| --- | --- | --- |
| ノード、サービス、タスク、スタック、ネットワーク、シークレット、コンフィグ、ボリューム | インベントリポーラー (Swarm マネージャーの API から) | クラスターの一覧ページと詳細ページ |
| クラスターのカウント (Ready のノード、実行中のタスク、サービス、スタックなど) | 同じスナップショット | 概要のカウントチップとサイドメニューのバッジ |
| 各ノードの準備状態と各サービスのレプリカ (毎分) | インベントリポーラー (メトリクス `docker.swarm.node.ready`、`docker.swarm.service.replicas.desired`、`docker.swarm.service.replicas.running` として) | Node Not Ready と Service Replicas Mismatch のアラート、および **メトリクス** ページ |
| コンテナーの CPU、メモリ、プロセス数、稼働時間 | `docker_stats` レシーバー | **メトリクス** ページ |
| コンテナーの stdout と stderr のログ | `filelog` レシーバー | **ログ** ページ |

各タスクのメトリクスには、`docker_stats` レシーバーが付けるコンテナーの識別情報 (`container.name`、`container.image.name`、`container.id`、`container.runtime=docker`)、Swarm がタスクに付けるラベルから Collector がコピーするサービスとノードの ID (`docker.swarm.service.name` と `docker.swarm.node.id`)、そして `DOCKER_SWARM_NODE_NAME` から得るノードの名前 (`docker.swarm.node.name`) が付きます。[Docker Swarm モニター](/docs/monitor/docker-swarm-monitor#モニター設定) はこれらで絞り込みます。

### Docker エージェントとの違い

[Docker エージェント](/docs/telemetry/docker-host) は 1 台のホストをモデル化し、すべてに `host.name` を付与します。Docker Swarm エージェントは意図的に `docker.swarm.cluster.name` を付与し、`host.name` は付与しません。これにより OneUptime は、各ノードを個別のホストとして登録するのではなく、データを Swarm クラスターの下に整理します。

## クラスターのページに表示される内容

クラスターのページは同じインベントリを読み取り、`docker node ls` や `docker service ls` と同じように Docker 自身のルールで判定します。そのため、概要、一覧、ノード、サービス、タスク自身のページの内容は常に一致します。

- **概要**: Swarm のヘルスと **対応が必要**。壊れているものや確認が必要なものを緊急度の高い順に、それぞれ理由と Docker 自身のエラーとともに表示します。ダウンしたノード、他のマネージャーから到達できないマネージャー、マネージャーの過半数を失いかけている Swarm、レプリカが 1 つも実行されていないサービスやレプリカが不足しているサービス、一時停止またはロールバックされたローリング更新、失敗し続けるタスクなどです。その下には、各ノードの状況が一目でわかります。
- **ノード**、**サービス**、**タスク**: 各行の状態を同じ言葉と色で、理由とともに表示します。
- ノード、サービス、タスク自身のページ: 確認が必要な点、そのタスク、未解決の項目、監視しているアラート (1 ステップで有効化できます)、Docker が報告している内容です。

## プロジェクトラベルでクラスターにタグを付ける

`oneuptime.label.` で始まるリソース属性は、クラスターのプロジェクトラベルになります。`oneuptime.label.<dimension>=<value>` はラベル `<dimension>:<value>` です。`otel-collector-config.yaml` の `resource` プロセッサーに、`docker.swarm.cluster.name` と並べて属性を追加します:

```yaml
processors:
  resource:
    attributes:
      # ...existing attributes...
      - key: oneuptime.label.team
        value: platform
        action: upsert
      - key: oneuptime.label.env
        value: production
        action: upsert
```

Collector は起動時にしか設定を読み込みません。`docker compose restart oneuptime-docker-swarm-agent` を実行してください。すると、クラスターに `team:platform` と `env:production` のラベルが表示されます。ラベルは大文字と小文字を区別せずに照合されるため、既存の `Production` ラベルは重複せずに再利用されます。また、OneUptime で誰かが追加したラベルをエージェントが削除することはありません。

## 独自のログ形式を読み取る

エージェントは、ほとんどのプログラムが書き出す形式のレベルを読み取ります。社内独自の形式など、エージェントが読み取らない形式には、独自の Collector の operators を最大 5 つ、それぞれ JSON として `ONEUPTIME_LOG_OPERATOR_1`～`ONEUPTIME_LOG_OPERATOR_5` に指定します。operators は、エージェントがコンテナとストリームを読み取った後、行のレベルを読み取る前に、コンテナのすべてのログ行に対して実行されます。行のレベルを設定するには、`ERROR`、`warn`、`critical` など、エージェントが読み取る単語として `attributes.severity_text` に書き込み、エージェントの最初のステップである `severity-router` に行を渡します。`severity_parser` など、重大度を自分で設定する operator の結果は上書きされます。エージェントは operators の後ですべての行のレベルを読み取るためです。

`<<E>> payment failed` のように、文字がレベルを表す行の場合は、operator を設定してインストールスクリプトを実行します:

```bash
export ONEUPTIME_LOG_OPERATOR_1='{"type":"regex_parser","id":"inhouse-level","if":"body matches \"^<<[DIWEF]>> \"","regex":"^<<(?P<severity_text>[DIWEF])>> "}'
sh install.sh
```

スクリプトは各 operator を単一引用符で囲んで `.env` に書き込み、今ある `.env` を置き換える前に、Collector 自身の `validate` でチェックします。Collector が拒否した場合、スクリプトは Collector のメッセージを表示して停止し、エージェントはそれまでの設定で動き続けます。`.env` にある operator は、それを指定せずにスクリプトを再実行してもそのまま残ります。単一引用符を含む operator は、`.env` に保持できないため拒否されます。

Docker Compose では、`docker-compose.yml` の横にある `.env` に各値を単一引用符で囲んで記述し、`docker compose up -d` を実行します。`oneuptime-docker-swarm-agent-config-check` サービスが先に同じチェックを実行し、合格した場合にのみエージェントが起動します。

[Kubernetes エージェント](/docs/telemetry/kubernetes-agent#独自のログ形式を読み取る) で、この例の operators について説明しています。Kubernetes エージェントもこれらを受け付けます。

## systemd サービスとして実行する

ノードの起動時にエージェントを起動し、失敗したときに再起動するには、その systemd ユニットをインストールします。インストールスクリプトが配置する `/opt/oneuptime-docker-swarm-agent` にエージェントがあることを前提としています:

```bash
sudo curl -fsSL https://oneuptime.com/install/docker-swarm-agent/systemd/oneuptime-docker-swarm-agent.service -o /etc/systemd/system/oneuptime-docker-swarm-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-docker-swarm-agent
```

## エージェントのアップグレード

エージェントは自身のファイルのバージョンを報告します。ファイルが実行する Collector のリリースに、OneUptime が Collector ではなくファイルを変更するたびに最後の数字を上げたものです。それがこの OneUptime のリリースが提供するバージョンより古い場合、クラスターの **概要** ページでエージェントのバージョンの横に警告マークが表示されます。マークを選択すると、これらのコマンドが表示されます。

マネージャーノードでインストールスクリプトを再実行し、同じ URL、キー、クラスター名で質問に答えます。最新のファイルをダウンロードし、イメージをプルしてエージェントを再起動します:

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent -o install.sh
sh install.sh
```

スクリプトは回答から `.env` を書き直します。保持されるのは、AI エージェントの対象リスト、AI に許可する操作 (`ONEUPTIME_AI_INVESTIGATION`、`ONEUPTIME_AI_FIXES`)、ログの operators (`ONEUPTIME_LOG_OPERATOR_1`～`ONEUPTIME_LOG_OPERATOR_5`) だけです。`DOCKER_API_VERSION` など、自分で設定した変数は追加し直してください。AI による修正をオンにしていた場合は、`ONEUPTIME_AI_ALLOW_WRITES=true sh install.sh` として実行すればオンのままになります。AI エージェントを入れていなかった場合は、もう一度 `--no-ai-agent` を渡します。

Docker Compose の場合は、エージェントのフォルダーで 3 つのファイルを再度ダウンロードし (`docker-compose.yml` に加えた変更があれば、もう一度行います)、プルして再起動します:

```bash
docker compose pull
docker compose up -d --force-recreate
```

Collector のバージョンはファイルで固定されているため、プルするだけではエージェントは新しくなりません。

## エージェントのアンインストール

```bash
cd /opt/oneuptime-docker-swarm-agent
docker compose down
```

## AI エージェント

Swarm の `docker-compose.yml` (と `install.sh`) は **Docker Swarm AI エージェント** も実行します。3 つ目のコンテナー `oneuptime-docker-swarm-ai-agent` (イメージ `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`) で、OneUptime AI がこのクラスターのインシデントやアラートを調査する間、求められた読み取り専用の `docker` コマンド (`docker node ls`、`docker service ps web --no-trunc`、`docker service logs --tail 200 web`) を実行し、許可した場合に限り、名前を指定したサービスのローリング再起動などの修正を適用します。Collector と同じ `ONEUPTIME_URL`、`ONEUPTIME_INGESTION_KEY`、`DOCKER_SWARM_CLUSTER_NAME` を読むため、まさにこのクラスターを受け持ち、OneUptime ではクラスターの **AI → AI エージェント** ページに表示されます。

- **AI 調査はデフォルトで有効です**。エージェントが接続すると、OneUptime AI はこれを使ってこのクラスターのインシデントやアラートを調査し、クラスターの **概要** にエージェントの状態が表示されます。止めるには、エージェントを実行している場所で `ONEUPTIME_AI_INVESTIGATION=false` を設定する (AI エージェントのページの **AI に許可する操作** の下にある **変更** で方法が表示されます) か、エージェントを省きます。
- インベントリポーラーと同様、**マネージャーノードで実行する必要があります**。ノード、サービス、タスクのコマンドはマネージャー専用だからです。ワーカー上では何も実行せず、ノードがマネージャーになるまでクラスターに登録されません (その理由は `/status` に表示されます)。クラスターごとに 1 つ実行します。
- `.env` で `ONEUPTIME_AI_ALLOW_WRITES=true` を設定して `docker compose up -d` を実行しない限り (または、その変数を付けて `install.sh` を実行しない限り)、**読み取り専用** です。インストーラーは環境から `ONEUPTIME_AI_ALLOW_WRITES`、`ONEUPTIME_AI_INVESTIGATION`、`ONEUPTIME_AI_FIXES`、`ONEUPTIME_AI_WRITE_TARGETS`、`ONEUPTIME_AI_PROTECTED_TARGETS` を `.env` に書き込み、再実行時には、その変数を (空でも) 渡さない限り、後の 4 つについて `.env` にある値を保持します。`ONEUPTIME_AI_WRITE_TARGETS` (サービス名とノード名のグロブ。例: `web_*,api_*`) で修正が触れてよい範囲を制限します。同じ `.env` の `ONEUPTIME_AI_FIXES` で修正の実行方法を指定します。`ask-for-approval` (人が 1 件ずつ承認)、`automatic`、`bypass-approval` のいずれかで、AI エージェントのページには読み取り専用で表示されます ([エージェントが設定する AI に許可する操作](/docs/ai/infrastructure-ai-agents#ai-に許可することエージェントで設定))。ノードのドレインは、モードにかかわらず常に人の承認が必要です。
- Docker ソケットをマウントした root として動作します。ソケットの所有者が root だからです。そしてマネージャー上では、ソケットを使える者が `:ro` かどうかに関係なく Swarm 全体を制御できます。歯止めはエージェントのコマンドポリシーです。サービスやスタックの作成・削除は一切せず、シークレットやコンフィグには触れず、自分自身、Collector、インベントリポーラー、`ONEUPTIME_AI_PROTECTED_TARGETS` (サービス名とノード名のグロブ) に含まれるものは決して変更しません。
- `install.sh --no-ai-agent` で除外できます。または `docker-compose.yml` から `oneuptime-docker-swarm-ai-agent` サービスを削除します。

実行できるコマンド、修正の仕組み、トラブルシューティングの方法: [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#docker-swarm-クラスター)。

## トラブルシューティング

:::details まず診断スクリプトを実行する
エージェントには、経路全体を確認するスクリプト [`troubleshoot.sh`](https://oneuptime.com/install/docker-swarm-agent/troubleshoot.sh) が付属しています。コンテナー、インベントリポーラーがマネージャー上にあること (`docker node ls`)、スナップショットファイル、すべてに付与されたクラスター名、トークンの形式、Collector 自身のメトリクス、そして OneUptime が取り込みキーを受け付けるかどうかを確認します。最も重要なのは最後の確認です。OneUptime は不正なキーを `401` で拒否し (無効化されたキーやブラウザーキーでは `422`)、Collector はそれをバッチごとに `Exporting failed` の 1 行としてログに出すだけなので、見落としやすくなります。スクリプトは `GET <url>/otlp/v1/validate` を問い合わせて、`200` (有効) または `401` (無効) を直接受け取ります。マネージャーノードで実行してください:

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh    # add -d <dir> if you installed outside /opt/oneuptime-docker-swarm-agent
```
:::

:::details クラスターが表示されない
まず診断スクリプトを実行します。それ以外の場合は、Collector のログ (`docker compose logs oneuptime-docker-swarm-agent`) を読み、`.env` の `ONEUPTIME_INGESTION_KEY` と `ONEUPTIME_URL` が正しいこと、ノードが OneUptime の URL に到達できることを確認してください。
:::

:::details インベントリが表示されない
インベントリポーラーがマネージャー上で動いているか確認します。そこで `docker node ls` が成功する必要があります。次に、そのログで `failed to emit ...` の行を探します: `docker compose logs oneuptime-docker-swarm-inventory`。
:::

:::details クラスターが切断状態に切り替わる
OneUptime がクラスターから 15 分間何も受信しないと、クラスターは切断状態になります。OneUptime は 5 分ごとに確認し、OneUptime 自身がデータを受信していなかった時間は数えません。Collector のコンテナーが動き続けているか確認してください。`docker compose ps` に表示されます。
:::

:::details Collector が "client version is too new" で終了する
Collector のログに次のように表示されます:

```text
Error: cannot start pipelines: failed to start "docker_stats" receiver:
Error response from daemon: client version 1.44 is too new.
Maximum supported API version is 1.41
```

デーモンの最も高い API バージョンが Collector の要求したバージョンより低いため (Docker Engine 20.10 は `1.41` まで)、`docker_stats` レシーバーが起動できず、コンテナーが再起動を繰り返します。`DOCKER_API_VERSION` でバージョンを指定しない限り、Collector はデーモンとバージョンをネゴシエートしますが、バージョン 0.161.2 より古いエージェントファイルは `1.44` に固定していました。[エージェントをアップグレード](#エージェントのアップグレード)し、エージェントが動いているすべてのノードで、バージョンを指定した `DOCKER_API_VERSION` を `.env` から削除してください (または `DOCKER_API_VERSION=` のように空にします)。

それでもバージョンを固定する場合は、デーモンの最も高いバージョンを超えない値を使います:

```bash
docker version --format '{{ .Server.APIVersion }}'
```

`.env` で `DOCKER_API_VERSION` をその値に設定し、エージェントが動いているすべてのノードで `docker compose up -d` を実行します。新しいデーモンも古い API バージョンを引き続き提供するため、Docker をアップグレードした後もこの設定は機能し続けます。
:::

:::details クラスターが誤った名前で表示される
クラスターの名前は `DOCKER_SWARM_CLUSTER_NAME` から取られます。`.env` で変更して `docker compose up -d` を実行します。新しい名前では、古いクラスターの名前が変わるのではなく、新しいクラスターが登録されます。
:::

:::details タスクの CPU が平らな線になる
古い `otel-collector-config.yaml` は、`docker_stats` レシーバー自身が計算した CPU 値を送信します。Collector 0.150.0 以降、レシーバーはこの値を 1 回の統計値の読み取りから求めます。コンテナが起動してから使ったすべての CPU を、ノードが起動してから使ったすべての CPU で割った値です。この線はほとんど動かず負荷にも追従しませんが、`container.cpu.usage.total` は追従します。このようなエージェントはバージョン 0.161.0 以前を報告するため、バージョンの横に警告マークが表示されます。[エージェントのアップグレード](#エージェントのアップグレード) のとおりにエージェントのファイルをダウンロードし直してください。2 回目の読み取り以降、Collector は各コンテナが 30 秒間隔ごとに使った CPU を送信します。すでに保存された値はそのままです。
:::

:::details インベントリが変化しなくなる
バージョン 0.161.3 より古いエージェントのファイルは、各スナップショットを同じバイトで始めていたため、Collector は落ち着いた Swarm の新しいスナップショットを読み取り済みのものと見なしていました。その結果、クラスターの一覧は変化しなくなり、エージェントの起動から 15 分後には空になりました。インベントリポーラーを実行しているマネージャーで [エージェントをアップグレード](#エージェントのアップグレード) してください。
:::

## 次のステップ

:::cards
- [Docker Swarm モニター](/docs/monitor/docker-swarm-monitor): ノード、サービス、タスク、コンテナーでアラートを出します。
- [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents): Docker Swarm AI エージェントが実行できるコマンドと、修正の仕組み。
- [Docker エージェント](/docs/telemetry/docker-host): 代わりに 1 台の Docker ホストを監視します。
:::
