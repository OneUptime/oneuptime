# 架构

自托管的 OneUptime 由少数几个容器组成：每个请求都从它进入的一个 ingress、负责处理工作的一个应用镜像、运行监视器检查的探测器，以及数据存储。本页说明它们如何组合在一起、各自做什么，以及哪些连接会跨越你的网络边界。

```mermaid title="自托管的 OneUptime"
flowchart TB
    People["用户和浏览器"]
    Senders["遥测发送方：<br/>OpenTelemetry、<br/>Fluent Bit、<br/>syslog、代理"]
    Targets["你监控的对象：<br/>内部和公开"]
    subgraph Install["你的网络"]
        direction TB
        Ingress["Ingress<br/>（Nginx、TLS）"]
        App["应用<br/>仪表板、状态页、<br/>API、采集、后台任务"]
        Runner["全局 Runner"]
        Probe["探测器"]
        subgraph Data["数据存储"]
            direction LR
            Postgres[("PostgreSQL<br/>配置、状态<br/>和队列")]
            ClickHouse[("ClickHouse<br/>日志、指标、<br/>链路追踪")]
            Valkey[("Valkey<br/>(可选)<br/>缓存、计数器<br/>和锁")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"认领任务，<br/>发送结果"| App
    Probe -->|"领取工作，<br/>发送结果"| App
    Probe -->|"HTTP、<br/>TCP、ping、<br/>DNS、SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## 图中展示了什么

- 用户通过 **ingress** 访问 OneUptime。ingress 终止 TLS，并把每个请求路由到应用：Dashboard、状态页、API，以及接收遥测数据的每个采集端点。
- **应用** 把自己的状态和后台任务的队列保存在 PostgreSQL 中，把遥测数据保存在 ClickHouse 中。在运行 Valkey（Redis 7.2 的 BSD 许可分支）的地方，它的缓存、计数器和锁保存在 Valkey 中，Valkey 还传递实时更新。Helm chart 会运行一个 Valkey。Docker Compose 只有在你启用时才运行，否则由应用自己保存。
- **探测器** 可以运行在你的集群内（推荐），也可以运行在你网络中的其他位置。它们可以监控：
  - 防火墙后面的内部/私有服务。
  - 互联网上的外部/公开资源。
- 探测器的结果发送到应用，在 PostgreSQL 中排队，再由后台任务处理并写入你的数据存储。位于你网络中其他位置的探测器，通过 ingress 以你的 OneUptime URL 访问应用。
- 遥测数据（指标、链路追踪、日志等）由同一个应用采集，并存储在 ClickHouse 中。

> [!NOTE]
> 如果你使用外部的 PostgreSQL、Valkey（或 Redis）或 ClickHouse，而不是内置的，应用会改为连接你的外部端点。逻辑流程保持不变。

## 组件

| 组件 | Docker Compose 服务 | Helm Chart | 作用 |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | 终止 TLS，为你的主机名和状态页域名提供服务，并把每个请求路由到应用。 |
| 应用 | `app` | `app` | Dashboard、状态页、API 和采集端点，以及（除非你把它们拆分出去）后台任务。 |
| Worker | `app` 的一部分 | `worker`（默认关闭） | 在独立的 Pod 中运行后台任务，让繁重的队列处理永远不与 API 请求争抢资源。 |
| Critical worker | `app` 的一部分 | `criticalWorker`（从 medium scale 配置档起开启） | 在独立的 Pod 中处理值班呼叫和升级、探测器的结果、遥测监视器的评估以及新事件的后续处理，这样大量涌入的遥测数据不会拖慢它们。 |
| Telemetry writer | `app` 的一部分 | `telemetryWriter`（默认关闭） | 一个固定规模的层，执行每一次 ClickHouse 插入，使插入量无论 worker 扩展到多大都保持在限度内。 |
| 探测器 | `probe-1` | `probes` | 运行监视器检查并把结果发回。每个内置探测器都是所有项目都能使用的全局探测器。 |
| Browser runner | `browser-runner` | `browserRunner` of each of `probes` | The browsers a probe runs its synthetic monitors in, beside the probe. Only that probe reaches it. |
| 全局 Runner | `global-runner` | `globalRunner` | 一个[全局 Runner](/docs/runbooks/agents#全局-runner)：它运行所有未选择自己 Runner 的项目的 JavaScript 步骤，每个步骤都在只能访问互联网的沙箱中运行，并在每个未选择 Runner 的代码存储库中运行 OneUptime AI 的代码修复。它持有自己的密钥，不持有服务器的任何其他东西。Bash、SSH 和 kubectl 步骤运行在你安装到相应位置的 [Runner](/docs/runbooks/agents) 上。 |
| PostgreSQL | `postgres` | `postgresql`，或 `postgresOperator.cnpg` | 项目、监视器、事件、用户以及其他所有设置和状态。后台任务的队列。 |
| ClickHouse | `clickhouse` | `clickhouse`，或 `clickhouseOperator.altinity` | 日志、指标、链路追踪、异常、性能剖析和监视器日志。 |
| Valkey | `valkey` | `valkey`（默认关闭） | 缓存、计数器、锁，以及待处理的推送回执之类的短期状态（在运行 Valkey 的地方）。应用有多个副本时需要它。 |
| ClamAV | `clamav` | `clamav`（默认关闭） | 在存储之前扫描人们发送的文件是否含有恶意软件。仅在你开启时运行：Docker Compose 用 `COMPOSE_PROFILES=clamav`，Helm 用 `clamav.enabled`。 |
| SIP 语音网关 | `sip-voice-gateway` | `sipVoiceGateway`（默认关闭） | 通过你自己的 SIP 电话系统拨打 OneUptime 的电话，语音在服务器上生成，供无法连接电话服务商的安装使用（参见 [离线隔离网络短信与语音通话](/docs/self-hosted/air-gapped-sms-and-calls)）。仅在你开启时运行：Docker Compose 用 `COMPOSE_PROFILES=sip-voice-gateway`，Helm 用 `sipVoiceGateway.enabled`。 |

应用的所有角色都是同一个镜像：Docker Compose 在一个 `app` 容器中运行它们，而 Helm Chart 可以把 worker 和 telemetry writer 作为各自独立的部署来运行。如何为每一层确定规模，请参阅[规模估算与容量规划](/docs/installation/sizing)。

## 后台任务

OneUptime 自行完成的大部分工作都作为后台任务，通过 PostgreSQL 中的队列运行：值班呼叫和升级、心跳检查、订阅者通知、探测器结果、工作流、运行手册，以及 OneUptime 就自身情况发给主管理员的警报。

除非服务器以 `DISABLE_QUEUE_WORKERS=true` 运行，否则它会处理队列：

- **Docker Compose：** 由 `app` 容器处理队列。使用 `docker-compose.scale.yml` 的 `worker` profile 时，设置 `DISABLE_QUEUE_WORKERS=true`，改由 `worker` 容器处理。
- **Kubernetes：** 由 `app` Pod 处理队列。使用 `worker.enabled` 时，chart 会在 `app` Pod 上设置 `DISABLE_QUEUE_WORKERS=true`，改由 `<release>-worker` Pod 处理。

`WORKER_QUEUES` 指定服务器从哪些队列获取任务，这样呼叫人员的任务就与大批量的遥测分开运行。从 medium scale 配置档起，chart 会运行 `<release>-critical-worker` Pod，由它们单独处理值班呼叫和升级、探测器的结果、遥测监视器的评估以及新事件的后续处理（`WORKER_QUEUES=critical`），而 `app` 和 `worker` Pod 把这些队列留给它们（`WORKER_QUEUES=-critical`）：这样大量涌入的遥测数据就无法拖慢呼叫。在 Docker Compose 上，`docker-compose.scale.yml` 的 `critical-worker` profile 起同样的作用。

在企业版上，**Admin Dashboard > OneUptime 健康状况 > 后台队列** 会显示每个队列有多少个 worker 在处理其任务，以及每个 worker 运行的版本。

### 没有服务器处理队列时

当没有服务器从某个队列获取任务时，它的任务会一直等待，一个也不会运行，但队列看起来却很平静：每个计划任务只有一次运行（即下一次）在那里等待，因此几乎没有任务被计为等待中。**OneUptime 健康状况** 的顶部、`npm run doctor` 和 `HelmChart/Public/diagnose.sh` 会指出这样的队列，当其中包括值班呼叫或通知时，会将其列为需要修复的问题。当有 worker 已连接但某个队列的计划任务延迟超过五分钟时，以及当 OneUptime 自己的检查（负责向主管理员发送警报和容量电子邮件）已有 15 分钟没有运行时，它们也会指出。

要让服务器重新处理队列：

- **Docker Compose：** 在 `config.env` 中设置 `DISABLE_QUEUE_WORKERS=false`，让 `app` 容器处理队列。或者保留 `worker` 容器：在 `config.env` 中写入 `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` 和 `COMPOSE_PROFILES=worker`，这样 `npm start` 和 `npm run update` 会保留它们。然后运行 `npm start`。如果 `worker` 容器在运行，请用 `npm run logs -- worker` 读取它们的日志。
- **Kubernetes：** 查看 worker Pod 为什么不获取任务：

  ```bash
  kubectl get pods -l app=<release>-worker
  kubectl logs deploy/<release>-worker
  ```

  反复重启的 Pod 通常是内存不足：调高 `worker.resources`，然后运行 `helm upgrade`。

当这些队列是 `WORKER_QUEUES=-critical` 留给 critical worker 的那些队列（`WorkerCritical`、`MonitorIngest`、`TelemetryMonitorEvaluation` 和 `RecordCreatedFollowUp`）时，修复方法会改为指向 critical worker。在 Docker Compose 上，检查 `COMPOSE_PROFILES` 是否包含 `critical-worker`，运行 `npm start`，并用 `npm run logs -- critical-worker` 读取它们的日志：这些队列的任务会在其中说明失败的原因。在 Kubernetes 上，用同样的方法查看 `<release>-critical-worker` Pod 为什么不获取任务，并在它们的日志中查看这些队列的任务为什么失败；对于反复重启的 Pod，请调高 `criticalWorker.resources`。当 critical worker 处理不过来时，OneUptime 健康状况会在 Docker Compose 上指出 `CRITICAL_WORKER_REPLICAS`，在 Kubernetes 上指出 `criticalWorker.keda.maxReplicas` 或 `criticalWorker.replicaCount`。

OneUptime 在 PostgreSQL 中统计 worker 的数量，每个 worker 每 30 秒在那里登记一次自己正在获取某个队列的任务。当无法读取这些登记时，OneUptime 会如实说明，而不是把队列报告为正常：**OneUptime 健康状况** 的顶部、`npm run doctor` 和 `HelmChart/Public/diagnose.sh` 会把 **队列工作进程** 列为一项无法运行的检查，后台队列页面会把它们的 worker 显示为未知。

### 计划任务停止或持续失败时

OneUptime 在这些队列上运行约 240 个计划任务：值班升级、心跳检查、数据保留、证书续期，以及企业版上的备份。每次运行都会在 PostgreSQL 中记录它何时开始、耗时多久以及如何结束，无论你是否把 OneUptime 自身的遥测发送到任何地方。无论社区版还是企业版，**Admin Dashboard > OneUptime 健康状况 > 计划任务** 都会列出每个任务，以及它的计划、上次运行、运行结果和连续失败的次数。

**OneUptime 健康状况** 的顶部、`npm run doctor` 和 `HelmChart/Public/diagnose.sh` 会指出：

- 已有三个间隔没有启动的任务：它的下一次运行可能没有排入队列。位于无服务器处理的队列上的任务，交由上面关于该队列的发现处理。
- 最近三次运行都失败或超时的任务，并附上它最后的错误。失败的运行不会重新运行：任务的下一次计划运行就是重试。
- 最近三次运行都因上一次运行仍在进行而被跳过的任务：一次运行花费的时间超过了任务计划所允许的时间，因此该任务的运行频率低于其计划。

未启动或持续失败的任务，如果是值班、升级或心跳任务，就是需要修复的问题，否则值得查看。被跳过的任务值得查看。只在有工作时才由其调度器运行的任务（例如所有者通知任务）永远不会被报告为没有运行：被报告的是它的调度器。在新安装上，没有运行记录的任务要等过了它的三个间隔之后才会被指出。

停止的任务在其下一次运行排入队列后会再次运行：每个处理队列的服务器都会在启动时把每个任务的下一次运行排入队列，并在消失的运行到期后的几秒内重新排入。它会把无法排入队列的每次运行记录为一条错误，带有 `Could not queue the run of`。要查看任务为什么失败，请在这些服务器的日志中查找该任务的名称：

- **Docker Compose：** `npm run logs -- app`，或在由 `worker` 容器处理队列时使用 `npm run logs -- worker`。
- **Kubernetes：** `kubectl logs deploy/<release>-app`，或在设置了 `worker.enabled` 时使用 `kubectl logs deploy/<release>-worker`。

### 后台任务持续失败时

每个在最后一次尝试后最终失败的后台任务，都会按其队列保存在 PostgreSQL 中，附带它的数据、最后一个错误和它最后记录的日志行（两者都已隐去密钥）。每个队列保留其最近 100 个失败的任务，`MonitorIngest` 和 `TelemetryMonitorEvaluation` 保留最近 50 个，审计日志保留得更多，见下文。在时间限制处停止并在宽限期内返回的运行不算失败。

无论社区版还是企业版，**Admin Dashboard > OneUptime 健康状况 > 后台队列** 都会列出最近一小时内失败的后台任务：每个任务在最近 15 分钟和最近一小时内失败了多少次、首次和最后一次失败的时间，以及最后一次失败的原因。只统计队列保留的失败任务。当某个队列在最近 15 分钟内有 10 个或更多任务失败时，**OneUptime 健康状况** 的顶部、`npm run doctor` 和 `HelmChart/Public/diagnose.sh` 会指出该队列、最后失败的任务及其错误，并将其列为值得查看。在企业版上，**Admin Dashboard > OneUptime 健康状况 > 后台队列** 会把该队列显示为失败，并为最近一小时内失败较少的队列显示失败次数。队列保留的失败任务无论多旧，都不再让它显示为红色。

要查看任务为什么失败，请先阅读列表显示的错误，再用上面的命令读取处理队列的服务器的日志：每次失败都会记录为 `Queue job failed`，并带有任务的名称。修复错误指出的问题，通常是拒绝 OneUptime 的邮件服务器、Webhook 或其他服务。任务不再失败后，随着这一小时过去，计数会逐渐下降。

修复之后，请重新运行失败的任务。列表中的每个任务都有 **重试**（把它的每个失败任务再运行一次）和 **舍弃**（在你确认后连同数据一起删除它们）。两者都作用于队列保留的该任务的所有失败任务，无论多旧。在企业版上，**后台队列** 中队列旁边的 **查看失败** 会显示它的失败任务，并提供 **全部重试** 和 **全部舍弃**。只有主管理员可以使用它们，**Admin Dashboard > OneUptime 健康状况 > 健康日志** 会记录每次使用：谁、哪个队列和任务，以及多少个任务。你不再需要为此使用队列面板（`ENABLE_QUEUE_DASHBOARD`）。

### 审计日志条目无法存储时

由 worker 把每条审计日志条目存储到 ClickHouse 中。当 ClickHouse 拒绝插入时，保存该条目的任务会在大约一天内不断重试。仍然失败的任务会与审计日志的其他失败任务一起保留（最多保留最新的 10,000 个），无论多旧：重启、部署和新的 worker 都不再删除它们。它们的条目不会存储在其他任何地方。

只要审计日志还保留着这样的任务，**OneUptime 健康状况** 的顶部和 `npm run doctor` 就会说明，并给出至少有多少条目：每个任务保存一条或多条条目。ClickHouse 重新接受插入后（例如其磁盘有了空间），请在 **OneUptime 健康状况** 第一页的该发现下选择 **重试**。每个任务会再运行一次，worker 存储它们后，其条目就会出现在审计日志中，时间为存储的时间。在企业版上，**后台队列** 中 `AuditLogWrite` 队列失败列表里的 **全部重试** 也能做到这一点。**舍弃** 会永久删除这些条目。只有主管理员可以执行这两种操作，**Admin Dashboard > OneUptime 健康状况 > 健康日志** 会记录每次使用。

### 进程反复重启时

每个 OneUptime 服务器进程（app，以及单独运行时的 worker、ingest 和 telemetry writer）每 10 秒向 Valkey 报告一次：它的版本、内存，以及其事件循环被阻塞了多久。无论社区版还是企业版，**Admin Dashboard > OneUptime 健康状况 > 进程** 都会列出它们，以及最近 24 小时内每次运行是如何结束的：已停止、未正常关闭就结束、崩溃，或启动失败（附上其错误的第一行）。启动失败会在列表中保留一天，因此修复之后你仍可以查看原因。

**OneUptime 健康状况** 的顶部、`npm run doctor` 和 `HelmChart/Public/diagnose.sh` 会在以下情况时说明：

- 某个容器或 Pod 在一小时内因运行未正常关闭就结束、崩溃或启动失败而重启了 3 次或更多。达到 10 次时，它就是需要修复的问题。滚动升级、扩容和 `docker compose restart` 不计在内：它们会正常停止每个进程，或启动新的 Pod；
- 某个进程在最近三次报告中每次都使用了超过其容器内存上限的 90%，或者仍运行 Node.js 的旧版本进程使用了超过 90% 的堆内存；
- 某个进程的事件循环在最近三次报告中每次都被阻塞了一秒或更久；
- 某个角色的进程已有一段时间没有报告，而且最后的那些进程没有正常停止。

未正常关闭就结束的运行是被终止的：最常见的原因是内存耗尽，有时是健康检查失败或节点丢失。当它最后一次使用了 90% 或更多的内存时，OneUptime 会说明它可能耗尽了内存。要给进程更多内存：

- **Docker Compose：** OneUptime 的容器没有内存上限，因此请为服务器分配更多内存。在小型服务器上，请改为开启低内存配置档：在 `config.env` 中设置 `ONEUPTIME_COMPOSE_OVERLAY=low-ram` 和 `SERVER_PRODUCTS=monitoring-and-status-pages`，然后运行 `npm start`。使用该配置档时，每个容器都有内存上限：要调高应用的上限，请在 `docker-compose.override.yml` 的 `app` 下设置 `mem_limit`，然后运行 `npm start`。用 `docker compose logs app` 读取容器停止前记录的内容。
- **Kubernetes：** 在你的 values 中调高 `app.resources.limits.memory`（对于那些 Pod，则是 `worker`、`telemetryWriter` 或 `ingest` 下的同名设置），然后运行 `helm upgrade`。用 `kubectl logs --previous <pod>` 读取 Pod 上次重启前记录的内容。

Valkey 宕机时，该页面无法列出进程，OneUptime 健康状况会把它们列入无法运行的检查。

### OneUptime 的各部分运行不同的版本或设置时

升级后，没有跟上升级的 OneUptime 部分会继续运行旧版本：无法拉取镜像的新 Pod 会让旧 Pod 继续提供服务，被固定在旧标签上的 worker、没有重新创建的容器、你自己启动的全局探测器或 Runner，都是如此。无论社区版还是企业版，**Admin Dashboard > OneUptime 健康状况 > 版本** 都会列出此服务器运行的发布版本、构建以及它是社区版还是企业版，每个服务器进程、每个全局探测器及其副本、每个全局 Runner，以及 PostgreSQL、ClickHouse 和 Valkey 各自报告的版本。与服务器版本不同的部分会被标记出来，并说明如何更新它。

无论社区版还是企业版，**Admin Dashboard > OneUptime 健康状况 > 全局探测器** 都会把全局探测器和全局 Runner 放在一起列出：每个是否已连接、它的版本与服务器版本的对比，以及最后一次出现的时间。全局探测器的行还会指出它是否落后、有多少个副本在报告、其中有多少个有问题、它们有多忙、它们丢弃了多少结果，以及运行它们的自动伸缩器。OneUptime 健康状况中指出某个探测器或 Runner 的发现会显示在它的行上，每一项都会打开概览页，修复方法就在那里。运行手册和代码都已关闭时，没有任何工作在 Runner 上运行，因此不会列出任何 Runner。

无论社区版还是企业版，**Admin Dashboard > OneUptime 健康状况 > 全局探测器** 都会在 **探测器副本** 下列出最近 5 分钟内报告过的每个已连接探测器的每个副本，以及它报告的内容：它的版本、最后一次报告的时间、它出了什么问题以及从何时开始运行、它同时运行多少项检查、合成浏览器检查和网络设备轮询（以及最多允许多少）、等待发送的结果和自启动以来丢弃的结果、它最长的停顿、它的内存，以及它能否 ping 和运行浏览器。OneUptime 健康状况的某项发现所涉及的数字会被标记出来：丢失了结果或检查时标为红色，否则标为琥珀色。OneUptime 健康状况会先读取每个已连接全局探测器的副本，然后读取最近报告的自定义探测器的副本，总共最多 200 个探测器，因此在连接了许多自定义探测器时，也不会遗漏全局探测器的发现。

每个服务器进程还会报告它读取到的自身设置。**OneUptime 健康状况** 的顶部、`npm run doctor` 和 `HelmChart/Public/diagnose.sh` 会在以下情况时说明：

- 服务器进程并行运行不同的版本超过 10 分钟，并指出每个版本上的角色和主机。滚动升级会在几分钟内替换其 Pod，不会被报告；
- 每个进程都必须共享的设置在进程之间不一致超过 10 分钟：`ENCRYPTION_SECRET`、`ONEUPTIME_SECRET`、`DATABASE_NAME`、`CLICKHOUSE_DATABASE`、`HOST` 和 `HTTP_PROTOCOL`，以及 app、ingest 和 worker 进程之间的 `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY`。该发现会指出设置以及两侧的进程，但从不给出值。每个进程比较的是带密钥的指纹，而不是值或其普通哈希，指纹也从不离开服务器；
- `NODE_TLS_REJECT_UNAUTHORIZED=0` 或存储库中随附的 `ENCRYPTION_SECRET` 只在部分进程中设置，而其他进程没有，无论哪个进程响应，都会指出这些进程；
- 某项设置在任何进程中的值无效，并指出改用其默认值的角色，例如 `DATABASE_MAX_OPEN_CONNECTIONS (worker)`；
- 在服务器的版本运行 10 分钟之后，某个已连接的全局探测器运行的版本与服务器的版本相差一个次版本或更多，或者它的副本并行运行不同的版本达 10 分钟。服务器的预发布版本和测试构建不参与比较。

要让每个部分都运行同一个版本并使用相同的设置：

- **Docker Compose：** 在 `config.env` 中把每项设置只设置一次，从任何为单个服务设置它的 `docker-compose.override.yml` 中删除它，然后运行 `npm start`。它会按 `config.env` 指定的版本（`APP_TAG`）重新创建每个容器。`npm run update` 还会更新 Docker Compose 运行的探测器和 Runner。
- **Kubernetes：** 在你的 values 中为每个组件把每项设置只设置一次，而不是设置在某个组件的 `extraEnv` 中，然后运行 `helm upgrade`。当新的 Pod 没有替换旧的 Pod 时，`kubectl rollout status deployment/<name>` 和 `kubectl describe pod <pod>` 会说明原因。保留了你已更改的 Secret 旧值的 Pod 会在重启时获得新值：`kubectl rollout restart deployment/<name>`。
- **你自己启动的探测器或 Runner：** 拉取与服务器版本对应的 `oneuptime/probe:<release>` 或 `oneuptime/runner:<release>`，然后重新启动它。

## 从你的网络向外的连接

除非你更改设置，否则会建立以下五个连接：

- 应用每天一次向 GitHub 的 API（`api.github.com`）询问是否有更新的版本。它还会读取 OneUptime 发布的安全公告，以便在某条公告影响你运行的版本时通知你的主管理员（[更新与安全检查](/docs/self-hosted/update-checks)）。要关闭它，请在 Helm Chart 中设置 `updateCheck.disabled: true`，或在 Docker Compose 的 `config.env` 中设置 `DISABLE_UPDATE_CHECK=true`。
- 应用每天一次把你的安装地址和它运行的版本告诉 `oneuptime.com`，以便 OneUptime 知道哪些安装仍在运行存在安全问题的版本。不会发送任何关于你的用户、项目或监控数据的内容。要关闭它，请在 Helm Chart 中设置 `instanceCheckIn.disabled: true`，或在 Docker Compose 的 `config.env` 中设置 `DISABLE_INSTANCE_CHECK_IN=true`。
- 勾选“通知我有关安全补丁和新版本”注册时（该选项默认已勾选），会把此人的姓名和邮箱、其填写的公司和电话号码，以及你的安装地址和版本发送到 `oneuptime.com`。在无法访问互联网的网络中，请取消勾选。关闭上面的每日调用后，表单不再提供此选项，也不会发送任何内容。
- 在 Kubernetes 上，探测器在你集群自身的 DNS 之后会回退到公共解析器 `8.8.8.8` 和 `1.1.1.1`。将 `dnsConfig.nameservers` 设为 `[]`，即可让所有查询都留在你自己的 DNS 上。
- 每个探测器会向 google.com、facebook.com、microsoft.com、youtube.com 和 apple.com 询问自己是否仍能访问互联网：启动时、每十分钟，以及对公网地址的检查失败之后（[探测器失去互联网访问时](/docs/probe/custom-probe#探测器失去互联网访问时)）。要关闭它，请在 Helm Chart 中设置 `probes.<name>.internetAccessCheckEnabled: false`，或在 Docker Compose 的 `config.env` 中设置 `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false`。

其他一切只有在你开启时才会向外连接，并且每一项都有一个页面列出需要放行的确切地址：

| 出站连接 | 用途 | 了解更多 |
| --- | --- | --- |
| 电子邮件（SMTP，或 SendGrid 的 API） | 通知和邀请 | [SMTP](/docs/emails/smtp) |
| Twilio | 短信和电话 | [Twilio 集成](/docs/self-hosted/twilio-integration) |
| OneUptime 的推送中继，或 Expo | 移动推送通知 | [推送通知](/docs/self-hosted/push-notifications) |
| Slack 和 Microsoft Teams | 工作区通知和操作 | [Slack 集成](/docs/self-hosted/slack-integration) |
| LLM 提供商，例如 OpenAI、Anthropic、Microsoft Foundry，或你自己运行的模型 | OneUptime AI | [LLM 提供商](/docs/ai/llm-provider) |
| `oneuptime.com` | 在线激活 Enterprise 许可证 | [企业版](/docs/self-hosted/enterprise) |
| Let's Encrypt | OneUptime 自行申请的证书：`PROVISION_SSL=true`（Helm Chart 中为 `ssl.provision`）时为你的安装地址申请，以及为状态页的自有域名申请 | [状态页证书](/docs/status-pages/branding-and-domains#ssl-证书) |
| 证书的颁发机构，地址由证书写明 | 询问它是否已吊销你的某个监视器所检查的 `https` 地址的证书 | [SSL 证书监控](/docs/monitor/ssl-certificate-monitor) |
| ClamAV 的特征库更新，来自 `database.clamav.net` | 在你开启 OneUptime 自带的 ClamAV 后，对人们发送的文件进行恶意软件扫描 | [恶意软件扫描](/docs/forms/sharing-and-security#恶意软件扫描) |
| 你设置的心跳 URL，例如 OneUptime Cloud 上某个入站请求监视器的 URL | 在 OneUptime、它的数据库或 worker 停止时告诉 OneUptime 之外的人 | [从外部监控 OneUptime](/docs/installation/docker-compose#从外部监控-oneuptime) |

反方向的连接——SendGrid 投递入站邮件、Slack 和 Microsoft Teams 回调——需要 ingress 能从互联网访问。应用和探测器可以访问哪些私有地址由你决定：请参阅[私有网络访问](/docs/self-hosted/private-network-access)。

OneUptime 的徽标就在它发送的每封邮件之中，因此即使在无法访问互联网的网络中也能显示，打开邮件时也不会向其他任何主机请求内容。你自己上传的徽标也会放在邮件之中：你自己的徽标须是 PNG、JPEG 或 GIF，状态页的徽标可以是 PNG、JPEG、GIF、WebP 或 SVG，OneUptime 会把它做成与邮件页眉大小相称的图片。你上传的其他图片会从你的 OneUptime URL 显示，因此阅读这些邮件的人需要能够访问它；字样是文本而不是图形的状态页 SVG 徽标也是如此。

## 后续步骤

:::cards
- [Docker Compose](/docs/installation/docker-compose): 在一台机器上安装所有组件。
- [规模估算与容量规划](/docs/installation/sizing): 每一层需要多少 CPU、内存和磁盘。
- [自定义探测器](/docs/probe/custom-probe): 在另一个网络中运行探测器。
- [企业版](/docs/self-hosted/enterprise): Enterprise 镜像增加了什么，以及许可证如何运作。
:::
