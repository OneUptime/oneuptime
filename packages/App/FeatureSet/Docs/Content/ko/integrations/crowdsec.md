# CrowdSec

[CrowdSec](https://www.crowdsec.net/)이 경고를 발생시키는 즉시 OneUptime의 보안 이벤트에서 받고, 프로젝트의 차단 목록에 있는 주소를 CrowdSec으로 차단하며, CrowdSec이 밴하는 주소와 이벤트를 대조합니다. CrowdSec 자체 알림 플러그인이 각 경고를 CrowdSec 연결로 보내고, 연결은 CrowdSec의 탐지로부터 케이스를 엽니다. 차단을 켜면 OneUptime은 차단한 각 주소와 네트워크를 CrowdSec의 Local API를 통해 밴하고, 바운서가 캡차를 표시할 수 있는 곳에서는 캡차로 챌린지하며, Local API를 읽는 모든 바운서가 이를 적용합니다. CrowdSec이 자체적으로 내 주소 중 하나를 밴하면 OneUptime이 즉시 알려 줍니다. 위협 인텔리전스 피드는 바운서처럼 CrowdSec의 결정을 읽으므로, CrowdSec이 다른 곳에서 밴한 주소에서 온 로그인이나 VPN 세션도 일치합니다.

:::cards
- [연결 설정](#연결-설정): 연결, 그리고 CrowdSec의 경고를 그 연결로 보내는 알림.
- [받는 내용](#받는-내용): 각 CrowdSec 경고가 보안 이벤트가 되는 방식.
- [CrowdSec으로 주소 차단](#crowdsec으로-주소-차단): 차단 목록에 있는 주소와 네트워크를 CrowdSec에서 밴하거나 캡차로 챌린지합니다.
- [자체 CA와 인증서를 쓰는 머신](#자체-ca-뒤의-local-api): 자체 CA가 서명한 Local API에 연결하고, TLS 인증서로 로그인합니다.
- [CrowdSec이 내 주소를 밴할 때](#crowdsec이-내-주소-중-하나를-밴할-때): 열리는 케이스와 해결 방법.
- [CrowdSec 결정 읽기](#crowdsec-결정-읽기): CrowdSec이 밴하는 주소를, 커뮤니티 차단 목록을 포함해 위협 인텔리전스 피드로.
- [CrowdSec 차단 목록 읽기](#crowdsec-차단-목록-읽기): CrowdSec Console이 제공하는 목록을 위협 인텔리전스 피드로.
- [문제 해결](#문제-해결): 각 오류의 의미와 바꿔야 할 점.
:::

## 작동 방식

```mermaid title="CrowdSec 경고에서 보안 이벤트까지"
flowchart TB
    crowdsec["CrowdSec이<br/>경고 발생"] --> profile["프로필이 경고를<br/>oneuptime 알림으로<br/>보냄"]
    profile --> post["http 플러그인이<br/>경고를 연결로<br/>전송"]
    post --> event["Detection<br/>Finding으로 저장"]
```

CrowdSec의 Local API는 프로필이 알림으로 보내는 각 경고를 그 알림의 플러그인에 넘깁니다. 연결의 알림은 CrowdSec의 `http` 플러그인을 씁니다. 이 플러그인은 경고를 CrowdSec 고유의 JSON 그대로, 수집 키와 함께 연결을 지정해 보안 이벤트 수집 엔드포인트로 POST합니다. OneUptime은 이를 [OCSF](https://schema.ocsf.io/) Detection Finding 이벤트(클래스 `2004`)로 저장하고, 탐지 규칙과 대조하며, 연결의 **케이스를 여는 기준** 이상인 CrowdSec 자체 탐지마다 케이스를 엽니다. 폴링은 없습니다. 경고는 CrowdSec이 발생시킨 지 몇 초 만에 도착합니다.

## 사전 요건

- OneUptime에서 프로젝트 소유자, 프로젝트 관리자 또는 보안 관리자 역할. 보안 구성원과 보안 뷰어는 연결을 볼 수 있지만 변경할 수는 없습니다.
- CrowdSec 1.5 이상과 그 Local API, 그리고 함께 제공되는 `http` 알림 플러그인. 이 페이지는 CrowdSec v1.8.2를 기준으로 작성되었습니다.
- CrowdSec의 Local API를 실행하는 호스트에서 OneUptime으로 나가는 HTTPS.
- 주소도 차단하려면: OneUptime이 도달할 수 있는 Local API와, 비밀번호나 TLS 클라이언트 인증서를 쓰는 OneUptime용 머신([CrowdSec으로 주소 차단](#crowdsec으로-주소-차단) 참고).
- CrowdSec의 결정을 읽으려면: OneUptime이 도달할 수 있는 Local API와, OneUptime용 바운서([CrowdSec 결정 읽기](#crowdsec-결정-읽기) 참고).

## 연결 설정

:::steps
### OneUptime에서 연결 추가

**제품 → 보안 이벤트 → 연결**(`/dashboard/{projectId}/security-events/connections`)을 열고 **연결 추가**를 클릭한 다음, **CrowdSec**을 선택하고 **다음**을 클릭합니다. 경고만 받으려면 아래 표의 설정을 모두 비워 둡니다. 주소도 차단하려면 설정을 채웁니다.

### 저장하기 전에 테스트

**저장하기 전에 테스트** 아래의 **이 설정 테스트**를 클릭합니다. Local API가 설정되지 않았으면 테스트는 그렇다고 알리고 아무 곳에도 연결하지 않습니다. 설정되어 있으면 Local API에 도달해 머신으로 로그인하며, 아무것도 저장하지 않습니다. 그런 다음 **다음**을 클릭하고, **경고** 단계에서 연결에 **이름**을 지정하고, **케이스를 여는 기준**을 고른 뒤 만듭니다.

### CrowdSec 호스트에 알림 저장

연결을 만들면 연결의 **경고 보내기**가 열리며, 나중에 연결 행에서 다시 열 수 있습니다. **수집 키 선택**에서 키를 고른 다음, 키와 연결이 채워진 상태로 표시되는 알림을 CrowdSec의 Local API를 실행하는 호스트에 저장합니다:

```yaml title="/etc/crowdsec/notifications/oneuptime.yaml"
type: http
name: oneuptime

# info or quieter: at debug, CrowdSec logs each request's headers.
log_level: info

format: |
  {{.|toJson}}

url: https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=crowdsec
method: POST
headers:
  Content-Type: application/json
  x-oneuptime-token: YOUR_INGESTION_TOKEN
```

### 프로필의 경고를 이 알림으로 보내기

`/etc/crowdsec/profiles.yaml`에서, OneUptime이 경고를 받아야 하는 각 프로필의 `notifications`에 `oneuptime`을 추가한 다음 CrowdSec을 다시 로드합니다:

```yaml title="/etc/crowdsec/profiles.yaml"
notifications:
  - oneuptime
```

```bash
sudo systemctl reload crowdsec
```

### 테스트 경고 보내기

```bash
sudo cscli notifications test oneuptime
```

**경고 보내기**는 경고가 도착하면 알려 주고, **경고 보기**는 보안 이벤트에서 그 경고를 엽니다. 심각도가 Informational인 이벤트이며, 케이스를 열지 않습니다.
:::

| 설정 | 입력할 값 |
| --- | --- |
| **Local API의 URL** | 주소를 차단할 때만: OneUptime이 CrowdSec의 Local API에 도달하는 곳입니다. 예: `https://crowdsec.example.com:8080`. 네트워크를 건너는 곳에서는 항상 `https`를 쓰세요. |
| **머신 ID** | 주소를 차단할 때만: OneUptime이 비밀번호로 로그인할 머신으로, CrowdSec 호스트에서 `sudo cscli machines add oneuptime --auto -f -`로 추가합니다. 인증서로 로그인하는 머신에는 필요하지 않습니다. |
| **CrowdSec으로 주소 차단** | 새 연결에서는 꺼져 있습니다. 켜면 차단 목록에 있는 주소, 범위, 네트워크를 CrowdSec에서 밴하며, Local API의 URL과 머신이 필요합니다([CrowdSec으로 주소 차단](#crowdsec으로-주소-차단) 참고). |
| **캡차로 챌린지** | 새 연결에서는 꺼져 있습니다. 켜면 챌린지가 CrowdSec의 캡차 결정이 됩니다. 바운서가 캡차를 표시할 수 있을 때만 켜세요. 방화벽 바운서는 표시할 수 없어 주소를 통과시킵니다([캡차로 챌린지](#캡차로-챌린지) 참고). |
| **머신 비밀번호** | 주소를 차단할 때만: `cscli`가 머신에 대해 출력한 비밀번호. 인증서로 로그인하는 머신이면 비워 둡니다. 암호화되며, API가 반환하지 않고, 다시 표시되지 않습니다. 연결의 **자격 증명 업데이트**로 교체합니다. |
| **CA 인증서** | **추가 필드** 아래에 있는 선택 항목: Local API의 인증서를 자체 CA가 서명했을 때 그 CA의 인증서(PEM). 그러면 OneUptime이 이 인증서로 Local API의 인증서를 검증합니다([자체 CA 뒤의 Local API](#자체-ca-뒤의-local-api) 참고). |
| **클라이언트 인증서** | **추가 필드** 아래에 있는 선택 항목: 비밀번호 대신 TLS 인증서로 로그인하는 머신의 인증서(PEM). |
| **클라이언트 키** | **추가 필드** 아래에서 클라이언트 인증서와 함께 입력: 그 개인 키(PEM)로, 암호문이 없어야 합니다. 비밀번호처럼 암호화됩니다. |

**경고** 단계에는 선택 사항인 **설명**과, 켜진 상태로 시작하는 **활성화됨**도 있습니다. 활성화되지 않은 연결은 받은 경고를 이벤트로 보관하며, 그로부터 케이스를 열지 않습니다.

컨테이너에서는 알림을 `/etc/crowdsec/notifications/`에 마운트된 폴더에 두며, 컨테이너를 재시작하면 읽어 들입니다. Kubernetes 설치에서는 Helm 값의 `config.notifications` 아래에 알림을 지정하고, `profiles.yaml`은 그 옆의 `config` 아래에 둡니다.

## 받는 내용

CrowdSec이 보내는 각 경고는 공급업체와 제품이 `CrowdSec`인 Detection Finding 이벤트 하나(OCSF 클래스 `2004`)가 됩니다:

| CrowdSec 필드 | OneUptime 열 |
| --- | --- |
| `uuid`, 또는 이것이 없는 경고는 그 해시 | 이벤트 UID. 중복을 걸러 내는 기준이기도 합니다 |
| `stop_at`, 또는 `start_at` | 이벤트 시각 |
| `scenario` | 규칙 ID와 규칙 이름: CrowdSec Hub에 있는 시나리오의 제목, 또는 그 이름 |
| `source.ip`, 또는 `Ip` 경고의 `source.value` | 주체 IP |
| 경고나 그 이벤트의 `target_fqdn` 또는 `target_host`, 없으면 이벤트가 가리키는 `machine` | 대상 호스트 |
| `target_user`, `target_uri` | 대상 사용자와 리소스 |
| 첫 번째 결정의 `type` | 상태: 밴이면 `Blocked`, 캡차면 `Challenge`, 결정이 없거나 시뮬레이션 모드면 `Logged` |
| 시나리오의 행위 | 심각도, 그리고 그 MITRE ATT&CK 전술과 기법 |
| `source.cn`, `source.as_name`, `events_count` 같은 그 밖의 모든 것 | `attributes`: 점 구분 키로 펼친 경고의 필드, 처음 10개 이벤트 전체, 그리고 `crowdsec.` 아래의 OneUptime 해석 |

CrowdSec 경고에는 자체 심각도가 없으므로, OneUptime은 CrowdSec Hub가 붙이는 레이블(`ssh:bruteforce`, `http:exploit`)에 따라 시나리오가 탐지하는 것에서 심각도를 정합니다:

| 행위 | 심각도 |
| --- | --- |
| CVE나 AppSec 구성 요소가 차단한 것 같은 익스플로잇, 또는 공격자가 침투한 뒤 하는 일 | High |
| 무차별 대입, 서비스 거부, 사기, 불가능한 로그인, 또는 OneUptime이 분류할 수 없는 행위 | Medium |
| 스캔, 프로브, 크롤링, 봇, 스팸, 클라우드 감사에서 나온 변경 | Low |
| CrowdSec 자체 테스트 시나리오 | Informational |

**케이스를 여는 기준**이 **높음 이상**이면 CrowdSec의 익스플로잇은 케이스를 열고, 스캐너와 비밀번호 추측자에 대한 일상적인 밴은 탐지 규칙을 위한 이벤트로 남습니다. 케이스를 여는 것은 CrowdSec 자체 탐지뿐입니다. 누군가 `cscli`나 CrowdSec Console에서 추가한 결정, CrowdSec 차단 목록에 있는 주소, 테스트 경고, 그리고 되돌아온 OneUptime 자체 밴은 심각도가 Informational이며, 케이스를 열지 않습니다. `cscli notifications reinject`처럼 두 번 보낸 경고는 한 번만 저장됩니다.

## CrowdSec으로 주소 차단

연결에서 **CrowdSec으로 주소 차단**을 켜면 프로젝트의 [차단 목록](/docs/telemetry/security-cases#차단-목록)에 있는 주소, 범위, 네트워크가 CrowdSec에서 밴됩니다. 그 Local API를 읽는 모든 바운서(방화벽, nginx, Traefik 바운서 등)는 CrowdSec 자체 밴을 차단하듯이 자신이 실행되는 곳에서 주소나 범위를 차단합니다. 차단은 차단 목록이 적용되는 다른 모든 곳과 같은 승인, 같은 자동 대응 한도, 같은 **차단 해제**를 거칩니다.

새 연결에서는 이 스위치가 꺼져 있습니다. 켜려면 다음과 같이 합니다.

1. CrowdSec 호스트에서 OneUptime용 머신을 추가합니다. 이 명령은 머신의 비밀번호를 출력합니다:

   ```bash
   sudo cscli machines add oneuptime --auto -f -
   ```

2. OneUptime이 Local API에 도달할 수 있게 합니다. Local API는 따로 지정하지 않으면 `127.0.0.1:8080`에서 수신 대기합니다. CrowdSec의 `config.yaml`에서 `api.server.listen_uri`를 설정하고, Local API를 TLS로 또는 `https` 프록시 뒤에서 제공하며, 방화벽에서 OneUptime의 주소를 허용합니다.
3. 연결을 편집해 **Local API의 URL**과 **머신 ID**를 채우고, 비밀번호를 **머신 비밀번호**에 넣고, **CrowdSec으로 주소 차단**을 켠 다음 저장합니다. TLS 인증서로 로그인하는 머신은 대신 **클라이언트 인증서**와 **클라이언트 키**를 입력합니다([TLS 인증서로 로그인](#tls-인증서로-로그인) 참고). 그러면 **연결 테스트**가 아무것도 바꾸지 않고 머신이 로그인해 OneUptime의 밴을 읽는지 확인합니다.

밴이 만들어지고 끝나는 방식:

- 각 차단은 `cscli decisions add`가 만드는 것과 같은 방식으로, 시나리오 `oneuptime/blocklist` 아래에 만들어지는 밴 결정 하나입니다. CrowdSec은 이를 수동 결정으로 보관하므로, 수동 결정을 공유하지 않는 한 CrowdSec의 Central API와 공유되지 않습니다. OneUptime은 자신의 밴만 읽고 제거하며, 사람이나 CrowdSec이 만든 밴은 건드리지 않습니다.
- 종료 시각이 있는 차단은 정확히 그 시각까지의 밴이며, 그때 CrowdSec이 OneUptime의 도달 여부와 관계없이 스스로 해제합니다. 해제할 때까지 이어지는 차단은 7일짜리 밴으로, 남은 기간이 3일 이하가 되면 갱신되므로, OneUptime이 더 이상 유지하지 않는 밴은 일주일 안에 끝납니다.
- **차단 해제**는 1분 안에 밴을 제거합니다. CrowdSec에서 `cscli decisions delete`나 flush로 제거된 밴은 차단이 지속되는 동안 몇 분 안에 다시 만들어집니다.
- CrowdSec의 허용 목록 중 하나에 있는 주소나 범위는 밴되지 않습니다. 차단에는 그곳에서 적용되지 않았다고 허용 목록의 이름과 함께 표시되며, 이미 만든 밴은 허용 목록에 주소가 들어가는 즉시 제거됩니다.
- **신뢰할 수 있는 프록시**, 로드 밸런서, 엣지 같은 프로젝트 자체의 주소는 CrowdSec을 포함해 어디에서도 차단되지 않습니다. CrowdSec이 자체적으로 그중 하나를 밴하면 OneUptime이 알려 줍니다([CrowdSec이 내 주소 중 하나를 밴할 때](#crowdsec이-내-주소-중-하나를-밴할-때) 참고).
- 도메인, URL, 파일은 CrowdSec으로 보내지 않습니다.

Local API에 도달할 수 없으면 CrowdSec에서는 아무것도 바뀌지 않습니다. CrowdSec이 가진 밴은 그대로 남고, 기한이 되면 끝납니다. **차단 목록**의 **적용 위치**는 CrowdSec이 각 차단을 마지막으로 유지한 시각과 무엇으로 유지하는지를 알려 주며, OneUptime은 1분 뒤 다시 시도하고, 그 뒤로는 매번 두 배씩 더 기다려 최대 30분까지 기다립니다. 새 차단은 만들 수 있을 때까지 기다립니다.

### 캡차로 챌린지

챌린지(캠페인의 **이 네트워크에 챌린지 적용**, 케이스의 **대신 챌린지**, 챌린지하는 자동 대응 정책)는 연결에서 **캡차로 챌린지**를 켜면 CrowdSec의 `captcha` 결정이 됩니다. 밴과 같은 방식으로 만들어지고, 다시 읽히고, 갱신되고, 해제됩니다. 캡차를 표시하는 바운서는 일부뿐입니다.

| 바운서 | `captcha` 결정에 대한 동작 |
| --- | --- |
| nginx, OpenResty | 캡차 제공자의 키(`CAPTCHA_PROVIDER`, `SITE_KEY`, `SECRET_KEY`)가 있으면 캡차를 표시합니다. 그 전까지는 `FALLBACK_REMEDIATION`에 지정된 대로 동작하며, 바꾸지 않았다면 밴합니다. |
| Traefik | 캡차 제공자(`captchaProvider`, `captchaSiteKey`, `captchaSecretKey`)가 설정되면 캡차를 표시하고, 그 전까지는 주소를 밴합니다. |
| Cloudflare Worker | `actions`에 `captcha`가 포함된 각 존에서 Cloudflare Turnstile을 표시합니다. |
| 방화벽 | 아무것도 하지 않습니다. 밴만 적용하며(`supported_decisions_types: [ban]`), 주소를 통과시킵니다. |

스위치가 꺼져 있으면 CrowdSec에서 챌린지가 적용되지 않으며, 그 **적용 위치**에 바꾸는 방법이 표시됩니다. 챌린지를 유지할 수 없는 곳에서 차단으로 대체하는 자동 대응 정책의 챌린지는 그곳에서 대신 밴이 됩니다.

### AS 기준 네트워크

캠페인의 **이 네트워크에 챌린지 적용**이 챌린지하는 것처럼 AS 기준의 네트워크 전체는 CrowdSec에서 범위가 `AS`인 결정이 되며, 값은 번호뿐입니다(`AS64500`이면 `64500`). **캡차로 챌린지**가 켜져 있으면 캡차이고, 네트워크를 차단하면 밴입니다. 주소의 결정과 같은 방식으로 다시 읽히고, 갱신되고, 해제됩니다. 이를 적용하는 것은 Local API에 AS 결정을 요청하는 바운서뿐이며, 예를 들어 각 요청의 AS를 대조하는 Cloudflare Worker 바운서가 있습니다. 방화벽, nginx, OpenResty, Traefik 바운서는 주소와 범위만 읽으며, 차단의 **적용 위치**에 그렇게 표시됩니다.

## 자체 CA 뒤의 Local API

Local API가 자체 CA가 서명한 인증서를 제공하면(CrowdSec `config.yaml`의 `api.server.tls.cert_file`), 그 CA의 인증서를 **자격 증명** 단계의 **추가 필드** 아래에 있는 **CA 인증서**에 붙여 넣고, `https`로 시작하는 **Local API의 URL**을 지정합니다. 그러면 OneUptime은 그 CA만을 기준으로 Local API의 인증서를 검증하며, 이름과 유효 기간도 계속 확인하고, 검증을 건너뛰지 않습니다. 지정하지 않으면 Local API의 인증서는 OneUptime이 모든 요청에서 신뢰하는 CA를 기준으로 검증됩니다.

### TLS 인증서로 로그인

머신은 비밀번호 대신 TLS 클라이언트 인증서로 로그인할 수 있으며, 이것이 CrowdSec의 mTLS입니다. `cscli` 명령으로 추가하지 않습니다. 다음 조건을 만족하면 Local API가 처음 로그인할 때 이미 검증된 머신을 `<the certificate's CN>@<OneUptime's address>`로 만듭니다.

- `config.yaml`의 `api.server.tls.ca_cert_path`가 인증서를 서명한 CA를 가리킵니다.
- 인증서의 OU가 `api.server.tls.agents_allowed_ou`에 나열된 것 중 하나입니다. 바꾸지 않았다면 `agent-ou`입니다.

예를 들어 CA의 인증서와 키로 다음과 같이 만듭니다.

```bash
printf 'extendedKeyUsage=clientAuth\n' > client.ext
openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout oneuptime.key -out oneuptime.csr -subj "/OU=agent-ou/CN=oneuptime"
openssl x509 -req -in oneuptime.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 365 -extfile client.ext -out oneuptime.crt
```

`oneuptime.crt`를 **클라이언트 인증서**에, `oneuptime.key`를 **클라이언트 키**에 붙여 넣고, **머신 ID**와 **머신 비밀번호**는 비워 둔 채 저장합니다. OneUptime은 둘 다 비밀번호처럼 보관합니다. 암호화되며 API가 반환하지 않습니다. 암호문이 있는 키는 거부되므로 `openssl pkey -in oneuptime.key -out oneuptime-plain.key`로 암호문 없이 저장하세요. **연결 테스트**는 Local API가 어떤 머신으로 로그인시켰는지 알려 줍니다.

## CrowdSec이 내 주소 중 하나를 밴할 때

OneUptime은 프로젝트가 자신의 것으로 신뢰하는 주소(**신뢰할 수 있는 프록시**, 로드 밸런서, 엣지, 프로브, 프로젝트의 레코드가 가리키는 주소)를 CrowdSec에서든 어디에서든 차단하지 않습니다. 하지만 CrowdSec은 자체적으로 결정을 내립니다. 내 프록시가 전달하는 트래픽에서 발동한 시나리오가 프록시의 주소를 밴할 수 있으며, 그러면 모든 바운서가 그 뒤에 있는 모든 사용자를 차단합니다.

CrowdSec이 보낸 경고에 그런 주소 중 하나에 대한 결정(CrowdSec 자체, 사람, 목록이 내린 결정)이 있으면 OneUptime이 즉시 알려 줍니다.

- 경고의 보안 이벤트는 `CrowdSec banned your own address 203.0.113.10.`처럼 그 사실로 시작하고, 그 주소가 무엇인지 알려 줍니다. 그 `oneuptime.crowdsec.own_address` 속성이 주소를 가리킵니다.
- 연결의 **케이스를 여는 기준**과 관계없이 심각도 High의 별도 케이스가 열리며, 열려 있는 동안 그 주소에 대한 이후의 밴도 여기에 합쳐집니다. 활성화되지 않은 연결은 케이스를 열지 않습니다.
- 보안 관리자(없으면 프로젝트 소유자)에게 케이스 링크가 이메일로 전송됩니다.

사설 주소는 신뢰할 수 있는 프록시 범위처럼 레코드 중 하나가 가리킬 때만 해당됩니다. CrowdSec 자체 `crowdsecurity/whitelists`는 기본적으로 사설 범위를 제외합니다. 주소를 보호하는 대상은 케이스를 읽는 모든 사람이 볼 수 있는 경우에만 표시되므로, 호스트나 클라우드 리소스의 이름은 생략됩니다.

케이스의 **대응 계획**에 해결 방법이 있습니다.

1. **CrowdSec 밴 해제**는 누가 내렸든 그 주소에 대해 유효한 모든 결정을 연결을 통해 종료합니다. **CrowdSec으로 주소 차단**이 켜져 있으면 프로젝트 소유자, 프로젝트 관리자, 보안 관리자가 클릭 한 번으로 실행할 수 있습니다. 그렇지 않으면 단계에 CrowdSec 호스트에서 실행할 명령이 표시됩니다.

   ```bash
   sudo cscli decisions delete --ip 203.0.113.10
   ```

2. CrowdSec 호스트에서 주소를 허용 목록에 추가해(CrowdSec 1.6.8 이상) 다시는 밴되지 않게 합니다. 추가하면 그 주소에 대한 CrowdSec의 결정도 즉시 해제됩니다.

   ```bash
   sudo cscli allowlists create oneuptime-own-addresses -d "Your own addresses, from OneUptime"
   sudo cscli allowlists add oneuptime-own-addresses 203.0.113.10 -d "Your own address, from OneUptime"
   ```

주소가 프록시의 것이라면 CrowdSec은 프록시의 요청을 프록시 자신의 요청으로 읽었기 때문에 밴한 것입니다. 프록시 뒤의 웹 서버가 각 요청의 클라이언트 주소(`X-Forwarded-For`)를 로그에 남기게 해서 CrowdSec이 클라이언트를 판단하게 하세요.

## CrowdSec 결정 읽기

소스가 **CrowdSec 결정** 인 [위협 인텔리전스 피드](/docs/telemetry/threat-intelligence)는 Local API가 보유한 결정을 그 바운서 중 하나처럼 읽고, 나머지 이벤트를 그 결정과 대조합니다. CrowdSec이 밴하는 주소에서 온 로그인, VPN 세션, 플로는 CrowdSec이 본 적이 없어도 일치합니다. 누가 내린 결정이든 모든 결정을 읽습니다. CrowdSec 자체 탐지, Security Engine만 받는 커뮤니티 차단 목록, Console과 Console이 구독하는 차단 목록, 그리고 `cscli decisions add`를 실행한 사람의 결정입니다.

:::steps
### OneUptime용 바운서 추가

CrowdSec 호스트에서 OneUptime 전용 바운서를 추가합니다. 이 명령이 그 API 키를 출력합니다:

```bash
sudo cscli bouncers add oneuptime-threat-intel
```

바운서의 키는 결정을 읽기만 합니다. 다른 바운서의 키를 절대 재사용하지 마세요. Local API는 각 바운서가 결정을 어디까지 받았는지 기억하므로, 한 키를 두 곳에서 읽으면 각자 상대방에게 보낸 것을 놓치게 됩니다.

### OneUptime이 Local API에 도달하게 하기

Local API는 따로 지정하지 않으면 `127.0.0.1:8080`에서 수신 대기합니다. CrowdSec의 `config.yaml`에서 `api.server.listen_uri`를 설정하고, Local API를 TLS로 또는 `https` 프록시 뒤에서 제공하며, 방화벽에서 OneUptime의 주소를 허용합니다. 피드는 Local API의 인증서를 OneUptime이 모든 요청에서 신뢰하는 CA를 기준으로 검증하며, 자체 CA 인증서는 받지 않습니다. 자체 CA가 서명한 Local API는 피드가 아니라 연결이 읽습니다([자체 CA 뒤의 Local API](#자체-ca-뒤의-local-api) 참고).

### 피드 만들기

**제품 → 보안 이벤트 → 탐지 → 위협 인텔리전스**를 열고, **위협 인텔리전스 피드 만들기**를 클릭한 다음 **CrowdSec 결정**을 고르고, **Local API의 URL**(바운서의 `api_url`과 같음)과 **바운서 API 키**를 입력합니다. 새 CrowdSec 피드는 5분마다 읽습니다.
:::

피드가 결정을 읽는 방식:

- 결정 스트림 `GET /v1/decisions/stream`을 통해 바운서처럼 읽습니다. 첫 폴링과 하루에 한 번은 유효한 모든 결정을 읽고(`startup=true`), 그 사이에는 마지막 폴링 이후 바뀐 것을 읽습니다. 주소와 범위에 대한 모든 결정(`dedup=false`)을 요청하며, OneUptime 자체의 결정은 요청하지 않습니다(`scenarios_not_containing=oneuptime/`).
- 각 결정은 시나리오를 이름으로 하는 지표가 되며, 결정이 지속되는 동안 유효합니다. 결정이 끝나면 폴링 여부와 관계없이 더 이상 일치하지 않습니다. `cscli decisions delete`로 삭제한 결정은 다음 폴링부터 일치하지 않습니다.
- Console의 차단 목록이 만드는 것과 같은 범위의 결정에는 그 안의 모든 주소가 일치합니다. CrowdSec이 어디에도 적용하지 않는 시뮬레이션 중인 결정은 읽지 않습니다.
- [CrowdSec으로 주소 차단](#crowdsec으로-주소-차단)이 켜져 있을 때 시나리오 `oneuptime/blocklist` 아래에 만들어지는 OneUptime 자체의 밴은 지표로 다시 읽히지 않으므로, 차단이 그 자신을 다시 차단하는 인텔리전스로 되돌아오는 일은 없습니다.
- 폴링이 실패하면 Local API가 이미 바운서의 읽기 위치를 옮겼을 수 있으므로, 다음 폴링은 모든 결정을 다시 읽습니다. 새 **Local API의 URL**이나 **바운서 API 키**를 넣은 뒤의 첫 폴링도 마찬가지입니다.

결정은 CrowdSec의 것입니다. Security Engine이 받는 것을 자체 도구에서 쓸 수는 있지만 다른 곳에 넘길 수는 없습니다. 피드의 지표는 그 피드가 속한 프로젝트의 이벤트와만 대조되며, 다른 프로젝트와 공유되지 않습니다.

## CrowdSec 차단 목록 읽기

CrowdSec Console은 조직이 구독하는 차단 목록을 Raw IP List 연동으로 제공합니다. 한 줄에 주소 하나이며, 사용자 이름과 비밀번호로 보호됩니다. [위협 인텔리전스 피드](/docs/telemetry/threat-intelligence)가 이를 읽고 이벤트와 대조합니다:

1. CrowdSec Console에서 Raw IP List 연동을 만듭니다. IP 집계(IP aggregation)는 켜 둔 채로 두어도 됩니다. 집계가 만드는 `198.51.100.0/24` 같은 범위에는 그 안의 모든 주소가 일치합니다. 연동의 엔드포인트, 사용자 이름, 비밀번호를 복사합니다.
2. OneUptime에서 **제품 → 보안 이벤트 → 탐지 → 위협 인텔리전스**를 열고, **위협 인텔리전스 피드 만들기**를 클릭한 다음 **지표 목록**을 고릅니다.
3. 엔드포인트를 **목록 URL**에 붙여 넣고, **로그인** 아래에서 **사용자 이름과 비밀번호**를 고른 다음 둘 다 붙여 넣습니다. 하루에 한 번만 다운로드할 수 있는 CrowdSec Community 플랜에서는 **폴링 간격(분)** 을 `1440`으로 설정합니다.

목록은 CrowdSec의 것입니다. 자체 도구에서 쓸 수는 있지만 다른 곳에 넘길 수는 없습니다. OneUptime은 자체 목록을 제공하지 않습니다.

## 연결 테스트

연결 행의 **연결 테스트**와 양식의 **이 설정 테스트**는 백그라운드 워커가 아니라 API 프로세스에서 실행됩니다. 다음 검사를 순서대로 실행합니다:

| 검사 | 확인하는 내용 |
| --- | --- |
| **구성** | 설정이 모두 비어 있거나, Local API와 머신 하나(ID와 비밀번호, 또는 클라이언트 인증서와 키)를 지정하고 형식이 올바른지 확인합니다. 각 인증서는 PEM이어야 하고, 클라이언트 키는 그 인증서의 키여야 하며, `https`로 사용되어야 합니다. 이것이 실패하면 아무 곳에도 연결하지 않습니다. |
| **Reach CrowdSec's Local API** | `GET /health`가 응답하고, `https`이면 인증서가 유효한지 확인합니다. **CA 인증서**를 지정했다면 그것으로 서명되어 있어야 합니다. Local API가 설정되지 않았으면 검사는 연결이 경고만 받는다고 알리고, 다음 세 검사는 실행되지 않습니다. |
| **Sign in to the Local API** | `POST /v1/watchers/login`이 머신과 그 비밀번호 또는 클라이언트 인증서를 받아들이고, 로그인한 머신을 알려 줍니다. |
| **Read CrowdSec's allowlists** | `GET /v1/allowlists`가 응답하는지, 그리고 허용 목록에 주소와 범위가 몇 개 있는지. 허용 목록이 없는 1.6.8보다 오래된 Local API는 통과합니다. |
| **Block with CrowdSec** | **CrowdSec으로 주소 차단**이 켜져 있을 때만: 머신이 OneUptime의 결정을 다시 읽을 수 있는지, 그리고 몇 개가 유효한지. 아무것도 바꾸지 않습니다. |
| **Background workers**, **Security event storage** | OneUptime 쪽: 차단을 CrowdSec에 반영하는 Worker 큐의 작업을 가져가는 프로세스가 있고, CrowdSec의 경고가 저장되는 보안 이벤트 저장소가 응답하는지. |
| **Alerts received** | 저장된 연결의 경우: 마지막 경고가 도착한 시각. 아직 하나도 없으면 경고이며, 테스트 경고를 보내는 방법을 함께 알려 줍니다. |

테스트는 아무것도 밴하거나 제거하지 않습니다. **보고서 복사**는 비밀번호나 토큰 없이 체크리스트를 JSON으로 복사합니다.

## 문제 해결

연결의 **상태**는 첫 경고가 도착할 때까지 **경고 대기 중**, 그 뒤로는 다음 경고가 얼마나 늦게 오든 **경고 수신 중**으로 표시됩니다. **케이스 일시 중지됨**은 연결이 활성화되지 않았다는 뜻입니다. CrowdSec은 플러그인이 받은 응답을 자체 로그 `/var/log/crowdsec.log`에 `HTTP server returned non 200 status code`로 기록합니다.

:::details 경고가 도착하지 않음
- `sudo cscli notifications list`를 실행합니다. `oneuptime`이 목록에 있고 프로필에서 활성 상태여야 합니다. 어떤 프로필도 지정하지 않은 알림은 아무것도 보내지 않습니다.
- `401`: `x-oneuptime-token`의 수집 키가 없거나, 틀렸거나, 만료되었습니다. `422`: 키가 꺼져 있습니다. **경고 보내기**에서 키를 고르고 알림을 다시 복사합니다.
- `400`: 주소가 이 프로젝트의 CrowdSec 연결을 가리키지 않습니다. 연결의 **경고 보내기**에서 주소를 복사합니다. 주소는 연결의 ID로 끝납니다.
- 로그에 아무것도 없음: CrowdSec 호스트가 OneUptime에 도달할 수 없습니다. 그 호스트에서 나가는 HTTPS와 프록시를 확인합니다.
:::

:::details 연결 테스트가 Reach CrowdSec's Local API에서 실패함
`CrowdSec Local API health check could not be completed`는 아무것도 응답하지 않았다는 뜻입니다. Local API는 기본적으로 `127.0.0.1`에서 수신 대기하므로, `api.server.listen_uri`와 방화벽이 허용하기 전까지 OneUptime은 도달할 수 없습니다. `http`로 응답한다는 경고는 머신의 비밀번호가 암호화되지 않은 채 네트워크를 건넌다는 뜻입니다. Local API를 TLS로 제공하거나, 앞에 `https` 프록시를 두세요.
:::

:::details 연결 테스트가 Sign in to the Local API에서 실패함
`CrowdSec Local API login failed (HTTP 401)`의 끝에 해야 할 일이 나옵니다. `sudo cscli machines list`로 머신 ID와 비밀번호를 확인하거나, 아직 검증되지 않은 머신을 `sudo cscli machines validate oneuptime`으로 검증하거나, 비밀번호로 로그인하는 머신을 추가합니다. 새 비밀번호는 **자격 증명 업데이트**로 저장합니다.

클라이언트 인증서를 쓰면 실패 메시지가 Local API가 요구한 것을 알려 줍니다. `api.server.tls.agents_allowed_ou`에 나열된 OU, `api.server.tls.ca_cert_path`의 CA가 서명한 인증서, 또는 같은 이름으로 비밀번호를 써서 로그인하는 머신이 없을 것 중 하나입니다. [TLS 인증서로 로그인](#tls-인증서로-로그인)에 나온 대로 인증서를 다시 만들거나 Local API의 `config.yaml`을 변경하세요.
:::

:::details 인증서가 거부됨
`The Local API's certificate is signed by a CA OneUptime does not trust`: `api.server.tls.cert_file`을 서명한 CA의 인증서를 **CA 인증서**에 붙여 넣습니다. 연결에 이미 인증서가 있다면 그 CA의 것이 아니므로 올바른 인증서를 붙여 넣으세요. 만료되었거나, 아직 유효하지 않거나, **Local API의 URL**에 있는 이름용이 아닌 인증서는 그렇다고 표시됩니다. 인증서를 갱신하거나, 양쪽 시계를 확인하거나, 인증서에 나열된 이름으로 Local API에 연결하세요. OneUptime은 검증을 건너뛰지 않습니다.

`The Local API refused the client certificate`: `api.server.tls.ca_cert_path`의 CA로 서명하거나, 만료되었거나 폐기되었다면 새로 만드세요. 암호문이 있는 키나 그 인증서의 키가 아닌 키는 아무 곳에도 연결하기 전에 거부됩니다.
:::

:::details CrowdSec에서 차단이 적용되지 않음
차단의 **적용 위치**에 마우스를 올립니다. 주소를 포함한 허용 목록, **캡차로 챌린지**가 꺼져 있는 동안 CrowdSec이 적용하지 않는 챌린지, 또는 Local API의 오류가 표시됩니다. CrowdSec이 유지하는 차단에는 무엇으로 유지하는지와 어떤 바운서가 적용하지 않는지가 표시됩니다. 캡차는 방화벽 바운서에서 표시되지 않고, AS 기준 네트워크는 AS 결정을 읽는 바운서만 적용합니다. Local API에 도달할 수 없는 동안 OneUptime은 계속 다시 시도하며, CrowdSec이 이미 가진 밴은 계속 유효합니다.
:::

:::details CrowdSec 결정 피드의 마지막 오류에 Local API가 바운서 API 키를 거부했다고 나옴
`HTTP 403: {"message":"access forbidden"}`: Local API가 그 키를 가진 바운서를 알지 못합니다. `sudo cscli bouncers list`로 확인하고, `sudo cscli bouncers add oneuptime-threat-intel`로 바운서를 추가한 다음, 그 키를 피드의 **자격 증명 업데이트**로 저장합니다. `could not be reached`는 OneUptime이 **Local API의 URL**에 도달할 수 없다는 뜻입니다. [CrowdSec 결정 읽기](#crowdsec-결정-읽기)를 참고하세요.
:::

:::details CrowdSec이 경고를 보내지만 아무것도 저장되지 않음
OneUptime은 CrowdSec이 보낸 것을 그것을 전달한 요청 안에서 저장합니다. 백그라운드 워커가 실행 중인지와는 상관없으며, 나중에 저장되는 것은 없습니다. 경고를 저장할 수 없으면 `Retry-After`와 함께 `503`으로 응답하고, **연결 테스트**에는 실패한 **Security event storage** 검사가 나타납니다. 자체 호스팅 설치에서는 ClickHouse가 실행 중이고 앱이 접근할 수 있는지 확인하세요.
:::

## 다음 단계

:::cards
- [보안 이벤트](/docs/telemetry/security-events): CrowdSec이 보내는 것을 검색하고, 상관 분석하고, 경고를 받습니다.
- [보안 케이스](/docs/telemetry/security-cases): CrowdSec의 탐지가 연 케이스를 처리하고, 그 케이스에서 차단합니다.
- [위협 인텔리전스](/docs/telemetry/threat-intelligence): 이벤트를 CrowdSec의 결정 및 차단 목록과 대조합니다.
- [통합 개요](/docs/integrations/index): 연결할 수 있는 다른 도구.
:::
