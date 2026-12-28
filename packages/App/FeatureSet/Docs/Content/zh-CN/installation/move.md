# 迁移 OneUptime

把自托管的 OneUptime 连同它的用户、监视器、事件、存储的凭据和探测器一起迁移：迁移到新的 Docker Compose 服务器、从 Docker Compose 迁移到 Kubernetes、迁移到新的 Kubernetes 集群，或者从自带的 PostgreSQL 迁移到云服务商运行的 PostgreSQL。Each path on this page was run end to end on OneUptime 19.0.0, its scripts and its Helm chart.

:::cards
- [迁移之前](#迁移之前): 每次迁移都遵循的顺序，以及原因。
- [从 Docker Compose 到 Docker Compose](#从-docker-compose-到-docker-compose): 在新服务器上运行同一个安装。
- [从 Docker Compose 到 Kubernetes](#从-docker-compose-到-kubernetes): 从 `config.env` 到 Helm chart。
- [从 Kubernetes 到 Kubernetes](#从-kubernetes-到-kubernetes): 在新集群上运行同一个 release。
- [迁移到托管 PostgreSQL](#迁移到托管-postgresql): 用 Amazon RDS、Cloud SQL 或 Azure Database for PostgreSQL 取代自带的 PostgreSQL。
- [设置与 chart 值](#设置与-chart-值): 每项 `config.env` 设置对应 chart 的哪个值。
:::

## 迁移之前

每次迁移都按以下顺序执行同样的步骤：

1. **密钥优先。** 在新安装首次启动之前，把旧安装的 `ENCRYPTION_SECRET` 及其他密钥交给它。OneUptime 用 `ENCRYPTION_SECRET` 加密它存储的凭据，并且不会在用其他密钥加密的数据库上启动。PostgreSQL 只在创建数据库时采用它的密码，而探测器只有使用自己的密钥才能保留它的监视器。
2. **两边使用同一版本。** 先更新旧安装，然后在新安装上安装该版本。备份也可以恢复到更新的版本上，但同时迁移和升级会让一个问题有两种可能的原因。
3. **在 OneUptime 停止时备份。** 停止 OneUptime，保持其数据库运行，然后备份它们：备份之后不会再有任何写入。
4. **恢复到空数据库中。** 新安装的数据库上从未启动过 OneUptime。
5. **迁移 ClickHouse，或者在没有遥测数据的情况下启动。** ClickHouse 保存你的日志、追踪和指标。它自己的 `BACKUP` 和 `RESTORE` 会迁移这些数据。两者都跳过，新安装启动时就没有任何遥测数据。
6. **启动并检查。** 只有当 `ENCRYPTION_SECRET` 是加密其数据时所用的密钥时，OneUptime 才会启动。登录，找到你的监视器，然后在 Admin Dashboard 中打开 **OneUptime 健康状况**：它不会列出任何需要修复的问题。
7. **切换 DNS，并把你的探测器指向新安装。** 保持旧安装停止：同一份数据的两个安装都会呼叫你的团队。

在运行 Valkey 的地方（例如 Kubernetes），它保存缓存、计数器和锁，其中的任何内容都不会迁移。在新安装按你的预期运行几天之前，请保留旧安装、它的卷和它的备份。

在企业版上，Admin Dashboard 生成的备份可以在新安装上恢复，无论是在 Docker Compose 还是 Kubernetes 上，因此它们也能把一个安装从 Docker Compose 迁移到 Helm chart：请参阅[迁移到新服务器](/docs/installation/backups#迁移到新服务器)。它的第一步就是本页的第一步：密钥。

## 从 Docker Compose 到 Docker Compose

在每条命令所指的服务器的 `oneuptime` 文件夹中运行它。

:::steps
### 把 config.env 复制到新服务器

在新服务器上，像[安装 OneUptime](/docs/installation/docker-compose#安装-oneuptime) 中那样克隆 release 分支，并把旧服务器的 `config.env` 复制到新文件夹中。请把 `you@old-server:oneuptime` 替换为你的旧服务器的地址和文件夹：

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
scp you@old-server:oneuptime/config.env oneuptime/config.env
chmod 600 oneuptime/config.env
```

先不要运行 `npm start`：首次启动会用 `config.env` 中的密码创建数据库。保持 `HOST` 不变：邮件中的链接、状态页面、探测器和代理都使用它。OneUptime 从文件读取的密钥（请参阅 [从文件读取密钥](/docs/self-hosted/hardening#从文件读取密钥)）不在 `config.env` 中：请把该文件和你的 `docker-compose.override.yml` 也复制到相同的路径。

### 更新旧服务器

像[更新 OneUptime](/docs/installation/docker-compose#更新-oneuptime) 中所说的那样，把旧服务器更新到最新版本，使两边运行同一版本：

```bash
git checkout release
npm run update
```

然后检查旧服务器运行的版本是否就是新文件夹中的版本：

```bash
curl -s https://oneuptime.example.com/version
grep '"version"' package.json
```

第一行可以在任何地方运行（换成你的地址），第二行在新服务器的 `oneuptime` 文件夹中运行。

### 停止旧服务器并备份

在旧服务器上，停止 OneUptime，只启动 PostgreSQL 和 ClickHouse，然后备份它们：

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`npm run backup` 把 PostgreSQL 的备份写入 `Backups/db-<date>T<time>Z-v<version>.backup`，并让 ClickHouse 把它自己的备份 `move` 写入它的卷中。最后一行把它复制到 `move-clickhouse` 文件夹。ClickHouse 的备份需要两倍于其数据的空间：一份在它的卷中，一份在 `move-clickhouse` 中。如果不打算带上遥测数据，请只运行 `npm run backup`，并跳过[在新服务器上恢复 ClickHouse](#在新服务器上恢复-clickhouse)。

然后也停止旧服务器的数据库：

```bash
npm stop
```

### 把备份复制到新服务器

在旧服务器上：

```bash
scp -r Backups/db-<date>T<time>Z-v<version>.backup move-clickhouse you@new-server:oneuptime/
```

### 启动新服务器的数据库

在新服务器上，只启动 PostgreSQL 和 ClickHouse。PostgreSQL 会用 `config.env` 中的密码创建它的数据库，此时数据库是空的：

```bash
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
```

### 在新服务器上恢复 ClickHouse

把 ClickHouse 的备份复制到它的卷中，把所有者设为 ClickHouse，然后恢复它：

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse mkdir -p /var/lib/clickhouse/backups
sh Scripts/Install/WithConfig.sh docker compose cp move-clickhouse clickhouse:/var/lib/clickhouse/backups/move
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse chown -R clickhouse:clickhouse /var/lib/clickhouse/backups
echo "RESTORE DATABASE oneuptime FROM File('move')" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

最后一行会输出该次恢复的 ID 和 `RESTORED`。`oneuptime` 是 `config.env` 中的 `CLICKHOUSE_DATABASE`：如果你改过它，请换成你的值。ClickHouse 要在 PostgreSQL 之前恢复，因为 PostgreSQL 恢复后，OneUptime 就会通过下面的 `npm start` 启动。

### 在新服务器上恢复 PostgreSQL

```bash
npm run restore -- --no-safety-backup ./db-<date>T<time>Z-v<version>.backup
npm start
```

`npm run restore` 会检查 `ENCRYPTION_SECRET` 是否就是加密该备份时所用的密钥，如果不是就会停止。它把备份恢复到一个新数据库中，把它升级到此版本，然后用它替换空数据库。`--no-safety-backup` 省去对空数据库的备份。OneUptime 原本没有运行，因此恢复过程把启动它的工作留给 `npm start`，后者最后会输出 **OneUptime is up!** 恢复过程每一步做了什么，请参阅[备份与恢复](/docs/installation/docker-compose#备份与恢复)。

### 检查新服务器

OneUptime 已经启动，说明 `ENCRYPTION_SECRET` 就是加密你的数据时所用的密钥：OneUptime 不会在用其他密钥加密的数据库上启动。用旧服务器上的账号登录，找到你的项目、监视器和事件。在 Admin Dashboard 中，**OneUptime 健康状况** 不会列出任何需要修复的问题。然后在两台服务器上删除 ClickHouse 备份的副本：

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
rm -rf move-clickhouse
```

在旧服务器上，`move` 位于 `clickhouse` 卷中，在你删除该卷之前它会一直保留。

### 把 DNS 指向新服务器

把 `HOST` 的 DNS 记录指向新服务器。新服务器的探测器和 Runner 使用旧密钥运行，因此它们就是旧服务器的探测器和 Runner，监视器也都在。你在其他地方运行的探测器、代理和收集器连接到 `HOST`，会跟随 DNS 记录。在新服务器按你的预期运行几天之前，请让旧服务器保持停止，并保留它的卷。
:::

## 从 Docker Compose 到 Kubernetes

`npm run export-helm-values` 会把 `config.env` 转换为 Helm chart 的 values，数据则以备份的形式迁移。请先在运行 `helm` 和 `kubectl` 的计算机上设置以下内容：

```bash
RELEASE=my-oneuptime     # the release to install
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### 把 config.env 导出为 Helm values

在 Docker Compose 服务器上，在 `oneuptime` 文件夹中：

```bash
npm run export-helm-values
```

它会写入 `oneuptime-values.yaml`：其中包含 `config.env` 相对于 `config.example.env` 更改过的每项设置对应的 chart 值，并且始终包含地址、`ENCRYPTION_SECRET`、`ONEUPTIME_SECRET`、探测器和 Runner 的密钥以及数据库密码。OneUptime 读取、但 chart 没有对应值的设置会放入 `extraEnv`。它会输出每项设置变成了哪个值，并指出它没有带过去的每项设置及原因：请阅读这份清单。该文件包含你的密钥，因此请像保护 `config.env` 一样保护它。把它复制到运行 `helm` 的计算机上。

仍停留在旧版 `config.example.env` 所带默认值上的设置（例如 `VAPID_SUBJECT=mailto:support@oneuptime.com`）并不是你选的。如果 `npm run update` 会自行更改这个默认值，导出会把该设置留给 chart 的默认值。如果 `npm run update` 把决定留给你，导出会把它带过去。无论哪种情况，导出都会指出该设置并说明原因。`ONEUPTIME_KEEP_OLD_DEFAULTS` 中列出的设置会作为你的设置带过去。

由 `DATABASE_HOST`、`CLICKHOUSE_HOST` 或 `VALKEY_HOST` 指定的你自己的 PostgreSQL、ClickHouse 或 Valkey 会放入 `externalPostgres`、`externalClickhouse` 或 `externalValkey`，并关闭 chart 自带的那个。你的数据已经在那里：请跳过下文中它的备份和恢复。

### 安装同一版本的 chart

找到 Docker Compose 服务器运行的版本，然后安装该版本的 chart，暂时关闭 OneUptime 自己的 Pod：`deployment.disableDeployments` 只启动 PostgreSQL、ClickHouse 和 Valkey。

```bash
curl -s https://oneuptime.example.com/version
VERSION=19.0.0           # the version it answered
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f oneuptime-values.yaml --set deployment.disableDeployments=true
```

加上 `-f values.yaml`，写入集群需要而 Docker Compose 不需要的内容，例如它的 ingress：请参阅[安装 chart](/docs/installation/kubernetes#安装-chart)。等到 `kubectl get pods -n $NAMESPACE` 显示 PostgreSQL、ClickHouse 和 Valkey 的 Pod 为 `Running`。

### 停止 Docker Compose 并备份

在 Docker Compose 服务器上，停止 OneUptime，只启动 PostgreSQL 和 ClickHouse，然后备份它们：

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
npm stop
```

把 `Backups/db-<date>T<time>Z-v<version>.backup` 和 `move-clickhouse` 文件夹复制到运行 `kubectl` 的计算机上。如果不打算带上遥测数据，请只运行 `npm run backup`，并跳过[在 Kubernetes 上恢复 ClickHouse](#在-kubernetes-上恢复-clickhouse)。

### 在 Kubernetes 上恢复 PostgreSQL

把备份复制到 PostgreSQL 的 Pod 中，并检查数据库是否为空：

```bash
DUMP=db-<date>T<time>Z-v<version>.backup
POD=$RELEASE-postgresql-0
kubectl cp --retries=5 -c postgresql ./$DUMP $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -d oneuptimedb -Atc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'"
```

它会输出 `0`：说明 OneUptime 还没有在它上面启动过。用 `npm run restore` 所用的参数把备份恢复到其中，然后删除副本：

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_restore -U postgres -d oneuptimedb --no-owner --no-acl --no-comments \
    --no-publications --no-subscriptions --no-security-labels --exit-on-error \
    /var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
```

`oneuptimedb` 是 chart 的数据库 `postgresql.auth.database`，你自己的 `DATABASE_NAME` 会导出到这里。这些步骤适用于 chart 自带的 PostgreSQL。对于 CloudNativePG，请先迁移到 chart 自带的 PostgreSQL 上，然后按照 [Migrating to CloudNativePG](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) 操作。

### 在 Kubernetes 上恢复 ClickHouse

把 ClickHouse 的备份复制到它的 Pod 中，把所有者设为 ClickHouse，恢复它，然后删除副本：

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- mkdir -p /var/lib/clickhouse/backups
kubectl cp -c clickhouse ./move-clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- chown -R clickhouse:clickhouse /var/lib/clickhouse/backups
echo "RESTORE DATABASE oneuptime FROM File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- rm -rf /var/lib/clickhouse/backups/move
```

恢复会输出它的 ID 和 `RESTORED`。这些步骤适用于 chart 自带的 ClickHouse，它把数据保存在 Pod 的卷上：卷上除了数据之外，还需要有存放备份的空间。

### 在 Kubernetes 上启动 OneUptime

不带 `deployment.disableDeployments`，使用同一版本和同样的 values 文件升级该 release：

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f oneuptime-values.yaml
```

迁移 Job 会先运行，对于此版本的数据它无事可做，然后 OneUptime 的 Pod 会启动。等 `kubectl get pods -n $NAMESPACE` 显示每个 Pod 都为 `Running` 且已就绪后，`helm test $RELEASE -n $NAMESPACE --logs` 会询问 OneUptime 自身有什么问题。用 Docker Compose 服务器上的账号登录，找到你的监视器，然后在 Admin Dashboard 中打开 **OneUptime 健康状况**。

### 把 DNS 指向集群

把 `HOST` 的 DNS 记录指向集群的 ingress。chart 的探测器 `probes.one` 以 `GLOBAL_PROBE_1_KEY` 作为它的密钥：它就是 Docker Compose 服务器上的 `probe-1`，监视器也都在。在集群按你的预期运行几天之前，请让 Docker Compose 服务器保持停止，并保留它的卷。
:::

## 从 Kubernetes 到 Kubernetes

在每一步所指的集群上用 `kubectl` 和 `helm` 运行各条命令：`kubectl config use-context` 会同时切换两者。请先设置以下内容：

```bash
RELEASE=my-oneuptime     # the release, the same on both clusters
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### 复制 values 和密钥

在旧集群上，保存该 release 的 values，并输出 chart 生成的密钥和密码：

```bash
helm get values $RELEASE -n $NAMESPACE -o yaml > values.yaml
for name in secrets postgresql clickhouse valkey; do
  kubectl get secret "$RELEASE-$name" -n $NAMESPACE \
    -o go-template='{{range $k, $v := .data}}{{$k}}: {{$v | base64decode}}{{"\n"}}{{end}}'
done
```

把它输出的每个密钥按其在 chart 中的名称写入 `values.yaml`：

| 输出名称 | 设置为 |
| --- | --- |
| `oneuptime-secret` | `oneuptimeSecret` |
| `encryption-secret` | `encryptionSecret` |
| `register-probe-key` | `registerProbeKey` |
| `probe-<name>` | `probes.<name>.key` |
| `global-runner-key` | `globalRunner.key` |
| `postgres-password` | `postgresql.auth.postgresPassword` |
| `admin-password` | `clickhouse.auth.password` |
| `valkey-password` | `valkey.auth.password` |

你保存在自己的 Secret 中、由 `existingSecret` 或 `externalSecrets` 值指定的密钥会留在那里：请在新集群上也创建这些 Secret。`values.yaml` 现在包含你的密钥：请像保护这些密钥一样保护它。

### 在新集群上安装同一版本

在旧集群上运行 `helm list -n $NAMESPACE`，会显示该 release 运行的 chart，例如 `oneuptime-19.0.0`。在新集群上安装该版本，暂时关闭 OneUptime 自己的 Pod：

```bash
VERSION=19.0.0
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f values.yaml --set deployment.disableDeployments=true
```

### 停止旧集群并备份

在旧集群上，停止 OneUptime 的 Pod，保持其数据库运行：

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
  --reset-then-reuse-values --set deployment.disableDeployments=true
```

在 PostgreSQL 的 Pod 中转储 PostgreSQL，把转储复制出来，并检查副本是否相同：

```bash
DUMP=oneuptime-move.dump
POD=$RELEASE-postgresql-0
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/$DUMP
kubectl cp --retries=5 -c postgresql $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP ./$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
sha256sum ./$DUMP
```

然后让 ClickHouse 备份自身，并把备份复制出来：

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
echo "BACKUP DATABASE oneuptime TO File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl cp --retries=5 -c clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`BACKUP` 会输出它的 ID 和 `BACKUP_CREATED`。如果不打算带上遥测数据，请跳过这一步。

### 在新集群上恢复

在新集群上，用[在 Kubernetes 上恢复 PostgreSQL](#在-kubernetes-上恢复-postgresql) 和[在 Kubernetes 上恢复 ClickHouse](#在-kubernetes-上恢复-clickhouse) 中的命令恢复 PostgreSQL 和 ClickHouse，并使用 `DUMP=oneuptime-move.dump`。

### 在新集群上启动 OneUptime

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```

按照[在 Kubernetes 上启动 OneUptime](#在-kubernetes-上启动-oneuptime) 中的方法检查它。

### 把 DNS 指向新集群

把 `HOST` 的 DNS 记录指向新集群的 ingress。探测器使用它们的旧密钥，因此它们就是旧集群的探测器，监视器也都在。在新集群按你的预期运行几天之前，请让旧 release 保持停止，并保留它的卷。
:::

## 迁移到托管 PostgreSQL

把 OneUptime 的 PostgreSQL 迁移到云服务商运行的 PostgreSQL，例如 Amazon RDS、Google Cloud SQL 或 Azure Database for PostgreSQL。OneUptime、ClickHouse 和密钥都保持原位。

:::steps
### 创建数据库

在托管 PostgreSQL 上为 OneUptime 创建一个用户，以及一个归它所有的数据库。该用户还要能够创建数据库：`npm run restore` 会先恢复到一个新数据库中，然后再重命名它。

```sql
CREATE USER oneuptime WITH PASSWORD '<password>' CREATEDB;
CREATE DATABASE oneuptimedb OWNER oneuptime;
```

在 Docker Compose 上，请使用你的安装运行的主要版本，即 `config.env` 中的 `POSTGRES_VERSION`（新安装为 17，未设置时为 15）：`npm run backup` 使用该版本的 `pg_dump` 转储，而它无法转储更新版本的服务器。

### 停止 OneUptime 并备份 PostgreSQL

:::tabs
@tab Docker Compose
```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres
npm run backup
```
@tab Kubernetes
停止 OneUptime 的 Pod，并像[停止旧集群并备份](#停止旧集群并备份)中那样在 PostgreSQL 的 Pod 中转储 PostgreSQL，但不要把转储复制出来。`VERSION` 是该 release 运行的 chart 版本，`helm list -n $NAMESPACE` 会显示它。
:::

### 把 OneUptime 指向托管 PostgreSQL

:::tabs
@tab Docker Compose
在 `config.env` 中设置以下内容，并填入你的数据库地址。`DATABASE_BACKUP_*` 设置让每晚的备份继续针对它进行，`DATABASE_RESTORE_*` 设置是下一步恢复的目标：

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

当你的服务商要求 TLS 时，请设置 `DATABASE_SSL_ENABLED=true` 和 `DATABASE_SSL_REJECT_UNAUTHORIZED=true`，让 OneUptime 校验数据库的证书。把签发该证书的 CA 写入 `DATABASE_SSL_CA`，除非它由公共 CA 签发，如 Azure Database for PostgreSQL：Amazon RDS 和 Google Cloud SQL 有自己的 CA（[每个服务商需要的 CA](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)）。只有当它要求客户端证书时，才设置 `DATABASE_SSL_CERT` 和 `DATABASE_SSL_KEY`。
@tab Kubernetes
在该 release 使用的 `values.yaml` 中关闭 chart 的 PostgreSQL，并指定你的 PostgreSQL：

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

当你的服务商要求 TLS 时，请设置 `externalPostgres.ssl.enabled: true` 和 `externalPostgres.ssl.verify: true`，让 OneUptime 校验数据库的证书，并把签发该证书的 CA 写入 `externalPostgres.ssl.ca`，除非它由公共 CA 签发（[每个服务商需要的 CA](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)）。只有当它要求客户端证书时，才设置 `externalPostgres.ssl.cert` 和 `externalPostgres.ssl.key`。
:::

### 恢复到托管 PostgreSQL

:::tabs
@tab Docker Compose
```bash
npm run restore -- --no-safety-backup
npm start
```
恢复过程会把最新的备份（也就是你刚生成的那个）恢复到托管 PostgreSQL 上的一个新数据库中，并用它替换空数据库。然后 `npm start` 在它上面启动 OneUptime。
@tab Kubernetes
把 PostgreSQL 的 Pod 中的转储恢复到托管 PostgreSQL，该 Pod 必须能够访问它：

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- env PGPASSWORD='<password>' \
  pg_restore -h oneuptime.abc123.eu-west-1.rds.amazonaws.com -U oneuptime -d oneuptimedb \
    --no-owner --no-acl --no-comments --no-publications --no-subscriptions \
    --no-security-labels --exit-on-error /var/lib/postgresql/data/$DUMP
```

然后使用新的 values 启动 OneUptime：

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```
:::

### 在托管 PostgreSQL 上检查 OneUptime

登录，找到你的监视器，然后在 Admin Dashboard 中打开 **OneUptime 健康状况**。自带的 PostgreSQL 的数据仍在原处：在 Docker Compose 上位于 `postgres` 卷中，`postgres` 容器会继续在其上运行；在 Kubernetes 上位于 `$RELEASE-postgresql` 的 `PersistentVolumeClaim` 中。OneUptime 在托管 PostgreSQL 上按你的预期运行几天之后，再删除它。
:::

## 设置与 chart 值

`npm run export-helm-values` 会为每个在 chart 中有对应值的 `config.env` 设置提供一个 chart 值，并指出其他设置。迁移最需要的是这些：

| `config.env` | chart 的值 |
| --- | --- |
| `HOST`, `HTTP_PROTOCOL` | `host`, `httpProtocol` |
| `ENCRYPTION_SECRET` | `encryptionSecret` |
| `ONEUPTIME_SECRET` | `oneuptimeSecret` |
| `REGISTER_PROBE_KEY` | `registerProbeKey` |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_1_NAME`, `GLOBAL_PROBE_1_DESCRIPTION` | `probes.one.key`, `probes.one.name`, `probes.one.description` |
| `GLOBAL_RUNNER_KEY` | `globalRunner.key` |
| `DATABASE_PASSWORD` | `postgresql.auth.postgresPassword`，或 `externalPostgres.password` |
| `POSTGRES_VERSION` | `postgresql.image.tag` |
| `DATABASE_HOST`, `DATABASE_PORT`, `DATABASE_USERNAME`, `DATABASE_NAME` | `externalPostgres.host`, `externalPostgres.port`, `externalPostgres.username`, `externalPostgres.database` |
| `DATABASE_SSL_CA`, `DATABASE_SSL_CERT`, `DATABASE_SSL_KEY` | `externalPostgres.ssl.ca`, `externalPostgres.ssl.cert`, `externalPostgres.ssl.key` |
| `DATABASE_SSL_ENABLED`, `DATABASE_SSL_REJECT_UNAUTHORIZED` | `externalPostgres.ssl.enabled`, `externalPostgres.ssl.verify` |
| `CLICKHOUSE_PASSWORD` | `clickhouse.auth.password`，或 `externalClickhouse.password` |
| `CLICKHOUSE_HOST`, `CLICKHOUSE_PORT`, `CLICKHOUSE_USER`, `CLICKHOUSE_DATABASE` | `externalClickhouse.host`, `externalClickhouse.port`, `externalClickhouse.username`, `externalClickhouse.database` |
| `VALKEY_PASSWORD` | `valkey.auth.password`，或 `externalValkey.password` |
| `VALKEY_HOST`, `VALKEY_PORT`, `VALKEY_USERNAME`, `VALKEY_DB` | `externalValkey.host`, `externalValkey.port`, `externalValkey.username`, `externalValkey.database` |
| `VALKEY_TLS_ENABLED`, `VALKEY_TLS_CA` | `externalValkey.tls.enabled`, `externalValkey.tls.ca` |
| 企业版的 `APP_TAG`，或 `IS_ENTERPRISE_EDITION` | `image.type: enterprise-edition` |
| `PROVISION_SSL`, `LETS_ENCRYPT_NOTIFICATION_EMAIL`, `LETS_ENCRYPT_ACCOUNT_KEY` | `ssl.provision`, `letsEncrypt.email`, `letsEncrypt.accountKey` |
| `GLOBAL_EMAIL_*` | `email.*` |
| `GLOBAL_TWILIO_*` | `twilio.*` |
| OneUptime 读取、但 chart 没有对应值的设置，例如 `HSTS_MAX_AGE_SECONDS` | `extraEnv` |

当 `DATABASE_HOST`、`CLICKHOUSE_HOST` 或 `VALKEY_HOST` 指定的是你自己的服务器时，chart 自带的那个会被关闭：`postgresql.enabled`、`clickhouse.enabled` 或 `valkey.enabled` 为 `false`。chart 的版本决定镜像，因此 `APP_TAG` 的版本就是你安装时使用的 `--version`。

## 故障排除

:::details RESTORE 提示表中已有数据
OneUptime 在恢复之前已经在新的 ClickHouse 上启动过，并写入了数据。请再次停止 OneUptime，保持数据库运行，然后删除新安装的 ClickHouse 数据库（其中还没有你的任何数据），再重新恢复。在 Docker Compose 上：

```bash
echo "DROP DATABASE oneuptime ON CLUSTER 'oneuptime' SYNC" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

在 Kubernetes 上，像恢复时那样，把同一行发送给 ClickHouse Pod 中的 `clickhouse-client`。
:::

:::details RESTORE 提示 Permission denied
备份的副本属于复制它的用户，ClickHouse 无法读取它。请再次运行恢复步骤中的 `chown` 那一行，然后再恢复。
:::

:::details 备份提示 File 备份已存在
之前的一次尝试把它的备份留在了 ClickHouse 的卷中。删除它，然后重新备份。在 Docker Compose 上：

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
```

在 Kubernetes 上，在 ClickHouse Pod 中运行 `rm -rf /var/lib/clickhouse/backups/move`。
:::

:::details pg_restore 因某些对象已存在而停止
OneUptime 在恢复之前已经在 chart 的数据库上启动过，并创建了它的表。在新安装上（其数据库中还没有你的任何数据），删除该数据库，重新创建它，然后重新恢复：

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -v ON_ERROR_STOP=1 -c 'DROP DATABASE "oneuptimedb"' -c 'CREATE DATABASE "oneuptimedb"'
```
:::

:::details OneUptime 无法启动：ENCRYPTION_SECRET 不是正确的密钥
新安装的 `ENCRYPTION_SECRET` 与加密你的数据时所用的不同。请按照[当 ENCRYPTION_SECRET 与数据库不匹配时](/docs/self-hosted/secrets#当-encryption_secret-与数据库不匹配时)中的说明设置旧密钥，然后再次启动 OneUptime。
:::

## 后续步骤

:::cards
- [备份](/docs/installation/backups): 企业版的计划备份，它们也能迁移一个安装。
- [Kubernetes 和 Helm](/docs/installation/kubernetes): 在你自己的集群上运行 OneUptime。
- [密钥](/docs/self-hosted/secrets): 安装的每个密钥，以及更改它会破坏什么。
:::
