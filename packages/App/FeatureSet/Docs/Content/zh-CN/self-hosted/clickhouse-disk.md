# ClickHouse 磁盘

ClickHouse 保存服务器的全部遥测数据：日志、指标、追踪、异常和性能剖析。当它的某个磁盘写满时，ClickHouse 就会停止保存遥测数据。OneUptime 每五分钟检查一次每个 ClickHouse 磁盘，并在磁盘写满之前通知主管理员。

:::cards
- [你会收到什么通知](#你会收到什么通知): 一封电子邮件，然后是一条故障通知。
- [何时写满](#何时写满): 预测，以及每个磁盘最近 30 天的情况。
- [更改或关闭通知](#更改或关闭通知): ClickHouse 页面上的一个开关。
- [给 ClickHouse 更多空间](#给-clickhouse-更多空间): 更大的磁盘，或更少的遥测数据。
- [自动清理](#自动清理): 删除最旧的遥测数据以腾出空间。
- [从你的配置中设置](#从你的配置中设置): 通过 Helm values 或 `config.env`，用于新服务器。
- [当 ClickHouse 拒绝遥测数据时](#当-clickhouse-拒绝遥测数据时): 只读表，以及 Keeper。
- [超出保留期的遥测数据](#超出保留期的遥测数据): ClickHouse 本应删除的数据，以及如何释放这些空间。
:::

## 你会收到什么通知

以最满的磁盘为准：在集群上，就是所有分片和副本中最满的那个磁盘。预测在 14 天内写满的磁盘同样算数，无论它现在有多满：请参阅[何时写满](#何时写满)。

| 磁盘使用率 | 会发生什么 |
| --- | --- |
| 80%，即通知阈值 | **OneUptime 健康状况 > 容量** 显示 **ClickHouse 磁盘** 接近其上限，并给出为它提供更多空间的设置。每位主管理员都会收到一封电子邮件。 |
| 预测在 14 天内写满 | 与达到阈值时相同。电子邮件会说明磁盘何时写满。 |
| 预测在 3 天内写满 | 每位主管理员都会收到第二封电子邮件，标记为严重。 |
| 90% | 每位主管理员都会收到第二封电子邮件，标记为严重，并通过 Admin Dashboard 中 **OneUptime 健康状况 > 故障通知** 下所选的渠道，收到一条以推送和短信发送的故障通知。 |
| 比阈值低 5 个百分点（75%） | 恢复健康。磁盘下次写满时，你会再次收到通知。 |
| 故障通知之后低于 85% | 一条故障通知会说明磁盘又有了空间。 |

每封电子邮件只发送一次。说明磁盘又有了空间的故障通知会在 5 分钟内发送，其他故障通知最多每小时发送一次。

所有服务器都开启了此功能，无论是新服务器还是升级的服务器。从关闭了它的版本升级而来的服务器会开启它：请参阅[升级](/docs/installation/upgrading#18-中的其他变更)。

## 何时写满

OneUptime 根据 ClickHouse 已经知道的信息来预测每个 ClickHouse 磁盘何时写满：最近七个完整天里一天的遥测数据在磁盘上占用多少空间，以及一天的数据在被保留期删除之前保留多久。因此，如果磁盘只是在增长到其保留期所保留的量，就不会被说成会写满：保留 15 天的遥测数据，在第一天的数据被删除后就不再让磁盘增长。这项预测只涵盖遥测数据。磁盘上增长的其他内容，例如使用 Docker Compose 时的 PostgreSQL、镜像和备份，会计入磁盘的使用率，因此也会反映在 80% 和 90% 的邮件中。

- **OneUptime 健康状况 > 容量** 和 **OneUptime 健康状况 > ClickHouse** 显示每个磁盘最近 30 天的情况，并说明它何时写满，例如“按照每天 40 GB 的速度，它将在大约 5 天后写满”，或者它的遥测数据增长到多少为止，例如“遥测数据达到保留期后不再增长。如果磁盘上没有其他内容增长，届时磁盘将占用 500 GB 中的大约 480 GB”。
- **OneUptime 健康状况 > 容量** 中的 **容量规划** 会说明磁盘能否再容纳其数据稳定量的一半，以及满足这一点的大小：在 Kubernetes 上附带设置它的 `helm upgrade`，在 Docker Compose 上则是服务器磁盘应扩大到的大小。
- 预测在 14 天内写满的磁盘就接近其上限，无论它现在有多满：每位主管理员都会收到电子邮件，其中说明它何时写满，OneUptime 健康状况会显示一条带有日期的 **ClickHouse 磁盘** 发现。如果在 3 天内写满，他们会收到第二封电子邮件，标记为严重，而该发现成为需要修复的问题。以推送和短信发送的故障通知仍在使用率达到 90% 时发出。
- 新服务器会显示历史数据还不足：预测需要磁盘上有三天的遥测数据。
- 如果无法读取 ClickHouse 的分区片段（例如在一个没有响应的节点上），预测会改为读取该磁盘自己的样本：最近两周里每天相对前一天变化量的中位数。
- 保存着 ClickHouse 本应删除的遥测数据的表，会被预测为保留全部数据，因为它的保留期没有生效：请参阅[超出保留期的遥测数据](#超出保留期的遥测数据)。

OneUptime 每小时为每个磁盘以及容量页面上的其他每项限制保存一个样本，保留 400 天。更早的样本由 Workers 删除。

要为一个快写满的磁盘提供更多空间，在 Kubernetes 上调高 `clickhouse.persistence.size`（使用 Altinity operator 时为 `clickhouseOperator.altinity.persistence.size`）并运行 `helm upgrade`。在 Docker Compose 上，扩大它所运行的服务器的磁盘。或者保留更少的遥测数据：请参阅[给 ClickHouse 更多空间](#给-clickhouse-更多空间)。

## 更改或关闭通知

:::steps
### 打开 ClickHouse 页面
在 Admin Dashboard 中打开 **OneUptime 健康状况**，然后打开 **ClickHouse**。

### 编辑容量策略
选择 **编辑容量策略**。关闭 **容量过高时通知**，或者更改 **通知阈值（%）**，然后保存。
:::

- 关闭后，不会发送任何关于 ClickHouse 磁盘的电子邮件或故障通知。**OneUptime 健康状况 > 容量** 仍会显示它有多满。
- 当阈值高于 90% 时，第二封电子邮件和故障通知会改为在达到阈值时发出。

## 给 ClickHouse 更多空间

| 安装方式 | 怎么做 |
| --- | --- |
| Kubernetes（Helm） | 调高 `clickhouse.persistence.size`，或在使用 Altinity operator 时调高 `clickhouseOperator.altinity.persistence.size`，然后运行 `helm upgrade`。当存储类允许时，chart 会就地扩大卷。 |
| Docker Compose | 扩大 Docker Compose 所运行的服务器的磁盘。ClickHouse 把数据保存在该磁盘上的 `clickhouse` 卷中。 |
| 任意 | 保留更少的遥测数据：在 **项目设置 > 遥测与 APM > 数据保留** 下调低其保留期。请参阅[数据保留](/docs/telemetry/data-retention)。 |

## 自动清理

除非你在 ClickHouse 页面上开启，否则自动清理是关闭的。

开启后，一旦某个磁盘达到清理触发值（默认为 90%），OneUptime 就会在整个集群中永久删除最旧的遥测分区，直到每个磁盘都回到清理目标值（默认为 80%）。除非你有备份，否则删除的遥测数据无法恢复。

每次清理都记录在 **OneUptime 健康状况 > 健康日志** 中，并说明使用率最高的磁盘上已用空间中有多少是遥测数据。如果大部分是其他内容，例如使用 Docker Compose 时 PostgreSQL、镜像和备份都在同一个磁盘上，清理可能永远达不到目标值：请[把 OneUptime 的数据放到单独的磁盘上](/docs/installation/docker-compose#把-oneuptime-的数据放到单独的磁盘上)，或用 `npm run cleanup` 删除旧版本的镜像。

## 从你的配置中设置

从 Helm 或 Docker Compose 安装的服务器可以在启动时就已经做好这些设置。在 Helm chart 的 `clickhouseCapacity` values 中设置它们，Docker Compose 则在 `config.env` 中设置：

```yaml
clickhouseCapacity:
  notifications:
    thresholdPercent: 75
  pruning:
    enabled: true
    thresholdPercent: 90
    targetPercent: 80
```

| Helm 值 | `config.env` | 取值 |
| --- | --- | --- |
| `notifications.enabled` | `CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED` | `true` 或 `false`。除非为 `false`，否则开启 |
| `notifications.thresholdPercent` | `CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT` | 1 到 100 之间的整数百分比。未设置时为 80 |
| `pruning.enabled` | `CLICKHOUSE_DATA_PRUNING_ENABLED` | `true` 或 `false`。除非为 `true`，否则关闭 |
| `pruning.thresholdPercent` | `CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT` | 1 到 100 之间的整数百分比。未设置时为 90 |
| `pruning.targetPercent` | `CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT` | 1 到 100 之间的整数百分比，低于触发值。未设置时为 80 |

- 它们只在服务器是新的时读取一次。此后由 ClickHouse 页面保存这些设置，并显示生效的设置。
- 之后在配置中更改的值不会被应用。请在该页面上更改。
- 每个值都按该页面的方式进行检查。会被拒绝的值（例如目标值高于触发值）会被略过，服务器的日志会说明原因。其他值仍会设置。
- 把某个值留空，即保留 OneUptime 的默认值。

## 当 ClickHouse 拒绝遥测数据时

OneUptime 保存遥测数据的每个 ClickHouse 表都是复制表，由 ClickHouse Keeper 进行协调，在单台服务器上也是如此。在单台服务器上，Keeper 在 ClickHouse 内部运行，并把它的日志保存在 ClickHouse 的磁盘上，因此磁盘写满可能会让 Keeper 停止。丢失了 Keeper 会话的表会变为只读，ClickHouse 在仍然响应的同时拒绝对它的每次插入。OneUptime 健康状况的概览和 `npm run doctor` 会指出这一点：

| 发现 | 含义 |
| --- | --- |
| **ClickHouse 拒绝的插入** | 在过去 10 分钟内 ClickHouse 拒绝了遥测数据，并说明原因：`NOT_ENOUGH_SPACE`（磁盘已满）、`TABLE_IS_READ_ONLY`、`KEEPER_EXCEPTION` 或 `NO_ZOOKEEPER`（Keeper）、`AUTHENTICATION_FAILED`（它不再接受 OneUptime 的 ClickHouse 密码）。它还会说明这些遥测数据是由 OneUptime 保留着、待 ClickHouse 接受后保存，还是没有被保存。 |
| **ClickHouse 只读表** | ClickHouse 以只读方式保留的表，按名称列出。 |
| **ClickHouse Keeper** | ClickHouse 无法连接到 Keeper。 |
| **ClickHouse 分布式插入** | ClickHouse 为其分片保留、但无法继续发送的遥测数据，以及对应的表。 |

在你的安装上，在 `clickhouse-client` 中运行下面的语句，并在 ClickHouse 的日志中查看错误：

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

把 `my-oneuptime` 换成你的 release 的名称。使用 Altinity operator 时，`kubectl get pods` 会列出它的 ClickHouse 和 Keeper Pod。
:::

要让只读表恢复正常：

:::steps
### 给 ClickHouse 空间
如果磁盘已满，请先[给 ClickHouse 更多空间](#给-clickhouse-更多空间)。

### 检查 Keeper
在单台服务器上，Keeper 就是 ClickHouse 本身：请在 ClickHouse 的日志中查找 Keeper 错误。使用 Altinity operator 时，请检查 `<release>-clickhouse-keeper` Pod。

### 重启只读表
在 `clickhouse-client` 中列出它们，然后逐个重启：

```sql
SELECT database, table FROM system.replicas WHERE is_readonly;
SYSTEM RESTART REPLICA oneuptime.LogItemV3Local;
```

如果 ClickHouse 提示某个表在 Keeper 中的元数据已丢失，请改为对它运行 `SYSTEM RESTORE REPLICA`。
:::

对于为分片保留的遥测数据，请查看它为什么无法继续发送：

```sql
SELECT database, table, error_count, data_files, last_exception FROM system.distribution_queue WHERE data_files > 0;
```

修复 `last_exception` 指出的问题，例如某个分片宕机、某个表只读或磁盘已满。ClickHouse 随后会自行发送这些文件；对该表运行 `SYSTEM FLUSH DISTRIBUTED` 会立即发送它们。

## 超出保留期的遥测数据

ClickHouse 在后台合并中删除超出保留期的遥测数据：同一保留期内同一天的行会一起删除，时间是其保留期结束后的第一个午夜。在几乎写满的磁盘上无法进行合并，失败的变更也可能阻碍合并。这时遥测数据就会留下来，磁盘写满的速度会超出保留期设置所允许的速度。

当 ClickHouse 仍保留着至少两天前就应删除的遥测数据时，OneUptime 健康状况会指出这一点，并列出相关的表、其分区和大小。**OneUptime 健康状况 > ClickHouse** 以 **超出保留期** 显示它占用了 ClickHouse 磁盘的多少空间，每个副本的拷贝都计算在内。

- 只有当一个分区在每个节点上都已全部超出保留期时，它才会计入。在任何分片上仍保存着保留期内遥测数据的那一天，则不计入。
- 它是从每个节点上 ClickHouse 的分区片段中读取的。当某个节点没有响应时，**超出保留期** 会显示一个短横线：此时无法判断。

在你的安装上，在 `clickhouse-client` 中运行下面的语句：

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

把 `my-oneuptime` 换成你的 release 的名称。使用 Altinity operator 时，`kubectl get pods` 会列出它的 ClickHouse 和 Keeper Pod。
:::

要释放这些空间：

:::steps
### 让 ClickHouse 合并
如果磁盘几乎已满，请[给 ClickHouse 更多空间](#给-clickhouse-更多空间)。然后在 `clickhouse-client` 中查找失败的变更，并修复或终止它：

```sql
SELECT database, table, mutation_id, latest_fail_reason FROM system.mutations WHERE latest_fail_reason != '';
```

### 应用保留期
让 ClickHouse 对 OneUptime 健康状况指出的每个分区应用保留期，从最旧的开始。它会显示针对最旧分区的命令，带有你的数据库和集群，例如：

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112';
```

它只删除超出保留期的行。在 `system.mutations` 中跟踪它，直到完成：

```sql
SELECT database, table, mutation_id, parts_to_do, latest_fail_reason FROM system.mutations WHERE NOT is_done;
```

### 或者删除分区
要立即释放空间，请改为在每个节点上删除该分区。`max_partition_size_to_drop = 0` 会解除 ClickHouse 对删除大于 50 GB 的分区的保护，仅对这条语句有效：

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0;
```
:::

## 后续步骤

:::cards
- [规模与容量规划](/docs/installation/sizing): ClickHouse 需要多少磁盘。
- [数据保留](/docs/telemetry/data-retention): 遥测数据保留多久。
:::
