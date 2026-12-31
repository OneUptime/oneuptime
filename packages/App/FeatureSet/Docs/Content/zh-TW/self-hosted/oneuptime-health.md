# OneUptime 健康狀態

OneUptime 每 5 分鐘檢查一次自己：它的資料庫、它的背景工作、它的探測器、它的位址和它的設定。需要注意的項目會列在 Admin Dashboard 的 **OneUptime 健康狀態** 頂端，最嚴重的排在最前面。在伺服器上，Docker Compose 的 `npm run doctor`、獨立快速開始的 `docker compose -f compose.quickstart.yml run --rm doctor`，以及 Kubernetes 的 `helm test` 和 `diagnose.sh`，會印出相同的發現。每個發現都會連結到本頁中它的章節，或完整說明它的指南。

:::cards
- [開始之前](#開始之前): 發現列在哪裡，以及本頁使用的指令。
- [沒有回應的資料存放區](#沒有回應的資料存放區): PostgreSQL、ClickHouse 和 Valkey。
- [PostgreSQL 健康狀態](#postgresql-健康狀態): 連線、OneUptime 的連線集區、鎖定等待、長時間交易、資料表膨脹、交易 ID 年齡、磁碟和複寫槽、唯讀複本、連線集區工具，以及 PostgreSQL 的 TLS 憑證。
- [Valkey 健康狀態](#valkey-健康狀態): 它的淘汰策略、記憶體、連線，以及寫入磁碟。
- [ClickHouse 健康狀態](#clickhouse-健康狀態): 被拒絕的寫入、mutation、parts、它的磁碟和它的結構描述。
- [遙測與時鐘](#遙測與時鐘): 被拒絕的遙測資料，以及不一致的時鐘。
- [探測器](#探測器): 批次處理、Ping、合成瀏覽器和副本。
- [位址與憑證](#位址與憑證): 訪客位址、即時更新、OneUptime 前方的代理、TLS，以及你自己的憑證授權單位。
- [設定、授權與訊息傳遞](#設定授權與訊息傳遞): 環境變數、啟動遷移、主要管理員的雙重驗證、Enterprise 授權、訊息傳遞與自訂管道，以及 Slack 和 Microsoft Teams。
- [從主機和叢集看到的](#從主機和叢集看到的): 排程的 doctor 在伺服器或叢集中發現的問題，以及它的報告何時停止。
- [無法執行的檢查](#無法執行的檢查): OneUptime 無法讀取它要檢查的內容時。
- [有專屬指南的發現](#有專屬指南的發現): 遷移與升級、背景和排程工作、處理程序和版本、ClickHouse 被拒絕的寫入和保留期、密鑰、心跳、網路、Twilio 的回呼，以及更新。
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
npm run logs -- app
```
@tab 獨立快速開始
```bash
# What OneUptime says is wrong, with each fix
docker compose -f compose.quickstart.yml run --rm doctor

# The containers, and the last lines of one's log
docker compose -f compose.quickstart.yml ps
docker compose -f compose.quickstart.yml logs --tail=200 app
```

請在 `compose.quickstart.yml` 所在的資料夾中執行這些命令。doctor 在 OneUptime 自己的映像檔上執行，因此既不需要儲存庫，也不需要 Node.js：請參閱[獨立快速開始](/docs/installation/docker-compose#獨立快速開始無需複製無需-nodejs)。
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
npm run logs -- postgres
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

ClickHouse 保存日誌、指標、追蹤和監測器結果。在它沒有回應期間，這些都不會被儲存。日誌、指標和追蹤的監測器會等待它恢復。其他所有監測器、事件和待命呼叫會繼續執行。OneUptime 在沒有它時也能啟動，並在它一回應時就開始使用。常見的原因：它的容器或 Pod 已停止、它的磁碟已滿，或它的記憶體不足。

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- clickhouse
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

Valkey 存放 OneUptime 的快取、速率限制計數器和鎖定，並傳遞即時更新。在它沒有回應期間，即時更新會停止，而且由於無法計算嘗試次數，任何人都無法登入。監測器、待命呼叫和其他背景工作會繼續執行。OneUptime 在沒有它時也能啟動，並在它一回應時就開始使用。常見的原因：它的容器或 Pod 已停止、它的記憶體不足，或 OneUptime 連線時使用的密碼不是 Valkey 的密碼。

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

Valkey 正常運作時，最後一個指令會回應 `PONG`。執行 `npm start` 重新啟動它。如果使用您自己的 Valkey，請檢查 `config.env` 中的 `VALKEY_HOST` 是否指向它，以及伺服器能否連線到它。
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

`kubectl describe pod` 中出現 `OOMKilled`：調高 `valkey.master.resources.limits.memory`，然後執行 `helm upgrade`。
:::

## PostgreSQL 健康狀態

### PostgreSQL 連線

PostgreSQL 已接近 `max_connections`。一旦每條連線都被占用，它就會拒絕新連線，而請求和背景工作都會失敗。

OneUptime 健康狀態會把每條連線與 OneUptime 的角色能開啟的連線數相比，並在它的發現、**健康狀態 > 容量** 和其電子郵件，以及故障通知中，以同一條規則判斷。從 80% 起值得查看：容量頁面會說它接近上限，並以電子郵件通知主要管理員。從 90% 起是需要修正的問題：容量電子郵件會標示為嚴重，並發出故障通知。連線數回到 80% 以下後，通知會說明問題已結束。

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

某個交易已開啟超過一小時，因此 vacuum 無法移除它可能仍看得到的資料列：資料表及其索引會不斷變大，查詢也會變慢。OneUptime 自己的工作階段無法讓交易開啟這麼久，但它資料庫的其他用戶端可以：在 `BEGIN` 之後一直開著的 `psql`、執行很久的 `pg_dump`、報表工具、沒有人認可的已準備的交易，或備援伺服器或取用端已落後的複寫槽。發現會指出是哪一個：工作階段（附上處理程序 ID）、已準備的交易（附上 gid），或複寫槽。超過 6 小時，或讓 vacuum 落後超過 1 億個交易 ID 時，就是需要修正的問題。除非備份或還原卡住了，否則請讓它執行完畢，而且絕不要結束正在執行 OneUptime 遷移的工作階段：中途被結束的遷移會在下次啟動時重新開始。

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

k3s 使用的 `local-path`、`hostPath` 或 NFS 這類儲存不會把磁碟區限制在它的大小之內：這時上面的 `df` 顯示的是磁碟區所在的磁碟，其空間比這個發現計算的更多。在你的 Helm values 中用 `extraEnv` 把這個磁碟的大小告訴 OneUptime，然後執行 `helm upgrade`；擴充磁碟時請再次設定它：

```yaml title="values.yaml"
extraEnv:
  - name: POSTGRES_VOLUME_SIZE_BYTES
    value: 2Ti
```

如果 ClickHouse 也把資料保存在這個磁碟上，**ClickHouse 磁碟** 發現會監看整個磁碟。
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
npm run logs -- app | grep -i replica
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

設定了 `DATABASE_LOCK_TIMEOUT_MS` 和 `DATABASE_DISABLE_JIT` 時，OneUptime 在連線時會向 PostgreSQL 要求 `lock_timeout` 和 `jit=off`。PostgreSQL 前面的連線集區工具（例如你自己的 PgBouncer）丟棄了它們，因此查詢可能會無止境地等待鎖定。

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
npm run logs -- app | grep "TLS failed"
```
@tab Kubernetes
查看應用程式從你的 values 得到什麼：

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

設定 `externalPostgres.ssl.verify: true`，除非 PostgreSQL 的憑證由公開 CA 簽署，否則請把簽署它的 CA 放在 `externalPostgres.ssl.ca` 中，然後執行 `helm upgrade`。當憑證未通過時，OneUptime 不會連線，而應用程式和 migrate Job 的日誌會說明原因：

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS failed"
```
:::

## Valkey 健康狀態

### Valkey 淘汰策略

當 Valkey 的 `maxmemory-policy` 不是 `noeviction` 時，它會丟棄鍵值以騰出空間。OneUptime 的鎖定和計數器存放在 Valkey 中，因此它可能會不聲不響地丟棄一個鎖定或一個計數器。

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

Valkey 已接近它的 `maxmemory` 上限，或根本沒有設定上限。一旦滿了，它就會拒絕寫入：任何人都無法登入，遙測資料也會被拒絕。

OneUptime 健康狀態會在它的發現、**健康狀態 > 容量** 和其電子郵件，以及故障通知中，以同一條規則判斷。從 `maxmemory` 的 70% 起值得查看：容量頁面會說它接近上限，並以電子郵件通知主要管理員。從 85% 起是需要修正的問題：OneUptime 在這時會拒絕遙測資料（`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`；當你把它設得更低時，從它自己的那一行起就是需要修正的問題），容量電子郵件會標示為嚴重，並發出故障通知。Valkey 回到 70% 以下後，通知會說明問題已結束。沒有 `maxmemory` 的 Valkey 也值得查看：它會一直增長，直到其伺服器的記憶體耗盡，然後被終止。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

調高 `config.env` 中的 `VALKEY_MAX_MEMORY`（空白時為 `2gb`），然後執行 `npm start`。OneUptime 不在其中保存遙測資料和背景工作，因此請找出是什麼占滿了它，例如使用同一個 Valkey 的其他程式。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

調高 `valkey.master.resources.limits.memory`（Valkey 的 `maxmemory` 是它的一部分），或設定 `valkey.maxmemory`。然後執行 `helm upgrade`。
:::

### Valkey 鍵值淘汰

Valkey 已丟棄鍵值以騰出空間，連帶丟棄了速率限制計數器、鎖定或快取資料。這會在淘汰策略不是 `noeviction` 且記憶體已滿時發生。請兩者都修正，如 [Valkey 淘汰策略](#valkey-淘汰策略) 和 [Valkey 記憶體](#valkey-記憶體) 所示。

Valkey 會計算它從啟動以來淘汰的鍵值數。OneUptime 健康狀態會告訴你它在最近 30 分鐘內淘汰了多少，並附上啟動以來的數量：它每隔幾分鐘就會在 Valkey 中保存一次 Valkey 計數器的讀數，並加以比較。最後一次淘汰的半小時後，該發現就會消失，故障通知也一樣，不需要重新啟動 Valkey。沒有較早的讀數時，啟動不到一小時的 Valkey 上的計數會算作最近發生；執行較久的 Valkey 上的計數則不會說明，因為 OneUptime 無法判斷它是何時發生的。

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

Valkey 因為達到 `maxclients` 而拒絕了連線。應用程式和背景工作程式的每條連線都算在內。

與淘汰的鍵值一樣，OneUptime 健康狀態會告訴你它在最近 30 分鐘內拒絕了多少，而該發現會在最後一次拒絕的半小時後消失。在這段時間內達到 100 次起，就是需要修正的問題。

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
npm run logs -- valkey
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

### Valkey 已重新啟動

Valkey 在過去一天內重新啟動過：其容器或 Pod 被重新啟動、因記憶體被終止或被移到另一個節點，或者其伺服器重新開機過。預設情況下，Valkey 不會在磁碟上保存任何內容，因此恢復後是空的。佇列中的工作不會遺失，因為 OneUptime 的佇列存放在 PostgreSQL 中。Valkey 存放的快取、速率限制計數器和鎖定，OneUptime 會在運作中重新建立，所以要做的是找出它重新啟動的原因。

Valkey 可以在重新啟動後保留其內容，但有代價：它把每次變更都寫入磁碟上一個每秒同步的僅附加檔案，這會占用磁碟空間，並在較慢的磁碟上增加少許延遲。在 Kubernetes 上，其記憶體上限也會設定得更低，以便為重寫該檔案留出空間。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs -- valkey
```

若要在重新啟動後保留 Valkey 的內容，請在 `config.env` 中設定 `VALKEY_APPEND_ONLY=yes`，然後執行 `npm start`。Valkey 會重新啟動一次以啟用它，而這次重新啟動不會保留其內容。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

若要在重新啟動後保留 Valkey 的內容，請在快速磁碟上設定 `valkey.master.persistence.enabled: true`，然後執行 `helm upgrade`。Kubernetes 不允許升級為 Valkey StatefulSet 新增磁碟區，因此在那之前，請刪除 StatefulSet 並讓它的 Pod 繼續執行：`kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`。
:::

## ClickHouse 健康狀態

### ClickHouse 寫入背壓

ClickHouse 正在拒絕寫入，因此 OneUptime 會暫緩遙測資料，而它的背景工作程式會等待。常見的原因：它的磁碟快滿了、合併落後了（[ClickHouse 活躍分區塊](#clickhouse-活躍分區塊)），或同時執行太多寫入。

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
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

OneUptime 已經會批次處理遙測寫入。讓批次更大、更少：在 `config.env` 中設定 `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS=1`，然後執行 `npm start`。之後寫入會逐一執行，每次都帶上這段期間到達的資料，新的遙測會晚一兩秒顯示。如果合併仍然落後，請給伺服器更多 CPU。
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime 已經會批次處理遙測寫入。只有一個 Pod 接收遙測時，讓批次更大、更少：將 `app.telemetryFanInMaxConcurrentInserts` 設為 `1`（使用 `worker.enabled` 時，`worker` 下的同名設定也一樣）。之後寫入會逐一執行，每次都帶上這段期間到達的資料，新的遙測會晚一兩秒顯示。如果有多個這樣的 Pod，請維持 `4`：ClickHouse 會自行把它們的寫入彙整起來，調低反而可能產生更多 part。用 `clickhouse.resources` 給 ClickHouse 更多 CPU。然後執行 `helm upgrade`。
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

每次升級都會讓 ClickHouse 的資料表與該版本的模型同步。同步只會新增：類型與模型不同的欄位會保持原樣，而無法建立的具體化檢視會被略過，因此該檢視所填入的遙測資料會停止填入。OneUptime 健康狀態的 **遷移** 頁面會列出最近一次同步無法完成的項目。該版本的資料遷移仍可能變更它。當沒有剩下任何資料遷移時，請在 OneUptime 的 GitHub 上開一個 issue，附上該頁面列出的內容：變更欄位或重建檢視是資料遷移的工作。

:::tabs
@tab Docker Compose
OneUptime 在啟動時同步結構描述。閱讀同步記錄的內容，以及該欄位在 ClickHouse 中的類型：

```bash
npm run logs -- app | grep "ClickHouse schema sync"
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

OneUptime 會拒絕它跟不上的遙測資料，並告訴傳送者稍後重試。當Valkey 使用超過其記憶體的 `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` 時，它會拒絕每個專案的遙測資料。遙測資料等待寫入 ClickHouse 的緩衝區有自己的上限：請參閱 [遙測緩衝區快滿了](#遙測緩衝區快滿了)。無論哪種情況，監測器都會繼續檢查。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs -- app
```

對所有專案：用 `config.env` 中的 `VALKEY_MAX_MEMORY` 給 Valkey 更多記憶體。OneUptime 不在其中保存遙測資料和背景工作，因此請找出是什麼占滿了它，例如使用同一個 Valkey 的其他程式。對單一專案：在它的 **擷取預算** 頁面上設定預算。然後執行 `npm start`。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

對所有專案：調高 `valkey.master.resources.limits.memory`。OneUptime 不在其中保存遙測資料和背景工作，因此請找出是什麼占滿了它，例如使用同一個 Valkey 的其他程式。對單一專案：在它的 **擷取預算** 頁面上設定預算。然後執行 `helm upgrade`。
:::

### 遙測緩衝區快滿了

每個接收遙測資料的 OneUptime 處理程序，都會把資料保存在自己磁碟上的緩衝區中，直到 ClickHouse 將其儲存。當 ClickHouse 儲存遙測資料的速度比資料抵達的速度慢時，緩衝區就會被填滿：從 85% 起，該處理程序會拒絕每個專案的遙測資料，直到緩衝區重新降到 68% 以下；從一半起，它會拒絕佔用緩衝區一半或更多的專案的遙測資料。傳送者會被告知稍後重試。無論哪種情況，監測器都會繼續檢查。

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

先解決拖慢 ClickHouse 的問題：[ClickHouse 寫入背壓](#clickhouse-寫入背壓) 和 [ClickHouse 磁碟](#clickhouse-磁碟) 說明了做法。對佔用緩衝區大部分的專案：在它的 **擷取預算** 頁面上設定預算。若要讓緩衝區在 ClickHouse 追趕期間容納更多資料，請調高 `config.env` 中的 `TELEMETRY_FANIN_MAX_PENDING_BYTES`：緩衝區在磁碟上最多可增長到該值的四倍。然後執行 `npm start`。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

先解決拖慢 ClickHouse 的問題：[ClickHouse 寫入背壓](#clickhouse-寫入背壓) 和 [ClickHouse 磁碟](#clickhouse-磁碟) 說明了做法。對佔用緩衝區大部分的專案：在它的 **擷取預算** 頁面上設定預算。每個 app pod 都有自己的緩衝區：若要讓它在 ClickHouse 追趕期間容納更多資料，請調高 `app.telemetryFanInMaxPendingBytes`；緩衝區在 pod 的磁碟上最多可增長到該值的四倍。然後執行 `helm upgrade`。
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
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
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

參閱 [探測器執行 Ping 需要什麼](/docs/probe/custom-probe#探測器執行-ping-需要什麼)。

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```

OneUptime 的探測器 `probe-1` 和 `probe-2` 已獲得 `NET_RAW`。如果該結果提到 `no-new-privileges`，表示你的 Compose 檔案比探測器的映像檔舊：執行 `npm run update`，它會把兩者更新到同一版本。你自己執行的探測器：在它的 `docker run` 中加上 `--cap-add NET_RAW`，或在它的 Compose 服務中加上 `cap_add: [NET_RAW]`。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

chart 會把其探測器 Pod 的 sysctl `net.ipv4.ping_group_range` 設為 `0 2147483647`，因此它們不需要 `NET_RAW` 功能也能傳送 ping。如果探測器仍然無法傳送 ping，請在 Helm 值的 `probes.<name>.podSecurityContext.sysctls` 中加入這個 sysctl：在那裡設定的清單會取代 chart 的清單。
:::

### 探測器合成瀏覽器

探測器無法執行合成瀏覽器檢查，因為沒有 `browser-runner` 回應它。瀏覽器在探測器旁邊的第二個容器中執行。該發現會說明探測器看到了什麼；沒有其他探測器檢查的合成監測器，在它回應之前不會被檢查。

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- browser-runner
```

`npm start` 會在 `probe-1` 旁邊啟動 `browser-runner`：清單中沒有它時，請執行該命令。如果日誌顯示連接埠 4100 已被占用，請將 `config.env` 中的 `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` 設為空閒的連接埠，然後執行 `npm start`。你自行執行的探測器或 `probe-2` 需要自己的：參見 [執行合成監測器](/docs/probe/custom-probe#執行合成監測器)。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one -c browser-runner --tail=200
```

chart 會在每個探測器的 pod 中執行 `browser-runner`。如果 pod 中沒有這個容器，表示你的 Helm values 中 `probes.<name>.browserRunner.enabled` 為 `false`：請將其設為 `true`，然後執行 `helm upgrade`。你自行執行的探測器需要自己的：參見 [執行合成監測器](/docs/probe/custom-probe#執行合成監測器)。
:::

18.8 之前的探測器會自行執行瀏覽器。請更新它，或為它提供 Chromium 和至少 512 MiB 的 `/dev/shm`。

### 探測器複本健康狀態

探測器的副本出了問題，因此它們的監測器會延遲檢查或完全不檢查。每種問題都是一個獨立的發現：它會以主機名稱指出副本，以及處理該種問題的那一項設定。在 OneUptime 健康狀態的 **全域探測器** 頁面上，**探測器副本** 下會列出每個已連線探測器的每個副本，以及它的主機名稱、版本、上次回報的時間和它的問題。

- **結果被捨棄**：探測器無法把檢查結果交給 OneUptime。OneUptime 正在重新啟動或無法連線，或在佇列已滿時回應忙碌，而探測器的日誌會說明是哪一種。探測器的任何設定都無法找回它們：請修正該問題，然後重新啟動探測器，因為計數是從它啟動時開始算的。
- **合成檢查等待中**：它的合成檢查比它一次能執行的還多。讓它執行更多，並給它所需的記憶體：每個最多 1.5 GiB。
- **裝置輪詢等待中**：它一次輪詢的網路裝置已達上限。讓它輪詢更多，並給它相應的 CPU。
- **CPU 不足**：它會停頓，因此它的檢查可能逾時，而它們的監測器看起來像是停機。給它更多 CPU。

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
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

- 合成檢查等待中：調高 `probes.<name>.syntheticMonitorMaxConcurrency`，並相應調高 `probes.<name>.browserRunner.resources.limits.memory`，每個約 1.5 GiB。探測器一次執行的數量以其記憶體上限能容納的為準，最多 4 個：當上限讓它執行得較少時，請調高上限。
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
kubectl exec deploy/my-oneuptime-probe-one -- oneuptime in-container date
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
```

在時鐘不準的節點上開啟時間同步。
:::

### 探測器網際網路存取

全域探測器曾連上網際網路，之後失去連線。它在啟動時以及每十分鐘，會透過自己的代理設定以 HTTPS 詢問知名網站，而從發現所示的時間起，它一個也沒連上。在它再次連上之前，它會保留對公開位址的失敗檢查結果，讓這些監測器維持原本的狀態，而不是各自開啟一個事件，同時它仍會回報對私人位址的檢查。**測試監測器** 的執行永遠不會被保留。請恢復探測器通往網際網路的途徑：它的防火牆規則、代理（`HTTP_PROXY`、`HTTPS_PROXY`）、DNS 解析器和 NAT 閘道。自啟動以來從未連上這些網站的探測器，會被視為處於隔離網路中，並像以前一樣回報失敗的檢查。你自己執行的探測器在設定 `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` 時會全部回報。

如果希望在全域探測器離線期間回報對公開位址的每一次失敗檢查，而不是保留其結果，請在 Docker Compose 的 `config.env` 中設定 `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false`（`probe-2` 則是 `GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE`）並執行 `npm start`，或在 Kubernetes 上於 Helm 值中設定 `probes.<name>.holdResultsWhenOffline: false` 並執行 `helm upgrade`。在刻意與網際網路隔離的網路中，請在同樣的位置用 `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` 或 `probes.<name>.internetAccessCheckEnabled: false` 關閉這項檢查本身：探測器隨後不會詢問其中任何網站，也不會為它顯示此發現。

探測器的日誌會說明它何時失去存取、原因，以及它何時再次連上網際網路：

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

### 探測器一致性

全域探測器在過去 10 分鐘內，對其他探測器看到為正常運作的監測器，大部分檢查都失敗了，因此比起監測器本身，更可能是從這個探測器到這些監測器的路徑出了問題。只計算有兩個以上探測器檢查的監測器。比較這個探測器與其他探測器能連到的地方：它的防火牆規則、代理、DNS 解析器，以及通往這些監測器位址的路由。它的日誌會說明每次檢查失敗的原因：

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

### 全域探測器停止回報

全域探測器從發現所示的時間起就沒有回報，而另一個全域探測器仍在回報。它的監測器只由其他探測器檢查，而沒有其他探測器檢查的監測器則完全不會被檢查：發現會說明各有多少。常見的原因：它的容器或 Pod 已停止或不斷重新啟動、它無法連到 OneUptime 的位址，或伺服器已不再認得它的金鑰。如果你不再執行它，請在 **設定 > 全域探測器** 下用 **移動監測器** 把它的監測器移到另一個全域探測器，然後在那裡刪除它。

:::tabs
@tab Docker Compose
查看它是否在執行，並閱讀它停止的原因：

```bash
npm run ps
npm run logs -- probe-1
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

Admin Dashboard 中 **OneUptime 健康狀態** 下的 **網路與網域** 會在一個頁面上顯示本節檢查的內容，以及每個失敗項目的修正方法：以訪客開啟的方式開啟你的位址（它的名稱、它連到 OneUptime 時使用的主機名稱和 HTTPS、WebSocket、50 MB 的請求、透過 gRPC 的 OTLP、HSTS 以及大家拿到的憑證）、OneUptime 如何區分訪客的位址、各專案自訂網域的數量、其中憑證無法續約或即將到期的數量及原因，以及其設定所使用的、伺服器外部的每個服務（直接連線或透過你的對外代理伺服器）。它只會詢問你的設定所指定的主機。它只統計自訂網域的數量，不列出任何一個：每個網域都屬於其專案，該專案的 **設定健康狀況** 會說明它出了什麼問題。開啟頁面會顯示檢查上次的發現，並在過去一天內沒有執行過時執行它們；**再次執行** 會立即執行它們。**複製以提供給支援** 會複製全部內容，而支援套件在 `networkAndDomains` 中也包含相同的內容。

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

`TRUSTED_PROXY_HOPS=2` 會計算你的代理和 OneUptime 的 ingress：每多一個會附加到 `X-Forwarded-For` 的代理（例如 CDN），就加一。然後執行 `npm start`。代理位於另一台機器上時，請用防火牆讓只有該代理能連到連接埠 80 和 443。[使用你自己的反向代理](/docs/installation/docker-compose#使用你自己的反向代理) 有每個步驟。自行結束每條連線的負載平衡器（例如 DigitalOcean 或 Hetzner 的）不會加上 `X-Forwarded-For`：請讓它傳送 PROXY 協定，並設定 `INGRESS_PROXY_PROTOCOL=true`，在 `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` 中填入它的位址，如 [在傳送 PROXY 協定的負載平衡器之後](/docs/installation/docker-compose#在傳送-proxy-協定的負載平衡器之後) 所示。
@tab Kubernetes
當 chart 的閘道 Service 是 `LoadBalancer` 或 `NodePort` 時，請在通往閘道的路上保留每位訪客的位址。在你的 Helm values 中設定以下內容，然後執行 `helm upgrade`：

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

在你自己的 ingress 控制器（`ingress.enabled`）後面時，請改為在控制器自己的 Service 上設定 `externalTrafficPolicy: Local`。chart 會讓閘道的 Service 成為內部 Service，使控制器成為唯一入口，並為控制器的類別設定 `trustedProxyHops`。

自行結束連線的負載平衡器（例如 AWS Classic Load Balancer）無論政策為何都會顯示它自己的位址：請讓它傳送 PROXY 協定，並設定 `nginx.proxyProtocol.enabled: true`，在 `nginx.proxyProtocol.trustedAddresses` 中填入它的位址，如 chart 指南中的 [在傳送 PROXY 協定的負載平衡器之後](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) 所示；或在前方放置一個能讀取 PROXY 協定的 ingress 控制器，並透過 chart 的 Ingress 讓大家進來。不要為了彌補共用位址而調高 `trustedProxyHops`：超過訪客實際經過的代理後，它讀取的是訪客自己寫入的項目。
:::

### 即時更新

頁面會透過連到 `/realtime/socket` 的連線自行更新。OneUptime 前方的代理若不傳遞 `Upgrade` 和 `Connection` 標頭，會讓 WebSocket 無法運作；會關閉保持開啟之連線的代理會切斷它們；把一個頁面的長輪詢請求分散到不同 App 伺服器的代理會破壞備援機制。當一整天的連線都沒有任何 WebSocket 時，OneUptime 會說明前方的代理阻擋了 WebSocket，並附上 [位址檢查](#oneuptime-前方的代理) 上次指出的代理的修正方法；只要有一條 WebSocket 連線就會清除它。

:::tabs
@tab Docker Compose
你的代理必須為 `/realtime/socket` 傳遞 `Upgrade` 和 `Connection` 標頭，並讓連線保持開啟超過一分鐘。[設定代理](/docs/installation/docker-compose#設定代理) 有 Caddy、NGINX 和 Traefik 的設定。
@tab Kubernetes
OneUptime 的閘道會傳遞 WebSocket。在你自己的 ingress 控制器後面時，請把它的讀取和傳送逾時調高到一分鐘以上，並讓它傳遞 WebSocket：請參閱 [即時更新無法到達瀏覽器](/docs/installation/kubernetes#即時更新無法到達瀏覽器)。
:::

### OneUptime 前方的代理

`npm run doctor` 和 `diagnose.sh` 會讓 OneUptime 像瀏覽器和匯出器一樣，透過前方的任何東西開啟大家使用的位址。每個無法通過的項目都是一項發現，並附上要在回應的那個代理中變更的那一行：

- **主機名稱。** OneUptime 依 `Host` 標頭區分它自己的位址、狀態頁面和自訂網域，因此代理必須傳遞瀏覽器送出的那一個。Nginx：`proxy_set_header Host $host;`。Apache：`ProxyPreserveHost On`。
- **HTTPS。** 結束 TLS 的代理必須傳送 `X-Forwarded-Proto: https`，否則 OneUptime 會寫出 `http://` 連結，也不會在 HTTPS 上保留登入 Cookie。Nginx：`proxy_set_header X-Forwarded-Proto $scheme;`。
- **WebSocket。** 即時更新會在 `/realtime/` 上開啟 WebSocket。沒有它時，頁面會退回長輪詢，這比較慢，而且需要每個頁面的請求都到達同一台 App 伺服器。Nginx：`proxy_http_version 1.1;`、`proxy_set_header Upgrade $http_upgrade;` 和 `proxy_set_header Connection "upgrade";`。Cloudflare：**Network** 下的 **WebSockets**。
- **50 MB 的請求。** OneUptime 接受最大 50 MB 的請求：附件、探測器的螢幕截圖、遙測資料批次。除非另行設定，Nginx 會拒絕超過 1 MB 的請求：`client_max_body_size 50M;`。ingress-nginx：註解 `nginx.ingress.kubernetes.io/proxy-body-size: 50m`。
- **透過 gRPC 的 OTLP。** 除非匯出器會把 OTLP 透過 gRPC 傳送到這個位址，否則不需要變更。這時代理必須支援 HTTP/2，並依照 [透過你自己的代理](/docs/installation/docker-compose#透過你自己的代理) 所述設定。

OneUptime 會從代理的回應辨別它：它的 `Server` 和 `Via` 標頭，以及它的錯誤頁面。Nginx、ingress-nginx、Apache、Caddy、Traefik、HAProxy、Cloudflare，以及 AWS 和 Google Cloud 的負載平衡器各有自己的那一行；其他代理則會得到常見代理的那幾行。這項檢查會透過代理傳送約 55 MB 的資料，OneUptime 不會保留其中任何內容。伺服器自己的 `HOST`（例如 `localhost`）不會被檢查。

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

在你的代理中變更發現所指出的那一行，重新載入代理，然後再次執行 `npm run doctor`。[設定代理](/docs/installation/docker-compose#設定代理) 提供了讓所有內容都能通過的 Caddy 和 Nginx 設定。沒有你自己的代理時，回應的是 OneUptime 的 ingress，它會讓所有內容通過。
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` 會從 app Pod 透過發行前方的任何東西執行這項檢查：[檢查你的安裝](/docs/installation/kubernetes#檢查你的安裝) 說明如何取得它。chart 的閘道會讓所有內容通過，`nginx` 類別的 ingress 控制器（`ingress.enabled`）搭配 chart 在其 Ingress 上設定的註解也一樣。對於其他類別，請把其控制器需要的內容加到 Helm values 的 `ingress.annotations` 中，然後執行 `helm upgrade`，並再次執行 `diagnose.sh`。叢集前方的負載平衡器或 CDN 則在它自己的主控台中設定。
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

### 自訂網域憑證

OneUptime 無法為某些專案的自訂網域更新憑證，原因在此伺服器上：連接埠 80 對網際網路關閉、此伺服器無法連到 Let's Encrypt，或其 Let's Encrypt 帳戶已達到限制。更新失敗滿一天且某個憑證剩餘時間不到三週時，此問題才會出現，因此在瀏覽器拒絕該網域之前還有時間處理。因自身原因（例如其 DNS 記錄）而失敗的網域不計入，而是會寄電子郵件給其專案擁有者。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```

在伺服器的防火牆和雲端供應商處對網際網路開放連接埠 80，並讓它連到 OneUptime：前方的代理必須轉送 `/.well-known/acme-challenge/`。讓伺服器能透過 HTTPS 連到 `acme-v02.api.letsencrypt.org`。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

讓 Let's Encrypt 能連到叢集負載平衡器的連接埠 80，並讓 OneUptime 前方的代理轉送 `/.well-known/acme-challenge/`。讓 OneUptime 的 Pod 能透過 HTTPS 連到 `acme-v02.api.letsencrypt.org`。
:::

無須重新啟動任何東西：OneUptime 會自行重試，最遲在上次嘗試後六小時。**網路與網域** 會依原因統計仍無法更新的自訂網域。

### TLS 憑證驗證

`NODE_TLS_REJECT_UNAUTHORIZED=0` 會關閉 OneUptime 建立的每條 HTTPS 連線的憑證檢查，讓網路上的任何人都能讀取並變更它傳送的內容。請改為以一項設定信任你的網路所使用的憑證授權單位：[信任你自己的憑證授權單位](/docs/self-hosted/private-network-access#信任你自己的憑證授權單位) 有每個步驟。

:::tabs
@tab Docker Compose
從設定它的 `docker-compose.override.yml` 中移除 `NODE_TLS_REJECT_UNAUTHORIZED`：`config.env` 不會把它（以及 `NODE_EXTRA_CA_CERTS`）傳給任何容器。把你的憑證授權單位的憑證放在伺服器上的 PEM 檔案中，並在 `config.env` 中以 `TRUSTED_CA_CERTIFICATES_FILE` 指定它。然後執行 `npm start`。
@tab Kubernetes
把 `ssl.skipVerification` 設為 `false`，並從所有 `extraEnv` 中移除 `NODE_TLS_REJECT_UNAUTHORIZED`。在 `ssl.trustedCaBundle` 中提供你的憑證授權單位的憑證，它會把憑證掛載到每個執行 OneUptime 程式碼的 Pod 中。然後執行 `helm upgrade`。
:::

### 你自己的憑證授權單位

除了公開的憑證授權單位之外，OneUptime 也會信任提供給它的你自己的憑證授權單位：用於 SMTP 轉送伺服器、SSO 提供者、Webhook、受監測的網站，或檢查 TLS 的代理伺服器。該發現會說明它們所在的檔案無法讀取或不含任何憑證，因此 OneUptime 會拒絕由它們簽署的伺服器；或說明其中某個即將到期或已經到期。

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

第二個指令會列出 `TRUSTED_CA_CERTIFICATES_FILE` 所指定檔案中的憑證：先列出每個憑證的到期時間，再列出其主體。請把你的憑證授權單位的憑證以 PEM 格式放進該檔案（包括續約後的憑證），並讓所有人都能讀取它（`chmod 644`）。然後重新啟動 OneUptime：先執行 `npm stop`，再執行 `npm start`。`npm run doctor` 也會檢查這個檔案。
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

最後一個指令會列出憑證套件中的憑證：先列出每個憑證的到期時間，再列出其主體；使用 `ssl.trustedCaBundle.pem` 時，請自行把它們放進 `ca.pem`；使用 `ca.crt` 以外的鍵時，請以它取代 `ca\.crt`。請把你的憑證授權單位的憑證以 PEM 格式放進憑證套件中（包括續約後的憑證）。然後執行 `helm upgrade`；當憑證套件是你自己的 ConfigMap 或 Secret 時，請重新啟動 OneUptime 的 Pod：它們會在啟動時讀取它。
:::

[信任你自己的憑證授權單位](/docs/self-hosted/private-network-access#信任你自己的憑證授權單位) 有每個步驟。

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

### 啟動遷移

OneUptime 每次啟動時，以及在 Kubernetes 上的每個 migrate Job 中，它的啟動遷移會套用環境所設定的內容，例如 `GLOBAL_LLM_PROVIDER_*` 的 LLM 提供者。失敗的遷移會被略過，讓 OneUptime 仍能啟動，而它要套用的內容並未套用。它的錯誤會顯示在 OneUptime 健康狀態的 **遷移** 頁面上和日誌中，指出要修正的內容，最常見的是某個設定。一旦遷移執行時不再失敗，發現就會消失。

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -A 5 "Startup Migration Failed"
```

修正 `config.env` 中的設定，然後執行 `npm start`：OneUptime 會在啟動時執行它的啟動遷移。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

修正你 Helm values 中的值並執行 `helm upgrade`，或在沒有任何值變更時，重新啟動應用程式 Pod：每個 Pod 都會在啟動時執行啟動遷移。
:::

### 主要管理員的雙重驗證

主要管理員可以變更這台伺服器的每個設定，並管理每個專案和使用者，因此一組被竊取的密碼就足以接管它。發現會指出每個只憑密碼就能登入的主要管理員。他們每個人都要在 Dashboard 中自己的個人資料上開啟雙重驗證，如 [開啟雙重驗證](/docs/introduction/your-account#開啟雙重驗證) 所示。或者在 **Admin Dashboard > 設定 > 驗證** 中開啟 **要求每位主管理員使用雙重驗證**：之後他們每個人都會在下次登入時設定一個驗證器應用程式或安全金鑰。在所有人都設定好之前，發現不會列出任何人的名字，只會說明還有多少人尚未設定，你不需要做任何事。帳戶由單一登入建立的主要管理員不列入：他們的身分識別提供者會要求第二個驗證因素。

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
npm run logs -- app | grep -i license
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
npm run logs -- app | grep -i -E 'whatsapp|telegram'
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
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime in-container fetch '<channel URL>'
```
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container fetch '<channel URL>'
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

當這台伺服器的電子郵件停止運作時，OneUptime 無法以電子郵件通知主要管理員。它會以推播通知他們登入過 OneUptime 應用程式的每台裝置，或以簡訊傳送到 Admin Dashboard 中 **OneUptime 健康狀態** 下 **故障通知** 卡片所填的號碼。發現指出兩者都無法送達任何人：沒有任何主要管理員有推播能送達的裝置，也沒有填寫接收簡訊的號碼。請以主要管理員身分登入 OneUptime 應用程式，或在該卡片上填寫接收簡訊的號碼，簡訊會透過伺服器自己的簡訊設定傳送。然後在那裡選擇 **傳送測試**：它會說明每種方式的結果。請參閱 [在電子郵件或探測器停止時收到通知](/docs/emails/email-providers#在電子郵件或探測器停止時收到通知)。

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
npm run logs -- app | grep "could not be started"
```

當 `worker` 容器在執行時，也請閱讀 `npm run logs -- worker`。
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
npm run logs -- app | grep -i "email event"
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -i "email event"
```
:::

## 從主機和叢集看到的

OneUptime 從內部檢查自己，因此看不到自身不斷重新啟動的容器、正在填滿的伺服器磁碟，或從未啟動的 Pod。排程的 doctor 會從外部檢查這些，並把它發現的問題回報給 OneUptime 健康狀態：在 Docker Compose 上位於 **從主機看到的** 下，在 Kubernetes 上位於 **從叢集看到的** 下，每一項都附有它上次回報的時間。需要修正的發現會通知主要管理員一次，就像 OneUptime 自己的發現一樣。報告包含每項發現的說明和修正方法，絕不包含日誌行或設定。

- 在 Docker Compose 上，`npm start` 會排程每 15 分鐘執行一次 `npm run doctor -- --report`，使用 systemd 計時器，無法使用 systemd 時則使用 cron 行。`config.env` 中的 `DOCTOR_SCHEDULE` 指定執行頻率：`5m`、`10m`、`15m`、`30m` 或 `1h`，或 `off`。
- 在 Kubernetes 上，Helm chart 的 doctor CronJob 每 15 分鐘在 OneUptime 的命名空間中執行一次 `diagnose.sh`。它的角色會讀取那裡的 OneUptime Pod、事件（event）、Job、Deployment、磁碟區宣告和自動調整器，但不會讀取密鑰、日誌，也不會開啟 shell。Helm values 中的 `doctor.schedule.everyMinutes` 指定執行頻率，`doctor.schedule.enabled: false` 則會關閉它。

### 從主機或叢集看到的

每項發現都會說明 doctor 發現了什麼，以及修正方法。無法執行的檢查會列在它們下方，並附上原因與處理方式。如果 doctor 什麼都沒能檢查，這本身就是一項發現，並附上原因與它所需的條件。執行 doctor 以查看每項的完整內容：

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

依它說的修正。下一份報告會略過已修正的項目，該發現就會消失。
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

依它說的修正。CronJob 的下一份報告會略過已修正的項目，該發現就會消失。
:::

### 沒有來自排程 doctor 的報告

超過排程間隔的兩倍時間沒有收到報告時，OneUptime 健康狀態會說明這一點：在收到報告之前，只有主機或叢集才看得到的問題都不會被檢查。

:::tabs
@tab Docker Compose
查看排程是否有執行，以及某次執行為何沒有回報：

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

沒有 systemd 時，`crontab -l` 會顯示它的那一行，以 root 執行時則是 `/etc/cron.d/oneuptime-doctor`。`npm start` 會恢復排程。若要停止它，請在 `config.env` 中設定 `DOCTOR_SCHEDULE=off`，然後執行 `npm start`。
@tab Kubernetes
查看 CronJob 最近的執行，並讀取其中一次的日誌：

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

失敗的 Job 會在日誌中說明原因。在安裝或升級 OneUptime 期間，如果某次執行發現它尚未就緒，就會正常結束而不報錯，由下一次執行再次檢查。Kubernetes 會在失敗的 Job 結束一天後將其刪除。

若要停止它，請在 Helm values 中把 `doctor.schedule.enabled` 設為 `false`，然後執行 `helm upgrade`。OneUptime 健康狀態會在最後一份報告的 7 天後停止等待它的報告。
:::

## 無法執行的檢查

當 OneUptime 無法讀取它要檢查的內容時，它會如實說明，而不是說它健康：它的資料存放區的時鐘、它是否拒絕遙測資料，或 `ENCRYPTION_SECRET` 是否為資料庫加密時所用的金鑰。原因記錄在應用程式的日誌中，在提到 `AdminHealth` 的那一行。最常見的是某個資料存放區沒有回應：請先修正那個發現。然後選擇 **重新檢查**。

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

## 有專屬指南的發現

這些發現會連結到涵蓋它們的指南，適用於 Docker Compose 和 Kubernetes：

| 發現 | 指南 |
| --- | --- |
| 資料庫遷移失敗或仍在執行，以及中途停止的升級 | [再次執行遷移](/docs/installation/upgrading#再次執行遷移) |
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
| 版本、進行中的升級，以及由較新版本遷移過的資料庫 | [升級](/docs/installation/upgrading)，在獨立快速開始上則為 [更新快速開始](/docs/installation/docker-compose#更新快速開始) |
| 資料存放區版本：比 OneUptime 執行所需的版本舊、已達生命週期終點，或比 OneUptime 測試過的版本新 | [資料存放區版本](/docs/installation/upgrading#資料存放區版本) |
