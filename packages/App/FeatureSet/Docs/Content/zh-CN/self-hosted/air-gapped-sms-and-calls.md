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

- 支持 TCP 和 TLS，并支持自定义内部 CA PEM 验证。没有 `port` 时，OneUptime 连接到 `2775`，使用 TLS 时也一样：如果您的 SMSC 在其他端口（例如 `2776`）上接受 TLS，请设置 `port`。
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
- **媒体：** RFC 3550 8 kHz G.711 PCMU（`PT 0`）和 PCMA（`PT 8`）RTP 媒体流。网关只支持 G.711，因此您的 PBX 必须提供这两种格式之一。两种都没有的呼叫会被拒绝，网关日志会列出对方提供的格式。
- **响铃时间：** 被呼叫的人的电话会响铃 30 秒。如果这段时间内无人接听，网关会停止响铃，并告知 OneUptime 无人应答。
- **交互式 DTMF：** 同时捕获 RFC 4733 `telephone-event` 数据包与带内 Goertzel 音频按键音，并支持即时播放打断（`1` 确认、`2` 升级、`3` 解决）。电话会说明按键的结果，例如事件已确认，或你无权解决它，然后结束。如果按键没有作用，电话会说明这一点并再次询问，最多两次。如果没有人按键，它会把全部内容再说一遍。
- **离线语音合成：** 对于 `/voices` 中挂载的本地 Piper ONNX 神经语音模型所支持的语言，使用这些模型；其他语言使用内置的 eSpeak-NG。如果两者都无法朗读对方的语言，则通话使用英语。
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

### 通话的语言

OneUptime 会用被呼叫者的语言告诉网关要说的内容，同时也附上英语。网关绝不会用一种语言的语音朗读另一种语言。各引擎支持的 OneUptime 语言如下：

- **Piper** 在您为某种语言安装语音后即可说该语言。提供语音的语言有：Dansk, Deutsch, English, Español, فارسی, Français, हिन्दी, Italiano, 한국어, Nederlands, Norsk, Português, Русский, Svenska, 中文 (`zh_CN-huayan-medium`)。
- **eSpeak-NG** 不需要语音文件。它支持 OneUptime 的所有语言，日本語除外，因为它不会读其中的汉字。
- 对于**日本語**，通话使用英语。Piper 有日语语音，但需要比镜像中更新的 Piper。

如果两个引擎都无法说话，例如语音文件损坏或磁盘已满，网关就不会拨打电话。呼叫日志会说明原因，值班策略会继续执行。在语音恢复之前，`GET /voices` 在 `warning` 中给出原因，`GET /healthz` 在 `ttsWarning` 中给出原因。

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

### 当 OneUptime 没有响应网关时

在 OneUptime 重新启动期间（例如升级时），网关会在半分钟内反复向它询问。来电者会听到请勿挂机的提示，OneUptime 一响应就会接通。

如果它在这段时间内没有响应，来电者会听到电话无法接通、请稍后再试的提示。OneUptime 恢复响应后，网关会上报该来电，最长可在一天内上报，策略的所有者会得知这通未接来电。在此之前自身被重新启动的网关会丢失这条上报：这时只有它的日志中有该来电的记录。

正在停止的网关不再接受新来电，并让进行中的通话最多再持续一分钟。Docker Compose 和 Helm chart 给它 90 秒。在 Kubernetes 中，`sipVoiceGateway.terminationGracePeriodSeconds` 可更改这段时间。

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

## OAuth2 和令牌交换身份验证（HTTP 模板）

如果内部短信或语音网关不允许使用长期有效的静态 API 密钥（例如位于 **Keycloak**、**Authentik** 或 **Wazo `wazo-auth`** 之后的网关），请展开 **HTTP 模板** 提供商的 **高级** 部分，并将 **令牌身份验证**（`tokenAuthMode`）设置为以下之一：

- **OAuth 2.0 客户端凭据**（`oauth2-client-credentials`）：通过 `application/x-www-form-urlencoded` 或 `application/json`，在 `tokenUrl` 用 `oauth2ClientId` 和加密的 `oauth2ClientSecret`（可选 `oauth2Scope`）换取令牌。
- **自定义登录端点**（`custom-login`）：将自定义的 JSON 或表单内容（`tokenBodyTemplate`）或 HTTP Basic 凭据发送到 `tokenUrl`，并从任意嵌套的 JSON 路径（`tokenResponseJsonPath`，例如 `data.token`）中提取会话令牌。

令牌按提供商配置缓存，并在过期前 30 秒刷新。大量警报同时到来时，它们共用一次令牌请求；如果短信或呼叫端点返回 HTTP `401`，缓存的令牌会自动作废并重试一次。所有令牌请求都遵循 `customCaPem` 和集群的 `ssl.trustedCaBundle`，客户端密钥和已签发的令牌都会从日志和错误消息中清除。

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
