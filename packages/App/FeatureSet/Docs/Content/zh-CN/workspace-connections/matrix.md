# Matrix

将 OneUptime 连接到任意 Matrix 主服务器（Synapse、Dendrite、Conduit）以及 Element、Tchap、BwMessenger 等主权 Matrix 生态。将事件、告警、聚合事件、计划维护、监视器、SLO 和值班更新发布到 Matrix 房间，自动创建私密事件作战室，并允许响应人员通过机器人命令或表情反应直接操作。

:::cards
- [连接 Matrix](#连接-matrix): 在主服务器上创建机器人账号并连接项目。
- [连接个人账号](#连接您的个人-matrix-账号): 关联您的 Matrix 用户 ID，以本人身份执行命令。
- [通知规则](#通知规则): 发布到现有房间，或为每个事件自动创建专用房间。
- [机器人命令与 Appservice](#机器人命令与-appservice): 配置 Synapse 或 Dendrite 以支持 `!ack`、`!resolve`、`!note` 和表情反应。
- [网络、内部 CA 与 E2EE](#网络内部-ca-与-e2ee): 自托管网络、自定义 CA 信任和房间加密说明。
:::

## 工作原理

```mermaid title="从 OneUptime 事件到 Matrix 房间"
flowchart TB
    event["事件、告警或维护<br/>被创建或更新"] --> rules{"条件匹配的<br/>通知规则"}
    rules -->|"为每条记录<br/>创建房间"| own["邀请响应人员的<br/>私密作战室"]
    rules -->|"发布到<br/>现有房间"| existing["您现有的 Matrix 房间"]
    own --> message["通过 Client-Server API v3<br/>发送格式化消息"]
    existing --> message
    message -->|"回复 !ack、!resolve、<br/>!note 或表情反应"| change["Appservice 以该用户身份<br/>更新 OneUptime"]
```

通过两层连接协同工作：

- **项目连接**, 只需配置一次：在 Matrix 主服务器上创建专用机器人（例如 `@oneuptime-bot:matrix.internal.gov`），其访问令牌静态加密保存在 OneUptime 服务器端，通过 `/_matrix/client/v3` 发送消息、创建房间并邀请成员。
- **个人连接**: 每位成员通过私信中的一次性验证链接关联自己的 Matrix 用户 ID（`@alice:matrix.internal.gov`）。所有命令和反应均使用其本人的项目权限执行。

## 开始之前

- **所需角色:** **Project Owner**、**Project Admin** 或 **Project Member**。断开连接需要 **Project Owner** 或 **Project Admin**。
- **Matrix 主服务器** （Synapse、Dendrite、Conduit，或 Element、Tchap、BwMessenger 实例），支持创建专用机器人账号并签发访问令牌。
- **未加密事件房间** （推荐用于机器人管理的事件房间），若安全策略要求所有房间启用 E2EE，请部署 Pantalaimon 等本地加密代理。

OneUptime 直接与您的 Matrix 主服务器通信，不依赖任何外部云中继或第三方服务。

## 连接 Matrix

:::steps
### 在主服务器上创建专用机器人账号

注册专用机器人用户（例如 `@oneuptime-bot:matrix.internal.gov`）并签发长期访问令牌。请勿复用个人账号。

### 将机器人邀请至现有房间

将机器人邀请到 OneUptime 需要发布通知的所有现有 Matrix 房间。对于自动创建的事件房间，机器人本身就是创建者并会留在房间内。

### 在 OneUptime 中测试并连接

打开 **项目设置** > **工作区** > **Matrix**。点击 **测试连接** 即可在不保存的情况下通过 `/_matrix/client/v3/account/whoami` 验证主服务器 URL（`https://matrix.internal.gov`）和令牌。然后点击 **连接 Matrix**，填写 URL 和令牌，并按需展开 **更多字段**：

- **默认房间可见性**: 自动创建房间默认为 **私密（仅限受邀）**，也可选 **公开**。
- **网页客户端 URL**: 可选的 Element、Tchap 或 BwMessenger 网址（`https://element.internal.gov`），用于让 **在 Matrix 中打开** 跳转到自有客户端而非 `matrix.to`。
- **Appservice HS 令牌**: 来自 Matrix Appservice 注册文件的 `hs_token`，用于接收机器人命令和表情反应。

在连接工作区之前，事件、警报、计划维护、监视器和值班菜单的 **工作区** 部分中有 **连接工作区**，它同样会带您来到这里。

### 添加通知规则

前往 **事件** > **工作区** > **Matrix**（或告警、监视器、值班、计划维护、安全事件、SLO）创建规则。**工作区** 部分只列出您的项目已连接的聊天工作区，因此 **Matrix** 会在连接后出现在那里。参见[通知规则](#通知规则)。
:::

机器人访问令牌与 Appservice `hs_token` 仅在 OneUptime 服务端加密保存，绝不会返回给浏览器。

## 连接您的个人 Matrix 账号

要以本人身份执行 `!ack`、`!resolve`、`!note` 命令并自动受邀加入新事件房间，请关联您的 Matrix 用户 ID：

:::steps
### 请求验证链接

打开 **用户设置** > **工作区** > **Matrix**，点击 **连接您的 Matrix 账号** 并输入完整的 Matrix 用户 ID（`@alice:matrix.internal.gov`）。

### 在 Matrix 私信中打开链接

OneUptime 会发送一条包含验证链接的私信。请在 15 分钟内在同一浏览器中打开。
:::

验证链接仅限单次使用，与发起请求的浏览器会话绑定，15 分钟后失效。

## 通知规则

Matrix 通知规则覆盖 **工作区** > **Matrix** 下的全部七个产品：**事件**、**告警**、**计划维护**、**监视器**、**值班**、**安全事件**和 **SLO**。详细条件请参见[通知规则](/docs/workspace-connections/slack#通知规则)。

- **现有房间**: 填写房间名、别名（`#ops:matrix.internal.gov`）或规范房间 ID（`!roomid:matrix.internal.gov`），以逗号分隔。
- **自动创建事件房间**: OneUptime 为每条事件、告警、聚合事件或维护事件创建房间，邀请已关联的响应人员，并在详情页显示 **在 Matrix 中打开** 按钮和 **Matrix 房间** 成员卡片。
- **格式化消息**: 同时发送纯文本 `body` 与经过净化的 `org.matrix.custom.html` `formatted_body`，并中和引用文本中的 `@room`。

## 机器人命令与 Appservice

要在 Matrix 房间中直接确认、解决或备注事件，请在 Synapse 或 Dendrite 中将 OneUptime 注册为 Application Service（Appservice）。

### 支持的命令与反应

在任何已关联事件、告警或聚合事件的 Matrix 房间中：

| Matrix 中的操作 | OneUptime 执行动作 |
| --- | --- |
| `!ack` / `!acknowledge` | 以发送者身份确认关联的事件、告警或聚合事件。 |
| `!resolve` | 以发送者身份解决关联的事件、告警或聚合事件。 |
| `!note <message>` | 向关联记录添加一条私密内部备注。 |
| `!help` | 在房间中列出所有支持的命令。 |
| 👀 / 👍 | 确认关联的事件、告警或聚合事件。 |
| ✅ | 解决关联的事件、告警或聚合事件。 |

### Synapse Appservice 注册

生成随机 `as_token` 和 `hs_token`，将配置文件保存至 Synapse 主机，并在 **项目设置** > **工作区** > **Matrix** 的 **更多字段** 中填写相同的 `hs_token`：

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
> OneUptime 对每个 `PUT /_matrix/app/v1/transactions/:txnId` 请求使用常量时间校验 `hs_token`，对事务 ID 去重，忽略机器人自身消息以防循环，并严格执行关联用户的项目权限。

## 网络、内部 CA 与 E2EE

- **内网与离线环境**: OneUptime 通过 HTTPS 直连 Matrix 主服务器。访问内部 RFC 1918 地址时，请设置 `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` 或将主机加入 `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`。
- **内部企业 PKI / 自定义 CA**: 若主服务器使用内部 CA 证书，请在 Helm 中配置 `ssl.trustedCaBundle` 或在 Docker Compose 中配置 `NODE_EXTRA_CA_CERTS`。参见[离线安装](/docs/installation/air-gapped)。
- **端到端加密（E2EE）**: 标准 Client-Server API 发送明文 `m.room.message`。建议为机器人事件房间关闭加密；若策略要求全员 E2EE，请在 OneUptime 与主服务器之间部署 [Pantalaimon](https://github.com/matrix-org/pantalaimon) 加密代理。

## 故障排查

| 现象 | 处理方式 |
| --- | --- |
| **测试连接** 返回 `401` / `M_UNKNOWN_TOKEN` | 在主服务器重新签发机器人令牌，并在 **项目设置** > **工作区** > **Matrix** 中重新连接。 |
| 发送失败并返回 `403` / `M_FORBIDDEN` | 将机器人邀请至目标房间，并检查其发送消息和邀请用户的权限级别。 |
| 内部主服务器出现 TLS 证书错误 | 将内部 CA 证书添加到 `ssl.trustedCaBundle`（Helm）或 `NODE_EXTRA_CA_CERTS`（Docker Compose）并重启 OneUptime。 |
| 命令（`!ack`、`!resolve`、`!note`）无响应 | 检查 Appservice `url` 与 `hs_token` 是否一致、Synapse 能否通过 HTTPS 访问 OneUptime，以及成员是否已在 **用户设置** > **工作区** > **Matrix** 完成绑定。 |
| 消息提示无法解密 | 机器人直接发言的事件房间须关闭加密，或经由 Pantalaimon 等 E2EE 代理转发。 |

## 下一步

:::cards
- [Slack](/docs/workspace-connections/slack): 工作区通知规则条件与摘要完整指南。
- [Mattermost](/docs/workspace-connections/mattermost): 自托管聊天集成参考。
- [离线安装](/docs/installation/air-gapped): 使用内部 PKI 和私有镜像仓库离线运行 OneUptime。
:::
