# Podman エージェント

OneUptime の Podman エージェントは、Podman ホスト上で実行する 1 つのコンテナです。ホスト上のすべてのコンテナの統計とログファイルを読み取って OneUptime に送信し、OneUptime ではホストがそのコンテナ、メトリクス、ログとともに表示されます。2 つ目のコンテナである Podman AI エージェントにより、OneUptime AI がホストを調査できます。[Podman モニター](/docs/monitor/podman-monitor) は、エージェントが送信した内容をもとにアラートを出します。

:::cards
- [エージェントをインストールする](#エージェントをインストールする): `podman run` または Podman Compose で 2 つのコンテナ。
- [エージェントが収集するもの](#エージェントが収集するもの): すべてのコンテナのメトリクスとログ。
- [コンテナのログには k8s-file が必要](#コンテナのログには-k8s-file-ログドライバーが必要): 切り替えない限り、Podman は journald にログを出力します。
- [トラブルシューティング](#トラブルシューティング): 再起動の繰り返し、メトリクスやログが届かない場合。
:::

## 仕組み

エージェントは、OneUptime の設定を組み込んだ OpenTelemetry Collector です。Podman の Docker 互換 API ソケットを通じて、30 秒ごとに各コンテナの統計を読み取ります。コンテナのログファイルを追跡し、渡した取り込みキーを使って、すべてを OTLP で OneUptime の URL に送信します。

```mermaid title="Podman ホスト上の 2 つのコンテナ"
flowchart TB
    containers["お使いのコンテナ"] -->|"統計と<br/>ログファイル"| agent["Podman エージェント"]
    agent -->|"HTTPS 経由の OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"インシデントや<br/>アラートを調査"| ai["Podman AI エージェント"]
    ai -->|"読み取り専用の<br/>docker コマンド"| containers
```

ホストは最初のデータとともに、`PODMAN_HOST_NAME` で指定した名前で自身を登録します。AI エージェントは任意です。省いても Collector は同じように動作します。

## 始める前に

- Podman 4.0 以降と、ホストの root 権限。
- `/run/podman/podman.sock` にある Podman の API ソケット。`sudo systemctl enable --now podman.socket` で有効にします。
- 取り込みキー。**プロジェクト設定 → テレメトリと APM → 取り込みキー** で作成し、その値をコピーします。
- ホストから OneUptime の URL への送信方向の HTTPS。
- コンテナのログを収集するには、コンテナが `k8s-file` ログドライバーを使っていること。rootful の Podman は既定で `journald` にログを出力し、エージェントはそれを読み取れません。[コンテナのログには k8s-file ログドライバーが必要](#コンテナのログには-k8s-file-ログドライバーが必要) を参照してください。

## エージェントをインストールする

:::steps
### エージェントを起動する

`YOUR_ONEUPTIME_URL` を OneUptime の URL に、`YOUR_TELEMETRY_INGESTION_TOKEN` を取り込みキーに、`my-podman-host` をこのホストの名前 (`prod-podman-01` など) に置き換えます。ホストはこの名前で OneUptime に表示されるため、変えないでください。新しい名前にすると新しいホストとして登録されます。

:::tabs
@tab Podman CLI
```bash
podman run -d \
  --name oneuptime-podman-agent \
  --user 0:0 \
  --restart unless-stopped \
  --memory 640m \
  -v /run/podman/podman.sock:/run/podman/podman.sock:ro \
  -v /var/lib/containers/storage:/var/lib/containers/storage:ro \
  -e ONEUPTIME_URL="YOUR_ONEUPTIME_URL" \
  -e ONEUPTIME_INGESTION_KEY="YOUR_TELEMETRY_INGESTION_TOKEN" \
  -e PODMAN_HOST_NAME="my-podman-host" \
  oneuptime/podman-agent:release
```

続いて、同じ値で [AI エージェント](#ai-エージェント) をその横で起動します。**AI 調査はデフォルトで有効です**。OneUptime AI がこのホストのインシデントやアラートを調査している間、AI エージェントを通じて、Podman の Docker 互換 API に対して読み取り専用の `docker` コマンドを実行し、修正を許可しない限り何も変更しません。AI 調査なしでインストールするには、このコマンドを省いてください。

```bash
podman run -d \
  --name oneuptime-podman-ai-agent \
  --user 0:0 \
  --restart unless-stopped \
  --read-only --tmpfs /tmp \
  -v /run/podman/podman.sock:/run/podman/podman.sock:ro \
  -e ONEUPTIME_URL="YOUR_ONEUPTIME_URL" \
  -e ONEUPTIME_INGESTION_KEY="YOUR_TELEMETRY_INGESTION_TOKEN" \
  -e ONEUPTIME_AI_AGENT_RESOURCE_TYPE=podman \
  -e PODMAN_HOST_NAME="my-podman-host" \
  oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}
```
@tab Podman Compose
これをホスト上のフォルダーに `docker-compose.yml` として保存します。2 つ目のサービスが [AI エージェント](#ai-エージェント) です。AI 調査なしで Collector を実行するには、これを省いてください。

```yaml title="docker-compose.yml"
services:
  oneuptime-podman-agent:
    image: oneuptime/podman-agent:release
    container_name: oneuptime-podman-agent
    user: "0:0"
    mem_limit: 640m
    restart: unless-stopped
    depends_on:
      oneuptime-podman-agent-config-check:
        condition: service_completed_successfully
    volumes:
      - /run/podman/podman.sock:/run/podman/podman.sock:ro
      - /var/lib/containers/storage:/var/lib/containers/storage:ro
    environment: &collector-environment
      - ONEUPTIME_URL=YOUR_ONEUPTIME_URL
      - ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
      - PODMAN_HOST_NAME=my-podman-host
      # Log operators of your own. Their values go into .env.
      - ONEUPTIME_LOG_OPERATOR_1
      - ONEUPTIME_LOG_OPERATOR_2
      - ONEUPTIME_LOG_OPERATOR_3
      - ONEUPTIME_LOG_OPERATOR_4
      - ONEUPTIME_LOG_OPERATOR_5
    logging:
      driver: json-file
      options:
        max-size: "10m"
        max-file: "3"
  oneuptime-podman-ai-agent:
    image: oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}
    container_name: oneuptime-podman-ai-agent
    user: "0:0"
    restart: unless-stopped
    read_only: true
    tmpfs:
      - /tmp
    volumes:
      - /run/podman/podman.sock:/run/podman/podman.sock:ro
    environment:
      - ONEUPTIME_URL=YOUR_ONEUPTIME_URL
      - ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
      - ONEUPTIME_AI_AGENT_RESOURCE_TYPE=podman
      - PODMAN_HOST_NAME=my-podman-host
  # Checks the configuration, with your log operators, before the agent starts.
  oneuptime-podman-agent-config-check:
    image: oneuptime/podman-agent:release
    container_name: oneuptime-podman-agent-config-check
    command: ["validate", "--config=/etc/otelcol-contrib/config.yaml"]
    environment: *collector-environment
    restart: "no"
```

そのフォルダーで起動します:

```bash
podman compose up -d
```
:::

### エージェントが実行中であることを確認する

```bash
podman ps --filter name=oneuptime-podman-agent
podman logs -f oneuptime-podman-agent
```

Collector が起動すると、ログに次の行が表示されるはずです:

```text
Everything is ready. Begin running and processing data.
```

### OneUptime でホストを見つける

**製品 → インフラストラクチャ → Podman → すべてのホスト** を開きます。1 分ほどでホストが `PODMAN_HOST_NAME` の名前で、そのコンテナ、メトリクス、ログとともに表示されます。AI エージェントは、ホストの **AI エージェント** ページと、その **概要** の下部に接続済みとして表示されます。ホストの **トポロジー** ページは、Compose プロジェクトとコンテナーを 1 つのマップに描きます。[トポロジー](/docs/telemetry/topology#リソースごとのマップを開く) を参照してください。
:::

## 環境変数

| 変数 | 必須 | 説明 |
| --- | --- | --- |
| `ONEUPTIME_URL` | はい | OneUptime の URL。`https://oneuptime.com` やセルフホストのインスタンスなど。インスタンスが HTTP のみの場合は、`http://` とそのポートを使います。 |
| `ONEUPTIME_INGESTION_KEY` | はい | **プロジェクト設定 → テレメトリと APM → 取り込みキー** で作成した取り込みキー。 |
| `PODMAN_HOST_NAME` | いいえ | OneUptime でのホストの名前。既定は `podman-host` なので、ホストごとに固有の名前を付けてください。 |
| `DOCKER_API_VERSION` | いいえ | エージェントが Podman ソケットに対して使う Docker API のバージョン。既定は空で、エージェントがソケットとネゴシエートします。バージョンを固定する場合にのみ設定します ([トラブルシューティング](#トラブルシューティング) を参照)。 |
| `ONEUPTIME_LOG_OPERATOR_1`～`ONEUPTIME_LOG_OPERATOR_5` | いいえ | エージェントが読み取らないログ形式のための、独自の Collector の operators。それぞれ JSON で指定します。[独自のログ形式を読み取る](#独自のログ形式を読み取る) を参照してください。 |

値を変更するには、エージェントを削除してコマンドを再実行する (Podman CLI) か、`docker-compose.yml` を編集して `podman compose up -d` を実行します (Podman Compose)。

## エージェントが収集するもの

| データ | 内容 |
| --- | --- |
| コンテナのメトリクス | コンテナごとに 30 秒ごと: CPU (使用量、割合、スロットリング)、メモリ (使用量、上限、割合)、ネットワークとブロック I/O、稼働時間、再起動回数、プロセス数。 |
| コンテナのログ | すべてのコンテナの stdout と stderr。`k8s-file` ログドライバーが書き込む `ctr.log` ファイルから読み取ります。 |

各コンテナのメトリクスとログは、そのコンテナの名前を付けたサービスの下に記録されます。各ログ行の重大度は、`[ERROR]`、`level=warn`、`{"level":"info"}` のように行に書かれたレベルから決まり、例外のトレースバックは `ERROR` として扱われます。レベルのない行は、stdout では `INFO` になり、プログラムがあらゆるレベルの診断メッセージを書き込む stderr では重大度がありません。空白や閉じ括弧で始まる行は前の行に連結されるため、スタックトレースは 1 つのレコードとして届きます。エージェント自身のログは除外されます。

[Podman モニター](/docs/monitor/podman-monitor#収集されるメトリクス) に、すべてのメトリクスとその意味が一覧されています。

## ホストのページが示すもの

ホストのページは各コンテナを同じルールで判断するため、概要、コンテナ一覧、コンテナ自身のページの内容は常に一致します。

- **概要**: 接続状態の横にホストの状態を、**対応が必要** には壊れているコンテナや確認が必要なコンテナを、緊急度の高い順に理由とともに表示します。再起動ポリシーによって 15 分間に 3 回を超えて再起動されたコンテナは再起動ループです。再起動した、メモリの 85% を超えて使っている、または 10 分以上稼働した後に報告が途絶えたコンテナは確認が必要です。
- **コンテナ**: 各コンテナの状態を同じ言葉と色で理由とともに表示し、直近 15 分間の再起動回数と最後に起動した時刻も示します。停止したコンテナは最後の測定から 15 分間一覧に残ります。10 分以上稼働していたものは **報告が途絶えた**、完了したジョブや単発の実行は灰色の **報告なし** です。
- コンテナ自身のページ: 確認が必要な点、CPU、メモリ、再起動回数、未解決の項目、1 ステップで有効にできるコンテナのアラート、エージェントが報告している内容を表示します。

エージェントは稼働中のコンテナだけを読み取るため、エージェントの起動時にすでに停止していたコンテナ、終了コード、ヘルスチェックの判定は表示されません。

## コンテナのログには k8s-file ログドライバーが必要

エージェントは、Podman の `k8s-file` ログドライバーが書き込むファイル `/var/lib/containers/storage/overlay-containers/*/userdata/ctr.log` を追跡します (Podman では `json-file` も同じドライバーです)。rootful の Podman の既定のドライバーは `journald` で、読み取るファイルが残りません。`syslog` のようなリモートのドライバーも同様です。そのようなコンテナのメトリクスは届きますが、ログは届きません。

コンテナのログドライバーと、Podman の既定を確認します:

```bash
podman inspect <container> --format '{{.HostConfig.LogConfig.Type}}'
podman info --format '{{.Host.LogDriver}}'
```

`k8s-file` でコンテナを実行するか、Compose のサービスをそれに切り替えます:

```bash
podman run --log-driver k8s-file --log-opt max-size=100m ... <image>
```

```yaml
services:
  my-app:
    image: my-app:latest
    logging:
      driver: "k8s-file"
      options:
        max-size: "100m"
```

または、`containers.conf` (rootful では `/etc/containers/containers.conf`、rootless では `~/.config/containers/containers.conf`) で、以降に作成するすべてのコンテナの既定にします:

```toml title="containers.conf"
[containers]
log_driver = "k8s-file"
log_size_max = 104857600
```

その後、コンテナを作り直します。コンテナは作成時のログドライバーを使い続けるため、再起動だけでは不十分です。

## 独自のログ形式を読み取る

エージェントは、ほとんどのプログラムが書き出す形式のレベルを読み取ります。社内独自の形式など、エージェントが読み取らない形式には、独自の Collector の operators を最大 5 つ、それぞれ JSON として `ONEUPTIME_LOG_OPERATOR_1`～`ONEUPTIME_LOG_OPERATOR_5` に指定します。operators は、エージェントがコンテナとストリームを読み取った後、行のレベルを読み取る前に、コンテナのすべてのログ行に対して実行されます。行のレベルを設定するには、`ERROR`、`warn`、`critical` など、エージェントが読み取る単語として `attributes.severity_text` に書き込み、エージェントの最初のステップである `severity-router` に行を渡します。`severity_parser` など、重大度を自分で設定する operator の結果は上書きされます。エージェントは operators の後ですべての行のレベルを読み取るためです。

`<<E>> payment failed` のように、文字がレベルを表す行の場合:

```bash
export ONEUPTIME_LOG_OPERATOR_1='{"type":"regex_parser","id":"inhouse-level","if":"body matches \"^<<[DIWEF]>> \"","regex":"^<<(?P<severity_text>[DIWEF])>> "}'
```

Collector は、構築できない operator があると起動しません。そのため、エージェントが実行する前にチェックしてください:

- `install.sh` は、これらを設定して実行すると、今あるエージェントに手を加える前に、Collector 自身の `validate` でチェックします。Collector が拒否した場合、スクリプトは Collector のメッセージを表示して停止し、エージェントはそのまま動き続けます。
- Podman Compose では、`docker-compose.yml` の横にある `.env` に各値を単一引用符で囲んで記述し、`podman compose up -d` を実行します。`oneuptime-podman-agent-config-check` サービスが先に同じチェックを実行します。`podman compose` が Docker Compose を実行する場合は、合格した場合にのみエージェントが起動します。podman-compose はチェックの結果にかかわらずエージェントを起動するため、`podman compose logs oneuptime-podman-agent-config-check` でチェックの出力を確認してください。このサービスがない `docker-compose.yml` は、これらをエージェントに渡しません。[エージェントを起動する](#エージェントを起動する) のファイルに自分の値を入れて使ってください。
- Podman CLI では、エージェントの他の変数とともに自分でチェックを実行し、その後同じ `-e` フラグでエージェントを起動します:

```bash
podman run --rm \
  -e ONEUPTIME_URL="YOUR_ONEUPTIME_URL" \
  -e ONEUPTIME_INGESTION_KEY="YOUR_TELEMETRY_INGESTION_TOKEN" \
  -e PODMAN_HOST_NAME="my-podman-host" \
  -e ONEUPTIME_LOG_OPERATOR_1 \
  oneuptime/podman-agent:release validate --config=/etc/otelcol-contrib/config.yaml
```

[Kubernetes エージェント](/docs/telemetry/kubernetes-agent#独自のログ形式を読み取る) で、この例の operators について説明しています。Kubernetes エージェントもこれらを受け付けます。

## エージェントのアップグレード

エージェントが OneUptime より古い場合、ホストの **概要** にある **エージェントバージョン** の横に警告マークが表示されます。マークを選択すると、これらのコマンドが表示されます。

:::tabs
@tab Podman CLI
```bash
podman pull oneuptime/podman-agent:release
podman pull oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}
podman stop oneuptime-podman-agent oneuptime-podman-ai-agent
podman rm oneuptime-podman-agent oneuptime-podman-ai-agent
```

その後、[エージェントを起動する](#エージェントを起動する) の 2 つの `podman run` コマンドを再度実行します。
@tab Podman Compose
```bash
sed -i.bak 's|oneuptime/resource-ai-agent:[A-Za-z0-9._:${}-]*|oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}|g' docker-compose.yml && rm -f docker-compose.yml.bak
podman compose pull
podman compose up -d
```
:::

`release` タグは常に最新のリリースを指します。バージョンを固定するには、`oneuptime/podman-agent:10.0.31` のように `oneuptime/podman-agent:<version>` を使います。同じイメージは GitHub Container Registry にも `ghcr.io/oneuptime/podman-agent:release` として公開されています。

## エージェントのアンインストール

:::tabs
@tab Podman CLI
```bash
podman rm -f oneuptime-podman-agent
podman rm -f oneuptime-podman-ai-agent
```
@tab Podman Compose
```bash
podman compose down
```
:::

ホストは、送信したデータとともに OneUptime に残ります。不要になったら、そのメニューの **ホストを削除** で削除してください。

## AI エージェント

上のコマンドと Compose ファイル、Podman エージェントの [`install.sh`](https://oneuptime.com/install/podman-agent)、そして [`docker-compose.yml`](https://oneuptime.com/install/podman-agent/docker-compose.yml) は、どれも **Podman AI エージェント** を実行します。これは 2 つ目のコンテナ `oneuptime-podman-ai-agent` (イメージは `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`) で、OneUptime AI がこのホストのインシデントやアラートを調査する際に求める読み取り専用のコマンドを、Podman の Docker 互換 API に対して `docker` CLI で実行し (`docker ps -a`、`docker logs --tail 200 web`、`docker container inspect web`)、許可した場合に限り、指定したコンテナの再起動などの修正を適用します。Collector と同じ `ONEUPTIME_URL`、`ONEUPTIME_INGESTION_KEY`、`PODMAN_HOST_NAME` を読み取るため、まさにこのホストを担当し、OneUptime ではホストの **AI エージェント** ページに表示されます。

- **AI 調査はデフォルトで有効です**。エージェントが接続すると、OneUptime AI はこれを使ってこのホストのインシデントやアラートを調査し、ホストの **概要** にエージェントの状態が表示されます。止めるには、エージェントを実行している場所で `ONEUPTIME_AI_INVESTIGATION=false` を設定する (AI エージェントのページの **AI に許可する操作** の下にある **変更** で方法が表示されます) か、エージェントを省きます。
- `ONEUPTIME_AI_ALLOW_WRITES=true` で起動しない限り、読み取り専用です。`ONEUPTIME_AI_WRITE_TARGETS` (たとえば `web-*,api-*`) で、修正が変更してよいコンテナを制限します。修正の実行方法を指定するには、`ONEUPTIME_AI_FIXES` も付けて起動します。`ask-for-approval` (人が 1 件ずつ承認)、`automatic`、`bypass-approval` のいずれかで、AI エージェントのページには読み取り専用で表示されます ([エージェントが設定する、AI に許可する操作](/docs/ai/infrastructure-ai-agents#ai-に許可することエージェントで設定))。
- Collector と同じソケットが必要で、ソケットは root が所有しているため、それをマウントして root として実行されます。そして rootful の Podman では、`:ro` かどうかにかかわらず、ソケットを使える者はこのホストの root と同じです。歯止めになるのはエージェントのコマンドポリシーです。`exec`、`run`、`rm`、`prune` は決して実行せず、自分自身、Collector、`ONEUPTIME_AI_PROTECTED_TARGETS` (コンテナ名の glob) に含まれるものは決して変更しません。
- `install.sh --no-ai-agent` で省くことができ、`podman rm -f oneuptime-podman-ai-agent` で削除できます。アップグレードは Collector と同じです。`podman pull oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}` を実行し、削除してから、再び起動します。

実行できるコマンド、修正の仕組み、トラブルシューティングについては、[Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#docker-と-podman-のホスト) を参照してください。

## トラブルシューティング

:::details エージェントが "client version is too new" で再起動を繰り返す
エージェントのログに次のように表示されます:

```text
Error: cannot start pipelines: failed to start "docker_stats" receiver:
Error response from daemon: client version 1.44 is too new.
Maximum supported API version is 1.41
```

クライアントのバージョンの上限を強制する Docker API サーバーは、それより新しいクライアントを拒否するため、レシーバーが起動せず、Collector もそれとともに終了します。`DOCKER_API_VERSION` でバージョンを指定しない限り、エージェントはソケットとバージョンをネゴシエートします (`HEAD /_ping` を 1 回送り、ソケットが報告する上限を使います)。ただし、古いエージェントイメージは `1.44` に固定していました。[エージェントをアップグレード](#エージェントのアップグレード)して、`-e DOCKER_API_VERSION` なしで起動してください (または Compose から `DOCKER_API_VERSION` を外します)。

それでもバージョンを固定する場合は、Podman ソケットが報告する API バージョンを超えない値を使います:

```bash
curl -s -o /dev/null -D - --unix-socket /run/podman/podman.sock http://localhost/_ping | grep -i '^api-version'
```

その後、`podman run` に `-e DOCKER_API_VERSION=1.41` (または確認した値) を追加するか、Compose で `DOCKER_API_VERSION` を設定します。新しいサーバーも古い API バージョンに応答するため、この設定はアップグレード後も有効です。
:::

:::details Podman ソケットへのアクセスが拒否される、またはソケットがない
`/run/podman/podman.sock` を読み取るには、エージェントを root として実行する必要があります。`podman run` コマンドに `--user 0:0` が、Compose に `user: "0:0"` が含まれていること、そしてソケットが有効になっていることを確認してください: `sudo systemctl enable --now podman.socket`。rootless の Podman では、ソケットは代わりに `/run/user/<uid>/podman/podman.sock` に (`systemctl --user enable --now podman.socket`)、ストレージは `~/.local/share/containers/storage` にあります。`/run/podman/podman.sock` と `/var/lib/containers/storage` の代わりにこれらをマウントしてください。エージェントの `install.sh` をそのユーザーとして実行すると両方を行い、ソケットが無効な場合は実行すべきコマンドを示して停止します。
:::

:::details ホストが切断済みと表示される
1. エージェントが実行中であることを確認します: `podman ps --filter name=oneuptime-podman-agent`
2. そのログでエラーを探します: `podman logs oneuptime-podman-agent 2>&1 | grep -i error`
3. `ONEUPTIME_URL` と `ONEUPTIME_INGESTION_KEY` を確認します。キーは無効化されていない有効な取り込みキーである必要があります。
4. ホストからネットワーク経由で OneUptime の URL に到達できることを確認します。
:::

:::details メトリクスが表示されない
1. Podman ソケットがエージェントにマウントされていることを確認します。イメージにシェルがないため、同じマウントを共有する使い捨てのコンテナから確認します: `podman run --rm --volumes-from oneuptime-podman-agent alpine:3.19 ls -la /run/podman/podman.sock`
2. そのログでエクスポートのエラーを探します: `podman logs oneuptime-podman-agent 2>&1 | tail -100`
3. 取り込みキーが有効で、期限切れでないことを確認します。
:::

:::details コンテナの CPU が平らな線になる
古いエージェントは、`docker_stats` レシーバー自身が計算した CPU 値を送信します。この値には現在の読み取りの 1 つ前の統計値が必要ですが、Podman の Docker 互換 API はそれを送りません。そのためレシーバーは、コンテナが起動してから使ったすべての CPU を、ホストが起動してから使ったすべての CPU で割ります。この線はほとんど動かず負荷にも追従しませんが、`container.cpu.usage.total` は追従します。[エージェントをアップグレードしてください](#エージェントのアップグレード)。2 回目の読み取り以降、各コンテナが 30 秒間隔ごとに使った CPU を送信します。すでに保存された値はそのままです。
:::

:::details Container Restart Loop が発火しない、または再起動を見逃す
古いエージェントは `container.restarts.increase` を送信しません。これは各コンテナの前回のサンプル以降の再起動回数で、テンプレートはこれを合計します。[エージェントをアップグレードしてください](#エージェントのアップグレード)。各コンテナの 2 回目のサンプル以降、再起動はすべて数えられます。アップグレード前にこのテンプレートから作成したモニターは、代わりに 1 分ごとに `container.restarts` がどれだけ増えたかを読むため、ループの再起動の約半分を見逃します。そのモニターを削除し、テンプレートからもう一度作成してください。
:::

:::details メトリクスは届くがコンテナのログが届かない
コンテナが、Podman の既定のログドライバーである `journald` を使っている可能性が高いです。エージェントが監視しているファイルと、コンテナが使っているドライバーを確認します:

```bash
podman logs oneuptime-podman-agent 2>&1 | grep -E "Started watching file|no files match"
podman inspect <container> --format '{{.HostConfig.LogConfig.Type}}'
```

エージェントが `no files match the configured criteria` と報告する場合は、[コンテナのログには k8s-file ログドライバーが必要](#コンテナのログには-k8s-file-ログドライバーが必要) のとおりに、コンテナを `k8s-file` に切り替えて作り直してください。
:::

:::details ログが別のホストに入る、またはホスト名が podman-host になっている
ホストの名前は `PODMAN_HOST_NAME` から取られます。これを指定せずに起動したエージェントは `podman-host` と報告するため、そのように設定したホストはすべて同じホストに見えます。あとで名前を変えると、OneUptime は 2 つ目のホストを登録し、新しいデータはそちらに入ります。各ホストで `PODMAN_HOST_NAME` に固有の名前を設定し、エージェントを作り直してください。エージェントが報告している名前を確認するには:

```bash
podman inspect oneuptime-podman-agent --format '{{range .Config.Env}}{{println .}}{{end}}' | grep PODMAN_HOST_NAME
```
:::

## 次のステップ

:::cards
- [Podman モニター](/docs/monitor/podman-monitor): コンテナの CPU、メモリ、再起動に対してアラートを出します。
- [データベース](/docs/telemetry/databases): ホスト上のデータベースのコンテナが検出され、専用のページが作られます。
- [Kubernetes エージェント](/docs/telemetry/kubernetes-agent): 代わりに Kubernetes クラスターを監視します。
- [ホスト OpenTelemetry Collector](/docs/telemetry/host-otel-collector): マシン自体の CPU、ディスク、プロセス、ログを監視します。
:::
