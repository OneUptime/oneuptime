# OneUptime のヘルス

OneUptime は 5 分ごとに自身を確認します: データベース、バックグラウンドジョブ、プローブ、アドレス、設定です。対応が必要なものは、Admin Dashboard の **OneUptime のヘルス** の一番上に、重要なものから順に一覧表示されます。サーバーでは、Docker Compose の `npm run doctor`、スタンドアロン・クイックスタートの `docker compose -f compose.quickstart.yml run --rm doctor`、Kubernetes の `helm test` と `diagnose.sh` が同じ検出結果を出力します。各検出結果は、このページのそのセクション、またはそれを詳しく扱うガイドにリンクしています。

:::cards
- [始める前に](#始める前に): 検出結果が表示される場所と、このページで使うコマンド。
- [応答しないデータストア](#応答しないデータストア): PostgreSQL、ClickHouse、Valkey。
- [PostgreSQL のヘルス](#postgresql-のヘルス): 接続、OneUptime のプール、ロック待ち、長時間トランザクション、テーブルの肥大化、トランザクション ID 年齢、ディスクとレプリケーションスロット、リードレプリカ、プーラー、PostgreSQL の TLS 証明書。
- [Valkey のヘルス](#valkey-のヘルス): 退避ポリシー、メモリ、接続、ディスクへの保存。
- [ClickHouse のヘルス](#clickhouse-のヘルス): 拒否された挿入、ミューテーション、パーツ、ディスク、スキーマ。
- [テレメトリと時刻](#テレメトリと時刻): 拒否されたテレメトリと、合わない時計。
- [プローブ](#プローブ): バッチ、ping、合成モニターのブラウザー、レプリカ。
- [アドレスと証明書](#アドレスと証明書): 訪問者のアドレス、ライブ更新、OneUptime の前段にあるプロキシ、TLS、独自の認証局。
- [設定、ライセンス、メッセージング](#設定ライセンスメッセージング): 環境変数、起動時のマイグレーション、マスター管理者の二要素認証、Enterprise ライセンス、メッセージングとカスタムチャネル、Slack と Microsoft Teams。
- [ホストとクラスターから見たもの](#ホストとクラスターから見たもの): スケジュールされた doctor がサーバーやクラスターで見つけたものと、そのレポートが途絶えたとき。
- [実行できなかったチェック](#実行できなかったチェック): OneUptime が確認対象を読み取れなかったとき。
- [専用のガイドがある検出結果](#専用のガイドがある検出結果): マイグレーションとアップグレード、バックグラウンドジョブとスケジュールされたジョブ、プロセスとリリース、ClickHouse が拒否した挿入と保持期間、シークレット、ハートビート、ネットワーク、Twilio のコールバック、アップデート。
:::

## 始める前に

Docker Compose のコマンドは、サーバー上の OneUptime をインストールしたフォルダーで実行します。Kubernetes のコマンドは、[Kubernetes と Helm](/docs/installation/kubernetes) と同じくリリース名 `my-oneuptime` を使います: 自分のリリース名に置き換え、OneUptime が kubectl の現在の名前空間で動いていない場合は、それぞれに `-n <namespace>` を付けてください。これらのコマンドは、OneUptime に付属する PostgreSQL、ClickHouse、Valkey に接続します。独自のものを使っている場合は、同じクエリを自分のクライアントで実行してください。

:::tabs
@tab Docker Compose
```bash
# What OneUptime says is wrong, with each fix
npm run doctor

# The containers, and the last lines of one's log
npm run ps
npm run logs -- app
```
@tab スタンドアロン・クイックスタート
```bash
# What OneUptime says is wrong, with each fix
docker compose -f compose.quickstart.yml run --rm doctor

# The containers, and the last lines of one's log
docker compose -f compose.quickstart.yml ps
docker compose -f compose.quickstart.yml logs --tail=200 app
```

これらは `compose.quickstart.yml` の隣で実行します。doctor は OneUptime 自身のイメージで動くため、リポジトリも Node.js も必要ありません。詳しくは [スタンドアロン・クイックスタート](/docs/installation/docker-compose#スタンドアロンクイックスタートクローン不要nodejs-不要) を参照してください。
@tab Kubernetes
```bash
# What OneUptime says is wrong, with each fix
helm test my-oneuptime --logs

# The pods, and the last lines of one's log
kubectl get pods
kubectl logs deploy/my-oneuptime-app --tail=200
```

`diagnose.sh` も同じものを出力し、さらにポッド、ボリューム、ingress も確認します: [トラブルシューティング](/docs/installation/kubernetes#トラブルシューティング) を参照してください。
:::

## 応答しないデータストア

### PostgreSQL が応答しない

PostgreSQL には、プロジェクト、モニター、インシデント、ステータスページ、ユーザーが入っています。応答しない間、OneUptime は何も読み取ることも保存することもできません。よくある原因は、可能性の高い順に: コンテナーやポッドが止まったか再起動を繰り返している、ディスクがいっぱい、OneUptime が接続に使うパスワードが PostgreSQL のものと違う、メモリ不足、すべての接続が使われている、です。

検出結果が PostgreSQL のディスクがいっぱいだと示す場合は、[PostgreSQL のディスク](#postgresql-のディスク) を参照してください。PostgreSQL は応答しているが OneUptime のプールが満杯だと示す場合、PostgreSQL は動いています: [PostgreSQL の接続プール](#postgresql-の接続プール) を参照してください。

:::tabs
@tab Docker Compose
動いているかを確認し、止まった理由を読みます:

```bash
npm run ps
npm run logs -- postgres
df -h
```

ディスクがいっぱいの場合: サーバーの空き容量を増やしてから、`npm start` を実行します。ログに `password authentication failed` がある場合: `config.env` の `DATABASE_PASSWORD` を PostgreSQL の作成時のパスワードに戻してから、`npm start` を実行します。それ以外の場合は、`npm start` を実行してもう一度起動します。
@tab Kubernetes
動いているかを確認し、止まった理由を読みます:

```bash
kubectl get pod my-oneuptime-postgresql-0
kubectl describe pod my-oneuptime-postgresql-0
kubectl logs my-oneuptime-postgresql-0 -c postgresql --previous --tail=200
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
```

`kubectl describe` に `OOMKilled` がある場合: Helm の values で `postgresql.primary.resources.limits.memory` を引き上げます。ディスクがいっぱいの場合: `postgresql.primary.persistence.size` を引き上げます。その後 `helm upgrade` を実行します。独自の PostgreSQL (`externalPostgres`) では、それが動いていて、このクラスターから到達できることを確認してください。
:::

### ClickHouse が応答しない

ClickHouse には、ログ、メトリクス、トレース、モニターの結果が入っています。応答しない間は、どれも保存されません。ログ、メトリクス、トレースのモニターは応答を待ちます。ほかのすべてのモニター、インシデント、オンコールの呼び出しは動き続けます。OneUptime はこれがなくても起動し、応答し始めるとすぐに使います。よくある原因: コンテナーやポッドが止まった、ディスクがいっぱい、メモリ不足です。

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- clickhouse
df -h
```

ディスクがいっぱいの場合: サーバーの空き容量を増やし、OneUptime のヘルスの **ClickHouse** ページで自動削除をオンにしてから、`npm start` を実行します。
@tab Kubernetes
```bash
kubectl get pod my-oneuptime-clickhouse-shard0-0
kubectl describe pod my-oneuptime-clickhouse-shard0-0
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --previous --tail=200
```

`kubectl describe` に `OOMKilled` がある場合: `clickhouse.resources.limits.memory` を引き上げます。ディスクがいっぱいの場合: `clickhouse.persistence.size` を引き上げます。その後 `helm upgrade` を実行します。
:::

### Valkey が応答しない

Valkey は、OneUptime のキャッシュ、レート制限のカウンター、ロックを保持し、ライブ更新を伝えます。応答しない間は、ライブ更新が止まり、試行回数を数えられないため誰もサインインできません。モニター、オンコールの呼び出し、そのほかのバックグラウンドジョブは動き続けます。OneUptime はこれがなくても起動し、応答し始めるとすぐに使います。よくある原因: コンテナーやポッドが止まった、メモリ不足、OneUptime が接続に使うパスワードが Valkey のものと違う、です。

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

Valkey が動いていれば、最後のコマンドは `PONG` を返します。`npm start` を実行してもう一度起動します。独自の Valkey を使っている場合は、`config.env` の `VALKEY_HOST` がそれを指していること、サーバーから到達できることを確認してください。
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

`kubectl describe pod` に `OOMKilled` がある場合: `valkey.master.resources.limits.memory` を引き上げてから、`helm upgrade` を実行します。
:::

## PostgreSQL のヘルス

### PostgreSQL 接続数

PostgreSQL が `max_connections` に近づいています。すべての接続が使われると、新しい接続を拒否し、リクエストとバックグラウンドジョブが失敗します。

OneUptime のヘルスは、すべての接続を OneUptime のロールが開ける数と比べて数え、検出結果、 **ヘルス > 容量** とそのメール、停止の通知のすべてで、同じ一つのルールで判定します。80% からは確認する価値があります: 容量のページは上限に近いと示し、マスター管理者にメールを送ります。90% からは直すべきものです: 容量のメールはクリティカルと示され、停止の通知が送られます。接続数が 80% を下回ると、通知は終わったと伝えます。

:::tabs
@tab Docker Compose
接続を保持しているものを確認します:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

PgBouncer を動かします: `config.env` に `DATABASE_HOST=pgbouncer` と `DATABASE_PORT=6432` を設定して、`docker-compose.scale.yml` の `pgbouncer` プロファイルを起動します。または、`config.env` の `POSTGRES_MAX_CONNECTIONS` を引き上げます。その後 `npm start` を実行します。
@tab Kubernetes
接続を保持しているものを確認します:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Helm の values で `pgbouncer.enabled: true` を設定します。または、PostgreSQL の `max_connections` を引き上げ、各ポッドが開く接続数である `deployment.databaseMaxOpenConnections` を下げます。その後 `helm upgrade` を実行します。
:::

### PostgreSQL の接続プール

OneUptime の各プロセスは、PostgreSQL への接続を決まった数まで開きます。これがプールで、既定では 50 です。確認の開始時にも終了時にもプールは満杯で、クエリは接続を待っていました。待ちすぎたクエリは失敗します。よくある原因は、接続を保持したままの遅いクエリやブロックされたクエリです: **PostgreSQL のロック待ち** と **PostgreSQL の長時間トランザクション** が妨げになっているセッションを示すので、まずそれらを直してください。あるプロセスのクエリが失敗するまで待つ場合、その **PostgreSQL** の検出結果は PostgreSQL は応答しているがプールが満杯だと示し、この直し方はそれにも当てはまります。

:::tabs
@tab Docker Compose
どのコンテナーがどの状態で接続を保持しているか、そして最も長く実行されているクエリを確認します:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

OneUptime にもっと接続が必要な場合は、すべてのコンテナーのプールが PostgreSQL の `max_connections` (`POSTGRES_MAX_CONNECTIONS`) に収まるようにしながら、`config.env` の `DATABASE_MAX_OPEN_CONNECTIONS` を既定の 50 より大きくします。その後 `npm start` を実行します。
@tab Kubernetes
どのポッドがどの状態で接続を保持しているか、そして最も長く実行されているクエリを確認します:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

OneUptime にもっと接続が必要な場合は、すべてのポッドのプールが PostgreSQL の `max_connections` に収まるようにしながら、Helm の values の `deployment.databaseMaxOpenConnections`、またはコンポーネント独自の `databaseMaxOpenConnections` を引き上げます。その後 `helm upgrade` を実行します。
:::

### PostgreSQL のロック待ち

クエリが、ほかのクエリが保持しているロックを待っています。同じ行を必要とするリクエストやバックグラウンドジョブも一緒に待ちます。よくある原因は、一つの長いトランザクションか、止まったプロセスが実行したまま残したクエリです。

OneUptime のヘルスの **PostgreSQL** ページは、どのエディションでも **ロック待ち** の下にそれらを一覧表示します: 待っている各クエリ、そのロックを保持しているクエリ、そしてそれを終わらせるステートメントです。下のように `psql` で実行します: 一つ目はクエリをキャンセルし、二つ目はその接続を終了して、開いたままのトランザクションも終わらせます。

:::tabs
@tab Docker Compose
待っている各クエリ、それをブロックしているクエリ、待っている時間を一覧表示します:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

ブロックしているクエリを、その `blocking_pid` で、まず穏やかに終わらせます:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
待っている各クエリ、それをブロックしているクエリ、待っている時間を一覧表示します:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

ブロックしているクエリを、その `blocking_pid` で、まず穏やかに終わらせます:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL の長時間トランザクション

トランザクションが一時間より長く開いているため、vacuum はそれからまだ見える可能性のある行を削除できません: テーブルとそのインデックスが大きくなり、クエリが遅くなります。OneUptime 自身のセッションは、それほど長くトランザクションを開いたままにはできません。データベースのほかのクライアントはできます: `BEGIN` の後に開いたままの `psql`、長い `pg_dump`、レポートツール、誰もコミットしなかったプリペアドトランザクション、またはスタンバイやコンシューマーが遅れたレプリケーションスロットです。検出結果はそれがどれかを示します: プロセス ID を伴うセッション、gid を伴うプリペアドトランザクション、またはレプリケーションスロットです。6 時間を過ぎるか、vacuum を 1 億を超えるトランザクション ID 分遅らせると、直すべきものになります。バックアップや復元は、止まっていない限り終わるまで待ってください。また、OneUptime のマイグレーションを実行しているセッションは決して終了しないでください: 途中で終了したマイグレーションは、次の起動で最初からやり直します。

:::tabs
@tab Docker Compose
最も長く開いているトランザクションと、プリペアドトランザクションを一覧表示します:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

検出結果が示すセッションをそのプロセス ID で終了します。そのトランザクションはロールバックされます。プリペアドトランザクションは、それを準備したアプリケーションと同じように、その gid でコミットまたはロールバックします:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

スタンバイやコンシューマーがなくなったレプリケーションスロットは、[PostgreSQL のレプリケーションスロット](#postgresql-のレプリケーションスロット) のとおりに削除します。
@tab Kubernetes
最も長く開いているトランザクションと、プリペアドトランザクションを一覧表示します:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

検出結果が示すセッションをそのプロセス ID で終了します。そのトランザクションはロールバックされます。プリペアドトランザクションは、それを準備したアプリケーションと同じように、その gid でコミットまたはロールバックします:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

スタンバイやコンシューマーがなくなったレプリケーションスロットは、[PostgreSQL のレプリケーションスロット](#postgresql-のレプリケーションスロット) のとおりに削除します。
:::

### PostgreSQL のテーブルの肥大化

テーブルに百万を超える不要な行があり、それが有効な行の五分の一を超え、vacuum が一日掃除していません。不要な行は、vacuum が削除するまで更新や削除が残していくものです: それまで、テーブルとそのインデックスは大きくなり、それを読むクエリは遅くなります。何かが vacuum を妨げている場合は、検出結果がそれを示します: vacuum はまだ保持されている行を削除できないため、[PostgreSQL の長時間トランザクション](#postgresql-の長時間トランザクション) のとおり、まずそれを終わらせてください。

:::tabs
@tab Docker Compose
不要な行が最も多いテーブル、それぞれが最後に vacuum された日時、autovacuum がオンかどうかを確認します:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

検出結果が示すテーブルを vacuum します:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

再び起きる場合は、PostgreSQL とそのテーブルで autovacuum がオンになっているか確認してください。
@tab Kubernetes
不要な行が最も多いテーブル、それぞれが最後に vacuum された日時、autovacuum がオンかどうかを確認します:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

検出結果が示すテーブルを vacuum します:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

再び起きる場合は、PostgreSQL とそのテーブルで autovacuum がオンになっているか確認してください。
:::

### PostgreSQL トランザクション ID 年齢

PostgreSQL はトランザクションに番号を付け、番号が尽きる前に古い行を凍結する必要があります。autovacuum が追いつかないと、最も古いトランザクション ID が上限に向かって増え、上限に達すると PostgreSQL はデータを守るために書き込みの受け付けを止めます。よくある原因: autovacuum がオフか遅すぎる、または長い間開いたままのトランザクションが行の凍結を妨げている、です。

:::tabs
@tab Docker Compose
各データベースの年齢、最も古いテーブル、開いたままのトランザクションを確認します:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

何時間も開いているトランザクションを `pg_terminate_backend(<pid>)` で終了し、最も古いテーブルを凍結します:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
各データベースの年齢、最も古いテーブル、開いたままのトランザクションを確認します:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

何時間も開いているトランザクションを `pg_terminate_backend(<pid>)` で終了し、最も古いテーブルを凍結します:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL のディスク

PostgreSQL のボリュームがいっぱいになりつつあるか、ディスクがいっぱいのために PostgreSQL が書き込みを拒否しました。すべてのインシデント、アラート、モニターの状態の変化、オンコールのイベントは PostgreSQL に保存されます。ディスクがいっぱいになると、PostgreSQL はすべての書き込みを拒否し、WAL を書けなくなると停止します: OneUptime もそれとともに止まります。OneUptime は、すべてのデータベースと WAL をボリュームのサイズと比べて数えます: 使用率 80% からは確認する価値があり、90% からは直すべきものです。**ヘルス > 容量** もマスター管理者にメールを送ります。拒否された書き込みは、どのインストールでも、最後の拒否から 10 分間報告されます。何も使っていないレプリケーションスロットがボリュームに WAL を残している場合は、検出結果がそれを示します: [PostgreSQL のレプリケーションスロット](#postgresql-のレプリケーションスロット) を参照してください。

:::tabs
@tab Docker Compose
同梱の PostgreSQL は、データをサーバー自身のディスク上の `postgres` ボリュームに保持し、そのディスクは **ClickHouseディスク** の検出結果がすでに見ています。ディスクがどれだけ埋まっていて、何が場所を取っているかを確認します:

```bash
df -h
echo "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY pg_database_size(datname) DESC; SELECT pg_size_pretty(sum(size)) AS wal FROM pg_ls_waldir();" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

サーバーのディスクの空き容量を増やすか、ディスクを拡張します。PostgreSQL が専用のディスクを持つ場合は、OneUptime がどれだけ埋まっているかを示せるよう、`config.env` で `POSTGRES_VOLUME_SIZE_BYTES` をそのサイズ (`500G`、`500Gi`、またはバイト数) に設定して `npm start` を実行します。ディスクを拡張したら、もう一度設定してください。
@tab Kubernetes
チャートは、PostgreSQL のボリュームのサイズを OneUptime に伝えます: `postgresql.primary.persistence.size` (既定で 25Gi)、または CloudNativePG では `postgresOperator.cnpg.persistence.size` です。独自の PostgreSQL では、`externalPostgres.volumeSize` をそのディスクのサイズに設定します。ボリュームがどれだけ埋まっているか、そしてその StorageClass で拡張できるかを確認します:

```bash
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

Helm の values でサイズを引き上げて `helm upgrade` を実行します: StorageClass がボリュームの拡張を許可していれば、ボリュームはその場で拡張されます。独自の PostgreSQL のディスクは、それが動いている場所で拡張してから、`externalPostgres.volumeSize` を新しいサイズに設定します。

k3s が使う `local-path` や、`hostPath`、NFS などのストレージは、ボリュームをそのサイズに制限しません。その場合、上の `df` はその下にあるディスクを示し、検出結果の計算よりも多くの空きがあります。Helm の values の `extraEnv` でそのディスクのサイズを OneUptime に伝えて `helm upgrade` を実行し、ディスクを拡張したらもう一度設定してください:

```yaml title="values.yaml"
extraEnv:
  - name: POSTGRES_VOLUME_SIZE_BYTES
    value: 2Ti
```

ClickHouse もそのディスクにデータを保持している場合は、**ClickHouseディスク** の検出結果がディスク全体を見ています。
:::

### PostgreSQL のレプリケーションスロット

レプリケーションスロットは、そのスタンバイやコンシューマーがまだ受け取っていないすべての WAL セグメントを保持します。削除されたスタンバイや、止まったバックアップツールや変更データキャプチャツールのように、スロットを何も使わなくなると、スロットはそれらをずっと保持し、PostgreSQL のディスクがいっぱいになります。検出結果は、何も使っていないのに 1 GB を超える WAL を保持しているスロットを示し、10 GB またはボリュームの五分の一を超えると直すべきものとします。何もそれを必要としなくなったときだけ削除してください。スタンバイやツールがまだ必要としている場合は、それを復帰させて追いつかせます。

:::tabs
@tab Docker Compose
スロット、それぞれを何かが使っているか、それぞれが保持している WAL を一覧表示します:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

検出結果が示すスロットを削除します:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
スロット、それぞれを何かが使っているか、それぞれが保持している WAL を一覧表示します:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

検出結果が示すスロットを削除します:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

独自の PostgreSQL では、同じステートメントを自分のクライアントで実行します。
:::

### PostgreSQL リードレプリカ

OneUptime は読み取り専用のクエリをリードレプリカに送りますが、レプリカが応答しないため、代わりにプライマリに送られています。失われるものはありませんが、プライマリがすべての処理を行います。

:::tabs
@tab Docker Compose
`config.env` の `DATABASE_READ_REPLICA_HOST` と `DATABASE_READ_REPLICA_PORT` がレプリカを指定します。それらの値と、アプリがレプリカに到達できなかった理由を確認します:

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs -- app | grep -i replica
```

レプリカを起動するか、そのアドレスを直してから、`npm start` を実行します。使うのをやめるには、`DATABASE_READ_REPLICA_HOST` を空にして `npm start` を実行します。
@tab Kubernetes
CloudNativePG では、`postgresOperator.cnpg.instances` が 1 より大きいと、チャートは OneUptime をその読み取り専用の Service に向けます。独自の PostgreSQL では、`externalPostgres.readReplica.host` と `externalPostgres.readReplica.port` がレプリカを指定します。レプリカが動いているかを確認します:

```bash
kubectl get pods -l cnpg.io/cluster
kubectl logs deploy/my-oneuptime-app --tail=200 | grep -i replica
```

レプリカを起動するか、そのアドレスを直してから、`helm upgrade` を実行します。使うのをやめるには、`postgresOperator.cnpg.readReplica.enabled: false` を設定するか、`externalPostgres.readReplica.host` を空にします。
:::

### PostgreSQL セッション設定

`DATABASE_LOCK_TIMEOUT_MS` と `DATABASE_DISABLE_JIT` が設定されていると、OneUptime は接続時に PostgreSQL に `lock_timeout` と `jit=off` を求めます。PostgreSQL の前にある独自の PgBouncer などのコネクションプーラーがそれらを落としたため、クエリがロックを際限なく待つことがあります。

:::tabs
@tab Docker Compose
自分のクライアントでプーラー経由で接続し、`SHOW lock_timeout; SHOW jit;` を実行して、セッションが何を受け取るかを確認します。プーラーが何を落としてもすべてのセッションがそれらを持つよう、データベースに設定します:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

または、PgBouncer の設定で `ignore_startup_parameters` に `options` を追加します。
@tab Kubernetes
チャート自身の PgBouncer はすでにそれらを渡しており (`pgbouncer.ignoreStartupParameters`)、チャートの PostgreSQL には `lock_timeout` が設定されています。独自のプーラーや PostgreSQL では、データベースに設定します:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

外部の PostgreSQL では、同じステートメントを自分のクライアントで実行します。
:::

### PostgreSQL の TLS 証明書

OneUptime は、PostgreSQL の証明書を確認せずに TLS で PostgreSQL に接続しています。接続は暗号化されていますが、間に入り込める人はデータベースになりすまし、OneUptime が送るものを読めます。証明書を確認するようにすると、OneUptime は、指定した CA (指定がなければ公開 CA) が接続先のホストに対して署名した場合にだけ接続します。

:::tabs
@tab Docker Compose
`config.env` が何を求めているかを確認します:

```bash
grep -E '^DATABASE_SSL_(ENABLED|REJECT_UNAUTHORIZED|CA)=' config.env
```

`DATABASE_SSL_REJECT_UNAUTHORIZED=true` を設定し、公開 CA が署名したのでなければ、PostgreSQL の証明書に署名した CA を `DATABASE_SSL_CA` に入れて、`npm start` を実行します。証明書が確認を通らない場合、OneUptime は接続せず、アプリのログにその理由が示されます:

```bash
npm run logs -- app | grep "TLS failed"
```
@tab Kubernetes
values からアプリが何を受け取っているかを確認します:

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

`externalPostgres.ssl.verify: true` を設定し、公開 CA が署名したのでなければ、PostgreSQL の証明書に署名した CA を `externalPostgres.ssl.ca` に入れて、`helm upgrade` を実行します。証明書が確認を通らない場合、OneUptime は接続せず、アプリと migrate Job のログにその理由が示されます:

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS failed"
```
:::

## Valkey のヘルス

### Valkey の退避ポリシー

Valkey は、`maxmemory-policy` が `noeviction` でないとき、空きを作るためにキーを削除します。OneUptime のロックとカウンターは Valkey にあるため、ロックやカウンターが何の知らせもなく削除されることがあります。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli CONFIG GET maxmemory-policy'
```

OneUptime 自身の Valkey は `noeviction` で起動します。独自の Valkey では、その設定で `maxmemory-policy noeviction` を設定します。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli CONFIG GET maxmemory-policy
```

チャートの Valkey は `noeviction` で起動します: `valkey.commonConfiguration` を設定する場合も、それを残してください。独自の Valkey やマネージドの Valkey では、そこで `maxmemory-policy noeviction` を設定します。
:::

### Valkey メモリ

Valkey が `maxmemory` に近づいているか、`maxmemory` が設定されていません。いっぱいになると書き込みを拒否します: 誰もサインインできなくなり、テレメトリも拒否されます。

OneUptime のヘルスは、検出結果、 **ヘルス > 容量** とそのメール、停止の通知のすべてで、これを同じ一つのルールで判定します。`maxmemory` の 70% からは確認する価値があります: 容量のページは上限に近いと示し、マスター管理者にメールを送ります。85% からは直すべきものです: OneUptime はそこでテレメトリを拒否し (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`。これをより低く設定した場合は、その値から直すべきものになります)、容量のメールはクリティカルと示され、停止の通知が送られます。Valkey が 70% を下回ると、通知は終わったと伝えます。`maxmemory` のない Valkey も確認する価値があります: サーバーのメモリがなくなるまで大きくなり、その後強制終了されます。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

`config.env` の `VALKEY_MAX_MEMORY` (空なら `2gb`) を引き上げてから、`npm start` を実行します。OneUptime はそこにテレメトリもバックグラウンドジョブも保持しません。同じ Valkey を使う別のプログラムなど、何がメモリを埋めているのかを調べてください。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

`valkey.master.resources.limits.memory` を引き上げる (Valkey の `maxmemory` はその一部です) か、`valkey.maxmemory` を設定します。その後 `helm upgrade` を実行します。
:::

### Valkey キー退避

Valkey が空きを作るためにキーを削除し、それとともにレート制限のカウンター、ロック、キャッシュされたデータが失われました。退避ポリシーが `noeviction` でなく、メモリがいっぱいのときに起きます。[Valkey の退避ポリシー](#valkey-の退避ポリシー) と [Valkey メモリ](#valkey-メモリ) のとおり、両方を直してください。

Valkey は、起動した時点から退避したキーを数えます。OneUptime のヘルスは、直近 30 分間に退避された数を、起動以降の数とともに示します: 数分ごとに Valkey のカウンターの読み取り値を Valkey に保存し、それらを比べます。最後の退避から 30 分たつと、Valkey を再起動しなくても検出結果は消え、停止の通知も終わります。以前の読み取り値がない場合、起動から一時間未満の Valkey の数は最近のものとして数えます。それより長く動いている Valkey の数は、いつ起きたかを OneUptime が判断できないため、示しません。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep evicted_keys
```
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep evicted_keys
```
:::

### Valkey 拒否された接続

Valkey が `maxclients` に達したため、接続を拒否しました。アプリとワーカーの各接続が数えられます。

退避されたキーと同じように、OneUptime のヘルスは直近 30 分間に拒否された数を示し、最後の拒否から 30 分たつと検出結果は消えます。その間に 100 件からは直すべきものです。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO clients' | grep -E 'connected_clients|maxclients'
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep rejected_connections
```

`app` と `worker` のコンテナーを減らすか、独自の Valkey の設定で `maxclients` を引き上げます。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO clients | grep -E 'connected_clients|maxclients'
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep rejected_connections
```

アプリ、ワーカー、テレメトリライターがスケールする最大のレプリカ数を下げるか、`valkey.commonConfiguration` で `maxclients` を引き上げてから、`helm upgrade` を実行します。
:::

### Valkey 永続化

Valkey がディスクに書き込めませんでした。書き込めるようになるまで、すべての書き込みを `MISCONF` エラーで拒否することがあります。よくある原因: ディスクがいっぱい、書き込めないボリューム、fork を許可しないホスト、です。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep -E 'status|last_bgsave|aof_last'
npm run logs -- valkey
df -h
```

サーバーの空き容量を増やします。ログに fork の失敗がある場合は、ホストで `sysctl` を使って `vm.overcommit_memory = 1` を設定します。その後 `npm start` を実行します。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep -E 'status|last_bgsave|aof_last'
kubectl logs my-oneuptime-valkey-0 -c valkey --tail=200
```

ボリュームがいっぱいの場合: `valkey.master.persistence.size` を引き上げてから、`helm upgrade` を実行します。
:::

### Valkey が再起動しました

Valkey がこの 1 日の間に再起動しました。コンテナーまたはポッドが再起動された、メモリのために強制終了された、別のノードに移された、あるいはサーバーが再起動したかのいずれかです。既定では Valkey はディスクに何も残さないため、空の状態で戻ります。OneUptime のキューは PostgreSQL にあるため、キュー内のジョブは失われません。Valkey が保持していたキャッシュ、レート制限のカウンター、ロックは、OneUptime が動作しながら作り直します。そのため、対処は再起動した理由を調べることです。

Valkey は保持しているデータを再起動後も残せますが、代償があります。すべての変更を、毎秒同期される追記専用ファイルとしてディスクに書き込むため、ディスク容量を使い、遅いディスクではレイテンシが少し増えます。Kubernetes では、ファイルを書き直す余地を残すため、メモリ制限も低く設定されます。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs -- valkey
```

Valkey が保持しているデータを再起動後も残すには、`config.env` で `VALKEY_APPEND_ONLY=yes` を設定し、`npm start` を実行します。これを有効にするために Valkey は一度再起動し、その再起動ではデータは残りません。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

Valkey が保持しているデータを再起動後も残すには、高速なディスクで `valkey.master.persistence.enabled: true` を設定し、`helm upgrade` を実行します。Kubernetes ではアップグレードで Valkey の StatefulSet にボリュームを追加できないため、その前に、ポッドを動かしたまま StatefulSet を削除します: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`。
:::

## ClickHouse のヘルス

### ClickHouse 挿入バックプレッシャー

ClickHouse が挿入を拒否しているため、OneUptime はテレメトリを保留し、ワーカーは待っています。よくある原因: ディスクがほぼいっぱい、マージが遅れている ([ClickHouse アクティブパーツ](#clickhouse-アクティブパーツ))、または同時に実行される挿入が多すぎる、です。

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```

ディスクの空き容量を増やしてから、同時に実行される挿入が減るよう `config.env` の `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` を下げ、`npm start` を実行します。
@tab Kubernetes
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

ディスクがほぼいっぱいの場合は `clickhouse.persistence.size` を引き上げ、同時に実行される挿入が減るよう `app.telemetryFanInMaxConcurrentInserts` (`worker.enabled` の場合は `worker.telemetryFanInMaxConcurrentInserts` も) を下げます。その後 `helm upgrade` を実行します。
:::

OneUptime のヘルスの **ClickHouse** ページでは、**ClickHouse の容量** にディスクと各テーブルが保持するものが表示され、**ミューテーションとマージ** に実行中のマージと、挿入とマージを制限する設定が表示されます。

### ClickHouse ミューテーション

ClickHouse がミューテーションの実行に失敗しました: 保持期間と削除が使う `ALTER TABLE ... DELETE` と `UPDATE` のステートメントです。失敗したミューテーションは再試行され、そのテーブルで後に続くミューテーションを止めます。

OneUptime のヘルスの **ClickHouse** ページは、どのエディションでも **ミューテーションとマージ** の下にそれらを一覧表示します: ClickHouse がまだ終えていない各ミューテーション、それぞれが失敗した理由、そしてそれを止めるステートメントです。失敗の原因 (多くはディスクがいっぱいなこと) を直してください。成功し得ないミューテーションを止めるには、下のように `clickhouse-client` でそのステートメントを実行します。

:::tabs
@tab Docker Compose
失敗したミューテーションを、それぞれが失敗した理由とともに一覧表示します:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

`latest_fail_reason` が示すもの (多くはディスクがいっぱいなこと) を直します。成功し得ないミューテーションを止めるには、ページに表示されるステートメントを引用符の間に入れます:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
失敗したミューテーションを、それぞれが失敗した理由とともに一覧表示します:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

`latest_fail_reason` が示すもの (多くはディスクがいっぱいなこと) を直します。成功し得ないミューテーションを止めるには、ページに表示されるステートメントを引用符の間に入れます:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
:::

### ClickHouse アクティブパーツ

挿入のたびにパーツが一つ書き込まれ、ClickHouse はバックグラウンドでパーツをマージします。アクティブなパーツが多すぎるパーティションは、マージが遅れていることを意味します。300 に達すると、ClickHouse はそのパーティションへの挿入を拒否します。よくある原因: 小さな挿入が多い、または ClickHouse にマージのための CPU やディスクの速度が足りない、です。

:::tabs
@tab Docker Compose
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime はすでにテレメトリの挿入をまとめています。まとまりをより大きく、より少なくします: `config.env` で `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS=1` を設定してから、`npm start` を実行します。挿入は 1 つずつ順に行われ、それぞれがその間に届いた分を含み、新しいテレメトリは 1、2 秒遅れて表示されます。それでもマージが遅れる場合は、サーバーに CPU を増やします。
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime はすでにテレメトリの挿入をまとめています。テレメトリを受け取るポッドが 1 つだけの場合は、まとまりをより大きく、より少なくします: `app.telemetryFanInMaxConcurrentInserts` を `1` に設定します (`worker.enabled` の場合は `worker` の下の同じ値も)。挿入は 1 つずつ順に行われ、それぞれがその間に届いた分を含み、新しいテレメトリは 1、2 秒遅れて表示されます。このようなポッドが複数ある場合は `4` のままにします: ClickHouse がそれらの挿入を自分でまとめるため、値を下げるとパーツがかえって増えることがあります。`clickhouse.resources` で ClickHouse に CPU を増やします。その後 `helm upgrade` を実行します。
:::

### ClickHouseディスク

ClickHouse のディスクがいっぱいになりつつあります。いっぱいになると、ClickHouse はテレメトリの保存を止めます。

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
df -h
```

サーバーのディスクの容量を増やすか、OneUptime が保持する量を減らします: OneUptime のヘルスの **ClickHouse** ページの **ClickHouse の容量ポリシー** で自動削除をオンにし、最も多く送るプロジェクトの保持期間を短くします。
@tab Kubernetes
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl get pvc
```

`clickhouse.persistence.size` を引き上げて `helm upgrade` を実行します: ストレージクラスが許可していれば、チャートはボリュームをその場で拡張します。または、OneUptime のヘルスの **ClickHouse** ページの **ClickHouse の容量ポリシー** で自動削除をオンにします。
:::

まもなくいっぱいになると予測されたディスクも、直し方は同じです: OneUptime がどう予測するかは [いっぱいになる時期](/docs/self-hosted/clickhouse-disk#いっぱいになる時期) にあります。

### ClickHouse のスキーマ

アップグレードのたびに、ClickHouse のテーブルはリリースのモデルと同期されます。同期は追加だけを行います: モデルと型が異なる列はそのまま残り、作成できないマテリアライズドビューは除外されるため、そのビューが埋めるテレメトリは埋まらなくなります。OneUptime のヘルスの **マイグレーション** ページには、直近の同期でできなかったことが一覧表示されます。リリースのデータマイグレーションがそれを変えることもあります。それも残っていない場合は、そのページの一覧を添えて OneUptime の GitHub に issue を作成してください: 列の変更やビューの再構築は、データマイグレーションの役目です。

:::tabs
@tab Docker Compose
OneUptime は起動時にスキーマを同期します。同期のログと、ClickHouse での列の型を読みます:

```bash
npm run logs -- app | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
チャートの migrate Job は、`helm upgrade` のたびに一度スキーマを同期します。同期のログと、ClickHouse での列の型を読みます:

```bash
kubectl logs -l app=my-oneuptime-migrate --tail=-1 | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

`migrate.enabled: false` の場合は、アプリのポッドが起動時に同期します: 代わりに `kubectl logs deploy/my-oneuptime-app --tail=2000` を読みます。
:::

### 保存されなかった監査ログのエントリ

ワーカーは各監査ログのエントリを ClickHouse に保存し、ClickHouse が拒否すると約一日再試行します。検出結果は、少なくとも何件のエントリがまだ保存されていないかを示します: 監査ログのキューは、それらを持つジョブ (最新の 10,000 件のジョブ) を、マスター管理者が再試行するか破棄するまで保持し、エントリはほかのどこにも保存されません。まず、ディスクに空きがないなど、ClickHouse が挿入を拒否する理由を突き止めてください: [ClickHouse がテレメトリを拒否するとき](/docs/self-hosted/clickhouse-disk#clickhouse-がテレメトリを拒否するとき) を参照してください。受け付けるようになったら、Admin Dashboard の **OneUptime のヘルス** の最初のページで、この検出結果の下の **再試行** を選びます。**破棄** は、それらを完全に削除します。[監査ログのエントリを保存できなかったとき](/docs/self-hosted/architecture#監査ログのエントリを保存できなかったとき) を参照してください。

:::tabs
@tab Docker Compose
`npm run doctor` は、保存されるか破棄されるまで、保存されていないエントリの数を示します:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` は、保存されるか破棄されるまで、保存されていないエントリの数を示します:

```bash
helm test my-oneuptime --logs
```
:::

## テレメトリと時刻

### テレメトリの拒否

OneUptime は、処理が追いつかないテレメトリを拒否し、送信元に後で再試行するよう伝えます。Valkey がメモリの `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` を超えて使っている間は、すべてのプロジェクトのテレメトリを拒否します。テレメトリが ClickHouse を待つバッファーには独自の上限があります: [テレメトリバッファーがほぼ満杯](#テレメトリバッファーがほぼ満杯) を参照してください。どちらの場合も、モニターはチェックを続けます。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs -- app
```

すべてのプロジェクトの場合: `config.env` の `VALKEY_MAX_MEMORY` で Valkey のメモリを増やします。OneUptime はそこにテレメトリもバックグラウンドジョブも保持しません。同じ Valkey を使う別のプログラムなど、何がメモリを埋めているのかを調べてください。一つのプロジェクトの場合: その **取り込み予算** ページで予算を設定します。その後 `npm start` を実行します。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

すべてのプロジェクトの場合: `valkey.master.resources.limits.memory` を引き上げます。OneUptime はそこにテレメトリもバックグラウンドジョブも保持しません。同じ Valkey を使う別のプログラムなど、何がメモリを埋めているのかを調べてください。一つのプロジェクトの場合: その **取り込み予算** ページで予算を設定します。その後 `helm upgrade` を実行します。
:::

### テレメトリバッファーがほぼ満杯

テレメトリを受け取る OneUptime の各プロセスは、ClickHouse が保存するまで、テレメトリを自分のディスク上のバッファーに保持します。ClickHouse がテレメトリの到着より遅くしか保存できないと、バッファーは埋まっていきます: 85% に達するとプロセスはすべてのプロジェクトのテレメトリを拒否し、バッファーが再び 68% を下回るまで拒否を続けます。また半分まで埋まると、バッファーの半分以上を占めるプロジェクトのテレメトリを拒否します。送信元には後で再試行するよう伝えます。どちらの場合も、モニターはチェックを続けます。

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

まず ClickHouse を遅くしている原因を解消してください: 方法は [ClickHouse 挿入バックプレッシャー](#clickhouse-挿入バックプレッシャー) と [ClickHouseディスク](#clickhouseディスク) にあります。バッファーの大半を占めるプロジェクトの場合: その **取り込み予算** ページで予算を設定します。ClickHouse が追いつくまでバッファーにより多く保持させるには、`config.env` の `TELEMETRY_FANIN_MAX_PENDING_BYTES` を引き上げます: バッファーはディスク上でその 4 倍まで大きくなることがあります。その後 `npm start` を実行します。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

まず ClickHouse を遅くしている原因を解消してください: 方法は [ClickHouse 挿入バックプレッシャー](#clickhouse-挿入バックプレッシャー) と [ClickHouseディスク](#clickhouseディスク) にあります。バッファーの大半を占めるプロジェクトの場合: その **取り込み予算** ページで予算を設定します。app の各ポッドはそれぞれ自分のバッファーを持ちます: ClickHouse が追いつくまでバッファーにより多く保持させるには、`app.telemetryFanInMaxPendingBytes` を引き上げます。バッファーはポッドのディスク上でその 4 倍まで大きくなることがあります。その後 `helm upgrade` を実行します。
:::

### 時刻のずれ

OneUptime のアプリの時計と、データストアの時計がずれています。OneUptime は両方が書き込む時刻を比べるため、モニターやプローブが遅れている、またはオフラインのように見えることがあり、グラフからデータが抜けることがあります。時計がずれている場所ではどこでも、chrony や systemd-timesyncd で時刻同期をオンにしてください。

:::tabs
@tab Docker Compose
コンテナーはホストの時計を使います。サーバーで確認し、データストアがほかの場所で動いている場合はそのホストでも確認します:

```bash
timedatectl status
```

`System clock synchronized: no` の場合: 時刻同期をオンにします。たとえば `sudo timedatectl set-ntp true` です。
@tab Kubernetes
ポッドはそのノードの時計を使います。アプリと各データストアの時計を、手元の時計と比べます:

```bash
date -u
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- date -u
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- date -u
kubectl exec my-oneuptime-valkey-0 -c valkey -- date -u
```

時計がずれているすべてのノードで、またデータストアがクラスターの外で動いている場合はそのホストでも、時刻同期をオンにします。
:::

## プローブ

### プローブのバッチ設定

プローブが、それぞれ一度に少しのモニターしか取得しない監視ワーカーを多数動かしているため、必要よりはるかに頻繁に PostgreSQL に作業を求めています。それぞれがより多くのモニターを取得する少数のワーカーなら、より少ないクエリで同じ数をチェックできます。

:::tabs
@tab Docker Compose
`config.env` は OneUptime が動かす二つのプローブを設定します: `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT` を引き上げ (たとえば `50` に)、`GLOBAL_PROBE_1_MONITORING_WORKERS` を下げます。`GLOBAL_PROBE_2_` も同様です。その後 `npm start` を実行します。自分で動かすプローブは `PROBE_MONITOR_FETCH_LIMIT` と `PROBE_MONITORING_WORKERS` を使います。
@tab Kubernetes
Helm の values で `probes.<name>.monitorFetchLimit` を引き上げ (たとえば `50` に)、`probes.<name>.monitoringWorkers` を下げてから、`helm upgrade` を実行します。自分で動かすプローブは `PROBE_MONITOR_FETCH_LIMIT` と `PROBE_MONITORING_WORKERS` を使います。
:::

### プローブ ICMP ping

プローブがネイティブの ICMP ping を送れないため、ping モニターは代替手段に切り替わるか失敗します。プローブには `NET_RAW` ケーパビリティ、またはそのユーザーを含む `net.ipv4.ping_group_range` が必要です。

[プローブが ping するために必要なもの](/docs/probe/custom-probe#プローブが-ping-するために必要なもの) を参照してください。

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```

OneUptime のプローブ `probe-1` と `probe-2` には `NET_RAW` が与えられています。検出内容に `no-new-privileges` とある場合は、Compose ファイルがプローブのイメージより古くなっています: `npm run update` を実行すると、両方が同じリリースになります。自分で動かすプローブでは: その `docker run` に `--cap-add NET_RAW` を、またはその Compose サービスに `cap_add: [NET_RAW]` を追加します。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

チャートはプローブのポッドの sysctl `net.ipv4.ping_group_range` を `0 2147483647` に設定します。そのため、`NET_RAW` ケーパビリティがなくても ping を送れます。それでもプローブが ping を送れない場合は、Helm の値の `probes.<name>.podSecurityContext.sysctls` にこの sysctl を追加してください。そこに設定したリストはチャートのリストに置き換わります。
:::

### プローブ シンセティックブラウザ

`browser-runner` が応答しないため、プローブは合成モニターのブラウザーチェックを実行できません。ブラウザーはプローブの隣の 2 つ目のコンテナーで動きます。検出結果にはプローブが見つけた理由が示されます。ほかにチェックするプローブがない合成モニターは、応答があるまでチェックされません。

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- browser-runner
```

`npm start` は `probe-1` の隣に `browser-runner` を起動します。一覧にない場合は実行してください。ログにポート 4100 が使用中と出ている場合は、`config.env` の `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` を空いているポートに設定してから `npm start` を実行します。自分で動かしているプローブや `probe-2` には、それ専用のものが必要です。[合成モニターを実行する](/docs/probe/custom-probe#合成モニターを実行する) を参照してください。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one -c browser-runner --tail=200
```

チャートは各プローブの Pod で `browser-runner` を動かします。Pod にこのコンテナーがない場合、Helm の values で `probes.<name>.browserRunner.enabled` が `false` になっています。`true` に設定してから `helm upgrade` を実行します。自分で動かしているプローブには、それ専用のものが必要です。[合成モニターを実行する](/docs/probe/custom-probe#合成モニターを実行する) を参照してください。
:::

18.8 より古いプローブは、自分でブラウザーを実行します。プローブを更新するか、Chromium と 512 MiB 以上の `/dev/shm` を用意してください。

### プローブレプリカのヘルス

プローブのコピーに問題があるため、そのモニターのチェックが遅れるか、まったく行われません。問題の種類ごとにそれぞれ検出結果になります: 検出結果はコピーをホスト名で示し、その種類に対応する一つの設定を示します。OneUptime のヘルスの **グローバルプローブ** ページの **プローブのレプリカ** の下に、接続している各プローブの各コピーが、そのホスト名、バージョン、最後に報告した日時、何が問題かとともに一覧表示されます。

- **破棄された結果**: プローブがチェックの結果を OneUptime に渡せませんでした。OneUptime が再起動中か到達できなかった、またはキューがいっぱいの間ビジーと応答した、のいずれかで、どれかはプローブのログに示されます。プローブのどの設定でもそれらは戻りません: その原因を直してから、プローブを再起動してください。件数はプローブの起動時から数えられるためです。
- **合成チェックが待機中**: 一度に実行できる数より多くの合成チェックを抱えています。より多く実行させ、そのためのメモリを与えます: 一つあたり最大 1.5 GiB です。
- **デバイスのポーリングが待機中**: 一度にポーリングできる上限の数のネットワークデバイスをポーリングしています。より多くポーリングさせ、それに見合う CPU を与えます。
- **CPU 不足**: プローブが停止するため、チェックがタイムアウトし、そのモニターがダウンしているように見えることがあります。CPU を増やします。

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
docker stats --no-stream
```

`probe-1` では `config.env` でこれらを設定し、`probe-2` では `GLOBAL_PROBE_2_` で同じものを設定してから、`npm start` を実行します:

- 合成チェックが待機中: `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` を引き上げます。設定すると、`npm start` はプローブにメモリの上限を設定しないため、サーバーにそのメモリが必要です。
- デバイスのポーリングが待機中: `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY` を引き上げます。
- CPU 不足: プローブには CPU の設定がありません。サーバーに CPU を増やすか、`GLOBAL_PROBE_1_MONITORING_WORKERS` を下げます。
@tab Kubernetes
```bash
kubectl top pods -l app=my-oneuptime-probe-one
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Helm の values でこれらを設定してから、`helm upgrade` を実行します:

- 合成チェックが待機中: `probes.<name>.syntheticMonitorMaxConcurrency` を引き上げ、それに合わせて `probes.<name>.browserRunner.resources.limits.memory` を一つあたり約 1.5 GiB 分引き上げます。プローブはメモリの上限に収まる数だけ、最大 4 まで同時に実行します: 上限がそれより少なく抑えている間は、上限を引き上げてください。
- デバイスのポーリングが待機中: `probes.<name>.networkDevicePollConcurrency` を引き上げます。
- CPU 不足: `probes.<name>.resources.requests.cpu` を引き上げ、CPU の上限がある場合はそれも一緒に引き上げます。
:::

自分で動かすプローブは `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`、`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`、`PROBE_MONITORING_WORKERS` を使います。

### プローブの時刻

グローバルプローブが接続したとき、その時計が OneUptime の時計から 30 秒を超えて、検出結果が示す分だけずれていました。ワンタイムコードでサインインするモニターのためにプローブが作るコードが失敗することがあり、チェックに付ける時刻も同じだけずれます。五分を超えると、直すべき検出結果になります。プローブが動いている場所で、chrony や systemd-timesyncd で時刻同期をオンにしてください。

:::tabs
@tab Docker Compose
OneUptime のプローブ `probe-1` と `probe-2` はサーバーの時計を使います。それを確認します:

```bash
timedatectl status
```

`System clock synchronized: no` の場合: 時刻同期をオンにします。たとえば `sudo timedatectl set-ntp true` です。
@tab Kubernetes
プローブのポッドはそのノードの時計を使います。プローブの時計をアプリの時計と比べます:

```bash
kubectl exec deploy/my-oneuptime-probe-one -- oneuptime in-container date
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
```

時計がずれているノードで時刻同期をオンにします。
:::

### プローブのインターネット接続

グローバルプローブがインターネットに到達した後、到達できなくなりました。プローブは起動時と、その後十分ごとに、自身のプロキシ設定を通して HTTPS でよく知られたサイトに問い合わせますが、検出結果が示す時刻以降、どれにも到達していません。再び到達するまで、公開アドレスへのチェックで失敗した結果を保留するため、そのモニターはそれぞれインシデントを開く代わりに状態を保ちます。プライベートアドレスへのチェックは引き続き報告します。**モニターをテスト** の実行が保留されることはありません。プローブからインターネットへの経路を復旧してください: ファイアウォールのルール、プロキシ (`HTTP_PROXY`、`HTTPS_PROXY`)、DNS リゾルバー、NAT ゲートウェイです。起動以降一度もそれらのサイトに到達していないプローブはエアギャップ環境にあるとみなされ、失敗したチェックをこれまでどおり報告します。自分で動かすプローブは、`PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` でそれらをすべて報告します。

グローバルプローブがオフラインの間も、公開アドレスへのチェックの失敗を保留せずすべて報告させるには、Docker Compose では `config.env` に `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false`（`probe-2` では `GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE`）を設定して `npm start` を実行し、Kubernetes では Helm の値に `probes.<name>.holdResultsWhenOffline: false` を設定して `helm upgrade` を実行します。意図的にインターネットから切り離したネットワークでは、同じ場所で `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` または `probes.<name>.internetAccessCheckEnabled: false` を設定し、この確認そのものをオフにします。プローブはこれらのサイトのどれにも問い合わせなくなり、この検出結果はそのプローブには表示されません。

プローブのログには、いつ、なぜ接続を失ったか、そしていつ再びインターネットに到達したかが示されます:

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1 | grep -i internet
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=500 | grep -i internet
```
:::

### プローブ間の一致

グローバルプローブが、直近 10 分間にほかのプローブが稼働中と見たモニターへのチェックの大半に失敗したため、問題はモニターよりも、このプローブからそれらのモニターへの経路にある可能性が高いです。二つ以上のプローブがチェックするモニターだけが数えられます。このプローブが到達できるものを、ほかのプローブが到達できるものと比べてください: ファイアウォールのルール、プロキシ、DNS リゾルバー、それらのモニターのアドレスへのルートです。各チェックが失敗した理由はそのログに示されます:

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```
:::

### 報告が途絶えたグローバルプローブ

ほかのグローバルプローブはまだ報告しているのに、あるグローバルプローブが、検出結果が示す時刻から報告していません。そのモニターはほかのプローブだけがチェックし、ほかのどのプローブもチェックしないモニターはまったくチェックされません: 検出結果はそれぞれの数を示します。よくある原因: コンテナーやポッドが止まったか再起動を繰り返している、OneUptime のアドレスに到達できない、またはサーバーがそのキーをもう知らない、です。もう動かしていない場合は、**設定 > グローバルプローブ** の **モニターを移動** で、そのモニターをほかのグローバルプローブに移してから、そこで削除します。

:::tabs
@tab Docker Compose
動いているかを確認し、止まった理由を読みます:

```bash
npm run ps
npm run logs -- probe-1
```

その後 `npm start` を実行して、もう一度起動します。二つ目のプローブには `probe-2` を使います。
@tab Kubernetes
動いているかを確認し、止まった理由を読みます:

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

その後 `kubectl rollout restart deploy/my-oneuptime-probe-one` でもう一度起動します。Helm の values の `probes` にある各プローブは、`my-oneuptime-probe-<key>` として動きます。
:::

## アドレスと証明書

Admin Dashboard の **OneUptime のヘルス** にある **ネットワークとドメイン** は、このセクションがチェックするものを、失敗した各項目の直し方とともに一つのページに示します: 訪問者と同じ方法で開いたアドレス (その名前、OneUptime に届くときのホスト名と HTTPS、WebSocket、50 MB のリクエスト、gRPC 経由の OTLP、HSTS、利用者が受け取る証明書)、OneUptime が訪問者のアドレスをどう区別しているか、プロジェクトのカスタムドメインの数と、そのうち証明書の更新に失敗しているものや期限が切れるものの数、およびその理由、そして設定が使うサーバー外の各サービス (直接、または送信プロキシを通して接続) です。問い合わせるのは、設定に名前がある宛先だけです。カスタムドメインはどれも名前を挙げずに数えるだけで、各ドメインはそのプロジェクトのものなので、何が問題かはプロジェクトの **セットアップのヘルス** が示します。ページを開くと、チェックが最後に見つけたものが表示され、直近一日にチェックが実行されていなければ実行します。 **再実行** で今すぐ実行します。 **サポート用にコピー** はそのすべてをコピーし、サポートバンドルの `networkAndDomains` にも同じ内容が入ります。

### 共有ビジターアドレス

複数の人が、一つのプライベートネットワークのアドレスからサインインしました。OneUptime は訪問者をアドレスで数えるため、それらの人を一人として数えます: 一人のサインインの失敗で、ほかの人がロックアウトされることがあります。多くの場合、OneUptime の前にある何かが、すべての訪問者を自身のアドレスから渡しています。これらの人が一台のコンピューターや一つの VPN を共有している場合は、何も変える必要はありません。

独自のプロキシは各訪問者のアドレスを渡せますが、OneUptime がそれを信頼できるのは、そのプロキシが唯一の入り口である間だけです: プロキシを迂回して OneUptime に到達できる人は、OneUptime が見るアドレスを自由に選べます。そのため、まずプロキシを唯一の入り口にしてから、プロキシを数に入れます。

:::tabs
@tab Docker Compose
独自のプロキシがない場合、それは Docker です: Docker は IPv6 で来るすべての人を一つのアドレスから OneUptime に渡します。[訪問者のアドレス](/docs/installation/docker-compose#訪問者のアドレス) のとおり、OneUptime のネットワークで IPv6 をオンにしてください。

このサーバー上の独自のプロキシの背後では、訪問者がプロキシ経由でしか到達できないよう、OneUptime のポートをループバックアドレスだけに公開します。その後、プロキシを数に入れます:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
TRUSTED_PROXY_HOPS=2
```

`TRUSTED_PROXY_HOPS=2` は、独自のプロキシと OneUptime の ingress を数えます: CDN など、`X-Forwarded-For` に追記するプロキシがほかにあれば、一つにつき一つ足します。その後 `npm start` を実行します。プロキシが別のマシンにある場合は、ファイアウォールで、プロキシだけがポート 80 と 443 に到達できるようにします。各手順は [独自のリバースプロキシを使う](/docs/installation/docker-compose#独自のリバースプロキシを使う) にあります。DigitalOcean や Hetzner のものなど、各接続を自身で終端するロードバランサーは `X-Forwarded-For` を追加しません: [PROXY プロトコルを送るロードバランサーの背後で](/docs/installation/docker-compose#proxy-プロトコルを送るロードバランサーの背後で) のとおり、PROXY プロトコルを送らせ、`INGRESS_PROXY_PROTOCOL=true` を設定して、そのアドレスを `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` に入れます。
@tab Kubernetes
チャートのゲートウェイの Service が `LoadBalancer` または `NodePort` の場合は、ゲートウェイまでの途中で各訪問者のアドレスを保ちます。Helm の values でこれを設定してから、`helm upgrade` を実行します:

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

独自の ingress コントローラー (`ingress.enabled`) の背後では、代わりにコントローラー自身の Service で `externalTrafficPolicy: Local` を設定します。チャートは、コントローラーが唯一の入り口になるようゲートウェイの Service を内部向けにし、コントローラーのクラスに合わせて `trustedProxyHops` を設定します。

AWS Classic Load Balancer など、接続を自身で終端するロードバランサーは、ポリシーにかかわらず自身のアドレスを示します: チャートのガイドの [PROXY プロトコルを送るロードバランサーの背後で](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) のとおり、PROXY プロトコルを送らせ、`nginx.proxyProtocol.enabled: true` を設定して、そのアドレスを `nginx.proxyProtocol.trustedAddresses` に入れます。または、PROXY プロトコルを読む ingress コントローラーを前に置き、チャートの Ingress 経由で人を通します。共有アドレスを補うために `trustedProxyHops` を引き上げないでください: 訪問者が実際に通るプロキシを超えると、訪問者が書き込むエントリを読むことになります。
:::

### ライブ更新

ページは `/realtime/socket` への接続を通して自動で更新されます。`Upgrade` と `Connection` ヘッダーを渡さない、OneUptime の前段にあるプロキシは WebSocket を止めます。開いたままの接続を閉じるプロキシは WebSocket を切断します。ページのロングポーリングのリクエストを複数の App サーバーに振り分けるプロキシは、フォールバックを壊します。丸一日の接続のどれにも WebSocket がなかった場合、OneUptime は前段のプロキシが WebSocket をブロックしていると示し、 [アドレスのチェック](#oneuptime-の前段にあるプロキシ) が最後に名前を挙げたプロキシの直し方を添えます。WebSocket の接続が一つあれば、この検出結果は消えます。

:::tabs
@tab Docker Compose
プロキシは `/realtime/socket` に対して `Upgrade` と `Connection` ヘッダーを渡し、接続を一分より長く開いたままにする必要があります。Caddy、NGINX、Traefik の設定は [プロキシを構成する](/docs/installation/docker-compose#プロキシを構成する) にあります。
@tab Kubernetes
OneUptime のゲートウェイは WebSocket を渡します。独自の ingress コントローラーの背後では、その読み取りと送信のタイムアウトを一分より長くし、WebSocket を渡すようにします: [ライブ更新がブラウザーに届かない](/docs/installation/kubernetes#ライブ更新がブラウザーに届かない) を参照してください。
:::

### OneUptime の前段にあるプロキシ

`npm run doctor` と `diagnose.sh` は、ブラウザーやエクスポーターと同じように、前段にあるものを通して、利用者が開くアドレスを OneUptime に開かせます。通らなかったものはそれぞれ検出結果となり、応答したプロキシで変更する行が示されます:

- **ホスト名。** OneUptime は、自身のアドレス、ステータスページ、カスタムドメインを `Host` ヘッダーで区別するため、プロキシはブラウザーが送ったものを渡す必要があります。Nginx: `proxy_set_header Host $host;`。Apache: `ProxyPreserveHost On`。
- **HTTPS。** TLS を終端するプロキシは `X-Forwarded-Proto: https` を送る必要があります。送らないと、OneUptime は `http://` のリンクを作り、サインイン用の Cookie を HTTPS 上に保ちません。Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`。
- **WebSocket。** ライブ更新は `/realtime/` で WebSocket を開きます。WebSocket がないと、ページはロングポーリングに切り替わります。これは遅く、各ページのリクエストが同じ App サーバーに届く必要があります。Nginx: `proxy_http_version 1.1;`、`proxy_set_header Upgrade $http_upgrade;`、`proxy_set_header Connection "upgrade";`。Cloudflare: **Network** の **WebSockets**。
- **50 MB のリクエスト。** OneUptime は最大 50 MB のリクエストを受け付けます: 添付ファイル、プローブのスクリーンショット、テレメトリのバッチです。Nginx は、指定しない限り 1 MB を超えるものを拒否します: `client_max_body_size 50M;`。ingress-nginx: アノテーション `nginx.ingress.kubernetes.io/proxy-body-size: 50m`。
- **gRPC 経由の OTLP。** エクスポーターがこのアドレスに gRPC で OTLP を送らない限り、変更するものはありません。送る場合は、プロキシが HTTP/2 を話し、[独自のプロキシを通して](/docs/installation/docker-compose#独自のプロキシを通して) のとおりに設定されている必要があります。

OneUptime は応答からプロキシを見分けます: `Server` と `Via` ヘッダー、そしてエラーページです。Nginx、ingress-nginx、Apache、Caddy、Traefik、HAProxy、Cloudflare、AWS と Google Cloud のロードバランサーには、それぞれ専用の行が示されます。それ以外のプロキシには、よく使われるものの行が示されます。このチェックはプロキシを通して約 55 MB を送りますが、OneUptime は何も保存しません。`localhost` など、サーバー自身の `HOST` はチェックしません。

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

検出結果が示す行をプロキシで変更し、プロキシを再読み込みしてから、もう一度 `npm run doctor` を実行します。 [プロキシを構成する](/docs/installation/docker-compose#プロキシを構成する) に、すべてを通す Caddy と Nginx の設定があります。独自のプロキシがない場合は OneUptime の ingress が応答し、すべてを通します。
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` は、リリースの前段にあるものを通して、app のポッドからチェックを実行します: 入手方法は [インストールを確認する](/docs/installation/kubernetes#インストールを確認する) にあります。チャートのゲートウェイはすべてを通し、チャートが Ingress に設定するアノテーションを使えば、`nginx` クラスの ingress コントローラー (`ingress.enabled`) もすべてを通します。ほかのクラスでは、そのコントローラーが必要とするものを Helm の values の `ingress.annotations` に追加してから、`helm upgrade` と `diagnose.sh` をもう一度実行します。クラスターの前段にあるロードバランサーや CDN は、それぞれのコンソールで設定します。
:::

### TLS 証明書

OneUptime のドメインの一つの証明書が期限切れになったため、ブラウザーがそれを拒否します。OneUptime は Let's Encrypt から取得した証明書を自分で更新します。更新に失敗するよくある原因は、もうサーバーを指していない DNS レコード、または Let's Encrypt が到達できないポート 80 と 443 です。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -dates
```

ドメインの DNS レコードをサーバーに向け、ポート 80 と 443 をインターネットに開いてから、`npm start` を実行します。
@tab Kubernetes
```bash
kubectl describe certificate -A
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

ドメインの DNS レコードをクラスターのロードバランサーに向け、Let's Encrypt がポート 80 と 443 に到達できるようにします。cert-manager では、`kubectl describe certificate` が更新されなかった理由を示します。
:::

### カスタムドメインの証明書

OneUptime は一部のプロジェクトのカスタムドメインの証明書を更新できません。原因はこのサーバーにあります: ポート 80 がインターネットに閉じている、このサーバーが Let's Encrypt に到達できない、または Let's Encrypt のアカウントが上限に達している、のいずれかです。更新が一日失敗し続け、証明書の残りが三週間を切ると表示されるため、ブラウザーがドメインを拒否する前に直す時間があります。DNS レコードなど、ドメイン自身の理由で失敗しているものは数えられず、代わりにそのプロジェクト所有者にメールが送られます。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```

サーバーのファイアウォールとクラウド事業者の両方で、ポート 80 をインターネットに開き、OneUptime に届くようにします。前段のプロキシは `/.well-known/acme-challenge/` を通す必要があります。サーバーから `acme-v02.api.letsencrypt.org` に HTTPS で到達できるようにします。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Let's Encrypt がクラスターのロードバランサーのポート 80 に到達できるようにし、OneUptime の前段のプロキシに `/.well-known/acme-challenge/` を通させます。OneUptime の Pod から `acme-v02.api.letsencrypt.org` に HTTPS で到達できるようにします。
:::

再起動は必要ありません。OneUptime は、前回の試行から長くても六時間後に、自分でもう一度試します。まだ更新できないカスタムドメインの数は、**ネットワークとドメイン** に理由ごとに表示されます。

### TLS 証明書検証

`NODE_TLS_REJECT_UNAUTHORIZED=0` は、OneUptime が行うすべての HTTPS 接続で証明書の確認をオフにするため、ネットワーク上の誰でも OneUptime が送るものを読み、変更できます。代わりに、一つの設定で、ネットワークが使う認証局を信頼させてください: 各手順は [独自の認証局を信頼する](/docs/self-hosted/private-network-access#独自の認証局を信頼する) にあります。

:::tabs
@tab Docker Compose
それを設定している `docker-compose.override.yml` から `NODE_TLS_REJECT_UNAUTHORIZED` を削除します: `config.env` は、それも `NODE_EXTRA_CA_CERTS` も、どのコンテナーにも渡しません。認証局の証明書をサーバー上の PEM ファイルに入れ、`config.env` の `TRUSTED_CA_CERTIFICATES_FILE` でそのファイルを指定します。その後 `npm start` を実行します。
@tab Kubernetes
`ssl.skipVerification` を `false` に設定し、すべての `extraEnv` から `NODE_TLS_REJECT_UNAUTHORIZED` を削除します。認証局の証明書を `ssl.trustedCaBundle` で渡します。これは、OneUptime のコードを動かすすべてのポッドにそれをマウントします。その後 `helm upgrade` を実行します。
:::

### 独自の認証局

OneUptime は、公開の認証局に加えて、与えられた独自の認証局を信頼します: SMTP リレー、SSO プロバイダー、Webhook、監視対象のサイト、TLS を検査するプロキシのためです。検出結果は、それらのファイルを読み取れなかったか証明書が入っていないため、OneUptime がそれらが署名したサーバーを拒否すること、またはそのうちの一つがまもなく期限切れになるか、期限切れになったことを示します。

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

二つ目のコマンドは、`TRUSTED_CA_CERTIFICATES_FILE` が指定するファイルの証明書を一覧表示します: それぞれの有効期限、次にそのサブジェクトです。更新したものも含め、認証局の証明書を PEM としてそのファイルに入れ、誰でも読めるようにします (`chmod 644`)。その後 OneUptime を再起動します: `npm stop`、次に `npm start` です。`npm run doctor` もそのファイルを確認します。
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

最後のコマンドは、バンドルの証明書を一覧表示します: それぞれの有効期限、次にそのサブジェクトです。`ssl.trustedCaBundle.pem` の場合は、自分で `ca.pem` に入れます。`ca.crt` 以外のキーの場合は、`ca\.crt` の代わりにそのキーを指定します。更新したものも含め、認証局の証明書を PEM としてバンドルに入れます。その後 `helm upgrade` を実行し、バンドルが自分の ConfigMap や Secret の場合は OneUptime のポッドを再起動します: ポッドは起動時にそれを読むためです。
:::

各手順は [独自の認証局を信頼する](/docs/self-hosted/private-network-access#独自の認証局を信頼する) にあります。

## 設定、ライセンス、メッセージング

### 環境変数設定

OneUptime が起動時に読んだ設定に使えない値があったため、既定値に戻しました。検出結果はそれぞれの設定を示します。

:::tabs
@tab Docker Compose
```bash
grep -n -E '^(<SETTING>)=' config.env
npm run doctor
```

`config.env` の値を直します: 数値が求められるところには数値を、オンとオフの切り替えには `true` か `false` を入れます。その後 `npm start` を実行します。
@tab Kubernetes
```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 '<SETTING>'
```

Helm の values の値を直してから、`helm upgrade` を実行します。
:::

### 起動時のマイグレーション

OneUptime が起動するたびに、また Kubernetes では各 migrate Job で、起動時のマイグレーションが、`GLOBAL_LLM_PROVIDER_*` の LLM プロバイダーなど、環境が設定するものを適用します。失敗したものは OneUptime が起動できるようスキップされ、それが適用するものは適用されていません。OneUptime のヘルスの **マイグレーション** ページとログにあるそのエラーが、直すもの (多くは設定) を示します。マイグレーションが失敗せずに実行されると、検出結果は消えます。

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -A 5 "Startup Migration Failed"
```

`config.env` の設定を直してから、`npm start` を実行します: OneUptime は起動するときに、起動時のマイグレーションを実行します。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

Helm の values の値を直して `helm upgrade` を実行するか、値を変えない場合はアプリのポッドを再起動します: 各ポッドは起動するときに、起動時のマイグレーションを実行します。
:::

### マスター管理者の二要素認証

マスター管理者はこのサーバーのすべての設定を変更し、すべてのプロジェクトとユーザーを管理できるため、盗まれたパスワードだけでサーバーを乗っ取れてしまいます。検出結果は、パスワードだけでサインインできる各マスター管理者を示します。[二要素認証をオンにする](/docs/introduction/your-account#2-要素認証をオンにする) のとおり、それぞれがダッシュボードの自分のプロフィールで二要素認証をオンにします。または、**Admin Dashboard > 設定 > 認証** で **すべてのマスター管理者に2要素認証を必須にする** をオンにします。すると各自が次回のサインイン時に認証アプリかセキュリティキーを設定します。全員が設定し終えるまで、検出結果は名前を挙げず、まだ設定していない人数だけを示します。対応は不要です。シングルサインオンでアカウントが作られたマスター管理者は除外されます: その ID プロバイダーが二つ目の要素を求めるためです。

:::tabs
@tab Docker Compose
`npm run doctor` は、まだパスワードだけでサインインできるマスター管理者を示します。それらの管理者が二要素認証をオンにしたら、もう一度実行します:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` は、まだパスワードだけでサインインできるマスター管理者を示します。それらの管理者が二要素認証をオンにしたら、もう一度実行します:

```bash
helm test my-oneuptime --logs
```
:::

### Enterprise ライセンス

Enterprise ライセンスが期限切れか無効なため、Enterprise Edition の機能が制限されています。Admin Dashboard で **設定 > ライセンス** を開いて確認し、そこで更新するか置き換えます。Community の機能は引き続き動作します。

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i license
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i license
```
:::

### メッセージングチャネル

WhatsApp や Telegram など、サーバーのメッセージングチャネルの一つを通じた通知が、検出結果が示すエラーで失敗しています。Admin Dashboard の **設定** の下にあるそのチャネルのページで認証情報を確認し、そこからテストメッセージを送信します。

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i -E 'whatsapp|telegram'
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i -E 'whatsapp|telegram'
```
:::

### カスタムチャネル

サーバーのカスタムチャネルの一つを通じた呼び出しが、検出結果が示す時刻から届いていません。Admin Dashboard の **設定 > カスタムチャネル** にあるチャネルの **ステータス** が理由を示します: そのサービスが応答したステータス、またはサービスが時間内に応答しなかった、接続を拒否した、ホスト名が見つからない、OneUptime が拒否する TLS 証明書を持っている、のいずれかです。サービスを直してから、そこで **テストを送信** を選びます: 次に届いた呼び出しかテストで、検出結果は消えます。[チャネルが配信しなくなったとき](/docs/self-hosted/custom-notification-channels#チャネルが配信しなくなったとき) を参照してください。

OneUptime がサービスに到達できるかを確認するには、OneUptime 自身のサーバーから問い合わせます。HTTP ステータスが返れば、エラーのステータスであっても到達できています。そうでなければ、エラーが到達できない理由を示します:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime in-container fetch '<channel URL>'
```
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container fetch '<channel URL>'
```
:::

### Slack と Microsoft Teams

Slack と Microsoft Teams のアプリの設定はサーバーのものなので、一方が動かなくなると、すべてのプロジェクトで一度に止まります。各検出結果は何が問題かを直し方とともに示し、そのアプリのガイドにリンクします: [Slack](/docs/self-hosted/slack-integration#oneuptime-のヘルスに-slack-アプリが動作しないと表示されるとき) または [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#oneuptime-のヘルスに-microsoft-teams-アプリが動作しないと表示されるとき) です。api.slack.com にある Slack アプリのページ、または Azure portal のアプリの登録から値をもう一度コピーして、設定します:

:::tabs
@tab Docker Compose
```ini title="config.env"
SLACK_APP_CLIENT_ID=
SLACK_APP_CLIENT_SECRET=
SLACK_APP_SIGNING_SECRET=
MICROSOFT_TEAMS_APP_CLIENT_ID=
MICROSOFT_TEAMS_APP_CLIENT_SECRET=
MICROSOFT_TEAMS_APP_TENANT_ID=
```

その後 `npm start` を実行します。
@tab Kubernetes
```yaml title="values.yaml"
slackApp:
  clientId:
  clientSecret:
  signingSecret:
microsoftTeamsApp:
  clientId:
  clientSecret:
  tenantId:
```

その後 `helm upgrade` を実行します。
:::

### 停止の通知が誰にも届きません

このサーバーのメールが動かなくなると、OneUptime はマスター管理者にメールで知らせることができません。代わりに、OneUptime アプリにサインインした各デバイスへのプッシュ、または Admin Dashboard の **OneUptime のヘルス** にある **停止の通知** カードで指定した番号への SMS で知らせます。検出結果は、どちらも誰にも届かないことを示します: プッシュが届くデバイスを持つマスター管理者がおらず、SMS を送る番号もありません。マスター管理者として OneUptime アプリにサインインするか、そのカードで SMS を送る番号を指定します。SMS はサーバー自身の SMS 設定を通じて送られます。その後、そこで **テストを送信** を選びます: それぞれの方法がどうなったかが示されます。[メールやプローブが止まったときに知らせを受ける](/docs/emails/email-providers#メールやプローブが止まったときに知らせを受ける) を参照してください。

:::tabs
@tab Docker Compose
`npm run doctor` は、プッシュか SMS がマスター管理者に届くようになるまで、そのことを示します:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` は、プッシュか SMS がマスター管理者に届くようになるまで、そのことを示します:

```bash
helm test my-oneuptime --logs
```
:::

### 失敗しているオンコールの呼び出し

直近一時間に、すべてのプロジェクトを通じて、オンコールの呼び出しの配信に失敗しました: 検出結果はその件数と、プロバイダーが応答したコードを示します。Admin Dashboard の **OneUptime のヘルス** の下にある **配信** は、各コードを、その意味、影響を受けるプロジェクトの数、それらの呼び出しがサーバーの設定とプロジェクト独自の設定のどちらを通ったかとともに一覧表示します。コードが示す設定やプロバイダーのアカウントを直します: サーバーのものは Admin Dashboard の **設定** の下にあるそのページで、プロジェクト独自の Twilio アカウント、SMTP サーバー、ワークスペースの接続はそのプロジェクトで直します。各メッセージとプロバイダーの応答は、そのプロジェクトの [通知ログ](/docs/notifications/notification-logs) にあります。

検出結果は、失敗が止まってから一時間後に消えます:

:::tabs
@tab Docker Compose
それまでは `npm run doctor` が一覧表示します:

```bash
npm run doctor
```
@tab Kubernetes
それまでは `helm test` が一覧表示します:

```bash
helm test my-oneuptime --logs
```
:::

### 開始されないオンコールポリシー

直近一時間にオンコールポリシーの実行を開始できなかったため、誰も呼び出されませんでした: 検出結果はその件数を示します。実行が開始されないのは、たとえばデータベースがタイムアウトしたときや、その直前にポリシーが削除されたときです。ログは `could not be started` を含む行に、各実行のポリシー、対象のインシデント、アラート、エピソード、そして理由を示します。そのレコードのオンコールタブには、開始された実行が表示されます: ほかに必要な人は手動で呼び出してください。検出結果は、開始されなかった最後の実行から一時間後に消えます。

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep "could not be started"
```

`worker` コンテナーが動いている場合は、`npm run logs -- worker` も読みます。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

`worker.enabled` の場合は、`kubectl logs deploy/my-oneuptime-worker` も読みます。
:::

### メールのバウンスと迷惑メールの報告

サーバー自身のメールサービスが、直近 24 時間にサーバーが送ったメールのうち多すぎる数が恒久的にバウンスした、または迷惑メールとしてマークされたと報告しました: [バウンスと迷惑メールの報告を読み取る](/docs/emails/email-providers#バウンスと迷惑メールの報告を読み取る) を参照してください。メールサービスは、バウンス率が 5% に達するか、苦情率が 0.1% を超えるアカウントを審査し、Amazon SES は 10% または 0.5% でアカウントを一時停止することがあります: そうなると、サーバーが送るすべてのメールが失敗します。どちらの率も、Admin Dashboard の **設定 > 通知 > メール** にある **バウンスと迷惑メールの報告** カードに表示されます。

- バウンス: 同じページの **メールサーバーが拒否したアドレス** に、バウンスした各アドレスが一覧表示され、各プロジェクトの **メールのログ** では、バウンスしたメールに印が付きます。それらのアドレスを、ステータスページの購読者と通知方法から外します。
- 迷惑メールの報告: ステータスページのメールは、それを求めた購読者にだけ送り、ワンクリックで購読を解除できるようにしておきます。

これらの率は、サーバーが受け付けたイベントだけを数えます。サーバーが拒否した送信や、保存できなかったイベントは、アプリのログにあります:

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "email event"
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -i "email event"
```
:::

## ホストとクラスターから見たもの

OneUptime は自身を内側から確認するため、再起動を繰り返す自身のコンテナー、いっぱいになりつつあるサーバーのディスク、起動しないポッドは見えません。スケジュールされた doctor はそれらを外側から確認し、見つけたものを OneUptime のヘルスに報告します: Docker Compose では **ホストから見たもの**、Kubernetes では **クラスターから見たもの** の下に、それぞれ最後の報告の時刻とともに表示されます。直すべき検出結果は、OneUptime 自身の検出結果と同じく、マスター管理者に一度知らされます。レポートには各検出結果の文言と直し方が入り、ログの行や設定が入ることはありません。

- Docker Compose では、`npm start` が systemd タイマー (systemd を使えない場合は cron の行) で、`npm run doctor -- --report` を 15 分ごとにスケジュールします。`config.env` の `DOCTOR_SCHEDULE` が頻度を決めます: `5m`、`10m`、`15m`、`30m`、`1h`、または `off` です。
- Kubernetes では、Helm チャートの doctor CronJob が OneUptime の名前空間で `diagnose.sh` を 15 分ごとに実行します。そのロールは、そこにある OneUptime のポッド、イベント、Job、Deployment、ボリュームクレーム、オートスケーラーを読み取り、シークレット、ログ、シェルには触れません。Helm の values の `doctor.schedule.everyMinutes` が頻度を決め、`doctor.schedule.enabled: false` でオフになります。

### ホストまたはクラスターから見たもの

各検出結果は、doctor が見つけたものとその直し方を示します。実行できなかったチェックは、その下に理由と対処方法とともに示します。doctor が何も確認できなかったときは、それ自体が検出結果になり、理由と必要なものを示します。それぞれを詳しく見るには doctor を実行します:

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

示されたものを直します。次のレポートには直したものが含まれず、検出結果は消えます。
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

示されたものを直します。CronJob の次のレポートには直したものが含まれず、検出結果は消えます。
:::

### スケジュールされた doctor からのレポートがない

スケジュールの二倍の間レポートが届かないと、OneUptime のヘルスがそれを示します: レポートが届くまで、ホストやクラスターだけが見るものは確認されません。

:::tabs
@tab Docker Compose
スケジュールが動いているか、そして実行がレポートしなかった理由を確認します:

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

systemd がない場合は、`crontab -l` (root の場合は `/etc/cron.d/oneuptime-doctor`) にその行が表示されます。`npm start` はスケジュールを元に戻します。止めるには、`config.env` で `DOCTOR_SCHEDULE=off` を設定して `npm start` を実行します。
@tab Kubernetes
CronJob の直近の実行を確認し、そのログを読みます:

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

失敗した Job は、その理由をログに書きます。OneUptime のインストール中やアップグレード中に、まだ準備ができていないと分かった実行はエラーなしで終わり、次の実行がもう一度確認します。Kubernetes は、失敗した Job を終了から 1 日後に削除します。

止めるには、Helm の values で `doctor.schedule.enabled` を `false` に設定して `helm upgrade` を実行します。OneUptime のヘルスは、最後のレポートから 7 日後に、そのレポートを待つのをやめます。
:::

## 実行できなかったチェック

OneUptime は、確認対象を読み取れなかったときは、正常とみなさずにそのことを示します: データストアの時計、テレメトリを拒否しているかどうか、`ENCRYPTION_SECRET` がデータベースの暗号化に使われたキーかどうか、です。理由はアプリのログの、`AdminHealth` を含む行にあります。多くの場合、データストアが応答しませんでした: まずその検出結果を直してください。その後 **再チェック** を選びます。

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep AdminHealth
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep AdminHealth
```
:::

## 専用のガイドがある検出結果

これらの検出結果は、Docker Compose と Kubernetes について、それらを扱うガイドにリンクしています:

| 検出結果 | ガイド |
| --- | --- |
| 失敗したかまだ実行中のデータベースのマイグレーション、止まったアップグレード | [マイグレーションをもう一度実行する](/docs/installation/upgrading#マイグレーションをもう一度実行する) |
| バックグラウンドジョブ、キューのワーカー、スケジュールされたジョブ、OneUptime 自身のチェック | [どのサーバーもキューを処理しないとき](/docs/self-hosted/architecture#どのサーバーもキューを処理しないとき) |
| 失敗し続けるバックグラウンドジョブ | [バックグラウンドジョブが失敗し続けるとき](/docs/self-hosted/architecture#バックグラウンドジョブが失敗し続けるとき) |
| 実行されない、失敗し続ける、またはスキップされるスケジュールされたジョブ | [スケジュールされたジョブが止まった、または失敗し続けるとき](/docs/self-hosted/architecture#スケジュールされたジョブが止まったまたは失敗し続けるとき) |
| プロセスの再起動、メモリ、イベントループ、見つからないプロセス | [プロセスが再起動を繰り返すとき](/docs/self-hosted/architecture#プロセスが再起動を繰り返すとき) |
| 混在するバージョン、ポッド間で異なる設定、グローバルプローブのリリース | [OneUptime の各部分が異なるリリースや設定で動いているとき](/docs/self-hosted/architecture#oneuptime-の各部分が異なるリリースや設定で動いているとき) |
| グローバル Runner | [グローバル Runner のハートビートが止まったとき](/docs/runbooks/agents#グローバル-runner-のハートビートが止まったとき) |
| ClickHouse が拒否した挿入、読み取り専用のテーブル、Keeper、分散挿入 | [ClickHouse がテレメトリを拒否するとき](/docs/self-hosted/clickhouse-disk#clickhouse-がテレメトリを拒否するとき) |
| 保持期間を過ぎたテレメトリ | [保持期間を過ぎたテレメトリ](/docs/self-hosted/clickhouse-disk#保持期間を過ぎたテレメトリ) |
| いっぱいになると予測される ClickHouse のディスク | [いっぱいになる時期](/docs/self-hosted/clickhouse-disk#いっぱいになる時期) |
| ハートビート | [OneUptime を外から見守る](/docs/installation/docker-compose#oneuptime-を外から見守る)、[Kubernetes](/docs/installation/kubernetes#oneuptime-を外から見守る) の場合 |
| 受信していない、失われたテレメトリ | [OneUptime がデータを受信していないとき](/docs/monitor/when-oneuptime-is-not-receiving) |
| 遅れているグローバルプローブ、プローブのスケジューリング | [プローブが遅れている](/docs/probe/custom-probe#プローブが遅れている) |
| アドレスと、そこで使われる証明書 | [HTTPS を有効にする](/docs/installation/self-hosting-guide#https-を有効にする) |
| DNS とネットワーク | [その他の送信接続](/docs/self-hosted/private-network-access#その他の送信接続) |
| 暗号化シークレット | [ENCRYPTION_SECRET がデータベースと一致しないとき](/docs/self-hosted/secrets#encryption_secret-がデータベースと一致しないとき)、および OneUptime が同梱したものについては [ENCRYPTION_SECRET をローテーションする](/docs/self-hosted/secrets#encryption_secret-をローテーションする) |
| グローバルプローブの登録 | [REGISTER_PROBE_KEY](/docs/self-hosted/secrets#register_probe_key) |
| クラスターキー | [ONEUPTIME_SECRET](/docs/self-hosted/secrets#oneuptime_secret) |
| データストアのパスワード | [データストアのパスワード](/docs/self-hosted/secrets#データストアのパスワード) |
| 受信メール | [OneUptime を設定する](/docs/self-hosted/sendgrid-inbound-email#oneuptime-を設定する) |
| 拒否された Twilio のコールバック | [ネットワークアクセスを設定する](/docs/self-hosted/twilio-integration#3-ネットワークアクセスを設定する) |
| このサーバーに届かない Twilio のコールバック | [プライベートなデプロイからコールバックを公開する](/docs/self-hosted/twilio-integration#プライベートなデプロイからコールバックを公開する) |
| Kubernetes での Helm チャート | [チャートの警告](/docs/installation/kubernetes#チャートの警告) |
| テレメトリの書き込み | [既定値が変わった設定](/docs/installation/upgrading#既定値が変わった設定) |
| バージョン、進行中のアップグレード、新しいバージョンが移行したデータベース | [アップグレード](/docs/installation/upgrading)、スタンドアロン・クイックスタートでは [クイックスタートをアップデートする](/docs/installation/docker-compose#クイックスタートをアップデートする) |
| データストアのバージョン: OneUptime が動作するものより古い、サポート終了を迎えた、または OneUptime がテストしたものより新しい | [データストアのバージョン](/docs/installation/upgrading#データストアのバージョン) |
