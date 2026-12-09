# Matrix

OneUptime을 모든 Matrix 홈서버(Synapse, Dendrite, Conduit)와 Element, Tchap, BwMessenger 같은 소버린 Matrix 생태계에 연결하세요. 인시던트, 경고, 에피소드, 예정된 유지 관리, 모니터, SLO 및 온콜 업데이트를 Matrix 방에 게시하고, 인시던트 전용 비공개 방을 자동 생성하며, 봇 명령이나 반응으로 즉시 대응할 수 있습니다.

:::cards
- [Matrix 연결](#matrix-연결): 홈서버에 봇 계정을 만들고 프로젝트를 연결합니다.
- [내 계정 연결](#내-matrix-계정-연결): Matrix 사용자 ID를 연결하여 본인 권한으로 명령을 실행합니다.
- [알림 규칙](#알림-규칙): 기존 방에 게시하거나 인시던트마다 전용 방을 생성합니다.
- [봇 명령 및 Appservice](#봇-명령-및-appservice): `!ack`, `!resolve`, `!note` 및 반응을 위해 Synapse 또는 Dendrite를 구성합니다.
- [네트워크, 내부 CA 및 E2EE](#네트워크-내부-ca-및-e2ee): 자체 호스팅 네트워크, 사설 CA 신뢰 및 방 암호화 안내.
:::

## 작동 방식

```mermaid title="OneUptime 이벤트에서 Matrix 방까지"
flowchart TB
    event["인시던트, 알림 또는 이벤트<br/>생성 및 변경"] --> rules{"조건이 일치하는<br/>알림 규칙"}
    rules -->|"전용 방<br/>자동 생성"| own["대응자가 초대된<br/>비공개 방"]
    rules -->|"기존 방에<br/>게시"| existing["기존 Matrix 방"]
    own --> message["Client-Server API v3로<br/>서식 메시지 전송"]
    existing --> message
    message -->|"!ack, !resolve, !note<br/>또는 반응 입력"| change["Appservice가 사용자 권한으로<br/>OneUptime에 반영"]
```

두 가지 연결로 동작합니다.

- **프로젝트 연결**, 한 번만 설정합니다. 전용 Matrix 봇(예: `@oneuptime-bot:matrix.internal.gov`)의 액세스 토큰을 OneUptime 서버에 암호화해 저장하며, `/_matrix/client/v3`로 메시지 게시, 방 생성, 초대를 수행합니다.
- **개인 계정 연결**: 각 구성원은 다이렉트 메시지의 일회용 인증 링크로 자신의 Matrix 사용자 ID(`@alice:matrix.internal.gov`)를 연결합니다. 모든 명령과 반응은 본인의 프로젝트 권한으로 실행됩니다.

## 시작하기 전에

- **필요한 역할:** **Project Owner**, **Project Admin** 또는 **Project Member**. 연결 해제에는 **Project Owner** 또는 **Project Admin**이 필요합니다.
- **Matrix 홈서버** (Synapse, Dendrite, Conduit 또는 Element, Tchap, BwMessenger)에서 전용 봇 계정과 액세스 토큰을 발급할 수 있어야 합니다.
- **비암호화 인시던트 방** (봇 기반 방 권장) 또는 모든 방에 E2EE가 필수인 경우 Pantalaimon 같은 로컬 암호화 프록시.

OneUptime은 외부 클라우드 중계 없이 Matrix 홈서버와 직접 통신합니다.

## Matrix 연결

:::steps
### 홈서버에 전용 봇 계정 만들기

전용 봇 사용자(예: `@oneuptime-bot:matrix.internal.gov`)를 등록하고 장기 액세스 토큰을 발급하세요. 개인 계정은 재사용하지 마세요.

### 기존 방에 봇 초대

OneUptime이 게시할 모든 기존 Matrix 방에 봇을 초대합니다. 자동 생성된 인시던트 방에서는 봇이 생성자이므로 자동으로 유지됩니다.

### OneUptime에서 테스트 후 연결

**프로젝트 설정** > **워크스페이스** > **Matrix**를 엽니다. **연결 테스트**를 눌러 저장하지 않고 `/_matrix/client/v3/account/whoami`로 홈서버 URL(`https://matrix.internal.gov`)과 토큰을 검증할 수 있습니다. 그런 다음 **Matrix 연결**을 클릭해 URL과 토큰을 입력하고 필요하면 **추가 필드**를 여세요.

- **기본 방 공개 설정**: 자동 생성 방의 기본값인 **비공개(초대 전용)** 또는 **공개**를 선택합니다.
- **웹 클라이언트 URL**: Element, Tchap 또는 BwMessenger 웹 URL(`https://element.internal.gov`). 설정하면 **Matrix에서 열기**가 `matrix.to` 대신 자체 클라이언트를 엽니다.
- **Appservice HS 토큰**: 봇 명령 및 반응을 수신하기 위한 Matrix Appservice 등록의 `hs_token`.

워크스페이스가 연결되기 전까지는 인시던트, 경고, 예정된 유지 관리, 모니터, 온콜 메뉴의 **워크스페이스** 섹션에 **워크스페이스 연결** 이 있으며, 이것도 여기로 연결됩니다.

### 알림 규칙 추가

**인시던트** > **워크스페이스** > **Matrix**(또는 경고, 모니터, 온콜, 예정된 유지 관리, 보안 이벤트, SLO)에서 규칙을 만듭니다. **워크스페이스** 섹션에는 프로젝트가 연결한 채팅 워크스페이스만 표시되므로, **Matrix** 는 연결된 뒤에 나타납니다. [알림 규칙](#알림-규칙)을 참고하세요.
:::

봇 액세스 토큰과 Appservice `hs_token`은 OneUptime 서버에만 암호화 저장되며 브라우저로 반환되지 않습니다.

## 내 Matrix 계정 연결

본인 권한으로 `!ack`, `!resolve`, `!note`를 실행하고 새 인시던트 방에 초대받으려면 Matrix 사용자 ID를 연결하세요.

:::steps
### 인증 링크 요청

**사용자 설정** > **워크스페이스** > **Matrix**를 열고 **Matrix 계정 연결**을 클릭한 뒤 전체 Matrix 사용자 ID(`@alice:matrix.internal.gov`)를 입력합니다.

### Matrix 다이렉트 메시지에서 링크 열기

OneUptime이 인증 링크가 담긴 DM을 보냅니다. 15분 이내에 같은 브라우저에서 여세요.
:::

인증 링크는 1회용이며 요청한 브라우저 세션에 바인딩되고 15분 후 만료됩니다.

## 알림 규칙

Matrix 알림 규칙은 **워크스페이스** > **Matrix** 아래 7개 제품(**인시던트**, **경고**, **예정된 유지 관리**, **모니터**, **온콜**, **보안 이벤트**, **SLO**) 모두에서 동작합니다. 자세한 조건은 [알림 규칙](/docs/workspace-connections/slack#알림-규칙)을 참고하세요.

- **기존 방**: 방 이름, 별칭(`#ops:matrix.internal.gov`) 또는 정규 방 ID(`!roomid:matrix.internal.gov`)를 쉼표로 구분해 입력합니다.
- **자동 인시던트 방**: OneUptime이 인시던트·경고·에피소드·유지 관리 이벤트마다 방을 생성하고 연결된 대응자를 초대하며 **Matrix에서 열기** 버튼과 **Matrix 방** 멤버 카드를 표시합니다.
- **서식 있는 메시지**: 일반 텍스트(`body`)와 정제된 `org.matrix.custom.html`(`formatted_body`)을 함께 전송하며 인용된 `@room`을 무력화합니다.

## 봇 명령 및 Appservice

Matrix 방에서 직접 인시던트를 확인·해결·메모하려면 Synapse 또는 Dendrite에 OneUptime을 Application Service(Appservice)로 등록하세요.

### 지원되는 명령 및 반응

인시던트, 경고 또는 에피소드에 연결된 모든 Matrix 방에서 사용할 수 있습니다.

| Matrix 동작 | OneUptime 처리 내용 |
| --- | --- |
| `!ack` / `!acknowledge` | 발신자 권한으로 연결된 인시던트, 경고 또는 에피소드를 확인 처리합니다. |
| `!resolve` | 발신자 권한으로 연결된 인시던트, 경고 또는 에피소드를 해결 처리합니다. |
| `!note <message>` | 연결된 항목에 비공개 내부 메모를 추가합니다. |
| `!help` | 지원되는 명령 목록을 방에 게시합니다. |
| 👀 / 👍 | 연결된 인시던트, 경고 또는 에피소드를 확인 처리합니다. |
| ✅ | 연결된 인시던트, 경고 또는 에피소드를 해결 처리합니다. |

### Synapse Appservice 등록

무작위 `as_token`과 `hs_token`을 생성해 Synapse 호스트에 저장하고, 동일한 `hs_token`을 **프로젝트 설정** > **워크스페이스** > **Matrix**의 **추가 필드**에 입력하세요.

```yaml title="oneuptime-appservice.yaml"
id: oneuptime-matrix
url: "https://<your-oneuptime-host>/api/matrix/appservice/<your-project-id>"
as_token: "<random-64-char-as-token>"
hs_token: "<random-64-char-hs-token>"
sender_localpart: oneuptime-bot
namespaces:
  users: []
  aliases: []
  rooms: []
```

Synapse `homeserver.yaml`의 `app_service_config_files`에 등록 파일을 추가하고 다시 불러오세요.

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime은 모든 `PUT /_matrix/app/v1/transactions/:txnId` 요청에서 `hs_token`을 상수 시간으로 검증하고, 트랜잭션 ID를 중복 제거하며, 봇 자신의 이벤트를 무시하고 연결된 사용자의 프로젝트 권한을 적용합니다.

## 네트워크, 내부 CA 및 E2EE

- **사설 네트워크 및 폐쇄망 환경**: OneUptime은 HTTPS로 Matrix 홈서버에 직접 연결합니다. 내부 RFC 1918 서버의 경우 `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true`를 설정하거나 `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`에 호스트를 추가하세요.
- **내부 기업 PKI / 사용자 지정 CA**: 내부 CA 인증서를 사용하는 경우 Helm의 `ssl.trustedCaBundle` 또는 Docker Compose의 `NODE_EXTRA_CA_CERTS`를 구성하세요. [에어갭 설치](/docs/installation/air-gapped)를 참고하세요.
- **종단 간 암호화(E2EE)**: 표준 Client-Server API는 평문 `m.room.message`를 전송합니다. 봇 전용 인시던트 방은 암호화를 비활성화하거나, 모든 방에 E2EE가 필요하면 OneUptime과 홈서버 사이에 [Pantalaimon](https://github.com/matrix-org/pantalaimon) 프록시를 배치하세요.

## 문제 해결

| 증상 | 해결 방법 |
| --- | --- |
| **연결 테스트**가 `401` / `M_UNKNOWN_TOKEN`으로 실패 | 홈서버에서 봇 토큰을 재발급하고 **프로젝트 설정** > **워크스페이스** > **Matrix**에서 다시 연결하세요. |
| 게시 실패 (`403` / `M_FORBIDDEN`) | 대상 방에 봇을 초대하고 메시지 전송 및 초대 권한 레벨을 확인하세요. |
| 내부 홈서버 TLS 인증서 오류 | `ssl.trustedCaBundle`(Helm) 또는 `NODE_EXTRA_CA_CERTS`(Docker Compose)에 내부 CA를 추가하고 OneUptime을 재시작하세요. |
| 명령(`!ack`, `!resolve`, `!note`)이 응답하지 않음 | Appservice `url`과 `hs_token` 일치 여부, Synapse의 OneUptime HTTPS 도달 가능성, **사용자 설정** > **워크스페이스** > **Matrix** 연결 여부를 확인하세요. |
| 메시지를 복호화할 수 없음 | 봇이 직접 게시하는 인시던트 방은 비암호화 상태여야 하며, E2EE가 필요하면 Pantalaimon 프록시를 경유해야 합니다. |

## 다음 단계

:::cards
- [Slack](/docs/workspace-connections/slack): 워크스페이스 알림 규칙 조건 및 요약 전체 가이드.
- [Mattermost](/docs/workspace-connections/mattermost): 자체 호스팅 채팅 연동 레퍼런스.
- [에어갭 설치](/docs/installation/air-gapped): 내부 PKI와 프라이빗 레지스트리로 OneUptime을 오프라인 운영하기.
:::
