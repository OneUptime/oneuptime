# Twilio 통합

자체 호스팅 OneUptime은 자신의 Twilio 계정을 통해 SMS와 음성 경고를 보내며, 요금은 Twilio에 직접 냅니다. Twilio 자격 증명은 OneUptime 대시보드에 프로젝트 하나용 또는 설치 전체용으로 저장합니다. 코드로 배포하는 설치에서는 대신 환경 변수로 설치 전체의 계정을 설정할 수 있으며, Helm 차트와 Docker Compose가 이를 전달합니다. [환경 변수로 설치 전체의 계정 설정하기](#환경-변수로-설치-전체의-계정-설정하기)를 참고하세요.

> [!NOTE]
> 예전 마이그레이션이 `TWILIO_ACCOUNT_SID`, `TWILIO_AUTH_TOKEN`, `TWILIO_PHONE_NUMBER`를 한 번 가져왔습니다. 이 변수들을 바꿔도 기존 설치의 자격 증명은 업데이트되지 않습니다. 아래의 `GLOBAL_TWILIO_` 변수는 업데이트합니다.

:::cards
- [Twilio 계정 준비](#1-twilio-계정-준비): 자격 증명, 전화번호, 계정의 제한.
- [자격 증명 저장](#2-oneuptime에-자격-증명-저장): 프로젝트 하나 또는 설치 전체에 저장합니다.
- [네트워크 액세스 설정](#3-네트워크-액세스-설정): Twilio가 언제 서버의 어디에 도달해야 하는지.
- [전화번호 인증](#5-팀원의-전화번호-인증): 팀원의 번호를 인증하는 방식.
:::

## 1. Twilio 계정 준비

:::steps
### 자격 증명 복사하기

[Twilio Console](https://console.twilio.com/)을 열고 **Account SID**와 **Auth Token**을 복사합니다.

### 전화번호 받기

필요한 SMS 및/또는 음성 기능이 있는 Twilio 전화번호를 받습니다. 각 번호로 할 수 있는 일은 Twilio Console에 표시됩니다. 발신 번호와 수신 번호에는 국가 코드를 포함한 E.164 형식을 사용하세요. 한 번호로 둘 다 할 수 없는 곳에서는 통화용과 SMS용 번호를 하나씩 받으세요. [통화와 SMS에 별도 번호 사용](#통화와-sms에-별도-번호-사용)을 참고하세요.

### 계정 제한 확인하기

계정 잔액, 목적지 국가 권한, 적용되는 발신자 등록 요구 사항을 확인합니다. 체험 계정에는 수신자, 지역 등의 제한이 있어 실제 OneUptime 경고가 동작하지 않을 수 있습니다. 테스트하기 전에 [Twilio의 계정 및 체험판 문서](https://www.twilio.com/docs/usage/tutorials/how-to-use-your-free-trial-account)를 확인하세요. 프로덕션에서는 업그레이드한 계정을 사용합니다.
:::

## 2. OneUptime에 자격 증명 저장

자격 증명은 프로젝트 하나에 저장하거나, 설치 전체에 한 번 저장합니다.

| | 프로젝트 구성 | 설치 전체 구성 |
| --- | --- | --- |
| 위치 | **프로젝트 설정 > 알림 > 알림 채널**의 **추가 설정**에 있는 **Twilio 구성** 카드 | **Admin Dashboard > 설정 > 통화 및 SMS** |
| 설정할 수 있는 사람 | **프로젝트 소유자**, **프로젝트 관리자**, 또는 사용자 지정 역할의 **Create Call and SMS** | 마스터 관리자 |
| Auth Token을 읽을 수 있는 사람 | **프로젝트 소유자**, **프로젝트 관리자**, 또는 사용자 지정 역할의 **Read Call and SMS**. 구성을 볼 수 있는 다른 사람은 나머지 부분을 보고, 토큰은 암호화되어 저장됩니다 | 마스터 관리자 |
| 사용처 | SMS의 프로젝트 기본값인 동안 프로젝트 구성원에게 보내는 SMS, 통화의 프로젝트 기본값인 동안 그들에게 거는 통화, 이 구성이 할당된 상태 페이지, 이 구성을 쓰는 수신 전화 정책 | 해당 기본 구성이 없는 모든 프로젝트의 구성원에게 보내는 SMS와 통화 |

프로젝트 구성을 추가하려면:

:::steps
1. **프로젝트 설정 > 알림 > 알림 채널**로 이동해 **추가 설정**을 엽니다.
2. **Twilio 구성**에서 **Twilio 구성 만들기**를 선택합니다.
3. 이름을 입력하고 **이 계정의 용도**에서 계정이 보내는 것을 **통화 및 SMS**, **SMS만**, **통화만** 중에서 고릅니다. 그런 다음 **Twilio 계정 SID**, **Twilio 인증 토큰**, 그리고 고른 용도에 필요한 번호를 입력합니다. 통화에는 **Twilio 기본 전화번호**, **SMS만**에는 **Twilio SMS 전화번호**를 입력합니다. **추가 필드**에서 필요하면 다른 국가용 **Twilio 보조 전화번호**를 쉼표로 구분해 입력하고, 사용하는 번호로 SMS를 보낼 수 없다면 **Twilio SMS 전화번호**를 입력합니다.
4. **프로젝트 기본값으로 설정**은 프로젝트의 첫 번째 구성에서 켜져 있으므로, 온콜 알림을 포함해 프로젝트 구성원에게 가는 SMS와 통화가 저장하는 즉시 이 구성을 거칩니다. 이 계정을 상태 페이지나 수신 전화에만 쓴다면 끄세요. 그다음 구성은 스위치가 꺼진 상태로 시작합니다. 해당 메시지를 그 구성으로 옮기려면 스위치를 켜거나, 구성 행 메뉴에서 **프로젝트 기본값으로 설정**을 선택하세요. `isProjectDefault`를 생략한 API 요청도 같은 방식으로 처리됩니다. SMS만 또는 통화만 맡게 될 구성이라면 메뉴에 어느 쪽인지 표시됩니다: **SMS의 프로젝트 기본값으로 설정** 또는 **통화의 프로젝트 기본값으로 설정**.
5. 저장합니다. 프로젝트에는 SMS 기본값과 통화 기본값이 하나씩 있으므로 **SMS만**으로 설정한 구성과 **통화만**으로 설정한 구성이 모두 기본값이 될 수 있습니다. [SMS 전용 또는 통화 전용 계정](#sms-전용-또는-통화-전용-계정)을 참고하세요. 상태 페이지는 각 상태 페이지에 명시적으로 할당된 구성을 사용합니다.

> [!IMPORTANT]
> **SMS**와 **음성 전화**는 모든 프로젝트에서 처음에는 꺼져 있으며, 켜지기 전까지 프로젝트의 누구도 전화번호를 추가할 수 없습니다. 같은 페이지의 **알림 채널** 카드에서 이를 켤 수 있는 사람은 프로젝트 소유자, **결제 관리자**, 또는 **Manage Billing** 권한이 있는 사람입니다.
:::

설치 전체의 기본값을 쓰려면, 관리자가 대신 **Admin Dashboard > 설정 > 통화 및 SMS**를 열어 계정이 보내는 것을 고르고, Twilio 자격 증명과 전화번호를 편집하고 저장합니다. 구성원 알림은 프로젝트에 기본값이 없을 때 이 전역 구성을 사용합니다. Auth Token은 기밀로 유지하세요.

### 환경 변수로 설치 전체의 계정 설정하기

새 설치는 손으로 설정할 것 없이 SMS와 통화가 동작하는 상태로 시작할 수 있습니다. Terraform이나 OneUptime을 배포하는 도구에서 환경 변수로 설치 전체의 계정을 설정하세요. `GLOBAL_TWILIO_ACCOUNT_SID`가 설정되면 계정은 변수가 설명하는 계정이 됩니다. **Admin Dashboard > 설정 > 통화 및 SMS**에 저장된 계정은 사용되지 않으며, 그 페이지는 이 계정을 읽기 전용으로, 각 필드를 설정하는 변수와 함께 보여 줍니다. 대신 Admin Dashboard에서 계정을 설정하려면 `GLOBAL_TWILIO_ACCOUNT_SID`를 비워 두세요. 프로젝트 구성에는 영향이 없습니다.

| 변수 | Helm 값 | 담는 내용 |
| --- | --- | --- |
| `GLOBAL_TWILIO_ACCOUNT_SID` | `twilio.accountSid` | Account SID. 이 값을 설정해야 OneUptime이 다른 변수를 읽습니다 |
| `GLOBAL_TWILIO_AUTH_TOKEN` | `twilio.authToken` 또는 `twilio.existingSecret.name`에 지정한 Secret | Auth Token |
| `GLOBAL_TWILIO_USED_FOR` | `twilio.usedFor` | `calls-and-sms`(비어 있을 때도 동일), `sms-only` 또는 `calls-only` |
| `GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER` | `twilio.primaryPhoneNumber` | 통화가 발신되는 번호로, 국가 코드를 포함합니다. `sms-only`에는 필요 없습니다 |
| `GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS` | `twilio.secondaryPhoneNumbers` | 선택 사항이며 쉼표로 구분합니다. 해당 국가의 수신자에게 기본 번호 대신 쓰이는 번호입니다 |
| `GLOBAL_TWILIO_SMS_PHONE_NUMBERS` | `twilio.smsPhoneNumbers` | 모든 SMS가 발신되는, 쉼표로 구분한 번호입니다. `sms-only`에는 필수입니다 |
| `GLOBAL_TWILIO_CALL_VOICE` | `twilio.callVoice` | 선택 사항이며, 통화가 말하는 음성으로 [통화에 쓰이는 음성](#통화에-쓰이는-음성)의 음성 중 하나입니다. `GLOBAL_TWILIO_ACCOUNT_SID`가 있든 없든 읽히며, 설정되어 있는 동안 Admin Dashboard의 **통화 음성**에 읽기 전용으로 표시됩니다 |
| `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` | `twilio.letProjectsChooseCallVoice` | 선택 사항이며, `true` 또는 `false`로 각 프로젝트가 자체 음성을 고르는지를 정합니다. [자체 음성을 고르는 프로젝트](#자체-음성을-고르는-프로젝트)를 참고하세요. `GLOBAL_TWILIO_ACCOUNT_SID`가 있든 없든 읽히며, 설정되어 있는 동안 Admin Dashboard의 **프로젝트가 통화 음성을 선택하도록 허용**이 잠긴 상태로 표시됩니다 |

Helm에서는 values의 `twilio` 아래에 설정합니다. Helm이 릴리스마다 저장하는 values에 auth token이 남지 않도록, 직접 관리하는 Secret에 넣고 그 Secret을 `twilio.existingSecret.name`에 지정하세요.

```bash
kubectl create secret generic oneuptime-twilio --namespace oneuptime \
  --from-literal=authToken=YOUR_TWILIO_AUTH_TOKEN
```

```yaml
twilio:
  accountSid: ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX
  usedFor: calls-and-sms
  primaryPhoneNumber: "+14155550100"
  existingSecret:
    name: oneuptime-twilio
```

values 파일에서는 전화번호를 따옴표로 감싸고, `--set` 대신 `--set-string`으로 전달하세요. 따옴표가 없으면 `+14155550100`은 숫자가 되며 차트가 이를 거부합니다. 차트는 `twilio.accountSid` 없는 다른 `twilio` 값(누가 계정을 설정하든 적용되는 `twilio.callVoice`와 `twilio.letProjectsChooseCallVoice`는 제외), auth token 없는 Account SID, `twilio.authToken`과 Secret 양쪽에 지정된 auth token, 음성 목록에 없는 `twilio.callVoice`, `true`도 `false`도 아닌 `twilio.letProjectsChooseCallVoice`도 거부합니다. Terraform에서는 같은 값을 `helm_release`에 설정하고, auth token은 민감한 값으로 전달하세요.

Docker Compose에서는 `config.env`에서 `GLOBAL_TWILIO_` 설정을 지정한 다음, `npm run start`를 실행해 컨테이너를 다시 만드세요.

OneUptime은 시작할 때 변수를 읽습니다. OneUptime이 읽을 수 없는 전화번호나 누락된 auth token처럼 하나라도 잘못되면, 고칠 때까지 계정은 SMS를 보내지 않고 전화도 걸지 않습니다. 서버 로그, **Admin Dashboard > 설정 > 통화 및 SMS**, `/admin/setup`의 체크리스트가 해당 변수를 알려 줍니다. OneUptime이 제공하는 음성이 아닌 값을 지정한 `GLOBAL_TWILIO_CALL_VOICE`는 전화를 막지 않습니다. 고칠 때까지 통화는 계정의 기본 음성으로 말하며, 같은 세 곳이 이 변수를 알려 줍니다. `true`도 `false`도 아닌 `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE`는 고칠 때까지 어떤 프로젝트도 음성을 고르지 못하게 하며, 같은 세 곳이 이 변수도 알려 줍니다. auth token은 절대 표시되지 않습니다. 계정을 바꾸려면 변수를 바꾸고 OneUptime을 다시 시작하세요. Admin Dashboard에서는 바꿀 수 없습니다.

### Terraform으로 프로젝트 구성 관리하기

프로젝트 구성은 [Terraform 프로바이더](/docs/terraform/index)의 `oneuptime_call_and_sms_config` 리소스이기도 하며, 같은 이름의 데이터 소스로 구성을 읽을 수 있습니다. Auth Token은 민감한 값이므로 플랜, 로그, 출력에 표시되지 않습니다. 민감한 변수로 전달하세요.

```hcl
variable "twilio_auth_token" {
  type      = string
  sensitive = true
}

resource "oneuptime_call_and_sms_config" "production" {
  name                        = "Production Twilio"
  used_for                    = "Calls and SMS"
  twilio_account_sid          = "ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX"
  twilio_auth_token           = var.twilio_auth_token
  twilio_primary_phone_number = "+14155550100"
  is_project_default          = true
}
```

- **프로젝트 기본값.** Terraform은 `is_project_default = true`일 때만 구성을 프로젝트 기본값으로 만듭니다. 생략하면 Terraform이 `false`를 보내므로, 대시보드에서와 달리 프로젝트의 첫 구성이 기본값이 되지 않습니다. 메시지 종류마다 구성 하나에만 설정하세요. `used_for`가 같은 두 구성에 모두 설정하면 apply할 때마다 서로 기본값을 가져갑니다. `is_project_default_for_sms`와 `is_project_default_for_calls`는 OneUptime이 설정하며, Terraform은 읽기만 합니다.
- **전화번호.** 각 번호는 `+`와 국가 코드를 붙여 쓰세요. 숫자 사이의 공백, 하이픈, 점, 괄호는 괜찮습니다. OneUptime은 `+1 415 555 0100`을 `+14155550100`으로 저장하고, Terraform은 이를 작성한 번호와 같은 번호로 읽으므로 plan에 변경 사항이 나타나지 않습니다.
- **API 키.** Terraform이 사용하는 키는 구성을 만들고 편집하는 것 외에 Auth Token도 읽을 수 있어야 합니다: **프로젝트 소유자**, **프로젝트 관리자**, 또는 사용자 지정 역할의 **Read Call and SMS**. 읽을 수 없는 키로는 구성 읽기가 실패하며, 오류에 토큰을 읽을 수 있는 사람이 표시됩니다.
- **참조.** 상태 페이지의 `call_sms_config_id`와 수신 통화 정책의 `project_call_sms_config_id`에는 구성의 `id`를 지정합니다.

### 통화와 SMS에 별도 번호 사용

Twilio 번호는 통화와 SMS를 모두 하거나 둘 중 하나만 할 수 있으며, 어떤 국가에서는 한 번호로 둘 다 할 수 없습니다. 이런 국가에서는 국내 번호가 음성 전용이고 SMS에는 휴대전화 번호가 필요할 수 있습니다. 프로젝트의 구성이든 설치 전체의 구성이든, **추가 필드**에서 SMS용 번호를 지정할 수 있습니다.

| 필드 | 이 번호로 나가는 것 |
| --- | --- |
| **Twilio 기본 전화번호** | 통화, 그리고 SMS용 번호를 지정하지 않은 동안에는 SMS도 |
| **Twilio 보조 전화번호** | 각 번호 국가의 수신자에게 가는 통화, 그리고 SMS용 번호를 지정하지 않은 동안에는 SMS도 |
| **Twilio SMS 전화번호** | 지정하면 모든 SMS: 수신자 국가의 번호로, 없으면 첫 번째 번호로 |

보유한 번호로 통화만 할 수 있다면 그 번호는 **Twilio 기본 전화번호**로 두고, 휴대전화 번호처럼 SMS를 보낼 수 있는 번호를 **Twilio SMS 전화번호**에 입력합니다. 구성에 SMS용 번호를 지정하면 다른 번호로는 SMS를 보내지 않으므로, SMS를 보낼 번호를 모두 지정하세요.

SMS용 번호가 없는 구성은 지금처럼 통화와 같은 번호로 SMS를 보냅니다. **테스트 SMS 보내기**와 **테스트 전화 보내기**는 같은 수신자에게 가는 실제 SMS나 통화가 쓰는 번호로 나갑니다. Twilio가 오류 21606으로 SMS를 거부하면 그 번호는 SMS를 보낼 수 없습니다. SMS를 보낼 수 있는 번호를 **Twilio SMS 전화번호**에 추가하세요.

> [!NOTE]
> SMS를 보낼 수 있는 번호와 발신자를 먼저 등록해야 하는지는 국가마다 다릅니다. 등록이 필요한 국가에서는 등록되지 않은 번호로 보낸 SMS가 차단되거나 스팸으로 표시될 수 있습니다. 번호를 사용하기 전에 보내는 국가마다 [Twilio SMS 가이드라인](https://www.twilio.com/en-us/guidelines/sms)을 확인하세요.

### SMS 전용 또는 통화 전용 계정

SMS에만, 또는 통화에만 쓰는 계정에는 다른 쪽을 위한 번호가 필요 없습니다. **이 계정의 용도**에서 그 용도를 고르면, 양식은 그 선택에 필요한 번호만 묻습니다:

| 선택 | 필요한 번호 | 보내지 않는 것 |
| --- | --- | --- |
| **통화 및 SMS** | **Twilio 기본 전화번호** | 없음 |
| **SMS만** | **Twilio SMS 전화번호** | 통화 |
| **통화만** | **Twilio 기본 전화번호** | SMS |

프로젝트에는 SMS 기본값과 통화 기본값이 있으며, 구성은 자신이 보내는 것의 기본값이 됩니다. 구성의 행 메뉴에서 **SMS의 프로젝트 기본값으로 설정** 또는 **통화의 프로젝트 기본값으로 설정**을 선택하면 그 구성이 자신이 보내는 것의 기본값이 되고 다른 기본값은 그대로 남으므로, **SMS만**으로 설정한 구성과 **통화만**으로 설정한 구성이 모두 기본값이 될 수 있습니다. **통화 및 SMS**로 설정한 구성은 둘 다 맡습니다. **프로젝트 기본값** 열에는 각 구성이 무엇의 기본값인지 표시되며, 행 메뉴의 **프로젝트 기본값으로 사용 중지**로 이를 끝낼 수 있습니다.

어떤 기본값도 보내지 않는 것은 구성이 없을 때와 같은 방식으로 나갑니다. 유일한 기본값이 **SMS만**인 동안에는 프로젝트 구성원에게 거는 통화가 설치 전체 구성을 통해 나갑니다. 어떤 구성으로도 메시지를 보낼 수 없으면, 메시지 로그에 프로젝트의 구성이 그 용도로 쓰이지 않는다는 것과 그것을 바꿀 수 있는 사람이 표시됩니다.

상태 페이지에서는 SMS를 보내는 구성만 고를 수 있고, **테스트 SMS 보내기**와 **테스트 전화 보내기**는 구성이 보내는 것에 대해서만 나타납니다. 기존 구성은 모두 이전처럼 **통화 및 SMS**로 쓰입니다. API와 Terraform에서는 이 선택이 `usedFor` 필드이며, 선택에 필요한 번호가 없는 구성은 거부됩니다.

### 통화에 쓰이는 음성

통화는 Twilio 계정이 기본으로 쓰는 음성으로 말합니다. Twilio Console에서 다른 음성을 고르지 않았다면 Twilio의 무료 Basic 음성입니다. Twilio는 Basic 음성이 프로덕션용이 아니라고 안내하므로, 계정마다 대신 아래 뉴럴 음성 중 하나를 쓸 수 있습니다. 설치 전체의 계정은 **Admin Dashboard > 설정 > 통화 및 SMS**의 **통화 음성** 카드에서, 프로젝트 구성은 **추가 필드**의 **통화 음성**에서 고릅니다. 설치 전체의 계정 음성을 코드로 설정하려면 `GLOBAL_TWILIO_CALL_VOICE`(Helm에서는 `twilio.callVoice`)를 사용하세요. [환경 변수로 설치 전체의 계정 설정하기](#환경-변수로-설치-전체의-계정-설정하기)를 참고하세요.

| 음성 | 제공 업체 | 들리는 소리 |
| --- | --- | --- |
| `Polly.Joanna-Neural` | Amazon Polly | 미국 영어, 여성 음성 |
| `Polly.Matthew-Neural` | Amazon Polly | 미국 영어, 남성 음성 |
| `Polly.Amy-Neural` | Amazon Polly | 영국 영어, 여성 음성 |
| `Polly.Brian-Neural` | Amazon Polly | 영국 영어, 남성 음성 |
| `Google.en-US-Neural2-F` | Google | 미국 영어, 여성 음성 |
| `Google.en-US-Neural2-J` | Google | 미국 영어, 남성 음성 |

이 계정을 거치는 모든 통화가 이 음성으로 말합니다. 온콜 호출과 누른 키에 대한 응답, 음성사서함에 남기는 메시지, 인증 코드, **테스트 전화 보내기**, 수신 전화 정책의 인사말이 모두 해당합니다. 이 음성들은 `INC-42` 같은 번호를 SSML로 한 글자씩 읽으므로, 다른 음성에 쓰는 띄어 쓴 글자보다 자연스럽게 들립니다. Twilio는 이 음성의 요금을 전화를 거는 계정에 청구합니다. 2026년 11월 기준 100자당 $0.0032로, 어떤 언어든 호출 전화 한 통에 미화 3센트가 채 안 됩니다. [Twilio 음성 요금](https://www.twilio.com/en-us/voice/pricing/us)을 참고하세요. 계정의 기본 음성을 그대로 쓰려면 **통화 음성**을 비워 두세요. API와 Terraform에서는 음성이 `twilioCallVoice` 필드이며, 표에 없는 음성은 거부됩니다.

#### 다른 언어로 거는 전화

계정이 위의 음성 중 하나로 말하면, OneUptime을 다른 언어로 사용하는 사람에게 거는 온콜 호출 전화는 그 언어로 진행됩니다. 전화의 말은 그 언어로 작성되고 그 언어의 음성이 말하며, 계정의 음성이 여성 음성이면 여성 음성이, 남성 음성이면 남성 음성이 말합니다. 키 안내, 아무 키도 누르지 않았을 때 다시 말하는 내용, 잘못된 키에 대한 응답, 각 키에 대한 응답이 모두 그 언어로 나오며, 키는 그대로 1번과 2번입니다. 사용하는 음성은 다음과 같으며, Twilio의 뉴럴 음성 목록에서 2026년 11월 27일에 확인했습니다. 요금은 위 음성과 같습니다.

| 언어 | 여성 음성 | 남성 음성 |
| --- | --- | --- |
| 독일어 | `Polly.Vicki-Neural` | `Polly.Daniel-Neural` |
| 프랑스어 | `Polly.Lea-Neural` | `Polly.Remi-Neural` |
| 스페인어 | `Polly.Lucia-Neural` | `Polly.Sergio-Neural` |
| 이탈리아어 | `Polly.Bianca-Neural` | `Polly.Adriano-Neural` |
| 포르투갈어 | `Polly.Camila-Neural` | `Polly.Thiago-Neural` |
| 네덜란드어 | `Polly.Laura-Neural` | `Google.nl-NL-Wavenet-G` |
| 덴마크어 | `Polly.Sofie-Neural` | `Google.da-DK-Wavenet-G` |
| 노르웨이어 | `Polly.Ida-Neural` | `Google.nb-NO-Wavenet-G` |
| 스웨덴어 | `Polly.Elin-Neural` | `Google.sv-SE-Wavenet-G` |
| 러시아어 | `Google.ru-RU-Wavenet-A` | `Google.ru-RU-Wavenet-B` |
| 일본어 | `Polly.Kazuha-Neural` | `Polly.Takumi-Neural` |
| 한국어 | `Polly.Seoyeon-Neural` | `Google.ko-KR-Neural2-C` |
| 중국어 간체 | `Polly.Zhiyu-Neural` | `Google.cmn-CN-Wavenet-B` |
| 중국어 번체 | `Google.cmn-TW-Wavenet-A` | `Google.cmn-TW-Wavenet-B` |
| 힌디어 | `Polly.Kajal-Neural` | `Google.hi-IN-Neural2-B` |
| 아랍어 | `Google.ar-XA-Wavenet-A` | `Google.ar-XA-Wavenet-B` |
| 페르시아어 | 없음: 전화는 영어로 진행됩니다 | 없음: 전화는 영어로 진행됩니다 |

Amazon Polly와 Google 모두 페르시아어 음성이 없으므로, 페르시아어로 OneUptime을 사용하는 사람에게 거는 전화는 영어로 진행됩니다. 기본 음성을 그대로 쓰는 계정을 거치는 모든 전화도 마찬가지인데, 그 음성은 영어만 말하기 때문입니다. 통화 로그에는 전화가 말한 내용이 말한 언어 그대로 남습니다. 전화번호를 인증하는 전화도 그 번호 주인의 언어로 진행됩니다. 코드를 한 자리씩, 숫자 사이에 잠깐 쉬면서, 세 번 말합니다. **테스트 전화 보내기**와 **Admin Dashboard > 설정 > 통화 및 SMS**의 테스트 전화도 마찬가지로, 보내는 사람의 언어로 진행됩니다. 수신 전화 정책의 인사말은 그 팀이 작성했다고 밝힌 언어로, 계정의 음성과 같은 종류인 그 언어의 음성이 말합니다. [여러분의 언어로 된 메시지](/docs/on-call/incoming-call-policy#여러분의-언어로-된-메시지)를 참고하세요. 직접 운영하는 [SMS 및 통화 게이트웨이](/docs/self-hosted/sms-and-call-gateway)를 거치면 통화에는 영어와 그 사람의 언어(페르시아어 포함)로 된 말이 전달되며, 음성은 게이트웨이가 고릅니다.

#### 자체 음성을 고르는 프로젝트

셀프 호스팅 설치에서는 마스터 관리자가 각 프로젝트가 설치 전체의 계정을 거치는 통화의 음성을 고르도록 할 수 있습니다. **Admin Dashboard > 설정 > 통화 및 SMS**의 **프로젝트 통화 음성** 카드에서 **프로젝트가 통화 음성을 선택하도록 허용**을 켜세요. 그러면 **프로젝트 소유자** 또는 **프로젝트 관리자**가 **프로젝트 설정 > 알림 > 알림 채널**의 **추가 설정**에 있는 **통화 음성** 카드에서 음성을 고르며, 음성을 고르지 않은 프로젝트는 설치의 음성으로 말합니다. Twilio는 각 프로젝트의 음성 요금을 설치 전체의 계정에 청구하므로 이 스위치는 꺼진 상태로 시작하며, 스위치를 끄면 모든 프로젝트가 다시 설치의 음성을 씁니다. OneUptime Cloud에서는 이 기능을 제공하지 않습니다. 프로젝트 자체 구성으로 음성을 고르세요. API에서는 음성이 프로젝트의 `callVoice` 필드이며, 스위치가 꺼져 있는 동안에는 거부됩니다. 스위치를 코드로 설정하려면 `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE`(Helm에서는 `twilio.letProjectsChooseCallVoice`)를 `true` 또는 `false`로 설정하세요. 설정되어 있는 동안 스위치는 변수 이름과 함께 잠긴 상태로 표시되며, 변수에서만 바꿀 수 있습니다.

### 온콜 전화의 음성사서함

Twilio에게는 음성사서함이 받은 전화도 사람이 받은 전화처럼 받은 전화입니다. 그래서 각 온콜 전화는 [자동 응답기 감지](https://www.twilio.com/docs/voice/answering-machine-detection)로 사람과 음성사서함 중 누가 받았는지 백그라운드에서 Twilio에 묻습니다. 전화를 받은 사람은 호출 내용을 바로 듣습니다. 음성사서함이 받은 전화는 신호만 가다 끊긴 전화처럼 받지 않은 것으로 처리되며, 호출은 부재중 전화일 때처럼 계속됩니다. 인사말이 끝나면 OneUptime이 전화 내용을 담은 짧은 메시지를 남깁니다. 메시지를 남겼는지는 통화 로그에 표시되며, 인시던트 피드에도 표시됩니다: "Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3. It went to voicemail, and a message was left."

Twilio는 확인한 수신 전화마다 자동 응답기 감지 요금을 전화를 거는 계정에 청구합니다. 설치 전체의 계정이나 프로젝트 자체 구성입니다. 모든 프로젝트에서 켜져 있습니다. 끄려면 **프로젝트 설정 > 알림 > 알림 채널**의 **추가 설정**에 있는 **온콜 전화의 음성사서함**을 끄세요. 그러면 음성사서함이 받은 전화는 이전처럼 받은 것으로 처리됩니다. **테스트 전화 보내기**와 수신 전화는 확인하지 않습니다. 통화 결과처럼 Twilio가 서버에 접근할 수 있어야 합니다. 다음 섹션을 참고하세요.

## 3. 네트워크 액세스 설정

전송은 아웃바운드 액세스만으로 동작합니다. 전달 상태 업데이트, 통화 결과, 키패드 확인, 수신 전화에는 Twilio가 서버에 도달해야 합니다.

```mermaid title="아웃바운드 전송과 인바운드 콜백"
sequenceDiagram
    participant O as OneUptime
    participant T as Twilio
    participant P as 대응자의 전화
    O->>T: SMS 전송 또는 통화 시작
    T->>P: SMS 또는 음성 통화
    T-->>O: SMS 전달 상태 콜백
    P->>T: 1을 눌러 확인
    T-->>O: 키패드 입력 콜백
```

프라이빗 배포에서 SMS와 통화를 보내려면 DNS 확인과 Twilio로 향하는 TCP 443 아웃바운드 HTTPS가 필요합니다. Twilio는 API 주소가 동적이므로 `*.twilio.com`으로의 아웃바운드 HTTPS를 허용하라고 권장합니다. [Twilio IP 주소](https://help.twilio.com/articles/115015934048-All-About-Twilio-IP-Addresses)를 참고하세요. Kubernetes NetworkPolicy와 외부 방화벽을 포함해 OneUptime 애플리케이션 워크로드의 아웃바운드 트래픽에 적용합니다.

인바운드 액세스가 필요한지는 기능에 따라 다릅니다.

| 기능 | Twilio가 OneUptime에 도달해야 하나요? |
| --- | --- |
| SMS 전송 | 아니요. 다만 전달 상태 업데이트에는 콜백이 필요합니다. |
| 간단한 테스트 음성 통화 | 아니요. OneUptime이 음성 안내를 아웃바운드 API 요청에 함께 보냅니다. |
| 온콜 전화를 받았는지 알기 | 예. Twilio가 각 통화가 어떻게 끝났는지, 그리고 사람과 음성사서함 중 누가 받았는지 알려 주므로 응답하지 않은 경우 인시던트 피드에 표시할 수 있습니다. 없어도 전화는 걸립니다. |
| 1을 눌러 온콜 경고 확인 | 예. Twilio가 키패드 입력을 OneUptime에 보냅니다. |
| 수신 전화 정책 | 예. Twilio가 통화 지침을 요청하고 다이얼 결과를 보고합니다. |

다음은 OneUptime의 Nginx 게이트웨이를 거치는 외부 경로입니다. 자리 표시자는 알림마다 다릅니다.

| 메서드 | 경로 | 용도 |
| --- | --- | --- |
| POST | `/notification/sms/status-callback/:smsLogId/:token` | SMS 전달 상태 |
| POST | `/notification/call/status-callback/:callLogId/:token` | 통화 결과 |
| POST | `/notification/call/amd-callback/:callLogId/:token` | 온콜 전화를 사람이 받았는지 음성사서함이 받았는지 |
| POST | `/api/user-notification-log-timeline/call/gather-input/:itemId?token=...` | 키패드 확인 |
| POST | `/notification/incoming-call/voice` | 선택: 수신 전화 지침 |
| POST | `/notification/incoming-call/dial-status/:callLogId/:callLogItemId` | 선택: 수신 전화 라우팅 결과 |
| POST | `/notification/incoming-call/ended` | 선택: 수신 전화 종료 |

SMS, 통화 결과, 확인 URL은 OneUptime이 자동으로 만듭니다. 그 토큰을 고정된 웹훅 URL로 바꾸지 마세요. 수신 전화는 [수신 전화 정책](/docs/on-call/incoming-call-policy)을 따르세요. 번호를 연결하면 그 번호의 웹훅이 구성됩니다.

Twilio는 [공개적으로 접근할 수 있는 웹훅 URL](https://www.twilio.com/docs/usage/webhooks/webhooks-overview)이 필요합니다. 공개적으로 신뢰되는 TLS 인증서를 사용하고, 프록시를 거쳐도 원래의 호스트, 프로토콜, 경로, 쿼리 매개변수, 본문, `X-Twilio-Signature` 헤더를 유지하세요. 표의 모든 콜백은 Twilio 서명을 확인합니다. 이 서명은 SMS를 보내거나 통화를 건 Twilio 계정의 Auth Token으로 만들어지며, 그 계정은 프로젝트의 Twilio 구성이나 설치 전체의 계정입니다. SMS 전달, 통화 결과, 음성사서함 콜백은 URL의 토큰도, 키패드 확인은 쿼리의 서명된 토큰도 확인합니다. 서명은 요청이 Twilio에서 왔다는 것을, 토큰은 어떤 SMS나 통화에 관한 요청인지를 알려 줍니다. 서명이 일치하지 않는 콜백은 403으로 거부되며 아무것도 바꾸지 않습니다. 토큰을 공유 로그나 스크린샷에 노출하지 마세요. [Twilio 웹훅 보안](https://www.twilio.com/docs/usage/webhooks/webhooks-security)을 참고하세요.

> [!IMPORTANT]
> Twilio는 호출하는 정확한 URL과 보내는 모든 매개변수에 서명합니다. 그래서 OneUptime은 프록시가 중간에 바꾼 콜백을 거부하며, 그러면 SMS 전달 상태, 통화 결과, 키패드 확인이 더 이상 업데이트되지 않습니다. Twilio와 OneUptime 사이의 모든 프록시가 경로, 쿼리 문자열, 본문, `X-Twilio-Signature` 헤더를 바꾸지 않고 리디렉션 없이 전달하는지 확인하세요. OneUptime은 `HOST`와 `HTTP_PROTOCOL`로 만들어지는 URL과, 요청의 `Host`, `X-Forwarded-Host`, `X-Forwarded-Proto` 헤더가 가리키는 URL 모두로 서명을 확인하므로, 둘 중 하나만 Twilio가 호출한 공개 URL이면 됩니다. 콜백을 거부하면 서버 로그에 메시지가 `Twilio callback refused`로 시작하고 이유를 알려 주는 줄이 남으며, 토큰이나 Auth Token은 들어 있지 않습니다. 이 줄은 로깅을 끄지 않는 한 모든 로그 수준에서 남습니다. 콜백 종류마다 이런 줄은 1분에 한 줄까지이며 그 종류의 콜백이 몇 개 거부되었는지를 함께 알려 주므로, 모든 콜백을 망가뜨리는 프록시가 있어도 로그가 넘치지 않습니다.

Admin Dashboard의 OneUptime 상태는 Twilio의 콜백이 거부되거나 도착하지 않을 때 알려 주며, doctor도 마찬가지입니다. "Twilio 콜백 거부됨"은 지난 하루 동안 OneUptime이 거부한 콜백의 종류마다 하나씩 나오는 발견 사항으로, 종류는 키패드 누름, 통화 상태, 자동 응답기 보고, SMS 전달 상태입니다. 몇 개가 거부되었는지, 마지막 거부가 언제였고 이유가 무엇인지를 토큰이나 Auth Token 없이 알려 주며, 마지막 거부 후 하루가 지나면 사라집니다. 그 사이에 같은 종류의 콜백이 받아들여져도 사라지지 않는데, 다른 프로젝트의 콜백이 통과하는 동안에도 한 프로젝트의 콜백은 계속 거부될 수 있기 때문입니다. "Twilio 콜백이 이 서버에 도달하지 않음"은 지난 하루 동안 Twilio로 보낸 SMS와 통화 중 10개 이상이 30분 넘게 상태를 기다렸고, 그중 가장 최근 것을 보낸 뒤로 도착한 콜백이 하나도 없다는 뜻입니다. 이때 SMS는 전송 중에, 통화는 발신 중에 머뭅니다. 콜백이 다시 도착하면 사라집니다. 둘 다 경고이며, 온콜 전화가 Twilio로 나가는 동안에는 1을 눌러 확인하는 기능이 작동하지 않으므로 수정할 항목이 됩니다. 거부된 키패드 누름은 응답자가 확인하려던 것이므로 항상 수정할 항목입니다. 거부된 콜백은 콜백을 바꾸는 프록시, 또는 위 안내에 나온 대로 전송과 그 콜백 사이에 호스트, 프로토콜, Auth Token이 바뀐 것을 가리킵니다. 도착하지 않는 콜백은 Twilio가 도달할 수 없는 서버를 가리키므로, 다음 섹션에 나온 대로 서버를 공개하세요. 지원 번들에는 콜백 종류별 개수와 아직 기다리고 있는 SMS 및 통화 수가 들어 있습니다.

### 프라이빗 배포에서 콜백 공개하기

:::steps
1. OneUptime 호스트 이름(예: `oneuptime.example.com`)의 DNS를 공개해, 인터넷에 노출된 리버스 프록시나 로드 밸런서를 가리키게 합니다. 인바운드 TCP 443을 허용하고 전체 체인을 갖춘 공개 신뢰 인증서를 구성합니다. 프라이빗 IP, 내부 전용 DNS, 관리자의 VPN 연결로는 Twilio가 연결할 수 없습니다.
2. 그 게이트웨이에 OneUptime 프라이빗 ingress로 가는 네트워크 경로를 만들어 줍니다. 직접 연결하거나 자체 사이트 간 VPN 또는 프라이빗 링크를 거칩니다. 업스트림 서비스 포트를 허용합니다. Kubernetes `ClusterIP` 서비스에는 접근 가능한 ingress나 게이트웨이에서 오는 다른 경로가 필요합니다. 데이터베이스와 그 밖의 내부 서비스는 비공개로 유지합니다.
3. 위 표에서 사용하는 콜백 경로만 공개합니다. 외부 `/notification` 접두사를 애플리케이션에 매핑하는 OneUptime의 Nginx 게이트웨이를 거쳐 전달하세요. 키패드 경로에는 `/api`를 유지합니다. HTTP 메서드와 요청 데이터를 유지하고, 다른 URL로 리디렉션하지 마세요. 공개 `Host`를 유지하고, 프록시에서 공개 호스트와 HTTPS 스킴에 대한 신뢰할 수 있는 전달 헤더를 설정합니다.
4. 이 경로들을 브라우저 SSO, CAPTCHA, 프록시 로그인 페이지에서 제외합니다. OneUptime의 콜백 인증은 켜 둡니다. 프라이빗 원본에 대한 접근은 게이트웨이와 승인된 내부 클라이언트로 제한합니다.
5. Docker Compose의 `config.env`에는 `HOST=oneuptime.example.com`과 `HTTP_PROTOCOL=https`를, Helm values에는 `host: oneuptime.example.com`과 `httpProtocol: https`를 설정합니다. 배포 변경을 적용하고 애플리케이션이 다시 시작될 때까지 기다립니다. 이 설정은 URL을 만들 뿐, DNS, 인증서, 방화벽 규칙을 만들지 않습니다. OneUptime에는 Twilio 콜백 전용 호스트 이름 설정이 따로 없습니다. 호스트 이름이 바뀌면 기존 Twilio 전화번호의 웹훅도 업데이트하세요.
:::

대시보드는 프라이빗 ingress에 둘 수 있습니다. 분할 DNS를 쓰면 직원은 회사 네트워크나 VPN에서 같은 호스트 이름을 그 ingress로 확인하고, Twilio는 게이트웨이로 확인합니다. 두 경로 모두에서 그 호스트 이름에 유효한 인증서를 제공하세요. OneUptime의 [프라이빗 네트워크 액세스 설정](/docs/self-hosted/private-network-access)은 내부 서비스로 가는 아웃바운드 요청을 제어하며, `ALLOW_PRIVATE_NETWORK_WEBHOOKS`는 인바운드 엔드포인트를 공개하지 않습니다.

### IP 제한과 인바운드 액세스가 없는 배포

Twilio의 일반적인 웹훅 출발지 주소는 바뀌므로, SIP나 미디어 IP 범위를 콜백 허용 목록으로 쓰지 마세요. 자격을 갖춘 Twilio 에디션은 [Static Proxy for Webhooks](https://www.twilio.com/docs/iam/twilio-editions/twilio-static-proxy)를 제공합니다. 사용 중인 에디션이 대상인지와 지원 제품을 확인하고, Twilio가 현재 공개한 범위로 방화벽을 구성하세요. 이를 쓰더라도 콜백 검증은 계속합니다.

> [!WARNING]
> 정책상 인바운드 연결이 금지되어 있다면, SMS 전송과 간단한 인라인 음성 재생은 아웃바운드 HTTPS로 동작할 수 있습니다. SMS 전달 업데이트, 통화 결과, 키패드 확인, 수신 전화 라우팅은 접근 가능한 콜백 없이는 동작하지 않습니다. 완전히 단절된 설치에서는 Twilio를 사용할 수 없습니다.

개발용으로는 Twilio의 [웹훅 테스트 가이드](https://www.twilio.com/docs/usage/webhooks/webhook-testing)가 공개 터널 사용법을 설명합니다. 필요한 경로만 허용하는 프록시로 터널을 전달하고, 얻은 호스트 이름을 위와 같이 구성한 뒤, 테스트가 끝나면 멈추세요. 터널도 인바운드 액세스를 엽니다.

## 4. 전달과 콜백을 별도로 테스트

:::steps
1. 회사 네트워크와 VPN 밖에서, 콜백 호스트 이름이 공개 게이트웨이로 확인되고 유효한 TLS 인증서를 제공하는지 확인합니다. 브라우저의 GET으로는 이 POST 콜백을 시험할 수 없습니다.
2. 프로젝트의 Twilio 구성에서 **테스트 SMS 보내기**와 **테스트 전화 보내기**를 사용하고, 대상 전화에서 수신을 확인합니다. 둘 다 Twilio 구성을 추가할 권한이 필요합니다. **프로젝트 소유자**, **프로젝트 관리자**, 또는 사용자 지정 역할의 **Create Call and SMS**와 **Read Call and SMS**입니다. 한 사람은 테스트 호출을 포함해 시간당 테스트 20개를 보낼 수 있습니다.
3. 사용자의 인증된 SMS 또는 통화 연락처와 알림 규칙을 구성한 뒤, 통제된 온콜 알림을 발생시킵니다. 1을 누르고 OneUptime에서 확인 처리를 확인합니다. 수신 전화 정책을 쓴다면 구성한 번호로 전화해 라우팅과 통화 로그를 확인합니다.
4. OneUptime의 [알림 로그](/docs/notifications/notification-logs)와 Twilio의 메시지 로그에서 SMS 전달 상태를 확인합니다. 전송이 수락되었다고 전달이 증명되지는 않습니다. [Twilio는 이후의 상태 변경을 콜백으로 보고합니다](https://www.twilio.com/docs/messaging/guides/track-outbound-message-status).
:::

설치 전체 계정의 경우, Admin Dashboard의 서버 설정 페이지에 있는 테스트 SMS는 Twilio가 SMS의 결과를 알려 줄 때까지 최대 20초 동안 기다립니다. SMS가 전달되었는지, 아니면 전달되지 않았고 그 이유가 무엇인지 알려 줍니다. 예를 들어 보내는 번호가 미국 통신사가 요구하는 A2P 10DLC에 등록되어 있지 않으면 Twilio 오류 30034가 표시됩니다. 그 시간 안에 Twilio가 아무것도 알려 주지 않으면 이전처럼 Twilio가 SMS를 수락했다고 알려 줍니다.

Admin Dashboard는 Twilio가 수락한 뒤 설치 전체 계정의 SMS와 통화에 대해 Twilio의 콜백이 알려 주는 내용도 따라갑니다. 보내는 번호나 계정 때문에(예: 30034) 한 시간 안에 SMS 5개가 전달되지 않은 채 끝나거나, 뚜렷한 이유 없이 세 개 이상의 번호로 보낸 SMS가 전달되지 않은 채 끝나면 SMS가 실패한다고 표시합니다. 이유에는 Twilio의 오류 코드와 그 의미가 나옵니다. 30034라면 Twilio Console에서 보내는 번호를 A2P 10DLC에 등록하세요. 꺼져 있거나 SMS를 받을 수 없는 휴대폰 한 대는 세지 않습니다. 그 번호에서 보낸 SMS가 전달되면 SMS가 다시 정상 작동으로 표시되며, Twilio가 SMS를 계속 수락하는 것만으로는 끝나지 않습니다. 30034처럼 받는 쪽 국가의 통신사가 거부한 경우에는 같은 국가 코드(예: 미국과 캐나다는 +1)의 번호로 SMS가 전달되어야 하며, 다른 국가로 전달된 SMS로는 끝나지 않습니다. 프로젝트 자체의 Twilio 구성으로 보낸 SMS와 통화는 Admin Dashboard의 표시를 절대 바꾸지 않습니다. 또한 OneUptime은 하루에 한 번, 그리고 설정을 저장한 뒤 5분 안에 아무것도 보내지 않고 Twilio에서 설치 전체 계정을 읽어 옵니다. Twilio가 Account SID와 Auth Token을 거부하거나(Twilio 오류 20003) 계정이 정지되었거나 해지되었다고 알려 주면, 이후의 확인이나 SMS가 성공할 때까지 SMS와 통화가 Twilio의 표현 그대로 실패로 표시되며, 서버 설정 페이지에는 자격 증명을 마지막으로 확인한 시각이 표시됩니다.

| 증상 | 확인할 곳 |
| --- | --- |
| 아무것도 전송되지 않음 | 자격 증명, 번호의 기능, 계정 제한, 아웃바운드 연결. |
| Twilio가 오류 21606으로 SMS를 거부함 | 그 번호는 SMS를 보낼 수 없습니다. SMS를 보낼 수 있는 번호를 **Twilio SMS 전화번호**에 추가하세요. [통화와 SMS에 별도 번호 사용](#통화와-sms에-별도-번호-사용)을 참고하세요. |
| 통화나 SMS가 프로젝트의 계정이 아닌 다른 계정으로 나감 | 해당 메시지의 프로젝트 기본값인 구성이 없습니다. **프로젝트 기본값** 열에 각 구성이 무엇의 기본값인지 표시됩니다. [SMS 전용 또는 통화 전용 계정](#sms-전용-또는-통화-전용-계정)을 참고하세요. |
| SMS나 통화는 도착하지만 상태나 확인이 업데이트되지 않음 | 콜백 URL과 공개 ingress 로그. Twilio의 [HTTP 가져오기 실패 안내](https://www.twilio.com/docs/api/errors/11200)는 도달할 수 없는 콜백, TLS 문제, HTTP 오류를 진단하는 데 도움이 됩니다. 403은 OneUptime이 콜백을 거부했다는 뜻입니다. 이유는 서버 로그에서 메시지가 `Twilio callback refused`로 시작하는 줄에 나오며, 이런 줄은 콜백 종류마다 1분에 한 번까지 남습니다. Admin Dashboard의 OneUptime 상태도 콜백이 거부되거나 도착하지 않을 때 알려 줍니다. |

테스트 통화가 성공했다는 것만으로는 콜백 접근이 확인되지 않습니다.

### 프로젝트의 구성이 전송을 멈추면

프로젝트 멤버에게 가는 SMS와 통화는 프로젝트의 기본 구성을 거치며 설치 전체 계정으로 넘어가지 않습니다. 그래서 예를 들어 **Auth Token**이 교체되었거나 계정이 정지되어 Twilio 계정이 SMS와 통화를 거부하는 구성은 SMS와 통화를 멈추게 합니다. OneUptime은 각 프로젝트 구성으로 보낸 메시지가 어떻게 되었는지 보관하며, 구성이 작동을 멈추면 다음과 같이 알려 줍니다:

- **Twilio 구성** 표의 **상태** 열에 **실패 중**과 함께 언제부터인지, 무엇이 멈췄는지(SMS, 통화 또는 둘 다)가 표시됩니다. OneUptime이 아는 Twilio 오류라면 오류의 의미와 할 일을 알려 주며, Twilio 자체의 메시지와 오류 코드는 **세부 정보** 아래에 있습니다. 이 열은 **프로젝트 소유자**, **프로젝트 관리자**, 또는 사용자 지정 역할에 **Read Call and SMS** 권한이 있는 사람만 볼 수 있습니다.
- **설정 상태**의 **호출이 도착하지 않습니다** 아래에 이 구성이 나열되며, **Twilio 구성 열기**를 누르면 해당 표가 열립니다.
- 구성이 실패하기 시작할 때마다 프로젝트 소유자가 이메일을 한 통씩 받습니다.
- 온콜 안내형 설정처럼 호출이 SMS나 전화로 프로젝트 멤버에게 닿을 수 있는지 알려 주는 패널에는, OneUptime Cloud에서도 닿을 수 없다고 표시됩니다.

존재하지 않는 번호(Twilio 오류 21211)처럼 수신자 한 명이 거부한 것은 구성에 대해 아무것도 알려 주지 않으므로 구성을 그대로 둡니다. Twilio가 속도를 줄여 달라고 하거나, Twilio 쪽에서 오류가 나거나, Twilio가 전혀 응답하지 않으면 그 상태가 15분 동안 계속되어야 실패 중으로 표시합니다. 테스트를 포함해 그 구성으로 나가는 다음 SMS나 통화가 이 모든 것을 해제하며, 계정, Auth Token, 번호 또는 용도를 저장해도 마찬가지입니다.

## 5. 팀원의 전화번호 인증

SMS나 통화용 전화번호를 추가하면 인증 코드가 바로 전송되고 인증 대화 상자가 열립니다. 대화 상자는 코드를 보낸 시각과 유효 기한을 보여 주며, 요청하면 새 코드를 보내지만 1분에 한 번까지입니다. 인증하기 전에 다시 보낼 것은 없습니다.

코드를 보낼 수 없으면 대화 상자는 보냈다고 하는 대신 그 이유를 알려 줍니다. 예를 들어 프로젝트 기본 구성이나 위의 설치 전체 구성이 생기기 전까지는 Twilio 계정이 설정되지 않았다고 알려 줍니다. 첫 코드를 보낼 수 없는 번호는 추가되지 않으며, Twilio가 목적지 국가를 거부한 경우처럼 그 이유가 양식에 표시됩니다.

SMS로 인증한 번호는 두 번째 코드 없이 통화용으로도 인증됩니다. 통화로 인증해도 SMS는 인증되지 않습니다. 유선 전화처럼 통화를 받는 번호가 항상 문자 메시지를 받을 수 있는 것은 아니기 때문입니다. Twilio가 받아들인 코드가 끝내 도착하지 않으면, 프로젝트의 SMS 로그에 그 전달 상태가 표시됩니다.

코드를 보내는 SMS는 통화와 마찬가지로 그 사람이 OneUptime을 사용하는 언어로 작성되며, 코드는 끝에 일반 숫자로 들어갑니다. 어떤 언어든 SMS 한 통에 담깁니다. 라틴 문자로 작성된 SMS는 GSM-7 알파벳으로 보내므로 스페인어의 ó 같은 일부 악센트가 빠지고, 러시아어나 일본어처럼 다른 문자로 작성된 SMS는 Unicode로 보냅니다.

마스터 관리자는 **프로젝트 소유자** 또는 **프로젝트 관리자**가 팀원을 위해 추가한 SMS 또는 통화 번호에, 주인이 인증하기 전에도 호출이 닿도록 할 수 있습니다. **Admin Dashboard > 설정 > 통화 및 SMS**의 **추가 설정**에 있는 **관리자 추가 전화번호 인증** 카드에서 **인증 전 관리자가 추가한 전화번호로 당직 호출 허용**을 켜세요. 그러면 그런 번호를 추가해도 코드가 전송되지 않으며, 그 사람의 나에게 연락하는 방법에서 인증을 기다리지 않고 단계에 넣을 수 있고, 그 사람이 인증할 때까지 미인증으로 표시됩니다. [팀원의 규칙](/docs/notifications/on-call-rules#팀원의-규칙)을 참고하세요. 이 스위치는 꺼진 상태로 시작하며, 꺼져 있는 동안 호출은 주인이 인증한 번호에만 닿습니다. OneUptime Cloud에서는 이 기능을 제공하지 않습니다.

## 다음 단계

:::cards
- [수신 전화 정책](/docs/on-call/incoming-call-policy): Twilio 번호를 통해 발신자가 온콜 엔지니어와 연결되게 합니다.
- [에스컬레이션 규칙](/docs/on-call/escalation-rules): 단계마다 누구에게 SMS, 통화 등 어떤 방법으로 알릴지 정합니다.
- [SMS 및 통화 게이트웨이](/docs/self-hosted/sms-and-call-gateway): Twilio 대신 자체 공급자를 통해 SMS와 통화를 보냅니다.
- [SMTP](/docs/emails/smtp): 이메일도 자체 메일 서버로 보냅니다.
- [프라이빗 네트워크 액세스](/docs/self-hosted/private-network-access): 워크플로와 웹훅이 내부 도구에 도달하게 합니다.
- [알림 전달 메트릭](/docs/self-hosted/notification-delivery-metrics): Twilio와 휴대폰에 도달한 SMS와 통화 수를 측정합니다.
:::
