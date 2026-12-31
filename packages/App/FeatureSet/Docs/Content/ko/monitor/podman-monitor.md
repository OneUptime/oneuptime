# Podman 모니터

Podman 모니터는 Podman 호스트 한 대의 컨테이너를 감시하고, 컨테이너가 과열되거나 메모리가 부족해지거나 계속 다시 시작되면 알려 줍니다. OneUptime Podman 에이전트가 호스트에서 보내는 메트릭을 읽으므로 외부에서 아무것도 탐색하지 않습니다. 에이전트를 설치한 다음 템플릿이나 직접 만든 쿼리로 모니터를 만드세요.

:::cards
- [모니터 만들기](#podman-모니터-만들기): 대시보드에서 6단계.
- [템플릿](#미리-만들어진-경고-템플릿): 컨테이너마다 인시던트 하나를 여는 6개의 미리 만들어진 경고.
- [메트릭](#수집되는-메트릭): 에이전트가 수집하는 내용과 각 메트릭의 의미.
- [로그](#수집되는-로그): 컨테이너 로그와 이에 필요한 로그 드라이버.
:::

## 작동 방식

OneUptime Podman 에이전트는 호스트에서 컨테이너로 실행됩니다. 30초마다 Podman의 Docker 호환 API 소켓을 통해 컨테이너 통계를 읽고, 컨테이너의 로그 파일을 추적해, 둘 다 OTLP로 OneUptime에 보냅니다. 호스트에서 온 첫 데이터가 그 호스트를 OneUptime에 등록합니다.

Podman 모니터는 호스트 한 대에 연결됩니다. 매분 그 호스트의 컨테이너 메트릭에 쿼리를 실행하고 결과를 기준과 비교합니다.

```mermaid title="Podman 호스트에서 인시던트까지"
flowchart TB
    subgraph host["사용자의 Podman 호스트"]
        direction LR
        containers["컨테이너"] --> agent["OneUptime Podman 에이전트"]
    end
    agent -->|"OTLP로 메트릭과 로그"| oneuptime["OneUptime"]
    oneuptime -->|"첫 데이터"| registered["Podman 호스트 등록됨"]
    oneuptime --> monitor["Podman 모니터"]
    monitor -->|"매분"| criteria{"기준 충족?"}
    criteria -->|"예"| incident["인시던트 또는 경고"]
    criteria -->|"아니요"| online["모니터 온라인"]
```

## 시작하기 전에

- **Podman 에이전트를 설치하세요**. 호스트에 설치합니다. [Podman 에이전트 가이드](/docs/telemetry/podman-host)에서 설치, 업그레이드, 확인 방법을 설명합니다. 에이전트에는 `/run/podman/podman.sock`에 있는 Podman API 소켓이 필요합니다.
- **호스트가 등록되었는지 확인하세요.** 첫 데이터가 도착하면 에이전트의 `PODMAN_HOST_NAME` 이름으로 **제품 → 인프라 → Podman → 모든 호스트** 에 나타납니다.
- **컨테이너 로그가 필요하면** 컨테이너를 `k8s-file` 로그 드라이버로 실행하세요. [로그 드라이버 요구 사항](#로그-드라이버-요구-사항)을 참고하세요.

## Podman 모니터 만들기

:::steps
### 새 모니터 시작

**모니터** 로 이동해 **모니터 생성** 을 클릭합니다.

### Podman 컨테이너 선택

**모니터 유형** 에서 **더 많은 모니터 유형** 을 클릭하고 **인프라** 아래의 **Podman 컨테이너** 를 고르거나, 검색 상자에 `podman`을 입력합니다. **이름** 을 입력하고(인시던트와 경고 제목에 쓰입니다) **다음** 을 클릭합니다.

### 호스트 선택

**Podman Monitor Configuration** 에서 **Podman 호스트** 의 호스트를 고릅니다. 데이터를 보낸 모든 호스트가 목록에 있습니다. 고르고 나면 필드 아래 줄에 데이터가 들어오는지 표시됩니다. **Podman 호스트 추가** 는 키가 채워진 설정 단계를 열고, 첫 데이터를 기다립니다.

### 감시할 대상 선택

새 모니터는 **경고 대상** 아래의 **Host Stopped Reporting** 에서 시작합니다. 다른 것을 감시하려면 다음 중 하나를 사용합니다.

- **변경** – 다른 [템플릿](#미리-만들어진-경고-템플릿)을 고릅니다. 메트릭, 집계, 시간 범위, 임계값을 설정하고 아래 기준을 템플릿의 기준으로 바꿉니다. **시간 범위** 는 계속 바꿀 수 있습니다.
- **Custom Metric** (**추가 필드** 안) – **Podman Metric** 에서 메트릭 하나를 고른 다음 **집계** 와 **시간 범위** 를 설정합니다. **컨테이너 이름** 과 **컨테이너 이미지** 로 일부 컨테이너만 남길 수 있습니다.
- **고급** (**추가 필드** 안) – **메트릭 선택** 에서 쿼리와 수식을 직접 만듭니다. **그룹화 기준** 에 `resource.container.name`을 지정하면 컨테이너를 하나씩 판단합니다.

### 기준 확인

**기준** 의 각 기준을 열어 **메트릭**, **집계**, **조건**, **임계값** 을 확인합니다. 템플릿은 이것들을 채웁니다. **Custom Metric** 이나 **고급** 을 쓰면 모니터는 메트릭이 데이터를 보내지 않는 것만 감지하는 [기본 기준](#기본-기준)으로 시작하므로, 직접 임계값을 설정하세요.

### 모니터 만들기

**모니터 생성** 을 클릭합니다. OneUptime이 모니터 페이지를 열고 매분 평가합니다. 모니터가 연 인시던트와 경고는 호스트의 **인시던트** 및 **경고** 페이지에도 표시됩니다.
:::

> [!TIP]
> 여러 템플릿을 한 번에 설정하려면 **제품 → 인프라 → Podman** 에서 호스트를 열고 **권장 사항** 으로 이동하세요. 원하는 템플릿과 호출할 사람을 고르면 OneUptime이 템플릿마다 모니터를 하나씩 만듭니다.

## 모니터 설정

| 필드 | 탭 | 하는 일 |
| --- | --- | --- |
| **Podman 호스트** | 모두 | 필수. 모든 쿼리를 호스트의 `resource.host.name`으로 한정합니다. OneUptime은 모든 쿼리에 `resource.container.runtime = podman`도 추가합니다. |
| **Podman Metric** | Custom Metric | 에이전트 카탈로그의 메트릭 하나. CPU, 메모리, 네트워크, 블록 I/O, 컨테이너로 묶여 있습니다. |
| **컨테이너 이름** | Custom Metric, 고급 | 선택 사항. `resource.container.name`과 정확히 일치. 예: `my-container`. |
| **컨테이너 이미지** | Custom Metric, 고급 | 선택 사항. `resource.container.image.name`과 정확히 일치. 예: `nginx:latest`. |
| **집계** | Custom Metric | 샘플을 합치는 방식: **평균**, **최대**, **최소**, **합계**, **개수**. 메트릭의 일반적인 집계에서 시작합니다. |
| **시간 범위** | 모두 | 쿼리가 읽는 이동 기간으로, **Past 1 Minute** 부터 **Past 365 Days** 까지입니다. 새 모니터는 **Past 1 Minute** 에서 시작하고, 템플릿은 자체 값을 설정합니다. |
| **메트릭 선택** | 고급 | 쿼리 빌더: **메트릭**, **집계 기준**, **속성으로 필터링**, **그룹화 기준**, 그리고 쿼리를 결합하는 **메트릭 추가** 와 **수식 추가**. |

## 미리 만들어진 경고 템플릿

**경고 대상** 목록에는 템플릿이 6개 있습니다. 각각 완전한 모니터를 만듭니다. 쿼리, 작동하는 기준, 회복하는 기준입니다. **Host Stopped Reporting** 을 제외한 모든 템플릿은 쿼리를 `resource.container.name`으로 그룹화하므로, 컨테이너는 하나씩 판단되며 각자 인시던트와 경고를 받습니다. 임계값은 출발점이므로 편집할 수 있습니다.

기준은 기간의 매분 조건이 유지될 때만 작동하고 임계값에서 10% 지난 지점에서 회복하므로, 경계 근처를 오가는 값 때문에 깜빡이지 않습니다.

| 템플릿 | 심각도 | 감시 대상 | 작동 조건 | 회복 조건 |
| --- | --- | --- | --- | --- |
| Host Stopped Reporting | 심각 | `container.memory.percent`, 호스트의 모든 컨테이너에 대한 Count, 최근 10분 | 기간 내내 데이터 없음 | 데이터가 다시 들어옴 |
| High Container CPU Usage | 경고 | `container.cpu.utilization`, 컨테이너별 Avg, 최근 5분 | 80 초과(코어 하나 기준 %) | 72 이하 |
| High Container Memory Usage | 경고 | `container.memory.percent`, 컨테이너별 Avg, 최근 5분 | 85% 초과 | 76.5% 이하 |
| Container Restart Loop | 심각 | `container.restarts.increase`, 컨테이너별 Sum, 최근 15분 | 기간 내 재시작 3회 초과(합계) | 2.7 이하 |
| High Container Process Count | 경고 | `container.pids.count`, 컨테이너별 Max, 최근 5분 | 2000 초과 | 1800 이하 |
| Container Restarted (Low Uptime) | 심각 | `container.uptime`, 컨테이너별 Min, 최근 1분 | 120초 미만 | 132초 이상 |

**심각도** 는 선택 목록에 표시되는 레이블입니다. 템플릿이 만드는 인시던트와 경고는 프로젝트에서 가장 심각한 인시던트 및 경고 심각도로 시작하니, 기준에서 바꾸세요.

**Host Stopped Reporting** 템플릿은 호스트에서 10분 동안 아무것도 들어오지 않으면 작동합니다. 호스트가 다운되었거나, 에이전트가 멈췄거나 OneUptime으로 가는 경로를 잃었거나 토큰이 취소된 경우입니다. 데이터가 돌아오면 해결됩니다. 데이터가 끊기면 다른 템플릿은 비교할 값이 없어 마지막 상태를 그대로 유지하므로, 이를 알려 주는 것은 이 템플릿입니다. 에이전트는 컨테이너로 실행되며 자기 컨테이너도 보고하므로, 다른 컨테이너가 없는 호스트도 계속 보고합니다.

두 퍼센트 템플릿은 **평균** 을 씁니다. 프로세스 수는 **Maximum**을 사용하며, 임계값을 넘는 샘플 하나가 곧 신호입니다.

> [!NOTE]
> `container.cpu.utilization`은 `podman stats`가 출력하는 수치를 에이전트의 30초 간격으로 평균한 값입니다. 100%는 컨테이너의 전체 CPU 할당이 아니라 CPU 코어 하나입니다. 여러 코어를 받은 컨테이너는 정상일 때도 100을 훨씬 넘으므로, 그런 컨테이너는 임계값을 올리세요.

> [!NOTE]
> `container.restarts`는 Podman이 유지하는 누계이지만, 수동 재시작이나 다시 만든 컨테이너가 이를 0부터 다시 시작하게 합니다. 그래서 에이전트는 샘플마다 `container.restarts.increase`도 보냅니다. 이는 해당 컨테이너의 이전 샘플 이후의 재시작 횟수입니다. **Container Restart Loop**는 Docker와 마찬가지로 이를 합산하므로, 샘플 간격이 얼마나 벌어져도 모든 재시작을 세며 수동 재시작은 세지 않습니다. 오래된 에이전트는 `container.restarts.increase`를 보내지 않습니다. 먼저 [에이전트를 업그레이드하세요](/docs/telemetry/podman-host#에이전트-업그레이드). 그 전에 이 템플릿으로 만든 모니터는 1분 안에 `container.restarts`가 얼마나 늘었는지를 읽으므로 루프 재시작의 절반 정도를 놓칩니다. 그 모니터를 삭제하고 템플릿으로 다시 만드세요.

> [!CAUTION]
> `container.uptime`은 실행 중인 컨테이너에만 있습니다. 멈춘 채로 있는 컨테이너는 데이터를 보내지 않으므로, **Container Restarted (Low Uptime)** 템플릿은 재시작과 재배포를 잡을 뿐 영구적인 종료는 잡지 못합니다. 2분보다 짧게 실행되도록 만든 컨테이너는 수명 내내 경고 상태로 남습니다.

CPU 스로틀링 템플릿은 없습니다. 에이전트가 수집하는 스로틀링 메트릭은 늘기만 하므로, "한 번이라도 스로틀링됨" 경고는 한 번 작동한 뒤 결코 해제되지 않습니다. 둘 다 계속 수집되므로 차트로는 볼 수 있습니다.

## 수집되는 메트릭

에이전트는 OpenTelemetry `docker_stats` 수신기를 Podman의 Docker 호환 소켓 `/run/podman/podman.sock`에 대해 30초마다 사용합니다. 각 컨테이너의 메트릭은 그 신원을 리소스 속성으로 가집니다: `resource.container.name`, `resource.container.image.name`, `resource.container.id`, `resource.container.runtime`(`podman`), `resource.host.name`.

### CPU

| 메트릭 | 설명 |
| --- | --- |
| `container.cpu.utilization` | 30초 간격마다의 컨테이너 CPU 사용률. 100%가 CPU 코어 하나입니다. |
| `container.cpu.usage.total` | 컨테이너가 시작된 이후 쓴 CPU 시간(나노초). 수명 전체 카운터. |
| `container.cpu.throttling_data.throttled_time` | 컨테이너가 CPU 한도로 스로틀링된 나노초. 수명 전체 카운터. |
| `container.cpu.throttling_data.throttled_periods` | 컨테이너가 시작된 이후의 스로틀링 기간 수. 수명 전체 카운터. |

### 메모리

| 메트릭 | 설명 |
| --- | --- |
| `container.memory.usage.total` | 사용 중인 메모리(바이트). |
| `container.memory.usage.limit` | 메모리 한도(바이트). |
| `container.memory.percent` | 컨테이너 한도, 한도가 없으면 호스트 메모리에 대한 메모리 사용률(%). |

### 네트워크

| 메트릭 | 설명 |
| --- | --- |
| `container.network.io.usage.rx_bytes` | 받은 바이트. 수명 전체 카운터. |
| `container.network.io.usage.tx_bytes` | 보낸 바이트. 수명 전체 카운터. |

### 블록 I/O

| 메트릭 | 설명 |
| --- | --- |
| `container.blockio.io_service_bytes_recursive` | 컨테이너가 시작된 이후 각 블록 디바이스에서 읽고 쓴 바이트 수로, `operation`(`read`, `write`)별로 나뉩니다. 수명 전체에 걸친 카운터입니다. 목록에서는 읽기와 쓰기로 각각 필터링해 제공합니다. |

### 컨테이너

| 메트릭 | 설명 |
| --- | --- |
| `container.uptime` | 컨테이너가 시작된 이후의 초. 실행 중인 컨테이너만 보고합니다. |
| `container.restarts` | 컨테이너가 다시 시작된 횟수. 누적 합계. |
| `container.restarts.increase` | 에이전트가 해당 컨테이너를 이전에 샘플링한 이후의 재시작 횟수로, 샘플마다 보냅니다. 기간 동안의 합계가 그 기간의 재시작 횟수이므로, 누계 대신 이 메트릭으로 경고를 설정하세요. |
| `container.pids.count` | 컨테이너 안의 작업 수. cgroup의 pids 컨트롤러는 프로세스뿐 아니라 스레드도 셉니다. |

`container.cpu.throttling_data.throttled_periods`는 **Podman Metric** 목록에 없으므로 **고급** 에서 조회하세요.

## 모니터링 기준

기준은 모니터의 쿼리나 수식 하나를 임계값과 비교합니다. Podman 모니터의 기준에는 **필터 유형** 이 없으며, 모든 규칙이 다음 필드로 메트릭 값을 확인합니다.

| 필드 | 하는 일 |
| --- | --- |
| **메트릭** | 확인할 쿼리나 수식(변수 이름으로 지정). |
| **집계** | 기간 안의 값을 하나의 답으로 만드는 방식: **평균**, **합계**, **최댓값**, **최솟값**, **모든 값**(기간 전체에서 모든 값이 일치해야 함), **임의의 값**(하나면 충분). |
| **조건** | **보다 큼**, **보다 작음**, **이상**, **이하**, **같음**, **같지 않음**, 또는 이상 조건 **비정상적으로 높음**, **비정상적으로 낮음**, **비정상**. **데이터 없음**은 창 안에서 쿼리가 아무것도 반환하지 않았을 때, **데이터 있음**은 무언가 반환했을 때 일치합니다. **초과 예상**과 **미만 예상**은 기간 안의 메트릭 추세가 **예측 기간**이 끝날 때 임계값을 넘어 있으면 일치합니다. |
| **임계값** | 비교할 값. 메트릭에 단위가 있으면 옆에 단위 목록이 있습니다. 이상 조건에서는 표시되지 않습니다. |
| **민감도** | 이상 조건 전용. **낮음**(4σ), **중간**(3σ, 기본값), **높음**(2σ). |
| **기준선 기간** | 이상 조건 전용. 기록 14일(기본값), 28일, 60일, 90일. |
| **데이터가 없는 경우** | **추가 필드** 아래에 있습니다. 기간에 샘플이 없을 때의 동작: **Ignore**(기본값), **Treat As Zero**, **트리거**. |

이상 조건은 각 값을 기준선의 같은 요일·같은 시간대와 비교합니다. 기준선 기간에 기록이 충분히 쌓일 때까지 "Learning" 상태로 남으며 아무것도 만들지 않습니다. 이 모니터는 쿼리를 속성으로 필터링하므로, 각 쿼리와 그룹화한 쿼리의 각 시리즈는 메트릭이 보관되는 기간까지 자신의 기록과 비교합니다. 그 기간이 2주 미만이면 합계, 개수 또는 히스토그램에 대한 쿼리는 계속 이 상태로 남고, 나머지는 메트릭의 모든 시리즈와 비교합니다. 히스토그램의 백분위수는 항상 이 상태로 남습니다.

각 기준은 일치했을 때 할 일도 정합니다. 모니터 상태 변경, 경고 생성, 인시던트 선언입니다. 기준은 위에서 아래로 확인되며, 처음 일치한 기준이 결정합니다.

### 기본 기준

템플릿으로 만들지 않은 모니터는 두 개의 기준으로 시작합니다.

| 순서 | 기준 | 일치하는 경우 | 결과 |
| --- | --- | --- | --- |
| 1 | _모니터 이름_ 오프라인 여부 확인 | 첫 번째 쿼리에 창 전체 동안 데이터가 없음 | 모니터를 **오프라인** 으로 표시하고 인시던트 "_모니터 이름_ 오프라인"을 선언합니다. 모니터가 회복하면 스스로 해결됩니다. |
| 2 | _모니터 이름_ 온라인 여부 확인 | 첫 번째 쿼리에 데이터가 있음 | 모니터를 **정상 작동** 으로 표시합니다. |

> [!IMPORTANT]
> `0` 값도 데이터입니다. 재시작이나 오류처럼 자주 0인 메트릭 때문에 모니터가 오프라인이 되지는 않습니다. 값에 대해 경고를 받으려면 템플릿에서 시작하거나 임계값이 있는 기준을 추가하세요. 데이터가 전혀 오지 않고 어떤 기준도 일치하지 않는 동안 모니터는 상태를 유지하고 열린 인시던트도 열린 채로 남습니다. 침묵은 복구가 아닙니다. 다른 리소스는 보고하는데 한 리소스만 조용해진 경우에도 마찬가지이며, 그 리소스가 다시 보고하거나 보관되거나 24시간 동안 조용할 때까지 그대로입니다. OneUptime 자체가 데이터를 받지 못한 시간은 데이터 없음으로 보지 않습니다. 그 시간이 들어 있는 창의 검사는 대신 기다리며, 자세한 내용은 [OneUptime이 데이터를 받지 못할 때](/docs/monitor/when-oneuptime-is-not-receiving)에서 설명합니다.

## 수집되는 로그

에이전트는 각 컨테이너의 `ctr.log` 파일도 추적하고, 각 줄을 다음 내용을 가진 OpenTelemetry 로그 레코드로 보냅니다.

| 필드 | 값 |
| --- | --- |
| `resource.host.name` | 호스트. `PODMAN_HOST_NAME`에서 가져옵니다. |
| `resource.container.id` | 전체 컨테이너 ID. |
| `resource.container.runtime` | 항상 `podman`. |
| `attributes["log.iostream"]` | `stdout` 또는 `stderr`. |
| `severityText` / `severityNumber` | 줄 안에 레벨이 있으면 줄에 적힌 그 레벨에서 읽습니다(`[ERROR]`, `app.INFO:`, `{"level":"warn"}`, `level=error`). 예외의 트레이스백은 `ERROR`입니다. 레벨이 없는 줄은 `stdout`에서는 `INFO`이고, `stderr`에서는 심각도가 없습니다(지정되지 않음). |
| `body` | 컨테이너가 쓴 줄. 스택 트레이스 줄처럼 공백이나 닫는 괄호로 시작하는 줄은 앞 줄에 이어 붙습니다. |
| `time` | 그 줄에 대한 Podman의 타임스탬프. |

로그는 호스트의 **로그** 페이지와 각 컨테이너 페이지에 표시됩니다.

### 로그 드라이버 요구 사항

에이전트는 Podman의 `k8s-file` 로그 드라이버가 `/var/lib/containers/storage/overlay-containers/*/userdata/ctr.log`에 쓰는 파일을 읽습니다. rootful Podman의 기본값은 `journald`로, 대신 systemd 저널에 쓰므로 읽을 파일이 없습니다.

| 드라이버 | 에이전트에 보이는 것 |
| --- | --- |
| `k8s-file`(또는 Podman이 같은 방식으로 다루는 `json-file`) | 모든 줄. |
| `journald` | 없음. 로그가 systemd 저널에 있습니다. |
| `none` | 없음. 로그가 버려집니다. |

메트릭은 로그 드라이버와 관계없습니다. 컨테이너가 `journald`를 쓰는 호스트도 메트릭은 계속 보고하며, **로그** 페이지만 비어 있습니다.

컨테이너의 드라이버와 Podman의 기본값을 확인합니다.

```bash
podman inspect <container> --format '{{.HostConfig.LogConfig.Type}}'
podman info --format '{{.Host.LogDriver}}'
```

`k8s-file`로 바꾸세요. Podman은 컨테이너를 만들 때 로그 드라이버를 정하므로, 바꾼 뒤에는 각 컨테이너를 다시 만드세요. 재시작하면 이전 드라이버가 그대로 남습니다.

:::tabs
@tab podman run
드라이버를 지정해 컨테이너를 시작합니다.

```bash
podman run --log-driver k8s-file ... <image>
```

기존 컨테이너를 바꾸려면 제거한 뒤 다시 실행합니다.

```bash
podman rm -f <container>
podman run --log-driver k8s-file ... <image>
```
@tab Podman Compose
각 서비스에 드라이버를 지정합니다.

```yaml title="docker-compose.yml"
services:
  my-app:
    image: my-app:latest
    logging:
      driver: "k8s-file"
      options:
        max-size: "100m"
```

그런 다음 서비스를 다시 만듭니다.

```bash
podman compose up -d --force-recreate <service>
```
@tab containers.conf
이후에 만드는 모든 컨테이너의 기본값을 `k8s-file`로 합니다. `/etc/containers/containers.conf`(rootful) 또는 `~/.config/containers/containers.conf`(rootless)에 설정합니다.

```toml title="containers.conf"
[containers]
log_driver = "k8s-file"
```

그런 다음 각 컨테이너를 제거하고 다시 만듭니다.
:::

## 문제 해결

:::details 호스트가 Podman Host 목록에 없음
호스트는 에이전트의 데이터에서 스스로 등록됩니다. 에이전트 컨테이너가 실행 중인지, Podman API 소켓이 켜져 있는지, 호스트가 **제품 → 인프라 → Podman → 모든 호스트** 에 있는지 확인하세요. [Podman 에이전트 가이드](/docs/telemetry/podman-host)에 호스트에서 실행할 확인 절차가 있습니다.
:::

:::details 메트릭은 들어오지만 로그 페이지가 비어 있음
컨테이너가 거의 확실히 `journald`를 쓰고 있습니다. 로그가 필요한 컨테이너를 `k8s-file`로 바꾸고([로그 드라이버 요구 사항](#로그-드라이버-요구-사항) 참고) 다시 만드세요.
:::

:::details 에이전트가 "no files match the configured criteria"를 로그에 남김
에이전트가 `/var/lib/containers/storage/overlay-containers/*/userdata/ctr.log`를 찾았지만 아무것도 없었습니다. 호스트의 어떤 컨테이너도 `k8s-file`을 쓰지 않거나, 에이전트의 `/var/lib/containers/storage` 마운트가 없거나 비어 있거나, 에이전트와 컨테이너가 서로 다른 모드로 실행되기 때문입니다. rootless 컨테이너는 rootful 경로가 다루지 않는 곳에 저장소를 두며, 그 반대도 마찬가지입니다.
:::

:::details 데이터가 잘못된 호스트 이름으로 들어옴
OneUptime은 `resource.host.name`으로 호스트를 식별하며, 에이전트는 이를 `PODMAN_HOST_NAME`에서 가져옵니다. 첫 데이터 이후 `PODMAN_HOST_NAME`을 바꾸면 첫 호스트의 이름이 바뀌는 대신 두 번째 호스트가 생기며, 모니터는 만들 때의 이름에 계속 묶여 있습니다.
:::

:::details CPU 경고가 작동하지 않음
**High Container CPU Usage** 템플릿처럼 쿼리를 `resource.container.name`으로 그룹화해 컨테이너를 하나씩 판단하세요. 바쁜 호스트에서 모든 컨테이너를 평균하면 유휴 컨테이너 때문에 값이 낮아집니다. 100%는 코어 하나를 뜻하므로, 여러 코어를 쓸 수 있는 컨테이너에는 더 높은 임계값이 필요합니다. 부하와 관계없이 컨테이너 CPU가 평평한 선이라면 호스트에서 오래된 에이전트가 실행 중입니다. [에이전트를 업그레이드하세요](/docs/telemetry/podman-host#에이전트-업그레이드).
:::

:::details 재시작 경고가 작동하지 않거나 해제되지 않음
재시작 템플릿의 초기 버전으로 만든 모니터처럼 `container.restarts` 자체를 임계값과 비교하는 모니터는 컨테이너의 이력 때문에 작동하고 해제되지 않습니다. 누계는 늘기만 하기 때문입니다. **Container Restart Loop** 템플릿이 `container.restarts.increase`를 읽기 전에 만든 모니터는 1분 안에 누계가 얼마나 늘었는지를 측정하므로 루프 재시작의 절반 정도를 놓칩니다. 오래된 에이전트는 `container.restarts.increase`를 보내지 않습니다. [에이전트를 업그레이드한](/docs/telemetry/podman-host#에이전트-업그레이드) 뒤 모니터를 삭제하고 **Container Restart Loop** 템플릿으로 다시 만드세요.
:::

## 다음 단계

:::cards
- [Podman 에이전트](/docs/telemetry/podman-host): 이 모니터가 읽는 에이전트를 설치, 업그레이드, 문제 해결합니다.
- [Docker 모니터](/docs/monitor/docker-monitor): Docker 호스트용 같은 모니터.
- [인시던트 개요](/docs/incidents/index): 기준이 인시던트를 선언한 뒤 일어나는 일.
- [온콜 스케줄](/docs/on-call/schedules): 컨테이너가 고장 났을 때 누구를 호출할지 정합니다.
:::
