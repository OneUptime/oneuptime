# 离线隔离网络短信与语音通话

在零出站互联网连接的离线隔离、涉密或受限私有网络中运行值班短信、寻呼机和交互式语音通话警报。OneUptime 内置适用于本地蜂窝调制解调器、电信 SMSC、医院寻呼机和本地 SIP PBX 的原生协议。

:::cards
- [架构](#架构): 离线短信和语音如何在不依赖云 API 的情况下送达值班响应者。
- [硬件短信网关](#硬件短信网关): 通过 SMSEagle 或 Teltonika RUTOS 蜂窝路由器发送短信和拨打电话。
- [原生 SMPP v3.4](#原生-smpp-v34): 通过 TCP 或 TLS 直接连接到内部或运营商 SMSC。
- [原生 SNPP 寻呼机](#原生-snpp-寻呼机): 通过 RFC 1861 本地寻呼终端呼叫响应者。
- [离线 SIP 语音网关](#离线-sip-语音网关): 通过 Wazo Platform、Asterisk、FreePBX、Cisco CUCM 或 Avaya 拨打交互式 DTMF 电话。
:::

## 架构

在离线隔离网络中，OneUptime 将离线短信或寻呼机传输与独立的 **SIP 语音网关** 容器（`oneuptime/sip-voice-gateway`）配对使用。每一跳网络流量都保留在您的私有局域网或 VPC 内，所有语音合成均在本地通过 Piper ONNX 或 eSpeak-NG 完成。

```mermaid title="离线隔离网络短信与语音警报"
flowchart TB
    App["OneUptime 应用"]
    Smpp["SMPP SMSC 或<br/>SMSEagle 调制解调器"]
    SipGw["SIP 语音网关<br/>离线 Piper TTS"]
    Pbx["本地 SIP PBX<br/>Asterisk 或 CUCM"]
    Phone["值班电话<br/>短信与语音"]
    App -->|"SMPP 或 HTTP"| Smpp
    App -->|"签名 HTTP"| SipGw
    SipGw -->|"SIP 与 G.711 RTP"| Pbx
    Smpp --> Phone
    Pbx --> Phone
```

## 硬件短信网关

使用 **HTTP 模板** 提供商，通过 HTTP 或私有 CA HTTPS 直接与本地蜂窝硬件网关通信：

- **SMSEagle**（NXS、MHD 和 LXS 设备）：选择 `SMSEagle` 预设，输入设备 URL（例如 `https://10.0.0.25`），并输入您的 API 访问令牌。同时支持短信（`api/v2/messages/sms`）和 TTS/响铃语音电话（`api/v2/calls/tts`）。
- **Teltonika RUTOS**（RUT241、RUT956、RUTX11 蜂窝路由器）：选择 `Teltonika` 预设，输入路由器地址，并提供路由器凭据。
- **自定义 HTTP / REST 设备**：使用变量 `{{to}}`、`{{message}}`、`{{from}}`、`{{acknowledgeUrl}}`、`{{escalateUrl}}` 和 `{{resolveUrl}}` 定义您自己的 URL、请求头、方法以及 JSON 或表单请求体模板。

对于内部自签名证书，请将内部 CA 证书粘贴到 **自定义 CA 证书**（`customCaPem`）中。所有请求都会通过 OneUptime 的 DNS 固定私有 HTTP 客户端留在您的私有网络内。

## 原生 SMPP v3.4

使用 OneUptime 的 SMPP v3.4 收发器客户端，直接连接到内部企业 SMSC、私有 LTE/5G 核心网或运营商 MPLS 绑定：

- 支持 TCP（默认端口 `2775`）和 TLS（默认端口 `2776`），并支持自定义内部 CA PEM 验证。
- 自动协商 GSM-7 和 UCS-2 Unicode 编码，并将长警报拆分为多段 UDH 拼接短信。
- 通过 `enquire_link` 保活维护持久化连接池绑定，并解析实时 `deliver_sm` 投递回执（DLR）以更新 `SmsLog` 和值班时间线。

在 **Admin Dashboard > 设置 > 通话和短信** 中选择 **SMPP**，并提供 `host`、`port`、`useTls`、`systemId`、`password`、`fromNumber` 以及可选的 `customCaPem` 完成配置。

## 原生 SNPP 寻呼机

对于运行本地寻呼终端（Spok、Amcom、PageGate）的医院、制造车间和公用事业电厂，请在 **SMS 提供商** 卡片下选择 **SNPP（寻呼机）**：

- 通过 TCP（端口 `444`）或 TLS 实现 RFC 1861 Level 1/2（`PAGE`、`MESS`、`SEND`、`QUIT`，以及可选的 `LOGI` 身份验证和 `LEVE` 优先级）。
- 路由至每位响应者通知电话号码上配置的数字或字母数字寻呼机 ID。

## 离线 SIP 语音网关

独立的 **SIP 语音网关**（`rust/crates/ou-sip-gateway`）可将任意本地 SIP PBX（Wazo Platform、Asterisk、FreePBX、Cisco CUCM、Avaya Aura、3CX、FreeSWITCH、Kamailio）转变为完全交互式的 OneUptime 语音提供商，无需任何云端 TTS 或 CPaaS 调用：

- **信令：** 基于 UDP、TCP 或 TLS 的 RFC 3261 SIP，支持 RFC 2617 MD5 和 RFC 7616 SHA-256 Digest 身份验证。
- **媒体：** RFC 3550 8 kHz G.711 PCMU（`PT 0`）和 PCMA（`PT 8`）RTP 媒体流。
- **响铃时间：** 被呼叫的人的电话会响铃 30 秒。如果这段时间内无人接听，网关会停止响铃，并告知 OneUptime 无人应答。
- **交互式 DTMF：** 同时捕获 RFC 4733 `telephone-event` 数据包与带内 Goertzel 音频按键音，并支持即时播放打断（`1` 确认、`2` 升级、`3` 解决）。
- **离线语音合成：** 当 `/voices` 挂载了本地 Piper ONNX 神经语音模型时优先使用该模型，否则自动回退至内置的 eSpeak-NG 多语言语音合成。
- **身份验证：** 所有 `/call`、`/test`、操作链接和通话状态 webhook 请求均使用 HMAC-SHA256（`X-OneUptime-Signature`）签名。

### 部署 SIP 语音网关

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
> 如果您的 SIP PBX 运行在 Kubernetes 集群外部，且需要不经过 NAT 的直接双向 UDP RTP 媒体流，请将 `sipVoiceGateway.rtp.hostNetwork: true`，并将 `sipVoiceGateway.sip.localIp` 设置为 PBX 可访问的节点 IP。

> [!NOTE]
> 每通电话占用音频端口范围中的两个端口，因此默认范围（10000 到 10200）可同时支持 101 通电话。同时呼叫更多人时，后面的电话最多等待一分钟以获得端口。之后它会使用任意其他空闲端口，而只放行该范围的防火墙可能会让通话没有声音。要扩大范围，请设置 `sipVoiceGateway.rtp.portMin` 和 `sipVoiceGateway.rtp.portMax`，或在 `config.env` 中设置 `SIP_RTP_PORT_MIN` 和 `SIP_RTP_PORT_MAX`。

> [!IMPORTANT]
> 只有您的 PBX 需要访问音频端口（10000 到 10200）。请在防火墙中只对 PBX 的地址放行这些端口；如果 PBX 让电话机直接发送声音（direct media），也请对电话机的地址放行。网关只接受来自 PBX 为该通话指定的地址的声音和按键。如果中间有地址转换（NAT），它会在通话开始时学习一次真实地址。当它丢弃其他内容时，会在日志中记录，每通电话一次。如果您的 PBX 能够加密声音，请在 `config.env` 中设置 `SIP_SRTP_MODE=required`，或设置 `sipVoiceGateway.sip.srtpMode: required`。

### 安装离线 Piper 神经语音

容器镜像内置了 **Piper ONNX** 神经 TTS 二进制文件（`piper`）和 **eSpeak-NG**，运行时零下载，语音通话开箱即用。如需从 eSpeak-NG 切换为自然的多语言神经语音（例如法语 `fr_FR`、德语 `de_DE` 或英语 `en_US`），请将成对的 `.onnx` 与 `.onnx.json` 文件放入 `/voices`：

1. 在联网的暂存主机上下载成对的语音包（每个 `.onnx` 模型都必须配有对应的 `.onnx.json` 元数据文件）：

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

2. 将 `./piper-voices` 传输至离线环境，并放入 `sipVoiceGateway.tts.voicesPvcName` 引用的 Kubernetes PersistentVolumeClaim 中（或复制到 Docker Compose 的 `sip-voice-gateway-voices` 卷中；较小的语音包也可通过 ConfigMap 挂载）：

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  tts:
    engine: auto # or "piper" to emit a diagnostic warning if models are missing
    voicesPvcName: oneuptime-piper-voices
```

3. 确认网关容器上的 `GET /voices` 返回 `"activeEngine": "piper"`、`"piperBinaryAvailable": true`、`piperVoices` 中的模型列表以及空的 `orphanedPiperVoices` 列表且没有 `warning`。OneUptime 会自动将每次通话的语言（如 `fr-FR`、`de-DE` 或 `en-US`）路由到匹配的语音文件。

### SIP REGISTER 中继注册

默认情况下（`SIP_REGISTER_ENABLED=false`），SIP Voice Gateway 以静态 IP 对等中继模式运行。对于需要主动 RFC 3261 `REGISTER` 绑定的 PBX（如 **Wazo Platform**、**Asterisk / FreePBX**、**3CX**、**Cisco CUCM** 或 **FreeSWITCH**，或在 NAT 后将呼入 DID 路由到已注册 SIP 账号的场景），可启用中继注册：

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

在 Docker Compose 中，请在 `config.env` 中设置 `SIP_REGISTER_ENABLED=true`、`SIP_REGISTER_EXPIRES=300`，并按需设置 `SIP_AUTH_USERNAME` 和 `SIP_PUBLIC_HOST`。实时注册状态（`disabled`、`registering`、`registered`、`failed`）、到期时间及降级状态会在 `GET /healthz` 和 `POST /test` 中报告，且网关在关闭时会发送 `Expires: 0` 进行优雅注销。

### When OneUptime Does Not Answer the Gateway

While OneUptime restarts, for example during an upgrade, the gateway asks it again for half a minute. The caller hears that they should hold the line, and is put through once OneUptime answers.

When it does not answer in that time, the caller hears that the call cannot be put through and that they should try again later. The gateway reports the call once OneUptime answers again, for up to a day, and the policy's owners are told of the missed call. A gateway that is itself restarted before that loses the report: only its log then names the call.

A gateway that is stopped takes no new calls and lets those in progress go on for up to a minute. Docker Compose and the Helm chart give it 90 seconds. In Kubernetes, `sipVoiceGateway.terminationGracePeriodSeconds` changes that time.

### 加密语音媒体（SDES-SRTP）

除基于 TLS 的 SIP（`transport: tls`）外，SIP Voice Gateway 还支持 **RFC 3711 / RFC 4568 SDES-SRTP**（`AES_CM_128_HMAC_SHA1_80` 与 `AES_CM_128_HMAC_SHA1_32`），可在呼出通话和呼入 B2BUA 桥接中对 G.711 语音音频和 RFC 4733 DTMF 按键进行端到端加密：

- `off`（默认）：明文 `RTP/AVP`，保持最佳向后兼容性。
- `optional`：按需协商 SDES-SRTP，如果对端不支持 SRTP 则自动回退至 `RTP/AVP`。
- `required`：仅提供 `RTP/SAVP`，并以 `488 Not Acceptable Here` 拒绝未加密的对端。

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "pbx.internal.gov"
    pbxPort: 5061
    transport: tls
    srtpMode: required
```

在 Docker Compose 中，请在 `config.env` 中设置 `SIP_SRTP_MODE=required`（或 `optional`）。内联 `a=crypto` 主密钥会自动从日志和错误消息中脱敏。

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

## 后续步骤

:::cards
- [短信和语音通话提供商](/docs/self-hosted/sms-and-call-providers): 比较全部 13 个云端和自托管提供商以及混合搭配路由。
- [离线（气隙）安装](/docs/installation/air-gapped): 将 OneUptime 容器镜像打包并镜像到离线环境中。
- [私有网络访问](/docs/self-hosted/private-network-access): 为内部端点配置允许列表和自定义 CA。
- [短信和电话网关](/docs/self-hosted/sms-and-call-gateway): 在需要时构建自定义 JSON webhook 适配器。
:::
