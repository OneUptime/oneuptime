# OneUptime の移行

セルフホストの OneUptime を、ユーザー、モニター、インシデント、保存している認証情報、プローブとともに、新しい Docker Compose のサーバーへ、Docker Compose から Kubernetes へ、新しい Kubernetes クラスターへ、または同梱の PostgreSQL からクラウドプロバイダーが運用する PostgreSQL へ移行します。Each path on this page was run end to end on OneUptime 18.8.0, its scripts and its Helm chart.

:::cards
- [移行の前に](#移行の前に): どの移行でも守る順序と、その理由。
- [Docker Compose から Docker Compose へ](#docker-compose-から-docker-compose-へ): 同じインストールを新しいサーバーへ。
- [Docker Compose から Kubernetes へ](#docker-compose-から-kubernetes-へ): `config.env` から Helm チャートへ。
- [Kubernetes から Kubernetes へ](#kubernetes-から-kubernetes-へ): リリースを新しいクラスターへ。
- [マネージドの PostgreSQL へ](#マネージドの-postgresql-へ): 同梱のものの代わりに、Amazon RDS、Cloud SQL、Azure Database for PostgreSQL を使います。
- [設定とチャートの値](#設定とチャートの値): `config.env` の各設定が、チャートのどの値になるか。
:::

## 移行の前に

どの移行も、同じ手順を次の順序で行います:

1. **最初にキー。** 新しいインストールが初めて起動する前に、古いインストールの `ENCRYPTION_SECRET` とほかのキーを渡します。OneUptime は保存する認証情報を `ENCRYPTION_SECRET` で暗号化しており、別のキーで暗号化されたデータベースでは起動しません。PostgreSQL がパスワードを受け取るのはデータベースを作成するときだけで、プローブがモニターを持ち続けられるのは、自分のキーがあるときだけです。
2. **両方で同じバージョン。** 先に古いインストールをアップデートし、そのバージョンを新しいインストールにインストールします。バックアップは新しいバージョンにも復元できますが、移行とアップグレードを同時に行うと、一つの問題に原因が二つ考えられることになります。
3. **OneUptime を停止してバックアップする。** OneUptime を停止し、データベースは動かしたままバックアップします。バックアップの後には何も書き込まれません。
4. **空のデータベースに復元する。** 新しいインストールのデータベースは、OneUptime が一度も起動したことのないものです。
5. **ClickHouse を移すか、テレメトリなしで始める。** ClickHouse はログ、トレース、メトリクスを保持しています。ClickHouse 自身の `BACKUP` と `RESTORE` でそれらを移します。両方を省くと、新しいインストールはテレメトリなしで始まります。
6. **起動して確認する。** OneUptime は、`ENCRYPTION_SECRET` がデータの暗号化に使われたキーであるときだけ起動します。サインインしてモニターがあることを確認し、Admin Dashboard で **OneUptime のヘルス** を開きます。直すべきものは何も表示されません。
7. **DNS を切り替え、プローブを新しいインストールに向ける。** 古いインストールは停止したままにします。同じデータのインストールが二つあると、両方がチームを呼び出します。

Kubernetes のように Valkey が動いている場合、Valkey が保持するのは、キャッシュ、カウンター、ロックで、その中のものは何も移しません。新しいインストールが数日間期待どおりに動くまで、古いインストールとそのボリューム、バックアップを残しておいてください。

Enterprise Edition では、Admin Dashboard が作るバックアップは Docker Compose でも Kubernetes でも新しいインストールに復元できるため、Docker Compose から Helm チャートへの移行にも使えます。 [新しいサーバーに移行する](/docs/installation/backups#新しいサーバーに移行する) を参照してください。その最初の手順は、このページの最初の手順と同じくキーです。

## Docker Compose から Docker Compose へ

各コマンドは、そのコマンドが示すサーバーの `oneuptime` フォルダーで実行します。

:::steps
### config.env を新しいサーバーにコピーする

新しいサーバーで、 [OneUptime をインストールする](/docs/installation/docker-compose#oneuptime-をインストールする) と同じように release ブランチをクローンし、古いサーバーの `config.env` を新しいフォルダーにコピーします。`you@old-server:oneuptime` は、古いサーバーのアドレスとフォルダーに置き換えてください:

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
scp you@old-server:oneuptime/config.env oneuptime/config.env
chmod 600 oneuptime/config.env
```

まだ `npm start` は実行しないでください。最初の起動で、`config.env` のパスワードを使ってデータベースが作成されます。`HOST` はそのままにします。メール、ステータスページ、プローブ、エージェントのリンクはすべてこれを使います。OneUptime がファイルから読み取るキー ( [ファイルからシークレットを読み取る](/docs/self-hosted/hardening#ファイルからシークレットを読み取る) を参照) は `config.env` にはないため、そのファイルと `docker-compose.override.yml` も同じパスにコピーしてください。

### 古いサーバーをアップデートする

両方が同じバージョンで動くように、 [OneUptime をアップデートする](/docs/installation/docker-compose#oneuptime-をアップデートする) のとおりに、古いサーバーを最新のリリースにアップデートします:

```bash
git checkout release
npm run update
```

次に、古いサーバーで動いているバージョンが、新しいフォルダーにあるバージョンと同じであることを確認します:

```bash
curl -s https://oneuptime.example.com/version
grep '"version"' package.json
```

一行目は、アドレスを入れてどこででも実行し、二行目は新しいサーバーの `oneuptime` フォルダーで実行します。

### 古いサーバーを停止してバックアップする

古いサーバーで OneUptime を停止し、PostgreSQL と ClickHouse だけを起動して、バックアップします:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`npm run backup` は PostgreSQL のバックアップを `Backups/db-<date>T<time>Z-v<version>.backup` に書き込み、ClickHouse には自身のバックアップ `move` をボリュームに書き込ませます。最後の行で、それを `move-clickhouse` フォルダーにコピーします。ClickHouse のバックアップには、データの二倍の空きが必要です。ボリュームの中と `move-clickhouse` の中です。テレメトリを置いていく場合は、`npm run backup` だけを実行し、 [新しいサーバーで ClickHouse を復元する](#新しいサーバーで-clickhouse-を復元する) を省きます。

次に、古いサーバーのデータベースも停止します:

```bash
npm stop
```

### バックアップを新しいサーバーにコピーする

古いサーバーから:

```bash
scp -r Backups/db-<date>T<time>Z-v<version>.backup move-clickhouse you@new-server:oneuptime/
```

### 新しいサーバーのデータベースを起動する

新しいサーバーで、PostgreSQL と ClickHouse だけを起動します。PostgreSQL は `config.env` のパスワードでデータベースを作成し、そのデータベースは空です:

```bash
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
```

### 新しいサーバーで ClickHouse を復元する

ClickHouse のバックアップをそのボリュームにコピーし、ClickHouse の所有にして、復元します:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse mkdir -p /var/lib/clickhouse/backups
sh Scripts/Install/WithConfig.sh docker compose cp move-clickhouse clickhouse:/var/lib/clickhouse/backups/move
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse chown -R clickhouse:clickhouse /var/lib/clickhouse/backups
echo "RESTORE DATABASE oneuptime FROM File('move')" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

最後の行は、復元の ID と `RESTORED` を出力します。`oneuptime` は `config.env` の `CLICKHOUSE_DATABASE` です: 変更している場合は、自分の値に置き換えてください。PostgreSQL を復元すると、下の `npm start` で OneUptime が起動するため、ClickHouse は PostgreSQL より先に復元します。

### 新しいサーバーで PostgreSQL を復元する

```bash
npm run restore -- --no-safety-backup ./db-<date>T<time>Z-v<version>.backup
npm start
```

`npm run restore` は、`ENCRYPTION_SECRET` がバックアップの暗号化に使われたキーであることを確認し、そうでなければ停止します。バックアップを新しいデータベースに復元し、このバージョンまで更新してから、空のデータベースと置き換えます。`--no-safety-backup` は、空のデータベースのバックアップを省きます。OneUptime は動いていなかったため、復元は起動を `npm start` に任せます。これは **OneUptime is up!** と表示して終わります。復元が各段階で何をするかは、 [バックアップと復元](/docs/installation/docker-compose#バックアップと復元) を参照してください。

### 新しいサーバーを確認する

OneUptime が起動したので、`ENCRYPTION_SECRET` はデータの暗号化に使われたキーです。OneUptime は、別のキーで暗号化されたデータベースでは起動しません。古いサーバーのアカウントでサインインし、プロジェクト、モニター、インシデントがあることを確認します。Admin Dashboard の **OneUptime のヘルス** には、直すべきものは何も表示されません。次に、両方のサーバーで ClickHouse のバックアップのコピーを削除します:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
rm -rf move-clickhouse
```

古いサーバーでは、`move` は `clickhouse` ボリュームの中にあり、ボリュームを削除するまでそのまま残ります。

### DNS を新しいサーバーに向ける

`HOST` の DNS レコードを新しいサーバーに向けます。新しいサーバーのプローブと Runner は古いキーで動くため、モニターも含めて古いサーバーのものです。ほかの場所で動かしているプローブ、エージェント、コレクターは `HOST` に接続し、DNS レコードに従います。新しいサーバーが数日間期待どおりに動くまで、古いサーバーはボリュームとともに停止したままにしておきます。
:::

## Docker Compose から Kubernetes へ

`npm run export-helm-values` は `config.env` を Helm チャートの values に変換し、データはバックアップとして移します。まず、`helm` と `kubectl` を実行するコンピューターで、次の値を設定します:

```bash
RELEASE=my-oneuptime     # the release to install
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### config.env を Helm の values にエクスポートする

Docker Compose のサーバーの `oneuptime` フォルダーで:

```bash
npm run export-helm-values
```

これは `oneuptime-values.yaml` を書き出します。`config.env` が `config.example.env` から変更したすべての設定と、アドレス、`ENCRYPTION_SECRET`、`ONEUPTIME_SECRET`、プローブと Runner のキー、データベースのパスワードについては常に、チャートの値を書き込みます。OneUptime が読み取る設定のうち、チャートに専用の値がないものは `extraEnv` に入ります。各設定がどの値になったかを表示し、引き継がなかった設定はその理由とともに名前を挙げます。その一覧を読んでください。このファイルにはキーが含まれるため、`config.env` と同じくらい安全に保管してください。`helm` を実行するコンピューターにコピーします。

古い `config.example.env` が出荷していた既定値のままの設定（`VAPID_SUBJECT=mailto:support@oneuptime.com` など）は、あなたが選んだ値ではありません。`npm run update` がその既定値を自動で変更する場合、エクスポートはその設定をチャートの既定値に任せます。`npm run update` が判断をあなたに任せる場合、エクスポートはその設定を引き継ぎます。どちらの場合も、エクスポートはその設定の名前を理由とともに挙げます。`ONEUPTIME_KEEP_OLD_DEFAULTS` が名前を挙げている設定は、あなたの値として引き継がれます。

`DATABASE_HOST`、`CLICKHOUSE_HOST`、`VALKEY_HOST` で指定した自前の PostgreSQL、ClickHouse、Valkey は、`externalPostgres`、`externalClickhouse`、`externalValkey` になり、チャート自身のものはオフになります。データはすでにそこにあるため、以下のそのバックアップと復元は省きます。

### 同じバージョンのチャートをインストールする

Docker Compose のサーバーで動いているバージョンを調べ、そのバージョンのチャートを、OneUptime 自身の Pod はひとまずオフにしてインストールします。`deployment.disableDeployments` は PostgreSQL、ClickHouse、Valkey だけを起動します。

```bash
curl -s https://oneuptime.example.com/version
VERSION=18.8.0           # the version it answered
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f oneuptime-values.yaml --set deployment.disableDeployments=true
```

Docker Compose では必要なかったがクラスターで必要なもの (ingress など) を指定した `-f values.yaml` を追加します。 [チャートをインストールする](/docs/installation/kubernetes#チャートをインストールする) を参照してください。`kubectl get pods -n $NAMESPACE` で PostgreSQL、ClickHouse、Valkey の Pod が `Running` になるまで待ちます。

### Docker Compose を停止してバックアップする

Docker Compose のサーバーで OneUptime を停止し、PostgreSQL と ClickHouse だけを起動して、バックアップします:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
npm stop
```

`Backups/db-<date>T<time>Z-v<version>.backup` と `move-clickhouse` フォルダーを、`kubectl` を実行するコンピューターにコピーします。テレメトリを置いていく場合は、`npm run backup` だけを実行し、 [Kubernetes で ClickHouse を復元する](#kubernetes-で-clickhouse-を復元する) を省きます。

### Kubernetes で PostgreSQL を復元する

バックアップを PostgreSQL の Pod にコピーし、データベースが空であることを確認します:

```bash
DUMP=db-<date>T<time>Z-v<version>.backup
POD=$RELEASE-postgresql-0
kubectl cp --retries=5 -c postgresql ./$DUMP $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -d oneuptimedb -Atc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'"
```

`0` と表示されます。OneUptime はまだそのデータベースで起動していません。`npm run restore` が使うフラグでバックアップを復元し、その後コピーを削除します:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_restore -U postgres -d oneuptimedb --no-owner --no-acl --no-comments \
    --no-publications --no-subscriptions --no-security-labels --exit-on-error \
    /var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
```

`oneuptimedb` はチャートのデータベース `postgresql.auth.database` で、自分で設定した `DATABASE_NAME` はここにエクスポートされています。これらの手順は、チャート自身の PostgreSQL のためのものです。CloudNativePG の場合は、まずチャート自身の PostgreSQL に移行してから、 [Migrating to CloudNativePG](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) に従います。

### Kubernetes で ClickHouse を復元する

ClickHouse のバックアップを Pod にコピーし、ClickHouse の所有にして、復元してから、コピーを削除します:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- mkdir -p /var/lib/clickhouse/backups
kubectl cp -c clickhouse ./move-clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- chown -R clickhouse:clickhouse /var/lib/clickhouse/backups
echo "RESTORE DATABASE oneuptime FROM File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- rm -rf /var/lib/clickhouse/backups/move
```

復元は、その ID と `RESTORED` を表示します。これらの手順は、Pod のボリュームにデータを保持する、チャート自身の ClickHouse のためのものです。データの隣にバックアップを置く空きが必要です。

### Kubernetes で OneUptime を起動する

同じバージョンと values ファイルで、`deployment.disableDeployments` を外してリリースをアップグレードします:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f oneuptime-values.yaml
```

最初にマイグレーションの Job が実行されますが、このバージョンのデータですることはなく、その後 OneUptime の Pod が起動します。`kubectl get pods -n $NAMESPACE` ですべての Pod が `Running` かつ準備完了になったら、`helm test $RELEASE -n $NAMESPACE --logs` が OneUptime 自身に何が問題かを尋ねます。Docker Compose のサーバーのアカウントでサインインし、モニターがあることを確認して、Admin Dashboard で **OneUptime のヘルス** を開きます。

### DNS をクラスターに向ける

`HOST` の DNS レコードをクラスターの ingress に向けます。チャートのプローブ `probes.one` は `GLOBAL_PROBE_1_KEY` をキーとして持つため、モニターも含めて Docker Compose のサーバーの `probe-1` です。クラスターが数日間期待どおりに動くまで、Docker Compose のサーバーはボリュームとともに停止したままにしておきます。
:::

## Kubernetes から Kubernetes へ

各コマンドは、その手順が示すクラスターで `kubectl` と `helm` を使って実行します。`kubectl config use-context` で両方が切り替わります。まず、次の値を設定します:

```bash
RELEASE=my-oneuptime     # the release, the same on both clusters
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### 値とキーをコピーする

古いクラスターで、リリースの values を保存し、チャートが作ったキーとパスワードを表示します:

```bash
helm get values $RELEASE -n $NAMESPACE -o yaml > values.yaml
for name in secrets postgresql clickhouse valkey; do
  kubectl get secret "$RELEASE-$name" -n $NAMESPACE \
    -o go-template='{{range $k, $v := .data}}{{$k}}: {{$v | base64decode}}{{"\n"}}{{end}}'
done
```

表示された各キーを、チャートでの名前で `values.yaml` に設定します:

| 表示される名前 | 設定する値 |
| --- | --- |
| `oneuptime-secret` | `oneuptimeSecret` |
| `encryption-secret` | `encryptionSecret` |
| `register-probe-key` | `registerProbeKey` |
| `probe-<name>` | `probes.<name>.key` |
| `global-runner-key` | `globalRunner.key` |
| `postgres-password` | `postgresql.auth.postgresPassword` |
| `admin-password` | `clickhouse.auth.password` |
| `valkey-password` | `valkey.auth.password` |

`existingSecret` や `externalSecrets` の値で指定した自前の Secret に保管しているキーは、そのまま残ります。新しいクラスターにもそれらの Secret を作成してください。`values.yaml` にはキーが含まれるようになったため、キーと同じくらい安全に保管してください。

### 新しいクラスターに同じバージョンをインストールする

古いクラスターで `helm list -n $NAMESPACE` を実行すると、リリースが動かしているチャート (`oneuptime-18.8.0` など) が表示されます。そのバージョンを、OneUptime 自身の Pod はひとまずオフにして、新しいクラスターにインストールします:

```bash
VERSION=18.8.0
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f values.yaml --set deployment.disableDeployments=true
```

### 古いクラスターを停止してバックアップする

古いクラスターで、データベースは動かしたまま、OneUptime の Pod を停止します:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
  --reset-then-reuse-values --set deployment.disableDeployments=true
```

Pod の中で PostgreSQL をダンプし、ダンプをコピーして取り出して、コピーが同じであることを確認します:

```bash
DUMP=oneuptime-move.dump
POD=$RELEASE-postgresql-0
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/$DUMP
kubectl cp --retries=5 -c postgresql $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP ./$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
sha256sum ./$DUMP
```

次に、ClickHouse に自身をバックアップさせ、それをコピーして取り出します:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
echo "BACKUP DATABASE oneuptime TO File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl cp --retries=5 -c clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`BACKUP` は、その ID と `BACKUP_CREATED` を表示します。テレメトリを置いていく場合は、これを省きます。

### 新しいクラスターで復元する

新しいクラスターで、 [Kubernetes で PostgreSQL を復元する](#kubernetes-で-postgresql-を復元する) と [Kubernetes で ClickHouse を復元する](#kubernetes-で-clickhouse-を復元する) のコマンドを `DUMP=oneuptime-move.dump` として使い、PostgreSQL と ClickHouse を復元します。

### 新しいクラスターで OneUptime を起動する

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```

[Kubernetes で OneUptime を起動する](#kubernetes-で-oneuptime-を起動する) と同じように確認します。

### DNS を新しいクラスターに向ける

`HOST` の DNS レコードを新しいクラスターの ingress に向けます。プローブは古いキーを持っているため、モニターも含めて古いクラスターのものです。新しいクラスターが数日間期待どおりに動くまで、古いリリースはボリュームとともに停止したままにしておきます。
:::

## マネージドの PostgreSQL へ

OneUptime の PostgreSQL を、Amazon RDS、Google Cloud SQL、Azure Database for PostgreSQL など、クラウドプロバイダーが運用するものに移します。OneUptime、ClickHouse、キーはそのままです。

:::steps
### データベースを作成する

マネージドの PostgreSQL に、OneUptime 用のユーザーと、そのユーザーが所有するデータベースを作成します。このユーザーにはデータベースの作成も許可します。`npm run restore` は新しいデータベースに復元してから、その名前を変更するためです。

```sql
CREATE USER oneuptime WITH PASSWORD '<password>' CREATEDB;
CREATE DATABASE oneuptimedb OWNER oneuptime;
```

Docker Compose では、インストールが実行しているメジャーバージョン、つまり `config.env` の `POSTGRES_VERSION` (新規インストールでは 17、未設定なら 15) を使ってください。`npm run backup` はそのバージョンの `pg_dump` でダンプし、それより新しいサーバーはダンプできません。

### OneUptime を停止して PostgreSQL をバックアップする

:::tabs
@tab Docker Compose
```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres
npm run backup
```
@tab Kubernetes
[古いクラスターを停止してバックアップする](#古いクラスターを停止してバックアップする) と同じように、OneUptime の Pod を停止して、Pod の中で PostgreSQL をダンプします。ダンプをコピーして取り出す必要はありません。`VERSION` はリリースが動かしているチャートのバージョンで、`helm list -n $NAMESPACE` で表示されます。
:::

### OneUptime をマネージドの PostgreSQL に向ける

:::tabs
@tab Docker Compose
データベースのアドレスを入れて、`config.env` に次の値を設定します。`DATABASE_BACKUP_*` の設定は毎晩のバックアップをそのデータベースで続け、`DATABASE_RESTORE_*` の設定は次の手順での復元先です:

```ini title="config.env"
DATABASE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_PORT=5432
DATABASE_USERNAME=oneuptime
DATABASE_PASSWORD=<password>
DATABASE_NAME=oneuptimedb
DATABASE_BACKUP_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_BACKUP_PORT=5432
DATABASE_BACKUP_USERNAME=oneuptime
DATABASE_BACKUP_NAME=oneuptimedb
DATABASE_RESTORE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_RESTORE_PORT=5432
DATABASE_RESTORE_USERNAME=oneuptime
DATABASE_RESTORE_NAME=oneuptimedb
```

プロバイダーが TLS を求める場合は、`DATABASE_SSL_ENABLED=true` と `DATABASE_SSL_REJECT_UNAUTHORIZED=true` を設定して、OneUptime がデータベースの証明書を検証するようにします。証明書に署名した CA は、Azure Database for PostgreSQL のように公開 CA が署名している場合を除き、`DATABASE_SSL_CA` に入れます。Amazon RDS と Google Cloud SQL には独自の CA があります ([各プロバイダーに必要な CA](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours))。`DATABASE_SSL_CERT` と `DATABASE_SSL_KEY` は、クライアント証明書を求められた場合にだけ設定してください。
@tab Kubernetes
リリースが使っている `values.yaml` で、チャートの PostgreSQL をオフにし、自分のものを指定します:

```yaml title="values.yaml"
postgresql:
  enabled: false
externalPostgres:
  host: oneuptime.abc123.eu-west-1.rds.amazonaws.com
  port: 5432
  username: oneuptime
  password: <password>
  database: oneuptimedb
```

プロバイダーが TLS を求める場合は、`externalPostgres.ssl.enabled: true` と `externalPostgres.ssl.verify: true` を設定して、OneUptime がデータベースの証明書を検証するようにし、公開 CA が署名している場合を除き、署名した CA を `externalPostgres.ssl.ca` に入れます ([各プロバイダーに必要な CA](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours))。`externalPostgres.ssl.cert` と `externalPostgres.ssl.key` は、クライアント証明書を求められた場合にだけ設定してください。
:::

### マネージドの PostgreSQL に復元する

:::tabs
@tab Docker Compose
```bash
npm run restore -- --no-safety-backup
npm start
```
復元は、最新のバックアップ (いま作ったもの) をマネージドの PostgreSQL 上の新しいデータベースに復元し、空のデータベースと置き換えます。その後、`npm start` がその上で OneUptime を起動します。
@tab Kubernetes
PostgreSQL の Pod からマネージドの PostgreSQL にダンプを復元します。Pod からマネージドの PostgreSQL に到達できる必要があります:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- env PGPASSWORD='<password>' \
  pg_restore -h oneuptime.abc123.eu-west-1.rds.amazonaws.com -U oneuptime -d oneuptimedb \
    --no-owner --no-acl --no-comments --no-publications --no-subscriptions \
    --no-security-labels --exit-on-error /var/lib/postgresql/data/$DUMP
```

次に、新しい values で OneUptime を起動します:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```
:::

### マネージドの PostgreSQL 上の OneUptime を確認する

サインインしてモニターがあることを確認し、Admin Dashboard で **OneUptime のヘルス** を開きます。同梱の PostgreSQL のデータは元の場所に残ります。Docker Compose では `postgres` コンテナーが動き続ける `postgres` ボリュームに、Kubernetes では `$RELEASE-postgresql` の `PersistentVolumeClaim` に残ります。OneUptime がマネージドの PostgreSQL で数日間期待どおりに動いたら、それを削除します。
:::

## 設定とチャートの値

`npm run export-helm-values` は、値のある `config.env` のすべての設定にチャートの値を与え、それ以外の設定は名前を挙げます。移行で特に必要なものは次のとおりです:

| `config.env` | チャートの値 |
| --- | --- |
| `HOST`, `HTTP_PROTOCOL` | `host`, `httpProtocol` |
| `ENCRYPTION_SECRET` | `encryptionSecret` |
| `ONEUPTIME_SECRET` | `oneuptimeSecret` |
| `REGISTER_PROBE_KEY` | `registerProbeKey` |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_1_NAME`, `GLOBAL_PROBE_1_DESCRIPTION` | `probes.one.key`, `probes.one.name`, `probes.one.description` |
| `GLOBAL_RUNNER_KEY` | `globalRunner.key` |
| `DATABASE_PASSWORD` | `postgresql.auth.postgresPassword`, or `externalPostgres.password` |
| `POSTGRES_VERSION` | `postgresql.image.tag` |
| `DATABASE_HOST`, `DATABASE_PORT`, `DATABASE_USERNAME`, `DATABASE_NAME` | `externalPostgres.host`, `externalPostgres.port`, `externalPostgres.username`, `externalPostgres.database` |
| `DATABASE_SSL_CA`, `DATABASE_SSL_CERT`, `DATABASE_SSL_KEY` | `externalPostgres.ssl.ca`, `externalPostgres.ssl.cert`, `externalPostgres.ssl.key` |
| `DATABASE_SSL_ENABLED`, `DATABASE_SSL_REJECT_UNAUTHORIZED` | `externalPostgres.ssl.enabled`, `externalPostgres.ssl.verify` |
| `CLICKHOUSE_PASSWORD` | `clickhouse.auth.password`, or `externalClickhouse.password` |
| `CLICKHOUSE_HOST`, `CLICKHOUSE_PORT`, `CLICKHOUSE_USER`, `CLICKHOUSE_DATABASE` | `externalClickhouse.host`, `externalClickhouse.port`, `externalClickhouse.username`, `externalClickhouse.database` |
| `VALKEY_PASSWORD` | `valkey.auth.password`, or `externalValkey.password` |
| `VALKEY_HOST`, `VALKEY_PORT`, `VALKEY_USERNAME`, `VALKEY_DB` | `externalValkey.host`, `externalValkey.port`, `externalValkey.username`, `externalValkey.database` |
| `VALKEY_TLS_ENABLED`, `VALKEY_TLS_CA` | `externalValkey.tls.enabled`, `externalValkey.tls.ca` |
| Enterprise Edition の `APP_TAG`、または `IS_ENTERPRISE_EDITION` | `image.type: enterprise-edition` |
| `PROVISION_SSL`, `LETS_ENCRYPT_NOTIFICATION_EMAIL`, `LETS_ENCRYPT_ACCOUNT_KEY` | `ssl.provision`, `letsEncrypt.email`, `letsEncrypt.accountKey` |
| `GLOBAL_EMAIL_*` | `email.*` |
| `GLOBAL_TWILIO_*` | `twilio.*` |
| OneUptime が読み取る設定のうち、チャートに値がないもの (`HSTS_MAX_AGE_SECONDS` など) | `extraEnv` |

`DATABASE_HOST`、`CLICKHOUSE_HOST`、`VALKEY_HOST` が自前のサーバーを指している場合、チャート自身のものはオフになり、`postgresql.enabled`、`clickhouse.enabled`、`valkey.enabled` が `false` になります。イメージはチャートのバージョンで決まるため、`APP_TAG` のバージョンが、インストールするときの `--version` になります。

## トラブルシューティング

:::details RESTORE がテーブルにすでにデータがあると表示する
復元の前に OneUptime が新しい ClickHouse で起動し、書き込みました。データベースは動かしたまま OneUptime をもう一度停止し、新しいインストールの ClickHouse のデータベース (まだあなたのデータは何もありません) を削除して、もう一度復元します。Docker Compose では:

```bash
echo "DROP DATABASE oneuptime ON CLUSTER 'oneuptime' SYNC" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Kubernetes では、復元と同じように、同じ行を ClickHouse の Pod の `clickhouse-client` に送ります。
:::

:::details RESTORE が Permission denied と表示する
バックアップのコピーはコピーしたユーザーの所有になっており、ClickHouse が読み取れません。復元の `chown` の行をもう一度実行してから、復元します。
:::

:::details バックアップで File backup already exists と表示される
以前に試したときのバックアップが ClickHouse のボリュームに残っています。それを削除してから、もう一度バックアップします。Docker Compose では:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
```

Kubernetes では、ClickHouse の Pod で `rm -rf /var/lib/clickhouse/backups/move` を実行します。
:::

:::details pg_restore が、すでに存在するものがあるとして停止する
復元の前に OneUptime がチャートのデータベースで起動し、テーブルを作成しました。データベースにまだあなたのデータが何もない新しいインストールで、データベースを削除して作り直し、もう一度復元します:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -v ON_ERROR_STOP=1 -c 'DROP DATABASE "oneuptimedb"' -c 'CREATE DATABASE "oneuptimedb"'
```
:::

:::details OneUptime が起動しない: ENCRYPTION_SECRET が正しいキーではない
新しいインストールの `ENCRYPTION_SECRET` が、データの暗号化に使われたものと異なります。 [ENCRYPTION_SECRET がデータベースと一致しないとき](/docs/self-hosted/secrets#encryption_secret-がデータベースと一致しないとき) のとおりに古いキーを設定し、OneUptime をもう一度起動します。
:::

## 次のステップ

:::cards
- [バックアップ](/docs/installation/backups): Enterprise Edition のスケジュールされたバックアップ。インストールの移行にも使えます。
- [Kubernetes と Helm](/docs/installation/kubernetes): 自分のクラスターで OneUptime を動かします。
- [シークレット](/docs/self-hosted/secrets): インストールが持つすべてのキーと、変更すると何が壊れるか。
:::
