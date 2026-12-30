# PromQL로 메트릭 쿼리하기

PromQL은 Prometheus의 쿼리 언어이며, 메트릭을 차트로 그리는 사람이라면 대부분 이미 알고 있는 언어입니다. OneUptime은 PromQL로 프로젝트의 메트릭을 읽습니다. 메트릭의 **PromQL** 탭에서 쓸 수 있고, Grafana를 비롯해 Prometheus 데이터 소스를 지원하는 모든 도구가 연결할 수 있는 Prometheus 호환 API로도 쓸 수 있습니다.

:::cards
- [쿼리 작성](#쿼리-작성): 메트릭 페이지에서 PromQL을 실행하고 결과를 그래프나 테이블로 봅니다.
- [메트릭 이름 규칙](#메트릭-이름-규칙): OpenTelemetry의 이름과 속성을 PromQL에서 읽는 방식.
- [Grafana 연결](#grafana-연결): OneUptime을 Prometheus 데이터 소스로 추가합니다.
- [제한](#제한): 쿼리가 읽을 수 있는 양과 걸릴 수 있는 시간.
:::

## 작동 방식

PromQL 탭과 Grafana는 같은 API에 요청합니다. OneUptime은 호출자가 프로젝트의 메트릭을 읽을 수 있는지 확인하고, 호출자가 읽을 수 있는 서비스만 읽으며, Prometheus와 같은 방식으로 쿼리를 평가합니다.

```mermaid title="PromQL 쿼리에서 메트릭으로, 그리고 다시"
flowchart TB
    T["PromQL 탭,<br/>Grafana 또는 curl"] --> A["/api/prometheus:<br/>누가 요청하는지 확인"]
    A --> E["Prometheus와 같은<br/>방식으로 쿼리 평가"]
    E --> M["호출자가 읽을 수 있는<br/>서비스만, 프로젝트의<br/>메트릭을 읽음"]
    M --> R["Prometheus<br/>형식으로 응답"]
```

## 시작하기 전에

- **도착하는 메트릭.** [OpenTelemetry](/docs/telemetry/open-telemetry)로 보내거나, [호스트용 OpenTelemetry Collector](/docs/telemetry/host-otel-collector) 같은 에이전트에서 보냅니다.
- **메트릭을 읽을 수 있는 역할.** 프로젝트 소유자, 프로젝트 관리자, 프로젝트 구성원, 뷰어, 텔레메트리 관리자, 텔레메트리 구성원, 텔레메트리 뷰어 중 하나이거나 Read Metrics 권한이 있는 사용자 지정 역할입니다. 일부 서비스로 제한된 역할은 그 서비스의 메트릭만 읽습니다.
- **Grafana나 스크립트에서 쓸 프로젝트 API 키.** 위 역할 중 하나나 Read Metrics 권한이 있어야 합니다. [API 키 만들기](/docs/api-reference/api-reference#api-키-만들기)를 참조하세요. OneUptime Cloud에서 API 키를 쓰려면 **Growth** 요금제가 필요합니다.

## 쿼리 작성

:::steps
### PromQL 열기

**메트릭**을 열고 **PromQL** 탭을 클릭합니다.

### 쿼리 입력하기

편집기에 직접 입력하거나, **예시**에서 하나를 고르거나, 프로젝트의 메트릭을 PromQL에서 쓰는 이름으로 나열하는 **메트릭 이름 추가**에서 시작합니다.

### 실행하기

**쿼리 실행**을 클릭하거나 Ctrl+Enter(Mac에서는 ⌘+Enter)를 누릅니다. **그래프**는 시간 범위에 걸쳐 쿼리를 그리고, **테이블**은 시간 범위가 끝나는 시점의 각 시리즈 값을 보여 줍니다.
:::

시작하기 좋은 쿼리 몇 가지입니다.

```text title="PromQL"
# Requests per second, by service
sum by (job) (rate(http_requests_total[5m]))

# The 95th percentile of a latency histogram
histogram_quantile(0.95, sum by (le) (rate(http_server_request_duration_seconds_bucket[5m])))

# The five hosts using the most memory
topk(5, system_memory_usage)
```

실행되지 않는 쿼리는 무엇이 어디서 잘못되었는지 편집기가 보여 줍니다. 예를 들어 `rate(http_requests_total)`에는 이 함수에 `[5m]` 같은 범위가 필요하다고 표시됩니다.

## 쿼리가 아무것도 찾지 못할 때

Prometheus는 잘못 입력한 메트릭 이름에도, 조용한 시간대에도 똑같이 빈 결과로 답합니다. OneUptime은 둘 중 어느 쪽인지 알려 줍니다. 이유는 **PromQL** 탭, [대시보드 위젯](/docs/dashboards/data-sources)의 설정, [메트릭 모니터](/docs/monitor/metrics-monitor)에서는 쿼리 아래에, 위젯 자체에서는 데이터가 없다고 알려 주는 줄 아래에 표시됩니다.

| 표시되는 내용 | 해결 방법 |
| --- | --- |
| 이름이 `http_requsts_total`인 메트릭이 없습니다. `http_requests_total`을(를) 찾으셨나요? | 제안된 이름을 클릭하면 쿼리에 쓴 이름이 그 이름으로 바뀝니다. 제안이 없으면 메트릭이 전송되고 있는지 확인하세요. |
| `http_requests_total`에는 `staus_code` 레이블이 없습니다. 이 메트릭의 레이블은 `status_code`, `method`입니다. | 메트릭에 있는 레이블을 사용하세요. 쿼리에 쓴 레이블과 가장 비슷한 것부터 나옵니다. |
| 이 시간 범위에 `http_requests_total` 데이터가 있지만, `method="PUT"` 조건에 맞는 데이터는 없습니다. | 값을 확인하세요. 메트릭에 이 레이블은 있지만 이 값인 적은 없습니다. |
| `http_requests_total` 메트릭은 존재하지만, 이 시간 범위에는 데이터가 없습니다. | 더 긴 시간 범위를 보거나, 무엇이 메트릭을 보내는지 확인하세요. |
| `rate()`에는 범위 안에 데이터 포인트가 두 개 이상 있어야 하는데, `[1m]` 안의 `http_requests_total` 데이터 포인트는 그보다 적습니다. `[5m]` 범위를 사용해 보세요. | 더 긴 범위를 사용하세요. OpenTelemetry는 따로 지정하지 않으면 메트릭을 1분에 한 번 보내므로, `[1m]`에는 포인트가 하나만 들어 있는 경우가 많습니다. |
| `histogram_quantile()`에는 `le` 레이블이 필요하지만, 이 쿼리에는 빠져 있습니다. | 버킷을 집계할 때 이 레이블을 남겨 두세요: `sum by (le) (...)`. |
| 이 쿼리의 메트릭과 레이블은 존재하지만, 이 시간 범위에는 결과가 없습니다. | 이름은 맞습니다. 쿼리의 나머지 부분을 살펴보세요. `> 0.5` 같은 비교를 만족하는 시리즈가 없을 수 있습니다. |

- **읽을 수 있는 것만 알려 줍니다.** 읽을 수 없는 서비스의 메트릭은 나에게는 없는 메트릭입니다.
- **[공개 대시보드](/docs/dashboards/sharing)는 데이터가 없다고만 알려 줍니다.** 프로젝트에 어떤 메트릭과 레이블이 있는지는 방문자에게 알려 주지 않습니다.
- **Grafana에는 이유가 표시되지 않습니다.** API는 빈 결과에 Prometheus와 같은 방식으로 답합니다. 이유를 읽으려면 **PromQL** 탭에서 쿼리를 실행하세요.

## 메트릭 이름 규칙

OneUptime은 메트릭을 OpenTelemetry 방식으로 저장합니다. PromQL은 Prometheus 자체의 OpenTelemetry 지원이 붙이는 이름으로 메트릭을 읽으므로, Prometheus용으로 작성한 쿼리가 여기서도 그대로 동작합니다.

| OneUptime에서 | PromQL에서 |
| --- | --- |
| `1` 단위의 게이지 `system.cpu.utilization` | `system_cpu_utilization_ratio` 또는 `system_cpu_utilization` |
| `By` 단위의 게이지 `system.memory.usage` | `system_memory_usage_bytes` 또는 `system_memory_usage` |
| 카운터 `http.requests` | `http_requests_total` 또는 `http_requests` |
| `s` 단위의 히스토그램 `http.server.request.duration` | `http_server_request_duration_seconds_bucket`(`le` 포함), `_count`, `_sum`, 또는 `_seconds`가 없는 같은 이름 |
| 서머리 `rpc.latency` | `rpc_latency`(`quantile` 포함), `_count`, `_sum` |
| 속성 `http.route` | 레이블 `http_route` |
| 리소스 속성 `service.name` | 레이블 `resource_service_name`, 그리고 `job` |
| 리소스 속성 `service.instance.id` | 레이블 `resource_service_instance_id`, 그리고 `instance` |

- **메트릭 이름과 레이블 이름의 점과 대시는 밑줄이 됩니다.** 저장된 이름 그대로 메트릭이나 레이블을 지정하려면 Prometheus 3처럼 따옴표로 묶으세요: `{"http.requests", "http.route"="/checkout"}`.
- **단위는 이름의 일부입니다.** Prometheus 3와 OpenTelemetry Collector가 쓰는 대로 `s`는 `_seconds`, `By`는 `_bytes`, `By/s`는 `_bytes_per_second`, `%`는 `_percent`를 붙입니다. `1` 단위의 게이지는 `_ratio`로, 카운터는 `_total`로 끝나며, `{request}`처럼 중괄호로 묶은 단위는 아무것도 붙이지 않습니다. 단위가 없는 이름으로도 메트릭을 찾을 수 있고, **메트릭 이름 추가**는 각 메트릭을 단위와 함께 보여 줍니다.
- **델타 카운터는 쿼리 시간 범위의 시작부터 합산됩니다.** 그래서 `rate()`와 `increase()`는 델타 카운터도 다른 카운터와 똑같이 읽습니다.
- **지수 히스토그램**에는 `_count`와 `_sum`은 있지만 버킷은 없습니다.
- **시리즈는 stale로 표시된 지점에서 끝납니다.** Prometheus와 같은 방식입니다. 스크레이프가 실패했거나 시리즈가 사라져서 컬렉터의 Prometheus 리시버가 staleness 마커를 보내면, 선택자는 그 시점부터 다음 샘플까지 그 시리즈에서 아무것도 찾지 못합니다. 마지막 값이 선택자가 거슬러 올라가는 5분 동안 시리즈를 대신하지도 않습니다. 범위, `rate()`, `_over_time` 함수는 샘플만 읽습니다.

## Grafana 연결

:::steps
### API 키 만들기

OneUptime에서 **프로젝트 설정 → 고급 → API 키**를 열고 **API 키 만들기**를 클릭합니다. 키에 텔레메트리를 읽을 수 있는 역할이나 Read Metrics 권한을 주세요.

### Prometheus 데이터 소스 추가하기

Grafana에서 **Connections → Data sources → Add data source**를 열고 **Prometheus**를 고릅니다.

### 서버 URL 입력하기

**Prometheus server URL**을 OneUptime 주소 뒤에 `/api/prometheus`를 붙인 값으로 설정합니다. OneUptime Cloud에서는 `https://oneuptime.com/api/prometheus`입니다. **PromQL** 탭에는 내 서버의 주소가 복사 버튼과 함께 표시됩니다.

### API 키 보내기

**HTTP headers**에서 `Authorization` 헤더를 추가하고, 값으로 `Bearer`와 공백 하나, API 키를 차례로 넣습니다. 기본 인증도 쓸 수 있습니다. 사용자 이름은 아무것이나 쓰고 비밀번호로 API 키를 넣으면 됩니다.

### 스크레이프 간격 설정하기

**Interval behavior**에서 **Scrape interval**을 메트릭이 전송되는 간격으로 설정합니다. OpenTelemetry SDK는 따로 지정하지 않았다면 `60s`입니다. Grafana는 15초로 가정하므로 그곳에서는 `$__rate_interval`이 1분이 되고, 1분에 한 번 전송되는 메트릭에서 `rate()`가 찾는 포인트가 너무 적습니다.

### 저장하고 테스트하기

**Save & test**를 클릭합니다. Grafana가 쿼리를 실행하고 데이터 소스가 작동한다고 알려 줍니다.
:::

다른 Prometheus 클라이언트도 같은 방식으로 작동합니다. curl로는 다음과 같습니다.

```bash title="OneUptime의 Prometheus API 쿼리하기"
curl -H "Authorization: Bearer $ONEUPTIME_API_KEY" \
  "https://oneuptime.com/api/prometheus/api/v1/query?query=up"
```

## API

API는 `/api/prometheus` 아래에서 Prometheus HTTP API의 경로에 `GET` 또는 `POST`로 응답합니다.

| 경로 | 응답하는 내용 |
| --- | --- |
| `/api/v1/query` | 한 시점의 쿼리(`time`, 기본값은 현재). |
| `/api/v1/query_range` | `start`부터 `end`까지 `step`마다의 쿼리. |
| `/api/v1/series` | `match[]`가 선택하는 시리즈. |
| `/api/v1/labels` | `match[]`가 선택하는 시리즈 또는 모든 메트릭의 레이블 이름. |
| `/api/v1/label/<name>/values` | 레이블 하나의 값. `__name__`은 메트릭 이름을 나열합니다. |
| `/api/v1/metadata` | 각 메트릭의 유형, 도움말, 단위. |

시각은 Unix 초 또는 RFC 3339로, 기간은 초 또는 `15s` 같은 기간으로 쓰며, 응답은 Prometheus 형식입니다. `/api/v1/status/buildinfo`는 Prometheus 3 서버로서 응답합니다. 규칙과 경고는 비어 있는데, OneUptime은 [모니터](/docs/monitor/metrics-monitor)로 경고를 보내기 때문입니다.

응답은 몇 초 동안 보관됩니다. 시각이 지금이거나 범위가 지금 끝나는 쿼리는 최대 15초에 한 번만 평가되며, 같은 쿼리를 보내고 같은 서비스를 읽을 수 있는 모두가 함께 씁니다. 1시간이 넘는 범위는 최대 30초에 한 번, 하루가 넘는 범위는 45초에 한 번, 1주 이상의 범위는 60초에 한 번 평가됩니다. 그래서 대시보드를 보는 사람들은 하나의 응답을 함께 보며, 가장 최근 포인트는 그만큼 오래되었을 수 있습니다. 그보다 이전 시각이나 범위의 쿼리는 요청한 시각 그대로 응답합니다. 보관된 응답으로 답한 쿼리는 1분에 12,000개인 요청 한도에는 포함되지만, 1,200개 한도에는 포함되지 않습니다.

## 지원하는 PromQL 기능

- **선택자**: 모든 매처(`=`, `!=`, `=~`, `!~`), 범위, `offset`, `@`(`start()`와 `end()` 포함), 하위 쿼리.
- **연산자**: 산술 연산, 비교(`bool` 포함), `and`, `or`, `unless`, 그리고 `on`, `ignoring`, `group_left`, `group_right`를 사용한 벡터 매칭.
- **집계**: `sum`, `avg`, `min`, `max`, `count`, `group`, `stddev`, `stdvar`, `topk`, `bottomk`, `quantile`, `count_values`. `by`나 `without`과 함께 씁니다.
- **함수**: `rate`, `irate`, `increase`, `delta`, `idelta`, `deriv`, `predict_linear`, `histogram_quantile`, 모든 `*_over_time` 함수, `changes`, `resets`, `absent`, `label_replace`, `label_join`, `sort`, `clamp`, `round`, 수학 함수와 날짜 함수 등.

`histogram_count()` 같은 Prometheus의 네이티브 히스토그램 함수는 쓸 수 없습니다. OneUptime은 히스토그램을 버킷으로 저장하고, 이렇게 저장된 히스토그램은 `histogram_quantile()`과 `_count`, `_sum` 시리즈가 읽습니다.

## 제한

모든 쿼리에는 한도가 있어서, 패널이 많은 대시보드도 OneUptime에 과부하를 줄 수 없습니다.

| 제한 | 값 |
| --- | --- |
| 범위 쿼리의 시리즈 하나에 담기는 점 | 11,000 |
| 쿼리 하나가 읽고 보관할 수 있는 샘플 | 5,000,000 |
| 선택자 하나가 읽을 수 있는 메트릭 데이터 포인트 | 1,000,000 |
| 목록 하나에 담을 수 있는 메트릭, 레이블 또는 값 | 10,000 |
| 레이블이나 값 목록을 만드는 데 쓰는 메트릭 데이터 포인트(최신순) | 10,000,000 또는 2GB |
| 읽기에 걸릴 수 있는 시간 | 30초 |
| 평가에 걸릴 수 있는 시간 | 30초 |
| 선택자가 시리즈의 최신 샘플을 찾아 거슬러 올라가는 시간 | 5분 |
| 쿼리에서 생략했을 때 하위 쿼리의 스텝 | 1분 |
| 프로젝트 하나가 1분에 보낼 수 있는 요청 | 12,000 |
| 1분 동안의 요청 중 보관된 응답으로 답하지 않는 요청 | 1,200 |

## 문제 해결

:::details Grafana에서 데이터 소스가 작동하지 않는다고 나올 때
URL이 `/api/prometheus`로 끝나는지, `Authorization` 헤더에 `Bearer`, 공백, API 키가 들어 있는지 확인하세요. 메트릭을 읽을 수 있는 역할이 없는 키는 거부됩니다. **프로젝트 설정 → 고급 → API 키**에서 키에 역할을 주세요.
:::

:::details 탐색기에서 본 메트릭으로 아무것도 찾을 수 없을 때
PromQL 이름에는 저장된 이름의 점 자리에 밑줄이 들어가며, 히스토그램은 `_bucket`, `_count`, `_sum`으로 읽습니다. PromQL 탭의 **메트릭 이름 추가**는 모든 이름을 PromQL에서 쓰는 형태로 나열합니다.
:::

:::details "The query reads more than 1,000,000 metric points"
쿼리가 한 번의 읽기로 담을 수 있는 것보다 많은 데이터를 요청합니다. 레이블 매처를 추가하거나, 시간 범위를 줄이거나, 더 큰 스텝을 쓰세요.
:::

:::details "This project sent more queries this minute than OneUptime answers."
프로젝트의 대시보드, Grafana, 스크립트가 이번 1분 동안 보관된 응답으로 답하지 못하는 요청을 합쳐서 1,200개 넘게 보냈거나, 전체로 12,000개 넘게 보냈습니다. 패널은 다음 1분에 다시 불러옵니다. 한도를 넘지 않도록 대시보드를 덜 자주 새로 고치세요.
:::

## 다음 단계

:::cards
- [메트릭 탐색기](/docs/telemetry/metrics-explorer): 쿼리를 쓰지 않고 메트릭을 차트로 그립니다.
- [메트릭 모니터](/docs/monitor/metrics-monitor): 메트릭이나 PromQL 식으로 경고하고, 시리즈마다 인시던트를 엽니다.
- [외부 데이터 소스](/docs/dashboards/data-sources): 이 프로젝트의 메트릭이나 외부 Prometheus에 대한 PromQL을 대시보드에 차트로 그립니다.
- [LogQL](/docs/telemetry/logql): LogQL로 로그를 조회합니다. Grafana의 Loki 데이터 소스에서도 쓸 수 있습니다.
:::
