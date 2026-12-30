# SMSおよび通話プロバイダー

OneUptime は、パブリッククラウドの CPaaS プラットフォーム、ハイパースケーラー、エアギャップのオンプレミスインフラにわたる 13 種類のネイティブ SMS・音声通話プロバイダーに対応しています。グローバルなサーバーレベルでもプロジェクト単位でも、SMS と音声通話にそれぞれ異なるプロバイダーを設定できます。

:::cards
- [対応プロバイダー](#対応プロバイダー): チャネル、対話型 DTMF、着信ポリシー、エアギャップ対応状況を比較します。
- [組み合わせルーティング](#組み合わせルーティング): グローバルまたはプロジェクト単位で、任意の SMS プロバイダーと音声プロバイダーを組み合わせます。
- [ダッシュボードで設定する](#ダッシュボードで設定する): サーバーのデフォルトやプロジェクトごとのプロバイダー認証情報を設定します。
- [環境変数と Helm による上書き](#環境変数と-helm-による上書き): Docker Compose や Helm でプロバイダーのルーティングをコードとして管理します。
- [エアギャップ環境のSMSと通話](/docs/self-hosted/air-gapped-sms-and-calls): SMPP、SNPP、セルラーモデム、SIP を使ってインターネット接続なしでアラートを運用します。
:::

## 組み合わせルーティング

SMS の配信と音声通話の発信は、すべてのアラート、オンコール呼び出し、電話番号確認、ステータスページ通知で個別に解決されます。たとえば、社内の SMPP SMSC や Amazon SNS で SMS を送信しながら、Telnyx、AWS End User Messaging、またはオフラインの SIP Voice Gateway 経由で対話型の音声通話を行うことができます。

```mermaid title="SMSと音声プロバイダーの独立ルーティング"
flowchart TB
    Alert["OneUptime 通知"]
    SmsPath["SMS チャネル"]
    CallPath["音声通話チャネル"]
    SmsProv["SMS プロバイダー<br/>Twilio, AWS<br/>SMPP, SNPP"]
    CallProv["音声プロバイダー<br/>Twilio, Telnyx<br/>SIP ゲートウェイ"]
    Alert --> SmsPath
    Alert --> CallPath
    SmsPath --> SmsProv
    CallPath --> CallProv
```

各チャネルの優先順位は次のとおりです。

1. **プロジェクト設定 > 通知 > 通知チャネル** で設定された、チャネルに一致するプロジェクトの上書き（**通話と SMS**、**SMS のみ**、または **通話のみ**）。
2. グローバルな環境変数による上書き（`GLOBAL_SMS_PROVIDER` または `GLOBAL_CALL_PROVIDER`）。
3. **Admin Dashboard > 設定 > 通話とSMS** に保存されたグローバルなサーバー設定。

## 対応プロバイダー

| プロバイダー | SMS | 音声通話 | 対話型 DTMF | 着信通話 | エアギャップ対応 |
| --- | --- | --- | --- | --- | --- |
| Twilio | はい | はい | はい | はい | いいえ |
| AWS End User Messaging | はい | はい | いいえ | いいえ | GovCloud / VPC |
| Amazon SNS | はい | いいえ | いいえ | いいえ | GovCloud / VPC |
| Telnyx | はい | はい | はい | はい | いいえ |
| Vonage | はい | はい | はい | はい | いいえ |
| Plivo | はい | はい | はい | はい | いいえ |
| Azure Communication Services | はい | はい | はい | いいえ | Azure Gov |
| Sinch | はい | はい | はい | いいえ | リージョン別 EU/US/AU/BR/CA |
| HTTP テンプレート (SMSEagle / Teltonika / カスタム) | はい | はい | カスタム | いいえ | はい |
| ネイティブ SMPP v3.4 | はい | いいえ | いいえ | いいえ | はい |
| ネイティブ SNPP (RFC 1861) | はい | いいえ | いいえ | いいえ | はい |
| SIP Voice Gateway | いいえ | はい | はい | はい | はい |
| カスタム SMS・通話ゲートウェイ | はい | はい | アクション URL 経由 | いいえ | はい |

## ダッシュボードで設定する

:::steps
### グローバル設定を開く
Admin Dashboard で **設定 > 通話とSMS** を開きます。

### SMS プロバイダーを選ぶ
**SMSプロバイダー** カードを選択し、利用するプロバイダーを選んで接続情報と認証情報を入力し、**保存** をクリックします。シークレット項目は保存時に暗号化され、API レスポンスに返されることはありません。

### 音声通話プロバイダーを選ぶ
**通話プロバイダー** カードを選択し、同じプロバイダーまたは別の音声プロバイダーを選んで認証情報を入力し、**保存** をクリックします。

### 配信をテストする
本番のオンコールスケジュールをルーティングする前に、ページの **テスト SMS を送信** と **テスト通話を発信** を使ってエンドツーエンドの配信を確認します。
:::

### プロジェクトごとの上書き

各プロジェクトは、同じサーバー上の他プロジェクトに影響を与えずに独自の SMS または音声プロバイダーの認証情報を持ち込めます。**プロジェクト設定 > 通知 > 通知チャネル** を開き、プロバイダー設定を追加して、**用途** に **SMS のみ**、**通話のみ**、または **通話と SMS** を割り当てます。保存された認証情報は、入力されたときのアドレスにのみ送信されます。アドレスを変更すると、もう一度入力を求められます。

## 環境変数と Helm による上書き

認証情報を PostgreSQL ではなく Secrets に保存する GitOps、Terraform、Kubernetes のデプロイでは、`GLOBAL_SMS_PROVIDER` と `GLOBAL_CALL_PROVIDER` を個別に設定します。どちらかが設定されている間、Admin Dashboard にはその変数が指定するプロバイダーと、その設定に問題があればその内容が表示されます。そこでは変更できません。変数を変更して OneUptime を再起動してください。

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

`GLOBAL_SMS_PROVIDER` に指定できる値: `twilio`、`gateway`、`http-template`、`smpp`、`snpp`、`aws-end-user-messaging`、`aws-sns`、`telnyx`、`vonage`、`plivo`、`azure-acs`、`sinch`。

`GLOBAL_CALL_PROVIDER` に指定できる値: `twilio`、`gateway`、`http-template`、`aws-end-user-messaging`、`telnyx`、`vonage`、`plivo`、`azure-acs`、`sinch`、`sip-voice-gateway`。

> [!NOTE]
> Helm チャートでは、インラインで指定した `smsProvider.secretsJson` と `callProvider.secretsJson` の値は平文の Pod 環境変数ではなく、`<release>-integrations` Secret に保存されて `secretKeyRef` 経由で注入されます。本番クラスターでは、`existingSecret.name` を使って外部管理の Secret を渡してください。

### OAuth 2.0 and Token-Exchange Authentication for HTTP Templates

For sovereign or regulated REST SMS and voice gateways that require short-lived tokens (such as **Keycloak** OAuth 2.0 `client_credentials` or **Wazo `wazo-auth`** login tokens), configure `tokenAuthMode` (`oauth2-client-credentials` or `custom-login`), `tokenUrl`, `oauth2ClientId` / `oauth2ClientSecret`, `tokenResponseJsonPath`, and `tokenHeaderName` under **Advanced** on the **HTTP Template** provider. See [Air-Gapped SMS and Voice Calls](/docs/self-hosted/air-gapped-sms-and-calls#oauth2-and-token-exchange-authentication-http-template) for complete JSON examples.

## 配信コールバック

クラウドプロバイダーやローカルプロバイダーは、署名付きの Webhook エンドポイントを使って、非同期の配信ステータスや対話型のキーパッド入力を OneUptime に報告します。

| プロバイダー | SMS コールバックパス | 音声コールバックパス |
| --- | --- | --- |
| Twilio | `/notification/sms/status-callback/<id>/<token>` | `/notification/call/status-callback/<id>/<token>` |
| AWS End User Messaging / SNS | `/notification/sms/aws-status-callback/<token>` | Event Destination で設定 |
| Telnyx | `/notification/sms/telnyx-status-callback/<id>/<token>` | `/notification/call/telnyx-status-callback/<id>/<token>` |
| Vonage | `/notification/sms/vonage-status-callback/<id>/<token>` | `/notification/call/vonage-status-callback/<id>/<token>` |
| Plivo | `/notification/sms/plivo-status-callback/<id>/<token>` | `/notification/call/plivo-status-callback/<id>/<token>` |
| Azure Communication Services | `/notification/sms/azure-acs-events/<token>` | `/notification/call/azure-acs-events/<id>/<token>` |
| Sinch | `/notification/sms/sinch-status-callback/<id>/<token>` | `/notification/call/sinch-voice-callback` |
| SIP Voice Gateway | 該当なし | `/notification/call/sip-status-callback/<id>/<token>` |

For **AWS End User Messaging / SNS** and **Azure Communication Services**, OneUptime generates the delivery report secret (`<token>`) automatically when you save the provider (or you can set a custom **Delivery Report Secret** under **Advanced**). Open the saved provider's settings to copy the finished callback URL, or pass `webhookVerifyToken` (AWS) / `webhookSecret` (Azure) in `GLOBAL_SMS_PROVIDER_SECRETS_JSON`.

Admin Dashboard は、サーバー自身のプロバイダーについてこれらの報告を読み取ります。プロバイダーが受け付けたにもかかわらず、1 時間以内に 3 つ以上の番号への SMS が 5 件配信されなかった場合、同じ番号からの SMS が配信されるまで、SMS が失敗中と表示されます。接続できなかった通話も同じように数えます。Twilio ではエラーコードも考慮されます。[配信とコールバックを別々にテストする](/docs/self-hosted/twilio-integration#4-配信とコールバックを別々にテストする) をご覧ください。

## 次のステップ

:::cards
- [エアギャップ環境のSMSと通話](/docs/self-hosted/air-gapped-sms-and-calls): インターネット接続なしで SMS、ページャー、ローカル SIP 音声通話をデプロイします。
- [Twilio 統合](/docs/self-hosted/twilio-integration): Twilio アカウント、音声、電話番号を設定します。
- [SMS・通話ゲートウェイ](/docs/self-hosted/sms-and-call-gateway): カスタム JSON Webhook ゲートウェイを接続します。
- [通知配信メトリクス](/docs/self-hosted/notification-delivery-metrics): プロバイダーごとの配信遅延と成功率を監視します。
:::
