# SMS and Call Providers

OneUptime supports 13 native SMS and voice call providers across public cloud CPaaS platforms, hyperscalers, and air-gapped on-premises infrastructure. You can configure a different provider for SMS and for voice calls at both the global server level and per project.

:::cards
- [Supported providers](#supported-providers): Compare channels, interactive DTMF, incoming call policies and air-gap readiness.
- [Mix-and-match routing](#mix-and-match-routing): Pair any SMS provider with any voice provider globally or per project.
- [Configure in the dashboard](#configure-in-the-dashboard): Set server defaults or per-project provider credentials.
- [Environment and Helm overrides](#environment-and-helm-overrides): Manage provider routing as code with Docker Compose or Helm.
- [Air-Gapped SMS and Calls](/docs/self-hosted/air-gapped-sms-and-calls): Run alerting with zero internet access using SMPP, SNPP, cellular modems or SIP.
:::

## Mix-and-Match Routing

SMS delivery and voice call delivery are resolved independently on every alert, on-call page, phone verification, and status page notification. For example, a deployment can send SMS over an internal SMPP SMSC or Amazon SNS while placing interactive voice calls through Telnyx, AWS End User Messaging, or the offline SIP Voice Gateway.

```mermaid title="Independent SMS and voice provider routing"
flowchart TB
    Alert["OneUptime Notification"]
    SmsPath["SMS Channel"]
    CallPath["Voice Call Channel"]
    SmsProv["SMS Provider<br/>Twilio, AWS, SMPP, SNPP"]
    CallProv["Voice Provider<br/>Twilio, Telnyx, SIP Gateway"]
    Alert --> SmsPath
    Alert --> CallPath
    SmsPath --> SmsProv
    CallPath --> CallProv
```

Resolution order for each channel:

1. Project override configured under **Project Settings > Notifications > Notification Channels** matching the channel (**Calls and SMS**, **SMS Only**, or **Calls Only**).
2. Global environment override (`GLOBAL_SMS_PROVIDER` or `GLOBAL_CALL_PROVIDER`).
3. Global server configuration saved in **Admin Dashboard > Settings > Call and SMS**.

## Supported Providers

| Provider | SMS | Voice Calls | Interactive DTMF | Incoming Calls | Air-Gapped Ready |
| --- | --- | --- | --- | --- | --- |
| Twilio | Yes | Yes | Yes | Yes | No |
| AWS End User Messaging | Yes | Yes | No | No | GovCloud / VPC |
| Amazon SNS | Yes | No | No | No | GovCloud / VPC |
| Telnyx | Yes | Yes | Yes | Yes | No |
| Vonage | Yes | Yes | Yes | Yes | No |
| Plivo | Yes | Yes | Yes | Yes | No |
| Azure Communication Services | Yes | Yes | Yes | No | Azure Gov |
| Sinch | Yes | Yes | Yes | No | Regional EU/US/AU/BR/CA |
| HTTP Template (SMSEagle / Teltonika / Custom) | Yes | Yes | Custom | No | Yes |
| Native SMPP v3.4 | Yes | No | No | No | Yes |
| Native SNPP (RFC 1861) | Yes | No | No | No | Yes |
| SIP Voice Gateway | No | Yes | Yes | Yes | Yes |
| Custom SMS and Call Gateway | Yes | Yes | Via Action URLs | No | Yes |

## Configure in the Dashboard

:::steps
### Open global settings
In the Admin Dashboard, open **Settings > Call and SMS**.

### Pick the SMS provider
Select the **SMS Provider** card, choose your provider, enter its connection details and credentials, and click **Save**. Secret fields are encrypted at rest and never returned in API responses.

### Pick the voice call provider
Select the **Call Provider** card and choose either the same provider or a different voice provider, enter its credentials, and click **Save**.

### Test delivery
Use **Send Test SMS** and **Make Test Call** on the page to confirm end-to-end delivery before routing production on-call schedules.
:::

### Per-Project Overrides

Projects can bring their own SMS or voice provider credentials without affecting other projects on the same server. Open **Project Settings > Notifications > Notification Channels**, add a provider configuration, and assign **Use For** to **SMS Only**, **Calls Only**, or **Calls and SMS**. A saved credential is only ever sent to the address it was entered for: changing the address asks for it again.

## Environment and Helm Overrides

For GitOps, Terraform, or Kubernetes deployments that store credentials in Secrets rather than PostgreSQL, set `GLOBAL_SMS_PROVIDER` and `GLOBAL_CALL_PROVIDER` independently. While one is set, the Admin Dashboard shows the provider it names and anything wrong with its settings. It is not changed there: change the variable and restart OneUptime.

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

Valid `GLOBAL_SMS_PROVIDER` values: `twilio`, `gateway`, `http-template`, `smpp`, `snpp`, `aws-end-user-messaging`, `aws-sns`, `telnyx`, `vonage`, `plivo`, `azure-acs`, and `sinch`.

Valid `GLOBAL_CALL_PROVIDER` values: `twilio`, `gateway`, `http-template`, `aws-end-user-messaging`, `telnyx`, `vonage`, `plivo`, `azure-acs`, `sinch`, and `sip-voice-gateway`.

> [!NOTE]
> In the Helm chart, inline `smsProvider.secretsJson` and `callProvider.secretsJson` values are stored in the `<release>-integrations` Secret and injected via `secretKeyRef` rather than plain pod environment variables. For production clusters, pass an externally managed Secret with `existingSecret.name`.

### OAuth 2.0 and Token-Exchange Authentication for HTTP Templates

For sovereign or regulated REST SMS and voice gateways that require short-lived tokens (such as **Keycloak** OAuth 2.0 `client_credentials` or **Wazo `wazo-auth`** login tokens), configure `tokenAuthMode` (`oauth2-client-credentials` or `custom-login`), `tokenUrl`, `oauth2ClientId` / `oauth2ClientSecret`, `tokenResponseJsonPath`, and `tokenHeaderName` under **Advanced** on the **HTTP Template** provider. See [Air-Gapped SMS and Voice Calls](/docs/self-hosted/air-gapped-sms-and-calls#oauth2-and-token-exchange-authentication-http-template) for complete JSON examples.

## Faraz SMS

[Faraz SMS](https://farazsms.com) is a leading SMS and OTP API in Iran and the Middle East. To send SMS alerts through Faraz SMS:

1. Go to **Admin Dashboard > Settings > Call and SMS** and select **HTTP Template** as the SMS provider.
2. Select the preset labeled **Faraz SMS** (configuration value `FarazSms`).
3. Set **Endpoint URL** to `https://api.farazsms.com/ws/v1/sms/simple`.
4. Set **From Number** to your Faraz SMS sender line, such as `3000505`.
5. Set **API Token** to your Faraz SMS API key.

Recipients must be Iranian mobile numbers. OneUptime converts numbers such as `+989120000000` to the local format `09120000000` before sending. This preset sends SMS only. See the [Faraz SMS API documentation](https://docs.farazsms.com).

## Delivery Callbacks

Cloud and local providers report asynchronous delivery status and interactive keypad presses back to OneUptime using signed webhook endpoints:

| Provider | SMS Callback Path | Voice Callback Path |
| --- | --- | --- |
| Twilio | `/notification/sms/status-callback/<id>/<token>` | `/notification/call/status-callback/<id>/<token>` |
| AWS End User Messaging / SNS | `/notification/sms/aws-status-callback/<token>` | Configured via Event Destination |
| Telnyx | `/notification/sms/telnyx-status-callback/<id>/<token>` | `/notification/call/telnyx-status-callback/<id>/<token>` |
| Vonage | `/notification/sms/vonage-status-callback/<id>/<token>` | `/notification/call/vonage-status-callback/<id>/<token>` |
| Plivo | `/notification/sms/plivo-status-callback/<id>/<token>` | `/notification/call/plivo-status-callback/<id>/<token>` |
| Azure Communication Services | `/notification/sms/azure-acs-events/<token>` | `/notification/call/azure-acs-events/<id>/<token>` |
| Sinch | `/notification/sms/sinch-status-callback/<id>/<token>` | `/notification/call/sinch-voice-callback` |
| SIP Voice Gateway | Not applicable | `/notification/call/sip-status-callback/<id>/<token>` |

For **AWS End User Messaging / SNS** and **Azure Communication Services**, OneUptime generates the delivery report secret (`<token>`) automatically when you save the provider (or you can set a custom **Delivery Report Secret** under **Advanced**). Open the saved provider's settings to copy the finished callback URL, or pass `webhookVerifyToken` (AWS) / `webhookSecret` (Azure) in `GLOBAL_SMS_PROVIDER_SECRETS_JSON`.

The Admin Dashboard reads these reports for the server's own provider. When five SMS within an hour, to three or more numbers, were not delivered although the provider took them, it says that SMS is failing, until one from the same number is delivered. Calls that could not be connected count the same way. For Twilio, the error code counts too: see [Test delivery and callbacks separately](/docs/self-hosted/twilio-integration#4-test-delivery-and-callbacks-separately).

## Next steps

:::cards
- [Air-Gapped SMS and Calls](/docs/self-hosted/air-gapped-sms-and-calls): Deploy zero-internet SMS, pagers, and local SIP voice calls.
- [Twilio Integration](/docs/self-hosted/twilio-integration): Configure Twilio accounts, voices, and phone numbers.
- [SMS and Call Gateway](/docs/self-hosted/sms-and-call-gateway): Connect a custom JSON webhook gateway.
- [Notification Delivery Metrics](/docs/self-hosted/notification-delivery-metrics): Monitor delivery latency and success rates per provider.
:::
