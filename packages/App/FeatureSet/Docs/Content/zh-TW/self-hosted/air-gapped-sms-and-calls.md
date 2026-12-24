# 離線隔離網路簡訊與語音通話

在零輸出網際網路連線的離線隔離、機密或受限私有網路中運作待命簡訊、呼叫器與互動式語音通話警示。OneUptime 內建適用於內部部署行動數據機、電信 SMSC、醫院呼叫器與本地 SIP PBX 的原生通訊協定。

:::cards
- [架構](#架構): 離線簡訊與語音如何在不依賴雲端 API 的情況下送達待命回應者。
- [硬體簡訊閘道](#硬體簡訊閘道): 透過 SMSEagle 或 Teltonika RUTOS 行動路由器傳送簡訊與撥打電話。
- [原生 SMPP v3.4](#原生-smpp-v34): 透過 TCP 或 TLS 直接連線至內部或電信業者 SMSC。
- [原生 SNPP 呼叫器](#原生-snpp-呼叫器): 透過 RFC 1861 內部部署呼叫終端機呼叫回應者。
- [離線 SIP 語音閘道](#離線-sip-語音閘道): 透過 Wazo Platform、Asterisk、FreePBX、Cisco CUCM 或 Avaya 撥打互動式 DTMF 電話。
:::

## 架構

在離線隔離網路中，OneUptime 將離線簡訊或呼叫器傳輸與獨立的 **SIP 語音閘道** 容器（`oneuptime/sip-voice-gateway`）搭配使用。每一段網路躍點都保留在您的私有區域網路或 VPC 內，所有語音合成皆在本地以 Piper ONNX 或 eSpeak-NG 執行。

```mermaid title="離線隔離網路簡訊與語音警示"
flowchart TB
    App["OneUptime 應用程式"]
    Smpp["SMPP SMSC 或<br/>SMSEagle 數據機"]
    SipGw["SIP 語音閘道<br/>離線 Piper TTS"]
    Pbx["內部部署 SIP PBX<br/>Asterisk 或 CUCM"]
    Phone["待命電話<br/>簡訊與語音"]
    App -->|"SMPP 或 HTTP"| Smpp
    App -->|"已簽署 HTTP"| SipGw
    SipGw -->|"SIP 與 G.711 RTP"| Pbx
    Smpp --> Phone
    Pbx --> Phone
```

## 硬體簡訊閘道

使用 **HTTP 範本** 供應商，透過 HTTP 或私有 CA HTTPS 直接與內部部署行動硬體閘道通訊：

- **SMSEagle**（NXS、MHD 與 LXS 設備）：選取 `SMSEagle` 預設集，輸入設備 URL（例如 `https://10.0.0.25`），並輸入您的 API 存取權杖。同時支援簡訊（`api/v2/messages/sms`）與 TTS/響鈴語音通話（`api/v2/calls/tts`）。
- **Teltonika RUTOS**（RUT241、RUT956、RUTX11 行動路由器）：選取 `Teltonika` 預設集，輸入路由器位址，並提供路由器認證資訊。
- **自訂 HTTP / REST 設備**：使用變數 `{{to}}`、`{{message}}`、`{{from}}`、`{{acknowledgeUrl}}`、`{{escalateUrl}}` 與 `{{resolveUrl}}` 定義您自己的 URL、標頭、方法以及 JSON 或表單本文範本。

對於內部自我簽署憑證，請將內部 CA 憑證貼到 **自訂 CA 憑證**（`customCaPem`）中。所有要求都會透過 OneUptime 具 DNS 鎖定的私有 HTTP 用戶端留在您的私有網路內。

## 原生 SMPP v3.4

使用 OneUptime 的 SMPP v3.4 收發器用戶端，直接連線至內部企業 SMSC、私有 LTE/5G 核心網或電信業者 MPLS 繫結：

- 支援 TCP（預設連接埠 `2775`）與 TLS（預設連接埠 `2776`），並支援自訂內部 CA PEM 驗證。
- 自動協商 GSM-7 與 UCS-2 Unicode 編碼，並將長警示分割為多段 UDH 串接簡訊。
- 透過 `enquire_link` 保持連線維持持續性集區繫結，並剖析即時 `deliver_sm` 傳遞回條（DLR）以更新 `SmsLog` 與待命時間軸。

在 **Admin Dashboard > 設定 > 通話和簡訊** 中選取 **SMPP**，並提供 `host`、`port`、`useTls`、`systemId`、`password`、`fromNumber` 及選用的 `customCaPem` 完成設定。

## 原生 SNPP 呼叫器

對於運作內部部署呼叫終端機（Spok、Amcom、PageGate）的醫院、製造工廠與公用事業電廠，請在 **SMS 提供者** 卡片下選取 **SNPP（呼叫器）**：

- 透過 TCP（連接埠 `444`）或 TLS 實作 RFC 1861 Level 1/2（`PAGE`、`MESS`、`SEND`、`QUIT`，以及選用的 `LOGI` 驗證與 `LEVE` 優先順序）。
- 路由至每位回應者通知電話號碼上設定的數字或英數字呼叫器 ID。

## 離線 SIP 語音閘道

獨立的 **SIP 語音閘道**（`rust/crates/ou-sip-gateway`）可將任何內部部署 SIP PBX（Wazo Platform、Asterisk、FreePBX、Cisco CUCM、Avaya Aura、3CX、FreeSWITCH、Kamailio）轉變為完全互動式的 OneUptime 語音供應商，不需任何雲端 TTS 或 CPaaS 呼叫：

- **訊號傳輸：** 基於 UDP、TCP 或 TLS 的 RFC 3261 SIP，支援 RFC 2617 MD5 與 RFC 7616 SHA-256 Digest 驗證。
- **媒體：** RFC 3550 8 kHz G.711 PCMU（`PT 0`）與 PCMA（`PT 8`）RTP 串流。
- **響鈴時間：** 被呼叫者的電話會響鈴 30 秒。如果這段時間內無人接聽，閘道會停止響鈴，並告知 OneUptime 無人應答。
- **互動式 DTMF：** 同時擷取 RFC 4733 `telephone-event` 封包與帶內 Goertzel 音訊按鍵音，並支援即時播放插話（`1` 確認、`2` 升級、`3` 解決）。
- **離線語音合成：** 若 `/voices` 掛載了本地 Piper ONNX 神經語音模型則優先使用，否則自動回退至內建的 eSpeak-NG 多語言合成。
- **驗證：** 所有 `/call`、`/test`、動作連結與通話狀態 webhook 要求均使用 HMAC-SHA256（`X-OneUptime-Signature`）簽署。

### 部署 SIP 語音閘道

:::tabs
@tab Docker Compose
```bash title="config.env"
COMPOSE_PROFILES=sip-voice-gateway

# SIP Voice Gateway container settings
SIP_VOICE_GATEWAY_SECRET=replace-with-random-hmac-secret
SIP_PBX_HOST=10.0.0.10
SIP_PBX_PORT=5060
SIP_TRANSPORT=udp
SIP_USERNAME=oneuptime-trunk
SIP_PASSWORD=replace-with-sip-password
SIP_FROM_NUMBER=+14155550100

# Route OneUptime voice calls to the sidecar
GLOBAL_CALL_PROVIDER=sip-voice-gateway
GLOBAL_CALL_PROVIDER_CONFIG_JSON='{"gatewayUrl":"http://sip-voice-gateway:3500","fromNumber":"+14155550100"}'
GLOBAL_CALL_PROVIDER_SECRETS_JSON='{"sharedSecret":"replace-with-random-hmac-secret"}'
```
@tab Kubernetes
```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  existingSecret:
    name: oneuptime-sip-gateway-secret
    gatewaySecretKey: gatewaySecret
    sipPasswordKey: sipPassword
  sip:
    pbxHost: "10.0.0.10"
    pbxPort: 5060
    transport: udp
    username: "oneuptime-trunk"
    fromNumber: "+14155550100"
  tts:
    engine: auto
    # Optional PVC containing offline Piper .onnx voice models mounted at /voices
    voicesPvcName: ""
  rtp:
    portMin: 10000
    portMax: 10200
    hostNetwork: false

callProvider:
  provider: "sip-voice-gateway"
  configJson: '{"gatewayUrl":"http://oneuptime-sip-voice-gateway:3500","fromNumber":"+14155550100"}'
  existingSecret:
    name: oneuptime-call-provider-secret
    secretsKey: secretsJson
```
:::

> [!TIP]
> 如果您的 SIP PBX 運作在 Kubernetes 叢集外部，且需要不經過 NAT 的直接雙向 UDP RTP 媒體，請設定 `sipVoiceGateway.rtp.hostNetwork: true`，並將 `sipVoiceGateway.sip.localIp` 設為 PBX 可存取的節點 IP。

> [!NOTE]
> 每通電話會占用音訊連接埠範圍中的兩個連接埠，因此預設範圍（10000 到 10200）可同時支援 101 通電話。同時撥打給更多人時，後面的電話最多會等候一分鐘以取得連接埠。之後它會使用任何其他可用的連接埠，而只放行該範圍的防火牆可能會讓通話沒有聲音。若要擴大範圍，請設定 `sipVoiceGateway.rtp.portMin` 和 `sipVoiceGateway.rtp.portMax`，或在 `config.env` 中設定 `SIP_RTP_PORT_MIN` 和 `SIP_RTP_PORT_MAX`。

> [!IMPORTANT]
> 只有您的 PBX 需要連到音訊連接埠（10000 到 10200）。請在防火牆中只對 PBX 的位址放行這些連接埠；如果 PBX 讓電話機直接傳送聲音（direct media），也請對電話機的位址放行。閘道只接受來自 PBX 為該通話指定之位址的聲音和按鍵。如果中間有位址轉譯（NAT），它會在通話開始時學習一次真實位址。當它捨棄其他內容時，會在記錄中註明，每通電話一次。如果您的 PBX 能夠加密聲音，請在 `config.env` 中設定 `SIP_SRTP_MODE=required`，或設定 `sipVoiceGateway.sip.srtpMode: required`。

### 安裝離線 Piper 神經語音

容器映像檔內建 **Piper ONNX** 神經 TTS 執行檔（`piper`）與 **eSpeak-NG**，執行期零下載，離線語音通話開箱即用。若要從 eSpeak-NG 切換為自然的多語系神經語音（例如法語 `fr_FR`、德語 `de_DE` 或英語 `en_US`），請將成對的 `.onnx` 與 `.onnx.json` 檔案放入 `/voices`：

1. 在可連線網際網路的暫存主機上下載成對的語音包（每個 `.onnx` 模型皆須搭配對應的 `.onnx.json` 中繼資料檔案）：

```bash title="Stage multilingual Piper voices"
mkdir -p ./piper-voices
# French (fr_FR), German (de_DE), and English (en_US) medium neural voices
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx.json
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx
curl -fsSLO --output-dir ./piper-voices https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx.json
```

2. 將 `./piper-voices` 傳輸至離線環境，並放入 `sipVoiceGateway.tts.voicesPvcName` 指定的 Kubernetes PersistentVolumeClaim（或複製到 Docker Compose 的 `sip-voice-gateway-voices` 磁碟區；較小的語音包亦可透過 ConfigMap 掛載）：

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  tts:
    engine: auto # or "piper" to emit a diagnostic warning if models are missing
    voicesPvcName: oneuptime-piper-voices
```

3. 確認閘道容器上的 `GET /voices` 回傳 `"activeEngine": "piper"`、`"piperBinaryAvailable": true`、`piperVoices` 中的模型清單以及空的 `orphanedPiperVoices` 清單且沒有 `warning`。OneUptime 會自動將每通電話的語言（例如 `fr-FR`、`de-DE` 或 `en-US`）路由至對應的語音檔案。

### SIP REGISTER 中繼註冊

預設情況下（`SIP_REGISTER_ENABLED=false`），SIP Voice Gateway 以靜態 IP 對等中繼模式運作。若您的 PBX（例如 **Wazo Platform**、**Asterisk / FreePBX**、**3CX**、**Cisco CUCM** 或 **FreeSWITCH**）需要主動 RFC 3261 `REGISTER` 繫結，或需將 NAT 後的撥入 DID 路由至已註冊的 SIP 帳號，請啟用中繼註冊：

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "wazo.internal.gov"
    pbxPort: 5061
    transport: tls
    username: "oneuptime-trunk"
    register:
      enabled: true
      expiresSeconds: 300
      authUsername: "oneuptime-trunk" # optional override when Auth ID differs from username
      contactHost: "" # optional public/NodePort IP for inbound DID routing
```

在 Docker Compose 中，請於 `config.env` 設定 `SIP_REGISTER_ENABLED=true`、`SIP_REGISTER_EXPIRES=300`，並視需要設定 `SIP_AUTH_USERNAME` 與 `SIP_PUBLIC_HOST`。即時註冊狀態（`disabled`、`registering`、`registered`、`failed`）、到期時間及降級健康狀態會顯示於 `GET /healthz` 與 `POST /test`，且閘道關閉時會傳送 `Expires: 0` 進行正常註銷。

### When OneUptime Does Not Answer the Gateway

While OneUptime restarts, for example during an upgrade, the gateway asks it again for half a minute. The caller hears that they should hold the line, and is put through once OneUptime answers.

When it does not answer in that time, the caller hears that the call cannot be put through and that they should try again later. The gateway reports the call once OneUptime answers again, for up to a day, and the policy's owners are told of the missed call. A gateway that is itself restarted before that loses the report: only its log then names the call.

A gateway that is stopped takes no new calls and lets those in progress go on for up to a minute. Docker Compose and the Helm chart give it 90 seconds. In Kubernetes, `sipVoiceGateway.terminationGracePeriodSeconds` changes that time.

### 加密語音媒體（SDES-SRTP）

除了透過 TLS 的 SIP（`transport: tls`）外，SIP Voice Gateway 亦支援 **RFC 3711 / RFC 4568 SDES-SRTP**（`AES_CM_128_HMAC_SHA1_80` 與 `AES_CM_128_HMAC_SHA1_32`），可在外撥通話與撥入 B2BUA 橋接中對 G.711 語音音訊及 RFC 4733 DTMF 按鍵進行端對端加密：

- `off`（預設）：明文 `RTP/AVP`，維持最大向後相容性。
- `optional`：優先協商 SDES-SRTP，若對端不支援 SRTP 則自動退回 `RTP/AVP`。
- `required`：僅提供 `RTP/SAVP`，並以 `488 Not Acceptable Here` 拒絕未加密的對端。

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "pbx.internal.gov"
    pbxPort: 5061
    transport: tls
    srtpMode: required
```

在 Docker Compose 中，請於 `config.env` 設定 `SIP_SRTP_MODE=required`（或 `optional`）。內嵌的 `a=crypto` 主金鑰會自動從日誌與錯誤訊息中遮罩移除。

## OAuth2 and Token-Exchange Authentication (HTTP Template)

When an internal SMS or voice gateway forbids static long-lived API keys (for example, gateways fronted by **Keycloak**, **Authentik**, or **Wazo `wazo-auth`**), expand the **Advanced** section of the **HTTP Template** provider and set **Token Authentication** (`tokenAuthMode`) to either:

- **OAuth 2.0 Client Credentials** (`oauth2-client-credentials`): exchanges `oauth2ClientId` and encrypted `oauth2ClientSecret` (with optional `oauth2Scope`) at `tokenUrl` via `application/x-www-form-urlencoded` or `application/json`.
- **Custom Sign-In Endpoint** (`custom-login`): posts a custom JSON or form payload (`tokenBodyTemplate`) or HTTP Basic credentials to `tokenUrl` and extracts the session token from any nested JSON path (`tokenResponseJsonPath`, e.g. `data.token`).

Tokens are cached per provider configuration with a 30-second proactive refresh buffer, concurrent alert bursts deduplicate into a single token request, and an HTTP `401` from the SMS/Call endpoint automatically invalidates the cached token and retries once. All token requests honor `customCaPem` and the cluster `ssl.trustedCaBundle`, and both client secrets and minted tokens are scrubbed from logs and error messages.

```json title="Keycloak OAuth 2.0 client_credentials example (providerConfig)"
{
  "url": "https://sms-api.internal.example.com/v1/messages",
  "tokenAuthMode": "oauth2-client-credentials",
  "tokenUrl": "https://keycloak.internal.example.com/realms/ops/protocol/openid-connect/token",
  "oauth2ClientId": "oneuptime-sms",
  "oauth2Scope": "sms:send",
  "tokenHeaderName": "Authorization",
  "tokenHeaderPrefix": "Bearer "
}
```

```json title="Wazo wazo-auth custom-login example (providerConfig)"
{
  "url": "https://wazo.internal.example.com/api/chatd/1.0/sms",
  "authUsername": "oneuptime-bot",
  "tokenAuthMode": "custom-login",
  "tokenUrl": "https://wazo.internal.example.com/api/auth/0.1/token",
  "tokenContentType": "application/json",
  "tokenBodyTemplate": "{\"backend\":\"wazo_user\",\"expiration\":3600}",
  "tokenResponseJsonPath": "data.token",
  "tokenExpiresInJsonPath": "data.expires_in",
  "tokenHeaderName": "X-Auth-Token",
  "tokenHeaderPrefix": ""
}
```

## 後續步驟

:::cards
- [簡訊與語音通話供應商](/docs/self-hosted/sms-and-call-providers): 比較全部 13 個雲端與自行託管供應商以及混搭路由。
- [離線（氣隙）安裝](/docs/installation/air-gapped): 將 OneUptime 容器映像封裝並鏡像至離線環境。
- [私有網路存取](/docs/self-hosted/private-network-access): 為內部端點設定允許清單與自訂 CA。
- [簡訊與電話閘道](/docs/self-hosted/sms-and-call-gateway): 需要時建置自訂 JSON webhook 介面卡。
:::
