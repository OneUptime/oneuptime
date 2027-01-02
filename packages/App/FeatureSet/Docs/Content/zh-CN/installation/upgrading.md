# 升级

将自托管的 OneUptime 安装（使用 Docker Compose，或使用 Kubernetes 和 Helm）升级到更新的版本。请按照下面的步骤操作，并阅读从你正在运行的版本到目标版本之间每个主要版本的说明。

:::cards
- [如何升级](#如何升级): 适用于 Docker Compose 和 Kubernetes 的步骤。
- [各版本的说明](#查找你的版本的说明): 每个主要版本需要你做什么，一目了然。
- [Community Edition 与 Enterprise Edition 镜像](#community-edition-与-enterprise-edition-镜像): 从 14 起应运行哪个镜像。
- [从 OneUptime 18 → 19 升级](#从-oneuptime-18-19-升级): 最新的主要版本。
:::

## 如何升级

遵守三条规则，升级就是安全的：

- **一次只升级一个主要版本**（例如 6 → 7 → 8）。不要跳过任何主要版本。
- **次要版本和补丁版本可以随意跳过**（例如 8.1 → 8.4），只要遵循它们的发行说明即可。
- **每次升级前都要备份**，并[确认你能够恢复它](/docs/installation/disaster-recovery#演练恢复)。

```mermaid title="一次一个主要版本"
flowchart TB
    Find["查看你的版本"] --> Backup["备份数据"]
    Backup --> Read["阅读下一个版本的<br/>说明"]
    Read --> Upgrade["升级到<br/>该版本"]
    Upgrade --> Check["检查新版本"]
    Check --> Target{"已到达<br/>目标版本？"}
    Target -->|否| Backup
    Target -->|是| Done["完成"]
```

:::steps
### 查看当前版本

以主管理员身份打开管理员仪表板页眉中的版本标签：**此安装** 显示你正在运行的版本。实例也会在 `/version` 上报告它：

```bash
curl http://localhost/version
```

将 `http://localhost` 替换为你的实例地址。响应是 JSON，例如 `{"version":"14.0.22","commit":"..."}`。

### 备份数据

备份 PostgreSQL；如果你需要 ClickHouse 中的遥测数据，也备份 ClickHouse。使用 Docker Compose 时，请参阅 [备份与恢复](/docs/installation/docker-compose#备份与恢复)。在 Kubernetes 上，请使用你的卷快照或 chart 的 CloudNativePG 备份。

### 阅读下一个主要版本的说明

说明在 [下表](#查找你的版本的说明) 中。升级前请先完成说明中要求的事项：有些步骤（例如重命名 Helm 值）必须先做。

次要版本也会带有破坏性变更：[版本之间的破坏性变更](#版本之间的破坏性变更)说明了 OneUptime 在哪里列出你运行的版本与你要升级到的版本之间的破坏性变更。

### 运行升级

:::tabs
@tab Docker Compose
```bash
git checkout release
npm run update
```
`npm run update` 会把新设置添加到你的 `config.env` 中而不更改你已有的设置，每个新设置都放在 `config.example.env` 中解释它的那条注释下方，并打印它们的名称。它会拉取新镜像并启动新版本。在新版本就绪之前，正在运行的版本会继续提供服务。在检查了正在运行的版本之后，它还会更新此文件夹中的文件：如果这次更新会跳过某个主要版本，它会在做出任何更改之前停止，并依次打印每个主要版本的命令。拉取失败时，它会在 Docker 的错误下方说明这一点：原来运行的版本仍在运行，而此文件夹中的文件和 `config.env` 已经是新版本的了。等 Docker 能够拉取镜像后，再次运行 `npm run update`。在 18.1.0 之前的版本上，`npm run update` 不检查是否跳过了主要版本（而在 14.0.89 之前，它会运行 `git pull` 并启动最新版本，但不合并 `config.env`），因此请先运行 `git pull`，以便使用新版本的检查，并且一次只升级一个主要版本。
@tab Kubernetes
```bash
helm repo update
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
请使用你自己的发布名称和 values 文件。chart 会在新 Pod 处理流量之前，在一个单独的 Job 中运行数据库迁移。`helm upgrade` 会拒绝跳过主要版本的升级，迁移 Job 也会拒绝：请用 `--version` 依次升级到每个主要版本的最新 chart。如果仍要跳过，请先准备一份你已确认能够恢复的备份，并只为那一次升级设置 `migrate.allowMajorSkip: true`。
:::

### 检查新版本

使用 Docker Compose 时，`npm run update` 以 **OneUptime is up!** 结束。在 Kubernetes 上，请等待每个 Pod 都处于 `Running` 并就绪：

```bash
kubectl get pods -n <namespace>
```

然后像第一步那样再次检查你的版本。如果还没有到达目标版本，请回到 [备份数据](#备份数据)，继续下一个主要版本。

如果之后又运行了较旧的版本（回滚，或 `config.env` 中留下了旧的 `APP_TAG`），**管理员仪表板 → OneUptime 健康状况** 会显示数据库已被较新的版本迁移：较旧版本不认识多少个迁移，以及在较新版本有记录时，哪个版本从何时起运行过。如果发行说明说该回滚是安全的，则无需任何操作。否则，请再次运行较新的版本，或恢复你在升级前做的备份。
:::

### 再次运行迁移

新版本通过迁移让你的数据库保持最新。当某个迁移失败或迁移没有完成时，**管理员仪表板 → OneUptime 健康状况** 会说明这一点，并给出错误。修复错误指出的问题，然后再次运行迁移：

:::tabs
@tab Docker Compose
`npm start` 会在新版本启动之前运行迁移。如果有迁移失败，它会显示错误并停止，之前运行的版本会继续提供服务：修复错误指出的问题，然后再次运行 `npm start`。如果之前没有任何版本在响应，应用会在启动时运行迁移。读取它的日志，然后重启 OneUptime：
```bash
npm run logs -- app
npm stop
npm start
```
@tab Kubernetes
迁移由 chart 的一个 Job 运行，每次 `helm upgrade` 运行一次，因此重启 Pod 不会再次运行它们。读取该 Job 的日志，删除该 Job，然后使用该发布正在运行的 values 和 chart 版本再次升级它：
```bash
kubectl logs -n <namespace> -l app=<release>-migrate --prefix --tail=-1
kubectl delete job -n <namespace> -l app=<release>-migrate
helm upgrade <release> oneuptime/oneuptime -n <namespace> --version <chart version> --reset-then-reuse-values
```
`helm list -n <namespace>` 会显示该发布及其 chart，例如版本 `18.4.0` 对应 `oneuptime-18.4.0`。在 Argo CD 下，删除该 Job 并同步。设置了 `migrate.enabled: false` 时，Pod 会在启动时运行迁移：请改为重启它们。
:::

### 用一条命令升级

在 Docker Compose 上，`npm run upgrade` 会一步一步地运行整个升级，在第一个失败的步骤处停下，并说明它让哪些内容保持原样：

1. **在做出任何更改之前，它会先检查**：正在运行的版本和要升级到的版本、是否跳过了主要版本、磁盘上是否有容纳新镜像的空间、两个版本之间的破坏性变更（在终端中，它会询问是否继续），以及 `npm run doctor`。`npm run doctor` 指出需要修复的每一项都会使升级停止，并指明是哪一项。要带着它发现的问题升级，请运行 `ONEUPTIME_UPGRADE_ACCEPT_FINDINGS=true npm run upgrade`。它还会说明新版本将应用多少个数据库迁移。
2. **它会备份 PostgreSQL**：如果设置了 Enterprise Edition 的备份，就由正在运行的应用进行备份，如[升级前的备份](#升级前的备份)所述；否则运行 `npm run backup`。`ONEUPTIME_SKIP_BACKUP=true` 会跳过备份。
3. **它会把此文件夹迁移到新版本**，与 `npm run update` 的做法相同，并拉取新镜像，或从 `ONEUPTIME_UPDATE_BUNDLE` 指定的发布包中加载它们。
4. **它会应用新版本的迁移**，迁移在单独的容器中运行，同时正在运行的版本仍继续提供服务，状态页也照常可用。
5. **它会在正在运行的版本旁边启动新版本。** 新版本就绪后会接管服务，旧版本随后停止，然后 `npm start` 会检查启动了什么。其间 Docker 替换 ingress 时，OneUptime 约有两秒钟不响应。如果新版本未能就绪，旧版本会继续提供服务，升级会停止并说明原因。
6. **它会再次运行 `npm run doctor`**，说明自升级以来新出现和已消失的问题，以及在新版本带来需要修复的问题时如何回退（`npm run rollback`）。

```bash
npm run upgrade
```

`npm run update`，以及先 `docker compose pull` 再 `npm start`，仍然可用，并以同样的方式启动新版本。第二个应用需要 512 MB 空闲内存，持续约一分钟。如果空闲内存不足，`npm start` 会说明这一点，旧版本会先停止，在新版本就绪之前 OneUptime 不会响应。

### 升级报告

每次升级，无论以哪种方式运行，都会在新版本启动 15 分钟后在 **管理员仪表板 → OneUptime 健康状况 → 健康日志** 中留下一份报告。它给出升级前的版本和升级后的版本，以及升级用了多长时间：从升级前的备份或迁移开始，到新版本启动为止。它列出新版本应用的数据库迁移，以及自升级以来 OneUptime 健康状况中新出现或已消失的发现。主管理员也会通过电子邮件收到它。回退到较旧的版本同样会留下一份报告。

### 查找你的版本的说明

| 升级 | 你需要做什么 |
| --- | --- |
| [18 → 19](#从-oneuptime-18-19-升级) | 在检查合成监视器的自有探测器旁启动一个 browser runner，确认你的 connection pooler 会保留 prepared statement，更改 Kubernetes 备份用来报告的命令，并按新名称放行你的探测器。让探测器的用户能读取你给它的文件。将每日摄取预算与“遥测用量”进行比较。 |
| [17 → 18](#从-oneuptime-17-18-升级) | 让为你网络内的应用运行合成监视器的探测器能够访问私有地址。修改表示地址未经验证的 OpenID Connect 提供商。为写入运行手册、代码存储库、Runner 或项目机密的 API 密钥、Terraform 配置和工作流授予这些写入现在所需的权限。 |
| [16 → 17](#从-oneuptime-16-17-升级) | 在 API 脚本中，用移动请求来移动一行，而不是写入它的 `order`；要在列表中间添加一行，先创建它，再移动它。Terraform 和 OpenTofu 无需任何更改。 |
| [15 → 16](#从-oneuptime-15-16-升级) | 将 Terraform 提供程序与服务器一起升级，并从 API 读取中去掉 16 不再提供的 SCIM Bearer 令牌、Webhook 地址和 SNMP 凭据。更新你的 Runner。尽快替换每台 15 的服务器，并且只在一天之内回滚。 |
| [14 → 15](#从-oneuptime-14-15-升级) | 如果你在管理员仪表板上查看主 API 密钥，请先复制它。将 Terraform 提供程序与服务器一起升级，并从 API 读取中去掉 15 不再提供的凭据。位于代理之后时，让代理能够访问你的身份提供商、日历、MCP 服务器和备份存储。检查接收纯文本的入站请求监视器。尽快替换每台 14 的服务器。 |
| [13 → 14](#从-oneuptime-13-14-升级) | 选择一个版本。设置了 `IS_ENTERPRISE_EDITION=true` 的 Docker Compose 安装改用 `APP_TAG=enterprise-release`。在 Enterprise Edition 上激活许可证。重新保存 IPv6 的 Ping、Port 和 SSL 监视器。AI 代码修复改由全局 Runner 运行：保持它开启，在 Helm 上把 `runner.keda` 移到 `globalRunner.keda`。 |
| [12 → 13](#从-oneuptime-12-13-升级) | 通常不需要做什么：Redis 换成 Valkey，旧的设置名称仍然有效。手动运行 Docker Compose？请添加 `--remove-orphans`。使用自己的缓存？请阅读 [如果你运行自己的缓存](#如果你运行自己的缓存)。 |
| [11 → 12](#从-oneuptime-11-12-升级) | 将 Runbook Agent 重新部署为 Runner。使用 Docker Compose 时设置 `ONEUPTIME_RUNNER_KEY`。使用 Helm 时将 `aiAgent:` 重命名为 `runner:`。重新授予 API 密钥曾直接拥有的 Runner 权限。 |
| [10 → 11](#从-oneuptime-10-11-升级) | SCIM 和团队合规设置需要 Enterprise Edition。要保留遥测历史，请在升级前重命名旧的 ClickHouse 表。 |
| [9 → 10](#从-oneuptime-9-10-升级) | 无。 |
| [8 → 9](#从-oneuptime-8-9-升级) | 使用 Helm 时，从你的 values 中移除 `oneuptimeIngress` 覆盖。 |
| [7 → 8](#从-oneuptime-7-8-升级) | 使用 Helm 时，改用 Postgres、Redis 和 ClickHouse 的新 values 结构。请先备份。 |

### 版本之间的破坏性变更

不只是主要版本，次要版本也可能带有破坏性变更。每个版本的发行说明都会在 Breaking changes 下列出它们，每个标题都会说明该怎么做。升级之前，请阅读你运行的版本与你要升级到的版本之间的破坏性变更。OneUptime 会列出它们，最新的版本在前：

| 位置 | 时机 | 来源 |
| --- | --- | --- |
| `npm run update` | 在它备份任何内容、拉取镜像或移动此文件夹中的文件之前。在终端中，它会询问是否继续，输入 `n` 会让它停止，不做任何更改。没有人在终端前时，它会继续。 | 它要更新到的版本随附的列表 |
| 管理员仪表板中的版本标签和 OneUptime 健康状况 | 有更新的版本发布时 | GitHub 上每个版本的发行说明，由每日的[更新检查](/docs/self-hosted/update-checks)读取 |

`npm run update` 不需要能访问 GitHub。使用 Helm 升级，或从不会打印此列表的版本更新时，请在 [GitHub](https://github.com/OneUptime/oneuptime/releases) 上阅读中间每个版本的发行说明。

### 默认值已更改的设置

你的 `config.env` 最初是 `config.example.env` 的副本，因此它保存的是你安装的那个版本的默认值。当后来的版本有意更改某个默认值时，`npm run update` 会保留你设置的值，并按此表处理仍为旧默认值的设置：设置新的默认值；或者在新的默认值会改变 OneUptime 的行为时，说明这一点并保留该设置。无论哪种情况，它都会打印该设置、它的旧值和新值以及原因。它会在它更改的设置上方写一条注释说明这一点，并且只更改该设置一次。它从不更改任何版本都未随附过的值。`npm run doctor` 会列出仍为旧默认值的每个设置。

| 设置 | 旧默认值 | 新默认值 | 原因 | `npm run update` 的处理 |
| --- | --- | --- | --- | --- |
| `TELEMETRY_WAIT_FOR_ASYNC_INSERT` | `false`，直到 18.0.0 | `true` | ClickHouse 在存储遥测、审计日志条目和指标之后才确认它们，因此被它拒绝的写入会重试，而不会丢失。 | 设置新的默认值 |
| `LOG_LEVEL` | `ERROR`，直到 18.4.0 | `INFO` | OneUptime 的警告也会写入它的日志，例如它无法存储的遥测。 | 设置新的默认值 |
| `VAPID_SUBJECT` | `mailto:support@oneuptime.com`，直到 18.4.0 | 空 | 为空时，投递浏览器通知的推送服务会得到你服务器自己的地址（`https://` 加上 `HOST`），用来联系你。 | 设置新的默认值 |
| `DATABASE_BACKUP_PASSWORD`、`DATABASE_RESTORE_PASSWORD` | `${DATABASE_PASSWORD}`，直到 18.0.0 | 空 | 为空时，`backup.sh` 和 `restore.sh` 使用 `DATABASE_PASSWORD`。 | 设置新的默认值 |
| `SESSION_REPLAY_ENABLED_BY_DEFAULT` | `true`，直到 18.0.0 | `false` | 在你开启会话回放之前，它对每个项目都是关闭的，因此录制内容不会先把 ClickHouse 的磁盘填满。 | 说明这一点，并保留它 |
| `DATABASE_BACKUP_DIRECTORY`、`DATABASE_RESTORE_DIRECTORY` | `/Backups`，直到 18.0.0 | `./Backups` | `./Backups` 是 `config.env` 旁边的 `Backups` 文件夹；除非服务器根目录下存在 `/Backups` 文件夹，否则 `/Backups` 指的也是它。 | 说明这一点，并保留它们 |
| `DATABASE_RESTORE_FILENAME` | `db-31.backup`，直到 18.4.0 | 空 | 为空时，`npm run restore` 会恢复最新的备份，并在询问之前显示它的创建时间。 | 设置新的默认值 |
| `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`、`GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` | `4` 和 `1610612736`，直到 18.4.0 | 空 | `probe-1` 会按照它的内存上限调整其合成检查；在内存少于 16 GB 的服务器上，当这两项都为空时，`npm start` 会为它设置该上限。 | 说明这一点，并保留它们 |
| `GLOBAL_PROBE_2_SYNTHETIC_MONITOR_MAX_CONCURRENCY` | `4`，直到 18.4.0 | 空 | `probe-2` 会按照你为它设置的内存上限调整其合成检查，没有设置上限时则像以前一样运行。 | 设置新的默认值 |
| `DATABASE_SSL_REJECT_UNAUTHORIZED` | `false`，直到 18.4.0 | `true` | 通过 TLS 连接时，OneUptime 只接受由 `DATABASE_SSL_CA` 中的 CA 或公共 CA 为 `DATABASE_HOST` 签发的证书。 | 设置新的默认值；但如果 `config.env` 开启了到 PostgreSQL 的 TLS，则说明这一点，并保留它 |
| `VALKEY_HOST`，或其旧名称 `REDIS_HOST` | `valkey`，直到 18.7.6，或 `redis`，直到 12.0.34 | 空 | 留空时，缓存和 pub/sub 在单个节点的进程内运行，不需要 Valkey 容器；若要用多个副本实现高可用，请设置 `COMPOSE_PROFILES=ha` 和 `VALKEY_HOST=valkey`。 | 设置新的默认值；但如果 `config.env` 运行会启动 Valkey 的高可用或扩展 Compose 配置，或指明了另一台服务器上共用它的层（`ONEUPTIME_TIERS_ON_OTHER_HOSTS`），则说明这一点，并保留它。当 19.0.0 之前的版本正在运行时，在该次更新中说明这一点，并保留它，因为该版本排队的任务就在那个 Valkey 中 |

独立快速开始没有 `npm run update`：[它的更新](/docs/installation/docker-compose#更新快速开始)会重新下载它的文件，对于其 `.env` 中没有写明的每个设置，都会带来新的默认值，而且事先不作任何提示。因此，如果某个快速开始的 `.env` 让它通过 TLS 连接你自己的 PostgreSQL，那么一旦它运行 18.4.0 之后的版本，OneUptime 就会检查数据库的证书，证书未通过检查时就不会连接。更新之前，请把签发该证书的 CA 写入 `.env` 中的 `DATABASE_SSL_CA`（由公共 CA 签发的除外），或者在那里设置 `DATABASE_SSL_REJECT_UNAUTHORIZED=false`，像以前一样不检查证书就连接。

要保留某个旧默认值，请在 `config.env` 的 `ONEUPTIME_KEEP_OLD_DEFAULTS` 中写上它的设置名，多个设置之间用逗号分隔，例如 `ONEUPTIME_KEEP_OLD_DEFAULTS=SESSION_REPLAY_ENABLED_BY_DEFAULT,LOG_LEVEL`；或者把它设为 `true` 以保留所有旧默认值。之后 `npm run update` 会保留这些设置，`npm run doctor` 也不再列出它们。要只在某一次更新中保留所有旧默认值，请运行 `ONEUPTIME_KEEP_OLD_DEFAULTS=true npm run update`。

只要 OneUptime 在 `TELEMETRY_WAIT_FOR_ASYNC_INSERT` 设为 `false` 的情况下运行，无论这是否是有意保留的，OneUptime 健康状况都会发出警告。在 Kubernetes 上，chart 的默认值适用于你的 values 文件中没有写明的内容，但从 18.1.0 之前的 chart 复制而来的 values 文件包含 `telemetryWaitForAsyncInsert: false`：请把它设为 `true` 或删除它，然后运行 `helm upgrade`。

### 数据存储的版本

除非你把 OneUptime 指向你自己的数据存储，否则它会运行自己的 PostgreSQL、ClickHouse 和 Valkey。当某个版本把其中之一更换到另一个版本时，它的发行说明顶部会说明这一点，并给出旧版本和新版本。这些镜像是 `postgres`（使用 CloudNativePG 时为 `ghcr.io/cloudnative-pg/postgresql`）、`clickhouse/clickhouse-server`，以及在 13.0.0 中取代了 `redis` 的 `valkey/valkey`。以下版本更换过其中之一：

| 版本 | 数据存储 | 安装方式 | 原版本 | 新版本 |
| --- | --- | --- | --- | --- |
| 19.1.0 | ClickHouse | Docker Compose 和 Helm | `26.7.38.18` | `26.8.80.15` |
| 18.1.0 | PostgreSQL | Helm | `latest` | `15` |
| 18.1.0 | PostgreSQL | Helm（使用 CloudNativePG） | `latest` | `17` |
| 17.1.0 | ClickHouse | Docker Compose 和 Helm | `26.7` | `26.7.38.18` |
| 13.0.0 | Valkey | Docker Compose | `redis:7.0.12` | `valkey/valkey:9.1-alpine` |
| 13.0.0 | Valkey | Helm | `redis:alpine` | `valkey/valkey:9.1-alpine` |
| 11.6.1 | ClickHouse | Docker Compose | `25.7` | `26.7` |
| 11.6.1 | ClickHouse | Helm | `latest` | `26.7` |
| 11.0.2 | Redis | Helm | `redis:latest` | `redis:alpine` |
| 8.0.5438 | ClickHouse | Docker Compose | `23.7` | `25.7` |
| 8.0.5124 | PostgreSQL、ClickHouse 和 Redis | Helm | Bitnami 的 chart | `latest` |
| 7.0.738 | PostgreSQL | Docker Compose | `latest` | `15` |
| 7.0.452 | ClickHouse | Docker Compose | `23.2` | `23.7` |
| 7.0.452 | Redis | Docker Compose | `redis:7.0.3` | `redis:7.0.12` |

在 Helm 上，Altinity operator 的 ClickHouse 与 chart 自带的 ClickHouse 一起更换版本：从引入它的 10.5.36 起直到 11.6.1，它运行的都是 `latest`。CloudNativePG 同样是在 10.5.36 引入的，版本为 `latest`。

更换版本对升级以及回滚意味着什么：

- PostgreSQL 不会在另一个主要版本（无论更旧还是更新）生成的数据上启动。更换它的主要版本需要转储和恢复，没有任何版本会替你完成，因此跨越这样的更换回滚，需要使用更换之前的备份。Docker Compose 从 7.0.738 起一直运行 15。
- ClickHouse 能读取较旧的 ClickHouse 写入的内容，但较旧的 ClickHouse 可能无法读取较新的 ClickHouse 写入的内容。跨越一次到较新版本的更换回滚（例如从 11.6.1 回滚到它之前的版本），可能需要使用升级前的 ClickHouse 备份。从 `26.7.38.18` 回滚到 `26.7` 仍在同一个版本之内；从 `26.8.80.15` 回滚到 `26.7.38.18` 也可行：较旧的版本能读取较新的版本写入的全部内容。
- Valkey 保存的是缓存的值，在 19.0.0 之前的版本中还有任务队列，而不是记录，它在引擎更换时会以空数据启动，如[从 OneUptime 12 → 13 升级](#从-oneuptime-12-13-升级)所述。回滚到较旧的引擎只会丢失它保存的任务，仅此而已。

`npm run rollback` 和 `helm rollback` 会把数据存储的镜像与其余部分一起回滚，因此跨越表中某一行回滚时，会在较新镜像留下的数据上启动较旧的镜像。

#### 18.1.0 之前 Helm 上的 PostgreSQL

在 18.1.0 之前，chart 运行的是 `postgres:latest`，使用 CloudNativePG 时则是 `ghcr.io/cloudnative-pg/postgresql:latest`，因此一个安装的数据采用的是该安装开始时最新的 PostgreSQL 的格式：对于从 8.0.5124 或更高版本开始的安装，是 17 或更新的版本。18.1.0 指定的是 15，使用 CloudNativePG 时是 17，而 PostgreSQL 不会在更新的主要版本生成的数据上启动。在把运行 `latest` 的安装升级到 18.1.0 或更高版本之前，请读取其数据的主要版本：

```bash
kubectl exec -n <namespace> my-oneuptime-postgresql-0 -c postgresql -- cat /var/lib/postgresql/data/data/PG_VERSION
```

如果它不是 `15`，请在你的 values 文件中保留该版本，例如：

```yaml
postgresql:
  image:
    tag: "17"
```

如果你已经先升级了，PostgreSQL Pod 会在 PostgreSQL 启动之前停在 `Init:Error`，而 `kubectl logs -n <namespace> my-oneuptime-postgresql-0 -c check-data-version` 会指出要设置的标签：设置它，然后再次运行 `helm upgrade`。数据不会有任何变化。

使用 CloudNativePG 时，在集群主节点上的 `psql` 中运行 `SHOW server_version;` 可以查看版本，并用 `postgresOperator.cnpg.imageName` 保留它，例如 `ghcr.io/cloudnative-pg/postgresql:18`：`helm upgrade` 会拒绝更旧的版本，指出应保留的镜像，并且不做任何更改。

#### 你自己的数据存储

外部的 PostgreSQL、ClickHouse 或 Valkey，即 OneUptime 连接的、而不是它自己运行的数据存储（在 Helm 上为 `externalPostgres`、`externalClickhouse` 和 `externalValkey`），不会随 OneUptime 一起更换版本。请运行表中最新几行指定的版本：PostgreSQL 15 或更新版本、ClickHouse `26.8.80.15` 或更高的 26.8 版本，以及 Valkey 9.1，或者按[如果你运行自己的缓存](#如果你运行自己的缓存)所述使用 Redis 或托管缓存。当某次升级更换了自带的数据存储时，请在升级之前更换你自己的。

#### 支持的版本

对于 OneUptime 自己的数据存储和你自己的数据存储，OneUptime 健康状况都会把每个数据存储报告的版本与 OneUptime 支持运行的版本进行比较：

| 数据存储 | OneUptime 支持的最旧版本 | 经过测试的最新版本 | 新安装运行的版本 |
| --- | --- | --- | --- |
| PostgreSQL | 15 | 17 | 17 |
| ClickHouse | 26.7 | 26.8 | 26.8 |
| Valkey | 7.2 | 9.1 | 9.1 |

- 比最旧版本还旧的版本是需要修复的问题：OneUptime 健康状况会指出它，以及 OneUptime 支持的最旧版本。
- 从某个版本生命周期结束（即其项目停止修复它的那一天）之前六个月起，OneUptime 健康状况会发出警告，并给出那一天以及应更换到的版本；过了那一天也会继续警告。按照 [PostgreSQL 的版本策略](https://www.postgresql.org/support/versioning/)，PostgreSQL 15 的生命周期于 2027 年 11 月 11 日结束，16 于 2028 年 11 月 9 日结束，17 于 2029 年 11 月 8 日结束。ClickHouse 已于 2026 年 10 月 24 日停止修复 26.7：[它的安全策略](https://github.com/ClickHouse/ClickHouse/blob/master/SECURITY.md)列出了它仍在修复的版本。
- 比经过测试的最新版本还新的版本值得了解，但无需修复：就目前所知，OneUptime 可以在它上面运行。

代替 Valkey 的 Redis 或托管缓存不会报告 Valkey 版本，OneUptime 健康状况也不会对此作出任何说明。

要把 PostgreSQL 升级到更新的主要版本（这需要转储和恢复）：

- 在 Docker Compose 上，`npm run upgrade-postgres` 会把 OneUptime 自己的 PostgreSQL 从 15 升级到 17，并保留旧数据，如[将 PostgreSQL 升级到更新的主要版本](/docs/installation/docker-compose#将-postgresql-升级到更新的主要版本)所述。新安装从一开始就运行 17：`npm start` 会在 PostgreSQL 首次启动之前在 `config.env` 中设置 `POSTGRES_VERSION=17`。
- 在 Kubernetes 上，对于已有数据的安装，chart 自带的 PostgreSQL 会保持在 15，因为 PostgreSQL 17 无法在这些数据上启动。使用 `postgresOperator.cnpg.migrateFrom: standalone` 把它转到运行 17 的 CloudNativePG 时，会通过转储和恢复来复制数据，因此也可以跨越主要版本，如 [chart 的指南](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md)所述。新安装可以在首次启动之前设置 `postgresql.image.tag: "17"`。
- 你自己的 PostgreSQL 按其提供商的说明升级。请先备份。

要把你自己的 ClickHouse 从 26.7 升级到 26.8，请先备份，然后在 26.7 留下的数据上启动 26.8，副本逐个升级。这不需要转储和恢复；如果必须回滚，26.7 可以在这些数据上重新启动。

### 发布通道

OneUptime 发布频繁，次要版本也可能带有破坏性变更。请选择你的安装要跟随的通道：

| 通道 | 运行的版本 | Docker Compose | Kubernetes |
| --- | --- | --- | --- |
| `release` | 每个版本，一发布就运行。这是默认通道。 | `APP_TAG=release`，或 `enterprise-release` | 最新的 chart |
| `stable` | 已发布一周且没有修复版本的最新版本。更新更少，每一次都经过验证。 | `APP_TAG=stable`，或 `enterprise-stable` | 最新稳定版本的 chart，并设置 `updateCheck.channel: stable` |

稳定通道每天一次移动到已发布 7 天、且其主要版本和次要版本没有修复版本的最新版本。它从不跳过主要版本，并且只有在本页上该主要版本的说明写明你需要为它做什么之后，才会移动到新的主要版本。之后，该版本在 [GitHub](https://github.com/OneUptime/oneuptime/releases) 上的发行说明会以“Stable channel”开头，`stable` 分支以及镜像的 `stable` 和 `enterprise-stable` 标签会指向它。`release` 始终是最新版本，而固定的版本（例如 `APP_TAG=18.3.0`）会保持不变。

- 在 Docker Compose 上，在 `config.env` 中设置 `APP_TAG=stable`，然后运行 `npm run update`。它会把此文件夹切换到 `stable` 分支，并从此跟随该分支，就像在 `APP_TAG=release` 时跟随 `release` 一样。如果正在运行的版本比最新的稳定版本还新，它会在做出任何更改之前停止：请把 `APP_TAG` 设为正在运行的版本，直到稳定通道超过它。
- 在 Kubernetes 上，使用 `helm upgrade my-oneuptime oneuptime/oneuptime --version <stable release> -f values.yaml` 升级到最新稳定版本的 chart（chart 的版本号就是该版本的版本号），并在你的 values 文件中设置 `updateCheck.channel: stable`。

在稳定通道上，[更新检查](/docs/self-hosted/update-checks)只提供稳定版本，版本标签和页脚的徽标会说明该安装跟随稳定通道。

### 回滚

回滚到升级前运行的版本只会让 OneUptime 的代码回退，而不会让它的数据回退。数据库迁移都不会反向运行：较旧的版本会在较新版本留下的数据库上运行，其中包含较新的架构以及升级以来写入的所有内容。架构迁移的编写方式保证了上一个主要版本的各个版本能在这些迁移生成的架构上继续运行，并且 `npm run rollback` 会在做出任何更改之前，读取自它要回滚到的版本以来的迁移。如果较旧的版本无法在较新的数据库上运行，请改为恢复你在升级前做的备份：自该备份以来写入的内容会丢失。有些主要版本的说明写明了跨越它们回滚还需要做什么，如[跨主要版本回滚](#跨主要版本回滚)所列。回滚还会把 PostgreSQL、ClickHouse 和 Valkey 回退到较旧版本的镜像：[数据存储的版本](#数据存储的版本)说明了其中哪些更换可以在相同的数据上回退。19.0.0 之前的版本不会继续所有进行中的工作：[回滚到 19.0.0 之前的版本](#回滚到-1900-之前的版本)说明了哪些会被留下。

| 安装方式 | 要运行的命令 | 保留的内容 | 何时改为恢复备份 |
| --- | --- | --- | --- |
| Docker Compose | `npm run rollback` | 数据库，包括较新的架构和升级以来写入的内容。包含你的值的 `config.env`，以及 ClickHouse 中的遥测。 | 当 `npm run rollback` 停止并指出较旧版本做的某个备份时，或者某个主要版本的说明要求这样做时：`ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback` |
| 使用 Helm 的 Kubernetes | `helm rollback my-oneuptime` | 数据库（保持较新版本的迁移 Job 留下的状态），以及每个持久卷。 | 当某个主要版本的说明要求这样做时：恢复你在升级前做的卷快照或 PostgreSQL 备份。 |
| 使用 Helm 和 CloudNativePG 的 Kubernetes | `helm rollback my-oneuptime` | CloudNativePG 集群及其数据：chart 从不删除它的 `Cluster`。 | 当某个主要版本的说明要求这样做时：CloudNativePG 会把卷快照恢复为一个从该快照启动的新集群（`bootstrap.recovery`）。 |

还不认识以下内容的版本会以不同的方式处理它们。请在回滚之前先处理好：

- **只针对一个值班排班的覆盖**，在 19.1.0 之前的版本中会适用于所有策略和所有值班排班：代班的人会收到不在岗者的全部呼叫，而被跳过且无人代班的人在覆盖结束前完全不会被呼叫。请在每个值班排班的 **覆盖** 中删除尚未结束的覆盖，仍然需要的请改为添加到策略上。
- **等待摘要的短信和电话** ：在通过 **值班 → 设置 → 短信和电话上限** 限制它们的项目中，19.1.0 之前的版本不会发送它们，因为那样的版本不认识摘要。请在回滚前半小时关闭该限制，这样就不会有内容仍在等待。
- **身份验证器应用的代码** ：19.1.0 运行一天之后，19.1.0 之前的版本就不再接受它们，因为从那时起，它们的密钥会加密存储。请在一天之内回滚。过了一天，使用这类代码登录的人要改用备用代码或安全密钥，或者由主管理员关闭其双因素身份验证，直到你再次升级。

#### 在 Docker Compose 上回滚

```bash
npm run rollback
```

`npm run rollback` 会回滚到当前版本之前运行的版本，该版本由 `npm start` 和 `npm run update` 记录。如果某次更新的版本未能启动，它会回滚到在此之前一直运行的版本。要回滚到其他版本，请指定它，例如 `ONEUPTIME_ROLLBACK_TO=17.3.0 npm run rollback`。它会检出该版本的标签，并把 `config.env` 中的 `APP_TAG` 设为该版本（在 Enterprise Edition 上带有 `enterprise-` 前缀），然后拉取该版本的镜像，并用该版本自己的 compose 文件启动它们。在做出任何更改之前，它会读取自该版本以来的架构迁移：如果其中某个迁移删除或更改了该版本使用的内容，它不会做出任何更改，并会指出该版本做的最新备份。与 `npm run update` 一样，它在做出任何更改之前会检查拉取镜像所需的条件，`ONEUPTIME_SKIP_PREFLIGHT=true npm run rollback` 会跳过这些检查。无法拉取较旧版本的镜像时，它会在 Docker 的错误下方说明这一点：原来运行的版本仍在运行，而此文件夹中的文件和 `config.env` 已经是较旧版本的了。等 Docker 能够拉取镜像后，再次运行 `npm run rollback`；如果较旧版本没有 `npm run rollback`，则运行 `npm start`。

要在较旧版本做的某个备份上回滚，请指定该备份：

```bash
ONEUPTIME_ROLLBACK_RESTORE=db-2026-12-01T0215Z-v17.3.0.backup npm run rollback
```

备份的名称以创建它的版本结尾，`npm run restore` 会在恢复之前显示该版本。`npm run rollback` 会用 `restore.sh --rollback` 以该备份替换数据库：它会先保存被替换的数据库，并保持备份中的架构不变，然后在其上启动创建该备份的版本。自该备份以来写入的内容会丢失。如果那时无法拉取该版本的镜像，OneUptime 会如 `npm run rollback` 所说，停在该备份上：等 Docker 能够拉取镜像后，`npm start` 会在其上启动该版本。

`npm run rollback` 最多只能回滚到 14.0.94。要回滚到更旧的版本，请检出它的标签，把 `APP_TAG` 设为该版本，然后运行 `npm run pull` 和 `npm start`。

`APP_TAG` 会停留在你回滚到的版本，因此 `npm run update` 会让 OneUptime 留在该版本，而 `ONEUPTIME_UPDATE_TO=<version> npm run update` 会把它移到另一个版本。要重新跟随最新版本，请把 `APP_TAG` 改回 `release`（在 Enterprise Edition 上为 `enterprise-release`），然后更新：

```bash
git checkout release
node ./Scripts/Install/ReplaceValueInConfig.js APP_TAG release
npm run update
```

#### 在 Kubernetes 上回滚

```bash
helm rollback my-oneuptime
```

`helm rollback` 会把 chart、你的 values 和镜像回退到上一个修订版本。`helm history my-oneuptime` 会列出各个修订版本，`helm rollback my-oneuptime <revision>` 会回滚到其中之一。只要 `image.tag` 指定的是一个版本（已发布的 chart 就是这样设置的），镜像就会回退：`release` 会跟随每个版本，因此 Pod 会再次拉取最新版本。数据库会保持较新版本的迁移 Job 留下的状态，较旧版本的 Pod 会在其上运行。

使用 CloudNativePG 时，`helm.sh/resource-policy: keep` 会让 chart 的 `Cluster` 及其卷在 `helm rollback` 和 `helm uninstall` 之后仍保留在原处。CloudNativePG 会把卷快照恢复为一个从该快照启动的新集群（`bootstrap.recovery`），如 chart 的 [PostgreSQL 说明](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#backups-cloudnativepg-volume-snapshots)所述。

#### 回滚到 19.0.0 之前的版本

19.0.0 之前的版本运行在 Node.js 上，不会去查看之后的版本存放稍后才到期的工作的地方。按计划运行的工作流、Runbook 计划、维护窗口、公告和提醒会继续。以下内容不会：

- **正在等待的工作流运行**，无论是停在 **暂停** 块上还是在等待批准，都不会再被唤醒。每个都会停留在 **正在等待**，并在到期 10 分钟后以 **错误** 结束，剩余的步骤不会执行。`npm run rollback` 会在回滚之前列出它们，**工作流 → 运行记录** 会显示各个项目自己的运行。请手动重新运行这些工作流。
- **切换前最后一分钟内的事件**，可能在声明后最多 6 分钟才呼叫值班人员。
- **按计划运行的工作流可能运行两次**：在 Kubernetes 上，两个版本的 Pod 同时运行的那一分钟里会出现这种情况。
- **升级以来创建或更改的工作流计划**，如果较旧的版本把队列放在单独的 Valkey 中（`VALKEY_QUEUE_HOST`），最多可能晚一小时开始。要让它准时开始，请在回滚之前删除该 Valkey 中的键 `queue:schedules-reconciled:*`。
- **正在进行的运行手册执行**不会被任何进程接手，每一个都会在其步骤的时间用完后以失败结束。请在回退之前让它们结束，或者手动重新运行这些运行手册。**运行手册 → 执行** 会列出它们。
- **ClickHouse 尚未接收的遥测数据**在 Docker Compose 中会留在 `telemetry-wal` 卷里，而旧版本不读取这个卷。请在 ClickHouse 有响应时回退：这样应用会在几秒内写入它所保存的内容。仍留在卷中的内容会在你再次升级后写入。
- **AI 代理为事件注册的 Webhook**，以及你在 **已获得的自主程度** 中所做的选择，较旧的版本并不知道。如果需要，请在那里重新注册并重新选择。再次更新后，它们会恢复。
- **升级以来收到的性能剖析数据**在 18.4.0 之前的版本中只显示少数函数：该版本不知道 OneUptime 对一个调用栈只存储一次，而不是随每份剖析数据存储。在那里，性能剖析监控得到的 **函数占比（%）** 会偏小，直到它的窗口里只剩更新的数据。其余的数据在再次更新后会恢复完整。

#### 升级前的备份

如果设置了 Enterprise Edition 的[备份](/docs/installation/backups)并开启了计划备份，需要运行数据库迁移的升级会先备份 PostgreSQL，在该备份成功之前不运行任何迁移。备份由正在运行的版本进行，因此 OneUptime 在此期间会继续提供服务。**设置 → 备份** 会把它列为 **升级之前**。当较旧的版本无法在较新的数据库上运行时，要恢复的就是这份备份：像恢复其他备份一样恢复它，此后写入的内容会丢失。无论它有多旧都会保留，直到下一次升级的备份成功为止。

没有迁移要运行的升级不会进行这种备份。如果备份失败、被取消，或未在 `DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES`（60）分钟内完成，则不会运行任何迁移，升级会因备份的错误而停止。要在不做这种备份的情况下升级一次（你的数据已用其他方式备份），请为那一次升级设置 `SKIP_PRE_UPGRADE_BACKUP=true`。

:::tabs
@tab Docker Compose
`npm run update` 会在做出任何更改之前让正在运行的应用进行这次备份，应用在此期间仍继续提供服务，它每 30 秒报告一次进度。新版本启动时会找到这份备份，并立即进行迁移。使用 `docker compose pull` 和 `npm start` 时，新版本的迁移会等待由正在运行的版本进行的备份。如果没有正在运行的版本，它们会等待三分钟，然后在没有备份的情况下继续，并说明这一点。
@tab Kubernetes
迁移 Job 会等待备份，备份由正在运行的版本的 Pod 进行。使用 `migrate.hook: true` 时，该 Job 是一个 pre-upgrade 钩子，因此 `helm upgrade` 也会等待备份：请为它设置足够长的 `--timeout`。如果你为该 Job 设置了 `activeDeadlineSeconds`，它会延长 `migrate.preUpgradeBackup.timeoutMinutes`（60）。`migrate.preUpgradeBackup.skip: true` 会在不做备份的情况下升级一次。
:::

#### 跨主要版本回滚

以下主要版本的说明写明了除上述内容之外，跨越它们回滚还需要做什么：

| 回滚 | 需要做什么 |
| --- | --- |
| 从 16 回滚到 15 | 在升级后一天之内回滚：之后，15 无法读取 16 加密的密钥和凭据。请参阅[你需要为 16 做什么](#你需要为-16-做什么)。 |
| 从 14 回滚到 13 | 请参阅[回滚到 13](#回滚到-13)。Kubernetes 代理 chart 用 `helm rollback` 回滚，在升级后一周之内，它的集群内 Runner 也会随之恢复：请参阅[Kubernetes 代理 chart：Kubernetes AI 代理](#kubernetes-代理-chartkubernetes-ai-代理)。 |
| 从 13 回滚到 12 | 在确定要留在 13 之前，保留旧的缓存 Secret 和 `REDIS_*` 设置。请参阅[回滚到 12](#回滚到-12)。 |
| 从 12 回滚到 11 | 恢复你在升级前做的备份。请参阅[从 OneUptime 11 → 12 升级](#从-oneuptime-11-12-升级)。 |
| 从 11 回滚到 10 | 如果你重命名过旧的 ClickHouse 表，请先把它们改回原名。请参阅[升级前，重命名旧表](#升级前重命名旧表)。 |

## Community Edition 与 Enterprise Edition 镜像

OneUptime 现在以两个镜像交付应用程序。**Community Edition** 是基于 Apache 2.0 许可证的开源版本，包含 SAML 和 OIDC 单点登录、全局 SSO 以及“Require SSO to sign in”。**Enterprise Edition** 增加了仓库 `ee/` 目录中的企业模块：SCIM、团队合规、审计日志，以及管理员仪表板的企业版 Health 仪表板。在此更改之前，两个版本运行相同的代码，由 `IS_ENTERPRISE_EDITION` 决定启用哪些功能。现在由镜像决定，Community 镜像中不包含 `ee/` 目录。

完整的功能对比、许可证详情以及切换版本时会发生什么，请参阅 [企业版](/docs/self-hosted/enterprise) 页面。

### 升级前要做什么

- **不使用 SCIM 的 Community Edition:** 无需操作。照常升级。
- **使用了自定义角色、IP 允许列表、状态页访问控制或隐藏了 Powered by OneUptime 的 Community Edition:** 自定义角色、IP 允许列表和状态页访问控制已移到 Enterprise Edition。已经设置的会继续生效，可以移除，但不能创建或更改。状态页会重新显示 Powered by OneUptime。要继续管理它们，请切换到 Enterprise 镜像。
- **使用 `image.type: enterprise-edition` 的 Helm:** 无需操作。chart 已经拉取 `enterprise-` 镜像，这些镜像现在包含企业模块。
- **使用 `IS_ENTERPRISE_EDITION=true` 的 Docker Compose:** 升级时在 `config.env` 中设置 `APP_TAG=enterprise-release`（或 `enterprise-<version>`），切换到 Enterprise 镜像。`APP_TAG=release` 是 Community 镜像，而 `IS_ENTERPRISE_EDITION=true` 不再开启任何功能。只要 `IS_ENTERPRISE_EDITION=true`，`npm run update` 就会替你完成这项更改（`release` 变为 `enterprise-release`，固定的 `13.0.7` 变为 `enterprise-13.0.7`），并输出它所做的更改。现在，当在 Community 镜像上设置了 `IS_ENTERPRISE_EDITION=true` 时，应用程序会 **拒绝启动**，而不是悄悄停止 SCIM 预配和审计日志记录。错误信息会说明要设置什么：要保留 Enterprise Edition，设置 `APP_TAG=enterprise-<version>`；要运行 Community Edition，设置 `IS_ENTERPRISE_EDITION=false`。
- **已配置 SCIM 的 Community 镜像:** 此次升级后 SCIM 预配会停止，包括取消预配。要继续使用，请切换到 Enterprise 镜像。否则，请在升级前阅读 [从 Enterprise 切换到 Community](/docs/self-hosted/enterprise#从-enterprise-切换到-community)。它说明了哪些功能会停止以及应先移除哪些人。要运行 Community Edition，还要设置 `IS_ENTERPRISE_EDITION=false`。单点登录不受影响：Community 镜像同样提供它。

你的配置永远不会被删除，无论朝哪个方向切换版本都不需要迁移。

### 升级后的许可证

Enterprise Edition 现在会检查自己的许可证：

- **有许可证密钥的安装** 会继续运行。它在启动时以及每天一次向 OneUptime 检查许可证。如果许可证过期，在 30 天的宽限期内一切照常运行，之后会发生与无许可证安装相同的情况。
- **没有许可证的安装**（例如只通过 `IS_ENTERPRISE_EDITION=true` 运行 Enterprise Edition 的安装）从首次启动此版本起获得 14 天的试用期。**如果你使用 SCIM 或审计日志记录，请在试用期结束前激活许可证。** 试用期结束后，SCIM 预配会停止，审计日志记录也会停止记录。企业配置也会变为只读，企业版 Health 仪表板会被锁定。单点登录不受影响。只要你激活许可证，一切都会立即恢复，无需重启。试用期用于评估：在生产环境中使用 Enterprise Edition 需要 OneUptime Enterprise 订阅。请参阅 [许可证过期或缺失时](/docs/self-hosted/enterprise#许可证过期或缺失时)。
- **与网络隔离的安装** 可以使用签名的许可证令牌而不是密钥来激活。请参阅 [离线激活](/docs/self-hosted/enterprise#离线激活与网络隔离的安装)。

### OneUptime Cloud 客户

对你来说没有任何变化。OneUptime Cloud 运行 Enterprise Edition，你能使用哪些功能仍由你的套餐决定：SSO、OIDC、SCIM 和团队合规从 Scale 套餐起提供，审计日志在 Enterprise 套餐中提供。Scale 套餐的项目现在可以看到以前显示升级提示的 SSO、OIDC、SCIM 和团队合规设置。

### API 和端点的变更

- `GET /api/global-config/license` 只向主管理员返回许可证密钥、许可证令牌、实例列表、实例 ID 和版本详情。其他调用方只获得版本和许可证状态。
- 自托管安装不再提供 `/api/enterprise-license/` 下的许可证服务器端点。只有 oneuptime.com 使用它们。
- SCIM 端点在 Enterprise Edition 上保持完全相同的路径，因此身份提供商的配置无需更改。在 Community Edition 上它们返回 `404`。在 Enterprise Edition 上，许可证过期期间（试用期或宽限期之后）它们会拒绝请求，一旦激活许可证就会再次响应。
- SSO 和 OIDC 端点（SAML 登录和 ACS URL、OIDC 重定向 URI，以及全局 SSO 端点）保持完全相同的路径，并且无论许可证处于什么状态，两个版本都会提供它们。

## 从 OneUptime 18 → 19 升级

OneUptime 19 用 Rust 而不是 Node.js 运行服务器、探测器、Runner、CLI 和代理，把后台作业保存在 PostgreSQL 中，并在单独的 `browser-runner` 容器中运行合成监视器的浏览器。请从 18 升级——如果你仍在使用 17，请先完成 17 → 18。

### 你需要为 19 做什么

1. **如果你自己运行的探测器会检查合成监视器，请在它旁边启动一个 `browser-runner`。** 从 19.0.0 起，探测器的镜像中没有浏览器：浏览器在第二个容器 `oneuptime/browser-runner` 中运行。Docker Compose 会在 `probe-1` 旁边启动一个，Helm chart 会在每个探测器的 Pod 中启动一个，因此这些情况无需任何操作。对于用 `docker run`、安装脚本，或你自己的 Compose 文件或 Deployment 启动的探测器，请按照[运行合成监视器](/docs/probe/custom-probe#运行合成监视器)操作。对于独立快速开始，请按 [Docker Compose](/docs/installation/docker-compose) 所述重新下载 `compose.quickstart.yml` 和 `compose.quickstart.seccomp.json`。没有任何探测器能够检查的合成监视器会在其页面上说明这一点，并通知其所有者一次。
2. **如果 PostgreSQL 前面有你自己的连接池，请确认它会保留 prepared statement。** 从 19.0.0 起，OneUptime 不会在不保留它们的事务模式连接池后面启动。PgBouncer 从 1.21 起，在 `max_prepared_statements` 大于 0 时会保留它们：其默认值从 1.24 起为 200，之前为 0。对于带连接池的端点，请向你的提供商确认同样的问题，或者让 `DATABASE_HOST`（在 Helm 上为 `externalPostgres.host`）直接指向 PostgreSQL 本身。`npm start` 会在替换正在运行的版本之前询问连接池；在 Kubernetes 上，在新的 Pod 连接成功之前，由旧的 Pod 提供服务。OneUptime 自带的 PgBouncer 会保留它们。如果你自己的连接池处于事务模式，还请把 `DATABASE_DIRECT_HOST` 和 `DATABASE_DIRECT_PORT`（在 Helm 上为 `externalPostgres.direct`）设置为 PostgreSQL 本身的地址：OneUptime 从那里得知新的后台任务，不设置的话，每个任务最多会晚 10 秒开始。
3. **如果 PostgreSQL、Valkey 或 ClickHouse 的证书使升级停止，请更改消息所指明的内容。** 与以前一样，OneUptime 会检查它通过 TLS 访问的数据存储的证书。只要它拒绝 PostgreSQL 的证书，它就不会启动；如果它拒绝的是 Valkey 或 ClickHouse 的证书，它会在没有它们的情况下继续运行。因此，`npm start` 和 `npm run update` 会在替换正在运行的版本之前询问每个数据存储；在 Kubernetes 上，迁移 Job 会停止，由旧的 Pod 提供服务。消息会说明哪里有问题，以及要更改哪个设置。证书在以下情况下会被接受：它是服务器证书，并且指明了 OneUptime 所连接的主机；它和签发它的 CA 都没有过期；CA 的设置中包含该 CA（带有表明它是 CA 的 `CA:TRUE` 标记）或证书本身。对于公共 CA，请将该设置留空。对于独立快速开始，请在启动新版本之前询问：

   ```bash
   docker compose -f compose.quickstart.yml pull app
   docker compose -f compose.quickstart.yml run --rm --no-deps -T app migrate --check-connection
   ```

   下面的命令为 `db.example.com` 生成一个会被接受的证书。把 `server.crt` 和 `server.key` 交给数据存储，并把 `server.crt` 放入 `DATABASE_SSL_CA`、`VALKEY_TLS_CA` 或 `CLICKHOUSE_TLS_CA`（在 Helm 上，放入该数据存储的 `ca` 值）：

   ```bash
   openssl req -x509 -newkey rsa:2048 -nodes -days 365 -subj "/CN=db.example.com" -addext "subjectAltName=DNS:db.example.com" -keyout server.key -out server.crt
   ```

   有三种情况不再被接受。这些设置不会读取 `BEGIN TRUSTED CERTIFICATE` 块中的 CA：请用 `openssl x509 -in old.pem -out new.pem` 重新写出它。如果 `DATABASE_HOST` 用 IP 地址指明 PostgreSQL，则用于 `localhost` 的证书无效：请生成一个指明该地址的证书，用 `IP:10.0.0.5` 代替上面的 `DNS:db.example.com`。只能为特定名称签名的 CA（`nameConstraints`）会受这些名称的约束，无论证书以何种方式指明数据存储：请生成一个可以为它签名的 CA。
4. **如果你的 Kubernetes 备份会把结果告诉 OneUptime，请在升级后立即更改它们所用的命令。** 从 19.0.0 起，镜像中没有 Node.js。在你的备份任务中，把 `node scripts/backup-check-in.js` 改为 `oneuptime backup-check-in`，后面的内容保持不变。在 Velero 的 hook 中，把 `node` 和 `/usr/src/app/scripts/backup-check-in.js` 改为 `/usr/local/bin/oneuptime` 和 `backup-check-in`。在更改之前，即使备份已经完成，备份任务也会失败，日志中会出现 `exec: "node": executable file not found in $PATH`。Velero 不会提示任何内容，7 天后 **服务器设置** 会把你的备份显示为已过期。Chart 对 CloudNativePG 备份的报告无需更改。请参见 [告诉 OneUptime 你的备份情况](/docs/installation/kubernetes#告诉-oneuptime-你的备份情况)。
5. **如果防火墙或机器人过滤器按名称放行你的探测器，请在升级前放行新名称。** 从 19.0.0 起，网站监视器和 API 监视器的检查携带的 `User-Agent` 是 `OneUptime-Probe/<version>`，例如 `OneUptime-Probe/19.0.0`。在 18.7 及之前，它是 `axios/<version>`。只认识旧名称的规则会在探测器更新后立即拒绝这些检查，即使网站正常运行，监视器也会变为离线。设置了自己的 `User-Agent` 标头的 API 监视器会继续发送该标头。
6. **如果你用自己的清单或 `docker run` 命令运行 OneUptime，并且缓存名为 `redis`，请在升级前设置 `VALKEY_HOST=redis`。** 在 18.7 及之前，如果 `VALKEY_HOST` 和 `REDIS_HOST` 都未设置，OneUptime 会到 `redis` 寻找它的缓存。从 19.0.0 起，这种情况下它会在没有这类缓存的情况下运行，每个副本只在自己内部保存计数器、锁和实时更新。使用 Docker Compose 和 Helm chart 时无需做任何事。
7. **如果你给探测器提供自己的文件，例如 Kerberos 票据或证书，请让用户 `65532` 可以读取它们。** 从 19.0.0 起，探测器以该用户运行。在 18.7 及之前，它以 root 运行，因此只有 root 能读取的文件现在对它是关闭的。请在升级探测器之前更改：在主机上，用 `sudo chown 65532 <file>` 即可。在 Kubernetes 中，Pod 的 `securityContext` 里的 `fsGroup: 65532` 会对 Secret 或 ConfigMap 的文件完成这件事，Helm chart 会设置它。

   如果某个监视器使用 Windows 集成身份验证登录 SQL Server，则在探测器拥有它可以读取的 keytab 或票据之前，其检查会失败，监视器会变为离线。请给探测器一个 keytab，并在 `KRB5_CLIENT_KTNAME` 中指明它，如 [SQL 查询监控](/docs/monitor/sql-monitor) 的 **Windows 集成身份验证** 所述：之后探测器会自行获取并续订票据。如果你自己续订票据，请以该用户执行，并在 `KRB5CCNAME` 中指明票据：探测器不再查看 root 的票据所在的 `/tmp/krb5cc_0`。现在只有探测器自己的镜像 `oneuptime/probe` 可以这样登录。Windows 上的探测器，或在该镜像之外运行的探测器，已无法这样做。这不需要 ODBC 驱动程序，因此请从其设置中去掉 `SQL_SERVER_ODBC_DRIVER`。

   如果你像 18.7 及之前的 Compose 文件那样用 `no-new-privileges` 启动探测器，请去掉它，或把 Docker 更新到 26 或更高版本：在 26 之前，带有该选项时 Docker 不会给 root 以外的用户执行 Ping 的权限。此时 Ping 监视器和 IP 监视器会改为尝试连接端口 80，而许多主机不会应答，网络发现扫描也找不到任何内容。[自定义探测器](/docs/probe/custom-probe) 的 **探测器执行 Ping 需要什么** 说明了还有什么可以给探测器这项权限。
8. **如果你设置了每日摄取预算，请在升级前将其与遥测用量进行比较。** 从 19.0.0 起，预算计算的是存储遥测数据的行，与 **遥测用量** 和计费相同。在 18.7 及之前，它计算的是到达的数据。在一个请求中，服务或主机的属性对其所有记录只出现一次；存储之后，每一行都会重复这些属性。因此，同样的遥测数据可能会被计为以前的许多倍，原本够用一天的预算可能到中午就用完。随后该信号会被拒绝，直到预算重置，而被拒绝的数据会丢失。Admin Dashboard 中的[遥测用量](/docs/telemetry/usage)一直计算的就是存储的数据：请从中找出每个信号数据量最大的一天，并在 **设置 → 服务器 → 摄取预算** 或项目自己的 **摄取预算** 页面上提高比它小的预算。摄取密钥、团队和标签的预算也以同样的方式计算。速率限制仍然计算到达的数据。
9. **如果你自己的仪表板或警报读取只有 Node.js 才有的指标，请更改它。** OneUptime 不再运行在 Node.js 上，因此从 19.0.0 起不再记录 `process.runtime.nodejs.memory.heap.used`、`process.runtime.nodejs.memory.heap.total`、`process.runtime.nodejs.memory.heap.limit`、`process.runtime.nodejs.memory.heap.utilization`、`process.runtime.nodejs.memory.external`、`process.runtime.nodejs.memory.array_buffers`、`process.runtime.nodejs.gc.duration`、`process.runtime.nodejs.active_resources`、`oneuptime.process.uncaught_exception.count` 和 `oneuptime.process.unhandled_rejection.count`。针对其中任何一个指标的警报都不会再触发。请改为对照容器的内存限制关注 `process.runtime.nodejs.memory.rss`。其他指标保留原名：请参阅[监控 OneUptime](/docs/self-hosted/monitor-oneuptime)。
10. **如果人们拨打 Twilio 号码来联系值班人员，请在升级后更改该号码。** 从 19.0.0 起，Twilio 会告诉 OneUptime 通话何时结束，因此在朗读消息期间挂断的来电者会立即被记为未接来电。此后你添加到来电策略中的号码会为此完成设置。此前添加的每个号码都需要手动设置：在 Twilio Console 中打开它，将 **Call status changes** 设置为 `https://<your host>/notification/incoming-call/ended`，方法为 HTTP POST。在此之前，策略的所有者要在 26 小时之后才会得知这样的来电。请参阅[来电策略](/docs/on-call/incoming-call-policy)。
11. **如果你运行 SIP 语音网关，请在升级到 19.1.0 之前检查它的两项设置。** 没有 `SIP_VOICE_GATEWAY_SECRET`，它不再拨出电话；没有 `SIP_INBOUND_ALLOWED_IPS`，它不再接听电话：此前，任何能访问它的人都可以让它拨打电话，或打电话进来。请将第一项设置为 OneUptime 为请求签名所用的密钥，将第二项设置为你的电话系统的地址，地址之间用英文逗号分隔。在 Helm chart 中，它们是 `sipVoiceGateway.gatewaySecret` 和 `sipVoiceGateway.inbound.allowedIps`。网关启动时，日志会说明这两项中缺少哪一项。
12. **如果 GKE 上的探测器用合成监视器检查自己集群中的服务，请在升级到 19.2.0 之前允许它访问私有网络。** GKE 给这些服务分配的地址看起来像公网地址。从 19.2.0 起，未获准检查私有网络的探测器在运行合成监视器时也会拒绝这些地址，就像对网站监视器和 API 监视器一样，于是这些合成监视器会变为离线。请在 Helm chart 中设置 `probes.<key>.allowPrivateNetworkMonitors: true`，在其他环境中设置 `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`。
13. **如果你的服务器无法发送电子邮件，请告知用户：首次使用服务器的 SSO、Google 或 Microsoft 登录时，他们已有的密码会被移除，仅此一次。** 这样的服务器从未验证过任何人的电子邮件地址，因此可能有人用别人的地址创建了账号。升级到 19.2.0 后，用户首次以其中一种方式登录时，OneUptime 会移除其账号原有的密码、通行密钥、双因素身份验证和已连接的 MCP 客户端，让该账号在其他所有地方退出登录，并显示一个页面说明这一点。通过项目自己的提供商登录时，不会移除任何内容。密码被移除之后，用户仍可以用同样的方式登录，也可以在 **用户配置 → 安全 → 密码管理** 中设置新密码。如果某人所属的每个项目都开启了 **通过 SSO 管理登录**，此人就无法设置密码，也不需要密码。升级时已经是主管理员的人，账号中的内容全部保留。之后才被设为主管理员的人则不然，应当立即设置新密码：登录所用的提供商发生故障时，仍可用该密码登录。在整个服务器要求使用 SSO 期间，其他用户已保存的内容会保留，只有未使用 SSO 的会话和 MCP 客户端连接会终止。
14. **如果外部人员曾经可以在你的服务器上注册，请检查服务器上的账号。** 在 17.0.0 及之前，自托管服务器把每个注册者的电子邮件地址都当作已验证的地址，因此有人可能用别人的地址创建了账号。请在管理员仪表板中打开 **用户**，查找你不认识的账号，并删除不该存在的账号。如果你知道某个账号属于谁，但不知道密码是谁设置的，请打开该账号的 **认证** 页面，点击 **清除登录设置**：这会移除它的密码、通行密钥和双因素身份验证。账号所有者可以通过 **忘记密码？**、SSO、Google 或 Microsoft 重新登录。MCP 客户端会保持连接：请在仪表板中，到每个项目的 **项目设置 → 人工智能 → MCP 服务器** 下检查它们。
15. **如果移动应用连接你的服务器时使用的地址不是 `HOST`，请在应用中更改地址。** 从 19.2.0 起，通过 SSO、Google 或 Microsoft 登录后，应用会检查为用户完成登录的服务器是不是它所连接的那一台。如果应用中填写的是同一台服务器的另一个地址，例如内部名称，应用会说明服务器的地址是什么：请在应用中填写该地址。
16. **如果有 AI 客户端以只读方式连接着 OneUptime，或者曾经这样连接过，请更换它之前能够读取的密钥。** 在 19.2.0 之前，只要连接客户端的人有权更改某条记录，这样的客户端按名称请求该记录的密钥就能得到它：包括工作流的 Webhook URL 或电子邮件地址中的密钥，以及向监视器发送数据所用的密钥。现在它得不到任何此类密钥，但它已经读取的密钥在你更换之前仍然有效。**项目设置 → 人工智能 → MCP 服务器** 列出了当前已连接的客户端，并在 **访问** 下显示每个客户端可以做什么。已断开连接的客户端不再列出，但它读取过的密钥同样继续有效。对于工作流，请在它的 Webhook 触发器中点击 **重置 URL**，或在它的电子邮件触发器中点击 **重置地址**。对于监视器，请在它的 **设置** 页面上点击 **重置传入请求密钥**、**重置服务器监视器密钥** 或 **Reset Address**。然后在所有使用旧 URL、旧地址或旧密钥的地方换上新的。需要此类密钥的客户端必须以 **读取和写入** 方式重新连接。
17. **如果某个角色、团队或 API 密钥限定到标签或所拥有的资源，请检查它是否仍能触及所需的内容。** 从 19.2.0 起，这些限制在更多地方生效：
    - 属于某条记录、自身没有标签的内容，以该记录的标签为准：安全案例的备注、任务和证据以其事件的标签为准，表的所有者、上报的问题和血缘以其数据存储的标签为准，网络站点的链路和历史记录以其探测器的标签为准，Runner 的作业以运行手册的标签为准。
    - 有单独权限的字段，只在该权限覆盖的记录上显示，也只能在这些记录上更改。这类字段包括 Runner 的作业输出的内容、发现扫描的 SNMP 凭据、状态页订阅者的 Webhook 地址，以及 Runner 的密钥。如果一次更改在其他记录上涉及这类字段，整个更改都会被拒绝，消息会指明该字段。
    - 整个项目共用的内容，需要作用于整个项目的角色才能更改：包括更改节假日日历，以及把 Code 连接到 GitHub 或其他代码托管平台。对于跟随值班排班的 Slack 用户组或 Microsoft Teams 标记，能触及其中任一排班的角色就可以更改。
    - 限定到标签的权限或阻止，会在最后一个标签被删除时一并移除。在 14.0.95 之前，它会保留下来，并覆盖整个项目：升级会移除当时遗留下来的、能够识别的部分。对于已经没有任何标签的团队权限或 API 密钥权限，升级无法识别。因此，请检查那些覆盖整个项目的权限：如果其中某个权限原本只针对某些标签，请重新选择它的标签，或将其删除。打开团队的这类权限时，**仅限带有特定标签的资源** 处于选中状态，但没有选择任何标签。

    如果升级后有人看不到某些内容，或者你的脚本被拒绝，请给看不到或被拒绝的内容所属的记录（例如事件、数据存储、探测器、运行手册、Runner 或状态页）添加该角色的某个标签，或者让该角色作用于整个项目。
18. **如果你用脚本或 Terraform 指定监视器、工作流、表单或遥测的密钥，请为每条记录使用不同的密钥。** 从 19.2.0 起，其他记录正在使用的密钥，或其他项目以前用过的密钥，都会被拒绝；在 Terraform 中对固定的密钥使用 `create_before_destroy` 也会被拒绝。如果已经有多条记录共用一个密钥，用它发送的内容只有其中一条记录能收到。升级后，每个相关项目的所有者都会收到一封电子邮件，其中列出这些记录，并说明收到内容的是哪一条：请重置其他记录的密钥，并在向它们发送数据的地方换上新密钥。如果你的服务器不发送电子邮件，请在它的日志中搜索 `These records have the same key`。
19. **如果项目中同一个服务、集群或应用程序因为写法不同而出现了两次，请保留接收遥测数据的那一个。** 从 19.2.0 起，遥测数据会归入名称与发送时的写法完全一致的那一个，而不再归入先出现的那一个。请查找这样成对的名称，例如 `Prod` 和 `prod`：把你需要的监视器、所有者和标签转移到接收遥测数据的那一个，然后删除另一个。

### 19 中的其他变更

这些变更会改变升级后 OneUptime 的行为。如果你从队列中仍有任务的 Node.js 版本更新、使用 Helm chart 安装、基于探测器的镜像构建自己的镜像、发送 RFC 3164 syslog、使用 MySQL 或 SQL Server 连接、在脚本中使用 API、CLI 或 MCP 服务器、让用户使用单点登录、为用户设置自定义角色或阻止，或者运行 Kubernetes 代理或基础设施代理，请阅读它们。

:::details 阅读 19 中的其他变更
- **从运行在 Node.js 上的版本（18.7 及之前）更新时，请先让它完成排队的任务。** 那些版本把后台任务保存在 Valkey（BullMQ）中；OneUptime 现在把它们保存在 PostgreSQL 中。在 Docker Compose 上，`npm run update` 和 `npm run upgrade` 最多等待两分钟让旧版本清空队列，说明还剩下什么，并且在终端中会先询问再继续。对于前一天的事件、警报、片段和维护，尚未完成的工作（例如呼叫值班人员）由新版本自行完成。它还会继续处理仍在旧 Valkey 中排队的遥测数据和工作流运行：即 `VALKEY_HOST` 所指明的那个，或者在 Docker Compose 上由旧版本保持运行的那个。留在其他任何队列中的任务不会运行。当那个 Valkey 中没有剩余内容时，`npm start` 会删除其容器。对于独立快速开始，需要你自己删除它：请参阅[更新快速开始](/docs/installation/docker-compose#更新快速开始)。在 Kubernetes 上，[该 chart 的升级说明](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/upgrade-notes.md#upgrade-notes)中有显示队列是否为空的命令。队列清空后，运行 `helm upgrade`。在逐个替换 Pod 的过程中，新服务器会把计划任务留给旧服务器，直到旧服务器停止，因此不会有任务运行两次。只有当队列在 chart 之外有自己的 Valkey（`externalValkey.queue.host`）时，才需要为该次升级添加 `deployment.updateStrategy.type: Recreate`：在那种情况下，新服务器看不到旧服务器。
- **从 19.0.0 起，应用会把接收到的遥测数据保留在磁盘上，直到 ClickHouse 将其存储。** Docker Compose 为此提供一个卷；在 Helm 上，`telemetryWal.volume` 决定每个 Pod 把数据保留在哪里：默认为 `disk`（节点磁盘上的 `emptyDir`，容器重启后仍会保留），也可以是 `memory`、`claim` 或 `""`（Pod 的 `/tmp`）。如果你自行在只读根文件系统上运行应用容器，请在 `TELEMETRY_WAL_DIR` 指定的目录挂载一个卷。没有卷时，应用最多在内存中保留 24 MiB，并在日志中说明这一点；容器停止时，ClickHouse 尚未存储的数据会丢失。
- **从 19.1.0 起，Helm chart 会拿走其容器不需要的权限。** 容器以自己的用户而不是 root 运行，不会获得更多权限，只保留所使用的能力，在 `RuntimeDefault` seccomp 配置文件下、在只读根文件系统上运行，并且不持有 Kubernetes API 的令牌。PostgreSQL 和 ClickHouse 仍以 root 启动，以便把你现有的数据交给它们自己的用户：升级会将数据库重启一次，不会移动任何数据。你自己设置的内容保持不变。只有在你向这些 Pod 添加过内容时才需要操作：为使用 Kubernetes API 的容器设置 `automountServiceAccountToken: true`，为写入 OneUptime 镜像的内容设置 `<service>.containerSecurityContext.readOnlyRootFilesystem: false`。设置 `platform.preset: none` 可恢复到之前版本的 Pod。[每个容器能做什么](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do)列出了所有容器。
- **从 19.1.0 起，探测器的镜像只包含探测器会启动的程序。** 它不再有 shell、包管理器、`dig`、`nslookup`、`kinit` 或 `klist`，因此你的漏洞扫描器不再列出它们带来的内容。所有检查都像以前一样工作，包括对使用 Windows 集成身份验证的 SQL Server 的检查。只有当你在探测器的容器中运行命令，或基于它的镜像构建自己的镜像时，才需要操作。[从探测器内部测试](/docs/probe/custom-probe#从探测器内部测试)列出了在那里可用的命令：`oneuptime lookup` 取代了 `nslookup`。你自己镜像的 Dockerfile 仍然可以复制文件，但不能再运行命令：请把你的证书颁发机构的证书复制到 `/etc/ssl/certs/`。
- **从 19.1.0 起，ingress 不再把地址中包含的密钥写入自己的日志。** 心跳、工作流 Webhook 或密码重置链接的地址，只要拿到就能使用，而 ingress 曾把它完整写入访问日志，并在应用没有响应时写入错误日志。现在访问日志会用 `[REDACTED]` 代替密钥，错误日志则不记录这些地址。升级之前的日志仍然包含这些密钥：如果不应拥有它们的人能够读取那些日志，请更换密钥。从 19.2.0 起，ingress 也不再把表单通过电子邮件发送的请求私有链接，以及新服务器第一个账号的注册链接写入自己的日志。19.1.0 及更早版本的日志中可能仍有这些链接。有了账号之后，注册链接就没有用处了，但指向请求的链接会一直有效：如果不应拥有它的人能够读取那些日志，请为该表单关闭**跟进**。这样，表单已发送的链接都会失效，直到你重新开启跟进。你自己放在 OneUptime 前面的代理、WAF 或 CDN 仍会记录完整的地址，除非你将其配置为不记录。
- **从 19.1.0 起，OneUptime 自己的 ClickHouse 运行 26.8，这是一个长期支持版本。** ClickHouse 对 26.8 的修复持续一年，对 26.7 的修复已在 10 月停止。你无需做任何事：升级会在现有数据上把 ClickHouse 重启一次，也可以回滚到之前的版本。另外，ClickHouse 现在会在停止之前让正在运行的查询执行完，在 Docker Compose 上最多 45 秒，在 Kubernetes 上最多 90 秒，因此重启不会中断正在保存的数据。如果你读取 ClickHouse 自身的指标（在 `system.asynchronous_metrics` 中或通过它的 Prometheus 端点），每个 CPU 核心、磁盘和网络接口的指标有了新名称：在它的配置中把 `asynchronous_metrics_key_values_mode` 设为 `legacy_names`，即可保留旧名称。你自己的 ClickHouse 在你升级它之前保持不变：参见[你自己的数据存储](#你自己的数据存储)。
- **从 19.0.0 起，如果 syslog 消息的时间没有指明时区，并且与到达时间相差超过 5 分钟，则以到达时间存储。** 这指的是发送到 `/syslog/v1/logs` 的 RFC 3164 消息（`Feb  5 17:32:18`）。在 18.7 及之前，其时间按 UTC 读取，因此设置为本地时间的设备，其日志存储的时间会偏差数小时。设备的时间保留在 `syslog.deviceTime` 中。如果你自己的中继在消息写出 5 分钟之后才发送，请让它发送 RFC 5424，其时间会指明时区并被保留。
- **如果你运行过 2026 年 12 月的 `enterprise-test` 镜像并开启了审计日志导出，请更换工作流中的密钥和令牌。** 从 2026 年 12 月 14 日起，该镜像会把工作流的步骤按输入的原样写入审计日志，包括标头、正文、地址和脚本，还会写入 Runbook 步骤输出的内容。导出会把这些全部发送出去。没有任何正式版本这样做过。审计日志现在只说明哪些步骤发生了变化，绝不说明其中输入了什么，该镜像写入的条目在发送时也不包含这些内容。请更换输入到步骤中的每个密钥、令牌和密码，把新的保存在机密的[工作流变量](/docs/workflows/variables)中，并删除你的目标端中那段时间的数据。
- **2026 年 12 月的 `enterprise-test` 镜像为审计日志导出写入的文件使用其他名称。** 该镜像将它们命名为 `audit-<first entry id>-<16 characters>.ndjson`，不进行压缩，并按天存放，没有按小时的文件夹。没有任何正式版本这样做过。文件按照[审计日志导出](/docs/configuration/audit-log-export)所述命名和压缩，导出会从它发送的最后一个条目之后继续。如果某个作业按名称加载文件，请让它按那段时间文件自己的名称再加载一次。
- **OneUptime 现在会按照 MySQL 连接字符串中的 `ssl-mode` 执行。** 对于数据可观测性和数据安全，18.7 及之前的版本会忽略该设置，并在没有 TLS 的情况下连接。在该设置要求 TLS 时，不提供 TLS 的数据库，或证书不受信任的数据库，现在会被拒绝，错误会指明要更改的设置。[到 PostgreSQL、Redshift 和 MySQL 的 TLS](/docs/data-observability/connect#到-postgresqlredshift-和-mysql-的-tls)列出了每个值的作用。
- **从 19.0.0 起，数据可观测性和数据安全不再使用 Windows 帐户登录 SQL Server。** 连接字符串中写有 Windows 帐户（`User Id=DOMAIN\user` 或 `Authentication=NTLM`）的数据库不再被读取，其页面会说明这一点。请为它设置[只读的 SQL Server 登录](/docs/data-observability/connect#每种引擎的只读登录)。
- **从 19.0.0 起，`oneuptime` CLI 在 JSON 和 YAML 中把日期输出为对象，与 API 发送的一致。** 在 18.7 及之前，它是文本。记录的 `"createdAt": "2026-10-14T09:12:44.000Z"` 现在是 `"createdAt": {"_type": "DateTime", "value": "2026-10-14T09:12:44.000Z"}`，因此请让你的脚本读取 `.createdAt.value`：`oneuptime incident list -o json | jq -r '.[].createdAt.value'`。使用 `jq -r '.[] | .createdAt.value? // .createdAt'`，脚本可以读取两种 CLI 的日期。
- **从 19.0.0 起，`oneuptime` CLI 的 `list` 和 `get` 会省略机密字段。** 在 18.7 及之前，它们会输出这些字段：摄取密钥的 `secretKey`、LLM 提供商的 `apiKey`、单点登录的 `clientSecret`。读取此类字段的脚本需要指明其名称：`oneuptime llm-provider list --fields name,apiKey -o json`。
- **代理和 `oneuptime` 命令会说明它们所拒绝的证书有什么问题。** 当它们信任签发证书的机构或证书本身时，会接受今天有效并且指明了所连接地址的证书。它们信任所在机器或容器所信任的内容，以及 `NODE_EXTRA_CA_CERTS` 所指明的 PEM 文件中的内容。在你设置了 `ONEUPTIME_AI_DATABASE_CA_FILE` 的地方，数据库的 AI 代理只信任该文件。仅出现在 Common Name 中的名称也有效，X.509 版本 1 的证书也有效。只有 XCP-ng 的证书必须在其 subjectAltName 中列出地址。代理会把需要更改的内容写入日志，并告诉 OneUptime AI。上面步骤中的 `openssl` 命令会生成一个会被接受的证书。
- **从 19.0.0 起，Kubernetes 代理从 `oneuptime/agent` 镜像运行其日志读取器、成本代理和 AI 代理。** `kubernetes-log-tailer`、`kubernetes-cost-agent` 和 `kubernetes-ai-agent` 镜像不再构建：18.7.0 是它们的最后一个版本。如果你的节点通过镜像源或镜像允许列表拉取，请在升级 chart 之前把 `oneuptime/agent` 加入其中。如果某次升级仍会运行其中一个旧镜像，例如 `helm upgrade --reuse-values` 使用已安装 chart 的值时，它会在更改任何内容之前停止，并给出指明相应设置的消息：`logs.api.image.repository`、`cost.agent.image.repository` 或 `aiAgent.image.repository`。请改用 `--reset-then-reuse-values` 进行升级；如果你曾把其中一个设置为旧镜像的镜像源，请把它设置为 `oneuptime/agent` 的镜像源。
- **从 19.0.0 起，基础设施代理不再面向 Arch Linux、Termux 发布，也不再以预构建的 OpenBSD 软件包发布。** 它面向 Linux（`.tar.gz`、`.deb`、`.rpm` 和 Alpine `.apk`）、FreeBSD（x86-64 `.tar.gz`）、macOS 和 Windows 发布，安装方式见[服务器 / 虚拟机监控](/docs/monitor/server-monitor)页面，并会自动选择 systemd、OpenRC（Alpine/Gentoo/Artix）、SysV init、FreeBSD `rc.d` 或 OpenBSD `rc.d`/`rcctl`（从源代码构建时）。在 Arch Linux 上，运行代理的 `stop` 和 `uninstall`，用 `sudo pacman -R oneuptime-infrastructure-agent` 删除其软件包，然后用安装脚本安装它，并再次运行 `configure` 和 `start`。在 Termux 上，请保留 18.7.0 的代理，它会继续上报，但不会再得到修复。
- **从 19.0.0 起，账号的电子邮件地址不能再保存为空或错误的地址。请为此前丢失地址的账号重新填写地址。** 在 18.7.1 至 18.7.6 中，通过 API 保存空的电子邮件地址会让账号失去地址，此后再也没有人能登录该账号。要找到这样的账号，请将 **管理员仪表板 → 用户** 下的列表按 **电子邮件** 排序：它们排在最前面，没有地址。逐个打开，选择 **编辑用户**，然后重新输入其地址。
- **从 19.0.0 起，MCP 服务器的 `get_` 和 `list_` 工具会省略机密字段。** 在 18.7 及之前，它们会在回答中包含这些字段：工作流的 `webhookSecretKey`、监视器的 `incomingRequestSecretKey`、状态页的 `embeddedOverallStatusToken`。需要此类字段的代理在 `select` 中指明其名称。
- **从 19.1.0 起，每个监视器都在其间隔内自己的分钟检查。** 以前，所有每 15 分钟检查一次的监视器都在 :00、:15、:30 和 :45 到期，因此探测器每小时要四次同时检查它们全部。现在检查会分散在整个间隔内：检查之间的间隔完全不变，运行时间比以前晚不到一小时。必须在精确时间检查的监视器，可以用写明这些时间的 cron 表达式保留它们：请参阅 [探测器何时检查](/docs/monitor/criteria-and-statuses#探测器何时检查)。
- **从 19.1.0 起，仪表板上的 PromQL 按指标页面给出的名称查找你的项目的指标。** 以前，小部件不知道指标的单位：名称带上任何单位都能找到指标，而 `{__name__=~"system_memory_.+"}` 这样的名称模式匹配的是不带单位的名称。现在两者都以指标自己的单位为准，例如 `system_memory_usage_bytes`，不带单位的名称仍然能找到它。如果小部件的查询写的是别的单位，升级后它就没有数据，并且会说明这一点：请参阅 [查询什么也没找到时](/docs/telemetry/promql#查询什么也没找到时)。
- **从 19.1.0 起，有几处需要重新登录。** 带密码的状态页或仪表板的访问者，在升级后要再输入一次密码。更改电子邮件地址的人会在所有地方退出登录。经销商的令牌有效期为一小时，而不是一年，之前的令牌不再有效。
- **从 19.1.0 起，在移动应用中使用单点登录需要较新版本的应用。** 较旧的应用会收到更新提示。
- **从 19.1.0 起，更改地址时需要重新输入凭据。** 当你更改已保存凭据的发送目标时，例如网络设备的主机名、OpenID Connect 提供商的签发者或 LLM 提供商的基础 URL，请同时输入凭据，否则更改会被拒绝。
- **从 19.1.0 起，只有项目所有者和项目管理员能通过 API 获得探测器或 AI 代理的密钥**，也只有他们可以自行指定密钥。其他有权创建的人需要向他们索取密钥。创建请求的响应不包含调用者无权读取的内容。
- **从 19.1.0 起，主管理员的某些操作会再次确认你的身份**：重试或舍弃队列中的作业、查询控制台，以及恢复或删除备份。使用 API 密钥的脚本不能再执行这些操作。
- **从 19.1.0 起，触及数据库之外的 SQL 会被拒绝**，适用于 SQL 监视器、数据检查和已保存的查询：包括读取服务器文件或向其他服务器查询的函数，以及解除限制的 ClickHouse 设置。使用这类查询的 SQL 监视器会变为离线，并说明原因。
- **从 19.1.0 起，事件或警报上的 AI 会先询问再执行操作。** 它的讨论以 **执行前询问** 模式开始，而不是 **自动执行** 。已经选择过模式的人保留原来的模式。
- **从 19.1.0 起，Kubernetes 代理会检查 etcd 的证书。** 如果你用 `https://` 地址设置了 `controlPlane.etcd`，请向它提供签发该证书的 CA。
- **从 19.1.0 起，TypeScript SDK 会拒绝空的或相对的 OneUptime 地址**，也会拒绝不以 `/` 开头的路径。
- **从 19.1.0 起，仪表板上的 `$__rate_interval` 取决于指标的发送频率。** 以前，在较短的时间范围内，它对所有指标都是一分钟，因此对于每分钟发送一次的指标，`rate()` 只能找到一个数据点，或者一个也找不到。现在，它是指标数据点间隔的四倍，并且至少为一分钟。原来有空缺或没有数据的图表，升级后会有线条。对于每 30 秒发送一次的指标，这个窗口是两分钟：`rate()` 的线条更平滑，而 `increase()` 统计的时间是原来的两倍，因此数值也大约是原来的两倍。每 15 秒或更频繁地发送的指标没有任何变化。如果要保留原来的窗口，请把它写进查询：`rate(http_requests_total[1m])`。
- **从 19.2.0 起，OneUptime 不再保留发送到心跳或 Webhook 地址的请求中的 Cookie。** 如果有人在自己使用 OneUptime 的浏览器中打开过这样的地址，其会话也随请求一起发送了出去，而有权读取该监视器或工作流运行的人都能在那里读到它。升级会从监视器保留的请求中移除 Cookie。写入其他地方的内容会保留：文本中引用了请求标头的事件、警报和备注，以及监视器和工作流的日志。如果有人可能在浏览器中打开过这样的地址，请让他们退出登录一次，相应的会话会立即结束。否则，该会话最晚会在 30 天后自行结束。
- **从 19.2.0 起，验证电子邮件地址的链接可能会要求输入密码。** 在注册时所用的浏览器中，点击一次邮件中的链接即可，与以前一样。在其他浏览器或其他设备上，页面会要求输入注册时设置的密码。也可以不输入密码直接继续：这时密码会被移除，用户需要设置新密码，或通过电子邮件链接登录。更改电子邮件地址的人，需要在已登录其账号的浏览器中打开链接。
- **从 19.2.0 起，成为主管理员的人需要重新登录。** 成为主管理员时，此人的会话会结束。通过项目自己的 SSO 提供商登录的主管理员会在升级后 15 分钟内退出登录，然后需要用其他方式重新登录，例如用密码或服务器自己的提供商。
- **从 19.2.0 起，对于由项目自己的提供商创建、或最初通过该提供商登录的账号，所有者验证电子邮件地址后，之前添加到账号中的内容会被移除。** 这涉及自托管服务器。首次使用服务器的 SSO、Google、Microsoft 或电子邮件中的链接登录时，这类账号的密码、通行密钥、双因素身份验证和 MCP 客户端会被移除，账号也会在其他所有地方退出登录。页面或电子邮件会说明这一点。
- **从 19.2.0 起，大到不可能真实存在的 SAML 响应会被拒绝。** 元素和属性合计超过 50,000 个，或者签名文本超过 8 MB 的响应会被拒绝。即使有 10,000 个组，也不会超出这两项上限。被拒绝的人会看到需要在身份提供商处更改什么：让它只发送 OneUptime 需要的组。
- **从 19.2.0 起，任何人都不能通过被封禁项目的提供商登录**，更改了名称的域名也必须重新验证。
- **从 19.2.0 起，OneUptime Cloud 会要求用户逐一确认项目的登录提供商。** 在升级之前确认过项目单点登录的人，可以继续通过项目当时已有的提供商登录。之后添加的提供商会再次通过电子邮件请求确认，证书、签发者、地址、客户端 ID 或电子邮件声明发生变化的提供商也是如此：请在证书续期之前告知你的用户。对于使用双因素身份验证的人，每个提供商都会要求输入一次验证码。自托管服务器没有这些要求。
- **从 19.2.0 起，受阻止约束的人不能把被阻止的权限给予别人。** 如果某人所在的一个团队阻止了某项权限，此人就不能再把包含该权限任何部分的权限授予团队、自定义角色或 API 密钥，不能邀请别人加入拥有这种权限的团队，也不能设置工作流以这种权限运行。拒绝消息会指明是哪个阻止。受阻止约束的项目所有者仍可以把所有权限授予团队。带有阻止的 API 密钥同样受其约束：如果脚本用某个密钥添加人员、团队或权限，请去掉该密钥上的阻止。
- **从 19.2.0 起，任何人都不能靠离开项目来摆脱团队的阻止。** 在由单点登录或 SCIM 把人员加入项目团队的情况下，如果某人仅剩的最后一个团队阻止了某项权限，此人就不能再自行离开项目：需要由项目所有者将其移出团队。拒绝某个项目的一个邀请，就会拒绝该项目的所有邀请，正如接受一个就会接受全部。
- **从 19.2.0 起，一次更改多条记录还需要读取这些记录的权限。** 这是指对现有记录运行标签规则、所有者规则和命名规则，重新连接视频通话连接，以及应用监视器模板的更改。内置角色同时拥有这两项权限。如果自定义角色或 API 密钥被拒绝，请授予它消息所指明的权限。对编辑监视器的阻止现在也适用于模板的更改，对在网络地图上隐藏设备的阻止也适用于已发现设备的列表。
- **从 19.2.0 起，监视器组只向拥有 Read Monitor Status Timeline 权限的人显示其正常运行时间。** 每个能读取监视器组的内置角色都有这项权限。如果某个自定义角色或 API 密钥缺少这项权限，请授予它。
- **从 19.2.0 起，被隐私规则设为私密的事件在变为公开后，仍然不会显示在状态页上**，直到有人将其设为显示。
- **从 19.2.0 起，OneUptime 为私密事件或警报记录的变更包含的内容更少**：只说明运行过修复或运行手册，以及运行的位置、时间和结果。凡是能读取项目遥测数据的人，都能读取这些变更。在此之前记录的变更仍会显示命令或运行手册的标题，直到它们在记录一年后被删除。
- **从 19.2.0 起，能在 Runner 的作业中看到 OneUptime AI 调用的人更少。** 当 AI 通过 Runner 使用 MCP 服务器时，只有能读取相应调查、对话或修复的人才能读取为其发出的调用。升级之前的调用不再显示。
- **从 19.2.0 起，为 OneUptime AI 记录拉取请求需要有编辑其存储库的权限。** 这只涉及通过 `/api/ai-agent-task-pull-request` 创建拉取请求记录的脚本或 API 密钥，以及你自己编写的 AI 代理或 Runner。后者只能在任务结束后的一天之内记录，并且地址必须以 `http://` 或 `https://` 开头。
- **从 19.2.0 起，浏览器只能从表单自己的页面提交表单。** 如果你的某个网站用脚本提交 OneUptime 表单，它会收到错误（403）：请改为链接到该表单，或从你的服务器发送请求。状态页上的表单只响应该页面。
- **从 19.2.0 起，只有空行的 IP 允许列表不放行任何人**，与 18.7 及之前的版本相同。19.0.0 和 19.1.0 会放行所有人。这样的列表只能通过 API、Terraform 或工作流保存。请填写地址，或清空列表以放行所有人：对于状态页，在 **访问 → 更多设置 → IP 允许列表** 下；对于仪表板，在 **共享 → 更多设置 → IP 允许列表** 下。在自托管服务器上，下面的查询会找出这样的状态页；把 `"StatusPage"` 换成 `"Dashboard"`，则会找出这样的仪表板：

  ```sql
  SELECT "_id", "projectId", "name" FROM "StatusPage" WHERE "deletedAt" IS NULL AND "ipWhitelist" <> '' AND "ipWhitelist" !~ '\S';
  ```

- **从 19.2.0 起，已删除状态页的公告会保留该页面的标签。** 在此之前删除的页面，其标签已无从得知：原先因标签而不能读取这类公告的人，现在可以读取它们。因此，如果公告不适合所有有权读取项目公告的人查看，请将其删除。
- **从 19.2.0 起，`/status-page-api/master-page/<id>` 的响应中不再包含 `statusPage.slug`。** 如果你的脚本读取它，请改用页面的 ID。
- **从 19.2.0 起，升级遇到无法读取的记录时会继续进行**，例如设置嵌套了数百层的监视器。它会让该记录保持原样，并在日志中写明 `A row cannot be read from the database` 和该记录的 ID：请重新创建该记录，并删除旧的。
- **从 19.2.0 起，最近 400 天内的遥测数据按其原有的时间存储。** 更早的日志、span 和性能剖析数据，以及时间超前一天以上的遥测数据，按到达时间存储：图表和监视器会把它们计为当天的数据，日志、span 或性能剖析数据原有的时间则保留在属性 `oneuptime.original_time` 中。更早的指标则不会保存。要把更早的历史数据导入你自己的服务器，请先把 `TELEMETRY_MAX_AGE_DAYS` 设为历史数据所追溯的天数（最多 3,650），导入完成后再改回原来的设置。请按时间顺序发送历史数据：如果一次发送过去非常多天的遥测数据，它们会在一段时间内被拒绝（429）。
- **从 19.2.0 起，任何一个项目都不能占满服务器用于遥测监视器检查的全部名额。** 其中四分之一留给这类检查较少的项目，因此只有一个项目的服务器会同时运行 19 个这类检查，而不是 25 个。如果升级后检查出现延迟，请调高 `TELEMETRY_MONITOR_EVALUATION_CONCURRENCY`。
- **从 19.2.0 起，OneUptime 会告诉 ClickHouse 按什么顺序处理过滤器中的条件。** 如果你使用自己的 ClickHouse，24.10 或更高版本支持为此发送的全部三项设置：`allow_reorder_prewhere_conditions`、`enable_multiple_prewhere_read_steps` 和 `allow_hyperscan`。对于更旧的版本，OneUptime 读取时会省略该版本不支持的设置，并在自己的日志中说明这一点：这时请升级 ClickHouse。如果 ClickHouse 的某个设置配置文件（settings profile）把这三项设置之一设为不可更改，就必须允许 OneUptime 连接时所用的用户更改它，否则 ClickHouse 会拒绝所有读取。
- **从 19.2.0 起，更多地方设有上限。** 正常使用不会接近其中任何一项，但脚本可能会超出上限。除非表中另有说明，超出时会被拒绝，消息会指明该上限：

  | 对象 | 上限 |
  | --- | --- |
  | 每类遥测数据的保留时间 | 3,650 天 |
  | 项目中开启的清理规则（日志和追踪分别计算） | 10,000 条和 8 MB。超出时，项目的日志或追踪会被拒绝（503），直到关闭其中一些规则。 |
  | 一个监视器步骤 | 500 个条件、1,000 个过滤器、每个值 10,000 个字符 |
  | 一个遥测监视器 | 50 个查询和 50 个公式，每个查询 50 个属性过滤器，所搜索的每段文本 2,000 个字符，每次检查读取 384 MB（`TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK`）。超出上限的监视器在你修改它之前不会被判断：它的日志会说明这一点，持续一小时后会通知其所有者。 |
  | DNS、DNSSEC、域名、外部状态页、SNMP 或网络设备监视器的 **超时** 和 **重试** | 15 分钟和 20 次重试。更大的值按此上限处理。 |
  | 一个请求所搜索的文本 | 合计 8,192 个字符。一段文本每在一个字段中搜索，就计算一次。 |
  | 针对日志、追踪或指标的一个过滤器中带通配符的模式 | 合计 20,000 个字符 |
  | API 中的一个过滤器 | 32 个组，每组 16 列，256 KiB |
  | 一个源映射 | 1,000,000 个 JSON 值。已存储的更大的源映射不再用于解析堆栈追踪。 |
  | 遥测中的一个名称或 ID | 512 个字符；其余部分会被截断 |
:::

## 从 OneUptime 17 → 18 升级

OneUptime 18 可以监控 XCP-ng：在 Xen Orchestra 旁运行的代理会添加每个资源池的主机、虚拟机和存储，以及它们的页面、一个监视器和警报模板。请参阅 [XCP-ng](/docs/telemetry/xcp-ng)。它还会把项目成员所做的更多事情限制在其角色允许的范围内：合成监视器的浏览器加载的地址、使用身份提供商未验证的电子邮件地址登录，以及工作流、API 密钥或 Terraform 可以向运行手册、代码存储库、Runner 和项目的机密写入的内容。请从 17 升级——如果你仍在 16，请先完成 16 → 17。

### 你需要为 18 做什么

1. **如果合成监视器检查你网络内的应用，请让它的探测器能够访问私有地址。** 在运行该监视器的探测器上设置 `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true`，或者在 Helm chart 中把 `probes.<key>.allowPrivateNetworkMonitors` 设为 `true`，然后重启探测器。位于环回地址、链路本地地址或云元数据端点上的页面在每个探测器上都会被拒绝：请把这样的监视器指向其探测器能够访问的应用地址。
2. **如果你的 OpenID Connect 提供商表示某个地址未经验证，请在升级前修改它。** OneUptime 18 不会让任何人使用 `email_verified` 为 `false` 的地址登录。请按照 [身份提供商未验证的电子邮件地址](/docs/identity/sso#身份提供商未验证的电子邮件地址) 的说明修改该提供商。
3. **为写入运行手册、代码存储库、Runner 或项目机密的 API 密钥、Terraform 配置和工作流授予这些写入现在所需的权限。** 下面的其他变更说明了需要哪些权限。

### 18 中的其他变更

这些变更会改变升级后 OneUptime 的行为。如果你的自托管服务器需要将通知日志或运行日志保留超过 30 天或 90 天、将事件和警报背后的完整检查保留超过 90 天、有合成监视器检查私有地址、有人使用 OpenID Connect 登录或在记录中粘贴图片、API 密钥、Terraform 或工作流会写入运行手册、代码存储库、Runner 或项目的机密，或者有主管理员关闭了 ClickHouse 的磁盘通知，请阅读它们。

:::details 阅读 18 中的其他变更
- **从 18.4.0 之后的版本起，ClickHouse 的磁盘会在快满时通知主管理员，每台自托管服务器都是如此，现有的服务器也不例外。** 它的通知，即 OneUptime 健康状况 ClickHouse 页面上的 **容量过高时通知**，以前除非主管理员开启，否则是关闭的。现在它默认开启，并且 **升级会在它关闭的地方把它开启**：OneUptime 无法区分是管理员关闭了它，还是管理员从未打开过该页面。当 ClickHouse 磁盘达到该页面的阈值（除非更改，否则为 80%）时，主管理员会收到一封电子邮件，达到 90% 时会再收到一封，并在 90% 时通过推送和短信收到故障通知，这些都通过 **管理员仪表板 → 设置 → 通知 → 电子邮件** 下选择的渠道发送。ClickHouse 的磁盘会与其他限制一起列在 **管理员仪表板 → OneUptime 健康状况 → 容量** 下，并显示它最近 30 天的情况以及何时会写满。当某个磁盘预计在 14 天内写满时，无论它已用了多少，他们也会收到这封电子邮件，预计在 3 天内写满时则会收到第二封。如果不想收到通知，请在升级后再次关闭 **容量过高时通知**：这会关闭电子邮件和故障通知，磁盘仍会显示在容量页面上。除非你开启，否则自动清理保持关闭。新服务器可以在启动时就设置好这些：请参阅 [ClickHouse 磁盘](/docs/self-hosted/clickhouse-disk)。
- **自托管服务器会在 30 天后删除通知日志、在 90 天后删除运行日志，除非其管理员将它们保留更久。** 在 18 之前，自托管服务器会永久保留其项目发送和运行的每一项内容的日志，PostgreSQL 也随之不断增长。通知日志是电子邮件、短信、电话、推送通知、Webhook，以及 WhatsApp、Telegram 和工作区消息；运行日志是工作流运行、值班策略运行及其发出的呼叫、数据管道运行和 AI 日志。现在，每日清理会删除超过 30 天的通知日志和超过 90 天的运行日志，大量积压会在随后几天内删完；仍在进行中的工作流运行或值班策略运行，无论多旧都会保留。要保留更久或永久保留，请在升级后立即在 **管理员仪表板 > 设置 > 数据保留** 中选择更长的时长或“永久”。OneUptime Cloud 仍像以前一样保留自己的时长。参见 [数据保留](/docs/telemetry/data-retention)。
- **事件、警报和监视器状态变更会将其背后的完整检查保留 90 天，之后保留其摘要，除非自托管服务器的管理员将其保留更久。** 在 18 之前，它们各自会在记录保留期间一直保留完整检查，包括响应正文，网站监视器的每次检查都会占用 PostgreSQL 数十 KB。现在，每小时运行的作业会将超过 90 天的检查缩减为其摘要：状态码、响应时间和它匹配的条件。本来就很小的检查（例如大多数 API 检查）会保持原样，大量积压会在最初几天内处理完。之后，**查看日志** 会显示摘要，并附有说明原因的提示；**查看原因** 与以前一样。要更久或永久地保留完整检查，请在升级后立即在 **管理员仪表板 > 设置 > 数据保留** 中选择更长的时长或“永久”。PostgreSQL 会重用缩减后的检查释放的空间，但不会将其归还给磁盘：如需归还，请运行 pg_repack，或运行会在执行期间锁定每张表的 `VACUUM FULL`，作用于 `MonitorStatusTimeline`、`IncidentStateTimeline`、`AlertStateTimeline`、`Incident` 和 `Alert`。OneUptime Cloud 会将完整检查保留 90 天。参见 [数据保留](/docs/telemetry/data-retention)。
- **合成监视器的浏览器只在允许它的探测器上才能访问私有地址，并且永远不能访问环回、链路本地或云元数据地址。** 在 18 之前，合成监视器的浏览器会加载其探测器能够访问的任何地址，其中包括会发放云虚拟机凭据的云元数据端点。现在，浏览器加载的所有内容和其脚本的每个 HTTP 请求都会经过探测器，探测器会对它们执行与 API 和 Website 监视器相同的私有网络策略：只有在 `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` 为 `true` 的地方才允许私有地址，而环回、链路本地和云元数据地址始终不允许。被探测器拒绝的导航会失败，并以其原因作为脚本的错误，运行日志也会记下这次拒绝。请参阅 [私有网络访问](/docs/self-hosted/private-network-access)。
- **创建带有会运行内容的步骤的运行手册，需要更改运行手册步骤的权限。** 运行手册的 JavaScript、Bash、SSH 和 kubectl 步骤在项目的 Runner 上运行，HTTP request 步骤会连同它引用的机密 Runbook 变量一起发送，AI 步骤会向项目的 LLM 提供商发出请求。保存这样的步骤本来就需要 `ProjectOwner`、`ProjectAdmin`、`RunbookAdmin` 或 `EditRunbook`，现在创建带有这些步骤的运行手册也需要其中之一：其他任何人的创建都会被拒绝，并且不会写入任何内容。只有 Manual 步骤或没有步骤的运行手册仍像以前一样创建。创建带有这类步骤的运行手册的 API 密钥或 Terraform 配置现在需要其中一项权限。
- **OpenID Connect 登录会拒绝身份提供商表示未验证的电子邮件地址。** 把 `email_verified` 发送为 `false`，或者既不是 true 也不是 false 的值的全局或项目 OpenID Connect 提供商，无论在网页上还是在移动应用中，都不会让任何人用该地址登录：有人可能已在提供商处自己的账号上填写了别人的地址，包括主管理员的地址。发送 `true` 或者根本不发送 `email_verified` 的提供商，例如 Microsoft Entra ID，会像以前一样让人登录。authentik 2025.10 及更高版本使用默认的 `email` 范围映射时会为所有人发送 `false`，Keycloak 也会对地址未经验证的人这样发送：请按照 [身份提供商未验证的电子邮件地址](/docs/identity/sso#身份提供商未验证的电子邮件地址) 的说明修改它们。有密码的主管理员在此期间仍然可以用密码登录。
- **以默认权限运行的工作流不再更改 Runbook 变量、监视器密钥、BI 工具连接或威胁情报源。** 项目成员可以搭建工作流，而工作流的步骤以项目管理员身份执行，所以这样的步骤曾让他们能够更改 Runbook 在你的机器上运行的内容，或把自己无法读取的凭据发送到自己选择的服务器。现在这样的步骤会被拒绝：它会走其错误输出，运行日志会写明这个更改需要的权限。轮换其中任何一项的工作流需要超出默认的权限：请在它的设置中，让它以项目所有者身份运行，或以拥有该权限的自定义角色运行。请参阅[工作流步骤可以做什么](/docs/workflows/configuration#工作流步骤可以做什么)。
- **只有能编写会运行内容的运行手册步骤的人才能设置代码存储库的命令或选择它的 Runner，只有能读取 Runner 密钥的人才能为其选择密钥。** 存储库的设置、构建和测试命令以 Runner 的访问权限在你自己的 Runner 上运行。现在，设置、更改或删除这些命令，或选择存储库的 Runner，除了存储库自身的权限外，还需要 `ProjectOwner` 、 `ProjectAdmin` 、 `RunbookAdmin` 或 `EditRunbook` ：其他任何人的写入都会被拒绝，无论是通过 API、Terraform 还是以默认权限运行的工作流，而且存储库设置中的 Runner 卡片对他们是锁定的。使用自己选择的密钥创建 Runner，或更改 Runner 的密钥，需要 `ProjectOwner` 、 `ProjectAdmin` 或 `RunbookAdmin` ，并且创建 Runner 时只有他们会在响应中收到其密钥。Runner 为项目运行的命令（Bash 和 kubectl 步骤，以及存储库的命令）不再能看到 Runner 自己的 `ONEUPTIME_RUNNER_` 设置。设置这些内容的 API 密钥或 Terraform 配置现在需要其中一项权限。参见 [Code](/docs/ai/ai-agent)。
- **粘贴到记录中的私密图片只对添加它的人，以及能读取显示它的记录的人打开。** 粘贴到事件、备注、模板、自定义字段或监视器的事件设置中的图片，其地址曾对项目的每个成员打开该图片。从 18.1.0 起，它只对添加该图片的人，以及能读取项目中显示该图片的记录的成员打开，并以他们的角色和标签允许他们读取该记录的方式为准：角色只能读取监视器的成员，不再能通过地址打开事件的截图，其他任何人得到的回应都与不存在的图片相同。不再有任何记录显示的图片（从正文中删掉，或其记录已被删除）只对添加它的人打开。你的状态页显示的图片仍像以前一样对所有人显示。参见 [备注上的附件](/docs/incidents/notes-owners-and-feed#备注上的附件)。
- **从 18.1.0 之后的版本起，在升级推出期间粘贴的图片会在一天后对能读取其记录的人打开。** 在升级推出期间仍在运行的上一个版本的服务器（在 Kubernetes 上，旧的 Pod 会一直响应，直到每一个都被替换）不会记录哪些记录显示了它保存的图片。因此，它保存的带有新粘贴图片的记录只会把该图片显示给粘贴它的人；在 18.1.0 上，直到有人再次保存该记录。从 18.1.0 之后的版本起，Workers 会在首次启动一天后重新读取自 18.1.0 前不久以来保存的每条记录，每种记录读取一次，并记录每条记录显示的图片。从那时起，这些图片会对能读取该记录的人打开，包括上一个版本的服务器在之前升级到 18.1.0 的推出期间保存的内容。无需做任何事，但请在那一天之内替换上一个版本的每台服务器：在 Workers 读取过某种记录之后，其中一台服务器保存的该种记录只会把新粘贴的图片显示给粘贴它的人，直到它再次被保存。
:::

## 从 OneUptime 16 → 17 升级

OneUptime 17 让 Terraform 和 OpenTofu 只需一次 apply 就能为列表编号。有五个列表按 `order` 编号：状态页的组和资源、值班策略的升级规则、值班排班的层，以及层中的人员。以前，写入某一行的 `order` 会移动该行，它经过的行会让到一旁。Terraform 和 OpenTofu 为列表编号时每行写入一次，且没有固定顺序，因此 apply 永远无法收敛：下一次计划总会显示新的差异，其中包括使用同一个编号的两行。现在，写入 `order` 只放置它自己这一行，而移动一行是一个单独的请求。请从 16 升级——如果你仍在 15，请先完成 15 → 16。

Terraform 和 OpenTofu 无需任何更改：提供程序只发送发生了变化的属性，因此已经发布的提供程序版本在服务器升级后也会收敛。下一次 apply 会把每一行放到配置的编号上，之后的计划为空。在仪表板中移动行的效果与以前相同。

### 你需要为 17 做什么

1. **如果 API 脚本通过写入某一行的 `order` 来移动它，请改为让它发送移动请求。** 对某一行的 `order` 执行 `PUT` 现在只放置该行：它经过的行不再让到一旁。要移动一行，请发送带有 `{ "placeOfId": "<id>" }` 的 `POST /api/<resource>/<id>/move`。该行会占据所指定行的位置，两者之间的行会朝被移动行原来所在的方向各移动一位，列表会按新的顺序重新编号为 1..n。
2. **如果 API 脚本在列表中间添加一行，请让它先创建该行，再移动它。** 以另一行已有的编号创建的行，现在会与那一行共用该编号，而不会把从那里开始的行往下推。创建该行时不要指定 `order`，这样它会排在最后一行之后，然后把它移动到它应排在其前面的那一行的位置。

### 17 中的其他变更

这些变更会改变升级后 OneUptime 的行为。如果你通过 API、Terraform 或 OpenTofu 为这些列表编号，或用周期性模板安排维护，请阅读它们。

:::details 阅读 17 中的其他变更
- **编号相同的行按其 ID 的顺序读取，编号中的空缺不会改变任何东西。** 列表中的两行可以在 apply 进行期间共用一个编号，如果配置给了它们同一个编号，则会一直共用；删除的行现在会留下空缺，而不是让后面的行往上移。编号相同的组和资源按其 ID 的顺序显示，层也按这种方式排序，层中的人员也按这种方式轮流值班。值班策略会按 ID 的顺序依次呼叫编号相同的两个级别：在 17 之前，第二个级别从不会被呼叫。策略的下一个级别是当前级别之后的第一个级别，而绝不是编号大一的那个级别。
- **周期性维护模板在时钟调整时保持其事件的时刻，每月模板保持其在月中的日期。** 模板的下一个事件曾是上一个事件加上固定的毫秒数：一天是 24 小时，一个月是 30.4375 天。因此，在会调整时钟的时区里，每天 02:00 的维护窗口整个冬季都在 01:00 运行，而每月 1 日的维护窗口则移到了 1 月 31 日，然后是 3 月 2 日。现在模板有了时区（**周期性** 步骤中的 **时区**），每个事件都是它的第一个事件在该时区的日历上按整日、整周、整月或整年推移的结果。新模板默认使用创建者的时区。所有已有模板都会设为 **UTC** ，也就是此前计算其事件所用的时区，因此它们即将到来的按小时、每天或每周的事件都不会移动；每月或每年的模板从下一个事件起，回到第一个事件在月中的日期和时刻。已创建的事件保持原来的时间。请打开每个时间原本按会调整夏令时的时钟设置的周期性模板，选择那个时区，并检查它的下一个事件：此后它的事件会在那里保持第一个事件的时刻。API 和 Terraform（`timezone`）接受 IANA 时区名称；创建时未指定时区的模板会使用创建者个人资料中的时区，由 API 密钥创建时则使用 UTC，不是时区的名称会被拒绝。请参阅 [周期性事件](/docs/scheduled-maintenance/templates#周期性事件)。
- **网络站点有了所有者，`Owned` 范围也会收窄它们。** 站点的人员和团队拥有该站点不健康时发出的警报；范围为 `Owned` 的权限（例如 `ProjectMember`）以前可以更改每个站点，现在只会更改和删除其人员或其团队拥有的站点。站点仍会被完整读取，因此任何站点都可以被选给设备。请把照看站点的人设为站点的所有者：在站点的**所有者**页面，或在**站点**列表的**批量操作**中使用**添加所有者**。请参阅[网络站点](/docs/monitor/network-sites)。
:::

## 从 OneUptime 15 → 16 升级

OneUptime 16 让它存储的更多机密对读取数据库转储或备份的人毫无用处，并让 OneUptime AI 关于私密事件或警报的代码工作只对可以读取该记录的人可见。探测器、代理、采集器、设备、Webhook 和身份提供商向 OneUptime 出示的密钥和令牌会被加密，SCIM Bearer 令牌以哈希值存储，并且只在创建时显示。Webhook 地址和 SNMP 凭据也会被加密，Webhook 日志只保留地址的主机。请从 15 升级——如果你仍在 14，请先完成 14 → 15。

升级会让你现有的密钥保持原样，因此在升级推出期间仍在运行的 15 的服务器会继续校验它们，一天后 Workers 会就地加密或哈希它们。升级到 16.0.0 会在运行时加密你现有的 Webhook 地址和 SNMP 凭据；从 16.0.0 之后的版本起，升级也会让它们保持写入时的原样，一天后由 Workers 加密。使用它们的探测器、代理、设备、脚本、Webhook 和身份提供商会继续工作，无需重新设置任何东西。

### 你需要为 16 做什么

1. **如果你用 Terraform 或 OpenTofu 管理 OneUptime，请将提供程序与服务器一起升级**（`terraform init -upgrade`：提供程序的版本跟随 OneUptime 的版本）。15 的提供程序会向 16 请求 SCIM 连接的 Bearer 令牌，而 16 不再提供它，因此 `terraform plan` 会在每个 `oneuptime_status_page_scim` 上失败。
2. **从你的 API 脚本的读取中去掉 16 不再提供的凭据。** 如果读取的 `select` 指定了 SCIM 连接的 `bearerToken`，该读取会被拒绝：SCIM Bearer 令牌只会在创建其连接的请求中显示。通知规则对其 Webhook 的 `webhookUrl` 的读取（通过 `userWebhook`）也会被拒绝，仅有查看者或设置查看者角色的密钥对网络设备旧版 `snmpV3Auth` 的读取也是如此。
3. **请将你的 Runner 与服务器一起更新。** 早于 16 的 Runner 不会收到关于私密事件或警报的修复拉取请求。
4. **尽快替换每台 15 的服务器，并且只在一天之内回滚。** 升级期间仍在运行的 15 的服务器会拒绝在 16 上创建或重置的密钥，并把加密的 Webhook 地址或 SNMP 凭据读成错误的值，因此在它被替换之前，使用它们的发送和轮询都会失败。升级一天后，Workers 会加密或哈希之前存储的密钥：在那之后回滚，15 将无法读取它们，因此请逐一重置密钥，并把新密钥交给使用旧密钥的地方。升级到 16.0.0 会在运行时加密所有 Webhook 地址和 SNMP 凭据：无论何时从它回滚，15 都无法读取它们，因此请重新输入它们，或者恢复升级前做的备份。从 16.0.0 之后的版本起，升级会让它们保持写入时的原样，并像密钥一样在一天后由 Workers 加密。请参阅 [16 中的其他变更](#16-中的其他变更)。

### 16 中的其他变更

这些变更会改变升级后 OneUptime 的行为。如果你使用 SCIM、Webhook、SNMP，或者使用 OneUptime AI 关于私密事件和警报的代码工作，请阅读它们。

:::details 阅读 16 中的其他变更
- **向 OneUptime 出示的密钥会被加密，SCIM Bearer 令牌以哈希值存储，并且只在创建时显示。** 探测器、Runner 和 AI 代理的密钥、遥测摄取密钥、IoT 设备的机密、监视器的机密密钥、工作流和 Runbook 的 Webhook 密钥、工作流的邮件密钥、状态页的嵌入令牌、数据产品的徽章令牌以及订阅者的退订令牌以前按原样存储，因此数据库转储或备份中包含所有这些密钥。现在每一个都加密存储，显示它的页面仍像以前一样显示它。SCIM Bearer 令牌以其哈希值存储：添加连接或使用 **重置 Bearer 令牌** 时只显示一次，请在那时复制；API 只在创建的响应中返回它，并拒绝 `select` 指定了 `bearerToken` 的读取。使用密钥的任何东西都无需重新设置：探测器、代理、采集器、设备、脚本、Webhook、徽章和身份提供商都会继续使用它们现有的密钥工作。升级会保留每个密钥的原样，并添加用于查找它的哈希值，因此升级期间仍在运行的较早版本的服务器会继续检查密钥；一天后，Workers 会就地加密或哈希之前存储的密钥。在那一天内创建或重置的密钥会立即以受保护的形式存储，较早版本的服务器会拒绝它，直到该服务器被替换。在那一天之后回滚到较早的版本，较早的版本无法读取受保护的密钥：请逐一重置它们，并把新密钥交给使用旧密钥的地方。
- **OneUptime AI 关于私密事件或警报的代码工作也遵循其所有者。** 从私密事件或警报的调查或其某个修复启动的 Code 任务、这些任务的回复及其拉取请求，以前会列给所有能读取该存储库任务的人。现在只有可以读取该记录的人才能读取，在 Code 的列表、筛选、搜索和计数中也是如此；记录被删除后，只有项目所有者和项目管理员可以读取。从私密记录打开拉取请求（通过 **打开修复拉取请求** 或 **向代码打开拉取请求**，或为事后分析的行动项打开）现在需要与批准它的修复相同的权限，且须通过拥有它的团队获得，在记录的页面上这些按钮会被锁定并说明原因。关于私密记录的修复拉取请求不再引用记录的标题或调查的分析，因为有权访问该存储库的每个人都能读取它；早于此版本的 Runner 不会收到这样的修复：请更新你的 Runner。请参阅[私密事件、警报和片段](/docs/permissions/index#私密事件警报和片段)。
- **带有私密事件或警报的代码工作也遵循其所有者的规则。** 以私密事件或警报为上下文请求的 Code 任务、在回复中添加了它的任务、事后分析中某个行动项的任务，以及 OneUptime AI 从私密记录的 AI 对话或从询问 AI 中就它提问时打开的拉取请求，以前所有能读取该存储库的任务和拉取请求的人都能读取。现在只有能读取它们所带的每条记录的人才能读取。升级会根据它们保存的内容关联现有的任务和拉取请求，但从询问 AI 打开的拉取请求除外，它仍像以前一样被读取。私密事件的行动项发出的请求现在只用编号称呼该事件。请参阅[私密事件、警报和片段](/docs/permissions/index#私密事件警报和片段)。
- **生产审查、聊天打开的拉取请求和修复显示也遵循私密记录的规则。** 在其中某个事件变为私密之前保存的生产审查，现在只向能读取该事件的人显示它。OneUptime AI 从聊天中打开的拉取请求，也带有聊天逐一打开或从列表中引用的私密事件和警报。异常的修复、调查的修复拉取请求、追踪的性能修复、修复对代码的拉取请求，以及 AI 洞察或性能剖析中某个函数正在进行的修复，现在会在任务带有你无法打开的私密记录时说明该任务已隐藏，而不是显示其进展。请参阅[私密事件、警报和片段](/docs/permissions/index#私密事件警报和片段)。
- **Webhook 地址和 SNMP 凭据以加密形式存储，日志只按主机保留 Webhook 的地址。** Slack、Microsoft Teams 或 Discord 的 Webhook 在地址中带有密钥，SNMP 团体字符串或 v3 密钥可以打开其所属的设备，因此数据库转储或备份中保存的都是可以直接使用的值。现在，状态页订阅者的 Slack、Microsoft Teams 和 Webhook 订阅地址、Webhook 通知方式、OpenStack 项目通知和自定义通知渠道的地址、渠道的签名密钥，以及网络设备和发现扫描的 SNMP 凭据，都以加密形式存储。升级到 16.0.0 会在运行时加密你已有的这些值，其后的版本则如下一条所说，在升级一天后加密；每一次通知、轮询、扫描和导入都会继续按原样使用它们。项目的 Webhook 日志只保留地址的协议和主机（`https://hooks.slack.com/•••`），升级之前的日志也是如此；值班日志用 Webhook 的名称而不是地址来指明通知发往何处。升级到 16.0.0 时，升级期间仍在运行的旧版本服务器会把加密的地址或凭据读成错误的值，因此在它被替换之前，它的发送和轮询都会失败；它在此期间保存的值会按原样存储，直到下次保存，或直到 16.0.0 之后的版本将其加密。
- **从 16.0.0 之后的版本起，Webhook 地址和 SNMP 凭据会在升级一天后加密，因此在升级推出期间，15 的服务器会继续使用它们。** 从 15 升级到这样的版本时，升级会让你现有的值保持写入时的原样：在升级推出期间仍在运行的 15 的服务器（在 Kubernetes 上，迁移运行期间旧的 Pod 仍在响应）会继续用它们发送通知和 Webhook，并继续轮询设备。一天后，Workers 会就地加密每一个值，包括那台服务器在此期间保存的值，并且对它记入日志的 Webhook 地址只保留主机。在那一天里保存的地址或凭据会立即以加密形式存储，15 的服务器在被替换之前无法使用它。在那一天之内回滚，15 能读取升级前存储的每一个地址和凭据；在那之后回滚，它无法读取它们：请恢复升级前做的备份，或者重新输入每一个值。在已升级到 16.0.0 的安装上，16.0.0 在运行时已加密了它们，其后的版本会让每个已加密的值保持原样，并由 Workers 加密在 16.0.0 推出期间 15 的服务器按写入时的原样保存的值。Workers 还会加密在升级到 15 推出期间，14 的服务器按写入时的原样保存的凭据和证书密钥。SNMP v3 凭据只在旧的 `snmpV3Auth` 对象中的网络设备会重新通过 SNMP 遍历，而不再只被 ping：升级到 16.0.0 之后的版本时，会把它们移到设备的 v3 字段中，设备的设置会显示它们。项目的 Twilio 身份验证令牌又可以最多有 500 个字符了：超过大约 350 个字符的令牌曾被拒绝。
- **通过 API 或 Terraform 创建的新值班策略通知规则从“仅关键更新”开始。** 值班策略的 Slack、Microsoft Teams 或 Mattermost 规则只有在其规则页面上创建时，才从当前值班人员以及何时无人值班开始；通过 API 或 Terraform 创建且未包含 `updatesToPost` 的规则会发布所有更新。现在这类规则同样从 `["OnCallNow", "NobodyOnCall"]` 开始，未包含 `updatesToPost` 的编辑会保留规则发布的更新，因此从不设置它的 Terraform 配置不会在下次更改时让规则改为发布所有更新。已有的规则不会改变。若要让新规则发布所有更新，请发送 `"updatesToPost": null`。请参阅[值班消息](/docs/workspace-connections/slack#值班消息)。
- **入站请求监视器的后台检查现在只读取按原样到达的请求。** 从 14.0.106 起，入站请求监视器会把最新请求保留两份：一份是按原样到达的请求，由每 30 秒运行一次的检查重新评估；另一份是概览、API 和其他所有读者拿到的副本，其中的机密和个人数据已被遮盖。此前检查会读取这两份，这样在升级期间，早于 14.0.106 的服务器按原样只保留了一份的请求，它仍能评估并遮盖。现在它只读取按原样到达的请求，从读取两份变为读取一份，并像以前一样评估。从 15 升级无需任何操作：自 14.0.106 起的每个版本都会以这两种方式保留每个请求。
:::

## 从 OneUptime 14 → 15 升级

OneUptime 15 让它存储的机密对读取数据库转储或备份的人毫无用处，并让私密事件、警报和片段只属于拥有它们的人。主 API 密钥和项目的 API 密钥以哈希值存储，只在创建时显示；项目为邮件、聊天应用、Webhook 和自定义域名保存的凭据会被加密，并且无法再读回。关于私密记录的呼叫、Runbook 和修复从其所有者那里获得权限，工作流也不再对私密记录执行操作。请从 14 升级——如果你仍在 13，请先完成 13 → 14。

升级会对你现有的密钥进行哈希，并加密你现有的凭据，因此使用它们的脚本、集成和聊天应用无需任何更改即可继续工作。

### 你需要为 15 做什么

1. **如果你在管理员仪表板上查看主 API 密钥，请在升级前复制它。** 从 15 起，该页面不再显示密钥，而创建新密钥会使旧密钥失效。保存在密钥管理器中的密钥无需任何操作。
2. **如果你用 Terraform 或 OpenTofu 管理 OneUptime，请将提供程序与服务器一起升级**（`terraform init -upgrade`：提供程序的版本跟随 OneUptime 的版本）。14 的提供程序会请求 15 不再提供的凭据，因此 `terraform plan` 会在每个 `oneuptime_smtp_config` 以及状态页、仪表板和表单的域名上失败，而且提供程序会在下一次 refresh 时丢失它所创建的 API 密钥的 `api_key`。
3. **从你的 API 脚本的读取中去掉 15 不再提供的凭据。** 如果读取的 `select` 指定了项目 SMTP 配置的 `password`、`clientSecret`、`amazonSesSecretAccessKey`、`sendgridApiKey`、`mailgunApiKey`、`postmarkServerToken` 或 `resendApiKey`，或者自定义域名的 `customCertificateKey`，该读取会被拒绝。API 密钥只会在创建或重置它的请求中显示。
4. **如果服务器通过代理访问互联网，请让代理能够访问你的身份提供商、日历、MCP 服务器和备份存储。** OIDC 单点登录、外部日历、MCP 服务器和备份现在会像服务器通过 HTTP 进行的其他连接一样，使用 `HTTPS_PROXY`、`HTTP_PROXY` 或 `ALL_PROXY` 中设置的代理。请把代理无法访问的主机，例如你自己网络上的 Keycloak、Exchange 服务器或 MinIO，列在 `NO_PROXY` 中。请参阅 [其他出站连接](/docs/self-hosted/private-network-access#其他出站连接)。
5. **检查发送方发送纯文本的入站请求监视器的条件。** 15 会把不是 JSON 的 `text/plain` 请求体读作文本本身，而 14 把它读作 `{}`，因此在默认条件下，只要文本包含 `error`，这样的监视器就会变为离线并打开一个事件：不仅是 `backup failed: error 42`，`0 errors` 也会如此。工作流的请求体现在也是该文本。请参阅 [发送请求体](/docs/monitor/incoming-request-monitor#发送请求体)。
6. **为拥有私密事件、警报和片段的团队授予其成员呼叫和运行 Runbook 所用的权限，并把工作流对私密记录所做的事移到别处。** 关于私密记录的呼叫、在其上运行 Runbook，以及处理 OneUptime AI 为它提出的修复，现在从拥有它的团队和被指定为其所有者的人员那里获得权限，工作流步骤也不再查看或更改私密记录。请参阅 [15 中的其他变更](#15-中的其他变更)。
7. **尽快替换每台 14 的服务器。** 升级到 15 会就地加密项目为邮件、聊天应用和 Webhook 保存的凭据，以及自定义域的证书密钥（从 14.1 之前的 14 版本升级时，还包括服务器自己的邮件、短信和电话凭据；从 14.0.56 之前的版本升级时，还包括项目的 Twilio 身份验证令牌）。在此期间仍在运行的 14 的服务器会把它们读成错误的值，因此在它被替换之前，它发送的邮件、短信、电话、聊天消息和 Webhook 都会失败，它提供服务的自定义域的 HTTPS 也可能失败：在 Kubernetes 上，旧的 Pod 会一直响应到新的 Pod 就绪，使用 `migrate.hook: true` 时在所有迁移期间也会响应。回滚到 14 后，服务器无法读取它们：请恢复升级前做的备份，或者重新输入它们。

### 15 中的其他变更

这些变更会改变升级后 OneUptime 的行为。如果你使用主 API 密钥、项目 API 密钥或 Terraform，或者使用私密事件、警报和片段，请阅读它们。

:::details 阅读 15 中的其他变更
- **主 API 密钥以哈希值存储，并且只在创建时显示。** 此密钥拥有所有项目的 root 访问权限，以前按原样存储，因此数据库转储或备份中包含一个可用的密钥。现在只存储它的哈希值，升级会对你现有的密钥进行哈希：使用它的脚本和集成无需任何更改即可继续工作。 **管理员仪表板 > 设置 > API 密钥** 不再显示密钥：它只说明是否已设置密钥， **创建密钥** 或 **重置密钥** 会显示一次新密钥，请在那时复制。如果你是在该页面上查看密钥，而不是将其保存在密钥管理器中，请在升级前复制它：升级后， **重置密钥** 会创建一个新密钥，旧密钥随即失效。新密钥立即生效， **已启用** 可将其关闭。API 不再返回 `masterApiKey`，并拒绝通过它写入的密钥。回滚到较早的版本后，页面会显示密钥的哈希值，而它不是密钥：请在那里生成一个新密钥。
- **项目的 API 密钥以哈希值存储，并且每个密钥只在创建时显示。** 密钥以前按原样存储，因此数据库转储或备份中包含每个项目的可用密钥。现在只存储它的哈希值，升级会对你现有的密钥进行哈希：使用这些密钥登录的脚本、集成和 Terraform 配置无需任何更改即可继续工作。 **项目设置 → 高级 → API 密钥** 会在新密钥创建或重置时显示一次，请在那时复制，并在原处显示每个密钥的结尾字符。API 不再读回密钥：创建的响应会返回一次密钥， `POST /api-key/:id/reset-key` 会创建一个新密钥。如果你用 Terraform 或 OpenTofu 管理 API 密钥，请将提供程序与服务器一起升级：它会把创建响应中的 `api_key` 保存在 state 中，而较早的提供程序会在下一次 refresh 时将其清空；导入的密钥和 `oneuptime_api_key` 数据源一样，没有密钥值。升级期间仍在运行的较早版本的服务器会在密钥被哈希后拒绝它们，直到它被替换。回滚到较早的版本后，每个密钥都会被替换为一个新密钥，并显示在它的页面上：请把它交给使用旧密钥的地方。
- **针对私密记录所做的操作也遵循其所有者，工作流不会对私密记录执行操作。** 就私密事件、警报或片段呼叫人员（**执行值班策略**、**立即呼叫**，以及从 Slack、Microsoft Teams、Mattermost 或 OneUptime AI 呼叫）、启动与之关联的 Runbook 或推进该运行，以及批准、试运行或驳回 OneUptime AI 为它提出的修复，现在与更改该记录一样，从拥有它的团队、被指定为其所有者的人员，或项目所有者和项目管理员那里获得权限。其他任何人都会被拒绝并告知原因，在记录页面上这些按钮会被锁定并说明原因。它的值班策略运行、Runbook 运行和修复，以及关于它的电子邮件、短信、电话、推送通知、WhatsApp、Telegram、Slack 和 Microsoft Teams 消息、Webhook 和 AI 请求的日志，现在只有可以读取它的人才能读取。工作流步骤不再查看或更改私密记录或其所属内容，工作流也不再因这样的记录而启动。请为拥有私密记录的团队授予其成员应使用的呼叫和 Runbook 权限，并把工作流对私密记录所做的事交给某个人，或交给该记录自身的值班规则和通知规则。请参阅[私密事件、警报和片段](/docs/permissions/index#私密事件警报和片段)。
- **Runbook 运行和修复会随其事件或警报一起删除，其他记录只向可以读取私密记录的人显示它。** 现在删除事件或警报时，无论以何种方式删除，除了原本就会删除的备注、值班策略运行和日志之外，它的 Runbook 运行和 OneUptime AI 为它提出的修复也会被删除。升级会删除此前已经比其事件或警报留存得更久的 Runbook 运行和修复：既不指向事件也不指向警报的每个修复、这些修复启动的运行，以及由 Runbook 规则或自动修复启动、且不指向任何事件、警报或维护事件的运行。提及私密事件、警报或片段但不属于它的记录，例如 Data Security 问题、安全案例、表单提交或会话回放，现在只向可以读取该记录的人显示它的标题和其他字段。 Runner 为关于私密记录的 Runbook 运行或修复执行的命令及其输出，现在只有可以读取该记录的人才能读取，已删除修复的命令只有项目所有者和项目管理员可以读取。 OneUptime AI 为聊天运行的命令，现在只有提问的人才能读取；关于私密记录的调查的命令，只有可以读取该记录的人才能读取。 请参阅[私密事件、警报和片段](/docs/permissions/index#私密事件警报和片段)。
:::

## 从 OneUptime 13 → 14 升级

OneUptime 14 将应用程序分为两个版本，你拉取的镜像决定你运行哪一个。**Community Edition**（Apache-2.0，标签 `release` 和 `<version>`）包含 SAML SSO、OpenID Connect、全局 SSO 和“Require SSO to sign in”。它不包含仓库的 `ee/` 目录，因此 SCIM 预配、团队合规设置、审计日志、管理员仪表板的 **健康状况** 仪表板以及管理员仪表板的 **查询控制台** 根本不在该镜像中。**Enterprise Edition**（标签 `enterprise-release` 和 `enterprise-<version>`）包含它们，并在运行时检查 Enterprise 许可证，这是 OneUptime 13 从未做过的。单点登录不依赖该许可证。

上面的 [Community Edition 与 Enterprise Edition 镜像](#community-edition-与-enterprise-edition-镜像) 是此变更的参考：每个版本包含什么、每种部署方式要设置什么，以及许可证起什么作用。本节是升级本身。请从 13 升级——如果你仍在 12，请先完成 12 → 13。

无论哪个版本，都不会删除任何内容。单点登录在两个版本中的工作方式相同：你的 SSO 和 OIDC 配置以及“Require SSO to sign in”设置都会原样保留。你的 SCIM 配置和迄今为止记录的审计日志都保留在数据库中。Community Edition 只是不提供它们，而无论朝哪个方向切换版本都不需要迁移。

### 你需要做什么

1. **决定此安装运行哪个版本。** 如果你使用 SCIM 预配、团队合规设置或审计日志，或者需要管理员仪表板的 **健康状况** 仪表板，那就是 Enterprise Edition。否则无需决定：Community Edition 就是你现在使用的版本，它包含 SAML SSO 和 OpenID Connect。
2. **使用 Helm 时，在 values 文件中设置版本:** `image.type: enterprise-edition`（默认值为 `community-edition`）。不要改动 `image.tag`——chart 会自行添加 `enterprise-` 前缀，因此 `image.tag: release` 会拉取 `oneuptime/app:enterprise-release`。这个值不是新的。如果你已经在使用 `enterprise-edition`，则无需更改：你已经拉取的标签现在包含 `ee/`。
3. **使用 Docker Compose 时，在 `config.env` 中设置 `APP_TAG=enterprise-release`**（或用 `enterprise-<version>` 固定版本）。`APP_TAG=release` 是 Community 镜像。这是唯一会让 13 上的安装停下来的一项：在 13 上，使用 Compose 的 Enterprise 安装是 `APP_TAG=release` 加上 `IS_ENTERPRISE_EDITION=true`，而现在这种组合会 **拒绝启动**，而不是以 SCIM 预配和审计日志记录被悄悄停止的 Community Edition 身份启动。只要 `IS_ENTERPRISE_EDITION=true`，`npm run update` 就会替你重写 `APP_TAG`（`release` 变为 `enterprise-release`，固定的 `13.0.8` 变为 `enterprise-13.0.8`），并输出它所做的更改。如果你改为手动拉取镜像，请先自己设置 `APP_TAG`。
4. **在 Enterprise Edition 上激活许可证。** 没有许可证的安装从其首次启动 Enterprise Edition 起获得 14 天的试用期——对升级来说，这一天是你升级的那天，而不是你第一次安装 OneUptime 的那天。主管理员可以在管理员仪表板的 设置 > 许可证 中激活它；与网络隔离的安装则使用签名令牌激活。请参阅 [许可](/docs/self-hosted/enterprise#许可)。
5. **如果此安装将运行 Community Edition，而你的身份提供商通过 SCIM 取消预配用户，请在升级前检查谁拥有访问权限。** SCIM 取消预配会停止，因此你在身份提供商中移除的人会保留他们的 OneUptime 帐户；除非“Require SSO to sign in”适用于他们，否则任何仍能访问这些帐户邮箱的人都可以通过“忘记密码”设置密码并登录。请先移除这些用户：[从 Enterprise 切换到 Community](/docs/self-hosted/enterprise#从-enterprise-切换到-community)。
6. **如果你使用 Ping、Port 或 SSL 监视器监视 IPv6 地址，请在升级后重新保存这些监视器。** 在 14 之前保存的目标可能被截断存储——请参阅 [IPv6 的 Ping、Port 和 SSL 监视器](#ipv6-的-pingport-和-ssl-监视器)。
7. **如果 OneUptime AI 会修复你存储库中的代码，请保持全局 Runner 开启。** 它现在负责原先由共享 Runner 执行的 AI 代码修复，Docker Compose 的 `runner` 服务和 chart 的 `runner` 部署都已不复存在。如果你设置了 `GLOBAL_RUNNER_REPLICAS=0` 或 `globalRunner.enabled: false`，请重新开启它，或在 Code 中为这些存储库[选择你自己的 Runner](/docs/ai/ai-agent#选择存储库的-runner)。在 Helm 上，请从你的 values 中删除 `runner:`，并把 `runner.keda` 移到 `globalRunner.keda`。

### 版本：哪些变了，哪些没变

| | 直到 13 | 从 14 起 |
| --- | --- | --- |
| 企业代码 | 在每个镜像中；由 `IS_ENTERPRISE_EDITION=true` 开启 | 在 `ee/` 中，且只在 `enterprise-` 镜像中 |
| Helm 中的选择器 | `image.type` | `image.type`——未变，但镜像现在不同了 |
| Compose 中的选择器 | `IS_ENTERPRISE_EDITION=true` | `APP_TAG=enterprise-release` |
| Enterprise 许可证 | 运行时从不检查 | 启动时和每天一次检查 |
| SSO 和 OIDC 端点 | 两个版本中路径相同 | 两个版本中路径相同，与许可证状态无关 |
| SCIM 端点 | 两个版本中路径相同 | Enterprise 上路径相同；Community 上为 `404` |
| 你的企业配置 | 存储并应用 | 两种情况下都存储，在 Enterprise 上应用 |

会运行一个迁移：在只有一行的 `GlobalConfig` 表上添加一个可为空的列 `enterpriseEditionFirstSeenAt`，因此是即时完成的。没有 ClickHouse 迁移，不会删除任何内容，无论朝哪个方向切换版本都不需要迁移。

### Enterprise Edition 上的许可证时间线

- **没有许可证的安装** 运行 14 天的试用期，从首次启动 Enterprise Edition 起计算。试用期内所有企业功能都能使用，版本标签会在试用期结束前发出提醒。试用期用于评估：在生产环境中使用 Enterprise Edition 需要依据 OneUptime Enterprise License 的订阅。
- **到期的许可证** 自到期日起有 30 天的宽限期，期间所有企业功能都能使用，版本标签会发出提醒。
- **试用期结束后，或宽限期结束后**，直到激活许可证为止：来自你的身份提供商的 SCIM 请求会被拒绝，审计日志记录会停止记录。企业配置变为只读——你仍然可以查看和删除它，并重置 SCIM 持有者令牌，这正是处理事件时需要的——管理员仪表板的 Health 仪表板和 Query Console 会被锁定。
- **不会删除任何内容，核心监控也从不受影响。** 监视器、警报、事件、值班、状态页和遥测都不受许可证限制，登录也一样：通过 SSO 和 OIDC 登录、“Require SSO to sign in”，以及包括主管理员在内的所有用户的密码登录，在任何许可证状态下都一样工作。激活许可证会使用你已有的配置恢复 SCIM 预配和审计日志记录，无需重启。
- **你已有的许可证密钥会被接受**，作为“unverified”许可证：它的到期日和席位上限来自许可证服务器已经告知此安装的信息，并在该到期日之后同样获得 30 天的宽限期。今后签发的许可证都经过签名，由应用程序自行验证。此次升级不需要新的密钥。
- **此安装从未记录过到期日的密钥** 在试用期内会继续工作，而不会停止。许可证服务器分别写入密钥和到期日，因此一个安装可能拥有从未被告知到期日的密钥。这样的安装与没有许可证的安装完全一样对待：在从首次启动 Enterprise Edition 起计算的 14 天试用期内，所有企业功能都能使用；试用期结束后，停止的功能与上面相同。许可证处于此状态时不强制执行席位上限，因为该安装持有的许可证记录本来就不完整。主管理员在 设置 > 许可证 中重新激活许可证，或每日许可证同步从 oneuptime.com 取回到期日，都会在无需重启的情况下将其恢复。

完整的状态表见 [许可证过期或缺失时](/docs/self-hosted/enterprise#许可证过期或缺失时)。

### Docker Compose：选择镜像标签

```bash
git checkout release # Please make sure you're on release branch.
git pull
npm run update
```

- **只要 `IS_ENTERPRISE_EDITION=true`，`npm run update` 就会移动 `APP_TAG`**，将其改为同一版本的 Enterprise 镜像，并输出它所做的更改。它会保留你的注释和引号，不会改动已经是 `enterprise-` 标签的 `APP_TAG`，第二次运行时不做任何更改。
- **手动拉取镜像会跳过这一步**，此时应用程序会在启动时退出，并给出准确说明要设置什么的错误：要保留 Enterprise Edition，设置 `APP_TAG=enterprise-<version>`；要运行 Community Edition，设置 `IS_ENTERPRISE_EDITION=false`。
- **要有意切换到 Community Edition**，请设置 `APP_TAG=release` 和 `IS_ENTERPRISE_EDITION=false`。如果你的身份提供商通过 SCIM 取消预配用户，请先阅读上面的第 5 点。
- 对于此版本，`config.env` 中无需更改其他任何内容。

### Helm：选择镜像类型

```bash
helm repo update
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

- **已经使用 `image.type: enterprise-edition` 的安装无需更改任何值。** chart 早已为标签添加前缀；新的变化是 `enterprise-` 镜像包含 `ee/`。从此版本起，按照上面的时间线对它应用许可证。
- **`image.tag: release` 是默认值**，因此停留在浮动标签上的 chart 会在下一次升级时转到 14，无需更改任何值。如果该安装在 `community-edition` 上配置了 SCIM，请在同一次升级中设置 `image.type: enterprise-edition`。
- **chart 仍然会输出 `IS_ENTERPRISE_EDITION`**，它由 `image.type` 推导而来，因此两者永远不会不一致。它不控制任何东西。在 Community 镜像上通过 `extraEnv` 将其强制设为 `true`，只会让应用程序拒绝启动。永远不要通过 chart 设置 `ONEUPTIME_EDITION`。
- **chart 的探测器重新遵循 `probes.<key>.allowPrivateNetworkMonitors`**（[#3879](https://github.com/OneUptime/oneuptime/issues/3879)）。除非你设置它，否则什么都不会改变——默认值仍为 `false`——并且它适用于实例上所有项目的监视器，因为 chart 的探测器是全局探测器。无论你设置什么，回环地址、链路本地地址和 `169.254.169.254` 都保持被阻止。

### 14 中的其他变更

这些变更会改变升级后 OneUptime 的行为，大多数不需要你做任何事。如果你使用由单项权限组成的自定义角色或 API 密钥、事件、警报或维护的自定义状态、Terraform 或 API、SSO，或者 Slack 和 Microsoft Teams 应用，或者你的服务器没有可用的邮件服务器，请阅读它们。

:::details 阅读 14 中的其他变更
- **OTLP 接收只在队列接受批次之后才确认该批次。** 13 先响应 `200`，之后才入队，因此被队列拒绝的批次会悄悄丢失。14 改为响应 `503` 并附带 `Telemetry queue unavailable. Please retry.`，gRPC 端点返回 `UNAVAILABLE`；两者都可以重试，导出器也会重试。这适用于日志、指标、追踪和性能剖析数据。你无需做任何事，但以前数据会消失的地方，现在能看到导出器的重试和队列的背压——如果你在规划接收容量，这一点值得了解。
- **管理员仪表板的 Health 仪表板和 Query Console 需要 Enterprise Edition**，PostgreSQL 和 Valkey 的健康警报也一样。在 13 中，仅凭 `IS_ENTERPRISE_EDITION=true` 就能使用它们，因此对于曾使用它们的 Community 安装来说，这是可见的功能损失。ClickHouse 容量监控及其清理、迁移状态、全局探测器和支持包在两个版本中都有。
- **通过探测器代理访问 IP 地址的 HTTPS 监视器重新可以工作了。** 探测器过去把 IP 作为 TLS 服务器名称发送，而这不是有效的服务器名称，Node 会直接拒绝，因此在设置了 `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` 的全局探测器上，监视 `https://<private IP>` 的监视器会在握手时失败。现在探测器对 IP 目标省略服务器名称，并根据 IP 本身验证证书。主机名目标不变。
- **`oneuptime` CLI 会报告其真实版本**，`--version` 返回真实版本而不是占位符。
- **新的警报或片段从其创建时指定的状态开始。** API、Terraform（`current_alert_state_id`、`current_incident_state_id`）和工作流可以像仪表板的 **初始状态** 字段那样，指定警报、警报片段或事件片段开始时的状态。以前该状态会被项目的创建状态替换；设置了它的 Terraform 配置会得到与计划不同的值。未指定状态的创建仍从创建状态开始，其他项目的状态会被拒绝。请参阅 [新记录开始时的状态](/docs/api-reference/api-reference#新记录的初始状态)。
- **创建时就已确认或已解决的记录不会呼叫任何人。** 通过 **初始状态**、模板的起始状态、API、Terraform 或工作流以较后状态创建的事件、警报或片段，不再运行其值班策略；它的动态会改为说明这一点。以已解决状态创建的记录也不再被分组到片段中、被补救、被 OneUptime AI 调查，或获得 Slack 或 Microsoft Teams 频道；以已解决状态创建的事件不会改动其监视器的状态和监控，也不会启动 SLA。以已确认状态创建的记录会以已响应的状态启动其 SLA。在创建状态下创建的记录（例如监视器打开的所有记录）不变。请参阅 [声明时已确认或已解决](/docs/incidents/declaring-incidents#声明时即已确认或已解决)。
- **位于已解决状态之后的状态在任何地方都算作已解决。** 处于你放在已解决状态之后的状态（例如 **已解决** 下方的 **Closed** 状态）中的事件、警报或片段，过去在某些地方算作已解决，在另一些地方算作未解决。现在它们都遵循同一条规则：项目的已解决状态及其之后的每个状态都是已解决。处于这种状态的记录会从 **活动事件** 和 **活动警报** 列表及其侧边菜单计数、仪表板的事件和警报列表、活动片段以及移动应用的未解决记录列表中移除；Slack 和 Microsoft Teams 摘要会将它们算作已解决，状态页时间线会将这样的行显示为已解决。其事件或警报处于这种状态的监视器或 SLO 消耗速率规则，下次触发时会打开一个新的，而过去它会认为旧的仍未解决。将事件直接移到这种状态会像 **已解决** 一样解决它，而将其移过 **已解决** 不再重新打开片段，也不再为该事件启动新的 SLA。自定义状态都位于已解决状态之上的项目不会看到任何变化。请参阅 [活动事件列表](/docs/incidents/states-and-severities#活动事件列表)。
- **位于已确认状态之后的状态在任何地方都算作已确认。** 处于你放在已确认和已解决状态之间的状态（例如 **已确认** 下方的 **Investigating** 状态）中的事件、警报或片段，已经会停止值班呼叫，但移动应用和 Microsoft Teams 仍为其提供 **Acknowledge**，而在该状态下确认警报或片段（从 Teams、Slack 或值班页面）会把它移回 **已确认**。现在它们都遵循同一条规则：项目的已确认状态、其之后的每个状态以及已解决状态都算作已确认。这类记录在任何地方都不再提供 **Acknowledge**，确认它会被拒绝（"... is already acknowledged."）而不是将其移回；为它确认自己呼叫的响应者只是完成该呼叫。将记录直接移到这种状态现在会把事件的 SLA 标记为已响应——过去它会保持未响应直到事件解决，可能违反响应目标——并在概览的确认用时、**Time to Acknowledge** 指标、测量以及 Slack 和 Microsoft Teams 摘要的 MTTA 中算作对它的确认。未经确认就被解决的记录现在在解决时算作已确认，正如概览早已显示的那样。**已确认** 列表筛选器也会显示处于这些状态的记录，**Time in State** 指标的 `isAcknowledgedState` 属性对它们为 `true`。自定义状态都位于已确认状态之上的项目不会看到任何变化。请参阅 [确认会做什么](/docs/incidents/states-and-severities#确认会做什么)。
- **片段按照事件和警报所遵循的规则在状态间移动。** 事件片段或警报片段过去可以从仪表板的状态时间线、Slack、Microsoft Teams、API 或 Terraform 被移回其状态列表的上方——例如把已解决的片段移回 **已确认**——并且这一移动会传递到它的事件或警报。现在，移到按顺序位于片段当前状态之前的状态会被拒绝，错误与事件得到的相同（"Episode cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of incident states."），并且什么都不会改变。分组规则的 **重新打开最近解决的片段** 选项仍会重新打开片段，作为 OneUptime 自己的移动。要更正误设的状态，请像对事件那样从片段的状态时间线中删除该行；片段会回到其最后剩余行的状态，删除使其解决的那一行会清除其解决时间。片段只会把它的每个事件或警报移到它们自己的状态会去的地方：已经处于该状态或更后状态的，保持不动。
- **写入记录的当前状态也遵循同一规则。** 通过 API 或 Terraform（`currentIncidentStateId`、`currentAlertStateId`、`currentScheduledMaintenanceStateId`）更新事件、警报、片段或维护事件的当前状态时，如果这会把记录移回其列表的上方，就会在保存任何内容之前以同样的错误被拒绝。过去写入会先到达记录，然后状态时间线才拒绝它，使记录停留在其时间线从未有过的状态。现在写入事件片段的状态会将其记录到片段的状态时间线并移动其事件，就像写入警报片段的状态早已做到的那样。设置较早状态的 Terraform 计划会在 apply 时失败；请按顺序设置状态，或用状态时间线的一行来更改状态。
- **Slack 和 Microsoft Teams 中的 Change State 只提供记录接下来可以进入的状态。** 处于它能到达的最后一个状态的记录会收到回复"There is no later state to move this incident to."，而不是一个每个选项都会被拒绝的表单。仪表板页眉中的 **将状态更改为** 菜单遵循同一规则。
- **被移回列表上方的维护事件的错误现在与其他错误的写法一致:** "Scheduled Maintenance cannot transition to Scheduled state from Ongoing state because Scheduled is before Ongoing in the order of scheduled maintenance states."（过去写的是 `ScheduledMaintenance` 和 `scheduledMaintenance states`）。比对旧文本的脚本需要改用新文本。请参阅 [顺序是真正的约束](/docs/incidents/states-and-severities#顺序是真正的约束而不是显示偏好)。
- **解决事件只会交还它所持有的监视器。** OneUptime 现在会记录事件是否持有其监视器的状态。已经解决过一次又被重新打开的事件，再次解决时不再把其监视器恢复为正常运行，因此监视器在此期间获得的状态——来自其探测器、维护或手动设置——会保留；在事件打开期间更改其监视器或它为监视器设置的状态，会让它再次持有这些监视器。升级前的事件会像以往一样，在下次解决时交还其监视器。请参阅 [解决会做什么](/docs/incidents/states-and-severities#解决会做什么)。
- **事件或警报所属的片段只能通过片段的成员来设置。** `incidentEpisodeId` 和 `alertEpisodeId`（以及关系 `incidentEpisode` 和 `alertEpisode`）是只读的。API、Terraform（`incident_episode_id`、`alert_episode_id`）、MCP 工具和工作流过去可以在不把记录加入片段的情况下写入它们：片段概览会因此列出其 **成员** 页面中没有的事件或警报，而设置了片段创建的记录从不会被分组。现在发送其中之一的创建或更新会被拒绝，并附带一条指向片段成员的消息：使用 `POST /api/incident-episode-member`（或 `/api/alert-episode-member`）添加记录，删除该成员即可将其移出，片段引用会随之变化。读取不变。设置了 `incident_episode_id` 或 `alert_episode_id` 的 Terraform 配置，在你升级提供程序后就必须将其移除，因为提供程序现在只读取它们；成员关系由资源 `oneuptime_incident_episode_member` 和 `oneuptime_alert_episode_member` 管理。请参阅 [事件或警报所在的片段](/docs/api-reference/api-reference#事件或警报所在的片段)。
- **新的来电升级规则响铃 20 秒，而不是 30 秒。** 许多电话会在 30 秒内把未接来电转到语音信箱，而语音信箱一旦接听，通话就在那里结束，不会转给下一条规则。仪表板的 **响铃时长（秒）** 字段、API（`escalateAfterSeconds`）和 Terraform 提供程序（`escalate_after_seconds`）现在以 20 开始新规则。已有的规则保留其响铃时长：升级只更改该列的默认值。省略 `escalate_after_seconds` 的 Terraform 配置在你升级提供程序后，会为它管理的规则计划 `30 -> 20`；要保持 30，请设置 `escalate_after_seconds = 30`。请参阅 [来电策略](/docs/on-call/incoming-call-policy)。
- **Slack 和 Microsoft Teams 摘要在时钟调整时保持其一天中的时间。** 摘要现在有一个时区，其计划按该时钟读取。到目前为止它是按 UTC 读取的，因此在柏林设定为 09:00 的摘要，在恢复冬令时后会在当地 08:00 送达。升级会为每个现有摘要设置其创建者个人资料中的时区，也就是仪表板为它显示的时钟；如果它没有带时区的创建者（由 API 密钥创建），则设置为 UTC，也就是它迄今为止的读取方式。升级期间下一次发送不会偏移；从下一次发送起，偏移了一小时的摘要会回到其第一次摘要的时间，而在 29 日到 31 日发送的月度摘要不再滑到 28 日。API 和 Terraform（`timezone`）接受 IANA 时区名称；创建时未指定时区的摘要会采用其创建者个人资料中的时区，由 API 密钥创建时则采用 UTC，不是时区的名称会被拒绝。请参阅 [摘要](/docs/workspace-connections/slack#摘要)。
- **事件或警报动态中的“已更新”条目只记录发生了变化的内容。** 只更改标题后保存 **事件详情** 卡片，或者 API 客户端、工作流或脚本把事件或警报原样写回，过去都会添加一个条目，重复它所带的标题、描述、根本原因、补救说明和标签——同时还会发布到该事件或警报的 Slack 和 Microsoft Teams 频道——而每次带有标签或 **发送提醒** 开关的写入，即使什么都没变，也会重新开始提醒间隔，因此经常被编辑的事件会不断推迟其提醒。现在每个发生变化的值写一行，没有改变任何内容的保存则什么都不写；只有在严重程度或标签变化，或切换 **发送提醒** 时，才会重新应用提醒规则并重新开始间隔。读起来相同的文本视为相同（不计换行和首尾空白），标签视为顺序无关的同一集合。警报现在也会记录在其页面上更改的根本原因——过去除非标题一起更改，否则会丢失——以及被清空的描述、根本原因或补救说明。移除所有标签会记录为"All labels removed."。请参阅 [动态记录什么](/docs/incidents/notes-owners-and-feed#信息流记录什么)。
- **维护事件或监视器动态中的“已更新”条目同样只记录发生了变化的内容。** 未做任何更改就保存事件的 **维护详情** 或 **受影响的资源** 卡片或监视器的详情，或者 API 客户端、工作流、Terraform 或脚本把事件或监视器原样写回，过去都会添加一个条目，重复它所带的标题（监视器的名称）、时间窗口、描述、提醒、状态页、受影响的资源和标签——同时还会发布到其 Slack 和 Microsoft Teams 频道——而每次带有事件标签或其 **发送提醒** 开关的写入都会重新开始其提醒间隔。现在每个发生变化的值写一行，没有改变任何内容的保存则什么都不写；只有在事件的标签变化或切换 **发送提醒** 时，才会重新应用其提醒规则。时间只要表示同一时刻就视为相同，无论如何书写；提醒、状态页、受影响的资源和标签视为顺序无关的同一集合。清空事件的描述、提醒、状态页或标签，或者监视器的描述或标签，现在都会被记录，监视器的名称、描述和标签名称会按输入原样显示，而不是被当作 Markdown 读取。从 **已计划** 直接移到放在 **进行中** 和 **已结束** 之间的自定义状态的事件，现在会像 **进行中** 那样开始：其监视器会转到它的 **将监视器状态更改为**，而到目前为止它们会保持原样。请参阅 [维护事件](/docs/status-pages/subscribers#维护事件)。
- **处于“进行中”之前的自定义状态的维护事件会按时开始，并作为即将进行的事件列出。** 从 **已计划** 移到放在 **进行中** 之上的自定义状态（例如"Confirmed"步骤）的维护事件，过去在其 **开始** 时间到达时从未启动：在有人手动移动它之前，它的监视器不会进入维护状态，它的所有者和订阅者也不会收到通知。它还会从其状态页及其 RSS 和 Atom 订阅源的即将进行的事件中、从 Microsoft Teams 应用的计划维护中消失，事件前发给其订阅者的提醒也会被丢弃。现在它会像留在 **已计划** 中的事件一样按时开始，在此之前作为即将进行的事件被列出并发送提醒。处于这种状态且开始时间已过的事件会在升级后一分钟内启动——如果其 **结束** 时间也已过，则在一分钟后结束——并像每次开始和结束一样通知其所有者和订阅者；因此在升级前，请推进或删除每个被落下的此类事件。放在 **已计划** 之前的自定义状态——草稿或审批步骤——仍由人来处理，和以前一样。随之而来的还有四项较小的变更。事件的每次状态变化都会立即计算它所覆盖的网络站点的状态，即使事件因其当前状态的条目被从 **状态时间线** 中删除而回退也是如此，而到目前为止回退要等待五分钟一次的扫描。事件在 **已完成** 以及放在其后的每个自定义状态（"Archived"）中都视为已完成：更改提醒规则后不再为它重新安排其所有者的提醒，Microsoft Teams 在查找要变成备注的回应时把它视为已关闭，它的动态和状态页时间线把它标记为已结束。事件的 **测量** 卡片会像其页眉一样，把处于 **已结束** 之后的自定义状态的事件视为已结束，而“进入已结束状态”和“进入已完成状态”指的是转入事件已结束或已完成的状态，因此直接从 **进行中** 完成的事件会在那里记录其结束。另外，带有四个内置标志中多个标志的状态，现在在事件页眉和服务器上的解读是一致的。没有自定义状态的项目只会看到网络站点和测量方面的变化。请参阅 [维护事件](/docs/status-pages/subscribers#维护事件)。
- **处于“进行中”之后的自定义状态的维护事件在任何地方都算作进行中。** 从 **进行中** 移到放在 **已结束** 之上的自定义状态（例如"Verifying"步骤）的维护事件，过去会让其监视器保持维护状态，但其他任何地方都不认为它在进行中：其状态页的概览完全省略它，它覆盖的网络站点和遥测序列不再被静默，其监视器上的 SLO 消耗速率警报会触发，**计划维护** 和 **首页** 下的 **进行中** 列表、它们的菜单徽章以及 **进行中的维护** 磁贴都省略它，Microsoft Teams 应用不列出它，并且在其 **结束** 时间到达时没有任何东西会结束它：在有人移动它之前，它会带着处于维护状态的监视器停留在该状态。现在它们都遵循同一条规则：事件在进行中状态以及放在 **进行中** 和 **已结束** 之间的每个自定义状态中都处于进行中。这样的事件会像进行中的事件一样在其 **结束** 时间结束，如果 **事件结束时** 已开启，还会通知其订阅者，因此在结束时间之后仍停留在"Verifying"的事件会在升级后一分钟内结束。放在 **已结束** 之后的自定义状态（"Reviewing"）是已结束的：现在从 **进行中** 或"Verifying"把事件移到那里，会像 **已结束** 一样结束它，而到目前为止它的监视器会永远停留在维护状态；事件页眉也不再为它提供 **标记为“已结束”** 。放在 **进行中** 之前的状态仍会等待开始。手动把事件移到会启动或结束它的自定义状态，会像 **标记为“进行中”** 或 **标记为“已结束”** 那样触发 **通知状态页订阅者** 。状态页的计划事件页面及其 RSS 和 Atom 订阅源也会列出在该页面的历史窗口之前就已开始的进行中事件。自定义状态都位于 **进行中** 之前的项目不会看到任何变化。随之而来的还有三项较小的修复：当事件的提醒规则等待开始时，移动事件的 **开始** 时间会连同其第一个提醒一起移动；移除除监视器之外的最后一个受影响的资源时，会在其动态中记录为"No other affected resources."；未带时区写入的 **开始** 或 **结束** 时间会按 UTC 比较，与其存储方式一致，因此不以 UTC 运行的服务器不再记录并未发生的移动。请参阅 [维护事件](/docs/status-pages/subscribers#维护事件)。
- **原样再次保存机密不会改变任何内容。** 监视器机密、工作流变量、运行手册机密或凭据、LLM 提供商的 API 密钥、OIDC 客户端密钥，以及 OneUptime 加密存储的其他值，每次保存都会重新加密，因此原样回传其中之一的保存看起来像是一次更改：它会运行记录的 **On Update** 工作流，把记录发送到打开的仪表板，并在审计日志中添加一个条目。原样写回的值现在视为未更改；新值仍会做这三件事，并且仍以加密方式存储。
- **在 OneUptime Cloud 上，API 密钥在低于其套餐时停止工作，SCIM 只会移除人员。** 项目的 API 密钥需要 **Growth**，其 SCIM 连接（项目及其状态页的连接）需要 **Scale**。到目前为止，试用期结束或项目转到较低套餐后它们仍会继续工作。现在，使用项目的某个 API 密钥发出的每个请求——REST API、Terraform、CLI、使用 API 密钥连接的 MCP 客户端——都会以 `402` 和一条说明所需套餐的消息被拒绝，而每个会添加或更改人员或组的 SCIM 请求都会以 SCIM 错误格式的 `402` 被拒绝。SCIM 在每个套餐上仍会停用、删除和移除人员，因此离开的人仍会失去访问权限。不会删除任何内容：一旦项目回到该套餐，它们会在一分钟内按原样完全恢复工作。套餐变更使它们停止时，项目的所有者会收到一封电子邮件，而已经低于这些套餐的项目的所有者会在此次升级后收到一封电子邮件，说明哪些功能停止了以及如何重新启用。**项目设置** > **账单和发票** > **账单** 会说明较低套餐会停止或限制多少个。登录的人员、通过登录连接的 MCP 客户端、遥测接收密钥、探测器密钥和代理密钥不受影响，自托管安装（没有套餐）不会看到任何变化。请参阅 [低于其套餐的 API 密钥和 SCIM](/docs/api-reference/api-reference#低于其套餐时的-api-密钥和-scim)。
- **以文本形式写入的开关就是被存储的开关，不改变任何内容的保存不会触发任何东西。** API、Terraform 和工作流可以用文本或数字发送开/关字段：`"true"`、`"yes"`、`"on"`、`"1"` 或 `1` 表示开，`"false"`、`"no"`、`"off"`、`"0"` 或 `0` 表示关。数据库一直把它们存储为开或关，但 OneUptime 自身读取的是文本：以 `"isVisibleOnStatusPage": "true"` 发送的维护事件会出现在其状态页上，但其图片仍为私有，因此在那里无法加载；以 `"isArchived": "false"` 发送的监视器保持未归档，却被标记了是谁在何时归档了它。现在，在 OneUptime 读取它们的每个地方，这些值都是数据库所存储的开或关。数据库无法存储的值，例如 `"maybe"`、`""` 或 `2`，会以 `400` 和一条指明字段的消息（`isEnabled must be true or false.`）被拒绝，而不是服务器错误；这也包括 SLO 消耗速率规则的警报和事件选项的 `""`，过去它会被当作默认值读取。用记录已有的值写回记录——以关闭发送的关闭开关、以 0 发送的 0 计数、顺序不同的相同标签——不再运行其 **On Update** 工作流，不再发送实时更新，也不再在审计日志中添加条目；真实更改的条目只列出更改了的字段。工作流的 **Fields to watch** 现在只感知更新所更改的字段，并感知这些字段的每次更改：监听某个开关的工作流在该开关被关闭时也会运行，而过去它会错过这一点。请参阅 [开关](/docs/api-reference/api-reference#开关)。
- **Runner 已从项目设置移到运行手册。** Runner 现在位于 **运行手册 → Runner**（`…/runbooks/runners`），Runner 凭据位于 **运行手册 → Runner → 凭据**（`…/runbooks/runner-credentials`），就在它们为之运行步骤的运行手册旁边。旧的 URL `…/settings/runners` 和 `…/settings/runner-credentials` 会重定向，因此书签仍然有效。其他一切不变：Runner 保留其 ID、密钥、能力和权限，并且仍然运行 AI 代码修复和 AI 补救命令。早于此版本的 Runner 镜像仍会在其日志消息中写"Project Settings > Runners"；请将其理解为运行手册 → Runner。
- **实时更新随打开它们的登录一起结束，并要求与每个请求相同的条件。** 打开的页面的实时更新——页眉中的计数、实时日志、AI 聊天——现在会在其登录结束时停止：登出、更改密码、被阻止，或 15 分钟的访问令牌过期时。在令牌过期前一分钟，页面会续订其登录并自行重新连接，因此其实时更新会继续；无法续订的登录会把用户带到登录页面，和以前一样。要求 SSO 的项目或实例只向通过 SSO 登录的页面提供实时更新，并让没有 SSO 登录的页面去用 SSO 登录，正如其请求早已做到的那样——包括启用该要求时已经打开的页面。某人的权限更改、被阻止或失去主管理员角色，会立即到达其打开的页面，而且是在每个应用服务器上，而不只是做出更改的那个服务器：每个应用服务器都会额外保持一个到 Valkey 的连接，订阅频道 `oneuptime:realtime:access-changes`。当该频道无法访问时，服务器会在 30 秒内追上权限变化，在一分钟内追上阻止，在访问令牌的 15 分钟内追上会话或新要求的 SSO 登录。请参阅 [用户、团队和权限](/docs/permissions/index)。
- **关闭或删除项目的 SSO 提供商，会结束它所授予的登录。** 在要求 SSO 的地方，通过被关闭或删除的 SAML 或 OIDC 提供商登录的人员，必须在下一个请求时重新用 SSO 登录，他们打开的页面不再接收实时更新，他们用该登录连接的 MCP 客户端需要重新连接。重新开启该提供商不会恢复这些登录，而在升级时已经关闭的提供商视为在升级时关闭。新的证书或客户端密钥会让所有人保持登录。只要项目要求 SSO，在关闭"Require SSO to Sign In"之前，其最后一个提供商以及它所要求的提供商都无法关闭或删除；当整个服务器都要求 SSO 时，在另一个提供商开启之前，项目的最后一个提供商无法关闭或删除。请参阅 [SSO](/docs/identity/sso#关闭或删除提供商)。
- **全局 SSO 提供商和状态页 SSO 提供商以同样的方式结束其登录，而开启"Require SSO to Sign In"需要一个提供商。** 关闭或删除全局 SAML 或 OIDC 提供商，会像项目的提供商那样结束它所授予的登录，重新开启也不会恢复这些登录；在升级时已经关闭的全局提供商视为在升级时关闭。对全局提供商或其关联项目的更改，如果会让要求 SSO 的项目（自己要求，或因为整个服务器要求）没有可用于登录的提供商，就会被拒绝，并指出这些项目。为项目或整个服务器开启"Require SSO to Sign In"，只要没有任何提供商能让人员在那里登录，就会被拒绝；消息会说明需要先配置什么。关闭或删除状态页的 SSO 或 OIDC 提供商，会让它登录的私有用户登出，要求 SSO 的状态页也不再保持以密码开始的会话。只通过 SSO 登录过的私有用户在升级后需要再登录一次。请参阅 [全局 SSO](/docs/identity/global-sso#关闭或删除提供商) 和 [状态页](/docs/status-pages/index#sso-和-oidc)。
- **创建项目也遵循 SSO 规则，允许人员登录的更改会立即到达每个应用服务器。** 只要整个服务器要求通过 SSO 登录，创建项目就需要一个已启用、能让人员登录每个项目的全局 SSO 提供商，因为新项目还没有自己的提供商；没有它，创建项目会被拒绝，消息会请服务器管理员启用一个。主管理员仍然可以创建项目。在已开启"Require SSO to Sign In"的情况下创建的项目也有同样的要求。启用提供商或全局提供商的关联、取消全局提供商对其关联项目的限制，以及为项目或整个服务器关闭"Require SSO to Sign In"，现在都会立即到达每个应用服务器，就像结束登录的更改早已做到的那样，而不是等到另一个服务器的缓存响应在一分钟后过期。只有当同一设置的两项更改在完全相同的时刻保存时，应用服务器仍可能需要最多一分钟才能追上。请参阅 [SSO](/docs/identity/sso#为项目要求使用-sso) 和 [全局 SSO](/docs/identity/global-sso#强制使用-sso)。
- **再次以开启状态保存"Require SSO to Sign In"会像开启它时一样受到检查。** 发送开启状态的"Require SSO to Sign In"（无论针对项目还是整个服务器）或指定项目所需提供商的保存，现在即使该设置已经是这个值也会受到检查，API、Terraform 以及每次保存都会发送全部设置的其他工具就是这样。只要没有任何提供商能让人员在那里登录，或者项目所需的提供商已关闭，这样的保存无论还更改了什么，都会以开启它时给出的消息被拒绝：请先启用一个提供商，或关闭该设置。关闭它以及清空所需的提供商永远不会被拒绝。请参阅 [SSO](/docs/identity/sso#为项目要求使用-sso)。
- **即使没有可用的邮件服务器，登录页面也会提供电子邮件登录链接。** 升级后，自托管服务器的登录页面会显示 **通过电子邮件发送登录链接**，让人员可以用电子邮件链接代替密码登录。没有可用的邮件服务器时，服务器仍会提供此选项，而邮件永远不会送达。要将其从页面上移除，请在 **管理员仪表板 > 设置 > 认证** 中关闭 **允许使用电子邮件链接登录**。请参阅 [使用电子邮件链接登录](/docs/introduction/your-account#使用电子邮件链接登录)。
- **你无权读取的记录不再能被更改或删除，而按 ID 进行但未命中任何记录的更改会明确告知。** 来自仪表板、API、Terraform、MCP 工具或工作流的更改或删除，现在只会命中调用方可以读取的记录；通过另一条记录读取的记录，只能通过调用方可以读取的记录来命中。OneUptime 提供的角色照常工作：每个可以更改或删除某类记录的角色都可以读取它，警报角色仍能看到其警报关联到哪些事件，遥测角色仍能读取指标管道的规则和源映射，每个人仍能读取发给自己的通知的日志。变化的是由单项权限组成的自定义角色和 API 密钥：
  - 更改或删除某类记录的权限需要一个读取它的权限：没有读取事件权限的 `EditProjectIncident` 不会更改任何事件。读取被限制到某些标签或某些所有者的角色，无论其更改或删除权限有多宽，都只会更改和删除这些记录，对读取的阻止也会一并取消更改和删除。
  - 通过另一条记录读取的记录——事件或警报的备注、状态页的公告和域名、值班策略的升级规则等——需要读取那条记录的权限：没有读取事件权限的 `ReadIncidentInternalNote` 现在不会命中任何备注，而过去它会命中每个事件的备注。对读取事件的带标签阻止，会排除带有这些标签的事件的备注。
  - 按 ID 更改或删除记录（`PUT` 或 `DELETE /api/<resource>/<id>`，以及路由 `update-item` 和 `delete-item`）在记录不存在或调用方无法读取时返回 `404`，在调用方可以读取但不能更改时返回 `422`。过去删除会返回 `200` 却什么都不删，更新在两种情况下都返回 `422`。Terraform 在 destroy 期间把 `404` 视为已删除。

  请为自定义角色或 API 密钥在每个更改或删除权限旁边授予读取权限，并在备注或公告的权限旁边授予父记录的读取权限。拥有项目管理员的 API 密钥现在也能读取它原本就能更改的项目 SSO 和 OIDC 提供商。请参阅 [更改或删除你无权读取的记录](/docs/api-reference/api-reference#更改或删除你无权读取的记录) 和 [用户、团队和权限](/docs/permissions/index)。
- **通过另一条记录读取的记录，只能在其创建者可以读取的记录下创建。** 事件、警报、片段或维护事件的备注、状态时间线和动态，状态页的公告、域名、组和所有者，值班策略的升级规则，以及其他通过另一条记录读取的记录，无论从仪表板、API、Terraform 还是 MCP 工具创建，都只能在调用方可以读取的记录下创建，判断规则与其读取遵循的规则相同：调用方的读取权限所及的标签或所有者，减去对其读取的带标签阻止所排除的部分。调用方无法读取的记录会像不存在一样被拒绝，返回指明字段和 ID 的 `400`，并且不会写入任何内容。私有的事件、警报或片段只接受其所有者（直接或通过团队）以及项目所有者和项目管理员的这类记录。公告只会在调用方可以读取的状态页上创建，而且每一个都必须如此；读取状态页的权限只覆盖部分状态页的调用方，至少要指定一个。OneUptime 提供的角色照常工作，在整个项目中读取其所创建记录的上级记录的自定义角色或 API 密钥也是如此。变化的是由单项权限组成的那些：没有读取事件权限的 `CreateIncidentInternalNote` 现在不会创建任何备注，而过去它可以向任何事件添加备注；`ReadProjectIncident` 被限制到某些标签或 **拥有的** 范围时，它只会向这些事件添加备注。监视器的状态时间线遵循同一规则：某人声明或更改的事件，会更改该人可以读取的监视器的状态，其余的保持不变。请为自定义角色或 API 密钥在这些创建权限旁边授予其所创建记录的上级记录的读取权限。请参阅 [请求所指定的记录](/docs/api-reference/api-reference#请求所指定的记录) 和 [用户、团队和权限](/docs/permissions/index)。
- **把记录移到另一条记录之下或向列表中添加记录时，只能使用修改者能读取的记录；限定到标签或"拥有"范围的创建权限也约束它所创建的记录。** 移动通过另一条记录读取的记录的更改——把公告放到更多状态页上、把规则移到另一个服务——遵循创建所遵循的规则：它添加为上级的每条记录都必须是调用方可以读取的，否则更改会以指明字段和 ID 的 `400` 被拒绝，并且不会写入任何内容。创建或更改所列出的记录——事件的监视器、警报的服务、维护事件的状态页——在调用方拥有读取该类记录的权限时遵循该权限，并且无论如何都遵循对其读取的带标签阻止。更改保留在原处的内容（无论是上级还是列表中的内容）不会再次检查。限定到标签的创建权限只会创建带有其某个标签的记录——对于没有自己标签的记录，则是在带有这种标签的记录之下的记录——除非另一个创建该类记录的权限覆盖整个项目；对创建权限的带标签阻止会拒绝带有其某个标签的记录；两者都会以指明标签的 `422` 被拒绝。**拥有的** 范围的创建权限只会为某个人创建监视器、状态页或其他有自己所有者的记录，此人成为其所有者；备注也只会创建在该人或其某个团队拥有的事件上。权限覆盖整个项目的角色和 API 密钥照常工作；对于限定到标签的角色，请在它创建的每条记录上带上其中一个标签。创建监视器、事件、警报、维护事件、状态页或模板时选择的所有者，以及创建值班策略时选择的第一条升级规则，即使创建者的读取不覆盖新记录，也会为其创建者添加。其添加权限无法覆盖的选择——例如限定到新记录不带有的标签——会使创建被拒绝，并且不会保存任何内容。请参阅 [请求所指定的记录](/docs/api-reference/api-reference#请求所指定的记录) 和 [用户、团队和权限](/docs/permissions/index)。
- **写入所指定的单条记录，以及对记录标签的更改，也遵循调用方的权限。** 创建或更改在其自身字段中指定的单条记录——警报的监视器、状态页资源所显示的监视器、成本预算的服务、运行手册执行所关联的事件——无论用哪一个名称指定，都遵循写入所列出的记录所遵循的规则：超出调用方读取该类记录权限的记录，或带有对其读取的阻止所排除的标签的记录，会以指明字段和 ID 的 `400` 被拒绝，并且不会写入任何内容。更改只有在指定另一条记录时才检查这一点。OneUptime 的全局探测器和 AI 代理仍对每个项目开放。服务替调用方填入的记录——事件模板添加到从该模板声明的事件中的监视器、状态页和值班策略——也会以同样方式检查，而且在保存任何内容之前、在事件获得编号之前进行。对记录所带标签的更改会被限制在调用方更改该记录的权限范围内：如果该权限限定到标签，记录会保留其中一个标签，而对更改它的带标签阻止会拒绝给它添加阻止中的某个标签；两种情况都会以指明标签的 `422` 被拒绝。创建权限只覆盖自己所拥有内容的创建者，会在保存之后、记录发生任何其他事情之前立即成为所有者；如果这一步失败，记录会再次被移除，创建会以 `500` 被拒绝。监视器、事件、警报、维护事件及其模板的所有者，现在像状态页和服务的所有者一样，通过它们所拥有的记录来读取。权限覆盖整个项目的角色和 API 密钥照常工作；对于限定到标签的自定义角色或 API 密钥，请授予它读取其所指定记录的权限。请参阅 [请求所指定的记录](/docs/api-reference/api-reference#请求所指定的记录) 和 [用户、团队和权限](/docs/permissions/index)。
- **订阅、规则的 Run Now、LLM 提供商列表以及 AI 命令计划的批准所能触及的范围，都保持在允许的范围之内。**
  - 状态页订阅只指定其自身状态页的资源。在状态页上进行的注册或更改只指定该页面所显示的资源，因此不会指定其监视器已归档的资源；而由团队、API 密钥或工作流进行的创建或更改只指定订阅者所在页面的资源；任何其他资源都会像不存在的资源一样，以指明字段和 ID 的 `400` 被拒绝。更改只询问它所添加的资源，因此订阅会保留它已经指定的内容。在此之前保存的、指定了其他页面资源的订阅保持原样：它只通过自己页面的资源获知事件，和以往一样。
  - 网络的站点分配、设备标签和自动导入规则的 **立即运行** 需要覆盖整个项目的权限，就像其他所有规则的 **立即运行** 一样：编辑该规则，以及 `EditNetworkDevice`——对于自动导入规则则是 `CreateNetworkDevice`，规则带有监视器模板时还需要 `CreateProjectMonitor`。限定到标签或所拥有资源的权限会以 `422` 被拒绝；对于每个规则的 **立即运行**，团队对运行所更改资源的带标签阻止也同样如此：运行也会更改带有这些标签的资源。请为运行规则的角色或 API 密钥授予这些权限，范围为项目中的所有资源。
  - LLM 提供商只能由可以读取项目设置的项目成员读取（`ProjectOwner`、`ProjectAdmin`、`ProjectMember`、`Viewer`、`SettingsAdmin`、`SettingsMember`、`SettingsViewer` 和 `ReadProjectLlm`）；未登录的请求会得到 `401`。**项目设置 → 人工智能 → LLM 提供商** 中的全局 LLM 提供商列表会向任何已登录的人显示其名称、描述和价格。
  - 批准带有 SSH 命令的 AI 命令计划需要读取运行手册凭据的权限（`ReadRunbookCredential`，或 `ProjectOwner` 或 `ProjectAdmin`），就像在运行手册步骤中指定凭据一样；没有该权限，批准会以 `422` 被拒绝，并且不会运行任何东西。保存让 OneUptime AI 无需询问就运行其命令的自动补救规则——OneUptime AI 编写命令、**无需询问直接修复** 以及命令允许列表——在保存会开启这一点（包括开启这样的规则）或添加允许列表模式或 Runner 时，需要同样的权限。已经以这种方式运行的规则会继续运行，收窄它们或关闭这一点不需要更多权限。为持有 SSH 凭据的 Runner 开启 **执行 AI 补救命令** 需要同样的权限；已经在运行它们的 Runner 会继续运行。将 `ReadRunbookCredential` 添加到其团队后，`ProjectMember` 和运行手册角色就可以批准这样的计划。
  请参阅 [让订阅者选择资源和事件类型](/docs/status-pages/subscribers#让订阅者自己选资源和事件类型)、[对现有资源运行规则](/docs/configuration/run-rules-now#开始之前) 和 [用户、团队和权限](/docs/permissions/index)。
- **资源的所有者，以及保存凭据的设置，只有能读取它们的人才能指定。** 每种资源（值班策略和排班、监视器组、仪表板、来电策略、工作流、运行手册、探测器、主机和集群、SLO 等）的所有者，现在都像监视器、状态页和服务的所有者一样，通过它们所拥有的资源来列出、读取、添加和移除：限定到标签的角色或 API 密钥能触及带有其标签的资源的所有者，对读取资源的带标签阻止会排除其所有者，而只针对所有者的权限则触及不到任何所有者。来电策略的所有者现在遵循策略自身的角色（`SettingsAdmin`、`SettingsMember`、`SettingsViewer`），而不是值班角色。指定 SMTP 服务器、通话和短信提供商、运行手册凭据、SNMP 凭据、视频通话连接或 API 密钥的创建或更改——状态页的 SMTP 服务器或通话和短信提供商、来电策略的提供商、Kubernetes 集群提供给 OneUptime AI 的凭据、网络设备或站点的 SNMP 凭据、视频通话的连接、API 密钥权限的密钥、运行手册 SSH 和 Kubernetes 步骤的凭据——需要读取该类设置的权限，否则会以指明字段和 ID 的 `400` 被拒绝；保留记录已指定设置的更改不会被检查。可以编辑状态页但不能读取项目的 SMTP 服务器或通话和短信提供商的角色（例如 `StatusPageAdmin`）不再能为状态页选择它们；运行手册作者需要 `ReadRunbookCredential` 才能在步骤中指定凭据。搜索要购买的号码，以及列出通话和短信提供商拥有的号码，需要对所指定的提供商具有同样的读取权限。项目是在哪里购买的——其经销商、经销商套餐和许可证——只由 OneUptime 设置：发送 `resellerId`、`resellerPlanId`、`resellerLicenseId` 或其关系的项目创建，会以指明字段的 `400` 被拒绝，就像对它们的更改早已如此。请参阅 [请求所指定的记录](/docs/api-reference/api-reference#请求所指定的记录) 和 [用户、团队和权限](/docs/permissions/index)。
- **添加和移除所有者遵循 `Owned` 范围。** 添加和移除资源所有者的权限（例如 `MonitorAdmin`、`MonitorMember` 或 `ProjectMember`，直接或通过自定义角色授予团队）若限定为 `Owned` 范围，现在只会在其成员或其团队拥有的资源上添加和移除所有者，无论他们还能读取多少其他资源。以前它会触及他们能读取的所有资源的所有者。所有者仍通过资源来读取，覆盖整个项目的权限、API 密钥和工作流步骤可以添加和移除任何所有者。对于需要管理并非自己拥有的资源的所有者的人，请将该权限授予整个项目，或限定到标签。请参阅 [用户、团队和权限](/docs/permissions/index)。
- **每个有所有者的资源都受 `Owned` 范围收窄。** 监视器组、值班排班、警报和事件的片段、来电策略、事件和维护模板、探测器、Runner 和 AI 代理也有所有者，限定为 `Owned` 范围的权限（例如 `MonitorAdmin`、`OnCallMember` 或 `ProjectMember`）现在只会更改和删除其成员或其团队拥有的那些，也只在这些上面添加和移除所有者。属于其中某一项的内容随之而行：值班排班的层、层中的人员及其共享日历链接，来电策略的升级规则，片段的备注、状态变更和角色成员，以及监视器组中的监视器。事件和警报无论逐个还是一次多个加入片段，都只能加入此人或其团队拥有的那些。监视器组、片段和来电策略此外也只在你拥有时才能读取；探测器、Runner、AI 代理、值班排班和模板仍会被完整读取，以便可以选用，只有 Runner 的密钥仅在你拥有时才显示。用限定为 `Owned` 范围的权限创建其中某一项的人会成为它的所有者；没有所有者的那些只能由覆盖整个项目的权限更改，所以请把你的团队设为他们负责的那些的所有者；分组规则打开的片段会采用该规则的片段所有者。请参阅 [用户、团队和权限](/docs/permissions/index)。
- **每项授权和范围都会收窄其所触及的内容，而按 ID 读取你无权读取的记录会返回 `404`。** 同一规则现在也适用于此前尚未覆盖的地方：
  - 按 ID 读取一条记录（`POST /api/<resource>/<id>/get-item`）时，如果记录不存在、位于另一个项目中，或是调用方无权读取的记录，则返回 `404`——每种情况都给出相同的回答，就像按 ID 更改或删除早已如此。过去它会返回 `200` 和空的正文。仪表板会和以前一样把这样的记录显示为未找到。MCP 工具会以指向列表工具的未找到错误进行响应，CLI 以代码 `3` 退出。Terraform 提供程序在刷新时会把它无法再读取的资源从其状态中移除，下一个计划会再次创建它：请为 Terraform 使用的 API 密钥授予读取其所管理的每个资源所需的权限和标签（请参阅 [故障排除](/docs/terraform/troubleshooting#资源离开-state下一次-apply-又创建了它)）。
  - 限定到标签的 **All Operational Resources** 权限（`ReadAllOperationalResources`、`EditAllOperationalResources`、`DeleteAllOperationalResources`）过去无论标签如何，都会触及项目的每个监视器、事件、状态页和其他运营资源。现在它触及带有其某个标签的资源，就像每种资源自身限定到相同标签的权限一样，而对它的带标签阻止会把带有这些标签的资源从它所授予的范围中去掉。需要所有资源的团队或 API 密钥，应以 **全部** 范围持有该权限。
  - 当角色只能以 **拥有的** 范围读取事件时，通过事件读取的记录——其备注、状态时间线、动态等——无论读取、更改还是删除，都是由其人员或其团队所拥有的事件的记录，而不论这些记录本身的权限范围如何。警报、片段、计划维护、监视器、值班策略、状态页以及其他所有被用来读取其他记录的记录也是如此：片段的备注或状态页的公告，过去会触及每个片段或状态页的备注或公告。
  - 删除遥测数据——日志、追踪、指标、异常、性能剖析和会话回放——限于调用方既能读取又能删除其遥测数据的资源，再减去带标签阻止所排除的资源，并且一次只在一个项目中进行：跨调用方所有项目的请求会被拒绝。按 ID 删除一行但未命中任何内容时返回 `404`；调用方能读取该行但不能删除时返回 `422`。
  - 状态页的 SAML 和 OIDC 登录提供商由 `ProjectOwner`、`ProjectAdmin`、`ProjectMember`、`Viewer` 以及 **Read Status Page SSO** 和 **Read Status Page OIDC** 权限读取，不再由每个能读取该状态页的成员读取。状态页自己的登录页面不受影响。

  请参阅 [按 ID 读取一条记录](/docs/api-reference/api-reference#按-id-读取单条记录) 和 [用户、团队和权限](/docs/permissions/index)。
- **Runbook Member 运行运行手册，但不构建运行手册。** `RunbookMember` 过去可以创建和删除运行手册、Runner 及其所有者，尽管不能编辑它们。现在它会打开运行手册及其执行并运行它们——启动执行、完成或跳过其步骤、取消执行——但不创建、更改或删除其中任何一项：请把 `RunbookAdmin` 授予构建运行手册的人。角色也只运行其标签和所拥有范围所覆盖的运行手册，并以该角色自身的授权读取：过去，限定到某些标签的 `RunbookMember` 可以从运行手册页面、其 API 或通过批准补救建议，运行项目中的每个运行手册。对于无法运行运行手册的人，**立即运行** 会被锁定，并在其工具提示中说明原因。`WorkflowMember` 不再添加或移除工作流的所有者。请参阅 [权限](/docs/runbooks/configuration#权限)。
- **账单角色名副其实。** `BillingViewer` 读取项目的账单页面和记录——套餐和订阅、发票、用量、余额、AI 积分、付款方式以及账单联系信息——并且不更改任何内容。`BillingMember` 还会下载发票并更改账单联系信息，`BillingAdmin` 做 `BillingMember` 所做的事，并开关短信、电话、WhatsApp 和 Telegram。过去，只有 `BillingViewer` 或 `BillingMember` 的团队或 API 密钥什么都读不到，账单页面对所有者之外的所有人都会失败。**Manage Billing** 现在也能读取和支付发票。更改套餐、付款方式或余额以及支付发票，仍然需要 `ProjectOwner` 或 **Manage Billing**：这些按钮对其他所有人都是锁定的，并说明谁可以操作。
- **发给所有者的电子邮件遵循团队阻止。** 项目所有者收到的电子邮件——套餐变更、套餐导致的停用、AI 限额和积分、余额不足——会发送给持有 `ProjectOwner` 的成员，不再发送给被团队阻止该角色的人。待处理的邀请不算成员身份。
- **每个角色的描述都说明该角色做什么。** 角色选择器中的描述已与每个角色的权限逐一核对。承诺超出角色实际能力的描述——`SettingsAdmin` 的 API 密钥、团队、标签、SSO 和域名，`TelemetryAdmin` 的管道和接收密钥，`MonitorAdmin` 的探测器和机密，`StatusPageAdmin` 的 SSO——现在说明它做什么；说得太少的描述，例如 `ProjectMember` 的“can view most resources”，现在说明它会更改什么。没有其他角色失去它原本能做的任何事：只有上面的 `RunbookMember` 和 `WorkflowMember` 有所减少。**Create Team** 不再提供给 `ProjectMember`、`SettingsAdmin` 和 `SettingsMember`：团队名称需要 `ProjectAdmin` 或 **Create Team**，因此它们本来就无法创建团队。
- **未能完成的 Slack、Microsoft Teams 或 GitHub 连接会在其发起的页面上说明原因。** 在完成阶段失败的连接——被 Slack 拒绝的令牌交换、失败的读取或写入——可能让浏览器一直等待而没有任何回应；被拒绝的 Slack 或 GitHub 连接会停在一个简陋的错误页面上，而 Microsoft Teams 和 GitHub 的连接可能会显示 Microsoft 或 GitHub 的原始回复。现在浏览器总会回到连接发起的页面——项目设置或你自己的用户设置中的 Slack 或 Microsoft Teams、代码仓库中的 GitHub——该页面会用你的语言说明未连接以及原因，并在旁边提供连接按钮。提供商的回复只会记录在服务器日志中。无法再使用的链接会转到 `/dashboard/connect-return`，它会在你打开的项目中打开提供商的页面。无需配置：Slack 应用、Microsoft 应用注册和 GitHub App 的重定向 URL 保持不变。请参阅 [Slack](/docs/self-hosted/slack-integration#故障排除)、[Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#连接未完成) 和 [GitHub](/docs/self-hosted/github-integration#故障排除)。
- **服务器管理员在项目内不受任何套餐约束。** 在启用账单的地方，服务器管理员通过 API 自身的路由在项目中发出的请求——测试通知、发起 GitHub 连接——过去会受到项目套餐的约束，而创建记录却从不受约束。现在到处适用同一条规则：在项目中操作的服务器管理员不受任何套餐约束，其他所有人都受项目套餐约束。关闭账单的安装（自托管的默认设置）不会看到任何变化。
- **更改状态只需要状态时间线的权限，不需要其他任何权限。** 事件、警报、片段或维护事件通过其状态时间线上的新一行更改状态，监视器也以同样方式更改状态，然后记录会采用新状态。这第二次写入过去是以你自己的权限进行的，因此拥有 **Create Incident State Timeline** 但没有 **Edit Incident** 的自定义角色（或对 **Edit Incident** 有阻止的团队）会出现更改被记录在时间线上、却在事件上被拒绝的情况，事件保持旧状态。现在只要时间线行被允许，OneUptime 就会自行写入记录的状态，因此这些角色可以更改状态。如果你曾用对编辑的阻止来防止某个团队更改状态，请改为阻止状态时间线的创建权限。随更改一起发布的备注仍然需要备注自身的权限。开始后失败的状态更改也不再拖住同一记录的下一次更改：下一次更改会立即进行，而过去它会等待大约十秒，然后在没有防止两次更改交错的锁的情况下继续。请参阅 [更改状态](/docs/permissions/index#更改状态)。
- **在声明事件时确认警报，所需权限与在其他任何地方确认警报相同。** 在勾选了确认警报的复选框的情况下从警报声明事件——API 中的 `acknowledgeAlertsToLink`——过去对它所确认的每个警报都需要 **Edit Alert** 以及 **Create Alert State Timeline**，比在各自页面上逐一确认同样的警报要求更多。现在只需要 **Create Alert State Timeline**，并像在警报页面上一样受你的标签、所有者以及每个警报的隐私限制，因此拥有该权限但没有 **Edit Alert** 的自定义角色（或对 **Edit Alert** 有阻止的团队）会在声明时确认警报。对 **Create Alert State Timeline** 的阻止仍会阻止团队这样做，内置角色不会看到任何变化。仪表板的复选框要求同样的权限，而 Terraform 不会从警报声明事件，因此那里没有变化。请参阅 [在声明时确认警报](/docs/incidents/linked-alerts#声明时确认警报)。
- **来电策略的电话号码遵循策略的角色。** 查找号码——`POST /api/notification/phone-number/search` 和 `/list-owned`——需要读取来电策略的权限以及读取通话和短信配置的权限，因此 **查看者** 和 **Settings** 角色现在可以查找号码，而只有 **Read Incoming Call Policy** 的自定义角色——过去它会被放行，然后被告知找不到配置——现在会被拒绝，并返回"Looking up phone numbers needs permission to read incoming call policies and call and SMS settings." 购买、关联和释放号码——`/purchase`、`/assign-existing` 和 `/release`——需要编辑来电策略的权限，**设置管理员** 和 **设置成员** 现在在这里也拥有该权限，就像在策略本身上一样。团队对任一权限的不带标签的阻止会取消该权限，而过去它会被忽略。对于 API 会拒绝的任何人，仪表板的 **添加电话号码** 和 **释放** 按钮会保留在屏幕上，但处于锁定状态。购买号码仍然从你自己的 Twilio 帐户扣费，不需要任何账单权限。Terraform 不管理电话号码，因此那里没有变化。请参阅 [谁可以添加和释放电话号码](/docs/on-call/incoming-call-policy#谁可以添加和释放电话号码)。
- **Slack 和 Microsoft Teams 表单以使用它们的 OneUptime 成员的身份操作。** Slack 的 `/incident` 和 `/maintenance`、Microsoft Teams 的 `create incident` 和 `create maintenance` 卡片，以及 **Execute On-Call Policy** 选择器，过去会列出项目的每个严重程度、监视器、监视器状态、值班策略和标签，而 Slack 的 `/incident` 对工作区中的任何人开放，不论是否已连接。现在，聊天帐户未连接到 OneUptime 的人会被要求连接；无权声明事件、创建活动或执行策略的人，会在任何表单打开之前被告知；每个列表只包含该成员可以读取的内容；提交以成员自己的权限进行：该成员无权读取的记录或其他项目的记录，会像项目中不存在的记录一样被拒绝，并且不会创建任何内容。Teams 的监视器和值班策略视图同样以该成员的身份读取，从卡片上升级策略需要执行策略的权限。没有任何项目设置能恢复在没有连接帐户的情况下从 Slack 声明。REST API 和 Terraform 不变。请参阅 [Slack](/docs/workspace-connections/slack#从-slack-创建事件和维护) 和 [Microsoft Teams](/docs/workspace-connections/microsoft-teams#从-microsoft-teams-创建事件和维护)。
- **Slack 和 Microsoft Teams 按钮以按下它们的 OneUptime 成员的身份操作。** 事件、警报、片段和维护事件上的 **Acknowledge**、**Resolve**、**Change State**、**Mark as Ongoing**、**Mark as Complete**、**Add Note** 和 **Execute On-Call Policy**，以及通过回应从消息保存的备注，现在会以成员自己的权限做出仪表板对同一操作所做的更改，并将其记在该成员名下。无权在 OneUptime 中做出该更改的成员、超出其标签范围或属于其他项目的记录，以及项目套餐不包含的更改都会被拒绝，并且不会更改任何内容。Microsoft Teams 的 **Acknowledge** 和 **Resolve** 过去需要编辑事件或警报的权限；与仪表板的状态面板一样，它们现在需要更改其状态的权限（**Create Incident State Timeline**、**Create Alert State Timeline**），因此请检查只持有两者之一的自定义角色。**Change State** 只列出该成员可以读取的状态。Teams 的 **Escalate** 会为其卡片所涉及的事件、警报或片段执行策略，不涉及其中任何一项的卡片则会收到回复。执行已归档的值班策略——无论是从记录的 **执行值班策略** 还是通过 API——不会呼叫任何人，其执行日志会说明原因，就像使用这样的策略声明事件时早已如此。请参阅 [Slack](/docs/workspace-connections/slack#从-slack-处理事件警报和活动) 和 [Microsoft Teams](/docs/workspace-connections/microsoft-teams#从-microsoft-teams-处理事件警报和活动)。
- **Ask AI 的操作以提问者的身份进行。** 从 Ask AI 确认或解决事件或警报、通过值班策略呼叫、运行运行手册、更改事件的严重程度、启动 AI 调查以及向仓库写入代码，现在会以提问者自己的权限、标签和所有者做出仪表板对同一操作所做的更改，并将其记在该人名下。确认和解决过去需要编辑事件或警报的权限；与仪表板的状态面板一样，它们现在需要更改其状态的权限（**Create Incident State Timeline**、**Create Alert State Timeline**）。呼叫过去需要编辑事件的权限，现在需要执行值班策略的权限（**Execute On-Call Policies**）；运行运行手册过去需要编辑运行手册的权限，现在需要启动运行手册执行的权限（**Create Runbook Execution**），因此请检查持有旧权限但没有新权限的自定义角色。被拒绝的操作不会更改任何内容，Ask AI 会说明原因。AI 在 Slack 和 Microsoft Teams 中的回答以及自主 AI 调查都不会执行这些操作。请参阅 [Ask AI](/docs/ai/ask-ai#操作以你的身份执行)。
- **SSH 凭据只能通过可以读取运行手册凭据的人，到达运行 OneUptime AI 命令的 Runner。** 使用开启了 **执行 AI 补救命令** 的 Runner 创建 SSH 运行手册凭据，或把这样的 Runner 添加到凭据中，现在需要读取运行手册凭据的权限（`ReadRunbookCredential`，或 `ProjectOwner` 或 `ProjectAdmin`），就像为持有 SSH 凭据的 Runner 开启该开关早已需要的那样；没有该权限，保存会以指明该 Runner 的 `422` 被拒绝。凭据保留升级前分配给它们的 Runner；移除 Runner、使用已有 Runner 保存凭据以及 Kubernetes 凭据不需要更多权限。没有该权限的人创建这样的凭据和开启该开关，在一个项目中会逐一保存：等待另一项保存太久或无法访问 Valkey 的此类保存，会以要求稍后重试的 `400` 被拒绝。不更改开关就保存 Runner——例如编辑其描述——无论由谁保存，都不会等待，也不需要 Valkey。工作流的步骤以项目管理员身份操作，但永远不会借用运行手册凭据或任何其他保存凭据的设置的读取权限：会让 OneUptime AI 的命令使用运行手册凭据的步骤，或指定 SMTP 服务器、通话和短信提供商、SNMP 凭据、视频通话连接、API 密钥或运行手册凭据的步骤会被拒绝，其运行日志会说明必须由能读取它们的人来进行更改。从 14.0.26 到 14.0.31 的升级：这些版本过去询问的是最后保存工作流步骤的人，记录在工作流上只读的 `lastSavedByUserId` 列中。该列会在启动时删除，API 和 Terraform 不再返回它，并且无论是谁保存了工作流，步骤都会被拒绝。请参阅 [Runbook 凭据已移除](#runbook-凭据已移除) 和 [工作流步骤可以做什么](/docs/workflows/configuration#工作流步骤可以做什么)。
- **LLM 提供商的附加参数像其 API 密钥一样被读取，其基础 URL 只能由能读取它们的人更改。** 提供商的 **附加参数** 会随每个请求发送给提供商，并可能携带令牌或标头，因此现在像 **API 密钥** 一样，只有项目所有者和项目管理员（`ProjectOwner`、`ProjectAdmin`）才能读取。其他成员以及持有其角色的 API 密钥在请求 `additionalParams` 时会得到 `422`；它们可以改为读取新的只读字段 `hasAdditionalParams`，该字段说明是否保存了参数，并在每次读取时根据参数计算得出。可以编辑提供商的成员仍然可以替换其 API 密钥和参数。API 密钥和参数会发送到提供商的 **基础 URL**，因此现在更改 `baseUrl` 也需要 `ProjectOwner` 或 `ProjectAdmin`；其他任何人都会得到说明谁可以更改它的 `422`。Terraform 提供程序和 MCP 服务器会省略 API 密钥无权读取的内容，因此管理 `additional_params` 或 `base_url` 的 Terraform API 密钥需要 `ProjectOwner` 或 `ProjectAdmin`。每个读取提供商的人都会读取其 **基础 URL**，因此请不要在其中放入密钥和令牌。请参阅 [谁可以查看提供商](/docs/ai/llm-provider#设置-llm-提供商)。
- **探测器和 AI 代理只能由其项目的成员读取。** 读取项目的探测器或 AI 代理需要可以读取它们的角色，例如 **查看者**、**设置查看者**、**Read Probe** 或 **Read AI Agent**（对于探测器，监视器角色也可以），没有已登录用户或 API 密钥的请求会得到 `401` 的响应。可以读取、创建或编辑监视器、监视器的探测器、网络设备、其发现扫描或网络站点的人，可以读取探测器选择器所显示的项目探测器信息——名称、描述、图标、状态以及新监视器是否以它开始——但不能读取探测器的密钥、版本、标签或数据包捕获报告。探测器的密钥只留给项目所有者和项目管理员。全局探测器的列表只响应已登录的用户。
- **更新或删除要指明其项目。** 已登录用户对项目记录的更新或删除，如果没有指明任何项目（没有 `tenantid` 标头），或者跨其所有项目进行请求（`is-multi-tenant-query` 标头），会以要求传入项目 ID 的 `400` 被拒绝。过去这样的请求会以 `500` 失败。API 密钥在其自己的项目中操作，而 Dashboard 和移动应用总会随更改发送项目，因此两者都不受影响。请参阅 [更改一次只在一个项目中进行](/docs/api-reference/api-reference#更改一次在一个项目中进行)。
- **应用停止等待的数据库语句会被取消。** 当语句运行超过 `DATABASE_QUERY_TIMEOUT_MS`（默认 35 秒）时，应用现在会在数据库上取消它，并关闭它运行所在的连接，而不仅仅是放弃它。在 PgBouncer 后面，这样的语句过去会继续运行，而它所属的创建可能在第一个请求被告知失败之后，由使用该连接的下一个请求提交。语句运行这么久的请求现在会再最多等待 5 秒，让数据库确认取消，然后像以前一样失败。chart 的 PgBouncer 现在会拒绝在其队列中等待空闲服务器连接 30 秒的语句（`pgbouncer.queryWaitTimeoutSeconds`；PgBouncer 自己的默认值是 120 秒），因此它不会在应用放弃之后才开始。如果你运行自己的 PgBouncer 或托管的连接池端点，请把它的 `query_wait_timeout` 设置得低于 `DATABASE_QUERY_TIMEOUT_MS`，并在应用的数据库角色上保留 `statement_timeout`：它仍会结束取消请求无法到达数据库的语句。对 SSO 登录设置的更改，或对 OneUptime AI 可使用的 Runner 和凭据的更改，如果其写入被取消，现在会立即归还其锁，而不是让其他此类更改最多等待一分钟。
- **保留为占位值的 `ENCRYPTION_SECRET` 不再为登录令牌签名。** `ENCRYPTION_SECRET` 未设置、为 `secret`，或为 `config.example.env` 所设置的 `please-change-this-to-random-value` 的安装，以前用这个公开的值为其登录令牌签名。现在，它改用首次启动时生成并保存在自己数据库中的随机密钥签名，因此升级后，它会再要求一次那些无法自行续期的登录：SSO，以及状态页或仪表板的密码。按照 [生成随机密钥](/docs/installation/docker-compose#生成随机密钥) 设置了自己的 `ENCRYPTION_SECRET` 的安装不受影响。
- **工作流的字段列表有了通俗的名称，被监视的相关记录的变化也能被听到。** **On Update** 触发器的 **Listen on** 现在叫 **Fields to watch**，**Select Fields** 现在叫 **Fields to pass on**。两者都从列表中选择，已保存的工作流保留原有的字段。监视相关记录本身的触发器，例如 `{"currentIncidentState": true}`，以前从不运行，因为更新改变的是记录的 `currentIncidentStateId`：现在这个 ID 变化时它就会运行，所以请检查那些一直悄悄闲置的工作流。**运行工作流** 除了用 ID，还可以用编号或名称找到记录，并把为触发器输入的 JSON 作为 JSON 发送：Manual 触发器的 **JSON** 以对象的形式到达，因此后面的步骤无需 **Text to JSON** 步骤就能读取其中的字段。
- **登录 Cookie 留在 HTTPS 上，HTTPS 安装会告诉浏览器留在那里。** OneUptime 以前设置 Cookie 时不带 `Secure`，因此通过 HTTPS 登录的浏览器，仍会在发往同一地址的任何普通 HTTP 请求中带上它的会话。现在，浏览器处于 HTTPS 时 OneUptime 设置的每个 Cookie 都是 `Secure`，而 `HTTP_PROTOCOL=https` 的安装会为它的 `HOST` 发送 `Strict-Transport-Security`：见过它的浏览器在一年内、在所有端口上只通过 HTTPS 访问这个名称（`HSTS_MAX_AGE_SECONDS`，`config.example.env` 现在列出了它；设为 `0` 会让浏览器忘掉它）。自定义域名上的状态页面和仪表板，只要通过 HTTPS 提供，就会得到 `Secure` Cookie，但不会得到 `Strict-Transport-Security`。浏览器在升级前已有的 Cookie，会在会话续期时或下次登录时被替换。使用 `HTTP_PROTOCOL=https` 时，必须通过 HTTPS 登录：通过普通 HTTP 登录 `HOST` 将不再保持登录状态。如果前面有你自己的代理，请确认它发送 `X-Forwarded-Proto`，Caddy 和 [设置 HTTPS](/docs/installation/docker-compose#设置-https) 中的 Nginx 示例都会发送。通过普通 HTTP 提供的安装（`HTTP_PROTOCOL=http`）没有任何变化。
- **OneUptime 拒绝保留为占位值的 `ONEUPTIME_SECRET`。** OneUptime 自己的各个服务用 `ONEUPTIME_SECRET` 向彼此证明某个调用来自它们之一，而仓库为它附带的值现在无论来自哪个调用方都会被拒绝：未设置、`secret`，或 `config.example.env` 中的占位值（它们都包含 `please-change-this`）。保留了这类值的安装，其应用和 worker 无需任何更改：它们改用从安装自身的令牌签名密钥派生出的密钥相互调用。`npm start` 和 `npm run update` 现在会在 `ONEUPTIME_SECRET` 仍为占位值时，在 `config.env` 中为它设置一个随机值。如果你以其他方式启动容器，或在 Helm 中把 `oneuptimeSecret` 设为占位值，而你自己的脚本会用 `ONEUPTIME_SECRET` 调用 OneUptime，请按照 [生成随机密钥](/docs/installation/docker-compose#生成随机密钥) 所示，为它设置一个较长的随机值。设置了自己的 `ONEUPTIME_SECRET` 的安装不受影响。
- **OneUptime 自己的服务只在请求头中发送 `ONEUPTIME_SECRET`，且只发给接受它的路由。** 这些路由只从请求头 `clusterkey` 中读取它。URL 中带有它的请求会被拒绝。OneUptime 中没有任何地方调用的路由已被移除：队列统计和失败的作业（`GET .../queue/stats`、`GET .../queue/size`、`GET .../queue/failed`），以及待处理的监视器（`GET /monitor/pending-count/...`、`GET /monitor/pending-list/...`）。管理员仪表板中的支持包会显示队列。你的脚本若带着 `ONEUPTIME_SECRET` 调用某个路由，现在要在 `clusterkey` 请求头中发送它；如果曾把它放进 URL，请在应用和每个使用它的服务上更换 `ONEUPTIME_SECRET`。安装自身的服务无需任何更改，滚动升级期间也是如此。
- **PostgreSQL 只在服务器本机上应答，新安装从一开始就有自己的数据库密码。** `docker-compose.yml` 过去在服务器的所有地址上发布 PostgreSQL 的端口 5400。现在它只发布在 `127.0.0.1` 上，`npm run backup` 和 `restore.sh` 仍像以前一样在那里访问它，开发环境也以同样的方式发布它的 PostgreSQL、ClickHouse 和 Valkey 端口。另一台机器上原先连接端口 5400 的程序，现在需要一条 SSH 隧道，或者按 [备份与恢复](/docs/installation/docker-compose#备份与恢复) 所示发布的私有地址。在新安装上，如果 `DATABASE_PASSWORD` 仍是 `config.example.env` 中的占位值，`npm start` 会在 PostgreSQL 创建数据库之前把它替换成一个随机值。数据库已经存在的安装会保留原来的密码，只要它还是占位值，`npm start` 就会发出警告：[更改数据库密码](/docs/installation/docker-compose#更改数据库密码) 介绍了如何更改。如果你注释掉了 `docker-compose.yml` 中的端口那一行，`git pull` 会停在这个文件上：运行 `git checkout docker-compose.yml`，然后再 pull 一次。Helm 安装没有任何变化。
- **随附的 Runner 不再运行仓库的命令，并且只持有它需要的内容。** Docker Compose（它的 `runner` 服务）和 Helm chart（`runner.enabled`）启动的 Runner 为每个没有自己 Runner 的项目处理 AI 代码修复。它不再运行代码仓库的设置、构建和测试命令，它的代码代理也没有运行命令的工具：修复会被写好，拉取请求打开时验证显示为跳过，由你的仓库自己的 CI 检查这次更改。它启动时也只带有自己的 OneUptime URL、密钥和遥测设置，而不是应用的整个环境；你通过 `runner.extraEnv` 或 Compose 覆盖文件给它的设置会保留。若要在拉取请求打开之前构建并测试修复，请运行 [你自己的 Runner](/docs/ai/ai-agent#运行你自己的-runner)：它会像以前一样验证修复。你自己安装的 Runner 不受影响。
- **错误的双因素验证码按账户统计，无论来自哪里。** 登录的密码正确后，来自身份验证器应用的每个错误验证码都会计入该账户，无论从哪个地址或网络输入：连续 5 个之后，下一个验证码在检查前需要等待，起初 1 分钟，每输错一次等待时间翻倍，最长 1 小时。备用代码有自己单独的计数，因此应用的错误验证码永远不会拦住备用代码，安全密钥也永远不会被拦住。等待开始时，账户所有者会收到邮件，每天最多一次。验证码正确的登录、新密码，或主管理员重置双因素身份验证都会结束等待，错误验证码会在最后一个之后一天被遗忘。在 5 次以内输对验证码的人不会察觉任何变化。参见 [您的账户](/docs/introduction/your-account)。
- **全局探测器和内置 Runner 不再使用仓库自带的密钥进行认证。** 全局探测器运行安装中每个项目的监视器，内置 Runner 为每个项目提供 AI 代码修复，因此它们出示的密钥必须是安装自己的，而绝不能是 OneUptime 仓库中公开的值。`REGISTER_PROBE_KEY`（用于注册全局探测器）、全局探测器自身的密钥（`GLOBAL_PROBE_1_KEY`、`GLOBAL_PROBE_2_KEY`）以及 Runner 的 `ONEUPTIME_RUNNER_KEY`，现在在未设置、为 `secret` 或为 `config.example.env` 中的占位值（它们都包含 `please-change-this`）时都会被拒绝。`npm start` 和 `npm run update` 会在它们仍为占位值时，在 `config.env` 中为每个设置一个随机值，内置探测器会用新密钥重新注册，而不会丢失它的监视器。Helm chart 已经为所有这些生成随机值。如果你以其他方式启动容器，或在其中一个密钥仍为占位值时运行全局探测器或集群内 Runner，请按照 [生成随机密钥](/docs/installation/docker-compose#生成随机密钥) 所示将它设为一个较长的随机值；在此之前，该探测器或 Runner 无法注册。你自己安装的、已经有自己密钥的自定义探测器和 Runner，以及设置了自己密钥的安装，都不受影响。
- **探测器、Runner、基础设施代理和 OneUptime 自己的服务只在它们调用的服务器上跟随重定向。** 带有其中任何一个密钥的请求，只跟随到同一地址、或到从 `http` 改为 `https` 的同一地址的重定向，不会跟随到其他地方：重定向到另一台服务器会使请求失败，错误中会写明那台服务器。如果你的 OneUptime 地址重定向到另一个主机名，例如从旧域名重定向到新域名，请把探测器和 Runner 的 `ONEUPTIME_URL`，以及基础设施代理的 `--oneuptime-url`，设为它重定向到的地址。直接响应的地址，或只是从 `http` 改为 `https` 的地址，不受影响。
- **内置的 ClickHouse 和 Valkey 现在有各自的密码。** 当 `CLICKHOUSE_PASSWORD` 或 `VALKEY_PASSWORD` 在 `config.env` 中仍是 `config.example.env` 的占位值时，`npm start` 和 `npm run update` 现在会给它一个随机值，已有的安装也是如此。只有当 `CLICKHOUSE_HOST` 或 `VALKEY_HOST` 指向 Docker Compose 运行的 ClickHouse 或 Valkey 时才会这样做：两者每次启动时都会读取自己的密码，因此同一次启动会用新密码重新创建它们，ClickHouse 会保留其数据。你自己用来登录其中任一者的工具需要 `config.env` 中的新值。你在别处运行的 ClickHouse 或缓存的占位值会保持原样，`npm start` 会提示这一点。应用现在还会在启动时发出警告：当 `REGISTER_PROBE_KEY` 未设置或是仓库自带的值时，或者某个数据存储的密码是这样的值时。探测器、Runner 或 AI 代理的密钥不能再设置为这样的值，持有这种密钥的你自己的 Runner 将无法连接，直到你在仪表板中重置其密钥并把新密钥交给该 Runner。使用 Helm 和 Altinity operator（`clickhouseOperator.altinity.enabled`）时，新安装会为 operator 自己的 ClickHouse 用户设置一个随机密码，而不是其 chart 为每个安装自带的密码。已有的安装会保留其密码，`helm upgrade` 会说明如何更改。
- **入站邮件需要你自己的 Webhook 密钥。** 设置了 `INBOUND_EMAIL_DOMAIN` 之后，只有当 Webhook URL 以 `INBOUND_EMAIL_WEBHOOK_SECRET` 结尾时，OneUptime 才会接收来自 SendGrid 的邮件。只要它为空或是设置指南中的占位符，每封邮件都会以 `503` 被拒绝，没有任何邮件能到达 Incoming Email Monitor 或工作流；应用会在启动时说明这一点，`helm upgrade` 也会。如果 SendGrid 的 Inbound Parse 设置中的 Destination URL 已经以你自己的长随机值结尾，就把 `INBOUND_EMAIL_WEBHOOK_SECRET` 设为该值；否则先让该 URL 以一个新值结尾，再把密钥设为同一个值，如 [配置 OneUptime](/docs/self-hosted/sendgrid-inbound-email#配置-oneuptime) 所示。在 Docker Compose 上，在 `config.env` 中设置它并运行 `npm start`；在 Helm 上，设置 `inboundEmail.webhookSecret` 并运行 `helm upgrade`。SendGrid 会在最多三天内重试被拒绝的邮件，因此在此期间发送的邮件会在设置好之后到达。已经设置了自己密钥的安装不会有任何变化。
- **内置 Runner 用自己的密钥注册，不再持有 `ONEUPTIME_SECRET`。** Docker Compose（它的 `runner` 服务）和 Helm chart（`runner.enabled`）启动的 Runner 现在用自己的 `ONEUPTIME_RUNNER_KEY` 注册，应用也会拿到这个密钥，因此它的容器不再持有 `ONEUPTIME_SECRET`，即 OneUptime 自己的各个服务相互调用所用的密钥。`npm run update` 和 `helm upgrade` 会完成这些设置。如果你以其他方式启动容器，请把 Runner 的 `ONEUPTIME_RUNNER_KEY` 也交给应用，在 Runner 上把 `ONEUPTIME_RUNNER_SHARED` 设为 `true`，并从它的环境中去掉 `ONEUPTIME_SECRET`。早期版本的 Runner，或仍被提供 `ONEUPTIME_SECRET` 的 Runner，会继续用它注册，应用会在日志中提示应当更新该 Runner。
- **全局 Runner 负责 OneUptime AI 的代码修复，共享 Runner 已移除。** 内置的全局 Runner，以及主管理员添加的每个全局 Runner，现在都会在每个在 **全局 Runner** 上工作的代码存储库中工作：即在使用全局 Runner 的项目中，Code 里的 Runner 设置选择了它的存储库，或在没有默认 Runner 的项目中没有选择 Runner 的存储库。关闭了全局 Runner 的项目，以及选择了自己 Runner 的存储库，不受影响。在全局 Runner 上，修复从不运行存储库自己的设置、构建和测试命令，代码代理也没有运行命令的工具：修复会被写好并打开供审查，验证显示为跳过，与之前在共享 Runner 上一样。你自己的 Runner 仍会构建并测试修复：请参阅[运行你自己的 Runner](/docs/ai/ai-agent#运行你自己的-runner)。全局 Runner 只通过 HTTPS 访问互联网上的 Git 服务器；但在自托管的 OneUptime 上，它可以访问服务器本身可以访问的私有 Git 服务器。它仍然从不运行 Bash、SSH 或 kubectl 步骤、OneUptime AI 的命令，或需要凭据的步骤。全局 Runner 只为它接手的那个修复工作：只有在处理该修复期间，它才会获得该修复的详细信息及其存储库的令牌。在每个 Runner 上，修复为 GitHub 存储库获得的令牌现在只能访问那一个存储库，而不是 GitHub App 能访问的每个存储库，并且修复结束时 Runner 会撤销它。上面的说明称为内置 Runner 的那个独立的共享 Runner 已移除。Docker Compose 不再有 `runner` 服务，也不再使用 `ONEUPTIME_RUNNER_KEY`、`ONEUPTIME_RUNNER_PORT` 或 `ONEUPTIME_RUNNER_ONEUPTIME_URL`：`npm run update` 会删除旧容器（如果你手动运行 Compose，则由 `docker compose up -d --remove-orphans` 删除），你可以从 `config.env` 中删除这三行。Helm chart 不再有 `runner` 部署，并会忽略 `runner.*` 值；它的 schema 仍然接受这些值，以便旧的 values 文件继续可用：请从你的 values 中删除 `runner:`，并把 `runner.keda` 移到字段相同的 `globalRunner.keda`。仍以共享 Runner 方式启动（`ONEUPTIME_RUNNER_SHARED` 设为 `true`）的 Runner，现在会在日志中说明共享 Runner 已移除，然后停止运行：请把它从你的部署中删除。如果你设置了 `GLOBAL_RUNNER_REPLICAS=0` 或 `globalRunner.enabled: false`，现在这也会停止在 **全局 Runner** 上工作的存储库中的 AI 代码修复：请重新开启全局 Runner，或在 Code 中为这些存储库选择你自己的 Runner。管理员仪表板中位于 **设置 → 人工智能** 下的全局 AI 代理页面已移除：要管理全局 Runner，请依次打开 **设置** 、 **全局 Runner** 。用该页面上某个全局 AI 代理的 ID 和密钥启动的 Runner 不再接收工作，并会说明这一点：请改用全局 Runner 的 ID 和密钥启动它。项目在 12.0 之前创建的 AI 代理会照常工作。请参阅[全局 Runner](/docs/runbooks/agents#全局-runner)。
- **探测器和 Runner 的错误密钥会被计数。** 一个地址在一刻钟内，针对同一个探测器、Runner 或 AI 代理最多只能发送十个不同的错误密钥，针对 `REGISTER_PROBE_KEY` 最多只能发送十个不同的错误值。超过之后，在这一刻钟结束前，它对该探测器、Runner 或代理的请求以及它的注册都会收到 `429`，即使密钥正确也一样。仍在发送重置前旧密钥的探测器或 Runner，无论调用多少次，都只算一个错误密钥，因此永远不会因此被拒绝。从私有网络地址（也就是内置探测器和 Runner 发起调用的地方）发送的密钥完全不计数，因此在它们旁边发送的任何内容都无法让它们被拒绝。
- **每个安装都运行自己的全局 Runner。** Docker Compose 中新的 `global-runner` 服务，以及 Helm chart 中的 `globalRunner` 部署，会运行所有未选择自己 Runner 的项目的 JavaScript 步骤，每个步骤都在只能访问互联网的沙箱中运行。它持有自己的密钥 `GLOBAL_RUNNER_KEY`（`npm start` 和 `npm run update` 会为它设置随机值，chart 也会生成它），不持有服务器的任何其他东西。选择了 Runner 的步骤会保留它，而现有的 Runbook 密钥只有在你打开其 **全局 Runner 可以使用** 开关后才会交给它。要关闭它，请在 `config.env` 中设置 `GLOBAL_RUNNER_REPLICAS=0`，或在 chart 中将 `globalRunner.enabled` 设为 `false`。参见 [全局 Runner](/docs/runbooks/agents#全局-runner)。
- **Runbook 机密和 Runbook 步骤使用的凭据已成为 Runbook 变量。** Runbook 像工作流一样拥有变量：每个 Runbook 都能使用的全局变量位于 **运行手册 → 设置 → 全局变量** ，Runbook 自己的变量位于其 **设置 → 变量** 。变量是普通值或机密，机密会被加密、无法读回，并在步骤输出中被隐藏。每个 Runbook 机密现在都是同名的机密全局变量，保留其值、Runner 和全局 Runner 开关（现在称为 **全局 Runner 可以使用** ），`{{runbookSecrets.NAME}}` 仍会读取它。SSH 步骤现在运行 bash 脚本并用机密变量登录，Kubernetes 步骤现在是 kubectl 步骤，使用 kubeconfig 变量运行由 kubectl 命令组成的脚本。每个已保存的步骤都已迁移到这种形式，其凭据保存的内容已复制到机密全局变量中，并且行为保持不变。凭据曾保留在 **运行手册 → Runner** 下的 **AI Access** 页面，供 OneUptime AI 自己的命令使用，迁移后的 Kubernetes 步骤也曾保留其凭据和操作，因此早于此版本的 Runner 仍像以前一样运行它，直到 [Runbook 凭据被移除](#runbook-凭据已移除)。新的 kubectl 步骤，以及脚本或 kubeconfig 被更改后的迁移步骤，需要此版本的 Runner：较旧的 Runner 会让这样的步骤失败并说明原因，因此请更新你的 Runner。参见 [Runbook 变量](/docs/runbooks/variables)。
- **在更多部署中，访问者保留自己的地址。** OneUptime 按访问者连接时所用的地址来计算访问者，用于登录限制、其他按地址的限制以及 IP 允许列表。它的 ingress 现在除 IPv4 外也监听 IPv6，并且可以在 `docker-compose.override.yml` 中为 Docker Compose 的网络开启 IPv6（需要 Docker Engine 27 或更高版本），这样通过 IPv6 来的访问者会保留自己的地址，而不是 Docker 转交时所用的地址。如果入口是同一台服务器上你自己的反向代理，请只在 `127.0.0.1` 上发布 ingress（`ONEUPTIME_HTTP_PORT=127.0.0.1:8080`），让访问者只能通过代理访问 OneUptime。只要 ingress 仍在所有地址上发布，`npm start` 就会提示。使用 Helm 时，`nginx.service.externalTrafficPolicy: Local` 会让每个访问者的地址穿过会传递地址的负载均衡器后仍然保留；在未设置之前，`helm install` 和 `helm upgrade` 会提示这一点。**管理员仪表板 → OneUptime 健康状况** 会在多人从同一个私有网络地址登录时给出提示。在你设置其中某一项之前，网络和 Service 保持不变。nginx 以前对任何取值都会拒绝的 `NGINX_LISTEN_OPTIONS` 现在可以使用了。参见[访问者地址](/docs/installation/docker-compose#访问者地址)。
- **代码存储库会选择自己的 Runner，Runner 不再有 AI 代码修复开关。** 存储库在代码中的设置会选择 AI 在其中工作所用的 Runner，没有选择的存储库在其项目使用全局 Runner 时在全局 Runner 上工作。升级会沿用每个项目的选择：它的存储库会选择它曾开启 **Runs AI Code Fixes** 的那个 Runner（最近一次有响应的那个），该开关随即移除。现在 Runner 只领取选择了它的存储库的代码工作，也只有它会获得这些存储库的令牌；没有被任何存储库选择的 Runner 不领取任何工作。参见 [选择存储库的 Runner](/docs/ai/ai-agent#选择存储库的-runner)。
- **OneUptime AI 可以用任意运行手册修复，或只用规则允许的运行手册修复，规则会选择自己的 Runner。** 自动补救规则不再询问 **修复方式**：OneUptime AI 通过受影响集群或主机上的 AI 代理修复它所匹配的内容，可以运行项目中合适的运行手册（任意运行手册，或只运行规则在 **更多字段** 中指定的 **运行手册**），并在规则在那里选择的 **Runner** 上运行自有命令。没有规则时，OneUptime AI 也会为每个新事件或警报提出合适的运行手册，供您批准。以 **修复方式** 为 **运行手册** 保存的规则会继续在每次匹配时启动其运行手册（**每次都运行**）。Runner 不再有 **执行 AI 补救命令** 开关：为规则或为 Kubernetes 集群的 AI 访问选择 Runner，才能让 OneUptime AI 的命令在其上运行，选择持有 SSH 凭据的 Runner 需要读取运行手册凭据的权限。升级会让每条规则继续做它原来做的事：由 AI 编写命令且未指定 Runner 的规则，会指定其项目中它运行过的 Runner；如果只有一个，就选择那个 Runner。任何 Runner 的开关都不会改变，因此绑定到开关关闭的 Runner 的集群，会在其 AI 代理页面上请您重新选择该 Runner。参见 [哪些事件会被调查和修复](/docs/ai/ai-sre#哪些事件会被调查和修复)。
- **运行手册步骤会在运行之前请求批准。** 批准开关位于它所拦住的步骤上，即 **运行此步骤之前需要批准** ，而不是前一个步骤上。升级会移动每个运行手册的审批，让每个审批停在原来停的位置：某个步骤之后的审批变为下一个步骤之前的审批；后面跟着 Manual 步骤的步骤之后的审批，变为该 Manual 步骤自身的停顿；最后一个步骤之后的审批变为末尾的 Manual 步骤 **Approve the result** 。已经开始的执行会按开始时的方式结束。在 API 和 Terraform 中，该开关是 `requireApprovalBeforeRunning`；`requireApproval` 仍然有效，表示该步骤之后的审批，因此开启它的 Terraform 配置在升级后会计划一次对 `steps` 的就地更新，应用它不会改变运行手册的运行方式。请参阅 [失败处理与审批](/docs/runbooks/authoring#失败处理与审批)。
- **未选择 Runner 的代码存储库跟随项目的默认 Runner。** 以前，即使项目有默认 Runner，它也在全局 Runner 上工作；GitHub App 导入的存储库从默认 Runner 的副本开始，之后更换默认 Runner 也不会移动它。现在，未选择的存储库在项目的默认 Runner 上工作，并像运行手册步骤一样随默认 Runner 转移；在没有默认 Runner 的项目中，它和以前一样在全局 Runner 上工作。升级会让每个存储库留在原来工作的地方：在已有默认 Runner 的项目中未选择 Runner 的存储库改为选择 **全局 Runner**，选择了 Runner 的存储库保留它。在 API 和 Terraform 中，`isGlobalRunnerPicked` 表示存储库选择了 **全局 Runner**。参见 [选择存储库的 Runner](/docs/ai/ai-agent#选择存储库的-runner)。
- **当整个服务器要求使用 SSO 时，登录页面只提供 SSO，全局提供商也集中到一个页面。** 当整个服务器开启 "Require SSO to Sign In" 时，登录、单点登录和注册页面会为每个已启用的全局 SSO 提供商显示一个按钮，没有密码、通行密钥、Microsoft 登录和注册。服务器同样会拒绝这些方式，包括用密码登录的脚本；只有主管理员的密码或通行密钥仍能在 `/accounts/admin-login` 登录。用密码登录的人要打开项目，需要用 SSO 登录，而该页面现在也会提供能让人登录该项目的全局提供商。在 Admin Dashboard 中，Global SSO 和 Global OIDC 列表合并为设置下的一个单点登录页面，提供商下方是 "Require SSO to Sign In"，旧地址会打开这个页面。请参阅 [全局 SSO](/docs/identity/global-sso#强制使用-sso)。
- **"拥有"范围的权限只触及其所属团队自己拥有的内容。** 限定为 **拥有的** 范围的团队权限，过去会触及执行操作的人或其任一团队拥有的资源：某人如果同时属于一个可以更改自己拥有的事件的团队和另一个只能查看自己拥有的事件的团队，就连第二个团队的事件也能更改。现在，每个团队的"拥有"范围权限只触及此人拥有的和该团队拥有的内容，绝不触及只由此人另一个团队拥有的内容——无论是读取、更改和删除资源，添加或移除资源的所有者（因此无法通过这种方式把第一个团队设为第二个团队事件的所有者），从所属记录继承所有者的备注或其他记录，还是遥测数据。自定义角色的"拥有"范围权限触及被授予该角色的每个团队拥有的内容。覆盖整个项目或限定到标签的权限，以及个人自己拥有的内容，与以前相同。依赖其他团队所有权的人，需要把自己的团队也设为这些资源的所有者，或者获得覆盖整个项目的权限。请参阅 [范围](/docs/permissions/index#范围一条允许权限能覆盖多远)。
- **限定到标签的团队权限，无论以什么范围保存，都再次只限于这些标签。** 范围列是带着默认值"全部"加入的，因此旧版安装中限定到标签的每条权限都被保存为"全部"，API 或 Terraform 调用方带标签但不带范围写入的权限也是如此——而每项检查都把这样的行读作覆盖整个项目，仪表板却将其显示为 **仅限带有特定标签的资源**。现在它触及仪表板所显示的内容：带有其某个标签的资源。应触及所有资源的团队，需要不带标签的该权限。项目所有者、项目管理员以及 Settings 和账单角色照旧覆盖整个项目。
- **删除标签会移除只限定到该标签的权限。** 团队、API 密钥或自定义角色的权限，如果其所有标签都被删除，标签消失后本应什么都触及不到，但由于没有剩下任何标签，它被读作覆盖整个项目的权限。现在它会在标签之前被移除，因此每个人能做的事都保持删除之前的样子。仍保留其另一个标签的权限会保留下来。
- **私密事件、警报或片段只能通过拥有它的团队来更改。** 某人同时属于一个可以更改事件的团队和另一个拥有某个私密事件、但只能查看它的团队，就可以通过第一个团队更改该事件：编辑它、更改其状态、添加备注、所有者和角色，以及删除它，无论是在仪表板、API、批量操作、Slack、Microsoft Teams 还是 OneUptime AI 中。现在，私密记录只能用拥有它的团队的权限（每项权限都有各自的范围和标签）以及被指定为其所有者的人的权限来更改；它的备注、所有者、状态历史、角色、关联、片段成员和通话也是如此。它的状态历史、公开备注、角色、SLA 和度量值现在也和它的其他部分一样，只有可以读取该记录的人才能读取。项目所有者和项目管理员以及工作流步骤仍可以像以前一样更改任何私密记录。拥有私密记录但没有任何权限的团队会让其成员看到这些记录，但不能更改其中任何一条；待处理的邀请也不再显示团队的私密记录。请把成员应使用的权限授予拥有私密记录的团队，或把这些成员设为所有者。请参阅[私密事件、警报和片段](/docs/permissions/index#私密事件警报和片段)。
- 有关移动或收紧的端点，包括 `GET /api/global-config/license` 以及自托管安装不再提供的许可证服务器端点，请参阅上面的 [API 和端点的变更](#api-和端点的变更)。
:::

### 工作流步骤以项目管理员身份运行

工作流的 Find、Create、Update 和 Delete 步骤，以及它的 On Create、On Update 和 On Delete 触发器，过去以 OneUptime 本身的身份运行：不对它们进行任何权限、列或套餐检查。现在它们以工作流所在项目的 **项目管理员** 身份、按项目的套餐运行。请参阅 [工作流步骤可以做什么](/docs/workflows/configuration#工作流步骤可以做什么)。

现有工作流会发生的变化：

- 创建、更改或删除团队、团队成员、团队权限、自定义角色或 API 密钥权限的步骤会被拒绝，无论它要授予什么，包括 **项目所有者** 和 **项目管理员**：工作流步骤不会改变谁能访问项目。这些更改由管理项目团队和 API 密钥的人来做。
- 编辑或删除动态条目、写入通知日志、设置 OneUptime 自行维护的值（已验证的 CNAME、团队的保护开关、主要事件角色、通知和提醒字段、当前谁在值班、SLO 的结果、私有用户的密码重置令牌……）或把记录移到另一个上级之下的步骤会被拒绝。完整列表见该页面。
- 通过发送 `createdIncidentTemplateId` 从模板声明事件的 **Create One Incident** 步骤会被拒绝。请改为在该步骤的 **事件模板** 设置中选择模板，并从其 **JSON Object** 中去掉 `createdIncidentTemplateId`。这样该步骤就会像仪表板那样从模板声明事件——步骤设置的所有内容优先，包括状态——添加模板的所有者，并记录该模板。仍在发送该列的步骤，其运行日志会指向该设置。请参阅 [从模板声明事件](/docs/workflows/components#根据模板声明事件)。
- 选择探测器或 AI 代理由谁创建的步骤会被拒绝。
- 指定 SMTP 服务器、通话和短信提供商、SNMP 凭据、视频通话连接、API 密钥或运行手册凭据的步骤会被拒绝——例如设置状态页 SMTP 服务器的步骤，或向 API 密钥授予权限的步骤。步骤永远不会借用保存凭据的设置的读取权限：必须由能读取它们的人进行该更改。保留记录已指定的设置或将其清空的步骤不会被拒绝。
- 在 OneUptime Cloud 上，创建或更改项目套餐不包含的内容的步骤会被拒绝，并说明所需的套餐，就像仪表板一样。
- Update 步骤不再写入项目：记录会留在它所在的项目中，和以前一样。

被拒绝的步骤会走其 **错误** 输出，不做出被拒绝的更改，其运行日志会指明该步骤和原因（Create Many 步骤会在被拒绝的记录处停止，保留它之前创建的记录）。升级后，请查看工作流的 **运行记录**，找出被拒绝的步骤。

不变的方面：API、Terraform 和 MCP 服务器早已对其调用方执行这些检查，现在仍然如此，因此它们没有任何变化。与其他系统通信的工作流步骤（API、电子邮件、聊天、Custom Code、AI）不受影响。谁可以编辑或运行工作流也没有变化。

审计日志现在会记录工作流步骤所做的更改，并以工作流当时的名称指明该工作流。过去它们是系统事件，只有在开启 **存储系统事件** 时才会记录。审计日志的两个新列 `workflowId` 和 `workflowName` 会在启动时添加；升级前写入的条目读起来与以前相同。

Slack 和 Microsoft Teams 操作同样受项目套餐约束：在不包含值班功能的套餐上从聊天中通过值班策略呼叫，会被拒绝并说明所需的套餐，就像在仪表板中一样。

### IPv6 的 Ping、Port 和 SSL 监视器

粘贴时带有前后空白的 Ping 或 Port 目标——从 looking glass 或路由器配置中复制地址时就会这样——过去会被截断存储：`2001:518:2800:9::2 ` 会变成主机 `2001` 和端口 `518`。两部分都是合法的，因此不会有任何失败，也不显示错误；监视器只是在监视一个没有人输入过的主机。IPv4 地址从未受到影响，因为其中没有可以拆分的冒号。14 修复了解析问题，同时修复了 macOS 和 FreeBSD 探测器上的 IPv6 Ping 监视器立即且永久失败（并被报告为真实故障）的问题，以及 IPv6 SSL 监视器以 `ENOTFOUND` 失败的问题。

已存储的目标没有迁移，因此 **请在升级后重新打开每个 IPv6 的 Ping、Port 和 SSL 监视器并再次保存**，并检查它显示的目标。预计在 macOS 或 FreeBSD 探测器上一直失败的监视器会开始报告真实情况，这可能会解决事件，也可能引发新的事件。

### 日志和追踪按属性值搜索时使用索引

按属性值过滤的日志和追踪（例如 `@http.route:/orders` 或在分面侧栏中点击的值）过去会读取时间范围内每一行日志或每个 span 的属性。在繁忙的安装中，跨越几个小时或更长时间的搜索可能会在 45 秒的查询限制处停止。14 为日志表和 span 表的属性值添加了索引，因此这类搜索只读取表中可能包含该值的部分。列表、图表、分面计数和导出返回与以前相同的结果，只是更快。

对少数行才有的值帮助最大，例如请求路径，或用户、租户、订单、会话的 ID。大多数行都有的值（例如 `GET`）提升不大，通配符、包含、排除、比较和 `@k:*` 读取的数据量与以前相同。

无需任何操作。启动时，OneUptime 会在不重写 `LogItemV3` 和 `SpanItemV3` 的情况下为它们添加索引，并在新的日志和 span 到达时为其建立索引。随后，ClickHouse 会在后台为已有的日志和 span 建立索引，与数据摄取和搜索同时进行：它会把每一行的属性读取一次，工作量大约相当于对所保留的全部数据做一次搜索。较早的日期会在它处理到时变快。索引会让这两张表增大几个百分点，在我们的测量中为 4%。

如需跟踪后台建立索引的进度，请在 `clickhouse-client` 中运行以下语句。它会列出仍在建立索引的每张表以及剩余的数据部分数；索引建立完成后不返回任何行：

```sql
SELECT table, parts_to_do
FROM system.mutations
WHERE command LIKE '%idx_attribute_values%'
  AND NOT is_done;
```

如果建立索引拖慢了非常大的安装，请停止它（`oneuptime` 是默认的集群名称）：

```sql
KILL MUTATION ON CLUSTER 'oneuptime'
WHERE command LIKE '%idx_attribute_values%';
```

此后，它尚未处理到的日期会照常搜索，直到再次合并或过期。

### Kubernetes 代理 chart：Kubernetes AI 代理

`kubernetes-agent` chart 现在默认运行 **Kubernetes AI 代理**：一个小型的只读 Pod（`component=ai-agent`，镜像 `oneuptime/agent`），让 OneUptime AI 在调查该集群上的事件或警报时可以运行 `kubectl`。它取代了 `aiAccess.enabled=true` 安装的集群内 Runner。它与 OneUptime 12 中停用的 AI Agent 无关（[如果你运行过独立的 AI Agent](#如果你运行过独立的-ai-agent)）。

- **请先升级 OneUptime 服务器，再升级 chart。** AI 代理需要较旧服务器所没有的 API。面对这样的服务器，它会记录"This OneUptime server does not have the Kubernetes AI agent API"并每 5 分钟重试一次——而 chart 升级已经移除了旧的集群内 Runner。在你能够升级服务器之前，请安装与之匹配的 chart 版本（`--version <your OneUptime version>`）。
- **如果你的升级会等待，请镜像该镜像，或选择不启用代理。** chart 升级会添加一个拉取 `docker.io/oneuptime/agent` 的 Pod。如果你的节点通过镜像仓库或镜像允许列表拉取镜像，并且你使用 `--wait` 或 `--atomic`、Terraform 或 Flux 进行升级，请镜像该镜像并设置 `aiAgent.image.repository`（私有镜像仓库还需设置 `aiAgent.imagePullSecrets`），或者传入 `--set aiAgent.enabled=false`。否则 Pod 永远不会就绪，升级会超时，而 `--atomic` 会回滚整个发布。
- **`aiAccess` 设置会延续。** 写入权限、命名空间列表、节点操作开关和 `aiAccess.extraEnv` 会一直生效，直到你设置相应的 `aiAgent.*` 值，而该值始终优先。`aiAccess.enabled=false` 不会关闭 AI 代理——`--set aiAgent.enabled=false` 才会——`aiAccess.image` 和 `aiAccess.resources` 不会延续。
- **集群的 AI 设置会保留**，服务器升级会做两处更改：有人解除绑定或删除了其 Runner（集群内 Runner 或其他任何 Runner）的集群，会以关闭 kubectl 访问的状态开始；而项目从未开启 **Enable AI Command Execution** 的集群上的 **自动** 或 **跳过批准**，会变为 **请求批准**。
- **要降级 chart，请使用 `helm rollback`**，而不是 `helm upgrade --version <older version>`：较旧 chart 的 schema 会拒绝存储在发布中的 `aiAgent` 值。在升级后一周内，回滚会恢复集群内 Runner，一旦 AI 代理停止，它会自行重新连接。在那之后，OneUptime 可能已经移除了旧的 Runner，回滚后的 Runner 不会被使用，直到你通过 API 或 Terraform 再次将其绑定到集群（集群的 **AI Access Runner**；项目所有者、项目管理员或 **Edit AI Rule** 可以执行此操作），或者再次升级 chart。

```bash
helm repo update
helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \
  --namespace oneuptime-agent --reset-then-reuse-values \
  --set aiAgent.enabled=true
```

如果你的发布名称和命名空间不同，请使用你自己的。Kubernetes 代理页面上的 [升级代理](/docs/telemetry/kubernetes-agent#升级代理) 有详细说明，[AI SRE – 集群访问](/docs/ai/ai-sre#集群访问让-oneuptime-ai-运行-kubectl) 解释了代理可以做什么，以及如何让它修复它发现的问题。

### AI 可以做什么由 AI 代理设置

Kubernetes 集群或基础设施资源上的调查和修复，现在是 AI 代理自身的设置——chart 的 `aiAgent.investigation` 和 `aiAgent.fixes`，或资源 AI 代理运行处的 `ONEUPTIME_AI_INVESTIGATION` 和 `ONEUPTIME_AI_FIXES`。代理报告它们，OneUptime 应用它们，AI 代理页面以只读方式显示它们：**更改** 会显示每个选项的命令，而不是保存任何内容。

- **你选择的设置会保留。** 有人在其 AI 代理页面上选择过 AI 设置的集群或资源，会一直保留这些设置，直到其代理的配置指定它们。早于此版本的代理或 chart 不报告任何内容，页面会像以前一样设置它们。
- **指定了这些设置的配置优先。** 此时 OneUptime 会拒绝在其他任何地方——AI 代理页面、API、Terraform——进行的更改，直到配置不再指定它们。命令允许列表留在页面上。
- **尚未选择任何内容：使用代理的默认值。** 调查开启，修复在代理具有写入权限时为 **请求批准**，否则为 **关闭**。
- 通过你绑定的 Runner 运行 AI 命令的集群，会在页面上保留其设置。

[AI SRE – 集群访问](/docs/ai/ai-sre#集群访问让-oneuptime-ai-运行-kubectl) 和 [基础设施 AI 代理](/docs/ai/infrastructure-ai-agents#ai-可以做什么由代理设置) 中有这些命令。

### Runbook 凭据已移除

**运行手册 → Runner** 下的 **AI Access** 页面已删除，它保存的 Runbook 凭据也随之删除。OneUptime AI 自己的命令曾通过这些凭据经 SSH 访问服务器，或从集群外的 Runner 访问 Kubernetes 集群。主机和 Kubernetes 集群现在都有自己的 AI 代理，它们用自己的访问权限运行 OneUptime AI 的命令，而 Runbook 步骤使用 [Runbook 变量](/docs/runbooks/variables) 登录。

升级后的变化：

- **凭据会被删除。** 仍引用凭据的 Runbook 步骤会先迁移到机密 Runbook 变量，方式与迁移到变量时迁移其他步骤相同，并照常运行。无法迁移的凭据（例如服务器已无法解密其密钥）会被保留，升级日志会指出是哪一个以及原因。之前迁移的 Kubernetes 步骤不再为较旧的 Runner 保留凭据或操作：每个 kubectl 步骤都需要 14.0.79 或更高版本的 Runner。
- **OneUptime AI 不再运行任何 SSH 命令。** 包含 SSH 命令的计划不再被批准，升级前已排队的命令会失败并说明原因。主机通过其 [AI 代理](/docs/ai/infrastructure-ai-agents) 修复，或通过 SSH 步骤使用变量登录的 Runbook 修复。
- **绑定到集群外 Runner 的集群会被解除绑定。** OneUptime AI 通过该集群的 Kubernetes AI 代理访问它，该代理由 Kubernetes 代理 chart 安装，其 AI 设置与其他任何集群一样遵循该代理的配置。仍绑定到之前集群内 Runner 的集群会保留该绑定，直到升级 chart。
- **四项 Runbook Credential 权限会被移除。** 每个拥有它们的团队、API 密钥和自定义角色都会失去这些权限，它们拥有的其他内容不变。
- **API 和 Terraform。** `RunbookCredential` 和 Terraform 资源 `oneuptime_runbook_credential` 已移除，Kubernetes 集群的 `aiAccessCredentialId`（`ai_access_credential_id`）也已移除。为 Runbook 步骤指定 `credentialId` 的保存会被拒绝：请将该步骤写成使用变量登录的脚本。

**AI Access** 页面的旧地址会打开 **运行手册 → Runner** 。

### 启用 AI 是唯一的 AI 开关

**项目设置 → 人工智能 → AI 功能** 过去有三个开关。**Enable Auto-Remediation** 和 **Enable AI Command Execution (for Runners)** 已经移除：只要 **启用 AI** 处于开启状态，自动补救和 Runner 上的 AI 命令就会运行。关闭 **启用 AI** 会让它们与其他所有 AI 功能一起停止，包括不使用 AI 而启动运行手册的自动补救规则。因此，已经关闭 **启用 AI** 的项目在升级后会停止运行这些规则；要保留它们，请开启 **启用 AI**。

这两个开关过去会拦住一些修复。为了在它们消失后不会有任何东西在没有人参与的情况下开始更改你的系统，服务器升级会把这些修复改为先询问：

- 在曾关闭 **Enable Auto-Remediation** 的项目中，**Full Auto** 规则会变为 **建议**，设置为 **自动** 或 **跳过批准** 的集群和资源会变为 **请求批准**。
- 在从未开启 **Enable AI Command Execution** 的项目中，让 AI 编写命令的 **Full Auto** 规则会变为 **建议**。AI 通过你绑定到它的 Runner（使用 Kubernetes 凭据）访问的 Kubernetes 集群，会从 **自动** 或 **跳过批准** 变为 **请求批准**。通过 Kubernetes AI 代理访问的集群会保留其模式，资源也一样：它们从来不需要那个开关。

不会关闭任何东西。被其中一个开关压住的规则、集群和资源会开始提出修复，每个修复仍然等待人来处理。要让项目不进行自动补救，请关闭 **启用 AI**，或关闭 **自动修复新事件** 和 **自动修复新警报**（事件或警报 → 人工智能 → 设置；请参阅 [修复新事件和警报有自己的开关](#修复新事件和警报有自己的开关)）。设置了 `enableAutoRemediation` 或 `enableAiCommandExecution`（Terraform 中为 `enable_auto_remediation` 或 `enable_ai_command_execution`）的 API 客户端和 Terraform 配置应停止设置它们。

### 新项目开始时所有 AI 功能都已开启

升级后创建的项目开始时所有 AI 功能都已开启，而不仅仅是事件和警报的自动调查：事后分析草稿（事件 → 人工智能 → 设置），以及带有修复拉取请求和预期拒绝异常自动归档的 AI Insights（人工智能 → 洞察 → 设置）。OneUptime AI 为事件和警报打开的拉取请求属于修复的一部分，而修复开始时是关闭的；请参阅 [拉取请求开关已移到自动补救规则中](#拉取请求开关已移到自动补救规则中)。

已存在的项目保留其现有设置；升级不会开启任何东西。开启也不意味着正在运行：每个功能仍然需要 LLM 提供商（在 OneUptime Cloud 上还需要 AI 积分），而打开拉取请求的功能还需要已连接的仓库和具备代码修复能力的 Runner。可以在各自的设置页面上关闭其中任何一个，或用 **启用 AI** 关闭全部。

通过 API 创建并将其中某个字段设为 `false` 的项目，会保持该功能关闭。Terraform 提供程序对这些属性的默认值仍为 `false`，因此用 Terraform 创建的项目开始时这些功能是关闭的，除非其配置将它们设为 `true`。

### AI 默认没有限制

AI 自行完成的工作的每项限制现在都是可选的，没有人设置的限制不会生效。现有项目如果把其中某项设置留空，过去会得到一个默认值，现在则没有限制：

| 设置 | 以前 | 现在 |
| --- | --- | --- |
| **需调查的最低严重程度**（警报） | 项目最高的两个严重程度级别 | 所有严重程度 |
| **重新调查冷却时间（分钟）**（事件和警报） | 30 分钟 | 没有冷却时间：每个事件和警报都会被调查 |
| **同时进行的事件调查上限**、**同时进行的警报调查上限** | 3，你设置的值被限制在 1–25 | 没有限制：每次调查都会立即开始 |
| **事件 AI 修复任务每日上限**、**警报 AI 修复任务每日上限** | 每个 UTC 日 25 个 | 没有限制 |
| 事件和警报之外的 AI 工作：洞察分类，以及针对异常、洞察和性能的修复任务 | 同时 3 次运行，每个 UTC 日 25 个修复任务 | 没有限制 |
| **打开的修复拉取请求上限**（仓库的 **设置** 页面） | 5 | 没有上限 |

项目已经设置的值会原样保留，不会迁移任何内容。它们照常工作，只是并发上限不再被限制在 25：它可以是 1 及以上的任何数字。调查只会在有上限的通道中排队等待空闲位置，排队的调查仍会在 30 分钟后过期。0 仍会在原来暂停的地方暂停：每日修复任务限制为 0 会暂停该通道的修复任务，**打开的修复拉取请求上限** 为 0 会阻止该仓库上的 AI 修复拉取请求。冷却时间仍被限制为最多 1440 分钟（一天）。

要保留旧的限制，请自行设置：在 **事件 → 人工智能 → 设置** 和 **警报 → 人工智能 → 设置** 上设置 **需调查的最低严重程度**、冷却时间、并发上限和每日修复任务限制，并在每个仓库的 **设置** 页面上设置 **打开的修复拉取请求上限**。事件和警报之外的 AI 工作没有对应的设置，因此会在没有这些限制的情况下运行。**事件 AI 令牌每日上限** 和 **警报 AI 令牌每日上限**（0 仍会暂停该通道）以及调查时间限制没有变化：它们默认本来就未设置，也就是没有限制。

事件和警报的侧边菜单中的 AI 页面也有变化。每个菜单的 **人工智能** 部分紧跟在 **片段** 之后，在你打开之前处于折叠状态，其中包含 OneUptime AI 针对该类信号所做的一切：新增的 **洞察** 和 **日志**，然后是 **设置**（原先名为 **调查** 的页面）以及 **自动补救规则**（原先名为 **补救** 的页面）。它们的地址从 `…/settings/ai` 和 `…/settings/auto-remediation-rules` 移到了 `…/ai/settings` 和 `…/ai/auto-remediation-rules`。旧地址会打开新页面，因此书签仍然有效。

### AI 运行现在只受时间上限限制

OneUptime AI 的一次运行过去会在固定次数时停止，例如调查为 100 次模型调用和 300 次工具调用，代码任务为 40 次模型调用和 100,000 个输出 token。这些限制已经取消：一次运行现在按工作需要进行调用，最长 120 分钟。未设置时间限制的调查过去没有任何时间限制，现在也会在 120 分钟时停止。循环检测仍会停止原地打转的调查或回答，您也可以停止任何运行。

对于现有项目，一个难题现在可能比以前需要更多调用，因而消耗更多 token，在 OneUptime Cloud 上还会消耗更多 AI 积分；项目的每日限制仍然限制每天的用量。要让每次运行受到更严格的限制，请在 **项目设置 → 人工智能 → AI 功能** 中的 **更多设置** 下设置 **每次运行的模型调用数**、**每次运行的工具调用数**、**每次运行的 Token 数** 或 **每次运行的时间上限（分钟）**。达到其中之一的运行会用它发现的内容作答，并说明是哪项限制让它停止。没有任何迁移：此前没有项目拥有这些设置。

此版本之前的 Runner 仍会在 40 次模型调用和 100,000 个输出 token 时停止代码任务；升级它即可取消这些限制。

### AI Logs 为每日 AI 限制添加索引

项目的每日 AI 限制（**项目设置 → 人工智能 → AI 功能 → 更多设置**）以及事件和警报的每日令牌限制，会在每次 AI 调用前汇总当天的 AI Logs。到目前为止，这会读取项目曾经写入的每条 AI Log，而自托管安装会保留全部记录。升级会在 AI Logs（`LlmLog`）上按项目和每次调用的时间添加索引，因此每次检查只读取当天的记录。AI Logs 页面也会更快地列出项目的日志。

无需做任何事：索引会在升级期间在线构建（`CREATE INDEX CONCURRENTLY`），构建期间 AI 调用照常工作。对于较大的 AI Logs 表，这需要几分钟。构建最多在单个长时间运行的事务（例如备份）之后等待两分钟，并最多运行十五分钟。如果无法完成，升级仍会完成，限制会在没有索引的情况下继续工作，日志会说明这一点以及如何构建索引。可以随时在 OneUptime 数据库上、在事务之外运行以下命令：

```sql
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_LLM_LOG_PROJECT_CREATED_AT"
  ON "LlmLog" ("projectId", "createdAt");
```

如果日志说留下了未完成的（INVALID）副本，请先使用 `DROP INDEX CONCURRENTLY IF EXISTS "IDX_LLM_LOG_PROJECT_CREATED_AT";` 删除它。当备份在升级期间运行时就会出现这种情况：备份会一直占用该表直到完成。你在升级前以这种方式构建的索引会原样保留。

在使用 `migrate.hook: true` 的 Helm 上，`helm upgrade` 会等待迁移，默认等待 5 分钟。如果你的 AI Logs 表非常大，请使用 `--timeout 20m` 运行此次升级。

### 修复新事件和警报有自己的开关

**事件 → 人工智能 → 设置** 和 **警报 → 人工智能 → 设置** 各有一个新开关：**自动修复新事件** 和 **自动修复新警报**。开关关闭时，不会修复该类的任何新内容：不会修复 Kubernetes 集群或主机，也不会运行自动补救规则。它开始时处于关闭状态，新项目也是如此，因为它会让 OneUptime AI 更改你的基础设施。**启用 AI** 仍会一次关闭所有 AI。

升级会让每个项目继续修复它以前修复的内容：

- 在曾为事件（或警报）启用自动补救规则，或为其任何 Kubernetes 集群或主机开启了修复的项目中，该开关为开启状态。在其他所有地方，它为关闭状态。
- 在设置了规则的情况下，现在只有与其中某条规则匹配的事件才会被修复。到目前为止，无论规则怎么说，OneUptime AI 都会修复它所关联的集群和主机上的每个事件，因此启用了规则且为某个集群或主机开启了修复的项目会多出一条规则：**Fix every incident with OneUptime AI**（或 **Fix every alert with OneUptime AI**），它匹配每一个事件并让 OneUptime AI 修复。删除它即可只修复你的其他规则匹配的内容。
- 自动补救规则现在会问三个问题：哪些事件（其条件）、**修复方式**（**OneUptime AI** 或 **运行手册**）以及 **审批**（**修复前先询问** 或 **无需询问直接修复**）。没有 AI 设置的现有规则是 **运行手册** 规则，会像以前一样运行其运行手册；让 AI 编写命令或选择运行手册的规则会继续这样做。它们的其他设置（命令允许列表、命令 Runner、验证窗口和自动解决）会保留，并通过 API 或 Terraform 设置：仪表板不再显示它们。
- 这些规则从单独的页面移到了 AI 设置页面上的 **更多设置** 中，旁边是新的 **调查规则**，它会收窄哪些事件（或警报）被调查；没有调查规则时，全部都会被调查。`…/ai/auto-remediation-rules` 和 `…/settings/auto-remediation-rules` 会打开 AI 设置页面。

API 客户端和 Terraform 配置可以用项目的 `enableAutomaticIncidentRemediation` 和 `enableAutomaticAlertRemediation`（Terraform 中为 `enable_automatic_incident_remediation` 和 `enable_automatic_alert_remediation`）开启修复，并在规则的 `remediationAction` 中说明它用什么修复（`OneUptimeAI` 或 `Runbooks`）。在不指定它的情况下创建、带有运行手册且没有 AI 设置的规则，是 **运行手册** 规则，与以前的运行方式相同。

### 拉取请求开关已移到自动补救规则中

**Open a fix pull request when an investigation finds a code change** 和 **Open a pull request that adds missing telemetry** 不再是 **事件 → 人工智能 → 设置** 和 **警报 → 人工智能 → 设置** 上的开关。现在由每条自动补救规则拥有它们，即 **更多字段** 中的 **修复拉取请求** 和 **遥测拉取请求**，新规则中两者都默认开启。拉取请求仍然只在 **自动修复新事件** （或 **自动修复新警报**）开启期间才会自动打开：

- 没有规则时，两种拉取请求都会打开，在任意已连接的存储库中。
- 有规则时，拉取请求只会为规则匹配的事件（或警报）打开，前提是匹配的规则开启了它，并且只在匹配的规则于 **代码存储库** 中指定的存储库中打开。未指定任何存储库的规则允许所有已连接的存储库；调查规则以同样的方式指定 OneUptime AI 可以读取的存储库。

每个项目都保留自己的选择：

- 修复关闭、或两个开关都开启的项目，规则保持原样，规则中的开关以开启状态开始。
- 修复开启且某个开关关闭的项目，该类型的每条规则中的这个开关都会关闭。如果没有该类型的已启用规则，项目会得到一条规则 **All incidents** （或 **All alerts**）：它匹配所有对象，像没有规则时的 OneUptime AI 一样无需询问直接修复，并按项目原来的设置保持两个开关。要打开这些拉取请求，请在其中开启开关，或删除这条规则。
- 调查上的 **Open Fix PR from this analysis** 保持不变。

规则的 **Runner** 列出你自己的 Runner 和 **全局 Runner**。**AI agent on the cluster or host** 已被移除：受影响的集群或主机上的命令无论规则选择什么，始终通过其 AI 代理运行。之前没有选择任何 Runner 的规则显示为 **全局 Runner**，并像以前一样修复：OneUptime AI 不会在全局 Runner 上运行 Bash 命令。

API 客户端和 Terraform 配置不再有项目字段 `enableAutomaticIncidentCodeFixes`、`enableIncidentInstrumentationFixTasks`、`enableAutomaticAlertCodeFixes` 和 `enableAlertInstrumentationFixTasks`（Terraform 中的 `enable_automatic_incident_code_fixes` 等）：请从配置中删除它们。自动补救规则的 `openCodeFixPullRequests` 和 `openTelemetryPullRequests`（`open_code_fix_pull_requests` 和 `open_telemetry_pull_requests`）除非你设置，否则都为 `true`，两种规则都在 `codeRepositories`（`code_repositories`）中指定存储库，为空表示所有已连接的存储库。

### 调查规则和自动补救规则现在是 AI 规则

**事件 → 人工智能 → 设置** 和 **警报 → 人工智能 → 设置** 的 **更多设置** 下原有两个规则表：调查规则，用于缩小 OneUptime AI 调查哪些事件（或警报）；自动补救规则，用于缩小它修复哪些以及如何修复。没有调查就没有修复，所以它们现在是一个表 **AI 规则**：规则的条件只写一次，规则决定 OneUptime AI 何时调查它匹配的对象，以及是否修复、如何修复。参见 [哪些事件会被调查和修复](/docs/ai/ai-sre#哪些事件会被调查和修复)。

升级后，每个项目的 AI 对事件和警报都照旧行事：

- 匹配相同事件（相同条件，同时启用或同时停用）、并允许相同 MCP 服务器、代码存储库和 LLM 提供商的调查规则和自动补救规则会合并为一条规则：即该自动补救规则，它现在也会在调查规则的等待之后进行调查。它保留自己的名称、修复、运行手册、Runner 和拉取请求开关。
- 其他每条调查规则都会成为一条调查但不修复的 AI 规则，保留其名称、条件、等待、MCP 服务器、代码存储库和 LLM 提供商。
- 其他每条自动补救规则照旧修复。在已启用的调查规则决定调查范围的地方，它不调查（其 **调查与修复** 列显示 **不调查**），因此调查范围不变。在没有这种规则的地方，它也会调查，除非它选择了 LLM 提供商；并且如果某条已启用的规则现在会调查，项目还会得到 **Investigate every incident**（或 **Investigate every alert**），它调查每一个且不修复任何内容，使每个事件仍会被调查——除非某条会调查的规则已经匹配所有对象。
- 在已启用的调查规则决定调查范围、而没有已启用的自动补救规则决定修复范围的地方，修复开启时每个事件都会被修复。修复开启的项目会得到 **Fix every incident**（或 **Fix every alert**），它像没有规则时的 OneUptime AI 一样修复每一个，且不调查；修复关闭的项目不会得到任何修复的规则。如果之后在该项目中开启修复，请先添加一条会修复的规则：有规则时，OneUptime AI 只修复与会修复的规则匹配的内容。

API 客户端和 Terraform 配置：AI 规则是位于 `/api/auto-remediation-rule` 的 `AutoRemediationRule`，沿用自动补救规则原有的路由、权限和 ID。`investigates` 和 `fixes` 表示它做什么（不设置时为 `false` 和 `true`，因此以前编写的客户端仍会创建只修复的规则），`onlyIfOpenAfterMinutes` 是它的等待时间。在 Terraform 中它是 `oneuptime_ai_rule`；`oneuptime_auto_remediation_rule` 仍然可用，但已弃用，`moved` 块可以在不替换规则的情况下完成切换。调查规则的路由 `/api/ai-investigation-rule` 会返回 `410 Gone` 并说明应改用什么，`oneuptime_investigation_rule` 已不复存在：请将此类规则写成 `investigates` 为 `true`、`fixes` 为 `false` 的 `oneuptime_ai_rule`。

规则的权限沿用自动补救规则的权限，并更名为 **Create AI Rule**、**Edit AI Rule**、**Delete AI Rule** 和 **Read AI Rule**。拥有这些权限的自定义角色现在也可以管理只调查的规则，而以前这需要项目所有者或项目管理员。

### 验证版本和许可证

- **管理员仪表板页眉中的版本标签** 会显示正在运行的版本，在 Enterprise Edition 上还会同时显示许可证状态。
- **Compose:** `docker compose images` 会列出你正在运行的标签——在 Enterprise Edition 上，每个 OneUptime 镜像都带有 `enterprise-` 前缀。
- **Helm:** `kubectl get pods -n <namespace> -o jsonpath='{..image}'` 会打印 Pod 运行的镜像；同样的前缀规则适用。
- SCIM 端点可以区分这两种情况：`404` 表示该镜像中没有 `ee/`（Community Edition），而 `402` 或 `403` 表示 Enterprise Edition 正在使用需要处理的许可证运行。

### 回滚到 13

- 两个版本和两个发行版读取相同的数据，唯一的 schema 更改是 13 会忽略的一个可为空的列，因此回滚镜像不需要任何数据库操作。
- **Docker Compose:** 检出你运行过的 13 版本（`git checkout 13.0.8`），把 `APP_TAG` 设为该版本（`13.0.8` 或 `enterprise-13.0.8`），然后运行 `npm run pull` 和 `npm start`：`npm run rollback` 最多只能回退到 14.0.94。在 13 上，开启企业功能的是 `IS_ENTERPRISE_EDITION=true`，因此如果你曾设置过它，请把它加回去。
- **Helm:** `helm rollback my-oneuptime`，或把 `image.tag` 固定为 `13.0.8`。
- 运行 14 不会改动你的企业配置，因此回滚后会看到它原来的样子。

> [!TIP]
> 在 Enterprise Edition 上，请在升级当天激活许可证，而不是等到试用期结束。正是激活让 SCIM 预配和审计日志记录保持运行，而试用期从这次升级开始计算，而不是从你最初的安装日期开始。

## 从 OneUptime 12 → 13 升级

OneUptime 13 用 [Valkey](https://valkey.io) 取代 Redis，作为内置的缓存和队列引擎。Redis 7.4 放弃了 BSD 许可证，而 Redis 的大多数原始贡献者转向了 Valkey；Valkey 是 Redis 7.2 的分支，使用相同的协议。套接字之上的一切都没有变化——如果你愿意，仍然可以让 OneUptime 使用真正的 Redis，或使用托管的 Redis 兼容服务。

你所配置的一切现在都以它命名：设置是 `VALKEY_*`，Helm 值是 `valkey:` / `externalValkey:`，Kubernetes 对象是 `<release>-valkey*`。**所有旧名称仍然有效**，因此未改动的 `config.env` 或 `values.yaml` 会照常升级并继续运行。没有必须编辑的配置，也没有需要迁移的数据——缓存不是事实来源，Postgres 和 ClickHouse 不受影响。

你需要做什么取决于你的部署方式：

- **Docker Compose:** 照常升级，但有一个重要的标志——请参阅 [Docker Compose 升级](#docker-compose-升级)。
- **Helm:** 无需更改值，但缓存 Pod 会被重新创建，并以空的状态回来——请参阅 [Helm 升级](#helm-升级)。
- **你让 OneUptime 使用你自己运行的缓存**（托管 Redis、ElastiCache、Memorystore、你自己的 Valkey）：请阅读 [如果你运行自己的缓存](#如果你运行自己的缓存)。这是唯一一种可能悄悄无法连接到你的服务器的配置。
- **你有基于 Kubernetes 对象名称的仪表板、警报、网络策略或脚本:** 这些名称会改变——请参阅 [Helm 升级](#helm-升级)。

### 哪些变了，哪些没变

| | 直到 12 | 从 13 起 |
| --- | --- | --- |
| 引擎 | `redis:7.0.12` | `valkey/valkey:9.1-alpine` |
| 设置 | `REDIS_*` | `VALKEY_*`——仍会读取 `REDIS_*` |
| Compose 服务 | `redis` | `valkey`——仍响应主机名 `redis` |
| Helm 值 | `redis:`、`externalRedis:` | `valkey:`、`externalValkey:`——旧键仍然生效 |
| Kubernetes 对象 | `<release>-redis`、`<release>-redis-master` | `<release>-valkey`、`<release>-valkey-master` |
| 生成的 Secret | `<release>-redis` 中的 `redis-password` | `<release>-valkey` 中的 `valkey-password` |
| 外部缓存 Secret | `<release>-external-redis` | `<release>-external-valkey` |

重命名的十个设置是 `VALKEY_HOST`、`VALKEY_PORT`、`VALKEY_DB`、`VALKEY_USERNAME`、`VALKEY_PASSWORD`、`VALKEY_IP_FAMILY`、`VALKEY_TLS_CA`、`VALKEY_TLS_CERT`、`VALKEY_TLS_KEY` 和 `VALKEY_TLS_SENTINEL_MODE`。当某个设置以两种写法同时存在时，应用优先使用 `VALKEY_*` 的写法。Helm chart 则反过来解决冲突：旧的 `redis:` 键优先于新的默认值，因此你从未改动过的 values 文件会与以前完全一样地工作。

**缓存会重启一次**，两种部署方式都是如此，因为容器会被替换，而且它回来时是空的：旧缓存中的任何内容都不会被带过来。缓存的值会消失，正在等待、被延迟或处于退避中的 BullMQ 作业会丢失。可重复作业和 cron 作业会在重新连接时自行重新注册。如果传输中的遥测数据或工作流重试对你很重要，请在空闲时段升级。

### Docker Compose 升级

只需进行标准更新：

```bash
git checkout release # Please make sure you're on release branch.
git pull
npm run update
```

- **如果你手动运行 compose，请使用 `--remove-orphans`。** `npm run update` 和 `npm run start` 已经会传入它，移除旧 `redis` 容器的正是它。如果让那个容器继续运行，就会有两个容器响应主机名 `redis`——连接会随机落到过时的那个上。
- **你的 `config.env` 不会被重写。** `npm run update` 通常会追加它在 `config.example.env` 中找到而你的文件中缺少的每个设置，但它会把这十个设置识别为重命名，并把你的值——包括你的 `REDIS_PASSWORD`——原样保留在原处。它会输出它保留了哪些设置。
- 把你自己的键重命名为 `VALKEY_*` 是可选的，以后再做也是安全的。每个设置只设置一种写法。
- **如果你在 `docker-compose.override.yml` 中设置了缓存变量，请将它们重命名为 `VALKEY_*`。** 基础文件现在会根据你的 `REDIS_HOST` 设置 `VALKEY_HOST`，而应用会先读取 `VALKEY_HOST`，因此只设置 `REDIS_HOST` 的覆盖不再优先。

### Helm 升级

```bash
helm repo update
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

- **无需更改任何值。** `redis:` 和 `externalRedis:` 仍然有效——你在其中设置的内容会叠加在新的 `valkey:` / `externalValkey:` 默认值之上——并且 `helm upgrade` 会输出一条 `DEPRECATED VALUES` 通知，列出它找到的旧键。方便时再重命名它们。
- **不会轮换任何内容。** chart 会从你现有的 Secret `<release>-redis` 中读取密码，并将其带入 `<release>-valkey`，而不是生成新密码。
- **两个旧 Secret 都会保留。** `<release>-redis` 以及（如果你使用自己的缓存）`<release>-external-redis` 带有注解 `helm.sh/resource-policy: keep`，因此它们会留下来，保存着现在已不再使用的副本。在升级稳定后再删除它们——但请先阅读 [回滚](#回滚到-12)。
- **对象名称会改变。** 请更新所有基于 `<release>-redis` 或 `<release>-redis-master` 的内容：Grafana 仪表板、警报规则、NetworkPolicy、ServiceMonitor、备份作业。
- Service 也会以其旧名称 `<release>-redis-master` 发布，这样尚未滚动更新的 Pod 会自行重新连接，而不会在整个发布过程中都无法解析。所有工作负载都滚动更新后，设置 `valkey.legacyServiceAlias: false` 即可去掉它。
- **如果你曾设置 `persistence.enabled: true`**，新的 StatefulSet 会申请一个新的卷 `data-<release>-valkey-0`。旧的 `data-<release>-redis-0` 从未保存过任何内容，因此请删除它，以免继续为它付费。

### 如果你运行自己的缓存

让 OneUptime 使用并非由它运行的缓存仍然完全受支持，另一端的服务器可以是 Valkey、Redis 或托管的 Redis 兼容服务。改变的是配置它的块的名称。

- 在你的 values 文件中把 `externalRedis:` 重命名为 `externalValkey:`。这是可选的——旧键仍然生效——但这是 chart 现在所记载的方式。
- chart 会以新名称 `<release>-external-valkey` 重新生成 Secret。旧的 `<release>-external-redis` 会保留，但不再更新，因此如果你自己的任何清单按名称引用它，请将其指向新名称。
- **`extraEnv` 覆盖不再能到达缓存——而且这种失败是悄无声息的。** 如果你用 `extraEnv: [{name: REDIS_HOST, ...}]` 而不是 `externalValkey:` 块来指向托管缓存，你的条目仍会占据 `REDIS_HOST` 的位置，但应用现在会先读取 `VALKEY_HOST`——而 chart 会把它设置为自己的集群内缓存。你的覆盖存在于 Pod 规范中，却被忽略了。请把这些条目重命名为 `VALKEY_*`，或者把设置移到受支持的方式 `externalValkey:` 中。`helm upgrade` 会对整个 chart 范围的 `extraEnv` 条目发出警告；它看不到按服务设置的 `<service>.extraEnv` 列表，因此请自行检查这些列表。Compose 中的对应情况是只设置 `REDIS_HOST` 的覆盖文件。

### 验证升级

- **管理员仪表板 → OneUptime 健康状况 → Valkey** 应显示“Connected”，并附带内存数值。这与健康警告电子邮件所使用的可达性检查相同。
- **Compose:** `docker compose ps` 会列出 `valkey` 服务，并且没有 `redis` 容器。
- **Helm:** `kubectl get pods,svc -n <namespace>` 会显示处于 Running 状态的 `<release>-valkey-0` 和 Service `<release>-valkey-master`。运行 `helm get notes my-oneuptime` 可以重新查看升级输出的弃用通知。
- 如需更深入地检查，`HelmChart/Public/diagnose.sh` 会报告缓存内存、驱逐和连接情况，并且能识别旧的和新的对象名称。

### 回滚到 12

- **Helm:** `helm rollback` 可以正常工作，因为 12 的 chart 会发现它创建的 Secret `<release>-redis` 仍在原处，并重用其密码。这就是保留旧 Secret 的原因——在确定会留在 13 之前，不要删除它们。
- **Docker Compose:** 在确定之前，请在 `config.env` 中保留 `REDIS_*` 写法。OneUptime 12 只读取 `REDIS_*`，因此用已重命名键的 `config.env` 回滚，会让缓存没有配置任何密码，它会在 compose 网络上完全开放地启动，而应用无法通过身份验证。同时保留两种写法并使用相同的值也可以。
- 回滚会再次重启缓存，带来同样的冷启动开销。

### 有意保留为 Redis 的名称

这些不是疏忽，也都不需要采取行动：

- **API 保持其形态。** 实例健康数据中的 `components.redis` 和 `summary.redis`、路由 `/api/admin/health/redis`，以及管理员 Query Console 中的引擎值 `redis` 都是协议键，而不是显示文本。你针对它们编写的任何脚本都会继续工作。
- **Redis 协议词汇:** `redis-cli`、`INFO` 中的 `redis_version` 字段，以及健康通知用于比较的已存储内存基线键。重命名该键会丢弃每个实例的历史记录。
- **在 18.7 及之前，默认主机名一直是 `redis`**，供既未设置 `VALKEY_HOST` 也未设置 `REDIS_HOST` 的手写清单和简单的 `docker run` 配置使用。从 19.0.0 起没有默认值：请参见 [你需要为 19 做什么](#你需要为-19-做什么)。
- 内部类名和 Postgres 列名，读者看不到它们，重命名它们需要一次迁移。

## 从 OneUptime 11 → 12 升级

OneUptime 12 把两个组件合并为一个。**Runbook Agent**（你安装在自己的主机上、用于执行运行手册步骤的容器）和 **AI Agent**（负责 AI 代码修复的服务）现在是同一个组件：**OneUptime Runner**，以 Docker 镜像 `oneuptime/runner` 交付。旧镜像 `oneuptime/runbook-agent` 和 `oneuptime/ai-agent` 不再构建或发布——现有标签仍可拉取，但永远不会再收到更新。

Runner 是一个已安装的容器，可以拥有多项 **能力**，在仪表板中按 Runner 开关：**执行运行手册**（默认开启）、**Runs AI Code Fixes**（默认关闭）和 **执行 AI 补救命令**（默认关闭）。能力的更改会在 Runner 的下一次心跳时生效——无需重启。该组件的日常工作方式请参阅 [Runner](/docs/runbooks/agents)。

你需要做什么取决于你的部署方式：

- **所有人:** 阅读 [自动发生的事情](#自动发生的事情) 和 [已移动的仪表板页面](#已移动的仪表板页面)。
- **你在主机上安装了 Runbook Agent:** 将它们重新部署到新镜像上——请参阅 [重新部署你的 Runbook Agent](#重新部署你的-runbook-agent)。
- **Docker Compose:** 环境变量重命名，外加 **一个与安全相关的步骤**——请参阅 [Docker Compose 部署](#docker-compose-部署)。
- **Helm:** values 文件中的一处重命名，跳过会导致验证失败——请参阅 [Helm 部署](#helm-部署)。
- **被直接授予代理权限的 API 密钥:** 重新授予它们——请参阅 [权限：团队会迁移，API 密钥不会](#权限团队会迁移api-密钥不会)。

### 自动发生的事情

无需手动操作数据库。首次启动时，v12 会运行一个迁移，它会：

- 重命名 Postgres 表和列（`RunbookAgent` → `Runner`、`RunbookAgentJob` → `RunnerJob`，以及相应的所有者、标签和关联表）。Runner 的 ID、密钥和作业历史不受影响——这是重命名，而不是重新注册。
- 把每项授予 **团队** 的权限从旧权限名称 `…RunbookAgent…` 迁移到新名称 `…Runner…`，因此团队角色无需重新分配就能继续工作。（直接授予 API 密钥的权限是例外——见下文。）

API 也保持兼容：

- 对 `/api/runbook-agent`、`/api/runbook-agent-job`、`/api/runbook-agent-owner-team` 和 `/api/runbook-agent-owner-user` 的请求会在服务器端改写为对应的 `/runner…`，因此现有脚本会继续工作。
- 面向代理的接收路径 `/runbook-agent-ingest` 仍与新的 `/runner-ingest` 一起提供，因此 **你尚未重新部署的 Runbook Agent 容器会继续向 v12 服务器发送心跳并执行 Bash 和 JavaScript 步骤**。每个容器都会在服务器上记录一条弃用警告，指明应重新部署的代理。

### 重新部署你的 Runbook Agent

你现有的代理会继续原样运行 Bash 和 JavaScript 步骤，因此这不会阻碍升级——但请尽快完成：

- **SSH 和 Kubernetes 步骤（v12 新增）在旧代理上会失败。** 服务器不会阻止旧代理认领它们：仍在 `runbook-agent` 镜像上的代理会认领 SSH 或 Kubernetes 作业，并以 `Unsupported step type` 使其失败——通常是在事件进行中、运行手册运行时。请在编写针对该代理的 SSH 或 Kubernetes 步骤 **之前** 重新部署它。
- 旧镜像不会再收到任何形式的更新。

重新部署意味着使用新镜像和新变量名重新运行安装命令。代理的 ID 和密钥 **保持不变**（同一数据库行）——更换名称，保留值：

```bash
docker rm -f oneuptime-runbook-agent

docker run --name oneuptime-runner --restart unless-stopped \
  -e ONEUPTIME_RUNNER_ID=<agent-id> \
  -e ONEUPTIME_RUNNER_KEY=<agent-key> \
  -e ONEUPTIME_URL=https://oneuptime.yourdomain.com \
  -d oneuptime/runner:{{RUNNER_IMAGE_TAG}}
```

（或者在 **运行手册 → Runner** 中打开该 Runner，使用 **显示设置说明** 获取预先填好的命令。）

如果你用环境变量调整过代理，请重命名它们——新镜像会 **悄悄忽略** 旧名称：

| 旧（Runbook Agent） | 新（Runner） |
| --- | --- |
| `RUNBOOK_AGENT_ID` | `ONEUPTIME_RUNNER_ID` |
| `RUNBOOK_AGENT_KEY` | `ONEUPTIME_RUNNER_KEY` |
| `RUNBOOK_AGENT_POLL_INTERVAL_MS` | `ONEUPTIME_RUNNER_POLL_INTERVAL_MS` |
| `RUNBOOK_AGENT_HEARTBEAT_INTERVAL_MS` | `ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS` |
| `RUNBOOK_AGENT_JOB_HEARTBEAT_INTERVAL_MS` | `ONEUPTIME_RUNNER_JOB_HEARTBEAT_INTERVAL_MS` |
| `RUNBOOK_AGENT_CONCURRENCY` | `ONEUPTIME_RUNNER_CONCURRENCY` |

### 如果你运行过独立的 AI Agent

**设置 → 人工智能 → AI 代理** 页面已经移除，`oneuptime/ai-agent` 镜像也不再构建。如果你自己安装过 AI Agent 容器，请用 Runner 替换它：

:::steps
1. 在 **运行手册 → Runner** 下创建一个 Runner，并使用 **显示设置说明** 提供的命令安装它。
2. 在该 Runner 上开启 **Runs AI Code Fixes**。更改会在下一次心跳时生效。
:::

旧的 AI Agent 凭据仍然可以通过旧版回退机制启动新的 `oneuptime/runner` 镜像（仅限代码修复，并会记录一条提示你创建真正 Runner 的警告）——请把它当作迁移期间的过渡，而不是最终形态。

### Docker Compose 部署

compose 服务 `ai-agent` 现在是 `runner`。如果你使用标准的 `npm run update` 流程升级，新变量会自动追加到你的 `config.env` 中，堆栈也会启动——但请阅读下面关于密钥的警告。如果你手动管理 `config.env` 或覆盖文件，重命名如下：

| 旧 | 新 |
| --- | --- |
| `AI_AGENT_KEY` | `ONEUPTIME_RUNNER_KEY` |
| `AI_AGENT_ONEUPTIME_URL` | `ONEUPTIME_RUNNER_ONEUPTIME_URL` |
| `AI_AGENT_PORT` | `ONEUPTIME_RUNNER_PORT` |
| `DISABLE_TELEMETRY_FOR_AI_AGENT` | `DISABLE_TELEMETRY_FOR_RUNNER` |

旧的 `AI_AGENT_*` 行可以留在 `config.env` 中；已经没有任何东西读取它们。

**重要——请把 `ONEUPTIME_RUNNER_KEY` 设置为随机值。** 模板合并会用字面占位符 `please-change-this-to-random-value` 追加它；你旧的 `AI_AGENT_KEY` 值 **不会** 被带过来。该密钥会注册整个实例的 Runner，并对 AI 代码修复协议进行身份验证——包括签发仓库访问令牌——因此保留这个众所周知的占位符就是一个安全漏洞。在启动 v12 之前，请把它设置为一个较长的随机值（重用你旧的 `AI_AGENT_KEY` 值也可以）。

**移除孤立的 `ai-agent` 容器。** `npm start` 会以 `--remove-orphans` 运行 compose 并清理它。如果你手动运行 `docker compose up -d`，请加上 `--remove-orphans`（或用 `docker rm -f` 删除旧容器）——否则旧的 AI Agent 会继续运行，并与新的 Runner 一起继续认领代码修复工作。

### Helm 部署

- 把 values 覆盖中的 `aiAgent:` 块重命名为 `runner:`。所有子键（`enabled`、`replicaCount`、`resources`、`keda` 等）都保持不变。这是一个硬性中断：chart 的 schema 会拒绝未知键，因此只要还留有 `aiAgent:` 块，`helm upgrade` 就会 **验证失败**。
- 工作负载名称从 `<release>-ai-agent` 变为 `<release>-runner`——请更新所有基于旧名称的内容（仪表板、警报、网络策略）。
- 发布 Secret 的键从 `ai-agent-key` 变为 `runner-key`。升级时会生成新密钥，集群内 Runner 会自动重新注册，因此除非有外部内容引用了旧的 Secret 值，否则无需做任何事。
- 有意保持不变的是：KEDA 扩缩指标仍名为 `oneuptime_ai_agent_queue_size`——不要在自定义扩缩器中重命名它。

### 权限：团队会迁移，API 密钥不会

有十二项权限被重命名（`CreateRunbookAgent` → `CreateRunner`、`EditRunbookAgent` → `EditRunner`、`DeleteRunbookAgent` → `DeleteRunner`、`ReadRunbookAgent` → `ReadRunner`，以及 `…RunbookAgentOwnerTeam` → `…RunnerOwnerTeam` 和 `…RunbookAgentOwnerUser` → `…RunnerOwnerUser` 的同样四个动词）。通过 **团队** 持有的授权会自动迁移。**直接附加在 API 密钥上** 的授权不会——持有这十二项权限之一的密钥在升级后会失去该访问权限。请在仪表板中为这些密钥重新授予新的 `…Runner…` 权限。权限系列 `RunbookSecret`、`RunbookCredential` 和 `RunbookExecution` 保留了原名。

此外，v12 修补了一个漏洞：启动运行手册执行现在需要一个持有 `ProjectOwner`、`ProjectAdmin`、`ProjectMember`、`CreateRunbookExecution`、`RunbookAdmin` 或 `RunbookMember` 的已认证调用方——推进或取消执行还接受 `EditRunbookExecution`。未经身份验证的触发不再有效，只读角色（例如 `RunbookViewer`）也不再能启动运行——触发运行手册的 API 自动化需要 `CreateRunbookExecution`。

### 已移动的仪表板页面

旧 URL 没有重定向——请更新书签和内部 wiki 链接：

| 页面 | 旧位置 | 新位置 |
| --- | --- | --- |
| Runner（原“Agents”） | 运行手册 → 设置 → Agents（`…/runbooks/settings/agents`） | 设置 → Runner（`…/settings/runners`） |
| Runner 凭据 | 运行手册 → 设置 → 凭据（`…/runbooks/settings/credentials`） | 设置 → Runner 凭据（`…/settings/runner-credentials`） |
| AI 代理 | 设置 → 人工智能 → AI 代理（`…/settings/ai-agents`） | 已移除——由具备 **Runs AI Code Fixes** 能力的 Runner 取代 |

运行手册机密仍在原处，位于运行手册 → 设置 → 机密下。

这些就是 12 和 13 中页面所在的位置。在 14 中，两个 Runner 页面再次移动，移到了 **运行手册 → Runner**（`…/runbooks/runners`）和 **运行手册 → Runner → 凭据**（`…/runbooks/runner-credentials`）；表中 12 和 13 的 URL 会重定向到那里。请参阅 [14 中的其他变更](#14-中的其他变更)。

### 12 中的新功能，不会意外开启

v12 增加了由 AI 编写的补救命令：AI 可以提出命令计划，并将其交给 Runner 执行。与之相关的一切默认都是关闭的，并会保持关闭，直到你两次选择加入——项目级的 **AI command execution** 设置和每个 Runner 的 **执行 AI 补救命令** 能力必须都已开启，并且只有你为此配置的运行手册和规则才会参与。升级不会改变这里的任何内容。

> [!TIP]
> 与每次主要版本升级一样，升级前请备份 Postgres（回滚到 v11 意味着恢复该备份），先在预发布环境中测试，并逐步升级——11 → 12，不要从更早的主要版本跳过来。

## 从 OneUptime 10 → 11 升级

OneUptime 11 有两项变更需要你在升级前注意：

1. **SCIM 预配和团队合规设置已移至 Enterprise Edition**——如果你在自托管的 Community 版本上使用它们，请先阅读这部分。
2. **ClickHouse 遥测存储已重建**——如果你想把历史遥测数据带到新版本，这与你有关。

本页对这两项都作了说明——变化了什么、谁需要采取行动，以及（对于遥测重建）迁移历史数据所需的每一条查询。

### SCIM 和团队合规设置现在需要 Enterprise Edition

在 v11 中，以下访问管理功能移到了 **OneUptime Enterprise Edition**，不再属于免费的开源（Community）版本：

- **SCIM 用户预配**——项目和状态页
- **团队合规设置**

SAML SSO、OpenID Connect（OIDC）和全局（整个实例范围的）SSO，无论用于项目登录还是状态页登录，都属于 Community Edition——请参阅 [Community Edition 与 Enterprise Edition 镜像](#community-edition-与-enterprise-edition-镜像)。

**升级后你会看到什么:** 如果你在 Community Edition 版本上配置了 SCIM 或团队合规设置，设置页面会显示升级提示，而不是配置表单，并且配置不能再更改。你现有的配置 **保留在数据库中**——不会删除任何内容——一旦实例运行 Enterprise Edition，它就会重新生效。

**可用性:**

- **自托管:** 需要 **Enterprise Edition** 版本。
- **OneUptime Cloud:** 需要 **Scale** 套餐（或更高）。

**如果你依赖 SCIM 并且自托管**，请发送电子邮件至 [support@oneuptime.com](mailto:support@oneuptime.com) 获取 Enterprise Edition 许可证，并说明你从 v10 升级到了 v11，我们会帮助你恢复使用。如果你的团队正在升级途中，而这阻碍了预配，请在升级生产环境之前联系我们，以便我们与你一起规划。

### v11 中的变化（遥测存储）

遥测数据（日志、追踪、指标、异常、性能剖析、监视器日志、审计日志）移到新的 ClickHouse 表中，这些表采用基于时间的分区、按列的压缩编解码器以及新的实体模型列：

| 旧表 | 新表 |
| --- | --- |
| `LogItemV2` | `LogItemV3` |
| `MetricItemV2` | `MetricItemV3` |
| `SpanItemV2` | `SpanItemV3` |
| `ExceptionItemV2` | `ExceptionItemV3` |
| `ProfileItemV2` | `ProfileItemV3` |
| `ProfileSampleItemV2` | `ProfileSampleItemV3` |
| `MonitorLogV2` | `MonitorLogV3` |
| `AuditLogV1` | `AuditLogV2` |

每个遥测表上都有两列被重命名：`serviceId` → `primaryEntityId` 和 `serviceType` → `primaryEntityType`。这是硬性重命名—— **如果你直接使用 `serviceId`/`serviceType` 过滤器查询 OneUptime 分析 API，请将它们更新为新名称。** OneUptime 内部的仪表板、监视器和警报会自动迁移。

这次切换 **只向前进行**：新表开始时为空，升级后接收的所有遥测数据会立即进入新表，历史数据会随着时间推移自然填满。旧表会在升级期间 **自动删除** 以回收磁盘空间——如果你想保留把历史数据带过来的选项，请在升级 **之前** 重命名它们（[升级前，重命名旧表](#升级前重命名旧表)）。

> [!IMPORTANT]
> **已经在使用 11.0.0 或 11.0.1？** 这些版本保留了旧表（它们通过 TTL 逐渐清空，复制可以“在升级后的任何时间”运行）。之后的任何更新都会 **在启动时删除它们**。如果你仍然想复制历史数据而还没有做，请在应用更新之前重命名旧表（[升级前，重命名旧表](#升级前重命名旧表)）。

### 谁需要采取行动

- **全新安装:** 无需任何操作。
- **不需要在 UI 中看到升级前遥测数据的升级:** 无需任何操作。遥测页面只会显示从升级时刻起的数据；旧表会在升级期间被删除。
- **希望看到升级前遥测数据的升级:** 在升级 **之前** 重命名旧表（[升级前，重命名旧表](#升级前重命名旧表)），然后在升级后的任何时间运行手动复制。

一如既往：逐步升级主要版本（10 → 11，不要跳过），并在升级前备份 Postgres 和 ClickHouse。

### 可选：把遥测历史带过来

第一步在 **升级之前** 运行；之后的每一步都在 **升级完全启动之后** 运行（新表及其物化视图必须已经存在）。请直接在 ClickHouse 主机上连接——原生协议没有 HTTP 超时，因此运行数小时的语句也没有问题：

```bash
clickhouse-client --database oneuptime
```

开始之前需要了解：

- 复制可以在 OneUptime 运行时安全地进行。新的遥测数据独立写入新表；复制的历史数据在其后补齐。
- 在大规模（数百 GB）下，预计需要数小时。
- 下面的每条语句都带有 `insert_deduplication_token`，并且新表带有去重窗口——因此 **重新运行中途失败的语句是安全的** （已插入的块会被跳过，包括指标汇总中的块），前提是你较快地重新运行。在繁重的实时接收下，窗口（每个表最近 10,000 个插入块）最终会逐出旧令牌。
- 复制指标还会自动重建预聚合的仪表板汇总（每个复制的行都会重新送入汇总物化视图）——这使得指标复制比其他复制更慢；请最后运行它。

:::details 逐步完成复制
:::steps
#### 升级前，重命名旧表

升级会在启动时删除旧表，因此请先把你要从中复制的表移出它的范围。停止 OneUptime（将部署缩容），使任何东西都无法写入或重新创建它们，然后重命名——`RENAME TABLE` 是即时的元数据操作，而 `IF EXISTS` 让这批语句跳过你的安装从未有过的表（早于 10.0.x 中期的部署可能完全没有 `AuditLogV1` 或某些 `…V2` 表——那就没有该类型的历史数据可复制）：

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

然后升级，并等 OneUptime 完全启动后再继续。

> [!WARNING]
> 如果你在重命名后回滚到 v10（v10 会在启动时重新创建空的旧名称表），请在重启 v10 之前把 `_backup` 表重命名回原来的名称——否则回滚期间接收的遥测数据会进入重新创建的表，并在之后的升级中被删除。

#### 列出源分区

每个旧表最多有 16 个分区。对每个源表执行：

```sql
SELECT DISTINCT _partition_id FROM LogItemV2_backup ORDER BY _partition_id;
```

#### 生成复制语句

不同安装之间的列集合可能略有不同（较旧的部署可能缺少最近添加的列），因此请根据你实际运行的 schema 生成语句，而不是复制粘贴一条固定的语句。把 `WITH` 子句中的 `src` 和 `dst` 设置为上表中的某一对表（源表带有第一步添加的 `_backup` 后缀），然后运行：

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

生成的语句只复制两个表共有的列（新列取其默认值），在复制时直接重命名 `serviceId`/`serviceType`，以确定的顺序排列行，使重试产生相同的、可去重的块，并解除这种规模的语句所需的执行时间和分区数量限制。

#### 运行它，一次一个分区

取生成的语句，把 `{PARTITION}`（它出现两次——在 `WHERE` 中和令牌中）替换为你列出的每个分区 ID。一次运行一条语句，然后对每一对表重复列出、生成和运行。

> [!NOTE]
> 如果某个源表在你的安装中不存在，第一步会跳过它，而列出其分区会以 `UNKNOWN_TABLE` 失败——直接跳过这一对即可；没有该类型的历史数据可复制。

如果某条语句中途失败，请尽快重新运行 **同一条** 语句——已经提交的块会被去重。如果很久之后才重新运行，请先比较行数（[验证复制](#验证复制)）。

#### 可选：复制按主机的指标汇总

复制的原始指标行会自动重建服务级汇总，但不会重建 **按主机** 的汇总（旧行没有主机实体键）。你在第一步中重命名的旧汇总表是这部分历史数据的唯一来源；通过根据主机名计算新键把它带过来：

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

`ORDER BY` 很重要：它使重新运行产生相同的插入块，以便去重令牌能够识别它们。没有它，重试可能会被悄悄跳过或被重复计数。（边缘情况：包含 `\`、`|` 或 `=` 的主机名——它们不是合法的 RFC-1123 主机名字符——计算出的键会与应用程序不同；除非你知道有这样的主机，否则请忽略。）

#### 验证复制

按每一对表比较总数（新表还包含升级后的行，因此它应该大于或等于旧表）：

```sql
SELECT
  (SELECT count() FROM LogItemV2_backup) AS old_rows,
  (SELECT count() FROM LogItemV3) AS new_rows;
```

#### 删除备份

重命名的表保留其保留期 TTL，因此它们会自行清空并缩小——但一旦你对复制感到满意，就删除它们以立即回收磁盘空间：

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

（`max_table_size_to_drop = 0` 为这一条语句解除服务器 50 GB 的删除保护。）
:::
:::

> [!TIP]
> 与每次主要版本升级一样，请先在预发布环境中测试，并在生产环境中依赖复制之前，确认遥测数据正在流入新表。

## 从 OneUptime 9 → 10 升级

没有需要手动操作的变更：请按照 [如何升级](#如何升级) 操作。

## 从 OneUptime 8 → 9 升级

Helm chart 不再创建 Kubernetes Ingress 资源。OneUptime 自带一个入口网关容器，它已经负责终止 TLS、管理状态页域名并为平台路由流量，因此不再需要集群入口控制器。

- 升级前，请从你的自定义 `values.yaml` 文件中移除所有 `oneuptimeIngress` 覆盖。这些键现在会被忽略，如果保留它们会导致验证错误。
- 确保 `nginx.service.type` 反映了你希望如何公开内置的入口网关（例如 `LoadBalancer`、`NodePort`，或配合外部负载均衡器的 `ClusterIP`）。
- 验证状态页或主主机的所有 DNS 记录仍然指向位于 OneUptime 入口网关前面的 Service 或负载均衡器。
- 升级后，确认 TLS 证书继续通过内置网关续期，并且状态页域名能够正确解析。

## 从 OneUptime 7 → 8 升级

如果你在 Kubernetes 上运行，有一些重要的破坏性变更：

- 由于 [Bitnami 许可证变更](https://github.com/bitnami/charts/issues/35164)，我们不再为 Postgres、Redis 和 ClickHouse 使用 Bitnami chart
- 这些变更不向后兼容。你必须遵循 Helm chart `values.yaml` 中的新结构。
- 升级前请备份你的数据（Postgres、ClickHouse 以及所有持久卷）。

> [!TIP]
> 请先在预发布环境中测试升级。在升级生产环境之前，确认你的工作负载运行正常且数据完好。

## 后续步骤

:::cards
- [Docker Compose](/docs/installation/docker-compose): 安装、备份和更新单服务器实例。
- [企业版](/docs/self-hosted/enterprise): 版本、许可证以及在它们之间切换。
- [规模与容量规划](/docs/installation/sizing): 在安装规模增长之前规划资源。
- [架构](/docs/self-hosted/architecture): 各个组件如何组合在一起。
:::
