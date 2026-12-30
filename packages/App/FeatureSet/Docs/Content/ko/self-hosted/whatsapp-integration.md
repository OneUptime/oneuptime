# WhatsApp 통합

[Meta WhatsApp Business Platform](https://business.facebook.com/) 계정을 셀프 호스팅 OneUptime 서버에 연결하면 온콜 담당자가 경고, 인시던트, 인증 코드를 WhatsApp으로 받을 수 있습니다. 경고 전송에는 영구 **Access Token**과 숫자 **Phone Number ID** 두 가지만 필요하며 인바운드 포트 없이 아웃바운드 HTTPS로 동작합니다.

:::cards
- [Meta WhatsApp 연결](#meta-whatsapp-연결): System User 토큰을 생성하고 한 단계로 자격 증명을 검증합니다.
- [메시지 템플릿 승인](#메시지-템플릿-승인): 필수 템플릿 두 개부터 시작하고 실시간 승인 상태를 확인합니다.
- [테스트 메시지 전송](#테스트-메시지-전송): `oneuptime_test_notification`으로 전송을 확인합니다.
- [프로젝트에서 WhatsApp 활성화](#프로젝트에서-whatsapp-활성화): 프로젝트별로 WhatsApp을 켜서 팀원이 번호를 인증할 수 있게 합니다.
- [전송 상태 웹훅(선택 사항)](#전송-상태-웹훅선택-사항): Meta의 Delivered, Read, Failed 수신 확인을 추적합니다.
- [문제 해결](#문제-해결): 자주 발생하는 Meta WhatsApp 오류와 해결 방법.
:::

## 작동 방식

```mermaid title="Meta WhatsApp을 통한 경고 전송 및 선택적 전송 업데이트"
flowchart TB
    oneuptime["OneUptime"] -->|"아웃바운드 HTTPS<br/>(템플릿 메시지)"| meta["Meta Graph API"]
    meta --> responder["담당자의 WhatsApp"]
    meta -.->|"선택적 서명 웹훅<br/>(Delivered / Read / Failed)"| oneuptime
```

모든 발신 경고와 인증 코드는 OneUptime에서 `graph.facebook.com`으로 아웃바운드 HTTPS를 통해 전송됩니다. Meta는 비즈니스가 먼저 보내는 모든 WhatsApp 메시지에 승인된 템플릿을 요구합니다. 전송 상태 웹훅은 선택 사항이며 없어도 경고는 정상 발송되고, 설정하면 OneUptime이 `Delivered`, `Read`, `Failed`를 WhatsApp 로그와 온콜 타임라인에 기록합니다.

## Meta WhatsApp 연결

:::steps
### Meta Business Manager에서 System User 토큰 생성

[Meta Business Manager](https://business.facebook.com/)에 로그인하고 **Business Settings → Accounts → WhatsApp Accounts**에서 승인된 발신 번호의 계정을 선택합니다. **Business Settings → Users → System Users**에서 **Admin** 시스템 사용자를 만들고 해당 WhatsApp Business Account에 할당한 뒤 `whatsapp_business_messaging` 및 `whatsapp_business_management` 권한으로 영구 토큰을 생성하세요.

### Access Token과 Phone Number ID 복사

Meta WhatsApp Manager에서 발신 번호의 영구 **Access Token**과 숫자 **Phone Number ID**를 복사합니다. 서식이 지정된 전화번호가 아니라 숫자 **Phone Number ID**를 복사해야 합니다.

### 관리자 대시보드에서 연결

관리자 대시보드에서 **설정 → WhatsApp**을 열고 **Access Token**과 **Phone Number ID**를 붙여넣은 뒤 **Connect WhatsApp**을 클릭합니다.

OneUptime은 저장하기 전에 Meta Graph API로 두 자격 증명을 실시간 검증합니다. 저장 시 서버가 `graph.facebook.com`에 연결할 수 없다면 **Connect WhatsApp** 아래의 **Save credentials without verifying**을 클릭하세요.
:::

## 메시지 템플릿 승인

[Meta WhatsApp Manager](https://business.facebook.com/wa/manage/message-templates/)에서 정확한 이름, 언어(`en`), 변수 자리 표시자가 일치하는 템플릿이 승인될 때까지 Meta는 모든 WhatsApp 템플릿 메시지를 차단합니다.

먼저 다음 두 가지 필수 템플릿부터 시작하세요:

| 템플릿 이름 | 카테고리 | 용도 |
| --- | --- | --- |
| `oneuptime_test_notification` | Utility | **관리자 대시보드 → 설정 → WhatsApp**의 **Send Test Message** |
| `oneuptime_verification_code` | Authentication | 담당자가 WhatsApp 번호를 추가할 때 보내는 6자리 인증 코드 |

**관리자 대시보드 → 설정 → WhatsApp**에서 두 필수 템플릿이 **Message Templates** 카드에 이름·본문 원클릭 복사 버튼과 함께 표시됩니다. 모든 온콜 및 소유자 알림 템플릿을 검색하고 복사하려면 **Browse All Templates**를 클릭하세요.

### 실시간 승인 상태 확인

**More settings**를 펼치고 **Edit Meta IDs**를 클릭해 **Business Settings → Business Info**(또는 **Business Settings → WhatsApp Accounts → Settings**)의 숫자 **Business Account ID**(WABA ID)를 저장합니다. 그런 다음 **Message Templates**에서 **Check Approval Status**를 클릭하면 Meta Graph API에서 Approved, Pending, Missing, Rejected 수를 바로 확인할 수 있습니다.

## 테스트 메시지 전송

:::steps
### 테스트 템플릿 승인 확인

Meta WhatsApp Manager에서 `oneuptime_test_notification`이 승인되었는지 확인합니다.

### 테스트 전송

**Send Test Message**에 국가 코드를 포함한 전체 국제 E.164 형식 번호(예: `+11234567890`)를 입력하고 **Send Test Message**를 클릭합니다. WhatsApp에 메시지가 도착했는지 확인하세요.
:::

## 프로젝트에서 WhatsApp 활성화

:::steps
### 각 프로젝트에서 WhatsApp 켜기

새 프로젝트에서는 WhatsApp이 기본적으로 꺼져 있습니다. 프로젝트 소유자, **Billing Admin** 또는 **Manage Billing** 권한이 있는 사용자가 **프로젝트 설정 → 알림 → 알림 채널**에서 **WhatsApp**을 켭니다. 프로젝트 관리자는 이 스위치를 바꿀 수 없습니다.

### 담당자가 번호를 추가하고 인증

팀원은 **사용자 설정 → 알림 방법 → WhatsApp**을 열고 **Add WhatsApp Number**를 클릭한 뒤 `oneuptime_verification_code`로 전송된 6자리 인증 코드를 입력합니다.

### 이벤트와 온콜 규칙 선택

번호를 인증하면 기본 온콜 규칙이 즉시 추가됩니다. 담당자는 **사용자 설정 → 알림 설정**에서 WhatsApp으로 받을 이벤트를 선택하고 **사용자 설정 → 나에게 연락하는 방법**에서 알림 순서를 조정할 수 있습니다.
:::

## 전송 상태 웹훅(선택 사항)

경고와 인증 코드는 웹훅 없이도 작동합니다. 서버가 공개 HTTPS로 접근 가능하고 Meta가 `Delivered`, `Read`, `Failed` 상태를 OneUptime에 보고하도록 하려면:

:::steps
### Verify Token 생성 및 App Secret 저장

**관리자 대시보드 → 설정 → WhatsApp** 하단의 **More settings**를 펼칩니다. **Generate Verify Token**을 클릭하면 OneUptime이 강력한 **Webhook Verify Token**을 생성해 저장합니다. 이어서 [Meta for Developers](https://developers.facebook.com/apps/)를 열고 **Settings → Basic**에서 **App Secret**을 복사해 **Edit Webhook Settings**로 저장하세요.

### Meta for Developers에서 구독

Meta 앱에서 **WhatsApp → Configuration → Webhooks**를 열고 **Configure**를 클릭합니다. **Webhook Callback URL**(`https://<your-host>/api/notification/whatsapp/webhook`)과 **Webhook Verify Token**을 붙여넣어 검증한 뒤 `messages` 필드를 구독합니다.
:::

OneUptime은 모든 수신 `POST /api/notification/whatsapp/webhook` 요청에서 **App Secret**으로 `X-Hub-Signature-256` 헤더를 검증하고 서명이 없거나 잘못된 요청을 거부합니다. 방화벽 안내는 [VPN 또는 방화벽 뒤에서 운영](/docs/self-hosted/behind-a-firewall#whatsapp)을 참조하세요.

## 문제 해결

:::details "Meta rejected this access token" 또는 토큰 만료 오류
Meta API Setup 페이지의 임시 토큰은 24시간 후 만료됩니다. Meta Business Manager에서 `whatsapp_business_messaging` 및 `whatsapp_business_management` 권한을 가진 **Admin** System User용 영구 토큰을 생성하고 **Edit Credentials**로 업데이트하세요.
:::

:::details 테스트 전송 시 "Template name does not exist in the translation"
Meta WhatsApp Manager에서 `oneuptime_test_notification`(언어 `en`)을 만들고 승인을 기다리세요. **Business Account ID**를 저장하고 **Check Approval Status**를 클릭해 **Approved**인지 확인합니다.
:::

:::details 팀원이 프로젝트에서 WhatsApp 번호를 추가할 수 없음
WhatsApp은 모든 프로젝트에서 꺼진 상태로 시작합니다. 프로젝트 소유자, **Billing Admin** 또는 **Manage Billing** 권한이 있는 사용자에게 **프로젝트 설정 → 알림 → 알림 채널**에서 **WhatsApp**을 켜 달라고 요청하세요.
:::

:::details 전송 상태가 "Delivered" 또는 "Read"가 아닌 "Sent"에 머무름
**관리자 대시보드 → 설정 → WhatsApp**에서 **More settings**를 펼쳐 **Webhook Verify Token**과 **App Secret**이 모두 설정되어 있는지, `/api/notification/whatsapp/webhook`이 공개 HTTPS로 접근 가능한지, Meta 앱이 `messages` 웹훅 필드를 구독했는지 확인하세요.
:::

## 다음 단계

:::cards
- [알림 방법](/docs/notifications/notification-methods): 담당자가 WhatsApp 번호를 추가하고 인증하는 방법.
- [VPN 또는 방화벽 뒤에서 운영](/docs/self-hosted/behind-a-firewall#whatsapp): 공개 인터넷 노출 없이 WhatsApp 경고 보내기.
- [알림 전송 메트릭](/docs/self-hosted/notification-delivery-metrics): WhatsApp 전송률과 실패율 측정.
- [Telegram 통합](/docs/self-hosted/telegram-integration): WhatsApp과 함께 Telegram 봇 연결하기.
:::
