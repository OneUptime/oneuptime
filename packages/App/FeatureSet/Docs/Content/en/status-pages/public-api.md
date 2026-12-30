# Public API

Every status page answers a small set of read-only JSON endpoints: its overview, a summary, uptime, incidents, episodes, maintenance events and announcements. They are the endpoints the status page itself loads, so they return exactly what a visitor sees, and a public page needs no API key. Use them to show your status in your own app, a chat bot or a wall display.

:::cards
- [Endpoints](#endpoints): One endpoint for each thing the page shows.
- [Read the overview](#read-the-overview): The whole page in one request, with curl, Node.js and Python.
- [Read the summary](#read-the-summary): Each resource's status, and what is under maintenance.
- [Uptime for a date range](#uptime-for-a-date-range): Uptime per resource and group, for up to 90 days.
- [Errors](#errors): What each status code means.
:::

## How a request is answered

Each request names the status page by its ID or by one of its custom domains. OneUptime finds the page, applies the same access rules a visitor meets, and answers with JSON.

```mermaid title="How a status page API request is answered"
flowchart TB
    R["Request with a status<br/>page ID or domain"] --> F{"Well-formed ID,<br/>or verified<br/>domain?"}
    F -->|"Yes"| A{"Page<br/>archived?"}
    F -->|"No"| E404["404: Status Page<br/>not found"]
    A -->|"No"| IP{"IP allowlist<br/>lets the<br/>caller in?"}
    A -->|"Yes"| E404
    IP -->|"Yes"| P{"Page is<br/>public?"}
    IP -->|"No"| E403["403: IP address<br/>blocked"]
    P -->|"No"| S{"Signed in, password,<br/>or API key?"}
    P -->|"Yes"| OK["200 with JSON"]
    S -->|"Yes"| OK
    S -->|"No"| E401["401: not<br/>authenticated"]
```

A private page answers a browser that has signed in to it or unlocked it with its password, or a server-side request carrying a project API key in the `ApiKey` header. See [Restricting who can see the page](/docs/status-pages/index#restricting-who-can-see-the-page).

An ID that is well formed but belongs to no status page goes down the same path as a private page, and is answered `401`. If a public page answers `401`, check the ID.

### Reading a private status page with an API key

Server-side integrations and backend proxies can read a private status page by sending a project API key in the `ApiKey` header. The key must belong to the status page's project and have permission to read status pages (such as **Status Page Viewer**, **Viewer**, **Project Member**, **Project Admin**, **Project Owner**, or **Read Project Status Page**), including any label-scoped allow or block rules on the key. See [OneUptime API Reference](/docs/api-reference/api-reference).

```bash
curl -H "ApiKey: $ONEUPTIME_API_KEY" \
  https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Keep your API key on the server and never embed a project API key in client-side browser code. Private status page responses always carry `Cache-Control: no-store`.

## Before you begin

- **The status page ID.** Open the page in the dashboard (**Status Pages → All Status Pages**, then the page). The **Status Page Details** card on its **Overview** shows the **Status Page ID**.
- **The base URL.** Every endpoint below is under `/status-page-api`:

| Where the page runs | Base URL |
| ------------------- | -------- |
| OneUptime Cloud | `https://oneuptime.com/status-page-api` |
| Self-hosted OneUptime | `https://<your-oneuptime-host>/status-page-api` |
| A custom domain of the page | `https://status.example.com/status-page-api` |

Wherever a path below says `{statusPageIdOrDomain}`, you can send the page's ID or one of its verified custom domains, such as `status.example.com`. The uptime endpoint takes the ID only, and answers a domain with `401`.

## Endpoints

| Endpoint | Methods | Returns |
| -------- | ------- | ------- |
| `/overview/{statusPageIdOrDomain}` | `GET`, `POST` | Everything the overview shows: the overall status, resources and groups, active incidents and episodes, scheduled maintenance, live announcements and the data behind the uptime bars. |
| `/summary/{statusPageIdOrDomain}` | `GET`, `POST` | The page in brief: its overall status, each resource's status and whether maintenance in progress affects it, the active incidents, and the maintenance in progress and to come. |
| `/uptime/{statusPageId}` | `POST` | Uptime percentages per resource and per group, for a date range. |
| `/incidents/{statusPageIdOrDomain}` | `GET`, `POST` | The incidents the page lists, with their public notes and state changes. |
| `/incidents/{statusPageIdOrDomain}/{incidentId}` | `GET`, `POST` | One incident. |
| `/episodes/{statusPageIdOrDomain}` | `GET`, `POST` | The incident episodes the page lists. |
| `/episodes/{statusPageIdOrDomain}/{episodeId}` | `GET`, `POST` | One episode. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}` | `GET`, `POST` | The maintenance events the page lists, with their public notes and state changes. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}` | `GET`, `POST` | One maintenance event. |
| `/announcements/{statusPageIdOrDomain}` | `GET`, `POST` | The announcements the page lists. |
| `/announcements/{statusPageIdOrDomain}/{announcementId}` | `GET`, `POST` | One announcement. |

The endpoints follow the page's own settings, in the **What your status page shows** card (see [Choosing what shows on the page](/docs/status-pages/index#choosing-what-shows-on-the-page)):

- A list that is switched off refuses its endpoint, for example `Incidents are not enabled on this status page.`
- Each list reaches back as far as its **Show the last … days** setting (14 by default). The incidents list also includes every incident that is not resolved yet, the episodes list every episode that is not resolved yet, and the scheduled maintenance list every event that is still to come or in progress.
- By its ID, an incident, episode, event or announcement is returned however old it is, so a link to an older one keeps working. One the page does not show at all, such as an incident on a monitor that is not on the page, comes back as an empty list, and so does an episode that is private or hidden from status pages. An episode none of whose incidents is on the page answers `404`.

**Which incidents a page returns.** The incidents endpoint returns the incidents on the page's monitors, less the ones limited to other status pages, and less every incident not limited to this page if the page only shows incidents scoped to it (see [One Status Page per Audience](/docs/status-pages/one-status-page-per-audience)). Which pages an incident is limited to is never part of the response.

**How a page lays its incidents out.** The overview and the incident and episode lists name the page's mode in `incidentListMode`: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly`, or `None` on the overview of a page that shows neither. While the page shows both incidents and episodes and **Show Related Incidents on Episodes** is on, each episode in `episodes` and `activeEpisodes` carries `incidents`: the incidents of it the page shows, newest first, each with its `_id`, `title`, `declaredAt`, `incidentSeverity`, `currentIncidentState` and `monitors`. When **Show Related Incidents on Episodes** is off, `incidents` is omitted (no individual incident titles are sent on the episode); while **Show Incidents Grouped by Episode** is on, each episode carries `incidentIds` instead so readers can still fold those incidents into the episode card. An incident read by its ID then carries `partOfEpisodes`: each episode it is part of, with its `_id` and `title`. Grouped by episode, with **Show Incidents Grouped by Episode** on, the page draws an episode as one card and leaves its incidents out of the incident cards, and an episode with none of them is left out of the lists; `incidents` and `activeIncidents` still hold every incident the page shows, so a reader that ignores episodes misses none. Wherever an incident or an episode names its `monitors`, they are only the page's own.

## Read the overview

The overview is one request for the whole page. It is the same data the status page draws, and it is at most 15 seconds old.

The uptime bars' days are UTC days unless you name a time zone: add `?timezone=Asia/Shanghai` to a `GET`, or send `{"timezone": "Asia/Shanghai"}` as the body of a `POST`, and `uptimeDailyAggregate` and `monitorGroupUptimeDailyAggregate` are cut into that zone's days, as the status page asks for each visitor's. A zone the server does not know is UTC, and both say which zone they were cut in, in their `timezone`. On a page with [service hours](/docs/status-pages/resources-and-groups#uptime-percentages-and-history-charts) they are always the days of the service hours' own time zone.

`monitorStatusTimelines` holds the status changes of the page's monitors over the uptime bars' window, newest first, at most 10,000 of them: on a page whose monitors flap, most of the response. The status page draws nothing from them and asks for the overview without them, and so can you: add `?monitorStatusTimelines=false` to a `GET`, or send `{"monitorStatusTimelines": false}` as the body of a `POST`. The bars and uptime percentages are read from `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate` and `monitorGroupMergedDowntime`, which the server measures from every status change.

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

The overall status is the worst current status of the monitors and monitor groups on the page, the one with the highest priority. Resources the page shows as **Not monitored**, listed in `notMonitoredResourceIds`, are left out of it. A monitor status looks like this:

```json
{
  "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
  "name": "Operational",
  "color": { "_type": "Color", "value": "#2ab57d" },
  "isOperationalState": true,
  "priority": 1
}
```

### What the overview returns

| Key | What it holds |
| --- | ------------- |
| `overallStatus` | The page's overall status, a monitor status as above. A page with nothing on it gets the project's lowest-priority status, and a page whose resources are all **Not monitored** gets `null`. |
| `statusPage` | The page's public settings: its title, description, branding and what it shows. On a page with [service hours](/docs/status-pages/resources-and-groups#uptime-percentages-and-history-charts), also `serviceHours` and `serviceHoursTimezone`, and `serviceHoursExceptHolidays` when holidays are left out. |
| `statusPageResources` | Each resource: its display name, description, group, monitor or monitor group, and display options. |
| `resourceGroups` | The groups, with `parentStatusPageGroupId` for nested groups. |
| `monitorStatuses` | Every monitor status of the project, from the lowest priority to the highest. |
| `monitorGroupCurrentStatuses`, `monitorsInGroup` | The current status of each monitor group on the page, and the monitors in it. |
| `notMonitoredResourceIds` | The IDs of the resources the page shows as **Not monitored**: a monitor whose monitoring is off, or a monitor group whose monitors all have it off. It lists the resources in `notMonitoredYetResourceIds` too. They decide no status, and such a group has no entry in `monitorGroupCurrentStatuses`. |
| `notMonitoredYetResourceIds` | The IDs of the resources the page shows as **Not monitored yet**: a monitor nothing has checked yet, still in the operational status every monitor starts in, or a monitor group none of whose monitors has been checked yet. |
| `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate`, `monitorGroupMergedDowntime`, `statusPageHistoryChartBarColorRules` | What the uptime bars are drawn from, and the page's bar color rules. On a page with service hours, each day says in `serviceSeconds` how many of its seconds they cover: `0` on a closed day. |
| `monitorStatusTimelines` | The status changes of the page's monitors over the uptime bars' window, newest first, at most 10,000. Left out when you ask for the overview without them. |
| `activeIncidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates` | The unresolved incidents the page shows, their public notes and state changes, and the project's incident states. |
| `timelineIncidents` | The incidents in the uptime bars' window, resolved ones included, for the bars' tooltips. |
| `timelineEpisodes` | On a page that shows episodes but not incidents — or a page that groups incidents by episode with **Show Related Incidents on Episodes** off — what the uptime bars' tooltips and day dialogs list in place of those grouped incidents: each episode behind an incident in the bars' window, with only the `declaredAt` and the page's `monitors` of each of its incidents the page would show on its own. Empty on every other page. |
| `activeEpisodes`, `episodePublicNotes`, `episodeStateTimelines` | The same for incident episodes. Each episode carries `monitors`, the page's monitors that its shown incidents are on, and while the page shows incidents too, `incidents` (or `incidentIds` when grouped with **Show Related Incidents on Episodes** off). |
| `incidentListMode` | How the page lays its incidents and episodes out: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly` or `None`. |
| `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates` | The maintenance events that are still to come or in progress, their public notes and state changes. |
| `timelineScheduledMaintenanceEvents` | The maintenance events in the uptime bars' window that have started, in progress or over, for the bars' tooltips and day dialogs: the ones the page shows that hold one of its monitors, each listing only the page's monitors. |
| `activeAnnouncements` | The announcements showing now: started, and not ended. |

## Read the summary

The summary is the overview cut down to what a monitoring tool asks of a page: each resource's status, and whether a maintenance event in progress affects it. It stays small however much history the page shows, and it is what another OneUptime's [External Status Page monitor](/docs/monitor/external-status-page-monitor#oneuptime-status-pages) reads. It comes from the same cache as the overview, after the same access rules.

```bash
curl https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

The response:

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

| Key | In the summary |
| --- | -------------- |
| `overallStatus` | The page's overall status, as its banner shows it: `name`, `color` and `isOperational`. `null` when every resource on the page is **Not monitored**. |
| `resources` | Each resource the page shows, in its order: its `name` on the page, its `groupName` with the groups above it, its `currentStatus`, `isMonitored`, and `isUnderMaintenance`. |
| `activeIncidents` | The unresolved incidents the page shows, each with the `affectedResourceIds` of the resources it affects. On a page that shows episodes but not incidents, its active episodes, which its overview lists as its active incidents. |
| `ongoingScheduledMaintenance`, `upcomingScheduledMaintenance` | The maintenance events in progress and still to come, each with its `affectedResourceIds`. |

A resource's `currentStatus` is `null` when the page does not show it, and when `isMonitored` is `false`: nothing checks the resource, because its monitor's monitoring is off or every monitor of its monitor group has it off, so the page shows it as **Not monitored**, or nothing has checked it yet, so the page shows it as **Not monitored yet**. `isUnderMaintenance` is `true` while an event in progress names one of the resource's monitors, or a monitor in its monitor group, whatever status those monitors are in.

## Uptime for a date range

`POST /uptime/{statusPageId}` returns the uptime of each resource and group on the page between two dates. Both dates are optional:

| Field | Default | Notes |
| ----- | ------- | ----- |
| `startDate` | 14 days ago | An ISO 8601 date and time. |
| `endDate` | Now | Must not be before `startDate`. The range can cover at most 90 days. |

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

The response:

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

| Key | What it holds |
| --- | ------------- |
| `statusPageResourceUptimes` | The resources in no group, the ones visitors see at the top of the page. |
| `groupUptimes` | One entry per group. A group's `uptimePercent` and `currentStatus` cover every resource beneath it, nested groups included; its `statusPageResourceUptimes` lists only the resources directly in it. Rebuild the tree with `parentStatusPageGroupId`. |
| `uptimePercent` | Rounded to the resource's or group's own precision. `null` when the resource or group does not show an uptime percentage. |
| `currentStatus` | `null` when the resource or group does not show its current status. |
| `isMonitored` | `false` when the page shows the resource as **Not monitored**, and for a group when every resource beneath it is. Its `currentStatus` is then `null`. |

Time counts as downtime when its monitor status is one of the page's **Counts as downtime** statuses. On a page with service hours only the time within them counts, and the answer names them with the same keys as the overview's `statusPage`.

## Incidents, episodes, maintenance and announcements

Each of these endpoints, the lists and the single items alike, answers `GET` as well as `POST`.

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

| Endpoint | Keys in the response |
| -------- | -------------------- |
| Incidents | `incidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Episodes | `episodes`, `episodePublicNotes`, `episodeStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Maintenance events | `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates`, `statusPageResources`, `monitorsInGroup` |
| Announcements | `announcements`, `statusPageResources`, `monitorsInGroup` |

A single-item request answers with the same keys, holding that one record.

## Errors

An error answers with a status code and a JSON body that says why:

```json
{ "error": "You can only get uptime for 90 days. Please select a date range within 90 days." }
```

| Status | When |
| ------ | ---- |
| `400` | The request asks for something the page does not show, such as a list that is switched off, the uptime range is longer than 90 days or ends before it starts, or the `ApiKey` header is invalid, expired, or disabled. |
| `401` | The page is private, and the request has no signed-in session, password, or `ApiKey` header for it. A well-formed ID that no status page has is answered `401` too. |
| `402` | The `ApiKey` header belongs to a project whose plan does not include API keys. |
| `403` | The page's IP allowlist does not include the caller's address. |
| `404` | The ID is not well formed, no verified custom domain matches, the page is archived, or the `ApiKey` header belongs to a different project. An episode none of whose incidents is on the page answers `404` too. |
| `422` | The `ApiKey` header belongs to the page's project, but does not have permission to read this status page (or is excluded by label-scoped permissions or a block rule). |

## Other ways to read a status page

- **RSS.** Every status page serves `/rss`, a feed of its incidents and episodes, announcements and maintenance events, each dated as the page dates it, its incidents laid out as the page lays them out. See [The embeddable badge and the RSS feed](/docs/status-pages/index#the-embeddable-badge-and-the-rss-feed).
- **llms.txt.** Next to `/rss`, every status page serves `/llms.txt`, which points AI agents at the RSS feed and the overview JSON.
- **MCP.** AI agents can read the page through OneUptime's MCP server at `https://oneuptime.com/mcp`, with no API key, by passing the page's ID or domain as `statusPageIdOrDomain`. It is on by default; turn it off with **Enable MCP Server** under **Advanced → Sharing & Reports** (on the **MCP** tab) in the page's side menu. See [MCP Server](/docs/ai/mcp-server).
- **The REST API.** To create or change status pages, resources, subscribers and announcements, use the [OneUptime API](/docs/api-reference/api-reference) with an API key.

## Next steps

:::cards
- [Status Pages Overview](/docs/status-pages/index): What a status page shows, and who can see it.
- [Status Page Resources & Groups](/docs/status-pages/resources-and-groups): The resources and groups these endpoints return.
- [One Status Page per Audience](/docs/status-pages/one-status-page-per-audience): Why one page lists an incident that another does not.
- [Status Page Branding & Domains](/docs/status-pages/branding-and-domains): Serve the page, and these endpoints, on your own domain.
:::
