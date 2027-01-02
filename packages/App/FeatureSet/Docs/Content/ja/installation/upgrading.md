# アップグレード

セルフホスト版の OneUptime インストール（Docker Compose、または Kubernetes と Helm）を新しいバージョンにアップグレードします。以下の手順に従い、現在実行しているバージョンから移行先のバージョンまでの各メジャーバージョンのノートを読んでください。

:::cards
- [アップグレードの方法](#アップグレードの方法): Docker Compose と Kubernetes の手順。
- [各バージョンのノート](#バージョンごとのノートを見つける): 各メジャーバージョンで必要な作業の一覧。
- [Community Edition と Enterprise Edition のイメージ](#community-edition-と-enterprise-edition-のイメージ): 14 以降に実行するイメージ。
- [OneUptime 18 → 19 へのアップグレード](#oneuptime-18-19-へのアップグレード): 最新のメジャーバージョン。
:::

## アップグレードの方法

次の 3 つのルールを守れば、アップグレードを安全に行えます。

- **メジャーバージョンは 1 つずつアップグレードします**（例: 6 → 7 → 8）。メジャーバージョンを飛ばさないでください。
- **マイナーリリースとパッチリリースは自由に飛ばせます**（例: 8.1 → 8.4）。ただし、そのリリースノートに従ってください。
- **アップグレードの前には毎回バックアップを取り**、[それを復元できることを確認してください](/docs/installation/disaster-recovery#復元のリハーサル)。

```mermaid title="メジャーバージョンを 1 つずつ"
flowchart TB
    Find["現在のバージョンを<br/>確認する"] --> Backup["データを<br/>バックアップする"]
    Backup --> Read["次のバージョンの<br/>ノートを読む"]
    Read --> Upgrade["そのバージョンに<br/>アップグレードする"]
    Upgrade --> Check["新しいバージョンを<br/>確認する"]
    Check --> Target{"目標のバージョンに<br/>到達したか"}
    Target -->|いいえ| Backup
    Target -->|はい| Done["完了"]
```

:::steps
### 現在のバージョンを確認する

マスター管理者として管理者ダッシュボードのヘッダーにあるエディションラベルを開きます。 **このインストール** に実行中のバージョンが表示されます。インスタンスは `/version` でもバージョンを返します。

```bash
curl http://localhost/version
```

`http://localhost` はインスタンスのアドレスに置き換えてください。応答は `{"version":"14.0.22","commit":"..."}` のような JSON です。

### データをバックアップする

PostgreSQL をバックアップし、ClickHouse のテレメトリが必要な場合は ClickHouse もバックアップします。Docker Compose の場合は [バックアップと復元](/docs/installation/docker-compose#バックアップと復元) を参照してください。Kubernetes では、ボリュームのスナップショットか、チャートの CloudNativePG バックアップを使います。

### 次のメジャーバージョンのノートを読む

ノートは [下の表](#バージョンごとのノートを見つける) にあります。アップグレードの前に、ノートで求められている作業を行ってください。Helm の値の名前変更など、一部の手順は先に行う必要があります。

マイナーリリースにも破壊的な変更が含まれます: 実行中のリリースと移行先のリリースの間にあるものを OneUptime がどこに一覧表示するかは、[リリース間の破壊的な変更](#リリース間の破壊的な変更) を参照してください。

### アップグレードを実行する

:::tabs
@tab Docker Compose
```bash
git checkout release
npm run update
```
`npm run update` は、既存の設定を変更せずに新しい設定を `config.env` に追加します。追加する設定はそれぞれ、それを説明する `config.example.env` のコメントの下に置かれ、その名前が表示されます。新しいイメージを取得して新しいリリースを起動します。実行中のリリースは、新しいリリースの準備ができるまで応答し続けます。実行中のバージョンを確認した後で、このフォルダーのファイルも更新します。更新がメジャーバージョンを飛ばすことになる場合は、何かを変更する前に止まり、各メジャーバージョンを順に適用するコマンドを表示します。取得に失敗したときは、Docker のエラーの下にそのことを示します: 実行していたリリースはそのまま動き続け、このフォルダーのファイルと `config.env` はすでに新しいリリースのものです。Docker がイメージを取得できるようになったら、`npm run update` をもう一度実行してください。 18.1.0 より前のリリースでは、`npm run update` はメジャーバージョンが飛ばされるかどうかを確認しませんでした（14.0.89 より前は、`config.env` をマージせずに `git pull` を実行し、最新のリリースを起動していました）。そのため、先に `git pull` を実行して新しいリリースの確認機能を使い、メジャーバージョンを一つずつアップグレードしてください。
@tab Kubernetes
```bash
helm repo update
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
リリース名と値ファイルは自分のものを使ってください。チャートは、新しい Pod がトラフィックを処理する前に、専用の Job でデータベースのマイグレーションを実行します。`helm upgrade` はメジャーバージョンを飛ばすアップグレードを拒否し、マイグレーションの Job も同様に拒否します。各メジャーバージョンの最新のチャートを `--version` で順に適用してください。それでも飛ばす場合は、確認済みのバックアップを用意したうえで、そのアップグレードに限り `migrate.allowMajorSkip: true` を設定してください。
:::

### 新しいバージョンを確認する

Docker Compose では、`npm run update` は **OneUptime is up!** と表示して終了します。Kubernetes では、すべての Pod が `Running` になり準備完了になるまで待ちます。

```bash
kubectl get pods -n <namespace>
```

その後、最初の手順と同じようにバージョンをもう一度確認します。まだ目標のバージョンに達していない場合は、[データをバックアップする](#データをバックアップする) に戻って次のメジャーバージョンに進みます。

後で古いバージョンが再び動いた場合 (ロールバックや、`config.env` に残った古い `APP_TAG` など)、**管理者ダッシュボード → OneUptime のヘルス** に、新しいバージョンがデータベースを移行したことが表示されます。古いバージョンが知らない移行の数と、新しいバージョンが記録していれば、どのバージョンがいつから動いていたかが分かります。リリースノートでそのロールバックが安全とされていれば、何もする必要はありません。そうでなければ、新しいバージョンをもう一度動かすか、アップグレード前に取ったバックアップを復元してください。
:::

### マイグレーションをもう一度実行する

新しいバージョンは、マイグレーションでデータベースを最新の状態にします。マイグレーションが失敗したり終わらなかったりすると、 **管理者ダッシュボード → OneUptime のヘルス** にエラーとともにそう表示されます。エラーが示すものを直してから、マイグレーションをもう一度実行します:

:::tabs
@tab Docker Compose
`npm start` は、新しいバージョンが起動する前にマイグレーションを実行します。失敗したものがあると、そのエラーを表示して止まり、それまで実行していたバージョンが応答し続けます: エラーが示すものを修正してから、`npm start` をもう一度実行します。それまで何も応答していなかった場合は、アプリが起動時にマイグレーションを実行します。ログを読んでから、OneUptime を再起動します:
```bash
npm run logs -- app
npm stop
npm start
```
@tab Kubernetes
チャートの Job がマイグレーションを `helm upgrade` ごとに一度実行するため、Pod を再起動してもマイグレーションはもう一度実行されません。Job のログを読み、Job を削除してから、リリースが使っている値とチャートのバージョンで、リリースをもう一度アップグレードします:
```bash
kubectl logs -n <namespace> -l app=<release>-migrate --prefix --tail=-1
kubectl delete job -n <namespace> -l app=<release>-migrate
helm upgrade <release> oneuptime/oneuptime -n <namespace> --version <chart version> --reset-then-reuse-values
```
`helm list -n <namespace>` には、リリースとそのチャートが、バージョン `18.4.0` なら `oneuptime-18.4.0` のように表示されます。Argo CD では、Job を削除して同期します。`migrate.enabled: false` の場合は Pod が起動時にマイグレーションを実行するため、代わりに Pod を再起動します。
:::

### 1 つのコマンドでアップグレードする

Docker Compose では、`npm run upgrade` がアップグレード全体をステップごとに実行し、最初に失敗したステップで止まって、何をそのままにしたかを表示します:

1. **何かを変更する前にチェックします**: 実行中のバージョンと移行先のバージョン、メジャーバージョンの飛ばし、新しいイメージを置くディスクの空き容量、両バージョン間の破壊的な変更 (ターミナルでは、続けるかどうかを尋ねます)、そして `npm run doctor` です。`npm run doctor` が直すべきとするものは、どれもその名前を示してアップグレードを止めます。見つかったものを残したままアップグレードするには、`ONEUPTIME_UPGRADE_ACCEPT_FINDINGS=true npm run upgrade` を実行します。新しいバージョンが適用するデータベースマイグレーションの数も表示します。
2. **PostgreSQL をバックアップします**: Enterprise Edition のバックアップを設定している場合は、 [アップグレードの前に取るバックアップ](#アップグレードの前に取るバックアップ) のとおり、実行中のアプリがバックアップを取ります。そうでなければ `npm run backup` が実行されます。`ONEUPTIME_SKIP_BACKUP=true` でバックアップを省けます。
3. **このフォルダーを新しいバージョンに移します**。`npm run update` と同じように行い、新しいイメージを取得するか、`ONEUPTIME_UPDATE_BUNDLE` が指定するリリースバンドルからイメージを読み込みます。
4. **新しいバージョンのマイグレーションを適用します**。専用のコンテナーで実行し、その間も実行中のバージョンが、ステータスページも含めて応答し続けます。
5. **実行中のバージョンと並べて新しいバージョンを起動します。** 新しいバージョンの準備ができると入れ替わり、古いバージョンが停止し、`npm start` が起動したものをチェックします。その間、Docker が ingress を置き換える約 2 秒間、OneUptime は応答しません。新しいバージョンの準備ができない場合は、古いバージョンが応答し続け、アップグレードは止まって理由を示します。
6. **もう一度 `npm run doctor` を実行します**。アップグレード以降に現れたものと消えたもの、そして直すべきものが新しいバージョンとともに現れた場合は、戻す方法 (`npm run rollback`) を表示します。

```bash
npm run upgrade
```

`npm run update` と、`docker compose pull` に続く `npm start` も、引き続き使えます。新しいバージョンは同じ方法で起動します。2 つ目のアプリには、約 1 分間、512 MB の空きメモリが必要です。それより少ない場合は `npm start` がそのことを示し、古いバージョンが先に停止して、新しいバージョンの準備ができるまで OneUptime は応答しません。

### アップグレードのレポート

どの方法で実行したかにかかわらず、各アップグレードは、新しいバージョンが起動した 15 分後に **管理者ダッシュボード → OneUptime のヘルス → ヘルスログ** にレポートを残します。レポートには、移行元と移行先のバージョンと、かかった時間 (アップグレード前に取ったバックアップ、またはマイグレーションの開始から、新しいバージョンの起動まで) が示されます。新しいバージョンが適用したデータベースマイグレーションと、アップグレード以降に現れたり消えたりした OneUptime のヘルスの検出事項も一覧表示されます。マスター管理者にはメールでも届きます。古いバージョンに戻したときもレポートが残ります。

### バージョンごとのノートを見つける

| アップグレード | 必要な作業 |
| --- | --- |
| [18 → 19](#oneuptime-18-19-へのアップグレード) | 合成モニターをチェックする自前のプローブの横で browser runner を起動し、自前の connection pooler が prepared statement を保持することを確かめ、Kubernetes のバックアップが報告に使うコマンドを変更し、プローブを新しい名前で通します。プローブに渡すファイルを、そのユーザーが読めるようにします。1 日の取り込み予算をテレメトリ使用量と比べます。 |
| [17 → 18](#oneuptime-17-18-へのアップグレード) | ネットワーク内のアプリの合成モニターを実行するプローブが、プライベートアドレスに到達できるようにします。メールアドレスが確認されていないと言う OpenID Connect プロバイダーを変更します。Runbook、コードリポジトリ、Runner、プロジェクトのシークレットに書き込む API キー、Terraform の構成、ワークフローに、今後それらの書き込みに必要な権限を付与します。 |
| [16 → 17](#oneuptime-16-17-へのアップグレード) | API スクリプトでは、行を移動するときは `order` を書き込まずに移動リクエストを使い、リストの途中に行を追加するときは、行を作成してから移動します。Terraform と OpenTofu は変更不要です。 |
| [15 → 16](#oneuptime-15-16-へのアップグレード) | Terraform プロバイダーをサーバーと一緒にアップグレードし、16 が返さなくなった SCIM ベアラートークン、Webhook のアドレス、SNMP の認証情報を API の読み取りから外します。Runner を更新します。15 のサーバーはすべて早めに置き換え、ロールバックは 1 日以内に限ります。 |
| [14 → 15](#oneuptime-14-15-へのアップグレード) | 管理者ダッシュボードでマスター API キーを確認している場合は、先にコピーします。Terraform プロバイダーをサーバーと一緒にアップグレードし、15 が返さなくなった認証情報を API の読み取りから外します。プロキシの背後では、プロキシが ID プロバイダー、カレンダー、MCP サーバー、バックアップストレージに到達できるようにします。プレーンテキストを受け取る受信リクエスト モニターを確認します。14 のサーバーはすべて早めに置き換えます。 |
| [13 → 14](#oneuptime-13-14-へのアップグレード) | エディションを選びます。`IS_ENTERPRISE_EDITION=true` を設定している Docker Compose のインストールは `APP_TAG=enterprise-release` に切り替えます。Enterprise Edition ではライセンスを有効化します。IPv6 の Ping、Port、SSL モニターを保存し直します。AI コード修正はグローバル Runner に移ります。グローバル Runner をオンのままにし、Helm では `runner.keda` を `globalRunner.keda` に移します。 |
| [12 → 13](#oneuptime-12-13-へのアップグレード) | 通常は何もありません。Redis は Valkey に置き換わり、古い設定名も引き続き使えます。Docker Compose を手動で実行していますか？ `--remove-orphans` を追加してください。独自のキャッシュを使っていますか？ [独自のキャッシュを運用している場合](#独自のキャッシュを運用している場合) を読んでください。 |
| [11 → 12](#oneuptime-11-12-へのアップグレード) | Runbook Agent を Runner として再デプロイします。Docker Compose では `ONEUPTIME_RUNNER_KEY` を設定します。Helm では `aiAgent:` を `runner:` に名前変更します。API キーに直接付与されていた Runner の権限を付与し直します。 |
| [10 → 11](#oneuptime-10-11-へのアップグレード) | SCIM とチームのコンプライアンス設定には Enterprise Edition が必要です。テレメトリの履歴を残すには、アップグレードの前に古い ClickHouse テーブルの名前を変更します。 |
| [9 → 10](#oneuptime-9-10-へのアップグレード) | 何もありません。 |
| [8 → 9](#oneuptime-8-9-へのアップグレード) | Helm では、値から `oneuptimeIngress` の上書きを削除します。 |
| [7 → 8](#oneuptime-7-8-へのアップグレード) | Helm では、Postgres、Redis、ClickHouse の新しい値の構造に移行します。先にバックアップを取ってください。 |

### リリース間の破壊的な変更

破壊的な変更は、メジャーバージョンだけでなく、マイナーリリースにも含まれることがあります。各リリースのノートは Breaking changes の下にそれらを挙げ、それぞれの見出しが何をすべきかを示します。アップグレードする前に、実行中のリリースと移行先のリリースの間にあるものを読んでください。OneUptime は、新しいリリースから順にそれらを一覧表示します:

| 場所 | タイミング | 読み取る元 |
| --- | --- | --- |
| `npm run update` | 何かをバックアップする前、イメージを取得する前、このフォルダーのファイルを移動する前。ターミナルでは続行するかどうかを尋ね、`n` と答えると何も変更せずに止まります。ターミナルに誰もいない場合は続行します。 | 更新先のリリースに含まれる一覧 |
| 管理者ダッシュボードのエディションラベルと OneUptime のヘルス | 新しいリリースが出ている間 | 毎日の [アップデートの確認](/docs/self-hosted/update-checks) が読み取る、GitHub 上の各リリースのノート |

`npm run update` は GitHub への経路を必要としません。Helm でアップグレードする場合や、この一覧を表示しないリリースから更新する場合は、間にある各リリースのノートを [GitHub](https://github.com/OneUptime/oneuptime/releases) で読んでください。

### 既定値が変わった設定

`config.env` は `config.example.env` のコピーとして始まるため、インストールしたリリースの既定値を保持しています。後のリリースが意図的に既定値を変えると、`npm run update` は自分で設定した値をそのまま残し、古い既定値のままの設定についてはこの表のとおりにします。新しい既定値を設定するか、新しい既定値が OneUptime の動作を変える場合は、そう伝えて設定をそのままにします。どちらの場合も、設定、その古い値と新しい値、理由を表示します。変更した設定の上には、そう書いたコメントを書き込み、その設定を変更するのは一度だけです。どのリリースも出荷したことのない値は決して変更しません。`npm run doctor` は、古い既定値のままのすべての設定を一覧表示します。

| 設定 | 古い既定値 | 新しい既定値 | 理由 | `npm run update` の動作 |
| --- | --- | --- | --- | --- |
| `TELEMETRY_WAIT_FOR_ASYNC_INSERT` | `false`（18.0.0 まで） | `true` | ClickHouse は、テレメトリ、監査ログのエントリ、メトリクスを保存してから受信を確認するため、拒否された書き込みは失われずに再試行されます。 | 新しい既定値を設定する |
| `LOG_LEVEL` | `ERROR`（18.4.0 まで） | `INFO` | 保存できなかったテレメトリなど、OneUptime の警告もログに記録されます。 | 新しい既定値を設定する |
| `VAPID_SUBJECT` | `mailto:support@oneuptime.com`（18.4.0 まで） | 空 | 空の場合、ブラウザーの通知を配信するプッシュサービスには、連絡先としてサーバー自身のアドレス（`https://` と `HOST`）が渡されます。 | 新しい既定値を設定する |
| `DATABASE_BACKUP_PASSWORD`、`DATABASE_RESTORE_PASSWORD` | `${DATABASE_PASSWORD}`（18.0.0 まで） | 空 | 空の場合、`backup.sh` と `restore.sh` は `DATABASE_PASSWORD` を使います。 | 新しい既定値を設定する |
| `SESSION_REPLAY_ENABLED_BY_DEFAULT` | `true`（18.0.0 まで） | `false` | セッションリプレイは、オンにするまですべてのプロジェクトでオフになるため、録画が先に ClickHouse のディスクをいっぱいにすることはありません。 | そう伝えて、そのままにする |
| `DATABASE_BACKUP_DIRECTORY`、`DATABASE_RESTORE_DIRECTORY` | `/Backups`（18.0.0 まで） | `./Backups` | `./Backups` は `config.env` の隣にある `Backups` フォルダーで、サーバーのルートに `/Backups` フォルダーが存在しない限り、`/Backups` も同じ場所を指します。 | そう伝えて、そのままにする |
| `DATABASE_RESTORE_FILENAME` | `db-31.backup`（18.4.0 まで） | 空 | 空の場合、`npm run restore` は最新のバックアップを復元し、確認する前にその作成日時を表示します。 | 新しい既定値を設定する |
| `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`、`GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` | `4` と `1610612736`（18.4.0 まで） | 空 | `probe-1` は合成チェックをメモリの上限に合わせます。両方が空の間、メモリが 16 GB 未満のサーバーでは `npm start` がこの上限を与えます。 | そう伝えて、そのままにする |
| `GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_CONCURRENCY` | `4`（18.4.0 まで） | 空 | `probe-2` は合成チェックを与えられたメモリの上限に合わせ、上限がなければこれまでどおり動きます。 | 新しい既定値を設定する |
| `DATABASE_SSL_REJECT_UNAUTHORIZED` | `false`（18.4.0 まで） | `true` | TLS では、OneUptime は `DATABASE_SSL_CA` の CA か公開 CA が `DATABASE_HOST` に対して署名した証明書だけを受け入れます。 | 新しい既定値を設定する。ただし `config.env` が PostgreSQL への TLS を有効にしている場合は、そう伝えて、そのままにする |
| `VALKEY_HOST`、または以前の名前 `REDIS_HOST` | `valkey`（18.7.6 まで）、または `redis`（12.0.34 まで） | 空 | 空の場合、キャッシュと pub/sub は Valkey のコンテナーなしで、1 つのノードのプロセス内で動く。複数レプリカの高可用性には `COMPOSE_PROFILES=ha` と `VALKEY_HOST=valkey` を設定する。 | 新しい既定値を設定する。ただし `config.env` が Valkey を起動する高可用性またはスケール用の Compose プロファイルを使っている場合や、それを共有する別のサーバー上の層を指定している場合（`ONEUPTIME_TIERS_ON_OTHER_HOSTS`）は、そう伝えて、そのままにする。19.0.0 より前のリリースが動いている間は、そのリリースのキューのジョブがその Valkey にあるため、その更新ではそう伝えて、そのままにする |

スタンドアロン・クイックスタートには `npm run update` がありません: [そのアップデート](/docs/installation/docker-compose#クイックスタートをアップデートする) はファイルをもう一度ダウンロードし、それによって `.env` が指定していないすべての設定に新しい既定値が入りますが、事前には何も伝えません。そのため、`.env` で TLS 経由の自分の PostgreSQL に向けているクイックスタートが 18.4.0 より後のリリースを動かすと、OneUptime はデータベースの証明書を確認し、確認に通らなければ接続しません。アップデートの前に、公開 CA が署名したものでなければ、証明書に署名した CA を `.env` の `DATABASE_SSL_CA` に入れてください。または、そこで `DATABASE_SSL_REJECT_UNAUTHORIZED=false` を設定すると、これまでどおり確認せずに接続します。

古い既定値を残すには、`config.env` の `ONEUPTIME_KEEP_OLD_DEFAULTS` にその設定を指定します。二つ以上ならカンマで区切って `ONEUPTIME_KEEP_OLD_DEFAULTS=SESSION_REPLAY_ENABLED_BY_DEFAULT,LOG_LEVEL` のように書き、すべてを残すなら `true` を設定します。そうすると `npm run update` はそれらの設定をそのままにし、`npm run doctor` もそれらを一覧表示しなくなります。一回の更新に限ってすべてを残すには、`ONEUPTIME_KEEP_OLD_DEFAULTS=true npm run update` を実行します。

`TELEMETRY_WAIT_FOR_ASYNC_INSERT` を `false` にして OneUptime を実行している間は、残したかどうかにかかわらず、OneUptime のヘルスが警告します。Kubernetes では、値ファイルが省略したものにはチャートの既定値が適用されますが、18.1.0 より前のチャートからコピーした値ファイルには `telemetryWaitForAsyncInsert: false` が含まれています。これを `true` にするか削除してから、`helm upgrade` を実行してください。

### データストアのバージョン

OneUptime は、自分のものを指定しない限り、独自の PostgreSQL、ClickHouse、Valkey を実行します。リリースがそのどれかを別のバージョンに移すときは、そのリリースノートの冒頭に、古いバージョンと新しいバージョンとともにそう書かれています。イメージは `postgres`（CloudNativePG では `ghcr.io/cloudnative-pg/postgresql`）、`clickhouse/clickhouse-server`、そして 13.0.0 で `redis` に代わった `valkey/valkey` です。次のリリースがそれらを移しました:

| リリース | データストア | インストール | 移行前 | 移行後 |
| --- | --- | --- | --- | --- |
| 19.1.0 | ClickHouse | Docker Compose と Helm | `26.7.38.18` | `26.8.80.15` |
| 18.1.0 | PostgreSQL | Helm | `latest` | `15` |
| 18.1.0 | PostgreSQL | Helm と CloudNativePG | `latest` | `17` |
| 17.1.0 | ClickHouse | Docker Compose と Helm | `26.7` | `26.7.38.18` |
| 13.0.0 | Valkey | Docker Compose | `redis:7.0.12` | `valkey/valkey:9.1-alpine` |
| 13.0.0 | Valkey | Helm | `redis:alpine` | `valkey/valkey:9.1-alpine` |
| 11.6.1 | ClickHouse | Docker Compose | `25.7` | `26.7` |
| 11.6.1 | ClickHouse | Helm | `latest` | `26.7` |
| 11.0.2 | Redis | Helm | `redis:latest` | `redis:alpine` |
| 8.0.5438 | ClickHouse | Docker Compose | `23.7` | `25.7` |
| 8.0.5124 | PostgreSQL、ClickHouse、Redis | Helm | Bitnami のチャート | `latest` |
| 7.0.738 | PostgreSQL | Docker Compose | `latest` | `15` |
| 7.0.452 | ClickHouse | Docker Compose | `23.2` | `23.7` |
| 7.0.452 | Redis | Docker Compose | `redis:7.0.3` | `redis:7.0.12` |

Helm では、Altinity オペレーターの ClickHouse はチャート自身の ClickHouse と一緒に移ります。それを導入した 10.5.36 から 11.6.1 までは `latest` で動いていました。CloudNativePG も 10.5.36 で `latest` として導入されました。

移行が、アップグレードと戻すことにとって意味すること:

- PostgreSQL は、古いか新しいかを問わず、別のメジャーバージョンが作ったデータでは起動しません。メジャーバージョンを移すにはダンプと復元が必要で、どのリリースもそれを代わりに行わないため、そのような移行をまたいで戻すには、移行前のバックアップが必要です。Docker Compose は 7.0.738 から 15 を実行しています。
- ClickHouse は古い ClickHouse が書いたものを読めますが、古い ClickHouse は新しいものが書いたものを読めないことがあります。新しいバージョンへの移行をまたいで戻る場合（11.6.1 からそれより前のリリースへ戻る場合など）、アップグレード前の ClickHouse のバックアップが必要になることがあります。`26.7.38.18` から `26.7` に戻る場合は、同じバージョンの中にとどまります。`26.8.80.15` から `26.7.38.18` にも戻れます。古いほうは、新しいほうが書いたものをすべて読めます。
- Valkey が保持するのはレコードではなくキャッシュされた値と、19.0.0 より前のリリースではジョブのキューで、エンジンが変わると、 [OneUptime 12 → 13 へのアップグレード](#oneuptime-12-13-へのアップグレード) のとおり空の状態で起動します。古いエンジンに戻って失うのは、保持していたジョブだけです。

`npm run rollback` と `helm rollback` は、データストアのイメージもほかと一緒に戻すため、表の行をまたいで戻ると、新しいイメージが残したデータで古いイメージが起動します。

#### 18.1.0 より前の Helm の PostgreSQL

18.1.0 まで、チャートは `postgres:latest`（CloudNativePG では `ghcr.io/cloudnative-pg/postgresql:latest`）を実行していたため、インストールのデータは、インストールを始めたときに最新だった PostgreSQL の形式になっています。8.0.5124 以降で始めたインストールでは 17 以降です。18.1.0 は 15 を（CloudNativePG では 17 を）指定し、PostgreSQL は新しいメジャーバージョンが作ったデータでは起動しません。`latest` を実行していたインストールを 18.1.0 以降にアップグレードする前に、そのデータのメジャーバージョンを確認してください:

```bash
kubectl exec -n <namespace> my-oneuptime-postgresql-0 -c postgresql -- cat /var/lib/postgresql/data/data/PG_VERSION
```

`15` でない場合は、次のように、そのバージョンを値ファイルで指定し続けてください:

```yaml
postgresql:
  image:
    tag: "17"
```

先にアップグレードした場合、PostgreSQL の Pod は PostgreSQL が起動する前に `Init:Error` で止まり、`kubectl logs -n <namespace> my-oneuptime-postgresql-0 -c check-data-version` に設定すべきタグが示されます。そのタグを設定して、もう一度 `helm upgrade` を実行してください。データは何も変わりません。

CloudNativePG では、クラスターのプライマリの `psql` で `SHOW server_version;` を実行するとバージョンがわかり、`ghcr.io/cloudnative-pg/postgresql:18` のように `postgresOperator.cnpg.imageName` でそれを指定し続けられます。`helm upgrade` はそれより古いバージョンを拒否し、維持すべきイメージを示して、何も変更しません。

#### 自分のデータストア

OneUptime が自身のものの代わりに接続する外部の PostgreSQL、ClickHouse、Valkey（Helm では `externalPostgres`、`externalClickhouse`、`externalValkey`）は、OneUptime と一緒には移りません。表の最新の行が示すバージョンを実行してください。PostgreSQL 15 以降、ClickHouse `26.8.80.15` 以降の 26.8、Valkey 9.1、または [独自のキャッシュを運用している場合](#独自のキャッシュを運用している場合) で説明している Redis やマネージドキャッシュです。アップグレードが同梱のデータストアを移すときは、アップグレードの前に自分のものを移してください。

#### サポートされるバージョン

OneUptime のヘルスは、各データストアが実行していると伝えるバージョンを、OneUptime が動作するバージョンと比較します。OneUptime 自身のデータストアにも、独自のデータストアにも同じように行います:

| データストア | OneUptime が動作する最も古いバージョン | テスト済みの最も新しいバージョン | 新規インストールで実行するバージョン |
| --- | --- | --- | --- |
| PostgreSQL | 15 | 17 | 17 |
| ClickHouse | 26.7 | 26.8 | 26.8 |
| Valkey | 7.2 | 9.1 | 9.1 |

- 最も古いバージョンより古いバージョンは、直すべきものです: OneUptime のヘルスは、そのバージョンと、OneUptime が動作する最も古いバージョンを示します。
- バージョンのサポート終了日 (そのプロジェクトが修正を止める日) の六か月前から、OneUptime のヘルスはその日と移行先のバージョンを示して警告し、その日を過ぎても警告します。[PostgreSQL のバージョニングポリシー](https://www.postgresql.org/support/versioning/) のとおり、PostgreSQL 15 のサポート終了日は 2027 年 11 月 11 日、16 は 2028 年 11 月 9 日、17 は 2029 年 11 月 8 日です。ClickHouse は 2026 年 10 月 24 日に 26.7 の修正を終えました。修正の対象となるバージョンは、[ClickHouse のセキュリティポリシー](https://github.com/ClickHouse/ClickHouse/blob/master/SECURITY.md) に載っています。
- テスト済みの最も新しいバージョンより新しいバージョンは、知っておく価値はありますが、直すべきものではありません: 知られている限り、OneUptime はそのバージョンで動作します。

Valkey の代わりに Redis やマネージドのキャッシュを使っている場合、Valkey のバージョンは返されず、OneUptime のヘルスはそれについて何も示しません。

PostgreSQL を新しいメジャーバージョンに移すには、ダンプとリストアが必要です:

- Docker Compose では、[PostgreSQL を新しいメジャーバージョンに移す](/docs/installation/docker-compose#postgresql-を新しいメジャーバージョンに移す) のとおり、`npm run upgrade-postgres` が OneUptime 自身の PostgreSQL を 15 から 17 に移し、古いデータを残します。新規インストールは最初から 17 を実行します: `npm start` は、PostgreSQL が初めて起動する前に `config.env` に `POSTGRES_VERSION=17` を設定します。
- Kubernetes では、データのあるインストールのチャートの PostgreSQL は 15 のままです。PostgreSQL 17 はそのデータでは起動しないためです。`postgresOperator.cnpg.migrateFrom: standalone` で 17 を実行する CloudNativePG に移すと、ダンプとリストアでコピーされるため、メジャーバージョンをまたいでも移せます。[チャートのガイド](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) を参照してください。新規インストールでは、最初に起動する前に `postgresql.image.tag: "17"` を設定できます。
- 独自の PostgreSQL は、そのプロバイダーの説明どおりに移します。先にバックアップを取ってください。

独自の ClickHouse を 26.7 から 26.8 に移すには、先にバックアップを取り、26.7 が残したデータの上で 26.8 を起動します。レプリカは 1 つずつ移してください。ダンプもリストアも必要ありません。戻る必要があるときは、そのデータの上で 26.7 が再び起動します。

### リリースチャネル

OneUptime は頻繁にリリースし、マイナーリリースにも破壊的な変更が含まれることがあります。インストールが従うチャネルを選んでください:

| チャネル | 実行するもの | Docker Compose | Kubernetes |
| --- | --- | --- | --- |
| `release` | すべてのリリースを、出たらすぐに。既定です。 | `APP_TAG=release` または `enterprise-release` | 最新のチャート |
| `stable` | 公開から一週間が経過し、修正リリースが出ていない最新のリリース。更新は少なく、どれも実績があります。 | `APP_TAG=stable` または `enterprise-stable` | 最新の stable リリースのチャートと `updateCheck.channel: stable` |

stable チャネルは一日に一回、公開から 7 日が経過し、同じメジャーバージョンとマイナーバージョンの修正リリースが出ていない最新のリリースに移ります。メジャーバージョンを飛ばすことはなく、新しいメジャーバージョンに移るのは、そのバージョンで必要な作業をこのページのノートが示してからです。そのとき、そのリリースの [GitHub](https://github.com/OneUptime/oneuptime/releases) 上のノートは "Stable channel" で始まり、`stable` ブランチと、イメージの `stable` タグと `enterprise-stable` タグがそのリリースを指します。`release` は最新のリリースのままで、`APP_TAG=18.3.0` のように固定したバージョンはそのままです。

- Docker Compose では、`config.env` で `APP_TAG=stable` を設定してから `npm run update` を実行します。このフォルダーを `stable` ブランチに移し、`APP_TAG=release` で `release` に従うのと同じように、以後はそのブランチに従います。実行中のリリースが最新の stable リリースより新しい場合は、何も変更する前に止まります: stable チャネルが実行中のリリースを追い越すまで、`APP_TAG` を実行中のリリースに設定してください。
- Kubernetes では、`helm upgrade my-oneuptime oneuptime/oneuptime --version <stable release> -f values.yaml` で最新の stable リリースのチャート (バージョンはリリースと同じです) にアップグレードし、値ファイルで `updateCheck.channel: stable` を設定します。

stable チャネルでは、[アップデートの確認](/docs/self-hosted/update-checks) は stable リリースだけを提示し、エディションラベルとフッターのバッジは、インストールが stable チャネルに従っていることを示します。

### ロールバック

アップグレード前に実行していたリリースに戻ると、OneUptime のコードは戻りますが、データは戻りません。データベースのマイグレーションが逆方向に実行されることはありません。古いリリースは、新しいリリースが残したままのデータベース、つまり新しいスキーマとアップグレード以降に書き込まれたすべてのものの上で動きます。スキーマのマイグレーションは、一つ前のメジャーバージョンのリリースがそれが作るスキーマで動き続けられるように書かれており、`npm run rollback` は、何かを変更する前に、戻る先のリリース以降のマイグレーションを読みます。古いリリースが新しいデータベースで動けない場合は、代わりにアップグレード前に取ったバックアップを復元してください。そのバックアップ以降に書き込まれたものは失われます。いくつかのメジャーバージョンのノートには、それをまたいで戻るのにほかに何が必要かが書かれており、 [メジャーバージョンをまたいで戻す](#メジャーバージョンをまたいで戻す) に一覧があります。戻すと、PostgreSQL、ClickHouse、Valkey も古いリリースのイメージに戻ります。そのうちどの移行が同じデータのまま戻れるかは、 [データストアのバージョン](#データストアのバージョン) を参照してください。19.0.0 より前のリリースは、進行中だったものすべてを引き継ぐわけではありません。何が取り残されるかは [19.0.0 より前のリリースに戻す](#1900-より前のリリースに戻す) を参照してください。

| インストール | 実行するもの | 残るもの | 代わりに復元するとき |
| --- | --- | --- | --- |
| Docker Compose | `npm run rollback` | データベース（新しいスキーマと、アップグレード以降に書き込まれたもの）。値を含む `config.env` と、ClickHouse のテレメトリ。 | `npm run rollback` が止まって古いリリースが作ったバックアップを示したとき、またはメジャーバージョンのノートにそう書かれているとき: `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback` |
| Helm を使う Kubernetes | `helm rollback my-oneuptime` | 新しいリリースのマイグレーションの Job が残したままのデータベースと、すべての永続ボリューム。 | メジャーバージョンのノートにそう書かれているとき: アップグレード前に取ったボリュームスナップショットまたは PostgreSQL のバックアップを復元します。 |
| Helm と CloudNativePG を使う Kubernetes | `helm rollback my-oneuptime` | CloudNativePG のクラスターとそのデータ。チャートがその `Cluster` を削除することはありません。 | メジャーバージョンのノートにそう書かれているとき: CloudNativePG はボリュームスナップショットを、そこから始まる新しいクラスターとして復元します（`bootstrap.recovery`）。 |

次のものをまだ知らないリリースは、それらを異なる形で扱います。戻す前に対応してください。

- **1 つのオンコールスケジュールだけのオーバーライド**は、19.1.0 より前のリリースではすべてのポリシーとすべてのスケジュールに適用されます。代理の人が、不在の人へのすべての呼び出しを受け取り、代理の人がいないままスキップされる人は、オーバーライドが終わるまでまったく呼び出されません。各スケジュールの **オーバーライド** で、まだ終わっていないものを削除し、引き続き必要なものは代わりにポリシーに追加してください。
- **要約を待っている SMS と電話**は、 **オンコール → 設定 → SMS と電話の上限** で制限しているプロジェクトでも、19.1.0 より前のリリースでは送信されません。そのリリースは要約を知らないためです。待っているものが残らないように、戻す 30 分前に制限をオフにしてください。
- **認証アプリのコード**は、19.1.0 を 1 日動かした後は、19.1.0 より前のリリースでは受け付けられません。その時点から、コードのシークレットが暗号化して保存されるためです。戻すなら 1 日以内にしてください。それより後は、認証アプリのコードでサインインする人はバックアップコードかセキュリティキーを使うか、再びアップグレードするまでマスター管理者がその人の 2 要素認証をオフにします。

#### Docker Compose で戻す

```bash
npm run rollback
```

`npm run rollback` は、`npm start` と `npm run update` が記録した、このリリースの前に実行していたリリースに戻ります。リリースが起動しなかった更新の後は、それまで実行していたリリースに戻ります。別のリリースに戻るには、`ONEUPTIME_ROLLBACK_TO=17.3.0 npm run rollback` のようにリリースを指定します。リリースのタグをチェックアウトし、`config.env` の `APP_TAG` をそのリリース（Enterprise Edition では `enterprise-` の接頭辞付き）に設定してから、リリースのイメージを取得し、リリース自身の compose ファイルで起動します。何かを変更する前に、そのリリース以降のスキーマのマイグレーションを読みます。そのどれかがリリースの使うものを削除または変更している場合は、何も変更せず、そのリリースが作った最新のバックアップを示します。`npm run update` と同じように、何かを変更する前に取得に必要なものを確認します。`ONEUPTIME_SKIP_PREFLIGHT=true npm run rollback` はこれらの確認を省きます。古いリリースのイメージを取得できないときは、Docker のエラーの下にそのことを示します: 実行していたリリースはそのまま動き続け、このフォルダーのファイルと `config.env` はすでに古いリリースのものです。Docker が取得できるようになったら、`npm run rollback` をもう一度実行してください。古いリリースに `npm run rollback` がない場合は `npm start` を実行します。

古いリリースが作ったバックアップで戻るには、バックアップを指定します:

```bash
ONEUPTIME_ROLLBACK_RESTORE=db-2026-12-01T0215Z-v17.3.0.backup npm run rollback
```

バックアップの名前の末尾は、それを作ったリリースです。`npm run restore` は、復元する前にそのリリースを表示します。`npm run rollback` は、`restore.sh --rollback` でバックアップをデータベースの代わりに置き（置き換えるデータベースは先に保存され、バックアップのスキーマはそのまま保たれます）、その後、バックアップを作ったリリースをその上で起動します。バックアップ以降に書き込まれたものは失われます。そのときそのリリースのイメージを取得できなければ、`npm run rollback` が示すとおり、OneUptime はバックアップの上で停止したままになります: Docker が取得できるようになったら、`npm start` がその上でリリースを起動します。

`npm run rollback` が戻れるのは 14.0.94 までです。それより古いリリースに戻るには、そのタグをチェックアウトし、`APP_TAG` をそれに設定して、`npm run pull` と `npm start` を実行します。

`APP_TAG` は戻ったリリースのままになるため、`npm run update` は OneUptime をそこにとどめ、`ONEUPTIME_UPDATE_TO=<version> npm run update` で別のリリースに移せます。最新のリリースに再び追従するには、`APP_TAG` を `release`（Enterprise Edition では `enterprise-release`）に戻して更新します:

```bash
git checkout release
node ./Scripts/Install/ReplaceValueInConfig.js APP_TAG release
npm run update
```

#### Kubernetes で戻す

```bash
helm rollback my-oneuptime
```

`helm rollback` は、チャート、値、イメージを一つ前のリビジョンに戻します。`helm history my-oneuptime` でリビジョンを一覧表示でき、`helm rollback my-oneuptime <revision>` でそのどれかに戻れます。公開されているチャートのように `image.tag` がバージョンを指定している間は、イメージも戻ります。`release` はすべてのリリースに追従するため、Pod が最新のものをもう一度取得してしまいます。データベースは新しいリリースのマイグレーションの Job が残したままで、古いリリースの Pod がその上で動きます。

CloudNativePG では、`helm.sh/resource-policy: keep` によって、チャートの `Cluster` とそのボリュームは `helm rollback` や `helm uninstall` の後もそのまま残ります。CloudNativePG はボリュームスナップショットを、そこから始まる新しいクラスターとして復元します（`bootstrap.recovery`）。チャートの [PostgreSQL のノート](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#backups-cloudnativepg-volume-snapshots) を参照してください。

#### 19.0.0 より前のリリースに戻す

19.0.0 より前のリリースは Node.js で動き、それ以降のリリースが後で行う作業を置く場所を見ません。スケジュールされたワークフロー、Runbook のスケジュール、メンテナンス期間、お知らせ、リマインダーは引き継がれます。次のものは引き継がれません。

- **待機しているワークフローの実行**は、**スリープ** ブロックで待っているものも承認を待っているものも、再開されません。それぞれ **待機中** のまま残り、予定の時刻から 10 分後に、残りのステップを実行せずに **エラー** で終わります。`npm run rollback` は戻す前にそれらを一覧で示し、**ワークフロー → 実行履歴** には各プロジェクトのものが表示されます。それらのワークフローは手動でもう一度実行してください。
- **切り替え直前の 1 分間のインシデント**は、宣言されてから最大 6 分後にオンコールの担当者を呼び出すことがあります。
- **スケジュールされたワークフローが 2 回実行される**ことがあります。Kubernetes で、両方のリリースの Pod が動いている 1 分間に起こります。
- **アップグレード以降に作成または変更したワークフローのスケジュール**は、古いリリースがキューを専用の Valkey に置いている場合（`VALKEY_QUEUE_HOST`）、最大 1 時間遅れて始まることがあります。時間どおりに始めるには、戻す前にその Valkey のキー `queue:schedules-reconciled:*` を削除してください。
- **実行中の Runbook** は、どこにも引き継がれず、それぞれのステップの時間が過ぎると失敗として終わります。戻す前に終わらせるか、それらの Runbook を手動でもう一度実行してください。**Runbook → 実行** に一覧があります。
- **ClickHouse がまだ受け取っていなかったテレメトリー**は、Docker Compose では `telemetry-wal` ボリュームに残りますが、古いリリースはこれを読みません。ClickHouse が応答している間に戻してください。その場合、アプリは保持しているものを数秒以内に書き込みます。ボリュームにまだ残っているものは、もう一度アップグレードしたときに書き込まれます。
- **AI エージェントがイベント用に登録した Webhook** と、**獲得した自律性** で選んだ内容は、古いリリースからは見えません。必要な場合は、そこでもう一度登録し、選んでください。再び更新すると元に戻ります。
- **アップグレード以降に届いたプロファイル**は、18.4.0 より前のリリースでは一部の関数しか表示されません。そのリリースは、OneUptime がコールスタックをプロファイルごとにではなく 1 回だけ保存することを知らないためです。そこでは、プロファイル モニターの **関数の割合（%）** も、時間枠に新しいプロファイルだけが残るまで実際より小さくなります。それ以外のプロファイルは、再び更新すると元に戻ります。

#### アップグレードの前に取るバックアップ

Enterprise Edition の [バックアップ](/docs/installation/backups) を設定し、スケジュールされたバックアップがオンになっている場合、実行するデータベースマイグレーションがあるアップグレードは、先に PostgreSQL をバックアップし、そのバックアップが成功するまでマイグレーションを一つも実行しません。バックアップは実行中のリリースが取るため、その間も OneUptime は応答し続けます。 **設定 → バックアップ** には **アップグレードの前** として一覧表示されます。古いリリースが新しいデータベースの上で動かないときに復元するのが、このバックアップです: ほかのバックアップと同じように復元し、バックアップ以降に書き込まれたものは失われます。どれほど古くても、次のアップグレードのバックアップが成功するまで残ります。

実行するマイグレーションがないアップグレードでは、バックアップは取られません。バックアップが失敗した、キャンセルされた、または `DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES` で決まる時間 (60 分) 以内に終わらなかった場合は、マイグレーションは一つも実行されず、アップグレードはバックアップのエラーとともに止まります。データを別の方法でバックアップしたうえで、一度だけバックアップなしでアップグレードするには、そのアップグレードに限り `SKIP_PRE_UPGRADE_BACKUP=true` を設定します。

:::tabs
@tab Docker Compose
`npm run update` は、何かを変更する前に、実行中のアプリが応答している間にバックアップを取らせ、30 秒ごとに進み具合を表示します。新しいリリースは起動時にそのバックアップを見つけ、すぐにマイグレーションを行います。`docker compose pull` と `npm start` の場合、新しいリリースのマイグレーションは、実行中のリリースが取るバックアップを待ちます。実行中のリリースがない場合は、バックアップを三分間待ってから、バックアップなしで続行し、そのことを示します。
@tab Kubernetes
マイグレーションの Job は、実行中のリリースの Pod が取るバックアップを待ちます。`migrate.hook: true` の場合、Job は pre-upgrade フックになるため、`helm upgrade` もバックアップを待ちます: その時間を見込んだ `--timeout` を指定してください。Job の `activeDeadlineSeconds` を設定している場合は、`migrate.preUpgradeBackup.timeoutMinutes` (60) の分だけ延長されます。`migrate.preUpgradeBackup.skip: true` を設定すると、一度だけバックアップなしでアップグレードします。
:::

#### メジャーバージョンをまたいで戻す

次のメジャーバージョンのノートには、上記に加えて、それをまたいで戻すのに必要なことが書かれています:

| 戻す範囲 | 必要なこと |
| --- | --- |
| 16 から 15 へ | アップグレードから一日以内に戻すこと。それを過ぎると、15 は 16 が暗号化したキーと認証情報を読めません。 [16 で必要な作業](#16-で必要な作業) を参照してください。 |
| 14 から 13 へ | [13 へのロールバック](#13-へのロールバック) を参照してください。Kubernetes エージェントのチャートは `helm rollback` で戻り、アップグレードから一週間以内であれば、クラスター内の Runner も一緒に戻ります。 [Kubernetes エージェントのチャート: Kubernetes AI エージェント](#kubernetes-エージェントのチャート-kubernetes-ai-エージェント) を参照してください。 |
| 13 から 12 へ | 13 にとどまると確信できるまで、古いキャッシュの Secret と `REDIS_*` の設定を残しておくこと。 [12 へのロールバック](#12-へのロールバック) を参照してください。 |
| 12 から 11 へ | アップグレード前に取ったバックアップを復元すること。 [OneUptime 11 → 12 へのアップグレード](#oneuptime-11-12-へのアップグレード) を参照してください。 |
| 11 から 10 へ | 古い ClickHouse のテーブルの名前を変更していた場合は、先に元に戻すこと。 [アップグレードの前に古いテーブルの名前を変更する](#アップグレードの前に古いテーブルの名前を変更する) を参照してください。 |

## Community Edition と Enterprise Edition のイメージ

OneUptime はアプリケーションを 2 つのイメージで提供するようになりました。 **Community Edition** は Apache 2.0 ライセンスのオープンソースで、SAML と OIDC のシングルサインオン、グローバル SSO、「Require SSO to sign in」を含みます。 **Enterprise Edition** は、リポジトリの `ee/` ディレクトリにあるエンタープライズモジュール（SCIM、チームのコンプライアンス、監査ログ、管理者ダッシュボードのエンタープライズ向け Health ダッシュボード）を追加します。この変更までは両エディションが同じコードを実行し、どの機能を有効にするかは `IS_ENTERPRISE_EDITION` が決めていました。現在はイメージが決め、Community のイメージには `ee/` ディレクトリが含まれません。

機能の完全な比較、ライセンスの詳細、エディションを切り替えたときに起こることは、[エンタープライズ版](/docs/self-hosted/enterprise) のページにあります。

### アップグレード前に行うこと

- **SCIM を使わない Community Edition:** 何もありません。いつもどおりアップグレードしてください。
- **カスタムロール、IP 許可リスト、ステータスページのアクセス制御、または Powered by OneUptime の非表示を使っている Community Edition:** カスタムロール、IP 許可リスト、ステータスページのアクセス制御は Enterprise Edition に移りました。設定済みのものは引き続き適用され、削除はできますが、作成や変更はできません。ステータスページには再び Powered by OneUptime が表示されます。引き続き管理するには Enterprise のイメージに切り替えてください。
- **`image.type: enterprise-edition` を使う Helm:** 何もありません。チャートはすでに `enterprise-` イメージを取得しており、それにエンタープライズモジュールが含まれるようになりました。
- **`IS_ENTERPRISE_EDITION=true` を使う Docker Compose:** アップグレード時に `config.env` で `APP_TAG=enterprise-release`（または `enterprise-<version>`）を設定して Enterprise のイメージに切り替えます。`APP_TAG=release` は Community のイメージで、`IS_ENTERPRISE_EDITION=true` はもう何も有効にしません。`IS_ENTERPRISE_EDITION=true` である限り、`npm run update` がこの変更を代わりに行い（`release` は `enterprise-release` に、固定した `13.0.7` は `enterprise-13.0.7` になります）、変更内容を表示します。Community のイメージで `IS_ENTERPRISE_EDITION=true` が設定されていると、アプリケーションは SCIM プロビジョニングと監査ログの記録を黙って止めるのではなく、 **起動を拒否する** ようになりました。エラーには、Enterprise Edition を使い続けるなら `APP_TAG=enterprise-<version>`、Community Edition を実行するなら `IS_ENTERPRISE_EDITION=false` と、設定すべき内容が示されます。
- **SCIM を設定済みの Community のイメージ:** このアップグレードで、デプロビジョニングを含め SCIM プロビジョニングが止まります。使い続けるには Enterprise のイメージに切り替えます。そうしない場合は、アップグレードの前に [Enterprise から Community への切り替え](/docs/self-hosted/enterprise#enterprise-から-community-への切り替え) を読んでください。何が止まるか、誰を先に削除すべきかが説明されています。Community Edition を実行するには、`IS_ENTERPRISE_EDITION=false` も設定します。シングルサインオンには影響しません。Community のイメージもシングルサインオンを提供します。

設定が削除されることはなく、どちらの方向にエディションを切り替えてもマイグレーションは不要です。

### アップグレード後のライセンス

Enterprise Edition は自身のライセンスを確認するようになりました。

- **ライセンスキーのあるインストール** は動作を続けます。起動時と 1 日 1 回、OneUptime でライセンスを確認します。ライセンスの期限が切れても、30 日間の猶予期間はすべてが動作し続け、その後はライセンスのないインストールと同じことが起こります。
- **ライセンスのないインストール**（たとえば `IS_ENTERPRISE_EDITION=true` だけで Enterprise Edition を実行していたもの）は、このバージョンの初回起動から 14 日間の試用期間を得ます。 **SCIM または監査ログを使っている場合は、試用期間が終わる前にライセンスを有効化してください。** 試用期間の後は SCIM プロビジョニングが止まり、監査ログの記録が止まります。エンタープライズの設定も読み取り専用になり、エンタープライズ向け Health ダッシュボードはロックされます。シングルサインオンには影響しません。ライセンスを有効化すれば、再起動なしですぐにすべてが再開します。試用期間は評価用です。Enterprise Edition を本番環境で使うには OneUptime Enterprise のサブスクリプションが必要です。[ライセンスの期限切れまたは未設定のとき](/docs/self-hosted/enterprise#ライセンスの期限切れまたは未設定のとき) を参照してください。
- **ネットワークから隔離されたインストール** は、キーの代わりに署名付きライセンストークンで有効化できます。[オフラインでの有効化](/docs/self-hosted/enterprise#オフラインでの有効化-ネットワークから隔離されたインストール) を参照してください。

### OneUptime Cloud のお客様

お客様にとって変わることはありません。OneUptime Cloud は Enterprise Edition を実行しており、どの機能を使えるかは引き続きプランで決まります。SSO、OIDC、SCIM、チームのコンプライアンスは Scale プラン以上、監査ログは Enterprise プランです。Scale プランのプロジェクトでは、以前はアップグレードの案内が表示されていた SSO、OIDC、SCIM、チームのコンプライアンスの設定が表示されるようになりました。

### API とエンドポイントの変更

- `GET /api/global-config/license` は、ライセンスキー、ライセンストークン、インスタンスの一覧、インスタンス ID、バージョンの詳細をマスター管理者にだけ返します。ほかの呼び出し元は、エディションとライセンスの状態を受け取ります。
- セルフホスト版のインストールは、`/api/enterprise-license/` 以下のライセンスサーバーのエンドポイントを提供しなくなりました。これを使うのは oneuptime.com だけです。
- SCIM のエンドポイントは Enterprise Edition でまったく同じパスを保つため、ID プロバイダーの設定は変わりません。Community Edition では `404` を返します。Enterprise Edition では、ライセンスが期限切れの間（試用期間または猶予期間の後）はリクエストを拒否し、ライセンスが有効化されるとすぐにまた応答します。
- SSO と OIDC のエンドポイント（SAML のサインイン URL と ACS URL、OIDC のリダイレクト URI、グローバル SSO のエンドポイント）はまったく同じパスを保ち、ライセンスの状態にかかわらず両エディションで提供されます。

## OneUptime 18 → 19 へのアップグレード

OneUptime 19 は、サーバー、プローブ、Runner、CLI、エージェントを Node.js ではなく Rust で動かし、バックグラウンドジョブを PostgreSQL に保持し、合成モニターのブラウザーを専用の `browser-runner` コンテナーで動かします。18 からアップグレードしてください。まだ 17 の場合は、先に 17 → 18 を行ってください。

### 19 で必要な作業

1. **自分で動かしているプローブが合成モニターをチェックしている場合は、その隣で `browser-runner` を起動してください。** 19.0.0 以降、プローブのイメージにブラウザーは含まれず、2 つ目のコンテナー `oneuptime/browser-runner` で動きます。Docker Compose は `probe-1` の隣に、Helm チャートは各プローブの Pod の中に 1 つずつ起動するので、これらでは何もする必要はありません。`docker run`、インストールスクリプト、または独自の Compose ファイルや Deployment で起動したプローブについては、[合成モニターを実行する](/docs/probe/custom-probe#合成モニターを実行する) に従ってください。スタンドアロンのクイックスタートでは、[Docker Compose](/docs/installation/docker-compose) の説明に従って `compose.quickstart.yml` と `compose.quickstart.seccomp.json` をもう一度ダウンロードしてください。どのプローブもチェックできない合成モニターは、そのことを自分のページに表示し、所有者に 1 回通知します。
2. **PostgreSQL の前に独自のコネクションプーラーがある場合は、それがプリペアドステートメントを保持することを確認してください。** 19.0.0 以降、OneUptime は、それを保持しないトランザクションモードのプーラーの背後では起動しません。PgBouncer は 1.21 以降、`max_prepared_statements` が 0 より大きければ保持します。既定値は 1.24 以降が 200、それより前は 0 です。プール付きのエンドポイントについては提供元に同じことを確認するか、`DATABASE_HOST`（Helm では `externalPostgres.host`）を PostgreSQL 本体に向けてください。`npm start` は動いているリリースを置き換える前にプーラーを確認し、Kubernetes では新しい Pod が接続するまで古い Pod が応答します。OneUptime に付属する PgBouncer は保持します。トランザクションモードの独自のプーラーを使う場合は、`DATABASE_DIRECT_HOST` と `DATABASE_DIRECT_PORT`（Helm では `externalPostgres.direct`）にも PostgreSQL 本体のアドレスを設定してください。OneUptime は新しいバックグラウンドジョブをそこで知るため、設定しないと各ジョブの開始が最大 10 秒遅れます。
3. **PostgreSQL、Valkey、ClickHouse の証明書のためにアップグレードが止まる場合は、メッセージが示すものを変更してください。** OneUptime はこれまでどおり、TLS で接続するデータストアの証明書を確認します。PostgreSQL の証明書を拒否している間は起動せず、Valkey や ClickHouse の証明書を拒否した場合はそれらなしで動き続けます。そのため `npm start` と `npm run update` は、動いているリリースを置き換える前に各データストアを確認し、Kubernetes ではマイグレーションの Job が止まって古い Pod が応答します。メッセージは、何が問題で、どの設定を変更すべきかを示します。証明書が受け入れられるのは、サーバー用で OneUptime の接続先ホストの名前を含み、証明書も署名した CA も期限切れでなく、CA の設定にその CA（CA であることを示す `CA:TRUE` 付き）または証明書そのものが入っている場合です。公的な CA の場合は設定を空にしておきます。スタンドアロンのクイックスタートでは、新しいリリースを起動する前に確認してください。

   ```bash
   docker compose -f compose.quickstart.yml pull app
   docker compose -f compose.quickstart.yml run --rm --no-deps -T app migrate --check-connection
   ```

   次のコマンドは、`db.example.com` 用の、受け入れられる証明書を作ります。データストアに `server.crt` と `server.key` を渡し、`server.crt` を `DATABASE_SSL_CA`、`VALKEY_TLS_CA`、または `CLICKHOUSE_TLS_CA`（Helm ではデータストアの `ca` の値）に入れます。

   ```bash
   openssl req -x509 -newkey rsa:2048 -nodes -days 365 -subj "/CN=db.example.com" -addext "subjectAltName=DNS:db.example.com" -keyout server.key -out server.crt
   ```

   次の 3 つは受け入れられなくなりました。`BEGIN TRUSTED CERTIFICATE` ブロックに入った CA は、これらの設定では読み込まれません。`openssl x509 -in old.pem -out new.pem` で書き直してください。`localhost` 用の証明書は、`DATABASE_HOST` が IP アドレスで指定する PostgreSQL には通用しません。上の `DNS:db.example.com` の代わりに `IP:10.0.0.5` を使い、そのアドレスを含む証明書を作ってください。また、特定の名前にしか署名できない CA（`nameConstraints`）は、証明書がデータストアをどのように指定していても、その制限に従います。データストアに署名できる CA を作ってください。
4. **Kubernetes のバックアップが結果を OneUptime に知らせている場合は、アップグレードの直後にそのコマンドを変更してください。** 19.0.0 以降、イメージに Node.js は含まれません。バックアップのジョブで `node scripts/backup-check-in.js` を `oneuptime backup-check-in` に変更し、その後に続く部分はそのままにします。Velero のフックでは、`node` と `/usr/src/app/scripts/backup-check-in.js` を `/usr/local/bin/oneuptime` と `backup-check-in` に変更します。変更するまでは、バックアップが作成されていてもジョブは失敗し、ログに `exec: "node": executable file not found in $PATH` と出ます。Velero は何も知らせず、7 日後に **サーバーの設定** がバックアップを古いものとして表示します。CloudNativePG のバックアップについてチャートが行う報告は、変更する必要がありません。[バックアップを OneUptime に知らせる](/docs/installation/kubernetes#バックアップを-oneuptime-に知らせる) を参照してください。
5. **ファイアウォールやボットフィルターがプローブを名前で通している場合は、アップグレードの前に新しい名前を通してください。** 19.0.0 以降、ウェブサイトモニターと API モニターのチェックは、`User-Agent` として `OneUptime-Probe/<version>` を送ります。たとえば `OneUptime-Probe/19.0.0` です。18.7 までは `axios/<version>` でした。古い名前しか知らないルールは、プローブが更新されるとすぐにチェックを拒否し、ウェブサイトが動いていてもモニターはオフラインになります。独自の `User-Agent` ヘッダーを設定している API モニターは、引き続きそれを送ります。
6. **自前のマニフェストや `docker run` コマンドで OneUptime を実行し、キャッシュの名前が `redis` の場合は、アップグレードの前に `VALKEY_HOST=redis` を設定してください。** 18.7 までは、`VALKEY_HOST` も `REDIS_HOST` も設定されていないとき、OneUptime は `redis` にキャッシュを探しました。19.0.0 以降は、その場合そのようなキャッシュなしで動き、各レプリカがカウンター、ロック、ライブ更新を自分だけで保持します。Docker Compose と Helm チャートでは、何もする必要はありません。
7. **Kerberos チケットや証明書など、独自のファイルをプローブに渡している場合は、ユーザー `65532` が読めるようにしてください。** 19.0.0 以降、プローブはこのユーザーで動きます。18.7 までは root で動いていたため、root だけが読めるファイルは読めなくなりました。プローブをアップグレードする前に変更してください。ホストでは `sudo chown 65532 <file>` で変更できます。Kubernetes では、Pod の `securityContext` にある `fsGroup: 65532` が Secret や ConfigMap のファイルについてこれを行い、Helm チャートがそれを設定します。

   モニターが Windows 統合認証で SQL Server にサインインしている場合、プローブが読める keytab またはチケットを持つまでチェックは失敗し、モニターはオフラインになります。[SQL クエリ モニター](/docs/monitor/sql-monitor) の **Windows 統合認証** の説明に従って、プローブに keytab を渡し、`KRB5_CLIENT_KTNAME` で指定してください。すると、プローブはチケットを自分で取得し、更新します。チケットを自分で更新する場合は、このユーザーで行い、チケットを `KRB5CCNAME` で指定してください。プローブは、root のチケットがある `/tmp/krb5cc_0` をもう見ません。この方法でサインインできるのは、プローブ自身のイメージ `oneuptime/probe` だけになりました。Windows 上のプローブや、このイメージの外で動くプローブではできなくなりました。ODBC ドライバーは不要なので、設定から `SQL_SERVER_ODBC_DRIVER` を取り除いてください。

   18.7 までの Compose ファイルのように、プローブを `no-new-privileges` 付きで起動している場合は、それを外すか、Docker を 26 以降に更新してください。26 より前の Docker は、この指定があると root 以外のユーザーに ping の権限を与えません。その場合、Ping モニターと IP モニターは代わりにポート 80 への接続を試しますが、多くのホストはこれに応答せず、ネットワークの検出スキャンは何も見つけません。[カスタム プローブ](/docs/probe/custom-probe) の **プローブが ping するために必要なもの** に、プローブにこの権限を与えるほかの方法があります。
8. **1 日あたりの取り込み予算を設定している場合は、アップグレードの前に「テレメトリ使用量」と比べてください。** 19.0.0 以降、予算は **テレメトリ使用量** や課金と同じく、テレメトリが保存される行を数えます。18.7 までは、届いた量を数えていました。1 つのリクエストでは、サービスやホストの属性はそのすべてのレコードに対して 1 回だけ含まれますが、保存されると各行がそれを繰り返します。そのため、同じテレメトリが以前の何倍にも数えられることがあり、1 日分として足りていた予算が正午までに使い切られることもあります。その場合、そのシグナルは予算がリセットされるまで拒否され、拒否されたものは失われます。Admin Dashboard の [テレメトリ使用量](/docs/telemetry/usage) は以前から保存された量を数えています。そこで各シグナルの最も多い日を調べ、それより小さい予算を **設定 → サーバー → 取り込み予算**、またはプロジェクト自身の **取り込み予算** ページで引き上げてください。取り込みキー、チーム、ラベルの予算も同じように数えます。レート制限は、これまでどおり届いた量を数えます。
9. **独自のダッシュボードやアラートが Node.js にしかないメトリクスを読んでいる場合は、変更してください。** OneUptime は Node.js で動かなくなったため、19.0.0 以降は `process.runtime.nodejs.memory.heap.used`、`process.runtime.nodejs.memory.heap.total`、`process.runtime.nodejs.memory.heap.limit`、`process.runtime.nodejs.memory.heap.utilization`、`process.runtime.nodejs.memory.external`、`process.runtime.nodejs.memory.array_buffers`、`process.runtime.nodejs.gc.duration`、`process.runtime.nodejs.active_resources`、`oneuptime.process.uncaught_exception.count`、`oneuptime.process.unhandled_rejection.count` を記録しません。これらに対するアラートは二度と発生しません。代わりに、コンテナーのメモリ上限に対する `process.runtime.nodejs.memory.rss` を監視してください。ほかのメトリクスの名前は変わりません。[OneUptime の監視](/docs/self-hosted/monitor-oneuptime) を参照してください。
10. **オンコールの担当者に連絡するために Twilio の番号に電話がかかってくる場合は、アップグレードの後にその番号を変更してください。** 19.0.0 以降、Twilio は通話が終わったことを OneUptime に知らせるので、メッセージの読み上げ中に電話を切った人の通話は、すぐに不在着信になります。それ以降に着信ポリシーに追加する番号には、この設定が行われます。それより前に追加した番号は、1 つずつ手作業で設定する必要があります。Twilio Console で番号を開き、**Call status changes** を HTTP POST で `https://<your host>/notification/incoming-call/ended` に設定してください。それまでは、ポリシーの所有者がそのような通話を知るのは 26 時間後になります。[着信ポリシー](/docs/on-call/incoming-call-policy) を参照してください。
11. **SIP Voice Gateway を動かしている場合は、19.1.0 にアップグレードする前に、2 つの設定を確認してください。** `SIP_VOICE_GATEWAY_SECRET` がないと電話をかけなくなり、`SIP_INBOUND_ALLOWED_IPS` がないと電話を受けなくなります。これまでは、ゲートウェイに到達できる人なら誰でも、電話をかけさせたり、電話をかけたりできたためです。1 つ目には OneUptime がリクエストの署名に使うシークレットを、2 つ目には電話システムのアドレスをカンマ区切りで設定します。Helm chart では `sipVoiceGateway.gatewaySecret` と `sipVoiceGateway.inbound.allowedIps` です。どちらが足りないかは、ゲートウェイの起動時のログに表示されます。
12. **GKE 上のプローブが、自身のクラスター内のサービスを合成モニターでチェックしている場合は、19.2.0 にアップグレードする前に、そのプローブにプライベートネットワークを許可してください。** GKE は、こうしたサービスに、パブリックアドレスのように見えるアドレスを割り当てます。19.2.0 以降、プライベートネットワークのチェックを許可されていないプローブは、ウェブサイトモニターや API モニターと同じように、合成モニターでもこれらのアドレスを拒否し、モニターはオフラインになります。Helm チャートでは `probes.<key>.allowPrivateNetworkMonitors: true` を、それ以外では `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` を設定してください。
13. **サーバーがメールを送信できない場合は、サーバーの SSO、Google、Microsoft でサインインすると、初回に限り、設定済みのパスワードが削除されることを、ユーザーに知らせてください。** このようなサーバーは、誰のメールアドレスも確認したことがありません。そのため、誰かが他人のアドレスでアカウントを作った可能性があります。19.2.0 へのアップグレード後、これらのいずれかで初めてサインインすると、OneUptime は、アカウントにあったパスワード、パスキー、2 要素認証、接続済みの MCP クライアントを削除し、ほかのすべての場所でサインアウトさせ、そのことを知らせるページを表示します。プロジェクト自身のプロバイダーでサインインした場合は、何も削除されません。パスワードが削除された後も、ユーザーは同じ方法でサインインでき、新しいパスワードを **ユーザープロフィール → セキュリティ → パスワード管理** で設定できます。ただし、参加しているすべてのプロジェクトで **SSO でサインインを管理** がオンになっている人は、パスワードを設定できず、その必要もありません。アップグレードの時点でマスター管理者である人のものは、すべてそのまま残ります。後からマスター管理者にした人のものは残らないので、すぐに新しいパスワードを設定してもらってください。サインインに使うプロバイダーに障害が起きても、そのパスワードでサインインできます。サーバー全体で SSO を必須にしている間は、ほかのユーザーが保存したものは残り、SSO を使っていないセッションと MCP クライアントの接続だけが終了します。
14. **外部の人がサーバーにサインアップできる状態だった場合は、サーバーのアカウントを確認してください。** 17.0.0 まで、セルフホストのサーバーは、サインアップしたすべての人のメールアドレスを確認済みとして扱っていました。そのため、誰かが他人のアドレスでアカウントを作った可能性があります。管理者ダッシュボードで **ユーザー** を開き、知らないアカウントがないか調べてください。あるべきでないアカウントは削除します。持ち主は分かっていても、パスワードを決めたのが誰か分からない場合は、そのアカウントの **認証** ページを開き、**サインイン設定を消去** をクリックしてください。これにより、アカウントのパスワード、パスキー、2 要素認証が削除されます。持ち主は、**パスワードをお忘れですか？**、SSO、Google、Microsoft のいずれかで、もう一度サインインできます。MCP クライアントは接続されたままなので、ダッシュボードで、各プロジェクトの **プロジェクト設定 → AI → MCP サーバー** を確認してください。
15. **モバイルアプリが `HOST` とは別のアドレスでサーバーに接続している場合は、アプリのアドレスを変更してください。** 19.2.0 以降、SSO、Google、Microsoft でサインインすると、アプリは、その人をサインインさせたサーバーが自分の接続先と同じかどうかを確認します。内部用の名前など、同じサーバーの別のアドレスを設定したアプリは、サーバーのアドレスを表示します。そのアドレスをアプリに入力してください。
16. **AI クライアントが「読み取り専用」で OneUptime に接続している、または接続していた場合は、そのクライアントが読み取れたキーを取り替えてください。** 19.2.0 より前は、接続した人が変更できるレコードであれば、このようなクライアントも、そのシークレットキーを名前で指定して受け取れました。ワークフローの Webhook の URL やメールアドレスに含まれるキーと、モニターにデータを送るためのキーです。現在はどれも受け取れませんが、すでに読み取ったキーは、取り替えるまで使えます。**プロジェクト設定 → AI → MCP サーバー** に、現在接続しているクライアントの一覧があり、それぞれに許可されていることが **アクセス** に表示されます。切断したクライアントは、もう一覧にありませんが、そのクライアントが読み取ったキーも、引き続き使えます。ワークフローでは、Webhook トリガーの **URL をリセット**、またはメールトリガーの **アドレスをリセット** をクリックします。モニターでは、**設定** ページの **受信リクエストのシークレットキーをリセット**、**サーバーモニターのシークレットキーをリセット**、**アドレスをリセット** のいずれかをクリックします。その後、古い URL、アドレス、キーを使っていたものすべてに、新しいものを設定してください。このようなキーが必要なクライアントは、**読み取りと書き込み** で接続し直す必要があります。
17. **ロール、チーム、API キーが、ラベルや所有するリソースに制限されている場合は、必要なものに引き続き届くかどうかを確認してください。** 19.2.0 以降、これらの制限は、より多くの場所で適用されます。
    - レコードに属していて、独自のラベルがないものは、そのレコードのラベルに従います。セキュリティケースのメモ、タスク、証拠はインシデントのラベルに、テーブルの所有者、報告された問題、リネージはデータストアのラベルに、ネットワークサイトのリンクと履歴はそのプローブのラベルに、Runner のジョブは Runbook のラベルに従います。
    - 専用の権限があるフィールドは、その権限が届くレコードでだけ表示され、変更できます。Runner のジョブの出力、検出スキャンの SNMP の認証情報、ステータスページの購読者の Webhook のアドレス、Runner のキーなどです。それ以外のレコードで、こうしたフィールドを含む変更をすると、変更全体が拒否され、メッセージがそのフィールドを示します。
    - プロジェクト全体で使うものには、プロジェクト全体に届くロールが必要です。休日カレンダーを変更する場合と、Code を GitHub などのコードホストに接続する場合です。オンコールスケジュールに連動する Slack のユーザーグループや Microsoft Teams のタグは、そのスケジュールのいずれかに届くロールで変更できます。
    - ラベルに制限された権限やブロックは、最後のラベルが削除されると、一緒に削除されます。14.0.95 より前は、削除されずに残り、プロジェクト全体に届いていました。アップグレードは、こうして残っているものを、判別できるかぎり削除します。チームや API キーの権限のうち、ラベルがまったく残っていないものは、判別できません。そのため、プロジェクト全体に届く権限を確認し、一部のラベルだけを対象にするつもりだったものがあれば、ラベルを選び直すか、その権限を削除してください。チームのそのような権限を開くと、**特定のラベルが付いたリソースのみ** が選択されていて、ラベルは選択されていません。

    アップグレード後に、必要なものが見えない人がいる場合や、スクリプトが拒否される場合は、見えないものや拒否されたものが属するレコード（インシデント、データストア、プローブ、Runbook、Runner、ステータスページなど）に、ロールのラベルのいずれかを付けるか、そのロールをプロジェクト全体に対して付与してください。
18. **モニター、ワークフロー、フォーム、テレメトリのシークレットキーを、スクリプトや Terraform で決めている場合は、レコードごとに別のキーを使ってください。** 19.2.0 以降、ほかのレコードが持っているキーや、以前に別のプロジェクトが持っていたキーは拒否されます。Terraform で、固定のキーに `create_before_destroy` を使う場合も拒否されます。すでに同じキーを共有しているレコードがある場合、そのキーで送られたものを受け取るのは、そのうちの 1 つだけです。アップグレードの後、該当する各プロジェクトの所有者に、対象のレコードと、そのうちどれが受け取っているかを知らせるメールが届きます。ほかのレコードのキーをリセットし、それらに送信しているものに新しいキーを設定してください。サーバーがメールを送らない場合は、ログで `These records have the same key` を検索してください。
19. **プロジェクトに、同じサービス、クラスター、アプリケーションが、異なる表記で 2 つある場合は、テレメトリを受け取る方を残してください。** 19.2.0 以降、テレメトリは、先にあった方ではなく、送られてきた名前と表記が完全に一致する方に入ります。`Prod` と `prod` のような組を探してください。必要なモニター、所有者、ラベルを、テレメトリを受け取る方に移し、もう一方を削除してください。

### 19 のその他の変更

これらは、アップグレード後の OneUptime の動作を変えます。キューにジョブが残っている Node.js のリリースから更新する場合、Helm チャートでインストールしている場合、プローブのイメージをもとに独自のイメージを作っている場合、RFC 3164 の syslog を送っている場合、MySQL または SQL Server の接続を使っている場合、API、CLI、MCP サーバーをスクリプトで使っている場合、シングルサインオンでサインインできるようにしている場合、カスタムロールやブロックを設定している場合、Kubernetes エージェントやインフラストラクチャエージェントを動かしている場合にお読みください。

:::details 19 のその他の変更を読む
- **Node.js で動いていたリリース（18.7 まで）から更新する場合は、まずキューのジョブを終わらせてください。** それらのリリースはバックグラウンドジョブを Valkey（BullMQ）に置いていましたが、OneUptime は現在 PostgreSQL に置きます。Docker Compose では、`npm run update` と `npm run upgrade` が、古いリリースがキューを空にするまで最大 2 分待ち、残っているものを示し、ターミナルでは続行する前に確認します。前日のインシデント、アラート、エピソード、メンテナンスについてまだ残っていた作業（オンコールの呼び出しなど）は、新しいリリースが自動で終わらせます。また、古い Valkey のキューに残っているテレメトリとワークフローの実行も引き継ぎます。古い Valkey とは、`VALKEY_HOST` が指定するもの、Docker Compose では古いリリースが動かしたままにしたものです。それ以外のキューに残ったジョブは実行されません。その Valkey に何も残らなくなると、`npm start` がそのコンテナーを削除します。スタンドアロンのクイックスタートでは自分で削除します。[クイックスタートをアップデートする](/docs/installation/docker-compose#クイックスタートをアップデートする) を参照してください。Kubernetes では、[チャートのアップグレードノート](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/upgrade-notes.md#upgrade-notes) に、キューが空かどうかを示すコマンドがあります。空になったら `helm upgrade` を実行してください。Pod が 1 つずつ置き換えられる間、新しいサーバーは、古いサーバーが止まるまでスケジュールされたジョブをそちらに任せるので、二重に実行されるジョブはありません。キューがチャートの外に専用の Valkey を持つ場合（`externalValkey.queue.host`）に限り、そのアップグレードで `deployment.updateStrategy.type: Recreate` を追加してください。その場合、新しいサーバーには古いサーバーが見えません。
- **19.0.0 から、アプリは受け付けたテレメトリを、ClickHouse が保存するまでディスクに保持します。** Docker Compose はそのためのボリュームを用意し、Helm では `telemetryWal.volume` が各 Pod の保持場所を決めます。既定は `disk`（ノードのディスク上の `emptyDir` で、コンテナーが再起動しても残ります）で、ほかに `memory`、`claim`、`""`（Pod の `/tmp`）があります。アプリのコンテナーを読み取り専用のルートファイルシステムで自分で動かしている場合は、`TELEMETRY_WAL_DIR` が示すディレクトリにボリュームをマウントしてください。ボリュームがなければ、アプリは最大 24 MiB をメモリに保持し、そのことをログに書き、ClickHouse がまだ保存していない分はコンテナーが止まると失われます。
- **19.1.0 から、Helm チャートはコンテナーから必要のないものを取り除きます。** コンテナーは root ではなく自身のユーザーで動き、権限を増やすことはなく、使うケーパビリティだけを保持し、seccomp プロファイル `RuntimeDefault` のもとで読み取り専用のルートファイルシステム上で動き、Kubernetes API のトークンを持ちません。PostgreSQL と ClickHouse は、既存のデータを自身のユーザーに渡すため、これまでどおり root で起動します。アップグレードはデータベースを一度再起動しますが、データは移動しません。自分で設定したものはそのまま残ります。作業が必要なのは、これらの Pod に何かを追加している場合だけです。Kubernetes API を使うコンテナーには `automountServiceAccountToken: true` を、OneUptime のイメージに書き込むものには `<service>.containerSecurityContext.readOnlyRootFilesystem: false` を設定してください。`platform.preset: none` を設定すると、以前のリリースの Pod に戻ります。すべてのコンテナーは[各コンテナーにできること](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do)に一覧があります。
- **19.1.0 から、プローブのイメージにはプローブが起動するプログラムだけが入っています。** シェル、パッケージマネージャー、`dig`、`nslookup`、`kinit`、`klist` はなくなり、これらが持ち込むものは脆弱性スキャナーに表示されなくなります。Windows 統合認証を使う SQL Server のチェックを含め、すべてのチェックはこれまでどおり動作します。作業が必要なのは、プローブのコンテナーでコマンドを実行している場合か、プローブのイメージをもとに独自のイメージを作っている場合だけです。そこで使えるコマンドは[プローブの内側からテストする](/docs/probe/custom-probe#プローブの内側からテストする)に一覧があり、`oneuptime lookup` が `nslookup` の代わりになります。独自のイメージの Dockerfile では、これまでどおりファイルをコピーできますが、コマンドは実行できなくなります。認証局の証明書は `/etc/ssl/certs/` にコピーしてください。
- **19.1.0 から、ingress はアドレスに含まれるキーを自分のログに残しません。** ハートビート、ワークフローの Webhook、パスワードリセットのリンクは、アドレスさえ分かれば使えます。ingress はそのアドレスをアクセスログに、アプリが応答しないときはエラーログにも、そのまま書いていました。現在のアクセスログはキーの代わりに `[REDACTED]` と書き、エラーログはこれらのアドレスを省きます。アップグレード前のログにはキーが残っています。キーを持つべきでない人がそのログを読めた場合は、キーを取り替えてください。19.2.0 からは、フォームがメールで送るリクエストへの非公開リンクと、新しいサーバーの最初のアカウントを作成するサインアップリンクも、ingress はログに残しません。19.1.0 以前のログには、まだ残っていることがあります。サインアップリンクはアカウントができると使えなくなりますが、リクエストへのリンクは使え続けます。リンクを持つべきでない人がそのログを読めた場合は、フォームの **フォローアップ** をオフにしてください。フォームが送ったリンクは、フォローアップを再びオンにするまで使えません。OneUptime の手前にある自分のプロキシ、WAF、CDN は、記録しないよう設定しない限り、引き続き完全なアドレスを記録します。
- **19.1.0 から、OneUptime 自身の ClickHouse は、長期サポートのあるバージョン 26.8 を実行します。** ClickHouse は 26.8 を 1 年間修正します。26.7 の修正は 10 月に終わりました。必要な作業はありません。アップグレードは既存のデータのまま ClickHouse を一度再起動し、以前のリリースに戻すこともできます。また、ClickHouse は停止する前に、実行中のクエリが終わるまで、Docker Compose では最大 45 秒、Kubernetes では最大 90 秒待つようになりました。そのため、保存中のデータが再起動で途切れることはありません。ClickHouse 自身のメトリクスを `system.asynchronous_metrics` または Prometheus エンドポイントから読んでいる場合、CPU コア、ディスク、ネットワークインターフェースごとのメトリクスは新しい名前になります。設定で `asynchronous_metrics_key_values_mode` を `legacy_names` にすると、以前の名前のままになります。独自の ClickHouse は、自分で移すまでそのままです。[自分のデータストア](#自分のデータストア) を参照してください。
- **19.0.0 以降、時刻にタイムゾーンのない syslog メッセージは、その時刻と到着時刻が 5 分を超えて離れている場合、到着した時刻で保存されます。** 対象は、`/syslog/v1/logs` に送られた RFC 3164 のメッセージ（`Feb  5 17:32:18`）です。18.7 まではその時刻を UTC として読んでいたため、現地時刻に設定された機器のログは何時間もずれて保存されていました。機器の時刻は `syslog.deviceTime` に残ります。独自のリレーが、書かれてから 5 分より後にメッセージを送る場合は、RFC 5424 で送るようにしてください。その時刻はタイムゾーンを含み、そのまま保たれます。
- **2026 年 12 月の `enterprise-test` イメージを、監査ログのエクスポートをオンにして動かしていた場合は、ワークフローのキーとトークンを変更してください。** 2026 年 12 月 14 日以降、そのイメージは、ワークフローのステップを入力されたまま、ヘッダー、本文、アドレス、スクリプトとともに監査ログに書き、Runbook のステップが出力した内容も書いていました。エクスポートはそのすべてを送信しました。正式なリリースがこれを行ったことはありません。現在の監査ログは、どのステップが変わったかを示し、ステップに入力された内容は決して示しません。そのイメージが書いたエントリも、その内容を除いて送信されます。ステップに入力されたキー、トークン、パスワードはすべて取り替え、新しいものはシークレットの [ワークフロー変数](/docs/workflows/variables) に保存し、送信先にあるその期間のデータを削除してください。
- **2026 年 12 月の `enterprise-test` イメージが監査ログのエクスポート用に書いたファイルは、名前が異なります。** そのイメージはファイルを `audit-<first entry id>-<16 characters>.ndjson` と名付け、圧縮せず、時間ごとのフォルダーなしで日ごとに保存していました。正式なリリースがこれを行ったことはありません。ファイルは [監査ログのエクスポート](/docs/configuration/audit-log-export) の説明どおりに名付けられて圧縮され、エクスポートは最後に送信したエントリの後から続きます。ジョブがファイルを名前で読み込んでいる場合は、その期間のファイルをそれぞれの名前でもう一度読み込ませてください。
- **OneUptime は、MySQL の接続文字列の `ssl-mode` が示すとおりに動作するようになりました。** データオブザーバビリティとデータセキュリティで、18.7 までのリリースはこの設定を無視し、TLS なしで接続していました。設定が TLS を求めている場合、TLS を提供しないデータベースや、証明書が信頼されていないデータベースは拒否され、エラーが変更すべき設定を示します。[PostgreSQL、Redshift、MySQL への TLS](/docs/data-observability/connect#postgresqlredshiftmysql-への-tls) に、それぞれの値の動作の一覧があります。
- **19.0.0 から、データオブザーバビリティとデータセキュリティは Windows アカウントで SQL Server にサインインしません。** 接続文字列に Windows アカウントがあるデータベース (`User Id=DOMAIN\user` または `Authentication=NTLM`) は読み取られなくなり、そのページに理由が表示されます。[読み取り専用の SQL Server ログイン](/docs/data-observability/connect#エンジンごとの読み取り専用ログイン)を設定してください。
- **19.0.0 以降、`oneuptime` CLI は JSON と YAML の日付を、API が送るのと同じオブジェクトとして出力します。** 18.7 まではテキストでした。レコードの `"createdAt": "2026-10-14T09:12:44.000Z"` は `"createdAt": {"_type": "DateTime", "value": "2026-10-14T09:12:44.000Z"}` になったので、スクリプトでは `.createdAt.value` を読んでください: `oneuptime incident list -o json | jq -r '.[].createdAt.value'`。`jq -r '.[] | .createdAt.value? // .createdAt'` を使えば、スクリプトはどちらの CLI の日付も読めます。
- **19.0.0 以降、`oneuptime` CLI の `list` と `get` はシークレットのフィールドを省きます。** 18.7 までは、取り込みキーの `secretKey`、LLM プロバイダーの `apiKey`、シングルサインオンの `clientSecret` を出力していました。そのようなフィールドを読むスクリプトでは、名前を指定します: `oneuptime llm-provider list --fields name,apiKey -o json`。
- **エージェントと `oneuptime` コマンドは、拒否した証明書の何が問題かを伝えます。** 今日有効で、接続先のアドレスを名前に含む証明書を、それに署名した認証局か証明書そのものを信頼している場合に受け入れます。信頼するのは、そのマシンまたはコンテナーが信頼するものと、`NODE_EXTRA_CA_CERTS` が示す PEM ファイルの内容です。`ONEUPTIME_AI_DATABASE_CA_FILE` を設定した場合、データベースの AI エージェントはそのファイルだけを信頼します。Common Name だけにある名前も有効で、X.509 バージョン 1 の証明書も有効です。XCP-ng の証明書だけは、subjectAltName にアドレスが必要です。エージェントは、何を変更すべきかをログに書き、OneUptime AI にも伝えます。上の手順の `openssl` コマンドは、受け入れられる証明書を作ります。
- **19.0.0 以降、Kubernetes エージェントは、ログリーダー、コストエージェント、AI エージェントを `oneuptime/agent` イメージから実行します。** `kubernetes-log-tailer`、`kubernetes-cost-agent`、`kubernetes-ai-agent` のイメージは今後ビルドされず、18.7.0 が最後のバージョンです。ノードがミラーやイメージの許可リストを通して取得している場合は、チャートをアップグレードする前に `oneuptime/agent` を加えてください。インストール済みのチャートの値を使う `helm upgrade --reuse-values` のように、古いイメージのどれかをまだ実行することになるアップグレードは、何かを変更する前に止まり、その設定（`logs.api.image.repository`、`cost.agent.image.repository`、`aiAgent.image.repository` のいずれか）を示すメッセージを出します。代わりに `--reset-then-reuse-values` でアップグレードし、これらを古いイメージのミラーに設定していた場合は、`oneuptime/agent` のミラーに設定してください。
- **19.0.0 以降、インフラストラクチャエージェントは、Arch Linux 用、Termux 用、ビルド済みの OpenBSD パッケージとしては公開されません。** 公開されるのは、Linux（`.tar.gz`、`.deb`、`.rpm`、Alpine の `.apk`）、FreeBSD（x86-64 の `.tar.gz`）、macOS、Windows 用で、[サーバー / VM モニター](/docs/monitor/server-monitor) のページにある方法でインストールします。systemd、OpenRC（Alpine/Gentoo/Artix）、SysV init、FreeBSD の `rc.d`、OpenBSD の `rc.d`/`rcctl`（ソースからビルドした場合）は自動で選ばれます。Arch Linux では、エージェントの `stop` と `uninstall` を実行し、`sudo pacman -R oneuptime-infrastructure-agent` でパッケージを削除してから、インストールスクリプトでインストールし、`configure` と `start` をもう一度実行してください。Termux では 18.7.0 のエージェントを使い続けてください。報告は続きますが、今後の修正は提供されません。
- **19.0.0 からは、アカウントのメールアドレスを空のまま、または誤った形で保存できません。それ以前にアドレスを失ったアカウントには、もう一度アドレスを設定してください。** 18.7.1 から 18.7.6 では、API で空のメールアドレスを保存すると、そのアカウントにはアドレスがなくなり、誰もサインインできなくなりました。そのようなアカウントを見つけるには、 **管理者ダッシュボード → ユーザー** の一覧を **メール** で並べ替えます。アドレスのないアカウントが先頭に並びます。それぞれを開き、 **ユーザーを編集** を選んで、アドレスを入力し直してください。
- **19.0.0 以降、MCP サーバーの `get_` と `list_` のツールはシークレットのフィールドを省きます。** 18.7 までは、ワークフローの `webhookSecretKey`、モニターの `incomingRequestSecretKey`、ステータスページの `embeddedOverallStatusToken` を応答に含めていました。そのようなフィールドが必要なエージェントは、`select` で名前を指定します。
- **19.1.0 から、各モニターは間隔の中の自分の分にチェックされます。** これまで、15 分ごとにチェックされるモニターはすべて :00、:15、:30、:45 に時刻を迎えていたため、プローブは 1 時間に 4 回、それらすべてを一度にチェックしていました。今はチェックが間隔全体に分散されます。チェックとチェックの間はまったく同じままで、実行がこれまでより遅くなるのは 1 時間未満です。正確な時刻にチェックする必要があるモニターは、その時刻を書いた cron 式で維持できます。[プローブがチェックするタイミング](/docs/monitor/criteria-and-statuses#プローブがチェックするタイミング) を参照してください。
- **19.1.0 から、ダッシュボードの PromQL は、メトリクスのページが付ける名前でプロジェクトのメトリクスを見つけます。** これまで、ウィジェットはメトリクスの単位を知りませんでした。どの単位が付いた名前でもメトリクスが見つかり、`{__name__=~"system_memory_.+"}` のような名前のパターンは、単位のない名前に一致していました。今はどちらも、`system_memory_usage_bytes` のように、メトリクス自身の単位に従います。単位のない名前でも、これまでどおり見つかります。クエリが別の単位の名前を使うウィジェットは、アップグレード後にデータがなくなり、そのことを表示します。[クエリが何も見つけないとき](/docs/telemetry/promql#クエリが何も見つけないとき) を参照してください。
- **19.1.0 から、いくつかの場所でもう一度サインインが必要になります。** パスワード付きのステータスページやダッシュボードの訪問者は、アップグレード後にパスワードをもう一度入力します。メールアドレスを変更した人は、すべての場所でサインアウトされます。リセラーのトークンの有効期間は 1 年ではなく 1 時間になり、以前のトークンは使えなくなります。
- **19.1.0 から、モバイルアプリのシングルサインオンには新しいバージョンのアプリが必要です。** 古いアプリには、更新するよう表示されます。
- **19.1.0 から、アドレスを変えるには認証情報の再入力が必要です。** ネットワークデバイスのホスト名、OpenID Connect プロバイダーの発行者、LLM プロバイダーのベース URL など、保存済みの認証情報の送信先を変更するときは、認証情報も入力してください。入力しないと、変更は拒否されます。
- **19.1.0 から、API でプローブや AI エージェントのキーを受け取れるのは、プロジェクト所有者とプロジェクト管理者だけです**。キーを自分で決められるのも同じです。それ以外の作成できる人は、この人たちにキーを尋ねます。作成への応答には、呼び出した人が読めないものは含まれません。
- **19.1.0 から、マスター管理者の一部の操作では、本人確認をもう一度求められます**。キューのジョブの再試行と破棄、クエリコンソール、バックアップの復元と削除です。API キーを使うスクリプトでは、これらの操作はできなくなります。
- **19.1.0 から、データベースの外に手を伸ばす SQL は拒否されます**。SQL モニター、データチェック、保存済みクエリが対象で、サーバーのファイルを読む関数や別のサーバーに問い合わせる関数、制限を外す ClickHouse の設定がこれに当たります。そのようなクエリを使う SQL モニターはオフラインになり、その理由を表示します。
- **19.1.0 から、インシデントやアラートの AI は、操作する前に確認します。** スレッドは **自動実行** ではなく **操作前に確認** で始まります。モードを選んだことのある人は、そのモードのままです。
- **19.1.0 から、Kubernetes エージェントは etcd の証明書を検証します。** `controlPlane.etcd` に `https://` のアドレスを設定している場合は、その証明書に署名した CA を指定してください。
- **19.1.0 から、TypeScript SDK は、空または相対の OneUptime のアドレスを拒否します**。`/` で始まらないパスも拒否します。
- **19.1.0 から、ダッシュボードの `$__rate_interval` は、メトリクスが送信される間隔に合わせて決まります。** これまで、短い時間範囲ではどのメトリクスでも 1 分だったため、毎分 1 回送信されるメトリクスでは、`rate()` が見つける点は 1 つだけか、まったくありませんでした。今は、メトリクスの点の間隔の 4 倍で、少なくとも 1 分です。途切れていたグラフやデータのなかったグラフには、アップグレード後に線が表示されます。30 秒ごとに送信されるメトリクスでは、この長さは 2 分です。`rate()` の線はよりなめらかになり、`increase()` は倍の時間を数えるため、その数値もおよそ倍になります。15 秒ごと、またはそれより短い間隔で送信されるメトリクスでは、何も変わりません。これまでの長さのままにするには、`rate(http_requests_total[1m])` のようにクエリに書いてください。
- **19.2.0 から、OneUptime は、ハートビートや Webhook のアドレスへのリクエストの Cookie を保存しません。** OneUptime を使っているブラウザーでそのようなアドレスを開くと、その人のセッションも一緒に送られ、モニターやワークフローの実行を読み取れる人は、そこからセッションを読み取れました。アップグレードは、モニターが保持しているリクエストから Cookie を取り除きます。ほかの場所に書かれたものは残ります。リクエストのヘッダーを引用しているインシデント、アラート、メモと、モニターとワークフローのログです。そのようなアドレスをブラウザーで開いたかもしれない人には、一度サインアウトしてもらってください。そのセッションはすぐに終了します。サインアウトしない場合は、遅くとも 30 日後に自動的に終了します。
- **19.2.0 から、メールアドレスを確認するリンクが、パスワードを求めることがあります。** サインアップしたブラウザーでは、これまでどおり、メールで届いたリンクを 1 回クリックするだけです。ほかのブラウザーやデバイスでは、サインアップのときに決めたパスワードを求められます。パスワードなしで進むこともできます。その場合、パスワードは削除されるので、新しいパスワードを設定するか、メールで届くリンクでサインインします。メールアドレスを変更した人は、自分のアカウントにサインインしているブラウザーでリンクを開く必要があります。
- **19.2.0 から、マスター管理者になった人は、もう一度サインインする必要があります。** マスター管理者になると、その人のセッションは終了します。プロジェクト自身の SSO プロバイダーでサインインしているマスター管理者は、アップグレードから 15 分以内にサインアウトされます。その後は、パスワードやサーバー自身のプロバイダーなど、別の方法でもう一度サインインします。
- **19.2.0 から、プロジェクト自身のプロバイダーが作成したアカウントや、最初のサインインがそのプロバイダーだったアカウントでは、持ち主がメールアドレスを確認すると、それまでに追加されていたものが削除されます。** 対象はセルフホストのサーバーです。サーバーの SSO、Google、Microsoft、またはメールで届いたリンクで初めてサインインすると、そのようなアカウントのパスワード、パスキー、2 要素認証、MCP クライアントが削除され、ほかのすべての場所でサインアウトされます。そのことは、ページまたはメールで知らされます。
- **19.2.0 から、実際にはありえないほど大きな SAML レスポンスは受け付けられません。** 要素と属性が合わせて 50,000 個を超えるもの、または署名されたテキストが 8 MB を超えるものは拒否されます。グループが 10,000 個あっても、どちらの上限にも収まります。拒否された人には、ID プロバイダーで変更すべきことが表示されます。OneUptime に必要なグループだけを送るように設定してください。
- **19.2.0 から、ブロックされたプロジェクトのプロバイダーでは、誰もサインインできません**。また、名前を変更したドメインは、もう一度確認する必要があります。
- **19.2.0 から、OneUptime Cloud は、プロジェクトのサインインプロバイダーごとに、ユーザーに確認を求めます。** アップグレードの前にプロジェクトのシングルサインオンを確認した人は、そのときプロジェクトにあったプロバイダーで、引き続きサインインできます。その後に追加されたプロバイダーでは、もう一度メールで確認を求められます。証明書、発行者、アドレス、クライアント ID、メールのクレームのどれかが変わったプロバイダーでも同じです。そのため、証明書を更新する前に、ユーザーに知らせてください。2 要素認証を使っている人は、プロバイダーごとに 1 回、コードを求められます。セルフホストのサーバーでは、いずれも求められません。
- **19.2.0 から、ブロックのある人は、ブロックされている権限を人に与えられません。** 自分のチームのいずれかが権限をブロックしている人は、その一部でも含む権限をチーム、カスタムロール、API キーに与えること、そのような権限を持つチームに誰かを招待すること、そのような権限で動くようにワークフローを設定することができなくなります。拒否のメッセージは、そのブロックを示します。ブロックのあるプロジェクト所有者は、これまでどおり、チームにすべての権限を与えられます。ブロックのある API キーにも、同じ制限が適用されます。スクリプトが人、チーム、権限を追加するのに使うキーからは、ブロックを外してください。
- **19.2.0 から、プロジェクトを離れても、チームのブロックからは逃れられません。** シングルサインオンや SCIM が人をプロジェクトのチームに入れている場合、最後に残ったチームが権限をブロックしている人は、自分ではプロジェクトを離れられなくなります。プロジェクト所有者がチームから外す必要があります。プロジェクトへの招待を 1 つ断ると、そのプロジェクトのすべての招待を断ったことになります。1 つ承諾すると、すべてを承諾したことになるのと同じです。
- **19.2.0 から、多くのレコードをまとめて変更するには、それらを読み取る権限も必要です。** 既存のレコードに対するラベルルール、所有者ルール、命名ルールの実行、ビデオ通話の接続の再接続、モニターテンプレートの変更の適用が対象です。組み込みのロールには、両方の権限があります。カスタムロールや API キーが拒否された場合は、メッセージが示す権限を与えてください。モニターの編集に対するブロックは、テンプレートの変更にも適用されるようになりました。ネットワークマップでのデバイスの非表示に対するブロックは、検出されたデバイスの一覧にも適用されます。
- **19.2.0 から、モニターグループの稼働率は、Read Monitor Status Timeline の権限がある人にだけ表示されます。** モニターグループを読み取れる組み込みのロールは、どれもこの権限を持っています。カスタムロールや API キーにこの権限がない場合は、与えてください。
- **19.2.0 から、プライバシールールで非公開になったインシデントは、公開に変わっても、ステータスページには表示されません**。表示するには、ステータスページへの表示をオンにしてください。
- **19.2.0 から、非公開のインシデントやアラートについて OneUptime が記録する変更は、内容が少なくなります**。記録されるのは、修正や Runbook が実行されたことと、その場所、日時、結果だけです。これらの変更は、プロジェクトのテレメトリを読み取れるすべての人が読み取れます。それより前に記録された変更には、記録から 1 年後に削除されるまで、コマンドや Runbook のタイトルが表示されます。
- **19.2.0 から、Runner のジョブの中で、OneUptime AI の呼び出しを見られる人が少なくなります。** AI が Runner を通じて MCP サーバーを使う場合、その呼び出しを読み取れるのは、呼び出しのもとになった調査、会話、修正を読み取れる人だけです。アップグレード前の呼び出しは、表示されなくなります。
- **19.2.0 から、OneUptime AI のプルリクエストを記録するには、そのリポジトリを編集する権限が必要です。** 影響を受けるのは、`/api/ai-agent-task-pull-request` で記録するスクリプトや API キーと、自作の AI エージェントや Runner だけです。自作のものが記録できるのは、タスクが終わってから 1 日後までで、アドレスは `http://` または `https://` で始まる必要があります。
- **19.2.0 から、ブラウザーでフォームを送信できるのは、そのフォーム自身のページからだけです。** 自分のウェブサイトがスクリプトで OneUptime のフォームを送信している場合は、エラー（403）が返ります。代わりに、フォームへのリンクを置くか、自分のサーバーからリクエストを送ってください。ステータスページ上のフォームは、そのページにだけ応答します。
- **19.2.0 から、空白の行だけの IP 許可リストでは、誰もアクセスできません**。18.7 までのリリースと同じです。19.0.0 と 19.1.0 では、誰でもアクセスできました。このようなリストを保存できたのは、API、Terraform、ワークフローだけです。アドレスを入力するか、誰でもアクセスできるようにする場合はリストを空にしてください。ステータスページでは **アクセス → その他の設定 → IP 許可リスト**、ダッシュボードでは **共有設定 → その他の設定 → IP 許可リスト** で変更します。セルフホストのサーバーでは、次のクエリで該当するステータスページが見つかります。`"StatusPage"` を `"Dashboard"` に置き換えると、該当するダッシュボードが見つかります。

  ```sql
  SELECT "_id", "projectId", "name" FROM "StatusPage" WHERE "deletedAt" IS NULL AND "ipWhitelist" <> '' AND "ipWhitelist" !~ '\S';
  ```

- **19.2.0 から、削除したステータスページのお知らせは、そのページのラベルを保持します。** それより前に削除したページのラベルは、もう分かりません。ラベルのためにそのようなお知らせを読み取れなかった人も、今は読み取れます。プロジェクトのお知らせを読み取れる全員に見せるべきではないものは、削除してください。
- **19.2.0 から、`/status-page-api/master-page/<id>` の応答に `statusPage.slug` は含まれません。** これを読んでいるスクリプトでは、ページの ID を使ってください。
- **19.2.0 から、読み取れないレコードがあっても、アップグレードは続行されます**。たとえば、設定が数百階層もネストしているモニターです。そのレコードはそのまま残り、ログに `A row cannot be read from the database` とレコードの ID が書かれます。新しく作り直し、古いものを削除してください。
- **19.2.0 から、400 日前までのテレメトリは、元の日時のまま保存されます。** それより古いログ、スパン、プロファイルと、現在より 1 日以上先の日時が付いたテレメトリは、届いた日時で保存されます。チャートとモニターは、それらを当日のものとして数えます。ログ、スパン、プロファイルの元の日時は、属性 `oneuptime.original_time` に残ります。この期間より古いメトリクスは保存されません。さらに古い履歴を自分のサーバーに取り込むには、まず `TELEMETRY_MAX_AGE_DAYS` を、履歴がさかのぼる日数（最大 3,650）に設定し、取り込みが終わったら設定を元に戻してください。履歴は日時の順に送ってください。過去の非常に多くの日数分のテレメトリを一度に送ると、しばらくの間、拒否されます（429）。
- **19.2.0 から、テレメトリモニターのチェックのためにサーバーが持つ枠を、1 つのプロジェクトが使い切ることはなくなります。** 枠の 4 分の 1 は、こうしたチェックが少ないプロジェクトのために確保されます。そのため、プロジェクトが 1 つだけのサーバーでは、同時に実行されるチェックが 25 件から 19 件に減ります。アップグレード後にチェックが遅れる場合は、`TELEMETRY_MONITOR_EVALUATION_CONCURRENCY` の値を上げてください。
- **19.2.0 から、OneUptime は、フィルターの条件をどの順序で評価するかを ClickHouse に指示します。** そのために送る設定は、`allow_reorder_prewhere_conditions`、`enable_multiple_prewhere_read_steps`、`allow_hyperscan` の 3 つです。独自の ClickHouse を使っている場合、3 つすべてに対応しているのはバージョン 24.10 以降です。それより古いバージョンでは、OneUptime は、対応していない設定を送らずに読み取り、そのことを自身のログに書きます。その場合は、ClickHouse をアップグレードしてください。ClickHouse の設定プロファイルで、3 つのいずれかを変更できないようにしている場合は、OneUptime が接続に使うユーザーには変更を許可してください。そうしないと、ClickHouse はすべての読み取りを拒否します。
- **19.2.0 から、上限のあるものが増えます。** 上限はどれも、通常の使い方では近づくことのない値ですが、スクリプトは超えることがあります。その場合、表に別の説明がなければ拒否され、メッセージがその上限を示します。

  | 対象 | 上限 |
  | --- | --- |
  | テレメトリの種類ごとの保持期間 | 3,650 日 |
  | プロジェクトで有効なスクラブルール（ログとトレースのそれぞれ） | 10,000 件と 8 MB。これを超えると、いくつかを無効にするまで、プロジェクトのログまたはトレースは拒否されます（503）。 |
  | モニターのステップ | 条件 500 個、フィルター 1,000 個、値 1 つにつき 10,000 文字 |
  | テレメトリモニター | クエリ 50 個と数式 50 個、クエリ 1 つにつき属性フィルター 50 個、検索するテキスト 1 つにつき 2,000 文字、1 回のチェックで読み取る量は 384 MB（`TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK`）。上限を超えたモニターは、変更するまで判定されません。そのことはモニターのログに書かれ、1 時間続くと所有者に通知されます。 |
  | DNS、DNSSEC、ドメイン、外部ステータスページ、SNMP、ネットワークデバイスの各モニターの **タイムアウト** と **再試行** | 15 分と 20 回。これより大きい値は、この値として扱われます。 |
  | 1 つのリクエストが検索するテキスト | 合計 8,192 文字。テキストは、検索するフィールドごとに 1 回ずつ数えます。 |
  | ログ、トレース、メトリクスの 1 つのフィルターに含まれる、ワイルドカード付きのパターン | 合計 20,000 文字 |
  | API のフィルター | グループ 32 個、1 グループにつき列 16 個、256 KiB |
  | ソースマップ | JSON の値 1,000,000 個。すでに保存されている、これより大きなソースマップでは、スタックトレースを解決できなくなります。 |
  | テレメトリの名前または ID | 512 文字。残りは切り捨てられます。 |
:::

## OneUptime 17 → 18 へのアップグレード

OneUptime 18 は XCP-ng を監視します。Xen Orchestra の隣で動くエージェントが、各プールのホスト、VM、ストレージを、それぞれのページ、モニター、アラートテンプレートとともに追加します。[XCP-ng](/docs/telemetry/xcp-ng) を参照してください。また、プロジェクトのメンバーが行うことのうち、より多くのことをそのロールが許可する範囲にとどめます。合成モニターのブラウザーが読み込むアドレス、ID プロバイダーが確認していないメールアドレスでのサインイン、そしてワークフロー、API キー、Terraform が Runbook、コードリポジトリ、Runner、プロジェクトのシークレットに書き込めることです。17 からアップグレードしてください。まだ 16 の場合は、先に 16 → 17 を行ってください。

### 18 で必要な作業

1. **合成モニターがネットワーク内のアプリをチェックしている場合は、そのプローブがプライベートアドレスに到達できるようにしてください。** そのモニターを実行するプローブで `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` を設定するか、Helm チャートでは `probes.<key>.allowPrivateNetworkMonitors` を `true` に設定して、プローブを再起動します。ループバック、リンクローカルアドレス、クラウドメタデータのエンドポイントにあるページは、どのプローブでも拒否されます。そのようなモニターは、プローブが到達できるアプリのアドレスに向けてください。
2. **OpenID Connect プロバイダーがメールアドレスを確認していないと言う場合は、アップグレードの前にプロバイダーを変更してください。** OneUptime 18 は、`email_verified` が `false` のアドレスでは誰もサインインさせません。[ID プロバイダーが確認していないメールアドレス](/docs/identity/sso#id-プロバイダーが確認していないメールアドレス) のとおりにプロバイダーを変更してください。
3. **Runbook、コードリポジトリ、Runner、プロジェクトのシークレットに書き込む API キー、Terraform の構成、ワークフローに、それらの書き込みに今後必要な権限を付与してください。** どの権限が必要かは、下のその他の変更に書かれています。

### 18 のその他の変更

これらの変更はアップグレード後の OneUptime の動作を変えます。セルフホストのサーバーで通知ログや実行ログを 30 日や 90 日より長く、またはインシデントやアラートの元になったチェックの全体を 90 日より長く保持する必要がある場合、合成モニターがプライベートアドレスをチェックしている場合、OpenID Connect でサインインする人やレコードに画像を貼り付ける人がいる場合、API キー、Terraform、ワークフローが Runbook、コードリポジトリ、Runner、プロジェクトのシークレットに書き込んでいる場合、またはマスター管理者が ClickHouse のディスクの通知をオフにしていた場合は読んでください。

:::details 18 のその他の変更を読む
- **18.4.0 の次のリリースからは、ClickHouse のディスクがいっぱいになりつつあるとき、既存のものも含むすべてのセルフホストのサーバーで、マスター管理者に通知されます。** その通知、つまり OneUptime のヘルスの ClickHouse ページにある **容量が多いときに通知** は、マスター管理者がオンにしない限りオフでした。現在は既定でオンになり、 **アップグレードはオフだったところでもオンにします**。OneUptime には、管理者がオフにしたサーバーと、管理者がそのページを一度も開いていないサーバーを区別できないためです。マスター管理者には、ClickHouse のディスクがページのしきい値（変更しない限り 80%）に達したときにメールが届き、90% でもう一通届きます。また 90% では、 **管理者ダッシュボード → 設定 → 通知 → メール** で選んだチャネルを通じて、プッシュと SMS で停止の通知が届きます。ClickHouse のディスクは、 **管理者ダッシュボード → OneUptime のヘルス → 容量** に、ほかの上限とともに、直近 30 日間の推移といっぱいになる時期を添えて一覧表示されます。ディスクの使用率にかかわらず、14 日以内にいっぱいになると予測されたときにもメールが届き、3 日以内になると二通目が届きます。通知を受け取らないままにするには、アップグレードの後で **容量が多いときに通知** をもう一度オフにしてください。メールと停止の通知はオフになり、ディスクは引き続き容量のページに表示されます。自動の整理は、オンにしない限りオフのままです。新しいサーバーは、これらを設定した状態で始められます。 [ClickHouse のディスク](/docs/self-hosted/clickhouse-disk) を参照してください。
- **セルフホストのサーバーは、管理者がより長く保持しない限り、通知ログを 30 日後に、実行ログを 90 日後に削除します。** 18 より前は、セルフホストのサーバーはプロジェクトが送信したものと実行したもののログをすべて無期限に保持しており、そのたびに PostgreSQL が大きくなっていました。通知ログとは、メール、SMS、通話、プッシュ通知、Webhook、WhatsApp・Telegram・ワークスペースのメッセージで、実行ログとは、ワークフローの実行、オンコールポリシーの実行とそれが送信した呼び出し、データパイプラインの実行、AI ログです。今後は毎日の削除処理が 30 日より古い通知ログと 90 日より古い実行ログを削除し、大量にたまった分はその後の数日にわたって削除します。まだ進行中のワークフローの実行やオンコールポリシーの実行は、どれだけ古くても保持されます。より長く、または無期限に保持するには、アップグレード直後に **管理者ダッシュボード > 設定 > データ保持** でより長い期間または「無期限」を選んでください。OneUptime Cloud はこれまでどおり独自の期間を保持します。[データ保持](/docs/telemetry/data-retention) を参照してください。
- **インシデント、アラート、モニターのステータス変更は、セルフホストのサーバーの管理者がより長く保持しない限り、元になったチェックの全体を 90 日間、その後はその概要を保持します。** 18 より前は、それぞれがチェックの全体をレスポンス本文も含めてレコードが保持される限り保持しており、ウェブサイトモニターのチェックごとに PostgreSQL の数十キロバイトを使っていました。今後は毎時のジョブが、90 日より古いチェックを概要 (ステータスコード、応答時間、一致した条件) に縮小します。ほとんどの API チェックのように最初から小さいチェックはそのまま残り、大量にたまった分は最初の数日にわたって処理されます。その後 **ログを表示** には概要と、その理由を説明するメモが表示されます。**原因を表示** はこれまでどおりです。チェックの全体をより長く、または無期限に保持するには、アップグレード直後に **管理者ダッシュボード > 設定 > データ保持** でより長い期間または「無期限」を選んでください。PostgreSQL は縮小されたチェックが空けた領域を再利用しますが、ディスクには返しません。返すには、pg_repack、または実行中に各テーブルをロックする `VACUUM FULL` を `MonitorStatusTimeline`、`IncidentStateTimeline`、`AlertStateTimeline`、`Incident`、`Alert` に対して実行してください。OneUptime Cloud はチェックの全体を 90 日間保持します。[データ保持](/docs/telemetry/data-retention) を参照してください。
- **合成モニターのブラウザーがプライベートアドレスに到達するのは、それを許可するプローブ上だけになり、ループバック、リンクローカル、クラウドメタデータのアドレスには決して到達しません。** 18 より前は、合成モニターのブラウザーはプローブが到達できるアドレスならどれでも読み込んでおり、クラウドの VM の認証情報を渡すクラウドメタデータのエンドポイントもその中に含まれていました。現在は、ブラウザーが読み込むすべてのものとスクリプトのすべての HTTP リクエストがプローブを経由し、プローブはそれらに API と Website のモニターと同じプライベートネットワークポリシーを適用します。プライベートアドレスは `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` が `true` のプローブでだけ許可され、ループバック、リンクローカル、クラウドメタデータのアドレスはどこでも許可されません。プローブが拒否したナビゲーションは、その理由をスクリプトのエラーとして失敗し、実行のログにはその拒否が記録されます。[プライベートネットワークへのアクセス](/docs/self-hosted/private-network-access) を参照してください。
- **何かを実行するステップを持つ Runbook を作成するには、Runbook のステップを変更する権限が必要になりました。** Runbook の JavaScript、Bash、SSH、kubectl のステップはプロジェクトの Runner で実行され、HTTP request ステップは指定したシークレットの Runbook 変数とともに送信され、AI ステップはプロジェクトの LLM プロバイダーに問い合わせます。そのようなステップの保存にはすでに `ProjectOwner`、`ProjectAdmin`、`RunbookAdmin`、`EditRunbook` のいずれかが必要でしたが、今後はそのようなステップを持つ Runbook の作成にもこれらのいずれかが必要です。それ以外の人の作成は拒否され、何も書き込まれません。Manual ステップだけの Runbook や、ステップのない Runbook は、これまでどおり作成されます。そのようなステップを持つ Runbook を作成する API キーや Terraform の構成には、今後これらの権限のいずれかが必要です。
- **OpenID Connect のサインインは、ID プロバイダーが確認していないと言うメールアドレスを拒否します。** `email_verified` を `false`、または true でも false でもない値として送るグローバルまたはプロジェクトの OpenID Connect プロバイダーでは、Web でもモバイルアプリでも、そのアドレスで誰もサインインできません。誰かがプロバイダーの自分のアカウントに、別の人のアドレス（マスター管理者のものを含む）を設定しているかもしれないからです。`true` を送るか、Microsoft Entra ID のように `email_verified` をまったく送らないプロバイダーでは、これまでどおりサインインできます。authentik 2025.10 以降は既定の `email` スコープマッピングで全員に `false` を送り、Keycloak もアドレスを確認していない人にはそう送ります。[ID プロバイダーが確認していないメールアドレス](/docs/identity/sso#id-プロバイダーが確認していないメールアドレス) のとおりに変更してください。パスワードを持つマスター管理者は、その間もパスワードでサインインできます。
- **既定の権限で実行されるワークフローは、Runbook の変数、モニターシークレット、BI ツールの接続、脅威インテリジェンスのフィードを変更しなくなりました。** プロジェクトメンバーはワークフローを作成でき、そのステップはプロジェクト管理者として動作するため、そのようなステップを使えば、自社のマシンで Runbook が実行する内容を変えたり、自分では読めない認証情報を好きなサーバーに送ったりできました。現在、そのステップは拒否されます。ステップはエラーの出力をたどり、実行ログにはその変更に必要な権限が示されます。これらのいずれかをローテーションするワークフローには、既定より多い権限が必要です。ワークフローの設定で、プロジェクト所有者として、またはその権限を持つカスタムロールとして実行されるようにしてください。[ワークフローの手順でできること](/docs/workflows/configuration#ワークフローのステップができること)を参照してください。
- **コードリポジトリのコマンドを設定したり Runner を選んだりできるのは何かを実行する Runbook のステップを書ける人だけになり、Runner のキーを選べるのはそのキーを読める人だけになりました。** リポジトリのセットアップ、ビルド、テストのコマンドは、あなた自身の Runner 上でその権限で実行されます。これらの設定、変更、削除、またはリポジトリの Runner の選択には、リポジトリ自体の権限に加えて `ProjectOwner`、`ProjectAdmin`、`RunbookAdmin`、`EditRunbook` のいずれかが必要になりました。それ以外の人の書き込みは、API、Terraform、既定の権限で実行されるワークフローのいずれからでも拒否され、リポジトリの設定の Runner カードはその人にはロックされます。自分で選んだキーで Runner を作成したり Runner のキーを変更したりするには `ProjectOwner`、`ProjectAdmin`、`RunbookAdmin` のいずれかが必要で、Runner を作成したときの応答にキーが含まれるのもその人たちだけです。Runner がプロジェクトのために実行するコマンド (Bash と kubectl のステップ、リポジトリのコマンド) からは、Runner 自身の `ONEUPTIME_RUNNER_` 設定が見えなくなりました。これらを設定する API キーや Terraform の構成には、今後これらの権限のいずれかが必要です。[Code](/docs/ai/ai-agent) を参照してください。
- **レコードに貼り付けた非公開の画像は、追加した人と、その画像を表示しているレコードを読める人にだけ開かれます。** インシデント、メモ、テンプレート、カスタムフィールド、モニターのインシデント設定に貼り付けた画像のアドレスは、これまでプロジェクトのすべてのメンバーにその画像を開いていました。18.1.0 からは、画像を追加した人と、その画像を表示しているプロジェクトのレコードを読めるメンバーにだけ、ロールとラベルがそのレコードを読ませる範囲で開きます。モニターだけを読めるロールのメンバーは、インシデントのスクリーンショットをそのアドレスから開けなくなり、それ以外の人には存在しない画像と同じ応答が返ります。どのレコードにも表示されなくなった画像（本文から削除された画像や、レコードが削除された画像）は、追加した人にだけ開かれます。ステータスページに表示される画像は、これまでどおりすべての人に表示されます。[メモの添付ファイル](/docs/incidents/notes-owners-and-feed#メモの添付ファイル) を参照してください。
- **18.1.0 の次のリリースからは、アップグレードの展開中に貼り付けた画像は、一日後にそのレコードを読める人に開かれるようになります。** アップグレードの展開中にまだ動いている前のリリースのサーバー（Kubernetes では、それぞれが置き換えられるまで古い Pod が応答し続けます）は、保存した画像をどのレコードが表示しているかを記録しません。そのため、そのサーバーが新しく貼り付けた画像とともに保存したレコードは、その画像を貼り付けた人にだけ表示します。18.1.0 では、誰かがそのレコードを保存し直すまでそのままです。18.1.0 の次のリリースからは、Workers は初めて起動した一日後に、18.1.0 の少し前から保存されたすべてのレコードを、レコードの種類ごとに一度ずつ読み直し、それぞれが表示している画像を記録します。それ以降、それらの画像はそのレコードを読める人に開かれます。18.1.0 への以前のアップグレードの展開中に前のリリースのサーバーが保存したものも含みます。何もする必要はありませんが、前のリリースのサーバーはその一日のうちにすべて置き換えてください。Workers がその種類を読んだ後にそれらのサーバーが保存したレコードは、新しく貼り付けた画像を貼り付けた人にだけ表示し、保存し直されるまでそのままです。
:::

## OneUptime 16 → 17 へのアップグレード

OneUptime 17 では、Terraform と OpenTofu が 1 回の apply でリストに番号を付けられます。`order` で番号が付くリストは 5 つあります。ステータスページのグループとリソース、オンコールポリシーのエスカレーションルール、オンコールスケジュールのレイヤー、そしてレイヤー内の人です。これまでは、行の `order` を書き込むとその行が移動し、通り過ぎた行は脇へずれていました。Terraform と OpenTofu は 1 行に 1 回ずつ、決まった順序なしに書き込んでリストに番号を付けるため、apply が収束することはなく、次のプランには新しい差分が現れ、その中には同じ番号の 2 つの行もありました。17 では、`order` の書き込みはその行だけを配置し、行の移動は別のリクエストになります。16 からアップグレードしてください。まだ 15 の場合は、先に 15 → 16 を行ってください。

Terraform と OpenTofu は変更不要です。プロバイダーは変更された属性だけを送るため、すでにリリースされたプロバイダーのバージョンも、サーバーをアップグレードすれば収束します。次の apply ですべての行が構成どおりの番号に置かれ、その後のプランは空になります。ダッシュボードでの行の移動は、これまでどおり動作します。

### 17 で必要な作業

1. **API スクリプトが行の `order` を書き込んで行を移動している場合は、代わりに移動リクエストを送るようにしてください。** 行の `order` の `PUT` は、今後はその行だけを配置し、通り過ぎる行が脇へずれることはありません。行を移動するには、`POST /api/<resource>/<id>/move` を `{ "placeOfId": "<id>" }` 付きで送ります。行は指定した行の位置に入り、その間の行は移動した行が元あった方向へ 1 つずつずれ、リストは新しい順序で 1..n の番号に振り直されます。
2. **API スクリプトがリストの途中に行を追加している場合は、行を作成してから移動するようにしてください。** 別の行が持つ番号で作成された行は、今後はその番号をその行と共有し、そこから後の行を押し下げることはありません。`order` を指定せずに行を作成すると最後の行の後に入るので、その後、新しい行のすぐ後ろに来るべき行の位置へ移動してください。

### 17 のその他の変更

これらの変更はアップグレード後の OneUptime の動作を変えます。API、Terraform、または OpenTofu でこれらのリストに番号を付けている場合や、繰り返しテンプレートでメンテナンスを予定している場合は読んでください。

:::details 17 のその他の変更を読む
- **同じ番号の行は ID の順に読まれ、番号の欠番は何も変えません。** リストの 2 つの行は、apply の実行中に、または構成が同じ番号を与えた場合はずっと、同じ番号を共有することがあります。また、削除された行は、後ろの行が繰り上がる代わりに欠番を残すようになりました。同じ番号のグループとリソースは ID の順に表示され、レイヤーも同じように順位が決まり、レイヤー内の人も同じように交代します。オンコールポリシーは、同じ番号の 2 つのレベルを ID の順に 1 つずつ呼び出します。17 より前は、2 つ目のレベルは呼び出されませんでした。ポリシーの次のレベルは現在のレベルの後の最初のレベルであり、番号が 1 つ大きいレベルではありません。
- **繰り返しメンテナンステンプレートは、時計が切り替わってもイベントの時刻を保ち、毎月のテンプレートは毎月同じ日を保ちます。** テンプレートの次のイベントは、前のイベントに固定のミリ秒数を足したものでした。1 日は 24 時間、1 か月は 30.4375 日でした。そのため、時計を切り替えるタイムゾーンでは、毎日 02:00 のメンテナンスが冬の間 01:00 に実行され、毎月 1 日のメンテナンスは 1 月 31 日、続いて 3 月 2 日へとずれていきました。テンプレートにはタイムゾーンが付きました（**繰り返し** ステップの **タイムゾーン**）。各イベントは、最初のイベントをそのタイムゾーンのカレンダーで日、週、月、年単位で進めたものです。新しいテンプレートは作成者のタイムゾーンで始まります。既存のテンプレートにはすべて **UTC** が設定されます。これはこれまでイベントの計算に使われていたタイムゾーンなので、時間ごと、毎日、毎週の今後のイベントはどれもずれません。毎月や毎年のテンプレートは、次のイベント以降、最初のイベントの日と時刻に戻ります。すでに作成されたイベントの日時は変わりません。夏時間で切り替わる時計を想定して日時を設定した繰り返しテンプレートは、それぞれ開いてそのタイムゾーンを選び、次のイベントを確認してください。以降、イベントはそこで最初のイベントの時刻を保ちます。API と Terraform（`timezone`）は IANA のタイムゾーン名を受け付けます。タイムゾーンを指定せずに作成したテンプレートには作成者のプロフィールのタイムゾーンが、API キーで作成した場合は UTC が設定され、タイムゾーンでない名前は拒否されます。 [繰り返しイベント](/docs/scheduled-maintenance/templates#繰り返しイベント) を参照してください。
- **ネットワークサイトに所有者ができ、`Owned` スコープで絞り込まれます。** サイトのユーザーとチームは、そのサイトが異常のときに発生させるアラートの所有者になります。また、`Owned` にスコープされた権限(`ProjectMember` など)は、以前はすべてのサイトを変更できましたが、今後はそのユーザーやチームが所有するサイトだけを変更・削除します。サイトは引き続きすべて読み取れるため、どのサイトでもデバイスに選べます。サイトを担当する人をその所有者にしてください。サイトの **所有者** ページか、**サイト** の一覧の **一括操作** にある **所有者を追加** で設定できます。[ネットワークサイト](/docs/monitor/network-sites)を参照してください。
:::

## OneUptime 15 → 16 へのアップグレード

OneUptime 16 は、保存するシークレットのうちより多くを、データベースのダンプやバックアップを読んだ人には使えないものに保ち、非公開のインシデントやアラートについての OneUptime AI のコード作業を、そのレコードを読める人だけのものにします。プローブ、エージェント、コレクター、デバイス、Webhook、ID プロバイダーが OneUptime に提示するキーとトークンは暗号化され、SCIM ベアラートークンはハッシュとして保存されて作成時にだけ表示されます。Webhook のアドレスと SNMP の認証情報も暗号化され、Webhook のログにはアドレスのホストだけが残ります。15 からアップグレードしてください。まだ 14 の場合は、先に 14 → 15 を行ってください。

アップグレードは既存のキーをそのまま残すので、アップグレードの展開中にまだ動いている 15 のサーバーはそれらを確認し続け、その 1 日後に Workers がそれらをその場で暗号化またはハッシュ化します。16.0.0 へのアップグレードは、既存の Webhook のアドレスと SNMP の認証情報を実行中に暗号化します。16.0.0 の次のリリースからは、アップグレードはそれらも書かれたとおりに残し、Workers が 1 日後に暗号化します。それらを使うプローブ、エージェント、デバイス、スクリプト、Webhook、ID プロバイダーは、何も設定し直すことなくそのまま動作し続けます。

### 16 で必要な作業

1. **Terraform または OpenTofu で OneUptime を管理している場合は、サーバーと一緒にプロバイダーもアップグレードしてください**（`terraform init -upgrade` を使います。プロバイダーのバージョンは OneUptime のバージョンに従います）。15 のプロバイダーは 16 が返さなくなった SCIM 接続のベアラートークンを要求するため、`terraform plan` はすべての `oneuptime_status_page_scim` で失敗します。
2. **16 が返さなくなった認証情報を、API スクリプトの読み取りから外してください。** `select` で SCIM 接続の `bearerToken` を指定する読み取りは拒否されます。SCIM ベアラートークンが表示されるのは、その接続を作成するリクエストだけです。通知ルールがその Webhook の `webhookUrl` を `userWebhook` 経由で読み取ることも拒否され、閲覧者または設定閲覧者しか持たないキーがネットワークデバイスの従来の `snmpV3Auth` を読み取ることも同様に拒否されます。
3. **サーバーと一緒に Runner も更新してください。** 16 より前の Runner には、非公開のインシデントやアラートについての修正のプルリクエストは渡されません。
4. **15 のサーバーはすべて早めに置き換え、ロールバックは 1 日以内に限ってください。** アップグレード中にまだ動いている 15 のサーバーは、16 で作成またはリセットされたキーを拒否し、暗号化された Webhook のアドレスや SNMP の認証情報を壊れた値として読むため、置き換えられるまでそれを使う送信とポーリングは失敗します。アップグレードの 1 日後、Workers が以前に保存されたキーを暗号化またはハッシュ化します。それより後にロールバックすると 15 はそれらを読み取れないため、キーをそれぞれリセットし、新しいキーを古いキーを使っていたものに渡してください。16.0.0 へのアップグレードは、すべての Webhook のアドレスと SNMP の認証情報を実行中に暗号化します。そこからロールバックすると、いつであっても 15 はそれらを読み取れないため、入力し直すか、アップグレード前に取ったバックアップを復元してください。16.0.0 の次のリリースからは、アップグレードはそれらを書かれたとおりに残し、Workers がキーと同じく 1 日後に暗号化します。[16 のその他の変更](#16-のその他の変更) を参照してください。

### 16 のその他の変更

これらの変更はアップグレード後の OneUptime の動作を変えます。SCIM、Webhook、SNMP、または非公開のインシデントやアラートについての OneUptime AI のコード作業を使っている場合は読んでください。

:::details 16 のその他の変更を読む
- **OneUptime に提示されるキーは暗号化され、SCIM ベアラートークンはハッシュとして保存されて作成時にだけ表示されます。** プローブ、Runner、AI エージェントのキー、テレメトリーの取り込みキー、IoT デバイスのシークレット、モニターのシークレットキー、ワークフローと Runbook の Webhook キー、ワークフローのメールキー、ステータスページの埋め込みトークン、データプロダクトのバッジトークン、購読者の配信停止トークンは、書かれたままの形で保存されていたため、データベースのダンプやバックアップにはそのすべてが含まれていました。現在はそれぞれが暗号化して保存され、それを表示するページではこれまでどおり表示されます。SCIM ベアラートークンはそのハッシュとして保存されます。接続を追加したときや **ベアラートークンをリセット** のときに一度だけ表示されるので、そのときにコピーしてください。API はそれを作成への応答でだけ返し、`select` に `bearerToken` を指定する読み取りは拒否します。キーを使うものを設定し直す必要はありません。プローブ、エージェント、コレクター、デバイス、スクリプト、Webhook、バッジ、アイデンティティプロバイダーは、今あるキーのまま動作し続けます。アップグレードは各キーをそのまま残し、キーを検索するためのハッシュを追加するので、アップグレード中にまだ動いている以前のリリースのサーバーもキーを確認し続けます。その一日後、Workers が以前に保存されたキーをその場で暗号化またはハッシュ化します。その日のうちに作成またはリセットされたキーはすぐに保護された状態で保存され、以前のリリースのサーバーは、置き換えられるまでそのキーを拒否します。その日より後にロールバックすると、以前のリリースは保護されたキーを読み取れません。キーをそれぞれリセットし、新しいキーを古いキーを使っていたものに渡してください。
- **非公開のインシデントやアラートについての OneUptime AI のコード作業も、そのオーナーに従うようになりました。** 非公開のインシデントやアラートの調査や修正のいずれかから開始された Code のタスク、その返信、そのプルリクエストは、リポジトリのタスクを読める全員に表示されていました。現在は、Code の一覧、フィルター、検索、件数も含めて、レコードを読める人だけが読め、レコードが削除された後はプロジェクト所有者とプロジェクト管理者だけが読めます。非公開レコードからプルリクエストを作成すること(**修正のプルリクエストを作成**、**コードへのプルリクエストを作成**、またはポストモーテムのアクションアイテムのためのもの)には、その修正の承認と同じ権限が、レコードを所有するチームを通じて必要になり、レコードのページではこれらのボタンがロックされ、理由が表示されます。リポジトリにアクセスできる人は誰でも読めるため、非公開レコードについての修正のプルリクエストには、レコードのタイトルや調査の分析が引用されなくなりました。このリリースより前の Runner にはそのような修正は渡されません。Runner を更新してください。[非公開のインシデント、アラート、エピソード](/docs/permissions/index#非公開のインシデントアラートエピソード)を参照してください。
- **非公開のインシデントやアラートを含むコードの作業も、そのオーナーに従います。** 非公開のインシデントやアラートをコンテキストとして依頼された Code のタスク、返信でそれが追加されたタスク、ポストモーテムのアクションアイテムのタスク、そして非公開レコードの AI との会話から、またはそれについて尋ねた AI に質問 から OneUptime AI が作成したプルリクエストは、リポジトリのタスクとプルリクエストを読めるすべての人が読めていました。今後は、含まれるすべてのレコードを読める人だけが読めます。アップグレードは、既存のタスクとプルリクエストを保存されている内容から関連付けますが、AI に質問 から作成されたプルリクエストは除き、それは以前と同じように読まれます。非公開インシデントのアクションアイテムの依頼は、今後インシデントを番号だけで示します。[非公開のインシデント、アラート、エピソード](/docs/permissions/index#非公開のインシデントアラートエピソード)を参照してください。
- **本番レビュー、チャットからのプルリクエスト、修正の表示も非公開のレコードに従います。** レビューのインシデントが非公開になる前に保存された本番レビューは、そのインシデントを読める人にだけ示すようになりました。OneUptime AI がチャットから作成するプルリクエストには、チャットが 1 件ずつ開いた、または一覧から引用した非公開のインシデントやアラートも含まれます。例外の修正、調査の修正プルリクエスト、トレースのパフォーマンス修正、修正のコードへのプルリクエスト、AI インサイトやプロファイルの関数の進行中の修正は、あなたが開けない非公開のレコードを含むタスクについて、状況を示す代わりにそのタスクが非表示であることを示すようになりました。[非公開のインシデント、アラート、エピソード](/docs/permissions/index#非公開のインシデントアラートエピソード)を参照してください。
- **Webhook のアドレスと SNMP の認証情報は暗号化して保存され、ログには Webhook のアドレスがホストだけで残ります。** Slack、Microsoft Teams、Discord の Webhook はアドレスにシークレットを含み、SNMP のコミュニティ文字列や v3 の鍵はそれが属するデバイスを開くため、データベースのダンプやバックアップにはそのまま使える形で入っていました。今後は、ステータスページの購読者の Slack、Microsoft Teams、Webhook の購読、Webhook 通知方法、OpenStack プロジェクトの通知、カスタム通知チャネルのアドレス、チャネルの署名シークレット、そしてネットワークデバイスとディスカバリースキャンの SNMP 認証情報が暗号化して保存されます。16.0.0 へのアップグレードは既存のものを実行中に暗号化し、その次のリリースは次の注記のとおりアップグレードの一日後に暗号化します。すべての通知、ポーリング、スキャン、インポートは書かれたとおりの値を使い続けます。プロジェクトの Webhook ログはアドレスのスキームとホストだけを残し（`https://hooks.slack.com/•••`）、アップグレード前のログも同様です。オンコールログは、通知の送信先をアドレスではなく Webhook の名前で示します。16.0.0 へのアップグレードでは、アップグレード中にまだ動いている以前のリリースのサーバーは、暗号化されたアドレスや認証情報を壊れた値として読むため、置き換えられるまでその送信とポーリングは失敗します。その間にそのサーバーが保存したものは、次に保存されるか、16.0.0 の次のリリースが暗号化するまで、書かれたままの形で保存されます。
- **16.0.0 の次のリリースからは、Webhook のアドレスと SNMP の認証情報はアップグレードの一日後に暗号化されるため、アップグレードの展開中も 15 のサーバーはそれらを使い続けます。** 15 からそのようなリリースにアップグレードすると、アップグレードは既存のものを書かれたとおりに残します。アップグレードの展開中にまだ動いている 15 のサーバー（Kubernetes では、マイグレーションの実行中も古い Pod が応答し続けます）は、それらを使って通知と Webhook を送り続け、デバイスをポーリングし続けます。その一日後、Workers がそれぞれをその場で暗号化します。そのサーバーがその間に保存したものも含みます。また、そのサーバーがログに残した Webhook アドレスはホストだけを残します。その一日の間に保存されたアドレスや認証情報はすぐに暗号化して保存され、15 のサーバーは置き換えられるまでそれを使えません。その一日の間にロールバックした場合、15 はアップグレード前に保存されたすべてのアドレスと認証情報を読めます。その後にロールバックした場合は読めないため、アップグレード前に取ったバックアップを復元するか、それぞれを入力し直してください。16.0.0 にアップグレードしたインストールでは、16.0.0 が実行中にそれらを暗号化しているため、次のリリースは暗号化済みの値をそのまま残し、16.0.0 の展開中に 15 のサーバーが書かれたとおりに保存したものを Workers が暗号化します。Workers は、15 へのアップグレードの展開中に 14 のサーバーが書かれたとおりに保存した認証情報と証明書の鍵も暗号化します。SNMP v3 の認証情報が古い `snmpV3Auth` オブジェクトにしかなかったネットワークデバイスは、ping だけでなく再び SNMP でウォークされます。16.0.0 の次のリリースへのアップグレードがそれらをデバイスの v3 のフィールドに移し、デバイスの設定に表示されるようになります。プロジェクトの Twilio 認証トークンは、再び最大 500 文字まで使えます。約 350 文字より長いものは拒否されていました。
- **API や Terraform で作成した新しいオンコールポリシーの通知ルールは「主要な更新のみ」から始まります。** オンコールポリシーの Slack、Microsoft Teams、Mattermost のルールが現在のオンコール担当者と担当者がいないときから始まるのは、ルールのページで作成した場合だけでした。API や Terraform で `updatesToPost` を指定せずに作成したルールは、すべての更新を投稿していました。今後はそのようなルールも `["OnCallNow", "NobodyOnCall"]` から始まり、 `updatesToPost` を指定しない編集ではルールが投稿する更新が保たれるため、一度も設定しない Terraform の構成で、次の変更時にルールがすべての更新に切り替わることはありません。既存のルールは変わりません。新しいルールですべての更新を投稿するには、 `"updatesToPost": null` を送信します。[オンコールのメッセージ](/docs/workspace-connections/slack#オンコールのメッセージ) を参照してください。
- **受信リクエスト モニターのバックグラウンドのチェックは、届いたままのリクエストだけを読むようになりました。** 14.0.106 以降、受信リクエスト モニターは最新のリクエストを 2 通りに保持しています。1 つは届いたままのもので、30 秒ごとに実行されるチェックがこれを再評価します。もう 1 つは概要、API、その他すべての読み手が受け取るもので、シークレットと個人データはマスクされています。チェックはこれまで両方を読んでいました。アップグレード中も、14.0.106 より古いサーバーが届いたまま 1 つだけ保持したリクエストを評価し、マスクするためです。今後は届いたままのリクエストだけを、2 つではなく 1 つ読み、これまでどおり評価します。15 からのアップグレードでは何もする必要はありません。14.0.106 以降のすべてのリリースが、各リクエストを両方の形で保持しています。
:::

## OneUptime 14 → 15 へのアップグレード

OneUptime 15 は、保存するシークレットを、データベースのダンプやバックアップを読んだ人には使えないものに保ち、非公開のインシデント、アラート、エピソードを、それを所有する人だけのものにします。マスター API キーとプロジェクトの API キーはハッシュとして保存されて作成時にだけ表示され、プロジェクトがメール、チャットアプリ、Webhook、カスタムドメインのために保存する認証情報は暗号化されて、読み返せなくなります。非公開レコードについての呼び出し、Runbook、修正はそのオーナーから権限を得るようになり、ワークフローは非公開レコードに対して動作しなくなります。14 からアップグレードしてください。まだ 13 の場合は、先に 13 → 14 を行ってください。

アップグレードで既存のキーはハッシュ化され、既存の認証情報は暗号化されるので、それらを使うスクリプト、連携、チャットアプリは変更なしでそのまま動作します。

### 15 で必要な作業

1. **管理者ダッシュボードでマスター API キーを確認している場合は、アップグレードの前にコピーしてください。** 15 以降、そのページにはキーが表示されなくなり、新しいキーを作成すると古いキーは使えなくなります。シークレットマネージャーに保管しているキーについては、何もする必要はありません。
2. **Terraform または OpenTofu で OneUptime を管理している場合は、サーバーと一緒にプロバイダーもアップグレードしてください**（`terraform init -upgrade` を使います。プロバイダーのバージョンは OneUptime のバージョンに従います）。14 のプロバイダーは 15 が返さなくなった認証情報を要求するため、`terraform plan` はすべての `oneuptime_smtp_config` と、ステータスページ、ダッシュボード、フォームのドメインで失敗し、プロバイダーは自身が作成した API キーの `api_key` を次の refresh で失います。
3. **15 が返さなくなった認証情報を、API スクリプトの読み取りから外してください。** `select` でプロジェクトの SMTP 設定の `password`、`clientSecret`、`amazonSesSecretAccessKey`、`sendgridApiKey`、`mailgunApiKey`、`postmarkServerToken`、`resendApiKey` のいずれか、またはカスタムドメインの `customCertificateKey` を指定する読み取りは拒否されます。API キーが表示されるのは、そのキーを作成またはリセットするリクエストだけです。
4. **サーバーがプロキシ経由でインターネットに接続している場合は、プロキシが ID プロバイダー、カレンダー、MCP サーバー、バックアップストレージに到達できるようにしてください。** OIDC によるシングルサインオン、外部カレンダー、MCP サーバー、バックアップは、HTTP で行うサーバーのほかの接続と同じく、`HTTPS_PROXY`、`HTTP_PROXY`、`ALL_PROXY` に設定したプロキシを使うようになりました。自分のネットワーク上の Keycloak、Exchange サーバー、MinIO など、プロキシから到達できないホストは `NO_PROXY` に挙げてください。[その他の送信接続](/docs/self-hosted/private-network-access#その他の送信接続) を参照してください。
5. **送信元がプレーンテキストを送信する受信リクエスト モニターの条件を確認してください。** 15 は JSON ではない `text/plain` のボディをそのテキストとして読みますが、14 はそれを `{}` として読んでいました。そのため、デフォルトの条件では、テキストに `error` が含まれるとそのようなモニターはオフラインになり、インシデントを開きます。`backup failed: error 42` はもちろん、`0 errors` でもそうなります。ワークフローのリクエストボディも、今ではそのテキストです。[リクエストボディを送る](/docs/monitor/incoming-request-monitor#リクエストボディを送る) を参照してください。
6. **非公開のインシデント、アラート、エピソードを所有するチームに、メンバーが呼び出しと Runbook の実行に使う権限を付与し、ワークフローが非公開レコードに対して行っていたことをほかに移してください。** 非公開レコードについての呼び出し、そのレコードでの Runbook の実行、OneUptime AI がそのレコードについて提案した修正への対応は、そのレコードを所有するチームとオーナーとして指定された人から権限を得るようになり、ワークフローのステップは非公開レコードを見ることも変更することもなくなりました。[15 のその他の変更](#15-のその他の変更) を参照してください。
7. **14 のサーバーはすべて早めに置き換えてください。** 15 へのアップグレードは、プロジェクトがメール、チャットアプリ、Webhook 用に保存した認証情報と、カスタムドメインの証明書の鍵をその場で暗号化します（14.1 より前の 14 のリリースからなら、サーバー自身のメール、SMS、通話の認証情報も、14.0.56 より前のリリースからならプロジェクトの Twilio 認証トークンも暗号化します）。その間にまだ動いている 14 のサーバーはそれらを壊れた値として読むため、置き換えられるまで、そのサーバーが送るメール、SMS、通話、チャットメッセージ、Webhook は失敗し、そのサーバーが配信するカスタムドメインは HTTPS に失敗することがあります。Kubernetes では新しい Pod の準備ができるまで古い Pod が応答し、`migrate.hook: true` ではすべてのマイグレーションの間も応答します。14 にロールバックすると、サーバーはそれらを読めません。アップグレード前に取ったバックアップを復元するか、入力し直してください。

### 15 のその他の変更

これらの変更はアップグレード後の OneUptime の動作を変えます。マスター API キー、プロジェクトの API キー、Terraform、または非公開のインシデント、アラート、エピソードを使っている場合は読んでください。

:::details 15 のその他の変更を読む
- **マスターAPIキーはハッシュとして保存され、作成時にだけ表示されます。** このキーはすべてのプロジェクトに root アクセスでき、書かれたままの形で保存されていたため、データベースのダンプやバックアップには使えるキーが含まれていました。現在はハッシュだけが保存され、アップグレードで既存のキーがハッシュ化されます。キーを使うスクリプトや連携は、変更なしでそのまま動作します。 **管理者ダッシュボード > 設定 > APIキー** にはキーが表示されなくなります。キーが設定されているかどうかが表示され、 **キーを作成** または **キーをリセット** で新しいキーが一度だけ表示されるので、その場でコピーしてください。シークレットマネージャーに保管せずにそのページでキーを確認している場合は、アップグレードの前にコピーしてください。アップグレード後は、 **キーをリセット** で新しいキーを作成すると、古いキーは使えなくなります。新しいキーはすぐに使え、 **有効** でオフにできます。API は `masterApiKey` を返さなくなり、API から書き込まれたキーも拒否します。以前のリリースに戻した場合、ページにはキーのハッシュが表示されますが、それはキーではありません。そこで新しいキーを生成してください。
- **プロジェクトの API キーはハッシュとして保存され、それぞれ作成時にだけ表示されます。** キーは書かれたままの形で保存されていたため、データベースのダンプやバックアップには、すべてのプロジェクトの使えるキーが含まれていました。現在はハッシュだけが保存され、アップグレードで既存のキーがハッシュ化されます。キーでサインインするスクリプト、連携、Terraform 構成は、変更なしでそのまま動作します。 **プロジェクト設定 → 詳細 → API キー** では、新しいキーは作成時またはリセット時に一度だけ表示されるので、その場でコピーしてください。キーの代わりに、各キーの末尾の文字が表示されます。API はキーを読み返さなくなります。キーは作成の応答で一度だけ返され、`POST /api-key/:id/reset-key` で新しいキーを作成できます。Terraform または OpenTofu で API キーを管理している場合は、サーバーと一緒にプロバイダーもアップグレードしてください。新しいプロバイダーは作成の応答から `api_key` を state に保持しますが、以前のプロバイダーは次の refresh でそれを消去します。インポートしたキーには、`oneuptime_api_key` データソースと同じく、キーの値がありません。アップグレード中にまだ動作している以前のリリースのサーバーは、キーがハッシュ化されると、置き換えられるまでそのキーを拒否します。以前のリリースに戻した場合、各キーは新しいキーに置き換えられ、キーのページに表示されます。古いキーを使っていたものに新しいキーを渡してください。
- **非公開レコードについて行われる操作もそのオーナーに従い、ワークフローは非公開レコードに対して動作しなくなりました。** 非公開のインシデント、アラート、エピソードについての呼び出し（**オンコールポリシーを実行**、**今すぐ呼び出す**、Slack、Microsoft Teams、Mattermost、OneUptime AI からの呼び出し）、それにリンクされた Runbook の開始やその実行を先に進めること、そして OneUptime AI が提案した修正の承認、ドライラン、却下は、レコードの変更と同じく、そのレコードを所有するチーム、オーナーとして指定された人、またはプロジェクト所有者とプロジェクト管理者から権限を得るようになりました。それ以外の人は理由とともに拒否され、レコードのページではそれらのボタンが理由を示してロックされます。そのレコードのオンコールポリシーの実行、Runbook の実行、修正、そしてそれについてのメール、SMS、通話、プッシュ通知、WhatsApp、Telegram、Slack、Microsoft Teams のメッセージ、Webhook、AI リクエストのログは、そのレコードを読める人だけが読めるようになりました。ワークフローのステップは非公開レコードやそれに属するものを見ることも変更することもなくなり、ワークフローはそのようなレコードで開始されなくなりました。非公開レコードを所有するチームには、メンバーが使うべき呼び出しと Runbook の権限を付与し、ワークフローが非公開レコードに対して行っていたことは、人が行うか、レコード自体のオンコールルールと通知ルールに移してください。[非公開のインシデント、アラート、エピソード](/docs/permissions/index#非公開のインシデントアラートエピソード)を参照してください。
- **Runbook の実行と修正は、そのインシデントやアラートと一緒に削除され、他のレコードは非公開レコードを読める人にだけそれを表示します。** インシデントやアラートを削除すると、どの方法で削除しても、これまで削除されていたメモ、オンコールポリシーの実行、ログに加えて、その Runbook の実行と OneUptime AI が提案した修正も削除されるようになりました。アップグレードでは、すでにインシデントやアラートより後まで残っていた Runbook の実行と修正を削除します。インシデントもアラートも指していない修正、それらの修正が開始した実行、そして Runbook ルールまたは自動修復が開始し、インシデント、アラート、メンテナンスイベントのいずれも指していない実行です。非公開のインシデント、アラート、エピソードを指していてもその一部ではないレコード（Data Security の問題、セキュリティケース、フォームの送信、セッションリプレイなど）は、そのタイトルやその他のフィールドを、それを読める人にだけ表示するようになりました。 非公開レコードについての Runbook の実行や修正のために Runner が実行したコマンドとその出力は、そのレコードを読める人だけが読めるようになり、削除された修正のコマンドはプロジェクト所有者とプロジェクト管理者だけが読めます。 OneUptime AI がチャットのために実行したコマンドは、質問した人だけが読めるようになり、非公開レコードについての調査のコマンドは、そのレコードを読める人だけが読めるようになりました。 [非公開のインシデント、アラート、エピソード](/docs/permissions/index#非公開のインシデントアラートエピソード)を参照してください。
:::

## OneUptime 13 → 14 へのアップグレード

OneUptime 14 はアプリケーションを 2 つのエディションに分け、どちらを実行するかは取得するイメージで決まります。 **Community Edition**（Apache-2.0、タグ `release` と `<version>`）には SAML SSO、OpenID Connect、グローバル SSO、「Require SSO to sign in」が含まれます。リポジトリの `ee/` ディレクトリを含まないため、SCIM プロビジョニング、チームのコンプライアンス設定、監査ログ、管理者ダッシュボードの **ヘルス** ダッシュボード、管理者ダッシュボードの **クエリコンソール** は、このイメージにはまったく含まれません。 **Enterprise Edition**（タグ `enterprise-release` と `enterprise-<version>`）にはそれらが含まれ、実行中に Enterprise ライセンスを確認します。OneUptime 13 ではこの確認は一度も行われていませんでした。シングルサインオンはこのライセンスに依存しません。

上の [Community Edition と Enterprise Edition のイメージ](#community-edition-と-enterprise-edition-のイメージ) がこの変更のリファレンスです。各エディションの内容、デプロイの種類ごとに設定する内容、ライセンスの働きを説明しています。このセクションはアップグレードそのものです。13 からアップグレードしてください。まだ 12 の場合は、先に 12 → 13 を行ってください。

どちらのエディションでも、削除されるものはありません。シングルサインオンは両エディションで同じように動作し、SSO と OIDC の設定、「Require SSO to sign in」の設定はそのまま保持されます。SCIM の設定と、これまでに記録された監査ログはデータベースに残ります。Community Edition はそれらを提供しないだけで、どちらの方向にエディションを切り替えてもマイグレーションは不要です。

### 必要な作業

1. **このインストールで実行するエディションを決めます。** SCIM プロビジョニング、チームのコンプライアンス設定、監査ログを使っている場合、または管理者ダッシュボードの **ヘルス** ダッシュボードが必要な場合は Enterprise Edition です。それ以外は決めることはありません。Community Edition はすでにお使いのもので、SAML SSO と OpenID Connect を含みます。
2. **Helm では、値ファイルでエディションを設定します:** `image.type: enterprise-edition`（既定値は `community-edition`）。`image.tag` には触れないでください。チャートが自動で `enterprise-` という接頭辞を付けるため、`image.tag: release` は `oneuptime/app:enterprise-release` を取得します。この値は新しいものではありません。すでに `enterprise-edition` を使っている場合は、変更する必要はありません。すでに取得しているタグに `ee/` が含まれるようになりました。
3. **Docker Compose では、`config.env` で `APP_TAG=enterprise-release` を設定します**（バージョンを固定するには `enterprise-<version>`）。`APP_TAG=release` は Community のイメージです。13 のインストールを止める要因はこれだけです。13 では、Compose での Enterprise のインストールは `APP_TAG=release` と `IS_ENTERPRISE_EDITION=true` の組み合わせでしたが、この組み合わせは、SCIM プロビジョニングと監査ログの記録を黙って止めた Community Edition として起動する代わりに、 **起動を拒否する** ようになりました。`IS_ENTERPRISE_EDITION=true` である限り、`npm run update` が代わりに `APP_TAG` を書き換え（`release` は `enterprise-release` に、固定した `13.0.8` は `enterprise-13.0.8` になります）、変更内容を表示します。代わりにイメージを手動で取得する場合は、先に自分で `APP_TAG` を設定してください。
4. **Enterprise Edition では、ライセンスを有効化します。** ライセンスのないインストールは、Enterprise Edition の初回起動から数えて 14 日間の試用期間を得ます。アップグレードの場合、これは OneUptime を最初にインストールした日ではなく、アップグレードした日です。マスター管理者が管理者ダッシュボードの 設定 > ライセンス から有効化します。ネットワークから隔離されたインストールは、代わりに署名付きトークンで有効化します。[ライセンス](/docs/self-hosted/enterprise#ライセンス) を参照してください。
5. **ID プロバイダーが SCIM でユーザーをデプロビジョニングしている状態で、このインストールを Community Edition で実行する場合は、アップグレードの前にアクセス権を持つユーザーを確認してください。** SCIM のデプロビジョニングが止まるため、ID プロバイダーで削除したユーザーも OneUptime のアカウントを保持します。そのユーザーに「Require SSO to sign in」が適用されていない限り、そのアカウントのメールボックスにまだアクセスできる人は、「パスワードを忘れた場合」からパスワードを設定してサインインできます。先にそのユーザーを削除してください: [Enterprise から Community への切り替え](/docs/self-hosted/enterprise#enterprise-から-community-への切り替え)。
6. **Ping、Port、SSL モニターで IPv6 アドレスを監視している場合は、アップグレード後にそれらのモニターを保存し直してください。** 14 より前に保存したターゲットは、切り詰められて保存されている可能性があります。[IPv6 の Ping、Port、SSL モニター](#ipv6-の-pingportssl-モニター) を参照してください。
7. **OneUptime AI がリポジトリのコードを修正している場合は、グローバル Runner をオンのままにしてください。** グローバル Runner が、共有 Runner が行っていた AI コード修正を担当するようになり、Docker Compose の `runner` サービスとチャートの `runner` デプロイメントはなくなりました。`GLOBAL_RUNNER_REPLICAS=0` または `globalRunner.enabled: false` を設定している場合は、グローバル Runner をオンに戻すか、それらのリポジトリに Code で[独自の Runner を選んでください](/docs/ai/ai-agent#リポジトリの-runner-を選ぶ)。Helm では、values から `runner:` を削除し、`runner.keda` を `globalRunner.keda` に移してください。

### エディション: 変わったことと変わらないこと

| | 13 まで | 14 から |
| --- | --- | --- |
| エンタープライズのコード | すべてのイメージに含まれ、`IS_ENTERPRISE_EDITION=true` で有効化 | `ee/` にあり、`enterprise-` イメージにだけ含まれる |
| Helm での切り替え | `image.type` | `image.type`。変更はないが、イメージの中身が異なるようになった |
| Compose での切り替え | `IS_ENTERPRISE_EDITION=true` | `APP_TAG=enterprise-release` |
| Enterprise ライセンス | 実行中に確認されることはなかった | 起動時と 1 日 1 回確認される |
| SSO と OIDC のエンドポイント | 両エディションで同じパス | 両エディションで同じパス。ライセンスの状態にかかわらない |
| SCIM のエンドポイント | 両エディションで同じパス | Enterprise では同じパス。Community では `404` |
| エンタープライズの設定 | 保存され、適用される | どちらでも保存され、Enterprise で適用される |

マイグレーションが 1 つ実行されます。1 行しかない `GlobalConfig` テーブルへの、NULL を許容する列 `enterpriseEditionFirstSeenAt` の追加で、すぐに終わります。ClickHouse のマイグレーションはなく、削除されるものもなく、どちらの方向にエディションを切り替えてもマイグレーションは不要です。

### Enterprise Edition でのライセンスの流れ

- **ライセンスのないインストール** は、Enterprise Edition の初回起動から数えて 14 日間の試用期間で動作します。試用期間中はすべてのエンタープライズ機能が動作し、終了前にはエディションラベルが警告します。試用期間は評価用です。Enterprise Edition を本番環境で使うには、OneUptime Enterprise License に基づくサブスクリプションが必要です。
- **期限が切れるライセンス** には、期限日から 30 日間の猶予期間があり、その間はすべてのエンタープライズ機能が動作し、エディションラベルが警告します。
- **試用期間の後、またはその猶予期間の後**、ライセンスが有効化されるまで: ID プロバイダーからの SCIM リクエストは拒否され、監査ログは記録を止めます。エンタープライズの設定は読み取り専用になります。引き続き表示と削除、SCIM のベアラートークンのリセットはでき、インシデント対応で必要なのはこれです。管理者ダッシュボードの Health ダッシュボードと Query Console はロックされます。
- **削除されるものはなく、中核の監視にはまったく影響しません。** モニター、アラート、インシデント、オンコール、ステータスページ、テレメトリはライセンスの対象外で、サインインも同様です。SSO と OIDC によるサインイン、「Require SSO to sign in」、マスター管理者を含むすべてのユーザーのパスワードによるサインインは、ライセンスの状態にかかわらず同じように動作します。ライセンスを有効化すると、再起動なしで、すでにある設定のまま SCIM プロビジョニングと監査ログの記録が元に戻ります。
- **すでにお持ちのライセンスキーは受け付けられます**。「unverified」のライセンスとして扱われ、期限日と席数の上限はライセンスサーバーがこのインストールにすでに伝えた内容に基づき、その期限の後に同じ 30 日間の猶予期間を得ます。今後発行されるライセンスは署名付きで、アプリケーション自体が検証します。このアップグレードのために新しいキーは必要ありません。
- **このインストールが期限を一度も記録していないキー** は、止まらずに試用期間中は動作し続けます。ライセンスサーバーはキーと期限日を別々に書き込むため、期限を一度も伝えられていないキーを持つインストールがありえます。そのようなインストールは、ライセンスのないインストールとまったく同じに扱われます。Enterprise Edition の初回起動から数えて 14 日間の試用期間中はすべてのエンタープライズ機能が動作し、試用期間の後は上と同じものが止まります。ライセンスがこの状態の間は、インストールが持つライセンスの記録がすでに不完全なため、席数の上限は適用されません。マスター管理者が 設定 > ライセンス からライセンスを有効化し直すか、毎日のライセンス同期が oneuptime.com から期限を取得すれば、再起動なしで元に戻ります。

状態の完全な表は [ライセンスの期限切れまたは未設定のとき](/docs/self-hosted/enterprise#ライセンスの期限切れまたは未設定のとき) にあります。

### Docker Compose: イメージタグを選ぶ

```bash
git checkout release # Please make sure you're on release branch.
git pull
npm run update
```

- **`IS_ENTERPRISE_EDITION=true` である限り、`npm run update` は `APP_TAG` を** 同じバージョンの Enterprise のイメージに移し、変更内容を表示します。コメントと引用符は保持され、すでに `enterprise-` タグになっている `APP_TAG` には触れず、2 回目の実行では何も変更しません。
- **イメージを手動で取得するとこの処理は行われず**、アプリケーションは起動時に、設定すべき内容を正確に示すエラーで終了します。Enterprise Edition を使い続けるなら `APP_TAG=enterprise-<version>`、Community Edition を実行するなら `IS_ENTERPRISE_EDITION=false` です。
- **意図的に Community Edition に移行するには**、`APP_TAG=release` と `IS_ENTERPRISE_EDITION=false` を設定します。ID プロバイダーが SCIM でユーザーをデプロビジョニングしている場合は、先に上の 5 を読んでください。
- このリリースのために `config.env` で変更する必要があるものはほかにありません。

### Helm: イメージの種類を選ぶ

```bash
helm repo update
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

- **すでに `image.type: enterprise-edition` のインストールは、値を変更する必要はありません。** チャートは以前からタグに接頭辞を付けています。新しいのは、`enterprise-` イメージに `ee/` が含まれる点です。このリリースから、上の流れに従ってライセンスが適用されます。
- **`image.tag: release` が既定値です**。そのため、浮動タグのままのチャートは、値を変更しなくても次のアップグレードで 14 に移行します。そのインストールで `community-edition` のまま SCIM を設定している場合は、同じアップグレードで `image.type: enterprise-edition` を設定してください。
- **`IS_ENTERPRISE_EDITION` は引き続きチャートが出力します**。`image.type` から導き出されるため、両者が食い違うことはありません。これは何も制御しません。Community のイメージで `extraEnv` を使って `true` を強制しても、アプリケーションが起動を拒否するだけです。チャートで `ONEUPTIME_EDITION` を設定しないでください。
- **チャートのプローブは再び `probes.<key>.allowPrivateNetworkMonitors` に従います**（[#3879](https://github.com/OneUptime/oneuptime/issues/3879)）。設定しない限り何も変わらず（既定値は `false` のまま）、チャートのプローブはグローバルプローブなので、インスタンス上のすべてのプロジェクトのモニターに適用されます。ループバック、リンクローカル、`169.254.169.254` は、何を設定してもブロックされたままです。

### 14 のその他の変更

これらの変更はアップグレード後の OneUptime の動作を変えますが、ほとんどは何の作業も必要ありません。個別の権限で構成したカスタムロールや API キー、インシデント・アラート・メンテナンスの独自の状態、Terraform や API、SSO、Slack や Microsoft Teams のアプリを使っている場合、または動作するメールサーバーがないサーバーを運用している場合は読んでください。

:::details 14 のその他の変更を読む
- **OTLP の取り込みは、キューが受け付けてからバッチを確認応答します。** 13 は先に `200` を返してから後でキューに入れていたため、キューが拒否したバッチは黙って失われていました。14 は代わりに `Telemetry queue unavailable. Please retry.` とともに `503` を返し、gRPC のエンドポイントは `UNAVAILABLE` を返します。どちらも再試行でき、エクスポーターは再試行します。これはログ、メトリクス、トレース、プロファイルに適用されます。何もする必要はありませんが、以前はデータが消えていた場所で、エクスポーターの再試行とキューのバックプレッシャーが見えるようになりました。取り込み容量を見積もる場合は知っておくと役立ちます。
- **管理者ダッシュボードの Health ダッシュボードと Query Console には Enterprise Edition が必要です**。PostgreSQL と Valkey のヘルスアラートも同様です。13 では `IS_ENTERPRISE_EDITION=true` だけで使えたため、これらを使っていた Community のインストールにとっては目に見える機能の喪失です。ClickHouse の容量監視とその削除処理、マイグレーションの状態、グローバルプローブ、サポートバンドルは両エディションにあります。
- **プローブのプロキシ経由で IP アドレスにアクセスする HTTPS モニターが、再び動作するようになりました。** プローブは IP アドレスを TLS のサーバー名として送っていましたが、これは有効なサーバー名ではなく Node が即座に拒否するため、`PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` を設定したグローバルプローブからの `https://<private IP>` のモニターはハンドシェイクに失敗していました。現在、プローブは IP のターゲットに対してサーバー名を省略し、IP 自体に対して証明書を検証します。ホスト名のターゲットは変わりません。
- **`oneuptime` CLI は本当のバージョンを報告します**。`--version` でプレースホルダーではなく実際のバージョンを返します。
- **新しいアラートやエピソードは、作成時に指定した状態で始まります。** API、Terraform（`current_alert_state_id`、`current_incident_state_id`）、ワークフローは、ダッシュボードの **初期状態** フィールドと同じように、アラート、アラートのエピソード、インシデントのエピソードが始まる状態を指定できます。以前はその状態がプロジェクトの作成時の状態に置き換えられていたため、それを設定した Terraform の構成は計画と異なる値を受け取っていました。状態を指定しない作成は引き続き作成時の状態で始まり、ほかのプロジェクトの状態は拒否されます。[新しいレコードが始まる状態](/docs/api-reference/api-reference#新しいレコードが始まる状態) を参照してください。
- **確認済みまたは解決済みとして作成されたレコードは、誰も呼び出しません。** **初期状態**、テンプレートの開始状態、API、Terraform、ワークフローのいずれかで、後の状態で作成されたインシデント、アラート、エピソードは、オンコールポリシーを実行しなくなりました。代わりにフィードにその旨が記録されます。解決済みとして作成されたものは、エピソードへのグループ化、修復、OneUptime AI による調査、Slack や Microsoft Teams のチャンネルの作成も行われなくなり、解決済みとして作成されたインシデントはモニターのステータスと監視に手を触れず、SLA も開始しません。確認済みとして作成されたものは、すでに応答済みとして SLA を開始します。モニターが開くものすべてを含め、作成時の状態で作成されたレコードは変わりません。[確認済みまたは解決済みとして宣言されたインシデント](/docs/incidents/declaring-incidents#確認済みまたは解決済みの状態で宣言されたインシデント) を参照してください。
- **解決済みの状態より後の状態は、どこでも解決済みとして数えられます。** 解決済みの状態より後に置いた状態（たとえば **解決済み** の下の **Closed** という状態）にあるインシデント、アラート、エピソードは、場所によって解決済みと数えられたり未解決と数えられたりしていました。現在はすべてが 1 つのルールに従います。プロジェクトの解決済みの状態と、その後のすべての状態は解決済みです。そのような状態のレコードは、 **アクティブなインシデント** と **アクティブなアラート** の一覧とサイドメニューのカウンター、ダッシュボードのインシデントとアラートの一覧、アクティブなエピソード、モバイルアプリの未解決レコードの一覧から外れます。Slack と Microsoft Teams のサマリーはそれらを解決済みとして数え、ステータスページのタイムラインはそのような行を解決済みとして表示します。インシデントやアラートがそのような状態にあるモニターや SLO バーンレートのルールは、以前は古いものをまだ未解決とみなしていましたが、次に発火したときに新しいものを開きます。インシデントをそのような状態に直接移すと **解決済み** と同じように解決し、 **解決済み** より後に移しても、エピソードを再オープンしたり、インシデントの新しい SLA を開始したりしなくなりました。独自の状態がすべて解決済みの状態より上にあるプロジェクトでは、変化はありません。[アクティブなインシデントの一覧](/docs/incidents/states-and-severities#アクティブなインシデントの一覧) を参照してください。
- **確認済みの状態より後の状態は、どこでも確認済みとして数えられます。** 確認済みと解決済みの状態の間に置いた状態（たとえば **確認済み** の下の **Investigating** という状態）にあるインシデント、アラート、エピソードは、すでにオンコールの呼び出しを止めていましたが、モバイルアプリと Microsoft Teams はまだ **Acknowledge** を表示しており、その状態のアラートやエピソードを（Teams、Slack、オンコールページから）確認すると **確認済み** に戻っていました。現在はすべてが 1 つのルールに従います。プロジェクトの確認済みの状態、その後のすべての状態、解決済みの状態は確認済みとして数えられます。そのようなレコードには **Acknowledge** がどこにも表示されず、確認しようとしても元に戻すのではなく拒否されます（"... is already acknowledged."）。そのレコードについて自分の呼び出しを確認した対応者は、単にその呼び出しを完了します。レコードをそのような状態に直接移すと、インシデントの SLA が応答済みになり（以前はインシデントが解決されるまで未応答のままで、応答目標に違反することがありました）、概要の確認までの時間、 **Time to Acknowledge** メトリクス、測定値、Slack と Microsoft Teams のサマリーの MTTA で、その確認として数えられます。確認されずに解決されたレコードは、概要がすでに示していたとおり、解決された時点で確認済みとして数えられるようになりました。 **確認済み** の一覧フィルターもそれらの状態のレコードを表示し、 **Time in State** メトリクスの `isAcknowledgedState` 属性はそれらに対して `true` です。独自の状態がすべて確認済みの状態より上にあるプロジェクトでは、変化はありません。[確認で行われること](/docs/incidents/states-and-severities#確認が行うこと) を参照してください。
- **エピソードは、インシデントやアラートと同じルールで状態を移ります。** インシデントやアラートのエピソードは、ダッシュボードの状態タイムライン、Slack、Microsoft Teams、API、Terraform から状態の一覧の上の方へ戻すこと（たとえば解決済みのエピソードを **確認済み** に戻すこと）ができ、その移動はエピソードのインシデントやアラートにも伝わっていました。現在は、順序でエピソードの現在の状態より前にある状態への移動は、インシデントが受けるのと同じエラーで拒否され（"Episode cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of incident states."）、何も変わりません。グループ化ルールの **最近解決したエピソードを再オープンする** オプションは、OneUptime 自身の移動として、引き続きエピソードを再オープンします。誤って設定した状態を直すには、インシデントと同じように、エピソードの状態タイムラインからその行を削除します。エピソードは残った最後の行の状態に戻り、エピソードを解決した行を削除すると解決時刻がクリアされます。エピソードは、各インシデントやアラートを、それ自身の状態が進む先にだけ移します。すでにその状態かそれより先にあるものは、その場にとどまります。
- **レコードの現在の状態の書き込みも同じルールに従います。** API や Terraform（`currentIncidentStateId`、`currentAlertStateId`、`currentScheduledMaintenanceStateId`）でインシデント、アラート、エピソード、メンテナンスイベントの現在の状態を更新したとき、それがレコードを一覧の上の方へ戻すものであれば、何も保存される前に同じエラーで拒否されます。以前は書き込みがレコードに届いた後で状態タイムラインがそれを拒否していたため、レコードはタイムラインに一度もなかった状態のままになっていました。インシデントのエピソードの状態を書き込むと、アラートのエピソードの状態の書き込みがすでにそうしていたように、エピソードの状態タイムラインに記録され、そのインシデントが移動するようになりました。以前の状態を設定する Terraform のプランは apply で失敗します。状態は順序どおりに設定するか、状態タイムラインの行で状態を変更してください。
- **Slack と Microsoft Teams の Change State は、レコードが次に移れる状態だけを表示します。** 到達できる最後の状態にあるレコードには、どれを選んでも拒否されるフォームの代わりに "There is no later state to move this incident to." という応答が返ります。ダッシュボードのヘッダーにある **変更後の状態** メニューも同じルールに従います。
- **一覧の上の方へ戻されたメンテナンスイベントのエラーは、ほかと同じ書き方になりました:** "Scheduled Maintenance cannot transition to Scheduled state from Ongoing state because Scheduled is before Ongoing in the order of scheduled maintenance states."（以前は `ScheduledMaintenance` と `scheduledMaintenance states` でした）。古い文言と照合していたスクリプトは新しい文言に合わせる必要があります。[順序は実際の制約](/docs/incidents/states-and-severities#順序は表示上の好みではなく実際の制約) を参照してください。
- **インシデントを解決すると、そのインシデントが保持しているモニターだけが戻ります。** OneUptime は、インシデントがモニターのステータスを保持しているかどうかを記録するようになりました。一度解決されてから再オープンされたインシデントは、もう一度解決されてもモニターを稼働中に戻さなくなったため、その間にモニターが受けたステータス（プローブ、メンテナンス、手動設定によるもの）はそのまま残ります。インシデントが開いている間にそのモニターや、モニターを移すステータスを変更すると、インシデントは再びそれらを保持します。アップグレード前のインシデントは、これまでどおり次の解決時にモニターを戻します。[解決で行われること](/docs/incidents/states-and-severities#解決が行うこと) を参照してください。
- **インシデントやアラートのエピソードは、エピソードのメンバーを通じてだけ設定されます。** `incidentEpisodeId` と `alertEpisodeId`（およびリレーション `incidentEpisode` と `alertEpisode`）は読み取り専用です。API、Terraform（`incident_episode_id`、`alert_episode_id`）、MCP ツール、ワークフローは、レコードをエピソードに追加せずにこれらを書き込めていたため、エピソードの概要に、その **メンバー** ページにないインシデントやアラートが表示されたり、エピソードを設定して作成したレコードがグループ化されなかったりしていました。これらを送る作成や更新は拒否されるようになり、エピソードのメンバーを案内するメッセージが返ります。`POST /api/incident-episode-member`（または `/api/alert-episode-member`）でレコードを追加し、そのメンバーを削除して外すと、エピソードへの参照もそれに従います。読み取りは変わりません。`incident_episode_id` や `alert_episode_id` を設定している Terraform の構成は、これらを読み取るだけになったプロバイダーにアップグレードしたらすぐに、その設定を削除する必要があります。メンバーシップはリソース `oneuptime_incident_episode_member` と `oneuptime_alert_episode_member` で管理します。[インシデントやアラートが属するエピソード](/docs/api-reference/api-reference#インシデントやアラートが属するエピソード) を参照してください。
- **新しい着信のエスカレーションルールの呼び出し時間は、30 秒ではなく 20 秒です。** 多くの電話は応答のない着信を 30 秒以内に留守番電話に送り、応答した留守番電話は、着信を次のルールに渡さずにそこで通話を終えてしまいます。ダッシュボードの **呼び出し時間（秒）** フィールド、API（`escalateAfterSeconds`）、Terraform プロバイダー（`escalate_after_seconds`）は、新しいルールを 20 で開始するようになりました。既存のルールは呼び出し時間を保持します。アップグレードで変わるのは列の既定値だけです。`escalate_after_seconds` を省略している Terraform の構成は、プロバイダーをアップグレードするとすぐに、管理しているルールについて `30 -> 20` を計画します。30 を保つには `escalate_after_seconds = 30` を設定してください。[着信ポリシー](/docs/on-call/incoming-call-policy) を参照してください。
- **Slack と Microsoft Teams のサマリーは、時計が切り替わっても同じ時刻を保ちます。** サマリーにはタイムゾーンがあり、スケジュールはその時計で読み取られるようになりました。これまではスケジュールが UTC で読み取られていたため、ベルリンで 09:00 に設定したサマリーは、冬時間に戻ると現地で 08:00 に届いていました。アップグレードでは、既存の各サマリーに、作成者のプロフィールのタイムゾーン（ダッシュボードがそのサマリーを表示していた時計）を設定し、タイムゾーンを持つ作成者がいない場合（API キーが作成した場合）は、これまで読み取られていた UTC を設定します。アップグレード中に次回の送信がずれることはありません。次回の送信からは、1 時間ずれていたサマリーは最初のサマリーの時刻に戻り、29 日から 31 日の月次サマリーが 28 日にずれることもなくなります。API と Terraform（`timezone`）は IANA タイムゾーン名を受け付けます。タイムゾーンなしで作成したサマリーは作成者のプロフィールのタイムゾーンを、API キーが作成した場合は UTC を受け取り、タイムゾーンでない名前は拒否されます。[サマリー](/docs/workspace-connections/slack#サマリー) を参照してください。
- **インシデントやアラートのフィードの「更新」エントリには、変更されたものだけが記録されます。** タイトルだけを変更して **インシデントの詳細** カードを保存したときや、API クライアント、ワークフロー、スクリプトがインシデントやアラートをそのまま書き戻したときに、それが持っていたタイトル、説明、根本原因、修復メモ、ラベルを繰り返すエントリが追加され（インシデントやアラートの Slack と Microsoft Teams のチャンネルにも投稿されていました）、ラベルや **リマインダーを送信** スイッチを含む書き込みは、何も変わらなくてもリマインダーの間隔を再開していたため、頻繁に編集されるインシデントはリマインダーを先延ばしし続けていました。現在は、変更された値ごとに 1 行が書き込まれ、何も変わらなかった保存では何も書き込まれません。リマインダーのルールが再適用されて間隔が再開されるのは、重大度かラベルが変わったとき、または **リマインダーを送信** を切り替えたときだけです。同じように読めるテキストは（改行と前後の空白を除いて）同じとみなされ、ラベルは順序にかかわらず同じ集合とみなされます。アラートは、以前はタイトルが一緒に変わらない限り失われていた、ページで変更された根本原因も記録するようになり、空にした説明、根本原因、修復メモも記録します。すべてのラベルの削除は "All labels removed." と記録されます。[フィードに記録される内容](/docs/incidents/notes-owners-and-feed#フィードが記録するもの) を参照してください。
- **メンテナンスイベントやモニターのフィードの「更新」エントリにも、変更されたものだけが記録されます。** 何も変更せずにイベントの **メンテナンスの詳細** カードや **影響を受けるリソース** カード、モニターの詳細を保存したときや、API クライアント、ワークフロー、Terraform、スクリプトがイベントやモニターをそのまま書き戻したときに、それが持っていたタイトル（モニターの名前）、期間、説明、リマインダー、ステータスページ、影響を受けるリソース、ラベルを繰り返すエントリが追加され（その Slack と Microsoft Teams のチャンネルにも投稿されていました）、イベントのラベルや **リマインダーを送信** スイッチを含む書き込みは、そのリマインダーの間隔を再開していました。現在は、変更された値ごとに 1 行が書き込まれ、何も変わらなかった保存では何も書き込まれません。イベントのリマインダーのルールが再適用されるのは、そのラベルが変わったとき、または **リマインダーを送信** を切り替えたときだけです。時刻は、書き方にかかわらず同じ瞬間を表していれば同じとみなされ、リマインダー、ステータスページ、影響を受けるリソース、ラベルは順序にかかわらず同じ集合とみなされます。イベントの説明、リマインダー、ステータスページ、ラベル、またはモニターの説明やラベルを空にしたことも記録されるようになり、モニターの名前、説明、ラベル名は Markdown として読まれずに入力どおりに表示されます。 **予定** から **進行中** と **終了** の間に置いた独自の状態へ直接移したイベントは、 **進行中** と同じように始まるようになりました。モニターは、これまでそのままだった代わりに、イベントの **変更後のモニターステータス** に移ります。[メンテナンスイベント](/docs/status-pages/subscribers#メンテナンスイベント) を参照してください。
- **進行中より前の独自の状態にあるメンテナンスイベントは、予定の時刻に始まり、今後の予定として一覧に表示されます。** **予定** から **進行中** より上に置いた独自の状態（たとえば "Confirmed" という段階）に移したメンテナンスイベントは、 **開始日時** になっても開始されませんでした。誰かが手動で移すまで、モニターはメンテナンスに入らず、オーナーと購読者にも通知されませんでした。ステータスページとその RSS および Atom フィードの今後のイベント、Microsoft Teams アプリの定期メンテナンスからも消え、イベント前の購読者へのリマインダーは破棄されていました。現在は、 **予定** のままのイベントと同じように予定の時刻に始まり、それまでは今後のイベントとして一覧に表示され、リマインダーも送られます。そのような状態にあり、開始時刻がすでに過ぎたイベントは、アップグレード後 1 分以内に開始され（ **終了日時** も過ぎていれば 1 分後に終了され）、すべての開始と終了と同じようにオーナーと購読者に通知されます。そのため、アップグレードの前に、取り残されたそのようなイベントを先に進めるか削除してください。 **予定** より前に置いた独自の状態（下書きや承認の段階）は、これまでどおり人の判断に委ねられます。あわせて 4 つの小さな変更があります。イベントの状態が変わるたびに、それが対象とするネットワークサイトのステータスがすぐに計算されるようになりました。現在の状態のエントリが **状態タイムライン** から削除されたためにイベントが戻る場合も同様で、これまでは戻る場合に 5 分ごとのスキャンを待っていました。イベントは **完了** とその後に置いたすべての独自の状態（"Archived"）で完了とみなされます。リマインダーのルールを変更しても、オーナーへのリマインダーがそのイベントに再スケジュールされることはなくなり、Microsoft Teams はメモに変えるリアクションを探すときにそのイベントを終了済みとして扱い、フィードとステータスページのタイムラインはそのイベントを完了済みとして示します。イベントの **測定値** カードは、ヘッダーと同じように、 **終了** より後に置いた独自の状態にあるイベントを終了済みとして扱い、「終了の状態に入ること」と「完了の状態に入ること」は、イベントが終了または完了している状態への移行を指すため、 **進行中** から直接完了したイベントはそこで終了を記録します。また、4 つの組み込みフラグのうち複数を持つ状態は、イベントのヘッダーとサーバーで同じように読まれるようになりました。独自の状態のないプロジェクトで変わるのは、ネットワークサイトと測定値だけです。[メンテナンスイベント](/docs/status-pages/subscribers#メンテナンスイベント) を参照してください。
- **進行中より後の独自の状態にあるメンテナンスイベントは、どこでも進行中として数えられます。** **進行中** から **終了** より上に置いた独自の状態（たとえば "Verifying" という段階）に移したメンテナンスイベントは、モニターをメンテナンス中に保っていましたが、それ以外はどこも進行中とみなしていませんでした。ステータスページの概要からは完全に外れ、そのイベントが対象とするネットワークサイトとテレメトリの系列はミュートされなくなり、そのモニターの SLO バーンレートのアラートは発火し、 **定期メンテナンス** と **ホーム** の下の **進行中** の一覧、そのメニューのバッジ、 **実施中のメンテナンス** タイルからも外れ、Microsoft Teams アプリにも表示されず、 **終了日時** になっても何も終了させませんでした。誰かが移すまで、モニターをメンテナンス中にしたままその状態にとどまっていました。現在はすべてが 1 つのルールに従います。イベントは、進行中の状態と、 **進行中** と **終了** の間に置いたすべての独自の状態で進行中です。そのようなイベントは進行中のものと同じように **終了日時** に終了し、 **イベントの終了時** がオンなら購読者に通知します。そのため、終了時刻を過ぎて "Verifying" にとどまっているイベントは、アップグレード後 1 分以内に終了されます。 **終了** より後に置いた独自の状態（"Reviewing"）は終了済みです。 **進行中** や "Verifying" からそこへイベントを移すと、これまではモニターがずっとメンテナンス中のままでしたが、 **終了** と同じように終了するようになり、イベントのヘッダーはそのイベントに **「終了」にする** を表示しなくなりました。 **進行中** より前に置いた状態は、引き続き開始を待ちます。イベントを、開始または終了させる独自の状態に手動で移すと、 **「進行中」にする** や **「終了」にする** と同じように **ステータスページの購読者に通知** が実行されます。ステータスページの予定イベントのページとその RSS および Atom フィードは、ページの履歴期間より前に始まった進行中のイベントも表示します。独自の状態がすべて **進行中** より前にあるプロジェクトでは、変化はありません。あわせて 3 つの小さな修正があります。リマインダーのルールが開始を待つ場合、イベントの **開始日時** を移すと最初のリマインダーも一緒に移ります。モニター以外の最後の影響を受けるリソースを外すと、フィードに "No other affected resources." と記録されます。タイムゾーンなしで書かれた **開始日時** や **終了日時** は、保存されるときと同じく UTC として比較されるため、UTC 以外で動作しているサーバーが、実際にはなかった移動を記録することはなくなりました。[メンテナンスイベント](/docs/status-pages/subscribers#メンテナンスイベント) を参照してください。
- **シークレットをそのまま保存し直しても、何も変わりません。** モニターのシークレット、ワークフローの変数、Runbook のシークレットや認証情報、LLM プロバイダーの API キー、OIDC のクライアントシークレットなど、OneUptime が暗号化して保存する値は保存のたびに暗号化し直されるため、それらを変更せずに送り返す保存が変更のように見えていました。レコードの **On Update** ワークフローを実行し、開いているダッシュボードにレコードを送り、監査ログにエントリを追加していました。そのまま書き戻された値は変更なしとみなされるようになりました。新しい値は引き続きこの 3 つをすべて行い、暗号化されたまま保存されます。
- **OneUptime Cloud では、プランを下回ると API キーが動作しなくなり、SCIM はユーザーの削除だけを行います。** プロジェクトの API キーには **Growth** が必要で、その SCIM 接続（プロジェクトとそのステータスページのもの）には **Scale** が必要です。これまでは、試用期間が終わったりプロジェクトが下位のプランに移ったりしても動作し続けていました。現在は、プロジェクトの API キーを使ったすべてのリクエスト（REST API、Terraform、CLI、API キーで接続した MCP クライアント）は、プランを示すメッセージとともに `402` で拒否され、ユーザーやグループを追加または変更する SCIM リクエストはすべて、SCIM のエラー形式で `402` で拒否されます。SCIM はどのプランでもユーザーの無効化、削除、除去を続けるため、去った人はやはりアクセスを失います。削除されるものはありません。プロジェクトがプランに戻れば、1 分以内にそのまま完全に動作するようになります。プランの変更でこれらが止まるとプロジェクト所有者にメールが届き、すでにこれらのプランを下回っていたプロジェクトのオーナーには、このアップグレードの後に、何が止まったか、どう再び有効にするかを伝えるメールが 1 通届きます。 **プロジェクト設定** > **請求と請求書** > **請求** には、下位のプランで止まる、または制限される数が表示されます。サインインするユーザー、サインインで接続した MCP クライアント、テレメトリの取り込みキー、プローブのキー、エージェントのキーには影響がなく、セルフホスト版のインストール（プランなし）では変化はありません。[プランを下回った API キーと SCIM](/docs/api-reference/api-reference#プラン未満の-api-キーと-scim) を参照してください。
- **テキストとして書かれたスイッチは、保存されるスイッチそのものになり、何も変えない保存は何も開始しません。** API、Terraform、ワークフローは、オン/オフのフィールドをテキストまたは数値で送れます。オンは `"true"`、`"yes"`、`"on"`、`"1"`、`1`、オフは `"false"`、`"no"`、`"off"`、`"0"`、`0` です。データベースは常にこれらをオンまたはオフとして保存していましたが、OneUptime 自身はテキストを読んでいました。`"isVisibleOnStatusPage": "true"` で送ったメンテナンスイベントは画像が非公開のままステータスページに表示されたため、そこで画像が読み込まれず、`"isArchived": "false"` で送ったモニターはアーカイブされないままなのに、誰がいつアーカイブしたかが記録されていました。現在は、OneUptime が読み取るすべての場所で、これらの値はデータベースが保存するオンまたはオフになります。`"maybe"`、`""`、`2` のようにデータベースが保存できない値は、サーバーエラーではなく、フィールドを示すメッセージ（`isEnabled must be true or false.`）とともに `400` で拒否されます。これには、以前は既定値として読まれていた、SLO バーンレートのルールのアラートとインシデントのオプションに対する `""` も含まれます。レコードがすでに持つ値（オフとして送ったオフのスイッチ、0 として送った 0 のカウント、順序だけが違う同じラベル）でレコードを書き戻しても、 **On Update** ワークフローは実行されず、リアルタイムの更新も送られず、監査ログにエントリも追加されなくなりました。実際の変更のエントリには、変更されたフィールドだけが記載されます。ワークフローの **Fields to watch** は、更新で変わったフィールドだけを検知し、そのすべての変更を検知するようになりました。スイッチを監視するワークフローは、以前は見逃していた、スイッチがオフになったときにも実行されます。[スイッチ](/docs/api-reference/api-reference#スイッチ) を参照してください。
- **Runner はプロジェクト設定から Runbook に移りました。** Runner は **Runbook → Runner**（`…/runbooks/runners`）に、Runner の認証情報は **Runbook → Runner → 認証情報**（`…/runbooks/runner-credentials`）に、その手順を実行する Runbook の隣に置かれるようになりました。古い URL `…/settings/runners` と `…/settings/runner-credentials` はリダイレクトされるため、ブックマークは引き続き使えます。ほかに変わることはありません。Runner は ID、キー、機能、権限を保持し、引き続き AI コード修正と AI 修復コマンドを実行します。このリリースより古い Runner のイメージは、ログメッセージにまだ "Project Settings > Runners" と書き出します。これは Runbook → Runner と読み替えてください。
- **リアルタイムの更新は、それを開いたサインインとともに終わり、すべてのリクエストと同じ条件を求めます。** 開いているページのリアルタイムの更新（ヘッダーのカウンター、ライブログ、AI チャット）は、そのサインインが終わると止まるようになりました。サインアウト、パスワードの変更、ブロック、15 分のアクセストークンの期限切れのときです。トークンの期限が切れる 1 分前に、ページはサインインを更新して自動的に再接続するため、リアルタイムの更新は続きます。更新できないサインインでは、これまでどおりサインインページに移ります。SSO を必須にしているプロジェクトやインスタンスは、SSO でサインインしたページにだけリアルタイムの更新を提供し、そうでないページには SSO でのサインインを求めます。これはリクエストがすでにそうしていたとおりで、要件をオンにした時点ですでに開いていたページも含みます。ある人の権限の変更、ブロック、マスター管理者のロールの喪失は、変更を行ったサーバーだけでなく、すべてのアプリサーバーで、その人の開いているページにすぐに届きます。各アプリサーバーは、チャンネル `oneuptime:realtime:access-changes` を購読する Valkey への接続を 1 つ追加で保持します。そのチャンネルに到達できない場合、サーバーは権限については 30 秒以内、ブロックについては 1 分以内、セッションや新たに必須になった SSO サインインについてはアクセストークンの 15 分以内に追いつきます。[ユーザー、チーム、権限](/docs/permissions/index) を参照してください。
- **プロジェクトの SSO プロバイダーをオフにするか削除すると、それが与えたサインインが終わります。** SSO が必須の場合、オフにされたか削除された SAML または OIDC プロバイダーでサインインしていた人は、次のリクエストで SSO によるサインインをやり直す必要があり、開いているページはリアルタイムの更新を受け取らなくなり、そのサインインで接続した MCP クライアントは再接続が必要です。プロバイダーをオンに戻しても、それらのサインインは戻りません。アップグレード時点ですでにオフだったプロバイダーは、アップグレード時にオフになったものとみなされます。新しい証明書やクライアントシークレットでは、全員がサインインしたままです。プロジェクトが SSO を必須にしている間は、"Require SSO to Sign In" をオフにするまで、その最後のプロバイダーと必須にしているプロバイダーをオフにしたり削除したりできません。サーバー全体が SSO を必須にしている場合、プロジェクトの最後のプロバイダーは、ほかのプロバイダーがオンになるまでオフにしたり削除したりできません。[SSO](/docs/identity/sso#プロバイダーをオフにするまたは削除する) を参照してください。
- **グローバル SSO プロバイダーとステータスページの SSO プロバイダーも同じようにサインインを終わらせ、"Require SSO to Sign In" をオンにするにはプロバイダーが必要です。** グローバルの SAML または OIDC プロバイダーをオフにするか削除すると、プロジェクトのプロバイダーと同じように、それが与えたサインインが終わり、オンに戻してもそれらは戻りません。アップグレード時点ですでにオフだったグローバルプロバイダーは、アップグレード時にオフになったものとみなされます。SSO を必須にしているプロジェクト（自身の設定によるか、サーバー全体が必須にしているため）に、サインインに使えるプロバイダーがなくなるような、グローバルプロバイダーやそのリンク先のプロジェクトへの変更は、該当するプロジェクトを示して拒否されます。プロジェクトまたはサーバー全体で "Require SSO to Sign In" をオンにすることは、そこにユーザーをサインインさせるプロバイダーがない限り拒否され、メッセージには先に設定すべきものが示されます。ステータスページの SSO または OIDC プロバイダーをオフにするか削除すると、それがサインインさせた非公開ユーザーがサインアウトされ、SSO を必須にしているステータスページは、パスワードで開始したセッションを維持しなくなりました。SSO でしかサインインしたことのない非公開ユーザーは、アップグレード後にもう一度サインインします。[グローバル SSO](/docs/identity/global-sso#プロバイダーをオフにするまたは削除する) と [ステータスページ](/docs/status-pages/index#sso-と-oidc) を参照してください。
- **プロジェクトの作成も SSO のルールに従い、ユーザーのサインインを可能にする変更はすべてのアプリサーバーにすぐに届きます。** サーバー全体がサインインに SSO を必須にしている間は、新しいプロジェクトにはまだ独自のプロバイダーがないため、プロジェクトを作成するには、すべてのプロジェクトにユーザーをサインインさせる有効なグローバル SSO プロバイダーが必要です。それがないとプロジェクトの作成は拒否され、メッセージはサーバー管理者にプロバイダーを有効にするよう求めます。マスター管理者は引き続きプロジェクトを作成できます。"Require SSO to Sign In" をすでにオンにして作成したプロジェクトにも、同じものが必要です。プロバイダーやグローバルプロバイダーのリンクを有効にすること、グローバルプロバイダーのリンク先のプロジェクトへの制限を外すこと、プロジェクトまたはサーバー全体で "Require SSO to Sign In" をオフにすることは、サインインを終わらせる変更がすでにそうだったように、別のサーバーのキャッシュされた応答が 1 分後に期限切れになるのを待たずに、すべてのアプリサーバーにすぐに届くようになりました。同じ設定への 2 つの変更がまったく同時に保存された場合に限り、アプリサーバーが追いつくまでに最大 1 分かかることがあります。[SSO](/docs/identity/sso#プロジェクトで-sso-を必須にする) と [グローバル SSO](/docs/identity/global-sso#sso-を必須にする) を参照してください。
- **"Require SSO to Sign In" をオンのまま保存し直すと、オンにするときと同じようにチェックされます。** プロジェクトまたはサーバー全体の "Require SSO to Sign In" をオンとして送る保存や、プロジェクトの必須プロバイダーを指定する保存は、設定がすでにその値であってもチェックされるようになりました。API、Terraform など、保存のたびにすべての設定を送るツールの保存がこれに当たります。そこにユーザーをサインインさせるプロバイダーがない間、またはプロジェクトの必須プロバイダーがオフの間は、ほかに何が変わっても、そのような保存はオンにするときと同じメッセージで拒否されます。先にプロバイダーを有効にするか、設定をオフにしてください。設定をオフにすることと、必須プロバイダーを空にすることは拒否されません。[SSO](/docs/identity/sso#プロジェクトで-sso-を必須にする) を参照してください。
- **動作するメールサーバーがなくても、サインインページにはメールでのサインインリンクが表示されます。** アップグレード後、セルフホストのサーバーのサインインページには **サインインリンクをメールで受け取る** が表示され、パスワードの代わりにメールで届いたリンクでサインインできます。動作するメールサーバーがないサーバーでも表示されたままで、メールは届きません。ページから消すには、 **管理者ダッシュボード > 設定 > 認証** の **メールで送信したリンクでのサインインを許可** をオフにしてください。[メールで届いたリンクでサインインする](/docs/introduction/your-account#メールで届いたリンクでサインインする) を参照してください。
- **読み取れないレコードは変更も削除もできなくなり、何にも届かない ID 指定の変更はその旨を伝えます。** ダッシュボード、API、Terraform、MCP ツール、ワークフローからの変更や削除は、呼び出し元が読み取れるレコードだけに届くようになりました。ほかのレコードを通じて読み取るレコードには、呼び出し元が読み取れるレコードを通じてだけ届きます。OneUptime が提供するロールはこれまでどおりに動作します。ある種類のレコードを変更または削除できるロールはすべてそれを読み取れ、アラートのロールはアラートがどのインシデントにリンクされているかを引き続き確認でき、テレメトリのロールはメトリクスパイプラインのルールとソースマップを引き続き読み取れ、全員が自分に送られた通知のログを引き続き読み取れます。変わるのは、個別の権限で構成したカスタムロールと API キーです。
  - ある種類のレコードを変更または削除する権限には、それを読み取る権限が必要です。インシデントを読み取る権限のない `EditProjectIncident` は、どのインシデントも変更しません。読み取りが一部のラベルや一部のオーナーに制限されたロールは、変更や削除の権限がどれほど広くても、それらのレコードだけを変更、削除します。読み取りへのブロックは、変更と削除も取り除きます。
  - ほかのレコードを通じて読み取るレコード（インシデントやアラートのメモ、ステータスページのお知らせやドメイン、オンコールポリシーのエスカレーションルールなど）には、そのほかのレコードを読み取る権限が必要です。インシデントを読み取る権限のない `ReadIncidentInternalNote` は、以前はすべてのインシデントのメモに届いていましたが、現在はどのメモにも届きません。インシデントの読み取りに対するラベル付きのブロックは、そのラベルを持つインシデントのメモを除外します。
  - ID によるレコードの変更や削除（`PUT` または `DELETE /api/<resource>/<id>`、およびルート `update-item` と `delete-item`）は、レコードが存在しないか呼び出し元が読み取れない場合は `404`、呼び出し元が読み取れても変更できない場合は `422` を返します。以前は、削除は何も削除せずに `200` を返し、更新はどちらの場合も `422` を返していました。Terraform は、destroy 中の `404` を削除済みとして扱います。

  カスタムロールや API キーには、変更や削除の各権限と一緒に読み取りの権限を、メモやお知らせの権限と一緒に親の読み取りの権限を付与してください。プロジェクト管理者を持つ API キーは、すでに変更できていたプロジェクトの SSO と OIDC のプロバイダーも読み取れるようになりました。[読み取れないレコードの変更や削除](/docs/api-reference/api-reference#読み取れないレコードの変更と削除) と [ユーザー、チーム、権限](/docs/permissions/index) を参照してください。
- **ほかのレコードを通じて読み取るレコードは、作成者が読み取れるレコードの下にだけ作成されます。** インシデント、アラート、エピソード、メンテナンスイベントのメモ、状態タイムライン、フィード、ステータスページのお知らせ、ドメイン、グループ、オーナー、オンコールポリシーのエスカレーションルールなど、ほかのレコードを通じて読み取るレコードは、ダッシュボード、API、Terraform、MCP ツールのどこからでも、呼び出し元が読み取れるレコードの下にだけ作成されます。その判断は読み取りと同じルールに従います。呼び出し元の読み取りの権限が届くラベルやオーナーから、読み取りに対するラベル付きのブロックが取り除くものを差し引いたものです。呼び出し元が読み取れないレコードは、存在しないものとして、フィールドと ID を示す `400` で拒否され、何も書き込まれません。非公開のインシデント、アラート、エピソードは、直接またはチームを通じたオーナーと、プロジェクト所有者とプロジェクト管理者からだけ、これらを受け付けます。お知らせは、呼び出し元が読み取れるステータスページ（そのすべて）にだけ作成され、ステータスページを読み取る権限が一部にしか届かない呼び出し元は、少なくとも 1 つを指定します。OneUptime が提供するロールはこれまでどおりに動作し、作成先のレコードをプロジェクト全体で読み取れるカスタムロールや API キーも同様です。変わるのは、個別の権限で構成したものです。インシデントを読み取る権限のない `CreateIncidentInternalNote` は、以前はどのインシデントにもメモを追加できましたが、現在はメモを作成しません。一部のラベルや **所有** スコープに制限された `ReadProjectIncident` があれば、それらのインシデントにだけメモを追加します。モニターのステータスタイムラインも同じルールに従います。誰かが宣言または変更したインシデントは、その人が読み取れるモニターのステータスを変え、それ以外はそのままにします。カスタムロールや API キーには、これらの作成の各権限と一緒に、作成先のレコードを読み取る権限を付与してください。[リクエストが指定するレコード](/docs/api-reference/api-reference#リクエストが指定するレコード) と [ユーザー、チーム、権限](/docs/permissions/index) を参照してください。
- **別のレコードの下に移したり一覧にレコードを追加したりするときは、変更する人が読み取れるレコードだけが対象になり、ラベルや所有スコープに限定した作成権限は作成するレコードにも適用されます。** ほかのレコードを通じて読み取るレコードを移す変更（より多くのステータスページに掲載するお知らせ、別のサービスに移すルールなど）は、作成と同じルールに従います。親として追加する各レコードは呼び出し元が読み取れるものでなければならず、そうでなければ変更は、フィールドと ID を示す `400` で拒否され、何も書き込まれません。作成や変更が列挙するレコード（インシデントのモニター、アラートのサービス、メンテナンスイベントのステータスページ）は、呼び出し元にその種類のレコードを読み取る権限があればそれに従い、いずれにしても読み取りに対するラベル付きのブロックに従います。変更が親や一覧としてそのまま残すものは、再チェックされません。ラベルに制限された作成の権限は、そのラベルのいずれかを持つレコード（独自のラベルを持たないレコードの場合は、ラベルを持つレコードの下のレコード）だけを作成します。ただし、その種類のレコードを作成する別の権限がプロジェクト全体に届く場合は除きます。作成の権限に対するラベル付きのブロックは、そのラベルのいずれかを持つレコードを拒否します。どちらも、ラベルを示す `422` で拒否されます。 **所有** スコープの作成の権限は、モニター、ステータスページ、そのほか独自のオーナーを持つレコードを、そのオーナーになる人のためにだけ作成し、メモはその人またはその人のチームが所有するインシデントにだけ作成します。権限がプロジェクト全体に届くロールと API キーは、これまでどおりに動作します。ラベルに制限されたものには、作成するすべてのレコードにそのラベルのいずれかを付けてください。モニター、インシデント、アラート、メンテナンスイベント、ステータスページ、テンプレートの作成時に選んだオーナーと、オンコールポリシーの作成時に選んだ最初のエスカレーションルールは、作成者の読み取りが新しいレコードに届かなくても、作成者のために追加されます。追加する権限が届かない選択（たとえば、新しいレコードが持たないラベルに制限されている場合）は作成を拒否させ、何も保存されません。[リクエストが指定するレコード](/docs/api-reference/api-reference#リクエストが指定するレコード) と [ユーザー、チーム、権限](/docs/permissions/index) を参照してください。
- **書き込みが指定する 1 件のレコードと、レコードのラベルの変更も、呼び出し元の権限に従います。** 作成や変更が独自のフィールドで指定する 1 件のレコード（アラートのモニター、ステータスページのリソースが表示するモニター、コスト予算のサービス、Runbook の実行がリンクされているインシデント）は、どちらの名前で指定しても、書き込みが列挙するレコードと同じルールに従います。その種類のレコードを読み取る呼び出し元の権限の外にあるもの、または読み取りへのブロックが取り除くラベルを持つものは、フィールドと ID を示す `400` で拒否され、何も書き込まれません。変更がこれをチェックするのは、別のレコードを指定する場合だけです。OneUptime のグローバルプローブと AI エージェントは、引き続きすべてのプロジェクトに開かれています。サービスが呼び出し元のために埋めるレコード（インシデントテンプレートから宣言したインシデントに、そのテンプレートが追加するモニター、ステータスページ、オンコールポリシー）も、何かが保存される前、インシデントに番号が付く前に、同じようにチェックされます。レコードが持つラベルの変更は、そのレコードを変更する呼び出し元の権限の範囲内にとどめられます。権限がラベルに制限されている場合、レコードはそのラベルのいずれかを保持し、レコードの変更に対するラベル付きのブロックは、そのラベルのいずれかを付けることを拒否します。どちらも、ラベルを示す `422` で拒否されます。作成の権限が自分の所有するものにしか届かない作成者は、保存の直後、レコードにほかの何かが起こる前にオーナーになり、それに失敗するとレコードは再び削除され、作成は `500` で拒否されます。モニター、インシデント、アラート、メンテナンスイベントとそのテンプレートのオーナーは、ステータスページやサービスのオーナーと同じように、所有するレコードを通じて読み取られるようになりました。権限がプロジェクト全体に届くロールと API キーは、これまでどおりに動作します。ラベルに制限されたカスタムロールや API キーには、指定するレコードの読み取りを付与してください。[リクエストが指定するレコード](/docs/api-reference/api-reference#リクエストが指定するレコード) と [ユーザー、チーム、権限](/docs/permissions/index) を参照してください。
- **購読、ルールの「今すぐ実行」、LLM プロバイダーの一覧、AI コマンドプランの承認が届く範囲は、許可された範囲内にとどまります。**
  - ステータスページの購読は、自分のステータスページのリソースだけを指定します。ステータスページでの登録や変更は、ページが表示するリソース（つまりモニターがアーカイブされたものは除く）だけを指定し、チーム、API キー、ワークフローによる作成や変更は、購読者のページのリソースだけを指定します。それ以外のリソースは、存在しないものと同じく、フィールドと ID を示す `400` で拒否されます。変更は追加するリソースについてだけ確認するため、購読はすでに指定しているものを保持します。これより前に保存された、別のページのリソースを指定する購読はそのまま残ります。これまでどおり、自分のページのリソースを通じてだけイベントの通知を受けます。
  - ネットワークのサイト割り当て、デバイスラベル、自動インポートのルールの **今すぐ実行** には、ほかのすべてのルールの **今すぐ実行** と同じく、プロジェクト全体に届く権限が必要です。ルールの編集と `EditNetworkDevice`、自動インポートのルールでは `CreateNetworkDevice`、ルールにモニターテンプレートがある場合は `CreateProjectMonitor` です。ラベルや所有するリソースに制限された権限は `422` で拒否され、実行が変更するリソースに対するチームのラベル付きのブロックも、すべてのルールの **今すぐ実行** で同様に拒否されます。実行は、そのラベルを持つリソースも変更してしまうためです。ルールを実行するロールや API キーには、これらの権限をプロジェクトのすべてのリソースを対象とするスコープで付与してください。
  - LLM プロバイダーを読み取れるのは、プロジェクトの設定を読み取れるプロジェクトのメンバー（`ProjectOwner`、`ProjectAdmin`、`ProjectMember`、`Viewer`、`SettingsAdmin`、`SettingsMember`、`SettingsViewer`、`ReadProjectLlm`）だけです。サインインしていないリクエストは `401` を受け取ります。 **プロジェクト設定 → AI → LLM プロバイダー** にあるグローバル LLM プロバイダーの一覧は、サインインしている人なら誰にでも、その名前、説明、価格を表示します。
  - SSH コマンドを含む AI コマンドプランを承認するには、Runbook の手順で認証情報を指定するのと同じく、Runbook の認証情報を読み取る権限（`ReadRunbookCredential`、または `ProjectOwner` か `ProjectAdmin`）が必要です。この権限がないと、承認は `422` で拒否され、何も実行されません。OneUptime AI に確認なしでコマンドを実行させる自動修復ルール（OneUptime AI によるコマンドの作成、 **確認せずに修正する**、コマンドの許可リスト）を保存するには、保存によってそれがオンになる場合（そのようなルールをオンにする場合を含む）や、許可リストのパターンや Runner を追加する場合に、同じ権限が必要です。すでにそのように動作しているルールは動作を続け、範囲を狭めたりそれをオフにしたりするのに追加の権限は不要です。SSH の認証情報を持つ Runner で **AI 修復コマンドを実行** をオンにするにも同じ権限が必要です。すでにそれを実行している Runner は実行を続けます。`ProjectMember` と Runbook のロールは、チームに `ReadRunbookCredential` が追加されれば、そのようなプランを承認できます。
  [購読者がリソースとイベントの種類を選べるようにする](/docs/status-pages/subscribers#購読者にリソースとイベントタイプを選ばせる)、[既存のリソースにルールを実行する](/docs/configuration/run-rules-now#始める前に)、[ユーザー、チーム、権限](/docs/permissions/index) を参照してください。
- **リソースのオーナーと、認証情報を保持する設定は、それを読み取れる人だけが指定できます。** すべてのリソース（オンコールポリシーとスケジュール、モニターグループ、ダッシュボード、着信ポリシー、ワークフロー、Runbook、プローブ、ホストとクラスター、SLO など）のオーナーは、モニター、ステータスページ、サービスのオーナーと同じように、所有するリソースを通じて一覧表示、読み取り、追加、削除されるようになりました。ラベルに制限されたロールや API キーは、そのラベルを持つリソースのオーナーに届き、リソースの読み取りに対するラベル付きのブロックはそのオーナーを除外し、オーナーだけに対する権限はどのオーナーにも届きません。着信ポリシーのオーナーは、オンコールのロールではなく、ポリシー自身のロール（`SettingsAdmin`、`SettingsMember`、`SettingsViewer`）に従うようになりました。SMTP サーバー、通話と SMS のプロバイダー、Runbook の認証情報、SNMP の認証情報、ビデオ通話の接続、API キーを指定する作成や変更（ステータスページの SMTP サーバーや通話と SMS のプロバイダー、着信ポリシーのプロバイダー、Kubernetes クラスターが OneUptime AI に渡す認証情報、ネットワークデバイスやサイトの SNMP の認証情報、ビデオ通話の接続、API キーの権限のキー、Runbook の SSH と Kubernetes の手順の認証情報）には、その種類の設定を読み取る権限が必要で、ない場合はフィールドと ID を示す `400` で拒否されます。レコードがすでに指定している設定を保持する変更は確認されません。`StatusPageAdmin` のように、ステータスページを編集できてもプロジェクトの SMTP サーバーや通話と SMS のプロバイダーを読み取れないロールは、ステータスページにそれらを選べなくなりました。Runbook の作成者が手順で認証情報を指定するには `ReadRunbookCredential` が必要です。購入する番号の検索と、通話と SMS のプロバイダーが所有する番号の一覧表示には、指定するプロバイダーについて同じ読み取りが必要です。プロジェクトがどこで購入されたか（リセラー、リセラーのプラン、ライセンス）は OneUptime だけが設定します。`resellerId`、`resellerPlanId`、`resellerLicenseId` やそのリレーションを送るプロジェクトの作成は、それらの変更がすでにそうだったように、フィールドを示す `400` で拒否されます。[リクエストが指定するレコード](/docs/api-reference/api-reference#リクエストが指定するレコード) と [ユーザー、チーム、権限](/docs/permissions/index) を参照してください。
- **オーナーの追加と削除は `Owned` スコープに従います。** リソースのオーナーを追加・削除する権限（`MonitorAdmin`、`MonitorMember`、`ProjectMember` など。チームに直接、またはカスタムロールを通じて付与されたもの）が `Owned` スコープに限られている場合、その権限によるオーナーの追加と削除は、そのメンバーまたはそのチームがオーナーであるリソースでのみ行われるようになりました。ほかにいくつのリソースを読み取れても変わりません。以前は、読み取れるすべてのリソースのオーナーに届いていました。オーナーは引き続きリソースを通じて読み取られ、プロジェクト全体に対する権限、API キー、ワークフローの手順は、どのオーナーでも追加・削除できます。所有していないリソースのオーナーを管理する人には、その権限をプロジェクト全体で、またはラベルに限定して付与してください。[ユーザー、チーム、権限](/docs/permissions/index) を参照してください。
- **オーナーを持つすべてのリソースを `Owned` スコープが絞り込みます。** モニターグループ、オンコールスケジュール、アラートとインシデントのエピソード、着信ポリシー、インシデントとメンテナンスのテンプレート、プローブ、Runner、AI エージェントにもオーナーがあり、`Owned` スコープに限られた権限（`MonitorAdmin`、`OnCallMember`、`ProjectMember` など）は、そのメンバーまたはそのチームがオーナーであるものだけを変更・削除し、オーナーの追加と削除もそれらでのみ行うようになりました。それらに属するものも同じ扱いです。スケジュールのレイヤー、そこに入っている人、共有カレンダーリンク、着信ポリシーのエスカレーションルール、エピソードのメモ、状態の変更、ロールメンバー、モニターグループに入っているモニターがそうです。インシデントとアラートは、1 件ずつでもまとめてでも、その人またはそのチームがオーナーであるものだけをエピソードに追加できます。モニターグループ、エピソード、着信ポリシーは、オーナーであるものだけが読み取られるようにもなりました。プローブ、Runner、AI エージェント、オンコールスケジュール、テンプレートは選べるように、引き続きすべて読み取られます。ただし Runner のキーは、オーナーである場合にだけ表示されます。`Owned` スコープに限られた権限でそれらを作成した人は、そのオーナーになります。オーナーのいないものはプロジェクト全体に対する権限でしか変更できないため、チームが担当するものにはそのチームをオーナーにしてください。グループ化ルールが開くエピソードには、そのルールのエピソードオーナーが付きます。[ユーザー、チーム、権限](/docs/permissions/index) を参照してください。
- **すべての付与とスコープは届く範囲を狭め、読み取れないレコードを ID で読み取ると `404` が返ります。** これまで同じルールが届いていなかった場所にも、それが適用されるようになりました。
  - ID による 1 件のレコードの読み取り（`POST /api/<resource>/<id>/get-item`）は、レコードが存在しない場合、別のプロジェクトにある場合、呼び出し元が読み取れない場合に `404` を返します。ID による変更や削除がすでにそうしているように、どの場合も同じ応答です。以前は空の本文とともに `200` を返していました。ダッシュボードは、そのようなレコードをこれまでどおり見つからないものとして表示します。MCP ツールは一覧ツールを案内する「見つからない」エラーで応答し、CLI はコード `3` で終了します。Terraform プロバイダーは、更新時に読み取れなくなったリソースを state から削除し、次のプランでそれを再作成します。Terraform が使う API キーには、管理するすべてのリソースを読み取るための権限とラベルを付与してください（[トラブルシューティング](/docs/terraform/troubleshooting#リソースが-state-から消え次の-apply-で再作成される) を参照）。
  - ラベルに制限された **All Operational Resources** の権限（`ReadAllOperationalResources`、`EditAllOperationalResources`、`DeleteAllOperationalResources`）は、ラベルにかかわらず、プロジェクトのすべてのモニター、インシデント、ステータスページ、そのほかの運用リソースに届いていました。現在は、同じラベルに制限された各リソース自身の権限と同じように、そのラベルのいずれかを持つリソースに届き、それに対するラベル付きのブロックは、そのラベルを持つリソースを付与の範囲から取り除きます。すべてのリソースが必要なチームや API キーは、 **すべて** スコープでこの権限を持ちます。
  - ロールが **所有** スコープでしかインシデントを読み取れない場合、インシデントを通じて読み取るレコード（メモ、状態タイムライン、フィードなど）は、レコード自体に対する権限のスコープにかかわらず、読み取り、変更、削除のいずれでも、そのロールのユーザーまたはそのチームが所有するインシデントのものになります。アラート、エピソード、定期メンテナンス、モニター、オンコールポリシー、ステータスページなど、ほかのレコードを通じて読み取るすべてのレコードも同様です。エピソードのメモやステータスページのお知らせは、以前はすべてのエピソードやステータスページのものに届いていました。
  - テレメトリ（ログ、トレース、メトリクス、例外、プロファイル、セッションリプレイ）の削除は、呼び出し元がテレメトリを読み取りかつ削除できるリソースから、ラベル付きのブロックが取り除くものを差し引いた範囲にとどまり、1 回に 1 つのプロジェクトで行われます。呼び出し元のすべてのプロジェクトにまたがるリクエストは拒否されます。何にも届かない ID による 1 行の削除は `404` を返し、呼び出し元が行を読み取れても削除できない場合は `422` を返します。
  - ステータスページの SAML と OIDC のサインインプロバイダーを読み取れるのは、`ProjectOwner`、`ProjectAdmin`、`ProjectMember`、`Viewer` と、 **Read Status Page SSO** および **Read Status Page OIDC** の権限で、ステータスページを読み取れるすべてのメンバーではなくなりました。ステータスページ自体のサインインページには影響しません。

  [ID による 1 件のレコードの読み取り](/docs/api-reference/api-reference#id-による単一レコードの読み取り) と [ユーザー、チーム、権限](/docs/permissions/index) を参照してください。
- **Runbook Member は Runbook を実行し、作成はしません。** `RunbookMember` は、編集はできないものの、Runbook、Runner、そのオーナーを作成、削除できていました。現在は、Runbook とその実行を開いて実行し（実行の開始、手順の完了やスキップ、キャンセル）、どれも作成、変更、削除しません。Runbook を作成する人には `RunbookAdmin` を付与してください。ロールが実行するのも、そのロール自身の付与で読み取った、ラベルと所有スコープが届く Runbook だけです。以前は、一部のラベルに制限された `RunbookMember` が、Runbook のページ、その API、修復の提案の承認から、プロジェクトのすべての Runbook を実行できました。Runbook を実行できない人には、 **今すぐ実行** がロックされ、ツールチップに理由が表示されます。`WorkflowMember` は、ワークフローのオーナーを追加、削除しなくなりました。[権限](/docs/runbooks/configuration#権限) を参照してください。
- **請求のロールは、名前どおりのことを行います。** `BillingViewer` は、プロジェクトの請求のページとレコード（プランとサブスクリプション、請求書、使用量、残高、AI クレジット、支払い方法、請求先の連絡先）を読み取り、何も変更しません。`BillingMember` は、さらに請求書をダウンロードし、請求先の連絡先を変更します。`BillingAdmin` は `BillingMember` と同じことを行い、SMS、電話、WhatsApp、Telegram のオン/オフを切り替えます。以前は、`BillingViewer` または `BillingMember` だけを持つチームや API キーはそのどれも読み取れず、請求のページはオーナー以外の全員に対して失敗していました。 **Manage Billing** は、請求書の読み取りと支払いもできるようになりました。プラン、支払い方法、残高の変更と請求書の支払いには、引き続き `ProjectOwner` か **Manage Billing** が必要です。それ以外の人にはこれらのボタンがロックされ、誰ができるかが表示されます。
- **オーナー宛てのメールは、チームのブロックに従います。** プロジェクト所有者が受け取るメール（プランの変更、プランによる停止、AI の上限とクレジット、残高の不足）は、`ProjectOwner` を持つメンバーに届き、チームがそれをブロックしている人には届かなくなりました。保留中の招待はメンバーシップではありません。
- **各ロールの説明は、そのロールが行うことを示します。** ロールの選択画面の説明を、各ロールの権限と照合しました。ロールが実際に行う以上のことを約束していた説明（`SettingsAdmin` の API キー、チーム、ラベル、SSO、ドメイン、`TelemetryAdmin` のパイプラインと取り込みキー、`MonitorAdmin` のプローブとシークレット、`StatusPageAdmin` の SSO）は、ロールが行うことを示すようになり、`ProjectMember` の「can view most resources」のように説明が足りなかったものは、ロールが変更するものを示すようになりました。ほかのロールで、できていたことを失ったものはありません。失ったのは、上の `RunbookMember` と `WorkflowMember` だけです。 **Create Team** は `ProjectMember`、`SettingsAdmin`、`SettingsMember` に表示されなくなりました。チームの名前には `ProjectAdmin` か **Create Team** が必要なため、これらのロールはチームを作成できたことがありませんでした。
- **完了しなかった Slack、Microsoft Teams、GitHub への接続は、開始したページで理由を伝えます。** 完了の途中で失敗した接続（Slack が拒否したトークンの交換、失敗した読み取りや書き込み）では、ブラウザーが何の応答もないまま待ち続けることがありました。拒否された Slack や GitHub の接続は簡素なエラーページで終わり、Microsoft Teams と GitHub の接続では Microsoft や GitHub の応答がそのまま表示されることがありました。現在は、ブラウザーは常に接続を開始したページ（プロジェクト設定またはご自身のユーザー設定の Slack や Microsoft Teams、コードリポジトリの GitHub）に戻り、そのページが、接続されなかったことと理由をご利用の言語で伝え、その場に接続ボタンを表示します。プロバイダーの応答はサーバーのログにだけ残ります。使えなくなったリンクは `/dashboard/connect-return` に移動し、開いているプロジェクトでプロバイダーのページを開きます。設定は不要です。Slack アプリ、Microsoft のアプリ登録、GitHub App のリダイレクト URL は変わりません。[Slack](/docs/self-hosted/slack-integration#トラブルシューティング)、[Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#接続が完了しなかった)、[GitHub](/docs/self-hosted/github-integration#トラブルシューティング) を参照してください。
- **サーバー管理者は、プロジェクト内でどのプランにも縛られません。** 請求がオンの場合、サーバー管理者が API 独自のルートでプロジェクト内に行ったリクエスト（テスト通知、GitHub 接続の開始）はプロジェクトのプランに縛られていましたが、レコードの作成は縛られていませんでした。現在はどこでも 1 つのルールが適用されます。プロジェクト内で操作するサーバー管理者はどのプランにも縛られず、それ以外の人はプロジェクトのプランに縛られます。請求がオフのインストール（セルフホスト版の既定）では変化はありません。
- **状態の変更に必要なのは状態タイムラインの権限だけです。** インシデント、アラート、エピソード、メンテナンスイベントは状態を、モニターはステータスを、状態タイムラインの新しい行によって変え、その後レコードが新しい状態をとります。この 2 回目の書き込みはご自身の権限で行われていたため、 **Create Incident State Timeline** を持ち **Edit Incident** を持たないカスタムロール（または **Edit Incident** にブロックのあるチーム）は、変更がタイムラインに記録されてもインシデントでは拒否され、インシデントは古い状態のままでした。現在は、タイムラインの行が許可されれば OneUptime 自身がレコードの状態を書き込むため、それらのロールは状態を変更できます。チームが状態を変えられないように編集へのブロックを使っていた場合は、代わりに状態タイムラインの作成の権限をブロックしてください。変更と一緒に投稿するメモには、引き続きメモ自身の権限が必要です。開始後に失敗した状態の変更が、同じレコードの次の変更を止めることもなくなりました。次の変更はすぐに進みます。以前は約 10 秒待った後、2 つの変更の交差を防ぐロックなしで進んでいました。[状態の変更](/docs/permissions/index#状態を変更する) を参照してください。
- **インシデントの宣言と同時にアラートを確認するのに必要なものは、ほかの場所でアラートを確認するのと同じです。** アラートを確認するチェックボックスをオンにしてアラートからインシデントを宣言すると（API では `acknowledgeAlertsToLink`）、確認するアラートごとに **Create Alert State Timeline** に加えて **Edit Alert** が必要で、同じアラートを各ページで 1 つずつ確認するより多くを求めていました。現在は、アラートのページと同じように、ラベル、オーナー、各アラートのプライバシーで絞り込まれた **Create Alert State Timeline** だけが必要です。そのため、この権限を持ち **Edit Alert** を持たないカスタムロール（または **Edit Alert** にブロックのあるチーム）は、宣言と同時にアラートを確認します。 **Create Alert State Timeline** へのブロックは引き続きチームにこれを禁じ、組み込みのロールに変化はありません。ダッシュボードのチェックボックスも同じものを求め、Terraform はアラートからインシデントを宣言しないため、そちらは変わりません。[宣言と同時にアラートを確認する](/docs/incidents/linked-alerts#宣言と同時にアラートを確認する) を参照してください。
- **着信ポリシーの電話番号は、ポリシーのロールに従います。** 番号の検索（`POST /api/notification/phone-number/search` と `/list-owned`）には、着信ポリシーを読み取る権限と、通話と SMS の構成を読み取る権限が必要です。そのため、 **閲覧者** と **Settings** のロールが番号を検索できるようになり、 **Read Incoming Call Policy** だけを持つカスタムロールは、以前は通過した後で構成が見つからないと告げられていましたが、"Looking up phone numbers needs permission to read incoming call policies and call and SMS settings." で拒否されるようになりました。番号の購入、割り当て、解放（`/purchase`、`/assign-existing`、`/release`）には着信ポリシーを編集する権限が必要で、 **設定管理者** と **設定メンバー** は、ポリシー自体と同じく、ここでもその権限を持つようになりました。どちらかの権限に対するチームのラベルなしのブロックは、以前は無視されていましたが、その権限を取り除くようになりました。ダッシュボードの **電話番号を追加** ボタンと **解放** ボタンは、API が拒否する人に対しても、ロックされた状態で画面に残ります。番号の購入は引き続きご自身の Twilio アカウントに課金され、請求の権限は不要です。Terraform は電話番号を管理しないため、そちらは変わりません。[電話番号を追加、解放できる人](/docs/on-call/incoming-call-policy#電話番号を追加解放できる人) を参照してください。
- **Slack と Microsoft Teams のフォームは、それを使う OneUptime のメンバーとして動作します。** Slack の `/incident` と `/maintenance`、Microsoft Teams の `create incident` と `create maintenance` カード、 **Execute On-Call Policy** の選択肢は、プロジェクトのすべての重大度、モニター、モニターのステータス、オンコールポリシー、ラベルを一覧表示しており、Slack の `/incident` は、接続しているかどうかにかかわらず、ワークスペースの誰にでも開かれていました。現在は、チャットのアカウントを OneUptime に接続していない人には接続を求め、インシデントの宣言、イベントの作成、ポリシーの実行ができない人には、フォームが開く前にその旨を伝え、各一覧にはそのメンバーが読み取れるものだけを含め、送信はメンバー自身の権限で行います。読み取れないレコードや別のプロジェクトのレコードは、プロジェクトにないものと同じように拒否され、何も作成されません。Teams のモニターとオンコールポリシーの表示もメンバーとして読み取り、カードからポリシーをエスカレーションするにはポリシーを実行する権限が必要です。接続していないアカウントから Slack で宣言できるようにするプロジェクト設定はありません。REST API と Terraform は変わりません。[Slack](/docs/workspace-connections/slack#slack-からインシデントとメンテナンスを作成する) と [Microsoft Teams](/docs/workspace-connections/microsoft-teams#microsoft-teams-からインシデントとメンテナンスを作成する) を参照してください。
- **Slack と Microsoft Teams のボタンは、それを押した OneUptime のメンバーとして動作します。** インシデント、アラート、エピソード、メンテナンスイベントの **Acknowledge**、 **Resolve**、 **Change State**、 **Mark as Ongoing**、 **Mark as Complete**、 **Add Note**、 **Execute On-Call Policy** と、リアクションでメッセージから保存するメモは、同じ操作でダッシュボードが行うのと同じ変更を、メンバー自身の権限で行い、そのメンバーの操作として記録するようになりました。OneUptime でその変更を行えないメンバー、メンバーのラベルの外や別のプロジェクトのレコード、プロジェクトのプランに含まれない変更は拒否され、何も変わりません。Microsoft Teams の **Acknowledge** と **Resolve** はインシデントやアラートを編集する権限を必要としていましたが、ダッシュボードの状態パネルと同じく、状態を変更する権限（ **Create Incident State Timeline**、 **Create Alert State Timeline**）を必要とするようになりました。どちらか一方だけを持つカスタムロールを確認してください。 **Change State** は、メンバーが読み取れる状態だけを一覧表示します。Teams の **Escalate** は、カードが対象とするインシデント、アラート、エピソードに対してポリシーを実行し、どれも対象としないカードには代わりに応答が返ります。アーカイブ済みのオンコールポリシーを実行しても、レコードの **オンコールポリシーを実行** からでも API からでも誰も呼び出されず、その実行ログに理由が記録されます。そのようなポリシーでインシデントを宣言したときにすでにそうなっていたのと同じです。[Slack](/docs/workspace-connections/slack#slack-からインシデントアラートイベントを操作する) と [Microsoft Teams](/docs/workspace-connections/microsoft-teams#microsoft-teams-からインシデントアラートイベントを操作する) を参照してください。
- **Ask AI の操作は、質問した人として行われます。** Ask AI からのインシデントやアラートの確認や解決、オンコールポリシーによる呼び出し、Runbook の実行、インシデントの重大度の変更、AI 調査の開始、リポジトリへのコードの書き込みは、同じ操作でダッシュボードが行うのと同じ変更を、質問した人自身の権限、ラベル、オーナーで行い、その人の操作として記録するようになりました。確認と解決はインシデントやアラートを編集する権限を必要としていましたが、ダッシュボードの状態パネルと同じく、状態を変更する権限（ **Create Incident State Timeline**、 **Create Alert State Timeline**）を必要とするようになりました。呼び出しはインシデントを編集する権限を必要としていましたが、オンコールポリシーを実行する権限（ **Execute On-Call Policies**）を必要とするようになり、Runbook の実行は Runbook を編集する権限を必要としていましたが、Runbook の実行を開始する権限（ **Create Runbook Execution**）を必要とするようになりました。古い権限だけを持ち新しい権限を持たないカスタムロールを確認してください。拒否された操作は何も変えず、Ask AI が理由を伝えます。Slack と Microsoft Teams での AI の回答と、自律的な AI 調査は、これらの操作をどれも行いません。[Ask AI](/docs/ai/ask-ai#操作はあなたとして行われる) を参照してください。
- **SSH の認証情報が OneUptime AI のコマンドを実行する Runner に届くのは、Runbook の認証情報を読み取れる人を通じてだけです。** **AI 修復コマンドを実行** がオンの Runner を指定して SSH の Runbook 認証情報を作成すること、またはそのような Runner を認証情報に追加することには、SSH の認証情報を持つ Runner でそのスイッチをオンにするのにすでに必要だったのと同じく、Runbook の認証情報を読み取る権限（`ReadRunbookCredential`、または `ProjectOwner` か `ProjectAdmin`）が必要になりました。この権限がないと、保存は Runner を示す `422` で拒否されます。認証情報はアップグレード前に割り当てられていた Runner を保持し、Runner の削除、既存の Runner のままの認証情報の保存、Kubernetes の認証情報には追加の権限は不要です。この権限を持たない人による、そのような認証情報の作成とスイッチをオンにすることは、プロジェクト内で 1 件ずつ保存されます。ほかの保存を長く待ちすぎた保存や、Valkey に到達できない保存は、少し待ってから再試行するよう求める `400` で拒否されます。スイッチを変更せずに Runner を保存すること（たとえば説明の編集）は、誰が保存しても待つことはなく、Valkey も不要です。ワークフローの手順はプロジェクト管理者として動作しますが、Runbook の認証情報や、認証情報を保持するほかの設定の読み取りを借りることはありません。OneUptime AI のコマンドに Runbook の認証情報を使わせる手順や、SMTP サーバー、通話と SMS のプロバイダー、SNMP の認証情報、ビデオ通話の接続、API キー、Runbook の認証情報を指定する手順は拒否され、その実行ログには、それらを読み取れる人が変更を行う必要があると記録されます。14.0.26 から 14.0.31 までからのアップグレード: これらのリリースでは代わりに、ワークフローの手順を最後に保存した人について確認しており、その人はワークフローの読み取り専用の列 `lastSavedByUserId` に記録されていました。この列は起動時に削除され、API と Terraform はもう返さず、手順は誰がワークフローを保存したかにかかわらず拒否されます。[Runbook の認証情報は削除されました](#runbook-の認証情報は削除されました) と [ワークフローの手順でできること](/docs/workflows/configuration#ワークフローのステップができること) を参照してください。
- **LLM プロバイダーの追加パラメーターは API キーと同じように読み取られ、ベース URL はそれを読み取れる人だけが変更できます。** プロバイダーの **追加パラメーター** はリクエストごとにプロバイダーに送られ、トークンやヘッダーを含むことがあるため、 **API キー** と同じく、プロジェクト所有者とプロジェクト管理者（`ProjectOwner`、`ProjectAdmin`）だけが読み取れるようになりました。ほかのメンバーと、そのロールを持つ API キーは、`additionalParams` を求めると `422` を受け取ります。代わりに、新しい読み取り専用フィールド `hasAdditionalParams` を読み取れます。これはパラメーターが保存されているかどうかを示し、読み取りのたびにパラメーターから算出されます。プロバイダーを編集できるメンバーは、引き続きその API キーとパラメーターを置き換えられます。API キーとパラメーターはプロバイダーの **ベース URL** に送られるため、`baseUrl` の変更にも `ProjectOwner` か `ProjectAdmin` が必要になりました。それ以外の人は、変更できる人を示す `422` を受け取ります。Terraform プロバイダーと MCP サーバーは、API キーが読み取れないものを含めないため、`additional_params` や `base_url` を管理する Terraform の API キーには `ProjectOwner` か `ProjectAdmin` が必要です。プロバイダーを読み取る人は誰でもその **ベース URL** を読み取るため、そこにキーやトークンを含めないでください。[プロバイダーを表示できる人](/docs/ai/llm-provider#llm-プロバイダーの設定) を参照してください。
- **プローブと AI エージェントを読み取れるのは、そのプロジェクトのメンバーだけです。** プロジェクトのプローブや AI エージェントを読み取るには、 **閲覧者**、 **設定閲覧者**、 **Read Probe**、 **Read AI Agent** など、それを読み取れるロール（プローブについてはモニターのロールも）が必要で、サインインしたユーザーも API キーもないリクエストには `401` が返ります。モニター、モニターのプローブ、ネットワークデバイス、その検出スキャン、ネットワークサイトを読み取り、作成、編集できる人は、プローブの選択肢がプロジェクトのプローブについて表示するもの（名前、説明、アイコン、ステータス、新しいモニターがそのプローブで始まるかどうか）を読み取れますが、プローブのキー、バージョン、ラベル、パケットキャプチャのレポートは読み取れません。プローブのキーは、プロジェクト所有者とプロジェクト管理者だけが扱います。グローバルプローブの一覧は、サインインしたユーザーにだけ応答します。
- **更新や削除はプロジェクトを指定します。** サインインしたユーザーによるプロジェクトのレコードの更新や削除で、プロジェクトを指定しないもの（`tenantid` ヘッダーなし）や、自分のすべてのプロジェクトにまたがるもの（`is-multi-tenant-query` ヘッダー）は、プロジェクト ID を渡すよう伝える `400` で拒否されます。以前、このようなリクエストは `500` で失敗していました。API キーは自身のプロジェクトで動作し、Dashboard とモバイルアプリは変更とともに常にプロジェクトを送るため、どちらにも影響はありません。[変更は 1 回に 1 つのプロジェクトで行われる](/docs/api-reference/api-reference#変更は-1-回に-1-つのプロジェクトで行われる) を参照してください。
- **アプリが待つのをやめたデータベースのステートメントは、キャンセルされます。** ステートメントが `DATABASE_QUERY_TIMEOUT_MS`（既定値は 35 秒）を超えて実行されると、アプリはそれを単にあきらめるのではなく、データベース上でキャンセルし、それが実行されていた接続を閉じるようになりました。PgBouncer の背後では、そのようなステートメントは実行され続け、それを含む作成は、最初のリクエストが失敗を告げられた後で、その接続を使う次のリクエストによってコミットされることがありました。ステートメントがそれだけ長く実行されたリクエストは、データベースがキャンセルを確認するまで最大 5 秒長く待ち、その後これまでどおり失敗します。チャートの PgBouncer は、空いたサーバー接続を待ってキューで 30 秒待ったステートメントを拒否するようになったため（`pgbouncer.queryWaitTimeoutSeconds`。PgBouncer 自身の既定値は 120 秒）、アプリがあきらめた後にそれが始まることはありません。独自の PgBouncer やマネージドのプール付きエンドポイントを運用している場合は、その `query_wait_timeout` を `DATABASE_QUERY_TIMEOUT_MS` より小さく設定し、アプリのデータベースロールには `statement_timeout` を設定したままにしてください。キャンセルがデータベースに届かないステートメントは、引き続きこれで終了します。SSO のサインイン設定や、OneUptime AI が使える Runner と認証情報への変更で、その書き込みがキャンセルされたものは、ほかのそのような変更を最大 1 分止めるのではなく、すぐにロックを返すようになりました。
- **プレースホルダーのままの `ENCRYPTION_SECRET` は、サインイントークンに署名しなくなりました。** `ENCRYPTION_SECRET` が未設定、`secret`、または `config.example.env` が設定する `please-change-this-to-random-value` のままのインストールは、これまでその公開された値でサインイントークンに署名していました。現在は、最初の起動時に生成してデータベースに保存するランダムなキーで署名します。そのため、アップグレード後、そのインストールは自分では更新できないサインイン（SSO、およびステータスページやダッシュボードのパスワード）をもう一度求めます。[ランダムなシークレットを生成する](/docs/installation/docker-compose#ランダムなシークレットを生成する) のとおりに独自の `ENCRYPTION_SECRET` を設定したインストールには、変更はありません。
- **ワークフローのフィールド一覧に分かりやすい名前が付き、関連レコードの監視が効くようになりました。** **On Update** トリガーの **Listen on** は **Fields to watch** に、**Select Fields** は **Fields to pass on** に変わりました。どちらも一覧から選び、保存済みのワークフローはそれまでのフィールドを保ちます。`{"currentIncidentState": true}` のように関連レコードそのものを監視していたトリガーは、更新で変わるのがレコードの `currentIncidentStateId` であるため、一度も実行されませんでした。今後はその ID が変わると実行されるので、これまで黙って動いていなかったワークフローを確認してください。**ワークフローを実行** は、ID だけでなく番号や名前でもレコードを見つけ、トリガー用に入力した JSON を JSON として送ります。手動トリガーの **JSON** はオブジェクトとして届くため、後続のステップは **Text to JSON** ステップなしでそのフィールドを読めます。
- **サインイン用の Cookie は HTTPS 上に保たれ、HTTPS のインストールはブラウザーにそこにとどまるよう伝えます。** OneUptime は Cookie を `Secure` なしで設定していたため、HTTPS でサインインしたブラウザーでも、同じアドレスへの通常の HTTP リクエストのたびにセッションを送っていました。現在は、ブラウザーが HTTPS 上にある間に OneUptime が設定する Cookie はすべて `Secure` になり、`HTTP_PROTOCOL=https` のインストールは自分の `HOST` について `Strict-Transport-Security` を送ります。これを受け取ったブラウザーは、その名前にすべてのポートで一年間 HTTPS でだけアクセスします（`HSTS_MAX_AGE_SECONDS`。`config.example.env` に追加されました。`0` にするとブラウザーはこれを忘れます）。カスタムドメイン上のステータスページとダッシュボードは、HTTPS で提供されるときは常に `Secure` の Cookie を受け取り、`Strict-Transport-Security` は受け取りません。アップグレード前からブラウザーにある Cookie は、セッションが更新されるとき、または次回のサインイン時に置き換えられます。`HTTP_PROTOCOL=https` では、HTTPS でサインインする必要があります。`HOST` に通常の HTTP でサインインしても、サインインした状態は保たれません。独自のプロキシの背後で運用している場合は、そのプロキシが `X-Forwarded-Proto` を送ることを確認してください。Caddy と [HTTPS を設定する](/docs/installation/docker-compose#https-を設定する) の Nginx の例は送ります。通常の HTTP で提供されているインストール（`HTTP_PROTOCOL=http`）には変更はありません。
- **OneUptime は、プレースホルダーのままの `ONEUPTIME_SECRET` を拒否します。** OneUptime の各サービスは、呼び出しが自分たちのいずれかから来たことを `ONEUPTIME_SECRET` で互いに証明します。リポジトリがこの値として同梱している値は、どの呼び出し元からのものでも拒否されるようになりました。未設定、`secret`、または `config.example.env` のプレースホルダー（いずれも `please-change-this` を含みます）です。そのような値のままのインストールでも、アプリとワーカーには変更は不要です。これらは代わりに、インストール独自のトークン署名キーから導出したキーで互いを呼び出します。`npm start` と `npm run update` は、`ONEUPTIME_SECRET` がまだプレースホルダーのままなら、`config.env` でランダムな値を設定するようになりました。コンテナを別の方法で起動する場合、または Helm で `oneuptimeSecret` をプレースホルダーに設定している場合に、独自のスクリプトが `ONEUPTIME_SECRET` で OneUptime を呼び出すときは、[ランダムなシークレットを生成する](/docs/installation/docker-compose#ランダムなシークレットを生成する) のとおりに、それを長いランダムな値に設定してください。独自の `ONEUPTIME_SECRET` を設定したインストールには、変更はありません。
- **OneUptime 自身のサービスは、`ONEUPTIME_SECRET` をヘッダーで、それを受け付けるルートにだけ送ります。** それらのルートは、リクエストヘッダー `clusterkey` からだけこれを読み取ります。URL にこれを含むリクエストは拒否されます。OneUptime のどこからも呼ばれていなかったルートは削除されました。キューの統計と失敗したジョブ（`GET .../queue/stats`、`GET .../queue/size`、`GET .../queue/failed`）と、保留中のモニター（`GET /monitor/pending-count/...`、`GET /monitor/pending-list/...`）です。管理者ダッシュボードのサポートバンドルでキューを確認できます。`ONEUPTIME_SECRET` を付けてルートを呼び出すスクリプトでは、今後それを `clusterkey` ヘッダーで送ってください。URL に入れたことがある場合は、アプリと、それを使うすべてのサービスの `ONEUPTIME_SECRET` を変更してください。インストール自身のサービスには、ローリングアップグレード中も含めて変更は不要です。
- **PostgreSQL はサーバー自身でしか応答しなくなり、新しいインストールは専用のデータベースパスワードで始まります。** `docker-compose.yml` は PostgreSQL のポート 5400 をサーバーのすべてのアドレスで公開していました。現在は `127.0.0.1` だけで公開され、`npm run backup` と `restore.sh` はこれまでどおりそこに到達します。開発用スタックも PostgreSQL、ClickHouse、Valkey のポートを同じように公開します。別のマシンからポート 5400 に接続していたものには、SSH トンネルか、 [バックアップと復元](/docs/installation/docker-compose#バックアップと復元) のとおりに公開したプライベートアドレスが必要になります。新しいインストールでは、`DATABASE_PASSWORD` がまだ `config.example.env` のプレースホルダーのままなら、PostgreSQL がデータベースを作成する前に `npm start` がランダムな値に置き換えます。データベースがすでにあるインストールはパスワードをそのまま保ち、それがプレースホルダーである間は `npm start` が警告します。変更方法は [データベースのパスワードを変更する](/docs/installation/docker-compose#データベースのパスワードを変更する) を参照してください。`docker-compose.yml` のポートの行をコメントアウトしていた場合、`git pull` はそのファイルで止まります。`git checkout docker-compose.yml` を実行してから、もう一度 pull してください。Helm でのインストールに変化はありません。
- **同梱の Runner はリポジトリのコマンドを実行しなくなり、必要なものだけを持つようになりました。** Docker Compose（その `runner` サービス）と Helm チャート（`runner.enabled`）が起動する Runner は、独自の Runner を持たないすべてのプロジェクトの AI コード修正を処理します。この Runner はコードリポジトリのセットアップ、ビルド、テストのコマンドを実行しなくなり、そのコードエージェントにはコマンドを実行するツールがありません。修正は書かれ、プルリクエストは検証がスキップされたことを示して開かれ、リポジトリ自身の CI が変更を確認します。また、アプリの環境全体ではなく、自身の OneUptime URL、キー、テレメトリ設定だけで起動します。`runner.extraEnv` や Compose の override で渡した設定はそのまま残ります。プルリクエストが開く前に修正をビルドしてテストするには、[独自の Runner を実行してください](/docs/ai/ai-agent#独自の-runner-を実行する)。これまでどおり修正を検証します。自分でインストールした Runner には変更はありません。
- **間違った 2 要素認証のコードは、どこから来てもアカウント単位で数えられます。** サインインのパスワードが正しいと、認証アプリの間違ったコードは、どのアドレスやネットワークから入力されても、そのアカウントの分として数えられます。5 回続くと、次のコードは確認される前に待つことになり、待ち時間は最初の 1 分から間違ったコードのたびに 2 倍になり、最長 1 時間です。バックアップコードには別の数え方があるので、認証アプリの間違ったコードがそれを止めることはなく、セキュリティキーが止められることもありません。待ち時間が始まると、アカウントの所有者にメールが届きます（多くても 1 日 1 回）。コードが正しいサインイン、新しいパスワード、またはマスター管理者による 2 要素認証のリセットで待ち時間は終わり、間違ったコードは最後のものから 1 日で忘れられます。5 回以内に正しいコードを入力する人には、何も変わりません。 [アカウント](/docs/introduction/your-account) を参照してください。
- **グローバルプローブと同梱の Runner は、リポジトリが同梱する鍵では認証しなくなりました。** グローバルプローブはインストール上のすべてのプロジェクトのモニターを実行し、同梱の Runner はすべてのプロジェクトの AI コード修正を担うため、これらが提示する鍵はインストール独自のものでなければならず、OneUptime のリポジトリで公開されている値であってはなりません。`REGISTER_PROBE_KEY`（グローバルプローブを登録します）、グローバルプローブ自身の鍵（`GLOBAL_PROBE_1_KEY`、`GLOBAL_PROBE_2_KEY`）、および Runner の `ONEUPTIME_RUNNER_KEY` は、未設定、`secret`、または `config.example.env` のプレースホルダー（いずれも `please-change-this` を含みます）のとき、拒否されるようになりました。`npm start` と `npm run update` は、それぞれがまだプレースホルダーのままなら `config.env` でランダムな値を設定し、同梱のプローブは新しい鍵で再登録され、モニターを失いません。Helm チャートはすでにすべてについてランダムな値を生成します。コンテナを別の方法で起動する場合や、グローバルプローブまたはクラスター内 Runner をこれらの鍵のいずれかがプレースホルダーのまま動かす場合は、[ランダムなシークレットを生成する](/docs/installation/docker-compose#ランダムなシークレットを生成する) のとおりに長いランダムな値を設定してください。それまでの間、そのプローブや Runner は登録できません。自分でインストールした、すでに独自の鍵を持つプローブや Runner、および独自の鍵を設定したインストールには、変更はありません。
- **プローブ、Runner、インフラストラクチャエージェント、OneUptime 自身のサービスは、呼び出したサーバー上でだけリダイレクトに従います。** いずれかのキーを含むリクエストは、同じアドレスへのリダイレクト、または同じアドレスが `http` から `https` に変わったものへのリダイレクトにだけ従い、それ以外には従いません。別のサーバーへのリダイレクトはリクエストを失敗させ、エラーにはそのサーバーが示されます。OneUptime のアドレスが別のホスト名（たとえば古いドメインから新しいドメイン）にリダイレクトする場合は、プローブと Runner の `ONEUPTIME_URL`、およびインフラストラクチャエージェントの `--oneuptime-url` をリダイレクト先のアドレスに設定してください。直接応答するアドレスや、`http` から `https` に変わるだけのアドレスには変更はありません。
- **同梱の ClickHouse と Valkey が、それぞれ独自のパスワードを持つようになりました。** `CLICKHOUSE_PASSWORD` または `VALKEY_PASSWORD` が `config.env` でまだ `config.example.env` のプレースホルダーのままなら、`npm start` と `npm run update` は既存のインストールでも、それにランダムな値を設定するようになりました。これは `CLICKHOUSE_HOST` または `VALKEY_HOST` が Docker Compose の実行する ClickHouse または Valkey を指している間だけ行われます。どちらも起動するたびにパスワードを受け取るので、同じ起動で新しいパスワードを使って作り直され、ClickHouse はデータを保持します。どちらかにサインインする独自のツールには、`config.env` の新しい値が必要です。別の場所で実行している ClickHouse やキャッシュのプレースホルダーはそのまま残され、`npm start` がそのことを伝えます。アプリは起動時に、`REGISTER_PROBE_KEY` が未設定かリポジトリが同梱する値である場合や、データストアのパスワードがそのような値である場合にも警告するようになりました。プローブ、Runner、AI エージェントの鍵はもうそのような値に設定できず、そのような鍵を持つ独自の Runner は、ダッシュボードで鍵をリセットして新しい鍵を Runner に設定するまで接続できなくなります。Helm と Altinity オペレーター（`clickhouseOperator.altinity.enabled`）では、新しいインストールはオペレーター自身の ClickHouse ユーザーに、チャートがすべてのインストールに同梱するパスワードではなく、ランダムなパスワードを設定します。既存のインストールはパスワードを保持し、`helm upgrade` が変更方法を表示します。
- **受信メールには、自分だけの Webhook シークレットが必要です。** `INBOUND_EMAIL_DOMAIN` を設定すると、OneUptime は Webhook の URL の末尾が `INBOUND_EMAIL_WEBHOOK_SECRET` であるときだけ SendGrid からのメールを受け取ります。それが空か、セットアップガイドのプレースホルダーである間は、すべてのメールが `503` で拒否され、Incoming Email Monitor にもワークフローにも届きません。アプリは起動時にそのことを示し、`helm upgrade` も同様です。SendGrid の Inbound Parse の設定にある Destination URL の末尾がすでに自分だけの長いランダム値なら、`INBOUND_EMAIL_WEBHOOK_SECRET` をその値に設定します。そうでなければ、[OneUptime を設定する](/docs/self-hosted/sendgrid-inbound-email#oneuptime-を設定する) のとおりに、まずその URL の末尾を新しい値にしてから、シークレットを同じ値に設定します。Docker Compose では `config.env` に設定して `npm start` を実行し、Helm では `inboundEmail.webhookSecret` を設定して `helm upgrade` を実行します。SendGrid は拒否されたメールを最長三日間再試行するため、その間に送られたメールは、設定されたときに届きます。自分のシークレットを設定済みのインストールでは何も変わりません。
- **同梱の Runner は自分の鍵で登録し、`ONEUPTIME_SECRET` を持たなくなりました。** Docker Compose（その `runner` サービス）と Helm チャート（`runner.enabled`）が起動する Runner は、アプリにも渡される自身の `ONEUPTIME_RUNNER_KEY` で登録するようになったため、そのコンテナは、OneUptime の各サービスが互いを呼び出すための鍵である `ONEUPTIME_SECRET` を持たなくなりました。`npm run update` と `helm upgrade` がこれを設定します。コンテナを別の方法で起動する場合は、Runner の `ONEUPTIME_RUNNER_KEY` をアプリに渡し、Runner で `ONEUPTIME_RUNNER_SHARED` を `true` に設定し、その環境から `ONEUPTIME_SECRET` を取り除いてください。以前のリリースの Runner や、まだ `ONEUPTIME_SECRET` を渡されている Runner は、引き続きそれで登録し、アプリはその Runner を更新すべきことをログに出力します。
- **グローバル Runner が OneUptime AI のコード修正を担当し、共有 Runner はなくなりました。** 同梱のグローバル Runner と、マスター管理者が追加したすべてのグローバル Runner は、 **グローバル Runner** で作業するすべてのコードリポジトリで作業するようになりました。これは、グローバル Runner を使うプロジェクトで、Code の Runner 設定でそれを選んでいるリポジトリ、またはデフォルト Runner のないプロジェクトで Runner を選んでいないリポジトリです。グローバル Runner をオフにしたプロジェクトと、独自の Runner を選んでいるリポジトリには変更はありません。グローバル Runner では、修正がリポジトリ自身のセットアップ、ビルド、テストのコマンドを実行することはなく、コードエージェントにはコマンドを実行するツールがありません。修正は書かれ、検証がスキップされたことを示してレビュー用に作成されます。これは以前の共有 Runner と同じです。独自の Runner は引き続き修正をビルドしてテストします。[独自の Runner を実行する](/docs/ai/ai-agent#独自の-runner-を実行する)を参照してください。グローバル Runner は、HTTPS でインターネット上の Git サーバーにだけアクセスします。ただしセルフホストの OneUptime では、サーバー自身がアクセスできるプライベートな Git サーバーにアクセスできます。Bash、SSH、kubectl のステップ、OneUptime AI のコマンド、認証情報が必要なステップは、これまでどおり一切実行しません。グローバル Runner は、引き受けた修正のためだけに動作します。その修正の詳細とリポジトリのトークンを受け取るのは、その修正に取り組んでいる間だけです。どの Runner でも、GitHub リポジトリの修正に渡されるトークンは、GitHub App がアクセスできるすべてのリポジトリではなく、その 1 つのリポジトリにだけアクセスするようになり、修正が終わると Runner がそのトークンを取り消します。上記の注記で同梱の Runner と呼んでいる、別個の共有 Runner はなくなりました。Docker Compose には `runner` サービスがなくなり、`ONEUPTIME_RUNNER_KEY`、`ONEUPTIME_RUNNER_PORT`、`ONEUPTIME_RUNNER_ONEUPTIME_URL` も使わなくなりました。`npm run update` が古いコンテナを削除し(Compose を手動で実行している場合は `docker compose up -d --remove-orphans` が削除します)、これら 3 行は `config.env` から削除してかまいません。Helm チャートには `runner` デプロイメントがなくなり、`runner.*` の値は無視されます。古い values ファイルが引き続き動くように、スキーマはこれらの値を引き続き受け付けます。values から `runner:` を削除し、`runner.keda` を、同じフィールドを持つ `globalRunner.keda` に移してください。`ONEUPTIME_RUNNER_SHARED` を `true` にして共有 Runner として起動された Runner は、共有 Runner がなくなったことをログに出力して停止するようになりました。デプロイメントから削除してください。`GLOBAL_RUNNER_REPLICAS=0` または `globalRunner.enabled: false` を設定している場合、それによって **グローバル Runner** で作業するリポジトリの AI コード修正も止まるようになりました。グローバル Runner をオンに戻すか、それらのリポジトリに Code で独自の Runner を選んでください。管理者ダッシュボードの **設定 → AI** にあったグローバル AI エージェントのページは削除されました。グローバル Runner を管理するには、 **設定** 、 **グローバル Runner** の順に開きます。そのページのグローバル AI エージェントの ID とキーで起動した Runner は、作業を受け取らなくなり、そのことをログに出力します。代わりにグローバル Runner の ID とキーで起動してください。プロジェクトが 12.0 より前に作成した AI エージェントは、これまでどおり動作します。[グローバル Runner](/docs/runbooks/agents#グローバル-runner) を参照してください。
- **プローブと Runner の間違った鍵は数えられます。** 1 つのアドレスが 15 分間に送れるのは、1 つのプローブ、Runner、または AI エージェントに対する異なる間違った鍵 10 個と、`REGISTER_PROBE_KEY` の異なる間違った値 10 個までです。それを超えると、そのプローブ、Runner、エージェントへのリクエストや登録には、15 分が終わるまで、正しい鍵であっても `429` が返されます。リセット前の鍵をまだ送り続けるプローブや Runner は、何度呼び出しても間違った鍵を 1 つ送るだけなので、そのために拒否されることはありません。プライベートネットワークのアドレス、つまり同梱のプローブと Runner が呼び出す場所から送られた鍵は一切数えられないため、その隣から送られたものによってそれらが拒否されることはありません。
- **すべてのインストールが自身のグローバル Runner を動かします。** Docker Compose の新しい `global-runner` サービスと、Helm チャートの `globalRunner` デプロイメントが、自社の Runner を選ばないすべてのプロジェクトの JavaScript のステップを、それぞれインターネットにしかアクセスできないサンドボックスで実行します。これは専用のキー `GLOBAL_RUNNER_KEY` を持ち（`npm start` と `npm run update` がランダムな値を設定し、チャートが生成します）、サーバーのそれ以外のものは何も持ちません。Runner を選んだステップはその Runner を使い続け、既存の Runbook のシークレットは、その **グローバル Runner が使用できる** スイッチをオンにして初めてグローバル Runner に渡されます。オフにするには、`config.env` で `GLOBAL_RUNNER_REPLICAS=0` を設定するか、チャートで `globalRunner.enabled` を `false` にします。[グローバル Runner](/docs/runbooks/agents#グローバル-runner) を参照してください。
- **Runbook のシークレットと、Runbook のステップが使っていた認証情報は Runbook の変数になりました。** Runbook には、ワークフローと同じように変数があります。すべての Runbook が使えるグローバル変数は **Runbook → 設定 → グローバル変数** に、Runbook 自身の変数はその **設定 → 変数** にあります。変数は通常の値かシークレットで、シークレットは暗号化され、読み戻せず、ステップの出力では隠されます。Runbook のシークレットはそれぞれ、同じ名前のシークレットのグローバル変数になり、値、Runner、グローバル Runner のスイッチ (名前は **グローバル Runner が使用できる** になりました) もそのまま引き継ぎ、`{{runbookSecrets.NAME}}` でも引き続き読めます。SSH ステップは bash スクリプトを実行し、シークレット変数でサインインするようになりました。Kubernetes ステップは kubectl ステップになり、kubeconfig の変数を使って kubectl コマンドのスクリプトを実行します。保存されていたステップはすべてこの形に移され、認証情報が持っていた内容はシークレットのグローバル変数にコピーされ、これまでと同じことを行います。認証情報は、OneUptime AI 自身のコマンドのために **Runbook → Runner** の **AI Access** ページに残り、移された Kubernetes ステップは認証情報とアクションを保持していたため、このリリースより古い Runner でもこれまでどおり実行されていましたが、その後 [Runbook の認証情報は削除されました](#runbook-の認証情報は削除されました)。新しい kubectl ステップと、スクリプトまたは kubeconfig を変更した移行済みのステップには、このリリースの Runner が必要です。古い Runner ではそのようなステップが失敗し、その旨が表示されるので、Runner を更新してください。[Runbook の変数](/docs/runbooks/variables) を参照してください。
- **より多くの構成で、訪問者が自分のアドレスを保てるようになりました。** OneUptime は、サインインの制限、そのほかのアドレスごとの制限、IP 許可リストのために、訪問者が接続してくるアドレスで訪問者を数えます。ingress は IPv4 に加えて IPv6 でも待ち受けるようになり、Docker Compose のネットワークの IPv6 は `docker-compose.override.yml` でオンにできます (Docker Engine 27 以降)。これで IPv6 で来た訪問者は、Docker が転送に使うアドレスではなく自分のアドレスを保ちます。同じサーバー上の独自のリバースプロキシが入口なら、ingress を `127.0.0.1` だけで公開し (`ONEUPTIME_HTTP_PORT=127.0.0.1:8080`)、訪問者がプロキシを通してしか OneUptime に届かないようにしてください。`npm start` は、ingress がまだすべてのアドレスで公開されている間、そのことを知らせます。Helm では、`nginx.service.externalTrafficPolicy: Local` が、アドレスを引き渡すロードバランサーを通っても各訪問者のアドレスを保ちます。これが未設定の間は、`helm install` と `helm upgrade` がそのことを知らせます。**管理者ダッシュボード → OneUptime のヘルス** は、複数の人が同じプライベートネットワークアドレスからサインインしているときに知らせます。これらのどれかを設定するまで、ネットワークと Service はそのままです。どんな値でも nginx に拒否されていた `NGINX_LISTEN_OPTIONS` が使えるようになりました。[訪問者のアドレス](/docs/installation/docker-compose#訪問者のアドレス)を参照してください。
- **コードリポジトリが Runner を選ぶようになり、Runner から AI コード修正のスイッチがなくなりました。** コードのリポジトリの設定で、AI がそこで作業する Runner を選びます。何も選んでいないリポジトリは、プロジェクトがグローバル Runner を使用している間はグローバル Runner で作業します。アップグレードでは各プロジェクトの選択が引き継がれます。そのリポジトリは、**Runs AI Code Fixes** をオンにしていた Runner (最も最近に応答があったもの) を選び、スイッチは削除されます。Runner がコードの作業を取得するのは、それを選んでいるリポジトリの分だけになり、そのトークンを受け取るのもその Runner だけです。どのリポジトリにも選ばれていない Runner は何も取得しません。[リポジトリの Runner を選ぶ](/docs/ai/ai-agent#リポジトリの-runner-を選ぶ) を参照してください。
- **OneUptime AI は任意の Runbook、またはルールが許可したものだけで修正し、ルールは自分の Runner を選びます。** 自動修復ルールは **修正方法** を尋ねなくなりました。OneUptime AI は、一致したものを影響を受けたクラスターまたはホストの AI エージェントを通じて修正し、プロジェクトの合う Runbook - 任意のもの、またはルールが **その他の項目** で指定した **Runbook** だけ - を実行でき、ルールがそこで選んだ **Runner** で独自のコマンドを実行します。ルールがない場合も、OneUptime AI は新しいインシデントやアラートごとに合う Runbook を承認のために提案します。**修正方法** を **Runbook** にして保存されたルールは、一致するたびに Runbook を開始し続けます(**毎回実行する**)。Runner からは **AI 修復コマンドを実行** のスイッチがなくなります。ルールのため、または Kubernetes クラスターの AI アクセスのために Runner を選ぶことで、OneUptime AI のコマンドがその Runner で実行できるようになり、SSH の認証情報を持つ Runner を選ぶには Runbook の認証情報を読む権限が必要です。アップグレード後も各ルールはこれまでどおりに動作します。AI がコマンドを作成し、Runner を指定していなかったルールは、実行されていたプロジェクトの Runner を指定し、それが 1 つだけだった場合はその Runner を選びます。どの Runner のスイッチも変わらないため、スイッチがオフの Runner に紐付けられたクラスターは、AI エージェントのページで Runner を選び直すよう求めます。[調査・修正されるインシデント](/docs/ai/ai-sre#調査修正されるインシデント) を参照してください。
- **Runbook のステップは、実行される前に承認を求めます。** 承認のスイッチは、その前のステップではなく、止めるステップ自体にあります（ **このステップを実行する前に承認を要求** ）。アップグレードでは、各承認が以前と同じ場所で止まるように、すべての Runbook の承認を移動します。あるステップの後の承認は次のステップの前の承認になり、Manual ステップが続くステップの後の承認はその Manual ステップ自身の停止になり、最後のステップの後の承認は末尾の Manual ステップ **Approve the result** になります。すでに始まっている実行は、始まったときのとおりに終わります。API と Terraform では、このスイッチは `requireApprovalBeforeRunning` です。`requireApproval` も引き続き機能し、そのステップの後の承認を意味します。そのため、これをオンにしている Terraform 構成では、アップグレード後に `steps` のインプレース更新が一度計画されますが、適用しても Runbook の実行方法は何も変わりません。 [失敗時の処理と承認](/docs/runbooks/authoring#失敗時の処理と承認) を参照してください。
- **Runner を選んでいないコードリポジトリは、プロジェクトのデフォルト Runner に従います。** これまでは、デフォルトの Runner があるプロジェクトでもグローバル Runner で作業し、GitHub App がインポートしたリポジトリはデフォルトのコピーで始まり、後でデフォルトが変わってもそのままでした。今後、何も選んでいないリポジトリはプロジェクトのデフォルト Runner で作業し、Runbook のステップと同じようにデフォルトと一緒に移ります。デフォルトのないプロジェクトでは、これまでどおりグローバル Runner で作業します。アップグレードでは、どのリポジトリも今の作業場所のままです。すでにデフォルトの Runner があるプロジェクトで何も選んでいないリポジトリは、代わりに **グローバル Runner** を選び、Runner を選んでいたリポジトリはそれを使い続けます。API と Terraform では、`isGlobalRunnerPicked` がリポジトリが **グローバル Runner** を選んだことを示します。 [リポジトリの Runner を選ぶ](/docs/ai/ai-agent#リポジトリの-runner-を選ぶ) を参照してください。
- **サーバー全体で SSO が必須の間、サインインページには SSO だけが表示され、グローバルプロバイダーは 1 つのページにまとまります。** サーバー全体で "Require SSO to Sign In" がオンのとき、サインイン、シングルサインオン、サインアップの各ページには有効な各グローバル SSO プロバイダーのボタンが表示され、パスワード、パスキー、Microsoft でのサインイン、サインアップはありません。サーバーも、パスワードでサインインするスクリプトを含めてこれらを拒否し、引き続きサインインできるのは `/accounts/admin-login` でのマスター管理者のパスワードまたはパスキーだけです。パスワードでサインインしている人は、プロジェクトを開くために SSO でサインインします。そのページには、そのプロジェクトにサインインさせるグローバルプロバイダーも表示されるようになりました。Admin Dashboard では、Global SSO と Global OIDC の一覧が設定内の 1 つのシングルサインオンページにまとまり、プロバイダーの下に "Require SSO to Sign In" があります。以前のアドレスを開くとこのページが開きます。[グローバル SSO](/docs/identity/global-sso#sso-を必須にする) を参照してください。
- **所有スコープの権限は、その権限を持つチーム自身が所有するものに届きます。** **所有** スコープのチームの権限は、操作する人、またはその人のいずれかのチームが所有するリソースに届いていました。所有するインシデントを変更できるチームと、所有するインシデントを閲覧だけできる別のチームの両方に入っている人は、2 つ目のチームのインシデントも変更できました。現在、各チームの所有スコープの権限が届くのは、その人が所有するものと、そのチームが所有するもので、その人のほかのチームだけが所有するものには決して届きません。これは、リソースの読み取り、変更、削除、リソースのオーナーの追加と削除（そのため、この方法で 1 つ目のチームを 2 つ目のチームのインシデントのオーナーにすることはできません）、属するレコードからオーナーを受け継ぐメモやそのほかのレコード、そしてテレメトリに当てはまります。カスタムロールの所有スコープの権限は、そのロールが与えられた各チームが所有するものに届きます。プロジェクト全体に対する権限やラベルに限定された権限、本人が所有するものについては、これまでと変わりません。ほかのチームの所有に頼っていた人は、自分のチームもそれらのリソースのオーナーにしてもらうか、プロジェクト全体に対する権限が必要です。[スコープ](/docs/permissions/index#スコープ-許可権限が及ぶ範囲) を参照してください。
- **ラベルに限定したチームの権限は、どのスコープで保存されていても、再びラベルに限定されます。** スコープの列は既定値「すべて」とともに追加されたため、古いインストールでラベルに限定していた権限はどれも「すべて」として保存されていました。API や Terraform の呼び出し元がラベル付きでスコープなしに書き込む権限も同じです。そして、ダッシュボードがそのような行を **特定のラベルが付いたリソースのみ** と表示していた一方で、すべてのチェックはそれをプロジェクト全体に届くものとして読み取っていました。現在は、ダッシュボードの表示どおり、そのラベルのいずれかを持つリソースに届きます。すべてのリソースに届くべきチームには、ラベルなしの権限が必要です。プロジェクト所有者、プロジェクト管理者、Settings と請求のロールは、これまでどおりプロジェクト全体に届きます。
- **ラベルを削除すると、そのラベルだけに限定された権限も削除されます。** チーム、API キー、カスタムロールの権限のうち、ラベルがすべて削除されたものは、ラベルがなくなった時点で何にも届かないはずですが、ラベルが 1 つも残っていないため、プロジェクト全体に対する権限として読み取られていました。現在は、ラベルより先にその権限が削除されるため、各自ができることは削除前と変わりません。ほかのラベルが残っている権限はそのまま残ります。
- **非公開のインシデント、アラート、エピソードは、それを所有するチームを通じてのみ変更されます。** インシデントを変更できるチームと、非公開インシデントを所有しそれを閲覧することしかできない別のチームの両方に所属する人は、1 つ目のチームを通じてそのインシデントを変更できました。編集、状態の変更、メモ・オーナー・ロールの追加、削除を、ダッシュボード、API、一括操作、Slack、Microsoft Teams、OneUptime AI から行えました。現在、非公開レコードは、それを所有するチームの権限（それぞれのスコープとラベルが適用されます）と、オーナーとして指定された人の権限でのみ変更されます。メモ、オーナー、状態の履歴、ロール、リンク、エピソードのメンバー、通話も同様です。状態の履歴、公開メモ、ロール、SLA、測定値も、ほかの部分と同様に、そのレコードを閲覧できる人だけが読み取れるようになりました。プロジェクト所有者とプロジェクト管理者、およびワークフローのステップは、これまでどおりすべての非公開レコードを変更できます。非公開レコードを所有していても権限を持たないチームのメンバーは、そのレコードを閲覧できますが、どれも変更できません。また、保留中の招待では、チームの非公開レコードが表示されなくなりました。非公開レコードを所有するチームに、そのメンバーが操作に使うべき権限を与えるか、それらのメンバーをオーナーにしてください。[非公開のインシデント、アラート、エピソード](/docs/permissions/index#非公開のインシデントアラートエピソード)を参照してください。
- 移動したり厳しくなったりしたエンドポイント（`GET /api/global-config/license` や、セルフホスト版のインストールが提供しなくなったライセンスサーバーのエンドポイントを含む）については、上の [API とエンドポイントの変更](#api-とエンドポイントの変更) を参照してください。
:::

### ワークフローの手順はプロジェクト管理者として動作します

ワークフローの Find、Create、Update、Delete の手順と、On Create、On Update、On Delete のトリガーは、これまで OneUptime 自身として動作しており、権限、列、プランのチェックは何も適用されていませんでした。現在は、ワークフローのプロジェクトの **プロジェクト管理者** として、プロジェクトのプランのもとで動作します。[ワークフローの手順でできること](/docs/workflows/configuration#ワークフローのステップができること) を参照してください。

既存のワークフローで変わること:

- チーム、チームメンバー、チームの権限、カスタムロール、API キーの権限を作成、変更、削除する手順は、何を付与するものでも拒否されます。**プロジェクト所有者** や **プロジェクト管理者** も例外ではありません。ワークフローの手順は、プロジェクトにアクセスできる人を変えません。これらの変更は、プロジェクトのチームと API キーを管理する人が行います。
- フィードのエントリを編集または削除した手順、通知ログを書き込んだ手順、OneUptime が自分で管理する値（検証済みの CNAME、チームの保護スイッチ、主要なインシデントロール、通知とリマインダーのフィールド、現在のオンコール担当者、SLO の結果、非公開ユーザーのパスワードリセットトークン…）を設定した手順、レコードを別の親に移した手順は拒否されます。一覧はそのページにあります。
- `createdIncidentTemplateId` を送ってテンプレートから宣言していた **Create One Incident** の手順は拒否されます。代わりに、手順の **インシデントテンプレート** 設定でテンプレートを選び、その **JSON Object** から `createdIncidentTemplateId` を取り除いてください。すると手順は、ダッシュボードと同じようにテンプレートからインシデントを宣言し（手順が設定するものは状態も含めてすべて優先されます）、テンプレートのオーナーを追加し、テンプレートを記録します。まだこの列を送っている手順の実行ログは、その設定を案内します。[テンプレートからインシデントを宣言する](/docs/workflows/components#テンプレートからインシデントを宣言する) を参照してください。
- プローブや AI エージェントを誰が作成したかを選択する手順は拒否されます。
- SMTP サーバー、通話と SMS のプロバイダー、SNMP の認証情報、ビデオ通話の接続、API キー、Runbook の認証情報を指定する手順は拒否されます。たとえば、ステータスページの SMTP サーバーを設定する手順や、API キーに権限を付与する手順です。手順が、認証情報を保持する設定の読み取りを借りることはありません。その変更は、それらを読み取れる人が行う必要があります。レコードがすでに指定しているものを保持する手順や、それを空にする手順は拒否されません。
- OneUptime Cloud では、プロジェクトのプランに含まれないものを作成または変更する手順は、ダッシュボードと同じく、必要なプランを示して拒否されます。
- Update の手順はプロジェクトを書き込まなくなりました。これまでどおり、レコードは自分のプロジェクトにとどまります。

拒否された手順は、拒否された変更を行わずに **エラー** 出力に進み、その実行ログには手順と理由が記録されます（Create Many の手順は拒否されたレコードで止まり、それより前に作成したものは残ります）。アップグレードの後、ワークフローの **実行履歴** で拒否された手順がないか確認してください。

変わらないこと: API、Terraform、MCP サーバーはすでに呼び出し元にこれらのチェックを適用しており、それは今も同じなので、これらには何も変わりません。ほかのシステムとやり取りするワークフローの手順（API、メール、チャット、Custom Code、AI）には影響しません。ワークフローを編集または実行できる人も変わりません。

監査ログは、ワークフローの手順が行う変更を記録し、その時点の名前でワークフローを示すようになりました。以前はシステムイベントで、 **システムイベントを保存** がオンのときにだけ記録されていました。監査ログの 2 つの新しい列 `workflowId` と `workflowName` は起動時に追加されます。アップグレード前に書き込まれたエントリは、これまでどおりに読み取れます。

Slack と Microsoft Teams の操作も、プロジェクトのプランに従います。オンコールを含まないプランでチャットからオンコールポリシーで呼び出すと、ダッシュボードと同じく、必要なプランを示して拒否されます。

### IPv6 の Ping、Port、SSL モニター

前後に空白を付けて貼り付けた Ping や Port のターゲット（ルッキンググラスやルーターの設定からアドレスをコピーするとこうなります）は、切り詰められて保存されていました。`2001:518:2800:9::2 ` はホスト `2001` とポート `518` になっていました。どちらの部分も有効なため、何も失敗せず、エラーも表示されませんでした。モニターは誰も入力していないホストを監視していただけです。IPv4 アドレスは、区切るコロンがないため影響を受けませんでした。14 は解析を修正し、あわせて、macOS と FreeBSD のプローブで IPv6 の Ping モニターが即座に恒久的に失敗していた問題（実際の障害として報告されていました）と、IPv6 の SSL モニターが `ENOTFOUND` で失敗していた問題も修正しています。

すでに保存されたターゲットのマイグレーションはないため、 **アップグレードの後、IPv6 の Ping、Port、SSL モニターをそれぞれ開き直して保存し直し**、表示されるターゲットを確認してください。macOS や FreeBSD のプローブで恒久的に失敗していたモニターが正しい状態を報告し始め、それによってインシデントが解決されたり、新しいインシデントが発生したりすることがあります。

### ログとトレースの属性値による検索はインデックスを使う

`@http.route:/orders` やファセットのサイドバーでクリックした値など、属性値で絞り込んだログとトレースは、これまで時間範囲内のすべてのログ行やスパンの属性を読んでいました。負荷の高いインストールでは、数時間以上にわたる検索が 45 秒のクエリ制限で止まることがありました。14 はログとスパンのテーブルの属性値にインデックスを追加するため、こうした検索はその値を含みうるテーブルの部分だけを読みます。リスト、チャート、ファセットの件数、エクスポートは、これまでと同じ結果をより早く返します。

最も効果があるのは、リクエストパスやユーザー、テナント、注文、セッションの ID のように、少数の行だけが持つ値です。`GET` のように大半の行が持つ値はあまり速くならず、ワイルドカード、「含む」、除外、比較、`@k:*` はこれまでと同じだけ読みます。

作業は不要です。起動時に OneUptime は `LogItemV3` と `SpanItemV3` を書き直さずにインデックスを追加し、新しいログとスパンには届いた時点でインデックスを付けます。その後 ClickHouse が、すでにあるログとスパンにバックグラウンドでインデックスを付けます。取り込みや検索と並行して各行の属性を一度ずつ読むもので、保持しているすべてのデータに対する検索 1 回分ほどの作業です。古い日は、処理が届いた順に速くなります。インデックスにより、この二つのテーブルのサイズは数パーセント増えます（私たちの測定では 4%）。

バックグラウンドでのインデックス作成の進行状況を確認するには、`clickhouse-client` で次を実行します。まだインデックスを作成中のテーブルごとに残りのパート数が表示され、完了すると何も表示されません。

```sql
SELECT table, parts_to_do
FROM system.mutations
WHERE command LIKE '%idx_attribute_values%'
  AND NOT is_done;
```

非常に大きなインストールでインデックス作成が負荷になる場合は、次で止めます（`oneuptime` は既定のクラスター名です）。

```sql
KILL MUTATION ON CLUSTER 'oneuptime'
WHERE command LIKE '%idx_attribute_values%';
```

まだ処理が届いていない日は、その後、再びマージされるか保持期間を過ぎるまで、これまでどおり検索されます。

### Kubernetes エージェントのチャート: Kubernetes AI エージェント

`kubernetes-agent` チャートは、既定で **Kubernetes AI エージェント** を実行するようになりました。これは 1 つの小さな読み取り専用の Pod（`component=ai-agent`、イメージ `oneuptime/agent`）で、OneUptime AI がそのクラスターのインシデントやアラートを調査する間に `kubectl` を実行できるようにします。`aiAccess.enabled=true` でインストールされていたクラスター内の Runner を置き換えます。OneUptime 12 で廃止された AI Agent とは関係ありません（[スタンドアロンの AI Agent を実行していた場合](#スタンドアロンの-ai-agent-を実行していた場合)）。

- **チャートより先に OneUptime サーバーをアップグレードしてください。** AI エージェントには、古いサーバーにはない API が必要です。古いサーバーに対しては "This OneUptime server does not have the Kubernetes AI agent API" とログに記録して 5 分ごとに再試行しますが、チャートのアップグレードによって、古いクラスター内の Runner はすでに削除されています。サーバーをアップグレードできるまでは、サーバーに合ったバージョンのチャートをインストールしてください（`--version <your OneUptime version>`）。
- **アップグレードが待機する場合は、イメージをミラーするか、エージェントを無効にしてください。** チャートのアップグレードは、`docker.io/oneuptime/agent` を取得する Pod を追加します。ノードがミラーやイメージの許可リストを通じてイメージを取得し、`--wait` や `--atomic`、Terraform、Flux でアップグレードしている場合は、イメージをミラーして `aiAgent.image.repository`（プライベートレジストリの場合は `aiAgent.imagePullSecrets` も）を設定するか、`--set aiAgent.enabled=false` を渡してください。そうしないと Pod が準備完了にならず、アップグレードはタイムアウトし、`--atomic` はリリース全体をロールバックします。
- **`aiAccess` の設定は引き継がれます。** 書き込みアクセス、名前空間の一覧、ノード操作のスイッチ、`aiAccess.extraEnv` は、対応する `aiAgent.*` の値を設定するまで適用され続け、その値は常に優先されます。`aiAccess.enabled=false` は AI エージェントをオフにしません（オフにするのは `--set aiAgent.enabled=false` です）。`aiAccess.image` と `aiAccess.resources` は引き継がれません。
- **クラスターの AI 設定は保持され**、サーバーのアップグレードによって 2 つの変更が加えられます。誰かが Runner（クラスター内の Runner でもそれ以外でも）のバインドを解除するか削除していたクラスターは、kubectl アクセスがオフの状態で始まり、 **Enable AI Command Execution** を一度もオンにしなかったプロジェクトのクラスターでの **自動** または **承認をバイパス** は、 **承認を求める** になります。
- **チャートをダウングレードするには `helm rollback` を使い**、`helm upgrade --version <older version>` は使わないでください。古いチャートのスキーマは、リリースに保存された `aiAgent` の値を拒否します。アップグレードから 1 週間以内なら、ロールバックでクラスター内の Runner が戻り、AI エージェントが停止すると自動的に再接続します。それ以降は OneUptime が古い Runner を削除している可能性があり、ロールバックした Runner は、API か Terraform でクラスターに再びバインドする（クラスターの **AI アクセスの Runner**。プロジェクト所有者、プロジェクト管理者、 **Edit AI Rule** がこれを行えます）か、チャートを再びアップグレードするまで使われません。

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set aiAgent.enabled=true
```

リリース名と名前空間が異なる場合は、自分のものを使ってください。詳細は Kubernetes エージェントのページの [エージェントのアップグレード](/docs/telemetry/kubernetes-agent#エージェントのアップグレード) にあり、[AI SRE – クラスターへのアクセス](/docs/ai/ai-sre#クラスターへのアクセス-oneuptime-ai-に-kubectl-を実行させる) では、エージェントが行えることと、見つけた問題を修正させる方法を説明しています。

### AI が行えることは AI エージェントで設定します

Kubernetes クラスターやインフラストラクチャのリソースでの調査と修正は、AI エージェント自身の設定になりました。チャートの `aiAgent.investigation` と `aiAgent.fixes`、またはリソースの AI エージェントが動作する場所での `ONEUPTIME_AI_INVESTIGATION` と `ONEUPTIME_AI_FIXES` です。エージェントがそれらを報告し、OneUptime がそれらを適用し、AI エージェントのページはそれらを読み取り専用で表示します。 **変更** は何かを保存する代わりに、各オプションのコマンドを表示します。

- **選んだ設定はそのまま残ります。** 誰かが AI エージェントのページで AI 設定を選んだクラスターやリソースは、エージェントの構成がそれを指定するまで、その設定を保持します。このリリースより古いエージェントやチャートは何も報告せず、ページはこれまでどおりに設定します。
- **それを指定する構成が優先されます。** その場合 OneUptime は、構成がそれを指定しなくなるまで、AI エージェントのページ、API、Terraform など、ほかの場所で行われた変更を拒否します。コマンドの許可リストはページに残ります。
- **まだ何も選んでいない場合: エージェントの既定値。** 調査はオン、修正は、エージェントに書き込みアクセスがあれば **承認を求める**、なければ **オフ** です。
- バインドした Runner を通じて AI コマンドを実行するクラスターは、ページで設定を保持します。

コマンドは [AI SRE – クラスターへのアクセス](/docs/ai/ai-sre#クラスターへのアクセス-oneuptime-ai-に-kubectl-を実行させる) と [インフラストラクチャの AI エージェント](/docs/ai/infrastructure-ai-agents#ai-に許可することエージェントで設定) にあります。

### Runbook の認証情報は削除されました

**Runbook → Runner** の **AI Access** ページはなくなり、そこに保存されていた Runbook の認証情報もなくなりました。これらは、OneUptime AI 自身のコマンドが SSH でサーバーに、またはクラスター外の Runner から Kubernetes クラスターに到達するためのものでした。ホストと Kubernetes クラスターには独自の AI エージェントがあり、OneUptime AI のコマンドを自身のアクセス権で実行します。Runbook のステップは [Runbook の変数](/docs/runbooks/variables) でサインインします。

アップグレード後に変わること:

- **認証情報は削除されます。** まだ認証情報を指定していた Runbook のステップは、変数への移行でほかのステップが移されたのと同じ方法で、先にシークレットの Runbook 変数に移され、これまでどおり実行されます。サーバーが鍵をもう復号できないなどの理由で移せない認証情報は残され、アップグレードのログにその名前と理由が記録されます。以前に移された Kubernetes ステップは、古い Runner のための認証情報やアクションをもう保持しません。すべての kubectl ステップには 14.0.79 以降の Runner が必要です。
- **OneUptime AI は SSH コマンドを実行しません。** SSH コマンドを含むプランは承認されなくなり、アップグレード前にキューに入っていたコマンドは理由を示して失敗します。ホストは、その [AI エージェント](/docs/ai/infrastructure-ai-agents) を通じて、または SSH ステップが変数でサインインする Runbook によって修正します。
- **クラスター外の Runner へのクラスターのバインドは解除されます。** OneUptime AI は、Kubernetes エージェントのチャートがインストールする Kubernetes AI エージェントを通じてそのクラスターに到達し、その AI 設定はほかのクラスターと同じようにそのエージェントの構成に従います。以前のクラスター内 Runner にまだバインドされているクラスターは、チャートがアップグレードされるまでそれを保持します。
- **Runbook Credential の 4 つの権限は削除されます。** それらを持っていたすべてのチーム、API キー、カスタムロールから削除され、ほかに持っているものは変わりません。
- **API と Terraform。** `RunbookCredential` と Terraform リソース `oneuptime_runbook_credential` はなくなり、Kubernetes クラスターの `aiAccessCredentialId` (`ai_access_credential_id`) もなくなりました。Runbook のステップに `credentialId` を与える保存は拒否されます。変数でサインインするスクリプトとしてステップを書いてください。

**AI Access** ページの古いアドレスは **Runbook → Runner** を開きます。

### AI を有効化は唯一の AI スイッチです

**プロジェクト設定 → AI → AI 機能** には 3 つのスイッチがありました。 **Enable Auto-Remediation** と **Enable AI Command Execution (for Runners)** はなくなり、自動修復と Runner での AI コマンドは、 **AI を有効化** がオンなら実行されます。 **AI を有効化** をオフにすると、AI を使わずに Runbook を開始する自動修復ルールを含め、ほかのすべての AI 機能と一緒にそれらも止まります。そのため、すでに **AI を有効化** がオフのプロジェクトは、アップグレード後にそれらのルールを実行しなくなります。ルールを保つには **AI を有効化** をオンにしてください。

この 2 つのスイッチは、一部の修正を抑えていました。スイッチがなくなっても人の判断なしにシステムの変更が始まらないように、サーバーのアップグレードはそれらの修正を事前に確認するものに切り替えます。

- **Enable Auto-Remediation** をオフにしていたプロジェクトでは、 **完全自動** のルールは **提案** になり、 **自動** または **承認をバイパス** に設定されたクラスターとリソースは **承認を求める** になります。
- **Enable AI Command Execution** を一度もオンにしなかったプロジェクトでは、AI にコマンドを作成させる **完全自動** のルールは **提案** になります。クラスターにバインドした Runner を通じて（Kubernetes の認証情報で）AI がアクセスする Kubernetes クラスターは、 **自動** または **承認をバイパス** から **承認を求める** に変わります。Kubernetes AI エージェントを通じてアクセスするクラスターはモードを保持し、リソースも同様です。それらにはこのスイッチは不要でした。

オフになるものはありません。スイッチのいずれかが抑えていたルール、クラスター、リソースは修正を提案し始め、各修正は引き続き人を待ちます。プロジェクトで自動修復を行わないようにするには、 **AI を有効化** をオフにするか、 **新しいインシデントを自動的に修正する** と **新しいアラートを自動的に修正する** をオフにしてください（インシデントまたはアラート → AI → 設定。[新しいインシデントとアラートの修正には専用のスイッチがあります](#新しいインシデントとアラートの修正には専用のスイッチがあります) を参照）。`enableAutoRemediation` や `enableAiCommandExecution`（Terraform では `enable_auto_remediation` や `enable_ai_command_execution`）を設定している API クライアントと Terraform の構成は、それらの設定をやめてください。

### 新しいプロジェクトはすべての AI 機能がオンの状態で始まります

アップグレード後に作成したプロジェクトは、インシデントとアラートの自動調査だけでなく、すべての AI 機能がオンの状態で始まります。ポストモーテムの下書き（インシデント → AI → 設定）と、修正のプルリクエストや予期された拒否の例外の自動アーカイブを含む AI Insights（AI → インサイト → 設定）です。OneUptime AI がインシデントとアラートのために作成するプルリクエストは修正の一部で、修正はオフの状態で始まります。[プルリクエストのスイッチは自動修復ルールに移りました](#プルリクエストのスイッチは自動修復ルールに移りました) を参照してください。

既存のプロジェクトは現在の設定を保持し、アップグレードで何かがオンになることはありません。また、オンであっても動作するとは限りません。各機能には引き続き LLM プロバイダー（OneUptime Cloud では AI クレジットも）が必要で、プルリクエストを作成する機能には、接続されたリポジトリとコード修正の機能を持つ Runner が必要です。それぞれの設定ページで個別にオフにするか、 **AI を有効化** ですべてをオフにしてください。

API で作成したプロジェクトで、これらのフィールドのいずれかを `false` に設定したものは、その機能をオフのまま保ちます。これらの属性に対する Terraform プロバイダーの既定値は引き続き `false` なので、Terraform で作成したプロジェクトは、構成でそれらを `true` に設定しない限り、オフの状態で始まります。

### AI には既定で上限がありません

AI が自分で行う作業の上限はすべてオプトインになり、誰も設定していない上限は適用されません。既存のプロジェクトでこれらの設定が空のままだった場合、以前は既定値が使われていましたが、現在は上限がありません。

| 設定 | 以前 | 現在 |
| --- | --- | --- |
| **調査する最小重大度** （アラート） | プロジェクトの重大度の上位 2 段階 | すべての重大度 |
| **再調査のクールダウン（分）** （インシデントとアラート） | 30 分 | クールダウンなし: すべてのインシデントとアラートを調査 |
| **インシデント調査の最大同時実行数**、 **アラート調査の最大同時実行数** | 3。設定した値は 1–25 に制限されていた | 上限なし: すべての調査がすぐに始まる |
| **1 日あたりのインシデントの AI 修正タスクの上限**、 **1 日あたりのアラートの AI 修正タスクの上限** | UTC の 1 日あたり 25 | 上限なし |
| インシデントとアラート以外の AI の作業: インサイトのトリアージと、例外、インサイト、パフォーマンスの修正タスク | 同時に 3 件の実行、UTC の 1 日あたり 25 件の修正タスク | 上限なし |
| **オープンにできる修正プルリクエストの最大数** （リポジトリの **設定** ページ） | 5 | 上限なし |

プロジェクトがすでに設定した値はそのまま保持され、何もマイグレーションされません。同時実行数の上限が 25 に制限されなくなったことを除き、これまでどおりに動作します。上限は 1 以上の任意の数にできます。調査が空きを待ってキューに入るのは上限のあるレーンだけで、キューに入った調査は引き続き 30 分で期限切れになります。0 は、これまで一時停止していた場所で引き続き一時停止します。1 日あたりの修正タスクの上限が 0 ならそのレーンの修正タスクを一時停止し、 **オープンにできる修正プルリクエストの最大数** が 0 ならそのリポジトリでの AI の修正プルリクエストをブロックします。クールダウンは引き続き最大 1440 分（1 日）に制限されます。

以前の上限を保つには、自分で設定してください。 **インシデント → AI → 設定** と **アラート → AI → 設定** で **調査する最小重大度**、クールダウン、同時実行数の上限、1 日あたりの修正タスクの上限を、各リポジトリの **設定** ページで **オープンにできる修正プルリクエストの最大数** を設定します。インシデントとアラート以外の AI の作業には設定がないため、これらの上限なしで実行されます。 **1 日あたりのインシデントの AI トークンの上限** と **1 日あたりのアラートの AI トークンの上限** （0 は引き続きそのレーンを一時停止します）や、調査の時間制限は変わりません。これらはすでに既定で未設定、つまり上限なしでした。

インシデントとアラートのサイドメニューでも AI のページが変わりました。各メニューの **AI** セクションは、 **エピソード** の直後にあり、開くまで折りたたまれていて、OneUptime AI がその種類のシグナルに対して行うことをすべてまとめています。新しい **インサイト** と **ログ**、次に **調査** と呼ばれていたページである **設定**、 **修復** と呼ばれていたページである **自動修復ルール** です。アドレスは `…/settings/ai` と `…/settings/auto-remediation-rules` から `…/ai/settings` と `…/ai/auto-remediation-rules` に移りました。古いアドレスは新しいページを開くため、ブックマークは引き続き使えます。

### AI の実行に残る制限は制限時間だけになりました

OneUptime AI の実行は、これまで決まった回数で止まっていました。たとえば調査ではモデル呼び出し 100 回とツール呼び出し 300 回、コードタスクではモデル呼び出し 40 回と出力トークン 100,000 個です。これらはなくなりました。実行は作業に必要なだけ呼び出しを行い、最長 120 分続きます。制限時間が未設定の調査には、これまで制限がありませんでしたが、これからは同じく 120 分で止まります。堂々巡りする調査や回答は引き続きループ検出で止められ、どの実行も停止できます。

既存のプロジェクトでは、難しい質問にこれまでより多くの呼び出しがかかることがあり、その分トークンが増え、OneUptime Cloud では AI クレジットも多く使われます。1 日の使用量は引き続きプロジェクトの 1 日あたりの上限で抑えられます。すべての実行をもっと小さく抑えるには、**プロジェクト設定 → AI → AI 機能** の **その他の設定** で **実行あたりのモデル呼び出し数**、**実行あたりのツール呼び出し数**、**実行あたりのトークン数** または **実行あたりの制限時間（分）** を設定します。そのいずれかに達した実行は、見つかったことを回答し、どの上限で止まったかを伝えます。移行されるものはありません。これまでこれらの設定を持つプロジェクトはなかったためです。

このリリースより前の Runner は、引き続きモデル呼び出し 40 回と出力トークン 100,000 個でコードタスクを止めます。この上限をなくすには Runner をアップグレードしてください。

### 1 日あたりの AI の上限のために AI Logs にインデックスが追加されます

プロジェクトの 1 日あたりの AI の上限（ **プロジェクト設定 → AI → AI 機能 → その他の設定**）と、インシデントとアラートの 1 日あたりのトークンの上限は、AI を呼び出すたびに、その日の AI Logs を合計します。これまではプロジェクトがこれまでに書き込んだすべての AI Logs を読み取っており、セルフホスト版のインストールはそれをすべて保持しています。アップグレードでは、AI Logs（`LlmLog`）に、プロジェクトと各呼び出しの時刻に対するインデックスが追加されるため、各チェックはその日のものだけを読み取ります。AI Logs のページでも、プロジェクトのログがより速く一覧表示されます。

何もする必要はありません。インデックスはアップグレード中にオンラインで作成され（`CREATE INDEX CONCURRENTLY`）、作成中も AI の呼び出しは動作し続けます。大きな AI Logs テーブルでは数分かかります。作成は、バックアップなど長時間実行中のトランザクション 1 つの後ろで最大 2 分待ち、最大 15 分実行されます。完了できなかった場合でもアップグレードは完了し、上限はインデックスなしで動作し続け、ログにはその旨と作成方法が記録されます。OneUptime のデータベースで、トランザクションの外で、いつでも次を実行してください。

```sql
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_LLM_LOG_PROJECT_CREATED_AT"
  ON "LlmLog" ("projectId", "createdAt");
```

未完了の（INVALID の）コピーが残っているとログに記録されている場合は、先に `DROP INDEX CONCURRENTLY IF EXISTS "IDX_LLM_LOG_PROJECT_CREATED_AT";` で削除してください。これは、アップグレード中にバックアップが実行されている場合に起こります。バックアップは終わるまでテーブルを保持します。アップグレード前にこの方法で作成したインデックスは、そのまま保持されます。

`migrate.hook: true` の Helm では、`helm upgrade` はマイグレーションを待ちます（既定では 5 分）。AI Logs のテーブルが非常に大きい場合は、このアップグレードを `--timeout 20m` で実行してください。

### 新しいインシデントとアラートの修正には専用のスイッチがあります

**インシデント → AI → 設定** と **アラート → AI → 設定** には、それぞれ新しいスイッチ **新しいインシデントを自動的に修正する** と **新しいアラートを自動的に修正する** があります。オフの間は、その種類の新しいものは何も修正されません。Kubernetes クラスターやホストの修正も、自動修復ルールも行われません。OneUptime AI にインフラストラクチャを変更させるものなので、新しいプロジェクトでもオフの状態で始まります。 **AI を有効化** は引き続き、すべての AI を一度にオフにします。

アップグレードは、各プロジェクトがこれまで修正していたものを引き続き修正するようにします。

- インシデント（またはアラート）向けの有効な自動修復ルールがあったプロジェクト、またはいずれかの Kubernetes クラスターやホストで修正がオンだったプロジェクトでは、そのスイッチはオンになります。それ以外ではオフです。
- ルールを設定している場合、修正されるのはいずれかのルールに一致するインシデントだけになりました。これまで OneUptime AI は、ルールの内容にかかわらず、リンクされたクラスターとホストのすべてのインシデントを修正していたため、有効なルールがあり、クラスターやホストで修正がオンのプロジェクトには、すべてに一致し OneUptime AI に修正させるルール **Fix every incident with OneUptime AI** （または **Fix every alert with OneUptime AI**）が 1 つ追加されます。ほかのルールに一致するものだけを修正するには、それを削除してください。
- 自動修復ルールは 3 つの質問をするようになりました。どのインシデントか（条件）、 **修正方法** （ **OneUptime AI** または **Runbook**）、 **承認** （ **修正前に確認する** または **確認せずに修正する**）です。AI の設定のない既存のルールは **Runbook** のルールで、これまでどおり Runbook を実行します。AI にコマンドを作成させたり Runbook を選ばせたりしていたルールは、引き続きそうします。それ以外の設定（コマンドの許可リスト、コマンドの Runner、検証期間、自動解決）は保持され、API か Terraform で設定します。ダッシュボードには表示されなくなりました。
- ルールは専用のページから、AI の設定ページの **その他の設定** に移り、新しい **調査ルール** の隣に置かれました。調査ルールは、どのインシデント（またはアラート）を調査するかを絞り込みます。調査ルールがなければ、すべてが調査されます。`…/ai/auto-remediation-rules` と `…/settings/auto-remediation-rules` は、AI の設定ページを開きます。

API クライアントと Terraform の構成は、プロジェクトの `enableAutomaticIncidentRemediation` と `enableAutomaticAlertRemediation`（Terraform では `enable_automatic_incident_remediation` と `enable_automatic_alert_remediation`）で修正をオンにでき、ルールの `remediationAction`（`OneUptimeAI` または `Runbooks`）で修正の方法を指定できます。指定せずに作成した、Runbook があり AI の設定のないルールは、以前と同じように動作する **Runbook** のルールです。

### プルリクエストのスイッチは自動修復ルールに移りました

**Open a fix pull request when an investigation finds a code change** と **Open a pull request that adds missing telemetry** は、**インシデント → AI → 設定** と **アラート → AI → 設定** のスイッチではなくなりました。代わりに各自動修復ルールが、**その他の項目** の **修正のプルリクエスト** と **テレメトリのプルリクエスト** として持ち、どちらも新しいルールではオンです。プルリクエストが自動的に作成されるのは、引き続き **新しいインシデントを自動的に修正する** (または **新しいアラートを自動的に修正する**) がオンの間だけです:

- ルールがなければ、両方のプルリクエストが、接続済みのどのリポジトリにも作成されます。
- ルールがある場合、プルリクエストはルールに一致したインシデント(またはアラート)についてだけ、一致したルールでそれがオンのときに、一致したルールが **コードリポジトリ** で指定したリポジトリにだけ作成されます。何も指定していないルールは、接続済みのすべてのリポジトリを許可します。調査ルールも同じように、OneUptime AI が読み取れるリポジトリを指定します。

各プロジェクトは選択を引き継ぎます:

- 修正がオフのプロジェクト、または両方のスイッチがオンのプロジェクトは、ルールをそのまま保ち、ルールのスイッチはオンで始まります。
- 修正がオンでスイッチがオフだったプロジェクトでは、その種類の各ルールでそのスイッチがオフになります。その種類の有効なルールがなければ、ルール **All incidents** (または **All alerts**) が一つ追加されます。すべてに一致し、ルールがないときの OneUptime AI と同じように確認なしで修正し、二つのスイッチをプロジェクトの設定どおりに保ちます。それらのプルリクエストを作成するには、このルールでスイッチをオンにするか、ルールを削除してください。
- 調査の **この分析から修正 PR を作成** は変わりません。

ルールの **Runner** には、自分の Runner と **グローバル Runner** が表示されます。**AI agent on the cluster or host** はなくなりました。影響を受けたクラスターやホストでのコマンドは、ルールの選択にかかわらず常にその AI エージェントを通じて実行されます。何も選んでいなかったルールは **グローバル Runner** と表示され、これまでどおり修正します。グローバル Runner で OneUptime AI が Bash コマンドを実行することはありません。

API クライアントと Terraform の構成からは、プロジェクトのフィールド `enableAutomaticIncidentCodeFixes`、`enableIncidentInstrumentationFixTasks`、`enableAutomaticAlertCodeFixes`、`enableAlertInstrumentationFixTasks`(Terraform では `enable_automatic_incident_code_fixes` など)がなくなります。構成から削除してください。自動修復ルールの `openCodeFixPullRequests` と `openTelemetryPullRequests`(`open_code_fix_pull_requests` と `open_telemetry_pull_requests`)は、設定しなければ `true` で、どちらの種類のルールも `codeRepositories`(`code_repositories`)でリポジトリを指定します。空なら接続済みのすべてのリポジトリです。

### 調査ルールと自動修復ルールは AI ルールになりました

**インシデント → AI → 設定** と **アラート → AI → 設定** には、**その他の設定** の下に二つのルールの表がありました。OneUptime AI が調査するインシデント(またはアラート)を絞り込む調査ルールと、修正するものとその方法を絞り込む自動修復ルールです。調査なしに修正はないため、今は一つの表 **AI ルール** になりました。ルールの条件は一度だけ書き、ルールは一致したものを OneUptime AI がいつ調査するか、そしてそれを修正するかどうかとその方法を決めます。[調査・修正されるインシデント](/docs/ai/ai-sre#調査修正されるインシデント) を参照してください。

アップグレード後も、各プロジェクトの AI はインシデントでもアラートでもこれまでどおりに動作します。

- 同じインシデントに一致し(同じ条件で、両方が有効または両方が無効)、同じ MCP サーバー、コードリポジトリ、LLM プロバイダーを許可する調査ルールと自動修復ルールは、一つのルールになります。自動修復ルールが、調査ルールの待機の後で調査もするようになります。名前、修正、Runbook、Runner、プルリクエストのスイッチはそのまま残ります。
- それ以外の調査ルールは、名前、条件、待機、MCP サーバー、コードリポジトリ、LLM プロバイダーを保ったまま、調査して修正しない AI ルールになります。
- それ以外の自動修復ルールは、これまでどおり修正します。有効な調査ルールが調査対象を決めていた場合は調査しません(**調査と修正** 列には **調査しない** と表示されます)。そのため、調査されるものは変わりません。そうでなかった場合は、LLM プロバイダーを選んでいない限り調査もします。そして有効なルールが調査するようになった場合、プロジェクトには **Investigate every incident**(または **Investigate every alert**)も追加されます。これはすべてを調査して何も修正しないルールで、すべてのインシデントが引き続き調査されるようにします。ただし、調査するルールがすでにすべてに一致している場合は追加されません。
- 有効な調査ルールが調査対象を決め、有効な自動修復ルールが修正対象を決めていなかった場合、修正がオンの間はすべてのインシデントが修正されていました。修正がオンのプロジェクトには **Fix every incident**(または **Fix every alert**)が追加されます。これはルールがないときの OneUptime AI と同じようにすべてを修正し、調査はしません。修正がオフのプロジェクトには、修正するルールは追加されません。後でそのプロジェクトで修正をオンにする場合は、先に修正するルールを追加してください。ルールがあると、OneUptime AI は修正するルールに一致するものだけを修正します。

API クライアントと Terraform の構成: AI ルールは `/api/auto-remediation-rule` にある `AutoRemediationRule` で、自動修復ルールが持っていたルート、権限、ID をそのまま使います。`investigates` と `fixes` がルールの動作を表し(設定しなければ `false` と `true` なので、以前に書かれたクライアントは引き続き修正だけをするルールを作成します)、`onlyIfOpenAfterMinutes` が待機時間です。Terraform では `oneuptime_ai_rule` です。`oneuptime_auto_remediation_rule` も引き続き使えますが非推奨で、`moved` ブロックを使えばルールを置き換えずに移行できます。調査ルールのルート `/api/ai-investigation-rule` は、代わりに使うものを示して `410 Gone` を返し、`oneuptime_investigation_rule` はなくなりました。そのようなルールは、`investigates` を `true`、`fixes` を `false` にした `oneuptime_ai_rule` として書いてください。

ルールの権限は自動修復ルールの権限で、名前が **Create AI Rule**、**Edit AI Rule**、**Delete AI Rule**、**Read AI Rule** に変わりました。これらを持つカスタムロールは、これまでプロジェクト所有者またはプロジェクト管理者が必要だった、調査だけをするルールも管理できるようになります。

### エディションとライセンスを確認する

- **管理者ダッシュボードのヘッダーにあるエディションラベル** は、実行中のエディションを示し、Enterprise Edition ではライセンスの状態も示します。
- **Compose:** `docker compose images` は実行中のタグを一覧表示します。Enterprise Edition では、OneUptime のすべてのイメージに `enterprise-` という接頭辞が付きます。
- **Helm:** `kubectl get pods -n <namespace> -o jsonpath='{..image}'` は Pod が実行しているイメージを表示します。同じ接頭辞のルールが当てはまります。
- SCIM のエンドポイントで 2 つの場合を区別できます。`404` はこのイメージに `ee/` が含まれていないこと（Community Edition）を意味し、`402` または `403` は、注意が必要なライセンスで Enterprise Edition が動作していることを意味します。

### 13 へのロールバック

- 両エディションと両リリースは同じデータを読み取り、スキーマの変更は 13 が無視する NULL を許容する列 1 つだけなので、イメージをロールバックしてもデータベースの作業は必要ありません。
- **Docker Compose:** 実行していた 13 のリリースをチェックアウトし（`git checkout 13.0.8`）、`APP_TAG` をそのリリースに設定して（`13.0.8` または `enterprise-13.0.8`）、`npm run pull` と `npm start` を実行します。`npm run rollback` が戻れるのは 14.0.94 までです。13 では `IS_ENTERPRISE_EDITION=true` がエンタープライズ機能をオンにするため、使っていた場合は元に戻してください。
- **Helm:** `helm rollback my-oneuptime`、または `image.tag` を `13.0.8` に固定します。
- 14 を実行してもエンタープライズの設定には手が触れられないため、ロールバックすると元のままの設定が見つかります。

> [!TIP]
> Enterprise Edition では、試用期間の終わりではなく、アップグレードした日にライセンスを有効化してください。SCIM プロビジョニングと監査ログの記録を動作させ続けるのは有効化であり、試用期間は最初のインストール日ではなく、このアップグレードから数えられます。

## OneUptime 12 → 13 へのアップグレード

OneUptime 13 は、組み込みのキャッシュとキューのエンジンを Redis から [Valkey](https://valkey.io) に置き換えます。Redis 7.4 は BSD ライセンスをやめ、元の Redis の貢献者のほとんどは Valkey に移りました。Valkey は Redis 7.2 のフォークで、同じプロトコルを話します。ソケットより上は何も変わっていません。また、必要であれば、引き続き本物の Redis や、Redis 互換のマネージドサービスを OneUptime に使わせることもできます。

設定するものはすべて Valkey にちなんだ名前になりました。設定は `VALKEY_*`、Helm の値は `valkey:` / `externalValkey:`、Kubernetes のオブジェクトは `<release>-valkey*` です。 **古い名前もすべて引き続き使えます**。そのため、手を加えていない `config.env` や `values.yaml` はそのままアップグレードされ、動作し続けます。編集が必須の設定はなく、マイグレーションするデータもありません。キャッシュは信頼できる情報源ではなく、Postgres と ClickHouse には手が触れられません。

必要な作業は、デプロイの方法によって異なります。

- **Docker Compose:** いつもどおりにアップグレードします。重要なフラグが 1 つあります。[Docker Compose でのアップグレード](#docker-compose-でのアップグレード) を参照してください。
- **Helm:** 値の変更は不要ですが、キャッシュの Pod は作り直され、空の状態で戻ります。[Helm でのアップグレード](#helm-でのアップグレード) を参照してください。
- **自分で運用しているキャッシュを OneUptime に使わせている場合**（マネージド Redis、ElastiCache、Memorystore、独自の Valkey）: [独自のキャッシュを運用している場合](#独自のキャッシュを運用している場合) を読んでください。これは、気づかないうちにサーバーに届かなくなる可能性がある唯一の構成です。
- **Kubernetes のオブジェクト名を前提にしたダッシュボード、アラート、ネットワークポリシー、スクリプトがある場合:** それらの名前が変わります。[Helm でのアップグレード](#helm-でのアップグレード) を参照してください。

### 変わったことと変わらないこと

| | 12 まで | 13 から |
| --- | --- | --- |
| エンジン | `redis:7.0.12` | `valkey/valkey:9.1-alpine` |
| 設定 | `REDIS_*` | `VALKEY_*`。`REDIS_*` も引き続き読み取られる |
| Compose のサービス | `redis` | `valkey`。ホスト名 `redis` にも引き続き応答する |
| Helm の値 | `redis:`、`externalRedis:` | `valkey:`、`externalValkey:`。古いキーも引き続き適用される |
| Kubernetes のオブジェクト | `<release>-redis`、`<release>-redis-master` | `<release>-valkey`、`<release>-valkey-master` |
| 生成される Secret | `<release>-redis` の `redis-password` | `<release>-valkey` の `valkey-password` |
| 外部キャッシュの Secret | `<release>-external-redis` | `<release>-external-valkey` |

名前が変わった 10 個の設定は、`VALKEY_HOST`、`VALKEY_PORT`、`VALKEY_DB`、`VALKEY_USERNAME`、`VALKEY_PASSWORD`、`VALKEY_IP_FAMILY`、`VALKEY_TLS_CA`、`VALKEY_TLS_CERT`、`VALKEY_TLS_KEY`、`VALKEY_TLS_SENTINEL_MODE` です。両方の名前で設定がある場合、アプリは `VALKEY_*` のほうを優先します。Helm チャートはこの衝突を逆に解決します。古い `redis:` キーが新しい既定値より優先されるため、手を加えていない値ファイルはこれまでとまったく同じように動作します。

**キャッシュは 1 回再起動します**。コンテナーが置き換わるため、どちらのデプロイ方法でも同じです。キャッシュは空の状態で戻り、古いキャッシュが保持していたものは何も引き継がれません。キャッシュされた値は消え、待機中、遅延中、バックオフ中だった BullMQ のジョブは失われます。繰り返しジョブと cron ジョブは、再接続時に自動的に再登録されます。転送中のテレメトリやワークフローの再試行が重要な場合は、落ち着いたタイミングでアップグレードしてください。

### Docker Compose でのアップグレード

通常の更新だけで十分です。

```bash
git checkout release # Please make sure you're on release branch.
git pull
npm run update
```

- **Compose を手動で実行する場合は `--remove-orphans` を使ってください。** `npm run update` と `npm run start` はすでにこれを渡しており、古い `redis` コンテナーを削除するのはこのフラグです。そのコンテナーを動かしたままにすると、ホスト名 `redis` に 2 つのコンテナーが応答し、接続がランダムに古いほうに届きます。
- **`config.env` は書き換えられません。** `npm run update` は通常、`config.example.env` にあってファイルにない設定を追加しますが、これら 10 個は名前の変更として認識し、値（`REDIS_PASSWORD` を含む）をそのままの場所に残します。保持した設定は表示されます。
- 自分のキーを `VALKEY_*` に名前変更するのは任意で、後で安全に行えます。1 つの設定には 1 つの名前だけを設定してください。
- **`docker-compose.override.yml` でキャッシュの変数を設定している場合は、`VALKEY_*` に名前変更してください。** ベースのファイルは `REDIS_HOST` から `VALKEY_HOST` を設定するようになり、アプリは `VALKEY_HOST` を先に読み取るため、`REDIS_HOST` だけを設定する上書きは優先されなくなりました。

### Helm でのアップグレード

```bash
helm repo update
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

- **値の変更は不要です。** `redis:` と `externalRedis:` は引き続き使えます。そこに設定したものは、新しい既定値 `valkey:` / `externalValkey:` の上に重ねられます。`helm upgrade` は、見つかった古いキーを一覧にした `DEPRECATED VALUES` の通知を表示します。都合のよいときに名前を変更してください。
- **何も入れ替わりません。** チャートは既存の Secret `<release>-redis` からパスワードを読み取り、新しいパスワードを作らずに `<release>-valkey` に引き継ぎます。
- **古い Secret は 2 つとも保持されます。** `<release>-redis` と、独自のキャッシュを使う場合の `<release>-external-redis` には `helm.sh/resource-policy: keep` のアノテーションが付いているため、もう使われないコピーを保持したまま残ります。アップグレードが落ち着いたら削除してください。ただし、先に [ロールバック](#12-へのロールバック) を読んでください。
- **オブジェクト名が変わります。** `<release>-redis` や `<release>-redis-master` を前提にしたもの（Grafana ダッシュボード、アラートルール、NetworkPolicy、ServiceMonitor、バックアップジョブ）を更新してください。
- Service は古い名前 `<release>-redis-master` でも公開されるため、まだ入れ替わっていない Pod は、ロールアウトの間ずっと名前解決できないままになるのではなく、自動的に再接続します。すべてのワークロードが入れ替わったら、`valkey.legacyServiceAlias: false` を設定して削除してください。
- **`persistence.enabled: true` を設定していた場合**、新しい StatefulSet は新しいボリューム `data-<release>-valkey-0` を要求します。古い `data-<release>-redis-0` には何も保存されていなかったため、料金がかからないように削除してください。

### 独自のキャッシュを運用している場合

OneUptime が運用していないキャッシュを使わせることは引き続き完全にサポートされており、接続先のサーバーは Valkey、Redis、Redis 互換のマネージドサービスのいずれでもかまいません。変わるのは、それを設定するブロックの名前です。

- 値ファイルで `externalRedis:` を `externalValkey:` に名前変更します。任意です（古いキーも引き続き適用されます）が、現在チャートが文書化しているのはこちらです。
- チャートは新しい名前 `<release>-external-valkey` で Secret を作り直します。古い `<release>-external-redis` は保持されますが更新されなくなるため、独自のマニフェストが名前でそれを参照している場合は、参照先を変更してください。
- **`extraEnv` による上書きはキャッシュに届かなくなり、しかも気づかないうちに失敗します。** `externalValkey:` ブロックの代わりに `extraEnv: [{name: REDIS_HOST, ...}]` でマネージドキャッシュを指定している場合、エントリは引き続き `REDIS_HOST` の値になりますが、アプリは `VALKEY_HOST` を先に読み取るようになり、チャートはそれを自身のクラスター内キャッシュに設定します。上書きは Pod の仕様に存在しても無視されます。それらのエントリを `VALKEY_*` に名前変更するか、サポートされた方法である `externalValkey:` に設定を移してください。`helm upgrade` はチャート全体の `extraEnv` のエントリについて警告しますが、サービスごとの `<service>.extraEnv` の一覧は確認できないため、それらは自分で確認してください。Compose で同じことにあたるのは、`REDIS_HOST` だけを設定する上書きファイルです。

### アップグレードを確認する

- **管理者ダッシュボード → OneUptime のヘルス → Valkey** に、メモリの数値とともに「Connected」と表示されるはずです。これは、ヘルス警告のメールが使うのと同じ到達性のチェックです。
- **Compose:** `docker compose ps` に `valkey` サービスが表示され、`redis` コンテナーは表示されません。
- **Helm:** `kubectl get pods,svc -n <namespace>` に、Running の `<release>-valkey-0` と Service `<release>-valkey-master` が表示されます。アップグレードが表示した非推奨の通知をもう一度見るには、`helm get notes my-oneuptime` を実行してください。
- より詳しく調べるには、`HelmChart/Public/diagnose.sh` がキャッシュのメモリ、エビクション、接続性を報告します。古いオブジェクト名と新しいオブジェクト名の両方を理解します。

### 12 へのロールバック

- **Helm:** `helm rollback` は動作します。12 のチャートは、自分が作成した Secret `<release>-redis` がまだ残っているのを見つけ、そのパスワードを再利用するためです。古い Secret が保持されるのはこのためです。13 にとどまると確信できるまで削除しないでください。
- **Docker Compose:** 確信できるまでは、`config.env` で `REDIS_*` の名前を使い続けてください。OneUptime 12 は `REDIS_*` しか読み取らないため、キーの名前を変えた `config.env` でロールバックすると、キャッシュにパスワードが設定されないまま、Compose のネットワーク上で完全に開いた状態で起動し、アプリは認証できなくなります。両方の名前を同じ値で保持する方法でも動作します。
- ロールバックではキャッシュがもう一度再起動し、同じようにコールドスタートのコストがかかります。

### 意図的に Redis のまま残した名前

これらは見落としではなく、どれも対応は不要です。

- **API の形は変わりません。** インスタンスのヘルスのペイロードにある `components.redis` と `summary.redis`、ルート `/api/admin/health/redis`、管理者の Query Console にあるエンジンの値 `redis` は、表示用のテキストではなくプロトコルのキーです。これらを前提に作ったスクリプトは引き続き動作します。
- **Redis プロトコルの用語:** `redis-cli`、`INFO` の `redis_version` フィールド、ヘルス通知が比較に使うメモリのベースラインの保存キー。このキーの名前を変えると、すべてのインスタンスの履歴が失われます。
- **既定のホスト名は 18.7 まで `redis` のままでした**。`VALKEY_HOST` も `REDIS_HOST` も設定しない、手書きのマニフェストや素の `docker run` の構成のためです。19.0.0 以降は既定のホスト名がありません。[19 で必要な作業](#19-で必要な作業) を参照してください。
- 内部のクラス名と Postgres の列名。読者の目に触れることはなく、名前を変えるとマイグレーションが必要になります。

## OneUptime 11 → 12 へのアップグレード

OneUptime 12 は 2 つのコンポーネントを 1 つに統合します。 **Runbook Agent** （Runbook の手順を実行するために自分のホストにインストールしていたコンテナー）と **AI Agent** （AI コード修正を行っていたサービス）は、1 つのコンポーネント **OneUptime Runner** になり、Docker イメージ `oneuptime/runner` として提供されます。古いイメージ `oneuptime/runbook-agent` と `oneuptime/ai-agent` はビルドも公開もされなくなりました。既存のタグは引き続き取得できますが、今後更新されることはありません。

Runner は、ダッシュボードで Runner ごとに切り替える複数の **機能** を持てる、インストール済みの 1 つのコンテナーです。 **Runbook を実行** （既定でオン）、 **Runs AI Code Fixes** （既定でオフ）、 **AI 修復コマンドを実行** （既定でオフ）です。機能の変更は Runner の次のハートビートで反映され、再起動は不要です。コンポーネントの日常的な動作については [Runner](/docs/runbooks/agents) を参照してください。

必要な作業は、デプロイの方法によって異なります。

- **全員:** [自動的に行われること](#自動的に行われること) と [移動したダッシュボードのページ](#移動したダッシュボードのページ) を読んでください。
- **ホストに Runbook Agent をインストールした場合:** 新しいイメージで再デプロイしてください。[Runbook Agent を再デプロイする](#runbook-agent-を再デプロイする) を参照してください。
- **Docker Compose:** 環境変数の名前変更に加えて、 **セキュリティに関わる手順が 1 つ** あります。[Docker Compose でのデプロイ](#docker-compose-でのデプロイ) を参照してください。
- **Helm:** 値ファイルでの名前変更で、行わないと検証に失敗します。[Helm でのデプロイ](#helm-でのデプロイ) を参照してください。
- **エージェントの権限を直接付与していた API キー:** 付与し直してください。[権限: チームは移行され、API キーは移行されない](#権限-チームは移行されapi-キーは移行されない) を参照してください。

### 自動的に行われること

データベースでの手作業は不要です。v12 は初回起動時に、次のことを行うマイグレーションを実行します。

- Postgres のテーブルと列の名前を変更します（`RunbookAgent` → `Runner`、`RunbookAgentJob` → `RunnerJob`、対応するオーナー、ラベル、結合のテーブルも同様）。Runner の ID、キー、ジョブの履歴には手が触れられません。これは名前の変更で、再登録ではありません。
- **チーム** への権限の付与を、古い権限名 `…RunbookAgent…` から新しい名前 `…Runner…` にすべて移行するため、チームのロールは割り当て直さなくても動作し続けます（API キーへの直接の付与は例外です。下を参照してください）。

API も互換性を保ちます。

- `/api/runbook-agent`、`/api/runbook-agent-job`、`/api/runbook-agent-owner-team`、`/api/runbook-agent-owner-user` へのリクエストは、サーバー側で対応する `/runner…` に書き換えられるため、既存のスクリプトは引き続き動作します。
- エージェント向けの取り込みパス `/runbook-agent-ingest` は、新しい `/runner-ingest` と並んで引き続き提供されるため、 **まだ再デプロイしていない Runbook Agent のコンテナーは、v12 のサーバーに対してハートビートを送り、Bash と JavaScript の手順を実行し続けます**。それぞれ、再デプロイすべきエージェントを示す非推奨の警告をサーバーに記録します。

### Runbook Agent を再デプロイする

既存のエージェントは Bash と JavaScript の手順をこれまでどおり実行し続けるため、これはアップグレードを妨げませんが、早めに行ってください。

- **SSH と Kubernetes の手順（v12 で追加）は、古いエージェントでは失敗します。** サーバーは古いエージェントがそれらを取得するのを防がないため、まだ `runbook-agent` イメージのエージェントは SSH や Kubernetes のジョブを取得し、`Unsupported step type` で失敗させます。通常は、Runbook が実行されるインシデントの最中にです。そのエージェントを対象とする SSH や Kubernetes の手順を作成する **前に**、エージェントを再デプロイしてください。
- 古いイメージには、今後どのような更新も提供されません。

再デプロイとは、新しいイメージと新しい変数名でインストールコマンドを実行し直すことです。エージェントの ID とキーは **変わりません** （データベースの同じ行です）。名前を入れ替え、値はそのまま使ってください。

```bash
docker rm -f oneuptime-runbook-agent

docker run --name oneuptime-runner --restart unless-stopped \
  -e ONEUPTIME_RUNNER_ID=<agent-id> \
  -e ONEUPTIME_RUNNER_KEY=<agent-key> \
  -e ONEUPTIME_URL=https://oneuptime.yourdomain.com \
  -d oneuptime/runner:{{RUNNER_IMAGE_TAG}}
```

（または、 **Runbook → Runner** で Runner を開き、 **セットアップ手順を表示** で入力済みのコマンドを取得します。）

環境変数でエージェントを調整していた場合は、名前を変更してください。古い名前は新しいイメージで **何も言わずに無視されます**。

| 旧（Runbook Agent） | 新（Runner） |
| --- | --- |
| `RUNBOOK_AGENT_ID` | `ONEUPTIME_RUNNER_ID` |
| `RUNBOOK_AGENT_KEY` | `ONEUPTIME_RUNNER_KEY` |
| `RUNBOOK_AGENT_POLL_INTERVAL_MS` | `ONEUPTIME_RUNNER_POLL_INTERVAL_MS` |
| `RUNBOOK_AGENT_HEARTBEAT_INTERVAL_MS` | `ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS` |
| `RUNBOOK_AGENT_JOB_HEARTBEAT_INTERVAL_MS` | `ONEUPTIME_RUNNER_JOB_HEARTBEAT_INTERVAL_MS` |
| `RUNBOOK_AGENT_CONCURRENCY` | `ONEUPTIME_RUNNER_CONCURRENCY` |

### スタンドアロンの AI Agent を実行していた場合

**設定 → AI → AI エージェント** ページはなくなり、`oneuptime/ai-agent` イメージはビルドされなくなりました。AI Agent のコンテナーを自分でインストールしていた場合は、Runner に置き換えてください。

:::steps
1. **Runbook → Runner** で Runner を作成し、 **セットアップ手順を表示** のコマンドでインストールします。
2. その Runner で **Runs AI Code Fixes** をオンにします。変更は次のハートビートで反映されます。
:::

古い AI Agent の認証情報でも、従来のフォールバック（コード修正のみで、本物の Runner を作成するよう求める警告がログに記録されます）によって新しい `oneuptime/runner` イメージは起動します。これは移行中のつなぎとして扱い、最終的な形とはしないでください。

### Docker Compose でのデプロイ

Compose のサービス `ai-agent` は `runner` になりました。通常の `npm run update` の流れでアップグレードすると、新しい変数が `config.env` に自動で追加され、スタックが起動しますが、下のキーに関する警告を読んでください。`config.env` や上書きを手動で管理している場合の名前の変更:

| 旧 | 新 |
| --- | --- |
| `AI_AGENT_KEY` | `ONEUPTIME_RUNNER_KEY` |
| `AI_AGENT_ONEUPTIME_URL` | `ONEUPTIME_RUNNER_ONEUPTIME_URL` |
| `AI_AGENT_PORT` | `ONEUPTIME_RUNNER_PORT` |
| `DISABLE_TELEMETRY_FOR_AI_AGENT` | `DISABLE_TELEMETRY_FOR_RUNNER` |

古い `AI_AGENT_*` の行は `config.env` に残してかまいません。もう何も読み取りません。

**重要: `ONEUPTIME_RUNNER_KEY` をランダムな値に設定してください。** テンプレートのマージは、これを文字どおりのプレースホルダー `please-change-this-to-random-value` で追加します。古い `AI_AGENT_KEY` の値は引き継が **れません**。このキーはインスタンス全体の Runner を登録し、AI コード修正のプロトコル（リポジトリのアクセストークンの発行を含む）を認証するため、公開されているプレースホルダーのままにしておくとセキュリティホールになります。v12 を起動する前に、長いランダムな値に設定してください（古い `AI_AGENT_KEY` の値を再利用してもかまいません）。

**孤立した `ai-agent` コンテナーを削除してください。** `npm start` は `--remove-orphans` 付きで Compose を実行し、それを片付けます。`docker compose up -d` を手動で実行する場合は、`--remove-orphans` を追加してください（または `docker rm -f` で古いコンテナーを削除します）。そうしないと、古い AI Agent が動作し続け、新しい Runner と並んでコード修正の作業を取得し続けます。

### Helm でのデプロイ

- 値の上書きにある `aiAgent:` ブロックを `runner:` に名前変更します。すべてのサブキー（`enabled`、`replicaCount`、`resources`、`keda` など）は変わりません。これは互換性のない変更です。チャートのスキーマは未知のキーを拒否するため、`aiAgent:` ブロックが残っている間、`helm upgrade` は **検証に失敗します**。
- ワークロードの名前は `<release>-ai-agent` から `<release>-runner` に変わります。古い名前を前提にしたもの（ダッシュボード、アラート、ネットワークポリシー）を更新してください。
- リリースの Secret のキーは `ai-agent-key` から `runner-key` に変わります。アップグレード時に新しいキーが生成され、クラスター内の Runner は自動的に再登録されるため、外部のものが古い Secret の値を参照していない限り、何もする必要はありません。
- 意図的に変更していないもの: KEDA のスケーリングのメトリクスは引き続き `oneuptime_ai_agent_queue_size` という名前です。カスタムのスケーラーで名前を変えないでください。

### 権限: チームは移行され、API キーは移行されない

12 個の権限の名前が変わりました（`CreateRunbookAgent` → `CreateRunner`、`EditRunbookAgent` → `EditRunner`、`DeleteRunbookAgent` → `DeleteRunner`、`ReadRunbookAgent` → `ReadRunner`、さらに `…RunbookAgentOwnerTeam` → `…RunnerOwnerTeam` と `…RunbookAgentOwnerUser` → `…RunnerOwnerUser` にも同じ 4 つの動詞）。 **チーム** を通じた付与は自動的に移行されます。 **API キーに直接** 付けた付与は移行されません。これら 12 個の権限のいずれかを持っていたキーは、アップグレード後にそのアクセスを失います。ダッシュボードで、それらのキーに新しい `…Runner…` の権限を付与し直してください。権限のファミリー `RunbookSecret`、`RunbookCredential`、`RunbookExecution` は名前が変わっていません。

また、v12 はセキュリティの穴をふさぎます。Runbook の実行を開始するには、`ProjectOwner`、`ProjectAdmin`、`ProjectMember`、`CreateRunbookExecution`、`RunbookAdmin`、`RunbookMember` のいずれかを持つ認証済みの呼び出し元が必要になりました。実行を進めたりキャンセルしたりするには、`EditRunbookExecution` も受け付けます。認証なしのトリガーは動作しなくなり、読み取り専用のロール（たとえば `RunbookViewer`）は実行を開始できなくなりました。Runbook をトリガーする API の自動化には `CreateRunbookExecution` が必要です。

### 移動したダッシュボードのページ

古い URL からのリダイレクトはありません。ブックマークと社内 Wiki のリンクを更新してください。

| ページ | 旧の場所 | 新の場所 |
| --- | --- | --- |
| Runner（旧「Agents」） | Runbook → 設定 → Agents（`…/runbooks/settings/agents`） | 設定 → Runner（`…/settings/runners`） |
| Runner の認証情報 | Runbook → 設定 → 認証情報（`…/runbooks/settings/credentials`） | 設定 → Runner の認証情報（`…/settings/runner-credentials`） |
| AI エージェント | 設定 → AI → AI エージェント（`…/settings/ai-agents`） | 削除。 **Runs AI Code Fixes** の機能を持つ Runner が代わりになる |

Runbook のシークレットは、Runbook → 設定 → シークレットのまま変わりません。

12 と 13 では、ページはこの場所にありました。14 では 2 つの Runner のページが再び移動し、 **Runbook → Runner** （`…/runbooks/runners`）と **Runbook → Runner → 認証情報** （`…/runbooks/runner-credentials`）になりました。表にある 12 と 13 の URL はそこにリダイレクトされます。[14 のその他の変更](#14-のその他の変更) を参照してください。

### 12 の新機能。誤ってオンになることはありません

v12 は AI が作成する修復コマンドを追加します。AI がコマンドのプランを提案し、それを Runner に渡して実行させることができます。これに関するものはすべて既定でオフで、2 回オプトインするまでオフのままです。プロジェクトレベルの **AI command execution** 設定と、Runner ごとの **AI 修復コマンドを実行** の機能の両方をオンにする必要があり、そのために設定した Runbook とルールだけが対象になります。アップグレードでここが変わることはありません。

> [!TIP]
> すべてのメジャーアップグレードと同じく、アップグレードの前に Postgres をバックアップし（v11 へのロールバックはそのバックアップの復元を意味します）、まずステージングで試し、段階的にアップグレードしてください。11 → 12 の順に進め、古いメジャーバージョンから飛ばさないでください。

## OneUptime 10 → 11 へのアップグレード

OneUptime 11 には、アップグレードの前に注意が必要な変更が 2 つあります。

1. **SCIM プロビジョニングとチームのコンプライアンス設定が Enterprise Edition に移りました**。セルフホスト版の Community ビルドでこれらを使っている場合は、まずこれを読んでください。
2. **ClickHouse のテレメトリストレージが再構築されました**。過去のテレメトリを引き継ぎたい場合に関係します。

このページでは、その両方について、何が変わるか、誰が対応する必要があるか、そして（テレメトリの再構築については）履歴の移行に必要なすべてのクエリを説明します。

### SCIM とチームのコンプライアンス設定には Enterprise Edition が必要になりました

v11 では、次のアクセス管理機能が **OneUptime Enterprise Edition** に移り、無料のオープンソース（Community）ビルドには含まれなくなりました。

- **SCIM によるユーザーのプロビジョニング**: プロジェクトとステータスページ
- **チームのコンプライアンス設定**

プロジェクトへのサインインとステータスページへのサインインの両方について、SAML SSO、OpenID Connect（OIDC）、グローバル（インスタンス全体の）SSO は Community Edition に含まれます。[Community Edition と Enterprise Edition のイメージ](#community-edition-と-enterprise-edition-のイメージ) を参照してください。

**アップグレード後に表示されるもの:** Community Edition のビルドで SCIM やチームのコンプライアンス設定を構成していた場合、設定ページには構成フォームの代わりにアップグレードの案内が表示され、構成を変更できなくなります。既存の構成は **データベースに保持され**、何も削除されず、インスタンスが Enterprise Edition を実行するとすぐに再び動作します。

**利用条件:**

- **セルフホスト:** **Enterprise Edition** のビルドが必要です。
- **OneUptime Cloud:** **Scale** プラン（またはそれ以上）が必要です。

**SCIM に依存していてセルフホストしている場合は**、[support@oneuptime.com](mailto:support@oneuptime.com) に Enterprise Edition のライセンスについてメールし、v10 から v11 にアップグレードしたことをお伝えください。再び使えるようにお手伝いします。チームがアップグレードの途中で、これがプロビジョニングを妨げている場合は、本番環境をアップグレードする前にご連絡ください。一緒に計画します。

### v11 で変わること（テレメトリストレージ）

テレメトリ（ログ、トレース、メトリクス、例外、プロファイル、モニターログ、監査ログ）は、時間ベースのパーティショニング、列ごとの圧縮コーデック、新しいエンティティモデルの列を持つ、新しい ClickHouse テーブルに移ります。

| 旧テーブル | 新テーブル |
| --- | --- |
| `LogItemV2` | `LogItemV3` |
| `MetricItemV2` | `MetricItemV3` |
| `SpanItemV2` | `SpanItemV3` |
| `ExceptionItemV2` | `ExceptionItemV3` |
| `ProfileItemV2` | `ProfileItemV3` |
| `ProfileSampleItemV2` | `ProfileSampleItemV3` |
| `MonitorLogV2` | `MonitorLogV3` |
| `AuditLogV1` | `AuditLogV2` |

すべてのテレメトリテーブルで 2 つの列の名前が変わります。`serviceId` → `primaryEntityId` と `serviceType` → `primaryEntityType` です。これは互換性のない名前変更です。 **`serviceId`/`serviceType` のフィルターで OneUptime の分析 API を直接クエリしている場合は、新しい名前に更新してください。** OneUptime 内のダッシュボード、モニター、アラートは自動的に移行されます。

移行は **一方向のみ** です。新しいテーブルは空の状態で始まり、アップグレード後に取り込まれたテレメトリはすぐにそこに入り、履歴は時間の経過とともに自然に埋まっていきます。古いテーブルは、ディスク容量を取り戻すためにアップグレード中に **自動的に削除されます**。履歴を引き継ぐ選択肢を残したい場合は、アップグレードの **前に** 名前を変更してください（[アップグレードの前に古いテーブルの名前を変更する](#アップグレードの前に古いテーブルの名前を変更する)）。

> [!IMPORTANT]
> **すでに 11.0.0 または 11.0.1 ですか？** これらのリリースは古いテーブルを保持していました（TTL で空になっていき、コピーは「アップグレード後いつでも」実行できました）。それ以降の更新は **起動時にそれらを削除します**。履歴のコピーがまだ必要で、まだ行っていない場合は、更新を適用する前に古いテーブルの名前を変更してください（[アップグレードの前に古いテーブルの名前を変更する](#アップグレードの前に古いテーブルの名前を変更する)）。

### 対応が必要な人

- **新規インストール:** 対応は不要です。
- **アップグレード前のテレメトリを UI で見る必要がないアップグレード:** 対応は不要です。テレメトリのページには、アップグレードの時点以降のデータが表示されるだけです。古いテーブルはアップグレード中に削除されます。
- **アップグレード前のテレメトリを表示したいアップグレード:** アップグレードの **前に** 古いテーブルの名前を変更し（[アップグレードの前に古いテーブルの名前を変更する](#アップグレードの前に古いテーブルの名前を変更する)）、その後いつでも手動のコピーを実行してください。

いつもどおり、メジャーバージョンは段階的にアップグレードし（10 → 11、飛ばさない）、アップグレードの前に Postgres と ClickHouse をバックアップしてください。

### 任意: テレメトリの履歴を引き継ぐ

最初の手順は **アップグレードの前** に実行し、それ以降の手順はすべて **アップグレードが完全に起動した後** に実行します（新しいテーブルとそのマテリアライズドビューが存在している必要があります）。ClickHouse のホストで直接接続してください。ネイティブプロトコルには HTTP のタイムアウトがないため、数時間かかるステートメントでも問題ありません。

```bash
clickhouse-client --database oneuptime
```

始める前に知っておくとよいこと:

- コピーは OneUptime の稼働中に安全に実行できます。新しいテレメトリは新しいテーブルに独立して書き込まれ、コピーした履歴はその後ろに埋まっていきます。
- 大規模な環境では数時間（数百 GB）かかると見込んでください。
- 下のステートメントにはすべて `insert_deduplication_token` が付いており、新しいテーブルには重複排除のウィンドウがあります。そのため、 **途中で失敗したステートメントを再実行しても安全です** （すでに挿入されたブロックは、メトリクスのロールアップも含めてスキップされます）。ただし、あまり時間を置かずに再実行してください。ライブの取り込みが多いと、ウィンドウ（テーブルごとの直近 10,000 個の挿入ブロック）はいずれ古いトークンを押し出します。
- メトリクスをコピーすると、事前集計されたダッシュボードのロールアップも自動的に再構築されます（コピーした各行がロールアップのマテリアライズドビューに再び流れます）。そのため、メトリクスのコピーはほかより遅くなります。最後に実行してください。

:::details コピーの手順
:::steps
#### アップグレードの前に古いテーブルの名前を変更する

アップグレードは起動時に古いテーブルを削除するため、コピー元にしたいテーブルを先にその対象から外します。何も書き込んだり再作成したりできないように OneUptime を停止し（デプロイメントをスケールダウンします）、名前を変更します。`RENAME TABLE` は即時のメタデータ操作で、`IF EXISTS` により、インストールに存在しなかったテーブルはバッチでスキップされます（10.0.x の中ごろより古いデプロイメントには、`AuditLogV1` や一部の `…V2` テーブルがまったくないことがあります。その場合、その種類のコピーすべき履歴はありません）。

```sql
RENAME TABLE IF EXISTS LogItemV2 TO LogItemV2_backup;
RENAME TABLE IF EXISTS MetricItemV2 TO MetricItemV2_backup;
RENAME TABLE IF EXISTS SpanItemV2 TO SpanItemV2_backup;
RENAME TABLE IF EXISTS ExceptionItemV2 TO ExceptionItemV2_backup;
RENAME TABLE IF EXISTS ProfileItemV2 TO ProfileItemV2_backup;
RENAME TABLE IF EXISTS ProfileSampleItemV2 TO ProfileSampleItemV2_backup;
RENAME TABLE IF EXISTS MonitorLogV2 TO MonitorLogV2_backup;
RENAME TABLE IF EXISTS AuditLogV1 TO AuditLogV1_backup;
RENAME TABLE IF EXISTS MetricItemAggMV1mByHost TO MetricItemAggMV1mByHost_backup;
```

その後アップグレードし、OneUptime が完全に起動してから続けてください。

> [!WARNING]
> 名前を変更した後で v10 にロールバックする場合（v10 は起動時に古い名前の空のテーブルを再作成します）、v10 を再起動する前に、`_backup` テーブルの名前を元に戻してください。そうしないと、ロールバック中に取り込まれたテレメトリは再作成されたテーブルに入り、その後のアップグレードで削除されます。

#### コピー元のパーティションを一覧表示する

古いテーブルのパーティションはそれぞれ最大 16 個です。各コピー元のテーブルについて実行します。

```sql
SELECT DISTINCT _partition_id FROM LogItemV2_backup ORDER BY _partition_id;
```

#### コピーのステートメントを生成する

列の構成はインストールによって少し異なることがある（古いデプロイメントには最近追加された列がないことがある）ため、固定のステートメントをコピー＆ペーストするのではなく、稼働中のスキーマからステートメントを生成してください。`WITH` 句の `src` と `dst` を上の表のテーブルの組のいずれかに設定し（コピー元には最初の手順で付けた `_backup` という接尾辞が付いています）、実行します。

```sql
WITH 'LogItemV2_backup' AS src, 'LogItemV3' AS dst
SELECT concat(
  'INSERT INTO ', dst, ' (`', arrayStringConcat(groupArray(name), '`, `'), '`)',
  ' SELECT ', arrayStringConcat(groupArray(selectExpr), ', '),
  ' FROM ', src,
  ' WHERE _partition_id = ''{PARTITION}''',
  ' ORDER BY ', (SELECT sorting_key FROM system.tables WHERE database = currentDatabase() AND name = dst), ', _id',
  ' SETTINGS max_execution_time = 0, max_partitions_per_insert_block = 0, insert_deduplication_token = ''v3copy:', dst, ':{PARTITION}'', deduplicate_blocks_in_dependent_materialized_views = 1'
) AS copy_sql
FROM (
  SELECT name,
    multiIf(name = 'primaryEntityId', 'serviceId', name = 'primaryEntityType', 'serviceType', name) AS srcName,
    if(srcName = name, concat('`', name, '`'), concat('`', srcName, '` AS `', name, '`')) AS selectExpr,
    position
  FROM system.columns
  WHERE database = currentDatabase() AND table = dst
    AND srcName IN (SELECT name FROM system.columns WHERE database = currentDatabase() AND table = src)
  ORDER BY position
);
```

生成されたステートメントは、両方のテーブルに共通する列だけをコピーし（新しい列には既定値が入ります）、`serviceId`/`serviceType` をその場で名前変更し、再試行で同一の重複排除可能なブロックが生成されるように行を決定的に並べ、この規模のステートメントに必要な、実行時間とパーティション数の制限の解除を行います。

#### 1 回に 1 つのパーティションずつ実行する

生成されたステートメントの `{PARTITION}`（`WHERE` とトークンの 2 か所に現れます）を、一覧表示した各パーティション ID に置き換えます。ステートメントを 1 つずつ実行し、その後、テーブルの組ごとに一覧表示、生成、実行を繰り返します。

> [!NOTE]
> インストールにコピー元のテーブルが存在しなかった場合、最初の手順でスキップされているため、そのパーティションの一覧表示は `UNKNOWN_TABLE` で失敗します。その組は飛ばしてください。その種類のコピーすべき履歴はありません。

ステートメントが途中で失敗した場合は、 **同じ** ステートメントをすぐに再実行してください。すでにコミットされたブロックは重複排除されます。かなり時間が経ってから再実行する場合は、先に行数を比較してください（[コピーを検証する](#コピーを検証する)）。

#### 任意: ホストごとのメトリクスのロールアップをコピーする

コピーした生のメトリクスの行は、サービスレベルのロールアップを自動的に再構築しますが、 **ホストごと** のロールアップは再構築しません（古い行にはホストのエンティティキーがありません）。最初の手順で名前を変更した古いロールアップのテーブルが、この履歴の唯一のソースです。ホスト名から新しいキーを計算して引き継ぎます。

```sql
INSERT INTO MetricItemAggMV1mByHostV2 (projectId, name, hostEntityKey, bucketTime, valueSumState, valueCountState, valueMinState, valueMaxState, retentionDate)
SELECT
  projectId,
  name,
  substring(lower(hex(SHA256(concat(projectId, '|host|host.name=', lower(trimBoth(hostIdentifier)))))), 1, 16) AS hostEntityKey,
  bucketTime,
  valueSumState,
  valueCountState,
  valueMinState,
  valueMaxState,
  retentionDate
FROM MetricItemAggMV1mByHost_backup
ORDER BY projectId, name, hostIdentifier, bucketTime, _id
SETTINGS max_execution_time = 0, insert_deduplication_token = 'v3copy:MetricItemAggMV1mByHostV2:all';
```

`ORDER BY` は重要です。再実行で同一の挿入ブロックが生成されるようにするため、重複排除のトークンがそれを認識できます。これがないと、再試行が気づかないうちにスキップされたり、二重に数えられたりすることがあります。（エッジケース: `\`、`|`、`=` を含むホスト名は、RFC-1123 で有効なホスト名の文字ではなく、アプリケーションとは異なるキーが計算されます。そのようなホストがあるとわかっている場合以外は無視してください。）

#### コピーを検証する

テーブルの組ごとに合計を比較します（新しいテーブルにはアップグレード後の行も含まれるため、古いテーブル以上になるはずです）。

```sql
SELECT
  (SELECT count() FROM LogItemV2_backup) AS old_rows,
  (SELECT count() FROM LogItemV3) AS new_rows;
```

#### バックアップを削除する

名前を変更したテーブルは保持期間の TTL を保つため、自然に空になって小さくなりますが、コピーに満足したら、すぐにディスク容量を取り戻すために削除してください。

```sql
DROP TABLE IF EXISTS LogItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS MetricItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS SpanItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS ExceptionItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS ProfileItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS ProfileSampleItemV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS MonitorLogV2_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS AuditLogV1_backup SETTINGS max_table_size_to_drop = 0;
DROP TABLE IF EXISTS MetricItemAggMV1mByHost_backup SETTINGS max_table_size_to_drop = 0;
```

（`max_table_size_to_drop = 0` は、その 1 つのステートメントについて、サーバーの 50 GB の削除保護を解除します。）
:::
:::

> [!TIP]
> すべてのメジャーアップグレードと同じく、まずステージング環境で試し、本番環境でコピーに頼る前に、テレメトリが新しいテーブルに流れていることを確認してください。

## OneUptime 9 → 10 へのアップグレード

手動の対応が必要な変更はありません。[アップグレードの方法](#アップグレードの方法) に従ってください。

## OneUptime 8 → 9 へのアップグレード

Helm チャートは Kubernetes の Ingress リソースを作成しなくなりました。OneUptime には、すでに TLS を終端し、ステータスページのドメインを管理し、プラットフォームのトラフィックをルーティングするイングレスゲートウェイのコンテナーが含まれているため、クラスターのイングレスコントローラーは不要になりました。

- アップグレードの前に、独自の `values.yaml` ファイルから `oneuptimeIngress` の上書きをすべて削除してください。これらのキーは無視されるようになり、残したままにすると検証エラーの原因になります。
- 組み込みのイングレスゲートウェイの公開方法（たとえば `LoadBalancer`、`NodePort`、外部ロードバランサーと組み合わせた `ClusterIP`）が `nginx.service.type` に反映されていることを確認してください。
- ステータスページやプライマリホストの DNS レコードが、OneUptime のイングレスゲートウェイの前にある Service やロードバランサーを引き続き指していることを確認してください。
- アップグレードの後、組み込みのゲートウェイで TLS 証明書が引き続き更新されることと、ステータスページのドメインが正しく解決されることを確認してください。

## OneUptime 7 → 8 へのアップグレード

Kubernetes で実行している場合は、重要な互換性のない変更があります。

- [Bitnami のライセンス変更](https://github.com/bitnami/charts/issues/35164) により、Postgres、Redis、ClickHouse に Bitnami のチャートを使わなくなりました
- これらの変更には後方互換性がありません。Helm チャートの `values.yaml` の新しい構造に従う必要があります。
- アップグレードの前に、データ（Postgres、ClickHouse、永続ボリューム）をバックアップしてください。

> [!TIP]
> まずステージング環境でアップグレードを試してください。本番環境をアップグレードする前に、ワークロードが正常で、データが損なわれていないことを確認してください。

## 次のステップ

:::cards
- [Docker Compose](/docs/installation/docker-compose): 単一サーバーのインスタンスをインストール、バックアップ、更新します。
- [エンタープライズ版](/docs/self-hosted/enterprise): エディション、ライセンス、エディション間の切り替え。
- [サイジングとキャパシティプランニング](/docs/installation/sizing): インストールが大きくなる前にリソースを計画します。
- [アーキテクチャ](/docs/self-hosted/architecture): コンポーネントの組み合わせ方。
:::
