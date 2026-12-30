# 公共 API

每个状态页都会响应一小组只读的 JSON 端点：它的概览、摘要、可用率、事件、片段、维护事件和公告。这些正是状态页自己加载的端点，所以返回的内容与访客看到的完全一致，公开页面也不需要 API 密钥。可以用它们在你自己的应用、聊天机器人或墙上的显示屏中展示状态。

:::cards
- [端点](#端点): 页面显示的每类内容都有一个端点。
- [读取概览](#读取概览): 一个请求取得整个页面，提供 curl、Node.js 和 Python 示例。
- [读取摘要](#读取摘要): 每个资源的状态，以及哪些正在维护。
- [指定日期范围的可用率](#指定日期范围的可用率): 按资源和分组统计的可用率，最长 90 天。
- [错误](#错误): 每个状态码的含义。
:::

## 请求如何得到响应

每个请求都通过 ID 或某个自定义域名来指定状态页。OneUptime 找到该页面，套用与访客相同的访问规则，然后以 JSON 响应。

```mermaid title="状态页 API 请求如何得到响应"
flowchart TB
    R["带有状态页 ID<br/>或域名的请求"] --> F{"格式正确的 ID，<br/>或已验证的域名？"}
    F -->|"是"| A{"页面已归档？"}
    F -->|"否"| E404["404: Status Page<br/>not found"]
    A -->|"否"| IP{"IP 允许列表<br/>放行调用方？"}
    A -->|"是"| E404
    IP -->|"是"| P{"页面是公开的？"}
    IP -->|"否"| E403["403：IP 地址<br/>被阻止"]
    P -->|"否"| S{"已登录、密码，<br/>或 API 密钥？"}
    P -->|"是"| OK["200 和 JSON"]
    S -->|"是"| OK
    S -->|"否"| E401["401：未认证"]
```

私有页面会响应已登录该页面或已用密码解锁它的浏览器，或是在 `ApiKey` 请求头中携带项目 API 密钥的服务端请求。参见[限制谁能看到这个页面](/docs/status-pages/index#限制谁能看到这个页面)。

格式正确但不属于任何状态页的 ID，会走与私有页面相同的路径，得到 `401`。如果公开页面返回 `401`，请检查 ID。

### Reading a private status page with an API key

Server-side integrations and backend proxies can read a private status page by sending a project API key in the `ApiKey` header. The key must belong to the status page's project and have permission to read status pages (such as **Status Page Viewer**, **Viewer**, **Project Member**, **Project Admin**, **Project Owner**, or **Read Project Status Page**), including any label-scoped allow or block rules on the key. See [OneUptime API Reference](/docs/api-reference/api-reference).

```bash
curl -H "ApiKey: $ONEUPTIME_API_KEY" \
  https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Keep your API key on the server and never embed a project API key in client-side browser code. Private status page responses always carry `Cache-Control: no-store`.

## 开始之前

- **状态页 ID。** 在控制台中打开该页面（**状态页面 → 所有状态页面**，然后选择该页面）。其 **概览** 上的 **状态页详情** 卡片会显示 **状态页 ID**。
- **基础 URL。** 下面所有端点都位于 `/status-page-api` 之下：

| 页面运行位置 | 基础 URL |
| ------------------- | -------- |
| OneUptime Cloud | `https://oneuptime.com/status-page-api` |
| 自托管 OneUptime | `https://<your-oneuptime-host>/status-page-api` |
| 页面的自定义域名 | `https://status.example.com/status-page-api` |

下面路径中写着 `{statusPageIdOrDomain}` 的地方，可以传入页面 ID 或它的某个已验证的自定义域名，例如 `status.example.com`。可用率端点只接受 ID，对域名会返回 `401`。

## 端点

| 端点 | 方法 | 返回 |
| -------- | ------- | ------- |
| `/overview/{statusPageIdOrDomain}` | `GET`、`POST` | 概览显示的一切：总体状态、资源和分组、进行中的事件和片段、计划维护、当前公告，以及可用率条背后的数据。 |
| `/summary/{statusPageIdOrDomain}` | `GET`, `POST` | 页面的简要情况：整体状态、每个资源的状态及其是否受进行中维护的影响、进行中的事件，以及进行中和即将到来的维护。 |
| `/uptime/{statusPageId}` | `POST` | 指定日期范围内，每个资源和每个分组的可用率百分比。 |
| `/incidents/{statusPageIdOrDomain}` | `GET`、`POST` | 页面列出的事件，以及它们的公开备注和状态变化。 |
| `/incidents/{statusPageIdOrDomain}/{incidentId}` | `GET`, `POST` | 一个事件。 |
| `/episodes/{statusPageIdOrDomain}` | `GET`, `POST` | 页面列出的事件片段。 |
| `/episodes/{statusPageIdOrDomain}/{episodeId}` | `GET`, `POST` | 一个片段。 |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}` | `GET`、`POST` | 页面列出的维护事件，以及它们的公开备注和状态变化。 |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}` | `GET`, `POST` | 一个维护事件。 |
| `/announcements/{statusPageIdOrDomain}` | `GET`、`POST` | 页面列出的公告。 |
| `/announcements/{statusPageIdOrDomain}/{announcementId}` | `GET`, `POST` | 一条公告。 |

这些端点遵循页面自身的设置，即 **状态页显示的内容** 卡片中的设置（参见[选择页面上显示什么](/docs/status-pages/index#选择页面上显示什么)）：

- 关闭的列表会拒绝对应的端点，例如返回 `Incidents are not enabled on this status page.`
- 每个列表回溯的天数由它的 **显示最近 … 天** 设置决定（默认 14）。事件列表还包括所有尚未解决的事件，片段列表还包括所有尚未解决的片段，计划维护列表还包括所有即将开始或正在进行的事件。
- 按 ID 请求时，事件、片段、维护事件或公告无论多旧都会返回，因此指向旧条目的链接仍然有效。页面根本不显示的条目（例如不在页面上的监视器的事件）会返回空列表，私密的或在状态页上隐藏的片段也一样。如果片段的事件都不在页面上，则返回 `404`。

**页面返回哪些事件。** 事件端点返回页面上监视器的事件，去掉限定到其他状态页的事件；如果页面只显示限定到它自己的事件，还会去掉所有没有限定到此页面的事件（参见[每个受众一个状态页](/docs/status-pages/one-status-page-per-audience)）。事件限定到哪些页面，永远不会出现在响应中。

**页面如何排列其事件。** 概览以及事件和片段列表用 `incidentListMode` 说明页面的模式：`GroupedByEpisode`、`Separate`、`IncidentsOnly`、`EpisodesOnly`，或者在两者都不显示的页面的概览上为 `None`。当页面同时显示事件和片段，并且 **在片段上显示相关事件** 打开时，`episodes` 和 `activeEpisodes` 中的每个片段都带有 `incidents`：页面显示的该片段的事件，最新的在前，每个都带有 `_id`、`title`、`declaredAt`、`incidentSeverity`、`currentIncidentState` 和 `monitors`。此时按 ID 读取的事件会带有 `partOfEpisodes`：它所属的每个片段，带有 `_id` 和 `title`。按片段分组时（**按片段分组显示事件** 打开），页面把片段绘制为一张卡片，并且不再为它的事件单独绘制事件卡片，没有任何这类事件的片段不会出现在列表中；`incidents` 和 `activeIncidents` 仍然包含页面显示的每个事件，所以忽略片段的读取方不会漏掉任何事件。凡是事件或片段列出其 `monitors` 的地方，都只包含页面自己的监视器。当 **在片段上显示相关事件** 关闭时，会省略 `incidents`（片段上不会返回单个事件的标题）；在 **按片段分组显示事件** 打开时，每个片段会改为携带 `incidentIds`，使读取方仍能将这些事件折叠到片段卡片中。

## 读取概览

概览就是取得整个页面的一个请求。它与状态页绘制的数据相同，最多是 15 秒前的数据。

除非您指定时区，否则可用率条的日期都是 UTC 日期：在 `GET` 中加上 `?timezone=Asia/Shanghai`，或将 `{"timezone": "Asia/Shanghai"}` 作为 `POST` 的请求体发送，`uptimeDailyAggregate` 和 `monitorGroupUptimeDailyAggregate` 就会按该时区的日期划分，就像状态页为每位访问者所请求的那样。服务器不认识的时区按 UTC 处理，两者都会在各自的 `timezone` 中说明是按哪个时区划分的。在设有 [服务时间](/docs/status-pages/resources-and-groups#正常运行时间百分比和历史图表) 的页面上，始终是服务时间所在时区的日期。

`monitorStatusTimelines` 包含可用率条时间范围内页面上监视器的状态变化，最新的在前，最多 10,000 条：在监视器状态频繁切换的页面上，它占了响应的大部分。状态页不会用它绘制任何内容，并会请求不含它的概览，您也可以这样做：在 `GET` 中加上 `?monitorStatusTimelines=false`，或将 `{"monitorStatusTimelines": false}` 作为 `POST` 的请求体发送。可用率条和可用率百分比读取自 `uptimeDailyAggregate`、`monitorGroupUptimeDailyAggregate` 和 `monitorGroupMergedDowntime`，它们由服务器根据每一次状态变化测得。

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

总体状态是页面上监视器和监视器分组当前状态中最差的那个，也就是优先级最高的那个。页面显示为 **未监控** 的资源（列在 `notMonitoredResourceIds` 中）不计入其中。一个监视器状态如下所示：

```json
{
  "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
  "name": "Operational",
  "color": { "_type": "Color", "value": "#2ab57d" },
  "isOperationalState": true,
  "priority": 1
}
```

### 概览返回的内容

| 键 | 内容 |
| --- | ------------- |
| `overallStatus` | 页面的总体状态，即上面那样的监视器状态；页面上什么都没有时，是项目中优先级最低的状态；页面上所有资源都是 **未监控** 时，为 `null`。 |
| `statusPage` | 页面的公开设置：标题、描述、品牌，以及显示的内容。在设有 [服务时间](/docs/status-pages/resources-and-groups#正常运行时间百分比和历史图表) 的页面上，还有 `serviceHours` 和 `serviceHoursTimezone`，排除节假日时还有 `serviceHoursExceptHolidays`。 |
| `statusPageResources` | 每个资源：显示名称、描述、分组、监视器或监视器分组，以及显示选项。 |
| `resourceGroups` | 分组；嵌套分组带有 `parentStatusPageGroupId`。 |
| `monitorStatuses` | 项目的所有监视器状态，按优先级从低到高排列。 |
| `monitorGroupCurrentStatuses`、`monitorsInGroup` | 页面上每个监视器分组的当前状态，以及其中的监视器。 |
| `notMonitoredResourceIds` | 页面显示为 **未监控** 的资源的 ID：监控已关闭的监视器，或所有监视器的监控都已关闭的监视器分组。`notMonitoredYetResourceIds` 中的资源也列在这里。它们不决定任何状态，这样的分组在 `monitorGroupCurrentStatuses` 中没有条目。 |
| `notMonitoredYetResourceIds` | 页面显示为 **尚未监控** 的资源的 ID：尚未被检查过、仍处于每个监视器开始时的正常运行状态的监视器，或其中没有任何监视器被检查过的监视器分组。 |
| `uptimeDailyAggregate`、`monitorGroupUptimeDailyAggregate`、`monitorGroupMergedDowntime`、`statusPageHistoryChartBarColorRules` | 绘制可用率条所用的数据，以及页面的条形颜色规则。在设有服务时间的页面上，每一天用 `serviceSeconds` 说明当天有多少秒属于服务时间：休息日为 `0`。 |
| `monitorStatusTimelines` | 可用率条时间范围内页面上监视器的状态变化，最新的在前，最多 10,000 条。请求不含它的概览时不返回。 |
| `activeIncidents`、`incidentPublicNotes`、`incidentStateTimelines`、`incidentStates` | 页面显示的未解决事件、它们的公开备注和状态变化，以及项目的事件状态。 |
| `timelineIncidents` | 可用率条时间窗口内的事件（包括已解决的），用于条形的提示信息。 |
| `timelineEpisodes` | 在显示片段但不显示事件的页面上，或在关闭 **在片段上显示相关事件** 并按片段分组显示事件的页面上，可用率条的提示信息和每天的对话框改为列出的内容：可用率条时间窗口内每个事件背后的片段，对于页面本来就会单独显示的它的每个事件，只带有 `declaredAt` 和页面的 `monitors`。在其他所有页面上为空。 |
| `activeEpisodes`、`episodePublicNotes`、`episodeStateTimelines` | 事件片段的相同内容。每个片段都带有 `monitors`，即它所显示的事件所在的页面监视器；当页面也显示事件时，还带有 `incidents`（在关闭 **在片段上显示相关事件** 的分组模式下为 `incidentIds`）。 |
| `incidentListMode` | 页面如何排列其事件和片段：`GroupedByEpisode`、`Separate`、`IncidentsOnly`、`EpisodesOnly` 或 `None`。 |
| `scheduledMaintenanceEvents`、`scheduledMaintenanceEventsPublicNotes`、`scheduledMaintenanceStateTimelines`、`scheduledMaintenanceStates` | 即将开始或正在进行的维护事件，以及它们的公开备注和状态变化。 |
| `timelineScheduledMaintenanceEvents` | 可用率条时间窗口内已经开始的维护事件（进行中或已结束），用于条形的提示信息和每天的对话框：仅限页面显示、且包含页面某个监视器的事件，每个事件只列出页面的监视器。 |
| `activeAnnouncements` | 正在显示的公告：已经开始且尚未结束。 |

## 读取摘要

摘要是概览的精简版，只保留监控工具向页面询问的内容：每个资源的状态，以及进行中的维护事件是否影响它。无论页面显示多少历史记录，它都保持很小，另一个 OneUptime 的 [外部状态页监视器](/docs/monitor/external-status-page-monitor#oneuptime-状态页) 读取的正是它。它与概览来自同一个缓存，并经过同样的访问规则。

```bash
curl https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

响应：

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

| 键 | 摘要中的内容 |
| --- | -------------- |
| `overallStatus` | 页面的整体状态，与其横幅显示的一致：`name`、`color` 和 `isOperational`。页面上所有资源都是 **未监控** 时为 `null`。 |
| `resources` | 页面显示的每个资源，按页面顺序：它在页面上的 `name`、包含上级分组的 `groupName`、它的 `currentStatus`、`isMonitored`，以及 `isUnderMaintenance`。 |
| `activeIncidents` | 页面显示的未解决事件，每个都带有它所影响资源的 `affectedResourceIds`。在显示片段但不显示事件的页面上，则是它的活动片段，即其概览作为活动事件列出的片段。 |
| `ongoingScheduledMaintenance`, `upcomingScheduledMaintenance` | 进行中和即将到来的维护事件，每个都带有它的 `affectedResourceIds`。 |

页面不显示资源的状态时，以及 `isMonitored` 为 `false` 时，该资源的 `currentStatus` 为 `null`：后者表示没有任何东西检查该资源，因为其监视器的监控已关闭，或其监视器组中每个监视器的监控都已关闭，所以页面将其显示为 **未监控**；或者还没有任何东西检查过该资源，所以页面将其显示为 **尚未监控**。只要进行中的事件指定了该资源的某个监视器，或其监视器组中的某个监视器，无论这些监视器处于什么状态，`isUnderMaintenance` 都为 `true`。

## 指定日期范围的可用率

`POST /uptime/{statusPageId}` 返回页面上每个资源和分组在两个日期之间的可用率。两个日期都是可选的：

| 字段 | 默认值 | 说明 |
| ----- | ------- | ----- |
| `startDate` | 14 天前 | ISO 8601 格式的日期和时间。 |
| `endDate` | 现在 | 不能早于 `startDate`。范围最长 90 天。 |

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

响应：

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

| 键 | 内容 |
| --- | ------------- |
| `statusPageResourceUptimes` | 不属于任何分组的资源，即访客在页面顶部看到的那些。 |
| `groupUptimes` | 每个分组一项。分组的 `uptimePercent` 和 `currentStatus` 覆盖它下面的所有资源，包括嵌套分组；它的 `statusPageResourceUptimes` 只列出直接位于该分组中的资源。用 `parentStatusPageGroupId` 重建树。 |
| `uptimePercent` | 按资源或分组自身的精度取整。资源或分组不显示可用率百分比时为 `null`。 |
| `currentStatus` | 资源或分组不显示当前状态时为 `null`。 |
| `isMonitored` | 页面将资源显示为 **未监控** 时为 `false`；对分组而言，其下每个资源都如此时也是。此时其 `currentStatus` 为 `null`。 |

当一段时间的监视器状态属于页面的 **计为停机时间** 状态之一时，这段时间计为停机。在设有服务时间的页面上，只计入服务时间内的时间，响应用与概览中 `statusPage` 相同的键说明这些时间。

## 事件、片段、维护和公告

这些端点，无论是列表还是单个条目，都既响应 `POST`，也响应 `GET`。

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

| 端点 | 响应中的键 |
| -------- | -------------------- |
| 事件 | `incidents`、`incidentPublicNotes`、`incidentStateTimelines`、`incidentStates`、`statusPageResources`、`monitorsInGroup`、`incidentListMode` |
| 片段 | `episodes`、`episodePublicNotes`、`episodeStateTimelines`、`incidentStates`、`statusPageResources`、`monitorsInGroup`、`incidentListMode` |
| 维护事件 | `scheduledMaintenanceEvents`、`scheduledMaintenanceEventsPublicNotes`、`scheduledMaintenanceStateTimelines`、`scheduledMaintenanceStates`、`statusPageResources`、`monitorsInGroup` |
| 公告 | `announcements`、`statusPageResources`、`monitorsInGroup` |

单个条目的请求会用相同的键响应，其中只包含那一条记录。

## 错误

出错时会返回一个状态码，以及说明原因的 JSON 正文：

```json
{ "error": "You can only get uptime for 90 days. Please select a date range within 90 days." }
```

| 状态 | 何时出现 |
| ------ | ---- |
| `400` | 请求了页面不显示的内容（例如已关闭的列表），可用率的范围超过 90 天或结束时间早于开始时间，或者 `ApiKey` 请求头无效、已过期或已禁用。 |
| `401` | 页面是私有的，而请求没有已登录的会话、该页面的密码或 `ApiKey` 请求头。格式正确但不属于任何状态页的 ID 也会得到 `401`。 |
| `402` | The `ApiKey` header belongs to a project whose plan does not include API keys. |
| `403` | 页面的 IP 允许列表中没有调用方的地址。 |
| `404` | ID 格式不正确、没有匹配的已验证自定义域名、页面已归档，或 `ApiKey` 请求头属于其他项目。事件都不在页面上的片段也会得到 `404`。 |
| `422` | The `ApiKey` header belongs to the page's project, but does not have permission to read this status page (or is excluded by label-scoped permissions or a block rule). |

## 读取状态页的其他方式

- **RSS。** 每个状态页都提供 `/rss`，这是其事件和片段、公告和维护事件的订阅源，每个条目的日期都与页面上的一致，其中的事件按页面的方式排列。参见[可嵌入徽章与 RSS 订阅源](/docs/status-pages/index#可嵌入徽章与-rss-订阅源)。
- **llms.txt。** 每个状态页都在 `/rss` 旁边提供 `/llms.txt`，它为 AI 代理指出 RSS 订阅源和概览 JSON 的位置。
- **MCP。** AI 代理可以通过 OneUptime 的 MCP 服务器 `https://oneuptime.com/mcp` 读取页面，无需 API 密钥，只要把页面 ID 或域名作为 `statusPageIdOrDomain` 传入。此功能默认开启；可在页面侧边菜单的 **高级 → 共享与报告**（在 **MCP** 标签页中） 中用 **启用 MCP 服务器** 关闭。参见 [MCP 服务器](/docs/ai/mcp-server)。
- **REST API。** 要创建或修改状态页、资源、订阅者和公告，请使用 API 密钥调用 [OneUptime API](/docs/api-reference/api-reference)。

## 后续步骤

:::cards
- [状态页概览](/docs/status-pages/index): 状态页显示什么，以及谁能看到它。
- [状态页资源与分组](/docs/status-pages/resources-and-groups): 这些端点返回的资源和分组。
- [每个受众一个状态页](/docs/status-pages/one-status-page-per-audience): 为什么一个页面列出的事件，另一个页面却不列出。
- [状态页品牌与域名](/docs/status-pages/branding-and-domains): 在你自己的域名上提供页面和这些端点。
:::
