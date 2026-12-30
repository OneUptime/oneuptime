# CrowdSec

[CrowdSec](https://www.crowdsec.net/) 一产生警报，就在 OneUptime 的安全事件中接收这些警报，用 CrowdSec 封禁你项目的封禁列表中的地址，并将你的事件与 CrowdSec 封禁的地址进行匹配。CrowdSec 自己的通知插件会把每个警报发送到一个 CrowdSec 连接，该连接会根据 CrowdSec 的检测打开案例。开启封禁后，OneUptime 会通过 CrowdSec 的 Local API 封禁你封禁的每个地址和网络，在你的 bouncer 能显示验证码的地方用验证码质询，读取该 Local API 的每个 bouncer 都会执行它。当 CrowdSec 自己封禁了你自己的某个地址时，OneUptime 会立即告诉你。威胁情报源会像 bouncer 一样读取 CrowdSec 的决策，因此来自 CrowdSec 在别处封禁的地址的登录或 VPN 会话也会被匹配。

:::cards
- [设置连接](#设置连接): 一个连接，以及把 CrowdSec 的警报发送到该连接的通知。
- [接收的内容](#接收的内容): 每个 CrowdSec 警报如何成为一个安全事件。
- [用 CrowdSec 封禁地址](#用-crowdsec-封禁地址): 在 CrowdSec 中封禁你封禁列表中的地址和网络，或用验证码质询它们。
- [你自己的 CA，以及使用证书的机器](#使用你自己的-ca-的-local-api): 访问由你自己的 CA 签发证书的 Local API，并用 TLS 证书登录。
- [当 CrowdSec 封禁你自己的地址时](#当-crowdsec-封禁你自己的某个地址时): 它打开的案例，以及修复方法。
- [读取 CrowdSec 的决策](#读取-crowdsec-的决策): CrowdSec 封禁的地址（包括其社区封禁列表），作为威胁情报源。
- [读取 CrowdSec 的封禁列表](#读取-crowdsec-的封禁列表): CrowdSec Console 提供的列表，作为威胁情报源。
- [故障排除](#故障排除): 每个错误的含义，以及需要更改什么。
:::

## 工作方式

```mermaid title="从 CrowdSec 警报到安全事件"
flowchart TB
    crowdsec["CrowdSec<br/>产生警报"] --> profile["profile 将其发送到<br/>oneuptime 通知"]
    profile --> post["http 插件把它<br/>发送到连接"]
    post --> event["存储为<br/>Detection Finding"]
```

CrowdSec 的 Local API 会把 profile 发送到某个通知的每个警报交给该通知的插件。连接的通知使用 CrowdSec 的 `http` 插件：它以 CrowdSec 自己的 JSON 格式，带上你的摄取密钥并指明连接，把警报发送到安全事件的摄取端点。OneUptime 将其存储为 [OCSF](https://schema.ocsf.io/) Detection Finding 事件（类别 `2004`），用你的检测规则检查它，并为 CrowdSec 自己的、达到或高于连接的 **打开案例的起始严重程度** 的每个检测打开一个案例。不进行任何轮询：警报会在 CrowdSec 产生它后几秒内到达。

## 开始之前

- 在 OneUptime 中拥有项目所有者、项目管理员或安全管理员角色。安全成员和安全查看者可以查看连接，但不能更改它们。
- CrowdSec 1.5 或更高版本，以及它的 Local API 和随附的 `http` 通知插件。本页基于 CrowdSec v1.8.2 编写。
- 从运行 CrowdSec 的 Local API 的主机到你的 OneUptime 的出站 HTTPS。
- 如果还要封禁地址：OneUptime 能够访问的 Local API，以及一台供 OneUptime 使用、以密码或 TLS 客户端证书登录的机器（见 [用 CrowdSec 封禁地址](#用-crowdsec-封禁地址)）。
- 如果要读取 CrowdSec 的决策：OneUptime 能够访问的 Local API，以及一个供 OneUptime 使用的 bouncer（见 [读取 CrowdSec 的决策](#读取-crowdsec-的决策)）。

## 设置连接

:::steps
### 在 OneUptime 中添加连接

打开 **产品 → 安全事件 → 连接**（`/dashboard/{projectId}/security-events/connections`），点击 **添加连接**，选择 **CrowdSec**，然后点击 **下一步**。如果只接收警报，请把下表中的所有设置留空；如果还要封禁地址，请填写它们。

### 保存之前先测试

点击 **保存前测试** 下的 **测试这些设置**。未设置 Local API 时，测试会如实说明，并且不联系任何地方；设置了 Local API 时，测试会访问它并以该机器的身份登录，且不保存任何内容。然后点击 **下一步**，在 **警报** 步骤中为连接填写 **名称**，选择 **打开案例的起始严重程度**，然后创建它。

### 在 CrowdSec 主机上保存通知

创建连接会打开它的 **发送警报**，之后你也可以从连接所在行再次打开它。在 **选择一个摄取密钥** 中选好密钥，然后把它显示的通知（已填好你的密钥和连接）保存到运行 CrowdSec 的 Local API 的主机上：

```yaml title="/etc/crowdsec/notifications/oneuptime.yaml"
type: http
name: oneuptime

# info or quieter: at debug, CrowdSec logs each request's headers.
log_level: info

format: |
  {{.|toJson}}

url: https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=crowdsec
method: POST
headers:
  Content-Type: application/json
  x-oneuptime-token: YOUR_INGESTION_TOKEN
```

### 将你的 profile 的警报发送到该通知

在 `/etc/crowdsec/profiles.yaml` 中，把 `oneuptime` 添加到每个其警报应由 OneUptime 接收的 profile 的 `notifications` 中，然后重新加载 CrowdSec：

```yaml title="/etc/crowdsec/profiles.yaml"
notifications:
  - oneuptime
```

```bash
sudo systemctl reload crowdsec
```

### 发送测试警报

```bash
sudo cscli notifications test oneuptime
```

**发送警报** 会显示警报何时到达，**查看警报** 会在安全事件中打开它。它是一个严重程度为 Informational 的事件，不会打开案例。
:::

| 设置 | 填写什么 |
| --- | --- |
| **Local API 的 URL** | 仅用于封禁地址：OneUptime 访问 CrowdSec 的 Local API 的地址，例如 `https://crowdsec.example.com:8080`。只要跨越网络，就使用 `https`。 |
| **机器 ID** | 仅用于封禁地址：OneUptime 以密码登录时所用的机器，在 CrowdSec 主机上用 `sudo cscli machines add oneuptime --auto -f -` 添加。以证书登录的机器不需要它。 |
| **用 CrowdSec 封禁地址** | 新连接上是关闭的。开启后，它会在 CrowdSec 中封禁你封禁列表中的地址、范围和网络，并且需要 Local API 的 URL 和一台机器（见 [用 CrowdSec 封禁地址](#用-crowdsec-封禁地址)）。 |
| **用验证码质询** | 新连接上是关闭的。开启后，质询在 CrowdSec 中是一个验证码决策。只有在你的 bouncer 能显示验证码时才开启它：防火墙 bouncer 无法显示，会放行该地址（见 [用验证码质询](#用验证码质询)）。 |
| **机器密码** | 仅用于封禁地址：`cscli` 为该机器打印的密码。对于以证书登录的机器，请留空。它会被加密，API 从不返回，也不会再次显示。在连接上用 **更新凭据** 替换它。 |
| **CA 证书** | 位于 **更多字段** 下，可选：当你自己的 CA 签发了 Local API 的证书时，该 CA 的证书（PEM）。OneUptime 随后会据此验证 Local API 的证书（见 [使用你自己的 CA 的 Local API](#使用你自己的-ca-的-local-api)）。 |
| **客户端证书** | 位于 **更多字段** 下，可选：对于以 TLS 证书代替密码登录的机器，填写其证书（PEM）。 |
| **客户端密钥** | 位于 **更多字段** 下，与客户端证书一起填写：其私钥（PEM），不带密码短语。像密码一样加密保存。 |

**警报** 步骤还有可选的 **描述**，以及默认开启的 **已启用**。未启用的连接会把收到的警报保留为事件，不会据此打开案例。

在容器中，通知放在挂载到 `/etc/crowdsec/notifications/` 的文件夹里，重启容器后会读取它。Kubernetes 安装会在其 Helm 值的 `config.notifications` 下指定它，`profiles.yaml` 则放在旁边的 `config` 下。

## 接收的内容

CrowdSec 发送的每个警报都会成为一个 Detection Finding 事件（OCSF 类别 `2004`），供应商和产品均为 `CrowdSec`：

| CrowdSec 字段 | OneUptime 列 |
| --- | --- |
| `uuid`，没有它的警报则为其哈希 | 事件 UID，也是去重所依据的值 |
| `stop_at`，或 `start_at` | 事件时间 |
| `scenario` | 规则 ID 和规则名称：场景在 CrowdSec Hub 上的标题，或其名称 |
| `source.ip`，或 `Ip` 警报的 `source.value` | 主体 IP |
| 警报或其事件的 `target_fqdn` 或 `target_host`，否则为其事件指明的 `machine` | 目标主机 |
| `target_user`、`target_uri` | 目标用户和资源 |
| 第一个决策的 `type` | 状态：封禁为 `Blocked`，验证码为 `Challenge`，没有决策或处于模拟模式时为 `Logged` |
| 场景的行为 | 严重程度，以及其 MITRE ATT&CK 战术和技术 |
| 其他所有内容，例如 `source.cn`、`source.as_name` 和 `events_count` | `attributes`：警报的字段展平为点分隔的键，其前 10 个事件完整保留，以及 `crowdsec.` 下的 OneUptime 解读 |

CrowdSec 警报没有自己的严重程度，因此 OneUptime 依据场景检测的内容来确定，按 CrowdSec Hub 的标注（`ssh:bruteforce`、`http:exploit`）：

| 行为 | 严重程度 |
| --- | --- |
| 漏洞利用，例如 CVE 或 AppSec 组件拦截的内容，或攻击者进入后所做的事 | High |
| 暴力破解、拒绝服务、欺诈、不可能的登录，或 OneUptime 无法归类的行为 | Medium |
| 扫描、探测、爬取、机器人、垃圾信息和云审计变更 | Low |
| CrowdSec 自己的测试场景 | Informational |

当 **打开案例的起始严重程度** 为 **高及以上** 时，CrowdSec 的漏洞利用会打开案例，而它对扫描器和密码猜测者的日常封禁会作为事件留给你的检测规则。只有 CrowdSec 自己的检测会打开案例。有人用 `cscli` 或在 CrowdSec Console 中添加的决策、CrowdSec 封禁列表中的地址、测试警报，以及返回的 OneUptime 自己的封禁，严重程度都是 Informational，不会打开任何案例。像 `cscli notifications reinject` 那样发送两次的警报只存储一次。

## 用 CrowdSec 封禁地址

在连接上开启 **用 CrowdSec 封禁地址**，你项目 [封禁列表](/docs/telemetry/security-cases#封禁列表) 中的地址、范围和网络就会在 CrowdSec 中被封禁。读取其 Local API 的每个 bouncer（例如其防火墙、nginx 和 Traefik bouncer）都会在其运行的位置封禁地址或范围，就像它执行 CrowdSec 自己的封禁一样。封禁与执行你封禁列表的其他每个地方一样，经过相同的审批、相同的自动响应限制和相同的 **解除**。

新连接上这个开关是关闭的。要开启它：

1. 在 CrowdSec 主机上为 OneUptime 添加一台机器，该命令会打印它的密码：

   ```bash
   sudo cscli machines add oneuptime --auto -f -
   ```

2. 让 OneUptime 能访问 Local API。除非另行指定，Local API 监听 `127.0.0.1:8080`：在 CrowdSec 的 `config.yaml` 中设置 `api.server.listen_uri`，通过 TLS 或在 `https` 代理之后提供 Local API，并让 OneUptime 的地址通过你的防火墙。
3. 编辑连接，填写 **Local API 的 URL** 和 **机器 ID**，把密码填入 **机器密码**，开启 **用 CrowdSec 封禁地址**，然后保存。以 TLS 证书登录的机器则改为提供其 **客户端证书** 和 **客户端密钥**（见 [用 TLS 证书登录](#用-tls-证书登录)）。之后 **测试连接** 会检查该机器能否登录并读取 OneUptime 的封禁，且不更改任何内容。

封禁如何创建，又如何结束：

- 每个封禁都是一个封禁决策，像 `cscli decisions add` 那样创建，场景为 `oneuptime/blocklist`。CrowdSec 把它作为手动决策保存，因此除非你共享手动决策，否则它绝不会与 CrowdSec 的 Central API 共享。OneUptime 只读取和移除自己的封禁，绝不动人或 CrowdSec 创建的封禁。
- 有结束时间的封禁会一直持续到恰好那个时间，届时无论 OneUptime 能否访问 CrowdSec，CrowdSec 都会自行解除它。直到被解除为止的封禁在 CrowdSec 中是一个 7 天的封禁，剩余 3 天或更少时会续期，因此 OneUptime 不再维持的封禁会在一周内结束。
- **解除** 会在 1 分钟内移除该封禁。在 CrowdSec 中通过 `cscli decisions delete` 或清空（flush）移除的封禁，只要封禁仍然有效，就会在几分钟内重新创建。
- 位于 CrowdSec 某个允许列表中的地址或范围绝不会被封禁：封禁会显示它在那里未生效，并指明该允许列表；已创建的封禁会在允许列表包含该地址后被移除。
- 你项目自己的地址，例如你的 **受信任的代理**、负载均衡器和边缘网络，在任何地方都不会被封禁，包括 CrowdSec。当 CrowdSec 自己封禁了其中一个时，OneUptime 会告诉你（见 [当 CrowdSec 封禁你自己的某个地址时](#当-crowdsec-封禁你自己的某个地址时)）。
- 域名、URL 或文件不会发送给 CrowdSec。

当 Local API 无法访问时，CrowdSec 中不会有任何变化：它持有的封禁仍然保留，并按期结束。**封禁列表** 上的 **生效于** 会显示 CrowdSec 最后一次持有每个封禁的时间，以及它以什么形式持有，OneUptime 会在 1 分钟后重试，之后每次等待两倍的时间，最长 30 分钟。新的封禁会一直等到能够创建为止。

### 用验证码质询

开启连接上的 **用验证码质询** 后，质询（攻击活动中的 **质询此网络**、案例的 **改为质询**、会进行质询的自动响应策略）在 CrowdSec 中就是一个 `captcha` 决策。它像封禁一样被创建、读回、续期和解除。只有部分 bouncer 会显示验证码：

| Bouncer | 它如何处理 `captcha` 决策 |
| --- | --- |
| nginx, OpenResty | 一旦有了验证码提供商的密钥（`CAPTCHA_PROVIDER`、`SITE_KEY`、`SECRET_KEY`），就显示验证码。在此之前，它按 `FALLBACK_REMEDIATION` 的设置处理：除非你改过，否则为封禁。 |
| Traefik | 一旦设置了验证码提供商（`captchaProvider`、`captchaSiteKey`、`captchaSecretKey`），就显示验证码，在此之前封禁该地址。 |
| Cloudflare Worker | 在 `actions` 包含 `captcha` 的每个区域中显示 Cloudflare Turnstile。 |
| 防火墙 | 什么都不做：它只执行封禁（`supported_decisions_types: [ban]`），会放行该地址。 |

开关关闭时，质询不会在 CrowdSec 中应用，其 **生效于** 会说明如何更改。自动响应策略的质询在无法保持质询的地方会改为封禁，因此在那里它会是一个封禁。

### 按 AS 划分的网络

按 AS 划分的整个网络（就像攻击活动中的 **质询此网络** 所质询的那样）在 CrowdSec 中是作用域为 `AS` 的决策，其值只有编号（`AS64500` 对应 `64500`）：开启 **用验证码质询** 后为验证码，封禁该网络时为封禁。它像地址的决策一样被读回、续期和解除。只有向 Local API 请求 AS 决策的 bouncer 才会执行它，例如会比对每个请求的 AS 的 Cloudflare Worker bouncer。防火墙、nginx、OpenResty 和 Traefik bouncer 只读取地址和范围，封禁的 **生效于** 会说明这一点。

## 使用你自己的 CA 的 Local API

当 Local API 提供由你自己的 CA 签发的证书时（CrowdSec 的 `config.yaml` 中的 `api.server.tls.cert_file`），请把该 CA 的证书粘贴到 **凭据** 步骤中 **更多字段** 下的 **CA 证书**，并使用以 `https` 开头的 **Local API 的 URL**。OneUptime 随后只依据该 CA 验证 Local API 的证书，同时仍会检查其名称和有效期，并且从不跳过验证。不提供它时，Local API 的证书会依据 OneUptime 对每个请求都信任的 CA 进行验证。

### 用 TLS 证书登录

机器可以用 TLS 客户端证书代替密码登录，即 CrowdSec 的 mTLS。不需要用 `cscli` 命令添加它：满足以下条件时，Local API 会在机器首次登录时创建该机器，且已通过验证，名称为 `<the certificate's CN>@<OneUptime's address>`：

- `config.yaml` 中的 `api.server.tls.ca_cert_path` 指向签发该证书的 CA；
- 证书的 OU 是 `api.server.tls.agents_allowed_ou` 列出的值之一：除非你改过，否则为 `agent-ou`。

例如，使用你的 CA 的证书和密钥：

```bash
printf 'extendedKeyUsage=clientAuth\n' > client.ext
openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout oneuptime.key -out oneuptime.csr -subj "/OU=agent-ou/CN=oneuptime"
openssl x509 -req -in oneuptime.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 365 -extfile client.ext -out oneuptime.crt
```

把 `oneuptime.crt` 粘贴到 **客户端证书**，把 `oneuptime.key` 粘贴到 **客户端密钥**，让 **机器 ID** 和 **机器密码** 留空，然后保存。OneUptime 会像保存密码一样保存这两者：加密保存，API 从不返回。带密码短语的密钥会被拒绝：用 `openssl pkey -in oneuptime.key -out oneuptime-plain.key` 将其保存为不带密码短语的版本。**测试连接** 会指明 Local API 让它以哪台机器的身份登录。

## 当 CrowdSec 封禁你自己的某个地址时

OneUptime 从不封禁你项目视为自己的地址（其 **受信任的代理**、负载均衡器、边缘网络、探测器以及其记录中指明的地址），无论在 CrowdSec 中还是在任何地方。但 CrowdSec 会自行做出决策：针对你自己的代理转发的流量触发的场景可能会封禁该代理的地址，随后每个 bouncer 都会切断代理背后的所有人。

当 CrowdSec 发送的警报包含针对其中某个地址的决策时（无论是 CrowdSec 自己的、某个人的还是某个列表的），OneUptime 会立即告诉你：

- 该警报的安全事件会以此开头，例如 `CrowdSec banned your own address 203.0.113.10.`，并说明该地址是什么；其 `oneuptime.crowdsec.own_address` 属性会指明它；
- 无论连接的 **打开案例的起始严重程度** 如何，都会打开一个单独的 High 案例，在案例打开期间，之后对该地址的封禁也会并入其中。未启用的连接不会打开任何案例；
- 你的安全管理员（没有安全管理员时为项目所有者）会收到一封带有案例链接的电子邮件。

私有地址只有在你的某条记录指明它时才算数，例如受信任代理的范围：CrowdSec 自己的 `crowdsecurity/whitelists` 默认会排除私有范围。保护某个地址的内容只会在所有阅读该案例的人都可以看到的地方指明，因此主机或云资源的名称会被省略。

案例的 **响应计划** 给出了修复方法：

1. **解除 CrowdSec 的封禁** 会通过连接结束该地址上所有正在生效的决策，无论它们是谁做出的：在 **用 CrowdSec 封禁地址** 开启时，项目所有者、项目管理员和安全管理员只需点击一次。否则，该步骤会给出要在 CrowdSec 主机上运行的命令：

   ```bash
   sudo cscli decisions delete --ip 203.0.113.10
   ```

2. 在 CrowdSec 主机上把该地址加入允许列表（CrowdSec 1.6.8 或更高版本），使它再也不会被封禁。添加后也会立即解除 CrowdSec 对它的决策：

   ```bash
   sudo cscli allowlists create oneuptime-own-addresses -d "Your own addresses, from OneUptime"
   sudo cscli allowlists add oneuptime-own-addresses 203.0.113.10 -d "Your own address, from OneUptime"
   ```

如果该地址属于某个代理，CrowdSec 封禁它是因为把代理转发的请求当成了代理自己的请求：让代理后面的 Web 服务器记录每个请求的客户端地址（其 `X-Forwarded-For`），这样 CrowdSec 就会评判客户端。

## 读取 CrowdSec 的决策

来源为 **CrowdSec 决策** 的 [威胁情报源](/docs/telemetry/threat-intelligence) 会像 Local API 的某个 bouncer 那样读取 Local API 持有的决策，并将你的其余事件与这些决策进行匹配：来自 CrowdSec 所封禁地址的登录、VPN 会话或流量都会被匹配，即使 CrowdSec 从未见过它。它会读取每一条决策，无论由谁做出：CrowdSec 自己的检测、只有 Security Engine 才能收到的社区封禁列表、Console 及其订阅的封禁列表，以及通过 `cscli decisions add` 添加决策的人。

:::steps
### 为 OneUptime 添加 bouncer

在 CrowdSec 主机上添加一个 OneUptime 专用的 bouncer，该命令会输出它的 API 密钥：

```bash
sudo cscli bouncers add oneuptime-threat-intel
```

bouncer 的密钥只能读取决策。切勿重复使用其他 bouncer 的密钥：Local API 会记录每个 bouncer 在其决策中读到了哪里，同一个密钥的两个读取方都会错过发送给另一方的内容。

### 让 OneUptime 能访问 Local API

除非另行指定，Local API 监听 `127.0.0.1:8080`：在 CrowdSec 的 `config.yaml` 中设置 `api.server.listen_uri`，通过 TLS 或在 `https` 代理之后提供 Local API，并让 OneUptime 的地址通过你的防火墙。情报源会依据 OneUptime 对每个请求都信任的 CA 验证 Local API 的证书，并且不接受自己的 CA 证书：由你自己的 CA 签名的 Local API 由连接读取（见 [使用你自己的 CA 的 Local API](#使用你自己的-ca-的-local-api)），而不是由情报源读取。

### 创建情报源

打开 **产品 → 安全事件 → 检测 → 威胁情报**，点击 **创建威胁情报源**，选择 **CrowdSec 决策**，然后填写它的 **Local API 的 URL**（与 bouncer 的 `api_url` 相同）和 **Bouncer API 密钥**。新的 CrowdSec 情报源每 5 分钟读取一次。
:::

情报源读取决策的方式：

- 像 bouncer 一样通过决策流 `GET /v1/decisions/stream` 读取：首次轮询时以及每天一次读取所有生效中的决策（`startup=true`），其间读取自上次轮询以来的变化。它请求所有决策（`dedup=false`），包括地址和范围的决策，但不请求 OneUptime 自己的决策（`scenarios_not_containing=oneuptime/`）。
- 每条决策都是一个以其场景命名的指标，在决策持续期间有效：决策结束时，无论是否轮询，它都会停止匹配。用 `cscli decisions delete` 删除的决策会在下一次轮询时停止匹配。
- 针对某个范围的决策（例如 Console 的封禁列表所创建的决策）会被该范围内的每个地址匹配。处于模拟模式、CrowdSec 在任何地方都不执行的决策不会被读取。
- 当 [用 CrowdSec 封禁地址](#用-crowdsec-封禁地址) 开启时，OneUptime 以场景 `oneuptime/blocklist` 创建的自身封禁永远不会被作为指标读回，因此封禁永远不会以情报的形式回来再次封禁它自己。
- 轮询失败时，Local API 可能已经把 bouncer 的读取位置往前移了，因此下一次轮询会重新读取所有决策。设置新的 **Local API 的 URL** 或 **Bouncer API 密钥** 后的第一次轮询也是如此。

这些决策属于 CrowdSec：你可以在自己的工具中使用你的 Security Engine 收到的内容，但绝不能转给他人。情报源的指标只与它自己项目的事件进行匹配，绝不会与其他项目共享。

## 读取 CrowdSec 的封禁列表

CrowdSec Console 以 Raw IP List 集成的形式提供你的组织订阅的封禁列表：每行一个地址，受用户名和密码保护。[威胁情报源](/docs/telemetry/threat-intelligence) 会读取它们，并将你的事件与它们进行匹配：

1. 在 CrowdSec Console 中创建一个 Raw IP List 集成。IP 聚合（IP aggregation）可以保持开启：它生成的范围（例如 `198.51.100.0/24`）会被其中的每个地址匹配。复制它的端点、用户名和密码。
2. 在 OneUptime 中打开 **产品 → 安全事件 → 检测 → 威胁情报**，点击 **创建威胁情报源**，然后选择 **指标列表**。
3. 把端点粘贴为 **列表 URL**，在 **登录** 下选择 **用户名和密码**，并粘贴两者。在 CrowdSec 的 Community 计划上（每天只允许下载一次），把 **轮询间隔（分钟）** 设为 `1440`。

这些列表属于 CrowdSec：你可以在自己的工具中使用它们，但不能转给他人。OneUptime 不提供自己的列表。

## 测试连接

连接所在行中的 **测试连接** 和表单中的 **测试这些设置** 在 API 进程中运行，而不是在后台工作进程中运行。它们按顺序运行以下检查：

| 检查 | 检查的内容 |
| --- | --- |
| **配置** | 各项设置要么全部为空，要么指明一个 Local API 和一台机器（其 ID 和密码，或其客户端证书和密钥），并且格式正确：每个证书均为 PEM，客户端密钥与证书相匹配，并通过 `https` 使用。如果这一项失败，不会联系任何地方。 |
| **Reach CrowdSec's Local API** | `GET /health` 有响应，并且通过 `https` 时其证书有效：如果你提供了 **CA 证书**，则须由它签发。未设置 Local API 时，该检查会说明连接只接收警报，后面三项不会运行。 |
| **Sign in to the Local API** | `POST /v1/watchers/login` 接受该机器及其密码，或其客户端证书，并指明它以哪台机器的身份登录。 |
| **Read CrowdSec's allowlists** | `GET /v1/allowlists` 有响应，以及允许列表中有多少地址和范围。早于 1.6.8 的 Local API 没有允许列表，会通过此检查。 |
| **Block with CrowdSec** | 仅在开启 **用 CrowdSec 封禁地址** 时：该机器能读回 OneUptime 的决策，以及有多少个正在生效。它不更改任何内容。 |
| **Background workers**、**Security event storage** | OneUptime 自身的一侧：有进程在处理 Worker 队列的作业（这些作业把你的封禁写入 CrowdSec），存放 CrowdSec 警报的安全事件存储能够响应。 |
| **Alerts received** | 针对已保存的连接：最后一个警报何时到达。尚无警报时为警告，并说明如何发送测试警报。 |

测试从不封禁或移除任何内容。**复制报告** 会把检查清单复制为 JSON，不包含密码或令牌。

## 故障排除

连接的 **健康状况** 在第一个警报到达之前显示 **等待警报**，之后无论下一个警报隔多久才来，都显示 **正在接收警报**；**案例已暂停** 表示连接未启用。CrowdSec 会把插件得到的响应写入它自己的日志 `/var/log/crowdsec.log`，内容为 `HTTP server returned non 200 status code`。

:::details 没有警报到达
- 运行 `sudo cscli notifications list`：`oneuptime` 必须在列表中，并且在某个 profile 中处于活动状态。没有任何 profile 指定的通知不会发送任何内容。
- `401`：`x-oneuptime-token` 中的摄取密钥缺失、错误或已过期；`422`：它已被关闭。在 **发送警报** 中选择一个密钥，然后重新复制通知。
- `400`：该地址没有指向本项目的任何 CrowdSec 连接。从连接的 **发送警报** 中复制地址：它以连接的 ID 结尾。
- 日志中什么都没有：CrowdSec 主机无法访问你的 OneUptime。检查从它发出的出站 HTTPS，以及它的代理。
:::

:::details 测试连接在 Reach CrowdSec's Local API 处失败
`CrowdSec Local API health check could not be completed` 表示没有任何响应：Local API 默认监听 `127.0.0.1`，因此在 `api.server.listen_uri` 和你的防火墙允许之前，OneUptime 无法访问它。提示它通过 `http` 响应的警告，表示机器密码以未加密的方式穿过网络：请通过 TLS 提供 Local API，或在它前面放一个 `https` 代理。
:::

:::details 测试连接在 Sign in to the Local API 处失败
`CrowdSec Local API login failed (HTTP 401)` 的末尾会说明该怎么做：用 `sudo cscli machines list` 检查机器 ID 和密码，用 `sudo cscli machines validate oneuptime` 验证尚未验证的机器，或添加一台用密码登录的机器。用 **更新凭据** 保存新密码。

使用客户端证书时，失败信息会说明 Local API 要求的是什么：`api.server.tls.agents_allowed_ou` 列出的 OU、由 `api.server.tls.ca_cert_path` 中的 CA 签发的证书，或者没有以同一名称用密码登录的机器。按 [用 TLS 证书登录](#用-tls-证书登录) 中的步骤重新生成证书，或更改 Local API 的 `config.yaml`。
:::

:::details 证书被拒绝
`The Local API's certificate is signed by a CA OneUptime does not trust`：把签发 `api.server.tls.cert_file` 的 CA 的证书粘贴到 **CA 证书**。如果连接中已有证书，那它不是该 CA 的证书：请粘贴正确的证书。已过期、尚未生效或不适用于 **Local API 的 URL** 中名称的证书会如实说明：续期证书、检查两端的时钟，或用证书中列出的名称访问 Local API。OneUptime 从不跳过验证。

`The Local API refused the client certificate`：用 `api.server.tls.ca_cert_path` 中的 CA 为其签名；如果它已过期或被吊销，则重新生成一个。带密码短语的密钥，或不属于该证书的密钥，会在联系任何地方之前被拒绝。
:::

:::details 封禁未在 CrowdSec 中生效
将鼠标悬停在它的 **生效于** 上：它会指明包含该地址的允许列表、在 **用验证码质询** 关闭时 CrowdSec 不应用的质询，或 Local API 的错误。CrowdSec 持有的封禁会说明它以什么形式持有，以及哪些 bouncer 不会执行它：防火墙 bouncer 不显示验证码，按 AS 划分的网络只有读取 AS 决策的 bouncer 才会执行。在 Local API 无法访问期间，OneUptime 会持续重试，CrowdSec 已持有的封禁仍然有效。
:::

:::details CrowdSec 决策情报源的最近错误显示 Local API 拒绝了 bouncer API 密钥
`HTTP 403: {"message":"access forbidden"}`：Local API 不认识使用该密钥的 bouncer。用 `sudo cscli bouncers list` 检查它，用 `sudo cscli bouncers add oneuptime-threat-intel` 添加一个，然后用情报源的 **更新凭据** 保存它的密钥。`could not be reached` 表示 OneUptime 无法访问 **Local API 的 URL**：请参阅 [读取 CrowdSec 的决策](#读取-crowdsec-的决策)。
:::

:::details CrowdSec 发送了警报，但没有存储任何警报
OneUptime 在送来内容的那个请求之内就存储 CrowdSec 发送的内容，无论后台工作进程是否在运行：之后不会再存储任何内容。当警报无法存储时，它会返回带有 `Retry-After` 的 `503`，**测试连接** 会显示失败的 **Security event storage** 检查。在自托管安装中，请检查 ClickHouse 是否在运行，以及应用能否访问它。
:::

## 后续步骤

:::cards
- [安全事件](/docs/telemetry/security-events): 搜索、关联分析 CrowdSec 发送的内容，并据此发出警报。
- [安全案例](/docs/telemetry/security-cases): 处理 CrowdSec 的检测打开的案例，并从中进行封禁。
- [威胁情报](/docs/telemetry/threat-intelligence): 将你的事件与 CrowdSec 的决策和封禁列表进行匹配。
- [集成概述](/docs/integrations/index): 你可以连接的其他工具。
:::
