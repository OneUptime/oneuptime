# WhatsApp 集成

将你的 [Meta WhatsApp Business Platform](https://business.facebook.com/) 账户连接到自托管 OneUptime 服务器，使值班人员能够通过 WhatsApp 接收警报、事件和验证码。发送警报只需两项凭据——永久 **Access Token** 和纯数字 **Phone Number ID**——通过出站 HTTPS 即可工作，无需开放入站端口。

:::cards
- [连接 Meta WhatsApp](#连接-meta-whatsapp): 创建 System User 令牌并一步验证凭据。
- [审批消息模板](#审批消息模板): 从两个核心模板开始，并实时检查审批状态。
- [发送测试消息](#发送测试消息): 使用 `oneuptime_test_notification` 确认送达。
- [为项目启用 WhatsApp](#为项目启用-whatsapp): 按项目开启 WhatsApp，让团队成员验证自己的号码。
- [送达状态 Webhook（可选）](#送达状态-webhook可选): 跟踪来自 Meta 的 Delivered、Read 和 Failed 回执。
- [故障排查](#故障排查): 常见 Meta WhatsApp 错误及解决方法。
:::

## 工作原理

```mermaid title="通过 Meta WhatsApp 发送警报与可选送达状态更新"
flowchart TB
    oneuptime["OneUptime"] -->|"出站 HTTPS<br/>（模板消息）"| meta["Meta Graph API"]
    meta --> responder["值班人员的 WhatsApp"]
    meta -.->|"可选签名 Webhook<br/>（Delivered / Read / Failed）"| oneuptime
```

所有出站警报和验证码均通过 OneUptime 发往 `graph.facebook.com` 的出站 HTTPS 发送。Meta 要求每一条由企业主动发起的 WhatsApp 消息都必须使用已审批的模板。送达状态 Webhook 是可选的：不配置时警报照常发送；配置后 OneUptime 会在 WhatsApp 日志和值班时间线中记录 `Delivered`、`Read` 和 `Failed`。

## 连接 Meta WhatsApp

:::steps
### 在 Meta Business Manager 中创建 System User 令牌

登录 [Meta Business Manager](https://business.facebook.com/)，打开 **Business Settings → Accounts → WhatsApp Accounts**，选择拥有你已审批发信号码的账户。在 **Business Settings → Users → System Users** 下创建 **Admin** 系统用户，将其分配到该 WhatsApp Business Account，并生成带有 `whatsapp_business_messaging` 和 `whatsapp_business_management` 权限的永久令牌。

### 复制 Access Token 和 Phone Number ID

从 Meta WhatsApp Manager 复制发信号码的永久 **Access Token** 和数字 **Phone Number ID**。请务必复制纯数字的 **Phone Number ID**，而不是带格式的电话号码本身。

### 在管理后台连接

在管理后台打开 **设置 → WhatsApp**，粘贴 **Access Token** 和 **Phone Number ID**，然后点击 **Connect WhatsApp**。

OneUptime 会在保存前通过 Meta Graph API 实时验证两项凭据。如果保存时服务器无法访问 `graph.facebook.com`，请点击 **Connect WhatsApp** 下方的 **Save credentials without verifying**。
:::

## 审批消息模板

在 [Meta WhatsApp Manager](https://business.facebook.com/wa/manage/message-templates/) 中审批通过名称、语言（`en`）和变量占位符完全一致的模板之前，Meta 会拦截所有 WhatsApp 模板消息。

先从这两个核心模板开始：

| 模板名称 | 类别 | 用途 |
| --- | --- | --- |
| `oneuptime_test_notification` | Utility | **管理后台 → 设置 → WhatsApp** 上的 **Send Test Message** |
| `oneuptime_verification_code` | Authentication | 值班人员添加 WhatsApp 号码时的 6 位验证码 |

在 **管理后台 → 设置 → WhatsApp** 上，两个核心模板会显示在 **Message Templates** 卡片中，并提供名称和正文的一键复制按钮。点击 **Browse All Templates** 可搜索并复制所有值班与负责人通知模板。

### 实时检查审批状态

展开 **More settings**，点击 **Edit Meta IDs**，保存来自 **Business Settings → Business Info**（或 **Business Settings → WhatsApp Accounts → Settings**）的数字 **Business Account ID**（WABA ID）。随后在 **Message Templates** 中点击 **Check Approval Status**，即可直接从 Meta Graph API 获取 Approved、Pending、Missing 和 Rejected 数量。

## 发送测试消息

:::steps
### 确认测试模板已审批通过

确保 `oneuptime_test_notification` 已在 Meta WhatsApp Manager 中获批。

### 发送测试

在 **Send Test Message** 下输入完整的国际 E.164 格式号码（例如 `+11234567890`）并点击 **Send Test Message**，确认 WhatsApp 收到该消息。
:::

## 为项目启用 WhatsApp

:::steps
### 在每个项目中开启 WhatsApp

每个新项目默认关闭 WhatsApp。项目所有者、**Billing Admin** 或拥有 **Manage Billing** 权限的成员可在 **项目设置 → 通知 → 通知渠道** 中开启 **WhatsApp**。项目管理员无法更改此开关。

### 值班人员添加并验证号码

团队成员打开 **用户设置 → 通知方式 → WhatsApp**，点击 **Add WhatsApp Number**，并输入通过 `oneuptime_verification_code` 发送的 6 位验证码。

### 选择事件和值班规则

验证号码后会立即添加默认的值班规则。值班人员可在 **用户设置 → 通知设置** 中选择需要通过 WhatsApp 接收的更新，并在 **用户设置 → 如何联系我** 中调整呼叫顺序。
:::

## 送达状态 Webhook（可选）

警报和验证码无需 Webhook 即可使用。如果你的服务器支持公网 HTTPS 访问，并希望 Meta 将 `Delivered`、`Read` 和 `Failed` 状态回传给 OneUptime：

:::steps
### 生成 Verify Token 并保存 App Secret

在 **管理后台 → 设置 → WhatsApp** 底部展开 **More settings**。点击 **Generate Verify Token**，让 OneUptime 自动生成并保存高强度 **Webhook Verify Token**。然后打开 [Meta for Developers](https://developers.facebook.com/apps/)，在 **Settings → Basic** 复制 **App Secret** 并通过 **Edit Webhook Settings** 保存。

### 在 Meta for Developers 中订阅

在你的 Meta 应用中打开 **WhatsApp → Configuration → Webhooks** 并点击 **Configure**。粘贴 **Webhook Callback URL**（`https://<your-host>/api/notification/whatsapp/webhook`）与 **Webhook Verify Token**，提交验证后订阅 `messages` 字段。
:::

OneUptime 会使用你的 **App Secret** 校验每个入站 `POST /api/notification/whatsapp/webhook` 请求的 `X-Hub-Signature-256` 请求头，并拒绝未签名或无效请求。防火墙说明请参见 [在 VPN 或防火墙之后运行](/docs/self-hosted/behind-a-firewall#whatsapp)。

## 故障排查

:::details “Meta rejected this access token”或令牌过期错误
Meta 的 API Setup 页面中的临时令牌会在 24 小时后过期。请在 Meta Business Manager 中为 **Admin** System User 生成带有 `whatsapp_business_messaging` 和 `whatsapp_business_management` 权限的永久令牌，然后点击 **Edit Credentials** 更新。
:::

:::details 发送测试时提示“Template name does not exist in the translation”
请在 Meta WhatsApp Manager 中创建 `oneuptime_test_notification`（语言 `en`）并等待 Meta 审批。保存 **Business Account ID** 后点击 **Check Approval Status** 确认其状态为 **Approved**。
:::

:::details 团队成员无法在项目中添加 WhatsApp 号码
每个项目默认关闭 WhatsApp。请让项目所有者、**Billing Admin** 或拥有 **Manage Billing** 权限的成员在 **项目设置 → 通知 → 通知渠道** 中开启 **WhatsApp**。
:::

:::details 送达状态一直停留在“Sent”而不是“Delivered”或“Read”
请在 **管理后台 → 设置 → WhatsApp** 展开 **More settings**，确认 **Webhook Verify Token** 和 **App Secret** 均已填写，服务器可通过公网 HTTPS 访问 `/api/notification/whatsapp/webhook`，且 Meta 应用已订阅 `messages` Webhook 字段。
:::

## 后续步骤

:::cards
- [通知方式](/docs/notifications/notification-methods): 值班人员如何添加和验证 WhatsApp 号码。
- [在 VPN 或防火墙之后运行](/docs/self-hosted/behind-a-firewall#whatsapp): 不暴露 OneUptime 到公网的同时发送 WhatsApp 警报。
- [通知送达指标](/docs/self-hosted/notification-delivery-metrics): 衡量 WhatsApp 送达率与失败率。
- [Telegram 集成](/docs/self-hosted/telegram-integration): 在 WhatsApp 之外同时连接 Telegram 机器人。
:::
