# Offentligt API

Varje statussida svarar på en liten uppsättning JSON-endpoints som bara läser: dess översikt, en sammanfattning, drifttid, incidenter, episoder, underhållshändelser och meddelanden. Det är de endpoints som statussidan själv läser in, så de returnerar exakt det som en besökare ser, och en offentlig sida behöver ingen API-nyckel. Använd dem för att visa din status i din egen app, en chattbot eller på en väggskärm.

:::cards
- [Endpoints](#endpoints): En endpoint för varje sak som sidan visar.
- [Läs översikten](#läs-översikten): Hela sidan i en request, med curl, Node.js och Python.
- [Läs sammanfattningen](#läs-sammanfattningen): Varje resurs status, och vad som är under underhåll.
- [Drifttid för ett datumintervall](#drifttid-för-ett-datumintervall): Drifttid per resurs och grupp, för upp till 90 dagar.
- [Fel](#fel): Vad varje statuskod betyder.
:::

## Så besvaras en request

Varje request anger statussidan med dess ID eller med en av dess anpassade domäner. OneUptime hittar sidan, tillämpar samma åtkomstregler som en besökare möter och svarar med JSON.

```mermaid title="Så besvaras en request till en statussidas API"
flowchart TB
    R["Request med en<br/>statussidas ID<br/>eller domän"] --> F{"Välformat ID<br/>eller verifierad<br/>domän?"}
    F -->|"Ja"| A{"Är sidan<br/>arkiverad?"}
    F -->|"Nej"| E404["404: Status Page<br/>not found"]
    A -->|"Nej"| IP{"Släpper<br/>IP-tillåtelselistan<br/>in anroparen?"}
    A -->|"Ja"| E404
    IP -->|"Ja"| P{"Är sidan<br/>offentlig?"}
    IP -->|"Nej"| E403["403: IP-adress<br/>blockerad"]
    P -->|"Nej"| S{"Inloggad, lösenord<br/>eller API-nyckel?"}
    P -->|"Ja"| OK["200 med JSON"]
    S -->|"Ja"| OK
    S -->|"Nej"| E401["401: inte<br/>autentiserad"]
```

En privat sida svarar en webbläsare som har loggat in på den eller låst upp den med dess lösenord, eller en server-side request med en projekt-API-nyckel i `ApiKey`-headern. Se [Begränsa vem som kan se sidan](/docs/status-pages/index#begränsa-vem-som-kan-se-sidan).

Ett välformat ID som ingen statussida har går samma väg som en privat sida och får svaret `401`. Om en offentlig sida svarar `401`, kontrollera ID:t.

### Läsa en privat statussida med en API-nyckel

Integrationer på serversidan och backend-proxyer kan läsa en privat statussida genom att skicka en projekt-API-nyckel i `ApiKey`-headern. Nyckeln måste höra till statussidans projekt och ha behörighet att läsa statussidor (till exempel **Statussidtittare**, **Tittare**, **Projektmedlem**, **Projektadministratör**, **Projektägare** eller **Read Project Status Page**), och eventuella etikettbegränsade regler på nyckeln som tillåter eller blockerar gäller också. Se [OneUptime API-referens](/docs/api-reference/api-reference).

```bash
curl -H "ApiKey: $ONEUPTIME_API_KEY" \
  https://oneuptime.com/status-page-api/summary/YOUR_STATUS_PAGE_ID
```

Behåll din API-nyckel på servern och lägg aldrig in en projekt-API-nyckel i kod som körs i webbläsaren. Svar från en privat statussida har alltid `Cache-Control: no-store`.

## Innan du börjar

- **Statussidans ID.** Öppna sidan i instrumentpanelen (**Statussidor → Alla statussidor**, sedan sidan). Kortet **Detaljer för statussida** på dess **Översikt** visar **Statussidans ID**.
- **Bas-URL:en.** Alla endpoints nedan ligger under `/status-page-api`:

| Var sidan körs | Bas-URL |
| ------------------- | -------- |
| OneUptime Cloud | `https://oneuptime.com/status-page-api` |
| OneUptime i egen drift | `https://<your-oneuptime-host>/status-page-api` |
| En anpassad domän för sidan | `https://status.example.com/status-page-api` |

Där en sökväg nedan säger `{statusPageIdOrDomain}` kan du skicka sidans ID eller en av dess verifierade anpassade domäner, till exempel `status.example.com`. Drifttidsendpointen tar bara ID:t och svarar på en domän med `401`.

## Endpoints

| Endpoint | Metoder | Returnerar |
| -------- | ------- | ------- |
| `/overview/{statusPageIdOrDomain}` | `GET`, `POST` | Allt som översikten visar: den samlade statusen, resurser och grupper, aktiva incidenter och episoder, schemalagt underhåll, aktuella meddelanden och datan bakom drifttidsstaplarna. |
| `/summary/{statusPageIdOrDomain}` | `GET`, `POST` | Sidan i korthet: dess övergripande status, varje resurs status och om pågående underhåll berör den, de aktiva incidenterna, och det pågående och kommande underhållet. |
| `/uptime/{statusPageId}` | `POST` | Drifttid i procent per resurs och per grupp, för ett datumintervall. |
| `/incidents/{statusPageIdOrDomain}` | `GET`, `POST` | Incidenterna som sidan listar, med deras offentliga anteckningar och tillståndsändringar. |
| `/incidents/{statusPageIdOrDomain}/{incidentId}` | `GET`, `POST` | En incident. |
| `/episodes/{statusPageIdOrDomain}` | `GET`, `POST` | Incidentepisoderna som sidan listar. |
| `/episodes/{statusPageIdOrDomain}/{episodeId}` | `GET`, `POST` | En episod. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}` | `GET`, `POST` | Underhållshändelserna som sidan listar, med deras offentliga anteckningar och tillståndsändringar. |
| `/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}` | `GET`, `POST` | En underhållshändelse. |
| `/announcements/{statusPageIdOrDomain}` | `GET`, `POST` | Meddelandena som sidan listar. |
| `/announcements/{statusPageIdOrDomain}/{announcementId}` | `GET`, `POST` | Ett meddelande. |

Endpoints följer sidans egna inställningar, i kortet **Vad din statussida visar** (se [Välja vad som visas på sidan](/docs/status-pages/index#välja-vad-som-visas-på-sidan)):

- En lista som är avstängd avvisar sin endpoint, till exempel med `Incidents are not enabled on this status page.`
- Varje lista sträcker sig så långt bakåt som dess inställning **Visa de senaste … dagarna** (14 som standard). Incidentlistan tar dessutom med varje incident som inte är löst än, episodlistan varje episod som inte är löst än, och listan över schemalagt underhåll varje händelse som ännu inte har börjat eller pågår.
- Via sitt ID returneras en incident, episod, händelse eller ett meddelande oavsett ålder, så en länk till en äldre fortsätter att fungera. En som sidan inte visar alls, till exempel en incident på en monitor som inte finns på sidan, kommer tillbaka som en tom lista, och det gör även en episod som är privat eller dold på statussidor. En episod där ingen av incidenterna finns på sidan får svaret `404`.

**Vilka incidenter en sida returnerar.** Incidentendpointen returnerar incidenterna på sidans monitorer, minus de som är begränsade till andra statussidor, och minus varje incident som inte är begränsad till den här sidan om sidan bara visar incidenter som är begränsade till den (se [En statussida per målgrupp](/docs/status-pages/one-status-page-per-audience)). Vilka sidor en incident är begränsad till ingår aldrig i svaret.

**Hur en sida ordnar sina incidenter.** Översikten och incident- och episodlistorna anger sidans läge i `incidentListMode`: `GroupedByEpisode`, `Separate`, `IncidentsOnly` eller `EpisodesOnly`, eller `None` i översikten för en sida som inte visar någotdera. Så länge sidan visar både incidenter och episoder och **Visa relaterade incidenter på episoder** är på har varje episod i `episodes` och `activeEpisodes` även `incidents`: de av episodens incidenter som sidan visar, nyast först, var och en med sitt `_id`, `title`, `declaredAt`, `incidentSeverity`, `currentIncidentState` och `monitors`. En incident som läses via sitt ID har då `partOfEpisodes`: varje episod den ingår i, med dess `_id` och `title`. När incidenterna grupperas per episod, med **Visa incidenter grupperade per episod** på, ritar sidan en episod som ett enda kort och utelämnar dess incidenter ur incidentkorten, och en episod utan någon av dem utelämnas ur listorna; `incidents` och `activeIncidents` innehåller fortfarande varje incident som sidan visar, så en läsare som bortser från episoder missar ingen. Överallt där en incident eller en episod anger sina `monitors` är det bara sidans egna. När **Visa relaterade incidenter på episoder** är av utelämnas `incidents` (inga enskilda incidenttitlar skickas på episoden); medan **Visa incidenter grupperade per episod** är på bär varje episod i stället `incidentIds` så att läsare fortfarande kan fälla in dessa incidenter i episodkortet.

## Läs översikten

Översikten är en enda request för hela sidan. Det är samma data som statussidan ritar, och den är högst 15 sekunder gammal.

Dagarna i drifttidsstaplarna är UTC-dagar om du inte anger en tidszon: lägg till `?timezone=Asia/Shanghai` i en `GET`, eller skicka `{"timezone": "Asia/Shanghai"}` som body i en `POST`, så delas `uptimeDailyAggregate` och `monitorGroupUptimeDailyAggregate` upp i den zonens dagar, så som statussidan ber om för varje besökare. En zon som servern inte känner till är UTC, och båda anger i sin `timezone` vilken zon de delades upp i. På en sida med [servicetid](/docs/status-pages/resources-and-groups#upptidsprocent-och-historikdiagram) är det alltid dagarna i servicetidens tidszon.

`monitorStatusTimelines` innehåller statusändringarna för sidans monitorer under drifttidsstaplarnas period, de senaste först, högst 10 000: på en sida vars monitorer fladdrar största delen av svaret. Statussidan ritar ingenting utifrån dem och ber om översikten utan dem, och det kan du också: lägg till `?monitorStatusTimelines=false` i en `GET`, eller skicka `{"monitorStatusTimelines": false}` som body i en `POST`. Staplarna och drifttidsprocenten läses från `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate` och `monitorGroupMergedDowntime`, som servern mäter utifrån varje statusändring.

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

Den samlade statusen är den sämsta aktuella statusen bland monitorerna och monitorgrupperna på sidan, den med högst prioritet. Resurser som sidan visar som **Inte övervakad**, listade i `notMonitoredResourceIds`, räknas inte. En monitorstatus ser ut så här:

```json
{
  "_id": "cc80b385-4190-42a3-ae8b-9b391e90d79f",
  "name": "Operational",
  "color": { "_type": "Color", "value": "#2ab57d" },
  "isOperationalState": true,
  "priority": 1
}
```

### Vad översikten returnerar

| Nyckel | Vad den innehåller |
| --- | ------------- |
| `overallStatus` | Sidans samlade status, en monitorstatus som ovan. En sida utan något på får projektets status med lägst prioritet, och en sida där alla resurser visas som **Inte övervakad** får `null`. |
| `statusPage` | Sidans offentliga inställningar: rubrik, beskrivning, varumärke och vad den visar. På en sida med [servicetid](/docs/status-pages/resources-and-groups#upptidsprocent-och-historikdiagram) även `serviceHours` och `serviceHoursTimezone`, och `serviceHoursExceptHolidays` när helgdagar är undantagna. |
| `statusPageResources` | Varje resurs: visningsnamn, beskrivning, grupp, monitor eller monitorgrupp och visningsalternativ. |
| `resourceGroups` | Grupperna, med `parentStatusPageGroupId` för nästlade grupper. |
| `monitorStatuses` | Alla monitorstatusar i projektet, från lägst prioritet till högst. |
| `monitorGroupCurrentStatuses`, `monitorsInGroup` | Aktuell status för varje monitorgrupp på sidan, och monitorerna i den. |
| `notMonitoredResourceIds` | ID:na för de resurser som sidan visar som **Inte övervakad**: en monitor vars övervakning är avstängd, eller en monitorgrupp där alla monitorer har den avstängd. Listan tar också med resurserna i `notMonitoredYetResourceIds`. De avgör ingen status, och en sådan grupp har ingen post i `monitorGroupCurrentStatuses`. |
| `notMonitoredYetResourceIds` | ID:na för de resurser som sidan visar som **Inte övervakad än**: en monitor som ingenting har kontrollerat än, fortfarande med den status i drift som varje monitor börjar med, eller en monitorgrupp där ingen av monitorerna har kontrollerats än. |
| `uptimeDailyAggregate`, `monitorGroupUptimeDailyAggregate`, `monitorGroupMergedDowntime`, `statusPageHistoryChartBarColorRules` | Det som drifttidsstaplarna ritas utifrån, och sidans färgregler för staplarna. På en sida med servicetid säger varje dag i `serviceSeconds` hur många av dess sekunder servicetiden täcker: `0` på en stängd dag. |
| `monitorStatusTimelines` | Statusändringarna för sidans monitorer under drifttidsstaplarnas period, de senaste först, högst 10 000. Utelämnas när du ber om översikten utan dem. |
| `activeIncidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates` | De olösta incidenter som sidan visar, deras offentliga anteckningar och tillståndsändringar, och projektets incidenttillstånd. |
| `timelineIncidents` | Incidenterna i drifttidsstaplarnas tidsfönster, lösta inräknade, för staplarnas verktygstips. |
| `timelineEpisodes` | På en sida som visar episoder men inte incidenter — eller en sida som grupperar incidenter per episod med **Visa relaterade incidenter på episoder** av — det som staplarnas verktygstips och varje dags dialog listar i stället för de grupperade incidenterna: varje episod bakom en incident i drifttidsstaplarnas tidsfönster, med bara `declaredAt` och sidans `monitors` för var och en av dess incidenter som sidan skulle visa var för sig. Tom på alla andra sidor. |
| `activeEpisodes`, `episodePublicNotes`, `episodeStateTimelines` | Samma sak för incidentepisoder. Varje episod har `monitors`, de av sidans monitorer som dess visade incidenter finns på, och, så länge sidan även visar incidenter, `incidents` (eller `incidentIds` när de grupperas med **Visa relaterade incidenter på episoder** av). |
| `incidentListMode` | Hur sidan ordnar sina incidenter och episoder: `GroupedByEpisode`, `Separate`, `IncidentsOnly`, `EpisodesOnly` eller `None`. |
| `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates` | De underhållshändelser som ännu inte har börjat eller pågår, deras offentliga anteckningar och tillståndsändringar. |
| `timelineScheduledMaintenanceEvents` | Underhållshändelserna i drifttidsstaplarnas tidsfönster som har börjat, oavsett om de pågår eller är över, för staplarnas verktygstips och varje dags dialog: de som sidan visar och som gäller någon av dess monitorer, var och en med bara sidans monitorer. |
| `activeAnnouncements` | Meddelandena som visas nu: påbörjade och inte avslutade. |

## Läs sammanfattningen

Sammanfattningen är översikten nedbantad till det som ett övervakningsverktyg frågar en sida om: varje resurs status, och om en pågående underhållshändelse berör den. Den förblir liten hur mycket historik sidan än visar, och den är det som [monitorn för externa statussidor](/docs/monitor/external-status-page-monitor#oneuptime-statussidor) i en annan OneUptime läser. Den kommer från samma cache som översikten, efter samma åtkomstregler.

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

| Nyckel | I sammanfattningen |
| --- | -------------- |
| `overallStatus` | Sidans övergripande status, som dess banner visar den: `name`, `color` och `isOperational`. `null` när varje resurs på sidan visas som **Inte övervakad**. |
| `resources` | Varje resurs som sidan visar, i dess ordning: dess `name` på sidan, dess `groupName` med grupperna ovanför, dess `currentStatus`, `isMonitored` och `isUnderMaintenance`. |
| `activeIncidents` | De olösta incidenter som sidan visar, var och en med `affectedResourceIds` för de resurser den berör. På en sida som visar episoder men inte incidenter är det sidans aktiva episoder, som dess översikt listar som aktiva incidenter. |
| `ongoingScheduledMaintenance`, `upcomingScheduledMaintenance` | De underhållshändelser som pågår eller ska komma, var och en med sina `affectedResourceIds`. |

En resurs `currentStatus` är `null` när sidan inte visar den, och när `isMonitored` är `false`: ingenting kontrollerar resursen, eftersom dess monitors övervakning är avstängd eller alla monitorer i dess monitorgrupp har den avstängd, så sidan visar den som **Inte övervakad**, eller så har ingenting kontrollerat den än, så sidan visar den som **Inte övervakad än**. `isUnderMaintenance` är `true` medan en pågående händelse nämner en av resursens monitorer, eller en monitor i dess monitorgrupp, oavsett vilken status de monitorerna har.

## Drifttid för ett datumintervall

`POST /uptime/{statusPageId}` returnerar drifttiden för varje resurs och grupp på sidan mellan två datum. Båda datumen är valfria:

| Fält | Standard | Anmärkningar |
| ----- | ------- | ----- |
| `startDate` | För 14 dagar sedan | Ett datum och en tid enligt ISO 8601. |
| `endDate` | Nu | Får inte ligga före `startDate`. Intervallet får omfatta högst 90 dagar. |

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

| Nyckel | Vad den innehåller |
| --- | ------------- |
| `statusPageResourceUptimes` | Resurserna som inte ligger i någon grupp, de som besökarna ser högst upp på sidan. |
| `groupUptimes` | En post per grupp. En grupps `uptimePercent` och `currentStatus` täcker varje resurs under den, nästlade grupper inräknade; dess `statusPageResourceUptimes` listar bara resurserna som ligger direkt i den. Bygg upp trädet igen med `parentStatusPageGroupId`. |
| `uptimePercent` | Avrundad till resursens eller gruppens egen precision. `null` när resursen eller gruppen inte visar någon drifttid i procent. |
| `currentStatus` | `null` när resursen eller gruppen inte visar sin aktuella status. |
| `isMonitored` | `false` när sidan visar resursen som **Inte övervakad**, och för en grupp när varje resurs under den gör det. Dess `currentStatus` är då `null`. |

Tid räknas som driftstopp när dess monitorstatus är en av sidans statusar under **Räknas som driftstopp**. På en sida med servicetid räknas bara tiden i den, och svaret anger den med samma nycklar som översiktens `statusPage`.

## Incidenter, episoder, underhåll och meddelanden

Var och en av dessa endpoints, både listorna och de enskilda posterna, svarar på `GET` likaväl som `POST`.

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

| Endpoint | Nycklar i svaret |
| -------- | -------------------- |
| Incidenter | `incidents`, `incidentPublicNotes`, `incidentStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Episoder | `episodes`, `episodePublicNotes`, `episodeStateTimelines`, `incidentStates`, `statusPageResources`, `monitorsInGroup`, `incidentListMode` |
| Underhållshändelser | `scheduledMaintenanceEvents`, `scheduledMaintenanceEventsPublicNotes`, `scheduledMaintenanceStateTimelines`, `scheduledMaintenanceStates`, `statusPageResources`, `monitorsInGroup` |
| Meddelanden | `announcements`, `statusPageResources`, `monitorsInGroup` |

En request efter en enskild post svarar med samma nycklar, som innehåller den enda posten.

## Fel

Ett fel svarar med en statuskod och JSON-innehåll som säger varför:

```json
{ "error": "You can only get uptime for 90 days. Please select a date range within 90 days." }
```

| Status | När |
| ------ | ---- |
| `400` | Requesten frågar efter något som sidan inte visar, till exempel en avstängd lista, drifttidsintervallet är längre än 90 dagar eller slutar innan det börjar, eller `ApiKey`-headern är ogiltig, utgången eller inaktiverad. |
| `401` | Sidan är privat, och requesten har varken en inloggad session, lösenord eller `ApiKey`-header till den. Ett välformat ID som ingen statussida har får också svaret `401`. |
| `402` | `ApiKey`-headern tillhör ett projekt vars plan inte omfattar API-nycklar. |
| `403` | Sidans IP-tillåtelselista innehåller inte anroparens adress. |
| `404` | ID:t är inte välformat, ingen verifierad anpassad domän matchar, sidan är arkiverad, eller `ApiKey`-headern tillhör ett annat projekt. En episod där ingen av incidenterna finns på sidan får också svaret `404`. |
| `422` | `ApiKey`-headern tillhör sidans projekt, men har inte behörighet att läsa den här statussidan (eller utesluts av etikettbegränsade behörigheter eller en blockeringsregel). |

## Andra sätt att läsa en statussida

- **RSS.** Varje statussida tillhandahåller `/rss`, ett flöde med dess incidenter och episoder, meddelanden och underhållshändelser, var och en daterad som sidan daterar den, med incidenterna ordnade som sidan ordnar dem. Se [Den inbäddbara brickan och RSS-flödet](/docs/status-pages/index#den-inbäddbara-brickan-och-rss-flödet).
- **llms.txt.** Bredvid `/rss` tillhandahåller varje statussida `/llms.txt`, som visar AI-agenter vägen till RSS-flödet och översiktens JSON.
- **MCP.** AI-agenter kan läsa sidan via OneUptimes MCP-server på `https://oneuptime.com/mcp`, utan API-nyckel, genom att ange sidans ID eller domän som `statusPageIdOrDomain`. Den är påslagen som standard; stäng av den med **Aktivera MCP-server** under **Avancerad → Delning och rapporter** (på fliken **MCP**) i sidans sidomeny. Se [MCP-server](/docs/ai/mcp-server).
- **REST-API:et.** För att skapa eller ändra statussidor, resurser, prenumeranter och meddelanden använder du [OneUptime-API:et](/docs/api-reference/api-reference) med en API-nyckel.

## Nästa steg

:::cards
- [Statussidor – Översikt](/docs/status-pages/index): Vad en statussida visar, och vem som kan se den.
- [Statussidans resurser och grupper](/docs/status-pages/resources-and-groups): Resurserna och grupperna som de här endpoints returnerar.
- [En statussida per målgrupp](/docs/status-pages/one-status-page-per-audience): Varför en sida listar en incident som en annan inte listar.
- [Statussidans varumärke och domäner](/docs/status-pages/branding-and-domains): Tillhandahåll sidan, och de här endpoints, på din egen domän.
:::
