# OneUptime 健康狀態

OneUptime 每 5 分鐘檢查一次自己：它的資料庫、它的背景工作、它的探測器、它的位址和它的設定。需要注意的項目會列在 Admin Dashboard 的 **OneUptime 健康狀態** 頂端，最嚴重的排在最前面。在伺服器上，Docker Compose 的 `npm run doctor`，以及 Kubernetes 的 `helm test` 和 `diagnose.sh`，會印出相同的發現。每個發現都會連結到本頁中它的章節，或完整說明它的指南。

:::cards
- [開始之前](#開始之前): 發現列在哪裡，以及本頁使用的指令。
- [沒有回應的資料存放區](#沒有回應的資料存放區): PostgreSQL、ClickHouse 和 Valkey。
- [PostgreSQL 健康狀態](#postgresql-健康狀態): 連線、OneUptime 的連線集區、鎖定等待、長時間交易、資料表膨脹、交易 ID 年齡、磁碟和複寫槽、唯讀複本、連線集區工具，以及 PostgreSQL 的 TLS 憑證。
- [Valkey 健康狀態](#valkey-健康狀態): 它的淘汰策略、記憶體、連線，以及寫入磁碟。
- [ClickHouse 健康狀態](#clickhouse-健康狀態): 被拒絕的寫入、mutation、parts、它的磁碟和它的結構描述。
- [遙測與時鐘](#遙測與時鐘): 被拒絕的遙測資料，以及不一致的時鐘。
- [探測器](#探測器): 批次處理、Ping、合成瀏覽器和副本。
- [Address and certificates](#位址與憑證): Visitor addresses, live updates, the proxy in front of OneUptime, TLS, your own certificate authority and custom domains' certificates.
- [設定、授權與訊息傳遞](#設定授權與訊息傳遞): 環境變數、啟動時的移轉、主要管理員的雙重驗證、Enterprise 授權、訊息傳遞與自訂管道，以及 Slack 和 Microsoft Teams。
- [Seen from the host and the cluster](#seen-from-the-host-and-the-cluster): What the scheduled doctor found on the server or in the cluster, and when its reports stop.
- [無法執行的檢查](#無法執行的檢查): OneUptime 無法讀取它要檢查的內容時。
- [有專屬指南的發現](#有專屬指南的發現): 移轉與升級、背景和排程工作、處理程序和版本、ClickHouse 被拒絕的寫入和保留期、密鑰、心跳、網路、Twilio 的回呼，以及更新。
:::

## 開始之前

Docker Compose 的指令在伺服器上、OneUptime 的安裝資料夾中執行。Kubernetes 的指令使用發行名稱 `my-oneuptime`，與 [Kubernetes 和 Helm](/docs/installation/kubernetes) 相同：請換成你的名稱，並在 OneUptime 不在 kubectl 目前的命名空間中執行時，為每個指令加上 `-n <namespace>`。它們連線到 OneUptime 隨附的 PostgreSQL、ClickHouse 和 Valkey。如果你執行自己的資料存放區，請用你自己的用戶端執行相同的查詢。

:::tabs
@tab Docker Compose
```bash
# What OneUptime says is wrong, with each fix
npm run doctor

# The containers, and the last lines of one's log
npm run ps
npm run logs --services=app
```
@tab Kubernetes
```bash
# What OneUptime says is wrong, with each fix
helm test my-oneuptime --logs

# The pods, and the last lines of one's log
kubectl get pods
kubectl logs deploy/my-oneuptime-app --tail=200
```

`diagnose.sh` 會印出相同的內容，並且也會檢查 Pod、磁碟區和 ingress：請參閱 [疑難排解](/docs/installation/kubernetes#疑難排解)。
:::

## 沒有回應的資料存放區

### PostgreSQL 沒有回應

PostgreSQL 保存專案、監測器、事件、狀態頁面和使用者。在它沒有回應期間，OneUptime 無法讀取或儲存任何東西。常見的原因（最可能的排在前面）：它的容器或 Pod 已停止或不斷重新啟動、它的磁碟已滿、OneUptime 連線時使用的密碼不是 PostgreSQL 的密碼、它的記憶體不足，或每條連線都已被占用。

當發現指出 PostgreSQL 的磁碟已滿時，請參閱 [PostgreSQL 磁碟](#postgresql-磁碟)。當它指出 PostgreSQL 有回應但 OneUptime 的連線集區已滿時，表示 PostgreSQL 正在執行：請參閱 [PostgreSQL 連線集區](#postgresql-連線集區)。

:::tabs
@tab Docker Compose
查看它是否在執行，並閱讀它停止的原因：

```bash
npm run ps
npm run logs --services=postgres
df -h
```

磁碟已滿：釋出伺服器上的空間，然後執行 `npm start`。日誌中出現 `password authentication failed`：把 `config.env` 中的 `DATABASE_PASSWORD` 設回建立 PostgreSQL 時所用的密碼，然後執行 `npm start`。其他情況下，執行 `npm start` 重新啟動它。
@tab Kubernetes
查看它是否在執行，並閱讀它停止的原因：

```bash
kubectl get pod my-oneuptime-postgresql-0
kubectl describe pod my-oneuptime-postgresql-0
kubectl logs my-oneuptime-postgresql-0 -c postgresql --previous --tail=200
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
```

`kubectl describe` 中出現 `OOMKilled`：在你的 Helm values 中調高 `postgresql.primary.resources.limits.memory`。磁碟已滿：調高 `postgresql.primary.persistence.size`。然後執行 `helm upgrade`。使用你自己的 PostgreSQL（`externalPostgres`）時，請確認它在執行，且這個叢集能連線到它。
:::

### ClickHouse 沒有回應

ClickHouse 保存日誌、指標、追蹤和監測器結果。在它沒有回應期間，這些都不會被儲存。常見的原因：它的容器或 Pod 已停止、它的磁碟已滿，或它的記憶體不足。

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs --services=clickhouse
df -h
```

磁碟已滿：釋出伺服器上的空間，並在 OneUptime 健康狀態的 **ClickHouse** 頁面上開啟自動清除，然後執行 `npm start`。
@tab Kubernetes
```bash
kubectl get pod my-oneuptime-clickhouse-shard0-0
kubectl describe pod my-oneuptime-clickhouse-shard0-0
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --previous --tail=200
```

`kubectl describe` 中出現 `OOMKilled`：調高 `clickhouse.resources.limits.memory`。磁碟已滿：調高 `clickhouse.persistence.size`。然後執行 `helm upgrade`。
:::

### Valkey 沒有回應

Valkey 保存背景工作佇列和即時更新。在它沒有回應期間，背景工作和即時更新都會停止。當佇列在專屬的 Valkey 上執行時（`VALKEY_QUEUE_HOST`，或 Helm values 中的 `valkey.queue.enabled`），發現會顯示 **佇列 Valkey**，而遙測擷取和探測器更新也會停止。常見的原因：它的容器或 Pod 已停止、它的記憶體不足，或 OneUptime 連線時使用的密碼不是 Valkey 的密碼。

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs --services=valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

Valkey 正常運作時，最後一個指令會回應 `PONG`。執行 `npm start` 重新啟動它。使用你自己的 Valkey 時，請確認 `config.env` 中的 `VALKEY_HOST` 和 `VALKEY_QUEUE_HOST` 指向它，且伺服器能連線到它。
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0 my-oneuptime-valkey-queue-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

只有在設定 `valkey.queue.enabled` 時才會有 `my-oneuptime-valkey-queue-0` Pod。`kubectl describe pod` 中出現 `OOMKilled`：調高 `valkey.master.resources.limits.memory`（佇列 Valkey 則為 `valkey.queue.master.resources.limits.memory`），然後執行 `helm upgrade`。
:::

## PostgreSQL 健康狀態

### PostgreSQL 連線

PostgreSQL 已接近 `max_connections`。一旦每條連線都被占用，它就會拒絕新連線，而請求和背景工作都會失敗。

OneUptime Health counts every connection against what OneUptime's role can open, and judges it by one rule in its findings, on **Health > Capacity** and in its emails, and in the outage notifications. From 80% it is worth a look: Capacity says it is near its limit and emails the master admins. From 90% it is something to fix: the Capacity email is marked critical, and an outage notification goes out. The notification says it is over once the count is back under 80%.

:::tabs
@tab Docker Compose
查看誰持有這些連線：

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

執行 PgBouncer：在 `config.env` 中設定 `DATABASE_HOST=pgbouncer` 和 `DATABASE_PORT=6432`，並啟動 `docker-compose.scale.yml` 的 `pgbouncer` 設定檔。或在 `config.env` 中調高 `POSTGRES_MAX_CONNECTIONS`。然後執行 `npm start`。
@tab Kubernetes
查看誰持有這些連線：

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

在你的 Helm values 中設定 `pgbouncer.enabled: true`。或調高 PostgreSQL 的 `max_connections`，並調低 `deployment.databaseMaxOpenConnections`，也就是每個 Pod 開啟的連線數。然後執行 `helm upgrade`。
:::

### PostgreSQL 連線集區

每個 OneUptime 處理程序最多開啟固定數量的 PostgreSQL 連線，也就是它的連線集區：預設為 50。檢查開始和結束時連線集區都已滿，而且有查詢在等待連線。等待太久的查詢會失敗。持有連線的緩慢或遭封鎖的查詢是常見的原因：**PostgreSQL 鎖定等待** 和 **PostgreSQL 長時間交易** 會指出造成阻礙的工作階段，因此請先修正它們。當某個處理程序的查詢一直等到失敗時，它的 **PostgreSQL** 發現會指出 PostgreSQL 有回應但連線集區已滿，而這個修正方法同樣適用。

:::tabs
@tab Docker Compose
查看哪些容器持有連線、處於什麼狀態，以及執行最久的查詢：

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

如果 OneUptime 需要更多連線，請在 `config.env` 中把 `DATABASE_MAX_OPEN_CONNECTIONS` 設得比預設的 50 更高，並讓每個容器的連線集區總和保持在 PostgreSQL 的 `max_connections`（`POSTGRES_MAX_CONNECTIONS`）之內。然後執行 `npm start`。
@tab Kubernetes
查看哪些 Pod 持有連線、處於什麼狀態，以及執行最久的查詢：

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

如果 OneUptime 需要更多連線，請在你的 Helm values 中調高 `deployment.databaseMaxOpenConnections`，或某個元件自己的 `databaseMaxOpenConnections`，並讓每個 Pod 的連線集區總和保持在 PostgreSQL 的 `max_connections` 之內。然後執行 `helm upgrade`。
:::

### PostgreSQL 鎖定等待

有查詢在等待其他查詢持有的鎖定。需要相同資料列的請求和背景工作也會一起等待。常見的原因是一個長時間的交易，或已停止的處理程序留下仍在執行的查詢。

OneUptime 健康狀態的 **PostgreSQL** 頁面會在 **鎖定等待** 下列出它們（所有版本皆有）：每個在等待的查詢、持有其鎖定的查詢，以及結束該查詢的陳述式。請像下面那樣用 `psql` 執行它們：第一個陳述式會取消查詢，第二個會結束它的連線，這也會結束一直開著的交易。

:::tabs
@tab Docker Compose
列出每個等待中的查詢、阻擋它的查詢，以及它已等待多久：

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

以 `blocking_pid` 結束阻擋的查詢，先用溫和的方式：

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
列出每個等待中的查詢、阻擋它的查詢，以及它已等待多久：

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

以 `blocking_pid` 結束阻擋的查詢，先用溫和的方式：

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL 長時間交易

某個交易已開啟超過一小時，因此 vacuum 無法移除它可能仍看得到的資料列：資料表及其索引會不斷變大，查詢也會變慢。OneUptime 自己的工作階段無法讓交易開啟這麼久，但它資料庫的其他用戶端可以：在 `BEGIN` 之後一直開著的 `psql`、執行很久的 `pg_dump`、報表工具、沒有人認可的已準備的交易，或備援伺服器或取用端已落後的複寫槽。發現會指出是哪一個：工作階段（附上處理程序 ID）、已準備的交易（附上 gid），或複寫槽。超過 6 小時，或讓 vacuum 落後超過 1 億個交易 ID 時，就是需要修正的問題。除非備份或還原卡住了，否則請讓它執行完畢，而且絕不要結束正在執行 OneUptime 移轉的工作階段：中途被結束的移轉會在下次啟動時重新開始。

:::tabs
@tab Docker Compose
列出開啟最久的交易，以及已準備的交易：

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

以處理程序 ID 結束發現指出的工作階段，這會回復它的交易。以 gid 認可或回復已準備的交易，就像準備它的應用程式會做的那樣：

```bash
echo "SELECT pg_terminate_backend(<pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

依照 [PostgreSQL 複寫槽](#postgresql-複寫槽) 所示，刪除備援伺服器或取用端已不存在的複寫槽。
@tab Kubernetes
列出開啟最久的交易，以及已準備的交易：

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

以處理程序 ID 結束發現指出的工作階段，這會回復它的交易。以 gid 認可或回復已準備的交易，就像準備它的應用程式會做的那樣：

```bash
echo "SELECT pg_terminate_backend(<pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

依照 [PostgreSQL 複寫槽](#postgresql-複寫槽) 所示，刪除備援伺服器或取用端已不存在的複寫槽。
:::

### PostgreSQL 資料表膨脹

某個資料表保存超過一百萬筆無效資料列，超過其有效資料列的五分之一，而 vacuum 已有一天沒有清理它。無效資料列是更新和刪除留下的資料列，直到 vacuum 移除它們為止：在那之前，資料表及其索引會不斷變大，讀取它的查詢也會變慢。當有東西拖住 vacuum 時，發現會指出它：請先依照 [PostgreSQL 長時間交易](#postgresql-長時間交易) 所示結束它，因為 vacuum 無法移除仍被保留的資料列。

:::tabs
@tab Docker Compose
查看無效資料列最多的資料表、每個資料表上次執行 vacuum 的時間，以及 autovacuum 是否開啟：

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

對發現指出的資料表執行 vacuum：

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

如果這種情況再次發生，請檢查 PostgreSQL 和該資料表是否都開啟了 autovacuum。
@tab Kubernetes
查看無效資料列最多的資料表、每個資料表上次執行 vacuum 的時間，以及 autovacuum 是否開啟：

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

對發現指出的資料表執行 vacuum：

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

如果這種情況再次發生，請檢查 PostgreSQL 和該資料表是否都開啟了 autovacuum。
:::

### PostgreSQL 交易 ID 年齡

PostgreSQL 會為交易編號，而且必須在編號用完之前凍結舊的資料列。當 autovacuum 跟不上時，最舊的交易 ID 會逐漸接近上限，到達上限時 PostgreSQL 會停止接受寫入以保護資料。常見的原因：autovacuum 已關閉或太慢，或一個長時間開啟的交易使它無法凍結資料列。

:::tabs
@tab Docker Compose
查看每個資料庫的年齡、最舊的資料表，以及一直開啟的交易：

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

以 `pg_terminate_backend(<pid>)` 結束已開啟數小時的交易，並凍結最舊的資料表：

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
查看每個資料庫的年齡、最舊的資料表，以及一直開啟的交易：

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

以 `pg_terminate_backend(<pid>)` 結束已開啟數小時的交易，並凍結最舊的資料表：

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL 磁碟

PostgreSQL 的磁碟區快滿了，或 PostgreSQL 因為磁碟已滿而拒絕了一次寫入。每個事件、警示、監測器狀態變更和待命事件都儲存在 PostgreSQL 中。一旦它的磁碟滿了，它會拒絕每次寫入，而在無法寫入 WAL 時就會停止：OneUptime 也會隨之停止。OneUptime 會把每個資料庫和 WAL 與磁碟區的大小相比：使用率達 80% 起值得查看，達 90% 起就是需要修正的問題。**健康狀態 > 容量** 也會寄電子郵件給主要管理員。在任何安裝上，被拒絕的寫入會在最後一次之後持續回報 10 分鐘。當沒有任何東西使用的複寫槽在磁碟區上保留 WAL 時，發現會指出它：請參閱 [PostgreSQL 複寫槽](#postgresql-複寫槽)。

:::tabs
@tab Docker Compose
隨附的 PostgreSQL 把資料保存在 `postgres` 磁碟區中，位於伺服器自己的磁碟上，而 **ClickHouse 磁碟** 發現已經在監看這個磁碟。查看磁碟有多滿，以及是什麼占用了空間：

```bash
df -h
echo "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY pg_database_size(datname) DESC; SELECT pg_size_pretty(sum(size)) AS wal FROM pg_ls_waldir();" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

釋出伺服器磁碟上的空間，或擴充磁碟。當 PostgreSQL 有自己的磁碟時，請在 `config.env` 中把 `POSTGRES_VOLUME_SIZE_BYTES` 設為它的大小（`500G`、`500Gi` 或位元組數），然後執行 `npm start`，讓 OneUptime 能說出它有多滿。擴充磁碟時請再次設定它。
@tab Kubernetes
chart 會告訴 OneUptime PostgreSQL 磁碟區的大小：`postgresql.primary.persistence.size`（預設為 25Gi），或使用 CloudNativePG 時的 `postgresOperator.cnpg.persistence.size`。若是你自己的 PostgreSQL，請把 `externalPostgres.volumeSize` 設為其磁碟的大小。查看磁碟區有多滿，以及它的 StorageClass 是否能擴充它：

```bash
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

在你的 Helm values 中調高大小，然後執行 `helm upgrade`：當 StorageClass 允許擴充磁碟區時，磁碟區會就地擴充。請在你自己的 PostgreSQL 執行的地方擴充它的磁碟，然後把 `externalPostgres.volumeSize` 設為新的大小。
:::

### PostgreSQL 複寫槽

複寫槽會保留其備援伺服器或取用端尚未接收的每個 WAL 區段。當不再有任何東西使用該槽時，例如已移除的備援伺服器，或已停止的備份或變更資料擷取工具，它會永久保留這些區段，而 PostgreSQL 的磁碟會被填滿。發現會指出沒有任何東西使用、且保留超過 1 GB WAL 的槽，並在超過 10 GB 或磁碟區的五分之一時視為需要修正的問題。只有在不再有任何東西需要它時才刪除它。如果備援伺服器或工具仍需要它，請讓它恢復運作，好讓它趕上進度。

:::tabs
@tab Docker Compose
列出這些槽、每個槽是否有東西在使用，以及每個槽保留的 WAL：

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

刪除發現指出的槽：

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
列出這些槽、每個槽是否有東西在使用，以及每個槽保留的 WAL：

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

刪除發現指出的槽：

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

使用你自己的 PostgreSQL 時，請用你自己的用戶端執行相同的陳述式。
:::

### PostgreSQL 唯讀複本

OneUptime 會把唯讀查詢傳送到唯讀複本，但複本沒有回應，因此這些查詢改送到主要伺服器。沒有任何資料遺失，但所有工作都由主要伺服器承擔。

:::tabs
@tab Docker Compose
`config.env` 中的 `DATABASE_READ_REPLICA_HOST` 和 `DATABASE_READ_REPLICA_PORT` 指定複本。查看它們的值，以及應用程式無法連線到它的原因：

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs --services=app | grep -i replica
```

啟動複本或修正它的位址，然後執行 `npm start`。若要停止使用它，請清空 `DATABASE_READ_REPLICA_HOST` 並執行 `npm start`。
@tab Kubernetes
使用 CloudNativePG 時，當 `postgresOperator.cnpg.instances` 大於 1，chart 會讓 OneUptime 指向它的唯讀 Service。使用你自己的 PostgreSQL 時，`externalPostgres.readReplica.host` 和 `externalPostgres.readReplica.port` 指定複本。查看複本是否在執行：

```bash
kubectl get pods -l cnpg.io/cluster
kubectl logs deploy/my-oneuptime-app --tail=200 | grep -i replica
```

啟動複本或修正它的位址，然後執行 `helm upgrade`。若要停止使用它，請設定 `postgresOperator.cnpg.readReplica.enabled: false`，或清空 `externalPostgres.readReplica.host`。
:::

### PostgreSQL 工作階段設定

OneUptime 在連線時會向 PostgreSQL 要求 `lock_timeout` 和 `jit=off`。PostgreSQL 前面的連線集區工具（例如你自己的 PgBouncer）丟棄了它們，因此查詢可能會無止境地等待鎖定。

:::tabs
@tab Docker Compose
用你自己的用戶端透過連線集區工具連線，並執行 `SHOW lock_timeout; SHOW jit;` 查看工作階段得到的值。在資料庫上設定它們，這樣無論連線集區工具丟棄什麼，每個工作階段都會有它們：

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

或在你的 PgBouncer 設定中，把 `options` 加入 `ignore_startup_parameters`。
@tab Kubernetes
chart 自己的 PgBouncer 已經會傳遞它們（`pgbouncer.ignoreStartupParameters`），而它的 PostgreSQL 隨附 `lock_timeout`。使用你自己的連線集區工具或 PostgreSQL 時，請在資料庫上設定它們：

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

若是外部 PostgreSQL，請用你自己的用戶端執行相同的陳述式。
:::

### PostgreSQL TLS 憑證

OneUptime 透過 TLS 連線到 PostgreSQL，但不檢查 PostgreSQL 的憑證。連線是加密的，但能介入兩者之間的人可以假冒資料庫，並讀取 OneUptime 傳送給它的內容。一旦開始檢查憑證，OneUptime 只會在你提供的 CA（若未提供則為公開 CA）為它所連線的主機簽署了該憑證時才連線。

:::tabs
@tab Docker Compose
查看 `config.env` 要求的內容：

```bash
grep -E '^DATABASE_SSL_(ENABLED|REJECT_UNAUTHORIZED|CA)=' config.env
```

設定 `DATABASE_SSL_REJECT_UNAUTHORIZED=true`，除非 PostgreSQL 的憑證由公開 CA 簽署，否則請把簽署它的 CA 放在 `DATABASE_SSL_CA` 中，然後執行 `npm start`。當憑證未通過時，OneUptime 不會連線，而應用程式的日誌會說明原因：

```bash
npm run logs --services=app | grep "TLS verification of PostgreSQL"
```
@tab Kubernetes
查看應用程式從你的 values 得到什麼：

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

設定 `externalPostgres.ssl.verify: true`，除非 PostgreSQL 的憑證由公開 CA 簽署，否則請把簽署它的 CA 放在 `externalPostgres.ssl.ca` 中，然後執行 `helm upgrade`。當憑證未通過時，OneUptime 不會連線，而應用程式和 migrate Job 的日誌會說明原因：

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS verification of PostgreSQL"
```
:::

## Valkey 健康狀態

### Valkey 淘汰策略

當 Valkey 的 `maxmemory-policy` 不是 `noeviction` 時，它會丟棄鍵值以騰出空間。背景工作佇列及其鎖定存放在 Valkey 中，因此它可能會不聲不響地丟棄一個工作或一個鎖定。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli CONFIG GET maxmemory-policy'
```

OneUptime 自己的 Valkey 以 `noeviction` 啟動。使用你自己的 Valkey 時，請在它的設定中設定 `maxmemory-policy noeviction`。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli CONFIG GET maxmemory-policy
```

chart 的 Valkey 以 `noeviction` 啟動：如果你設定了 `valkey.commonConfiguration`，請保留它。使用你自己的 Valkey 或代管的 Valkey 時，請在那裡設定 `maxmemory-policy noeviction`。
:::

### Valkey 記憶體

Valkey is close to its `maxmemory`, or has none. Once full it refuses writes: background jobs cannot be queued, and telemetry is refused.

OneUptime Health judges it by one rule in its findings, on **Health > Capacity** and in its emails, and in the outage notifications. From 70% of `maxmemory` it is worth a look: Capacity says it is near its limit and emails the master admins. From 85% it is something to fix: OneUptime refuses telemetry there (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`, which is something to fix from its own line when you set it lower), the Capacity email is marked critical, and an outage notification goes out. The notification says it is over once Valkey is back under 70%. A Valkey with no `maxmemory` is worth a look too: it grows until its server runs out of memory, and is then killed.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

調高 `config.env` 中的 `VALKEY_MAX_MEMORY`（空白時為 `2gb`），然後執行 `npm start`。如果佇列持續增長，表示背景工作程式落後了：請參閱 [沒有伺服器處理佇列時](/docs/self-hosted/architecture#沒有伺服器處理佇列時)。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

調高 `valkey.master.resources.limits.memory`（Valkey 的 `maxmemory` 是它的一部分），或設定 `valkey.maxmemory`。若要把佇列與快取分開，請設定 `valkey.queue.enabled: true`。然後執行 `helm upgrade`。
:::

### Valkey 鍵值淘汰

Valkey 已丟棄鍵值以騰出空間，連帶丟棄了背景工作、速率限制計數器或鎖定。這會在淘汰策略不是 `noeviction` 且記憶體已滿時發生。請兩者都修正，如 [Valkey 淘汰策略](#valkey-淘汰策略) 和 [Valkey 記憶體](#valkey-記憶體) 所示。

Valkey counts the keys it evicted from the moment it started. OneUptime Health tells you how many it evicted in the last 30 minutes, with the count since it started: it keeps a reading of Valkey's counters in Valkey every few minutes, and compares them. Half an hour after the last eviction the finding goes away, and so does the outage notification, with no restart of Valkey. Without an earlier reading, a count on a Valkey that started less than an hour ago counts as recent; one on a Valkey that has run longer is not said, as OneUptime cannot tell when it happened.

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

### Valkey 拒絕的連線

Valkey 因為達到 `maxclients` 而拒絕了連線。應用程式、背景工作程式和探測器的每條連線都算在內。

As with evicted keys, OneUptime Health tells you how many it refused in the last 30 minutes, and the finding goes away half an hour after the last one. From 100 in that time it is something to fix.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO clients' | grep -E 'connected_clients|maxclients'
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep rejected_connections
```

減少 `app` 和 `worker` 容器的數量，或在你自己的 Valkey 設定中調高 `maxclients`。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO clients | grep -E 'connected_clients|maxclients'
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep rejected_connections
```

調低應用程式、背景工作程式和遙測寫入器最多可擴充到的副本數，或用 `valkey.commonConfiguration` 調高 `maxclients`，然後執行 `helm upgrade`。
:::

### Valkey 持久化

Valkey 無法寫入它的磁碟。在它能寫入之前，它可能會以 `MISCONF` 錯誤拒絕每次寫入。常見的原因：磁碟已滿、它無法寫入的磁碟區，或不允許它 fork 的主機。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep -E 'status|last_bgsave|aof_last'
npm run logs --services=valkey
df -h
```

釋出伺服器上的空間。如果日誌指出 fork 失敗，請在主機上用 `sysctl` 設定 `vm.overcommit_memory = 1`。然後執行 `npm start`。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep -E 'status|last_bgsave|aof_last'
kubectl logs my-oneuptime-valkey-0 -c valkey --tail=200
```

磁碟區已滿：調高 `valkey.master.persistence.size`，然後執行 `helm upgrade`。
:::

### Valkey restarted

The Valkey that holds OneUptime's queues restarted in the last day: its container or pod was restarted, killed for its memory or moved to another node, or its server rebooted. By default Valkey keeps nothing on disk, so it comes back empty, and every job that waited in it is lost: notifications not yet sent, such as the emails, SMS and calls for an incident just opened, workflow runs, retries waiting their turn, and monitor results and telemetry not yet processed. Scheduled jobs are not lost: each OneUptime server adds them again when Valkey is back.

The finding says when Valkey restarted, for a day after. When Valkey keeps an append-only file, it says the queued jobs were kept. When Valkey loses what it held while OneUptime runs, OneUptime also records which queues held jobs and how many, and the telemetry lost finding and the Downtime and lost telemetry card name them.

Keeping the jobs has a cost: Valkey writes every change to disk, in an append-only file synced every second, which takes disk space and adds a little latency on a slow disk. On Kubernetes its memory limit is also set lower, to leave room for rewriting the file.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs --services=valkey
```

To keep the queued jobs across a restart, set `VALKEY_APPEND_ONLY=yes` in `config.env`, then run `npm start`. Valkey restarts once to turn it on, and that restart does not keep what it held.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

To keep the queued jobs across a restart, run the queues on a Valkey of their own kept on disk (`valkey.queue.enabled: true`), or set `valkey.master.persistence.enabled: true`, on a fast disk, then run `helm upgrade`. Kubernetes does not let an upgrade add a volume to the Valkey StatefulSet, so before that delete the StatefulSet and leave its pod running: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`.
:::

## ClickHouse 健康狀態

### ClickHouse 寫入背壓

ClickHouse 正在拒絕寫入，因此 OneUptime 會暫緩遙測資料，而它的背景工作程式會等待。常見的原因：它的磁碟快滿了、合併落後了（[ClickHouse 活躍分區塊](#clickhouse-活躍分區塊)），或同時執行太多寫入。

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs --services=clickhouse
```

釋出磁碟空間，然後調低 `config.env` 中的 `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS`，讓同時執行的寫入變少，並執行 `npm start`。
@tab Kubernetes
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

磁碟快滿時調高 `clickhouse.persistence.size`，並調低 `app.telemetryFanInMaxConcurrentInserts`（使用 `worker.enabled` 時也調低 `worker.telemetryFanInMaxConcurrentInserts`），讓同時執行的寫入變少。然後執行 `helm upgrade`。
:::

在 OneUptime 健康狀態的 **ClickHouse** 頁面上，**ClickHouse 容量** 顯示磁碟和每個資料表保存的內容，而 **Mutation 與合併** 顯示正在執行的合併，以及限制寫入和合併的設定。

### ClickHouse 變更任務

ClickHouse 無法執行 mutation，也就是保留期和清除所使用的 `ALTER TABLE ... DELETE` 和 `UPDATE` 陳述式。失敗的 mutation 會重試，並擋住其資料表上排在它之後的 mutation。

OneUptime 健康狀態的 **ClickHouse** 頁面會在 **Mutation 與合併** 下列出它們（所有版本皆有）：ClickHouse 尚未完成的每個 mutation、每個失敗的原因，以及終止它的陳述式。請修正讓它失敗的原因，通常是磁碟已滿。若要終止無法成功的 mutation，請像下面那樣用 `clickhouse-client` 執行它的陳述式。

:::tabs
@tab Docker Compose
列出失敗的 mutation，以及每個失敗的原因：

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

修正 `latest_fail_reason` 指出的問題，通常是磁碟已滿。若要停止無法成功的 mutation，請把頁面顯示的陳述式放在引號之間：

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
列出失敗的 mutation，以及每個失敗的原因：

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

修正 `latest_fail_reason` 指出的問題，通常是磁碟已滿。若要停止無法成功的 mutation，請把頁面顯示的陳述式放在引號之間：

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
:::

### ClickHouse 活躍分區塊

每次寫入都會寫出一個 part，而 ClickHouse 會在背景合併 parts。活躍 parts 太多的分割區表示合併落後了；達到 300 個時，ClickHouse 會拒絕寫入該分割區。常見的原因：許多小型寫入，或 ClickHouse 的 CPU 或磁碟速度不足以進行合併。

:::tabs
@tab Docker Compose
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime 已經會批次處理遙測寫入。讓批次更大、更少：調高 `config.env` 中的 `TELEMETRY_FANIN_MAX_WAIT_MS` 並調低 `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS`，然後執行 `npm start`。如果合併仍然落後，請給伺服器更多 CPU。
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime 已經會批次處理遙測寫入。讓批次更大、更少：調高 `app.telemetryFanInMaxWaitMs` 並調低 `app.telemetryFanInMaxConcurrentInserts`（使用 `worker.enabled` 時，`worker` 下的同名設定也一樣）。用 `clickhouse.resources` 給 ClickHouse 更多 CPU。然後執行 `helm upgrade`。
:::

### ClickHouse 磁碟

ClickHouse 的磁碟快滿了。滿了之後，ClickHouse 會停止儲存遙測資料。

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
df -h
```

給伺服器的磁碟更多空間，或讓 OneUptime 保留更少資料：在 OneUptime 健康狀態的 **ClickHouse** 頁面上，於 **ClickHouse 容量原則** 下開啟自動清除，並縮短傳送最多資料的專案的保留期。
@tab Kubernetes
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl get pvc
```

調高 `clickhouse.persistence.size` 並執行 `helm upgrade`：當儲存類別允許時，chart 會就地擴充磁碟區。或在 OneUptime 健康狀態的 **ClickHouse** 頁面上，於 **ClickHouse 容量原則** 下開啟自動清除。
:::

預計很快會滿的磁碟有相同的修正方法：[磁碟何時會滿](/docs/self-hosted/clickhouse-disk#磁碟何時會滿) 說明 OneUptime 如何預測。

### ClickHouse 結構描述

每次升級都會讓 ClickHouse 的資料表與該版本的模型同步。同步只會新增：類型與模型不同的欄位會保持原樣，而無法建立的具體化檢視會被略過，因此該檢視所填入的遙測資料會停止填入。OneUptime 健康狀態的 **移轉** 頁面會列出最近一次同步無法完成的項目。該版本的資料移轉仍可能變更它。當沒有剩下任何資料移轉時，請在 OneUptime 的 GitHub 上開一個 issue，附上該頁面列出的內容：變更欄位或重建檢視是資料移轉的工作。

:::tabs
@tab Docker Compose
OneUptime 在啟動時同步結構描述。閱讀同步記錄的內容，以及該欄位在 ClickHouse 中的類型：

```bash
npm run logs --services=app | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
chart 的 migrate Job 會同步結構描述，每次 `helm upgrade` 一次。閱讀同步記錄的內容，以及該欄位在 ClickHouse 中的類型：

```bash
kubectl logs -l app=my-oneuptime-migrate --tail=-1 | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

使用 `migrate.enabled: false` 時，應用程式 Pod 會在啟動時同步它：請改為閱讀 `kubectl logs deploy/my-oneuptime-app --tail=2000`。
:::

### 未儲存的稽核日誌項目

背景工作程式會把每個稽核日誌項目儲存在 ClickHouse 中，並在 ClickHouse 拒絕時持續重試大約一天。發現會說明至少還有多少項目尚未儲存：稽核日誌的佇列會保留存放這些項目的工作（最新的 10,000 個工作），直到主要管理員重試或捨棄它們，而這些項目沒有儲存在其他任何地方。請先找出 ClickHouse 拒絕寫入的原因，例如磁碟沒有空間：請參閱 [當 ClickHouse 拒絕遙測資料時](/docs/self-hosted/clickhouse-disk#當-clickhouse-拒絕遙測資料時)。一旦它接受寫入，請在 Admin Dashboard 中 **OneUptime 健康狀態** 的第一頁上，於此發現下方選擇 **重試**。**捨棄** 會永久移除它們。請參閱 [稽核日誌項目無法儲存時](/docs/self-hosted/architecture#稽核日誌項目無法儲存時)。

:::tabs
@tab Docker Compose
`npm run doctor` 會說明有多少項目未儲存，直到它們被儲存或捨棄為止：

```bash
npm run doctor
```
@tab Kubernetes
`helm test` 會說明有多少項目未儲存，直到它們被儲存或捨棄為止：

```bash
helm test my-oneuptime --logs
```
:::

## 遙測與時鐘

### 遙測資料被拒絕

OneUptime 會拒絕它跟不上的遙測資料，並告訴傳送者稍後重試。當佇列 Valkey 使用超過其記憶體的 `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` 時，它會拒絕每個專案的遙測資料；當某個專案的某類遙測資料有超過 `TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT` 個批次在等待時，它會拒絕該專案的這類遙測資料。無論哪種情況，監測器都會繼續檢查。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs --services=app
```

對所有專案：用 `config.env` 中的 `VALKEY_MAX_MEMORY` 給 Valkey 更多記憶體，然後找出佇列為何保存這麼多資料：背景工作程式落後了，或 ClickHouse 拒絕它們儲存的內容。對單一專案：在它的 **擷取預算** 頁面上設定預算，或調高 `config.env` 中的 `TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT`。然後執行 `npm start`。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

對所有專案：調高 `valkey.master.resources.limits.memory`（若佇列有自己的 Valkey，則為 `valkey.queue.master.resources.limits.memory`），然後找出佇列為何保存這麼多資料：背景工作程式落後了，或 ClickHouse 拒絕它們儲存的內容。對單一專案：在它的 **擷取預算** 頁面上設定預算，或調高 `telemetry.projectQueueLimit`。然後執行 `helm upgrade`。
:::

### 時鐘不一致

OneUptime 應用程式的時鐘與某個資料存放區的時鐘不同。OneUptime 會比較兩者寫入的時間，因此監測器和探測器可能看起來延遲或離線，而圖表可能缺少資料。請在每個時鐘不準的地方，用 chrony 或 systemd-timesyncd 開啟時間同步。

:::tabs
@tab Docker Compose
容器使用主機的時鐘。在伺服器上檢查它，如果資料存放區在其他地方執行，也在資料存放區的主機上檢查：

```bash
timedatectl status
```

`System clock synchronized: no`：開啟時間同步，例如 `sudo timedatectl set-ntp true`。
@tab Kubernetes
Pod 使用其節點的時鐘。把應用程式和每個資料存放區的時鐘與你的時鐘比較：

```bash
date -u
kubectl exec deploy/my-oneuptime-app -- date -u
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- date -u
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- date -u
kubectl exec my-oneuptime-valkey-0 -c valkey -- date -u
```

在每個時鐘不準的節點上開啟時間同步，如果資料存放區在叢集外執行，也在它的主機上開啟。
:::

## 探測器

### 探測器批次設定

探測器執行許多監測工作程式，每個一次只擷取少量監測器，因此它向 PostgreSQL 要求工作的次數遠多於所需。使用較少的工作程式、讓每個擷取更多監測器，就能用更少的查詢檢查同樣多的監測器。

:::tabs
@tab Docker Compose
`config.env` 設定 OneUptime 執行的兩個探測器：調高 `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`（例如調到 `50`）並調低 `GLOBAL_PROBE_1_MONITORING_WORKERS`，`GLOBAL_PROBE_2_` 也一樣。然後執行 `npm start`。你自己執行的探測器使用 `PROBE_MONITOR_FETCH_LIMIT` 和 `PROBE_MONITORING_WORKERS`。
@tab Kubernetes
在你的 Helm values 中調高 `probes.<name>.monitorFetchLimit`（例如調到 `50`）並調低 `probes.<name>.monitoringWorkers`，然後執行 `helm upgrade`。你自己執行的探測器使用 `PROBE_MONITOR_FETCH_LIMIT` 和 `PROBE_MONITORING_WORKERS`。
:::

### 探測器 ICMP Ping

探測器無法傳送原生 ICMP ping，因此 Ping 監測器會改用備援方式或失敗。探測器需要 `NET_RAW` 功能，或包含其使用者的 `net.ipv4.ping_group_range`。

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
```

OneUptime 的探測器 `probe-1` 和 `probe-2` 已獲得 `NET_RAW`。你自己執行的探測器：在它的 `docker run` 中加上 `--cap-add NET_RAW`，或在它的 Compose 服務中加上 `cap_add: [NET_RAW]`。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

chart 會給它的探測器 `NET_RAW`。丟棄它的 Pod Security 准入層級或原則會讓 ping 無法運作：請為探測器的 Pod 允許它，或在 Pod 的安全性內容中把 sysctl `net.ipv4.ping_group_range` 設為 `0 2147483647`。
:::

### 探測器合成瀏覽器

探測器無法可靠地執行合成瀏覽器檢查：缺少 Chromium，或 `/dev/shm` 對它來說太小。

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
sh Scripts/Install/WithConfig.sh docker compose exec probe-1 df -h /dev/shm
```

OneUptime 的探測器映像檔內含 Chromium。給探測器至少 512 MiB 的共用記憶體：`config.env` 中的 `GLOBAL_PROBE_1_SHM_SIZE`（或 `GLOBAL_PROBE_2_SHM_SIZE`），空白時為 `512m`。然後執行 `npm start`。
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-probe-one -- df -h /dev/shm
```

chart 會掛載一個以記憶體為後盾、大小為 `probes.<name>.syntheticMonitorSharedMemorySizeLimit` 的 `/dev/shm`，空白時為 `512Mi`：如果檢查用完了共用記憶體，請調高它，然後執行 `helm upgrade`。請使用 OneUptime 隨附的探測器映像檔，它內含 Chromium。
:::

### 探測器複本健康狀態

探測器的副本出了問題，因此它們的監測器會延遲檢查或完全不檢查。每種問題都是一個獨立的發現：它會以主機名稱指出副本，以及處理該種問題的那一項設定。在 OneUptime 健康狀態的 **全域探測器** 頁面上，**探測器副本** 下會列出每個已連線探測器的每個副本，以及它的主機名稱、版本、上次回報的時間和它的問題。

- **結果被捨棄**：探測器無法把檢查結果交給 OneUptime。OneUptime 正在重新啟動或無法連線，或在佇列已滿時回應忙碌，而探測器的日誌會說明是哪一種。探測器的任何設定都無法找回它們：請修正該問題，然後重新啟動探測器，因為計數是從它啟動時開始算的。
- **合成檢查等待中**：它的合成檢查比它一次能執行的還多。讓它執行更多，並給它所需的記憶體：每個最多 1.5 GiB。
- **裝置輪詢等待中**：它一次輪詢的網路裝置已達上限。讓它輪詢更多，並給它相應的 CPU。
- **CPU 不足**：它會停頓，因此它的檢查可能逾時，而它們的監測器看起來像是停機。給它更多 CPU。

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
docker stats --no-stream
```

在 `config.env` 中為 `probe-1` 設定這些，或為 `probe-2` 以 `GLOBAL_PROBE_2_` 設定相同的項目，然後執行 `npm start`：

- 合成檢查等待中：調高 `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`。設定之後，`npm start` 不會為探測器設定記憶體上限，因此伺服器需要有足夠的記憶體。
- 裝置輪詢等待中：調高 `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`。
- CPU 不足：探測器沒有 CPU 設定。給伺服器更多 CPU，或調低 `GLOBAL_PROBE_1_MONITORING_WORKERS`。
@tab Kubernetes
```bash
kubectl top pods -l app=my-oneuptime-probe-one
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

在你的 Helm values 中設定這些，然後執行 `helm upgrade`：

- 合成檢查等待中：調高 `probes.<name>.syntheticMonitorMaxConcurrency`，並相應調高 `probes.<name>.resources.limits.memory`，每個約 1.5 GiB。探測器一次執行的數量以其記憶體上限能容納的為準，最多 4 個：當上限讓它執行得較少時，請調高上限。
- 裝置輪詢等待中：調高 `probes.<name>.networkDevicePollConcurrency`。
- CPU 不足：調高 `probes.<name>.resources.requests.cpu`，如果它有 CPU 上限，也一併調高。
:::

你自己執行的探測器使用 `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`、`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` 和 `PROBE_MONITORING_WORKERS`。

### 探測器時鐘

全域探測器報到時，它的時鐘與 OneUptime 的時鐘相差超過 30 秒，相差多少由發現指出。它為使用一次性代碼登入的監測器產生的代碼可能會失敗，而它在檢查上標記的時間也會偏差同樣多。超過五分鐘時，就是需要修正的發現。請在探測器執行的地方，用 chrony 或 systemd-timesyncd 開啟時間同步。

:::tabs
@tab Docker Compose
OneUptime 的探測器 `probe-1` 和 `probe-2` 使用伺服器的時鐘。檢查它：

```bash
timedatectl status
```

`System clock synchronized: no`：開啟時間同步，例如 `sudo timedatectl set-ntp true`。
@tab Kubernetes
探測器的 Pod 使用其節點的時鐘。把探測器的時鐘與應用程式的時鐘比較：

```bash
kubectl exec deploy/my-oneuptime-probe-one -- date -u
kubectl exec deploy/my-oneuptime-app -- date -u
```

在時鐘不準的節點上開啟時間同步。
:::

### 探測器網際網路存取

全域探測器曾連上網際網路，之後失去連線。它在啟動時以及每十分鐘，會透過自己的代理設定以 HTTPS 詢問知名網站，而從發現所示的時間起，它一個也沒連上。在它再次連上之前，它會保留對公開位址的失敗檢查結果，讓這些監測器維持原本的狀態，而不是各自開啟一個事件，同時它仍會回報對私人位址的檢查。**測試監測器** 的執行永遠不會被保留。請恢復探測器通往網際網路的途徑：它的防火牆規則、代理（`HTTP_PROXY`、`HTTPS_PROXY`）、DNS 解析器和 NAT 閘道。自啟動以來從未連上這些網站的探測器，會被視為處於隔離網路中，並像以前一樣回報失敗的檢查。你自己執行的探測器在設定 `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` 時會全部回報。

探測器的日誌會說明它何時失去存取、原因，以及它何時再次連上網際網路：

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1 | grep -i internet
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=500 | grep -i internet
```
:::

### 探測器一致性

全域探測器在過去 10 分鐘內，對其他探測器看到為正常運作的監測器，大部分檢查都失敗了，因此比起監測器本身，更可能是從這個探測器到這些監測器的路徑出了問題。只計算有兩個以上探測器檢查的監測器。比較這個探測器與其他探測器能連到的地方：它的防火牆規則、代理、DNS 解析器，以及通往這些監測器位址的路由。它的日誌會說明每次檢查失敗的原因：

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```
:::

### 全域探測器停止回報

全域探測器從發現所示的時間起就沒有回報，而另一個全域探測器仍在回報。它的監測器只由其他探測器檢查，而沒有其他探測器檢查的監測器則完全不會被檢查：發現會說明各有多少。常見的原因：它的容器或 Pod 已停止或不斷重新啟動、它無法連到 OneUptime 的位址，或伺服器已不再認得它的金鑰。如果你不再執行它，請在 **設定 > 全域探測器** 下用 **移動監測器** 把它的監測器移到另一個全域探測器，然後在那裡刪除它。

:::tabs
@tab Docker Compose
查看它是否在執行，並閱讀它停止的原因：

```bash
npm run ps
npm run logs --services=probe-1
```

然後執行 `npm start` 再次啟動它。若是第二個探測器，請使用 `probe-2`。
@tab Kubernetes
查看它是否在執行，並閱讀它停止的原因：

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

然後用 `kubectl rollout restart deploy/my-oneuptime-probe-one` 再次啟動它。Helm values 的 `probes` 中的每個探測器都以 `my-oneuptime-probe-<key>` 執行。
:::

## 位址與憑證

**Network & domains**, under **OneUptime Health** in the Admin Dashboard, shows on one page what this section checks, with the fix of each thing that fails: your address opened the way visitors open it (its name, the host name and HTTPS it reaches OneUptime with, WebSockets, requests of 50 MB, OTLP over gRPC, HSTS and the certificate people get), how OneUptime tells visitors' addresses apart, every project's custom domains and why their certificates fail to renew, and each service outside the server that its settings use, reached directly or through your outbound proxy. It asks only the hosts your settings name. Opening the page shows what the checks last found, and runs them when none ran in the last day; **Run again** runs them now. **Copy for support** copies all of it, and the Support Bundle carries the same in `networkAndDomains`.

### 共用訪客位址

好幾個人從同一個私人網路位址登入。OneUptime 以位址計算訪客，因此會把他們算成一個人：一個人的登入失敗可能會把其他人鎖在外面。通常是 OneUptime 前面的某個東西，把每位訪客都以它自己的位址交給 OneUptime。如果這些人共用一台電腦或一個 VPN，就不需要變更任何東西。

你自己的代理可以把每位訪客的位址傳遞下去，但只有在代理是唯一入口時，OneUptime 才能信任它：任何繞過代理連到 OneUptime 的人，都能選擇 OneUptime 看到的位址。因此請先讓代理成為唯一入口，然後再把它算進去。

:::tabs
@tab Docker Compose
沒有你自己的代理時，原因就是 Docker：它把所有透過 IPv6 連入的人，都以同一個位址交給 OneUptime。請依照 [訪客位址](/docs/installation/docker-compose#訪客位址) 所示，為 OneUptime 的網路開啟 IPv6。

在這台伺服器上位於你自己的代理後面時，請只在 loopback 位址上發布 OneUptime 的連接埠，讓訪客只能透過代理連到它。然後把代理算進去：

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
TRUSTED_PROXY_HOPS=2
```

`TRUSTED_PROXY_HOPS=2` counts your proxy and OneUptime's ingress: add one for each further proxy that appends to `X-Forwarded-For`, such as a CDN. Then run `npm start`. With the proxy on another machine, let only the proxy reach ports 80 and 443, with your firewall. [Use your own reverse proxy](/docs/installation/docker-compose#使用你自己的反向代理) has each step. A load balancer that ends each connection itself, such as DigitalOcean's or Hetzner's, adds no `X-Forwarded-For`: have it send the PROXY protocol, and set `INGRESS_PROXY_PROTOCOL=true` with its addresses in `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`, as [Behind a load balancer that sends the PROXY protocol](/docs/installation/docker-compose#behind-a-load-balancer-that-sends-the-proxy-protocol) shows.
@tab Kubernetes
當 chart 的閘道 Service 是 `LoadBalancer` 或 `NodePort` 時，請在通往閘道的路上保留每位訪客的位址。在你的 Helm values 中設定以下內容，然後執行 `helm upgrade`：

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

在你自己的 ingress 控制器（`ingress.enabled`）後面時，請改為在控制器自己的 Service 上設定 `externalTrafficPolicy: Local`。chart 會讓閘道的 Service 成為內部 Service，使控制器成為唯一入口，並為控制器的類別設定 `trustedProxyHops`。

A load balancer that ends the connection itself, such as an AWS Classic Load Balancer, shows its own address whatever the policy: have it send the PROXY protocol, and set `nginx.proxyProtocol.enabled: true` with its addresses in `nginx.proxyProtocol.trustedAddresses`, as [Behind a load balancer that sends the PROXY protocol](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) in the chart's guide shows; or put an ingress controller that reads the PROXY protocol in front, and bring people in through the chart's Ingress. Do not raise `trustedProxyHops` to make up for a shared address: past the proxies a visitor really passes through, it reads an entry the visitor writes.
:::

### 即時更新

Pages update on their own through a connection to `/realtime/socket`. A proxy in front of OneUptime that does not pass the `Upgrade` and `Connection` headers on stops WebSockets; one that closes connections that stay open cuts them; one that spreads a page's long-polling requests across App servers breaks the fallback. When none of a whole day's connections had a WebSocket, OneUptime says a proxy in front of it blocks WebSockets, with the fix for the proxy [the address check](#the-proxy-in-front-of-oneuptime) last named; one WebSocket connection clears it.

:::tabs
@tab Docker Compose
你的代理必須為 `/realtime/socket` 傳遞 `Upgrade` 和 `Connection` 標頭，並讓連線保持開啟超過一分鐘。[設定代理](/docs/installation/docker-compose#設定代理) 有 Caddy、NGINX 和 Traefik 的設定。
@tab Kubernetes
OneUptime 的閘道會傳遞 WebSocket。在你自己的 ingress 控制器後面時，請把它的讀取和傳送逾時調高到一分鐘以上，並讓它傳遞 WebSocket：請參閱 [即時更新無法到達瀏覽器](/docs/installation/kubernetes#即時更新無法到達瀏覽器)。
:::

### The proxy in front of OneUptime

`npm run doctor` and `diagnose.sh` have OneUptime open the address people open, through whatever stands in front of it, the way browsers and exporters do. Each thing that does not get through is a finding, with the line to change in the proxy that answered:

- **The host name.** OneUptime tells its own address, status pages and custom domains apart by the `Host` header, so the proxy must pass on the one the browser sent. Nginx: `proxy_set_header Host $host;`. Apache: `ProxyPreserveHost On`.
- **HTTPS.** A proxy that ends TLS must send `X-Forwarded-Proto: https`, or OneUptime writes `http://` links and does not keep sign-in cookies on HTTPS. Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`.
- **WebSockets.** Live updates open a WebSocket on `/realtime/`. Without one, pages fall back to long-polling, which is slower and needs each page's requests to reach the same App server. Nginx: `proxy_http_version 1.1;`, `proxy_set_header Upgrade $http_upgrade;` and `proxy_set_header Connection "upgrade";`. Cloudflare: **WebSockets**, under **Network**.
- **Requests of 50 MB.** OneUptime takes requests of up to 50 MB: attachments, probes' screenshots, telemetry batches. Nginx refuses more than 1 MB unless told otherwise: `client_max_body_size 50M;`. ingress-nginx: the annotation `nginx.ingress.kubernetes.io/proxy-body-size: 50m`.
- **OTLP over gRPC.** Nothing to change unless exporters send OTLP over gRPC to this address. Then the proxy must speak HTTP/2 and pass `/opentelemetry.proto.collector.` on to port 4317, as [Through your own proxy](/docs/installation/docker-compose#through-your-own-proxy) shows.

OneUptime tells the proxy by its answers: its `Server` and `Via` headers, and its error pages. Nginx, ingress-nginx, Apache, Caddy, Traefik, HAProxy, Cloudflare, and AWS's and Google Cloud's load balancers each get their own line; any other gets the lines of the usual ones. The check sends about 55 MB through the proxy, of which OneUptime keeps nothing. A `HOST` of the server's own, such as `localhost`, is not checked.

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Change the line a finding names in your proxy, reload the proxy, then run `npm run doctor` again. [Configure the proxy](/docs/installation/docker-compose#設定代理) has configurations for Caddy and Nginx that let everything through. Without a proxy of your own, OneUptime's ingress answers, and lets everything through.
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` runs the check from an app pod, through whatever fronts the release: [Check your installation](/docs/installation/kubernetes#檢查你的安裝) says how to get it. The chart's gateway lets everything through, and so does an ingress controller of the `nginx` class (`ingress.enabled`), with the annotations the chart sets on its Ingress. For another class, add what its controller needs to `ingress.annotations` in your Helm values, then run `helm upgrade` and `diagnose.sh` again. A load balancer or CDN in front of the cluster is set up in its own console.
:::

### TLS 憑證

OneUptime 某個網域的憑證已過期，因此瀏覽器會拒絕它。OneUptime 會自行更新它從 Let's Encrypt 取得的憑證；更新失敗時，常見的原因是 DNS 記錄不再指向伺服器，或 Let's Encrypt 無法連到連接埠 80 和 443。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -dates
```

把網域的 DNS 記錄指向伺服器，對網際網路開放連接埠 80 和 443，然後執行 `npm start`。
@tab Kubernetes
```bash
kubectl describe certificate -A
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

把網域的 DNS 記錄指向叢集的負載平衡器，並讓 Let's Encrypt 能連到連接埠 80 和 443。使用 cert-manager 時，`kubectl describe certificate` 會說明它為何沒有更新。
:::

### TLS 憑證驗證

`NODE_TLS_REJECT_UNAUTHORIZED=0` turns off certificate checks for every HTTPS connection OneUptime makes, so anyone on the network can read and change what it sends. Trust the certificate authority your network uses instead, with one setting: [Trust your own certificate authority](/docs/self-hosted/private-network-access#trust-your-own-certificate-authority) has each step.

:::tabs
@tab Docker Compose
Remove `NODE_TLS_REJECT_UNAUTHORIZED` from the `docker-compose.override.yml` that sets it: `config.env` passes it, and `NODE_EXTRA_CA_CERTS`, to no container. Put your certificate authority's certificate in a PEM file on the server, and name it with `TRUSTED_CA_CERTIFICATES_FILE` in `config.env`. Then run `npm start`.
@tab Kubernetes
Set `ssl.skipVerification` to `false`, and remove `NODE_TLS_REJECT_UNAUTHORIZED` from any `extraEnv`. Give your certificate authority's certificate in `ssl.trustedCaBundle`, which mounts it in every pod that runs OneUptime's code. Then run `helm upgrade`.
:::

### Your own certificate authority

OneUptime trusts the certificate authorities of your own it is given, besides the public ones: for an SMTP relay, an SSO provider, a webhook, a monitored site or a proxy that inspects TLS. The finding says that the file of them could not be read or holds no certificate, so OneUptime refuses the servers they signed, or that one of them expires soon or has expired.

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

The second command lists the certificates in the file `TRUSTED_CA_CERTIFICATES_FILE` names: each one's expiry, then its subject. Put your certificate authorities' certificates in that file as PEM, renewed ones included, and let everyone read it (`chmod 644`). Then restart OneUptime: `npm stop`, then `npm start`. `npm run doctor` checks the file too.
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

The last command lists the certificates in the bundle: each one's expiry, then its subject; with `ssl.trustedCaBundle.pem`, put them in `ca.pem` yourself; with a key other than `ca.crt`, name it in place of `ca\.crt`. Put your certificate authorities' certificates in the bundle as PEM, renewed ones included. Then run `helm upgrade`, and restart OneUptime's pods when the bundle is a ConfigMap or Secret of yours: they read it as they start.
:::

[Trust your own certificate authority](/docs/self-hosted/private-network-access#trust-your-own-certificate-authority) has each step.

### 自訂網域憑證

OneUptime 會為專案新增的每個自訂網域向 Let's Encrypt 訂購憑證，並自行更新。當某個網域的訂購持續失敗時，發現會指出它，並依原因在哪一方分開列出：

- 只有該網域的專案才能修正的原因，例如它的 DNS 或 CAA 記錄：這台伺服器上不需要變更任何東西。在其專案的 **自訂網域** 頁面上，該網域的 **狀態** 會說明原因，而 OneUptime 會持續嘗試。
- 這台伺服器這一方的原因，例如 Let's Encrypt 無法連到的連接埠 80，或從這裡無法連到 Let's Encrypt：每次訂購都會在網域旁記錄 Let's Encrypt 的原因。修正它之後，OneUptime 會自行更新這些憑證。

專案上傳的憑證只能由專案自己更新：它會在其 **自訂網域** 頁面上傳更新後的憑證。

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep "Cannot order cert for domain"
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -issuer -dates
```

當 `worker` 容器在執行時，也請閱讀 `npm run logs --services=worker`。對網際網路開放這台伺服器的連接埠 80，並讓它能連到 Let's Encrypt。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "Cannot order cert for domain"
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -issuer -dates
```

使用 `worker.enabled` 時，也請閱讀 `kubectl logs deploy/my-oneuptime-worker`。讓 Let's Encrypt 能透過你的負載平衡器或 ingress 連到連接埠 80，並讓 Pod 能連到 Let's Encrypt。
:::

## 設定、授權與訊息傳遞

### 環境設定

OneUptime 在啟動時讀取的某個設定的值無法使用，因此它改用預設值。發現會指出每個這樣的設定。

:::tabs
@tab Docker Compose
```bash
grep -n -E '^(<SETTING>)=' config.env
npm run doctor
```

修正 `config.env` 中的值：需要數字的地方填數字，開關則填 `true` 或 `false`。然後執行 `npm start`。
@tab Kubernetes
```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 '<SETTING>'
```

修正你 Helm values 中的值，然後執行 `helm upgrade`。
:::

### 啟動時的移轉

OneUptime 每次啟動時，以及在 Kubernetes 上的每個 migrate Job 中，它的啟動移轉會套用環境所設定的內容，例如 `GLOBAL_LLM_PROVIDER_*` 的 LLM 提供者。失敗的移轉會被略過，讓 OneUptime 仍能啟動，而它要套用的內容並未套用。它的錯誤會顯示在 OneUptime 健康狀態的 **移轉** 頁面上和日誌中，指出要修正的內容，最常見的是某個設定。一旦移轉執行時不再失敗，發現就會消失。

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -A 5 "Startup Migration Failed"
```

修正 `config.env` 中的設定，然後執行 `npm start`：OneUptime 會在啟動時執行它的啟動移轉。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

修正你 Helm values 中的值並執行 `helm upgrade`，或在沒有任何值變更時，重新啟動應用程式 Pod：每個 Pod 都會在啟動時執行啟動移轉。
:::

### 主要管理員的雙重驗證

主要管理員可以變更這台伺服器的每個設定，並管理每個專案和使用者，因此一組被竊取的密碼就足以接管它。發現會指出每個只憑密碼就能登入的主要管理員。他們每個人都要在 Dashboard 中自己的個人資料上開啟雙重驗證，如 [開啟雙重驗證](/docs/introduction/your-account#開啟雙重驗證) 所示。帳戶由單一登入建立的主要管理員不列入：他們的身分識別提供者會要求第二個驗證因素。

:::tabs
@tab Docker Compose
`npm run doctor` 會指出仍只憑密碼就能登入的主要管理員。在他們開啟雙重驗證後再執行一次：

```bash
npm run doctor
```
@tab Kubernetes
`helm test` 會指出仍只憑密碼就能登入的主要管理員。在他們開啟雙重驗證後再執行一次：

```bash
helm test my-oneuptime --logs
```
:::

### 企業版授權

Enterprise 授權已過期或無效，因此 Enterprise Edition 的功能受到限制。在 Admin Dashboard 中開啟 **設定 > 授權** 查看它，並在那裡更新或替換它。Community 功能會繼續運作。

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -i license
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i license
```
:::

### 訊息通道

透過伺服器某個訊息通道（例如 WhatsApp 或 Telegram）傳送的通知失敗了，錯誤如發現所示。在 Admin Dashboard 的 **設定** 下，於該通道的頁面上檢查它的認證資訊，並從那裡傳送測試訊息。

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -i -E 'whatsapp|telegram'
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i -E 'whatsapp|telegram'
```
:::

### 自訂管道

透過伺服器某個自訂管道傳送的呼叫，從發現所示的時間起就沒有送達。在 Admin Dashboard 的 **設定 > 自訂管道** 上，該管道的 **狀態** 會說明原因：它的服務回應的狀態，或服務沒有及時回應、拒絕連線、主機名稱找不到，或使用 OneUptime 拒絕的 TLS 憑證。修正服務，然後在那裡選擇 **傳送測試**：下一次送達的呼叫或測試會清除這個發現。請參閱 [當管道停止傳遞時](/docs/self-hosted/custom-notification-channels#當管道停止傳遞時)。

若要查看 OneUptime 是否能連到該服務，請從 OneUptime 自己的伺服器發出請求。任何 HTTP 狀態，即使是錯誤狀態，都表示能連到；否則錯誤會說明原因：

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app node -e "fetch(process.argv[1]).then((r) => console.log(r.status), (e) => console.log(e.cause || e))" '<channel URL>'
```
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-app -- node -e "fetch(process.argv[1]).then((r) => console.log(r.status), (e) => console.log(e.cause || e))" '<channel URL>'
```
:::

### Slack 和 Microsoft Teams

Slack 和 Microsoft Teams 應用程式的設定屬於伺服器，因此當其中一個停止運作時，它會在每個專案中同時停止。每個發現都會說明問題所在及其修正方法，並連結到其應用程式的指南：[Slack](/docs/self-hosted/slack-integration#當-oneuptime-健康狀態顯示-slack-應用程式無法運作時) 或 [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#當-oneuptime-健康狀態顯示-microsoft-teams-應用程式無法運作時)。從 api.slack.com 上你的 Slack 應用程式頁面，或從 Azure 入口網站中的應用程式註冊，再次複製這些值，然後設定它們：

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

然後執行 `npm start`。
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

然後執行 `helm upgrade`。
:::

### 故障通知無法送達任何人

當這台伺服器的電子郵件停止運作時，OneUptime 無法以電子郵件通知主要管理員。它會以推播通知他們登入過 OneUptime 應用程式的每台裝置，或以簡訊傳送到 Admin Dashboard 中 **設定 > 通知 > 電子郵件** 上 **故障通知** 卡片所填的號碼。發現指出兩者都無法送達任何人：沒有任何主要管理員有推播能送達的裝置，也沒有填寫接收簡訊的號碼。請以主要管理員身分登入 OneUptime 應用程式，或在該卡片上填寫接收簡訊的號碼，簡訊會透過伺服器自己的簡訊設定傳送。然後在那裡選擇 **傳送測試**：它會說明每種方式的結果。請參閱 [在電子郵件或探測器停止時收到通知](/docs/emails/email-providers#在電子郵件或探測器停止時收到通知)。

:::tabs
@tab Docker Compose
`npm run doctor` 會持續指出這一點，直到推播或簡訊能送達主要管理員為止：

```bash
npm run doctor
```
@tab Kubernetes
`helm test` 會持續指出這一點，直到推播或簡訊能送達主要管理員為止：

```bash
helm test my-oneuptime --logs
```
:::

### 待命呼叫失敗

過去一小時內有待命呼叫傳遞失敗（統計所有專案）：發現會說明有多少，以及提供者回應的代碼。Admin Dashboard 中 **OneUptime 健康狀態** 下的 **傳遞** 會列出每個代碼、它的意義、它影響多少專案，以及這些呼叫是透過伺服器的設定還是專案自己的設定傳送。修正代碼所指的設定或提供者帳戶：伺服器的設定位於 Admin Dashboard 中 **設定** 下的對應頁面，而專案自己的 Twilio 帳戶、SMTP 伺服器或工作區連線則位於該專案中。每則訊息以及提供者的回應，都在其專案的 [通知日誌](/docs/notifications/notification-logs) 中。

發現會在失敗停止一小時後消失：

:::tabs
@tab Docker Compose
`npm run doctor` 會在那之前列出它：

```bash
npm run doctor
```
@tab Kubernetes
`helm test` 會在那之前列出它：

```bash
helm test my-oneuptime --logs
```
:::

### 無法啟動的待命策略

過去一小時內有待命策略的執行無法啟動，因此它們沒有呼叫任何人：發現會說明有多少。例如，當資料庫逾時，或其策略在前一刻被刪除時，執行就不會啟動。日誌會在含有 `could not be started` 的那一行，指出每次執行的策略、它所針對的事件、警示或片段，以及原因。該記錄的待命分頁會顯示已啟動的執行：請手動呼叫還需要通知的其他人。發現會在最後一次無法啟動的執行之後一小時消失。

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep "could not be started"
```

當 `worker` 容器在執行時，也請閱讀 `npm run logs --services=worker`。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

使用 `worker.enabled` 時，也請閱讀 `kubectl logs deploy/my-oneuptime-worker`。
:::

### 電子郵件退信與垃圾郵件投訴

伺服器自己的郵件服務回報，伺服器在過去 24 小時內寄出的電子郵件中，有太多永久退信或被標記為垃圾郵件：請參閱 [讀取退信與垃圾郵件投訴](/docs/emails/email-providers#讀取退信與垃圾郵件投訴)。當帳戶的退信率達到 5% 或投訴率超過 0.1% 時，郵件服務會審查該帳戶，而 Amazon SES 可能會在 10% 或 0.5% 時暫停該帳戶：屆時伺服器寄出的每封電子郵件都會失敗。這兩個比率都顯示在 Admin Dashboard 中 **設定 > 通知 > 電子郵件** 上的 **退信與垃圾郵件投訴** 卡片中。

- 退信：同一頁面上的 **郵件伺服器拒收的地址** 會列出每個退信的地址，而每個專案的 **電子郵件日誌** 會標記退信的電子郵件。請把這些地址從狀態頁面訂閱者和通知方式中移除。
- 垃圾郵件投訴：只向要求接收的訂閱者寄送狀態頁面電子郵件，並讓取消訂閱只需點一下。

這些比率只計算伺服器接收的事件。它拒絕的 POST 請求，以及它無法儲存的事件，都記錄在應用程式的日誌中：

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -i "email event"
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -i "email event"
```
:::

## Seen from the host and the cluster

OneUptime checks itself from inside, so it cannot see a container of its own that keeps restarting, the server's disk filling up, or a pod that never starts. The scheduled doctor checks those from outside, and reports what it finds to OneUptime Health: under **Seen from the host** on Docker Compose, and **Seen from the cluster** on Kubernetes, each with the time of its last report. A finding to fix is told to the master admins once, as OneUptime's own findings are. A report holds each finding's words and fix, and never a log line or a setting.

- On Docker Compose, `npm start` schedules `npm run doctor -- --report` every 15 minutes, with a systemd timer, or a cron line where it cannot use systemd. `DOCTOR_SCHEDULE` in `config.env` says how often: `5m`, `10m`, `15m`, `30m` or `1h`, or `off`.
- On Kubernetes, the Helm chart's doctor CronJob runs `diagnose.sh` in OneUptime's namespace every 15 minutes. Its role reads OneUptime's pods, events, Jobs, Deployments, volume claims and autoscalers there, and neither a secret, a log nor a shell. `doctor.schedule.everyMinutes` in your Helm values says how often, and `doctor.schedule.enabled: false` turns it off.

### Seen from the host or the cluster

Each finding gives what the doctor found, and its fix. Run the doctor to see each in full:

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Fix what it says. The next report leaves out what is fixed, and the finding goes.
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Fix what it says. The CronJob's next report leaves out what is fixed, and the finding goes.
:::

### No report from the scheduled doctor

OneUptime Health says so when no report came for twice the schedule: what only the host or the cluster sees is not checked until one comes.

:::tabs
@tab Docker Compose
See whether the schedule runs, and why a run did not report:

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

Without systemd, `crontab -l` shows its line, or `/etc/cron.d/oneuptime-doctor` as root. `npm start` puts the schedule back. To stop it, set `DOCTOR_SCHEDULE=off` in `config.env` and run `npm start`.
@tab Kubernetes
See the CronJob's last runs, and read one's log:

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

To stop it, set `doctor.schedule.enabled` to `false` in your Helm values and run `helm upgrade`. OneUptime Health stops waiting for its reports 7 days after the last one.
:::

## 無法執行的檢查

當 OneUptime 無法讀取它要檢查的內容時，它會如實說明，而不是說它健康：它的資料存放區的時鐘、它是否拒絕遙測資料，或 `ENCRYPTION_SECRET` 是否為資料庫加密時所用的金鑰。原因記錄在應用程式的日誌中，在提到 `AdminHealth` 的那一行。最常見的是某個資料存放區沒有回應：請先修正那個發現。然後選擇 **重新檢查**。

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep AdminHealth
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep AdminHealth
```
:::

## 有專屬指南的發現

這些發現會連結到涵蓋它們的指南，適用於 Docker Compose 和 Kubernetes：

| 發現 | 指南 |
| --- | --- |
| 資料庫移轉失敗或仍在執行，以及中途停止的升級 | [再次執行移轉](/docs/installation/upgrading#再次執行移轉) |
| 背景工作、佇列工作程式、排程工作，以及 OneUptime 自己的檢查 | [沒有伺服器處理佇列時](/docs/self-hosted/architecture#沒有伺服器處理佇列時) |
| 持續失敗的背景工作 | [背景工作持續失敗時](/docs/self-hosted/architecture#背景工作持續失敗時) |
| 不執行、持續失敗或被略過的排程工作 | [排程工作停止或持續失敗時](/docs/self-hosted/architecture#排程工作停止或持續失敗時) |
| 處理程序重新啟動、記憶體、事件迴圈和遺失的處理程序 | [處理程序持續重新啟動時](/docs/self-hosted/architecture#處理程序持續重新啟動時) |
| 混合的版本、Pod 之間不同的設定，以及全域探測器的版本 | [OneUptime 的各部分執行不同的版本或設定時](/docs/self-hosted/architecture#oneuptime-的各部分執行不同的版本或設定時) |
| 全域 Runner | [全域 Runner 停止傳送心跳時](/docs/runbooks/agents#全域-runner-停止傳送心跳時) |
| ClickHouse 拒絕的寫入、唯讀資料表、Keeper 和分散式寫入 | [當 ClickHouse 拒絕遙測資料時](/docs/self-hosted/clickhouse-disk#當-clickhouse-拒絕遙測資料時) |
| 超過保留期的遙測資料 | [超過保留期的遙測資料](/docs/self-hosted/clickhouse-disk#超過保留期的遙測資料) |
| 預計會滿的 ClickHouse 磁碟 | [磁碟何時會滿](/docs/self-hosted/clickhouse-disk#磁碟何時會滿) |
| 心跳 | [從外部監看 OneUptime](/docs/installation/docker-compose#從外部監看-oneuptime)，以及 [Kubernetes](/docs/installation/kubernetes#從外部監測-oneuptime) 上的做法 |
| 未接收資料，以及遺失的遙測資料 | [OneUptime 未接收資料時](/docs/monitor/when-oneuptime-is-not-receiving) |
| 落後的全域探測器，以及探測器排程 | [探測器落後](/docs/probe/custom-probe#探測器落後) |
| 位址，以及使用者在該位址取得的憑證 | [開啟 HTTPS](/docs/installation/self-hosting-guide#開啟-https) |
| DNS 與網路 | [其他對外連線](/docs/self-hosted/private-network-access#其他對外連線) |
| 加密金鑰 | [當 ENCRYPTION_SECRET 與資料庫不符時](/docs/self-hosted/secrets#當-encryption_secret-與資料庫不符時)，以及針對 OneUptime 隨附的那一個的 [輪替 ENCRYPTION_SECRET](/docs/self-hosted/secrets#輪替-encryption_secret) |
| 全域探測器註冊 | [REGISTER_PROBE_KEY](/docs/self-hosted/secrets#register_probe_key) |
| 叢集金鑰 | [ONEUPTIME_SECRET](/docs/self-hosted/secrets#oneuptime_secret) |
| 資料存放區密碼 | [資料存放區密碼](/docs/self-hosted/secrets#資料存放區密碼) |
| 傳入電子郵件 | [設定 OneUptime](/docs/self-hosted/sendgrid-inbound-email#設定-oneuptime) |
| 被拒絕的 Twilio 回呼 | [設定網路存取](/docs/self-hosted/twilio-integration#3-設定網路存取) |
| 無法到達這台伺服器的 Twilio 回呼 | [從私有部署發布回呼](/docs/self-hosted/twilio-integration#從私有部署發布回呼) |
| Kubernetes 上的 Helm chart | [chart 警告的內容](/docs/installation/kubernetes#chart-警告的內容) |
| 遙測寫入 | [預設值已變更的設定](/docs/installation/upgrading#預設值已變更的設定) |
| Version, an upgrade in progress, and a database a newer version migrated | [Upgrading](/docs/installation/upgrading), on the standalone quickstart [Update the quickstart](/docs/installation/docker-compose#更新快速開始) |
| 資料存放區版本：比 OneUptime 執行所需的版本舊、已達生命週期終點，或比 OneUptime 測試過的版本新 | [資料存放區版本](/docs/installation/upgrading#資料存放區版本) |
