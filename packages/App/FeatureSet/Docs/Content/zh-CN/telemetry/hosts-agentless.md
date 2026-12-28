# 无需代理的主机

无需在目标机器上安装软件，即可监控 Linux、FreeBSD、OpenBSD 和 Windows 服务器、支持 SNMP 的主机与设备以及裸金属 BMC。OneUptime 探测器使用只读命令轮询每台主机，并将采集结果转换为与 [OpenTelemetry Collector](/docs/telemetry/hosts) 所发送的相同的 OpenTelemetry 指标，因此每个 **主机** 页面、健康状态规则和 [主机监控](/docs/monitor/host-monitor) 模板的工作方式完全一致。

:::cards
- [收集器还是探测器？](#收集器还是探测器): 对比无代理轮询与 OpenTelemetry Collector。
- [开始之前](#开始之前): 配置自定义探测器并准备最小权限只读凭据。
- [添加无需代理的主机](#添加无需代理的主机): 创建凭据配置文件、测试连接并信任指纹。
- [故障排除](#故障排除): 解决指纹、身份验证、权限和网络可达性错误。
:::

## 工作原理

```mermaid
flowchart TB
    OU["OneUptime"] -->|"每 10 秒轮询<br/>待采集主机"| P["你的探测器"]
    P -->|"SSH、WinRM、<br/>SNMP 或 Redfish"| H["Linux、Windows、<br/>SNMP 或 BMC 主机"]
    P -->|"通过 HTTPS 发送<br/>OTLP 指标"| OU
    OU --> V["主机页面、健康状况<br/>与主机监视器"]
```

每 10 秒，你的探测器都会向 OneUptime 请求待采集的主机和待执行的连接测试。对于每台待采集主机，探测器通过所配置的协议建立连接并执行只读查询，将读数转换为标准的 OpenTelemetry `system.*`、`process.*`、`systemd.unit.state`、`windows.service.status` 和 `hw.*` 指标，然后上传至 OneUptime。所有现有的主机视图、健康检查和警报模板都会像评估由收集器管理的主机一样评估这些指标。

## 收集器还是探测器？

| | OpenTelemetry Collector | 探测器（本页） |
| --- | --- | --- |
| 主机上的软件 | `otelcol-contrib` 和 `opampsupervisor` | 无 |
| CPU、内存、磁盘、网络、进程、服务 | 包含 | [协议能读取的内容](#每种协议读取的内容) |
| 裸金属硬件（电源、风扇、温度、RAID） | 不包含 | 包含（Redfish BMC） |
| 系统日志、Windows 事件日志、持续性能分析 | 包含 | 不包含（可随时切换为收集器） |
| 网络方向 | 从每台主机出站的 HTTPS | 从探测器入站到每台主机 |
| 单次采集的最大报告大小 | 无限制 | 16 MiB |
| 最适合的场景 | 需要日志和深度遥测的生产主机 | 受限主机、Windows 服务器群、传统设备、裸金属 BMC |

你可以随时在主机的 **设置** 页面上，在 **无代理（探测器）** 与 **OpenTelemetry Collector** 之间切换任意主机，同时保留其历史记录、监视器、标签和所有者。

### 每种协议读取的内容

| | Linux (SSH) | FreeBSD / OpenBSD (SSH) | Windows (WinRM) | SNMP |
| --- | --- | --- | --- | --- |
| CPU、内存、交换空间、运行时间 | 是 | 是 | 是 | 是 |
| 平均负载 | 是 | 是 | 否 | 需要 `UCD-SNMP-MIB` |
| 文件系统空间 | 是 | 是 | 是 | 是 |
| 文件系统 inode | 是 | 是 | 否 | 否 |
| 网络流量 | 是 | 是 | 是 | 是 |
| 磁盘读写 | 是 | 是 | 是 | 否 |
| 进程数 | 按状态 | 按状态 | 总数 | 总数 |
| 高占用进程（开启后） | 是 | 是 | 是 | 否 |
| 服务 | systemd 单元 | 否 | Windows 服务 | 否 |

Redfish 只读取服务器的硬件，不读取其操作系统。使用 SSH 和 WinRM 时，主机未能提供的内容及其原因会列在连接测试的结果中和主机的 **设置** 页面上。

## 开始之前

- **能够访问目标主机的探测器。** 使用部署在你私有网络中的 [自定义探测器](/docs/probe/custom-probe)。在 OneUptime Cloud 上，共享探测器永远不会接收主机凭据。在自托管部署中，你实例自带的探测器也可以执行采集。
- **每个待用协议的只读凭据。** 请创建专用的最小权限账户，而不要使用 `root` 或域管理员：

:::tabs
@tab Linux / BSD (SSH)
创建一个不带 `sudo` 权限的专用只读用户，将 Ed25519 密钥对的公钥添加到其 `authorized_keys`，并记下主机的 SSH 指纹以便在首次连接时核对：

```bash
sudo useradd --system --create-home --shell /bin/sh oneuptime
sudo -u oneuptime mkdir -p /home/oneuptime/.ssh
sudo -u oneuptime chmod 700 /home/oneuptime/.ssh
# Append your public key to /home/oneuptime/.ssh/authorized_keys with chmod 600
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

在 FreeBSD 和 OpenBSD 上，以 root 身份使用系统自带的命令创建用户：

```bash
# FreeBSD
pw useradd oneuptime -m -s /bin/sh
# OpenBSD
useradd -m -s /bin/sh oneuptime
# Both, with your public key in oneuptime.pub
install -d -o oneuptime -m 700 /home/oneuptime/.ssh
install -o oneuptime -m 600 oneuptime.pub /home/oneuptime/.ssh/authorized_keys
```

探测器通过 TCP 端口 `22` 只运行读取命令，从不使用 `sudo`：

- **Linux**：`uname`、`hostname`、`nproc`、`df`、`ps`、`systemctl`、`cat` 和 `head`。它读取 `/proc` 中的文件和 `/etc/os-release`。
- **FreeBSD**：`uname`、`sysctl`、`df`、`swapinfo`、`netstat`、`iostat`、`ifconfig`、`ps`、`date`、`id` 和 `cat`。
- **OpenBSD**：`uname`、`sysctl`、`vmstat`、`systat`、`df`、`mount`、`swapctl`、`netstat`、`ifconfig`、`ps`、`date` 和 `cat`。

@tab Windows (WinRM)
在 TCP 端口 `5986` 上启用基于 HTTPS 的 WinRM，并创建一个专用的本地账户或 Active Directory 账户。读取 CPU、内存、磁盘、网络和进程无需管理员权限：

```powershell
winrm quickconfig -transport:https
Add-LocalGroupMember -Group "Remote Management Users" -Member "oneuptime"
Add-LocalGroupMember -Group "Performance Monitor Users" -Member "oneuptime"
```

通过 `wmimgmt.msc`（或在域范围内通过组策略）为该账户授予 `root\cimv2` WMI 命名空间上的 **Enable Account** 和 **Remote Enable** 权限。在域控制器上，这两个组是域的组：请用 `Add-ADGroupMember` 添加该账户。优先使用 **WinRM NTLM**（基于 HTTPS `5986` 的 NTLMv2），而不是 **WinRM Basic**。

Windows 服务需要更多权限。通过网络访问时，Windows 只向服务器的管理员，或已获得[列出和查询服务的权限](https://learn.microsoft.com/windows/win32/services/service-security-and-access-rights)的账户列出服务。最好使用域账户：除非设置了 `LocalAccountTokenFilterPolicy`，Windows 会限制本地管理员通过网络访问时的权限。如果不需要服务，请关闭 **更多字段** 下的 **采集服务状态**，或之后在主机的 **设置** 页面上关闭。

@tab SNMP
在 UDP 端口 `161` 上配置 `snmpd`，设置只读的 SNMPv3 `authPriv` 用户（使用 SHA-256 或 SHA-512 身份验证以及 AES-128 或 AES-256 隐私加密）。仅在隔离的传统网络中使用 SNMPv2c 社区字符串：

```conf title="snmpd.conf"
rouser oneuptime priv
```

探测器读取标准的 `SNMPv2-MIB`、`HOST-RESOURCES-MIB`、`UCD-SNMP-MIB` 和 `IF-MIB` OID。

@tab 裸金属 BMC (Redfish)
在可通过 TCP 端口 `443` 访问的服务器 BMC Web 界面（Dell iDRAC、HPE iLO、Supermicro BMC 或 Lenovo XCC）中创建一个 **ReadOnly** 用户。

探测器仅调用 `/redfish/v1/` 下的 HTTP `GET` 端点，并生成 `hw.host.power_state`、`hw.host.health`、`hw.power`、`hw.power_supply.status`、`hw.temperature`、`hw.temperature.status`、`hw.fan.speed`、`hw.fan.status` 和 `hw.disk.status` 指标，这些指标可直接配合 OneUptime 的裸金属警报模板使用。
:::

## 添加无需代理的主机

:::steps
### 创建凭据配置文件

打开 **产品 → 基础设施 → 主机 → 配置 → 凭据配置文件**，为你的协议和身份验证方式创建一个配置文件。配置文件只需保存一次，即可按需在任意数量的主机间复用。

### 打开添加主机

打开 **产品 → 基础设施 → 主机**，点击 **添加主机**，然后选择 **无需代理进行监控**。

### 选择协议、探测器和配置文件

选择 **Linux / BSD (SSH)**、**Windows (WinRM / WMI)**、**SNMP** 或 **裸金属 BMC (Redfish)**。输入主机的 IP 地址或主机名，选择你的自定义探测器和凭据配置文件。打开 **更多字段** 可修改端口、TLS 设置、采集间隔（1 至 60 分钟）以及采集的内容：**采集服务状态** 默认开启，**采集高占用进程** 在你打开之前是关闭的。

### 测试连接并信任指纹

点击 **测试连接**。探测器将连接到主机，验证身份信息，并报告检测到的操作系统、CPU 核心数、内存和文件系统。它还会列出未能读取的内容及原因，例如没有 systemd 的主机上的服务，或在 Windows 上无权读取的服务。

对于 SSH 主机以及使用自签名证书的 WinRM HTTPS 或 Redfish，首次测试会在发送凭据之前停止（或因证书验证失败而中止），并显示主机的 SHA-256 指纹。在目标主机上核对该指纹后，点击 **信任此指纹并重新测试**。

### 保存并开始监控

点击 **保存并开始监控**。打开主机页面后，首次轮询成功时其 **无代理数据采集（探测器）** 状态卡片会显示 **正在采集**。
:::

## 一次添加多台主机

### 批量导入（CSV 或列表）

打开 **添加主机 → 无需代理进行监控** 并切换到 **批量导入（CSV / 列表）**，即可使用同一协议、探测器和凭据配置文件一次性批量导入最多 250 台主机。每行粘贴一台主机，或粘贴包含可选列的 CSV：

```csv title="hosts.csv"
address,name,port,trusted_fingerprint
10.0.1.10,web-prod-01,22,
10.0.1.11,web-prod-02,22,SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU
10.0.1.12,db-prod-01,2222,
```

### 基础设施即代码（Terraform）

`HostCredentialProfile` 和 `Host` 均通过 OneUptime API 和 Terraform 提供程序公开，且所有机密属性都标记为只写和敏感：

```hcl title="agentless-hosts.tf"
resource "oneuptime_host_credential_profile" "linux_ssh" {
  name            = "Linux Prod SSH"
  protocol        = "SSH"
  auth_method     = "SshKey"
  username        = "oneuptime"
  ssh_private_key = var.oneuptime_ssh_private_key
}

resource "oneuptime_host" "web_prod_01" {
  name                           = "web-prod-01"
  host_identifier                = "web-prod-01"
  collection_method              = "Probe"
  collection_protocol            = "SSH"
  collection_address             = "10.0.1.10"
  collection_port                = 22
  collection_probe_id            = var.custom_probe_id
  host_credential_profile_id     = oneuptime_host_credential_profile.linux_ssh.id
  collection_interval_in_minutes = 1

  # Top processes are off by default. maxProcesses is how many to read, 25 if left out.
  collection_options = jsonencode({ collectProcesses = true, maxProcesses = 50 })
}
```

## 安全与指纹固定

- **加密的只写凭据。** 密码、SSH 私钥、SSH 密码短语、SNMP 社区字符串和 SNMPv3 密钥在静态存储时均经过加密，绝不会通过 API 或仪表板返回。它们仅在通过 HTTPS 分发到所分配的探测器时在内存中解密。
- **严格的身份固定。** 系统绝不会盲目接受 SSH 主机密钥和 TLS 证书（WinRM HTTPS 和 Redfish）。固定一次 SHA-256 指纹后，如果主机的密钥或证书日后发生变更，采集会立即以 `HostKeyChanged` 或 `CertificateChanged` 状态暂停，直到你核查新指纹并点击 **信任新指纹并重试**。
- **自动锁定保护。** 出现 `AuthenticationFailed` 时，OneUptime 会立即暂停定时轮询，而不会继续使用错误凭据重试，从而防止 Active Directory 账户锁定和 `fail2ban` 封禁。修正凭据配置文件后，点击 **重试**。

## 在探测器和收集器之间切换

打开任意主机的 **设置** 页面：

- 在无代理主机上，点击 **切换为收集器**，然后在机器上运行该主机 **收集器** 页面上的命令。它会安装用于日志、Windows 事件日志或持续性能分析的 [OpenTelemetry Collector](/docs/telemetry/hosts)，并说明这台机器是哪台主机（`--host-name`）：无论机器自己叫什么名称，主机都会保留其历史记录、监视器、标签和所有者。
- 在收集器主机上，点击 **切换到无代理（探测器）**，选择协议、探测器和凭据配置文件，并在首次探测器轮询成功后停止收集器。

## 参考

| 设置 | 默认值 | 限制或说明 |
| --- | --- | --- |
| 采集频率 | 1 分钟 | 1 至 60 之间的整分钟数。读取间隔超过 5 分钟的主机不是在 15 分钟后，而是在连续缺少两次读取后才变为 **未上报**，它的 [Host Stopped Reporting](/docs/monitor/host-monitor) 监视器也会等待同样长的时间。 |
| 每个探测器的并发采集数 | 16 | 较慢的采集不会堆积 |
| 单次采集的最大报告大小 | 16 MiB | 规模更大的主机请使用 OpenTelemetry Collector |
| 连接测试超时 | 90 秒内启动，120 秒内完成运行 | 每个项目最多 10 个活动测试 |
| 采集的高占用进程数 | 在你打开 **采集高占用进程** 之前为零，之后为 25 | 1 至 100，通过 API 或 Terraform 在主机的 `collectionOptions` 中用 `maxProcesses` 设置 |
| 批量 CSV 导入 | 1 个批次 | 每次导入最多 250 台主机 |

## 故障排除

:::details 主机密钥或 TLS 证书不受信任或已更改
当主机提供未固定的 SSH 密钥（`HostKeyUntrusted`）或自签名 TLS 证书（`CertificateUntrusted`）时，请在目标机器上核对其 SHA-256 指纹并在 OneUptime 中信任它。如果密钥或证书发生了轮换（`HostKeyChanged` 或 `CertificateChanged`），请确认该轮换是有意为之，然后在主机的 **设置** 页面上点击 **信任新指纹并重试**。
:::

:::details 身份验证失败且采集已暂停
OneUptime 在遇到 `AuthenticationFailed` 时会自动暂停轮询，以防触发 Active Directory 锁定和 `fail2ban` 封禁。请在 **主机 → 配置 → 凭据配置文件** 下检查用户名、域、密钥或 SNMPv3 密钥，然后在主机的 **设置** 页面上点击 **重试**。
:::

:::details 读取指标或服务时权限被拒绝
请确认 Linux 用户可以读取 `/proc` 并运行 `systemctl list-units`，Windows 账户属于 `Remote Management Users` 和 `Performance Monitor Users` 且拥有 `root\cimv2` 的只读访问权限，或者 Redfish 用户具有 **ReadOnly** 角色。如果只有一部分被拒绝，例如 Windows 服务，其余部分仍会采集，主机的 **设置** 页面会列出缺少的内容及原因。
:::

:::details 主机无法访问或连接超时
请确认你的自定义探测器可以通过 TCP `22`（SSH）、TCP `5986`（WinRM HTTPS）、UDP `161`（SNMP）或 TCP `443`（Redfish）访问目标主机，并且主机防火墙允许来自探测器 IP 地址的流量。
:::

:::details 探测器未领取连接测试
请检查所选的自定义探测器已连接，并已更新至支持无代理主机采集的 OneUptime 版本。如果没有任何探测器领取测试，该测试将在 90 秒后过期。
:::

:::details 切换为收集器后，主机在列表中出现两次
收集器是用没有说明这台机器是哪台主机的命令安装的，例如 **添加主机** 中的命令，而机器自己的名称与主机在 OneUptime 中的名称不同：例如是 `web-prod-01`，而不是 `web-prod-01.example.com`。请在机器上运行第一台主机 **收集器** 页面上的命令，然后删除第二台主机。对于你自己手动设置的收集器，请改为在其环境中设置 `OTEL_RESOURCE_ATTRIBUTES=oneuptime.host.identifier=NAME`，其中 `NAME` 是第一台主机 **设置** 页面上的 **主机名 (host.name)**。
:::

## 后续步骤

:::cards
- [主机](/docs/telemetry/hosts): 用一条命令安装托管版 OpenTelemetry Collector。
- [主机 OpenTelemetry Collector](/docs/telemetry/host-otel-collector): 手动配置 `otelcol-contrib` 以收集日志和自定义抓取器数据。
- [主机监控](/docs/monitor/host-monitor): 针对 CPU、内存、磁盘、服务和裸金属 BMC 硬件发出警报。
- [自定义探测器](/docs/probe/custom-probe): 在你的私有网络内部署自定义探测器。
:::
