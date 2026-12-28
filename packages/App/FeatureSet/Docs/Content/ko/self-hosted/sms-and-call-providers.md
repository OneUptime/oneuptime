# SMS 및 통화 공급자

OneUptime은 퍼블릭 클라우드 CPaaS 플랫폼, 하이퍼스케일러, 에어갭 온프레미스 인프라 전반에 걸쳐 13개의 네이티브 SMS 및 음성 통화 공급자를 지원합니다. 전역 서버 수준과 프로젝트별 수준 모두에서 SMS와 음성 통화에 서로 다른 공급자를 구성할 수 있습니다.

:::cards
- [지원되는 공급자](#지원되는-공급자): 채널, 대화형 DTMF, 수신 전화 정책, 에어갭 지원 여부를 비교합니다.
- [조합 라우팅](#조합-라우팅): 전역 또는 프로젝트별로 원하는 SMS 공급자와 음성 공급자를 자유롭게 조합합니다.
- [대시보드에서 구성](#대시보드에서-구성): 서버 기본값이나 프로젝트별 공급자 자격 증명을 설정합니다.
- [환경 변수 및 Helm 재정의](#환경-변수-및-helm-재정의): Docker Compose 또는 Helm으로 공급자 라우팅을 코드로 관리합니다.
- [에어갭 환경 SMS 및 통화](/docs/self-hosted/air-gapped-sms-and-calls): SMPP, SNPP, 셀룰러 모뎀 또는 SIP를 사용해 인터넷 연결 없이 경고를 보냅니다.
:::

## 조합 라우팅

SMS 전달과 음성 통화 전달은 모든 경고, 온콜 호출, 전화번호 인증, 상태 페이지 알림에서 서로 독립적으로 결정됩니다. 예를 들어 내부 SMPP SMSC나 Amazon SNS로 SMS를 보내면서, Telnyx, AWS End User Messaging 또는 오프라인 SIP Voice Gateway를 통해 대화형 음성 통화를 걸 수 있습니다.

```mermaid title="SMS 및 음성 공급자 독립 라우팅"
flowchart TB
    Alert["OneUptime 알림"]
    SmsPath["SMS 채널"]
    CallPath["음성 통화 채널"]
    SmsProv["SMS 공급자<br/>Twilio, AWS<br/>SMPP, SNPP"]
    CallProv["음성 공급자<br/>Twilio, Telnyx<br/>SIP 게이트웨이"]
    Alert --> SmsPath
    Alert --> CallPath
    SmsPath --> SmsProv
    CallPath --> CallProv
```

각 채널의 결정 순서는 다음과 같습니다.

1. **프로젝트 설정 > 알림 > 알림 채널**에서 해당 채널(**통화 및 SMS**, **SMS만** 또는 **통화만**)과 일치하도록 구성한 프로젝트 재정의.
2. 전역 환경 변수 재정의(`GLOBAL_SMS_PROVIDER` 또는 `GLOBAL_CALL_PROVIDER`).
3. **Admin Dashboard > 설정 > 통화 및 SMS**에 저장된 전역 서버 구성.

## 지원되는 공급자

| 공급자 | SMS | 음성 통화 | 대화형 DTMF | 수신 전화 | 에어갭 지원 |
| --- | --- | --- | --- | --- | --- |
| Twilio | 예 | 예 | 예 | 예 | 아니요 |
| AWS End User Messaging | 예 | 예 | 아니요 | 아니요 | GovCloud / VPC |
| Amazon SNS | 예 | 아니요 | 아니요 | 아니요 | GovCloud / VPC |
| Telnyx | 예 | 예 | 예 | 예 | 아니요 |
| Vonage | 예 | 예 | 예 | 예 | 아니요 |
| Plivo | 예 | 예 | 예 | 예 | 아니요 |
| Azure Communication Services | 예 | 예 | 예 | 아니요 | Azure Gov |
| Sinch | 예 | 예 | 예 | 아니요 | 리전별 EU/US/AU/BR/CA |
| HTTP 템플릿 (SMSEagle / Teltonika / 사용자 지정) | 예 | 예 | 사용자 지정 | 아니요 | 예 |
| 네이티브 SMPP v3.4 | 예 | 아니요 | 아니요 | 아니요 | 예 |
| 네이티브 SNPP (RFC 1861) | 예 | 아니요 | 아니요 | 아니요 | 예 |
| SIP Voice Gateway | 아니요 | 예 | 예 | 예 | 예 |
| 사용자 지정 SMS 및 통화 게이트웨이 | 예 | 예 | 액션 URL 경유 | 아니요 | 예 |

## 대시보드에서 구성

:::steps
### 전역 설정 열기
Admin Dashboard에서 **설정 > 통화 및 SMS**를 엽니다.

### SMS 공급자 선택
**SMS 공급자** 카드를 선택하고 원하는 공급자를 고른 뒤 연결 정보와 자격 증명을 입력하고 **저장**을 클릭합니다. 비밀 필드는 저장 시 암호화되며 API 응답에 절대 반환되지 않습니다.

### 음성 통화 공급자 선택
**통화 공급자** 카드를 선택해 같은 공급자나 다른 음성 공급자를 고르고 자격 증명을 입력한 뒤 **저장**을 클릭합니다.

### 전달 테스트
프로덕션 온콜 스케줄을 라우팅하기 전에 페이지의 **테스트 SMS 보내기**와 **테스트 전화 걸기**를 사용해 종단 간 전달을 확인합니다.
:::

### 프로젝트별 재정의

프로젝트는 같은 서버의 다른 프로젝트에 영향을 주지 않고 자체 SMS 또는 음성 공급자 자격 증명을 사용할 수 있습니다. **프로젝트 설정 > 알림 > 알림 채널**을 열고 공급자 구성을 추가한 뒤 **용도**를 **SMS만**, **통화만** 또는 **통화 및 SMS**로 지정하세요. 저장된 자격 증명은 입력할 때 지정한 주소로만 전송됩니다. 주소를 변경하면 다시 입력해야 합니다.

## 환경 변수 및 Helm 재정의

자격 증명을 PostgreSQL 대신 Secrets에 저장하는 GitOps, Terraform 또는 Kubernetes 배포에서는 `GLOBAL_SMS_PROVIDER`와 `GLOBAL_CALL_PROVIDER`를 독립적으로 설정합니다. 둘 중 하나가 설정되어 있는 동안 Admin Dashboard에는 그 변수가 지정한 공급자와 설정에 잘못된 점이 있으면 그 내용이 표시됩니다. 그곳에서는 변경할 수 없습니다. 변수를 변경하고 OneUptime을 다시 시작하세요.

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

유효한 `GLOBAL_SMS_PROVIDER` 값: `twilio`, `gateway`, `http-template`, `smpp`, `snpp`, `aws-end-user-messaging`, `aws-sns`, `telnyx`, `vonage`, `plivo`, `azure-acs`, `sinch`.

유효한 `GLOBAL_CALL_PROVIDER` 값: `twilio`, `gateway`, `http-template`, `aws-end-user-messaging`, `telnyx`, `vonage`, `plivo`, `azure-acs`, `sinch`, `sip-voice-gateway`.

> [!NOTE]
> Helm 차트에서는 인라인으로 지정한 `smsProvider.secretsJson` 및 `callProvider.secretsJson` 값이 일반 Pod 환경 변수가 아니라 `<release>-integrations` Secret에 저장되어 `secretKeyRef`로 주입됩니다. 프로덕션 클러스터에서는 `existingSecret.name`을 통해 외부에서 관리되는 Secret을 전달하세요.

### OAuth 2.0 and Token-Exchange Authentication for HTTP Templates

For sovereign or regulated REST SMS and voice gateways that require short-lived tokens (such as **Keycloak** OAuth 2.0 `client_credentials` or **Wazo `wazo-auth`** login tokens), configure `tokenAuthMode` (`oauth2-client-credentials` or `custom-login`), `tokenUrl`, `oauth2ClientId` / `oauth2ClientSecret`, `tokenResponseJsonPath`, and `tokenHeaderName` under **Advanced** on the **HTTP Template** provider. See [Air-Gapped SMS and Voice Calls](/docs/self-hosted/air-gapped-sms-and-calls#oauth2-and-token-exchange-authentication-http-template) for complete JSON examples.

## 전달 콜백

클라우드 및 로컬 공급자는 서명된 웹훅 엔드포인트를 통해 비동기 전달 상태와 대화형 키패드 입력을 OneUptime에 보고합니다.

| 공급자 | SMS 콜백 경로 | 음성 콜백 경로 |
| --- | --- | --- |
| Twilio | `/notification/sms/status-callback/<id>/<token>` | `/notification/call/status-callback/<id>/<token>` |
| AWS End User Messaging / SNS | `/notification/sms/aws-status-callback/<token>` | Event Destination으로 구성 |
| Telnyx | `/notification/sms/telnyx-status-callback/<id>/<token>` | `/notification/call/telnyx-status-callback/<id>/<token>` |
| Vonage | `/notification/sms/vonage-status-callback/<id>/<token>` | `/notification/call/vonage-status-callback/<id>/<token>` |
| Plivo | `/notification/sms/plivo-status-callback/<id>/<token>` | `/notification/call/plivo-status-callback/<id>/<token>` |
| Azure Communication Services | `/notification/sms/azure-acs-events/<token>` | `/notification/call/azure-acs-events/<id>/<token>` |
| Sinch | `/notification/sms/sinch-status-callback/<id>/<token>` | `/notification/call/sinch-voice-callback` |
| SIP Voice Gateway | 해당 없음 | `/notification/call/sip-status-callback/<id>/<token>` |

For **AWS End User Messaging / SNS** and **Azure Communication Services**, OneUptime generates the delivery report secret (`<token>`) automatically when you save the provider (or you can set a custom **Delivery Report Secret** under **Advanced**). Open the saved provider's settings to copy the finished callback URL, or pass `webhookVerifyToken` (AWS) / `webhookSecret` (Azure) in `GLOBAL_SMS_PROVIDER_SECRETS_JSON`.

Admin Dashboard는 서버 자체 공급자에 대해 이 보고를 읽습니다. 공급자가 수락했는데도 한 시간 안에 세 개 이상의 번호로 보낸 SMS 5개가 전달되지 않으면, 같은 번호에서 보낸 SMS가 전달될 때까지 SMS가 실패한다고 표시합니다. 연결되지 못한 통화도 같은 방식으로 셉니다. Twilio에서는 오류 코드도 따집니다. [전달과 콜백을 별도로 테스트](/docs/self-hosted/twilio-integration#4-전달과-콜백을-별도로-테스트)를 참조하세요.

## 다음 단계

:::cards
- [에어갭 환경 SMS 및 통화](/docs/self-hosted/air-gapped-sms-and-calls): 인터넷 없이 SMS, 호출기, 로컬 SIP 음성 통화를 배포합니다.
- [Twilio 통합](/docs/self-hosted/twilio-integration): Twilio 계정, 음성, 전화번호를 구성합니다.
- [SMS 및 통화 게이트웨이](/docs/self-hosted/sms-and-call-gateway): 사용자 지정 JSON 웹훅 게이트웨이를 연결합니다.
- [알림 전달 메트릭](/docs/self-hosted/notification-delivery-metrics): 공급자별 전달 지연 시간과 성공률을 모니터링합니다.
:::
