# 보안 이벤트(SIEM)

OneUptime은 보안 이벤트를 로그, 트레이스, 메트릭 옆에 보관하며, 어떤 형식으로 도착했든 모두 같은 형태인 [OCSF](https://schema.ocsf.io/)(Open Cybersecurity Schema Framework)로 맞춥니다. 어떤 소스에서든 이벤트를 보내고, 검색하고, 중요한 것은 Sigma 탐지 규칙, 위협 인텔리전스, 모니터로 찾아내세요. 찾아낸 것은 처리할 [케이스](/docs/telemetry/security-cases) 가 되고, 플레이북이 이에 대응합니다.

:::cards
- [이벤트 보내기](#보안-이벤트-보내기): HTTPS POST, Fluent Bit 출력, 또는 보안 제품과의 연결.
- [검색과 상관 분석](#보안-이벤트-탐색하기): 이벤트 탐색기와 상관 분석 그래프.
- [헌트](#헌트): 일정에 따라 실행되고 무언가를 찾으면 사람들에게 알리는 저장된 검색.
- [탐지 규칙](#탐지-규칙): 케이스와 경고를 여는 Sigma 규칙.
- [모니터](#보안-이벤트-모니터): 롤링 윈도우의 개수와, 다시 회복되는 상태.
:::

## 작동 방식

```mermaid title="보안 소스에서 경고까지"
flowchart TB
    subgraph sources["소스"]
        direction LR
        api["수집 API"] ~~~ connections["연결: Sentinel,<br/>CrowdStrike 등"]
    end
    sources --> normalize["OCSF로 정규화하고<br/>위협 정보로 태그"]
    normalize --> events["보안 이벤트"]
    events --> rules["탐지 규칙<br/>(Sigma)"]
    events --> monitors["보안 이벤트<br/>모니터"]
    rules --> act["케이스, 경고,<br/>탐지 결과"]
    monitors --> act
```

**보안** 아래의 **제품 → 보안 이벤트** 를 엽니다. 메뉴에는 보안의 각 부분마다 섹션이 있고, 그 안의 각 항목마다 별도의 페이지가 있습니다.

| 페이지 | 섹션 | 용도 |
| --- | --- | --- |
| **개요** | 개요 | 보안 설정 상태, 지금 누군가의 대응이 필요한 것, 케이스가 얼마나 빨리 처리되는지 |
| **열린 케이스** | 보안 케이스 | 대기열: 아직 종료되지 않은 모든 케이스를 그 대상별로 묶은 것 |
| **나에게 할당됨** | 보안 케이스 | 나에게 할당된 열린 케이스 |
| **미할당** | 보안 케이스 | 아무도 맡지 않은 열린 케이스 |
| **종료된 케이스** | 보안 케이스 | 판정과 함께 종료된 케이스, 최신순 |
| **모든 케이스** | 보안 케이스 | 열려 있거나 종료된 모든 케이스 |
| **이벤트** | 이벤트 | 모든 이벤트를 검색하고 필터링하며, 이벤트 하나를 열어 모든 필드를 확인 |
| **헌트** | 이벤트 | 이벤트에서 저장한 검색으로, 클릭 한 번으로 다시 열거나 무언가를 찾으면 사람들에게 알리는 일정에 따라 실행 |
| **헌트 라이브러리** | 이벤트 | 이벤트에서 사용해 보거나 헌트에 추가할 수 있는 기성 헌트로, 각각 읽는 이벤트와 그 이벤트가 들어오는지 표시 |
| **캠페인** | 이벤트 | 공격 요청을 보낸 모든 주소와 그 요청 중 하나라도 통과했는지 여부 |
| **엔티티 위험** | 이벤트 | 이번 주에 발견된 것으로 점수를 매긴 각 사용자, 호스트, 주소로, 위험이 큰 순서 |
| **상관 분석** | 이벤트 | 같은 호스트, 사용자, IP 주소를 공유하는 이벤트의 그래프 |
| **탐지 규칙** | Detections | 일정에 따라 실행되어 케이스를 여는 Sigma 규칙 |
| **규칙 예외** | Detections | 스캐너나 계획된 테스트처럼 규칙이 일부러 건너뛰는 것. 각각 누가 왜 추가했는지 함께 |
| **관심 목록** | Detections | 규칙이 대조하는 목록. VIP 사용자, 중요 호스트, 알려진 악성 파일 해시, 관리자가 로그인할 수 있는 주소 등 |
| **규칙 라이브러리** | Detections | 추가할 수 있는 기성 탐지 규칙. 각 규칙이 읽는 이벤트와 그 이벤트가 들어오는지 보여 주며, 권장 규칙에 표시가 붙습니다 |
| **위협 인텔리전스** | Detections | 알려진 악성 지표의 STIX/TAXII 피드 |
| **ATT&CK 커버리지** | Detections | 규칙이 다루는 MITRE ATT&CK 기법 |
| **플레이북** | Playbooks | 케이스에 대해 자동으로 또는 직접 실행되는 단계 |
| **승인 대기** | Playbooks | 누군가 승인하거나 거부하기를 기다리는 플레이북 단계 |
| **플레이북 실행** | Playbooks | 각 플레이북이 한 일을 단계별로 |
| **자동 대응** | Playbooks | 탐지가 이루어지는 순간 공격하는 주소에 챌린지를 적용하거나 차단하는 정책. 각 정책에는 시험 운영과 가드레일이 있습니다 |
| **차단 목록** | Playbooks | 프로젝트가 차단하는 주소, 그 기한, 각 차단이 적용되는 위치 |
| **차단 목록 피드** | Playbooks | 방화벽과 프록시가 차단 목록을 읽어 가는 비밀 URL과 그 가져오기 기록 |
| **보호 대상 엔티티** | Playbooks | 어떤 플레이북도 봉쇄하지 않고 어떤 차단도 건드리지 않는 사용자, 호스트, 주소 |
| **설정** | AI | OneUptime AI가 새 케이스마다 트리아지할지 여부 |
| **연결** | Connections | 로그, OneUptime이 가져오는 보안 제품, 그리고 이벤트를 보내는 SIEM |
| **설정 가이드** | Connections | 이벤트를 보내는 스니펫. 수집 키가 미리 채워져 있음 |
| **케이스 우선순위** | 설정 | 케이스의 긴급도. 가장 긴급한 것부터 정한 프로젝트 자체의 우선순위 |
| **대응 목표** | 설정 | 각 우선순위의 케이스를 얼마나 빨리 맡고 봉쇄해야 하는지 |
| **케이스 상태** | 설정 | 케이스가 거치는 단계와, 각 단계의 케이스를 무엇으로 간주하는지 |
| **사용자 정의 필드** | 설정 | 팀이 케이스마다 입력하는 필드(케이스와 관련된 사업 부서 등) |
| **노트 템플릿** | 설정 | 팀이 케이스에 쓰는 노트의 미리 작성된 문구 |
| **번호 매기기** | 설정 | 케이스 번호 앞에 붙는 텍스트와 다음 케이스가 받는 번호 |
| **위험 점수 매기기** | 설정 | 엔티티의 위험이 케이스를 여는지, 어떤 위험에서 여는지, 각 엔티티가 얼마나 중요한지 |
| **삭제 요청** | 설정 | 요청에 따라 삭제된 사람과 각 삭제가 바꾼 내용 |

한 번 설정하면 되는 **탐지**, **플레이북**, **AI**, **연결** 과 **설정** 은 열기 전까지 접혀 있습니다. 보안이 처음이라면 [보안 시작하기](/docs/telemetry/security-getting-started)에서 두 번의 클릭으로 설정할 수 있습니다.

## 시작하기 전에

보안 데이터는 프로젝트 소유자와 프로젝트 관리자 역할, 그리고 세 가지 Security 역할만 읽을 수 있으며, 다른 역할에는 보안 이벤트에 아무것도 보이지 않습니다. [역할](/docs/permissions/reference#역할) 을 참고하세요.

| 역할 | 할 수 있는 일 |
| --- | --- |
| 보안 관리자 | 모든 것: 이벤트, 케이스, 플레이북, 탐지 규칙, 위협 인텔리전스 피드, 연결 |
| 보안 구성원 | 이벤트와 위협 인텔리전스 읽기, 케이스 처리, 플레이북 실행과 그 단계 승인, 주소 차단, 탐지 규칙과 피드의 생성, 변경, 삭제. 플레이북이나 연결을 설정하거나 보안 데이터를 삭제할 수는 없음. |
| 보안 뷰어 | 이벤트, 케이스, 플레이북, 차단 목록, 규칙, 피드, 지표, 연결 읽기 |

## 보안 이벤트 보내기

:::steps
### 수집 키 만들기

**프로젝트 설정 → 텔레메트리 및 APM → 수집 키** 를 열고 **수집 키 생성** 을 클릭합니다. 보안 이벤트는 나머지 텔레메트리와 같은 키를 사용합니다.

### 이벤트 전송하기

키를 `x-oneuptime-token` 에 넣어 JSON을 `/security-events/v1/ingest` 로 보냅니다.

:::tabs
@tab OCSF
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest?format=ocsf" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -H "x-oneuptime-service-name: my-security-source" \
  -d '{ "events": [ { "class_uid": 3002, "severity_id": 4, "status": "Failure", "message": "Failed logon for alice", "actor": { "user": { "name": "alice" } }, "src_endpoint": { "ip": "203.0.113.7", "hostname": "laptop-alice" } } ] }'
```
@tab Google UDM
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest?format=udm" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -d '{ "events": [ { "metadata": { "event_type": "USER_LOGIN" }, "principal": { "hostname": "laptop-alice", "user": { "userid": "alice" }, "ip": ["203.0.113.7"] }, "security_result": [{ "severity": "HIGH", "action": ["BLOCK"] }] } ] }'
```
@tab Generic JSON
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -d '{ "events": [ { "severity": "high", "event_type": "ssh_brute_force", "message": "12 failed SSH logins in 60s", "username": "root", "hostname": "web-01", "src_ip": "203.0.113.7" } ] }'
```
:::

이벤트가 대기열에 들어가면 엔드포인트가 `200` 을 반환합니다. 이 예시처럼 시간 없이 보낸 이벤트는 도착한 순간에 놓입니다.

### 이벤트 탭에서 찾기

**제품 → 보안 이벤트 → 이벤트** 를 엽니다. 몇 초 안에 이벤트가 표시되며, 심각도, 클래스, 사용자, 호스트, IP 주소가 채워져 있습니다.
:::

### 형식

| `format` | 읽는 것 | 함께 허용되는 값 |
| --- | --- | --- |
| `ocsf` | OCSF 이벤트 JSON(`class_uid`, `severity_id` 등) | 없음 |
| `udm` | Google SecOps(Chronicle) UDM 이벤트(`metadata.event_type` 등) | `chronicle`, `google-secops` |
| `google-secops-alert` | Google SecOps 탐지와 경고: SOAR 웹훅과 탐지 스트림 | `secops-alert`, `detection` |
| `crowdsec` | CrowdSec 경고. `http` 알림 플러그인이 보내는 그대로([CrowdSec](/docs/integrations/crowdsec) 참고) | `crowdsec-alert` |
| `neuvector` | NeuVector(SUSE Security) JSON 웹훅 및 syslog 페이로드: 런타임 위협, 인시던트, 위반, CVE 스캔 보고서, 규정 준수 탐지 결과([NeuVector](/docs/integrations/neuvector) 참고) | `neuvector-webhook` |
| `generic` | 그 밖의 모든 JSON. 일반적인 필드 이름으로 읽음 | 없음 |

형식은 `?format=`, `x-oneuptime-security-event-format` 헤더, 또는 최상위 `"format"` 필드로 지정합니다. 지정하지 않으면 이벤트마다 형식을 따로 판단하므로, 웹훅 하나에 탐지와 원시 이벤트를 섞어 보낼 수 있습니다.

- 본문은 이벤트 하나, 이벤트 배열, 또는 `{ "events": [...] }` 일 수 있습니다.
- 배치는 gzip으로 압축해 `Content-Encoding: gzip` 과 함께 보낼 수 있으며, 압축하지 않은 같은 배치로 읽힙니다. Fluent Bit의 `http` 출력은 `compress gzip` 으로, Vector의 `http` 싱크는 `compression = "gzip"` 으로, Logstash의 `http` 출력은 `http_compression => true` 로 압축합니다. 압축된 채로 읽는 것은 JSON뿐이며, 다른 형식의 압축된 본문은 `400` 으로 거부됩니다.
- `x-oneuptime-service-name` 헤더는 이벤트가 속한 텔레메트리 서비스를 지정합니다. 없으면 첫 이벤트의 제품이나 공급업체 이름을 딴 서비스, 또는 `Security Events` 에 속합니다.
- 매핑되지 않았다고 버려지는 것은 없습니다. 소스의 모든 필드가 이벤트의 속성에 들어갑니다.

### 일반 JSON 필드

일반 이벤트는 흔히 쓰이는 필드 이름으로 읽습니다.

| 이벤트의 필드 | 다음 중 처음 발견된 것에서 읽음 |
| --- | --- |
| `message` | `message`, `msg`, `summary`, `description`, `title` |
| `severityName` | `severity`, `severity_name`, `level`, `priority`, `risk_level` |
| `time` | `timestamp`, `time`, `@timestamp`, `event_time`, `created_at` |
| `principalUser` | `user`, `username`, `user_name`, `account`, `actor` |
| `principalHost` | `host`, `hostname`, `computer`, `device`, `machine` |
| `principalIp` | `source_ip`, `src_ip`, `client_ip`, `ip` |
| `targetIp` | `destination_ip`, `dest_ip`, `dst_ip`, `target_ip` |
| `className` | `event_type`, `category`, `type`, `action` |
| `ruleName` | `rule`, `rule_name`, `signature`, `detection` |
| `productName` | `product`, `product_name`, `source`, `log_source` |
| `processName` | `process_name`, `process.name`, `proc.name`, `comm` |
| `processPath` | `process_path`, `Image`, `NewProcessName`, `exe`, `process.executable` |
| `processCommandLine` | `command_line`, `CommandLine`, `cmdline`, `process.command_line`, `proc.cmdline`, `process` |
| `parentProcessName` | `parent_process_name`, `process.parent.name`, `proc.pname` |
| `parentProcessPath` | `parent_process_path`, `ParentImage`, `ParentProcessName`, `process.parent.executable` |
| `parentProcessCommandLine` | `parent_command_line`, `ParentCommandLine`, `process.parent.command_line`, `proc.pcmdline` |

심각도를 나타내는 단어는 OCSF 수준이 됩니다. `info` 는 Informational, `warning` 은 Low, `error` 는 Medium, `alert` 는 Critical, `emergency` 는 Fatal로 읽힙니다.

### Fluent Bit로 전달하기

auditd, syslog, Falco처럼 이미 수집하고 있는 보안 로그를 보내려면 Fluent Bit에 `http` 출력을 추가합니다.

```ini title="fluent-bit.conf"
[OUTPUT]
    Name             http
    Match            security.*
    Host             oneuptime.com
    Port             443
    tls              On
    URI              /security-events/v1/ingest
    Format           json
    compress         gzip
    Json_date_key    timestamp
    Json_date_format iso8601
    Header           x-oneuptime-token YOUR_INGESTION_TOKEN
    Header           x-oneuptime-service-name my-security-source
    Retry_Limit      5
```

**연결** 아래의 **설정 가이드** 페이지에는 여러분의 호스트와 키가 채워진 이 스니펫이 있습니다.

### 로그에서 보안 이벤트 찾기

**연결** 상단의 **내 로그**는 이미 OneUptime에 보내고 있는 로그를 소스로 만듭니다. **로그에서 보안 이벤트 찾기**를 켜면 프로젝트의 새 로그를 매분 읽고, 그 안의 SSH 또는 Windows 로그인, sudo 명령, 클라우드 감사 기록, 보안 제품의 CEF 또는 LEEF 기록, Palo Alto Networks, FortiGate, Cisco ASA 방화벽의 기록, Kubernetes 감사 기록, 웹 공격, 민감한 파일에 대한 요청을 각각 보안 이벤트로 저장합니다. 종류별로 다루는 내용은 [보안 시작하기](/docs/telemetry/security-getting-started#로그에서-보안-이벤트-찾기)를 참고하세요.

모든 종류는 일반 로그로 OneUptime에 도착합니다.

| 종류 | 보내는 곳 |
| --- | --- |
| SSH 로그인, sudo | Linux 머신의 journal 또는 인증 로그를 [OpenTelemetry Collector](/docs/telemetry/host-otel-collector)로 보냄 |
| Windows 이벤트 | 머신에 있는 컬렉터의 `windowseventlog` 리시버, 또는 NXLog나 Winlogbeat처럼 각 이벤트를 JSON으로 쓰는 포워더. OneUptime에 추가한 [호스트](/docs/telemetry/hosts)는 Sysmon, Microsoft Defender, PowerShell이 있으면 그것도 읽습니다 |
| AWS CloudTrail | CloudWatch Logs로 전달되는 추적을 컬렉터의 `awscloudwatch` 리시버로 읽음. **클라우드**에서 연결한 계정이면 [클라우드 감사 로그](#클라우드-계정의-감사-로그-읽기) |
| Google Cloud 감사 로그 | Pub/Sub으로 가는 로그 싱크를 컬렉터의 `googlecloudpubsub` 리시버가 `encoding: raw_text`로 읽음. **클라우드**에서 연결한 프로젝트면 그 [스트림](/docs/telemetry/cloud-streaming-google-cloud) 또는 [클라우드 감사 로그](#클라우드-계정의-감사-로그-읽기) |
| Azure 활동 및 Entra ID 로그 | Event Hub로 스트리밍하는 진단 설정을 컬렉터의 `azureeventhub` 리시버가 `format: raw`로 읽음. 또는 연결한 구독의 [스트림](/docs/telemetry/cloud-streaming-azure) 이벤트 허브로 보냄. **클라우드**에서 연결한 구독의 활동 로그면 [클라우드 감사 로그](#클라우드-계정의-감사-로그-읽기) |
| Azure Key Vault, Storage 및 SQL 로그 | Event Hub로 스트리밍하는 리소스의 진단 설정을 컬렉터의 `azureeventhub` 리시버가 `format: raw`로 읽음. 또는 연결한 구독의 [스트림](/docs/telemetry/cloud-streaming-azure)이 로그와 함께 추가하는 진단 설정. [Azure 리소스 자체의 감사 로그](#azure-리소스-자체의-감사-로그) 참고 |
| OpenStack 감사 기록 | 클라우드의 알림과 감사 필터를 `driver = log`로 로그에 보내고, 에이전트의 [로그 프로필](/docs/telemetry/openstack#누가-무엇을-했는가)이 읽음 |
| CEF, LEEF | 제품의 syslog를 [rsyslog](/docs/telemetry/syslog)로 중계 |
| Palo Alto Networks, FortiGate, Cisco ASA | 방화벽 자체의 syslog를 [rsyslog](/docs/telemetry/syslog)로 중계 |
| Kubernetes 감사 로그 | API 서버의 감사 로그 파일을 컬렉터의 `filelog` 리시버로 읽음 |
| 웹 공격 | 웹 서버의 액세스 로그나 HAProxy 자체 로그를 컬렉터의 `filelog` 리시버로 읽음 |

**내 로그**에서는 종류마다 마지막으로 발견된 시각을 보여 주고, **로그 줄 확인**에서는 아직 아무것도 도착하지 않았어도 붙여 넣은 줄이 무엇이 되는지 보여 줍니다. OneUptime은 스캔이 로그를 읽는 방식 그대로, [신뢰할 수 있는 프록시](#신뢰할-수-있는-프록시) 와 액세스 로그 설정을 적용해 그 줄을 읽으므로, 저장될 이벤트가 지목할 클라이언트를 똑같이 지목하며 아무것도 저장하지 않습니다.

CEF나 LEEF 탐지 결과, Palo Alto Networks, FortiGate, Cisco ASA의 위협처럼 보안 제품이 로그에 기록하는 위협은 연결된 제품의 경고처럼 [케이스](/docs/telemetry/security-cases)를 열고, 그 위협이 가리키는 사용자, 호스트, 주소의 위험을 높입니다. 어느 심각도부터 열지는 **내 로그**의 **케이스를 여는 심각도**에서 정하며, 다른 심각도를 고르지 않는 한 **높음 이상**이고 **없음**으로 둘 수도 있습니다. 제품의 로그인과 차단된 연결은 이벤트로 남아 규칙이 읽을 수 있습니다.

두 가지 경로로 OneUptime에 도착하는 레코드는 한 번만 저장됩니다. 연결이 읽고 Azure가 로그로도 내보내는 Microsoft Entra ID 로그인, 로그와 연결된 AWS 계정의 감사 로그 양쪽에 있는 CloudTrail 레코드, 또는 클라우드 계정의 스트림이 보내고 **클라우드 감사 로그**도 읽는 감사 레코드가 그렇습니다.

#### Azure 리소스 자체의 감사 로그

Key Vault, 스토리지 계정, Azure SQL 데이터베이스는 각각 모든 요청을 기록하는 자체 감사 로그를 둡니다. 그중 보안 팀이 살펴보는 것만 보안 이벤트가 됩니다.

| 리소스 | 보안 이벤트가 되는 것 |
| --- | --- |
| Key Vault(`AuditEvent`) | Key Vault가 거부한 요청, 내준 시크릿, 시크릿·키·인증서 또는 Key Vault 자체의 삭제·영구 삭제·백업, 액세스 정책 변경, 보관 내용 변경. 단, 모든 Azure SDK 클라이언트가 테넌트를 알아내려고 토큰 없이 보내는 첫 호출에서 받는 401은 제외합니다. Key Vault는 이를 `Authentication` 작업으로 기록합니다 |
| 스토리지 계정(`StorageRead`, `StorageWrite`, `StorageDelete`) | 권한이 없어 거부된 요청, 정적 웹 사이트의 페이지와 CORS 프리플라이트를 제외하고 자격 증명 없이 처리된 요청, 컨테이너·파일 공유·큐·테이블의 액세스 목록 변경 또는 그중 하나의 통째 삭제, 공유 액세스 서명(SAS)으로 서명된 쓰기 또는 삭제. 단, 성공한 읽기는 SAS 읽기를 포함해 제외합니다 |
| Azure SQL(`SQLSecurityAuditEvents`) | 실패한 로그인, 풀링된 연결의 재사용이 아닌 새 연결에서의 로그인, 권한 부여·거부·취소, 역할 구성원이나 암호 변경, 가장, 로그인·사용자·역할의 생성·변경·삭제, 권한 확인에 실패한 작업. 단, 감사의 대부분을 차지하는 일괄 처리는 제외합니다 |

스토리지 계정이 기록하는 것의 대부분은 성공한 읽기입니다. 대부분의 앱이 SAS로 브라우저에 파일을 건네기 때문입니다. 이 읽기는 로그에 통째로 남아 계정의 **로그** 탭에서 볼 수 있습니다. 공유 액세스 서명으로 무엇을 읽었는지 보려면 그곳에서 `"type":"SAS"`를 검색하세요. 각 이벤트는 리소스를 ID로 가리키고 스토리지 서비스의 이벤트는 그 계정도 가리키므로 해당 리소스의 **보안 이벤트** 페이지에 표시되며, 두 번 도착한 레코드는 한 번만 저장됩니다.

### 클라우드 계정의 감사 로그 읽기

[**클라우드**에서 연결한](/docs/telemetry/cloud-accounts) AWS 계정, Google Cloud 프로젝트, Azure 구독에는 로그 파이프라인이 필요 없습니다. **연결**의 **내 OneUptime 데이터**에서 **클라우드 감사 로그**를 켜면 계정을 읽을 때마다 그 감사 로그를 보안 이벤트로 보관합니다.

| 클라우드 | 읽는 내용 |
| --- | --- |
| AWS | 계정이 쓰는 각 리전에서 무언가를 바꾸는 CloudTrail 관리 이벤트: 콘솔 로그인, 변경, AWS가 거부한 호출 |
| Google Cloud | Admin Activity 감사 로그: 리소스 변경과 리소스에 접근할 수 있는 대상의 변경, Google이 거부한 호출 |
| Azure | 활동 로그: 구독에서의 변경, 실패한 작업, Azure Policy 거부, Defender for Cloud 경고 |

- 각 레코드는 **내 로그**가 파이프라인에서 읽는 것과 똑같이 읽히므로, 규칙 라이브러리의 CloudTrail, Google Cloud, Azure 규칙과 일치합니다.
- 이벤트에는 저장된 시각이 찍히고, 레코드 자체의 시각은 `oneuptime.cloud.record_time`에 들어갑니다. 감사 로그는 몇 분 늦게 OneUptime에 도착하고, 규칙은 이벤트를 그 시각으로 읽기 때문입니다.
- 계정 자체를 읽어서 얻는 것은 여기까지입니다. 데이터 이벤트, Data Access 로그, Microsoft Entra ID 로그에는 여전히 **내 로그**나 [연결](/docs/integrations/microsoft-entra-id)이 필요합니다.
- 각 이벤트는 레코드가 다루는 클라우드 리소스를 자체 ID(ARN, Azure 리소스 ID, Google Cloud 리소스 이름)로 가리키므로 각 리소스의 **보안 이벤트** 페이지에 표시되며, 텔레메트리에 `cloud.account.id`와 `cloud.region`을 설정한 서버리스 함수의 페이지에도 표시됩니다.

### 네트워크 플로우 속 OneUptime 자체 프로브

**연결**의 **내 OneUptime 데이터**에서 **네트워크 플로우**를 켜면 네트워크 장비가 내보내는 플로우에서 포트 스캔, 네트워크 스윕, 알려진 악성 주소와의 트래픽, 외부로의 대용량 전송을 찾습니다. 프로브 자체의 작업은 그곳에서 스캔처럼 보입니다. SNMP로 장비 40대를 폴링하면 5분마다 호스트 40대의 포트 161에 닿습니다. 그래서 OneUptime 자체 프로브의 트래픽 중 정확히 그 프로브가 하도록 설정된 작업인 트래픽은 따로 보관됩니다.

- 프로브가 폴링하는 네트워크 장비에 보내는 ping과 해당 포트의 SNMP
- 스캔이 실행되는 동안 프로브의 각 탐색 범위
- 프로브의 모니터가 확인하는 호스트와 포트

이 트래픽은 프로브 이름을 담은 정보 수준 이벤트 `oneuptime-probe-traffic`로 보관되며, 어떤 규칙도 이를 읽지 않습니다. **네트워크 플로우**는 지난 하루 동안 따로 보관된 건수를 **보기**와 함께 보여 줍니다. 프로브 주소에서 나온 그 밖의 트래픽은 누구의 트래픽과도 똑같이 집계되며, 프로브의 작업을 넘어선 스윕이나 스캔은 프로브 이름과 함께 보고됩니다. 프로브는 체크인하는 주소와, 체크인할 때마다 나열하는 자체 네트워크 인터페이스의 주소로 식별됩니다. Kubernetes 파드나 Docker 브리지 네트워크의 컨테이너처럼 호스트 네트워크를 쓰지 않는 사용자 지정 프로브는 `PROBE_HOST_IP_ADDRESSES`가 알려 주는 호스트의 주소로도 식별됩니다. 그 주소를 받기 전까지는 프로브의 폴링이 식별되지 않는 주소에서 나가므로 스윕으로 보고됩니다. [체크인할 때 프로브가 보내는 것](/docs/probe/custom-probe#체크인할-때-프로브가-보내는-것)을 참고하세요.

### 보안 제품 연결하기

**연결** 은 보안 제품을 대신 폴링해 새 레코드를 보안 이벤트로 가져옵니다. 연결은 제품의 설정과 암호화된 자격 증명을 보관하며, 워커가 설정한 간격으로 폴링하고 이미 가져온 레코드는 건너뜁니다. 저장된 자격 증명은 입력할 때 지정한 주소로만 전송됩니다. 서버, 리전 또는 테넌트를 변경하면 다시 입력해야 합니다.

| 제품 | 가져오는 것 | 설정 가이드 |
| --- | --- | --- |
| Google SecOps (Chronicle) | 규칙 탐지, 큐레이션된 탐지, 경고를 Detection Finding으로 | [Google SecOps](/docs/integrations/google-secops) |
| Microsoft Sentinel | 인시던트를 Incident Finding으로 | [Microsoft Sentinel](/docs/integrations/microsoft-sentinel) |
| Microsoft Defender XDR | 경고를 Detection Finding으로 | [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr) |
| CrowdStrike Falcon | 경고를 Detection Finding으로 | [CrowdStrike Falcon](/docs/integrations/crowdstrike-falcon) |
| Splunk Enterprise Security | Notable 이벤트 또는 모든 검색을 Detection Finding으로 | [Splunk Enterprise Security](/docs/integrations/splunk) |
| Elastic Security | 탐지 경고를 Detection Finding으로 | [Elastic Security](/docs/integrations/elastic-security) |
| AWS Security Hub | Finding을 Detection Finding과 Compliance Finding으로 | [AWS Security Hub](/docs/integrations/aws-security-hub) |
| Okta System Log | 로그인, MFA, 계정, 정책 이벤트 | [Okta System Log](/docs/integrations/okta) |
| Microsoft Entra ID | 로그인, 디렉터리 변경, 위험 탐지, 선택하면 실패한 백그라운드 및 앱 로그인, 그리고 Microsoft 365 감사 로그의 메일 전달, 공유, 피싱 판정 | [Microsoft Entra ID](/docs/integrations/microsoft-entra-id) |
| Google Workspace | 로그인, Google 자체 탐지, 관리자 변경과 앱 액세스 허용, 드라이브 공유 | [Google Workspace](/docs/integrations/google-workspace) |
| Cloudflare | 방화벽이 엣지에서 차단, 챌린지, 로그 기록한 것, HTTP Activity로 | [Cloudflare](/docs/integrations/cloudflare) |
| CrowdSec | 알림 플러그인이 보내는 경고를 Detection Finding으로, 그리고 차단한 주소의 밴 | [CrowdSec](/docs/integrations/crowdsec) |
| NeuVector | JSON 웹훅으로 전송되는 컨테이너 런타임 경고와 CVE 스캔 보고서, 그리고 플레이북에서의 컨테이너 격리 | [NeuVector](/docs/integrations/neuvector) |

- 제품 자체의 경고 중 **케이스를 여는 기준**(다른 수준을 고르지 않는 한 **높음 이상**, 또는 **없음**) 이상인 것은 그 대상인 사용자, 호스트, 주소별로 묶여 [케이스](/docs/telemetry/security-cases) 를 엽니다.
- 연결은 레코드가 설명하는 활동 시각이 아니라, 제품이 레코드를 만든 시각을 기준으로 읽습니다. 매시간 실행되는 SIEM 규칙은 일치한 이벤트보다 한참 뒤에 탐지를 만들지만, 그것도 가져옵니다.
- 첫 폴링은 24시간 전까지 거슬러 올라가므로, 새 연결에서 최근 레코드가 바로 보입니다.
- CrowdSec 연결은 폴링하지 않습니다. CrowdSec이 경고를 발생시키는 즉시, 연결 행의 **경고 보내기** 가 알려 주는 알림을 통해 보냅니다.
- 연결 행의 **연결 테스트** 는 제품에 대한 접근과 OneUptime 자체 워커의 실행 여부를 확인하며, 아무것도 가져오지 않습니다. **지금 실행** 은 즉시 폴링합니다.

## 이벤트에 담기는 것

모든 이벤트는 타입이 지정된 필드와 소스의 페이로드와 함께 저장됩니다.

| 그룹 | 필드 |
| --- | --- |
| 분류 | `categoryName`, `className`, `activityName`, `statusName` 과 각각의 OCSF ID(`categoryUid`, `classUid`) |
| 심각도 | `severityName`(Unknown, Informational, Low, Medium, High, Critical, Fatal, Other 중 하나)과 `severityId` |
| 누가 했는지 | `principalUser`, `principalHost`, `principalIp`, `principalProcess` |
| 무엇에 영향을 주었는지 | `targetUser`, `targetHost`, `targetIp`, `targetPort`, `targetResource` |
| 프로세스 | `processName`, `processPath`, `processCommandLine`: 프로세스 활동에서는 시작, 열기, 인젝션, 종료의 대상이 된 프로세스, 그 밖에는 동작한 프로세스. `parentProcessName`, `parentProcessPath`, `parentProcessCommandLine`: 그 프로세스를 시작한 프로세스 |
| 소스 | `productName`, `vendorName`, `ruleId`, `ruleName`, `eventUid` |
| 내용 | `message`, `mitreTactics`, `mitreTechniques`, `observables`: 이벤트에서 뽑아낸 모든 사용자, 호스트, IP 주소, 도메인, 해시 |
| 속성 | 소스의 페이로드 전체를 점으로 구분한 키로 평탄화한 것 |

OneUptime 14.0.84 이전에 저장된 이벤트는 프로세스 필드가 비어 있고, 프로세스를 동작한 프로세스인 `principalProcess`로만 나타냅니다. 나중에 채워지지 않으며, 보존 기간이 끝날 때까지 저장될 때의 내용을 유지합니다.

### 이벤트가 가리키는 주소

이벤트는 요청을 보낸 쪽이 쓸 수 없었던 주소일 때만 그 주소를 요청의 출처로 가리킵니다. 그 주소는 검증된 주소이며 이벤트의 **원본 IP** 가 됩니다. 탐지 규칙이 이를 세고, 위협 인텔리전스가 대조하며, 케이스의 **대응 계획** 이 차단을 제안합니다. 요청이 가리키는 다른 주소는 주장일 뿐입니다. 이벤트는 이를 **주장된 IP** 로 남기며, 어떤 것도 이를 세거나 차단하지 않습니다.

- 연결 자체의 주소는 검증된 주소입니다. 서버 스팬의 `network.peer.address`, 웹 서버 액세스 로그 줄의 첫 필드, 또는 HAProxy가 자체 로그 줄의 맨 앞에 쓰는 클라이언트입니다. 누구도 이를 요청에 써넣을 수 없습니다.
- 신뢰하는 프록시 뒤에서는 연결의 주소가 프록시의 주소이고, 클라이언트는 프록시가 `X-Forwarded-For` 로 전달한 주소입니다. 각 프록시는 연결을 받은 주소를 끝에 덧붙이므로, OneUptime은 헤더를 오른쪽부터 읽어 신뢰하는 프록시가 아닌 첫 주소를 택합니다. 보낸 쪽이 헤더에 쓴 것은 그 왼쪽에 들어가며 주장으로 남습니다.
- 요청이 자기 자신에 대해 가리키는 주소는 주장입니다. 계측이 헤더의 왼쪽에서 채우는 `client.address`, `X-Forwarded-For` 의 나머지, 그리고 `Forwarded` 입니다.

주장된 주소는 케이스에서 결코 차단되지 않습니다. 누구나 `X-Forwarded-For: 192.0.2.44` 를 보낼 수 있으므로, 차단하면 192.0.2.44가 누구든 그를 막아 버립니다. 주장된 주소만 있는 이벤트의 **대응 계획** 은 로드 밸런서나 방화벽 로그에서 실제 주소를 찾으라고 안내합니다.

신뢰하는 프록시가 클라이언트를 전달한 이벤트는 거쳐 온 프록시를 **전달한 프록시** 로 보여 줍니다. `X-Forwarded-For` 가 나열하는 순서대로이며, 연결 자체의 주소가 마지막입니다. 이 값은 `oneuptime.request.forwarded_by` 에 있으며, **로그 줄 확인** 은 각각을 신뢰하는 이유를 알려 줍니다.

주소가 검증되도록 앱의 서버 스팬에 두 가지를 기록하세요. OpenTelemetry의 HTTP 계측이 설정하는 연결 자체의 주소 `network.peer.address`, 그리고 프록시 뒤에서는 `X-Forwarded-For` 헤더입니다. 헤더는 `OTEL_INSTRUMENTATION_HTTP_CAPTURE_HEADERS_SERVER_REQUEST` 에 넣으면 `http.request.header.x-forwarded-for` 로 기록됩니다. JSON 액세스 로그도 같은 방식으로 읽습니다. `remote_addr` 같은 클라이언트 필드가 연결의 주소이고, `http_x_forwarded_for` 필드가 헤더입니다.

#### 신뢰할 수 있는 프록시

보안 이벤트는 프록시의 주소가 다음 중 하나일 때 그 프록시가 알려 주는 클라이언트를 신뢰합니다.

| 신뢰하는 것 | 이유 |
| --- | --- |
| **신뢰할 수 있는 프록시** 에 추가한 주소 | 직접 추가했기 때문입니다 |
| [Cloudflare](/docs/integrations/cloudflare) 처럼 연결한 엣지가 게시한 범위 | 연결이 있는 동안 |
| 내 애플리케이션 로드 밸런서: 그 공개 주소, AWS 로드 밸런서 자체의 사설 주소, Azure Application Gateway의 서브넷, 또는 내 Application Load Balancer만 연결하는 Google Cloud 프록시 전용 서브넷 | **내 로드 밸런서** 를 끄지 않는 한 |
| Google Cloud Application Load Balancer 뒤에 있는 Google 프런트엔드 중 하나 | 내 로드 밸런서와 함께. 단, 내 TCP 또는 SSL 프록시 로드 밸런서도 그곳에서 연결한다면 제외 |
| `10.0.0.5` 같은 사설, 루프백, 링크 로컬 주소 | **사설 주소** 가 켜져 있는 동안 |

TCP 수준에서 동작하는 내 로드 밸런서가 연결하는 주소는 등록해도 절대 신뢰하지 않습니다. [TCP 수준에서 동작하는 프록시](#tcp-수준에서-동작하는-프록시)를 참고하세요.

**보안 이벤트 → 연결 → 추가 설정** 에는 직접 작성하는 목록인 **신뢰할 수 있는 프록시** 와, 나머지와 그 이유를 보여 주는 **자동으로 신뢰함** 이 있습니다. 다른 어떤 것도 신뢰하지 않는 프록시는 **신뢰할 수 있는 프록시** 에 한 줄에 주소나 범위 하나씩 추가하세요. 연결하지 않은 CDN, 인터넷을 거쳐 앱에 닿는 로드 밸런서, 공개 주소가 있는 서버에서 앱 앞에 둔 nginx 같은 리버스 프록시, 그리고 **사설 주소** 가 꺼져 있는 동안에는 인그레스 같은 네트워크 안의 HTTP 프록시가 그렇습니다. 추가하기 전까지는 그것을 거친 모든 공격이 프록시의 것으로 간주됩니다. `0.0.0.0/0` 처럼 프록시의 범위보다 넓은 범위는 거부됩니다. 모든 주소를 신뢰하게 되어 누구나 공격의 책임을 돌릴 주소를 고를 수 있기 때문입니다. 목록은 프로젝트 소유자, 프로젝트 관리자, 보안 관리자가 편집하며, 모든 변경은 프로젝트의 [감사 로그](/docs/configuration/audit-logs) 에 남습니다.

내 애플리케이션 로드 밸런서는 [연결된 클라우드 계정](/docs/telemetry/cloud-accounts) 이 나열하는 것으로, AWS Application Load Balancer, 모든 리스너가 HTTP나 HTTPS인 AWS Classic Load Balancer, Google Cloud Application Load Balancer, Azure Application Gateway입니다. 각각 자신이 전달하는 클라이언트를 `X-Forwarded-For` 에 추가하며, 각각 앱에 연결할 때 쓰는 주소로 신뢰하므로 그것을 거친 공격이 로드 밸런서의 것으로 간주되는 일은 없습니다:

- 공개 주소. Google Cloud 로드 밸런서는 클라이언트 주소 뒤에 자기 주소를 덧붙이고, Application Gateway는 공개 백엔드에 자기 주소로 연결합니다.
- 앱에 연결할 때 쓰는 AWS 로드 밸런서 자체의 사설 주소: 그 서브넷 안에 있는 네트워크 인터페이스입니다. 그 서브넷의 다른 것은 신뢰하지 않습니다. OneUptime은 `ec2:DescribeNetworkInterfaces` 로 이를 읽습니다. **자동으로 신뢰함** 에 로드 밸런서의 사설 주소를 읽지 못했다고 나오면 AWS 연결의 설정 명령을 다시 실행하세요. 로드 밸런서의 새 주소는 그 클라우드 계정을 다음에 읽은 뒤에 신뢰합니다.
- Azure Application Gateway의 서브넷으로, 애플리케이션 게이트웨이만 둘 수 있으며 그 안의 모든 게이트웨이가 HTTP를 전달하는 동안에만 신뢰합니다. TCP 또는 TLS 리스너가 있는 게이트웨이는 클라이언트가 쓴 것을 그대로 넘기므로, 그 서브넷도 공개 주소도 신뢰하지 않습니다.

**자동으로 신뢰함** 의 **내 로드 밸런서** 가 이를 나열하며, 프로젝트 소유자, 프로젝트 관리자, 보안 관리자가 끌 수 있습니다.

Google Cloud 전역 외부 애플리케이션 부하 분산기나 기존 방식의 부하 분산기 뒤에서는 앱으로의 연결이 부하 분산기 자체의 주소가 아니라 Google 프런트엔드에서 옵니다. 그래서 연결된 Google Cloud 프로젝트에 그런 부하 분산기가 있는 동안 보안 이벤트는 프런트엔드의 범위도 신뢰합니다. Google의 [부하 분산 방화벽 규칙](https://cloud.google.com/load-balancing/docs/firewall-rules) 이 나열하는 `35.191.0.0/16`, `130.211.0.0/22`, `2600:2d00:1:1::/64` 입니다. **내 로드 밸런서** 는 이 범위를 목록의 마지막 줄에, 이를 가져오는 로드 밸런서와 함께 보여 주며, 그 스위치로 이 범위도 꺼집니다. Google 밖에서 이 범위로 연결하는 사람은 없으므로, 이 범위를 신뢰해도 누구도 클라이언트를 지목할 수 없습니다. 다른 사람의 로드 밸런서를 거친 요청은 `X-Forwarded-For` 가 그 로드 밸런서의 주소로 끝나는데, 이는 내 것이 아니므로 이벤트는 그 주소를 지목합니다. 하지만 Google의 TCP 및 SSL 프록시 로드 밸런서는 같은 범위에서 연결하고 클라이언트가 보낸 그대로 요청을 넘기므로, 내 것이 하나라도 있거나 모든 로드 밸런서를 나열하지 못한 동안에는 이 범위를 신뢰하지 않으며, 그 줄이 이유를 알려 줍니다. 그런 로드 밸런서가 연결하지 않은 Google Cloud 프로젝트에 있다면 그 프로젝트를 연결하거나 **내 로드 밸런서** 를 끄세요. 이 문서의 이전 버전은 `35.191.0.0/16` 과 `130.211.0.0/22` 를 **신뢰할 수 있는 프록시** 에 추가하라고 안내했습니다. 내 TCP 또는 SSL 프록시 로드 밸런서가 그곳에서 연결하는 동안에는 추가되어 있어도 신뢰하지 않으며, **신뢰할 수 있는 프록시** 는 그것을 포함하는 범위마다 경고합니다. 목록에서 빼도 됩니다. 안전할 때는 **내 로드 밸런서** 가 신뢰합니다.

그 밖에 자동으로 신뢰하는 것은 없습니다. 호스트, Kubernetes 노드, 프로브, 가상 머신, NAT 게이트웨이, Network·Gateway·Azure 로드 밸런서는 신뢰하지 않습니다. 이들은 아무도 전달하지 않거나 요청을 들어온 그대로 넘기므로, 그 위에서 실행되는 것은 무엇이든 아무 클라이언트나 지목할 수 있습니다. 자체 헤더를 붙여 모니터가 보내는 요청, Pod, 게이트웨이 뒤의 노트북 등입니다. 이 중 하나가 프록시라면 **신뢰할 수 있는 프록시** 에 추가하세요. Kubernetes 인그레스는 실제 로드 밸런서로서 신뢰합니다. GKE 인그레스는 Google Cloud Application Load Balancer, AKS의 Application Gateway 인그레스는 Application Gateway, 클래스가 `alb` 인 EKS 인그레스는 AWS Application Load Balancer입니다. 클러스터 안의 인그레스 컨트롤러는 사설 주소에서 전달하므로 **사설 주소** 가 켜져 있는 동안 신뢰합니다. 꺼져 있는 동안에는 그 주소를 추가하세요.

이 중 무엇이 바뀌든 1분 안에 적용되고, 새 로드 밸런서는 5분 안에 신뢰됩니다.

#### TCP 수준에서 동작하는 프록시

TCP 수준에서 동작하는 프록시는 `X-Forwarded-For` 에 아무것도 추가하지 않고, 클라이언트가 쓴 헤더를 그대로 넘깁니다. 앱에는 연결이 그 프록시에서 온 것으로 보입니다. 이를 신뢰하면 클라이언트가 공격을 누구 탓으로 돌릴지 주소를 고를 수 있고, 다른 사람의 주소를 차단당하게 할 수도 있습니다. 클라이언트 IP 보존이 꺼진 AWS Network Load Balancer, Google Cloud의 프록시 Network Load Balancer, `mode tcp` 의 HAProxy, nginx의 `stream` 모듈, 그리고 노드의 주소에서 각 연결을 인그레스에 넘기는 `externalTrafficPolicy: Cluster` 인 Kubernetes Service가 그 예입니다.

OneUptime은 [연결된 클라우드 계정](/docs/telemetry/cloud-accounts)에 나와 있는 것들을 찾아, **신뢰할 수 있는 프록시** 에 추가되어 있더라도 그것들이 연결하는 주소를 절대 신뢰하지 않습니다.

- Google Cloud의 리전 또는 교차 리전 프록시 Network Load Balancer: 그 리전과 VPC 네트워크의 프록시 전용 서브넷으로, 그곳의 모든 로드 밸런서가 공유합니다. 이 서브넷의 IPv4 범위와, 서브넷이 듀얼 스택이면 IPv6 범위도 해당합니다. 내 Application Load Balancer만 프록시 전용 서브넷을 쓰는 동안에는 그 안에 다른 것이 있을 수 없으므로 그들의 것으로 신뢰합니다.
- Google Cloud의 전역 외부 또는 기본 프록시 Network Load Balancer: Google 프런트엔드.
- 클라이언트 자신의 주소를 보존하지 않는 AWS Network Load Balancer: 각 서브넷에 하나씩 있는 그 자체의 주소. 따라서 그 서브넷 안에 있는 내 다른 프록시는 계속 신뢰합니다. TCP 또는 TLS로 인스턴스나 IP 주소에 보내며 클라이언트 IP 보존이 꺼진 대상 그룹이 있는 것(IP 대상은 켜지 않는 한 꺼져 있습니다), IPv6 클라이언트를 자신의 주소에서 IPv4 대상에 넘기는 듀얼 스택인 것, 또는 OneUptime이 대상 그룹을 읽지 못한 것이 해당합니다. 그 자체의 주소를 읽을 수 없는 동안에는 그 서브넷을 하나도 신뢰하지 않습니다.
- TCP 또는 SSL 리스너가 있는 AWS Classic Load Balancer: 그것이 있는 서브넷.
- TCP 또는 TLS 리스너가 있는 Azure Application Gateway: 그 서브넷과 공개 주소.

**자동으로 신뢰함** 은 이것들을 이유와 함께 **등록해도 신뢰하지 않음** 아래에 나열합니다. 그 뒤에서는 클라이언트 자신의 주소를 연결에 유지하세요. 클라이언트 IP 보존을 켜거나, 앞단에 Application Load Balancer를 두면 됩니다. AWS 로드 밸런서는 클라우드 계정의 인벤토리와 함께 읽으므로, 변경은 다음 읽기 후에 보입니다.

OneUptime이 볼 수 없는 프록시라면 **자동으로 신뢰함** 에서 **사설 주소** 를 끄세요. 꺼져 있으면 사설 주소는 **신뢰할 수 있는 프록시** 에 추가되어 있거나 내 로드 밸런서의 주소일 때만 신뢰하므로, 먼저 네트워크 안의 HTTP 프록시를 추가하세요. 추가하기 전까지는 그것을 거친 모든 공격이 그 프록시의 것으로 간주됩니다. 새 프로젝트는 **사설 주소** 가 꺼진 상태로 시작합니다. 그 전부터 있던 프로젝트는 지금처럼 사설 주소를 계속 신뢰합니다. **자동으로 신뢰함** 이 그 위험을 알려 주며, 보안 이벤트의 **개요** 도 이를 바꿀 수 있는 사람에게 한 번, 꺼지거나 누군가 알림을 숨길 때까지 같은 내용을 알려 줍니다. 프로젝트 소유자, 프로젝트 관리자, 보안 관리자가 전환할 수 있으며, 모든 변경은 프로젝트의 감사 로그에 남습니다.

어느 쪽을 고르든, 추가되어 있지도 않고 내 로드 밸런서의 것도 아닌 사설 주소를 거쳐 온 주소는 절대 자동으로 차단되지 않습니다. [자동 대응](/docs/telemetry/security-automatic-response)은 사람이 판단하도록 남겨 두고, 플레이북의 **주소 차단** 단계는 승인이 꺼져 있더라도 승인을 기다리며 거쳐 온 프록시를 알려 줍니다. 케이스의 **대응 계획** 은 그 주소의 차단 옆에 어떤 프록시를 거쳐 왔는지, OneUptime이 왜 그 프록시를 신뢰하지 않는지, 어떻게 추가하는지를 알려 줍니다. 거기서 차단하는 사람은 스스로 판단합니다. 앞단에 내 사설 HTTP 프록시가 있다면 그것을 **신뢰할 수 있는 프록시** 에 추가하세요. 그러면 자동 대응이 그것이 전달하는 내용에 따라 동작합니다.

#### X-Forwarded-For로 끝나는 액세스 로그

로드 밸런서 뒤에서는 nginx 자체의 `main` 형식처럼 전달된 주소를 마지막에 기록하는 웹 서버가 많습니다.

```nginx
log_format main '$remote_addr - $remote_user [$time_local] "$request" '
                '$status $body_bytes_sent "$http_referer" '
                '"$http_user_agent" "$http_x_forwarded_for"';
```

줄은 자기 필드가 무엇인지 말하지 않으므로, 마지막 필드는 **추가 설정** 아래 **액세스 로그** 에서 **로그가 X-Forwarded-For로 끝남** 을 켠 뒤에만 `X-Forwarded-For` 로 읽으며, 그때도 다음 경우에만 읽습니다.

- 줄의 첫 필드가 신뢰하는 프록시일 때. 웹 서버에 직접 닿은 클라이언트의 줄은 그 클라이언트의 것입니다.
- combined 형식에서 사용자 에이전트 뒤에 따옴표로 묶인 필드가 정확히 하나 있고 그 뒤에 아무것도 없을 때.
- 그 필드가 `-` 이거나, 마지막 주소에 포트가 없는 주소 목록일 때.

형식이 `X-Real-IP` 처럼 주소를 담은 다른 헤더로 끝나거나, Express의 `morgan` 처럼 웹 서버가 헤더의 따옴표를 이스케이프하지 않고 쓴다면 끈 채로 두세요. 요청 자신의 사용자 에이전트가 필드를 추가할 수 있게 됩니다. JSON 액세스 로그는 필드에 이름이 있으므로 스위치가 필요 없습니다.

#### 나만의 로그 형식

웹 서버가 `X-Forwarded-For` 를 마지막이 아닌 곳에 둔다면 그 형식을 지정하세요. **추가 설정** 아래 **액세스 로그** 의 **로그 형식** 입니다. nginx `log_format` 을 `nginx.conf` 에 적힌 그대로 붙여 넣거나, 알려진 형식인 nginx의 `main` 이나 ingress-nginx의 `upstreaminfo` 에서 시작하세요. 예를 들어 헤더 뒤에 각 요청에 걸린 시간을 기록하는 형식은 다음과 같습니다.

```nginx
log_format timed '$remote_addr - $remote_user [$time_local] "$request" '
                 '$status $body_bytes_sent "$http_referer" '
                 '"$http_user_agent" "$http_x_forwarded_for" $request_time';
```

형식에 맞는 각 줄은 필드별로 읽습니다. 연결한 주소는 `$remote_addr` 에서, `X-Forwarded-For` 는 형식의 어디에 있든 `$http_x_forwarded_for` 에서 읽습니다. 읽는 방식은 다른 `X-Forwarded-For` 와 같습니다. `$remote_addr` 가 신뢰하는 프록시일 때만, 오른쪽부터 읽습니다. 어느 쪽에도 다른 필드를 쓰는 일은 없으며, 형식에 맞지 않는 줄은 이전처럼 읽고, 마지막 필드는 **로그가 X-Forwarded-For로 끝남** 이 결정합니다.

- nginx는 클라이언트가 보낸 따옴표를 `\x22` 로 이스케이프하므로, 줄 안의 모든 따옴표는 형식의 따옴표입니다. 따옴표를 이스케이프하지 않는 서버(`escape=none`, Express의 `morgan`)가 쓰는 줄처럼 형식보다 따옴표가 많은 줄은 형식의 줄이 아니며, 그 안의 어떤 것도 형식에 따라 읽지 않습니다.
- **로그 형식** 은 `X-Forwarded-For` 나 `$remote_addr` 를 옆 필드와 구분할 수 없는 형식(예: 클라이언트가 쓰는 두 필드 사이에 따옴표 없이 있는 헤더)을 거부하고, `"$http_x_forwarded_for"` 처럼 따옴표로 묶으라고 알려 줍니다.
- ingress-nginx의 `upstreaminfo` 는 `X-Forwarded-For` 를 기록하지 않으므로 각 줄의 클라이언트는 `$remote_addr` 입니다. 앞단에 Application Load Balancer나 다른 HTTP 프록시가 있다면, 그것이 전달한 클라이언트를 읽도록 `log-format-upstream` 에 `"$http_x_forwarded_for"` 를 추가하세요. 클라이언트가 쓴 헤더를 그대로 넘기는 Network Load Balancer 뒤에서는 추가하지 마세요.
- nginx가 realip 모듈이나 ingress-nginx의 `use-forwarded-headers` 로 `X-Forwarded-For` 에서 `$remote_addr` 를 직접 설정하면, nginx는 `set_real_ip_from` 이나 `proxy-real-ip-cidr` 가 지목하는 누구든 믿으며, ingress-nginx의 기본값은 모두를 지목합니다. 실제로 연결한 주소인 `$realip_remote_addr` 를 `$http_x_forwarded_for` 옆에 기록하세요. 그러면 보안 이벤트는 `$realip_remote_addr` 를 연결로, `$remote_addr` 를 주장으로만 읽고, 신뢰할 수 있는 프록시로 판단합니다.

형식은 프로젝트 소유자, 프로젝트 관리자, 보안 관리자가 지정하며, 모든 변경은 프로젝트의 감사 로그에 남습니다.

#### HAProxy 자체 로그

HAProxy의 `option httplog` 와 `option httpslog` 줄은 rsyslog가 `/var/log/haproxy.log` 에 붙이는 syslog 헤더 뒤에 있어도 HAProxy가 쓴 그대로 읽으며, **로그 형식** 이 필요 없습니다. 웹 서버용으로 지정한 형식이 있어도 이 줄을 읽는 방식은 바뀌지 않습니다. 각 이벤트는 클라이언트, HAProxy의 응답, 요청을 담고, 프런트엔드, 백엔드, 서버를 `haproxy.frontend_name`, `haproxy.backend_name`, `haproxy.server_name` 에 담습니다.

- HAProxy는 자신에게 연결한 주소를 씁니다. 로드 밸런서 뒤에서는 HAProxy가 대신 클라이언트를 쓰게 하세요. 로드 밸런서에서 PROXY 프로토콜을 받거나(`bind` 줄의 `accept-proxy`), 로드 밸런서의 연결에 한해 `http-request set-src` 로 로드 밸런서의 `X-Forwarded-For` 에서 클라이언트를 정하면 됩니다. HAProxy가 캡처한 헤더처럼 요청이 실어 온 것은 클라이언트로 읽지 않습니다.
- HAProxy가 기록하는 크기에는 헤더도 포함되므로, `/.env` 처럼 비밀이 담긴 파일에 대한 200은 무엇이 전송되었는지 알려 주지 않으며 이벤트가 되지 않습니다. 보낸 것의 크기는 HAProxy 뒤에 있는 웹 서버의 액세스 로그가 기록합니다.

### 정리 규칙에 의해 숨겨짐

로그나 트레이스를 지우거나 마스킹하는 IP 주소 스크럽 규칙은 공격이 온 주소를 보안 이벤트가 읽기 전에 숨깁니다. 이벤트는 주소 없이 그대로 저장되며, 주소를 밝힐 자리마다 스크럽 규칙이 주소를 숨겼다고 알려 줍니다.

- 이벤트 패널의 **원본 IP** 는 가능하면 주소를 숨긴 규칙의 이름을 로그나 트레이스의 **스크럽 규칙** 링크로 보여 줍니다. 옆의 필터를 누르면 스크럽 규칙이 주소를 숨긴 모든 이벤트가 표시됩니다.
- **대상 IP** 도 규칙이 연결이 향한 곳을 숨겼을 때 같은 내용을 보여 줍니다(방화벽의 목적지나 데이터를 보낸 곳 등). 옆의 필터를 누르면 스크럽 규칙이 대상 주소를 숨긴 모든 이벤트가 표시됩니다.
- **그다음에 일어난 일** 은 요청이 스크럽 규칙이 숨긴 주소에서 왔다고 알려 주고, **캠페인** 은 이런 요청을 별도의 한 행으로 묶습니다.
- 모든 이벤트가 주소를 잃은 케이스는 **대응 계획** 에서 그 사실을 알려 줍니다. 주소를 차단하는 대신 로드 밸런서나 방화벽의 로그에서 주소를 찾아 그곳에서 차단하라고 안내하며, **스크럽 규칙 열기** 를 함께 보여 줍니다.
- **개요** 는 보안 이벤트가 읽는 주소를 숨기는 규칙의 이름을 알려 주며, 여기에도 **스크럽 규칙 열기** 가 있습니다.

해시하는 규칙은 보안 이벤트를 위해 주소를 보관하므로 이벤트가 주소를 밝힙니다. 단, 토큰이 30일보다 오래되었거나 토큰에 키가 없던 때 만들어졌다면 그렇지 않습니다. [민감한 데이터 스크럽](/docs/telemetry/drop-filters-and-scrub-rules#민감한-데이터-스크럽)을 참고하세요. 이런 이벤트를 찾으려면 `@oneuptime.request.client_address_hidden:scrub-rule` 을 검색하세요. 규칙이 주소 자리에 남긴 값(예: `[REDACTED]`)은 `oneuptime.request.client_address_scrubbed` 에 있습니다. 목적지를 찾으려면 `@oneuptime.target_address_hidden:scrub-rule` 을 검색하세요.

주소별로 세는 탐지 규칙은 규칙 라이브러리의 규칙처럼 `principalIp` 또는 `targetIp` 별로 세야 합니다. 이 필드는 해시하는 규칙의 토큰 뒤에 있는 주소를 밝힙니다. `openstack.audit.initiator_address` 나 `asa.src_ip` 같은 형식 고유의 주소 필드는 로그가 쓴 주소만 담으므로, 스크럽 규칙이 주소를 숨긴 곳에서는 비어 있습니다.

사용자를 지우거나 마스킹하는 규칙도 같은 방식으로 사용자를 숨깁니다. 이벤트가 사용자를 밝힐 자리마다 **원본 사용자** 또는 **대상 사용자** 가 스크럽 규칙이 사용자를 숨겼다고 알려 줍니다. 보안 이벤트가 사용자를 읽는 곳에서는 해시하는 규칙이 보안 이벤트를 위해 그 사용자를 보관합니다. 요청의 `enduser.id` 나 `user.id` , AI 호출의 사용자, 그리고 로그 줄이 가리키는 사용자(예: 클라우드 감사 로그의 주체)입니다. 그래서 이벤트는 토큰 뒤의 사용자를 밝히고, 그 사용자에 관한 케이스는 계정을 밝히며, 플레이북은 다른 사용자와 마찬가지로 그 계정에 대응할 수 있습니다. 규칙이 남긴 값은 `oneuptime.principal_user_hashed_as` 또는 `oneuptime.target_user_hashed_as` 에 있으므로, 토큰만 담긴 로그와 트레이스에서 그 사용자를 찾을 수 있습니다. 보관된 사용자가 없는 토큰(예: 토큰에 키가 없던 때 만든 토큰)은 그대로 이벤트의 사용자로 남습니다. 규칙은 이를 하나의 계정으로 세며, 어떤 플레이북도 이에 대응하지 않습니다. 모든 이벤트의 사용자가 숨겨진 케이스는 **대응 계획** 에서 그 사실을 알려 줍니다. 계정을 정지하는 대신 ID 공급자나 앱 자체의 로그에서 계정을 찾으라고 안내하며, **스크럽 규칙 열기** 를 함께 보여 줍니다.

이벤트 패널은 **원본 사용자** 및 **대상 사용자**에 표시되는 사용자 아래에 이를 알려 줍니다. 로그의 경우 “로그에서는 …(으)로 해시됨”, 트레이스에서 읽은 사용자의 경우 “트레이스에서는 …(으)로 해시됨”로 표시되며, …는 토큰입니다. 토큰은 링크이며, 이벤트 하루 전부터 하루 후까지 로그나 트레이스에서 사용자를 읽은 필드를 대상으로 그 토큰을 검색합니다. 그 필드는 로그 줄의 본문이나 속성 중 하나, 또는 `user.id` 나 AI 호출의 사용자 같은 스팬의 속성입니다. 그 필드는 `oneuptime.principal_user_hashed_field` 또는 `oneuptime.target_user_hashed_field` 에 있습니다. 요청에 따라 삭제된 사용자에게는 대신 **요청에 따라 삭제됨** 표시가 나타나고, 이벤트에는 그 토큰이 표시됩니다. [개인 삭제](#개인-삭제)를 참조하세요.

## 보안 이벤트 탐색하기

**이벤트** 는 로그와 트레이스 탐색기 같은 텔레메트리 탐색기입니다. 창 안의 이벤트를 심각도별로 보여 주는 차트, 패싯 사이드바, 목록, 그리고 연 이벤트의 모든 필드와 속성을 보여 주는 패널이 있습니다. 창, 필터, 검색은 모두 URL에 저장되므로, 필터링한 화면을 공유할 수 있고 새로 고쳐도 유지됩니다.

### 검색

검색창은 다른 텔레메트리 탐색기와 같은 문법을 씁니다([검색 구문](/docs/telemetry/search-syntax) 참고).

| 구문 | 의미 | 예 |
| --- | --- | --- |
| 자유 텍스트 | 메시지에 포함됨 | `failed logon` |
| `"quoted phrase"` | 단어를 한 덩어리로 | `"brute force"` |
| `<field>:<value>` | 타입이 지정된 필드 | `severity:Critical` |
| `@<attribute>:<value>` | 소스 속성 | `@threat.matched:true` |
| `-<filter>` | 이것을 제외 | `-severity:Informational` |
| `<field>:(a OR b)` | 이 값들 중 하나 | `severity:(High OR Critical)` |
| `<field>:a*` | `*` 는 임의의 텍스트, `?` 는 임의의 한 글자 | `host:web-*` |
| `@<attribute>:*` | 속성이 있음 | `@threat.indicator_id:*` |
| `@<attribute>:~text` | 속성이 텍스트를 포함함 | `@finding_info.title:~ransom` |
| `<field>:%<watchlist>%` | 필드가 [관심 목록](#관심-목록)에 있음 | `user:%vip_users%` |

필드는 짧은 이름(`severity`, `class`, `category`, `activity`, `status`, `vendor`, `product`, `rule`, `user`, `host`, `ip`, `targetuser`, `targethost`, `targetip`, `processname`, `commandline`, `parentprocessname`, `observable`, `tactic`, `technique`, `requestoutcome`, `trace`, `session`)이거나, `severityName` 이나 `principalHost` 같은 필드 자체의 이름입니다. 그 밖의 이름은 소스 속성으로 읽힙니다. `observable:<value>` 는 활동의 어느 쪽에 있었든 그 값을 언급하는 모든 이벤트를 찾습니다.

### 패싯

사이드바는 창 안의 이벤트를 **소스**, **심각도**, **요청 결과**, **이벤트 클래스**, **카테고리**, **활동**, **상태**, **공급업체**, **제품**, **탐지 규칙**, **원본 사용자**, **원본 호스트**, **프로세스**, **부모 프로세스** 별로 셉니다. 값을 클릭하면 그 이벤트만 남기고, 옆의 빼기 표시를 클릭하면 제외합니다. 다시 클릭하면 취소됩니다. 차트와 모든 개수는 목록에 있는 이벤트를 정확히 나타냅니다.

### 그다음에 일어난 일

추적된 요청 안에서 기록된 로그 줄에서 읽은 이벤트는 그 요청 안까지 따라갑니다. 패널에는 요청이 어디까지 갔는지(**거부됨**, **앱에 도달**, **오류** 또는 **데이터베이스에 도달**)와 누가 보냈는지가 표시되고, 트레이스, 예외, 세션 재생, 로그 줄 자체로 가는 링크가 있습니다. 공격의 일부인 로그 줄, 트레이스, 예외도 각자의 페이지에서 그 사실을 알려 줍니다.

### 사이트가 제공한 민감한 파일

`/.env`, `/.git/config`, `/.aws/credentials` 또는 `wp-config.php` 의 사본처럼 비밀이 담긴 파일에 대한 요청에 사이트가 파일 자체로 응답했다면 유출입니다. 요청한 사람은 그 안의 비밀번호, 키, 토큰을 갖게 됩니다. 단일 페이지 앱은 없는 모든 경로에 자체 페이지와 200으로 응답하므로, 200만으로는 알 수 없습니다. OneUptime은 응답에 무엇이 담겼는지 읽습니다.

- `text/plain` 이나 `application/octet-stream` 처럼 웹 페이지에는 없는 유형: 파일 자체.
- 웹 페이지, 또는 JSON이 아닌 파일에 대한 JSON: 사이트의 자체 페이지.
- 아무것도 담기지 않음: 가져간 것이 없음.
- 웹 서버의 액세스 로그가 기록하듯 크기만 있고 유형은 없음: 다른 경로가 그 크기를 받지 않았고 사이트가 없는 경로에 404로 응답하면 파일 자체, 같은 크기가 서로 다른 두 경로에 응답했다면 사이트의 자체 페이지. 스캐너가 단독으로 보낸 `/.env` 처럼 곁에 아무것도 없는 요청은 지난 하루 동안 사이트가 보낸 응답으로 판단합니다. 어느 쪽도 정해지지 않으면 그 요청은 이벤트가 되지 않습니다.

제공된 파일은 심각도 Critical이며, 규칙 라이브러리의 **Sensitive file served** 가 이에 대한 케이스를 열고, 파일을 내리고 담긴 비밀을 교체하는 단계를 제시합니다. 이런 요청은 모두 **Scanning for sensitive files** 에도 세어지며, 단일 페이지 앱에 대한 요청도 포함됩니다. WordPress처럼 사이트가 제공하는 관리 페이지는 해당하지 않으며, WordPress가 실행한 `wp-config.php` 는 사이트 자체의 것입니다. Cloudflare 방화벽 이벤트는 오리진이 무엇을 보냈는지 알려 주지 않으므로, Cloudflare가 통과시킨 요청은 스캔에만 세어집니다. 이벤트 패널의 **그다음에 일어난 일** 에 사이트가 무엇을 보냈는지 표시됩니다. **Sensitive file served** 가 권장 규칙이 되기 전에 권장 규칙을 켰고 다른 권장 규칙을 모두 실행하는 프로젝트는 업그레이드 때 이 규칙을 받았으며, **개요** 에 그렇게 표시됩니다.

### Campaigns

**캠페인** 페이지는 공격 요청을 보낸 주소마다 한 행으로 공격 종류, 도구, 보낸 요청, 통과한 요청 수를 보여 줍니다. 요청이 앱에 도달한 주소가 먼저 나옵니다. 차단 목록이 이미 막고 있는 행에는 차단 또는 챌린지가 언제까지인지와, 그 행을 막고 있는 범위나 네트워크가 표시됩니다.

여러 공격자를 한 번에 차단하려면 해당 행을 선택하고 **주소 차단** 을 누르세요. 하나의 대화 상자에 차단할 모든 주소와 제외할 모든 주소가 이유와 함께 나열됩니다. 이유는 이미 차단됨, 자체 주소 또는 보호된 주소, 최근 30일 동안 로그인한 사용자가 사용한 주소, OneUptime이 확인하지 못한 주소 중 하나입니다. 다른 기간을 고르지 않으면 24시간 동안 차단하며, **대신 챌린지** 로 챌린지를 적용할 수도 있습니다. 각 차단은 내 차단으로 [차단 목록](/docs/telemetry/security-cases#차단-목록)에 추가됩니다.

**네트워크별로 그룹화** 는 한 네트워크의 주소를 한 행에 모읍니다. [Cloudflare](/docs/integrations/cloudflare) 연결의 이벤트에 ASN이 있으면 ASN별로, 없으면 IPv4는 /24, IPv6는 /48별로 묶습니다. ASN 행에는 그 주소들이 요청을 보낸 범위가 나열됩니다. **이 네트워크에 챌린지 적용** 은 실행하기 전에 무엇을, 어디서, 얼마 동안 할지 보여 줍니다. 다른 기간을 고르지 않으면 24시간이며, 이전에 챌린지를 적용한 네트워크에는 점점 길어지는 단계의 다음 단계를 씁니다. Cloudflare는 범위를 챌린지 목록에, ASN은 모든 요금제에 있는 IP Access Rule로 보관합니다. 네트워크 행의 **요청 보기** 는 그 네트워크가 보낸 것을 **이벤트** 에서 엽니다. ASN 행은 Cloudflare 이벤트에 담긴 ASN으로, 범위 행은 `ip:203.0.113.*` 같은 주소 검색으로 열며, 검색은 바꿀 수 있습니다.

- 최근 30일 동안 로그인한 사용자가 사용한 주소나 자체 주소가 있는 네트워크에는 챌린지를 적용하지 않으며, 대화 상자에 누구 또는 무엇 때문인지 표시됩니다.
- /24(IPv6는 /48)보다 넓은 범위와 ASN 전체에는 보안 관리자, 프로젝트 관리자 또는 프로젝트 소유자가 필요합니다. ASN 행에는 각 범위도 표시되며, 차단할 수 있는 사람이라면 누구나 챌린지를 적용할 수 있습니다.
- ASN 전체이거나 스크럽 규칙이 클라이언트 주소를 숨기는 등 OneUptime이 네트워크 사용자를 알 수 없는 경우에는, 보안 관리자, 프로젝트 관리자 또는 프로젝트 소유자만 이를 알고 있다고 체크한 뒤 챌린지를 적용할 수 있습니다.
- 서버에서 보안 이벤트가 꺼져 있는 동안에는 아무것도 차단되거나 챌린지가 적용되지 않습니다.

### 상관 분석

**상관 분석** 은 호스트, 사용자, IP 주소를 중심으로 이벤트를 그립니다. 검색한 값 주위에 이벤트 클래스를 가장 높은 심각도로 표시하고, 같은 이벤트에서 본 다른 값을 바깥 고리에 놓습니다. 클래스를 클릭하면 그 이벤트 목록을, 값을 클릭하면 그 값으로 다음 상관 분석을 합니다. **이벤트** 에서 이벤트 패널의 observable은 모두 그 값으로 **상관 분석** 을 엽니다.

## 헌트

헌트는 보안 이벤트에 대한 검색을 이름과 함께 저장한 것입니다. 검색창의 텍스트, 사이드바의 필터, 얼마나 과거까지 보는지가 저장됩니다. 클릭 한 번으로 다시 열고, 무언가를 찾으면 사람들에게 알리는 일정에 따라 실행하고, 찾은 이벤트를 케이스에 보관할 수 있습니다.

### 검색을 헌트로 저장하기

**이벤트** 에서 원하는 것이 목록에 나올 때까지 검색하고 필터링한 다음, 도구 모음의 **헌트** 를 열고 **헌트로 저장** 을 선택합니다. 이름을 붙이고 일정에 따라 실행할지 선택하면 헌트 페이지가 열립니다. **이벤트 → 헌트** 에는 프로젝트의 헌트가 나열되며, 각각의 검색, 실행 빈도, 알림 대상, 마지막 실행에서 찾은 내용이 표시됩니다. 그곳의 **헌트 만들기** 는 **이벤트** 에서 입력하는 것과 같은 형식으로 검색을 받습니다. 프로젝트 하나에 헌트를 최대 200개까지 둘 수 있습니다. 검색은 `user:%vip_users%` 처럼 [관심 목록](#관심-목록)을 읽을 수 있으며, 프로젝트에 없는 목록을 읽는 헌트는 저장할 때 거부됩니다.

헌트의 페이지는 이벤트 탐색기에서 연 그 헌트의 검색입니다. 그곳에서 검색이나 필터를 바꾸면 헌트 머리글에 **변경 사항 저장** 과 **변경 사항 버리기** 가 나타납니다. **편집** 은 이름, 검색, 얼마나 과거까지 보는지, 일정, 알림 대상을 바꾸며, **헌트 삭제** 는 메뉴에 있습니다. 헌트의 저장, 변경, 삭제는 보안 구성원 이상이 할 수 있고, 보안 뷰어는 열어 볼 수 있습니다.

이벤트 사이드바의 필터와 함께 저장한 헌트는 **편집** 의 **필터** 에 이벤트가 그리는 것과 같은 모양으로 필터를 보여 주며, 각 필터에는 지울 수 있는 x 가 있습니다. 필터는 헌트 페이지에서 사이드바로 추가합니다.

### 헌트 라이브러리에서 시작하기

**이벤트 → 헌트 라이브러리** 에는 실패한 로그인, 인코딩된 PowerShell, AWS 루트 계정, Kubernetes 파드에서 열린 셸처럼 보안 팀이 가장 많이 찾는 것을 위한 기성 헌트가 나열됩니다. 각 헌트는 찾는 대상, **이벤트** 에서 입력하는 것과 같은 형식의 검색, 읽는 이벤트가 들어오는지를 **규칙 라이브러리** 가 규칙에 대해 보여 주는 것처럼 보여 줍니다. **헌트 카테고리**, **데이터**, **상태** 로 좁히거나 검색할 수 있습니다.

**사용해 보기** 는 헌트의 기간에 걸쳐 **이벤트** 에서 검색을 열며 아무것도 저장하지 않습니다. **추가** 는 이를 곧바로 프로젝트의 헌트로 저장하며, 이름과 설명은 사용자의 언어로 붙고 새 헌트가 모두 그렇듯 일정은 없습니다. 그러면 **추가됨** 이 표시되고, **열기** 로 그 헌트를 열어 일정을 정할 수 있습니다.

### 일정에 따라 헌트 실행하기

| 일정 | 실행 |
| --- | --- |
| **예약 안 됨** | 열 때만 |
| **매시간**, **6시간마다**, **매일**, **매주** | 그 빈도로 자동 실행 |

예약된 헌트는 **알림** 에서 선택한 사람과 팀에게 알립니다. 최소 하나, 모두 합쳐 최대 50개입니다. 각 실행은 다음과 같이 동작합니다.

- 이전 실행 이후에 들어온 이벤트를 언제 발생했든 2분 전까지 읽으므로, 늦게 들어온 이벤트도 포함해 모든 이벤트가 한 번씩 검색됩니다. 첫 실행은 일정이 설정되었거나 검색이 마지막으로 바뀐 시점부터 읽고, 장애 후에는 실행 간격보다 최대 하루 더 많은 분량까지 따라잡습니다. 발생하고 하루가 넘게 지나 들어온 이벤트는 저장되어 검색할 수 있지만, 어떤 실행도 세지 않습니다.
- 그 구간에서 검색이 찾은 이벤트를 **이벤트** 가 나열하는 것과 똑같이 세며, 헌트를 실행하는 사람이 읽을 수 있는 것만 읽습니다.
- 이벤트를 찾으면, 헌트가 지정한 사람과 지정한 팀의 구성원 중 헌트와 보안 이벤트를 읽을 수 있는 사람에게 알립니다.

실행은 케이스를 열거나 경고를 발생시키지 않습니다. 케이스를 열어야 하는 것은 [탐지 규칙](#탐지-규칙) 으로 작성하세요. 검색이 너무 오래 걸리거나 이벤트를 읽을 수 없는 실행은 그 이유를 헌트에 표시하고, 한 시간 안에 멈춘 지점부터 다시 시도됩니다.

예약된 헌트는 마지막으로 일정을 설정하거나 검색을 바꾸거나 **편집** 으로 저장한 사람으로 실행됩니다. API 키로는 일정을 설정할 수 없습니다. 그 사람이 프로젝트를 떠나거나 더 이상 보안 이벤트를 읽을 수 없게 되면 헌트에 그렇게 표시됩니다. **편집** 을 열어 저장하면 내 계정으로 실행됩니다.

### 실행 기록

예약된 실행은 각각 90일 동안 보관됩니다. 헌트의 실행에서 찾은 내용을 알려 주는 줄 끝의 **실행 기록** 은 실행을 최신순으로 나열합니다. 각 실행이 언제 실행되었고 검색한 이벤트가 언제 들어왔는지, 그다음 몇 개를 찾았는지와 바로 그 이벤트를 헌트 페이지에서 여는 **모두 보기**, 아무것도 찾지 못했다는 것, 또는 실행할 수 없었던 이유를 보여 줍니다. 헌트를 열 수 있는 사람은 그 실행 기록도 읽을 수 있습니다.

### 알림을 받는 사람

**헌트가 보안 이벤트를 찾음** 알림에는 헌트와 그 검색, 실행에서 찾은 이벤트 수와 그 이벤트가 들어온 시각이 여러분의 시간대와 [프로필](/docs/introduction/your-account#정보-수정)에서 고른 시간 형식으로 담기고, 바로 그 이벤트를 보여 주는 헌트 페이지로 연결됩니다. 페이지는 그 전날부터의 기간에 **도착** 필터를 건 채로 열리며, 필터를 빼면 그 기간의 다른 이벤트도 모두 보입니다. 이벤트 자체의 내용은 담기지 않습니다. 모두가 이메일과 푸시로 받으며, **사용자 설정 → 알림 설정** 에서 채널을 고릅니다. 다른 일상적인 이메일처럼 [이메일 묶음](/docs/emails/notification-rollup) 으로 보류될 수 있습니다.

헌트가 찾은 내용을 Slack, Microsoft Teams, Mattermost 또는 Matrix 에 게시하려면 **제품 → 보안 이벤트 → 워크스페이스 → Slack**(또는 **Microsoft Teams**, **Mattermost**, **Matrix**)에서 [보안 케이스](/docs/telemetry/security-cases#slack-microsoft-teams-mattermost-및-matrix-채널에-게시하기)를 게시하는 규칙 아래의 **헌트 규칙** 에 규칙을 추가합니다. 규칙은 게시할 채널(Microsoft Teams 에서는 채팅도)과, 원하면 대상 헌트를 **헌트 이름** 으로 정합니다. 이름이 입력한 텍스트와 같거나, 그것을 포함하거나, 그것으로 시작하거나 끝나는 헌트입니다. 예약된 실행이 이벤트를 찾을 때마다 헌트, 그 검색, 이벤트 수와 시점을 이벤트로 가는 링크와 함께 게시하며, 이벤트 자체의 말은 담지 않습니다. 헌트 규칙은 보안 플레이북을 설정할 수 있는 역할, 예를 들어 프로젝트 소유자, 프로젝트 관리자 또는 보안 관리자가 설정합니다.

### 케이스에 이벤트 보관하기

**이벤트** 나 헌트 페이지에서 이벤트를 선택하고 **일괄 작업 → 케이스에 추가** 를 고르거나, 이벤트 하나를 열고 **케이스에 추가** 를 고릅니다. 번호나 제목으로 열린 케이스를 고릅니다. 한 번에 최대 100개의 이벤트를 추가할 수 있습니다.

OneUptime은 각 이벤트를 내 권한으로 다시 읽고, 그때 모습 그대로 케이스의 **증거** 페이지에 보관합니다. 그래서 이벤트의 보존 기간이 끝난 뒤에도 케이스에 계속 표시됩니다. 읽을 수 없는 이벤트는 보관되지 않고, 케이스에 이미 보관된 이벤트는 그대로 둡니다. 헌트에서 찾은 이벤트에는 그 헌트가 표시되고, **이벤트 보기** 로 보관된 모습 그대로 열 수 있습니다.

헌트에는 OneUptime의 다른 부분과 같은 REST API가 `/security-hunt` 아래에 있고, `POST /security-case-evidence/add-events` 로 이벤트를 케이스에 보관합니다. 헌트의 실행은 `/security-hunt-run` 아래에서 읽습니다. [API 참조](/docs/api-reference/api-reference)를 확인하세요.

## 탐지 규칙

탐지 규칙은 의심스러운 활동을 설명하는 개방형 YAML 형식인 [Sigma](https://sigmahq.io/) 규칙으로, OneUptime이 일정에 따라 여러분의 이벤트에 대해 실행하거나, 이벤트가 도착할 때마다 그 이벤트에 대해 실행합니다. 일치하면 [케이스](/docs/telemetry/security-cases) 를 열거나 기존 케이스에 합류하고, 경고를 열고, 원하면 인시던트도 열고, Detection Finding을 이벤트에 다시 기록합니다. **규칙 라이브러리** 에는 출발점으로 쓸 수 있는 기성 규칙이 있습니다.

```mermaid title="탐지 규칙이 발동하는 과정"
flowchart TB
    tick["매분: 간격이 된<br/>규칙을 실행"] --> query["규칙의 마지막 실행<br/>이후의 이벤트"]
    query --> count["Group By Field의<br/>값마다 개수를 셈"]
    count --> check{"개수가<br/>Match Count Threshold에<br/>도달했는가?"}
    check -->|"예"| fire["케이스, 경고,<br/>선택적 인시던트,<br/>Detection Finding"]
    check -->|"아니요"| wait["다음 실행까지<br/>아무것도 안 함"]
```

### 규칙 만들기

:::steps
1. **제품 → 보안 이벤트 → 탐지 → 탐지 규칙** 을 열고 **탐지 규칙 만들기** 를 클릭합니다.
2. **Sigma 규칙** 에서 규칙의 YAML을 **Sigma 규칙(YAML)** 에 붙여 넣습니다. 저장할 때 구문을 분석하므로, 오류는 양식에 표시됩니다.
3. **이름** 은 규칙의 `title` 로 채워집니다. 다른 이름을 쓰려면 덮어쓰세요. 새 규칙은 바로 실행되며, **활성화됨** 은 편집 양식에 있습니다.
4. **일치 시** 에서 **일치 시 케이스 열기** 를 켠 채로 두면, 규칙이 그룹화에 쓰는 값별로 일치가 케이스로 묶입니다.
5. **경고 및 인시던트** 에서 일치했을 때 그 밖에 무엇을 열지 고릅니다. **경고 생성**(기본값), **인시던트 선언**, **둘 다**, **둘 다 아님** 중 하나이며, 선택 사항인 **경고 심각도** 또는 **인시던트 심각도** 를 정할 수 있습니다.
6. **추가 필드** 에는 **설명**, **일치 시 Detection Finding 기록**(켜짐), **실시간으로 실행**(꺼짐), 일치를 세는 방식, 그리고 규칙이 케이스를 열 때 할 일을 적는 **대응 단계** 가 있습니다. 각 단계는 케이스 대응 계획에서 고른 구분 아래에 들어가며, 최대 10개까지 넣을 수 있습니다. 단계는 손잡이를 끌거나 **위로 이동** 과 **아래로 이동** 으로 순서를 바꿉니다. 케이스 계획은 각 구분의 단계를 정한 순서대로 보여 줍니다. [평가 설정](#평가-설정) 을 참고하세요.
:::

`10.x.x.x` 밖에서 온 로그인 실패에 일치하는 첫 규칙:

```yaml title="failed-logon-burst.yml"
title: Failed logon burst
description: Repeated authentication failures from one source.
level: high
tags:
  - attack.t1110
  - attack.ta0006
detection:
  selection:
    className: Authentication
    statusName: Failure
  filter_internal:
    principalIp|startswith: '10.'
  condition: selection and not filter_internal
```

### 규칙으로 표현할 수 있는 것

OneUptime은 Sigma의 불리언 핵심을 실행합니다.

- 셀렉션은 필드 맵(모든 필드가 일치해야 하며, 값의 목록은 그중 하나와 일치)이거나, 메시지 어디에서나 일치하는 키워드 목록입니다.
- 조건은 `and`, `or`, `not` 과 괄호, 또는 `1 of selection_*`, `all of selection_*`, `any of them`, `all of them` 으로 셀렉션을 결합합니다.
- 필드 수식어: `contains`, `startswith`, `endswith`, `all`, `re`, `cased`, `gt`, `gte`, `lt`, `lte`, `cidr`, `exists`, `windash`, 그리고 [관심 목록](#관심-목록) 을 읽는 `expand`. 텍스트는 `cased` 를 붙이지 않는 한 대소문자를 구분하지 않고 비교합니다. `observables` 처럼 값이 여러 개인 필드는 그중 하나라도 일치하면 일치합니다.
- 필드는 타입이 지정된 필드(`principalUser`), 그 필드의 흔한 Sigma 표기(`CommandLine`, `src_ip`, `Hostname`), 또는 이벤트에 적힌 그대로의 모든 속성 키(`threat.matched`)입니다.
- `Image`와 `CommandLine`은 이벤트의 대상인 프로세스, 즉 프로세스 실행에서는 시작된 프로세스(`processPath`, `processCommandLine`)를 읽고, `ParentImage`와 `ParentCommandLine`은 그 프로세스를 시작한 프로세스(`parentProcessPath`, `parentProcessCommandLine`)를 읽습니다. `principalProcess`는 동작한 프로세스로, 실행에서는 부모 프로세스입니다.
- `level` 은 심각도를 정합니다. `informational`, `low`, `medium`, `high`, `critical` 중 하나이며, 없으면 `medium` 입니다. `tags` 의 ATT&CK ID(`attack.t1110`, `attack.ta0006`)는 탐지 결과의 MITRE 필드를 채웁니다.

`| count() by principalIp > 5` 같은 집계는 저장할 때 거부됩니다. 대신 [상관 규칙](#상관-규칙) 이나 **그룹화 필드** 와 **일치 횟수 임계값** 을 사용하세요. `logsource` 는 참고용일 뿐 아무것도 좁히지 않습니다. 그 필터는 `className: Authentication` 처럼 셀렉션에 넣으세요. `timeframe` 은 무시됩니다. 윈도우는 규칙의 간격이 정하기 때문입니다.

### 상관 규칙

[Sigma 상관](https://sigmahq.io/docs/meta/correlations.html) 은 하나가 아니라 여러 이벤트가 함께 일어날 때 발동합니다. 읽는 규칙과 함께 `---` 로 구분한 YAML 문서로 **Sigma 규칙(YAML)** 에 붙여 넣거나, 프로젝트에 이미 있는 규칙을 Sigma `name` 이나 `id` 로 지정합니다. **규칙 라이브러리** 에는 로그인 실패 뒤에 성공이 이어지는 것처럼 바로 쓸 수 있는 규칙이 있습니다.

| 유형 | 발동 조건 | 표시 이름 |
| --- | --- | --- |
| `event_count` | 한 그룹이 `timespan` 안에 일정 수의 이벤트에 도달 | 이벤트 수 |
| `value_count` | 한 그룹이 `timespan` 안에 필드의 서로 다른 값을 일정 수만큼 보임 | 고유 값 |
| `temporal` | `timespan` 안에 같은 그룹에서 모든 규칙이 순서와 관계없이 일치 | 함께 일어나는 이벤트 |
| `temporal_ordered` | `timespan` 안에 같은 그룹에서 규칙이 순서대로 일치 | Sequence |
| `new_value` | 그룹이 `timespan` 안에 보이지 않았던 필드 값을 보임 | First seen |

```yaml title="failed-then-success.yml"
title: Failed sign-ins, then a success from the same address
level: high
correlation:
  type: temporal_ordered
  rules:
    - failed_sign_ins
    - successful_sign_in
  group-by:
    - principalIp
  timespan: 10m
---
title: Five failed sign-ins
name: failed_sign_ins
correlation:
  type: event_count
  rules:
    - failed_sign_in
  group-by:
    - principalIp
  timespan: 10m
  condition:
    gte: 5
---
title: Failed sign-in
name: failed_sign_in
detection:
  selection:
    className: Authentication
    statusName: Failure
  condition: selection
---
title: Successful sign-in
name: successful_sign_in
detection:
  selection:
    className: Authentication
    statusName: Success
  condition: selection
```

- 그룹은 `group-by` 필드의 값으로, 예를 들면 주소 하나입니다. 개수는 롤링으로 셉니다. 두 번의 실행에 나뉜 급증도 그 `timespan` 안에서는 통째로 세며, 이 기간은 최대 24시간입니다.
- `new_value` 는 OneUptime 고유의 유형입니다. Sigma에는 "처음 본" 상관이 없기 때문이며, 최대 30일의 기록과 비교합니다. `value_sum`, `value_avg`, `value_percentile`, `value_median` 은 저장할 때 거부됩니다.
- **탐지 규칙** 의 **유형** 열은 각 규칙의 종류를 보여 주며, 양식은 규칙이 무엇을 찾는지 한 문장으로 알려 줍니다.

### 평가 설정

| 필드 | 하는 일 |
| --- | --- |
| **평가 간격(분)** | 규칙의 실행 빈도. 분 단위 정수로 1~1440. 새 규칙의 양식은 5에서 시작합니다. 실시간에서는 개수를 세는 규칙이 읽는 구간의 길이입니다. |
| **실시간으로 실행** | 새 규칙에서는 꺼짐. 켜면 규칙이 간격마다가 아니라 이벤트가 도착하는 즉시 각 이벤트를 확인합니다. [실시간 규칙](#실시간-규칙) 을 참고하세요. |
| **그룹화 필드** | 선택 사항. `principalHost` 처럼 이 필드의 값이 같은 일치는 함께 세고, 알리고, 중복을 제거합니다. 경고 수백 개 대신 호스트당 하나가 됩니다. |
| **고유 개수 필드** | 선택 사항. 일치한 이벤트 대신 이 필드의 서로 다른 값을 셉니다. 빈 값은 세지 않습니다. |
| **일치 횟수 임계값** | 규칙 간격의 한 구간 안에서 개수가 이 수에 도달할 때만 그룹이 발동합니다. 1~1000000이며, 1이면 일치할 때마다 발동합니다. |

Group By와 Distinct Count는 규칙과 같은 필드 이름을 받습니다. 이것들을 쓰면 임곗값은 "같은 대상에서, 한 구간 안에, 이만큼"을 뜻하며, 위에 모니터를 따로 둘 필요가 없습니다.

| 목표 | Group By Field | Distinct Count Field | 임곗값 |
| --- | --- | --- | --- |
| 모든 일치에 경고 | 비어 있음 | 비어 있음 | 1 |
| 호스트당 경고 하나 | `principalHost` | 비어 있음 | 1 |
| 무차별 대입: 한 IP에서 로그인 실패 5회 | `principalIp` | 비어 있음 | 5 |
| 패스워드 스프레이: 한 IP가 서로 다른 계정 5개에 실패 | `principalIp` | `principalUser` | 5 |
| 포트 스캔: 한 IP가 서로 다른 포트 20개에 접근 | `principalIp` | `targetPort` | 20 |

**그룹화 필드** 가 있고 한 그룹에 이벤트가 둘 이상 필요한 규칙(임계값이 1보다 크거나 **고유 개수 필드** 가 있는 규칙)은 그 필드에 값이 없는 이벤트를 제외합니다. 세면 그 이벤트들이 모두 하나의 값으로 합산되어, 주소 없는 로그인 실패가 모두 하나의 IP 주소가 되기 때문입니다. 이벤트마다 발생하는 규칙은 그런 이벤트에도 계속 발생합니다. **탐지 규칙** 은 규칙 이름 아래에 지난 하루 동안 일치한 이벤트 중 셀 수 없었던 수를 보여 주고, 그 줄에서 이유를 열 수 있습니다. 값이 없던 수와 그중 스크럽 규칙이 숨긴 수, 그리고 **스크럽 규칙 열기** 가 있습니다. 일치한 것을 하나도 셀 수 없었던 규칙은 발생할 수 없으며, 그 **상태** 는 **확인 필요** 가 됩니다. **과거 이벤트에서 실행** 도 읽는 기간에 대해 같은 내용을 알려 줍니다.

### 규칙이 실행되는 시점

OneUptime은 매분, 마지막 실행 이후 간격이 지난 활성화된 규칙을 확인합니다. 각 실행은 이전 실행과 2분 전 사이에 OneUptime에 도착한 이벤트를, 언제 일어났든 읽고 다음으로 넘어갑니다. 이 2분은 아직 기록 중인 이벤트를 위한 여유입니다.

- 개수를 세는 규칙과 상관 규칙은 간격과 같은 길이의 구간에서 세며, 구간은 시계에 맞춰 이어집니다. 간격이 10분이면 09:58과 10:01의 실패는 서로 다른 구간에 들어가 따로 세어지므로, 임곗값을 고를 때 여유를 두세요.
- 워커 중단이나 규칙 재활성화 같은 공백 뒤에는, 다음 실행이 최대 최근 24시간까지 공백 전체를 처리합니다.
- 도착한 이벤트가 저장되기를 기다리는 동안, 예를 들어 ClickHouse가 새 데이터를 받지 않는 동안에는 규칙이 그중 가장 오래된 이벤트보다 먼저 도착한 것만 읽고, 저장되면 거기서부터 이어 가므로 빠지는 이벤트가 없습니다. 뒤처진 서버는 다른 서버가 저장하는 동안에는 최대 1시간, 저장하는 서버가 하나도 없는 동안에는 최대 하루까지 기다립니다. 그 뒤에는 계속 진행하며, 규칙의 **마지막 오류** 에 완전히 읽지 못한 시간대가 하루 동안 표시됩니다. 위협 정보 확인, 헌트, 전달, 그리고 로그, 트레이스, 네트워크 플로우 확인도 같은 방식으로 기다립니다.
- 너무 오래 걸리거나 케이스, 경고, 인시던트를 기록하지 못하는 등으로 실행이 실패하면 규칙은 그 자리에 머뭅니다. **상태** 에 **실행 실패** 가 표시되고, 다음 간격에, 간격이 더 길면 1시간 안에 다시 시도합니다. 성공한 실행은 마지막으로 성공한 실행 이후 들어온 모든 것을 아무리 오래전이라도 하루씩 읽습니다. 실행을 몇 번 다시 하더라도 각 일치는 케이스, 경고, 인시던트를 한 번만 엽니다. 세 번 이상 실행해도 기록할 수 없는 것은 포기하고 규칙은 계속 진행되며, **마지막 오류** 에 무엇이 빠졌는지 하루 동안 표시됩니다.
- 늦게 도착한 이벤트도 다음 실행이 한 번 읽고, 일어난 시각의 구간에서 셉니다. 그룹은 구간의 개수가 채워질 때 발동하며, 발동은 구간마다 최대 한 번입니다. 일어나고 하루가 넘게 지나서 도착한 이벤트는 저장되고 검색도 되지만 규칙의 실행은 읽지 않습니다. **과거 이벤트에서 실행** 은 읽습니다. 이는 의도된 것으로, 과거 데이터를 채워 넣어도 과거에 관한 경고가 열리지 않습니다. 지난 7일 동안 그렇게 늦게 도착한 이벤트가 있으면 규칙 위의 안내가 개수, 소스, 발생 시기를 알려 주고 그 기간으로 **과거 이벤트에서 실행** 을 엽니다.
- 임계값에 도달한 모든 그룹은 Detection Finding이 되며, 한 번의 실행에서 최대 10,000개입니다. 경고, 인시던트, 케이스는 개수가 가장 많은 100개 그룹에 대해 열리고, 나머지는 규칙에 관한 케이스 하나를 함께 씁니다. 규칙의 **마지막 오류** 에 일치한 그룹 수가 표시됩니다.

### 실시간 규칙

`re` 수정자를 쓰는 규칙을 제외한 모든 규칙은 간격 대신 실시간으로 실행할 수 있습니다. **일치 시** 단계의 **추가 필드** 에서 **실시간으로 실행** 을 켜세요. 그러면 OneUptime이 받는 모든 소스의 모든 이벤트가 도착하는 즉시 규칙과 대조됩니다.

- 이벤트 하나로 발생하는 규칙( **일치 횟수 임계값** 이 1이고 **고유 개수 필드** 가 없는 규칙)은 일치할 때마다 몇 초 안에 케이스, 경고, 탐지 결과를 열며, 간격이 없습니다.
- 개수를 세는 규칙과 상관 규칙은 일정이 읽는 구간에서 셉니다. 구간은 시계에 맞춰 이어지며 각각 **평가 간격(분)** 의 길이입니다. 그룹은 구간의 개수가 채워지는 순간 발동하며, 채운 이벤트가 늦게 도착해도 마찬가지입니다. 발동은 구간마다 최대 한 번이므로, 계속되는 폭주는 다음 구간에서 다시 발동합니다. 상관 규칙의 `timespan` 은 여전히 구간을 넘어 이어집니다.
- 모든 이벤트가 각 규칙과 대조되므로, 한 프로젝트는 최대 50개의 규칙을 실시간으로 실행합니다.
- **탐지 규칙** 에서 실시간 규칙의 **상태** 는 **실시간** 으로 표시되고, 간격 열도 마찬가지이며, 개수를 세는 규칙은 간격 뒤에 표시됩니다. 실패했거나 일치한 내용을 기록하지 못한 확인은 실행의 경우처럼 **마지막 오류** 에 표시되고, 약 40분 동안 다시 시도합니다.
- 켜면 규칙은 먼저 마지막 실행 이후에 도착한 것을 읽으므로, 일정과 실시간 사이에서 빠지는 것이 없습니다. 끄면 2분 전부터 다시 간격에 따라 실행됩니다.
- 비활성화했다가 다시 활성화한 실시간 규칙은 예약된 규칙처럼 꺼져 있던 시간을 먼저 읽으며, 최근 24시간까지 읽습니다.
- 예외와 관심 목록은 다른 규칙과 똑같이 적용되며, **과거 이벤트에서 실행** 도 다른 규칙처럼 이 규칙을 읽습니다.

### 심각도

규칙의 `level` 은 탐지 결과의 심각도입니다. `informational`, `low`, `medium`, `high`, `critical` 은 각각 Informational, Low, Medium, High, Critical이 됩니다. 규칙의 경고와 인시던트에는 프로젝트의 심각도 중 하나가 다음 순서로 지정됩니다.

1. 설정되어 있다면 규칙의 **경고 심각도**(또는 **인시던트 심각도**).
2. 수준과 같은 이름을 가진 여러분의 심각도. 예를 들어 High이며, 대소문자는 가리지 않습니다.
3. 순위에 따라: `critical` 과 `high` 규칙은 가장 무거운 심각도를, 나머지는 가장 가벼운 심각도를 받습니다.

> [!TIP]
> 경고 심각도의 이름을 Sigma 수준(Critical, High, Medium, Low, Informational)에 맞춰 두면, 규칙마다 설정하지 않아도 모든 규칙이 알맞은 심각도에 배정됩니다.

### 경고와 탐지 결과

발동한 그룹마다 제목이 `[Detection] <rule name> — <group value>` 인 경고가, Group By Field가 없는 규칙에서는 `[Detection] <rule name>` 인 경고가 열립니다. 경고가 열려 있는 동안에는 그 그룹의 일치가 더 있어도 새 경고가 열리지 않습니다. 규칙은 일치만 볼 뿐 공격이 멈췄는지는 알 수 없으므로, 경고는 누군가 해결할 때까지 열려 있습니다.

Detection Finding은 제품 `OneUptime Detections` 에서 나온 `Detection Finding` 클래스(OCSF 클래스 2004)의 보안 이벤트로, 규칙의 MITRE 태그, `observables` 맨 앞의 그룹 값, 그리고 다음 속성을 담습니다.

| 속성 | 값 |
| --- | --- |
| `oneuptime.detection.rule_id` | 발동한 규칙의 ID |
| `oneuptime.detection.rule_name` | 규칙 이름 |
| `oneuptime.detection.match_count` | 탐지 결과의 근거가 된 이벤트 수 |
| `oneuptime.detection.distinct_count` | 근거가 된 서로 다른 값의 수(Distinct Count Field가 있는 규칙의 경우) |
| `oneuptime.detection.group_value` | 그룹의 값(Group By Field가 있는 규칙의 경우) |
| `oneuptime.detection.sigma_id` | Sigma 규칙 자체의 `id` |

탐지 결과는 일반 이벤트입니다. **이벤트** 에서 검색하고 **상관 분석** 에서 파고들 수 있습니다. 새 규칙을 조용히 시험하려면, 믿을 수 있을 때까지 탐지 결과를 뺀 모든 동작을 꺼 두세요.

### 예외

예외는 취약점 스캐너, 야간 백업 작업, 계획된 침투 테스트처럼 예상한 것이라서 규칙이 건너뛰는 대상입니다. 규칙을 끄지 않고 그 하나에 대해서만 규칙을 조용히 하며, 규칙의 다른 일치는 계속 발생합니다. 모든 예외는 **제품 → 보안 이벤트 → 탐지 → 규칙 예외** 에 나열됩니다. 거기서 **규칙 예외 추가** 로 추가하거나, 규칙 행의 **예외 추가** , 또는 케이스에 있는 탐지 행의 **예외 추가** 로 추가합니다. 탐지 행에서 추가하면 그 탐지의 규칙과 발생 대상으로 시작합니다.

| 규칙이 건너뛰는 것 | 일치하는 대상 |
| --- | --- |
| **엔티티** | 이벤트가 어디에서 가리키든 그 사용자, 호스트 또는 IP 주소: 행동한 쪽 ( `principalUser` , `principalHost` , `principalIp` ), 행동을 당한 쪽 ( `targetUser` , `targetHost` , `targetIp` ), 또는 `observables` 안 |
| **값** | 한 필드의 값. 필드는 규칙에서 부르는 이름으로 지정합니다: `processName` , `principalUser` 또는 `http.user_agent` 같은 속성 키 |
| **기간** | **시작** 부터 **종료** 까지의 모든 이벤트. 간격은 최대 30일 |

- 값은 대소문자와 관계없이 일치하며, `*` 는 임의의 문자열을 뜻합니다. `svc-*` 는 모든 서비스 계정을, `*.lab.example.com` 은 도메인의 모든 호스트를 건너뜁니다. IP 주소는 `10.20.0.0/16` 같은 범위일 수 있습니다. `*` 만으로 된 값은 거부됩니다. 규칙을 멈추려면 규칙을 끄세요.
- OneUptime 자체 감사 로그의 이벤트는 프로젝트 API 키를 `principalUser` 에서 `api-key:` 와 그 뒤의 ID로 가리킵니다. 그래서 이름이 같은 두 키는 서로 다른 행위자이며, 어떤 플레이북도 키를 정지할 사용자로 제시하지 않습니다. 키의 이름은 이벤트의 메시지와 `audit.api_key_name` 에 그대로 남습니다. 키 이름에 대한 예외는 사용자로든 `principalUser` 의 값으로든 여전히 그 이름의 모든 키를 건너뛰고, `api-key:` 와 그 뒤의 키 ID에 대한 예외는 그 키만 건너뜁니다.
- 각 예외는 **사유** 에 이유를 적고, 목록을 읽는 모든 사람이 이를 봅니다. 누가 언제 추가했는지도 남습니다. 엔티티나 값에는 **만료 시각** 을 둘 수 있으며, 그 뒤로는 규칙이 다시 그것을 봅니다. 기간은 저절로 끝납니다.
- **상태** 는 각 예외의 상태를 보여 줍니다: **활성** , 아직 시작하지 않은 기간의 **예정** , **만료됨** , **종료됨** . **탐지 규칙** 의 규칙 이름 아래 줄에는 활성 예외 수가 표시되고, 규칙 행의 **예외 보기** 는 그 규칙으로 필터링한 목록을 엽니다.
- 건너뛴 이벤트는 규칙이 무엇이든 세기 전에 빠지므로, **일치 횟수 임계값** 에 절대 포함되지 않고 케이스, 경고, 인시던트, 탐지 결과 중 무엇도 열지 않습니다. 예외는 상관 규칙을 포함한 규칙의 모든 실행과 **과거 이벤트에서 실행** 에 적용되지만, 이벤트가 들어오는지 확인하는 테스트 공격에는 절대 적용되지 않습니다.
- 한 규칙의 예외는 최대 100개입니다. 탐지 규칙을 편집할 수 있는 사람이 추가, 변경, 삭제하고, 모든 Security 역할이 읽을 수 있으며, 모든 변경은 프로젝트의 감사 로그에 남습니다.

### 관심 목록

관심 목록은 팀이 한 번 관리하고 어떤 규칙이든 읽을 수 있는 목록으로, VIP 사용자, 중요 호스트, 알려진 악성 파일 해시, 관리자가 로그인할 수 있는 주소 등에 씁니다. 모든 목록은 **제품 → 보안 이벤트 → 탐지 → 관심 목록** 에 있습니다. 그곳에서 **관심 목록 만들기** 로 이름과 담을 항목을 정해 만들거나, **자주 쓰는 목록으로 시작** 에서 자주 쓰는 목록을 추가하세요. 목록 페이지에는 값이 표시되고, **이 목록 사용하기** 에는 규칙에 복사할 수 있는 목록을 읽는 셀렉션과, **이벤트** 나 헌트에서 목록을 읽는 검색이 있습니다.

규칙은 `expand` 와 `%` 기호 사이에 쓴 목록 이름으로 목록을 읽습니다. 다음 규칙은 관리자가 허용 목록에 없는 주소에서 로그인하면 발생합니다.

```yaml title="admin-sign-in-from-outside.yml"
title: Admin sign-in from outside the allowed addresses
detection:
  admin_sign_in:
    className: Authentication
    principalUser|expand: '%admins%'
  allowed:
    principalIp|expand: '%admin_addresses%'
  condition: admin_sign_in and not allowed
level: high
```

- 목록에는 사용자, 호스트, IP 주소, 파일 해시, 도메인, URL, 프로세스, 기타 값 중 하나를 담으며, 만들 때 정합니다. 값은 대소문자와 관계없이 일치하며, `*` 는 임의의 문자열을 뜻합니다. `svc-*` 는 모든 서비스 계정과 일치합니다. IP 주소 목록에는 `10.20.0.0/16` 같은 범위도 담을 수 있고, 파일 해시 목록에는 MD5, SHA-1, SHA-256, SHA-512 해시를 담을 수 있습니다.
- 값은 **값 추가** 로 하나씩 추가하거나 **값 가져오기** 로 한꺼번에 추가합니다. 값을 붙여 넣거나 `.txt` 또는 `.csv` 파일을 고르며, 한 줄에 값 하나를 쓰고 쉼표 뒤에 노트를 붙일 수 있습니다. **목록에 추가** 는 이미 있는 값을 남기고, **목록 바꾸기** 는 가져오기에 없는 값을 제거합니다.
- 값에는 **만료 시각** 을 둘 수 있습니다. 그때부터는 어떤 규칙, 모니터, 헌트, 검색도 그 값을 읽지 않으며, OneUptime이 1분 안에 목록에서 제거합니다. 비워 두면 누군가 제거할 때까지 남습니다.
- **값 내보내기** 는 목록의 값을 `value`, `note`, `expires` 열이 있는 CSV 파일로 내려받으며, 이 파일은 **값 가져오기** 로 다시 읽을 수 있습니다. 첫 줄에서 이 열들을 지정한 파일은 각 값에 노트와 만료 시점을 줍니다. 만료 시점은 `2026-12-31` 같은 날짜나 UTC 날짜와 시간으로 씁니다.
- 목록은 https 주소의 파일에서 읽을 수도 있으며, **매시간**, **6시간마다**, **매일** 중 하나로 다시 읽습니다. 만들 때 **추가 필드** 아래에서 **주소에 있는 파일** 을 선택하세요. 읽을 때마다 목록은 가져오기와 같은 방식으로 읽은 파일 내용이 됩니다. 읽기에 실패해도 값은 바뀌지 않고 목록 페이지에 이유가 표시되며, **지금 읽기** 로 바로 읽을 수 있습니다.
- IP 주소, 파일 해시, 도메인, URL 목록은 값을 관리하는 대신 위협 인텔리전스 피드를 따를 수 있습니다. 이때 목록의 값은 목록 종류에 맞는 피드의 활성 지표이며, 피드를 읽을 때마다 최신 상태로 유지됩니다.
- `expand` 는 단독으로 씁니다. 일치 방식은 목록의 값이 정하기 때문입니다. `observables` 처럼 값이 여러 개인 필드는 그중 하나라도 목록에 있으면 일치합니다. **사용처** 에는 각 목록을 읽는 규칙, 보안 이벤트 모니터, 헌트가 표시되고, 규칙 양식의 YAML 아래에는 그 규칙이 읽는 목록이 표시됩니다.
- 규칙은 대소문자와 관계없이 이름으로 목록을 가리킵니다. 프로젝트에 없는 목록을 가리키는 규칙, 모니터, 헌트는 저장할 때 거부되며, 이들 중 하나가 읽는 목록은 읽는 곳이 없어질 때까지 이름을 바꾸거나 삭제할 수 없습니다.
- 목록의 변경은 그 목록을 읽는 각 규칙의 다음 실행부터 반영됩니다. 상관 규칙과 **과거 이벤트에서 실행** 도 목록을 읽습니다.
- 보안 이벤트 모니터는 **관심 목록으로 필터링** 에서 목록을 읽고, **이벤트** 나 헌트의 검색은 `user:%vip_users%` 처럼 목록을 읽습니다. `-ip:%admin_addresses%` 처럼 앞에 빼기 기호를 붙이면 필드가 목록에 없는 이벤트를 남깁니다.
- 목록 하나에는 값을 최대 5,000개까지 담을 수 있고, 그중 `*` 가 들어간 값은 최대 100개, 범위는 최대 100개입니다. 프로젝트 하나에는 목록을 최대 200개까지 둘 수 있으니, 더 긴 목록은 위협 인텔리전스 피드를 따르게 하세요. 탐지 규칙을 만들거나 편집하거나 삭제할 수 있는 사람은 목록에도 같은 작업을 할 수 있고, 탐지 규칙을 편집할 수 있는 사람이 목록의 값을 추가, 변경, 제거합니다. 모든 Security 역할이 읽을 수 있으며, 모든 변경은 프로젝트의 감사 로그에 남습니다.

### 과거 이벤트에서 실행

**과거 이벤트에서 실행** 은 규칙이 실행되고 있었다면 무엇을 찾았을지를, 아무것도 열거나 보내거나 기록하지 않고 보여 줍니다. 규칙 행에서는 저장된 규칙에 대해, 규칙 양식의 **Sigma 규칙(YAML)** 아래에서는 저장하기 전 양식에 있는 그대로의 규칙에 대해 실행합니다. **지난 24시간** , **지난 7일** , **지난 30일** 중에서 고르세요.

- 규칙은 실행이 세는 방식대로 셉니다. **평가 간격(분)** 만큼의 기간마다 세며, 한 기간에서 그룹의 수가 **일치 횟수 임계값** 에 이르면 그 그룹이 발생합니다. 상관 규칙은 전체 기간에 걸쳐 읽히며, 일치했을 그룹을 각각 무슨 일이 있었는지와 함께 나열합니다.
- 결과는 규칙이 몇 번 발생했을지, 하루에 몇 번인지, 몇 명의 사용자, 몇 개의 호스트나 주소에 대해서인지, 그리고 몇 개의 이벤트가 일치했는지를 알려 줍니다. 가장 많이 발생한 그룹 50개가 각자의 이벤트와 마지막 발생 시각과 함께 나열됩니다.
- 저장된 규칙의 예외가 적용되며, 결과는 예외가 건너뛴 이벤트 수와 막은 발생 횟수를 알려 줍니다. 발생하지 않았을 규칙은 얼마나 가까웠는지를 알려 줍니다: 일치한 이벤트 수와, 어떤 그룹도 한 기간 안에 이르지 못한 임곗값입니다.
- 하루에 20번을 넘게 발생할 규칙은 사람이 다 살펴볼 수 없을 만큼 발생합니다. 결과는 그렇다고 알리고, 규칙을 조용하게 만드는 방법도 함께 보여 줍니다.
- 읽을 수 있는 소스만 읽습니다. 45초가 넘게 걸리는 실행은 멈추고 그렇다고 알립니다. 더 짧은 기간을 고르세요.

## 보안 이벤트 모니터

보안 이벤트 모니터는 필터에 일치하는 이벤트를 롤링 윈도우에서 세고, 그 개수에 일반적인 모니터 기준을 적용합니다. 모니터 상태를 바꾸고, 경고나 인시던트를 열고, 온콜 담당자를 호출합니다. **모니터 → 모니터 생성** 에서 유형으로 **보안 이벤트** 를 골라 만듭니다. 다른 모니터와 함께 그곳에 나열됩니다.

양식에는 **Monitor events that include this text**, **Monitor Security Events for (time)**, **Event Severity**, **이벤트 클래스** 가 표시됩니다. **서비스로 필터링**, **속성으로 필터링**, **관심 목록으로 필터링** 은 **추가 필드** 아래에 있으며, 그 머리글에는 모니터가 쓰는 항목이 표시됩니다. **관심 목록으로 필터링** 은 필드가 [관심 목록](#관심-목록) 중 하나에 있거나 없는 이벤트를 남깁니다. 조건은 **보안 이벤트 수** 를 확인합니다.

이벤트는 더 일찍 일어났더라도 도착한 때부터 윈도우의 길이만큼 셉니다. 일어나고 하루가 넘게 지나서 도착한 이벤트는 세지 않습니다. 연결은 폴링할 때마다 몇 분 치 이벤트를 한꺼번에 가져오므로, 이벤트 수에 대해 또는 이벤트가 오지 않을 때 경고를 받으려면 적어도 연결의 간격만큼 긴 윈도우를 선택하세요.

| | 탐지 규칙 | 보안 이벤트 모니터 |
| --- | --- | --- |
| 일치 대상 | Sigma 규칙 | 심각도, 클래스, 메시지, 서비스, 속성, 관심 목록 필터 |
| 윈도우 | 이어진 윈도우, 실행마다 하나 | 롤링: 최근 5초부터 24시간까지 |
| 그룹별 개수 | 예, **그룹화 필드** 사용 | 아니요: 일치하는 모든 것에 대해 개수 하나 |
| 여는 것 | 경고, 인시던트, 탐지 결과 | 상태, 경고, 인시던트 |
| 회복 | 아니요: 해결될 때까지 경고가 열려 있음 | 예: 개수가 돌아오면 상태도 돌아옴 |

탐지 자체는 임곗값과 함께 규칙으로 작성하세요. 롤링 윈도우, 스스로 회복되는 상태, 상태 페이지, 또는 조건마다 다른 온콜 정책이 필요할 때 모니터를 사용하세요.

### 탐지 지켜보기

탐지 결과도 이벤트이므로, 모니터로 규칙 자체를 지켜볼 수 있습니다.

- 폭풍: `Detection Finding` 클래스에 대한 모니터로 모든 탐지 결과를 셉니다. 한 시간 안에 서로 다른 규칙 스무 개가 발동하는 것은 어떤 규칙도 혼자서는 볼 수 없는 신호입니다.
- 빈도 변화: 한 규칙의 `oneuptime.detection.rule_id` 로 필터링합니다. 매주 한 번 발동하던 규칙이 한 시간에 쉰 번 발동한다면 다른 대응이 필요합니다.
- 침묵: 평소 몇 개씩 보이던 탐지 결과가 0으로 떨어졌다면, 대개 소스가 전송을 멈춘 것입니다. 개수가 어떤 수보다 낮은지 확인하는 조건을 사용하세요.

규칙 행의 **모니터 생성** 동작은 이미 이렇게 설정된 새 모니터를 엽니다. `Detection Finding` 클래스, 규칙의 ID(이름을 바꾸면 달라지는 이름은 쓰지 않음), 그리고 최근 한 시간입니다. 이런 모니터는 그 뒤의 이벤트가 아니라, 실행마다 그룹마다 하나인 탐지 결과를 셉니다. 무언가 발동하기 전에 일정 수의 이벤트를 요구하려면 규칙의 **일치 횟수 임계값** 을 사용하세요.

## 위협 인텔리전스

**위협 인텔리전스** 는 알려진 악성 IP 주소, 도메인, URL, 이메일 주소, 파일 해시의 STIX/TAXII 피드를 구독합니다. 그중 하나를 언급하는 이벤트에는 도착할 때 규칙과 모니터가 필터링에 쓸 수 있는 `threat.*` 속성이 붙고, 매분 최근 이벤트를 피드와 대조해 규칙처럼 경고와 탐지 결과를 엽니다. [위협 인텔리전스](/docs/telemetry/threat-intelligence) 를 참고하세요.

## 보존과 청구

보안 이벤트는 나머지 텔레메트리처럼 수집된 GB 단위로 청구되며, 텔레메트리 보존 기간 동안 보관됩니다. 보존 기간은 **프로젝트 설정 → 텔레메트리 및 APM → 데이터 보존** 에 있는 프로젝트의 **기본 보존(일)**, 또는 이벤트가 속한 텔레메트리 서비스에 설정한 보존 기간입니다. 이벤트의 보존 기간이 끝나면 삭제됩니다.

보안 이벤트에서 과거 이벤트를 읽는 모든 기능은 아직 보관된 이벤트만 읽으며, 더 필요할 때는 그렇게 알려 줍니다:

- 기간이 이벤트 보관 기간보다 긴 **처음 확인됨** 규칙은 보관된 날짜로 값이 새로운지 판단합니다. 기간이 30일이고 보관 기간이 15일이면 경보와 케이스에 `First awsRegion in 15 days` 라고 표시되고, 20일 전에 마지막으로 본 값은 새 값으로 간주됩니다. 규칙의 행에는 **확인 필요** 상태가 표시되고, **오류 보기** 에서 무엇을 바꿔야 하는지 알 수 있습니다. 규칙 양식과 규칙 라이브러리의 규칙 세부 정보는 저장하거나 추가하기 전에 이를 알려 줍니다. 창이 이벤트 보관 기간보다 긴 카운트나 시퀀스는 보관된 이벤트만 셉니다.
- 보관된 이벤트보다 먼저 시작하는 기간에 **과거 이벤트에서 실행** 을 쓰면 보안 이벤트가 15일 동안 보관되므로 15일 전까지 거슬러 보았다고 알려 주며, 찾지 못한 내용은 그 기간에 대해서만 말합니다. 더 일찍 발생했지만 늦게 도착한 이벤트는 여전히 보관되어 읽힙니다. **처음 확인됨** 규칙은 기간 이전 30일 중 얼마나 볼 수 있었는지 알려 줍니다.
- **시간 범위** 가 이벤트 보관 기간보다 긴 헌트는 그보다 오래된 것을 찾지 못하며, 양식이 이를 알려 줍니다.

**프로젝트 설정 → 텔레메트리 및 APM → 데이터 보존** 에는 **기본 보존(일)** 보다 더 이전까지 거슬러 보는 활성화된 규칙이 나열됩니다. 이를 모두 포함하려면 규칙 아래의 **보존 기간 변경** 으로 이벤트를 더 오래 보관하거나, 규칙의 기간을 보관 기간에 맞게 줄이세요. OneUptime은 변경하지 않는 한 15일 동안 보관합니다. 보존 기간은 텔레메트리 비용과, 주소와 사용자 이름 같은 이벤트 속 개인 데이터를 보관하는 기간을 정하기 때문입니다. 새 보존 기간은 그 이후에 도착하는 이벤트에 적용되므로, 그 이벤트들이 오래될수록 규칙은 더 이전까지 볼 수 있습니다.

## 개인 삭제

누군가 GDPR 제17조 등에 따라 자신의 데이터 삭제를 요청하면 **보안 이벤트 → 설정 → 삭제 요청**에서 그 사람을 삭제하세요. **사람 삭제** 버튼을 선택하고, Hash 스크럽 규칙이 숨기기 전에 로그에 기록되어 있던 그대로의 사용자 ID 또는 이메일 주소, 또는 이벤트가 그 자리에 표시하는 토큰을 입력합니다. 이메일 주소는 소문자로도 삭제됩니다. **참조** 필드에는 요청의 티켓 번호와 같은 자체 참조를 입력하고, 그 사람의 이름은 절대 입력하지 마세요.

요청이 하는 일:

- 1분 이내에 그 사람의 이름이 더 이상 표시되지 않습니다. 그때부터 사용자 보관소가 그 사람의 토큰을 거부하므로, 나중 이벤트가 같은 토큰을 가지고 있어도 어떤 이벤트, 케이스, 플레이북도 그 사람의 이름을 다시 표시하지 않습니다. 그 이벤트는 사용자가 보관되지 않은 다른 토큰처럼 토큰을 사용자로 유지합니다. 다시 나타난 토큰을 보관하면 그 사람의 이름이 다시 표시되며, 이는 바로 그 사람이 멈춰 달라고 요청한 일입니다.
- 몇 분 이내에 그 사람에 대한 보관소 항목을 삭제하고, 보관소를 통해 그 사람의 이름을 표시하던 이벤트의 **원본 사용자**, **대상 사용자**, 관찰 가능 항목, 속성에서 토큰을 원래 자리로 되돌립니다. 탐지 규칙이나 위협 인텔리전스 피드가 그 사람에 대해 기록한 Detection Finding 의 메시지, 관찰 가능 항목, 속성에서도 같은 일을 하고, 그런 Finding 마다 `oneuptime.finding_user_erased` 를 표시합니다. 케이스와 탐지의 제목, 엔터티, 보관된 이벤트와 엔터티 위험에서 그 사람을 제거하며, 상관 규칙이 `alice@example.com / 203.0.113.7` 처럼 그 사람을 다른 값과 묶은 경우에도 마찬가지입니다.
- 그 사람의 이름을 표시하던 것들의 지문도 바뀝니다. 탐지 규칙이나 위협 인텔리전스 피드는 사용자처럼 그룹화에 쓰는 값의 지문을 프로젝트 고유의 키로 만들므로, 누구도 추측으로 지문을 알아낼 수 없습니다. Detection Finding 의 이벤트 ID, 탐지, 그리고 탐지가 연 경고와 인시던트에 있는 그 사람의 지문은 토큰의 지문, 즉 규칙이 다음에 그 사람과 일치할 때 만드는 지문이 되므로, 열려 있는 경고는 그 일치들을 계속 묶습니다. 여기에는 Detection Finding을 기록하지 않고 케이스도 열지 않는 상관 규칙도 포함됩니다. 삭제는 그 상관 규칙이 연 경고와 인시던트의 제목, 그리고 같은 그룹에 있는 다른 엔터티의 위험에서 값을 읽고, 지문으로 입증되는 값만 남깁니다.
- 위협 인텔리전스 피드에 그 사람의 이메일 주소가 올라 있으면, OneUptime이 그 일치에 대해 기록한 어떤 것도 더 이상 피드의 지표를 가리키지 않습니다. Detection Finding, 피드가 일치한 이벤트, 탐지와 케이스, 그리고 그 일치가 연 경고나 인시던트에서 지표의 ID는 토큰의 지문인 `[INDICATOR:…]`가 되고, 지표의 이름과 confidence는 사라집니다. `(email-addr, confidence 80)` 은 `(email-addr)` 이 됩니다. 몇 안 되는 주소가 저마다 다른 confidence를 가진 작은 피드에서는 confidence만으로도 한 주소를 되짚어 갈 수 있고, 그 구간도 마찬가지이므로 어느 것도 남기지 않습니다. 같은 이유로 Detection Finding과 탐지는 confidence가 없는 지표와의 일치가 갖는 심각도인 **보통** 을 받으며, 지표의 confidence가 정했던 심각도와는 상관이 없습니다. 피드와 지표의 유형은 남습니다. 이벤트에서도 피드가 일치한 주소가 사라지고, `threat.indicator_value`에는 토큰이 들어갑니다.
- 그 confidence가 정하던 것은, 누구도 직접 설정하지 않았다면 지표에 confidence가 없었던 것처럼 다시 계산됩니다. 일치가 연 케이스는 탐지가 지금 주는 가장 긴급한 우선순위를 받고, 사람들에게 알린 우선순위가 그보다 더 긴급한 일은 없으며, 아직 충족하거나 놓치지 않은 대응 목표는 우선순위가 바뀔 때처럼 옮겨집니다. 일치가 연 경고나 인시던트는 confidence가 없는 일치가 받는 심각도를 받고, 그것을 알린 줄도 그 심각도를 말하며, 리마인더와 인시던트의 SLA 기한도 이를 따릅니다. 누구도 다시 호출되거나 통지받지 않습니다. 온콜 정책이 실행되지 않고 아무것도 게시되지 않습니다. 케이스의 타임라인이나 경고 또는 인시던트의 피드에 남는 한 줄이 삭제를 위해 다시 계산되었다고 알려 주지만, 원래 값은 알려 주지 않습니다. 사람이 연 케이스, 또는 사람이나 플레이북이나 OneUptime AI가 우선순위를 바꾼 케이스는 우선순위를 유지하고, 심각도가 바뀌었거나 confidence가 준 심각도가 아닌 경고나 인시던트는 심각도를 유지합니다.
- 그 사람에 대해 실행하기 위해 승인을 기다리는 플레이북 실행이나 OneUptime AI 작업은 철회되며, 그 이유를 알려 줍니다.

각 요청에는 상태(**대기열에 있음**, **삭제 중**, **삭제됨**, **실패**)와 변경 내용(삭제된 보관소 항목, 더 이상 그 사람의 이름을 표시하지 않는 이벤트와 케이스, 철회된 제안)이 표시됩니다. **삭제 중** 상태인 동안에는 그 아래 한 줄이 어디까지 진행되었는지 알려 줍니다: 케이스와 이벤트에서 그 사람을 제외하는 중, 그 변경이 적용되기를 기다리는 중, Detection Finding을 읽는 중(몇 회차인지, 어느 Finding의 시각까지 읽었는지), 최종 확인이 언제 시작되는지, 그리고 최종 확인 중. 삭제는 요청을 제출하고 2분 뒤, 모든 OneUptime 서버가 그 사람의 이름을 더 이상 표시하지 않게 된 후에 시작되며, 모든 변경이 적용되고 프로젝트의 Detection Finding을 마지막으로 읽었을 때 더 바꿀 것이 남아 있지 않아야 요청이 **삭제됨** 상태가 됩니다. 이 마지막 읽기는 그 사람의 이름을 읽은 탐지가 더는 실행 중일 수 없을 때까지 기다리므로, 요청은 보통 제출하고 약 15분 뒤에 **삭제됨** 상태가 됩니다. 한 번의 실행으로 다 읽을 수 없을 만큼 이벤트나 Detection Finding이 많은 프로젝트는 여러 번의 실행에 걸쳐 읽히며, 각 실행은 이전 실행이 멈춘 곳에서 이어 갑니다. 실패한 요청은 다시 시도되며, 5번 시도한 후에는 이유와 함께 **실패** 상태가 되고 프로젝트 소유자에게 이메일이 발송됩니다. 그 사람의 이름은 여전히 표시되지 않으며, 요청을 다시 제출하면 재시도됩니다.

요청이 남겨 두는 것:

- 사람이 작성한 내용: 메모, 종료 메모, 작업, 증거, 사용자 지정 필드, OneUptime AI가 케이스에 대해 작성한 내용.
- 로그나 연결한 제품에 그 사람이 평문으로 들어 있어서 그 사람의 이름을 표시한 이벤트, 그리고 토큰만 담고 있는 로그와 트레이스 자체.
- 이미 보낸 알림, 탐지가 연 인시던트와 경고의 제목과 설명(위협 인텔리전스 피드의 지표 ID와 confidence는 제외), 케이스의 활동, 내보내기, 백업, 감사 로그.
- 직접 설정한 케이스의 우선순위나 경고 또는 인시던트의 심각도(위와 같음). 그리고 경고나 인시던트가 합류한 에피소드의 심각도: 에피소드의 심각도는 구성원의 심각도와 함께 오르기만 하며 그대로 남습니다.
- 위협 인텔리전스 피드 자체의 지표. 피드는 그 주소를 계속 올려 두며, 지표도 피드에 있는 그대로 남습니다. 어떤 피드가 일치했는지, 지표의 유형, 그리고 언제 일치했는지도 남으므로, 이메일 주소 하나만 올린 피드나 몇 안 되는 주소를 저마다 다른 시기에 올린 피드는 여전히 그 사람을 가리킬 수 있습니다.
- 상관 규칙이 같은 그룹의 다른 엔터티에 대해 계산한 위험. 단, 그 상관 규칙이 프로세스처럼 위험이 없는 값으로도 그룹화하고 경고, 인시던트, 케이스를 하나도 열지 않는 경우입니다. 그 값이 무엇이었는지 알려 주는 것이 남아 있지 않으므로, 그룹의 지문은 그대로 유지됩니다.
- `ENCRYPTION_SECRET`이 변경된 자체 호스팅 OneUptime에서 변경 전에 만들어진 토큰: 이벤트가 표시하는 토큰으로 각각 삭제하세요.

요청에는 제출한 사람과 시각, 참조, 그 사람의 토큰이 보관되며, 보관소는 이 토큰으로 계속 그 사람을 거부합니다. 사용자 ID 또는 이메일 주소와, 삭제 과정에서 그 사람을 찾은 이름은 어떤 페이지, 내보내기, API도 읽을 수 없는 곳에 암호화되어 저장되고, 삭제가 끝나면 지워집니다. ClickHouse에는 토큰만 전송됩니다. 요청은 삭제의 기록이므로 편집하거나 삭제할 수 없습니다.

프로젝트 소유자, 프로젝트 관리자, 보안 관리자, 그리고 개인정보 보호 책임자처럼 Create Security Erasure Request 권한이 있는 사람은 누구나 페이지에서 또는 API의 `/security-user-erasure-request`를 통해 요청을 제출할 수 있습니다. 모든 보안 역할이 요청을 읽을 수 있습니다.

## 문제 해결

:::details 이벤트가 나타나지 않음
`x-oneuptime-token` 의 키와 경로 `/security-events/v1/ingest` 를 확인하세요. 그다음 **이벤트** 의 창을 확인하세요. 바꾸지 않았다면 지난 하루입니다. 이벤트는 자신의 시각에 놓이므로, 타임스탬프가 오래된 이벤트는 창 밖으로 벗어납니다.
:::

:::details 규칙이 전혀 일치하지 않음
규칙의 **상태** 를 확인하세요. **비활성화** 이면 실행되지 않고, **실행 실패** 이면 그 행의 **오류 보기** 에서 이유를 확인할 수 있습니다. 일치할 것으로 예상한 이벤트를 열어 규칙과 필드별로 비교하세요. 일반 값은 필드 전체와 같아야 하므로, 일부만 맞추려면 `contains` 나 `*` 를 쓰세요. 속성은 이벤트에 적힌 이름 그대로 씁니다(`attributes.threat.matched` 가 아니라 `threat.matched`). 임곗값이 1보다 크면 일치가 한 번의 실행 안에, 실시간 규칙이면 한 구간 안에 들어가야 합니다.
:::

:::details 실시간으로 실행을 켤 수 없음
규칙 자체나 상관 규칙이 읽는 규칙이 정규식을 읽기 때문이며, 양식에 그렇게 표시됩니다. `re` 대신 `contains`, `startswith`, `endswith` 를 쓰세요. 한 프로젝트는 최대 50개의 규칙을 실시간으로 실행합니다. 먼저 다른 규칙에서 끄세요.
:::

:::details 개수를 세는 실시간 규칙이 긴 폭주에 한 번만 발동함
그룹이 구간 안에서 개수를 채우는 순간 발동하며, 발동은 구간마다 최대 한 번입니다. 같은 구간에서 그 뒤에 온 이벤트는 새 탐지가 되지 않습니다. 폭주가 계속되면 다음 구간에서 다시 발동합니다. 일정대로 실행했어도 그 구간에서는 몇 분 뒤에 한 번만 발동했을 것입니다.
:::

:::details 규칙이 일치했는데 경고가 열리지 않음
**경고 및 인시던트** 가 **인시던트 선언** 또는 **둘 다 아님** 으로 설정되어 있거나, 같은 규칙과 그룹 값의 경고가 아직 열려 있어 이후 일치가 그 경고에 합쳐지고 있습니다. 규칙이 경고를 열려면 프로젝트에 경고 심각도가 하나 이상 있어야 합니다.
:::

:::details 규칙이 경고를 너무 많이 엶
**그룹화 필드** 의 값마다 경고가 따로 열립니다. 더 큰 단위로 그룹화하거나, 임곗값을 올리거나, Distinct Count Field를 추가하세요. 일치 하나하나보다 빈도가 중요하다면 **경고 및 인시던트** 를 **둘 다 아님** 으로 설정하고 규칙의 탐지 결과에 모니터를 두세요.
:::

:::details 예상한 대상에서 규칙이 발생함
규칙을 끄는 대신 예외를 추가하세요. 케이스에 있는 탐지 행의 **예외 추가** 는 규칙과 발생 대상으로 시작합니다. 규칙 자체를 바꾸려면, YAML 아래의 **과거 이벤트에서 실행** 이 저장하기 전에 바뀐 규칙이 무엇을 찾았을지 보여 줍니다.
:::

:::details 예외가 건너뛰어야 할 것을 건너뛰지 않음
**규칙 예외** 에서 예외의 **상태** 를 확인하세요. **만료됨** 인 예외는 아무것도 건너뛰지 않으며, 기간은 시작과 종료 사이의 이벤트만 건너뜁니다. 엔티티는 행동한 쪽, 행동을 당한 쪽, 이벤트의 `observables` 안에서 찾습니다. 다른 필드의 값을 건너뛰려면 그 필드를 지정한 **값** 예외를 추가하세요. `*` 가 없으면 값이 필드 전체와 같아야 합니다: `svc-*` 는 `svc-backup` 을 건너뛰지만 `svc-` 는 건너뛰지 않습니다.
:::

:::details 관심 목록을 읽는 규칙이 일치하지 않음
목록을 열어 값을 확인하세요. `*` 가 없는 값은 대소문자와 관계없이 필드 전체와 같아야 하며, 위협 인텔리전스 피드를 따르는 목록에는 그 종류에 맞는 피드의 활성 지표만 들어 있습니다. 규칙이 이벤트가 채우는 필드를 읽는지도 확인하세요. **이 목록 사용하기** 는 그 종류의 목록이 보통 들어가는 필드로 시작합니다. 목록의 변경은 규칙의 다음 실행부터 반영됩니다.
:::

:::details 관심 목록의 이름을 바꾸거나 삭제할 수 없음
아직 규칙, 모니터, 헌트가 이름으로 이 목록을 읽고 있으며, 메시지에 그 이름이 표시됩니다. 그곳에서 이름을 바꾸거나 목록을 빼낸 뒤 목록의 이름을 바꾸거나 삭제하세요.
:::

:::details 주소에서 읽는 목록에 오류가 표시됨
목록 페이지의 **주소에서 읽기** 에 주소가 답한 내용과 함께 이유가 표시되며, 목록은 마지막으로 성공한 읽기의 값을 유지합니다. 주소는 `https` 로 시작하고, 로그인 없이 인터넷에서 응답하며, 웹 페이지가 아니라 4MB 이하의 텍스트 또는 CSV 파일을 내려받아야 합니다. **편집** 에서 고친 뒤 **지금 읽기** 를 선택하세요.
:::

:::details 과거 이벤트에서 실행해도 아무것도 찾지 못함
고른 기간과 읽을 수 있는 소스만 읽습니다. 이벤트가 일치했는데도 어떤 그룹도 한 기간 안에 **일치 횟수 임계값** 에 이르지 못했다면, 결과는 몇 개가 일치했는지 알려 줍니다. 임곗값을 낮추거나, 더 긴 **평가 간격(분)** 으로 세세요.
:::

## 다음 단계

:::cards
- [위협 인텔리전스](/docs/telemetry/threat-intelligence): 이벤트를 STIX/TAXII 피드와 대조합니다.
- [보안 케이스 및 플레이북](/docs/telemetry/security-cases): 규칙이 찾아낸 것을 처리하고, 플레이북으로 대응합니다.
- [Google SecOps](/docs/integrations/google-secops): Chronicle의 탐지와 이벤트를 가져옵니다.
- [검색 구문](/docs/telemetry/search-syntax): 검색창이 이해하는 모든 것.
- [권한 레퍼런스](/docs/permissions/reference): Security 역할과 각 역할이 할 수 있는 일.
:::
