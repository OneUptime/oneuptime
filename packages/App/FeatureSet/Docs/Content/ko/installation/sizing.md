# 사이징 및 용량 계획

[Helm 차트](https://artifacthub.io/packages/helm/oneuptime/oneuptime)로 Kubernetes에 자체 호스팅하는 OneUptime의 CPU, 메모리, 디스크를 계획합니다. 세 데이터 저장소(**ClickHouse**, **PostgreSQL**, **Valkey**)와 애플리케이션을 따로 사이징하고, 아래 단계 중 하나에서 시작해 실제 수치가 나오면 조정하세요.

> [!IMPORTANT]
> 차트의 기본값은 프로덕션용 사이징이 아닙니다. `scale` 프로필이 없으면, 실행되는 서비스는 **CPU와 메모리를 조금만 요청하며** (모두 합쳐 약 2 CPU와 4 GiB), PostgreSQL과 ClickHouse는 메모리 제한 없이 **25 Gi**의 작은 볼륨을 받습니다. 어떤 클러스터에도 차트를 설치할 수 있게 하기 위해서입니다. 시험 사용을 넘어서는 경우에는 [시작 단계](#시작-단계)가 텔레메트리에 맞게 알려 주는 `scale` 프로필과 볼륨을 설정하세요.

대신 서버 한 대에 Docker Compose로 설치했나요? 사이징이 더 간단합니다. [요구 사항](/docs/installation/docker-compose#요구-사항)을 참고하세요(메모리 16 GB, 8코어, 디스크 400 GB 권장).

:::cards
- [각 데이터 저장소를 키우는 요인](#각-데이터-저장소를-키우는-요인): 세 저장소는 각기 다른 요인으로 커집니다.
- [시작 단계](#시작-단계): 텔레메트리에 맞는 `scale` 프로필과 볼륨.
- [고가용성](#고가용성): 데이터 저장소별 복제본과 장애 조치.
- [보존 기간](#보존-기간과-스토리지에-미치는-영향): 디스크를 몇 배로 늘리는 설정.
:::

## 설치 규모 정하기

:::steps
1. 보내는 텔레메트리의 양, 즉 하루에 로그, 메트릭, 트레이스가 몇 GB인지 파악합니다. 가능하면 작은 설치에서 측정하세요.
2. 며칠 동안 보관할지 정합니다. 보존 기간은 ClickHouse의 디스크를 몇 배로 늘립니다([보존 기간](#보존-기간과-스토리지에-미치는-영향) 참고).
3. [스토리지 공식](#스토리지-공식)으로 ClickHouse의 디스크를 계산한 다음, 각 섹션을 보고 PostgreSQL과 Valkey의 디스크를 계산합니다.
4. [시작 단계](#시작-단계)에서 텔레메트리와 보존 기간에 맞는 행을 찾고, 그 행이 알려 주는 `scale` 프로필과 볼륨을 Helm values에 설정합니다.
5. 필요한 데이터 저장소에 [고가용성](#고가용성)을 켜고, 실제 사용량을 지켜보며 조정합니다.
:::

## 각 데이터 저장소를 키우는 요인

OneUptime을 프로덕션에서 운영하려면 데이터 저장소 세 개가 필요합니다. 저마다 다른 요인으로 커지므로 따로 사이징하세요.

```mermaid title="각 데이터 저장소가 커지는 요인"
flowchart TB
    Tel["로그, 메트릭,<br/>트레이스"] -->|"수집 속도<br/>× 보존 기간"| CH[("ClickHouse")]
    State["모니터,<br/>인시던트, 사용자,<br/>작업 큐"] -->|"엔터티 수,<br/>기록, 작업"| PG[("PostgreSQL")]
    Work["캐시, 카운터,<br/>잠금"] -->|"활동량"| VK[("Valkey")]
```

| 데이터 저장소 | 저장하는 것 | 크기를 정하는 것 |
| --- | --- | --- |
| **ClickHouse** | 모든 텔레메트리(로그, 메트릭, 트레이스, 예외, 프로필) | 텔레메트리의 **수집 속도 × 보존 기간**. 스토리지의 약 95%를 차지하며 가장 큰 비용입니다. |
| **PostgreSQL** | 구성과 상태(모니터, 인시던트, 경고, 사용자, 팀, 프로젝트, 워크플로, 상태 페이지, 대시보드). 백그라운드 작업의 큐 | 텔레메트리 양이 아닌 **엔터티 수와 기록**. 천천히 커집니다. 쓰기는 작업과 함께 늘어납니다. |
| **Valkey** | 캐시, 카운터, 잠금, 실시간 업데이트 | **활동량**: 동시에 일어나는 요청, 로그인, 열려 있는 페이지. 메모리에 좌우되며 크지 않습니다. 원본 데이터 저장소가 아닙니다. |

OneUptime은 실행에 객체 스토리지(S3, MinIO)가 전혀 필요 없습니다. Helm 차트를 쓰면 ClickHouse가 오래된 텔레메트리를 콜드 계층으로서 직접 관리하는 S3, GCS 또는 Azure 버킷에 보관할 수 있습니다. [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering)을 참고하세요. 객체 스토리지 백업에도 버킷이 필요합니다. CloudNativePG용 Barman Cloud 플러그인이나 ClickHouse용 [clickhouse-backup](https://github.com/Altinity/clickhouse-backup)이 그렇습니다. 차트 자체의 CloudNativePG 백업(`postgresOperator.cnpg.backup`)은 볼륨 스냅샷을 찍으며 객체 스토리지가 필요 없습니다. CloudNativePG는 오래된 스냅샷을 지우지 않으므로 직접 정리하세요. 그러지 않으면 계속 쌓입니다.

## ClickHouse: 가장 큰 요인

스토리지의 거의 전부와 메모리의 상당 부분이 ClickHouse에 쓰입니다. 모든 로그 줄, 메트릭 포인트, 트레이스 스팬, 예외가 그곳에 저장되기 때문입니다.

### 스토리지 공식

```text
ClickHouse disk ≈ (daily raw telemetry GB ÷ compression) × (retention days + 1) × replicas × 1.3 (headroom)
```

자정마다 삭제가 이루어지기 전에는 하루치가 더 디스크에 있습니다([보존 기간](#보존-기간과-스토리지에-미치는-영향) 참고). 압축률은 신호에 따라 다르며, [시작 단계](#시작-단계)는 로그와 메트릭이 섞인 경우의 값인 3을 사용합니다:

| 신호 | 일반적인 압축률 | 바뀌는 요인 |
| --- | --- | --- |
| 로그 | 약 5:1 | 로그는 압축이 잘 됩니다. |
| 메트릭 | 약 2:1 | 레이블의 **카디널리티**가 높으면 원본 양보다 빠르게 디스크와 메모리가 커집니다. 레이블의 카디널리티를 낮게 유지하세요. |
| 트레이스 | 둘의 중간 | 보내는 스팬 속성에 따라 다릅니다. |

### 계산 예시

**클러스터 10개**로 이루어진 환경에서 클러스터마다 노드 약 10개와 INFO 수준으로 로그를 남기는 파드 100개가 있다면, 대략 **클러스터당 30일 동안 50–150 GB의 원본 로그**(클러스터당 하루 약 1.7–5 GB)가 생깁니다. 전체 환경에서는 메트릭과 트레이스를 더하고 압축한 뒤 대략 **하루 5–15 GB의 압축된 텔레메트리**를 잡아 두세요.

| 보존 기간 | 복제본 1개 | 복제본 2개 + 30% 여유 |
| --- | --- | --- |
| 30일 | ~150–450 GB | **~0.4–1.2 TB** |
| 90일 | ~0.45–1.35 TB | **~1.2–3.5 TB** |

스토리지는 **보존 기간에 비례해** 늘어납니다. 90일 기간은 30일 기간의 약 세 배가 듭니다.

서버가 실행되면 **Admin Dashboard → OneUptime 상태 → 용량**에 ClickHouse 디스크가 얼마나 찼는지, 지난 30일의 추이, 언제 가득 찰지가 표시됩니다. 마스터 관리자는 80%에 이르거나 14일 안에 가득 찰 것으로 예측되면 이메일을 받고, 90%에서 다시 받습니다. [ClickHouse 디스크](/docs/self-hosted/clickhouse-disk)를 참고하세요.

### 메모리와 디스크 종류

- **NVMe나 SSD를 사용하세요.** 텔레메트리는 쓰기가 많고 집계 읽기가 몰려서 발생합니다. 회전식 디스크에서는 ClickHouse가 버거워합니다.
- **ClickHouse에 메모리를 넉넉히 주세요.** 집계 쿼리는 메모리를 많이 씁니다. 대략 *핫* 데이터(최근에 조회된 압축 데이터)의 25–50%로 메모리를 잡고, 실제 프로덕션 환경이라면 실용적인 하한을 16 GB로 두세요.
- **메트릭 카디널리티를 관리하세요.** ClickHouse의 메모리와 디스크 모두에 가장 크게 작용하는 단일 요인입니다. 메트릭을 수집하는 곳에서 카디널리티가 낮은 레이블 규칙을 적용하고, 활성 시계열의 수를 지켜보세요.

## PostgreSQL: 구성과 상태

PostgreSQL은 텔레메트리가 아니라 구성과 운영 상태를 저장하므로 천천히 커지고 ClickHouse에 비해 작게 유지됩니다. 대규모 설치도 보통 수십 GB 수준입니다. 소규모 설치에는 기본 **25 Gi** 볼륨으로 충분하며, 대규모 설치에는 인시던트와 경고 기록의 여유분을 포함해 50–100 GB를 계획하세요.

OneUptime 백그라운드 작업의 큐도 PostgreSQL에 있습니다. 프로브 결과, 온콜 호출, 알림, 워크플로, 예약 작업입니다. 각 작업은 하나의 행으로, 큐에 들어갈 때 기록되고, 워커가 가져갈 때와 끝날 때 바뀌며, 나중에 삭제됩니다. 따라서 PostgreSQL의 쓰기는 모니터가 실행하는 검사 수와 함께 늘어납니다. SSD에 두세요. 큐를 처리하는 각 서버는 새 작업을 알게 되는 연결도 하나 열어 둡니다. 워커가 따라가는 동안에는 큐가 공간을 거의 차지하지 않습니다. 큐마다 최근에 끝난 작업만 보관하기 때문입니다. 워커가 밀리거나 어떤 서버도 큐를 처리하지 않으면, 그 작업은 실행될 때까지 PostgreSQL 디스크에 쌓입니다. [어떤 서버도 큐를 처리하지 않을 때](/docs/self-hosted/architecture#어떤-서버도-큐를-처리하지-않을-때)을 참고하세요.

해결된 인시던트와 경고는 각 프로젝트가 보존 기간을 고를 때까지 남습니다. 모든 프로젝트에 한도를 두려면 **Admin Dashboard → 설정 → 서버 → 데이터 보존**에서 **최대 보존 기간**을 설정하세요. [서버 전체 한도](/docs/incidents/settings#서버-전체-한도)를 참고하세요.

앱, 워커, 프로브의 복제본이 많으면 스토리지보다 데이터베이스 연결이 먼저 부족해질 수 있습니다. 파드마다 기본적으로 최대 50개의 연결을 열고, 함께 제공되는 PostgreSQL은 500개까지 허용합니다. 바로 이런 경우를 위해 차트에는 선택 사항인 연결 풀러 **PgBouncer**(`pgbouncer.enabled`)가 들어 있습니다. 복제본이 많은 설치에서는 켜세요.

## Valkey: 캐시, 카운터, 잠금

캐시 계층은 Redis 7.2의 BSD 라이선스 포크인 [Valkey](https://valkey.io)를 캐시로, 그리고 요청 제한 같은 카운터, 잠금, 실시간 업데이트에 사용합니다. Redis 프로토콜을 쓰는 서버라면 무엇이든 대신 쓸 수 있으며, 아래 사이징은 어느 쪽에나 적용됩니다. Valkey는 **메모리에 좌우되며**, 영속성은 **기본적으로 꺼져 있습니다**. 원본 데이터 저장소가 아니므로 다시 만들 수 있습니다. 백그라운드 작업은 PostgreSQL에서 기다리므로, 쌓여도 Valkey를 채우지 않습니다. 대부분의 설치에는 메모리 2–8 GB면 충분합니다. 차트는 Valkey에 4 Gi의 메모리 제한을 주고 데이터를 그 75%인 3 GiB(`valkey.maxmemory`)로 제한하며, 여기에 이르면 쓰기를 거부합니다. 축출 정책이 `noeviction`이므로 메모리를 지켜보세요. 가득 차면 아무도 로그인할 수 없습니다.

## 애플리케이션 컴퓨팅

데이터 저장소 외에 상태 없는 워크로드도 사이징합니다. `resources`를 직접 설정하기 전까지 각 워크로드는 **작은 요청과 메모리 제한으로** 실행됩니다. 앱, 각 프로브와 그 `browser-runner`는 4 Gi, 워커와 텔레메트리 라이터는 3 Gi, 인그레스 게이트웨이는 2 Gi이며, CPU 제한은 없습니다. 워크로드의 `resources`에 설정한 내용은 이 모두를 대신하므로, 요청과 제한을 함께 설정하세요. 복제본은 하나입니다. 단, 텔레메트리 라이터는 두 개입니다.

| 워크로드 | values 키 | 커지는 요인 |
| --- | --- | --- |
| App: 대시보드, API, 수집 | `app` | 사용자, API 호출, 들어오는 텔레메트리 |
| 워커(앱에서 분리한 경우) | `worker` | 텔레메트리와 백그라운드 작업 처리 |
| 프로브 | `probes` | 활성 모니터 수 |
| 인그레스 게이트웨이 | `nginx` | 요청량 |
| 텔레메트리 라이터(켠 경우) | `telemetryWriter` | 부하에 따라 커지지 않습니다. 모든 텔레메트리 삽입을 ClickHouse로 묶어 보내므로 ClickHouse가 감당할 수 있는 양에 맞춰 사이징합니다 |

각각이 쓸 수 있는 최대 메모리는 컨테이너의 메모리 제한(`resources.limits.memory`)입니다. 더 필요한 것은 Kubernetes가 종료하고 다시 시작합니다. 메모리를 더 주려면 제한을 올리세요. 이제 Node.js로 실행되는 것은 하나도 없으므로 크기를 정할 힙이 없고, `NODE_OPTIONS`는 아무것도 바꾸지 않습니다.

차트에는 **KEDA**가 포함되어 있어, 앱, 워커, 프로브, 글로벌 Runner가 큐에 쌓인 작업량에 따라 확장될 수 있습니다. `keda.enabled`와 함께 각 서비스의 `keda.enabled`(예: `app.keda.enabled`)를 켜세요. `scale` 프로필을 쓰면, 프로필이 실행하는 워커, 크리티컬 워커, 텔레메트리 라이터, 수집 계층은 `keda.enabled`만으로 KEDA에 올라갑니다. 이들의 `keda.enabled`는 처음에 설정되어 있지 않으며, `false`로 두면 KEDA에서 뺄 수 있습니다. 아직 KEDA가 없는 클러스터에서도 같은 설치가 KEDA까지 함께 설치합니다. 차트의 [KEDA 가이드](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Keda.md)를 참고하세요. KEDA가 관리하지 않는 서비스는 대신 CPU나 메모리 기반 자동 확장기(`autoscaling`)를 쓸 수 있습니다.

앱 복제본에 스티키 세션(sticky sessions)을 설정할 필요는 없습니다. 페이지는 실시간 업데이트를 하나의 WebSocket으로 엽니다. 요청은 한 번뿐이고, 그 뒤 연결은 응답한 앱 파드에 머뭅니다. WebSocket을 차단하는 네트워크에서는 브라우저가 HTTP 롱 폴링으로 전환하는데, 롱 폴링의 요청은 모두 같은 앱 파드에 도달해야 하며 인그레스 게이트웨이가 이를 한 파드에 묶어 둡니다. 첫 요청에 대한 게이트웨이의 응답이 응답한 앱 파드를 가리키는 `oneuptime_realtime_route` 쿠키를 설정하고, 페이지의 이후 요청은 그 파드가 실행되는 동안 그 파드로 갑니다. 이는 게이트웨이가 앱으로 여는 연결 풀을 통해 이루어집니다. `nginx.upstreamKeepalive.enabled: false`이면 게이트웨이는 각 요청을 아무 앱 파드로나 보내고, 롱 폴링은 앱 복제본이 하나일 때만 동작합니다. 게이트웨이 대신 자체 인그레스 컨트롤러가 앱으로 요청을 보낸다면(`nginx.enabled: false`), 그곳에서 `/realtime`에 쿠키 어피니티를 설정하세요.

## 많은 모니터 운영하기

각 프로브의 각 워커는 확인할 때가 된 모니터를 배치 단위로 앱 파드에 요청하고, 때가 된 모니터는 정확히 하나의 워커에게만 넘어갑니다. 매분 확인하는 모니터는 모두 매분이 시작될 때 함께 때가 되므로, 중요한 것은 1분 분량의 모니터를 얼마나 빨리 나눠 주느냐입니다. 그보다 드물게 확인하는 모니터는 각자 간격 안에 자기만의 분을 가지므로 1분에 때가 되는 것은 그 일부뿐입니다. [프로브가 확인하는 시점](/docs/monitor/criteria-and-statuses#프로브가-확인하는-시점)을 참조하세요. 아래 수치는 그 전에 39,700개의 모니터(매분 확인하는 28,200개와 모두 같은 분에 때가 되는, 5분마다 확인하는 11,500개)를 복제본 20개짜리 프로브 하나로, 바쁜 데이터베이스처럼 모든 데이터베이스 문을 유휴 머신보다 50 ms 또는 100 ms 느리게 만든 상태에서 측정한 것입니다.

### 모니터를 더 큰 배치로 나눠 주기

각 프로브의 가져오기 한도(Helm 차트에서는 `monitorFetchLimit`, 그 밖에서는 `PROBE_MONITOR_FETCH_LIMIT`)를 10에서 50으로 올리세요. 그러면 요청마다 거의 같은 비용으로 다섯 배의 모니터를 나눠 줍니다. 앱 파드 세 개와 50 ms 느린 문에서 매분의 모니터 28,200개는 19초 안에 나눠졌고(한도 10에서는 44초), 5분마다 때가 되는 39,700개도 19초 안에 나눠졌습니다(한도 10에서는 57초). 이때 프로브 복제본 하나는 워커 수 × 가져오기 한도만큼의 확인을 동시에 실행하며, 워커가 3개라면 150개입니다. 그만큼의 메모리를 주거나 복제본을 추가하세요.

```yaml
probes:
  one:
    monitoringWorkers: 3
    monitorFetchLimit: 50
```

### 스케줄링 한도는 기본값으로 두기

`PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS`(`app.probeSchedulingMaxConcurrentRequests`)는 각 앱 파드가 동시에 처리하는 프로브 요청 수로, 데이터베이스 풀의 5분의 1인 50개 중 10개입니다. 한도는 파드마다 따로 있으므로 추가한 앱 파드는 자기 한도를 함께 가져옵니다. 39,700개가 모두 한꺼번에 때가 되고 문이 100 ms 느린 상태에서, 프로브 하나가 앱 파드 하나에서 초당 313개의 모니터를 받았고, 세 개에서는 659개, 여섯 개에서는 763개를 받았으며, 한도를 20으로 올리자 7% 늘었습니다. 프로브가 하나뿐이면 파드의 모든 슬롯을 쓸 수 있고, 경쟁하는 프로브끼리는 슬롯을 공정하게 나눕니다. Test Monitor 실행에는 전용 슬롯 2개가 있어서, 모니터가 아무리 바빠도 테스트는 프로브의 10초 주기 안에 프로브에 도착합니다. 데이터베이스에 여유가 있는데도 프로브 요청이 계속 슬롯을 기다릴 때만 한도를 올리고, 그때는 파드의 데이터베이스 풀도 함께 늘리세요.

### 프로브 하나 또는 여러 개

각 모니터는 확인해야 하는 위치의 프로브에 두세요. 때가 된 모니터는 동시에 요청하는 복제본이 몇 개든 그 프로브의 복제본 하나에게만 넘어가므로, 복제본이 많은 프로브 하나도 프로브 여러 개만큼 잘 따라갑니다. 모니터가 늦는데 슬롯을 기다리는 요청이 없다면 프로브가 부족한 것입니다. 복제본을 추가하거나, KEDA가 각 프로브를 때가 된 모니터 수에 따라 스케일하게 하세요.

### 프로브가 기다리는 것을 기준으로 오토스케일하기

앱 포트의 `/metrics/probe-scheduling`은 지난 1분 동안 모든 앱 파드가 본 상황을 합산합니다. CPU와 메모리에 더해 그 `queueDepth`를 기준으로 KEDA로 앱 파드를 스케일하고, 모니터가 늦게 나눠지면 경고를 보내세요.

```yaml
keda:
  enabled: true
app:
  keda:
    enabled: true
    probeSchedulingQueueDepthThreshold: 5
```

| 필드 | 의미 |
| --- | --- |
| `queueDepth` | 지금 모든 앱 파드에서 슬롯을 기다리는 프로브 요청 수. 몇 분 동안 0보다 크면 앱 파드를 추가하세요. |
| `slotWaitP95Ms` | 가장 바쁜 앱 파드에서 요청이 슬롯을 기다린 시간. |
| `refusalsPerMinute` | 바쁘다는 응답을 받은 프로브 요청 수. |
| `reconnectsAskedPerMinute` | 다음 요청이 다른 앱 파드로 갈 수 있도록 프로브의 연결에 다시 연결하라고 요청한 응답 수. 앱 파드가 밀려 있는 동안 초당 몇 번입니다. 몇 분 동안 0보다 크면 앱 파드를 추가하세요. |
| `dispatchLagP95Seconds` | 간격에 따라 때가 된 시점부터 모니터가 얼마나 늦게 나눠졌는지. 기다리는 요청이 없는데 가장 짧은 간격에 가깝다면 프로브 복제본을 추가하세요. |
| `monitorsLateByAnIntervalPerMinute` | 꼬박 한 간격 늦게 나눠진 모니터 수, 즉 건너뛴 확인. |
| `monitorTestWaitP95Seconds` | Test Monitor 실행이 프로브를 기다린 시간. |

## 시작 단계

하루에 보내는 텔레메트리와 보관 기간을 찾은 다음, 그 행의 `scale` 프로필과 볼륨을 Helm values에 설정하세요. "프로필 기본값"으로 표시된 볼륨은 프로필이 새 설치에 주는 볼륨입니다. 나머지는 `clickhouse.persistence.size`와 `postgresql.primary.persistence.size`로 직접 설정하세요. Helm 차트의 [사이징 페이지](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/sizing.md)에도 같은 표가 각 프로필이 실행하는 모든 것과 함께 있습니다.

| 하루 텔레메트리(압축 전) | 보관 기간 | `scale` | ClickHouse 볼륨 | PostgreSQL 볼륨 | 파드 요청량(최소) | Docker Compose |
| --- | --- | --- | --- | --- | --- | --- |
| 최대 7 GB | 15일 | `small` | 50Gi(프로필 기본값) | 25Gi(프로필 기본값) | 2.0 CPU, 4.1 GiB | `docker-compose.yml` |
| 최대 7 GB | 30일 | `small` | 100Gi | 25Gi(프로필 기본값) | 2.0 CPU, 4.1 GiB | `docker-compose.yml` |
| 최대 30 GB | 15일 | `medium` | 200Gi(프로필 기본값) | 100Gi(프로필 기본값) | 9.9 CPU, 19.8 GiB | `docker-compose.yml` 및 `docker-compose.scale.yml` |
| 최대 30 GB | 30일 | `medium` | 400Gi | 100Gi(프로필 기본값) | 9.9 CPU, 19.8 GiB | `docker-compose.yml` 및 `docker-compose.scale.yml` |
| 최대 30 GB | 90일 | `medium` | 1200Gi | 100Gi(프로필 기본값) | 9.9 CPU, 19.8 GiB | `docker-compose.yml` 및 `docker-compose.scale.yml` |
| 최대 100 GB | 30일 | `large` | 샤드 2개 각각에 1Ti(프로필 기본값) | 500Gi(프로필 기본값) | 44.3 CPU, 131.3 GiB | 없음 |
| 최대 100 GB | 90일 | `large` | 샤드 2개 각각에 2Ti | 500Gi(프로필 기본값) | 44.3 CPU, 131.3 GiB | 없음 |
| 최대 400 GB | 90일 | `petabyte` | 샤드 4개 각각에 4Ti(프로필 기본값) | 2Ti(프로필 기본값) | 119.0 CPU, 348.0 GiB | 없음 |

ClickHouse 볼륨은 측정한 설치가 아니라 [스토리지 공식](#스토리지-공식)에서 나온 값입니다. [결정하기 전에 측정하기](#결정하기-전에-측정하기)에서 말하듯 직접 디스크를 지켜보며 조정하세요. `large`와 `petabyte` 행은 새 설치에서 `highAvailability: true`가 필요합니다. 이 설정은 ClickHouse를 Altinity 오퍼레이터에서 프로필의 샤드 수와 샤드마다 복제본 두 개로 실행합니다. 이 행의 볼륨은 각 복제본의 볼륨으로 `clickhouseOperator.altinity.persistence.size`로 설정하고, PostgreSQL의 볼륨은 `postgresOperator.cnpg.persistence.size`로 설정합니다.

요청량은 자동 확장이 파드를 더하기 전, 가장 적은 파드 수에서 OneUptime의 파드와 내장 데이터베이스가 요청하는 양입니다. `highAvailability`를 쓰면 오퍼레이터가 데이터베이스를 더 많은 파드로 실행하며, 각 파드가 따로 요청합니다. PostgreSQL 인스턴스 세 개, ClickHouse 샤드마다 복제본 두 개, ClickHouse Keeper 노드 세 개입니다. Docker Compose는 모든 것을 서버 한 대에서 실행하므로 `medium`까지이며, 행에 적힌 파일을 사용합니다([Docker Compose](/docs/installation/docker-compose) 참고).

프로필은 새 볼륨의 크기만 정합니다. 볼륨이 이미 있는 설치에서는 더 큰 크기를 설정하고 `helm upgrade`를 실행하세요. 스토리지 클래스가 허용하는 경우 차트가 각 볼륨을 그 자리에서 늘립니다.

텔레메트리를 받는 모든 파드는 ClickHouse가 저장할 때까지 노드 자체 디스크의 로그에도 텔레메트리를 씁니다. 노드의 디스크가 작거나 느리면 이 로그에 볼륨을 주세요. 차트의 `telemetryWal.volume`을 더 빠른 `telemetryWal.storageClass`와 함께 `claim`으로 설정하거나 `memory`로 설정하면 됩니다. 차트의 [구성 페이지](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#telemetrys-write-ahead-log)에서 이들을 비교합니다.

이 단계는 OneUptime 백엔드의 사이징입니다. 모니터링하는 각 클러스터에 설치하는 에이전트는 [Kubernetes 에이전트](/docs/telemetry/kubernetes-agent) 페이지에서 다루며, 그 페이지에서 에이전트가 보내는 데이터 양을 줄이는 방법도 볼 수 있습니다.

## 고가용성

차트에 내장된 데이터 저장소는 모든 `scale` 프로필에서 기본적으로 **단일 인스턴스**로 실행됩니다. 새 설치에서는 `highAvailability: true` 설정 하나로 PostgreSQL과 ClickHouse가 고가용성을 갖춥니다:

| 데이터 저장소 | 고가용성 구성 |
| --- | --- |
| **PostgreSQL** | `highAvailability: true`는 함께 제공되는 [CloudNativePG](https://cloudnative-pg.io) 오퍼레이터(`postgresOperator.cnpg.enabled`)에서 **인스턴스 3개**(`postgresOperator.cnpg.instances`)로 실행합니다. 기본 인스턴스 하나와 핫 스탠바이 둘로 구성되며 자동 장애 조치가 됩니다. |
| **ClickHouse** | `highAvailability: true`는 함께 제공되는 [Altinity](https://github.com/Altinity/clickhouse-operator) 오퍼레이터(`clickhouseOperator.altinity.enabled`)에서 **샤드당 복제본 2개 이상**(`clickhouseOperator.altinity.cluster.replicasCount`)으로 실행합니다. 함께 제공되는 ClickHouse Keeper는 쿼럼을 위해 **노드 3개**로 실행됩니다. 노드 하나의 디스크나 메모리가 한계가 되면 샤드(`shardsCount`)를 추가하세요. |
| **Valkey** | 차트는 Valkey를 복제하지 않으므로 캐시는 **단일 파드**로 유지됩니다. 장애 조치가 되는 캐시가 필요하면 Sentinel을 쓰는 직접 운영하는 Redis나 Valkey(`externalValkey.sentinel`), 또는 관리형 서비스의 기본 엔드포인트(`externalValkey`)를 OneUptime이 가리키게 하세요. 클러스터 모드 엔드포인트는 쓰지 마세요. |

> [!WARNING]
> `highAvailability: true`는 데이터를 옮기지 않습니다. 기존 설치에서는 단일 인스턴스 데이터베이스가 그대로 남고, 설치 노트에 각 데이터베이스를 오퍼레이터로 옮기는 업그레이드가 출력됩니다. 차트 가이드에 설명된 대로입니다. [PostgreSQL](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md)용과 [ClickHouse](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md)용이 있습니다. 오퍼레이터를 직접 켜면 비어 있는 새 데이터베이스가 시작되므로, 데이터가 옮겨질 때까지 차트가 이를 거부합니다.

## 보존 기간과 스토리지에 미치는 영향

텔레메트리 보존 기간은 **일 단위로 세는 ClickHouse TTL**입니다. 모든 에디션에는 프로젝트 기본값이 있으며, **프로젝트 설정 > 텔레메트리 및 APM > 데이터 보존**(**기본 보존(일)**)에서 설정합니다. 아무것도 설정하지 않으면 15일입니다. [Enterprise Edition](/docs/self-hosted/enterprise)은 재정의를 추가합니다. 신호별(로그, 트레이스, 메트릭, 프로필), 로그 심각도와 트레이스 상태별, 서비스나 리소스별 재정의입니다.

로그, 메트릭, 트레이스, 예외, 프로필은 보존 기간이 끝난 뒤 첫 자정(ClickHouse 서버 시간)에 하루치씩 삭제됩니다. 덕분에 만료되는 동안 ClickHouse가 각 날짜의 데이터를 몇 시간마다 다시 쓰지 않아도 됩니다. 보존 기간은 각각 따로 끝납니다. 90일 동안 보존되는 오류 트레이스가 같은 날의 나머지 트레이스를 디스크에 붙잡아 두지 않습니다. 자정 직전에는 보존 기간보다 최대 하루치가 더 디스크에 남아 있으므로, 로그, 메트릭, 트레이스, 예외, 프로필은 **보존 일수 + 1**로 사이징하세요.

보존 기간은 ClickHouse의 스토리지를 몇 배로 늘리므로 디스크를 사이징하기 전에 정하세요. 오래된 텔레메트리를 더 저렴한 스토리지에 보관하려면, ClickHouse가 볼륨을 채워 갈 때 Helm 차트가 이를 직접 관리하는 S3, GCS 또는 Azure 버킷으로 옮기게 할 수 있습니다. [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering)을 참고하세요. 컴플라이언스를 위해 수년간 보관해야 한다면 보존 기간을 늘리고 그에 맞게 ClickHouse 스토리지나 그 버킷을 사이징하거나, 원하는 외부 보관소로 내보내세요.

## 결정하기 전에 측정하기

텔레메트리 양은 애플리케이션 로그의 상세도, 네임스페이스 수, 스크레이프 간격, 어딘가에서 DEBUG 로깅이 켜져 있는지에 따라 크게 달라집니다. 위의 단계는 출발점으로 삼고, **최소 4주 동안 환경에서 데이터를 수집해**, 신호별로 하루 실제 GB를 측정한 다음 실제 데이터를 바탕으로 보존 기간과 스토리지를 정하세요.

OneUptime이 실행되면 **Admin Dashboard → OneUptime 상태 → 용량**의 **용량 계획**이 이를 대신 측정합니다. 지난 30일 동안 날마다 들어온 텔레메트리를 더하고, ClickHouse 디스크가 어느 크기에서 안정되는지 계산한 다음, 용량 검사를 읽습니다. 위의 단계는 어디서 시작할지를 말할 뿐, 프로필이 받을 수 있는 최대치가 아닙니다. 프로필을 고르지 않은 경우에만 계획이 이 단계를 따르고, 서버에 부족한 것이 있을 때 더 큰 프로필을 알려 줍니다. 한도에 거의 도달했거나, ClickHouse가 저장하는 것보다 빠르게 들어와 텔레메트리가 거부되는 경우입니다. 무엇을 어느 날짜 동안 측정했는지 말하며, 바꿀 내용을 출력합니다. Kubernetes에서는 `scale`을 설정하는 `helm upgrade`와, ClickHouse 볼륨에 데이터가 안정되는 크기의 1.5배를 담을 공간이 없을 때는 볼륨의 크기도 출력하고, Docker Compose에서는 `npm start` 전에 추가할 `config.env` 줄을 출력합니다.

## 다음 단계

:::cards
- [Docker Compose](/docs/installation/docker-compose): 서버 한 대에 설치할 때의 요구 사항.
- [자체 호스팅 아키텍처](/docs/self-hosted/architecture): 구성 요소가 어떻게 맞물리는지 알아봅니다.
- [Kubernetes 에이전트](/docs/telemetry/kubernetes-agent): 클러스터의 텔레메트리를 보내는 수집기.
- [Enterprise Edition](/docs/self-hosted/enterprise): 보존 기간 재정의와 그 밖의 Enterprise 기능.
:::
