# Kubernetes 监控

Kubernetes 监视器根据 OneUptime Kubernetes 代理从集群发送的指标发出警报，涵盖节点、Pod、容器、工作负载、自动扩缩器和控制平面。你可以从现成的警报模板开始，选择单个指标，或编写自己的查询，然后设置打开警报或事件的阈值。

:::cards
- [安装代理](/docs/monitor/kubernetes-agent): 一条 Helm 命令即可把集群接入 OneUptime。
- [创建监视器](#创建-kubernetes-监视器): 选择集群，然后选择模板、指标或查询。
- [警报模板](#现成的警报模板): 二十六个现成的警报，从停止报告的集群到 etcd。
- [条件](#监控条件): 静态阈值和异常检测。
:::

## 工作原理

代理通过 OTLP 把集群的指标发送到 OneUptime，每条都带有集群名称（`k8s.cluster.name`，即 chart 的 `clusterName`）。来自新名称的第一批数据会把集群注册到 **Kubernetes** 下，此后就可以在 Kubernetes 监视器中选择该集群。监视器每分钟在其 **时间范围** 内查询这些指标，进行聚合，并把结果与条件进行比较。

```mermaid title="从集群指标到事件"
flowchart TB
    agent["Kubernetes 代理"] -->|"OTLP 指标"| metrics["集群指标"]
    metrics --> monitor["Kubernetes 监视器"]
    monitor -->|"满足条件"| incident["警报或事件"]
```

## 开始之前

- 集群中运行着 OneUptime Kubernetes 代理。参见 [Kubernetes 代理(Helm 安装)](/docs/monitor/kubernetes-agent)；安装后几分钟，集群就会出现在 **Kubernetes** 下。
- 对于控制平面模板（**etcd No Leader**、**API Server Request Saturation**、**Scheduler Backlog**）：需要代理的控制平面抓取，即 `controlPlane.enabled`，它开箱即可读取 API 服务器；etcd 和调度器还需要列出它们的端点（参见 [启用控制平面监控](/docs/telemetry/kubernetes-agent#启用控制平面监控)）。托管集群（EKS、GKE、AKS）不公开这些端点，因此在那里这些监视器永远收不到数据。
- 对于成本模板（**Cluster Daily Cost Over Budget**、**Namespace Daily Cost Over Budget**、**High Idle Spend**）：需要代理的成本监控，它在你用 `--set cost.enabled=true` 开启之前一直关闭（参见 [Kubernetes 成本可观测性](/docs/telemetry/kubernetes-cost)）。

## 创建 Kubernetes 监视器

:::steps
### 开始新的监视器

进入 **监视器** 并点击 **创建监视器**。在 **更多监视器类型** 下选择 **Kubernetes**，或在搜索框中输入 `k8s`。

### 选择集群

在 **Kubernetes集群** 中选择它。列表中包含代理报告过的所有集群。选好后，字段下方的一行会显示是否有数据到达。**添加 Kubernetes 集群** 会打开已填好你的密钥的设置步骤，并等待第一批数据。

### 选择要监控的内容

新监视器从 **警报内容** 下的 **Cluster Stopped Reporting** 开始；**更改** 可选择另一个模板。**Custom Metric** 和 **高级** 位于 **更多字段** 下：

| 位置 | 你要选择的内容 |
| --- | --- |
| **警报内容** | 一个 [现成的警报模板](#现成的警报模板)。它会填好指标、范围、时间范围和条件；你仍然可以更改 **时间范围**。 |
| **Custom Metric** | [指标目录](#指标目录) 中的一个指标，然后是它的 **资源范围**、过滤器、**聚合**（平均值、最大值、最小值、总和或计数）和 **时间范围**。 |
| **高级** | **资源范围**、过滤器和 **时间范围**，以及在 **选择指标** 下编写的你自己的指标查询和公式，并附带结果的实时图表。 |

### 设置条件

设置监视器何时改变状态，以及何时打开警报或事件，参见 [监控条件](#监控条件)。模板已经填好了这些内容：请检查阈值、严重程度和值班策略。

### 保存监视器

完成表单并保存。监视器会出现在 **监视器** 下，从第一次评估起，它的状态就按你的条件变化。
:::

## 配置选项

### 资源范围和过滤器

**资源范围** 设置评估指标的层级，并决定表单显示哪些过滤器。所有过滤器都是可选的。

| 范围 | 监控对象 | 过滤器 |
| --- | --- | --- |
| 集群 | 整个集群 | — |
| 命名空间 | 某个命名空间中的资源 | **命名空间** |
| 工作负载 | Deployment、StatefulSet、DaemonSet、Job 或 CronJob | **命名空间**、**工作负载类型**、**工作负载名称** |
| 节点 | 集群中的一个节点 | **节点名称** |
| Pod | 一个 Pod | **命名空间**、**Pod 名称** |

容器和 Pod 的指标带有该 Pod 所属工作负载的名称（Deployment 的 Pod 带有该 Deployment 的名称及其 ReplicaSet 的名称），因此把范围设为工作负载时，会监控该工作负载的容器和 Pod。工作负载自身的指标（例如 Job 的失败 Pod）只带有它自己的工作负载名称：请按该工作负载的类型限定范围。

### 时间范围

**时间范围** 是每次评估监视器时指标查询覆盖的窗口，从 **Past 1 Minute** 到 **Past 365 Days**。较短的窗口（1 到 15 分钟）适合发出警报；较长的窗口可以平滑噪声较大的指标。

### 指标查询和公式

在 **高级** 选项卡上，每个查询都指定一个指标、其值的聚合方式以及可选的属性过滤器。**公式** 用算术把多个查询组合起来，例如节点利用率模板会用使用量除以可分配容量。

## 指标目录

**Custom Metric** 选项卡按资源类型分组提供以下指标：

| 类别 | 指标 |
| --- | --- |
| Pod | Pod CPU 使用量, Pod 内存使用, Pod 阶段（代码）, Pod 文件系统使用量, 卷容量, 卷可用空间, Pod 内存限制使用率, Pod CPU 限制使用率, Pod 网络 I/O（累计，双向） |
| 节点 | 节点 CPU 使用量, 节点可分配 CPU, 节点内存使用率, 节点内存工作集, 节点文件系统使用率, 节点可分配内存, 节点 Ready 状况, 节点 MemoryPressure 状况, 节点 DiskPressure 状况, 节点 PIDPressure 状况, 节点文件系统可用空间, 节点文件系统容量 |
| 容器 | 容器重启次数, 容器重启次数（增量）, 容器 CPU 限制, 容器 CPU 请求, 容器内存限制, 容器内存请求, 容器就绪, 容器文件系统可用空间, 容器文件系统容量 |
| 工作负载 | Deployment 可用副本数, Deployment 期望副本数, DaemonSet 期望节点数, DaemonSet 错误调度的节点数, DaemonSet 就绪节点数, StatefulSet 期望副本数, StatefulSet 就绪副本数, Job 失败的 Pod 数, Job 失败的 Pod 数（增量）, Job 成功的 Pod 数 |
| HPA | HPA 当前副本数, HPA 期望副本数, HPA 最大副本数, HPA 最小副本数 |
| 控制平面 | etcd 有领导者, API 服务器进行中的请求, 调度器待处理的 Pod |
| 费用 | 集群费用, 空闲费用, 工作负载费用, 工作负载成本效率 |

> [!NOTE]
> **Pod CPU 使用量** 和 **节点 CPU 使用量** 的单位是核心而不是百分比：`0.18` 表示 0.18 个核心。**Pod 阶段（代码）** 指标是一个代码（1 Pending、2 Running、3 Succeeded、4 Failed、5 Unknown），请用最大值或最小值聚合，切勿使用总和。只有在代理的控制平面抓取开启时，才会收到控制平面指标。**节点 Ready 状况** 在 Ready 时为 1，NotReady 时为 0，Unknown 时为 -1，宕机的节点报告的正是 Unknown：请在小于 1 时警报。 **容器重启次数** 是容器的累计重启计数；**容器重启次数（增量）** 是代理随每个样本发送的值，即自它上一次采样该容器以来的重启次数，所以它在一个窗口内的总和就是该窗口内的重启次数。它带有 **容器重启次数** 带有的属性，包括容器所在 Pod 的工作负载名称，但不包括每次重启都会变化的容器 ID。**Job 失败的 Pod 数** 是 Job 的累计失败 Pod 计数；**Job 失败的 Pod 数（增量）** 是代理随每个样本发送的值，即自它上一次采样该 Job 以来失败的 Pod 数，所以它在一个窗口内的总和就是该窗口内的失败次数。它和 **Job 失败的 Pod 数** 一样，带有 Job 的名称和命名空间。

## 监控条件

### 评估的内容

这些监视器始终评估 **指标值**，即所配置的指标查询或公式的值。条件表单中没有过滤器类型选择器；它显示 **指标**、**聚合**、**条件** 和 **阈值**。

### 聚合类型

| 聚合 | 说明 |
| --- | --- |
| 平均值 | 时间窗口内的平均值 |
| 总和 | 所有值的总和 |
| 最大值 | 时间窗口内的最高值 |
| 最小值 | 时间窗口内的最低值 |
| 所有值 | 所有值都必须满足条件，并且要覆盖整个时间窗口 |
| 任一值 | 至少有一个值满足即可 |

### 条件类型

静态阈值与你输入的 **阈值** 进行比较：**大于**、**小于**、**大于或等于**、**小于或等于**、**等于** 和 **不等于**。**无数据** 在查询于窗口内没有返回任何数据时匹配，**有数据** 在返回了数据时匹配。

基于基线的异常检测不需要阈值。选择以下条件之一后，表单会改为显示 **灵敏度** 和 **基线窗口**：

| 条件 | 当值出现以下情况时匹配 |
| --- | --- |
| **异常偏高** | 高于预期范围 |
| **异常偏低** | 低于预期范围 |
| **异常** | 向任一方向偏离预期范围 |

每个样本都会与按 **基线窗口**（默认 14 天；可选 28、60 或 90 天）构建的、一周中同一小时的基线进行比较。**灵敏度** 决定预期范围的宽度：**低 (4σ — 仅限严重偏差)**、默认的 **中 (3σ — 推荐)**，或 **高 (2σ — 噪声较大，适用于非常稳定的服务)**。在一周中的这一小时积累两周的历史之前，异常条件会保持在“Learning”状态，不会产生警报。 此监视器按属性筛选查询，因此每个查询以及分组查询的每个序列都与自身的历史比较，回溯范围取决于您的指标的保留时长。如果不足两周，总和、计数或针对直方图的查询会一直保持这个状态，其余查询则与该指标的所有序列比较。直方图的百分位数始终保持这个状态。

**更多字段** 下的 **如果无数据** 决定查询在窗口内没有返回任何内容时的处理方式：**Ignore**（默认）不匹配，**触发器** 把静默视为问题，**Treat As Zero** 按零进行比较。OneUptime 自身未接收数据的时间永远不算作无数据：窗口中包含这类时间的检查会改为等待，详见 [OneUptime 未接收数据时](/docs/monitor/when-oneuptime-is-not-receiving)。

## 现成的警报模板

**警报内容** 列表按类别列出这些模板。每个模板会填写两个条件：一个在条件成立时把监视器标记为离线并打开事件和警报，另一个在条件消除后让监视器恢复在线。

| 模板 | 类别 | 触发时机 | 严重程度 |
| --- | --- | --- | --- |
| Cluster Stopped Reporting | 可用性 | 10 分钟内没有从集群的代理收到任何数据 | 严重 |
| CrashLoopBackOff Detection | 工作负载 | 某个容器在 15 分钟内重启不止一次，且其中不到一半的时间处于就绪状态 | 严重 |
| Pod Stuck in Pending | 正在调度 | 在 15 分钟窗口的每个样本中，都有某个 Pod 处于 Pending 阶段 | 警告 |
| Node Not Ready | 节点 | 某个节点报告 NotReady，或不再报告其状态（Unknown） | 严重 |
| Node Under Pressure | 节点 | 某个节点在 10 分钟内一直报告 MemoryPressure、DiskPressure 或 PIDPressure | 警告 |
| High Node CPU Utilization | 节点 | 节点的平均 CPU 使用量超过其可分配 CPU 的 90% | 警告 |
| High Node Memory Utilization | 节点 | 节点的平均内存工作集超过其可分配内存的 85% | 警告 |
| Deployment Replica Mismatch | 工作负载 | Deployment 的可用副本数在 15 分钟内一直少于期望值 | 警告 |
| StatefulSet Replica Mismatch | 工作负载 | StatefulSet 的就绪副本数在 15 分钟内一直少于期望值 | 警告 |
| Job Failures | 工作负载 | 某个 Job 的 Pod 在 15 分钟内失败 | 警告 |
| etcd No Leader | 控制平面 | etcd 没有选出的领导者 | 严重 |
| API Server Request Saturation | 控制平面 | API 服务器在整个窗口内持有 200 个或更多正在处理的请求 | 严重 |
| Scheduler Backlog | 正在调度 | 调度器的待处理 Pod 队列在 5 分钟内一直不为空 | 警告 |
| High Node Disk Usage | 存储 | 节点的文件系统使用率超过 85% | 警告 |
| Node Image Disk Almost Full | 存储 | 节点存放容器镜像的磁盘使用率超过 85% | 警告 |
| PVC Almost Full | 存储 | 持久卷声明的使用率超过 90% | 警告 |
| DaemonSet Pods Not Ready | 工作负载 | DaemonSet 在 15 分钟内一直有节点上没有它的就绪 Pod | 警告 |
| DaemonSet Misscheduled Nodes | 工作负载 | DaemonSet 在不再匹配其节点选择器、亲和性或容忍度的节点上运行 Pod | 警告 |
| High Node CPU Request Commitment | 节点 | 节点上容器的 CPU 请求总和超过其可分配 CPU 的 90% | 警告 |
| High Node Memory Request Commitment | 节点 | 节点上容器的内存请求总和超过其可分配内存的 90% | 警告 |
| HPA Saturated at Max Replicas | 工作负载 | 扩容到高于其 `minReplicas` 的 HPA 运行在其 `maxReplicas` 的 90% 或以上 | 严重 |
| Pod Memory Saturating Container Limit | 工作负载 | Pod 使用了超过其容器内存限制的 90% | 严重 |
| Pod CPU Saturating Container Limit | 工作负载 | Pod 使用了超过其容器 CPU 限制的 90% | 警告 |
| Cluster Daily Cost Over Budget | 费用 | 集群过去一天的成本超过 100，这是一个需要你按自己的情况设置的预算 | 警告 |
| Namespace Daily Cost Over Budget | 费用 | 某个命名空间过去一天的成本超过 20，这是一个需要你按自己的情况设置的预算 | 警告 |
| High Idle Spend | 费用 | 集群过去一天的成本中有超过 40% 花在了空闲容量上 | 警告 |

基于单个对象指标的模板会分别评估每个节点、Pod、Deployment、Job、DaemonSet 或 HPA，因此有多个不健康 Pod 的集群会为每个 Pod 创建一个事件，而不是为整个集群只创建一个。

成本模板读取 OneUptime 根据代理每小时的成本行写入的指标，每小时一个数据点，因此它们会把过去一天的数据加总；它们的预算以集群的货币计，默认为 USD。

**High Node CPU Request Commitment** 和 **High Node Memory Request Commitment** 与调度器一样，只计算尚未结束的 Pod 的请求（request）。处于 Succeeded 或 Failed 的 Pod（例如已完成的 Job 的 Pod）在被删除之前，集群仍会上报其请求：这些不计入。

**Node Image Disk Almost Full** 读取 kubelet 报告的、每个运行中的容器写入自身文件的磁盘，因为代理本身不上报节点的镜像磁盘。在常见布局中这就是镜像磁盘，但并非每个节点都如此：如果节点像大多数节点一样把镜像放在根文件系统上，它就是根文件系统，因此该模板会与 **High Node Disk Usage** 同时触发；在 kubelet 的拆分镜像文件系统（`KubeletSeparateDiskGC`）下，它是容器写入的磁盘，而不是镜像所在的磁盘；没有运行中容器的节点则不上报任何内容。只有当某个节点把镜像放在自己专用的磁盘上时，集群的建议才会提供它，此时节点列表会显示 **镜像专用磁盘** 列；**警报内容** 列表则对任何集群都列出它。kubelet 默认在存放镜像的磁盘使用率达到 85% 时删除未使用的镜像，并在可用空间低于 15% 时驱逐 Pod，因此该模板和 **High Node Disk Usage** 在 85% 时触发，并在 80% 时让监视器恢复在线，镜像垃圾回收会把磁盘降到这个水平。在镜像有专用磁盘的节点上，kubelet 按根文件系统从 90% 起驱逐 Pod，因此在那里 **High Node Disk Usage** 会在驱逐开始之前触发。

**Cluster Stopped Reporting** 会在集群的代理 10 分钟内没有任何数据到达时触发：代理被卸载或不断崩溃、它的 API 密钥被撤销、它失去了通往 OneUptime 的路由，或者集群的 API 服务器不再响应它。数据恢复后即会解决。数据中断时，其他模板没有可比较的数据，会保持最后的状态，因此要靠这个模板告诉你。

> [!NOTE]
> **CrashLoopBackOff Detection** 累加代理随每个样本发送的 `k8s.container.restarts.increase`，即自它上一次采样该容器以来的重启次数。因此无论样本相隔多远，它都会计入每一次重启；重启停止后会自动恢复；重新创建的 Pod 会从头计数，而不会被当作重启。旧版代理不发送 `k8s.container.restarts.increase`：请先[升级代理](/docs/monitor/kubernetes-agent#升级)。在此之前用该模板创建的监控读取的是 `k8s.container.restarts` 在每一分钟内增长了多少，会漏掉崩溃循环约一半的重启：请删除它并重新用模板创建。

> [!NOTE]
> **Job Failures** 累加代理随每个样本发送的 `k8s.job.failed_pods.increase`，即自它上一次采样该 Job 以来失败的 Pod 数。因此无论样本相隔多远，它都会计入每一次失败；失败停止后会自动恢复；以相同名称重新创建的 Job 会从头计数，而不会被当作失败。代理第一次采样某个 Job 之前的失败是它计数的起点，因此在最初半分钟内失败且不再重试的 Job 可能被漏掉。旧版代理不发送 `k8s.job.failed_pods.increase`：请先[升级代理](/docs/monitor/kubernetes-agent#升级)。在此之前用该模板创建的监控读取的是 `k8s.job.failed_pods` 在每一分钟内增长了多少，会漏掉约一半的失败：请删除它并重新用模板创建。

### 捕捉原因，而不仅仅是症状

节点级模板（High Node CPU Utilization、High Node Memory Utilization、Node Not Ready、Pod Stuck in Pending）在资源耗尽链条的*末端*触发，此时集群已经处于降级状态。有三个模板在链条的*起点*触发，而解决办法通常就在那里：

- **Pod Memory Saturating Container Limit** 和 **Pod CPU Saturating Container Limit** 捕捉紧贴自身限制运行的工作负载。超过内存限制会立即被 OOMKill；超过 CPU 限制会让内核对 Pod 进行节流，使它在不报任何错误的情况下变慢。两者都是 CrashLoopBackOff 和无法解释的延迟的常见原因。
- **HPA Saturated at Max Replicas** 捕捉已经没有余量的自动扩缩器。每个 Pod 限制过低的工作负载会被节流或终止，这又会推高 HPA 据以扩缩的那个指标，于是自动扩缩器不断添加同样资源不足的副本，直到触及上限。解决办法是提高限制；提高 `maxReplicas` 只会让情况更糟。

在每个运行自动扩缩工作负载的命名空间中同时启用它们：这种组合能区分“确实需要更多容量”和“每个 Pod 的资源不足”。

> [!NOTE]
> 两个 Pod 限制模板用 Pod 的使用量除以其各容器限制的**总和**，因此带有 sidecar 的 Pod 也能被正确测量。kubelet 报告的 Pod 内存包含可回收的页缓存，所以大量读写文件的工作负载可能在内存模板上一直处于高位，却从未被 OOMKill：应把它理解为“接近限制”，而不是“即将被终止”。

## 故障排除

:::details 集群不在 Kubernetes集群 列表中
集群会根据代理的数据自动注册，使用安装代理时设置的 `clusterName`。请检查代理的 Pod 是否在运行，以及集群是否列在 **产品 → 基础设施 → Kubernetes → 所有集群** 下。[Kubernetes 代理(Helm 安装)](/docs/monitor/kubernetes-agent) 介绍了安装方法以及没有数据到达时应检查的内容。
:::

:::details 控制平面模板从不触发
**etcd No Leader**、**API Server Request Saturation** 和 **Scheduler Backlog** 读取的指标只有代理的控制平面抓取才会收集。请在代理的 Helm 值中开启 `controlPlane.enabled`；它默认是关闭的。这样会读取 API 服务器。etcd 和调度器运行在控制平面节点上，因此 **etcd No Leader** 和 **Scheduler Backlog** 还需要把 `controlPlane.etcd.endpoints` 和 `controlPlane.scheduler.endpoints` 设置为代理的 Pod 能访问的地址（参见 [启用控制平面监控](/docs/telemetry/kubernetes-agent#启用控制平面监控)）。托管集群（EKS、GKE、AKS）不公开这些端点，因此在这些集群上这些监视器永远收不到数据。
:::

:::details CPU 阈值从不触发
**Pod CPU 使用量** 和 **节点 CPU 使用量** 的单位是核心而不是百分比，所以阈值 `80` 表示 80 个核心。请以核心为单位设置阈值，或者从比较百分比的 **High Node CPU Utilization** 或 **Pod CPU Saturating Container Limit** 开始。
:::

:::details CrashLoopBackOff Detection 没有因一次重启而触发
当容器在 15 分钟内重启不止一次、且它在其中不到一半的时间处于就绪状态时，该模板触发；因此偶发的单次重启（或重启后立即恢复的容器）不会告警。该模板读取 `k8s.container.restarts.increase`，而旧版代理不发送它：请[升级代理](/docs/monitor/kubernetes-agent#升级)。在此之前用该模板创建的监控读取的是 `k8s.container.restarts` 在同一分钟的两个样本之间增长了多少，会漏掉跨两分钟的样本之间的重启：请删除它并重新用模板创建。如果 `filters.metrics.include` 列出了代理要发送的指标，请把 `k8s.container.restarts.increase` 加进去。限定到某个工作负载的监控还需要 `k8s.container.restarts.increase` 上的工作负载名称，而旧版代理发送它时不带这些名称：请[升级代理](/docs/monitor/kubernetes-agent#升级)。
:::

:::details Job Failures 没有因一个失败的 Job 而触发
当 Job 的某个 Pod 在 15 分钟内失败时，该模板触发，并在最后一次失败的十五分钟后恢复。该模板读取 `k8s.job.failed_pods.increase`，而旧版代理不发送它：请[升级代理](/docs/monitor/kubernetes-agent#升级)。在此之前用该模板创建的监控读取的是 `k8s.job.failed_pods` 在同一分钟的两个样本之间增长了多少，会漏掉跨两分钟的样本之间的失败：请删除它并重新用模板创建。代理第一次采样某个 Job 之前的失败是它计数的起点，因此唯一的 Pod 在最初半分钟内就失败的 Job 会被漏掉。如果 `filters.metrics.include` 列出了代理要发送的指标，请把 `k8s.job.failed_pods.increase` 加进去。限定到某个工作负载的监控必须指定 Job 本身：Job 的失败 Pod 带有该 Job 的名称和命名空间，而不是创建它的 CronJob 的名称。
:::

## 后续步骤

:::cards
- [Kubernetes 代理(Helm 安装)](/docs/monitor/kubernetes-agent): 使用 Helm 安装、升级和调优代理。
- [Kubernetes 代理](/docs/telemetry/kubernetes-agent): 命名空间过滤器、控制平面指标、日志严重程度过滤器和 AI 代理。
- [指标监控](/docs/monitor/metrics-monitor): 对任何指标发出警报，包括代理的自定义指标和 eBPF 指标。
- [事件与警报模板](/docs/monitor/incident-alert-templating): 把超出阈值的 Pod 或节点写进事件标题。
:::
