# 公開 API

每個狀態頁都會回應一小組唯讀的 JSON 端點：它的概覽、狀態概要、運作率、事件、片段、維護事件與公告。這些正是狀態頁自己載入的端點，所以回傳的內容與訪客看到的完全相同，公開頁面也不需要 API 金鑰。可以用它們在你自己的應用程式、聊天機器人或牆上的顯示器中呈現狀態。

:::cards
- [端點](#端點): 頁面顯示的每類內容都有一個端點。
- [讀取概覽](#讀取概覽): 一個要求取得整個頁面，提供 curl、Node.js 與 Python 範例。
- [讀取狀態概要](#讀取狀態概要): 每個資源的狀態，以及哪些正在維護。
- [指定日期範圍的運作率](#指定日期範圍的運作率): 依資源與群組統計的運作率，最長 90 天。
- [錯誤](#錯誤): 每個狀態碼的意義。
:::

## 要求如何得到回應

每個要求都以 ID 或某個自訂網域指定狀態頁。OneUptime 會找到該頁面，套用與訪客相同的存取規則，然後以 JSON 回應。

```mermaid title="狀態頁 API 要求如何得到回應"
flowchart TB
    R["帶有狀態頁 ID<br/>或網域的要求"] --> F{"格式正確的 ID，<br/>或已驗證的網域？"}
    F -->|"是"| A{"頁面已封存？"}
    F -->|"否"| E404["404: Status Page<br/>not found"]
    A -->|"否"| IP{"IP 允許清單<br/>放行呼叫端？"}
    A -->|"是"| E404
    IP -->|"是"| P{"頁面是公開的？"}
    IP -->|"否"| E403["403：IP 位址<br/>已封鎖"]
    P -->|"否"| S{"已登入、密碼，<br/>或 API 金鑰？"}
    P -->|"是"| OK["200 與 JSON"]
    S -->|"是"| OK
    S -->|"否"| E401["401：未驗證"]
```

私人頁面會回應已登入該頁面或已用密碼解鎖它的瀏覽器，或是在 `ApiKey` 標頭中攜帶專案 API 金鑰的伺服器端要求。請參閱[限制誰能看到這個頁面](/docs/status-pages/index#限制誰能看到這個頁面)。

格式正確但不屬於任何狀態頁的 ID，會走與私人頁面相同的路徑，得到 `401`。如果公開頁面回應 `401`，請檢查 ID。

### Reading a private status page with an API key

Server-side integrations and backend proxies can read a private status page by sending a project API key in the `ApiKey` header. The key must belong to the status page's project and have permission to read status pages (such as **Status Page Viewer**, **Viewer**, **Project Member**, **Project Admin**, **Project Owner**, or **Read Project Status Page**), including any label-scoped allow or block rules on the key. See [OneUptime API Reference](/docs/api-reference/api-reference).

```bash
curl -H "ApiKey: $ONEUPTIME_API_KEY" \
  https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Keep your API key on the server and never embed a project API key in client-side browser code. Private status page responses always carry `Cache-Control: no-store`.

## 開始之前

- **狀態頁 ID。** 在儀表板中開啟該頁面（**狀態頁面 → 所有狀態頁面**，然後選擇該頁面）。其 **概覽** 上的 **狀態頁面詳細資料** 卡片會顯示 **狀態頁面 ID**。
- **基礎 URL。** 下方所有端點都位於 `/status-page-api` 之下：

| 頁面執行的位置 | 基礎 URL |
| ------------------- | -------- |
| OneUptime Cloud | `https://oneuptime.com/status-page-api` |
| 自行託管的 OneUptime | `https://<your-oneuptime-host>/status-page-api` |
| 頁面的自訂網域 | `https://status.example.com/status-page-api` |

下方路徑中寫著 `{statusPageIdOrDomain}` 的地方，可以傳入頁面 ID 或它的某個已驗證自訂網域，例如 `status.example.com`。運作率端點只接受 ID，對網域會傳回 `401`。

## 端點

| 端點 | 方法 | 回傳 |
| -------- | ------- | ------- |
| `/overview/{statusPageIdOrDomain}` | `GET`、`POST` | 概覽顯示的一切：整體狀態、資源與群組、進行中的事件與片段、排定維護、目前的公告，以及運作率長條背後的資料。 |
| `/summary/{statusPageIdOrDomain}` | `GET`, `POST` | 頁面的簡要情況：整體狀態、每個資源的狀態及其是否受進行中維護的影響、進行中的事件，以及進行中與即將到來的維護。 |
| `/uptime/{statusPageId}` | `POST` | 指定日期範圍內，每個資源與每個群組的運作率百分比。 |
| `/incidents/{statusPageIdOrDomain}` | `GET`、`POST` | 頁面列出的事件，以及它們的公開備註與狀態變化。 |
| `/incidents/{statusPageIdOrDomain}/{incidentId}` | `GET`, `POST` | 一個事件。 |
| `/episodes/{statusPageIdOrDomain}` | `GET`, `POST` | 頁面列出的事件片段。 |
| `/episodes/{statusPageIdOrDomain}/{episodeId}` | `GET`, `POST` | 一個片段。 |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}` | `GET`、`POST` | 頁面列出的維護事件，以及它們的公開備註與狀態變化。 |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}` | `GET`, `POST` | 一個維護事件。 |
| `/announcements/{statusPageIdOrDomain}` | `GET`、`POST` | 頁面列出的公告。 |
| `/announcements/{statusPageIdOrDomain}/{announcementId}` | `GET`, `POST` | 一則公告。 |

這些端點會遵循頁面自身的設定，也就是 **狀態頁面顯示的內容** 卡片中的設定（請參閱[決定頁面上顯示什麼](/docs/status-pages/index#決定頁面上顯示什麼)）：

- 已關閉的清單會拒絕對應的端點，例如回傳 `Incidents are not enabled on this status page.`
- 每個清單回溯的天數由它的 **顯示最近 … 天** 設定決定（預設 14）。事件清單還會包含所有尚未解決的事件，片段清單還會包含所有尚未解決的片段，排定維護清單還會包含所有即將開始或正在進行的事件。
- 以 ID 要求時，事件、片段、維護事件或公告無論多舊都會回傳，因此指向舊項目的連結仍然有效。頁面完全不顯示的項目（例如不在頁面上的監測器的事件）會回傳空清單，私人的或在狀態頁面上隱藏的片段也一樣。如果片段的事件都不在頁面上，則回傳 `404`。

**頁面回傳哪些事件。** 事件端點會回傳頁面上監測器的事件，扣除限定到其他狀態頁的事件；如果頁面只顯示限定到它自己的事件，還會扣除所有沒有限定到此頁面的事件（請參閱[每個受眾一個狀態頁](/docs/status-pages/one-status-page-per-audience)）。事件限定到哪些頁面，永遠不會出現在回應中。

**頁面如何排列其事件。** 概覽以及事件和片段清單用 `incidentListMode` 說明頁面的模式：`GroupedByEpisode`、`Separate`、`IncidentsOnly`、`EpisodesOnly`，或者在兩者都不顯示的頁面的概覽上為 `None`。當頁面同時顯示事件與片段，並且 **在片段上顯示相關事件** 開啟時，`episodes` 和 `activeEpisodes` 中的每個片段都帶有 `incidents`：頁面顯示的該片段的事件，最新的在前，每個都帶有 `_id`、`title`、`declaredAt`、`incidentSeverity`、`currentIncidentState` 和 `monitors`。此時以 ID 讀取的事件會帶有 `partOfEpisodes`：它所屬的每個片段，帶有 `_id` 和 `title`。依片段分組時（**依片段分組顯示事件** 開啟），頁面把片段繪製為一張卡片，並且不再為它的事件單獨繪製事件卡片，沒有任何這類事件的片段不會出現在清單中；`incidents` 和 `activeIncidents` 仍然包含頁面顯示的每個事件，所以忽略片段的讀取方不會漏掉任何事件。凡是事件或片段列出其 `monitors` 的地方，都只包含頁面自己的監測器。當 **在片段上顯示相關事件** 關閉時，會省略 `incidents`（片段上不會回傳單個事件的標題）；在 **依片段分組顯示事件** 開啟時，每個片段會改為攜帶 `incidentIds`，讓讀取方仍能將這些事件摺疊到片段卡片中。

## 讀取概覽

概覽就是取得整個頁面的一個要求。它與狀態頁繪製的資料相同，最多是 15 秒前的資料。

除非您指定時區，否則運作率長條的日期都是 UTC 日期：在 `GET` 中加上 `?timezone=Asia/Shanghai`，或將 `{"timezone": "Asia/Shanghai"}` 作為 `POST` 的要求本文送出，`uptimeDailyAggregate` 和 `monitorGroupUptimeDailyAggregate` 就會按該時區的日期劃分，就像狀態頁為每位訪客所要求的那樣。伺服器不認得的時區按 UTC 處理，兩者都會在各自的 `timezone` 中說明是按哪個時區劃分的。在設有 [服務時間](/docs/status-pages/resources-and-groups#正常運作時間百分比與歷史圖表) 的頁面上，始終是服務時間所在時區的日期。

`monitorStatusTimelines` 包含運作率長條時間範圍內頁面上監測器的狀態變化，最新的在前，最多 10,000 筆：在監測器狀態頻繁切換的頁面上，它占了回應的大部分。狀態頁不會用它繪製任何內容，並會要求不含它的概覽，您也可以這樣做：在 `GET` 中加上 `?monitorStatusTimelines=false`，或將 `{"monitorStatusTimelines": false}` 作為 `POST` 的要求本文送出。運作率長條和運作率百分比讀取自 `uptimeDailyAggregate`、`monitorGroupUptimeDailyAggregate` 和 `monitorGroupMergedDowntime`，它們由伺服器根據每一次狀態變化測得。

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

整體狀態是頁面上監測器與監測器群組目前狀態中最差的那一個，也就是優先順序最高的那一個。頁面顯示為 **未監控** 的資源（列在 `notMonitoredResourceIds` 中）不計入其中。一個監測器狀態如下所示：

```json
{
  "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
  "name": "Operational",
  "color": { "_type": "Color", "value": "#2ab57d" },
  "isOperationalState": true,
  "priority": 1
}
```

### 概覽回傳的內容

| 鍵 | 內容 |
| --- | ------------- |
| `overallStatus` | 頁面的整體狀態，也就是上面那樣的監測器狀態；頁面上什麼都沒有時，是專案中優先順序最低的狀態；頁面上所有資源都是 **未監控** 時，為 `null`。 |
| `statusPage` | 頁面的公開設定：標題、說明、品牌，以及顯示的內容。在設有 [服務時間](/docs/status-pages/resources-and-groups#正常運作時間百分比與歷史圖表) 的頁面上，還有 `serviceHours` 和 `serviceHoursTimezone`，排除假日時還有 `serviceHoursExceptHolidays`。 |
| `statusPageResources` | 每個資源：顯示名稱、說明、群組、監測器或監測器群組，以及顯示選項。 |
| `resourceGroups` | 群組；巢狀群組帶有 `parentStatusPageGroupId`。 |
| `monitorStatuses` | 專案的所有監測器狀態，依優先順序由低到高排列。 |
| `monitorGroupCurrentStatuses`、`monitorsInGroup` | 頁面上每個監測器群組的目前狀態，以及其中的監測器。 |
| `notMonitoredResourceIds` | 頁面顯示為 **未監控** 的資源的 ID：監測已關閉的監測器，或所有監測器的監測都已關閉的監測器群組。`notMonitoredYetResourceIds` 中的資源也列在這裡。它們不決定任何狀態，這樣的群組在 `monitorGroupCurrentStatuses` 中沒有項目。 |
| `notMonitoredYetResourceIds` | 頁面顯示為 **尚未監控** 的資源的 ID：尚未被檢查過、仍處於每個監測器開始時的正常運作狀態的監測器，或其中沒有任何監測器被檢查過的監測器群組。 |
| `uptimeDailyAggregate`、`monitorGroupUptimeDailyAggregate`、`monitorGroupMergedDowntime`、`statusPageHistoryChartBarColorRules` | 繪製運作率長條所用的資料，以及頁面的長條顏色規則。在設有服務時間的頁面上，每一天用 `serviceSeconds` 說明當天有多少秒屬於服務時間：休息日為 `0`。 |
| `monitorStatusTimelines` | 運作率長條時間範圍內頁面上監測器的狀態變化，最新的在前，最多 10,000 筆。要求不含它的概覽時不會回傳。 |
| `activeIncidents`、`incidentPublicNotes`、`incidentStateTimelines`、`incidentStates` | 頁面顯示的未解決事件、它們的公開備註與狀態變化，以及專案的事件狀態。 |
| `timelineIncidents` | 運作率長條時間範圍內的事件（包括已解決的），用於長條的提示說明。 |
| `timelineEpisodes` | 在顯示片段但不顯示事件的頁面上，或在關閉 **在片段上顯示相關事件** 並依片段分組顯示事件的頁面上，運作率長條的提示說明與每天的對話框改為列出的內容：運作率長條時間範圍內每個事件背後的片段，對於頁面本來就會單獨顯示的它的每個事件，只帶有 `declaredAt` 和頁面的 `monitors`。在其他所有頁面上為空。 |
| `activeEpisodes`、`episodePublicNotes`、`episodeStateTimelines` | 事件片段的相同內容。每個片段都帶有 `monitors`，即它所顯示的事件所在的頁面監測器；當頁面也顯示事件時，還帶有 `incidents`（在關閉 **在片段上顯示相關事件** 的分組模式下為 `incidentIds`）。 |
| `incidentListMode` | 頁面如何排列其事件與片段：`GroupedByEpisode`、`Separate`、`IncidentsOnly`、`EpisodesOnly` 或 `None`。 |
| `scheduledMaintenanceEvents`、`scheduledMaintenanceEventsPublicNotes`、`scheduledMaintenanceStateTimelines`、`scheduledMaintenanceStates` | 即將開始或正在進行的維護事件，以及它們的公開備註與狀態變化。 |
| `timelineScheduledMaintenanceEvents` | 運作率長條時間範圍內已經開始的維護事件（進行中或已結束），用於長條的提示說明與每天的對話框：僅限頁面顯示、且包含頁面某個監測器的事件，每個事件只列出頁面的監測器。 |
| `activeAnnouncements` | 目前顯示中的公告：已經開始且尚未結束。 |

## 讀取狀態概要

狀態概要是概覽的精簡版，只保留監控工具向頁面詢問的內容：每個資源的狀態，以及進行中的維護事件是否影響它。無論頁面顯示多少歷史記錄，它都保持很小，另一個 OneUptime 的 [外部狀態頁監測器](/docs/monitor/external-status-page-monitor#oneuptime-狀態頁面) 讀取的正是它。它與概覽來自同一個快取，並經過同樣的存取規則。

```bash
curl https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

回應：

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

| 鍵 | 狀態概要中的內容 |
| --- | -------------- |
| `overallStatus` | 頁面的整體狀態，與其橫幅顯示的一致：`name`、`color` 與 `isOperational`。頁面上所有資源都是 **未監控** 時為 `null`。 |
| `resources` | 頁面顯示的每個資源，依頁面順序：它在頁面上的 `name`、包含上層群組的 `groupName`、它的 `currentStatus`、`isMonitored`，以及 `isUnderMaintenance`。 |
| `activeIncidents` | 頁面顯示的未解決事件，每個都帶有它所影響資源的 `affectedResourceIds`。在顯示片段但不顯示事件的頁面上，則是它的進行中片段，也就是其概覽作為進行中事件列出的片段。 |
| `ongoingScheduledMaintenance`, `upcomingScheduledMaintenance` | 進行中與即將到來的維護事件，每個都帶有它的 `affectedResourceIds`。 |

頁面不顯示資源的狀態時，以及 `isMonitored` 為 `false` 時，該資源的 `currentStatus` 為 `null`：後者表示沒有任何東西檢查該資源，因為其監測器的監測已關閉，或其監測器群組中每個監測器的監測都已關閉，所以頁面將其顯示為 **未監控**；或者還沒有任何東西檢查過該資源，所以頁面將其顯示為 **尚未監控**。只要進行中的事件指定了該資源的某個監測器，或其監測器群組中的某個監測器，無論這些監測器處於什麼狀態，`isUnderMaintenance` 都為 `true`。

## 指定日期範圍的運作率

`POST /uptime/{statusPageId}` 會回傳頁面上每個資源與群組在兩個日期之間的運作率。兩個日期都是選用的：

| 欄位 | 預設值 | 說明 |
| ----- | ------- | ----- |
| `startDate` | 14 天前 | ISO 8601 格式的日期與時間。 |
| `endDate` | 現在 | 不能早於 `startDate`。範圍最長 90 天。 |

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

回應：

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

| 鍵 | 內容 |
| --- | ------------- |
| `statusPageResourceUptimes` | 不屬於任何群組的資源，也就是訪客在頁面頂端看到的那些。 |
| `groupUptimes` | 每個群組一項。群組的 `uptimePercent` 與 `currentStatus` 涵蓋它底下的所有資源，包括巢狀群組；它的 `statusPageResourceUptimes` 只列出直接位於該群組中的資源。請用 `parentStatusPageGroupId` 重建樹狀結構。 |
| `uptimePercent` | 依資源或群組自身的精確度捨入。資源或群組不顯示運作率百分比時為 `null`。 |
| `currentStatus` | 資源或群組不顯示目前狀態時為 `null`。 |
| `isMonitored` | 頁面將資源顯示為 **未監控** 時為 `false`；對群組而言，其下每個資源都如此時也是。此時其 `currentStatus` 為 `null`。 |

當一段時間的監測器狀態屬於頁面的 **計為停機時間** 狀態之一時，這段時間會計為停機。在設有服務時間的頁面上，只計入服務時間內的時間，回應用與概覽中 `statusPage` 相同的鍵說明這些時間。

## 事件、片段、維護與公告

這些端點，無論是清單還是單一項目，除了 `POST` 也都回應 `GET`。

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

| 端點 | 回應中的鍵 |
| -------- | -------------------- |
| 事件 | `incidents`、`incidentPublicNotes`、`incidentStateTimelines`、`incidentStates`、`statusPageResources`、`monitorsInGroup`、`incidentListMode` |
| 片段 | `episodes`、`episodePublicNotes`、`episodeStateTimelines`、`incidentStates`、`statusPageResources`、`monitorsInGroup`、`incidentListMode` |
| 維護事件 | `scheduledMaintenanceEvents`、`scheduledMaintenanceEventsPublicNotes`、`scheduledMaintenanceStateTimelines`、`scheduledMaintenanceStates`、`statusPageResources`、`monitorsInGroup` |
| 公告 | `announcements`、`statusPageResources`、`monitorsInGroup` |

單一項目的要求會以相同的鍵回應，其中只包含那一筆記錄。

## 錯誤

發生錯誤時會回傳一個狀態碼，以及說明原因的 JSON 內文：

```json
{ "error": "You can only get uptime for 90 days. Please select a date range within 90 days." }
```

| 狀態 | 何時出現 |
| ------ | ---- |
| `400` | 要求了頁面不顯示的內容（例如已關閉的清單），運作率範圍超過 90 天或結束時間早於開始時間，或者 `ApiKey` 標頭無效、已過期或已停用。 |
| `401` | 頁面是私人的，而要求沒有已登入的工作階段、該頁面的密碼或 `ApiKey` 標頭。格式正確但不屬於任何狀態頁的 ID 也會得到 `401`。 |
| `402` | The `ApiKey` header belongs to a project whose plan does not include API keys. |
| `403` | 頁面的 IP 允許清單中沒有呼叫端的位址。 |
| `404` | ID 格式不正確、沒有相符的已驗證自訂網域、頁面已封存，或 `ApiKey` 標頭屬於其他專案。事件都不在頁面上的片段也會得到 `404`。 |
| `422` | The `ApiKey` header belongs to the page's project, but does not have permission to read this status page (or is excluded by label-scoped permissions or a block rule). |

## 讀取狀態頁的其他方式

- **RSS。** 每個狀態頁都提供 `/rss`，這是其事件與片段、公告與維護事件的訂閱來源，每個項目的日期都與頁面上的一致，其中的事件依頁面的方式排列。請參閱[可嵌入的徽章與 RSS 訂閱來源](/docs/status-pages/index#可嵌入的徽章與-rss-訂閱來源)。
- **llms.txt。** 每個狀態頁都在 `/rss` 旁邊提供 `/llms.txt`，它會為 AI 代理指出 RSS 訂閱來源與概覽 JSON 的位置。
- **MCP。** AI 代理可以透過 OneUptime 的 MCP 伺服器 `https://oneuptime.com/mcp` 讀取頁面，不需要 API 金鑰，只要把頁面 ID 或網域當作 `statusPageIdOrDomain` 傳入。此功能預設開啟；可在頁面側邊選單的 **進階 → 分享與報告**（在 **MCP** 分頁中） 中以 **啟用 MCP 伺服器** 關閉。請參閱 [MCP 伺服器](/docs/ai/mcp-server)。
- **REST API。** 若要建立或變更狀態頁、資源、訂閱者與公告，請使用 API 金鑰呼叫 [OneUptime API](/docs/api-reference/api-reference)。

## 後續步驟

:::cards
- [狀態頁概觀](/docs/status-pages/index): 狀態頁顯示什麼，以及誰能看到它。
- [狀態頁資源與群組](/docs/status-pages/resources-and-groups): 這些端點回傳的資源與群組。
- [每個受眾一個狀態頁](/docs/status-pages/one-status-page-per-audience): 為什麼一個頁面列出的事件，另一個頁面卻沒有列出。
- [狀態頁品牌與網域](/docs/status-pages/branding-and-domains): 在你自己的網域上提供頁面與這些端點。
:::
