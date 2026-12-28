# 短信和语音通话提供商

OneUptime 支持 13 个原生短信和语音通话提供商，涵盖公有云 CPaaS 平台、超大规模云服务商以及离线隔离本地基础设施。您可以在全局服务器级别和每个项目级别分别为短信和语音通话配置不同的提供商。

:::cards
- [支持的提供商](#支持的提供商): 比较渠道、交互式 DTMF、来电策略和离线隔离就绪情况。
- [混合搭配路由](#混合搭配路由): 在全局或每个项目中任意搭配短信提供商和语音提供商。
- [在仪表板中配置](#在仪表板中配置): 设置服务器默认配置或每个项目的提供商凭据。
- [环境变量与 Helm 覆盖](#环境变量与-helm-覆盖): 通过 Docker Compose 或 Helm 以代码方式管理提供商路由。
- [离线隔离网络短信与语音通话](/docs/self-hosted/air-gapped-sms-and-calls): 使用 SMPP、SNPP、蜂窝调制解调器或 SIP 在零互联网访问环境下运行警报。
:::

## 混合搭配路由

每次警报、值班呼叫、电话验证和状态页通知都会独立解析短信投递和语音通话投递。例如，一个部署可以通过内部 SMPP SMSC 或 Amazon SNS 发送短信，同时通过 Telnyx、AWS End User Messaging 或离线 SIP 语音网关拨打交互式语音电话。

```mermaid title="独立的短信和语音提供商路由"
flowchart TB
    Alert["OneUptime 通知"]
    SmsPath["短信渠道"]
    CallPath["语音通话渠道"]
    SmsProv["短信提供商<br/>Twilio、AWS<br/>SMPP、SNPP"]
    CallProv["语音提供商<br/>Twilio、Telnyx<br/>SIP 网关"]
    Alert --> SmsPath
    Alert --> CallPath
    SmsPath --> SmsProv
    CallPath --> CallProv
```

每个渠道的解析顺序：

1. 在 **项目设置 > 通知 > 通知渠道** 下配置的匹配该渠道的项目覆盖配置（**通话和短信**、**仅短信** 或 **仅通话**）。
2. 全局环境变量覆盖（`GLOBAL_SMS_PROVIDER` 或 `GLOBAL_CALL_PROVIDER`）。
3. 保存在 **Admin Dashboard > 设置 > 通话和短信** 中的全局服务器配置。

## 支持的提供商

| 提供商 | 短信 | 语音通话 | 交互式 DTMF | 来电 | 离线隔离就绪 |
| --- | --- | --- | --- | --- | --- |
| Twilio | 是 | 是 | 是 | 是 | 否 |
| AWS End User Messaging | 是 | 是 | 否 | 否 | GovCloud / VPC |
| Amazon SNS | 是 | 否 | 否 | 否 | GovCloud / VPC |
| Telnyx | 是 | 是 | 是 | 是 | 否 |
| Vonage | 是 | 是 | 是 | 是 | 否 |
| Plivo | 是 | 是 | 是 | 是 | 否 |
| Azure Communication Services | 是 | 是 | 是 | 否 | Azure Gov |
| Sinch | 是 | 是 | 是 | 否 | 区域 EU/US/AU/BR/CA |
| HTTP 模板（SMSEagle / Teltonika / 自定义） | 是 | 是 | 自定义 | 否 | 是 |
| 原生 SMPP v3.4 | 是 | 否 | 否 | 否 | 是 |
| 原生 SNPP (RFC 1861) | 是 | 否 | 否 | 否 | 是 |
| SIP 语音网关 | 否 | 是 | 是 | 是 | 是 |
| 自定义短信和电话网关 | 是 | 是 | 通过操作 URL | 否 | 是 |

## 在仪表板中配置

:::steps
### 打开全局设置
在 Admin Dashboard 中，打开 **设置 > 通话和短信**。

### 选择短信提供商
选择 **SMS 提供商** 卡片，挑选您的提供商，输入其连接详情和凭据，然后点击 **保存**。机密字段在静态存储时会加密，且绝不会在 API 响应中返回。

### 选择语音通话提供商
选择 **通话提供商** 卡片，选择相同或不同的语音提供商，输入其凭据，然后点击 **保存**。

### 测试投递
使用页面上的 **发送测试短信** 和 **拨打测试电话** 确认端到端投递正常，再路由生产环境的值班计划。
:::

### 按项目覆盖

项目可以使用各自的短信或语音提供商凭据，而不会影响同一服务器上的其他项目。打开 **项目设置 > 通知 > 通知渠道**，添加一个提供商配置，并将 **用途** 设为 **仅短信**、**仅通话** 或 **通话和短信**。已保存的凭据只会发送到输入它时所针对的地址：更改地址时会要求再次输入。

## 环境变量与 Helm 覆盖

对于将凭据存储在 Secrets 而非 PostgreSQL 中的 GitOps、Terraform 或 Kubernetes 部署，可以分别独立设置 `GLOBAL_SMS_PROVIDER` 和 `GLOBAL_CALL_PROVIDER`。只要设置了其中一个，Admin Dashboard 就会显示它指定的提供商，以及其设置中的问题。提供商不在那里更改：请更改该变量并重启 OneUptime。

:::tabs
@tab Docker Compose
```bash title="config.env"
GLOBAL_SMS_PROVIDER=aws-sns
GLOBAL_SMS_PROVIDER_CONFIG_JSON='{"region":"us-east-1","authenticationType":"Server IAM Role","smsType":"Transactional"}'

GLOBAL_CALL_PROVIDER=telnyx
GLOBAL_CALL_PROVIDER_CONFIG_JSON='{"fromNumber":"+14155550100","connectionId":"123456789"}'
GLOBAL_CALL_PROVIDER_SECRETS_JSON='{"apiKey":"KEY...","publicKey":"..."}'
```
@tab Kubernetes
```yaml title="values.yaml"
smsProvider:
  provider: "aws-sns"
  configJson: '{"region":"us-east-1","authenticationType":"Server IAM Role","smsType":"Transactional"}'

callProvider:
  provider: "telnyx"
  configJson: '{"fromNumber":"+14155550100","connectionId":"123456789"}'
  existingSecret:
    name: oneuptime-call-provider-secret
    secretsKey: secretsJson
```
:::

有效的 `GLOBAL_SMS_PROVIDER` 值：`twilio`、`gateway`、`http-template`、`smpp`、`snpp`、`aws-end-user-messaging`、`aws-sns`、`telnyx`、`vonage`、`plivo`、`azure-acs` 和 `sinch`。

有效的 `GLOBAL_CALL_PROVIDER` 值：`twilio`、`gateway`、`http-template`、`aws-end-user-messaging`、`telnyx`、`vonage`、`plivo`、`azure-acs`、`sinch` 和 `sip-voice-gateway`。

> [!NOTE]
> 在 Helm Chart 中，内联的 `smsProvider.secretsJson` 和 `callProvider.secretsJson` 值会存储在 `<release>-integrations` Secret 中，并通过 `secretKeyRef` 注入，而非以明文 Pod 环境变量形式传递。对于生产集群，请通过 `existingSecret.name` 传入外部管理的 Secret。

### OAuth 2.0 and Token-Exchange Authentication for HTTP Templates

For sovereign or regulated REST SMS and voice gateways that require short-lived tokens (such as **Keycloak** OAuth 2.0 `client_credentials` or **Wazo `wazo-auth`** login tokens), configure `tokenAuthMode` (`oauth2-client-credentials` or `custom-login`), `tokenUrl`, `oauth2ClientId` / `oauth2ClientSecret`, `tokenResponseJsonPath`, and `tokenHeaderName` under **Advanced** on the **HTTP Template** provider. See [Air-Gapped SMS and Voice Calls](/docs/self-hosted/air-gapped-sms-and-calls#oauth2-and-token-exchange-authentication-http-template) for complete JSON examples.

## 投递回调

云端和本地提供商通过带签名的 webhook 端点，将异步投递状态和交互式按键操作回报给 OneUptime：

| 提供商 | 短信回调路径 | 语音回调路径 |
| --- | --- | --- |
| Twilio | `/notification/sms/status-callback/<id>/<token>` | `/notification/call/status-callback/<id>/<token>` |
| AWS End User Messaging / SNS | `/notification/sms/aws-status-callback/<token>` | 通过 Event Destination 配置 |
| Telnyx | `/notification/sms/telnyx-status-callback/<id>/<token>` | `/notification/call/telnyx-status-callback/<id>/<token>` |
| Vonage | `/notification/sms/vonage-status-callback/<id>/<token>` | `/notification/call/vonage-status-callback/<id>/<token>` |
| Plivo | `/notification/sms/plivo-status-callback/<id>/<token>` | `/notification/call/plivo-status-callback/<id>/<token>` |
| Azure Communication Services | `/notification/sms/azure-acs-events/<token>` | `/notification/call/azure-acs-events/<id>/<token>` |
| Sinch | `/notification/sms/sinch-status-callback/<id>/<token>` | `/notification/call/sinch-voice-callback` |
| SIP 语音网关 | 不适用 | `/notification/call/sip-status-callback/<id>/<token>` |

For **AWS End User Messaging / SNS** and **Azure Communication Services**, OneUptime generates the delivery report secret (`<token>`) automatically when you save the provider (or you can set a custom **Delivery Report Secret** under **Advanced**). Open the saved provider's settings to copy the finished callback URL, or pass `webhookVerifyToken` (AWS) / `webhookSecret` (Azure) in `GLOBAL_SMS_PROVIDER_SECRETS_JSON`.

Admin Dashboard 会读取服务器自身提供商的这些报告。如果一小时内有五条发往三个或更多号码的短信在提供商接受后仍未送达，它会显示短信发送失败，直到从同一号码发出的短信被送达。无法接通的电话也按同样方式计算。对于 Twilio，错误代码也会计入判断：请参阅[分别测试发送和回调](/docs/self-hosted/twilio-integration#4-分别测试发送和回调)。

## 后续步骤

:::cards
- [离线隔离网络短信与语音通话](/docs/self-hosted/air-gapped-sms-and-calls): 部署零互联网访问的短信、寻呼机和本地 SIP 语音通话。
- [Twilio 集成](/docs/self-hosted/twilio-integration): 配置 Twilio 账户、语音和电话号码。
- [短信和电话网关](/docs/self-hosted/sms-and-call-gateway): 连接自定义 JSON webhook 网关。
- [通知投递指标](/docs/self-hosted/notification-delivery-metrics): 按提供商监控投递延迟和成功率。
:::
