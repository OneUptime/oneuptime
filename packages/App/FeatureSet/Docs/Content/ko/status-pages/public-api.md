# 공용 API

모든 상태 페이지는 읽기 전용 JSON 엔드포인트 몇 개에 응답합니다. 개요, 요약, 가동률, 인시던트, 에피소드, 유지 관리 이벤트, 공지입니다. 상태 페이지 자체가 불러오는 엔드포인트이므로 방문자가 보는 것과 똑같은 내용을 반환하며, 공개 페이지라면 API 키가 필요 없습니다. 자체 앱, 챗봇, 벽걸이 화면에 상태를 보여 줄 때 쓰세요.

:::cards
- [엔드포인트](#엔드포인트): 페이지가 보여 주는 항목마다 엔드포인트 하나.
- [개요 읽기](#개요-읽기): 요청 한 번으로 페이지 전체를 가져옵니다(curl, Node.js, Python).
- [요약 읽기](#요약-읽기): 각 리소스의 상태와 유지 관리 중인 항목을 가져옵니다.
- [기간별 가동률](#기간별-가동률): 리소스와 그룹별 가동률(최대 90일).
- [오류](#오류): 각 상태 코드의 의미.
:::

## 요청에 응답하는 방식

각 요청은 상태 페이지를 ID나 사용자 지정 도메인 중 하나로 지정합니다. OneUptime은 페이지를 찾아 방문자에게 적용되는 것과 같은 접근 규칙을 적용하고 JSON으로 응답합니다.

```mermaid title="상태 페이지 API 요청에 응답하는 방식"
flowchart TB
    R["상태 페이지 ID나<br/>도메인을 지정한 요청"] --> F{"올바른 형식의 ID,<br/>또는 검증된<br/>도메인?"}
    F -->|"예"| A{"보관된<br/>페이지?"}
    F -->|"아니요"| E404["404: Status Page<br/>not found"]
    A -->|"아니요"| IP{"IP 허용 목록이<br/>호출자를 허용?"}
    A -->|"예"| E404
    IP -->|"예"| P{"공개 페이지?"}
    IP -->|"아니요"| E403["403: IP 주소<br/>차단됨"]
    P -->|"아니요"| S{"로그인, 비밀번호,<br/>또는 API 키?"}
    P -->|"예"| OK["200과 JSON"]
    S -->|"예"| OK
    S -->|"아니요"| E401["401: 인증되지<br/>않음"]
```

비공개 페이지는 그 페이지에 로그인했거나 비밀번호로 잠금을 해제한 브라우저, 또는 `ApiKey` 헤더에 프로젝트 API 키를 담은 서버 측 요청에 응답합니다. [페이지를 볼 수 있는 사람 제한하기](/docs/status-pages/index#페이지를-볼-수-있는-사람-제한하기)를 참고하세요.

형식은 올바르지만 어떤 상태 페이지에도 해당하지 않는 ID는 비공개 페이지와 같은 경로를 거쳐 `401`을 받습니다. 공개 페이지가 `401`로 응답한다면 ID를 확인하세요.

### Reading a private status page with an API key

Server-side integrations and backend proxies can read a private status page by sending a project API key in the `ApiKey` header. The key must belong to the status page's project and have permission to read status pages (such as **Status Page Viewer**, **Viewer**, **Project Member**, **Project Admin**, **Project Owner**, or **Read Project Status Page**), including any label-scoped allow or block rules on the key. See [OneUptime API Reference](/docs/api-reference/api-reference).

```bash
curl -H "ApiKey: $ONEUPTIME_API_KEY" \
  https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Keep your API key on the server and never embed a project API key in client-side browser code. Private status page responses always carry `Cache-Control: no-store`.

## 시작하기 전에

- **상태 페이지 ID.** 대시보드에서 페이지를 엽니다(**상태 페이지 → 모든 상태 페이지**에서 해당 페이지). 페이지 **개요**의 **상태 페이지 세부 정보** 카드에 **상태 페이지 ID**가 표시됩니다.
- **기본 URL.** 아래 엔드포인트는 모두 `/status-page-api` 아래에 있습니다.

| 페이지가 실행되는 곳 | 기본 URL |
| ------------------- | -------- |
| OneUptime Cloud | `https://oneuptime.com/status-page-api` |
| 자체 호스팅 OneUptime | `https://<your-oneuptime-host>/status-page-api` |
| 페이지의 사용자 지정 도메인 | `https://status.example.com/status-page-api` |

아래 경로에 `{statusPageIdOrDomain}`이 있는 곳에는 페이지 ID나 검증된 사용자 지정 도메인(예: `status.example.com`) 중 하나를 보낼 수 있습니다. 가동률 엔드포인트는 ID만 받으며, 도메인에는 `401`로 응답합니다.

## 엔드포인트

| 엔드포인트 | 메서드 | 반환하는 것 |
| -------- | ------- | ------- |
| `/overview/{statusPageIdOrDomain}` | `GET`, `POST` | 개요에 표시되는 모든 것: 전체 상태, 리소스와 그룹, 진행 중인 인시던트와 에피소드, 예정된 유지 관리, 게시 중인 공지, 가동률 막대의 바탕 데이터. |
| `/summary/{statusPageIdOrDomain}` | `GET`, `POST` | 페이지를 간추린 것입니다. 전체 상태, 각 리소스의 상태와 진행 중인 유지 관리의 영향 여부, 활성 인시던트, 진행 중이거나 예정된 유지 관리. |
| `/uptime/{statusPageId}` | `POST` | 기간별, 리소스별, 그룹별 가동률 백분율. |
| `/incidents/{statusPageIdOrDomain}` | `GET`, `POST` | 페이지가 목록에 올리는 인시던트와 그 공개 메모, 상태 변경. |
| `/incidents/{statusPageIdOrDomain}/{incidentId}` | `GET`, `POST` | 인시던트 하나. |
| `/episodes/{statusPageIdOrDomain}` | `GET`, `POST` | 페이지가 목록에 올리는 인시던트 에피소드. |
| `/episodes/{statusPageIdOrDomain}/{episodeId}` | `GET`, `POST` | 에피소드 하나. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}` | `GET`, `POST` | 페이지가 목록에 올리는 유지 관리 이벤트와 그 공개 메모, 상태 변경. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}` | `GET`, `POST` | 유지 관리 이벤트 하나. |
| `/announcements/{statusPageIdOrDomain}` | `GET`, `POST` | 페이지가 목록에 올리는 공지. |
| `/announcements/{statusPageIdOrDomain}/{announcementId}` | `GET`, `POST` | 공지 하나. |

엔드포인트는 **상태 페이지에 표시되는 내용** 카드에 있는 페이지 자체의 설정을 따릅니다([페이지에 무엇을 표시할지 고르기](/docs/status-pages/index#페이지에-무엇을-표시할지-고르기) 참고).

- 꺼 둔 목록은 해당 엔드포인트를 거부합니다. 예를 들어 `Incidents are not enabled on this status page.`가 반환됩니다.
- 각 목록은 **최근 …일 표시** 설정(기본값 14)만큼 거슬러 올라갑니다. 인시던트 목록에는 아직 해결되지 않은 모든 인시던트도, 에피소드 목록에는 아직 해결되지 않은 모든 에피소드도 포함되고, 예정된 유지 관리 목록에는 앞으로 있을 이벤트와 진행 중인 이벤트가 모두 포함됩니다.
- ID로 요청하면 인시던트, 에피소드, 이벤트, 공지는 오래된 것이라도 반환되므로, 오래된 항목에 대한 링크도 계속 작동합니다. 페이지가 아예 보여 주지 않는 항목(예: 페이지에 없는 모니터의 인시던트)은 빈 목록으로 돌아오며, 비공개이거나 상태 페이지에서 숨겨진 에피소드도 마찬가지입니다. 인시던트가 하나도 페이지에 없는 에피소드는 `404`를 받습니다.

**페이지가 반환하는 인시던트.** 인시던트 엔드포인트는 페이지 모니터의 인시던트에서 다른 상태 페이지로 한정된 것을 빼고, 페이지가 자신에게 한정된 인시던트만 보여 주도록 설정되어 있다면 이 페이지로 한정되지 않은 인시던트도 모두 뺀 것을 반환합니다([대상별 상태 페이지](/docs/status-pages/one-status-page-per-audience) 참고). 인시던트가 어떤 페이지로 한정되어 있는지는 응답에 절대 포함되지 않습니다.

**페이지가 인시던트를 배치하는 방식.** 개요와 인시던트 및 에피소드 목록은 페이지의 모드를 `incidentListMode`에 담습니다. 값은 `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly` 중 하나이며, 둘 다 표시하지 않는 페이지의 개요에서는 `None`입니다. 페이지가 인시던트와 에피소드를 모두 표시하고 **에피소드에 관련 인시던트 표시**가 켜져 있는 동안에는 `episodes`와 `activeEpisodes`의 각 에피소드에 `incidents`가 붙습니다. 그 에피소드의 인시던트 중 페이지가 보여 주는 것이 최신순으로 담기며, 각각 `_id`, `title`, `declaredAt`, `incidentSeverity`, `currentIncidentState`, `monitors`가 붙습니다. 이때 ID로 읽은 인시던트에는 `partOfEpisodes`가 붙습니다. 그 인시던트가 속한 각 에피소드이며, 각각 `_id`와 `title`을 가집니다. 에피소드별로 묶는 경우, 즉 **인시던트를 에피소드별로 묶어 표시**가 켜져 있으면 페이지는 에피소드를 카드 하나로 그리고 그 인시던트를 인시던트 카드에서 빼며, 그런 인시던트가 하나도 없는 에피소드는 목록에서 빠집니다. `incidents`와 `activeIncidents`에는 여전히 페이지가 보여 주는 모든 인시던트가 담기므로, 에피소드를 무시하는 클라이언트도 놓치는 인시던트가 없습니다. 인시던트나 에피소드가 `monitors`를 나타내는 곳에서는 어디서든 페이지 자체의 모니터만 담깁니다. **에피소드에 관련 인시던트 표시**가 꺼져 있으면 `incidents`가 생략되며(에피소드에 개별 인시던트 제목이 전송되지 않음), **인시던트를 에피소드별로 묶어 표시**가 켜져 있는 동안 각 에피소드는 대신 `incidentIds`를 포함해 소비자가 해당 인시던트를 계속 에피소드 카드로 묶을 수 있게 합니다.

## 개요 읽기

개요는 페이지 전체를 위한 요청 하나입니다. 상태 페이지가 그리는 것과 같은 데이터이며, 길어야 15초 전 데이터입니다.

가동률 막대의 날짜는 시간대를 지정하지 않으면 UTC 기준 날짜입니다. `GET`에 `?timezone=Asia/Shanghai`를 붙이거나 `POST`의 본문으로 `{"timezone": "Asia/Shanghai"}`를 보내면, 상태 페이지가 방문자마다 요청하는 것처럼 `uptimeDailyAggregate`와 `monitorGroupUptimeDailyAggregate`가 그 시간대의 날짜로 나뉩니다. 서버가 모르는 시간대는 UTC가 되며, 둘 다 어느 시간대로 나뉘었는지를 `timezone`에 표시합니다. [서비스 제공 시간](/docs/status-pages/resources-and-groups#가동-시간-비율과-기록-차트)이 있는 페이지에서는 항상 서비스 제공 시간의 시간대 기준 날짜입니다.

`monitorStatusTimelines`에는 가동률 막대 기간 동안 페이지 모니터의 상태 변경이 최신순으로 최대 10,000개 들어 있습니다. 모니터 상태가 자주 바뀌는 페이지에서는 이것이 응답의 대부분을 차지합니다. 상태 페이지는 여기서 아무것도 그리지 않으며 이것을 뺀 개요를 요청하고, 여러분도 그렇게 할 수 있습니다. `GET`에 `?monitorStatusTimelines=false`를 붙이거나 `POST`의 본문으로 `{"monitorStatusTimelines": false}`를 보내세요. 막대와 가동률은 서버가 모든 상태 변경에서 측정하는 `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate`, `monitorGroupMergedDowntime`에서 읽습니다.

:::tabs
@tab curl
```bash
curl https://oneuptime.com/status-page-api/overview/YOUR_STATUS_PAGE_ID
```
@tab Node.js
```javascript title="status.mjs"
// Node.js 18 or later: fetch is built in. Run with `node status.mjs`.
const statusPageId = "YOUR_STATUS_PAGE_ID";

const response = await fetch(
  `https://oneuptime.com/status-page-api/overview/${statusPageId}`,
);
const body = await response.json();

if (!response.ok) {
  throw new Error(`${response.status}: ${body.error}`);
}

console.log(body.overallStatus?.name); // "Operational"
```
@tab Python
```python title="status.py"
# Python 3, standard library only. Run with `python3 status.py`.
import json
import urllib.request

STATUS_PAGE_ID = "YOUR_STATUS_PAGE_ID"
url = f"https://oneuptime.com/status-page-api/overview/{STATUS_PAGE_ID}"

with urllib.request.urlopen(url, timeout=10) as response:
    overview = json.load(response)

print((overview.get("overallStatus") or {}).get("name"))  # Operational
```
:::

전체 상태는 페이지에 있는 모니터와 모니터 그룹의 현재 상태 중 가장 나쁜 것, 즉 우선순위가 가장 높은 것입니다. 페이지가 **모니터링되지 않음**으로 표시하는 리소스(`notMonitoredResourceIds` 에 나열됨)는 제외됩니다. 모니터 상태는 다음과 같습니다.

```json
{
  "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
  "name": "Operational",
  "color": { "_type": "Color", "value": "#2ab57d" },
  "isOperationalState": true,
  "priority": 1
}
```

### 개요가 반환하는 것

| 키 | 담긴 내용 |
| --- | ------------- |
| `overallStatus` | 페이지의 전체 상태. 위와 같은 모니터 상태이며, 페이지에 아무것도 없으면 프로젝트에서 우선순위가 가장 낮은 상태. 리소스가 모두 **모니터링되지 않음**인 페이지는 `null`. |
| `statusPage` | 페이지의 공개 설정: 제목, 설명, 브랜딩, 표시하는 내용. [서비스 제공 시간](/docs/status-pages/resources-and-groups#가동-시간-비율과-기록-차트)이 있는 페이지에서는 `serviceHours` 와 `serviceHoursTimezone` 도, 휴일을 뺄 때는 `serviceHoursExceptHolidays` 도 들어 있습니다. |
| `statusPageResources` | 각 리소스: 표시 이름, 설명, 그룹, 모니터 또는 모니터 그룹, 표시 옵션. |
| `resourceGroups` | 그룹. 중첩된 그룹에는 `parentStatusPageGroupId`가 있습니다. |
| `monitorStatuses` | 프로젝트의 모든 모니터 상태. 우선순위가 낮은 것부터 높은 것 순. |
| `monitorGroupCurrentStatuses`, `monitorsInGroup` | 페이지에 있는 각 모니터 그룹의 현재 상태와 그 안의 모니터. |
| `notMonitoredResourceIds` | 페이지가 **모니터링되지 않음**으로 표시하는 리소스의 ID. 모니터링이 꺼진 모니터나, 모든 모니터에서 모니터링이 꺼진 모니터 그룹입니다. `notMonitoredYetResourceIds` 의 리소스도 여기에 포함됩니다. 어떤 상태도 결정하지 않으며, 그런 그룹은 `monitorGroupCurrentStatuses` 에 항목이 없습니다. |
| `notMonitoredYetResourceIds` | 페이지가 **아직 모니터링되지 않음**으로 표시하는 리소스의 ID. 아직 아무것도 확인하지 않아 모든 모니터가 시작하는 정상 상태에 그대로 있는 모니터나, 어떤 모니터도 아직 확인되지 않은 모니터 그룹입니다. |
| `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate`, `monitorGroupMergedDowntime`, `statusPageHistoryChartBarColorRules` | 가동률 막대를 그리는 데이터와 페이지의 막대 색상 규칙. 서비스 제공 시간이 있는 페이지에서는 각 날의 `serviceSeconds` 가 그날 중 몇 초가 서비스 제공 시간인지 알려 줍니다. 쉬는 날은 `0` 입니다. |
| `monitorStatusTimelines` | 가동률 막대 기간 동안 페이지 모니터의 상태 변경. 최신순, 최대 10,000개. 이것을 뺀 개요를 요청하면 빠집니다. |
| `activeIncidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates` | 페이지가 보여 주는 해결되지 않은 인시던트, 그 공개 메모와 상태 변경, 프로젝트의 인시던트 상태. |
| `timelineIncidents` | 가동률 막대 기간 안의 인시던트(해결된 것 포함). 막대의 툴팁에 쓰입니다. |
| `timelineEpisodes` | 인시던트는 표시하지 않고 에피소드만 표시하는 페이지, 또는 **에피소드에 관련 인시던트 표시**를 끄고 인시던트를 에피소드별로 묶어 표시하는 페이지에서 가동 시간 막대의 툴팁과 일별 대화 상자가 묶인 인시던트 대신 나열하는 항목입니다. 막대 기간 내 인시던트의 각 에피소드에 대해 페이지가 단독으로 표시할 각 인시던트의 `declaredAt`과 페이지의 `monitors`만 포함합니다. 그 외 모든 페이지에서는 비어 있습니다. |
| `activeEpisodes`, `episodePublicNotes`, `episodeStateTimelines` | 인시던트 에피소드에 대한 동일한 정보입니다. 각 에피소드는 표시된 인시던트가 속한 페이지의 모니터인 `monitors`를 포함하며, 페이지가 인시던트도 표시하는 동안 `incidents`(**에피소드에 관련 인시던트 표시**가 꺼진 묶음 모드에서는 `incidentIds`)를 포함합니다. |
| `incidentListMode` | 페이지가 인시던트와 에피소드를 배치하는 방식: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly` 또는 `None`. |
| `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates` | 앞으로 있거나 진행 중인 유지 관리 이벤트와 그 공개 메모, 상태 변경. |
| `timelineScheduledMaintenanceEvents` | 가동률 막대 기간 안의, 이미 시작된 유지 관리 이벤트(진행 중이거나 지난 것). 막대의 툴팁과 각 날짜의 대화 상자에 쓰입니다. 페이지가 보여 주고 페이지의 모니터 중 하나를 포함하는 이벤트만이며, 각각 페이지의 모니터만 붙습니다. |
| `activeAnnouncements` | 지금 표시 중인 공지: 시작되었고 아직 끝나지 않은 것. |

## 요약 읽기

요약은 모니터링 도구가 페이지에 묻는 것만 남긴 개요입니다. 각 리소스의 상태와, 진행 중인 유지 관리 이벤트가 그 리소스에 영향을 주는지를 담습니다. 페이지가 보여 주는 기록이 아무리 많아도 작게 유지되며, 다른 OneUptime의 [외부 상태 페이지 모니터](/docs/monitor/external-status-page-monitor#oneuptime-상태-페이지)가 읽는 것도 이 요약입니다. 개요와 같은 캐시에서, 같은 접근 규칙을 거친 뒤 반환됩니다.

```bash
curl https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

응답:

```json
{
  "overallStatus": {
    "name": "Operational",
    "color": "#2ab57d",
    "isOperational": true
  },
  "resources": [
    {
      "id": "cfffa3c3-fdf3-4cd7-9585-d6d408a14663",
      "name": "Checkout API",
      "groupName": "Core / APIs",
      "currentStatus": {
        "name": "Operational",
        "color": "#2ab57d",
        "isOperational": true
      },
      "isMonitored": true,
      "isUnderMaintenance": true
    }
  ],
  "activeIncidents": [],
  "ongoingScheduledMaintenance": [
    {
      "id": "6a1e2a3b-0f4c-4d5e-8f60-718293a4b5c6",
      "title": "Database upgrade",
      "startsAt": "2026-10-25T02:00:00.000Z",
      "endsAt": "2026-10-25T04:00:00.000Z",
      "state": "Ongoing",
      "affectedResourceIds": ["cfffa3c3-fdf3-4cd7-9585-d6d408a14663"]
    }
  ],
  "upcomingScheduledMaintenance": []
}
```

| 키 | 요약에 담긴 내용 |
| --- | -------------- |
| `overallStatus` | 배너가 보여 주는 대로의 페이지 전체 상태: `name`, `color`, `isOperational`. 페이지의 모든 리소스가 **모니터링되지 않음**이면 `null`. |
| `resources` | 페이지가 보여 주는 각 리소스(페이지 순서): 페이지에서의 `name`, 상위 그룹을 포함한 `groupName`, `currentStatus`, `isMonitored`, `isUnderMaintenance`. |
| `activeIncidents` | 페이지가 보여 주는 해결되지 않은 인시던트. 각각 영향을 주는 리소스의 `affectedResourceIds` 가 붙습니다. 에피소드는 표시하지만 인시던트는 표시하지 않는 페이지에서는 진행 중인 에피소드이며, 개요는 이를 진행 중인 인시던트로 나열합니다. |
| `ongoingScheduledMaintenance`, `upcomingScheduledMaintenance` | 진행 중인 유지 관리 이벤트와 앞으로 있을 이벤트. 각각 `affectedResourceIds` 가 붙습니다. |

페이지가 리소스의 `currentStatus` 를 보여 주지 않으면 그 값은 `null` 이며, `isMonitored` 가 `false` 일 때도 마찬가지입니다. 이때는 모니터의 모니터링이 꺼져 있거나 모니터 그룹의 모든 모니터에서 모니터링이 꺼져 있어 아무것도 리소스를 확인하지 않으므로, 페이지는 리소스를 **모니터링되지 않음**으로 표시합니다. 아직 아무것도 리소스를 확인하지 않은 경우도 마찬가지이며, 이때 페이지는 리소스를 **아직 모니터링되지 않음**으로 표시합니다. `isUnderMaintenance` 는 진행 중인 이벤트가 리소스의 모니터나 그 모니터 그룹의 모니터를 지정하는 동안, 그 모니터들의 상태와 관계없이 `true` 입니다.

## 기간별 가동률

`POST /uptime/{statusPageId}`는 두 날짜 사이의, 페이지에 있는 각 리소스와 그룹의 가동률을 반환합니다. 두 날짜 모두 선택 사항입니다.

| 필드 | 기본값 | 참고 |
| ----- | ------- | ----- |
| `startDate` | 14일 전 | ISO 8601 날짜와 시간. |
| `endDate` | 현재 | `startDate`보다 앞설 수 없습니다. 기간은 최대 90일입니다. |

:::tabs
@tab curl
```bash
curl -X POST https://oneuptime.com/status-page-api/uptime/YOUR_STATUS_PAGE_ID \
  -H "Content-Type: application/json" \
  -d '{"startDate": "2026-09-01T00:00:00Z", "endDate": "2026-09-30T23:59:59Z"}'
```
@tab Node.js
```javascript title="uptime.mjs"
// Node.js 18 or later. Run with `node uptime.mjs`.
const statusPageId = "YOUR_STATUS_PAGE_ID";

const response = await fetch(
  `https://oneuptime.com/status-page-api/uptime/${statusPageId}`,
  {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      startDate: "2026-09-01T00:00:00Z",
      endDate: "2026-09-30T23:59:59Z",
    }),
  },
);
const uptime = await response.json();

for (const group of uptime.groupUptimes) {
  console.log(group.statusPageGroupName, group.uptimePercent);
}
```
@tab Python
```python title="uptime.py"
# Python 3, standard library only. Run with `python3 uptime.py`.
import json
import urllib.request

STATUS_PAGE_ID = "YOUR_STATUS_PAGE_ID"

request = urllib.request.Request(
    f"https://oneuptime.com/status-page-api/uptime/{STATUS_PAGE_ID}",
    data=json.dumps(
        {"startDate": "2026-09-01T00:00:00Z", "endDate": "2026-09-30T23:59:59Z"}
    ).encode(),
    headers={"Content-Type": "application/json"},
    method="POST",
)

with urllib.request.urlopen(request, timeout=10) as response:
    uptime = json.load(response)

for group in uptime["groupUptimes"]:
    print(group["statusPageGroupName"], group["uptimePercent"])
```
:::

응답:

```json
{
  "statusPageResourceUptimes": [
    {
      "statusPageResourceId": {
        "_type": "ObjectID",
        "value": "cfffa3c3-fdf3-4cd7-9585-d6d408a14663"
      },
      "uptimePercent": 99.98,
      "statusPageResourceName": "Checkout API",
      "currentStatus": {
        "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
        "name": "Operational",
        "color": { "_type": "Color", "value": "#2ab57d" },
        "isOperationalState": true,
        "priority": 1
      },
      "isMonitored": true
    }
  ],
  "groupUptimes": [
    {
      "statusPageGroupId": {
        "_type": "ObjectID",
        "value": "df7632c4-c5c0-453c-88bf-9ee3d68d45f2"
      },
      "parentStatusPageGroupId": null,
      "uptimePercent": 99.98,
      "statusPageResourceUptimes": [
        {
          "statusPageResourceId": {
            "_type": "ObjectID",
            "value": "8175534f-aa77-456c-ad5b-b8e7b85876aa"
          },
          "uptimePercent": 99.98,
          "statusPageResourceName": "Web app",
          "currentStatus": {
            "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
            "name": "Operational",
            "color": { "_type": "Color", "value": "#2ab57d" },
            "isOperationalState": true,
            "priority": 1
          },
          "isMonitored": true
        }
      ],
      "statusPageGroupName": "Web",
      "currentStatus": {
        "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
        "name": "Operational",
        "color": { "_type": "Color", "value": "#2ab57d" },
        "isOperationalState": true,
        "priority": 1
      },
      "isMonitored": true
    }
  ],
  "startDate": "2026-09-01T00:00:00.000Z",
  "endDate": "2026-09-30T23:59:59.000Z"
}
```

| 키 | 담긴 내용 |
| --- | ------------- |
| `statusPageResourceUptimes` | 어느 그룹에도 속하지 않은 리소스. 방문자가 페이지 맨 위에서 보는 리소스입니다. |
| `groupUptimes` | 그룹마다 항목 하나. 그룹의 `uptimePercent`와 `currentStatus`는 중첩된 그룹을 포함해 그 아래의 모든 리소스를 대상으로 하며, 그룹의 `statusPageResourceUptimes`는 그룹 바로 아래의 리소스만 나열합니다. 트리는 `parentStatusPageGroupId`로 다시 만듭니다. |
| `uptimePercent` | 리소스나 그룹 자체의 정밀도로 반올림한 값. 리소스나 그룹이 가동률 백분율을 표시하지 않으면 `null`. |
| `currentStatus` | 리소스나 그룹이 현재 상태를 표시하지 않으면 `null`. |
| `isMonitored` | 페이지가 리소스를 **모니터링되지 않음**으로 표시할 때, 그룹은 그 아래의 모든 리소스가 그럴 때 `false`. 이때 `currentStatus` 는 `null`. |

모니터 상태가 페이지의 **다운타임으로 계산** 상태 중 하나인 시간은 다운타임으로 계산됩니다. 서비스 제공 시간이 있는 페이지에서는 그 안의 시간만 세며, 응답은 개요의 `statusPage` 와 같은 키로 그 시간을 알려 줍니다.

## 인시던트, 에피소드, 유지 관리, 공지

이 엔드포인트들은 목록이든 단일 항목이든 모두 `POST`뿐 아니라 `GET`에도 응답합니다.

:::tabs
@tab curl
```bash
# The incidents the page lists
curl https://oneuptime.com/status-page-api/incidents/YOUR_STATUS_PAGE_ID

# One maintenance event
curl https://oneuptime.com/status-page-api/scheduled-maintenance-events/YOUR_STATUS_PAGE_ID/EVENT_ID
```
@tab Node.js
```javascript title="incidents.mjs"
// Node.js 18 or later. Run with `node incidents.mjs`.
const statusPageId = "YOUR_STATUS_PAGE_ID";

const response = await fetch(
  `https://oneuptime.com/status-page-api/incidents/${statusPageId}`,
);
const { incidents } = await response.json();

for (const incident of incidents) {
  console.log(incident.title, incident.currentIncidentState?.name);
}
```
@tab Python
```python title="incidents.py"
# Python 3, standard library only. Run with `python3 incidents.py`.
import json
import urllib.request

STATUS_PAGE_ID = "YOUR_STATUS_PAGE_ID"
url = f"https://oneuptime.com/status-page-api/incidents/{STATUS_PAGE_ID}"

with urllib.request.urlopen(url, timeout=10) as response:
    incidents = json.load(response)["incidents"]

for incident in incidents:
    print(incident["title"], (incident.get("currentIncidentState") or {}).get("name"))
```
:::

| 엔드포인트 | 응답의 키 |
| -------- | -------------------- |
| 인시던트 | `incidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| 에피소드 | `episodes`, `episodePublicNotes`, `episodeStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| 유지 관리 이벤트 | `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates`, `statusPageResources`, `monitorsInGroup` |
| 공지 | `announcements`, `statusPageResources`, `monitorsInGroup` |

단일 항목 요청은 같은 키로 응답하며, 그 안에 해당 레코드 하나가 들어 있습니다.

## 오류

오류는 상태 코드와 이유를 담은 JSON 본문으로 응답합니다.

```json
{ "error": "You can only get uptime for 90 days. Please select a date range within 90 days." }
```

| 상태 | 발생하는 경우 |
| ------ | ---- |
| `400` | 꺼 둔 목록처럼 페이지가 보여 주지 않는 것을 요청했거나, 가동률 기간이 90일보다 길거나 시작보다 먼저 끝나거나, `ApiKey` 헤더가 잘못되었거나 만료되었거나 비활성화된 경우. |
| `401` | 페이지가 비공개이고, 요청에 로그인한 세션, 비밀번호 또는 `ApiKey` 헤더가 없는 경우. 형식은 올바르지만 어떤 상태 페이지에도 해당하지 않는 ID도 `401`을 받습니다. |
| `402` | The `ApiKey` header belongs to a project whose plan does not include API keys. |
| `403` | 페이지의 IP 허용 목록에 호출자의 주소가 없는 경우. |
| `404` | ID 형식이 올바르지 않거나, 일치하는 검증된 사용자 지정 도메인이 없거나, 페이지가 보관되었거나, `ApiKey` 헤더가 다른 프로젝트에 속한 경우. 인시던트가 하나도 페이지에 없는 에피소드도 `404`를 받습니다. |
| `422` | The `ApiKey` header belongs to the page's project, but does not have permission to read this status page (or is excluded by label-scoped permissions or a block rule). |

## 상태 페이지를 읽는 다른 방법

- **RSS.** 모든 상태 페이지는 인시던트와 에피소드, 공지, 유지 관리 이벤트의 피드인 `/rss`를 제공하며, 각 항목에는 페이지와 같은 날짜가 붙고, 인시던트는 페이지와 같은 방식으로 배치됩니다. [임베드 배지와 RSS 피드](/docs/status-pages/index#임베드-배지와-rss-피드)를 참고하세요.
- **llms.txt.** 모든 상태 페이지는 `/rss`와 함께 `/llms.txt`도 제공하며, 이 파일은 AI 에이전트에게 RSS 피드와 개요 JSON의 위치를 알려 줍니다.
- **MCP.** AI 에이전트는 OneUptime의 MCP 서버(`https://oneuptime.com/mcp`)를 통해 API 키 없이 페이지를 읽을 수 있으며, 페이지 ID나 도메인을 `statusPageIdOrDomain`으로 넘깁니다. 기본으로 켜져 있으며, 페이지 사이드 메뉴의 **고급 → 공유 및 보고서**(**MCP** 탭)에 있는 **MCP 서버 활성화**로 끌 수 있습니다. [MCP 서버](/docs/ai/mcp-server)를 참고하세요.
- **REST API.** 상태 페이지, 리소스, 구독자, 공지를 만들거나 바꾸려면 API 키와 함께 [OneUptime API](/docs/api-reference/api-reference)를 사용하세요.

## 다음 단계

:::cards
- [상태 페이지 개요](/docs/status-pages/index): 상태 페이지가 보여 주는 것과 볼 수 있는 사람.
- [상태 페이지 리소스 및 그룹](/docs/status-pages/resources-and-groups): 이 엔드포인트들이 반환하는 리소스와 그룹.
- [대상별 상태 페이지](/docs/status-pages/one-status-page-per-audience): 어떤 페이지에는 나오는 인시던트가 다른 페이지에는 나오지 않는 이유.
- [상태 페이지 브랜딩 및 도메인](/docs/status-pages/branding-and-domains): 페이지와 이 엔드포인트들을 자체 도메인에서 제공합니다.
:::
