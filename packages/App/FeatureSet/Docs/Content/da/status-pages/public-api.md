# Offentlig API

Hver statusside svarer på et lille sæt JSON-endpoints, der kun læser: dens oversigt, et resumé, oppetid, hændelser, episoder, vedligeholdelseshændelser og meddelelser. Det er de endpoints, statussiden selv indlæser, så de returnerer præcis det, en besøgende ser, og en offentlig side kræver ingen API-nøgle. Brug dem til at vise din status i din egen app, en chatbot eller på en vægskærm.

:::cards
- [Endpoints](#endpoints): Ét endpoint for hver ting, siden viser.
- [Læs oversigten](#læs-oversigten): Hele siden i én request, med curl, Node.js og Python.
- [Læs resuméet](#læs-resuméet): Hver ressources status, og hvad der er under vedligeholdelse.
- [Oppetid for et datointerval](#oppetid-for-et-datointerval): Oppetid pr. ressource og gruppe, for op til 90 dage.
- [Fejl](#fejl): Hvad hver statuskode betyder.
:::

## Sådan besvares en request

Hver request angiver statussiden ved dens ID eller ved et af dens brugerdefinerede domæner. OneUptime finder siden, anvender de samme adgangsregler, som en besøgende møder, og svarer med JSON.

```mermaid title="Sådan besvares en request til en statussides API"
flowchart TB
    R["Request med en<br/>statussides ID<br/>eller domæne"] --> F{"Velformet ID<br/>eller verificeret<br/>domæne?"}
    F -->|"Ja"| A{"Er siden<br/>arkiveret?"}
    F -->|"Nej"| E404["404: Status Page<br/>not found"]
    A -->|"Nej"| IP{"Lukker<br/>IP-tilladelseslisten<br/>kalderen ind?"}
    A -->|"Ja"| E404
    IP -->|"Ja"| P{"Er siden<br/>offentlig?"}
    IP -->|"Nej"| E403["403: IP-adresse<br/>blokeret"]
    P -->|"Nej"| S{"Logget ind, adgangskode,<br/>eller API-nøgle?"}
    P -->|"Ja"| OK["200 med JSON"]
    S -->|"Ja"| OK
    S -->|"Nej"| E401["401: ikke<br/>godkendt"]
```

En privat side svarer en browser, der er logget ind på den eller har låst den op med dens adgangskode, eller et server-side request med en projekt-API-nøgle i `ApiKey`-headeren. Se [At begrænse hvem der må se siden](/docs/status-pages/index#at-begrænse-hvem-der-må-se-siden).

Et velformet ID, som ingen statusside har, går samme vej som en privat side og besvares med `401`. Svarer en offentlig side med `401`, så tjek ID'et.

### Læs en privat statusside med en API-nøgle

Integrationer på serversiden og backend-proxyer kan læse en privat statusside ved at sende en projekt-API-nøgle i `ApiKey`-headeren. Nøglen skal tilhøre statussidens projekt og have tilladelse til at læse statussider (for eksempel med **Statussideseer**, **Seer**, **Projektmedlem**, **Projektadministrator**, **Projektejer** eller **Read Project Status Page**). Regler på nøglen, der tillader eller blokerer efter etiket, gælder også. Se [OneUptime API-reference](/docs/api-reference/api-reference).

```bash
curl -H "ApiKey: $ONEUPTIME_API_KEY" \
  https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Behold din API-nøgle på serveren, og læg aldrig en projekt-API-nøgle i kode, der kører i browseren. Svar fra en privat statusside har altid `Cache-Control: no-store`.

## Før du begynder

- **Statussidens ID.** Åbn siden i dashboardet (**Statussider → Alle statussider**, derefter siden). Kortet **Statussidedetaljer** på dens **Oversigt** viser **Statusside-ID**.
- **Basis-URL'en.** Alle endpoints nedenfor ligger under `/status-page-api`:

| Hvor siden kører | Basis-URL |
| ------------------- | -------- |
| OneUptime Cloud | `https://oneuptime.com/status-page-api` |
| Selvhostet OneUptime | `https://<your-oneuptime-host>/status-page-api` |
| Et brugerdefineret domæne for siden | `https://status.example.com/status-page-api` |

Hvor en sti nedenfor siger `{statusPageIdOrDomain}`, kan du sende sidens ID eller et af dens verificerede brugerdefinerede domæner, f.eks. `status.example.com`. Oppetids-endpointet tager kun ID'et og svarer på et domæne med `401`.

## Endpoints

| Endpoint | Metoder | Returnerer |
| -------- | ------- | ------- |
| `/overview/{statusPageIdOrDomain}` | `GET`, `POST` | Alt, hvad oversigten viser: den samlede status, ressourcer og grupper, aktive hændelser og episoder, planlagt vedligeholdelse, aktuelle meddelelser og dataene bag oppetidsbjælkerne. |
| `/summary/{statusPageIdOrDomain}` | `GET`, `POST` | Siden i korte træk: dens samlede status, hver ressources status og om igangværende vedligeholdelse berører den, de aktive hændelser, og den igangværende og kommende vedligeholdelse. |
| `/uptime/{statusPageId}` | `POST` | Oppetidsprocenter pr. ressource og pr. gruppe for et datointerval. |
| `/incidents/{statusPageIdOrDomain}` | `GET`, `POST` | De hændelser, siden viser, med deres offentlige noter og tilstandsskift. |
| `/incidents/{statusPageIdOrDomain}/{incidentId}` | `GET`, `POST` | Én hændelse. |
| `/episodes/{statusPageIdOrDomain}` | `GET`, `POST` | De hændelsesepisoder, siden viser. |
| `/episodes/{statusPageIdOrDomain}/{episodeId}` | `GET`, `POST` | Én episode. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}` | `GET`, `POST` | De vedligeholdelseshændelser, siden viser, med deres offentlige noter og tilstandsskift. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}` | `GET`, `POST` | Én vedligeholdelseshændelse. |
| `/announcements/{statusPageIdOrDomain}` | `GET`, `POST` | De meddelelser, siden viser. |
| `/announcements/{statusPageIdOrDomain}/{announcementId}` | `GET`, `POST` | Én meddelelse. |

Endpointene følger sidens egne indstillinger i kortet **Hvad din statusside viser** (se [At vælge hvad der vises på siden](/docs/status-pages/index#at-vælge-hvad-der-vises-på-siden)):

- En liste, der er slået fra, afviser sit endpoint, for eksempel med `Incidents are not enabled on this status page.`
- Hver liste rækker så langt tilbage som sin indstilling **Vis de seneste … dage** (som standard 14). Hændelseslisten omfatter desuden alle hændelser, der endnu ikke er løst, episodelisten alle episoder, der endnu ikke er løst, og listen over planlagt vedligeholdelse alle begivenheder, der endnu ikke er begyndt eller er i gang.
- Ved sit ID returneres en hændelse, episode, begivenhed eller meddelelse, uanset hvor gammel den er, så et link til en ældre bliver ved med at virke. En, som siden slet ikke viser, for eksempel en hændelse på en monitor, der ikke er på siden, kommer tilbage som en tom liste, og det gør en episode, der er privat eller skjult på statussider, også. En episode, hvis hændelser slet ikke er på siden, besvares med `404`.

**Hvilke hændelser en side returnerer.** Hændelses-endpointet returnerer hændelserne på sidens monitorer, minus dem, der er begrænset til andre statussider, og minus alle hændelser, der ikke er begrænset til denne side, hvis siden kun viser hændelser, der er begrænset til den (se [Én statusside pr. målgruppe](/docs/status-pages/one-status-page-per-audience)). Hvilke sider en hændelse er begrænset til, er aldrig en del af svaret.

**Hvordan en side organiserer sine hændelser.** Oversigten og listerne over hændelser og episoder angiver sidens visningsmåde i `incidentListMode`: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly`, eller `None` i oversigten for en side, der hverken viser hændelser eller episoder. Så længe siden viser både hændelser og episoder, og **Vis relaterede hændelser på episoder** er slået til, har hver episode i `episodes` og `activeEpisodes` også `incidents`: de af dens hændelser, som siden viser, nyeste først, hver med sit `_id`, `title`, `declaredAt`, `incidentSeverity`, `currentIncidentState` og `monitors`. En hændelse, der hentes ved sit ID, har så `partOfEpisodes`: hver episode, den er en del af, med dens `_id` og `title`. Når siden grupperer efter episode, med **Vis hændelser grupperet efter episode** slået til, tegner siden en episode som ét kort og udelader dens hændelser fra hændelseskortene, og en episode uden nogen af de hændelser, siden viser, udelades af listerne; `incidents` og `activeIncidents` indeholder stadig alle hændelser, siden viser, så en læser, der ignorerer episoder, ikke går glip af nogen. Overalt hvor en hændelse eller en episode angiver `monitors`, er det kun sidens egne. Når **Vis relaterede hændelser på episoder** er slået fra, udelades `incidents` (ingen individuelle hændelsestitler sendes på episoden); mens **Vis hændelser grupperet efter episode** er slået til, bærer hver episode i stedet `incidentIds`, så læsere stadig kan folde disse hændelser ind i episodekortet.

## Læs oversigten

Oversigten er én request for hele siden. Det er de samme data, som statussiden tegner, og de er højst 15 sekunder gamle.

Oppetidsbjælkernes dage er UTC-dage, medmindre du angiver en tidszone: tilføj `?timezone=Asia/Shanghai` til en `GET`, eller send `{"timezone": "Asia/Shanghai"}` som body i en `POST`, så deles `uptimeDailyAggregate` og `monitorGroupUptimeDailyAggregate` op i den zones dage, sådan som statussiden beder om for hver besøgende. En zone, serveren ikke kender, er UTC, og begge fortæller i deres `timezone`, hvilken zone de blev delt op i. På en side med [servicetid](/docs/status-pages/resources-and-groups#oppetidsprocenter-og-historikdiagrammer) er det altid dagene i servicetidens tidszone.

`monitorStatusTimelines` indeholder statusændringerne for sidens monitorer i oppetidsbjælkernes periode, de nyeste først, højst 10.000: på en side, hvis monitorer blafrer, størstedelen af svaret. Statussiden tegner intet ud fra dem og beder om oversigten uden dem, og det kan du også: tilføj `?monitorStatusTimelines=false` til en `GET`, eller send `{"monitorStatusTimelines": false}` som body i en `POST`. Bjælkerne og oppetidsprocenterne læses fra `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate` og `monitorGroupMergedDowntime`, som serveren måler ud fra hver statusændring.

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

Den samlede status er den værste aktuelle status blandt sidens monitorer og monitorgrupper, den med den højeste prioritet. Ressourcer, som siden viser som **Ikke overvåget**, angivet i `notMonitoredResourceIds`, udelades. En monitorstatus ser sådan ud:

```json
{
  "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
  "name": "Operational",
  "color": { "_type": "Color", "value": "#2ab57d" },
  "isOperationalState": true,
  "priority": 1
}
```

### Hvad oversigten returnerer

| Nøgle | Hvad den indeholder |
| --- | ------------- |
| `overallStatus` | Sidens samlede status, en monitorstatus som ovenfor. En side uden noget på får projektets status med den laveste prioritet, og en side, hvis ressourcer alle er **Ikke overvåget**, får `null`. |
| `statusPage` | Sidens offentlige indstillinger: titel, beskrivelse, branding og hvad den viser. På en side med [servicetid](/docs/status-pages/resources-and-groups#oppetidsprocenter-og-historikdiagrammer) også `serviceHours` og `serviceHoursTimezone`, og `serviceHoursExceptHolidays` når helligdage er udeladt. |
| `statusPageResources` | Hver ressource: visningsnavn, beskrivelse, gruppe, monitor eller monitorgruppe og visningsindstillinger. |
| `resourceGroups` | Grupperne, med `parentStatusPageGroupId` for indlejrede grupper. |
| `monitorStatuses` | Alle projektets monitorstatusser, fra den laveste prioritet til den højeste. |
| `monitorGroupCurrentStatuses`, `monitorsInGroup` | Den aktuelle status for hver monitorgruppe på siden og monitorerne i den. |
| `notMonitoredResourceIds` | ID'erne for de ressourcer, siden viser som **Ikke overvåget**: en monitor med overvågning slået fra, eller en monitorgruppe, hvor alle monitorer har den slået fra. Den lister også ressourcerne i `notMonitoredYetResourceIds`. De afgør ingen status, og sådan en gruppe har ingen post i `monitorGroupCurrentStatuses`. |
| `notMonitoredYetResourceIds` | ID'erne for de ressourcer, siden viser som **Ikke overvåget endnu**: en monitor, som intet har tjekket endnu, stadig med den status i drift, som hver monitor starter med, eller en monitorgruppe, hvor ingen af monitorerne er blevet tjekket endnu. |
| `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate`, `monitorGroupMergedDowntime`, `statusPageHistoryChartBarColorRules` | Det, oppetidsbjælkerne tegnes ud fra, og sidens farveregler for bjælkerne. På en side med servicetid siger hver dag i `serviceSeconds`, hvor mange af dens sekunder servicetiden dækker: `0` på en lukket dag. |
| `monitorStatusTimelines` | Statusændringerne for sidens monitorer i oppetidsbjælkernes periode, de nyeste først, højst 10.000. Udelades, når du beder om oversigten uden dem. |
| `activeIncidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates` | De uløste hændelser, siden viser, deres offentlige noter og tilstandsskift samt projektets hændelsestilstande. |
| `timelineIncidents` | Hændelserne i oppetidsbjælkernes tidsvindue, løste hændelser medregnet, til bjælkernes værktøjstip. |
| `timelineEpisodes` | På en side, der viser episoder, men ikke hændelser — eller på en side, der grupperer hændelser efter episode med **Vis relaterede hændelser på episoder** slået fra — det, som bjælkernes værktøjstip og hver dags dialog viser i stedet for disse grupperede hændelser: hver episode bag en hændelse i oppetidsbjælkernes tidsvindue, med kun `declaredAt` og sidens `monitors` for hver af dens hændelser, som siden ville vise uafhængigt af episoden. Tom på alle andre sider. |
| `activeEpisodes`, `episodePublicNotes`, `episodeStateTimelines` | Det samme for hændelsesepisoder. Hver episode har `monitors`, de af sidens monitorer, som dens viste hændelser er på, og, så længe siden også viser hændelser, `incidents` (eller `incidentIds`, når hændelser er grupperet med **Vis relaterede hændelser på episoder** slået fra). |
| `incidentListMode` | Hvordan siden organiserer sine hændelser og episoder: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly` eller `None`. |
| `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates` | De vedligeholdelseshændelser, der endnu ikke er begyndt eller er i gang, deres offentlige noter og tilstandsskift. |
| `timelineScheduledMaintenanceEvents` | De vedligeholdelseshændelser i oppetidsbjælkernes tidsvindue, der er begyndt, hvad enten de er i gang eller overstået, til bjælkernes værktøjstip og hver dags dialog: kun dem, siden viser, og som omfatter en af dens monitorer, hver kun med sidens monitorer. |
| `activeAnnouncements` | De meddelelser, der vises nu: startet og ikke afsluttet. |

## Læs resuméet

Resuméet er oversigten skåret ned til det, et overvågningsværktøj spørger en side om: hver ressources status, og om en igangværende vedligeholdelseshændelse berører den. Det forbliver lille, uanset hvor meget historik siden viser, og det er det, en anden OneUptimes [monitor for eksterne statussider](/docs/monitor/external-status-page-monitor#oneuptime-statussider) læser. Det kommer fra samme cache som oversigten, efter de samme adgangsregler.

```bash
curl https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Svaret:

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

| Nøgle | I resuméet |
| --- | -------------- |
| `overallStatus` | Sidens samlede status, som dens banner viser den: `name`, `color` og `isOperational`. `null`, når hver ressource på siden er **Ikke overvåget**. |
| `resources` | Hver ressource, siden viser, i dens rækkefølge: dens `name` på siden, dens `groupName` med grupperne over den, dens `currentStatus`, `isMonitored` og `isUnderMaintenance`. |
| `activeIncidents` | De uløste hændelser, siden viser, hver med `affectedResourceIds` for de ressourcer, den berører. På en side, der viser episoder, men ikke hændelser, er det dens aktive episoder, som dens oversigt viser som dens aktive hændelser. |
| `ongoingScheduledMaintenance`, `upcomingScheduledMaintenance` | De vedligeholdelseshændelser, der er i gang eller kommer, hver med sine `affectedResourceIds`. |

En ressources `currentStatus` er `null`, når siden ikke viser den, og når `isMonitored` er `false`: intet tjekker ressourcen, fordi dens monitors overvågning er slået fra, eller fordi alle monitorer i dens monitorgruppe har den slået fra, så siden viser den som **Ikke overvåget**, eller intet har tjekket den endnu, så siden viser den som **Ikke overvåget endnu**. `isUnderMaintenance` er `true`, mens en igangværende begivenhed nævner en af ressourcens monitorer eller en monitor i dens monitorgruppe, uanset hvilken status de monitorer har.

## Oppetid for et datointerval

`POST /uptime/{statusPageId}` returnerer oppetiden for hver ressource og gruppe på siden mellem to datoer. Begge datoer er valgfrie:

| Felt | Standard | Bemærkninger |
| ----- | ------- | ----- |
| `startDate` | For 14 dage siden | En dato og et klokkeslæt efter ISO 8601. |
| `endDate` | Nu | Må ikke ligge før `startDate`. Intervallet må højst dække 90 dage. |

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

Svaret:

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

| Nøgle | Hvad den indeholder |
| --- | ------------- |
| `statusPageResourceUptimes` | Ressourcerne uden for enhver gruppe, dem besøgende ser øverst på siden. |
| `groupUptimes` | Én post pr. gruppe. En gruppes `uptimePercent` og `currentStatus` dækker alle ressourcer under den, indlejrede grupper medregnet; dens `statusPageResourceUptimes` viser kun de ressourcer, der ligger direkte i den. Genopbyg træet med `parentStatusPageGroupId`. |
| `uptimePercent` | Afrundet til ressourcens eller gruppens egen præcision. `null`, når ressourcen eller gruppen ikke viser en oppetidsprocent. |
| `currentStatus` | `null`, når ressourcen eller gruppen ikke viser sin aktuelle status. |
| `isMonitored` | `false`, når siden viser ressourcen som **Ikke overvåget**, og for en gruppe, når hver ressource under den er det. Dens `currentStatus` er så `null`. |

Tid tæller som nedetid, når dens monitorstatus er en af sidens statusser under **Tæller som nedetid**. På en side med servicetid tæller kun tiden i den, og svaret angiver den med de samme nøgler som oversigtens `statusPage`.

## Hændelser, episoder, vedligeholdelse og meddelelser

Hvert af disse endpoints, både listerne og de enkelte elementer, svarer på `GET` såvel som `POST`.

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

| Endpoint | Nøgler i svaret |
| -------- | -------------------- |
| Hændelser | `incidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Episoder | `episodes`, `episodePublicNotes`, `episodeStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Vedligeholdelseshændelser | `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates`, `statusPageResources`, `monitorsInGroup` |
| Meddelelser | `announcements`, `statusPageResources`, `monitorsInGroup` |

En request efter ét element svarer med de samme nøgler, som rummer den ene post.

## Fejl

En fejl svarer med en statuskode og JSON-indhold, der fortæller hvorfor:

```json
{ "error": "You can only get uptime for 90 days. Please select a date range within 90 days." }
```

| Status | Hvornår |
| ------ | ---- |
| `400` | Requesten beder om noget, siden ikke viser, for eksempel en liste, der er slået fra, oppetidsintervallet er længere end 90 dage eller slutter, før det begynder, eller `ApiKey`-headeren er ugyldig, udløbet eller deaktiveret. |
| `401` | Siden er privat, og requesten har hverken en logget-ind-session, en adgangskode eller en `ApiKey`-header til den. Et velformet ID, som ingen statusside har, besvares også med `401`. |
| `402` | `ApiKey`-headeren tilhører et projekt, hvis plan ikke omfatter API-nøgler. |
| `403` | Sidens IP-tilladelsesliste indeholder ikke kalderens adresse. |
| `404` | ID'et er ikke velformet, intet verificeret brugerdefineret domæne passer, siden er arkiveret, eller `ApiKey`-headeren tilhører et andet projekt. En episode, hvis hændelser slet ikke er på siden, besvares også med `404`. |
| `422` | `ApiKey`-headeren tilhører sidens projekt, men har ikke tilladelse til at læse denne statusside (eller er udelukket af tilladelser, der er begrænset til etiketter, eller af en blokeringsregel). |

## Andre måder at læse en statusside på

- **RSS.** Hver statusside leverer `/rss`, et feed med dens hændelser og episoder, meddelelser og vedligeholdelseshændelser, hver dateret, som siden daterer den, og med hændelserne organiseret, som siden organiserer dem. Se [Det indlejrbare mærke og RSS-feedet](/docs/status-pages/index#det-indlejrbare-mærke-og-rss-feedet).
- **llms.txt.** Ved siden af `/rss` leverer hver statusside `/llms.txt`, som viser AI-agenter vej til RSS-feedet og oversigtens JSON.
- **MCP.** AI-agenter kan læse siden gennem OneUptimes MCP-server på `https://oneuptime.com/mcp`, uden API-nøgle, ved at angive sidens ID eller domæne som `statusPageIdOrDomain`. Den er slået til som standard; slå den fra med **Aktivér MCP-server** under **Avanceret → Deling og rapporter** (på fanen **MCP**) i sidens sidemenu. Se [MCP-server](/docs/ai/mcp-server).
- **REST API'et.** Brug [OneUptime API'et](/docs/api-reference/api-reference) med en API-nøgle til at oprette eller ændre statussider, ressourcer, abonnenter og meddelelser.

## Næste trin

:::cards
- [Statussider – Oversigt](/docs/status-pages/index): Hvad en statusside viser, og hvem der må se den.
- [Statusside – ressourcer og grupper](/docs/status-pages/resources-and-groups): De ressourcer og grupper, disse endpoints returnerer.
- [Én statusside pr. målgruppe](/docs/status-pages/one-status-page-per-audience): Hvorfor én side viser en hændelse, som en anden ikke viser.
- [Statusside – branding og domæner](/docs/status-pages/branding-and-domains): Lever siden, og disse endpoints, på dit eget domæne.
:::
