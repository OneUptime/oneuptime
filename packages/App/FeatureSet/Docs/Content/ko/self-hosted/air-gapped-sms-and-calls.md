# 에어갭 환경 SMS 및 통화

아웃바운드 인터넷 연결이 전혀 없는 에어갭, 기밀 또는 제한된 프라이빗 네트워크 안에서 온콜 SMS, 호출기, 대화형 음성 통화로 경고를 보내세요. OneUptime에는 온프레미스 셀룰러 모뎀, 통신사 SMSC, 병원 호출기, 로컬 SIP PBX를 위한 네이티브 프로토콜이 내장되어 있습니다.

:::cards
- [아키텍처](#아키텍처): 클라우드 API 없이 오프라인 SMS와 음성 통화가 온콜 담당자에게 전달되는 방식.
- [하드웨어 SMS 게이트웨이](#하드웨어-sms-게이트웨이): SMSEagle 또는 Teltonika RUTOS 셀룰러 라우터를 통해 SMS와 통화를 보냅니다.
- [네이티브 SMPP v3.4](#네이티브-smpp-v34): TCP 또는 TLS로 내부 또는 통신사 SMSC에 직접 연결합니다.
- [네이티브 SNPP 호출기](#네이티브-snpp-호출기): RFC 1861 온프레미스 호출 단말기를 통해 담당자를 호출합니다.
- [오프라인 SIP Voice Gateway](#오프라인-sip-voice-gateway): Wazo Platform, Asterisk, FreePBX, Cisco CUCM 또는 Avaya를 통해 대화형 DTMF 통화를 겁니다.
:::

## 아키텍처

에어갭 네트워크에서 OneUptime은 오프라인 SMS 또는 호출기 전송 방식과 독립형 **SIP Voice Gateway** 컨테이너(`oneuptime/sip-voice-gateway`)를 결합합니다. 모든 네트워크 홉은 프라이빗 LAN 또는 VPC 내부에 머물며, 모든 음성 합성은 Piper ONNX 또는 eSpeak-NG로 로컬에서 실행됩니다.

```mermaid title="에어갭 환경 SMS 및 음성 경고"
flowchart TB
    App["OneUptime 앱"]
    Smpp["SMPP SMSC 또는<br/>SMSEagle 모뎀"]
    SipGw["SIP 음성 게이트웨이<br/>오프라인 Piper TTS"]
    Pbx["온프레미스 SIP PBX<br/>Asterisk 또는 CUCM"]
    Phone["온콜 전화<br/>SMS 및 음성"]
    App -->|"SMPP 또는 HTTP"| Smpp
    App -->|"서명된 HTTP"| SipGw
    SipGw -->|"SIP 및 G.711 RTP"| Pbx
    Smpp --> Phone
    Pbx --> Phone
```

## 하드웨어 SMS 게이트웨이

**HTTP 템플릿** 공급자를 사용하면 HTTP 또는 프라이빗 CA 기반 HTTPS를 통해 온프레미스 셀룰러 하드웨어 게이트웨이와 직접 통신할 수 있습니다.

- **SMSEagle**(NXS, MHD, LXS 어플라이언스): `SMSEagle` 프리셋을 선택하고 어플라이언스 URL(예: `https://10.0.0.25`)과 API 액세스 토큰을 입력합니다. SMS(`api/v2/messages/sms`)와 TTS/벨소리 음성 통화(`api/v2/calls/tts`)를 모두 지원합니다.
- **Teltonika RUTOS**(RUT241, RUT956, RUTX11 셀룰러 라우터): `Teltonika` 프리셋을 선택하고 라우터 주소와 라우터 자격 증명을 입력합니다.
- **사용자 지정 HTTP / REST 어플라이언스**: `{{to}}`, `{{message}}`, `{{from}}`, `{{acknowledgeUrl}}`, `{{escalateUrl}}`, `{{resolveUrl}}` 변수를 사용해 자체 URL, 헤더, 메서드, JSON 또는 폼 본문 템플릿을 정의할 수 있습니다.

내부 자체 서명 인증서의 경우 내부 CA 인증서를 **사용자 지정 CA 인증서**(`customCaPem`)에 붙여 넣으세요. 모든 요청은 OneUptime의 DNS 고정 프라이빗 HTTP 클라이언트를 통해 프라이빗 네트워크 내부에만 머뭅니다.

## 네이티브 SMPP v3.4

OneUptime의 SMPP v3.4 트랜시버 클라이언트를 사용해 내부 엔터프라이즈 SMSC, 프라이빗 LTE/5G 코어 또는 통신사 MPLS 바인드에 직접 연결하세요.

- 사용자 지정 내부 CA PEM 검증을 포함한 TCP 및 TLS를 지원합니다. `port`가 없으면 OneUptime은 TLS에서도 `2775`에 연결합니다. SMSC가 `2776` 같은 다른 포트에서 TLS를 받는다면 `port`를 설정하세요.
- GSM-7 및 UCS-2 유니코드 인코딩을 자동으로 협상하고 긴 경고 메시지를 멀티파트 UDH 연결 세그먼트로 분할합니다.
- `enquire_link` 킵얼라이브로 지속적인 풀링 바인드를 유지하고 실시간 `deliver_sm` 전달 영수증(DLR)을 파싱해 `SmsLog`와 온콜 타임라인을 업데이트합니다.

**Admin Dashboard > 설정 > 통화 및 SMS**에서 **SMPP**를 선택하고 `host`, `port`, `useTls`, `systemId`, `password`, `fromNumber`, 그리고 선택 사항인 `customCaPem`을 입력해 구성하세요.

## 네이티브 SNPP 호출기

온프레미스 호출 단말기(Spok, Amcom, PageGate)를 운영하는 병원, 제조 현장, 발전·유틸리티 시설에서는 **SMS 공급자** 카드에서 **SNPP(호출기)** 옵션을 선택하세요.

- TCP(포트 `444`) 또는 TLS에서 RFC 1861 Level 1/2(`PAGE`, `MESS`, `SEND`, `QUIT` 및 선택적 `LOGI` 인증과 `LEVE` 우선순위)를 구현합니다.
- 각 담당자의 알림 전화번호에 구성된 숫자 또는 영숫자 호출기 ID로 라우팅합니다.

## 오프라인 SIP Voice Gateway

독립형 **SIP Voice Gateway**(`rust/crates/ou-sip-gateway`)는 클라우드 TTS나 CPaaS 호출 없이 모든 온프레미스 SIP PBX(Wazo Platform, Asterisk, FreePBX, Cisco CUCM, Avaya Aura, 3CX, FreeSWITCH, Kamailio)를 완전한 대화형 OneUptime 음성 공급자로 바꿔 줍니다.

- **신호:** RFC 2617 MD5 및 RFC 7616 SHA-256 다이제스트 인증을 지원하는 UDP, TCP 또는 TLS 기반 RFC 3261 SIP.
- **미디어:** RFC 3550 8 kHz G.711 PCMU(`PT 0`) 및 PCMA(`PT 8`) RTP 스트리밍. 게이트웨이는 G.711만 사용하므로 PBX가 두 형식 중 하나를 제안해야 합니다. 둘 다 없는 통화는 거부하며, 제안된 형식은 로그에 남습니다.
- **벨 울림 시간:** 호출된 사람의 전화는 30초 동안 울립니다. 그동안 아무도 받지 않으면 게이트웨이가 벨을 멈추고 아무도 응답하지 않았다고 OneUptime에 알립니다.
- **대화형 DTMF:** RFC 4733 `telephone-event` 패킷과 인밴드 Goertzel 오디오 톤을 모두 감지하며 재생 중 즉시 인터럽트(바지인)를 지원합니다(`1` 인지, `2` 에스컬레이션, `3` 해결). 전화는 인시던트가 인지되었다거나 해결할 권한이 없다는 등 키를 누른 결과를 말한 뒤 끝납니다. 기능이 없는 키를 누르면 그렇다고 말하고 다시 묻습니다(최대 두 번). 아무도 키를 누르지 않으면 모든 내용을 한 번 더 말합니다.
- **오프라인 음성 합성:** `/voices`에 마운트된 로컬 Piper ONNX 신경망 음성 모델이 말하는 언어에는 그 모델을 사용하고, 그 밖의 모든 언어에는 내장된 eSpeak-NG를 사용합니다. 둘 다 상대방의 언어를 읽을 수 없으면 통화는 영어로 말합니다.
- **인증:** 모든 `/call`, `/test`, 액션 링크, 통화 상태 웹훅 요청은 HMAC-SHA256(`X-OneUptime-Signature`)으로 서명됩니다.

### SIP Voice Gateway 배포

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
> SIP PBX가 Kubernetes 클러스터 외부에서 실행되며 NAT 없이 직접 양방향 UDP RTP 미디어가 필요한 경우 `sipVoiceGateway.rtp.hostNetwork: true`로 설정하고 `sipVoiceGateway.sip.localIp`를 PBX에서 도달 가능한 노드 IP로 설정하세요.

> [!NOTE]
> 통화마다 오디오 범위의 포트 두 개를 사용하므로 기본 범위(10000~10200)로는 동시에 101건까지 통화할 수 있습니다. 더 많은 사람에게 한꺼번에 전화하면 다음 통화는 포트가 빌 때까지 최대 1분을 기다립니다. 그 뒤에는 비어 있는 다른 포트를 사용하며, 이 범위만 허용하는 방화벽이 있으면 통화에서 소리가 들리지 않을 수 있습니다. 범위를 넓히려면 `sipVoiceGateway.rtp.portMin`과 `sipVoiceGateway.rtp.portMax`를 설정하거나, `config.env`에서 `SIP_RTP_PORT_MIN`과 `SIP_RTP_PORT_MAX`를 설정하세요.

> [!IMPORTANT]
> 오디오 포트(10000~10200)에는 PBX만 접근하면 됩니다. 방화벽에서 PBX의 주소에만 이 포트를 열고, PBX가 전화기에서 소리를 직접 보내게 하는 경우(direct media)에는 전화기의 주소에도 여세요. 게이트웨이는 PBX가 통화마다 알려 준 주소에서 온 소리와 키 입력만 받습니다. 주소 변환(NAT)이 있으면 통화가 시작될 때 실제 주소를 한 번만 익힙니다. 그 밖의 것을 버릴 때는 통화마다 한 번 로그에 남깁니다. PBX가 소리를 암호화할 수 있다면 `config.env`에서 `SIP_SRTP_MODE=required`를 설정하거나 `sipVoiceGateway.sip.srtpMode: required`를 설정하세요.

### 오프라인 Piper 뉴럴 음성 설치

컨테이너 이미지에는 런타임 다운로드 없이 **Piper ONNX** 신경망 TTS 바이너리(`piper`)와 **eSpeak-NG**가 모두 포함되어 있어 오프라인 음성 통화가 즉시 작동합니다. eSpeak-NG에서 자연스러운 다국어 신경망 음성(예: 프랑스어 `fr_FR`, 독일어 `de_DE`, 영어 `en_US`)으로 전환하려면 쌍을 이루는 `.onnx`와 `.onnx.json` 파일을 `/voices`에 배치하세요.

1. 인터넷에 연결된 스테이징 호스트에서 음성 팩 쌍을 다운로드합니다(각 `.onnx` 모델에는 일치하는 `.onnx.json` 사이드카 파일이 필요합니다).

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

2. `./piper-voices`를 에어갭 환경으로 전송하여 `sipVoiceGateway.tts.voicesPvcName`이 참조하는 Kubernetes PersistentVolumeClaim에 넣습니다(또는 Docker Compose의 `sip-voice-gateway-voices` 볼륨에 복사합니다. 소형 음성 팩은 ConfigMap으로 마운트할 수도 있습니다).

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  tts:
    engine: auto # or "piper" to emit a diagnostic warning if models are missing
    voicesPvcName: oneuptime-piper-voices
```

3. 게이트웨이 컨테이너의 `GET /voices`가 `warning` 없이 `"activeEngine": "piper"`, `"piperBinaryAvailable": true`, `piperVoices`의 모델 목록 및 빈 `orphanedPiperVoices`를 반환하는지 확인합니다. OneUptime은 각 통화의 언어(예: `fr-FR`, `de-DE`, `en-US`)를 일치하는 음성 파일로 자동 라우팅합니다.

### 통화의 언어

OneUptime은 게이트웨이가 말할 내용을 전화를 받는 사람의 언어로 알려 주고, 영어로도 함께 알려 줍니다. 게이트웨이는 한 언어를 다른 언어의 음성으로 읽지 않습니다. 각 엔진이 말하는 OneUptime의 언어는 다음과 같습니다.

- **Piper**는 해당 언어의 음성을 설치하면 그 언어를 말합니다. 음성이 있는 언어는 Dansk, Deutsch, English, Español, فارسی, Français, हिन्दी, Italiano, 한국어, Nederlands, Norsk, Português, Русский, Svenska, 中文 (`zh_CN-huayan-medium`)입니다.
- **eSpeak-NG**에는 음성 파일이 필요 없습니다. 한자를 읽지 못하는 日本語를 제외하고 OneUptime의 모든 언어를 말합니다.
- **日本語**의 경우 통화는 영어로 말합니다. Piper용 일본어 음성이 있지만 이미지에 있는 것보다 새로운 Piper가 필요합니다.

음성 파일이 손상되었거나 디스크가 가득 찬 경우처럼 두 엔진 모두 말할 수 없으면 게이트웨이는 전화를 걸지 않습니다. 호출 로그에 이유가 기록되고 온콜 정책은 계속 진행됩니다. 음성이 다시 작동할 때까지 `GET /voices`는 `warning`에, `GET /healthz`는 `ttsWarning`에 이유를 표시합니다.

### SIP REGISTER 트렁크 등록

기본값(`SIP_REGISTER_ENABLED=false`)에서 SIP Voice Gateway는 정적 IP 피어 트렁크로 동작합니다. 활성 RFC 3261 `REGISTER` 바인딩을 요구하거나 NAT 뒤의 등록된 SIP 계정으로 수신 DID를 라우팅하는 **Wazo Platform**, **Asterisk / FreePBX**, **3CX**, **Cisco CUCM**, **FreeSWITCH** 등의 PBX에서는 트렁크 등록을 활성화하세요.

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

Docker Compose에서는 `config.env`에 `SIP_REGISTER_ENABLED=true`, `SIP_REGISTER_EXPIRES=300` 및 선택적으로 `SIP_AUTH_USERNAME`과 `SIP_PUBLIC_HOST`를 설정합니다. 실시간 등록 상태(`disabled`, `registering`, `registered`, `failed`), 만료 시각 및 성능 저하 여부는 `GET /healthz`와 `POST /test`에 표시되며 종료 시 게이트웨이가 `Expires: 0`으로 안전하게 등록을 해제합니다.

### OneUptime이 게이트웨이에 응답하지 않을 때

업그레이드 중처럼 OneUptime이 다시 시작되는 동안 게이트웨이는 30초 동안 다시 묻습니다. 발신자는 끊지 말고 기다리라는 안내를 듣고, OneUptime이 응답하는 즉시 연결됩니다.

그 시간 안에 응답하지 않으면 발신자는 통화를 연결할 수 없으니 나중에 다시 걸라는 안내를 듣습니다. 게이트웨이는 OneUptime이 다시 응답하면 최대 하루까지 그 통화를 보고하고, 정책의 소유자에게 부재중 전화를 알립니다. 그전에 게이트웨이 자체가 다시 시작되면 이 보고는 사라지며, 그때는 게이트웨이의 로그에만 그 통화가 남습니다.

중지되는 게이트웨이는 새 통화를 받지 않고, 진행 중인 통화는 최대 1분까지 이어지게 합니다. Docker Compose와 Helm 차트는 90초를 줍니다. Kubernetes에서는 `sipVoiceGateway.terminationGracePeriodSeconds`로 이 시간을 바꿉니다.

### 암호화된 음성 미디어 (SDES-SRTP)

SIP over TLS(`transport: tls`)와 함께 SIP Voice Gateway는 **RFC 3711 / RFC 4568 SDES-SRTP**(`AES_CM_128_HMAC_SHA1_80` 및 `AES_CM_128_HMAC_SHA1_32`)를 지원하여 발신 통화와 수신 B2BUA 브리지 모두에서 G.711 음성과 RFC 4733 DTMF 숫자를 종단 간 암호화합니다.

- `off`(기본값): 최대 하위 호환성을 위한 일반 `RTP/AVP`.
- `optional`: 기회적으로 SDES-SRTP를 제안하고 상대방이 SRTP를 지원하지 않으면 `RTP/AVP`로 폴백합니다.
- `required`: `RTP/SAVP`만 제안하며 암호화되지 않은 피어를 `488 Not Acceptable Here`로 거부합니다.

```yaml title="values.yaml"
sipVoiceGateway:
  enabled: true
  sip:
    pbxHost: "pbx.internal.gov"
    pbxPort: 5061
    transport: tls
    srtpMode: required
```

Docker Compose에서는 `config.env`에 `SIP_SRTP_MODE=required`(또는 `optional`)를 설정합니다. 인라인 `a=crypto` 마스터 키는 로그와 오류 메시지에서 자동으로 마스킹됩니다.

## OAuth2 및 토큰 교환 인증(HTTP 템플릿)

내부 SMS 또는 음성 게이트웨이가 오래 유지되는 고정 API 키를 허용하지 않으면(예: **Keycloak**, **Authentik** 또는 **Wazo `wazo-auth`** 뒤에 있는 게이트웨이) **HTTP 템플릿** 공급자의 **고급** 섹션을 펼치고 **토큰 인증**(`tokenAuthMode`)을 다음 중 하나로 설정하세요:

- **OAuth 2.0 클라이언트 자격 증명**(`oauth2-client-credentials`): `oauth2ClientId`와 암호화된 `oauth2ClientSecret`(선택적으로 `oauth2Scope` 포함)을 `tokenUrl`에서 `application/x-www-form-urlencoded` 또는 `application/json`으로 토큰과 교환합니다.
- **사용자 지정 로그인 엔드포인트**(`custom-login`): 직접 정한 JSON 또는 폼 내용(`tokenBodyTemplate`)이나 HTTP Basic 자격 증명을 `tokenUrl`로 보내고, 중첩된 어떤 JSON 경로에서든 세션 토큰을 꺼냅니다(`tokenResponseJsonPath`, 예: `data.token`).

토큰은 공급자 구성별로 캐시되고 만료 30초 전에 갱신됩니다. 경고가 한꺼번에 많이 와도 토큰 요청 하나를 함께 쓰며, SMS 또는 통화 엔드포인트가 HTTP `401`로 응답하면 캐시된 토큰을 자동으로 버리고 한 번 다시 시도합니다. 모든 토큰 요청은 `customCaPem`과 클러스터의 `ssl.trustedCaBundle`을 따르며, 클라이언트 비밀과 발급된 토큰은 모두 로그와 오류 메시지에서 제거됩니다.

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

## 다음 단계

:::cards
- [SMS 및 통화 공급자](/docs/self-hosted/sms-and-call-providers): 13개 클라우드 및 자체 호스팅 공급자와 조합 라우팅을 비교합니다.
- [에어갭 설치](/docs/installation/air-gapped): OneUptime 컨테이너 이미지를 오프라인 환경으로 번들링하고 미러링합니다.
- [프라이빗 네트워크 접근](/docs/self-hosted/private-network-access): 내부 엔드포인트를 위한 허용 목록과 사용자 지정 CA를 구성합니다.
- [SMS 및 통화 게이트웨이](/docs/self-hosted/sms-and-call-gateway): 필요 시 사용자 지정 JSON 웹훅 어댑터를 구축합니다.
:::
