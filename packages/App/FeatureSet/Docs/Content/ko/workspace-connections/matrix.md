# Matrix

OneUptime을 모든 Matrix 홈서버(Synapse, Dendrite, Conduit)와 Element, Tchap, BwMessenger 같은 소버린 Matrix 생태계에 연결하세요. 인시던트, 경고, 에피소드, 예정된 유지 관리, 모니터, SLO 및 온콜 업데이트를 Matrix 방에 게시하고, 비공개 인시던트 워룸을 자동으로 만들고, 대응자를 초대하며, 봇 명령이나 반응으로 Matrix에서 바로 인시던트에 대응할 수 있습니다.

:::cards
- [Matrix 연결](#matrix-연결): 홈서버에 봇 계정을 만들고 프로젝트를 연결합니다.
- [내 계정 연결](#내-matrix-계정-연결): Matrix 사용자 ID를 연결하여 본인 권한으로 봇 명령을 실행합니다.
- [알림 규칙](#알림-규칙): 기존 방에 게시하거나 인시던트마다 전용 방을 생성합니다.
- [봇 명령 및 Appservice](#봇-명령-및-appservice): `!ack`, `!resolve`, `!note` 및 이모지 반응을 위해 Synapse 또는 Dendrite를 구성합니다.
- [네트워크, 내부 CA 및 E2EE](#네트워크-내부-ca-및-e2ee): 자체 호스팅 네트워크, 사용자 지정 CA 신뢰 및 방 암호화 안내.
:::

## 작동 방식

```mermaid title="OneUptime 이벤트에서 Matrix 방까지"
flowchart TB
    event["인시던트, 경고 또는 이벤트가<br/>생성되거나 변경됨"] --> rules{"조건이 일치하는<br/>알림 규칙"}
    rules -->|"각 건마다<br/>방 생성"| own["대응자가 초대된<br/>비공개 인시던트 방"]
    rules -->|"기존 방에 게시"| existing["기존 Matrix 방"]
    own --> message["서식 있는 메시지<br/>/_matrix/client/v3 경유"]
    existing --> message
    message -->|"대응자가 !ack, !resolve,<br/>!note로 답장하거나 반응"| change["Appservice가 그 사용자로서<br/>OneUptime에 이벤트 전달"]
```

두 가지 연결로 동작합니다.

- **프로젝트 연결**, 한 번만 설정합니다. 전용 Matrix 봇 사용자(예: `@oneuptime-bot:matrix.internal.gov`)를 쓰며, 그 액세스 토큰은 OneUptime 서버에 저장 시 암호화되어 보관됩니다. 이 봇이 표준 Matrix Client-Server API(`/_matrix/client/v3`)로 메시지를 게시하고, 워룸을 만들고, 대응자를 초대합니다.
- **개인 계정 연결**: 각 대응자는 다이렉트 메시지의 일회용 인증 링크로 자신의 Matrix 사용자 ID(`@alice:matrix.internal.gov`)를 연결합니다. 수신되는 명령과 반응은 OneUptime에서 그 대응자 본인의 프로젝트 권한으로 실행됩니다.

## 시작하기 전에

- **프로젝트를 연결할 수 있는 역할:** **프로젝트 소유자**, **프로젝트 관리자** 또는 **프로젝트 구성원**. 연결 해제에는 **프로젝트 소유자** 또는 **프로젝트 관리자**가 필요합니다.
- **Matrix 홈서버** (Synapse, Dendrite, Conduit 또는 관리형 Element, Tchap, BwMessenger 서버)에서 전용 봇 계정을 만들고 그 액세스 토큰을 얻을 수 있어야 합니다.
- **비암호화 인시던트 방** (봇이 운영하는 인시던트 방에 권장) 또는 홈서버 정책상 모든 방에 E2EE가 필수인 경우 Pantalaimon 같은 로컬 암호화 프록시.

OneUptime은 외부 클라우드 중계나 서드파티 의존성 없이 Matrix 홈서버와 직접 통신합니다.

## Matrix 연결

:::steps
### 홈서버에 전용 봇 계정 만들기

Matrix 홈서버에 전용 봇 사용자(예: `@oneuptime-bot:matrix.internal.gov`)를 등록하고 그 봇의 장기 액세스 토큰을 발급하세요. 사람이 쓰는 개인 계정은 재사용하지 마세요.

### 기존 방에 봇 초대

OneUptime이 게시해야 하는 모든 기존 Matrix 방에 봇 사용자를 초대합니다. OneUptime이 인시던트나 경고마다 자동으로 만드는 방에서는 봇이 이미 방 생성자이며 방에 그대로 남습니다.

### OneUptime에서 테스트 후 연결

**프로젝트 설정** > **워크스페이스** > **Matrix**를 엽니다. **연결 테스트**를 클릭하면 저장하지 않고 홈서버 URL(예: `https://matrix.internal.gov`)과 봇 액세스 토큰을 `/_matrix/client/v3/account/whoami`로 검증할 수 있습니다. 그런 다음 **Matrix 연결**을 클릭해 홈서버 URL과 봇 액세스 토큰을 입력하고, 필요하면 **추가 필드**를 펼쳐 다음을 설정합니다.

- **기본 방 공개 설정**: 자동 생성되는 인시던트 방을 **비공개(초대 전용)**(기본값) 또는 **공개**로 설정합니다.
- **웹 클라이언트 URL**: 사용하는 Element, Tchap 또는 BwMessenger 웹 URL(예: `https://element.internal.gov`). 설정하면 **Matrix에서 열기** 버튼이 `matrix.to` 대신 자체 클라이언트에서 방을 엽니다.
- **Appservice HS 토큰**: 봇 명령과 이모지 반응을 수신하려는 경우 필요한 Matrix Appservice 등록의 `hs_token`.

워크스페이스가 연결되기 전까지는 인시던트, 경고, 예정된 유지 관리, 모니터, 온콜 메뉴의 **워크스페이스** 섹션에 **워크스페이스 연결** 이 있으며, 이것도 여기로 연결됩니다.

### 알림 규칙 추가

**인시던트** > **워크스페이스** > **Matrix**(또는 경고, 모니터, 온콜, 예정된 유지 관리, 보안 이벤트, SLOs)에서 규칙을 만듭니다. **워크스페이스** 섹션에는 프로젝트가 연결한 채팅 워크스페이스만 표시되므로, **Matrix** 는 연결된 뒤에 나타납니다. [알림 규칙](#알림-규칙)을 참고하세요.
:::

봇 액세스 토큰과 Appservice `hs_token`은 OneUptime 서버에만 암호화 저장되며 브라우저로 반환되지 않습니다.

## 내 Matrix 계정 연결

본인 권한으로 봇 명령(`!ack`, `!resolve`, `!note`)을 실행하고, OneUptime이 자동 생성한 인시던트 방에 나를 초대할 수 있게 하려면 Matrix 사용자 ID를 연결하세요.

:::steps
### 인증 링크 요청

**사용자 설정** > **워크스페이스** > **Matrix**를 열고 **Matrix 계정 연결**을 클릭한 뒤 전체 Matrix 사용자 ID(예: `@alice:matrix.internal.gov`)를 입력합니다.

### Matrix 다이렉트 메시지에서 링크 열기

OneUptime이 다이렉트 메시지 방에 초대하고 그 방으로 인증 링크를 보냅니다. 링크마다 새 방이 만들어집니다. 15분 이내에 같은 브라우저에서 그 링크를 여세요.
:::

인증 링크는 1회용이며 요청한 브라우저 세션에 바인딩되고 15분 후 만료됩니다. OneUptime 세션과 Matrix 계정을 모두 제어하지 않는 한 누구도 다른 사람의 Matrix 계정을 연결할 수 없습니다.

## 알림 규칙

Matrix 알림 규칙은 **워크스페이스** > **Matrix** 아래의 7개 제품 모두에서 동작합니다: **인시던트**(인시던트 에피소드와 요약 포함), **경고**(경고 에피소드와 요약 포함), **예정된 유지 관리**, **모니터**, **온콜**, **보안 이벤트**, **SLOs**. 조건과 규칙의 자세한 내용은 [알림 규칙](/docs/workspace-connections/slack#알림-규칙)을 참고하세요.

- **기존 방**: 방 이름, 별칭(`#ops:matrix.internal.gov`) 또는 정규 방 ID(`!roomid:matrix.internal.gov`)를 쉼표로 구분해 입력합니다.
- **자동 생성 인시던트 방**: OneUptime은 인시던트, 경고, 에피소드 또는 유지 관리 이벤트마다 프로젝트의 기본 방 공개 설정(기본값은 초대 전용 비공개)으로 Matrix 방을 만들고, Matrix 계정을 연결한 대응자를 초대하며, 레코드 페이지에 **Matrix에서 열기** 버튼과 **Matrix 방** 멤버 카드를 추가합니다.
- **방 주제**: OneUptime이 인시던트, 경고, 에피소드 또는 유지 관리 이벤트를 위해 만드는 방은 주제에 레코드가 어떤 상태인지 보여 주고, 레코드가 바뀌면 함께 바뀝니다. Slack 채널의 주제와 같습니다. [채널 주제](/docs/workspace-connections/slack#채널-주제)를 참고하세요. 주제를 사람에게 맡기려면 규칙의 **대상** 단계에 있는 **추가 필드**에서 **채널 주제를 최신 상태로 유지**를 끄세요.
- **긴 설명**: 레코드를 알리는 메시지에는 그 설명 전체가 담깁니다. 긴 설명이 방에 올라오지 않게 하려면 규칙의 **메시지의 설명**에서 **처음 몇 줄** 또는 **설명 없음**을 고르세요. [메시지의 설명](/docs/workspace-connections/slack#메시지의-설명)을 참고하세요.
- **서식 있는 메시지**: OneUptime은 모든 업데이트를 일반 텍스트 `body`와 정제된 `org.matrix.custom.html` `formatted_body`로 함께 게시하며, 인용된 인시던트 제목이나 설명 속 `@room`을 무력화해 신뢰할 수 없는 텍스트가 방 전체에 알림을 보내지 않게 합니다.

## 봇 명령 및 Appservice

대응자가 Matrix 방에서 직접 인시던트를 인지·해결하거나 코멘트를 남길 수 있게 하려면 Synapse 또는 Dendrite에 OneUptime을 Matrix Application Service(Appservice)로 등록하세요.

### 지원되는 명령 및 반응

인시던트, 경고, 인시던트 에피소드 또는 경고 에피소드가 만들었거나 그에 연결된 모든 Matrix 방에서 사용할 수 있습니다.

| Matrix 동작 | OneUptime 처리 내용 |
| --- | --- |
| `!ack` / `!acknowledge` | 발신자 권한으로 연결된 인시던트, 경고 또는 에피소드를 인지 처리합니다. |
| `!resolve` | 발신자 권한으로 연결된 인시던트, 경고 또는 에피소드를 해결 처리합니다. |
| `!note <message>` | 연결된 인시던트, 경고 또는 에피소드에 비공개 내부 메모를 추가합니다. |
| `!help` | 지원되는 명령 목록을 방에 게시합니다. |
| 👀 또는 👍로 반응 | 연결된 인시던트, 경고 또는 에피소드를 인지 처리합니다. |
| ✅로 반응 | 연결된 인시던트, 경고 또는 에피소드를 해결 처리합니다. |

### Synapse Appservice 등록

무작위 `as_token`과 `hs_token`을 생성하고, 등록 파일을 Synapse 호스트에 저장한 뒤, 동일한 `hs_token`을 **프로젝트 설정** > **워크스페이스** > **Matrix**의 **추가 필드**에 입력하세요.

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

Synapse `homeserver.yaml`의 `app_service_config_files`에서 이 등록 파일을 참조하도록 추가하고 Synapse를 다시 로드하세요.

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime은 Appservice `hs_token`을 모든 `PUT /_matrix/app/v1/transactions/:txnId` 요청마다 상수 시간 비교로 검증하고, 트랜잭션 ID를 중복 제거하며, 루프를 막기 위해 봇 자신이 보낸 이벤트를 무시하고, 인시던트나 경고를 변경하기 전에 발신자가 연결한 OneUptime 프로젝트 권한을 적용합니다.

## 네트워크, 내부 CA 및 E2EE

- **사설 네트워크 및 폐쇄망 환경**: OneUptime은 HTTPS로 Matrix 홈서버에 직접 연결합니다. RFC 1918 / 내부 홈서버를 대상으로 하는 자체 호스팅 설치에서는 `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true`를 설정하거나 `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`에 홈서버 호스트를 추가하세요.
- **내부 기업 PKI / 사용자 지정 CA**: Matrix 홈서버가 내부 인증 기관(CA)이 발급한 인증서를 사용하는 경우 Helm의 `ssl.trustedCaBundle` 또는 Docker Compose의 `NODE_EXTRA_CA_CERTS`를 구성하세요. OneUptime의 아웃바운드 Matrix 클라이언트는 구성된 CA 번들을 자동으로 신뢰합니다. [에어갭 설치](/docs/installation/air-gapped)를 참고하세요.
- **종단 간 암호화(E2EE)**: Matrix의 표준 Client-Server API는 평문 `m.room.message` 이벤트를 게시합니다. 인시던트 방은 봇이 디바이스 키 관리 없이 네이티브로 읽고 게시할 수 있도록 OneUptime용으로 만든 인시던트 방의 방 암호화를 비활성화하세요. 보안 정책상 모든 방에 E2EE가 필요하다면(예: 엄격한 Tchap 또는 BwMessenger 스페이스) OneUptime과 홈서버 사이에 [Pantalaimon](https://github.com/matrix-org/pantalaimon)을 E2EE 지원 리버스 프록시로 배치하고 OneUptime의 **홈서버 URL**을 Pantalaimon으로 지정하세요.

## 문제 해결

| 증상 | 해결 방법 |
| --- | --- |
| **연결 테스트**가 `401` / `M_UNKNOWN_TOKEN`으로 실패 | 홈서버에서 봇의 액세스 토큰을 재발급하고 **프로젝트 설정** > **워크스페이스** > **Matrix**에서 다시 연결하세요. |
| 게시 실패 (`403` / `M_FORBIDDEN`) | 대상 Matrix 방에 봇 사용자를 초대하거나, 봇이 `m.room.message` 이벤트를 보내고 사용자를 초대할 수 있도록 방의 권한 레벨을 확인하세요. |
| 내부 홈서버 TLS 인증서 오류 | `ssl.trustedCaBundle`(Helm) 또는 `NODE_EXTRA_CA_CERTS`(Docker Compose)에 내부 CA 인증서를 추가하고 OneUptime을 재시작하세요. |
| 봇 명령(`!ack`, `!resolve`, `!note`)이 응답하지 않음 | Appservice `url`과 `hs_token`이 **프로젝트 설정** > **워크스페이스** > **Matrix**의 설정과 일치하는지 확인하고, Synapse가 HTTPS로 OneUptime에 도달할 수 있는지 확인하며, 대응자가 **사용자 설정** > **워크스페이스** > **Matrix**에서 자신의 Matrix 사용자 ID를 연결했는지 확인하세요. |
| 메시지를 복호화할 수 없음 | 봇이 직접 게시하는 인시던트 방은 비암호화 상태여야 합니다. 그렇지 않으면 트래픽이 Pantalaimon 같은 E2EE 데몬을 거쳐야 합니다. |

## 다음 단계

:::cards
- [Slack](/docs/workspace-connections/slack): 워크스페이스 알림 규칙 조건 및 요약 전체 가이드.
- [Mattermost](/docs/workspace-connections/mattermost): 자체 호스팅 채팅 연동 레퍼런스.
- [에어갭 설치](/docs/installation/air-gapped): 내부 PKI와 프라이빗 레지스트리로 OneUptime을 오프라인 운영하기.
:::
