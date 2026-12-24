# Ceph 모니터

Ceph 모니터는 하나의 Ceph 클러스터(상태, 상태 확인, 모니터 쿼럼, OSD, 풀, 배치 그룹)를 감시하고, 상태가 나빠지거나 OSD가 다운되거나 용량이 부족해지는 순간 알려 줍니다. Ceph mgr의 `prometheus` 모듈이 내보내고 OneUptime Ceph Agent가 수집한 `ceph_*` 메트릭을 읽으므로, 외부에서 아무것도 프로브하지 않습니다.

:::cards
- [모니터 만들기](#ceph-모니터-만들기): 대시보드에서 진행하는 6단계.
- [템플릿](#기본-제공-경고-템플릿): 보고를 멈춘 클러스터, 상태, OSD, 배치 그룹, 용량에 대한 24개의 기본 제공 경고.
- [상태 확인](#상태-확인-시리즈): 모든 Ceph 상태 확인에 대해 이름으로 경고를 설정합니다.
- [메트릭](#수집되는-메트릭): 모니터가 경고를 보낼 수 있는 모든 `ceph_*` 시리즈.
:::

## 작동 방식

Ceph mgr의 `prometheus` 모듈은 클러스터의 메트릭을 포트 9283에서 제공합니다. OneUptime Ceph Agent는 30초마다 모든 mgr 데몬을 스크레이프하고(활성 mgr이 응답하며, 대기 mgr은 역할을 넘겨받기 전까지 아무것도 반환하지 않습니다), Ceph 고유의 레이블(`ceph_daemon`, `pool_id`)을 유지한 채 클러스터 이름 `ceph.cluster.name`을 붙여 OTLP로 OneUptime에 메트릭을 보냅니다. 첫 데이터가 도착하면 클러스터가 등록됩니다.

Ceph 모니터는 하나의 클러스터에 연결됩니다. 매분 그 클러스터의 메트릭에 대해 쿼리를 실행하고 결과를 기준과 비교합니다.

```mermaid title="Ceph 클러스터에서 인시던트까지"
flowchart TB
    subgraph cluster["사용자의 Ceph 클러스터"]
        direction LR
        active["활성 mgr"]
        standby["대기 mgr"]
    end
    active -->|"포트 9283의 메트릭"| agent["OneUptime Ceph Agent"]
    standby -.->|"장애 조치 후"| agent
    agent -->|"OTLP로 보내는 Ceph 메트릭"| oneuptime["OneUptime"]
    oneuptime -->|"첫 데이터"| registered["클러스터 등록됨"]
    oneuptime --> monitor["Ceph 모니터"]
    monitor -->|"매분"| criteria{"기준 충족?"}
    criteria -->|"예"| incident["인시던트 또는 경고"]
    criteria -->|"아니요"| online["모니터 온라인"]
```

## 시작하기 전에

- 클러스터에서 **mgr `prometheus` 모듈을 활성화합니다**:

  ```bash
  ceph mgr module enable prometheus
  ```

- 포트 9283으로 모든 mgr 데몬에 접근할 수 있는 머신에 **Ceph Agent를 설치**하고, 그 데몬을 모두 `CEPH_MGR_ENDPOINTS`에 나열합니다. 설치 방법은 [Ceph 에이전트 가이드](/docs/telemetry/ceph)에서 다룹니다.
- **클러스터가 등록되었는지 확인합니다.** 첫 스크레이프 후 약 1분이 지나면 에이전트의 `CEPH_CLUSTER_NAME` 이름으로 **제품 → 인프라 → Ceph → 모든 클러스터**에 표시됩니다.
- **상태 확인 경고를 쓰려면** Ceph Quincy 이상을 실행하세요. 이전 릴리스는 `ceph_health_detail`을 내보내지 않습니다.

## Ceph 모니터 만들기

:::steps
### 새 모니터 시작하기

**모니터**로 이동해 **모니터 생성**을 클릭합니다.

### Ceph 선택하기

**모니터 유형**에서 **더 많은 모니터 유형**을 클릭하고 **인프라** 아래의 **Ceph**를 선택하거나, 검색 상자에 `ceph`를 입력합니다. **이름**을 입력하고(인시던트와 경고 제목에 쓰입니다) **다음**을 클릭합니다.

### 클러스터 선택하기

**Ceph Monitor Configuration**에서 **Ceph 클러스터** 목록의 클러스터를 선택합니다. 데이터를 보낸 적이 있는 모든 클러스터가 목록에 있습니다. 고르고 나면 필드 아래 줄에 데이터가 들어오는지 표시됩니다. **Ceph 클러스터 추가** 는 키가 채워진 설정 단계를 열고, 첫 데이터를 기다립니다.

### 감시할 대상 선택하기

새 모니터는 **경고 대상** 아래의 **Cluster Stopped Reporting** 에서 시작합니다. 다른 것을 감시하려면 다음 중 하나를 사용합니다.

- **변경**: 다른 [템플릿](#기본-제공-경고-템플릿)을 고릅니다. 템플릿이 메트릭, 필터, 집계, 시간 범위, 임계값을 설정하고, 아래의 기준을 템플릿의 기준으로 바꿉니다. **시간 범위**는 그 뒤에도 바꿀 수 있습니다.
- **Custom Metric** (**추가 필드** 안): **Ceph Metric**에서 메트릭 하나를 고른 다음 **집계**와 **시간 범위**를 설정합니다. **OSD**와 **풀 ID**로 데몬 하나나 풀 하나로 좁힐 수 있습니다. pool 또는 데몬마다 따로 있는 메트릭은 pool별, 데몬별로 판단되며 각각 인시던트를 하나씩 받습니다.
- **고급** (**추가 필드** 안): **메트릭 선택**에서 쿼리와 수식을 직접 만듭니다. 예를 들어 `ceph_cluster_total_used_bytes / ceph_cluster_total_bytes`로 사용 용량 비율을 구합니다. **그룹화 기준**에 `ceph_daemon` 또는 `pool_id`를 지정하면 데몬이나 풀마다 따로 판단합니다.

### 기준 확인하기

**기준**에서 각 기준을 열고 **메트릭**, **집계**, **조건**, **임계값**을 확인합니다. 템플릿을 쓰면 이 값들이 채워집니다. **Custom Metric**이나 **고급**을 쓰면 모니터는 [기본 기준](#기본-기준)으로 시작하는데, 이 기준은 메트릭이 데이터를 보내지 않는 것만 알아차리므로 직접 임계값을 설정하세요.

### 모니터 만들기

**모니터 생성**을 클릭합니다. OneUptime이 모니터 페이지를 열고 매분 모니터를 평가합니다. 모니터가 만든 인시던트와 경고는 클러스터의 **인시던트** 페이지와 **경고** 페이지에도 표시됩니다.
:::

> [!TIP]
> 여러 템플릿을 한 번에 설정하려면 **제품 → 인프라 → Ceph**에서 클러스터를 열고 **권장 사항**으로 이동합니다. 원하는 템플릿과 호출할 사람을 고르면 OneUptime이 템플릿마다 모니터를 하나씩 만듭니다.

## 모니터 설정

| 필드 | 탭 | 역할 |
| --- | --- | --- |
| **Ceph 클러스터** | 전체 | 필수. 모든 쿼리를 `resource.ceph.cluster.name`으로 한정합니다. |
| **OSD** | Custom Metric, 고급 | 선택. `ceph_daemon` 레이블과 정확히 일치해야 합니다. 예: `osd.3`. |
| **풀 ID** | Custom Metric, 고급 | 선택. `pool_id` 레이블과 정확히 일치해야 합니다. 예: `2`. |
| **Ceph Metric** | Custom Metric | [카탈로그](#수집되는-메트릭)의 메트릭 하나. |
| **집계** | Custom Metric | 샘플을 합치는 방법: **평균**, **최대** 또는 **최소**. 처음에는 그 메트릭의 일반적인 집계로 설정됩니다. 합계나 개수는 1분 동안의 모든 스크레이프를 더해 버리므로 **고급** 에 맡깁니다. |
| **시간 범위** | 전체 | 쿼리가 읽는 이동 창으로, **Past 1 Minute**부터 **Past 365 Days**까지입니다. 새 모니터는 **Past 1 Minute**로 시작하고, 템플릿은 자체 값을 설정합니다. |
| **메트릭 선택** | 고급 | 쿼리 빌더: **메트릭**, **집계 기준**, **속성으로 필터링**, **그룹화 기준**, 그리고 쿼리를 합치는 **메트릭 추가**와 **수식 추가**. |

풀 데이터 시리즈에는 `pool_id` 레이블만 있습니다. 풀 이름은 `ceph_pool_metadata`에만 있습니다. 풀 시리즈는 `pool_id`로 필터링하고 그룹화하며, 이름이 필요하면 `ceph_pool_metadata`에서 찾아봅니다.

### 상태 확인 시리즈

`ceph_health_detail` 은 **상태 확인마다 하나의 시리즈** 를 내보내며, 레이블은 `name`(예: `OSD_NEARFULL` 또는 `RECENT_CRASH`)과 `severity` 입니다. 점검의 시리즈는 점검이 활성인 동안 `1`, 해제된 뒤에는 `0` 이며, 한 번도 발생하지 않은 점검에는 시리즈가 없습니다. 모든 Ceph 상태 확인에 대해 경고를 보내려면 그 `name`으로 필터링하고, **최대**가 `0`을 넘으면 발생시키고, **데이터가 없는 경우**를 **Treat As Zero**로 설정해 `0`에서 복구되게 합니다. 상태 확인 템플릿이 바로 이렇게 만들어져 있습니다. `ceph_daemon_health_metrics`도 데몬별로 같은 방식으로 동작하며, `type` 레이블(예: `SLOW_OPS`)과 `ceph_daemon`이 키입니다.

## 기본 제공 경고 템플릿

**경고 대상** 목록에는 보고를 멈춘 클러스터, 클러스터 상태, OSD, 배치 그룹, 용량을 다루는 24개의 템플릿이 있습니다. 각 템플릿은 완전한 모니터(쿼리, 레이블 필터, 그룹화, 발생하는 기준과 복구되는 기준)를 만듭니다. 임계값은 수정할 수 있는 출발점입니다.

템플릿은 표에 따로 적혀 있지 않으면 최근 5분을 읽습니다. 기준은 창의 모든 분 동안 조건이 유지될 때만 발생하며, 임계값 기준은 임계값에서 10% 벗어난 지점에서 복구되므로 경계선 근처를 오가는 값 때문에 상태가 깜박이지 않습니다. **심각도**는 선택 목록에 표시되는 레이블입니다. 템플릿이 만드는 인시던트와 경고는 프로젝트에서 가장 심각한 인시던트 심각도와 경고 심각도로 시작합니다.

### 가용성 템플릿

| 템플릿 | 심각도 | 감시 대상 | 발생 조건 | 복구 조건 |
| --- | --- | --- | --- | --- |
| Cluster Stopped Reporting | 심각 | `ceph_health_status`, Count, 최근 10분 | 창 전체에 데이터 없음 | 데이터가 다시 들어옴 |

**Cluster Stopped Reporting** 템플릿은 클러스터에서 10분 동안 아무것도 들어오지 않으면 발생합니다. Ceph Agent가 멈췄거나 OneUptime으로 가는 경로를 잃었거나 토큰이 취소된 경우, 또는 `prometheus` 모듈을 제공하는 mgr이 없는 경우입니다. 데이터가 돌아오면 해결됩니다. 데이터가 끊기면 다른 템플릿은 비교할 값이 없어 마지막 상태를 그대로 유지하고, 상태 확인 템플릿은 보고를 멈춘 클러스터를 정상인 클러스터로 읽으므로, 이를 알려 주는 것은 이 템플릿입니다.

### 클러스터 상태 템플릿

| 템플릿 | 심각도 | 감시 대상 | 발생 조건 | 복구 조건 |
| --- | --- | --- | --- | --- |
| Cluster Health Error | 심각 | `ceph_health_status`, Max, 최근 1분 | 2 이상: `HEALTH_ERR` | 1.8 미만: `HEALTH_WARN` 또는 더 나은 상태 |
| Cluster Health Warning | 경고 | `ceph_health_status`, Max | 1 이상: `HEALTH_WARN` 또는 더 나쁜 상태 | 0.9 미만: `HEALTH_OK` |
| Monitor Quorum Degraded | 심각 | `ceph_mon_quorum_status`, `ceph_daemon`별 Min, 최근 1분 | 모니터가 1 아래로 떨어져 쿼럼에서 빠짐. 모니터마다 인시던트 하나 | 다시 1 |
| Slow Operations | 경고 | `ceph_healthcheck_slow_ops`, Max | 0 초과: 클러스터의 `SLOW_OPS` 체크가 활성 상태 | At 0 or the check clears |
| Daemon Slow Operations | 경고 | `type = SLOW_OPS`인 `ceph_daemon_health_metrics`, `ceph_daemon`별 Max | 0 초과. OSD 또는 모니터마다 인시던트 하나 | 시리즈가 사라짐 |
| Daemon Crash | 심각 | `name = RECENT_CRASH`인 `ceph_health_detail`, Max | 체크가 활성 상태: 보관되지 않은 데몬 크래시가 있음. mgr에는 `ceph_crash_*` 메트릭이 없으므로 이것이 유일한 크래시 신호 | 크래시가 보관됨 |
| Monitor Clock Skew | 경고 | `name = MON_CLOCK_SKEW`인 `ceph_health_detail`, Max | 체크가 활성 상태: 모니터 시계가 허용된 편차(기본값 0.05초)를 넘어 어긋남 | 체크가 사라짐 |
| Monitor Disk Critically Low | 심각 | `name = MON_DISK_CRIT`인 `ceph_health_detail`, Max | 체크가 활성 상태: 모니터 데이터베이스 디스크의 여유 공간이 5% 미만(기본값) | 체크가 사라짐 |
| Monitor Disk Space Low | 경고 | `name = MON_DISK_LOW`인 `ceph_health_detail`, Max | 체크가 활성 상태: 여유 공간이 30% 미만(기본값) | 체크가 사라짐 |

### OSD 템플릿

| 템플릿 | 심각도 | 감시 대상 | 발생 조건 | 복구 조건 |
| --- | --- | --- | --- | --- |
| OSD Down | 심각 | `ceph_osd_up`, `ceph_daemon`별 Min | OSD가 1 아래로 떨어짐. OSD마다 인시던트 하나 | 다시 1 |
| OSD Out | 경고 | `ceph_osd_in`, `ceph_daemon`별 Min | OSD가 1 아래로 떨어짐: 데이터 분산에서 out으로 표시됨 | 다시 1 |
| OSD High Latency | 경고 | `ceph_osd_apply_latency_ms`, `ceph_daemon`별 Avg | 100 ms 초과. OSD마다 인시던트 하나 | 90 ms 이하 |
| OSD Slow Heartbeats | 경고 | `name = OSD_SLOW_PING_TIME_FRONT`와 `name = OSD_SLOW_PING_TIME_BACK`인 `ceph_health_detail`, Max | 둘 중 하나의 체크가 활성 상태: 공용 네트워크나 클러스터 네트워크의 하트비트가 느림. mgr은 핑 시간 게이지를 내보내지 않음 | 두 체크가 모두 사라짐 |

### 배치 그룹 템플릿

| 템플릿 | 심각도 | 감시 대상 | 발생 조건 | 복구 조건 |
| --- | --- | --- | --- | --- |
| Inactive Placement Groups | 심각 | `ceph_pg_total` − `ceph_pg_active`, `pool_id`별 Max | 0 초과: PG가 I/O를 처리하지 못해 PG로 가는 클라이언트 요청이 멈춤. 풀마다 인시던트 하나 | 0 |
| Degraded Placement Groups | 경고 | `ceph_pg_degraded`, `pool_id`별 Max | 0 초과: 객체의 복제본이 설정보다 적음 | 0 |
| Undersized Placement Groups | 경고 | `ceph_pg_undersized`, `pool_id`별 Max | 0 초과: PG가 복제본 수보다 적은 OSD에 매핑됨 | 0 |
| Damaged Placement Groups | 심각 | `name = PG_DAMAGED`와 `name = OSD_SCRUB_ERRORS`인 `ceph_health_detail`, Max | 둘 중 하나의 체크가 활성 상태: 스크러빙에서 손상이나 읽기 오류가 발견됨 | 두 체크가 모두 사라짐 |

### 용량 템플릿

| 템플릿 | 심각도 | 감시 대상 | 발생 조건 | 복구 조건 |
| --- | --- | --- | --- | --- |
| Cluster Near Full | 경고 | `ceph_cluster_total_used_bytes` ÷ `ceph_cluster_total_bytes` × 100 | 85% 초과(Ceph의 기본 nearfull 비율) | 76.5% 이하 |
| Cluster Full | 심각 | 같은 비율 | 95% 초과(Ceph의 기본 full 비율로, 클러스터 전체에서 쓰기가 멈춤) | 85.5% 이하 |
| Pool Near Full | 경고 | `ceph_pool_stored` ÷ (`ceph_pool_stored` + `ceph_pool_max_avail`) × 100, `pool_id`별 | 풀이 담을 수 있는 양의 85% 초과. 풀마다 인시던트 하나 | 76.5% 이하 |
| OSD Nearfull | 경고 | `name = OSD_NEARFULL`인 `ceph_health_detail`, Max | 체크가 활성 상태: OSD가 nearfull 임계값(기본값 85%)을 넘음. 개별 OSD는 클러스터 평균보다 훨씬 먼저 가득 참 | 체크가 사라짐 |
| OSD Backfillfull | 경고 | `name = OSD_BACKFILLFULL`인 `ceph_health_detail`, Max | 체크가 활성 상태: OSD로의 백필이 거부되어(기본값 90%) 복구가 멈춤 | 체크가 사라짐 |
| OSD Full | 심각 | `name = OSD_FULL`인 `ceph_health_detail`, Max, 최근 1분 | 체크가 활성 상태: OSD가 full 임계값(기본값 95%)에 도달해 쓰기가 거부됨 | 체크가 사라짐 |

- **다운과 쿼럼 템플릿은 최소를 사용**하므로, 다운된 OSD 하나나 쿼럼에서 빠진 모니터 하나가 정상인 다수에 가려지지 않고 템플릿을 발생시킵니다.
- **개수와 상태 확인 템플릿은 최대를 사용**하므로, 잘못된 스크레이프 한 번으로 충분합니다.
- **PG와 풀 시리즈는 풀별입니다**: 클러스터 전체 게이지가 없으므로 이 템플릿들은 `pool_id`로 그룹화하고 풀마다 인시던트를 하나씩 엽니다.
- **용량 비율**은 양쪽의 **합계**를 사용합니다. 둘 다 같은 mgr 스크레이프에서 오므로 결과는 실제 백분율입니다. **Inactive Placement Groups**는 대신 풀별 **최대**를 사용합니다. 뺄셈에서 합계를 쓰면 여러 스크레이프가 더해지기 때문입니다.
- **상태 확인 템플릿**은 체크가 사라지면 복구됩니다. 복구 기준이 없는 시리즈를 0으로 세기 때문입니다.
- **Daemon Slow Operations** 는 데몬마다 시리즈가 하나씩 있으므로, 어떤 데몬에도 시리즈가 남아 있지 않으면 읽을 것이 없습니다. 이때는 같은 윈도우에 `ceph_health_status` 가 도착한 경우에만 복구되므로, 멈춘 에이전트는 아무것도 닫지 않습니다.

일부 경고에는 템플릿이 없습니다. PG 불균형에는 기준이 계산할 수 없는, 여러 시리즈에 걸친 통계가 필요합니다. 용량 예측에는 증가 추세 피팅이 필요하며, 대신 클러스터 대시보드가 이를 그립니다. 디스크 장애 예측과 스크럽 지연에는 mgr 메트릭이 없고, NVMe-oF, RBD 미러링, cephadm에는 다른 익스포터가 필요합니다.

## 수집되는 메트릭

에이전트는 30초마다 모든 mgr 데몬을 스크레이프하고 Ceph 고유의 레이블을 유지하므로, 데몬별 시리즈에는 `ceph_daemon`(`osd.3`, `mon.a`)이, 풀별 시리즈에는 `pool_id`가 붙습니다.

### 클러스터 상태 메트릭

| 메트릭 | 단위 | 설명 |
| --- | --- | --- |
| `ceph_health_status` | — | 전체 상태: 0 = `HEALTH_OK`, 1 = `HEALTH_WARN`, 2 = `HEALTH_ERR`. |
| `ceph_health_detail` | 개수 | **활성** 상태 확인마다 시리즈 하나. 레이블은 `name`과 `severity`. Quincy 이상만 해당. |
| `ceph_healthcheck_slow_ops` | 개수 | `SLOW_OPS` 체크가 보고하는 느린 OSD 및 모니터 작업. |
| `ceph_daemon_health_metrics` | 개수 | 데몬별 상태 메트릭. 키는 `type`(예: `SLOW_OPS`)과 `ceph_daemon`. |
| `ceph_mon_quorum_status` | 개수 | 모니터가 쿼럼에 있으면 1. `ceph_daemon`(예: `mon.a`)별. |
| `ceph_mon_metadata` | 개수 | 모니터 메타데이터. 모니터가 보고하는 동안 항상 1. 합계는 매분의 스크레이프를 모두 더하므로 모니터 수가 아닙니다. |
| `ceph_cluster_total_bytes` | 바이트 | 전체 원시 용량. |
| `ceph_cluster_total_used_bytes` | 바이트 | 사용 중인 원시 용량. |

### OSD 메트릭

| 메트릭 | 단위 | 설명 |
| --- | --- | --- |
| `ceph_osd_up` | 개수 | OSD가 up이면 1. `ceph_daemon`(예: `osd.3`)별. |
| `ceph_osd_in` | 개수 | OSD가 데이터 분산에 포함되어 있으면 1. |
| `ceph_osd_apply_latency_ms` | ms | 작업을 백엔드 저장소에 적용하는 데 걸린 시간. |
| `ceph_osd_commit_latency_ms` | ms | 작업을 저널이나 WAL에 커밋하는 데 걸린 시간. |
| `ceph_osd_stat_bytes` | 바이트 | OSD 장치의 원시 용량. |
| `ceph_osd_stat_bytes_used` | 바이트 | OSD에서 사용 중인 원시 바이트. 전체 용량과 비교하면 고르지 않거나 거의 가득 찬 OSD를 찾을 수 있습니다. |
| `ceph_osd_numpg` | 개수 | OSD에 있는 배치 그룹. |
| `ceph_osd_metadata` | 개수 | OSD 메타데이터(호스트 이름, 장치 클래스, 버전). OSD가 보고하는 동안 항상 1. 합계는 매분의 스크레이프를 모두 더하므로 OSD 수가 아닙니다. |

### 풀 메트릭

| 메트릭 | 단위 | 설명 |
| --- | --- | --- |
| `ceph_pool_stored` | 바이트 | 풀에 저장된 사용자 데이터. |
| `ceph_pool_max_avail` | 바이트 | 복제 또는 이레이저 코딩 프로필을 고려할 때 풀에 아직 쓸 수 있는 바이트. |
| `ceph_pool_objects` | 개수 | 풀의 객체. |
| `ceph_pool_rd` | 작업 | 풀의 읽기 작업. 누적 카운터. |
| `ceph_pool_wr` | 작업 | 풀의 쓰기 작업. 누적 카운터. |
| `ceph_pool_rd_bytes` | 바이트 | 풀에서 읽은 바이트. 누적 카운터. |
| `ceph_pool_wr_bytes` | 바이트 | 풀에 쓴 바이트. 누적 카운터. |
| `ceph_pool_metadata` | 개수 | 풀 메타데이터. 항상 1이며, `pool_id`를 이름에 연결하는 유일한 시리즈입니다. |

### 배치 그룹 메트릭

모든 `ceph_pg_*` 시리즈는 풀별이며 `pool_id` 레이블이 붙습니다. 합계는 매분의 스크레이프와 모든 풀을 더하므로, PG 템플릿처럼 `pool_id` 로 그룹화해 풀마다 비교합니다.

| 메트릭 | 단위 | 설명 |
| --- | --- | --- |
| `ceph_pg_total` | 개수 | 풀의 배치 그룹. |
| `ceph_pg_active` | 개수 | `active` 상태로 I/O를 처리할 수 있는 PG. |
| `ceph_pg_clean` | 개수 | `clean` 상태로 완전히 복제된 PG. |
| `ceph_pg_degraded` | 개수 | `degraded` 상태의 PG. |
| `ceph_pg_undersized` | 개수 | `undersized` 상태의 PG. |
| `ceph_num_objects_degraded` | 개수 | 복제본이 설정보다 적은 객체. |
| `ceph_num_objects_misplaced` | 개수 | CRUSH가 원하는 위치에 있지 않은 객체. 데이터는 안전하며, 배치만 잘못되었습니다. |

## 모니터링 기준

기준은 모니터의 쿼리나 수식 하나를 임계값과 비교합니다. Ceph 모니터의 기준에는 **필터 유형**이 없습니다. 모든 규칙은 다음 필드로 메트릭 값을 확인합니다.

| 필드 | 역할 |
| --- | --- |
| **메트릭** | 확인할 쿼리나 수식으로, 변수 이름으로 지정합니다. |
| **집계** | 창 안의 값을 하나의 답으로 만드는 방법: **평균**, **합계**, **최댓값**, **최솟값**, **모든 값**(창 전체에서 모든 값이 일치해야 함) 또는 **임의의 값**(하나면 충분). |
| **조건** | **보다 큼**, **보다 작음**, **이상**, **이하**, **같음** 또는 **같지 않음**, 아니면 이상 조건인 **비정상적으로 높음**, **비정상적으로 낮음** 또는 **비정상**. **데이터 없음**은 창 안에서 쿼리가 아무것도 반환하지 않았을 때, **데이터 있음**은 무언가 반환했을 때 일치합니다. **초과 예상**과 **미만 예상**은 기간 안의 메트릭 추세가 **예측 기간**이 끝날 때 임계값을 넘어 있으면 일치합니다. |
| **임계값** | 비교할 값. 메트릭에 단위가 있으면 옆에 단위 목록이 있습니다. 이상 조건에서는 표시되지 않습니다. |
| **민감도** | 이상 조건 전용. **낮음**(4σ), **보통**(3σ, 기본값) 또는 **높음**(2σ). |
| **기준선 기간** | 이상 조건 전용. 14일(기본값), 28일, 60일 또는 90일의 기록. |
| **데이터가 없는 경우** | **추가 필드** 아래에 있습니다. 창에 샘플이 없을 때의 동작: **Ignore**(기본값), **Treat As Zero** 또는 **트리거**. |

이상 조건은 각 값을 기준선에서 같은 요일의 같은 시간대와 비교합니다. 기준선 기간에 기록이 충분히 쌓일 때까지는 "Learning" 상태로 머물며 아무것도 발생시키지 않습니다. 이 모니터는 쿼리를 속성으로 필터링하므로, 각 쿼리와 그룹화한 쿼리의 각 시리즈는 메트릭이 보관되는 기간까지 자신의 기록과 비교합니다. 그 기간이 2주 미만이면 합계, 개수 또는 히스토그램에 대한 쿼리는 계속 이 상태로 남고, 나머지는 메트릭의 모든 시리즈와 비교합니다. 히스토그램의 백분위수는 항상 이 상태로 남습니다.

각 기준은 일치할 때 할 일도 정합니다. 모니터 상태 변경, 경고 생성, 인시던트 선언 중 하나입니다. 기준은 위에서 아래로 확인되며, 처음 일치한 기준이 결정합니다.

### 기본 기준

템플릿으로 만들지 않은 모니터는 두 가지 기준으로 시작합니다:

| 순서 | 기준 | 일치 조건 | 결과 |
| --- | --- | --- | --- |
| 1 | _모니터 이름_ 오프라인 여부 확인 | 첫 번째 쿼리에 창 전체 동안 데이터가 없음 | 모니터를 **오프라인**으로 표시하고 인시던트 "_모니터 이름_ 오프라인"을 선언합니다. 이 인시던트는 모니터가 복구되면 자동으로 해결됩니다. |
| 2 | _모니터 이름_ 온라인 여부 확인 | 첫 번째 쿼리에 데이터가 있음 | 모니터를 **정상 작동**으로 표시합니다. |

> [!IMPORTANT]
> `0` 값도 데이터입니다. 재시작이나 오류처럼 자주 0인 메트릭 때문에 모니터가 오프라인이 되지는 않습니다. 값에 대해 경고를 받으려면 템플릿에서 시작하거나 임계값이 있는 기준을 추가하세요. 데이터가 전혀 오지 않고 어떤 기준도 일치하지 않는 동안 모니터는 상태를 유지하고 열린 인시던트도 열린 채로 남습니다. 침묵은 복구가 아닙니다. 다른 리소스는 보고하는데 한 리소스만 조용해진 경우에도 마찬가지이며, 그 리소스가 다시 보고하거나 보관되거나 24시간 동안 조용할 때까지 그대로입니다. OneUptime 자체가 데이터를 받지 못한 시간은 데이터 없음으로 보지 않습니다. 그 시간이 들어 있는 창의 검사는 대신 기다리며, 자세한 내용은 [OneUptime이 데이터를 받지 못할 때](/docs/monitor/when-oneuptime-is-not-receiving)에서 설명합니다.

## 문제 해결

:::details 클러스터가 Ceph Cluster 목록에 없음
클러스터는 에이전트의 데이터로 스스로 등록됩니다. 에이전트가 실행 중이고 데이터를 보내고 있는지([Ceph 에이전트 가이드](/docs/telemetry/ceph) 참조), 그리고 `CEPH_CLUSTER_NAME`이 설정되어 있는지 확인합니다.
:::

:::details mgr 장애 조치 후 메트릭이 멈춤
에이전트는 활성 mgr만이 아니라 **모든** mgr 데몬을 스크레이프해야 합니다. 대기 mgr은 역할을 넘겨받기 전까지 아무것도 반환하지 않습니다. `CEPH_MGR_ENDPOINTS`에 모든 mgr을 나열하세요.
:::

:::details ceph_health_status가 1인데 아무것도 발생하지 않음
기준이 **보다 큼**이 아니라 **이상** `1`을 쓰는지, 그리고 모니터의 **시간 범위**가 30초 간격의 스크레이프를 적어도 한 번 포함하는지 확인합니다.
:::

:::details 상태 확인 템플릿이 발생하지 않음
`ceph_health_detail`을 감시하는 템플릿(Daemon Crash, Monitor Clock Skew, OSD Nearfull, OSD Backfillfull, OSD Full, 모니터 디스크 템플릿 두 개, Damaged Placement Groups, OSD Slow Heartbeats)에는 Quincy 이상의 mgr `prometheus` 모듈이 필요합니다. 체크가 활성 상태인 동안 시리즈가 있는지 확인하세요:

```bash
curl http://ACTIVE_MGR:9283/metrics | grep ceph_health_detail
```

한 번도 발생하지 않은 상태 확인에는 시리즈가 없고(`ceph_daemon_health_metrics` 포함), 해제된 점검은 `0` 이므로, 클러스터가 정상일 때 시리즈가 없거나 0만 보이는 것은 예상된 결과입니다.
:::

:::details ceph_pool_wr_bytes 같은 카운터가 계속 증가하기만 함
풀 I/O 시리즈는 누적 카운터이고 기준은 원시 값을 비교합니다. 비율 연산자는 없으며, 쿼리 빌더의 **초당 비율로 변환**은 차트만 바꿉니다. 비율로 차트를 그리거나, 같은 카운터의 **최대** 쿼리에서 **최소** 쿼리를 빼는 수식으로 증가량에 대해 경고를 보내세요.
:::

## 다음 단계

:::cards
- [Ceph 에이전트](/docs/telemetry/ceph): 이 모니터가 읽는 에이전트를 설치하고 업그레이드합니다.
- [Proxmox 모니터](/docs/monitor/proxmox-monitor): 스토리지를 사용하는 Proxmox VE 클러스터를 감시합니다.
- [스토리지 어레이 모니터](/docs/monitor/storage-array-monitor): Pure Storage 어레이를 위한 같은 종류의 모니터.
- [인시던트](/docs/incidents/index): 기준이 인시던트를 선언한 뒤에 일어나는 일.
:::
