# NeuVector

在 [NeuVector](https://open-docs.neuvector.com/)（SUSE Security）产生容器运行时警报和 CVE 扫描报告时，实时在 OneUptime 的安全事件中接收它们，将发现结果关联到你监控的 Kubernetes 集群和节点，并通过安全剧本隔离受感染的容器。NeuVector 的 JSON Webhook 使用 HTTP Basic Auth 通过出站 HTTPS 将事件推送到 NeuVector 连接，因此不需要任何轮询，除非你启用容器隔离，否则你的控制器绝不需要入站互联网访问。

:::cards
- [设置连接](#设置连接): 创建 NeuVector 连接、配置其 JSON Webhook 并附加响应规则。
- [接收的内容](#接收的内容): NeuVector 威胁、事件、违规、CVE 报告和合规发现如何映射到 OCSF 事件和实体风险。
- [使用剧本隔离容器](#使用剧本隔离容器): 通过审批、受保护的实体和一键解除隔离来隔离受感染的容器和 Kubernetes Pod。
- [故障排除](#故障排除): 每个错误的含义以及修复方法。
:::

## 工作方式

```mermaid title="从 NeuVector 事件到安全案例和隔离"
flowchart TB
    nv["NeuVector 发出<br/>警报或 CVE 报告"] --> rule["响应规则触发<br/>oneuptime Webhook"]
    rule --> ingest["通过 Basic Auth<br/>POST 到 OneUptime"]
    ingest --> event["存为 OCSF 事件<br/>关联到集群"]
    event --> play["打开案例或更新<br/>实体风险"]
```

NeuVector 的响应规则通过 JSON Webhook 将匹配的安全事件和 CVE 扫描报告发送到 OneUptime 的安全事件摄取端点（`/security-events/v1/ingest?connection=<id>&format=neuvector`）。由于 NeuVector Webhook 使用 HTTP Basic Auth 而不是自定义标头进行认证，OneUptime 接受用户名 `oneuptime` 并将你的服务器遥测摄取密钥作为密码，从而避免密钥出现在 URL 中。

- 运行时威胁、事件、网络策略违规和被拒绝的准入控制事件会存储为 [OCSF](https://schema.ocsf.io/) Detection Finding 事件（类别 `2004`），并在达到连接的 **打开案例的起始严重程度** 时打开案例。
- CVE 扫描报告（`Container.Scan.Report`、`Host.Scan.Report`、`Registry.Scan.Report`、`Platform.Scan.Report`）会存储为 Vulnerability Finding 事件（类别 `2002`）。它们不会在每次扫描时都打开嘈杂的案例；相反，每种报告类型会向受影响节点的 **实体风险** 添加一次风险分，这样高严重性 CVE 会与运行时警报结合，在风险超过阈值时打开案例。
- 合规违规会存储为 Compliance Finding 事件（类别 `2003`），并以相同方式计入 **实体风险**。
- `Container.Quarantined` 和 `Container.Unquarantined` 事件会存储为 Informational 事件，从不打开案例，防止 OneUptime 隔离工作负载时形成反馈循环。

## 开始之前

- 在 OneUptime 中拥有项目所有者、项目管理员或安全管理员角色。安全成员和安全查看者可以查看连接，但不能更改它们。
- NeuVector 5.x（基于 NeuVector v5.7.0 编写），并拥有 `Settings > Configuration > Webhooks` 和 `Policy > Response Rules` 的访问权限。
- 从 NeuVector 控制器到你的 OneUptime 安装的出站 HTTPS。
- 如果还要通过剧本隔离容器：OneUptime 能够访问 NeuVector 控制器 REST API（通常为 `10443` 端口），以及具有查看和隔离工作负载权限的 NeuVector API 密钥（或用户账号）。

## 设置连接

:::steps
### 在 OneUptime 中添加连接

打开 **产品 → 安全事件 → 连接**（`/dashboard/{projectId}/security-events/connections`），点击 **添加连接**，选择 **NeuVector**，然后点击 **下一步**。如果只接收警报和 CVE 报告，请将所有控制器设置留空；如果要启用容器隔离，请填写下方的控制器设置。

### 保存之前先测试

点击 **保存前测试** 下的 **测试这些设置**。未设置控制器 URL 时，测试会确认仅推送模式，且不会发起任何出站请求。设置了控制器 URL 时，OneUptime 会检查连通性、TLS 验证、身份认证和工作负载读取权限。点击 **下一步**，在 **警报** 步骤中为连接填写 **名称**，选择 **打开案例的起始严重程度**，然后保存。

### 在 NeuVector 中添加 JSON Webhook

保存连接后会打开 **发送警报**（之后你也可以从连接所在行重新打开它）。选择一个服务器摄取密钥，然后在 NeuVector 控制台中打开 `Settings > Configuration > Webhooks`，点击 `Add`，开启 `Use Basic Auth`，并填写：

| NeuVector 字段 | 值 |
| --- | --- |
| Name | `oneuptime` |
| Type | `JSON` |
| URL | `https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=neuvector` |
| Username | `oneuptime` |
| Password | 你的 OneUptime 服务器遥测摄取密钥 |

### 附加响应规则

打开 `Policy > Response Rules` 并添加规则，使其 `Actions` 包含指向 `oneuptime` 的 `webhook`：

- `Security Event` 规则：匹配运行时威胁、进程/文件/权限事件和网络策略违规。
- `CVE Report` 规则（可选）：转发容器、主机、镜像仓库和平台漏洞扫描报告。

一旦有匹配的事件触发，**发送警报** 就会报告到达时间并直接链接到 **查看警报**。
:::

| 设置 | 填写什么 |
| --- | --- |
| **控制器 URL** | 仅用于隔离容器：OneUptime 通过 `https` 访问 NeuVector 控制器 REST API 的地址（通常为 `10443` 端口），例如 `https://neuvector-controller.example.com:10443`。 |
| **用户名** | 位于 **更多字段** 下，可选：仅在使用 NeuVector 用户账号而非 API 密钥登录时填写。需要具有隔离工作负载权限的角色。 |
| **API 密钥** | 仅用于隔离容器：`name:secret` 格式的 NeuVector API 密钥，具有查看和隔离工作负载的权限。推荐优先于用户名和密码使用；静态加密存储，API 从不返回。 |
| **密码** | 位于 **更多字段** 下，可选：不使用 API 密钥时，上述 NeuVector 用户账号的密码。静态加密存储，API 从不返回。 |
| **CA 证书** | 位于 **更多字段** 下，可选：当集群或私有 CA 签发了控制器的证书时，填写该 CA 的 PEM 格式证书。OneUptime 会据此验证控制器的 TLS 证书，且从不跳过 TLS 验证。 |

## 接收的内容

每条 NeuVector 事件都会以供应商和产品 `NeuVector` 存储，并映射到 OCSF：

| NeuVector 负载 | OCSF 类别 | 打开案例 | 计入实体风险 |
| --- | --- | --- | --- |
| 威胁（`threat_id`、IPS/WAF/DLP） | Detection Finding（`2004`） | 达到 **打开案例的起始严重程度** 时 | 是 |
| 运行时事件（进程、权限、文件、隧道、软件包） | Detection Finding（`2004`） | 达到 **打开案例的起始严重程度** 时 | 是 |
| 网络策略违规（`policy_action`） | Detection Finding（`2004`） | 达到 **打开案例的起始严重程度** 时 | 是 |
| 准入控制（`Denied`、`Violation`） | Detection Finding（`2004`） | 达到 **打开案例的起始严重程度** 时 | 是 |
| CVE 扫描报告（`*.Scan.Report`） | Vulnerability Finding（`2002`） | 通过实体风险阈值 | 是（每种报告类型一次） |
| 合规违规（`Compliance.*.Violation`、CIS） | Compliance Finding（`2003`） | 通过实体风险阈值 | 是（每种检查类型一次） |
| `Container.Quarantined` / `Container.Unquarantined` | Detection Finding（`2004`，Informational） | 从不 | 否 |
| `Exposure.Report`（如果通过 JSON syslog 转发） | Network Activity（`4001`，Informational） | 从不 | 否 |

每条事件都会关联回 OneUptime 已经在监控的基础设施：

- `host_name` 会填充 **源主机** 和 **目标主机**，直接链接到 OneUptime 的 **主机**、**Kubernetes 节点** 和 **实体风险**。
- `cluster_name` 会存储在可观测对象（observables）和 `k8s.cluster.name` 中，链接到你的 **Kubernetes集群** 以及影响该集群的任何 **事件**。
- 容器和 Pod 工作负载会作为 **容器** 实体附加，格式为 `<namespace>/<workload_name>`（独立容器为 `<workload_name>`），因此案例会按受感染的 Pod 分组，而不会将同一节点上不相关的 Pod 合并在一起。
- 扫描报告中的严重和高危 CVE ID 会存储在 `neuvector.cve.*` 属性和可观测对象中，以便你跨集群搜索任意 CVE。

## 使用剧本隔离容器

当你的 NeuVector 连接配置了 **控制器 URL** 和凭据后，安全剧本就可以隔离受感染的容器并解除隔离：

- **在 NeuVector 中隔离容器** — 在 NeuVector 中解析案例的 **容器** 实体，并使用 `{"config": {"quarantine": true}}` 调用 `PATCH /v1/workload/{id}`，阻止进出该 Pod 的所有网络流量。由于这是一个破坏性操作，默认会等待审批。
- **在 NeuVector 中解除容器隔离** — 解除隔离（`{"config": {"quarantine": false}}`），也可直接在剧本运行记录上通过一键 **释放** 撤销操作触发。

重要的安全行为：

- **仅限容器和 Pod：** NeuVector 的 REST API 只隔离容器和 Pod 工作负载，不会隔离 Kubernetes 工作节点或 Linux 主机。仅涉及主机的警报绝不会发送到 NeuVector 隔离操作。
- **Pod 容器解析：** 在 Kubernetes 中，NeuVector 只接受对 Pod 容器（`share_ns_with` 为空）执行隔离。如果容器 ID 指向子应用容器，OneUptime 会自动沿着 `share_ns_with` 隔离对应的 Pod 容器。
- **歧义保护：** 如果不带命名空间的裸容器名称匹配到多个命名空间中的多个运行中 Pod，OneUptime 会拒绝猜测并明确使该步骤失败，而不会错误地隔离其他 Pod。
- **受保护的实体：** 在 **安全事件 → 受保护的实体** 下添加类型为 **容器** 的关键命名空间或工作负载（例如 `kube-system/*` 或 `neuvector/*`），确保剧本绝不会隔离它们。

## 故障排除

| 症状 | 原因和解决方法 |
| --- | --- |
| Webhook 返回 HTTP `401` | 检查 NeuVector 中是否开启了 `Use Basic Auth`，用户名是否为 `oneuptime`，密码是否为有效的服务器遥测摄取密钥。 |
| Webhook 返回 HTTP `400` | 确认 URL 包含从 **发送警报** 复制的 `?connection=<id>&format=neuvector`，且 NeuVector Webhook 的 `Type` 设置为 `JSON`。 |
| 控制器测试因不受信任的证书错误而失败 | NeuVector 控制器在 `10443` 端口上通常使用自签名证书或集群 CA 证书。请将签发该证书的 CA 证书（PEM 格式）粘贴到 **更多字段 → CA 证书** 下。 |
| 隔离返回 HTTP `401` 或 `403` | 确认 **API 密钥** 的格式为 `name:secret`、尚未过期，并且属于有权查看和隔离工作负载的 NeuVector 角色。 |
| 隔离报告该工作负载无法被隔离 | 使用主机网络的 Pod（`hostNetwork: true`）以及 NeuVector 自身的系统容器在 NeuVector 中的 `cap_quarantine: false`，无法被隔离。 |

:::details NeuVector 发送了警报，但没有存储任何警报
NeuVector 发送的内容由后台工作进程存储：在应用上设置了 `DISABLE_QUEUE_WORKERS=true` 且没有单独工作进程部署的自托管安装中，警报会被接收，却永远不会被存储。**测试连接** 会把它显示为失败的 **Background workers** 检查。把它设为 `false`，或运行工作进程部署（Helm：`worker.enabled: true`）。
:::

## 后续步骤

:::cards
- [安全事件](/docs/telemetry/security-events): 搜索、关联分析 NeuVector 发送的内容，并据此发出警报。
- [安全案例](/docs/telemetry/security-cases): 处理 NeuVector 的检测打开的案例，并通过剧本隔离容器。
- [集成概述](/docs/integrations/index): 你可以连接的其他工具。
:::
