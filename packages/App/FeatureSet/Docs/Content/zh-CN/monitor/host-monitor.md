# 主机监控

主机监视器监控一台机器的 CPU、内存、磁盘、负载和进程，并在它饱和或即将写满时通知你。它读取 OpenTelemetry Collector 从主机发送的 `system.*` OpenTelemetry 指标，也就是 **主机** 产品显示的同一份数据，因此不会从外部探测任何东西。

:::cards
- [创建监视器](#创建主机监视器): 在仪表板中完成六个步骤。
- [模板](#现成的警报模板): 十一个现成的警报，覆盖停止报告或重启的主机、CPU、内存、交换空间、磁盘、inode、负载、进程、失败的 systemd 单元和已停止的 Windows 服务。
- [指标](#收集的指标): 可用于警报的主机指标及其单位。
- [主机还是 Server / VM？](#主机监视器还是-服务器-虚拟机-监视器): 两种机器监视器该用哪一个。
- [多个磁盘](#有多个磁盘的主机): 一个监视器覆盖所有磁盘，每个磁盘一个事件。
:::

## 工作原理

主机上运行着带有 `hostmetrics` 接收器的 OpenTelemetry Collector。它每 30 秒读取主机的 CPU、内存、磁盘、网络、负载和进程数据，并通过 OTLP 发送到 OneUptime。来自某台主机的第一批数据会把它注册到 **主机** 下。

主机监视器绑定到一台主机。它每分钟对这台主机的指标运行查询，并把结果与条件进行比较。

```mermaid title="从主机到事件"
flowchart TB
    subgraph host["你的主机"]
        direction LR
        system["CPU、内存和磁盘"] --> collector["OpenTelemetry Collector"]
    end
    collector -->|"通过 OTLP 发送系统指标"| oneuptime["OneUptime"]
    oneuptime -->|"第一批数据"| registered["主机已注册"]
    oneuptime --> monitor["主机监视器"]
    monitor -->|"每分钟"| criteria{"满足条件？"}
    criteria -->|"是"| incident["事件或警报"]
    criteria -->|"否"| online["监视器在线"]
```

### 主机监视器还是 服务器 / 虚拟机 监视器？

OneUptime 有两种用于机器的监视器。它们可以在同一台主机上同时运行。

| | 主机监视器 | 服务器 / 虚拟机 监视器 |
| --- | --- | --- |
| **代理** | 带有 `hostmetrics` 接收器的 OpenTelemetry Collector | OneUptime 基础设施代理 |
| **数据** | `system.*` 和 `process.*` OpenTelemetry 指标，与 **主机** 页面绘制的图表相同 | 代理推送给监视器的状态报告 |
| **条件** | 对任意指标查询或公式设置阈值或异常检测 | 内置检查，例如 CPU、内存和磁盘使用率 |
| **设置** | 安装 Collector；主机会自动注册 | 创建监视器，然后把它的密钥交给代理 |

如果主机已经在发送 OpenTelemetry 数据，或者你希望从同一个 Collector 获取日志和更丰富的指标，请使用主机监视器。另一种监视器参见 [服务器 / 虚拟机监控](/docs/monitor/server-monitor)。

## 开始之前

- **在主机上运行 OpenTelemetry Collector**，并启用 `hostmetrics` 接收器。最快的方式是 [主机](/docs/telemetry/hosts)：一条命令即可安装收集器，并由 OneUptime 配置。[主机 OpenTelemetry Collector](/docs/telemetry/host-otel-collector) 涵盖 Linux、macOS 和 Windows，**产品 → 基础设施 → 主机 → 文档** 提供现成的配置。
- **开启利用率指标。** `system.cpu.utilization`、`system.memory.utilization` 和 `system.filesystem.utilization` 在接收器中是可选的，而 CPU、内存和文件系统模板都需要它们。仪表板提供的配置会开启它们。
- **确认主机已注册。** 第一批数据到达后，它会以其 `host.name` 命名，出现在 **产品 → 基础设施 → 主机 → 所有主机** 下。

## 创建主机监视器

:::steps
### 开始新的监视器

进入 **监视器** 并点击 **创建监视器**。

### 选择主机类型

在 **监视器类型** 下点击 **更多监视器类型**，然后在 **基础设施** 下选择 **主机**。输入 **名称**（它会用在事件和警报标题中），然后点击 **下一步**。

### 选择要监控的主机

在 **Host Monitor Configuration** 下，从 **主机** 中选择机器。发送过数据的每台主机都在列表中。选好后，字段下方的一行会显示是否有数据到达。**添加主机** 会打开已填好你的密钥的设置步骤，并等待第一批数据。

### 选择要监控的内容

新监视器从 **警报内容** 下的 **Host Stopped Reporting** 开始。要监视其他内容：

- **更改** – 选择另一个 [模板](#现成的警报模板)。它会设置指标、聚合、时间范围和阈值，并用自己的条件替换下面的条件。你仍然可以更改 **时间范围**。
- **Custom Metric**（在 **更多字段** 下） – 从 **Host Metric** 中选择一个指标，然后设置 **聚合** 和 **时间范围**。
- **高级**（在 **更多字段** 下） – 在 **选择指标** 下自己构建查询和公式，例如按 `state` 过滤或按 `mountpoint` 分组。

### 检查条件

打开 **标准** 下的每个条件，检查其 **指标**、**聚合**、**条件** 和 **阈值**。模板会填好这些内容。使用 **Custom Metric** 或 **高级** 时，监视器从 [默认条件](#默认条件) 开始，这些条件只会注意到指标不再发送数据，所以请设置你自己的阈值。

### 创建监视器

点击 **创建监视器**。OneUptime 会打开监视器的页面，并每分钟评估一次。它打开的事件和警报也会列在主机的 **事件** 和 **警报** 页面上。
:::

> [!TIP]
> 要一次设置多个模板，请从 **产品 → 基础设施 → 主机** 打开主机，然后进入 **建议**。选择你需要的模板和要呼叫的人，OneUptime 会为每个模板创建一个监视器。

## 监视器设置

| 字段 | 选项卡 | 作用 |
| --- | --- | --- |
| **主机** | 全部 | 必填。把每个查询限定在该主机的 `resource.host.name`。 |
| **Host Metric** | Custom Metric | [目录](#收集的指标) 中的一个指标，按 CPU、内存、磁盘、网络、负载和进程分组。 |
| **聚合** | Custom Metric | 样本的合并方式：**平均值**、**最大值**、**最小值**、**总和** 或 **计数**。初始值为该指标通常的聚合方式。 |
| **时间范围** | 全部 | 查询读取的滚动窗口，从 **Past 1 Minute** 到 **Past 365 Days**。新监视器从 **Past 1 Minute** 开始；模板会设置自己的值。 |
| **选择指标** | 高级 | 查询构建器：**指标**、**聚合方式**、**按属性过滤**、**分组依据**，以及用于组合查询的 **添加指标** 和 **添加公式**。 |

## 现成的警报模板

**警报内容** 列表提供十一个模板。每个模板都会构建一个完整的监视器：一个查询、一个触发的条件和一个恢复的条件。阈值只是起点，你可以编辑。

条件只有在其窗口的每一分钟都成立时才会触发，并在越过阈值 10% 处恢复，这样在边界附近徘徊的值不会来回跳动。

| 模板 | 严重程度 | 监控内容 | 触发时机 | 恢复时机 |
| --- | --- | --- | --- | --- |
| Host Stopped Reporting | 严重 | `system.memory.usage`，Count，最近 10 分钟 | 整个窗口内都没有数据 | 数据再次到达 |
| Host Restarted | 警告 | `system.uptime`，Min，最近 5 分钟 | 任一值低于 600（十分钟） | 所有值都不低于 660 |
| High CPU Utilization | 警告 | `user` 和 `system` 状态的 `system.cpu.utilization`，相加后以百分比显示，最近 5 分钟 | 高于 80% | 不高于 72% |
| High Memory Utilization | 警告 | `used` 状态的 `system.memory.utilization`，以百分比显示，最近 5 分钟 | 高于 85% | 不高于 76.5% |
| High Swap Usage | 警告 | `used` 和 `free` 状态的 `system.paging.usage`，已用除以已用加可用，以百分比显示，最近 5 分钟 | 高于 80% | 不高于 72% |
| High Filesystem Usage | 严重 | `system.filesystem.utilization`，按 `mountpoint` 和 `device` 取 Max，以百分比显示，最近 5 分钟 | 高于 90% | 不高于 81% |
| Running Out of Inodes | 严重 | `used` 和 `free` 状态的 `system.filesystem.inodes.usage`，已用除以已用加可用，按 `mountpoint` 和 `device`，以百分比显示，最近 5 分钟 | 高于 90% | 不高于 81% |
| High Load Average (1m) | 警告 | `system.cpu.load_average.1m`，Avg，最近 5 分钟 | 高于 4 | 不高于 3.6 |
| High Process Count | 警告 | `system.processes.count`，Max，最近 5 分钟 | 高于 2000 | 不高于 1800 |
| Systemd Unit Failed | 警告 | `systemd.unit.active_state = failed` 的 `systemd.unit.state`，按 `resource.systemd.unit.name` 取 Max，最近 5 分钟 | 高于 0 | 不高于 0 |
| Windows Service Stopped | 警告 | `startup_mode = auto_start` 的 `windows.service.status`，按 `name` 取 Max，最近 5 分钟 | 不为 4（正在运行） | 为 4 |

**严重程度** 是选择列表中显示的标签。模板创建的事件和警报从项目中最严重的事件和警报严重程度开始；请在条件中更改它们。

- **Host Stopped Reporting** 会在主机 10 分钟内没有任何数据到达时触发：机器宕机或无法访问，或者它的 Collector 已停止、失去了通往 OneUptime 的路由或令牌被撤销。数据恢复后即会解决。数据中断时，其他模板没有可比较的数据，会保持最后的状态，因此要靠这个模板告诉你。如果[探测器](/docs/telemetry/hosts-agentless)读取主机的间隔超过 5 分钟，它会在连续缺少两次读取后触发，两次读取之间的检查不会改变任何状态。
- **Host Restarted** 会在启动后的第一次报告时触发：主机运行时间不到十分钟。它从 Collector 的 `system` 抓取器读取 `system.uptime`，OneUptime 的默认配置会开启这个抓取器；约在启动十五分钟后，当其五分钟窗口内的每个值都不少于十一分钟时自动解决。宕机的主机则会触发 **Host Stopped Reporting**。
- **CPU** 是繁忙时间（`user` 加 `system`），与主机 **概览** 图表中的数字相同。不包括 iowait 和 steal。
- **内存** 不计缓冲区和页缓存，所以主要被缓存占用的主机不会触发它。
- **交换空间** 是已用交换空间除以已用加可用，覆盖所有交换设备，与 `free` 和 `swapon` 显示的一致。没有交换空间的主机不会报告，也永远不会触发。
- **文件系统** 为每个挂载点打开一个事件。只读的伪文件系统（例如 snap 的 `squashfs` 挂载或 macOS 的 `devfs`）总是 100% 已满：OneUptime 的 Collector 配置用 `exclude_fs_types` 把它们排除在 `filesystem` 抓取器之外，你自己的配置也需要这样做。
- **inode** 与 **文件系统** 一样，为每个挂载点打开一个事件。文件系统的 inode 用尽后，无论还有多少可用空间，都无法再在其中创建文件。没有自己 inode 表的文件系统（例如 btrfs）不会报告，也永远不会触发。
- **平均负载** 是原始的运行队列长度，没有除以核心数：4 在 2 核主机上意味着饱和，在 32 核主机上则很平常，所以在大型主机上请调高它。
- **进程数** 比较的是最大的单个进程状态（`running`、`sleeping`、…），而不是主机的总数，因此它与进程列表对不上。进程抓取器在 Linux、macOS 和 BSD 上报告，Windows 上不报告。
- **Systemd Unit Failed** 为每个处于 `failed` 状态的 systemd 服务打开一个警报，数据来自 Collector 的 `systemd` 接收器，OneUptime 的默认配置会在带 systemd 的 Linux 主机上读取它。单元重新运行，或被 `systemctl reset-failed` 清除后即会解决。
- **Windows Service Stopped** 为每个启动类型为 **自动** 且已有五分钟未运行的服务打开一个警报，数据来自 Collector 的 `windows_service` 接收器，OneUptime 的默认配置会在 Windows 主机上读取它。服务重新运行，或改为 **手动** 或 **已禁用** 后即会解决。会自行停止的服务（例如更新程序）已被排除：监视器对 `name` 的筛选列出了它们，你也可以加入其他不想收到通知的服务。

## Android 设备

操作系统为 Android 的主机，例如运行 [Android 代理](/docs/telemetry/android-agent) 的自助终端或 POS 终端，会获得自己的模板，读取代理发送的数据，此外还有 Host Stopped Reporting、Host Restarted 和 High Memory Utilization。它不会获得针对设备从不发送的数据的模板，例如交换空间、inode、负载或 systemd 单元。

| 模板 | 严重程度 | 监控内容 | 触发时机 | 恢复时机 |
| --- | --- | --- | --- | --- |
| Device Unplugged | 警告 | `android.battery.plugged`，Max，最近 10 分钟 | 整个窗口内设备都靠电池运行 | 重新接通电源 |
| Low Battery | 警告 | `hw.battery.charge`，Min，以百分比显示，最近 5 分钟 | 低于 20% | 不低于 20% |
| Device Overheating | 警告 | `android.thermal.status`，Max，最近 5 分钟 | 3（严重）或更糟 | 低于 3 |
| Restart Loop | 严重 | `android.boot.recent_count`，Max，最近一小时 | 任一值不低于 3 | 所有值都低于 3 |
| Storage Nearly Full | 严重 | `system.filesystem.utilization`，按 `mountpoint` 取 Max，以百分比显示，最近 5 分钟 | 高于 90% | 不高于 90% |
| Security Patch Out of Date | 警告 | `android.os.security_patch.age`，即设备安全补丁级别距今的天数，Min，最近一小时 | 整个窗口内都超过 90 天 | 设备更新后，出现不超过 90 天的读数 |
| High CPU Utilization | 警告 | `idle` 状态的 `system.cpu.utilization`，繁忙为 1 减去空闲，以百分比显示，最近 5 分钟 | 高于 80% | 不高于 80% |

设备上报 CPU 使用率后才会提供 High CPU Utilization，而在 Android 8 及更高版本上，这需要代理成为设备所有者。Android 设备的警报以要先运行的 adb 命令开头，例如 `adb shell dumpsys battery`、`adb shell getprop sys.boot.reason` 或 `adb shell getprop ro.build.version.security_patch`，而不是服务器的 shell 命令。

## 收集的指标

**Host Metric** 列表提供以下指标。每个指标都带有 `resource.host.name`，监视器用它把查询限定到一台主机。在那里选择时，CPU 统计 `user` 状态，内存和文件系统用量统计 `used` 状态，文件系统和进程按挂载点和状态各给出一个序列。

> [!IMPORTANT]
> 利用率指标是 0 到 1 之间的比率，而不是百分比：在原始指标上设置阈值时，80% 要写成 `0.8`。模板用公式换算成百分比，所以它们的阈值是 80、85 和 90。

### CPU

| 指标 | 单位 | 说明 |
| --- | --- | --- |
| `system.cpu.utilization` | 比率 | 每个 `state`（`user`、`system`、`idle`、…）所占的 CPU 时间比例。请按 `state` 过滤：所有状态的平均值永远达不到有用的阈值。 |
| `process.cpu.utilization` | 比率 | 主机上每个进程的 CPU 利用率。 |

### 内存

| 指标 | 单位 | 说明 |
| --- | --- | --- |
| `system.memory.utilization` | 比率 | 每个 `state`（`used`、`free`、`cached`、…）所占的物理内存比例。要看已用内存，请按 `state = used` 过滤。 |
| `system.memory.usage` | 字节 | 内存使用量，单位为字节。 |

### 磁盘

| 指标 | 单位 | 说明 |
| --- | --- | --- |
| `system.filesystem.utilization` | 比率 | 每个文件系统已用容量的比例，按 `mountpoint` 和 `device` 区分。 |
| `system.filesystem.usage` | 字节 | 文件系统使用量，单位为字节。 |

### 网络

| 指标 | 单位 | 说明 |
| --- | --- | --- |
| `system.network.io` | 字节 | 接收和发送的字节数。生命周期计数器。 |

### 负载

| 指标 | 单位 | 说明 |
| --- | --- | --- |
| `system.cpu.load_average.1m` | 计数 | 最近 1 分钟的平均负载。 |
| `system.cpu.load_average.5m` | 计数 | 最近 5 分钟的平均负载。 |
| `system.cpu.load_average.15m` | 计数 | 最近 15 分钟的平均负载。 |

### 进程

| 指标 | 单位 | 说明 |
| --- | --- | --- |
| `system.processes.count` | 计数 | 主机上的进程，每个进程 `status` 一个序列。 |

**高级** 中的查询构建器列出主机发送的所有指标，而不仅仅是这些。

## 监控条件

条件把监视器的某个查询或公式与阈值进行比较。主机监视器的条件没有 **过滤器类型**：每条规则都用以下字段检查指标值。

| 字段 | 作用 |
| --- | --- |
| **指标** | 要检查的查询或公式，按其变量名指定。 |
| **聚合** | 窗口中的值如何变成一个结果：**平均值**、**总和**、**最大值**、**最小值**、**所有值**（整个窗口内每个值都必须匹配）或 **任一值**（一个就够）。 |
| **条件** | **大于**、**小于**、**大于或等于**、**小于或等于**、**等于** 或 **不等于**，或者异常条件：**异常偏高**、**异常偏低** 或 **异常**。**无数据** 在查询于窗口内没有返回任何数据时匹配，**有数据** 在返回了数据时匹配。 **预计高于** 和 **预计低于** 在窗口内指标的趋势到 **预测范围** 结束时越过阈值时匹配。 |
| **阈值** | 用于比较的值。如果指标有单位，旁边会有单位列表。异常条件下不显示。 |
| **灵敏度** | 仅限异常条件。**低**（4σ）、**中**（3σ，默认）或 **高**（2σ）。 |
| **基线窗口** | 仅限异常条件。14 天（默认）、28、60 或 90 天的历史。 |
| **如果无数据** | 位于 **更多字段** 下。窗口中没有样本时的处理方式：**Ignore**（默认）、**Treat As Zero** 或 **触发器**。 |

异常条件会把每个值与基线中一周的同一小时进行比较。在基线窗口积累足够的历史之前，它们会保持在“Learning”状态，不产生任何结果。 此监视器按属性筛选查询，因此每个查询以及分组查询的每个序列都与自身的历史比较，回溯范围取决于您的指标的保留时长。如果不足两周，总和、计数或针对直方图的查询会一直保持这个状态，其余查询则与该指标的所有序列比较。直方图的百分位数始终保持这个状态。

每个条件还会说明匹配时要做什么：更改监视器状态、创建警报或宣布事件。条件按从上到下的顺序检查，第一个匹配的条件决定结果。

### 默认条件

不是从模板构建的监视器会以两个条件开始：

| 顺序 | 条件 | 匹配时机 | 结果 |
| --- | --- | --- | --- |
| 1 | 检查 _监视器名称_ 是否离线 | 第一个查询在整个窗口内没有数据 | 将监视器标记为 **离线**，并宣布事件“_监视器名称_ 已离线”，监视器恢复后该事件会自动解决。 |
| 2 | 检查 _监视器名称_ 是否在线 | 第一个查询有数据 | 将监视器标记为 **运行正常**。 |

> [!IMPORTANT]
> 值为 `0` 也是数据，因此经常为零的指标（例如重启次数或错误数）不会让监视器离线。要针对某个值警报，请从模板开始，或添加带阈值的条件。当完全没有数据到达且没有任何条件匹配时，监视器保持原有状态，未解决的事件也保持打开：沉默不等于恢复。单个资源在其他资源仍上报时变得沉默也是如此，直到它重新上报、被归档或已沉默 24 小时。OneUptime 自身未接收数据的时间从不算作无数据：窗口包含这段时间的检查会改为等待，详见 [OneUptime 未接收数据时](/docs/monitor/when-oneuptime-is-not-receiving)。

## 有多个磁盘的主机

一个主机监视器覆盖主机报告的所有磁盘。High Filesystem Usage 和 Running Out of Inodes 模板按 `mountpoint` 和 `device` 对查询分组，因此监视器会单独检查每个磁盘，并为每个磁盘打开一个事件：第二个磁盘快要写满时，不会被第一个磁盘已打开的事件掩盖。

| 位置 | 每个磁盘显示的内容 |
| --- | --- |
| 监视器的 **指标** | 每个磁盘一条线，以该磁盘的 `mountpoint` 和 `device` 命名。 |
| 监视器的 **概览** | **序列** 列出上次检查读取的每个磁盘：它的最新值、满足的条件以及未解决的事件或警报。 |
| **监视日志** | **已观察到** 列统计每次检查读取的序列数：每个磁盘一个。 |
| **事件** 和 **警报** | 每个磁盘一个，注明该磁盘的挂载点和设备。 |
| 主机的 **文件系统** | Collector 报告的所有磁盘，无论你的监视器监控什么。 |

每个条件都会针对每个磁盘分别检查：

- 某个磁盘的事件打开期间，打开它的条件不会再为该磁盘打开其他事件。满足该条件的另一个磁盘会打开自己的事件。
- 同时满足同一指标上两个条件（例如一个高于 98%、一个高于 90%）的磁盘只会得到一个事件，来自列表中靠前的那个条件。请把更严格的条件放在前面。不同指标上的条件会各自为该磁盘打开自己的事件。
- 某个磁盘不再满足打开其事件的条件时，该事件就会解决，无论其他磁盘情况如何。
- 监视器只有一个状态。把它改成其他状态（例如 **离线**）的条件，只要有一个磁盘满足就会设定状态。把监视器恢复到 **默认监视器状态** 的条件会等待满足过这类条件的磁盘，无论其他磁盘情况如何，要等它们每一个都满足后才匹配。因此，从 96% 降到 89% 的磁盘会让监视器保持 **离线**，直到它降到 81% 或以下，也就是 10% 的恢复余量；不过只要它不再高于 90%，它的事件就会解决。**序列** 会把该磁盘显示为 **保持状态**。不再上报的磁盘不再保持状态。

要只监视部分磁盘，请打开 **高级**，在 **选择指标** 下的查询中添加针对 `mountpoint` 的 **按属性过滤**：要监视的磁盘用 **是以下任一项**，要排除的磁盘用 **不是以下任一项**。保留 **分组依据**，并按 **文件系统** 显示的样子写出每个磁盘，例如 `C:` 或 `/var`。要彻底停止采集某个磁盘，让它也从主机的页面中消失，请在 Collector 的 `filesystem` 抓取器上设置 `include_mount_points` 或 `exclude_mount_points`（[主机指标](/docs/telemetry/host-otel-collector#主机指标)）。

## 故障排除

:::details 主机不在 主机 列表中
主机会根据 Collector 的数据自动注册，这需要 `host.name` 和主机的操作系统类型，两者都来自 Collector 的 `resourcedetection` 处理器。请检查 Collector 是否在运行，以及主机是否列在 **产品 → 基础设施 → 主机 → 所有主机** 下。[主机 OpenTelemetry Collector](/docs/telemetry/host-otel-collector) 介绍了相关配置。
:::

:::details CPU 或内存阈值从不触发
利用率指标是最大值为 `1.0` 的比率，所以手动输入的阈值 `80` 永远不会被越过：请使用 `0.8`，或者从会换算成百分比的模板开始。同时请按 `state` 过滤：CPU 用 `user` 和 `system`，内存用 `used`。所有状态的平均值会停留在 1 除以状态数附近。
:::

:::details 事件在错误的主机上触发
监视器用等于所选主机的 `resource.host.name` 来限定每个查询。报告相同 `host.name` 的多台主机会合并成一个序列，所以请为每台主机设置唯一的名称。
:::

:::details High Filesystem Usage 在一个总是满的挂载点上触发
只读的伪文件系统（例如 `/snap` 下 snap 的 `squashfs` 环回挂载，或 macOS 的 `devfs`）按设计就是 100% 已满，永远不会恢复。OneUptime 运行和提供的配置用 `exclude_fs_types` 把它们排除在外；你自己的配置，或在此之前创建的收集器配置，也需要同样的排除：请从 [主机指标](/docs/telemetry/host-otel-collector#主机指标) 复制。其他总是满的挂载点（例如已挂载的 `.dmg`）请用 `exclude_mount_points` 排除。
:::

:::details High Filesystem Usage 在有多个磁盘的主机上只显示一个序列
查询没有 **分组依据**。于是每次检查只读取最满的磁盘，一个事件代表所有磁盘：监视器的 **指标** 只绘制一条以查询命名的线，**监视日志** 中的 **已观察到** 列统计的是数据点而不是序列。在监视器的 **标准** 页面中点击 **编辑条件**，打开 **更多字段** 下的 **高级**，并把 **选择指标** 下查询的 **分组依据** 设为 `mountpoint` 和 `device`。在 **警报内容** 下重新选择该模板也会设置它，但会用模板的条件替换你的条件。下一次检查时，每个超过阈值的磁盘都会打开自己的事件，而为整个监视器打开的那个事件，如果其条件会自动解决事件，就会解决。
:::

## 后续步骤

:::cards
- [无需代理的主机](/docs/telemetry/hosts-agentless): 无需代理，通过探测器监控 Linux、Windows、SNMP 或裸金属 BMC 主机。
- [主机 OpenTelemetry Collector](/docs/telemetry/host-otel-collector): 安装并配置本监视器读取的 Collector。
- [服务器 / 虚拟机监控](/docs/monitor/server-monitor): 由代理推送数据的机器监视器。
- [指标监控](/docs/monitor/metrics-monitor): 跨主机和服务，对任何指标发出警报。
- [事件概览](/docs/incidents/index): 条件宣布事件之后会发生什么。
:::
