# 基础设施 AI 代理

OneUptime AI 在调查事件或警报时，能看到的不只是您的遥测数据。安装在您某个资源旁边的小型代理——Docker 或 Podman 主机、Docker Swarm 集群、Proxmox 集群、VMware vCenter、Ceph 集群、XCP-ng 资源池、数据库服务器或 Linux 主机——会运行 OneUptime AI 请求的只读命令，例如 `docker logs --tail 200 web`、`pvesh get /cluster/status`、`ceph health detail`、`db long-queries --min-seconds 30` 或 `journalctl -u nginx -n 200 --no-pager`，并把输出发回，因此根本原因分析会引用资源本身给出的信息。如果您允许，同一个代理还会应用修复——重启容器、启动虚拟机、把 OSD 重新标记为 in——每项修复都由命令策略划入某个级别，并且除非您另作选择，都要先由人批准。在资源页面上打开的询问 AI，也会在您提出请求时运行同样的只读命令（请参阅[询问 AI](/docs/ai/ask-ai)）。

AWS 账户、Azure 订阅或 Google Cloud 项目无需代理即可接受调查：OneUptime 会通过连接它时所用的只读连接实时读取它。只有它的修复才需要代理，即云 AI 代理，它运行在该账户自身之中，只需在账户页面上运行一条命令即可完成设置（参见 [在云账户中](#在云账户中)）。

这些代理就是 **资源 AI 代理**。每个资源的仪表板页面都有一个 **人工智能** 部分，包含三个页面：

- **洞察** ——OneUptime AI 在过去 30 天里对该资源的了解：反复出现的问题及其原因（附带 AI 的发现和建议的步骤）、导致其中大部分问题的资源部分、没有起作用或正在等待批准的修复、AI 自行修复的内容，以及在任何人被呼叫之前发现的风险，并以脚注说明 AI 自己在那里做了什么。它的工作方式与集群的页面相同，参见 [AI 在集群上了解到的情况](/docs/ai/ai-sre#ai-在集群上了解到的情况)。
- **日志** ——OneUptime AI 在该资源上做过的所有事情，按从新到旧排列：每次调查及其事件或警报和摘要、它提出或运行的每项修复，以及它通过代理发送的每条命令。（此页面以前叫作“洞察”。）它列出你可以读取的命令：OneUptime AI 为他人的 AI 聊天、或为你无法读取的私密事件或警报运行的命令不会列出，页面会说明有多少条。
- **AI 代理** ——代理是否已连接、AI 可以在该资源上做什么（调查，以及修复的运行方式）、需要关注的任何事项及其解决步骤，以及代理状态旁边 **⋯** 菜单中的 **测试连接** 和 **重置代理**。

资源的 **概览** 末尾有一张 **AI 代理** 卡片，汇总 AI 代理页面的内容：代理是否已连接、调查是否开启、修复如何运行（**关闭**、**请求批准**、**自动** 或 **跳过批准**）以及需要关注的事项，并附有指向 AI 代理页面的链接，可在那里更改这些设置。

:::cards
- [支持的资源](#支持的资源): 十三种资源，一个镜像。
- [安装 AI 代理](#安装-ai-代理): 在您已经运行的采集器旁边、在 Linux 主机上，或通过一条命令在云账户中。
- [修复的工作方式](#修复的工作方式): 什么可以自行运行，什么需要等待人，什么永远不会运行。
- [安全模型](#安全模型): 每条命令都有三重检查，且不会从 OneUptime 获得任何凭据。
:::

## 工作原理

代理从不等待来自 OneUptime 的连接：它主动连接 OneUptime、请求工作，并且只用自己已有的凭据运行它自己那份命令策略副本所允许的内容。

```mermaid title="命令如何到达您的资源"
flowchart TB
    A["OneUptime AI<br/>需要一条命令"] --> Q["OneUptime 检查命令<br/>并放入队列"]
    Q --> G["等待工作的代理<br/>随即领取"]
    G --> C{"代理自己的策略<br/>是否允许？"}
    C -->|"是"| R["用自己的凭据<br/>运行程序"]
    C -->|"否"| X["在运行任何内容<br/>之前被拒绝"]
    R --> O["输出经过遮盖后<br/>返回给 OneUptime AI"]
```

## 与 Kubernetes AI 代理的关系

Kubernetes 集群有自己的代理，即 Kubernetes AI 代理，由 Kubernetes 代理的 Helm chart 安装，参见 [集群访问——让 OneUptime AI 运行 kubectl](/docs/ai/ai-sre#集群访问让-oneuptime-ai-运行-kubectl)。本页的任何内容都不会改变它。资源 AI 代理遵循相同的设计：

- **相同的级别和模式。** 每条命令都是 **Read**、**SafeWrite**、**RiskyWrite** 或 **Denied**，修复则是 **关闭**、**请求批准**、**自动** 或 **跳过批准**，含义与集群上相同。
- **相同的三重检查。** 同一份命令策略由 OneUptime 的 AI 工具执行，在 OneUptime 将命令放入队列时再执行一次，并在代理运行任何内容之前再由代理执行一次。
- **相同的凭据规则。** 代理只使用其自身环境和挂载提供给它的内容。OneUptime 从不向它发送凭据。
- **相同的默认值。** AI 调查默认开启：资源与集群一样，以调查开启、修复关闭的状态开始，因此代理一连接，OneUptime AI 就会借助它进行调查，并且在有人允许修复之前不会更改任何内容（参见 [连接到 OneUptime](#连接到-oneuptime)）。

不同之处：

- **所有资源共用一个镜像。** `oneuptime/resource-ai-agent` 服务全部十三种资源，`ONEUPTIME_AI_AGENT_RESOURCE_TYPE` 指明代理服务的是哪一种。它作为资源采集器旁边的又一个容器运行，或运行在它所服务的云账户中，而不是来自 Helm chart。
- **写入权限是一个环境变量。** 只有代理上设置了 `ONEUPTIME_AI_ALLOW_WRITES=true`，它才能应用修复，而 `ONEUPTIME_AI_WRITE_TARGETS` 限制修复可以触及哪些容器、服务、虚拟机、OSD、会话或单元。在集群上，这由 chart 的 RBAC 和 `aiAgent.remediation.namespaces` 负责。

与 Kubernetes AI 代理一样，资源 AI 代理不是 Runner。它从不出现在 运行手册 → Runner 下，也从不被用作运行手册的 Bash 或 SSH 主机。

## 支持的资源

| 资源 | `ONEUPTIME_AI_AGENT_RESOURCE_TYPE` | 代理 | 注册时使用的名称（采集器的变量） | 运行的程序 | 访问资源的方式 |
| -------------------- | ---------------------------------- | --------------------- | ----------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------- |
| Docker 主机 | `docker` | Docker AI 代理 | `DOCKER_HOST_NAME` | `docker` | Docker 套接字，`/var/run/docker.sock` |
| Podman 主机 | `podman` | Podman AI 代理 | `PODMAN_HOST_NAME` | `docker`，通过 Podman 的 Docker 兼容 API | Podman 套接字，`/run/podman/podman.sock` |
| Docker Swarm 集群 | `docker-swarm`（或 `swarm`） | Docker Swarm AI 代理 | `DOCKER_SWARM_CLUSTER_NAME` | `docker` | 管理节点的 Docker 套接字 |
| Proxmox 集群 | `proxmox` | Proxmox AI 代理 | `PROXMOX_CLUSTER_NAME` | 发送到 Proxmox VE API 的 `pvesh` 命令（代理中没有 `pvesh` 二进制文件） | `https://PVE_HOST:8006/api2/json`，使用 Proxmox API 令牌 |
| VMware vCenter | `vmware`（或 `vcenter`） | VMware AI 代理 | `VMWARE_VCENTER_NAME` | `govc` | vCenter 的 API，使用 vSphere 用户 |
| Ceph 集群 | `ceph` | Ceph AI 代理 | `CEPH_CLUSTER_NAME` | `ceph` | 监视器，使用 `ceph.conf` 和代理专用客户端的密钥环 |
| 数据库服务器 | `database`（或 `db`） | 数据库 AI 代理 | `DATABASE_SERVER_ID`，或 `DATABASE_SYSTEM` + `DATABASE_SERVER_ADDRESS` + `DATABASE_SERVER_PORT` | `db`——固定诊断目录中的一项操作，从不执行 SQL | 数据库自己的驱动程序，使用数据库登录名 |
| 主机 | `host` | 主机 AI 代理 | `HOST_NAME`（为空时使用主机自己的主机名） | `systemctl`、`journalctl`、`df`、`free`、`uptime`、`ps`、`ss`、`ip`、`dmesg`、`lsblk`、`cat`、`top`、`uname`、`hostnamectl`、`timedatectl`、`kill` | 从特权容器通过 `nsenter` 进入主机的命名空间 |
| AWS 账户 | `aws` | 云 AI 代理 | `AWS_ACCOUNT_ID`（为空时使用它所运行的账户） | `cloud`——固定目录中的一项操作，从不执行 `aws` 命令 | AWS API，使用它自己的 IAM 角色 |
| Azure 订阅 | `azure` | 云 AI 代理 | `AZURE_SUBSCRIPTION_ID`（由其设置命令设置） | `cloud`——固定目录中的一项操作，从不执行 `az` 命令 | Azure Resource Manager，以其 Container App 的托管标识访问 |
| Google Cloud 项目 | `gcp`（或 `google-cloud`） | 云 AI 代理 | `GOOGLE_CLOUD_PROJECT`（为空时使用它所运行的项目） | `cloud`——固定目录中的一项操作，从不执行 `gcloud` 命令 | Google Cloud API，以它自己的服务账号访问 |
| OpenStack 云 | `openstack` | OpenStack AI 代理 | `OPENSTACK_CLOUD_NAME` | `openstack` 命令（代理中没有 `openstack` 二进制文件）。在您选择启用[修复](#openstack-云上的修复)之前，它只读取 | 云的 API，使用 `clouds.yaml` 中的应用凭据 |
| XCP-ng 资源池 | `xcp-ng`（或 `xcpng`、`xen-orchestra`） | XCP-ng AI 代理 | `XCP_NG_POOL_ID`（为空时：其读取令牌能看到的唯一资源池） | `xo-cli` REST 命令（代理中没有 `xo-cli` 二进制文件）。在您允许[修复](#xcp-ng-资源池上的修复)之前，它只读取 | Xen Orchestra 的 REST API，使用只读 Xen Orchestra 用户的令牌 |

数据库服务器：数据库 AI 代理提供针对 PostgreSQL、MySQL（以及 MariaDB 和 Percona Server）、Redis（以及 Valkey、KeyDB 和 Dragonfly）和 MongoDB 的诊断。对于任何其他引擎，它不运行任何内容，并在数据库的 AI 代理页面上说明这一点。

AI 代理页面上代理状态旁边 **⋯** 菜单中的 **测试连接** 会通过代理运行以下只读命令，并在代理的卡片中显示它们的输出：

| 资源 | 测试连接运行的命令 |
| -------------------- | ---------------------------------------------------- |
| Docker 主机 | `docker version`、`docker info` |
| Podman 主机 | `docker version`、`docker info` |
| Docker Swarm 集群 | `docker version`、`docker node ls` |
| Proxmox 集群 | `pvesh get /version`、`pvesh get /cluster/status` |
| VMware vCenter | `govc about` |
| Ceph 集群 | `ceph health`、`ceph versions` |
| 数据库服务器 | `db ping`、`db version` |
| 主机 | `uptime`、`systemctl list-units --failed --no-pager` |
| AWS 账户 | `cloud whoami` |
| Azure 订阅 | `cloud whoami` |
| Google Cloud 项目 | `cloud whoami` |
| OpenStack 云 | `openstack endpoint list`、`openstack compute service list` |
| XCP-ng 资源池 | `xo-cli rest get pools fields=name_label,master,HA_enabled`、`xo-cli rest get hosts fields=name_label,power_state,enabled` |

在 Docker Swarm 的工作节点上，`docker node ls` 会失败：Docker Swarm AI 代理必须在管理节点上运行。在工作节点上启动的代理在其节点成为管理节点之前不会注册到集群，而 Docker Swarm 安装程序会在不是管理节点的节点上省略它。

在云账户上，`cloud whoami` 会显示云 AI 代理所操作的账户和它登录所用的身份、它是否可以更改任何内容、它可以进行的更改，以及它要求的标签（如果有）。在 Azure 和 Google Cloud 上，它还会说明其更改以哪个身份运行，以及代理能否以该身份登录。如果代理可以读取，但无法以其更改所用的标识登录，测试会以警告提示读取正常但更改会失败，并说明需要修复什么。

## 安装 AI 代理

所有资源 AI 代理都是同一个镜像 `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`。在采集器旁边或主机上运行时，它不需要在仪表板中做任何设置：一旦运行，它就会向 OneUptime 注册，并在一分钟内出现在资源的 AI 代理页面上。云账户的代理运行在该账户中，由账户页面为它写出的一条命令启动（参见 [在云账户中](#在云账户中)）。

### 在采集器旁边

对于 Docker、Podman、Docker Swarm、Proxmox、VMware、Ceph、OpenStack、XCP-ng 和数据库服务器，代理运行在您已用于该资源的采集器旁边，并共享其 `.env`：它已经有 `ONEUPTIME_URL`、摄取密钥和资源名称。每个采集器的 `docker-compose.yml` 都把代理作为又一个服务一并提供，其 `install.sh` 会启动它。

| 资源 | 采集器 | AI 代理服务（及容器） | 设置位置 |
| -------------------- | ----------------------------------------------------------- | --------------------------------- | ------------------------------------------------------------------------------------- |
| Docker 主机 | [Docker 代理](/docs/telemetry/docker-host#ai-代理) | `oneuptime-docker-ai-agent` | `agents/DockerAgent/docker-compose.yml`；`install.sh` 将其作为第二个容器启动 |
| Podman 主机 | [Podman 代理](/docs/telemetry/podman-host#ai-代理) | `oneuptime-podman-ai-agent` | `agents/PodmanAgent/docker-compose.yml`；`install.sh` 将其作为第二个容器启动 |
| Docker Swarm 集群 | [Docker Swarm 代理](/docs/telemetry/docker-swarm#ai-代理) | `oneuptime-docker-swarm-ai-agent` | `agents/DockerSwarmAgent/docker-compose.yml`，在管理节点上 |
| Proxmox 集群 | [Proxmox 代理](/docs/telemetry/proxmox#ai-代理) | `oneuptime-proxmox-ai-agent` | `agents/ProxmoxAgent/docker-compose.yml` |
| VMware vCenter | [VMware 代理](/docs/telemetry/vmware#ai-代理) | `oneuptime-vmware-ai-agent` | `agents/VMwareAgent/docker-compose.yml` |
| Ceph 集群 | [Ceph 代理](/docs/telemetry/ceph#ai-代理) | `oneuptime-ceph-ai-agent` | `agents/CephAgent/docker-compose.yml`，代理专用的 Ceph 客户端位于 `./ceph` |
| 数据库服务器 | [数据库代理](/docs/telemetry/databases#ai-代理) | `oneuptime-database-ai-agent` | `agents/DatabaseAgent/docker-compose.yml` |
| OpenStack 云 | [OpenStack 代理](/docs/telemetry/openstack#ai-代理) | `oneuptime-openstack-ai-agent` | `agents/OpenStackAgent/docker-compose.yml`，凭据位于 `clouds.yaml` |
| XCP-ng 资源池 | [XCP-ng 代理](/docs/telemetry/xcp-ng#ai-代理) | `oneuptime-xcp-ng-ai-agent` | `agents/XcpNgAgent/docker-compose.yml`，位于 `xcp-ng-ai-agent` profile 下；当您给 `install.sh` 提供只读的 Xen Orchestra 令牌时，它会启用该 profile |

在 AI 代理出现之前安装的采集器还不会运行它。重新运行其 `install.sh`：现在它也会启动 AI 代理（Proxmox、VMware、Ceph、OpenStack、XCP-ng、数据库和 Docker Swarm 的安装程序会下载当前的 `docker-compose.yml`，其中包含 AI 代理服务；XCP-ng 的安装程序会在拿到只读的 Xen Orchestra 令牌后启动它）。如果您自己管理这些文件，请把采集器 `docker-compose.yml` 中的该服务添加到您自己的文件中，然后运行 `docker compose up -d`。资源的 AI 代理页面会显示该资源对应的确切服务，并已填好其名称。

不使用安装程序时，Docker AI 代理只需一条 `docker run`：

```bash
docker run -d \
  --name oneuptime-docker-ai-agent \
  --user 0:0 \
  --restart unless-stopped \
  --read-only --tmpfs /tmp \
  -v /var/run/docker.sock:/var/run/docker.sock:ro \
  -e ONEUPTIME_URL="https://oneuptime.com" \
  -e ONEUPTIME_INGESTION_KEY="YOUR_INGESTION_KEY" \
  -e ONEUPTIME_AI_AGENT_RESOURCE_TYPE=docker \
  -e DOCKER_HOST_NAME="my-docker-host" \
  oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}
```

`DOCKER_HOST_NAME` 必须是 Docker 代理上报的名称。Docker 和 Podman 安装程序接受 `--no-ai-agent`（或 `ONEUPTIME_INSTALL_AI_AGENT=false`）来省略 AI 代理，Docker Swarm 安装程序也一样。以后要在不运行它的情况下运行采集器，请从 `docker-compose.yml` 中删除其 AI 代理服务，或用 `docker rm -f` 删除其容器。

### 主机 AI 代理

通过 [主机 OpenTelemetry Collector](/docs/telemetry/host-otel-collector) 上报的 Linux 主机旁边没有可以依附的 OneUptime 容器，因此主机 AI 代理自带安装程序（`agents/HostAIAgent`）：

```bash
curl -fsSL https://oneuptime.com/install/host-ai-agent -o install.sh
sudo bash install.sh
```

每个 OneUptime 都提供其自身发布版本的这个安装程序：在自托管的 OneUptime 上，请从你的 URL 而不是 `https://oneuptime.com` 下载它。它会先保存为 `install.sh`，方便你在运行前先阅读它。

它会询问您的 OneUptime URL、项目的遥测摄取密钥和主机名称，写入 `/opt/oneuptime-host-ai-agent/.env` 和 `docker-compose.yml`，并启动容器 `oneuptime-host-ai-agent`。如需改为在 systemd 单元 `oneuptime-host-ai-agent` 下运行，请添加 `--systemd`。它需要带 Compose 插件的 Docker（系统引擎，而不是 rootless Docker）；rootful Podman 也可以运行同一个容器。

主机 AI 代理运行的是 **主机自己的** 程序：每条命令都以 `nsenter --target 1 --mount --uts --ipc --net --pid -- PROGRAM ARGS` 的形式运行，进入主机 init 进程的命名空间。这需要 `pid: host`、`privileged: true` 和 root，参见 [Docker 套接字和主机 AI 代理等同于主机上的 root](#docker-套接字和主机-ai-代理等同于主机上的-root)。将 `HOST_NAME` 留空即可使用机器的主机名，除非您更改过，否则这就是采集器上报的 `host.name`；否则请将其设置为 **主机** 下显示的名称。

### 在云账户中

AWS 账户、Azure 订阅或 Google Cloud 项目旁边没有可供代理依附的采集器，而 OneUptime 无需代理也能读取它（参见 [云账户](#云账户)）。负责修复的云 AI 代理运行在该账户自身之中，只需在账户页面上运行一条命令即可设置，无需 compose 文件，也无需 `.env`：

1. 在“云 → 账户”下打开该账户，然后在其 **概览** 的 **AI 代理** 卡片中选择 **让 AI 修复问题**。
2. 回答唯一的问题——**AI 可以做到哪一步？** 选择默认的 **先询问我** 会将 **修复** 设为 **请求批准**，选择 **自行修复低风险问题** 则会将其设为 **自动**。**更多字段** 中包含其余设置：AI 可以进行哪些更改、AI 绝不能更改的资源、仅更改带有 `oneuptime-ai=allow` 标签的资源、**跳过批准**、读取账户的日志，以及在其他地方运行代理所需的变量。
3. 在云平台自带的 Shell 中登录该账户，然后运行它显示的命令。该命令会根据已开启的更改写出代理的角色并启动代理，代理会在几分钟内自行连接：无需粘贴任何内容。如果它没有连接，其日志会说明原因（参见 [日志和状态](#日志和状态)）。

| 云 | 在何处运行 | 命令创建的内容 |
| -------------------- | ------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| AWS 账户 | AWS CloudShell | 一个 CloudFormation 堆栈 `oneuptime-ai-agent`，它运行一个 ECS Fargate 任务。其任务角色只能代入写入角色 `OneUptimeAiAgentWrite`，该角色持有已开启更改的权限。它连接时使用的密钥保存在 Secrets Manager 中，只有 ECS 会读取。 |
| Azure 订阅 | Azure Cloud Shell | 资源组 `oneuptime-ai-agent` 中的一个 Container App `oneuptime-ai-agent`，其自身的托管标识只能读取。每项更改都以另一个用户分配的托管标识 `oneuptime-ai-agent-write` 运行；它在订阅上持有一个自定义角色，具有已开启更改的权限，并且只附加到代理的 Container App 上：代理为每项更改请求它的令牌。它连接时使用的密钥保存为 Container Apps 机密。在 **更多字段** 的 **代理的运行位置** 中，可以改为选择一台小型虚拟机，适用于无法使用 Container Apps 的订阅：运行 Ubuntu 的 `oneuptime-ai-agent`，规格为 `Standard_B1s`，位于安全组不允许任何入站流量的专用网络中。它自己的标识只读取，写入标识只附加到它，它每次启动时从只有该标识能读取的专用 Key Vault 中读取密钥。 |
| Google Cloud 项目 | Google Cloud Shell | 一台运行 Container-Optimized OS 的 `e2-micro` 类型 Compute Engine 虚拟机 `oneuptime-ai-agent`，位于没有任何防火墙规则的专用网络中，因此任何东西都无法连接到它。它以服务账号 `oneuptime-ai-agent` 的身份运行，该服务账号只能读取。每项更改都以第二个服务账号 `oneuptime-ai-agent-write` 的身份运行，该账号在项目上持有一个自定义角色，具有已开启更改的权限；代理只为这一项更改请求它的令牌，有效期 15 分钟。它连接时使用的密钥保存在 Secret Manager 中，只有代理自己的服务账号可以读取，再次运行该命令会销毁密钥的旧版本。虚拟机每次启动时读取该密钥，从不将其保存在磁盘或元数据中。在 **更多字段** 的 **代理的运行位置** 中，可以改为选择始终分配 CPU 的 Cloud Run 服务，适用于不允许任何虚拟机拥有外部 IP 地址的项目。 |

要在其他地方运行代理，请使用 **更多字段** 中列出的变量部署其镜像，并给它与命令相同的东西：

- **AWS：** 一个只能代入写入角色 `OneUptimeAiAgentWrite` 的角色，写入角色信任该角色并拥有已开启更改的权限。
- **Azure：** 一个只读的专属托管标识，以及附加到其运行位置的写入标识 `oneuptime-ai-agent-write`。
- **Google Cloud：** 一个只读的服务账号，以及它对写入服务账号 `oneuptime-ai-agent-write` 的 Service Account Token Creator（`roles/iam.serviceAccountTokenCreator`）角色。

该命令只在为其编写的账户中有效：在 AWS 上，如果 Shell 登录的是另一个账户，它不会创建任何内容；Azure 和 Google Cloud 的命令则会在每次调用时指明其订阅或项目。它会设置 `ONEUPTIME_AI_INVESTIGATION=true`、根据您的回答设置 `ONEUPTIME_AI_FIXES`、设置 `ONEUPTIME_AI_ALLOW_WRITES=true`，并将 `ONEUPTIME_AI_CLOUD_ACCOUNT_ID` 设为为其编写命令的账户。代理按其云所报告的所在账户注册，从不向 OneUptime 添加账户：如果在与其命令不同的账户中启动，它会被拒绝，为其编写命令的账户会在其页面上说明原因；如果在项目的任何连接都不读取的账户中启动，它同样会被拒绝，其日志会说明这一点。

该命令包含一个仅为此账户的代理创建的密钥，位于 `ONEUPTIME_AI_AGENT_KEY` 中，而不是项目的遥测摄取密钥：它只连接该代理，不连接其他任何东西，也不发送遥测数据。在代理用它连接之前，它在一天内有效，之后请再次打开 **让 AI 修复问题** 获取新密钥；代理一旦用它连接，之前的密钥即失效。只有可以重置代理并编辑该账户的人才能获得密钥。在这些密钥之前设置的代理会继续使用摄取密钥连接，直到再次运行其设置命令；此后，摄取密钥将无法再连接它。账户的 **动态** 会显示代理何时使用新密钥连接以及由谁创建，并记录被 OneUptime 拒绝的代理及其自称的运行位置。在这些密钥之前设置的代理改用自己的密钥时，该条目还会列出它之前用来连接的摄取密钥：该密钥仍会为整个项目发送遥测数据，如果它是专为此代理创建的，请将其删除。

**AWS Organization 的所有账户。** 对于读取 AWS Organization 的连接所找到的 AWS 账户，**让 AI 修复问题** 还会询问 **哪些账户？** 选择 **组织的所有账户** 会生成一条在组织管理账户的 AWS CloudShell 中运行的命令。CloudFormation StackSet `oneuptime-ai-agent` 会在每个成员账户中设置同样的代理，角色相同，因此最小权限也相同；由于成员账户可能没有默认 VPC，代理运行在一个不允许任何流量进入的专属小型网络中。StackSets 从不部署到管理账户，因此管理账户会获得自己的堆栈 `oneuptime-ai-agent`。每个代理仍使用自己账户的密钥连接：对话框会为你可以编辑的每个账户创建密钥，并列出被排除的账户；每个成员账户的堆栈都将自己的密钥作为参数保存，在密钥所属账户以外的账户中运行的代理会被拒绝。所有代理都运行在 US East (N. Virginia)，即 `us-east-1`（在 AWS GovCloud 和中国则为 CloudShell 自身所在区域），因此从任何区域再次运行该命令都会更新同一个 StackSet。对话框会列出每个账户及其代理的状态：**已连接**、**离线** 或 **正在等待**，`aws cloudformation list-stack-instances` 可显示每个成员账户的堆栈。之后加入组织的账户还没有密钥：在 OneUptime 读取到它之后再次运行该命令即可。要移除这些代理，请先用 `aws cloudformation delete-stack-instances --no-retain-stacks` 删除 StackSet 的堆栈，再删除 StackSet 和管理账户的堆栈。

要更改任何内容，请再次运行该命令：再次打开 **让 AI 修复问题**，或在账户的 **AI 代理** 页面上选择 **更改**，然后运行它写出的命令。角色始终只持有已开启的更改。云账户的 **人工智能** 部分有两个页面：**活动** 和 **AI 代理**；代理的费用见 [连接云账户](/docs/telemetry/cloud-accounts#让-ai-修复问题)。在 **活动** 下，账户的 **动态** 会记录代理的连接或重置，以及对 OneUptime AI 在其中可以做什么的每一次更改，并记下更改者。

### 连接到 OneUptime

代理使用 **与采集器上报的相同标识** 进行注册——`DOCKER_HOST_NAME`、`PROXMOX_CLUSTER_NAME`、`CEPH_CLUSTER_NAME`、`OPENSTACK_CLOUD_NAME`……（可用 `ONEUPTIME_AI_AGENT_RESOURCE_NAME` 覆盖）——因此它服务的正是采集器遥测数据所创建的资源。如果 OneUptime 中还没有该名称的资源，注册会创建它，所以与采集器不同的名称会让您得到第二个空资源，而不是一个错误。数据库在设置了 `DATABASE_SERVER_ID` 时按它注册，否则按其引擎、地址和端口注册；不是本项目数据库的 `DATABASE_SERVER_ID` 会被拒绝。XCP-ng 资源池按其 XAPI UUID `XCP_NG_POOL_ID`（即其遥测数据携带的标识）注册；该值为空时，则按其读取令牌能看到的唯一资源池注册。不是 UUID 的标识会被拒绝，能看到多个资源池的令牌需要设置 `XCP_NG_POOL_ID`。

如果采集器仍在使用默认名称（`docker-host`、`podman-host`、`docker-swarm`、`proxmox-cluster`、`vmware-vcenter`、`ceph`、`openstack`），那么使用该默认值安装的每个资源都会上报到 OneUptime 中的同一个资源，发给它的命令可能会到达其中任何一个。代理会在日志中对此发出警告；请在采集器和代理上为每个资源设置唯一的名称。

它使用 `ONEUPTIME_AI_AGENT_KEY`、`ONEUPTIME_INGESTION_KEY`、`ONEUPTIME_API_KEY`、`ONEUPTIME_TELEMETRY_INGESTION_KEY` 和 `ONEUPTIME_SERVICE_TOKEN` 中第一个已设置的值进行身份验证——对云 AI 代理来说是其设置命令设置的专属密钥，否则是采集器已经设置的项目遥测摄取密钥——并获得自己的密钥。它的所有调用都是发往 `<ONEUPTIME_URL>/resource-ai-agent-ingest/…` 的 HTTPS `POST`：它在启动时注册一次，每 30 秒发送一次心跳（在最后一次心跳后的 5 分钟内都算在线），请求工作并等待（OneUptime 会将每个请求保留最多 25 秒，一旦有命令为该代理排入队列就立即响应，因此空闲的代理大约每分钟请求两次；在会更早关闭请求的代理服务器后面，代理会缩短等待时间，或每 3 秒请求一次），并在停止时注销。当第一个代理在线时，具有相同标识的第二个代理会被拒绝：正常停止的容器会注销，因此替代它的代理会立即被接纳，而在崩溃或被 kill 之后，从第一次被拒绝起，旧代理只要 40 秒内没有发送任何请求，替代者就会接替它。如果 10 分钟后仍被拒绝，说明另一个正在运行的代理在使用相同的标识：代理会记录一条说明此情况的错误，并改为每 5 分钟才请求一次，直到您为每个资源设置各自的名称或停止另一个代理。一个项目最多容纳 250 个资源 AI 代理，每小时最多注册 30 个新代理。达到 250 个后，7 天内没有消息的代理会被删除，为新代理腾出位置（资源会保留其 AI 设置，这样的代理回来后只需重新注册）。

**调查** 对每个资源从一开始就是开启的，因此代理一连接，OneUptime AI 就会借助它进行调查。除此之外，AI 可以在资源上做什么由代理自己的设置决定（参见 [AI 可以做什么，由代理设置](#ai-可以做什么由代理设置)）。两个设置都没有指定的代理会使用其默认值：它为自己的资源开启 **调查**，如果允许写入（`ONEUPTIME_AI_ALLOW_WRITES=true`），则将 **修复** 设为 **请求批准**，否则设为 **关闭**。这些默认值只适用于没有人在 AI 代理页面上选择过 AI 设置的资源：有人在那里保存的设置会保持不变，直到代理的配置指定它们，所以有人关闭了 **调查** 开关的资源会保持关闭。早于这些设置的代理不会上报其中任何一个，而是像以前一样由 AI 代理页面设置。

AI 代理页面同一个 **⋯** 菜单中的 **重置代理** 会在您确认后让 OneUptime 忘记代理的密钥；持有该密钥的任何对象都会被拒之门外，真正的代理会在几分钟内重新注册。代理需要与其镜像版本相同或更新的 OneUptime 服务器。

云 AI 代理不会自行重新注册：**⋯** 菜单中的 **重置代理** 也会撤销其设置命令中包含的密钥，因此在您再次运行该命令之前，它会保持断开。账户的 **AI 代理** 页面上的 **更改** 会显示该命令，并附带新的密钥。

### AI 可以做什么，由代理设置

调查和修复在代理运行的地方设置——在它与采集器共享的 `.env` 中，或在其容器的环境中——OneUptime 会遵循这些设置：

| 变量 | 默认值 | 作用 |
| ---------------------------- | ------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `ONEUPTIME_AI_INVESTIGATION` | 空 | `true` 让 AI 在调查时运行下面的只读命令；`false` 让它只使用 OneUptime 已有的数据。为空：开启。 |
| `ONEUPTIME_AI_FIXES` | 空 | AI 应用修复的方式：`off`、`ask-for-approval`、`automatic` 或 `bypass-approval`（参见 [修复模式](#修复模式)）。除 `off` 以外的任何模式还需要 `ONEUPTIME_AI_ALLOW_WRITES=true`，而 `off` 即使设置了它也会让代理保持只读。为空：代理允许写入时为 `ask-for-approval`，否则为 `off`。 |

例如，要让 AI 应用修复并由人批准每一项：

```bash
ONEUPTIME_AI_INVESTIGATION=true
ONEUPTIME_AI_FIXES=ask-for-approval
ONEUPTIME_AI_ALLOW_WRITES=true
```

然后重启代理（`docker compose up -d`，或者对于 Docker 或 Podman 主机，在设置好这些值后重新运行采集器的 `install.sh`）。代理在注册时和每次心跳时都会上报这两个设置，OneUptime 会立即将它们应用到资源上。随后，资源的 AI 代理页面会以只读方式显示它们：**更改** 不会保存任何内容，而是显示您所选选项对应的这些行；在代理设置它们期间，OneUptime 会拒绝在其他任何地方——API、Terraform、主管理员——所做的更改。命令允许列表仍保留在页面上。代理无法读取的值会让该设置保持关闭，代理会在日志中记录是哪一个。

## 调查可以运行什么

调查只会运行 **Read** 命令：它们只查看资源，不做任何更改。OneUptime AI 会看到与事件或警报关联（通过其监视器和遥测，每个信号最多 10 个）、AI 代理已连接（云账户不需要代理）且 **调查** 开关已开启的资源，并运行调查所需的任意数量的命令，每条命令都像其他证据一样被引用。每条命令都是带参数的一个程序——从不通过 shell，因此管道、重定向、`;`、`&&`、`$(…)` 和 `sudo` 都会被拒绝，并附带说明原因的消息。一条命令默认有 30 秒，最多 2 分钟，其输出在代理上限制为 1024 KB。这些输出在交给 OneUptime AI 之前不会被截断：较长的输出会逐页显示——先显示前 40,000 个字符，其余的按需显示。如果代理没有领取某条命令，OneUptime AI 会在本次调查的剩余时间内停止向该资源发送命令。

每种资源可以读取的内容如下。这与 AI 自己获得的列表相同；不在列表上的一切都会被拒绝。

### Docker 和 Podman 主机

- 容器：`docker ps -a`（也可用 `-q`、`-n`、`-l`、`-s`、`--no-trunc`、`--filter`、`--format json`）、`docker container inspect web`、`docker inspect --type container web`、`docker top web`、`docker port web`、`docker diff web`。inspect 输出中的环境变量值会被遮盖后返回。
- 日志和活动：`docker logs --tail 200 web` 或 `docker logs --since 30m web`——必须提供最多 2000 的 `--tail` 或一个 `--since`（没有 `--tail` 时，`--since` 必须是最多 24h 的时长），且从不允许 `-f`；`docker stats --no-stream`；`docker events --since 30m --until 0s`（两个边界都必须提供，`--until` 以时长表示，因此时间窗口总是在过去结束）。
- 引擎：`docker info`、`docker version`、`docker system df`（`-v` 只能以表格形式：`-v --format json` 会打印每个构建步骤的命令行）、`docker images`、`docker image inspect nginx:1.27`、`docker network ls`、`docker network inspect bridge`、`docker volume ls`、`docker volume inspect data`。
- 只允许 `--format json`（列表可用 `table`），从不使用 Go 模板，也不使用 docker 的任何全局标志（`-H`、`--context`、`--config`……）：它们会让 CLI 指向另一个引擎。

Podman 主机通过 Podman 的 Docker 兼容 API 运行相同的 `docker` CLI 和相同的策略。

### Docker Swarm 集群

- 节点：`docker node ls`、`docker node ps node-1`、`docker node inspect node-1 --pretty`。
- 服务：`docker service ls`、`docker service ps web --no-trunc`、`docker service inspect web --pretty`（环境变量值会被遮盖后返回）、`docker service logs --tail 200 web`（必须提供最多 2000 的 `--tail` 或一个 `--since`——单独使用时为最多 24h 的时长——从不允许 `-f`）。
- 栈：`docker stack ls`、`docker stack ps shop`、`docker stack services shop`。
- 管理节点自己的引擎：`docker ps -a`、`docker container inspect web`、`docker logs --tail 200 web`、`docker stats --no-stream`、`docker info`、`docker version`、`docker network ls`，以及 Docker 主机的其余读取命令。

### Proxmox 集群

代理中没有 `pvesh`。命令按 `pvesh` 的语法编写——`get`（或 `ls`）加 API 路径，选项写成 `--name value`——代理会将其转换为恰好一次使用自身令牌的、发往 Proxmox VE API 的 `GET`。`--output-format json|json-pretty|text` 用于选择输出格式；不接受查询字符串，写入操作必须指明其节点（从不允许 `localhost`）。

- 集群：`pvesh get /version`、`pvesh get /cluster/status`、`pvesh get /cluster/resources --type vm`、`pvesh get /cluster/ha/status/current`、`pvesh get /cluster/log --max 50`、`pvesh get /cluster/tasks`、`pvesh get /nodes`，以及复制、备份、池和存储列表。
- 节点：`pvesh get /nodes/pve1/status`、`pvesh get /nodes/pve1/services`、`pvesh get /nodes/pve1/storage`、`pvesh get /nodes/pve1/disks/list`、`pvesh get /nodes/pve1/rrddata --timeframe hour`，以及该节点的网络、复制、APT 更新和 Ceph 状态。
- 任务和日志：`pvesh get /nodes/pve1/tasks --errors 1 --limit 20`、任务的状态和日志、`pvesh get /nodes/pve1/syslog --limit 200`、`pvesh get /nodes/pve1/journal --lastentries 200`。
- 客户机（虚拟机用 `qemu`，容器用 `lxc`）：`pvesh get /nodes/pve1/qemu`、`pvesh get /nodes/pve1/lxc`、`pvesh get /nodes/pve1/qemu/101/status/current`、`pvesh get /nodes/pve1/qemu/101/config`（cloud-init 密码等机密会被遮盖后返回）、待处理的更改、快照、`pvesh get /nodes/pve1/qemu/101/rrddata --timeframe hour`，以及 QEMU 客户机代理信息，例如 `pvesh get /nodes/pve1/qemu/101/agent/get-fsinfo`。
- 从不允许：`/access` 下的任何内容（用户、API 令牌、ACL）、控制台（`vncproxy`、`termproxy`、`spiceproxy`）、QEMU 监视器、客户机代理的 exec 和文件调用。

### VMware vCenter

先写命令，再写其标志，最后写名称或清单路径（govc 会忽略写在参数之后的标志）；`-dc DATACENTER` 用于选择数据中心。

- `govc about`、`govc datacenter.info`、`govc ls /DC/vm`、`govc find . -type m -runtime.powerState poweredOff`——vCenter 的版本和清单（`find` 只按名称、类型、健康状况和运行时属性过滤；`ls -json` 会被拒绝，因为它会加载所列每个对象的全部属性）。
- `govc vm.info web-01`、`govc host.info esx-01`、`govc datastore.info datastore1`、`govc pool.info /DC/host/cluster1/Resources`——电源状态、主机、客户机操作系统、IP 地址、VMware Tools、容量。`vm.info` 只能输出文本：`-json` 和 `-e` 会被拒绝，因为它们会打印虚拟机的 `extraConfig`，cloud-init 数据和密码就存放在那里。
- `govc events -n 50 /DC/vm/web-01`、`govc tasks -n 50`——最近的事件和任务（最多 500，从不允许 `-f`）。
- `govc metric.sample -n 12 /DC/vm/web-01 cpu.usage.average`、`govc metric.ls /DC/vm/web-01`、`govc object.collect -s /DC/vm/web-01 runtime.powerState`（仅限运行时和健康属性）、`govc host.service.ls -host esx-01`、`govc host.date.info -host esx-01`、`govc tags.ls`。
- 从不允许：连接、凭据、TLS 和调试标志（`-u`、`-k`、`-cert`、`-debug`、`-dump`……）、客户机操作（`guest.*`）、数据存储文件访问、`esxcli`、`env`，以及所有未列出的命令。

### OpenStack 云

代理中没有 `openstack` 二进制文件，也没有 shell。命令按 `openstack` 的语法书写——命令的词，然后是 ID，再是形如 `--name value` 的选项——代理会用自己的凭据，把它转换成发往能回答它的服务（Nova、Neutron、Cinder、Glance、Placement 或 Keystone）的恰好一个 `GET`。`-f table|json` 选择输出格式，`--os-region-name REGION` 选择另一个区域。`--name=value` 会被拒绝，`-c` 也是。ID 必须是 ID：列表会打印它们，而名称从不会被查找。

- 实例：`openstack server list --all-projects --limit 50 --host compute-01`，可用 `--status`、`--name`、`--project`、`--availability-zone` 和 `--changes-since` 缩小范围；`openstack server show 358ee736-ba74-40ba-a0f6-0a1f8d6c2b11` 和 `openstack server event list 358ee736-ba74-40ba-a0f6-0a1f8d6c2b11`，后者会给出实例上发生的每件事背后的请求（`req-...`），再用该请求的 ID 执行 `server event show`。
- 计算与容量：`openstack compute service list`、`openstack hypervisor list`、`openstack aggregate list`、`openstack availability zone list`、`openstack flavor list`、`openstack resource provider list`，以及带 ID 的 `hypervisor show`、`resource provider show`、`resource provider usage show` 和 `resource provider inventory list`。
- 网络：`openstack network agent list`、`openstack network list`、`openstack subnet list`、`openstack router list`、`openstack floating ip list`、`openstack ip availability list`，除最后一项外都可以带 ID 使用 `show`；带 ID 的 `port show`，以及 `openstack port list --limit 50 --host compute-01`，并配合 `--server`、`--network`、`--router`、`--device-id`、`--host` 或 `--project` 之一。
- 存储与镜像：`openstack volume service list`、`openstack volume backend pool list`、`openstack volume list --all-projects --limit 50`、`openstack volume snapshot list --all-projects --limit 50`、`openstack volume backup list --all-projects --limit 50`、`openstack image list`，以及带 ID 的 `volume show` 和 `image show`。
- 云可能没有运行的服务，仅在其目录中列出时可用：Manila 的 `openstack share list --all-projects --limit 50`、`openstack share service list` 和 `openstack share pool list`；Designate 的 `openstack zone list --all-projects --limit 50`，以及用于某个区域记录集的 `openstack recordset list f5201d9a-2f25-4b1c-a253-405f7f357742 --all-projects`；Swift 的 `openstack container list`，它只涉及该凭据自己所在的项目；Trove 的 `openstack database instance list`，涉及所有项目，只有管理员才可以；以及用于 Gnocchi 积压和处理器的 `openstack metric status`。
- 云的结构：`openstack endpoint list`、`openstack service list`、`openstack region list`、`openstack project list`、`openstack domain list`，以及带 ID 的 `project show`。
- 跨租户的列表必须写明 `--limit N`（最大 200），并用 `--marker ID` 继续。其他每个列表除非另有说明，否则最多 100 行，并会说明是否还有更多。代理从不自行跟随 `next` 链接。
- 从不允许：任何会更改云的操作——只有[修复](#openstack-云上的修复)才会这样做——Keystone 的用户、凭据、角色分配和令牌、控制台和控制台日志、Barbican 的机密、`--os-cloud` 以及其他所有登录或端点选项。

实例的 `user_data`、其管理员密码、镜像的 `direct_url`、卷的 `provider_auth` 以及其他任何标记为机密的内容，在输出到达模型或日志之前都会被遮盖。

停止的 `nova-compute` 会让其实例仍显示为 `ACTIVE`，因此调查应依据服务的 `state`（`down`）和实例的 `host_status`（`UNKNOWN`）。

调查不是从零开始的。对于关联到某个云的事件或警报，OneUptime AI 会得知该云的页面在 **需要关注** 下列出的内容：已宕机的服务，以及出现问题的主机、实例、卷和池。如果事件的序列指明了某个部分，它还会得知该部分一旦出问题会连带影响什么（其影响范围：实例、项目、Kubernetes 节点和主机）、哪些属性可以筛选出该部分的日志，以及当时前后云上发生了哪些变更。

之后它会沿着一个请求追查。`server event list` 会打印每个操作的请求 ID，而 `search_logs` 把该 ID 作为属性（`openstack.request_root_id`）来读取每个服务写下的与之相关的内容。报告会引用它运行的每条命令及其输出，就像对 `kubectl` 所做的那样。日志需要[服务日志](/docs/telemetry/openstack#服务日志)配置，变更需要[生命周期事件](/docs/telemetry/openstack#生命周期事件)：没有它们，这些读取会返回空结果。

### XCP-ng 资源池

代理中没有 `xo-cli` 二进制文件，也没有 shell。命令按 xo-cli 的 REST 语法（xo-cli 0.32）书写：`rest get`、Xen Orchestra REST API 的一个路径，然后是形如 `name=value` 的选项。代理会把它转换成恰好一个 `GET`，发往 `/rest/v0`（Xen Orchestra 6.9 或更高版本），使用的是持有内置 **Read only** 角色副本的 Xen Orchestra 用户的令牌。在运行任何内容之前，以及此后每 5 分钟，它都会向 Xen Orchestra 询问该令牌属于谁、该用户可以做什么：管理员的令牌，或其角色允许任何更改的用户的令牌，什么都不会运行。资源池对象的列表会被筛选到此资源池，另一个资源池的对象永远不会被打印。`fields=` 选择属性，`filter=` 用 Xen Orchestra 自己的筛选语法缩小列表，`limit=` 限制其数量。

- 资源池及其主机：`xo-cli rest get pools`、`xo-cli rest get pools/b7569d99-30f8-178a-7d94-801de3e29b5b`、`xo-cli rest get hosts fields=name_label,power_state,enabled,version`、`xo-cli rest get hosts/a1b2c3d4-0000-4e5f-8a9b-0c1d2e3f4a5b/missing_patches` 和 `xo-cli rest get hosts/a1b2c3d4-0000-4e5f-8a9b-0c1d2e3f4a5b/stats granularity=minutes`。
- 虚拟机：`xo-cli rest get vms fields=name_label,power_state filter=power_state:Halted`、`xo-cli rest get vms/613f541c-4bed-fc77-7ca8-2db6b68f079c`、`xo-cli rest get vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/stats granularity=seconds`、`xo-cli rest get vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/vdis`，以及其快照（`xo-cli rest get vm-snapshots`）和模板。
- 存储：`xo-cli rest get srs fields=name_label,SR_type,physical_usage,size`、`xo-cli rest get pbds fields=attached,host,SR filter=!attached?`（列出存储库中未能接入的 PBD）、`xo-cli rest get vdis` 和 `xo-cli rest get vbds`。
- 出了什么问题：`xo-cli rest get alarms`、`xo-cli rest get messages fields=name,body,time limit=50`、`xo-cli rest get tasks filter=status:failure`，以及对象自己的告警、消息和任务（`xo-cli rest get vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/alarms`）。
- 备份：`xo-cli rest get backup-jobs`、`xo-cli rest get backup-logs filter=status:failure limit=20`、`xo-cli rest get restore-logs` 和 `xo-cli rest get schedules`。
- 网络：`xo-cli rest get networks`、`xo-cli rest get pifs` 和 `xo-cli rest get vifs`。
- 从不允许：Xen Orchestra 的用户、组、角色和权限，它的服务器、插件、代理服务器、远程存储和备份存储库，下载（虚拟机的导出、主机的日志），查询字符串，或对保存机密或自由格式数据的属性使用的 `filter`（`other_config`、`xenStoreData`、`device_config`，以及任何名称像密码、令牌或密钥的属性），这样筛选就永远无法一次一个答案地读出机密；以及 xo-cli 自己的选项（`--url`、`--allowUnauthorized`、…）。

答案以缩进的 JSON 返回，每次返回完整的条目。虚拟机的 cloud-init 数据、PBD 的 `device_config` 密码、URL 中备份远程存储的密码、预共享密钥和裸露的 Xen Orchestra 令牌，在输出到达模型或日志之前都会被遮盖。

### Ceph 集群

- 集群：`ceph status`（或 `ceph -s`）、`ceph health detail`、`ceph df detail`、`ceph versions`、`ceph progress`、`ceph quorum_status`、`ceph log last 100`。
- OSD：`ceph osd tree`、`ceph osd df`、`ceph osd perf`、`ceph osd stat`、`ceph osd dump`、`ceph osd blocked-by`、`ceph osd find 3`、`ceph osd metadata 3`、`ceph osd ok-to-stop 3`、`ceph osd safe-to-destroy 3`。
- 池和归置组：`ceph osd pool ls detail`、`ceph osd pool stats`、`ceph osd pool get rbd size`、`ceph pg stat`、`ceph pg dump_stuck`、`ceph pg 1.2f query`、`ceph pg ls-by-osd 3`。
- 守护进程、崩溃和 cephadm：`ceph mon stat`、`ceph mgr services`、`ceph mgr module ls`、`ceph fs status`、`ceph mds stat`、`ceph balancer status`、`ceph crash ls`、`ceph crash stat`、`ceph orch ps`、`ceph orch ls`、`ceph orch host ls`、`ceph orch device ls`。
- 添加 `--format json`（或 `-f json`、`json-pretty`、`plain`）可获得结构化输出。不接受其他任何选项——从不允许 `-c`、`--keyring`、`--id`、`--admin-daemon`、`-i`、`-o` 或 `-w`——并且 `auth`、`config-key`、`config`、`tell` 和 `daemon` 从不运行。

### 数据库服务器

`db` 不是一个程序：它指的是固定诊断目录中的一项操作，代理通过数据库自己的驱动程序在只读会话中运行它，并为每条语句设定时间限制。OneUptime AI 从不编写 SQL、Redis 命令或 MongoDB shell 代码。标志只有长格式（`--limit 20` 或 `--limit=20`）。

- `db ping`、`db version`——服务器是否响应、其版本和运行时间。
- `db sessions --limit 20`（也可用 `--state active`、`--user`、`--database`；`db current-ops` 与之相同）——会话以及每个会话正在运行的内容。
- `db long-queries --min-seconds 30`、`db blocking`、`db locks`——慢语句，以及谁在等待锁、谁持有锁。
- `db replication`、`db connections`、`db database-sizes`、`db table-sizes --limit 20`、`db top-statements --limit 10`——复制延迟、相对于上限的连接数、空间和时间花在了哪里。
- `db settings work_mem`（或全部设置）——从不读取 `requirepass` 之类的凭据设置。
- 引擎报告：`db slowlog`、`db info memory`、`db innodb-status`、`db memory`、`db keyspace`。

输出中的查询文本会被规范化——每个字符串和数字字面量都会变成 `?`——因此语句中您客户的数据永远不会到达 OneUptime。

### 主机

- 服务：`systemctl status nginx --no-pager -n 50`、`systemctl is-active nginx`、`systemctl list-units --failed --no-pager`、`systemctl list-timers --all`、`systemctl show nginx -p ActiveState,SubState,Result,NRestarts`（`-p` 是必需的，并且只允许单元状态属性——从不允许 `Environment`，也从不允许单元文件）。
- 日志：`journalctl -u nginx -n 200 --no-pager`——每次读取都需要 `-n`（最多 2000）或 `--since`，从不允许 `-f`；也可用 `-p err`、`-k`、`-b`、`--until`、`-g`、`-t`、`-o short-iso|json`；`journalctl --list-boots`、`journalctl --disk-usage`。
- 资源：`uptime`、`free -m`、`df -h`、`df -i`、`lsblk -f`、`uname -a`、`hostnamectl`、`timedatectl`、`dmesg -T --level=err,warn`。
- 进程：`ps aux --sort=-%cpu`、`top -b -n 1 -o %MEM`。命令行上的密码会被遮盖后返回。
- 网络：`ss -tulpn`、`ss -s`、`ip -br addr`、`ip route`、`ip route get 1.1.1.1`。
- 内核计数器：`cat /proc/loadavg`、`cat /proc/meminfo`、`cat /proc/pressure/memory`、`cat /etc/os-release`——`cat` 只读取一小份 `/proc` 文件列表和 `/etc/os-release`，不读取其他任何内容。
- 每条命令一个程序，按名称指定且不带路径：从不使用 shell、`sudo` 或任何其他程序。

### 云账户

OneUptime 会通过账户的只读连接，亲自实时读取 AWS 账户、Azure 订阅或 Google Cloud 项目（参见 [连接云账户](/docs/telemetry/cloud-accounts)）：这些读取在 OneUptime 上运行，不需要代理，因此无论关联的账户中是否运行着云 AI 代理，调查都会读取它。一条命令是 `cloud`，加上固定目录中的一项操作和一个资源的 ID，写法与账户清单中列出的完全一致：例如 ARN `arn:aws:ecs:us-east-1:123456789012:service/prod/web`、Azure 资源 ID `/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/prod/providers/Microsoft.Web/sites/web`，或 Google Cloud 完整资源名称 `//run.googleapis.com/projects/my-project/locations/us-central1/services/web`。从不会有 `aws`、`az` 或 `gcloud` 命令，并且标志只能使用长格式，每个只能给出一次。

- `cloud describe RESOURCE`——资源的实时设置和状态。在 AWS 上，不属于 ECS 服务、EC2 实例、RDS 实例、Aurora 集群、Auto Scaling 组、Lambda 函数、Lambda 别名、SQS 队列、目标组或负载均衡器的资源，会从 OneUptime 保存的该账户最近一次读取的副本中读取，并标记为 NOT LIVE。
- `cloud recent-events RESOURCE [--hours N] [--limit N]`——平台最近对该资源做了什么：部署和服务事件、RDS 事件、扩缩活动、资源健康状况和活动日志条目（`--hours` 默认为 6，最多 72）。
- `cloud target-health RESOURCE`——仅限 AWS：目标组或负载均衡器将哪些后端视为健康，以及其他后端为何不健康。
- `cloud quota-usage RESOURCE [--limit N]`——账户在资源所在区域中针对该资源所属服务的用量与其限额的对比。
- `cloud read-logs RESOURCE [--filter TEXT] [--minutes N] [--limit N]`——资源的日志行，按从新到旧排列，给出 `--filter` 时只返回包含它的日志行（`--minutes` 默认为 60，最多 1440）。日志行可能包含客户数据，因此在有人开启 **让 AI 修复问题** 中 **更多字段** 下的 **允许 AI 在调查期间读取此账户的日志** 之前，这项读取一直是关闭的；该设置会立即保存，无需运行命令。
- `cloud whoami`——在云 AI 代理上运行的一种读取：它所操作的账户、它是否可以更改任何内容，以及可以进行哪些更改。代理状态旁边 **⋯** 菜单中的 **测试连接** 会运行它。
- `cloud dry-run CHANGE RESOURCE [--flag value]`——另一种在云 AI 代理上运行的读取：按其将要运行的样子写出的更改，只检查而不执行。代理会像执行更改前那样检查它（它的写入权限、它可以进行的更改、账户、要求的标签、资源的状态以及扩缩的上下限），读取更改将替换的值，并在执行更改的调用之前停下。它会回答更改是否会运行、会替换什么以及如何撤销，或者为什么会被拒绝。

`--limit` 默认为 50 行，最多 200 行。一次读取的结果会在 64 KB 处按行截断，每个账户每分钟最多进行 30 次实时读取。在云资源页面上打开的询问 AI，也会在该资源的账户上运行这些读取。

## 修复的工作方式

在您开启之前，修复一直是关闭的，开启需要代理上的两项设置：将 `ONEUPTIME_AI_FIXES` 设为 `off` 以外的模式（参见 [AI 可以做什么，由代理设置](#ai-可以做什么由代理设置)），以及 `ONEUPTIME_AI_ALLOW_WRITES=true`（参见 [代理上的写入权限](#代理上的写入权限)）。只有其中一项不会改变任何东西。早于 `ONEUPTIME_AI_FIXES` 的代理会改为从资源的 AI 代理页面获取 **修复**。修复还需要为项目启用 AI（项目设置 → 人工智能 → AI Features 下的 **启用 AI**），除非有人关闭了它，否则它是启用的。关闭它会立即停止 OneUptime AI 发送的每一条命令，包括已批准计划的下一条命令和回滚；只有代理状态旁边 **⋯** 菜单中的 **测试连接** 仍会运行。新内容是否会被修复，取决于两个项目开关：**自动修复新事件** （在 **事件 → 人工智能 → 设置** 上）和 **自动修复新警报** （在 **警报 → 人工智能 → 设置** 上）默认关闭，在其中一个开启之前，不会修复该类别的任何新内容。**修复** 一行位于 **AI 代理** 页面，会显示两者的状态，并为每个关闭的开关提供链接。

当 **启用 AI** 被关闭时已持有命令的代理，会在下一次心跳时被告知停止：尚未开始的命令不会开始，云 AI 代理也永远不会发送尚未发送的更改。

### 修复模式

修复具有与 Kubernetes 集群上相同的四种模式——`ONEUPTIME_AI_FIXES` 将它们写作 `off`、`ask-for-approval`、`automatic` 和 `bypass-approval`：

- **关闭** ——AI 只进行调查。
- **请求批准** ——在根本原因分析之后，OneUptime AI 会用读取命令进行诊断，并制定能解决该原因的最小计划，例如 `docker restart web`。计划会连同其理由、预期效果和回滚方案显示在事件或警报上；有人一键批准后，OneUptime 会严格运行这些命令。
- **自动** ——安全的更改（**SafeWrite**）会自行运行；风险较高的更改（**RiskyWrite**）会被提出以供批准，除非资源的命令允许列表写明了它的确切形式。
- **跳过批准** ——策略允许的每项更改，包括风险较高的更改，都会自行运行。始终需要人的更改仍会等待人。如果项目要求风险较高的修复由两人批准，风险较高的更改会改为提交给他们批准。

修复运行后，OneUptime 会观察事件或警报的监视器。如果它们没有恢复，计划的回滚就会运行，OneUptime AI 会参考失败的尝试再制定一个计划——每个事件或警报最多两轮。在 **自动** 模式下，第二轮会请求批准；在 **跳过批准** 模式下，它同样会自行运行。无人值守的修复设有每个资源每小时三次的熔断：超过这个次数，或者在 OneUptime AI 的另一轮无人值守修复仍在更改或验证同一资源时，本轮会提出其计划以供批准，而不是直接运行。

一个事件或警报只会获得一条 AI 修复通道。当它关联到已开启修复的 Kubernetes 集群时，运行的是该集群的修复轮次，而不是任何资源的轮次。否则，第一个已开启修复且代理就绪的关联资源会获得该轮次，顺序为：Docker 主机、Podman 主机、Docker Swarm 集群、Proxmox 集群、VMware vCenter、Ceph 集群、数据库服务器、主机、AWS 账户、Azure 订阅、Google Cloud 项目、OpenStack 云、XCP-ng 资源池。该轮次只会更改这一个资源。

### 安全、风险较高和从不允许

| 级别 | 含义 | 何时运行 |
| -------------- | ------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------ |
| **Read** | 查看资源，不做任何更改 | 在调查和修复轮次中，始终运行 |
| **SafeWrite** | 对恰好一个具名对象的可逆更改：重启一个容器、启动一台虚拟机、把一个 OSD 标记为 in、重启一个单元 | 在 **自动** 和 **跳过批准** 中自行运行；在 **请求批准** 中批准后运行 |
| **RiskyWrite** | 可能让某些东西停摆或改变正在运行内容的更改：停止、kill、关机、缩容到零、新镜像、同时操作多个对象 | 在 **跳过批准** 中自行运行，或在 **自动** 中当允许列表写明它时自行运行；否则批准后运行 |
| **Denied** | 其他一切——尤其是任何会运行代码、删除数据、读取凭据或策略不认识的内容 | 从不运行，即使有人批准也不运行 |

有些风险较高的更改在包括跳过批准在内的每种模式下都 **始终需要人**，任何允许列表条目都改变不了这一点——它们在下面的表格中有相应标注。

项目还可以要求由两人批准包含风险较高变更的修复；这时，即使有允许列表或跳过批准，风险较高的更改也不会自行运行：请参阅 [风险较高的修复由两人批准](/docs/ai/ai-sre#风险较高的修复由两人批准)。

### Docker 和 Podman 主机上的修复

| | 命令 |
| ------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **安全** | `docker restart web`（可以带 `-t 30`）、`docker start web`、`docker unpause web`——一个容器 |
| **风险较高** | `docker stop web`、`docker kill -s TERM web`（TERM、INT、HUP、QUIT、USR1、USR2 或 KILL）、`docker pause web`、`docker update --memory 1g web`（也包括 `--memory-swap`、`--memory-reservation`、`--cpus`、`--cpu-shares`、`--restart`、`--pids-limit`），以及 `docker restart web api`（多个容器） |
| **始终需要人** | — |
| **从不允许** | `docker exec web sh`、`docker run nginx`、`docker rm web`、`docker system prune`、`docker cp web:/etc/passwd .`、`docker compose up -d`、create、build、pull、push、login、commit、save、load、网络和卷的更改、swarm 命令，以及任何其他 `update` 标志 |

### Docker Swarm 集群上的修复

| | 命令 |
| ------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **安全** | `docker service update --force web`（滚动重启）、`docker service rollback web`、`docker service scale web=3`（扩缩到 1 或更多）——一个服务 |
| **风险较高** | `docker service scale web=0`、`docker service update --image nginx:1.27 web`、`docker service update --replicas 5 web`、`docker service update --limit-memory 1g web`（也包括 CPU 限制、预留和更新策略）、`docker node update --availability active node-1` |
| **始终需要人** | `docker node update --availability drain node-1`、`docker node update --availability pause node-1` |
| **从不允许** | `docker service rm web`、`docker stack deploy -c stack.yml shop`、`docker secret ls`、`docker node rm node-1`、`docker service update --env-add A=b web`（环境、挂载、机密、网络、端口、用户）、配置、节点提升和标签，以及 `docker restart web`——在管理节点上更改一个容器不算 Swarm 修复 |

就在更改运行之前，Docker、Podman 和 Docker Swarm AI 代理会在引擎中查找其目标，如果目标使更改超出其级别所述的范围，就会拒绝它：停止或 kill 一个用 `--rm` 启动的容器（docker 会删除它及其匿名卷）、启动一个由 `docker compose run` 创建的已停止一次性容器（其任务会再次运行），以及对 Swarm 作业服务（`replicated-job` 或 `global-job`：每次都会重新运行作业）的任何更新、扩缩或回滚。无论是谁批准的，这样的更改都会留给人处理。

### Proxmox 集群上的修复

修复是 `create` 加一个 API 路径——发往 Proxmox VE API 的一次 `POST`。`{type}` 对虚拟机是 `qemu`，对容器是 `lxc`。代理会跟踪修复启动的任务直到其停止，因此启动失败的客户机会作为失败的修复上报，并附带任务的日志。

| | 命令 |
| ------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **安全** | `pvesh create /nodes/pve1/qemu/101/status/start`、`pvesh create /nodes/pve1/lxc/102/status/start`、`pvesh create /nodes/pve1/qemu/101/status/resume`、`pvesh create /nodes/pve1/qemu/101/status/reboot`——一个客户机 |
| **风险较高** | `pvesh create /nodes/pve1/qemu/101/status/shutdown`、`pvesh create /nodes/pve1/qemu/101/status/stop`、`pvesh create /nodes/pve1/qemu/101/status/suspend`、`pvesh create /nodes/pve1/qemu/101/status/reset`，以及 `pvesh create /nodes/pve1/services/pveproxy/restart`（启动、重启或重新加载 pveproxy、pvedaemon、pvestatd、pve-ha-lrm、pve-ha-crm、spiceproxy、pvescheduler、pve-firewall、chrony、cron 或 postfix） |
| **始终需要人** | `pvesh create /nodes/pve1/qemu/101/migrate --target pve2`、`pvesh create /nodes/pve1/services/corosync/restart`（以及启动、重启或重新加载 `pve-cluster`） |
| **从不允许** | `pvesh set /nodes/pve1/qemu/101/config --memory 4096`（任何配置更改）、`pvesh delete /nodes/pve1/qemu/101`、`pvesh create /nodes/pve1/services/pveproxy/stop`（停止节点服务）、`pvesh create /nodes/pve1/status --command reboot`（节点重启或关机）、`pvesh create /nodes/pve1/stopall`、`pvesh create /nodes/pve1/qemu/101/snapshot --snapname before`、`pvesh get /access/users`、`pvesh create /nodes/pve1/qemu/101/vncproxy`、`pvesh create /nodes/pve1/qemu/101/agent/exec --command ls` |

### VMware vCenter 上的修复

每台虚拟机都要准确指定——最好使用其完整的清单路径，因为 govc 会把单纯的名称应用到任何文件夹中所有同名的虚拟机——而每台 ESXi 主机只按名称指定，因为路径可能指代整个集群。不允许通配符和托管对象引用（`vm-42`），并且标志要放在名称之前。

| | 命令 |
| ------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **安全** | `govc vm.power -on /DC/vm/web-01`、`govc vm.power -r /DC/vm/web-01`（通过 VMware Tools 正常重启客户机）——一台按清单路径指定的虚拟机 |
| **风险较高** | `govc vm.power -s web-01`（关闭客户机）、`govc vm.power -off web-01`、`govc vm.power -reset web-01`、`govc vm.power -suspend web-01`（`-force` 只能与 `-off` 或 `-reset` 一起使用）、`govc vm.power -on web-01 web-02`（多台虚拟机）、`govc vm.power -on web-01`（单纯的名称：所有名为 web-01 的虚拟机）、`govc host.maintenance.exit esx-01` |
| **始终需要人** | `govc vm.migrate -host esx-02 web-01`、`govc host.maintenance.enter esx-01` |
| **从不允许** | `govc vm.destroy web-01`（以及 create、clone、change、register）、`govc snapshot.create -vm web-01 before`、`govc guest.run -vm web-01 ls`、`govc vm.info -e web-01`、`govc env`、`govc host.esxcli -host esx-01 system version get`、设备和磁盘、数据存储文件访问、主机的添加、移除、重启和关机、权限、角色、会话和许可证 |

### Ceph 集群上的修复

每项修复都指定一个 OSD（`3` 或 `osd.3`）、PG（`1.2f`）、守护进程（按 `ceph orch ps` 列出的形式）、服务或崩溃报告。

| | 命令 |
| ------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **安全** | `ceph osd in 3`、`ceph osd unset noout`（也包括 norebalance、nobackfill、norecover、noscrub、nodeep-scrub、pause）、`ceph orch daemon restart osd.3`、`ceph pg scrub 1.2f`、`ceph pg deep-scrub 1.2f`，以及归档一份崩溃报告 |
| **风险较高** | `ceph osd out 3`、`ceph osd down 3`、`ceph osd set noout`、`ceph osd reweight 3 0.8`、`ceph pg repair 1.2f`、`ceph mgr fail`、`ceph orch daemon stop osd.3`、`ceph orch restart rgw.default`、`ceph crash archive-all`、`ceph balancer on` |
| **始终需要人** | `ceph osd set pause`（它会停止所有客户端 I/O）、`ceph osd pool set rbd size 3`（以及 `min_size`） |
| **从不允许** | `ceph osd purge 3`（以及 destroy、rm、lost、CRUSH 更改）、`ceph osd pool delete rbd`（以及创建、重命名或任何其他池设置）、`ceph auth ls`、`ceph config-key ls`、`ceph tell osd.3 injectargs --debug-osd 20`、`ceph --id admin status`、`config`、`daemon`、fs 和 mon 更改、`mgr module enable`、`orch apply`、`crash rm` |

### OpenStack 云上的修复

代理中没有 `openstack` 二进制文件。每项更改都是它所指明的、对云 API 的一次调用，使用的是代理专为更改保管、别无他用的凭据。一项更改只有一种写法，顺序如下：其他的标志顺序、缩写，或真实客户端也接受的标志都会被拒绝，因此人批准的内容、允许列表条目所指明的内容和实际运行的内容是同样的文字。代理在做出更改之前，会先读取它涉及的对象，读不到时则拒绝。

|                     | 命令 |
| ------------------- | -------- |
| **安全**            | `openstack server start 358ee736-ba74-40ba-a354-7ead413c5df6`、`openstack server reboot --soft 358ee736-ba74-40ba-a354-7ead413c5df6`、`openstack compute service set --enable compute-01 nova-compute`、`openstack network agent set --enable d7e6c5b4-a392-4180-b6f5-e4d3c2b1a098` |
| **风险较高**        | `openstack server reboot --hard 358ee736-ba74-40ba-a354-7ead413c5df6`、`openstack server migrate 358ee736-ba74-40ba-a354-7ead413c5df6`、`openstack server migrate live 358ee736-ba74-40ba-a354-7ead413c5df6`、`openstack compute service set --disable --disable-reason maintenance compute-01 nova-compute`、`openstack network agent set --disable d7e6c5b4-a392-4180-b6f5-e4d3c2b1a098` |
| **始终需要人**      | `openstack server evacuate 358ee736-ba74-40ba-a354-7ead413c5df6`——任意数量实例的撤离，在每种模式下，无论允许列表怎么写，因为 Nova 只有在主机宕机后才接受撤离 |
| **从不允许**        | `openstack server delete 358ee736-ba74-40ba-a354-7ead413c5df6`、`openstack volume delete 358ee736-ba74-40ba-a354-7ead413c5df6`、`openstack project delete 9aee824cac87464292adffc328de1662`、`openstack user list`、`openstack role add --user a --project b c`、`openstack quota set --instances 100 abc`、`openstack security group delete abc`、`openstack server set --state active 358ee736-ba74-40ba-a354-7ead413c5df6`、`openstack volume set --state available 358ee736-ba74-40ba-a354-7ead413c5df6`、`openstack compute service set --down compute-01 nova-compute`、`openstack server stop 358ee736-ba74-40ba-a354-7ead413c5df6`，以及此处未列出的所有命令 |

修复的卡片会按代理读取到的结果，说明一项更改涉及多少个实例和项目，以及具体是哪些：`openstack dry-run <change>` 就是这种读取，调查中也可以运行它。代理无法完整读取的撤离不会被提出。每项修复都会作为变更事件，出现在它涉及的每个部分的动态中，也出现在云的动态中，并注明是谁批准的。对于私密事件或警报，它只说明执行了一项修复。冷 `server migrate` 会让实例停留在 `VERIFY_RESIZE`，直到有人确认，OneUptime AI 从不会确认。

与其他资源不同，这里的修复默认关闭，直到您两次选择开启：仅设置 `ONEUPTIME_AI_ALLOW_WRITES=true` 会让 **AI 可以执行的操作** 保持关闭，并且在有了用于更改的凭据之前，它什么也做不了。[OpenStack 代理指南](/docs/telemetry/openstack#用于更改的凭据)说明了如何针对云的每种部署方式，创建权限最小的该凭据。

### XCP-ng 资源池上的修复

一项修复就是 `rest post` 加上一个对象的一个操作，例如 `vms/<uuid>/actions/start`：对 Xen Orchestra REST API 的一次 `POST`，使用第二个令牌 `ONEUPTIME_AI_XO_WRITE_TOKEN`（属于其角色允许这些修复的用户），且不使用其他任何东西。用读取令牌代替它会被拒绝。在更改之前，代理会用读取令牌读取该对象：另一个资源池的对象会被拒绝，已经完成的更改（启动一台正在运行的虚拟机）不会再做一次，而对象状态不允许的更改会说明应改为运行什么。随后它会在命令的时间限制内跟进 Xen Orchestra 的任务直到结束，并再次读取该对象，因此修复的输出以更改后的状态结尾。

|                     | 命令 |
| ------------------- | -------- |
| **安全**            | `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/start`（用 `hostId=<uuid>` 在指定主机上启动它）、`xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/resume`、`xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/unpause`、`xo-cli rest post pbds/4d3c2b1a-9f8e-4d7c-8b6a-5f4e3d2c1b0a/actions/plug`、`xo-cli rest post schedules/cf7249f8-d20b-494f-97f4-b1f32f94e780/actions/run`——一台虚拟机、一个 PBD 或一个备份计划 |
| **风险较高**        | `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/clean_reboot`、`xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/hard_reboot`、`xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/clean_shutdown`、`xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/hard_shutdown`、`xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/suspend`、`xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/pause`、`xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/snapshot name_label=before-fix`、`xo-cli rest post hosts/a1b2c3d4-0000-4e5f-8a9b-0c1d2e3f4a5b/actions/enable` |
| **始终需要人**      | `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/migrate hostId=a1b2c3d4-0000-4e5f-8a9b-0c1d2e3f4a5b`（迁移到同一资源池的另一台主机，存储保持不变）、`xo-cli rest post hosts/a1b2c3d4-0000-4e5f-8a9b-0c1d2e3f4a5b/actions/restart_toolstack` |
| **从不允许**        | `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/revert_snapshot`、`xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/clone`、`xo-cli rest post hosts/a1b2c3d4-0000-4e5f-8a9b-0c1d2e3f4a5b/actions/disable`、`xo-cli rest post hosts/a1b2c3d4-0000-4e5f-8a9b-0c1d2e3f4a5b/actions/evacuate`、`xo-cli rest post hosts/a1b2c3d4-0000-4e5f-8a9b-0c1d2e3f4a5b/actions/clean_shutdown`、`xo-cli rest post pbds/4d3c2b1a-9f8e-4d7c-8b6a-5f4e3d2c1b0a/actions/unplug`、`xo-cli rest delete vms/613f541c-4bed-fc77-7ca8-2db6b68f079c`、`xo-cli rest patch vms/613f541c-4bed-fc77-7ca8-2db6b68f079c`、`xo-cli rest get users`、`xo-cli vm.stop id=613f541c-4bed-fc77-7ca8-2db6b68f079c`，以及此处未列出的所有操作，包括资源池或存储库的操作 |

启动可以用关机撤销，挂起可以用恢复撤销，暂停可以用取消暂停撤销，修复的回滚就使用这些。快照会一直保留，直到有人删除它；迁移、接入 PBD、启用主机和重启工具栈都没有代理可以运行的撤销操作。写入令牌的 Xen Orchestra 角色是不可逾越的上限：[XCP-ng 代理的 README](https://github.com/OneUptime/oneuptime/tree/main/agents/XcpNgAgent#fixes) 列出了每项修复所需的权限。

### 数据库服务器上的修复

下面的 `12345` 是 `db sessions` 打印出的会话 ID：PostgreSQL 的 pid、MySQL 的 processlist ID、Redis 的客户端 ID 或 MongoDB 的 opid。代理会先查找该会话，并且从不触碰自己的连接、服务器或复制线程，也不触碰不存在的会话。

| | 命令 |
| ------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **安全** | `db cancel-query 12345`——取消某个会话正在运行的语句；会话保持连接（PostgreSQL、MySQL/MariaDB、MongoDB） |
| **风险较高** | `db terminate-session 12345`——断开一个会话并回滚其未提交的事务（PostgreSQL、MySQL/MariaDB、Redis） |
| **始终需要人** | — |
| **从不允许** | `db query "SELECT 1"`、`db sql DROP TABLE users`——不执行 SQL，不更改设置（`ALTER SYSTEM`、`SET GLOBAL`、`CONFIG SET`），不执行 `FLUSHALL`，不执行 `SHUTDOWN`，不更改架构、数据、用户或复制 |

### 主机上的修复

单元按全名指定：`systemctl restart nginx` 会重启 `nginx.service`。

| | 命令 |
| ------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **安全** | `systemctl restart nginx`、`systemctl start nginx`、`systemctl reload nginx`、`systemctl reset-failed nginx`（也包括 `try-restart` 和 `reload-or-restart`）——一个 service、socket、timer 或 path 单元 |
| **风险较高** | `systemctl stop nginx`、`systemctl restart nginx php-fpm`（多个单元）、`journalctl --vacuum-size=500M`（也包括 `--vacuum-time`、`--vacuum-files`），以及不指定单元的 `systemctl reset-failed` |
| **始终需要人** | `systemctl restart sshd` 以及对受保护单元（ssh、`systemd-*`、udev、dbus、polkit、NetworkManager、networking、getty 和 autovt、docker、containerd、podman、kubelet、防火墙、`user@`，以及 `apt-daily-upgrade` 和 `unattended-upgrades` 等软件包升级单元）的任何其他更改、`systemctl restart docker`、`systemctl restart local-fs.target`（任何 `.target`、`.mount`、`.automount` 或 `.swap` 单元）、`kill -TERM 4242`（向进程发送信号） |
| **从不允许** | `systemctl enable nginx`（以及 disable、mask、edit）、`systemctl daemon-reload`、`systemctl reboot`（以及 poweroff、halt、suspend、rescue 和 `reboot.target`、`runlevel6.target` 等相应单元）、`systemctl start debug-shell`（无需密码的 root shell）、`systemctl cat nginx`、`systemctl show nginx -p Environment`、`journalctl -f -u nginx`、`ip link set eth0 down`、`kill -9 1`、`cat /etc/shadow`、`bash -c uptime`、`sudo systemctl restart nginx`、`dmesg --clear`、`ss -K` |

### 云账户上的修复

账户 **设置** 中的 **环境** 不决定修复如何运行：它只限制 [非工作时间计划](/docs/telemetry/cloud-costs#非工作时间计划) 和 [节省 AI 规则](/docs/telemetry/cloud-costs#节省-ai-规则)。标为 **生产** 的账户按其 **AI 代理** 页面的设置进行修复。如果要让人员批准每一项修复，请在那里选择 **请求批准**。

一项更改与读取一样，按 ID 指定一个资源，并且只在账户清单列出的资源上运行，因此 OneUptime AI 从不会更改 OneUptime 不知道其存在的东西。在进行更改之前，代理会读取该更改将替换的值，例如扩缩前的数量或回滚前的版本，OneUptime 据此写出该更改的撤销操作，因此没有起作用的修复会被精确地恢复原状。如果资源的标签表明它由代码声明（CloudFormation 堆栈、Terraform、Pulumi 等），那么在任何模式下，它的修复都只会被提出以供批准，因为下次应用配置时会恢复旧值；计划会写明拥有它的代码。更改的级别取决于它所更改的资源类型：

| 更改 | AWS | Azure | Google Cloud |
| -------------------- | --------------------------------------------- | --------------------------------------------------------------------------- | -------------------------------------------------- |
| `restart-service` | 安全：ECS 服务；风险较高：App Runner 服务、Elastic Beanstalk 环境 | 风险较高：App Service 或 Function App、Container App、容器组 | — |
| `start-instance` | 安全：EC2 实例、RDS 实例 | 安全：虚拟机、容器组 | 安全：Compute Engine 虚拟机 |
| `scale-out` | 安全：ECS 服务、Auto Scaling 组 | 安全：App Service 计划、虚拟机规模集 | 安全：Cloud Run 服务、托管实例组、App Engine 服务 |
| `scale-in` | 风险较高：ECS 服务、Auto Scaling 组 | 风险较高：App Service 计划、虚拟机规模集 | 风险较高：Cloud Run 服务、托管实例组、App Engine 服务 |
| `reboot-instance` | 风险较高：EC2 实例、RDS 实例 | 风险较高：虚拟机、PostgreSQL 灵活服务器、MySQL 灵活服务器 | 风险较高：Compute Engine 虚拟机、Cloud SQL 实例 |
| `roll-back-service` | 风险较高：ECS 服务、Lambda 别名 | 风险较高：App Service 或 Function App、Container App | 风险较高：Cloud Run 服务、App Engine 服务 |
| `set-concurrency` | 风险较高：Lambda 函数 | — | 风险较高：Cloud Run 服务 |
| `fail-over-database` | 始终需要人：Aurora 集群、RDS 实例 | 始终需要人：SQL 故障转移组 | 始终需要人：Cloud SQL 实例 |
| `stop-instance` | 始终需要人：EC2 实例 | 始终需要人：虚拟机、容器组 | 始终需要人：Compute Engine 虚拟机 |
| `redrive-queue` | 始终需要人：SQS 队列 | — | — |

**持久的修复。** 对于代码声明的更改，例如扩缩容、并发或回滚，步骤下方的 **向代码打开拉取请求** 可以让修复持久生效。OneUptime 会根据资源的标签和仓库中的文件，在连接到 Code 的仓库中查找代码，在打开任何内容之前先询问使用哪个仓库，然后在那里启动一个任务，在代码中做同样的更改，可以与实时更改并行，也可以代替它。之后，步骤会显示拉取请求的状态并附上链接；事件或警报的动态，以及它的 Slack 和 Microsoft Teams 频道，会说明是谁提出的请求，并在拉取请求打开后附上链接。

在打开任何内容之前，对话框会说明有权访问该存储库的每个人都能看到拉取请求，包括更改及其描述。对于私密事件或警报，**向代码打开拉取请求** 需要与批准该修复相同的权限，且须通过拥有该记录的团队获得；对其他任何人，它会被锁定并说明原因。它启动的任务只会被要求进行该更改，不会读取记录的任何内容。

`scale-out` 不会超出组的最大值，在平台未设置最大值时最多将数量翻倍；`scale-in` 从不会低于最小值，也不会降到零。`roll-back-service` 会回到之前运行的版本，或回到 `--to` 指定的版本；在 App Service 上，它会把部署槽位（`--slot`）交换回来。完整写出来，一项更改是这样的：`cloud scale-out arn:aws:ecs:us-east-1:123456789012:service/prod/web --count 4`。

**从不允许**，即使有人批准也不行：删除或终止任何东西、IAM、安全组和防火墙规则、机密和密钥、存储和数据库内容、实例类型、快照和还原、清空队列、组的最小值或最大值，以及表中没有的任何内容。

在有人批准会更改云账户的修复之前，OneUptime 会对其提议的每项更改进行试运行，事件或警报上的修复卡片会在更改下方显示结果：会运行（附上它将发出的调用和撤销方法）；会被拒绝（附上原因）；或试运行未能完成。**重新试运行** 会再检查一次。试运行不会更改任何东西：代理会在执行更改的调用之前停下，并且在 AWS 上，它使用的写入角色会话只能读取。

在修复的卡片上以及它的 Slack 和 Microsoft Teams 消息中，云变更还会在其确切命令上方用直白的话说明它做什么：“将 ECS 服务 web 扩容到 4 个任务”。这些文字按照目录的语法从命令中读出，从不取自 OneUptime AI 写的内容。当 OneUptime AI 为某个账户规划修复时，它会得知事件或警报在那里关联了什么：它的 Cloud 资源（通过变更用来指称它们的 ID），以及它的 App Platforms 环境（修复会更改在其中运行的服务）。

### 命令允许列表

在 **自动** 模式下，AI 代理页面上资源的 **命令允许列表** 可以让您指定的风险较高的命令无需批准即可运行。它按词与命令逐一匹配，而不是作为文本匹配：

- `*` 恰好代表 **一个完整的词**——一个名称、一个 ID、一个值——从不代表词的一部分，也从不代表额外的词或标志。`docker update --memory * web` 允许为 `web` 设置任意内存上限；`docker stop web-*` 不匹配任何内容，因为 `*` 从不代表词的一部分。
- 命令中的每个词都必须出现在条目中，包括标志，并且条目在程序之后至少要有两个词。`*` 不能代表动词：`docker *` 和 `docker * web` 在保存时会被拒绝。
- 永远无法预先批准任何更改的条目会被拒绝：只读命令（读取从不需要批准）、策略拒绝的命令，或针对另一种资源的命令。一个列表最多包含 50 个条目，每个条目最多 500 个字符。
- 在目标位置使用 `*` 的条目——`docker stop *` 会预先批准停止 **所有** 容器——会在保存前要求您确认。
- Proxmox 路径是一个词，因此不能包含 `*`：请为每个客户机写一个条目，例如 `pvesh create /nodes/pve1/qemu/100/status/shutdown`。
- 在 OpenStack 云上，撤离（evacuation）的条目在保存时会被拒绝：它始终需要人批准，因此不会预先批准任何内容。
- XCP-ng 路径也是一个词：请为每台虚拟机写一个条目，例如 `xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/clean_reboot`。迁移或重启工具栈的条目在保存时会被拒绝，因为两者始终需要人批准。
- 允许列表中的任何内容都不能凌驾于始终需要人的更改或策略拒绝的命令之上。

每种资源的一个有效条目：`docker stop web`（Docker 和 Podman）、`docker service update --image nginx:1.27 web`（Docker Swarm）、`pvesh create /nodes/pve1/qemu/100/status/shutdown`（Proxmox）、`govc vm.power -off web-01`（VMware）、`ceph osd out 3`（Ceph）、`db terminate-session 12345`（数据库）、`systemctl stop nginx`（主机）、`cloud scale-in arn:aws:ecs:us-east-1:123456789012:service/prod/web --count 2`（AWS）、`cloud restart-service /subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/prod/providers/Microsoft.Web/sites/web`（Azure）、`cloud reboot-instance //compute.googleapis.com/projects/my-project/zones/us-central1-a/instances/web-1`（Google Cloud）、`openstack server reboot --hard 358ee736-ba74-40ba-a354-7ead413c5df6`（OpenStack 云）、`xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/clean_reboot`（XCP-ng 资源池）。

### 谁可以更改它

当代理设置调查和修复时，无论您是谁，都要在代理运行的地方更改它们，下面的内容只适用于命令允许列表。对于早于这些设置、把它们交给 AI 代理页面的代理：开启修复——从 **关闭** 的任何改变，包括改为 **请求批准**——以及放宽修复——切换到 **自动** 或 **跳过批准**，或添加允许列表条目——需要项目所有者、项目管理员或 **Edit AI Rule** 权限，也就是可以创建无需询问直接修复的 AI 规则的那些人。**重置代理** 也需要同样的人。收紧——**关闭**、自主程度更低的模式、删除允许列表条目——以及 **调查** 开关对任何可以编辑该资源的人开放，**测试连接** 以及批准 OneUptime AI 为该资源提出的修复也一样。所有这些都需要编辑该资源本身的权限：限制于某些标签、或限制于您或您的团队拥有的资源的权限，只能作用于这些资源，而带标签的阻止条目会取消对带有这些标签的资源的操作。

## 代理上的写入权限

无论 AI 代理页面显示什么，除非代理是带写入权限启动的，否则代理本身会拒绝每一项更改。这由它的环境决定：

| 变量 | 默认值 | 作用 |
| -------------------------------- | ------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `ONEUPTIME_AI_ALLOW_WRITES` | `false` | 只有 `true` 才允许代理运行更改。其他任何值——未设置、`false`、拼写错误、`yes`——都会让它保持只读，对于既不是 `true` 也不是 `false` 的值，代理会记录一条警告。 |
| `ONEUPTIME_AI_WRITE_TARGETS` | 空 | 以逗号分隔的 glob，表示更改可以触及的目标；`*` 匹配任意字符序列，匹配区分大小写。为空表示除受保护目标外的任何目标。设置后，未写明目标的更改会被拒绝。 |
| `ONEUPTIME_AI_PROTECTED_TARGETS` | 空 | 以逗号分隔的 glob，表示 OneUptime AI 绝不能更改的目标，是对代理自行保护的目标的补充。比较时不区分大小写。 |
| `ONEUPTIME_AI_CLOUD_OPERATIONS` | 空 | 仅限云 AI 代理：以逗号分隔的、它可以进行的更改，例如 `restart-service,scale-out`。为空表示目录中的每项更改，各自带有其级别。代理不认识的名称会被忽略，并在其日志中记录一条警告。 |
| `ONEUPTIME_AI_CLOUD_REQUIRED_TAG` | 空 | 仅限云 AI 代理：以 `key=value` 形式写出的标签，例如 `oneuptime-ai=allow`。此后代理只更改带有该标签的资源（在 Google Cloud 上为 label），并且在 AWS 上，其写入角色只允许对这些资源进行更改。不是 `key=value` 形式的值会拒绝每一项更改。 |

请在代理与采集器共享的 `.env` 中（或在其容器的环境中）设置它们，并用 `docker compose up -d` 重启代理。超过 64 个条目的列表，或含有超过 256 个字符的条目的列表，会让代理保持只读，直到问题被修正。云 AI 代理的这些设置来自其设置命令，由 **让 AI 修复问题** 中 **更多字段** 下的 **AI 可以进行哪些更改（各项更改的风险等级仍然适用）**、**AI 绝不能更改的资源** 和标签设定：要更改它们，请再次运行该命令。

代理会在每次心跳时向 OneUptime 上报这些设置，因此当 OneUptime AI 提出超出这些范围的修复时，OneUptime 就已拒绝它，有人批准时还会再拒绝一次——它永远不会以失败修复的形式到达代理。代理在运行任何内容之前也会拒绝它。

### 各资源的写入目标

| 资源 | `ONEUPTIME_AI_WRITE_TARGETS` 所看到的更改目标 | 示例 |
| ----------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------- |
| Docker 和 Podman 主机 | 命令中写出的容器名称或 ID | `web-*,api-*` |
| Docker Swarm 集群 | 服务名称（`web`，而不是 `web=3`）和节点名称 | `web_*,api_*` |
| Proxmox 集群 | 客户机的 VMID（`101`）；节点服务写作 `<node>/<service>`（`pve1/pveproxy`） | `100,101,pve1/pveproxy` |
| VMware vCenter | 与命令中写法完全一致的虚拟机和主机名称或清单路径——如果使用路径，请把两种形式都列出 | `web-*,/DC/vm/web/*` |
| Ceph 集群 | `osd.3`（无论命令写的是 `3` 还是 `osd.3`）、池名称、PG ID、守护进程名称、服务名称、`mgr.NAME`、`crash/ID`，以及用于 `ceph osd set noout` 这类集群范围更改的 `cluster` | `osd.*,cluster` |
| 数据库服务器 | `session:<id>` | `session:*` |
| 主机 | 完整的单元名称（`nginx.service`）、表示进程的 `pid:<pid>`、表示日志清理的 `journal` | `nginx.service,app-*` |
| 云账户 | 资源的 ID：ARN、小写的 Azure 资源 ID，或 Google Cloud 完整资源名称 | `arn:aws:ecs:*:123456789012:service/prod/*` |
| OpenStack 云 | 更改所指明对象的 `instance:<id>`、`host:<name>` 和 `agent:<id>`，以及迁移目的地的 `destination:<name>`。条目是 `project:<id>`、`host:<name>` 或 `instance:<id>`，且仅限这些：其他任何内容都会让代理保持只读。代理会在更改实例之前，读取该实例所在的项目和主机 |
| XCP-ng 资源池 | 更改所指明的那一个对象的 `vm/<uuid>`、`host/<uuid>`、`pbd/<uuid>` 和 `schedule/<uuid>`；单独的 UUID 可匹配其中任意一种 | `vm/613f541c-*,host/*` |

### 代理自行保护的内容

无论 `ONEUPTIME_AI_WRITE_TARGETS` 怎么写，OneUptime AI 都绝不会更改代理本身或代理运行所在的环境：

- **Docker、Podman 和 Docker Swarm：** 代理自己的容器（按名称和 ID）及其 Swarm 服务，以及 OneUptime 的 Docker、Podman 和 Docker Swarm 代理的容器——采集器、Swarm 清单轮询器及其 AI 代理。在代理找到自己的容器之前，它会拒绝每一项更改。
- **VMware vCenter：** 以 `VCENTER_ENDPOINT` 中的主机命名的虚拟机（及其短名称）——通常就是 vCenter 设备本身——无论命令用哪个清单路径指定它。代理只通过这个名称识别该设备：当 `VCENTER_ENDPOINT` 是 IP 地址时（此时代理会在启动时发出警告），或者设备的虚拟机使用了其他名称时，请把那台虚拟机加入 `ONEUPTIME_AI_PROTECTED_TARGETS`。
- **数据库服务器：** 代理自己的会话。
- **主机：** 每个 OneUptime 单元（`oneuptime-*`，包括主机 AI 代理自己的单元）、OpenTelemetry 采集器（`otelcol-contrib.service`、`otelcol.service`）、代理运行所在的 Docker 引擎（`docker.service`、`docker.socket`、`containerd.service`），以及代理自己的进程和其上层进程。
- **Proxmox：** 代理无法判断自己运行在哪个客户机中。如果它运行在同一集群的虚拟机或容器中，请把该 VMID 加入 `ONEUPTIME_AI_PROTECTED_TARGETS`；对 VMware 上代理所在的虚拟机也这样做。
- **OpenStack 云：** 代理无法判断自己运行在哪个实例中。如果它运行在同一个云上，请把该实例以 `instance:<id>` 的形式加入 `ONEUPTIME_AI_PROTECTED_TARGETS`。在云上，这个列表由您决定，它优先于其他所有设置，包括人的批准。
- **XCP-ng 资源池：** 代理无法判断自己运行在哪台虚拟机中，也无法判断 Xen Orchestra 运行在哪台虚拟机中。如果其中任何一台运行在此资源池上，请把它的 UUID 加入 `ONEUPTIME_AI_PROTECTED_TARGETS`，形式为 `vm/<uuid>` 或单独的 UUID。
- **云账户：** 其设置命令创建的一切：在 AWS 上是 `oneuptime-ai-agent` 堆栈（在组织的成员账户中，是组织的 StackSet 创建的 `StackSet-oneuptime-ai-agent-*` 堆栈）、其 ECS 集群和服务，以及角色 `OneUptimeAiAgentTask` 和 `OneUptimeAiAgentWrite`；在 Azure 上是 `oneuptime-ai-agent` 资源组，以及其中的写入标识 `oneuptime-ai-agent-write`；在 Google Cloud 上是 `oneuptime-ai-agent` 虚拟机或 Cloud Run 服务及其服务账号 `oneuptime-ai-agent` 和 `oneuptime-ai-agent-write`。

## 凭据与最小权限

代理只使用其自身环境和挂载中的凭据——大多是采集器的凭据，来自同一个 `.env`。携带凭据的作业会被拒绝：OneUptime 从不发送凭据。无论命令策略允许什么，资源本身只允许代理做该凭据被允许的事，因此凭据是不可逾越的上限。请为调查提供只读身份，为修复提供另一个仅具有所需权限的身份。

| 资源 | 代理使用的内容 | 用于调查 | 用于修复 |
| ---------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Docker、Podman、Docker Swarm | 挂载到容器中的引擎套接字（`DOCKER_HOST` 可覆盖其位置） | 不存在只读套接字：请不要设置 `ONEUPTIME_AI_ALLOW_WRITES` | 用 `ONEUPTIME_AI_WRITE_TARGETS` 指定 AI 可以更改的容器或服务 |
| Proxmox 集群 | `PVE_API_TOKEN_ID` / `PVE_API_TOKEN_SECRET`（采集器的令牌），或设置时使用 `ONEUPTIME_AI_PVE_API_TOKEN_ID` / `ONEUPTIME_AI_PVE_API_TOKEN_SECRET`；`PVE_HOST`、`PVE_NODES`、`PVE_PORT`、`PVE_VERIFY_SSL`、`PVE_CA_FILE` | 采集器的 `PVEAuditor` 令牌 | 代理专用的令牌，在 `/vms` 上（最好是在某个池或单独的 VMID 上）具有 `VM.PowerMgmt`（例如 `PVEVMUser` 角色）；只有允许 AI 重启节点服务时，才在节点上授予 `Sys.Modify` |
| VMware vCenter | `VCENTER_USERNAME` / `VCENTER_PASSWORD`（采集器的用户），或设置时使用 `ONEUPTIME_AI_VCENTER_USERNAME` / `ONEUPTIME_AI_VCENTER_PASSWORD`；`VCENTER_ENDPOINT`、`VCENTER_INSECURE_SKIP_VERIFY`、`VCENTER_CA_FILE`、`GOVC_DATACENTER` | 采集器的 **Read-Only** 用户 | 代理专用的用户，具有 `VirtualMachine.Interact.PowerOn`、`PowerOff`、`Reset` 和 `Suspend`，且只授予在 AI 可以修复的文件夹上；只有需要那些修复时，才授予 `Host.Config.Maintenance` 和迁移权限 |
| Ceph 集群 | 其专用客户端 `client.oneuptime-ai` 的密钥环和一个最小的 `ceph.conf`，挂载在 `/etc/ceph`（`CEPH_CLIENT_ID`、`CEPH_CONF`、`CEPH_KEYRING`） | `mon 'allow r' mgr 'allow r' osd 'allow r'`——从不使用管理员密钥环 | 读取 caps 加上恰好对应所需修复的 `allow command` 条目（Ceph 代理的 README 中列出了它们） |
| 数据库服务器 | `DATABASE_USERNAME` / `DATABASE_PASSWORD`（采集器的登录名），或设置时使用 `ONEUPTIME_AI_DATABASE_USERNAME` / `ONEUPTIME_AI_DATABASE_PASSWORD`；`DATABASE_ENDPOINT` 和 TLS 设置 | 采集器的监控登录名（在 PostgreSQL 上为 `pg_monitor`） | 代理专用、可以向其他会话发送信号的登录名：`pg_signal_backend`（PostgreSQL）、`CONNECTION_ADMIN`（MySQL 8）、`+client\|kill`（Redis ACL）、`killop` 操作（MongoDB） |
| 主机 | 无：它在主机的命名空间中以 root 身份特权运行 | 不要设置 `ONEUPTIME_AI_ALLOW_WRITES` | 用 `ONEUPTIME_AI_WRITE_TARGETS` 指定 AI 可以更改的单元 |
| 云账户 | 其运行所在位置的身份：在 AWS 上是其 ECS 任务的角色，该角色只能代入 `ONEUPTIME_AI_AWS_WRITE_ROLE_ARN` 中的写入角色；在 Azure 上是其 Container App 自身的托管标识，只能读取，以及附加到同一 Container App 的 `ONEUPTIME_AI_AZURE_WRITE_IDENTITY` 中的写入标识；在 Google Cloud 上是其虚拟机或 Cloud Run 服务运行时使用的服务账号，该服务账号只能读取，以及请求 `ONEUPTIME_AI_GCP_WRITE_SERVICE_ACCOUNT` 中写入服务账号的令牌 | 无：OneUptime 通过账户的只读连接读取账户 | 其设置命令写出的角色：已开启更改的权限及其所需的读取权限，仅此而已。在 AWS 上，每项更改都会代入 `OneUptimeAiAgentWrite`，并附带只针对该资源上这一项更改的会话策略；在 Google Cloud 上，每项更改都以 `oneuptime-ai-agent-write` 的身份运行，使用仅用于该项更改、有效期 15 分钟的令牌；在 Azure 上，每项更改都以 `oneuptime-ai-agent-write` 的身份运行，代理只为该项更改以它的身份登录。Azure 不会给托管标识比其角色范围更窄或有效期更短的令牌，而通过 Privileged Identity Management 进行的限时访问需要 Microsoft Entra ID P2，因此进行更改的常设权限放在代理只用于更改的身份上，绝不放在它用于读取的身份上 |
| OpenStack 云 | 用于更改：`ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID` 和 `_SECRET`，一个专属的应用凭据：[指南](/docs/telemetry/openstack#用于更改的凭据)说明了如何创建。用于读取：采集器的导出器所读取的 `clouds.yaml` 中的应用凭据（`OS_CLIENT_CONFIG_FILE`、`OPENSTACK_EXPORTER_CLOUDS`，或用 `ONEUPTIME_AI_OPENSTACK_CLOUD` 指定另一个条目），或在设置时使用 `ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID` / `ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET` 并配合 `OPENSTACK_AUTH_URL`；`ONEUPTIME_AI_OPENSTACK_REGION`、`ONEUPTIME_AI_OPENSTACK_INTERFACE`、`ONEUPTIME_AI_OPENSTACK_CA_FILE` |
| XCP-ng 资源池 | `ONEUPTIME_AI_XO_READ_TOKEN`（一个 Xen Orchestra 令牌，用于每次读取）和 `ONEUPTIME_AI_XO_WRITE_TOKEN`（另一个用户的令牌，用于更改）；来自采集器的 `XO_SCHEME`、`XO_ADDRESS` 和 `XO_TLS_SERVER_NAME`，以及采集器的 `xo-ca.pem`。从不使用采集器的 OpenMetrics 密钥 | 一个只持有内置 **Read only** 角色副本的用户，绝不是管理员：代理在运行任何内容之前都会检查 | 一个持有 **VMs power state manager** 角色副本、并添加了其他修复所用权限（`vm:snapshot`、`host:enable`、`pbd:plug`、`schedule:run`、…）的用户，作用于 AI 可以修复的资源池 |

各采集器的 README 中有确切的命令：用于 Proxmox 修复令牌的 `pveum` 命令（[ProxmoxAgent](https://github.com/OneUptime/oneuptime/tree/main/agents/ProxmoxAgent)）、vSphere 修复角色（[VMwareAgent](https://github.com/OneUptime/oneuptime/tree/main/agents/VMwareAgent)）、Ceph 的读取和修复 caps（[CephAgent](https://github.com/OneUptime/oneuptime/tree/main/agents/CephAgent)）、各引擎的数据库授权（[DatabaseAgent](https://github.com/OneUptime/oneuptime/tree/main/agents/DatabaseAgent)），以及读取令牌和修复令牌所需的 Xen Orchestra 角色和权限（[XcpNgAgent](https://github.com/OneUptime/oneuptime/tree/main/agents/XcpNgAgent)）。云 AI 代理的角色由其设置命令写出：关闭某项更改并再次运行该命令，其权限就会从角色中移除。

## 安全模型

### 三个执行点

每条命令都是一个参数列表，从不是 shell 命令行，同一份命令策略——OneUptime 中一份，代理中一份逐字节相同的副本——在三个点上决定其级别：

1. **OneUptime AI 的工具。** 调查工具拒绝 Read 以外的一切；修复工具拒绝 Denied 命令，应用模式、允许列表和代理上报的写入权限，并把需要人的更改送去批准。
2. **OneUptime 将其放入队列时。** 每条命令都会再次检查：**启用 AI** 必须仍然开启（在代理领取命令时还会再读取一次），Denied 命令会被拒绝，调查只能将 Read 命令放入队列，资源必须属于本项目且其代理在线，调查或修复开关必须开启，作业不能携带任何凭据，更改必须符合代理上报的写入权限。一个项目每小时最多可以将 240 条调查命令、30 条修复命令和 60 次云试运行放入队列。
3. **在代理上，任何内容运行之前。** 代理会拒绝以下内容：不是针对其自身资源（注册时使用的标识及其 OneUptime ID）的 AI 命令的作业、其资源不运行的程序、其自身策略拒绝或判定为高于 OneUptime 发送的级别的命令、调查中 Read 以外的任何内容，以及在 `ONEUPTIME_AI_ALLOW_WRITES` 不为 `true` 时或超出其写入目标的更改。

### 命令如何运行

- 一个程序，以参数列表的形式运行，从不通过 shell：管道、重定向、`;`、`&&` 和 `$(…)` 在任何内容运行之前就会被拒绝，`sudo` 也一样。
- 为这一条命令构建的环境：代理自己的任何东西——无论是其摄取密钥还是代理服务器设置——都不会传给程序，并且 `docker`、`govc` 和 `ceph` 会为这一条命令获得 `/tmp` 下一个私有的空主目录。`docker` CLI 会获得一个空的私有 `DOCKER_CONFIG`，因此任何上下文或凭据助手都无法改变它的指向；`govc` 通过环境获得凭据，从不通过命令行；`ceph` 获得代理自己的 `--conf`、`--keyring` 和 `--id`，命令不能选择其他值。
- 时间限制（最多 2 分钟），超时后程序会被终止；输出上限为 50 KB。
- 输出中的机密——`docker inspect` 中的环境变量值、Proxmox cloud-init 密码、OpenStack 的 `user_data`、XCP-ng 虚拟机的 cloud-init 数据，以及日志和命令行中的密钥、令牌和密码——会在输出离开代理之前在代理上遮盖，并在存储或展示给模型之前由 OneUptime 再次遮盖。
- 容器以只读根文件系统运行。Proxmox、VMware、Ceph、XCP-ng 和数据库 AI 代理以 UID 1000 运行，不具备任何 capability。OpenStack AI 代理以 `clouds.yaml` 的所有者（`OPENSTACK_EXPORTER_USER`）身份运行，同样不具备任何 capability。
- 云 AI 代理根本不启动任何程序：`cloud` 指定其目录中的一项操作，代理会以其运行所在位置的凭据，把它作为对应的那一个 API 调用来执行。读取在 OneUptime 上通过账户的只读连接运行。

### Docker 套接字和主机 AI 代理等同于主机上的 root

请清楚了解其中两个代理掌握着什么：

- **Docker 和 Podman 套接字等同于主机上的 root。** 任何能与它通信的人都可以启动一个挂载主机文件系统的特权容器。以只读方式（`:ro`）挂载并不会改变这一点：进程仍然可以连接只读挂载上的套接字，每个 API 调用都会通过。在 Docker Swarm 管理节点上，套接字控制着整个 swarm。Docker、Podman 和 Docker Swarm AI 代理以 root 身份运行，因为套接字归 root 所有。
- **主机 AI 代理等同于主机上的 root。** 它在主机的 pid 命名空间中以 root 身份特权运行，并为每条命令进入主机的命名空间。

这两者都没有更细粒度的凭据，因此对这四种代理来说，上限是命令策略、`ONEUPTIME_AI_ALLOW_WRITES` 和 `ONEUPTIME_AI_WRITE_TARGETS`——而不是账户。策略从不运行 `exec`、`run`、`rm`、`prune`、shell 或其列表之外的程序，代理也从不更改自己或其采集器。如果这超出了您愿意给予的信任，请不要设置 `ONEUPTIME_AI_ALLOW_WRITES`（调查仍然有效），或者不要在该主机上运行代理。

### OneUptime 从不发送的内容

OneUptime 发给代理的只有一条命令——程序、其参数及其级别——别无其他。它从不发送密码、令牌、密钥或连接设置；携带这类内容的作业会在放入队列时、在代理领取时以及由代理本身拒绝。代理自己的密钥在注册时生成，只存储其哈希值。OneUptime 的 API 只向可以读取其资源的人显示代理。

## 故障排除

### 日志和状态

先查看代理的日志，再查看其状态。每个代理都在端口 `3877` 上应答（Kubernetes AI 代理使用 3876，因此两者可以在同一台机器上运行），只监听自己网络的 `127.0.0.1`（设置 `ONEUPTIME_AI_AGENT_HEALTH_HOST=0.0.0.0` 可在所有接口上提供服务，以便发布端口），提供 `/status/live`、`/status/ready`（两者都不等待 OneUptime）和 `/status`——显示它是否已注册、它服务的资源、它最后一次心跳和错误、它能否访问资源以及不能访问的原因，以及您的 OneUptime 对它来说是否太旧：

```bash
docker logs --tail 100 oneuptime-docker-ai-agent
docker exec oneuptime-docker-ai-agent wget -qO- http://127.0.0.1:3877/status
```

请使用您资源的容器名称：`oneuptime-docker-ai-agent`、`oneuptime-podman-ai-agent`（用 `podman` 代替 `docker`）、`oneuptime-docker-swarm-ai-agent`、`oneuptime-openstack-ai-agent`、`oneuptime-proxmox-ai-agent`、`oneuptime-vmware-ai-agent`、`oneuptime-ceph-ai-agent`、`oneuptime-xcp-ng-ai-agent`、`oneuptime-host-ai-agent`。数据库代理的服务没有固定的容器名称，因此请在 `/opt/oneuptime-database-agent` 中使用 `docker compose logs --tail=100 oneuptime-database-ai-agent` 和 `docker compose exec oneuptime-database-ai-agent wget -qO- http://127.0.0.1:3877/status`。主机 AI 代理使用主机的网络，因此 `curl -s http://127.0.0.1:3877/status` 可以直接在主机上运行。

云 AI 代理运行在其云中，没有可以 `exec` 进入的容器：请在云平台的 Shell 中用 `aws logs tail /oneuptime/oneuptime-ai-agent --since 30m`、`az containerapp logs show --name oneuptime-ai-agent --resource-group oneuptime-ai-agent --tail 100`（在专用虚拟机上为 `az vm run-command invoke --name oneuptime-ai-agent --resource-group oneuptime-ai-agent --command-id RunShellScript --scripts "docker logs --tail 100 oneuptime-ai-agent" --query "value[0].message" --output tsv`） 或 `gcloud logging read 'resource.type="gce_instance" AND jsonPayload.container.name="/oneuptime-ai-agent"' --freshness 30m --limit 100 --format "value(jsonPayload.data)"`（在 Cloud Run 上为 `gcloud run services logs read oneuptime-ai-agent --region "$(gcloud run services list --filter "metadata.name=oneuptime-ai-agent" --format "value(region)" | head -1)" --limit 100`） 读取其日志，并在账户的 **AI 代理** 页面上查看其状态，该页面也会显示同样的命令。

缺少某项设置不会让代理崩溃：它会保持运行且状态健康，在日志和 `/status` 中说明缺少什么，并且不做其他任何事，因此容器永远不会循环重启。

### 常见错误

| 您看到的内容 | 处理方法 |
| ------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `ONEUPTIME_AI_AGENT_RESOURCE_TYPE is not set`（或其他必需设置） | 在代理与采集器共享的 `.env` 中设置它，然后运行 `docker compose up -d`。 |
| `This OneUptime server does not have the resource AI agent API` | 升级 OneUptime，或运行与您的服务器匹配的代理镜像版本。代理每 5 分钟会再检查一次。 |
| `OneUptime refused the agent's API key` | 使用项目中未固定的遥测摄取密钥。 |
| `OneUptime refused the agent's key (ONEUPTIME_AI_AGENT_KEY)` | 云 AI 代理的密钥已被更新的密钥取代、被（账户 **AI 代理** 页面 **⋯** 菜单中的）**重置代理** 撤销，或在创建后一天内未被使用：请从该页面上的 **更改** 再次运行其设置命令。 |
| `OneUptime refused the project's telemetry ingestion key for this Cloud AI agent` | 在其密钥之前设置的代理仍在使用摄取密钥连接：请再次运行其设置命令，并停止旧代理。 |
| `OneUptime refused the registration: …` | 阅读这一行的其余部分：未知的资源类型、为空或过长的标识、另一个项目的 `DATABASE_SERVER_ID`，或项目的代理数量上限。云 AI 代理在项目的任何连接都不读取的账户中，或在与其命令不同的账户中，也会被拒绝。 |
| `Waiting for this …'s previous AI agent to go offline` | 旧容器没有注销（崩溃或被 kill），因此旧代理 40 秒内没有发送任何请求后，新代理就会接替它。如果持续更久：说明另一个代理正在使用这个标识。 |
| 提示名称是采集器默认值的警告 | 在采集器和代理上为资源设置唯一的名称。 |
| `The agent cannot reach this … right now` | 检查消息中指出的套接字挂载、地址、凭据或密钥环。AI 代理页面会显示同样的原因。 |
| `Refused by the …: … this agent is read-only` | 设置 `ONEUPTIME_AI_ALLOW_WRITES=true`，并将 `ONEUPTIME_AI_FIXES` 设为 `off` 以外的模式，然后重启代理。 |
| `ONEUPTIME_AI_FIXES="…" is not one of …, so AI fixes stay off` | 使用 `off`、`ask-for-approval`、`automatic` 或 `bypass-approval`（`ONEUPTIME_AI_INVESTIGATION` 使用 `true` 或 `false`）；在此之前，该设置保持关闭。 |
| `ONEUPTIME_AI_FIXES=…, but … is not "true": the agent stays read-only` | 同时设置 `ONEUPTIME_AI_ALLOW_WRITES=true`，或设置 `ONEUPTIME_AI_FIXES=off`。 |
| 保存被拒绝，因为 OneUptime AI 可以做什么由代理设置 | 调查和修复由代理设置：请在代理运行的地方更改它们。AI 代理页面上的 **更改** 会显示每个选项对应的行。 |
| 修复因 `outside the targets` 或因代理保护了某个目标（`protects`）而被拒绝 | 调整 `ONEUPTIME_AI_WRITE_TARGETS` 或 `ONEUPTIME_AI_PROTECTED_TARGETS`，或把该更改留给人处理。 |
| `OneUptime sent … as …, but this agent's policy reads it as …` | 代理和 OneUptime 运行的版本不同：请运行与您的服务器匹配的代理镜像版本。 |
| `pipes and redirects are not supported; run one command` | 这是预期行为：命令从不通过 shell 运行。该拒绝会告诉 OneUptime AI 一次运行一条命令。 |
| `Killed (timeout …)` | 资源没有及时应答；如果完全没有输出，说明代理无法访问它——请检查两者之间的网络。更改仍可能被执行：消息中说明了如何检查。 |
| Proxmox、vCenter、Ceph 或数据库报出缺少某项权限、角色或 cap 的错误 | 凭据是不可逾越的上限：授予消息中指出的内容（参见 [凭据与最小权限](#凭据与最小权限)），或把该更改留给人处理。 |
| XCP-ng 资源池的代理什么都不运行，因为其读取令牌属于 Xen Orchestra 管理员（`belongs to a Xen Orchestra administrator`），或属于其角色允许更改的用户 | 只给该令牌的用户一个内置 **Read only** 角色的副本。修复使用 `ONEUPTIME_AI_XO_WRITE_TOKEN`，即另一个用户的令牌。 |
| XCP-ng 资源池的代理无法连接 Xen Orchestra，因为证书没有写明地址（`the certificate names no address`） | Xen Orchestra 使用它为自己生成的证书，无论是否固定，任何 TLS 客户端都无法校验：请为它配置写明其地址的证书（[Xen Orchestra 的证书](/docs/telemetry/xcp-ng#xen-orchestra-的证书)），然后再次运行 XCP-ng 代理的 `install.sh`。 |
| `The Cloud AI agent could not check its cloud: …` | 它的角色、托管标识或服务账号已不存在或缺少某项权限，或者它无法访问其云的 API：请从账户页面再次运行设置命令。 |
| `The agent could not ask … to sign in as the write …` | 在 Azure 上，写入标识 `oneuptime-ai-agent-write` 没有附加到代理运行的位置，或已不存在；在 Google Cloud 上，代理自身的服务账号还不能请求 `oneuptime-ai-agent-write` 的令牌（新的授权可能需要几分钟才会生效），或该账号已不存在。请在账户的 **AI 代理** 页面上通过 **更改** 再次运行设置命令。 |
| `cloud … is not one of the changes this agent may make` | 在 **让 AI 修复问题** 的 **更多字段** 下开启该更改，然后再次运行命令：这也会为代理的角色授予该更改的权限。 |
| `the agent only changes resources that carry the …` | 为资源加上 `oneuptime-ai=allow` 标签（在 Google Cloud 上为 label），或重新设置代理但不使用该标签。 |

[Proxmox](https://github.com/OneUptime/oneuptime/tree/main/agents/ProxmoxAgent)、[VMware](https://github.com/OneUptime/oneuptime/tree/main/agents/VMwareAgent)、[Ceph](https://github.com/OneUptime/oneuptime/tree/main/agents/CephAgent)、[XCP-ng](https://github.com/OneUptime/oneuptime/tree/main/agents/XcpNgAgent) 和 [数据库](https://github.com/OneUptime/oneuptime/tree/main/agents/DatabaseAgent) 代理的 README，以及 [主机 AI 代理](https://github.com/OneUptime/oneuptime/tree/main/agents/HostAIAgent) 的 README，都有针对其自身连接错误的故障排除表。

## 不涵盖的内容

Kubernetes 集群使用 Kubernetes AI 代理。一个云 AI 代理服务一个 AWS 账户、Azure 订阅或 Google Cloud 项目。AWS Organization 只需一条命令即可在其每个账户中各设置一个代理（参见[在云账户中](#在云账户中)），但读取 Azure 租户或 Google Cloud 组织的连接，需要在 AI 应修复的每个订阅或项目中各设置一个代理。针对声明资源的代码的拉取请求，只有在有人提出请求时才会打开，且只在连接到 Code 的仓库中、只针对代码声明的更改：重启不会留下任何下次 apply 需要撤销的内容。IoT 设备群和网络设备没有 AI 代理：对它们执行操作需要设备凭据，而 OneUptime AI 只通过您运行的 Runner 使用这些凭据。

## 后续步骤

:::cards
- [AI SRE](/docs/ai/ai-sre): OneUptime AI 如何处理事件，以及修复如何决定。
- [Docker 代理](/docs/telemetry/docker-host): 安装 Docker AI 代理在其旁边运行的采集器。
- [主机 OpenTelemetry Collector](/docs/telemetry/host-otel-collector): 让 Linux 主机上报数据，然后添加主机 AI 代理。
- [连接云账户](/docs/telemetry/cloud-accounts): 连接云 AI 代理所服务的账户，然后让 AI 修复其中的问题。
:::
