# Active Directory

当域控制器或其某个服务停止、域控制器之间不再复制目录，或者有人试图接管域时，你都会知道。你的域控制器运行的收集器与其他 Windows 主机相同。OneUptime 的默认配置会读取只有域控制器才有的内容，因此无需编写任何配置。

:::cards
- [OneUptime 会告诉你什么](#oneuptime-会告诉你什么)：域的每种故障，以及告知它的警报、监视器或规则。
- [完成设置](#完成设置)：六个步骤，先从收集器开始。
- [从网络检查](#从网络检查)：目录的端口、证书、DNS 记录和时钟。
- [试一试](#试一试)：三个小测试，证明它在你的域中有效。
:::

## OneUptime 会告诉你什么

| 出了什么问题 | 由什么告诉你 |
| --- | --- |
| 域控制器停机，或其磁盘写满 | 警报 **Host Stopped Reporting** 和 **High Filesystem Usage** |
| 它的某个服务停止，例如 Active Directory Domain Services、Kerberos、DNS 或 Netlogon | 警报 **Windows Service Stopped** |
| 域控制器之间不再复制目录或其组策略 | [针对它们所记录错误的警报](#复制失败时发出警报) |
| 目录不接受连接、其证书到期、其 DNS 记录消失，或其时钟偏移 | [从网络检查的监视器](#从网络检查) |
| 有人猜测密码、复制密码哈希，或更改管理员组、组策略或信任关系 | [安全规则](#开启安全规则) |

> [!NOTE]
> OneUptime 按照 Microsoft 的文档读取域控制器的事件和计数器。在依赖它之前，请先在你自己的域中[试一试](#试一试)。

## 开始之前

- 运行 Windows Server 2019 或更高版本的域控制器、每台上的管理员权限，以及从它们到你的 OneUptime URL 的出站 HTTPS。
- 编辑域控制器组策略的权限，如果[Windows 记录什么](#设置-windows-记录什么)由组策略决定。
- 位于同一网络中的[自定义探测器](/docs/probe/custom-probe)，用于[从网络检查](#从网络检查)。

## 完成设置

:::steps
### 添加你的域控制器

打开 **产品 → 基础设施 → 主机**，选择 **添加主机**，再选择 **Windows**。在每台域控制器上，在以管理员身份运行的 PowerShell 中运行所显示的命令。[添加主机](/docs/telemetry/hosts#添加主机)说明了它的选项。

每台域控制器都会出现在 **主机** 下。除了每台 Windows 主机都会发送的内容，它还发送其 Directory Service、DFS Replication 和 DNS Server 事件日志中的错误和警告，以及目录的五个数值：LDAP 会话数、每秒绑定数和搜索数、最近一次成功绑定所用的时间，以及等待中的复制操作数。

### 打开仪表板

打开 **产品 → 仪表板**，点击 **创建仪表板**，选择 **Active Directory Dashboard**。它并排显示你的域控制器：上述数值、目录的服务是否在运行、它们记录的错误，以及谁更改了账户、组和策略。

### 开启警报

在 **主机** 下打开其中一台域控制器，然后打开它的 **建议**。选择 **集群级（所有主机）**，勾选 **Host Stopped Reporting**、**High Filesystem Usage** 和 **Windows Service Stopped**，然后创建它们。每个都是针对你所有主机的一个监视器，包括你以后添加的主机。

**Windows Service Stopped** 监视随 Windows 启动的服务。要查看目录的哪些服务属于此类，请在域控制器上运行：

```powershell
Get-Service NTDS, Kdc, DNS, DFSR, Netlogon, W32Time, ADWS | Format-Table Name, StartType, Status
```

### 复制失败时发出警报

无法从其他域控制器复制的域控制器会在其事件日志中用以下事件之一说明这一点：

```text
1311 OR 1388 OR 1864 OR 1925 OR 1988 OR 2042 OR 2087 OR 2088 OR 2213 OR 4012
```

用[日志监视器](/docs/monitor/logs-monitor)对它们发出警报：

1. 转到 **监视器**，点击 **创建监视器**。点击 **更多监视器类型**，选择 **日志** 并输入名称。
2. 选择 **出现某条消息**，并将 **消息包含** 留空。
3. 打开 **更多字段**。在 **按属性过滤** 中添加属性 `winlog.event_id`，选择 **匹配**，并粘贴上面那一行。用同样的方式添加 `winlog.channel`，值为 `Directory Service OR DFS Replication`：DNS 服务器有它自己的 `4012`。在 **按属性分组** 中添加 `resource.host.name`。
4. 在 **何时发出警报** 中保留 **多于** `0`，并将 **时间窗口** 设为 **最近 24 小时**。
5. 在 **会发生什么** 中保留 **创建警报**，并将警报标题设为 `Active Directory replication fails on {{resource.host.name}}`。

每台域控制器都有自己的警报；当它一整天没有再记录这些事件中的任何一个时，警报就会解决。事件的文本会说明什么失败了，Microsoft 则说明了[如何查找原因](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/troubleshoot/troubleshooting-active-directory-replication-problems)。`2213` 和 `4012` 属于复制组策略的 DFS Replication。

### 开启安全规则

在 **产品 → 安全事件 → 概览** 中，点击 **开启推荐设置**。随后 OneUptime 会在你主机的日志中查找安全事件，并在有人猜测密码时告诉你。至于其他规则，请打开 **检测 → 规则库**，搜索 `Windows`，在你想要的规则处点击 **添加**。以下规则与域有关：

| 规则 | 它告诉你什么 |
| --- | --- |
| **Password hashes of a Windows domain requested** | 有人像域控制器彼此之间那样，请求了所有密码哈希的副本（DCSync） |
| **Crackable Kerberos tickets requested for many services** | 有人在收集可用来破解服务账户密码的票据（Kerberoasting） |
| **Group policy of a Windows domain changed** | 有人创建、更改、删除或链接了组策略 |
| **Windows account policy changed** | 有人更改了密码规则或账户锁定规则 |
| **Trust of a Windows domain changed** | 有人添加、更改或移除了与另一个域的信任关系 |
| **Windows auditing turned off** | 有人关闭了 Windows 所记录内容的一部分 |
| **Member added to a Windows administrators group** | 有人成为了管理员 |
| **Windows account locked out** | 某个账户因错误密码过多而被锁定 |
| **Windows event log cleared** | 有人清除了 Security 或 System 日志 |

### 设置 Windows 记录什么

这些规则读取 Windows 写入每台域控制器 Security 日志的内容。在它们需要的设置中，Windows Server 有两项是关闭的：对目录的更改，以及失败的 Kerberos 登录。在以管理员身份运行的 PowerShell 中，开启只在域控制器上才有意义的四项：

```powershell
auditpol /set /subcategory:"{0CCE923B-69AE-11D9-BED3-505054503030}","{0CCE923C-69AE-11D9-BED3-505054503030}","{0CCE9240-69AE-11D9-BED3-505054503030}" /success:enable
auditpol /set /subcategory:"{0CCE9242-69AE-11D9-BED3-505054503030}" /failure:enable
```

如果域控制器的高级审核策略由组策略设置，或者你希望如此，请改为在组策略中设置，位于 **Computer Configuration → Policies → Windows Settings → Security Settings → Advanced Audit Policy Configuration**。此后 Windows [只记录组策略所指明的内容](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/auditing/advanced-security-auditing-faq)，因此请指明规则读取的所有内容：

| 类别 | 设置，以及每项必须记录什么 |
| --- | --- |
| Account Logon | Kerberos Authentication Service：失败。Kerberos Service Ticket Operations：成功 |
| Account Management | Security Group Management：成功。User Account Management：成功和失败 |
| DS Access | Directory Service Access：成功。Directory Service Changes：成功 |
| Logon/Logoff | Logoff：成功。Logon：成功和失败 |
| Policy Change | Authentication Policy Change：成功 |

这样 Security 日志会更快写满，写满后会覆盖最早的事件：如果你要在其中回溯，请给它比初始 20 MB 更大的空间。其中大部分留在域控制器上。OneUptime 不接收成功的网络登录或服务登录，Kerberos 票据只接收可被破解的，也不接收域控制器或 Microsoft Entra Connect（`MSOL_…`）所做的目录复制。
:::

## 从网络检查

域控制器从内部看可能一切正常，而实际上没有人能访问它。添加以下监视器，由你的自定义探测器检查：

| 检查什么 | 监视器 | 输入什么 |
| --- | --- | --- |
| 目录会应答 | [端口](/docs/monitor/port-monitor) | `dc01.corp.example.com` 和端口 `389`，并打开 **要求 LDAP 应答**。端口 `3268` 是全局编录，`88` 是 Kerberos |
| 它用于 LDAP over TLS 的证书有效且不会很快到期 | [SSL 证书](/docs/monitor/ssl-certificate-monitor) | `https://dc01.corp.example.com:636`。对于你自己的证书颁发机构签发的证书，请[更改条件](/docs/monitor/ssl-certificate-monitor#故障排查) |
| 计算机能找到域控制器 | [DNS](/docs/monitor/dns-monitor) | `_ldap._tcp.dc._msdcs.corp.example.com`、记录类型 `SRV`，并以一台域控制器作为 DNS 服务器 |
| 它的时钟准确 | [NTP](/docs/monitor/ntp-monitor) | `dc01.corp.example.com`。默认条件在偏差达到一秒时发出警报；偏差达到五分钟时，Kerberos 会拒绝登录 |

## 试一试

| 这样做 | 会发生什么 |
| --- | --- |
| 在一台域控制器上将只有管理工具才使用的 Active Directory Web Services 停止十分钟：`Stop-Service ADWS`，然后 `Start-Service ADWS` | **Windows Service Stopped** 在大约五分钟后打开警报，并在服务运行后将其解决 |
| 创建一个空的组策略，然后删除它 | **Group policy of a Windows domain changed** 打开一个案例 |
| 在一台计算机上以测试账户在五分钟内用错误密码登录十次 | **Brute force from one IP address** 打开一个案例 |

## 故障排除

:::details 仪表板上目录的数值一直为空
该域控制器运行的可能是你自己的收集器配置，它只读取其中写明的内容：[更改主机收集的内容](/docs/telemetry/hosts#更改主机收集的内容)说明了要从 OneUptime 的默认配置中复制哪些接收器。如果它运行的是默认配置，请查看[其收集器的日志](/docs/telemetry/hosts#检查主机的收集器)，其中会在每次启动时说明未找到哪些日志和计数器。
:::

:::details 空的组策略没有打开案例
在你进行更改的那台域控制器上，查找它的创建事件（`5137`）和删除事件（`5141`）：

```powershell
Get-WinEvent -FilterHashtable @{ LogName = 'Security'; Id = 5137, 5141 } -MaxEvents 5 | Format-List TimeCreated, Message
```

如果没有，说明组策略的容器没有审核项。在 **Active Directory Users and Computers** 中开启 **View → Advanced Features**，并为 **System → Policies** 添加一项：主体 **Everyone**，**Success**，应用于 **This object and all descendant objects**。Microsoft 展示了[针对整个域的每一步点击](https://learn.microsoft.com/en-us/defender-for-identity/deploy/configure-windows-event-collection#configure-domain-object-auditing)。
:::

:::details 我们的某个服务会复制目录，每次复制都会打开案例
备份或密码同步可能有正当理由读取哈希。在 **检测 → 检测规则** 下打开规则 **Password hashes of a Windows domain requested**，并在 **Sigma 规则（YAML）** 中排除它的账户：

```yaml
detection:
  selection:
    EventID: 4662
    Properties|contains: 1131f6ad-9c07-11d1-f79f-00c04fc2dcd2
  filter_backup:
    SubjectUserName: svc-backup
  condition: selection and not filter_backup
```
:::

## 后续步骤

:::cards
- [安全事件](/docs/telemetry/security-events)：搜索你的域控制器所记录的内容，并编写自己的规则。
- [Microsoft Entra ID](/docs/integrations/microsoft-entra-id)：导入目录云端部分的登录和更改。
- [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr)：导入它的警报，包括域控制器上 Defender for Identity 的警报。
- [主机](/docs/telemetry/hosts)：更改你的主机收集的内容，并查看它们的收集器。
:::
