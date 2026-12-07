# Telegram 集成

将 [Telegram](https://telegram.org) 机器人连接到自托管 OneUptime 服务器，让值班人员直接在 Telegram 中接收告警、事件和状态更新。使用 [@BotFather](https://t.me/BotFather) 约一分钟即可完成配置，无需开放入站端口，也无需手动运行 `curl` 命令，在 VPN 或防火墙之后开箱即用。

:::cards
- [连接你的机器人](#连接你的机器人): 使用 `@BotFather` 创建机器人并一步连接。
- [发送测试消息](#发送测试消息): 确认机器人可以向 Telegram 聊天发送消息。
- [为项目启用 Telegram](#为项目启用-telegram): 按项目开启 Telegram 并绑定值班人员账户。
- [轮询与 Webhook](#轮询与-webhook): OneUptime 如何接收 `/start` 验证消息。
- [故障排查](#故障排查): 常见 Telegram 错误及解决方法。
:::

## 工作原理

```mermaid title="通过 Telegram 机器人绑定账户与发送告警"
flowchart TB
    responder["值班人员发送<br/>/start 验证码"] --> telegram["Telegram Bot API"]
    telegram -->|"轮询或 Webhook"| oneuptime["OneUptime"]
    oneuptime -->|"出站 HTTPS"| alert["告警送达<br/>值班人员聊天"]
```

发送告警始终通过 OneUptime 到 `api.telegram.org` 的出站 HTTPS 完成。要绑定个人 Telegram 账户，每位值班人员向机器人发送 `/start <code>`，由 OneUptime 捕获其聊天 ID。默认情况下，OneUptime 通过出站 HTTPS 轮询这些消息（**Poll Telegram for Messages**），无需从互联网访问你的服务器。

## 连接你的机器人

:::steps
### 在 Telegram 中创建机器人

打开 Telegram，与 [@BotFather](https://t.me/BotFather) 对话并发送 `/newbot`。按提示设置显示名称和以 `bot` 结尾的用户名（例如 `OneUptimeAlertsBot`）。复制 BotFather 返回的机器人令牌，例如 `8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321`。

### 在 OneUptime 中粘贴令牌

在管理后台前往 **设置 → Telegram**，将令牌粘贴到 **Bot Token** 中并点击 **Connect Bot**。

OneUptime 会向 Telegram 验证令牌、自动填入机器人用户名，并开启 **Poll Telegram for Messages**。
:::

如果保存设置时你的服务器无法访问 `api.telegram.org`，请点击令牌输入框下方的 **Enter bot username manually**，直接保存 **Bot Token** 和 **Bot Username**。

## 发送测试消息

:::steps
### 与你的机器人开始聊天

在 Telegram 中打开你的机器人（点击 **Telegram Bot** 卡片顶部的 `@username` 链接）并发送 `/start`。Telegram 仅在用户主动发起对话后，才允许机器人向该用户发送消息。

### 获取你的聊天 ID

在 Telegram 中向 [@userinfobot](https://t.me/userinfobot) 发送任意消息，即可查看你的数字聊天 ID。

### 发送测试

在 **Send Test Message** 中输入该聊天 ID，然后点击 **Send Test Message**，确认 Telegram 收到测试通知。
:::

## 为项目启用 Telegram

:::steps
### 在每个项目中开启 Telegram

每个新项目默认关闭 Telegram。需要由项目所有者、**账单管理员**或拥有 **Manage Billing** 权限的人员在 **项目设置 → 通知 → 通知渠道** 中开启 **Telegram**。项目管理员无法更改此开关。

### 值班人员绑定账户

团队成员打开 **用户设置 → 通知方式 → Telegram** 并点击 **Add Telegram Account**。**Verify Telegram Account** 对话框会立即打开，成员可扫描二维码、点击 **Open in Telegram** 或复制 `/start` 命令发送到 Telegram，然后点击 **I've sent the message — check**。

### 选择事件和值班规则

验证完成后，系统会立即为该账户创建默认的值班通知规则。值班人员可在 **用户设置 → 通知设置** 中选择接收的事件更新，并在 **用户设置 → 如何联系我** 中调整呼叫顺序。
:::

## 轮询与 Webhook

用户向你的机器人发送 `/start <code>` 以绑定 Telegram 账户。OneUptime 支持两种接收方式：

| 模式 | 适用场景 | 所需入站访问 |
| --- | --- | --- |
| **Poll Telegram for Messages**（默认） | 绝大多数部署，包括位于 VPN 或防火墙之后 | 无（仅需出站 HTTPS） |
| **Webhook**（可选） | 具备公网 HTTPS 且希望由 Telegram 主动推送的部署 | 通过 HTTPS 访问 `POST /api/notification/telegram/webhook` |

### 轮询（推荐）

点击 **Connect Bot** 时会自动开启 **Poll Telegram for Messages**。OneUptime 每隔几秒通过出站 HTTPS 从 Telegram 拉取新的 `/start` 消息，无需 Webhook 密钥和入站防火墙规则。如果机器人此前注册过 Webhook，OneUptime 会自动移除它，因为 Telegram 不会同时向 Webhook 和 `getUpdates` 投递更新。

### Webhook（可选）

如果你的服务器可通过公网 HTTPS 访问，且希望 Telegram 直接向 OneUptime 推送 `/start` 消息：

:::steps
### 打开 More settings

在 **Admin Dashboard → 设置 → Telegram** 页面底部展开 **More settings**。

### 关闭轮询

关闭 **Poll Telegram for Messages**。

### 一键注册 Webhook

点击 **Register Webhook**。OneUptime 会自动生成 43 位强密钥、保存配置，并为 `POST /api/notification/telegram/webhook` 调用 Telegram 的 `setWebhook` API。
:::

在同一区域内，你可以点击 **Check Status** 查看 Telegram 当前注册的 URL、待处理更新数和最近一次投递错误，点击 **Rotate Secret** 生成新的 `X-Telegram-Bot-Api-Secret-Token` 密钥并同步到 Telegram，或在使用自定义反向代理 URL 时展开 **Show manual curl command**。

Telegram 从 `149.154.160.0/20` 和 `91.108.4.0/22` 发送 Webhook 请求，防火墙可将入站访问限制在这两个网段。参见 [位于 VPN 或防火墙之后](/docs/self-hosted/behind-a-firewall#telegram)。

## 故障排查

:::details "Forbidden: bot can't initiate conversation with a user"
Telegram 不允许机器人在用户主动发起对话前向其发消息。请在 Telegram 中打开你的机器人，发送 `/start`，然后再试 **Send Test Message**。
:::

:::details "Telegram did not accept this bot token" 或 "Unauthorized"
请检查是否完整复制了 `@BotFather` 提供的令牌（`digits:characters`），且不含多余空格或文本。若令牌已在 `@BotFather` 中吊销，请点击 **Edit Bot** 并保存最新令牌。
:::

:::details 团队成员无法在项目中添加 Telegram 账户
所有项目默认关闭 Telegram。请让项目所有者、**账单管理员**或拥有 **Manage Billing** 权限的人员在 **项目设置 → 通知 → 通知渠道** 中开启 **Telegram**。
:::

:::details 账户验证一直停留在 "Still waiting"
在 **Admin Dashboard → 设置 → Telegram** 中展开 **More settings**。若已开启 **Poll Telegram for Messages**，请确认服务器可通过 HTTPS 访问 `api.telegram.org`。若使用 Webhook，请点击 **Check Status** 确认 Telegram 可无证书或防火墙错误地访问你的 HTTPS 端点。
:::

:::details "Telegram webhooks require an HTTPS URL"
Telegram 仅向具有受信任 TLS 证书的公网 HTTPS 端点发送 Webhook。若你的 OneUptime 服务器使用纯 HTTP 或部署在内网中，请保持 **Poll Telegram for Messages** 开启。
:::

## 下一步

:::cards
- [通知方式](/docs/notifications/notification-methods): 了解值班人员如何绑定和验证 Telegram 账户。
- [位于 VPN 或防火墙之后](/docs/self-hosted/behind-a-firewall#telegram): 在不暴露 OneUptime 到公网的情况下使用 Telegram 告警。
- [Telegram 工作流步骤](/docs/integrations/telegram): 通过工作流向 Telegram 群组或频道发送告警和事件更新。
- [通知投递指标](/docs/self-hosted/notification-delivery-metrics): 监控 Telegram 投递成功率与失败情况。
:::
