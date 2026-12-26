# 灾难恢复

丢失一块磁盘、一个卷或整台服务器时你会失去什么，每种备份方式可能丢失多少数据，恢复需要多长时间，以及如何在需要之前确认你的备份能够恢复。文中的命令来自 OneUptime 18.4、它的脚本和它的 Helm chart。

:::cards
- [每个卷保存的内容](#每个卷保存的内容): 丢失它的代价、如何恢复，以及 OneUptime 是否会告诉你。
- [一次备份可能丢失多少数据](#一次备份可能丢失多少数据): 每种备份方式的恢复点和参考恢复时间。
- [演练恢复](#演练恢复): 在不会替换任何内容的地方恢复一份备份，检查它，并为它计时。
- [把这些保存在服务器之外](#把这些保存在服务器之外): 备份、密钥和许可证。
- [何时开启 VALKEY_APPEND_ONLY](#何时开启-valkey_append_only): 很少需要，而且只在运行 Valkey 的地方才有用。Valkey 重启不会丢失队列中的工作。
:::

## 每个卷保存的内容

OneUptime 把它的数据保存在两个数据存储中。PostgreSQL 保存你设置的一切：在没有备份的情况下丢失它，你就得从零开始。ClickHouse 保存遥测数据，没有它 OneUptime 也能运行。在同时运行 Valkey 的地方（例如 Kubernetes），Valkey 保存缓存、计数器和锁，OneUptime 会重新生成它们。

### Docker Compose 上的卷

Docker Compose 把每个数据存储保存在一个以项目命名的 Docker 卷中：除非你更改了 `COMPOSE_PROJECT_NAME`，否则卷名是 `oneuptime_` 加上卷本身的名称。`docker volume ls` 会列出它们。

| 卷 | 保存的内容 | 丢失它的代价 | 如何恢复 | OneUptime 会告诉你吗？ |
| --- | --- | --- | --- | --- |
| `oneuptime_postgres` | 你设置的一切：项目、监视器、事件、值班策略、状态页、用户、上传的文件，以及服务器自身的设置。 | 一切。OneUptime 会像一台新服务器一样重新开始，没有任何账户。 | 用 `npm run restore` 恢复最近的备份（请参阅[备份与恢复](/docs/installation/docker-compose#备份与恢复)），或恢复企业版的备份（请参阅[恢复备份](/docs/installation/backups#恢复备份)）。 | 不会：它会像新服务器一样显示注册页面。在 PostgreSQL 没有响应期间，**OneUptime 健康状况** 会列出 **PostgreSQL**（`postgres`）。 |
| `oneuptime_postgres-17` | PostgreSQL 17 的数据：`npm run upgrade-postgres` 把 `oneuptime_postgres` 保存的一切移到这里之后，`config.env` 中会写有 `POSTGRES_VOLUME=postgres-17`。 | 一切，与移动之前丢失 `oneuptime_postgres` 的后果相同。在你删除 `oneuptime_postgres` 之前，它仍保存着移动之前的数据，但不包含此后写入的内容。 | 用 `npm run restore` 恢复最近的备份，与 `oneuptime_postgres` 相同。 | 不会，与 `oneuptime_postgres` 相同。 |
| `oneuptime_clickhouse` | 日志、指标、追踪、异常和监视器日志，以及 ClickHouse Keeper 对这些表的记录，ClickHouse 需要这些记录才能写入表。 | 遥测历史。OneUptime 启动时会创建空表，并从那时起保存新的遥测数据。 | 恢复 ClickHouse 备份（请参阅[在新服务器上恢复 ClickHouse](/docs/installation/move#在新服务器上恢复-clickhouse)），或从空表开始。 | 不会。在 ClickHouse 没有响应期间：**ClickHouse**（`clickhouse`）。磁盘写满时：**ClickHouse 磁盘**（`clickhouse-disk`）。 |
| `oneuptime_valkey` | 什么都没有，除非 `COMPOSE_PROFILES` 中有 `ha` 从而运行 Valkey，并且设置了 `VALKEY_APPEND_ONLY=yes`：此时是 OneUptime 的缓存。 | 最多只有速率限制等计数器：等待运行的作业，以及其他一切不能丢失的内容，都保存在 PostgreSQL 中。 | 无需恢复。OneUptime 会重新填充缓存。 | 不会。在 Valkey 没有响应期间：**Valkey**（`valkey`）。无法写入卷时：**Valkey 持久化**（`valkey-persistence-failed`）。 |
| `oneuptime_clamav` | ClamAV 的恶意软件特征库（当 `COMPOSE_PROFILES=clamav` 运行它时）。 | 重新下载特征库。在 ClamAV 响应之前，上传会被拒绝。 | 无需恢复：ClamAV 启动时会下载它们。 | 不会。 |
| `oneuptime_sip-voice-gateway-voices` | 为 SIP 语音网关放入其中的 Piper 语音（当 `COMPOSE_PROFILES=sip-voice-gateway` 运行它时）。 | 这些语音。在重新放入之前，网关会用其镜像自带的 eSpeak-NG 播报通话。 | 重新放入 Piper 的 `.onnx` 文件及对应的 `.onnx.json` 文件（参见 [离线隔离网络短信与语音通话](/docs/self-hosted/air-gapped-sms-and-calls)）。 | 不会。 |
| `oneuptime_telemetry-wal` | The logs, metrics and traces the app accepted and has not yet written to ClickHouse, each app container's in a folder of its own. It is empty but for the time ClickHouse is away or busy. | That telemetry, though its senders were told it was received. While ClickHouse answers, nothing: the app writes what it accepts to ClickHouse within seconds. | Nothing to restore: Docker makes the volume again at the next `npm start`. A container that starts writes to ClickHouse what the containers that stopped left in it. | No. While ClickHouse does not answer: **ClickHouse** (`clickhouse`). |
| `oneuptime_browser-runner-key` | `probe-1` 和 `browser-runner` 用来相互识别的密钥，每次启动时都会重新生成。 | 什么都不会丢失。 | 无需恢复。 | 不会。 |

没有 Valkey 时，`app` 把本应由 Valkey 保存的内容放在自己的内存中。它在停止时把这些内容写入 PostgreSQL，因此重启或更新 OneUptime 不会丢失任何内容。如果它被强制终止，或其服务器发生故障，它正要呼叫的每个人仍会被呼叫：丢失的只是少数计数的最后几秒，而当时正在登录的人需要重新开始。以后为 OneUptime 配上 Valkey，或再把它关掉时，计数会一起移过去，而不能丢失的内容仍留在 PostgreSQL 中。

`oneuptime` 文件夹中有两样东西同样重要：

- **`config.env`** 保存着 `ENCRYPTION_SECRET` 和其他密钥，除非 OneUptime 从文件中读取某个密钥，例如 `ENCRYPTION_SECRET_FILE` 指定的文件：那个文件同样重要。OneUptime 不会在用另一个 `ENCRYPTION_SECRET` 加密的数据库上启动，它的日志和 `npm run doctor` 会说明原因。对于 OneUptime 开始检查密钥之前的数据库，它会启动，但它存储的凭据会读取为空，密码登录会失败，**OneUptime 健康状况** 会列出 **加密密钥**（`encryption-secret-mismatch`）。请参阅[密钥](/docs/self-hosted/secrets)。
- **`Backups`** 保存着 `npm run backup` 生成的备份。除非它们已被复制到服务器之外，否则磁盘故障时它们会一同丢失。

### Kubernetes 上的卷

chart 把每个数据存储保存在一个 PersistentVolumeClaim 上，其中 `<release>` 是你的发布名称。`kubectl get pvc -n <namespace>` 会列出它们。

| 卷 | 保存的内容 | 丢失它的代价 | 如何恢复 | OneUptime 会告诉你吗？ |
| --- | --- | --- | --- | --- |
| `data-<release>-postgresql-0` | 内置的 PostgreSQL：你设置的一切，与 Docker Compose 上相同。 | 一切。OneUptime 会像一台新服务器一样重新开始，没有任何账户。 | 恢复最近的备份：你的云提供的卷快照、一份转储（请参阅 [Restore the built-in PostgreSQL from a dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump)），或企业版的备份（请参阅[恢复备份](/docs/installation/backups#恢复备份)）。 | 不会，与 Docker Compose 上相同。在 PostgreSQL 没有响应期间：**PostgreSQL**（`postgres`）。 |
| `data-<release>-clickhouse-shard0-0` | 内置的 ClickHouse：遥测数据，以及其 Keeper 对这些表的记录。 | 遥测历史。 | 恢复 ClickHouse 备份：企业版的备份，或 ClickHouse 自己的备份（请参阅[在 Kubernetes 上恢复 ClickHouse](/docs/installation/move#在-kubernetes-上恢复-clickhouse)）。或者从空表开始，migrate Job 会在下一次 `helm upgrade` 时创建这些表。 | 不会。在 ClickHouse 没有响应期间：**ClickHouse**（`clickhouse`）。磁盘写满时：**ClickHouse 磁盘**（`clickhouse-disk`）。 |
| `data-<release>-valkey-0` | 仅在设置 `valkey.master.persistence.enabled` 时：OneUptime 的缓存。 | 最多只有速率限制等计数器：等待运行的作业，以及其他一切不能丢失的内容，都保存在 PostgreSQL 中。 | 无需恢复。 | 不会。在它没有响应期间：**Valkey**（`valkey`）。 |
| `<release>-postgresql-cnpg-1`、`-2`、`-3` | 使用 CloudNativePG 时：每个实例一份 PostgreSQL 副本。 | 丢失一个：没有损失，因为其他实例保存着相同的数据。丢失主实例的卷可能会丢失备用实例尚未收到的最后几次写入。全部丢失：一切。 | 丢失一个：CloudNativePG 会从其他实例重新构建该实例。全部丢失：恢复卷快照（请参阅 [Restore the CloudNativePG cluster from a volume snapshot](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot)）。 | 不会。在 PostgreSQL 没有响应期间：**PostgreSQL**（`postgres`）。 |
| `data-volume-template-chi-…`，每个 ClickHouse 副本一个 | 使用 Altinity operator 时：每个副本一份遥测数据副本。 | 丢失一个：只要另一个副本保存着相同的数据，就没有损失。全部丢失：遥测历史。 | 丢失一个：副本在新卷上运行后，在 **OneUptime 健康状况 > ClickHouse** 上检查它是否已赶上。全部丢失：与内置的 ClickHouse 相同。 | **OneUptime 健康状况 > ClickHouse** 会列出落后或缺失的副本（企业版）。 |
| `data-<release>-clickhouse-keeper-0`、`-1`、`-2` | 使用 Altinity operator 时：ClickHouse Keeper，它保存复制表的记录。 | 丢失一个：没有损失，因为另外两个仍能达成一致。丢失多个：ClickHouse 的表可能变为只读，新的遥测数据不会被保存。 | 丢失一个：新的 Keeper 会从另外两个赶上进度。丢失多个：Keeper 运行后，对每个只读的表运行 [`SYSTEM RESTORE REPLICA`](https://clickhouse.com/docs/sql-reference/statements/system#restore-replica)。 | **OneUptime 健康状况 > ClickHouse** 会显示只读副本和 Keeper 连接（企业版）。 |

密钥不在卷上：chart 把它们保存在 `<release>-secrets` Secret 中，除非你在 values 中设置了它们。`helm uninstall` 会保留该 Secret 和这些卷，而删除命名空间会把两者都删除。请在集群之外保留一份密钥副本：请参阅[保管你的密钥](/docs/installation/kubernetes#保管你的密钥)。

The telemetry the app's and the ingest's pods accepted and have not yet written to ClickHouse is on no volume either: a Deployment's pods keep no disk. As a pod stops while ClickHouse is away, it hands those rows to another pod of its Deployment, which keeps them in its own log and writes them to ClickHouse once it can. A pod that stops with no other running, or that is stopped before it is done, loses them.

## 一次备份可能丢失多少数据

恢复会把数据带回其备份创建的那一刻，并丢失之后写入的内容：两次备份之间的时间就是你可能丢失的量，即你的恢复点。恢复需要多长时间，即你的恢复时间，取决于数据的大小和你的磁盘。

| 备份方式 | 恢复点：恢复可能丢失的内容 | 恢复时间（参考） |
| --- | --- | --- |
| `npm run backup`，每晚（Docker Compose） | 最多一天：它在本服务器时间 03:00 运行（`BACKUP_AT`）。只备份 PostgreSQL，除非你也备份 ClickHouse。服务器丢失时，只剩下已复制到服务器之外的备份。 | 复制回来的时间、PostgreSQL 的恢复时间（见下文），以及停止并重新启动 OneUptime 的几分钟。 |
| 企业版的备份 | 最多为两次备份之间的时间（从一小时到一周不等，即 **频率**），再加上一次备份所需的时间。 | 从你的存储下载备份的时间、PostgreSQL 的恢复时间（见下文），以及 ClickHouse 的恢复时间（它会把备份复制回来）。 |
| CloudNativePG 的卷快照（Kubernetes） | 最多为两次快照之间的时间：按照[备份你的数据](/docs/installation/kubernetes#备份你的数据)中的计划，为一天。只包括 PostgreSQL。 | 通常只需几分钟，无论数据多大：新集群的卷由快照生成。 |
| 你的云提供的卷快照 | 最多为两次快照之间的时间。 | 通常只需几分钟，无论数据多大：每个卷都由其快照生成。 |
| 手动创建的 chart 内置 PostgreSQL 转储 | 自上次创建转储以来的一切。 | 复制回来的时间、PostgreSQL 的恢复时间（见下文），以及停止并重新启动 OneUptime 的时间。 |

作为参考：像 `npm run restore` 那样只用一个作业运行 `pg_restore`，在一台使用 SSD 存储和 PostgreSQL 15 的繁忙云服务器上，OneUptime 的 1,200 张表及其 4,900 个索引（没有任何行）用了一分半钟，而一张带有三个索引的 2.5 GB 表（转储为 370 MB）用了一分钟。因此请预留几分钟，并为数据库的每 GB 再加约半分钟。索引多的表和较慢的磁盘会花更长时间。在某些云上，由快照生成的卷一开始读取很慢，直到它的数据从快照中取回为止。你自己的数字来自演练：请参阅[演练恢复](#演练恢复)。

### 没有时间点恢复

OneUptime 的社区版和企业版都没有时间点恢复。上面的每种方式都只能恢复到其备份或快照创建的那一刻，而不能恢复到两者之间的某一刻。要把 PostgreSQL 恢复到任意时刻，就必须在写入预写日志时将其归档，而 OneUptime 不会进行这样的设置：

- **你自己的 PostgreSQL**，用 [pgBackRest](https://pgbackrest.org) 或 [WAL-G](https://github.com/wal-g/wal-g) 把它的预写日志归档到其服务器之外的存储。
- **托管的 PostgreSQL**，例如 Amazon RDS、Google Cloud SQL 或 Azure Database for PostgreSQL，它会按你选择的天数保留时间点恢复。请参阅[迁移到托管 PostgreSQL](/docs/installation/move#迁移到托管-postgresql)。
- **带有 [Barman Cloud 插件](https://cloudnative-pg.io/plugin-barman-cloud/)的 CloudNativePG**，它会把预写日志归档到对象存储。chart 不会设置它。

ClickHouse 同样没有时间点恢复：ClickHouse 备份就是它创建的那一刻。

### PostgreSQL 和 ClickHouse 在不同的时刻备份

`npm run backup` 和企业版会先备份 PostgreSQL，再备份 ClickHouse。PostgreSQL 备份是其转储开始的那一刻。ClickHouse 备份在转储完成后才开始，其中每张表都是 ClickHouse 读取它时的样子。因此 ClickHouse 保存的内容会稍多一些：转储所用的那几分钟内的遥测数据和监视器日志，对于上面那张 2.5 GB 的表来说是半分钟。两个卷的快照之间相隔的时间，就是它们各自创建时刻之间的时间，除非你的存储同时创建它们。Docker Compose 通常把两个卷放在同一块磁盘上，该磁盘的快照会在同一时刻包含两者。

一起恢复时，两者仍能协同工作：那几分钟内的遥测数据可能会提到恢复后的 PostgreSQL 中没有的监视器、事件或服务。如果只恢复 PostgreSQL，ClickHouse 会保留自备份以来写入的遥测数据，其中涉及的监视器和服务可能已不存在。

## 演练恢复

在一份备份被真正恢复之前，你无法知道它能否恢复。请在不会替换任何内容的地方恢复一份备份，检查其中的内容，并为它计时：这段时间就是你恢复时间的大部分。在你的备份开始运行之后、每次主要版本升级之后，以及每隔几个月，都做一次演练。

### 在 Docker Compose 上演练

`npm run restore` 可以恢复到另一个名称的数据库中，而 OneUptime 继续在它自己的数据库上运行。运行时不要加 `--with-clickhouse`，它会替换 ClickHouse 的表。在两次演练之间，`npm run backup -- --verify`（或 `config.env` 中的 `BACKUP_VERIFY=weekly`）会把转储恢复到一个临时的 PostgreSQL 中，并说明它能否恢复：请参阅[检查备份能否恢复](/docs/installation/docker-compose#检查备份能否恢复)。

:::steps
#### 把恢复指向一个临时数据库

在 `config.env` 中，把 `DATABASE_RESTORE_NAME` 设为一个不存在的数据库：

```bash title="config.env"
DATABASE_RESTORE_NAME=oneuptimedb_rehearsal
```

#### 把最新的备份恢复到其中

```bash
time npm run restore
```

在它询问之前，确认它把 `oneuptimedb_rehearsal` 列为目标数据库。它会检查 `config.env` 中的 `ENCRYPTION_SECRET` 是否就是创建该备份时使用的密钥（设置了 `ENCRYPTION_SECRET_FILE` 时它无法检查，并会说明这一点），然后把备份恢复到 `oneuptimedb_rehearsal` 中，并让 OneUptime 继续运行。要演练已复制到服务器之外的那份副本，请先把它放进 `Backups` 文件夹，然后指定它：`npm run restore -- db-<date>T<time>Z-v<version>.backup`。

#### 检查临时数据库中的内容

```bash
echo 'SELECT (SELECT count(*) FROM "User") AS users, (SELECT count(*) FROM "Project") AS projects, (SELECT count(*) FROM "Monitor") AS monitors' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d oneuptimedb_rehearsal'
```

这些计数是备份创建当天的数据。

#### 删除临时数据库

```bash
echo 'DROP DATABASE "oneuptimedb_rehearsal"' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d postgres'
```

然后把 `config.env` 中的 `DATABASE_RESTORE_NAME` 改回 `oneuptimedb`；如果你更改过 `DATABASE_NAME`，则改回你的 `DATABASE_NAME`。
:::

每年一次，演练整台服务器的丢失：在另一台服务器上，只用你保存在服务器之外的东西，按照[从 Docker Compose 到 Docker Compose](/docs/installation/move#从-docker-compose-到-docker-compose) 操作。

### 演练企业版的备份

请在预发布环境的安装上演练，绝不要在生产环境上演练：恢复会替换其运行所在安装的数据。预发布安装从单独的存储中恢复备份，因此会保留自己的备份设置，绝不会备份到你的生产存储中。在两次演练之间，每周的[恢复演练](/docs/installation/backups#恢复演练)会把最新的备份恢复到与在用数据库并列的临时数据库中，服务器设置会显示上一次通过的时间。

:::steps
#### 把备份复制到单独的存储

在生产环境中选一个备份，例如 **设置 → 备份** 中最新的那个，把它的文件夹 `oneuptime/backups/<backup>/` 连同其中的所有内容，从你的目标复制到一个不作他用的存储桶或容器中，路径保持不变。这样预发布安装就会在那里读写，而绝不会动你的生产备份。

#### 安装一个预发布环境的 OneUptime

在另一台服务器或另一个集群上安装企业版，版本为创建该备份的版本或更新的版本，并使用生产环境的 `ENCRYPTION_SECRET`（请参阅[迁移 OneUptime](/docs/installation/move)）。恢复不需要许可证，因此处于试用期的新安装也能恢复。

#### 在预发布环境中恢复备份

在预发布环境的 **设置 → 备份** 中，把那个单独的存储桶设为目标。备份会列在那里：按照[恢复备份](/docs/installation/backups#恢复备份)的说明恢复它，并记下所用的时间。

#### 检查预发布环境，然后删除它

用生产环境中的账户登录，找到你的监视器，并打开 **OneUptime 健康状况**：它不会列出 **加密密钥** 发现。恢复保留了预发布安装自己的备份设置，因此它从未备份到你的生产存储中。卸载它，并删除它的存储桶。
:::

### 在 Kubernetes 上演练

- **内置的 PostgreSQL：** 把一份转储恢复到 OneUptime 数据库旁边的一个新数据库中，OneUptime 会继续运行：运行 [Restore the built-in PostgreSQL from a dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump) 的第 2 步和第 3 步，检查各行，然后删除这个新数据库。
- **CloudNativePG：** 把卷快照恢复到 OneUptime 集群旁边的一个单独集群中：运行 [Restore the CloudNativePG cluster from a volume snapshot](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot) 的第 1 步和第 2 步，把它的数据与 OneUptime 的数据进行比较，然后删除那个集群：`kubectl delete cluster <release>-postgresql-check -n <namespace>`。

## 把这些保存在服务器之外

保存在服务器自身磁盘上的副本会随该磁盘一起丢失。请把以下内容保存在其他地方，例如另一个区域或另一个云账户中：

- **备份。** 在 Docker Compose 上，`BACKUP_OFFSITE_DESTINATION` 会把每份备份复制到服务器之外：请参阅[把备份复制到服务器之外](/docs/installation/docker-compose#把备份复制到服务器之外)。企业版会把备份写入你选择的存储：请选择不在同一台服务器或同一个集群上的存储。在你的云允许的情况下，把云快照保存在另一个区域或账户中。
- **密钥。** 在 Docker Compose 上是 `config.env`：`BACKUP_OFFSITE_INCLUDE_CONFIG=true` 会把它复制到每份备份旁边，并用一个你保存在别处（例如密码管理器）的口令加密。OneUptime 从文件中读取的密钥（请参阅 [从文件读取密钥](/docs/self-hosted/hardening#从文件读取密钥)）不在这份副本中：请把该文件也保存好。在 Kubernetes 上是你的 values 和 `<release>-secrets` Secret：请参阅[复制 values 和密钥](/docs/installation/move#复制-values-和密钥)。没有 `ENCRYPTION_SECRET`，OneUptime 不会在恢复后的数据库上启动。
- **备份目标。** 在企业版上，是存储桶、它的区域或端点，以及一个可以读取它的密钥。OneUptime 把它们存储在备份所恢复的那个数据库中，因此新安装需要从别处获得它们，才能找到这些备份。
- **许可证。** 保管好你的许可证密钥：恢复后的数据库会带回它的许可证，而新的空数据库需要该密钥才能激活。离线许可证令牌只能在为其签发的那个安装上使用。请参阅[许可](/docs/self-hosted/enterprise#许可)。

### Offline Enterprise license continuity during DR

An Enterprise installation's `instanceId` lives in PostgreSQL (`GlobalConfig`), and every signed offline license token is bound to that `instanceId`:

- Cold restore (PostgreSQL backup or snapshot): restoring PostgreSQL onto a replacement server or cluster restores the original `instanceId`. The production offline license token (whether restored in PostgreSQL or mounted via `enterpriseLicense.offlineToken.existingSecret` / `ENTERPRISE_LICENSE_TOKEN_FILE`) stays valid immediately after restore.
- Warm standby (separate empty PostgreSQL database): a standby initialized from scratch generates a different `instanceId`. Give a warm standby its own offline token if it runs before failover, or point it at a replicated/restored copy of production PostgreSQL so it inherits production's `instanceId` on promotion.
- See [Declarative GitOps offline licensing](/docs/self-hosted/enterprise#declarative-gitops-offline-licensing) for Kubernetes Secret rotation and non-production tokens.

## 何时开启 VALKEY_APPEND_ONLY

很少需要，而且只在运行 Valkey 的地方才有用：Kubernetes，或 `COMPOSE_PROFILES` 中有 `ha` 的 Docker Compose。没有 Valkey 时，这个设置不起任何作用。Valkey 保存 OneUptime 的缓存，以及存在时间很短的计数器和锁。默认情况下，它不在磁盘上保存任何内容，因此服务器重启、镜像更新或崩溃导致的重启会清空它，OneUptime 会在运行中重新填充。等待运行的作业保存在 PostgreSQL 中，所以一个也不会丢失。

如果希望计数器（例如速率限制的计数器）在重启后保留，请启用它。使用 Docker Compose 时，在 `config.env` 中设置它，然后运行 `npm start`：

```bash title="config.env"
VALKEY_APPEND_ONLY=yes
```

此后 Valkey 会向其卷写入一个仅追加文件，最多落后一秒。该文件占用的磁盘空间最多约为 `VALKEY_MAX_MEMORY`，重写该文件时创建的副本还会占用内存。在 Kubernetes 上，`valkey.master.persistence.enabled: true` 的作用相同。

当 Valkey 无法写入它的文件时，**OneUptime 健康状况** 会列出 **Valkey 持久化**（`valkey-persistence-failed`）。

## 后续步骤

:::cards
- [备份与恢复](/docs/installation/docker-compose#备份与恢复): Docker Compose 上的 `npm run backup` 和 `npm run restore`。
- [备份](/docs/installation/backups): 企业版的备份，按计划写入你自己的存储。
- [迁移 OneUptime](/docs/installation/move): 在新的服务器或集群上恢复一个安装。
:::
