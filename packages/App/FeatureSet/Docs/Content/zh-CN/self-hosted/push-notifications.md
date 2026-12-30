# 推送通知

OneUptime 通过 **OneUptime On-Call** 移动应用在手机上呼叫人员，并通过 Web Push 在浏览器中呼叫。移动推送由 **Expo Push** 提供：自托管实例默认通过 OneUptime 的推送中继发送，因此它只需要能出站访问中继，不需要自己的 Expo、Apple 或 Google 凭据。

:::cards
- [选择推送的发送方式](#自托管设置): 推送中继，或你自己的 Expo 访问令牌。
- [打开防火墙](#网络访问): 你的服务器和团队成员的设备会访问的地址。
- [穿透静音模式](#关键值班警报穿透静音模式): 让值班呼叫在静音的手机上也能响起。
- [修复始终收不到的推送](#故障排除): Expo 的每个错误代表什么。
- [关闭推送](#为整个服务器关闭推送): 不通过 Expo、中继或浏览器发送任何内容。
:::

## 工作原理

```mermaid title="推送如何到达手机或浏览器"
flowchart TB
    Server["你的 OneUptime<br/>服务器"]
    Relay["OneUptime<br/>推送中继"]
    Expo["Expo Push"]
    APNs["Apple APNs"]
    FCM["Google FCM"]
    Phone["OneUptime On-Call 应用"]
    PushService["浏览器的<br/>推送服务"]
    Browser["浏览器"]
    Server -->|"未设置<br/>EXPO_ACCESS_TOKEN"| Relay
    Server -->|"已设置<br/>EXPO_ACCESS_TOKEN"| Expo
    Relay --> Expo
    Expo --> APNs
    Expo --> FCM
    APNs --> Phone
    FCM --> Phone
    Server -->|"Web Push<br/>(VAPID)"| PushService
    PushService --> Browser
```

OneUptime 移动应用会向后端注册一个 Expo Push 令牌。后端通过 OneUptime 的推送中继发送通知，配置了 `EXPO_ACCESS_TOKEN` 时则直接发送给 Expo。Expo 再把消息转发给 Apple APNs 或 Google FCM，投递到设备上。

Web 推送通知仍然使用 VAPID 密钥和 Web Push 协议。

## 自托管设置

使用官方移动应用和默认中继时，服务器不需要 Expo 凭据。若要通过 Expo 直接投递，请用适合你应用的 Expo 项目的凭据配置 `EXPO_ACCESS_TOKEN`。Web Push 需要 VAPID 密钥对，OneUptime 会自己生成一个。

| 变量 | Helm 值 | 默认值 | 作用 |
| --- | --- | --- | --- |
| `PUSH_NOTIFICATION_RELAY_URL` | `pushNotification.relayUrl` | `https://oneuptime.com/api/notification/push-relay/send` | 在未设置 `EXPO_ACCESS_TOKEN` 时，移动推送发往的地址。 |
| `EXPO_ACCESS_TOKEN` | `expo.accessToken` | 空 | 使用你的 Expo 项目令牌，把移动推送直接发送给 Expo。 |
| `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED` | `pushNotification.relayServerEnabled` | 空 | 用本服务器的 `EXPO_ACCESS_TOKEN`，为其他 OneUptime 服务器中继移动推送。为空时，仅在 `BILLING_ENABLED` 为 `true` 时开启。 |
| `VAPID_PUBLIC_KEY` | `vapid.publicKey` | 空 | 浏览器订阅时使用的密钥对的公钥部分。 |
| `VAPID_PRIVATE_KEY` | `vapid.privateKey` | 空 | 私钥部分，用于为每条 Web 推送签名。 |
| `VAPID_SUBJECT` | `vapid.subject` | 空 | 浏览器推送服务可以联系到你的联系地址：一个 `https://` 地址，或 `mailto:` 加一个电子邮件地址。为空表示 `https://` 加你的 `HOST`。 |

只要两个密钥都为空，OneUptime 就会自己生成密钥对：`npm start` 会把一个密钥对写入 `config.env`；在其他任何地方，例如 Kubernetes 上，OneUptime 会在首次启动时生成一个，并把它保存在自己的数据库中，私钥经过加密。若要使用你自己的密钥对，请同时设置两个密钥。请妥善保存密钥对：用某个密钥对订阅的浏览器，会在密钥对更改后收不到推送。

:::tabs
@tab Docker Compose
```bash title="config.env"
VAPID_PUBLIC_KEY=your-public-key
VAPID_PRIVATE_KEY=your-private-key
VAPID_SUBJECT=mailto:oncall@example.com
# Leave unset to send mobile pushes through the push relay.
EXPO_ACCESS_TOKEN=
```
@tab Kubernetes
```yaml title="values.yaml"
vapid:
  publicKey: your-public-key
  privateKey: your-private-key
  subject: mailto:oncall@example.com
# Leave empty to send mobile pushes through the push relay.
expo:
  accessToken:
```

:::details 将私钥保存在 Secret 中
`vapid.privateKey` 会把私钥保存在发布的值中，而 Helm 会随每个修订版本存储这些值。若要让私钥不出现在这些值中，请将私钥以 `privateKey` 为键存入 OneUptime 所在命名空间中的一个 Kubernetes Secret，并改为指定该 Secret 的名称：

```bash
kubectl create secret generic oneuptime-vapid \
  --namespace oneuptime \
  --from-literal=privateKey=your-private-key
```

```yaml title="values.yaml"
vapid:
  publicKey: your-public-key
  existingSecret:
    name: oneuptime-vapid
  subject: mailto:oncall@example.com
```

请设置 `vapid.privateKey` 或 `vapid.existingSecret.name`，而不要同时设置两者：chart 会拒绝同时设置这两项。如果你的 Secret 用其他键保存私钥，请在 `vapid.existingSecret.privateKeyKey` 中指定该键。公钥仍保留在 `vapid.publicKey` 中：每个浏览器都会拿到它。
:::
:::

## 网络访问

| 方向 | 目标 | 协议 / 端口 | 何时需要 |
| --- | --- | --- | --- |
| OneUptime → 默认推送中继 | `https://oneuptime.com/api/notification/push-relay/send`, `https://oneuptime.com/api/notification/push-relay/receipts` | HTTPS / TCP 443 | 未设置 `EXPO_ACCESS_TOKEN` 时的移动推送。 |
| OneUptime → Expo | `https://exp.host/--/api/v2/push/send`, `https://exp.host/--/api/v2/push/getReceipts` | HTTPS / TCP 443 | 设置了 `EXPO_ACCESS_TOKEN` 时的直接移动推送。 |
| OneUptime → 浏览器推送服务 | 浏览器推送订阅中保存的 HTTPS 端点 | HTTPS / 通常为 TCP 443 | Web Push。 |
| 移动应用或浏览器 → OneUptime | 你的 OneUptime 主机名 | HTTPS / TCP 443 | 登录、注册设备并打开通知链接。 |

如果你更改了 `PUSH_NOTIFICATION_RELAY_URL`，请允许其目标主机名和配置的端口。自定义中继必须实现 OneUptime 的中继 API。这些默认值以及中继与直接投递之间的切换，定义在 [OneUptime 的配置](https://github.com/OneUptime/oneuptime/blob/main/config.example.env) 和 [推送服务](https://github.com/OneUptime/oneuptime/blob/main/packages/Common/Server/Services/PushNotificationService.ts) 中。直接发给 Expo 的请求使用 [Expo 发送指南](https://docs.expo.dev/push-notifications/sending-notifications/) 中记录的端点。OneUptime 在同一地址把 `/send` 换成 `/receipts`，从中继读取投递回执。没有该路由的中继仍会投递推送；但这时，应用已被删除的设备只有在之后发往它的推送被拒绝时才会被发现。

自托管的 OneUptime 服务器只有设置了 `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED=true` 并拥有自己的 `EXPO_ACCESS_TOKEN`，才会为其他服务器中继推送；没有这项设置时，它在该地址返回 404。只在您其他 OneUptime 服务器发送时经过的那台服务器上开启，并只让那些服务器访问该地址。

对于 Web Push，请允许你的团队所用浏览器的实际订阅端点主机。OneUptime 接受 `fcm.googleapis.com`、`android.googleapis.com`、`push.services.mozilla.com`、`notify.windows.com` 和 `push.apple.com`，包括它们的子域名。典型的例子有 `updates.push.services.mozilla.com` 和 `web.push.apple.com`。目标由 [浏览器的推送订阅](https://developer.mozilla.org/en-US/docs/Web/API/PushSubscription) 提供；只允许 Expo 或 OneUptime 的中继并不能启用 Web Push。

请允许发送通知的 OneUptime 进程进行 DNS 解析和出站 TLS。它的信任库必须能验证目标的证书，代理必须在无需交互式身份验证的情况下放行 API 请求。推送提供商不会调用你的 OneUptime 服务器上的 Webhook，因此只要用户设备能通过 VPN 或其他私有连接访问服务器，服务器就可以保持私有。无法访问其中继或外部推送服务的服务器无法投递这些通知。

设备的连通性是另一项要求。iOS 设备需要访问 APNs，通常是 TCP 5223，并以 TCP 443 作为后备；目标地址范围请参阅 [Apple 当前的网络要求](https://support.apple.com/en-us/102266)。Android 设备需要通过 TCP 5228–5230 和 443 访问 FCM；请参考 [Google 当前的主机和防火墙指引](https://firebase.google.com/docs/cloud-messaging/network-configuration)。这些设备端口不需要在 OneUptime 上开放入站，服务器端的移动推送流程使用中继或 Expo，而不是直接连接 APNs/FCM。

:::steps
1. 从发送通知的容器或 Pod 检查到你的投递方式目标（中继、Expo 或某个浏览器的推送服务）的 DNS 和 HTTPS。
2. 在 **用户设置 > 通知方式 > 推送通知** 中用 **测试通知** 发送一次测试，并确认它到达已注册的设备。对于 Web Push，请分别测试每个浏览器。
3. 在 OneUptime 日志中检查中继、Expo 或 Web 推送的错误；仅仅成功提交到 API，并不能确认已投递到设备。
:::

对于移动推送，OneUptime 还会在每次推送约 15 分钟后读取 Expo 的投递回执：从未到达设备的推送随后会在推送日志中显示为未投递；如果是值班呼叫，还会显示在值班时间线上。

## 发送测试推送

主管理员可以从服务器一侧检查推送：**Admin Dashboard > 设置 > 推送通知** 中的 **发送测试推送** 只会向该管理员注册的手机和浏览器发送一条测试推送，不会发给其他人。无法发送时，它会说明原因：推送已关闭、没有注册任何设备，或者服务器没有用于浏览器的 VAPID 密钥。

## 为整个服务器关闭推送

如果不允许任何内容通过 Expo、推送中继或浏览器的推送服务离开你的网络，主管理员可以在 **Admin Dashboard > 设置 > 推送通知** 中关闭推送：关闭 **Send push notifications** 并确认。

推送关闭期间：

- 在任何项目中，都不会向手机或浏览器推送任何内容。
- 无法注册任何设备。每个人在 **用户设置 > 通知方式** 下的 **推送通知** 选项卡会说明推送已关闭，值班规则也不会提供推送设备。
- 通过推送规则进行的呼叫不会发出。此人的值班日志会显示 `Push notification not sent: Push notifications are turned off on this server.`
- 值班就绪情况会将推送设备计为不可用，回退也会跳过它们。唯一已验证方式是推送设备的人会显示为不可达。

要继续通过手机联系到人员，请为你自己的应用或网关添加一个 [自定义渠道](/docs/self-hosted/custom-notification-channels)。每台 OneUptime 服务器会在更改后 10 秒内重新读取该开关。重新打开推送后，设备会在移动应用下次启动时或从浏览器重新注册。 Enterprise custom channels support both HTTP webhooks and native [MQTT brokers](/docs/self-hosted/custom-notification-channels#mqtt-broker-transport) for air-gapped mobile push delivery.

## 关键值班警报（穿透静音模式）

默认情况下，推送通知服从手机的设置：静音的手机保持安静，勿扰模式会拦下通知。对值班人员来说，凌晨 3 点这样的默认行为是错误的，因此移动应用提供了按设备设置的 **Settings > Notifications > Critical On-Call Alerts**，让*仅值班呼叫*能够穿透这两者发出声音。

范围是刻意收窄的。只有值班通知规则产生的呼叫才符合条件。所有者订阅、发布备注的提醒、状态变更更新和监视器通知，无论这项设置如何，都不会被升级。

```mermaid title="值班呼叫何时会穿透静音模式响起"
flowchart TB
    Page["一次值班呼叫"]
    Rule{"它的值班规则设为<br/>“重要警报”？"}
    Device{"此设备上开启了<br/>Critical On-Call Alerts？"}
    OS{"手机系统允许<br/>关键提醒？"}
    Loud["穿透静音模式和勿扰模式<br/>播放声音"]
    Quiet["像其他推送一样<br/>静默投递"]
    Page --> Rule
    Rule -->|"是"| Device
    Rule -->|"否"| Quiet
    Device -->|"是"| OS
    Device -->|"否"| Quiet
    OS -->|"是"| Loud
    OS -->|"否"| Quiet
```

呼叫要穿透静音模式，必须同时满足四个条件。只要缺少任何一个，呼叫仍会投递——只是静默投递。

1. **值班人员在该设备上开启了它。** 按设备存储在 `UserPush.isCriticalAlertEnabled` 中，默认关闭。同一个人的手机和平板是分别决定的。1.6.0 之后版本的应用每次打开时都会重新上报它；只要手机自身的设置不允许关键提醒，就上报为关闭，因此设备列表显示的就是手机实际会怎么做。
2. **发送呼叫的值班规则要求这样做。** 在 **用户设置 > 如何联系我** 中，每条通知手机的规则都设为默认的“重要警报”，或设为遵循手机声音设置的“普通”——这样值班人员可以在严重事件时被叫醒，而轻微事件只是静默通知。按规则存储在 `UserNotificationRule.pushNotificationLevel` 中。
3. **服务器把呼叫标记为关键。** 它为 iOS 发送 APNs 的关键声音负载以及 `interruptionLevel: critical`，并为 Android 指定一个关键通知渠道：`oncall_critical`，或所选警报声自己的渠道（见 [选择警报声](#选择警报声)）。
4. **操作系统允许它**，这正是两个平台的不同之处。

:::tabs
@tab iOS
iOS 上的关键提醒需要 `com.apple.developer.usernotifications.critical-alerts` 权限（entitlement），Apple 会应申请按开发者账号授予那些就紧急事件通知用户的应用。请通过 [Apple 的 Critical Alerts 申请表](https://developer.apple.com/contact/request/notifications-critical-alerts-entitlement/) 申请。

App Store 上的官方 **OneUptime On-Call** 应用从 **1.5.0 版本** 起带有该权限。更早的版本没有，iOS 也从不为它们提供关键提醒，所以在开启这项设置之前，请先更新应用。

如果你自己构建应用，该权限是可选的。描述文件无法携带未授予该团队的权限，而声明了无法携带的权限的构建会**签名失败**。只有 `packages/MobileApp/eas.json` 中的 `production` 配置开启了它，因为 Apple 已将其授予发布官方应用的团队。使用自己的 Apple 团队签名的分支，必须删除该 `env` 条目，直到 Apple 也向该团队授予此权限。获得授予后，在构建时开启它：

```bash
EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT=true npx expo prebuild
```

或者在 `packages/MobileApp/eas.json` 中构建配置的 `env` 块里添加 `EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT: "true"`。

在设备上，于应用中开启 **Settings > Notifications > Critical On-Call Alerts**，并在 iOS 询问时允许关键提醒。只有在应用请求了权限之后，iOS 才会在 iOS 设置的 **Settings > Notifications > OneUptime On-Call** 下为应用添加 **Critical Alerts** 开关，因此在你于应用中开启这项设置之前，那个开关并不存在。如果你拒绝了请求，之后仍可以在 iOS 设置中用那个开关允许关键提醒。

在没有该权限的构建上，iOS 既不显示请求也不显示开关，应用的设置页面会说明此版本的应用无法接收关键提醒。它不会让值班人员去找一个 iOS 根本没有显示的开关。
@tab Android
Android 没有厂商审批步骤，但绕过勿扰模式要由用户在系统界面中授予，而不是通过应用内的请求。值班人员开启这项设置时，应用会为其打开 **Settings > Notifications > Do Not Disturb access**，并在其返回时再次检查。

在 1.8.0 之后的版本中，应用会把关键呼叫作为**闹钟**播放，使用手机的闹钟音量。能否听到，取决于手机是怎样静音的：

| 手机处于 | 大多数 Android 手机 | Samsung 手机 |
| --- | --- | --- |
| 勿扰模式，或会开启它的模式 | 会响 | 手机处于“声音”时会响 |
| “振动”或“静音” | 会响 | 不响 |
| 连闹钟也静音的勿扰模式 | 可能不响 | 可能不响 |

- **Samsung**：在“振动”和“静音”下，手机完全不播放通知声音，因此任何呼叫都不会响。想要安静的夜晚，请让手机保持“声音”，并开启勿扰模式或睡眠之类的模式。
- **勿扰模式**会放行闹钟，除非有人在其中关闭了闹钟。即使闹钟已关闭，只要有上述访问权限，呼叫仍会响，前提是手机处于“声音”，并且该模式没有自己的允许应用列表。

当手机上的某些设置会让呼叫不响时，应用的设置页面会说明，并告诉你该怎么做。在 1.8.0 及更早版本中，关键呼叫只能穿透勿扰模式，处于“振动”或“静音”时在任何手机上都不会响。

为此无需更新服务器。服务器仍像以前一样指定通知渠道 `oncall_critical` 或所选警报声自己的渠道，应用则在为其保留的闹钟渠道上播放呼叫。Android 会在渠道首次创建时冻结其声音，因此更新会带来新的渠道，并保留值班人员为旧渠道选择的重要性、振动和声音。
:::

要检查它是否生效，请从 **用户设置 > 通知方式 > 推送通知** 向设备发送一条测试通知。当设备开启了关键提醒时，测试也会作为关键提醒发送——所以先像夜里那样把手机静音，你就能听出真正的呼叫是否能到达你。同一列表还会显示每台设备是否开启了关键提醒，以及未开启的手机如何开启。

### 选择警报声

关键呼叫会播放手机自带的关键提醒声音，除非值班人员另选一种。在应用中，**Settings > Notifications > Alarm Sound** 会在开启 Critical On-Call Alerts 后出现，提供五种为叫醒人而设计的更响亮的警报声：Klaxon、Siren、Digital alarm、Smoke alarm，以及从轻柔开始、越来越响的 Rising alarm。每一种都可以先试听再选择。这项选择属于设备，存储在 `UserPush.criticalAlertSound` 中，测试通知也会播放它。

- **iOS**：呼叫会指定声音，iOS 以同一界面中选择的音量，从应用中穿透静音模式播放它：25%、50%、75% 或 100%（默认）。音量存储在 `UserPush.criticalAlertVolume` 中。
- **Android**：每种警报声都有自己的通知渠道，因为 Android 会在渠道创建时固定其声音。服务器指定所选警报声的渠道（`oncall_critical_klaxon`、`oncall_critical_siren` 等），呼叫会以手机的闹钟音量播放。

在设备运行提供该选项的应用版本之前，它会一直使用系统声音，因此旧版应用永远不会收到它没有的警报声。

在 Android 上 1.8.0 之后的版本中，Alarm Sound 下方的 **Ring Until Answered** 会让关键呼叫持续响铃，直到值班人员打开或划掉它，最长 10 分钟。它默认关闭，由值班人员开启，这项选择保存在手机上：服务器照常发送呼叫。iOS 只播放一次呼叫的声音。

### 重复呼叫直至确认

推送规则可以再次发送呼叫，直到有人确认。在 **用户设置 > 如何联系我** 中，添加推送规则时设置 **重复直至确认**，或稍后在规则所在的行中更改：每分钟，或每 2、3、5、10、15 或 30 分钟。呼叫会按该间隔重新发送，最多再发送 10 次，并在事件、警报或片段被确认后立即停止。像再次通知这样在确认之后仍会继续的呼叫，会一直重复，直到被呼叫的人中有人回应，或者事件、警报或片段被解决：[多个策略同时呼叫时](/docs/on-call/policies#多个策略同时呼叫时) 列出了这些呼叫。按规则存储在 `UserNotificationRule.repeatEveryMinutes` 中，默认值 0 表示只发送一次呼叫。

## 故障排除

### 推送通知没有到达

- 确保移动应用是用 EAS Build 构建的（Expo Go 不支持推送通知）
- 检查设备是否已注册在数据库的 `UserPush` 表中
- 在 OneUptime 服务器日志中检查 Expo Push API 错误
- 确认设备有可用的互联网连接，并已启用通知权限
- 检查 **用户设置 > 通知方式 > 推送通知**：标记为 **未收到通知** 的设备已停止接收通知，需要重新注册（见下文）

### iOS 设置中没有 Critical Alerts 开关

- 从 App Store 更新 OneUptime On-Call。1.5.0 之前的版本在构建时没有 Apple 的关键提醒权限，iOS 完全不会为它们显示 Critical Alerts 开关
- 在应用中开启 **Settings > Notifications > Critical On-Call Alerts**。只有在应用请求权限之后，iOS 才会把这个开关添加到它自己的设置中，而应用会在这项设置开启时请求权限
- 删除再重新添加值班通知规则或推送设备，并不会改变这一点。这项设置属于设备上的应用，而不是某条规则

### 关键提醒没有穿透静音模式

- 检查**那台**设备上的开关是否已开启——这项设置按设备区分，重新安装或从零设置的新手机会创建新的设备注册（从旧手机备份恢复的手机，会在旧手机不再接收通知时接管旧手机的注册，并保留应用原有的设置）
- 在 **用户设置 > 如何联系我** 中检查该严重程度的值班规则：设为“普通”的推送规则会遵循手机的声音设置，无论设备上的开关如何
- **iOS**：确认构建带有 Apple 的关键提醒权限（见上文），并且已在 iOS Settings > Notifications > OneUptime On-Call 下允许 Critical Alerts
- **Android**：更新 OneUptime On-Call。在 1.8.0 及更早版本中，无论应用如何设置，关键呼叫在设为振动或静音的手机上都不会响
- **Samsung**：让手机保持“声音”。在“振动”和“静音”下，无论应用如何设置，它都完全不播放通知声音；勿扰模式或睡眠之类的模式能让夜晚保持安静，同时让呼叫响起
- **Android**：确认应用在 Settings > Notifications > Do Not Disturb access 下拥有勿扰访问权限，并且勿扰模式以及每个会开启它的模式都允许闹钟
- **Android**：如果你选择了警报声，它自己的通知渠道也必须被允许绕过勿扰模式；不允许时，应用的 Alarm Sound 页面会说明
- 设置页面会说明缺少的是哪一项；它会从操作系统读回当前状态，而不是相信应用上一次请求的内容，并把读到的状态告诉服务器

### 标记为"未投递"的推送

Expo 接受了推送，并不意味着推送已到达设备：Apple 或 Google 仍可能拒绝它。OneUptime 会在发送每条移动推送约 15 分钟后读取其投递回执；未设置 `EXPO_ACCESS_TOKEN` 时，通过推送中继读取。当回执报告错误时，推送日志和该呼叫的值班时间线会从已发送变为 **Push notification not delivered**，并附上 Expo 的错误代码：

- `DeviceNotRegistered`：移动应用已从设备上删除，或其推送令牌已失效。请参阅下一节。
- `MessageRateExceeded`：短时间内向设备发送了太多通知。之后发往它的推送会照常发送。
- `MessageTooBig`：通知超出了推送服务接受的大小。OneUptime 会缩短通知以适应大小，所以这种情况不应发生；如果发生了，请告诉我们。
- `InvalidCredentials` 或 `MismatchSenderId`：发送该推送的 Expo 项目的推送凭据无效。使用 `EXPO_ACCESS_TOKEN` 时，请检查你的 Expo 项目的推送凭据；使用默认中继时，请联系 OneUptime 支持。此后发往这类手机的每条推送都会失败，因此 Admin Dashboard 也会显示推送失败。

当 Expo 当场拒绝推送时，推送日志会立即给出原因。通过推送中继也一样：中继会传回 Expo 的错误代码，而不是以服务器错误作答。

### 日志中的"DeviceNotRegistered"错误

当移动应用已从设备上删除，或设备的推送令牌已失效时，Expo 会报告 `DeviceNotRegistered`。它通常在推送的投递回执中说明这一点，OneUptime 会在推送约 15 分钟后读取该回执；有时 Expo 也会当场拒绝推送。无论哪种情况，OneUptime 都会停止向该设备发送。该设备会被标记为不再接收通知，而不是被删除，因此它的通知规则会保留，而未到达的那次呼叫的推送日志和值班时间线会说明原因。**用户设置 > 通知方式 > 推送通知** 会将其显示为 **未收到通知**。其所有者的其他设备和通知方式仍会收到呼叫。

要恢复该设备，请在登录状态下在其上打开移动应用。应用会重新注册，从而在 Expo 处更新其推送令牌，设备会按照其规则重新接收通知。如果应用已被删除，请重新安装并登录。应用重新注册之前所发推送的回执不会标记该设备。当最新的移动应用从旧手机的备份恢复到新手机上时，它会把之前的推送令牌告诉 OneUptime；如果旧手机的设备不再接收通知，新手机就会连同其规则一起接管它。

通过推送中继（未设置 `EXPO_ACCESS_TOKEN`）时也是如此：中继在发送推送时报告 `DeviceNotRegistered`，并读取你的实例向它查询的投递回执。

如果以上都没有帮助，请带上 OneUptime 日志中的错误，通过 [hello@oneuptime.com](mailto:hello@oneuptime.com) 联系我们。

### Admin Dashboard 显示推送失败

当服务器自身的推送通知不再发出时，Admin Dashboard 会显示推送失败：推送中继、Expo Push 或 Web Push 拒绝了它们，或者无法连接。当投递回执表明 Apple 或 Google 拒绝了推送凭据时，即使 Expo 仍在接受推送，它也会这样显示。它会显示从何时开始，以及得到了什么回复或该怎么做。只有一台设备拒绝的推送，例如发往已卸载应用的推送，不计在内。一旦推送再次发出，推送就显示为正常；如果是凭据被拒绝，则要等回执表明发往那类手机（iPhone 或 Android）的推送已送达才会显示为正常，大约在推送发出 15 分钟之后。发送一条测试推送来确认。

## Air-Gapped Push with UnifiedPush

Browser Web Push (VAPID) still delivers through browser vendor cloud push servers (`fcm.googleapis.com`, `push.services.mozilla.com`, `web.push.apple.com`, and `notify.windows.com`), so browser Web Push is not air-gapped.

For 100% air-gapped and de-Googled Android deployments without Google Play Services or outbound internet access, OneUptime supports UnifiedPush (`deviceType: "unifiedpush"`), backed by self-hosted distributors such as ntfy, NextPush, or an internal MQTT-to-UnifiedPush bridge:

1. Deploy an internal UnifiedPush distributor (for example, self-hosted `ntfy`) inside your private network and install its distributor app on managed Android handsets.
2. Enable private-network webhook egress (`webhooks.allowPrivateNetwork: true` in Helm or `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` in Docker Compose) and configure `ssl.trustedCaBundle` / `TRUSTED_CA_CERTIFICATES_FILE` if your distributor uses an internal PKI certificate authority.
3. Build and distribute the de-Googled Android variant of `OneUptime On-Call` (`EXPO_ANDROID_DEGOOGLED=true`, see `packages/MobileApp/RELEASING.md`). When Google Play Services / FCM is unavailable (or UnifiedPush is preferred), the mobile app discovers the installed UnifiedPush distributor, registers its endpoint with OneUptime, and encrypts payloads end-to-end with RFC 8291 (`aes128gcm`) so the distributor cannot read alert text in transit.
4. Incoming decrypted UnifiedPush pages trigger the same local Android critical notification channels and Acknowledge / Escalate actions as Expo Push. If a distributor returns HTTP `404` or `410`, OneUptime automatically marks the stale device as not receiving notifications while keeping its on-call rules intact.

For environments that prohibit cross-platform mobile runtimes altogether, pair Enterprise [Custom Notification Channels](/docs/self-hosted/custom-notification-channels#mqtt-broker-transport) over MQTT with the pure-Kotlin [Android MQTT On-Call Companion template](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion), or use an internal [SMS and Call Gateway](/docs/self-hosted/sms-and-call-gateway).

## 后续步骤

:::cards
- [移动应用](/docs/mobile-desktop-apps/index): 安装 OneUptime On-Call 应用并登录。
- [移动应用故障排除](/docs/mobile-desktop-apps/faq-troubleshooting): 解决手机上的登录和通知问题。
- [升级规则](/docs/on-call/escalation-rules): 决定呼叫谁，以及何时呼叫。
- [私有网络访问](/docs/self-hosted/private-network-access): 你的服务器在你自己的网络中可以访问什么。
- [通知投递指标](/docs/self-hosted/notification-delivery-metrics): 统计 Apple 和 Google 接收的推送，以及它们拒绝的推送。
:::
