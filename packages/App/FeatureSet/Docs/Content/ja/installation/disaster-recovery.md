# 災害復旧

ディスク、ボリューム、サーバー全体を失ったときに何が失われるか、バックアップの方法ごとにどれだけのデータが失われうるか、復元にどれだけかかるか、そして必要になる前にバックアップを復元できることを確かめる方法を説明します。コマンドは OneUptime 18.4 とそのスクリプト、Helm チャートのものです。

:::cards
- [各ボリュームが保持するもの](#各ボリュームが保持するもの): 失ったときの損失、復旧の方法、OneUptime が知らせるかどうか。
- [バックアップで失われうる量](#バックアップで失われうる量): バックアップの方法ごとの復旧時点と、目安の復旧時間。
- [復元のリハーサル](#復元のリハーサル): 何も置き換えない場所にバックアップを復元し、確認して、時間を計ります。
- [サーバーの外に保管するもの](#サーバーの外に保管するもの): バックアップ、キー、ライセンス。
- [VALKEY_APPEND_ONLY をオンにするとき](#valkey_append_only-をオンにするとき): めったに必要なく、Valkey が動いている場合だけです。Valkey が再起動しても、キュー内の処理は失われません。
:::

## 各ボリュームが保持するもの

OneUptime は二つのデータストアにデータを保持します。PostgreSQL は設定したものすべてを保持し、バックアップなしで失うと何もない状態からやり直すことになります。ClickHouse はテレメトリを保持し、OneUptime はそれがなくても動けます。Kubernetes のように Valkey も動いている場合、Valkey が保持するのはキャッシュ、カウンター、ロックで、OneUptime が作り直します。

### Docker Compose のボリューム

Docker Compose は、各データストアをプロジェクトにちなんだ名前の Docker ボリュームに保持します。`COMPOSE_PROJECT_NAME` を変えていない限り、`oneuptime_` にボリュームの名前を付けたものです。`docker volume ls` で一覧表示できます。

| ボリューム | 保持するもの | 失ったときの損失 | 復旧の方法 | OneUptime は知らせるか |
| --- | --- | --- | --- | --- |
| `oneuptime_postgres` | 設定したものすべて。プロジェクト、モニター、インシデント、オンコールポリシー、ステータスページ、ユーザー、アップロードしたファイル、サーバー自身の設定です。 | すべて。OneUptime はアカウントのない新しいサーバーとして起動し直します。 | `npm run restore` で最後のバックアップを復元するか ( [バックアップと復元](/docs/installation/docker-compose#バックアップと復元) を参照)、Enterprise Edition のバックアップを復元します ( [バックアップを復元する](/docs/installation/backups#バックアップを復元する) を参照)。 | いいえ。新しいサーバーと同じようにサインアップのページが表示されます。PostgreSQL が応答しない間は、 **OneUptime のヘルス** に **PostgreSQL** (`postgres`) が表示されます。 |
| `oneuptime_postgres-17` | `npm run upgrade-postgres` が `oneuptime_postgres` の保持していたものをすべて移した後の、PostgreSQL 17 のデータ。そのとき `config.env` には `POSTGRES_VOLUME=postgres-17` と書かれています。 | すべて。移行前に `oneuptime_postgres` を失った場合と同じです。`oneuptime_postgres` を削除するまでは、それが移行前のデータを、その後に書き込まれたものを除いて保持しています。 | `oneuptime_postgres` と同じく、`npm run restore` で最後のバックアップを復元します。 | いいえ。`oneuptime_postgres` と同じです。 |
| `oneuptime_clickhouse` | ログ、メトリクス、トレース、例外、モニターのログ、そして ClickHouse がテーブルに書き込むために必要な、ClickHouse Keeper のテーブルの記録。 | テレメトリの履歴。OneUptime は起動時に空のテーブルを作り、それ以降の新しいテレメトリを保持します。 | ClickHouse のバックアップを復元するか ( [新しいサーバーで ClickHouse を復元する](/docs/installation/move#新しいサーバーで-clickhouse-を復元する) を参照)、空のテーブルで始めます。 | いいえ。ClickHouse が応答しない間は **ClickHouse** (`clickhouse`)。ディスクがいっぱいになると **ClickHouseディスク** (`clickhouse-disk`)。 |
| `oneuptime_valkey` | 何も保持しません。ただし、`COMPOSE_PROFILES` に `ha` があって Valkey が動き、`VALKEY_APPEND_ONLY=yes` の場合は、OneUptime のキャッシュを保持します。 | 失われるのは、レート制限などのカウンターだけです。実行を待つジョブも、失われてはならないその他のものも PostgreSQL にあります。 | 復元するものはありません。OneUptime がキャッシュを再び作ります。 | いいえ。Valkey が応答しない間は **Valkey** (`valkey`)。ボリュームに書き込めないときは **Valkey 永続化** (`valkey-persistence-failed`)。 |
| `oneuptime_clamav` | `COMPOSE_PROFILES=clamav` で ClamAV を動かしているときの、ClamAV のマルウェアのシグネチャ。 | シグネチャの再ダウンロード。ClamAV が応答するまで、アップロードは拒否されます。 | 復元するものはありません。ClamAV は起動時にシグネチャをダウンロードします。 | いいえ。 |
| `oneuptime_sip-voice-gateway-voices` | `COMPOSE_PROFILES=sip-voice-gateway` で SIP Voice Gateway を動かしているときに、そのために置いた Piper の音声。 | それらの音声。置き直すまで、ゲートウェイはイメージに含まれる eSpeak-NG で通話を読み上げます。 | Piper の `.onnx` ファイルと対応する `.onnx.json` ファイルを置き直します（[エアギャップ環境のSMSと通話](/docs/self-hosted/air-gapped-sms-and-calls) を参照）。 | いいえ。 |
| `oneuptime_telemetry-wal` | The logs, metrics and traces the app accepted and has not yet written to ClickHouse, each app container's in a folder of its own. It is empty but for the time ClickHouse is away or busy. | That telemetry, though its senders were told it was received. While ClickHouse answers, nothing: the app writes what it accepts to ClickHouse within seconds. | Nothing to restore: Docker makes the volume again at the next `npm start`. A container that starts writes to ClickHouse what the containers that stopped left in it. | No. While ClickHouse does not answer: **ClickHouse** (`clickhouse`). |
| `oneuptime_browser-runner-key` | `probe-1` と `browser-runner` が互いを確認するキー。起動のたびに新しく作られます。 | 何も失いません。 | 復元するものはありません。 | いいえ。 |

Valkey がない場合、`app` は Valkey が保持するはずのものを自分のメモリーに保持します。停止するときにそれを PostgreSQL に書き込むので、OneUptime を再起動しても更新しても何も失われません。強制終了されたりサーバーが故障したりしても、呼び出そうとしていた人は全員呼び出されます。失われるのは一部の集計の最後の数秒だけで、その瞬間にサインインしていた人は最初からやり直します。後から OneUptime に Valkey を用意したり、それを再びオフにしたりすると、集計も一緒に移され、失われてはならないものは PostgreSQL に残ります。

`oneuptime` フォルダーの中の二つのものも、同じくらい重要です:

- **`config.env`** は `ENCRYPTION_SECRET` とほかのキーを保持しています。ただし、OneUptime が `ENCRYPTION_SECRET_FILE` が指定するファイルなどからキーを読み取る場合は、そのファイルも同じくらい重要です。OneUptime は、別の `ENCRYPTION_SECRET` で暗号化されたデータベースでは起動せず、そのログと `npm run doctor` が理由を伝えます。OneUptime がキーを確認するようになる前のデータベースでは、起動はしますが、保存している認証情報は空として読み取られ、パスワードでのサインインは失敗し、 **OneUptime のヘルス** に **暗号化シークレット** (`encryption-secret-mismatch`) が表示されます。 [シークレット](/docs/self-hosted/secrets) を参照してください。
- **`Backups`** は `npm run backup` が作るバックアップを保持しています。ディスクが壊れると、サーバーの外にコピーしていない限り、バックアップも一緒に失われます。

### Kubernetes のボリューム

チャートは各データストアを PersistentVolumeClaim に保持します。`<release>` はリリースの名前です。`kubectl get pvc -n <namespace>` で一覧表示できます。

| ボリューム | 保持するもの | 失ったときの損失 | 復旧の方法 | OneUptime は知らせるか |
| --- | --- | --- | --- | --- |
| `data-<release>-postgresql-0` | 組み込みの PostgreSQL。Docker Compose と同じく、設定したものすべて。 | すべて。OneUptime はアカウントのない新しいサーバーとして起動し直します。 | 最後のバックアップを復元します。クラウドのボリュームのスナップショット、ダンプ ( [Restore the built-in PostgreSQL from a dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump) を参照)、または Enterprise Edition のバックアップ ( [バックアップを復元する](/docs/installation/backups#バックアップを復元する) を参照) です。 | いいえ。Docker Compose と同じです。PostgreSQL が応答しない間は **PostgreSQL** (`postgres`)。 |
| `data-<release>-clickhouse-shard0-0` | 組み込みの ClickHouse。テレメトリと、その Keeper のテーブルの記録。 | テレメトリの履歴。 | ClickHouse のバックアップを復元します。Enterprise Edition のもの、または ClickHouse 自身のもの ( [Kubernetes で ClickHouse を復元する](/docs/installation/move#kubernetes-で-clickhouse-を復元する) を参照) です。または空のテーブルで始めます。空のテーブルは次の `helm upgrade` で migrate Job が作ります。 | いいえ。ClickHouse が応答しない間は **ClickHouse** (`clickhouse`)。ディスクがいっぱいになると **ClickHouseディスク** (`clickhouse-disk`)。 |
| `data-<release>-valkey-0` | `valkey.master.persistence.enabled` の場合のみ: OneUptime のキャッシュ。 | 失われるのは、レート制限などのカウンターだけです。実行を待つジョブも、失われてはならないその他のものも PostgreSQL にあります。 | 復元するものはありません。 | いいえ。応答しない間は **Valkey** (`valkey`)。 |
| `<release>-postgresql-cnpg-1`、`-2`、`-3` | CloudNativePG の場合、インスタンスごとの PostgreSQL のコピー。 | 一つなら何も失いません。ほかのインスタンスが同じデータを保持しているからです。プライマリのものを失うと、スタンバイがまだ受け取っていなかった最後の書き込みを失うことがあります。すべてなら、すべて。 | 一つなら、CloudNativePG がほかのインスタンスからそのインスタンスを作り直します。すべてなら、ボリュームのスナップショットを復元します ( [Restore the CloudNativePG cluster from a volume snapshot](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot) を参照)。 | いいえ。PostgreSQL が応答しない間は **PostgreSQL** (`postgres`)。 |
| `data-volume-template-chi-…`、ClickHouse のレプリカごとに一つ | Altinity オペレーターの場合、レプリカごとのテレメトリのコピー。 | 一つなら、もう一方のレプリカが同じデータを保持している間は何も失いません。すべてなら、テレメトリの履歴。 | 一つなら、レプリカが新しいボリュームで動き始めたら、 **OneUptime のヘルス > ClickHouse** で追いついたことを確認します。すべてなら、組み込みの ClickHouse と同じです。 | **OneUptime のヘルス > ClickHouse** に、遅れているレプリカや見つからないレプリカが表示されます (Enterprise Edition)。 |
| `data-<release>-clickhouse-keeper-0`、`-1`、`-2` | Altinity オペレーターの場合、レプリケートされたテーブルの記録を保持する ClickHouse Keeper。 | 一つなら、残りの二つがまだ合意しているので何も失いません。二つ以上なら、ClickHouse のテーブルが読み取り専用になることがあり、新しいテレメトリは保存されません。 | 一つなら、新しいものがほかの二つから追いつきます。二つ以上なら、Keeper が動き始めたら、読み取り専用になった各テーブルで [`SYSTEM RESTORE REPLICA`](https://clickhouse.com/docs/sql-reference/statements/system#restore-replica) を実行します。 | **OneUptime のヘルス > ClickHouse** に、読み取り専用のレプリカと Keeper への接続が表示されます (Enterprise Edition)。 |

キーはボリュームにはありません。values で設定しない限り、チャートはキーを `<release>-secrets` Secret に保持します。`helm uninstall` はその Secret とボリュームを残しますが、namespace を削除すると両方とも削除されます。キーのコピーをクラスターの外に保管してください。 [キーを保管する](/docs/installation/kubernetes#キーを保管する) を参照してください。

The telemetry the app's and the ingest's pods accepted and have not yet written to ClickHouse is on no volume either: a Deployment's pods keep no disk. As a pod stops while ClickHouse is away, it hands those rows to another pod of its Deployment, which keeps them in its own log and writes them to ClickHouse once it can. A pod that stops with no other running, or that is stopped before it is done, loses them.

## バックアップで失われうる量

復元すると、バックアップを取った時点に戻り、その後に書き込まれたものは失われます。二つのバックアップの間隔が、失いうるデータの量、つまり復旧時点です。復元にかかる時間、つまり復旧時間は、データの大きさとディスクによって決まります。

| バックアップの方法 | 復旧時点: 復元で失われうるもの | 復旧時間の目安 |
| --- | --- | --- |
| 毎晩の `npm run backup` (Docker Compose) | 最大一日分。このサーバーの時刻の 03:00 に実行されます (`BACKUP_AT`)。ClickHouse もバックアップしない限り PostgreSQL だけです。サーバーを失ったときに残るのは、サーバーの外にコピーしたバックアップだけです。 | コピーを戻す時間、PostgreSQL の復元 (下記)、OneUptime を停止して起動し直す数分。 |
| Enterprise Edition のバックアップ | 最大で、二つのバックアップの間隔 (**頻度** で一時間から一週間) に、バックアップにかかる時間を足した分。 | ストレージからのバックアップのダウンロード、PostgreSQL の復元 (下記)、そしてバックアップをコピーして戻す ClickHouse の復元。 |
| CloudNativePG のボリュームスナップショット (Kubernetes) | 二つのスナップショットの間隔まで。 [データをバックアップする](/docs/installation/kubernetes#データをバックアップする) のスケジュールなら一日です。PostgreSQL だけです。 | 大きさにかかわらず、たいていは数分です。新しいクラスターのボリュームはスナップショットから作られます。 |
| クラウドのボリュームのスナップショット | 二つのスナップショットの間隔まで。 | 大きさにかかわらず、たいていは数分です。各ボリュームはそのスナップショットから作られます。 |
| チャートの組み込みの PostgreSQL を手作業でダンプしたもの | 最後にダンプを取ってからのすべて。 | コピーを戻す時間、PostgreSQL の復元 (下記)、OneUptime を停止して起動し直す時間。 |

目安として、`npm run restore` と同じく `pg_restore` を一つのジョブで実行した場合、SSD ストレージと PostgreSQL 15 を使う負荷の高いクラウドのサーバーでは、OneUptime の 1,200 のテーブルとその 4,900 のインデックスを行なしで復元するのに一分半、インデックスが三つある 2.5 GB のテーブル (ダンプで 370 MB) に一分かかりました。つまり、数分に、データベースの GB ごとに約三十秒を足した時間を見込んでください。インデックスの多いテーブルや遅いディスクでは、さらにかかります。一部のクラウドでは、スナップショットから作ったボリュームは、データがスナップショットから取得されるまで最初は読み取りが遅くなります。自分の環境での数値はリハーサルで得られます。 [復元のリハーサル](#復元のリハーサル) を参照してください。

### ポイントインタイムリカバリーはありません

OneUptime のどのエディションにも、ポイントインタイムリカバリーはありません。上記のどの方法でも戻せるのは、バックアップやスナップショットを取った時点であり、その間の時点ではありません。PostgreSQL を任意の時点に復元するには、先行書き込みログを書き込みと同時にアーカイブする必要がありますが、OneUptime はそれを設定しません:

- **自分の PostgreSQL** で、[pgBackRest](https://pgbackrest.org) や [WAL-G](https://github.com/wal-g/wal-g) を使い、先行書き込みログをサーバーの外のストレージにアーカイブします。
- **マネージドの PostgreSQL** (Amazon RDS、Google Cloud SQL、Azure Database for PostgreSQL など) は、選んだ日数分のポイントインタイムリカバリーを保持します。 [マネージドの PostgreSQL へ](/docs/installation/move#マネージドの-postgresql-へ) を参照してください。
- **[Barman Cloud プラグイン](https://cloudnative-pg.io/plugin-barman-cloud/)を使う CloudNativePG** は、先行書き込みログをオブジェクトストレージにアーカイブします。チャートはこれを設定しません。

ClickHouse にもポイントインタイムリカバリーはありません。ClickHouse のバックアップは、それを取った時点のものです。

### PostgreSQL と ClickHouse は別々の時点でバックアップされる

`npm run backup` と Enterprise Edition は、先に PostgreSQL を、その後で ClickHouse をバックアップします。PostgreSQL のバックアップは、ダンプを開始した時点のものです。ClickHouse のバックアップはダンプが終わってから始まり、各テーブルは ClickHouse が読み取った時点のものです。そのため ClickHouse のほうが少し多くを保持しています。ダンプにかかった数分間のテレメトリとモニターのログで、上の 2.5 GB のテーブルなら三十秒ほどです。二つのボリュームのスナップショットは、ストレージがまとめて取らない限り、それぞれを取った時点の差だけずれます。Docker Compose ではたいてい両方のボリュームが一つのディスクにあり、そのディスクのスナップショットは両方を同じ時点で取ります。

一緒に復元すれば、二つはそのまま一緒に動きます。その数分間のテレメトリが、復元した PostgreSQL にないモニター、インシデント、サービスを指していることはあります。PostgreSQL だけを復元すると、ClickHouse にはバックアップ以降に書き込まれた、もう存在しないかもしれないモニターやサービスのテレメトリが残ります。

## 復元のリハーサル

バックアップは、一度復元してみるまで復元できるかどうかわかりません。何も置き換えない場所にバックアップを復元し、中身を確認して、時間を計ってください。その時間が復旧時間の大部分になります。バックアップが動き始めたとき、メジャーアップグレードのたび、そして数か月ごとに行ってください。

### Docker Compose でリハーサルする

`npm run restore` は、OneUptime が自身のデータベースで動き続けている間に、別の名前のデータベースに復元します。ClickHouse のテーブルを置き換えてしまう `--with-clickhouse` は付けずに実行してください。リハーサルとリハーサルの間は、`npm run backup -- --verify` または `config.env` の `BACKUP_VERIFY=weekly` が、ダンプを一時的な PostgreSQL に復元し、復元できるかどうかを伝えます。 [バックアップが復元できることを確認する](/docs/installation/docker-compose#バックアップが復元できることを確認する) を参照してください。

:::steps
#### 復元先を一時的なデータベースにする

`config.env` で、`DATABASE_RESTORE_NAME` を存在しないデータベースに設定します:

```bash title="config.env"
DATABASE_RESTORE_NAME=oneuptimedb_rehearsal
```

#### 最新のバックアップをそこに復元する

```bash
time npm run restore
```

確認を求められる前に、復元先のデータベースとして `oneuptimedb_rehearsal` が示されていることを確かめてください。スクリプトは、`config.env` の `ENCRYPTION_SECRET` がバックアップを作ったときのキーであることを確認し (`ENCRYPTION_SECRET_FILE` が設定されている場合は確認できず、そう伝えます)、バックアップを `oneuptimedb_rehearsal` に復元して、OneUptime は動かしたままにします。サーバーの外に出したコピーでリハーサルするには、先にそれを `Backups` フォルダーに置き、名前を指定します: `npm run restore -- db-<date>T<time>Z-v<version>.backup`。

#### 一時的なデータベースの中身を確認する

```bash
echo 'SELECT (SELECT count(*) FROM "User") AS users, (SELECT count(*) FROM "Project") AS projects, (SELECT count(*) FROM "Monitor") AS monitors' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d oneuptimedb_rehearsal'
```

件数は、バックアップを作った日のものです。

#### 一時的なデータベースを削除する

```bash
echo 'DROP DATABASE "oneuptimedb_rehearsal"' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d postgres'
```

その後、`config.env` の `DATABASE_RESTORE_NAME` を `oneuptimedb` に戻します。`DATABASE_NAME` を変更している場合は、その値に戻します。
:::

年に一度は、サーバー全体を失う場合のリハーサルをしてください。別のサーバーで、サーバーの外に保管しているものだけを使って [Docker Compose から Docker Compose へ](/docs/installation/move#docker-compose-から-docker-compose-へ) の手順に従います。

### Enterprise Edition のバックアップでリハーサルする

リハーサルは本番ではなく、ステージングのインストールで行ってください。復元は、それを実行したインストールのデータを置き換えます。ステージングは専用のストレージからバックアップを復元するため、自身のバックアップの設定を保持し、本番のストレージにバックアップすることはありません。リハーサルとリハーサルの間は、毎週の [復元訓練](/docs/installation/backups#復元訓練) が最新のバックアップを稼働中のデータベースの隣にある一時的なデータベースに復元し、訓練が最後に成功した日時はサーバーの設定に表示されます。

:::steps
#### バックアップを専用のストレージにコピーする

本番でバックアップを 1 つ選びます。たとえば **設定 → バックアップ** の最新のものです。そのフォルダー `oneuptime/backups/<backup>/` を中身ごと、送信先から、ほかに何にも使っていないバケットまたはコンテナーの同じパスにコピーします。そうすると、ステージングのインストールはそこを読み書きし、本番のバックアップには決して触れません。

#### ステージングの OneUptime をインストールする

別のサーバーまたはクラスターに、バックアップを作ったバージョンかそれより新しいバージョンの Enterprise Edition を、本番の `ENCRYPTION_SECRET` でインストールします ( [OneUptime の移行](/docs/installation/move) を参照)。復元にライセンスは必要ないため、試用期間中の新しいインストールでも復元できます。

#### ステージングでバックアップを復元する

ステージングの **設定 → バックアップ** で、専用のバケットを送信先として設定します。そこにバックアップが一覧表示されるので、 [バックアップを復元する](/docs/installation/backups#バックアップを復元する) のとおりに復元し、かかった時間を記録します。

#### ステージングを確認してから削除する

本番のアカウントでサインインし、モニターがあることを確認して、 **OneUptime のヘルス** を開きます。 **暗号化シークレット** の検出事項は表示されません。復元はステージング自身のバックアップの設定を保持したため、ステージングが本番のストレージにバックアップすることはありませんでした。ステージングをアンインストールし、そのバケットを削除します。
:::

### Kubernetes でリハーサルする

- **組み込みの PostgreSQL:** 動き続ける OneUptime のデータベースの隣にある新しいデータベースにダンプを復元します。 [Restore the built-in PostgreSQL from a dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump) の手順 2 と 3 を実行し、行を確認してから、新しいデータベースを削除します。
- **CloudNativePG:** OneUptime のクラスターの隣にある専用のクラスターに、ボリュームのスナップショットを復元します。 [Restore the CloudNativePG cluster from a volume snapshot](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot) の手順 1 と 2 を実行し、そのデータを OneUptime のものと比べてから、そのクラスターを削除します: `kubectl delete cluster <release>-postgresql-check -n <namespace>`。

## サーバーの外に保管するもの

サーバー自身のディスクにあるコピーは、そのディスクと一緒に失われます。次のものは、別のリージョンや別のクラウドアカウントなど、ほかの場所に保管してください:

- **バックアップ。** Docker Compose では、`BACKUP_OFFSITE_DESTINATION` が各バックアップをサーバーの外にコピーします。 [バックアップをサーバーの外にコピーする](/docs/installation/docker-compose#バックアップをサーバーの外にコピーする) を参照してください。Enterprise Edition は、選んだストレージにバックアップを書き込みます。同じサーバーやクラスターにはないストレージを選んでください。クラウドが許す場合は、クラウドのスナップショットを別のリージョンやアカウントに保管してください。
- **キー。** Docker Compose では `config.env` です。`BACKUP_OFFSITE_INCLUDE_CONFIG=true` を設定すると、パスワードマネージャーなど別の場所に保管するパスフレーズで暗号化して、各バックアップの隣にコピーします。OneUptime がファイルから読み取るキー ( [ファイルからシークレットを読み取る](/docs/self-hosted/hardening#ファイルからシークレットを読み取る) を参照) はそのコピーに含まれないため、そのファイルも保管してください。Kubernetes では、values と `<release>-secrets` Secret です。 [値とキーをコピーする](/docs/installation/move#値とキーをコピーする) を参照してください。`ENCRYPTION_SECRET` がないと、OneUptime は復元したデータベースでは起動しません。
- **バックアップの送信先。** Enterprise Edition では、バケット、そのリージョンまたはエンドポイント、それを読み取れるキーです。OneUptime はこれらを、バックアップが復元するデータベースに保存しているため、新しいインストールがバックアップを見つけるには、ほかの場所からこれらを得る必要があります。
- **ライセンス。** ライセンスキーを保管してください。復元したデータベースはライセンスも戻しますが、新しい空のデータベースを有効化するにはキーが必要です。オフラインのライセンストークンは、発行されたインストールでしか使えません。 [ライセンス](/docs/self-hosted/enterprise#ライセンス) を参照してください。

### Offline Enterprise license continuity during DR

An Enterprise installation's `instanceId` lives in PostgreSQL (`GlobalConfig`), and every signed offline license token is bound to that `instanceId`:

- Cold restore (PostgreSQL backup or snapshot): restoring PostgreSQL onto a replacement server or cluster restores the original `instanceId`. The production offline license token (whether restored in PostgreSQL or mounted via `enterpriseLicense.offlineToken.existingSecret` / `ENTERPRISE_LICENSE_TOKEN_FILE`) stays valid immediately after restore.
- Warm standby (separate empty PostgreSQL database): a standby initialized from scratch generates a different `instanceId`. Give a warm standby its own offline token if it runs before failover, or point it at a replicated/restored copy of production PostgreSQL so it inherits production's `instanceId` on promotion.
- See [Declarative GitOps offline licensing](/docs/self-hosted/enterprise#declarative-gitops-offline-licensing) for Kubernetes Secret rotation and non-production tokens.

## VALKEY_APPEND_ONLY をオンにするとき

めったに必要なく、Valkey が動いている場合だけです。つまり Kubernetes か、`COMPOSE_PROFILES` に `ha` がある Docker Compose です。Valkey がなければ、この設定は何もしません。Valkey が保持するのは、OneUptime のキャッシュと、短時間だけ使うカウンターやロックです。既定ではディスクに何も残さないため、サーバーの再起動、イメージの更新、クラッシュによって再起動すると空になり、OneUptime が動作しながら再び埋めていきます。実行を待つジョブは PostgreSQL にあるため、失われることはありません。

レート制限のカウンターなどを再起動後も残したい場合にオンにします。Docker Compose では `config.env` に設定してから、`npm start` を実行します。

```bash title="config.env"
VALKEY_APPEND_ONLY=yes
```

すると Valkey は、遅れは最大 1 秒で、追記専用ファイルをボリュームに書き込みます。このファイルは最大でおよそ `VALKEY_MAX_MEMORY` までのディスク容量を使い、ファイルを書き直すときに作るコピーのためのメモリも使います。Kubernetes では `valkey.master.persistence.enabled: true` が同じ働きをします。

Valkey がファイルに書き込めないときは、 **OneUptime のヘルス** に **Valkey 永続化** (`valkey-persistence-failed`) が表示されます。

## 次のステップ

:::cards
- [バックアップと復元](/docs/installation/docker-compose#バックアップと復元): Docker Compose での `npm run backup` と `npm run restore`。
- [バックアップ](/docs/installation/backups): Enterprise Edition のバックアップ。スケジュールに従い、自分のストレージに保存します。
- [OneUptime の移行](/docs/installation/move): 新しいサーバーやクラスターにインストールを復元します。
:::
