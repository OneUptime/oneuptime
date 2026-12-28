# 簡訊與語音通話供應商

OneUptime 支援 13 個原生簡訊與語音通話供應商，涵蓋公有雲 CPaaS 平台、超大規模雲端服務商以及離線隔離內部部署基礎設施。您可以在全域伺服器層級與各專案層級分別為簡訊和語音通話設定不同的供應商。

:::cards
- [支援的供應商](#支援的供應商): 比較管道、互動式 DTMF、來電原則與離線隔離就緒程度。
- [混搭路由](#混搭路由): 在全域或各專案中任意搭配簡訊供應商與語音供應商。
- [在儀表板中設定](#在儀表板中設定): 設定伺服器預設值或各專案的供應商認證資訊。
- [環境變數與 Helm 覆寫](#環境變數與-helm-覆寫): 透過 Docker Compose 或 Helm 以程式碼管理供應商路由。
- [離線隔離網路簡訊與語音通話](/docs/self-hosted/air-gapped-sms-and-calls): 使用 SMPP、SNPP、行動數據機或 SIP 在零網際網路存取下運作警示。
:::

## 混搭路由

每次警示、待命呼叫、電話驗證與狀態頁面通知都會獨立解析簡訊傳遞與語音通話傳遞。例如，單一部署可透過內部 SMPP SMSC 或 Amazon SNS 傳送簡訊，同時透過 Telnyx、AWS End User Messaging 或離線 SIP 語音閘道撥打互動式語音電話。

```mermaid title="獨立的簡訊與語音供應商路由"
flowchart TB
    Alert["OneUptime 通知"]
    SmsPath["簡訊管道"]
    CallPath["語音通話管道"]
    SmsProv["簡訊供應商<br/>Twilio、AWS<br/>SMPP、SNPP"]
    CallProv["語音供應商<br/>Twilio、Telnyx<br/>SIP 閘道"]
    Alert --> SmsPath
    Alert --> CallPath
    SmsPath --> SmsProv
    CallPath --> CallProv
```

各管道的解析順序：

1. 在 **專案設定 > 通知 > 通知管道** 下設定且符合該管道的專案覆寫設定（**通話與簡訊**、**僅簡訊** 或 **僅通話**）。
2. 全域環境變數覆寫（`GLOBAL_SMS_PROVIDER` 或 `GLOBAL_CALL_PROVIDER`）。
3. 儲存於 **Admin Dashboard > 設定 > 通話和簡訊** 的全域伺服器設定。

## 支援的供應商

| 供應商 | 簡訊 | 語音通話 | 互動式 DTMF | 來電 | 離線隔離就緒 |
| --- | --- | --- | --- | --- | --- |
| Twilio | 是 | 是 | 是 | 是 | 否 |
| AWS End User Messaging | 是 | 是 | 否 | 否 | GovCloud / VPC |
| Amazon SNS | 是 | 否 | 否 | 否 | GovCloud / VPC |
| Telnyx | 是 | 是 | 是 | 是 | 否 |
| Vonage | 是 | 是 | 是 | 是 | 否 |
| Plivo | 是 | 是 | 是 | 是 | 否 |
| Azure Communication Services | 是 | 是 | 是 | 否 | Azure Gov |
| Sinch | 是 | 是 | 是 | 否 | 區域 EU/US/AU/BR/CA |
| HTTP 範本（SMSEagle / Teltonika / 自訂） | 是 | 是 | 自訂 | 否 | 是 |
| 原生 SMPP v3.4 | 是 | 否 | 否 | 否 | 是 |
| 原生 SNPP (RFC 1861) | 是 | 否 | 否 | 否 | 是 |
| SIP 語音閘道 | 否 | 是 | 是 | 是 | 是 |
| 自訂簡訊與電話閘道 | 是 | 是 | 透過動作 URL | 否 | 是 |

## 在儀表板中設定

:::steps
### 開啟全域設定
在 Admin Dashboard 中，開啟 **設定 > 通話和簡訊**。

### 選擇簡訊供應商
選取 **SMS 提供者** 卡片，挑選您的供應商，輸入其連線詳細資訊與認證資訊，然後按一下 **儲存**。機密欄位在靜態儲存時會加密，且絕不會在 API 回應中傳回。

### 選擇語音通話供應商
選取 **通話提供者** 卡片，選擇相同或不同的語音供應商，輸入其認證資訊，然後按一下 **儲存**。

### 測試傳遞
使用頁面上的 **發送測試簡訊** 與 **撥打測試電話** 確認端對端傳遞正常，再路由正式環境的待命排程。
:::

### 專案層級覆寫

專案可以使用各自的簡訊或語音供應商認證資訊，而不會影響同一伺服器上的其他專案。開啟 **專案設定 > 通知 > 通知管道**，新增一個供應商設定，並將 **用途** 指定為 **僅簡訊**、**僅通話** 或 **通話與簡訊**。已儲存的憑證只會傳送到輸入時指定的位址：變更位址時會要求再次輸入。

## 環境變數與 Helm 覆寫

對於將認證資訊儲存於 Secrets 而非 PostgreSQL 的 GitOps、Terraform 或 Kubernetes 部署，可獨立設定 `GLOBAL_SMS_PROVIDER` 與 `GLOBAL_CALL_PROVIDER`。只要設定了其中一個，Admin Dashboard 就會顯示它指定的供應商，以及其設定中的問題。供應商不在那裡變更：請變更該變數並重新啟動 OneUptime。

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

有效的 `GLOBAL_SMS_PROVIDER` 值：`twilio`、`gateway`、`http-template`、`smpp`、`snpp`、`aws-end-user-messaging`、`aws-sns`、`telnyx`、`vonage`、`plivo`、`azure-acs` 與 `sinch`。

有效的 `GLOBAL_CALL_PROVIDER` 值：`twilio`、`gateway`、`http-template`、`aws-end-user-messaging`、`telnyx`、`vonage`、`plivo`、`azure-acs`、`sinch` 與 `sip-voice-gateway`。

> [!NOTE]
> 在 Helm Chart 中，內嵌的 `smsProvider.secretsJson` 與 `callProvider.secretsJson` 值會儲存於 `<release>-integrations` Secret，並透過 `secretKeyRef` 注入，而非以明文 Pod 環境變數傳遞。對於正式環境叢集，請透過 `existingSecret.name` 傳入外部管理的 Secret。

### OAuth 2.0 and Token-Exchange Authentication for HTTP Templates

For sovereign or regulated REST SMS and voice gateways that require short-lived tokens (such as **Keycloak** OAuth 2.0 `client_credentials` or **Wazo `wazo-auth`** login tokens), configure `tokenAuthMode` (`oauth2-client-credentials` or `custom-login`), `tokenUrl`, `oauth2ClientId` / `oauth2ClientSecret`, `tokenResponseJsonPath`, and `tokenHeaderName` under **Advanced** on the **HTTP Template** provider. See [Air-Gapped SMS and Voice Calls](/docs/self-hosted/air-gapped-sms-and-calls#oauth2-and-token-exchange-authentication-http-template) for complete JSON examples.

## 傳遞回呼

雲端與內部部署供應商透過已簽署的 webhook 端點，將非同步傳遞狀態與互動式按鍵操作回報給 OneUptime：

| 供應商 | 簡訊回呼路徑 | 語音回呼路徑 |
| --- | --- | --- |
| Twilio | `/notification/sms/status-callback/<id>/<token>` | `/notification/call/status-callback/<id>/<token>` |
| AWS End User Messaging / SNS | `/notification/sms/aws-status-callback/<token>` | 透過 Event Destination 設定 |
| Telnyx | `/notification/sms/telnyx-status-callback/<id>/<token>` | `/notification/call/telnyx-status-callback/<id>/<token>` |
| Vonage | `/notification/sms/vonage-status-callback/<id>/<token>` | `/notification/call/vonage-status-callback/<id>/<token>` |
| Plivo | `/notification/sms/plivo-status-callback/<id>/<token>` | `/notification/call/plivo-status-callback/<id>/<token>` |
| Azure Communication Services | `/notification/sms/azure-acs-events/<token>` | `/notification/call/azure-acs-events/<id>/<token>` |
| Sinch | `/notification/sms/sinch-status-callback/<id>/<token>` | `/notification/call/sinch-voice-callback` |
| SIP 語音閘道 | 不適用 | `/notification/call/sip-status-callback/<id>/<token>` |

For **AWS End User Messaging / SNS** and **Azure Communication Services**, OneUptime generates the delivery report secret (`<token>`) automatically when you save the provider (or you can set a custom **Delivery Report Secret** under **Advanced**). Open the saved provider's settings to copy the finished callback URL, or pass `webhookVerifyToken` (AWS) / `webhookSecret` (Azure) in `GLOBAL_SMS_PROVIDER_SECRETS_JSON`.

Admin Dashboard 會讀取伺服器自身供應商的這些報告。當一小時內有五則傳送到三個以上號碼的簡訊，在供應商接受後仍未送達時，它會顯示簡訊失敗，直到從同一號碼傳送的簡訊送達為止。無法接通的電話也以同樣方式計算。對於 Twilio，錯誤代碼也會列入判斷：請參閱[分別測試傳送和回呼](/docs/self-hosted/twilio-integration#4-分別測試傳送和回呼)。

## 後續步驟

:::cards
- [離線隔離網路簡訊與語音通話](/docs/self-hosted/air-gapped-sms-and-calls): 部署零網際網路存取的簡訊、呼叫器與本地 SIP 語音通話。
- [Twilio 整合](/docs/self-hosted/twilio-integration): 設定 Twilio 帳戶、語音與電話號碼。
- [簡訊與電話閘道](/docs/self-hosted/sms-and-call-gateway): 連接自訂 JSON webhook 閘道。
- [通知傳遞指標](/docs/self-hosted/notification-delivery-metrics): 依供應商監控傳遞延遲與成功率。
:::
