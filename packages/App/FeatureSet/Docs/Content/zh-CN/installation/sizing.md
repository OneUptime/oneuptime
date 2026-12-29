# 规模与容量规划

为使用 [Helm Chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime) 在 Kubernetes 上自托管的 OneUptime 规划 CPU、内存和磁盘。分别为三个数据存储（**ClickHouse**、**PostgreSQL** 和 **Valkey**）以及应用确定规模，从下面的某个档位开始，拿到真实数据后再调整。

> [!IMPORTANT]
> Chart 的默认值不是生产规模。没有 `scale` 配置档时，它运行的服务只 **请求少量 CPU 和内存**，总共约 2 个 CPU 和 4 GiB，PostgreSQL 和 ClickHouse 没有内存限制，只有 **25 Gi** 的小卷，这样 Chart 才能安装到任何集群上。只要不是试用，就请设置[起步档位](#起步档位)为您的遥测数据给出的 `scale` 配置档和卷。

如果您改用单台服务器上的 Docker Compose 安装，确定规模会更简单：请参阅[要求](/docs/installation/docker-compose#要求)（推荐 16 GB 内存、8 核和 400 GB 磁盘）。

:::cards
- [每个数据存储的增长因素](#每个数据存储的增长因素): 三个存储随三种不同的东西增长。
- [起步档位](#起步档位): 适合您遥测数据的 `scale` 配置档和卷。
- [高可用](#高可用): 每个数据存储的副本与故障转移。
- [保留期](#保留期及其对存储的影响): 让磁盘成倍增长的设置。
:::

## 确定安装规模

:::steps
1. 弄清您发送多少遥测数据：每天多少 GB 的日志、指标和追踪。如果可以，在一个小型安装上测量。
2. 决定保留多少天。保留期会让 ClickHouse 的磁盘成倍增长（参见[保留期](#保留期及其对存储的影响)）。
3. 用[存储公式](#存储公式)算出 ClickHouse 的磁盘，再根据各自的章节算出 PostgreSQL 和 Valkey 的磁盘。
4. 在[起步档位](#起步档位)中找到您的遥测数据量和保留期，并在 Helm values 中设置它给出的 `scale` 配置档和卷。
5. 为需要的数据存储开启[高可用](#高可用)，然后观察实际用量并调整。
:::

## 每个数据存储的增长因素

OneUptime 在生产环境中需要三个数据存储。它们各自随不同的东西增长，因此要分别确定规模。

```mermaid title="每个数据存储随什么增长"
flowchart TB
    Tel["日志、指标、追踪"] -->|"摄取速率<br/>× 保留期"| CH[("ClickHouse")]
    State["监视器、<br/>事件、用户、<br/>任务队列"] -->|"实体数量、<br/>历史和任务"| PG[("PostgreSQL")]
    Work["缓存、<br/>计数器、锁"] -->|"活动量"| VK[("Valkey")]
```

| 数据存储 | 存储的内容 | 决定其大小的因素 |
| --- | --- | --- |
| **ClickHouse** | 所有遥测数据（日志、指标、追踪、异常、性能剖析） | 遥测的 **摄取速率 × 保留期**。这约占您存储的 95%，是最主要的成本。 |
| **PostgreSQL** | 配置和状态（监视器、事件、警报、用户、团队、项目、工作流、状态页面、仪表板）。后台任务的队列 | **实体数量和历史**，而不是遥测数据量。增长缓慢。写入量随任务增长。 |
| **Valkey** | 缓存、计数器、锁和实时更新 | **活动量**：同时进行的请求、登录和打开的页面。受内存限制，规模不大。不是权威数据源。 |

OneUptime 运行时从不需要对象存储（S3、MinIO）。使用 Helm chart 时，ClickHouse 可以把较旧的遥测数据保存在您自己的 S3、GCS 或 Azure 存储桶中，作为它的冷存储层：请参阅 [S3 / GCS / Azure 冷存储分层](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering)。备份到对象存储也需要一个存储桶：CloudNativePG 的 Barman Cloud 插件，或 ClickHouse 的 [clickhouse-backup](https://github.com/Altinity/clickhouse-backup)。Chart 自带的 CloudNativePG 备份（`postgresOperator.cnpg.backup`）会创建卷快照，不需要对象存储。CloudNativePG 从不删除旧快照：请自行清理，否则它们会不断增加。

## ClickHouse：最主要的因素

几乎所有存储和大部分内存都用在 ClickHouse 上，因为每一行日志、每个指标点、每个追踪 span 和每个异常都存放在那里。

### 存储公式

```text
ClickHouse disk ≈ (daily raw telemetry GB ÷ compression) × (retention days + 1) × replicas × 1.3 (headroom)
```

每个午夜删除数据之前，磁盘上会多出一天的数据（参见[保留期](#保留期及其对存储的影响)）。压缩率取决于信号类型；[起步档位](#起步档位)按 3 计算，即日志和指标的混合：

| 信号 | 典型压缩率 | 影响因素 |
| --- | --- | --- |
| 日志 | 约 5:1 | 日志压缩效果很好。 |
| 指标 | 约 2:1 | 标签的 **基数** 高时，磁盘和内存的增长会比原始数据量更快。请保持较低的标签基数。 |
| 追踪 | 介于两者之间 | 取决于您发送的 span 属性。 |

### 计算示例

一个由 **10 个集群** 组成的集群群，每个集群约有 10 个节点和 100 个以 INFO 级别记录日志的 Pod，大致会产生 **每个集群 30 天 50–150 GB 的原始日志**（每个集群每天约 1.7–5 GB）。在整个集群群范围内，加上指标和追踪并压缩之后，大致按 **每天 5–15 GB 的压缩遥测数据** 做预算。

| 保留期 | 单副本 | 2 个副本 + 30% 余量 |
| --- | --- | --- |
| 30 天 | ~150–450 GB | **~0.4–1.2 TB** |
| 90 天 | ~0.45–1.35 TB | **~1.2–3.5 TB** |

存储 **与保留期成正比** 增长：90 天的窗口成本约为 30 天的三倍。

服务器运行后，**Admin Dashboard → OneUptime 健康状况 → 容量** 会显示 ClickHouse 磁盘的使用程度、最近 30 天的情况以及何时会写满；使用率达到 80%，或预计将在 14 天内写满时，主管理员会收到一封电子邮件，达到 90% 时还会再收到一封。请参阅 [ClickHouse 磁盘](/docs/self-hosted/clickhouse-disk)。

### 内存与磁盘类型

- **使用 NVMe 或 SSD。** 遥测以写入为主，并伴有突发的聚合读取；在机械硬盘上 ClickHouse 会力不从心。
- **给 ClickHouse 充足的内存。** 聚合查询非常耗内存。根据经验，按 *热* 数据（最近查询过的压缩数据）的 25–50% 配置内存，对于任何真正的生产集群群，实际下限为 16 GB。
- **控制指标的基数。** 它是影响 ClickHouse 内存和磁盘的最大单一因素。在采集指标的地方推行低基数的标签规范，并关注活跃序列的数量。

## PostgreSQL：配置与状态

PostgreSQL 存储的是您的配置和运行状态，而不是遥测数据，因此增长缓慢，与 ClickHouse 相比始终很小。即使是大型部署，通常也只有几十 GB。默认的 **25 Gi** 卷适合小型安装；较大的安装请规划 50–100 GB，并为事件和警报历史留出余量。

OneUptime 后台任务的队列也保存在 PostgreSQL 中：探测器的结果、值班呼叫、通知、工作流和计划任务。每个任务是一行：入队时写入，worker 领取时和任务结束时更改，之后删除。因此 PostgreSQL 的写入量随监视器执行的检查数量增长：请把它放在 SSD 上。每台处理队列的服务器还会保持一个连接打开，用来得知新任务。只要 worker 跟得上，队列占用的空间就很少，因为每个队列只保留最近完成的任务。当 worker 落后，或没有服务器处理某个队列时，它的任务会堆积在 PostgreSQL 的磁盘上，直到运行为止：参见 [没有服务器处理队列时](/docs/self-hosted/architecture#没有服务器处理队列时)。

已解决的事件和警报会一直保留，直到每个项目选择保留多久。要为每个项目设置上限，请在 **Admin Dashboard → 设置 → 服务器 → 数据保留** 中设置 **最长保留时间**：参见 [整个服务器的上限](/docs/incidents/settings#整个服务器的上限)。

当应用、worker 和探测器的副本很多时，数据库连接可能会先于存储耗尽。每个 Pod 默认最多打开 50 个连接，而内置的 PostgreSQL 允许 500 个。Chart 正是为此提供了可选的连接池 **PgBouncer**（`pgbouncer.enabled`）：副本很多的部署请开启它。

## Valkey：缓存、计数器与锁

缓存层运行 [Valkey](https://valkey.io)（Redis 7.2 的 BSD 许可分支），用作缓存，并用于速率限制等计数器、锁和实时更新。任何支持 Redis 协议的服务器都可以替代它，下面的规模建议同样适用。它 **受内存限制**，持久化 **默认关闭**：它不是权威数据源，可以重建。后台任务在 PostgreSQL 中等待，因此积压的任务不会占满它；大多数部署有 2–8 GB 内存就够了。Chart 为它设置 4 Gi 的内存限制，并把它的数据上限定为其中的 75%，即 3 GiB（`valkey.maxmemory`），达到上限后它会拒绝写入。它的驱逐策略是 `noeviction`，因此要留意它的内存：内存写满后，谁也无法登录。

## 应用的计算资源

除了数据存储，还要为无状态工作负载确定规模。在您设置它们的 `resources` 之前，每个工作负载都以 **少量请求和一个内存限制** 运行：应用、每个探测器及其 `browser-runner` 4 Gi，Worker 和遥测写入器 3 Gi，入口网关 2 Gi，没有 CPU 限制。您在工作负载的 `resources` 中设置的内容会替换这一切，所以请同时设置它的请求和限制。每个工作负载只有一个副本，只有遥测写入器有两个。

| 工作负载 | values 键 | 随什么增长 |
| --- | --- | --- |
| App：仪表板、API 和摄取 | `app` | 用户、API 调用和传入的遥测数据 |
| Worker（与应用拆分时） | `worker` | 遥测数据和后台任务处理 |
| 探测器 | `probes` | 活跃监视器的数量 |
| 入口网关 | `nginx` | 请求量 |
| 遥测写入器（开启时） | `telemetryWriter` | 不随负载增长：它把每次遥测插入批量写入 ClickHouse，因此按 ClickHouse 能承受的量确定规模 |

容器的内存上限（`resources.limits.memory`）就是每个服务最多可用的内存：需要更多内存的服务会被 Kubernetes 终止并重新启动。要给它更多内存，请提高上限。它们都不再运行 Node.js，因此没有需要设置大小的堆，`NODE_OPTIONS` 也不会改变任何东西。

Chart 内置 **KEDA**，因此应用、worker、探测器和全局 Runner 可以按队列积压自动伸缩。请同时开启 `keda.enabled` 和每个服务自己的 `keda.enabled`（例如 `app.keda.enabled`）。使用 `scale` 配置档时，对于该配置档运行的 worker、critical worker、遥测写入器和摄取层，只开启 `keda.enabled` 就够了：它们自己的 `keda.enabled` 默认不设置，设为 `false` 可让其中任何一个不使用 KEDA。在尚未安装 KEDA 的集群上，同一次安装会把 KEDA 一起装好：请参阅 Chart 的 [KEDA 指南](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Keda.md)。KEDA 不管理的服务可以改用基于 CPU 或内存的自动伸缩器（`autoscaling`）。

您不需要为应用的副本设置粘性会话（sticky sessions）。页面通过一个 WebSocket 打开实时更新：只需一次请求，之后连接会一直留在应答它的应用 Pod 上。在屏蔽 WebSocket 的网络中，浏览器会改用 HTTP 长轮询，长轮询的所有请求都必须到达同一个应用 Pod，而入口网关会把它们留在同一个 Pod 上：网关对第一个请求的应答会设置 `oneuptime_realtime_route` Cookie，指明应答的应用 Pod，此后页面的请求只要该 Pod 仍在运行，就会发往该 Pod。网关通过它到应用的连接池做到这一点：设置 `nginx.upstreamKeepalive.enabled: false` 时，网关会把每个请求发往任意一个应用 Pod，长轮询只在应用只有一个副本时可用。如果由您自己的 Ingress 控制器代替网关把请求发往应用（`nginx.enabled: false`），请在那里为 `/realtime` 配置基于 Cookie 的亲和性。

## 运行大量监视器

每个探测器的每个 worker 都会分批向应用 Pod 索取到期的监视器，每个到期的监视器只会交给其中一个 worker。所有每分钟检查的监视器都在每分钟开始时一起到期，因此关键在于一整分钟的监视器能多快分发出去。检查频率较低的监视器在其间隔内各有自己的分钟，因此每分钟只有其中一部分到期：请参阅 [探测器何时检查](/docs/monitor/criteria-and-statuses#探测器何时检查)。以下数据是此前在 39,700 个监视器（28,200 个每分钟检查，11,500 个每五分钟检查，且全部在同一分钟）和一个有 20 个副本的探测器上测得的，每条数据库语句都像在繁忙的数据库上一样，比空闲机器慢 50 或 100 ms。

### 以更大的批次分发监视器

把每个探测器的获取上限（Helm Chart 中为 `monitorFetchLimit`，其他情况下为 `PROBE_MONITOR_FETCH_LIMIT`）从 10 提高到 50。这样每个请求以大致相同的成本分发五倍的监视器。在三个应用 Pod、语句慢 50 ms 的情况下，每分钟的 28,200 个监视器在 19 秒内分发完毕，上限为 10 时需要 44 秒；每五分钟到期的 39,700 个监视器也在 19 秒内分发完毕，上限为 10 时需要 57 秒。此时探测器的一个副本最多同时运行 worker 数 × 获取上限个检查，3 个 worker 时为 150 个：请为它提供相应的内存，或增加副本。

```yaml
probes:
  one:
    monitoringWorkers: 3
    monitorFetchLimit: 50
```

### 保持调度上限的默认值

`PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS`（`app.probeSchedulingMaxConcurrentRequests`）是每个应用 Pod 同时处理的探测器请求数：其数据库连接池的五分之一，即 50 个中的 10 个。每个 Pod 都有自己的上限，所以你新增的应用 Pod 会带来各自的上限。在 39,700 个监视器同时到期、语句慢 100 ms 的情况下，一个探测器从一个应用 Pod 每秒获得 313 个监视器，三个 Pod 时为 659 个，六个时为 763 个；把上限提高到 20 多了 7%。单独一个探测器可以使用 Pod 的所有名额，相互竞争的探测器则公平分配名额。Test Monitor 运行有自己的 2 个名额，因此无论监视器多忙，测试都会在探测器每十秒一次的轮询内送达探测器。只有当探测器请求不断等待名额而数据库仍有余量时才提高上限，并同时提高该 Pod 的数据库连接池。

### 一个探测器还是多个

把每个监视器放在它需要从那里检查的探测器上。无论同时有多少副本请求，每个到期的监视器只交给其探测器的一个副本，所以一个有很多副本的探测器和很多探测器一样跟得上。如果监视器延迟而没有请求在等待名额，说明探测器不够：增加副本，或让 KEDA 按每个探测器到期的监视器数对其扩缩容。

### 按探测器所等待的内容自动扩缩容

应用端口上的 `/metrics/probe-scheduling` 汇总了每个应用 Pod 过去一分钟的情况。除 CPU 和内存外，用 KEDA 按其 `queueDepth` 扩缩应用 Pod，并在监视器分发延迟时发出警报：

```yaml
keda:
  enabled: true
app:
  keda:
    enabled: true
    probeSchedulingQueueDepthThreshold: 5
```

| 字段 | 含义 |
| --- | --- |
| `queueDepth` | 当前所有应用 Pod 上等待名额的探测器请求数。连续数分钟大于 0：增加应用 Pod。 |
| `slotWaitP95Ms` | 在最忙的应用 Pod 上，请求等待名额的时长。 |
| `refusalsPerMinute` | 收到服务器繁忙答复的探测器请求数。 |
| `reconnectsAskedPerMinute` | 要求探测器的连接重新连接的答复数，使它的下一个请求可以发往另一个应用 Pod：应用 Pod 积压时每秒几次。连续数分钟大于 0：增加应用 Pod。 |
| `dispatchLagP95Seconds` | 监视器在其间隔使其到期之后延迟了多久才分发出去。在没有请求等待时接近你最短的间隔：增加探测器副本。 |
| `monitorsLateByAnIntervalPerMinute` | 延迟了整整一个间隔才分发的监视器：即被跳过的检查。 |
| `monitorTestWaitP95Seconds` | Test Monitor 运行等待探测器的时长。 |

## 起步档位

找到您每天发送的遥测数据量和保留时长，然后在 Helm values 中设置该行的 `scale` 配置档和卷。标为“配置档自带”的卷是该配置档为新安装提供的卷；其他卷请自行设置，即 `clickhouse.persistence.size` 和 `postgresql.primary.persistence.size`。Helm chart 的[规模页面](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/sizing.md)有同样的表格，还列出了每个配置档运行的所有内容。

| 每天的遥测数据（压缩前） | 保留时长 | `scale` | ClickHouse 卷 | PostgreSQL 卷 | Pod 请求（至少） | Docker Compose |
| --- | --- | --- | --- | --- | --- | --- |
| 最多 7 GB | 15 天 | `small` | 50Gi，配置档自带 | 25Gi，配置档自带 | 2.0 个 CPU，4.1 GiB | `docker-compose.yml` |
| 最多 7 GB | 30 天 | `small` | 100Gi | 25Gi，配置档自带 | 2.0 个 CPU，4.1 GiB | `docker-compose.yml` |
| 最多 30 GB | 15 天 | `medium` | 200Gi，配置档自带 | 100Gi，配置档自带 | 9.9 个 CPU，19.8 GiB | `docker-compose.yml` 和 `docker-compose.scale.yml` |
| 最多 30 GB | 30 天 | `medium` | 400Gi | 100Gi，配置档自带 | 9.9 个 CPU，19.8 GiB | `docker-compose.yml` 和 `docker-compose.scale.yml` |
| 最多 30 GB | 90 天 | `medium` | 1200Gi | 100Gi，配置档自带 | 9.9 个 CPU，19.8 GiB | `docker-compose.yml` 和 `docker-compose.scale.yml` |
| 最多 100 GB | 30 天 | `large` | 2 个分片各 1Ti，配置档自带 | 500Gi，配置档自带 | 44.3 个 CPU，131.3 GiB | 不适用 |
| 最多 100 GB | 90 天 | `large` | 2 个分片各 2Ti | 500Gi，配置档自带 | 44.3 个 CPU，131.3 GiB | 不适用 |
| 最多 400 GB | 90 天 | `petabyte` | 4 个分片各 4Ti，配置档自带 | 2Ti，配置档自带 | 119.0 个 CPU，348.0 GiB | 不适用 |

ClickHouse 的卷来自[存储公式](#存储公式)，而不是实际测量的安装：请观察您自己的磁盘并调整，如[先测量再决定](#先测量再决定)所述。`large` 和 `petabyte` 这两行在新安装上需要 `highAvailability: true`：它会在 Altinity operator 上运行 ClickHouse，使用配置档的分片，每个分片两个副本。它们的卷是每个副本的卷，通过 `clickhouseOperator.altinity.persistence.size` 设置，PostgreSQL 的卷则通过 `postgresOperator.cnpg.persistence.size` 设置。

这些请求是 OneUptime 的 Pod 和内置数据库在 Pod 数量最少时（自动伸缩增加任何 Pod 之前）的请求量。使用 `highAvailability` 时，operator 会在更多 Pod 中运行数据库，每个 Pod 各自有请求：三个 PostgreSQL 实例、每个 ClickHouse 分片的两个副本，以及三个 ClickHouse Keeper 节点。Docker Compose 在一台服务器上运行所有内容，因此最多到 `medium`，使用该行列出的文件（参见 [Docker Compose](/docs/installation/docker-compose)）。

配置档只决定新卷的大小。对于已有卷的安装，请设置更大的大小并运行 `helm upgrade`：在存储类允许的情况下，chart 会原地扩大每个卷。

每个接收遥测数据的 Pod 还会把数据写入其节点自身磁盘上的日志，直到 ClickHouse 将其存储。如果节点的磁盘较小或较慢，请为该日志提供一个卷：将 chart 的 `telemetryWal.volume` 设置为 `claim` 并使用更快的 `telemetryWal.storageClass`，或设置为 `memory`。chart 的[配置页面](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#telemetrys-write-ahead-log)对它们进行了比较。

这些档位用于确定 OneUptime 后端的规模。在每个受监控集群上安装的代理请参阅 [Kubernetes 代理](/docs/telemetry/kubernetes-agent)页面，那里还介绍了如何减少它发送的数据量。

## 高可用

Chart 内置的数据存储默认以 **单实例** 运行，每个 `scale` 配置档下都是如此。在新安装上，只需 `highAvailability: true` 这一项设置，就能让 PostgreSQL 和 ClickHouse 实现高可用：

| 数据存储 | 实现高可用 |
| --- | --- |
| **PostgreSQL** | `highAvailability: true` 会在内置的 [CloudNativePG](https://cloudnative-pg.io) operator（`postgresOperator.cnpg.enabled`）上运行它，使用 **3 个实例**（`postgresOperator.cnpg.instances`）：一个主实例和两个热备实例，并自动故障转移。 |
| **ClickHouse** | `highAvailability: true` 会在内置的 [Altinity](https://github.com/Altinity/clickhouse-operator) operator（`clickhouseOperator.altinity.enabled`）上运行它，使用 **每个分片 2 个或更多副本**（`clickhouseOperator.altinity.cluster.replicasCount`）。它内置的 ClickHouse Keeper 运行 **3 个节点** 以形成仲裁。当单个节点的磁盘或内存成为瓶颈时，再添加分片（`shardsCount`）。 |
| **Valkey** | Chart 不会复制 Valkey：缓存仍是**单个 Pod**。如需可故障转移的缓存，请让 OneUptime 指向您自己带 Sentinel 的 Redis 或 Valkey（`externalValkey.sentinel`），或指向托管服务的主端点（`externalValkey`），而不是集群模式的端点。 |

> [!WARNING]
> `highAvailability: true` 不会移动任何数据。在现有安装上，单实例数据库会保持原位，安装说明会打印把每个数据库迁移到其 operator 上的升级命令，如 Chart 指南所述：[PostgreSQL](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) 和 [ClickHouse](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md)。自行开启任一 operator 都会启动一个新的空数据库，因此在数据迁移之前，chart 会拒绝这样做。

## 保留期及其对存储的影响

遥测保留期是 **以天计算的 ClickHouse TTL**。每个版本都有项目的默认值，位于 **项目设置 > 遥测与 APM > 数据保留**（**默认保留期（天）**）；未设置时为 15 天。[Enterprise Edition](/docs/self-hosted/enterprise) 增加了覆盖设置：按信号（日志、追踪、指标、性能剖析）、按日志严重性和追踪状态，以及按服务或资源。

日志、指标、追踪、异常和性能剖析数据在保留期结束后的第一个午夜（ClickHouse 服务器时间）按天删除，这样 ClickHouse 不必在数据过期期间每隔几小时重写每一天的数据。每种保留期各自到期：保留 90 天的错误追踪不会让同一天的其余追踪继续留在磁盘上。在午夜之前，磁盘上最多还会多保留一天的数据：请按 **保留天数 + 1** 为日志、指标、追踪、异常和性能剖析数据确定规模。

由于保留期会让 ClickHouse 的存储成倍增长，请在确定磁盘规模之前先决定保留期。要把较旧的遥测数据保存在更便宜的存储上，Helm chart 可以在 ClickHouse 写满其卷时，把这些数据移到您自己的 S3、GCS 或 Azure 存储桶：请参阅 [S3 / GCS / Azure 冷存储分层](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering)。如果出于合规需要保留多年，请延长保留窗口并相应地确定 ClickHouse 存储或其存储桶的规模，或导出到您选择的外部归档。

## 先测量再决定

遥测数据量会因应用日志的详细程度、命名空间数量、抓取间隔以及是否在某处开启了 DEBUG 日志而相差极大。请把上面的档位当作起点：**从您的环境中至少采集四周的数据**，测量每种信号每天的实际 GB 数，再根据真实数据确定保留期和存储规模。

OneUptime 运行后，**Admin Dashboard → OneUptime 健康状况 → 容量** 会在 **容量规划** 下为您测量这些数据。它会累加最近 30 天中每一天的遥测数据量，算出 ClickHouse 磁盘最终稳定在多少，并读取容量检查。上面的档位说明从哪里起步，而不是某个配置档的上限。只有在没有选择配置档时，规划才按档位来定；一旦服务器上有资源不足，它会指出更大的配置档：某个限制即将达到，或遥测数据到达的速度快于 ClickHouse 存储的速度而被拒绝。它会说明测量了什么以及测量了哪些天，并打印要做的更改：在 Kubernetes 上，是一条设置 `scale` 的 `helm upgrade`，如果 ClickHouse 的卷容纳不下其数据稳定值的 1.5 倍，还会设置卷的大小；在 Docker Compose 上，是 `npm start` 之前要添加到 `config.env` 的几行。

## 后续步骤

:::cards
- [Docker Compose](/docs/installation/docker-compose): 单服务器安装的要求。
- [自托管架构](/docs/self-hosted/architecture): 各组件如何协同工作。
- [Kubernetes 代理](/docs/telemetry/kubernetes-agent): 发送集群遥测数据的采集器。
- [Enterprise Edition](/docs/self-hosted/enterprise): 保留期覆盖设置和其他 Enterprise 功能。
:::
