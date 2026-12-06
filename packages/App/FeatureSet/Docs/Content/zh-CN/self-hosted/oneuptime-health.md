# OneUptime 健康状况

OneUptime 每 5 分钟检查一次自身：它的数据库、后台任务、探测器、地址和设置。需要关注的问题列在 Admin Dashboard 中 **OneUptime 健康状况** 的顶部，最严重的排在最前。在服务器上，Docker Compose 的 `npm run doctor` 以及 Kubernetes 的 `helm test` 和 `diagnose.sh` 会输出同样的发现。每个发现都链接到本页上对应的小节，或者链接到完整介绍它的指南。

:::cards
- [开始之前](#开始之前): 发现列在哪里，以及本页使用的命令。
- [没有响应的数据存储](#没有响应的数据存储): PostgreSQL、ClickHouse 和 Valkey。
- [PostgreSQL 健康状况](#postgresql-健康状况): 连接、OneUptime 的连接池、锁等待、长事务、表膨胀、事务 ID 年龄、磁盘和复制槽、只读副本、连接池代理以及 PostgreSQL 的 TLS 证书。
- [Valkey 健康状况](#valkey-健康状况): 它的淘汰策略、内存、连接和写入磁盘。
- [ClickHouse 健康状况](#clickhouse-健康状况): 被拒绝的插入、变更、分区片段、它的磁盘和它的架构。
- [遥测与时钟](#遥测与时钟): 被拒绝的遥测数据，以及不一致的时钟。
- [探测器](#探测器): 批处理、Ping、合成浏览器和副本。
- [Address and certificates](#address-and-certificates): Visitor addresses, live updates, the proxy in front of OneUptime, TLS, your own certificate authority and custom domains' certificates.
- [设置、许可证与消息](#设置许可证与消息): 环境变量、启动迁移、主管理员的双因素身份验证、企业版许可证、消息通道和自定义渠道，以及 Slack 和 Microsoft Teams。
- [从主机和集群看到](#从主机和集群看到): 计划运行的 doctor 在服务器上或集群中发现的问题，以及它的报告何时停止。
- [无法运行的检查](#无法运行的检查): OneUptime 无法读取它所检查的内容时。
- [有专门指南的发现](#有专门指南的发现): 迁移和升级、后台任务和计划任务、进程和版本、ClickHouse 被拒绝的插入和保留期、密钥、心跳、网络、Twilio 的回调以及更新。
:::

## 开始之前

Docker Compose 的命令在服务器上、安装 OneUptime 的文件夹中运行。Kubernetes 的命令使用 release 名称 `my-oneuptime`，与 [Kubernetes 和 Helm](/docs/installation/kubernetes) 中相同：请换成你的名称；如果 OneUptime 不在 kubectl 的当前命名空间中运行，请在每条命令中加上 `-n <namespace>`。这些命令访问的是 OneUptime 自带的 PostgreSQL、ClickHouse 和 Valkey。如果你运行的是自己的数据存储，请用你自己的客户端运行同样的查询。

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

`diagnose.sh` 会输出同样的内容，还会检查 Pod、卷和 ingress：请参阅[故障排除](/docs/installation/kubernetes#故障排除)。
:::

## 没有响应的数据存储

### PostgreSQL 没有响应

PostgreSQL 保存项目、监视器、事件、状态页面和用户。它没有响应时，OneUptime 无法读取或保存任何内容。常见原因（按可能性从高到低）：它的容器或 Pod 已停止或不断重启、它的磁盘已满、OneUptime 用来连接的密码不是 PostgreSQL 的密码、它的内存耗尽，或者所有连接都已被占用。

如果该发现指出 PostgreSQL 的磁盘已满，请参阅 [PostgreSQL 磁盘](#postgresql-磁盘)。如果它指出在 PostgreSQL 有响应的情况下 OneUptime 的连接池已满，说明 PostgreSQL 在运行：请参阅 [PostgreSQL 连接池](#postgresql-连接池)。

:::tabs
@tab Docker Compose
查看它是否在运行，并了解它停止的原因：

```bash
npm run ps
npm run logs --services=postgres
df -h
```

磁盘已满：释放服务器上的空间，然后运行 `npm start`。日志中出现 `password authentication failed`：把 `config.env` 中的 `DATABASE_PASSWORD` 改回创建 PostgreSQL 时所用的密码，然后运行 `npm start`。否则，运行 `npm start` 重新启动它。
@tab Kubernetes
查看它是否在运行，并了解它停止的原因：

```bash
kubectl get pod my-oneuptime-postgresql-0
kubectl describe pod my-oneuptime-postgresql-0
kubectl logs my-oneuptime-postgresql-0 -c postgresql --previous --tail=200
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
```

`kubectl describe` 中出现 `OOMKilled`：调高 Helm values 中的 `postgresql.primary.resources.limits.memory`。磁盘已满：调高 `postgresql.primary.persistence.size`。然后运行 `helm upgrade`。如果使用你自己的 PostgreSQL（`externalPostgres`），请检查它是否在运行，以及此集群能否访问它。
:::

### ClickHouse 没有响应

ClickHouse 保存日志、指标、追踪和监视器结果。它没有响应时，这些数据都不会被保存。常见原因：它的容器或 Pod 已停止、它的磁盘已满，或者它的内存耗尽。

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs --services=clickhouse
df -h
```

磁盘已满：释放服务器上的空间，并在 OneUptime 健康状况的 **ClickHouse** 页面上开启自动清理，然后运行 `npm start`。
@tab Kubernetes
```bash
kubectl get pod my-oneuptime-clickhouse-shard0-0
kubectl describe pod my-oneuptime-clickhouse-shard0-0
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --previous --tail=200
```

`kubectl describe` 中出现 `OOMKilled`：调高 `clickhouse.resources.limits.memory`。磁盘已满：调高 `clickhouse.persistence.size`。然后运行 `helm upgrade`。
:::

### Valkey 没有响应

Valkey 保存后台任务队列和实时更新。它没有响应时，后台任务和实时更新都会停止。当队列在单独的 Valkey 上运行时（`VALKEY_QUEUE_HOST`，或 Helm values 中的 `valkey.queue.enabled`），该发现会显示 **队列 Valkey**，遥测摄取和探测器更新也会停止。常见原因：它的容器或 Pod 已停止、它的内存耗尽，或者 OneUptime 用来连接的密码不是 Valkey 的密码。

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs --services=valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

Valkey 正常工作时，最后一条命令会返回 `PONG`。运行 `npm start` 重新启动它。如果使用你自己的 Valkey，请检查 `config.env` 中的 `VALKEY_HOST` 和 `VALKEY_QUEUE_HOST` 是否指向它，以及服务器能否访问它。
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0 my-oneuptime-valkey-queue-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

只有设置了 `valkey.queue.enabled` 时才会有 `my-oneuptime-valkey-queue-0` Pod。`kubectl describe pod` 中出现 `OOMKilled`：调高 `valkey.master.resources.limits.memory`（队列 Valkey 则为 `valkey.queue.master.resources.limits.memory`），然后运行 `helm upgrade`。
:::

## PostgreSQL 健康状况

### PostgreSQL 连接

PostgreSQL 的连接数接近 `max_connections`。一旦所有连接都被占用，它就会拒绝新的连接，请求和后台任务都会失败。

OneUptime Health counts every connection against what OneUptime's role can open, and judges it by one rule in its findings, on **Health > Capacity** and in its emails, and in the outage notifications. From 80% it is worth a look: Capacity says it is near its limit and emails the master admins. From 90% it is something to fix: the Capacity email is marked critical, and an outage notification goes out. The notification says it is over once the count is back under 80%.

:::tabs
@tab Docker Compose
查看谁持有这些连接：

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

运行 PgBouncer：启动 `docker-compose.scale.yml` 的 `pgbouncer` 配置档，并在 `config.env` 中设置 `DATABASE_HOST=pgbouncer` 和 `DATABASE_PORT=6432`。或者调高 `config.env` 中的 `POSTGRES_MAX_CONNECTIONS`。然后运行 `npm start`。
@tab Kubernetes
查看谁持有这些连接：

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

在 Helm values 中设置 `pgbouncer.enabled: true`。或者调高 PostgreSQL 的 `max_connections`，并调低 `deployment.databaseMaxOpenConnections`（即每个 Pod 打开的连接数）。然后运行 `helm upgrade`。
:::

### PostgreSQL 连接池

每个 OneUptime 进程最多打开固定数量的 PostgreSQL 连接，即它的连接池：默认为 50 个。检查开始和结束时连接池都已满，并且有查询在等待连接。等待过久的查询会失败。常见原因是持有连接的慢查询或被阻塞的查询：**PostgreSQL 锁等待** 和 **PostgreSQL 长事务** 会指出挡路的会话，因此请先修复它们。当某个进程的查询一直等到失败时，它的 **PostgreSQL** 发现会指出在 PostgreSQL 有响应的情况下连接池已满，此修复方法同样适用。

:::tabs
@tab Docker Compose
查看哪些容器持有连接、处于什么状态，以及运行时间最长的查询：

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

如果 OneUptime 需要更多连接，请把 `config.env` 中的 `DATABASE_MAX_OPEN_CONNECTIONS` 设为高于其默认值 50，同时让每个容器的连接池都保持在 PostgreSQL 的 `max_connections`（`POSTGRES_MAX_CONNECTIONS`）之内。然后运行 `npm start`。
@tab Kubernetes
查看哪些 Pod 持有连接、处于什么状态，以及运行时间最长的查询：

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

如果 OneUptime 需要更多连接，请调高 Helm values 中的 `deployment.databaseMaxOpenConnections`，或某个组件自己的 `databaseMaxOpenConnections`，同时让每个 Pod 的连接池都保持在 PostgreSQL 的 `max_connections` 之内。然后运行 `helm upgrade`。
:::

### PostgreSQL 锁等待

有查询在等待其他查询持有的锁。需要相同行的请求和后台任务也会一起等待。常见原因是一个长事务，或者某个已停止的进程留下的仍在运行的查询。

在每个版本上，OneUptime 健康状况的 **PostgreSQL** 页面都会在 **锁等待** 下列出它们：每个等待中的查询、持有其锁的查询，以及结束该查询的语句。请像下面那样用 `psql` 运行它们：第一条取消查询，第二条结束它的连接，这也会结束遗留未关闭的事务。

:::tabs
@tab Docker Compose
列出每个等待中的查询、阻塞它的查询，以及它已等待的时间：

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

用阻塞查询的 `blocking_pid` 结束它，先用温和的方式：

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
列出每个等待中的查询、阻塞它的查询，以及它已等待的时间：

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

用阻塞查询的 `blocking_pid` 结束它，先用温和的方式：

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL 长事务

某个事务已经打开超过一小时，因此 vacuum 无法删除它可能仍会看到的行：表及其索引不断增长，查询变慢。OneUptime 自己的会话不会让事务保持打开这么久，但其数据库的其他客户端可能会：在 `BEGIN` 之后一直开着的 `psql`、运行很久的 `pg_dump`、报表工具、没人提交的预备事务，或者备库或消费者已落后的复制槽。该发现会指出是哪一个：会话及其进程 ID、预备事务及其 gid，或者复制槽。超过 6 小时，或者一旦它让 vacuum 落后超过 1 亿个事务 ID，它就成为需要修复的问题。除非备份或恢复卡住了，否则请让它完成；切勿结束正在运行 OneUptime 迁移的会话：中途被结束的迁移会在下次启动时从头开始。

:::tabs
@tab Docker Compose
列出打开时间最长的事务，以及预备事务：

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

用进程 ID 结束该发现指出的会话，这会回滚它的事务。用 gid 提交或回滚预备事务，就像准备它的应用程序会做的那样：

```bash
echo "SELECT pg_terminate_backend(<pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

按照 [PostgreSQL 复制槽](#postgresql-复制槽) 中的方法，删除其备库或消费者已不存在的复制槽。
@tab Kubernetes
列出打开时间最长的事务，以及预备事务：

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

用进程 ID 结束该发现指出的会话，这会回滚它的事务。用 gid 提交或回滚预备事务，就像准备它的应用程序会做的那样：

```bash
echo "SELECT pg_terminate_backend(<pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

按照 [PostgreSQL 复制槽](#postgresql-复制槽) 中的方法，删除其备库或消费者已不存在的复制槽。
:::

### PostgreSQL 表膨胀

某个表有超过一百万个死行，超过其活行数的五分之一，并且 vacuum 已经一天没有清理它。死行是更新和删除留下的行，直到 vacuum 删除它们为止：在此之前，表及其索引会不断增长，读取它的查询会变慢。当有东西阻碍 vacuum 时，该发现会指出它：请先按照 [PostgreSQL 长事务](#postgresql-长事务) 中的方法结束它，因为 vacuum 无法删除仍被持有的行。

:::tabs
@tab Docker Compose
查看死行最多的表、每个表上次执行 vacuum 的时间，以及 autovacuum 是否开启：

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

对该发现指出的表执行 vacuum：

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

如果再次发生，请检查 PostgreSQL 和该表的 autovacuum 是否都已开启。
@tab Kubernetes
查看死行最多的表、每个表上次执行 vacuum 的时间，以及 autovacuum 是否开启：

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

对该发现指出的表执行 vacuum：

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

如果再次发生，请检查 PostgreSQL 和该表的 autovacuum 是否都已开启。
:::

### PostgreSQL 事务 ID 年龄

PostgreSQL 为事务编号，必须在编号用尽之前冻结旧行。当 autovacuum 跟不上时，最旧的事务 ID 会逐渐逼近上限，到达上限时 PostgreSQL 会停止接受写入以保护数据。常见原因：autovacuum 已关闭或太慢，或者一个长时间保持打开的事务阻止它冻结行。

:::tabs
@tab Docker Compose
查看每个数据库的年龄、最旧的表，以及保持打开的事务：

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

用 `pg_terminate_backend(<pid>)` 结束已经打开数小时的事务，并冻结最旧的表：

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
查看每个数据库的年龄、最旧的表，以及保持打开的事务：

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

用 `pg_terminate_backend(<pid>)` 结束已经打开数小时的事务，并冻结最旧的表：

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### PostgreSQL 磁盘

PostgreSQL 的卷快满了，或者 PostgreSQL 因磁盘已满而拒绝了一次写入。每个事件、警报、监视器状态变化和值班事件都保存在 PostgreSQL 中。磁盘一旦写满，它就会拒绝所有写入，而一旦无法写入 WAL，它就会停止：OneUptime 也随之停止。OneUptime 把每个数据库和 WAL 都计入卷的大小：使用率从 80% 起值得关注，从 90% 起需要修复。**健康状况 > 容量** 也会给主管理员发送电子邮件。在任何安装上，被拒绝的写入都会在最后一次之后持续报告 10 分钟。当没有任何东西使用的复制槽在卷上保留 WAL 时，该发现会指出它：请参阅 [PostgreSQL 复制槽](#postgresql-复制槽)。

:::tabs
@tab Docker Compose
自带的 PostgreSQL 把数据保存在服务器自身磁盘上的 `postgres` 卷中，**ClickHouse 磁盘** 发现已经在监视这块磁盘。查看磁盘有多满，以及空间被什么占用：

```bash
df -h
echo "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY pg_database_size(datname) DESC; SELECT pg_size_pretty(sum(size)) AS wal FROM pg_ls_waldir();" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

释放服务器磁盘上的空间，或者扩大磁盘。当 PostgreSQL 有自己的磁盘时，把 `config.env` 中的 `POSTGRES_VOLUME_SIZE_BYTES` 设为该磁盘的大小（`500G`、`500Gi` 或字节数）并运行 `npm start`，这样 OneUptime 才能说明它有多满。扩大磁盘后请重新设置。
@tab Kubernetes
chart 会把 PostgreSQL 卷的大小告诉 OneUptime：`postgresql.primary.persistence.size`（默认为 25Gi），使用 CloudNativePG 时则为 `postgresOperator.cnpg.persistence.size`。对于你自己的 PostgreSQL，请把 `externalPostgres.volumeSize` 设为其磁盘的大小。查看卷有多满，以及它的 StorageClass 能否扩大它：

```bash
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

在 Helm values 中调高该大小并运行 `helm upgrade`：如果卷的 StorageClass 允许卷扩展，卷会就地扩大。对于你自己的 PostgreSQL，请在它运行的地方扩大磁盘，然后把 `externalPostgres.volumeSize` 设为新的大小。
:::

### PostgreSQL 复制槽

复制槽会保留其备库或消费者尚未接收的每个 WAL 段。当不再有任何东西使用该复制槽时（例如已被移除的备库，或已停止的备份或变更数据捕获工具），它会永久保留这些段，PostgreSQL 的磁盘就会写满。该发现会指出没有任何东西使用、却保留了超过 1 GB WAL 的复制槽，并在超过 10 GB 或卷的五分之一时把它列为需要修复的问题。只有在不再需要它时才删除它。如果某个备库或工具仍需要它，请让其恢复运行，以便追上进度。

:::tabs
@tab Docker Compose
列出各个复制槽、每个是否有东西在使用，以及每个保留的 WAL：

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

删除该发现指出的复制槽：

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
列出各个复制槽、每个是否有东西在使用，以及每个保留的 WAL：

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

删除该发现指出的复制槽：

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

如果使用你自己的 PostgreSQL，请用你自己的客户端运行同样的语句。
:::

### PostgreSQL 只读副本

OneUptime 把只读查询发送到只读副本，但该副本没有响应，因此这些查询改为发送到主库。不会丢失任何内容，但所有工作都由主库承担。

:::tabs
@tab Docker Compose
`config.env` 中的 `DATABASE_READ_REPLICA_HOST` 和 `DATABASE_READ_REPLICA_PORT` 指定了该副本。查看它们的值，以及 app 无法访问它的原因：

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs --services=app | grep -i replica
```

启动该副本或修正其地址，然后运行 `npm start`。要停止使用它，请清空 `DATABASE_READ_REPLICA_HOST` 并运行 `npm start`。
@tab Kubernetes
使用 CloudNativePG 时，如果 `postgresOperator.cnpg.instances` 大于 1，chart 会把 OneUptime 指向其只读 Service。如果使用你自己的 PostgreSQL，则由 `externalPostgres.readReplica.host` 和 `externalPostgres.readReplica.port` 指定该副本。查看副本是否在运行：

```bash
kubectl get pods -l cnpg.io/cluster
kubectl logs deploy/my-oneuptime-app --tail=200 | grep -i replica
```

启动该副本或修正其地址，然后运行 `helm upgrade`。要停止使用它，请设置 `postgresOperator.cnpg.readReplica.enabled: false`，或清空 `externalPostgres.readReplica.host`。
:::

### PostgreSQL 会话设置

OneUptime 在连接时会向 PostgreSQL 请求 `lock_timeout` 和 `jit=off`。PostgreSQL 前面的连接池代理（例如你自己的 PgBouncer）丢弃了它们，因此查询可能会无休止地等待锁。

:::tabs
@tab Docker Compose
用你自己的客户端通过连接池代理连接，并运行 `SHOW lock_timeout; SHOW jit;`，查看会话得到的值。在数据库上设置它们，这样无论连接池代理丢弃什么，每个会话都会有这些设置：

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

或者在你的 PgBouncer 配置中把 `options` 加入 `ignore_startup_parameters`。
@tab Kubernetes
chart 自带的 PgBouncer 已经会传递它们（`pgbouncer.ignoreStartupParameters`），它的 PostgreSQL 也自带 `lock_timeout`。如果使用你自己的连接池代理或 PostgreSQL，请在数据库上设置它们：

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

对于外部 PostgreSQL，请用你自己的客户端运行同样的语句。
:::

### PostgreSQL TLS 证书

OneUptime 通过 TLS 连接 PostgreSQL，但不检查 PostgreSQL 的证书。连接是加密的，但能够介入两者之间的人可以冒充数据库，读取 OneUptime 发送给它的内容。开始检查证书后，只有当你提供的 CA（未提供时为公共 CA）为它要连接的主机签发了该证书时，OneUptime 才会连接。

:::tabs
@tab Docker Compose
查看 `config.env` 的设置：

```bash
grep -E '^DATABASE_SSL_(ENABLED|REJECT_UNAUTHORIZED|CA)=' config.env
```

设置 `DATABASE_SSL_REJECT_UNAUTHORIZED=true`；除非 PostgreSQL 的证书由公共 CA 签发，否则把签发它的 CA 写入 `DATABASE_SSL_CA`；然后运行 `npm start`。证书未通过校验时，OneUptime 不会连接，app 的日志会说明原因：

```bash
npm run logs --services=app | grep "TLS verification of PostgreSQL"
```
@tab Kubernetes
查看 app 从你的 values 中得到的设置：

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

设置 `externalPostgres.ssl.verify: true`；除非 PostgreSQL 的证书由公共 CA 签发，否则把签发它的 CA 写入 `externalPostgres.ssl.ca`；然后运行 `helm upgrade`。证书未通过校验时，OneUptime 不会连接，app 和迁移 Job 的日志会说明原因：

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS verification of PostgreSQL"
```
:::

## Valkey 健康状况

### Valkey 淘汰策略

当 Valkey 的 `maxmemory-policy` 不是 `noeviction` 时，它会丢弃键来腾出空间。后台任务队列及其锁都位于 Valkey 中，因此它可能悄无声息地丢弃一个任务或一个锁。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli CONFIG GET maxmemory-policy'
```

OneUptime 自带的 Valkey 以 `noeviction` 启动。如果使用你自己的 Valkey，请在其配置中设置 `maxmemory-policy noeviction`。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli CONFIG GET maxmemory-policy
```

chart 的 Valkey 以 `noeviction` 启动：如果你设置了 `valkey.commonConfiguration`，请保留它。如果使用你自己的 Valkey 或托管的 Valkey，请在那里设置 `maxmemory-policy noeviction`。
:::

### Valkey 内存

Valkey is close to its `maxmemory`, or has none. Once full it refuses writes: background jobs cannot be queued, and telemetry is refused.

OneUptime Health judges it by one rule in its findings, on **Health > Capacity** and in its emails, and in the outage notifications. From 70% of `maxmemory` it is worth a look: Capacity says it is near its limit and emails the master admins. From 85% it is something to fix: OneUptime refuses telemetry there (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`, which is something to fix from its own line when you set it lower), the Capacity email is marked critical, and an outage notification goes out. The notification says it is over once Valkey is back under 70%. A Valkey with no `maxmemory` is worth a look too: it grows until its server runs out of memory, and is then killed.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

调高 `config.env` 中的 `VALKEY_MAX_MEMORY`（为空时为 `2gb`），然后运行 `npm start`。如果队列不断增长，说明 worker 跟不上：请参阅[没有服务器处理队列时](/docs/self-hosted/architecture#没有服务器处理队列时)。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

调高 `valkey.master.resources.limits.memory`（Valkey 的 `maxmemory` 是它的一部分），或设置 `valkey.maxmemory`。要把队列与缓存分开，请设置 `valkey.queue.enabled: true`。然后运行 `helm upgrade`。
:::

### Valkey 键淘汰

Valkey 已经丢弃键来腾出空间，随之丢失的还有后台任务、速率限制计数器或锁。当淘汰策略不是 `noeviction` 且内存已满时就会发生这种情况。请按照 [Valkey 淘汰策略](#valkey-淘汰策略) 和 [Valkey 内存](#valkey-内存) 中的方法修复这两项。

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

### Valkey 拒绝的连接

Valkey 因达到 `maxclients` 而拒绝了连接。每个 app、worker 和探测器的连接都计算在内。

As with evicted keys, OneUptime Health tells you how many it refused in the last 30 minutes, and the finding goes away half an hour after the last one. From 100 in that time it is something to fix.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO clients' | grep -E 'connected_clients|maxclients'
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep rejected_connections
```

减少运行的 `app` 和 `worker` 容器，或者在你自己的 Valkey 的配置中调高 `maxclients`。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO clients | grep -E 'connected_clients|maxclients'
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep rejected_connections
```

调低 app、worker 和 telemetry writer 最多可扩展到的副本数，或者通过 `valkey.commonConfiguration` 调高 `maxclients`，然后运行 `helm upgrade`。
:::

### Valkey 持久化

Valkey 无法写入其磁盘。在能够写入之前，它可能会以 `MISCONF` 错误拒绝所有写入。常见原因：磁盘已满、它无法写入的卷，或者不允许它 fork 的主机。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep -E 'status|last_bgsave|aof_last'
npm run logs --services=valkey
df -h
```

释放服务器上的空间。如果日志显示 fork 失败，请在主机上用 `sysctl` 设置 `vm.overcommit_memory = 1`。然后运行 `npm start`。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep -E 'status|last_bgsave|aof_last'
kubectl logs my-oneuptime-valkey-0 -c valkey --tail=200
```

卷已满：调高 `valkey.master.persistence.size`，然后运行 `helm upgrade`。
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

## ClickHouse 健康状况

### ClickHouse 写入背压

ClickHouse 正在拒绝插入，因此 OneUptime 会暂缓遥测数据，它的 worker 也在等待。常见原因：它的磁盘快满了、合并落后（[ClickHouse 活跃分区块](#clickhouse-活跃分区块)），或者同时运行的插入太多。

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs --services=clickhouse
```

释放磁盘空间，然后调低 `config.env` 中的 `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` 以减少同时运行的插入，并运行 `npm start`。
@tab Kubernetes
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

磁盘快满时调高 `clickhouse.persistence.size`，并调低 `app.telemetryFanInMaxConcurrentInserts`（启用 `worker.enabled` 时还有 `worker.telemetryFanInMaxConcurrentInserts`）以减少同时运行的插入。然后运行 `helm upgrade`。
:::

在 OneUptime 健康状况的 **ClickHouse** 页面上，**ClickHouse 容量** 显示各个磁盘以及每个表保存的数据，**变更和合并** 显示正在运行的合并，以及限制插入和合并的设置。

### ClickHouse 变更任务

ClickHouse 未能运行变更，即保留期和清理所用的 `ALTER TABLE ... DELETE` 和 `UPDATE` 语句。失败的变更会被重试，并阻碍其所在表上排在它之后的变更。

在每个版本上，OneUptime 健康状况的 **ClickHouse** 页面都会在 **变更和合并** 下列出它们：ClickHouse 尚未完成的每个变更、每个变更失败的原因，以及终止该变更的语句。请修复导致失败的问题，通常是磁盘已满。要终止无法成功的变更，请像下面那样用 `clickhouse-client` 运行它的语句。

:::tabs
@tab Docker Compose
列出失败的变更，以及每个失败的原因：

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

修复 `latest_fail_reason` 指出的问题，通常是磁盘已满。要停止无法成功的变更，请把该页面显示的语句放在引号之间：

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
列出失败的变更，以及每个失败的原因：

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

修复 `latest_fail_reason` 指出的问题，通常是磁盘已满。要停止无法成功的变更，请把该页面显示的语句放在引号之间：

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
:::

### ClickHouse 活跃分区块

每次插入都会写入一个分区片段，ClickHouse 会在后台合并分区片段。某个分区的活跃分区片段过多，说明合并落后了；达到 300 个时，ClickHouse 会拒绝向其中插入。常见原因：大量小批量插入，或者 ClickHouse 用于合并的 CPU 或磁盘速度不足。

:::tabs
@tab Docker Compose
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime 已经在批量插入遥测数据。让批次更大、更少：调高 `config.env` 中的 `TELEMETRY_FANIN_MAX_WAIT_MS` 并调低 `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS`，然后运行 `npm start`。如果合并仍然落后，请为服务器提供更多 CPU。
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime 已经在批量插入遥测数据。让批次更大、更少：调高 `app.telemetryFanInMaxWaitMs` 并调低 `app.telemetryFanInMaxConcurrentInserts`（启用 `worker.enabled` 时，`worker` 下的同名设置也一样）。用 `clickhouse.resources` 为 ClickHouse 提供更多 CPU。然后运行 `helm upgrade`。
:::

### ClickHouse 磁盘

ClickHouse 的磁盘快满了。磁盘写满后，ClickHouse 会停止保存遥测数据。

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
df -h
```

为服务器的磁盘提供更多空间，或者让 OneUptime 保留更少的数据：在 OneUptime 健康状况的 **ClickHouse** 页面上的 **ClickHouse 容量策略** 下开启自动清理，并缩短发送数据最多的项目的保留期。
@tab Kubernetes
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl get pvc
```

调高 `clickhouse.persistence.size` 并运行 `helm upgrade`：当存储类允许时，chart 会就地扩大卷。或者在 OneUptime 健康状况的 **ClickHouse** 页面上的 **ClickHouse 容量策略** 下开启自动清理。
:::

预测即将写满的磁盘也用同样的方法修复：[何时写满](/docs/self-hosted/clickhouse-disk#何时写满)说明了 OneUptime 如何预测。

### ClickHouse 架构

每次升级都会让 ClickHouse 的表与该版本的模型同步。同步只做添加：类型与模型不同的列保持原样，无法创建的物化视图会被略过，因此由该视图填充的遥测数据会停止填充。OneUptime 健康状况的 **迁移** 页面会列出最近一次同步未能完成的操作。该版本的数据迁移仍可能更改它。如果已没有待运行的数据迁移，请在 OneUptime 的 GitHub 上提交一个 issue，附上该页面列出的内容：更改列或重建视图是数据迁移的工作。

:::tabs
@tab Docker Compose
OneUptime 在启动时同步架构。查看同步记录的日志，以及该列在 ClickHouse 中的类型：

```bash
npm run logs --services=app | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
chart 的迁移 Job 会同步架构，每次 `helm upgrade` 一次。查看同步记录的日志，以及该列在 ClickHouse 中的类型：

```bash
kubectl logs -l app=my-oneuptime-migrate --tail=-1 | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

设置 `migrate.enabled: false` 时，由 app Pod 在启动时同步它：请改为查看 `kubectl logs deploy/my-oneuptime-app --tail=2000`。
:::

### 未存储的审计日志条目

worker 把每个审计日志条目存储到 ClickHouse 中，当 ClickHouse 拒绝时会在大约一天内不断重试。该发现会说明至少还有多少条目未存储：审计日志的队列会保留持有这些条目的任务（最近 10,000 个任务），直到主管理员重试或舍弃它们，而这些条目不存储在其他任何地方。首先找出 ClickHouse 拒绝插入的原因，例如磁盘没有空间：请参阅[当 ClickHouse 拒绝遥测数据时](/docs/self-hosted/clickhouse-disk#当-clickhouse-拒绝遥测数据时)。它接受插入后，在 Admin Dashboard 中 **OneUptime 健康状况** 的第一页上，选择此发现下的 **重试**。**舍弃** 会永久删除它们。请参阅[审计日志条目无法存储时](/docs/self-hosted/architecture#审计日志条目无法存储时)。

:::tabs
@tab Docker Compose
在条目被存储或舍弃之前，`npm run doctor` 会说明有多少条目未存储：

```bash
npm run doctor
```
@tab Kubernetes
在条目被存储或舍弃之前，`helm test` 会说明有多少条目未存储：

```bash
helm test my-oneuptime --logs
```
:::

## 遥测与时钟

### 遥测被拒绝

OneUptime 会拒绝它跟不上的遥测数据，并让发送方稍后重试。当其队列 Valkey 使用的内存超过 `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` 时，它会拒绝所有项目的遥测数据；当某个项目的某类遥测数据有超过 `TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT` 个批次在等待时，它会拒绝该项目的这类遥测数据。无论哪种情况，监视器都会继续检查。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs --services=app
```

针对所有项目：通过 `config.env` 中的 `VALKEY_MAX_MEMORY` 为 Valkey 提供更多内存，然后找出队列积压这么多的原因：worker 落后，或者 ClickHouse 拒绝它们存储的数据。针对单个项目：在它的 **摄取预算** 页面上设置预算，或者调高 `config.env` 中的 `TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT`。然后运行 `npm start`。
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

针对所有项目：调高 `valkey.master.resources.limits.memory`（单独的队列 Valkey 则为 `valkey.queue.master.resources.limits.memory`），然后找出队列积压这么多的原因：worker 落后，或者 ClickHouse 拒绝它们存储的数据。针对单个项目：在它的 **摄取预算** 页面上设置预算，或者调高 `telemetry.projectQueueLimit`。然后运行 `helm upgrade`。
:::

### 时钟不一致

OneUptime 的 app 的时钟与某个数据存储的时钟不一致。OneUptime 会比较两者写入的时间，因此监视器和探测器可能看起来延迟或离线，图表也可能缺少数据。在时钟不准的地方开启时间同步（使用 chrony 或 systemd-timesyncd）。

:::tabs
@tab Docker Compose
容器使用主机的时钟。在服务器上检查它；如果数据存储在其他地方运行，也在其主机上检查：

```bash
timedatectl status
```

如果显示 `System clock synchronized: no`，请开启时间同步，例如运行 `sudo timedatectl set-ntp true`。
@tab Kubernetes
Pod 使用其节点的时钟。把 app 和每个数据存储的时钟与你的时钟进行比较：

```bash
date -u
kubectl exec deploy/my-oneuptime-app -- date -u
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- date -u
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- date -u
kubectl exec my-oneuptime-valkey-0 -c valkey -- date -u
```

在每个时钟不准的节点上开启时间同步；如果数据存储在集群之外运行，也在其主机上开启。
:::

## 探测器

### 探测器批处理配置

某个探测器运行了许多监控 worker，每个 worker 一次只获取少量监视器，因此它向 PostgreSQL 请求工作的频率远高于所需。使用更少的 worker、每个获取更多监视器，就能用更少的查询检查同样多的监视器。

:::tabs
@tab Docker Compose
`config.env` 设置 OneUptime 运行的两个探测器：调高 `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`（例如调到 `50`）并调低 `GLOBAL_PROBE_1_MONITORING_WORKERS`，对 `GLOBAL_PROBE_2_` 也同样操作。然后运行 `npm start`。你自己运行的探测器使用 `PROBE_MONITOR_FETCH_LIMIT` 和 `PROBE_MONITORING_WORKERS`。
@tab Kubernetes
在你的 Helm 值中调高 `probes.<name>.monitorFetchLimit`（例如调到 `50`）并调低 `probes.<name>.monitoringWorkers`，然后运行 `helm upgrade`。你自己运行的探测器使用 `PROBE_MONITOR_FETCH_LIMIT` 和 `PROBE_MONITORING_WORKERS`。
:::

### 探测器 ICMP Ping

探测器无法发送原生 ICMP Ping，因此 Ping 监视器会回退到其他方式或失败。探测器需要 `NET_RAW` 能力，或者包含其用户的 `net.ipv4.ping_group_range`。

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
```

OneUptime 的探测器 `probe-1` 和 `probe-2` 已被授予 `NET_RAW`。你自己运行的探测器：在它的 `docker run` 中添加 `--cap-add NET_RAW`，或在它的 Compose 服务中添加 `cap_add: [NET_RAW]`。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

chart 会为它的探测器授予 `NET_RAW`。去掉该能力的 Pod Security 准入级别或策略会让 Ping 无法工作：请为探测器的 Pod 允许它，或者在这些 Pod 的安全上下文中把 sysctl `net.ipv4.ping_group_range` 设为 `0 2147483647`。
:::

### 探测器合成浏览器

探测器无法可靠地运行合成浏览器检查：缺少 Chromium，或者 `/dev/shm` 对它来说太小。

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
sh Scripts/Install/WithConfig.sh docker compose exec probe-1 df -h /dev/shm
```

OneUptime 的探测器镜像自带 Chromium。为探测器提供至少 512 MiB 的共享内存：`config.env` 中的 `GLOBAL_PROBE_1_SHM_SIZE`（或 `GLOBAL_PROBE_2_SHM_SIZE`），为空时为 `512m`。然后运行 `npm start`。
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-probe-one -- df -h /dev/shm
```

chart 会挂载一个由内存支持的 `/dev/shm`，大小为 `probes.<name>.syntheticMonitorSharedMemorySizeLimit`，为空时为 `512Mi`：如果检查用尽了共享内存，请调高它，然后运行 `helm upgrade`。请使用 OneUptime 提供的探测器镜像，它自带 Chromium。
:::

### 探测器副本健康状况

某个探测器的副本出了问题，因此它们的监视器被延迟检查，或者根本没有被检查。每种问题都是一个单独的发现：它按主机名列出这些副本，并指出针对这种问题的那一项设置。在 OneUptime 健康状况的 **全局探测器** 页面上的 **探测器副本** 下，列出了每个已连接探测器的每个副本，以及它的主机名、版本、最后一次报告的时间和它出了什么问题。

- **丢弃的结果**：探测器无法把检查结果交给 OneUptime。OneUptime 当时正在重启或无法访问，或者在其队列已满时回复忙碌，探测器的日志会说明是哪一种。探测器的任何设置都无法找回这些结果：请修复该问题，然后重启探测器，因为计数从它启动时开始。
- **合成检查在等待**：它的合成检查多于它能同时运行的数量。让它运行更多，并为它们提供内存：每个最多 1.5 GiB。
- **设备轮询在等待**：它同时轮询的网络设备已达到允许的上限。让它轮询更多，并为它提供相应的 CPU。
- **CPU 不足**：它会停顿，因此它的检查可能超时，它们的监视器看起来像是宕机了。为它提供更多 CPU。

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
docker stats --no-stream
```

在 `config.env` 中为 `probe-1` 设置以下各项（`probe-2` 则使用以 `GLOBAL_PROBE_2_` 开头的同名设置），然后运行 `npm start`：

- 合成检查在等待：调高 `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`。设置它之后，`npm start` 不会为探测器设置内存限制，因此服务器需要有足够的内存。
- 设备轮询在等待：调高 `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`。
- CPU 不足：探测器没有 CPU 设置。请为服务器提供更多 CPU，或者调低 `GLOBAL_PROBE_1_MONITORING_WORKERS`。
@tab Kubernetes
```bash
kubectl top pods -l app=my-oneuptime-probe-one
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

在你的 Helm 值中设置以下各项，然后运行 `helm upgrade`：

- 合成检查在等待：调高 `probes.<name>.syntheticMonitorMaxConcurrency`，并相应调高 `probes.<name>.resources.limits.memory`，每个大约 1.5 GiB。探测器同时运行的数量以其内存限制能容纳的为准，最多 4 个：当限制使它只能运行更少时，请调高限制。
- 设备轮询在等待：调高 `probes.<name>.networkDevicePollConcurrency`。
- CPU 不足：调高 `probes.<name>.resources.requests.cpu`；如果它有 CPU 限制，也一并调高。
:::

你自己运行的探测器使用 `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`、`PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` 和 `PROBE_MONITORING_WORKERS`。

### 探测器时钟

某个全局探测器在报到时，它的时钟与 OneUptime 的时钟相差超过 30 秒，具体相差多少由该发现指出。它为使用一次性代码登录的监视器生成的代码可能会失效，它在检查上标记的时间也会偏差同样多。相差超过五分钟时，它就成为需要修复的发现。在探测器运行的地方开启时间同步（使用 chrony 或 systemd-timesyncd）。

:::tabs
@tab Docker Compose
OneUptime 的探测器 `probe-1` 和 `probe-2` 使用服务器的时钟。检查它：

```bash
timedatectl status
```

如果显示 `System clock synchronized: no`，请开启时间同步，例如运行 `sudo timedatectl set-ntp true`。
@tab Kubernetes
探测器的 Pod 使用其节点的时钟。把探测器的时钟与 app 的时钟进行比较：

```bash
kubectl exec deploy/my-oneuptime-probe-one -- date -u
kubectl exec deploy/my-oneuptime-app -- date -u
```

在时钟不准的节点上开启时间同步。
:::

### 探测器互联网访问

某个全局探测器曾经能访问互联网，后来失去了访问。它在启动时以及每十分钟会通过自己的代理设置，以 HTTPS 访问一些知名站点，而自该发现指出的时间起，它一个站点都没有访问到。在它再次访问到这些站点之前，它会保留对公网地址的失败检查结果，这样这些监视器会保持原有状态，而不会各自打开一个事件；它对私有地址的检查仍会照常报告。**测试监视器** 的运行从不会被保留。请恢复探测器通往互联网的出口：它的防火墙规则、它的代理（`HTTP_PROXY`、`HTTPS_PROXY`）、它的 DNS 解析器和它的 NAT 网关。自启动以来从未访问到这些站点的探测器会被视为位于隔离网络中，并像以往一样报告失败的检查。你自己运行的探测器在设置 `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false` 后会报告所有检查。

探测器的日志会说明它何时失去访问、原因是什么，以及它何时再次访问到互联网：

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

### 探测器一致性

在最近 10 分钟内，某个全局探测器对其他探测器认为正常运行的监视器的检查大多失败了，因此更可能出问题的是从这个探测器到这些监视器的通路，而不是监视器本身。只统计由两个或更多探测器检查的监视器。请比较这个探测器与其他探测器能访问到的内容：它的防火墙规则、代理、DNS 解析器，以及到这些监视器地址的路由。它的日志会说明每项检查失败的原因：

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

### 某个全局探测器停止报告

自该发现指出的时间起，某个全局探测器一直没有报告，而另一个全局探测器仍在报告。它的监视器只由它们的其他探测器检查，没有其他探测器检查的监视器则完全不会被检查：该发现会说明这两类各有多少。常见原因：它的容器或 Pod 已停止或反复重启，它无法访问 OneUptime 的地址，或者服务器已不再认识它的密钥。如果你不再运行它，请在 **设置 > 全局探测器** 下用 **移动监视器** 把它的监视器移到另一个全局探测器，然后在那里删除它。

:::tabs
@tab Docker Compose
查看它是否在运行，并查看它停止的原因：

```bash
npm run ps
npm run logs --services=probe-1
```

然后运行 `npm start` 重新启动它。对于第二个探测器，请使用 `probe-2`。
@tab Kubernetes
查看它是否在运行，并查看它停止的原因：

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

然后用 `kubectl rollout restart deploy/my-oneuptime-probe-one` 重新启动它。Helm 值的 `probes` 中的每个探测器都以 `my-oneuptime-probe-<key>` 运行。
:::

## 地址与证书

**Network & domains**, under **OneUptime Health** in the Admin Dashboard, shows on one page what this section checks, with the fix of each thing that fails: your address opened the way visitors open it (its name, the host name and HTTPS it reaches OneUptime with, WebSockets, requests of 50 MB, OTLP over gRPC, HSTS and the certificate people get), how OneUptime tells visitors' addresses apart, every project's custom domains and why their certificates fail to renew, and each service outside the server that its settings use, reached directly or through your outbound proxy. It asks only the hosts your settings name. Opening the page shows what the checks last found, and runs them when none ran in the last day; **Run again** runs them now. **Copy for support** copies all of it, and the Support Bundle carries the same in `networkAndDomains`.

### 共享访问者地址

有好几个人从同一个私有网络地址登录。OneUptime 按地址统计访问者，因此会把他们算作一个人：一个人的登录失败可能会把其他人锁在外面。通常是 OneUptime 前面的某个组件让每个访问者都以它自己的地址到达 OneUptime。如果这些人共用一台计算机或同一个 VPN，则无需做任何更改。

你自己的代理可以把每个访问者的地址传递下去，但只有当该代理是唯一的入口时，OneUptime 才能信任它：任何绕过代理访问 OneUptime 的人都可以自行决定 OneUptime 看到的地址。所以，先让代理成为唯一的入口，再把它计算在内。

:::tabs
@tab Docker Compose
如果没有你自己的代理，那就是 Docker 造成的：它让每个通过 IPv6 访问的人都以同一个地址到达 OneUptime。请按照[访问者地址](/docs/installation/docker-compose#访问者地址)所示，为 OneUptime 的网络开启 IPv6。

如果位于这台服务器上你自己的代理之后，请只在回环地址上发布 OneUptime 的端口，让访问者只能通过该代理访问它。然后把该代理计算在内：

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
TRUSTED_PROXY_HOPS=2
```

`TRUSTED_PROXY_HOPS=2` 把你的代理和 OneUptime 的 ingress 都计算在内：每多一层会追加 `X-Forwarded-For` 的代理（例如 CDN），就再加一。然后运行 `npm start`。如果代理位于另一台机器上，请用防火墙只让该代理访问端口 80 和 443。[使用你自己的反向代理](/docs/installation/docker-compose#使用你自己的反向代理)介绍了每个步骤。自行终止每个连接的负载均衡器（例如 DigitalOcean 或 Hetzner 的负载均衡器）不会添加 `X-Forwarded-For`：请让它发送 PROXY 协议，并设置 `INGRESS_PROXY_PROTOCOL=true`，把它的地址写入 `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`，如[位于发送 PROXY 协议的负载均衡器之后](/docs/installation/docker-compose#位于发送-proxy-协议的负载均衡器之后)所示。
@tab Kubernetes
当 chart 的网关 Service 是 `LoadBalancer` 或 `NodePort` 时，请在到达网关的途中保留每个访问者的地址。在你的 Helm 值中设置以下内容，然后运行 `helm upgrade`：

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

如果位于你自己的 ingress 控制器之后（`ingress.enabled`），请改为在该控制器自己的 Service 上设置 `externalTrafficPolicy: Local`。chart 会把网关的 Service 设为内部服务，使该控制器成为唯一的入口，并根据控制器的类别设置 `trustedProxyHops`。

自行终止连接的负载均衡器（例如 AWS Classic Load Balancer）无论采用哪种策略，显示的都是它自己的地址：请让它发送 PROXY 协议，并设置 `nginx.proxyProtocol.enabled: true`，把它的地址写入 `nginx.proxyProtocol.trustedAddresses`，如 chart 指南中的 [Behind a load balancer that sends the PROXY protocol](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) 所示；或者在前面放置一个能读取 PROXY 协议的 ingress 控制器，让用户通过 chart 的 Ingress 进入。不要为了弥补共享地址而调高 `trustedProxyHops`：超出访问者实际经过的代理之后，它读取的是访问者自己写入的条目。
:::

### 实时更新

Pages update on their own through a connection to `/realtime/socket`. A proxy in front of OneUptime that does not pass the `Upgrade` and `Connection` headers on stops WebSockets; one that closes connections that stay open cuts them; one that spreads a page's long-polling requests across App servers breaks the fallback. When none of a whole day's connections had a WebSocket, OneUptime says a proxy in front of it blocks WebSockets, with the fix for the proxy [the address check](#the-proxy-in-front-of-oneuptime) last named; one WebSocket connection clears it.

:::tabs
@tab Docker Compose
你的代理必须为 `/realtime/socket` 转发 `Upgrade` 和 `Connection` 标头，并让连接保持打开一分钟以上。[配置代理](/docs/installation/docker-compose#配置代理)提供了 Caddy、NGINX 和 Traefik 的设置。
@tab Kubernetes
OneUptime 的网关会转发 WebSocket。如果位于你自己的 ingress 控制器之后，请把它的读取和发送超时调到一分钟以上，并让它转发 WebSocket：请参阅[实时更新无法到达浏览器](/docs/installation/kubernetes#实时更新无法到达浏览器)。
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

Change the line a finding names in your proxy, reload the proxy, then run `npm run doctor` again. [Configure the proxy](/docs/installation/docker-compose#configure-the-proxy) has configurations for Caddy and Nginx that let everything through. Without a proxy of your own, OneUptime's ingress answers, and lets everything through.
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` runs the check from an app pod, through whatever fronts the release: [Check your installation](/docs/installation/kubernetes#check-your-installation) says how to get it. The chart's gateway lets everything through, and so does an ingress controller of the `nginx` class (`ingress.enabled`), with the annotations the chart sets on its Ingress. For another class, add what its controller needs to `ingress.annotations` in your Helm values, then run `helm upgrade` and `diagnose.sh` again. A load balancer or CDN in front of the cluster is set up in its own console.
:::

### TLS 证书

OneUptime 某个域名的证书已过期，因此浏览器会拒绝它。OneUptime 会自行续订它从 Let's Encrypt 获得的证书；续订失败时，常见原因是 DNS 记录不再指向该服务器，或者 Let's Encrypt 无法访问端口 80 和 443。

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -dates
```

把该域名的 DNS 记录指向服务器，向互联网开放端口 80 和 443，然后运行 `npm start`。
@tab Kubernetes
```bash
kubectl describe certificate -A
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

把该域名的 DNS 记录指向集群的负载均衡器，并让 Let's Encrypt 能访问端口 80 和 443。使用 cert-manager 时，`kubectl describe certificate` 会说明证书没有续订的原因。
:::

### TLS 证书校验

`NODE_TLS_REJECT_UNAUTHORIZED=0` 会关闭 OneUptime 建立的每个 HTTPS 连接的证书检查，因此网络上的任何人都能读取并篡改它发送的内容。请改为用一项设置信任你的网络所使用的证书颁发机构：[信任你自己的证书颁发机构](/docs/self-hosted/private-network-access#信任你自己的证书颁发机构)介绍了每个步骤。

:::tabs
@tab Docker Compose
从设置了 `NODE_TLS_REJECT_UNAUTHORIZED` 的 `docker-compose.override.yml` 中删除它：`config.env` 不会把它以及 `NODE_EXTRA_CA_CERTS` 传给任何容器。把你的证书颁发机构的证书放在服务器上的一个 PEM 文件中，并在 `config.env` 中用 `TRUSTED_CA_CERTIFICATES_FILE` 指定它。然后运行 `npm start`。
@tab Kubernetes
把 `ssl.skipVerification` 设为 `false`，并从所有 `extraEnv` 中删除 `NODE_TLS_REJECT_UNAUTHORIZED`。在 `ssl.trustedCaBundle` 中提供你的证书颁发机构的证书，它会被挂载到每个运行 OneUptime 代码的 Pod 中。然后运行 `helm upgrade`。
:::

### 您自己的证书颁发机构

除了公共证书颁发机构之外，OneUptime 还会信任交给它的你自己的证书颁发机构：用于 SMTP 中继、SSO 提供商、Webhook、受监控的站点或检查 TLS 的代理。该发现会指出：包含它们的文件无法读取或不包含任何证书，因此 OneUptime 会拒绝由它们签名的服务器；或者其中某个证书颁发机构即将过期或已经过期。

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

第二条命令列出 `TRUSTED_CA_CERTIFICATES_FILE` 所指定文件中的证书：先是每个证书的到期时间，然后是它的主题。把你的证书颁发机构的证书以 PEM 格式放入该文件（包括续订后的证书），并让所有人都能读取它（`chmod 644`）。然后重启 OneUptime：先运行 `npm stop`，再运行 `npm start`。`npm run doctor` 也会检查该文件。
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

最后一条命令列出该捆绑包中的证书：先是每个证书的到期时间，然后是它的主题；使用 `ssl.trustedCaBundle.pem` 时，请自己把它们放入 `ca.pem`；如果使用的键不是 `ca.crt`，请用它的名称替换 `ca\.crt`。把你的证书颁发机构的证书以 PEM 格式放入该捆绑包（包括续订后的证书）。然后运行 `helm upgrade`；当捆绑包是你自己的 ConfigMap 或 Secret 时，还要重启 OneUptime 的 Pod：它们在启动时读取它。
:::

[信任你自己的证书颁发机构](/docs/self-hosted/private-network-access#信任你自己的证书颁发机构)介绍了每个步骤。

### 自定义域名证书

OneUptime 会为项目添加的每个自定义域名向 Let's Encrypt 申请证书，并自行续订。当某个域名的申请一再失败时，该发现会指出它，并按原因出在哪一方分类：

- 只有该域名所属项目才能修复的原因，例如它的 DNS 或 CAA 记录：这台服务器上无需做任何更改。该域名在其项目的 **自定义域名** 页面上的 **状态** 会说明原因，OneUptime 会继续尝试。
- 原因在这台服务器一方，例如 Let's Encrypt 无法访问端口 80，或者从这里无法访问 Let's Encrypt：每次申请都会在日志中记录 Let's Encrypt 给出的原因以及该域名。修复它，OneUptime 就会自行续订这些证书。

项目上传的证书只能由该项目自己续订：它需要在其 **自定义域名** 页面上上传续订后的证书。

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep "Cannot order cert for domain"
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -issuer -dates
```

当 `worker` 容器在运行时，也请查看 `npm run logs --services=worker`。向互联网开放这台服务器的端口 80，并让它能访问 Let's Encrypt。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "Cannot order cert for domain"
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -issuer -dates
```

启用 `worker.enabled` 时，也请查看 `kubectl logs deploy/my-oneuptime-worker`。让 Let's Encrypt 能通过你的负载均衡器或 ingress 访问端口 80，并让 Pod 能访问 Let's Encrypt。
:::

## 设置、许可证与消息

### 环境配置

OneUptime 在启动时读取的某个设置的值无法使用，因此它改用了默认值。该发现会列出每个这样的设置。

:::tabs
@tab Docker Compose
```bash
grep -n -E '^(<SETTING>)=' config.env
npm run doctor
```

在 `config.env` 中修正该值：需要数字的地方填数字，开关填 `true` 或 `false`。然后运行 `npm start`。
@tab Kubernetes
```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 '<SETTING>'
```

在你的 Helm 值中修正该值，然后运行 `helm upgrade`。
:::

### 启动迁移

每次 OneUptime 启动时，以及在 Kubernetes 上的每个迁移 Job 中，它的启动迁移都会应用环境中设置的内容，例如 `GLOBAL_LLM_PROVIDER_*` 的 LLM 提供商。失败的启动迁移会被跳过，以便 OneUptime 仍能启动，而它要应用的内容没有生效。它的错误（显示在 OneUptime 健康状况的 **迁移** 页面上和日志中）会指出需要修复的内容，通常是某个设置。一旦该迁移运行成功，这个发现就会消失。

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -A 5 "Startup Migration Failed"
```

在 `config.env` 中修正该设置，然后运行 `npm start`：OneUptime 会在启动时运行它的启动迁移。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

在你的 Helm 值中修正该值并运行 `helm upgrade`；如果没有值需要更改，则重启 app Pod：每个 Pod 都会在启动时运行启动迁移。
:::

### 主管理员的双因素身份验证

主管理员可以更改这台服务器的所有设置，并管理所有项目和用户，因此一个被盗的密码就足以接管这台服务器。该发现会列出仅凭密码即可登录的每个主管理员。他们每个人都要在仪表板中自己的个人资料里开启双因素身份验证，如[开启双因素身份验证](/docs/introduction/your-account#开启双因素身份验证)所示。账户由单点登录创建的主管理员不在此列：他们的身份提供商会要求第二重验证。

:::tabs
@tab Docker Compose
`npm run doctor` 会列出仍然仅凭密码即可登录的主管理员。在他们开启双因素身份验证后，再运行一次：

```bash
npm run doctor
```
@tab Kubernetes
`helm test` 会列出仍然仅凭密码即可登录的主管理员。在他们开启双因素身份验证后，再运行一次：

```bash
helm test my-oneuptime --logs
```
:::

### 企业版许可证

企业版许可证已过期或无效，因此企业版的功能受到限制。在 Admin Dashboard 中打开 **设置 > 许可证** 查看它，并在那里续订或替换它。社区版的功能会继续正常工作。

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

### 消息通道

通过服务器的某个消息通道（例如 WhatsApp 或 Telegram）发送的通知正在失败，错误由该发现指出。在 Admin Dashboard 中 **设置** 下该通道的页面上检查它的凭据，并从那里发送一条测试消息。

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

### 自定义渠道

自该发现指出的时间起，通过服务器的某个自定义渠道发送的呼叫一直没有送达。Admin Dashboard 中 **设置 > 自定义渠道** 上该渠道的 **状态** 会说明原因：它的服务返回的状态码，或者该服务没有及时响应、拒绝了连接、主机名找不到，或者其 TLS 证书被 OneUptime 拒绝。修复该服务，然后在那里选择 **发送测试**：下一次送达的呼叫或测试会清除该发现。请参阅[渠道停止投递时](/docs/self-hosted/custom-notification-channels#渠道停止投递时)。

要查看 OneUptime 能否访问该服务，请从 OneUptime 自己的服务器发起请求。返回任何 HTTP 状态码（即使是错误状态码）都表示能够访问；否则，错误会说明无法访问的原因：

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

Slack 和 Microsoft Teams 应用的设置属于服务器，因此其中一个停止工作时，它会在所有项目中同时停止工作。每个发现都会说明出了什么问题及其修复方法，并链接到对应应用的指南：[Slack](/docs/self-hosted/slack-integration#oneuptime-健康状况显示-slack-应用无法工作时) 或 [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#oneuptime-健康状况显示-microsoft-teams-应用无法工作时)。从 api.slack.com 上你的 Slack 应用页面，或者从 Azure 门户中的应用注册重新复制这些值，然后设置它们：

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

然后运行 `npm start`。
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

然后运行 `helm upgrade`。
:::

### 故障通知无法送达任何人

当这台服务器的电子邮件停止工作时，OneUptime 无法通过电子邮件通知主管理员。它会通过推送通知他们（发送到他们登录过 OneUptime 应用的每台设备），或者通过短信通知（发送到 Admin Dashboard 中 **设置 > 通知 > 电子邮件** 上 **故障通知** 卡片中填写的号码）。该发现表示这两种方式都无法送达任何人：没有哪个主管理员拥有推送能够送达的设备，也没有填写接收短信的号码。请以主管理员身份登录 OneUptime 应用，或者在该卡片上填写一个接收短信的号码，短信会通过服务器自己的短信设置发送。然后在那里选择 **发送测试**：它会说明每种方式的结果。请参阅[在邮件或探测器停止时收到通知](/docs/emails/email-providers#在邮件或探测器停止时收到通知)。

:::tabs
@tab Docker Compose
在推送或短信能够送达某个主管理员之前，`npm run doctor` 会一直提示这一点：

```bash
npm run doctor
```
@tab Kubernetes
在推送或短信能够送达某个主管理员之前，`helm test` 会一直提示这一点：

```bash
helm test my-oneuptime --logs
```
:::

### 值班呼叫失败

在最近一小时内，所有项目合计有值班呼叫未能送达：该发现会说明数量，以及提供商返回的代码。Admin Dashboard 中 **OneUptime 健康状况** 下的 **投递** 列出了每个代码及其含义、它影响了多少个项目，以及这些呼叫是通过服务器的设置还是项目自己的设置发送的。修复该代码指出的设置或提供商账户：服务器的设置在 Admin Dashboard 中 **设置** 下的对应页面上，项目自己的 Twilio 账户、SMTP 服务器或工作区连接则在该项目中。每条消息以及提供商的回复都在其项目的[通知日志](/docs/notifications/notification-logs)中。

失败停止一小时后，该发现会被清除：

:::tabs
@tab Docker Compose
在那之前，`npm run doctor` 会一直列出它：

```bash
npm run doctor
```
@tab Kubernetes
在那之前，`helm test` 会一直列出它：

```bash
helm test my-oneuptime --logs
```
:::

### 无法启动的值班策略

在最近一小时内，有值班策略运行无法启动，因此没有呼叫任何人：该发现会说明数量。例如，当数据库超时，或者其策略在片刻之前被删除时，运行就不会启动。日志会在包含 `could not be started` 的行中列出每次运行的策略、它针对的事件、警报或片段，以及原因。该记录的值班标签页显示了确实已启动的运行：请手动呼叫它还需要的其他人。在最后一次未能启动的运行一小时后，该发现会被清除。

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep "could not be started"
```

当 `worker` 容器在运行时，也请查看 `npm run logs --services=worker`。
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

启用 `worker.enabled` 时，也请查看 `kubectl logs deploy/my-oneuptime-worker`。
:::

### 电子邮件退信和垃圾邮件投诉

服务器自己的邮件服务报告，服务器在最近 24 小时内发送的电子邮件中，有太多被永久退回或被标记为垃圾邮件：请参阅[读取退信和垃圾邮件投诉](/docs/emails/email-providers#读取退信和垃圾邮件投诉)。退信率达到 5% 或投诉率超过 0.1% 的账户会被邮件服务审查，Amazon SES 可能会在 10% 或 0.5% 时暂停该账户：届时服务器发送的每封电子邮件都会失败。这两个比率都显示在 Admin Dashboard 中 **设置 > 通知 > 电子邮件** 上的 **退信和垃圾邮件投诉** 卡片上。

- 退信：同一页面上的 **邮件服务器拒收的地址** 列出了每个被退信的地址，每个项目的 **邮件日志** 会标记被退回的电子邮件。请将这些地址从状态页订阅者和通知方式中移除。
- 垃圾邮件投诉：只向主动要求接收状态页电子邮件的订阅者发送这些邮件，并让退订始终只需点击一下。

这些比率只统计服务器接收的事件。被它拒绝的 POST 请求，以及它无法保存的事件，都记录在 app 的日志中：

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

## 从主机和集群看到

OneUptime 从内部检查自身，因此看不到它自己反复重启的容器、正在被写满的服务器磁盘，或者始终无法启动的 Pod。计划运行的 doctor 会从外部检查这些内容，并把发现的问题报告给 OneUptime 健康状况：在 Docker Compose 上显示在 **从主机看到** 下，在 Kubernetes 上显示在 **从集群看到** 下，并各自附上最近一次报告的时间。需要修复的发现会通知主管理员一次，与 OneUptime 自己的发现一样。报告包含每个发现的说明和修复方法，绝不包含日志行或设置。

- 在 Docker Compose 上，`npm start` 会安排每 15 分钟运行一次 `npm run doctor -- --report`，使用 systemd 定时器；无法使用 systemd 时，则使用一行 cron。`config.env` 中的 `DOCTOR_SCHEDULE` 设置运行频率：`5m`、`10m`、`15m`、`30m` 或 `1h`，或者 `off`。
- 在 Kubernetes 上，Helm chart 的 doctor CronJob 每 15 分钟在 OneUptime 的命名空间中运行一次 `diagnose.sh`。它的角色只读取那里的 OneUptime 的 Pod、事件、Job、Deployment、卷声明和自动扩缩器，既不能读取 Secret 或日志，也不能打开 shell。你的 Helm 值中的 `doctor.schedule.everyMinutes` 设置运行频率，`doctor.schedule.enabled: false` 会关闭它。

### 从主机或集群看到

每个发现都会给出 doctor 发现的问题及其修复方法。运行 doctor 可以查看每个发现的完整内容：

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

修复它指出的问题。下一次报告会略去已修复的内容，该发现随之消失。
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

修复它指出的问题。CronJob 的下一次报告会略去已修复的内容，该发现随之消失。
:::

### 没有收到计划运行的 doctor 的报告

如果在两倍于计划间隔的时间内都没有收到报告，OneUptime 健康状况会指出这一点：在收到报告之前，只有主机或集群能看到的内容都不会被检查。

:::tabs
@tab Docker Compose
查看计划是否在运行，以及某次运行为什么没有报告：

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

没有 systemd 时，`crontab -l` 会显示它的那一行；以 root 身份运行时则是 `/etc/cron.d/oneuptime-doctor`。`npm start` 会恢复该计划。要停止它，请在 `config.env` 中设置 `DOCTOR_SCHEDULE=off` 并运行 `npm start`。
@tab Kubernetes
查看 CronJob 最近的运行，并读取其中一次运行的日志：

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

要停止它，请在你的 Helm 值中把 `doctor.schedule.enabled` 设为 `false`，然后运行 `helm upgrade`。在最后一次报告 7 天之后，OneUptime 健康状况会停止等待它的报告。
:::

## 无法运行的检查

当 OneUptime 无法读取它要检查的内容时，它会如实说明，而不是将其视为健康：例如其数据存储的时钟、它是否在拒绝遥测数据，或者 `ENCRYPTION_SECRET` 是否为数据库加密时所用的密钥。原因记录在 app 的日志中包含 `AdminHealth` 的行里。最常见的原因是某个数据存储没有响应：请先修复那个发现。然后选择 **重新检查**。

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

## 有专门指南的发现

以下发现链接到介绍它们的指南，涵盖 Docker Compose 和 Kubernetes：

| 发现 | 指南 |
| --- | --- |
| 失败或仍在运行的数据库迁移，以及中途停止的升级 | [再次运行迁移](/docs/installation/upgrading#再次运行迁移) |
| 后台任务、队列工作进程、计划任务以及 OneUptime 自己的检查 | [没有服务器处理队列时](/docs/self-hosted/architecture#没有服务器处理队列时) |
| 持续失败的后台任务 | [后台任务持续失败时](/docs/self-hosted/architecture#后台任务持续失败时) |
| 不运行、持续失败或被跳过的计划任务 | [计划任务停止或持续失败时](/docs/self-hosted/architecture#计划任务停止或持续失败时) |
| 进程重启、内存、事件循环以及缺失的进程 | [进程反复重启时](/docs/self-hosted/architecture#进程反复重启时) |
| 混合版本、各 Pod 之间不同的设置，以及全局探测器的版本 | [OneUptime 的各部分运行不同的版本或设置时](/docs/self-hosted/architecture#oneuptime-的各部分运行不同的版本或设置时) |
| 全局 Runner | [全局 Runner 停止发送心跳时](/docs/runbooks/agents#全局-runner-停止发送心跳时) |
| ClickHouse 拒绝的插入、只读表、Keeper 和分布式插入 | [当 ClickHouse 拒绝遥测数据时](/docs/self-hosted/clickhouse-disk#当-clickhouse-拒绝遥测数据时) |
| 超出保留期的遥测数据 | [超出保留期的遥测数据](/docs/self-hosted/clickhouse-disk#超出保留期的遥测数据) |
| 预测即将写满的 ClickHouse 磁盘 | [何时写满](/docs/self-hosted/clickhouse-disk#何时写满) |
| 心跳 | [从外部监控 OneUptime](/docs/installation/docker-compose#从外部监控-oneuptime)，以及 [Kubernetes](/docs/installation/kubernetes#从外部监控-oneuptime) 上的对应章节 |
| 未接收数据，以及丢失的遥测数据 | [OneUptime 未接收数据时](/docs/monitor/when-oneuptime-is-not-receiving) |
| 全局探测器滞后，以及探测器调度 | [探测器滞后](/docs/probe/custom-probe#探测器滞后) |
| 地址，以及用户在该地址拿到的证书 | [开启 HTTPS](/docs/installation/self-hosting-guide#开启-https) |
| DNS 和网络 | [其他出站连接](/docs/self-hosted/private-network-access#其他出站连接) |
| 加密密钥 | [当 ENCRYPTION_SECRET 与数据库不匹配时](/docs/self-hosted/secrets#当-encryption_secret-与数据库不匹配时)；对于 OneUptime 自带的那个密钥，请参阅[轮换 ENCRYPTION_SECRET](/docs/self-hosted/secrets#轮换-encryption_secret) |
| 全局探测器注册 | [REGISTER_PROBE_KEY](/docs/self-hosted/secrets#register_probe_key) |
| 集群密钥 | [ONEUPTIME_SECRET](/docs/self-hosted/secrets#oneuptime_secret) |
| 数据存储密码 | [数据存储密码](/docs/self-hosted/secrets#数据存储密码) |
| 传入电子邮件 | [配置 OneUptime](/docs/self-hosted/sendgrid-inbound-email#配置-oneuptime) |
| 被拒绝的 Twilio 回调 | [配置网络访问](/docs/self-hosted/twilio-integration#3-配置网络访问) |
| 无法到达这台服务器的 Twilio 回调 | [从私有部署发布回调](/docs/self-hosted/twilio-integration#从私有部署发布回调) |
| Kubernetes 上的 Helm chart | [chart 发出的警告](/docs/installation/kubernetes#chart-发出的警告) |
| 遥测写入 | [默认值已更改的设置](/docs/installation/upgrading#默认值已更改的设置) |
| 版本、正在进行的升级，以及已被更新版本迁移过的数据库 | [升级](/docs/installation/upgrading) |
| 数据存储的版本：低于 OneUptime 能运行的版本、已到生命周期终点，或高于 OneUptime 测试过的版本 | [数据存储的版本](/docs/installation/upgrading#数据存储的版本) |
