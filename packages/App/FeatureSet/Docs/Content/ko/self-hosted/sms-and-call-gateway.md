# SMS 및 통화 게이트웨이

OneUptime은 SMS와 통화를 Twilio 대신 직접 운영하는 게이트웨이를 통해 보낼 수 있습니다. 모든 메시지가 자체 SMS 및 음성 공급자를 거치거나, 네트워크를 떠나기 전에 메시지를 검사하는 시스템을 거쳐야 한다는 규정이 있을 때 사용하세요. OneUptime은 각 SMS와 통화를 서명된 JSON 요청으로 게이트웨이에 보내고, 게이트웨이가 이를 전달합니다.

:::cards
- [게이트웨이 설정하기](#게이트웨이-설정하기): URL 하나와 자동으로 만들어지는 서명 시크릿.
- [게이트웨이가 받는 내용](#게이트웨이가-받는-내용): SMS나 통화마다 서명된 JSON 요청 하나.
- [다른 언어로 하는 통화](#다른-언어로-하는-통화): 각 통화를, 받는 사람이 OneUptime을 사용하는 언어로 말합니다.
- [호출에 대응하기](#호출에-대응하기): 통화나 답장에서 인지, 에스컬레이션, 해결을 합니다.
- [전송과 재시도](#전송과-재시도): 게이트웨이가 다운되었을 때 일어나는 일.
:::

## 작동 방식

```mermaid title="자체 게이트웨이를 통한 SMS"
flowchart TB
    OneUptime["OneUptime"]
    Gateway["자체 게이트웨이"]
    Provider["자체 SMS 및 음성 공급자"]
    Phone["전화"]
    OneUptime -->|"서명된 JSON 요청"| Gateway
    Gateway --> Provider
    Provider --> Phone
```

게이트웨이는 서버 자체의 Twilio 계정을 거쳤을 모든 것에서 그 계정을 대신합니다. 온콜 호출, 알림, 인증 코드, 상태 페이지 구독자에게 보내는 SMS가 모두 해당됩니다. **프로젝트 설정 > 알림 > 알림 채널**의 **Twilio 구성** 카드에서 자체 Twilio 구성을 추가한 프로젝트는 계속 그 구성을 통해 보냅니다. 각 프로젝트의 SMS 및 통화 스위치와, 결제가 켜져 있는 곳에서는 잔액도 Twilio와 똑같이 확인됩니다.

## 게이트웨이 설정하기

:::steps
1. Admin Dashboard에서 **설정 > 통화 및 SMS**로 이동한 뒤 **SMS and Call Provider** 카드에서 **Edit Provider**를 클릭합니다.
2. **Your own gateway**를 선택하고 **Gateway URL**을 입력합니다. 게이트웨이는 프라이빗 네트워크에 있어도 됩니다.
3. 저장합니다. OneUptime이 서명 시크릿을 만들어 줍니다. 카드에서 복사해 게이트웨이에 넣으세요.
4. **게이트웨이 확인**을 클릭합니다. 게이트웨이는 2xx 상태로 응답하고 아무것도 보내지 않아야 합니다.
:::

시크릿을 바꾸려면 **추가 필드**에서 **서명 시크릿**을 비우고 저장합니다. 그러면 OneUptime이 새 시크릿을 만듭니다. Twilio로 돌아가려면 **Twilio**를 선택하고 저장합니다. **SMS 및 통화 공급자**에서 SMS와 통화에 각각 공급자를 선택해 두었다면 이 카드는 표시되지 않습니다. 그곳에서 각각 **Custom Webhook Gateway**를 선택하세요.

## 게이트웨이가 받는 내용

각 SMS와 통화는 JSON 본문과 다음 헤더가 포함된 `POST` 요청 하나입니다.

| 헤더 | 값 |
| --- | --- |
| `Content-Type` | `application/json` |
| `X-OneUptime-Event` | `sms`, `call` 또는 `test` |
| `X-OneUptime-Signature` | `sha256=` 뒤에 서명 시크릿을 키로 계산한 본문의 HMAC-SHA256이 16진수로 이어집니다 |
| `User-Agent` | `OneUptime-CallAndSmsGateway/1.0` |

```json title="An on-call page by SMS"
{
  "version": 1,
  "event": "sms",
  "id": "7c5b0d0e-3e5f-4d1a-9a4f-2b8e6c1d9f00",
  "sentAt": "2026-10-27T09:30:00.000Z",
  "to": "+15551234567",
  "message": "OneUptime: A new alert has been created. Alert #42: Database is down…",
  "isSensitive": false,
  "project": {
    "id": "0f6b8c3a-1d2e-4f5a-8b9c-0d1e2f3a4b5c",
    "name": "Production"
  },
  "actions": {
    "acknowledge": "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/acknowledge?token=…",
    "escalate": "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/escalate?token=…",
    "resolve": "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/resolve?token=…"
  },
  "inLanguage": null
}
```

| 필드 | 설명 |
| --- | --- |
| `version` | 이 형식에서는 항상 `1`입니다. 필드는 추가되기만 합니다. |
| `event` | `X-OneUptime-Event`와 같은 `sms`, `call` 또는 `test`입니다. |
| `id` | 이 메시지에 고유하며, 전달을 시도할 때마다 같습니다. 이미 보낸 메시지를 무시하는 데 사용하세요. |
| `sentAt` | OneUptime이 보낸 시각으로, ISO 8601 형식입니다. |
| `to` | E.164 형식의 전화번호입니다. 테스트에서는 `null`입니다. |
| `message` | SMS 또는 통화에서 말하는 내용입니다. SMS는 최대 1,600자, 통화 텍스트는 최대 16,384자입니다. 더 긴 텍스트는 잘리고, 나머지는 OneUptime에 있다는 안내로 끝납니다. |
| `isSensitive` | 인증 코드에서는 `true`입니다. 메시지와 `inLanguage`의 메시지를 자체 로그에 남기지 마세요. |
| `project` | 프로젝트의 `id`와 `name`이며, 프로젝트가 보낸 것이 아니면 `null`입니다. |
| `actions` | 온콜 호출에서는 호출에 대응하는 링크입니다. 그 외에는 `null`입니다. |
| `inLanguage` | OneUptime을 영어가 아닌 다른 언어로 사용하는 사람에게 거는 통화에서는 `language`(그 언어의 코드)와 `message`(통화가 그 언어로 말하는 내용)입니다. 그 외에는 `null`이며, SMS는 이미 그 사람의 언어로 되어 있으므로 모든 SMS에서도 `null`입니다. [다른 언어로 하는 통화](#다른-언어로-하는-통화)를 참고하세요. |
| `statusCallbackUrl` | **상태 콜백** 이 켜져 있는 동안 메시지가 어떻게 되었는지 게이트웨이가 알려 주는 곳. 그 밖에는 생략됩니다. [전송과 재시도](#전송과-재시도) 을 참조하세요. |

통화는 스크립트가 아니라 내용으로 전달됩니다. `message`는 통화에서 말할 내용이며, Twilio의 "인지하려면 1을 누르세요"는 포함되지 않습니다. 키 입력 등 원하는 방식으로 동작을 제공하고, 해당하는 링크를 호출하세요.

### 다른 언어로 하는 통화

OneUptime을 다른 언어로 사용하는 사람에게 거는 통화에는 말이 두 번 들어 있습니다. 모든 통화와 마찬가지로 영어로 `message`에, 그리고 그 사람의 언어로 `inLanguage`에 들어 있습니다. 음성은 게이트웨이가 고르므로, OneUptime은 게이트웨이가 어떤 언어를 말하는지 알 수 없습니다. 게이트웨이에 `inLanguage.language` 언어의 음성이 있으면 그 음성으로 `inLanguage.message`를 말하세요. 없으면 대신 `message`를 영어로 말하세요. 한 언어의 말을 다른 언어의 음성에 맡기지 마세요. 알아들을 수 없습니다. `message`만 읽는 게이트웨이는 전처럼 계속 작동하며 영어로 말합니다.

```json title="A call to someone who reads German"
{
  "event": "call",
  "message": "This is a call from OneUptime. Your verification code is 4  8  2  9  1  3. …",
  "isSensitive": true,
  "inLanguage": {
    "language": "de",
    "message": "Dies ist ein Anruf von OneUptime. Ihr Bestätigungscode lautet 4  8  2  9  1  3. …"
  }
}
```

언어 코드는 BCP 47 태그로, OneUptime이 작성된 언어 중 하나입니다. `de`, `fr`, `es`, `it`, `pt`, `nl`, `da`, `no`, `sv`, `ru`, `ja`, `ko`, `zh-CN`, `zh-TW`, `hi`, `fa`, `ar`입니다. `es`는 스페인의 스페인어, `pt`는 브라질의 포르투갈어, `no`는 노르웨이어 보크몰, `ar`은 현대 표준 아랍어이며, 두 중국어 코드는 모두 표준 중국어(만다린)로, 각각 간체자와 번체자로 씁니다. 페르시아어도 여기에 포함됩니다. Twilio에는 페르시아어 음성이 없으므로 Twilio를 거치면 페르시아어로 OneUptime을 사용하는 사람에게 거는 통화가 영어로 진행되지만, 게이트웨이에는 그런 음성이 있을 수 있습니다. 인증 코드는 숫자 사이에 공백 두 개를 넣어 한 자리씩 씁니다. 음성이 숫자를 하나의 수가 아니라 한 자리씩 천천히 읽게 하세요.

### 서명 확인하기

요청의 원본 본문을 파싱하기 전에 HMAC을 계산해 헤더와 비교합니다. 이 확인은 [사용자 지정 채널](/docs/self-hosted/custom-notification-channels#서명-확인하기)과 같으므로, 검증 함수 하나로 둘 다 처리할 수 있습니다.

```javascript title="Node.js"
const crypto = require("crypto");

function isFromOneUptime(rawBody, signatureHeader, secret) {
  const expected =
    "sha256=" + crypto.createHmac("sha256", secret).update(rawBody).digest("hex");
  const received = String(signatureHeader || "");

  return (
    received.length === expected.length &&
    crypto.timingSafeEqual(Buffer.from(received), Buffer.from(expected))
  );
}
```

## 호출에 대응하기

상대가 통화 중에 응답하거나 답장을 보내면, 게이트웨이는 `actions`의 해당 링크로 `POST` 요청을 보냅니다. 링크는 사용자 지정 채널의 링크와 똑같이 작동합니다. API 키가 필요 없고, 각 링크에는 그 호출에만 쓰이는 7일 동안 유효한 토큰이 들어 있으며, 동작은 호출을 받은 사람이 한 것으로 기록됩니다. 각 동작과 응답은 [호출에 대응하기](/docs/self-hosted/custom-notification-channels#호출에-대응하기)를 참고하세요.

```bash title="Acknowledge a page"
curl -X POST "https://oneuptime.example.com/api/custom-notification-channel/page/5f2c…/acknowledge?token=…"
```

## 전송과 재시도

게이트웨이가 10초 안에 2xx 상태로 응답하면 요청은 전달된 것으로 간주됩니다. 응답하지 않았거나 408, 429 또는 5xx 상태로 응답한 요청은 1초 후, 그리고 다시 4초 후에 재전송됩니다. 시도는 모두 세 번입니다. 그 밖의 4xx 상태에서는 재전송하지 않습니다.

SMS 또는 통화 로그와, 온콜 호출의 경우 그 사람의 온콜 로그에는 `Sent to the SMS and call gateway (HTTP 200).` 또는 전달되지 않은 이유가 기록되며, URL은 절대 기록되지 않습니다. SMS는 게이트웨이가 받아들이는 즉시 보낸 것으로 표시되고 발신 번호는 비워 둡니다. 휴대폰에 도착했는지 OneUptime이 보여 주게 하려면 공급자의 **추가 필드** 아래에서 **상태 콜백**을 켜세요(JSON 구성에서는 `enableStatusCallback`). 그러면 SMS나 통화에 `statusCallbackUrl`이 붙습니다. 게이트웨이는 결과를 알게 되면 그곳으로 `{"status": "delivered"}` 같은 JSON 본문의 `POST` 요청을 보내고, OneUptime이 자신의 요청에 서명하는 방식대로 서명 시크릿으로 `X-OneUptime-Signature`에 서명합니다. `status`는 SMS에서는 `delivered`, `undelivered`, `failed` 중 하나이고, 통화에서는 `completed`, `busy`, `no-answer`, `voicemail`, `failed` 중 하나이며, `statusMessage`로 이유를 알릴 수 있습니다.

## 테스트 요청

**게이트웨이 확인**은 `event`를 `test`로, `to`, `project`, `actions`, `inLanguage`를 `null`로 설정한 요청을 보냅니다. 2xx 상태로 응답하고 아무것도 보내지 마세요.

## 다음 단계

:::cards
- [사용자 지정 알림 채널](/docs/self-hosted/custom-notification-channels): 자체 앱을 통해 사람들을 호출합니다.
- [푸시 알림](/docs/self-hosted/push-notifications): 서버 전체에서 푸시를 끕니다.
- [Twilio 통합](/docs/self-hosted/twilio-integration): 대신 Twilio를 통해 보냅니다.
- [프라이빗 네트워크 접근](/docs/self-hosted/private-network-access): 서버가 자체 네트워크에서 접근할 수 있는 범위.
- [알림 전달 메트릭](/docs/self-hosted/notification-delivery-metrics): 게이트웨이가 수락하고 거부한 메시지를 셉니다.
:::
