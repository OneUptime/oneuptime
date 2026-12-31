# Docker Compose

Docker Compose を使って、完全で無料の OneUptime インスタンスを 一台の Linux サーバーで動かします。このページでは、新しいサーバーからインスタンスが動き出すまでを案内し、続いて HTTPS、本番向けの強化、バックアップ、アップデート、削除について説明します。OneUptime 自体のコードを開発する場合は、 [ローカル開発](/docs/installation/local-development) を参照してください。

:::cards
- [OneUptime をインストールする](#oneuptime-をインストールする): 新しいサーバーから最初のアカウントまで 五つのステップ。
- [HTTPS を設定する](#https-を設定する): OneUptime に証明書を取得させるか、自分のプロキシを前に置きます。
- [本番環境のチェックリスト](#本番環境のチェックリスト): 実際のトラフィックが来る前に決めておくこと。
- [OneUptime をアップデートする](#oneuptime-をアップデートする): 最新リリースに移行します。
:::

## 仕組み

Docker Compose は OneUptime の各部分をサーバー上のコンテナーとして実行します。すべてのトラフィックは `ingress` コンテナーから入り、`app` にルーティングされます。アプリはデータを PostgreSQL と ClickHouse に保存します。同梱のプローブがモニターのチェックを実行し、結果を ingress 経由で報告します。

```mermaid title="Docker Compose によるデプロイ"
flowchart TB
    Users["ユーザーと<br/>エージェント"]
    Proxy["独自の<br/>リバースプロキシ<br/>(任意)"]
    Targets["監視対象のサイト"]
    subgraph Server["あなたのサーバー"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1,<br/>browser-runner"]
        Runner["global-runner"]
        subgraph Data["データストア"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"プロキシなし"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    Probe -->|結果| Ingress
    Runner -->|ジョブ| App
    Probe -->|チェック| Targets
    Data ~~~ Probe
    Data ~~~ Runner
```

| サービス | イメージ | 役割 |
| --- | --- | --- |
| `ingress` | `oneuptime/nginx` | ポート 80 と 443 ですべてのトラフィックを受け、アプリにルーティングします。OneUptime が証明書を管理する場合は HTTPS を提供します。 |
| `app` | `oneuptime/app` | ダッシュボード、API、ステータスページ、テレメトリの取り込み、バックグラウンドワーカー。 |
| `probe-1` | `oneuptime/probe` | モニターのチェックを実行するグローバルプローブ。ホストのネットワークを使います。 |
| `browser-runner` | `oneuptime/browser-runner` | `probe-1` が合成モニターを実行するブラウザー（Chromium と Firefox）。`probe-1` 以外からは届きません。自分で動かすプローブには、専用のものが必要です。[合成モニターを実行する](/docs/probe/custom-probe#合成モニターを実行する) を参照してください。 |
| `global-runner` | `oneuptime/runner` | すべてのプロジェクトの Runbook の JavaScript のステップと OneUptime AI のコード修正を実行する、同梱のグローバル Runner。 |
| `postgres` | `postgres:17` | 設定と状態: モニター、インシデント、ユーザー。`postgres` ボリュームに保存されます。 |
| `clickhouse` | `clickhouse/clickhouse-server:26.8.80.15` | テレメトリ: ログ、メトリクス、トレース、例外。`clickhouse` ボリュームに保存されます。 |
| `valkey` | `valkey/valkey:9.1-alpine` | 複数の OneUptime サーバーが共有するキャッシュです。`app` が一つだけならキャッシュを自分のプロセス内に持つため、このサービスは自動では起動しません。`COMPOSE_PROFILES` の `ha` プロファイル、またはスケールオーバーレイのいずれかのプロファイルで起動します。 |

新規インストールは `postgres:17` を実行します: `npm start` は、PostgreSQL が初めて起動する前に `config.env` に `POSTGRES_VERSION=17` を設定します。`config.env` に `POSTGRES_VERSION` がないインストールは、[PostgreSQL を新しいメジャーバージョンに移す](#postgresql-を新しいメジャーバージョンに移す) のとおり `npm run upgrade-postgres` が PostgreSQL 17 と `postgres-17` ボリュームに移すまで、`postgres:15` を実行します。スタンドアロン・クイックスタートは `postgres:15` を実行します。

Valkey がない場合、`app` は Valkey が保持するはずのものを自分のメモリーに保持します。停止するときにそれを PostgreSQL に書き込むので、OneUptime を再起動しても更新しても何も失われません。強制終了されたりサーバーが故障したりしても、呼び出そうとしていた人は全員呼び出されます。失われるのは一部の集計の最後の数秒だけで、その瞬間にサインインしていた人は最初からやり直します。後から OneUptime に Valkey を用意したり、それを再びオフにしたりすると、集計も一緒に移され、失われてはならないものは PostgreSQL に残ります。

> [!NOTE]
> `valkey` サービスを実行するには、`config.env` で `COMPOSE_PROFILES` に `ha` を加え、`VALKEY_HOST=valkey` を設定します。このサービスは、Redis 7.2 の BSD ライセンスのフォークである [Valkey](https://valkey.io) を実行し、`VALKEY_*` 設定で構成します。Redis プロトコルを話すサーバーならどれでも動作します。必要ならマネージド Redis に `VALKEY_HOST` を向けてください。これらの設定は 13.0.0 までは `REDIS_*` という名前でした。古い名前も引き続き読み込まれ、コンテナーは引き続きホスト名 `redis` にも応答します。古い `config.env` を編集する必要はありません。その `VALKEY_HOST` または `REDIS_HOST` が `valkey` サービスを指していて、それを起動するものがないとき、`npm start` はその設定を空にし、そのことを表示します。

大規模な本番環境や高可用性が必要な場合は、代わりに Kubernetes で [Helm チャート](https://artifacthub.io/packages/helm/oneuptime/oneuptime) を使ってください: Docker Compose は一台のサーバーで各サービスを一つずつ実行します。データとキーごとインストールを移すには、[OneUptime の移行](/docs/installation/move) を参照してください。

## 要件

サーバーのサイズは、そこで何を動かすかで選びます。メモリとディスクを左右するのはテレメトリ (ログ、メトリクス、トレース) です。データ量がわかったら [サイジングとキャパシティプランニング](/docs/installation/sizing) を参照してください。

| | 推奨 | ホームラボの最小構成 |
| --- | --- | --- |
| **メモリ** | 16 GB | 8 GB |
| **CPU** | 8 コア | 4 コア |
| **ディスク** | 400 GB | 20 GB |
| **システム** | Ubuntu 22.04、または Debian、Ubuntu、RHEL ベースの Linux | 同じ |
| **アーキテクチャ** | x86-64 (`amd64`) または ARM (`arm64`) | 同じ |

ホームラボの最小構成は、個人利用や実験向けです。Raspberry Pi で OneUptime を動かしているユーザーもいます。

Docker は OneUptime のデータベースをデータルート `/var/lib/docker` の下に保持し、移動しない限り、それはシステムディスク上にあります。サーバーの大きなディスクが別のディスクである場合は、最初に起動する前に [OneUptime のデータを専用のディスクに置く](#oneuptime-のデータを専用のディスクに置く) を参照してください。

ほかにも次のものが必要です:

- **Docker** と **Docker Compose v2** プラグイン (`docker compose` コマンド)。
- **Git**。OneUptime の取得に使います。
- **Node.js と npm**。Docker Compose をラップする `npm start` と `npm run update` スクリプトを実行します。
- **空いているポート 80、443、4317**。下の表に、OneUptime がホストで使うすべてのポートを示します。

| ホストのポート | 使用元 | 設定 | 用途 |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | ダッシュボード、API、テレメトリの取り込み、Let's Encrypt の検証。 |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | OneUptime が証明書を管理する場合のインスタンスの HTTPS、およびカスタムドメインのステータスページとダッシュボード。 |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | OpenTelemetry のエクスポーターと独自のプロキシからの、TLS なしの gRPC 上の OTLP。閉じるには設定を空にします。[gRPC で OTLP を送る](#grpc-で-otlp-を送る) を参照してください。 |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | `npm run backup` と `restore.sh` がサーバー自身から PostgreSQL に到達するためのもの。`127.0.0.1` だけで公開されます。 |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | プローブ自身のサーバー。サーバーの外からは必要ありません。 |
| 4100 | `browser-runner` | `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` | `probe-1` が合成チェックを渡す場所。`127.0.0.1` だけで待ち受けます。ほかのプログラムがこのポートを使っている場合は `npm start` がそう伝えるので、空いているポートを設定してください。 |
| 5140、UDP と TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | ネットワークデバイスからの syslog。[ネットワークイベント](/docs/monitor/network-events) を参照してください。 |
| 2055、4739、6343、UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`、`GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`、`GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | ネットワークデバイスからの NetFlow、IPFIX、sFlow。[ネットワークトラフィック](/docs/monitor/network-traffic) を参照してください。 |
| 162、UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP トラップ。サーバー上の別のプログラムがこのポートを使っている場合は、`1162` など 1024 より大きいポートを設定し、デバイスのトラップをそこに送ってください。[ネットワークデバイス モニター](/docs/monitor/network-device-monitor) を参照してください。 |

`probe-1` はホストのネットワークを使うため、サーバーのすべてのアドレスで syslog、フローレコード、SNMP トラップを待ち受けます。ファイアウォールで、これらのポートにはネットワークデバイスだけが届くようにしてください。レシーバーを閉じるには、その設定を `config.env` で `false` にして `npm start` を実行します: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`、`GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (フローの三つのポートすべて)、`GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED` です。フローのポートを `0` にすると、そのポートだけが閉じます。低 RAM オーバーレイ `docker-compose.low-ram.yml` では、syslog のレシーバーとフローのコレクターはオフのままです。

これらのポートは空いている必要はありません。ほかのプログラムがポートを使っている場合、そのレシーバーはオフのままで、OneUptime のほかの部分は動きます。プローブのログには開けなかったポートが示され、`npm run doctor` はそのポートを移す設定を示します。

インストールの [動画ウォークスルー](https://youtu.be/j1SWmMW2oL4) もあります。

## OneUptime をインストールする

新しい Ubuntu、Debian、または RHEL 系のサーバーでは、一つのコマンドで以下の手順をまとめて実行できます。足りない Docker、Git、Node.js をインストールし、release ブランチを `oneuptime` フォルダーにクローンし、利用者が開くアドレスを尋ねてから `npm start` を実行します:

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

管理者アカウントのメールアドレスとパスワード、メールサーバーも尋ねます。どちらも Enter で飛ばせます。OneUptime が起動すると、`npm run finish-setup` を実行します。これは管理者アカウント、HTTPS、メール（管理者へのテストメール送信を含む）、プローブ、バックアップを確認し、Let's Encrypt の証明書のように自動で揃うものを数分待ちます。最後に、済んでいない項目ごとにやるべきことを示す 一つのまとめを表示します。もう一度確認するには、`oneuptime` フォルダーで `npm run finish-setup` を実行します。

cloud-init などから質問なしでインストールするには、回答を環境変数で渡します。インストーラーの先頭のコメントにすべて載っています。次のコマンドは Let's Encrypt による HTTPS、管理者アカウント、メールを設定し、サインアップをオフにします:

```bash
curl -fsSL https://oneuptime.com/install.sh | \
  ONEUPTIME_HOST=oneuptime.example.com \
  ONEUPTIME_HTTPS_MODE=letsencrypt \
  ONEUPTIME_FIRST_ADMIN_EMAIL=admin@example.com \
  ONEUPTIME_FIRST_ADMIN_PASSWORD='a passphrase of 15 characters or more' \
  ONEUPTIME_SMTP_HOST=smtp.example.com \
  ONEUPTIME_SMTP_USERNAME=alerts@example.com \
  ONEUPTIME_SMTP_PASSWORD='your mail password' \
  ONEUPTIME_DISABLE_SIGNUP=true \
  bash
```

systemd のあるサーバーでは、インストーラーは Docker が起動のたびに開始するようにもする (`systemctl enable docker`) ため、OneUptime は再起動の後に戻ってきます。

本番環境ではこの方法で OneUptime を実行してください。インストーラーは下の[リポジトリ全体からのインストール](#リポジトリ全体からのインストール)をセットアップし、`npm run update`、`npm run backup`、`npm run restore`、`npm run doctor` がその運用を支えます。[スタンドアロン・クイックスタート](#スタンドアロンクイックスタートクローン不要nodejs-不要)は OneUptime を試すためのものです。

### スタンドアロン・クイックスタート（クローン不要・Node.js 不要）

クイックスタートは OneUptime を一つのファイルから実行するもので、試用向けです。頼りにするサーバーには上のインストーラーを使ってください。クイックスタートには、フルインストールのツールがどれもありません:

- `npm run update`: 新しい設定を追加し、変更された既定値を設定し、アップデートがメジャーバージョンを飛ばす前に止まります。クイックスタートでは、代わりに [クイックスタートを更新する](#クイックスタートをアップデートする) のとおりファイルをもう一度ダウンロードします。
- `npm run backup` と `npm run restore`、そして Admin Dashboard のサーバーの設定がそれらのバックアップについて表示する内容: [クイックスタートをバックアップする](#クイックスタートをバックアップする) のとおり手作業で行います。
- `npm run doctor` と、`npm start` が OneUptime の起動前後に行うチェック: クイックスタートには、下にある独自の doctor があります。
- サーバーに合わせたメモリ上限: メモリが 16 GB 未満なら、ファイルのヘッダーにあるとおり、`.env` に自分で設定してください。
- 低 RAM とスケールのオーバーレイ。
- フルインストールが開くポート 4317 での gRPC 上の OTLP: クイックスタートは、ファイルのヘッダーにあるとおり、`.env` で `ONEUPTIME_OTLP_GRPC_PORT` を設定している間だけそのポートを開きます。

Compose v2 プラグイン付きの Docker がすでに入っていて、リポジトリをクローンしたりホストに Node.js をインストールしたりせずに OneUptime を起動したい場合は、単独の `compose.quickstart.yml` ファイルをプローブの seccomp プロファイルと一緒にダウンロードし、そのフォルダーで起動します:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

初回起動時に `init-secrets` がランダムな 256 ビットのシークレットを永続的な Docker ボリュームへ生成するため、再起動後も自動的に再利用されます。ClickHouse の設定も Compose ファイル内に直接組み込まれています。`browser-runner` サービスは合成モニターのブラウザーをフルインストールと同じように制限して実行し、その seccomp プロファイルは `compose.quickstart.seccomp.json` にあります。このファイルは同じフォルダーに置いてください。ない場合、起動は何も変更する前に止まります。

独自の `HOST`、HTTPS、ポート、メール、またはシークレットを設定するには、`compose.quickstart.yml` と同じディレクトリに標準の `.env` ファイルを置き、`docker compose -f compose.quickstart.yml up -d` をもう一度実行します。[`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) にあるアプリ、イングレス、プローブ、Runner の設定はすべてそこで使え、デフォルト値もフルインストールと同じです。`$` や `#` を含む値は、`GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'` のように一重引用符で囲んでください。囲まないと、Compose は `$` を変数の始まり、`#` をコメントの始まりとして読みます。

次に、起動後にアプリがログに書き出すサインアップリンクで管理者アカウントを作成します: サーバーのセットアップトークンを含むそのリンクだけが、最初のアカウントを作成できます。次のコマンドでリンクを見つけられます:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

うまく動かないときは、`compose.quickstart.yml` の隣でクイックスタートの doctor を実行します。OneUptime 自身のイメージで、クイックスタートのネットワーク上で動くため、リポジトリも Node.js も必要ありません:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

PostgreSQL と ClickHouse（`.env` に指定があれば Valkey も）が応答することとアプリの準備ができていることをチェックし、`npm run doctor` と同じように OneUptime に自身の状態を問い合わせて、問題を重大な順にそれぞれの直し方とともに一覧表示し、続いて、どの製品がオフになっているかなど、問題ではないものの知っておくとよいことを • 付きで示します。✗ の付いた直すべきものがあると `1` で終了し、`npm run doctor` と同じように `--json` と `--quiet` を受け付けます。コンテナーそのものは見えないため、それには `docker compose -f compose.quickstart.yml ps` を実行するよう示します。ただし、その実行に限り Docker ソケットを読み取り専用で渡した場合は別です:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

:::details Unraid の Compose Manager でスタンドアロン・クイックスタートを実行する
Unraid の Apps タブから Compose Manager（または Compose Manager Plus）をインストールし、PostgreSQL・ClickHouse・生成されたシークレットが `docker.img` の外に保存されるよう、SSD またはキャッシュ上の `appdata` 共有に永続フォルダーを作成します。

```bash
mkdir -p /mnt/user/appdata/oneuptime/{postgres,clickhouse,server-secrets,agent-secrets}
```

Unraid で Docker を開いて Add Stack をクリックし、スタックの名前を `oneuptime` にします。Compose タブに `https://oneuptime.com/compose.quickstart.yml` を貼り付け、末尾の `volumes:` ブロックを次のものに置き換えます。データとシークレットは作成したフォルダーに入り、ほかのボリュームは `docker.img` に残ります。

```yaml title="compose.quickstart.yml"
volumes:
  postgres:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/postgres
  clickhouse:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/clickhouse
  server-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/server-secrets
  agent-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/agent-secrets
  runner-secrets:
  postgres-secrets:
  clickhouse-secrets:
  valkey-secrets:
  ingress-secrets:
  valkey:
  clamav:
  browser-runner-key:
  telemetry-wal:
```

スタックには、プローブのブラウザー用のセキュリティプロファイル `compose.quickstart.seccomp.json` も Compose ファイルの隣に必要です。これがないと何も起動しません。Unraid のターミナルで、スタックのフォルダーにダウンロードします（次は `oneuptime` という名前のスタックのフォルダーです。別の名前やフォルダーを選んだ場合は、そちらを使います）。

```bash
curl -fsSL https://oneuptime.com/compose.quickstart.seccomp.json -o /boot/config/plugins/compose.manager/projects/oneuptime/compose.quickstart.seccomp.json
```

Unraid の WebGUI がポート 80 と 443 を使用しているため、ENV タブで OneUptime を別のポートへ移し、`HOST` に Unraid のアドレスとポートを設定します（リバースプロキシの背後に置く場合は `HOST=oneuptime.example.com`、`HTTP_PROTOCOL=https`、`PROVISION_SSL=false`、`TRUSTED_PROXY_HOPS=2` を設定します）。

```ini title=".env"
HOST=192.168.1.50:8080
HTTP_PROTOCOL=http
ONEUPTIME_HTTP_PORT=8080
STATUS_PAGE_HTTPS_PORT=8443
```

`compose.quickstart.yml` では `probe-1` が内部の `oneuptime` ブリッジネットワーク経由で `ingress` に接続するため、ホストポートを変更しても同梱のプローブは切断されません。Compose Up をクリックして `http://192.168.1.50:8080` を開きます。
:::

### リポジトリ全体からのインストール

:::steps
### release ブランチをクローンする

`release` ブランチには最新リリースのファイルが入っています。

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### config.env を作成する

OneUptime の設定はすべて `config.env` にあります。サンプルから始めます:

```bash
cp config.example.env config.env
```

`config.env` には、インストールのすべてのパスワードとキーが入ります。`npm start` は、それらを書き込む前に、ファイルを自分だけが読み書きできるようにし (モード `600`)、サーバーのほかのユーザーが読める `config.env` について警告します。[シークレットをシークレットストアに保管する](/docs/self-hosted/hardening#シークレットをシークレットストアに保管する) を参照してください。

`config.example.env` には、ほとんどのインストールが変更する設定が並んでいます。OneUptime のサーバーが読み取るほかのすべての設定も `config.env` で使えます。たとえば、サインインのレート制限の `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50` です: `npm start` がそれを OneUptime に渡し、設定しなかったものは既定値のままです。

[設定リファレンス](/docs/self-hosted/settings-reference) には、すべての設定が、その既定値と、それを設定する Helm チャートの値とともに一覧表示されています。

`npm start` は、OneUptime のどの部分も読み取らない `config.env` の名前について警告し、おそらく意図した設定を示します:

```text
  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?
```

これは警告にすぎず、OneUptime は起動します。`npm run doctor` も直し方とともに同じことを伝えます。Docker Compose が起動するプローブと Runner は、独自の `GLOBAL_PROBE_1_...`、`GLOBAL_PROBE_2_...`、`GLOBAL_RUNNER_...` の設定を読み取ります。それらのどれかに別の設定を渡すには、`docker-compose.override.yml` でそのサービスの `environment` に追加します。

### ホスト名を設定する

`config.env` を開き、`HOST` に OneUptime へのアクセスに使うドメイン名または IP アドレスを `http://` なしで設定します。`localhost` のままにするのは、自分のコンピューターで OneUptime を試す場合だけにしてください。 IPv6 アドレスは Web アドレスと同じく角かっこで囲み、ポートがあればその後ろに付けます: `HOST=[2001:db8::1]:8080`。

```ini title="config.env"
HOST=oneuptime.example.com
```

### OneUptime を起動する

:::tabs
@tab npm
```bash
npm start
```
@tab Docker CLI
```bash
sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d
```
最初の起動の前に、[ランダムなシークレットを生成する](#ランダムなシークレットを生成する) のとおりにプレースホルダーのシークレットを自分で置き換えてください。自動で置き換えるのは `npm start` だけです。

素の `docker compose` が読むのは `config.env` ではなく `.env` です。`WithConfig.sh` なしで実行するには、`.env` を `config.env` へのリンクにしておきます（一度だけ）: `ln -s config.env .env`。それでも低 RAM オーバーレイ（`ONEUPTIME_COMPOSE_OVERLAY=low-ram`）は追加されず、シェルがエクスポートした変数が `.env` の変数より優先されます。どちらかに頼っている場合は、`npm start` か `sh Scripts/Install/WithConfig.sh docker compose ...` を使ってください。
:::

`npm start` は最初にサーバーを確認します。対象は Docker、メモリー、ディスクの空き容量、OneUptime が使うポート、そして `HOST` です。OneUptime の動作を妨げる問題があればそこで止まり、何を変えればよいかを示します。続いて `config.env` のプレースホルダーのシークレットそれぞれにランダムな値を設定し、OneUptime を起動して、すべての部分が応答するまで待ちます。最初の起動には数分かかります。Docker がイメージをダウンロードし、OneUptime がデータベースを作成するためです。最後に **OneUptime is up!** と開くアドレスを表示して終了します。

### 最初のアカウントを作成する

`npm start` が **OneUptime is up!** の後に表示するサインアップリンク (たとえば `http://localhost/accounts/register?setup=...`) を開き、サインアップします。新しいインスタンスの最初のアカウントはマスター管理者になり、`/admin` で Admin Dashboard を開けます。そのアカウントを作成できるのは、サーバーのセットアップトークン (`config.env` の `ONEUPTIME_SETUP_TOKEN`) を含むリンクだけです: トークンのないサインアップは拒否されるため、最初にサーバーを見つけた誰かが自分を管理者にすることはできません。`npm run status-check` はリンクをもう一度表示します。サーバーにアカウントができると、トークンは使われなくなります。

ブラウザーを使わずにアカウントを作成するには、最初に起動する前に `config.env` で `ONEUPTIME_FIRST_ADMIN_EMAIL` と `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 から 100 文字) を設定します: OneUptime は起動時にアカウントを作成し、その後 `config.env` からパスワードを削除できます。`https://oneuptime.com/install.sh` のインストーラーはこれらを尋ねます。

ページにアクセスできる人は誰でも、あなたのあとにサインアップできます。それを止めるには、Admin Dashboard を開いて **設定 > 認証** に移動し、 **サインアップを許可** をオフにします。プロジェクトに招待した人は引き続きアカウントを作成できます。最初の起動からサインアップをオフにするには、その前に `config.env` で `DISABLE_SIGNUP=true` を設定します: OneUptime はサーバーが新しい間に一度だけそれを読み取り、それ以降はスイッチが決めます。

続いて `/admin/setup` でサーバーのセットアップを完了します。ここでメール、SMS、電話を設定してテストします。[サーバーのセットアップを完了する](/docs/installation/self-hosting-guide#サーバーのセットアップを完了する)を参照してください。
:::

### ランダムなシークレットを生成する

`config.example.env` では、すべてのシークレットが GitHub で公開されているプレースホルダーになっています。`npm start` は何かを起動する前にそれぞれへ独自のランダムな値を設定し、埋めた設定の名前を表示します:

| 設定 | 保護するもの |
| --- | --- |
| `ONEUPTIME_SECRET` | OneUptime の内部サービス間の呼び出し。 |
| `ENCRYPTION_SECRET` | OneUptime が保存するシークレット (統合のトークンや SMTP パスワードなど) と、発行するサインイントークン。 |
| `DATABASE_PASSWORD`、`CLICKHOUSE_PASSWORD`、`VALKEY_PASSWORD` | 三つのデータストア。 |
| `REGISTER_PROBE_KEY` | インスタンスへのプローブの登録。 |
| `GLOBAL_PROBE_1_KEY`、`GLOBAL_PROBE_2_KEY` | Docker Compose が実行できるグローバルプローブ (デフォルトでは `probe-1` が動きます)。 |
| `GLOBAL_RUNNER_KEY` | すべてのプロジェクトの JavaScript のステップと AI によるコード修正を実行する、同梱のグローバル Runner。 |
| `ONEUPTIME_SETUP_TOKEN` | 新しいサーバーの最初のアカウント (管理者) の作成: それを含むサインアップリンクだけが作成できます。サーバーにアカウントができると使われません。 |

> [!IMPORTANT]
> OneUptime を起動した後は、シークレットをそのまま保持してください。PostgreSQL はデータベースを作成するときにだけパスワードを受け取り、後で `ENCRYPTION_SECRET` だけを変更すると、古いシークレットで暗号化されたすべての値が読めなくなります: 代わりに `npm run rotate-encryption-secret` でローテーションしてください。これは保存されているすべての値を新しいキーで暗号化し直します。そのため `npm start` は、PostgreSQL がデータベースを作成する前の新規インストールでだけ、`DATABASE_PASSWORD` と `ENCRYPTION_SECRET` を設定します。

Docker CLI を使う場合は、最初の起動の前に `config.env` を自分だけのものにし、プレースホルダーを自分で置き換えます:

```bash
chmod 600 config.env
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

最後のコマンドが `0` を出力すれば、プレースホルダーは残っていません。ループは GNU `sed` を使います。これはどの Linux サーバーにもあり、ファイルのモードを保ちます。

## HTTPS を設定する

OneUptime は、HTTPS を追加する三つの方法のどれかを選ぶまで、通常の HTTP で応答します:

| | OneUptime に証明書を取得させる | 独自の証明書を使う | 独自のリバースプロキシを使う |
| --- | --- | --- | --- |
| **TLS の終端** | OneUptime の `ingress`。自動で更新される無料の Let's Encrypt の証明書を使います | OneUptime の `ingress`。渡した証明書を使います: 独自の認証局が発行したもの、ワイルドカード証明書、購入したもの | 独自のプロキシ: Caddy、Nginx、ロードバランサー |
| **必要なもの** | サーバーを指す公開ドメイン名と、インターネットから届くポート 80 と 443 | ドメインの証明書とその秘密鍵 | プロキシと、ドメインの証明書 |
| **設定** | `PROVISION_SSL=true`、`HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`、`SSL_CERTIFICATE_KEY_FILE`、`HTTP_PROTOCOL=https` | `PROVISION_SSL=false`、`HTTP_PROTOCOL=https`、`TRUSTED_PROXY_HOPS=2` |
| **カスタムドメインのステータスページ** | 追加の設定なしで動きます | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` による無料の証明書、またはドメインごとにアップロードする証明書 | プロキシがそれらのドメインも提供する必要があります: [独自のプロキシの背後のカスタムドメイン](#独自のプロキシの背後のカスタムドメイン) を参照してください |

ステータスページやダッシュボードをカスタムドメインに置く場合は、OneUptime に TLS を任せるほうが簡単です。ingress がそれらのドメインの証明書を自分で注文し、提供します。

`HTTP_PROTOCOL=https` を設定すると、OneUptime は HTTPS のリンクを作り、サインイン用の Cookie を HTTPS 上に保ち、ブラウザーに `HOST` へは HTTPS でだけアクセスするよう伝えます。ブラウザーはその名前のすべてのポートについて、一年間これを守ります。そのため、いつか `HOST` が再び通常の HTTP で応答する必要がある場合は、しばらく前に `HSTS_MAX_AGE_SECONDS=0` を `config.env` に設定してください。ブラウザーは次回のアクセス時にこのルールを忘れます。

### OneUptime に証明書を取得させる

:::steps
#### ドメインをサーバーに向ける

ドメインの DNS `A` レコード (IPv6 の場合は `AAAA`) を作成し、値にサーバーの公開 IP アドレスを設定します。`AAAA` レコードを作る場合は、OneUptime の IPv6 もオンにしてください ([訪問者のアドレス](#訪問者のアドレス)を参照)。

#### 証明書の取得をオンにする

`config.env` に次の値を設定します:

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

`HOST` はドメイン名である必要があります。OneUptime は IP アドレスや `localhost` の証明書は取得できません。 `LETS_ENCRYPT_ACCOUNT_KEY` を空のままにすると、OneUptime が Let's Encrypt アカウントのキーを自分で作成し、`ENCRYPTION_SECRET` で暗号化してデータベースに保存するため、データベースのバックアップにもキーが含まれます。`npm start` は `config.env` にキーを書き込みません。`LETS_ENCRYPT_NOTIFICATION_EMAIL` に Let's Encrypt からの更新通知が届きます。

#### 新しい設定で再起動する

```bash
npm start
```

#### HTTPS でインスタンスを開く

`https://oneuptime.example.com` を開きます。OneUptime は起動時に証明書を注文し、その後は 一時間ごとに確認して、残りが 30 日を切ると更新します。最初の証明書が届くまで (通常は数分以内)、ingress は一時的な自己署名証明書を提供し、ブラウザーが警告を表示します。
:::

### 別の ACME サーバーから、または DNS で証明書を注文する

OneUptime は、`HOST` の証明書とカスタムドメインの証明書を Let's Encrypt に注文します。Let's Encrypt は、インターネットからポート 80 で各名前に接続して確認します。`config.env` の設定でこれを変えられます:

- **別の ACME サーバー。** `ACME_DIRECTORY_URL` を設定すると、インターネットにアクセスできないサーバーからも届く、ACME を話す独自の認証局 (step-ca、HashiCorp Vault、Active Directory Certificate Services など) か、外部アカウントバインディングを求める公開の認証局 (ZeroSSL や Sectigo など) に注文します。
- **DNS による `HOST` の名前の確認 (DNS-01)。** `ACME_DNS_PROVIDER` を設定すると、TXT レコード `_acme-challenge.<HOST>` で `HOST` の名前を証明します。OneUptime はこのレコードを確認の前に DNS プロバイダーの API で追加し、確認の後に削除するため、ポート 80 はインターネットに対して閉じたままにできます。Cloudflare と Amazon Route 53 で使えます。カスタムドメインは所有者の名前で、OneUptime が書き込めないゾーンにあるため、引き続きポート 80 で確認されます。

これらは [OneUptime に証明書を取得させる](#oneuptime-に証明書を取得させる) の設定に加えて設定し、`npm start` で再起動します。これらの設定より前の `config.env` にはその行がありません: `npm run update` が追加します。

#### 独自の ACME サーバー

たとえば、インターネットが届かないネットワーク上の step-ca では:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime は HTTPS で ACME サーバーに接続するため、そのサーバーの証明書を信頼している必要があります: `TRUSTED_CA_CERTIFICATES_FILE` が指定するファイルに、認証局のルート証明書を入れてください ( [独自の認証局を信頼する](#独自の認証局を信頼する) を参照)。それがないと注文は失敗し、その旨が示されます。その後、ACME サーバーは、サーバーのポート 80 で、または `ACME_DNS_PROVIDER` を使って DNS で、`HOST` の名前を確認します。ブラウザーは、それが動くデバイスが独自の認証局を信頼していれば、この証明書を信頼します。`npm run doctor` も、そのファイルに照らして証明書をチェックします。

外部アカウントバインディングを求める ACME サーバーでは、そのサーバーが示すキー ID と HMAC キーを設定します。ここでは ZeroSSL の例です:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime が Let's Encrypt のレート制限内に収まるよう注文の間隔を空けるのは、Let's Encrypt に注文するときだけです。step-ca の証明書 (変更しない限り 24 時間) のように有効期間が 90 日より短い証明書は、90 日の証明書と同じ割合の期間が残った時点で更新され、 **OneUptime のヘルス** と `npm run doctor` が警告します: `HOST` の証明書は有効期間の最後の三分の一で更新され、24 時間の証明書なら期限切れの 8 時間前です。

#### DNS で HOST の名前を証明する

Cloudflare では、 **My Profile > API Tokens** で、`HOST` を含むゾーンに対する **Zone > Zone > Read** と **Zone > DNS > Edit** の権限を持つ API トークンを作成します:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

Amazon Route 53 では、IAM ユーザーのアクセスキーを指定します:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

EC2 インスタンスでは、アクセスキーを空のままにすると、代わりにインスタンスプロファイルのロールを使います。コンテナーから届くよう、インスタンスのメタデータのホップ制限を 2 に設定してください。IAM ユーザーまたはロールには次の権限が必要です:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "route53:ChangeResourceRecordSets",
      "Resource": "arn:aws:route53:::hostedzone/Z0123456789ABCDEFGHIJ"
    },
    {
      "Effect": "Allow",
      "Action": ["route53:GetChange", "route53:ListHostedZonesByName"],
      "Resource": "*"
    }
  ]
}
```

OneUptime は、Route 53 がすべてのネームサーバーでレコードを返すようになるまで待ってから、ACME サーバーに確認させます。注文が失敗すると、Admin Dashboard の **OneUptime のヘルス** が、DNS プロバイダーの応答のとおりに理由を示します: 受け付けられないトークンやキー、足りない権限、`HOST` を含むゾーンがないことなどです。注文の後に OneUptime が削除できなかったレコードは害になりません: ログにその名前が示されるので、手で削除できます。

### 独自の証明書を使う

OneUptime の ingress は、手持ちの証明書で `HOST` を HTTPS で提供します: 独自の認証局が発行したもの、ワイルドカード証明書、購入したものです。前段にプロキシは置かず、Let's Encrypt には何も注文しません。

:::steps
#### 証明書を certs フォルダーに置く

証明書 (後ろにチェーンを続けたもの) と秘密鍵を OneUptime のフォルダーの `certs` フォルダーにコピーし、鍵は所有者だけが読めるようにします:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

どちらのファイルも PEM 形式です。証明書のファイルは `-----BEGIN CERTIFICATE-----` で始まり、`fullchain.pem` と同じように、ドメインの証明書が先で、その後に発行した認証局の証明書が続きます。鍵のファイルは `-----BEGIN PRIVATE KEY-----` またはそれに似た行で始まり、パスフレーズはありません。ingress はパスフレーズを入力できないためです: `openssl pkey -in key.pem -out key-without-passphrase.pem` でパスフレーズのない鍵を書き出せます。`.pfx` や `.p12` のファイルからは、`openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` と `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key` で両方を取り出せます。`certs` フォルダーに置いたファイルに Git は手を触れません。

#### config.env で証明書と鍵のファイルを指定する

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

証明書は `HOST` をカバーしている必要があります: その名前、または `*.example.com` のようなワイルドカードです。どちらのパスも `./certs/` で始まります: Docker Compose はそのフォルダーを読み取り専用で ingress にマウントし、このサーバーのほかのフォルダーはマウントしません。これらの設定より前の `config.env` にはその行がありません: `npm run update` が追加します。

#### 新しい証明書の設定で再起動する

```bash
npm start
```

`npm start` は、ingress と同じように、まずファイルをチェックします。ファイルがないとき、鍵が証明書のものでないとき、証明書が `HOST` をカバーしていない、期限が切れている、またはチェーンの後に置かれているとき、そして `PROVISION_SSL=true` によって `HOST` の証明書がもう一つ注文されることになるときは、止まります。何を変えればよいかを示し、問題がなければ `HOST` がどの証明書で提供されるかを示します。`npm run doctor` も同じことを示します。

#### インスタンスを開いて証明書を確かめる

`https://oneuptime.example.com` を開きます。ブラウザーに自分の証明書が表示されます。
:::

証明書を更新するには、新しいファイルを同じ名前で古いファイルに上書きコピーします。ingress は毎分ファイルを読み直し、再起動なしで一、二分以内に新しい証明書を提供します。提供するのはチェックに通る組だけです: たとえば、古い鍵と組み合わせた更新後の証明書は提供されません。その場合 ingress は今の証明書を使い続け、その理由をログ (`docker compose logs ingress`) に記録します。

Admin Dashboard の **OneUptime のヘルス** は、`HOST` を提供している証明書の期限が切れる 14 日前に警告し、サーバーの管理者にメールを送ります。ingress が代わりに一時的な証明書を提供しているとき (一度もあなたの証明書を提供できていない場合に起こります) も、そのことと、どこを確認すればよいかを示します。

[スタンドアロン・クイックスタート](#スタンドアロンクイックスタートクローン不要nodejs-不要) も同じように、`compose.quickstart.yml` と同じフォルダーにある `certs` フォルダーを ingress にマウントします: ファイルをそこにコピーし、同じ行をその `.env` に書いて、`docker compose -f compose.quickstart.yml up -d` を実行してください。フォルダーがなければ、クイックスタートの起動時に Docker が作成し、Linux では所有者が root になります: `sudo` なしでファイルをコピーできるよう、先に `mkdir certs` で自分で作成してください。クイックスタートにはファイルをチェックする `npm start` がありません: ingress がファイルを提供しないときは、`docker compose -f compose.quickstart.yml logs ingress` が理由を示します。

### 独自のリバースプロキシを使う

この手順では、OneUptime と同じサーバーでプロキシを実行します。プロキシが別のマシンで動いている場合は最初の手順を飛ばし、このサーバーのポート 80 にプロキシを向けたうえで、クラウドプロバイダーのファイアウォールでポート 80 と 443 にはプロキシだけが届くようにしてください。プロキシを通らずに OneUptime に届いた訪問者は、OneUptime が自分を数えるアドレスを選べてしまいます。

:::steps
#### ingress をポート 80 と 443 から移す

プロキシがポート 80 と 443 を使うので、ingress を別のポートに移し、このサーバーのループバックアドレス `127.0.0.1` だけで公開して、訪問者がプロキシを通してしか OneUptime に届かないようにします:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

最後の行は、gRPC 上の OTLP のポートもループバックアドレスに留めます。[プロキシはそこに到達できます](#独自のプロキシを通して)。

プローブはホストのネットワークを使い、`http://localhost` 経由で OneUptime に到達します。`npm start` がこれを ingress の新しいポート `http://localhost:8080` に移し、そのことを表示します。

#### プロキシの背後にあることを OneUptime に伝える

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
TRUSTED_PROXY_HOPS=2
```

`HTTP_PROTOCOL=https` を設定すると、OneUptime が作るリンクが HTTPS になります。`TRUSTED_PROXY_HOPS=2` はあなたのプロキシと OneUptime の ingress を数えるので、OneUptime は IP 許可リストとレート制限に訪問者の実際のアドレスを使います。CDN やロードバランサーなど、`X-Forwarded-For` に追記するプロキシがほかにもあれば、その分だけ 一つずつ増やしてください。

#### 新しいポートで OneUptime を再起動する

```bash
npm start
```

`npm start` は ingress がいま待ち受けている `127.0.0.1:8080` で OneUptime を確認し、最後に **OneUptime is up!** と表示して終了します。

これで ingress に届くのはこのサーバーだけです。ingress はホスト名でリクエストをルーティングします。アプリケーション全体に到達するのは `HOST` と `localhost` だけで、アドレス `127.0.0.1` を含むそれ以外の名前はステータスページのドメインとして扱われます。そのため、プロキシはブラウザーが求めた名前である `HOST` をそのまま渡し、プローブは `http://localhost:8080` を呼び出し、`npm start` の最後のチェックは `npm run doctor` と同じく、ホスト名 `localhost:8080` で `127.0.0.1:8080` に接続します。

#### プロキシを構成する

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	reverse_proxy localhost:8080
}
```
Caddy は証明書を自分で取得・更新し、HTTP を HTTPS にリダイレクトし、WebSocket 接続を通します。ファイルを変更したら、`sudo systemctl reload caddy` などで Caddy を再読み込みしてください。

`config.env` には上の手順の設定が残ります: `HTTP_PROTOCOL=https`、`PROVISION_SSL=false`、そして Caddy と ingress を数える `TRUSTED_PROXY_HOPS=2` です。その後、`npm run doctor -- --all` は `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` と表示します。
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    listen [::]:80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl http2;
    listen [::]:443 ssl http2;
    server_name oneuptime.example.com;

    ssl_certificate     /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/oneuptime.example.com/privkey.pem;

    # The limits OneUptime's own ingress uses.
    client_max_body_size 50M;
    proxy_read_timeout 300s;
    proxy_send_timeout 300s;

    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $oneuptime_connection_upgrade;

    location / {
        proxy_pass http://127.0.0.1:8080;
    }

    # OpenTelemetry over gRPC.
    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
    }
}
```
証明書のパスは、Certbot が Let's Encrypt 証明書を置く場所です。証明書をほかから入手した場合は、そのパスを使ってください。`sudo nginx -t && sudo systemctl reload nginx` でファイルを確認し、Nginx を再読み込みします。

Red Hat Enterprise Linux、それを基にした Rocky Linux や AlmaLinux などのシステム、そして Fedora では、SELinux が Nginx から OneUptime への接続を許しません。`sudo setsebool -P httpd_can_network_connect on` を実行するまで、訪問者には **502 Bad Gateway** が返されます。

`config.env` には上の手順の設定が残ります: `HTTP_PROTOCOL=https`、`PROVISION_SSL=false`、そして Nginx と ingress を数える `TRUSTED_PROXY_HOPS=2` です。その後、`npm run doctor -- --all` は `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` と表示します。
@tab Traefik
Traefik は、`127.0.0.1:8080` に届くよう、このサーバーでサービスとして、または `network_mode: host` のコンテナーで実行します。静的な設定ではエントリポイント、証明書リゾルバー、長めの読み取りタイムアウトを指定し、動的な設定のファイルで `HOST` を OneUptime に送ります:

```yaml title="/etc/traefik/traefik.yml"
entryPoints:
  web:
    address: ":80"
    http:
      redirections:
        entryPoint:
          to: websecure
          scheme: https
  websecure:
    address: ":443"
    transport:
      respondingTimeouts:
        readTimeout: 300s

certificatesResolvers:
  letsencrypt:
    acme:
      email: ops@example.com
      storage: /etc/traefik/acme.json
      httpChallenge:
        entryPoint: web

providers:
  file:
    directory: /etc/traefik/dynamic
```

```yaml title="/etc/traefik/dynamic/oneuptime.yml"
http:
  routers:
    oneuptime:
      rule: Host(`oneuptime.example.com`)
      entryPoints:
        - websecure
      service: oneuptime
      tls:
        certResolver: letsencrypt
  services:
    oneuptime:
      loadBalancer:
        servers:
          - url: http://127.0.0.1:8080
```
Traefik は証明書を自分で取得・更新し、ホスト名を渡し、訪問者が送ったものの代わりに `X-Forwarded-Proto` と `X-Forwarded-For` を設定し、WebSocket 接続と MCP のストリームを通します。Traefik 3 以降は、長いアップロードなど、60 秒以内に読み終えなかったリクエストを終了します: `readTimeout` で OneUptime 自身の ingress と同じ 300 秒を与えます。リクエスト本文の大きさは制限しませんが、OneUptime の ingress は 50 MB を超えるものを拒否します。静的な設定を変更したら Traefik を再起動してください。動的な設定のファイルは自分で読み直します。

動的な設定のファイルの代わりに、OneUptime の ingress に付けた Docker ラベルを使うこともできます。その場合は、静的な設定で `file` の代わりに Docker をプロバイダーとして指定し、Traefik をコンテナーで実行するときは `/var/run/docker.sock` をマウントします:

```yaml title="/etc/traefik/traefik.yml"
providers:
  docker:
    exposedByDefault: false
```

`docker-compose.override.yml` を `docker-compose.yml` の隣に作成するか、すでにあるファイルに次を追加します。`npm start` と `npm run update` はこのファイルを読み込みます:

```yaml title="docker-compose.override.yml"
services:
  ingress:
    labels:
      - traefik.enable=true
      - traefik.http.routers.oneuptime.rule=Host(`oneuptime.example.com`)
      - traefik.http.routers.oneuptime.entrypoints=websecure
      - traefik.http.routers.oneuptime.tls.certresolver=letsencrypt
      - traefik.http.services.oneuptime.loadbalancer.server.port=7849
```

その後、`npm start` を実行します。エントリポイント、証明書リゾルバー、読み取りタイムアウトはラベルでは設定できないため、静的な設定に残します。`7849` は、ingress がコンテナー内で HTTP を受け付けるポートです。

Traefik の前に Cloudflare のプロキシも置く場合は、Cloudflare が送る訪問者のアドレスを Traefik が保つよう、エントリポイントの `forwardedHeaders.trustedIPs` に Cloudflare のアドレスを挙げ、`TRUSTED_PROXY_HOPS=3` を設定します: Cloudflare、Traefik、ingress です。

`config.env` には上の手順の設定が残ります: `HTTP_PROTOCOL=https`、`PROVISION_SSL=false`、そして Traefik と ingress を数える `TRUSTED_PROXY_HOPS=2` です。その後、`npm run doctor -- --all` は `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` と表示します。
@tab HAProxy
HAProxy は、証明書 (後ろにチェーンを続けたもの) と鍵を一つのファイルから読みます: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`。`/etc/haproxy/haproxy.cfg` の `global` セクションは残し、その後ろにある残りの部分を次のセクションに置き換えます:

```text title="/etc/haproxy/haproxy.cfg"
defaults
    mode http
    option forwardfor
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    # WebSocket connections stay open this long while quiet.
    timeout tunnel  1h

frontend oneuptime_http
    bind :::80 v4v6
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :::443 v4v6 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
`:::443 v4v6` は、IPv6 と IPv4 の両方で訪問者を受け付けます。HAProxy はブラウザーが送ったとおりにホスト名を渡し、`option forwardfor` が訪問者のアドレスを `X-Forwarded-For` に追加し、`timeout tunnel` が静かな間も WebSocket 接続を開いたままにします。リクエスト本文の大きさは制限しませんが、OneUptime の ingress は 50 MB を超えるものを拒否します。`haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy` でファイルを確認し、HAProxy を再読み込みします。

`config.env` には上の手順の設定が残ります: `HTTP_PROTOCOL=https`、`PROVISION_SSL=false`、そして HAProxy と ingress を数える `TRUSTED_PROXY_HOPS=2` です。その後、`npm run doctor -- --all` は `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` と表示します。
@tab Apache
Debian と Ubuntu では、サイトに必要なモジュールをオンにします:

```bash
sudo a2enmod ssl http2 proxy proxy_http headers
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com
    Protocols h2 http/1.1

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # Some page addresses hold a name with a slash in it, such as qemu%2F100.
    AllowEncodedSlashes NoDecode

    # Everything goes to OneUptime, WebSocket connections included.
    ProxyPass        / http://127.0.0.1:8080/ nocanon upgrade=websocket
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache は訪問者のアドレスを自分で `X-Forwarded-For` に追加します。`upgrade=websocket` には Apache 2.4.47 以降が必要です。証明書のパスは、Certbot が Let's Encrypt 証明書を置く場所です。証明書をほかから入手した場合は、そのパスを使ってください。`sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2` でサイトをオンにし、Apache を再読み込みします。

Red Hat Enterprise Linux、それを基にした Rocky Linux や AlmaLinux などのシステム、そして Fedora では、SELinux が Apache から OneUptime への接続を許しません。`sudo setsebool -P httpd_can_network_connect on` を実行するまで、訪問者には **503 Service Unavailable** が返されます。

`config.env` には上の手順の設定が残ります: `HTTP_PROTOCOL=https`、`PROVISION_SSL=false`、そして Apache と ingress を数える `TRUSTED_PROXY_HOPS=2` です。その後、`npm run doctor -- --all` は `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` と表示します。
@tab Cloudflare Tunnel
Cloudflare はエッジで TLS を終端し、このサーバーの `cloudflared` が各リクエストを ingress に届けるため、このサーバーのポートをインターネットに開ける必要はありません。`cloudflared tunnel create oneuptime` でトンネルを作成すると、その認証情報ファイルが書き出されます。`cloudflared tunnel route dns oneuptime oneuptime.example.com` で `HOST` をトンネルに向けます。その後、認証情報ファイルを `/etc/cloudflared` に移し、`HOST` を ingress に送ります:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
`cloudflared` は、`localhost:8080` に届くよう、このサーバーでサービスとして、または `network_mode: host` のコンテナーで実行し、ファイルを変更したら再起動します。代わりに Cloudflare のダッシュボードで管理するトンネルでは、そこで `HOST` をサービス `http://localhost:8080` にルーティングします。

Cloudflare はホスト名を渡し、`X-Forwarded-Proto` を送り、訪問者のアドレスを `X-Forwarded-For` に追加し、WebSocket 接続を通します。OneUptime の応答に 100 秒より長くかかると、エラー 524 でリクエストを終了します。OneUptime 自身の ingress は 300 秒待ちます。Free プランと Pro プランでは 100 MB までのリクエスト本文を受け付け、OneUptime の ingress が受け付ける 50 MB より大きくなります。

Cloudflare は自分が提供する名前しか渡しません: 独自のドメインにあるステータスページ、ダッシュボード、フォームがトンネルに届くのは、Cloudflare アカウントのゾーンとして、それぞれ最後のルールより上にある専用のルールでトンネルにルーティングした場合か、Cloudflare for SaaS のカスタムホスト名とした場合だけです。

`config.env` には上の手順の設定が残ります: `HTTP_PROTOCOL=https`、`PROVISION_SSL=false`、そして Cloudflare と ingress を数える `TRUSTED_PROXY_HOPS=2` です (`cloudflared` は `X-Forwarded-For` にアドレスを追加しないため)。その後、`npm run doctor -- --all` は `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` と表示します。
@tab AWS ALB
Application Load Balancer は AWS Certificate Manager の証明書で TLS を終端し、各リクエストをこのサーバーのポート 80 に転送します。別のマシンにあるプロキシと同じく、上の最初の手順は飛ばします: ingress はポート 80 と 443 のままにし、そこにはロードバランサーのセキュリティグループだけが届くようにします。ロードバランサーは次のように設定します:

- プロトコル `HTTP`、ポート `80` で、このサーバーをターゲットとし、パス `/status/live` でヘルスチェックを行うターゲットグループ。OneUptime はホスト名にかかわらずこのパスに応答します。
- 証明書を使ってターゲットグループに転送する、ポート 443 の `HTTPS` のリスナーと、HTTPS にリダイレクトする、ポート 80 の `HTTP` のリスナー。
- ロードバランサーの属性で、60 秒の代わりに、OneUptime 自身の ingress が最も遅い応答を待つのと同じ 300 秒のアイドルタイムアウト。

ロードバランサーはホスト名を渡し、`X-Forwarded-Proto` を送り、訪問者のアドレスを `X-Forwarded-For` に追加し、WebSocket 接続を通します。リクエスト本文の大きさは制限しませんが、OneUptime の ingress は 50 MB を超えるものを拒否します。

`config.env` には、OneUptime にプロキシの背後にあることを伝える手順の設定が残ります: `HTTP_PROTOCOL=https`、`PROVISION_SSL=false`、そしてロードバランサーと ingress を数える `TRUSTED_PROXY_HOPS=2` です。その後、`npm run doctor -- --all` は `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` と表示します。
:::

どれも、訪問者が HTTPS で来たことを OneUptime に伝える `X-Forwarded-Proto` を送ります。ほかのプロキシもこれを送る必要があります。送らないと、カスタムドメインにあるステータスページとダッシュボードのサインイン用 Cookie が HTTPS 上に保たれません。

#### プロキシ経由でインスタンスを開く

`https://oneuptime.example.com` を開きます。プロキシの証明書で提供された OneUptime のサインインページが表示されるはずです。
:::

> [!NOTE]
> OpenTelemetry もプロキシを通して OneUptime に届きます: HTTP では `/otlp` で、gRPC では [独自のプロキシを通して](#独自のプロキシを通して) のとおりに届きます。

### プローブ、エージェント、CLI にファイアウォールを通過させる

Cloudflare の WAF や AWS WAF など、OneUptime の手前にある Web アプリケーションファイアウォールは、ブラウザー以外からのリクエストを拒否することがあります。OneUptime のプログラムはすべてのリクエストの `User-Agent` ヘッダーで名乗るので、それらを通すルールを書けます。

| プログラム | `User-Agent` |
| --- | --- |
| [プローブ](/docs/probe/custom-probe) | `OneUptime-Probe/19.0.0` |
| [サーバー](/docs/monitor/server-monitor)、[Docker ホスト](/docs/telemetry/docker-host)、[Kubernetes クラスター](/docs/telemetry/kubernetes-agent) 上のエージェント | `OneUptime-Agent/19.0.0` |
| Kubernetes の AI エージェント | `oneuptime-kubernetes-ai-agent/19.0.0` |
| その他の [インフラストラクチャの AI エージェント](/docs/ai/infrastructure-ai-agents) | `oneuptime-resource-ai-agent/19.0.0` |
| [Runner](/docs/runbooks/agents) | `OneUptime-Runner/19.0.0` |
| [CLI](/docs/cli/index) | `OneUptime-CLI/19.0.0` |
| [SIP Voice Gateway](/docs/self-hosted/air-gapped-sms-and-calls) | `OneUptime-SipVoiceGateway/19.0.0` |
| `npm run doctor`, `oneuptime backup-check-in` | `OneUptime/19.0.0` |

それぞれの名前はスラッシュまでを照合してください。その後ろのバージョンはリリースごとに変わります。これらの名前は誰でも送れるので、ルールで省くのはボットとブラウザーのチェックだけにしてください。各プログラムのキーは OneUptime 自身が確認します。OpenTelemetry Collector と SDK は独自の名前を送り、プローブが [ほかのシステムのために中継するもの](/docs/probe/incoming-request-ingress) は送信元の `User-Agent` のままです。

### 独自のプロキシの背後のカスタムドメイン

独自のドメインにあるステータスページ、ダッシュボード、フォームもプロキシを通して OneUptime に届くため、プロキシはそれらのドメインをそれぞれ HTTPS で提供する必要があります。次の二つの構成なら、誰かがドメインを追加してもプロキシを変更する必要がなく、OneUptime が CNAME レコードを検証したドメインだけを提供します:

| | Caddy が証明書を注文する | HAProxy がドメインを OneUptime に渡す |
| --- | --- | --- |
| **ドメインの証明書を注文するもの** | Caddy (誰かが初めてそのドメインを開いたとき) | OneUptime (ドメインが検証された後に Let's Encrypt から) |
| **HOST の証明書** | Caddy のもの | 独自のプロキシのもの |
| **設定** | 上の手順の設定 | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`、`INGRESS_PROXY_PROTOCOL=true`、`TRUSTED_PROXY_HOPS=1` |

Nginx はどちらもしません: 証明書を注文せず、`HOST` の TLS を終端しながら、ほかの名前をそのまま渡しつつ各訪問者を OneUptime に伝えることもできません。Nginx の背後では、各ドメインの **その他の項目** で証明書をアップロードするか、代わりに Caddy や HAProxy を OneUptime の前に置いてください。

#### Caddy に証明書を注文させる

証明書を持っていない名前について、Caddy は証明書を注文する前に OneUptime に問い合わせます。`GET /status-page-api/custom-domain-allowed?domain=<name>` は、OneUptime が CNAME レコードを検証したステータスページ、ダッシュボード、フォームのドメインには `200` を、それ以外の名前には `404` を返すため、誰も Caddy に自分の名前の証明書を注文させることはできません。上の手順の Caddyfile を次のものに置き換えます:

```text title="Caddyfile"
{
	on_demand_tls {
		ask http://localhost:8080/status-page-api/custom-domain-allowed
	}
}

oneuptime.example.com {
	reverse_proxy localhost:8080
}

https:// {
	tls {
		on_demand
	}
	reverse_proxy localhost:8080
}
```

`sudo systemctl reload caddy` などで Caddy を再読み込みします。`config.env` には `TRUSTED_PROXY_HOPS=2` を含め、上の手順の設定が残ります: Caddy は、訪問者が送った `X-Forwarded-For` を、自分が見たアドレスで置き換えます。

新しく検証されたドメインへの最初のアクセスは、Caddy が証明書を注文する間、数秒待ちます。OneUptime は各応答を一分間保持するため、直前の一分以内に検証されたドメインは、その一分が過ぎるまで `404` を返すことがあります。Caddy は各名前をブラウザーが送ったとおりに渡すため、OneUptime はそのドメインのステータスページ、ダッシュボード、フォームを提供します。

#### HAProxy でドメインを OneUptime に渡す

ここでは HAProxy が自分の証明書で `HOST` の TLS を終端し、ほかのすべての名前はそのまま OneUptime の ingress に渡します。ingress は、前段にプロキシがない場合と同じように、各ドメインの証明書を Let's Encrypt に注文して提供します。そのまま渡す接続には、プロキシが訪問者を追加する `X-Forwarded-For` がないため、HAProxy は代わりに、`HOST` のものを含め ingress に開くすべての接続で、PROXY プロトコルで各訪問者を伝えます。その後 ingress が、OneUptime が数える唯一の `X-Forwarded-For` のエントリを追加するため、`TRUSTED_PROXY_HOPS` は `1` に戻ります。

ingress から見ると、HAProxy の接続は OneUptime の Docker ネットワークのゲートウェイから来ます。そのアドレスを表示します:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

そのアドレスを、`172.18.0.1` の代わりに、上の手順の設定の隣に `config.env` に書きます:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy は、`HOST` の証明書 (後ろにチェーンを続けたもの) と鍵を一つのファイルから読みます: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`。

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :::80 v4v6
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :::443 v4v6
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host abns@oneuptime_host send-proxy-v2

frontend oneuptime_host
    bind abns@oneuptime_host accept-proxy ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    mode http
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime_ingress_http

backend oneuptime_ingress_http
    mode http
    server ingress 127.0.0.1:8080 send-proxy-v2

backend oneuptime_ingress_tls
    mode tcp
    server ingress 127.0.0.1:8443 send-proxy-v2
```

`haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy` でファイルを確認して HAProxy を再読み込みし、`npm start` を実行します。これで ingress は、ポート 8080 と 8443 で PROXY プロトコルで始まる接続だけを受け付けるようになり、`npm start`、`npm run doctor`、同梱のプローブは、代わりに `127.0.0.1:7848` で ingress に届きます ( [PROXY プロトコルを送るロードバランサーの背後で](#proxy-プロトコルを送るロードバランサーの背後で) を参照)。

その後、`npm run doctor -- --all` は `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` と表示します。カスタムドメインは、検証されてから 15 分以内に専用の Let's Encrypt の証明書で提供されます: いつ提供されるかは、そのステータス列に表示されます。

## gRPC で OTLP を送る

ingress は、サーバーのポート 4317 (OpenTelemetry の既定) で TLS なしの gRPC 上の OTLP を受け付けます。このポートは `config.env` の `ONEUPTIME_OTLP_GRPC_PORT` が公開します。エクスポーターを TLS オフで `oneuptime.example.com:4317` に向け、取り込みキーを `x-oneuptime-token` ヘッダーで送ります。OpenTelemetry Collector では:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

TLS がないと、エクスポーターと OneUptime の間のネットワークにいる誰もが取り込みキーとテレメトリを読めるため、ポート 4317 は信頼できるネットワークで使ってください。インターネット越しには、TLS 上の gRPC で送ります: OneUptime が自分のアドレスを HTTPS で提供している場合は、Let's Encrypt の証明書 (`PROVISION_SSL=true`) でも [独自の証明書](#独自の証明書を使う) (`SSL_CERTIFICATE_FILE`) でもポート 443 に送り、そうでなければ独自のプロキシを通して送ります。

### 独自のプロキシを通して

プロキシが TLS を終端するので、エクスポーターは `insecure: true` なしで、TLS で `oneuptime.example.com:443` に送ります。[独自のリバースプロキシを使う](#独自のリバースプロキシを使う) のとおりに設定した Caddy、Traefik、HAProxy、Apache は、gRPC もほかのものと一緒に渡します。Nginx は既定ではトレーラーを渡しません。gRPC は OneUptime がテレメトリを受け取ったかどうかをトレーラーで伝えるため、Nginx の設定では gRPC を TLS なしの HTTP/2 としてポート 4317 に送ります。

そのほかのプロキシは、エクスポーターから HTTP/2 を受け付け、トレーラーを渡すか、`/opentelemetry.proto.collector.` で始まるパスを同じようにポート 4317 に送る必要があります。プロキシが別のマシンにある場合は、`127.0.0.1:4317` ではなくこのサーバーのポート 4317 に送り、そのポートにはプロキシだけが到達できるようにします。

### ポートを閉じる

`config.env` で設定を空にし、`npm start` を実行します:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

HTTP 上の OTLP は `ONEUPTIME_HTTP_PORT` で引き続き動きます。この設定より前の `config.env` にはその行がないため、`npm run update` が行を追加するまでポートは閉じたままです。`NGINX_HTTP2=off` は、このポートの gRPC もオフにします。

`npm run doctor` は、エクスポーターと同じようにキーなしの呼び出しをポートに送り、OneUptime が応答するかどうかを伝えます。

## 訪問者のアドレス

OneUptime は、訪問者が接続してくるアドレスでそれぞれの訪問者を数えます。サインインの制限、そのほかのアドレスごとの制限、ステータスページとダッシュボードの IP 許可リストは、どれもこのアドレスを使います。次の三つの構成では、このアドレスを訪問者自身のものにするための設定が必要です:

| 構成 | 設定 |
| --- | --- |
| IPv6 で OneUptime にアクセスする人がいる (たとえば `AAAA` レコード経由) | `docker-compose.override.yml` で OneUptime のネットワークの IPv6 をオン |
| OneUptime の前に独自のリバースプロキシがある | `TRUSTED_PROXY_HOPS=2` と、`127.0.0.1` で公開した ingress ([独自のリバースプロキシを使う](#独自のリバースプロキシを使う)を参照) |
| 接続を自身で終端するロードバランサーが前にある: DigitalOcean、Hetzner、Linode NodeBalancer、AWS Classic Load Balancer、HAProxy | `INGRESS_PROXY_PROTOCOL=true` とロードバランサーのアドレス ([PROXY プロトコルを送るロードバランサーの背後で](#proxy-プロトコルを送るロードバランサーの背後で) を参照) |

OneUptime のネットワークで IPv6 がオンになっていないと、Docker は IPv6 で来た訪問者をすべて自分の一つのアドレスから OneUptime に渡すため、OneUptime は全員を一人の訪問者として数えます。その結果、一人のサインイン失敗によって他の人が締め出されることがあります。IPv6 をオンにするには Docker Engine 27 以降が必要です (`docker version` で確認できます)。

:::steps
### IPv6 をオンにする

`docker-compose.override.yml` を `docker-compose.yml` の隣に作成するか、すでにあるファイルに次を追加します。`npm start` と `npm run update` はこのファイルを読み込みます:

```yaml title="docker-compose.override.yml"
networks:
  oneuptime:
    enable_ipv6: true
```

### OneUptime を再起動する

```bash
npm stop
npm start
```

OneUptime がいったん止まり、ネットワークの IPv6 がオンになった状態で再び起動します。データはそのまま残ります。自分のコンテナー (リバースプロキシなど) がつながっているネットワークは Docker が削除できないため、先に OneUptime のネットワークから切り離し、あとでつなぎ直してください。`npm start` が `has active endpoints` で止まった場合は、切り離してから `npm stop` と `npm start` をもう一度実行します。

### ネットワークを確認する

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect | grep EnableIPv6
```

`"EnableIPv6": true,` と表示されます。
:::

### PROXY プロトコルを送るロードバランサーの背後で

接続を自身で終端するロードバランサーは、すべての訪問者を自分のアドレスから OneUptime に渡すため、OneUptime は全員を一人の訪問者として数えます。そのようなロードバランサーのほとんどは PROXY プロトコルを送れます。これは各接続の始めに訪問者を名乗らせるもので、DigitalOcean と Hetzner のロードバランサーの設定では **Proxy Protocol** というスイッチ、Linode NodeBalancer では各ポートの設定の **Proxy Protocol** です。

ロードバランサーと `config.env` で同時にオンにします。オンの間、ingress は `ONEUPTIME_HTTP_PORT`、`STATUS_PAGE_HTTPS_PORT`、`ONEUPTIME_OTLP_GRPC_PORT` が公開するポートで、PROXY プロトコルで始まる接続だけを受け付け、それ以外は破棄します:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` は、ロードバランサーがこのサーバーに接続してくるアドレスをカンマ区切りで並べたもので、そのプライベートネットワークの範囲か、ロードバランサー自身のアドレスです。OneUptime は、それらからの接続でだけ PROXY プロトコルから訪問者のアドレスを読み取り、ほかからの接続は自分のアドレスのままです。その後 `npm start` を実行します。スイッチがオンでアドレスがない場合は止まります。

クラウドプロバイダーのファイアウォールで、ロードバランサー以外がこれらのポートに到達できないようにしてください: 信頼するアドレスからそれらに到達できる人は、どんなアドレスでも自分のものとして名乗れます。

このサーバー自身のリクエスト (同梱のプローブ、`npm start` の最後のチェック、`npm run doctor` からのもの) は `127.0.0.1:7848` に送られ、PROXY プロトコルがオンの間も、ingress はそこで PROXY プロトコルなしでそれらを受け付けます。`npm start` はプローブをそこに向け、そのことを伝えます。`TRUSTED_PROXY_HOPS` はそのままにしてください: PROXY プロトコルを送るロードバランサーは `X-Forwarded-For` を加えません。

[スタンドアロン・クイックスタート](#スタンドアロンクイックスタートクローン不要nodejs-不要) は、その `.env` で両方の設定を受け付けます。そのプローブはクイックスタート自身のネットワーク上で名前で ingress に到達するため、同じ `.env` に `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` を設定して、そこでも PROXY プロトコルなしでリクエストを受け付けるポートに向けてください: そうしないと、プローブは切断済みと表示され、どのモニターも実行しません。

オフにするには、`config.env` の `INGRESS_PROXY_PROTOCOL` を空にし、ロードバランサーでオフにして、`npm start` を実行します。

複数の人が一つのプライベートネットワークアドレスからサインインしている場合は、Admin Dashboard の **OneUptime のヘルス** ページがそのことを、それを変える設定とともに示します。

## 送信プロキシの背後で

このサーバーがプロキシを通してしかインターネットに到達できない場合、OneUptime の三つの部分がプロキシを必要とします。それぞれが独自の場所からプロキシを読み取ります:

| インターネットに到達するもの | プロキシを設定する場所 |
| --- | --- |
| OneUptime のアプリとグローバル Runner、そして scale オーバーレイのワーカー、クリティカルワーカー、テレメトリライター: メールと SMS のプロバイダー、Slack、Microsoft Teams、Webhook、LLM プロバイダー、Let's Encrypt | `config.env` の `HTTPS_PROXY`、`HTTP_PROXY`、`NO_PROXY` |
| 監視するサイトに向けたプローブ | `config.env` の `GLOBAL_PROBE_1_HTTPS_PROXY_URL`、`GLOBAL_PROBE_1_HTTP_PROXY_URL`、`GLOBAL_PROBE_1_NO_PROXY` |
| OneUptime のイメージを取得する Docker | Docker デーモン自身のプロキシ |

何かを取得する前に、`npm start` は、プロキシが設定されているのに Docker デーモンにはないとき、そしてシェルに `config.env` が指定していないプロキシがあるときに警告します。

:::steps
### config.env でプロキシを設定する

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

ユーザー名とパスワードは、パーセントエンコードして URL に入れます: パスワード `p@ss` なら `http://user:p%40ss@proxy.corp.example:3128` です。プロキシは、コンテナーから到達できるアドレスで指定してください。コンテナーの中では、`127.0.0.1` と `localhost` はこのサーバーではなくコンテナー自身です。

OneUptime 自身のサービスには常に直接接続します。`NO_PROXY` には、直接接続するほかのホストをカンマ区切りで指定します: 名前、`.corp.example` のようなサフィックス、`10.0.0.0/8` のような範囲です。これらの行より前の `config.env` にはそれらがありません: `npm run update` が追加します。

### Docker デーモンにプロキシを渡す

Linux では、Docker のサービスのドロップインを開きます:

```bash
sudo systemctl edit docker
```

次の行を追加して保存します:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Docker を再起動します。再起動の間、OneUptime のコンテナーは止まります:

```bash
sudo systemctl restart docker
```

これで `docker info` はプロキシを `HTTP Proxy` と `HTTPS Proxy` として表示します。Docker Desktop では、代わりに Docker Desktop 自身の設定の Resources、Proxies で設定します。

### プロキシで OneUptime を起動する

```bash
npm start
```

コンテナーはプロキシとともに作り直されます。`docker compose restart` は `config.env` を読み直しません。
:::

サーバーが何を使っているかは、Admin Dashboard でサポートバンドルを開くとわかります。その `outboundProxy` は、プロキシをホストとポートで示し (ユーザー名やパスワードは決して示しません)、`NO_PROXY` の内容にかかわらず直接接続するホストを一覧にします。どの接続がプロキシを使うかは、[プライベートネットワークへのアクセス](/docs/self-hosted/private-network-access#送信プロキシの背後で) を参照してください。

## 独自の認証局を信頼する

OneUptime は公開の認証局を信頼します。独自の認証局が署名した証明書を持つサーバーは、OneUptime がその認証局も信頼するまで拒否されます: SMTP リレー、SSO プロバイダー、Webhook、監視するサイト、TLS を検査するプロキシなどです。一つの設定で、OneUptime のすべての部分がその認証局を信頼します。

:::steps
### 証明書をサーバーに置く

認証局の証明書を OneUptime フォルダーの `certs` フォルダーにコピーし、サーバーのすべてのユーザーが読めるようにします:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

ファイルは PEM 形式で、`-----BEGIN CERTIFICATE-----` で始まります。複数の認証局を信頼するには、それらの証明書をファイルに続けて入れます。DER 形式の証明書は `openssl x509 -inform der -in ca.crt -out ca.pem` で変換できます。Git は `certs` フォルダーのファイルに手を付けません。

### config.env でファイルを指定する

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

`/` で始まらないパスは、OneUptime フォルダーから読み取られます。この設定より前の `config.env` にはその行がありません: `npm run update` が追加します。

### 独自の認証局で OneUptime を起動する

```bash
npm start
```

`npm start` は最初にファイルを確認します。ファイルがないか、証明書が含まれていない場合は止まり、OneUptime が信頼する認証局の数を伝えます。
:::

Docker Compose は、このファイルを読み取り専用で、アプリ、ingress、プローブ、グローバル Runner、そして scale オーバーレイのワーカー、クリティカルワーカー、テレメトリライターにマウントします。それぞれが、公開の認証局に加えてこのファイルを信頼します: メール、シングルサインオン、Webhook、LLM プロバイダー、Let's Encrypt または [独自の ACME サーバー](#別の-acme-サーバーからまたは-dns-で証明書を注文する)、そしてすべてのモニターです。起動時に、プローブはこのファイルを合成モニターのブラウザーにも渡します。 [スタンドアロン・クイックスタート](#スタンドアロンクイックスタートクローン不要nodejs-不要) も同じように、アプリ、ingress、プローブ、グローバル Runner、doctor にこのファイルをマウントします: `compose.quickstart.yml` のあるフォルダーからのパスで、その `.env` に `TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem` のように指定してから、`docker compose -f compose.quickstart.yml up -d` を実行してください。ファイルをチェックする `npm start` はありません: ファイルがなければ、どのコンテナーも置き換える前に起動が止まります。

各コンテナーは起動時にファイルを読み取ります。ファイルの内容を変えた後は、OneUptime を再起動します:

```bash
npm stop
npm start
```

`config.env` の `NODE_EXTRA_CA_CERTS` と `NODE_TLS_REJECT_UNAUTHORIZED` はどのコンテナーにも届かないため、何も変えません: `npm run doctor` はそれらを見つけるとそう伝えます。そのようなサーバーに到達するために証明書の確認をオフにしないでください。ネットワーク上の誰もが、OneUptime の送る内容を読み取り、書き換えられるようになります。

`TWILIO_CA_BUNDLE` を設定すると、OneUptime から Twilio へのリクエストが信頼する認証局は、そこに指定したものだけになります: 公開の認証局も、独自の認証局も信頼しません。空のままにすると、それらのリクエストは両方を信頼します。

Admin Dashboard の **OneUptime のヘルス** は、独自の認証局のどれかの有効期限が切れる 30 日前に警告し、期限が切れたときやファイルを読み取れないときにも伝えます。サポートバンドルは、それらを `trustedCaCertificates` に一覧表示します: それぞれの名前、発行者、有効期限、フィンガープリントで、ファイルそのものは含みません。

## 本番環境のチェックリスト

Docker Compose は 一台のサーバーで各サービスを一つずつ実行するため、小規模なチームやホームラボに向いています。本番で使う前に、このリストを確認してください。

| 項目 | やること |
| --- | --- |
| **シークレット** | `config.env` に `please-change-this-to-random-value` のプレースホルダーが残っていない。[ランダムなシークレットを生成する](#ランダムなシークレットを生成する) を参照してください。プレースホルダーの `DATABASE_PASSWORD` のまま起動したインストールは [データベースのパスワードを変更する](#データベースのパスワードを変更する) を参照してください。`config.env` を読めるのは自分だけ: サーバーのほかのユーザーが読める場合は `npm run doctor` が伝え、`npm run doctor -- --fix` がそれを変えます。[シークレットをシークレットストアに保管する](/docs/self-hosted/hardening#シークレットをシークレットストアに保管する) を参照してください。 |
| **HTTPS** | OneUptime に HTTPS でアクセスでき、`HTTP_PROTOCOL=https` が設定されている。 [HTTPS を設定する](#https-を設定する) を参照してください。 |
| **サインアップ** | チームのアカウントがそろったら、Admin Dashboard の **設定 > 認証** で **サインアップを許可** をオフにする。 |
| **サインインリンク** | サインインページでは、サインイン用のリンクをメールで受け取れます。これにはメールサーバーが必要です。不要な場合は、Admin Dashboard の **設定 > 認証** で **メールで送信したリンクでのサインインを許可** をオフにする。 [メールで届いたリンクでサインインする](/docs/introduction/your-account#メールで届いたリンクでサインインする) を参照してください。 |
| **ファイアウォール** | インターネットに開いているのはポート 80 と 443 (と SSH) だけ。OneUptime は PostgreSQL のポート 5400 を `127.0.0.1` だけで公開します。自分で公開するほかのポートは、クラウドプロバイダーのファイアウォールで閉じてください。`ufw` のルールは Docker が公開するポートには適用されません。 |
| **起動時の開始** | Docker が起動のたびに開始するため、OneUptime は再起動の後に戻ってくる。systemd のあるサーバーでは、`systemctl is-enabled docker` が `enabled` を出力します。そうでない場合は `sudo systemctl enable docker` を実行します。インストーラーはこれをオンにし、`npm start` と `npm run doctor` はオフのときに伝えます。 |
| **訪問者のアドレス** | Admin Dashboard の **OneUptime のヘルス** ページが、複数の人が 一つのアドレスからサインインしていると知らせていない。[訪問者のアドレス](#訪問者のアドレス)を参照。 |
| **バックアップ** | PostgreSQL を毎日バックアップし、コピーをサーバーの外に置く。[バックアップと復元](#バックアップと復元) を参照してください。復元をリハーサルしてある: [災害復旧](/docs/installation/disaster-recovery#復元のリハーサル) を参照してください。 |
| **メール** | OneUptime が招待と通知を送れるよう、Admin Dashboard の **設定 > 通知 > メール** でメールサーバーを設定する。 [SMTP](/docs/emails/smtp) を参照してください。 |
| **ディスク** | 空き容量を監視する。ClickHouse は保持するテレメトリに応じて大きくなります ([サイジングとキャパシティプランニング](/docs/installation/sizing) を参照)。各コンテナーのログは 50 MB (ローテーション 3 ファイル) が上限です。Docker のデータルートは、増える余裕のあるディスク上にある: [OneUptime のデータを専用のディスクに置く](#oneuptime-のデータを専用のディスクに置く) を参照してください。 |
| **アップデート** | OneUptime を少なくとも週に一回アップデートする。リリースは頻繁に出ます。 [OneUptime をアップデートする](#oneuptime-をアップデートする) を参照してください。 |
| **外部からの監視** | OneUptime が止まったときに、OneUptime の外の誰かが気付く。[OneUptime を外から見守る](#oneuptime-を外から見守る) を参照してください。 |
| **自身のメトリクス** | OneUptime が自身のメトリクス、トレース、ログを、それらでアラートする外部の何かに送る。[OneUptime の監視](/docs/self-hosted/monitor-oneuptime) を参照してください。 |
| **高可用性** | 必要なら、Kubernetes の [Helm チャート](https://artifacthub.io/packages/helm/oneuptime/oneuptime) に移行する。[OneUptime の移行](/docs/installation/move) を参照してください。 |

### データベースのパスワードを変更する

PostgreSQL は作成されたときのパスワードを保ち続けるため、`config.env` の `DATABASE_PASSWORD` だけを変えると、OneUptime は自分のデータベースに接続できなくなります。プレースホルダーのまま起動したインストールに専用のパスワードを設定するには、PostgreSQL と `config.env` の両方で同時に変更してから、OneUptime をもう一度起動します:

```bash
NEW_PASSWORD=$(openssl rand -hex 32) &&
  echo "ALTER USER CURRENT_USER PASSWORD '$NEW_PASSWORD';" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -v ON_ERROR_STOP=1 -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"' &&
  sed -i "s/^DATABASE_PASSWORD=.*/DATABASE_PASSWORD=$NEW_PASSWORD/" config.env
npm start
```

`DATABASE_BACKUP_PASSWORD` と `DATABASE_RESTORE_PASSWORD` を設定している場合は、それらにも新しい値を設定してください。

## バックアップと復元

PostgreSQL には、設定したものすべてが入っています: モニター、インシデント、ステータスページ、ユーザーです。`npm run backup` はそれを `Backups` フォルダーのファイルにダンプし、`npm start` は毎晩それを実行するようスケジュールします。Enterprise Edition では、Admin Dashboard から、所有するストレージにスケジュールで PostgreSQL と ClickHouse をバックアップすることもできます: [バックアップ](/docs/installation/backups) を参照してください。[災害復旧](/docs/installation/disaster-recovery) には、各バックアップ方法でどれだけ失われうるかと、復元のリハーサルの方法が書かれています。

:::steps
### バックアップスクリプトにデータベースのパスワードを渡す

`config.env` の `DATABASE_BACKUP_PASSWORD` を空のままにすると、自動的に `DATABASE_PASSWORD` が使われます（外部 PostgreSQL の場合は専用パスワードを設定してください）。

### バックアップを実行する

```bash
npm run backup
```

`sudo` なしで Docker を直接実行し、開始した時刻 (UTC) と、それを作成した OneUptime のバージョンにちなんだ名前の `Backups/db-<date>T<time>Z-v<version>.backup` を書き込みます。バックアップに成功すると、`BACKUP_KEEP_DAYS` 日 (既定は 14、0 ならすべて残します) より前に作成したものを削除します。また、フォルダーの空きが直前のバックアップのサイズにその五分の一を足した量より少ない場合は、データベースがあるディスクをいっぱいにする代わりに、開始を拒否します。`config.env` (特に `ENCRYPTION_SECRET`、または `ENCRYPTION_SECRET_FILE` が指すファイル) は別にバックアップしてください。`config.env` を所有するユーザーか root として実行してください: ほかの誰も、非公開の `config.env` を読めません。

実行のたびに結果が OneUptime に伝わるため、Admin Dashboard の サーバーの設定 には前回のバックアップがいつ終わったかが表示され、バックアップが失敗したときや前回のものが 一週間以上前のときはそう表示されます。ダンプに失敗した実行はその旨を表示してエラーで終了するので、cron ジョブでも分かります。

バックアップが失敗したとき、または一週間バックアップが作られていないときは、OneUptime のヘルスで直すべきものになり、マスター管理者は [停止の通知](/docs/emails/email-providers#メールやプローブが止まったときに知らせを受ける) で知らされ、バックアップが再び動いたときにもう一度知らされます。

### 毎晩のバックアップを確認する

`npm start` は、このサーバーの時刻で毎日 03:00 に `npm run backup` を実行するようスケジュールします: root として実行する場合は systemd タイマー `oneuptime-backup.timer` で、そうでなければ `/etc/cron.d/oneuptime-backup` で、それもできなければ自分の crontab でです。スケジュールされた各実行は、行ったことを `Backups/backup.log` に書き込み、ダンプとは別にディスクに 2 GB の空きを残します (20 GB より小さいディスクでは十分の一): 空きがそれより少ないとダンプを作らず、サーバーの設定はディスク容量不足でバックアップが失敗したと示します。systemd タイマーの場合は、次のコマンドで次回の実行日時がわかります:

```bash
systemctl list-timers oneuptime-backup.timer
```

crontab の場合は、`crontab -l` で表示されます。別の時刻にバックアップするには、`config.env` で `BACKUP_AT` を設定し (たとえば `BACKUP_AT=01:30`)、`npm start` を実行します。スケジュールをオフにするには、`BACKUP_SCHEDULE=off` を設定して `npm start` を実行します。`npm run doctor` はスケジュールがないか古いときに伝え、`npm run doctor -- --fix` はそれを元に戻します。Enterprise Edition のスケジュールされたバックアップがオンの間や、自分の cron ジョブが `npm run backup` を実行している間は、`npm start` は何もスケジュールしません。`backup.sh` と `restore.sh` は自身のフォルダーから実行されるため、`bash /opt/oneuptime/backup.sh` はどのフォルダーからでも動きます。

### バックアップが復元できることを確認する

書き込まれたバックアップは、まだ復元できるバックアップではありません。確認するには、次を実行します:

```bash
npm run backup -- --verify
```

バックアップの後、Docker 内の一時的な PostgreSQL に `pg_restore --exit-on-error` でダンプを復元し、そのプロジェクトを数え、一時的な PostgreSQL を削除します。OneUptime が使うものは何も変わりません。ダンプが復元できない場合、実行は理由を示してエラーで終わり、ダンプは残されます。`config.env` で `BACKUP_VERIFY=weekly` を設定すると、毎晩のバックアップは週に一度、そして確認に合格しなかった後は毎晩、そのダンプを確認します。

確認には、データベースの二つ目のコピーのために、Docker がデータを保持する場所に空きディスク容量が必要です。足りない場合や、Docker が一時的な PostgreSQL を起動できない場合、確認は実行されません: 実行は理由を示してエラーで終わり、バックアップは残されます。各確認はその結果を OneUptime に伝えるため、サーバーの設定には、バックアップが最後に復元できた日時と、復元にかかった時間が表示されます。`BACKUP_VERIFY=weekly` で 30 日間に合格した確認がない場合、サーバーの設定は、バックアップが復元できると証明されていないと示します。

### バックアップをサーバーの外にコピーする

データベースと同じディスクにあるバックアップは、そのディスクが失われると一緒に失われます。

`config.env` で `BACKUP_OFFSITE_DESTINATION` を設定すると、`npm run backup` は作成した各バックアップをそこにコピーし、コピーがバックアップと同じサイズであることを確認し、そこにある `BACKUP_KEEP_DAYS` 日より前に作成したコピーを削除します (作成したばかりのものは削除しません)。コピーには `rclone/rclone` の Docker イメージで rclone を使うため、インストールするものはありません。出荷時のように空のままにすると、バックアップはこのサーバーにだけ残ります。`BACKUP_OFFSITE_DESTINATION` は次のいずれかです:

- `s3://my-bucket/oneuptime`: Amazon S3 バケット内のフォルダー。バケットのリージョンを `BACKUP_OFFSITE_REGION` に (空なら `us-east-1`)、アクセスキーを `BACKUP_OFFSITE_ACCESS_KEY_ID` と `BACKUP_OFFSITE_SECRET_ACCESS_KEY` に入れます。インスタンスロールがバケットを使えるサーバーでは、どちらも不要です。
- S3 互換のストレージ (MinIO、Cloudflare R2、Backblaze B2、Wasabi など) での同じもの。アドレスを `BACKUP_OFFSITE_ENDPOINT` に入れます。たとえば `https://<account-id>.r2.cloudflarestorage.com` です。
- `sftp://backup@nas.example.com/oneuptime`: SSH で到達するサーバー上のフォルダー。パスはそのサーバーのルートからなので、`sftp://backup@nas.example.com/~/oneuptime` は `backup` のホームフォルダー内のフォルダーで、`nas.example.com:2222` はポート 2222 に接続します。`BACKUP_OFFSITE_SSH_KEY` が指す秘密鍵、なければ `~/.ssh/id_ed25519`、`id_ecdsa`、`id_rsa` でサインインし、鍵が `~/.ssh/known_hosts` にあるサーバーにだけ接続します: 一度 `ssh` で接続して、そこに追加してください。これらはバックアップを実行するユーザーのファイルです。毎晩のバックアップは、`npm start` を実行したユーザーとして動きます。
- `/mnt/nas/oneuptime`: このサーバー上のフォルダー。たとえばそこにマウントしたネットワーク共有です。

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

キーまたは SSH アカウントには、そこでファイルを書き込み、読み取り、一覧表示し、削除する権限が必要です。`npm run doctor` はテストファイルでそれぞれを行い、失敗したものを示すため、間違いは夜のバックアップの前にわかります。キーとパスフレーズは決して表示されず、`Backups/backup.log` にも書き込まれません。下で説明する、`--with-clickhouse` が書き出す ClickHouse のエクスポートは、ダンプと一緒にコピーされます: 各ファイルがコピー先でここと同じサイズであることが確認され、コピー先ではダンプと一緒に削除されます。`File(...)` への ClickHouse のネイティブバックアップはコピーされません: このサーバー上の `oneuptime_clickhouse` ボリュームに残ります。それもサーバーの外に置くには、`S3(...)` に書き込むか、`--with-clickhouse` を使ってください。

コピーに失敗すると、バックアップは `Backups` フォルダーに残り、実行は理由を示してエラーで終わり、サーバーの設定はバックアップを失敗として示します: 最後のバックアップがサーバーの外にコピーされなかったと示します。そうでなければ、サーバーの設定は、最後のバックアップがサーバーの外にコピーされたか、このサーバーにだけあるかを示します。ClickHouse のエクスポートが完全にコピーされなかった場合もコピーの失敗であり、コピーされた分はコピー先で削除されます。ClickHouse の部分が `File(...)` へのネイティブバックアップの場合、サーバーの設定は、バックアップが ClickHouse の部分を除いてサーバーの外にコピーされたと示します。

復元に必要な `ENCRYPTION_SECRET` を含む `config.env` もコピーするには、`BACKUP_OFFSITE_INCLUDE_CONFIG=true` と、`BACKUP_OFFSITE_PASSPHRASE` に長いパスフレーズを設定します。各バックアップの隣に、`config.env` がそのパスフレーズで暗号化されて `config-<date>T<time>Z-v<version>.env.enc` としてコピーされます。読むには、パスフレーズを尋ねる OpenSSL 1.1.1 以降で次を実行します:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

パスフレーズは、パスワードマネージャーなど、このサーバー以外の場所に保管してください: それがないと、`config.env` のコピーは読めません。
:::

PostgreSQL に到達できるのはサーバー自身だけで、`127.0.0.1` のポート 5400 で応答します。別のマシンからバックアップするには、そのマシンから SSH トンネルを開き、そのマシン自身のポート 5400 に接続します:

```bash
ssh -N -L 5400:127.0.0.1:5400 you@oneuptime.example.com
```

:::details PostgreSQL をプライベートネットワークのアドレスで公開する
プライベートネットワーク上のツールがトンネルなしで PostgreSQL に到達する必要がある場合は、そのネットワークでのサーバーのアドレスでも、別のポートで公開します。`docker-compose.yml` の隣に `docker-compose.override.yml` を作成します。`npm start` と `npm run update` はこのファイルを読み込みます:

```yaml title="docker-compose.override.yml"
services:
  postgres:
    ports:
      - "10.0.0.5:5401:5432"
```

`10.0.0.5` の代わりにサーバー自身のプライベートアドレスを指定し、パブリックなアドレスは決して使わないでください。また、先に PostgreSQL に専用のパスワードを設定してください ([データベースのパスワードを変更する](#データベースのパスワードを変更する) を参照)。そのあと `npm start` を実行すると、PostgreSQL はそのアドレスのポート 5401 でも応答します。
:::

ClickHouse はテレメトリを Docker ボリューム `oneuptime_clickhouse` に保存しています。PostgreSQL とあわせて ClickHouse もバックアップするには次のようにします:

- **小規模インスタンス**: `--with-clickhouse` を渡して（`npm run backup -- --with-clickhouse`、または `config.env` に `BACKUP_CLICKHOUSE=true` を設定）、各 ClickHouse テーブルを `Backups/clickhouse-<date>T<time>Z-v<version>/` へエクスポートします。
- **大規模テレメトリ（ネイティブ `BACKUP DATABASE`）**: `config.env` の `CLICKHOUSE_BACKUP_DESTINATION` に ClickHouse がバックアップを書き込む場所を設定し、`npm run backup -- --clickhouse-native-backup` を実行します（または `CLICKHOUSE_NATIVE_BACKUP=true` を設定します）。`File('clickhouse-{BACKUP}/')` は何も準備せずにバックアップを `oneuptime_clickhouse` ボリュームに保存し、`S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')` はサーバーの外に保存します。ClickHouse は行をスクリプトに通さず、圧縮して書き込みます。

`--with-clickhouse` は、行を持つ各テーブルを一度だけ保存し、その上に作られたテーブルやビューは保存しません。それらは OneUptime が自分で作り直します。行は圧縮せずに書き込まれ、フォルダーに十分な空きがない場合は実行が拒否されます。どちらの方法でも、セキュリティイベントのアドレスとユーザーの保管庫は保存されません。これらは、アドレスやユーザーが誰だったかを 30 日間だけ保持します。

ネイティブバックアップの保存先では `{BACKUP}` がダンプの名前に置き換わるため、バックアップごとに専用の場所ができます。ClickHouse はどのバックアップも上書きしないので、`{DAY}` を含む保存先はひと月後、その日のバックアップがすでにあるときに失敗します。`File(...)` バックアップには ClickHouse のディスクの空きが必要で、足りない場合は実行が拒否されます。このバックアップはダンプと一緒に削除されます。S3 にあるバックアップは、バケット自身のライフサイクルルールが削除するまで残ります。キーがコマンドラインやバックアップの出力に現れることはありません。

ある実行の ClickHouse の部分が失敗すると、実行はエラーで終わり、サーバーの設定はバックアップを失敗として示します: PostgreSQL はバックアップされたが、ClickHouse のバックアップは失敗したと示します。

PostgreSQL とあわせて ClickHouse を復元するには、`npm run restore -- --with-clickhouse` を実行します。エクスポートを新しい ClickHouse データベースに復元し、その後で初めて OneUptime のデータベースと置き換えます。元のデータベースはマテリアライズドビューを除いて `oneuptime_old_<time>` として残ります。いずれかの手順が失敗した場合、ClickHouse のデータベースは元のままです。復元したデータに問題がなければ、復元の最後に表示されるコマンドで古いデータベースを削除してください。

代わりにネイティブバックアップを復元するには、`npm run restore -- --clickhouse-native-restore` を実行します。同じ方法で復元されます。バックアップは保存先をキーなしでダンプの隣の `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt` に書き込むため、S3 にあるバックアップは `CLICKHOUSE_BACKUP_DESTINATION` のキーで復元されます。バックアップにエクスポートがない場合は、`--with-clickhouse` でも復元されます。別の場所から復元するには、その場所を指定します: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`。

PostgreSQL を復元するには、PostgreSQL を動かしたまま、`config.env` で `DATABASE_RESTORE_*` を設定します (`DATABASE_RESTORE_PASSWORD` を空にすると `DATABASE_PASSWORD` を使います)。次に `npm run restore` (または `bash restore.sh`) を実行します: `Backups` フォルダーの最も新しいバックアップを復元し、確認を求める前に、そのバックアップの作成日時、経過時間、サイズ、作成したバージョンを示し、最も新しい五つを一覧表示します。別のバックアップを復元するには、`npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup` のように名前を指定するか、`DATABASE_RESTORE_FILENAME` にその名前を設定します。古いリリースが `db-<day of the month>.backup` と名付けたバックアップも、同じように復元できます。確認を求める前に、`ENCRYPTION_SECRET` がバックアップの暗号化に使われたキーであることも確認し、そうでない場合は止まります: `ENCRYPTION_SECRET` を、バックアップを作成したインストールでの値に設定してから、もう一度実行してください。`ENCRYPTION_SECRET` のローテーション中に作成されたバックアップには、それを作成したインストールにあったとおりに、そのローテーションの両方のキーが必要です: 新しいキーを `ENCRYPTION_SECRET` として、置き換えられたキーを `ENCRYPTION_SECRET_PREVIOUS` として設定します。

復元は OneUptime 自体を止め、最後にもう一度起動するため、動かしたままにしておいてください。何かを変更する前に、現在のデータベースを `Backups/before-restore-<date>T<time>Z-v<version>.backup` に保存します (`npm run restore -- --no-safety-backup` でこれを省略できます)。バックアップを新しいデータベースに復元し、それをインストールされている OneUptime のバージョンまで更新してから、初めて OneUptime のデータベースと置き換えます。元のデータベースは `oneuptimedb_old_<time>` として残ります。いずれかの手順が失敗すると、どの手順かを示し、OneUptime のデータベースは元のままです。復元したデータに問題がなければ、復元の最後に表示されるコマンドで古いデータベースを削除してください。

バックアップは、それを作成した OneUptime のバージョンか、それより新しいバージョンに復元できます。古いバージョンが作成したバックアップでそのバージョンに戻すには、`ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback` を実行します。[Docker Compose で戻す](/docs/installation/upgrading#docker-compose-で戻す) で説明しているとおり、そのバージョンをチェックアウトし、起動する前にバックアップをデータベースと置き換えます。`npm run rollback` が戻れるのは 14.0.94 までです。それより古いバージョンでは、その節のとおりにタグをチェックアウトして `APP_TAG` をそれに設定してから、そのバージョンが作成したバックアップを復元します。独自の PostgreSQL (`DATABASE_RESTORE_HOST`) では、そのユーザーにデータベースを作成する権限 (`ALTER USER <user> CREATEDB;`) が必要で、OneUptime のデータベースを所有しているか、スーパーユーザーである必要があります。

> [!CAUTION]
> `restore.sh` はデータベース全体をバックアップで置き換えます: バックアップの作成以降に変わったものは、OneUptime から失われます。開始する前に確認を求めるので、表示されるバックアップとデータベース名を確認してください。

## 必要なものだけを実行する

多くのサーバーは、Web サイトの監視やステータスページの公開など、一つの仕事のために OneUptime を実行しています。マスター管理者は、誰も使わない製品を、サーバー上のすべてのプロジェクトに対して一度にオフにできます。場所は Admin Dashboard の **設定 > 製品** です。

- **プリセット** は、ワンクリックですべてのスイッチを設定します。 **監視とステータスページ** はモニター、インシデント、オンコール、ステータスページ、定期メンテナンスを残し、 **インシデント対応** はアラート、SLO、ワークフロー、Runbook を加え、 **すべて** はすべての製品を残します。 **製品を個別に選ぶ** では製品を一つずつ切り替えます。ユーザー、チーム、プロジェクト設定は常にオンです。
- オフになった製品は、各プロジェクトの **製品** メニュー、ホーム、検索から消え、 **プロジェクト設定 > 製品** ではオフとして表示されます。その製品のページへのリンクを開くと、この製品がこのサーバーでオフになっていることと、誰がオンにできるかが表示されます。
- API、ワークフロー、Slack・Microsoft Teams・Mattermost・Matrix のアプリはその製品のレコードの作成、変更、削除を拒否し、AI に質問はその製品を対象から外します。オンのままの製品がほかの製品のレコードを表示するため、読み取りは引き続き機能します。たとえば、インシデントにはそのモニターの名前が表示されます。
- OneUptime AI はその製品に対して作業を始めません。調査、ポストモーテムの下書き、修正、コード修正、インサイトのいずれも行いません。Runbook がオフの間も、Runbook は自身のスケジュール、Webhook、ルールでは実行されますが、それ以外は何も Runbook を開始しません。人、自動修復、OneUptime AI、セキュリティプレイブック、ワークフローのいずれもです。
- 何も削除されず、すでに動いているものは動き続けます。モニターはチェックを続け、公開済みのステータスページは公開されたままで、取り込みも停止しない限りテレメトリは届き続けます。もう一度オンにした製品は、元の状態のまま戻ります。

製品をコードとして設定するには、`config.env` の `SERVER_PRODUCTS` (Helm では `products.onThisServer`) を、`everything`、`monitoring-and-status-pages`、`incident-response`、またはオンのままにする製品のキー (例: `monitors,incidents,on-call,status-pages`) に設定します。これは初期値です。管理者が **設定 > 製品** を保存すると、保存した内容が適用されます。

### 監視とステータスページのプロファイル

Web サイトと API の監視とステータスページの公開だけを行うサーバーでは、`config.env` で次の値を設定してから `npm start` を実行します:

```bash
SERVER_PRODUCTS=monitoring-and-status-pages
DISABLE_TELEMETRY_INGESTION=true
GLOBAL_RUNNER_REPLICAS=0
MQTT_INGEST_ENABLED=false
```

| 設定 | 役割 |
| --- | --- |
| `SERVER_PRODUCTS=monitoring-and-status-pages` | すべてのプロジェクトで、モニター、インシデント、オンコール、ステータスページ、定期メンテナンスを使えます。 |
| `DISABLE_TELEMETRY_INGESTION=true` | OneUptime は、送られてきたログ、メトリクス、トレース、プロファイルを一切保存しません。プローブが転送する SNMP トラップもログとしては保存されませんが、それを待ち受けるモニターを通じて引き続きインシデントとアラートを発生させます。ログ、メトリクス、トレース、パフォーマンスプロファイル、例外はオフとして表示されます。 |
| `GLOBAL_RUNNER_REPLICAS=0` | `global-runner` サービスは起動しません。これを使うのは Runbook と OneUptime AI のコード修正だけです。 |
| `MQTT_INGEST_ENABLED=false` | IoT デバイスの送信先である MQTT リスナーがオフになります。 |

それでも 六つのサービスは動き続けます: `ingress`、`app`、`probe-1`、`browser-runner`、`postgres`、`clickhouse`。ClickHouse は残ります。モニターが結果とログをそこに保存するためです。Kubernetes では、Helm の values で `products.onThisServer: monitoring-and-status-pages`、`telemetry.disableIngestion: true`、`globalRunner.enabled: false` を設定します。

**必要なもの。** リリース 18.3.0 を Docker Compose で動かし、4 コアのサーバーと同じように、各サービスを同じ 4 つの CPU コアに制限して計測しました。メモリは `docker stats` が報告する値で、30 秒間隔の 五回の計測の平均です:

| サービス | 待機時 | モニター 100 件 |
| --- | --- | --- |
| `ingress` | 397 MiB | 389 MiB |
| `app` | 623 MiB | 659 MiB |
| `probe-1` | 196 MiB | 173 MiB |
| `postgres` | 186 MiB | 198 MiB |
| `clickhouse` | 550 MiB | 574 MiB |
| `valkey` | 12 MiB | 13 MiB |
| 合計 | 1,964 MiB | 2,006 MiB |

待機時は、OneUptime の準備ができてから 10 分後、モニターなしの状態です。モニター 100 件は、毎分チェックする Website モニター 100 件と、それらを表示する公開ステータスページを追加してから 30 分後です。OneUptime の起動中は、一、二分ほどサービスがより多く使い、合計で最大 3,639 MiB になりました。待機時には、どのサービスも CPU コアの 十分の一 を超えて使いませんでした。

その 30 分後、PostgreSQL のデータは 189 MiB、ClickHouse のデータは 322 MiB で、そのほとんどが ClickHouse 自身のログでした。モニターのチェック結果は 2 MiB 未満でした。

したがって、このプロファイルは CPU 4 コアとメモリ 6 GB のサーバーで動き、システム、Docker、アップデートのための余裕も残ります。`ingress` の nginx はコアごとに 一つの worker を起動するため、コア数の多いサーバーではより多く使います。32 コアでは約 655 MiB でした。

一つのプローブは、既定の設定では一度に最大 50 件のモニターをチェックします。worker 5 つ (`GLOBAL_PROBE_1_MONITORING_WORKERS`) がそれぞれ 10 件ずつ (`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`) です。空きができるとすぐに次を求めるので、一分あたり 50 件に限られません。毎分チェックするウェブサイト、API、ポートのモニター 252 件で計測したところ、そのすべてを毎分チェックしました。上の計測ではこの既定の設定のままで、プローブは 100 件のモニターのそれぞれを毎分チェックしました。遅れているプローブは、管理者ダッシュボードの OneUptime のヘルスに表示されます。`config.env` でどちらかの設定を引き上げると、一度により多くチェックします。

## メモリ上限

Docker のメモリが 16 GB 未満のサーバーでは、`npm start` が ClickHouse、Valkey、`probe-1` に専用のメモリ上限を与え、`config.env` に書き込みます。OneUptime 自身のサービスはもう Node.js を実行せず、設定する上限もないため、`npm start` は代わりに各サービスのためにメモリの一部を確保します。その量は、そのサービスの Node.js ヒープが持っていた分です。これにより、負荷が高まったときも、あるサービスがサーバー全体のメモリを使い果たすのではなく、自分の上限の中で動きます。PostgreSQL の共有バッファと確保した分と合わせて、上限の合計はメモリの約五分の四 になり、設定した内容は `npm start` が表示します。

| 設定 | 制限するもの | メモリに占める割合 | 最小 |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse（バイト） | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` と `browser-runner` のそれぞれ（プローブ本体と、合成監視の実行で使うブラウザー） | — | 2048 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` は、設定されるどのサーバーでも 2048 MB です。`browser-runner` に 1.5 GiB までの合成監視の実行一回分が収まる大きさなので、`probe-1` は合成監視の実行を一つずつ行い、`browser-runner` は起動時にそのことをログに出力します。実行のブラウザーは通常 600 から 900 MiB で、実行している間だけメモリを使うため、この上限は 五分の四には含まれません。`config.env` で `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` または `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` が設定されている間は、`npm start` は `probe-1` に上限を与えず、起動のたびにそのことを表示します。リリース 18.3.0 以前の `config.env` ではこれらが `4` と `1610612736`、つまり 一回あたり最大 1.5 GiB の実行を同時に四つ行う設定で、2048 MB には収まりません。上限を設定させるには、両方を空にしてください。

`npm start` は空または欠けている設定を埋め、自分で設定した値は残します: 空にした設定は、次の起動時にもう一度サイズが決められます。16 GB 以上では何も設定せず、各サービスは自身の既定値を使います。低 RAM オーバーレイを使う場合も、オーバーレイ自体が各コンテナを制限するため、何も設定しません。これらの設定より前のインストールでは `VALKEY_MAX_MEMORY=2gb` が `config.env` にあり、`npm start` はこれを残します。上限の合計がメモリに対して大きすぎると表示されたら、この設定を空にしてください。

`npm start` は、上限のサイズを決めたときのメモリも `ONEUPTIME_MEMORY_SIZED_FOR` として `config.env` に書き込みます。サーバーのサイズを変えたときのように Docker のメモリが 5% を超えて変わると、自分が書き込んだ値のままの各上限のサイズを決め直します。16 GB 以上で スケールオーバーレイがない場合はそれらを空にするため、各サービスは再び自身の既定値を使います。変更した各上限を表示します。自分で変えた上限はそのまま残ります。それが `npm start` の決める値の半分未満の場合、`npm start` は起動のたびにそう伝えます。

ClickHouse は上限を超えることになるクエリを拒否し、満杯の Valkey は書き込みを拒否します。テレメトリの送信元はそれを再試行します。19.0.0 より前の `config.env` には、`APP_NODE_MAX_HEAP_MB` など、`npm start` が書き込んだ Node.js ヒープが残っていることがあります。もう何も読まないため、`npm start` は自分が書き込んだ値のままのものを空にし、自分で設定した値はサーバーが名前を挙げて知らせます。

スケールオーバーレイでは、`npm start` は 16 GB 以上のサーバーも含めてすべてのサーバーで上限のサイズを決め、オーバーレイの `worker`、`critical-worker`、`telemetry-writer` サービスのレプリカごとにメモリの一部を確保します。その Valkey は `VALKEY_MAX_MEMORY` の代わりに `SCALE_VALKEY_MAX_MEMORY` (空なら 4 GB) を使い、PostgreSQL は 1 GB の共有バッファーを使います。オーバーレイがその Valkey を起動するのは、`COMPOSE_PROFILES` にプロファイルが 1 つでも指定されているときだけです。オーバーレイだけのとき、`npm start` は Valkey を数えず、その 4 GB を ClickHouse に残します。そのため、各サービスに確保する分は小さくなり、ClickHouse はメモリの 85% の残りを使います。どのサービスにも 8096 MB を超えて確保することはありません。

| 設定 | 制限するもの | メモリに占める割合 | 最小 |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse（バイト） | 85% の残り | 1024 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` と `browser-runner` のそれぞれ（プローブ本体と、合成監視の実行で使うブラウザー） | 1/8 | 2048 MB |

各層が二つのレプリカで動く 16 GB のサーバーでは、上限の合計はメモリの 85% になります。`probe-1` は、16 GB のサーバーでは合成監視の実行を一度に一つ、32 GB では一度に二つ、64 GB では四つ行います。`WORKER_REPLICAS`、`CRITICAL_WORKER_REPLICAS`、`TELEMETRY_WRITER_REPLICAS` がより多くのレプリカを動かし、上限がメモリの十分の九を超える場合、`npm start` は下げるべき設定を示します。16 GB 以上のサーバーでオーバーレイを外すと、`npm start` は自分が書き込んだ上限を空にします。

## 低 RAM およびスケール向けプロファイル

基本ファイルを編集せずに、リソースの限られたホストやマルチコアサーバーへ OneUptime を合わせるため、二つの Compose オーバーレイファイルが `docker-compose.yml` に同梱されています。

### 低 RAM オーバーレイ（4–8 GB サーバー）

`docker-compose.low-ram.yml` を重ねると、コンテナメモリの上限設定、PostgreSQL の調整（`shared_buffers=128MB`、`effective_cache_size=384MB`、`max_connections=100`）、Valkey（`VALKEY_MAX_MEMORY=256mb`）と ClickHouse のマークキャッシュ（`64 MiB` / `32 MiB`）の上限設定、テレメトリ取り込みの無効化、および `global-runner` の省略が行われます:

```ini title="config.env"
ONEUPTIME_COMPOSE_OVERLAY=low-ram
SERVER_PRODUCTS=monitoring-and-status-pages
```

```bash
npm start
```

このオーバーレイは `ingress` を 512 MiB に、その中の nginx をコアごとに一つではなく二つの worker に制限するため、コア数の多いサーバーでも必要なメモリは増えません。別の数にするには、`config.env` で `NGINX_WORKER_PROCESSES` を設定し、上のコマンドをもう一度実行します。worker 一つあたり約 7 MiB を使い、四つの場合、リリース 18.3.0 で `ingress` が使ったのは 359 MiB でした。

`npm start`、`npm run update`、ほかの npm スクリプトは、`config.env` がオーバーレイを指定している間はそれを加え、`docker-compose.override.yml` を使っている場合はその後に加えます。`SERVER_PRODUCTS=monitoring-and-status-pages` は、すべてのプロジェクトに、オーバーレイが想定する製品を与えます: 監視、ステータスページ、インシデント、オンコールです。オーバーレイでは、`SERVER_PRODUCTS` の内容にかかわらず、テレメトリの取り込みはオフのままです。

Docker のメモリが 8 GB 未満の場合、インストーラーはこのプロファイルを使うかどうかを尋ね、ターミナルでの `npm start` も同様に尋ねます: 回答は `config.env` に入り、`ONEUPTIME_COMPOSE_OVERLAY=none` は「いいえ」を保持するため、どちらも再び尋ねません。フルスタックを動かすには、`ONEUPTIME_COMPOSE_OVERLAY=none` と、`SERVER_PRODUCTS` に使いたい製品を設定してから、`npm start` を実行します。このガイドが以前述べていたように `COMPOSE_FILE` でオーバーレイを指定する `config.env` も、引き続き動きます。

### スケールオーバーレイと任意プロファイル（16+ GB サーバー）

`docker-compose.scale.yml` を重ねると、PostgreSQL・ClickHouse・Valkey のメモリ上限が引き上げられ、必要に応じて Docker Compose プロファイルで専用の `worker`、`critical-worker`、`telemetry-writer`、`pgbouncer` 層を分離できます:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
WORKER_QUEUES=-critical
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

これらを `config.env` に入れ、使うプロファイルと、下の表にあるその設定だけを残してから、`npm start` を実行します。`npm start` と `npm run update` は `config.env` とともに Compose を実行するため、どちらもオーバーレイとそのプロファイルを保ちます。`COMPOSE_PROFILES` には使うすべてのプロファイルを並べます: 同梱の ClamAV を使う場合は `COMPOSE_PROFILES=clamav,worker` です。どちらも `docker-compose.override.yml` も保ちます: Compose がそれを自分で読み取るのは `COMPOSE_FILE` が設定されていない間だけなので、`COMPOSE_FILE` が指定するファイルの後にそれを加えます。

| プロファイル | 追加されるもの | 対応する `config.env` 設定 |
| --- | --- | --- |
| `worker` | `app` の代わりにバックグラウンドジョブを実行するワーカー（`WORKER_REPLICAS`、既定値 `2`）。 | `app` が API・UI・取り込みのみを担当するよう `DISABLE_QUEUE_WORKERS=true` を設定します。 |
| `critical-worker` | オンコールの呼び出しとエスカレーション、プローブの結果、テレメトリモニターの評価、新しいインシデントの後続処理だけを受け持つワーカー。テレメトリが殺到しても遅れません（`CRITICAL_WORKER_REPLICAS`、既定値 `2`）。 | `app` と `worker` がそれらのキューをこのワーカーに任せるよう `WORKER_QUEUES=-critical` を設定します。 |
| `telemetry-writer` | 固定サイズの ClickHouse ファンイン書き込み層（`TELEMETRY_WRITER_REPLICAS`、既定値 `2`）。 | `TELEMETRY_WRITER_URL=http://telemetry-writer:3002` を設定します。 |
| `pgbouncer` | 内部ポート `6432` の PgBouncer トランザクション接続プーラー。 | `DATABASE_HOST=pgbouncer` と `DATABASE_PORT=6432` を設定します。 |

`config.env` が動かない層に仕事を任せている間、`npm start` は何かを起動する前に止まり、何を追加すべきかを示します: `worker` サービスのない `DISABLE_QUEUE_WORKERS=true` ではキューを処理するものがなくなり、通知は送られず、スケジュールされたジョブも実行されません。`critical-worker` サービスのない `WORKER_QUEUES=-critical` では、呼び出しを行うものがなくなります。このサーバーの PostgreSQL からジョブを取り出すワーカーのように、層が別のサーバーで動く場合は、`ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker` のように `config.env` でそれを指定します。

`worker` コンテナーはキューワーカーだけを起動し（`APP_ROLE=worker`）、`telemetry-writer` コンテナーはテレメトリのエンドポイントだけを起動します（`APP_ROLE=telemetry-writer`）。どちらも API、UI、ドキュメントを提供せず、gRPC 経由の OTLP や MQTT も待ち受けません。どちらかで API、UI、ドキュメントも起動するには、`config.env` で `WORKER_APP_ROLE=all` または `TELEMETRY_WRITER_APP_ROLE=all` を設定します。`critical-worker` コンテナーは、`config.env` の `WORKER_QUEUES` がほかのワーカーに何を与えていても、クリティカルなキューのワーカーだけを起動します（`APP_ROLE=critical-worker`、`WORKER_QUEUES=critical`）。

このオーバーレイでは、上のメモリ上限のセクションにあるとおり、`npm start` がメモリ上限をサーバーに合わせて決め、`worker`、`critical-worker`、`telemetry-writer` のそれぞれのためにメモリの一部を確保します。

`config.env` では、`POSTGRES_SHARED_BUFFERS`、`POSTGRES_EFFECTIVE_CACHE_SIZE`、`POSTGRES_MAX_CONNECTIONS`、`POSTGRES_WORK_MEM`、`POSTGRES_MAINTENANCE_WORK_MEM`、`POSTGRES_AUTOVACUUM_WORK_MEM`、`POSTGRES_AUTOVACUUM_MAX_WORKERS`、`CLICKHOUSE_MAX_CONCURRENT_QUERIES`、`CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`、`CLICKHOUSE_MARK_CACHE_SIZE`、`CLICKHOUSE_INDEX_MARK_CACHE_SIZE`、そして Valkey のメモリで、データストアの上限を直接細かく調整することもできます: このオーバーレイでの Valkey のメモリは、`VALKEY_MAX_MEMORY` ではなく `SCALE_VALKEY_MAX_MEMORY` (空なら `4gb`) です。

`pgbouncer` プロファイルでは、PostgreSQL に見えるのは PgBouncer のプールが開く接続だけです: 多くても `PGBOUNCER_DEFAULT_POOL_SIZE` (既定で 200) で、`PGBOUNCER_MAX_DB_CONNECTIONS` が上限です。それらがすべて使われると、ステートメントは PgBouncer で待ち、`PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 秒) を過ぎると拒否されます。**ヘルス > 容量** は PgBouncer のプールを読み取ります: ステートメントがそこで一秒待ったとき、または一秒離れた二回の読み取りでステートメントが待っているとき、**PostgreSQL 接続数** は上限に近いとされ、マスター管理者にメールが届きます。満杯でも待っているものがないプールは健全です。`config.env` で `PGBOUNCER_MAX_DB_CONNECTIONS` (既定で 450) と `POSTGRES_MAX_CONNECTIONS` (既定で 500) の範囲内で `PGBOUNCER_DEFAULT_POOL_SIZE` を引き上げ、さらに必要ならそれらも引き上げてから、`npm start` を実行します。または、PostgreSQL に CPU を増やして、各ステートメントが接続を保持する時間を短くします。プールの接続のほかに、バックグラウンドジョブを実行するサーバーごとに 1 つ、新しいジョブの知らせを受け取る接続が PostgreSQL にあります。

`npm start` と `npm run update` を通してオーバーレイとそのプロファイルを有効のままにするには、`config.env` でそれらを設定します: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` と、`worker,pgbouncer` のように実行するプロファイルを並べた `COMPOSE_PROFILES` です。`config.example.env` には、オーバーレイが読み取るすべての設定が並んでいます。

サーバーにオーバーレイが必要かどうかを知るには、 **Admin Dashboard → OneUptime のヘルス → 容量** を開きます。 **容量計画** は、サーバーに不足しているものがあるかどうかを示します。上限に近いものがあるか、テレメトリが拒否されている場合です。不足があれば、`medium` プロファイルの層を動かす `config.env` の行を、`config.env` がすでに指定しているファイルとプロファイルとまとめて出力し、続けて `npm start` を示します。

## OneUptime のデータを専用のディスクに置く

PostgreSQL、ClickHouse、Valkey、ClamAV は、データを Docker のデータルートの下の Docker ボリュームに保持します: 移動していなければ `/var/lib/docker` です。ほとんどのクラウドサーバーでは、データ用に大きなディスクが接続されていても、それは小さなシステムディスク上にあるため、OneUptime はシステムディスクを埋め、大きなディスクを空のままにします。`npm start` は、より大きなディスクがマウントされているのに Docker のデータルートが 100 GB 未満のディスクにあるときに警告し、`npm start` と `npm run doctor` は、そのディスクの空きが五分の一未満のときに警告します。Docker がデータをどこに保持し、そのディスクにどれだけ空きがあるかを確認するには:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

次の手順は、Docker のデータルートを、それとともに OneUptime のデータを、`/data` にマウントされたディスクへ移します: その部分には自分のディスクのマウントポイントを入れてください。OneUptime は最初の手順からもう一度起動するまで止まり、コピーはデータが多いほど長くかかります。Docker が containerd イメージストアを使う場合、イメージはシステムディスク上の `/var/lib/containerd` に残ります: それでも OneUptime のデータは移ります。新しいサーバーではコピーするものはありません: 最初の `npm start` の前に、三つ目の手順のとおり `data-root` を設定してから、`sudo systemctl restart docker` を実行します。

:::steps
### OneUptime と Docker を止める

`oneuptime` フォルダーで:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Docker のデータをディスクにコピーする

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` は各ファイルの所有者と権限を保ちます: サーバーにない場合は先にインストールしてください。古いデータルートは、OneUptime が新しいデータルートから動くまで、名前を変えて残ります。

### Docker をそこに向ける

`/etc/docker/daemon.json` で `data-root` を設定します。ファイルがない場合は、次の内容で作成します:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

ファイルがある場合は、波かっこの中に `data-root` の行を追加し、その前の行との間にカンマを入れます。

### Docker と OneUptime を起動する

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

二つ目のコマンドは `/data/docker` を出力します。Docker か OneUptime が起動しない場合は、元に戻します: `sudo systemctl stop docker docker.socket` を実行し、`/etc/docker/daemon.json` から `data-root` の行を取り除き、`sudo mv /var/lib/docker.old /var/lib/docker` と `sudo systemctl start docker` を実行してから、`npm start` を実行します。

### 古いコピーを削除する

OneUptime が以前と同じようにモニター、インシデント、テレメトリを表示したら:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### ディスクを拡張する

Docker がデータを保持するディスクがいっぱいになったら、クラウドサーバーでは OneUptime を動かしたまま、そのディスクをその場で拡張できます。プロバイダーのコンソールでディスクを大きくしてから、サーバー上でそのパーティションとファイルシステムを拡張します。それらがどれかを確認するには:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

`/dev/nvme0n1` のパーティション 1 にある ext4 ファイルシステムの場合:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

XFS では、代わりに `sudo xfs_growfs /` のように、`sudo xfs_growfs` とそのマウントポイントでファイルシステムを拡張します。パーティションのないディスクでは、ファイルシステムの拡張だけが必要です。LVM では、パーティションを拡張してから、`sudo pvresize /dev/sda2` と `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root` のように、物理ボリュームと、論理ボリュームをそのファイルシステムとともに拡張します。`growpart` は `cloud-guest-utils` パッケージに含まれます (RHEL 系のシステムでは `cloud-utils-growpart`)。

## 日常の操作を実行する

OneUptime をインストールしたフォルダーにある `./oneuptime` は、Docker Compose のインストールの日常の操作を実行します。どの操作もこのインストールの Compose プロジェクトだけに作用します: サーバー上のほかのもののコンテナー、イメージ、ボリュームを停止したり削除したりするコマンドはありません。

```bash
./oneuptime start              # start OneUptime with config.env
./oneuptime stop               # stop it, and keep its data
./oneuptime restart worker     # restart one service
./oneuptime status             # its containers, then what needs attention
./oneuptime logs app           # the last 100 lines of the app's log
./oneuptime logs app -f        # and follow it
./oneuptime doctor             # check the installation
./oneuptime update             # update to the latest release
./oneuptime backup             # back up its data
./oneuptime help               # every command
```

`logs`、`ps`、`stop`、`restart` は Docker だけを必要とするため、Node.js や npm のないサーバーでも動きます。ほかのコマンドは、`npm start`、`npm run update` などと同じスクリプトを、npm なしで Node.js で実行します。ただし `upgrade` は、`npm run upgrade` と同じく npm が必要です。npm のスクリプトも引き続き使えます。`npm run logs` には、`npm run logs -- app` のように `--` の後にサービスを指定してください: npm は `--services=app` が使えなくなると警告します。`./oneuptime doctor` が doctor を実行すると、その修正方法は `./oneuptime` のコマンドで示されます。

### アドレス、HTTPS、製品を変える

インストーラーは、利用者が OneUptime を開くアドレス、HTTPS での接続方法、実行する製品を尋ねますが、尋ねるのは新しいサーバーでだけです。`./oneuptime configure` は、すでにあるインストールで同じ質問をします。各質問には `config.env` の現在の値が表示され、Enter を押すとその値のままになります。変更した設定だけを変え、その設定で OneUptime を起動します。Docker Compose は、設定が変わったコンテナーだけを作り直します。

```bash
./oneuptime configure
```

スクリプトなどで、質問されずに答えを渡すには:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` には `http`、`letsencrypt`、`proxy` (独自のリバースプロキシ) を指定します。`--products` には `everything`、`monitoring-and-status-pages`、`incident-response` を指定します。OneUptime を起動せずに `config.env` を変えるには、`--no-restart` を追加します。

一つの設定を読んだり変えたりしてから、その設定で OneUptime を起動するには:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` は、その設定を読むサービスを示します。`./oneuptime start` は、それらのサービスをその設定で作り直します。OneUptime のどの部分も読まない名前は拒否し、おそらく意図していた設定を示します。

### サーバーの起動時に OneUptime を起動する

```bash
./oneuptime enable-boot
```

これにより、サーバーの起動時に systemd が Docker を起動します。その後、Docker が OneUptime のコンテナーを再び起動します。

## OneUptime をアップデートする

まずバックアップを取り、次に以下を実行します:

```bash
git checkout release
npm run update
```

`npm run update` は `config.example.env` の新しい設定を `config.env` に追加し (独自の値はそのまま残ります)、新しいイメージを取得して新しいリリースを起動します。`npm start` と同様に、最後に **OneUptime is up!** と表示して終了します。

新しい設定は `config.env` の末尾に、リリースを示す行の下に入り、それぞれに `config.example.env` にある説明のコメントが付きます。`npm run update` はそれらの名前を表示します。どのリリースももう読み取らない設定はそのまま残ります: `npm run update` がその名前を示すので、その行を削除できます。

新しいリリースが起動する間、実行中のリリースは応答し続けます。最初に、新しいリリースのデータベースのマイグレーションが専用のコンテナーで実行されます。ほとんどは数秒で終わります。大きなテーブルにインデックスを作成するものや、ロックを待つものは、何分もかかることがあります。終わるまで待ってください: 途中で止めるとマイグレーションはロールバックされ、次の `npm start` でもう一度実行されます。次に、新しいアプリが古いアプリと並んで起動し、準備ができると入れ替わります。その間、Docker が `ingress` を置き換える約 2 秒間、OneUptime は応答しません。新しいアプリの準備ができない場合は、古いアプリが応答し続け、`npm run update` は止まって、その理由を新しいアプリの最後のログ行とともに示します。

Docker は古いアプリに停止のための一分間を与えます。アプリはその時間で実行中のバックグラウンドジョブを終わらせ、保持しているデータを保存します。その一分の終わり近くになっても実行中のジョブは止められ、数分後にキューがもう一度開始します。

2 つ目のアプリには、約 1 分間、512 MB の空きメモリが必要です。それより少ない場合は `npm start` がそのことを示し、古いアプリが先に停止して、新しいアプリの準備ができるまで OneUptime は応答しません。その場合、マイグレーションは新しいアプリの起動時に実行され、Docker は 20 分を与えます。それより長くかかると、`npm run update` は `dependency failed to start` で止まり、`npm run doctor` がまだ実行中のマイグレーションの名前を示します。終わったら、`npm start` を実行して残りを起動します。

取得の前に、`npm run update` は、Docker がイメージを保持するディスクに新しいイメージのための空きがあることを確認します: 今動いている OneUptime のイメージが占めるのとほぼ同じ量に加えて、データベース用の 2 GB です。それより少ない場合は、何かを変更する前に止まり、どれだけ空ければよいかを示します。`ONEUPTIME_SKIP_DISK_CHECK=true npm run update` は、それでもアップデートします。新しいリリースが動き出すと、どのコンテナーも使っていない以前のリリースのイメージを削除するため、アップデートのたびにイメージがディスクを埋めることはありません。削除するのは、タグがなくなった OneUptime のイメージとこのインストールが実行したイメージだけで、コンテナーが使っているイメージやボリュームは決して削除しません。タグの付いたイメージは、停止中のステージング用コピーのように、サーバー上の別のインストールがまだ必要とするかもしれない間は残り、不要になったときにそれを削除する `docker image rm` とともに、その名前が示されます。それらを残すには、`npm run update -- --keep-old-images` を実行するか、`config.env` で `ONEUPTIME_KEEP_OLD_IMAGES=true` を設定します。`npm run cleanup` を実行すれば、いつでもそれらを削除できます。

`npm run update` は、`npm start` と同じように、何かを変更する前に取得に必要なものも確認します: このサーバーがプロキシ経由で外部に接続しているのに Docker デーモンにプロキシがないときは警告し、Docker Compose が受け付けない `IMAGE_REGISTRY` では止まります。`ONEUPTIME_SKIP_PREFLIGHT=true npm run update` はこれらの確認を省きます。取得に失敗したときは Docker がその理由を示し、`npm run update` が現在の状態を示します: 実行していたリリースはそのまま動き続け、このフォルダーのファイルと `config.env` はすでに新しいリリースのものです。Docker が取得できるようになったら、`npm run update` をもう一度実行してください。

何かを変更する前に、`npm run update` は `npm run backup` を実行するかどうかを尋ねます。Enterprise Edition のバックアップを設定し、スケジュールされたバックアップがオンの場合は、新しいリリースに実行するデータベースマイグレーションがあるとき、代わりに実行中のアプリに PostgreSQL をバックアップさせ、そのバックアップを待ちます: バックアップが失敗すると、アップデートはそのエラーとともに止まり、何も変更しません。`npm run backup` を毎晩スケジュールしていて、cron ジョブのように答える人がターミナルにいない場合は、新しいリリースに実行するマイグレーションがない場合を除き、先に `npm run backup` を実行します。`ONEUPTIME_SKIP_BACKUP=true npm run update` はバックアップを一切取らず、`SKIP_PRE_UPGRADE_BACKUP=true npm run update` は Enterprise Edition のバックアップを取りません。

`npm run upgrade` はこれらすべてに加えて、さらに多くのことを行います: `npm run doctor` が直すべきものを見つけると何かを変更する前に止まり、終わった後に何が現れ何が消えたかを示します。 [1 つのコマンドでアップグレードする](/docs/installation/upgrading#1-つのコマンドでアップグレードする) を参照してください。

新しいメジャーバージョンへの移行 (たとえば 13 から 14) では、さらに作業が必要な場合があります。始める前に [OneUptime のアップグレード](/docs/installation/upgrading) を読んでください。

`config.env` の `APP_TAG=release` は、常に Community Edition の最新リリースを取得します。特定のバージョンにとどまるには、`APP_TAG` にその番号 (例: `14.0.22`) を設定します。Enterprise Edition のタグは `enterprise-release` と `enterprise-14.0.22` です。

代わりに stable チャネルに従うには、`APP_TAG=stable` (Enterprise Edition では `enterprise-stable`) を設定して `npm run update` を実行します: このフォルダーはその後 `stable` ブランチに従います。このブランチには、公開から一週間が経過し、修正リリースが出ていない最新のリリースが入ります。詳しくは [リリースチャネル](/docs/installation/upgrading#リリースチャネル) を参照してください。

一つのリリースに移ってそこに留まるには、`ONEUPTIME_UPDATE_TO=18.3.0 npm run update` を実行します: そのリリースのファイルをチェックアウトし、`APP_TAG` をそのリリースに設定するため、リリースのイメージがそのリリース自身のファイルとともに動きます。アップデートがメジャーバージョンを飛ばすことになる場合、`npm run update` は何かを変更する前に止まり、メジャーバージョンごとに順にこのコマンドを表示します。

インターネットにアクセスできないサーバーでは、`npm run update` は、GitHub と Docker Hub に到達できるマシンで `air-gap.sh` が保存したバンドルからリリースを取り込みます: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` はバンドルを確認し、そのイメージを読み込み、ファイルをそのリリースに移します。`docker compose pull` は行いません。`npm run update` が GitHub に到達できず、バンドルもない場合は、そう伝えて何も変更しません。`config.env` の `IMAGE_REGISTRY` は、すべてのイメージを Docker Hub ではなく独自のレジストリから取得させます。[インターネットにアクセスできない環境での Docker Compose](/docs/installation/air-gapped#docker-compose) を参照してください。

後のリリースが意図的に変えた既定値のままの設定は、あなたが選んだ値ではありません: [既定値が変わった設定](/docs/installation/upgrading#既定値が変わった設定) にあるとおり、`npm run update` は新しい既定値を設定するか、新しい既定値によって OneUptime の動作が変わる場合は何が変わったかを伝えます。`config.env` の `ONEUPTIME_KEEP_OLD_DEFAULTS` は、そこに指定した設定を保ちます。

何かをバックアップしたりイメージを取得したりする前に、`npm run update` は、動いているリリースと移る先のリリースの間の破壊的な変更を、各リリースのノートにある見出しとともに一覧にし、ターミナルでは続けるかどうかを尋ねます。詳しくは [リリース間の破壊的な変更](/docs/installation/upgrading#リリース間の破壊的な変更) にあります。

### PostgreSQL を新しいメジャーバージョンに移す

新規インストールは PostgreSQL 17 を実行します: `npm start` は、PostgreSQL が初めて起動する前に `config.env` に `POSTGRES_VERSION=17` を設定します。それ以前に作られたすべてのインストールのように `config.env` に `POSTGRES_VERSION` がないインストールは PostgreSQL 15 を実行し、これは 2027 年 11 月 11 日にサポート終了を迎えます: OneUptime のヘルスは、その日の六か月前から警告します。PostgreSQL は別のメジャーバージョンが作ったデータでは起動しないため、新しいイメージだけでは足りません: データはダンプと復元で移し、これを `npm run upgrade-postgres` が行います。まずバックアップしてから、`oneuptime` フォルダーで実行します:

```bash
npm run backup
npm run upgrade-postgres
```

OneUptime を止め、PostgreSQL 15 でデータベースをバックアップフォルダーにダンプし、新しいボリューム `oneuptime_postgres-17` で PostgreSQL 17 を起動し、そこにダンプを復元して、両方の側ですべてのテーブルの行を数えます。一致すると、`config.env` に `POSTGRES_VERSION=17` と `POSTGRES_VOLUME=postgres-17` を設定し、PostgreSQL 17 で OneUptime を起動します。いずれかの手順が失敗すると、新しいボリュームを削除し、PostgreSQL 15 と `oneuptime_postgres` ボリュームで OneUptime をもう一度起動します。これらはデータを以前のまま保持しています。

- 実行中は、ダンプと復元にかかる間、OneUptime が停止します。
- ディスクには、ダンプとデータベースの二つ目のコピーのための空きが必要です。
- Docker Hub に到達できないサーバーでは、先に `docker load` で `postgres:17` イメージを読み込みます。
- 独自の PostgreSQL (`DATABASE_HOST`) では何も変更しません: そのプロバイダーの説明に従ってアップグレードしてください。
- スタンドアロン・クイックスタートには `npm run upgrade-postgres` がありません: `compose.quickstart.yml` は PostgreSQL 15 を実行します。

`oneuptime_postgres` ボリュームとダンプは残ります。OneUptime が PostgreSQL 17 で動いたら、`docker volume rm oneuptime_postgres` でボリュームを削除します。移行の後、`npm run rollback` や `ONEUPTIME_UPDATE_TO` で `POSTGRES_VERSION` より前のリリースに戻そうとすると、何も変更せずに止まります: そのリリースは古いボリュームで PostgreSQL 15 を起動し、それ以降に書き込まれたものが失われるためです。

## OneUptime をアンインストールする

OneUptime を停止し、コンテナーとネットワークを削除します:

```bash
npm run down
```

データは `oneuptime_postgres` と `oneuptime_clickhouse` のボリュームに残り、`oneuptime` フォルダーには `config.env` とバックアップが残ります。データも削除するには次を実行します:

```bash
sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans
```

その後、`oneuptime` フォルダーを削除します。

> [!CAUTION]
> `--volumes` は、すべてのモニター、インシデント、ユーザー、テレメトリを完全に削除します。どれかが必要になる可能性があるなら、先にバックアップを取ってください。

`npm run upgrade-postgres` の後は、PostgreSQL のデータは `oneuptime_postgres-17` ボリュームにあり、`oneuptime_postgres` は削除するまで移行前のデータを保持します。

## スタンドアロン・クイックスタートを運用する

ここの手順は[スタンドアロン・クイックスタート](#スタンドアロンクイックスタートクローン不要nodejs-不要)用です。`compose.quickstart.yml` があるフォルダーで実行してください。停止するには `docker compose -f compose.quickstart.yml down` を実行します。データはボリュームに残りますが、`--volumes` を付けると完全に削除されます。

### クイックスタートをアップデートする

まずバックアップを取ります。次に、`.env` が残っている同じフォルダーに両方のファイルをもう一度ダウンロードし、新しいイメージを取得して起動します:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

ファイルは毎回ダウンロードしてください。各リリースの設定とそのデフォルト値が含まれており、新しいイメージにはそれが必要です。新しいメジャーバージョンに移る前に、[アップグレード](/docs/installation/upgrading)を読んでください。

新しいファイルは、`.env` が指定していないすべての設定に、変わった既定値も持ち込みます。`npm run update` のように先に警告することはありません: 変わった既定値は [既定値が変わった設定](/docs/installation/upgrading#既定値が変わった設定) に一覧があります。`.env` でクイックスタートを TLS 経由で自分の PostgreSQL に向けている場合、18.4.0 の次のリリースから、OneUptime はデータベースの証明書を確認し (`DATABASE_SSL_REJECT_UNAUTHORIZED` が `true`)、確認に通らなければ接続しません。アップデートの前に、公開 CA が署名したものでなければ、署名した CA を `.env` の `DATABASE_SSL_CA` に入れてください。または、そこで `DATABASE_SSL_REJECT_UNAUTHORIZED=false` を設定すると、これまでどおり確認せずに接続します。

新しいリリースのデータベースのマイグレーションはアプリの起動時に実行されます: `up -d` はそれを最大 20 分待ち、アプリの準備ができると `ingress`、`probe-1`、`global-runner` を起動します。`docker compose -f compose.quickstart.yml logs app` がまだ `Still applying` と示している間に `dependency failed to start` で止まった場合は、マイグレーションが終わるのを待ってから、`docker compose -f compose.quickstart.yml up -d` をもう一度実行します。

18.7 までのクイックスタートは Valkey を動かし、キューにあるジョブと、まだ誰も回答していないワークフローの承認をそこに保持していました。新しいリリースに Valkey は必要ありません。18.7 以前から更新すると、古い Valkey にまだあるものを新しいリリースが自動で引き継ぎ、`up -d` はそのためにそのコンテナーを動かしたままにします。1 時間後にコンテナーを削除してください:

```bash
docker compose -f compose.quickstart.yml rm --stop --force valkey
```

それでもクイックスタートで Valkey を動かすには、`.env` に `COMPOSE_PROFILES=ha` と `VALKEY_HOST=valkey` を設定します。ClamAV も動かす場合は `COMPOSE_PROFILES=clamav,ha` とします。この Valkey はディスクに何も保存しないため、再起動するとレート制限のカウンターは最初から数え直しになります。`valkey` ボリュームに保持するには、そこに `VALKEY_APPEND_ONLY=yes` も設定してください。同梱の ClamAV は `.env` に `COMPOSE_PROFILES=clamav` があるときだけ起動し、`CLAMAV_HOST=clamav` もあれば、OneUptime はアップロードされたファイルをそれでスキャンします。

新しいファイルは、隣の `certs` フォルダーを ingress に、`TRUSTED_CA_CERTIFICATES_FILE` が指すファイルをアプリ、ingress、プローブ、グローバル Runner、doctor にも、フルインストールと同じようにマウントします: 独自の証明書と独自の認証局は `.env` から使えます。`certs` フォルダーがなければ、Docker が空のフォルダーを作成します。`.env` ですでに `TRUSTED_CA_CERTIFICATES_FILE` を設定している場合 (これまではどのコンテナーにも届いていませんでした)、更新の前にそのファイルを置いてください: ファイルがない間、`up -d` はどのコンテナーも置き換える前に、Docker の `bind source path does not exist` で止まります。

### クイックスタートをバックアップする

PostgreSQL には設定したものがすべて入っています。その鍵を、クイックスタートは `server-secrets` と `agent-secrets` のボリュームに保管しています: OneUptime が保存するパスワード（SMTP サーバーのものなど）を暗号化する `ENCRYPTION_SECRET`、データベースのパスワード、プローブの鍵です。データベースと鍵を `.env` と一緒にまとめてバックアップしてください:

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

`oneuptime-secrets.tar` を持つ人はダンプの中身を読めます。両方ともサーバーの外の、自分だけが読める場所に保管してください。ClickHouse のテレメトリーは含まれません。毎日（たとえば cron で）バックアップし、そのあと Admin Dashboard の サーバーの設定 で **このサーバーはバックアップされています** を確認してください。

### クイックスタートを復元する

一度も起動していないクイックスタートに復元します: Docker Compose はボリュームにフォルダー名を付けるため、別のサーバーのフォルダーか、このサーバー上の別の名前のフォルダーを使います。[スタンドアロン・クイックスタート](#スタンドアロンクイックスタートクローン不要nodejs-不要) と同じように二つのファイルを置き、`.env`、`oneuptime.dump`、`oneuptime-secrets.tar` も置いてから、次を実行します:

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

鍵は PostgreSQL が作成される前に戻るので、PostgreSQL は古いデータベースパスワードで作成され、OneUptime は古いサーバーが暗号化したもの（SMTP パスワードを含む）を読めます。バックアップは、それを作成した OneUptime のバージョンか、それより新しいバージョンに復元できます。すでに起動したクイックスタートに復元するには、先に `docker compose -f compose.quickstart.yml down --volumes` でそのデータを削除してください。

## インストールを確認する

うまく動かないときは、`oneuptime` フォルダーで doctor を実行します:

```bash
npm run doctor
```

問題を重要なものから順に一覧にし、各行に正確な直し方を示し、最後に **Everything looks right.** か直すべき項目の数を表示します。すべてのコンテナーを確認して動いていないもののログの最後の行を示すほか、`config.env`、`HOST` がこのサーバーに届くか、前段のプロキシーがホスト名と `X-Forwarded-Proto` を引き継いでいるか、`PROVISION_SSL` がオンのときの証明書、空きディスク容量を確認します。さらに OneUptime 自身に見えている状態も尋ねます: PostgreSQL、ClickHouse、Valkey、マイグレーション、キュー、受け付けた後に失われたテレメトリと過去一日に受信していなかった時間、ディスク上のバッファーまたは Valkey のメモリがほぼ満杯なために今拒否しているテレメトリ、PostgreSQL、ClickHouse、Valkey の時計が自身の時計と合っているか、バージョン、そしてメールやプローブなどサーバーのセットアップ手順です。実行できなかった OneUptime のチェックが合格として数えられることはありません: 時間切れになったクエリのように自身の読み取りが失敗したものには、理由とともに ! が付きます。実行できなかったものがある間、doctor は最後に、サーバーのチェックのうちいくつが何も見つけず、いくつが実行できなかったかを表示し、**Everything looks right.** とは表示しません。これらのチェックにはそれぞれ数秒が与えられるため、OneUptime は doctor が待つ 10 秒以内に応答します: 接続は受け付けるものの時間内に応答しないデータベースには遅すぎるとして ✗ が付き、時間切れになったチェックには実行できなかったものとして ! が付きます。データベースが応答しなくなったときのように、OneUptime が doctor にまったく応答しない場合も、アプリのログを表示するコマンドとともに ✗ が付きます。• の付いた行は知っておくとよい情報で、問題ではなく、数にも入りません: このサーバーでオフになっている製品とそれがどこで設定されたか、そして必要なデータベースが応答しないために実行できなかったチェックです。OneUptime が知らない名前が `SERVER_PRODUCTS` にあると、確認すべき項目として ! が付きます。`npm start` も最後に同じ確認を行い、対応が必要なものだけを表示します。doctor は、Docker が起動時に開始しないために再起動の後に OneUptime が戻ってこない場合にも警告し、それを判断できないサーバーには • を付けます。

Docker Compose がコンテナーを起動できなかったり、OneUptime が時間内に応答しなかったりして起動に失敗すると、`npm start` は止まる前に doctor を実行します: 画面の最後に表示されるのは、何が問題かとその直し方です。それでもエラーで終わるため、`npm start` を実行するスクリプトも止まります。`npm run update` は `npm start` で終わるため、アップデートでも同じです。

OneUptime の準備ができていないとき、doctor はアプリのコンテナーの中からアプリ自身に見えている状態を尋ねるため、答えは ingress に左右されません。アプリが動いていないときは、代わりに各データベースをそれぞれのコンテナーから確認します: PostgreSQL が `config.env` の `DATABASE_PASSWORD` を受け付けるか、受け付けない場合はその理由、Valkey が応答するかとどれだけ埋まっているか、ClickHouse が応答するかです。

空きディスク容量は、Docker がイメージを保持する場所と、各データベースのコンテナーの中からそのボリュームがあるディスクで確認されるため、別のディスク上のボリュームや Docker Desktop の仮想マシンも確認されます。ディスクがほぼいっぱいのときの直し方は `npm run cleanup` で、どのコンテナーも使っていない以前の OneUptime リリースのイメージを削除し、ボリュームは決して削除しません。

今動いているサービスも、夜の間に止まってもう一度起動したかもしれません。コンテナーが過去 24 時間に再起動していた場合、doctor は何回再起動したか、最後にいつ起動したか、直前の実行がどう終わったかを、その前の一分間に出力した行とともに示します。メモリ不足で強制終了された場合は、そのメモリのサイズを決める `config.env` の設定を示します。コンテナーのメモリ上限の 90% より多くを使っているサービスも、強制終了される前に確認する価値があります。

OneUptime 自身のサービス (アプリ、プローブ、Runner、ingress) は、すべて一つのリリースを実行しているはずです。`npm run pull` より前のイメージのまま残ったプローブや、一つのサービスに独自のイメージを与える `docker-compose.override.yml` のように、そうなっていない場合、doctor は各サービスが実行しているイメージ、リリース、イメージ ID を一覧にし、`npm start` で直るかどうかを示します。Docker Compose がそのどれかを、今実行しているものとは別のイメージで起動することになる場合も、そう伝えます: 起動後に取得されたイメージや、`config.env` の別の `APP_TAG` です。

各サービスの最近のエラーもサービス名付きで表示するには、次を実行します:

```bash
npm run doctor -- --logs
```

直近の一時間のエラーを、それぞれの時刻とともに表示します。さらにさかのぼって読むには、`--since 6h` や `--since 2d` のようにどこまでさかのぼるか、または `--since 2026-12-01` のように日付を加えます。参照を示す OneUptime のエラーメッセージは、その参照を埋め込んだ、それを見つけるコマンドを示します。このコマンドは、その参照を含む各行を、そのサービスが直前と直後に記録した行とともに、`--since` で指定しない限り過去 24 時間から表示します:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

doctor に安全に行える修正をさせるには、`--fix` を付けて実行します:

```bash
npm run doctor -- --fix
```

まず `npm start` と同じように `config.env` を直します: `config.example.env` のプレースホルダーのままのキーやデータストアのパスワードには、それぞれ独自のランダムな値が入ります。古いファイルは `config.env.bak-<date>-<time>` として残し、新しいファイルは丸ごと書き込むか、まったく書き込まないため、ディスクがいっぱいでも書きかけのまま残ることはありません。チェックの後、行えるほかの修正をそれぞれのコマンドとともに示し、はいと答えたときだけ行います:

- 止まったサービスや、コンテナーのないサービスを起動する
- doctor が `config.env` で変更した値を使うサービスを作り直す
- 同梱のプローブが、ingress が公開されていないポートを呼び出しているときは、プローブを ingress に向ける
- ディスクがほぼいっぱいのときは、どのコンテナーも使っていない以前の OneUptime のバージョンのイメージを削除する

スクリプトでは、`npm run doctor -- --fix --yes` が確認せずにすべての修正を行います。`--fix` は `DATABASE_PASSWORD`、`ENCRYPTION_SECRET`、`ONEUPTIME_SECRET`、`HOST`、`PROVISION_SSL`、`SERVER_PRODUCTS` を変更せず、ボリュームやデータを削除せず、マイグレーションを実行、スキップ、取り消しせず、OneUptime を古いバージョンに移さず、低 RAM プロファイルへの切り替えやそこからの切り替えもしません。それらについては、何をすべきかを示します。

✗ の付いた項目を直す必要があるときは終了コード `1` で終わるので、スクリプトからも実行できます。Admin Dashboard は OneUptime 自身に見えている状態を **OneUptime のヘルス** の一番上に表示し、Kubernetes では `HelmChart/Public/diagnose.sh` が出力し、さらに利用者が開くアドレスとその証明書を確認します。OneUptime がログに書く各行は、書かれた時刻 (UTC) とそのレベルで始まります。リクエストに応答している間に書かれた行には、そのリクエストの参照も付きます。これは、リクエストが失敗した人にエラーメッセージが示す参照です: ログでそれを検索すると、そのリクエストのすべての行が見つかります。

### スクリプトから読み取る

スクリプトや定期的なチェック、サポートチケットのために、doctor は実行結果を一つの JSON ドキュメントとして出力し、このオプションがないときと同じ終了コードで終了します:

```bash
npm run --silent doctor -- --json
```

`--silent` は、npm 自身が最初に出力する行を出力から除きます。ドキュメントは、`oneuptime` フォルダーの `Scripts/Install/DoctorReport.schema.json` に従います:

| フィールド | 内容 |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`、Kubernetes の `diagnose.sh` では `diagnose-sh`、スタンドアロン・クイックスタートの doctor では `quickstart-doctor`。 |
| `version` | OneUptime が実行していると答えたバージョン。応答しなかった場合は `null`。 |
| `checkedAt` | doctor が実行された日時 (UTC)。 |
| `target` | 確認した対象: `kind` (`docker-compose`、`docker-compose-quickstart`、`kubernetes` のいずれか) と、フォルダーと `HOST`、またはコンテキスト、名前空間、リリース、ホスト。 |
| `findings` | 各検出結果: `id`、`level` (`fix`、`warn`、`note`、`ok` のいずれか)、`source` (OneUptime が自身について見つけたものは `server`、doctor 自身のチェックは `host`)、`component`、`title`、`fix` (または `null`)、`details`。 |
| `skipped` | 実行できなかった各チェックとその理由: `id`、`source`、`component`、`title`、`fix`。 |
| `summary` | doctor が最後に表示する行。 |
| `exitCode` | `0`、`1`、`2` のいずれか: 終了コード。 |

`disk-low` や `setup-email` のような各検出結果の `id` は、文言がどうであれバージョンが変わっても同じなので、`title` ではなくそれで照合してください。OneUptime 自身の検出結果は、OneUptime が付けた id を保ちます。`schemaVersion` が `1` の間は、フィールドや id が追加されることはあっても、名前が変わったり削除されたりすることはありません。

問題があるときだけメールを送る cron ジョブには:

```bash
npm run --silent doctor -- --quiet
```

すべて問題なければ何も出力せず、そうでなければ対応が必要なものを重要なものから順に、それぞれの直し方とともに出力します。`--fix` は各修正の前に尋ねるため、`--json` や `--quiet` とは一緒に実行されません。`--bundle` も同様で、そのアーカイブには、これらが出力しないレポートが入ります。Kubernetes では `diagnose.sh --json` と `diagnose.sh --quiet` が同じことを行い、スタンドアロン・クイックスタートではその doctor が、Docker Compose がターミナルを与えないよう `-T` を付けて同じことを行います: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`。

## OneUptime を外から見守る

OneUptime は、メール、プローブ、データベースが失敗するとマスター管理者に知らせますが、それは内側から知らせるものです。サーバーが止まったり、PostgreSQL、Valkey、バックグラウンドワーカーが止まったりすると、内側からは誰にも知らせることができません。そのため、別の場所からも見守ってください: OneUptime Cloud、二つ目の OneUptime、または任意の稼働監視サービスからです。

### ハートビートを送る

ハートビートは、OneUptime が正常な間、毎分送るリクエストです: PostgreSQL、ClickHouse、Valkey が応答し、サーバーがバックグラウンドジョブを処理している間です。そのどれかが止まるとリクエストも止まり、それを見守っている人に知らされます。

1. OneUptime Cloud または別の OneUptime で、リクエストが届かないとオフラインになる [受信リクエスト モニターを作成](/docs/monitor/incoming-request-monitor#受信リクエスト-モニターを作成する) します。設定は [呼び出しが止まったらアラートを出す](/docs/monitor/incoming-request-monitor#10-分間ハートビートがなければオフラインにする-デッドマンスイッチ) と同じです。そのハートビート URL をコピーします。
2. URL を `config.env` に入れます:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. `npm start` を実行します。

スタンドアロン・クイックスタートでは、同じ行を `compose.quickstart.yml` の隣の `.env` ファイルに入れ、`docker compose -f compose.quickstart.yml up -d` をもう一度実行します。

各リクエストは、サーバーが実行している OneUptime のバージョンだけを送る POST です。Admin Dashboard の **OneUptime のヘルス** の一番上に、最後のリクエストがいつ送られ、URL が何を返したかが表示されます。`SELF_HEARTBEAT_URL` が空の場合、OneUptime は何も送りません。

モニターのプロジェクトが [すべてのリクエストでシークレットを必須にしている](/docs/monitor/incoming-request-monitor#すべてのリクエストでシークレットを必須にする) 場合や、別のサービスが Bearer トークンを求める場合は、そのシークレットも設定します:

```bash title="config.env"
SELF_HEARTBEAT_SECRET=YOUR_SECRET
```

すると各リクエストがシークレットを `Authorization: Bearer` として運び、ほかのアドレスには送られません。シークレットがない場合や誤っている場合、そのようなプロジェクトは `401` を返し、**OneUptime のヘルス** にそのことが表示されます。

### アドレスを確認する

`https://<HOST>/status/health` は、**OneUptime のヘルス** に直す必要があるものがない間は `200` を返し、あるとき、または OneUptime が判断できないときは `503` を返します。サインインが不要なため、`ok`、`degraded`、`unknown` 以上のことは示しません。HTTP モニターをこのアドレスに向けてください。一つの部分ずつ見守るには:

| アドレス | `200` を返す条件 |
| --- | --- |
| `/status/health` | **OneUptime のヘルス** に直す必要があるものがない。 |
| `/status/ready` | アプリの準備ができていて、PostgreSQL に到達できる。 |
| `/status/database` | PostgreSQL が応答する。 |
| `/status/global-cache` | Valkey が応答する、または OneUptime が Valkey なしで動いている。 |
| `/status/analytics-database` | ClickHouse が応答する。 |

アドレスが応答するのはサーバーが応答している間だけです: サーバー全体が停止したときにそれを伝えるのは、ハートビートが途絶えることだけです。両方を使ってください。

OneUptime のバックグラウンドジョブは、5 分ごとに OneUptime 自身に見えている状態を確認し、見つけたものを 90 日間保持します。**OneUptime のヘルス** には前回の確認結果が、各問題がいつからあるか、過去 24 時間に何が解消したかとともに表示され、その履歴ページには過去 30 日間が表示されます: 各問題がいつ始まり、いつ解消したか、そして各日の確認のうち直すものが見つからなかった割合です。履歴には、サーバーで何が変わったかも表示されます: 起動した各 `app` または `worker` プロセスとその実行バージョン、各バージョンの変更、各マイグレーションの実行、そしてサーバー設定の各保存と、その設定の名前と保存した人です。値は決して表示されません。バージョンの変更、設定の変更、マイグレーションの実行から 2 時間以内に始まった問題は、それとともに表示されます。前回の確認が 15 分より前の場合は、両方のページにそう表示されます: `app` サービス、またはスケールオーバーレイの `worker` サービスが動いているか確認してください。ページの再チェック、`npm run doctor`、`diagnose.sh` は、常にすぐに確認します。

アプリは起動時に、再起動する代わりに PostgreSQL が応答するまで待ちます。ClickHouse と、使っている場合は Valkey の応答は数秒だけ待ち、その後はそれらがなくても起動します。モニター、インシデント、オンコールの呼び出しは動き続け、応答していないものは `/status/ready` と **OneUptime のヘルス** でわかります。再試行のたびに、どれを待っているか、その理由、確認すべきことをログに書きます。doctor も同じ原因を表示します:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

その行が示すものを直してから、`npm start` を実行します。一定時間後にアプリを止めたい場合は、`config.env` の `DATASTORE_BOOT_WAIT_TIMEOUT_MS` にその時間をミリ秒で設定します。

アプリのコードが処理しないエラー（panic）は、それが起きたリクエストやジョブを終わらせますが、アプリは動き続けます。リクエストにはエラーが返され、ジョブは失敗したほかのジョブと同じように再試行されます。キューのジョブを取り出す部分のように、アプリに欠かせない部分が終わった場合だけ、アプリは最大 10 秒間でできることを済ませてコード 1 で終了し、Docker が再び起動します。ログには `panicked at` を含む行があり、エラーがコードのどこで起きたかを示します。`npm run doctor -- --logs` でその行を表示できます。

## トラブルシューティング

まず `npm run doctor` を実行してください。以下の問題のほとんどを、直し方とともに示します。

GitHub の issue や [oneuptime.com/support](https://oneuptime.com/support) で助けを求めるときは、`npm run doctor -- --bundle` が `oneuptime` フォルダーに書き出す一つのアーカイブ `oneuptime-support-<host>-<UTC time>.tar.gz` を添付してください。これには、doctor の出力、`docker compose ps`、`docker inspect` による各コンテナーの状態、各サービスのログの最後の 1,000 行、各シークレットの値を `[redacted]` に置き換えた `config.env`、OneUptime、Docker、イメージのバージョンが入り、OneUptime が応答する場合は、OneUptime 自身のサポートバンドルとチェックも入ります。OneUptime が停止している間も書き出され、読めるのは自分だけで、どこにも送られません: 自分で添付します。それでもログにはユーザーや監視対象の名前が含まれることがあるため、共有する前に内容を確認してください。

:::details npm start が OneUptime を起動する前に止まる
`npm start` は最初にサーバーを確認し、OneUptime の動作を妨げる問題があればそこで止まります。Docker やその Compose プラグインがない、Docker が動いていないかユーザーから使えない、別のプログラムがポートを使っている、`HOST` がどのブラウザーでも開けないアドレスになっている、といった場合です。✗ の付いた各行が、何を変えればよいかを示します。それを直してから、もう一度 `npm start` を実行します。チェックがサーバーについて誤っている場合は、チェックなしで起動します:

```bash
ONEUPTIME_SKIP_PREFLIGHT=true npm start
```
:::

:::details npm start を実行すると Docker が "permission denied" と表示する
ユーザーが Docker デーモンにアクセスできません。ユーザーを `docker` グループに追加し、サインアウトしてからサインインし直します:

```bash
sudo usermod -aG docker $USER
```
:::

:::details ポート 80 または 443 が使用中で ingress が起動できない
サーバー上の別のプログラム (多くの場合は Web サーバー) がポートを使っています。`npm start` は何かを起動する前にポートを確認し、ポートを使っているのが Docker のコンテナーならその名前を表示します。そのプログラムを停止するか、ingress を別のポートに移し、 [独自のリバースプロキシを使う](#独自のリバースプロキシを使う) の説明どおりにそのプログラムを OneUptime の前に置きます。
:::

:::details npm start が "Maximum retries reached" で終了する
このように終了すると、`npm start` は doctor を実行し、見つけたものをメッセージの下に表示します: 準備ができていないサービス、そのログの最後の行、そして直し方です。もう一度実行するには、`oneuptime` フォルダーで:

```bash
npm run doctor
```

`npm start` の最後のチェックが、OneUptime が応答する前にあきらめました。イメージのダウンロードとデータベースの作成が進む最初の起動では、チェックの待ち時間より長くかかることがあります。データベースのマイグレーションが実行されるアップグレードも同様です: アプリのログは、どのマイグレーションが実行中かを、長くかかっている間は 30 秒ごとに示し、ロックを待っているかどうかも示します。OneUptime を再起動すると進行中のマイグレーションはロールバックされ、次の起動でもう一度実行されるため、終わるまで待ってください。何が動いているかを確認し、ログを読みます:

```bash
npm run ps
npm run logs
```

すべてのコンテナーが動いたら、`npm run status-check` でもう一度チェックします。このチェックは、`ONEUPTIME_HTTP_PORT` が ingress を公開しているアドレスとポート (例: `127.0.0.1:8080`) で、サーバー上のブラウザーと同じようにホスト名 `localhost` を使って ingress を確認します。`PROVISION_SSL=true` のときは、`STATUS_PAGE_HTTPS_PORT` が ingress を公開しているところで、`HOST` も HTTPS で確認します。
:::

:::details ブラウザーに "このアドレスでは OneUptime が設定されていません" と表示される
`HOST` とは別のアドレスで OneUptime を開いています。たとえば `HOST` がまだ `localhost` のまま、サーバーの IP アドレスで開いた場合です。ページには開いたアドレス用の `HOST` の行と、それをコピーするボタンが表示されます。その行を `config.env` に書き、`npm start` を実行してください。`HOST` のアドレスで開いたのに、プロキシがアドレスを渡していないとページに表示される場合は、ブラウザーが要求したホスト名をそのまま渡すようにプロキシを設定します。Caddy は既定でそうします。Nginx では `proxy_set_header Host $host;`、Apache では `ProxyPreserveHost On` を使います。
:::

:::details 一部のページは表示されるが、ライブ更新やアップロードが失敗する
`HOST` のアドレスで OneUptime を開いてください。ingress はホスト名でリクエストをルーティングします。アプリケーション全体に到達するのは `HOST` と `localhost` だけで、サーバーの IP アドレスなどそれ以外の名前はステータスページのドメインとして扱われます。`HOST` を実際に使う名前に設定し、`npm start` を実行してください。
:::

:::details サインアップやサインインが "Page not found" で失敗する
サインアップページは表示されますが、サインアップは `Page not found - /identity/signup`、サインインは `Page not found - /identity/login` で失敗します。リクエストが `HOST` 以外のホスト名で OneUptime に届いたため、ingress はそれをステータスページのカスタムドメインとしてルーティングしました。そこでは OneUptime 自体のサインアップとサインインは提供されません。次の両方を確認してください:

- `HOST` が、利用者が開くアドレスになっていること。ポートを使う場合は `oneuptime.example.com:8080` のようにポートも含めます。変更したら `npm start` を実行してください。
- OneUptime の前段のプロキシが、ブラウザーが要求したホスト名をそのまま渡していること。Caddy は既定でそうします。Nginx では [独自のリバースプロキシを使う](#独自のリバースプロキシを使う) のとおり `proxy_set_header Host $host;`、Apache では `ProxyPreserveHost On` を使います。
:::

:::details PROVISION_SSL を設定したあと、ブラウザーが証明書について警告する
Let's Encrypt が証明書を発行するまで、ingress は一時的な自己署名証明書を提供します。数分たっても警告が消えない場合は、次を確認します:

- `HOST` が IP アドレスや `localhost` ではなく、ドメイン名であること。
- ドメインの DNS レコードがこのサーバーを指していること。
- Let's Encrypt がドメインを検証できるよう、ポート 80 にインターネットから到達できること。

注文が失敗すると、アプリは `CoreSSL:EnsurePrimaryHostCertificate` で始まるエラーをログに記録し、同じ行に Let's Encrypt 自身が示す理由と対処が続きます:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details ingress のポートを移したあと、同梱のプローブが切断済みと表示される
Admin Dashboard は **設定 > 全プロジェクトで共有 > グローバルプローブ** でプローブを表示します。プローブは `GLOBAL_PROBE_1_ONEUPTIME_URL` で OneUptime に到達し、その値はデフォルトで `http://localhost` (ポート 80) です。これが `localhost` を指している間は、`npm start` が ingress のポートに合わせて移します。別のアドレスに設定した場合や、Docker CLI で OneUptime を起動した場合は、これを ingress の新しいポート (例: `http://localhost:8080`) に設定してから OneUptime を再起動します。
:::

:::details OneUptime のヘルスに PostgreSQL のクエリがロックを待っていると表示される
**OneUptime のヘルス** は、ロックを 30 秒より長く待っているクエリを数え、ロックを保持しているセッションを示します: `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)` のように、そのプロセス ID、アプリケーション、ユーザー、アドレス、状態です。このような待ちが五つあれば直すべきもので、5 分より長く待っているものは確認する価値があります。OneUptime 自身のアドバイザリーロックの待ちは数えられません: 別のレプリカがマイグレーションを実行している間、レプリカはそのロックを待ち、プロジェクトの上限に抑えられた書き込みは意図的に順番を待つためです。

よくある原因は、`BEGIN` の後に開いたままの `psql` のように、トランザクションの中に残されたセッションです。検出結果が示すプロセス ID でそのセッションを終了します。開いているトランザクションはロールバックされます:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

マイグレーションを実行しているセッションは決して終了しないでください: ロックを保持しているセッションが OneUptime のマイグレーションを実行している場合は検出結果がそう示し、それが終わればクエリは続行します。
:::

:::details OneUptime のヘルスに PostgreSQL のトランザクションが何時間も開いていると表示される
OneUptime 自身のセッションは、トランザクションを長く開いたままにできません。データベースのほかのクライアントはできます: `BEGIN` の後に開いたままの `psql`、長い `pg_dump`、レポートツール、誰もコミットしなかったプリペアドトランザクション、またはスタンバイやコンシューマーが遅れたレプリケーションスロットです。vacuum は、そのようなトランザクションからまだ見える可能性のある行を削除できないため、テーブルとそのインデックスが大きくなり、クエリが遅くなります。

**OneUptime のヘルス** は、トランザクションを一時間より長く開いたままにしているものを示します: プロセス ID、アプリケーション、ユーザー、アドレス、状態を伴うセッション、gid を伴うプリペアドトランザクション、またはレプリケーションスロットです。6 時間を過ぎるか、vacuum を 1 億を超えるトランザクション ID 分遅らせると、直すべきものになります。`npm run backup` の `pg_dump` のようなバックアップや復元は、そうだと示されます: 止まっていない限り、終わるまで待ってください。OneUptime のマイグレーションを実行しているセッションは決して終了しないでください。

検出結果が示すプロセス ID でセッションを終了します。開いているトランザクションはロールバックされます:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

OneUptime のヘルスは、不要な行が百万を超え、有効な行の五分の一を超えているのに、vacuum が一日掃除していないテーブルも示します。vacuum を妨げるものがなくなったら、検出結果が示すテーブルを vacuum します:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

再び起きる場合は、PostgreSQL とそのテーブルで autovacuum がオンになっているか確認してください。
:::

:::details OneUptime のヘルスに PostgreSQL、ClickHouse、Valkey が応答しないと表示される
**OneUptime のヘルス** は、エラーの最初の行とともに理由を示します: 接続が拒否された、ホスト名が解決できない、TLS が失敗した、認証が失敗した、データベースが存在しない、データストアが許可するクライアント数に達している、まだ起動中である、またはディスクに書き込めない、です。直し方は、PostgreSQL のパスワードが間違っている場合の `DATABASE_PASSWORD` のように、変更すべき `config.env` の設定と、その後の `npm start` を示します。エラーに含まれるパスワードや接続文字列が表示されることはありません。

PostgreSQL が応答していても、OneUptime のクエリが失敗することがあります: OneUptime 自身のプールのすべての接続が遅いクエリやブロックされたクエリに占有されているため、各クエリは接続を待って失敗します。そのとき OneUptime のヘルスは、プールの外で独自の接続を一つ開き、PostgreSQL は応答しているがプールが満杯であると示します。PostgreSQL のロック待ちと長いトランザクションの検出結果が、妨げになっているセッションを示します: まずそれらを終了してください。確認の開始時にも終了時にも満杯で、クエリが待っていたプールは、クエリがまだ通っていても確認する価値があります。

各コンテナーのプールは `DATABASE_MAX_OPEN_CONNECTIONS` 個の接続 (既定で 50) を持ちます。OneUptime にもっと必要な場合は、すべてのコンテナーのプールが収まるよう PostgreSQL の `max_connections` (`POSTGRES_MAX_CONNECTIONS`、既定で 500) の範囲内で、`config.env` でこれを引き上げてから、`npm start` を実行します。
:::

:::details PostgreSQL のディスクがいっぱいになりつつある
同梱の PostgreSQL は、データをサーバー自身のディスク上の `postgres` ボリュームに保持し、そのディスクは ClickHouse のディスクのチェックがすでに見ています。PostgreSQL が専用のディスクを持つ場合は、`config.env` で `POSTGRES_VOLUME_SIZE_BYTES` をそのサイズ (`500G`、`500Gi`、またはバイト数) に設定して `npm start` を実行します: すると **OneUptime のヘルス** が、すべてのデータベースと WAL を数えて、どれだけ埋まっているかを示し、使用率 80% からは確認する価値があるもの、90% からは直すべきものとし、**ヘルス > 容量** もマスター管理者にメールを送ります。ディスクを拡張したら、もう一度設定してください。

何も使っていないレプリケーションスロット (削除されたスタンバイや、止まったバックアップツールや変更データキャプチャツールのもの) は、最後に使われて以降のすべての WAL セグメントを保持します。OneUptime のヘルスは、1 GB より多くを保持しているスロットを、それを削除するコマンドとともに示します。何もそれを必要としなくなったときだけ削除してください:

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

ディスクがいっぱいのために PostgreSQL が書き込みを拒否すると、サイズが設定されているかどうかにかかわらず、OneUptime のヘルスは最後の拒否から 10 分間そう示し、PostgreSQL が応答しなくなると、ディスクが原因で止まったことを示します。
:::

:::details 一つのサービスの DEBUG 行が必要な場合
Admin Dashboard で **OneUptime のヘルス > 診断ログ** を開き、一つのサービスのログレベルを上げます: アプリ、ワーカー (クリティカルワーカーも一緒に)、テレメトリライター、グローバルプローブ、またはグローバル Runner です。レベルと期間を選びます: 15 分、1 時間、または 4 時間です。何も再起動しないため、デバッグしている状態はそのまま残ります。アプリ、ワーカー、テレメトリライターは 10 秒以内にそのレベルでログを出力し、同梱のプローブとグローバル Runner は次のチェックインから、一分以内に出力します。どれも時間が来るか、**今すぐ LOG_LEVEL に戻す** を選ぶと、自動的に `LOG_LEVEL` に戻ります。**ヘルスログ** には、誰がどのレベルに上げ、いつ戻ったかが記録されます。DEBUG 行には機密データが含まれることがあるため、レベルを上げるのは必要な間だけにしてください。

一つのサービスを独自のレベルに保つには、`config.env` でその変数を設定して `npm start` を実行します: `APP_LOG_LEVEL`、`GLOBAL_PROBE_1_LOG_LEVEL`、`GLOBAL_PROBE_2_LOG_LEVEL`、`GLOBAL_RUNNER_LOG_LEVEL`、そして `docker-compose.scale.yml` では `WORKER_LOG_LEVEL`、`CRITICAL_WORKER_LOG_LEVEL`、`TELEMETRY_WRITER_LOG_LEVEL` です。空の場合、それぞれ `LOG_LEVEL` に従います。
:::

:::details エラーメッセージに参照が示される
`1a2b3c4d` のような参照は、失敗したリクエストの ID の先頭で、そのリクエストに対する OneUptime の応答は、`X-Request-Id` ヘッダーで ID 全体を示します。ingress とアプリはどちらも、そのリクエストの行に ID を書き込みます: ingress はアクセスログの行の末尾に `req=` と ID として、アプリは応答中に書き込む各行の時刻とレベルの後に `[ref 1a2b3c4d]` として書き込みます。失敗したリクエストについては、アプリはさらに、どのリクエストで何が問題だったかを示す行を書き込むため、両方のログで参照を検索すると、何がなぜ失敗したかがわかります:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i 1a2b3c4d
```

`LOG_FORMAT=json` では、アプリの各行は参照を `reference` フィールドに、ID 全体を `requestId` に持ちます。

OneUptime の前段のプロキシは、自身のログが同じリクエストを示すよう、`X-Request-Id` で独自の ID を送れます。OneUptime は、UUID のように、八桁の十六進数で始まり、最大 120 文字の英字、数字、ドット、ダッシュ、アンダースコア、コロンが続く ID はそのまま使い、それ以外の ID は独自の ID に置き換えます。
:::

## 次のステップ

:::cards
- [サーバーのセットアップを完了する](/docs/installation/self-hosting-guide#サーバーのセットアップを完了する): メール、次に SMS と電話。それぞれテスト付きです。
- [クイックスタート](/docs/introduction/quickstart): 最初のモニター、オンコールポリシー、ステータスページ。
- [OneUptime のアップグレード](/docs/installation/upgrading): 各メジャーバージョンで必要な作業。
- [セルフホストのアーキテクチャ](/docs/self-hosted/architecture): コンポーネントの組み合わさり方。
:::
