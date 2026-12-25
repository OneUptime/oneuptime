# NeuVector

[NeuVector](https://open-docs.neuvector.com/)(SUSE Security)의 컨테이너 런타임 경고와 CVE 스캔 보고서를 발생하는 즉시 OneUptime 보안 이벤트에서 수신하고, 모니터링 중인 Kubernetes 클러스터와 노드에 탐지 결과를 연결하며, 보안 플레이북에서 침해된 컨테이너를 격리합니다. NeuVector의 JSON 웹훅은 HTTP Basic Auth를 사용해 HTTPS로 아웃바운드 이벤트를 전송하므로 폴링이 필요 없으며, 컨테이너 격리를 켜지 않는 한 컨트롤러에 인바운드 인터넷 접근이 필요하지 않습니다.

:::cards
- [연결 설정](#연결-설정): NeuVector 연결을 만들고 JSON 웹훅을 구성한 뒤 Response Rules에 연결합니다.
- [받는 내용](#받는-내용): NeuVector 위협, 인시던트, 위반, CVE 보고서, 규정 준수 탐지 결과가 OCSF 이벤트와 엔티티 위험에 매핑되는 방식.
- [플레이북으로 컨테이너 격리](#플레이북으로-컨테이너-격리): 승인, 보호 대상 엔티티, 원클릭 해제를 통해 침해된 컨테이너와 Kubernetes 파드를 격리합니다.
- [문제 해결](#문제-해결): 각 오류의 의미와 해결 방법.
:::

## 작동 방식

```mermaid title="NeuVector 이벤트에서 보안 케이스 및 격리까지"
flowchart TB
    nv["NeuVector가 경고나<br/>CVE 보고서 발생"] --> rule["Response Rule이<br/>oneuptime 웹훅 실행"]
    rule --> ingest["Basic Auth로<br/>OneUptime에 POST"]
    ingest --> event["OCSF로 저장 후<br/>클러스터에 연결"]
    event --> play["케이스를 열거나<br/>엔티티 위험 갱신"]
```

NeuVector의 Response Rules는 일치하는 보안 이벤트와 CVE 스캔 보고서를 JSON 웹훅을 통해 OneUptime 보안 이벤트 수집 엔드포인트(`/security-events/v1/ingest?connection=<id>&format=neuvector`)로 전송합니다. NeuVector 웹훅은 사용자 지정 헤더 대신 HTTP Basic Auth로 인증하므로 OneUptime은 사용자 이름 `oneuptime`과 비밀번호로 서버 텔레메트리 수집 키를 받아 시크릿이 URL에 노출되지 않게 합니다.

- 런타임 위협, 인시던트, 네트워크 정책 위반 및 거부된 어드미션 제어 이벤트는 [OCSF](https://schema.ocsf.io/) Detection Finding 이벤트(클래스 `2004`)로 저장되며, 연결의 **케이스를 여는 기준** 심각도에서 케이스를 엽니다.
- CVE 스캔 보고서(`Container.Scan.Report`, `Host.Scan.Report`, `Registry.Scan.Report`, `Platform.Scan.Report`)는 Vulnerability Finding 이벤트(클래스 `2002`)로 저장됩니다. 스캔마다 불필요한 케이스를 열지 않고 영향받은 노드의 **엔티티 위험**에 보고서 유형당 한 번 위험 점수를 더하므로, 심각도가 높은 CVE가 런타임 경고와 결합해 위험이 임곗값을 넘을 때 케이스를 엽니다.
- 규정 준수 위반은 Compliance Finding 이벤트(클래스 `2003`)로 저장되며 같은 방식으로 **엔티티 위험**에 반영됩니다.
- `Container.Quarantined` 및 `Container.Unquarantined` 이벤트는 Informational 이벤트로 저장되며 케이스를 열지 않아 OneUptime이 워크로드를 격리할 때 피드백 루프가 생기는 것을 방지합니다.

## 사전 요건

- OneUptime에서 프로젝트 소유자, 프로젝트 관리자 또는 보안 관리자 역할. 보안 구성원과 보안 뷰어는 연결을 볼 수 있지만 변경할 수는 없습니다.
- `Settings > Configuration > Webhooks` 및 `Policy > Response Rules`에 접근할 수 있는 NeuVector 5.x(NeuVector v5.7.0 기준 작성).
- NeuVector 컨트롤러에서 OneUptime 설치 환경으로 나가는 아웃바운드 HTTPS.
- 플레이북에서 컨테이너 격리도 사용하려면: OneUptime이 NeuVector 컨트롤러 REST API(일반적으로 포트 `10443`)에 도달할 수 있어야 하며, 워크로드 조회 및 격리 권한이 있는 NeuVector API 키(또는 사용자 계정)가 필요합니다.

## 연결 설정

:::steps
### OneUptime에서 연결 추가

**제품 → 보안 이벤트 → 연결**(`/dashboard/{projectId}/security-events/connections`)을 열고 **연결 추가**를 클릭한 다음, **NeuVector**를 선택하고 **다음**을 클릭합니다. 경고와 CVE 보고서만 수신하려면 컨트롤러 설정을 모두 비워 두고, 컨테이너 격리를 활성화하려면 아래 컨트롤러 설정을 입력합니다.

### 저장하기 전에 테스트

**저장하기 전에 테스트** 아래의 **이 설정 테스트**를 클릭합니다. 컨트롤러 URL이 비어 있으면 테스트는 아웃바운드 요청을 보내지 않고 푸시 전용 모드를 확인합니다. 컨트롤러 URL이 설정되어 있으면 OneUptime이 연결 상태, TLS 검증, 인증, 워크로드 읽기 권한을 확인합니다. **다음**을 클릭하고 **경고** 단계에서 연결에 **이름**을 지정하고 **케이스를 여는 기준**을 고른 뒤 저장합니다.

### NeuVector에 JSON 웹훅 추가

연결을 저장하면 **경고 보내기**가 열립니다(연결 행에서 언제든 다시 열 수 있습니다). 서버 수집 키를 선택한 다음 NeuVector 콘솔에서 `Settings > Configuration > Webhooks`를 열고 `Add`를 클릭해 `Use Basic Auth`를 켜고 다음 값을 입력합니다:

| NeuVector 필드 | 값 |
| --- | --- |
| Name | `oneuptime` |
| Type | `JSON` |
| URL | `https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=neuvector` |
| Username | `oneuptime` |
| Password | OneUptime 서버 텔레메트리 수집 키 |

### Response Rules에 연결

`Policy > Response Rules`를 열고 `Actions`에 `oneuptime`을 가리키는 `webhook`이 포함된 규칙을 추가합니다:

- `Security Event` 규칙: 런타임 위협, 프로세스/파일/권한 인시던트 및 네트워크 정책 위반과 일치합니다.
- `CVE Report` 규칙(선택 사항): 컨테이너, 호스트, 레지스트리 및 플랫폼 취약점 스캔 보고서를 전달합니다.

일치하는 이벤트가 발생하자마자 **경고 보내기**에 도착 시각이 표시되고 **경고 보기**로 바로 이동하는 링크가 나타납니다.
:::

| 설정 | 입력할 값 |
| --- | --- |
| **컨트롤러 URL** | 컨테이너 격리 시에만: OneUptime이 `https`(일반적으로 포트 `10443`)로 NeuVector 컨트롤러 REST API에 연결하는 주소입니다(예: `https://neuvector-controller.example.com:10443`). |
| **사용자 이름** | **추가 필드** 아래의 선택 항목: API 키 대신 NeuVector 사용자 계정으로 로그인할 때만 입력합니다. 워크로드 격리 권한이 있는 역할이 필요합니다. |
| **API 키** | 컨테이너 격리 시에만: 워크로드 조회 및 격리 권한이 있는 `name:secret` 형식의 NeuVector API 키입니다. 사용자 이름과 비밀번호보다 권장되며 저장 시 암호화되고 API로 반환되지 않습니다. |
| **비밀번호** | **추가 필드** 아래의 선택 항목: API 키를 사용하지 않을 때 위 NeuVector 사용자 계정의 비밀번호입니다. 저장 시 암호화되며 API로 반환되지 않습니다. |
| **CA 인증서** | **추가 필드** 아래의 선택 항목: 컨트롤러 인증서를 클러스터 CA나 사설 CA가 서명한 경우 PEM 형식의 해당 CA 인증서입니다. OneUptime은 이 인증서로 컨트롤러의 TLS 인증서를 검증하며 TLS 검증을 건너뛰지 않습니다. |

## 받는 내용

모든 NeuVector 이벤트는 공급업체와 제품이 `NeuVector`로 저장되며 OCSF로 매핑됩니다:

| NeuVector 페이로드 | OCSF 클래스 | 케이스 열기 | 엔티티 위험 반영 |
| --- | --- | --- | --- |
| 위협(`threat_id`, IPS/WAF/DLP) | Detection Finding(`2004`) | **케이스를 여는 기준**에서 | 예 |
| 런타임 인시던트(프로세스, 권한, 파일, 터널, 패키지) | Detection Finding(`2004`) | **케이스를 여는 기준**에서 | 예 |
| 네트워크 정책 위반(`policy_action`) | Detection Finding(`2004`) | **케이스를 여는 기준**에서 | 예 |
| Admission Control(`Denied`, `Violation`) | Detection Finding(`2004`) | **케이스를 여는 기준**에서 | 예 |
| CVE 스캔 보고서(`*.Scan.Report`) | Vulnerability Finding(`2002`) | 엔티티 위험 임곗값을 통해 | 예(보고서 유형당 한 번) |
| 규정 준수 위반(`Compliance.*.Violation`, CIS) | Compliance Finding(`2003`) | 엔티티 위험 임곗값을 통해 | 예(검사 유형당 한 번) |
| `Container.Quarantined` / `Container.Unquarantined` | Detection Finding(`2004`, Informational) | 열지 않음 | 아니요 |
| `Exposure.Report`(JSON syslog로 전달된 경우) | Network Activity(`4001`, Informational) | 열지 않음 | 아니요 |

각 이벤트는 OneUptime이 이미 모니터링 중인 인프라와 연결됩니다:

- `host_name`은 **원본 호스트**와 **대상 호스트**를 채워 OneUptime의 **호스트**, **Kubernetes 노드**, **엔티티 위험**으로 바로 연결됩니다.
- `cluster_name`은 observables와 `k8s.cluster.name`에 저장되어 **Kubernetes 클러스터**와 이에 영향을 주는 모든 **인시던트**에 연결됩니다.
- 컨테이너와 파드 워크로드는 `<namespace>/<workload_name>` 형식(독립 실행형 컨테이너는 `<workload_name>`)의 **컨테이너** 엔티티로 연결되므로, 같은 노드의 무관한 파드를 합치지 않고 침해된 파드별로 케이스가 묶입니다.
- 스캔 보고서의 Critical 및 High CVE ID는 `neuvector.cve.*` 속성과 observables에 저장되어 클러스터 전반에서 원하는 CVE를 검색할 수 있습니다.

## 플레이북으로 컨테이너 격리

NeuVector 연결에 **컨트롤러 URL**과 자격 증명이 구성되어 있으면 보안 플레이북이 침해된 컨테이너를 격리하고 해제할 수 있습니다:

- **NeuVector에서 컨테이너 격리** — NeuVector에서 케이스의 **컨테이너** 엔티티를 찾아 `PATCH /v1/workload/{id}`를 `{"config": {"quarantine": true}}`로 호출해 해당 파드로 오가는 모든 네트워크 트래픽을 차단합니다. 서비스에 영향을 주는 작업이므로 기본적으로 승인을 기다립니다.
- **NeuVector에서 컨테이너 격리 해제** — 격리를 해제하며(`{"config": {"quarantine": false}}`), 플레이북 실행 화면에서 바로 클릭 한 번으로 되돌릴 수 있는 **해제** 작업으로도 제공됩니다.

중요한 안전 동작:

- **컨테이너와 파드만 해당:** NeuVector의 REST API는 컨테이너와 파드 워크로드만 격리하며, Kubernetes 워커 노드나 Linux 호스트는 격리하지 않습니다. 호스트 전용 경고는 NeuVector 격리로 전송되지 않습니다.
- **파드 컨테이너 확인:** Kubernetes에서 NeuVector는 파드 컨테이너(`share_ns_with`가 비어 있음)에 대해서만 격리를 허용합니다. 컨테이너 ID가 하위 애플리케이션 컨테이너를 가리키면 OneUptime이 자동으로 `share_ns_with`를 따라가 파드 컨테이너를 격리합니다.
- **모호성 방지:** 네임스페이스가 없는 단순 컨테이너 이름이 여러 네임스페이스에서 실행 중인 여러 파드와 일치하면 OneUptime은 추측하지 않고 잘못된 파드를 격리하는 대신 단계를 명확하게 실패 처리합니다.
- **보호 대상 엔티티:** 플레이북이 절대 격리하지 않도록 중요한 네임스페이스나 워크로드(예: `kube-system/*` 또는 `neuvector/*`)를 **보안 이벤트 → 보호 대상 엔티티**에 유형 **컨테이너**로 추가하세요.

## 문제 해결

| 증상 | 원인 및 해결 방법 |
| --- | --- |
| 웹훅이 HTTP `401`을 반환함 | NeuVector에서 `Use Basic Auth`가 켜져 있고 사용자 이름이 `oneuptime`이며 비밀번호가 활성 서버 텔레메트리 수집 키인지 확인하세요. |
| 웹훅이 HTTP `400`을 반환함 | URL에 **경고 보내기**에서 복사한 `?connection=<id>&format=neuvector`가 포함되어 있고 NeuVector 웹훅의 `Type`이 `JSON`으로 설정되어 있는지 확인하세요. |
| 컨트롤러 테스트가 신뢰할 수 없는 인증서 오류로 실패함 | NeuVector 컨트롤러는 포트 `10443`에서 자체 서명 인증서나 클러스터 CA 인증서를 사용하는 경우가 많습니다. 서명한 CA 인증서(PEM)를 **추가 필드 → CA 인증서**에 붙여 넣으세요. |
| 격리가 HTTP `401` 또는 `403`을 반환함 | **API 키**가 `name:secret` 형식이며 만료되지 않았고 워크로드 조회 및 격리 권한이 있는 NeuVector 역할에 속하는지 확인하세요. |
| 워크로드를 격리할 수 없다고 보고됨 | 호스트 네트워크 파드(`hostNetwork: true`)와 NeuVector 자체 시스템 컨테이너는 NeuVector에서 `cap_quarantine: false`로 되어 있어 격리할 수 없습니다. |

:::details NeuVector가 경고를 보내지만 아무것도 저장되지 않음
OneUptime은 NeuVector가 보낸 것을 그것을 전달한 요청 안에서 저장합니다. 백그라운드 워커가 실행 중인지와는 상관없으며, 나중에 저장되는 것은 없습니다. 경고를 저장할 수 없으면 `Retry-After`와 함께 `503`으로 응답하고, **연결 테스트**에는 실패한 **Security event storage** 검사가 나타납니다. 자체 호스팅 설치에서는 ClickHouse가 실행 중이고 앱이 접근할 수 있는지 확인하세요.
:::

## 다음 단계

:::cards
- [보안 이벤트](/docs/telemetry/security-events): NeuVector가 보내는 것을 검색하고, 상관 분석하고, 경고를 받습니다.
- [보안 케이스](/docs/telemetry/security-cases): NeuVector의 탐지가 연 케이스를 처리하고, 플레이북에서 컨테이너를 격리합니다.
- [통합 개요](/docs/integrations/index): 연결할 수 있는 다른 도구.
:::
