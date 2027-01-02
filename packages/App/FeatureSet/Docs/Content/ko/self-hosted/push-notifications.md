# 푸시 알림

OneUptime은 휴대폰에서는 **OneUptime On-Call** 모바일 앱을 통해, 브라우저에서는 Web Push를 통해 사람을 호출합니다. 모바일 푸시는 **Expo Push**로 전달됩니다. 자체 호스팅 인스턴스는 기본적으로 OneUptime의 푸시 릴레이를 거쳐 보내므로, 릴레이로 나가는 네트워크 접근만 있으면 되고 자체 Expo, Apple, Google 자격 증명은 필요 없습니다.

:::cards
- [푸시 전송 방식 선택하기](#자체-호스팅-설정): 푸시 릴레이 또는 직접 발급한 Expo 액세스 토큰.
- [방화벽 열기](#네트워크-접근): 서버와 사용자 기기가 닿는 주소.
- [무음 모드에서도 울리기](#중요-온콜-경고무음-모드-무시): 음소거된 휴대폰에서도 온콜 호출이 울리게 합니다.
- [도착하지 않는 푸시 해결하기](#문제-해결): Expo의 각 오류가 뜻하는 것.
- [푸시 끄기](#서버-전체에서-푸시-끄기): Expo, 릴레이, 브라우저를 통해 아무것도 보내지 않습니다.
- [Google 없는 휴대폰 호출하기](#unifiedpush를-사용한-에어갭-푸시): ntfy 같은 푸시 앱으로, 내 네트워크 안에서 전달합니다.
:::

## 작동 방식

```mermaid title="푸시가 휴대폰이나 브라우저에 도달하는 과정"
flowchart TB
    Server["내 OneUptime 서버"]
    Relay["OneUptime<br/>푸시 릴레이"]
    Expo["Expo Push"]
    APNs["Apple APNs"]
    FCM["Google FCM"]
    Phone["OneUptime On-Call 앱"]
    PushService["브라우저의<br/>푸시 서비스"]
    Browser["브라우저"]
    Server -->|"EXPO_ACCESS_TOKEN 없음"| Relay
    Server -->|"EXPO_ACCESS_TOKEN<br/>설정됨"| Expo
    Relay --> Expo
    Expo --> APNs
    Expo --> FCM
    APNs --> Phone
    FCM --> Phone
    Server -->|"Web Push<br/>(VAPID)"| PushService
    PushService --> Browser
```

OneUptime 모바일 앱은 백엔드에 Expo Push 토큰을 등록합니다. 백엔드는 OneUptime의 푸시 릴레이를 통해 알림을 보내고, `EXPO_ACCESS_TOKEN`이 구성되어 있으면 Expo로 직접 보냅니다. Expo는 메시지를 Apple APNs나 Google FCM으로 전달해 기기에 배달합니다.

웹 푸시 알림은 계속 VAPID 키와 Web Push 프로토콜을 사용합니다.

## 자체 호스팅 설정

공식 모바일 앱과 기본 릴레이를 사용하면 서버에 Expo 자격 증명이 필요 없습니다. Expo로 직접 배달하려면 앱의 Expo 프로젝트에 맞는 자격 증명으로 `EXPO_ACCESS_TOKEN`을 구성하세요. Web Push에는 VAPID 키 쌍이 필요하며, OneUptime이 자체 키 쌍을 만듭니다.

| 변수 | Helm 값 | 기본값 | 하는 일 |
| --- | --- | --- | --- |
| `PUSH_NOTIFICATION_RELAY_URL` | `pushNotification.relayUrl` | `https://oneuptime.com/api/notification/push-relay/send` | `EXPO_ACCESS_TOKEN`이 설정되지 않은 동안 모바일 푸시를 보내는 곳. |
| `EXPO_ACCESS_TOKEN` | `expo.accessToken` | 비어 있음 | Expo 프로젝트의 토큰으로 모바일 푸시를 Expo에 직접 보냅니다. |
| `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED` | `pushNotification.relayServerEnabled` | 비어 있음 | 이 서버의 `EXPO_ACCESS_TOKEN`으로 다른 OneUptime 서버의 모바일 푸시를 릴레이합니다. 비어 있으면 `BILLING_ENABLED`가 `true`일 때만 켜집니다. |
| `VAPID_PUBLIC_KEY` | `vapid.publicKey` | 비어 있음 | 브라우저가 구독할 때 쓰는 키 쌍의 공개 키. |
| `VAPID_PRIVATE_KEY` | `vapid.privateKey` | 비어 있음 | 모든 웹 푸시에 서명하는 비공개 키. |
| `VAPID_SUBJECT` | `vapid.subject` | 비어 있음 | 브라우저 푸시 서비스가 연락할 수 있는 연락처 주소. `https://` 주소, 또는 `mailto:`와 이메일 주소입니다. 비어 있으면 `https://`와 `HOST`입니다. |

두 키가 모두 비어 있는 동안에는 OneUptime이 키 쌍을 직접 만듭니다. `npm start`는 키 쌍을 `config.env`에 기록하고, Kubernetes 등 그 밖의 환경에서는 OneUptime이 처음 시작할 때 키 쌍을 만들어 개인 키를 암호화한 채 데이터베이스에 보관합니다. 직접 만든 키 쌍을 쓰려면 두 키를 모두 설정하세요. 키 쌍은 보관하세요. 한 키 쌍으로 구독한 브라우저는 키 쌍이 바뀌면 푸시를 받지 못합니다.

:::tabs
@tab Docker Compose
```bash title="config.env"
VAPID_PUBLIC_KEY=your-public-key
VAPID_PRIVATE_KEY=your-private-key
VAPID_SUBJECT=mailto:oncall@example.com
# Leave unset to send mobile pushes through the push relay.
EXPO_ACCESS_TOKEN=
```
@tab Kubernetes
```yaml title="values.yaml"
vapid:
  publicKey: your-public-key
  privateKey: your-private-key
  subject: mailto:oncall@example.com
# Leave empty to send mobile pushes through the push relay.
expo:
  accessToken:
```

:::details 비공개 키를 Secret에 보관
`vapid.privateKey`는 비공개 키를 릴리스의 값에 남기며, Helm은 이 값을 리비전마다 저장합니다. 비공개 키를 값에 남기지 않으려면 OneUptime의 네임스페이스에 있는 Kubernetes Secret에 `privateKey` 항목으로 비공개 키를 넣고, 대신 그 Secret의 이름을 지정하세요:

```bash
kubectl create secret generic oneuptime-vapid \
  --namespace oneuptime \
  --from-literal=privateKey=your-private-key
```

```yaml title="values.yaml"
vapid:
  publicKey: your-public-key
  existingSecret:
    name: oneuptime-vapid
  subject: mailto:oncall@example.com
```

`vapid.privateKey`와 `vapid.existingSecret.name` 중 하나만 설정하고 둘 다 설정하지는 마세요. 둘을 함께 설정하면 차트가 거부합니다. Secret에 비공개 키를 다른 항목 이름으로 넣었다면 그 이름을 `vapid.existingSecret.privateKeyKey`에 지정하세요. 공개 키는 `vapid.publicKey`에 그대로 둡니다. 모든 브라우저가 받는 값이기 때문입니다.
:::
:::

## 네트워크 접근

| 방향 | 대상 | 프로토콜 / 포트 | 필요한 경우 |
| --- | --- | --- | --- |
| OneUptime → 기본 푸시 릴레이 | `https://oneuptime.com/api/notification/push-relay/send`, `https://oneuptime.com/api/notification/push-relay/receipts` | HTTPS / TCP 443 | `EXPO_ACCESS_TOKEN`이 설정되지 않았을 때의 모바일 푸시. |
| OneUptime → Expo | `https://exp.host/--/api/v2/push/send`, `https://exp.host/--/api/v2/push/getReceipts` | HTTPS / TCP 443 | `EXPO_ACCESS_TOKEN`이 설정되었을 때의 직접 모바일 푸시. |
| OneUptime → 브라우저 푸시 서비스 | 브라우저의 푸시 구독에 저장된 HTTPS 엔드포인트 | HTTPS / 보통 TCP 443 | Web Push. |
| 모바일 앱 또는 브라우저 → OneUptime | 내 OneUptime 호스트 이름 | HTTPS / TCP 443 | 로그인, 기기 등록, 알림 링크 열기. |
| OneUptime과 휴대폰 → UnifiedPush용 푸시 서버 | 직접 운영하는 푸시 서버의 주소 | HTTPS 또는 HTTP / 푸시 서버의 포트 | UnifiedPush를 통한 Android 휴대폰 푸시. |

`PUSH_NOTIFICATION_RELAY_URL`을 바꾸면 그 대상 호스트 이름과 구성한 포트를 허용하세요. 사용자 지정 릴레이는 OneUptime의 릴레이 API를 구현해야 합니다. 이 기본값들과 릴레이와 직접 배달 사이의 전환은 [OneUptime 구성](https://github.com/OneUptime/oneuptime/blob/main/config.example.env)과 [푸시 서비스](https://github.com/OneUptime/oneuptime/blob/main/rust/crates/ou-notifications/src/push_support.rs)에 정의되어 있습니다. Expo로 가는 직접 요청은 [Expo의 전송 가이드](https://docs.expo.dev/push-notifications/sending-notifications/)에 문서화된 엔드포인트를 사용합니다. OneUptime은 `/send` 대신 `/receipts`를 붙인 같은 주소에서 릴레이로부터 배달 수신 확인을 읽습니다. 이 라우트가 없는 릴레이도 푸시는 배달하지만, 그러면 앱이 삭제된 기기는 이후 그 기기로 가는 푸시가 거부될 때에야 알아차리게 됩니다.

자체 호스팅 OneUptime 서버는 `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED=true`와 자신의 `EXPO_ACCESS_TOKEN`이 있을 때만 다른 서버의 푸시를 릴레이합니다. 이 설정이 없으면 그 주소에서 404로 응답합니다. 다른 OneUptime 서버들이 푸시를 보낼 때 거치는 서버에서만 이 설정을 켜고, 그 주소에는 그 서버들만 접근할 수 있게 하세요.

Web Push의 경우 팀이 쓰는 브라우저의 실제 구독 엔드포인트 호스트를 허용하세요. OneUptime은 `fcm.googleapis.com`, `android.googleapis.com`, `jmt17.google.com`, `push.services.mozilla.com`, `notify.windows.com`, `push.apple.com`을 하위 도메인까지 포함해 허용합니다. 대표적인 예는 `updates.push.services.mozilla.com`과 `web.push.apple.com`입니다. 대상은 [브라우저의 푸시 구독](https://developer.mozilla.org/en-US/docs/Web/API/PushSubscription)이 제공하며, Expo나 OneUptime 릴레이만 허용해서는 Web Push가 동작하지 않습니다.

알림을 보내는 OneUptime 프로세스에서 DNS 조회와 나가는 TLS를 허용하세요. 그 신뢰 저장소는 대상의 인증서를 검증할 수 있어야 하고, 프록시는 대화형 인증 없이 API 요청을 통과시켜야 합니다. 푸시 공급자는 OneUptime 서버의 웹훅을 호출하지 않으므로, 사용자 기기가 VPN이나 다른 사설 연결로 접근할 수 있다면 서버를 비공개로 둘 수 있습니다. 릴레이나 외부 푸시 서비스에 접근할 수 없는 서버는 이 알림을 배달할 수 없습니다.

기기의 연결은 별도의 요구 사항입니다. iOS 기기는 APNs에 접근해야 하며, 보통 TCP 5223을 쓰고 TCP 443으로 대체합니다. 대상 범위는 [Apple의 최신 네트워크 요구 사항](https://support.apple.com/en-us/102266)을 참고하세요. Android 기기는 TCP 5228–5230과 443으로 FCM에 접근해야 하며, [Google의 최신 호스트 및 방화벽 안내](https://firebase.google.com/docs/cloud-messaging/network-configuration)를 따르세요. 이 기기 포트는 OneUptime에서 들어오는 방향으로 열 필요가 없으며, 서버 쪽 모바일 흐름은 APNs/FCM에 직접 연결하지 않고 릴레이나 Expo를 사용합니다.

:::steps
1. 알림을 보내는 컨테이너나 파드에서 배달 방식의 대상(릴레이, Expo, 브라우저의 푸시 서비스)으로 가는 DNS와 HTTPS를 확인하세요.
2. **사용자 설정 > 알림 방법 > 푸시 알림**에서 **테스트 알림**으로 테스트를 보내고, 등록된 기기에 도착하는지 확인하세요. Web Push는 브라우저마다 따로 테스트하세요.
3. OneUptime 로그에서 릴레이, Expo, 웹 푸시 오류를 확인하세요. API 제출에 성공한 것만으로는 기기 배달이 확인되지 않습니다.
:::

모바일 푸시의 경우 OneUptime은 각 푸시 후 약 15분이 지나면 Expo의 배달 수신 확인도 읽습니다. 기기에 도달하지 못한 푸시는 그때 푸시 로그에 배달되지 않음으로 표시되고, 온콜 호출이라면 온콜 타임라인에도 표시됩니다.

## 테스트 푸시 보내기

마스터 관리자는 서버 쪽에서 푸시를 확인할 수 있습니다. **Admin Dashboard > 설정 > 푸시 알림**의 **테스트 푸시 보내기**는 관리자가 등록한 휴대폰과 브라우저로만 테스트 푸시를 보냅니다. 아무것도 보낼 수 없으면 그 이유를 알려 줍니다. 푸시가 꺼져 있거나, 등록된 것이 없거나, 서버에 브라우저용 VAPID 키가 없는 경우입니다.

## 서버 전체에서 푸시 끄기

Expo, 푸시 릴레이 또는 브라우저의 푸시 서비스를 통해 네트워크 밖으로 아무것도 나가서는 안 된다면, 마스터 관리자가 **Admin Dashboard > 설정 > 푸시 알림**에서 푸시를 끌 수 있습니다. **Send push notifications**를 끄고 확인하세요.

푸시가 꺼져 있는 동안:

- 어떤 프로젝트에서도 휴대폰이나 브라우저로 아무것도 푸시되지 않습니다. [UnifiedPush](#unifiedpush를-사용한-에어갭-푸시)로 호출을 받는 휴대폰도 마찬가지입니다.
- 기기를 등록할 수 없습니다. 각 사용자의 **사용자 설정 > 알림 방법** 아래 **푸시 알림** 탭에는 푸시가 꺼져 있다고 표시되며, ‘나에게 연락하는 방법’에서는 푸시 기기를 고를 수 없습니다.
- 푸시 규칙을 통한 호출은 전송되지 않습니다. 해당 사용자의 온콜 로그에는 `Push notification not sent: Push notifications are turned off on this server.`라고 기록됩니다.
- 온콜 준비 상태는 푸시 기기를 사용할 수 없는 것으로 계산하고, 대체 전송도 이를 건너뜁니다. 인증된 방법이 푸시 기기뿐인 사람은 연결 불가로 표시됩니다.

휴대폰으로 계속 사람들에게 연락하려면 자체 앱이나 게이트웨이를 위한 [사용자 지정 채널](/docs/self-hosted/custom-notification-channels)을 추가하세요. 각 OneUptime 서버는 변경 후 10초 안에 스위치를 다시 읽습니다. 푸시를 다시 켜면 기기는 다음에 모바일 앱이 시작될 때, 또는 브라우저에서 다시 등록됩니다. Enterprise Edition의 사용자 지정 채널은 에어갭 환경에서 모바일 푸시를 전달할 수 있도록 HTTP 웹훅과 네이티브 [MQTT 브로커](/docs/self-hosted/custom-notification-channels#mqtt-브로커-전송)를 모두 지원합니다.

## 중요 온콜 경고(무음 모드 무시)

기본적으로 푸시 알림은 기기 설정을 따릅니다. 무음 상태의 휴대폰은 조용히 있고, 방해 금지 모드는 알림을 붙잡아 둡니다. 온콜 담당자에게 새벽 3시에 이것은 잘못된 기본값이므로, 모바일 앱은 기기별 설정인 **Settings > Notifications > Critical On-Call Alerts**를 제공해 *온콜 호출만* 둘 다를 뚫고 소리를 내게 합니다.

범위는 일부러 좁게 잡았습니다. 온콜 알림 규칙이 만든 호출만 해당됩니다. 소유자 구독, 메모 게시 알림, 상태 변경 업데이트, 모니터 알림은 이 설정이 무엇이든 절대 격상되지 않습니다.

```mermaid title="온콜 호출이 무음 모드를 뚫고 울리는 경우"
flowchart TB
    Page["온콜 호출"]
    Rule{"그 온콜 규칙이<br/>'중요 알림'으로 설정되어 있나요?"}
    Device{"이 기기에서 Critical On-Call<br/>Alerts가 켜져 있나요?"}
    OS{"휴대폰 시스템이<br/>중요 알림을 허용하나요?"}
    Loud["무음 모드와 방해 금지 모드를<br/>뚫고 소리를 냄"]
    Quiet["다른 푸시처럼<br/>조용히 배달됨"]
    Page --> Rule
    Rule -->|"예"| Device
    Rule -->|"아니요"| Quiet
    Device -->|"예"| OS
    Device -->|"아니요"| Quiet
    OS -->|"예"| Loud
    OS -->|"아니요"| Quiet
```

호출이 무음 모드를 무시하려면 네 가지가 모두 참이어야 합니다. 하나라도 빠지면 호출은 그래도 배달되지만, 조용히 배달됩니다.

1. **담당자가 그 기기에서 켰다.** 기기별로 `UserPush.isCriticalAlertEnabled`에 저장되며 기본값은 꺼짐입니다. 같은 사람의 휴대폰과 태블릿은 따로 결정합니다. 1.6.0보다 새로운 버전의 앱은 열 때마다 이를 다시 알리며, 휴대폰 자체 설정이 중요 알림을 허용하지 않는 동안에는 꺼짐으로 알립니다. 그래서 기기 목록에는 휴대폰이 실제로 어떻게 동작할지가 표시됩니다.
2. **호출을 보낸 온콜 규칙이 그것을 요청한다.** **사용자 설정 > 나에게 연락하는 방법**에서 휴대폰에 알리는 모든 규칙은 기본값인 '중요 알림' 또는 휴대폰의 소리 설정을 따르는 '일반'으로 설정됩니다. 그래서 심각한 인시던트에는 담당자를 깨우고, 사소한 인시던트는 조용히 알릴 수 있습니다. 규칙별로 `UserNotificationRule.pushNotificationLevel`에 저장됩니다.
3. **서버가 호출을 중요로 표시한다.** iOS에는 APNs의 중요 사운드 페이로드와 `interruptionLevel: critical`을 보내고, Android에는 중요 알림 채널을 지정합니다. `oncall_critical` 또는 선택한 알람의 전용 채널입니다([알람 소리 선택하기](#알람-소리-선택하기) 참고).
4. **운영 체제가 허용한다**, 그리고 바로 여기서 두 플랫폼이 다릅니다.

:::tabs
@tab iOS
iOS의 중요 알림에는 `com.apple.developer.usernotifications.critical-alerts` 권한(entitlement)이 필요합니다. Apple은 긴급한 일을 사람들에게 알리는 앱에 대해 요청을 받아 개발자 계정별로 이를 부여합니다. [Apple의 Critical Alerts 요청 양식](https://developer.apple.com/contact/request/notifications-critical-alerts-entitlement/)에서 요청하세요.

App Store의 공식 **OneUptime On-Call** 앱은 **버전 1.5.0**부터 이 권한을 가지고 있습니다. 그 이전 버전에는 없으며 iOS는 그런 버전에 중요 알림을 절대 제공하지 않으므로, 설정을 켜기 전에 앱을 업데이트하세요.

앱을 직접 빌드한다면 이 권한은 선택 사항입니다. 프로비저닝 프로필은 팀에 부여되지 않은 권한을 담을 수 없고, 담을 수 없는 권한을 선언한 빌드는 **서명에 실패합니다**. `packages/MobileApp/eas.json`의 `production` 프로필만 이를 켜는데, Apple이 공식 앱을 게시하는 팀에 부여했기 때문입니다. 자체 Apple 팀으로 서명하는 포크는 Apple이 그 팀에도 권한을 부여할 때까지 그 `env` 항목을 제거해야 합니다. 부여받은 뒤에는 빌드할 때 켜세요.

```bash
EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT=true npx expo prebuild
```

또는 `packages/MobileApp/eas.json`의 빌드 프로필 `env` 블록에 `EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT: "true"`를 추가하세요.

기기에서는 앱의 **Settings > Notifications > Critical On-Call Alerts**를 켜고, iOS가 물어보면 중요 알림을 허용하세요. iOS는 앱이 권한을 요청한 뒤에야 iOS 설정의 **Settings > Notifications > OneUptime On-Call** 아래에 앱용 **Critical Alerts** 스위치를 추가하므로, 앱에서 설정을 켜기 전에는 그 스위치가 없습니다. 요청을 거절했다면 나중에 iOS 설정의 그 스위치로 중요 알림을 허용할 수 있습니다.

권한이 없는 빌드에서는 iOS가 요청도 스위치도 보여 주지 않으며, 앱의 설정 화면은 이 버전의 앱이 중요 알림을 받을 수 없다고 알려 줍니다. iOS가 보여 주지 않는 스위치를 찾으러 담당자를 보내지 않습니다.
@tab Android
Android에는 공급업체 승인 단계가 없지만, 방해 금지 모드 우회는 앱 안의 요청이 아니라 시스템 화면에서 사용자가 허용합니다. 담당자가 설정을 켜면 앱이 **Settings > Notifications > Do Not Disturb access**를 열어 주고, 돌아오면 다시 확인합니다.

1.8.0보다 새로운 버전에서는 앱이 중요 호출을 휴대폰의 알람 음량으로 **알람**처럼 재생합니다. 들리는지는 휴대폰을 어떻게 무음으로 했는지에 따라 달라집니다.

| 휴대폰 상태 | 대부분의 Android 휴대폰 | Samsung 휴대폰 |
| --- | --- | --- |
| 방해 금지 모드 또는 이를 켜는 모드 | 울림 | 휴대폰이 소리 상태이면 울림 |
| 진동 또는 무음 | 울림 | 울리지 않음 |
| 알람까지 무음으로 하는 방해 금지 모드 | 울리지 않을 수 있음 | 울리지 않을 수 있음 |

- **Samsung**: 진동과 무음에서는 휴대폰이 알림 소리를 전혀 재생하지 않으므로 어떤 호출도 울리지 않습니다. 조용한 밤을 보내려면 소리 상태로 두고 방해 금지나 수면 같은 모드를 켜세요.
- **방해 금지** 모드는 누군가 그 안에서 알람을 꺼 두지 않았다면 알람을 통과시킵니다. 알람이 꺼져 있어도, 휴대폰이 소리 상태이고 그 모드가 허용된 앱 목록을 따로 두지 않았다면 위에서 설명한 접근 권한으로 호출이 울립니다.

앱의 설정 화면은 휴대폰의 무엇인가가 호출을 조용하게 만들 때 그 사실과 해결 방법을 알려 줍니다. 버전 1.8.0까지는 중요 호출이 방해 금지 모드만 뚫고 울리며, 진동과 무음에서는 어떤 휴대폰에서도 울리지 않습니다.

이를 위해 서버를 업데이트할 필요는 없습니다. 서버는 전과 같이 알림 채널 `oncall_critical` 또는 선택한 알람의 채널을 지정하고, 앱은 그에 맞는 알람 채널로 호출을 재생합니다. Android는 채널을 처음 만들 때 채널의 소리를 고정하므로 업데이트는 새 채널을 추가하며, 담당자가 이전 채널에 골라 둔 중요도, 진동, 소리는 그대로 이어집니다.
:::

동작을 확인하려면 **사용자 설정 > 알림 방법 > 푸시 알림**에서 기기로 테스트 알림을 보내세요. 기기에서 중요 알림이 켜져 있으면 테스트도 중요 알림으로 보내집니다. 그러니 먼저 휴대폰을 밤에 하듯이 무음으로 해 두면, 실제 호출이 닿을지 귀로 확인할 수 있습니다. 같은 목록에서 각 기기의 중요 알림이 켜져 있는지, 꺼져 있는 휴대폰이라면 켜는 방법을 확인할 수 있습니다.

### 알람 소리 선택하기

중요 호출은 담당자가 다른 소리를 고르지 않는 한 휴대폰 자체의 중요 알림 소리를 냅니다. 앱의 **Settings > Notifications > Alarm Sound**는 Critical On-Call Alerts를 켜면 나타나며, 사람을 깨우도록 만든 더 큰 알람 다섯 가지를 제공합니다. Klaxon, Siren, Digital alarm, Smoke alarm, 그리고 작게 시작해 점점 커지는 Rising alarm입니다. 각 알람은 고르기 전에 재생해 볼 수 있습니다. 선택은 기기에 속하며 `UserPush.criticalAlertSound`에 저장되고, 테스트 알림도 그 소리를 냅니다.

- **iOS**: 호출이 소리를 지정하고, iOS는 같은 화면에서 고른 음량으로 무음 모드를 뚫고 앱의 소리를 재생합니다. 음량은 25%, 50%, 75%, 100% 중에서 고르며 기본값은 100%입니다. 음량은 `UserPush.criticalAlertVolume`에 저장됩니다.
- **Android**: Android는 채널을 만들 때 채널의 소리를 고정하므로 알람마다 전용 알림 채널이 있습니다. 서버는 선택한 알람의 채널(`oncall_critical_klaxon`, `oncall_critical_siren` 등)을 지정하고, 호출은 휴대폰의 알람 음량으로 재생됩니다.

기기는 선택 기능을 제공하는 버전의 앱을 실행하기 전까지 시스템 소리를 유지하므로, 이전 앱에는 그 앱에 없는 알람이 보내지지 않습니다.

Android의 1.8.0보다 새로운 버전에서는 Alarm Sound 아래의 **Ring Until Answered**가 담당자가 호출을 열거나 지울 때까지 중요 호출을 최대 10분 동안 계속 울립니다. 담당자가 켜기 전까지는 꺼져 있고, 선택은 휴대폰에 남으며, 서버는 이전과 똑같이 호출을 보냅니다. iOS는 호출 소리를 한 번만 냅니다.

### 인지될 때까지 호출 반복하기

푸시 규칙은 누군가 인지할 때까지 호출을 다시 보낼 수 있습니다. **사용자 설정 > 나에게 연락하는 방법**에서 푸시 규칙을 추가할 때 **인지될 때까지 반복**을 설정하거나, 나중에 규칙의 행에서 바꿉니다. 간격은 매분, 또는 2, 3, 5, 10, 15, 30분마다입니다. 호출은 그 간격으로 최대 10번 더 보내지며, 인시던트, 경고 또는 에피소드가 인지되는 즉시 멈춥니다. 다시 알림처럼 인지된 뒤에도 계속되는 호출은, 호출받은 사람 중 누군가가 응답하거나 인시던트, 경고 또는 에피소드가 해결될 때까지 반복됩니다. 그런 호출은 [여러 정책이 호출할 때](/docs/on-call/policies#여러-정책이-호출할-때)에 나와 있습니다. 규칙별로 `UserNotificationRule.repeatEveryMinutes`에 저장되며, 기본값인 0은 호출을 한 번만 보냅니다.

## 문제 해결

### 푸시 알림이 도착하지 않음

- 모바일 앱이 EAS Build로 빌드되었는지 확인하세요(Expo Go는 푸시 알림을 지원하지 않습니다)
- 기기가 데이터베이스의 `UserPush` 테이블에 등록되어 있는지 확인하세요
- OneUptime 서버 로그에서 Expo Push API 오류를 확인하세요
- 기기가 인터넷에 연결되어 있고 알림 권한이 켜져 있는지 확인하세요
- **사용자 설정 > 알림 방법 > 푸시 알림**을 확인하세요. **알림을 받지 못하고 있습니다**로 표시된 기기는 알림 수신이 중단되었으며 다시 등록해야 합니다(아래 참고)

### iOS 설정에 Critical Alerts 스위치가 없음

- App Store에서 OneUptime On-Call을 업데이트하세요. 1.5.0 이전 버전은 Apple의 중요 알림 권한 없이 빌드되었으며, iOS는 그런 버전에 Critical Alerts 스위치를 전혀 보여 주지 않습니다
- 앱에서 **Settings > Notifications > Critical On-Call Alerts**를 켜세요. iOS는 앱이 권한을 요청한 뒤에야 자체 설정에 스위치를 추가하며, 앱은 이 설정이 켜질 때 권한을 요청합니다
- 온콜 알림 규칙이나 푸시 기기를 삭제했다가 다시 추가해도 달라지지 않습니다. 이 설정은 규칙이 아니라 기기의 앱에 속합니다

### 중요 알림이 무음 모드를 무시하지 않음

- **그** 기기에서 스위치가 켜져 있는지 확인하세요. 설정은 기기별이며, 재설치나 처음부터 설정한 새 휴대폰은 새 기기 등록을 만듭니다(이전 휴대폰의 백업에서 설정한 휴대폰은 이전 휴대폰이 더 이상 알림을 받지 않게 되는 즉시, 앱에 있던 설정과 함께 이전 휴대폰의 등록을 이어받습니다)
- **사용자 설정 > 나에게 연락하는 방법**에서 그 심각도의 온콜 규칙을 확인하세요. '일반'으로 설정된 푸시 규칙은 기기 스위치와 상관없이 휴대폰의 소리 설정을 따릅니다
- **iOS**: 빌드에 Apple의 중요 알림 권한이 있는지(위 참고), 그리고 iOS Settings > Notifications > OneUptime On-Call에서 Critical Alerts가 허용되어 있는지 확인하세요
- **Android**: OneUptime On-Call을 업데이트하세요. 버전 1.8.0까지는 진동이나 무음으로 설정된 휴대폰에서 앱 설정과 관계없이 중요 호출이 울리지 않습니다
- **Samsung**: 휴대폰을 소리 상태로 두세요. 진동과 무음에서는 앱 설정과 관계없이 알림 소리를 전혀 재생하지 않습니다. 방해 금지나 수면 같은 모드는 밤을 조용하게 유지하면서 호출은 울리게 합니다
- **Android**: Settings > Notifications > Do Not Disturb access에서 앱에 방해 금지 모드 접근 권한이 있는지, 그리고 방해 금지 모드와 이를 켜는 모든 모드에서 알람이 허용되어 있는지 확인하세요
- **Android**: 알람 소리를 골랐다면 그 소리 전용 알림 채널도 방해 금지 모드를 무시하도록 허용되어야 합니다. 허용되지 않았다면 앱의 Alarm Sound 화면이 알려 줍니다
- 설정 화면은 이 중 무엇이 빠졌는지 알려 줍니다. 앱이 마지막으로 요청한 것을 믿지 않고 OS에서 현재 상태를 다시 읽어 옵니다. 읽어 온 상태는 서버에도 알립니다

### "배달되지 않음"으로 표시된 푸시

Expo가 푸시를 받아들였다고 해서 기기에 도달한 것은 아닙니다. Apple이나 Google이 여전히 거부할 수 있습니다. OneUptime은 각 모바일 푸시의 배달 수신 확인을 보낸 지 약 15분 뒤에 읽으며, `EXPO_ACCESS_TOKEN`이 설정되지 않았으면 푸시 릴레이를 거칩니다. 수신 확인이 오류를 보고하면 푸시 로그와 호출의 온콜 타임라인이 보냄에서 **Push notification not delivered**로 바뀌며, Expo의 오류 코드가 함께 표시됩니다.

- `DeviceNotRegistered`: 모바일 앱이 기기에서 삭제되었거나, 그 푸시 토큰이 더 이상 유효하지 않습니다. 다음 섹션을 참고하세요.
- `MessageRateExceeded`: 짧은 시간에 너무 많은 알림이 기기로 보내졌습니다. 이후의 푸시는 평소처럼 보내집니다.
- `MessageTooBig`: 알림이 푸시 서비스가 받아들이는 크기보다 컸습니다. OneUptime은 알림을 맞게 줄이므로 이런 일은 없어야 하며, 발생하면 알려 주세요.
- `InvalidCredentials` 또는 `MismatchSenderId`: 푸시를 보낸 Expo 프로젝트의 푸시 자격 증명이 유효하지 않습니다. `EXPO_ACCESS_TOKEN`을 쓴다면 Expo 프로젝트의 푸시 자격 증명을 확인하고, 기본 릴레이를 쓴다면 OneUptime 지원팀에 문의하세요. 이때는 그 종류의 휴대폰으로 가는 모든 푸시가 실패하므로 Admin Dashboard에도 푸시가 실패한다고 표시됩니다.

Expo가 푸시를 즉시 거부하면 푸시 로그에 바로 이유가 표시됩니다. 푸시 릴레이를 거쳐도 마찬가지입니다. 릴레이는 서버 오류로 응답하지 않고 Expo의 오류 코드를 그대로 전달합니다.

### 로그의 "DeviceNotRegistered" 오류

Expo는 모바일 앱이 기기에서 삭제되었거나 기기의 푸시 토큰이 더 이상 유효하지 않을 때 `DeviceNotRegistered`를 보고합니다. 보통은 푸시의 배달 수신 확인에서 알려 주며, OneUptime은 이를 푸시 후 약 15분 뒤에 읽습니다. 때로는 푸시를 즉시 거부하기도 합니다. 어느 경우든 OneUptime은 그 기기로 보내는 것을 멈춥니다. 기기는 삭제되지 않고 알림을 받지 않는 것으로 표시되므로 알림 규칙은 남아 있고, 도착하지 않은 호출의 푸시 로그와 온콜 타임라인에 그 이유가 표시됩니다. **사용자 설정 > 알림 방법 > 푸시 알림**에는 **알림을 받지 못하고 있습니다**로 표시됩니다. 소유자의 다른 기기와 알림 방법은 계속 호출을 받습니다.

기기를 되살리려면 로그인한 상태로 그 기기의 모바일 앱을 여세요. 앱이 다시 등록되면서 Expo의 푸시 토큰이 갱신되고, 기기는 자신의 규칙대로 다시 알림을 받습니다. 앱이 삭제되었다면 다시 설치하고 로그인하세요. 앱이 다시 등록되기 전에 보낸 푸시의 수신 확인은 기기를 표시하지 않습니다. 최신 모바일 앱을 이전 휴대폰의 백업으로 새 휴대폰에 설정하면, 앱은 전에 가지고 있던 푸시 토큰을 OneUptime에 알려 줍니다. 이전 휴대폰의 기기가 더 이상 알림을 받지 않으면 새 휴대폰이 그 규칙과 함께 이를 이어받습니다.

푸시 릴레이를 거치는 경우(`EXPO_ACCESS_TOKEN` 없음)에도 똑같이 동작합니다. 릴레이는 푸시를 보낼 때 `DeviceNotRegistered`를 보고하고, 인스턴스가 묻는 배달 수신 확인을 읽습니다.

이 중 어느 것도 도움이 되지 않으면 OneUptime 로그의 오류와 함께 [hello@oneuptime.com](mailto:hello@oneuptime.com)으로 연락해 주세요.

### Admin Dashboard에 푸시가 실패한다고 표시됨

서버 자체 푸시 알림이 더 이상 나가지 않으면 Admin Dashboard에 푸시가 실패한다고 표시됩니다. 푸시 릴레이, Expo Push 또는 Web Push가 거부했거나 연결할 수 없었던 경우입니다. Expo는 계속 푸시를 받아들이지만 배달 수신 확인에서 Apple이나 Google이 푸시 자격 증명을 거부했다고 알려 줄 때도 그렇게 표시됩니다. 언제부터인지, 어떤 응답이었는지 또는 무엇을 해야 하는지도 표시됩니다. 삭제된 앱으로 보낸 푸시처럼 기기 한 대만 거부한 푸시는 세지 않습니다. 푸시가 다시 나가면 정상 작동으로 표시됩니다. 단, 자격 증명이 거부된 뒤에는 그 종류의 휴대폰(iPhone 또는 Android)으로 보낸 푸시가 배달되었다고 수신 확인이 알려 줄 때, 즉 보낸 지 약 15분 뒤에야 정상 작동으로 표시됩니다. 확인하려면 테스트 푸시를 보내세요.

## UnifiedPush를 사용한 에어갭 푸시

브라우저 Web Push(VAPID)는 여전히 브라우저 공급업체의 클라우드 푸시 서버(`fcm.googleapis.com`, `push.services.mozilla.com`, `web.push.apple.com`, `notify.windows.com`)를 거쳐 전달되므로, 브라우저 Web Push는 에어갭 방식이 아닙니다.

Google Play Services가 없거나 인터넷으로 나갈 수 없는 네트워크에 있는 Android 휴대폰은 대신 [UnifiedPush](https://unifiedpush.org)로 호출을 받을 수 있습니다. [ntfy](https://docs.ntfy.sh) 같은 푸시 앱이 휴대폰에서 Google 푸시 서비스의 역할을 합니다. 푸시 앱은 직접 운영하는 푸시 서버에 연결된 상태를 유지하고, OneUptime은 그 서버로 호출을 보냅니다. 휴대폰에는 1.8.0보다 새로운 버전의 OneUptime On-Call이 필요합니다.

:::steps
1. OneUptime과 휴대폰이 모두 닿을 수 있는 곳에서 자체 호스팅한 `ntfy` 같은 푸시 서버를 실행하세요. 한꺼번에 많은 호출을 받을 수 있도록 `visitor-request-limit-exempt-hosts`에 OneUptime 서버를 적으세요.
2. `ntfy` 서버의 접근을 제한했다면, UnifiedPush에 쓰는 토픽에는 누구나 쓸 수 있게 하세요: `ntfy access '*' 'up*' write-only`. 그 토픽을 읽을 수 있는 휴대폰용 사용자를 추가하세요: `ntfy user add phones`와 `ntfy access phones 'up*' read-only`.
3. 푸시 서버의 주소가 사설 주소라면 OneUptime이 그곳으로 보내도록 허용하세요. Helm에서는 `webhooks.allowPrivateNetwork: true`, Docker Compose에서는 `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true`입니다. 인증서를 자체 인증 기관이 서명했다면 `ssl.trustedCaBundle` 또는 `TRUSTED_CA_CERTIFICATES_FILE`도 설정하세요.
4. 휴대폰마다 `ntfy` 앱을 설치하고 한 번 여세요. 앱 설정에서 내 서버를 기본 서버로 지정하고, 접근을 제한했다면 사용자도 추가하세요. 이 앱의 배터리 최적화를 끄세요.
5. OneUptime On-Call을 설치하고 로그인한 뒤 알림을 허용하세요. Google 푸시 서비스가 없는 휴대폰에서는 앱이 스스로 푸시 앱에 등록합니다. Google 푸시 서비스가 있지만 연결할 수 없는 휴대폰에는 Google 없이 빌드한 앱이 필요합니다: `EXPO_ANDROID_DEGOOGLED=true`, `packages/MobileApp/RELEASING.md`를 참고하세요.
6. 앱을 닫고 **사용자 설정 > 알림 방법 > 푸시 알림**에서 **테스트 알림**으로 휴대폰에 테스트를 보내세요.
:::

호출은 Google을 거칠 때와 똑같이 표시되고 울리며, 중요 알림과 확인 및 에스컬레이션 버튼도 그대로 쓸 수 있습니다. 19.0.0까지의 OneUptime 서버는 호출을 버튼 없는 일반 알림으로 보냅니다. 다시 시작한 휴대폰은 한 번 잠금을 풀 때까지 호출을 받지 못합니다.

모든 호출은 받는 휴대폰용으로 암호화되므로(RFC 8291, `aes128gcm`) 푸시 서버와 푸시 앱은 내용을 읽을 수 없습니다. OneUptime은 VAPID 키를 보내지 않으므로, 이 키를 요구하는 푸시 서버는 쓸 수 없습니다.

푸시 서버가 HTTP `404` 또는 `410`으로 응답하면 OneUptime은 그 기기를 알림을 받지 않는 기기로 표시하고 온콜 규칙은 그대로 둡니다. 푸시 앱이 삭제되거나 휴대폰의 등록을 끝내면, 호출이 더 이상 도착하지 않는다는 것과 무엇을 해야 하는지 알려 주는 알림이 휴대폰에 표시됩니다.

크로스 플랫폼 모바일 런타임을 아예 금지하는 환경에서는 MQTT를 쓰는 Enterprise Edition의 [사용자 지정 알림 채널](/docs/self-hosted/custom-notification-channels#mqtt-브로커-전송)을 순수 Kotlin [Android MQTT On-Call Companion 템플릿](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion)과 함께 사용하거나, 내부 [SMS 및 통화 게이트웨이](/docs/self-hosted/sms-and-call-gateway)를 사용하세요.

## 다음 단계

:::cards
- [모바일 앱](/docs/mobile-desktop-apps/index): OneUptime On-Call 앱을 설치하고 로그인합니다.
- [모바일 앱 문제 해결](/docs/mobile-desktop-apps/faq-troubleshooting): 휴대폰의 로그인 및 알림 문제를 해결합니다.
- [에스컬레이션 규칙](/docs/on-call/escalation-rules): 누구를 언제 호출할지 정합니다.
- [프라이빗 네트워크 접근](/docs/self-hosted/private-network-access): 서버가 자체 네트워크에서 닿을 수 있는 범위.
- [알림 전달 메트릭](/docs/self-hosted/notification-delivery-metrics): Apple과 Google이 받은 푸시와 거부한 푸시를 셉니다.
:::
