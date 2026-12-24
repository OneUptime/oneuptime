# Air-Gapped SMS and Calls

Run on-call SMS, pager, and interactive voice call alerting inside air-gapped, classified, or restricted private networks with zero outbound internet connectivity. OneUptime includes native protocols for on-premises cellular modems, telecom SMSCs, hospital pagers, and local SIP PBXs.

:::cards
- [Architecture](#architecture): How offline SMS and voice reach on-call responders without cloud APIs.
- [Hardware SMS gateways](#hardware-sms-gateways): Send SMS and calls via SMSEagle or Teltonika RUTOS cellular routers.
- [Native SMPP v3.4](#native-smpp-v34): Connect directly to an internal or carrier SMSC over TCP or TLS.
- [Native SNPP pagers](#native-snpp-pagers): Page responders over RFC 1861 on-premises paging terminals.
- [Offline SIP Voice Gateway](#offline-sip-voice-gateway): Place interactive DTMF calls over Wazo Platform, Asterisk, FreePBX, Cisco CUCM or Avaya.
:::

## Architecture

In an air-gapped network, OneUptime pairs an offline SMS or pager transport with the standalone **SIP Voice Gateway** container (`oneuptime/sip-voice-gateway`). Every network hop stays inside your private LAN or VPC, and all speech synthesis runs locally with Piper ONNX or eSpeak-NG.

```mermaid title="Air-gapped SMS and voice alerting"
flowchart TB
    App["OneUptime App"]
    Smpp["SMPP SMSC or<br/>SMSEagle Modem"]
    SipGw["SIP Voice Gateway<br/>Offline Piper TTS"]
    Pbx["On-Prem SIP PBX<br/>Asterisk or CUCM"]
    Phone["On-Call Phone<br/>SMS and Voice"]
    App -->|"SMPP or HTTP"| Smpp
    App -->|"Signed HTTP"| SipGw
    SipGw -->|"SIP and G.711 RTP"| Pbx
    Smpp --> Phone
    Pbx --> Phone
```

## Hardware SMS Gateways

Use the **HTTP Template** provider to talk directly to on-premises cellular hardware gateways over HTTP or private-CA HTTPS:

- **SMSEagle** (NXS, MHD, and LXS appliances): Select the `SMSEagle` preset, enter the appliance URL (such as `https://10.0.0.25`), and enter your API access token. Supports both SMS (`api/v2/messages/sms`) and TTS/ring voice calls (`api/v2/calls/tts`).
- **Teltonika RUTOS** (RUT241, RUT956, RUTX11 cellular routers): Select the `Teltonika` preset, enter the router address, and provide router credentials.
- **Custom HTTP / REST appliances**: Define your own URL, headers, method, and JSON or form body templates with variables `{{to}}`, `{{message}}`, `{{from}}`, `{{acknowledgeUrl}}`, `{{escalateUrl}}`, and `{{resolveUrl}}`.

For internal self-signed certificates, paste your internal CA certificate into **Custom CA Certificate** (`customCaPem`). All requests stay on your private network via OneUptime's DNS-pinned private HTTP client.

## Native SMPP v3.4

Connect directly to an internal enterprise SMSC, private LTE/5G core, or carrier MPLS bind using OneUptime's SMPP v3.4 transceiver client:

- Supports TCP and TLS, with custom internal CA PEM verification. Without a `port`, OneUptime connects to `2775`, with TLS too: set `port` when your SMSC takes TLS on another one, such as `2776`.
- Automatically negotiates GSM-7 and UCS-2 Unicode encoding and splits long alerts into multi-part UDH concatenated segments.
- Maintains persistent pooled binds with `enquire_link` keep-alives and parses real-time `deliver_sm` delivery receipts (DLRs) to update `SmsLog` and on-call timelines.

Configure in **Admin Dashboard > Settings > Call and SMS** by selecting **SMPP** and providing `host`, `port`, `useTls`, `systemId`, `password`, `fromNumber`, and optional `customCaPem`.

## Native SNPP Pagers

For hospitals, manufacturing floors, and utility plants operating on-premises paging terminals (Spok, Amcom, PageGate), select **SNPP (Pager)** under the **SMS Provider** card:

- Implements RFC 1861 Level 1/2 (`PAGE`, `MESS`, `SEND`, `QUIT`, plus optional `LOGI` authentication and `LEVE` priority) over TCP (port `444`) or TLS.
- Routes to numeric or alphanumeric pager IDs configured on each responder's notification phone number.

## Offline SIP Voice Gateway

The standalone **SIP Voice Gateway** (`rust/crates/ou-sip-gateway`) turns any on-premises SIP PBX (Wazo Platform, Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH, Kamailio) into a fully interactive OneUptime voice provider with zero cloud TTS or CPaaS calls:

- **Signaling:** RFC 3261 SIP over UDP, TCP, or TLS with RFC 2617 MD5 and RFC 7616 SHA-256 Digest authentication.
- **Media:** RFC 3550 8 kHz G.711 PCMU (`PT 0`) and PCMA (`PT 8`) RTP streaming. The gateway speaks G.711 alone, so your PBX has to offer one of the two. It refuses a call that has neither, and its log names the formats that were offered.
- **Ring time:** The phone of a person who is paged rings for 30 seconds. When nobody takes the call in that time, the gateway stops the ringing and tells OneUptime that nobody answered.
- **Interactive DTMF:** Captures both RFC 4733 `telephone-event` packets and in-band Goertzel audio tones with immediate playback barge-in (`1` Acknowledge, `2` Escalate, `3` Resolve). The call says what came of the key, such as that the incident is acknowledged or that you may not resolve it, and then ends. To a key that does nothing it says so and asks again, at most twice. When nobody presses a key, it says everything a second time.
- **Offline Speech Synthesis:** Uses local Piper ONNX neural voice models mounted at `/voices` for the languages they speak, and the built-in eSpeak-NG for every other language. When neither can read a person's language, the call speaks English.
- **Authentication:** All `/call`, `/test`, action link, and call-status webhook requests are signed with HMAC-SHA256 (`X-OneUptime-Signature`).

### Deploy the SIP Voice Gateway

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
> If your SIP PBX runs outside the Kubernetes cluster and requires direct bidirectional UDP RTP media without NAT, set `sipVoiceGateway.rtp.hostNetwork: true` and set `sipVoiceGateway.sip.localIp` to the node IP reachable by the PBX.

> [!NOTE]
> Each call uses two ports of the audio range, so the default range (10000 to 10200) is enough for 101 calls at the same time. When more people are called at once, the next call waits up to a minute for a port. After that it uses any other free port, and a firewall that lets only the range through can keep the call silent. To widen the range, set `sipVoiceGateway.rtp.portMin` and `sipVoiceGateway.rtp.portMax`, or `SIP_RTP_PORT_MIN` and `SIP_RTP_PORT_MAX` in `config.env`.

> [!IMPORTANT]
> Only your PBX needs to reach the audio ports (10000 to 10200). Let your firewall pass them for its address alone, and for the addresses of your phones if the PBX has them send their sound directly (direct media). The gateway takes sound and keys only from the address the PBX names for a call. Behind an address translation (NAT), it learns the real address once, at the start of the call. When it drops anything else, it says so in its log, once per call. If your PBX can encrypt the sound, set `SIP_SRTP_MODE=required` in `config.env`, or `sipVoiceGateway.sip.srtpMode: required`.

### Install Offline Piper Neural Voices

The container image bundles both the **Piper ONNX** neural TTS binary (`piper`) and **eSpeak-NG** with zero runtime downloads, so voice calls work offline out of the box. To switch from eSpeak-NG to natural multilingual neural voices (for example French `fr_FR`, German `de_DE`, or English `en_US`), stage paired `.onnx` and `.onnx.json` voice files into `/voices`:

1. Download the voice pack pairs on an internet-connected staging host (each `.onnx` model requires its matching `.onnx.json` sidecar):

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

2. Transfer `./piper-voices` across the air gap and populate a Kubernetes PersistentVolumeClaim referenced by `sipVoiceGateway.tts.voicesPvcName` (or copy the files into Docker Compose's `sip-voice-gateway-voices` volume; small voice packs can also be mounted via a ConfigMap):

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  tts:
    engine: auto # or "piper" to emit a diagnostic warning if models are missing
    voicesPvcName: oneuptime-piper-voices
```

3. Verify `GET /voices` on the gateway container reports `"activeEngine": "piper"`, `"piperBinaryAvailable": true`, your staged models in `piperVoices`, and an empty `orphanedPiperVoices` list with no `warning`. OneUptime automatically routes each call's language (such as `fr-FR`, `de-DE`, or `en-US`) to the matching voice file.

### Languages of a Call

OneUptime tells the gateway what to say in the language of the person it calls, and in English as well. The gateway never has one language read by another's voice. These are the languages of OneUptime that each engine speaks:

- **Piper** speaks a language once you have installed a voice for it. There are voices for Dansk, Deutsch, English, Español, فارسی, Français, हिन्दी, Italiano, 한국어, Nederlands, Norsk, Português, Русский, Svenska, 中文 (`zh_CN-huayan-medium`).
- **eSpeak-NG** needs no voice files. It speaks all of OneUptime's languages but 日本語, whose Kanji it does not read.
- For **日本語** the call speaks English. There are Japanese voices for Piper, but they need a newer Piper than the one in the image.

When neither engine can speak, for example because a voice file is damaged or the disk is full, the gateway does not call. The page's log says why, and the on-call policy goes on. `GET /voices` names the reason in `warning`, and `GET /healthz` in `ttsWarning`, until speech works again.

### SIP REGISTER Trunk Registration

By default (`SIP_REGISTER_ENABLED=false`), the SIP Voice Gateway operates as a static IP-peer trunk. For PBXs such as **Wazo Platform**, **Asterisk / FreePBX**, **3CX**, **Cisco CUCM**, or **FreeSWITCH** that require an active RFC 3261 `REGISTER` binding (or route inbound DIDs to a registered SIP account behind NAT), enable trunk registration:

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

For Docker Compose, set `SIP_REGISTER_ENABLED=true`, `SIP_REGISTER_EXPIRES=300`, and optionally `SIP_AUTH_USERNAME` and `SIP_PUBLIC_HOST` in `config.env`. Live registration state (`disabled`, `registering`, `registered`, `failed`), expiry timestamp, and degraded health are reported on `GET /healthz` and `POST /test`, and the gateway sends a graceful `Expires: 0` deregistration on shutdown.

### When OneUptime Does Not Answer the Gateway

While OneUptime restarts, for example during an upgrade, the gateway asks it again for half a minute. The caller hears that they should hold the line, and is put through once OneUptime answers.

When it does not answer in that time, the caller hears that the call cannot be put through and that they should try again later. The gateway reports the call once OneUptime answers again, for up to a day, and the policy's owners are told of the missed call. A gateway that is itself restarted before that loses the report: only its log then names the call.

A gateway that is stopped takes no new calls and lets those in progress go on for up to a minute. Docker Compose and the Helm chart give it 90 seconds. In Kubernetes, `sipVoiceGateway.terminationGracePeriodSeconds` changes that time.

### Encrypted Voice Media (SDES-SRTP)

Alongside SIP over TLS (`transport: tls`), the SIP Voice Gateway supports **RFC 3711 / RFC 4568 SDES-SRTP** (`AES_CM_128_HMAC_SHA1_80` and `AES_CM_128_HMAC_SHA1_32`) to encrypt G.711 voice audio and RFC 4733 DTMF digits end-to-end across both outbound calls and inbound B2BUA bridges:

- `off` (default): plain `RTP/AVP` for maximum backwards compatibility.
- `optional`: offers SDES-SRTP opportunistically and falls back to `RTP/AVP` if the peer does not support SRTP.
- `required`: offers `RTP/SAVP` only and rejects unencrypted peers with `488 Not Acceptable Here`.

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "pbx.internal.gov"
    pbxPort: 5061
    transport: tls
    srtpMode: required
```

For Docker Compose, set `SIP_SRTP_MODE=required` (or `optional`) in `config.env`. Inline `a=crypto` master keys are automatically redacted from logs and error messages.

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

## Next steps

:::cards
- [SMS and Call Providers](/docs/self-hosted/sms-and-call-providers): Compare all 13 cloud and self-hosted providers and mix-and-match routing.
- [Air-Gapped Installation](/docs/installation/air-gapped): Bundle and mirror OneUptime container images into an offline environment.
- [Private Network Access](/docs/self-hosted/private-network-access): Configure allowlists and custom CAs for internal endpoints.
- [SMS and Call Gateway](/docs/self-hosted/sms-and-call-gateway): Build a custom JSON webhook adapter when needed.
:::
