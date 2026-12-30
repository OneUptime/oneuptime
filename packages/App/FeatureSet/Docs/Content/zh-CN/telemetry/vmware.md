# VMware 代理

OneUptime VMware 代理监控 VMware vSphere：vCenter Server、ESXi 主机、虚拟机、数据存储、集群、资源池和 vSAN。它是一个标准的 OpenTelemetry Collector，其 [`vcenter` 接收器](https://github.com/open-telemetry/opentelemetry-collector-contrib/tree/main/receiver/vcenterreceiver) 使用只读用户读取 vSphere API，为每个指标打上你的 vCenter 名称，并发送到 OneUptime：vCenter 上无需插件，VM 内部也无需安装任何东西。[VMware 监控](/docs/monitor/vmware-monitor) 会根据收到的数据发出警报。

:::cards
- [安装代理](#安装代理): 先创建只读用户，然后使用安装脚本、Docker Compose 或 systemd。
- [代理收集的内容](#代理采集的内容): 每个 vSphere 对象、它的身份和它的指标。
- [AI 代理](#ai-代理): 让 OneUptime AI 在调查时读取 vCenter。
- [故障排查](#故障排查): 一个诊断脚本，以及常见问题。
:::

## 工作原理

一个代理监控一个 vSphere 端点：一个 **vCenter Server**，涵盖它管理的每个数据中心、集群和主机；或者一台不受任何 vCenter 管理的 **独立 ESXi 主机**。每个 vCenter 运行一个代理。Collector 每次收集时遍历一次整个清单（默认每 2 分钟一次），并为每个对象发送一个资源。同一个 Compose 文件还会在旁边运行供 OneUptime AI 使用的 VMware AI 代理。不想运行 Docker？同一个 Collector 使用同样的配置，也可以作为 systemd 服务运行在任何 Linux 机器上。

```mermaid title="从 vSphere 到 OneUptime"
flowchart TB
    vsphere["vCenter Server<br/>或 ESXi 主机"]
    collector["Collector，<br/>vcenter 接收器"] -->|"每 2 分钟<br/>读取一次清单"| vsphere
    collector -->|"OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"调查事件<br/>或警报"| ai["VMware AI 代理"]
    ai -->|"只读的<br/>govc 命令"| vsphere
```

vCenter 会随其第一批数据，以代理作为 `vmware.vcenter.name` 打到每个指标上的名称自行注册。若要完全不运行代理来监控 vCenter，请参见 [无需代理的 VMware](/docs/telemetry/vmware-agentless)：你的某个探测器会用只读帐户收集相同的数据。

## 开始之前

- Docker Engine 20.10 或更高版本，带 Docker Compose v2 插件；或者，若不使用 Docker 安装，则需要一台装有 systemd 235 或更高版本的 Linux 机器（x86_64 或 arm64）。无论哪种方式，该机器都必须能通过 HTTPS（TCP 443）访问 vCenter。
- vCenter Server 或 ESXi 7.0 或更高版本：接收器支持 vSphere 7 和 8。
- 一个能创建 vSphere 用户并在顶层 vCenter 对象上为其授予角色的帐户。
- 一个摄取密钥。在 **项目设置 → 遥测与 APM → 摄取密钥** 下创建一个并复制其值。

### 在哪里运行代理

代理通过 HTTPS 与 vCenter 通信，因此不必运行在它附近；理想情况下，它既不应运行在 vCenter Server Appliance 上，也不应运行在它所监控集群中的 VM 里：一旦该集群宕机，你的监控也会随之宕机。独立硬件上的一台小型管理 VM、一台监控主机，或任何运行 Docker（或者在不用 Docker 时，任何带 systemd 的 Linux 机器）并能通过 TCP 443 访问 vCenter 的机器，都是合适的位置。可选的 syslog 监听器还要求 ESXi 主机能通过 syslog 端口访问代理（参见 [发送 ESXi syslog](#可选-发送-esxi-syslog)）。

## 安装代理

:::steps
### 创建只读 vSphere 用户

代理只做读取：清单、性能计数器和 vSAN 统计信息。请给它一个专用帐户，并使用内置的 **Read-Only** 角色，而不是管理员。

:::tabs
@tab vSphere Client
1. 创建帐户：打开 _Menu → Administration → Single Sign On → Users and Groups_，选择 `vsphere.local` 域（或你的身份源），单击 **Add**，将用户命名为 `oneuptime` 并设置密码。该用户就是 `oneuptime@vsphere.local`。
2. 授予角色：在 _Hosts and Clusters_ 清单中选择顶层的 **vCenter Server** 对象，打开 **Permissions** 选项卡，单击 **Add**，选择该用户，将角色设为 **Read-Only**，并勾选 **Propagate to children**。
@tab govc
在具有管理员凭据的机器上：

```bash
govc sso.user.create -p 'a-strong-password' -R ReadOnly oneuptime
govc permissions.set -principal oneuptime@vsphere.local -role ReadOnly -propagate=true /
```
@tab PowerCLI
在以管理员身份连接到 vCenter 的会话中：

```powershell
New-SsoPersonUser -UserName oneuptime -Password 'a-strong-password'
New-VIPermission -Entity (Get-Folder -NoRecursion) -Principal 'VSPHERE.LOCAL\oneuptime' -Role ReadOnly -Propagate:$true
```
@tab ESXi Host Client
对于独立 ESXi 主机（没有 vCenter），在 _Host → Manage → Security & Users → Users_ 下创建用户，并在 _Host → Manage → Security & Users → Permissions_ 下为其授予 Read-Only 角色。或者在主机的 shell 中运行 `esxcli system account add`，然后运行 `esxcli system permission set --id oneuptime --role ReadOnly`。
:::

> [!IMPORTANT]
> 传播是人们容易遗漏的部分。接收器会遍历数据中心、集群、主机、VM、数据存储和资源池，用户看不到的每个对象都会被静默忽略。在 vCenter 对象上授予但未启用传播的 Read-Only 角色，只会得到一个空清单和一个全是零的仪表板。

### 安装并启动代理

每个 OneUptime 都提供其自身发布版本的代理安装脚本和文件：下面的命令从 `https://oneuptime.com` 下载它们，因此在自托管的 OneUptime 上请把这个地址替换为你的 URL。安装脚本会先保存为 `install.sh`，方便你在运行前先阅读它。

:::tabs
@tab install.sh
下载安装脚本，并在将要托管代理的机器上运行它：

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent -o install.sh
bash install.sh
```

脚本会询问你的 OneUptime URL、摄取密钥、vCenter 名称、vCenter 端点和只读凭据（读取密码时不回显），以及 AI 代理是否可以应用修复（如果可以，还会询问它专用的 vSphere 用户以及它绝不能更改的 VM）。它安装到 `/opt/oneuptime-vmware-agent`，写入一个 `0600` 权限的 `.env` 文件，并用 Docker Compose 启动代理。它会按你输入的原样为 Docker Compose 给每个值加上引号，因此包含 `$`、`#`、空格或引号的密码也能按输入的原样工作。再次运行脚本会复用现有 `.env` 中的所有内容，不会再次询问，这就是 [升级代理](#升级代理) 的方式。
@tab Docker Compose
从你的 OneUptime 下载 `docker-compose.yml` 和 `otel-collector-config.yaml` 到一个新文件夹中：

```bash
mkdir oneuptime-vmware-agent && cd oneuptime-vmware-agent
curl -fsSLO https://oneuptime.com/install/vmware-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
```

在它们旁边创建一个 `.env` 文件。它保存着密码，因此请用 `chmod 600 .env` 保持其私密：

```bash title=".env"
ONEUPTIME_URL=YOUR_ONEUPTIME_URL
ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
VMWARE_VCENTER_NAME=my-vcenter
VCENTER_ENDPOINT=https://vcsa.example.com
VCENTER_USERNAME=oneuptime@vsphere.local
VCENTER_PASSWORD=a-strong-password
VCENTER_INSECURE_SKIP_VERIFY=true
VCENTER_COLLECTION_INTERVAL=2m
VMWARE_AGENT_CONTAINER_NAME=oneuptime-vmware-agent
VMWARE_AI_AGENT_CONTAINER_NAME=oneuptime-vmware-ai-agent
```

包含 `$`、`#`、空格或引号的密码要放在单引号中（参见 [vCenter 拒绝登录](#故障排查)）。启动代理：

```bash
docker compose up -d
```
@tab systemd
代理不需要 Docker：它就是一个 OpenTelemetry Collector 二进制文件和一个配置文件。在装有 systemd 235 或更高版本的 Linux 机器（x86_64 或 arm64；Ubuntu 18.04、Debian 10、RHEL 8 或更新版本）上，将代理固定的 `otelcol-contrib` 版本与同一个 `otel-collector-config.yaml` 一起作为 systemd 服务运行。代理为此提供的单元 [`oneuptime-vmware-agent-native.service`](https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service) 会以一个临时的非特权用户运行 Collector，不带任何 capabilities，也没有任何可写入的位置。

下载 Collector、配置和单元，并将它们安装到 `/opt/oneuptime-vmware-agent`：

```bash
cd "$(mktemp -d)"
VERSION=0.167.0   # the collector release the agent pins
ARCH=$(uname -m | sed 's/x86_64/amd64/;s/aarch64/arm64/')
curl -fL -o otelcol-contrib.tar.gz \
  https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v${VERSION}/otelcol-contrib_${VERSION}_linux_${ARCH}.tar.gz
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
curl -fsSL -o oneuptime-vmware-agent.service \
  https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service

sudo install -d -m 0755 /opt/oneuptime-vmware-agent
sudo tar --no-same-owner --preserve-permissions -xzf otelcol-contrib.tar.gz -C /opt/oneuptime-vmware-agent otelcol-contrib
sudo install -m 0644 otel-collector-config.yaml /opt/oneuptime-vmware-agent/otel-collector-config.yaml
sudo install -m 0644 oneuptime-vmware-agent.service /etc/systemd/system/oneuptime-vmware-agent.service
```

设置写在 `/opt/oneuptime-vmware-agent/.env` 中：与 Docker 安装的 `.env` 相同的变量。它保存着密码，因此在打开之前，请让它只有 root 可读：

```bash
sudo touch /opt/oneuptime-vmware-agent/.env
sudo chmod 600 /opt/oneuptime-vmware-agent/.env
sudoedit /opt/oneuptime-vmware-agent/.env
```

在其中写入以下内容：

```bash
ONEUPTIME_URL=YOUR_ONEUPTIME_URL
ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
VMWARE_VCENTER_NAME=my-vcenter
VCENTER_ENDPOINT=https://vcsa.example.com
VCENTER_USERNAME="oneuptime@vsphere.local"
VCENTER_PASSWORD="a-strong-password"
VCENTER_INSECURE_SKIP_VERIFY=true
VCENTER_COLLECTION_INTERVAL=2m
```

读取这个文件的是 systemd，而不是 shell：把用户名和密码放在双引号中，每个 `\` 写作 `\\`，每个 `"` 写作 `\"`（`DOMAIN\user` 写作 `"DOMAIN\\user"`），而 `$`、`#`、`'` 和空格按原样写入。这是所有 systemd 版本都以相同方式读取的形式；较旧的版本（例如 RHEL 8 的版本）即使在单引号内也会丢掉反斜杠。然后启动代理，并让它在每次开机时启动：

```bash
sudo systemctl daemon-reload
sudo systemctl enable oneuptime-vmware-agent
sudo systemctl restart oneuptime-vmware-agent
```

这种安装只运行 Collector：[AI 代理](#ai-代理) 仅以容器镜像形式提供。每个 vCenter 运行一个代理：如果你要从 Docker 安装迁移过来，请先在那里运行 `docker compose down`，否则每个指标都会到达两次。
:::

### 验证安装

检查代理是否在运行，并阅读 Collector 的日志：

```bash
docker compose ps
docker logs -f oneuptime-vmware-agent
```

用 systemd 安装的？请改为检查服务及其日志：

```bash
systemctl status oneuptime-vmware-agent --no-pager
sudo journalctl -u oneuptime-vmware-agent -f
```

Collector 启动后，其日志中应出现这一行：

```text
Everything is ready. Begin running and processing data.
```

### 在 OneUptime 中找到 vCenter

在第一次完整的清单遍历完成之前不会发送任何数据，因此请等待一个收集间隔（默认 2 分钟）。然后打开 **产品 → 基础设施 → VMware → 所有 vCenter**：vCenter 就在那里，带有它的数据中心、集群、ESXi 主机、虚拟机、数据存储和资源池。它的 **拓扑** 页面将这一切绘制在一张地图上，并标出需要关注的内容：请参阅 [拓扑](/docs/telemetry/topology#打开资源自己的地图)。在 **资产清单** 中，每个 VM、ESXi 主机、集群和数据存储都是一个条目，名称与 vCenter 中的名称一致，名称下方显示它所在的位置：VM 显示其主机和集群，主机显示其集群和数据中心。
:::

## 环境变量

Docker Compose 从 `.env`（位于 `docker-compose.yml` 旁边）中读取这些变量；systemd 安装从 `/opt/oneuptime-vmware-agent/.env` 中读取它们，其单元提供相同的默认值。

| 变量 | 必需 | 说明 |
| --- | --- | --- |
| `ONEUPTIME_URL` | 是 | 你的 OneUptime URL，例如 `https://oneuptime.com` 或你的自托管实例。如果实例只支持 HTTP，请使用 `http://` 及其端口。 |
| `ONEUPTIME_INGESTION_KEY` | 是 | 来自 **项目设置 → 遥测与 APM → 摄取密钥** 的摄取密钥。 |
| `VMWARE_VCENTER_NAME` | 否 | vCenter 在 OneUptime 中的名称，作为 `vmware.vcenter.name` 资源属性打到每个指标上。请保持不变：之后更改它会注册另一个 vCenter。默认为 `vmware-vcenter`。 |
| `VCENTER_ENDPOINT` | 是 | vCenter Server 或独立 ESXi 主机的协议和主机，**不带** `/sdk`，例如 `https://vcsa.example.com`。 |
| `VCENTER_USERNAME` | 是 | 具有 Read-Only 角色的 vSphere 用户，例如 `oneuptime@vsphere.local`（对于 Active Directory 身份源则为 `DOMAIN\user`）。 |
| `VCENTER_PASSWORD` | 是 | 该用户的密码。如果其中包含 `$`、`#`、空格或引号，在 Docker 安装的 `.env` 中要用单引号括起来（`install.sh` 会替你完成），在 systemd 安装的文件中则用双引号括起来（参见 [故障排除](#故障排查)）。 |
| `VCENTER_INSECURE_SKIP_VERIFY` | 否 | `true` 接受 vCenter 默认的自签名（VMCA）证书；`false` 保持 TLS 验证开启。默认为 `false`。 |
| `VCENTER_COLLECTION_INTERVAL` | 否 | 读取整个清单的频率。对于非常大的 vCenter，请调高到 `5m` 或 `10m`。默认为 `2m`。 |
| `VMWARE_AGENT_CONTAINER_NAME` | 否 | Collector 的容器名称。默认为 `oneuptime-vmware-agent`。同一台机器上第二个 vCenter 的代理需要自己的容器名称：参见 [监控多个 vCenter](#监控多个-vcenter)。除非你自行设置，否则安装脚本会按新代理的文件夹为其容器命名，并在你再次运行脚本时保留这些名称。 |
| `VMWARE_AI_AGENT_CONTAINER_NAME` | 否 | AI 代理的容器名称。默认为 `oneuptime-vmware-ai-agent`，第二个代理则默认使用与其 Collector 名称并列的名称，例如 `oneuptime-vmware-ai-agent-vcenter2`。 |

AI 代理自己的设置见 [AI 代理](#ai-代理)。

## 代理采集的内容

每隔 `VCENTER_COLLECTION_INTERVAL`，接收器会遍历整个 vSphere 清单，并为每个对象发送一个 OpenTelemetry 资源。每个对象的身份都在它的 **资源属性** 中——`vcenter.datacenter.name`、`vcenter.cluster.name`、`vcenter.host.name`、`vcenter.vm.name` / `vcenter.vm.id`、`vcenter.datastore.name`、`vcenter.resource_pool.name` / `vcenter.resource_pool.inventory_path`——代理还会在此之上添加 `vmware.vcenter.name`，因此 OneUptime 会把所有内容归到你的 vCenter 之下：

| vSphere 对象 | 身份（资源属性） | 指标 |
| --- | --- | --- |
| 数据中心 | `vcenter.datacenter.name` | `vcenter.datacenter.cluster.count`、`vcenter.datacenter.host.count`、`vcenter.datacenter.vm.count`、`vcenter.datacenter.datastore.count`、`vcenter.datacenter.disk.space`、`vcenter.datacenter.cpu.limit`、`vcenter.datacenter.memory.limit` |
| 集群 | + `vcenter.cluster.name` | `vcenter.cluster.cpu.effective`、`vcenter.cluster.cpu.limit`、`vcenter.cluster.memory.effective`、`vcenter.cluster.memory.limit`、`vcenter.cluster.host.count`、`vcenter.cluster.vm.count`、`vcenter.cluster.vm_template.count`、`vcenter.cluster.vsan.*`（吞吐量、操作、延迟、拥塞） |
| ESXi 主机 | + `vcenter.host.name`（主机在集群中时还有 `vcenter.cluster.name`） | `vcenter.host.cpu.usage` / `.capacity` / `.utilization` / `.reserved`、`vcenter.host.memory.usage` / `.utilization` / `.capacity`、`vcenter.host.disk.latency.avg` / `.latency.max` / `.throughput`、`vcenter.host.network.usage` / `.throughput` / `.packet.rate` / `.packet.drop.rate` / `.packet.error.rate`、`vcenter.host.vsan.*`、`vcenter.host.alarm.count` |
| 虚拟机 | + `vcenter.host.name`、`vcenter.vm.name`、`vcenter.vm.id`（实例 UUID）；`vcenter.resource_pool.*` 或 `vcenter.virtual_app.*` | `vcenter.vm.disk.usage`、`vcenter.vm.disk.utilization`、`vcenter.vm.memory.usage` / `.utilization` / `.ballooned` / `.swapped` / `.swapped_ssd`；仅限已开机的 VM：`vcenter.vm.cpu.usage`、`vcenter.vm.cpu.readiness`、`vcenter.vm.cpu.utilization`、`vcenter.vm.disk.latency.avg` / `.latency.max` / `.throughput`、`vcenter.vm.network.*`、`vcenter.vm.vsan.*` |
| VM 模板 | `vcenter.vm_template.name`、`vcenter.vm_template.id` | 仅 `vcenter.vm.disk.usage` |
| 数据存储 | + `vcenter.datastore.name` | `vcenter.datastore.disk.usage`、`vcenter.datastore.disk.utilization`、`vcenter.datastore.alarm.count` |
| 资源池 | + `vcenter.resource_pool.name`、`vcenter.resource_pool.inventory_path` | `vcenter.resource_pool.cpu.usage` / `.cpu.shares`、`vcenter.resource_pool.memory.usage` / `.memory.shares` / `.memory.ballooned` / `.memory.swapped` / `.memory.granted` |

计数和容量类指标会按 **数据点属性** 展开，而这正是你在监控条件中用来筛选和分组的依据：

| 属性 | 取值 | 所在指标 |
| --- | --- | --- |
| `direction` | 磁盘为 `read` / `write`，网络为 `transmitted` / `received` | 磁盘延迟和吞吐量、网络吞吐量和数据包速率 |
| `disk_state` | `available` / `used` | `vcenter.datastore.disk.usage`、`vcenter.vm.disk.usage`、`vcenter.datacenter.disk.space` |
| `status` | `red` / `yellow` / `green` / `gray`（对象在 vSphere 中的总体状态） | `vcenter.datacenter.cluster.count` / `.host.count` / `.vm.count` |
| `vcenter.alarm.state` | `red` / `yellow` | `vcenter.host.alarm.count`、`vcenter.datastore.alarm.count` |
| `power_state` | 主机：`on` / `off` / `standby` / `unknown`；VM：`on` / `off` / `suspended` / `unknown` | `vcenter.datacenter.host.count` / `.vm.count`、`vcenter.cluster.vm.count` |
| `effective` | `true` / `false`（以字符串存储） | `vcenter.cluster.host.count` |
| `object` | 网卡、磁盘或 vCPU 实例（例如 `vmnic0`） | 主机和 VM 按设备划分的磁盘和网络序列 |
| `cpu_reservation_type` | `total` / `used` | `vcenter.host.cpu.reserved` |
| `type` | 内存：`guest` / `host` / `overhead`、`private` / `shared`；vSAN：`read` / `write` / `unmap` | 资源池内存序列、vSAN 延迟和操作 |

单位是接收器自己的 OTLP 单位，由 OneUptime 换算后显示：CPU 使用量和容量为 `MHz`，利用率和 CPU 就绪为 `%`，主机、VM 和资源池的内存为 `MiBy`，集群和数据中心的内存以及所有磁盘空间为 `By`，主机和 VM 的磁盘延迟为 `ms`，vSAN 延迟为 `us`（微秒）。在监控条件中，身份属性要加上 `resource.` 前缀（`resource.vcenter.host.name`、`resource.vmware.vcenter.name`），而数据点属性保持原样（`disk_state`、`power_state`、`status`）。

OneUptime 还会根据接收器发送的数据，写入它用来判断每个 VM 和资源池的交换速率：`oneuptime.vmware.vm.memory.swap_out.rate` / `.swap_in.rate` 和 `oneuptime.vmware.resource_pool.memory.swap_out.rate` / `.swap_in.rate`。请参阅 [已换出的内存不等于正在交换](#已换出的内存不等于正在交换)。

`vcenter.host.memory.capacity`、`vcenter.host.alarm.count` 和 `vcenter.datastore.alarm.count` 在上游默认关闭；随附的配置将它们打开。OneUptime 计算主机内存利用率时要除以第一个，另外两个说明哪些主机和数据存储在 vCenter 中有警报：它们随代理的 0.167.2 版本加入，更早的代理只告诉 OneUptime 数据中心里有多少台主机存在问题。`otel-collector-config.yaml` 中的一条注释列出了其他可选指标（`vcenter.vm.cpu.time`、`vcenter.vm.memory.granted`、`vcenter.host.memory.active`、`vcenter.host.memory.ballooned`、`vcenter.host.memory.granted`、`vcenter.vm.network.broadcast.packet.rate`、`vcenter.vm.network.multicast.packet.rate`）：可以用同样的方式打开其中任何一个。

### VM 电源状态

接收器不会发送 VM 的电源状态指标。它 **只为已开机的 VM** 发送 `vcenter.vm.cpu.*`，因此 OneUptime 会根据每次收集中到达的内容推断状态：报告了 CPU 指标的 VM 为 **Powered on**；只报告了内存和磁盘使用量的 VM 为 **已关机**（或已挂起：vSphere 在这里不区分两者）。VM 模板没有电源状态。这种推断 **一次读取一整次收集**，所以导出器随附的 `sending_queue.batch` 设置了很大的 `min_size`，并且有意设置了 `max_size: 0`（无上限）：一次收集如果被拆分到两次导出中，就会把清单计数清零并把 VM“关机”。请保持随附的 batch 设置不变。

## OneUptime 中的 vCenter

![vCenter 概览，显示数据中心、集群、ESXi 主机、虚拟机和数据存储的数量，以及主机 CPU、主机内存、数据存储使用量和 VM CPU 就绪](/docs/static/images/VMwareVCenterOverview.png)

**概览** 页面首先回答“这个 vCenter 是否健康”。它的标题区显示数据是否在到达，以及 vCenter 的状况：**健康**；有需要查看的问题时为 **性能下降**；有需要立即有人处理的问题时为 **不健康**；vCenter 断开连接期间则为 **健康状况未知**，因为它的最后一次报告已不再反映实际情况。它的标签统计数据中心、集群、vCenter 能连接到的 ESXi 主机占全部主机的数量、已开机的 VM 占全部 VM 的数量、模板和数据存储，除数据中心外，每个标签都会打开对应的列表。

接下来是 **需要关注**：所有需要有人处理的问题，最紧急的排在最前，每一项都附有原因，并且一步即可打开它的页面。vCenter 无法连接的 ESXi 主机、使用率超过 90% 的数据存储，以及内存正被主机换出的 VM 属于严重问题。繁忙度超过 90% 的主机、使用率超过 80% 的数据存储、在等待空闲 CPU 的 VM、内存被主机收回的 VM、正在读回已换出内存或已换出内存超过 1 GiB 的 VM，以及存在未生效主机或没有足够内存承受失去一台主机的集群，都需要查看。vCenter 自身就某个对象报告的情况也会列在这里：请参阅 [vCenter 报告的问题](#vcenter-报告的问题)。每个阈值都可以由你的项目更改或关闭：请参阅 [健康规则](#健康规则)。没有需要关注的问题时，不显示该卡片。

其下是有效主机、按容量加权的主机 CPU 和内存、最满的数据存储以及 VM 最差的 CPU 就绪时间，并附有它们的图表；**ESXi 主机** 显示每台主机的状态和负载，一步即可打开它的页面；最后是资源消耗最多的对象。

### 主机状态说明了什么

vCenter 只在主机已连接并运行时报告它的 CPU 和内存使用量，而正在运行的 ESXi 主机总会使用内存。因此，一台完全不报告使用量的主机已经停止运行，而它所在数据中心的统计（vCenter 失去联系的主机、已关机的主机和待机的主机）说明了它是哪种情况：

| 状态 | 条件 |
| --- | --- |
| **已连接** | vCenter 能连接到它，它也在报告自己的使用量。当它的 CPU 或内存繁忙度超过 90%，或 vCenter 报告它存在问题时，需要查看。 |
| **无响应** | vCenter 与它失去了联系：它崩溃了、断电或管理网络中断，或已断开连接。严重：它上面的 VM 显示为 **已断开**，并且已经停止，除非 vSphere HA 在别处重新启动了它们。 |
| **已关机** | 有人通过 vCenter 关闭了它。这本身不是问题。 |
| **待机** | vSphere DPM 为了节能让它进入了待机状态，并会在集群需要时唤醒它。这本身不是问题。 |
| **已关机或待机** | 它不报告任何使用量，而它所在的数据中心既有已关机的主机，也有待机的主机。 |
| **未报告使用量** | 它不报告任何使用量，而它所在数据中心的统计无法说明原因。需要查看。 |
| **未上报** | vCenter 已超过 15 分钟没有报告它。 |

### vCenter 报告的问题

vCenter 会在主机、VM、集群和数据存储上触发警报，并列出配置问题，例如一直开着的 SSH，或无法进行故障转移的集群。**需要关注** 会说出对象和问题的名称，它的列表在对象的状态下方说明问题，并把受影响的对象排在最前，对象的页面则在 **vCenter 中的问题** 下列出全部。能说明多少，取决于由什么来采集该 vCenter：

| 由什么采集 | OneUptime 能说明什么 |
| --- | --- |
| 探测器（19.1.0 版起） | 每个问题的名称、是警报还是配置问题、严重还是警告、从何时开始，以及是否有人在 vCenter 中确认过 |
| VMware 代理（0.167.2 版起） | 每台主机和每个数据存储有多少严重警报和警告警报；对于 VM 和集群，只有数据中心里有多少存在严重问题 |
| 更早的代理或探测器 | 数据中心里有多少主机、VM 和集群存在问题 |

当 OneUptime 不知道是哪些时，列表和对象的页面会说明如何查明：升级代理、[让探测器采集该 vCenter](/docs/telemetry/vmware-agentless)，或在 vSphere Client 的 _Monitor → Issues and Alarms_ 中查看。这一切只需要 Read-Only 角色。

OneUptime 已经说明的内容不会再说一遍：vCenter 无法连接的主机的警报、繁忙主机的 CPU 和内存警报，以及已满数据存储的使用量警报只出现在 **vCenter 中的问题** 下，VM 的警告也是如此。OneUptime 只读取警报：请在 vCenter 中确认或重置它们。

### 已换出的内存不等于正在交换

`vcenter.vm.memory.swapped` 是 VM 内存中位于其主机交换文件里的量。ESXi 会把换出的页面留在那里，直到 VM 再次访问它，因此在把这些页面推到那里的内存压力消失后，VM 仍可能在几周内保留几 MiB 已换出的内存。之前遗留的内存本身不是问题：主机现在正在换出内存才是问题。

由探测器采集 vCenter 时，探测器会读取 vSphere 自身的交换速率 `mem.swapoutRate` 和 `mem.swapinRate`（自上次采集以来的平均值）：它们也能捕捉到在两次报告之间换出又读回的内存。代理的 `vcenter` 接收器不发送交换速率，因此对于由代理采集的 vCenter，OneUptime 根据 VM 已换出内存在两次报告之间的变化计算速率。VM 的页面在 **当前交换** 下显示其内存的变化方向，以及速率的来源：**由 vSphere 测量** 或 **根据最近两次报告计算得出**。在默认规则下：

| VM 的已换出内存 | “需要关注”显示的内容 |
| --- | --- |
| 主机正在换出它 | 严重 |
| VM 正以超过 1 MiB/s 的速度读回已换出的内存 | 需要查看 |
| 保持不变，超过 1 GiB | 需要查看，视为之前换出的内存 |
| 保持不变，1 GiB 或更少 | 无 |

计算得出的速率需要间隔不到 15 分钟的两次报告，因此 VM 的第一次报告，或中断之后的报告，只能说明有多少内存已换出。资源池只在其内存正被换出时才需要查看；vSphere 没有资源池自己的交换速率，因此资源池的速率总是计算得出的。

无论 vCenter 由探测器还是代理采集，OneUptime 都会把它用来判断的速率写成自己的指标：`oneuptime.vmware.vm.memory.swap_out.rate` 和 `oneuptime.vmware.resource_pool.memory.swap_out.rate`（以及与之配对的 `swap_in`）。**VM Memory Swapping** 和 **Resource Pool Memory Swapping** [警报模板](/docs/monitor/vmware-monitor#预置警报模板) 读取的就是它们。

### 健康规则

上面的每个阈值都是你的项目可以更改的规则：打开 **产品 → 基础设施 → VMware**，然后打开 **设置 → 健康规则**。这些规则适用于项目的每个 vCenter，除非某个 vCenter 有 [自己的规则](#单个-vcenter集群主机或-vm-的规则)：**需要关注**、每个对象的页面、列表的状态列和条形，以及拓扑。概览中对主机或 VM 取平均值的磁贴保留各自的阈值。将阈值留空即可关闭其规则。没有阈值的情况始终会显示：vCenter 无法连接的主机、没有足够内存承受失去一台主机的集群，以及 vCenter 报告的问题。

| 卡片 | 规则 | 默认值 |
| --- | --- | --- |
| **繁忙的 ESXi 主机** | CPU、内存 | 各自超过 90% 时警告 |
| **已满的数据存储** | 已用空间 | 超过 80% 时警告，超过 90% 时严重 |
| **虚拟机交换** | 当前换出 | 超过 0 KiB/s 时严重：任何换出 |
| **虚拟机交换** | 读回已换出的内存 | 超过 1024 KiB/s 时警告 |
| **虚拟机交换** | 之前换出，当前没有换出 | 超过 1024 MiB 时警告 |
| **虚拟机气球回收和 CPU 就绪** | 气球回收的内存、CPU 就绪 | 超过 0 MiB（任何气球回收）或超过 10% 时警告 |
| **资源池交换** | 当前换出 | 超过 0 KiB/s 时警告：任何换出 |

默认值就是 [警报模板](/docs/monitor/vmware-monitor#预置警报模板) 的触发值：VM Memory Swapping 在主机换出 VM 的内存时触发，VM Swapped Memory High 在交换文件中遗留的内存超过 1 GiB 时触发。更改规则会改变页面标出的内容，但不会改变你的监视器，它们保留自己的条件。

**最短持续时间。** 每个卡片都可以先等待一段时间再标记对象：在卡片上打开 **更多字段**，然后设置 **最短持续时间（分钟）**。这样，只有在这段时间内的每次报告都越过阈值时，对象才会被标记，因此只在一次报告中繁忙的主机不会被当作一直繁忙的主机标出。默认值 0 表示根据最新报告判断；最长可等待 30 分钟。**需要关注** 会显示等待过的规则从何时开始成立。

#### 单个 vCenter、集群、主机或 VM 的规则

在同一页面底部的 **规则覆盖** 下，**添加规则覆盖** 可以为单个 vCenter、集群、ESXi 主机或 VM 设置自己的规则：例如不应呼叫任何人的实验环境 vCenter，或预期高负载运行的批处理主机集群。先选择规则适用的位置，再选择要更改的规则；每条规则都会显示它所替代的内容。规则覆盖中没有包含的规则保持不变。

对每条规则而言，范围最具体的规则覆盖优先：VM 的优先于其主机的，主机的优先于其集群的，集群的优先于其 vCenter 的，vCenter 的优先于项目的。集群的规则也会判断它的主机、这些主机上的 VM 和它的资源池，主机的规则会判断它的 VM；数据存储遵循其 vCenter 的规则。**规则覆盖** 中的每一行都会说明它适用于什么、位于哪个 vCenter，以及它更改了什么。删除某个规则覆盖，即可让该对象重新遵循范围更大的规则。

### ESXi 主机

![主机页面，列出每台 ESXi 主机及其集群、数据中心、CPU 和内存利用率](/docs/static/images/VMwareHosts.png)

**主机** 列表给出每台主机的状态，下方注明它需要查看的原因，以及它的 CPU 和内存，超过 90% 时显示为琥珀色。选择一台主机即可打开它的页面。它回答 VMware 之外主机页面所回答的问题，所用的是 vCenter 对虚拟化管理程序所知的信息：

- **概览**：主机及其运行的 VM 的 **需要关注**；所选时间范围内的 CPU、内存、最慢磁盘的延迟和网络吞吐量，以磁贴和图表显示（在图表上拖动即可放大）；主机上未解决的事件和警报；最繁忙的虚拟机，并标出正在等待物理 CPU 的虚拟机；物理网络适配器和存储设备，并标出数据包错误和慢速磁盘；哪些主机警报已开启；以及主机的详细信息。
- **虚拟机**：主机上的 VM 和模板，以及它们的状态、资源池、CPU Ready、CPU 和内存。
- **指标**：主机的 CPU、内存、网络和磁盘序列图表，按网络适配器和存储设备分别显示，每个都可在指标资源管理器中打开。
- **日志**：主机发送之后它自己的 syslog（参见[发送 ESXi syslog](#可选-发送-esxi-syslog)）。在此之前，该标签页会给出让这台主机或其整个集群发送到代理的命令。由探测器采集的 vCenter 没有 syslog，因为探测器不接收 syslog。

当 vCenter 停止报告某台主机时，页面会在标签页上方说明这一点，并给出 vCenter 最后一次报告它的时间。15 分钟内没有报告后，主机会离开清单：此时页面会说明这一点，并继续显示它之前的指标。

六个主机警报（主机无响应、CPU 和内存饱和、磁盘高延迟、网络数据包错误和数据包丢弃）各自监视该 vCenter 的所有主机，并为每台超过阈值的主机触发。主机页面上的 **主机警报** 卡片显示哪些已开启，它的按钮会打开 vCenter 的 **建议**，并预先选中缺少的警报：在那里创建一次，即可用于所有主机。

### 虚拟机

![虚拟机页面，列出每个 VM 及其主机、电源状态、集群、资源池、CPU 就绪、CPU 和内存](/docs/static/images/VMwareVirtualMachines.png)

已关机的虚拟机和模板也会列出。vCenter 只为已开机的 VM 报告 CPU 计数器，因此它们的 CPU 列显示 N/A，而不是一个具有误导性的零。

VM 的页面显示它在做什么（**正在运行**、**已关机**、**模板**，或在 vCenter 无法连接其主机期间显示 **已断开**）以及它在哪里运行，一步即可打开它的主机和集群。它的 **概览** 包括该 VM 的 **需要关注**、它的 CPU、CPU 就绪、内存和磁盘、它上面未解决的事件和警报、八个 VM 警报中哪些已开启，以及它的详细信息，其中包括它有多少内存已换出，以及主机现在是否正在移动这些内存（**当前交换**）。**指标** 包含它的图表。

### 数据存储

![数据存储页面，列出每个数据存储及其已用容量、总容量和利用率条](/docs/static/images/VMwareDatastores.png)

数据存储的页面显示它有多满（超过 90% 为红色，超过 80% 为琥珀色）、还有多少可用空间，以及在持续增长时还剩多少天会被写满。它还列出它上面未解决的事件和警报，以及它的两个容量警报中哪些已开启。

### 集群

集群的页面显示它是 **健康**、**性能下降** 还是 **不健康**：它有多少台主机已生效、它的主机使用了多少有效 CPU 和内存，以及它的其他主机能否接管其最大主机上的 VM（**主机故障**）。它的 **需要关注** 包括它的主机及这些主机上的 VM，它的 **ESXi 主机** 和 **虚拟机** 选项卡列出了它们，**集群警报** 显示它的三个警报中哪些已开启。

无法读取数据的页面会说明这一点，并提供 **重试**；列表会在表格中说明这一点，并提供 **刷新**。

## 可选 — 发送 ESXi syslog

默认情况下，代理只发送指标，因此 vCenter 的 **日志** 页面保持为空。ESXi 主机（以及 vCenter 本身）可以把 syslog 转发到任何监听器，随附的 `otel-collector-config.yaml` 中有一对已注释掉的 `syslog` 接收器（端口 5514 上的 TCP 和 UDP，RFC 3164：ESXi 自己的格式），连接到一个已注释掉的 `logs` 管道，该管道会打上 `vmware.vcenter.name`，使日志落到你的 vCenter 上。

:::steps
### 打开接收器

取消注释两个 `syslog/*` 接收器和 `logs` 管道（位于 `otel-collector-config.yaml` 中）。

### 开放端口

取消注释 `ports:` 块（位于 `docker-compose.yml` 中），让机器发布 `5514/tcp` 和 `5514/udp`，然后运行 `docker compose up -d`。使用 systemd 时无需发布端口，因为 Collector 直接在机器上监听：请改为运行 `sudo systemctl restart oneuptime-vmware-agent`。在机器的防火墙中为 ESXi 管理网络开放该端口。

### 让每台 ESXi 主机指向代理

在 vSphere Client 中选择主机，打开 _Configure → System → Advanced System Settings_，编辑 `Syslog.global.logHost` 并将其设为 `udp://<agent-host>:5514`（或 `tcp://<agent-host>:5514`；多个目标用逗号分隔）。然后在 _Configure → System → Firewall → Edit → syslog_ 下允许出站流量。或者在每台主机上使用 `esxcli`：

```bash
esxcli system syslog config set --loghost='udp://<agent-host>:5514'
esxcli system syslog reload
esxcli network firewall ruleset set --ruleset-id=syslog --enabled=true
```

使用 PowerCLI 对整个集群进行设置：`Get-VMHost | Get-AdvancedSetting -Name Syslog.global.logHost | Set-AdvancedSetting -Value 'udp://<agent-host>:5514' -Confirm:$false`。
:::

一个 syslog 接收器只在一种传输方式上监听，所以 TCP 和 UDP 是两个接收器：如果只需要其中一个，就让另一个保持注释状态。对于 TLS syslog（`ssl://`），请在代理前面终止 TLS；接收器本身使用普通的 TCP 和 UDP。标准 Collector 镜像可以原样读取 syslog：不需要自定义镜像。

## 用项目标签标记 vCenter

以 `oneuptime.label.` 开头的资源属性会成为 vCenter 上的项目标签：`oneuptime.label.<dimension>=<value>` 就是标签 `<dimension>:<value>`。在 `resource` 处理器（位于 `otel-collector-config.yaml` 中）里，紧挨着 `vmware.vcenter.name` 添加这些属性：

```yaml
processors:
  resource:
    attributes:
      # ...existing attributes...
      - key: oneuptime.label.team
        value: platform
        action: upsert
      - key: oneuptime.label.env
        value: production
        action: upsert
```

Collector 只在启动时读取其配置：请运行 `docker compose restart oneuptime-vmware-agent`，使用 systemd 时则运行 `sudo systemctl restart oneuptime-vmware-agent`。之后 vCenter 会显示标签 `team:platform` 和 `env:production`。标签匹配不区分大小写，因此现有的 `Production` 标签会被复用而不是重复创建，并且代理绝不会删除别人在 OneUptime 中添加的标签。

## 监控多个 vCenter

一个代理读取一个 vCenter。要从同一台机器监控多个 vCenter，请把每个代理安装到各自的文件夹中，并使用各自的 `.env` 和各自的容器名称，因为两个容器不能同名：

```bash
INSTALL_DIR=/opt/oneuptime-vmware-agent-vcenter2 bash install.sh
```

脚本会按文件夹为代理的容器命名：`oneuptime-vmware-agent-vcenter2` 和 `oneuptime-vmware-ai-agent-vcenter2`。若要自行选择名称，请在运行脚本时设置 `VMWARE_AGENT_CONTAINER_NAME` 和 `VMWARE_AI_AGENT_CONTAINER_NAME`。它会把名称保存在该代理的 `.env` 中，所以再次运行脚本来升级代理时会保留这些名称；而若代理的 `container_name` 曾由你在 `docker-compose.yml` 中编辑过，它也会保留那个名称。请为每个文件夹取一个独有的名称：Docker Compose 只按文件夹为项目命名，因此如果某个文件夹与别处已在运行代理的文件夹同名，脚本会拒绝它。使用 Docker Compose 时，请改为在每个代理的 `.env` 中设置这些名称。

systemd 单元假定代理位于 `/opt/oneuptime-vmware-agent`：若使用其他文件夹，请以另一个名称保存它，例如 `oneuptime-vmware-agent-vcenter2.service`，并修改它的 `WorkingDirectory`。用 `-d` 把文件夹传给诊断脚本。

如果第一个代理发布了 [syslog](#可选-发送-esxi-syslog) 端口，请把第二个代理的端口发布到另一个端口上，例如 `5515:5514`，并让该 vCenter 的主机指向它。不使用 Docker 的安装不运行容器：在那里，第二个代理是以另一个名称保存的第二个单元，其 `EnvironmentFile` 和 `ExecStart` 指向它自己的文件夹，其 Collector 在 `8890` 以外的端口上报告自己的指标。

## 作为 systemd 服务运行

Docker 安装也可以在 systemd 下运行，使其随机器启动并在失败时重启。它的单元封装了 Docker Compose，并假定代理位于 `/opt/oneuptime-vmware-agent`，即安装脚本放置它的位置：

```bash
sudo curl -fsSL https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent.service -o /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-vmware-agent
```

不使用 Docker 的安装本身就是一个 systemd 服务，带有自己的单元。

## 升级代理

代理会把其文件固定的 Collector 版本报告为它的 **代理版本**。当该版本早于此 OneUptime 版本固定的版本时，vCenter 的 **概览** 页面中会在它旁边出现一个警告标志。选择它即可查看这些命令。在其文件开始报告版本之前安装的代理不会显示版本，直到以这种方式升级为止。

Collector 固定在 `docker-compose.yml` 中（不使用 Docker 时则由你下载的版本固定），其配置是旁边的一个文件，因此仅拉取镜像并不能让代理升级：

:::tabs
@tab install.sh
请再次运行 `install.sh`：它会复用你现有 `.env` 中的每个值（不会再询问任何内容），刷新 `docker-compose.yml` 和 `otel-collector-config.yaml`，并重新创建代理，使 Collector 读取新的配置。安装在 `/opt/oneuptime-vmware-agent` 之外的代理需要指定它的文件夹，即 `INSTALL_DIR=<folder> bash install.sh`，并会保留它的容器名称。

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent -o install.sh
bash install.sh
```
@tab Docker Compose
在代理的文件夹中重新下载这两个文件（并重新做一遍你对它们所做的任何修改），然后拉取镜像并重新创建代理：

```bash
curl -fsSLO https://oneuptime.com/install/vmware-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
docker compose pull
docker compose up -d --force-recreate
```
@tab systemd
再次运行安装命令：它们会下载此 OneUptime 固定的版本以及最新的 `otel-collector-config.yaml` 和单元，并保持你的 `.env` 不变（请重新做一遍你对配置所做的任何修改）。然后重启服务：

```bash
cd "$(mktemp -d)"
VERSION=0.167.0   # the collector release the agent pins
ARCH=$(uname -m | sed 's/x86_64/amd64/;s/aarch64/arm64/')
curl -fL -o otelcol-contrib.tar.gz \
  https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v${VERSION}/otelcol-contrib_${VERSION}_linux_${ARCH}.tar.gz
curl -fsSLO https://oneuptime.com/install/vmware-agent/otel-collector-config.yaml
curl -fsSL -o oneuptime-vmware-agent.service \
  https://oneuptime.com/install/vmware-agent/systemd/oneuptime-vmware-agent-native.service

sudo install -d -m 0755 /opt/oneuptime-vmware-agent
sudo tar --no-same-owner --preserve-permissions -xzf otelcol-contrib.tar.gz -C /opt/oneuptime-vmware-agent otelcol-contrib
sudo install -m 0644 otel-collector-config.yaml /opt/oneuptime-vmware-agent/otel-collector-config.yaml
sudo install -m 0644 oneuptime-vmware-agent.service /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo systemctl restart oneuptime-vmware-agent
```
:::

## 卸载代理

:::tabs
@tab Docker Compose
```bash
cd /opt/oneuptime-vmware-agent
docker compose down
```
@tab systemd
```bash
sudo systemctl disable --now oneuptime-vmware-agent
sudo rm /etc/systemd/system/oneuptime-vmware-agent.service
sudo systemctl daemon-reload
sudo rm -r /opt/oneuptime-vmware-agent
```
:::

然后，如果不再需要，请在 vCenter 中删除 `oneuptime` 用户的权限，如果你为 AI 代理创建过专用用户，也一并删除。

## AI 代理

代理的 `docker-compose.yml` 还会运行 **VMware AI 代理**，即 `oneuptime-vmware-ai-agent`（镜像 `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`）。当 OneUptime AI 调查此 vCenter 上的事件或警报时，它通过该代理运行只读的 `govc` 命令——`govc vm.info web-01`、`govc events -n 50 /DC/vm/web-01`、`govc metric.sample -n 12 /DC/vm/web-01 cpu.usage.average`——并且仅在你允许时应用修复，例如把 VM 重新开机。它和 Collector 一样，注册为名为 `VMWARE_VCENTER_NAME` 的 vCenter，并显示在 OneUptime 中该 vCenter 的 **人工智能 → AI 代理** 页面上。

- **AI 调查默认开启。** 代理连接后，OneUptime AI 会用它来调查该 vCenter 上的事件和警报，vCenter 的 **概览** 页面会显示代理的状态。要停止，请在代理运行的位置设置 `ONEUPTIME_AI_INVESTIGATION=false`（AI 代理页面上 **AI 可以执行的操作** 下的 **更改** 会显示方法），或者不安装代理。
- **vSphere 角色就是硬性边界。** 调查以 Collector 的 **Read-Only** 用户（`VCENTER_USERNAME` / `VCENTER_PASSWORD`）登录，该用户只能读取，别无他用。修复需要一个 AI 代理专用的用户，其角色可以为 VM 开机、关机和重置（`VirtualMachine.Interact.PowerOn`、`PowerOff` 和 `Reset`），只在 AI 可以修复的文件夹上授予，并设置为 `ONEUPTIME_AI_VCENTER_USERNAME` / `ONEUPTIME_AI_VCENTER_PASSWORD`。
- 除非你设置 `ONEUPTIME_AI_ALLOW_WRITES=true`，否则它是 **只读** 的；`ONEUPTIME_AI_WRITE_TARGETS`（VM 和主机名称或清单路径）限制修复可以触及的范围。它绝不会更改以 `VCENTER_ENDPOINT` 中的主机命名的 VM（通常是 vCenter 设备），并且只通过这个名称识别设备：当 `VCENTER_ENDPOINT` 是 IP 地址，或者设备的 VM 另有名称时，请把该 VM 连同代理运行所在的 VM 一起放入 `ONEUPTIME_AI_PROTECTED_TARGETS`。`ONEUPTIME_AI_FIXES`（位于同一个 `.env` 中）决定修复如何运行——`ask-for-approval`（由人逐一批准）、`automatic` 或 `bypass-approval`——AI 代理页面会以只读方式显示它（[AI 可以执行的操作，由代理设定](/docs/ai/infrastructure-ai-agents#ai-可以做什么由代理设置)）。
- 若要验证 vCenter 的证书而不是跳过验证，请把它的 CA 挂载到容器中并设置 `VCENTER_CA_FILE`；在有多个数据中心的 vCenter 上，请设置 `GOVC_DATACENTER`。
- 它以 UID 1000 运行且不带任何 capabilities，绝不运行客户机操作、快照、`esxcli` 或任何创建或销毁 VM 的操作。如果你不使用 OneUptime AI，请把 `oneuptime-vmware-ai-agent` 服务从 `docker-compose.yml` 中删除。
- 不使用 Docker 的安装没有 AI 代理：它仅以容器镜像形式提供。要添加一个，请在任何能访问 vCenter 的机器上用 Docker 运行它——下载 `docker-compose.yml`，在它旁边写一个 `.env`，填入 `/opt/oneuptime-vmware-agent/.env` 中的设置，并按 Docker Compose 的要求用单引号括起来，然后用 `docker compose up -d oneuptime-vmware-ai-agent` 只启动 AI 代理（不要启动 Collector，它已经在运行）。

它可以运行什么、修复如何工作以及如何排查它的问题：[Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#vmware-vcenter)。代理的 README 中有修复角色的确切命令。

## 故障排查

:::details 先运行诊断脚本
代理附带一个脚本 [`troubleshoot.sh`](https://oneuptime.com/install/vmware-agent/troubleshoot.sh)，它会检查整条链路：容器运行时、vCenter 是否响应并接受凭据、打到每个指标上的 vCenter 名称、令牌的格式、Collector 自身的指标，以及 OneUptime 是否接受摄取密钥。最后一项检查最重要。OneUptime 会以 `401` 拒绝错误的密钥（已禁用的密钥或浏览器密钥为 `422`），而 Collector 会把两者都视为永久性错误：它丢弃该批次并记录一条 `Exporting failed` 错误，而容器仍保持健康，这很容易被忽略。该脚本从代理的网络内部请求 `GET <url>/otlp/v1/validate`，直接得到 `200`（有效）或 `401`（无效），在较旧的服务器上回退到 `POST /fluentd/v1/logs`，并以同样的方式请求 `<VCENTER_ENDPOINT>/sdk/vimServiceVersions.xml`，因此 DNS、防火墙和 TLS 故障会以 Collector 遇到时的样子完全呈现出来。

```bash
curl -fsSL https://oneuptime.com/install/vmware-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh    # add -d <dir> if you installed outside /opt/oneuptime-vmware-agent
```

它最后会输出一个指明最可能原因的结论。
:::

:::details 不使用 Docker 安装时
诊断脚本需要 Docker。没有 Docker 时，Collector 直接在机器上运行，因此请直接检查同一条链路：服务及其日志、Collector 自身网络路径上的 vCenter API、OneUptime 是否接受摄取密钥（`"valid":true` 以及 `"keyType":"Server"`），以及 Collector 自身的计数器。它在 `127.0.0.1:8890` 上提供这些计数器，而不是 `8888`，以便能与另一个 Collector 并行运行：

```bash
systemctl status oneuptime-vmware-agent --no-pager
sudo journalctl -u oneuptime-vmware-agent -n 100 --no-pager
curl -sk https://<vcenter-host>/sdk/vimServiceVersions.xml
curl -s -H "x-oneuptime-token: <key>" https://<oneuptime-host>/otlp/v1/validate
curl -s http://127.0.0.1:8890/metrics | grep -E 'otelcol_(receiver_accepted|exporter_sent|exporter_send_failed)_metric_points'
```

该日志的读法与容器日志相同，因此下面的条目同样适用。不断重启的服务会记录原因：`Failed with result 'resources'` 表示 systemd 无法读取 `/opt/oneuptime-vmware-agent/.env`，`cannot unmarshal the configuration` 或 `requires positive value` 表示其中某个值不是 Collector 接受的值。systemd 用自己的规则读取 `.env`，较旧的版本（例如 RHEL 8 的版本）即使在单引号内也会丢掉反斜杠：请把用户名和密码放在双引号中，每个 `\` 写作 `\\`，每个 `"` 写作 `\"`，这是所有版本都按原样读取的唯一形式。由于 Collector 信任机器的 CA 存储，你可以保持 TLS 验证开启：把 vCenter 的根证书（`.0` 文件，位于 `certs/lin/` 下，包含在 `https://<vcenter>/certs/download.zip` 中）添加到 `/usr/local/share/ca-certificates/` 并使用 `.crt` 名称，然后在 Debian 和 Ubuntu 上运行 `update-ca-certificates`；或者添加到 `/etc/pki/ca-trust/source/anchors/`，然后在 RHEL 上运行 `update-ca-trust`；之后重启服务。
:::

:::details OneUptime 中没有出现 vCenter
1. 查看 Collector 的日志：`docker logs oneuptime-vmware-agent`。登录错误（`incorrect user name or password`、`InvalidLogin`）表示凭据错误，`x509: certificate signed by unknown authority` 表示在自签名证书上开启了 TLS 验证，`connection refused` 或 `no such host` 表示 `VCENTER_ENDPOINT` 错误，导出时出现 `401` 表示摄取密钥错误。
2. 检查 vCenter 是否能从代理的网络中响应。Collector 镜像没有 shell 也没有 curl，因此请从其网络中的一个容器发起请求：`docker run --rm --network container:oneuptime-vmware-agent curlimages/curl -sk https://<vcenter-host>/sdk/vimServiceVersions.xml` 应输出一个提到 `urn:vim25` 的 XML 文档。
3. 检查 `VMWARE_VCENTER_NAME` 是否已设置：vCenter 是通过其 `vmware.vcenter.name` 资源属性找到的。
4. 等待一个收集间隔：在第一次完整的清单遍历完成之前不会发送任何数据。
:::

:::details vCenter 显示为已断开
当 OneUptime 在 15 分钟内没有从 vCenter 收到任何数据时，vCenter 会变为已断开；OneUptime 每 5 分钟检查一次，并且它自身未在接收数据的时间不计入在内。请检查 Collector 是否在运行、其日志是否没有导出错误，以及一次收集能否在 `VCENTER_COLLECTION_INTERVAL` 内完成（参见下面关于大型清单的条目）。收到下一批数据后，vCenter 会重新变为已连接。如果[探测器](/docs/telemetry/vmware-agentless)收集某个 vCenter 的间隔超过 5 分钟，则只有在连续缺少两次收集后，它才会变为已断开。
:::

:::details x509 或 TLS 错误
vCenter 设备出示的是由它们自己的 VMCA 颁发的证书，没有任何 Docker 镜像信任它。要么设置 `VCENTER_INSECURE_SKIP_VERIFY=true`（在私有管理网络中这是实际的选择），要么把 vCenter 的机器证书替换为 Collector 镜像信任的 CA 颁发的证书。**不要** 把端点指向 `http://` URL：vCenter 只通过 HTTPS 提供其 API。
:::

:::details vCenter 拒绝登录（401 或 InvalidLogin）
请使用完整的主体名称——`oneuptime@vsphere.local`，或者对于 Active Directory 身份源使用 `DOMAIN\user` / `user@domain.example`——并检查密码在 `.env` 中是如何书写的。Docker Compose v2 会展开未加引号的值和双引号值中的 `$VAR` 引用，并把空格后跟 `#` 视为注释的开始，因此包含 `$`、`#`、空格或引号的密码必须放在单引号中——`VCENTER_PASSWORD='p@ss$word'`——这正是 `install.sh` 写入的形式。本身包含单引号的密码要放在双引号中，每个 `$` 写作 `$$`，`"` / `\` 用反斜杠转义。被锁定的帐户（失败尝试过多）也会拒绝正确的密码：请检查 _Administration → Single Sign On → Users and Groups_。
:::

:::details 出现了主机，但没有 VM、数据存储或集群（NoPermission）
Read-Only 角色是在没有 **Propagate to children** 的情况下授予 vCenter 对象的，或者授予在比 vCenter 根更窄的对象上。用户看不到的对象会被静默忽略。请在启用传播的情况下修正顶层 vCenter 对象上的权限；下一次收集会填满清单。
:::

:::details 所有 VM 都显示为已关机
VM 的电源状态是根据与其内存和磁盘数据点在同一次收集中到达的 `vcenter.vm.cpu.*` 数据点推断的（参见 [VM 电源状态](#vm-电源状态)）。如果你修改了 `sending_queue.batch` 并设置了非零的 `max_size`，大型清单就会被拆分到多次导出中，CPU 数据点会落到与其余数据不同的请求里：请恢复随附的 batch 设置。
:::

:::details 主机显示无响应或未报告使用量
vCenter 没有报告该主机的任何 CPU 或内存使用量，因此它没有连接到 vCenter，或者没有在运行（参见 [主机状态说明了什么](#主机状态说明了什么)）。对于 **无响应**，请检查主机的带外管理（iDRAC、iLO 或 BMC）是否有电源或硬件故障，以及它的管理网络，然后检查 vSphere HA 是否已重新启动它的 VM。**未报告使用量** 表示它所在的数据中心与某台主机失去了联系，同时还有其他已关机或待机的主机，或者数据中心的统计尚未到达：vCenter 的 **Hosts and Clusters** 视图会说明这台主机属于哪种情况。
:::

:::details 大型清单：收集缓慢，出现 vpxd.stats.maxQueryMetrics 错误
每次收集都会遍历整个清单，并为每批对象执行一次性能查询。对于拥有数千台 VM 的 vCenter：

- 把 `VCENTER_COLLECTION_INTERVAL` 调高到 `5m` 或 `10m`。耗时超过间隔的收集会被跳过，而不是重叠执行，因此间隔太短只会留下空缺。
- 接收器每次性能查询最多请求 `max_query_metrics: 256` 个实体。vCenter 用 `vpxd.stats.maxQueryMetrics` 对此加以限制（vCenter 7 和 8 中默认为 256）。如果管理员调低了它，Collector 会记录 `The maximum number of performance metrics per query exceeded`：请把 `max_query_metrics`（位于 `otel-collector-config.yaml` 中）相应调低，或者在 _vCenter → Configure → Advanced Settings_ 下调高 vCenter 设置。
- 注意 Collector 的内存：随附的 `memory_limiter` 允许 512 MiB。如果日志显示限制器正在丢弃数据，请调高 `limit_mib`（并给容器更多内存）。
:::

:::details 监控独立 ESXi 主机（没有 vCenter）
让 `VCENTER_ENDPOINT` 指向主机本身（`https://esxi01.example.com`），并使用具有 Read-Only 角色的本地 ESXi 用户。一台主机知道的所有内容都会被收集：主机本身、它的 VM、数据存储和资源池。独立主机没有数据中心或集群对象，因此这些页面保持为空；它也没有 vCenter REST API，因此诊断脚本会把凭据检查报告为无法确定（这种情况下答案在 Collector 的日志中）。
:::

:::details 指标落到了错误的 vCenter 下
OneUptime 按 vCenter 的 `vmware.vcenter.name` 注册 vCenter，代理从 `VMWARE_VCENTER_NAME` 获取该值。在第一批数据之后更改它，会创建第二个 vCenter，而不是重命名第一个。
:::

:::details 不通过代理发送指标
vSphere 没有自己的 OpenTelemetry 推送，因此代理（或任何带有 `vcenter` 接收器的 OpenTelemetry Collector）就是接入途径。如果你已经在运行 Collector，请把 `vcenter` 接收器添加到其中一个，而不是运行这个代理：把 `vcenter` 接收器和 `resource` 处理器从随附的 `otel-collector-config.yaml` 复制到你自己的配置中。`vmware.vcenter.name` 资源属性是在 OneUptime 中注册 vCenter 的依据，而删除 `service.name` / `service.instance.id` 可以防止数据被归到某个服务下：两者都要保留。
:::

## 后续步骤

:::cards
- [VMware 监控](/docs/monitor/vmware-monitor): 针对主机、VM、数据存储、集群、数据中心和 vSAN 发出警报。
- [无需代理的 VMware](/docs/telemetry/vmware-agentless): 改为让探测器收集 vCenter。
- [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents): VMware AI 代理可以运行什么，以及修复如何工作。
- [主机 OpenTelemetry Collector](/docs/telemetry/host-otel-collector): VM 内部或代理所在机器的操作系统视图。
:::
