# 主机

用一条命令把 Linux、Windows 或 macOS 机器添加到 OneUptime。该命令在主机上安装 OpenTelemetry Collector，OneUptime 向收集器发送配置并保持其为最新：无需编写 `config.yaml`，也无需把它复制到每台主机或保持一致。要更改主机收集的内容，只需编辑一次收集器配置，它适用的每台主机都会在两分钟内收到更改。

:::cards
- [添加主机](#添加主机): 在 Linux、Windows 或 macOS 上运行一条命令。
- [查看哪些主机需要关注](#查看哪些主机需要关注): 先看已损坏的内容，再看每台主机的健康状况、CPU、内存和磁盘。
- [更改主机收集的内容](#更改主机收集的内容): 按系统和标签划分的收集器配置，保留每个版本。
- [检查主机的收集器](#检查主机的收集器): 它运行的配置、配置的版本，以及配置未能启动的原因。
- [配置可以做什么](#配置可以做什么): 读取主机，并且只发送到这个 OneUptime。
:::

## 工作原理

该命令从 OpenTelemetry Collector 的发布版本中安装两个程序，并用发布版本公布的 SHA-256 逐一校验：读取主机的收集器 `otelcol-contrib`，以及运行收集器、并让收集器保持使用 OneUptime 通过 OpAMP（OpenTelemetry Agent Management Protocol）发送的配置的 `opampsupervisor`。两者都以 `oneuptime-collector` 服务运行。

```mermaid title="一条命令之后，由 OneUptime 保持主机的配置"
flowchart TB
    command["主机上的<br/>安装命令"] --> supervisor["opampsupervisor"]
    supervisor -->|"每 2 分钟<br/>请求一次配置"| oneuptime["OneUptime"]
    oneuptime -->|"主机运行的<br/>配置"| supervisor
    supervisor --> collector["otelcol-contrib"]
    collector -->|"通过 HTTPS 的 OTLP"| oneuptime
```

监管程序大约每 2 分钟使用你的摄取密钥向 OneUptime 请求一次主机的配置，并报告主机运行的是哪个配置以及它是否已启动。监管程序首次连接时，主机就以机器名注册到 **主机** 中，随着指标和日志到达，它的页面会逐步填充。

每台主机运行一个配置，按以下顺序选出：

| 主机运行的配置 | 条件 |
| --- | --- |
| 在主机的 **收集器** 页面上为它选定的配置 | 有人选定了一个配置。 |
| **收集器配置** 中第一个适用于它的配置 | 配置面向主机的系统，并且如果配置指定了标签，主机带有其中之一时，该配置适用。 |
| 其系统的 OneUptime 默认配置 | 没有适用的配置。 |

OneUptime 默认配置在任何系统上都会读取 CPU、内存、磁盘、文件系统、网络和进程；在 Linux 上，如果主机有 journal 和 systemd 单元，还会读取它们；在 Windows 上读取 System、Application 和 Security 事件日志、主机上有的 Sysmon、Microsoft Defender 和 PowerShell 日志以及 Windows 服务；在 macOS 上读取 `/var/log` 中的安装日志和 Wi-Fi 日志。在域控制器上，它还会读取目录的事件日志和数值。它会排除按设计就是满的文件系统，例如 snap 软件包和 macOS 的 `/dev`，因此它们永远不会让 High Filesystem Usage 模板一直触发。它随 OneUptime 的发布版本更新，因此使用默认配置的主机会获得 OneUptime 对它的改进。

## 开始之前

- 一个摄取密钥。**添加主机** 会为你创建一个，你也可以选择在 **项目设置 → 遥测与 APM → 摄取密钥** 下创建的密钥。
- 主机上的管理员权限：在 Linux 和 macOS 上使用 `sudo`，在 Windows 上使用以管理员身份运行的 PowerShell。
- 使用 systemd 的 Linux、Windows 10 或 Windows Server 2019 及更高版本，或者运行在 Apple 芯片或 Intel 上的 macOS。
- 从主机到你的 OneUptime URL 的出站 HTTPS，可以直连，也可以通过代理。

## 添加主机

:::steps
### 打开添加主机

打开 **产品 → 基础设施 → 主机**，然后选择 **添加主机**。选择主机运行的系统：Linux、Windows 或 macOS。Kubernetes 集群的节点则由 [Kubernetes Agent](/docs/telemetry/kubernetes-agent) 监控。Android 自助终端、POS 机和手持设备使用 [Android 代理](/docs/telemetry/android-agent)。

### 选择摄取密钥

选择一个密钥，或在对话框中创建一个。下面的命令会填入它。

### 在主机上运行命令

从对话框复制命令，在主机上运行。大约需要一分钟。下面是相同的命令，示例部分会换成你的 OneUptime URL 和密钥：

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY
```
@tab Windows
```powershell
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; & ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Url 'https://oneuptime.com' -Key 'YOUR_INGESTION_KEY'
```
:::

每个 OneUptime 都提供自己的安装程序，因此自托管的 OneUptime 会提供其自身发布版本的安装程序：把两处的 `https://oneuptime.com` 都替换为你的 URL。

### 等待主机

对话框的最后一步会跟踪主机：在主机连接时以及第一批数据到达时（通常在一分钟内）提示你，并附上指向主机的链接。如果主机的收集器报告了问题，例如某个配置未能启动，这一步会说明问题所在，并附上指向主机 **收集器** 页面的链接。如果几分钟后主机仍未连接或未发送数据，这一步会说明需要检查什么，并给出在主机上读取收集器日志的命令。在列表中，它会显示为 **正在启动**，直到第一批指标到达，之后显示其健康状况，没有需要查看的内容时为 **健康**，其收集器为 **正在运行**。主机的 **拓扑** 页面将在其上运行的内容、调用它的内容以及它调用的内容绘制在一张地图上：请参阅 [拓扑](/docs/telemetry/topology#打开资源自己的地图)。
:::

## 什么算作主机

**主机** 列表显示的是通过机器上的收集器发送自身遥测数据的机器。其他遥测数据也会在 `host.name` 中指明一台机器，但从不会添加主机：

- Docker 或 Podman 主机的遥测数据，带有 `container.runtime`：它位于 **Docker** 或 **Podman** 下；
- Kubernetes 集群、节点或 Pod 的遥测数据，带有 `k8s.cluster.name`、`k8s.node.name` 或 `k8s.pod.name`：它位于 **Kubernetes** 下；
- 容器自身的遥测数据（带有 `container.id`）和应用程序的遥测数据（带有 `telemetry.sdk.name`）：它们位于该应用程序的服务下。

早期版本曾把其中一些机器添加为主机：Docker 和 Podman 主机、Kubernetes 节点和 Pod，以及直接向 OneUptime 导出数据的应用的每个 Pod 各一台主机，每次发布还会再多一台。升级已将它们归档，并在每台主机的信息流中写入一条说明原因的记录。升级保留了你自己添加的每台主机、由 OneUptime 管理收集器的每台主机，以及发送过主机自身读数的每台主机。已归档的主机位于 **主机** 列表的 **高级 → 已归档** 下，在那里 **取消归档** 可将其恢复。

## 查看哪些主机需要关注

**主机** 列表以 **需要关注** 开头：列出所有已损坏或需要查看的主机，最紧急的在前，每台都附有原因和一步打开其页面的入口。停止上报的主机会显示上次上报的时间。没有需要关注的内容时，不显示卡片。

在它下面，每台主机的 **状态** 用一个词说明其状况，下方附有原因；**CPU**、**内存** 和 **磁盘** 显示它最后一次报告的值：

| 状态 | 条件 |
| --- | --- |
| **健康** | 主机正在上报，且没有需要查看的内容。 |
| **性能下降** | 有需要查看的内容：文件系统或其 inode 使用超过 85%、内存使用超过 90%、交换空间使用超过 80%、15 分钟平均负载超过核心数的两倍、有失败的 systemd 单元，或有未能启动的收集器配置。 |
| **不健康** | 有严重问题：文件系统或其 inode 使用超过 95%，或内存使用超过 95%。 |
| **未上报** | 15 分钟内没有收到它的任何数据；如果探测器读取它的间隔超过 5 分钟，则是连续缺少两次读取。它最后的读数已不再可信，所以这一行不显示数字，而是显示上次上报的时间。 |
| **正在启动** | 它的收集器在最近十分钟内注册，第一批指标正在路上。此后仍未发送任何数据的主机显示 **暂无数据**。 |
| **正在上报** | 它在上报，但没有发送这些规则所判断的读数，例如收集器配置中没有 `hostmetrics` 的主机。 |

这些读数是主机的最后一次报告，OneUptime 大约每分钟将其保存到主机上，因此列表无需选择时间范围。主机需要查看时条形变为黄色，严重时变为红色。**CPU** 是所有核心的忙碌时间，超过 90% 时变为黄色，但永远不会变红：繁忙的 CPU 是在工作的主机，工作是否在排队要看平均负载。**磁盘** 是最满的文件系统，下方显示其挂载点，与 `df` 显示的 `Use%` 相同：不计入为 root 保留的空间。

主机的 **概览** 显示同样的内容：收集器状态旁边的健康状况、已运行时长，以及针对主机自身文件系统、内存、交换空间和负载、收集器和每个失败的 systemd 单元（会打开该单元的页面）的 **需要关注**。**主机警报** 列出 OneUptime 为主机[推荐的警报](/docs/monitor/host-monitor#现成的警报模板)，以及其中哪些正在监视这台主机，它的按钮会打开 **建议**，并选中其余警报。

主机的已运行时长来自 `system.uptime`，由 OneUptime 默认配置中的 `system` 抓取器发送。你自己的配置也需要这个抓取器：请参阅 [主机 OpenTelemetry Collector](/docs/telemetry/host-otel-collector)。

## 为主机添加标签

在命令中加上标签，主机从连接的那一刻起就带有这些标签：

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY --label env=production --label team=payments
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY --label env=production --label team=payments
```
@tab Windows
```powershell
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; & ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Url 'https://oneuptime.com' -Key 'YOUR_INGESTION_KEY' -Label 'env=production','team=payments'
```
:::

`env=production` 会成为标签 `env:production`。标签只会添加，不会被移除：用另一个标签再次运行命令，主机就会同时带有两个标签。你也可以在 **主机** 列表中或通过 **标签规则** 为主机添加标签。指定了标签的收集器配置只适用于带有其中之一的主机，因此同一条命令配上不同的标签，就能让每组主机使用各自的配置。

## 更改主机收集的内容

:::steps
### 创建收集器配置

打开 **产品 → 基础设施 → 主机 → 配置 → 收集器配置**，然后选择 **创建收集器配置**。为它指定名称、它面向的主机的系统，如果只想覆盖其中一部分主机，再指定它们的标签。它的配置从该系统的 OneUptime 默认配置开始。

### 编辑它的 config.yaml

在配置的页面上选择 **编辑配置**，修改 YAML 并保存。OneUptime 会先检查它，对无法发送的配置予以拒绝并说明原因：参见 [配置可以做什么](#配置可以做什么)。在 Linux 配置中，请保留 `journald` 接收器的 `operators`：它们把每一行 journal 日志归入其 systemd 单元，失败单元的页面据此说明它失败的原因。没有它们的配置可以从 Linux 默认配置的 **查看配置** 中复制。

### 查看它送达主机

每次保存的更改都是一个新版本，它适用的主机会在两分钟内收到。配置的 **主机** 选项卡会显示每台主机、其收集器的状态以及它运行的版本。
:::

主机运行列表中第一个适用于它的配置：在 **收集器配置** 中拖动行即可更改顺序。把范围最窄的配置放在前面，例如面向 `env:production` Web 服务器的配置，把范围宽的配置放在后面，例如面向所有 Linux 主机的配置。每一行都会显示有多少台主机运行该配置，以及它在其中多少台主机上失败。列表下方的 **OneUptime 默认配置** 卡片显示没有适用配置时主机运行的内容，以及有多少台主机在运行它。要为某个系统更改它，请在其默认配置上选择 **查看配置**，然后选择 **以此为基础创建配置**。

OneUptime 的 Windows 默认配置只从 Security 事件日志读取[安全事件](/docs/telemetry/security-events)读取的事件：登录和注销、启动的进程、对账户、组、服务、计划任务和审核策略的更改，以及日志被清除。对于域控制器，它还读取对组策略、信任关系和密码策略的更改、域密码哈希的复制，以及可被破解的 RC4 Kerberos 票据。网络登录、服务登录以及其他所有 Kerberos 票据占域控制器或文件服务器日志的大部分，它们留在主机上。要发送整个日志，请从 Windows 默认配置创建一个配置，并在其 `windows_event_log/security` 接收器中用 `channel: Security` 代替 `query` 和 `operators`：接收器只接受通道或查询之一，不能两者都设。

对于域控制器，OneUptime 的 Windows 默认配置还会发送 Directory Service、DFS Replication 和 DNS Server 事件日志中的错误和警告，每条的日志和事件 ID 位于属性 `winlog.channel` 和 `winlog.event_id` 中；还会发送目录的五个数值：LDAP 会话数、每秒绑定数和搜索数、最近一次成功绑定所用的时间，以及等待中的复制操作数。其他 Windows 主机会发送这三个日志中自己有的日志，例如 DNS 服务器的日志。一个都没有的主机不会多发送任何内容，其收集器的日志会在启动时指出缺少哪些。自己创建的收集器配置保持不变：要把它们加进去，请从 Windows 默认配置的 **查看配置** 中复制这四个接收器，并在配置的管道中写上它们的名称。[Active Directory](/docs/telemetry/active-directory) 指南会把它们变成仪表板、警报和安全规则。

### 版本与恢复

配置的 **版本** 选项卡保留每次保存的更改，最新的在前，并记录保存者和保存时间。选择 **查看** 阅读某个版本，选择 **恢复** 把它再次发送到主机：它会另存为一个新版本，并注明恢复的是哪个版本，因此列表始终能说明每台主机收到了什么。

### 为单台主机选择配置

在主机的 **收集器** 页面上选择 **更改配置**，然后只为这台主机选择一个配置。可选的配置包括面向该主机系统的配置和面向任意系统的配置。选择“自动”即可让主机重新按列表选择。所选配置被删除的主机会自动回到按列表选择。

### 配置无法启动时

监管程序在切换到新配置之前会先用收集器检查它，如果新配置无法启动，就回到最后一个正常工作的配置。主机在此期间一直在发送数据。主机的 **收集器** 页面会显示 **配置失败** 以及收集器给出的原因，例如收集器无权读取的日志文件，并且在配置更改之前，OneUptime 不会再次向该主机发送该配置。在主机上修复原因后，选择 **重试** 再发送一次。

## 配置可以做什么

OneUptime 发送的配置会在它适用的每台主机上运行，因此 OneUptime 每次保存时都会检查它，并拒绝违反规则的配置：

| 规则 | 原因 |
| --- | --- |
| 只能使用 OneUptime 列表中的 receivers、processors、exporters、extensions 和 connectors | 它读取主机和主机上的服务。运行程序或读取云或集群凭据的组件不在列表中。 |
| 数据只能通过 exporter `otlp_http` 离开主机，发往 `${env:ONEUPTIME_URL}/otlp`，并带上请求头 `x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}` | 每台主机都用安装时的密钥发送到这个 OneUptime。没有任何配置包含密钥。 |
| `${env:NAME}` 是它唯一可以使用的 `${...}` | `${file:...}` 或 `${https:...}` 会在每台主机上被读取，并可能被转发出去。 |
| 不允许运行程序或发送所读取文件的设置，例如 journald 的 `journalctl_path` | 配置只能读取主机，不能做更多事情。 |

尽管如此，配置仍可能是主机无法运行的配置，例如面向其他系统的 receiver，或者主机上不存在的日志文件。每台主机上的收集器会在切换前检查这一点，详见 [配置无法启动时](#配置无法启动时)。

## 检查主机的收集器

打开主机及其 **收集器** 页面。该页面显示收集器的状况、它运行的配置和 **为什么是此配置**、它运行的版本、它的 **最后报告** 和 **收集器版本**。**在主机上** 下列出了从主机上的 shell 检查它的命令：服务是否在运行、它的日志以及重启。

:::tabs
@tab Linux
```bash
sudo systemctl status oneuptime-collector
sudo journalctl -u oneuptime-collector -n 50
sudo systemctl restart oneuptime-collector
```
@tab macOS
```bash
sudo launchctl print system/com.oneuptime.collector
sudo tail -n 50 /usr/local/oneuptime-collector/log/collector.log
sudo launchctl kickstart -k system/com.oneuptime.collector
```
@tab Windows
```powershell
Get-Service oneuptime-collector
Get-WinEvent -FilterHashtable @{ LogName = 'Application'; ProviderName = 'oneuptime-collector' } -MaxEvents 50 | Format-List TimeCreated, Message
Restart-Service oneuptime-collector
```
:::

在 Linux 上，收集器以无特权用户 `oneuptime-collector` 运行，并属于 `systemd-journal` 和 `adm` 组，以便读取 journal 和 `/var/log` 中的日志。在 macOS 上，它像 launchd 守护进程一样以 root 运行；在 Windows 上以 LocalSystem 运行，以便读取每个事件日志和 Windows 服务。

## 手动设置的主机

按照 [主机 OpenTelemetry Collector](/docs/telemetry/host-otel-collector) 指南自行安装收集器的主机会继续照常上报，OneUptime 不会向其发送配置。要把它交给 OneUptime 管理，请打开该主机的 **收集器** 页面：那里的命令带有 `--replace-existing`，它会停止并禁用手动安装的收集器（`otelcol-contrib` 服务），这样主机就不会重复上报。主机会保留其名称、历史记录和标签。

## 安装选项

再次运行命令即可更改其中任何一项，或升级到更新的发布版本：它会替换之前安装的内容，并让主机在 OneUptime 中保持原样。

| Linux 和 macOS | Windows | 作用 |
| --- | --- | --- |
| `--url URL` | `-Url URL` | OneUptime 的地址。 |
| `--key KEY` | `-Key KEY` | 你项目的遥测摄取密钥。 |
| `--host-name NAME` | `-HostName NAME` | 这台机器是 OneUptime 中的哪台主机，用该主机的 **主机名 (host.name)** 指定，与机器自己的名称无关。主机自己的 **收集器** 页面上的命令已带有此选项。 |
| `--label KEY=VALUE` | `-Label KEY=VALUE` | 为主机添加标签。多个标签请重复该选项；在 Windows 上用逗号列出。 |
| `--env NAME=VALUE` | `-EnvVar NAME=VALUE` | 为读取 `${env:NAME}` 的配置向收集器提供环境变量。 |
| `--version VERSION` | `-Version VERSION` | 要安装的收集器发布版本，默认为 0.167.0。 |
| `--download-url URL` | `-DownloadUrl URL` | 从与 GitHub 目录结构相同的镜像下载发布版本。 |
| `--proxy URL` | `-Proxy URL` | 让下载和收集器的所有流量都通过 HTTP 代理。 |
| `--memory-limit MIB` | `-MemoryLimit MIB` | 收集器最多可使用的内存，单位为 MiB：默认 1024，至少 512，设为 0 则不限制。在 Linux 上，收集器超出它时会被重启。 |
| `--replace-existing` | `-ReplaceExisting` | 停止并禁用手动安装的收集器。 |
| `--uninstall` | `-Uninstall` | 删除收集器以及命令安装的所有内容。 |

## 卸载

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --uninstall
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --uninstall
```
@tab Windows
```powershell
& ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Uninstall
```
:::

主机会连同其历史记录保留在 OneUptime 中：在 **主机** 列表中归档或删除它。

## 故障排除

:::details 命令提示 OneUptime 拒绝了密钥
HTTP `401`：密钥错误、已过期或已被删除。HTTP `422`：密钥已禁用、是浏览器密钥，或已绑定到单个服务。在 **添加主机** 中选择一个已启用的服务器密钥，然后再次运行命令：它会替换主机上的密钥。
:::

:::details 命令提示找不到 OneUptime
HTTP `404`：收集器请求配置的地址（你的 OneUptime URL 加上 `/telemetry/opamp/v1`）没有到达 OneUptime。请检查 `--url`（在 Windows 上为 `-Url`）是否就是你打开 OneUptime 时使用的地址，并且后面没有附加任何内容。如果 OneUptime 前面有你自己的代理或负载均衡器，请让它像转发 `/otlp` 一样把 `/telemetry/opamp/v1` 也转发给 OneUptime。收集器每 30 秒会再请求一次，因此地址一旦可用，主机就会连接上。
:::

:::details 主机没有出现
检查主机能否通过 HTTPS 访问你的 OneUptime URL，然后用 [检查主机的收集器](#检查主机的收集器) 中对应系统的命令查看收集器的日志。
:::

:::details 主机已连接，但没有数据到达
收集器通过你的 OneUptime URL 加上 `/telemetry/opamp/v1` 进行连接，但会把数据发送到你的 OneUptime URL 加上 `/otlp`。如果主机和 OneUptime 之间有代理、防火墙或负载均衡器，请让它也放行 `/otlp`。收集器的日志会说明它未能发送的内容：请参阅 [检查主机的收集器](#检查主机的收集器)。
:::

:::details 主机报告其配置失败
主机的 **收集器** 页面会显示配置未能启动的原因。主机会继续运行最后一个正常工作的配置，并在配置更改或你选择 **重试** 时再次收到失败的配置。
:::

:::details 主机显示“未上报”
OneUptime 已超过 15 分钟没有收到主机监管程序的消息。请检查 `oneuptime-collector` 服务是否在运行，以及主机是否仍能访问 OneUptime。
:::

:::details 主机的 CPU、内存或磁盘显示一条短横线
OneUptime 宁可不显示数字，也不显示旧数字：主机处于 **未上报** 状态，或者它的收集器没有发送 `hostmetrics`。你自己配置的收集器需要带有 `cpu`、`memory` 和 `filesystem` 抓取器的 `hostmetrics` 接收器，如 [主机 OpenTelemetry Collector](/docs/telemetry/host-otel-collector) 所示。
:::

## 后续步骤

:::cards
- [无需代理的主机](/docs/telemetry/hosts-agentless): 无需安装代理，通过探测器监控 Linux、Windows、SNMP 或裸金属 BMC 主机。
- [主机 OpenTelemetry Collector](/docs/telemetry/host-otel-collector): 改为自行安装收集器并编写其配置。
- [主机监视器](/docs/monitor/host-monitor): 根据主机上报的内容发出警报。
- [摄取密钥](/docs/telemetry/ingestion-keys): 创建、限定和轮换主机发送时使用的密钥。
- [Kubernetes Agent](/docs/telemetry/kubernetes-agent): 监控集群的节点和工作负载。
- [Android 代理](/docs/telemetry/android-agent): 通过设备管理器监控 Android 自助终端、POS 机和手持设备。
:::
