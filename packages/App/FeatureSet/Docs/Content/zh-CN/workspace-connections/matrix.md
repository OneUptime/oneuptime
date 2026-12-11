# Matrix

将 OneUptime 连接到任意 Matrix 主服务器（Synapse、Dendrite、Conduit）以及 Element、Tchap、BwMessenger 等主权 Matrix 生态。将事件、警报、片段、计划维护、监视器、SLO 和值班更新发布到 Matrix 房间，自动创建私密事件作战室并邀请响应人员，还可以通过机器人命令或表情反应直接在 Matrix 中处理事件。

:::cards
- [连接 Matrix](#连接-matrix): 在主服务器上创建机器人账号并连接项目。
- [连接个人账号](#连接您的个人-matrix-账号): 关联您的 Matrix 用户 ID，以本人身份执行机器人命令。
- [通知规则](#通知规则): 发布到现有房间，或为每个事件自动创建专用房间。
- [机器人命令与 Appservice](#机器人命令与-appservice): 配置 Synapse 或 Dendrite 以支持 `!ack`、`!resolve`、`!note` 和表情反应。
- [网络、内部 CA 与 E2EE](#网络内部-ca-与-e2ee): 自托管网络、自定义 CA 信任和房间加密说明。
:::

## 工作原理

```mermaid title="从 OneUptime 事件到 Matrix 房间"
flowchart TB
    event["事件、警报或活动<br/>被创建或发生变化"] --> rules{"条件匹配的<br/>通知规则"}
    rules -->|"为每条记录<br/>创建房间"| own["已邀请响应人员的<br/>私密事件房间"]
    rules -->|"发布到现有房间"| existing["您现有的 Matrix 房间"]
    own --> message["格式化消息<br/>经由 /_matrix/client/v3"]
    existing --> message
    message -->|"响应人员回复 !ack、<br/>!resolve、!note 或做出表情反应"| change["Appservice 以该用户身份<br/>将 Matrix 事件推送到 OneUptime"]
```

通过两层连接协同工作：

- **项目连接**, 只需配置一次：一个专用的 Matrix 机器人用户（例如 `@oneuptime-bot:matrix.internal.gov`），其访问令牌静态加密保存在 OneUptime 服务器上。它通过标准 Matrix Client-Server API（`/_matrix/client/v3`）发送消息、创建作战室并邀请响应人员。
- **个人连接**: 每位响应人员通过私信中的一次性验证链接关联自己的 Matrix 用户 ID（`@alice:matrix.internal.gov`）。传入的命令和反应均以该响应人员本人在 OneUptime 中的项目权限执行。

## 开始之前

- **可以连接项目的角色:** **项目所有者**、**项目管理员** 或 **项目成员**。断开连接需要 **项目所有者** 或 **项目管理员**。
- **Matrix 主服务器** （Synapse、Dendrite、Conduit，或托管的 Element、Tchap、BwMessenger 服务器），您可以在其中创建专用机器人账号并获取其访问令牌。
- **未加密事件房间** （推荐用于由机器人驱动的事件房间），或者在主服务器策略强制所有房间启用 E2EE 时使用 Pantalaimon 等本地加密代理。

OneUptime 直接与您的 Matrix 主服务器通信，不依赖任何外部云中继或第三方服务。

## 连接 Matrix

:::steps
### 在主服务器上创建专用机器人账号

在您的 Matrix 主服务器上注册一个专用机器人用户（例如 `@oneuptime-bot:matrix.internal.gov`），并为其签发长期访问令牌。请勿复用真人的个人账号。

### 将机器人邀请至现有房间

将机器人用户邀请到 OneUptime 需要发布消息的每个现有 Matrix 房间。对于 OneUptime 按事件或警报自动创建的房间，机器人已经是房间创建者，并会留在房间内。

### 在 OneUptime 中测试并连接

打开 **项目设置** > **工作区** > **Matrix**。点击 **测试连接**，即可在不保存的情况下用主服务器 URL（例如 `https://matrix.internal.gov`）和机器人访问令牌请求 `/_matrix/client/v3/account/whoami` 进行验证。然后点击 **连接 Matrix**，填写主服务器 URL 和机器人访问令牌，并可按需展开 **更多字段** 进行设置：

- **默认房间可见性**: 自动创建的事件房间默认为 **私密（仅限受邀）**，也可选 **公开**。
- **网页客户端 URL**: 您的 Element、Tchap 或 BwMessenger 网页 URL（例如 `https://element.internal.gov`），让 **在 Matrix 中打开** 按钮在您自己的客户端中打开房间，而不是 `matrix.to`。
- **Appservice HS 令牌**: 来自 Matrix Appservice 注册文件的 `hs_token`，用于接收机器人命令和表情反应。

在连接工作区之前，事件、警报、计划维护、监视器和值班菜单的 **工作区** 部分中有 **连接工作区**，它同样会带您来到这里。

### 添加通知规则

前往 **事件** > **工作区** > **Matrix**（或警报、监视器、值班、计划维护、安全事件、SLOs）创建规则。**工作区** 部分只列出您的项目已连接的聊天工作区，因此 **Matrix** 会在连接后出现在那里。参见[通知规则](#通知规则)。
:::

机器人访问令牌与 Appservice `hs_token` 仅在 OneUptime 服务端加密保存，绝不会返回给浏览器。

## 连接您的个人 Matrix 账号

要以本人身份执行机器人命令（`!ack`、`!resolve`、`!note`），并让 OneUptime 邀请您加入自动创建的事件房间，请关联您的 Matrix 用户 ID：

:::steps
### 请求验证链接

打开 **用户设置** > **工作区** > **Matrix**，点击 **连接您的 Matrix 账号** 并输入完整的 Matrix 用户 ID（例如 `@alice:matrix.internal.gov`）。

### 在 Matrix 私信中打开链接

OneUptime 会创建或复用与您的私信房间，并发送一条验证链接。请在 15 分钟内在同一浏览器中打开该链接。
:::

验证链接仅限单次使用，与发起请求的浏览器会话绑定，15 分钟后失效。除非同时控制 OneUptime 会话和 Matrix 账号，否则任何人都无法关联他人的 Matrix 账号。

## 通知规则

Matrix 通知规则覆盖 **工作区** > **Matrix** 下的全部七个产品：**事件**（包括事件片段和摘要）、**警报**（包括警报片段和摘要）、**计划维护**、**监视器**、**值班**、**安全事件** 和 **SLOs**。完整的条件和规则详情请参见[通知规则](/docs/workspace-connections/slack#通知规则)。

- **现有房间**: 填写房间名、别名（`#ops:matrix.internal.gov`）或规范房间 ID（`!roomid:matrix.internal.gov`），以逗号分隔。
- **自动创建事件房间**: OneUptime 按项目的默认房间可见性（默认为私密、仅限受邀），为每个事件、警报、片段或维护事件创建一个 Matrix 房间，邀请已关联 Matrix 账号的响应人员，并在记录页面上添加 **在 Matrix 中打开** 按钮和 **Matrix 房间** 成员卡片。
- **Room topics**: a room OneUptime creates for an incident, alert, episode or maintenance event says in its topic where the record stands, and changes as it does, as a Slack channel's topic does: see [Channel topics](/docs/workspace-connections/slack#channel-topics). To leave the topic to people, turn off **Keep the channel topic up to date** under **更多字段** in the rule's **目标** step.
- **格式化消息**: OneUptime 发布的每条更新都同时包含纯文本 `body` 与经过净化的 `org.matrix.custom.html` `formatted_body`，并中和被引用的事件标题或描述中的 `@room`，使不可信的文本绝不会通知整个房间。

## 机器人命令与 Appservice

要让响应人员直接在 Matrix 房间中确认、解决或评论事件，请在 Synapse 或 Dendrite 上将 OneUptime 注册为 Matrix Application Service（Appservice）。

### 支持的命令与反应

在由事件、警报、事件片段或警报片段创建或与之关联的任何 Matrix 房间中：

| Matrix 中的操作 | OneUptime 执行动作 |
| --- | --- |
| `!ack` / `!acknowledge` | 以发送者身份确认关联的事件、警报或片段。 |
| `!resolve` | 以发送者身份解决关联的事件、警报或片段。 |
| `!note <message>` | 向关联的事件、警报或片段添加一条私密内部备注。 |
| `!help` | 在房间中列出所有支持的命令。 |
| 用 👀 或 👍 做出反应 | 确认关联的事件、警报或片段。 |
| 用 ✅ 做出反应 | 解决关联的事件、警报或片段。 |

### Synapse Appservice 注册

生成随机 `as_token` 和 `hs_token`，将注册文件保存至 Synapse 主机，并在 **项目设置** > **工作区** > **Matrix** 的 **更多字段** 中填写相同的 `hs_token`：

```yaml title="oneuptime-appservice.yaml"
id: oneuptime-matrix
url: "https://<your-oneuptime-host>/api/matrix/appservice/<your-project-id>"
as_token: "<random-64-char-as-token>"
hs_token: "<random-64-char-hs-token>"
sender_localpart: oneuptime-bot
namespaces:
  users: []
  aliases: []
  rooms: []
```

在 Synapse 的 `homeserver.yaml` 的 `app_service_config_files` 中引用该文件并重载 Synapse：

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime 使用常量时间比较校验 Appservice `hs_token`（每个 `PUT /_matrix/app/v1/transactions/:txnId` 请求都会校验），对事务 ID 去重，忽略机器人自己发送的 Matrix 事件以防止循环，并在更改任何事件或警报之前，强制执行发送者所关联的 OneUptime 项目权限。

## 网络、内部 CA 与 E2EE

- **内网与离线环境**: OneUptime 通过 HTTPS 直连 Matrix 主服务器。在以 RFC 1918 / 内部主服务器为目标的自托管安装中，请设置 `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true`，或将主服务器主机加入 `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`。
- **内部企业 PKI / 自定义 CA**: 若您的 Matrix 主服务器使用内部证书颁发机构签发的证书，请在 Helm 中配置 `ssl.trustedCaBundle` 或在 Docker Compose 中配置 `NODE_EXTRA_CA_CERTS`。OneUptime 的出站 Matrix 客户端会自动信任您配置的 CA 证书包。参见[离线安装](/docs/installation/air-gapped)。
- **端到端加密（E2EE）**: Matrix 的标准 Client-Server API 发送明文的 `m.room.message` 事件。对于事件房间，请关闭为 OneUptime 创建的事件房间的房间加密，使机器人无需管理设备密钥即可原生读取和发布消息。如果您的安全策略要求所有房间都启用 E2EE（例如在严格的 Tchap 或 BwMessenger 空间中），请在 OneUptime 与主服务器之间部署 [Pantalaimon](https://github.com/matrix-org/pantalaimon) 作为支持 E2EE 的反向代理，并将 OneUptime 的 **主服务器 URL** 指向 Pantalaimon。

## 故障排查

| 现象 | 处理方式 |
| --- | --- |
| **测试连接** 返回 `401` / `M_UNKNOWN_TOKEN` | 在主服务器重新签发机器人访问令牌，并在 **项目设置** > **工作区** > **Matrix** 中重新连接。 |
| 发送失败并返回 `403` / `M_FORBIDDEN` | 将机器人用户邀请至目标 Matrix 房间，或检查房间的权限级别，确保机器人有权发送 `m.room.message` 事件并邀请用户。 |
| 内部主服务器出现 TLS 证书错误 | 将内部 CA 证书添加到 `ssl.trustedCaBundle`（Helm）或 `NODE_EXTRA_CA_CERTS`（Docker Compose）并重启 OneUptime。 |
| 机器人命令（`!ack`、`!resolve`、`!note`）无响应 | 确认 Appservice 的 `url` 和 `hs_token` 与 **项目设置** > **工作区** > **Matrix** 中的设置一致，确保 Synapse 能通过 HTTPS 访问 OneUptime，并确认响应人员已在 **用户设置** > **工作区** > **Matrix** 中关联了自己的 Matrix 用户 ID。 |
| 消息提示无法解密 | 机器人直接发言的事件房间必须不加密，否则流量必须经过 Pantalaimon 等 E2EE 守护进程。 |

## 下一步

:::cards
- [Slack](/docs/workspace-connections/slack): 工作区通知规则条件与摘要完整指南。
- [Mattermost](/docs/workspace-connections/mattermost): 自托管聊天集成参考。
- [离线安装](/docs/installation/air-gapped): 使用内部 PKI 和私有镜像仓库离线运行 OneUptime。
:::
