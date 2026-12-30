# Telegram 통합

자체 호스팅 OneUptime 서버에 [Telegram](https://telegram.org) 봇을 연결하면 온콜 담당자가 경보, 인시던트 및 상태 업데이트를 Telegram에서 바로 받을 수 있습니다. [@BotFather](https://t.me/BotFather)로 설정하는 데 약 1분이 걸리며, 인바운드 포트나 `curl` 명령 없이 VPN 또는 방화벽 뒤에서도 바로 작동합니다.

:::cards
- [봇 연결하기](#봇-연결하기): `@BotFather`로 봇을 만들고 한 단계로 연결합니다.
- [테스트 메시지 보내기](#테스트-메시지-보내기): 봇이 Telegram 채팅에 메시지를 전달할 수 있는지 확인합니다.
- [프로젝트에서 Telegram 켜기](#프로젝트에서-telegram-켜기): 프로젝트별로 Telegram을 켜고 계정을 연결합니다.
- [폴링 vs. 웹훅](#폴링-vs-웹훅): OneUptime이 `/start` 인증 메시지를 수신하는 방법.
- [문제 해결](#문제-해결): 자주 발생하는 Telegram 오류와 해결 방법.
:::

## 작동 방식

```mermaid title="Telegram 봇을 통한 계정 연결 및 알림 전송"
flowchart TB
    responder["담당자가 /start<br/>코드 전송"] --> telegram["Telegram Bot API"]
    telegram -->|"폴링 또는 웹훅"| oneuptime["OneUptime"]
    oneuptime -->|"아웃바운드 HTTPS"| alert["담당자 채팅으로<br/>경보 전달"]
```

경보 전송은 항상 OneUptime에서 `api.telegram.org`로의 아웃바운드 HTTPS를 사용합니다. 개인 Telegram 계정을 연결하려면 각 담당자가 봇에 `/start <code>`를 보내 OneUptime이 채팅 ID를 확인하도록 합니다. 기본적으로 OneUptime은 아웃바운드 HTTPS로 Telegram을 폴링(**Poll Telegram for Messages**)하므로 인터넷에서 서버로 들어오는 접근이 전혀 필요하지 않습니다.

## 봇 연결하기

:::steps
### Telegram에서 봇 만들기

Telegram을 열고 [@BotFather](https://t.me/BotFather)와 대화하여 `/newbot`을 보냅니다. 안내에 따라 표시 이름과 `bot`으로 끝나는 사용자 이름(예: `OneUptimeAlertsBot`)을 정합니다. BotFather가 반환한 봇 토큰(예: `8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321`)을 복사합니다.

### OneUptime에 토큰 붙여넣기

관리자 대시보드에서 **설정 → Telegram**으로 이동해 **Bot Token**에 토큰을 붙여넣고 **Connect Bot**을 클릭합니다.

OneUptime이 Telegram에서 토큰을 확인하고 봇 사용자 이름을 자동으로 채운 뒤 **Poll Telegram for Messages**를 켭니다.
:::

설정을 저장할 때 서버가 `api.telegram.org`에 연결할 수 없다면 토큰 입력란 아래의 **Enter bot username manually**를 클릭해 **Bot Token**과 **Bot Username**을 직접 저장하세요.

## 테스트 메시지 보내기

:::steps
### 봇과 대화 시작하기

Telegram에서 봇을 열고(**Telegram Bot** 카드 상단의 `@username` 링크 클릭) `/start`를 보냅니다. Telegram은 사용자가 먼저 대화를 시작한 뒤에만 봇이 메시지를 보내도록 허용합니다.

### 채팅 ID 확인하기

Telegram에서 [@userinfobot](https://t.me/userinfobot)에 아무 메시지나 보내면 숫자 채팅 ID를 확인할 수 있습니다.

### 테스트 보내기

해당 채팅 ID를 **Send Test Message**에 입력하고 **Send Test Message**를 클릭합니다. Telegram으로 테스트 알림이 도착하는지 확인합니다.
:::

## 프로젝트에서 Telegram 켜기

:::steps
### 각 프로젝트에서 Telegram 켜기

새 프로젝트에서는 Telegram이 기본적으로 꺼져 있습니다. 프로젝트 소유자, **결제 관리자**, 또는 **Manage Billing** 권한이 있는 사람이 **프로젝트 설정 → 알림 → 알림 채널**에서 **Telegram**을 켭니다. 프로젝트 관리자는 이 스위치를 바꿀 수 없습니다.

### 담당자가 계정 연결하기

팀원은 **사용자 설정 → 알림 방법 → Telegram**을 열고 **Add Telegram Account**를 클릭합니다. **Verify Telegram Account** 대화 상자가 즉시 열리므로 QR 코드를 스캔하거나 **Open in Telegram**을 클릭하거나 `/start` 명령을 복사해 Telegram에 보낸 뒤 **I've sent the message — check**를 클릭합니다.

### 이벤트 및 온콜 규칙 선택하기

계정이 인증되면 기본 온콜 규칙이 즉시 추가됩니다. 담당자는 **사용자 설정 → 알림 설정**에서 Telegram으로 받을 업데이트를 선택하고 **사용자 설정 → 나에게 연락하는 방법**에서 호출 순서를 조정할 수 있습니다.
:::

## 폴링 vs. 웹훅

사용자는 봇에 `/start <code>`를 보내 Telegram 계정을 연결합니다. OneUptime은 두 가지 방식으로 이 메시지를 수신할 수 있습니다.

| 모드 | 적합한 환경 | 필요한 인바운드 접근 |
| --- | --- | --- |
| **Poll Telegram for Messages** (기본값) | VPN 또는 방화벽 뒤를 포함한 대부분의 설치 환경 | 없음 (아웃바운드 HTTPS만 사용) |
| **Webhook** (선택 사항) | Telegram 푸시 전달을 선호하는 공개 HTTPS 환경 | HTTPS를 통한 `POST /api/notification/telegram/webhook` |

### 폴링 (권장)

**Connect Bot**을 실행하면 **Poll Telegram for Messages**가 자동으로 켜집니다. OneUptime은 웹훅 시크릿이나 인바운드 방화벽 규칙 없이 몇 초마다 아웃바운드 HTTPS로 새 `/start` 메시지를 가져옵니다. 봇에 기존 웹훅이 등록되어 있으면 Telegram은 웹훅과 `getUpdates`를 동시에 사용하지 않으므로 OneUptime이 자동으로 제거합니다.

### 웹훅 (선택 사항)

서버가 공개 HTTPS로 접근 가능하고 Telegram이 `/start` 메시지를 OneUptime으로 직접 푸시하도록 하려면:

:::steps
### More settings 열기

**Admin Dashboard → 설정 → Telegram** 페이지 하단에서 **More settings**를 펼칩니다.

### 폴링 끄기

**Poll Telegram for Messages**를 끕니다.

### 한 번의 클릭으로 웹훅 등록하기

**Register Webhook**을 클릭합니다. OneUptime이 강력한 43자 시크릿 토큰을 생성해 저장하고 `POST /api/notification/telegram/webhook`에 대해 Telegram의 `setWebhook` API를 자동으로 호출합니다.
:::

같은 섹션에서 **Check Status**를 클릭해 Telegram에 등록된 URL, 대기 중인 업데이트 및 마지막 전달 오류를 확인하거나, **Rotate Secret**으로 새 `X-Telegram-Bot-Api-Secret-Token` 시크릿을 생성해 Telegram에 반영하거나, 사용자 지정 리버스 프록시 URL에 등록할 때 **Show manual curl command**를 펼칠 수 있습니다.

Telegram은 `149.154.160.0/20`과 `91.108.4.0/22`에서 웹훅 요청을 보내므로 방화벽에서 인바운드 허용 대역을 이 범위로 제한할 수 있습니다. [VPN 또는 방화벽 뒤에서 운영하기](/docs/self-hosted/behind-a-firewall#telegram)를 참고하세요.

## 문제 해결

:::details "Forbidden: bot can't initiate conversation with a user"
Telegram은 사용자가 먼저 봇과 대화를 시작하기 전까지 봇이 메시지를 보내지 못하도록 막습니다. Telegram에서 봇을 열고 `/start`를 보낸 뒤 **Send Test Message**를 다시 시도하세요.
:::

:::details "Telegram did not accept this bot token" 또는 "Unauthorized"
`@BotFather`에서 받은 전체 토큰(`digits:characters`)을 공백이나 다른 텍스트 없이 복사했는지 확인하세요. `@BotFather`에서 토큰을 폐기했다면 **Edit Bot**을 클릭해 현재 토큰을 저장하세요.
:::

:::details 팀원이 프로젝트에서 Telegram 계정을 추가할 수 없음
Telegram은 모든 프로젝트에서 기본적으로 꺼져 있습니다. 프로젝트 소유자, **결제 관리자**, 또는 **Manage Billing** 권한이 있는 사람에게 **프로젝트 설정 → 알림 → 알림 채널**에서 **Telegram**을 켜 달라고 요청하세요.
:::

:::details 계정 인증이 "Still waiting"에서 멈춰 있음
**Admin Dashboard → 설정 → Telegram**에서 **More settings**를 펼칩니다. **Poll Telegram for Messages**가 켜져 있다면 서버가 HTTPS로 `api.telegram.org`에 연결할 수 있는지 확인하세요. 웹훅을 사용 중이라면 **Check Status**를 클릭해 인증서나 방화벽 오류 없이 Telegram이 HTTPS 엔드포인트에 도달하는지 확인하세요.
:::

:::details "Telegram webhooks require an HTTPS URL"
Telegram은 신뢰할 수 있는 TLS 인증서가 있는 공개 HTTPS 엔드포인트로만 웹훅을 전송합니다. OneUptime 서버가 일반 HTTP 또는 사설 네트워크에서 실행 중이라면 **Poll Telegram for Messages**를 켜 두세요.
:::

## 다음 단계

:::cards
- [알림 방법](/docs/notifications/notification-methods): 담당자가 Telegram 계정을 연결하고 인증하는 방법.
- [VPN 또는 방화벽 뒤에서 운영하기](/docs/self-hosted/behind-a-firewall#telegram): OneUptime을 공개 인터넷에 노출하지 않고 Telegram 경보를 사용하는 방법.
- [Telegram 워크플로우 단계](/docs/integrations/telegram): 워크플로우에서 Telegram 그룹이나 채널로 경보 및 인시던트 업데이트를 전송합니다.
- [알림 전달 메트릭](/docs/self-hosted/notification-delivery-metrics): Telegram 전달률과 실패를 측정합니다.
:::
