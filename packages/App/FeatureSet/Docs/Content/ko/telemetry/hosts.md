# 호스트

명령 하나로 Linux, Windows, macOS 머신을 OneUptime에 추가합니다. 명령이 호스트에 OpenTelemetry Collector를 설치하고, OneUptime이 컬렉터에 구성을 보내 최신 상태로 유지합니다. `config.yaml`을 작성하거나 각 호스트에 복사하거나 맞춰 둘 필요가 없습니다. 호스트가 수집하는 항목을 바꾸려면 컬렉터 구성을 한 번만 편집하면 되고, 그 구성이 적용되는 모든 호스트가 2분 안에 변경 사항을 받습니다.

:::cards
- [호스트 추가](#호스트-추가): Linux, Windows, macOS에서 명령 하나.
- [확인이 필요한 호스트 보기](#확인이-필요한-호스트-보기): 먼저 고장 난 것, 그다음 각 호스트의 상태, CPU, 메모리, 디스크.
- [호스트가 수집하는 항목 변경](#호스트가-수집하는-항목-변경): 시스템과 레이블별 컬렉터 구성, 모든 버전 보관.
- [호스트의 컬렉터 확인](#호스트의-컬렉터-확인): 실행 중인 구성, 그 버전, 구성이 시작되지 않은 이유.
- [구성으로 할 수 있는 일](#구성으로-할-수-있는-일): 호스트를 읽고 이 OneUptime으로만 보냅니다.
:::

## 작동 방식

명령은 OpenTelemetry Collector 릴리스에서 두 프로그램을 설치하고, 각각 릴리스가 게시한 SHA-256으로 검증합니다. 호스트를 읽는 컬렉터인 `otelcol-contrib`과, 컬렉터를 실행하고 OneUptime이 OpAMP(OpenTelemetry Agent Management Protocol)로 보내는 구성에 컬렉터를 유지하는 `opampsupervisor`입니다. 둘 다 `oneuptime-collector` 서비스로 실행됩니다.

```mermaid title="명령 하나 이후에는 OneUptime이 호스트 구성을 유지"
flowchart TB
    command["호스트의<br/>설치 명령"] --> supervisor["opampsupervisor"]
    supervisor -->|"2분마다<br/>구성 요청"| oneuptime["OneUptime"]
    oneuptime -->|"호스트가<br/>실행할 구성"| supervisor
    supervisor --> collector["otelcol-contrib"]
    collector -->|"HTTPS를 통한 OTLP"| oneuptime
```

슈퍼바이저는 약 2분마다 수집 키로 OneUptime에 호스트의 구성을 요청하고, 호스트가 실행 중인 구성과 그 구성이 시작되었는지를 보고합니다. 호스트는 슈퍼바이저가 처음 연결할 때 머신 이름으로 **호스트**에 등록되며, 메트릭과 로그가 도착하는 대로 페이지가 채워집니다.

각 호스트는 다음 순서로 선택되는 구성 하나를 실행합니다.

| 호스트가 실행하는 구성 | 조건 |
| --- | --- |
| 호스트의 **컬렉터** 페이지에서 이 호스트용으로 선택한 구성 | 누군가 구성을 선택한 경우. |
| **컬렉터 구성 목록** 중 이 호스트에 적용되는 첫 번째 구성 | 구성이 호스트의 시스템용이고, 레이블을 지정한 경우 호스트에 그중 하나가 있으면 적용됩니다. |
| 해당 시스템용 OneUptime 기본값 | 적용되는 구성이 없는 경우. |

OneUptime 기본값은 모든 시스템에서 CPU, 메모리, 디스크, 파일 시스템, 네트워크, 프로세스를 읽습니다. Linux에서는 호스트에 있으면 저널과 systemd 유닛을, Windows에서는 System, Application, Security 이벤트 로그, 호스트에 있으면 Sysmon, Microsoft Defender, PowerShell 로그, Windows 서비스를, macOS에서는 `/var/log`의 설치 로그와 Wi-Fi 로그를 읽습니다. 도메인 컨트롤러에서는 디렉터리의 이벤트 로그와 수치도 읽습니다. snap 패키지나 macOS의 `/dev`처럼 설계상 가득 찬 파일 시스템은 제외하므로, 이것들 때문에 High Filesystem Usage 템플릿이 계속 작동하는 일은 없습니다. 기본값은 OneUptime 릴리스를 따르므로, 기본값을 쓰는 호스트는 OneUptime이 기본값에 적용한 개선 사항을 받습니다.

## 시작하기 전에

- 수집 키. **호스트 추가**에서 만들어 주거나, **프로젝트 설정 → 텔레메트리 및 APM → 수집 키**에서 만든 키를 선택하세요.
- 호스트의 관리자 권한. Linux와 macOS에서는 `sudo`, Windows에서는 관리자 권한으로 실행한 PowerShell입니다.
- systemd를 사용하는 Linux, Windows 10 또는 Windows Server 2019 이상, Apple 실리콘이나 Intel의 macOS.
- 호스트에서 OneUptime URL로 나가는 HTTPS(직접 또는 프록시 경유).

## 호스트 추가

:::steps
### 호스트 추가 열기

**제품 → 인프라 → 호스트**를 열고 **호스트 추가**를 선택합니다. 호스트에서 실행 중인 시스템으로 Linux, Windows, macOS 중 하나를 고릅니다. Kubernetes 클러스터의 노드는 대신 [Kubernetes Agent](/docs/telemetry/kubernetes-agent)로 모니터링합니다. Android 키오스크, POS 단말기 및 핸드헬드 디바이스에는 [Android 에이전트](/docs/telemetry/android-agent)를 사용합니다.

### 수집 키 선택

키를 선택하거나 대화 상자에서 새로 만듭니다. 아래 명령에 그 키가 채워집니다.

### 호스트에서 명령 실행

대화 상자에서 명령을 복사해 호스트에서 실행합니다. 약 1분이 걸립니다. 다음은 같은 명령으로, 예시 대신 OneUptime URL과 키가 들어갑니다.

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY
```
@tab Windows
```powershell
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; & ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Url 'https://oneuptime.com' -Key 'YOUR_INGESTION_KEY'
```
:::

각 OneUptime은 자체 설치 프로그램을 제공하므로, 자체 호스팅 OneUptime은 자기 릴리스의 설치 프로그램을 내려줍니다. 두 곳의 `https://oneuptime.com`을 사용자의 URL로 바꾸세요.

### 호스트 대기

대화 상자의 마지막 단계는 호스트를 따라갑니다. 호스트가 연결될 때와 첫 데이터가 도착할 때(보통 1분 이내) 호스트 링크와 함께 알려 줍니다. 호스트의 컬렉터가 문제를 보고하면(예: 시작되지 않은 구성) 무엇이 문제인지 호스트의 **컬렉터** 페이지 링크와 함께 알려 줍니다. 몇 분이 지나도 호스트가 연결되지 않거나 데이터를 보내지 않으면, 확인할 사항을 호스트에서 컬렉터 로그를 읽는 명령과 함께 알려 줍니다. 목록에는 첫 메트릭이 도착할 때까지 **시작 중**으로 표시되고, 그 뒤에는 상태가 표시되어 확인할 것이 없으면 **정상**이 되고 컬렉터는 **실행 중**이 됩니다. 호스트의 **토폴로지** 페이지는 호스트에서 실행되는 것, 호스트를 호출하는 것, 호스트가 호출하는 것을 하나의 지도로 그립니다. [토폴로지](/docs/telemetry/topology#리소스별-지도-열기)를 참고하세요.
:::

## 호스트에 해당하는 것

**호스트** 목록에는 머신에 있는 컬렉터에서 자체 텔레메트리를 보내는 머신이 나열됩니다. 다른 텔레메트리도 `host.name`에 머신을 담지만, 호스트를 추가하지는 않습니다.

- Docker 또는 Podman 호스트의 텔레메트리: `container.runtime`이 들어 있으며 **Docker** 또는 **Podman** 아래에 있습니다.
- Kubernetes 클러스터, 노드, 파드의 텔레메트리: `k8s.cluster.name`, `k8s.node.name` 또는 `k8s.pod.name`이 들어 있으며 **Kubernetes** 아래에 있습니다.
- 컨테이너 자체의 텔레메트리(`container.id`가 들어 있음)와 애플리케이션의 텔레메트리(`telemetry.sdk.name`이 들어 있음): 애플리케이션의 서비스 아래에 있습니다.

이전 릴리스는 이 중 일부를 호스트로 추가했습니다. Docker 및 Podman 호스트, Kubernetes 노드와 파드, 그리고 OneUptime으로 바로 내보내는 앱의 파드마다 하나씩인 호스트로, 롤아웃할 때마다 하나씩 늘었습니다. 업그레이드는 이들을 보관했고, 각각의 피드에 그 이유를 적은 항목을 남겼습니다. 직접 추가한 호스트, OneUptime이 컬렉터를 관리하는 호스트, 호스트 자체의 측정값을 보낸 호스트는 모두 그대로 두었습니다. 보관된 호스트는 **호스트** 목록의 **고급 → 보관됨** 에 있으며, 그곳에서 **보관 취소** 로 하나씩 되돌릴 수 있습니다.

## 확인이 필요한 호스트 보기

**호스트** 목록은 **확인 필요** 로 시작합니다. 고장 났거나 확인이 필요한 모든 호스트를 가장 급한 것부터 보여 주며, 각 호스트의 이유와 해당 페이지로 가는 한 단계를 함께 보여 줍니다. 보고를 멈춘 호스트는 마지막으로 보고한 시각을 알려 줍니다. 확인이 필요한 것이 없으면 카드가 없습니다.

그 아래에서 각 호스트의 **상태** 가 한 단어로 상태를 알려 주고 그 아래에 이유를 보여 주며, **CPU**, **메모리**, **디스크** 는 마지막으로 보고된 값을 보여 줍니다.

| 상태 | 조건 |
| --- | --- |
| **정상** | 보고하고 있으며 확인할 것이 없습니다. |
| **저하됨** | 확인할 것이 있습니다. 파일 시스템 또는 그 inode가 85% 넘게 찼거나, 메모리가 90% 넘게 사용 중이거나, 스왑이 80% 넘게 사용 중이거나, 15분 평균 부하가 코어 수의 두 배를 넘거나, 실패한 systemd 유닛이 있거나, 시작되지 않은 컬렉터 구성이 있는 경우입니다. |
| **비정상** | 심각한 문제가 있습니다. 파일 시스템 또는 그 inode가 95% 넘게 찼거나, 메모리가 95% 넘게 사용 중인 경우입니다. |
| **보고 없음** | 15분 동안 아무것도 들어오지 않았거나, 프로브가 5분보다 긴 간격으로 읽는 호스트라면 읽기가 두 번 연속 빠졌습니다. 마지막 측정값은 더 이상 사실이 아니므로 행에 숫자가 표시되지 않고 마지막으로 보고한 시각이 표시됩니다. |
| **시작 중** | 컬렉터가 최근 십 분 안에 등록되었고 첫 메트릭이 오는 중입니다. 그 뒤에도 아무것도 보내지 않은 호스트는 **아직 데이터 없음** 으로 표시됩니다. |
| **보고 중** | 보고는 하지만 이 규칙이 판단하는 측정값은 보내지 않습니다. 예를 들어 `hostmetrics` 없이 컬렉터를 구성한 호스트입니다. |

측정값은 호스트의 마지막 보고이며, OneUptime이 약 1분마다 호스트에 저장하므로 목록에서 시간 범위를 고를 필요가 없습니다. 막대는 호스트에 확인이 필요하면 노란색, 심각하면 빨간색이 됩니다. **CPU** 는 모든 코어의 사용 시간이며 90%를 넘으면 노란색이 되고 빨간색이 되지는 않습니다. 바쁜 CPU는 일하고 있는 호스트이며, 작업이 쌓이는지는 평균 부하가 알려 줍니다. **디스크** 는 가장 많이 찬 파일 시스템이며 그 아래에 마운트 지점이 표시됩니다. `df` 의 `Use%` 와 같이 root용 예약 공간은 제외합니다.

호스트의 **개요** 도 같은 내용을 보여 줍니다. 컬렉터 상태 옆의 호스트 상태, 가동 시간, 그리고 호스트 자체의 파일 시스템, 메모리, 스왑, 부하, 컬렉터, 실패한 각 systemd 유닛(해당 유닛 페이지를 엽니다)에 대한 **확인 필요** 입니다. **호스트 경고** 는 OneUptime이 호스트에 [권장하는 경고](/docs/monitor/host-monitor#미리-만들어진-경고-템플릿)과 그중 이 호스트를 감시하는 경고를 보여 주며, 그 버튼을 선택하면 나머지가 선택된 채로 **권장 사항** 이 열립니다.

호스트의 가동 시간은 `system.uptime` 에서 가져오며, OneUptime 기본 구성의 `system` 스크레이퍼가 이를 보냅니다. 직접 작성한 구성에도 이 스크레이퍼가 필요합니다. [호스트 OpenTelemetry 컬렉터](/docs/telemetry/host-otel-collector)를 참고하세요.

## 호스트에 레이블 지정

명령에 레이블을 추가하면 호스트가 연결되는 순간부터 그 레이블을 갖습니다.

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY --label env=production --label team=payments
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY --label env=production --label team=payments
```
@tab Windows
```powershell
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12; & ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Url 'https://oneuptime.com' -Key 'YOUR_INGESTION_KEY' -Label 'env=production','team=payments'
```
:::

`env=production`은 레이블 `env:production`이 됩니다. 레이블은 추가될 뿐 제거되지 않습니다. 다른 레이블로 명령을 다시 실행하면 호스트는 두 레이블을 모두 갖습니다. **호스트** 목록이나 **레이블 규칙**으로도 호스트에 레이블을 지정할 수 있습니다. 레이블을 지정한 컬렉터 구성은 그중 하나가 있는 호스트에만 적용되므로, 같은 명령이라도 레이블을 달리하면 호스트 그룹마다 고유한 구성을 줄 수 있습니다.

## 호스트가 수집하는 항목 변경

:::steps
### 컬렉터 구성 만들기

**제품 → 인프라 → 호스트 → 구성 → 컬렉터 구성 목록**을 열고 **컬렉터 구성 만들기**를 선택합니다. 이름, 대상 호스트의 시스템, 그리고 일부 호스트에만 적용하려면 그 호스트의 레이블을 지정합니다. 구성은 해당 시스템의 OneUptime 기본값에서 시작합니다.

### config.yaml 편집

구성 페이지에서 **구성 편집**을 선택하고 YAML을 바꾼 뒤 저장합니다. OneUptime은 먼저 내용을 확인하고, 보낼 수 없는 구성은 이유와 함께 거부합니다. [구성으로 할 수 있는 일](#구성으로-할-수-있는-일)을 참조하세요. Linux 구성에서는 `journald` 리시버의 `operators`를 그대로 두세요. 이는 각 저널 줄을 해당 systemd 유닛 아래에 분류하며, 실패한 유닛의 페이지는 이를 읽어 실패한 이유를 알려 줍니다. operators 없이 작성한 구성은 Linux 기본값의 **구성 보기**에서 가져올 수 있습니다.

### 호스트에 도달하는지 확인

저장된 각 변경 사항은 새 버전이 되며, 적용 대상 호스트는 2분 안에 받습니다. 구성의 **호스트** 탭에는 각 호스트, 그 컬렉터의 상태, 실행 중인 버전이 표시됩니다.
:::

호스트는 목록에서 적용되는 첫 번째 구성을 실행합니다. **컬렉터 구성 목록**의 행을 끌어 순서를 바꾸세요. `env:production` 웹 서버용처럼 범위가 좁은 구성을 먼저, 모든 Linux 호스트용처럼 범위가 넓은 구성을 그 뒤에 둡니다. 각 행에는 그 구성을 실행하는 호스트 수와 그중 실패한 호스트 수가 표시됩니다. 목록 아래의 **OneUptime 기본값 목록** 카드에는 적용되는 구성이 없을 때 호스트가 실행하는 구성과 그것을 실행하는 호스트 수가 표시됩니다. 시스템별로 이를 바꾸려면 해당 기본값에서 **구성 보기**를 선택한 다음 **이 기본값으로 구성 만들기**를 선택하세요.

Windows용 OneUptime 기본값은 Security 이벤트 로그에서 [보안 이벤트](/docs/telemetry/security-events)가 읽는 이벤트만 읽습니다. 로그인과 로그아웃, 시작된 프로세스, 계정·그룹·서비스·예약된 작업·감사 정책의 변경, 로그 지우기입니다. 도메인 컨트롤러에서는 그룹 정책·트러스트·암호 정책의 변경, 도메인 암호 해시의 복사, 해독될 수 있는 RC4 Kerberos 티켓도 읽습니다. 네트워크 및 서비스 로그온과 나머지 모든 Kerberos 티켓은 도메인 컨트롤러나 파일 서버 로그의 대부분을 차지하지만 호스트에 남습니다. 로그 전체를 보내려면 Windows 기본값에서 구성을 만들고, 그 `windows_event_log/security` 수신기에서 `channel: Security`를 `query`와 `operators` 대신 넣으세요. 수신기는 채널과 쿼리 중 하나만 받으며, 둘 다는 받지 않습니다.

도메인 컨트롤러에서는 Windows용 OneUptime 기본값이 Directory Service, DFS Replication, DNS Server 이벤트 로그의 오류와 경고도 보내며, 각각의 로그와 이벤트 ID는 `winlog.channel`과 `winlog.event_id` 속성에 들어 있습니다. 디렉터리의 다섯 가지 수치도 보냅니다. LDAP 세션, 초당 바인드와 검색, 마지막으로 성공한 바인드에 걸린 시간, 대기 중인 복제 작업입니다. 다른 Windows 호스트는 이 세 로그 중 자신에게 있는 것을 보냅니다. DNS 서버의 로그가 그 예입니다. 하나도 없는 호스트는 더 보내는 것이 없고, 컬렉터의 로그가 시작할 때 없는 것을 알려 줍니다. 직접 만든 컬렉터 구성은 그대로 유지됩니다. 이것들을 추가하려면 Windows 기본값의 **구성 보기**에서 수신기 네 개를 복사하고 구성의 파이프라인에 그 이름을 적으세요. [Active Directory](/docs/telemetry/active-directory) 가이드는 이것들로 대시보드, 경고, 보안 규칙을 만듭니다.

### 버전과 되돌리기

구성의 **버전 목록** 탭에는 저장된 모든 변경 사항이 최신순으로, 저장한 사람과 시각과 함께 남습니다. **보기**로 버전을 읽고, **되돌리기**로 호스트에 다시 보냅니다. 되돌린 버전은 어느 버전을 되돌렸는지 적힌 새 버전으로 저장되므로, 목록에서 각 호스트가 무엇을 받았는지 항상 알 수 있습니다.

### 호스트 한 대용 구성 선택

호스트의 **컬렉터** 페이지에서 **구성 변경**을 선택하고 이 호스트만을 위한 구성을 고릅니다. 호스트의 시스템용 구성과 모든 시스템용 구성이 표시됩니다. 자동을 고르면 호스트가 다시 목록 순서를 따릅니다. 선택한 구성이 삭제된 호스트는 자동으로 목록 순서로 돌아갑니다.

### 구성이 시작되지 않을 때

슈퍼바이저는 새 구성으로 전환하기 전에 컬렉터로 구성을 확인하고, 시작되지 않으면 마지막으로 작동한 구성으로 돌아갑니다. 그동안 호스트는 계속 데이터를 보냅니다. 호스트의 **컬렉터** 페이지에는 **구성 실패**와 함께 컬렉터가 읽을 수 없는 로그 파일 같은 컬렉터의 이유가 표시되며, OneUptime은 구성이 바뀔 때까지 그 구성을 호스트에 다시 보내지 않습니다. 호스트에서 원인을 해결했다면 **다시 시도**를 선택해 한 번 더 보냅니다.

## 구성으로 할 수 있는 일

OneUptime이 보내는 구성은 적용 대상인 모든 호스트에서 실행되므로, OneUptime은 저장할 때마다 구성을 확인하고 규칙을 어긴 구성을 거부합니다.

| 규칙 | 이유 |
| --- | --- |
| OneUptime 목록에 있는 receivers, processors, exporters, extensions, connectors만 사용 | 호스트와 호스트의 서비스를 읽기 위한 것입니다. 프로그램을 실행하거나 클라우드나 클러스터 자격 증명을 읽는 구성 요소는 목록에 없습니다. |
| 데이터는 exporter `otlp_http`를 통해서만 호스트를 떠나며, 대상은 `${env:ONEUPTIME_URL}/otlp`, 헤더는 `x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}` | 각 호스트는 설치할 때 쓴 키로 이 OneUptime에 보냅니다. 키를 담은 구성은 없습니다. |
| 사용할 수 있는 `${...}`는 `${env:NAME}`뿐 | `${file:...}`나 `${https:...}`는 모든 호스트에서 읽혀 다른 곳으로 전달될 수 있습니다. |
| journald의 `journalctl_path`처럼 프로그램을 실행하거나 읽은 파일을 보내는 설정은 불가 | 구성은 호스트를 읽는 것 이상을 할 수 없습니다. |

그래도 다른 시스템용 receiver나 그 호스트에 없는 로그 파일처럼, 호스트가 실행할 수 없는 구성이 될 수는 있습니다. 각 호스트의 컬렉터는 전환하기 전에 이를 확인하며, 자세한 내용은 [구성이 시작되지 않을 때](#구성이-시작되지-않을-때)에 설명되어 있습니다.

## 호스트의 컬렉터 확인

호스트를 열고 **컬렉터** 페이지로 이동합니다. 컬렉터의 상태, 실행 중인 구성과 **이 구성인 이유**, 실행 중인 버전, **마지막 보고**, **컬렉터 릴리스**가 표시됩니다. **호스트에서**에는 호스트의 셸에서 확인하는 명령(서비스 실행 여부, 로그, 다시 시작)이 있습니다.

:::tabs
@tab Linux
```bash
sudo systemctl status oneuptime-collector
sudo journalctl -u oneuptime-collector -n 50
sudo systemctl restart oneuptime-collector
```
@tab macOS
```bash
sudo launchctl print system/com.oneuptime.collector
sudo tail -n 50 /usr/local/oneuptime-collector/log/collector.log
sudo launchctl kickstart -k system/com.oneuptime.collector
```
@tab Windows
```powershell
Get-Service oneuptime-collector
Get-WinEvent -FilterHashtable @{ LogName = 'Application'; ProviderName = 'oneuptime-collector' } -MaxEvents 50 | Format-List TimeCreated, Message
Restart-Service oneuptime-collector
```
:::

Linux에서 컬렉터는 권한 없는 사용자 `oneuptime-collector`로 실행되며, 저널과 `/var/log`의 로그를 읽을 수 있도록 `systemd-journal` 및 `adm` 그룹에 속합니다. macOS에서는 launchd 데몬처럼 root로, Windows에서는 모든 이벤트 로그와 Windows 서비스를 읽을 수 있도록 LocalSystem으로 실행됩니다.

## 수동으로 설정한 호스트

[호스트 OpenTelemetry Collector](/docs/telemetry/host-otel-collector) 가이드로 직접 컬렉터를 설치한 호스트는 이전처럼 계속 보고하며, OneUptime은 구성을 보내지 않습니다. OneUptime에 넘기려면 호스트의 **컬렉터** 페이지를 엽니다. 그곳의 명령에는 `--replace-existing`이 붙어 있어 수동으로 설치한 컬렉터(`otelcol-contrib` 서비스)를 중지하고 비활성화하므로 호스트가 두 번 보고하지 않습니다. 호스트의 이름, 기록, 레이블은 그대로 유지됩니다.

## 설치 옵션

이 중 하나를 바꾸거나 새 릴리스로 옮기려면 명령을 다시 실행하세요. 설치한 것을 교체하고 OneUptime의 호스트는 그대로 유지합니다.

| Linux 및 macOS | Windows | 기능 |
| --- | --- | --- |
| `--url URL` | `-Url URL` | OneUptime의 위치. |
| `--key KEY` | `-Key KEY` | 프로젝트의 텔레메트리 수집 키. |
| `--host-name NAME` | `-HostName NAME` | 이 머신이 OneUptime의 어느 호스트인지 그 호스트의 **호스트 이름 (host.name)** 으로 지정합니다. 머신이 스스로 쓰는 이름과는 상관없습니다. 호스트의 **컬렉터** 페이지에 있는 명령에는 이 옵션이 들어 있습니다. |
| `--label KEY=VALUE` | `-Label KEY=VALUE` | 호스트에 레이블을 지정합니다. 레이블이 더 있으면 반복하고, Windows에서는 쉼표로 나열합니다. |
| `--env NAME=VALUE` | `-EnvVar NAME=VALUE` | `${env:NAME}`을 읽는 구성을 위해 컬렉터에 환경 변수를 줍니다. |
| `--version VERSION` | `-Version VERSION` | 설치할 컬렉터 릴리스이며, 기본값은 0.167.0입니다. |
| `--download-url URL` | `-DownloadUrl URL` | GitHub와 같은 폴더 구조를 가진 미러에서 릴리스를 내려받습니다. |
| `--proxy URL` | `-Proxy URL` | 다운로드와 컬렉터의 모든 트래픽을 HTTP 프록시로 보냅니다. |
| `--memory-limit MIB` | `-MemoryLimit MIB` | 컬렉터가 사용할 수 있는 최대 메모리(MiB)입니다. 기본값은 1024, 최소 512이며, 0이면 제한이 없습니다. Linux에서는 이를 넘으면 컬렉터가 다시 시작됩니다. |
| `--replace-existing` | `-ReplaceExisting` | 수동으로 설치한 컬렉터를 중지하고 비활성화합니다. |
| `--uninstall` | `-Uninstall` | 컬렉터와 명령이 설치한 모든 항목을 제거합니다. |

## 제거

:::tabs
@tab Linux
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --uninstall
```
@tab macOS
```bash
curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --uninstall
```
@tab Windows
```powershell
& ([scriptblock]::Create((Invoke-RestMethod -Uri 'https://oneuptime.com/docs/static/scripts/host-collector/install.ps1'))) -Uninstall
```
:::

호스트는 기록과 함께 OneUptime에 남습니다. **호스트** 목록에서 보관하거나 삭제하세요.

## 문제 해결

:::details 명령에서 OneUptime이 키를 거부했다고 표시됨
HTTP `401`: 키가 틀렸거나 만료되었거나 삭제되었습니다. HTTP `422`: 키가 비활성화되었거나, 브라우저 키이거나, 서비스 하나에 고정되어 있습니다. **호스트 추가**에서 활성화된 서버 키를 선택하고 명령을 다시 실행하세요. 호스트의 키가 교체됩니다.
:::

:::details 명령에서 OneUptime을 찾을 수 없다고 표시됨
HTTP `404`: 컬렉터가 구성을 요청하는 주소, 즉 OneUptime URL 뒤에 `/telemetry/opamp/v1`을 붙인 주소가 OneUptime에 닿지 않습니다. `--url`(Windows에서는 `-Url`)이 OneUptime을 여는 주소이고 그 뒤에 아무것도 붙어 있지 않은지 확인하세요. OneUptime 앞에 자체 프록시나 로드 밸런서가 있다면 `/otlp`처럼 `/telemetry/opamp/v1`도 OneUptime으로 보내도록 설정하세요. 컬렉터는 30초마다 계속 요청하므로, 주소가 올바르게 동작하는 즉시 호스트가 연결됩니다.
:::

:::details 호스트가 표시되지 않음
호스트가 HTTPS로 OneUptime URL에 연결할 수 있는지 확인한 뒤, [호스트의 컬렉터 확인](#호스트의-컬렉터-확인)에 있는 해당 시스템용 명령으로 컬렉터 로그를 읽으세요.
:::

:::details 호스트가 연결되지만 데이터가 도착하지 않음
컬렉터는 OneUptime URL 뒤에 `/telemetry/opamp/v1`을 붙인 주소로 연결하지만, 데이터는 OneUptime URL 뒤에 `/otlp`를 붙인 주소로 보냅니다. 호스트와 OneUptime 사이에 프록시, 방화벽 또는 로드 밸런서가 있다면 `/otlp`도 통과시키도록 설정하세요. 보내지 못한 내용은 컬렉터 로그에서 확인할 수 있습니다. [호스트의 컬렉터 확인](#호스트의-컬렉터-확인)을 참고하세요.
:::

:::details 호스트가 구성 실패를 보고함
호스트의 **컬렉터** 페이지에 구성이 시작되지 않은 이유가 표시됩니다. 호스트는 마지막으로 작동한 구성을 계속 실행하며, 구성이 바뀌거나 **다시 시도**를 선택하면 실패한 구성을 다시 받습니다.
:::

:::details 호스트에 '보고 없음'이 표시됨
OneUptime이 15분 넘게 호스트의 슈퍼바이저로부터 소식을 받지 못했습니다. `oneuptime-collector` 서비스가 실행 중인지, 호스트가 여전히 OneUptime에 연결할 수 있는지 확인하세요.
:::

:::details 호스트의 CPU, 메모리 또는 디스크에 대시가 표시됨
OneUptime은 오래된 값을 보여 주기보다 값을 보여 주지 않습니다. 호스트가 **보고 없음** 상태이거나 컬렉터가 `hostmetrics` 를 보내지 않는 경우입니다. 직접 구성한 컬렉터에는 `cpu`, `memory`, `filesystem` 스크레이퍼를 갖춘 `hostmetrics` 리시버가 필요합니다. [호스트 OpenTelemetry 컬렉터](/docs/telemetry/host-otel-collector)처럼 구성하세요.
:::

## 다음 단계

:::cards
- [에이전트 없는 호스트](/docs/telemetry/hosts-agentless): 에이전트를 설치하지 않고 프로브에서 Linux, Windows, SNMP 또는 베어메탈 BMC 호스트를 모니터링합니다.
- [호스트 OpenTelemetry Collector](/docs/telemetry/host-otel-collector): 대신 컬렉터를 직접 설치하고 구성을 작성합니다.
- [호스트 모니터](/docs/monitor/host-monitor): 호스트가 보고하는 내용으로 경고를 받습니다.
- [수집 키](/docs/telemetry/ingestion-keys): 호스트가 보낼 때 쓰는 키를 만들고, 범위를 정하고, 교체합니다.
- [Kubernetes Agent](/docs/telemetry/kubernetes-agent): 클러스터의 노드와 워크로드를 모니터링합니다.
- [Android 에이전트](/docs/telemetry/android-agent): 디바이스 관리자를 통해 Android 키오스크, POS 단말기 및 핸드헬드 디바이스를 모니터링합니다.
:::
